//! Waking the UI thread from background threads (workers, the AI, clones).

use std::sync::Arc;

use parking_lot::Mutex;

/// What a [`Waker`] calls.
type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Wakes the UI thread from worker threads. Clones share one target, set
/// once the window exists (headless runs set their own).
#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<WakeTarget>>);

/// Where a [`Waker`] routes wakes.
#[derive(Default)]
struct WakeTarget {
	/// The window's wake, once set.
	f:      Option<WakeFn>,
	/// A wake arrived before [`Waker::set`] (a worker that finished during
	/// boot); `set` delivers it.
	missed: bool,
}

impl Waker {
	/// Routes wakes to `f` from now on, calling it at once when a wake
	/// arrived before.
	pub fn set(&self, f: impl Fn() + Send + Sync + 'static) {
		let f: WakeFn = Arc::new(f);
		let missed = {
			let mut target = self.0.lock();
			target.f = Some(Arc::clone(&f));
			std::mem::take(&mut target.missed)
		};
		if missed {
			tracing::debug!("delivering a wake that arrived before the window was wired");
			f();
		}
	}

	/// Wakes the UI thread (remembered until [`Self::set`] before it).
	pub fn wake(&self) {
		let f = {
			let mut target = self.0.lock();
			target.missed |= target.f.is_none();
			target.f.clone()
		};
		if let Some(f) = f {
			f();
		}
	}

	/// A `'static` closure calling [`Self::wake`], for worker threads.
	pub fn callback(&self) -> impl Fn() + Send + Sync + 'static {
		let waker = self.clone();
		move || waker.wake()
	}
}
