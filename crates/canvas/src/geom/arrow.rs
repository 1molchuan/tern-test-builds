//! Arrow and line geometry: routes, default bends, heads and the label
//! position.

use glam::DVec2;

use super::{
	Cap, Paint, Part, Path, Rect,
	flatten::{Polyline, flatten},
};
use crate::model::{Arrow, Color, Dash, Head, Heads, Route};

/// Flattening tolerance for route geometry (hit tests, bounds, labels).
pub(super) const ROUTE_TOLERANCE: f64 = 0.1;
/// Arrow label font size the label box estimate assumes.
const LABEL_SIZE: f64 = 14.0;
/// Average glyph advance per character, in ems, for the estimate.
const LABEL_ADVANCE: f64 = 0.62;
/// Label line height, in ems.
const LABEL_LINE: f64 = 1.2;
/// Label chip padding: horizontal, vertical.
const LABEL_PAD: DVec2 = DVec2::new(8.0, 4.0);

/// Head size: an explicit finite positive size wins, else `max(8, 4w)` for
/// stroke width `w` (no upper clamp).
#[must_use]
pub fn head_size(heads: &Heads, width: f32) -> f64 {
	match heads.size {
		Some(s) if s.is_finite() && s > 0.0 => f64::from(s),
		_ => (f64::from(width) * 4.0).max(8.0),
	}
}

/// The default bend of a route from `start` to `end`: the midpoint, except
/// a curve, which bows perpendicular by `min(96, max(32, len·0.28))`.
#[must_use]
pub fn default_bend(start: DVec2, end: DVec2, route: Route) -> DVec2 {
	let mid = (start + end) * 0.5;
	let d = end - start;
	let length = d.length();
	if route != Route::Curve || length == 0.0 {
		return mid;
	}
	let offset = (length * 0.28).clamp(32.0, 96.0);
	DVec2::new(mid.x - d.y / length * offset, mid.y + d.x / length * offset)
}

/// The arrow's control point: its bend, else the route's default. This is
/// where the editor draws the bend handle.
#[must_use]
pub fn control(arrow: &Arrow) -> DVec2 {
	arrow
		.bend
		.unwrap_or_else(|| default_bend(arrow.start.point, arrow.end.point, arrow.route))
}

/// The arrow's route, local.
///
/// Straight segments through the waypoints; a
/// curve bowing through its control (a quadratic) or, with waypoints, a
/// Catmull-Rom curve through them; an elbow `start → (bend.x, start.y) →
/// (bend.x, end.y) → end`, or straight legs through explicit waypoints.
#[must_use]
pub fn route(arrow: &Arrow) -> Path {
	let mut through = Vec::with_capacity(arrow.waypoints.len() + 2);
	through.push(arrow.start.point);
	through.extend_from_slice(&arrow.waypoints);
	through.push(arrow.end.point);
	match arrow.route {
		Route::Straight => Path::polyline(&through, false),
		Route::Curve if through.len() > 2 => catmull_rom(&through, false),
		Route::Curve => {
			let mut path = Path::default();
			path
				.move_to(arrow.start.point)
				.quad_to(control(arrow), arrow.end.point);
			path
		},
		Route::Elbow if arrow.waypoints.is_empty() => {
			let (s, e, b) = (arrow.start.point, arrow.end.point, control(arrow));
			Path::polyline(&[s, DVec2::new(b.x, s.y), DVec2::new(b.x, e.y), e], false)
		},
		Route::Elbow => Path::polyline(&through, false),
	}
}

/// A Catmull-Rom curve through `points` as cubics (end tangents clamped
/// for open curves, periodic for closed ones).
pub(super) fn catmull_rom(points: &[DVec2], closed: bool) -> Path {
	let n = points.len();
	let mut path = Path::default();
	let Some(&first) = points.first() else {
		return path;
	};
	path.move_to(first);
	let spans = if closed { n } else { n - 1 };
	let at = |i: isize| -> DVec2 {
		if closed {
			points[i.rem_euclid(n as isize) as usize]
		} else {
			points[i.clamp(0, n as isize - 1) as usize]
		}
	};
	for i in 0..spans as isize {
		let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
		path.cubic_to(p1 + (p2 - p0) / 6.0, p2 - (p3 - p1) / 6.0, p2);
	}
	if closed {
		path.close();
	}
	path
}

/// The flattened route.
pub(super) fn route_line(arrow: &Arrow) -> Polyline {
	flatten(&route(arrow), ROUTE_TOLERANCE)
		.into_iter()
		.next()
		.unwrap_or_default()
}

/// The point halfway along the route by length, where the label sits.
#[must_use]
pub fn arrow_label_at(arrow: &Arrow) -> DVec2 {
	let line = route_line(arrow);
	line.at_length(line.length() * 0.5)
}

