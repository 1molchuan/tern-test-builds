//! Input-driven poses (typing paws, scroll unroll) and when they release.

use super::scroll::ScrollReaction;
use crate::state::PetPose;

/// Whether `pose` is a typing paw.
pub const fn is_press_pose(pose: PetPose) -> bool {
	matches!(pose, PetPose::PressLeft | PetPose::PressRight)
}

/// Whether `pose` is part of the completion jump.
pub const fn is_jump_pose(pose: PetPose) -> bool {
	matches!(pose, PetPose::JumpStart | PetPose::JumpIng)
}

/// Whether `pose` is a stretch pose.
pub const fn is_stretch_pose(pose: PetPose) -> bool {
	matches!(pose, PetPose::StretchStart | PetPose::StretchEnd | PetPose::StretchDefault)
}

/// Blockers of the per-frame pose release ([`PoseControl::release`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReleaseBlockers {
	/// The hunting crouch or its return plays.
	pub hunting:             bool,
	/// The completion jump runs.
	pub jumping:             bool,
	/// The scheduled stretch sequence runs.
	pub stretch_in_progress: bool,
	/// Stretch-chain activity (`StretchChain::activity`).
	pub chain_activity:      f64,
}

/// Typing-paw alternation, the scroll unroll clock and the pose-release
/// deadline shared by every timed pose.
#[derive(Clone, Debug)]
pub struct PoseControl {
	/// The pose returns to idle after this time.
	release_at:        f64,
	/// The next typing paw is the left one.
	next_press_left:   bool,
	/// Start of the current scroll unroll.
	scroll_started_at: Option<f64>,
}

impl Default for PoseControl {
	fn default() -> Self {
		Self { release_at: 0.0, next_press_left: true, scroll_started_at: None }
	}
}

impl PoseControl {
	/// How long a typing paw stays down, seconds.
	pub const PRESS_RELEASE: f64 = 0.180;

	/// The pose release deadline.
	pub const fn release_at(&self) -> f64 {
		self.release_at
	}

	/// Holds the current pose until `at` (jump: start + its duration;
	/// stretch: start + 3.6 s).
	pub const fn hold_until(&mut self, at: f64) {
		self.release_at = at;
	}

	/// A global key press at `now` while the cat shows `pose`: the next
	/// alternating paw, unless a stretch is active (`stretch_active`), or
	/// the pose is a stretch, jump or scroll pose. The shell also records
	/// the key as input and heat whatever this returns.
	pub fn key_down(&mut self, now: f64, pose: PetPose, stretch_active: bool) -> Option<PetPose> {
		if stretch_active || is_stretch_pose(pose) || is_jump_pose(pose) || pose == PetPose::Scroll {
			return None;
		}
		Some(self.press(now))
	}

	/// The next alternating paw, held for [`Self::PRESS_RELEASE`], with no
	/// guard.
	pub fn press(&mut self, now: f64) -> PetPose {
		let pose = if self.next_press_left {
			PetPose::PressLeft
		} else {
			PetPose::PressRight
		};
		self.next_press_left = !self.next_press_left;
		self.release_at = now + Self::PRESS_RELEASE;
		pose
	}

	/// A global scroll at `now` while the cat shows `pose`:
	/// [`PetPose::Scroll`], held for [`ScrollReaction::RELEASE_DURATION`] past
	/// the latest scroll, unless a stretch is active or the pose is a
	/// stretch, typing or jump pose. Entering the pose restarts the unroll.
	pub fn scroll(&mut self, now: f64, pose: PetPose, stretch_active: bool) -> Option<PetPose> {
		if stretch_active || is_stretch_pose(pose) || is_press_pose(pose) || is_jump_pose(pose) {
			return None;
		}
		if pose != PetPose::Scroll {
			self.scroll_started_at = Some(now);
		}
		self.release_at = now + ScrollReaction::RELEASE_DURATION;
		Some(PetPose::Scroll)
	}

