//! Planning threads and the courier handing finished frames to the GPU.

use super::*;

/// A contiguous batch of canvases from one dependency level, sharing the
/// read-only state they plan against.
#[cfg(native)]
pub(in crate::canvas) struct Job {
	/// The batch's position in submission order.
	pub(in crate::canvas) slot:   usize,
	/// The canvases in submission order.
	pub(in crate::canvas) tasks:  Vec<Task>,
	/// Shared resources placed by the serial prepass.
	pub(in crate::canvas) sh:     Arc<Shared>,
	/// The views published before the level began.
	pub(in crate::canvas) views:  FragViews,
	/// The device the batch records for.
	pub(in crate::canvas) device: gpu::Device,
	/// Start timestamp for the first batch, if not yet written.
	pub(in crate::canvas) stamp:  Option<Stamp>,
}

/// One canvas in a planning batch and the space for its result.
#[cfg(native)]
pub(in crate::canvas) struct Task {
	/// The fragment canvas's key.
	pub(in crate::canvas) id:        FragmentId,
	/// Taken from the caller's map and reinserted on success.
	pub(in crate::canvas) frag:      FragCanvas,
	/// The recording scheduled this frame.
	pub(in crate::canvas) recording: Arc<Fragment>,
	/// The present pass composites this canvas's references instead.
	pub(in crate::canvas) hoists:    bool,
	/// The recorder and counts; `None` if the canvas panicked.
	pub(in crate::canvas) encoded:   Option<Encoded>,
}

/// The renderer's dedicated planning threads, [`lanes`] of them, which
/// render the canvases a parallel level hands over
/// ([`Fragments::render_parallel`]): started on the first such level,
/// parked on [`Batch::ready`] while no job is queued (never spinning or
/// yielding) and joined on drop.
#[cfg(native)]
pub(in crate::canvas) struct Planners {
	/// The jobs and results shared with the threads.
	pub(in crate::canvas) batch:   Arc<Batch>,
	/// The threads (`None`: not started yet).
	pub(in crate::canvas) threads: Option<Vec<std::thread::JoinHandle<()>>>,
	/// Threads [`offload`] plans a level's handed-over canvases on and
	/// [`Self::start`] starts ([`lanes`]); fixed once they started.
	pub(in crate::canvas) lanes:   usize,
}

#[cfg(native)]
impl Default for Planners {
	/// Not started, sized by [`RenderOptions::default`].
	fn default() -> Self {
		Self {
			batch:   Arc::default(),
			threads: None,
			lanes:   lanes(RenderOptions::default().planner_lanes),
		}
	}
}

#[cfg(native)]
impl Planners {
	/// Sizes the threads by [`RenderOptions::planner_lanes`] `max` while
	/// they have not started; started ones stay as they are.
	pub(in crate::canvas) fn set_max(&mut self, max: usize) {
		if self.threads.is_none() {
			self.lanes = lanes(max);
		}
	}

	/// The queue the threads serve, starting them when they are not yet.
	/// `None` if no planner could start: the caller renders in turn.
	pub(in crate::canvas) fn start(&mut self) -> Option<Arc<Batch>> {
		let Self { batch, threads, lanes } = self;
		let active = threads.get_or_insert_with(|| {
			(0..*lanes)
				.filter_map(|i| {
					let batch = Arc::clone(batch);
					stencil_thread::Builder::new(format!("frag-planner-{i}"), Qos::Interactive)
						.spawn(move || batch.work())
						.inspect_err(|err| tracing::warn!(%err, "cannot start a planner"))
						.ok()
				})
				.collect()
		});
		*lanes = active.len();
		(!active.is_empty()).then(|| Arc::clone(batch))
	}
}

#[cfg(native)]
impl Drop for Planners {
	fn drop(&mut self) {
		let Some(threads) = self.threads.take() else {
			return;
		};
		self.batch.pending.lock().stop = true;
		self.batch.ready.notify_all();
		for thread in threads {
			if thread.join().is_err() {
				tracing::error!("a fragment planning thread panicked");
			}
		}
	}
}

