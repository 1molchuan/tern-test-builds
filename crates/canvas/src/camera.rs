//! Where the view looks: page ↔ view mapping and zoom limits.
//!
//! View coordinates are CSS px from the canvas surface's top-left; page
//! coordinates are the document's units. `view = (page − origin) · zoom`.

use std::ops::{Mul, Sub};

use glam::{DAffine2, DVec2};

use crate::geom::Rect;

/// The smallest zoom.
pub const MIN_ZOOM: f64 = 0.05;
/// The largest zoom.
pub const MAX_ZOOM: f64 = 16.0;

/// A view onto the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
	/// The page point at the view's top-left.
	pub origin: DVec2,
	/// View px per page unit, `MIN_ZOOM..=MAX_ZOOM`.
	pub zoom:   f64,
}

impl Default for Camera {
	fn default() -> Self {
		Self { origin: DVec2::ZERO, zoom: 1.0 }
	}
}

impl Camera {
	/// The view point showing page point `p`.
	#[must_use]
	pub fn to_view(&self, p: DVec2) -> DVec2 {
		(p - self.origin) * self.zoom
	}

	/// The page point under view point `v`.
	#[must_use]
	pub fn to_page(&self, v: DVec2) -> DVec2 {
		v / self.zoom + self.origin
	}

	/// The page → view transform.
	#[must_use]
	pub fn transform(&self) -> DAffine2 {
		DAffine2::from_scale(DVec2::splat(self.zoom)) * DAffine2::from_translation(-self.origin)
	}

	/// The page area a view of `size` (CSS px) shows.
	#[must_use]
	pub fn visible(&self, size: DVec2) -> Rect {
		Rect::new(self.origin.x, self.origin.y, size.x / self.zoom, size.y / self.zoom)
	}

	/// This camera zoomed to `zoom` (clamped) keeping the page point under
	/// view point `anchor` where it is.
	#[must_use]
	pub fn zoomed_about(&self, anchor: DVec2, zoom: f64) -> Self {
		let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
		let page = self.to_page(anchor);
		Self { origin: page - anchor / zoom, zoom }
	}
}

/// Drag velocity is measured over this trailing window, ms; a release
/// later than this after the newest sample has no velocity (the pointer
/// rested before lifting).
const SAMPLE_WINDOW_MS: f64 = 80.0;
/// Samples kept for the velocity.
const SAMPLE_COUNT: usize = 8;
/// Release speed (view px/s) that starts pan inertia.
const PAN_MIN_RELEASE: f64 = 80.0;
/// Inertia speed (view px/s) below which the glide stops.
const PAN_STOP: f64 = 2.0;
/// Inertia decay rate, per second (pan and zoom).
const DECAY: f64 = 5.0;
/// The longest step one inertia tick takes, s (a stalled frame never
/// jumps).
const MAX_STEP_S: f64 = 0.05;
/// Zoom inertia bounds, natural-log zoom per second: a release slower than
/// the first does not glide, a faster one than the second is capped.
const ZOOM_MIN_RELEASE: f64 = 0.08;
const ZOOM_MAX_RELEASE: f64 = 4.0;
/// Zoom inertia below this (log zoom/s) stops.
const ZOOM_STOP: f64 = 0.002;
/// Wheel zoom: the factor is `exp(-dy · speed)`.
const WHEEL_ZOOM_SPEED: f64 = 0.002;
/// Glide of a discrete wheel's zoom step, ms.
const WHEEL_GLIDE_MS: f64 = 150.0;
/// Glide of a precise (pinch-as-wheel) zoom step, tight so fingers stay
/// tracked, ms.
const PINCH_GLIDE_MS: f64 = 64.0;
/// Flights and the spring back from a rubber-banded pinch, ms.
const FLY_MS: f64 = 180.0;
/// How far a pinch stretches past the zoom limits: the overshoot (natural
/// log) approaches this, ever slower.
const STRETCH: f64 = 0.2;
/// Zoom stops for [`step`].
const STEPS: [f64; 10] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0, 8.0, 16.0];

