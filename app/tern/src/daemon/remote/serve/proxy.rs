//! A logged-in client's session: requests up to its daemon, replies down
//! the control stream and the reply streams beside it, each at its send
//! priority, and the tunnel streams it opens.

use std::{
	collections::{HashMap, HashSet},
	io,
	sync::Arc,
	time::Duration,
};

use bytes::Bytes;
use noq::{RecvStream, SendStream};
use parking_lot::Mutex;
use stencil_net::{
	Conn,
	frame::{read_frame, write_frame},
};
use tokio::{
	io::{AsyncRead, AsyncWrite},
	sync::{oneshot, watch},
	task::JoinSet,
};

use crate::daemon::{
	identity::Identity,
	outbox::{Budget, Inbox, Outbox, SendError},
	remote::{
		access::Forward,
		media_route,
		proto::{AudioPacket, Compressor, Encoding, Tally},
		tunnel,
	},
	transport::AsyncClientStream,
	wire::{self, Reply, Request, Route},
};

/// Sound and control replies go ahead of screen frames.
pub(super) const AUDIO_PRIORITY: i32 = 3;

/// The send priority (noq sends higher first, the same round robin) of
/// screen sharing frames and the streams of the panes the client
/// shows ([`Request::Shown`]): what the user waits on.
pub(super) const FRONT_PRIORITY: i32 = 2;

/// The send priority of the other panes' streams: their screens and output
/// go out while what is shown has nothing to send.
pub(super) const PANE_PRIORITY: i32 = 1;

/// The send priority of a pane's scrollback stream ([`Route::History`]),
/// below every other stream's: scrollback goes out only when nothing else
/// has anything to send.
pub(super) const HISTORY_PRIORITY: i32 = 0;

/// A reply stream's writer: the frames for it, and its send priority.
pub(super) struct Lane {
	/// Frames to write, in order.
	pub(super) frames:   Outbox,
	/// Its priority, which changes as its pane comes on screen or leaves it
	/// ([`Lanes::show`]).
	pub(super) priority: watch::Sender<i32>,
	/// Resolves once this writer has finished and released its stream.
	pub(super) done:     oneshot::Receiver<()>,
}

/// The reply streams of one connection besides control.
#[derive(Default)]
pub(super) struct Lanes {
	/// Input frames carry audio epochs only after negotiation.
	pub(super) audio_datagrams: bool,
	/// Open screens and their accepted audio epochs (zero while muted).
	pub(super) audio: HashMap<u64, u64>,
	/// Each stream's writer, by what it carries.
	pub(super) open: HashMap<Route, Lane>,
	/// Screen sharing sessions the client closed: what they still report is
	/// dropped rather than opening their streams again (a client never reuses
	/// a session id).
	closed: HashSet<u64>,
	/// Panes the client killed ([`Request::Kill`]): their replies still in
	/// flight are dropped rather than opening their streams again, until the
	/// client starts or syncs that id again or the daemon announces it
	/// (`Snapshot` or `Synced { gone: false }`).
	closed_panes: HashSet<u64>,
	/// Live tmux mirror shadow panes indexed by their host pane (`Reply::Tmux`),
	/// whose `Request::Kill` is ignored by the daemon (`server.rs`).
	tmux_mirrors: HashMap<u64, HashSet<u64>>,
	/// Completion signals of retired route writers that are still draining
	/// so a reused pane id waits for its predecessor stream to finish first.
	draining: HashMap<Route, oneshot::Receiver<()>>,
	/// Whether pages travel independently of the pane's stream. Older
	/// handshake snapshots and metered checkpoints order pages with the pane.
	history: bool,
	adaptive_screen: bool,
	/// The panes the client shows ([`Request::Shown`]): their streams go
	/// ahead of the other panes'. None until it says (a client before
	/// [`wire::PULL_LEVEL`] never does).
	shown: HashSet<u64>,
}

