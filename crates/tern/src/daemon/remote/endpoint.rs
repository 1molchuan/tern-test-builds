//! The client process's iroh endpoint: one with a throwaway key, shared by
//! all its links ([`client`]), on a thread and runtime of its own that
//! outlive any one link; and dialing a host over it ([`connect`]).
//!
//! It uses Stencil's relay and pkarr server ([`Infra::stencil`]) unless a
//! test hook ([`hint`], [`use_infra`]) says otherwise.

use std::time::Duration;

use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, address_lookup::memory::MemoryLookup};
use parking_lot::Mutex;
use stencil_net::{
	NodeId,
	overlay::{self, DialError, Infra, ProxyMode},
};

use super::profile;

/// A client process's endpoint and the runtime it lives on.
#[derive(Clone, Debug)]
pub(super) struct Client {
	/// Runs the endpoint's tasks (and each connection attempt).
	pub runtime:  tokio::runtime::Handle,
	/// The endpoint.
	pub endpoint: Endpoint,
	/// The relay and pkarr server it uses.
	pub infra:    Infra,
}

impl Client {
	/// The relay this endpoint uses, which an endpoint id is dialed through
	/// first (`None`: direct paths only).
	pub(super) const fn relay(&self) -> Option<&RelayUrl> {
		self.infra.relay.as_ref()
	}
}

/// The process's client endpoint, once made.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);

/// What the test hooks ([`hint`], [`use_infra`]) put in place of Stencil's
/// infrastructure for the client endpoint.
struct Override {
	/// The relay and pkarr server.
	infra:  Infra,
	/// Endpoints found at given addresses.
	lookup: MemoryLookup,
}

/// Set by the test hooks.
static OVERRIDE: Mutex<Option<Override>> = Mutex::new(None);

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
	let (infra, lookup) = OVERRIDE
		.lock()
		.as_ref()
		.map_or_else(|| (Infra::stencil(), None), |o| (o.infra.clone(), Some(o.lookup.clone())));
	let (tx, rx) = flume::bounded(1);
	stencil_thread::Builder::new("tern-iroh", stencil_thread::Qos::User)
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
				let made = overlay::client(None, &infra, lookup, vec![profile::ALPN])
					.await
					.map(|endpoint| Client {
						runtime: tokio::runtime::Handle::current(),
						endpoint,
						infra,
					});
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

/// Connects `client` to endpoint `id` with Tern's ALPN, on the endpoint's
/// runtime ([`overlay::connect`]).
///
/// # Errors
/// Which part of the way failed.
pub(super) async fn connect(
	client: &Client,
	id: EndpointId,
	timeout: Duration,
) -> Result<iroh::endpoint::Connection, DialError> {
	let (endpoint, infra) = (client.endpoint.clone(), client.infra.clone());
	client
		.runtime
		.spawn(async move {
			overlay::connect(&endpoint, &infra, NodeId::from(id), profile::ALPN, timeout).await
		})
		.await
		.unwrap_or_else(|e| Err(DialError::Failed(e.to_string())))
}

/// Test hook, not part of the interface: this process's client endpoint
/// uses no relay and no pkarr server (unless [`use_infra`] says), and
/// finds endpoint `id` at `addr` (only: a later hint moves it). Call it
/// before the first connection over iroh.
///
/// # Errors
/// When `id` is not an endpoint id.
#[doc(hidden)]
pub fn hint(id: &str, addr: std::net::SocketAddr) -> Result<(), String> {
	let id: EndpointId = id.parse().map_err(|e| format!("{e}"))?;
	OVERRIDE
		.lock()
		.get_or_insert_with(|| Override { infra: Infra::none(), lookup: MemoryLookup::new() })
		.lookup
		.set_endpoint_info(EndpointAddr::new(id).with_ip_addr(addr));
	Ok(())
}

/// Test hook, not part of the interface: this process's client endpoint
/// uses the relay `relay` (without QUIC address discovery) and the pkarr
/// server `pkarr` in place of Stencil's. Call it before the first
/// connection over iroh.
///
/// # Errors
/// When either is not a URL.
#[doc(hidden)]
pub fn use_infra(relay: &str, pkarr: &str) -> Result<(), String> {
	let url = |s: &str| s.parse::<RelayUrl>().map_err(|e| format!("{s}: {e}"));
	let infra = Infra {
		relay: Some(url(relay)?),
		qad:   false,
		pkarr: Some(url(pkarr)?),
		proxy: ProxyMode::Environment,
	};
	let mut slot = OVERRIDE.lock();
	match &mut *slot {
		Some(set) => set.infra = infra,
		None => *slot = Some(Override { infra, lookup: MemoryLookup::new() }),
	}
	Ok(())
}
