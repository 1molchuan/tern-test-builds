//! Parsing a terminal's output into its screen: on the thread that owns the
//! terminal or, for a remote terminal, on a pool thread beside it.
//!
//! A [`Terminal`] keeps its screen in a [`Parsed`] behind a mutex that its
//! owner leases ([`Lease`]): the owner's first access locks it and keeps the
//! lock, so `&Screen` borrows nest freely and cost nothing, until the owner
//! ends its turn ([`Terminal::release`]). A terminal parsing on its owner's
//! thread is never let go: nothing else wants it.
//!
//! The owner samples its surface timebase with
//! [`Terminal::set_surface_clock`]. Background parsing advances real-time
//! samples before receiving output, so an age sent after silence is anchored
//! at receipt rather than at the owner's last poll. Foreground parsing and
//! virtual clocks keep the host's explicit time, including headless replay.
//!
//! A remote terminal may parse in the background instead
//! ([`Terminal::parse_in_background`]): output pushed to its [`Inbox`]
//! starts a [`Job`] on the user pool, which parses between the owner's
//! turns. While the owner holds the lease the job parks, and the release
//! resumes it; an owner asking for the screen while the job parses sleeps
//! until the chunk in hand is parsed ([`Job::hand_over`]). Whole turns stand
//! in place of per-draw locks, so the screen keeps its plain references.
//!
//! [`Terminal`]: super::Terminal
//! [`Terminal::release`]: super::Terminal::release
//! [`Terminal::parse_in_background`]: super::Terminal::parse_in_background

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering, fence};
use std::{cell::OnceCell, collections::VecDeque, sync::Arc, time::Duration};

use bytes::Buf as _;
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Condvar;
use parking_lot::{ArcMutexGuard, Mutex, RawMutex};
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::{Qos, Wake};
use web_time::Instant;

use super::{Inbox, Output, SurfaceClock, Tee};
use crate::{Screen, parser::Feed};

/// How long one [`Terminal::pump`](super::Terminal::pump) of a remote
/// terminal parsing on its owner's thread may parse before it leaves the
/// rest for the next ([`Lease::backlogged`]): about half a 60 Hz frame, so a
/// window mirroring a program that floods output still presents every frame
/// instead of parsing the whole flood first.
const PARSE_BUDGET: Duration = Duration::from_millis(8);

/// The bytes a budgeted parse feeds between clock checks.
const PARSE_CHUNK: usize = 64 * 1024;

/// The bytes a background job parses between checks for an owner waiting
/// for the screen: tens of microseconds of text, the longest the owner
/// waits.
#[cfg(not(target_arch = "wasm32"))]
const JOB_CHUNK: usize = 16 * 1024;

/// How long a background job parses before it lets go of the screen to
/// wake the owner with what it parsed: half a 120 Hz frame.
#[cfg(not(target_arch = "wasm32"))]
const JOB_SLICE: Duration = Duration::from_millis(4);

/// What parsing changes: the screen, and a remote terminal's output taken
/// from its inbox and not parsed yet.
pub(super) struct Parsed {
	/// The screen model.
	pub(super) screen: Screen,
	/// The host's latest surface-clock sample and when it was taken. The
	/// background parser advances it before stamping incoming node ages;
	/// an idle owner's last poll is not the time new output arrived.
	#[cfg(not(target_arch = "wasm32"))]
	surface_clock:     Option<(u64, Instant)>,
	/// Output taken from the inbox; consumed chunks are released as they finish.
	backlog:           VecDeque<Output>,
}

impl Parsed {
	/// Whether output taken from the inbox waits to be parsed.
	const fn backlogged(&self) -> bool {
		!self.backlog.is_empty()
	}

	/// Takes the next batch without copying or holding the inbox lock while
	/// parsing.
	fn take(&mut self, inbox: &Inbox) {
		if self.backlog.is_empty() {
			std::mem::swap(&mut self.backlog, &mut inbox.queue.lock());
		}
	}