/// The camera's animations: drag pans with release inertia, wheel and
/// pinch zoom glides anchored under the pointer, and flights to a target
/// (zoom to fit, to selection, steps).
///
/// Frame-rate independent: everything
/// advances by input or tick timestamps (ms).
#[derive(Clone, Debug, Default)]
pub struct Motion {
	/// The latest input or tick time, ms: the next tick's step starts here.
	clock:    Option<f64>,
	/// The drag pan's latest view point.
	drag:     Option<DVec2>,
	/// The drag's travel so far (view px), sampled for the release velocity.
	travel:   DVec2,
	samples:  Samples<DVec2>,
	/// Drag travel (view px) the release reported but could not apply yet.
	pending:  DVec2,
	/// Pan inertia, view px/s.
	velocity: DVec2,
	/// Zoom inertia after a pinch.
	spin:     Option<Spin>,
	/// An eased camera move.
	glide:    Option<Glide>,
	/// A pinch in progress.
	pinch:    Option<Pinch>,
}

/// Zoom inertia about a fixed view point.
#[derive(Clone, Copy, Debug)]
struct Spin {
	/// View point that stays over `page`.
	anchor:   DVec2,
	page:     DVec2,
	/// Natural-log zoom per second.
	velocity: f64,
}

/// An eased move from one camera to another.
#[derive(Clone, Copy, Debug)]
struct Glide {
	from:     Camera,
	to:       Camera,
	start:    f64,
	duration: f64,
	/// A zoom glide keeps page point `.1` under view point `.0` on every
	/// frame instead of interpolating the origin.
	anchor:   Option<(DVec2, DVec2)>,
}

/// A pinch in progress.
#[derive(Clone, Copy, Debug)]
struct Pinch {
	/// The fingers' latest center, view px.
	at:      DVec2,
	/// The zoom the fingers ask for, before the rubber band.
	raw:     f64,
	/// `ln(raw)` over time, for the release's zoom velocity.
	samples: Samples<f64>,
}

/// The latest few timestamped values of a growing quantity.
#[derive(Clone, Copy, Debug, Default)]
struct Samples<T> {
	ring: [(f64, T); SAMPLE_COUNT],
	len:  usize,
	next: usize,
}

impl<T> Samples<T>
where
	T: Copy + Sub<Output = T> + Mul<f64, Output = T>,
{
	const fn clear(&mut self) {
		self.len = 0;
		self.next = 0;
	}

	fn newest(&self) -> Option<(f64, T)> {
		(self.len > 0).then(|| self.ring[(self.next + SAMPLE_COUNT - 1) % SAMPLE_COUNT])
	}

	/// Records `value` at `time` (a clock running backwards is held still).
	fn push(&mut self, time: f64, value: T) {
		let time = self.newest().map_or(time, |(newest, _)| time.max(newest));
		self.ring[self.next] = (time, value);
		self.next = (self.next + 1) % SAMPLE_COUNT;
		self.len = (self.len + 1).min(SAMPLE_COUNT);
	}

	/// The rate of change per second over the trailing window, released at
	/// `now`; `None` when the newest sample is older than the window.
	fn velocity(&self, now: f64) -> Option<T> {
		let (newest_time, newest) = self.newest()?;
		if now - newest_time > SAMPLE_WINDOW_MS {
			return None;
		}
		let newest_index = (self.next + SAMPLE_COUNT - 1) % SAMPLE_COUNT;
		let (oldest_time, oldest) = (1..self.len)
			.map(|i| self.ring[(newest_index + SAMPLE_COUNT - i) % SAMPLE_COUNT])
			.take_while(|(time, _)| newest_time - time <= SAMPLE_WINDOW_MS)
			.last()?;
		let elapsed = newest_time - oldest_time;
		(elapsed > 0.0).then(|| (newest - oldest) * (1000.0 / elapsed))
	}
}

impl Motion {
	/// A drag pan starts at view point `at`.
	pub fn grab(&mut self, _camera: &Camera, at: DVec2, time: f64) {
		self.stop();
		self.clock = Some(time);
		self.drag = Some(at);
		self.travel = DVec2::ZERO;
		self.samples.clear();
		self.samples.push(time, DVec2::ZERO);
	}

	/// The drag pan moved to `at`.
	pub fn drag(&mut self, camera: &mut Camera, at: DVec2, time: f64) {
		self.clock = Some(time);
		let Some(last) = self.drag else {
			self.grab(camera, at, time);
			return;
		};
		let delta = at - last;
		camera.origin -= delta / camera.zoom;
		self.drag = Some(at);
		self.travel += delta;
		self.samples.push(time, self.travel);
	}

