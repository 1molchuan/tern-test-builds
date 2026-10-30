//! A node's link to its relay ([`RelayLink`]): dialing it (through a proxy
//! when the network has one), proving the node's id, keeping the link up,
//! and the routes to relayed peers.
//!
//! The link's task dials, carries the link until it breaks, and dials
//! again ([`live::backoff`]; at once after a link that lived, after the
//! wait the relay asked for when it closed the link). While it is up, the
//! node's endpoint sends relayed datagrams through it ([`RelayLink::send`])
//! and receives what peers sent ([`RelayLink::inbound`]). Each relayed peer
//! has a synthetic address for the life of the process, so a route that
//! comes and goes (the link redialed, the peer's link redialed) looks to
//! QUIC like loss on one unchanging path.
//!
//! The link is TLS to an `https://` relay. An `http://` relay (a dev or
//! test relay on loopback) gets a plain WebSocket: what it carries is
//! still the nodes' QUIC, end-to-end TLS pinned to their ids, so whoever
//! sees or runs a plain link can drop datagrams but not read them or pass
//! for a node.

use std::{
	collections::HashMap,
	fmt, io,
	net::SocketAddr,
	sync::Arc,
	time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL};
use parking_lot::Mutex;
use rustls::pki_types::ServerName;
use tokio::{
	io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
	net::TcpStream,
	sync::{Notify, broadcast, watch},
	task::JoinHandle,
};
use tokio_websockets::{ClientBuilder, Limits, MaybeTlsStream, Message, WebSocketStream};
use url::{Host, Url};

use super::{
	RelayError, RelayIdentity, RelayTarget,
	proto::{self, Frame, MAX_DATAGRAM, MAX_MESSAGE, PATH, PROTOCOL},
	synthetic, ws,
};
use crate::{
	NodeId,
	infra::{ProxyMode, shown},
	live,
};

/// How long dialing the relay may take, from TCP to the relay's welcome.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an idle link pings the relay.
const PING_EVERY: Duration = Duration::from_secs(15);
/// How long a ping may go unanswered before the link counts as dead.
const PONG_WAIT: Duration = Duration::from_secs(5);
/// How long a [`RelayLink::check`] ping may go unanswered.
const CHECK_WAIT: Duration = Duration::from_secs(1);
/// A link that lived shorter than this counts as a failed dial (so a relay
/// that drops every link at once is not redialed in a tight loop).
const SHORT_LIVED: Duration = Duration::from_secs(5);
/// Bytes of frames waiting for the link's writer before more datagrams are
/// dropped (half the relay's message limit, so one write is one message).
const OUT_CAP: usize = 512 << 10;
/// Relayed datagrams waiting for the endpoint before more are dropped.
const INBOUND: usize = 4096;
/// Datagrams a peer without a route yet holds until it has one.
const WAITING: usize = 4;
/// How soon a peer without a route is asked for again.
const ASK_AGAIN: Duration = Duration::from_millis(250);
/// Peers used this recently are asked for again when the link comes back.
const RECENT: Duration = Duration::from_secs(60);
/// The longest head a proxy's answer to `CONNECT` may have.
const PROXY_HEAD: usize = 8 << 10;

/// A relayed datagram on its way to the endpoint: its peer's synthetic
/// address and the datagram (a slice of the message it came in).
#[derive(Debug)]
pub struct Relayed {
	/// The peer's synthetic address.
	pub from:     SocketAddr,
	/// The datagram.
	pub datagram: Bytes,
}

/// A node's link to its relay, kept up by its task until the last clone
/// is dropped.
///
/// The node runtime makes one at bind when its configuration names a relay
/// (`Infra::relay`); its endpoint's socket sends through it and the
/// dialer asks it for a route to a peer ([`RelayLink::reach`]).
#[derive(Clone)]
pub struct RelayLink {
	/// What the handles, the socket and the task share.
	shared: Arc<Shared>,
	/// The task, aborted with the last handle.
	task:   Arc<Task>,
}

impl fmt::Debug for RelayLink {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("RelayLink")
			.field("url", &self.shared.target.url.as_str())
			.field("id", &self.shared.identity.id())
			.field("up", &self.is_up())
			.field("observed", &self.observed())
			.finish_non_exhaustive()
	}
}

/// The link's task, aborted when dropped.
struct Task(JoinHandle<()>);

