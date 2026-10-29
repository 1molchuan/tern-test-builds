//! The node runtime end to end on loopback: nodes that name each other on
//! every protocol, admission and the limiter in front of the listeners, the
//! listener lifecycle under random sequences, connects that share one
//! handshake, and a maintained link through a network outage.
//!
//! Run: `cargo test -p stencil-net --features testing --test node --
//! --nocapture` (timings print as `MEASURE <name>=<value>`).

mod support;

use std::{
	collections::{HashMap, HashSet},
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
	time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;
use stencil_net::{
	Admission, Admit, ConnectionError, LinkState, ListenError, Listener, Net, NetError, NodeId,
	NodeKey, PathStats, PeerBook, PeerConn, PeerEvent, PeerEventKind, PeerInfo, ProtocolOpts,
	VarInt, Way, close, limit,
	testing::{
		self, AllowAll, AllowSet, StaticBook,
		shim::{Fault, Shim},
	},
};
use tokio::{sync::broadcast::error::RecvError, task::JoinSet, time::timeout};

use crate::support::{LOOPBACK, WAIT, measure, ms, percentile};

/// A protocol both nodes of a test declare.
const P: &[u8] = b"test/p";
/// A second declared protocol.
const Q: &[u8] = b"test/q";
/// A third declared protocol.
const R: &[u8] = b"test/r";
/// A protocol only the dialer declares: the serving node's TLS does not
/// offer it.
const U: &[u8] = b"test/undeclared";

/// A fresh node key.
fn key() -> NodeKey {
	NodeKey::generate_ephemeral().expect("a node key")
}

/// A peer book that knows `node` at `way` alone.
fn book_of(node: &Net, way: Way) -> Arc<dyn PeerBook> {
	Arc::new(StaticBook::new([(node.id(), vec![way])]))
}

/// Every accepted connection lands in `into` with the node that accepted
/// it, until the listener closes.
fn collect(
	mut listener: Listener,
	me: NodeId,
	into: Arc<Mutex<Vec<(NodeId, PeerConn)>>>,
) -> tokio::task::JoinHandle<()> {
	tokio::spawn(async move {
		while let Some(conn) = listener.accept().await {
			into.lock().push((me, conn));
		}
	})
}

/// The quarter megabyte a fresh connection sends first.
#[cfg(target_os = "linux")]
const BURST: u64 = 262_159;

/// A fresh loopback connection's first quarter megabyte loses no data
/// packet, five times over: every GSO batch noq builds at the node
/// runtime's MTU bound fits one UDP send (`tls::JUMBO_UDP_PAYLOAD`). With a
/// bound above it, Linux refused the larger batches whole and noq swallowed
/// the error, so about 30 packets of every burst were lost. Linux only:
/// noq has no GSO on macOS.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quarter_megabyte_on_fresh_loopback_connections_loses_no_packet() {
	for round in 0..5 {
		let mut nodes = testing::mesh(2, &[support::BENCH]).await;
		let client = nodes.pop().expect("two nodes");
		let server = nodes.pop().expect("two nodes");
		support::serve(
			server
				.listen(support::BENCH, ProtocolOpts::default())
				.expect("listen"),
		);
		let conn = timeout(WAIT, client.connect(server.id(), support::BENCH))
			.await
			.expect("the connect ends")
			.expect("connect");
		let stream = conn.open_stream().await.expect("a stream");
		timeout(WAIT, support::sink(stream.send, stream.recv, BURST, None))
			.await
			.expect("the burst ends");
		let stencil_net::Conn::Direct(direct) = conn.conn() else {
			panic!("a direct connection on loopback");
		};
		let stats = direct
			.path_stats(noq::PathId::ZERO)
			.expect("the handshake's path");
		let lost = stats.lost_packets.saturating_sub(stats.lost_plpmtud_probes);
		measure(&format!("burst.round{round}.lost_packets"), lost as f64);
		measure(&format!("burst.round{round}.mtu"), f64::from(stats.current_mtu));
		measure(&format!("burst.round{round}.cwnd"), stats.cwnd as f64);
		assert_eq!(
			lost, 0,
			"round {round}: {lost} data packets lost (MTU {}, cwnd {})",
			stats.current_mtu, stats.cwnd
		);
		drop(conn);
		client.shutdown().await;
		server.shutdown().await;
	}
}

