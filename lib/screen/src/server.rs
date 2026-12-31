//! The host's side of one session ([`Server`]).
//!
//! A session thread owns the [`Source`] and schedules one serial encoder.
//! The backend's [`Sink`] copies what changed into a capture buffer under a
//! short lock and nudges the thread; when the viewer's credit and the frame
//! interval allow, the thread exchanges that buffer for its own (the
//! capture's buffer then lags by exactly what the thread took, which the
//! next captured frame fills in) and sends it to the encoder. Sinks may
//! call in from any thread, the session's own included (a source that
//! redraws as it injects input): nothing the session holds while calling a
//! source is something a sink waits for.

use std::{
	collections::VecDeque,
	num::NonZeroU32,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread::JoinHandle,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use stencil_thread::{Builder, Qos, Wake};

use crate::{
	Button, Buttons, Display, Failure, FailureKind, Mods, Rect, ServerOptions, audio,
	keys::Code,
	proto::{self, Codec, Cursor, Event, Open, Quality, Request, SessionEnv, Tile, TileData},
	source::{self, Frame, Sink, Source},
	stream::{Grid, Stream, fitted},
};

/// Shortest time between two frames, and between two pointer positions.
const INTERVAL: Duration = Duration::from_millis(16);

/// Bytes a tile costs on the wire besides its data (its rectangle and
/// framing), for the bitrate cap.
const TILE_OVERHEAD: usize = 12;
const MIN_CHARGE: usize = 16 * 1024;

/// Minimum bitrate left for frames when sound takes most of the cap.
const MIN_VIDEO_KBPS: u32 = 128;

enum FlowPolicy {
	FramesOnly,
	FramesAndBytes { cap: Option<usize> },
}

struct Flight {
	seq:       u64,
	charged:   usize,
	published: Instant,
}

/// Acknowledge time includes decode and queueing. Require two healthy
/// samples before expanding, and contract immediately on a stall.
#[derive(Default)]
struct Adaptive {
	previous: Option<Duration>,
	window:   u64,
	budget:   usize,
}

impl Adaptive {
	fn observe(&mut self, rtt: Duration, bytes: usize) {
		self.window = proto::WINDOW;
		self.budget = 0;
		let Some(previous) = self.previous.replace(rtt) else {
			return;
		};
		// Two frames already cover a fast link. Allow one more large tile
		// in the byte budget, but never override an explicit bitrate cap.
		let slowest = rtt.max(previous);
		if slowest <= INTERVAL * 2 {
			self.budget = bytes.saturating_mul(2).min(2 * 1024 * 1024);
		} else if slowest <= INTERVAL * 6 {
			// Cover the shorter round trip at capture cadence. A longer
			// stall (loss recovery or a slow decoder) drains back to two.
			let base = rtt.min(previous);
			if base > INTERVAL * 2 {
				self.window = if base > INTERVAL * 3 {
					proto::MAX_WINDOW
				} else {
					3
				};
			}
		}
	}
}

/// Charges are fixed at publication, even if the bitrate changes before Ack.
struct Credit {
	acked:       u64,
	outstanding: VecDeque<Flight>,
	bytes:       usize,
	policy:      FlowPolicy,
	adaptive:    Option<Adaptive>,
}

impl Credit {
	fn new(byte_credit: bool, adaptive: bool) -> Self {
		let policy = if byte_credit {
			FlowPolicy::FramesAndBytes { cap: None }
		} else {
			FlowPolicy::FramesOnly
		};
		Self {
			acked: 0,
			outstanding: VecDeque::new(),
			bytes: 0,
			policy,
			adaptive: (adaptive && byte_credit).then(Adaptive::default),
		}
	}

	fn update_budget(&mut self, video: Option<u32>) {
		if let FlowPolicy::FramesAndBytes { cap } = &mut self.policy {
			*cap = video.map(|kbps| byte_budget(Some(kbps)));
		}
	}

	fn charge(&self, bytes: usize) -> usize {
		match self.policy {
			FlowPolicy::FramesOnly => 0,
			FlowPolicy::FramesAndBytes { .. } => bytes.max(MIN_CHARGE),
		}
	}

	fn may_encode(&self) -> bool {
		// The minimum charge is all we know before encoding.
		self.can_send(0)
	}

	fn can_send(&self, bytes: usize) -> bool {
		// Do not queue extra deltas behind a large refresh or IDR.
		let window = self
			.adaptive
			.as_ref()
			.filter(|_| self.bytes.saturating_add(self.charge(bytes)) <= 128 * 1024)
			.map_or(proto::WINDOW, |a| a.window.max(proto::WINDOW));
		if self.outstanding.len() as u64 >= window {
			return false;
		}
		// Even a full refresh larger than the budget must make progress.
		if self.outstanding.is_empty() {
			return true;
		}
		match self.policy {
			FlowPolicy::FramesOnly => true,
			FlowPolicy::FramesAndBytes { cap } => {
				let budget = cap.unwrap_or_else(|| {
					byte_budget(None).max(self.adaptive.as_ref().map_or(0, |a| a.budget))
				});
				self.bytes.saturating_add(self.charge(bytes)) <= budget
			},
		}
	}

	fn record(&mut self, seq: u64, bytes: usize) {
		let charged = self.charge(bytes);
		self
			.outstanding
			.push_back(Flight { seq, charged, published: Instant::now() });
		self.bytes += charged;
	}

	fn received(&mut self, seq: u64, sent: u64, now: Instant) {
		if let Some(adaptive) = &mut self.adaptive
			&& let Some(frame) = self.outstanding.iter().find(|f| f.seq == seq)
		{
			adaptive.observe(now.saturating_duration_since(frame.published), frame.charged);
		}
		self.acknowledge(seq, sent);
	}

	fn acknowledge(&mut self, seq: u64, sent: u64) {
		let through = seq.min(sent);
		if through <= self.acked {
			return;
		}
		while let Some(flight) = self
			.outstanding
			.pop_front_if(|flight| flight.seq <= through)
		{
			self.bytes -= flight.charged;
		}
		self.acked = through;
	}
}

/// One tenth of a second at the available video rate, in bytes.
fn byte_budget(video: Option<u32>) -> usize {
	video.map_or(512 * 1024, |kbps| {
		(kbps.saturating_mul(100) / 8).clamp(128 * 1024, 2 * 1024 * 1024) as usize
	})
}

/// How often the host's clipboard is polled while sharing.
const CLIPBOARD_POLL: Duration = Duration::from_millis(500);

/// Messages handled in a row before the session looks at its capture.
const BATCH: usize = 256;

/// Opens a display of a graphical session for a session: [`source::open`],
/// or a stand-in in tests.
pub type Opener =
	Box<dyn FnMut(&Display, Option<&SessionEnv>, Sink) -> Result<Box<dyn Source>, Failure> + Send>;

/// One viewer's screen sharing session on the host.
///
/// The session runs on a thread that opens the
/// [`crate::source::Source`], turns captured frames into
/// [`Event::Frame`]s under the viewer's credit and injects its input.
/// Sound, when requested, is captured and encoded on its own thread.
///
/// Nothing is captured before [`Request::Open`]. Dropping it ends the
/// session: capture stops and every key and button it pressed is released.
pub struct Server {
	/// The session thread's inbox.
	inbox:  flume::Sender<Msg>,
	/// What the session says.
	events: flume::Receiver<Event>,
	/// The session thread, joined on drop.
	thread: Option<JoinHandle<()>>,
}

/// What the session thread and the backend's [`crate::source::Sink`] share.
pub struct Shared {
	/// The newest captured frame.
	capture: Mutex<Capture>,
	/// Everything else the backend reports.
	notes:   Mutex<Notes>,
	/// A [`Msg::Nudge`] is on its way.
	nudged:  AtomicBool,
	/// The session thread's inbox.
	inbox:   flume::Sender<Msg>,
}

/// The capture buffer.
#[derive(Default)]
struct Capture {
	/// Frame width.
	width:  u32,
	/// Frame height.
	height: u32,
	/// BGRX rows, `width × 4` bytes apart.
	pixels: Vec<u8>,
	/// What changed since the session last took the pixels.
	damage: Grid,
	/// Where `pixels` lags the newest frame: the session took the newer
	/// pixels in exchange for these.
	stale:  Grid,
}

/// What the backend reported besides pixels, until the session looks.
#[derive(Default)]
struct Notes {
	/// The pointer shape changed (to `cursor`).
	shaped:   bool,
	/// The newest pointer shape.
	cursor:   Option<Cursor>,
	/// The pointer's newest position.
	at:       Option<stencil_math::Vec2>,
	/// Capture stopped for good.
	failed:   Option<Failure>,
	/// The host's displays changed.
	displays: bool,
}

/// What the session thread receives.
enum Msg {
	/// From the viewer.
	Request(Request),
	/// The backend reported something.
	Nudge,
	/// Sharing sound failed; the frame bitrate no longer reserves room for it.
	AudioStopped,
	/// The worker returned the only stream, with its baseline advanced.
	Encoded(EncodedFrame),
	#[cfg(target_os = "macos")]
	Video(Option<Tile>),
	EncodeFailed(Generation),
	#[cfg(test)]
	Gate(flume::Sender<flume::Sender<()>>),
	/// The [`Server`] is gone.
	Stop,
}

#[derive(Clone, Copy, Default)]
struct Generation {
	source: u64,
	config: u64,
}

/// Only Idle may exchange buffers. Ready owns an unpublished delta and
/// its matching baseline until publication or explicit invalidation.
enum EncodeState {
	Idle(Box<Stream>),
	Encoding,
	/// Tile work finished. The same baseline stays frozen until VT replies.
	#[cfg(target_os = "macos")]
	Video(EncodedFrame),
	Ready(EncodedFrame),
}

struct EncodeJob {
	seq:        u64,
	stream:     Box<Stream>,
	generation: Generation,
	size:       [u32; 2],
	fit:        Option<[u32; 2]>,
	restart:    bool,
	quality:    Quality,
	#[cfg(test)]
	gate:       Option<flume::Sender<flume::Sender<()>>>,
}

struct EncodedFrame {
	stream:     Box<Stream>,
	generation: Generation,
	tiles:      Vec<Tile>,
	bytes:      usize,
}

impl EncodeJob {
	fn frame(&mut self) -> std::thread::Result<Vec<Tile>> {
		// Only src (read-only during encoding) survives an unwind.
		std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			let [width, height] = self.size;
			if self.restart {
				self.stream.start(width, height, self.fit);
			}
			self.stream.took();
			self.stream.frame(self.quality, self.seq)
		}))
	}

	fn encode(mut self) -> Msg {
		let _span = tracing::trace_span!("screen_frame").entered();
		let tiles = if let Ok(tiles) = self.frame() {
			tiles
		} else {
			tracing::error!("screen encoding panicked, retrying with a fresh baseline");
			let src = std::mem::take(&mut self.stream.src);
			*self.stream = Stream::new();
			self.stream.src = src;
			self.restart = true;
			let Ok(tiles) = self.frame() else {
				return Msg::EncodeFailed(self.generation);
			};
			tiles
		};
		#[cfg(test)]
		if let Some(gate) = self.gate {
			let (permit, wait) = flume::bounded(0);
			if gate.send(permit).is_ok() {
				let _ = wait.recv();
			}
		}
		Msg::Encoded(EncodedFrame {
			stream: self.stream,
			generation: self.generation,
			bytes: bytes(&tiles),
			tiles,
		})
	}
}

impl Server {
	/// Starts the session's thread; `wake` runs whenever events wait in
	/// [`Server::try_recv`]. It can run on the session or audio thread and
	/// must not block on whoever drops the server.
	///
	/// # Errors
	///
	/// When the thread cannot start.
	pub fn start(wake: Wake) -> std::io::Result<Self> {
		Self::start_with_options(wake, ServerOptions::default())
	}

	/// Starts a session with the given flow control.
	///
	/// # Errors
	///
	/// When a session thread cannot start.
	pub fn start_with_options(wake: Wake, options: ServerOptions) -> std::io::Result<Self> {
		Self::start_with(wake, Box::new(source::open), options)
	}

	fn start_with(wake: Wake, open: Opener, options: ServerOptions) -> std::io::Result<Self> {
		let (session, events, work) = Session::new(wake, open, options);
		let inbox = session.inbox.clone();
		let results = inbox.downgrade();
		let worker = Builder::new("screen-encode", Qos::User).spawn(move || {
			while let Ok(job) = work.recv() {
				let result = job.encode();
				let Some(inbox) = results.upgrade() else {
					break;
				};
				if inbox.send(result).is_err() {
					break;
				}
			}
		})?;
		let thread = Builder::new("stencil-screen", Qos::User).spawn(move || session.run(worker))?;
		Ok(Self { inbox, events, thread: Some(thread) })
	}

	/// Hands the session `request`.
	pub fn send(&self, request: Request) {
		let _ = self.inbox.send(Msg::Request(request));
	}

	/// The next event waiting, if any.
	pub fn try_recv(&self) -> Option<Event> {
		self.events.try_recv().ok()
	}
}

impl Drop for Server {
	fn drop(&mut self) {
		let _ = self.inbox.send(Msg::Stop);
		if let Some(thread) = self.thread.take()
			&& thread.join().is_err()
		{
			tracing::error!("the screen session thread panicked");
		}
	}
}

