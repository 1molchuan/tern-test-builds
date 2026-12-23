//! The repeating stretch every `stretchIntervalMin` minutes (port of the
//! controller's `scheduleStretchTimer`), due on the document clock.
//!
//! The stretch is purely visual, so it needs no wake-up of its own: a frame
//! wakes at the due time while frames run, and a window that was hidden or
//! covered past it stretches once at its next frame or wake.

use super::Pet;

impl Pet {
	/// Runs the stretch when its interval came round and schedules the next
	/// one from now (an interval slept through stretches once, not once per
	/// missed interval).
	pub(super) fn tick_stretch(&mut self) {
		if self.stretch_due.is_some_and(|due| self.now >= due) {
			self.stretch_due = Some(self.now + self.stretch_interval as f64 * 60.0);
			self.run_stretch_sequence();
		}
	}

	/// Restarts the stretch interval from now when the setting changed (and
	/// at launch); 0 minutes turns it off.
	pub(super) fn schedule_stretch(&mut self) {
		let minutes = self.shared.borrow().settings().stretch_interval_min.max(0) as u64;
		self.stretch_interval = minutes;
		self.stretch_due = (minutes > 0).then_some(self.now + minutes as f64 * 60.0);
	}
}
