//! Fluid-gesture math for things you throw.
//!
//! From WWDC18 *Designing Fluid Interfaces*: release velocity from a pointer's
//! recent samples ([`VelocityTracker`], a recency-weighted least-squares line),
//! where a throw would coast to ([`project`], `UIScrollView`'s normal
//! deceleration), resistance past an edge ([`rubber_band`]), and the
//! interruptible spring a thrown thing lands on ([`SpringParams`]: analytic
//! position and velocity at any time, sampled into keyframes by
//! [`spring_frames_from`] from a release velocity).
//!
//! Nothing here allocates except [`spring_frames_from`]'s keyframes, so a
//! drag frame (sample, rubber band, write a transform into a reused buffer)
//! is allocation free.

use std::fmt::Write as _;

use stencil_ui::anim::KeyframeSpec;

use super::Frame;

/// `UIScrollView`'s normal deceleration rate (per millisecond).
pub const DECELERATION: f64 = 0.998;
/// How many recent samples the tracker keeps: the whole horizon at 120 Hz.
const SAMPLES: usize = 16;
/// Samples older than this before the newest are ignored (ms).
const HORIZON_MS: f64 = 100.0;
/// Samples closer than this to the newest replace it (ms): coalesced
/// events, and events stamped with one frame's time.
const COALESCE_MS: f64 = 0.5;
/// The oldest sample in the horizon counts this much of the newest.
const OLDEST_WEIGHT: f64 = 0.25;
/// A pause this long before release means "place", not "throw" (ms).
const PAUSE_MS: f64 = 40.0;
/// Release speeds are clamped to this (px/s).
pub const MAX_SPEED: f64 = 8000.0;
/// `UIScrollView`'s rubber band constant.
const RUBBER: f64 = 0.55;

/// Where something moving at `v` px/s from `p` px coasts to under
/// [`DECELERATION`]: `p + v/1000 · r/(1 − r)`.
pub fn project(p: f64, v: f64) -> f64 {
	p + v / 1000.0 * DECELERATION / (1.0 - DECELERATION)
}

/// How far something dragged `overshoot` px past an edge shows past it,
/// for a thing `d` px long on that axis: `UIScrollView`'s
/// `(1 − 1/(o·0.55/d + 1))·d`, keeping the sign. Monotonic, never beyond `d`.
pub fn rubber_band(overshoot: f64, d: f64) -> f64 {
	if d <= 0.0 || overshoot == 0.0 {
		return 0.0;
	}
	let o = overshoot.abs();
	(1.0 - 1.0 / (o * RUBBER / d + 1.0)) * d * overshoot.signum()
}

/// One pointer sample: time (ms) and position (px).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sample {
	/// When.
	t: f64,
	/// Where, x.
	x: f64,
	/// Where, y.
	y: f64,
}

/// A pointer's release velocity from its last few samples.
///
/// A fixed ring of [`SAMPLES`] within [`HORIZON_MS`] of the newest, fit per
/// axis by a least-squares line weighted toward the newest. A line, not a
/// curve: a quadratic's slope at the end swings wildly when samples bunch in
/// time (coalesced or frame-stamped events), sending throws the wrong way.
/// Samples within [`COALESCE_MS`] merge. Zero after a pause of
/// [`PAUSE_MS`]; clamped to [`MAX_SPEED`].
#[derive(Clone, Debug, Default)]
pub struct VelocityTracker {
	/// The ring.
	ring: [Sample; SAMPLES],
	/// Samples in it.
	len:  usize,
	/// Where the next goes.
	next: usize,
	/// A velocity carried in (a flight grabbed mid-air), used until enough
	/// samples say otherwise.
	seed: (f64, f64),
}

impl VelocityTracker {
	/// Forgets every sample and the seed.
	pub fn reset(&mut self) {
		*self = Self::default();
	}

