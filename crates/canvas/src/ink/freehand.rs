//! A port of perfect-freehand 1.2.3 (`getStrokePoints` and
//! `getStrokeOutlinePoints`), split so the live stroke can run it
//! incrementally: [`Streamline`] turns input samples into [`StrokePoint`]s
//! one at a time, [`Rails`] walks stroke points into the outline's left and
//! right rails carrying its state across calls, and [`assemble`] closes a run
//! of rails with round caps.
//!
//! Deviations from the library: a single point (or points that all coincide)
//! draws a dot centered on the point (the library offsets a partner point by
//! `(1, 1)`, drawing a capsule off center), and pressure is clamped to `0..=1`.
//! Taper and flat caps are not ported: ink never uses them.

use std::f64::consts::{FRAC_PI_2, PI};

use glam::DVec2;

use crate::{
	geom::Path,
	model::{Easing, Ink, InkPoint, Pressure},
};

/// Simulated pressure's rate of change.
const RATE_OF_PRESSURE_CHANGE: f64 = 0.275;
/// π nudged the way the library does (kept for output parity).
const FIXED_PI: f64 = PI + 0.0001;
const START_CAP_SEGMENTS: u32 = 13;
const END_CAP_SEGMENTS: u32 = 29;
const CORNER_CAP_SEGMENTS: u32 = 13;
/// Length at the end of a stroke whose points are skipped as noise.
pub(super) const END_NOISE_THRESHOLD: f64 = 3.0;
const MIN_STREAMLINE_T: f64 = 0.15;
const STREAMLINE_T_RANGE: f64 = 0.85;
const MIN_RADIUS: f64 = 0.01;
/// Pressure of a first point that reports none (strokes start slow).
const DEFAULT_FIRST_PRESSURE: f64 = 0.25;
/// Pressure of a later point that reports none.
const DEFAULT_PRESSURE: f64 = 0.5;

/// The outline options of one stroke.
#[derive(Clone, Copy, Debug)]
pub(super) struct Opts {
	size:      f64,
	thinning:  f64,
	smoothing: f64,
	/// Streamline interpolation factor.
	t:         f64,
	simulate:  bool,
	easing:    Easing,
}

impl Opts {
	pub(super) fn new(
		size: f32,
		thinning: f32,
		smoothing: f32,
		streamline: f32,
		pressure: Pressure,
		easing: Easing,
	) -> Self {
		Self {
			size: f64::from(size),
			thinning: f64::from(thinning),
			smoothing: f64::from(smoothing),
			t: MIN_STREAMLINE_T + (1.0 - f64::from(streamline)) * STREAMLINE_T_RANGE,
			simulate: pressure == Pressure::Simulated,
			easing,
		}
	}

	pub(super) fn of(ink: &Ink) -> Self {
		Self::new(ink.size, ink.thinning, ink.smoothing, ink.streamline, ink.pressure, ink.easing)
	}

	/// `getStrokeRadius`.
	fn radius(&self, pressure: f64) -> f64 {
		self.size * ease(self.easing, 0.5 - self.thinning * (0.5 - pressure))
	}

	/// The radius a point of `pressure` gets (simulated strokes: the
	/// pressure their speed simulates).
	pub(super) fn radius_at(&self, pressure: f64) -> f64 {
		if self.thinning == 0.0 {
			self.size / 2.0
		} else {
			self.radius(pressure).max(MIN_RADIUS)
		}
	}

	/// The largest radius any point of the stroke can get.
	pub(super) fn max_radius(&self) -> f64 {
		if self.thinning == 0.0 {
			return self.size / 2.0;
		}
		// Pressure stays in 0..=1, so the eased argument `x` stays in
		// `..=0.5 + |thinning| / 2`, and every easing is at most `max(x, 1)`.
		self.size * (0.5 + self.thinning.abs() * 0.5).max(1.0)
	}

