//! The scheduled stretch: it expands the window to a large square for a
//! moment and then restores it.

use super::ease::{clamp01, ease_in_out};

/// What a [`StretchSequence::sample`] asks of the shell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StretchFrame {
	/// The stretch pose begins this tick: show `PetPose::StretchDefault`
	/// with `stretch_pose_progress` 0.
	pub begin_pose:    bool,
	/// The sequence ended this tick: restore the window frame, resting
	/// height and sky room, and show `PetPose::Idle`.
	pub finished:      bool,
	/// The sequence runs (after this tick).
	pub in_progress:   bool,
	/// `RenderState::stretch_pose_progress`: 0.3 eased in, held, 0.3 eased
	/// out over the 3 s pose.
	pub pose_progress: f64,
	/// `HeatModel::stretching_target`: 1 while the green resting tint
	/// builds.
	pub heat_target:   f64,
}

/// The scheduled stretch.
///
/// On start the shell expands the window
/// ([`super::layout::WindowGeometry::expanded_sequence_frame`], resting
/// height = its height, sky room 0), cancels hunting, scroll and jump, ends
/// any lift drag, shows `PetPose::StretchDefault` and holds the pose release
/// for [`StretchSequence::RESTORE_DELAY`]. The pose envelope starts after
/// [`StretchSequence::POSE_DELAY`]; the window restores after
/// [`StretchSequence::RESTORE_DELAY`].
#[derive(Clone, Debug, Default)]
pub struct StretchSequence {
	/// Start of the running sequence.
	started_at:      Option<f64>,
	/// Start of the stretch pose envelope.
	pose_started_at: Option<f64>,
	/// The green resting tint builds until this time.
	heat_until:      f64,
}

impl StretchSequence {
	/// How long the green resting tint builds after the pose begins.
	pub const HEAT_DURATION: f64 = 2.1;
	/// Delay before the stretch pose begins, seconds.
	pub const POSE_DELAY: f64 = 0.4;
	/// Length of the stretch pose envelope.
	pub const POSE_DURATION: f64 = 3.0;
	/// Fraction of the envelope spent easing in (and out).
	pub const POSE_RAMP: f64 = 0.30;
	/// Delay before the window restores and the sequence ends.
	pub const RESTORE_DELAY: f64 = 3.6;

	/// Stretch pose envelope at `t` (0…1 across the pose): smoothstep in over
	/// the first 30 %, held, smoothstep out over the last 30 %.
	pub fn pose_envelope(t: f64) -> f64 {
		let t = clamp01(t);
		if t < Self::POSE_RAMP {
			ease_in_out(t / Self::POSE_RAMP)
		} else if t <= 1.0 - Self::POSE_RAMP {
			1.0
		} else {
			1.0 - ease_in_out((t - (1.0 - Self::POSE_RAMP)) / Self::POSE_RAMP)
		}
	}

	/// Whether the sequence runs.
	pub const fn in_progress(&self) -> bool {
		self.started_at.is_some()
	}

	/// Starts the sequence at `now` unless it already runs. Returns whether
	/// it started.
	pub const fn start(&mut self, now: f64) -> bool {
		if self.in_progress() {
			return false;
		}
		*self = Self { started_at: Some(now), pose_started_at: None, heat_until: 0.0 };
		true
	}

	/// Advances to `now`: fires the pose start and the restore when their
	/// time comes, and returns the envelope and tint target.
	pub fn sample(&mut self, now: f64) -> StretchFrame {
		let mut frame = StretchFrame::default();
		if let Some(started_at) = self.started_at {
			if self.pose_started_at.is_none() && now >= started_at + Self::POSE_DELAY {
				self.pose_started_at = Some(now);
				self.heat_until = now + Self::HEAT_DURATION;
				frame.begin_pose = true;
			}
			if now >= started_at + Self::RESTORE_DELAY {
				*self = Self::default();
				frame.begin_pose = false;
				frame.finished = true;
			}
		}
		frame.in_progress = self.in_progress();
		frame.pose_progress = self
			.pose_started_at
			.map_or_default(|at| Self::pose_envelope((now - at) / Self::POSE_DURATION));
		frame.heat_target = if now < self.heat_until { 1.0 } else { 0.0 };
		frame
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stretch_envelope_ramps_holds_and_ramps_out() {
		let mut stretch = StretchSequence::default();
		assert!(stretch.start(100.0));
		assert!(!stretch.start(100.1), "no restart while running");

		let before = stretch.sample(100.2);
		assert!(before.in_progress && !before.begin_pose);
		assert_eq!(before.pose_progress, 0.0);
		assert_eq!(before.heat_target, 0.0);

		let begin = stretch.sample(100.41);
		assert!(begin.begin_pose);
		assert_eq!(begin.heat_target, 1.0);
		assert_eq!(begin.pose_progress, 0.0);
		assert!(!stretch.sample(100.42).begin_pose, "the pose begins once");

		// 0.45 s into the 3 s pose = 15 %, half the ramp: smoothstep(0.5).
		assert!((stretch.sample(100.86).pose_progress - 0.5).abs() < 1e-9);
		assert_eq!(stretch.sample(101.91).pose_progress, 1.0);
		// 2.55 s in = 85 %, half way down.
		assert!((stretch.sample(102.96).pose_progress - 0.5).abs() < 1e-9);
		assert_eq!(stretch.sample(102.52).heat_target, 0.0, "tint target drops after 2.1 s");

		let end = stretch.sample(103.61);
		assert!(end.finished && !end.in_progress);
		assert_eq!(end.pose_progress, 0.0);
		assert!(!stretch.sample(103.7).finished);
	}

	#[test]
	fn a_stalled_tick_still_fires_both_stretch_events() {
		let mut stretch = StretchSequence::default();
		stretch.start(0.0);
		let end = stretch.sample(5.0);
		assert!(end.finished && !end.begin_pose);
	}
}
