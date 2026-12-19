//! Per-frame node transforms: cursor tracking, breathing, tail sway, ear
//! flicks, whiskers, blinking, kneading, the jump legs, the mochi stretch,
//! the stretch reminder pose, hunting and the purring face.

use std::f64::consts::PI;

use stencil_math::DVec2;
use tiny_skia::Transform;

use crate::{
	render::{
		path::{about, rotate_about, translate},
		rhythm::{
			BREATHE_STEPS, KNEAD_PERIOD, KNEAD_STEPS, TAIL_STEPS, blinking, breathe_phase, ear_angles,
			idle_tail_angle, phase, snap,
		},
		scene::{MotionClasses, SceneNode},
		stretch::{SEGMENT_COUNT, StretchMorph, segment_dx},
	},
	state::{PetPose, RenderState},
};

/// Hunting enlarges the pupils inside the sclera…
pub const HUNTING_PUPIL_SCALE: f64 = 1.33;
/// …and damps their tracking so they stay inside it.
pub const HUNTING_PUPIL_TRACKING_SCALE: f64 = 0.31;

/// How far into the hunting crouch the pet is, 0…1.
pub fn hunting_amount(state: &RenderState) -> f64 {
	if state.hunting {
		state.hunting_enter.clamp(0.0, 1.0)
	} else if state.hunting_return {
		1.0 - state.hunting_return_progress.clamp(0.0, 1.0)
	} else {
		0.0
	}
}

/// The stretch-reminder envelope, 0…1.
pub const fn stretch_pose_peak(state: &RenderState) -> f64 {
	state.stretch_pose_progress.clamp(0.0, 1.0)
}

