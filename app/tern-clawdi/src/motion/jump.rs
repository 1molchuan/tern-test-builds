//! The completion jump: two hops over 2.22 s.

use super::ease::{clamp01, cubic_bezier};
use crate::state::PetPose;

/// One step of the jump choreography.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JumpKeyframe {
	/// Seconds since the jump started.
	pub time:      f64,
	/// Pose from this keyframe on.
	pub pose:      PetPose,
	/// Body offset in reference pixels (y down, negative is up).
	pub jump_px:   f64,
	/// Speech-bubble offset in reference pixels (y down, negative is up).
	pub bubble_px: f64,
}

/// What a [`JumpSequence::sample`] asks of the render state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct JumpFrame {
	/// Pose to show: the keyframe's pose while running, [`PetPose::Idle`] on
	/// the tick the jump ends, `None` (leave the pose alone) otherwise.
	pub pose:          Option<PetPose>,
	/// `RenderState::jump_y`: body offset as a fraction of the cat's height,
	/// y down (negative raises the cat).
	pub jump_y:        f64,
	/// `RenderState::bubble_jump_y`, same units as `jump_y`.
	pub bubble_jump_y: f64,
	/// `RenderState::jump_phase`: 0…1 over the whole jump.
	pub phase:         f64,
}

/// Keyframed jump: each keyframe's offset is reached through a 0.26 s
/// `cubic-bezier(0.2, 0.78, 0.25, 1)` transition from wherever the previous
/// transition left the cat.
#[derive(Clone, Debug, Default)]
pub struct JumpSequence {
	/// Start of the running jump.
	started_at:              Option<f64>,
	/// Keyframe whose transition is playing.
	active_keyframe:         Option<usize>,
	/// Start of that transition.
	transition_started_at:   f64,
	/// `jump_y` when that transition started.
	transition_start_y:      f64,
	/// `bubble_jump_y` when that transition started.
	transition_start_bubble: f64,
	/// Last sampled `jump_y`.
	jump_y:                  f64,
	/// Last sampled `bubble_jump_y`.
	bubble_jump_y:           f64,
}

impl JumpSequence {
	/// Keyframes, sorted by time.
	pub const KEYFRAMES: [JumpKeyframe; 12] = [
		keyframe(0.000, PetPose::JumpStart, 0.0, 0.0),
		keyframe(0.140, PetPose::JumpStart, 0.0, 0.0),
		keyframe(0.300, PetPose::JumpIng, -16.0, -18.0),
		keyframe(0.500, PetPose::JumpIng, -26.0, -26.0),
		keyframe(0.660, PetPose::JumpIng, -24.0, -24.0),
		keyframe(0.860, PetPose::JumpStart, -5.0, -8.0),
		keyframe(1.040, PetPose::JumpStart, 0.0, 0.0),
		keyframe(1.240, PetPose::JumpIng, -16.0, -18.0),
		keyframe(1.440, PetPose::JumpIng, -26.0, -26.0),
		keyframe(1.600, PetPose::JumpIng, -24.0, -24.0),
		keyframe(1.800, PetPose::JumpStart, -5.0, -8.0),
		keyframe(1.980, PetPose::JumpStart, 0.0, 0.0),
	];
	/// Reference-pixel scale: offsets are `px × 4.8 / screen height`.
	pub const PX_SCALE: f64 = 4.8;
	/// Length of the whole jump, seconds.
	pub const TOTAL_DURATION: f64 = 2.220;
	/// Length of each keyframe transition.
	pub const TRANSITION_DURATION: f64 = 0.260;

	/// Converts reference pixels to a fraction of the cat's height on a
	/// screen `screen_height` points tall (clamped to at least one point).
	pub fn fraction(px: f64, screen_height: f64) -> f64 {
		px * Self::PX_SCALE / screen_height.max(1.0)
	}

	/// Whether a jump is running.
	pub const fn is_running(&self) -> bool {
		self.started_at.is_some()
	}

	/// Starts (or restarts) the jump at `now` from rest. The shell shows
	/// [`PetPose::JumpStart`] and holds the pose release until
	/// `now + TOTAL_DURATION`.
	pub fn start(&mut self, now: f64) {
		*self = Self { started_at: Some(now), transition_started_at: now, ..Self::default() };
	}

	/// Stops the jump and drops its offsets (a stretch took over).
	pub fn cancel(&mut self) {
		*self = Self::default();
	}

