//! The orbit camera of the 3D viewer.
//!
//! A Y-up turntable around a target that frames a model's [`Bounds`], with
//! inertia after a drag (a fling) and a spring flight back home. A file's
//! [`Viewpoint`] that is rolled or looks straight up or down turns the
//! turntable's axis to its own up instead, so its home pose is exact and
//! orbiting keeps its up on screen.
//!
//! Right-handed, Y up, glam matrices, wgpu clip space (z in 0..=1). Zoom is
//! relative to the home distance: fitted to the bounds through the narrower
//! field of view, so a resize keeps the model framed, or the file's own
//! [`Viewpoint`] (its field of view spans the narrower axis, like a VRML
//! browser). Times are milliseconds on the caller's clock (the document
//! time).

use std::f32::consts::{PI, TAU};

use glam::{
	Mat4, Quat, Vec2, Vec3,
	camera::rh::{proj::directx::perspective, view::look_at_mat4},
};

use crate::{Bounds, Viewpoint};

/// Vertical field of view.
const FOVY: f32 = 35.0 * PI / 180.0;
/// Yaw of the home pose: from the front-right.
const HOME_YAW: f32 = 35.0 * PI / 180.0;
/// Pitch of the home pose: from above.
const HOME_PITCH: f32 = 25.0 * PI / 180.0;
/// Pitch stops short of the poles, where yaw would degenerate.
const PITCH_LIMIT: f32 = 89.0 * PI / 180.0;
/// Zoom range, relative to the fitted distance.
const ZOOM_RANGE: (f32, f32) = (0.1, 50.0);
/// Rotation per CSS px dragged (a 400 px drag turns ≈ 180°).
const RADIANS_PER_PX: f32 = 0.008;
/// Room around the bounding sphere when fitting.
const FIT_MARGIN: f32 = 1.08;
/// Time constant of a fling's exponential decay, seconds.
const FLING_TAU: f32 = 0.4;
/// Release speed (px/s) below which a drag does not fling.
const FLING_START: f32 = 50.0;
/// Speed (px/s) at which a fling stops.
const FLING_STOP: f32 = 15.0;
/// Angular frequency of the critically damped flight home, 1/s: it settles
/// (within 0.1 %) in ≈ 0.38 s.
const FLIGHT_OMEGA: f32 = 24.0;
/// Remaining fraction at which a flight lands.
const FLIGHT_DONE: f32 = 1e-3;
/// A viewpoint's target sits at the bounds center's depth along its view
/// unless that is closer than this fraction of the radius.
const MIN_TARGET_DEPTH: f32 = 0.05;
/// How far a viewpoint's up may be from the level up of its view before it
/// counts as rolled.
const ROLL_TOLERANCE: f32 = 1e-3;

/// How the field of view and the zoom-1 distance follow the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lens {
	/// A fixed vertical field of view; the distance fits the bounds in the
	/// narrower one.
	Fit,
	/// A file's viewpoint: `fov` spans the narrower axis, and zoom 1 is
	/// `distance` from the target.
	Author {
		/// Field of view across the narrower axis, radians.
		fov:      f32,
		/// Eye distance at zoom 1.
		distance: f32,
	},
}

/// Where the camera is: angles around the target (in the turntable's frame,
/// whose Y is the orbit's axis), the target and the zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
	/// Rotation around the turntable axis (Y), radians; 0 looks from +Z.
	yaw:    f32,
	/// Elevation, radians; positive looks from above.
	pitch:  f32,
	/// The point looked at.
	target: Vec3,
	/// Distance divisor relative to the fitted distance (1 = fitted).
	zoom:   f32,
}

impl Pose {
	/// The home pose around `target`.
	const fn home(target: Vec3) -> Self {
		Self { yaw: HOME_YAW, pitch: HOME_PITCH, target, zoom: 1.0 }
	}

	/// Unit vector from the target toward the eye.
	fn direction(&self) -> Vec3 {
		let (sy, cy) = self.yaw.sin_cos();
		let (sp, cp) = self.pitch.sin_cos();
		Vec3::new(cp * sy, sp, cp * cy)
	}

