//! iroh, for clients released before the Stencil relay: they reach a node
//! by its endpoint id (its key) over iroh, through iroh's relay at
//! [`RELAY`], Stencil's own.
//!
//! A serving node binds an iroh endpoint with its key beside its own
//! ([`bind`]) and takes its connections through the same gate
//! ([`Gate::accept_iroh`](crate::gate::Gate::accept_iroh)), as
//! [`Conn`](crate::Conn)s like any other. Such a client dials an endpoint
//! id through its own relay at once, so a node on the same relay is
//! reached without publishing where it is. Nothing here dials: current
//! clients reach a node directly or through the Stencil relay
//! ([`crate::relay`]).
//!
//! The relay is reached through the HTTP(S) proxy a [`ProxyMode`] picks,
//! its certificate checked against the OS trust store ([`ca_tls`]).
//!
//! An endpoint id is an Ed25519 key: only a node that still has its legacy
//! key binds one, and only until the legacy cutoff
//! ([`crate::LEGACY_UNTIL`]).

use std::time::Duration;

/// The iroh endpoint [`bind`] makes, which a server accepts on and closes.
pub use iroh::Endpoint;
use iroh::{
	RelayConfig, RelayMap, RelayMode, RelayUrl,
	endpoint::{BindError, QuicTransportConfig, RelayStatus, presets},
};

use crate::{
	NodeKey,
	infra::ProxyMode,
	tls::{KEEP_ALIVE, TlsOpts, congestion},
};

/// Stencil's iroh relay, the one those clients use.
pub const RELAY: &str = "https://iroh.stencil.so";

/// The least idle timeout of an iroh connection: iroh keeps the relay path
/// open this long (its `RELAY_PATH_MAX_IDLE_TIMEOUT`), so a connection
/// that dies sooner never fails over to it when its direct path goes.
const CONNECTION_IDLE: Duration = Duration::from_secs(30);
/// How long a direct path may go silent (three [`KEEP_ALIVE`]s missed)
/// before it is abandoned and the connection carries on over the relay.
const PATH_IDLE: Duration = Duration::from_millis(3_500);
/// How long the relay may be out of reach (from the start, or after it
/// was connected) before that is worth a warning.
const RELAY_GRACE: Duration = Duration::from_secs(15);

/// A serving node's iroh endpoint, identified by `key`'s legacy Ed25519
/// key.
///
/// On [`RELAY`] (through the proxy `proxy` picks for it), speaking
/// `opts`'s ALPNs with its idle timeout and stream credit. It serves
/// whether or not the relay answers; the relay's trouble is logged, once
/// per outage. `None` when `key` has no legacy key or legacy keys are no
/// longer accepted under [`TlsOpts::legacy_until`]: nobody dials a
/// hybrid key over iroh.
///
/// # Errors
/// When its sockets cannot be bound.
pub async fn bind(
	key: &NodeKey,
	opts: &TlsOpts,
	proxy: &ProxyMode,
) -> Result<Option<Endpoint>, BindError> {
	let Some(secret) = key
		.legacy_seed()
		.filter(|_| crate::legacy_accepted(opts.legacy_until))
	else {
		return Ok(None);
	};
	let relay: RelayUrl = RELAY.parse().expect("RELAY is a URL");
	let proxy = proxy
		.for_target(&relay)
		.inspect_err(|error| {
			tracing::warn!(relay = %relay, error = %error, "iroh relay proxy ignored");
		})
		.ok()
		.flatten();
	// No QUIC address discovery: the relay sits behind an HTTP proxy that
	// carries no UDP.
	let relays = RelayMode::Custom(RelayMap::from(RelayConfig::new(relay.clone(), None)));
	let builder = Endpoint::builder(presets::Minimal)
		.relay_mode(relays)
		.ca_tls_config(ca_tls())
		.alpns(opts.alpns.iter().map(|alpn| alpn.to_vec()).collect())
		.secret_key(iroh::SecretKey::from_bytes(secret))
		.transport_config(transport(opts.idle, opts.bidi, opts.uni));
	let endpoint = match proxy {
		Some(proxy) => builder.proxy_url(proxy),
		None => builder,
	}
	.bind()
	.await?;
	tokio::spawn(tracing::Instrument::instrument(
		watch_relay(endpoint.home_relay_status(), relay),
		tracing::debug_span!("iroh_relay_watch"),
	));
	Ok(Some(endpoint))
}

