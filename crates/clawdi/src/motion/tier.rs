//! Frame-rate tiers: how fast the pet's frame loop needs to tick.

use crate::state::PetPose;

/// A preferred frame-rate range, frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRateRange {
	/// Lowest acceptable rate.
	pub min:       u32,
	/// Highest useful rate.
	pub max:       u32,
	/// Preferred rate.
	pub preferred: u32,
}

/// How fast the frame loop ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameRateTier {
	/// Full rate: cursor tracking, drags and one-shot motions.
	#[default]
	Interactive,
	/// Chrome (thinking dots, z's, hearts) animates at 24 fps and idle
	/// breathing redraws about ten times a second.
	Ambient,
	/// Asleep: only slow breathing and drifting z's move.
	Resting,
}

impl FrameRateTier {
	/// Time after nearby movement for which tracking may still use the
	/// interactive rate; settled tracking never keeps frames coming.
	pub const INTERACTIVE_INPUT_WINDOW: f64 = 2.0;

	/// Idle motion yields the shared UI thread to a busy host window.
	/// Direct interactions with the pet never slow down.
	pub const fn preferred(self, host_active: bool) -> u32 {
		match (self, host_active) {
			(Self::Ambient, true) => 12,
			(Self::Resting, true) => 6,
			_ => self.range().preferred,
		}
	}

	/// The normal (uncontended) frame-rate range of the tier.
	pub const fn range(self) -> FrameRateRange {
		match self {
			Self::Interactive => FrameRateRange { min: 30, max: 120, preferred: 120 },
			Self::Ambient => FrameRateRange { min: 24, max: 30, preferred: 30 },
			Self::Resting => FrameRateRange { min: 10, max: 15, preferred: 15 },
		}
	}
}

/// Everything the tier decision looks at, sampled after the frame's state
/// update.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TierInputs {
	/// The frame time, seconds.
	pub now:                  f64,
	/// The cursor is moving or the visible rig is still following it.
	pub tracking:             bool,
	/// Last cursor movement within tracking range
	/// (`CursorTracking::MAX_RAW_DIST`) of the window center.
	pub last_nearby_mouse_at: f64,
	/// The completion jump runs.
	pub jumping:              bool,
	/// A reaction motion or badge runs.
	pub reacting:             bool,
	/// Edit-pop pills are live (flying or fading).
	pub popping:              bool,
	/// The scheduled stretch runs.
	pub stretch_in_progress:  bool,
	/// The hunting crouch holds.
	pub hunting:              bool,
	/// The hunting crouch eases back.
	pub hunting_return:       bool,
	/// The current pose.
	pub pose:                 PetPose,
	/// The paper is still unrolling (afterwards only its release is due).
	pub unrolling:            bool,
	/// The pet's window is following a drag.
	pub dragging:             bool,
	/// `RenderState::mochi_stretch_active`.
	pub mochi_stretch_active: bool,
	/// `StretchChain::activity`.
	pub chain_activity:       f64,
	/// The cat sleeps.
	pub sleeping:             bool,
}

/// The tier the frame loop should run at.
///
/// Interactive while anything latency-sensitive runs (recent nearby cursor
/// motion, a jump, reaction, edit pop, stretch, hunting, unrolling, dragging
/// or a live lift); otherwise resting while asleep and
/// ambient awake. The shell applies a change on the next tick.
pub fn frame_rate_tier(inputs: &TierInputs) -> FrameRateTier {
	let interactive = (inputs.tracking
		&& inputs.pose == PetPose::Idle
		&& inputs.now - inputs.last_nearby_mouse_at < FrameRateTier::INTERACTIVE_INPUT_WINDOW)
		|| inputs.jumping
		|| inputs.reacting
		|| inputs.popping
		|| inputs.stretch_in_progress
		|| inputs.hunting
		|| inputs.hunting_return
		|| inputs.unrolling
		|| inputs.dragging
		|| inputs.mochi_stretch_active
		|| inputs.chain_activity > 0.001;
	if interactive {
		FrameRateTier::Interactive
	} else if inputs.sleeping {
		FrameRateTier::Resting
	} else {
		FrameRateTier::Ambient
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A quiet frame at t = 100: nothing running, cursor last near at 0.
	fn quiet() -> TierInputs {
		TierInputs { now: 100.0, ..TierInputs::default() }
	}

	#[test]
	fn cursor_window_boundary() {
		let mut inputs = quiet();
		inputs.tracking = true;
		inputs.last_nearby_mouse_at = 98.0 + 1e-9;
		assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Interactive);
		inputs.last_nearby_mouse_at = 98.0;
		assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Ambient);
	}

	#[test]
	fn held_static_poses_and_chain_activity_boundaries() {
		for pose in [PetPose::PressLeft, PetPose::PressRight, PetPose::Scroll] {
			let inputs = TierInputs { pose, tracking: true, last_nearby_mouse_at: 100.0, ..quiet() };
			assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Ambient);
		}

		let mut inputs = quiet();
		inputs.chain_activity = 0.001;
		assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Ambient);
		inputs.chain_activity = 0.0011;
		assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Interactive);
	}

	#[test]
	fn every_motion_flag_forces_interactive_even_asleep() {
		let flags: [fn(&mut TierInputs); 10] = [
			|i| i.jumping = true,
			|i| i.reacting = true,
			|i| i.popping = true,
			|i| i.stretch_in_progress = true,
			|i| i.hunting = true,
			|i| i.hunting_return = true,
			|i| i.unrolling = true,
			|i| i.dragging = true,
			|i| i.mochi_stretch_active = true,
			|i| {
				i.pose = PetPose::Idle;
				i.tracking = true;
				i.last_nearby_mouse_at = 99.5;
			},
		];
		for set in flags {
			let mut inputs = TierInputs { sleeping: true, ..quiet() };
			set(&mut inputs);
			assert_eq!(frame_rate_tier(&inputs), FrameRateTier::Interactive);
		}
	}

	#[test]
	fn host_activity_throttles_only_ambient_motion() {
		for tier in [FrameRateTier::Ambient, FrameRateTier::Resting] {
			assert!(tier.preferred(true) < tier.preferred(false));
		}
		let direct = FrameRateTier::Interactive;
		assert_eq!(direct.preferred(true), direct.preferred(false));
	}

	#[test]
	fn quiet_cat_rests_while_asleep_and_idles_awake() {
		assert_eq!(frame_rate_tier(&quiet()), FrameRateTier::Ambient);
		let asleep = TierInputs { sleeping: true, pose: PetPose::SleepCurl, ..quiet() };
		assert_eq!(frame_rate_tier(&asleep), FrameRateTier::Resting);
	}
}
