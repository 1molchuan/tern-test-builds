//! iroh: reaching a host by its endpoint id (its host key) wherever it is —
//! hole-punched when the networks allow, else through the relay — without
//! Tailscale. The relay and the pkarr server (where hosts publish, signed
//! with their key, which relay they sit behind) are Stencil's own
//! ([`RELAY`], [`PKARR`]).
//!
//! The service binds one endpoint with the host key ([`server`]); a client
//! process shares one endpoint with a throwaway key among all its links
//! ([`client`]), on a runtime of its own that outlives any one link.
//!
//! Both reach the relay and the pkarr server through the HTTP(S) proxy the
//! environment names (on macOS without one, the network settings' HTTPS
//! proxy; [`proxy_for`]), checking their certificates against
//! the OS trust store ([`ca_tls`]). A client dials an endpoint id through
//! its own relay at once while it asks the pkarr server where the host is,
//! so a host on Stencil's relay is reached even when it could not publish
//! or the pkarr server is out of reach; a dial that fails says which part
//! did ([`DialError`]).

use std::{fmt, net::IpAddr, time::Duration};

use iroh::{
	Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, Watcher as _,
	address_lookup::{
		EndpointInfo, PkarrError, PkarrRelayClient, PkarrResolver, memory::MemoryLookup,
	},
	endpoint::{
		ConnectWithOptsError, ConnectingError, ConnectionError, QuicTransportConfig, RelayStatus,
		presets,
	},
};
use parking_lot::Mutex;
use url::Url;

use super::tls::{ALPN, KEEP_ALIVE, congestion};

/// The relay every Tern endpoint uses by default.
pub(super) const RELAY: &str = "https://iroh.stencil.so";
/// The pkarr server hosts publish to and clients resolve from.
pub(super) const PKARR: &str = "https://iroh.stencil.so/pkarr";

/// Where an endpoint finds relayed paths and other endpoints.
#[derive(Clone, Debug)]
pub(super) struct Infra {
	/// The relay (`None`: direct paths only).
	pub relay: Option<RelayUrl>,
	/// Whether to probe the relay for QUIC address discovery on its default
	/// port (UDP `7842`), where an endpoint learns its public address for
	/// hole punching. An `iroh-relay` serves it only when configured to
	/// (`enable_quic_addr_discovery`, off by default, which needs TLS) and
	/// UDP 7842 reaches it; Stencil's does not.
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

	/// No relay and no pkarr server: direct paths only.
	const fn none() -> Self {
		Self { relay: None, qad: false, pkarr: None }
	}

	/// The proxy the relay is reached through ([`proxy_for`]); a proxy the
	/// environment names that the relay client cannot use is logged and
	/// skipped.
	fn relay_proxy(&self) -> Option<Url> {
		let relay = self.relay.as_ref()?;
		proxy_for(relay)
			.inspect_err(|error| {
				tracing::warn!(relay = %relay, error = %error, "iroh relay proxy ignored");
			})
			.ok()
			.flatten()
	}

	/// An endpoint builder using them, probing the relay for the public
	/// address when it serves [`Self::qad`], through `proxy` when given,
	/// trusting what [`ca_tls`] trusts (its pkarr clients take the
	/// endpoint's TLS configuration).
	fn builder(&self, proxy: Option<Url>) -> iroh::endpoint::Builder {
		let relay = self.relay.clone().map_or(RelayMode::Disabled, |url| {
			// From a bare URL: QUIC address discovery on the default port.
			let config = if self.qad {
				RelayConfig::from(url)
			} else {
				RelayConfig::new(url, None)
			};
			RelayMode::Custom(RelayMap::from(config))
		});
		let builder = Endpoint::builder(presets::Minimal)
			.relay_mode(relay)
			.ca_tls_config(ca_tls())
			.alpns(vec![ALPN.to_vec()]);
		match proxy {
			Some(proxy) => builder.proxy_url(proxy),
			None => builder,
		}
	}
}

/// The certificates the relay and the pkarr server are checked against:
/// the OS trust store (the keychain on macOS, the certificate store on
/// Windows; on Linux the system bundle, or `SSL_CERT_FILE`/`SSL_CERT_DIR`),
/// as for Tern's other HTTPS. A TLS-inspecting proxy (Zscaler and the like)
/// whose root is installed there is trusted; one whose root is not fails
/// the TLS handshake, which the relay's and pkarr's errors say. A system
/// without a trust store (a bare container) gets the bundled Mozilla roots,
/// with a warning, rather than no endpoint at all.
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
						"no OS trust store: the iroh relay and pkarr server are checked against bundled roots"
					);
					CaTlsConfig::embedded().server_cert_verifier(provider)
				})
		},
	))
}

