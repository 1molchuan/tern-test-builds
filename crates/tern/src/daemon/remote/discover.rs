//! Finding hosts to connect to: the ones the user added ([`super::hosts`])
//! and tailnet peers running Tern.
//!
//! The tailnet rule: an online peer counts when it is tagged `tag:tern`
//! (without a probe), or when a QUIC handshake to its [`DEFAULT_PORT`] with
//! Tern's ALPN reaches the point where the server presents its host key
//! (within [`PROBE_TIMEOUT`]; nothing is pinned or sent, and the probe
//! hangs up as soon as the handshake is done). Peers already added (by
//! name, `MagicDNS` name or address) are listed once, as added.

use std::{fmt, net::SocketAddr, sync::Arc, time::Duration};

use parking_lot::Mutex;

use super::{DEFAULT_PORT, HostSpec, hosts, tailscale, tls};

/// How long a probe waits for a peer's host key.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(800);
/// The tag that marks a tailnet node as a Tern host without probing.
pub const TAG: &str = "tag:tern";

/// A host to offer the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
	/// What to call it.
	pub name:   String,
	/// How to connect.
	pub spec:   HostSpec,
	/// Where it came from.
	pub source: PeerSource,
}

/// Where a [`Peer`] came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerSource {
	/// The user added it.
	Configured,
	/// A tailnet node running Tern.
	Tailscale {
		/// Its OS, as Tailscale reports it.
		os:     String,
		/// Its owner's login.
		login:  String,
		/// Online now.
		online: bool,
	},
}

impl fmt::Display for PeerSource {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Configured => f.write_str("added"),
			Self::Tailscale { os, login, .. } => write!(f, "tailscale ({os}, {login})"),
		}
	}
}

/// The hosts the user added, then tailnet peers running Tern. Blocks for
/// up to about a second (the probes run in parallel), and a round trip
/// more for a host that answered to hear the probe hang up.
pub fn discover() -> Vec<Peer> {
	let _span = tracing::debug_span!("remote_discover").entered();
	let configured = hosts().into_iter().map(|h| h.spec).collect();
	merge(configured, tailscale::peers().unwrap_or_default(), probe_all)
}

/// The `configured` hosts, then those of the tailnet's `nodes` that run
/// Tern: online, not added already (by name, `MagicDNS` name or address),
/// and tagged [`TAG`] or answering; `answers` probes the untagged ones'
/// [`DEFAULT_PORT`]s and says of each, in order, whether it answered.
fn merge(
	configured: Vec<HostSpec>,
	nodes: Vec<tailscale::Node>,
	answers: impl FnOnce(&[SocketAddr]) -> Vec<bool>,
) -> Vec<Peer> {
	let mut peers: Vec<Peer> = configured
		.into_iter()
		.map(|spec| Peer { name: spec.name(), spec, source: PeerSource::Configured })
		.collect();
	let candidates: Vec<tailscale::Node> = nodes
		.into_iter()
		.filter(|n| n.online && n.ip.is_some())
		.filter(|n| {
			let ip = n.ip.map(|ip| ip.to_string()).unwrap_or_default();
			!peers
				.iter()
				.any(|p| [n.name.as_str(), n.dns.as_str(), ip.as_str()].contains(&p.spec.host.as_str()))
		})
		.collect();
	let tagged = |n: &tailscale::Node| n.tags.iter().any(|t| t == TAG);
	let probed: Vec<SocketAddr> = candidates
		.iter()
		.filter(|n| !tagged(n))
		.filter_map(|n| n.ip)
		.map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
		.collect();
	// One answer per untagged candidate, in order: a tagged one takes none.
	let mut answered = answers(&probed).into_iter();
	peers.extend(
		candidates
			.into_iter()
			.filter(|n| tagged(n) || answered.next().unwrap_or(false))
			.map(|n| {
				let host = if n.dns.is_empty() {
					n.ip.map(|ip| ip.to_string()).unwrap_or_default()
				} else {
					n.dns.clone()
				};
				Peer {
					name:   n.name,
					spec:   HostSpec { host, port: DEFAULT_PORT, user: None },
					source: PeerSource::Tailscale { os: n.os, login: n.login, online: n.online },
				}
			}),
	);
	peers
}

/// Whether each address answers as a Tern host (probed in parallel).
fn probe_all(addrs: &[SocketAddr]) -> Vec<bool> {
	let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
	else {
		return vec![false; addrs.len()];
	};
	runtime.block_on(async {
		let probes: Vec<_> = addrs
			.iter()
			.map(|&addr| {
				tokio::spawn(tracing::Instrument::instrument(
					probe(addr),
					tracing::debug_span!("remote_probe", address = %addr),
				))
			})
			.collect();
		let mut out = Vec::with_capacity(probes.len());
		for probe in probes {
			out.push(probe.await.unwrap_or(false));
		}
		out
	})
}

/// Whether `addr` presents a Tern host key: the handshake takes whichever
/// it presents, then the probe closes the connection and waits (up to
/// [`PROBE_TIMEOUT`]) for the host's answering close, so the host lets the
/// connection go at once instead of holding its handshake slot until its
/// deadline.
async fn probe(addr: SocketAddr) -> bool {
	let seen = Arc::new(Mutex::new(None));
	let Ok(config) = tls::probe_config(Arc::clone(&seen), PROBE_TIMEOUT) else {
		return false;
	};
	let local = if addr.is_ipv6() {
		SocketAddr::from(([0u16; 8], 0))
	} else {
		SocketAddr::from(([0u8; 4], 0))
	};
	let Ok(endpoint) = noq::Endpoint::client(local) else {
		return false;
	};
	if let Ok(connecting) = endpoint.connect_with(config, addr, "tern")
		&& let Ok(Ok(conn)) = tokio::time::timeout(PROBE_TIMEOUT, connecting).await
	{
		conn.close(0u32.into(), b"probe");
		let _ = tokio::time::timeout(PROBE_TIMEOUT, endpoint.wait_all_draining()).await;
	}
	seen.lock().is_some()
}