	/// The drag pan ended at `at`: inertia from the recent velocity (none
	/// when the pointer rested before lifting).
	pub fn release(&mut self, _camera: &Camera, at: DVec2, time: f64) {
		self.clock = Some(time);
		let Some(last) = self.drag.take() else {
			return;
		};
		let rest = at - last;
		if rest != DVec2::ZERO {
			self.travel += rest;
			self.samples.push(time, self.travel);
			self.pending += rest;
		}
		let velocity = self.samples.velocity(time).unwrap_or_default();
		self.samples.clear();
		self.velocity = if velocity.length() >= PAN_MIN_RELEASE {
			velocity
		} else {
			DVec2::ZERO
		};
	}

	/// A wheel or trackpad scroll: pans by `delta` (view px; line deltas
	/// already scaled), or zooms about `at` when `zoom`.
	///
	/// `delta` follows the web convention: positive `y` scrolls down (the
	/// view moves down the page). A zoom step glides, compounding from the
	/// glide in flight so quick steps add up: 150 ms for a discrete wheel,
	/// 64 ms for a `precise` (trackpad pinch) one. A pan during a zoom glide
	/// carries the glide's anchor along.
	pub fn wheel(
		&mut self,
		camera: &mut Camera,
		at: DVec2,
		delta: DVec2,
		precise: bool,
		zoom: bool,
		time: f64,
	) {
		self.clock = Some(time);
		if zoom {
			if delta.y == 0.0 || !delta.y.is_finite() {
				return;
			}
			let target = self.target(camera).zoom * (-delta.y * WHEEL_ZOOM_SPEED).exp();
			let duration = if precise {
				PINCH_GLIDE_MS
			} else {
				WHEEL_GLIDE_MS
			};
			self.glide_zoom(camera, at, target, time, duration);
			return;
		}
		let shift = delta / camera.zoom;
		camera.origin += shift;
		self.velocity = DVec2::ZERO;
		self.spin = None;
		match &mut self.glide {
			Some(Glide { to, anchor: Some((_, page)), .. }) => {
				*page += shift;
				to.origin += shift;
			},
			_ => self.glide = None,
		}
	}

	/// A pinch step: the fingers' center `at` and the zoom factor since the
	/// last step; `end` on lift (rubber-bands back inside the zoom limits).
	///
	/// The page point under the previous center follows the fingers, so a
	/// moving pinch pans too. Past the zoom limits the zoom stretches ever
	/// slower (a rubber band); released there it springs back, else a quick
	/// release keeps zooming and slows down.
	pub fn pinch(&mut self, camera: &mut Camera, at: DVec2, scale: f64, end: bool, time: f64) {
		self.clock = Some(time);
		if self.pinch.is_none() {
			self.stop();
			self.drag = None;
			self.pinch = Some(Pinch { at, raw: camera.zoom, samples: Samples::default() });
		}
		let Some(pinch) = &mut self.pinch else {
			return;
		};
		let scale = if scale.is_finite() && scale > 0.0 {
			scale
		} else {
			1.0
		};
		let page = camera.to_page(pinch.at);
		pinch.raw = (pinch.raw * scale).clamp(MIN_ZOOM * 1e-3, MAX_ZOOM * 1e3);
		let zoom = rubber(pinch.raw);
		*camera = Camera { origin: page - at / zoom, zoom };
		pinch.at = at;
		pinch.samples.push(time, pinch.raw.ln());
		if !end {
			return;
		}
		let samples = pinch.samples;
		self.pinch = None;
		let limited = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
		if limited != zoom {
			self.glide_zoom(camera, at, limited, time, FLY_MS);
			return;
		}
		let velocity = samples
			.velocity(time)
			.unwrap_or_default()
			.clamp(-ZOOM_MAX_RELEASE, ZOOM_MAX_RELEASE);
		if velocity.abs() >= ZOOM_MIN_RELEASE {
			self.spin = Some(Spin { anchor: at, page: camera.to_page(at), velocity });
		}
	}