	/// Starts from velocity `v` (px/s): what a grabbed flight was doing.
	pub const fn seed(&mut self, v: (f64, f64)) {
		self.seed = v;
	}

	/// Adds the pointer at (`x`, `y`) px at `t` ms (monotonic). One within
	/// [`COALESCE_MS`] of the newest replaces it.
	pub fn add(&mut self, t: f64, x: f64, y: f64) {
		if let Some(last) = self.newest()
			&& t - last.t < COALESCE_MS
		{
			let at = (self.next + SAMPLES - 1) % SAMPLES;
			self.ring[at] = Sample { t: t.max(last.t), x, y };
			return;
		}
		self.ring[self.next] = Sample { t, x, y };
		self.next = (self.next + 1) % SAMPLES;
		self.len = (self.len + 1).min(SAMPLES);
	}

	/// The newest sample.
	fn newest(&self) -> Option<Sample> {
		(self.len > 0).then(|| self.ring[(self.next + SAMPLES - 1) % SAMPLES])
	}

	/// The velocity (px/s) at release time `now` (ms).
	pub fn velocity(&self, now: f64) -> (f64, f64) {
		let Some(last) = self.newest() else {
			return self.seed;
		};
		if now - last.t > PAUSE_MS {
			return (0.0, 0.0);
		}
		// Oldest first, within the horizon of the newest.
		let mut pts = [Sample::default(); SAMPLES];
		let mut n = 0;
		for i in 0..self.len {
			let s = self.ring[(self.next + SAMPLES - self.len + i) % SAMPLES];
			if last.t - s.t <= HORIZON_MS {
				pts[n] = Sample { t: s.t - last.t, ..s };
				n += 1;
			}
		}
		if n < 2 {
			return self.seed;
		}
		let (vx, vy) = slope(&pts[..n]);
		let (vx, vy) = (vx * 1000.0, vy * 1000.0);
		let speed = vx.hypot(vy);
		if speed > MAX_SPEED {
			(vx * MAX_SPEED / speed, vy * MAX_SPEED / speed)
		} else {
			(vx, vy)
		}
	}
}

/// The slopes (x, y per ms) of the weighted least-squares lines through
/// `pts` (times ≤ 0 ms, distinct, oldest first): weight 1 at the newest
/// falling linearly to [`OLDEST_WEIGHT`] at the horizon. Centered on the
/// weighted mean time, so it stays well conditioned; monotonic motion
/// always gives a slope of its own sign.
fn slope(pts: &[Sample]) -> (f64, f64) {
	let weight = |t: f64| 1.0 + (1.0 - OLDEST_WEIGHT) * t / HORIZON_MS;
	let (mut sw, mut st, mut sx, mut sy) = (0.0, 0.0, 0.0, 0.0);
	for p in pts {
		let w = weight(p.t);
		sw += w;
		st += w * p.t;
		sx += w * p.x;
		sy += w * p.y;
	}
	let (mt, mx, my) = (st / sw, sx / sw, sy / sw);
	let (mut stt, mut stx, mut sty) = (0.0, 0.0, 0.0);
	for p in pts {
		let (w, dt) = (weight(p.t), p.t - mt);
		stt += w * dt * dt;
		stx += w * dt * (p.x - mx);
		sty += w * dt * (p.y - my);
	}
	if stt <= f64::EPSILON {
		(0.0, 0.0)
	} else {
		(stx / stt, sty / stt)
	}
}

/// A damped spring's constants: stiffness `k` and damping `c` (unit mass).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringParams {
	/// Stiffness.
	pub k: f64,
	/// Damping.
	pub c: f64,
}

impl SpringParams {
	/// `SwiftUI`'s spring from its `response` (s, the undamped period) and
	/// damping ratio `zeta`: `k = (2π/response)²`, `c = 4π·ζ/response`.
	pub fn from_response(response: f64, zeta: f64) -> Self {
		let w = std::f64::consts::TAU / response;
		Self { k: w * w, c: 2.0 * zeta * w }
	}

