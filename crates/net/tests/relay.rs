//! Nodes that no direct way reaches, through the Stencil relay on loopback
//! (`testing::relay`, a stand-in for the relay service): a relayed
//! connection names its peer like any other, a node the relay does not know
//! is answered at once, relayed connections outlive their links' redials and
//! the relay's restart, and a direct way that answers is preferred. How
//! fast a link and a dial get there: a dial's QUIC `Initial` goes with its
//! request for a route on a v2 relay (and waits for the route on v1), a
//! link to a TLS relay comes up past connections whose handshake stalls,
//! and a relay that refuses the node's proof says so to a dial.
//!
//! Run: `cargo test -p stencil-net --features testing --test relay --
//! --nocapture`.

mod support;

use std::{
	net::{Ipv4Addr, UdpSocket},
	sync::Arc,
	time::Duration,
};

use stencil_net::{
	Net, NetError, NodeKey, PathKind, PeerBook, ProtocolOpts, Way, WayError,
	direct::Candidates,
	infra::{Infra, ProxyMode},
	relay::{self, RelayError, RelayIdentity, RelayLink, RelayTarget, Relaying, Stages},
	testing::{
		AllowAll, StaticBook,
		relay::{Behaviour, LoopbackRelay, Slow, Stalls},
		shim::{Fault, Shim},
	},
	tls::{self, ClientAuth, TlsOpts},
};
use tokio::time::{Instant, timeout};

use crate::support::{BENCH, LOOPBACK, WAIT, measure, ms};

/// A node on loopback linked to `relay` (no proxy), dialing by `book`.
fn node(relay: &LoopbackRelay, book: Arc<dyn PeerBook>) -> Net {
	let key = NodeKey::generate_ephemeral().expect("a node key");
	let mut config = support::config(key, vec![BENCH], book, Arc::new(AllowAll), LOOPBACK);
	config.infra = Infra { relay: Some(RelayTarget::new(relay.url())), proxy: ProxyMode::Off };
	Net::bind(config).expect("the node binds")
}

/// Waits until `count` nodes hold links to `relay`.
async fn linked(relay: &LoopbackRelay, count: usize) {
	let deadline = Instant::now() + WAIT;
	while relay.links() < count {
		assert!(Instant::now() < deadline, "{count} nodes link to the relay in time");
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
}

/// A dialer endpoint (node `key`) linked to `relay` as a raw node, not a
/// runtime: what Tern's client binds.
fn raw_dialer(relay: &LoopbackRelay, key: &NodeKey) -> relay::Bound {
	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
	let relaying = Relaying {
		identity: RelayIdentity::of(key),
		target:   relay.target(),
		proxy:    ProxyMode::Off,
	};
	relay::bind(socket, noq::EndpointConfig::default(), None, Some(relaying), Candidates::None)
		.expect("an endpoint")
}

/// Waits until `link` is up.
async fn up(link: &RelayLink) {
	timeout(WAIT, async {
		while !link.is_up() {
			tokio::time::sleep(Duration::from_millis(2)).await;
		}
	})
	.await
	.expect("the link comes up");
}

/// The node TLS settings the raw dialer uses.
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

/// How late a slow relay's frames reach the dialer.
const SLOW: Duration = Duration::from_millis(400);

/// A raw dialer's handshake with a serving node through a relay (v1 alone
/// when `v1_only`) whose frames reach the dialer [`SLOW`] late, once its
/// link is up: how long the handshake took from the dial, and the dial's
/// stages.
async fn slow_dial(v1_only: bool) -> (Duration, Stages) {
	let key = NodeKey::generate_ephemeral().expect("a key");
	let slow = Some(Slow { node: key.id(), by: SLOW });
	let relay = LoopbackRelay::with(Behaviour { v1_only, slow, ..Behaviour::default() })
		.await
		.expect("the relay starts");
	let b = node(&relay, Arc::new(StaticBook::default()));
	support::serve(b.listen(BENCH, ProtocolOpts::default()).expect("listen"));
	let bound = raw_dialer(&relay, &key);
	let link = bound.link.clone().expect("a relay link");
	linked(&relay, 2).await;
	up(&link).await;
	let config =
		tls::node_client_config(&key, Some(b.id()), Arc::default(), &opts(), None).expect("a config");
	let start = Instant::now();
	let reaching = link.reaching(b.id(), WAIT).await.expect("a way to b");
	let connecting = bound
		.endpoint
		.connect_with(config, reaching.addr(), "stencil-node")
		.expect("a dial");
	let quic = tokio::select! {
		quic = timeout(WAIT, connecting) => quic.expect("the handshake ends").expect("the handshake"),
		refused = reaching.refusal() => panic!("the relay refused the dial: {refused}"),
	};
	let took = start.elapsed();
	let stages = link.stages(b.id());
	quic.close(0u32.into(), b"done");
	b.shutdown().await;
	(took, stages)
}

/// On a v2 relay a dial's QUIC `Initial` goes with its request for a route:
/// with the relay's answers [`SLOW`] late, the handshake is done one slow
/// leg after the dial, not two (the route's, then the handshake's).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dial_on_a_v2_relay_sends_its_initial_before_the_route() {
	let (took, stages) = slow_dial(false).await;
	measure("relay.slow_v2_handshake_ms", ms(took));
	let (Some(sent), Some(routed)) = (stages.sent, stages.routed) else {
		panic!("the dial sent and was routed: {stages:?}");
	};
	assert!(sent < routed, "the Initial left before the route arrived: {stages:?}");
	assert!(took < SLOW + SLOW / 2, "one slow leg, not two: {took:?}");
}

