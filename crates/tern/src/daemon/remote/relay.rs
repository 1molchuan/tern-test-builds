//! The client process's way through the relay: one endpoint linked to the
//! relay with a throwaway identity, shared by all its links ([`client`]),
//! on a thread and runtime of its own that outlive any one link; and
//! dialing a host by its endpoint id over it ([`connect`]).
//!
//! It uses Stencil's relay ([`Infra::stencil`]) unless a test hook
//! ([`use_relay`]) says otherwise.

use std::{net::SocketAddr, time::Duration};

use parking_lot::Mutex;
use stencil_net::{
	NodeId,
	infra::{Infra, ProxyMode},
	relay::{self, RelayError, RelayIdentity, RelayLink, RelayTarget, Relaying},
};

/// A client process's relayed endpoint, its link and the runtime they
/// live on.
#[derive(Clone, Debug)]
pub(super) struct Client {
	/// Runs the endpoint's and the link's tasks (and each dial).
	pub runtime:  tokio::runtime::Handle,
	/// The endpoint relayed dials go from.
	pub endpoint: noq::Endpoint,
	/// Its link to the relay.
	pub link:     RelayLink,
	/// The relay and the proxy it is reached through.
	pub infra:    Infra,
}

impl Client {
	/// The relay's URL.
	pub(super) fn url(&self) -> Option<&url::Url> {
		self.infra.relay.as_ref().map(|target| &target.url)
	}
}

/// Why a host could not be reached through the relay.
#[derive(Debug, thiserror::Error)]
pub(super) enum DialError {
	/// The relay could not route to the host (unreachable relay, the host
	/// not linked to it, an untrusted certificate).
	#[error("through the relay: {0}")]
	Relay(#[source] RelayError),
	/// QUIC refused to start the connection.
	#[error("cannot start the connection")]
	Connect(#[source] noq::ConnectError),
	/// The handshake failed.
	#[error("the connection through the relay failed: {0}")]
	Connection(#[source] noq::ConnectionError),
	/// The dial's task ended before it did (the relay's runtime stopped).
	#[error("the relay's runtime stopped")]
	Stopped,
}

/// The process's client, once made.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);

/// What the test hook ([`use_relay`]) puts in place of Stencil's relay.
static OVERRIDE: Mutex<Option<Infra>> = Mutex::new(None);

/// The relay this process dials through and how it reaches it: Stencil's,
/// or the test hook's.
pub(super) fn infra() -> Infra {
	OVERRIDE.lock().clone().unwrap_or_else(Infra::stencil)
}

/// The process's client: made on first use (a fresh identity, no server
/// role), on a thread and runtime of its own; later links and reconnects
/// share it. Blocks until it is bound.
///
/// # Errors
/// When it cannot be made (tried again next time), or no relay is
/// configured.
pub(super) fn client() -> Result<Client, String> {
	let _span = tracing::debug_span!("relay_client").entered();
	let mut slot = CLIENT.lock();
	if let Some(client) = &*slot {
		return Ok(client.clone());
	}
	let infra = infra();
	let Some(target) = infra.relay.clone() else {
		return Err(String::from("no relay configured"));
	};
	let identity = RelayIdentity::ephemeral().map_err(|e| e.to_string())?;
	let (tx, rx) = flume::bounded(1);
	stencil_thread::Builder::new("tern-relay", stencil_thread::Qos::User)
		.spawn(move || {
			let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
				.inspect_err(|error| {
					tracing::error!(error = %error, "cannot start the relay runtime");
					let _ = tx.send(Err(error.to_string()));
				})
			else {
				return;
			};
			runtime.block_on(async move {
				let relaying = Relaying { identity, target, proxy: infra.proxy.clone() };
				let made = bind(relaying).map(|(endpoint, link)| Client {
					runtime: tokio::runtime::Handle::current(),
					endpoint,
					link,
					infra,
				});
				match &made {
					Ok(_) => tracing::info!("relay client started"),
					Err(error) => tracing::warn!(error = %error, "cannot start the relay client"),
				}
				let serving = made.is_ok();
				let _ = tx.send(made);
				if serving {
					std::future::pending::<()>().await;
				}
			});
		})
		.map_err(|e| e.to_string())?;
	let client = rx
		.recv()
		.map_err(|_| String::from("the relay thread stopped"))??;
	*slot = Some(client.clone());
	Ok(client)
}

/// An endpoint on a fresh port of every address (IPv6 dual-stack, IPv4
/// when that fails), linked to the relay `relaying` names.
fn bind(relaying: Relaying) -> Result<(noq::Endpoint, RelayLink), String> {
	let socket = std::net::UdpSocket::bind(SocketAddr::from(([0u16; 8], 0)))
		.or_else(|_| std::net::UdpSocket::bind(SocketAddr::from(([0u8; 4], 0))))
		.map_err(|e| e.to_string())?;
	let (endpoint, link) =
		relay::bind(socket, noq::EndpointConfig::default(), None, Some(relaying))
			.map_err(|e| e.to_string())?;
	let link = link.ok_or_else(|| String::from("no relay link"))?;
	Ok((endpoint, link))
}

/// Connects `client` to the host whose endpoint id is `id` with `config`
/// (which pins the host's key), on the client's runtime: the relay's route
/// to the host, then the QUIC handshake through it, each within
/// `timeout`.
///
/// # Errors
/// Which part of the way failed.
pub(super) async fn connect(
	client: &Client,
	id: NodeId,
	config: noq::ClientConfig,
	timeout: Duration,
) -> Result<noq::Connection, DialError> {
	let (endpoint, link) = (client.endpoint.clone(), client.link.clone());
	client
		.runtime
		.spawn(async move {
			let addr = link.reach(id, timeout).await.map_err(DialError::Relay)?;
			let connecting = endpoint
				.connect_with(config, addr, "tern")
				.map_err(DialError::Connect)?;
			connecting.await.map_err(DialError::Connection)
		})
		.await
		.unwrap_or(Err(DialError::Stopped))
}

/// Test hook, not part of the interface: this process dials through the
/// relay at `url` in place of Stencil's, trusting `ca` (a DER certificate,
/// a test relay's self-signed one) for it when given, reached through the
/// environment's proxy. Call it before the first connection by endpoint
/// id.
///
/// # Errors
/// When `url` is not a URL.
#[doc(hidden)]
pub fn use_relay(url: &str, ca: Option<&[u8]>) -> Result<(), String> {
	let url = url::Url::parse(url).map_err(|e| format!("{url}: {e}"))?;
	let ca = ca.map(|der| rustls::pki_types::CertificateDer::from(der.to_vec()));
	let infra = Infra { relay: Some(RelayTarget { url, ca }), proxy: ProxyMode::Environment };
	*OVERRIDE.lock() = Some(infra);
	Ok(())
}