impl Drop for Task {
	fn drop(&mut self) {
		self.0.abort();
	}
}

/// What a link's handles, its endpoint's socket and its task share.
struct Shared {
	/// Who the node is, and the key that proves it.
	identity:   RelayIdentity,
	/// The relay.
	target:     RelayTarget,
	/// The proxy to reach it through.
	proxy:      ProxyMode,
	/// Whether peers get IPv6 synthetic addresses (the endpoint is IPv6).
	v6:         bool,
	/// The TLS client configuration for the relay (`None`: an `http://`
	/// relay, a plain link).
	tls:        Option<Arc<rustls::ClientConfig>>,
	/// The relayed peers.
	table:      Mutex<Table>,
	/// Frames for the writer.
	out:        Mutex<Out>,
	/// Wakes the writer.
	wake:       Notify,
	/// Whether the link is up.
	up:         watch::Sender<bool>,
	/// Each answer to a `Connect`: the peer, and whether it has a route.
	routed:     broadcast::Sender<(NodeId, bool)>,
	/// Relayed datagrams for the endpoint.
	inbound_tx: flume::Sender<Relayed>,
	/// Their receiving end, which the endpoint's sockets clone.
	inbound_rx: flume::Receiver<Relayed>,
	/// Asks the task to ping the relay now.
	check:      Notify,
	/// Why the last dial or link failed, until a dial succeeds.
	last_error: Mutex<Option<RelayError>>,
	/// The node's address as the relay saw it last.
	observed:   Mutex<Option<SocketAddr>>,
}

/// The frames for the writer, and whether they may be added to.
#[derive(Default)]
struct Out {
	/// Encoded frames, sent as one message by the writer.
	buf:  BytesMut,
	/// Whether the link is up (frames for a link that is not are dropped:
	/// their route ids would mean nothing to the next link).
	live: bool,
}

/// The relayed peers: their synthetic addresses and routes.
#[derive(Default)]
struct Table {
	/// Each peer's slot.
	peers:  HashMap<NodeId, Slot>,
	/// The peer behind each synthetic address.
	addrs:  HashMap<SocketAddr, NodeId>,
	/// The peer and its synthetic address behind each route.
	routes: HashMap<u32, (NodeId, SocketAddr)>,
	/// Synthetic addresses handed out.
	count:  u64,
}

/// One relayed peer.
struct Slot {
	/// Its synthetic address.
	addr:    SocketAddr,
	/// Its route on the current link, once the relay gave one.
	route:   Option<u32>,
	/// When it was last asked for.
	asked:   Option<Instant>,
	/// When a datagram last went to it.
	used:    Instant,
	/// Datagrams sent before it had a route (a few; QUIC resends the rest).
	waiting: Vec<Bytes>,
}

impl Table {
	/// `peer`'s slot, made (with the next synthetic address) when new.
	fn slot(&mut self, peer: NodeId, v6: bool, now: Instant) -> &mut Slot {
		let Self { peers, addrs, count, .. } = self;
		peers.entry(peer).or_insert_with(|| {
			*count += 1;
			let addr = synthetic(v6, *count);
			addrs.insert(addr, peer);
			Slot { addr, route: None, asked: None, used: now, waiting: Vec::new() }
		})
	}

	/// Forgets every route (the link they were on ended).
	fn forget_routes(&mut self) {
		self.routes.clear();
		for slot in self.peers.values_mut() {
			slot.route = None;
		}
	}
}

impl Out {
	/// Appends `frame` unless that would exceed [`OUT_CAP`] or the link is
	/// down; whether it did.
	fn push(&mut self, frame: Frame<'_>) -> bool {
		if !self.live || self.buf.len() + frame.encoded_len() > OUT_CAP {
			return false;
		}
		frame.encode(&mut self.buf);
		true
	}
}

