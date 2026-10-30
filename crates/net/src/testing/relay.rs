//! A relay on loopback for tests: a routing-only stand-in for the relay
//! service (`apps/relay`, `GET /node`), on a plain WebSocket at
//! `http://127.0.0.1:<port>`.
//!
//! It registers nodes by challenge, routes their datagrams and answers
//! `NoPeer`, as the service does for nodes that keep to the protocol. It has
//! none of the service's limits, idle routes, queue bounds or TLS: those
//! are the service's own tests' business (`apps/relay/node_test.go`).
//!
//! # Example
//! ```ignore
//! let relay = LoopbackRelay::start().await?;
//! let target = RelayTarget::new(relay.url()); // http://127.0.0.1:<port>
//! relay.disconnect(&node); // the node loses its link
//! relay.restart().await?; // every node is asked back
//! ```

use std::{
	collections::HashMap,
	fmt, io,
	net::{Ipv4Addr, SocketAddr},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL};
use parking_lot::Mutex;
use tokio::{
	net::{TcpListener, TcpStream},
	sync::watch,
	task::JoinHandle,
};
use tokio_websockets::{Limits, Message, ServerBuilder, WebSocketStream};

use crate::{
	NodeId,
	relay::{
		proto::{self, Frame, MAX_MESSAGE, PROTOCOL, Reason},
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

/// A relay serving on `127.0.0.1` until dropped.
pub struct LoopbackRelay {
	/// Where it listens.
	addr:    SocketAddr,
	/// The registry now serving (a restart starts a fresh one).
	hub:     Arc<Hub>,
	/// The accept loop, which hands the listener back when it stops.
	serving: Option<JoinHandle<TcpListener>>,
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

/// One live link.
struct Entry {
	/// The node it proved.
	node:     NodeId,
	/// Where it came from.
	observed: SocketAddr,
	/// What its task sends the node.
	out:      flume::Sender<Out>,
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
	/// A relay on a fresh loopback port.
	///
	/// # Errors
	/// When the port cannot be bound.
	pub async fn start() -> io::Result<Self> {
		let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
		let addr = listener.local_addr()?;
		let hub = Arc::new(Hub::new());
		let serving = Some(serve(Arc::clone(&hub), listener));
		Ok(Self { addr, hub, serving })
	}

	/// The relay's URL, as a node's `RelayTarget` names it.
	///
	/// # Panics
	/// Never: a socket address is a valid URL authority.
	pub fn url(&self) -> url::Url {
		url::Url::parse(&format!("http://{}", self.addr)).expect("a loopback address is a URL host")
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

	/// Closes `node`'s link as a restart would (it is asked back at once);
	/// whether it had one.
	pub fn disconnect(&self, node: &NodeId) -> bool {
		let state = self.hub.state.lock();
		let Some(entry) = state.nodes.get(node).and_then(|link| state.links.get(link)) else {
			return false;
		};
		entry
			.out
			.send(Out::Close(Reason::Restarting, Duration::ZERO))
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
		self.serving = Some(serve(Arc::clone(&self.hub), listener));
		Ok(())
	}
}

impl fmt::Debug for LoopbackRelay {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("LoopbackRelay")
			.field("addr", &self.addr)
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
	/// Registers `node`'s new link; its number, and the sender of the link
	/// it replaces.
	fn register(
		&mut self,
		node: NodeId,
		observed: SocketAddr,
		out: flume::Sender<Out>,
	) -> (u64, Option<flume::Sender<Out>>) {
		self.last += 1;
		let link = self.last;
		let entry =
			Entry { node, observed, out, routes: HashMap::new(), by_far: HashMap::new(), last: 0 };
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
			let _ = entry.out.send(Out::Frame(encode(frame)));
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

/// Runs the accept loop on `listener` until `hub` stops, then hands the
/// listener back.
fn serve(hub: Arc<Hub>, listener: TcpListener) -> JoinHandle<TcpListener> {
	tokio::spawn(async move {
		let mut stop = hub.stop.subscribe();
		loop {
			let accepted = tokio::select! {
				accepted = listener.accept() => accepted,
				_ = stop.changed() => break,
			};
			if let Ok((tcp, from)) = accepted {
				let _ = tcp.set_nodelay(true);
				tokio::spawn(link(Arc::clone(&hub), tcp, from));
			}
		}
		listener
	})
}

/// Serves one node's link from `from`: the upgrade, the challenge, then
/// its frames until it ends.
async fn link(hub: Arc<Hub>, tcp: TcpStream, from: SocketAddr) {
	let Ok(builder) = ServerBuilder::new()
		.limits(Limits::default().max_payload_len(Some(MAX_MESSAGE)))
		.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL))
	else {
		return;
	};
	let Ok((_, mut ws)) = builder.accept(tcp).await else {
		return;
	};
	let Some(node) = prove(&mut ws).await else {
		close(&mut ws, Reason::Protocol, Duration::ZERO).await;
		return;
	};
	let (out, queue) = flume::unbounded();
	let (id, replaced) = hub.state.lock().register(node, from, out);
	hub.registrations.fetch_add(1, Ordering::Relaxed);
	if let Some(replaced) = replaced {
		let _ = replaced.send(Out::Close(Reason::Replaced, REPLACED_RETRY));
	}
	if ws::send(&mut ws, Message::binary(encode(Frame::Welcome { observed: from })))
		.await
		.is_ok()
	{
		carry(&hub, id, &mut ws, &queue).await;
	}
	hub.state.lock().remove(id);
}

/// The node the link's peer proves by answering a fresh challenge.
async fn prove(ws: &mut WebSocketStream<TcpStream>) -> Option<NodeId> {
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

/// Carries link `id` until it ends: the node's frames in, its queue out.
async fn carry(
	hub: &Hub,
	id: u64,
	ws: &mut WebSocketStream<TcpStream>,
	queue: &flume::Receiver<Out>,
) {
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
							let far = state.links.get(&id).and_then(|entry| entry.routes.get(&route));
							if let Some(&(far, route)) = far {
								state.push(far, Frame::Recv { route, datagram });
							}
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
				let Ok(out) = out else { return };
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
					next = if batch.len() < BATCH { queue.try_recv().ok() } else { None };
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
async fn close(ws: &mut WebSocketStream<TcpStream>, reason: Reason, retry_after: Duration) {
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
	use crate::relay::{RelayIdentity, proto::PATH};

	/// The first frame of the next message on `link`, owned.
	async fn next_frame(link: &mut WebSocketStream<TcpStream>) -> Vec<u8> {
		let message = tokio::time::timeout(Duration::from_secs(5), ws::next(link))
			.await
			.expect("a message within five seconds")
			.expect("open")
			.expect("a message");
		message.into_payload().to_vec()
	}

	/// A plain WebSocket to `relay`, and the challenge it opened with.
	async fn upgrade(relay: &LoopbackRelay) -> (WebSocketStream<TcpStream>, [u8; 32]) {
		let tcp = TcpStream::connect(relay.addr()).await.expect("tcp");
		let (mut link, _) = ClientBuilder::new()
			.uri(&format!("ws://{}{PATH}", relay.addr()))
			.expect("uri")
			.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL))
			.expect("protocol")
			.connect_on(tcp)
			.await
			.expect("upgraded");
		let challenge = next_frame(&mut link).await;
		let Some(Ok(Frame::Challenge { nonce })) = proto::frames(&challenge).next() else {
			panic!("a challenge first");
		};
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
}
