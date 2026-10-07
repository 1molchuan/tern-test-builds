//! Cross-out scribbles: many back-and-forth reversals densely covering
//! their box, and not a closed loop. A scribble never snaps to a shape.

use glam::DVec2;

use super::cloud;
use crate::geom::Rect;

const MIN_POINTS: usize = 8;
const MIN_SIZE: f64 = 8.0;
const RASTER_SIZE: usize = 24;
const MIN_AXIS_REVERSALS: usize = 5;
const MIN_FILL_RATIO: f64 = 0.18;
const MAX_FILL_RATIO: f64 = 1.4;
const MIN_RASTER_DENSITY: f64 = 0.08;
const MAX_RASTER_DENSITY: f64 = 0.65;
const CLOSED_LOOP_MAX_ENDPOINT_RATIO: f64 = 0.2;
const CLOSED_LOOP_MIN_AREA_RATIO: f64 = 0.25;

/// Whether `points` (one stroke, page space) scribble something out.
#[must_use]
pub fn is_scribble(points: &[DVec2]) -> bool {
	if points.len() < MIN_POINTS {
		return false;
	}
	let Some(bounds) = Rect::from_points(points.iter().copied()) else {
		return false;
	};
	if bounds.w < MIN_SIZE || bounds.h < MIN_SIZE {
		return false;
	}
	let diag = bounds.w.hypot(bounds.h);
	if is_closed_loop(points, bounds, diag) {
		return false;
	}
	if axis_reversals(points, (diag * 0.01).max(0.5)) < MIN_AXIS_REVERSALS {
		return false;
	}
	let stroke_width = (diag * 0.025).max(1.0);
	let fill = cloud::length(points) * stroke_width / (bounds.w * bounds.h);
	if !(MIN_FILL_RATIO..=MAX_FILL_RATIO).contains(&fill) {
		return false;
	}
	(MIN_RASTER_DENSITY..=MAX_RASTER_DENSITY).contains(&raster_density(points, bounds))
}

fn is_closed_loop(points: &[DVec2], bounds: Rect, diag: f64) -> bool {
	let (first, last) = (points[0], points[points.len() - 1]);
	if first.distance(last) > CLOSED_LOOP_MAX_ENDPOINT_RATIO * diag {
		return false;
	}
	let area = points
		.windows(2)
		.map(|w| w[0].perp_dot(w[1]))
		.sum::<f64>()
		.abs()
		/ 2.0;
	area / (bounds.w * bounds.h) >= CLOSED_LOOP_MIN_AREA_RATIO
}

fn axis_reversals(points: &[DVec2], tolerance: f64) -> usize {
	let mut reversals = 0;
	let mut signs = [0.0_f64; 2];
	for w in points.windows(2) {
		let d = w[1] - w[0];
		for (axis, sign) in [d.x, d.y].into_iter().zip(&mut signs) {
			if axis.abs() > tolerance {
				let next = axis.signum();
				if *sign != 0.0 && next != *sign {
					reversals += 1;
				}
				*sign = next;
			}
		}
	}
	reversals
}

/// The share of a 24×24 grid over the bounds the polyline passes through.
fn raster_density(points: &[DVec2], bounds: Rect) -> f64 {
	let n = RASTER_SIZE;
	let mut cells = vec![false; n * n];
	let scale = DVec2::new((n - 1) as f64 / bounds.w, (n - 1) as f64 / bounds.h);
	for w in points.windows(2) {
		let (a, d) = (w[0], w[1] - w[0]);
		let steps = (d.abs() * scale).max_element().ceil().max(1.0) as usize;
		for step in 0..=steps {
			let cell = ((a + d * (step as f64 / steps as f64) - bounds.min()) * scale).round();
			let (x, y) = (cell.x.max(0.0) as usize, cell.y.max(0.0) as usize);
			cells[y.min(n - 1) * n + x.min(n - 1)] = true;
		}
	}
	cells.iter().filter(|&&c| c).count() as f64 / cells.len() as f64
}
