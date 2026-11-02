//! Connections made through the relay move to a direct path once one
//! answers, in place (`stencil_net::direct`): two nodes that know each
//! other only by id end up direct with their streams running; with no
//! direct path they stay relayed; a stream moves to a direct path and back
//! to the relay as one opens and falls silent; a peer without multipath
//! keeps its one path; and a host probes no address for a client it has
//! not authorised.
//!
//! The direct path runs through a shim (`testing::shim`) the test opens
//! and black-holes at will; each node advertises the shim (or a port that
//! answers nothing) as its candidate, since nodes on loopback advertise
//! none by themselves.
//!
//! Run: `cargo test -p stencil-net --features testing --test direct --
//! --nocapture`.

mod support;

use std::{
	net::{Ipv4Addr, SocketAddr, UdpSocket},
	sync::Arc,
	time::Duration,
};

use parking_lot::Mutex;
use stencil_net::{
	Conn, Net, NodeId, NodeKey, PathKind, PeerBook, PeerEventKind, ProtocolOpts,
	direct::Candidates,
	infra::{Infra, ProxyMode},
	relay::{self, RelayIdentity, RelayTarget, Relaying},
	testing::{
		AllowAll, StaticBook,
		relay::LoopbackRelay,
		shim::{Fault, Shim},
	},
	tls::{self, ClientAuth, TlsOpts},
};
use tokio::time::{Instant, timeout};

use crate::support::{BENCH, ECHO, SINK, WAIT, measure, ms};

/// How long a connection may take to move to a direct path once one
/// answers: the dialer probes every 5 s while relayed, and a round's
/// probes go out within a second.
const UPGRADE: Duration = Duration::from_secs(12);

/// A UDP port that takes datagrams and answers none: a candidate nothing
/// answers at. Kept open for the test's life.
fn nowhere() -> (UdpSocket, SocketAddr) {
	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
	let addr = socket.local_addr().expect("its address");
	(socket, addr)
}

/// A free loopback UDP port (taken and given back: the node binds it next).
fn free_port() -> SocketAddr {
	nowhere().1
}

/// A node at `at` on loopback, linked to `relay`, advertising `candidates`
/// and dialing by an empty book: the relay is its only way to anyone.
fn node(relay: &LoopbackRelay, at: SocketAddr, candidates: Candidates) -> Net {
	let key = NodeKey::generate_ephemeral().expect("a node key");
	let book: Arc<dyn PeerBook> = Arc::new(StaticBook::default());
	let mut config = support::config(key, vec![BENCH], book, Arc::new(AllowAll), at);
	config.infra = Infra { relay: Some(RelayTarget::new(relay.url())), proxy: ProxyMode::Off };
	config.candidates = candidates;
	Net::bind(config).expect("the node binds")
}

