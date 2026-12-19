//! The hunting crouch a mouse shake triggers.

use super::{
	ease::{clamp01, ease_out_cubic},
	pose::{is_jump_pose, is_press_pose, is_stretch_pose},
};
use crate::state::PetPose;

/// What a [`Hunting::sample`] asks of the render state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HuntingFrame {
	/// `RenderState::hunting`: the crouch holds.
	pub hunting:         bool,
	/// `RenderState::hunting_return`: easing back out of the crouch.
	pub returning:       bool,
	/// `RenderState::hunting_enter`: eased 0…1 into the crouch.
	pub enter:           f64,
	/// `RenderState::hunting_return_progress`: eased 0…1 out of it.
	pub return_progress: f64,
}

/// A shake starts a 1.1 s crouch followed by a 0.42 s return; both ease out
/// cubically over 0.42 s.
#[derive(Clone, Debug, Default)]
pub struct Hunting {
	/// The crouch holds until this time.
	until:        f64,
	/// The return ends at this time.
	return_until: f64,
}

impl Hunting {
	/// Length of the crouch, seconds.
	pub const DURATION: f64 = 1.1;
	/// Length of the return, and of the ease into the crouch.
	pub const EASE: f64 = 0.42;

	/// A detected shake at `now` while the cat shows `pose`: starts the
	/// crouch unless the previous one hasn't finished returning, a stretch is
	/// active, or the pose is a stretch, typing, scroll or jump pose. On
	/// `true` the shell stops the purr (sound and [`super::PurrState`]).
	pub fn try_start(&mut self, now: f64, pose: PetPose, stretch_active: bool) -> bool {
		if now < self.return_until
			|| stretch_active
			|| is_stretch_pose(pose)
			|| is_press_pose(pose)
			|| pose == PetPose::Scroll
			|| is_jump_pose(pose)
		{
			return false;
		}
		self.until = now + Self::DURATION;
		self.return_until = self.until + Self::EASE;
		true
	}

	/// Drops the crouch (a stretch sequence took over).
	pub fn cancel(&mut self) {
		*self = Self::default();
	}

	/// Samples the crouch at `now`.
	pub fn sample(&self, now: f64) -> HuntingFrame {
		let hunting = now < self.until;
		let returning = (self.until..self.return_until).contains(&now);
		let started_at = self.until - Self::DURATION;
		HuntingFrame {
			hunting,
			returning,
			enter: if hunting {
				ease_out_cubic(clamp01((now - started_at) / Self::EASE))
			} else {
				0.0
			},
			return_progress: if returning {
				ease_out_cubic(clamp01((now - self.until) / Self::EASE))
			} else {
				0.0
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crouches_returns_and_refuses_retrigger_until_back() {
		let mut hunting = Hunting::default();
		assert!(!hunting.sample(0.0).hunting);
		assert!(hunting.try_start(10.0, PetPose::Idle, false));
		let entering = hunting.sample(10.21);
		assert!(entering.hunting && !entering.returning);
		assert!((entering.enter - 0.875).abs() < 1e-9);
		assert_eq!(hunting.sample(10.5).enter, 1.0);
		let back = hunting.sample(11.1 + 0.21);
		assert!(!back.hunting && back.returning);
		assert!((back.return_progress - 0.875).abs() < 1e-9);
		assert!(!hunting.try_start(11.4, PetPose::Idle, false));
		assert_eq!(hunting.sample(11.52 + 1e-9), HuntingFrame::default());
		assert!(hunting.try_start(11.53, PetPose::Idle, false));
	}

	#[test]
	fn busy_poses_block_the_crouch() {
		let mut hunting = Hunting::default();
		for pose in [PetPose::PressLeft, PetPose::Scroll, PetPose::JumpIng, PetPose::StretchEnd] {
			assert!(!hunting.try_start(0.0, pose, false));
		}
		assert!(!hunting.try_start(0.0, PetPose::Idle, true));
	}
}
