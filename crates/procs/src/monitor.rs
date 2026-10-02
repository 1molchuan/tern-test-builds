//! The background sampler thread.

use std::{
	sync::Arc,
	thread::JoinHandle,
	time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};

use crate::{Sampler, Snapshot, Wake};

/// Background sampler thread: samples at once, then every `interval`, keeps the
/// latest snapshot and calls `wake` after each one. Dropping it stops the
/// thread promptly.
pub struct Monitor {
	shared: Arc<Shared>,
	thread: Option<JoinHandle<()>>,
}

/// State the thread and the handle share.
struct Shared {
	control: Mutex<Control>,
	changed: Condvar,
	latest:  Mutex<Option<Arc<Snapshot>>>,
}

/// What the handle asks of the thread.
struct Control {
	interval: Duration,
	paused:   bool,
	/// Sample now, then resume the interval.
	refresh:  bool,
	stop:     bool,
}

impl Monitor {
	/// Starts the sampler thread.
	pub fn start(interval: Duration, wake: Wake) -> Self {
		let shared = Arc::new(Shared {
			control: Mutex::new(Control { interval, paused: false, refresh: false, stop: false }),
			changed: Condvar::new(),
			latest:  Mutex::new(None),
		});
		let thread = std::thread::Builder::new()
			.name("procs".into())
			.spawn({
				let shared = shared.clone();
				move || run(&shared, &wake)
			})
			.expect("spawn the process sampler thread");
		Self { shared, thread: Some(thread) }
	}

	/// The latest snapshot, `None` before the first one landed.
	pub fn latest(&self) -> Option<Arc<Snapshot>> {
		self.shared.latest.lock().clone()
	}

	/// Samples every `interval` from now on (measured from the previous sample).
	pub fn set_interval(&self, interval: Duration) {
		self.shared.control.lock().interval = interval;
		self.shared.changed.notify_one();
	}

	/// Pauses or resumes sampling; while paused the latest snapshot stays.
	pub fn set_paused(&self, paused: bool) {
		self.shared.control.lock().paused = paused;
		self.shared.changed.notify_one();
	}

	/// Samples now, also while paused.
	pub fn refresh(&self) {
		self.shared.control.lock().refresh = true;
		self.shared.changed.notify_one();
	}
}

impl Drop for Monitor {
	fn drop(&mut self) {
		self.shared.control.lock().stop = true;
		self.shared.changed.notify_one();
		if self
			.thread
			.take()
			.is_some_and(|thread| thread.join().is_ok())
		{
			tracing::debug!("sampler thread done");
		}
	}
}

impl std::fmt::Debug for Monitor {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let c = self.shared.control.lock();
		f.debug_struct("Monitor")
			.field("interval", &c.interval)
			.field("paused", &c.paused)
			.finish()
	}
}

/// The thread: sample, publish, wait for the next turn or a stop.
fn run(shared: &Shared, wake: &Wake) {
	tracing::debug!("sampler thread started");
	let mut sampler = Sampler::new();
	loop {
		if shared.control.lock().stop {
			return;
		}
		let at = Instant::now();
		let snapshot = Arc::new(sampler.sample());
		*shared.latest.lock() = Some(snapshot);
		wake();

		let mut c = shared.control.lock();
		loop {
			if c.stop {
				return;
			}
			if c.refresh {
				c.refresh = false;
				break;
			}
			if c.paused {
				shared.changed.wait(&mut c);
				continue;
			}
			let Some(due) = at.checked_add(c.interval) else {
				shared.changed.wait(&mut c);
				continue;
			};
			if Instant::now() >= due {
				break;
			}
			shared.changed.wait_until(&mut c, due);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::*;

	/// Waits until `monitor`'s latest snapshot has a seq of at least `seq`.
	fn until(monitor: &Monitor, seq: u64) -> Arc<Snapshot> {
		let end = Instant::now() + Duration::from_secs(10);
		loop {
			if let Some(s) = monitor.latest().filter(|s| s.seq >= seq) {
				return s;
			}
			assert!(Instant::now() < end, "no snapshot {seq}");
			std::thread::sleep(Duration::from_millis(5));
		}
	}

	#[test]
	fn samples_repeatedly_and_wakes() {
		let wakes = Arc::new(AtomicUsize::new(0));
		let monitor = Monitor::start(Duration::from_millis(20), {
			let wakes = wakes.clone();
			Arc::new(move || {
				wakes.fetch_add(1, Ordering::SeqCst);
			})
		});
		let first = until(&monitor, 1);
		let later = until(&monitor, 2);
		assert!(later.seq > first.seq);
		assert!(wakes.load(Ordering::SeqCst) >= 2);
	}

	#[test]
	fn paused_holds_until_refresh() {
		let monitor = Monitor::start(Duration::from_millis(10), Arc::new(|| {}));
		until(&monitor, 1);
		monitor.set_paused(true);
		let held = monitor.latest().unwrap().seq;
		std::thread::sleep(Duration::from_millis(100));
		// At most one sample was already under way when the pause landed.
		let paused = monitor.latest().unwrap().seq;
		assert!(paused <= held + 1);
		std::thread::sleep(Duration::from_millis(100));
		assert_eq!(monitor.latest().unwrap().seq, paused);
		monitor.refresh();
		until(&monitor, paused + 1);
	}

	#[test]
	fn drop_is_prompt_with_long_interval() {
		let monitor = Monitor::start(Duration::from_secs(3600), Arc::new(|| {}));
		until(&monitor, 1);
		let begin = Instant::now();
		drop(monitor);
		assert!(begin.elapsed() < Duration::from_millis(500));
	}
}