/// The HTTP(S) proxy the environment names for `target`, picked as reqwest
/// (which carries iroh's pkarr requests) picks it, so the relay and the
/// pkarr server are reached the same way: `HTTPS_PROXY` for an `https`
/// target, `HTTP_PROXY` for `http`, else `ALL_PROXY` (each also in lower
/// case), and none when `NO_PROXY` lists the target's host (`*`, a domain
/// with its subdomains, an IP address or network). A proxy without a scheme
/// is `http://`. `Ok(None)`: no proxy.
///
/// # Errors
/// When the proxy named is not an `http` or `https` URL (iroh's relay
/// client tunnels with `CONNECT` only).
///
/// On macOS, where none of those variables is set (a launchd service, an
/// app opened from the Dock), the HTTPS proxy and bypass list of the
/// network settings count as `HTTPS_PROXY` and `NO_PROXY`
/// (`stencil_platform::net::system_https_proxy`).
pub(super) fn proxy_for(target: &Url) -> Result<Option<Url>, String> {
	#[cfg(target_os = "macos")]
	if PROXY_NAMES
		.iter()
		.all(|name| std::env::var_os(name).is_none())
		&& let Some((proxy, bypass)) = stencil_platform::net::system_https_proxy()
	{
		return proxy_in(target, |name| match name {
			"HTTPS_PROXY" => Some(proxy.clone()),
			"NO_PROXY" => Some(bypass.clone()),
			_ => None,
		});
	}
	proxy_in(target, |name| std::env::var(name).ok())
}

/// Every variable [`proxy_in`] reads.
#[cfg(target_os = "macos")]
const PROXY_NAMES: [&str; 8] = [
	"HTTPS_PROXY",
	"https_proxy",
	"HTTP_PROXY",
	"http_proxy",
	"ALL_PROXY",
	"all_proxy",
	"NO_PROXY",
	"no_proxy",
];

/// [`proxy_for`] with the environment variables `var` gives.
fn proxy_in(target: &Url, var: impl Fn(&str) -> Option<String>) -> Result<Option<Url>, String> {
	// The first of the pair that is set counts, even blank (none then).
	let first = |names: [&'static str; 2]| {
		names
			.into_iter()
			.find_map(|name| Some((name, var(name)?)))
			.filter(|(_, value)| !value.trim().is_empty())
	};
	let Some(host) = target.host_str() else {
		return Ok(None);
	};
	if first(["NO_PROXY", "no_proxy"]).is_some_and(|(_, list)| bypasses(&list, host)) {
		return Ok(None);
	}
	let specific = match target.scheme() {
		"https" => first(["HTTPS_PROXY", "https_proxy"]),
		"http" => first(["HTTP_PROXY", "http_proxy"]),
		_ => None,
	};
	let Some((name, raw)) = specific.or_else(|| first(["ALL_PROXY", "all_proxy"])) else {
		return Ok(None);
	};
	let raw = raw.trim();
	let parsed = if raw.contains("://") {
		Url::parse(raw)
	} else {
		Url::parse(&format!("http://{raw}"))
	};
	match parsed {
		Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {
			Ok(Some(url))
		},
		Ok(url) => {
			Err(format!("{name}={}: only http:// and https:// proxies are supported", shown(&url)))
		},
		Err(error) => Err(format!("{name}: {error}")),
	}
}

/// Whether the `NO_PROXY` list `list` names `host` (as reqwest reads it).
fn bypasses(list: &str, host: &str) -> bool {
	let host = host.trim_start_matches('[').trim_end_matches(']');
	let ip = host.parse::<IpAddr>().ok();
	list
		.split(',')
		.map(str::trim)
		.filter(|entry| !entry.is_empty())
		.any(|entry| {
			if entry == "*" {
				return true;
			}
			if let Some(ip) = ip {
				return in_network(entry, ip);
			}
			let domain = entry.strip_prefix('.').unwrap_or(entry);
			// The domain itself, or a subdomain (`.` right before it).
			host.eq_ignore_ascii_case(domain)
				|| (host.len() > domain.len()
					&& host.as_bytes()[host.len() - domain.len() - 1] == b'.'
					&& host
						.get(host.len() - domain.len()..)
						.is_some_and(|tail| tail.eq_ignore_ascii_case(domain)))
		})
}

