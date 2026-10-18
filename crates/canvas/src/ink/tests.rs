use std::sync::Arc;

use glam::DVec2;

use super::{freehand::Opts, *};
use crate::{
	geom::El,
	model::{Color, Easing, InkPoint, Pen, Pressure, Swatch},
};

fn ink(points: &[(f64, f64, f32)], pressure: Pressure, easing: Easing) -> Ink {
	Ink {
		pen: Pen::Ink,
		color: Color::Swatch(Swatch::INK),
		size: 8.0,
		points: points
			.iter()
			.map(|&(x, y, pressure)| InkPoint { x: x as f32, y: y as f32, pressure })
			.collect(),
		pressure,
		thinning: 0.62,
		smoothing: 0.5,
		streamline: 0.3,
		easing,
	}
}

fn outline_points(ink: &Ink) -> Vec<DVec2> {
	let opts = Opts::of(ink);
	freehand::outline_points(&freehand::stroke_points(&ink.points, &opts), &opts)
}

/// The largest distance from the x axis of outline points with x in
/// `lo..hi`: the stroke's half width there.
fn half_width(outline: &[DVec2], lo: f64, hi: f64) -> f64 {
	outline
		.iter()
		.filter(|p| p.x > lo && p.x < hi)
		.map(|p| p.y.abs())
		.fold(0.0, f64::max)
}

/// Closed polygons approximating a path (quadratics split in 8).
fn flatten(path: &Path, offset: DVec2) -> Vec<Vec<DVec2>> {
	let mut loops = Vec::new();
	let mut current: Vec<DVec2> = Vec::new();
	for el in &path.els {
		match *el {
			El::Move(p) => {
				if current.len() > 2 {
					loops.push(std::mem::take(&mut current));
				}
				current = vec![p + offset];
			},
			El::Line(p) => current.push(p + offset),
			El::Quad(c, p) => {
				let a = current[current.len() - 1];
				let (c, p) = (c + offset, p + offset);
				for i in 1..=8 {
					let t = f64::from(i) / 8.0;
					current.push(a * (1.0 - t) * (1.0 - t) + c * 2.0 * t * (1.0 - t) + p * t * t);
				}
			},
			El::Cubic(..) => unreachable!("ink outlines are quadratic"),
			El::Close => loops.push(std::mem::take(&mut current)),
		}
	}
	if current.len() > 2 {
		loops.push(current);
	}
	loops
}

/// The x spans of row `y` inside `loops` filled together (nonzero).
fn spans(loops: &[Vec<DVec2>], y: f64) -> Vec<(f64, f64)> {
	let mut crossings = Vec::new();
	for poly in loops {
		for i in 0..poly.len() {
			let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
			let dir = if a.y <= y && b.y > y {
				1
			} else if b.y <= y && a.y > y {
				-1
			} else {
				continue;
			};
			crossings.push((a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x), dir));
		}
	}
	crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
	let (mut out, mut winding, mut start) = (Vec::new(), 0, 0.0);
	for (x, dir) in crossings {
		if winding == 0 {
			start = x;
		}
		winding += dir;
		if winding == 0 {
			out.push((start, x));
		}
	}
	out
}

fn inside(spans: &[(f64, f64)], x: f64) -> bool {
	spans.iter().any(|&(a, b)| a <= x && x < b)
}

#[test]
fn outline_is_a_closed_smooth_path() {
	let stroke =
		ink(&[(0.0, 0.0, 0.5), (30.0, 10.0, 0.5), (60.0, 0.0, 0.5)], Pressure::Real, Easing::Pen);
	let path = outline(&stroke);
	let Some(El::Move(start)) = path.els.first().copied() else {
		panic!("starts with a move");
	};
	assert_eq!(path.els.last(), Some(&El::Close));
	let Some(El::Quad(_, end)) = path.els[path.els.len() - 2..].first().copied() else {
		panic!("quadratic segments");
	};
	assert!(end.distance(start) < 1e-9, "the last curve returns to the start");
	assert!(
		path.els[1..path.els.len() - 1]
			.iter()
			.all(|el| matches!(el, El::Quad(..)))
	);
}

