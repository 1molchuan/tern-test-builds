//! Hold-to-snap shape recognition: a stroke held still at its end becomes
//! the shape it resembles.
//!
//! [`Hold`] times the stillness; [`recognize`] turns the held stroke (with
//! the stroke just before it, when that came within [`MULTI_STROKE_MS`]) into
//! a rectangle, ellipse, triangle, diamond, line or arrow. Closed figures
//! come back as oriented boxes, so a tilted rectangle stays tilted.
//! Scribbles ([`is_scribble`]) never snap.
//!
//! The classifier is the old engines' (a `$1` point-cloud matcher plus
//! corner, loop and line heuristics) with its sloppy-rectangle fix: corners
//! are found at several simplification tolerances and near-collinear ones
//! are merged, so a jittery rectangle is not taken for an ellipse.

mod cloud;
mod hold;
mod scribble;

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use glam::DVec2;

use self::cloud::Template;
pub use self::{
	hold::{ARC_DELAY_MS, HOLD_MS, Hold, HoldState, MIN_POINTS, MOVE_EPSILON_PX},
	scribble::is_scribble,
};
use crate::{geom::Rect, model::Form};

/// A recognition below this confidence leaves the ink alone.
pub const CONFIDENCE: f64 = 0.82;
/// A stroke finished at most this long (ms) before the held one may join
/// it as one figure (two L strokes making a rectangle).
pub const MULTI_STROKE_MS: f64 = 2000.0;

/// A stroke coming back within this share of its diagonal of its start is
/// a closed loop: a square left open for 40% of its last side still closes,
/// a C (half its diagonal) or a U (seven tenths) does not.
const CLOSED_LOOP_RATIO: f64 = 0.32;
/// A loop can only close once the stroke has drawn this share of its
/// length: before that it is still leaving its start.
const LOOP_MIN_SHARE: f64 = 0.5;
const ARROW_MIN_CONFIDENCE: f64 = 0.78;
const LINE_MIN_CONFIDENCE: f64 = 0.72;
const ELLIPSE_MIN_CONFIDENCE: f64 = 0.7;
/// The ellipse template must beat the rectangle's by this much.
const ELLIPSE_OVER_RECT: f64 = 0.005;
/// Closed figures tilted less than this stay axis-aligned.
const MIN_TILT: f64 = 10.0 * PI / 180.0;
/// A tilted reading must fit this much better than the upright one.
const TILT_ADVANTAGE: f64 = 0.85;
/// Evenly spaced samples a closed figure's fit is measured at.
const FIT_SAMPLES: usize = 64;
/// Another figure replaces the heuristics' when its outline strays less
/// than this share of theirs from the stroke.
const FIT_OVERRIDE: f64 = 0.6;
/// The least improvement (share of the box's diagonal) that counts as a
/// better fit.
const FIT_MIN_GAIN: f64 = 0.004;
/// When the heuristics find nothing, the best-fitting figure is taken if
/// the stroke strays at most this share of the box's diagonal from it.
const FIT_FALLBACK: f64 = 0.02;

/// What a stroke was recognized as. Points are local to
/// [`Recognized::origin`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
	/// A box shape spanning `(0, 0)`–`(w, h)`.
	Geo {
		/// Outline.
		form: Form,
		/// Width.
		w:    f64,
		/// Height.
		h:    f64,
	},
	/// A straight line from the origin to `end`.
	Line {
		/// Second end, local.
		end: DVec2,
	},
	/// An arrow from the origin (its tail) to `end` (its tip).
	Arrow {
		/// Tip, local.
		end: DVec2,
	},
}

/// A recognized figure, placed like a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recognized {
	/// The figure.
	pub kind:     Kind,
	/// Page position of the local origin.
	pub origin:   DVec2,
	/// Rotation about the origin, radians, clockwise.
	pub rotation: f64,
	/// Confidence, `0..=1` (at least [`CONFIDENCE`]).
	pub score:    f64,
	/// How many of the given strokes, counted from the last, the figure
	/// replaces (1, or 2 for a two-stroke figure).
	pub strokes:  usize,
}

