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
	sync::watch,
	task::JoinSet,
};

use crate::daemon::{
	identity::Identity,
	outbox::{Budget, Inbox, Outbox, SendError},
	remote::{
		access::Forward,
		proto::{Codec, Compressor, Tally},
		tunnel,
	},
	transport::AsyncClientStream,
	wire::{self, Reply, Request, Route},
};

/// The highest send priority: screen sound packets go ahead of frames
/// so playback doesn't stall behind them.
pub(super) const AUDIO_PRIORITY: i32 = 3;

/// The send priority (noq sends higher first, the same round robin) of
/// control, screen sharing frames and the streams of the panes the client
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
}

/// The reply streams of one connection besides control.
#[derive(Default)]
pub(super) struct Lanes {
	/// Each stream's writer, by what it carries.
	pub(super) open: HashMap<Route, Lane>,
	/// Screen sharing sessions the client closed: what they still report is
	/// dropped rather than opening their streams again (a client never reuses
	/// a session id).
	closed:          HashSet<u64>,
	/// Whether pages travel independently of the pane's stream. Older
	/// handshake snapshots and metered checkpoints order pages with the pane.
	history:         bool,
	/// The panes the client shows ([`Request::Shown`]): their streams go
	/// ahead of the other panes'. None until it says (a client before
	/// [`wire::PULL_LEVEL`] never does).
	shown:           HashSet<u64>,
}

impl Lanes {
	/// Notes the protocol level `version` of the client's hello.
	pub(super) fn greeted(&mut self, version: u32) {
		// In-place checkpoints replace a mirror's history. Use the same
		// ordered stream for their pages so an earlier page cannot overtake
		// its replacement checkpoint.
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
}

/// How a session's streams beside control go, as its login was accepted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Streams {
	/// The codec of the replies.
	pub(super) codec:   Codec,
	/// Where the tunnel streams the client opens may connect.
	pub(super) forward: Forward,
}

/// Relays between the client and its daemon until either leaves: requests
/// up the control stream (the hello stamped with the verified identity),
/// replies down in `streams.codec` — each pane's, each pane's scrollback
/// and each screen sharing session's on its own stream, with a separate
/// higher-priority sound stream, the rest on control — and serves the
/// tunnel streams the client opens as `streams.forward` allows ([`tunnel`]).
pub(super) async fn proxy(
	conn: &Conn,
	send: SendStream,
	recv: RecvStream,
	daemon: AsyncClientStream,
	identity: Identity,
	greeting: Option<Bytes>,
	streams: Streams,
) -> io::Result<()> {
	let Streams { codec, forward } = streams;
	#[cfg(unix)]
	let (from_daemon, to_daemon) = daemon.into_split();
	#[cfg(windows)]
	let (from_daemon, to_daemon) = tokio::io::split(daemon);
	let lanes = Mutex::new(Lanes::default());
	let tally = Arc::new(Tally::default());
	let writers = Writers::new(Budget::default(), codec, Arc::clone(&tally));
	let outcome = tokio::select! {
		result = upstream(recv, greeting, to_daemon, identity, &lanes) => result,
		result = downstream(conn, send, from_daemon, &lanes, writers) => result,
		result = tunnel::accept(conn, forward) => result,
	};
	tracing::debug!(
		stats = %conn.link_stats(),
		sent = %tally,
		?codec,
		"remote session ended"
	);
	outcome
}