impl RelayLink {
	/// Starts the link of the node `identity` proves to `target`, through
	/// `proxy`, for an endpoint of the IPv6 family when `v6` (its peers'
	/// synthetic addresses are of the same family). Runs on the current
	/// tokio runtime; what [`super::bind`] starts for its endpoint.
	///
	/// # Errors
	/// When the URL is not `https://host[:port]` (or `http://`), or no TLS
	/// configuration can be made for it (no OS trust store, an unusable
	/// certificate).
	pub(super) fn start(
		identity: RelayIdentity,
		target: RelayTarget,
		proxy: ProxyMode,
		v6: bool,
	) -> Result<Self, RelayError> {
		let tls = client_tls(&target)?;
		let (inbound_tx, inbound_rx) = flume::bounded(INBOUND);
		let shared = Arc::new(Shared {
			identity,
			target,
			proxy,
			v6,
			tls,
			table: Mutex::default(),
			out: Mutex::default(),
			wake: Notify::new(),
			up: watch::channel(false).0,
			routed: broadcast::channel(64).0,
			inbound_tx,
			inbound_rx,
			check: Notify::new(),
			last_error: Mutex::new(None),
			observed: Mutex::new(None),
		});
		let task = tokio::spawn(run(Arc::clone(&shared)));
		Ok(Self { shared, task: Arc::new(Task(task)) })
	}

	/// Ends the link for good (its node shut down): the task stops and the
	/// relay sees the link close.
	pub fn stop(&self) {
		self.task.0.abort();
	}

	/// Whether the link is up now.
	pub fn is_up(&self) -> bool {
		*self.shared.up.borrow()
	}

	/// The node's address as the relay saw it on the last link.
	pub fn observed(&self) -> Option<SocketAddr> {
		*self.shared.observed.lock()
	}

	/// Why the last dial or link failed, while no dial has succeeded since.
	pub fn last_error(&self) -> Option<RelayError> {
		self.shared.last_error.lock().clone()
	}

	/// The synthetic address to dial `peer` at through the relay, once the
	/// relay routes to it: waits (at most `within`) for the link to be up
	/// and for the relay's answer.
	///
	/// # Errors
	/// [`RelayError::NoPeer`] when the peer has no link to the relay;
	/// the link's last error, or [`RelayError::Timeout`], when the link is
	/// not up within `within`.
	pub async fn reach(&self, peer: NodeId, within: Duration) -> Result<SocketAddr, RelayError> {
		let shared = &self.shared;
		let deadline = tokio::time::Instant::now() + within;
		let mut up = shared.up.subscribe();
		let up_now = tokio::time::timeout_at(deadline, up.wait_for(|up| *up))
			.await
			.is_ok_and(|up| up.is_ok());
		if !up_now {
			return Err(
				shared
					.last_error
					.lock()
					.clone()
					.unwrap_or(RelayError::Timeout(within)),
			);
		}
		let mut routed = shared.routed.subscribe();
		let now = Instant::now();
		let addr = {
			let mut table = shared.table.lock();
			let slot = table.slot(peer, shared.v6, now);
			if slot.route.is_some() {
				return Ok(slot.addr);
			}
			slot.asked = Some(now);
			slot.addr
		};
		shared.push(Frame::Connect { peer });
		loop {
			match tokio::time::timeout_at(deadline, routed.recv()).await {
				Err(_) => return Err(RelayError::Timeout(within)),
				Ok(Ok((answered, routed))) if answered == peer => {
					return if routed {
						Ok(addr)
					} else {
						Err(RelayError::NoPeer(peer))
					};
				},
				Ok(Ok(_)) => {},
				Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
					let table = shared.table.lock();
					if table
						.peers
						.get(&peer)
						.is_some_and(|slot| slot.route.is_some())
					{
						return Ok(addr);
					}
				},
				Ok(Err(broadcast::error::RecvError::Closed)) => return Err(RelayError::Ended),
			}
		}
	}

	/// The relayed peer behind synthetic address `addr`.
	pub fn peer_of(&self, addr: SocketAddr) -> Option<NodeId> {
		let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
		self.shared.table.lock().addrs.get(&addr).copied()
	}

	/// Asks the link to prove itself now (a relayed connection stalled): a
	/// ping that, unanswered within a second, has the link redialed.
	pub fn check(&self) {
		self.shared.check.notify_one();
	}

	/// Sends `contents` (datagrams of `segment` bytes each, the last
	/// shorter; `None`: one datagram) to the relayed peer at synthetic
	/// address `to`. Dropped, as UDP would drop them, when the link is
	/// down or its queue full; held (a few) while the peer has no route
	/// yet, which is asked for.
	pub(crate) fn send(&self, to: SocketAddr, contents: &[u8], segment: Option<usize>) {
		let shared = &self.shared;
		let to = SocketAddr::new(to.ip().to_canonical(), to.port());
		let size = segment.unwrap_or(contents.len()).max(1);
		let now = Instant::now();
		let mut table = shared.table.lock();
		let Some(&peer) = table.addrs.get(&to) else {
			return;
		};
		let Some(slot) = table.peers.get_mut(&peer) else {
			return;
		};
		slot.used = now;
		if let Some(route) = slot.route {
			let mut out = shared.out.lock();
			for datagram in contents.chunks(size).filter(|d| d.len() <= MAX_DATAGRAM) {
				out.push(Frame::Send { route, datagram });
			}
			drop((out, table));
			shared.wake.notify_one();
			return;
		}
		for datagram in contents.chunks(size) {
			if slot.waiting.len() < WAITING && datagram.len() <= MAX_DATAGRAM {
				slot.waiting.push(Bytes::copy_from_slice(datagram));
			}
		}
		let ask = slot
			.asked
			.is_none_or(|asked| now.duration_since(asked) >= ASK_AGAIN);
		if ask {
			slot.asked = Some(now);
		}
		drop(table);
		if ask {
			shared.push(Frame::Connect { peer });
		}
	}

	/// Where relayed datagrams for the endpoint arrive.
	pub(crate) fn inbound(&self) -> flume::Receiver<Relayed> {
		self.shared.inbound_rx.clone()
	}
}