/// The motion applied to `node` on top of its static transform.
pub(crate) fn dynamic_transform(
	node: &SceneNode,
	state: &RenderState,
	morph: Option<&StretchMorph>,
) -> Transform {
	let mut t = Transform::identity();
	let id = node.id.as_deref();
	let time = state.time;
	if state.pose == PetPose::Idle {
		let tracking = &state.tracking;
		if id == Some("body") {
			t = t.pre_translate(tracking.body.x as f32, tracking.body.y as f32);
		}
		if id == Some("face-js") {
			if state.purring {
				let bob = if phase(time, 1.1) >= 0.5 { 0.4 } else { 0.0 };
				t = t.pre_translate(
					state.purr_face_offset.x as f32,
					(state.purr_face_offset.y + bob) as f32,
				);
			} else {
				t = t.pre_translate(tracking.face.x as f32, tracking.face.y as f32);
			}
		}
		if id == Some("eyes-js") {
			t = t.pre_translate(tracking.eyes.x as f32, tracking.eyes.y as f32);
		}
		if node.motion.contains(MotionClasses::PUPIL)
			|| matches!(id, Some("pupil-left" | "pupil-right"))
		{
			let factor = if state.hunting {
				HUNTING_PUPIL_TRACKING_SCALE
			} else {
				1.0
			};
			let offset = translate(tracking.pupils.x * factor, tracking.pupils.y * factor);
			t = match node.rect(true).filter(|_| state.hunting) {
				Some(pupil) => t
					.post_concat(about(
						pupil.x + pupil.width / 2.0,
						pupil.y + pupil.height / 2.0,
						HUNTING_PUPIL_SCALE,
						HUNTING_PUPIL_SCALE,
						0.0,
					))
					.post_concat(offset),
				None => t.post_concat(offset),
			};
		}
	}
	if let Some(id) = id {
		if state.pose == PetPose::Idle
			&& state.knead_phase > 0.0
			&& let Some(knead) = knead_transform(
				id,
				snap(phase(time, KNEAD_PERIOD), KNEAD_STEPS) * KNEAD_PERIOD,
				snap(state.knead_phase, KNEAD_STEPS),
			) {
			t = t.post_concat(knead);
		}
		if state.pose == PetPose::JumpIng
			&& let Some(jump) = jump_leg_transform(id, time)
		{
			t = t.post_concat(jump);
		}
		if state.mochi_stretch_active
			&& state.pose == PetPose::StretchEnd
			&& let Some(stretch) = mochi_part_transform(id, node, state, morph)
		{
			t = t.post_concat(stretch);
		}
		if state.pose == PetPose::StretchDefault
			&& let Some(stretch) = stretch_reminder_transform(id, time, stretch_pose_peak(state))
		{
			t = t.post_concat(stretch);
		}
	}
	if node.motion.contains(MotionClasses::BREATHE) && !state.hunting && !state.hunting_return {
		let p = snap(breathe_phase(time), BREATHE_STEPS);
		t = t.post_concat(about(16.0, 22.0, 1.0 + 0.015 * p, 1.0 - 0.015 * p, 0.4 * p));
	}
	if node.motion.contains(MotionClasses::TAIL_SWAY) {
		let angle = idle_tail_angle(
			time,
			state.hunting,
			state.purring,
			state.sleeping,
			state.thinking,
			state.flourish,
			state.flourish_phase,
		);
		t = t.post_concat(rotate_about(snap(angle, TAIL_STEPS), 24.0, 31.0));
	}
	if node.motion.contains(MotionClasses::WHISKERS_FLEX) {
		if state.purring {
			let lift = if (time / 0.42 * 2.0 * PI).sin() > 0.0 {
				0.6
			} else {
				0.0
			};
			t = t.pre_translate(0.0, lift);
		} else if phase(time, 8.0) > 0.90 {
			t = t.post_concat(about(16.0, 16.0, 1.06, 1.0, 0.0));
		}
	}
	let ears = MotionClasses::EAR_TWITCH_LEFT.union(MotionClasses::EAR_TWITCH_RIGHT);
	if node.motion.intersects(ears) {
		let angles = ear_angles(time, state.flourish, state.flourish_phase);
		let is_left = node.motion.contains(MotionClasses::EAR_TWITCH_LEFT);
		let angle = if is_left { angles.x } else { angles.y };
		if angle != 0.0 {
			let pivot = if is_left {
				DVec2::new(8.0, 8.0)
			} else {
				DVec2::new(19.0, 9.0)
			};
			t = t.post_concat(rotate_about(angle, pivot.x, pivot.y));
		}
	}
	let blinks = MotionClasses::BLINK_LEFT.union(MotionClasses::BLINK_RIGHT);
	if node.motion.intersects(blinks) {
		let eye_center_x = if node.motion.contains(MotionClasses::BLINK_LEFT) {
			9.0
		} else {
			18.0
		};
		if state.purring {
			t = t.post_concat(about(eye_center_x, 12.5, 1.0, 0.24, 0.0));
		} else if blinking(time) {
			t = t.post_concat(about(eye_center_x, 12.5, 1.0, 0.1, 0.0));
		}
	}
	let hunting = hunting_amount(state);
	if hunting > 0.0 {
		if id == Some("face-js") {
			t = t.pre_translate(0.0, (11.0 * hunting) as f32);
		}
		if node.motion.contains(MotionClasses::HUNTING_BODY_GROW) {
			t = t.post_concat(about(16.0, 28.0, 1.0 + 0.2 * hunting, 1.0 + 0.2 * hunting, 0.0));
		}
		if node.motion.contains(MotionClasses::HUNTING_TAIL_RISE) {
			t = t.pre_translate(0.0, (-5.0 * hunting) as f32);
		}
	}
	t
}

fn mochi_part_transform(
	id: &str,
	node: &SceneNode,
	state: &RenderState,
	morph: Option<&StretchMorph>,
) -> Option<Transform> {
	let t = state.stretch_t.clamp(0.0, 1.0);
	let morph = morph?;
	if id == "tail" {
		return Some(translate(
			segment_dx(SEGMENT_COUNT - 1, state),
			(morph.tail_start_y - morph.tail_end_y) * (1.0 - t),
		));
	}
	if !matches!(id, "leg-fl" | "leg-fr" | "leg-rl" | "leg-rr") {
		return None;
	}
	let delta = node.number("data-stretch-y-delta");
	let segment = morph.segment_for(node.number("data-stretch-cy"));
	Some(translate(segment_dx(segment, state), delta * (1.0 - t)))
}