impl Lanes {
	/// Notes the protocol levels of the client's hello, `orchestration` on its
	/// own scale ([`wire::ORCHESTRATION`]).
	pub(super) fn greeted(&mut self, version: u32, orchestration: u32) {
		// In-place checkpoints replace a mirror's history. Use the same
		// ordered stream for their pages so an earlier page cannot overtake
		// its replacement checkpoint.
		self.adaptive_screen = orchestration >= wire::SCREEN_LEVEL;
		self.history = (wire::LATE_SNAPSHOTS..wire::CREDIT_LEVEL).contains(&version);
	}

	/// The stream `route` takes to this client: an older client's
	/// scrollback rides its pane's stream, behind the pane's screens.
	pub(super) const fn lane(&self, route: Route) -> Route {
		match route {
			Route::History(pane) if !self.history => Route::Pane(pane),
			route => route,
		}
	}

	/// The send priority of the stream for `route` (as [`Self::lane`]
	/// maps it): screen sound first, then screen sharing frames and the
	/// shown panes' streams with control, the other panes below them, and
	/// scrollback last.
	pub(super) fn priority(&self, route: Route) -> i32 {
		match route {
			Route::Audio(_) => AUDIO_PRIORITY,
			Route::Screen(_) => FRONT_PRIORITY,
			Route::Pane(pane) if self.shown.contains(&pane) => FRONT_PRIORITY,
			Route::Pane(_) => PANE_PRIORITY,
			Route::History(_) => HISTORY_PRIORITY,
		}
	}

	/// Notes that the client shows `panes` now: the open streams of the
	/// panes that came on screen or left it change priority.
	pub(super) fn show(&mut self, panes: &[u64]) {
		let was = std::mem::replace(&mut self.shown, panes.iter().copied().collect());
		for (&route, lane) in &self.open {
			if let Route::Pane(pane) = route
				&& was.contains(&pane) != self.shown.contains(&pane)
			{
				lane.priority.send_replace(self.priority(route));
			}
		}
	}

	/// Whether `pane` is currently tracked as a tmux mirror shadow pane.
	fn is_shadow(&self, pane: u64) -> bool {
		self
			.tmux_mirrors
			.values()
			.any(|mirrors| mirrors.contains(&pane))
	}

	/// Updates the live tmux shadow mirrors hosted by `host_pane`.
	fn set_tmux_mirrors(&mut self, host_pane: u64, view: Option<&wire::TmuxView>) {
		match view {
			Some(view) if !view.mirrors.is_empty() => {
				self
					.tmux_mirrors
					.insert(host_pane, view.mirrors.iter().copied().collect());
			},
			_ => {
				self.tmux_mirrors.remove(&host_pane);
			},
		}
	}