impl Shared {
	/// Shares for a source about to open.
	fn new(inbox: flume::Sender<Msg>) -> Self {
		Self {
			capture: Mutex::new(Capture::default()),
			notes: Mutex::new(Notes::default()),
			nudged: AtomicBool::new(false),
			inbox,
		}
	}

	/// Shares no session looks at, for tests of a backend alone.
	#[cfg(test)]
	pub fn detached() -> Self {
		Self::new(flume::unbounded().0)
	}

	/// Copies what changed in `frame` ([`Sink::frame`]).
	pub fn frame(&self, frame: &Frame<'_>) {
		let (w, h) = (frame.width, frame.height);
		let row = w as usize * 4;
		let valid = w > 0
			&& h > 0
			&& frame.stride >= row
			&& frame.pixels.len() >= frame.stride * (h as usize - 1) + row;
		if !valid {
			tracing::warn!(
				width = w,
				height = h,
				stride = frame.stride,
				"captured frame without its pixels"
			);
			return;
		}
		{
			let mut capture = self.capture.lock();
			let c = &mut *capture;
			let whole = Rect { x: 0, y: 0, width: w, height: h };
			if c.width != w || c.height != h || c.pixels.len() != row * h as usize {
				// A new size, or a buffer the session handed back from
				// before one: copy it all.
				c.width = w;
				c.height = h;
				c.pixels.resize(row * h as usize, 0);
				c.damage.reset(w, h);
				c.stale.reset(w, h);
				copy(&mut c.pixels, frame, whole);
				c.damage.mark_all();
			} else {
				let pixels = &mut c.pixels;
				c.stale.runs(|r| copy(pixels, frame, r));
				c.stale.clear();
				if frame.dirty.is_empty() {
					copy(&mut c.pixels, frame, whole);
					c.damage.mark_all();
				}
				for r in frame.dirty {
					let x1 = r.x.saturating_add(r.width).min(w);
					let y1 = r.y.saturating_add(r.height).min(h);
					if r.x < x1 && r.y < y1 {
						let r = Rect { x: r.x, y: r.y, width: x1 - r.x, height: y1 - r.y };
						copy(&mut c.pixels, frame, r);
						c.damage.mark(r);
					}
				}
			}
		}
		self.nudge();
	}

	/// The pointer's shape changed ([`Sink::cursor`]).
	pub fn cursor(&self, cursor: Option<Cursor>) {
		{
			let mut notes = self.notes.lock();
			notes.shaped = true;
			notes.cursor = cursor;
		}
		self.nudge();
	}

	/// The pointer moved ([`Sink::cursor_at`]).
	pub fn cursor_at(&self, x: f32, y: f32) {
		self.notes.lock().at = Some(stencil_math::Vec2::new(x, y));
		self.nudge();
	}

	/// Capture stopped ([`Sink::fail`]).
	pub fn fail(&self, failure: Failure) {
		self.notes.lock().failed.get_or_insert(failure);
		self.nudge();
	}

	/// The displays changed ([`Sink::displays_changed`]).
	pub fn displays_changed(&self) {
		self.notes.lock().displays = true;
		self.nudge();
	}

	/// Tells the session to look, unless a nudge is already on its way.
	fn nudge(&self) {
		if !self.nudged.swap(true, Ordering::AcqRel) {
			let _ = self.inbox.send(Msg::Nudge);
		}
	}

	/// Whether a captured frame waits.
	fn changed(&self) -> bool {
		self.capture.lock().damage.any()
	}

	/// Takes the newest frame, when one changed: exchanges `pixels` (the
	/// session's previous frame) for the capture's and hands over its damage
	/// in `damage` (empty before). Returns the frame's size.
	fn take(&self, pixels: &mut Vec<u8>, damage: &mut Grid) -> Option<[u32; 2]> {
		let mut capture = self.capture.lock();
		let c = &mut *capture;
		if !c.damage.any() {
			return None;
		}
		std::mem::swap(&mut c.pixels, pixels);
		std::mem::swap(&mut c.damage, damage);
		// The buffer the capture holds now lags by exactly what was taken.
		c.damage.reset(c.width, c.height);
		c.stale.reset(c.width, c.height);
		c.stale.union(damage);
		Some([c.width, c.height])
	}
}

/// Copies rect `r` of `frame` into `pixels` (rows `frame.width × 4` apart).
fn copy(pixels: &mut [u8], frame: &Frame<'_>, r: Rect) {
	let row = frame.width as usize * 4;
	let (x, n) = (r.x as usize * 4, r.width as usize * 4);
	for y in r.y as usize..(r.y + r.height) as usize {
		let from = y * frame.stride + x;
		pixels[y * row + x..y * row + x + n].copy_from_slice(&frame.pixels[from..from + n]);
	}
}

/// The session thread's state.
struct Session {
	/// Its inbox.
	messages:         flume::Receiver<Msg>,
	/// Its inbox again, for the sinks of sources it opens.
	inbox:            flume::Sender<Msg>,
	/// Where events go.
	out:              Out,
	/// Opens displays.
	open:             Opener,
	/// The graphical session the viewer named ([`Open::session`]); `None`:
	/// this process's own.
	env:              Option<SessionEnv>,
	/// The display being shared.
	live:             Option<Live>,
	/// The host's independent sound stream, running only on request.
	sound:            audio::Stream,
	/// What frames fit within.
	fit:              Option<[u32; 2]>,
	/// How frames encode and how fast they may go.
	quality:          Quality,
	video:            bool,
	/// Only a published generation can be repaired. Unpublished callbacks
	/// may reuse the same sequence after invalidation.
	video_generation: Option<(u64, Rect)>,
	keyframe:         Option<Rect>,
	/// The last frame sent.
	seq:              u64,
	/// Frames awaiting the viewer’s cumulative acknowledgement.
	credit:           Credit,
	/// When the last frame went out.
	last_frame:       Option<Instant>,
	/// Wire size of the last frame, to update its pace if sound changes.
	last_bytes:       usize,
	/// How long after it the next may go ([`pace`]).
	gap:              Duration,
	/// What the session pressed.
	held:             Held,
	/// The only sender, closed before joining the worker.
	jobs:             flume::Sender<EncodeJob>,
	encoder:          EncodeState,
	generation:       Generation,
	#[cfg(test)]
	gate:             Option<flume::Sender<flume::Sender<()>>>,
}

/// The display a session shares.
struct Live {
	/// Its capture and input.
	source:        Box<dyn Source>,
	/// What its sink fills.
	shared:        Arc<Shared>,
	/// Which (sized as captured).
	display:       Display,
	/// Rebuild output buffers on the next job, even for a static capture.
	restart:       bool,
	/// When to poll the clipboard next.
	clipboard_at:  Instant,
	/// Whether a pointer shape went out yet.
	shaped:        bool,
	/// The pointer shape last sent.
	cursor:        Option<Cursor>,
	/// The newest pointer position, not sent yet.
	at:            Option<stencil_math::Vec2>,
	/// The pointer position last sent.
	at_sent:       Option<stencil_math::Vec2>,
	/// When it went out.
	at_sent_since: Option<Instant>,
}

/// Where a session's events go.
struct Out {
	/// The [`Server`]'s queue.
	events:  flume::Sender<Event>,
	/// Says events wait.
	wake:    Wake,
	/// Events went out since the last wake.
	pending: bool,
}

impl Out {
	fn started(&mut self, display: &Display, fit: Option<[u32; 2]>) {
		let [width, height] = fitted(display.width, display.height, fit);
		self.emit(Event::Started { display: display.clone(), width, height });
	}

	/// A producer with its own wake batching for the same event queue.
	fn fork(&self) -> Self {
		Self { events: self.events.clone(), wake: self.wake.clone(), pending: false }
	}

	fn emit(&mut self, event: Event) {
		let _ = self.events.send(event);
		self.pending = true;
	}

	/// Wakes the viewer's side once for the events batched since the last wake.
	fn wake(&mut self) {
		if std::mem::take(&mut self.pending) {
			self.wake.wake();
		}
	}
}

/// Input state: what the session pressed and where it put the pointer.
#[derive(Default)]
struct Held {
	/// Keys down, in the order they went down.
	keys:    Vec<Code>,
	/// Buttons down.
	buttons: Buttons,
	/// Where the pointer was put last.
	pointer: Option<stencil_math::Vec2>,
	/// The host refused the last input.
	refused: bool,
}

/// Each modifier with its left and right keys.
const MODIFIERS: [(Mods, Code, Code); 4] = [
	(Mods::SHIFT, Code::LEFT_SHIFT, Code::RIGHT_SHIFT),
	(Mods::CONTROL, Code::LEFT_CONTROL, Code::RIGHT_CONTROL),
	(Mods::ALT, Code::LEFT_ALT, Code::RIGHT_ALT),
	(Mods::META, Code::LEFT_META, Code::RIGHT_META),
];

impl Session {
	fn new(
		wake: Wake,
		open: Opener,
		options: ServerOptions,
	) -> (Self, flume::Receiver<Event>, flume::Receiver<EncodeJob>) {
		let (inbox, messages) = flume::unbounded();
		let (events_tx, events) = flume::unbounded();
		let (jobs, work) = flume::bounded::<EncodeJob>(1);
		let session = Self {
			messages,
			inbox,
			out: Out { events: events_tx, wake, pending: false },
			open,
			env: None,
			live: None,
			sound: audio::Stream::default(),
			fit: None,
			quality: Quality::LOSSLESS,
			seq: 0,
			video: options.video && cfg!(target_os = "macos"),
			video_generation: None,
			keyframe: None,
			credit: Credit::new(options.byte_credit, options.adaptive),
			last_frame: None,
			last_bytes: 0,
			gap: INTERVAL,
			held: Held::default(),
			jobs,
			encoder: EncodeState::Idle(Box::new(Stream::new())),
			generation: Generation::default(),
			#[cfg(test)]
			gate: None,
		};
		(session, events, work)
	}

	fn next_message(&self) -> Option<Msg> {
		let deadline = self.deadline();
		#[cfg(target_os = "macos")]
		if let EncodeState::Video(frame) = &self.encoder {
			let pending = frame.stream.pending.as_ref().expect("video submission");
			if Instant::now() >= pending.deadline {
				return Some(Msg::Video(pending.output.try_recv().ok().flatten()));
			}
			// The callback can beat the tile worker. Its one-shot channel
			// retains the result until we can select it alongside input.
			return flume::Selector::new()
				.recv(&pending.output, |tile| Msg::Video(tile.ok().flatten()))
				.recv(&self.messages, |msg| msg.unwrap_or(Msg::Stop))
				.wait_deadline(deadline.map_or(pending.deadline, |at| at.min(pending.deadline)))
				.ok();
		}
		match deadline {
			Some(at) => match self.messages.recv_deadline(at) {
				Ok(msg) => Some(msg),
				Err(flume::RecvTimeoutError::Timeout) => None,
				Err(_) => Some(Msg::Stop),
			},
			None => Some(self.messages.recv().unwrap_or(Msg::Stop)),
		}
	}

	fn run(mut self, worker: JoinHandle<()>) {
		loop {
			let first = self.next_message();
			let mut stop = first.is_some_and(|msg| self.handle(msg));
			for _ in 0..BATCH {
				if stop {
					break;
				}
				match self.messages.try_recv() {
					Ok(msg) => stop = self.handle(msg),
					Err(_) => break,
				}
			}
			if stop {
				break;
			}
			self.service();
			self.out.wake();
		}
		self.close();
		self.out.wake();
		drop(self.jobs);
		if worker.join().is_err() {
			tracing::error!("the screen encoder panicked");
		}
	}

	/// When the session must look again without a message: the next frame,
	/// pointer position or clipboard poll due.
	fn deadline(&self) -> Option<Instant> {
		let live = self.live.as_ref()?;
		let mut at = live.clipboard_at;
		if let Some(frame) = self.frame_deadline() {
			at = at.min(frame);
		}
		if live.at.is_some() {
			at = at.min(
				live
					.at_sent_since
					.map_or_else(Instant::now, |t| t + INTERVAL),
			);
		}
		Some(at)
	}