	/// Parses in order, returning whether the screen changed and any credit
	/// reached after processing the preceding output and assets.
	fn parse(
		&mut self,
		chunk: usize,
		mut stop: impl FnMut() -> bool,
		mut tee: Option<&mut Tee>,
	) -> (bool, u64) {
		let _span = tracing::trace_span!("pty_parse").entered();
		let mut changed = false;
		let mut consumed = 0;
		while let Some(next) = self.backlog.front_mut() {
			match next {
				Output::Bytes(bytes) => {
					let len = chunk.min(bytes.len());
					feed(&mut self.screen, Feed::Borrowed(&bytes[..len]), tee.as_deref_mut());
					changed = true;
					if len < bytes.len() {
						bytes.advance(len);
					} else {
						self.backlog.pop_front();
					}
				},
				_ => match self.backlog.pop_front() {
					Some(Output::Blob(blob)) => {
						self.screen.store_relayed_blob(blob);
						changed = true;
					},
					Some(Output::Image(image)) => {
						self.screen.queue_relayed_image(image);
					},
					Some(Output::Credit(bytes)) => consumed += bytes,
					_ => unreachable!("byte chunks are handled above"),
				},
			}
			if stop() {
				break;
			}
		}
		// A stalled viewer can accumulate many independent frames. Release
		// a burst's large descriptor array along with its final payload.
		if self.backlog.is_empty() && self.backlog.capacity() > 1024 {
			self.backlog = VecDeque::new();
		}
		(changed, consumed)
	}
}

/// Parses a batch and forwards it to the requested mirrors. A local batch
/// can give its allocation to a mirror or a pending upload.
pub(super) fn feed(screen: &mut Screen, mut bytes: Feed<'_>, tee: Option<&mut Tee>) {
	let Some(tee) = tee else {
		screen.feed(&bytes);
		return;
	};
	tee.parsed += bytes.len();
	if let Some(raw) = &mut tee.raw {
		if tee.blobless.is_none() && tee.imageless.is_none() {
			screen.feed(&bytes);
			bytes.forward(raw);
			return;
		}
		raw.extend_from_slice(&bytes);
	}
	screen.feed_tee(bytes, tee.blobless.as_mut(), tee.imageless.as_mut());
}

/// A terminal's [`Parsed`] as its owner holds it (see the
/// [module docs](self)).
pub(super) struct Lease {
	/// The state, shared with the background job.
	state: Arc<Mutex<Parsed>>,
	/// The lock the owner holds, from its first access until its turn ends.
	held:  OnceCell<ArcMutexGuard<RawMutex, Parsed>>,
	/// The job parsing in the background, once there is one.
	#[cfg(not(target_arch = "wasm32"))]
	job:   Option<Arc<Job>>,
}

impl Lease {
	/// The state of a terminal showing `screen`, parsed on its owner's
	/// thread.
	pub(super) fn new(screen: Screen) -> Self {
		let parsed = Parsed {
			screen,
			#[cfg(not(target_arch = "wasm32"))]
			surface_clock: None,
			backlog: VecDeque::new(),
		};
		Self {
			state: Arc::new(Mutex::new(parsed)),
			held: OnceCell::new(),
			#[cfg(not(target_arch = "wasm32"))]
			job: None,
		}
	}

	/// The screen, locked for the rest of the owner's turn.
	pub(super) fn screen(&self) -> &Screen {
		&self.get().screen
	}

	/// [`Lease::screen`], to change.
	pub(super) fn screen_mut(&mut self) -> &mut Screen {
		&mut self.get_mut().screen
	}