	/// The pinch's contacts were taken away: it ends without inertia (a
	/// rubber-banded zoom still springs back inside the limits).
	pub fn cancel_pinch(&mut self, camera: &Camera, time: f64) {
		let Some(pinch) = self.pinch.take() else {
			return;
		};
		self.clock = Some(time);
		let limited = camera.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
		if limited != camera.zoom {
			self.glide_zoom(camera, pinch.at, limited, time, FLY_MS);
		}
	}

	/// Flies to `target` (eased; a jump when `instant`, landed by the next
	/// [`Motion::tick`]). The target's zoom is clamped to the limits.
	pub const fn fly(&mut self, camera: &Camera, target: Camera, instant: bool, time: f64) {
		self.stop();
		self.clock = Some(time);
		let to = Camera { zoom: target.zoom.clamp(MIN_ZOOM, MAX_ZOOM), ..target };
		let duration = if instant { 0.0 } else { FLY_MS };
		self.glide = Some(Glide { from: *camera, to, start: time, duration, anchor: None });
	}

	/// Advances to `time`; whether the camera is still moving.
	pub fn tick(&mut self, camera: &mut Camera, time: f64) -> bool {
		let dt = self
			.clock
			.map_or(0.0, |clock| ((time - clock) / 1000.0).max(0.0));
		self.clock = Some(time);
		if self.pending != DVec2::ZERO {
			camera.origin -= self.pending / camera.zoom;
			self.pending = DVec2::ZERO;
		}
		let step = dt.min(MAX_STEP_S);
		let travel = (1.0 - (-DECAY * step).exp()) / DECAY;
		let decay = (-DECAY * dt).exp();
		if let Some(glide) = self.glide {
			let t = if glide.duration > 0.0 {
				((time - glide.start) / glide.duration).clamp(0.0, 1.0)
			} else {
				1.0
			};
			let e = ease_out_cubic(t);
			let zoom = glide.from.zoom + (glide.to.zoom - glide.from.zoom) * e;
			let origin = match glide.anchor {
				Some((view, page)) => page - view / zoom,
				None => glide.from.origin + (glide.to.origin - glide.from.origin) * e,
			};
			*camera = if t >= 1.0 {
				glide.to
			} else {
				Camera { origin, zoom }
			};
			if t >= 1.0 {
				self.glide = None;
			}
		} else if let Some(spin) = &mut self.spin {
			let zoom = (camera.zoom * (spin.velocity * travel).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
			*camera = Camera { origin: spin.page - spin.anchor / zoom, zoom };
			spin.velocity *= decay;
			let limited =
				(zoom == MIN_ZOOM && spin.velocity < 0.0) || (zoom == MAX_ZOOM && spin.velocity > 0.0);
			if spin.velocity.abs() < ZOOM_STOP || limited {
				self.spin = None;
			}
		} else if self.velocity != DVec2::ZERO {
			camera.origin -= self.velocity * travel / camera.zoom;
			self.velocity *= decay;
			if self.velocity.length() < PAN_STOP {
				self.velocity = DVec2::ZERO;
			}
		}
		self.moving()
	}

	/// Whether an animation is running (a glide, inertia, a pinch).
	#[must_use]
	pub fn moving(&self) -> bool {
		self.glide.is_some()
			|| self.spin.is_some()
			|| self.pinch.is_some()
			|| self.velocity != DVec2::ZERO
			|| self.pending != DVec2::ZERO
	}

	/// Stops every animation where it is.
	pub const fn stop(&mut self) {
		self.glide = None;
		self.spin = None;
		self.velocity = DVec2::ZERO;
	}

	/// Where `camera` lands once the eased move under way (a flight, a zoom
	/// glide) ends; `camera` itself without one.
	#[must_use]
	pub const fn landing(&self, camera: &Camera) -> Camera {
		match self.glide {
			Some(glide) => glide.to,
			None => *camera,
		}
	}

	/// Where the camera is headed: a zoom glide's destination, else the
	/// camera itself (wheel steps compound from it).
	const fn target(&self, camera: &Camera) -> Camera {
		match self.glide {
			Some(glide) if glide.anchor.is_some() => glide.to,
			_ => *camera,
		}
	}

	/// Glides to `zoom` (clamped) keeping the page point under view point
	/// `at` there.
	fn glide_zoom(&mut self, camera: &Camera, at: DVec2, zoom: f64, time: f64, duration: f64) {
		let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
		let page = camera.to_page(at);
		let to = Camera { origin: page - at / zoom, zoom };
		self.velocity = DVec2::ZERO;
		self.spin = None;
		self.glide =
			Some(Glide { from: *camera, to, start: time, duration, anchor: Some((at, page)) });
	}
}

/// Front-loaded easing: fast start, gentle landing.
fn ease_out_cubic(t: f64) -> f64 {
	1.0 - (1.0 - t).powi(3)
}

/// The zoom a pinch shows for its unclamped zoom `raw`: `raw` within the
/// limits; past either limit a rubber band whose overshoot grows ever
/// slower toward [`STRETCH`] (in log space, so both ends feel alike).
fn rubber(raw: f64) -> f64 {
	let band = |over: f64| over * STRETCH / (over + STRETCH);
	if raw > MAX_ZOOM {
		MAX_ZOOM * band((raw / MAX_ZOOM).ln()).exp()
	} else if raw < MIN_ZOOM {
		MIN_ZOOM * (-band((MIN_ZOOM / raw).ln())).exp()
	} else {
		raw
	}
}

/// The camera showing `bounds` (page) centered in a `view` (CSS px) with
/// `pad` px around it, zoomed no further in than `max_zoom`.
#[must_use]
pub fn fit(bounds: Rect, view: DVec2, pad: f64, max_zoom: f64) -> Camera {
	let room = view - DVec2::splat(2.0 * pad);
	let mut zoom = max_zoom.min(MAX_ZOOM);
	if bounds.w > 0.0 && room.x > 0.0 {
		zoom = zoom.min(room.x / bounds.w);
	}
	if bounds.h > 0.0 && room.y > 0.0 {
		zoom = zoom.min(room.y / bounds.h);
	}
	let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
	Camera { origin: bounds.center() - view * 0.5 / zoom, zoom }
}

/// The next zoom stop above (`up`) or below the current zoom.
#[must_use]
pub fn step(zoom: f64, up: bool) -> f64 {
	// A zoom a hair off a stop counts as on it.
	const SLACK: f64 = 1e-6;
	if up {
		STEPS
			.into_iter()
			.find(|&s| s > zoom * (1.0 + SLACK))
			.unwrap_or(MAX_ZOOM)
	} else {
		STEPS
			.into_iter()
			.rev()
			.find(|&s| s < zoom * (1.0 - SLACK))
			.unwrap_or(MIN_ZOOM)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const FRAME: f64 = 1000.0 / 120.0;

	/// Ticks from `now` until the camera rests; the time it rested at.
	fn settle(motion: &mut Motion, camera: &mut Camera, mut now: f64, frame: f64) -> f64 {
		for _ in 0..100_000 {
			now += frame;
			if !motion.tick(camera, now) {
				return now;
			}
		}
		panic!("the camera never came to rest");
	}

	#[test]
	fn zoom_keeps_the_anchor_still_and_clamps() {
		let camera = Camera { origin: DVec2::new(100.0, -40.0), zoom: 1.5 };
		let anchor = DVec2::new(320.0, 200.0);
		let page = camera.to_page(anchor);
		let zoomed = camera.zoomed_about(anchor, 4.0);
		assert!((zoomed.to_view(page) - anchor).length() < 1e-9);
		assert_eq!(camera.zoomed_about(anchor, 1e6).zoom, MAX_ZOOM);
		assert!((camera.transform().transform_point2(page) - anchor).length() < 1e-9);
	}

	#[test]
	fn a_drag_pans_with_the_pointer_and_a_fast_release_glides_about_v_over_k() {
		let mut motion = Motion::default();
		let mut camera = Camera { origin: DVec2::ZERO, zoom: 2.0 };
		motion.grab(&camera, DVec2::ZERO, 0.0);
		// 8 px per 8 ms: 1000 px/s.
		for i in 1..=6 {
			motion.drag(&mut camera, DVec2::new(8.0 * f64::from(i), 0.0), 8.0 * f64::from(i));
		}
		assert!((camera.origin.x + 24.0).abs() < 1e-9, "content follows the pointer");
		motion.release(&camera, DVec2::new(48.0, 0.0), 50.0);
		assert!(motion.moving(), "a fast release glides");
		let before = camera.origin.x;
		settle(&mut motion, &mut camera, 50.0, FRAME);
		// v0/k = 200 view px = 100 page units at zoom 2, minus the tail
		// under the stop speed.
		let glide = before - camera.origin.x;
		assert!((glide - 100.0).abs() < 1.0, "glided {glide}");
	}

	#[test]
	fn a_release_after_resting_does_not_fling() {
		// A1: a fast 300 px drag, held still for 600 ms, then released.
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		motion.grab(&camera, DVec2::ZERO, 0.0);
		for i in 1..=4 {
			motion.drag(&mut camera, DVec2::new(75.0 * f64::from(i), 0.0), 16.0 * f64::from(i));
		}
		let rested = camera;
		motion.release(&camera, DVec2::new(300.0, 0.0), 664.0);
		assert!(!motion.moving());
		assert!(!motion.tick(&mut camera, 680.0));
		assert_eq!(camera, rested);
	}

	#[test]
	fn a_slow_release_stays_put() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		motion.grab(&camera, DVec2::ZERO, 0.0);
		for i in 1..=6 {
			motion.drag(&mut camera, DVec2::new(0.2 * f64::from(i), 0.0), 8.0 * f64::from(i));
		}
		motion.release(&camera, DVec2::new(0.2 * 6.0, 0.0), 50.0);
		assert!(!motion.moving(), "25 px/s is under the release floor");
	}

	#[test]
	fn release_travel_lands_on_the_next_tick() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		motion.grab(&camera, DVec2::ZERO, 0.0);
		motion.release(&camera, DVec2::new(0.0, 1.0), 2000.0);
		assert!(motion.moving());
		assert!(!motion.tick(&mut camera, 2001.0));
		assert!((camera.origin.y + 1.0).abs() < 1e-9);
	}