	/// Handles one message; whether the session ends.
	fn handle(&mut self, msg: Msg) -> bool {
		match msg {
			Msg::Stop => return true,
			#[cfg(test)]
			Msg::Gate(gate) => self.gate = Some(gate),
			#[cfg(target_os = "macos")]
			Msg::Video(tile) => {
				let EncodeState::Video(mut frame) =
					std::mem::replace(&mut self.encoder, EncodeState::Encoding)
				else {
					unreachable!("selected only for the current submission")
				};
				frame.stream.pending = None;
				if let Some(tile) = tile {
					frame.stream.accept_video(&tile);
					frame.bytes += bytes(std::slice::from_ref(&tile));
					frame.tiles.push(tile);
					#[cfg(feature = "screen-bench")]
					crate::bench::mark(
						"ready",
						self.seq + 1,
						usize::from(!self.credit.can_send(frame.bytes)),
					);
					self.encoder = EncodeState::Ready(frame);
				} else {
					frame.stream.video_failed();
					self.encoder = EncodeState::Idle(frame.stream);
				}
			},
			Msg::Encoded(mut frame) => {
				// A discarded delta needs a full refresh. A different source
				// cannot even reuse the raw pixels.
				if frame.generation.source != self.generation.source {
					frame.stream.forget();
				} else if frame.generation.config != self.generation.config {
					frame.stream.refresh();
				} else {
					#[cfg(target_os = "macos")]
					if frame.stream.pending.is_some() {
						#[cfg(feature = "screen-bench")]
						crate::bench::mark("submit", self.seq + 1, 0);
						self.encoder = EncodeState::Video(frame);
						return false;
					}
					if !frame.tiles.is_empty() {
						#[cfg(feature = "screen-bench")]
						crate::bench::mark(
							"ready",
							self.seq + 1,
							usize::from(!self.credit.can_send(frame.bytes)),
						);
						self.encoder = EncodeState::Ready(frame);
						return false;
					}
				}
				self.encoder = EncodeState::Idle(frame.stream);
			},
			Msg::EncodeFailed(generation) => {
				self.encoder = EncodeState::Idle(Box::new(Stream::new()));
				if generation.source == self.generation.source {
					self.encode_failed();
				}
			},
			Msg::Nudge => {
				if let Some(live) = &self.live {
					live.shared.nudged.store(false, Ordering::Release);
				}
			},
			Msg::AudioStopped => {
				if self.sound.bitrate() == 0 {
					self.update_flow();
				}
			},
			Msg::Request(request) => self.request(request),
		}
		false
	}

	fn request(&mut self, request: Request) {
		match request {
			Request::Open(open) => self.start(open),
			Request::Fit(fit) => {
				self.fit = fit;
				if let Some(live) = &mut self.live {
					live.restart = true;
					self.out.started(&live.display, fit);
					self.invalidate_config();
				}
			},
			Request::Ack(seq) => {
				#[cfg(feature = "screen-bench")]
				crate::bench::mark("ack", seq, usize::from(!self.credit.may_encode()));
				self.credit.received(seq, self.seq, Instant::now());
			},
			Request::Keyframe(seq) | Request::Recover(seq) => {
				if seq == 0 || seq > self.seq {
					return;
				}
				self.credit.acknowledge(seq, self.seq);
				let Some((generation, rect)) = self.video_generation else {
					return;
				};
				if self.quality.codec != Codec::H264 || seq < generation {
					return;
				}
				self.invalidate_config();
				if matches!(request, Request::Keyframe(_)) {
					self.keyframe = Some(rect);
				} else {
					self.video = false;
					self.quality.codec = Codec::Lossless;
				}
			},
			Request::Quality(quality) => {
				let quality = if self.video {
					quality
				} else {
					baseline(quality)
				};
				tracing::debug!(?quality, "screen quality changed");
				if quality.looks_unlike(self.quality) && self.live.is_some() {
					// What the viewer has was encoded the old way.
					self.invalidate_config();
				}
				self.quality = quality;
				self.update_flow();
			},
			Request::Audio(bitrate) => {
				if self.live.is_some() {
					self.set_sound(bitrate);
				}
			},
			Request::Close => {
				tracing::debug!("screen session closed by the viewer");
				self.close();
			},
			input => {
				if let Some(live) = &mut self.live {
					let mut inject = Inject {
						source: &mut *live.source,
						held:   &mut self.held,
						out:    &mut self.out,
					};
					inject.request(input);
				}
			},
		}
	}

	/// Starts (or restarts) sharing.
	fn start(&mut self, open: Open) {
		let _span = tracing::debug_span!("screen_open").entered();
		self.close_display();
		if open.audio.is_none() || open.session != self.env {
			self.set_sound(None);
		}
		self.fit = open.fit;
		self.quality = baseline(open.quality);
		self.env = open.session;
		// Frames still in flight belong to what was shared before: a viewer
		// starting over need not acknowledge them.
		self.credit.acknowledge(self.seq, self.seq);
		if let Some(adaptive) = &mut self.credit.adaptive {
			*adaptive = Adaptive::default();
		}
		self.update_flow();
		self.open_display(open.display.as_deref());
		if self.live.is_some() {
			if let Some(bitrate) = open.audio {
				self.set_sound(Some(bitrate));
			}
		} else {
			self.set_sound(None);
		}
	}

	/// Opens the named display (or the main display) of the graphical session.
	fn open_display(&mut self, id: Option<&str>) {
		source::wake();
		let displays = match source::displays(self.env.as_ref()) {
			Ok(displays) => displays,
			Err(failure) => {
				tracing::debug!(kind = ?failure.kind, "no displays to share");
				self.out.emit(Event::Failed(failure));
				return;
			},
		};
		self.out.emit(host(displays.clone(), self.video));
		let chosen = id
			.and_then(|id| displays.iter().find(|d| d.id == id))
			.or_else(|| displays.iter().find(|d| d.primary))
			// A virtual one is made only for who asks for it.
			.or_else(|| displays.iter().find(|d| d.id != Display::VIRTUAL_ID));
		let Some(display) = chosen.cloned() else {
			self.out.emit(Event::Failed(if displays.is_empty() {
				Failure::new(FailureKind::DisplayGone, stencil_i18n::tr!("session.no_display"))
			} else {
				Failure::new(FailureKind::Unsupported, stencil_i18n::tr!("linux.no_desktop"))
			}));
			return;
		};
		let shared = Arc::new(Shared::new(self.inbox.clone()));
		let mut source = match (self.open)(&display, self.env.as_ref(), Sink(shared.clone())) {
			Ok(source) => source,
			Err(failure) => {
				tracing::debug!(kind = ?failure.kind, "cannot share the display");
				self.out.emit(Event::Failed(failure));
				return;
			},
		};
		let (width, height) = (display.width, display.height);
		tracing::debug!(width, height, "sharing a display");
		// What the clipboard holds already is not news.
		let _ = source.clipboard();
		self.out.started(&display, self.fit);
		self.live = Some(Live {
			restart: true,
			source,
			shared,
			display,
			clipboard_at: Instant::now() + CLIPBOARD_POLL,
			shaped: false,
			cursor: None,
			at: None,
			at_sent: None,
			at_sent_since: None,
		});
	}

	/// Changes sound independently of the display and its frame credit.
	fn set_sound(&mut self, bitrate: Option<NonZeroU32>) {
		if let Some(bitrate) = bitrate {
			let mut out = self.out.fork();
			let inbox = self.inbox.clone();
			if let Err(failure) = self.sound.start(self.env.as_ref(), bitrate, move |event| {
				#[cfg(feature = "screen-bench")]
				if let Event::Audio { seq, data } = &event {
					crate::bench::mark("opus", *seq, data.len());
				}
				let stopped = matches!(event, Event::AudioStatus(Some(_)));
				out.emit(event);
				out.wake();
				if stopped {
					let _ = inbox.send(Msg::AudioStopped);
				}
			}) {
				self.out.emit(Event::AudioStatus(Some(failure)));
			}
		} else {
			self.sound.stop();
		}
		self.update_flow();
	}

	fn update_flow(&mut self) {
		let audio = self.sound.bitrate();
		self.credit.update_budget(video_kbps(self.quality, audio));
		self.gap = pace(self.last_bytes, self.quality, audio);
	}

	/// Stops sharing both the display and any sound.
	fn close(&mut self) {
		self.credit.acknowledge(self.seq, self.seq);
		self.close_display();
		self.set_sound(None);
	}

	/// Releases everything held, then drops the display's source.
	fn close_display(&mut self) {
		if let Some(mut live) = self.live.take() {
			Inject { source: &mut *live.source, held: &mut self.held, out: &mut self.out }.release();
			self.held.pointer = None;
			drop(live);
			self.generation.source += 1;
			self.video_generation = None;
			self.keyframe = None;
			if let Some(stream) = self.reclaim_stream() {
				stream.forget();
			}
		}
	}

	/// Acts on what the backend reported, then sends what is due.
	fn service(&mut self) {
		let Some(live) = &mut self.live else { return };
		let notes = std::mem::take(&mut *live.shared.notes.lock());
		if let Some(failure) = notes.failed {
			tracing::debug!(kind = ?failure.kind, "sharing stopped");
			self.close();
			self.out.emit(Event::Failed(failure));
			return;
		}
		if notes.displays && !self.relist() {
			return;
		}
		let Some(live) = &mut self.live else { return };
		if notes.shaped && !(live.shaped && live.cursor == notes.cursor) {
			live.shaped = true;
			live.cursor.clone_from(&notes.cursor);
			self.out.emit(Event::Cursor(notes.cursor));
		}
		if let Some(at) = notes.at {
			live.at = (live.at_sent != Some(at)).then_some(at);
		}
		let now = Instant::now();
		let due = |since: Option<Instant>| since.is_none_or(|t| now >= t + INTERVAL);
		if let Some(at) = live.at
			&& due(live.at_sent_since)
		{
			live.at = None;
			live.at_sent = Some(at);
			live.at_sent_since = Some(now);
			self.out.emit(Event::CursorAt { x: at.x, y: at.y });
		}
		if now >= live.clipboard_at {
			live.clipboard_at = now + CLIPBOARD_POLL;
			if let Some(text) = live.source.clipboard() {
				self.out.emit(Event::Clipboard(text));
			}
		}
		self.try_publish_frame();
		self.try_start_encode();
	}

	/// Lists the displays again after a change; whether sharing goes on.
	fn relist(&mut self) -> bool {
		let Some(live) = &mut self.live else {
			return false;
		};
		let displays = match source::displays(self.env.as_ref()) {
			Ok(displays) => displays,
			Err(failure) => {
				tracing::debug!(kind = ?failure.kind, "cannot list displays after a change");
				return true;
			},
		};
		self.out.emit(host(displays.clone(), self.video));
		if let Some(display) = displays.into_iter().find(|d| d.id == live.display.id) {
			// Its size is what frames say.
			live.display =
				Display { width: live.display.width, height: live.display.height, ..display };
			return true;
		}
		tracing::debug!("the shared display went away");
		self.close();
		self.out.emit(Event::Failed(Failure::new(
			FailureKind::DisplayGone,
			stencil_i18n::tr!("session.display_gone"),
		)));
		false
	}

	fn invalidate_config(&mut self) {
		self.generation.config += 1;
		self.video_generation = None;
		self.keyframe = None;
		if let Some(stream) = self.reclaim_stream() {
			stream.refresh();
		}
	}

	/// Discard any unpublished frame on invalidation. An in-flight job
	/// will see the changed generation when it returns.
	fn reclaim_stream(&mut self) -> Option<&mut Stream> {
		self.encoder = match std::mem::replace(&mut self.encoder, EncodeState::Encoding) {
			EncodeState::Ready(frame) => EncodeState::Idle(frame.stream),
			#[cfg(target_os = "macos")]
			EncodeState::Video(frame) => EncodeState::Idle(frame.stream),
			state => state,
		};
		match &mut self.encoder {
			EncodeState::Idle(stream) => Some(stream),
			_ => None,
		}
	}

	fn take_ready(&mut self) -> EncodedFrame {
		let EncodeState::Ready(frame) = std::mem::replace(&mut self.encoder, EncodeState::Encoding)
		else {
			unreachable!("only a ready frame can be published or discarded")
		};
		frame
	}

	fn encode_failed(&mut self) {
		self.close();
		self.out.emit(Event::Failed(Failure::new(
			FailureKind::Other,
			stencil_i18n::tr!("session.encode_failed"),
		)));
	}

	fn frame_deadline(&self) -> Option<Instant> {
		let live = self.live.as_ref()?;
		match &self.encoder {
			EncodeState::Encoding => None,
			#[cfg(target_os = "macos")]
			EncodeState::Video(_) => None,
			EncodeState::Ready(frame) if !self.credit.can_send(frame.bytes) => None,
			EncodeState::Idle(_) if !self.credit.may_encode() => None,
			EncodeState::Idle(stream) if !stream.ready() && !live.shared.changed() => stream
				.idle_refresh()
				.map(|at| self.last_frame.map_or(at, |last| at.max(last + self.gap))),
			// Give live motion up to half a frame of lead time. Ready
			// still waits for the full pacing interval and byte credit.
			#[cfg(target_os = "macos")]
			EncodeState::Idle(stream) if stream.video_active() => Some(
				self
					.last_frame
					.map_or_else(Instant::now, |t| t + self.gap.saturating_sub(INTERVAL / 2)),
			),
			_ => Some(self.last_frame.map_or_else(Instant::now, |t| t + self.gap)),
		}
	}

	fn try_publish_frame(&mut self) {
		if !matches!(self.encoder, EncodeState::Ready(_))
			|| self.frame_deadline().is_none_or(|at| at > Instant::now())
		{
			return;
		}
		let frame = self.take_ready();
		self.seq += 1;
		self.video_generation = frame.tiles.iter().find_map(|tile| match tile.data {
			TileData::H264 { generation, .. } => Some((generation, tile.rect)),
			_ => None,
		});
		self.credit.record(self.seq, frame.bytes);
		#[cfg(feature = "screen-bench")]
		crate::bench::mark("publish", self.seq, self.credit.outstanding.len());
		self.last_frame = Some(Instant::now());
		self.last_bytes = frame.bytes;
		self.gap = pace(self.last_bytes, self.quality, self.sound.bitrate());
		self
			.out
			.emit(Event::Frame { seq: self.seq, tiles: frame.tiles });
		self.encoder = EncodeState::Idle(frame.stream);
	}

