//! Purring while the cursor pets the cat's head.

/// Event-driven purr latch.
///
/// Purring starts instantly on the first on-head sample (no start dwell). It
/// stops when the cursor sits still on the head longer than
/// [`PurrState::START_DELAY`], or once it has been off the head longer than
/// [`PurrState::LEAVE_GRACE`]. A stroke over the cat off the head re-arms the
/// grace anchor, so petting that slips off the head keeps the purr alive until
/// the motion pauses; the cursor moving anywhere else does not.
#[derive(Clone, Debug, Default)]
pub struct PurrState {
	/// Whether the cat purrs.
	purring:           bool,
	/// Whether the previous sample was on the head.
	was_on_head:       bool,
	/// Last on-head movement (or arrival).
	last_on_head_move: Option<f64>,
	/// Start of the off-head grace window.
	off_head_anchor:   Option<f64>,
}

impl PurrState {
	/// Time off the head (without movement) after which the purr stops.
	pub const LEAVE_GRACE: f64 = 0.260;
	/// Idle time on the head after which the purr stops, seconds.
	pub const START_DELAY: f64 = 0.420;

	/// Whether the cat purrs.
	pub const fn purring(&self) -> bool {
		self.purring
	}

	/// Feeds one sample: whether the cursor is over the head, and whether it
	/// moved over the cat since the last sample. Returns whether the cat
	/// purrs.
	pub fn step(&mut self, on_head: bool, stroked: bool, now: f64) -> bool {
		if on_head {
			self.off_head_anchor = None;
			if !self.was_on_head || stroked {
				self.purring = true;
				self.last_on_head_move = Some(now);
			} else if self
				.last_on_head_move
				.is_some_and(|last| now - last > Self::START_DELAY)
			{
				self.purring = false;
			}
		} else {
			self.last_on_head_move = None;
			if self.off_head_anchor.is_none() || stroked {
				self.off_head_anchor = Some(now);
			}
			if self
				.off_head_anchor
				.is_some_and(|anchor| now - anchor > Self::LEAVE_GRACE)
			{
				self.purring = false;
			}
		}
		self.was_on_head = on_head;
		self.purring
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn latches_on_head_and_releases_by_idle_and_leave_grace() {
		let mut purr = PurrState::default();
		// Latches instantly on the first on-head sample.
		assert!(purr.step(true, false, 0.0));
		assert!(purr.purring());

		// Sitting still on the head past the idle timeout stops the purr.
		assert!(purr.step(true, false, PurrState::START_DELAY - 0.01));
		assert!(!purr.step(true, false, PurrState::START_DELAY + 0.01));
		assert!(!purr.purring());

		// Movement on the head re-engages immediately.
		assert!(purr.step(true, true, 1.0));

		// A stationary off-head cursor polled every frame still expires the
		// grace: the anchor is pinned to the first off-head sample.
		let left_at = 1.0;
		assert!(purr.step(false, false, left_at + 0.001));
		let mut now = left_at + 0.001;
		for _ in 0..5 {
			now += 1.0 / 60.0;
			assert!(purr.step(false, false, now));
		}
		assert!(!purr.step(false, false, left_at + PurrState::LEAVE_GRACE + 0.02));
		assert!(!purr.purring());

		// Strokes over the cat off the head re-arm the grace until they pause.
		let mut moving = PurrState::default();
		assert!(moving.step(true, false, 0.0));
		let mut t = 0.0;
		for _ in 0..30 {
			t += 0.1;
			assert!(moving.step(false, true, t));
		}
		assert!(!moving.step(false, false, t + PurrState::LEAVE_GRACE + 0.01));
	}
}
