//! The scroll reaction: unrolling a strip of toilet paper.

/// Timing and paper geometry of the scroll pose.
#[derive(Clone, Copy, Debug)]
pub struct ScrollReaction;

impl ScrollReaction {
	/// Paper height fully unrolled, pose units.
	pub const PAPER_MAX_HEIGHT: f64 = 32.5;
	/// Paper height at rest, pose units.
	pub const PAPER_MIN_HEIGHT: f64 = 17.0;
	/// Unroll progress resolution: finer than the ~26 frames a 120 Hz unroll
	/// shows, coarse enough that every gesture replays the same cached frames.
	pub const PROGRESS_STEPS: f64 = 32.0;
	/// Pose hold after the last scroll event, seconds.
	pub const RELEASE_DURATION: f64 = 0.520;
	/// Time for the paper to unroll fully.
	pub const UNROLL_DURATION: f64 = 0.220;

	/// Unroll progress 0…1 (quantized to [`Self::PROGRESS_STEPS`]) of a
	/// scroll pose that started at `started_at`; 0 when none did.
	pub fn progress(started_at: Option<f64>, now: f64) -> f64 {
		let Some(started_at) = started_at else {
			return 0.0;
		};
		let raw = ((now - started_at) / Self::UNROLL_DURATION).clamp(0.0, 1.0);
		(raw * Self::PROGRESS_STEPS).round() / Self::PROGRESS_STEPS
	}

	/// Paper height for `progress` (clamped), eased out cubically.
	pub fn paper_height(progress: f64) -> f64 {
		let t = progress.clamp(0.0, 1.0);
		let eased = 1.0 - (1.0 - t).powi(3);
		Self::PAPER_MIN_HEIGHT + (Self::PAPER_MAX_HEIGHT - Self::PAPER_MIN_HEIGHT) * eased
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn progress_and_paper_height() {
		assert_eq!(ScrollReaction::progress(None, 10.0), 0.0);
		assert_eq!(ScrollReaction::progress(Some(10.0), 9.5), 0.0);
		assert!((ScrollReaction::progress(Some(10.0), 10.110) - 0.5).abs() < 1e-6);
		assert_eq!(ScrollReaction::progress(Some(10.0), 10.520), 1.0);

		assert_eq!(ScrollReaction::paper_height(-1.0), 17.0);
		assert!((ScrollReaction::paper_height(0.5) - 30.5625).abs() < 1e-6);
		assert_eq!(ScrollReaction::paper_height(2.0), 32.5);
	}
}