/// The figure the last of `strokes` (page points) draws, alone or joined
/// with the one before it.
///
/// `None` when nothing is confident enough. Pass the previous stroke only
/// when it finished within [`MULTI_STROKE_MS`].
#[must_use]
pub fn recognize(strokes: &[&[DVec2]]) -> Option<Recognized> {
	let (&last, earlier) = strokes.split_last()?;
	let single = figure(last).filter(|r| r.score >= CONFIDENCE);
	let joined = earlier
		.last()
		.and_then(|prev| figure(&join(prev, last)))
		.filter(|r| r.score >= CONFIDENCE)
		.map(|r| Recognized { strokes: 2, ..r });
	match (single, joined) {
		(Some(single), Some(joined)) => Some(if joined.score >= single.score {
			joined
		} else {
			single
		}),
		(single, joined) => single.or(joined),
	}
}

/// `prev` then `next`, `next` reversed when that brings its start nearer to
/// where `prev` ended.
fn join(prev: &[DVec2], next: &[DVec2]) -> Vec<DVec2> {
	let mut points = Vec::with_capacity(prev.len() + next.len());
	points.extend_from_slice(prev);
	match (prev.last(), next.first(), next.last()) {
		(Some(end), Some(a), Some(b)) if end.distance(*b) < end.distance(*a) => {
			points.extend(next.iter().rev());
		},
		_ => points.extend_from_slice(next),
	}
	points
}

/// One stroke's figure, whatever its confidence.
fn figure(points: &[DVec2]) -> Option<Recognized> {
	if points.len() < MIN_POINTS {
		return None;
	}
	let bounds = Rect::from_points(points.iter().copied())?;
	let diag = bounds.w.hypot(bounds.h);
	if diag < 8.0 || cloud::length(points) < 8.0 || is_scribble(points) {
		return None;
	}
	let cloud = cloud::prepare(points);
	let (first, last) = (points[0], points[points.len() - 1]);
	let closed = closed_loop(points, diag);
	let open = |kind, origin, score| Recognized { kind, origin, rotation: 0.0, score, strokes: 1 };

	if closed.is_none()
		&& let Some((score, tail, tip)) = arrow(points, diag, &cloud)
		&& score >= ARROW_MIN_CONFIDENCE
	{
		return Some(open(Kind::Arrow { end: tip - tail }, tail, score));
	}
	let line = line_confidence(points);
	let line = if line == 0.0 {
		0.0
	} else {
		line.max(cloud::confidence(&cloud, Template::Line))
	};
	if line >= LINE_MIN_CONFIDENCE {
		return Some(open(Kind::Line { end: last - first }, first, line));
	}
	closed_figure(closed?)
}

/// The loop a stroke draws, cut where it comes back closest to its start
/// (a hand closing a figure runs on past where it began, along the first
/// edge); `None` when it never comes back within [`CLOSED_LOOP_RATIO`] of
/// its diagonal `diag`, or when what follows the cut leaves the loop's
/// beginning instead of retracing it (an arrow drawn head first passes its
/// start on the way down its stem).
fn closed_loop(points: &[DVec2], diag: f64) -> Option<&[DVec2]> {
	let start = *points.first()?;
	let total = cloud::length(points);
	let mut travelled = 0.0;
	let mut best: Option<(usize, f64)> = None;
	for (i, pair) in points.windows(2).enumerate() {
		travelled += pair[0].distance(pair[1]);
		if travelled < total * LOOP_MIN_SHARE {
			continue;
		}
		let d = pair[1].distance(start);
		if best.is_none_or(|(_, b)| d < b) {
			best = Some((i + 1, d));
		}
	}
	let (end, d) = best?;
	let near = CLOSED_LOOP_RATIO * diag;
	let (cut, rest) = points.split_at(end + 1);
	let retraces = rest.iter().all(|&p| {
		cut.windows(2)
			.any(|edge| segment_distance(p, edge[0], edge[1]) <= near)
	});
	(d <= near && retraces).then_some(cut)
}