	/// Applies the host's clock sample, retaining its original timebase for
	/// output parsed between owner turns.
	pub(super) fn set_surface_clock(&mut self, clock: SurfaceClock) {
		let state = self.get_mut();
		let now = match clock {
			SurfaceClock::Realtime { ms, at } => {
				let elapsed = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
				ms.saturating_add(elapsed)
			},
			SurfaceClock::Fixed(ms) => ms,
		};
		state.screen.set_surface_clock(now);
		#[cfg(not(target_arch = "wasm32"))]
		{
			state.surface_clock = match clock {
				SurfaceClock::Realtime { ms, at } => Some((ms, at)),
				SurfaceClock::Fixed(_) => None,
			};
		}
	}

	/// The state, locked for the rest of the owner's turn.
	fn get(&self) -> &Parsed {
		self.held.get_or_init(|| self.lock())
	}

	/// [`Lease::get`], to change.
	fn get_mut(&mut self) -> &mut Parsed {
		if self.held.get().is_none() {
			let guard = self.lock();
			let _ = self.held.set(guard);
		}
		self.held.get_mut().expect("the lease was just taken")
	}

	/// Locks the state for the owner; a job parsing it lets go after its
	/// chunk.
	fn lock(&self) -> ArcMutexGuard<RawMutex, Parsed> {
		if let Some(guard) = self.state.try_lock_arc() {
			return guard;
		}
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(job) = &self.job {
			return job.hand_over();
		}
		self.state.lock_arc()
	}

	/// Whether the owner has output to take: past the last pump's budget, or
	/// a background job parses, waits for the owner's turn to end, has yet
	/// to start on output pushed, or parsed output the owner has not pumped
	/// (its events wait in the screen).
	pub(super) fn backlogged(&self) -> bool {
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(job) = &self.job {
			// The inbox too: a job going idle looks there after it says so.
			return job.phase.load(Ordering::Acquire) != IDLE
				|| job.fresh.load(Ordering::Acquire)
				|| job.inbox.pending();
		}
		self.get().backlogged()
	}

	/// A remote terminal's pump: what the background job parsed since the
	/// last one, or else `inbox`'s output parsed here within
	/// [`PARSE_BUDGET`], copied to `tee` when given. True when the screen
	/// changed.
	pub(super) fn pump(&mut self, inbox: &Inbox, tee: Option<&mut Tee>) -> bool {
		#[cfg(not(target_arch = "wasm32"))]
		if self.job.is_some() {
			// Locked for the owner's turn first: whatever the job marked
			// fresh is in the screen by now.
			self.get_mut();
			return self
				.job
				.as_ref()
				.is_some_and(|job| job.fresh.swap(false, Ordering::AcqRel));
		}
		let state = self.get_mut();
		state.take(inbox);
		let deadline = Instant::now() + PARSE_BUDGET;
		let (changed, consumed) = state.parse(PARSE_CHUNK, || Instant::now() >= deadline, tee);
		let drained = !state.backlogged() && !inbox.pending();
		inbox.note_consumed(consumed, drained);
		changed
	}

	/// Ends the owner's turn: a job that parked while the owner held the
	/// state parses on. Nothing without a job, whose owner keeps the lock.
	pub(super) fn release(&mut self) {
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(job) = &self.job {
			drop(self.held.take());
			// Pairs with the fence in `Job::park`: either the job sees the
			// state unlocked or this sees the job parked.
			fence(Ordering::SeqCst);
			job.resume();
		}
	}

	/// Hands parsing to a [`Job`] fed by `inbox`, waking the owner with
	/// `wake`, and starts it on what `inbox` holds already. Nothing when a
	/// job parses already.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn parse_in_background(&mut self, inbox: &Inbox, wake: Wake) {
		if self.job.is_some() {
			return;
		}
		let job = Arc::new(Job {
			state: Arc::clone(&self.state),
			inbox: inbox.clone(),
			phase: AtomicU8::new(IDLE),
			waits: AtomicBool::new(false),
			gate: Mutex::new(()),
			freed: Condvar::new(),
			told: AtomicBool::new(false),
			fresh: AtomicBool::new(false),
			wake,
		});
		*inbox.job.lock() = Arc::downgrade(&job);
		self.job = Some(Arc::clone(&job));
		self.release();
		job.kick();
	}
}