#[test]
fn straight_constant_pressure_stroke_is_symmetric() {
	let points: Vec<_> = (0..=50).map(|i| (f64::from(i) * 2.0, 0.0, 0.5)).collect();
	let stroke = ink(&points, Pressure::Real, Easing::Pen);
	let polygon = outline_points(&stroke);
	let b = outline(&stroke).bounds().unwrap();
	assert!((b.y + b.h + b.y).abs() < 1e-6, "as wide above as below: {b:?}");
	let radius = 8.0 * (0.5_f64 * 0.65 + (0.5 * std::f64::consts::FRAC_PI_2).sin() * 0.35);
	assert!((b.h / 2.0 - radius).abs() < 1e-6, "half width is the radius at half pressure");
	// The rails mirror each other.
	let above = polygon
		.iter()
		.filter(|p| p.y < -1e-9 && p.x > 10.0 && p.x < 90.0)
		.count();
	let below = polygon
		.iter()
		.filter(|p| p.y > 1e-9 && p.x > 10.0 && p.x < 90.0)
		.count();
	assert_eq!(above, below);
}

#[test]
fn real_pressure_thins_where_pressure_is_low() {
	let points: Vec<_> = (0..=100)
		.map(|i| (f64::from(i) * 2.0, 0.0, i as f32 / 100.0))
		.collect();
	let polygon = outline_points(&ink(&points, Pressure::Real, Easing::Pen));
	let light = half_width(&polygon, 30.0, 50.0);
	let firm = half_width(&polygon, 150.0, 170.0);
	assert!(light < firm * 0.85, "light {light} vs firm {firm}");
}

/// The half width of a straight pen stroke drawn at a steady raw
/// `pressure` with the pen preset, size 4, measured mid-stroke.
fn pen_half_width(pressure: f32) -> f64 {
	let mut drawing = Drawing::new(Input::Pen, Pen::Ink, 4.0, Color::Swatch(Swatch::INK));
	for i in 0..=60 {
		let pos = DVec2::new(f64::from(i) * 4.0, 0.0);
		drawing.push(Sample { pos, pressure, time_ms: f64::from(i) * 8.0 }, 1.0);
	}
	let (_, stroke) = drawing.finish().expect("a stroke");
	half_width(&outline_points(&stroke), 100.0, 140.0)
}

#[test]
fn pen_pressure_visibly_shapes_the_width() {
	let widths: Vec<f64> = [0.0, 0.05, 0.1, 0.24, 0.35, 0.6, 1.0]
		.into_iter()
		.map(pen_half_width)
		.collect();
	assert!(widths.windows(2).all(|w| w[1] > w[0]), "heavier is wider: {widths:?}");
	let [feather, light, writing, average, heavy, _, full] = widths[..] else {
		unreachable!()
	};
	assert!(feather > 0.4, "a feather touch still draws: {feather}");
	// An average touch keeps the width pens always drew there: 1.18× the
	// nominal size, a 2.35 half width at size 4.
	assert!((average - 2.35).abs() < 0.05, "average touch {average}");
	assert!(heavy / writing >= 2.0, "light to heavy writing doubles: {heavy} / {writing}");
	assert!(full / light >= 3.5, "feather to full force: {full} / {light}");
}

#[test]
fn a_two_point_stroke_keeps_its_pressure() {
	let width = |pressure: f32| {
		let stroke = ink(&[(0.0, 0.0, pressure), (40.0, 0.0, pressure)], Pressure::Real, Easing::Pen);
		half_width(&outline_points(&stroke), 10.0, 30.0)
	};
	let (light, firm) = (width(0.1), width(0.9));
	assert!(light < firm * 0.6, "light {light} vs firm {firm}");
}