	/// `simulatePressure`: fast segments thin the stroke.
	fn simulated(&self, prev: f64, distance: f64) -> f64 {
		let sp = (distance / self.size).min(1.0);
		let rp = (1.0 - sp).min(1.0);
		(prev + (rp - prev) * (sp * RATE_OF_PRESSURE_CHANGE)).min(1.0)
	}
}

fn ease(easing: Easing, t: f64) -> f64 {
	match easing {
		Easing::Linear => t,
		Easing::Sine => (t * FRAC_PI_2).sin(),
		Easing::Pen => t * 0.65 + (t * FRAC_PI_2).sin() * 0.35,
	}
}

/// The library's `per`: a quarter turn the other way from glam's `perp`.
fn per(v: DVec2) -> DVec2 {
	DVec2::new(v.y, -v.x)
}

fn rot_around(p: DVec2, center: DVec2, angle: f64) -> DVec2 {
	let (s, c) = angle.sin_cos();
	let d = p - center;
	DVec2::new(d.x * c - d.y * s, d.x * s + d.y * c) + center
}

fn pressure_or(pressure: f32, default: f64) -> f64 {
	if pressure.is_finite() && pressure >= 0.0 {
		f64::from(pressure).min(1.0)
	} else {
		default
	}
}

/// A streamlined center-line sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StrokePoint {
	pub(super) point:    DVec2,
	pub(super) pressure: f64,
	/// Unit vector back toward the previous point.
	pub(super) vector:   DVec2,
	/// Distance from the previous point.
	pub(super) distance: f64,
	/// Length of the line up to here.
	pub(super) running:  f64,
}

/// `getStrokePoints`, one input point at a time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Streamline {
	prev:    StrokePoint,
	running: f64,
	reached: bool,
	t:       f64,
	size:    f64,
}

impl Streamline {
	/// Starts at the first input point, returning its stroke point.
	pub(super) fn start(point: DVec2, pressure: f32, opts: &Opts) -> (Self, StrokePoint) {
		let first = StrokePoint {
			point,
			pressure: pressure_or(pressure, DEFAULT_FIRST_PRESSURE),
			vector: DVec2::ONE,
			distance: 0.0,
			running: 0.0,
		};
		(Self { prev: first, running: 0.0, reached: false, t: opts.t, size: opts.size }, first)
	}

	/// Feeds the next input point; `last` anchors the stroke's true end.
	/// `None` when the point adds nothing (unmoved, or still inside the
	/// start-noise radius).
	pub(super) fn step(&mut self, target: DVec2, pressure: f32, last: bool) -> Option<StrokePoint> {
		let point = if last {
			target
		} else {
			self.prev.point.lerp(target, self.t)
		};
		if point == self.prev.point {
			return None;
		}
		let distance = point.distance(self.prev.point);
		self.running += distance;
		if !last && !self.reached {
			if self.running < self.size {
				return None;
			}
			self.reached = true;
		}
		self.prev = StrokePoint {
			point,
			pressure: pressure_or(pressure, DEFAULT_PRESSURE),
			vector: (self.prev.point - point).normalize_or_zero(),
			distance,
			running: self.running,
		};
		Some(self.prev)
	}
}

/// Appends `p` to the stroke points, giving the first point the second's
/// vector the moment there is one.
pub(super) fn push_point(points: &mut Vec<StrokePoint>, p: StrokePoint) {
	points.push(p);
	if points.len() == 2 {
		points[0].vector = p.vector;
	}
}

