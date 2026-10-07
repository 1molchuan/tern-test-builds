//! The per-kind implementations behind the module's public functions.

use glam::DVec2;

use super::{
	Blend, Cap, HIGHLIGHTER_ALPHA, Hit, Outline, Paint, Part, Path, Rect,
	arrow::{self, HeadShape, route_line},
	flatten::{
		Polyline, flatten, polygon_contains, ray_exit, segment_segment_distance, segments_cross,
	},
	sketch::{self, Rng},
};
use crate::{
	ink,
	model::{Bind, Color, Curve, Form, Kind, Look, Pen, Shape, Stroke},
};

/// Flattening tolerance of outlines used for hit tests and bindings.
const TOLERANCE: f64 = 0.1;
/// Bézier circle constant.
const KAPPA: f64 = 0.552_284_749_830_793_4;
/// Segments of the ellipse polygon hachure fills clip to.
const ELLIPSE_HACHURE_SEGMENTS: usize = 48;

/// The ellipse inscribed in the box from `a` to `b`, as four cubics.
pub(super) fn ellipse_path(a: DVec2, b: DVec2) -> Path {
	let c = (a + b) * 0.5;
	let r = (b - a) * 0.5;
	let k = r * KAPPA;
	let mut path = Path::default();
	path
		.move_to(DVec2::new(c.x + r.x, c.y))
		.cubic_to(
			DVec2::new(c.x + r.x, c.y + k.y),
			DVec2::new(c.x + k.x, c.y + r.y),
			DVec2::new(c.x, c.y + r.y),
		)
		.cubic_to(
			DVec2::new(c.x - k.x, c.y + r.y),
			DVec2::new(c.x - r.x, c.y + k.y),
			DVec2::new(c.x - r.x, c.y),
		)
		.cubic_to(
			DVec2::new(c.x - r.x, c.y - k.y),
			DVec2::new(c.x - k.x, c.y - r.y),
			DVec2::new(c.x, c.y - r.y),
		)
		.cubic_to(
			DVec2::new(c.x + k.x, c.y - r.y),
			DVec2::new(c.x + r.x, c.y - k.y),
			DVec2::new(c.x + r.x, c.y),
		)
		.close();
	path
}

/// The vertices of a straight-sided form in its `w`×`h` box.
fn form_vertices(form: Form, w: f64, h: f64) -> Vec<DVec2> {
	match form {
		Form::Rect => vec![DVec2::ZERO, DVec2::new(w, 0.0), DVec2::new(w, h), DVec2::new(0.0, h)],
		Form::Diamond => vec![
			DVec2::new(w * 0.5, 0.0),
			DVec2::new(w, h * 0.5),
			DVec2::new(w * 0.5, h),
			DVec2::new(0.0, h * 0.5),
		],
		Form::Triangle => vec![DVec2::new(w * 0.5, 0.0), DVec2::new(w, h), DVec2::new(0.0, h)],
		Form::Ellipse => (0..ELLIPSE_HACHURE_SEGMENTS)
			.map(|i| {
				let t = i as f64 / ELLIPSE_HACHURE_SEGMENTS as f64 * std::f64::consts::TAU;
				DVec2::new(w * 0.5 * (1.0 + t.cos()), h * 0.5 * (1.0 + t.sin()))
			})
			.collect(),
	}
}

/// A form's clean outline path.
fn form_path(form: Form, w: f64, h: f64) -> Path {
	match form {
		Form::Ellipse => ellipse_path(DVec2::ZERO, DVec2::new(w, h)),
		_ => Path::polyline(&form_vertices(form, w, h), true),
	}
}

/// A curve's path: a segment through two anchors, a quadratic through
/// three, Catmull-Rom through more (periodic when closed).
pub(super) fn curve_path(curve: &Curve) -> Path {
	let p = &curve.points;
	let mut path = match p.len() {
		0..=2 => Path::polyline(p, false),
		3 => {
			let mut path = Path::default();
			path.move_to(p[0]).quad_to(p[1], p[2]);
			path
		},
		_ => return arrow::catmull_rom(p, curve.closed),
	};
	if curve.closed && p.len() >= 3 {
		path.close();
	}
	path
}