/// Waits until `count` nodes hold links to `relay`.
async fn linked(relay: &LoopbackRelay, count: usize) {
	timeout(WAIT, async {
		while relay.links() < count {
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
	})
	.await
	.expect("the nodes link to the relay");
}

/// Waits (at most `within`) until `conn` is on `kind`; how long it took.
async fn on(conn: &Conn, kind: PathKind, within: Duration) -> Duration {
	let start = Instant::now();
	let mut changes = conn.path_changes();
	timeout(within, async {
		while conn.path() != kind {
			let _ = changes.changed().await;
		}
	})
	.await
	.unwrap_or_else(|_| panic!("the connection is {kind} within {within:?}"));
	start.elapsed()
}

/// Two nodes knowing each other only by id: `b` serves the bench protocol
/// and advertises the shim in front of it; `a` advertises a port that
/// answers nothing.
struct Pair {
	relay:    LoopbackRelay,
	a:        Net,
	b:        Net,
	shim:     Shim,
	_nowhere: UdpSocket,
}

/// [`Pair`] with the shim set to `fault`, both linked.
async fn pair(fault: Fault) -> Pair {
	let relay = LoopbackRelay::start().await.expect("the relay starts");
	let at = free_port();
	let shim = Shim::start(at).await.expect("the shim");
	shim.set(fault);
	let b = node(&relay, at, Candidates::Fixed(vec![shim.addr()]));
	support::serve(b.listen(BENCH, ProtocolOpts::default()).expect("listen"));
	let (nowhere, sink) = nowhere();
	let a = node(&relay, support::LOOPBACK, Candidates::Fixed(vec![sink]));
	linked(&relay, 2).await;
	Pair { relay, a, b, shim, _nowhere: nowhere }
}

/// Waits until the shim dropped at least `count` datagrams toward `b`:
/// the dialer's probes went out and were lost.
async fn probed(shim: &Shim, count: u64) {
	timeout(UPGRADE, async {
		while shim.dropped().0 < count {
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	})
	.await
	.expect("the dialer probes the direct candidate");
}

/// Nodes that know each other only by id connect through the relay, the
/// connection moves to the direct path on both ends with its streams
/// running and the same connection id, and the next dial goes direct at
/// once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_known_only_by_id_moves_to_a_direct_path() {
	let Pair { relay, a, b, shim, _nowhere } = pair(Fault::Pass).await;
	let mut events = a.events();
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	assert_eq!(conn.peer().path, PathKind::Relayed, "made through the relay");
	let id = conn.stable_id();
	let took = on(&conn, PathKind::Direct, UPGRADE).await;
	measure("direct.upgrade_ms", ms(took));
	assert_eq!(conn.remote_addr(), Some(shim.addr()), "the direct path is the shim's");
	timeout(WAIT, async {
		while !b
			.connections()
			.iter()
			.any(|info| info.peer.node == a.id() && info.path == PathKind::Direct)
		{
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	})
	.await
	.expect("b's end moves too");
	let echo = support::echo(&conn).await;
	measure("direct.echo_ms", ms(echo));
	let stream = conn.open_stream().await.expect("a stream");
	let (sent, took) = timeout(WAIT, support::sink(stream.send, stream.recv, 1 << 20, None))
		.await
		.expect("the megabyte arrives");
	measure("direct.megabyte_mbit", support::mbit(sent, took));
	assert_eq!(conn.stable_id(), id, "the same connection");
	assert_eq!(conn.path(), PathKind::Direct);
	timeout(WAIT, async {
		loop {
			let event = events.recv().await.expect("an event");
			if matches!(event.kind, PeerEventKind::PathChanged { path: PathKind::Direct, .. }) {
				break;
			}
		}
	})
	.await
	.expect("the move is told");

	conn.close(0, b"again");
	drop(conn);
	let again = timeout(WAIT, async {
		loop {
			let conn = a.connect(b.id(), BENCH).await.expect("connect again");
			if conn.close_reason().is_none() {
				break conn;
			}
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	})
	.await
	.expect("the next connect ends");
	assert_eq!(again.peer().path, PathKind::Direct, "the next dial goes direct at once");
	assert_eq!(relay.links(), 2);
	a.shutdown().await;
	b.shutdown().await;
}

/// With the direct path black-holed the connection stays on the relay,
/// after the dialer's probes went out and were lost, and carries data.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_without_a_direct_path_stays_relayed() {
	let Pair { relay: _relay, a, b, shim, _nowhere } = pair(Fault::Blackhole).await;
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	// A round sends several probes to the candidate, all lost.
	probed(&shim, 3).await;
	assert_eq!(conn.path(), PathKind::Relayed);
	support::echo(&conn).await;
	assert_eq!(conn.path(), PathKind::Relayed);
	a.shutdown().await;
	b.shutdown().await;
}

/// One stream runs while the direct path opens (the connection moves to
/// it) and is black-holed again (the silent path is closed and the
/// connection moves back to the relay once the path is silent for the
/// stall window); every byte arrives, on the same connection, which moves
/// to the direct path again once it answers again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relayed_stream_moves_to_direct_and_back_mid_stream() {
	let Pair { relay: _relay, a, b, shim, _nowhere } = pair(Fault::Blackhole).await;
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	let id = conn.stable_id();
	let stream = conn.open_stream().await.expect("a stream");
	let (mut send, mut recv) = (stream.send, stream.recv);
	send.write_all(&[SINK]).await.expect("the sink request");
	let stop = Arc::new(Mutex::new(false));
	let writer = tokio::spawn({
		let stop = Arc::clone(&stop);
		async move {
			let chunk = [7u8; 4096];
			let mut sent = 0u64;
			while !*stop.lock() {
				send.write_all(&chunk).await.expect("a write");
				sent += chunk.len() as u64;
				tokio::time::sleep(Duration::from_millis(2)).await;
			}
			send.finish().expect("the stream finishes");
			sent
		}
	});
	probed(&shim, 1).await;
	shim.set(Fault::Pass);
	let up = on(&conn, PathKind::Direct, UPGRADE).await;
	measure("direct.mid_stream_upgrade_ms", ms(up));
	shim.set(Fault::Blackhole);
	// Silent for the stall window (3 s), then handed back within a look.
	let back = on(&conn, PathKind::Relayed, Duration::from_secs(8)).await;
	measure("direct.fallback_ms", ms(back));
	*stop.lock() = true;
	let sent = timeout(WAIT, writer)
		.await
		.expect("the writer ends")
		.expect("the writer");
	let mut count = [0u8; 8];
	timeout(WAIT, recv.read_exact(&mut count))
		.await
		.expect("the sink's count in time")
		.expect("the sink's count");
	assert_eq!(u64::from_le_bytes(count), sent, "every byte arrived");
	assert_eq!(conn.stable_id(), id, "the same connection");
	assert!(conn.close_reason().is_none(), "never lost");
	shim.set(Fault::Pass);
	let again = on(&conn, PathKind::Direct, UPGRADE).await;
	measure("direct.reupgrade_ms", ms(again));
	support::echo(&conn).await;
	assert_eq!(conn.stable_id(), id, "still the same connection");
	a.shutdown().await;
	b.shutdown().await;
}

/// A dialer endpoint linked to `relay` as a raw node (`key`), not a
/// runtime: what an application with its own process model binds.
fn raw_dialer(relay: &LoopbackRelay, key: &NodeKey, candidates: Candidates) -> relay::Bound {
	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
	let relaying = Relaying {
		identity: RelayIdentity::of(key),
		target:   RelayTarget::new(relay.url()),
		proxy:    ProxyMode::Off,
	};
	relay::bind(socket, noq::EndpointConfig::default(), None, Some(relaying), candidates)
		.expect("an endpoint")
}

/// The node TLS settings the raw ends use.
fn opts() -> TlsOpts {
	TlsOpts {
		alpns:           vec![BENCH],
		idle:            Duration::from_secs(30),
		bidi:            100,
		uni:             100,
		early_data:      false,
		client_auth:     ClientAuth::Optional,
		max_udp_payload: tls::DEFAULT_UDP_PAYLOAD,
		congestion:      tls::Congestion::Cubic,
	}
}

/// Dials `server` through `bound`'s relay link with `config`.
async fn dial_relayed(
	bound: &relay::Bound,
	server: NodeId,
	config: noq::ClientConfig,
) -> noq::Connection {
	let link = bound.link.as_ref().expect("a relay link");
	let addr = link
		.reach(server, WAIT)
		.await
		.expect("a route to the server");
	let connecting = bound
		.endpoint
		.connect_with(config, addr, "stencil-node")
		.expect("a dial");
	timeout(WAIT, connecting)
		.await
		.expect("the handshake ends")
		.expect("the handshake")
}

/// A dialer whose transport has no multipath (an older release) keeps
/// the one relayed path: nothing to negotiate, so no candidates are traded
/// and the connection carries on through the relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_without_multipath_keeps_its_one_relayed_path() {
	let Pair { relay, a: _a, b, shim: _shim, _nowhere } = pair(Fault::Pass).await;
	let key = NodeKey::generate_ephemeral().expect("a key");
	let bound = raw_dialer(&relay, &key, Candidates::Interfaces);
	linked(&relay, 3).await;
	let seen = Arc::new(Mutex::new(None));
	let mut config =
		tls::node_client_config(&key, Some(b.id()), seen, &opts(), None).expect("a config");
	let mut older = noq::TransportConfig::default();
	older.keep_alive_interval(Some(tls::KEEP_ALIVE));
	config.transport_config(Arc::new(older));
	let quic = dial_relayed(&bound, b.id(), config).await;
	let conn = bound.direct.dialed(&Conn::from(quic));
	assert!(
		conn
			.quic()
			.expect("a noq connection")
			.get_local_nat_traversal_addresses()
			.is_err(),
		"no NAT traversal with a peer that has no multipath"
	);
	// The listener's ready byte, then an echo, all through the relay.
	let mut ready = conn.accept_uni().await.expect("the ready stream");
	let mut byte = [0u8];
	ready.read_exact(&mut byte).await.expect("the ready byte");
	let (mut send, mut recv) = conn.open_bi().await.expect("a stream");
	send.write_all(&[ECHO, 9]).await.expect("an echo request");
	recv.read_exact(&mut byte).await.expect("the echo");
	assert_eq!(byte, [9]);
	assert_eq!(conn.path(), PathKind::Relayed);
	b.shutdown().await;
}

