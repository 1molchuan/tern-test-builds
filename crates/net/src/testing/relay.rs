//! A relay on loopback for tests.
//!
//! A routing-only stand-in for the relay service (`apps/relay`,
//! `GET /node`), on a plain WebSocket at `http://127.0.0.1:<port>`, or
//! behind TLS at `https://127.0.0.1:<port>` ([`Behaviour::tls`]).
//!
//! It negotiates `stencil-relay.v3` (or v2 at most,
//! [`Behaviour::v2_only`]; or v1 alone, [`Behaviour::v1_only`]), registers
//! nodes by challenge, handles what a node sends behind its answer once the
//! answer checks out, routes datagrams (and v2's peer-addressed ones) and
//! v3's signals, and answers `NoPeer` (and `NoSignal` for a signal to a
//! node whose link is older than v3), as the service does for nodes that
//! keep to the protocol. It has none of the service's limits,
//! idle routes or queue bounds: those are the service's own tests' business
//! (`apps/relay/node_test.go`). What it can do that the service does not,
//! for tests: refuse every proof, be slow toward one node, stall TLS
//! handshakes ([`Behaviour`]).
//!
//! # Example
//! ```ignore
//! let relay = LoopbackRelay::start().await?;
//! let target = relay.target(); // http://127.0.0.1:<port>
//! relay.disconnect(&node); // the node loses its link
//! relay.restart().await?; // every node is asked back
//! ```

use std::{
	collections::HashMap,
	fmt, io,
	io::Cursor,
	net::{Ipv4Addr, SocketAddr},
	sync::{
		Arc,
		atomic::{AtomicU64, AtomicUsize, Ordering},
	},
	time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL};
use parking_lot::Mutex;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
	io::{AsyncRead, AsyncReadExt as _, AsyncWrite},
	net::{TcpListener, TcpStream},
	sync::watch,
	task::JoinHandle,
};
use tokio_rustls::TlsAcceptor;
use tokio_websockets::{Limits, Message, ServerBuilder, WebSocketStream};

use crate::{
	NodeId,
	relay::{
		RelayTarget,
		proto::{self, Frame, MAX_MESSAGE, MAX_SIGNAL, PROTOCOL, PROTOCOL_V2, PROTOCOL_V3, Reason},
		ws,
	},
};

/// How long a restart waits for the old links to close.
const RESTART_GRACE: Duration = Duration::from_secs(3);
/// How long a node has to answer the challenge.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a replaced link is asked to wait, as the service asks.
const REPLACED_RETRY: Duration = Duration::from_secs(30);
/// What one message to a node carries at most.
const BATCH: usize = 64 << 10;
/// The longest upgrade request head it reads.
const HEAD_LIMIT: usize = 8 << 10;

/// How a [`LoopbackRelay`] behaves besides routing
/// ([`LoopbackRelay::with`]). The default: a v3 relay on a plain
/// WebSocket.
#[derive(Clone, Copy, Debug, Default)]
pub struct Behaviour {
	/// Speak `stencil-relay.v1` alone, as relays deployed before v2 do.
	pub v1_only:       bool,
	/// Speak `stencil-relay.v2` at most (v1 to a node that offers only
	/// it), as relays deployed before v3 do.
	pub v2_only:       bool,
	/// Refuse every node's answer to the challenge (`Closing`, reason
	/// `protocol`), as the service refuses a wrong one.
	pub refuse_proofs: bool,
	/// A slow way from the relay to one node.
	pub slow:          Option<Slow>,
	/// Serve TLS with a fresh self-signed certificate
	/// ([`LoopbackRelay::target`] trusts it), stalling some handshakes.
	pub tls:           Option<Stalls>,
}

/// A slow way from the relay to a node ([`Behaviour::slow`]).
///
/// What the relay sends it once it registered (its routes, the datagrams
/// behind them) arrives `by` late, in order. What it sends the relay is not
/// slowed.
#[derive(Clone, Copy, Debug)]
pub struct Slow {
	/// The node.
	pub node: NodeId,
	/// How late.
	pub by:   Duration,
}