/// `getStrokePoints` with `last: true` over `points`.
pub(super) fn stroke_points(points: &[InkPoint], opts: &Opts) -> Vec<StrokePoint> {
	let pos = |p: &InkPoint| DVec2::new(f64::from(p.x), f64::from(p.y));
	let mut out = Vec::with_capacity(points.len().max(5));
	let Some(first) = points.first() else {
		return out;
	};
	let (mut line, p) = Streamline::start(pos(first), first.pressure, opts);
	out.push(p);
	if let [a, b] = points {
		// Two points become five to avoid dashes. With real pressure the
		// in-between points take the ends' pressure blended (a short piece
		// the partial eraser leaves keeps its weight); simulated strokes'
		// carry none, as in the library.
		let (pa, pb) = (a.pressure, b.pressure);
		let (a, b) = (pos(a), pos(b));
		for i in 1..5 {
			let t = f64::from(i) / 4.0;
			let pressure = if opts.simulate {
				-1.0
			} else {
				pa + (pb - pa) * t as f32
			};
			if let Some(p) = line.step(a.lerp(b, t), pressure, i == 4) {
				push_point(&mut out, p);
			}
		}
		return out;
	}
	let last = points.len() - 1;
	for (i, p) in points.iter().enumerate().skip(1) {
		if let Some(p) = line.step(pos(p), p.pressure, i == last) {
			push_point(&mut out, p);
		}
	}
	out
}

/// `getStrokeOutlinePoints`'s walk along the stroke, resumable: the state
/// between two stroke points.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rails {
	prev_pressure:     f64,
	pub(super) radius: f64,
	first_radius:      Option<f64>,
	prev_vector:       DVec2,
	prev_left:         DVec2,
	prev_right:        DVec2,
	prev_sharp:        bool,
}

impl Rails {
	/// The state before the first stroke point. `points` must hold the first
	/// ten points the stroke will have (the initial pressure averages them).
	pub(super) fn start(points: &[StrokePoint], opts: &Opts) -> Self {
		let first = points[0];
		let mut acc = first.pressure;
		for p in points.iter().take(10) {
			let pressure = if opts.simulate {
				opts.simulated(acc, p.distance)
			} else {
				p.pressure
			};
			acc = f64::midpoint(acc, pressure);
		}
		let last = points[points.len() - 1];
		Self {
			prev_pressure: acc,
			radius:        opts.radius(last.pressure),
			first_radius:  None,
			prev_vector:   first.vector,
			prev_left:     first.point,
			prev_right:    first.point,
			prev_sharp:    false,
		}
	}

	/// Walks the stroke points at `range`, pushing rail points. `last` is the
	/// index of the stroke's final point when it is in `points`; every other
	/// walked point needs `points[i + 1]`. `total` is the stroke's length.
	/// Points below index `force` always save their rail points.
	pub(super) fn walk(
		&mut self,
		points: &[StrokePoint],
		range: std::ops::Range<usize>,
		last: Option<usize>,
		total: f64,
		force: usize,
		opts: &Opts,
		left: &mut Vec<DVec2>,
		right: &mut Vec<DVec2>,
	) {
		let min_distance = (opts.size * opts.smoothing).powi(2);
		for i in range {
			let cur = points[i];
			let is_last = last == Some(i);
			if !is_last && total - cur.running < END_NOISE_THRESHOLD {
				continue;
			}
			let mut pressure = cur.pressure;
			if opts.thinning == 0.0 {
				self.radius = opts.size / 2.0;
			} else {
				if opts.simulate {
					pressure = opts.simulated(self.prev_pressure, cur.distance);
				}
				self.radius = opts.radius(pressure);
			}
			self.first_radius.get_or_insert(self.radius);
			self.radius = self.radius.max(MIN_RADIUS);

			let next_vector = if is_last {
				cur.vector
			} else {
				points[i + 1].vector
			};
			let next_dpr = if is_last {
				1.0
			} else {
				cur.vector.dot(next_vector)
			};
			let prev_dpr = cur.vector.dot(self.prev_vector);
			let sharp = prev_dpr < 0.0 && !self.prev_sharp;
			let next_sharp = next_dpr < 0.0;
			if sharp || next_sharp {
				// More than a right angle: fan both rails around the point.
				let offset = per(self.prev_vector) * self.radius;
				for k in 0..=CORNER_CAP_SEGMENTS {
					let t = f64::from(k) / f64::from(CORNER_CAP_SEGMENTS);
					left.push(rot_around(cur.point - offset, cur.point, FIXED_PI * t));
					right.push(rot_around(cur.point + offset, cur.point, -FIXED_PI * t));
				}
				self.prev_left = left[left.len() - 1];
				self.prev_right = right[right.len() - 1];
				if next_sharp {
					self.prev_sharp = true;
				}
				continue;
			}
			self.prev_sharp = false;

			if is_last {
				let offset = per(cur.vector) * self.radius;
				left.push(cur.point - offset);
				right.push(cur.point + offset);
				continue;
			}

			let offset = per(next_vector.lerp(cur.vector, next_dpr)) * self.radius;
			let l = cur.point - offset;
			if i < force || self.prev_left.distance_squared(l) > min_distance {
				left.push(l);
				self.prev_left = l;
			}
			let r = cur.point + offset;
			if i < force || self.prev_right.distance_squared(r) > min_distance {
				right.push(r);
				self.prev_right = r;
			}
			self.prev_pressure = pressure;
			self.prev_vector = cur.vector;
		}
	}
}