/// An estimate of the label chip's box; `None` without a label.
///
/// 14 px text, `0.62em` per char, lines split at `\n`, `8×4` padding,
/// centered at [`arrow_label_at`]. Bounds and hit tests use it so they do not
/// depend on text shaping.
#[must_use]
pub fn label_box(arrow: &Arrow) -> Option<Rect> {
	let text = arrow.label.trim();
	if text.is_empty() {
		return None;
	}
	let chars = text
		.split('\n')
		.map(|l| l.chars().count())
		.max()
		.unwrap_or(0);
	let lines = text.split('\n').count();
	let size =
		DVec2::new(chars as f64 * LABEL_SIZE * LABEL_ADVANCE, lines as f64 * LABEL_SIZE * LABEL_LINE)
			+ LABEL_PAD * 2.0;
	let c = arrow_label_at(arrow);
	Some(Rect::new(c.x - size.x * 0.5, c.y - size.y * 0.5, size.x, size.y))
}

/// The geometry of one head at `tip`, approached from `from`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum HeadShape {
	/// A stroked polyline.
	Stroked(Vec<DVec2>),
	/// A filled closed polygon.
	Filled(Vec<DVec2>),
	/// A filled disc.
	Dot(DVec2, f64),
}

/// The head of `kind` at `tip`, pointing away from `from`; `None` for no
/// head or a degenerate direction. Wings sit at `tip − u·size ± n·0.45size`;
/// the bar spans `±0.5size` through the tip; the dot has radius `0.4size`
/// with its rim on the tip; the diamond runs tip → wing at half depth →
/// back → wing.
pub(super) fn head(kind: Head, from: DVec2, tip: DVec2, size: f64) -> Option<HeadShape> {
	let dir = (tip - from).try_normalize()?;
	let normal = DVec2::new(dir.y, -dir.x);
	let back = tip - dir * size;
	let wings = (back + normal * size * 0.45, back - normal * size * 0.45);
	Some(match kind {
		Head::None => return None,
		Head::Open => HeadShape::Stroked(vec![wings.0, tip, wings.1]),
		Head::Filled => HeadShape::Filled(vec![tip, wings.0, wings.1]),
		Head::Bar => HeadShape::Stroked(vec![tip + normal * size * 0.5, tip - normal * size * 0.5]),
		Head::Dot => HeadShape::Dot(tip - dir * size * 0.4, size * 0.4),
		Head::Diamond => {
			let mid = tip - dir * size * 0.5;
			let n = normal * size * 0.45;
			HeadShape::Filled(vec![tip, mid + n, back, mid - n])
		},
	})
}

impl HeadShape {
	/// The head as a hit/brush contour.
	pub(super) fn polyline(&self) -> Polyline {
		match self {
			Self::Stroked(points) => Polyline { points: points.clone(), closed: false },
			Self::Filled(points) => Polyline { points: points.clone(), closed: true },
			Self::Dot(c, r) => Polyline {
				points: (0..16)
					.map(|i| *c + DVec2::from_angle(f64::from(i) / 16.0 * std::f64::consts::TAU) * *r)
					.collect(),
				closed: true,
			},
		}
	}

	/// The head as a painted part.
	pub(super) fn part(&self, color: Color, width: f32) -> Part {
		match self {
			Self::Stroked(points) => Part {
				path:  Path::polyline(points, false),
				paint: Paint::Stroke { color, width, dash: Dash::Solid, cap: Cap::Round },
			},
			Self::Filled(points) => {
				Part { path: Path::polyline(points, true), paint: Paint::Fill(color) }
			},
			Self::Dot(c, r) => {
				Part { path: super::ellipse_path(*c - *r, *c + *r), paint: Paint::Fill(color) }
			},
		}
	}
}