	/// Samples the jump at `now` on a screen `screen_height` points tall.
	pub fn sample(&mut self, now: f64, screen_height: f64) -> JumpFrame {
		let Some(started_at) = self.started_at else {
			return JumpFrame::default();
		};
		let elapsed = now - started_at;
		if elapsed >= Self::TOTAL_DURATION {
			self.cancel();
			return JumpFrame { pose: Some(PetPose::Idle), ..JumpFrame::default() };
		}
		let phase = elapsed / Self::TOTAL_DURATION;
		let Some(index) = Self::KEYFRAMES.iter().rposition(|k| elapsed >= k.time) else {
			return JumpFrame {
				pose: None,
				jump_y: self.jump_y,
				bubble_jump_y: self.bubble_jump_y,
				phase,
			};
		};
		let keyframe = Self::KEYFRAMES[index];
		if self.active_keyframe != Some(index) {
			self.active_keyframe = Some(index);
			self.transition_started_at = now;
			self.transition_start_y = self.jump_y;
			self.transition_start_bubble = self.bubble_jump_y;
		}
		let progress = clamp01((now - self.transition_started_at) / Self::TRANSITION_DURATION);
		let eased = cubic_bezier(progress, 0.2, 0.78, 0.25, 1.0);
		let target_y = Self::fraction(keyframe.jump_px, screen_height);
		let target_bubble = Self::fraction(keyframe.bubble_px, screen_height);
		self.jump_y = self.transition_start_y + (target_y - self.transition_start_y) * eased;
		self.bubble_jump_y =
			self.transition_start_bubble + (target_bubble - self.transition_start_bubble) * eased;
		JumpFrame {
			pose: Some(keyframe.pose),
			jump_y: self.jump_y,
			bubble_jump_y: self.bubble_jump_y,
			phase,
		}
	}
}

/// Builds a [`JumpKeyframe`] in a const context.
const fn keyframe(time: f64, pose: PetPose, jump_px: f64, bubble_px: f64) -> JumpKeyframe {
	JumpKeyframe { time, pose, jump_px, bubble_px }
}

#[cfg(test)]
mod tests {
	use super::*;

	const SCREEN: f64 = 960.0;

	/// Samples a jump started at 0 every 1/120 s up to `until`.
	fn run_until(jump: &mut JumpSequence, until: f64) -> JumpFrame {
		let mut frame = JumpFrame::default();
		for t in (0_u32..)
			.map(|tick| f64::from(tick) / 120.0)
			.take_while(|&t| t <= until)
		{
			frame = jump.sample(t, SCREEN);
		}
		frame
	}

	#[test]
	fn idle_until_started() {
		let mut jump = JumpSequence::default();
		assert_eq!(jump.sample(5.0, SCREEN), JumpFrame::default());
		assert!(!jump.is_running());
	}

	#[test]
	fn crouches_then_rises_to_the_apex() {
		let mut jump = JumpSequence::default();
		jump.start(0.0);
		let crouch = jump.sample(0.0, SCREEN);
		assert_eq!(crouch.pose, Some(PetPose::JumpStart));
		assert_eq!(crouch.jump_y, 0.0);
		assert_eq!(crouch.phase, 0.0);

		// By 0.655 s the 0.5 s keyframe's transition is most of the way from
		// the first hop (-16 px) to the apex (-26 px).
		let apex = run_until(&mut jump, 0.655);
		assert_eq!(apex.pose, Some(PetPose::JumpIng));
		let target = JumpSequence::fraction(-26.0, SCREEN);
		assert!((apex.jump_y - target).abs() < 0.05 * target.abs());
		assert!(apex.jump_y < JumpSequence::fraction(-24.0, SCREEN));
		assert!(apex.jump_y < 0.0, "negative is up");
		assert!((apex.phase - 0.655 / JumpSequence::TOTAL_DURATION).abs() < 0.01);
	}

	#[test]
	fn transitions_ease_from_the_previous_offset() {
		let mut jump = JumpSequence::default();
		jump.start(0.0);
		run_until(&mut jump, 0.299);
		// The first sample of a keyframe starts its transition at the old value
		// (the eight-step bisection leaves the curve a hair above 0 at x = 0).
		let entering = jump.sample(0.3, SCREEN);
		assert_eq!(entering.pose, Some(PetPose::JumpIng));
		let target = JumpSequence::fraction(-16.0, SCREEN);
		assert!(entering.jump_y.abs() < 0.02 * target.abs());
		let mid = jump.sample(0.3 + JumpSequence::TRANSITION_DURATION / 2.0, SCREEN);
		assert!(mid.jump_y < target * 0.8 && mid.jump_y > target * 1.01);
		let bubble_target = JumpSequence::fraction(-18.0, SCREEN);
		assert!(mid.bubble_jump_y < 0.0 && mid.bubble_jump_y > bubble_target * 1.01);
	}

	#[test]
	fn ends_idle_at_rest_after_the_total_duration() {
		let mut jump = JumpSequence::default();
		jump.start(0.0);
		let landing = run_until(&mut jump, 2.21);
		assert_eq!(landing.pose, Some(PetPose::JumpStart));
		assert!(landing.jump_y.abs() < 1e-4);
		let end = jump.sample(JumpSequence::TOTAL_DURATION, SCREEN);
		assert_eq!(end, JumpFrame { pose: Some(PetPose::Idle), ..JumpFrame::default() });
		assert!(!jump.is_running());
		assert_eq!(jump.sample(3.0, SCREEN).pose, None);
	}

	#[test]
	fn offsets_scale_with_screen_height() {
		assert!((JumpSequence::fraction(-26.0, 960.0) + 0.13).abs() < 1e-12);
		assert!((JumpSequence::fraction(-26.0, 0.0) + 26.0 * 4.8).abs() < 1e-12);
	}
}