	/// Forgets the scroll unroll (a jump or stretch took over).
	pub const fn reset_scroll(&mut self) {
		self.scroll_started_at = None;
	}

	/// The pose after the per-frame release at `now`: past the deadline and
	/// with nothing blocking, every pose returns to idle, except a lifted
	/// [`PetPose::StretchEnd`] that waits until the chain settles (activity
	/// below 0.01). Sleep re-asserts its curl afterwards.
	pub fn release(&self, now: f64, pose: PetPose, blockers: ReleaseBlockers) -> PetPose {
		let blocked = blockers.hunting || blockers.jumping || blockers.stretch_in_progress;
		if now <= self.release_at || blocked {
			return pose;
		}
		if pose != PetPose::StretchEnd || blockers.chain_activity < 0.01 {
			PetPose::Idle
		} else {
			pose
		}
	}

	/// `RenderState::scroll_progress` for the (released) `pose` at `now`;
	/// forgets the unroll whenever the pose isn't [`PetPose::Scroll`].
	pub fn scroll_progress(&mut self, now: f64, pose: PetPose) -> f64 {
		if pose == PetPose::Scroll {
			ScrollReaction::progress(self.scroll_started_at, now)
		} else {
			self.scroll_started_at = None;
			0.0
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn typing_alternates_paws_and_releases_after_180ms() {
		let mut control = PoseControl::default();
		assert_eq!(control.key_down(1.0, PetPose::Idle, false), Some(PetPose::PressLeft));
		assert_eq!(control.key_down(1.05, PetPose::PressLeft, false), Some(PetPose::PressRight));
		let none = ReleaseBlockers::default();
		assert_eq!(control.release(1.2, PetPose::PressRight, none), PetPose::PressRight);
		assert_eq!(control.release(1.231, PetPose::PressRight, none), PetPose::Idle);
		// Jumps, stretches and scrolls ignore typing.
		assert_eq!(control.key_down(2.0, PetPose::JumpIng, false), None);
		assert_eq!(control.key_down(2.0, PetPose::Scroll, false), None);
		assert_eq!(control.key_down(2.0, PetPose::Idle, true), None);
	}

	#[test]
	fn scroll_holds_520ms_after_the_last_event_and_keeps_its_unroll() {
		let mut control = PoseControl::default();
		assert_eq!(control.scroll(10.0, PetPose::Idle, false), Some(PetPose::Scroll));
		assert_eq!(control.scroll(10.3, PetPose::Scroll, false), Some(PetPose::Scroll));
		// A continued scroll doesn't restart the unroll.
		assert_eq!(control.scroll_progress(10.3, PetPose::Scroll), 1.0);
		let none = ReleaseBlockers::default();
		assert_eq!(control.release(10.8, PetPose::Scroll, none), PetPose::Scroll);
		assert_eq!(control.release(10.83, PetPose::Scroll, none), PetPose::Idle);
		assert_eq!(control.scroll_progress(10.83, PetPose::Idle), 0.0);
		assert_eq!(control.scroll_progress(10.84, PetPose::Scroll), 0.0);
		assert_eq!(control.scroll(11.0, PetPose::PressLeft, false), None);
	}

	#[test]
	fn release_waits_for_blockers_and_a_settled_lift() {
		let control = PoseControl::default();
		let hunting = ReleaseBlockers { hunting: true, ..ReleaseBlockers::default() };
		assert_eq!(control.release(5.0, PetPose::Idle, hunting), PetPose::Idle);
		assert_eq!(control.release(5.0, PetPose::SleepCurl, hunting), PetPose::SleepCurl);
		let lifting = ReleaseBlockers { chain_activity: 0.5, ..ReleaseBlockers::default() };
		assert_eq!(control.release(5.0, PetPose::StretchEnd, lifting), PetPose::StretchEnd);
		let settled = ReleaseBlockers { chain_activity: 0.005, ..ReleaseBlockers::default() };
		assert_eq!(control.release(5.0, PetPose::StretchEnd, settled), PetPose::Idle);
	}
}