	/// Position and velocity `t` s after starting at `x0` with velocity
	/// `v0`, settling toward 0 (closed form for every damping regime).
	pub fn eval(self, x0: f64, v0: f64, t: f64) -> (f64, f64) {
		let w0 = self.k.sqrt();
		let zeta = self.c / (2.0 * w0);
		if (zeta - 1.0).abs() < 1e-6 {
			// Critically damped: x = (A + B t) e^{-w t}.
			let (a, b) = (x0, v0 + w0 * x0);
			let e = (-w0 * t).exp();
			return ((a + b * t) * e, (b - w0 * (a + b * t)) * e);
		}
		if zeta < 1.0 {
			let wd = w0 * (1.0 - zeta * zeta).sqrt();
			let (a, b) = (x0, (v0 + zeta * w0 * x0) / wd);
			let e = (-zeta * w0 * t).exp();
			let (s, c) = (wd * t).sin_cos();
			let x = e * (a * c + b * s);
			let v = e * ((b * wd - zeta * w0 * a) * c - (a * wd + zeta * w0 * b) * s);
			return (x, v);
		}
		// Overdamped: two decaying exponentials.
		let root = w0 * (zeta * zeta - 1.0).sqrt();
		let (r1, r2) = (-zeta * w0 + root, -zeta * w0 - root);
		let b = (v0 - r1 * x0) / (r2 - r1);
		let a = x0 - b;
		let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
		(a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
	}

	/// When a start at `x0` px with `v0` px/s has settled toward 0 (within
	/// half a pixel, slower than 10 px/s, so the last frame's snap to the
	/// target is invisible), in s (at most 2).
	pub fn settle_time(self, x0: f64, v0: f64, hz: f64) -> f64 {
		let dt = 1.0 / hz;
		let mut step = 0.0_f64;
		loop {
			let t = step * dt;
			if t >= 2.0 {
				return t;
			}
			let (x, v) = self.eval(x0, v0, t);
			if t > 0.05 && x.abs() < 0.5 && v.abs() < 10.0 {
				return t;
			}
			step += 1.0;
		}
	}
}

/// Samples a two-axis spring into linear keyframes at `hz`.
///
/// From offset `x0` (px, relative to its target) with velocity `v0` (px/s),
/// at `hz` (the display rate), until both axes settle; `frame_at` builds each
/// frame from the offset. The last frame is exactly the target (0, 0). Returns
/// the frames and the duration in ms. Reduced motion should skip it.
pub fn spring_frames_from(
	params: SpringParams,
	x0: [f64; 2],
	v0: [f64; 2],
	hz: f64,
	mut frame_at: impl FnMut([f64; 2]) -> Frame,
) -> (Vec<KeyframeSpec>, f64) {
	let t_end = params
		.settle_time(x0[0], v0[0], hz)
		.max(params.settle_time(x0[1], v0[1], hz));
	let dt = 1.0 / hz;
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "≤ 2 s of frames")]
	let n = (t_end / dt).ceil().max(1.0) as usize;
	let mut out = Vec::with_capacity(n + 1);
	for i in 0..n {
		#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
		let t = i as f64 * dt;
		let (x, _) = params.eval(x0[0], v0[0], t);
		let (y, _) = params.eval(x0[1], v0[1], t);
		out.push(frame_at([x, y]).into());
	}
	out.push(frame_at([0.0, 0.0]).into());
	#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
	let ms = (n as f64 * dt * 1000.0).max(1000.0 / hz);
	(out, ms)
}