/// On a v1 relay a dial waits for its route, as before v2: its `Initial`
/// leaves once the route arrives, and the handshake takes two slow legs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dial_on_a_v1_relay_waits_for_the_route() {
	let (took, stages) = slow_dial(true).await;
	measure("relay.slow_v1_handshake_ms", ms(took));
	let (Some(sent), Some(routed)) = (stages.sent, stages.routed) else {
		panic!("the dial sent and was routed: {stages:?}");
	};
	assert!(sent >= routed, "the Initial waited for the route: {stages:?}");
	assert!(took >= SLOW * 2, "the route's leg, then the handshake's: {took:?}");
}

/// A relay that refuses the node's proof ends the link with its reason,
/// and a dial waiting on the link reports it rather than timing out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_proof_is_reported_to_the_dial() {
	let relay = LoopbackRelay::with(Behaviour { refuse_proofs: true, ..Behaviour::default() })
		.await
		.expect("the relay starts");
	let key = NodeKey::generate_ephemeral().expect("a key");
	let bound = raw_dialer(&relay, &key);
	let link = bound.link.clone().expect("a relay link");
	let peer = NodeKey::generate_ephemeral().expect("a key").id();
	let start = Instant::now();
	let error = link.reach(peer, WAIT).await.expect_err("refused");
	assert!(
		matches!(error, RelayError::Closed { reason: "protocol", .. }),
		"the relay's reason: {error:?}"
	);
	assert!(start.elapsed() < WAIT / 2, "reported, not timed out: {:?}", start.elapsed());
	assert_eq!(relay.registrations(), 0);
}

/// A relay that refuses the node's proof is redialed with backoff, as a
/// failed dial is, not in a loop: over two seconds the link dials a
/// handful of times (at about 0, 0.25, 0.7 and 1.6 s), not dozens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_proof_is_redialed_with_backoff() {
	let relay = LoopbackRelay::with(Behaviour { refuse_proofs: true, ..Behaviour::default() })
		.await
		.expect("the relay starts");
	let key = NodeKey::generate_ephemeral().expect("a key");
	let bound = raw_dialer(&relay, &key);
	tokio::time::sleep(Duration::from_secs(2)).await;
	let dials = relay.accepted();
	drop(bound);
	assert!((2..=8).contains(&dials), "{dials} dials in 2 s");
	assert_eq!(relay.registrations(), 0);
}

/// A link to a TLS relay races its connections: the first two the relay
/// accepts stall their handshake, and the link comes up on the third
/// without waiting for them; only it registers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tls_link_comes_up_past_stalled_handshakes() {
	let stall = Duration::from_secs(5);
	let tls = Some(Stalls { first: 2, by: stall });
	let relay = LoopbackRelay::with(Behaviour { tls, ..Behaviour::default() })
		.await
		.expect("the relay starts");
	let key = NodeKey::generate_ephemeral().expect("a key");
	let start = Instant::now();
	let bound = raw_dialer(&relay, &key);
	let link = bound.link.clone().expect("a relay link");
	up(&link).await;
	let took = start.elapsed();
	measure("relay.raced_link_ms", ms(took));
	assert!(took < stall / 2, "up without the stalled connections: {took:?}");
	linked(&relay, 1).await;
	assert_eq!(relay.accepted(), 3, "the dial raced three connections");
	assert_eq!(relay.registrations(), 1, "one of them carries the link");
}

/// A server node `b` serving the bench protocol, and a client node `a`
/// whose only direct way to `b` is a shim that drops everything: `a`
/// reaches `b` through the relay alone.
struct Pair {
	relay: LoopbackRelay,
	a:     Net,
	b:     Net,
	_shim: Shim,
}