/// A closed stroke as an upright or tilted box figure, whichever reading
/// fits the stroke better (the upright one unless the tilted one is clearly
/// better).
fn closed_figure(points: &[DVec2]) -> Option<Recognized> {
	let center = points.iter().copied().sum::<DVec2>() / points.len() as f64;
	let samples = cloud::resample(points, FIT_SAMPLES);
	let upright = classify(points, &samples, center, 0.0);
	let tilt = hull_tilt(points);
	let tilted = (tilt.abs() >= MIN_TILT)
		.then(|| classify(points, &samples, center, tilt))
		.flatten()
		// A tilted diamond is a tilted rectangle's frame misread.
		.filter(|(_, form, _)| *form != Form::Diamond);
	let (frame, form, score) = match (upright, tilted) {
		(Some(u), Some(t)) => {
			if fits_better(&t.0, &u.0, TILT_ADVANTAGE) {
				t
			} else {
				u
			}
		},
		(u, t) => u.or(t)?,
	};
	Some(Recognized {
		kind: Kind::Geo { form, w: frame.w.max(1.0), h: frame.h.max(1.0) },
		origin: frame.origin,
		rotation: frame.rotation,
		score,
		strokes: 1,
	})
}

/// The closed figure the points draw in the frame turned by `rotation`
/// about `center`: the old engines' heuristics propose one, and how closely
/// each figure's outline follows the stroke (`samples`, evenly spaced)
/// corrects them where they misread jitter as corners or corners as curves.
fn classify(
	points: &[DVec2],
	samples: &[DVec2],
	center: DVec2,
	rotation: f64,
) -> Option<(Frame, Form, f64)> {
	let turn = DVec2::from_angle(-rotation);
	let local: Vec<DVec2> = points.iter().map(|&p| turn.rotate(p - center)).collect();
	let proposal = propose(&local);
	let fits = [Form::Rect, Form::Ellipse, Form::Triangle, Form::Diamond]
		.map(|form| (fit(points, samples, center, form, rotation), form));
	let (best, best_form) = *fits
		.iter()
		.min_by(|a, b| a.0.error.total_cmp(&b.0.error))
		.expect("four figures");
	let Some((form, score)) = proposal else {
		let diag = best.w.hypot(best.h);
		return (best.error <= FIT_FALLBACK * diag).then_some((best, best_form, CONFIDENCE));
	};
	let proposed = fits
		.iter()
		.find(|(_, f)| *f == form)
		.expect("every form is fitted")
		.0;
	Some(if best_form != form && fits_better(&best, &proposed, FIT_OVERRIDE) {
		(best, best_form, score.max(CONFIDENCE))
	} else {
		(proposed, form, score)
	})
}

/// Whether `a` strays less than `ratio` of `b`'s error from the stroke, by
/// a margin that rounding cannot fake.
fn fits_better(a: &Frame, b: &Frame, ratio: f64) -> bool {
	a.error < b.error * ratio && b.error - a.error > FIT_MIN_GAIN * b.w.hypot(b.h)
}

/// The old engines' closed-figure classifier, in the points' own axes.
fn propose(points: &[DVec2]) -> Option<(Form, f64)> {
	let bounds = Rect::from_points(points.iter().copied())?;
	let cloud = cloud::prepare(points);
	let cloud_confidence = cloud::best(&cloud, &Template::CLOSED);
	if let Some(form) = polygon_form(&corners(points, bounds), bounds) {
		return Some((form, cloud_confidence.max(CONFIDENCE)));
	}
	let ellipse = ellipse_confidence(points, bounds);
	let ellipse_template = cloud::confidence(&cloud, Template::Ellipse);
	let rect_template = cloud::confidence(&cloud, Template::Rect);
	(ellipse >= ELLIPSE_MIN_CONFIDENCE && ellipse_template >= rect_template + ELLIPSE_OVER_RECT)
		.then(|| (Form::Ellipse, ellipse_template.max(ellipse)))
}

/// A box placed around a figure: rotation, page origin, size and how far
/// the stroke strays from the figure's outline in it (mean distance).
#[derive(Clone, Copy, Debug)]
struct Frame {
	rotation: f64,
	origin:   DVec2,
	w:        f64,
	h:        f64,
	error:    f64,
}