/// The heads of a polyline route `points` (start head, end head), aimed
/// along the last distinct vertex so duplicate elbow corners still point
/// the right way.
pub(super) fn heads(points: &[DVec2], heads: &Heads, size: f64) -> [Option<HeadShape>; 2] {
	let start = points.first().and_then(|&tip| {
		let from = points.iter().copied().find(|p| p.distance(tip) > 1e-9)?;
		head(heads.start, from, tip, size)
	});
	let end = points.last().and_then(|&tip| {
		let from = points
			.iter()
			.rev()
			.copied()
			.find(|p| p.distance(tip) > 1e-9)?;
		head(heads.end, from, tip, size)
	});
	[start, end]
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::{Stroke, Terminal};

	fn arrow(route: Route, end: DVec2) -> Arrow {
		Arrow {
			start: Terminal { point: DVec2::ZERO, bind: None },
			end: Terminal { point: end, bind: None },
			route,
			bend: None,
			waypoints: Vec::new(),
			stroke: Stroke::default(),
			heads: Heads { end: Head::Open, ..Heads::default() },
			label: String::new(),
		}
	}

	#[test]
	fn straight_ignores_bend_and_passes_waypoints() {
		let mut a = arrow(Route::Straight, DVec2::new(120.0, 0.0));
		a.bend = Some(DVec2::new(60.0, 50.0));
		assert_eq!(route(&a), Path::polyline(&[DVec2::ZERO, DVec2::new(120.0, 0.0)], false));
		a.waypoints = vec![DVec2::new(60.0, 40.0)];
		assert_eq!(route_line(&a).points.len(), 3);
	}

	#[test]
	fn curve_bows_by_the_default_offset() {
		let a = arrow(Route::Curve, DVec2::new(200.0, 0.0));
		// 200·0.28 = 56, perpendicular (+y for a +x arrow)
		assert!((control(&a) - DVec2::new(100.0, 56.0)).length() < 1e-9);
		// a quadratic's midpoint is half way to its control
		assert!((arrow_label_at(&a) - DVec2::new(100.0, 28.0)).length() < 0.5);
		let short = arrow(Route::Curve, DVec2::new(10.0, 0.0));
		assert_eq!(control(&short).y, 32.0);
		let long = arrow(Route::Curve, DVec2::new(1000.0, 0.0));
		assert_eq!(control(&long).y, 96.0);
		let mut through = arrow(Route::Curve, DVec2::new(200.0, 0.0));
		through.waypoints = vec![DVec2::new(100.0, -50.0)];
		let line = route_line(&through);
		assert!(
			line
				.points
				.iter()
				.any(|p| p.distance(DVec2::new(100.0, -50.0)) < 0.2)
		);
	}

	#[test]
	fn elbow_routes_through_the_bend_column() {
		let mut a = arrow(Route::Elbow, DVec2::new(100.0, 80.0));
		a.bend = Some(DVec2::new(30.0, 999.0));
		let expect =
			[DVec2::ZERO, DVec2::new(30.0, 0.0), DVec2::new(30.0, 80.0), DVec2::new(100.0, 80.0)];
		assert_eq!(route(&a), Path::polyline(&expect, false));
		// default bend: the midpoint column
		let b = arrow(Route::Elbow, DVec2::new(100.0, 80.0));
		assert_eq!(route_line(&b).points[1], DVec2::new(50.0, 0.0));
	}

	#[test]
	fn heads_match_the_old_geometry() {
		let (from, tip) = (DVec2::ZERO, DVec2::new(100.0, 0.0));
		let Some(HeadShape::Stroked(w)) = head(Head::Open, from, tip, 10.0) else {
			panic!()
		};
		assert_eq!(w[1], tip);
		assert!(
			(w[0].x - 90.0).abs() < 1e-9
				&& (w[0].y + w[2].y).abs() < 1e-9
				&& (w[0].y.abs() - 4.5).abs() < 1e-9
		);
		let Some(HeadShape::Dot(c, r)) = head(Head::Dot, from, tip, 10.0) else {
			panic!()
		};
		assert_eq!((c, r), (DVec2::new(96.0, 0.0), 4.0));
		let Some(HeadShape::Filled(d)) = head(Head::Diamond, from, tip, 10.0) else {
			panic!()
		};
		assert_eq!(d[2], DVec2::new(90.0, 0.0));
		assert!((d[1].x - 95.0).abs() < 1e-9);
		let Some(HeadShape::Stroked(bar)) = head(Head::Bar, from, tip, 10.0) else {
			panic!()
		};
		assert!((bar[0].y.abs() - 5.0).abs() < 1e-9 && bar[0].x == 100.0);
		assert!(head(Head::Filled, tip, tip, 10.0).is_none());
		assert!(head(Head::None, from, tip, 10.0).is_none());
		assert_eq!(head_size(&Heads::default(), 1.0), 8.0);
		assert_eq!(head_size(&Heads::default(), 12.0), 48.0);
		assert_eq!(head_size(&Heads { size: Some(17.0), ..Heads::default() }, 2.0), 17.0);
		assert_eq!(head_size(&Heads { size: Some(-1.0), ..Heads::default() }, 2.0), 8.0);
	}

	#[test]
	fn elbow_heads_skip_duplicate_corners() {
		// bend column at the end's x: the last corner coincides with the tip
		let mut a = arrow(Route::Elbow, DVec2::new(100.0, 80.0));
		a.bend = Some(DVec2::new(100.0, 0.0));
		let line = route_line(&a);
		let [_, end] = heads(&line.points, &a.heads, 10.0);
		let Some(HeadShape::Stroked(w)) = end else {
			panic!()
		};
		assert!((w[0].y - 70.0).abs() < 1e-9, "aims down the vertical leg");
	}

	#[test]
	fn label_box_estimate() {
		let mut a = arrow(Route::Straight, DVec2::new(200.0, 0.0));
		assert!(label_box(&a).is_none());
		a.label = "ab\nabcd".into();
		let b = label_box(&a).unwrap();
		assert!((b.w - (4.0 * 14.0 * 0.62 + 16.0)).abs() < 1e-9);
		assert!((b.h - (2.0 * 14.0 * 1.2 + 8.0)).abs() < 1e-9);
		assert!((b.center() - DVec2::new(100.0, 0.0)).length() < 1e-9);
	}
}