	fn try_start_encode(&mut self) {
		if !matches!(self.encoder, EncodeState::Idle(_))
			|| self.frame_deadline().is_none_or(|at| at > Instant::now())
		{
			return;
		}
		let Some(live) = &mut self.live else { return };
		let EncodeState::Idle(mut stream) =
			std::mem::replace(&mut self.encoder, EncodeState::Encoding)
		else {
			unreachable!()
		};
		if let Some([width, height]) = live.shared.take(&mut stream.src, &mut stream.damage)
			&& [width, height] != [live.display.width, live.display.height]
		{
			tracing::debug!(width, height, "the shared display changed size");
			live.display.width = width;
			live.display.height = height;
			live.restart = true;
			self.generation.config += 1;
			self.video_generation = None;
			self.keyframe = None;
			self.out.started(&live.display, self.fit);
		}
		#[cfg(target_os = "macos")]
		if let Some(rect) = self.keyframe.take() {
			stream.request_keyframe(rect);
		}
		#[cfg(feature = "screen-bench")]
		crate::bench::mark("encode", self.seq + 1, self.credit.bytes);
		let job = EncodeJob {
			seq: self.seq + 1,
			stream,
			generation: self.generation,
			size: [live.display.width, live.display.height],
			fit: self.fit,
			restart: std::mem::take(&mut live.restart),
			quality: Quality {
				bitrate: video_kbps(self.quality, self.sound.bitrate())
					.and_then(std::num::NonZeroU32::new),
				..self.quality
			},
			#[cfg(test)]
			gate: self.gate.clone(),
		};
		if let Err(error) = self.jobs.try_send(job) {
			self.encoder = EncodeState::Idle(error.into_inner().stream);
			self.encode_failed();
		}
	}
}

/// The host's displays, codecs and ability to share sound.
fn host(displays: Vec<Display>, video: bool) -> Event {
	let mut codecs = Codec::ALL.to_vec();
	if video {
		codecs.push(Codec::H264);
	}
	Event::Host { os: source::os(), displays, codecs, audio: audio::available() }
}

#[cfg(target_os = "macos")]
pub fn costly_candidate(tiles: &[Tile], quality: Quality) -> bool {
	// EncodeJob already subtracted sound. Leave enough credit for another
	// frame and avoid extending the capture interval during warmup.
	let size = bytes(tiles);
	size + MIN_CHARGE > byte_budget(quality.bitrate.map(NonZeroU32::get))
		|| pace(size, quality, 0) > INTERVAL
}

/// Bytes `tiles` take on the wire, near enough for the bitrate cap.
fn bytes(tiles: &[Tile]) -> usize {
	tiles
		.iter()
		.map(|t| {
			TILE_OVERHEAD
				+ match &t.data {
					TileData::H264 { data, .. } => data.len() + 16,
					TileData::Solid(_) => 4,
					TileData::Lz4(data) | TileData::Jpeg(data) => data.len(),
				}
		})
		.sum()
}

fn baseline(mut quality: Quality) -> Quality {
	if quality.codec == Codec::H264 {
		quality.codec = Codec::Jpeg;
	}
	quality
}

fn video_kbps(quality: Quality, audio_kbps: u32) -> Option<u32> {
	let cap = quality.bitrate?.get();
	Some(cap.saturating_sub(audio_kbps).max(cap.min(MIN_VIDEO_KBPS)))
}

/// How long after a frame of `bytes` the next may go: at least the frame
/// interval, or as long as sending it takes in the bandwidth sound leaves.
fn pace(bytes: usize, quality: Quality, audio_kbps: u32) -> Duration {
	let Some(video) = video_kbps(quality, audio_kbps) else {
		return INTERVAL;
	};
	#[expect(clippy::cast_precision_loss, reason = "a frame's bytes are far below 2^52")]
	let seconds = bytes as f64 * 8.0 / (f64::from(video) * 1000.0);
	INTERVAL.max(Duration::from_secs_f64(seconds))
}

/// Injects a viewer's input into a source, keeping [`Held`] and reporting
/// whether the host takes it.
struct Inject<'a> {
	source: &'a mut dyn Source,
	held:   &'a mut Held,
	out:    &'a mut Out,
}