/// The box around `points` turned by `rotation` (about `center`), with the
/// mean distance of `samples` from `form`'s outline in it. A triangle tries
/// the four quarter turns of the box and keeps the one its apex and base
/// fit best.
fn fit(points: &[DVec2], samples: &[DVec2], center: DVec2, form: Form, rotation: f64) -> Frame {
	let turns: &[f64] = if form == Form::Triangle {
		&[0.0, FRAC_PI_2, PI, -FRAC_PI_2]
	} else {
		&[0.0]
	};
	turns
		.iter()
		.map(|turn| {
			let rotation = normalize_angle(rotation + turn);
			let back = DVec2::from_angle(-rotation);
			let b =
				Rect::from_points(points.iter().map(|&p| back.rotate(p - center))).unwrap_or_default();
			let outline = outline(form, b);
			let error = samples
				.iter()
				.map(|&p| distance_to_loop(back.rotate(p - center), &outline))
				.sum::<f64>()
				/ samples.len() as f64;
			let origin = center + DVec2::from_angle(rotation).rotate(b.min());
			Frame { rotation, origin, w: b.w, h: b.h, error }
		})
		.min_by(|a, b| a.error.total_cmp(&b.error))
		.expect("at least one turn")
}

/// `form`'s outline in box `b`, as a closed polygon.
fn outline(form: Form, b: Rect) -> Vec<DVec2> {
	let at = |x: f64, y: f64| DVec2::new(b.x + b.w * x, b.y + b.h * y);
	match form {
		Form::Rect => b.corners().to_vec(),
		Form::Diamond => vec![at(0.5, 0.0), at(1.0, 0.5), at(0.5, 1.0), at(0.0, 0.5)],
		Form::Triangle => vec![at(0.5, 0.0), at(1.0, 1.0), at(0.0, 1.0)],
		Form::Ellipse => (0..48)
			.map(|i| {
				let d = DVec2::from_angle(f64::from(i) / 48.0 * TAU);
				at(0.5 + 0.5 * d.x, 0.5 + 0.5 * d.y)
			})
			.collect(),
	}
}

fn distance_to_loop(p: DVec2, outline: &[DVec2]) -> f64 {
	(0..outline.len())
		.map(|i| segment_distance(p, outline[i], outline[(i + 1) % outline.len()]))
		.fold(f64::INFINITY, f64::min)
}

fn segment_distance(p: DVec2, a: DVec2, b: DVec2) -> f64 {
	let d = b - a;
	let t = if d == DVec2::ZERO {
		0.0
	} else {
		((p - a).dot(d) / d.length_squared()).clamp(0.0, 1.0)
	};
	p.distance(a + d * t)
}

/// `angle` in `(-π, π]`.
fn normalize_angle(angle: f64) -> f64 {
	let a = angle.rem_euclid(TAU);
	if a > PI { a - TAU } else { a }
}

/// The tilt of the smallest-area box around the points, in `(-45°, 45°]`.
fn hull_tilt(points: &[DVec2]) -> f64 {
	let hull = convex_hull(points);
	if hull.len() < 3 {
		return 0.0;
	}
	let mut best = (f64::INFINITY, 0.0);
	for i in 0..hull.len() {
		let edge = hull[(i + 1) % hull.len()] - hull[i];
		if edge == DVec2::ZERO {
			continue;
		}
		let angle = edge.y.atan2(edge.x);
		let back = DVec2::from_angle(-angle);
		let b = Rect::from_points(hull.iter().map(|&p| back.rotate(p))).unwrap_or_default();
		if b.w * b.h < best.0 {
			best = (b.w * b.h, angle);
		}
	}
	let tilt = best.1 - FRAC_PI_2 * (best.1 / FRAC_PI_2).round();
	if tilt <= -PI / 4.0 {
		tilt + FRAC_PI_2
	} else {
		tilt
	}
}

/// Andrew's monotone chain, counter-clockwise without repeats.
fn convex_hull(points: &[DVec2]) -> Vec<DVec2> {
	let mut sorted = points.to_vec();
	sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
	sorted.dedup();
	if sorted.len() < 3 {
		return sorted;
	}
	let cross = |o: DVec2, a: DVec2, b: DVec2| (a - o).perp_dot(b - o);
	let reversed: Vec<DVec2> = sorted.iter().rev().copied().collect();
	let mut hull: Vec<DVec2> = Vec::with_capacity(sorted.len() * 2);
	// Lower chain, then upper; each ends where the other starts.
	for pass in [&sorted, &reversed] {
		let floor = hull.len() + 2;
		for &p in pass {
			while hull.len() >= floor && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
				hull.pop();
			}
			hull.push(p);
		}
		hull.pop();
	}
	hull
}

