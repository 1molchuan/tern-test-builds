//! iroh: reaching a host by its endpoint id (its host key) wherever it is —
//! hole-punched when the networks allow, else through the relay — without
//! Tailscale. The relay and the pkarr server (where hosts publish, signed
//! with their key, which relay they sit behind) are Stencil's own
//! ([`RELAY`], [`PKARR`]).
//!
//! The service binds one endpoint with the host key ([`server`]); a client
//! process shares one endpoint with a throwaway key among all its links
//! ([`client`]), on a runtime of its own that outlives any one link.

use std::time::Duration;

use iroh::{
	Endpoint, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl,
	address_lookup::{PkarrResolver, memory::MemoryLookup},
	endpoint::{QuicTransportConfig, presets},
};
use parking_lot::Mutex;

use super::tls::{ALPN, KEEP_ALIVE};

/// The relay every Tern endpoint uses by default.
pub(super) const RELAY: &str = "https://iroh.stencil.so";
/// The pkarr server hosts publish to and clients resolve from.
pub(super) const PKARR: &str = "https://iroh.stencil.so/pkarr";

/// Where an endpoint finds relayed paths and other endpoints.
#[derive(Clone, Debug)]
pub(super) struct Infra {
	/// The relay (`None`: direct paths only).
	pub relay: Option<RelayUrl>,
	/// Whether the relay answers QUIC address discovery on its default port
	/// (`7842`), where an endpoint learns its public address for hole
	/// punching. A stock `iroh-relay` does; Stencil's does not.
	pub qad:   bool,
	/// The pkarr server (`None`: publish and resolve nowhere).
	pub pkarr: Option<RelayUrl>,
}

impl Infra {
	/// Stencil's relay and pkarr server. The relay has no QUIC address
	/// discovery: it sits behind an HTTP proxy that carries no UDP.
	pub(super) fn stencil() -> Self {
		Self { relay: RELAY.parse().ok(), qad: false, pkarr: PKARR.parse().ok() }
	}

	/// An endpoint builder using them, probing the relay for the public
	/// address when it serves [`Self::qad`].
	fn builder(&self) -> iroh::endpoint::Builder {
		let relay = self.relay.clone().map_or(RelayMode::Disabled, |url| {
			// From a bare URL: QUIC address discovery on the default port.
			let config = if self.qad {
				RelayConfig::from(url)
			} else {
				RelayConfig::new(url, None)
			};
			RelayMode::Custom(RelayMap::from(config))
		});
		Endpoint::builder(presets::Minimal)
			.relay_mode(relay)
			.alpns(vec![ALPN.to_vec()])
	}
}

/// The least idle timeout of an iroh connection: iroh keeps the relay path
/// open this long (its `RELAY_PATH_MAX_IDLE_TIMEOUT`), so a connection
/// that dies sooner never fails over to it when its direct path goes.
const CONNECTION_IDLE: Duration = Duration::from_secs(30);
/// How long a direct path may go silent (three [`KEEP_ALIVE`]s missed)
/// before it is abandoned and the connection carries on over the relay.
const PATH_IDLE: Duration = Duration::from_millis(6_500);

/// iroh's transport settings with ours: keep-alives as for direct
/// connections on the connection and on every path, dead direct paths
/// dropped after [`PATH_IDLE`], the idle timeout (`idle`, at least
/// [`CONNECTION_IDLE`]: losing a path is iroh's to survive, not a lost
/// connection), and stream limits (see [`super::tls`]).
pub(super) fn transport(idle: Duration, bidi: u32, uni: u32) -> QuicTransportConfig {
	let mut config = QuicTransportConfig::builder()
		.keep_alive_interval(KEEP_ALIVE)
		.default_path_keep_alive_interval(KEEP_ALIVE)
		.default_path_max_idle_timeout(PATH_IDLE)
		.max_concurrent_bidi_streams(bidi.into())
		.max_concurrent_uni_streams(uni.into());
	if let Ok(idle) = idle.max(CONNECTION_IDLE).try_into() {
		config = config.max_idle_timeout(Some(idle));
	}
	config.build()
}

