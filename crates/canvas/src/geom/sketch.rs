//! The seeded hand-drawn ("sketch") stroke generator.
//!
//! Ported from the old engines (`sketch.ts` and its Rust port) with the
//! same constants and RNG call order: the same seed always wobbles the same
//! way, so pan and zoom never shimmer.

use glam::DVec2;

use crate::model::Id;

/// One hand-drawn pass: a polyline stroked at the shape's width.
pub type Stroke = Vec<DVec2>;

/// Peak endpoint jitter at roughness 1, local units.
const BASE_ROUGHNESS: f64 = 1.5;
/// Peak perpendicular bow of the middle control points at roughness 1.
const BASE_BOWING: f64 = 2.5;
/// Overlaid passes per edge; two read as a confident retraced stroke.
const PASSES: usize = 2;
/// The most hachure scan lines one fill draws: a larger fill spreads them
/// wider than its gap (at that size each is a hairline on screen anyway).
pub const MAX_HACHURE_ROWS: usize = 2048;
/// Largest seed (`2^31 - 1`, the TS range).
const MAX_SEED: u64 = 0x7fff_ffff;
/// Hachure scan-line angle.
pub const HACHURE_ANGLE: f64 = -std::f64::consts::FRAC_PI_4;
/// How far sketch geometry may stray outside the clean outline (endpoint
/// scatter plus the capped bow's reach), for bounds.
pub const MARGIN: f64 = 8.0;

/// mulberry32: the sketch RNG, identical to the TS `makeSketchRng`.
#[derive(Clone, Debug)]
pub struct Rng {
	state: u32,
}

impl Rng {
	/// A generator seeded with `seed`.
	#[must_use]
	pub const fn new(seed: u32) -> Self {
		Self { state: seed }
	}

	/// The next float in `[0, 1)`.
	pub fn next_f64(&mut self) -> f64 {
		self.state = self.state.wrapping_add(0x6d2b_79f5);
		let mut t = self.state;
		t = (t ^ (t >> 15)).wrapping_mul(t | 1);
		t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 0x3d));
		f64::from(t ^ (t >> 14)) / 4_294_967_296.0
	}

	/// Uniform in `[min, max)`.
	pub fn range(&mut self, min: f64, max: f64) -> f64 {
		min + self.next_f64() * (max - min)
	}
}

/// The sketch seed of a shape, in `[1, 2^31 - 1]`.
///
/// FNV-1a over its id and its quantized local geometry (`×100`, rounded).
/// Local geometry does not
/// change when the shape moves, so a moved shape wobbles identically; two
/// congruent shapes still differ by id.
#[must_use]
pub fn seed(id: Id, geometry: impl IntoIterator<Item = f64>) -> u32 {
	let mut hash: u32 = 0x811c_9dc5;
	let mut eat = |bytes: [u8; 8]| {
		for b in bytes {
			hash ^= u32::from(b);
			hash = hash.wrapping_mul(0x0100_0193);
		}
	};
	eat(id.0.to_le_bytes());
	for v in geometry {
		eat(((v * 100.0).round() as i64).to_le_bytes());
	}
	((u64::from(hash) % MAX_SEED) + 1) as u32
}

/// Samples the cubic into `out` (end included, start excluded) with a count
/// from the chord only, so it is deterministic.
fn flatten_cubic(out: &mut Vec<DVec2>, a: DVec2, c1: DVec2, c2: DVec2, b: DVec2) {
	let segments = ((a.distance(b) / 8.0).ceil() as usize).clamp(4, 24);
	for i in 1..=segments {
		out.push(super::flatten::cubic_at(a, c1, c2, b, i as f64 / segments as f64));
	}
}