	/// The eye's unit up vector: level (no roll), defined at the poles too.
	fn up(&self) -> Vec3 {
		let (sy, cy) = self.yaw.sin_cos();
		let (sp, cp) = self.pitch.sin_cos();
		Vec3::new(-sp * sy, cp, -sp * cy)
	}

	/// The pose `s` of the way from `self` to `to` (yaw the short way round,
	/// zoom in log space).
	fn lerp(&self, to: &Self, s: f32) -> Self {
		Self {
			yaw:    wrap(self.yaw + wrap(to.yaw - self.yaw) * s),
			pitch:  self.pitch + (to.pitch - self.pitch) * s,
			target: self.target.lerp(to.target, s),
			zoom:   (self.zoom.ln() + (to.zoom.ln() - self.zoom.ln()) * s).exp(),
		}
	}
}

/// `angle` in −π..=π.
fn wrap(angle: f32) -> f32 {
	let a = (angle + PI).rem_euclid(TAU) - PI;
	if a.is_finite() { a } else { 0.0 }
}

/// A fling in progress.
#[derive(Clone, Copy, Debug)]
struct Spin {
	/// Current drag-equivalent velocity, px/s.
	velocity: Vec2,
	/// Clock of the last step, ms.
	last:     f64,
}

/// A flight home in progress.
#[derive(Clone, Copy, Debug)]
struct Flight {
	/// The pose it left from.
	from:  Pose,
	/// Clock at departure, ms.
	start: f64,
}

/// A turntable camera around a target, framing a model's bounds; inertia
/// after a drag, spring flights home. The kit's model stage owns one per
/// viewer and feeds it pointer input.
#[derive(Clone, Debug)]
pub struct Orbit {
	/// The current pose.
	pose:    Pose,
	/// The pose [`Orbit::frame`] set.
	home:    Pose,
	/// World from turntable space: identity (the axis is world Y), or the
	/// rotation taking Y to a rolled or vertical viewpoint's up.
	axis:    Quat,
	/// Center of the framed bounds (for the depth range).
	center:  Vec3,
	/// Radius of the framed bounds (positive).
	radius:  f32,
	/// Field of view and home distance.
	lens:    Lens,
	/// Moved by the user since home.
	touched: bool,
	/// A fling in progress.
	spin:    Option<Spin>,
	/// A flight home in progress.
	flight:  Option<Flight>,
}

/// The transforms one frame draws with, from [`Orbit::matrices`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrices {
	/// Object → eye space (rigid): lighting is computed there.
	pub view: Mat4,
	/// Object → clip space (wgpu: z in 0..=1).
	pub clip: Mat4,
}

impl Default for Orbit {
	fn default() -> Self {
		Self::new()
	}
}

impl Orbit {
	/// A camera at home around the unit sphere at the origin, before any
	/// model is framed.
	pub const fn new() -> Self {
		let home = Pose::home(Vec3::ZERO);
		Self {
			pose: home,
			home,
			axis: Quat::IDENTITY,
			center: Vec3::ZERO,
			radius: 1.0,
			lens: Lens::Fit,
			touched: false,
			spin: None,
			flight: None,
		}
	}

	/// Frames `bounds` as the home pose: the file's `viewpoint` when it has
	/// one (eye at its position, looking along its direction with its up,
	/// its field of view across the narrower viewport axis, orbiting a target
	/// on its view ray at the bounds center's depth; a rolled or vertical one
	/// turns the turntable about its up), else a ¾ view (yaw 35°, pitch 25°,
	/// from above-front-right, about world Y) fitting the bounds. Untouched:
	/// jumps there (a streamed model stays framed as it grows). Touched: only
	/// home changes. Degenerate bounds (a single point) frame a unit sphere
	/// around it.
	pub fn frame(&mut self, bounds: Bounds, viewpoint: Option<&Viewpoint>) {
		let center = Vec3::from(bounds.center());
		let center = if center.is_finite() {
			center
		} else {
			Vec3::ZERO
		};
		let radius = bounds.radius();
		self.center = center;
		self.radius = if radius.is_finite() && radius > 0.0 {
			radius
		} else {
			1.0
		};
		(self.home, self.lens, self.axis) = match viewpoint.and_then(|v| self.author(v)) {
			Some(author) => author,
			None => (Pose::home(center), Lens::Fit, Quat::IDENTITY),
		};
		if !self.touched && self.flight.is_none() {
			self.pose = self.home;
		}
	}