/// The service's endpoint: the host key as its identity, published to
/// `infra`'s pkarr server — its relay only, or its direct addresses when
/// it has no relay.
///
/// # Errors
/// When the sockets cannot be bound.
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) async fn server(
	secret: iroh::SecretKey,
	infra: &Infra,
	idle: Duration,
) -> Result<Endpoint, String> {
	use iroh::address_lookup::{AddrFilter, PkarrPublisher};
	let mut builder = infra
		.builder()
		.secret_key(secret)
		.transport_config(transport(idle, 2, 0));
	if let Some(pkarr) = &infra.pkarr {
		let mut publisher = PkarrPublisher::builder(pkarr.clone().into());
		if infra.relay.is_none() {
			publisher = publisher.addr_filter(AddrFilter::unfiltered());
		}
		builder = builder
			.address_lookup(publisher)
			.address_lookup(PkarrResolver::builder(pkarr.clone().into()));
	}
	builder.bind().await.map_err(|e| e.to_string())
}

/// A client process's endpoint and the runtime it lives on.
#[derive(Clone, Debug)]
pub(super) struct Client {
	/// Runs the endpoint's tasks (and each connection attempt).
	pub runtime:  tokio::runtime::Handle,
	/// The endpoint.
	pub endpoint: Endpoint,
}

/// The process's client endpoint, once made.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);
/// Set by [`hint`]: the client endpoint finds endpoints here only.
static OFFLINE: Mutex<Option<MemoryLookup>> = Mutex::new(None);

/// The process's client endpoint: made on first use (a fresh key, no
/// server role), on a thread and runtime of its own; later links and
/// reconnects share it. Blocks until it is bound.
///
/// # Errors
/// When it cannot be made (tried again next time).
pub(super) fn client() -> Result<Client, String> {
	let _span = tracing::debug_span!("iroh_client").entered();
	let mut slot = CLIENT.lock();
	if let Some(client) = &*slot {
		return Ok(client.clone());
	}
	let offline = OFFLINE.lock().clone();
	let (tx, rx) = kanal::bounded(1);
	std::thread::Builder::new()
		.name(String::from("tern-iroh"))
		.spawn(move || {
			let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
				.inspect_err(|error| {
					tracing::error!(error = %error, "cannot start iroh runtime");
					let _ = tx.send(Err(error.to_string()));
				})
			else {
				return;
			};
			runtime.block_on(async move {
				let builder = if let Some(lookup) = offline {
					Infra { relay: None, qad: false, pkarr: None }
						.builder()
						.address_lookup(lookup)
				} else {
					let infra = Infra::stencil();
					let builder = infra.builder();
					match infra.pkarr {
						Some(pkarr) => builder.address_lookup(PkarrResolver::builder(pkarr.into())),
						None => builder,
					}
				};
				let made = builder
					.bind()
					.await
					.map(|endpoint| Client { runtime: tokio::runtime::Handle::current(), endpoint })
					.map_err(|e| e.to_string());
				match &made {
					Ok(_) => tracing::info!("iroh endpoint started"),
					Err(error) => tracing::warn!(error = %error, "cannot bind iroh endpoint"),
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
		.map_err(|_| String::from("the iroh thread stopped"))??;
	*slot = Some(client.clone());
	Ok(client)
}

/// Test hook, not part of the interface: this process's client endpoint
/// uses no relay and no pkarr server, and finds endpoint `id` at `addr`
/// (only: a later hint moves it). Call it before the first connection over
/// iroh.
///
/// # Errors
/// When `id` is not an endpoint id.
#[doc(hidden)]
pub fn hint(id: &str, addr: std::net::SocketAddr) -> Result<(), String> {
	let id: EndpointId = id.parse().map_err(|e| format!("{e}"))?;
	OFFLINE
		.lock()
		.get_or_insert_with(MemoryLookup::new)
		.set_endpoint_info(iroh::EndpointAddr::new(id).with_ip_addr(addr));
	Ok(())
}

/// Connects `client` to endpoint `id` with Tern's ALPN, on the endpoint's
/// runtime; `idle` bounds silence as for direct connections.
///
/// # Errors
/// Why it did not connect.
pub(super) async fn connect(
	client: &Client,
	id: EndpointId,
	idle: Duration,
) -> Result<iroh::endpoint::Connection, String> {
	let endpoint = client.endpoint.clone();
	let options =
		iroh::endpoint::ConnectOptions::new().with_transport_config(transport(idle, 0, 1 << 16));
	client
		.runtime
		.spawn(tracing::Instrument::instrument(
			async move {
				let connecting = endpoint
					.connect_with_opts(id, ALPN, options)
					.await
					.map_err(|e| e.to_string())?;
				connecting.await.map_err(|e| e.to_string())
			},
			tracing::debug_span!("iroh_connect"),
		))
		.await
		.map_err(|e| e.to_string())?
}
