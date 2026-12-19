//! Serializing a worker's multi-request present with a UI thread's commits.

use std::{fmt, mem};

use parking_lot::{Condvar, Mutex};

/// A single presentation target shared by the window thread and its driver.
///
/// The driver must issue its requests as one transaction, but can stall in
/// the middle of it. The mutex only protects the handoff, **not** the driver
/// call. A UI commit that finds it busy is coalesced and sent by the driver
/// thread on the way out, even if the driver already sent its own commit.
/// Only suspending the target (unmap, teardown) waits out that transaction.
pub struct CommitGate {
	state:    Mutex<State>,
	idle:     Condvar,
	deferred: Box<dyn Fn() + Send + Sync>,
}

#[derive(Debug, Default)]
struct State {
	generation: u64,
	enabled:    bool,
	presenting: bool,
	pending:    bool,
}

impl fmt::Debug for CommitGate {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("CommitGate")
			.field("state", &self.state)
			.finish_non_exhaustive()
	}
}

impl CommitGate {
	/// Starts suspended. `deferred` sends a commit from the worker, including
	/// any flush normally done at the end of the UI loop's turn.
	pub fn new(deferred: impl Fn() + Send + Sync + 'static) -> Self {
		Self { state: Mutex::default(), idle: Condvar::new(), deferred: Box::new(deferred) }
	}

	/// The mapping a newly configured target belongs to, even before it
	/// starts accepting frames.
	pub fn generation(&self) -> u64 {
		self.state.lock().generation
	}

	/// The mapping a frame acquired now belongs to, if ready to draw.
	pub fn acquire(&self) -> Option<u64> {
		let state = self.state.lock();
		state.enabled.then_some(state.generation)
	}

	/// The UI thread has finished setting up this mapping.
	pub fn resume(&self) {
		self.state.lock().enabled = true;
	}

	/// Invalidate queued frames before waiting for one already in the
	/// driver. Until [`Self::resume`] the UI owns the target exclusively.
	pub fn suspend(&self) {
		let mut state = self.state.lock();
		state.enabled = false;
		state.generation = state.generation.wrapping_add(1);
		self.idle.wait_while(&mut state, |s| s.presenting);
	}

	/// A UI commit is still waiting on the driver. A callback that commit
	/// should arm cannot yet be relied on as the UI's only clock.
	pub fn pending(&self) -> bool {
		self.state.lock().pending
	}

	/// The UI queued state that needs a commit, even if no frame was drawn.
	/// Send it now unless the driver must do it on our behalf.
	pub fn commit(&self, send: impl FnOnce()) {
		let mut state = self.state.lock();
		if state.presenting {
			state.pending = true;
		} else {
			send();
		}
	}

	/// Runs a whole driver transaction unless the frame belongs to an old
	/// mapping. The UI must never hold a driver lock while suspending.
	pub fn present<T>(&self, generation: u64, send: impl FnOnce() -> T) -> Option<T> {
		let mut state = self.state.lock();
		self.idle.wait_while(&mut state, |s| s.presenting);
		if !state.enabled || state.generation != generation {
			return None;
		}
		state.presenting = true;
		drop(state);
		let _presenting = Presenting(self);
		Some(send())
	}
}

/// Also releases the target on an early return or unwind from the driver.
struct Presenting<'a>(&'a CommitGate);

impl Drop for Presenting<'_> {
	fn drop(&mut self) {
		let mut state = self.0.state.lock();
		// Test pending and give back ownership under the same lock: a request
		// even during the flush either gets another flush or commits itself.
		while mem::take(&mut state.pending) {
			drop(state);
			(self.0.deferred)();
			state = self.0.state.lock();
		}
		state.presenting = false;
		self.0.idle.notify_all();
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use parking_lot::Mutex;

	use super::CommitGate;

	#[test]
	fn a_skipped_draw_commits_and_a_busy_present_drains_even_late_callbacks() {
		let wire = Arc::new(Mutex::new(Vec::new()));
		let deferred = Arc::clone(&wire);
		let gate = CommitGate::new(move || deferred.lock().push("deferred commit"));
		gate.resume();
		let commit = || gate.commit(|| wire.lock().push("UI commit"));
		wire.lock().push("callback");
		commit(); // No present will follow this request.
		let frame = gate.acquire().unwrap();
		gate
			.present(frame, || {
				wire.lock().push("attach");
				commit(); // Must return while the driver is still in the call.
				assert!(gate.pending(), "tick on a timer while the callback isn't armed");
				wire.lock().push("sync points");
				wire.lock().push("driver commit");
				wire.lock().push("late callback");
				commit();
				assert_eq!(gate.acquire(), Some(frame), "the UI can keep ticking");
			})
			.unwrap();
		assert!(!gate.pending(), "resume callback pacing");
		assert_eq!(*wire.lock(), [
			"callback",
			"UI commit",
			"attach",
			"sync points",
			"driver commit",
			"late callback",
			"deferred commit",
		]);
	}

	#[cfg(native)]
	#[test]
	fn a_callback_requested_during_the_handoff_is_not_stranded() {
		use std::sync::atomic::{AtomicUsize, Ordering};

		use crate::{Builder, Qos};

		let (began, busy) = flume::bounded(0);
		let (resume, paused) = flume::bounded(0);
		let flushes = Arc::new(AtomicUsize::new(0));
		let count = Arc::clone(&flushes);
		let gate = CommitGate::new(move || {
			// Stop just after the first commit, before giving back ownership.
			if count.fetch_add(1, Ordering::Relaxed) == 0 {
				began.send(()).unwrap();
				paused.recv().unwrap();
			}
		});
		gate.resume();
		std::thread::scope(|scope| {
			let worker = Builder::new("commit-handoff", Qos::User)
				.spawn_scoped(scope, || {
					gate
						.present(gate.acquire().unwrap(), || {
							gate.commit(|| panic!("must not split the present"));
						})
						.unwrap();
				})
				.unwrap();
			busy.recv().unwrap();
			let other = CommitGate::new(|| panic!("independent window must be free"));
			let mut sent = false;
			other.commit(|| sent = true);
			assert!(sent);
			gate.commit(|| panic!("handoff still in progress"));
			resume.send(()).unwrap();
			worker.join().unwrap();
		});
		assert_eq!(flushes.load(Ordering::Relaxed), 2, "a commit after each callback request");
	}

	#[test]
	fn a_queued_frame_cannot_remap_a_hidden_or_reopened_window() {
		let gate = CommitGate::new(|| panic!("no deferred requests"));
		gate.resume();
		let queued = gate.acquire().unwrap();
		gate.suspend();
		assert_eq!(gate.acquire(), None);
		assert_eq!(gate.present(queued, || "hidden"), None);
		gate.resume();
		assert_eq!(gate.present(queued, || "stale"), None);
		assert_eq!(gate.present(gate.acquire().unwrap(), || "new"), Some("new"));
	}
}