fn perpendicular_distance(p: DVec2, a: DVec2, b: DVec2) -> f64 {
	let d = b - a;
	let length = d.length();
	if length == 0.0 {
		p.distance(a)
	} else {
		d.perp_dot(a - p).abs() / length
	}
}

fn max_perpendicular_distance(points: &[DVec2], a: DVec2, b: DVec2) -> f64 {
	points
		.iter()
		.map(|&p| perpendicular_distance(p, a, b))
		.fold(0.0, f64::max)
}

/// Ramer–Douglas–Peucker simplification.
fn rdp(points: &[DVec2], epsilon: f64) -> Vec<DVec2> {
	if points.len() < 3 {
		return points.to_vec();
	}
	let (first, last) = (points[0], points[points.len() - 1]);
	let (index, distance) = points[1..points.len() - 1]
		.iter()
		.enumerate()
		.map(|(i, &p)| (i + 1, perpendicular_distance(p, first, last)))
		.fold((0, 0.0), |best, next| if next.1 > best.1 { next } else { best });
	if distance > epsilon {
		let mut left = rdp(&points[..=index], epsilon);
		left.pop();
		left.extend(rdp(&points[index..], epsilon));
		left
	} else {
		vec![first, last]
	}
}

/// A closed stroke's corners: simplified at growing tolerances until three
/// or four remain once near-collinear bends merge into their edges; empty
/// when no tolerance gets there.
///
/// The loop is walked from its point farthest from the center (a corner, if
/// it has any) round to the same point: simplifying from wherever the pen
/// started would hang every chord on that seam, and a corner near it would
/// be lost.
fn corners(points: &[DVec2], bounds: Rect) -> Vec<DVec2> {
	let diag = bounds.w.hypot(bounds.h);
	let center = bounds.center();
	let far = (0..points.len())
		.max_by(|&a, &b| {
			points[a]
				.distance(center)
				.total_cmp(&points[b].distance(center))
		})
		.unwrap_or_default();
	let ring: Vec<DVec2> = points[far..]
		.iter()
		.chain(&points[..=far])
		.copied()
		.collect();
	for factor in [0.04, 0.055, 0.075] {
		let mut simplified = rdp(&ring, (factor * diag).max(1.0));
		if simplified.len() >= 2
			&& simplified[0].distance(simplified[simplified.len() - 1]) <= CLOSED_LOOP_RATIO * diag
		{
			simplified.pop();
		}
		merge_collinear(&mut simplified, (0.03 * diag).max(4.0));
		if matches!(simplified.len(), 3 | 4) {
			return simplified;
		}
	}
	Vec::new()
}

fn merge_collinear(corners: &mut Vec<DVec2>, tolerance: f64) {
	while corners.len() > 3 {
		let n = corners.len();
		let Some(index) = (0..n).find(|&i| {
			perpendicular_distance(corners[i], corners[(i + n - 1) % n], corners[(i + 1) % n])
				<= tolerance
		}) else {
			return;
		};
		corners.remove(index);
	}
}

/// Three corners make a triangle; four vote for a rectangle (near the
/// box's corners) or a diamond (near its edges' midpoints).
fn polygon_form(corners: &[DVec2], bounds: Rect) -> Option<Form> {
	match corners.len() {
		3 => return Some(Form::Triangle),
		4 => {},
		_ => return None,
	}
	let threshold = (0.24 * bounds.w.min(bounds.h)).max(4.0);
	let box_corners = bounds.corners();
	let c = bounds.center();
	let (lo, hi) = (bounds.min(), bounds.max());
	let midpoints =
		[DVec2::new(c.x, lo.y), DVec2::new(hi.x, c.y), DVec2::new(c.x, hi.y), DVec2::new(lo.x, c.y)];
	let near = |p: DVec2, targets: &[DVec2]| {
		targets
			.iter()
			.map(|t| p.distance(*t))
			.fold(f64::INFINITY, f64::min)
			<= threshold
	};
	let rect = corners.iter().filter(|&&p| near(p, &box_corners)).count();
	let diamond = corners.iter().filter(|&&p| near(p, &midpoints)).count();
	if rect < 2 && diamond < 2 {
		return None;
	}
	Some(if diamond > rect {
		Form::Diamond
	} else {
		Form::Rect
	})
}