	/// The home pose, lens and turntable axis reproducing `viewpoint` around
	/// the framed bounds; None when it is degenerate. A level viewpoint (its
	/// up the level up of its view, within the pitch limit) orbits world Y;
	/// a rolled or vertical one orbits its own up, where its view is level.
	/// An up that is missing or along the view counts as level.
	fn author(&self, viewpoint: &Viewpoint) -> Option<(Pose, Lens, Quat)> {
		let position = Vec3::from(viewpoint.position);
		let direction = Vec3::from(viewpoint.direction).normalize_or_zero();
		if !position.is_finite() || direction == Vec3::ZERO {
			return None;
		}
		let fov = viewpoint.fov;
		let fov = if fov > 0.0 && fov < PI {
			fov
		} else {
			std::f32::consts::FRAC_PI_4
		};
		let to_center = self.center - position;
		let depth = to_center.dot(direction);
		let depth = if depth > MIN_TARGET_DEPTH * self.radius {
			depth
		} else {
			to_center.length()
		};
		let depth = if depth.is_finite() && depth > 0.0 {
			depth
		} else {
			self.radius
		};
		let back = -direction;
		let up = Vec3::from(viewpoint.up);
		let up = if up.is_finite() {
			(up - direction * up.dot(direction)).normalize_or_zero()
		} else {
			Vec3::ZERO
		};
		let target = position + direction * depth;
		let level = Pose {
			yaw: back.x.atan2(back.z),
			pitch: back.y.clamp(-1.0, 1.0).asin(),
			target,
			zoom: 1.0,
		};
		let rolled = up != Vec3::ZERO
			&& (level.pitch.abs() > PITCH_LIMIT || level.up().distance(up) > ROLL_TOLERANCE);
		let (pose, axis) = if rolled {
			// In the frame whose Y is the viewpoint's up the view is level.
			let axis = Quat::from_rotation_arc(Vec3::Y, up);
			let back = axis.inverse() * back;
			let pose =
				Pose { yaw: back.x.atan2(back.z), pitch: back.y.clamp(-1.0, 1.0).asin(), ..level };
			(pose, axis)
		} else {
			let pitch = level.pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
			(Pose { pitch, ..level }, Quat::IDENTITY)
		};
		target
			.is_finite()
			.then_some((pose, Lens::Author { fov, distance: depth }, axis))
	}

	/// Whether the user moved the camera since it was last home; the stage
	/// offers a reset while it is.
	pub const fn touched(&self) -> bool {
		self.touched
	}

	/// Orbits by a drag of `delta` CSS px: right turns the model right
	/// (around the turntable axis), down tilts its top toward the viewer;
	/// pitch stops short of the poles.
	pub fn rotate(&mut self, delta: [f32; 2]) {
		if self.turn(Vec2::from(delta)) {
			self.touched = true;
			self.flight = None;
		}
	}

	/// Turns by `delta` px without touching the motion state; false when the
	/// delta is not finite.
	fn turn(&mut self, delta: Vec2) -> bool {
		if !delta.is_finite() {
			return false;
		}
		self.pose.yaw = wrap(self.pose.yaw - delta.x * RADIANS_PER_PX);
		self.pose.pitch =
			(self.pose.pitch + delta.y * RADIANS_PER_PX).clamp(-PITCH_LIMIT, PITCH_LIMIT);
		true
	}

	/// Pans by a drag of `delta` px in a `view`-px viewport: the target moves
	/// in the eye's plane so the model follows the pointer at the target's
	/// depth.
	pub fn pan(&mut self, delta: [f32; 2], view: [f32; 2]) {
		let delta = Vec2::from(delta);
		let [w, h] = view;
		if !(delta.is_finite() && w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
			return;
		}
		let distance = self.distance(w / h);
		let per_px = 2.0 * distance * (self.fovy(w / h) * 0.5).tan() / h;
		let (right, up, _) = self.basis();
		self.pose.target += (up * delta.y - right * delta.x) * per_px;
		self.touched = true;
		self.flight = None;
	}