	/// Retires `route` out of `open` and retains its completion signal until
	/// its writer finishes draining.
	fn retire_route(&mut self, route: Route) {
		self
			.draining
			.retain(|_, rx| matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
		if let Some(mut lane) = self.open.remove(&route)
			&& matches!(lane.done.try_recv(), Err(oneshot::error::TryRecvError::Empty))
		{
			self.draining.insert(route, lane.done);
		}
	}

	/// Takes any still-draining writer signal for `route` so a new writer on
	/// a reused pane id waits for the old stream to drain first.
	fn take_draining(&mut self, route: Route) -> Option<oneshot::Receiver<()>> {
		self
			.draining
			.retain(|_, rx| matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
		self.draining.remove(&route)
	}

	/// Drops open stream lanes for `pane` so its reply writers finish and
	/// release their compression state, leaving client-declared `shown`
	/// untouched.
	pub(super) fn close_pane(&mut self, pane: u64) {
		self.tmux_mirrors.remove(&pane);
		self.retire_route(Route::Pane(pane));
		self.retire_route(Route::History(pane));
	}

	/// Closes lanes and marks a tombstone for `pane` after `Request::Kill`,
	/// ignoring tmux mirror shadow panes whose kills the daemon ignores.
	pub(super) fn kill_pane(&mut self, pane: u64) {
		if self.is_shadow(pane) {
			return;
		}
		self.closed_panes.insert(pane);
		self.close_pane(pane);
	}

	/// The client starts, restarts or syncs `pane` again: its replies are
	/// wanted from here on. A pane the client spawns hears no snapshot first
	/// (the daemon skips the window that started it), so the tombstone
	/// cannot wait for one.
	pub(super) fn reopen_pane(&mut self, pane: u64) {
		self.closed_panes.remove(&pane);
	}

	/// Retains only stream lanes for `live` panes (plus screen and audio
	/// routes) and clears tombstones of panes reported live, without mutating
	/// client-declared `shown`.
	pub(super) fn retain_panes(&mut self, live: &[u64]) {
		let keep: HashSet<u64> = live.iter().copied().collect();
		self.closed_panes.retain(|pane| !keep.contains(pane));
		self.tmux_mirrors.retain(|pane, _| keep.contains(pane));
		let stale: Vec<Route> = self
			.open
			.keys()
			.copied()
			.filter(|route| match route {
				Route::Pane(pane) | Route::History(pane) => !keep.contains(pane),
				Route::Screen(_) | Route::Audio(_) => false,
			})
			.collect();
		for route in stale {
			self.retire_route(route);
		}
	}
}

/// How a session's streams beside control go, as its login was accepted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Streams {
	/// A dedicated client-initiated screen stream was negotiated.
	pub(super) screen_input: bool,
	/// The encoding of the replies.
	pub(super) encoding:     Encoding,
	/// Where the tunnel streams the client opens may connect.
	pub(super) forward:      Forward,
}

/// Relays between the client and its daemon until either leaves: requests
/// up control (the hello stamped with the verified identity) and the
/// optional screen input stream,
/// replies down in `streams.encoding` — each pane's, each pane's scrollback
/// and each screen sharing session's on its own stream, with a separate
/// higher-priority sound stream backing up audio datagrams, the rest on control
/// — and serves the tunnel streams the client opens as `streams.forward` allows
/// ([`tunnel`]).
pub(super) async fn proxy(
	conn: &Conn,
	send: SendStream,
	recv: RecvStream,
	daemon: AsyncClientStream,
	identity: Identity,
	greeting: Option<Bytes>,
	streams: Streams,
) -> io::Result<()> {
	let Streams { encoding, forward, screen_input } = streams;
	#[cfg(unix)]
	let (from_daemon, to_daemon) = daemon.into_split();
	#[cfg(windows)]
	let (from_daemon, to_daemon) = tokio::io::split(daemon);
	let lanes = Mutex::new(Lanes { audio_datagrams: encoding.audio, ..Default::default() });
	let tally = Arc::new(Tally::default());
	let writers = Writers::new(Budget::default(), encoding, Arc::clone(&tally));
	let outcome = tokio::select! {
		result = upstream(screen_input.then_some(conn), recv, greeting, to_daemon, identity, &lanes) => result,
		result = downstream(conn, send, from_daemon, &lanes, writers) => result,
		result = tunnel::accept(conn, forward) => result,
	};
	if let Err(error) = &outcome
		&& conn.close_reason().is_none()
	{
		tracing::warn!(%error, "remote session failed");
	}
	tracing::debug!(
		stats = %conn.link_stats(),
		sent = %tally,
		?encoding,
		"remote session ended"
	);
	outcome
}

/// Client requests to the daemon, `greeting` (the hello the client's
/// login carried) first; a screen sharing session's close also finishes
/// its streams (once what is queued on them went out).
#[tracing::instrument(level = "trace", skip_all, name = "remote_upstream")]
pub(super) async fn upstream(
	input: Option<&Conn>,
	recv: RecvStream,
	greeting: Option<Bytes>,
	to_daemon: impl AsyncWrite + Unpin,
	identity: Identity,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let accept = async {
		match input {
			Some(conn) => conn.accept_uni().await.ok(),
			None => None,
		}
	};
	merge(recv, greeting, to_daemon, identity, lanes, accept).await
}

/// Own the reader across selection so a partial length or body survives
/// another stream winning. EOF or malformed input retires only this reader.
async fn next_input<R: AsyncRead + Unpin>(
	reader: Option<R>,
	audio: bool,
) -> Option<(R, Request, u64)> {
	use stencil_screen::proto as screen;
	use tokio::io::AsyncReadExt as _;
	let mut stream = reader?;
	let payload = read_frame(&mut stream, crate::daemon::remote::proto::MAX_SCREEN_INPUT)
		.await
		.ok()?;
	let Request::Screen { id, request } = Request::decode(payload.into()).ok()? else {
		return None;
	};
	let enabled = matches!(
		request,
		screen::Request::Open(screen::Open { audio: Some(_), .. }) | screen::Request::Audio(Some(_))
	);
	let epoch = if audio && enabled {
		stream.read_u64_le().await.ok()?
	} else {
		0
	};
	Some((stream, Request::Screen { id, request }, epoch))
}

/// The daemon sees its stamped greeting first, then complete frames.
pub(super) async fn merge<R: AsyncRead + Unpin>(
	mut recv: impl AsyncRead + Unpin,
	mut greeting: Option<Bytes>,
	mut to_daemon: impl AsyncWrite + Unpin,
	identity: Identity,
	lanes: &Mutex<Lanes>,
	accept: impl Future<Output = Option<R>>,
) -> io::Result<()> {
	let mut greeted = false;
	let mut accept = std::pin::pin!(accept);
	let mut accepting = true;
	let audio = lanes.lock().audio_datagrams;
	let mut input = std::pin::pin!(next_input::<R>(None, audio));
	let mut reading = false;
	loop {
		// Keep the same control read alive while servicing screen requests.
		let mut control = std::pin::pin!(async {
			match greeting.take() {
				Some(frame) => Ok::<_, io::Error>(frame),
				None => read_frame(&mut recv, wire::MAX_FRAME)
					.await
					.map(Bytes::from),
			}
		});
		loop {
			let (payload, request, from_control, epoch) = tokio::select! {
				biased;
				stream = &mut accept, if greeted && accepting => {
					accepting = false;
					reading = stream.is_some();
					input.set(next_input(stream, audio));
					continue;
				}
				frame = &mut input, if reading => {
					let Some((stream, request, epoch)) = frame else {
						reading = false;
						continue;
					};
					input.set(next_input(Some(stream), audio));
					// Forward only the validated variant, even to a newer daemon.
					(Bytes::from(request.encode()), Some(request), false, epoch)
				}
				frame = &mut control => {
					let payload = frame?;
					let request = Request::decode(payload.clone()).ok();
					(payload, request, true, 0)
				}
			};
			let payload = stamp(payload, request.as_ref(), &identity, &mut greeted)?;
			// Before the hello reaches the daemon, so before any reply to it.
			match &request {
				Some(Request::Hello { version, orchestration, .. }) => {
					lanes.lock().greeted(*version, *orchestration);
				},
				Some(Request::Screen { id, request: stencil_screen::proto::Request::Open(_) }) => {
					let mut lanes = lanes.lock();
					lanes.closed.remove(id);
					if audio {
						lanes.audio.insert(*id, epoch);
					}
				},
				Some(Request::Screen { id, request: stencil_screen::proto::Request::Audio(_) })
					if audio =>
				{
					if let Some(current) = lanes.lock().audio.get_mut(id) {
						*current = epoch;
					}
				},
				Some(Request::Shown { panes }) => lanes.lock().show(panes),
				Some(Request::Spawn(spawn) | Request::RestartPane { spawn, .. }) => {
					lanes.lock().reopen_pane(spawn.pane);
				},
				Some(Request::Sync { pane, .. }) => lanes.lock().reopen_pane(*pane),
				_ => {},
			}
			if let Some(id) = request.as_ref().and_then(Request::closes_screen) {
				let mut lanes = lanes.lock();
				lanes.closed.insert(id);
				lanes.audio.remove(&id);
				// Each writer finishes its stream when its sender drops.
				lanes.retire_route(Route::Screen(id));
				lanes.retire_route(Route::Audio(id));
			}
			write_frame(&mut to_daemon, &payload).await?;
			if let Some(Request::Kill { pane }) = &request {
				lanes.lock().kill_pane(*pane);
			}
			if from_control {
				break;
			}
		}
	}
}

/// A client request `payload` (decoded as `request`, `None` when this
/// build cannot read it) as the daemon hears it: the first must be a
/// hello, and every hello carries the identity verified here (the client
/// cannot claim one, nor skip the hello and act as the daemon's local
/// user).
///
/// # Errors
/// When a request comes before the hello.
pub(super) fn stamp(
	payload: Bytes,
	request: Option<&Request>,
	identity: &Identity,
	greeted: &mut bool,
) -> io::Result<Bytes> {
	match request {
		Some(Request::Hello { version, kind, window, fresh, every, orchestration, .. }) => {
			*greeted = true;
			let hello = Request::Hello {
				version:       *version,
				identity:      Some(identity.clone()),
				kind:          *kind,
				window:        window.clone(),
				fresh:         *fresh,
				every:         *every,
				native:        false,
				orchestration: *orchestration,
			};
			Ok(Bytes::from(hello.encode()))
		},
		_ if !*greeted => Err(io::Error::new(
			io::ErrorKind::InvalidData,
			stencil_i18n::tr!("daemon.remote_serve_proxy.request_before_hello",).into_owned(),
		)),
		_ => Ok(payload),
	}
}

/// Daemon replies to the client's streams. A full lane or failed ordered
/// writer ends the connection rather than leaving a mirror missing replies.
#[tracing::instrument(level = "trace", skip_all, name = "remote_downstream")]
pub(super) async fn downstream(
	conn: &Conn,
	send: SendStream,
	mut from_daemon: impl AsyncRead + Unpin,
	lanes: &Mutex<Lanes>,
	mut writers: Writers,
) -> io::Result<()> {
	let control = writers.spawn(async move { Ok(send) }, AUDIO_PRIORITY, None, None);
	loop {
		let frame = {
			// A writer can fail while the daemon is idle. Keep a partial frame
			// across other writers' successful completions.
			let mut frame = std::pin::pin!(read_frame(&mut from_daemon, wire::MAX_FRAME));
			loop {
				tokio::select! {
					biased;
					Some(done) = writers.jobs.join_next() => done.map_err(io::Error::other)??,
					result = &mut frame => break result,
				}
			}
		};
		let payload = match frame {
			Ok(payload) => Bytes::from(payload),
			Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
			Err(error) => return Err(error),
		};
		// A reply this build cannot read goes down control: the client
		// decides what it is.
		let reply = Reply::decode(payload.clone()).ok();
		#[cfg(feature = "screen-bench")]
		if let Some(Reply::Screen { event: stencil_screen::proto::Event::Frame { seq, .. }, .. }) =
			&reply
			&& stencil_screen::bench::active()
		{
			let stats = conn.link_stats();
			stencil_screen::bench::mark("proxy", *seq, stats.lost_packets as usize);
			stencil_screen::bench::mark("cwnd", *seq, stats.cwnd as usize);
		}
		let Some(route) = reply.as_ref().and_then(Reply::route) else {
			if let Some(Reply::Panes { panes, .. }) = &reply {
				lanes.lock().retain_panes(panes);
			}
			control.frames.send(payload).map_err(io::Error::other)?;
			continue;
		};
		let mut lanes = lanes.lock();
		let route = lanes.lane(route);
		if let Route::Screen(id) | Route::Audio(id) = route
			&& lanes.closed.contains(&id)
		{
			continue;
		}
		if writers.encoding.audio
			&& let Some(Reply::Screen { id, event: stencil_screen::proto::Event::Audio { seq, data } }) =
				&reply
		{
			let Some(epoch) = lanes.audio.get(id).copied().filter(|&epoch| epoch != 0) else {
				continue;
			};
			let audio = AudioPacket { id: *id, epoch, seq: *seq, data };
			if writers.send_audio(conn, &audio) {
				continue;
			}
		}
		if let Route::Pane(pane) | Route::History(pane) = route
			&& lanes.closed_panes.contains(&pane)
		{
			if !matches!(reply, Some(Reply::Snapshot { .. } | Reply::Synced { gone: false, .. })) {
				continue;
			}
			lanes.closed_panes.remove(&pane);
		}
		if let Some(Reply::Tmux { pane, view }) = &reply {
			lanes.set_tmux_mirrors(*pane, view.as_ref());
		}
		let priority = lanes.priority(route);
		if !lanes.open.contains_key(&route) {
			if lanes.adaptive_screen && matches!(route, Route::Screen(_)) {
				conn.revalidate_min_rtt();
			}
			let conn = conn.clone();
			let prev = lanes.take_draining(route);
			let open = async move { conn.open_uni().await.map_err(io::Error::other) };
			let spawned = writers.spawn(open, priority, Some(route), prev);
			lanes.open.insert(route, spawned);
		}
		let lane = lanes.open.get(&route).expect("lane opened");
		match lane.frames.send(payload) {
			Ok(()) => {},
			Err(SendError::Closed) if media_route(route) => {},
			Err(error) => return Err(io::Error::other(error)),
		}
		// The daemon says nothing more of this pane: what it sends under the
		// id from here on is a new pane's (a window restarts a pane gone from
		// the daemon under its id), on a new stream that waits in `draining`
		// until this writer delivered the terminal reply.
		if let Some(
			Reply::Synced { pane, gone: true, .. } | Reply::Failed { pane, terminal: true, .. },
		) = reply
		{
			lanes.close_pane(pane);
		}
	}

	// The daemon can close immediately after a final reply. Finish the
	// streams before proxy closes QUIC, but don't keep a dead session open
	// indefinitely for a peer that stopped reading.
	drop(control);
	lanes.lock().open.clear();
	tokio::time::timeout(Duration::from_secs(1), async {
		while let Some(done) = writers.jobs.join_next().await {
			done.map_err(io::Error::other)??;
		}
		Ok(())
	})
	.await
	.unwrap_or(Ok(()))
}

/// All the reply writers of one viewer, including control. Dropping this
/// set aborts even writers still opening streams or draining closed lanes.
pub(super) struct Writers {
	/// Shared by every lane, including the frame each is writing.
	budget:          Budget,
	/// Writer tasks, scoped to this viewer.
	pub(super) jobs: JoinSet<io::Result<()>>,
	/// The negotiated encoding, with a separate compressor for each stream.
	encoding:        Encoding,
	/// Bytes written by this connection.
	tally:           Arc<Tally>,
}

impl Writers {
	/// One attachment's writers; no other viewer spends this budget.
	pub(super) fn new(budget: Budget, encoding: Encoding, tally: Arc<Tally>) -> Self {
		Self { budget, jobs: JoinSet::new(), encoding, tally }
	}