/// iroh's transport settings, overridden with ours: keep-alives as for
/// direct connections on the connection and on every path, dead direct
/// paths dropped after [`PATH_IDLE`], the idle timeout (`idle`, at least
/// [`CONNECTION_IDLE`]: losing a path is iroh's to survive, not a lost
/// connection), the initial congestion window and stream limits (see
/// [`crate::tls`]).
fn transport(idle: Duration, bidi: u32, uni: u32) -> QuicTransportConfig {
	let mut config = QuicTransportConfig::builder()
		.keep_alive_interval(KEEP_ALIVE)
		.congestion_controller_factory(congestion())
		.default_path_keep_alive_interval(KEEP_ALIVE)
		.default_path_max_idle_timeout(PATH_IDLE)
		.max_concurrent_bidi_streams(bidi.into())
		.max_concurrent_uni_streams(uni.into());
	if let Ok(idle) = idle.max(CONNECTION_IDLE).try_into() {
		config = config.max_idle_timeout(Some(idle));
	}
	config.build()
}

/// The certificates the relay is checked against: the OS trust store, as
/// for the Stencil relay; a system without one (a bare container) gets the
/// bundled Mozilla roots, with a warning, rather than no endpoint at all.
fn ca_tls() -> iroh::tls::CaTlsConfig {
	use std::sync::Arc;

	use iroh::tls::CaTlsConfig;
	CaTlsConfig::custom_server_cert_verifier(Arc::new(
		|provider: Arc<rustls::crypto::CryptoProvider>| {
			CaTlsConfig::system()
				.server_cert_verifier(Arc::clone(&provider))
				.or_else(|error| {
					tracing::warn!(
						error = %error,
						"no OS trust store: the iroh relay is checked against bundled roots"
					);
					CaTlsConfig::embedded().server_cert_verifier(provider)
				})
		},
	))
}

/// Logs the endpoint's link to `relay`: when it is up, and one warning
/// (with why) per outage longer than [`RELAY_GRACE`]. Ends with the
/// endpoint.
async fn watch_relay(mut status: impl iroh::Watcher<Value = Vec<RelayStatus>>, relay: RelayUrl) {
	// Since when the relay is out of reach, and whether that was said.
	let mut down = Some(tokio::time::Instant::now());
	let mut warned = false;
	loop {
		let now = status.get();
		match (now.iter().any(RelayStatus::is_connected), down) {
			(true, Some(_)) => {
				if warned {
					tracing::warn!(relay = %relay, "iroh relay reachable again");
				} else {
					tracing::info!(relay = %relay, "iroh relay connected");
				}
				(down, warned) = (None, false);
			},
			(false, None) => down = Some(tokio::time::Instant::now()),
			_ => {},
		}
		let warn_at = down.filter(|_| !warned).map(|since| since + RELAY_GRACE);
		tokio::select! {
			changed = status.updated() => if changed.is_err() {
				return;
			},
			() = tokio::time::sleep_until(warn_at.unwrap_or_else(tokio::time::Instant::now)), if warn_at.is_some() => {
				warned = true;
				let error = status
					.get()
					.iter()
					.find_map(|s| s.last_error().map(|e| format!("{e:#}")))
					.unwrap_or_else(|| String::from("no answer"));
				tracing::warn!(
					relay = %relay,
					error = %error,
					"cannot reach the iroh relay: clients released before the Stencil relay cannot \
					 reach this node by endpoint id until it does"
				);
			},
		}
	}
}