	#[test]
	fn inertia_is_frame_rate_independent() {
		let run = |frame: f64| {
			let mut motion = Motion::default();
			let mut camera = Camera::default();
			motion.grab(&camera, DVec2::ZERO, 0.0);
			for i in 1..=5 {
				let t = 10.0 * f64::from(i);
				motion.drag(&mut camera, DVec2::new(10.0, 6.0) * f64::from(i), t);
			}
			motion.release(&camera, DVec2::new(50.0, 30.0), 50.0);
			settle(&mut motion, &mut camera, 50.0, frame);
			camera.origin
		};
		let (slow, fast) = (run(1000.0 / 60.0), run(1000.0 / 144.0));
		let travel = slow.length();
		assert!(travel > 100.0);
		assert!(slow.distance(fast) / travel < 0.01, "{slow} vs {fast}");
	}

	#[test]
	fn wheel_pans_by_scroll_deltas() {
		let mut motion = Motion::default();
		let mut camera = Camera { origin: DVec2::new(10.0, 10.0), zoom: 2.0 };
		motion.wheel(&mut camera, DVec2::ZERO, DVec2::new(-20.0, 40.0), true, false, 0.0);
		assert_eq!(camera.origin, DVec2::new(0.0, 30.0), "scrolling down moves down the page");
		assert!(!motion.moving());
	}