/// Stalled TLS handshakes ([`Behaviour::tls`]): the first `first`
/// connections the relay accepts wait `by` before their handshake, as
/// connections landing on a slow edge do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stalls {
	/// How many of the first connections stall.
	pub first: usize,
	/// For how long.
	pub by:    Duration,
}

/// A relay serving on `127.0.0.1` until dropped.
pub struct LoopbackRelay {
	/// Where it listens.
	addr:    SocketAddr,
	/// The registry now serving (a restart starts a fresh one).
	hub:     Arc<Hub>,
	/// How every generation serves.
	front:   Arc<Front>,
	/// The accept loop, which hands the listener back when it stops.
	serving: Option<JoinHandle<TcpListener>>,
}

/// How every generation of a relay serves.
struct Front {
	/// How it behaves.
	behaviour: Behaviour,
	/// Its TLS acceptor and certificate, when it serves TLS.
	tls:       Option<(TlsAcceptor, CertificateDer<'static>)>,
	/// The connections it accepted so far.
	accepted:  AtomicUsize,
}

/// What the accept loop and every link of one generation share.
struct Hub {
	/// Nodes, links and routes.
	state:         Mutex<State>,
	/// Registrations so far.
	registrations: AtomicU64,
	/// Set to `true` to stop accepting and ask every link back.
	stop:          watch::Sender<bool>,
}

/// Nodes, their links and the routes between them.
#[derive(Default)]
struct State {
	/// Each node's current link.
	nodes: HashMap<NodeId, u64>,
	/// The live links, by number.
	links: HashMap<u64, Entry>,
	/// The last link number handed out.
	last:  u64,
}

/// What a link's task sends its node, and when it was queued.
type Queued = (Instant, Out);

/// One live link.
struct Entry {
	/// The node it proved.
	node:     NodeId,
	/// Where it came from.
	observed: SocketAddr,
	/// The protocol version it speaks: 1, 2 or 3.
	version:  u8,
	/// What its task sends the node.
	out:      flume::Sender<Queued>,
	/// Each route's far link and the route's id there.
	routes:   HashMap<u32, (u64, u32)>,
	/// The route to each far link.
	by_far:   HashMap<u64, u32>,
	/// The last route id handed out.
	last:     u32,
}

/// What a link's task sends its node.
enum Out {
	/// An encoded frame.
	Frame(Bytes),
	/// Why the link ends, and how long the node should wait.
	Close(Reason, Duration),
}

impl LoopbackRelay {
	/// A v3 relay on a plain WebSocket on a fresh loopback port.
	///
	/// # Errors
	/// When the port cannot be bound.
	pub async fn start() -> io::Result<Self> {
		Self::with(Behaviour::default()).await
	}

	/// A relay that behaves as `behaviour` says, on a fresh loopback port.
	///
	/// # Errors
	/// When the port cannot be bound, or no certificate can be made for
	/// TLS.
	pub async fn with(behaviour: Behaviour) -> io::Result<Self> {
		let tls = behaviour.tls.map(|_| tls_front()).transpose()?;
		let front = Arc::new(Front { behaviour, tls, accepted: AtomicUsize::new(0) });
		let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
		let addr = listener.local_addr()?;
		let hub = Arc::new(Hub::new());
		let serving = Some(serve(Arc::clone(&hub), Arc::clone(&front), listener));
		Ok(Self { addr, hub, front, serving })
	}

	/// The relay's URL, as a node's `RelayTarget` names it.
	///
	/// # Panics
	/// Never: a socket address is a valid URL authority.
	pub fn url(&self) -> url::Url {
		let scheme = if self.front.tls.is_some() {
			"https"
		} else {
			"http"
		};
		url::Url::parse(&format!("{scheme}://{}", self.addr))
			.expect("a loopback address is a URL host")
	}

	/// The relay as a node's link targets it: its URL, trusting its
	/// certificate when it serves TLS.
	pub fn target(&self) -> RelayTarget {
		RelayTarget { url: self.url(), ca: self.front.tls.as_ref().map(|(_, cert)| cert.clone()) }
	}