/// Nodes ask each other for an ACK per [`stencil_net::tls::ACK_EVERY`]
/// packets rather than QUIC's two: downloading 16 MiB, the client hears
/// the server's request and sends back at most one datagram per four it
/// takes in (at QUIC's default it would be one per two). Each of those
/// datagrams is a system call on both ends, and without UDP receive offload
/// (macOS) the receiver already spends one per datagram it reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_is_acknowledged_once_per_several_packets() {
	let mut nodes = testing::mesh(2, &[support::BENCH]).await;
	let client = nodes.pop().expect("two nodes");
	let server = nodes.pop().expect("two nodes");
	support::serve(
		server
			.listen(support::BENCH, ProtocolOpts::default())
			.expect("listen"),
	);
	let conn = timeout(WAIT, client.connect(server.id(), support::BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	let before = conn.path_stats().expect("the handshake's path");
	let stream = conn.open_stream().await.expect("a stream");
	timeout(WAIT, support::download(stream.send, stream.recv, 16 << 20))
		.await
		.expect("the download ends");
	let after = conn.path_stats().expect("the handshake's path");
	let came = after.udp_rx.datagrams - before.udp_rx.datagrams;
	let went = after.udp_tx.datagrams - before.udp_tx.datagrams;
	measure("download.datagrams_per_reply", came as f64 / went.max(1) as f64);
	assert!(after.frame_rx.ack_frequency >= 1, "the server asks for its ACK frequency");
	assert!(went * 4 <= came, "{went} datagrams sent back for {came} received");
	drop(conn);
	client.shutdown().await;
	server.shutdown().await;
}

/// A server node and a client node that reaches it through a shim with
/// `latency` each way (so round trips outweigh a loaded host's scheduling
/// noise), connected on the bench protocol.
async fn through_shim(latency: Duration) -> (Net, Net, Shim, PeerConn) {
	let book = Arc::new(StaticBook::default());
	let server =
		support::node(vec![support::BENCH], Arc::new(StaticBook::default()), Arc::new(AllowAll))
			.await;
	let client = support::node(
		vec![support::BENCH],
		Arc::clone(&book) as Arc<dyn PeerBook>,
		Arc::new(AllowAll),
	)
	.await;
	let shim = Shim::start(server.local_addr().expect("the server's address"))
		.await
		.expect("the shim");
	shim.set_latency(latency);
	book.insert(server.id(), vec![Way::from(shim.addr())]);
	support::serve(
		server
			.listen(support::BENCH, ProtocolOpts::default())
			.expect("listen"),
	);
	let conn = timeout(WAIT, client.connect(server.id(), support::BENCH))
		.await
		.expect("the connect ends")
		.expect("connect");
	(server, client, shim, conn)
}

/// Packets `conn` declared lost between `before` and `after`, data and
/// MTU probes alike.
const fn lost_between(before: &PathStats, after: &PathStats) -> u64 {
	after.lost_packets - before.lost_packets
}

/// A path that reorders costs a node no resent data: over a 40 ms round
/// trip, every fifth datagram arrives 10 ms after the rest (as when a
/// sender's transmit queues interleave, several later packets overtaking
/// it), and fewer than 2 % of a megabyte's packets are declared lost. At
/// QUIC's packet threshold of three, about every fifth one would be.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reordering_path_costs_no_resent_packets() {
	let (server, client, shim, conn) = through_shim(Duration::from_millis(20)).await;
	shim.set(Fault::Reorder { every: 5, late: Duration::from_millis(10) });
	let before = conn.path_stats().expect("the handshake's path");
	let stream = conn.open_stream().await.expect("a stream");
	timeout(WAIT, support::sink(stream.send, stream.recv, 1 << 20, None))
		.await
		.expect("the upload ends");
	let after = conn.path_stats().expect("the handshake's path");
	let sent = after.sent_packets - before.sent_packets;
	let lost = lost_between(&before, &after);
	let spurious = after.spurious_congestion_events - before.spurious_congestion_events;
	measure("reorder.sent_packets", sent as f64);
	measure("reorder.lost_packets", lost as f64);
	measure("reorder.spurious_congestion_events", spurious as f64);
	assert!(lost * 50 <= sent, "{lost} of {sent} packets declared lost");
	drop(conn);
	client.shutdown().await;
	server.shutdown().await;
}