/// Writes `translate(x px, y px)` into `out` (cleared first), reusing its
/// buffer: a drag frame's transform without allocating.
pub fn write_translate(out: &mut String, x: f64, y: f64) {
	out.clear();
	let _ = write!(out, "translate({x:.2}px,{y:.2}px)");
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::motion::Spring;

	#[test]
	fn projection_matches_the_deceleration_closed_form() {
		let r = DECELERATION;
		assert!((project(100.0, 1000.0) - (100.0 + r / (1.0 - r))).abs() < 1e-9);
		assert!((project(0.0, -2000.0) + 998.0).abs() < 1e-6);
		assert_eq!(project(40.0, 0.0), 40.0);
	}

	#[test]
	fn rubber_band_is_monotonic_signed_and_bounded_by_the_length() {
		let d = 260.0;
		let mut last = 0.0;
		for o in 1..4000 {
			let r = rubber_band(f64::from(o), d);
			assert!(r > last && r < d);
			last = r;
		}
		assert_eq!(rubber_band(-50.0, d), -rubber_band(50.0, d));
		assert_eq!(rubber_band(0.0, d), 0.0);
	}

	#[test]
	fn the_closed_form_agrees_with_integration() {
		for (zeta, x0, v0) in [(0.82, 300.0, -2400.0), (1.0, -120.0, 900.0), (1.4, 80.0, 0.0)] {
			let p = SpringParams::from_response(0.42, zeta);
			let mut s = Spring { x: x0, v: v0 };
			// Fine steps: the integration's own error stays far below the
			// tolerance.
			let dt = 1.0 / 4800.0;
			for i in 1..=2400 {
				s.step(0.0, p.k, p.c, dt);
				if i % 20 == 0 {
					let (x, _) = p.eval(x0, v0, f64::from(i) * dt);
					assert!((x - s.x).abs() < 0.5, "ζ {zeta} at {i}: {x} vs {}", s.x);
				}
			}
		}
	}

	#[test]
	fn sampled_frames_end_exactly_at_rest() {
		let p = SpringParams::from_response(0.42, 0.82);
		let mut last = [f64::NAN; 2];
		// A throw whose projection lands on the target (v ≈ −x0/0.499), the
		// case the corner snapping produces.
		let (frames, ms) = spring_frames_from(p, [220.0, -140.0], [-441.0, 281.0], 120.0, |at| {
			last = at;
			Frame::new()
		});
		assert_eq!(last, [0.0, 0.0]);
		assert!(frames.len() > 10);
		let (x, v) = p.eval(220.0, -441.0, ms / 1000.0);
		assert!(x.abs() < 0.5 && v.abs() < 10.0);
		// Visually at rest (within a pixel, under a quarter pixel per 120 Hz
		// frame, for good) inside the plan's budget of 480 ms.
		let moving = |t: f64| {
			let (x, v) = p.eval(220.0, -441.0, t);
			let (y, w) = p.eval(-140.0, 281.0, t);
			x.abs().max(y.abs()) >= 1.0 || v.abs().max(w.abs()) >= 30.0
		};
		let last_moving = (0..240)
			.map(|i| f64::from(i) / 240.0)
			.filter(|&t| moving(t))
			.next_back();
		assert!(last_moving.is_some_and(|t| t <= 0.48), "{last_moving:?}");
	}

	#[test]
	fn the_tracker_reads_a_steady_throw_and_forgets_it_after_a_pause() {
		let mut t = VelocityTracker::default();
		for i in 0..8 {
			let ms = f64::from(i) * 8.0;
			t.add(ms, 100.0 + ms * 1.5, 40.0 - ms * 0.5);
		}
		let (vx, vy) = t.velocity(56.0);
		assert!((vx - 1500.0).abs() < 1.0 && (vy + 500.0).abs() < 1.0, "{vx} {vy}");
		assert_eq!(t.velocity(56.0 + 41.0), (0.0, 0.0));
	}

	/// How a pointer's moves reach the tracker: true times (ms) of the
	/// events and the times they are stamped with.
	fn cadences() -> [(&'static str, Vec<(f64, f64)>); 6] {
		let f = 1000.0 / 120.0;
		let steady = |dt: f64, n: u32| {
			(0..n)
				.map(|i| f64::from(i) * dt)
				.map(|t| (t, t))
				.collect::<Vec<_>>()
		};
		// Real 120 Hz HID with jitter: spacings wander 3–14 ms.
		let jitter = (0..24).scan(0.0, |t, i| {
			*t += [8.3, 3.1, 13.6, 8.4, 6.0, 10.9][i % 6];
			Some((*t, *t))
		});
		// Events every 2.5 ms, each stamped with its frame's start (the
		// document's clock), so several share a time.
		let framed = (0..80)
			.map(|i| f64::from(i) * 2.5)
			.map(|t| (t, (t / f).floor() * f));
		// A steady run, a 39 ms stall, then a burst 1 ms apart.
		let bursty = (0..14)
			.map(|i| f64::from(i) * f)
			.chain([13.0 * f + 39.0, 13.0 * f + 40.0, 13.0 * f + 41.0])
			.map(|t| (t, t));
		[
			("120 Hz", steady(f, 24)),
			("60 Hz", steady(2.0 * f, 12)),
			("240 Hz", steady(f / 2.0, 48)),
			("jittered", jitter.collect()),
			("frame-stamped", framed.collect()),
			("bursty", bursty.collect()),
		]
	}

	#[test]
	fn every_throw_is_read_in_its_direction_and_coasts_into_its_quadrant() {
		for (name, events) in cadences() {
			for deg in (0..360).step_by(5) {
				for speed in [150.0, 600.0, 1500.0, 3500.0, 7000.0] {
					let a = f64::from(deg).to_radians();
					let v = (speed * a.cos(), speed * a.sin());
					let mut t = VelocityTracker::default();
					// Whole pixels, like real pointer positions.
					let at = |ms: f64| {
						((500.0 + v.0 * ms / 1000.0).round(), (400.0 + v.1 * ms / 1000.0).round())
					};
					for &(true_ms, stamp) in &events {
						let (x, y) = at(true_ms);
						t.add(stamp, x, y);
					}
					// The release, one frame later where the pointer is.
					let (end, stamp) = *events.last().unwrap_or(&(0.0, 0.0));
					let (x, y) = at(end + 1.0);
					t.add(stamp + 1.0, x, y);
					let got = t.velocity(stamp + 1.0);
					let err = (got.0 - v.0).hypot(got.1 - v.1);
					assert!(err <= 0.1 * speed + 40.0, "{name} {deg}° {speed}: {got:?} for {v:?}");
					// Where it coasts to, from the card's center in a
					// 600×400 frame: the same quadrant as the true throw
					// whenever that is more than the error's reach from a
					// midline.
					let (cx, cy) = (300.0, 200.0);
					let reach = project(0.0, 0.1 * speed + 40.0);
					let (tx, ty) = (project(cx, v.0), project(cy, v.1));
					let (gx, gy) = (project(cx, got.0), project(cy, got.1));
					if (tx - cx).abs() > reach {
						assert_eq!(gx > cx, tx > cx, "{name} {deg}° {speed}: x {gx} vs {tx}");
					}
					if (ty - cy).abs() > reach {
						assert_eq!(gy > cy, ty > cy, "{name} {deg}° {speed}: y {gy} vs {ty}");
					}
				}
			}
		}
	}

	#[test]
	fn the_tracker_clamps_and_uses_its_seed_until_it_has_samples() {
		let mut t = VelocityTracker::default();
		t.seed((300.0, -200.0));
		assert_eq!(t.velocity(0.0), (300.0, -200.0));
		t.add(0.0, 0.0, 0.0);
		assert_eq!(t.velocity(0.0), (300.0, -200.0));
		t.add(8.0, 800.0, 0.0);
		let (vx, _) = t.velocity(8.0);
		assert!((vx - MAX_SPEED).abs() < 1e-6);
	}
}
