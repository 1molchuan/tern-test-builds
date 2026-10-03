//! Allocation-free second-order state; a retained-node adapter drives it on
//! document time and reuses the existing pointer velocity estimator.

pub use stencil_ui::css::physics::FollowParams;
use stencil_ui::{
	NodeId, Ui,
	css::{Property, TransformFn, physics::FollowState},
};

use super::fling::VelocityTracker;

/// Acceleration-driven deformation: `s = gain * (ay - ax)`, clamped to
/// ±.15, then `scale(1+s, 1-s)`. It cannot invert or collapse either axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SquashStretch {
	gain: f64,
}

impl SquashStretch {
	/// Gain in seconds²/px; 0 disables squash, `.00002` is a useful start.
	pub fn new(gain: f64) -> Self {
		assert!(gain.is_finite() && gain >= 0.0);
		Self { gain }
	}

	/// Scale factors from acceleration in px/s².
	pub fn scale(self, acceleration: [f64; 2]) -> [f64; 2] {
		let s = ((acceleration[1] - acceleration[0]) * self.gain).clamp(-0.15, 0.15);
		[1.0 + s, 1.0 - s]
	}
}

/// State returned from a follow update; useful when composing a highlight,
/// material, or custom painter rather than using the built-in transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowSample {
	/// Position in CSS px.
	pub position:     [f64; 2],
	/// Velocity in CSS px/s.
	pub velocity:     [f64; 2],
	/// Acceleration in CSS px/s².
	pub acceleration: [f64; 2],
	/// Bounded squash/stretch factors (identity without squash).
	pub scale:        [f64; 2],
}

/// Two-axis follow retaining position and velocity through every retarget.
/// `advance` solves a linearly moving input analytically, using the same
/// [`stencil_ui::css::physics::SpringParams`] as gesture release and CSS.
/// `apply` connects it to a real node; call it from the app's document tick.
#[derive(Clone, Debug)]
pub struct Follow {
	state:   FollowState,
	last:    Option<f64>,
	tracker: VelocityTracker,
	applied: Option<(NodeId, FollowSample)>,
}

impl Follow {
	/// Starts at rest at a position. Updating the target never resets it.
	pub fn new(params: FollowParams, position: [f64; 2]) -> Self {
		Self {
			state:   FollowState::new(params, position),
			last:    None,
			tracker: VelocityTracker::default(),
			applied: None,
		}
	}

	/// Reads position, velocity and acceleration without advancing time.
	pub fn sample(&self, squash: SquashStretch) -> FollowSample {
		FollowSample {
			position:     self.state.position,
			velocity:     self.state.velocity,
			acceleration: self.state.acceleration,
			scale:        self.state.scale(squash.gain, 0.15),
		}
	}

	/// Advances `dt` seconds with an input moving at `velocity`, ending at
	/// `target`. A stationary input is velocity zero. Exact for linear input
	/// in all damping regimes; splitting an interval gives the same result.
	/// Zero/negative/nonfinite dt leaves state untouched. Invalid input is
	/// ignored, preventing a corrupt pointer sample from poisoning the state.
	pub fn advance(&mut self, target: [f64; 2], velocity: [f64; 2], dt: f64) {
		self.state.advance(target, velocity, dt);
	}

	/// Drives a node's transform from document time (ms), requesting another
	/// document wake while moving. Call again from the app's tick with its
	/// current target. Owns only `transform`, never layout or other styles.
	/// Reduced motion immediately adopts the target and clears velocity and
	/// deformation. Removed nodes neither update styles nor request wakeups.
	pub fn apply<A>(
		&mut self,
		ui: &mut Ui<A>,
		node: NodeId,
		target: [f64; 2],
		squash: SquashStretch,
	) -> FollowSample {
		if !ui.contains(node) || !target.iter().all(|v| v.is_finite()) {
			return self.sample(squash);
		}
		let now = ui.now;
		let dt = self
			.last
			.map_or(0.0, |last| ((now - last) / 1000.0).max(0.0));
		self.last = Some(now);
		if ui.reduced_motion {
			self.state.snap(target);
			self.tracker.reset();
		} else {
			self.tracker.add(now, target[0], target[1]);
			let (vx, vy) = self.tracker.velocity(now);
			self.advance(target, [vx, vy], dt);
		}
		let moving = !self.state.is_settled(target);
		if !moving {
			self.state.snap(target);
		} else {
			ui.wake_at(now + 1000.0 / 120.0);
		}
		let sample = self.sample(squash);
		if self.applied == Some((node, sample)) {
			return sample;
		}
		self.applied = Some((node, sample));
		ui.style(node).set(
			Property::Transform,
			vec![
				TransformFn::translate(sample.position[0] as f32, sample.position[1] as f32),
				TransformFn::Scale(sample.scale[0] as f32, sample.scale[1] as f32, 1.0),
			],
		);
		sample
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn linear_input_is_independent_of_integration_dt() {
		for damping in [0.4, 1.0, 1.5] {
			let params = FollowParams::new(3.0, damping, -0.2);
			let mut whole = Follow::new(params, [0.0; 2]);
			whole.advance([120.0, -60.0], [120.0, -60.0], 1.0);
			let mut split = Follow::new(params, [0.0; 2]);
			for i in 1..=120 {
				split.advance([f64::from(i), -f64::from(i) / 2.0], [120.0, -60.0], 1.0 / 120.0);
			}
			for axis in 0..2 {
				assert!((whole.state.position[axis] - split.state.position[axis]).abs() < 1e-9);
				assert!((whole.state.velocity[axis] - split.state.velocity[axis]).abs() < 1e-9);
			}
		}
	}

	#[test]
	fn retarget_keeps_velocity_and_long_frames_stay_finite() {
		let mut follow = Follow::new(FollowParams::default(), [0.0; 2]);
		follow.advance([100.0, 0.0], [0.0; 2], 0.03);
		let before = follow.sample(SquashStretch::default());
		follow.advance([-100.0, 0.0], [0.0; 2], 0.0);
		assert_eq!(before, follow.sample(SquashStretch::default()));
		follow.advance([-100.0, 0.0], [0.0; 2], 1e-9);
		assert!((follow.state.velocity[0] - before.velocity[0]).abs() < 0.001);
		follow.advance([-100.0, 0.0], [0.0; 2], 100.0);
		assert_eq!(follow.state.position[0], -100.0);
		assert_eq!(follow.state.velocity[0], 0.0);
	}

	#[test]
	fn squash_is_bounded_signed_and_restores_identity() {
		let squash = SquashStretch::new(0.001);
		assert_eq!(squash.scale([0.0; 2]), [1.0; 2]);
		assert_eq!(squash.scale([0.0, 10000.0]), [1.15, 0.85]);
		assert_eq!(squash.scale([10000.0, 0.0]), [0.85, 1.15]);
	}

	#[test]
	fn reduced_motion_reaches_target_without_residual_squash() {
		let mut ui = Ui::<()>::new();
		let node = ui.create(stencil_ui::Tag::Div);
		let mut follow = Follow::new(FollowParams::default(), [0.0; 2]);
		follow.advance([100.0, 0.0], [0.0; 2], 0.03);
		ui.reduced_motion = true;
		let s = follow.apply(&mut ui, node, [75.0, 15.0], SquashStretch::new(0.001));
		assert_eq!(s.position, [75.0, 15.0]);
		assert_eq!(s.velocity, [0.0; 2]);
		assert_eq!(s.scale, [1.0; 2]);
	}
}