/// Client requests to the daemon, `greeting` (the hello the client's
/// login carried) first; a screen sharing session's close also finishes
/// its streams (once what is queued on them went out).
#[tracing::instrument(level = "trace", skip_all, name = "remote_upstream")]
pub(super) async fn upstream(
	mut recv: RecvStream,
	mut greeting: Option<Bytes>,
	mut to_daemon: impl AsyncWrite + Unpin,
	identity: Identity,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let mut greeted = false;
	loop {
		let payload = match greeting.take() {
			Some(frame) => frame,
			None => Bytes::from(read_frame(&mut recv, wire::MAX_FRAME).await?),
		};
		// A newer protocol's request decodes to nothing here and passes
		// as it is: the daemon decides what it is.
		let request = Request::decode(payload.clone()).ok();
		let payload = stamp(payload, request.as_ref(), &identity, &mut greeted)?;
		// Before the hello reaches the daemon, so before any reply to it.
		match &request {
			Some(Request::Hello { version, .. }) => lanes.lock().greeted(*version),
			// It passes all the same: the daemon notes what its windows show.
			Some(Request::Shown { panes }) => lanes.lock().show(panes),
			_ => {},
		}
		if let Some(id) = request.as_ref().and_then(Request::closes_screen) {
			let mut lanes = lanes.lock();
			lanes.closed.insert(id);
			// Each writer finishes its stream when its sender drops.
			lanes.open.remove(&Route::Screen(id));
			lanes.open.remove(&Route::Audio(id));
		}
		write_frame(&mut to_daemon, &payload).await?;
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
		Some(Request::Hello { version, kind, window, fresh, every, .. }) => {
			*greeted = true;
			let hello = Request::Hello {
				version:  *version,
				identity: Some(identity.clone()),
				kind:     *kind,
				window:   window.clone(),
				fresh:    *fresh,
				every:    *every,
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

/// Daemon replies to the client's streams. A full lane ends the connection
/// rather than delivering a later frame after a missing one.
#[tracing::instrument(level = "trace", skip_all, name = "remote_downstream")]
pub(super) async fn downstream(
	conn: &Conn,
	send: SendStream,
	mut from_daemon: impl AsyncRead + Unpin,
	lanes: &Mutex<Lanes>,
	mut writers: Writers,
) -> io::Result<()> {
	let control = writers.spawn(async move { Ok(send) }, FRONT_PRIORITY);
	loop {
		let payload = match read_frame(&mut from_daemon, wire::MAX_FRAME).await {
			Ok(payload) => Bytes::from(payload),
			Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
			Err(error) => return Err(error),
		};
		// A reply this build cannot read goes down control: the client
		// decides what it is.
		let Some(route) = Reply::decode(payload.clone()).ok().and_then(|r| r.route()) else {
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
		let priority = lanes.priority(route);
		let lane = lanes.open.entry(route).or_insert_with(|| {
			let (Route::Pane(id) | Route::History(id) | Route::Screen(id) | Route::Audio(id)) = route;
			let conn = conn.clone();
			let open = async move {
				let mut stream = conn.open_uni().await.map_err(io::Error::other)?;
				// The header is raw: the codec starts behind it.
				stream
					.write_all(&id.to_le_bytes())
					.await
					.map_err(io::Error::other)?;
				Ok(stream)
			};
			writers.spawn(open, priority)
		});
		match lane.frames.send(payload) {
			// A stream the client stopped only loses its own replies.
			Ok(()) | Err(SendError::Closed) => {},
			Err(full @ SendError::Full) => return Err(io::Error::other(full)),
		}
	}

	// The daemon can close immediately after a final reply. Finish the
	// streams before proxy closes QUIC, but don't keep a dead session open
	// indefinitely for a peer that stopped reading.
	drop(control);
	lanes.lock().open.clear();
	let _ = tokio::time::timeout(Duration::from_secs(1), async {
		while writers.jobs.join_next().await.is_some() {}
	})
	.await;
	Ok(())
}

/// All the reply writers of one viewer, including control. Dropping this
/// set aborts even writers still opening streams or draining closed lanes.
pub(super) struct Writers {
	/// Shared by every lane, including the frame each is writing.
	budget:          Budget,
	/// Writer tasks, scoped to this viewer.
	pub(super) jobs: JoinSet<()>,
	/// The negotiated codec, with a separate compressor for each stream.
	codec:           Codec,
	/// Bytes written by this connection.
	tally:           Arc<Tally>,
}

impl Writers {
	/// One attachment's writers; no other viewer spends this budget.
	pub(super) fn new(budget: Budget, codec: Codec, tally: Arc<Tally>) -> Self {
		Self { budget, jobs: JoinSet::new(), codec, tally }
	}

	/// Starts a writer at `priority` for the stream `open` yields.
	pub(super) fn spawn(
		&mut self,
		open: impl Future<Output = io::Result<SendStream>> + Send + 'static,
		priority: i32,
	) -> Lane {
		// Don't retain finished tasks as screen sessions come and go.
		while self.jobs.try_join_next().is_some() {}
		let (frames, rx) = self.budget.channel();
		let (priority, mut asked) = watch::channel(priority);
		let codec = self.codec;
		let tally = Arc::clone(&self.tally);
		self.jobs.spawn(tracing::Instrument::instrument(
			async move {
				let written: io::Result<()> = async {
					let mut stream = open.await?;
					let mut compressor = Compressor::new(codec)?;
					write_lane(&mut stream, &rx, &mut asked, &mut compressor, &tally).await?;
					stream.finish().map_err(io::Error::other)?;
					// A QUIC connection close discards unacknowledged replies.
					let _ = stream.stopped().await;
					Ok(())
				}
				.await;
				if let Err(error) = written {
					tracing::debug!(kind = ?error.kind(), "remote reply writer ended");
				}
			},
			tracing::trace_span!("remote_writer"),
		));
		Lane { frames, priority }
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
				let mut wire = compressor.frame(frame.bytes.into_bytes())?;
				tally.add(wire.bytes() as u64, payload as u64);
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
			},
		}
	}
}