	/// Where it listens.
	pub const fn addr(&self) -> SocketAddr {
		self.addr
	}

	/// How many links are registered now.
	pub fn links(&self) -> usize {
		self.hub.state.lock().links.len()
	}

	/// How many registrations it took since it (re)started.
	pub fn registrations(&self) -> u64 {
		self.hub.registrations.load(Ordering::Relaxed)
	}

	/// How many connections it accepted (TLS ones counted before their
	/// handshake) since it started.
	pub fn accepted(&self) -> usize {
		self.front.accepted.load(Ordering::Relaxed)
	}

	/// Closes `node`'s link as a restart would (it is asked back at once);
	/// whether it had one.
	pub fn disconnect(&self, node: &NodeId) -> bool {
		let state = self.hub.state.lock();
		let Some(entry) = state.nodes.get(node).and_then(|link| state.links.get(link)) else {
			return false;
		};
		entry
			.out
			.send((Instant::now(), Out::Close(Reason::Restarting, Duration::ZERO)))
			.is_ok()
	}

	/// Restarts the relay on the same port: every node is asked back and
	/// its link closed, and a fresh registry takes over.
	///
	/// # Errors
	/// When the accept loop cannot be joined (it panicked) or the port
	/// cannot be bound again.
	pub async fn restart(&mut self) -> io::Result<()> {
		self.hub.stop.send_replace(true);
		let listener = match self.serving.take() {
			Some(serving) => serving.await.map_err(io::Error::other)?,
			None => TcpListener::bind(self.addr).await?,
		};
		let deadline = Instant::now() + RESTART_GRACE;
		while !self.hub.state.lock().links.is_empty() && Instant::now() < deadline {
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
		self.hub = Arc::new(Hub::new());
		self.serving = Some(serve(Arc::clone(&self.hub), Arc::clone(&self.front), listener));
		Ok(())
	}
}

impl fmt::Debug for LoopbackRelay {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("LoopbackRelay")
			.field("addr", &self.addr)
			.field("behaviour", &self.front.behaviour)
			.field("links", &self.links())
			.finish_non_exhaustive()
	}
}

impl Drop for LoopbackRelay {
	fn drop(&mut self) {
		self.hub.stop.send_replace(true);
		if let Some(serving) = self.serving.take() {
			serving.abort();
		}
	}
}

impl Hub {
	/// An empty registry.
	fn new() -> Self {
		Self {
			state:         Mutex::default(),
			registrations: AtomicU64::new(0),
			stop:          watch::channel(false).0,
		}
	}
}

impl State {
	/// Registers `node`'s new link, speaking protocol `version`; its number,
	/// and the sender of the link it replaces.
	fn register(
		&mut self,
		node: NodeId,
		observed: SocketAddr,
		version: u8,
		out: flume::Sender<Queued>,
	) -> (u64, Option<flume::Sender<Queued>>) {
		self.last += 1;
		let link = self.last;
		let entry = Entry {
			node,
			observed,
			version,
			out,
			routes: HashMap::new(),
			by_far: HashMap::new(),
			last: 0,
		};
		self.links.insert(link, entry);
		let old = self.nodes.insert(node, link);
		(
			link,
			old.and_then(|old| self.links.get(&old))
				.map(|old| old.out.clone()),
		)
	}

	/// Queues `frame` for `link`'s node.
	fn push(&self, link: u64, frame: Frame<'_>) {
		if let Some(entry) = self.links.get(&link) {
			let _ = entry.out.send((Instant::now(), Out::Frame(encode(frame))));
		}
	}

	/// A fresh route id on `link` (never 0, never one in use).
	fn fresh(&mut self, link: u64) -> u32 {
		let entry = self.links.get_mut(&link).expect("a live link");
		loop {
			entry.last = entry.last.wrapping_add(1);
			if entry.last != 0 && !entry.routes.contains_key(&entry.last) {
				return entry.last;
			}
		}
	}

