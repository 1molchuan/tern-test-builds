//! Thinking-time kneading envelope.

/// Intensity envelope for the thinking-time kneading.
///
/// While an agent works and the user isn't typing, the cat presses its front
/// paws like kneading a blanket. The renderer scales every knead amplitude by
/// the envelope, so the paws ease in and out instead of popping. The shell
/// gates eligibility (thinking, idle pose, no keystroke within
/// [`KneadMotion::TYPING_GRACE`]).
#[derive(Clone, Debug, Default)]
pub struct KneadMotion {
	/// Envelope 0…1.
	intensity:    f64,
	/// Time of the previous step.
	last_step_at: Option<f64>,
}

impl KneadMotion {
	/// Ramp from rest to full intensity, seconds.
	pub const RAMP_IN: f64 = 0.6;
	/// Ramp from full intensity to rest, seconds.
	pub const RAMP_OUT: f64 = 0.45;
	/// Keystroke quiet time before kneading may start, seconds.
	pub const TYPING_GRACE: f64 = 2.5;

	/// Advances toward 1 while `eligible` and back to 0 otherwise, at the ramp
	/// rates, integrating the time since the previous step.
	pub fn step(&mut self, now: f64, eligible: bool) -> f64 {
		let dt = self
			.last_step_at
			.map_or_default(|last| (now - last).max(0.0));
		self.last_step_at = Some(now);
		if eligible {
			self.intensity = (self.intensity + dt / Self::RAMP_IN).min(1.0);
		} else if self.intensity > 0.0 {
			self.intensity = (self.intensity - dt / Self::RAMP_OUT).max(0.0);
		}
		self.intensity
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn envelope_ramps_in_and_out() {
		let mut knead = KneadMotion::default();
		// The first step has no elapsed time to integrate.
		assert_eq!(knead.step(10.0, true), 0.0);
		assert!((knead.step(10.0 + KneadMotion::RAMP_IN * 0.5, true) - 0.5).abs() < 0.01);
		assert_eq!(knead.step(10.0 + KneadMotion::RAMP_IN * 2.0, true), 1.0);
		let out = knead.step(10.0 + KneadMotion::RAMP_IN * 2.0 + KneadMotion::RAMP_OUT * 0.5, false);
		assert!((out - 0.5).abs() < 0.01);
		assert_eq!(knead.step(20.0, false), 0.0);
		assert_eq!(knead.step(21.0, false), 0.0);
	}
}
