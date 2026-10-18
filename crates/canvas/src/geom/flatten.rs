//! Path flattening and the small planar predicates every hit test, brush
//! and binding uses: distances to segments, segment crossings, polygon
//! containment and ray exits.

use glam::DVec2;

use super::{El, Path};

/// One flattened contour of a [`Path`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Polyline {
	/// The vertices, in order (the closing edge is implied when `closed`).
	pub points: Vec<DVec2>,
	/// Whether the contour returns to its first vertex.
	pub closed: bool,
}

impl Polyline {
	/// The edges, including the closing one of a closed contour. A single
	/// vertex yields one degenerate edge so points still measure distance.
	pub fn edges(&self) -> impl Iterator<Item = (DVec2, DVec2)> + '_ {
		let n = self.points.len();
		let count = match n {
			0 => 0,
			1 => 1,
			_ if self.closed => n,
			_ => n - 1,
		};
		(0..count).map(move |i| (self.points[i], self.points[(i + 1) % n]))
	}

	/// The distance from `p` to the nearest edge; infinite when empty.
	#[must_use]
	pub fn distance(&self, p: DVec2) -> f64 {
		self
			.edges()
			.map(|(a, b)| segment_distance(p, a, b))
			.fold(f64::INFINITY, f64::min)
	}

	/// Total length along the edges.
	#[must_use]
	pub fn length(&self) -> f64 {
		self.edges().map(|(a, b)| a.distance(b)).sum()
	}

	/// The point `distance` along the contour from its first vertex (clamped
	/// to its ends); the origin when empty.
	#[must_use]
	pub fn at_length(&self, distance: f64) -> DVec2 {
		let mut left = distance.max(0.0);
		let mut last = self.points.first().copied().unwrap_or_default();
		for (a, b) in self.edges() {
			let len = a.distance(b);
			if left <= len && len > 0.0 {
				return a.lerp(b, left / len);
			}
			left -= len;
			last = b;
		}
		last
	}
}

/// Flattens `path` into polylines whose chords stay within `tolerance`
/// local units of the curves. Each `Move` starts a polyline; `Close`
/// marks the current one closed.
#[must_use]
pub fn flatten(path: &Path, tolerance: f64) -> Vec<Polyline> {
	let tol = tolerance.max(1e-6);
	let mut out: Vec<Polyline> = Vec::new();
	let mut current = Polyline::default();
	let mut pen = DVec2::ZERO;
	let flush = |current: &mut Polyline, out: &mut Vec<Polyline>| {
		if !current.points.is_empty() {
			out.push(std::mem::take(current));
		}
	};
	for el in &path.els {
		match *el {
			El::Move(p) => {
				flush(&mut current, &mut out);
				current.points.push(p);
				pen = p;
			},
			El::Line(p) => {
				if current.points.is_empty() {
					current.points.push(pen);
				}
				current.points.push(p);
				pen = p;
			},
			El::Quad(c, p) => {
				if current.points.is_empty() {
					current.points.push(pen);
				}
				let dd = (pen - 2.0 * c + p).length();
				let n = steps(dd * 0.25, tol);
				for i in 1..=n {
					let t = i as f64 / n as f64;
					let u = 1.0 - t;
					current
						.points
						.push(u * u * pen + 2.0 * u * t * c + t * t * p);
				}
				pen = p;
			},
			El::Cubic(c1, c2, p) => {
				if current.points.is_empty() {
					current.points.push(pen);
				}
				let dd = (pen - 2.0 * c1 + c2)
					.length()
					.max((c1 - 2.0 * c2 + p).length());
				let n = steps(dd * 0.75, tol);
				for i in 1..=n {
					current
						.points
						.push(cubic_at(pen, c1, c2, p, i as f64 / n as f64));
				}
				pen = p;
			},
			El::Close => {
				if let Some(&first) = current.points.first() {
					current.closed = true;
					pen = first;
					flush(&mut current, &mut out);
				}
			},
		}
	}
	flush(&mut current, &mut out);
	out
}

/// Segments needed so a curve with second-difference measure `deviation`
/// stays within `tol`.
fn steps(deviation: f64, tol: f64) -> usize {
	((deviation / tol).sqrt().ceil() as usize).clamp(1, 512)
}