	#[test]
	fn wheel_zoom_glides_with_the_anchor_fixed_and_lands_on_time() {
		for (precise, duration) in [(false, WHEEL_GLIDE_MS), (true, PINCH_GLIDE_MS)] {
			let mut motion = Motion::default();
			let mut camera = Camera { origin: DVec2::new(40.0, -25.0), zoom: 1.0 };
			let anchor = DVec2::new(300.0, 200.0);
			let page = camera.to_page(anchor);
			// exp(ln 2) = 2: one step doubles the zoom.
			let dy = -std::f64::consts::LN_2 / WHEEL_ZOOM_SPEED;
			motion.wheel(&mut camera, anchor, DVec2::new(0.0, dy), precise, true, 0.0);
			let frames = ((duration - 1e-9) / FRAME).floor() as u32;
			for frame in 1..=frames {
				let now = f64::from(frame) * FRAME;
				assert!(motion.tick(&mut camera, now), "still gliding at {now}");
				assert!(camera.to_page(anchor).distance(page) < 1e-9, "the anchor drifted");
				assert!(camera.zoom < 2.0);
			}
			assert!(!motion.tick(&mut camera, duration), "the glide ends at {duration} ms");
			assert!((camera.zoom - 2.0).abs() < 1e-12);
			assert!(camera.to_page(anchor).distance(page) < 1e-9);
		}
	}