/// The vertices the sketch generator follows along a path: quadratics at
/// 24 samples and cubics at 16, as the old engines sampled curves; a closed
/// contour ends on its first vertex.
fn sample(path: &Path) -> Vec<DVec2> {
	let mut out = Vec::new();
	let mut pen = DVec2::ZERO;
	for el in &path.els {
		match *el {
			super::El::Move(p) | super::El::Line(p) => {
				out.push(p);
				pen = p;
			},
			super::El::Quad(c, p) => {
				for i in 1..=24 {
					let t = f64::from(i) / 24.0;
					let u = 1.0 - t;
					out.push(u * u * pen + 2.0 * u * t * c + t * t * p);
				}
				pen = p;
			},
			super::El::Cubic(c1, c2, p) => {
				for i in 1..=16 {
					out.push(super::flatten::cubic_at(pen, c1, c2, p, f64::from(i) / 16.0));
				}
				pen = p;
			},
			super::El::Close => {
				if let Some(&first) = out.first() {
					out.push(first);
				}
			},
		}
	}
	out
}

/// A shape's stroke paint.
const fn stroke_paint(stroke: &Stroke) -> Paint {
	Paint::Stroke { color: stroke.color, width: stroke.width, dash: stroke.dash, cap: Cap::Round }
}

/// Sketch passes as one multi-contour path.
fn passes_path(passes: &[sketch::Stroke]) -> Path {
	let mut path = Path::default();
	for pass in passes {
		path.els.extend(Path::polyline(pass, false).els);
	}
	path
}

/// Hachure fill segments as one stroked part.
fn hachure_part(rng: &mut Rng, vertices: &[DVec2], fill: Color, width: f32) -> Part {
	let gap = (f64::from(width) * 4.0).max(4.0);
	let mut path = Path::default();
	for (a, b) in sketch::hachure(rng, vertices, gap, sketch::HACHURE_ANGLE) {
		path.move_to(a).line_to(b);
	}
	Part {
		path,
		paint: Paint::Stroke {
			color: fill,
			width: (width * 0.6).max(0.5),
			dash:  crate::model::Dash::Solid,
			cap:   Cap::Round,
		},
	}
}

/// A closed, optionally filled outline: clean as fill + stroke, sketch as
/// hachure + wobbly passes (outline drawn from the RNG first, as in TS).
fn closed_parts(
	parts: &mut Vec<Part>,
	clean: Path,
	sketch_passes: Option<(Rng, Vec<sketch::Stroke>, Vec<DVec2>)>,
	stroke: &Stroke,
	fill: Option<Color>,
) {
	match sketch_passes {
		None => {
			if let Some(fill) = fill {
				parts.push(Part { path: clean.clone(), paint: Paint::Fill(fill) });
			}
			parts.push(Part { path: clean, paint: stroke_paint(stroke) });
		},
		Some((mut rng, passes, vertices)) => {
			if let Some(fill) = fill {
				parts.push(hachure_part(&mut rng, &vertices, fill, stroke.width));
			}
			parts.push(Part { path: passes_path(&passes), paint: stroke_paint(stroke) });
		},
	}
}

pub(super) fn frame(shape: &Shape) -> Rect {
	match &shape.kind {
		Kind::Geo(g) => Rect::new(0.0, 0.0, g.w, g.h),
		Kind::Text(t) => Rect::new(0.0, 0.0, t.w, t.h),
		Kind::Image(i) => Rect::new(0.0, 0.0, i.w, i.h),
		Kind::Line(l) => Rect::from_points([l.start, l.end]).unwrap_or_default(),
		Kind::Arrow(a) => Rect::from_points(route_line(a).points).unwrap_or_default(),
		Kind::Polygon(p) => Rect::from_points(p.points.iter().copied()).unwrap_or_default(),
		Kind::Curve(c) => Rect::from_points(
			flatten(&curve_path(c), TOLERANCE)
				.into_iter()
				.flat_map(|l| l.points),
		)
		.unwrap_or_default(),
		Kind::Ink(i) => ink::bounds(i),
		Kind::Group => Rect::default(),
	}
}