/// Whether `ip` is the address `entry` or in its network (`10.0.0.0/8`).
fn in_network(entry: &str, ip: IpAddr) -> bool {
	let (net, bits) = entry
		.split_once('/')
		.map_or((entry, None), |(net, bits)| (net, Some(bits)));
	let Ok(net) = net.parse::<IpAddr>() else {
		return false;
	};
	let Some(bits) = bits else {
		return net == ip;
	};
	let Ok(bits) = bits.parse::<u32>() else {
		return false;
	};
	let (net, ip, width) = match (net, ip) {
		(IpAddr::V4(net), IpAddr::V4(ip)) => {
			(u128::from(u32::from(net)), u128::from(u32::from(ip)), 32)
		},
		(IpAddr::V6(net), IpAddr::V6(ip)) => (u128::from(net), u128::from(ip), 128),
		_ => return false,
	};
	bits <= width && (net ^ ip).checked_shr(width - bits).unwrap_or(0) == 0
}

/// `url` without its credentials, for logs.
fn shown(url: &Url) -> String {
	let mut url = url.clone();
	let _ = url.set_username("");
	let _ = url.set_password(None);
	url.to_string()
}

/// What to tell someone whose relay or pkarr server is out of reach.
const PROXY_HINT: &str = "behind an HTTP proxy? give the service HTTPS_PROXY (and NO_PROXY)";
/// What to tell someone whose relay or pkarr server presented a
/// certificate the OS trust store does not vouch for ([`ca_tls`]).
pub(super) const TRUST_HINT: &str = "a TLS-inspecting proxy (Zscaler and the like)? install its \
                                     root certificate in the system trust store (the System \
                                     keychain on macOS)";

/// Whether the relay or pkarr `error` is a certificate this host does not
/// trust (rustls says `invalid peer certificate: UnknownIssuer`).
pub(super) fn untrusted(error: &str) -> bool {
	error.contains("certificate")
}

/// What to tell someone whose relay or pkarr server failed with `error`.
fn advice(error: &str) -> &'static str {
	if untrusted(error) {
		TRUST_HINT
	} else {
		PROXY_HINT
	}
}

/// The least idle timeout of an iroh connection: iroh keeps the relay path
/// open this long (its `RELAY_PATH_MAX_IDLE_TIMEOUT`), so a connection
/// that dies sooner never fails over to it when its direct path goes.
const CONNECTION_IDLE: Duration = Duration::from_secs(30);
/// How long a direct path may go silent (three [`KEEP_ALIVE`]s missed)
/// before it is abandoned and the connection carries on over the relay.
const PATH_IDLE: Duration = Duration::from_millis(3_500);

/// iroh's transport settings with ours: keep-alives as for direct
/// connections on the connection and on every path, dead direct paths
/// dropped after [`PATH_IDLE`], the idle timeout (`idle`, at least
/// [`CONNECTION_IDLE`]: losing a path is iroh's to survive, not a lost
/// connection), the initial congestion window and stream limits (see
/// [`super::tls`]).
pub(super) fn transport(idle: Duration, bidi: u32, uni: u32) -> QuicTransportConfig {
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

/// The service's endpoint: the host key as its identity, published to
/// `infra`'s pkarr server — its relay only, or its direct addresses when
/// it has no relay ([`publish`]). It serves whether or not the relay and
/// the pkarr server answer; their trouble is logged, once per outage.
///
/// # Errors
/// When the sockets cannot be bound.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) async fn server(
	secret: iroh::SecretKey,
	infra: &Infra,
	idle: Duration,
) -> Result<Endpoint, String> {
	let proxy = infra.relay_proxy();
	if let (Some(relay), Some(proxy)) = (&infra.relay, &proxy) {
		tracing::info!(relay = %relay, proxy = %shown(proxy), "iroh relay through a proxy");
	}
	let mut builder = infra
		.builder(proxy)
		.secret_key(secret)
		.transport_config(transport(idle, 2, 0));
	if let Some(pkarr) = &infra.pkarr {
		builder = builder
			.address_lookup(Publisher {
				pkarr:   pkarr.clone().into(),
				relayed: infra.relay.is_some(),
			})
			.address_lookup(PkarrResolver::builder(pkarr.clone().into()));
	}
	let endpoint = builder.bind().await.map_err(|e| e.to_string())?;
	if let Some(relay) = &infra.relay {
		tokio::spawn(tracing::Instrument::instrument(
			watch_relay(endpoint.home_relay_status(), relay.clone()),
			tracing::debug_span!("iroh_relay_watch"),
		));
	}
	Ok(endpoint)
}