/// A host that has not authorised its client probes nothing the client
/// names: the client's own NAT traversal round asks it to probe a port,
/// and the host's socket drops every probe for want of a permit. Once a
/// host authorises its client, the same kind of round reaches the port.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_probes_nothing_for_a_client_it_has_not_authorised() {
	let relay = LoopbackRelay::start().await.expect("the relay starts");
	let host_key = NodeKey::generate_ephemeral().expect("a key");
	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
	let host_at = socket.local_addr().expect("its address");
	let relaying = Relaying {
		identity: RelayIdentity::of(&host_key),
		target:   RelayTarget::new(relay.url()),
		proxy:    ProxyMode::Off,
	};
	let server = tls::server_config(&host_key, &opts()).expect("a server config");
	let host = relay::bind(
		socket,
		noq::EndpointConfig::default(),
		Some(server),
		Some(relaying),
		Candidates::Fixed(vec![host_at]),
	)
	.expect("the host binds");
	let accepted = Arc::new(Mutex::new(Vec::new()));
	let accepting = tokio::spawn({
		let (endpoint, direct, accepted) =
			(host.endpoint.clone(), host.direct.clone(), Arc::clone(&accepted));
		async move {
			while let Some(incoming) = endpoint.accept().await {
				if let Ok(quic) = incoming.await {
					accepted.lock().push(direct.accepted(&Conn::from(quic)));
				}
			}
		}
	});

	// An unauthorised client asks the host to probe `target`.
	let (target, target_at) = nowhere();
	target
		.set_read_timeout(Some(Duration::from_millis(500)))
		.expect("a timeout");
	let key = NodeKey::generate_ephemeral().expect("a key");
	let client = raw_dialer(&relay, &key, Candidates::None);
	linked(&relay, 2).await;
	let config = tls::node_client_config(&key, Some(host_key.id()), Arc::default(), &opts(), None)
		.expect("a config");
	let quic = dial_relayed(&client, host_key.id(), config).await;
	quic
		.add_nat_traversal_address(target_at)
		.expect("a candidate");
	let refused_before = host.direct.refused();
	quic.initiate_nat_traversal_round().expect("a round");
	timeout(WAIT, async {
		while host.direct.refused() == refused_before {
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	})
	.await
	.expect("the host's probe is refused");
	let mut buf = [0u8; 2048];
	assert!(target.recv_from(&mut buf).is_err(), "nothing reaches the target");

	// An authorised client's own dialer task: the host advertises, the
	// client sends its candidates, and the host's probes reach them.
	let (wanted, wanted_at) = nowhere();
	wanted.set_read_timeout(Some(UPGRADE)).expect("a timeout");
	let key = NodeKey::generate_ephemeral().expect("a key");
	let trusted = raw_dialer(&relay, &key, Candidates::Fixed(vec![wanted_at]));
	linked(&relay, 3).await;
	let config = tls::node_client_config(&key, Some(host_key.id()), Arc::default(), &opts(), None)
		.expect("a config");
	let quic = dial_relayed(&trusted, host_key.id(), config).await;
	let _conn = trusted.direct.dialed(&Conn::from(quic));
	timeout(WAIT, async {
		while accepted.lock().len() < 2 {
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	})
	.await
	.expect("the host accepted both");
	accepted.lock()[1].advertise_direct();
	let (len, from) = tokio::task::spawn_blocking(move || wanted.recv_from(&mut buf))
		.await
		.expect("the read")
		.expect("a probe reaches the authorised client's candidate");
	assert!(len > 0);
	assert_eq!(from, host_at, "from the host");
	accepting.abort();
}