#[test]
fn simulated_pressure_thins_where_the_stroke_is_fast() {
	let mut points: Vec<_> = (0..=80).map(|i| (f64::from(i), 0.0, 0.5)).collect();
	points.extend((1..=30).map(|i| (80.0 + f64::from(i) * 12.0, 0.0, 0.5)));
	let polygon = outline_points(&ink(&points, Pressure::Simulated, Easing::Sine));
	let slow = half_width(&polygon, 50.0, 70.0);
	let fast = half_width(&polygon, 250.0, 350.0);
	assert!(fast < slow * 0.8, "fast {fast} vs slow {slow}");
}

#[test]
fn a_single_point_draws_a_dot() {
	for points in [vec![(10.0, 20.0, 0.5)], vec![(10.0, 20.0, 0.5); 4]] {
		let stroke = ink(&points, Pressure::Real, Easing::Pen);
		let polygon = outline_points(&stroke);
		assert_eq!(polygon.len(), 13);
		let distances: Vec<f64> = polygon
			.iter()
			.map(|p| p.distance(DVec2::new(10.0, 20.0)))
			.collect();
		assert!(distances.iter().all(|d| (d - distances[0]).abs() < 1e-9), "a circle");
		assert!(distances[0] > 1.0, "visible");
		let b = outline(&stroke).bounds().unwrap();
		assert!(b.center().distance(DVec2::new(10.0, 20.0)) < 0.5, "centered on the tap");
	}
}

#[test]
fn bounds_hold_the_outline() {
	let wave: Vec<_> = (0..200)
		.map(|i| {
			let t = f64::from(i) * 0.1;
			(t * 15.0, (t * 1.7).sin() * 40.0, ((t * 0.9).cos() * 0.5 + 0.5) as f32)
		})
		.collect();
	let corner = [(0.0, 0.0, 1.0), (100.0, 0.0, 1.0), (0.0, 3.0, 1.0)];
	let mut strokes = vec![
		ink(&wave, Pressure::Real, Easing::Linear),
		ink(&wave, Pressure::Simulated, Easing::Sine),
		ink(&corner, Pressure::Real, Easing::Pen),
		ink(&[(5.0, 5.0, 1.0)], Pressure::Real, Easing::Pen),
	];
	let mut highlighter = ink(&wave, Pressure::Simulated, Easing::Sine);
	highlighter.thinning = 0.0;
	highlighter.size = 24.0;
	strokes.push(highlighter);
	for stroke in &strokes {
		let outer = bounds(stroke);
		let inner = outline(stroke).bounds().unwrap();
		assert!(outer.inflate(1e-9).contains_rect(&inner), "{outer:?} ⊉ {inner:?}");
	}
}

#[test]
fn centerline_is_smoothed_and_keeps_the_ends() {
	let points: Vec<_> = (0..40)
		.map(|i| (f64::from(i) * 5.0, if i % 2 == 0 { 0.0 } else { 3.0 }, 0.5))
		.collect();
	let stroke = ink(&points, Pressure::Real, Easing::Pen);
	let line = centerline(&stroke);
	assert_eq!(line[0], DVec2::ZERO);
	assert_eq!(line[line.len() - 1], DVec2::new(195.0, 3.0));
	let interior = &line[4..line.len() - 4];
	assert!(interior.iter().all(|p| p.y > 0.5 && p.y < 2.5), "tremor is smoothed out");
	assert_eq!(centerline(&ink(&[(4.0, 4.0, 0.5)], Pressure::Real, Easing::Pen)), [DVec2::splat(
		4.0
	)]);
}

/// A long wavy stroke, page samples.
fn wave(n: usize) -> Vec<Sample> {
	(0..n)
		.map(|i| {
			let t = i as f64 * 0.05;
			Sample {
				pos:      DVec2::new(1000.0 + t * 40.0, -500.0 + (t * 0.8).sin() * 60.0),
				pressure: (0.5 + 0.4 * (t * 1.3).sin()) as f32,
				time_ms:  i as f64 * 8.0,
			}
		})
		.collect()
}