	/// Send immediately, without queuing behind any reliable writer. Under
	/// congestion noq evicts old datagrams to admit the newest packet.
	fn send_audio(&self, conn: &Conn, packet: &AudioPacket<'_>) -> bool {
		let bytes = packet.data.len() + AudioPacket::HEADER;
		let maximum = conn.quic().max_datagram_size();
		if !packet.fits(maximum) {
			tracing::debug!(bytes, ?maximum, "screen audio exceeds datagram limit, using stream");
			return false;
		}
		if let Err(error) = conn.quic().send_datagram(packet.encode()) {
			tracing::debug!(%error, "screen audio datagram failed, using stream");
			return false;
		}
		self.tally.add(bytes as u64, bytes as u64);
		true
	}

	/// Starts a writer at `priority` for the stream `open` yields, waiting for
	/// `prev` to finish draining when replacing a closed stream on the same
	/// route. `None` for `route` denotes control.
	pub(super) fn spawn(
		&mut self,
		open: impl Future<Output = io::Result<SendStream>> + Send + 'static,
		priority: i32,
		route: Option<Route>,
		prev: Option<oneshot::Receiver<()>>,
	) -> Lane {
		let (frames, rx) = self.budget.channel();
		let (priority, mut asked) = watch::channel(priority);
		let (done_tx, done_rx) = oneshot::channel();
		let encoding = self.encoding;
		let tally = Arc::clone(&self.tally);
		self.jobs.spawn(tracing::Instrument::instrument(
			async move {
				let _done = done_tx;
				let written: io::Result<()> = async {
					if let Some(prev) = prev {
						let _ = prev.await;
					}
					let mut stream = open.await?;
					// The header is raw: the codec starts behind it.
					let codec = match route {
						Some(route) => encoding.write_header(&mut stream, route).await?,
						None => encoding.control,
					};
					let mut compressor = Compressor::new(codec)?;
					let mut stopped = std::pin::pin!(stream.stopped());
					let stop = tokio::select! {
						biased;
						stop = &mut stopped => stop,
						result = write_lane(&mut stream, &rx, &mut asked, &mut compressor, &tally) => {
							result?;
							stream.finish().map_err(io::Error::other)?;
							// A QUIC connection close discards unacknowledged replies.
							stopped.await
						},
					};
					match stop? {
						Some(code) => Err(noq::WriteError::Stopped(code).into()),
						None => Ok(()),
					}
				}
				.await;
				match written {
					Err(error) if route.is_some_and(media_route) => {
						tracing::debug!(?route, %error, "remote media reply writer ended");
						Ok(())
					},
					Err(error) => {
						let stream =
							route.map_or_else(|| String::from("control"), |route| format!("{route:?}"));
						Err(io::Error::new(error.kind(), format!("{stream} reply writer: {error}")))
					},
					Ok(()) => Ok(()),
				}
			},
			tracing::trace_span!("remote_writer"),
		));
		Lane { frames, priority, done: done_rx }
	}
}

/// Writes the frames `rx` brings to `stream` until its lane closes, giving
/// the stream the priority `asked` says whenever it changes (mid-frame
/// too).
async fn write_lane(
	stream: &mut SendStream,
	rx: &Inbox,
	asked: &mut watch::Receiver<i32>,
	compressor: &mut Compressor,
	tally: &Tally,
) -> io::Result<()> {
	let _ = stream.set_priority(*asked.borrow_and_update());
	loop {
		tokio::select! {
			biased;
			Ok(()) = asked.changed() => {
				let _ = stream.set_priority(*asked.borrow_and_update());
			},
			frame = rx.recv_async() => {
				let Ok(frame) = frame else {
					return Ok(());
				};
				let payload = frame.bytes.len() + 4;
				// Move the bytes, not the charge: it lives through the last chunk's write.
				let payload_bytes = frame.bytes.into_bytes();
				#[cfg(feature = "screen-bench")]
				let sequence = if stencil_screen::bench::active()
					&& let Ok(Reply::Screen { event: stencil_screen::proto::Event::Frame { seq, .. }, .. }) = Reply::decode(payload_bytes.clone())
				{
					Some(seq)
				} else {
					None
				};
				let mut wire = compressor.frame(payload_bytes)?;
				tally.add(wire.bytes() as u64, payload as u64);
				#[cfg(feature = "screen-bench")]
				let size = wire.bytes();
				let mut chunks = wire.chunks();
				while !chunks.is_empty() {
					tokio::select! {
						biased;
						Ok(()) = asked.changed() => {
							let _ = stream.set_priority(*asked.borrow_and_update());
						},
						written = stream.write_many_chunks(&mut chunks) => {
							written.map_err(io::Error::other)?;
						},
					}
				}
				#[cfg(feature = "screen-bench")]
				if let Some(seq) = sequence {
					stencil_screen::bench::mark("written", seq, size);
				}
			},
		}
	}
}