	/// Zooms by `factor` (> 1 closer), within 0.1..=50 times the fitted
	/// distance.
	pub fn zoom(&mut self, factor: f32) {
		if !(factor > 0.0 && factor.is_finite()) {
			return;
		}
		self.pose.zoom = (self.pose.zoom * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
		self.touched = true;
		self.flight = None;
	}

	/// Keeps orbiting after a drag released at `velocity` px/s at `now` ms,
	/// decaying exponentially; a slow release just stops.
	pub fn fling(&mut self, velocity: [f32; 2], now: f64) {
		let velocity = Vec2::from(velocity);
		self.flight = None;
		self.spin = (velocity.is_finite() && velocity.length() >= FLING_START)
			.then_some(Spin { velocity, last: now });
		if self.spin.is_some() {
			self.touched = true;
		}
	}

	/// Returns home: a critically damped flight (≈ 0.35 s) starting at `now`
	/// ms, or a jump when `instant` (reduced motion). Untouched once there.
	pub fn home(&mut self, now: f64, instant: bool) {
		self.spin = None;
		if instant || self.pose == self.home {
			self.pose = self.home;
			self.flight = None;
			self.touched = false;
		} else {
			self.flight = Some(Flight { from: self.pose, start: now });
		}
	}

	/// Ends a fling or flight where it is (a new drag grabbed the model).
	pub const fn stop(&mut self) {
		self.spin = None;
		self.flight = None;
	}

	/// Advances a fling or flight to `now` ms; true while still moving (the
	/// stage keeps requesting frames).
	pub fn tick(&mut self, now: f64) -> bool {
		if let Some(flight) = self.flight {
			let t = ((now - flight.start) / 1000.0).max(0.0) as f32;
			let x = FLIGHT_OMEGA * t;
			let remaining = (1.0 + x) * (-x).exp();
			if remaining < FLIGHT_DONE || !remaining.is_finite() {
				self.pose = self.home;
				self.flight = None;
				self.touched = false;
				return false;
			}
			self.pose = flight.from.lerp(&self.home, 1.0 - remaining);
			return true;
		}
		let Some(spin) = &mut self.spin else {
			return false;
		};
		let dt = ((now - spin.last) / 1000.0).max(0.0) as f32;
		spin.last = now;
		let decay = (-dt / FLING_TAU).exp();
		let travel = spin.velocity * FLING_TAU * (1.0 - decay);
		spin.velocity *= decay;
		let stopped = spin.velocity.length() < FLING_STOP;
		self.turn(travel);
		if stopped {
			self.spin = None;
		}
		!stopped
	}

	/// View (object → eye, rigid) and clip (object → clip) matrices for a
	/// viewport of `aspect` (w / h): the fit distance uses the narrower field
	/// of view (a viewpoint's field of view spans the narrower axis), so the
	/// model stays framed through resizes. The depth range follows the
	/// bounds, so zooming inside the model still works.
	pub fn matrices(&self, aspect: f32) -> Matrices {
		let aspect = if aspect.is_finite() && aspect > 0.0 {
			aspect
		} else {
			1.0
		};
		let distance = self.distance(aspect);
		let (_, up, forward) = self.basis();
		let eye = self.pose.target - forward * distance;
		let view = look_at_mat4(eye, self.pose.target, up);
		let depth = (self.center - eye).dot(forward);
		let near = (depth - 2.0 * self.radius).max(self.radius * 1e-3);
		let far = (depth + 2.0 * self.radius).max(near + self.radius);
		let clip = perspective(self.fovy(aspect), aspect, near, far) * view;
		Matrices { view, clip }
	}

	/// Vertical field of view for a viewport of `aspect`.
	fn fovy(&self, aspect: f32) -> f32 {
		match self.lens {
			Lens::Fit => FOVY,
			Lens::Author { fov, .. } if aspect >= 1.0 => fov,
			Lens::Author { fov, .. } => 2.0 * ((fov * 0.5).tan() / aspect).atan(),
		}
	}

	/// Eye distance from the target for a viewport of `aspect`.
	fn distance(&self, aspect: f32) -> f32 {
		match self.lens {
			Lens::Fit => {
				let vertical = FOVY * 0.5;
				let horizontal = ((FOVY * 0.5).tan() * aspect).atan();
				let half = vertical.min(horizontal);
				self.radius * FIT_MARGIN / half.sin() / self.pose.zoom
			},
			Lens::Author { distance, .. } => distance / self.pose.zoom,
		}
	}

	/// The eye's right, up and forward unit vectors in world space.
	fn basis(&self) -> (Vec3, Vec3, Vec3) {
		let forward = -(self.axis * self.pose.direction());
		let up = self.axis * self.pose.up();
		let right = forward.cross(up).normalize_or(Vec3::X);
		(right, up, forward)
	}
}

#[cfg(test)]
mod tests {
	use glam::Vec4;