impl Shared {
	/// Queues a control frame and wakes the writer.
	fn push(&self, frame: Frame<'_>) {
		if self.out.lock().push(frame) {
			self.wake.notify_one();
		}
	}

	/// The link came up: frames may be queued, every old route is
	/// forgotten, and recent peers are asked for again.
	fn came_up(&self) {
		let now = Instant::now();
		let again: Vec<NodeId> = {
			let mut table = self.table.lock();
			table.forget_routes();
			table
				.peers
				.iter_mut()
				.filter(|(_, slot)| !slot.waiting.is_empty() || now.duration_since(slot.used) < RECENT)
				.map(|(peer, slot)| {
					slot.asked = Some(now);
					*peer
				})
				.collect()
		};
		{
			let mut out = self.out.lock();
			out.buf.clear();
			out.live = true;
			for peer in again {
				out.push(Frame::Connect { peer });
			}
		}
		self.wake.notify_one();
		self.up.send_replace(true);
	}

	/// The link went down: nothing more is queued, and its routes are gone.
	fn went_down(&self) {
		{
			let mut out = self.out.lock();
			out.live = false;
			out.buf.clear();
		}
		self.table.lock().forget_routes();
		self.up.send_replace(false);
	}

	/// The relay routes `peer` on `route`: sends what waited for it, and
	/// tells whoever asked.
	fn routed(&self, peer: NodeId, route: u32) {
		let now = Instant::now();
		let waiting = {
			let mut table = self.table.lock();
			let slot = table.slot(peer, self.v6, now);
			let old = slot.route.replace(route);
			let addr = slot.addr;
			let waiting = std::mem::take(&mut slot.waiting);
			if let Some(old) = old {
				table.routes.remove(&old);
			}
			table.routes.insert(route, (peer, addr));
			waiting
		};
		if !waiting.is_empty() {
			let mut out = self.out.lock();
			for datagram in &waiting {
				out.push(Frame::Send { route, datagram });
			}
			drop(out);
			self.wake.notify_one();
		}
		let _ = self.routed.send((peer, true));
	}

	/// The relay has no link for `peer`: what waited for it is dropped.
	fn no_peer(&self, peer: NodeId) {
		if let Some(slot) = self.table.lock().peers.get_mut(&peer) {
			slot.waiting.clear();
		}
		let _ = self.routed.send((peer, false));
	}

	/// Route `route` ended: its peer has none until it is asked for again
	/// (on its next datagram).
	fn gone(&self, route: u32) {
		let mut table = self.table.lock();
		if let Some((peer, _)) = table.routes.remove(&route)
			&& let Some(slot) = table.peers.get_mut(&peer)
			&& slot.route == Some(route)
		{
			slot.route = None;
			slot.asked = None;
		}
	}