fn stretch_reminder_transform(id: &str, time: f64, progress: f64) -> Option<Transform> {
	if progress <= 0.0 {
		return None;
	}
	match id {
		"cat-content" => {
			if progress <= 0.95 {
				return None;
			}
			const OFFSETS: [DVec2; 12] = [
				DVec2::new(-0.4, 0.2),
				DVec2::new(0.3, -0.3),
				DVec2::new(-0.3, 0.3),
				DVec2::new(0.4, -0.2),
				DVec2::new(-0.2, 0.4),
				DVec2::new(0.3, 0.2),
				DVec2::new(-0.4, -0.1),
				DVec2::new(0.2, 0.3),
				DVec2::new(-0.3, -0.3),
				DVec2::new(0.4, 0.1),
				DVec2::new(-0.2, -0.4),
				DVec2::new(0.3, 0.3),
			];
			let index = ((time / 0.09).floor() as i64).rem_euclid(OFFSETS.len() as i64) as usize;
			let offset = OFFSETS[index];
			Some(translate(offset.x, offset.y))
		},
		"leg-fl" => {
			Some(stretch_front_leg_transform(DVec2::new(4.0, 8.7), DVec2::new(11.5, 22.0), progress))
		},
		"leg-fr" => {
			Some(stretch_front_leg_transform(DVec2::new(2.0, 9.7), DVec2::new(20.5, 22.0), progress))
		},
		"leg-rl" | "leg-rr" => Some(translate(7.0 * progress, -2.0 * progress)),
		"body" => Some(translate(5.0 * progress, progress)),
		"head-group" => Some(translate(5.0 * progress, 4.0 * progress)),
		"tail" => Some(
			rotate_about(-10.0 * progress, 39.0, 21.0)
				.pre_translate(progress as f32, (-2.0 * progress) as f32),
		),
		_ => None,
	}
}

fn stretch_front_leg_transform(translation: DVec2, origin: DVec2, progress: f64) -> Transform {
	let scale_y = 1.0 + (0.69 - 1.0) * progress;
	translate(translation.x * progress, translation.y * progress)
		.post_concat(rotate_about(51.0 * progress, origin.x, origin.y))
		.post_concat(about(origin.x, origin.y, 1.0, scale_y, 0.0))
}

fn jump_leg_transform(id: &str, time: f64) -> Option<Transform> {
	let (values, center, period): (&[f64], DVec2, f64) = match id {
		"leg-fl" => (&[98.0, 112.0, 98.0, 88.0, 98.0], DVec2::new(15.0, 26.0), 0.32),
		"leg-fr" => (&[-98.0, -112.0, -98.0, -88.0, -98.0], DVec2::new(25.0, 26.0), 0.32),
		"leg-rl" => (&[0.0, -7.0, 0.0, 6.0, 0.0], DVec2::new(14.0, 43.0), 0.42),
		"leg-rr" => (&[0.0, 7.0, 0.0, -6.0, 0.0], DVec2::new(26.0, 43.0), 0.42),
		_ => return None,
	};
	let p = phase(time, period) * (values.len() - 1) as f64;
	let i = (p.floor().max(0.0) as usize).min(values.len() - 2);
	let local = p - i as f64;
	let angle = values[i] + (values[i + 1] - values[i]) * local;
	Some(rotate_about(angle, center.x, center.y))
}

/// Whole-body kneading while an agent thinks: paws alternately tuck up and
/// press down (squashing about the paw's bottom edge), the torso arches
/// about the ground line and the head drops between the shoulders, rocking
/// toward the pressing paw. `intensity` eases every amplitude.
fn knead_transform(id: &str, time: f64, intensity: f64) -> Option<Transform> {
	let amp = intensity * intensity * (3.0 - 2.0 * intensity);
	let theta = phase(time, KNEAD_PERIOD) * 2.0 * PI;
	let pulse = theta.sin().abs();
	let lean = theta.sin() * amp;
	match id {
		"leg-fl" | "leg-fr" => {
			let left = id == "leg-fl";
			let outward = if left { -1.0 } else { 1.0 };
			let beat = if left { theta.sin() } else { -theta.sin() };
			let lift = beat.max(0.0);
			let press = (-beat).max(0.0);
			let travel = translate(
				outward * (0.7 * lift + 0.35 * press) * amp,
				(-1.4 * lift + 0.55 * press) * amp,
			);
			Some(travel.post_concat(about(
				if left { 11.0 } else { 18.0 },
				36.0,
				1.0 + 0.08 * press * amp,
				1.0 - 0.06 * press * amp,
				0.0,
			)))
		},
		"body" => Some(translate(0.5 * lean, 0.0).post_concat(about(
			14.0,
			34.0,
			1.0,
			1.0 + (0.04 + 0.04 * pulse) * amp,
			0.0,
		))),
		"face-js" => Some(translate(0.45 * lean, (0.8 + 0.4 * pulse) * amp)),
		_ => None,
	}
}