pub(super) fn bounds(shape: &Shape) -> Rect {
	let stroked =
		|rect: Rect, stroke: &Stroke| rect.inflate(f64::from(stroke.width) * 0.5 + sketch::MARGIN);
	match &shape.kind {
		Kind::Geo(g) => stroked(frame(shape), &g.stroke),
		Kind::Polygon(p) => stroked(frame(shape), &p.stroke),
		Kind::Curve(c) => stroked(frame(shape), &c.stroke),
		Kind::Line(_) | Kind::Arrow(_) => {
			let sk = skeleton(shape);
			let stroke = match &shape.kind {
				Kind::Line(l) => &l.stroke,
				Kind::Arrow(a) => &a.stroke,
				_ => unreachable!(),
			};
			let lines = sk
				.contours
				.iter()
				.filter(|c| c.edge)
				.flat_map(|c| c.line.points.iter().copied());
			let mut rect = stroked(Rect::from_points(lines).unwrap_or_default(), stroke);
			if let Kind::Arrow(a) = &shape.kind
				&& let Some(label) = arrow::label_box(a)
			{
				rect = rect.union(&label);
			}
			rect
		},
		Kind::Ink(i) => ink::bounds(i),
		Kind::Text(_) | Kind::Image(_) | Kind::Group => frame(shape),
	}
}

pub(super) fn outline(shape: &Shape, look: Look) -> Outline {
	let sketchy = look == Look::Sketch;
	let mut parts = Vec::new();
	let (mut alpha, mut blend) = (1.0, Blend::Normal);
	match &shape.kind {
		Kind::Geo(g) => {
			let passes = sketchy.then(|| {
				let mut rng = Rng::new(sketch::seed(shape.id, [g.form as u8 as f64, g.w, g.h]));
				let passes = match g.form {
					Form::Ellipse => sketch::ellipse(&mut rng, g.w, g.h, 1.0),
					form => sketch::polygon(&mut rng, &form_vertices(form, g.w, g.h), 1.0),
				};
				(rng, passes, form_vertices(g.form, g.w, g.h))
			});
			closed_parts(&mut parts, form_path(g.form, g.w, g.h), passes, &g.stroke, g.fill);
		},
		Kind::Polygon(p) => {
			let passes = sketchy.then(|| {
				let mut rng =
					Rng::new(sketch::seed(shape.id, p.points.iter().flat_map(|q| [q.x, q.y])));
				let passes = sketch::polygon(&mut rng, &p.points, 1.0);
				(rng, passes, p.points.clone())
			});
			closed_parts(&mut parts, Path::polyline(&p.points, true), passes, &p.stroke, p.fill);
		},
		Kind::Curve(c) => {
			let path = curve_path(c);
			let fill = c.fill.filter(|_| c.closed && c.points.len() >= 3);
			let passes = sketchy.then(|| {
				let points = sample(&path);
				let mut rng =
					Rng::new(sketch::seed(shape.id, c.points.iter().flat_map(|q| [q.x, q.y])));
				let passes = sketch::polyline(&mut rng, &points, 1.0);
				(rng, passes, points)
			});
			if fill.is_some() || passes.is_some() {
				closed_parts(&mut parts, path, passes, &c.stroke, fill);
			} else {
				parts.push(Part { path, paint: stroke_paint(&c.stroke) });
			}
		},
		Kind::Line(l) => {
			let points = [l.start, l.end];
			parts.push(open_part(shape, &points, &Path::polyline(&points, false), &l.stroke, sketchy));
			let size = arrow::head_size(&l.heads, l.stroke.width);
			parts.extend(
				arrow::heads(&points, &l.heads, size)
					.iter()
					.flatten()
					.map(|h| h.part(l.stroke.color, l.stroke.width)),
			);
		},
		Kind::Arrow(a) => {
			let path = arrow::route(a);
			let points = route_line(a).points;
			let sampled = if sketchy { sample(&path) } else { Vec::new() };
			parts.push(open_part(shape, &sampled, &path, &a.stroke, sketchy));
			let size = arrow::head_size(&a.heads, a.stroke.width);
			parts.extend(
				arrow::heads(&points, &a.heads, size)
					.iter()
					.flatten()
					.map(|h| h.part(a.stroke.color, a.stroke.width)),
			);
		},
		Kind::Ink(i) => {
			parts.push(Part { path: ink::outline(i), paint: Paint::Fill(i.color) });
			if i.pen == Pen::Highlighter {
				(alpha, blend) = (HIGHLIGHTER_ALPHA, Blend::Multiply);
			}
		},
		Kind::Text(_) | Kind::Image(_) | Kind::Group => {},
	}
	Outline { parts, alpha, blend }
}

