//! Recycled threads for blocking work.
//!
//! [`run`] hands a job to the process's blocking pool: a name lookup, a sync
//! library's file or socket call, waiting on a child, anything a task or a
//! caller with a deadline must not block on itself. An idle pool thread takes
//! the job, and a new thread starts only while every pool thread is busy, up
//! to twice the cores. Pool threads stay for the life of the process and run
//! each job in that job's [`Qos`], so once the pool has grown, work runs
//! without starting a thread: when the OS refuses a new one (out of memory or
//! thread slots), the job waits for a busy thread instead. Only a pool that
//! has no thread at all fails a job.
//!
//! Work that blocks for the life of something (a reader loop, a watcher) takes
//! a dedicated [`Builder`] thread instead: it would hold a pool thread for
//! good. Short CPU-bound jobs go to [`pool`](crate::pool). Async code awaits
//! pool work through `stencil_io::unblock`.
//!
//! # Example
//!
//! ```ignore
//! let (sender, read) = flume::bounded(1);
//! blocking::run(Qos::User, move || {
//! 	let _ = sender.send(std::fs::read(&path));
//! })?;
//! let bytes = read.recv_timeout(DEADLINE)??;
//! ```

use std::{
	collections::VecDeque,
	io,
	num::NonZero,
	panic::{self, AssertUnwindSafe},
	sync::{Arc, LazyLock},
	thread,
};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::{Builder, Qos, set};

/// Queues `job` to run in `qos` on a thread of the blocking pool.
///
/// A panic ends only its job: the panic hook has reported it, and the thread
/// goes on to the next one.
///
/// # Errors
///
/// The pool has no thread yet and the OS refused to start one.
pub fn run(qos: Qos, job: impl FnOnce() + Send + 'static) -> io::Result<()> {
	static POOL: LazyLock<Arc<Pool>> = LazyLock::new(|| Pool::new(limit(), Box::new(start)));
	POOL.submit(qos, Box::new(job))
}

/// How many threads the pool grows to: twice the cores, and at least four,
/// so that on a small machine a few slow lookups or child waits leave threads
/// for the rest.
fn limit() -> usize {
	thread::available_parallelism()
		.map_or(1, NonZero::get)
		.saturating_mul(2)
		.max(4)
}

/// Starts pool thread `index` in `qos`, serving `pool` from then on.
fn start(pool: Arc<Pool>, index: usize, qos: Qos) -> io::Result<()> {
	Builder::new(format!("stencil-blocking-{index}"), qos)
		.spawn(move || pool.serve(qos))
		.map(drop)
}

/// Work queued for a pool thread.
type Job = Box<dyn FnOnce() + Send>;

/// How a pool starts its `index`th thread in a class: [`start`], or a test's
/// stand-in for an OS that refuses some.
type Start = Box<dyn Fn(Arc<Pool>, usize, Qos) -> io::Result<()> + Send + Sync>;

/// Threads that take queued jobs one after another.
struct Pool {
	state:  Mutex<State>,
	/// Signalled once per queued job.
	queued: Condvar,
	limit:  usize,
	start:  Start,
}

/// What the pool's lock guards.
#[derive(Default)]
struct State {
	jobs:    VecDeque<(Qos, Job)>,
	/// Threads started; none ends.
	threads: usize,
	/// Threads waiting for a job.
	idle:    usize,
}

impl Pool {
	fn new(limit: usize, start: Start) -> Arc<Self> {
		Arc::new(Self { state: Mutex::default(), queued: Condvar::new(), limit, start })
	}

	/// Queues `job`, first starting a thread when each idle one is already
	/// claimed by a queued job and the pool may grow.
	fn submit(self: &Arc<Self>, qos: Qos, job: Job) -> io::Result<()> {
		let mut state = self.state.lock();
		if state.idle <= state.jobs.len() && state.threads < self.limit {
			match (self.start)(Arc::clone(self), state.threads, qos) {
				Ok(()) => state.threads += 1,
				Err(error) if state.threads == 0 => return Err(error),
				Err(error) => tracing::debug!(
					%error,
					threads = state.threads,
					"the OS refused a blocking thread; the job waits for a busy one"
				),
			}
		}
		state.jobs.push_back((qos, job));
		drop(state);
		self.queued.notify_one();
		Ok(())
	}