#[test]
fn wet_chunks_cover_what_the_finished_stroke_covers() {
	for (input, pen) in
		[(Input::Pen, Pen::Ink), (Input::Mouse, Pen::Ink), (Input::Mouse, Pen::Highlighter)]
	{
		let mut drawing = Drawing::new(input, pen, 6.0, Color::Swatch(Swatch::INK));
		for sample in wave(600) {
			drawing.push(sample, 1.0);
		}
		let wet = drawing.wet().unwrap();
		assert!(wet.chunks.len() >= 5, "a long stroke is baked in chunks");
		let origin = wet.transform.translation;
		let mut wet_loops: Vec<Vec<DVec2>> = wet
			.chunks
			.iter()
			.flat_map(|chunk| flatten(chunk, origin))
			.collect();
		wet_loops.extend(flatten(&wet.tail, origin));
		let (corner, finished) = drawing.finish().unwrap();
		let full = flatten(&outline(&finished), corner);

		let b = bounds(&finished);
		let (lo, hi) = (corner + b.min(), corner + b.max());
		let (mut both, mut only_full, mut only_wet) = (0, 0, 0);
		let step = 0.5;
		let cells = ((hi - lo) / step).ceil();
		for row in 0..cells.y as u32 {
			let y = lo.y + f64::from(row) * step;
			let row_full = spans(&full, y);
			// Each chunk is its own contour: covered when any contour
			// winds around the point.
			let row_wet: Vec<(f64, f64)> = wet_loops
				.iter()
				.flat_map(|l| spans(std::slice::from_ref(l), y))
				.collect();
			for column in 0..cells.x as u32 {
				let x = lo.x + f64::from(column) * step;
				match (inside(&row_full, x), inside(&row_wet, x)) {
					(true, true) => both += 1,
					(true, false) => only_full += 1,
					(false, true) => only_wet += 1,
					(false, false) => {},
				}
			}
		}
		let area = f64::from(both + only_full);
		assert!(
			f64::from(only_full) / area < 0.01 && f64::from(only_wet) / area < 0.01,
			"{pen:?}/{input:?}: {both} shared, {only_full} only finished, {only_wet} only wet"
		);
	}
}

#[test]
fn wet_work_per_sample_is_bounded() {
	let mut drawing = Drawing::new(Input::Mouse, Pen::Ink, 4.0, Color::Swatch(Swatch::INK));
	let samples = wave(5000);
	let mut previous: Vec<Arc<Path>> = Vec::new();
	let mut max_tail = 0;
	for (i, sample) in samples.into_iter().enumerate() {
		drawing.push(sample, 1.0);
		let wet = drawing.wet().unwrap();
		assert!(wet.chunks.len() >= previous.len(), "chunks are never dropped");
		for (old, new) in previous.iter().zip(&wet.chunks) {
			assert!(Arc::ptr_eq(old, new), "sample {i}: a baked chunk was rebuilt");
		}
		max_tail = max_tail.max(wet.tail.els.len());
		previous = wet.chunks;
	}
	// 5k samples, 61 new stroke points per chunk, at least 32 left to the
	// tail.
	assert!((75..=82).contains(&previous.len()), "{} chunks", previous.len());
	assert!(max_tail < 250, "the tail stays short: {max_tail} elements");
}

#[test]
fn wet_matches_the_finished_outline_before_any_chunk() {
	let mut drawing = Drawing::new(Input::Pen, Pen::Ink, 6.0, Color::Swatch(Swatch::INK));
	for sample in wave(40) {
		drawing.push(sample, 1.0);
	}
	let wet = drawing.wet().unwrap();
	assert!(wet.chunks.is_empty());
	let origin = wet.transform.translation;
	let (corner, finished) = drawing.finish().unwrap();
	let a = wet.tail.bounds().unwrap();
	let b = outline(&finished).bounds().unwrap();
	assert!((origin + a.min()).distance(corner + b.min()) < 1e-3);
	assert!((origin + a.max()).distance(corner + b.max()) < 1e-3);
}