/// A point on the cubic Bézier `a`, `c1`, `c2`, `b` at `t`.
#[must_use]
pub fn cubic_at(a: DVec2, c1: DVec2, c2: DVec2, b: DVec2, t: f64) -> DVec2 {
	let u = 1.0 - t;
	u * u * u * a + 3.0 * u * u * t * c1 + 3.0 * u * t * t * c2 + t * t * t * b
}

/// The distance from `p` to the segment `a`–`b`.
#[must_use]
pub fn segment_distance(p: DVec2, a: DVec2, b: DVec2) -> f64 {
	let d = b - a;
	let len2 = d.length_squared();
	let t = if len2 > 0.0 {
		((p - a).dot(d) / len2).clamp(0.0, 1.0)
	} else {
		0.0
	};
	p.distance(a + d * t)
}

/// Whether segments `a`–`b` and `c`–`d` intersect (touching counts).
#[must_use]
pub fn segments_cross(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
	let side = |p: DVec2, q: DVec2, r: DVec2| (q - p).perp_dot(r - p);
	let (d1, d2) = (side(c, d, a), side(c, d, b));
	let (d3, d4) = (side(a, b, c), side(a, b, d));
	if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
		&& ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
	{
		return true;
	}
	let on = |p: DVec2, q: DVec2, r: DVec2, s: f64| {
		s == 0.0
			&& r.x >= p.x.min(q.x)
			&& r.x <= p.x.max(q.x)
			&& r.y >= p.y.min(q.y)
			&& r.y <= p.y.max(q.y)
	};
	on(c, d, a, d1) || on(c, d, b, d2) || on(a, b, c, d3) || on(a, b, d, d4)
}

/// The distance between segments `a`–`b` and `c`–`d` (zero when they
/// cross).
#[must_use]
pub fn segment_segment_distance(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> f64 {
	if segments_cross(a, b, c, d) {
		return 0.0;
	}
	segment_distance(a, c, d)
		.min(segment_distance(b, c, d))
		.min(segment_distance(c, a, b))
		.min(segment_distance(d, a, b))
}

/// Whether `p` is inside the closed polygon `poly` (even-odd, so concave
/// and self-crossing lassos work).
#[must_use]
pub fn polygon_contains(poly: &[DVec2], p: DVec2) -> bool {
	let n = poly.len();
	if n < 3 {
		return false;
	}
	let mut inside = false;
	let mut j = n - 1;
	for i in 0..n {
		let (a, b) = (poly[i], poly[j]);
		if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
			inside = !inside;
		}
		j = i;
	}
	inside
}

/// A turn sharper than this (radians) is a corner [`smooth`] keeps.
pub const CORNER: f64 = 55.0 * std::f64::consts::PI / 180.0;

/// How much of segment `a`–`b` lies inside the closed polygon `poly`
/// (even-odd), split where it crosses the outline.
#[must_use]
pub fn inside_length(a: DVec2, b: DVec2, poly: &[DVec2]) -> f64 {
	let n = poly.len();
	if n < 3 {
		return 0.0;
	}
	let d = b - a;
	let mut cuts = vec![0.0, 1.0];
	for i in 0..n {
		let (p, q) = (poly[i], poly[(i + 1) % n]);
		let e = q - p;
		let denom = d.perp_dot(e);
		if denom.abs() < 1e-12 {
			continue;
		}
		let ap = p - a;
		let (t, s) = (ap.perp_dot(e) / denom, ap.perp_dot(d) / denom);
		if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&s) {
			cuts.push(t);
		}
	}
	cuts.sort_unstable_by(f64::total_cmp);
	let length = d.length();
	cuts
		.windows(2)
		.filter(|w| w[1] > w[0] && polygon_contains(poly, a + d * f64::midpoint(w[0], w[1])))
		.map(|w| (w[1] - w[0]) * length)
		.sum()
}