#[cfg(native)]
impl std::fmt::Debug for Planners {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let threads = self.threads.as_ref().map(Vec::len);
		f.debug_struct("Planners")
			.field("threads", &threads)
			.finish_non_exhaustive()
	}
}

/// The level's job queue, shared by the [`Planners`] and the caller, which
/// renders the tail of the level before waiting for those jobs. Between
/// levels it only holds the recycled task storage.
#[cfg(native)]
#[derive(Default)]
pub(in crate::canvas) struct Batch {
	pub(in crate::canvas) pending: Mutex<Pending>,
	/// Signalled once per queued job (to all on stop): wakes a parked
	/// planner.
	pub(in crate::canvas) ready:   Condvar,
	/// Signalled when the last running job reports.
	pub(in crate::canvas) idle:    Condvar,
}

/// What a [`Batch`] has left and what came back; the lock is only held to
/// move a job or result in or out (or while the caller queues a level).
#[cfg(native)]
#[derive(Default)]
pub(in crate::canvas) struct Pending {
	/// Jobs no thread started yet, the next one last.
	pub(in crate::canvas) queued:  Vec<Job>,
	/// Jobs a planner runs.
	pub(in crate::canvas) running: usize,
	/// Results of the jobs planners ran.
	pub(in crate::canvas) done:    Vec<Done>,
	/// Empty task allocations from the jobs collected so far.
	pub(in crate::canvas) spare:   Vec<Vec<Task>>,
	/// The planners return ([`Planners`] dropped).
	pub(in crate::canvas) stop:    bool,
}

#[cfg(native)]
impl Batch {
	/// A planner's loop: runs the jobs no thread started, parked on
	/// [`Self::ready`] while none is queued, until stopped.
	pub(in crate::canvas) fn work(&self) {
		let mut pending = self.pending.lock();
		while !pending.stop {
			let Some(job) = pending.queued.pop() else {
				self.ready.wait(&mut pending);
				continue;
			};
			pending.running += 1;
			let done = MutexGuard::unlocked(&mut pending, || job.run());
			pending.running -= 1;
			pending.done.push(done);
			if pending.running == 0 && pending.queued.is_empty() {
				self.idle.notify_one();
			}
		}
	}

	/// Waits for every queued job to report to [`Pending::done`].
	pub(in crate::canvas) fn wait(&self) -> MutexGuard<'_, Pending> {
		let mut pending = self.pending.lock();
		while pending.running > 0 || !pending.queued.is_empty() {
			self.idle.wait(&mut pending);
		}
		pending
	}
}

/// A completed batch, ready to merge back in submission order.
#[cfg(native)]
pub(in crate::canvas) struct Done {
	/// The job's [`Job::slot`].
	pub(in crate::canvas) slot:  usize,
	/// Canvases with their individual results, in order.
	pub(in crate::canvas) tasks: Vec<Task>,
}

#[cfg(native)]
impl Job {
	/// Renders a batch with read-only access. Each canvas has its own
	/// recorder so a panicking canvas can be dropped on its own. The
	/// shared state and published views are dropped before this returns.
	pub(in crate::canvas) fn run(self) -> Done {
		let Self { slot, mut tasks, sh, views, device, mut stamp } = self;
		let none = FragViews::default();
		let mut access = Access::Read(&sh);
		for Task { id, frag, recording, hoists, encoded } in &mut tasks {
			let views = if *hoists { &none } else { &views };
			let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
				frag.render_alone(&mut access, &device, views, *id, recording, stamp.as_ref())
			}));
			if let Ok(result) = result {
				if result.2 {
					stamp = None;
				}
				*encoded = Some(result);
			}
		}
		Done { slot, tasks }
	}
}

/// Work the courier thread does for the caller ([`Flight`]).
#[cfg(native)]
pub(in crate::canvas) trait Cargo: Send + 'static {
	/// What the work yields.
	type Out: Send + 'static;

	/// Does the work, on whichever thread got to it.
	fn run(self) -> Self::Out;
}