	/// Answers `near`'s request for a route to `peer`: the far end hears of
	/// a new route first, so it knows it before datagrams arrive.
	fn connect(&mut self, near: u64, peer: NodeId) {
		let Some(far) = self.nodes.get(&peer).copied().filter(|&far| far != near) else {
			self.push(near, Frame::NoPeer { peer });
			return;
		};
		let far_observed = self.links[&far].observed;
		if let Some(&route) = self.links[&near].by_far.get(&far) {
			self.push(near, Frame::Route { peer, route, observed: far_observed });
			return;
		}
		let (near_route, far_route) = (self.fresh(near), self.fresh(far));
		let near_entry = self.links.get_mut(&near).expect("a live link");
		near_entry.routes.insert(near_route, (far, far_route));
		near_entry.by_far.insert(far, near_route);
		let (node, observed) = (near_entry.node, near_entry.observed);
		let far_entry = self.links.get_mut(&far).expect("a live link");
		far_entry.routes.insert(far_route, (near, near_route));
		far_entry.by_far.insert(near, far_route);
		self.push(far, Frame::Route { peer: node, route: far_route, observed });
		self.push(near, Frame::Route { peer, route: near_route, observed: far_observed });
	}

	/// Forwards `datagram`, which `link`'s node sent on `route`, to the
	/// route's far end; dropped without such a route.
	fn forward(&self, link: u64, route: u32, datagram: &[u8]) {
		let far = self
			.links
			.get(&link)
			.and_then(|entry| entry.routes.get(&route));
		if let Some(&(far, route)) = far {
			self.push(far, Frame::Recv { route, datagram });
		}
	}

	/// Forwards `datagram`, which `link`'s node sent to `peer` (v2's
	/// send-to), over its route to `peer`'s link; dropped without one.
	fn send_to(&self, link: u64, peer: NodeId, datagram: &[u8]) {
		let route = self.nodes.get(&peer).and_then(|far| {
			self
				.links
				.get(&link)
				.and_then(|entry| entry.by_far.get(far))
		});
		if let Some(&route) = route {
			self.forward(link, route, datagram);
		}
	}

	/// Hands `payload`, which `near`'s node signaled to `peer` (v3), to
	/// `peer`'s link with the sender and where it came from; answers
	/// `NoPeer` when `peer` has no link (or is the sender), `NoSignal` when
	/// its link is older than v3. Ignored from a link older than v3, or past
	/// [`MAX_SIGNAL`].
	fn signal(&self, near: u64, peer: NodeId, payload: &[u8]) {
		let Some(sender) = self.links.get(&near) else {
			return;
		};
		if sender.version < 3 || payload.len() > MAX_SIGNAL {
			return;
		}
		match self.nodes.get(&peer).copied().filter(|&far| far != near) {
			None => self.push(near, Frame::NoPeer { peer }),
			Some(far) if self.links[&far].version < 3 => self.push(near, Frame::NoSignal { peer }),
			Some(far) => self.push(far, Frame::SignalFrom {
				peer: sender.node,
				observed: sender.observed,
				payload,
			}),
		}
	}

	/// Ends `link`'s route `route` (and its far half, telling that node).
	fn release(&mut self, link: u64, route: u32) {
		let Some(entry) = self.links.get_mut(&link) else {
			return;
		};
		let Some((far, far_route)) = entry.routes.remove(&route) else {
			return;
		};
		entry.by_far.remove(&far);
		if let Some(far_entry) = self.links.get_mut(&far) {
			far_entry.routes.remove(&far_route);
			far_entry.by_far.remove(&link);
		}
		self.push(far, Frame::Gone { route: far_route });
	}