	/// Handles one message from the relay; the number of the pong it
	/// carried, if any.
	fn on_message(&self, message: &Bytes) -> Result<Option<u64>, RelayError> {
		let mut pong = None;
		for frame in proto::frames(message) {
			match frame? {
				Frame::Recv { route, datagram } => {
					let from = self.table.lock().routes.get(&route).map(|&(_, addr)| addr);
					if let Some(from) = from {
						let datagram = message.slice_ref(datagram);
						let _ = self.inbound_tx.try_send(Relayed { from, datagram });
					}
				},
				Frame::Route { peer, route, .. } => self.routed(peer, route),
				Frame::NoPeer { peer } => self.no_peer(peer),
				Frame::Gone { route } => self.gone(route),
				Frame::Pong(n) => pong = Some(n),
				Frame::Closing { reason, retry_after } => {
					return Err(RelayError::Closed { reason: reason.into(), retry_after });
				},
				// A challenge or welcome on a link already up, or frames only
				// nodes send: nothing to do.
				_ => {},
			}
		}
		Ok(pong)
	}
}

/// The link's task: dials, carries the link while it lasts, waits, dials
/// again, until aborted.
async fn run(shared: Arc<Shared>) {
	let mut failures: u32 = 0;
	loop {
		let dialed = tokio::time::timeout(DIAL_TIMEOUT, dial(&shared))
			.await
			.unwrap_or(Err(RelayError::Timeout(DIAL_TIMEOUT)));
		let wait = match dialed {
			Ok((link, observed)) => {
				*shared.observed.lock() = Some(observed);
				*shared.last_error.lock() = None;
				let began = Instant::now();
				let ended = carry(&shared, link).await;
				shared.went_down();
				tracing::debug!(error = %ended, relay = %shared.target.url, "the relay link ended");
				failures = if began.elapsed() < SHORT_LIVED {
					failures + 1
				} else {
					0
				};
				let wait = redial_after(&ended, failures);
				*shared.last_error.lock() = Some(ended);
				wait
			},
			Err(error) => {
				failures += 1;
				tracing::debug!(error = %error, relay = %shared.target.url, "cannot reach the relay");
				let wait = redial_after(&error, failures);
				*shared.last_error.lock() = Some(error);
				wait
			},
		};
		tokio::time::sleep(wait).await;
	}
}

/// How long to wait before dialing again after `error`, the `failures`th
/// in a row: what the relay asked for when it closed the link, else
/// [`live::backoff`].
fn redial_after(error: &RelayError, failures: u32) -> Duration {
	match error {
		RelayError::Closed { retry_after, .. } => *retry_after,
		_ => live::backoff(failures + 1),
	}
}

/// A host as TCP dials it (an IPv6 address without brackets).
fn dialable(host: Host<&str>) -> String {
	match host {
		Host::Domain(name) => name.to_owned(),
		Host::Ipv4(ip) => ip.to_string(),
		Host::Ipv6(ip) => ip.to_string(),
	}
}

/// The stream a link runs on: TLS, or plain to an `http://` relay.
pub(super) type Stream = MaybeTlsStream<TcpStream>;

/// TCP to `target`, through `proxy`'s `CONNECT` when it names one, then
/// TLS with `tls` (none: a plain `http://` relay); with the relay's
/// authority (`host:port`) for the upgrade.
pub(super) async fn open(
	target: &RelayTarget,
	tls: Option<&Arc<rustls::ClientConfig>>,
	proxy: &ProxyMode,
) -> Result<(Stream, String), RelayError> {
	let url = &target.url;
	let bad = || RelayError::BadUrl(url.clone());
	let host = dialable(url.host().ok_or_else(bad)?);
	let port = url.port_or_known_default().ok_or_else(bad)?;
	let authority = format!("{}:{port}", url.host_str().ok_or_else(bad)?);
	let tcp = match proxy.for_target(url)? {
		Some(proxy) => {
			if proxy.scheme() != "http" {
				return Err(RelayError::HttpsProxy { proxy: shown(&proxy) });
			}
			let at = dialable(
				proxy
					.host()
					.ok_or_else(|| RelayError::BadUrl(proxy.clone()))?,
			);
			let mut tcp = tcp(&at, proxy.port_or_known_default().unwrap_or(80)).await?;
			tunnel(&mut tcp, &authority).await?;
			tcp
		},
		None => tcp(&host, port).await?,
	};
	let Some(tls) = tls else {
		return Ok((MaybeTlsStream::Plain(tcp), authority));
	};
	let name = ServerName::try_from(host).map_err(|_| bad())?;
	let tls = tokio_rustls::TlsConnector::from(Arc::clone(tls))
		.connect(name, tcp)
		.await
		.map_err(tls_error)?;
	Ok((MaybeTlsStream::Rustls(tls), authority))
}

