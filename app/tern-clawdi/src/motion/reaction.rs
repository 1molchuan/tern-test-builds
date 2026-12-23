//! One-shot agent reactions: a short body motion plus a floating badge and a
//! body flourish.

use std::f64::consts::PI;

use crate::{
	agents::reaction::Animation,
	state::{ReactionBadge, ReactionFlourish},
};

/// What a [`ReactionMotion::sample`] asks of the render state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReactionFrame {
	/// `RenderState::shake_x`, fraction of the cat's width.
	pub shake_x:        f64,
	/// `RenderState::tilt_angle`, radians.
	pub tilt_angle:     f64,
	/// `RenderState::pop_scale` (added to 1).
	pub pop_scale:      f64,
	/// `RenderState::reaction_badge`.
	pub badge:          ReactionBadge,
	/// `RenderState::reaction_badge_phase`, 0…1 over the badge's life.
	pub badge_phase:    f64,
	/// `RenderState::flourish`.
	pub flourish:       ReactionFlourish,
	/// `RenderState::flourish_phase`, 0…1 over the badge's life.
	pub flourish_phase: f64,
}

/// Tilt, pop and shake reactions with their badge and flourish.
///
/// Unlike the jump they drive offset, rotation and scale fields instead of
/// swapping the pose, so they compose with the idle animation. The motion
/// plays for [`ReactionMotion::MOTION_DURATION`]; the badge and flourish stay
/// up for [`ReactionMotion::BADGE_DURATION`].
#[derive(Clone, Debug)]
pub struct ReactionMotion {
	/// Start of the running reaction.
	started_at: Option<f64>,
	/// Its animation.
	animation:  Animation,
}

impl Default for ReactionMotion {
	fn default() -> Self {
		Self { started_at: None, animation: Animation::None }
	}
}

impl ReactionMotion {
	/// Length of the badge and flourish.
	pub const BADGE_DURATION: f64 = 1.1;
	/// Length of the body motion, seconds.
	pub const MOTION_DURATION: f64 = 0.5;
	/// Peak pop scale.
	pub const POP_AMPLITUDE: f64 = 0.12;
	/// Shake amplitude, fraction of the cat's width.
	pub const SHAKE_AMPLITUDE: f64 = 0.04;
	/// Period of the shake oscillation.
	pub const SHAKE_PERIOD: f64 = 0.11;
	/// Peak tilt, radians.
	pub const TILT_AMPLITUDE: f64 = 0.14;

	/// Badge floating above the cat for `animation`.
	pub const fn badge(animation: Animation) -> ReactionBadge {
		match animation {
			Animation::Tilt => ReactionBadge::Ask,
			Animation::Pop => ReactionBadge::Plan,
			Animation::Shake => ReactionBadge::Error,
			Animation::Jump | Animation::None => ReactionBadge::None,
		}
	}

	/// Body flourish for `animation`; [`Animation::None`] (a generic
	/// "needs attention" nudge) still perks both ears.
	pub const fn flourish(animation: Animation) -> ReactionFlourish {
		match animation {
			Animation::Tilt => ReactionFlourish::AskEars,
			Animation::Shake => ReactionFlourish::ErrorEars,
			Animation::Pop => ReactionFlourish::PlanTail,
			Animation::None => ReactionFlourish::AttentionEars,
			Animation::Jump => ReactionFlourish::None,
		}
	}

	/// Whether a reaction runs (it owns `tilt_angle` while it does).
	pub const fn is_running(&self) -> bool {
		self.started_at.is_some()
	}

	/// Starts `animation` at `now`, replacing any running reaction. Jumps
	/// belong to [`super::JumpSequence`]; the shell routes
	/// [`Animation::Jump`] there.
	pub const fn start(&mut self, now: f64, animation: Animation) {
		self.started_at = Some(now);
		self.animation = animation;
	}

	/// Drops the running reaction (a jump took over).
	pub const fn cancel(&mut self) {
		self.started_at = None;
	}

	/// Samples the reaction at `now`; ends it once the badge expires.
	pub fn sample(&mut self, now: f64) -> ReactionFrame {
		let Some(started_at) = self.started_at else {
			return ReactionFrame::default();
		};
		let elapsed = now - started_at;
		if elapsed >= Self::BADGE_DURATION {
			self.started_at = None;
			return ReactionFrame::default();
		}
		let mut frame = ReactionFrame {
			badge: Self::badge(self.animation),
			badge_phase: elapsed / Self::BADGE_DURATION,
			flourish: Self::flourish(self.animation),
			flourish_phase: elapsed / Self::BADGE_DURATION,
			..ReactionFrame::default()
		};
		if elapsed < Self::MOTION_DURATION {
			let motion = elapsed / Self::MOTION_DURATION;
			match self.animation {
				Animation::Shake => {
					frame.shake_x = (elapsed / Self::SHAKE_PERIOD * 2.0 * PI).sin()
						* Self::SHAKE_AMPLITUDE
						* (1.0 - motion);
				},
				Animation::Tilt => frame.tilt_angle = (motion * PI).sin() * Self::TILT_AMPLITUDE,
				Animation::Pop => frame.pop_scale = (motion * PI).sin() * Self::POP_AMPLITUDE,
				Animation::Jump | Animation::None => {},
			}
		}
		frame
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tilt_peaks_mid_motion_and_badge_outlives_it() {
		let mut reaction = ReactionMotion::default();
		reaction.start(10.0, Animation::Tilt);
		let peak = reaction.sample(10.25);
		assert!((peak.tilt_angle - 0.14).abs() < 1e-9);
		assert_eq!(peak.badge, ReactionBadge::Ask);
		assert_eq!(peak.flourish, ReactionFlourish::AskEars);
		let after_motion = reaction.sample(10.8);
		assert_eq!(after_motion.tilt_angle, 0.0);
		assert_eq!(after_motion.badge, ReactionBadge::Ask);
		assert!((after_motion.badge_phase - 0.8 / 1.1).abs() < 1e-9);
		assert!(reaction.is_running());
		assert_eq!(reaction.sample(11.11), ReactionFrame::default());
		assert!(!reaction.is_running());
	}

	#[test]
	fn shake_decays_and_pop_swells() {
		let mut shake = ReactionMotion::default();
		shake.start(0.0, Animation::Shake);
		let early = shake.sample(0.11 / 4.0).shake_x;
		let late = shake.sample(0.11 * 4.0 - 0.11 * 3.0 / 4.0).shake_x;
		assert!(early > 0.0 && late > 0.0 && late < early);
		assert_eq!(shake.sample(0.2).badge, ReactionBadge::Error);

		let mut pop = ReactionMotion::default();
		pop.start(0.0, Animation::Pop);
		assert!((pop.sample(0.25).pop_scale - 0.12).abs() < 1e-9);
		assert_eq!(pop.sample(0.3).flourish, ReactionFlourish::PlanTail);
	}

	#[test]
	fn attention_nudge_perks_ears_without_badge_or_motion() {
		let mut nudge = ReactionMotion::default();
		nudge.start(0.0, Animation::None);
		let frame = nudge.sample(0.25);
		assert_eq!(frame.badge, ReactionBadge::None);
		assert_eq!(frame.flourish, ReactionFlourish::AttentionEars);
		assert_eq!((frame.shake_x, frame.tilt_angle, frame.pop_scale), (0.0, 0.0, 0.0));
	}
}