/// A smooth open curve through `points`: centripetal Catmull-Rom, which
/// never loops or cusps.
///
/// A point the path turns at by more than
/// [`CORNER`] stays a corner: the spans on both sides leave it along their
/// chords, so the curve never bulges out past it.
///
/// Sampled about `step` apart
/// (each span in even parameter steps): calls `emit` with each sample, the
/// index of the input point its span starts at and how far along that span
/// it is (`0..1`), ending with the last point (its own index, 0). Points
/// closer than `step / 8` to the previous one are skipped.
pub fn smooth(points: &[DVec2], step: f64, mut emit: impl FnMut(DVec2, usize, f64)) {
	let mut kept: Vec<usize> = Vec::with_capacity(points.len());
	for (i, p) in points.iter().enumerate() {
		if kept
			.last()
			.is_none_or(|&k| points[k].distance(*p) >= step / 8.0)
		{
			kept.push(i);
		}
	}
	let n = kept.len();
	let Some(&last) = kept.last() else {
		return;
	};
	let at = |i: usize| points[kept[i]];
	let corner = |i: usize| {
		let a = (at(i) - at(i - 1)).normalize_or_zero();
		let b = (at(i + 1) - at(i)).normalize_or_zero();
		a.dot(b) < CORNER.cos()
	};
	for (i, &start) in kept.iter().enumerate().take(n - 1) {
		let (p1, p2) = (at(i), at(i + 1));
		// Missing neighbors at the ends, and those across a corner:
		// mirrored, so the span runs straight into it.
		let p0 = if i > 0 && !corner(i) {
			at(i - 1)
		} else {
			2.0 * p1 - p2
		};
		let p3 = if i + 2 < n && !corner(i + 1) {
			at(i + 2)
		} else {
			2.0 * p2 - p1
		};
		let knot = |a: DVec2, b: DVec2| a.distance(b).sqrt().max(1e-6);
		let t1 = knot(p0, p1);
		let t2 = t1 + knot(p1, p2);
		let t3 = t2 + knot(p2, p3);
		let lerp =
			|a: DVec2, b: DVec2, ta: f64, tb: f64, t: f64| a + (b - a) * ((t - ta) / (tb - ta));
		let steps = (p1.distance(p2) / step).ceil().max(1.0) as usize;
		for s in 0..steps {
			let u = s as f64 / steps as f64;
			let t = t1 + (t2 - t1) * u;
			let a1 = lerp(p0, p1, 0.0, t1, t);
			let a2 = lerp(p1, p2, t1, t2, t);
			let a3 = lerp(p2, p3, t2, t3, t);
			let b1 = lerp(a1, a2, 0.0, t2, t);
			let b2 = lerp(a2, a3, t1, t3, t);
			emit(lerp(b1, b2, t1, t2, t), start, u);
		}
	}
	emit(points[last], last, 0.0);
}

