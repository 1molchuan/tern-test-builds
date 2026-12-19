//! Idle animation rhythms, shared by the dynamic transforms and the frame
//! cache signatures so the two can never drift.

use std::f64::consts::PI;

use stencil_math::DVec2;

use crate::state::ReactionFlourish;

/// Period of the left ear's ambient double flick, seconds.
pub const EAR_FLICK_LEFT_PERIOD: f64 = 9.0;
/// Period of the right ear's ambient double flick, seconds.
pub const EAR_FLICK_RIGHT_PERIOD: f64 = 13.0;
/// Phase offset of the right ear's flick, seconds.
pub const EAR_FLICK_RIGHT_OFFSET: f64 = 5.0;
/// One full thinking-time knead cycle: each front paw presses once, half a
/// cycle apart.
pub const KNEAD_PERIOD: f64 = 1.8;
/// Breathing period, seconds.
pub const BREATHE_PERIOD: f64 = 3.5;
/// Blink cycle, seconds.
pub const BLINK_PERIOD: f64 = 4.0;
const BLINK_START: f64 = BLINK_PERIOD * 0.965;
const BLINK_END: f64 = BLINK_PERIOD * 0.99;

/// Breathing steps per breath the frame keys tell apart.
pub const BREATHE_STEPS: f64 = 12.0;
/// Tail steps per degree the frame keys tell apart.
pub const TAIL_STEPS: f64 = 1.0;
/// Knead phase and intensity steps the frame keys tell apart.
pub const KNEAD_STEPS: f64 = 32.0;

/// `value` snapped to the nearest of `steps` steps per unit: the pose draws
/// what its frame key buckets, so equal keys draw identical frames.
pub fn snap(value: f64, steps: f64) -> f64 {
	(value * steps).round() / steps
}

/// `time` within `period`, 0..1 (negative times stay negative, like Swift's
/// `truncatingRemainder`).
pub fn phase(time: f64, period: f64) -> f64 {
	(time % period) / period
}

/// Breathing amount 0..1 (0 at `time` 0, peaking every 3.5 s).
pub fn breathe_phase(time: f64) -> f64 {
	f64::midpoint((time / BREATHE_PERIOD * 2.0 * PI - PI / 2.0).sin(), 1.0)
}

/// Whether the eyes are mid-blink (a short window at the end of each 4 s
/// cycle).
pub fn blinking(time: f64) -> bool {
	let cycle = (time / BLINK_PERIOD).floor() * BLINK_PERIOD;
	(cycle + BLINK_START..cycle + BLINK_END).contains(&time)
}

/// The next blink or reopening, on the same clock (and boundaries) the
/// renderer samples. Even a slow ambient animation must show a short blink.
pub(crate) fn next_blink(time: f64) -> f64 {
	let cycle = (time / BLINK_PERIOD).floor() * BLINK_PERIOD;
	if time < cycle + BLINK_START {
		cycle + BLINK_START
	} else if time < cycle + BLINK_END {
		cycle + BLINK_END
	} else {
		cycle + BLINK_PERIOD + BLINK_START
	}
}

/// Idle tail angle in degrees.
///
/// Precedence: hunting/purring rhythms, the near-still sleeping tail, the
/// plan-approval raised tail, the thinking metronome, then the mood sway
/// with a two-beat swish every 19 s.
#[expect(clippy::fn_params_excessive_bools, reason = "the Swift rhythm's inputs, one per mood")]
pub fn idle_tail_angle(
	time: f64,
	hunting: bool,
	purring: bool,
	sleeping: bool,
	thinking: bool,
	flourish: ReactionFlourish,
	flourish_phase: f64,
) -> f64 {
	if hunting {
		return (time / 0.68 * 2.0 * PI).sin() * 2.0;
	}
	if purring {
		return if (time / 0.22 * 2.0 * PI).sin() > 0.0 {
			12.0
		} else {
			-5.0
		};
	}
	if sleeping {
		return (time / 5.0 * 2.0 * PI).sin() * 1.5;
	}
	if flourish == ReactionFlourish::PlanTail {
		let fall = if flourish_phase > 0.8 {
			((1.0 - flourish_phase) / 0.2).max(0.0)
		} else {
			1.0
		};
		return 22.0 * (flourish_phase / 0.15).min(1.0) * fall;
	}
	if thinking {
		return (time / 2.4 * 2.0 * PI).sin() * 7.0;
	}
	let base = (time / 4.0 * 2.0 * PI).sin() * 4.0;
	let cycle = time % 19.0;
	if !(17.0..18.2).contains(&cycle) {
		return base;
	}
	let p = (cycle - 17.0) / 1.2;
	base + (p * 4.0 * PI).sin() * 9.0 * (p * PI).sin()
}