/// An open stroke: the clean path, or sketch passes along `points`.
fn open_part(
	shape: &Shape,
	points: &[DVec2],
	clean: &Path,
	stroke: &Stroke,
	sketchy: bool,
) -> Part {
	let path = if sketchy {
		let mut rng = Rng::new(sketch::seed(shape.id, points.iter().flat_map(|q| [q.x, q.y])));
		passes_path(&sketch::polyline(&mut rng, points, 1.0))
	} else {
		clean.clone()
	};
	Part { path, paint: stroke_paint(stroke) }
}

/// One contour of a shape's hit geometry.
struct Contour {
	/// The geometry.
	line:   Polyline,
	/// Whether it is painted as a stroke (hits within tolerance + `pad`).
	edge:   bool,
	/// What a point inside a closed contour hits, if anything.
	inside: Option<Hit>,
}

/// The geometry hit tests, brushes and the eraser measure.
struct Skeleton {
	contours: Vec<Contour>,
	/// Half the painted stroke width around edge contours.
	pad:      f64,
}

fn skeleton(shape: &Shape) -> Skeleton {
	let edge = |line: Polyline, inside: Option<Hit>| Contour { line, edge: true, inside };
	let solid = |yes: bool| yes.then_some(Hit::Inside);
	let half = |s: &Stroke| f64::from(s.width) * 0.5;
	let heads = |points: &[DVec2], heads, stroke: &Stroke| {
		let size = arrow::head_size(heads, stroke.width);
		arrow::heads(points, heads, size)
			.into_iter()
			.flatten()
			.map(|h| {
				let filled = !matches!(h, HeadShape::Stroked(_));
				edge(h.polyline(), filled.then_some(Hit::Edge))
			})
			.collect::<Vec<_>>()
	};
	let rect = |w, h| Polyline { points: form_vertices(Form::Rect, w, h), closed: true };
	match &shape.kind {
		Kind::Geo(g) => {
			let inside = solid(g.fill.is_some() || !g.label.text.is_empty());
			let contours = flatten(&form_path(g.form, g.w, g.h), TOLERANCE)
				.into_iter()
				.map(|l| edge(l, inside))
				.collect();
			Skeleton { contours, pad: half(&g.stroke) }
		},
		Kind::Polygon(p) => {
			let inside = solid(p.fill.is_some() || !p.label.text.is_empty());
			let line = Polyline { points: p.points.clone(), closed: true };
			Skeleton { contours: vec![edge(line, inside)], pad: half(&p.stroke) }
		},
		Kind::Curve(c) => {
			let inside = solid(c.closed && c.fill.is_some());
			let contours = flatten(&curve_path(c), TOLERANCE)
				.into_iter()
				.map(|l| edge(l, inside))
				.collect();
			Skeleton { contours, pad: half(&c.stroke) }
		},
		Kind::Line(l) => {
			let points = [l.start, l.end];
			let mut contours = vec![edge(Polyline { points: points.to_vec(), closed: false }, None)];
			contours.extend(heads(&points, &l.heads, &l.stroke));
			Skeleton { contours, pad: half(&l.stroke) }
		},
		Kind::Arrow(a) => {
			let line = route_line(a);
			let mut contours = heads(&line.points, &a.heads, &a.stroke);
			contours.push(edge(line, None));
			if let Some(label) = arrow::label_box(a) {
				let line = Polyline { points: label.corners().to_vec(), closed: true };
				contours.push(Contour { line, edge: false, inside: Some(Hit::Inside) });
			}
			Skeleton { contours, pad: half(&a.stroke) }
		},
		Kind::Ink(i) => {
			let line = Polyline { points: ink::centerline(i), closed: false };
			Skeleton { contours: vec![edge(line, None)], pad: f64::from(i.size) * 0.5 }
		},
		Kind::Text(t) => {
			Skeleton { contours: vec![edge(rect(t.w, t.h), Some(Hit::Inside))], pad: 0.0 }
		},
		Kind::Image(i) => {
			Skeleton { contours: vec![edge(rect(i.w, i.h), Some(Hit::Inside))], pad: 0.0 }
		},
		Kind::Group => Skeleton { contours: Vec::new(), pad: 0.0 },
	}
}