/// A frame's passes to submit ([`Fragments::submit_ahead`]) and, for a frame
/// whose last pass copied into a drawable, that drawable to present with
/// them ([`Fragments::show_ahead`]).
#[cfg(native)]
pub(in crate::canvas) struct Outgoing {
	pub(in crate::canvas) device:   gpu::Device,
	pub(in crate::canvas) rendered: Rendered,
	pub(in crate::canvas) commands: gpu::Commands,
	pub(in crate::canvas) show:     Option<gpu::Drawable>,
}

#[cfg(native)]
impl Cargo for Outgoing {
	type Out = ();

	fn run(self) {
		let Self { device, rendered, commands, show } = self;
		// The system may hold this thread until the GPU finished the frame
		// before (Android's buffer queue does).
		rendered.submit(&device, commands, show);
	}
}

/// A window frame the courier is submitting and presenting
/// ([`Fragments::show_ahead`]), for the surface it presents into: nothing
/// may reconfigure or drop the surface before [`Self::wait`].
#[cfg(native)]
#[derive(Debug)]
pub struct Showing(pub(super) Arc<Flight<Outgoing>>);

#[cfg(native)]
impl Showing {
	/// Returns once the frame was presented (or dropped by a panic),
	/// presenting it here when the courier has not started on it.
	pub(crate) fn wait(&self) {
		self.0.wait();
	}
}

/// A [`Flight`] as the courier thread sees it.
#[cfg(native)]
pub(in crate::canvas) trait Fly: Send + Sync {
	/// Runs the cargo on this thread, unless the caller took it back.
	fn fly(&self);
}

/// One piece of work handed to the [`Courier`], shared with the caller:
/// whoever gets to it first runs it, exactly once, and the caller collects
/// what it yields ([`Self::land`]).
#[cfg(native)]
pub(in crate::canvas) struct Flight<C: Cargo> {
	pub(in crate::canvas) state:  Mutex<FlightState<C>>,
	/// Signalled when the courier is done with it.
	pub(in crate::canvas) landed: Condvar,
}

/// Where a [`Flight`]'s cargo is.
#[cfg(native)]
pub(in crate::canvas) enum FlightState<C: Cargo> {
	/// With no thread yet.
	Queued(C),
	/// The courier runs it.
	Flying,
	/// The courier ran it: what it yielded, `None` when it panicked.
	Landed(Option<C::Out>),
	/// The caller took the cargo or what it yielded.
	Taken,
}

#[cfg(native)]
impl<C: Cargo> Flight<C> {
	pub(in crate::canvas) fn new(cargo: C) -> Arc<Self> {
		Arc::new(Self { state: Mutex::new(FlightState::Queued(cargo)), landed: Condvar::new() })
	}

	/// What the cargo yields, once: runs it here when the courier has not
	/// started it, else waits (parked) for the courier to finish it. `None`
	/// when it panicked on the courier, or was collected before.
	pub(in crate::canvas) fn land(&self) -> Option<C::Out> {
		let mut state = self.state.lock();
		loop {
			match std::mem::replace(&mut *state, FlightState::Taken) {
				FlightState::Queued(cargo) => {
					drop(state);
					return Some(cargo.run());
				},
				FlightState::Flying => {
					*state = FlightState::Flying;
					self.landed.wait(&mut state);
				},
				FlightState::Landed(out) => return out,
				FlightState::Taken => return None,
			}
		}
	}

	/// Returns once the cargo ran, leaving what it yielded for
	/// [`Self::land`]: runs it here when no thread started it, else waits
	/// (parked) for the courier to finish it.
	pub(in crate::canvas) fn wait(&self) {
		self.fly();
		let mut state = self.state.lock();
		while matches!(*state, FlightState::Flying) {
			self.landed.wait(&mut state);
		}
	}
}

#[cfg(native)]
impl<C: Cargo> Fly for Flight<C> {
	fn fly(&self) {
		let cargo = {
			let mut state = self.state.lock();
			match std::mem::replace(&mut *state, FlightState::Flying) {
				FlightState::Queued(cargo) => cargo,
				other => {
					*state = other;
					return;
				},
			}
		};
		let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || cargo.run()));
		*self.state.lock() = FlightState::Landed(out.ok());
		self.landed.notify_all();
	}
}

#[cfg(native)]
impl<C: Cargo> std::fmt::Debug for Flight<C> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Flight").finish_non_exhaustive()
	}
}