/// How long the relay may be out of reach (from the start, or after it
/// was connected) before that is worth a warning.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const RELAY_GRACE: Duration = Duration::from_secs(15);

/// Logs the service's relay connection: when it is up, and one warning
/// (with why) per outage longer than [`RELAY_GRACE`]. Ends with the
/// endpoint.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
				let error = relay_error(&status.get());
				tracing::warn!(
					relay = %relay,
					error = %error,
					hint = advice(&error),
					"cannot reach the iroh relay: clients cannot reach this host by endpoint id until it does"
				);
			},
		}
	}
}

/// Why no relay in `status` is connected, as far as iroh knows.
fn relay_error(status: &[RelayStatus]) -> String {
	status
		.iter()
		.find_map(|s| s.last_error().map(|e| format!("{e:#}")))
		.unwrap_or_else(|| String::from("no answer"))
}

/// The first wait before publishing again after a failure; it doubles with
/// each failure in a row, up to the republish interval.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const PUBLISH_RETRY: Duration = Duration::from_secs(1);
/// How long one publish may take (the HTTP client has no timeout: a
/// server that takes the connection and never answers would hold it).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(30);

/// The service's publisher to a pkarr server (iroh's, with backoff and
/// logging of our own: see [`publish`]).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Debug)]
struct Publisher {
	/// The pkarr server.
	pkarr:   Url,
	/// Whether the endpoint has a relay: then only the relay is published
	/// (no IP addresses on a public server), else its direct addresses.
	relayed: bool,
}