/// The relay's link, up: the stream to the relay ([`open`]), the
/// WebSocket upgrade, the answer to the relay's challenge, and its
/// welcome; with the node's address as the relay saw it.
async fn dial(shared: &Shared) -> Result<(WebSocketStream<Stream>, SocketAddr), RelayError> {
	let (stream, authority) = open(&shared.target, shared.tls.as_ref(), &shared.proxy).await?;
	let bad = || RelayError::BadUrl(shared.target.url.clone());
	let upgrade = |error| RelayError::Upgrade(Arc::new(error));
	let scheme = if shared.tls.is_some() { "wss" } else { "ws" };
	let (mut link, _) = ClientBuilder::new()
		.uri(&format!("{scheme}://{authority}{PATH}"))
		.map_err(|_| bad())?
		.limits(Limits::default().max_payload_len(Some(MAX_MESSAGE)))
		.add_header(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(PROTOCOL))
		.map_err(upgrade)?
		.connect_on(stream)
		.await
		.map_err(upgrade)?;
	loop {
		let message = ws::next(&mut link)
			.await
			.ok_or(RelayError::Ended)?
			.map_err(|error| RelayError::Broken(Arc::new(error)))?;
		if message.is_close() {
			return Err(RelayError::Ended);
		}
		if !message.is_binary() {
			continue;
		}
		let payload = message.into_payload();
		match proto::frames(&payload).next() {
			Some(Ok(Frame::Welcome { observed })) => return Ok((link, observed)),
			Some(Ok(Frame::Challenge { nonce })) => {
				let sig = proto::challenge_proof(&shared.identity, &nonce);
				let mut answer = BytesMut::new();
				Frame::Auth { node: shared.identity.id(), sig }.encode(&mut answer);
				ws::send(&mut link, Message::binary(answer.freeze()))
					.await
					.map_err(|error| RelayError::Broken(Arc::new(error)))?;
			},
			Some(Ok(Frame::Closing { reason, retry_after })) => {
				return Err(RelayError::Closed { reason: reason.into(), retry_after });
			},
			Some(Err(error)) => return Err(error.into()),
			_ => {},
		}
	}
}

/// Carries the link until it ends, and why it did.
async fn carry<S>(shared: &Shared, mut link: WebSocketStream<S>) -> RelayError
where
	S: AsyncRead + AsyncWrite + Unpin,
{
	shared.came_up();
	let mut pinged: u64 = 0;
	let mut next_ping = Instant::now() + PING_EVERY;
	let mut pong_due: Option<(u64, Instant)> = None;
	loop {
		let wake_at = pong_due.map_or(next_ping, |(_, due)| due.min(next_ping));
		tokio::select! {
			message = ws::next(&mut link) => {
				let message = match message {
					Some(Ok(message)) => message,
					Some(Err(error)) => return RelayError::Broken(Arc::new(error)),
					None => return RelayError::Ended,
				};
				if message.is_close() {
					return RelayError::Ended;
				}
				if message.is_binary() {
					let message = Bytes::from(message.into_payload());
					match shared.on_message(&message) {
						Ok(Some(pong)) if pong_due.is_some_and(|(n, _)| n == pong) => pong_due = None,
						Ok(_) => {},
						Err(error) => return error,
					}
				}
			},
			() = shared.wake.notified() => {
				let batch = {
					let mut out = shared.out.lock();
					(!out.buf.is_empty()).then(|| out.buf.split().freeze())
				};
				if let Some(batch) = batch
					&& let Err(error) = ws::send(&mut link, Message::binary(batch)).await
				{
					return RelayError::Broken(Arc::new(error));
				}
			},
			() = shared.check.notified() => {
				if pong_due.is_none() {
					pinged += 1;
					pong_due = Some((pinged, Instant::now() + CHECK_WAIT));
					shared.push(Frame::Ping(pinged));
				}
			},
			() = tokio::time::sleep_until(tokio::time::Instant::from_std(wake_at)) => {
				let now = Instant::now();
				if let Some((_, due)) = pong_due
					&& now >= due
				{
					return RelayError::Timeout(PONG_WAIT);
				}
				if now >= next_ping {
					next_ping = now + PING_EVERY;
					if pong_due.is_none() {
						pinged += 1;
						pong_due = Some((pinged, now + PONG_WAIT));
						shared.push(Frame::Ping(pinged));
					}
				}
			},
		}
	}
}