impl Inject<'_> {
	fn request(&mut self, request: Request) {
		match request {
			Request::Pointer { x, y, buttons, mods } => {
				if !(x.is_finite() && y.is_finite()) {
					return;
				}
				self.mods(mods);
				self.motion(x, y);
				for button in Button::ALL {
					if buttons.has(button) != self.held.buttons.has(button) {
						self.button(button, buttons.has(button));
					}
				}
			},
			Request::Wheel { x, y, dx, dy, lines, mods } => {
				if !(x.is_finite() && y.is_finite() && dx.is_finite() && dy.is_finite()) {
					return;
				}
				self.mods(mods);
				self.motion(x, y);
				let result = self.source.wheel(dx, dy, lines);
				self.report(result);
			},
			Request::Key { code, down, mods } => {
				// A modifier key's own event goes first, so matching the
				// modifiers does not press it twice.
				if MODIFIERS
					.iter()
					.any(|&(_, left, right)| code == left || code == right)
				{
					self.key(code, down);
					self.mods(mods);
				} else {
					self.mods(mods);
					self.key(code, down);
				}
			},
			Request::Text(text) => {
				let result = self.source.text(&text);
				self.report(result);
			},
			Request::Clipboard(text) => {
				let result = self.source.set_clipboard(&text);
				self.report(result);
			},
			Request::Release => self.release(),
			Request::Open(_)
			| Request::Fit(_)
			| Request::Recover(_)
			| Request::Keyframe(_)
			| Request::Ack(_)
			| Request::Quality(_)
			| Request::Audio(_)
			| Request::Close => {},
		}
	}

	/// Reports `result` when it changes whether the host takes input;
	/// whether it did.
	fn report(&mut self, result: Result<(), Failure>) -> bool {
		match result {
			Ok(()) => {
				if std::mem::take(&mut self.held.refused) {
					tracing::debug!("the host takes input again");
					self.out.emit(Event::Input(None));
				}
				true
			},
			Err(failure) => {
				if !std::mem::replace(&mut self.held.refused, true) {
					tracing::debug!(kind = ?failure.kind, "the host refuses input");
					self.out.emit(Event::Input(Some(failure)));
				}
				false
			},
		}
	}

	fn key(&mut self, code: Code, down: bool) {
		let result = self.source.key(code, down);
		let ok = self.report(result);
		if !down {
			self.held.keys.retain(|&held| held != code);
		} else if ok && !self.held.keys.contains(&code) {
			self.held.keys.push(code);
		}
	}

	fn button(&mut self, button: Button, down: bool) {
		let result = self.source.button(button, down);
		if self.report(result) || !down {
			let bit = button.bit().0;
			self.held.buttons.0 = if down {
				self.held.buttons.0 | bit
			} else {
				self.held.buttons.0 & !bit
			};
		}
	}

	fn motion(&mut self, x: f32, y: f32) {
		if self.held.pointer != Some(stencil_math::Vec2::new(x, y)) {
			let result = self.source.motion(x, y);
			if self.report(result) {
				self.held.pointer = Some(stencil_math::Vec2::new(x, y));
			}
		}
	}

	/// Holds exactly the modifiers of `mods`, pressing new ones before
	/// releasing old ones so a shortcut swap never taps Alt or Win alone.
	fn mods(&mut self, mods: Mods) {
		for (modifier, left, right) in MODIFIERS {
			if mods.contains(modifier)
				&& !self.held.keys.contains(&left)
				&& !self.held.keys.contains(&right)
			{
				self.key(left, true);
			}
		}
		for (modifier, left, right) in MODIFIERS {
			if !mods.contains(modifier) {
				if self.held.keys.contains(&left) {
					self.key(left, false);
				}
				if self.held.keys.contains(&right) {
					self.key(right, false);
				}
			}
		}
	}

	/// Lets go of all held keys and buttons.
	fn release(&mut self) {
		while let Some(&code) = self.held.keys.last() {
			self.key(code, false);
		}
		for button in Button::ALL {
			if self.held.buttons.has(button) {
				self.button(button, false);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{thread::sleep, time::Duration};

	use super::*;
	use crate::{Mirror, proto::TileData, scale::Scaler, synthetic};

	/// Longest a test waits for something that must happen.
	const PATIENCE: Duration = Duration::from_secs(10);

	/// How long a test waits for something that must not happen.
	const QUIET: Duration = Duration::from_millis(300);

	/// A call a source received.
	#[derive(Clone, Debug, PartialEq)]
	enum Call {
		Motion(stencil_math::Vec2),
		Button(Button, bool),
		Wheel(stencil_math::Vec2, bool),
		Key(Code, bool),
		Text(String),
		Clipboard(String),
	}

	type Log = Arc<Mutex<Vec<Call>>>;

	/// The synthetic source, logging each call; it refuses pointer motion to
	/// negative x.
	struct Logged {
		inner: Box<dyn Source>,
		log:   Log,
	}

	impl Source for Logged {
		fn motion(&mut self, x: f32, y: f32) -> Result<(), Failure> {
			if x < 0.0 {
				return Err(Failure::new(FailureKind::InputPermission, "refused"));
			}
			self
				.log
				.lock()
				.push(Call::Motion(stencil_math::Vec2::new(x, y)));
			self.inner.motion(x, y)
		}

		fn button(&mut self, button: Button, down: bool) -> Result<(), Failure> {
			self.log.lock().push(Call::Button(button, down));
			self.inner.button(button, down)
		}

		fn wheel(&mut self, dx: f32, dy: f32, lines: bool) -> Result<(), Failure> {
			self
				.log
				.lock()
				.push(Call::Wheel(stencil_math::Vec2::new(dx, dy), lines));
			self.inner.wheel(dx, dy, lines)
		}

		fn key(&mut self, code: Code, down: bool) -> Result<(), Failure> {
			self.log.lock().push(Call::Key(code, down));
			self.inner.key(code, down)
		}

		fn text(&mut self, text: &str) -> Result<(), Failure> {
			self.log.lock().push(Call::Text(text.into()));
			self.inner.text(text)
		}

		fn clipboard(&mut self) -> Option<String> {
			self.inner.clipboard()
		}

		fn set_clipboard(&mut self, text: &str) -> Result<(), Failure> {
			self.log.lock().push(Call::Clipboard(text.into()));
			self.inner.set_clipboard(text)
		}
	}

	/// A session over the logged synthetic source.
	struct Harness {
		server: Option<Server>,
		woke:   flume::Receiver<()>,
		log:    Log,
		sink:   Arc<Mutex<Option<Sink>>>,
		mirror: Mirror,
		canvas: Vec<u8>,
	}

	impl Harness {
		fn new() -> Self {
			Self::with_options(ServerOptions::default())
		}

		fn with_options(options: ServerOptions) -> Self {
			source::force_synthetic();
			let (wake, woke) = flume::unbounded();
			let log = Log::default();
			let sink = Arc::new(Mutex::new(None));
			let (log2, sink2) = (log.clone(), sink.clone());
			let server = Server::start_with(
				Wake::Channel(wake),
				Box::new(move |display: &Display, session: Option<&SessionEnv>, sink: Sink| {
					*sink2.lock() = Some(sink.clone());
					let inner = source::open(display, session, sink)?;
					Ok(Box::new(Logged { inner, log: log2.clone() }) as Box<dyn Source>)
				}),
				options,
			)
			.expect("session thread");
			Self { server: Some(server), woke, log, sink, mirror: Mirror::new(), canvas: vec![] }
		}

		fn server(&self) -> &Server {
			self.server.as_ref().expect("server")
		}

		fn send(&self, request: Request) {
			self.server().send(request);
		}

		/// The next event within `wait`.
		fn within(&self, wait: Duration) -> Option<Event> {
			let until = Instant::now() + wait;
			loop {
				if let Some(event) = self.server().try_recv() {
					return Some(event);
				}
				let left = until.checked_duration_since(Instant::now())?;
				let _ = self.woke.recv_timeout(left);
			}
		}

		fn next(&self) -> Event {
			self.within(PATIENCE).expect("an event")
		}

		/// Takes events until `done` identifies the one the test is waiting for.
		fn wait_for(&self, mut done: impl FnMut(&Event) -> bool) -> Event {
			let until = Instant::now() + PATIENCE;
			loop {
				let wait = until
					.checked_duration_since(Instant::now())
					.expect("wait for event");
				let event = self.within(wait).expect("an event");
				if done(&event) {
					return event;
				}
			}
		}

		/// Other events may arrive, but no sound packet may go out.
		fn expect_no_audio(&self) {
			let until = Instant::now() + QUIET;
			while let Some(wait) = until.checked_duration_since(Instant::now()) {
				match self.within(wait) {
					Some(Event::Audio { seq, .. }) => panic!("unexpected audio packet {seq}"),
					Some(_) => {},
					None => break,
				}
			}
		}

		/// Opens `open`: checks the host's answer and returns the frame size.
		fn open(&self, open: Open) -> [u32; 2] {
			self.send(Request::Open(open));
			assert_eq!(self.next(), Event::Host {
				os:       source::os(),
				displays: synthetic::displays(),
				codecs:   Codec::ALL.to_vec(),
				audio:    true,
			});
			self.started()
		}

		/// Expects [`Event::Started`] for the synthetic display.
		fn started(&self) -> [u32; 2] {
			let event = self.next();
			let Event::Started { display, width, height } = &event else {
				panic!("expected a start, got {event:?}");
			};
			assert_eq!(display, &synthetic::displays()[0]);
			let size = [*width, *height];
			self.mirror.apply(event);
			size
		}

		/// Takes events until `done` holds for the mirror's pixels and the
		/// frames and other events so far: frames into the mirror
		/// (acknowledged when `ack`), the rest returned.
		fn settle(
			&mut self,
			ack: bool,
			done: impl Fn(&[u8], &[u64], &[Event]) -> bool,
		) -> (Vec<u64>, Vec<Event>) {
			let until = Instant::now() + PATIENCE;
			let (mut frames, mut others): (Vec<u64>, Vec<Event>) = (vec![], vec![]);
			while !done(self.pixels(), &frames, &others) {
				let event = until
					.checked_duration_since(Instant::now())
					.and_then(|left| self.within(left));
				let Some(event) = event else {
					panic!("never settled: frames {frames:?}, others {others:?}");
				};
				if let Event::Frame { seq, .. } = &event {
					frames.push(*seq);
				}
				if let Some(other) = self.mirror.apply(event) {
					others.push(other);
				} else if ack {
					self.send(Request::Ack(*frames.last().expect("a frame")));
				}
			}
			(frames, others)
		}

		/// The mirror's pixels (RGBA), after draining what changed.
		fn pixels(&mut self) -> &[u8] {
			drain_pixels(&self.mirror, &mut self.canvas);
			&self.canvas
		}

		/// Waits until the log has `n` calls; returns them.
		fn calls(&self, n: usize) -> Vec<Call> {
			let until = Instant::now() + PATIENCE;
			loop {
				let log = self.log.lock().clone();
				if log.len() >= n {
					return log;
				}
				assert!(Instant::now() < until, "only {} of {n} calls: {log:?}", log.len());
				sleep(Duration::from_millis(5));
			}
		}

		/// The log's calls from `from` on, once it has `n` in all.
		fn calls_after(&self, from: usize, n: usize) -> Vec<Call> {
			self.calls(from + n)[from..].to_vec()
		}
	}

	fn drain_pixels(mirror: &Mirror, canvas: &mut Vec<u8>) -> Option<u64> {
		mirror.drain(|[w, h], region| {
			canvas.resize(w as usize * h as usize * 4, 0);
			let r = region.rect;
			for row in 0..r.height as usize {
				let src = &region.pixels[row * region.stride..][..r.width as usize * 4];
				let at = ((r.y as usize + row) * w as usize + r.x as usize) * 4;
				canvas[at..at + src.len()].copy_from_slice(src);
			}
		})
	}

	/// BGRX → opaque RGBA.
	fn rgba(bgrx: &[u8]) -> Vec<u8> {
		bgrx
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[b, g, r, _]| [r, g, b, 0xff])
			.collect()
	}

	/// The scene scaled to `size`, as RGBA.
	fn scaled(scene: &synthetic::Scene, size: [u32; 2]) -> Vec<u8> {
		let src = [synthetic::WIDTH, synthetic::HEIGHT];
		let mut out = vec![0; size[0] as usize * size[1] as usize * 4];
		let [width, height] = size;
		Scaler::new(src, size).scale(
			scene.pixels(),
			&mut out,
			Rect { x: 0, y: 0, width, height },
			&mut vec![],
		);
		rgba(&out)
	}

	/// Keys and buttons held after the calls in `log`.
	fn held(log: &[Call]) -> (Vec<Code>, Vec<Button>) {
		let (mut keys, mut buttons) = (vec![], vec![]);
		for call in log {
			match *call {
				Call::Key(code, down) => {
					keys.retain(|&k| k != code);
					if down {
						keys.push(code);
					}
				},
				Call::Button(button, down) => {
					buttons.retain(|&b| b != button);
					if down {
						buttons.push(button);
					}
				},
				_ => {},
			}
		}
		(keys, buttons)
	}

	/// Each completed job waits until the test drops its permit.
	fn blocked() -> (Harness, flume::Receiver<flume::Sender<()>>) {
		let h = Harness::new();
		let (gate, permits) = flume::unbounded();
		h.server().inbox.send(Msg::Gate(gate)).expect("session");
		h.open(Open::default());
		assert!(matches!(h.next(), Event::Cursor(_)));
		(h, permits)
	}

	#[test]
	fn input_release_and_close_flow_while_encoding_is_blocked() {
		let (h, permits) = blocked();
		let _permit = permits.recv_timeout(PATIENCE).expect("encoding");
		h.send(Request::Pointer {
			x:       10.0,
			y:       20.0,
			buttons: Button::Left.bit(),
			mods:    Mods::NONE,
		});
		let press = Request::Key { code: Code(5), down: true, mods: Mods::NONE };
		h.send(press.clone());
		h.send(Request::Release);
		h.send(press);
		h.send(Request::Close);
		assert_eq!(h.calls(7), [
			Call::Motion(stencil_math::Vec2::new(10.0, 20.0)),
			Call::Button(Button::Left, true),
			Call::Key(Code(5), true),
			Call::Key(Code(5), false),
			Call::Button(Button::Left, false),
			Call::Key(Code(5), true),
			Call::Key(Code(5), false),
		]);
	}

	#[test]
	fn shutdown_releases_before_joining_the_encoder() {
		let (h, permits) = blocked();
		let permit = permits.recv_timeout(PATIENCE).expect("encoding");
		h.send(Request::Key { code: Code(5), down: true, mods: Mods::NONE });
		h.server().inbox.send(Msg::Stop).expect("session");
		assert_eq!(h.calls(2), [Call::Key(Code(5), true), Call::Key(Code(5), false)]);
		drop(permit);
	}

	#[test]
	fn capture_failure_during_encoding_discards_the_result() {
		let (mut h, permits) = blocked();
		let old = permits.recv_timeout(PATIENCE).expect("encoding");
		let failure = Failure::new(FailureKind::DisplayGone, "disconnected");
		h.sink.lock().as_ref().expect("sink").fail(failure.clone());
		assert_eq!(h.next(), Event::Failed(failure));
		drop(old);
		h.open(Open::default());
		drop(permits.recv_timeout(PATIENCE).expect("reopened"));
		h.settle(false, |_, frames, _| frames == [1]);
		assert_eq!(h.pixels(), rgba(synthetic::Scene::new().pixels()));
	}

	fn capture(h: &Harness, pixels: &[u8], x: u32) {
		h.sink.lock().as_ref().expect("sink").frame(&Frame {
			width: synthetic::WIDTH,
			height: synthetic::HEIGHT,
			stride: synthetic::WIDTH as usize * 4,
			pixels,
			dirty: &[Rect { x, y: 0, width: 1, height: 1 }],
		});
	}

	#[test]
	fn capture_coalesces_and_reverted_damage_restores_pixels() {
		let (mut h, permits) = blocked();
		drop(permits.recv_timeout(PATIENCE).expect("initial"));
		h.settle(true, |_, frames, _| frames == [1]);
		let mut pixels = synthetic::Scene::new().pixels().to_vec();
		pixels[0] ^= 255;
		capture(&h, &pixels, 0);
		let second = permits.recv_timeout(PATIENCE).expect("changed");
		for x in [256, 512, 0] {
			pixels[x as usize * 4] ^= 255;
			capture(&h, &pixels, x);
		}
		// The session has serviced the nudges, but has not taken another buffer.
		h.sink.lock().as_ref().expect("sink").cursor_at(1.0, 2.0);
		assert!(matches!(h.next(), Event::CursorAt { .. }));
		assert!(h.sink.lock().as_ref().expect("sink").0.changed());
		assert!(permits.is_empty());
		drop(second);
		drop(permits.recv_timeout(PATIENCE).expect("merged"));
		h.settle(false, |_, frames, _| frames == [2, 3]);
		assert_eq!(h.pixels(), rgba(&pixels));
	}

	#[test]
	fn empty_encode_consumes_no_credit() {
		let (mut h, permits) = blocked();
		drop(permits.recv_timeout(PATIENCE).expect("initial"));
		h.settle(false, |_, frames, _| frames == [1]);
		let mut pixels = synthetic::Scene::new().pixels().to_vec();
		capture(&h, &pixels, 0);
		let empty = permits.recv_timeout(PATIENCE).expect("unchanged");
		pixels[0] ^= 255;
		capture(&h, &pixels, 0);
		drop(empty);
		drop(permits.recv_timeout(PATIENCE).expect("last credit"));
		h.settle(false, |_, frames, _| frames == [2]);
		assert_eq!(h.pixels(), rgba(&pixels));
	}

	#[test]
	fn fit_invalidates_old_encode_and_reuses_static_capture() {
		let (mut h, permits) = blocked();
		let old = permits.recv_timeout(PATIENCE).expect("original");
		h.send(Request::Fit(Some([320, 320])));
		let size = h.started();
		assert_eq!(size, [320, 200]);
		drop(old);
		drop(permits.recv_timeout(PATIENCE).expect("resized"));
		h.settle(false, |_, frames, _| frames == [1]);
		assert_eq!(h.pixels(), scaled(&synthetic::Scene::new(), size));
	}

	#[test]
	fn quality_invalidates_old_encode_but_bitrate_preserves_it() {
		let (h, permits) = blocked();
		let old = permits.recv_timeout(PATIENCE).expect("lossless");
		h.send(Request::Quality(Quality::LOSSY));
		drop(old);
		let jpeg = permits.recv_timeout(PATIENCE).expect("lossy");
		h.send(Request::Quality(Quality { bitrate: NonZeroU32::new(50000), ..Quality::LOSSY }));
		drop(jpeg);
		let Event::Frame { seq: 1, tiles } = h.next() else {
			panic!("first frame")
		};
		assert!(tiles.iter().any(|t| matches!(t.data, TileData::Jpeg(_))));
		assert_eq!(
			tiles
				.iter()
				.map(|t| t.rect.width * t.rect.height)
				.sum::<u32>(),
			synthetic::WIDTH * synthetic::HEIGHT
		);
	}

	#[test]
	fn reopen_discards_previous_display_job() {
		let (mut h, permits) = blocked();
		let old = permits.recv_timeout(PATIENCE).expect("previous display");
		let size = h.open(Open { fit: Some([160, 160]), ..Open::default() });
		assert!(matches!(h.next(), Event::Cursor(_)));
		drop(old);
		drop(permits.recv_timeout(PATIENCE).expect("new display"));
		h.settle(false, |_, frames, _| frames == [1]);
		assert_eq!(h.pixels(), scaled(&synthetic::Scene::new(), size));
	}

	#[test]
	fn open_shares_the_display_exactly() {
		let mut h = Harness::new();
		assert_eq!(h.open(Open::default()), [synthetic::WIDTH, synthetic::HEIGHT]);
		let expected = rgba(synthetic::Scene::new().pixels());
		let (frames, others) = h.settle(true, |pixels, _, _| pixels == &expected[..]);
		assert_eq!(frames.first(), Some(&1));
		assert!(
			others
				.iter()
				.any(|e| matches!(e, Event::Cursor(Some(c)) if c.width > 0)),
			"the arrow's shape: {others:?}"
		);
	}

	fn sample_ack(credit: &mut Credit, seq: u64, bytes: usize, rtt: Duration) {
		credit.record(seq, bytes);
		let now = credit.outstanding.back().unwrap().published + rtt;
		credit.received(seq, seq, now);
	}

	#[test]
	fn delayed_credit_pipelines_small_frames_and_drains_after_a_stall() {
		let mut credit = Credit::new(true, true);
		let rtt = Duration::from_millis(52);
		sample_ack(&mut credit, 1, 2000, rtt);
		credit.received(1, 1, Instant::now());
		credit.record(2, 2000);
		credit.record(3, 2000);
		assert!(!credit.may_encode());
		let published = credit.outstanding[0].published;
		credit.received(2, 3, published + rtt);
		credit.record(4, 2000);
		assert!(credit.may_encode());
		assert!(!credit.can_send(200_000));
		credit.record(5, 2000);
		assert!(credit.may_encode());
		credit.record(6, 2000);
		assert!(!credit.may_encode());
		credit.received(4, 6, published + Duration::from_millis(400));
		assert!(!credit.may_encode());
		assert_eq!(credit.bytes, 2 * MIN_CHARGE);
		credit.received(5, 6, published + Duration::from_millis(401));
		assert!(credit.may_encode());
	}

	#[test]
	fn fast_tile_credit_respects_caps_and_legacy_peers() {
		let tile = 600_000;
		for adaptive in [false, true] {
			let mut credit = Credit::new(true, adaptive);
			for seq in 1..=2 {
				sample_ack(&mut credit, seq, tile, INTERVAL);
			}
			credit.record(3, tile);
			assert_eq!(credit.can_send(tile), adaptive);
			assert!(!credit.can_send(tile + 1));
			credit.update_budget(Some(4000));
			assert!(!credit.may_encode());
			assert_eq!(credit.bytes, tile);
			credit.update_budget(None);
			credit.received(3, 3, credit.outstanding[0].published + INTERVAL * 8);
			credit.record(4, tile);
			assert!(!credit.may_encode());
		}
	}

	#[test]
	fn small_frames_share_the_window_but_a_third_waits() {
		let mut credit = Credit::new(true, false);
		credit.record(1, 1);
		assert_eq!(credit.bytes, 16 * 1024);
		assert!(credit.can_send(20 * 1024));
		credit.record(2, 20 * 1024);
		assert_eq!(credit.bytes, 36 * 1024);
		assert!(!credit.may_encode());
		assert!(!credit.can_send(1));
		credit.acknowledge(1, 2);
		credit.acknowledge(1, 2);
		credit.acknowledge(0, 2);
		assert_eq!(credit.acked, 1);
		assert_eq!(credit.bytes, 20 * 1024);
		assert!(credit.may_encode());
		credit.record(3, 1);
		credit.acknowledge(99, 3);
		assert_eq!(credit.acked, 3);
		assert!(credit.outstanding.is_empty());
		assert_eq!(credit.bytes, 0);
	}

	#[test]
	fn byte_limit_blocks_second_frame_and_oversized_frames_fly_alone() {
		let mut credit = Credit::new(true, false);
		credit.record(1, 350 * 1024);
		assert!(credit.may_encode());
		assert!(credit.can_send(162 * 1024));
		assert!(!credit.can_send(162 * 1024 + 1));
		credit.acknowledge(1, 1);
		let huge = 3 * 1024 * 1024;
		assert!(credit.can_send(huge));
		credit.record(2, huge);
		assert_eq!(credit.bytes, huge);
		assert!(!credit.may_encode());
		assert!(!credit.can_send(1));
		credit.acknowledge(2, 2);
		assert!(credit.may_encode());
		credit.record(3, 497 * 1024);
		assert!(!credit.may_encode());
		assert!(!credit.can_send(1));

		let mut legacy = Credit::new(false, false);
		legacy.record(1, huge);
		assert!(legacy.can_send(huge));
		legacy.record(2, huge);
		assert!(!legacy.may_encode());
	}

	#[test]
	fn budget_shrink_preserves_outstanding_charges() {
		let mut credit = Credit::new(true, false);
		credit.record(1, 200_000);
		credit.update_budget(Some(5000));
		assert!(!credit.may_encode());
		assert_eq!(credit.bytes, 200_000);
		credit.acknowledge(1, 1);
		assert_eq!(credit.bytes, 0);
		credit.record(2, 64 * 1024);
		assert!(credit.can_send(64 * 1024));
		assert!(!credit.can_send(64 * 1024 + 1));
		credit.update_budget(Some(u32::MAX));
		assert!(credit.can_send(1984 * 1024));
		assert!(!credit.can_send(1984 * 1024 + 1));
	}

	#[test]
	#[cfg(target_os = "macos")]
	fn capped_motion_keeps_credit_and_flushes_an_unconfirmed_candidate() {
		let mut stream = Stream::new();
		stream.start(704, 384, None);
		stream.src.resize(704 * 384 * 4, 255);
		stream.took();
		let mirror = Mirror::new();
		let mut display = synthetic::displays().remove(0);
		display.width = 704;
		display.height = 384;
		mirror.apply(Event::Started { display, width: 704, height: 384 });
		mirror.apply(Event::Frame { seq: 1, tiles: stream.frame(Quality::LOSSY, 1) });

		// The codec upgrade and first motion capture arrive together.
		let quality =
			Quality { codec: Codec::H264, bitrate: NonZeroU32::new(3904), ..Quality::LOSSY };
		stream.refresh();
		for (i, pixel) in stream.src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
			pixel[1] = if i % 704 < 640 { i as u8 } else { 0 };
		}
		stream.damage.mark_all();
		let tiles = stream.frame(quality, 2);
		assert!(!tiles.is_empty() && tiles.iter().all(|t| t.rect.x >= 640));
		let mut credit = Credit::new(true, false);
		credit.update_budget(Some(3904));
		credit.record(2, bytes(&tiles));
		assert!(credit.may_encode());
		assert_eq!(pace(bytes(&tiles), quality, 0), INTERVAL);
		mirror.apply(Event::Frame { seq: 2, tiles });

		// No further capture. The timer must restore even unchanged cells.
		assert!(stream.idle_refresh().unwrap() <= Instant::now() + Duration::from_millis(50));
		mirror.apply(Event::Frame { seq: 3, tiles: stream.frame(quality, 3) });
		let mut canvas = Vec::new();
		assert_eq!(drain_pixels(&mirror, &mut canvas), Some(3));
		assert!(canvas == rgba(&stream.src));
		assert!(stream.idle_refresh().is_none());
	}

	#[test]
	#[cfg(target_os = "macos")]
	fn video_idle_restores_last_capture_without_more_damage() {
		let mut h = Harness::with_options(ServerOptions {
			video:       true,
			byte_credit: true,
			adaptive:    false,
		});
		h.mirror = Mirror::with_surfaces();
		h.send(Request::Open(Open::default()));
		assert!(matches!(h.next(), Event::Host { codecs, .. } if codecs.contains(&Codec::H264)));
		h.started();
		h.settle(true, |_, frames, _| !frames.is_empty());
		h.send(Request::Quality(Quality { codec: Codec::H264, ..Quality::LOSSY }));
		h.settle(true, |_, frames, _| !frames.is_empty());
		let mut pixels = vec![255; 640 * 384 * 4];
		for phase in 0..5 {
			for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
				p[1] = (i + phase) as u8;
			}
			h.sink.lock().as_ref().unwrap().frame(&Frame {
				width:  640,
				height: 384,
				stride: 640 * 4,
				pixels: &pixels,
				dirty:  &[],
			});
			if phase == 0 {
				let start = h.wait_for(|event| matches!(event, Event::Started { .. }));
				h.mirror.apply(start);
				assert_eq!(h.mirror.size(), Some([640, 384]));
			}
			let frame = h.wait_for(|event| matches!(event, Event::Frame { .. }));
			let Event::Frame { seq, tiles } = &frame else {
				unreachable!()
			};
			let video = tiles
				.iter()
				.any(|t| matches!(t.data, TileData::H264 { .. }));
			let seq = *seq;
			if phase == 3 && !video {
				assert!(
					tiles
						.iter()
						.all(|t| matches!(t.data, TileData::Solid(_) | TileData::Lz4(_)))
				);
				return;
			}
			if phase == 4 {
				assert!(tiles.iter().any(
					|t| matches!(t.data, TileData::H264 { key:false, generation, .. } if generation + 1 == seq)
				));
			}
			if video && phase == 3 {
				let mut corrupt = frame;
				let Event::Frame { tiles, .. } = &mut corrupt else {
					unreachable!()
				};
				for tile in tiles {
					if let TileData::H264 { data, .. } = &mut tile.data {
						data.truncate(1);
					}
				}
				h.mirror.apply(corrupt);
				let repair = h.mirror.take_repair().unwrap();
				assert_eq!(repair, Request::Keyframe(seq));
				h.send(repair);
				let idr = h.wait_for(|event| matches!(event, Event::Frame { .. }));
				assert!(
					matches!(&idr, Event::Frame { seq: next, tiles } if *next == seq+1 && tiles.iter().any(|t| matches!(t.data, TileData::H264 { key:true, generation,.. } if generation == *next)))
				);
				h.mirror.apply(idr);
				assert_eq!(h.mirror.take_repair(), None);
				assert_eq!(h.mirror.drain_layers(|_, _| {}), Some(seq + 1));
				h.send(Request::Ack(seq + 1));
				continue;
			}
			h.mirror.apply(frame);
			assert_ne!(h.mirror.drained(), Some(seq));
			if phase == 2 && video && h.mirror.take_recovery().is_some() {
				tracing::info!("Hardware video decoder unavailable");
				return;
			}
			assert_eq!(h.mirror.take_repair(), None);
			let shown = h.mirror.drain_layers(|_, layer| {
				if let crate::Layer::Video(Some(surface)) = layer {
					assert!(video);
					assert_eq!(surface.rect().width, 640);
				}
			});
			assert_eq!(shown, Some(seq));
			h.send(Request::Ack(shown.unwrap()));
		}
		let refresh = h.wait_for(|event| matches!(event, Event::Frame { .. }));
		h.mirror.apply(refresh);
		assert_eq!(h.pixels(), rgba(&pixels));
	}

	#[test]
	fn keyframe_releases_only_failed_credit_and_ignores_stale_requests() {
		let (mut session, ..) = Session::new(Wake::Noop, Box::new(source::open), ServerOptions {
			video:       true,
			adaptive:    false,
			byte_credit: true,
		});
		session.quality.codec = Codec::H264;
		session.seq = 6;
		session.video_generation = Some((5, Rect { x: 0, y: 0, width: 640, height: 384 }));
		session.credit.record(5, 100);
		session.credit.record(6, 100);
		session.request(Request::Keyframe(7));
		assert_eq!(session.credit.acked, 0);
		session.request(Request::Keyframe(4));
		assert_eq!(session.generation.config, 0);
		session.request(Request::Keyframe(5));
		assert_eq!(session.credit.outstanding.len(), 1);
		assert_eq!(session.quality.codec, Codec::H264);
		assert_eq!(session.generation.config, 1);
		session.request(Request::Keyframe(6));
		assert_eq!(session.credit.bytes, 0);
		assert_eq!(session.generation.config, 1);
	}

	#[test]
	fn video_needs_opt_in_and_recovery_releases_credit() {
		let (mut session, ..) =
			Session::new(Wake::Noop, Box::new(source::open), ServerOptions::default());
		let wanted = Quality { codec: Codec::H264, ..Quality::LOSSY };
		session.request(Request::Quality(wanted));
		assert_eq!(session.quality, Quality::LOSSY);
		session.video = true;
		session.request(Request::Quality(wanted));
		session.seq = 3;
		session.video_generation = Some((3, Rect { x: 0, y: 0, width: 640, height: 384 }));
		session.credit.record(3, 512);
		session.request(Request::Recover(3));
		assert_eq!(session.credit.acked, 3);
		assert_eq!(session.quality.codec, Codec::Lossless);
		session.request(Request::Quality(wanted));
		assert_eq!(session.quality, Quality::LOSSY);
	}

	#[test]
	fn audio_changes_video_budget() {
		let quality = Quality { bitrate: NonZeroU32::new(20_000), ..Quality::LOSSLESS };
		let mut credit = Credit::new(true, false);
		credit.record(1, 200_000);
		credit.update_budget(video_kbps(quality, 128));
		assert!(credit.can_send(48_400));
		assert!(!credit.can_send(48_401));
		credit.update_budget(video_kbps(quality, 0));
		assert!(credit.can_send(50_000));
		assert!(!credit.can_send(50_001));
	}

	fn budgeted_session() -> (Session, flume::Receiver<Event>, flume::Receiver<EncodeJob>) {
		source::force_synthetic();
		let (mut session, events, jobs) =
			Session::new(Wake::Noop, Box::new(source::open), ServerOptions {
				adaptive:    false,
				byte_credit: true,
				video:       false,
			});
		session.request(Request::Open(Open::default()));
		(session, events, jobs)
	}

	#[cfg(target_os = "macos")]
	fn delayed_video(
		session: &mut Session,
		jobs: &flume::Receiver<EncodeJob>,
	) -> flume::Sender<Option<Tile>> {
		session.last_frame = None;
		session.service();
		let Msg::Encoded(mut frame) = jobs.try_recv().unwrap().encode() else {
			panic!("expected tile work")
		};
		frame.tiles.clear();
		frame.bytes = 0;
		let (send, output) = flume::bounded(1);
		frame.stream.pending =
			Some(crate::video::Pending { output, deadline: Instant::now() + PATIENCE });
		session.handle(Msg::Encoded(frame));
		send
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn pending_video_services_input_and_freezes_capture_until_publication() {
		let (mut session, events, jobs) = budgeted_session();
		let shared = session.live.as_ref().unwrap().shared.clone();
		let mut pixels = synthetic::Scene::new().pixels().to_vec();
		let capture = |pixels: &[u8]| {
			shared.frame(&Frame {
				width: synthetic::WIDTH,
				height: synthetic::HEIGHT,
				stride: synthetic::WIDTH as usize * 4,
				pixels,
				dirty: &[],
			});
		};
		capture(&pixels);
		for seq in 1..=2 {
			let send = delayed_video(&mut session, &jobs);
			pixels[0] ^= 255;
			capture(&pixels);
			session
				.inbox
				.send(Msg::Request(Request::Pointer {
					x:       seq as f32,
					y:       2.0,
					buttons: Buttons(0),
					mods:    Mods::NONE,
				}))
				.unwrap();
			loop {
				let msg = session.next_message().expect("input before completion");
				let pointer = matches!(msg, Msg::Request(Request::Pointer { .. }));
				session.handle(msg);
				if pointer {
					break;
				}
			}
			session.live.as_mut().unwrap().at_sent_since = None;
			session.service();
			assert!(
				events
					.try_iter()
					.any(|e| matches!(e, Event::CursorAt { .. }))
			);
			assert!(jobs.is_empty() && shared.changed());
			assert_eq!(session.seq, seq - 1);
			send
				.send(Some(Tile {
					rect: Rect { x: 0, y: 0, width: 640, height: 384 },
					data: TileData::H264 {
						generation: 1,
						key:        seq == 1,
						data:       vec![1; 32000],
					},
				}))
				.unwrap();
			while matches!(session.encoder, EncodeState::Video(_)) {
				let msg = session.next_message().expect("video completion");
				session.handle(msg);
				session.service();
			}
			assert!(matches!(events.try_recv(), Ok(Event::Frame { seq: n, .. }) if n == seq));
			assert_eq!(session.credit.outstanding.len(), seq as usize);
			assert_eq!(session.credit.bytes, (TILE_OVERHEAD + 16 + 32000) * seq as usize);
		}
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn pending_video_is_discarded_on_invalidation() {
		for request in [
			Request::Fit(None),
			Request::Quality(Quality::LOSSY),
			Request::Recover(1),
			Request::Keyframe(1),
			Request::Open(Open::default()),
			Request::Close,
		] {
			let (mut session, events, jobs) = budgeted_session();
			session.quality.codec = Codec::H264;
			session.video = true;
			session.seq = 1;
			session.video_generation =
				Some((1, Rect { x: 0, y: 0, width: 640, height: 384 }));
			let late = delayed_video(&mut session, &jobs);
			session.request(request);
			assert!(late.is_disconnected());
			assert_eq!(session.seq, 1);
			assert_eq!(session.credit.bytes, 0);
			assert!(!events.try_iter().any(|e| matches!(e, Event::Frame { .. })));
		}
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn early_idr_waits_for_credit_and_fit_discards_it() {
		let (mut session, events, jobs) = budgeted_session();
		session.seq = 1;
		session.credit.record(1, 480 * 1024);
		session.service();
		let Msg::Encoded(mut frame) = jobs.try_recv().unwrap().encode() else {
			panic!("expected tile work")
		};
		frame.tiles.clear();
		frame.bytes = 0;
		let (send, output) = flume::bounded(1);
		send
			.send(Some(Tile {
				rect: Rect { x: 0, y: 0, width: 640, height: 384 },
				data: TileData::H264 {
					generation: 2,
					key:        true,
					data:       vec![1; 64 * 1024],
				},
			}))
			.unwrap();
		frame.stream.pending =
			Some(crate::video::Pending { output, deadline: Instant::now() + PATIENCE });
		session.handle(Msg::Encoded(frame));
		while matches!(session.encoder, EncodeState::Video(_)) {
			let msg = session.next_message().unwrap();
			session.handle(msg);
		}
		session.service();
		assert!(matches!(session.encoder, EncodeState::Ready(_)));
		session.request(Request::Fit(Some([320, 200])));
		session.request(Request::Ack(1));
		session.service();
		assert_eq!(session.credit.bytes, 0);
		assert!(
			!events
				.try_iter()
				.any(|event| matches!(event, Event::Frame { .. }))
		);
		let replacement = jobs.try_recv().unwrap();
		assert_eq!(replacement.seq, 2);
		assert!(replacement.restart);
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn video_timeout_releases_the_baseline_and_ignores_late_output() {
		let (mut session, _, jobs) = budgeted_session();
		let late = delayed_video(&mut session, &jobs);
		let EncodeState::Video(frame) = &mut session.encoder else {
			panic!("pending video")
		};
		frame.stream.pending.as_mut().unwrap().deadline = Instant::now();
		let msg = session.next_message().unwrap();
		session.handle(msg);
		assert!(late.is_disconnected());
		session.service();
		assert!(jobs.try_recv().unwrap().stream.ready());
		assert_eq!(session.credit.bytes, 0);
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn video_failure_retries_full_without_credit() {
		let (mut session, events, jobs) = budgeted_session();
		session.quality.codec = Codec::H264;
		let failed = delayed_video(&mut session, &jobs);
		failed.send(None).unwrap();
		while matches!(session.encoder, EncodeState::Video(_)) {
			let msg = session.next_message().unwrap();
			session.handle(msg);
			session.service();
		}
		assert_eq!(session.credit.bytes, 0);
		session.handle(jobs.try_recv().unwrap().encode());
		session.service();
		let tiles = events
			.try_iter()
			.find_map(|event| match event {
				Event::Frame { seq: 1, tiles } => Some(tiles),
				_ => None,
			})
			.unwrap();
		assert!(
			tiles
				.iter()
				.all(|t| matches!(t.data, TileData::Solid(_) | TileData::Lz4(_)))
		);
		assert_eq!(
			tiles
				.iter()
				.map(|t| t.rect.width * t.rect.height)
				.sum::<u32>(),
			synthetic::WIDTH * synthetic::HEIGHT
		);
	}

	#[test]
	fn fit_preserves_credit_while_reopen_and_close_clear_it() {
		let (mut session, _events, _jobs) = budgeted_session();
		session.seq = 1;
		session.credit.record(1, 600_000);
		session.request(Request::Fit(Some([640, 400])));
		assert_eq!(session.credit.bytes, 600_000);
		assert!(!session.credit.may_encode());
		session.request(Request::Open(Open::default()));
		assert_eq!(session.seq, 1);
		assert_eq!(session.credit.acked, 1);
		assert!(session.credit.outstanding.is_empty());
		assert_eq!(session.credit.bytes, 0);
		session.seq += 1;
		session.credit.record(2, 200_000);
		session.request(Request::Close);
		assert_eq!(session.credit.bytes, 0);
		assert!(session.credit.outstanding.is_empty());
	}

	#[test]
	fn ready_waits_for_ack_then_the_latest_capture_follows() {
		let (mut session, events, jobs) = budgeted_session();
		let mirror = Mirror::new();
		let mut canvas = Vec::new();
		let mut show = |seq, expected: &[u8]| {
			for event in events.try_iter() {
				mirror.apply(event);
			}
			assert_eq!(drain_pixels(&mirror, &mut canvas), Some(seq));
			assert!(canvas == rgba(expected), "wrong pixels for frame {seq}");
		};
		let encode = |session: &mut Session| {
			session.service();
			session.handle(jobs.try_recv().expect("encode job").encode());
			session.service();
		};
		let shared = session.live.as_ref().expect("open display").shared.clone();
		let capture = |pixels: &[u8]| {
			shared.frame(&Frame {
				width: synthetic::WIDTH,
				height: synthetic::HEIGHT,
				stride: synthetic::WIDTH as usize * 4,
				pixels,
				dirty: &[],
			});
		};
		let mut scene = synthetic::Scene::new();
		// A blank first frame leaves enough credit to start encoding B.
		let blank = vec![0; scene.pixels().len()];
		capture(&blank);
		encode(&mut session);
		show(1, &blank);
		let charged = session.credit.bytes;
		session.request(Request::Quality(Quality {
			bitrate: NonZeroU32::new(1_000),
			..Quality::LOSSLESS
		}));
		assert_eq!(session.gap, pace(session.last_bytes, session.quality, 0));
		let sent = Instant::now().checked_sub(session.gap);
		session.last_frame = sent;
		capture(scene.pixels());
		encode(&mut session);
		let EncodeState::Ready(frame) = &session.encoder else {
			panic!("B must wait")
		};
		let pending = frame.bytes;
		assert!(session.frame_deadline().is_none());
		// C and D change different parts of the screen.
		session.request(Request::Text("C".into()));
		session.service();
		session.request(Request::Wheel {
			x:     1.0,
			y:     2.0,
			dx:    0.0,
			dy:    3.0,
			lines: true,
			mods:  Mods::NONE,
		});
		session.service();
		assert!(shared.changed());
		assert!(jobs.is_empty());
		assert_eq!(session.seq, 1);
		assert_eq!(session.last_frame, sent);
		assert_eq!(session.credit.bytes, charged);
		session.request(Request::Ack(1));
		session.service();
		show(2, scene.pixels());
		assert_eq!(session.credit.bytes, pending);
		session.request(Request::Ack(2));
		session.last_frame = Instant::now().checked_sub(session.gap);
		encode(&mut session);
		scene.text("C");
		scene.wheel(0.0, 3.0, true);
		show(3, scene.pixels());
		session.request(Request::Ack(3));
		assert_eq!(session.credit.bytes, 0);
	}

	#[test]
	fn credit_holds_frames_back_until_acknowledged() {
		let mut h = Harness::new();
		h.open(Open::default());
		// The first frame, not acknowledged.
		let first = h.next();
		let first = match first {
			Event::Frame { seq, .. } => {
				h.mirror.apply(first);
				seq
			},
			other => {
				h.mirror.apply(other);
				let next = h.next();
				let Event::Frame { seq, .. } = next else {
					panic!("expected a frame, got {next:?}")
				};
				h.mirror.apply(next);
				seq
			},
		};
		assert_eq!(first, 1);
		// Changes, a frame each, until the window is full.
		let mut expected = synthetic::Scene::new();
		let mut in_flight = vec![first];
		while (in_flight.len() as u64) < proto::WINDOW {
			h.send(Request::Text("x".into()));
			expected.text("x");
			let (frames, _) = h.settle(false, |_, frames, _| !frames.is_empty());
			in_flight.extend(frames);
		}
		// One more change waits for an Ack.
		h.send(Request::Text("x".into()));
		expected.text("x");
		let early = h.within(QUIET);
		assert!(!matches!(early, Some(Event::Frame { .. })), "a frame beyond the window: {early:?}");
		h.send(Request::Ack(*in_flight.last().expect("a frame")));
		let newest = rgba(expected.pixels());
		let (after, _) = h.settle(true, |pixels, _, _| pixels == &newest[..]);
		assert!(!after.is_empty(), "frames resume after an Ack");
	}

	#[test]
	fn sound_flows_without_frame_credit_and_can_stop_and_resume() {
		let h = Harness::new();
		let bitrate = NonZeroU32::new(96);
		h.open(Open { audio: bitrate, ..Open::default() });

		let mut decoder =
			etude::Decoder::new(proto::AUDIO_RATE, etude::Channels::Stereo).expect("Opus decoder");
		let mut pcm = [0.0; proto::AUDIO_FRAME * proto::AUDIO_CHANNELS as usize];
		let (mut frames, mut seq, mut packets, mut peak) = (0, 0, 0, 0.0_f32);
		h.wait_for(|event| {
			match event {
				Event::Frame { .. } => {
					frames += 1;
					assert!(frames <= proto::WINDOW, "frame went out without credit");
					h.send(Request::Text("x".into()));
				},
				Event::Audio { seq: next, data } => {
					assert_eq!(*next, seq + 1);
					seq = *next;
					let n = decoder
						.decode_float(data, &mut pcm, false)
						.expect("Opus packet");
					assert_eq!(n, proto::AUDIO_FRAME);
					for sample in &pcm {
						peak = peak.max(sample.abs());
					}
					if frames == proto::WINDOW {
						packets += 1;
					}
				},
				Event::AudioStatus(Some(failure)) => panic!("sound failed: {failure}"),
				_ => {},
			}
			packets == 3
		});
		assert!(peak > 0.01, "the synthetic tone decoded as silence");

		h.send(Request::Audio(None));
		// Its response follows the stop. Drain any audio already in flight.
		h.send(Request::Fit(None));
		h.wait_for(|event| {
			if let Event::Audio { seq: next, .. } = event {
				seq = *next;
			}
			matches!(event, Event::Started { .. })
		});
		h.expect_no_audio();

		h.send(Request::Audio(bitrate));
		let next = h.wait_for(|event| matches!(event, Event::Audio { .. }));
		assert!(matches!(next, Event::Audio { seq: next, .. } if next == seq + 1), "{next:?}");
	}

	#[test]
	fn sound_does_not_flow_until_requested() {
		let h = Harness::new();
		h.open(Open::default());
		h.expect_no_audio();
	}

	#[test]
	fn frames_fit_the_viewer() {
		let mut h = Harness::new();
		let scene = synthetic::Scene::new();
		assert_eq!(h.open(Open { fit: Some([640, 640]), ..Open::default() }), [640, 400]);
		let expected = scaled(&scene, [640, 400]);
		h.settle(true, |pixels, _, _| pixels == &expected[..]);
		assert_eq!(h.mirror.size(), Some([640, 400]));

		// A non-integer ratio, and a full frame after the start.
		h.send(Request::Fit(Some([300, 300])));
		assert_eq!(h.started(), [300, 188]);
		let next = h.next();
		let Event::Frame { tiles, .. } = &next else {
			panic!("expected a frame, got {next:?}")
		};
		let area: u32 = tiles.iter().map(|t| t.rect.width * t.rect.height).sum();
		assert_eq!(area, 300 * 188, "the frame after a start covers all of it");
		h.mirror.apply(next);
		let expected = scaled(&scene, [300, 188]);
		h.settle(true, |pixels, _, _| pixels == &expected[..]);

		h.send(Request::Fit(None));
		assert_eq!(h.started(), [synthetic::WIDTH, synthetic::HEIGHT]);
		let expected = rgba(scene.pixels());
		h.settle(true, |pixels, _, _| pixels == &expected[..]);
	}

	#[test]
	fn lossy_sessions_send_photographic_tiles_as_jpeg() {
		let mut h = Harness::new();
		h.open(Open { quality: Quality::LOSSY, ..Open::default() });
		// The first frame after a start carries every tile.
		let mut jpeg = vec![];
		loop {
			let event = h.next();
			let framed = if let Event::Frame { seq, tiles } = &event {
				jpeg.extend(
					tiles
						.iter()
						.filter(|t| matches!(t.data, TileData::Jpeg(_)))
						.map(|t| t.rect),
				);
				h.send(Request::Ack(*seq));
				true
			} else {
				false
			};
			h.mirror.apply(event);
			if framed {
				break;
			}
		}
		assert!(!jpeg.is_empty(), "the gradient goes as JPEG");
		let expected = rgba(synthetic::Scene::new().pixels());
		let width = synthetic::WIDTH as usize;
		let pixels = h.pixels().to_vec();
		// Lossless tiles are exact; JPEG ones close on average (sharp edges
		// inside them blur).
		let (mut lossy_px, mut lossy_error) = (0u64, 0u64);
		let pairs = pixels
			.as_chunks::<4>()
			.0
			.iter()
			.zip(expected.as_chunks::<4>().0);
		for (i, (got, want)) in pairs.enumerate() {
			let (x, y) = ((i % width) as u32, (i / width) as u32);
			let lossy = jpeg
				.iter()
				.any(|r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y));
			let error: u64 = got
				.iter()
				.zip(want)
				.map(|(a, b)| u64::from(a.abs_diff(*b)))
				.sum();
			if lossy {
				lossy_px += 1;
				lossy_error += error;
			} else {
				assert_eq!(error, 0, "({x}, {y}): {got:?} for {want:?}");
			}
		}
		assert!(lossy_error <= lossy_px * 3 * 3, "{lossy_error} off over {lossy_px} px");
	}

	#[test]
	fn a_quality_change_reencodes_the_whole_frame_without_starting_over() {
		let mut h = Harness::new();
		h.open(Open::default());
		let expected = rgba(synthetic::Scene::new().pixels());
		h.settle(true, |pixels, _, _| pixels == &expected[..]);
		h.send(Request::Quality(Quality::LOSSY));
		// No start: the whole frame again, its photographic tiles as JPEG.
		let next = loop {
			match h.next() {
				frame @ Event::Frame { .. } => break frame,
				started @ Event::Started { .. } => panic!("started over: {started:?}"),
				_ => {},
			}
		};
		let Event::Frame { seq, tiles } = &next else {
			unreachable!("a frame")
		};
		let area: u32 = tiles.iter().map(|t| t.rect.width * t.rect.height).sum();
		assert_eq!(area, synthetic::WIDTH * synthetic::HEIGHT, "every tile again");
		assert!(tiles.iter().any(|t| matches!(t.data, TileData::Jpeg(_))));
		h.send(Request::Ack(*seq));
		// A cap alone changes when frames go, not what they show.
		h.send(Request::Quality(Quality {
			bitrate: std::num::NonZeroU32::new(50_000),
			..Quality::LOSSY
		}));
		let quiet = h.within(QUIET);
		assert!(!matches!(quiet, Some(Event::Frame { .. })), "nothing changed: {quiet:?}");
	}

	#[test]
	fn a_bitrate_cap_spaces_frames_by_their_size() {
		let capped = |kbps| Quality { bitrate: std::num::NonZeroU32::new(kbps), ..Quality::LOSSY };
		assert_eq!(pace(10_000_000, Quality::LOSSY, 128), INTERVAL, "no cap: the frame interval");
		// 250 kB at 1 Mbit/s takes two seconds.
		assert_eq!(pace(250_000, capped(1_000), 0), Duration::from_secs(2));
		// A small frame still waits the frame interval.
		assert_eq!(pace(100, capped(1_000), 0), INTERVAL);
		assert_eq!(pace(0, capped(1), 0), INTERVAL);
		// Sound leaves 800 kbps in the first case, the minimum in the second.
		assert_eq!(pace(100_000, capped(896), 96), Duration::from_secs(1));
		assert_eq!(pace(16_000, capped(128), 256), Duration::from_secs(1));
	}

	#[test]
	fn a_new_capture_size_restarts_the_frame() {
		let mut h = Harness::new();
		let size = h.open(Open { fit: Some([320, 320]), ..Open::default() });
		let shown = scaled(&synthetic::Scene::new(), size);
		h.settle(true, |pixels, _, _| pixels == &shown[..]);
		let pixels: Vec<u8> = (0..640 * 480)
			.flat_map(|i: u32| [(i % 251) as u8, 9, 99, 0])
			.collect();
		let sink = h.sink.lock().clone().expect("a sink");
		sink.frame(&Frame {
			width:  640,
			height: 480,
			stride: 640 * 4,
			pixels: &pixels,
			dirty:  &[],
		});
		let event = h.next();
		let Event::Started { display, width, height } = &event else {
			panic!("expected a start, got {event:?}");
		};
		assert_eq!((display.width, display.height), (640, 480));
		assert_eq!([*width, *height], [320, 240]);
		h.mirror.apply(event);
		let mut expected = vec![0; 320 * 240 * 4];
		Scaler::new([640, 480], [320, 240]).scale(
			&pixels,
			&mut expected,
			Rect { x: 0, y: 0, width: 320, height: 240 },
			&mut vec![],
		);
		let expected = rgba(&expected);
		h.settle(true, |pixels, _, _| pixels == &expected[..]);
	}

	#[test]
	fn modifiers_follow_the_viewer() {
		let h = Harness::new();
		h.open(Open::default());
		let a = Code(0x04);
		h.send(Request::Key { code: a, down: true, mods: Mods::SHIFT | Mods::CONTROL });
		assert_eq!(h.calls(3), [
			Call::Key(Code::LEFT_SHIFT, true),
			Call::Key(Code::LEFT_CONTROL, true),
			Call::Key(a, true),
		]);
		h.send(Request::Key { code: a, down: false, mods: Mods::SHIFT });
		assert_eq!(h.calls_after(3, 2), [Call::Key(Code::LEFT_CONTROL, false), Call::Key(a, false)]);
		// A modifier's own key is not pressed twice.
		h.send(Request::Key { code: Code::RIGHT_ALT, down: true, mods: Mods::SHIFT | Mods::ALT });
		h.send(Request::Key { code: Code::RIGHT_ALT, down: false, mods: Mods::SHIFT });
		assert_eq!(h.calls_after(5, 2), [
			Call::Key(Code::RIGHT_ALT, true),
			Call::Key(Code::RIGHT_ALT, false)
		]);
		// A right modifier satisfies the viewer's modifier.
		h.send(Request::Key { code: Code::RIGHT_SHIFT, down: true, mods: Mods::SHIFT });
		h.send(Request::Key { code: Code::LEFT_SHIFT, down: false, mods: Mods::SHIFT });
		h.send(Request::Pointer {
			x:       1.0,
			y:       2.0,
			buttons: Buttons(0),
			mods:    Mods::SHIFT | Mods::META,
		});
		assert_eq!(h.calls_after(7, 4), [
			Call::Key(Code::RIGHT_SHIFT, true),
			Call::Key(Code::LEFT_SHIFT, false),
			Call::Key(Code::LEFT_META, true),
			Call::Motion(stencil_math::Vec2::new(1.0, 2.0)),
		]);
		h.send(Request::Wheel {
			x:     1.0,
			y:     2.0,
			dx:    0.0,
			dy:    3.0,
			lines: true,
			mods:  Mods::NONE,
		});
		assert_eq!(h.calls_after(11, 3), [
			Call::Key(Code::RIGHT_SHIFT, false),
			Call::Key(Code::LEFT_META, false),
			Call::Wheel(stencil_math::Vec2::new(0.0, 3.0), true),
		]);
		// Swapping Alt for Meta must press Meta before releasing Alt.
		let q = Code(0x14);
		h.send(Request::Key { code: Code::RIGHT_ALT, down: true, mods: Mods::ALT });
		h.send(Request::Key { code: q, down: true, mods: Mods::META });
		h.send(Request::Key { code: q, down: false, mods: Mods::NONE });
		assert_eq!(h.calls_after(14, 6), [
			Call::Key(Code::RIGHT_ALT, true),
			Call::Key(Code::LEFT_META, true),
			Call::Key(Code::RIGHT_ALT, false),
			Call::Key(q, true),
			Call::Key(Code::LEFT_META, false),
			Call::Key(q, false),
		]);
		assert_eq!(held(&h.calls(20)), (vec![], vec![]));
	}

	#[test]
	fn release_close_and_drop_let_go() {
		let mut h = Harness::new();
		h.open(Open::default());
		let press = |h: &Harness, key: u16, buttons: Buttons| {
			let n = h.log.lock().len();
			h.send(Request::Pointer { x: 100.0, y: 100.0, buttons, mods: Mods::META });
			h.send(Request::Key { code: Code(key), down: true, mods: Mods::META });
			let log = h.calls(n + 1);
			let until = Instant::now() + PATIENCE;
			while !h.log.lock().contains(&Call::Key(Code(key), true)) {
				assert!(Instant::now() < until, "the key never went down: {log:?}");
				sleep(Duration::from_millis(5));
			}
			let (keys, held_buttons) = held(&h.log.lock());
			assert_eq!(keys, [Code::LEFT_META, Code(key)]);
			assert_eq!(held_buttons.len(), buttons.0.count_ones() as usize);
		};
		let released = |h: &Harness| {
			let until = Instant::now() + PATIENCE;
			loop {
				let log = h.log.lock().clone();
				if held(&log) == (vec![], vec![]) {
					return log;
				}
				assert!(Instant::now() < until, "still held: {:?}", held(&log));
				sleep(Duration::from_millis(5));
			}
		};

		press(&h, 0x05, Buttons(Button::Left.bit().0 | Button::Right.bit().0));
		let n = h.log.lock().len();
		h.send(Request::Release);
		// Keys last pressed first, then buttons.
		assert_eq!(released(&h)[n..], [
			Call::Key(Code(0x05), false),
			Call::Key(Code::LEFT_META, false),
			Call::Button(Button::Left, false),
			Call::Button(Button::Right, false),
		]);

		press(&h, 0x06, Buttons(Button::Back.bit().0));
		h.send(Request::Close);
		released(&h);
		// Closed: input goes nowhere.
		let n = h.log.lock().len();
		h.send(Request::Key { code: Code(0x07), down: true, mods: Mods::NONE });
		sleep(QUIET);
		assert_eq!(h.log.lock().len(), n);

		// The closed session's frames and cursor, sent before it closed.
		while h.server().try_recv().is_some() {}
		h.open(Open::default());
		press(&h, 0x08, Buttons(Button::Middle.bit().0));
		drop(h.server.take());
		assert_eq!(held(&h.log.lock()), (vec![], vec![]), "dropping the server releases all");
	}

	#[test]
	fn pointer_positions_and_clipboard_come_back() {
		let h = Harness::new();
		h.open(Open::default());
		for i in 0..50 {
			h.send(Request::Pointer {
				x:       i as f32,
				y:       7.0,
				buttons: Buttons(0),
				mods:    Mods::NONE,
			});
		}
		h.send(Request::Clipboard("copied".into()));
		let until = Instant::now() + PATIENCE;
		let (mut at, mut clipboard) = (vec![], None);
		while clipboard.is_none() || at.last() != Some(&stencil_math::Vec2::new(49.0, 7.0)) {
			assert!(Instant::now() < until, "positions {at:?}, clipboard {clipboard:?}");
			match h.within(PATIENCE) {
				Some(Event::CursorAt { x, y }) => at.push(stencil_math::Vec2::new(x, y)),
				Some(Event::Clipboard(text)) => clipboard = Some(text),
				Some(Event::Frame { seq, .. }) => h.send(Request::Ack(seq)),
				_ => {},
			}
		}
		assert_eq!(clipboard.as_deref(), Some("copied"));
		assert!(h.log.lock().contains(&Call::Clipboard("copied".into())));
	}

	#[test]
	fn refused_input_is_reported_once() {
		let h = Harness::new();
		h.open(Open::default());
		let pointer = |x: f32| Request::Pointer { x, y: 1.0, buttons: Buttons(0), mods: Mods::NONE };
		h.send(pointer(-1.0));
		h.send(pointer(-2.0));
		h.send(pointer(3.0));
		// Both reports, then a quiet spell for a repeat.
		let mut reports = vec![];
		let until = Instant::now() + PATIENCE;
		while reports.len() < 2 {
			assert!(Instant::now() < until, "reports {reports:?}");
			if let Some(Event::Input(report)) = h.within(PATIENCE) {
				reports.push(report.map(|f| f.kind));
			}
		}
		while let Some(event) = h.within(QUIET) {
			if let Event::Input(report) = event {
				reports.push(report.map(|f| f.kind));
			}
		}
		assert_eq!(reports, [Some(FailureKind::InputPermission), None]);
	}

	#[test]
	fn capture_failures_and_display_changes_reach_the_viewer() {
		let mut h = Harness::new();
		h.open(Open::default());
		let shown = rgba(synthetic::Scene::new().pixels());
		h.settle(true, |pixels, _, _| pixels == &shown[..]);
		let sink = h.sink.lock().clone().expect("a sink");
		sink.displays_changed();
		assert_eq!(h.next(), Event::Host {
			os:       source::os(),
			displays: synthetic::displays(),
			codecs:   Codec::ALL.to_vec(),
			audio:    true,
		});

		h.send(Request::Key { code: Code(0x09), down: true, mods: Mods::NONE });
		h.calls(1);
		let failure = Failure::new(FailureKind::DisplayGone, "unplugged");
		sink.fail(failure.clone());
		let (_, others) = h.settle(true, |_, _, others| !others.is_empty());
		assert_eq!(others, [Event::Failed(failure)]);
		assert_eq!(held(&h.log.lock()), (vec![], vec![]), "a failed source lets go first");
	}
}