/// [`Publisher`] at work: iroh hands it the endpoint's addresses when they
/// change; its task publishes them.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Debug)]
struct Publishing {
	/// The latest addresses, for the task.
	latest: tokio::sync::watch::Sender<Option<iroh::address_lookup::EndpointData>>,
	/// What of them is published.
	filter: iroh::address_lookup::AddrFilter,
	/// The task, stopped with the endpoint.
	task:   tokio::task::AbortHandle,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl Drop for Publishing {
	fn drop(&mut self) {
		self.task.abort();
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl iroh::address_lookup::AddressLookupBuilder for Publisher {
	fn into_address_lookup(
		self,
		endpoint: &Endpoint,
	) -> Result<
		impl iroh::address_lookup::AddressLookup,
		iroh::address_lookup::AddressLookupBuilderError,
	> {
		let dns = endpoint.dns_resolver()?.clone();
		let client = PkarrRelayClient::new(self.pkarr.clone(), endpoint.tls_config().clone(), dns);
		let (latest, receiver) = tokio::sync::watch::channel(None);
		let task = tokio::spawn(tracing::Instrument::instrument(
			publish(client, self.pkarr, endpoint.secret_key().clone(), receiver),
			tracing::debug_span!("iroh_publish"),
		));
		let filter = if self.relayed {
			iroh::address_lookup::AddrFilter::relay_only()
		} else {
			iroh::address_lookup::AddrFilter::unfiltered()
		};
		Ok(Publishing { latest, filter, task: task.abort_handle() })
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl iroh::address_lookup::AddressLookup for Publishing {
	fn publish(&self, data: &iroh::address_lookup::EndpointData) {
		let data = data.apply_filter(&self.filter).into_owned();
		self.latest.send_replace(Some(data));
	}
}

/// Publishes the endpoint's addresses from `latest` (signed with `secret`)
/// through `client` to `pkarr`: when they change, and every iroh republish
/// interval. A failure is retried with backoff from [`PUBLISH_RETRY`], and
/// warned about once per run of failures (the first: what failed, where,
/// and the proxy hint); the endpoint serves through its relay meanwhile.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
async fn publish(
	client: PkarrRelayClient,
	pkarr: Url,
	secret: iroh::SecretKey,
	mut latest: tokio::sync::watch::Receiver<Option<iroh::address_lookup::EndpointData>>,
) {
	use iroh::address_lookup::{DEFAULT_PKARR_TTL, DEFAULT_REPUBLISH_INTERVAL};
	let mut failures = 0_u32;
	let mut published = false;
	loop {
		let data = latest
			.borrow_and_update()
			.clone()
			.filter(iroh::address_lookup::EndpointData::has_addrs);
		let wait = match data {
			None => None,
			Some(data) => {
				let info = EndpointInfo::from_parts(secret.public(), data);
				let sent = match info.to_pkarr_signed_packet(&secret, DEFAULT_PKARR_TTL) {
					Ok(packet) => tokio::time::timeout(PUBLISH_TIMEOUT, client.publish(&packet))
						.await
						.map_err(|_| String::from("timed out"))
						.and_then(|sent| sent.map_err(|e| pkarr_error(&e))),
					Err(error) => Err(format!("{error:#}")),
				};
				match sent {
					Ok(()) => {
						if failures > 0 {
							tracing::warn!(pkarr = %pkarr, failures, "published to pkarr again");
						} else if !published {
							tracing::info!(pkarr = %pkarr, "published to pkarr");
						}
						(failures, published) = (0, true);
						Some(DEFAULT_REPUBLISH_INTERVAL)
					},
					Err(error) => {
						failures = failures.saturating_add(1);
						let retry = PUBLISH_RETRY
							.saturating_mul(1_u32 << (failures - 1).min(16))
							.min(DEFAULT_REPUBLISH_INTERVAL);
						if failures == 1 {
							tracing::warn!(
								pkarr = %pkarr,
								error = %error,
								hint = advice(&error),
								"cannot publish this host to pkarr (retrying with backoff): clients \
								 that know its endpoint id still reach it through Stencil's relay when \
								 it is on it"
							);
						} else {
							tracing::debug!(pkarr = %pkarr, error = %error, failures, ?retry, "pkarr publish failed again");
						}
						Some(retry)
					},
				}
			},
		};
		tokio::select! {
			changed = latest.changed() => if changed.is_err() {
				return;
			},
			() = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {},
		}
	}
}

/// A pkarr failure as people read it: the status the server answered with
/// when it did, else the whole chain (`connection timed out`).
fn pkarr_error(error: &(dyn std::error::Error + 'static)) -> String {
	match pkarr_status(error) {
		Some(status) => format!("the server answered {status}"),
		None => format!("{error:#}"),
	}
}

/// The HTTP status a pkarr server answered with, when that is what
/// `error` (iroh's, which boxes it) is.
fn pkarr_status(error: &(dyn std::error::Error + 'static)) -> Option<u16> {
	let mut next = Some(error);
	while let Some(error) = next {
		let pkarr = error.downcast_ref::<PkarrError>().or_else(|| {
			error
				.downcast_ref::<n0_error::AnyError>()
				.or_else(|| {
					error
						.downcast_ref::<std::sync::Arc<n0_error::AnyError>>()
						.map(AsRef::as_ref)
				})
				.and_then(n0_error::AnyError::downcast_ref::<PkarrError>)
		});
		if let Some(PkarrError::HttpRequest { status, .. }) = pkarr {
			return Some(status.as_u16());
		}
		next = error.source();
	}
	None
}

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
				let mut builder = infra.builder(infra.relay_proxy());
				if let Some(pkarr) = &infra.pkarr {
					builder = builder.address_lookup(PkarrResolver::builder(pkarr.clone().into()));
				}
				if let Some(lookup) = lookup {
					builder = builder.address_lookup(lookup);
				}
				let made = builder
					.bind()
					.await
					.map(|endpoint| Client {
						runtime: tokio::runtime::Handle::current(),
						endpoint,
						infra,
					})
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
	let infra = Infra { relay: Some(url(relay)?), qad: false, pkarr: Some(url(pkarr)?) };
	let mut slot = OVERRIDE.lock();
	match &mut *slot {
		Some(set) => set.infra = infra,
		None => *slot = Some(Override { infra, lookup: MemoryLookup::new() }),
	}
	Ok(())
}

/// Why a dial over iroh failed: which part of the way did not work.
#[derive(Debug)]
pub(super) enum DialError {
	/// The dial failed for a reason of its own (the host refused, the
	/// endpoint is closed …).
	Failed(String),
	/// This side cannot reach its relay, so nothing relayed gets through.
	Relay {
		/// The relay.
		relay: RelayUrl,
		/// Why, as iroh last saw it.
		error: String,
	},
	/// The pkarr server does not know the endpoint (the host is not
	/// running, or cannot publish), and nothing answered through the relay.
	NotPublished {
		/// The host's endpoint id.
		id:    EndpointId,
		/// The pkarr server.
		pkarr: RelayUrl,
		/// The relay it was tried through anyway.
		relay: Option<RelayUrl>,
	},
	/// The pkarr server could not be asked, and nothing answered through
	/// the relay.
	Pkarr {
		/// The pkarr server.
		pkarr: RelayUrl,
		/// Why.
		error: String,
		/// The relay it was tried through anyway.
		relay: Option<RelayUrl>,
	},
	/// Where the host is is known, but no path to it worked in time (it is
	/// down, or lost its relay connection).
	NoPath {
		/// The host's endpoint id.
		id:    EndpointId,
		/// The relay it is published behind (or was tried through).
		relay: Option<RelayUrl>,
		/// What the attempt ended with.
		error: String,
	},
}

impl fmt::Display for DialError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let via = |relay: &Option<RelayUrl>| {
			relay
				.as_ref()
				.map_or_else(|| String::from("directly"), |r| format!("through relay {r}"))
		};
		match self {
			Self::Failed(error) => f.write_str(error),
			Self::Relay { relay, error } => {
				write!(f, "iroh relay {relay} unreachable: {error} ({})", advice(error))
			},
			Self::NotPublished { id, pkarr, relay } => write!(
				f,
				"endpoint {} not found at pkarr {pkarr}, and no answer {}: is `tern remote serve` \
				 running there, and can it reach the relay?",
				id.fmt_short(),
				via(relay)
			),
			Self::Pkarr { pkarr, error, relay } if untrusted(error) => write!(
				f,
				"pkarr {pkarr} unreachable ({error}; {TRUST_HINT}), and no answer {}",
				via(relay)
			),
			Self::Pkarr { pkarr, error, relay } => {
				write!(f, "pkarr {pkarr} unreachable ({error}), and no answer {}", via(relay))
			},
			Self::NoPath { id, relay, error } => {
				write!(f, "no path to endpoint {} {}: {error}", id.fmt_short(), via(relay))
			},
		}
	}
}

/// Connects `client` to endpoint `id` with Tern's ALPN, on the endpoint's
/// runtime: through the endpoint's relay at once (a host on the same relay
/// needs no pkarr record) while iroh asks the pkarr server where else it
/// is. `timeout` bounds silence as for direct connections, and the dial:
/// past [`EXPLAIN_AT`] of it the dial goes on while it finds out why it
/// has not connected, which it answers with by the end of `timeout`.
///
/// # Errors
/// Which part of the way failed.
pub(super) async fn connect(
	client: &Client,
	id: EndpointId,
	timeout: Duration,
) -> Result<iroh::endpoint::Connection, DialError> {
	let endpoint = client.endpoint.clone();
	let options =
		iroh::endpoint::ConnectOptions::new().with_transport_config(transport(timeout, 0, 1 << 16));
	let addr = match client.relay() {
		Some(relay) => EndpointAddr::new(id).with_relay_url(relay.clone()),
		None => EndpointAddr::new(id),
	};
	let mut attempt = client.runtime.spawn(tracing::Instrument::instrument(
		async move {
			let connecting = match endpoint.connect_with_opts(addr, ALPN, options).await {
				Ok(connecting) => connecting,
				Err(error) => {
					let lost = matches!(error, ConnectWithOptsError::NoAddress { .. });
					return Err((lost, format!("{error:#}")));
				},
			};
			connecting.await.map_err(|error| {
				let lost = matches!(&error, ConnectingError::ConnectionError {
					source: ConnectionError::TimedOut,
					..
				});
				(lost, format!("{error:#}"))
			})
		},
		tracing::debug_span!("iroh_connect"),
	));
	// What an attempt came to: connected, or why not and whether that is
	// for want of a path (worth explaining).
	let joined = |done: Result<Result<_, (bool, String)>, tokio::task::JoinError>| {
		done.unwrap_or_else(|e| Err((false, e.to_string())))
	};
	let budget = timeout.mul_f32(EXPLAIN_FOR);
	let failed = match tokio::time::timeout(timeout.mul_f32(EXPLAIN_AT), &mut attempt).await {
		Ok(done) => match joined(done) {
			Ok(conn) => return Ok(conn),
			Err((false, error)) => return Err(DialError::Failed(error)),
			// Over already: only why is left to find out.
			Err((true, error)) => {
				let why = client
					.runtime
					.spawn(explain(client.clone(), id, error, budget));
				return Err(
					why.await
						.unwrap_or_else(|e| DialError::Failed(e.to_string())),
				);
			},
		},
		Err(_) => String::from("timed out"),
	};
	let mut explain = client
		.runtime
		.spawn(explain(client.clone(), id, failed, budget));
	tokio::select! {
		done = &mut attempt => match joined(done) {
			Ok(conn) => {
				explain.abort();
				Ok(conn)
			},
			Err((false, error)) => {
				explain.abort();
				Err(DialError::Failed(error))
			},
			Err((true, error)) => Err((&mut explain).await.unwrap_or(DialError::Failed(error))),
		},
		why = &mut explain => {
			attempt.abort();
			Err(why.unwrap_or_else(|e| DialError::Failed(e.to_string())))
		},
	}
}

/// The share of a dial's time after which, not connected yet, it starts
/// finding out why ([`connect`]).
const EXPLAIN_AT: f32 = 0.6;
/// The share of a dial's time that finding out why may take: asking the
/// pkarr server ([`connect`]).
const EXPLAIN_FOR: f32 = 0.3;

/// Why `client` has not reached `id`, which its attempt ended (or is
/// stuck) with `cause`: its relay is out of reach, or else what the pkarr
/// server (asked within `budget`) says.
async fn explain(client: Client, id: EndpointId, cause: String, budget: Duration) -> DialError {
	let relay = client.infra.relay.clone();
	if let Some(relay) = &relay {
		let status = client.endpoint.home_relay_status().get();
		if !status.iter().any(RelayStatus::is_connected) {
			return DialError::Relay { relay: relay.clone(), error: relay_error(&status) };
		}
	}
	let Some(pkarr) = client.infra.pkarr.clone() else {
		return DialError::NoPath { id, relay, error: cause };
	};
	match tokio::time::timeout(budget, lookup(&client.endpoint, &pkarr, id)).await {
		Err(_) => DialError::Pkarr { pkarr, error: String::from("timed out"), relay },
		Ok(Ok(Some(info))) => {
			let published = info.relay_urls().next().cloned();
			DialError::NoPath { id, relay: published.or(relay), error: cause }
		},
		Ok(Ok(None)) => DialError::NotPublished { id, pkarr, relay },
		Ok(Err(error)) => DialError::Pkarr { pkarr, error, relay },
	}
}

/// What the pkarr server `pkarr` holds for endpoint `id` (`None`: no
/// record), asked with `endpoint`'s TLS roots and DNS resolver (and the
/// environment's proxy, see [`proxy_for`]).
///
/// # Errors
/// Why the server could not be asked, or its answer not read.
async fn lookup(
	endpoint: &Endpoint,
	pkarr: &RelayUrl,
	id: EndpointId,
) -> Result<Option<EndpointInfo>, String> {
	let dns = endpoint.dns_resolver().map_err(|e| e.to_string())?.clone();
	let client = PkarrRelayClient::new(pkarr.clone().into(), endpoint.tls_config().clone(), dns);
	match client.resolve(id).await {
		Ok(packet) => EndpointInfo::from_pkarr_signed_packet(&packet)
			.map(Some)
			.map_err(|e| format!("{e:#}")),
		Err(error) if pkarr_status(&error) == Some(404) => Ok(None),
		Err(error) => Err(pkarr_error(&error)),
	}
}

/// Where the pkarr server `pkarr` says endpoint `id` is: the relay it
/// sits behind, else its direct addresses (`None`: no record). For
/// diagnostics: it binds an endpoint of its own for the one request.
///
/// # Errors
/// Why the server could not be asked.
pub(super) async fn resolve(pkarr: &RelayUrl, id: EndpointId) -> Result<Option<String>, String> {
	let endpoint = Infra::none()
		.builder(None)
		.bind()
		.await
		.map_err(|e| e.to_string())?;
	let found = lookup(&endpoint, pkarr, id).await;
	endpoint.close().await;
	Ok(found?.map(|info| {
		if let Some(relay) = info.relay_urls().next() {
			return relay.to_string();
		}
		let addrs: Vec<String> = info.ip_addrs().map(ToString::to_string).collect();
		format!("direct addresses {}", addrs.join(", "))
	}))
}

/// Whether an endpoint gets through to `infra`'s relay within `timeout`
/// (through the environment's proxy, see [`proxy_for`]). For diagnostics:
/// it binds an endpoint of its own.
///
/// # Errors
/// Why it did not: iroh's last error with the relay, and the proxy used.
pub(super) async fn probe_relay(infra: &Infra, timeout: Duration) -> Result<(), String> {
	if infra.relay.is_none() {
		return Err(String::from("no relay configured"));
	}
	let proxy = infra.relay_proxy();
	let endpoint = infra
		.builder(proxy.clone())
		.bind()
		.await
		.map_err(|e| e.to_string())?;
	let reached = tokio::time::timeout(timeout, endpoint.online()).await;
	let status = endpoint.home_relay_status().get();
	endpoint.close().await;
	match (reached, proxy) {
		(Ok(()), _) => Ok(()),
		(Err(_), None) => Err(relay_error(&status)),
		(Err(_), Some(proxy)) => {
			Err(format!("{} (through proxy {})", relay_error(&status), shown(&proxy)))
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// [`proxy_in`] for `target` with the variables `vars` set.
	fn proxy(target: &str, vars: &[(&str, &str)]) -> Result<Option<String>, String> {
		let target = Url::parse(target).expect("url");
		proxy_in(&target, |name| {
			vars
				.iter()
				.find(|(n, _)| *n == name)
				.map(|(_, v)| (*v).to_owned())
		})
		.map(|p| p.map(|u| u.to_string()))
	}

	#[test]
	fn the_relay_goes_through_the_proxy_the_environment_names_for_it() {
		let relay = "https://iroh.stencil.so/";
		assert_eq!(proxy(relay, &[]), Ok(None));
		// An https target takes HTTPS_PROXY, not HTTP_PROXY; ALL_PROXY else.
		assert_eq!(
			proxy(relay, &[("HTTP_PROXY", "http://plain:1"), ("HTTPS_PROXY", "http://corp:3128")]),
			Ok(Some(String::from("http://corp:3128/")))
		);
		assert_eq!(proxy(relay, &[("HTTP_PROXY", "http://plain:1")]), Ok(None));
		assert_eq!(
			proxy(relay, &[("all_proxy", "corp:8080")]),
			Ok(Some(String::from("http://corp:8080/")))
		);
		assert_eq!(
			proxy("http://127.0.0.1:9/", &[("http_proxy", "http://u:p@corp:1")]),
			Ok(Some(String::from("http://u:p@corp:1/")))
		);
		// NO_PROXY: the host, a parent domain, `*`, an address or network.
		let https = ("HTTPS_PROXY", "http://corp:3128");
		for no in ["iroh.stencil.so", ".stencil.so", "stencil.so", "*", "example.com, STENCIL.so"] {
			assert_eq!(proxy(relay, &[https, ("NO_PROXY", no)]), Ok(None), "{no}");
		}
		for no in ["tencil.so", "other.stencil.so", "10.0.0.0/8"] {
			assert!(proxy(relay, &[https, ("no_proxy", no)]).is_ok_and(|p| p.is_some()), "{no}");
		}
		let ip = "https://10.1.2.3/";
		assert_eq!(proxy(ip, &[https, ("NO_PROXY", "10.0.0.0/8")]), Ok(None));
		assert_eq!(proxy(ip, &[https, ("NO_PROXY", "10.1.2.3")]), Ok(None));
		assert!(proxy(ip, &[https, ("NO_PROXY", "10.1.3.0/24")]).is_ok_and(|p| p.is_some()));
		// The relay client cannot use a SOCKS proxy: said, credentials left out.
		let socks =
			proxy(relay, &[("ALL_PROXY", "socks5://me:secret@corp:1080")]).expect_err("socks");
		assert!(socks.contains("ALL_PROXY=socks5://corp:1080"), "{socks}");
	}

	#[test]
	fn the_relay_and_pkarr_are_checked_against_the_os_trust_store() {
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		let tls = runtime.block_on(async {
			let endpoint = Infra::none().builder(None).bind().await.expect("binds");
			// What the relay client, the DNS resolver and every pkarr client
			// (`lookup`, `Publisher`) are made with.
			let tls = format!("{:?}", endpoint.tls_config());
			endpoint.close().await;
			tls
		});
		// rustls-platform-verifier's, not the bundled roots'
		// `WebPkiServerVerifier`.
		assert!(tls.contains("verifier: Verifier {"), "{tls}");
		assert!(untrusted("invalid peer certificate: UnknownIssuer"));
		assert!(!untrusted("connection refused"));
		assert!(
			DialError::Relay {
				relay: RELAY.parse().expect("url"),
				error: String::from("invalid peer certificate: UnknownIssuer"),
			}
			.to_string()
			.contains(TRUST_HINT)
		);
	}
}