/// Closes rails walked from `points[first]` to `points[last]` with round
/// caps: left rail, end cap, right rail back, start cap.
pub(super) fn assemble(
	points: &[StrokePoint],
	first: usize,
	last: usize,
	radius: f64,
	left: &[DVec2],
	right: &[DVec2],
	out: &mut Vec<DVec2>,
) {
	let start = points[first].point;
	let end = points[last].point;
	out.reserve(left.len() + right.len() + (END_CAP_SEGMENTS + START_CAP_SEGMENTS) as usize);
	out.extend_from_slice(left);
	let direction = per(-points[last].vector);
	let cap = end + direction * radius;
	for k in 1..END_CAP_SEGMENTS {
		let t = f64::from(k) / f64::from(END_CAP_SEGMENTS);
		out.push(rot_around(cap, end, FIXED_PI * 3.0 * t));
	}
	out.extend(right.iter().rev());
	let first_right = right.first().copied().unwrap_or(start);
	for k in 1..=START_CAP_SEGMENTS {
		let t = f64::from(k) / f64::from(START_CAP_SEGMENTS);
		out.push(rot_around(first_right, start, FIXED_PI * t));
	}
}

/// A full circle of outline points.
fn dot(center: DVec2, radius: f64, out: &mut Vec<DVec2>) {
	let start = center - DVec2::new(-1.0, 1.0).normalize() * radius;
	for k in 1..=START_CAP_SEGMENTS {
		let t = f64::from(k) / f64::from(START_CAP_SEGMENTS);
		out.push(rot_around(start, center, FIXED_PI * 2.0 * t));
	}
}

/// `getStrokeOutlinePoints` over a finished stroke's points.
pub(super) fn outline_points(points: &[StrokePoint], opts: &Opts) -> Vec<DVec2> {
	let mut out = Vec::new();
	if points.is_empty() || opts.size <= 0.0 {
		return out;
	}
	let last = points.len() - 1;
	let mut rails = Rails::start(points, opts);
	let (mut left, mut right) = (Vec::new(), Vec::new());
	rails.walk(
		points,
		0..points.len(),
		Some(last),
		points[last].running,
		2,
		opts,
		&mut left,
		&mut right,
	);
	if last == 0 {
		dot(points[0].point, rails.first_radius.unwrap_or(rails.radius), &mut out);
	} else {
		assemble(points, 0, last, rails.radius, &left, &right, &mut out);
	}
	out
}

/// A closed outline polygon as a smooth path: quadratics through the
/// midpoints of its edges, controlled by its vertices (perfect-freehand's
/// `getSvgPathFromStroke`, closed seamlessly).
pub(super) fn smooth(points: &[DVec2]) -> Path {
	let n = points.len();
	if n < 3 {
		return Path::polyline(points, true);
	}
	let mut path = Path { els: Vec::with_capacity(n + 2) };
	path.move_to(points[n - 1].midpoint(points[0]));
	for (i, &p) in points.iter().enumerate() {
		path.quad_to(p, p.midpoint(points[(i + 1) % n]));
	}
	path.close();
	path
}
