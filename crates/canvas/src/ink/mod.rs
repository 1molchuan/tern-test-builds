//! Pressure strokes: the outline of an [`Ink`] shape and the live stroke
//! while it is drawn.
//!
//! The outline is perfect-freehand's (1.2.3, ported in `freehand`), drawn
//! as a smooth path. [`params`] gives a new stroke's options per input,
//! [`PenPressure`] smooths a pen's pressure, and [`Drawing`] builds the
//! stroke being drawn: its wet outline in cached chunks while it grows, and
//! the finished [`Ink`]. [`cut`] is what the partial eraser leaves of a
//! stroke.

mod cut;
mod freehand;
mod presets;
mod stroke;

use glam::DVec2;

use self::freehand::Opts;
pub use self::{
	cut::cut,
	presets::{HIGHLIGHTER_SCALE, Input, Params, PenPressure, curve, params, streamline_for},
	stroke::{Drawing, Sample},
};
use crate::{
	geom::{Path, Rect},
	model::{Ink, Pressure},
};

/// The stroke's filled outline (nonzero), local: perfect-freehand over its
/// points with its size, thinning, smoothing, streamline and easing. A
/// single point draws a dot.
#[must_use]
pub fn outline(ink: &Ink) -> Path {
	let opts = Opts::of(ink);
	freehand::smooth(&freehand::outline_points(&freehand::stroke_points(&ink.points, &opts), &opts))
}

/// The stroke's smoothed center line, local: what zoomed-out views draw
/// instead of the outline once it is thinner than a device pixel or two,
/// and what hit tests measure against.
#[must_use]
pub fn centerline(ink: &Ink) -> Vec<DVec2> {
	let opts = Opts::of(ink);
	let points = freehand::stroke_points(&ink.points, &opts);
	chaikin(points.iter().map(|p| p.point), points.len())
}

/// The stroke's typical radius, local: at its mean pressure (half pressure
/// when simulated).
#[must_use]
pub fn radius(ink: &Ink) -> f64 {
	let pressure = match ink.pressure {
		Pressure::Real if !ink.points.is_empty() => {
			ink.points
				.iter()
				.map(|p| f64::from(p.pressure))
				.sum::<f64>()
				/ ink.points.len() as f64
		},
		_ => 0.5,
	};
	Opts::of(ink).radius_at(pressure.clamp(0.0, 1.0))
}

/// Local bounds of everything the stroke paints.
#[must_use]
pub fn bounds(ink: &Ink) -> Rect {
	let points = ink
		.points
		.iter()
		.map(|p| DVec2::new(f64::from(p.x), f64::from(p.y)));
	Rect::from_points(points).map_or_else(Rect::default, |r| r.inflate(Opts::of(ink).max_radius()))
}

/// One endpoint-preserving Chaikin pass: cuts every corner at a quarter and
/// three quarters of its segments, rounding per-sample tremor.
fn chaikin(points: impl Iterator<Item = DVec2>, n: usize) -> Vec<DVec2> {
	if n <= 2 {
		return points.collect();
	}
	let mut out = Vec::with_capacity(2 * n);
	let mut prev = None;
	for p in points {
		match prev {
			None => out.push(p),
			Some(q) => {
				out.push(q * 0.75 + p * 0.25);
				out.push(q * 0.25 + p * 0.75);
			},
		}
		prev = Some(p);
	}
	out.extend(prev);
	out
}

#[cfg(test)]
mod tests;