/// [`Pair`], both linked.
async fn pair() -> Pair {
	let relay = LoopbackRelay::start().await.expect("the relay starts");
	let b = node(&relay, Arc::new(StaticBook::default()));
	support::serve(b.listen(BENCH, ProtocolOpts::default()).expect("listen"));
	let shim = Shim::start(b.local_addr().expect("b's address"))
		.await
		.expect("the shim");
	shim.set(Fault::Blackhole);
	let book = StaticBook::new([(b.id(), vec![Way::from(shim.addr())])]);
	let a = node(&relay, Arc::new(book));
	linked(&relay, 2).await;
	Pair { relay, a, b, _shim: shim }
}

/// A node whose direct way is black-holed is reached through the relay:
/// the connection is relayed on both ends, names each peer, carries an
/// echo and a megabyte, and the relay registered each node once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_no_direct_way_reaches_is_reached_through_the_relay() {
	let Pair { relay, a, b, _shim } = pair().await;
	let start = Instant::now();
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	measure("relay.cold_connect_ms", ms(start.elapsed()));
	assert_eq!(conn.path(), PathKind::Relayed);
	assert_eq!(conn.peer().way, Way::Relay);
	assert_eq!(conn.peer().node, b.id());
	assert_eq!(conn.peer().addr, None, "a relayed peer has no address worth showing");
	let echo = support::echo(&conn).await;
	measure("relay.echo_ms", ms(echo));
	let stream = conn.open_stream().await.expect("a stream");
	let (sent, took) = timeout(WAIT, support::sink(stream.send, stream.recv, 1 << 20, None))
		.await
		.expect("the megabyte arrives");
	assert_eq!(sent, 1 << 20);
	measure("relay.megabyte_mbit", support::mbit(sent, took));
	let on_b = b
		.connections()
		.into_iter()
		.find(|info| info.peer.node == a.id())
		.expect("b holds the connection from a");
	assert_eq!(on_b.peer.path, PathKind::Relayed);
	assert_eq!(on_b.peer.way, Way::Relay);
	assert_eq!(relay.registrations(), 2, "each node registered once, by challenge");
	a.shutdown().await;
	b.shutdown().await;
}

/// A node with no link to the relay is answered at once: the dial fails
/// with the relay's `NoPeer`, well inside the race's patience.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_the_relay_does_not_know_is_answered_at_once() {
	let relay = LoopbackRelay::start().await.expect("the relay starts");
	let a = node(&relay, Arc::new(StaticBook::default()));
	linked(&relay, 1).await;
	let absent = NodeKey::generate_ephemeral().expect("key").id();
	let start = Instant::now();
	let failed = timeout(WAIT, a.connect(absent, BENCH))
		.await
		.expect("the connect ends")
		.expect_err("nobody is there");
	let took = start.elapsed();
	measure("relay.no_peer_ms", ms(took));
	let NetError::Unreachable { tried } = failed else {
		panic!("unreachable, not {failed:?}");
	};
	assert!(
		matches!(
			tried.as_slice(),
			[(Way::Relay, WayError::Relay(RelayError::NoPeer(peer)))] if *peer == absent
		),
		"{tried:?}"
	);
	assert!(took < Duration::from_secs(1), "answered at once: {took:?}");
	a.shutdown().await;
}

/// A relayed connection outlives its relay links: the client's link is cut
/// and redialed, then the relay restarts and every link is redialed, and
/// the same connection still echoes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relayed_connection_outlives_link_redials_and_a_relay_restart() {
	let Pair { mut relay, a, b, _shim } = pair().await;
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	let id = conn.stable_id();
	support::echo(&conn).await;

	assert!(relay.disconnect(&a.id()), "a had a link");
	let start = Instant::now();
	timeout(WAIT, support::echo(&conn))
		.await
		.expect("an echo after a's link is redialed");
	measure("relay.redial_echo_ms", ms(start.elapsed()));

	relay.restart().await.expect("the relay restarts");
	linked(&relay, 2).await;
	let start = Instant::now();
	timeout(WAIT, support::echo(&conn))
		.await
		.expect("an echo after the relay restarted");
	measure("relay.restart_echo_ms", ms(start.elapsed()));
	assert_eq!(conn.stable_id(), id, "the same connection");
	assert!(conn.close_reason().is_none(), "never lost");
	a.shutdown().await;
	b.shutdown().await;
}

/// A direct way that answers wins over the relay, which is raced last.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_way_that_answers_beats_the_relay() {
	let relay = LoopbackRelay::start().await.expect("the relay starts");
	let b = node(&relay, Arc::new(StaticBook::default()));
	support::serve(b.listen(BENCH, ProtocolOpts::default()).expect("listen"));
	let book = StaticBook::new([(b.id(), vec![Way::from(b.local_addr().expect("address"))])]);
	let a = node(&relay, Arc::new(book));
	linked(&relay, 2).await;
	let conn = timeout(WAIT, a.connect(b.id(), BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	assert_eq!(conn.path(), PathKind::Direct);
	assert!(matches!(conn.peer().way, Way::Direct { .. }));
	a.shutdown().await;
	b.shutdown().await;
}