	/// A pool thread's life, started in `class`: each queued job in its own
	/// class, and a wait whenever none is queued.
	fn serve(&self, mut class: Qos) {
		let mut state = self.state.lock();
		loop {
			let Some((qos, job)) = state.jobs.pop_front() else {
				state.idle += 1;
				self.queued.wait(&mut state);
				state.idle -= 1;
				continue;
			};
			MutexGuard::unlocked(&mut state, || {
				if qos != class {
					set(qos);
					class = qos;
				}
				// The panic hook reported the panic; the thread serves on.
				let _panicked = panic::catch_unwind(AssertUnwindSafe(job));
			});
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{
		io,
		sync::Arc,
		thread,
		time::{Duration, Instant},
	};

	use super::{Pool, start};
	use crate::Qos;

	/// Longer than any job here takes.
	const WAIT: Duration = Duration::from_secs(10);

	/// A pool of at most `limit` threads, whose start of thread `index` the
	/// OS refuses when `refused(index)`.
	fn pool(limit: usize, refused: impl Fn(usize) -> bool + Send + Sync + 'static) -> Arc<Pool> {
		Pool::new(
			limit,
			Box::new(move |pool, index, qos| {
				if refused(index) {
					Err(io::Error::other("refused"))
				} else {
					start(pool, index, qos)
				}
			}),
		)
	}

	fn threads(pool: &Pool) -> usize {
		pool.state.lock().threads
	}

	/// Waits until `idle` threads wait for work.
	fn settle(pool: &Pool, idle: usize) {
		let deadline = Instant::now() + WAIT;
		while pool.state.lock().idle != idle {
			assert!(Instant::now() < deadline, "{idle} threads never went idle");
			thread::sleep(Duration::from_millis(1));
		}
	}

	/// Queues a job that waits for a message on `gate`, then answers `value`.
	fn gated(
		pool: &Arc<Pool>,
		gate: &flume::Receiver<()>,
		done: &flume::Sender<usize>,
		value: usize,
	) {
		let (gate, done) = (gate.clone(), done.clone());
		pool
			.submit(
				Qos::User,
				Box::new(move || {
					gate.recv().unwrap();
					done.send(value).unwrap();
				}),
			)
			.unwrap();
	}

	fn answers(done: &flume::Receiver<usize>, count: usize) -> Vec<usize> {
		let mut answers: Vec<_> = (0..count)
			.map(|_| done.recv_timeout(WAIT).unwrap())
			.collect();
		answers.sort_unstable();
		answers
	}

	#[test]
	fn jobs_one_after_another_reuse_one_thread() {
		let pool = pool(8, |_| false);
		for value in 0..5 {
			let (done, answer) = flume::bounded(1);
			pool
				.submit(Qos::User, Box::new(move || done.send(value).unwrap()))
				.unwrap();
			assert_eq!(answer.recv_timeout(WAIT), Ok(value));
			settle(&pool, 1);
		}
		assert_eq!(threads(&pool), 1);
	}

	#[test]
	fn a_busy_pool_grows_to_its_limit_and_queues_the_rest() {
		let pool = pool(2, |_| false);
		let ((release, gate), (done, finished)) = (flume::unbounded(), flume::unbounded());
		for value in 0..3 {
			gated(&pool, &gate, &done, value);
		}
		assert_eq!(threads(&pool), 2);
		for _ in 0..3 {
			release.send(()).unwrap();
		}
		assert_eq!(answers(&finished, 3), [0, 1, 2]);
	}

	#[test]
	fn a_refused_thread_leaves_the_job_to_a_busy_one() {
		let pool = pool(8, |index| index > 0);
		let ((release, gate), (done, finished)) = (flume::unbounded(), flume::unbounded());
		gated(&pool, &gate, &done, 0);
		gated(&pool, &gate, &done, 1);
		assert_eq!(threads(&pool), 1);
		release.send(()).unwrap();
		release.send(()).unwrap();
		assert_eq!(answers(&finished, 2), [0, 1]);
	}

	#[test]
	fn a_pool_the_os_gives_no_thread_fails_the_job() {
		let pool = pool(8, |_| true);
		assert!(pool.submit(Qos::User, Box::new(|| {})).is_err());
		assert_eq!(threads(&pool), 0);
	}

	#[test]
	fn a_panicking_job_leaves_its_thread_serving() {
		let pool = pool(8, |_| false);
		pool
			.submit(Qos::User, Box::new(|| panic!("a blocking job panicked")))
			.unwrap();
		settle(&pool, 1);
		let (done, answer) = flume::bounded(1);
		pool
			.submit(Qos::Background, Box::new(move || done.send(7).unwrap()))
			.unwrap();
		assert_eq!(answer.recv_timeout(WAIT), Ok(7));
		assert_eq!(threads(&pool), 1);
	}
}