pub(super) fn hit(shape: &Shape, p: DVec2, tolerance: f64) -> Option<Hit> {
	let sk = skeleton(shape);
	if sk
		.contours
		.iter()
		.any(|c| c.edge && c.line.distance(p) <= tolerance + sk.pad)
	{
		return Some(Hit::Edge);
	}
	let inside = |hit| {
		sk.contours
			.iter()
			.any(|c| c.inside == Some(hit) && c.line.closed && polygon_contains(&c.line.points, p))
	};
	if inside(Hit::Edge) {
		return Some(Hit::Edge);
	}
	inside(Hit::Inside).then_some(Hit::Inside)
}

pub(super) fn touches(shape: &Shape, area: &[DVec2]) -> bool {
	if area.len() < 3 {
		return false;
	}
	let n = area.len();
	skeleton(shape).contours.iter().any(|c| {
		c.line.points.iter().any(|&p| polygon_contains(area, p))
			|| c
				.line
				.edges()
				.any(|(a, b)| (0..n).any(|j| segments_cross(a, b, area[j], area[(j + 1) % n])))
			|| (c.inside.is_some() && c.line.closed && polygon_contains(&c.line.points, area[0]))
	})
}

pub(super) fn crossed(shape: &Shape, a: DVec2, b: DVec2, radius: f64) -> bool {
	let sk = skeleton(shape);
	sk.contours.iter().any(|c| {
		let reach = radius + if c.edge { sk.pad } else { 0.0 };
		c.line
			.edges()
			.any(|(p, q)| segment_segment_distance(a, b, p, q) <= reach)
			|| (c.inside.is_some() && c.line.closed && polygon_contains(&c.line.points, a))
	})
}

/// Label padding inside a `w`×`h` box: `clamp(min(|w|, |h|)·0.08, 4, 12)`.
fn label_padding(rect: &Rect) -> f64 {
	(rect.w.min(rect.h) * 0.08).clamp(4.0, 12.0)
}

pub(super) fn text_box(shape: &Shape) -> Option<Rect> {
	match &shape.kind {
		Kind::Geo(_) | Kind::Polygon(_) => {
			let f = frame(shape);
			Some(f.inflate(-label_padding(&f)))
		},
		Kind::Text(_) => Some(frame(shape)),
		_ => None,
	}
}

pub(super) const fn can_bind(shape: &Shape) -> bool {
	matches!(shape.kind, Kind::Geo(_) | Kind::Polygon(_) | Kind::Image(_))
}

/// The closed outline a binding aims at.
fn bind_outline(shape: &Shape) -> Vec<DVec2> {
	match &shape.kind {
		Kind::Geo(g) => {
			flatten(&form_path(g.form, g.w, g.h), TOLERANCE)
				.into_iter()
				.next()
				.unwrap_or_default()
				.points
		},
		Kind::Polygon(p) => p.points.clone(),
		_ => frame(shape).corners().to_vec(),
	}
}

pub(super) fn bind_at(target: &Shape, p: DVec2, zoom: f64) -> (DVec2, bool) {
	let f = frame(target);
	let zone = (0.15 * f.w.min(f.h)).clamp(4.0, 16.0) / zoom.max(f64::MIN_POSITIVE);
	if p.distance(f.center()) <= zone {
		return (DVec2::splat(0.5), false);
	}
	let axis = |v: f64, lo: f64, size: f64| {
		if size > 0.0 {
			((v - lo) / size).clamp(0.0, 1.0)
		} else {
			0.5
		}
	};
	(DVec2::new(axis(p.x, f.x, f.w), axis(p.y, f.y, f.h)), true)
}

pub(super) fn bind_point(target: &Shape, bind: &Bind, toward: DVec2) -> DVec2 {
	let f = frame(target);
	let from = f.min() + bind.anchor * DVec2::new(f.w, f.h);
	if bind.precise {
		return from;
	}
	let dir = (toward - from).try_normalize().unwrap_or(DVec2::X);
	ray_exit(from, dir, &bind_outline(target))
		.or_else(|| ray_exit(from, dir, &f.corners()))
		.unwrap_or(from)
}