	#[test]
	fn quick_wheel_steps_compound_from_the_glide_target() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		let anchor = DVec2::new(200.0, 150.0);
		let dy = -std::f64::consts::LN_2 / WHEEL_ZOOM_SPEED;
		motion.wheel(&mut camera, anchor, DVec2::new(0.0, dy), false, true, 0.0);
		motion.tick(&mut camera, 50.0);
		let mid = camera.zoom;
		assert!(mid > 1.0 && mid < 2.0);
		motion.wheel(&mut camera, anchor, DVec2::new(0.0, dy), false, true, 50.0);
		let mut previous = camera.zoom;
		assert_eq!(previous, mid, "retargeting does not jump");
		let mut now = 50.0;
		while motion.tick(&mut camera, now + FRAME) {
			now += FRAME;
			assert!(camera.zoom >= previous, "the zoom never reverses");
			previous = camera.zoom;
		}
		assert!((camera.zoom - 4.0).abs() < 1e-9, "no distance lost: {}", camera.zoom);
	}

	#[test]
	fn a_pan_during_a_zoom_glide_carries_it() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		let anchor = DVec2::new(100.0, 100.0);
		let dy = -std::f64::consts::LN_2 / WHEEL_ZOOM_SPEED;
		motion.wheel(&mut camera, anchor, DVec2::new(0.0, dy), false, true, 0.0);
		motion.tick(&mut camera, 30.0);
		let page = camera.to_page(anchor);
		motion.wheel(&mut camera, anchor, DVec2::new(24.0, 0.0), true, false, 30.0);
		assert!(motion.moving(), "the pan kept the glide");
		let shifted = page + DVec2::new(24.0 / camera.zoom, 0.0);
		settle(&mut motion, &mut camera, 30.0, FRAME);
		assert!((camera.zoom - 2.0).abs() < 1e-9);
		assert!(camera.to_page(anchor).distance(shifted) < 1e-9, "the glide moved with the pan");
	}

	#[test]
	fn a_pinch_rubber_bands_past_the_limit_and_springs_back() {
		let mut motion = Motion::default();
		let mut camera = Camera { origin: DVec2::ZERO, zoom: 8.0 };
		let at = DVec2::new(400.0, 300.0);
		let page = camera.to_page(at);
		let mut zooms = Vec::new();
		for i in 0..6 {
			motion.pinch(&mut camera, at, 2.0, false, 16.0 * f64::from(i));
			zooms.push(camera.zoom);
			assert!(camera.to_page(at).distance(page) < 1e-9, "the pinch is anchored");
		}
		assert!(zooms[1] > MAX_ZOOM, "stretches past the limit");
		assert!(zooms.windows(2).all(|w| w[1] > w[0]), "keeps stretching");
		assert!(zooms[5] < MAX_ZOOM * STRETCH.exp(), "but never past the band");
		let overshoot = |i: usize| zooms[i] / zooms[i - 1];
		assert!(overshoot(5) < overshoot(2), "ever slower");
		// Held still, then lifted: springs back to the limit, anchored.
		motion.pinch(&mut camera, at, 1.0, true, 1000.0);
		assert!(motion.moving());
		let mut now = 1000.0;
		while motion.tick(&mut camera, now + FRAME) {
			now += FRAME;
			assert!(camera.to_page(at).distance(page) < 1e-9);
		}
		assert_eq!(camera.zoom, MAX_ZOOM);
		assert!(now - 1000.0 <= FLY_MS + FRAME);
	}

	#[test]
	fn a_moving_pinch_pans_with_its_center() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		let start = DVec2::new(100.0, 100.0);
		let page = camera.to_page(start);
		motion.pinch(&mut camera, start, 1.0, false, 0.0);
		let end = DVec2::new(160.0, 80.0);
		motion.pinch(&mut camera, end, 1.5, false, 16.0);
		assert!((camera.zoom - 1.5).abs() < 1e-12);
		assert!(camera.to_page(end).distance(page) < 1e-9, "the page point follows the fingers");
	}

	#[test]
	fn a_quick_pinch_release_keeps_zooming_and_a_rested_one_does_not() {
		// D18: zoom inertia after the fingers lift.
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		let at = DVec2::new(300.0, 200.0);
		let page = camera.to_page(at);
		for i in 0..5 {
			motion.pinch(&mut camera, at, 1.05, false, 10.0 * f64::from(i));
		}
		motion.pinch(&mut camera, at, 1.0, true, 45.0);
		let released = camera.zoom;
		assert!(motion.moving(), "the zoom keeps going");
		let mut now = 45.0;
		while motion.tick(&mut camera, now + FRAME) {
			now += FRAME;
			assert!(camera.to_page(at).distance(page) < 1e-9, "zoom inertia is anchored");
		}
		assert!(camera.zoom > released * 1.01, "{} after {released}", camera.zoom);

		let mut motion = Motion::default();
		let mut camera = Camera::default();
		for i in 0..5 {
			motion.pinch(&mut camera, at, 1.05, false, 10.0 * f64::from(i));
		}
		motion.pinch(&mut camera, at, 1.0, true, 600.0);
		assert!(!motion.moving(), "fingers rested before lifting");
	}

	#[test]
	fn a_flight_eases_out_and_an_instant_one_jumps() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		let target = Camera { origin: DVec2::new(100.0, 0.0), zoom: 2.0 };
		motion.fly(&camera, target, false, 0.0);
		assert!(motion.tick(&mut camera, FLY_MS / 2.0));
		// ease-out cubic at one half: 0.875, front-loaded.
		assert!((camera.origin.x - 87.5).abs() < 1e-9, "{}", camera.origin.x);
		assert!(!motion.tick(&mut camera, FLY_MS));
		assert_eq!(camera, target);

		let mut camera = Camera::default();
		motion.fly(&camera, target, true, 500.0);
		assert!(!motion.tick(&mut camera, 500.0));
		assert_eq!(camera, target);
	}

	#[test]
	fn a_new_grab_stops_inertia() {
		let mut motion = Motion::default();
		let mut camera = Camera::default();
		motion.grab(&camera, DVec2::ZERO, 0.0);
		motion.drag(&mut camera, DVec2::new(40.0, 0.0), 20.0);
		motion.release(&camera, DVec2::new(40.0, 0.0), 20.0);
		assert!(motion.moving());
		motion.tick(&mut camera, 36.0);
		motion.grab(&camera, DVec2::new(5.0, 5.0), 40.0);
		assert!(!motion.moving());
	}

	#[test]
	fn fit_centers_the_bounds_inside_the_padding_and_caps_the_zoom() {
		let view = DVec2::new(1000.0, 800.0);
		let bounds = Rect::new(0.0, 0.0, 468.0, 100.0);
		let camera = fit(bounds, view, 32.0, MAX_ZOOM);
		assert!((camera.zoom - 2.0).abs() < 1e-9, "width-limited: {}", camera.zoom);
		assert!((camera.to_view(bounds.center()) - view * 0.5).length() < 1e-9);
		let tiny = fit(Rect::new(10.0, 10.0, 10.0, 10.0), view, 32.0, 1.0);
		assert_eq!(tiny.zoom, 1.0);
		assert!((tiny.to_view(DVec2::new(15.0, 15.0)) - view * 0.5).length() < 1e-9);
		let point = fit(Rect::new(5.0, 5.0, 0.0, 0.0), view, 32.0, 4.0);
		assert_eq!(point.zoom, 4.0, "an empty box takes the max zoom");
		let huge = fit(Rect::new(0.0, 0.0, 1e9, 1.0), view, 32.0, 1.0);
		assert_eq!(huge.zoom, MIN_ZOOM);
	}

	#[test]
	fn steps_walk_the_stops_and_stop_at_the_limits() {
		assert_eq!(step(1.0, true), 1.5);
		assert_eq!(step(1.0, false), 0.75);
		assert_eq!(step(1.2, true), 1.5);
		assert_eq!(step(1.2, false), 1.0);
		assert_eq!(step(1.0 + 1e-9, true), 1.5, "a hair off a stop is on it");
		assert_eq!(step(16.0, true), MAX_ZOOM);
		assert_eq!(step(0.1, false), MIN_ZOOM);
		assert_eq!(step(MIN_ZOOM, true), 0.1);
	}
}