	use super::*;

	fn bounds() -> Bounds {
		Bounds { min: [-1.0, -2.0, -0.5], max: [3.0, 1.0, 4.0] }
	}

	fn corners(b: Bounds) -> impl Iterator<Item = Vec3> {
		(0..8).map(move |i| {
			Vec3::new(
				if i & 1 == 0 { b.min[0] } else { b.max[0] },
				if i & 2 == 0 { b.min[1] } else { b.max[1] },
				if i & 4 == 0 { b.min[2] } else { b.max[2] },
			)
		})
	}

	/// `p` in normalized device coordinates.
	fn ndc(clip: Mat4, p: Vec3) -> Vec3 {
		let c: Vec4 = clip * p.extend(1.0);
		assert!(c.w > 0.0, "{p} behind the eye");
		c.truncate() / c.w
	}

	/// `p` in viewport px (y down).
	fn px(clip: Mat4, p: Vec3, view: [f32; 2]) -> Vec2 {
		let n = ndc(clip, p);
		Vec2::new(f32::midpoint(n.x, 1.0) * view[0], f32::midpoint(1.0, -n.y) * view[1])
	}

	fn inside(clip: Mat4, b: Bounds) {
		for p in corners(b) {
			let n = ndc(clip, p);
			assert!(n.x.abs() <= 1.0 && n.y.abs() <= 1.0, "{p} at {n}");
			assert!((0.0..=1.0).contains(&n.z), "{p} depth {n}");
		}
	}