/// Final ear rotations in degrees, `DVec2` (`x` = left, `y` = right). A
/// reaction flourish owns the ears while active; otherwise the ambient double
/// flicks play.
pub fn ear_angles(time: f64, flourish: ReactionFlourish, phase: f64) -> DVec2 {
	match flourish {
		ReactionFlourish::AskEars => {
			let flicked = (0.08..0.22).contains(&phase) || (0.36..0.52).contains(&phase);
			DVec2::new(0.0, if flicked { 16.0 } else { 0.0 })
		},
		ReactionFlourish::ErrorEars => {
			let fall = if phase > 0.85 {
				((1.0 - phase) / 0.15).max(0.0)
			} else {
				1.0
			};
			let ramp = (phase / 0.12).min(1.0) * fall;
			// Quantized so the ear frames stay cacheable.
			let step = (ramp * 4.0).round() / 4.0;
			DVec2::new(-20.0 * step, 20.0 * step)
		},
		ReactionFlourish::AttentionEars => {
			let perked = (0.05..0.30).contains(&phase);
			if perked {
				DVec2::new(-12.0, 12.0)
			} else {
				DVec2::ZERO
			}
		},
		ReactionFlourish::None | ReactionFlourish::PlanTail => DVec2::new(
			if ear_flick_step(time, EAR_FLICK_LEFT_PERIOD, 0.0) == 1 {
				-10.0
			} else {
				0.0
			},
			if ear_flick_step(time, EAR_FLICK_RIGHT_PERIOD, EAR_FLICK_RIGHT_OFFSET) == 1 {
				10.0
			} else {
				0.0
			},
		),
	}
}

/// Ear flick step: 0 = rest, 1 = flicked. Two quick pulses in the final
/// 0.42 s of each period.
pub fn ear_flick_step(time: f64, period: f64, offset: f64) -> u8 {
	let into = (time + offset) % period - (period - 0.42);
	match into {
		i if i < 0.0 => 0,
		i if i < 0.10 => 1,
		i if i < 0.18 => 0,
		i if i < 0.30 => 1,
		_ => 0,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ear_flick_step_pulses_twice_per_period() {
		let period = EAR_FLICK_LEFT_PERIOD;
		assert_eq!(ear_flick_step(0.0, period, 0.0), 0);
		assert_eq!(ear_flick_step(period / 2.0, period, 0.0), 0);
		let window = period - 0.42;
		assert_eq!(ear_flick_step(window + 0.05, period, 0.0), 1);
		assert_eq!(ear_flick_step(window + 0.14, period, 0.0), 0);
		assert_eq!(ear_flick_step(window + 0.25, period, 0.0), 1);
		assert_eq!(ear_flick_step(window + 0.35, period, 0.0), 0);
		assert_eq!(ear_flick_step(window + 0.05 - 1.0, period, 1.0), 1);
	}

	#[test]
	fn ear_angles_flourishes_override_ambient_flicks() {
		use ReactionFlourish::*;
		assert_eq!(ear_angles(0.0, AskEars, 0.1), DVec2::new(0.0, 16.0));
		assert_eq!(ear_angles(0.0, AskEars, 0.3).y, 0.0);
		assert_eq!(ear_angles(0.0, AskEars, 0.45).y, 16.0);
		assert_eq!(ear_angles(0.0, ErrorEars, 0.5), DVec2::new(-20.0, 20.0));
		let released = ear_angles(0.0, ErrorEars, 0.999);
		assert_eq!((released.x.abs(), released.y.abs()), (0.0, 0.0));
		assert_eq!(ear_angles(0.0, AttentionEars, 0.1).x, -12.0);
		assert_eq!(ear_angles(0.0, AttentionEars, 0.6).x, 0.0);
		let window = EAR_FLICK_LEFT_PERIOD - 0.42 + 0.05;
		assert_eq!(ear_angles(window, None, 0.0).x, -10.0);
		assert_eq!(ear_angles(0.0, None, 0.0).x, 0.0);
	}

	#[test]
	fn idle_tail_angle_thinking_metronome_sleep_and_plan_raise() {
		use ReactionFlourish::*;
		let metronome = idle_tail_angle(0.6, false, false, false, true, None, 0.0);
		assert!((metronome - 7.0).abs() < 1e-3);
		let asleep = idle_tail_angle(1.25, false, false, true, false, None, 0.0);
		assert!((asleep - 1.5).abs() < 1e-3);
		let raised = idle_tail_angle(0.6, false, false, false, true, PlanTail, 0.5);
		assert!((raised - 22.0).abs() < 1e-3);
		let dropped = idle_tail_angle(0.6, false, false, false, false, PlanTail, 1.0);
		assert!(dropped.abs() < 1e-3);
	}
}
