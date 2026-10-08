//! Raster decode jobs, following kit's weak-job worker-pool convention.
//!
//! At most two native workers decode across every surface view. The queue
//! owns only weak handles, so dropping a view or its last pending image
//! releases queued source bytes immediately. A running decoder cannot be
//! interrupted inside a codec, but drops its pixels instead of publishing
//! after cancellation. wasm runs a job when the deferred UI poll takes it.

use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::{collections::VecDeque, sync::Weak};

#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Condvar;
use parking_lot::Mutex;

/// Premultiplied decoded frames, ready for a UI-thread upload.
type Raster = super::Decoded;

/// Source and result, shared with one worker.
struct State {
	bytes:    Option<Arc<[u8]>>,
	#[expect(clippy::option_option, reason = "outer: finished; inner: decode succeeded")]
	result:   Option<Option<Raster>>,
	canceled: bool,
}

/// The worker's shared state; no UI handles cross threads.
struct Shared(Mutex<State>);

impl Shared {
	/// Decodes without holding the result lock.
	fn run(&self) {
		let bytes = {
			let mut state = self.0.lock();
			if state.canceled {
				return;
			}
			state.bytes.take()
		};
		let Some(bytes) = bytes else { return };
		let _span = tracing::trace_span!("surface_image_decode", bytes = bytes.len()).entered();
		let decoded = super::decode(&bytes);
		self.finish(decoded);
	}

	/// Publishes pixels or a real failure only while the handle is alive.
	fn finish(&self, result: Option<Raster>) {
		let mut state = self.0.lock();
		if !state.canceled {
			state.bytes = None;
			state.result = Some(result);
		}
	}
}

/// A cancel-on-drop decode handle.
pub(super) struct Job(Arc<Shared>);

impl Job {
	/// Queues shared source bytes; never decodes in this call.
	pub(super) fn start(bytes: Arc<[u8]>) -> Self {
		let shared = Arc::new(Shared(Mutex::new(State {
			bytes:    Some(bytes),
			result:   None,
			canceled: false,
		})));
		#[cfg(not(target_arch = "wasm32"))]
		POOL.schedule(Arc::downgrade(&shared));
		Self(shared)
	}

	/// Takes a result: `None` while pending, `Some(None)` on decode failure.
	/// wasm calls this only from the deferred `ui.after(0)` callback.
	#[expect(clippy::option_option, reason = "outer: finished; inner: decode succeeded")]
	pub(super) fn take(&self) -> Option<Option<Raster>> {
		#[cfg(target_arch = "wasm32")]
		self.0.run();
		self.0.0.lock().result.take()
	}
}

impl Drop for Job {
	fn drop(&mut self) {
		let mut state = self.0.0.lock();
		state.canceled = true;
		state.bytes = None;
		state.result = None;
	}
}

/// Maximum native decoders, so large images never consume every core.
#[cfg(not(target_arch = "wasm32"))]
const WORKERS: usize = 2;

/// Waiting jobs and the number of running workers.
#[cfg(not(target_arch = "wasm32"))]
struct Queue {
	jobs:    VecDeque<Weak<Shared>>,
	workers: usize,
	idle:    usize,
}

/// The process-wide, lazily started native pool.
#[cfg(not(target_arch = "wasm32"))]
struct Pool {
	queue: Mutex<Queue>,
	ready: Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
static POOL: Pool = Pool {
	queue: Mutex::new(Queue { jobs: VecDeque::new(), workers: 0, idle: 0 }),
	ready: Condvar::new(),
};

#[cfg(not(target_arch = "wasm32"))]
impl Pool {
	/// Starts workers only as the queue needs them, up to the fixed bound.
	fn schedule(&'static self, job: Weak<Shared>) {
		let mut queue = self.queue.lock();
		queue.jobs.push_back(job);
		self.ready.notify_one();
		if queue.jobs.len() <= queue.idle || queue.workers >= WORKERS {
			return;
		}
		queue.workers += 1;
		drop(queue);
		if let Err(error) = std::thread::Builder::new()
			.name(String::from("stencil-surface-image"))
			.spawn(move || self.work())
		{
			tracing::warn!(%error, "cannot start a surface image decoder");
			self.lost_worker();
		}
	}

	/// Resolves orphaned jobs as failures if the last worker was lost.
	fn lost_worker(&self) {
		let mut queue = self.queue.lock();
		queue.workers -= 1;
		if queue.workers != 0 {
			return;
		}
		let jobs: Vec<_> = queue.jobs.drain(..).collect();
		drop(queue);
		for shared in jobs.iter().filter_map(Weak::upgrade) {
			shared.finish(None);
		}
	}

	/// Takes each live job once; abandoned weak handles need no work.
	fn work(&'static self) {
		let _worker = Worker(self);
		loop {
			let job = {
				let mut queue = self.queue.lock();
				loop {
					if let Some(job) = queue.jobs.pop_front() {
						break job;
					}
					queue.idle += 1;
					self.ready.wait(&mut queue);
					queue.idle -= 1;
				}
			};
			if let Some(shared) = job.upgrade() {
				let _running = Running(&shared);
				shared.run();
			}
		}
	}
}

/// Accounts for a worker that unwinds, as in kit's highlight pool.
#[cfg(not(target_arch = "wasm32"))]
struct Worker(&'static Pool);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Worker {
	fn drop(&mut self) {
		self.0.lost_worker();
	}
}

/// A codec panic must not leave its image loading forever.
#[cfg(not(target_arch = "wasm32"))]
struct Running<'a>(&'a Shared);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Running<'_> {
	fn drop(&mut self) {
		if std::thread::panicking() {
			self.0.finish(None);
		}
	}
}