	/// Unregisters `link` (unless a newer link replaced it) and ends its
	/// routes.
	fn remove(&mut self, link: u64) {
		let routes: Vec<u32> = self
			.links
			.get(&link)
			.map_or_default(|entry| entry.routes.keys().copied().collect());
		for route in routes {
			self.release(link, route);
		}
		if let Some(entry) = self.links.remove(&link)
			&& self.nodes.get(&entry.node) == Some(&link)
		{
			self.nodes.remove(&entry.node);
		}
	}
}

/// A TLS acceptor for `127.0.0.1` with a fresh self-signed certificate,
/// and the certificate.
fn tls_front() -> io::Result<(TlsAcceptor, CertificateDer<'static>)> {
	let minted = rcgen::generate_simple_self_signed(vec![Ipv4Addr::LOCALHOST.to_string()])
		.map_err(io::Error::other)?;
	let cert = minted.cert.der().clone();
	let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(minted.signing_key.serialize_der()));
	let provider = Arc::new(rustls::crypto::ring::default_provider());
	let config = rustls::ServerConfig::builder_with_provider(provider)
		.with_safe_default_protocol_versions()
		.map_err(io::Error::other)?
		.with_no_client_auth()
		.with_single_cert(vec![cert.clone()], key)
		.map_err(io::Error::other)?;
	Ok((TlsAcceptor::from(Arc::new(config)), cert))
}

/// Runs the accept loop on `listener` until `hub` stops, then hands the
/// listener back.
fn serve(hub: Arc<Hub>, front: Arc<Front>, listener: TcpListener) -> JoinHandle<TcpListener> {
	tokio::spawn(async move {
		let mut stop = hub.stop.subscribe();
		loop {
			let accepted = tokio::select! {
				accepted = listener.accept() => accepted,
				_ = stop.changed() => break,
			};
			if let Ok((tcp, from)) = accepted {
				let _ = tcp.set_nodelay(true);
				tokio::spawn(accept(Arc::clone(&hub), Arc::clone(&front), tcp, from));
			}
		}
		listener
	})
}

/// Serves the connection `tcp` from `from`: TLS first when the relay
/// serves it (stalled, for the first few), then the link.
async fn accept(hub: Arc<Hub>, front: Arc<Front>, tcp: TcpStream, from: SocketAddr) {
	let behaviour = front.behaviour;
	let Some((acceptor, _)) = &front.tls else {
		front.accepted.fetch_add(1, Ordering::Relaxed);
		return link(hub, behaviour, tcp, from).await;
	};
	let nth = front.accepted.fetch_add(1, Ordering::Relaxed);
	if let Some(stalls) = behaviour.tls
		&& nth < stalls.first
	{
		tokio::time::sleep(stalls.by).await;
	}
	if let Ok(tls) = acceptor.accept(tcp).await {
		link(hub, behaviour, tls, from).await;
	}
}

/// Serves one node's link on `stream` from `from`: the upgrade, the
/// challenge, then its frames until it ends.
async fn link<S>(hub: Arc<Hub>, behaviour: Behaviour, mut stream: S, from: SocketAddr)
where
	S: AsyncRead + AsyncWrite + Unpin,
{
	let Some((head, protocol, version)) = upgrade_head(&mut stream, behaviour).await else {
		return;
	};
	// The head goes back in front of the stream for the upgrade to read.
	let (read, write) = tokio::io::split(stream);
	let stream = tokio::io::join(Cursor::new(head).chain(read), write);
	let Ok(builder) = ServerBuilder::new()
		.limits(Limits::default().max_payload_len(Some(MAX_MESSAGE)))
		.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(protocol))
	else {
		return;
	};
	let Ok((_, mut ws)) = builder.accept(stream).await else {
		return;
	};
	let proved = prove(&mut ws).await.filter(|_| !behaviour.refuse_proofs);
	let Some(node) = proved else {
		close(&mut ws, Reason::Protocol, Duration::ZERO).await;
		return;
	};
	let (out, queue) = flume::unbounded();
	let (id, replaced) = hub.state.lock().register(node, from, version, out);
	hub.registrations.fetch_add(1, Ordering::Relaxed);
	if let Some(replaced) = replaced {
		let _ = replaced.send((Instant::now(), Out::Close(Reason::Replaced, REPLACED_RETRY)));
	}
	let queue = match behaviour.slow {
		Some(slow) if slow.node == node => delayed(queue, slow.by),
		_ => queue,
	};
	if ws::send(&mut ws, Message::binary(encode(Frame::Welcome { observed: from })))
		.await
		.is_ok()
	{
		carry(&hub, id, version, &mut ws, &queue).await;
	}
	hub.state.lock().remove(id);
}