/// How evenly the points sit on the ellipse inscribed in the bounds.
fn ellipse_confidence(points: &[DVec2], bounds: Rect) -> f64 {
	let half = DVec2::new(bounds.w, bounds.h) / 2.0;
	if half.x == 0.0 || half.y == 0.0 {
		return 0.0;
	}
	let c = bounds.center();
	let n = points.len() as f64;
	let radius = |p: &DVec2| ((*p - c) / half).length();
	let mean = points.iter().map(radius).sum::<f64>() / n;
	let stdev = (points
		.iter()
		.map(|p| (radius(p) - mean).powi(2))
		.sum::<f64>()
		/ n)
		.sqrt();
	if !(0.68..=1.18).contains(&mean) || stdev > 0.24 {
		return 0.0;
	}
	(1.0 - (1.0 - mean).abs() - stdev * 2.0).clamp(0.0, 1.0)
}

/// Straight and direct: zero unless the stroke strays at most 8% of its
/// span and its span is at least 96% of its length.
fn line_confidence(points: &[DVec2]) -> f64 {
	let (first, last) = (points[0], points[points.len() - 1]);
	let (length, span) = (cloud::length(points), first.distance(last));
	if length == 0.0 || span == 0.0 {
		return 0.0;
	}
	let straightness = max_perpendicular_distance(points, first, last) / span;
	let directness = span / length;
	if straightness > 0.08 || directness < 0.96 {
		return 0.0;
	}
	(1.0 - straightness * 4.0 - (1.0 - directness) * 2.0).clamp(0.0, 1.0)
}

/// An arrow drawn either way: its confidence, tail and tip.
fn arrow(points: &[DVec2], diag: f64, cloud: &[DVec2]) -> Option<(f64, DVec2, DVec2)> {
	let reversed: Vec<DVec2> = points.iter().rev().copied().collect();
	let forward = arrow_hooks(points, diag);
	let backward = arrow_hooks(&reversed, diag);
	let (hooks, tail, tip) = match (forward, backward) {
		(Some(f), Some(b)) => {
			if b.0 > f.0 {
				b
			} else {
				f
			}
		},
		(f, b) => f.or(b)?,
	};
	Some((hooks.max(cloud::confidence(cloud, Template::Arrow)), tail, tip))
}

/// A straight stem from the first point to the farthest one, then at least
/// one hook turning back from it: confidence, tail, tip.
fn arrow_hooks(points: &[DVec2], diag: f64) -> Option<(f64, DVec2, DVec2)> {
	let epsilon = (0.04 * diag).max(1.0);
	let simplified = rdp(points, epsilon);
	if simplified.len() < 4 {
		return None;
	}
	let first = simplified[0];
	let reach = simplified
		.iter()
		.map(|p| p.distance(first))
		.fold(0.0, f64::max);
	// The tip is where the stem first gets (about) farthest: a head drawn
	// as two hooks comes back to the tip between them, maybe a little
	// farther out, and that second visit must not swallow the first hook.
	let tip_index = simplified
		.iter()
		.position(|p| p.distance(first) >= reach - epsilon)?;
	let stem = simplified[tip_index].distance(first);
	if tip_index == 0 || stem < 8.0 {
		return None;
	}
	let tip = simplified[tip_index];
	let deviation = max_perpendicular_distance(&simplified[..=tip_index], first, tip) / stem;
	if deviation > 0.12 {
		return None;
	}
	let u = (tip - first) / stem;
	let hooks = simplified[tip_index + 1..]
		.iter()
		.filter(|&&head| {
			let v = head - tip;
			let length = v.length();
			if length < 0.08 * stem || length > 0.45 * stem {
				return false;
			}
			-v.dot(u) / length >= 0.45 && v.perp_dot(u).abs() / length >= 0.25
		})
		.count();
	if hooks == 0 {
		return None;
	}
	let confidence = (0.78 + hooks.min(2) as f64 * 0.08 - deviation).clamp(0.0, 1.0);
	Some((confidence, first, tip))
}

#[cfg(test)]
mod tests;
