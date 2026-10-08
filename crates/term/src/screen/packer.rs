//! Packing scrollback pages off the thread that feeds the screen.
//!
//! Sealing a page ([`super::scrollback`]) hands its lines to a few packer
//! threads (at most [`PACKERS`]) shared by every screen, which pack them
//! straight from their cells ([`pack::encode_lines`]) and compress them with
//! LZ4 ([`Codec::Lz4`]); the page holds a [`Packed`] that
//! waits for the bytes only when someone needs them (reading, changing or
//! saving the page). The queue is bounded at [`BACKLOG`] pages a packer: a
//! page sealed while it is full packs in place, on the thread feeding the
//! screen, so output arriving faster than the packers keep up shares their
//! work instead of piling up unpacked lines or sleeping until a packer wakes
//! (a waiting thread yields, which macOS deprioritizes). An idle packer spins
//! briefly before it sleeps ([`Queue`]), so streaming output does not pay
//! for waking one every page. Without threads (wasm32), or without a packer
//! thread, pages pack in place.
//!
//! The packer hands the packed lines' cell buffers back ([`Packed::poll`])
//! blanked, for the screen to take as rows scroll in instead of allocating.
//! Cells are plain data and a blank is all zeros, so blanking is a memory
//! fill; doing it here keeps it off the thread feeding the screen, which
//! measured faster than blanking there even though the screen's first writes
//! to a row then miss its cache.