/// One wobbly pass from `a` to `b`: jittered ends and one cubic whose
/// third-point controls bow across the edge.
fn line_stroke(rng: &mut Rng, a: DVec2, b: DVec2, roughness: f64) -> Stroke {
	let d = b - a;
	let length = if d.length() == 0.0 { 1.0 } else { d.length() };
	let u = d / length;
	let n = DVec2::new(-u.y, u.x);
	let span = length;
	// Endpoint scatter, damped on short edges so tiny shapes stay legible.
	let amp = (BASE_ROUGHNESS * roughness).min(span * 0.1);
	// Bow grows with length, capped.
	let bow = (BASE_BOWING * roughness + span * 0.025).min(6.0);

	// RNG order as in sketch.ts: start, end, bows, control jitter.
	let start = DVec2::new(a.x + rng.range(-amp, amp), a.y + rng.range(-amp, amp));
	let end = DVec2::new(b.x + rng.range(-amp, amp), b.y + rng.range(-amp, amp));
	let bow1 = rng.range(-bow, bow);
	let bow2 = rng.range(-bow, bow);
	let third = (b - a) / 3.0;
	let c1x = a.x + third.x + n.x * bow1 + rng.range(-amp, amp) * 0.5;
	let c1y = a.y + third.y + n.y * bow1 + rng.range(-amp, amp) * 0.5;
	let c2x = a.x + third.x * 2.0 + n.x * bow2 + rng.range(-amp, amp) * 0.5;
	let c2y = a.y + third.y * 2.0 + n.y * bow2 + rng.range(-amp, amp) * 0.5;

	let mut stroke = Vec::with_capacity(25);
	stroke.push(start);
	flatten_cubic(&mut stroke, start, DVec2::new(c1x, c1y), DVec2::new(c2x, c2y), end);
	stroke
}

/// A jittered edge: `PASSES` overlaid strokes.
pub fn line(rng: &mut Rng, a: DVec2, b: DVec2, roughness: f64) -> Vec<Stroke> {
	(0..PASSES)
		.map(|_| line_stroke(rng, a, b, roughness))
		.collect()
}

/// Open passes along a polyline, edge by edge.
pub fn polyline(rng: &mut Rng, path: &[DVec2], roughness: f64) -> Vec<Stroke> {
	path
		.windows(2)
		.flat_map(|w| line(rng, w[0], w[1], roughness))
		.collect()
}

/// A closed outline through the polygon's vertices.
pub fn polygon(rng: &mut Rng, vertices: &[DVec2], roughness: f64) -> Vec<Stroke> {
	let mut out = polyline(rng, vertices, roughness);
	if vertices.len() > 2 {
		out.extend(line(rng, vertices[vertices.len() - 1], vertices[0], roughness));
	}
	out
}

/// The ellipse inscribed in the `w`×`h` box: one closed Catmull-Rom loop
/// through jittered perimeter points.
pub fn ellipse(rng: &mut Rng, w: f64, h: f64, roughness: f64) -> Vec<Stroke> {
	let (cx, cy, rx, ry) = (w * 0.5, h * 0.5, w * 0.5, h * 0.5);
	let steps = (((rx.abs() + ry.abs()) / 6.0).round() as usize).clamp(12, 64);
	let amp = (BASE_ROUGHNESS * roughness * 1.2).min(rx.abs().max(ry.abs()) * 0.06 + 0.6);
	let mut points = Vec::with_capacity(steps);
	for i in 0..steps {
		let angle = (i as f64 / steps as f64) * std::f64::consts::TAU + rng.range(-0.05, 0.05);
		let x = cx + angle.cos() * rx + rng.range(-amp, amp);
		let y = cy + angle.sin() * ry + rng.range(-amp, amp);
		points.push(DVec2::new(x, y));
	}
	let n = points.len();
	let mut stroke = Vec::with_capacity(n * 6);
	stroke.push(points[0]);
	for i in 0..n {
		let (p0, p1) = (points[(i + n - 1) % n], points[i]);
		let (p2, p3) = (points[(i + 1) % n], points[(i + 2) % n]);
		flatten_cubic(&mut stroke, p1, p1 + (p2 - p0) / 6.0, p2 - (p3 - p1) / 6.0, p2);
	}
	vec![stroke]
}