#[cfg(test)]
mod tests {
	use std::net::{IpAddr, Ipv4Addr};

	use super::*;

	/// An online tailnet node at `100.64.0.<n>` with `tags`.
	fn node(name: &str, n: u8, tags: &[&str]) -> tailscale::Node {
		tailscale::Node {
			name:   name.to_owned(),
			dns:    format!("{name}.tail1234.ts.net"),
			ip:     Some(IpAddr::V4(Ipv4Addr::new(100, 64, 0, n))),
			os:     String::from("linux"),
			online: true,
			login:  String::from("can@github"),
			tags:   tags.iter().map(|t| (*t).to_owned()).collect(),
		}
	}

	/// Port [`DEFAULT_PORT`] of `100.64.0.<n>`.
	fn addr(n: u8) -> SocketAddr {
		SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, n)), DEFAULT_PORT)
	}

	#[test]
	fn added_hosts_come_first_and_tailnet_peers_need_the_tag_or_an_answer() {
		let configured: Vec<HostSpec> = ["devbox.tail1234.ts.net", "can@laptop", "100.64.0.3:9000"]
			.iter()
			.map(|s| s.parse().expect("spec"))
			.collect();
		let offline = tailscale::Node { online: false, ..node("old", 9, &[]) };
		let nodes = vec![
			node("devbox", 1, &[]),
			node("laptop", 2, &[TAG]),
			node("byip", 3, &[]),
			node("ci", 4, &["tag:ci", TAG]),
			node("nas", 5, &[]),
			node("printer", 6, &[]),
			offline,
		];
		let mut asked = Vec::new();
		let peers = merge(configured.clone(), nodes, |addrs| {
			asked = addrs.to_vec();
			addrs.iter().map(|a| *a == addr(5)).collect()
		});
		assert_eq!(
			asked,
			vec![addr(5), addr(6)],
			"only new, online, untagged nodes are probed (added ones match by DNS name, short name \
			 or address)"
		);
		let listed: Vec<(&str, &HostSpec, bool)> = peers
			.iter()
			.map(|p| (p.name.as_str(), &p.spec, p.source == PeerSource::Configured))
			.collect();
		let ci =
			HostSpec { host: String::from("ci.tail1234.ts.net"), port: DEFAULT_PORT, user: None };
		let nas = HostSpec { host: String::from("nas.tail1234.ts.net"), ..ci.clone() };
		assert_eq!(listed, vec![
			("devbox.tail1234.ts.net", &configured[0], true),
			("laptop", &configured[1], true),
			("100.64.0.3", &configured[2], true),
			("ci", &ci, false),
			("nas", &nas, false),
		]);
	}

	#[test]
	#[cfg(all(unix, not(target_os = "ios")))]
	fn a_probe_sees_a_tern_host_key_hangs_up_and_gives_up_on_silence_in_time() {
		use std::{net::UdpSocket, time::Instant};
		let dir = tempfile::tempdir().expect("tmp");
		let host = tls::HostKey::load_or_create(dir.path()).expect("host key");
		let config = tls::server_config(&host, Duration::from_secs(5)).expect("server config");
		let (tx, rx) = crossbeam_channel::unbounded();
		let (ended_tx, ended) = crossbeam_channel::unbounded();
		let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
		// The service's listener: its TLS and ALPN on a loopback port. It
		// says how each connection ended.
		let server = std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
				.expect("runtime");
			runtime.block_on(async move {
				let endpoint = noq::Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0)))
					.expect("listen");
				tx.send(endpoint.local_addr().expect("address"))
					.expect("send");
				let accept = async {
					while let Some(incoming) = endpoint.accept().await {
						let ended = ended_tx.clone();
						tokio::spawn(async move {
							let end = match incoming.await {
								Ok(conn) => conn.closed().await,
								Err(error) => error,
							};
							let _ = ended.send(end);
						});
					}
				};
				tokio::select! {
					() = accept => {},
					_ = stopped => {},
				}
			});
		});
		let listening = rx.recv().expect("listening");
		// A port nothing listens on any more.
		let closed = UdpSocket::bind("127.0.0.1:0")
			.and_then(|s| s.local_addr())
			.expect("a free port");
		let started = Instant::now();
		assert_eq!(probe_all(&[listening, closed]), vec![true, false]);
		let took = started.elapsed();
		assert!(
			took < PROBE_TIMEOUT + Duration::from_millis(700),
			"the probes run in parallel and give up after {PROBE_TIMEOUT:?}: took {took:?}"
		);
		// The host heard the probe hang up, long before its handshake
		// deadline would have dropped the connection.
		let end = ended
			.recv_timeout(PROBE_TIMEOUT)
			.expect("the host hears the probe hang up");
		assert!(
			matches!(
				end,
				noq::ConnectionError::ApplicationClosed(_) | noq::ConnectionError::ConnectionClosed(_)
			),
			"closed by the probe, not timed out: {end:?}"
		);
		let _ = stop.send(());
		server.join().expect("the listener stops");
	}
}