/// The renderer's courier thread: submits frames for the caller, one
/// [`Flight`] at a time in the order sent, so a present that waits for the
/// GPU, and what an API that replays a recorder at submission then does,
/// runs beside the caller instead of in its frame. Started on the first flight,
/// parked on [`Desk::ready`] between flights and joined on drop; flights still
/// queued then are dropped.
#[cfg(native)]
#[derive(Default)]
pub(in crate::canvas) struct Courier {
	/// The flights shared with the thread.
	pub(in crate::canvas) desk:   Arc<Desk>,
	/// The thread (`None`: not started, or the OS refused it).
	pub(in crate::canvas) thread: Option<std::thread::JoinHandle<()>>,
	/// A start was tried: a refused thread is not asked for again.
	pub(in crate::canvas) tried:  bool,
}

#[cfg(native)]
impl Courier {
	/// Queues `flight` for the thread, starting it on the first. False,
	/// with nothing queued, when the OS refuses the thread: the caller runs
	/// the cargo itself ([`Flight::land`]).
	pub(in crate::canvas) fn send(&mut self, flight: Arc<dyn Fly>) -> bool {
		if !std::mem::replace(&mut self.tried, true) {
			let desk = Arc::clone(&self.desk);
			self.thread = stencil_thread::Builder::new("gfx-courier", Qos::Interactive)
				.spawn(move || desk.work())
				.inspect_err(|err| tracing::warn!(%err, "cannot start the courier"))
				.ok();
		}
		if self.thread.is_none() {
			return false;
		}
		self.desk.outbox.lock().flights.push_back(flight);
		self.desk.ready.notify_one();
		true
	}
}

#[cfg(native)]
impl Drop for Courier {
	fn drop(&mut self) {
		let Some(thread) = self.thread.take() else {
			return;
		};
		self.desk.outbox.lock().stop = true;
		self.desk.ready.notify_all();
		if thread.join().is_err() {
			tracing::error!("the courier thread panicked");
		}
	}
}

#[cfg(native)]
impl std::fmt::Debug for Courier {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Courier")
			.field("started", &self.thread.is_some())
			.finish_non_exhaustive()
	}
}

/// What the [`Courier`] shares with its thread.
#[cfg(native)]
#[derive(Default)]
pub(in crate::canvas) struct Desk {
	pub(in crate::canvas) outbox: Mutex<Outbox>,
	/// Signalled once per flight sent (and on stop): wakes the thread.
	pub(in crate::canvas) ready:  Condvar,
}

/// The flights sent to the [`Courier`]'s thread; the lock is held only to
/// move one in or out.
#[cfg(native)]
#[derive(Default)]
pub(in crate::canvas) struct Outbox {
	/// Flights the thread has not looked at, the next one first.
	pub(in crate::canvas) flights: VecDeque<Arc<dyn Fly>>,
	/// The thread returns ([`Courier`] dropped).
	pub(in crate::canvas) stop:    bool,
}

#[cfg(native)]
impl Desk {
	/// The thread's loop: flies the flights in the order sent, parked on
	/// [`Self::ready`] while none is queued, until stopped.
	pub(in crate::canvas) fn work(&self) {
		let mut outbox = self.outbox.lock();
		while !outbox.stop {
			let Some(flight) = outbox.flights.pop_front() else {
				self.ready.wait(&mut outbox);
				continue;
			};
			MutexGuard::unlocked(&mut outbox, || flight.fly());
		}
	}
}

// What crosses to the planning threads and the courier must be `Send` (and
// what they share `Sync`), without unsafe impls.
#[cfg(native)]
const _: fn() = || {
	const fn send<T: Send>() {}
	const fn sync<T: Sync>() {}
	send::<Outgoing>();
	sync::<Flight<Outgoing>>();
	sync::<Desk>();
	send::<Job>();
	send::<Done>();
	sync::<Batch>();
	send::<FragCanvas>();
	send::<Canvas>();
	sync::<Shared>();
	sync::<FragViews>();
	sync::<Fragment>();
	send::<Arc<Shared>>();
	send::<Arc<Fragment>>();
	send::<gpu::Commands>();
};