/// Where the ray `from + t·dir` (`t > 0`) first crosses the closed
/// polygon's boundary; from inside, where it leaves.
#[must_use]
pub fn ray_exit(from: DVec2, dir: DVec2, poly: &[DVec2]) -> Option<DVec2> {
	let n = poly.len();
	let mut best: Option<f64> = None;
	for i in 0..n {
		let (a, b) = (poly[i], poly[(i + 1) % n]);
		let e = b - a;
		let denom = dir.perp_dot(e);
		if denom.abs() < 1e-12 {
			continue;
		}
		let ao = a - from;
		let t = ao.perp_dot(e) / denom;
		let s = ao.perp_dot(dir) / denom;
		if t >= 1e-9 && (-1e-9..=1.0 + 1e-9).contains(&s) && best.is_none_or(|bt| t < bt) {
			best = Some(t);
		}
	}
	best.map(|t| from + dir * t)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn curves_flatten_within_tolerance() {
		let mut path = Path::default();
		path
			.move_to(DVec2::ZERO)
			.quad_to(DVec2::new(50.0, 100.0), DVec2::new(100.0, 0.0));
		let lines = flatten(&path, 0.1);
		assert_eq!(lines.len(), 1);
		let pts = &lines[0].points;
		assert!(pts.len() > 8);
		for w in pts.windows(2) {
			let mid = (w[0] + w[1]) * 0.5;
			// exact curve point nearest the chord midpoint lies within tolerance
			let best = (0..=2000)
				.map(|i| {
					let t = f64::from(i) / 2000.0;
					let u = 1.0 - t;
					(2.0 * u * t * DVec2::new(50.0, 100.0) + t * t * DVec2::new(100.0, 0.0))
						.distance(mid)
				})
				.fold(f64::INFINITY, f64::min);
			assert!(best <= 0.11, "chord sag {best}");
		}
	}

	#[test]
	fn contours_split_and_close() {
		let mut path = Path::polyline(&[DVec2::ZERO, DVec2::X, DVec2::ONE], true);
		path.move_to(DVec2::splat(5.0)).line_to(DVec2::splat(6.0));
		let lines = flatten(&path, 0.5);
		assert_eq!(lines.len(), 2);
		assert!(lines[0].closed && !lines[1].closed);
		assert_eq!(lines[0].edges().count(), 3);
	}

	#[test]
	fn concave_containment_and_crossings() {
		// a "C" shape: the notch is outside
		let c = [
			DVec2::new(0.0, 0.0),
			DVec2::new(10.0, 0.0),
			DVec2::new(10.0, 3.0),
			DVec2::new(3.0, 3.0),
			DVec2::new(3.0, 7.0),
			DVec2::new(10.0, 7.0),
			DVec2::new(10.0, 10.0),
			DVec2::new(0.0, 10.0),
		];
		assert!(polygon_contains(&c, DVec2::new(1.0, 5.0)));
		assert!(!polygon_contains(&c, DVec2::new(6.0, 5.0)));
		assert!(segments_cross(
			DVec2::ZERO,
			DVec2::splat(2.0),
			DVec2::new(0.0, 2.0),
			DVec2::new(2.0, 0.0)
		));
		assert!(!segments_cross(DVec2::ZERO, DVec2::X, DVec2::new(0.0, 1.0), DVec2::ONE));
		assert!(
			(segment_distance(DVec2::new(5.0, 3.0), DVec2::ZERO, DVec2::new(10.0, 0.0)) - 3.0).abs()
				< 1e-12
		);
		let exit = ray_exit(DVec2::splat(5.0), DVec2::X, &[
			DVec2::ZERO,
			DVec2::new(10.0, 0.0),
			DVec2::splat(10.0),
			DVec2::new(0.0, 10.0),
		]);
		assert_eq!(exit, Some(DVec2::new(10.0, 5.0)));
	}

	#[test]
	fn inside_length_counts_what_lies_inside_between_crossings() {
		let square = [
			DVec2::new(10.0, -10.0),
			DVec2::new(90.0, -10.0),
			DVec2::new(90.0, 10.0),
			DVec2::new(10.0, 10.0),
		];
		let (a, b) = (DVec2::ZERO, DVec2::new(100.0, 0.0));
		assert!((inside_length(a, b, &square) - 80.0).abs() < 1e-9, "both ends outside");
		// A "U" whose notch the segment runs through: two separate stretches.
		let u = [
			DVec2::new(0.0, -10.0),
			DVec2::new(100.0, -10.0),
			DVec2::new(100.0, 10.0),
			DVec2::new(70.0, 10.0),
			DVec2::new(70.0, -5.0),
			DVec2::new(30.0, -5.0),
			DVec2::new(30.0, 10.0),
			DVec2::new(0.0, 10.0),
		];
		assert!((inside_length(a, b, &u) - 60.0).abs() < 1e-9);
	}

	#[test]
	fn smooth_keeps_corners_and_rounds_gentle_turns() {
		let corner = [DVec2::ZERO, DVec2::new(100.0, 0.0), DVec2::new(100.0, 100.0)];
		let mut out = Vec::new();
		smooth(&corner, 2.0, |p, _, _| out.push(p));
		assert_eq!(out.first(), Some(&DVec2::ZERO));
		assert_eq!(out.last(), Some(&DVec2::new(100.0, 100.0)));
		assert!(
			out.iter()
				.any(|p| p.distance(DVec2::new(100.0, 0.0)) < 1e-9)
		);
		assert!(out.windows(2).all(|w| w[0].distance(w[1]) <= 3.0), "dense samples");
		let past = |p: &DVec2| p.x > 100.0 + 1e-9 || p.y < -1e-9;
		assert!(!out.iter().any(past), "a right angle stays a corner: {out:?}");
		// A hairpin with a tiny last span stays near its points.
		let hairpin = [DVec2::ZERO, DVec2::new(100.0, 0.0), DVec2::new(101.0, 1.0)];
		out.clear();
		smooth(&hairpin, 1.0, |p, _, _| out.push(p));
		assert!(out.iter().all(|p| p.x <= 101.5 && p.y >= -1.5), "{out:?}");
		// Points 10° apart on a circle: the curve between them stays on it.
		let circle: Vec<DVec2> = (0..=18)
			.map(|i| DVec2::from_angle(f64::from(i) * 10f64.to_radians()) * 100.0)
			.collect();
		out.clear();
		smooth(&circle, 2.0, |p, _, _| out.push(p));
		// (The end spans run in along their chords, which sag 0.38.)
		assert!(out.iter().all(|p| (p.length() - 100.0).abs() < 0.5), "smooth between points");
	}
}