/// TCP to `host` (a name or an address) at `port`.
async fn tcp(host: &str, port: u16) -> Result<TcpStream, RelayError> {
	let tcp = TcpStream::connect((host, port))
		.await
		.map_err(|error| RelayError::Unreachable {
			at:    format!("{host}:{port}"),
			error: Arc::new(error),
		})?;
	let _ = tcp.set_nodelay(true);
	Ok(tcp)
}

/// Asks the HTTP proxy on `tcp` for a tunnel to `authority`, and reads its
/// answer. A proxy may answer and close before it read the whole request,
/// so its status line counts even when sending the request failed.
async fn tunnel(tcp: &mut TcpStream, authority: &str) -> Result<(), RelayError> {
	let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
	let sent = tcp.write_all(request.as_bytes()).await;
	let mut head = Vec::with_capacity(512);
	let mut chunk = [0u8; 512];
	while head.len() < PROXY_HEAD && !head.windows(4).any(|w| w == b"\r\n\r\n") {
		match tcp.read(&mut chunk).await {
			Ok(0) | Err(_) => break,
			Ok(n) => head.extend_from_slice(&chunk[..n]),
		}
	}
	let status = head
		.split(|&byte| byte == b'\n')
		.next()
		.map_or_default(|line| String::from_utf8_lossy(line).trim().to_owned());
	if status.is_empty() {
		return Err(match sent {
			Err(error) => {
				RelayError::Unreachable { at: authority.to_owned(), error: Arc::new(error) }
			},
			Ok(()) => RelayError::Proxy { status: String::from("no answer") },
		});
	}
	let accepted = status
		.split_whitespace()
		.nth(1)
		.is_some_and(|code| code.starts_with('2'));
	if accepted {
		Ok(())
	} else {
		Err(RelayError::Proxy { status })
	}
}

/// A TLS handshake's failure: [`RelayError::Untrusted`] when the relay's
/// certificate was refused.
fn tls_error(error: io::Error) -> RelayError {
	let untrusted = error
		.get_ref()
		.and_then(|inner| inner.downcast_ref::<rustls::Error>())
		.is_some_and(|inner| matches!(inner, rustls::Error::InvalidCertificate(_)));
	if untrusted {
		RelayError::Untrusted(Arc::new(error))
	} else {
		RelayError::Tls(Arc::new(error))
	}
}

/// Whether `url` names a plain relay (`http://host[:port]`) rather than a
/// TLS one (`https://host[:port]`).
///
/// # Errors
/// [`RelayError::BadUrl`] for any other URL.
fn plain(url: &Url) -> Result<bool, RelayError> {
	match url.scheme() {
		_ if url.host().is_none() => Err(RelayError::BadUrl(url.clone())),
		"https" => Ok(false),
		"http" => Ok(true),
		_ => Err(RelayError::BadUrl(url.clone())),
	}
}

/// The TLS client configuration for `target`: its pinned certificate, else
/// the OS trust store; ALPN `http/1.1`. `None` for a plain `http://`
/// relay.
///
/// # Errors
/// [`RelayError::BadUrl`] for a URL that is neither, [`RelayError::Tls`]
/// when no configuration can be made (no OS trust store, an unusable
/// pinned certificate).
pub(super) fn client_tls(
	target: &RelayTarget,
) -> Result<Option<Arc<rustls::ClientConfig>>, RelayError> {
	if plain(&target.url)? {
		return Ok(None);
	}
	let setup = |error: rustls::Error| RelayError::Tls(Arc::new(io::Error::other(error)));
	let provider = Arc::new(rustls::crypto::ring::default_provider());
	let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
		.with_safe_default_protocol_versions()
		.map_err(setup)?;
	let mut config = if let Some(ca) = &target.ca {
		let mut roots = rustls::RootCertStore::empty();
		roots
			.add(ca.clone())
			.map_err(|error| RelayError::Tls(Arc::new(io::Error::other(error))))?;
		builder.with_root_certificates(roots).with_no_client_auth()
	} else {
		let verifier = rustls_platform_verifier::Verifier::new(provider).map_err(setup)?;
		builder
			.dangerous()
			.with_custom_certificate_verifier(Arc::new(verifier))
			.with_no_client_auth()
	};
	config.alpn_protocols = vec![b"http/1.1".to_vec()];
	Ok(Some(Arc::new(config)))
}