use std::cell::OnceCell;
#[cfg(not(target_arch = "wasm32"))]
use std::{
	collections::VecDeque,
	sync::{
		Arc, LazyLock,
		atomic::{AtomicUsize, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use crossbeam_channel::Receiver;
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::{Condvar, Mutex};

use super::pack::{self, Codec, Corrupt, Writer};
use crate::cell::{Cell, Line};

/// The packer's answer: the packed bytes and the lines' cell buffers
/// ([`Line::into_buffer`]).
type Done = (Box<[u8]>, Vec<Buffer>);

/// A cell buffer and how many of its cells may not be blank.
pub(super) type Buffer = (Vec<Cell>, usize);

/// Packer threads at most (half the cores, up to this many): one packs and
/// recycles a page more slowly than a screen fills one with plain text.
#[cfg(not(target_arch = "wasm32"))]
const PACKERS: usize = 3;

/// Pages queued a packer thread at most; sealing one more waits.
#[cfg(not(target_arch = "wasm32"))]
const BACKLOG: usize = 4;

/// A page's packed bytes, possibly still being packed.
#[derive(Debug)]
pub(super) struct Packed {
	/// The compressed bytes, once known.
	bytes:   OnceCell<Box<[u8]>>,
	/// How `bytes` are compressed.
	codec:   Codec,
	/// The packer thread's answer while `bytes` is unset.
	pending: Option<Receiver<Done>>,
	/// The cell buffers of lines packed in place, until [`Packed::poll`]
	/// hands them back.
	spares:  Vec<Buffer>,
}

impl Packed {
	/// Bytes compressed with `codec` already (a restored page).
	pub(super) fn new(bytes: Box<[u8]>, codec: Codec) -> Self {
		Self { bytes: OnceCell::from(bytes), codec, pending: None, spares: Vec::new() }
	}

	/// `lines`, packed on the packer thread when there is one.
	pub(super) fn lines(lines: Vec<Line>) -> Self {
		match send(lines) {
			Ok(answer) => Self {
				bytes:   OnceCell::new(),
				codec:   Codec::Lz4,
				pending: Some(answer),
				spares:  Vec::new(),
			},
			Err(lines) => Self::here(lines),
		}
	}

	/// `lines`, packed on this thread; [`Packed::poll`] hands their cell
	/// buffers back.
	pub(super) fn here(lines: Vec<Line>) -> Self {
		let _span = tracing::trace_span!("scrollback_pack", lines = lines.len()).entered();
		let mut w = Writer::default();
		pack::encode_lines(&mut w, &lines);
		let mut packed = Self::new(Codec::Lz4.compress(&w.0), Codec::Lz4);
		packed.spares = lines.into_iter().map(Line::into_buffer).collect();
		packed
	}

	/// The packed lines, uncompressed (waiting for live work).
	///
	/// # Errors
	/// When the bytes do not decompress (a corrupt snapshot page).
	pub(super) fn raw(&self) -> Result<Vec<u8>, Corrupt> {
		self.codec.decompress(self.bytes())
	}

	/// The page as snapshots store it: deflated (waiting for live work).
	///
	/// # Panics
	/// If an unresolved worker disconnects, or a live page fails to
	/// decompress (memory the packer wrote).
	pub(super) fn deflated(&self) -> Box<[u8]> {
		match self.codec {
			Codec::Deflate => self.bytes().into(),
			Codec::Lz4 => Codec::Deflate.compress(&self.raw().expect("live pages decompress")),
		}
	}

	/// The bytes, waiting for live work.
	///
	/// # Panics
	/// If an unresolved worker disconnects instead of publishing history.
	pub(super) fn bytes(&self) -> &[u8] {
		self.bytes.get_or_init(|| {
			self
				.pending
				.as_ref()
				.and_then(|answer| answer.recv().ok())
				.map(|(bytes, _)| bytes)
				.expect("scrollback packer disconnected")
		})
	}

	/// `None` while packing; otherwise takes the recycled buffers (possibly
	/// empty) and caches the bytes. Panics on unresolved worker disconnection.
	pub(super) fn poll(&mut self) -> Option<Vec<Buffer>> {
		if self.bytes.get().is_some() {
			self.pending = None;
			return Some(std::mem::take(&mut self.spares));
		}
		let answer = self
			.pending
			.as_ref()
			.expect("scrollback packer disconnected");
		let (bytes, spares) = match answer.try_recv() {
			Ok(packed) => packed,
			Err(crossbeam_channel::TryRecvError::Empty) => return None,
			Err(crossbeam_channel::TryRecvError::Disconnected) => {
				panic!("scrollback packer disconnected")
			},
		};
		self.pending = None;
		let _ = self.bytes.set(bytes);
		Some(spares)
	}
}

impl Clone for Packed {
	fn clone(&self) -> Self {
		Self::new(self.bytes().into(), self.codec)
	}
}

/// Shared queue and completion boundary, including pages already evicted.
#[cfg(not(target_arch = "wasm32"))]
struct Pool {
	queue:    Arc<Queue<Job>>,
	progress: Arc<Progress>,
}

/// How long a packer that ran out of jobs looks for the next one before it
/// sleeps: about the time a screen takes to fill a page while output streams,
/// so a stream of pages wakes no thread.
#[cfg(not(target_arch = "wasm32"))]
const SPIN: Duration = Duration::from_micros(100);

/// The packers' bounded job queue.
///
/// Waking a sleeping thread costs the screen's thread a system call, which
/// for one page every few microseconds of streaming output came to several
/// percent of its time. So one idle packer at a time spins for [`SPIN`]
/// first, and [`Queue::try_push`] wakes a sleeping one only when more jobs
/// wait than packers spin.
#[cfg(not(target_arch = "wasm32"))]
struct Queue<T> {
	state:    Mutex<QueueState<T>>,
	ready:    Condvar,
	/// Jobs waiting, for the spinning packer to watch without the lock.
	queued:   AtomicUsize,
	/// Jobs waiting at most; pushing one more fails.
	capacity: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct QueueState<T> {
	jobs:     VecDeque<T>,
	/// Packers waiting on `ready`.
	sleeping: usize,
	/// Whether a packer spins.
	spinning: bool,
	/// No more jobs come: waiting packers return.
	#[cfg(test)]
	closed:   bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Queue<T> {
	fn new(capacity: usize) -> Self {
		Self {
			state: Mutex::new(QueueState {
				jobs:                VecDeque::with_capacity(capacity),
				sleeping:            0,
				spinning:            false,
				#[cfg(test)]
				closed:              false,
			}),
			ready: Condvar::new(),
			queued: AtomicUsize::new(0),
			capacity,
		}
	}

	/// Queues `job`, or gives it back when the queue is full.
	fn try_push(&self, job: T) -> Result<(), T> {
		let mut state = self.state.lock();
		if state.jobs.len() >= self.capacity {
			return Err(job);
		}
		state.jobs.push_back(job);
		self.queued.store(state.jobs.len(), Ordering::Relaxed);
		let wake = state.sleeping > 0 && state.jobs.len() > usize::from(state.spinning);
		drop(state);
		if wake {
			self.ready.notify_one();
		}
		Ok(())
	}

	/// The next job, waiting for one (spinning first when no other packer
	/// does); `None` once the queue is closed.
	fn pop(&self) -> Option<T> {
		let mut state = self.state.lock();
		let mut spun = false;
		loop {
			if let Some(job) = state.jobs.pop_front() {
				self.queued.store(state.jobs.len(), Ordering::Relaxed);
				return Some(job);
			}
			#[cfg(test)]
			if state.closed {
				return None;
			}
			if !spun && !state.spinning {
				state.spinning = true;
				drop(state);
				let deadline = Instant::now() + SPIN;
				while self.queued.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
					for _ in 0..32 {
						std::hint::spin_loop();
					}
				}
				state = self.state.lock();
				state.spinning = false;
				spun = true;
				continue;
			}
			state.sleeping += 1;
			self.ready.wait(&mut state);
			state.sleeping -= 1;
			spun = false;
		}
	}

	/// Ends the queue: packers return once it is empty.
	#[cfg(test)]
	fn close(&self) {
		self.state.lock().closed = true;
		self.ready.notify_all();
	}
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Progress {
	outstanding: Mutex<usize>,
	settled:     Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
impl Progress {
	fn begin(self: &Arc<Self>) -> Completion {
		*self.outstanding.lock() += 1;
		Completion(Arc::clone(self))
	}

	#[cfg(any(test, feature = "bench"))]
	fn settle(&self) {
		let mut outstanding = self.outstanding.lock();
		while *outstanding != 0 {
			self.settled.wait(&mut outstanding);
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
struct Completion(Arc<Progress>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Completion {
	fn drop(&mut self) {
		let mut outstanding = self.0.outstanding.lock();
		*outstanding -= 1;
		if *outstanding == 0 {
			self.0.settled.notify_all();
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
struct Job {
	lines:      Vec<Line>,
	answer:     crossbeam_channel::Sender<Done>,
	completion: Completion,
}

#[cfg(not(target_arch = "wasm32"))]
static PACKER: LazyLock<Option<Pool>> = LazyLock::new(|| {
	let packers = thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, PACKERS));
	let queue = Arc::new(Queue::new(BACKLOG * packers));
	let spawn = |_| {
		let queue = Arc::clone(&queue);
		thread::Builder::new()
			.name(String::from("stencil-term packer"))
			.spawn(move || {
				// The packed bytes before compression, reused page to page.
				tracing::debug!("scrollback packer started");
				let mut raw = Writer::default();
				work(&queue, |job: Job| {
					// Declared first so unwinding drops job-owned data before
					// publishing completion too.
					let completion = job.completion;
					let lines = job.lines;
					let _span = tracing::trace_span!("scrollback_pack", lines = lines.len()).entered();
					let answer = job.answer;
					raw.0.clear();
					pack::encode_lines(&mut raw, &lines);
					let bytes = Codec::Lz4.compress(&raw.0);
					let spares = lines.into_iter().map(Line::into_blank_buffer).collect();
					// The page may be gone already; then nobody waits.
					let _ = answer.send((bytes, spares));
					drop(answer);
					drop(completion);
				});
				tracing::debug!("scrollback packer exited");
			})
			.inspect_err(|e| {
				tracing::warn!(error = %e, "cannot start scrollback packer");
			})
			.is_ok()
	};
	// Every packer spawns (no short-circuit); any one is enough.
	let spawned = (0..packers).map(spawn).filter(|&ok| ok).count();
	(spawned > 0).then(|| Pool { queue, progress: Arc::new(Progress::default()) })
});

/// Takes jobs off the shared queue until it closes.
#[cfg(not(target_arch = "wasm32"))]
fn work<T>(queue: &Queue<T>, mut process: impl FnMut(T)) {
	while let Some(job) = queue.pop() {
		process(job);
	}
}

/// Waits for all issued work on the shared pool; benchmarks run in isolation.
#[cfg(any(test, feature = "bench"))]
pub(super) fn settle() {
	#[cfg(not(target_arch = "wasm32"))]
	if let Some(pool) = PACKER.as_ref() {
		pool.progress.settle();
	}
}

/// Queues `lines` for the packer threads (started on first use); gives them
/// back when there is none or the queue is full.
#[cfg(not(target_arch = "wasm32"))]
fn send(lines: Vec<Line>) -> Result<Receiver<Done>, Vec<Line>> {
	let Some(packer) = PACKER.as_ref() else {
		return Err(lines);
	};
	let (answer, receiver) = crossbeam_channel::bounded(1);
	let completion = packer.progress.begin();
	match packer.queue.try_push(Job { lines, answer, completion }) {
		Ok(()) => Ok(receiver),
		Err(Job { lines, answer, completion }) => {
			drop(answer);
			drop(completion);
			Err(lines)
		},
	}
}

/// No threads: the page packs in place.
#[cfg(target_arch = "wasm32")]
const fn send(lines: Vec<Line>) -> Result<Receiver<Done>, Vec<Line>> {
	Err(lines)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
	use super::*;
	use crate::cell::Color;

	#[test]
	fn workers_take_jobs_while_another_job_is_running() {
		let queue = Arc::new(Queue::<Receiver<()>>::new(4));
		let (started, running) = crossbeam_channel::unbounded();
		let workers: Vec<_> = (0..2)
			.map(|_| {
				let queue = Arc::clone(&queue);
				let started = started.clone();
				thread::spawn(move || {
					work(&queue, |release| {
						started.send(()).expect("test waiting");
						release.recv().expect("released");
					});
				})
			})
			.collect();
		let (release_a, job_a) = crossbeam_channel::unbounded();
		let (release_b, job_b) = crossbeam_channel::unbounded();
		// Apart, so the second job finds one packer busy and the other one
		// spinning or asleep, and together.
		assert!(queue.try_push(job_a).is_ok());
		thread::sleep(Duration::from_millis(1));
		assert!(queue.try_push(job_b).is_ok());
		let first = running.recv_timeout(Duration::from_secs(5));
		let second = running.recv_timeout(Duration::from_secs(5));
		let _ = release_a.send(());
		let _ = release_b.send(());
		let (release_c, job_c) = crossbeam_channel::unbounded();
		let (release_d, job_d) = crossbeam_channel::unbounded();
		assert!(queue.try_push(job_c).is_ok());
		assert!(queue.try_push(job_d).is_ok());
		let third = running.recv_timeout(Duration::from_secs(5));
		let fourth = running.recv_timeout(Duration::from_secs(5));
		let _ = release_c.send(());
		let _ = release_d.send(());
		queue.close();
		for worker in workers {
			worker.join().expect("worker");
		}
		assert!(first.is_ok() && second.is_ok(), "both jobs must start before release");
		assert!(third.is_ok() && fourth.is_ok(), "both jobs must start before release");
	}

	#[test]
	fn live_results_distinguish_pending_cached_and_disconnected() {
		let (answer, receiver) = crossbeam_channel::bounded(1);
		let mut packed = Packed {
			bytes:   OnceCell::new(),
			codec:   Codec::Lz4,
			pending: Some(receiver),
			spares:  Vec::new(),
		};
		assert!(packed.poll().is_none());
		let lines = vec![Line::blank(2, Color::Indexed(4))];
		let mut raw = Writer::default();
		pack::encode_lines(&mut raw, &lines);
		let bytes = Codec::Lz4.compress(&raw.0);
		answer
			.send((bytes.clone(), Vec::new()))
			.expect("receiver alive");
		drop(answer);
		assert_eq!(packed.bytes(), &*bytes);
		assert_eq!(packed.poll(), Some(Vec::new()));
		assert_eq!(pack::decode_lines(&packed.raw().expect("valid")).expect("valid"), lines);
		assert_eq!(pack::unpack_lines(&packed.deflated()).expect("valid"), lines);

		for read_bytes in [true, false] {
			let (answer, receiver) = crossbeam_channel::bounded(1);
			let mut packed = Packed {
				bytes:   OnceCell::new(),
				codec:   Codec::Lz4,
				pending: Some(receiver),
				spares:  Vec::new(),
			};
			drop(answer);
			let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
				if read_bytes {
					packed.bytes();
				} else {
					packed.poll();
				}
			}));
			let error = failed.expect_err("a dead worker must not produce blank history");
			let message = error
				.downcast_ref::<String>()
				.map(String::as_str)
				.or_else(|| error.downcast_ref::<&str>().copied())
				.expect("panic message");
			assert!(message.contains("scrollback packer disconnected"), "{message}");
		}
	}

	#[test]
	fn completion_waits_for_discarded_results_and_failed_sends() {
		let progress = Arc::new(Progress::default());
		let queue = Arc::new(Queue::new(1));
		let pool = Pool { queue: Arc::clone(&queue), progress: Arc::clone(&progress) };
		let (answer, result) = crossbeam_channel::bounded(1);
		drop(result);
		assert!(
			pool
				.queue
				.try_push(Job { lines: Vec::new(), answer, completion: progress.begin() })
				.is_ok(),
			"queue open"
		);
		let (started, running) = crossbeam_channel::unbounded();
		let (release, released) = crossbeam_channel::unbounded();
		let worker = thread::spawn(move || {
			let Job { lines, answer, completion } = queue.pop().expect("queued");
			started.send(()).expect("test waiting");
			released.recv().expect("released");
			let _ = answer.send((pack::pack_lines(&lines), Vec::new()));
			drop(lines);
			drop(answer);
			drop(completion);
		});
		running.recv().expect("worker started");
		let (settled, result) = crossbeam_channel::unbounded();
		let waiting = Arc::clone(&progress);
		let waiter = thread::spawn(move || {
			waiting.settle();
			settled.send(()).expect("test waiting");
		});
		let early = result.recv_timeout(Duration::from_millis(50));
		release.send(()).expect("worker waiting");
		worker.join().expect("worker");
		let finished = result.recv_timeout(Duration::from_secs(5));
		waiter.join().expect("waiter");
		assert!(early.is_err(), "settle returned with a job still running");
		assert!(finished.is_ok(), "settle did not observe completion");

		// A full queue gives the job back, and dropping it completes it.
		let fill = |progress: &Arc<Progress>| {
			let (answer, _receiver) = crossbeam_channel::bounded(1);
			pool
				.queue
				.try_push(Job { lines: Vec::new(), answer, completion: progress.begin() })
		};
		assert!(fill(&progress).is_ok());
		let failed = fill(&progress);
		assert!(failed.is_err());
		drop(failed);
		drop(pool.queue.pop());
		progress.settle();
		assert_eq!(*progress.outstanding.lock(), 0);
		settle();
	}
}