/// The upgrade request's head, read from `stream` through its blank line,
/// and the subprotocol to answer it with and its version: the highest
/// offered that `behaviour` allows (v3, unless `v2_only` or `v1_only`; v2,
/// unless `v1_only`; v1); `None` for none.
async fn upgrade_head<S>(
	stream: &mut S,
	behaviour: Behaviour,
) -> Option<(Vec<u8>, &'static str, u8)>
where
	S: AsyncRead + Unpin,
{
	let mut head = Vec::with_capacity(512);
	while !head.ends_with(b"\r\n\r\n") {
		if head.len() >= HEAD_LIMIT {
			return None;
		}
		head.push(stream.read_u8().await.ok()?);
	}
	let text = std::str::from_utf8(&head).ok()?;
	let offered: Vec<&str> = text
		.lines()
		.filter_map(|line| line.split_once(':'))
		.filter(|(name, _)| {
			name
				.trim()
				.eq_ignore_ascii_case(SEC_WEBSOCKET_PROTOCOL.as_str())
		})
		.flat_map(|(_, value)| value.split(','))
		.map(str::trim)
		.collect();
	let (protocol, version) =
		if !behaviour.v1_only && !behaviour.v2_only && offered.contains(&PROTOCOL_V3) {
			(PROTOCOL_V3, 3)
		} else if !behaviour.v1_only && offered.contains(&PROTOCOL_V2) {
			(PROTOCOL_V2, 2)
		} else if offered.contains(&PROTOCOL) {
			(PROTOCOL, 1)
		} else {
			return None;
		};
	Some((head, protocol, version))
}

/// `queue`, each item handed on `by` after it was queued: a slow way to
/// the node.
fn delayed(queue: flume::Receiver<Queued>, by: Duration) -> flume::Receiver<Queued> {
	let (late, delayed) = flume::unbounded();
	tokio::spawn(async move {
		while let Ok((at, out)) = queue.recv_async().await {
			tokio::time::sleep_until(tokio::time::Instant::from_std(at + by)).await;
			if late.send((at, out)).is_err() {
				break;
			}
		}
	});
	delayed
}

/// The node the link's peer proves by answering a fresh challenge (the
/// first frame of its first message; the rest of that message is
/// ignored, as the service ignores it).
async fn prove<S>(ws: &mut WebSocketStream<S>) -> Option<NodeId>
where
	S: AsyncRead + AsyncWrite + Unpin,
{
	let mut nonce = [0u8; 32];
	getrandom::fill(&mut nonce).ok()?;
	ws::send(ws, Message::binary(encode(Frame::Challenge { nonce })))
		.await
		.ok()?;
	let answer = tokio::time::timeout(HANDSHAKE, async {
		loop {
			let message = ws::next(ws).await?.ok()?;
			if message.is_binary() {
				return Some(message.into_payload());
			}
			if message.is_text() || message.is_close() {
				return None;
			}
		}
	})
	.await
	.ok()??;
	match proto::frames(&answer).next()?.ok()? {
		Frame::Auth { node, sig } => {
			proto::check_challenge_proof(&node, &nonce, &sig).then_some(node)
		},
		_ => None,
	}
}

/// Carries link `id` (speaking protocol `version`) until it ends: the
/// node's frames in, its queue out.
async fn carry<S>(
	hub: &Hub,
	id: u64,
	version: u8,
	ws: &mut WebSocketStream<S>,
	queue: &flume::Receiver<Queued>,
) where
	S: AsyncRead + AsyncWrite + Unpin,
{
	let mut stop = hub.stop.subscribe();
	if *stop.borrow_and_update() {
		close(ws, Reason::Restarting, Duration::ZERO).await;
		return;
	}
	loop {
		tokio::select! {
			message = ws::next(ws) => {
				let Some(Ok(message)) = message else { return };
				if message.is_close() {
					return;
				}
				if !message.is_binary() {
					continue;
				}
				let message = message.into_payload();
				let broke = {
					let mut state = hub.state.lock();
					proto::frames(&message).any(|frame| match frame {
						Ok(Frame::Connect { peer }) => {
							state.connect(id, peer);
							false
						},
						Ok(Frame::Send { route, datagram }) => {
							state.forward(id, route, datagram);
							false
						},
						// A frame v1 does not know, on a v1 link.
						Ok(Frame::SendTo { peer, datagram }) => {
							if version >= 2 {
								state.send_to(id, peer, datagram);
							}
							false
						},
						// Ignored on a link older than v3.
						Ok(Frame::Signal { peer, payload }) => {
							state.signal(id, peer, payload);
							false
						},
						Ok(Frame::Ping(n)) => {
							state.push(id, Frame::Pong(n));
							false
						},
						Ok(Frame::Release { route }) => {
							state.release(id, route);
							false
						},
						Ok(_) => false,
						Err(_) => true,
					})
				};
				if broke {
					close(ws, Reason::Protocol, Duration::ZERO).await;
					return;
				}
			},
			out = queue.recv_async() => {
				let Ok((_, out)) = out else { return };
				let mut batch = BytesMut::new();
				let mut next = Some(out);
				while let Some(out) = next {
					match out {
						Out::Frame(frame) => batch.extend_from_slice(&frame),
						Out::Close(reason, retry_after) => {
							if !batch.is_empty() {
								let _ = ws::send(ws, Message::binary(batch.freeze())).await;
							}
							close(ws, reason, retry_after).await;
							return;
						},
					}
					next = if batch.len() < BATCH {
						queue.try_recv().ok().map(|(_, out)| out)
					} else {
						None
					};
				}
				if ws::send(ws, Message::binary(batch.freeze())).await.is_err() {
					return;
				}
			},
			_ = stop.changed() => {
				close(ws, Reason::Restarting, Duration::ZERO).await;
				return;
			},
		}
	}
}

/// `frame`, encoded.
fn encode(frame: Frame<'_>) -> Bytes {
	let mut out = BytesMut::with_capacity(frame.encoded_len());
	frame.encode(&mut out);
	out.freeze()
}

/// Tells the node why its link ends and how long to wait, then closes the
/// WebSocket; gives up after a second.
async fn close<S>(ws: &mut WebSocketStream<S>, reason: Reason, retry_after: Duration)
where
	S: AsyncRead + AsyncWrite + Unpin,
{
	let _ = tokio::time::timeout(Duration::from_secs(1), async {
		ws::send(ws, Message::binary(encode(Frame::Closing { reason, retry_after }))).await?;
		ws::send(ws, Message::close(None, "")).await
	})
	.await;
}

#[cfg(test)]
mod tests {
	use tokio_websockets::ClientBuilder;

	use super::*;
	use crate::relay::{
		RelayIdentity,
		proto::{OFFER, PATH},
	};

	/// The first frame of the next message on `link`, owned.
	async fn next_frame(link: &mut WebSocketStream<TcpStream>) -> Vec<u8> {
		let message = tokio::time::timeout(Duration::from_secs(5), ws::next(link))
			.await
			.expect("a message within five seconds")
			.expect("open")
			.expect("a message");
		message.into_payload().to_vec()
	}

	/// A plain WebSocket to `relay` offering `protocols`, the protocol the
	/// relay chose, and the challenge it opened with.
	async fn upgrade_offering(
		relay: &LoopbackRelay,
		protocols: &'static str,
	) -> (WebSocketStream<TcpStream>, String, [u8; 32]) {
		let tcp = TcpStream::connect(relay.addr()).await.expect("tcp");
		let (mut link, response) = ClientBuilder::new()
			.uri(&format!("ws://{}{PATH}", relay.addr()))
			.expect("uri")
			.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(protocols))
			.expect("protocol")
			.connect_on(tcp)
			.await
			.expect("upgraded");
		let chosen = response
			.headers()
			.get(SEC_WEBSOCKET_PROTOCOL)
			.and_then(|chosen| chosen.to_str().ok())
			.unwrap_or_default()
			.to_owned();
		let challenge = next_frame(&mut link).await;
		let Some(Ok(Frame::Challenge { nonce })) = proto::frames(&challenge).next() else {
			panic!("a challenge first");
		};
		(link, chosen, nonce)
	}

	/// A plain WebSocket to `relay` as a v1 node, and the challenge it
	/// opened with.
	async fn upgrade(relay: &LoopbackRelay) -> (WebSocketStream<TcpStream>, [u8; 32]) {
		let (link, _, nonce) = upgrade_offering(relay, PROTOCOL).await;
		(link, nonce)
	}

	/// `frame`, sent on `link`.
	async fn send(link: &mut WebSocketStream<TcpStream>, frame: Frame<'_>) {
		ws::send(link, Message::binary(encode(frame)))
			.await
			.expect("sent");
	}

	/// A node that answers the challenge is welcomed with its address and
	/// counted; a restart asks it back at once and the relay listens on
	/// the same port again.
	#[tokio::test]
	async fn a_node_registers_by_challenge_and_hears_a_restart() {
		let mut relay = LoopbackRelay::start().await.expect("relay");
		let (mut link, nonce) = upgrade(&relay).await;
		let key = RelayIdentity::ephemeral().expect("key");
		let sig = proto::challenge_proof(&key, &nonce);
		send(&mut link, Frame::Auth { node: key.id(), sig }).await;
		let welcome = next_frame(&mut link).await;
		let Some(Ok(Frame::Welcome { observed })) = proto::frames(&welcome).next() else {
			panic!("a welcome");
		};
		assert!(observed.ip().is_loopback(), "welcomed with its address: {observed}");
		assert_eq!((relay.registrations(), relay.links()), (1, 1));

		relay.restart().await.expect("restart");
		let closing = next_frame(&mut link).await;
		let Some(Ok(Frame::Closing { reason, retry_after })) = proto::frames(&closing).next() else {
			panic!("a closing frame");
		};
		assert_eq!((reason, retry_after), (Reason::Restarting, Duration::ZERO));
		assert_eq!(relay.links(), 0);
		let (_again, _) = upgrade(&relay).await;
	}

	/// A signature by another key, for the claimed node, is refused: the
	/// link is closed for breaking the protocol and nothing registers.
	#[tokio::test]
	async fn a_node_that_cannot_prove_its_id_is_refused() {
		let relay = LoopbackRelay::start().await.expect("relay");
		let (mut link, nonce) = upgrade(&relay).await;
		let claimed = RelayIdentity::ephemeral().expect("key");
		let signer = RelayIdentity::ephemeral().expect("key");
		let sig = proto::challenge_proof(&signer, &nonce);
		send(&mut link, Frame::Auth { node: claimed.id(), sig }).await;
		let closing = next_frame(&mut link).await;
		let Some(Ok(Frame::Closing { reason, .. })) = proto::frames(&closing).next() else {
			panic!("a closing frame");
		};
		assert_eq!(reason, Reason::Protocol, "refused for breaking the protocol");
		assert_eq!((relay.registrations(), relay.links()), (0, 0));
	}

	/// The relay picks the highest version a node offers: v3 for a v3 node,
	/// v2 for a v2 node, v1 for a v1 node; v2 at most when it plays a relay
	/// deployed before v3, and v1 alone when it plays one deployed before
	/// v2.
	#[tokio::test]
	async fn the_relay_picks_the_highest_version_offered() {
		let relay = LoopbackRelay::start().await.expect("relay");
		assert_eq!(upgrade_offering(&relay, OFFER).await.1, PROTOCOL_V3);
		assert_eq!(
			upgrade_offering(&relay, "stencil-relay.v2, stencil-relay.v1")
				.await
				.1,
			PROTOCOL_V2
		);
		assert_eq!(upgrade_offering(&relay, PROTOCOL).await.1, PROTOCOL);
		let v2 = LoopbackRelay::with(Behaviour { v2_only: true, ..Behaviour::default() })
			.await
			.expect("relay");
		assert_eq!(upgrade_offering(&v2, OFFER).await.1, PROTOCOL_V2);
		let old = LoopbackRelay::with(Behaviour { v1_only: true, ..Behaviour::default() })
			.await
			.expect("relay");
		assert_eq!(upgrade_offering(&old, OFFER).await.1, PROTOCOL);
	}
}