/// Scan-line hachure: segments at `angle`, `gap` apart (wider when the
/// polygon spans more than [`MAX_HACHURE_ROWS`] gaps), clipped to the
/// polygon by even-odd crossing pairs (concave outlines hatch correctly).
pub fn hachure(rng: &mut Rng, vertices: &[DVec2], gap: f64, angle: f64) -> Vec<(DVec2, DVec2)> {
	if vertices.len() < 3 || gap <= 0.0 {
		return Vec::new();
	}
	let (sin, cos) = angle.sin_cos();
	let rotated: Vec<DVec2> = vertices
		.iter()
		.map(|p| DVec2::new(p.x * cos + p.y * sin, -p.x * sin + p.y * cos))
		.collect();
	let min_y = rotated.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
	let max_y = rotated
		.iter()
		.map(|p| p.y)
		.fold(f64::NEG_INFINITY, f64::max);
	if !min_y.is_finite() || !max_y.is_finite() {
		return Vec::new();
	}
	let back = |x: f64, y: f64| DVec2::new(x * cos - y * sin, x * sin + y * cos);
	let mut out = Vec::new();
	let mut crossings: Vec<f64> = Vec::new();
	let gap = gap.max((max_y - min_y) / MAX_HACHURE_ROWS as f64);
	let first = min_y + gap * (0.4 + rng.next_f64() * 0.2);
	let rows = (((max_y - first) / gap).ceil().max(0.0) as usize).min(MAX_HACHURE_ROWS);
	for row in 0..rows {
		let y = first + row as f64 * gap;
		crossings.clear();
		for i in 0..rotated.len() {
			let (a, b) = (rotated[i], rotated[(i + 1) % rotated.len()]);
			if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
				crossings.push(a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x));
			}
		}
		crossings.sort_by(f64::total_cmp);
		for [a, b] in crossings.as_chunks::<2>().0 {
			out.push((back(*a, y), back(*b, y)));
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::geom::flatten::polygon_contains;

	#[test]
	fn mulberry_matches_the_reference_sequence() {
		// mulberry32(1) in JS: 0.6270739405881613, 0.002735721180215478
		let mut rng = Rng::new(1);
		assert!((rng.next_f64() - 0.627_073_940_588_161_3).abs() < 1e-15);
		assert!((rng.next_f64() - 0.002_735_721_180_215_478).abs() < 1e-15);
	}

	#[test]
	fn same_seed_same_strokes() {
		let run = |s| line(&mut Rng::new(s), DVec2::ZERO, DVec2::new(100.0, 0.0), 1.0);
		assert_eq!(run(1234), run(1234));
		assert_ne!(run(1234), run(99));
	}

	#[test]
	fn seed_mixes_id_and_geometry() {
		let a = seed(Id(1), [10.0, 20.0]);
		assert_eq!(a, seed(Id(1), [10.0, 20.0]));
		assert_ne!(a, seed(Id(1), [10.0, 21.0]));
		assert_ne!(a, seed(Id(2), [10.0, 20.0]));
		assert!((1..=MAX_SEED as u32).contains(&a));
	}

	#[test]
	fn passes_hug_the_edge() {
		let passes = line(&mut Rng::new(42), DVec2::ZERO, DVec2::new(100.0, 0.0), 1.0);
		assert_eq!(passes.len(), 2);
		for pass in &passes {
			assert!(pass.len() >= 5);
			assert!(pass.iter().all(|p| p.y.abs() < MARGIN));
		}
	}

	#[test]
	fn hachure_stays_inside_concave_outlines() {
		let l = [
			DVec2::ZERO,
			DVec2::new(100.0, 0.0),
			DVec2::new(100.0, 30.0),
			DVec2::new(30.0, 30.0),
			DVec2::new(30.0, 100.0),
			DVec2::new(0.0, 100.0),
		];
		let lines = hachure(&mut Rng::new(3), &l, 6.0, HACHURE_ANGLE);
		assert!(!lines.is_empty());
		for (a, b) in lines {
			assert!(polygon_contains(&l, (a + b) * 0.5));
		}
	}

	#[test]
	fn hachure_of_a_huge_fill_is_bounded_and_still_covers_it() {
		let side = 1e7;
		let square =
			[DVec2::ZERO, DVec2::new(side, 0.0), DVec2::new(side, side), DVec2::new(0.0, side)];
		let lines = hachure(&mut Rng::new(3), &square, 6.0, HACHURE_ANGLE);
		assert!(
			lines.len() > MAX_HACHURE_ROWS / 2 && lines.len() <= MAX_HACHURE_ROWS,
			"{}",
			lines.len()
		);
		// The rows still reach both far corners.
		let near = |p: DVec2| {
			lines
				.iter()
				.any(|(a, b)| a.distance(p).min(b.distance(p)) < side * 0.01)
		};
		assert!(near(DVec2::ZERO) && near(DVec2::splat(side)));
	}
}