	#[test]
	fn frame_keeps_bounds_in_clip_volume() {
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), None);
		for aspect in [0.5, 1.0, 2.0] {
			inside(orbit.matrices(aspect).clip, bounds());
		}
		// From any angle.
		orbit.rotate([300.0, -100.0]);
		for aspect in [0.5, 1.0, 2.0] {
			inside(orbit.matrices(aspect).clip, bounds());
		}
	}

	#[test]
	fn frame_follows_until_touched() {
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), None);
		assert_eq!(orbit.pose.target, Vec3::from(bounds().center()));
		orbit.zoom(2.0);
		assert!(orbit.touched());
		let before = orbit.pose;
		orbit.frame(Bounds { min: [10.0; 3], max: [12.0; 3] }, None);
		assert_eq!(orbit.pose, before, "a touched camera stays");
		assert_eq!(orbit.home.target, Vec3::splat(11.0));
	}

	#[test]
	fn rotate_moves_the_eye_not_the_target() {
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), None);
		let target = orbit.pose.target;
		let before = orbit.matrices(1.0);
		orbit.rotate([40.0, 25.0]);
		assert!(orbit.touched());
		assert_eq!(orbit.pose.target, target);
		assert_ne!(orbit.matrices(1.0).view, before.view);
		// The target stays at the center of the view.
		let c = ndc(orbit.matrices(1.0).clip, target);
		assert!(c.x.abs() < 1e-5 && c.y.abs() < 1e-5);
		orbit.rotate([0.0, 1e6]);
		assert_eq!(orbit.pose.pitch, PITCH_LIMIT);
		orbit.rotate([0.0, -1e6]);
		assert_eq!(orbit.pose.pitch, -PITCH_LIMIT);
		assert!(orbit.matrices(1.0).clip.is_finite());
		orbit.rotate([f32::NAN, 0.0]);
		assert!(orbit.pose.yaw.is_finite());
	}

	#[test]
	fn pan_moves_in_the_view_plane_with_the_pointer() {
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), None);
		orbit.rotate([30.0, 10.0]);
		let view = [800.0, 500.0];
		let before = orbit.matrices(view[0] / view[1]);
		let target = orbit.pose.target;
		let (_, _, forward) = orbit.basis();
		orbit.pan([50.0, -20.0], view);
		let moved = orbit.pose.target - target;
		assert!(moved.length() > 0.0);
		assert!(moved.dot(forward).abs() < 1e-5 * moved.length());
		// The point at the old target follows the pointer.
		let after = orbit.matrices(view[0] / view[1]);
		let shift = px(after.clip, target, view) - px(before.clip, target, view);
		assert!((shift - Vec2::new(50.0, -20.0)).length() < 0.05, "{shift}");
		orbit.pan([1.0, 1.0], [0.0, 100.0]);
		assert!(orbit.pose.target.is_finite());
	}

	#[test]
	fn zoom_clamps() {
		let mut orbit = Orbit::new();
		orbit.zoom(2.0);
		assert_eq!(orbit.pose.zoom, 2.0);
		orbit.zoom(1e9);
		assert_eq!(orbit.pose.zoom, ZOOM_RANGE.1);
		orbit.zoom(1e-12);
		assert_eq!(orbit.pose.zoom, ZOOM_RANGE.0);
		for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
			orbit.zoom(bad);
			assert_eq!(orbit.pose.zoom, ZOOM_RANGE.0);
		}
		// Zoomed all the way in, the near plane stays in front of the eye.
		orbit.frame(bounds(), None);
		orbit.zoom(1e9);
		assert!(orbit.matrices(1.0).clip.is_finite());
	}

	#[test]
	fn fling_decays_to_a_stop() {
		let mut orbit = Orbit::new();
		orbit.fling([2000.0, 0.0], 0.0);
		let yaw = orbit.pose.yaw;
		let mut now = 0.0;
		let mut frames = 0;
		while orbit.tick(now) {
			now += 16.0;
			frames += 1;
			assert!(frames < 1000, "never stopped");
		}
		assert!(frames > 10);
		assert_ne!(orbit.pose.yaw, yaw);
		assert!(!orbit.tick(now + 16.0));
		// Spin travel ≈ v·τ px.
		let turned = wrap(yaw - orbit.pose.yaw);
		let expected = (2000.0 * FLING_TAU * RADIANS_PER_PX) % TAU;
		assert!((wrap(turned - expected)).abs() < 0.1, "{turned} vs {expected}");
		// A slow release does not spin.
		orbit.fling([10.0, 0.0], now);
		assert!(!orbit.tick(now + 16.0));
		// Stop ends a fling.
		orbit.fling([2000.0, 0.0], now);
		orbit.stop();
		assert!(!orbit.tick(now + 16.0));
	}

	#[test]
	fn home_flight_converges() {
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), None);
		let home = orbit.home;
		orbit.rotate([500.0, 80.0]);
		orbit.pan([100.0, 40.0], [600.0, 400.0]);
		orbit.zoom(8.0);
		assert!(orbit.touched());
		orbit.home(1000.0, false);
		assert!(orbit.tick(1000.0));
		assert!(orbit.touched(), "touched until it lands");
		let mut now = 1000.0;
		while orbit.tick(now) {
			now += 16.0;
			assert!(now < 2000.0, "flight never landed");
		}
		assert!(now - 1000.0 <= 450.0, "landed after {} ms", now - 1000.0);
		assert_eq!(orbit.pose, home);
		assert!(!orbit.touched());
		// Mid-flight the pose is between, and a reframe retargets the flight.
		orbit.rotate([200.0, 0.0]);
		orbit.home(0.0, false);
		orbit.tick(100.0);
		assert_ne!(orbit.pose, orbit.home);
		orbit.frame(Bounds { min: [5.0; 3], max: [7.0; 3] }, None);
		while orbit.tick(now) {
			now += 16.0;
		}
		assert_eq!(orbit.pose.target, Vec3::splat(6.0));
		// Instant.
		orbit.zoom(3.0);
		orbit.home(0.0, true);
		assert!(!orbit.touched());
		assert_eq!(orbit.pose, orbit.home);
		assert!(!orbit.tick(1.0));
	}

	#[test]
	fn degenerate_bounds_give_finite_matrices() {
		let mut orbit = Orbit::new();
		for b in [
			Bounds { min: [1.0, 2.0, 3.0], max: [1.0, 2.0, 3.0] },
			Bounds { min: [f32::NAN; 3], max: [f32::NAN; 3] },
			Bounds { min: [0.0; 3], max: [0.0, 0.0, 1e-30] },
		] {
			orbit.frame(b, None);
			for aspect in [0.0, -1.0, f32::NAN, 0.5, 1.0, 3.0] {
				let m = orbit.matrices(aspect);
				assert!(m.view.is_finite() && m.clip.is_finite(), "{b:?} at {aspect}");
			}
		}
		let m = Orbit::new().matrices(1.0);
		assert!(m.clip.is_finite());
		// Degenerate viewpoints too.
		for v in [
			Viewpoint {
				position:  [0.0; 3],
				direction: [0.0; 3],
				up:        [0.0; 3],
				fov:       0.0,
				ortho:     None,
			},
			Viewpoint {
				position:  [f32::NAN; 3],
				direction: [0.0, 0.0, -1.0],
				up:        [0.0; 3],
				fov:       1.0,
				ortho:     None,
			},
			Viewpoint {
				position:  [1.0, 2.0, 3.0],
				direction: [0.0, 1.0, 0.0],
				up:        [0.0; 3],
				fov:       9.0,
				ortho:     None,
			},
			Viewpoint {
				position:  [1.0, 2.0, 3.0],
				direction: [0.0, 0.0, -1.0],
				up:        [0.0; 3],
				fov:       1.0,
				ortho:     None,
			},
		] {
			for b in [bounds(), Bounds { min: [1.0, 2.0, 3.0], max: [1.0, 2.0, 3.0] }] {
				orbit.frame(b, Some(&v));
				for aspect in [0.0, f32::NAN, 0.5, 2.0] {
					let m = orbit.matrices(aspect);
					assert!(m.view.is_finite() && m.clip.is_finite(), "{v:?} {b:?} at {aspect}");
				}
			}
		}
	}

	/// A viewpoint looking down at the bounds from the front-left, rolled
	/// out (up has no sideways component).
	fn viewpoint() -> Viewpoint {
		let direction = Vec3::new(0.4, -0.3, -1.0).normalize();
		let right = direction.cross(Vec3::Y).normalize();
		Viewpoint {
			position:  [-1.0, 3.0, 9.0],
			direction: direction.to_array(),
			up:        right.cross(direction).to_array(),
			fov:       0.6,
			ortho:     None,
		}
	}

	#[test]
	fn frame_reproduces_a_viewpoint() {
		let v = viewpoint();
		let (position, direction, up) =
			(Vec3::from(v.position), Vec3::from(v.direction), Vec3::from(v.up));
		let right = direction.cross(up);
		let half = (v.fov * 0.5).tan();
		let mut orbit = Orbit::new();
		orbit.frame(bounds(), Some(&v));
		assert!(!orbit.touched());
		for aspect in [0.5, 2.0] {
			let m = orbit.matrices(aspect);
			// The eye is at the viewpoint: its position is the view origin.
			assert!(m.view.transform_point3(position).length() < 1e-4);
			for d in [1.0, 6.0, 40.0] {
				let center = ndc(m.clip, position + direction * d);
				assert!(center.x.abs() < 1e-4 && center.y.abs() < 1e-4, "{center} at {aspect}");
				// The field of view spans the narrower axis.
				if aspect < 1.0 {
					let edge = ndc(m.clip, position + (direction + right * half) * d);
					assert!((edge.x - 1.0).abs() < 1e-4 && edge.y.abs() < 1e-4, "{edge}");
				} else {
					let edge = ndc(m.clip, position + (direction + up * half) * d);
					assert!((edge.y - 1.0).abs() < 1e-4 && edge.x.abs() < 1e-4, "{edge}");
				}
			}
		}
		// The target is on the view ray at the bounds center's depth.
		let center = Vec3::from(bounds().center());
		let depth = (center - position).dot(direction);
		assert!((orbit.pose.target - (position + direction * depth)).length() < 1e-4);
		// Orbiting turns around that target; home comes back to the viewpoint.
		orbit.rotate([120.0, 40.0]);
		orbit.zoom(2.0);
		assert_eq!(orbit.pose.target, orbit.home.target);
		assert!(orbit.matrices(1.0).view.transform_point3(position).length() > 0.1);
		orbit.home(0.0, true);
		assert!(orbit.matrices(1.0).view.transform_point3(position).length() < 1e-4);
		// Without the viewpoint: the fitted ¾ view again.
		orbit.frame(bounds(), None);
		assert_eq!(orbit.pose, Pose::home(center));
	}

	/// Asserts `orbit` shows viewpoint `v` exactly: its eye at the view
	/// origin, its direction ahead, its up up, its field of view across the
	/// narrower axis, in portrait and landscape.
	#[track_caller]
	fn shows(orbit: &Orbit, v: &Viewpoint) {
		let (position, direction, up) =
			(Vec3::from(v.position), Vec3::from(v.direction), Vec3::from(v.up));
		let right = direction.cross(up);
		let half = (v.fov * 0.5).tan();
		for aspect in [0.5, 2.0] {
			let m = orbit.matrices(aspect);
			assert!(m.view.transform_point3(position).length() < 1e-4);
			assert!((m.view.transform_vector3(up) - Vec3::Y).length() < 1e-4, "up at {aspect}");
			assert!((m.view.transform_vector3(direction) - Vec3::NEG_Z).length() < 1e-4);
			let d = 5.0;
			if aspect < 1.0 {
				let edge = ndc(m.clip, position + (direction + right * half) * d);
				assert!((edge.x - 1.0).abs() < 1e-4 && edge.y.abs() < 1e-4, "{edge}");
			} else {
				let edge = ndc(m.clip, position + (direction + up * half) * d);
				assert!((edge.y - 1.0).abs() < 1e-4 && edge.x.abs() < 1e-4, "{edge}");
			}
		}
	}

	#[test]
	fn rolled_and_vertical_viewpoints_are_exact() {
		// VRML `orientation 0 0 1 1.5708`: rolled 90°, −X up;
		// `orientation 1 0 0 -1.5708`: straight down, −Z up.
		let rolled = Viewpoint {
			position:  [0.0, 0.0, 10.0],
			direction: [0.0, 0.0, -1.0],
			up:        [-1.0, 0.0, 0.0],
			fov:       0.7,
			ortho:     None,
		};
		let down = Viewpoint {
			position:  [0.5, 10.0, 0.0],
			direction: [0.0, -1.0, 0.0],
			up:        [0.0, 0.0, -1.0],
			fov:       0.9,
			ortho:     None,
		};
		for v in [rolled, down] {
			let mut orbit = Orbit::new();
			orbit.frame(bounds(), Some(&v));
			shows(&orbit, &v);
			// Orbiting turns around the viewpoint's up: it stays up on screen.
			let target = orbit.pose.target;
			orbit.rotate([150.0, 0.0]);
			let m = orbit.matrices(1.0);
			assert!((m.view.transform_vector3(Vec3::from(v.up)) - Vec3::Y).length() < 1e-4);
			let c = ndc(m.clip, target);
			assert!(c.x.abs() < 1e-4 && c.y.abs() < 1e-4);
			orbit.rotate([0.0, 1e6]);
			assert!(orbit.matrices(1.0).clip.is_finite());
			orbit.home(0.0, true);
			shows(&orbit, &v);
		}
	}

	#[test]
	fn viewpoint_beside_the_bounds_targets_their_center_distance() {
		// Looking away from the bounds center: the target is as far as the
		// center, straight ahead.
		let v = Viewpoint {
			position:  [0.0, 0.0, 0.0],
			direction: [0.0, 0.0, 1.0],
			up:        [0.0, 1.0, 0.0],
			fov:       0.8,
			ortho:     None,
		};
		let b = Bounds { min: [-1.0, -1.0, -11.0], max: [1.0, 1.0, -9.0] };
		let mut orbit = Orbit::new();
		orbit.frame(b, Some(&v));
		assert!((orbit.pose.target - Vec3::new(0.0, 0.0, 10.0)).length() < 1e-4);
		assert!(
			orbit
				.matrices(1.0)
				.view
				.transform_point3(Vec3::ZERO)
				.length()
				< 1e-4
		);
	}
}