/// A [`Job`] neither queued nor parsing: output pushed starts it.
#[cfg(not(target_arch = "wasm32"))]
const IDLE: u8 = 0;
/// A [`Job`] queued on the pool or parsing.
#[cfg(not(target_arch = "wasm32"))]
const RUNNING: u8 = 1;
/// A [`Job`] waiting for the owner's turn to end ([`Lease::release`]).
#[cfg(not(target_arch = "wasm32"))]
const PARKED: u8 = 2;

/// Parses a remote terminal's output on the user pool between its owner's
/// turns (see the [module docs](self)). At most one runs per terminal.
///
/// The owner hears of a busy period (output pushed until all of it is
/// parsed) twice: once it starts, after which the owner pumps every frame
/// while [`Lease::backlogged`] says so, and once it ends. Waking it for
/// every slice parsed would only have it take the state from the job
/// more often than it draws.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Job {
	/// The state the owner leases.
	state: Arc<Mutex<Parsed>>,
	/// Where the output arrives.
	inbox: Inbox,
	/// [`IDLE`], [`RUNNING`] or [`PARKED`].
	phase: AtomicU8,
	/// The owner waits for the state: the job lets go after its chunk.
	waits: AtomicBool,
	/// Held by an owner checking the state before it sleeps on `freed`, and
	/// by the job telling it the state is free, so the telling is not lost.
	gate:  Mutex<()>,
	/// Where an owner waiting for the state sleeps ([`Job::hand_over`]).
	freed: Condvar,
	/// The owner was woken in this busy period.
	told:  AtomicBool,
	/// It parsed output the owner has not pumped yet ([`Lease::pump`]).
	fresh: AtomicBool,
	/// Wakes the owner.
	wake:  Wake,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
	/// Output arrived: starts the job, unless it runs already (it takes the
	/// output before it stops) or waits for the owner's turn to end.
	pub(super) fn kick(self: &Arc<Self>) {
		if self
			.phase
			.compare_exchange(IDLE, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
			.is_ok()
		{
			self.spawn();
		}
	}

	/// The owner's turn ended: a parked job parses on.
	fn resume(self: &Arc<Self>) {
		if self
			.phase
			.compare_exchange(PARKED, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
			.is_ok()
		{
			tracing::trace!("pty job resumed");
			self.spawn();
		}
	}

	/// Queues the job on the user pool.
	fn spawn(self: &Arc<Self>) {
		let job = Arc::clone(self);
		stencil_thread::pool(Qos::User).spawn(move || job.run());
	}

	/// Parses until the inbox is empty or the owner holds the state.
	fn run(&self) {
		loop {
			// An owner waiting for the state gets it before this job again.
			let state = if self.waits.load(Ordering::Acquire) {
				None
			} else {
				self.state.try_lock()
			};
			let Some(mut state) = state else {
				if self.park() {
					return;
				}
				continue;
			};
			state.take(&self.inbox);
			if let Some((clock, at)) = state.surface_clock {
				let elapsed = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
				state
					.screen
					.set_surface_clock(clock.saturating_add(elapsed));
			}
			let deadline = Instant::now() + JOB_SLICE;
			let stop = || self.waits.load(Ordering::Relaxed) || Instant::now() >= deadline;
			let (parsed, consumed) = state.parse(JOB_CHUNK, stop, None);
			if parsed {
				// Set under the lock, so the owner's pump finds the output in
				// the screen.
				self.fresh.store(true, Ordering::Release);
			}
			let more = state.backlogged();
			drop(state);
			// A waiting owner takes the state before this job can again: the
			// job parks at the top of the loop.
			self.let_go();
			let drained = !more && !self.inbox.pending();
			self.inbox.note_consumed(consumed, drained);
			if parsed {
				self.tell();
			}
			if more {
				continue;
			}
			self.phase.store(IDLE, Ordering::SeqCst);
			// Output pushed after the take found the job running: it goes
			// on, unless that push's kick started it again already.
			if !self.inbox.pending()
				|| self
					.phase
					.compare_exchange(IDLE, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
					.is_err()
			{
				// The busy period is over: the owner draws where it ended.
				if self.told.swap(false, Ordering::AcqRel) {
					self.wake.wake();
				}
				return;
			}
		}
	}

	/// Takes the state for the owner once this job lets go of it, after the
	/// chunk in hand.
	///
	/// The owner sleeps on `freed` instead of in the mutex's own wait, which
	/// spins with `sched_yield` first: macOS answers a yield by lowering the
	/// thread's priority for up to a scheduler quantum (10 ms), so with the
	/// cores busy parsing and packing a flood, the window's thread stayed off
	/// the CPU long after the state was free, and every window and tab it
	/// draws stalled with it.
	fn hand_over(&self) -> ArcMutexGuard<RawMutex, Parsed> {
		let mut gate = self.gate.lock();
		self.waits.store(true, Ordering::Relaxed);
		// Pairs with the fence in `Job::let_go`: either this sees the state
		// unlocked or the job sees the owner waiting.
		fence(Ordering::SeqCst);
		let guard = loop {
			if let Some(guard) = self.state.try_lock_arc() {
				break guard;
			}
			self.freed.wait(&mut gate);
		};
		self.waits.store(false, Ordering::Relaxed);
		guard
	}

	/// Wakes an owner waiting for the state ([`Job::hand_over`]), which the
	/// job just let go of.
	fn let_go(&self) {
		// Pairs with the fence in `Job::hand_over`.
		fence(Ordering::SeqCst);
		if self.waits.load(Ordering::Relaxed) {
			let _gate = self.gate.lock();
			self.freed.notify_one();
		}
	}

	/// The owner holds the state or waits for it: leaves the job to the end
	/// of its turn ([`Lease::release`]), waking it; false when the owner let
	/// go meanwhile and the job runs on.
	fn park(&self) -> bool {
		self.phase.store(PARKED, Ordering::SeqCst);
		// Pairs with the fence in `Lease::release`.
		fence(Ordering::SeqCst);
		if self.state.is_locked() || self.waits.load(Ordering::Acquire) {
			tracing::trace!("pty job parked");
			self.tell();
			return true;
		}
		// Released before the job parked; unless the release saw it parked
		// and started it again, it runs on here.
		self
			.phase
			.compare_exchange(PARKED, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
			.is_err()
	}

	/// Wakes the owner, unless it heard of this busy period already.
	fn tell(&self) {
		if !self.told.swap(true, Ordering::AcqRel) {
			self.wake.wake();
		}
	}
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
	use std::{
		fmt::Write as _,
		sync::{
			Arc,
			atomic::{AtomicBool, Ordering},
		},
		time::Duration,
	};

	use bytes::Bytes;
	use stencil_thread::{Builder, Qos, Wake};
	use web_time::Instant;

	use super::{IDLE, Lease};
	use crate::{
		Config, Event, Screen,
		pty::{Inbox, Silent, SurfaceClock, Terminal},
	};

	/// `count` numbered lines, as a program printing them sends them.
	fn numbered(count: usize) -> String {
		let mut text = String::new();
		for n in 0..count {
			let _ = write!(text, "line {n}\r\n");
		}
		text
	}

	/// A flood parsed in the background while its owner keeps taking the
	/// screen and letting it go ends as the flood parsed in one go: however
	/// the job's parks and resumes fall between the owner's turns, no
	/// output is lost or parsed twice, and the owner always hears of it.
	#[test]
	fn background_parse_survives_owner_turns() {
		let flood = numbered(20_000);
		let mut whole = Screen::new(40, 10);
		whole.feed(flood.as_bytes());
		let inbox = Inbox::new();
		let mut term = Terminal::remote(Screen::new(40, 10), Silent, &inbox);
		let (tx, woken) = flume::bounded(1);
		term.parse_in_background(Wake::Channel(tx));
		let pusher = Builder::new("test-pusher", Qos::User)
			.spawn(move || {
				for chunk in flood.as_bytes().chunks(997) {
					inbox.push(chunk);
				}
			})
			.expect("the pusher starts");
		let deadline = Instant::now() + Duration::from_secs(30);
		loop {
			let _ = woken.recv_timeout(Duration::from_millis(2));
			term.pump();
			let done = pusher.is_finished() && !term.backlogged();
			// The owner's turn: it looks at the screen, then lets go.
			assert!(Instant::now() < deadline, "{}", term.screen().scrollback_text());
			term.release();
			if done {
				break;
			}
		}
		assert_eq!(term.screen().scrollback_text(), whole.scrollback_text());
	}

	/// An owner taking the screen back while the job parses, turn after
	/// turn, always gets it once the job's chunk is parsed, and nothing is
	/// lost or parsed twice: an owner left asleep for a let-go that never
	/// comes would freeze the window drawing the terminal.
	#[test]
	fn owner_takes_the_screen_back_mid_parse() {
		let flood = numbered(400_000);
		let mut whole = Screen::new(40, 10);
		whole.feed(flood.as_bytes());
		let inbox = Inbox::new();
		let mut term = Terminal::remote(Screen::new(40, 10), Silent, &inbox);
		term.parse_in_background(Wake::Noop);
		// Queued at once: the job parses chunk after chunk, so the owner's
		// turns land in the middle of one.
		inbox.push(flood.as_bytes());
		let deadline = Instant::now() + Duration::from_secs(30);
		while term.backlogged() {
			assert!(Instant::now() < deadline, "the job never finished");
			term.pump();
			term.release();
			std::thread::sleep(Duration::from_micros(50));
		}
		term.pump();
		assert_eq!(term.screen().scrollback_text(), whole.scrollback_text());
	}

	#[test]
	fn mirror_only_returns_credit_after_parsing_its_preceding_bytes() {
		let inbox = Inbox::new();
		inbox.push_bytes(Bytes::from_static(b"ab"));
		inbox.push_credit(512);
		let mut lease = Lease::new(Screen::new(10, 2));
		let state = lease.get_mut();
		state.take(&inbox);
		assert_eq!(state.parse(1, || true, None), (true, 0));
		assert_eq!(state.parse(1, || true, None), (true, 0));
		assert_eq!(state.parse(1, || true, None), (false, 512));
		assert!(state.screen.runs(0)[0].text.starts_with("ab"));
	}

	#[test]
	fn mirror_releases_consumed_payloads_before_draining_the_queue() {
		struct Payload(Arc<AtomicBool>);

		impl AsRef<[u8]> for Payload {
			fn as_ref(&self) -> &[u8] {
				b"ab"
			}
		}

		impl Drop for Payload {
			fn drop(&mut self) {
				self.0.store(true, Ordering::Relaxed);
			}
		}

		let released = Arc::new(AtomicBool::new(false));
		let inbox = Inbox::new();
		inbox.push_bytes(Bytes::from_owner(Payload(Arc::clone(&released))));
		// Independent owned frames; tiny consecutive frames may coalesce.
		inbox.push_bytes(Bytes::from(vec![b'c'; 1024]));
		let mut lease = Lease::new(Screen::new(10, 2));
		let state = lease.get_mut();
		state.take(&inbox);

		state.parse(1, || true, None);
		assert!(!released.load(Ordering::Relaxed), "the chunk still has an unread byte");
		state.parse(1, || true, None);
		assert!(released.load(Ordering::Relaxed), "the consumed payload must not stay allocated");
		state.parse(1, || true, None);
		assert!(state.screen.runs(0)[0].text.starts_with("abc"));
	}

	#[test]
	fn a_mirror_keeps_its_final_output_before_reporting_exit() {
		let inbox = Inbox::new();
		let mut term = Terminal::remote(Screen::new(8, 1), Silent, &inbox);
		term.status = Some(7);
		for byte in b"abcdef" {
			inbox.push(&[*byte]);
		}
		assert_eq!(term.exit_status(), None, "output still queued");
		let state = term.state.get_mut();
		state.take(&inbox);
		state.parse(2, || true, None);
		assert_eq!(term.exit_status(), None, "output only partially parsed");
		term.pump();
		assert_eq!(term.exit_status(), Some(7));
		assert!(term.screen().runs(0)[0].text.starts_with("abcdef"));
	}

	/// A fresh timer received after silence starts at its sent age, not at
	/// that age plus all the time since the owner's previous poll. The same
	/// clock stamps count-ups, countdowns and nested agent ages.
	#[test]
	fn background_surface_ages_do_not_inherit_idle_time() {
		let screen = Screen::with_config(40, 10, Config { surfaces: true, ..Config::default() });
		let inbox = Inbox::new();
		let mut term = Terminal::remote(screen, Silent, &inbox);
		let started = Instant::now();
		term.set_surface_clock(SurfaceClock::Realtime { ms: 1000, at: started });
		term.parse_in_background(Wake::Noop);
		let job = term
			.state
			.job
			.clone()
			.expect("the terminal parses in the background");
		std::thread::sleep(Duration::from_millis(100));
		let sent = Instant::now();
		inbox.push(
			concat!(
				"\x1b_tsp;o;{\"id\":\"s1\"}\x1b\\",
				"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":1,\"ops\":[",
				"[\"add\",\"main\",\"s1\",null,{\"id\":\"main\",\"k\":\"col\",\"c\":[",
				"{\"id\":\"up\",\"k\":\"elapsed\",\"p\":{\"age\":2500}},",
				"{\"id\":\"down\",\"k\":\"elapsed\",\"p\":{\"age\":-5000}},",
				"{\"id\":\"agent\",\"k\":\"agent\",\"p\":{\"name\":\"worker\",",
				"\"status\":\"running\",\"stats\":{\"age\":1200}}}",
				"]}]]}\x1b\\"
			)
			.as_bytes(),
		);
		let deadline = Instant::now() + Duration::from_secs(30);
		while job.phase.load(Ordering::Acquire) != IDLE || inbox.pending() {
			assert!(Instant::now() < deadline, "the job never finished");
			std::thread::sleep(Duration::from_millis(1));
		}
		// The window's next poll samples its own clock before drawing.
		let at = Instant::now();
		let ms = 1000 + u64::try_from(at.duration_since(started).as_millis()).expect("short test");
		term.set_surface_clock(SurfaceClock::Realtime { ms, at });
		assert!(term.pump());
		let clock = term.screen().surfaces().clock();
		let surface = term.screen().surfaces().live().expect("surface opened");
		let doc = surface.doc();
		let transit = i64::try_from(sent.elapsed().as_millis()).expect("short test") + 1;
		for (id, age) in [("up", 2500), ("down", -5000)] {
			let shown = doc.get(id).expect("timer").age_at(clock).expect("age");
			assert!((age..=age + transit).contains(&shown), "{id}: {shown} after {transit} ms");
		}
		let shown = doc
			.get("agent")
			.expect("agent")
			.nested_age_at("stats", clock)
			.expect("nested age");
		assert!((1200..=1200 + transit).contains(&shown), "{shown} after {transit} ms");
	}

	/// A clock sampled before another pane's slow work retains that original
	/// measurement instant when it finally reaches this terminal. The delay
	/// is simulated by the sample itself, not a sleep or scheduler timing.
	#[test]
	fn delayed_surface_clock_sample_keeps_its_measurement_instant() {
		let inbox = Inbox::new();
		let mut term = Terminal::remote(Screen::new(40, 10), Silent, &inbox);
		let at = Instant::now() - Duration::from_millis(500);
		let sample = SurfaceClock::Realtime { ms: 1000, at };
		term.set_surface_clock(sample);
		let applied = term.screen().surfaces().clock();
		assert!(applied >= 1500, "delayed sample applied as {applied}");
		term.parse_in_background(Wake::Noop);
		let job = term.state.job.clone().expect("background parser");
		inbox.push(b"output after the delayed clock sample");
		let deadline = Instant::now() + Duration::from_secs(30);
		while job.phase.load(Ordering::Acquire) != IDLE || inbox.pending() {
			assert!(Instant::now() < deadline, "the job never finished");
			std::thread::sleep(Duration::from_millis(1));
		}
		assert!(term.pump());
		assert!(term.screen().surfaces().clock() >= applied, "the worker keeps the same origin");
		// Reusing the sample for a later pane cannot reset its age either.
		term.set_surface_clock(sample);
		assert!(term.screen().surfaces().clock() >= applied);
	}

	/// Foreground parsing and a background replay on a virtual clock advance
	/// only when the host says so, not by time spent executing the replay.
	#[test]
	fn explicit_surface_clocks_stay_on_host_time() {
		for background in [false, true] {
			let clock = |ms| {
				if background {
					SurfaceClock::Fixed(ms)
				} else {
					SurfaceClock::Realtime { ms, at: Instant::now() }
				}
			};
			let inbox = Inbox::new();
			let mut term = Terminal::remote(Screen::new(40, 10), Silent, &inbox);
			term.set_surface_clock(clock(1000));
			let first = term.screen().surfaces().clock();
			if background {
				assert_eq!(first, 1000);
				term.parse_in_background(Wake::Noop);
			}
			let job = term.state.job.clone();
			let wait = || {
				if let Some(job) = &job {
					let deadline = Instant::now() + Duration::from_secs(30);
					while job.phase.load(Ordering::Acquire) != IDLE || inbox.pending() {
						assert!(Instant::now() < deadline, "the job never finished");
						std::thread::sleep(Duration::from_millis(1));
					}
				}
			};
			std::thread::sleep(Duration::from_millis(20));
			inbox.push(b"replayed output");
			wait();
			assert!(term.pump());
			assert_eq!(term.screen().surfaces().clock(), first);
			term.set_surface_clock(clock(4000));
			let second = term.screen().surfaces().clock();
			if background {
				assert_eq!(second, 4000);
			}
			term.release();
			inbox.push(b" later");
			wait();
			assert!(term.pump());
			assert_eq!(term.screen().surfaces().clock(), second);
		}
	}

	/// What the job parsed stays owed to the owner after the job goes idle,
	/// until a pump takes it: a host that pumps only on wakes and while the
	/// terminal is backlogged (a window out of sight draws no frames) still
	/// takes the events that output raised, instead of leaving them in the
	/// screen until something else wakes it.
	#[test]
	fn parsed_output_stays_backlogged_until_pumped() {
		let inbox = Inbox::new();
		let mut term = Terminal::remote(Screen::new(40, 10), Silent, &inbox);
		term.parse_in_background(Wake::Noop);
		let job = term
			.state
			.job
			.clone()
			.expect("the terminal parses in the background");
		inbox.push(b"\x07");
		let deadline = Instant::now() + Duration::from_secs(30);
		while job.phase.load(Ordering::Acquire) != IDLE {
			assert!(Instant::now() < deadline, "the job never finished");
			std::thread::sleep(Duration::from_millis(1));
		}
		assert!(term.backlogged(), "the bell waits in the screen");
		assert!(term.pump());
		assert!(matches!(term.events()[..], [Event::Bell]));
		assert!(!term.backlogged());
	}
}