/// Tolerating reordering does not slow down finding real loss: over a
/// 20 ms round trip that drops 2 % of datagrams either way, a quarter
/// megabyte arrives within two seconds, and the packets declared lost are
/// the ones the shim dropped (give or take two: an ACK-only packet the
/// shim dropped is never declared, a loss found after the last ACK is not
/// yet).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_loss_is_found_and_resent_promptly() {
	let (server, client, shim, conn) = through_shim(Duration::from_millis(10)).await;
	shim.set(Fault::Drop(2));
	let before = conn.path_stats().expect("the handshake's path");
	let (dropped_before, _) = shim.dropped();
	let start = Instant::now();
	let stream = conn.open_stream().await.expect("a stream");
	timeout(WAIT, support::sink(stream.send, stream.recv, 1 << 18, None))
		.await
		.expect("the upload ends");
	let took = start.elapsed();
	let after = conn.path_stats().expect("the handshake's path");
	let dropped = shim.dropped().0 - dropped_before;
	let lost = lost_between(&before, &after);
	measure("loss.upload_ms", ms(took));
	measure("loss.dropped", dropped as f64);
	measure("loss.lost_packets", lost as f64);
	assert!(took <= Duration::from_secs(2), "a quarter megabyte took {took:?}");
	assert!(lost.abs_diff(dropped) <= 2, "{lost} declared lost for {dropped} dropped");
	drop(conn);
	client.shutdown().await;
	server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_nodes_serve_three_protocols_and_name_each_other() {
	let alpns = [P, Q, R];
	let nodes = testing::mesh(3, &alpns).await;
	let accepted = Arc::new(Mutex::new(Vec::new()));
	let mut serving = Vec::new();
	for net in &nodes {
		for alpn in alpns {
			let listener = net
				.listen(alpn, ProtocolOpts::default())
				.expect("a declared protocol is free to claim");
			serving.push(collect(listener, net.id(), Arc::clone(&accepted)));
		}
	}

	let mut dials = JoinSet::new();
	for from in &nodes {
		for to in &nodes {
			if from.id() == to.id() {
				continue;
			}
			for alpn in alpns {
				let (from, to) = (from.clone(), to.id());
				dials.spawn(async move {
					let conn = from.connect(to, alpn).await;
					(from.id(), to, alpn, conn)
				});
			}
		}
	}
	let mut dialed = HashSet::new();
	let mut held = Vec::new();
	while let Some(joined) = timeout(WAIT, dials.join_next())
		.await
		.expect("every connect ends")
	{
		let (from, to, alpn, conn) = joined.expect("the connect task");
		let conn = conn.unwrap_or_else(|error| {
			panic!("{from} to {to} on {}: {error}", alpn.escape_ascii());
		});
		assert_eq!(conn.peer().node, to, "a dialed conn names the node dialed");
		assert_eq!(conn.alpn(), alpn);
		dialed.insert((from, to, alpn));
		held.push(conn);
	}
	assert_eq!(dialed.len(), 3 * 2 * 3, "every node to every other on every protocol");
	assert_eq!(held.len(), dialed.len(), "every dialed conn held open until the end");

	// A connect returns once the listener took the conn; its push follows.
	let deadline = Instant::now() + WAIT;
	while accepted.lock().len() < dialed.len() {
		assert!(Instant::now() < deadline, "only {} conns accepted", accepted.lock().len());
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	let accepted: HashSet<_> = accepted
		.lock()
		.iter()
		.map(|(me, conn)| (conn.peer().node, *me, conn.alpn()))
		.collect();
	assert_eq!(accepted, dialed, "every accepted conn names its dialer, once per dial");
	for task in serving {
		task.abort();
	}
}

/// An [`AllowSet`] that counts how often it is asked.
struct Counting {
	/// Who is let in.
	allow: AllowSet,
	/// Calls so far.
	calls: AtomicUsize,
}

impl Admission for Counting {
	fn admit(&self, peer: &PeerInfo, alpn: &[u8]) -> Admit {
		self.calls.fetch_add(1, Ordering::SeqCst);
		self.allow.admit(peer, alpn)
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_outside_the_allow_set_is_refused_before_any_listener_and_then_blocked() {
	let (inside, outside) = (key(), key());
	let insider_id = inside.id();
	let admission =
		Arc::new(Counting { allow: AllowSet::new([insider_id]), calls: AtomicUsize::new(0) });
	let target = support::node(
		vec![P],
		Arc::new(StaticBook::default()),
		Arc::clone(&admission) as Arc<dyn Admission>,
	)
	.await;
	let way = Way::from(target.local_addr().expect("the target's address"));
	let outsider = Net::bind(support::config(
		outside,
		vec![P],
		book_of(&target, way.clone()),
		Arc::new(AllowAll),
		LOOPBACK,
	))
	.await
	.expect("the outsider binds");
	let insider = Net::bind(support::config(
		inside,
		vec![P],
		book_of(&target, way),
		Arc::new(AllowAll),
		LOOPBACK,
	))
	.await
	.expect("the insider binds");
	let mut listener = target.listen(P, ProtocolOpts::default()).expect("listen");
	let calls = || admission.calls.load(Ordering::SeqCst);

	let failures = limit::MAX_FAILURES as usize;
	for attempt in 1..=failures {
		let refused = outsider.connect(target.id(), P).await.err();
		assert!(matches!(refused, Some(NetError::Refused { .. })), "attempt {attempt}: {refused:?}");
		assert_eq!(calls(), attempt, "admission is asked once per attempt");
	}
	let blocked = outsider.connect(target.id(), P).await.err();
	assert!(matches!(blocked, Some(NetError::Refused { .. })), "after the limit: {blocked:?}");
	assert_eq!(calls(), failures, "a blocked node is refused before admission is asked");
	assert!(
		timeout(Duration::from_millis(300), listener.accept())
			.await
			.is_err(),
		"the listener never sees the outsider"
	);

	// The limiter counts the node, not its address: another node on the
	// same loopback address still gets in.
	let (dialed, accepted) =
		tokio::join!(insider.connect(target.id(), P), timeout(WAIT, listener.accept()));
	let dialed = dialed.expect("an allowed node on the same address gets in");
	let accepted = accepted
		.expect("delivered in time")
		.expect("the listener is open");
	assert_eq!(dialed.peer().node, target.id());
	assert_eq!(accepted.peer().node, insider_id);
	assert_eq!(calls(), failures + 1);
}

/// splitmix64: a small deterministic generator, so a failing sequence
/// replays from its seed.
struct Rng(u64);

impl Rng {
	/// The next 64 random bits.
	const fn bits(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	/// A number below `n`.
	const fn below(&mut self, n: u64) -> u64 {
		self.bits() % n
	}
}

/// A serving node (declaring P and Q) and a dialer (declaring P, Q and U).
struct Pair {
	/// Listens, drops, closes and shuts down.
	server: Net,
	/// Dials the server.
	dialer: Net,
	/// The server's direct way.
	way:    Way,
}

impl Pair {
	/// Two fresh nodes.
	async fn new() -> Self {
		let book = || Arc::new(StaticBook::default()) as Arc<dyn PeerBook>;
		let server = support::node(vec![P, Q], book(), Arc::new(AllowAll)).await;
		let dialer = support::node(vec![P, Q, U], book(), Arc::new(AllowAll)).await;
		let way = Way::from(server.local_addr().expect("the server's address"));
		Self { server, dialer, way }
	}
}

/// One declared protocol's state on the serving node within a sequence.
#[derive(Default)]
struct Slot {
	/// The live claim, if any.
	listener:  Option<Listener>,
	/// The conns the live listener delivered: (server end, dialer end).
	delivered: Vec<(PeerConn, PeerConn)>,
	/// Whether a listener was dropped or closed since the last claim.
	released:  bool,
}

/// What a sequence does next.
#[derive(Clone, Copy)]
enum Op {
	/// Claim a protocol.
	Listen(&'static [u8]),
	/// Drop its listener.
	Drop(&'static [u8]),
	/// Close its listener.
	Close(&'static [u8]),
	/// Dial the server on a protocol.
	Dial(&'static [u8]),
}

impl Op {
	/// A random op; drops and closes only for held listeners.
	fn pick(rng: &mut Rng, slots: &HashMap<&'static [u8], Slot>) -> Self {
		let held: Vec<&'static [u8]> = [P, Q]
			.into_iter()
			.filter(|alpn| slots.get(alpn).is_some_and(|slot| slot.listener.is_some()))
			.collect();
		let any = [P, Q, U][rng.below(3) as usize];
		let roll = rng.below(100);
		if held.is_empty() {
			return if roll < 40 {
				Self::Listen(any)
			} else {
				Self::Dial(any)
			};
		}
		let one = held[rng.below(held.len() as u64) as usize];
		match roll {
			0..30 => Self::Listen(any),
			30..45 => Self::Drop(one),
			45..55 => Self::Close(one),
			_ => Self::Dial(any),
		}
	}
}

/// What the sequences did, and how long the dials took.
#[derive(Default)]
struct Tally {
	/// Ops run.
	ops:          usize,
	/// Listens tried.
	listens:      usize,
	/// Listens on a protocol released earlier in the sequence.
	relistens:    usize,
	/// Listeners dropped.
	drops:        usize,
	/// Listeners closed.
	closes:       usize,
	/// Dials delivered to a listener.
	served:       usize,
	/// Dials refused as not served.
	not_serving:  usize,
	/// Dials refused for an undeclared protocol.
	no_protocol:  usize,
	/// Sequences ended by a shutdown.
	shutdowns:    usize,
	/// How long each delivered dial took.
	served_took:  Vec<Duration>,
	/// How long each not-served dial took.
	refused_took: Vec<Duration>,
	/// Round trips of delivered conns.
	rtts:         Vec<Duration>,
}

/// Runs `op` against the pair and checks what the lifecycle table says.
async fn run(
	op: Op,
	pair: &Pair,
	slots: &mut HashMap<&'static [u8], Slot>,
	orphans: &mut Vec<(PeerConn, PeerConn)>,
	tally: &mut Tally,
	at: (usize, usize),
) {
	tally.ops += 1;
	match op {
		Op::Listen(alpn) => {
			tally.listens += 1;
			let claim = pair.server.listen(alpn, ProtocolOpts::default());
			if alpn == U {
				assert_eq!(claim.err(), Some(ListenError::NotDeclared), "{at:?}");
				return;
			}
			let slot = slots.entry(alpn).or_default();
			if slot.listener.is_some() {
				assert_eq!(claim.err(), Some(ListenError::AlreadyClaimed), "{at:?}");
				return;
			}
			let listener = claim.unwrap_or_else(|error| {
				panic!("{at:?}: listen on a free protocol (released: {}): {error}", slot.released)
			});
			tally.relistens += usize::from(slot.released);
			slot.listener = Some(listener);
			slot.released = false;
		},
		Op::Drop(alpn) => {
			tally.drops += 1;
			let slot = slots.get_mut(&alpn).expect("a held listener");
			drop(slot.listener.take());
			slot.released = true;
			orphans.append(&mut slot.delivered);
			for (server_end, _) in orphans.iter() {
				assert!(
					server_end.close_reason().is_none(),
					"{at:?}: a delivered conn survives its listener's drop"
				);
			}
		},
		Op::Close(alpn) => {
			tally.closes += 1;
			let slot = slots.get_mut(&alpn).expect("a held listener");
			let listener = slot.listener.take().expect("a held listener");
			listener.close(close::RESTARTING, b"restarting").await;
			slot.released = true;
			for (server_end, dialer_end) in slot.delivered.drain(..) {
				assert!(
					server_end.close_reason().is_some(),
					"{at:?}: close() closes what its listener delivered"
				);
				let heard = timeout(WAIT, dialer_end.closed())
					.await
					.expect("the dialer hears the close");
				assert!(
					matches!(&heard, ConnectionError::ApplicationClosed(closed)
						if closed.error_code == VarInt::from_u32(close::RESTARTING)),
					"{at:?}: {heard:?}"
				);
			}
		},
		Op::Dial(alpn) => {
			if let Some(slot) = slots.get_mut(&alpn)
				&& let Some(listener) = slot.listener.as_mut()
			{
				let start = Instant::now();
				let dial = async {
					let dialed = pair.dialer.dial(&pair.way, None, alpn).await;
					(dialed, start.elapsed())
				};
				let ((dialed, took), accepted) =
					timeout(WAIT, async { tokio::join!(dial, listener.accept()) })
						.await
						.unwrap_or_else(|_| panic!("{at:?}: a served dial hangs"));
				let dialer_end = dialed.unwrap_or_else(|error| panic!("{at:?}: served: {error}"));
				let server_end = accepted.expect("the listener delivers the dial");
				assert_eq!(dialer_end.peer().node, pair.server.id(), "{at:?}");
				assert_eq!(server_end.peer().node, pair.dialer.id(), "{at:?}");
				tally.served += 1;
				tally.served_took.push(took);
				tally.rtts.extend(dialer_end.rtt());
				slot.delivered.push((server_end, dialer_end));
				return;
			}
			let start = Instant::now();
			let refused = timeout(WAIT, pair.dialer.dial(&pair.way, None, alpn))
				.await
				.unwrap_or_else(|_| panic!("{at:?}: an unserved dial hangs"))
				.err();
			let took = start.elapsed();
			if alpn == U {
				assert!(
					matches!(refused, Some(NetError::NoProtocol { alpn }) if alpn == U),
					"{at:?}: {refused:?}"
				);
				tally.no_protocol += 1;
			} else {
				assert!(
					matches!(refused, Some(NetError::NotServing { alpn: got }) if got == alpn),
					"{at:?}: {refused:?}"
				);
				tally.not_serving += 1;
				tally.refused_took.push(took);
			}
		},
	}
}

/// The server's claims are exactly the held listeners: one per protocol.
fn check_claims(server: &Net, slots: &HashMap<&'static [u8], Slot>, at: (usize, usize)) {
	let mut claimed = server.claimed();
	claimed.sort_unstable();
	let mut held: Vec<&'static [u8]> = slots
		.iter()
		.filter(|(_, slot)| slot.listener.is_some())
		.map(|(alpn, _)| *alpn)
		.collect();
	held.sort_unstable();
	assert_eq!(claimed, held, "{at:?}: one claim per live listener");
}

/// Shuts the server down mid-sequence and checks the table's last row:
/// `listen` says `Closed`, pending accepts end, every conn is closed.
async fn shut_down(
	pair: &Pair,
	slots: HashMap<&'static [u8], Slot>,
	orphans: Vec<(PeerConn, PeerConn)>,
	at: (usize, usize),
) {
	pair.server.shutdown().await;
	for alpn in [P, Q] {
		let claim = pair.server.listen(alpn, ProtocolOpts::default());
		assert_eq!(claim.err(), Some(ListenError::Closed), "{at:?}");
	}
	let mut conns = orphans;
	for (_, mut slot) in slots {
		if let Some(mut listener) = slot.listener.take() {
			let next = timeout(WAIT, listener.accept())
				.await
				.expect("accept ends after a shutdown");
			assert!(next.is_none(), "{at:?}: accept returns None after a shutdown");
		}
		conns.append(&mut slot.delivered);
	}
	for (server_end, _) in &conns {
		assert!(server_end.close_reason().is_some(), "{at:?}: a shutdown closes every conn");
	}
	pair.dialer.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn listener_lifecycle_holds_over_ten_thousand_random_sequences() {
	const SEQUENCES: usize = 10_000;
	// One sequence in this many ends with a shutdown (and a fresh pair).
	const SHUTDOWN_ONE_IN: u64 = 200;
	let seed = std::env::var("NET_LIFECYCLE_SEED")
		.ok()
		.and_then(|seed| seed.parse().ok())
		.unwrap_or_else(|| {
			SystemTime::now()
				.duration_since(UNIX_EPOCH)
				.map_or(0, |since| since.as_nanos() as u64)
		});
	println!("lifecycle seed {seed} (replay: NET_LIFECYCLE_SEED={seed})");
	let mut rng = Rng(seed);
	let mut tally = Tally::default();
	let started = Instant::now();
	let mut pair = Pair::new().await;
	for sequence in 0..SEQUENCES {
		let mut slots = HashMap::new();
		let mut orphans = Vec::new();
		let steps = 1 + rng.below(6) as usize;
		for step in 0..steps {
			let op = Op::pick(&mut rng, &slots);
			run(op, &pair, &mut slots, &mut orphans, &mut tally, (sequence, step)).await;
			check_claims(&pair.server, &slots, (sequence, step));
		}
		if rng.below(SHUTDOWN_ONE_IN) == 0 {
			tally.shutdowns += 1;
			shut_down(&pair, slots, orphans, (sequence, steps)).await;
			pair = Pair::new().await;
			continue;
		}
		// What a dropped listener delivered outlives the whole sequence.
		for (server_end, _) in &orphans {
			assert!(server_end.close_reason().is_none(), "sequence {sequence}: an orphan closed");
		}
		for (_, slot) in slots {
			drop(slot.listener);
			orphans.extend(slot.delivered);
		}
		for (server_end, dialer_end) in orphans {
			server_end.close(0, b"done");
			dialer_end.close(0, b"done");
		}
		assert!(pair.server.claimed().is_empty(), "sequence {sequence}: claims left over");
	}
	let elapsed = started.elapsed();
	println!(
		"lifecycle: {SEQUENCES} sequences, {} ops ({} listens, {} after a release, {} drops, {} \
		 closes; dials: {} served, {} not serving, {} no protocol), {} shutdowns, in {:.1} s",
		tally.ops,
		tally.listens,
		tally.relistens,
		tally.drops,
		tally.closes,
		tally.served,
		tally.not_serving,
		tally.no_protocol,
		tally.shutdowns,
		elapsed.as_secs_f64()
	);
	for (what, count) in [
		("listens after a release", tally.relistens),
		("drops", tally.drops),
		("closes", tally.closes),
		("served dials", tally.served),
		("not-serving dials", tally.not_serving),
		("no-protocol dials", tally.no_protocol),
		("shutdowns", tally.shutdowns),
	] {
		assert!(count > 0, "no {what}: the sequences missed a row of the table");
	}

	// A not-served dial ends within a round trip of the handshake: no later
	// than a served one (handshake, then the ready signal) plus a round
	// trip, with a millisecond for scheduling.
	let served = percentile(&mut tally.served_took, 0.5);
	let refused = percentile(&mut tally.refused_took, 0.5);
	let slowest = percentile(&mut tally.refused_took, 1.0);
	let rtt = percentile(&mut tally.rtts, 0.5);
	measure("lifecycle.served_dial_p50_ms", ms(served));
	measure("lifecycle.not_serving_dial_p50_ms", ms(refused));
	measure("lifecycle.not_serving_dial_max_ms", ms(slowest));
	measure("lifecycle.rtt_p50_ms", ms(rtt));
	measure("lifecycle.total_s", elapsed.as_secs_f64());
	let bound = served + rtt + Duration::from_millis(1);
	assert!(refused <= bound, "not serving took {refused:?} at p50, over {bound:?}");
	assert!(slowest < Duration::from_secs(1), "a not-serving dial waited {slowest:?}");
	pair.server.shutdown().await;
	pair.dialer.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hundred_concurrent_connects_make_one_handshake() {
	const CALLERS: usize = 100;
	let nodes = testing::mesh(2, &[P]).await;
	let (a, b) = (&nodes[0], &nodes[1]);
	let mut listener = b.listen(P, ProtocolOpts::default()).expect("listen");
	let mut connects = JoinSet::new();
	for _ in 0..CALLERS {
		let (a, to) = (a.clone(), b.id());
		connects.spawn(async move { a.connect(to, P).await });
	}
	let first = timeout(WAIT, listener.accept())
		.await
		.expect("the handshake reaches the listener")
		.expect("the listener is open");
	assert_eq!(first.peer().node, a.id());

	let mut conns = HashSet::new();
	let mut answered = 0;
	while let Some(joined) = timeout(WAIT, connects.join_next())
		.await
		.expect("every connect ends")
	{
		let conn = joined.expect("the connect task").expect("connect");
		assert_eq!(conn.peer().node, b.id());
		conns.insert(conn.stable_id());
		answered += 1;
	}
	assert_eq!(answered, CALLERS);
	assert_eq!(conns.len(), 1, "every caller holds the one connection");
	assert!(
		timeout(Duration::from_millis(500), listener.accept())
			.await
			.is_err(),
		"a second handshake reached the listener"
	);
	let from_a = b
		.connections()
		.into_iter()
		.filter(|info| info.peer.node == a.id() && info.alpn == P)
		.count();
	measure("concurrent_connect.handshakes", from_a as f64);
	assert_eq!(from_a, 1, "the target holds one connection from the dialer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blacked_out_peer_stalls_then_is_lost_and_its_link_comes_back() {
	// Lost must land inside the outage: at most a keep-alive after the last
	// packet heard, plus the idle timeout, before the network returns.
	const IDLE: Duration = Duration::from_millis(3600);
	const OUTAGE: Duration = Duration::from_secs(5);
	let (book_a, book_b) = (Arc::new(StaticBook::default()), Arc::new(StaticBook::default()));
	let bind = |book: &Arc<StaticBook>| {
		let mut config = support::config(
			key(),
			vec![P],
			Arc::clone(book) as Arc<dyn PeerBook>,
			Arc::new(AllowAll),
			LOOPBACK,
		);
		config.idle = IDLE;
		Net::bind(config)
	};
	let b = bind(&book_b).await.expect("b binds");
	let a = bind(&book_a).await.expect("a binds");
	let shim_b = Shim::start(b.local_addr().expect("b's address"))
		.await
		.expect("b's shim");
	let shim_a = Shim::start(a.local_addr().expect("a's address"))
		.await
		.expect("a's shim");
	book_a.insert(b.id(), vec![Way::from(shim_b.addr())]);
	book_b.insert(a.id(), vec![Way::from(shim_a.addr())]);
	let accepted = Arc::new(Mutex::new(Vec::new()));
	let listener = b.listen(P, ProtocolOpts::default()).expect("listen");
	let serving = collect(listener, b.id(), Arc::clone(&accepted));

	let mut events = a.events();
	let link = a.maintain(b.id(), P);
	let mut state = link.watch();
	timeout(WAIT, state.wait_for(|now| *now == LinkState::Connected))
		.await
		.expect("the link comes up")
		.map(|_| ())
		.expect("the link is maintained");
	// Keep-alives flow and the round trip is known.
	tokio::time::sleep(Duration::from_millis(1500)).await;
	let conn = link.current().expect("the link's connection");

	// Cut the network just after a packet arrived, so the silence starts
	// with the cut.
	let heard = conn.received();
	let deadline = Instant::now() + WAIT;
	while conn.received() == heard {
		assert!(Instant::now() < deadline, "nothing heard on a live link");
		tokio::time::sleep(Duration::from_millis(1)).await;
	}
	let cut = Instant::now();
	shim_a.set(Fault::Blackhole);
	shim_b.set(Fault::Blackhole);

	let (mut last_heard, mut count) = (cut, conn.received());
	let (mut stalled, mut lost, mut restored, mut back) = (None, None, None, None);
	let mut tick = tokio::time::interval(Duration::from_millis(10));
	while back.is_none() {
		tokio::select! {
			_ = tick.tick() => {
				let now = Instant::now();
				assert!(
					now < cut + OUTAGE + WAIT,
					"the link did not come back: stalled {stalled:?}, lost {lost:?}"
				);
				let received = conn.received();
				if lost.is_none() && received != count {
					(last_heard, count) = (now, received);
				}
				if restored.is_none() && now >= cut + OUTAGE {
					shim_a.set(Fault::Pass);
					shim_b.set(Fault::Pass);
					restored = Some(now);
				}
			},
			event = events.recv() => match event {
				Ok(PeerEvent { node, alpn, kind }) if node == b.id() && alpn == P => match kind {
					PeerEventKind::Stalled if stalled.is_none() => stalled = Some(Instant::now()),
					PeerEventKind::Lost { .. } if lost.is_none() => lost = Some(Instant::now()),
					_ => {},
				},
				Ok(_) | Err(RecvError::Lagged(_)) => {},
				Err(RecvError::Closed) => panic!("the event stream ended"),
			},
			changed = state.changed() => {
				changed.expect("the link is maintained");
				let connected = *state.borrow() == LinkState::Connected;
				if restored.is_some() && connected {
					back = Some(Instant::now());
				}
			},
		}
	}
	let stalled = stalled.expect("a Stalled event during the outage");
	let lost = lost.expect("a Lost event during the outage");
	let (restored, back) = (restored.expect("restored"), back.expect("back"));
	let since_heard = |at: Instant| at.saturating_duration_since(last_heard).as_secs_f64();
	measure("blackout.stalled_after_heard_s", since_heard(stalled));
	measure("blackout.stalled_after_cut_s", (stalled - cut).as_secs_f64());
	measure("blackout.lost_after_heard_s", since_heard(lost));
	measure("blackout.idle_s", IDLE.as_secs_f64());
	measure("blackout.back_after_restore_s", (back - restored).as_secs_f64());
	assert!(
		(3.0..=3.5).contains(&since_heard(stalled)),
		"Stalled {:.3} s after the last packet",
		since_heard(stalled)
	);
	assert!(lost > stalled, "Lost comes after Stalled");
	assert!(lost < restored, "Lost lands inside the outage");
	// The idle timer restarts at the first keep-alive sent after the last
	// packet heard, at most a keep-alive interval later.
	let keep_alive = stencil_net::tls::KEEP_ALIVE.as_secs_f64();
	let idle = IDLE.as_secs_f64();
	assert!(
		(idle - 0.05..=idle + keep_alive + 0.3).contains(&since_heard(lost)),
		"Lost {:.3} s after the last packet, idle {idle} s",
		since_heard(lost)
	);
	assert!(
		back - restored <= Duration::from_millis(2500),
		"the link came back {:?} after the network",
		back - restored
	);
	assert!(
		link
			.current()
			.is_some_and(|conn| conn.close_reason().is_none())
	);
	serving.abort();
}
