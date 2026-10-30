//! Nodes that no direct way reaches, through the Stencil relay on loopback
//! (`testing::relay`, the real relay core behind TLS): a relayed connection
//! names its peer like any other, a node the relay does not know is
//! answered at once, relayed connections outlive their links' redials and
//! the relay's restart, and a direct way that answers is preferred.
//!
//! Run: `cargo test -p stencil-net --features testing --test relay --
//! --nocapture`.

mod support;

use std::{sync::Arc, time::Duration};

use stencil_net::{
	Net, NetError, NodeKey, PathKind, PeerBook, ProtocolOpts, Way, WayError,
	infra::{Infra, ProxyMode},
	relay::{RelayError, RelayTarget},
	testing::{
		AllowAll, StaticBook,
		relay::LoopbackRelay,
		shim::{Fault, Shim},
	},
};
use tokio::time::{Instant, timeout};

use crate::support::{BENCH, LOOPBACK, WAIT, measure, ms};

/// A node on loopback linked to `relay` (no proxy), dialing by `book`.
fn node(relay: &LoopbackRelay, book: Arc<dyn PeerBook>) -> Net {
	let key = NodeKey::generate_ephemeral().expect("a node key");
	let mut config = support::config(key, vec![BENCH], book, Arc::new(AllowAll), LOOPBACK);
	config.infra = Infra {
		relay: Some(RelayTarget { url: relay.url(), ca: Some(relay.cert().clone()) }),
		proxy: ProxyMode::Off,
	};
	Net::bind(config).expect("the node binds")
}

/// Waits until `count` nodes hold links to `relay`.
async fn linked(relay: &LoopbackRelay, count: u64) {
	let deadline = Instant::now() + WAIT;
	while relay.relay().metrics().links < count {
		assert!(Instant::now() < deadline, "{count} nodes link to the relay in time");
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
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
/// echo and a megabyte, and the relay registered both nodes over the TLS
/// exporter without a challenge.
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
	assert_eq!(relay.relay().metrics().registrations_exporter, 2);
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

	assert!(relay.relay().disconnect(&a.id()), "a had a link");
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
