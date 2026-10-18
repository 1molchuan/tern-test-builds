//! Per-input ink presets and the pen's pressure curve.

use std::sync::Arc;

use super::freehand::Opts;
use crate::model::{Color, Easing, Ink, InkPoint, Pen, Pressure};

/// The highlighter is this many times wider than the chosen size.
pub const HIGHLIGHTER_SCALE: f32 = 3.0;

/// What a stroke is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
	/// A mouse or trackpad.
	Mouse,
	/// A pressure-sensitive pen.
	Pen,
	/// A finger.
	Touch,
}

/// The outline options a new stroke gets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
	/// Nominal diameter in page units.
	pub size:       f32,
	/// How much pressure thins the stroke.
	pub thinning:   f32,
	/// Outline smoothing.
	pub smoothing:  f32,
	/// Input streamlining.
	pub streamline: f32,
	/// Pressure-to-width easing.
	pub easing:     Easing,
	/// Where the width comes from.
	pub pressure:   Pressure,
}

impl Params {
	/// An ink shape's properties with these options.
	#[must_use]
	pub const fn ink(&self, pen: Pen, color: Color, points: Arc<[InkPoint]>) -> Ink {
		Ink {
			pen,
			color,
			size: self.size,
			points,
			pressure: self.pressure,
			thinning: self.thinning,
			smoothing: self.smoothing,
			streamline: self.streamline,
			easing: self.easing,
		}
	}

	/// The radius of a mark at an ordinary pressure (an average pen touch,
	/// or half pressure when simulated), page units: what a hovering tip
	/// previews.
	#[must_use]
	pub fn nib(&self) -> f64 {
		let pressure = match self.pressure {
			Pressure::Real => curve(AVERAGE_TOUCH),
			Pressure::Simulated => 0.5,
		};
		Opts::new(
			self.size,
			self.thinning,
			self.smoothing,
			self.streamline,
			self.pressure,
			self.easing,
		)
		.radius_at(f64::from(pressure))
	}
}

/// The options for a stroke drawn with `input` and `pen` at the chosen
/// `size`.
///
/// Pens get real pressure through [`curve`] with full thinning (so the
/// curved pressure alone sets the width); mice and fingers simulate
/// pressure from speed; the highlighter is three times wider and never
/// thins.
#[must_use]
pub fn params(input: Input, pen: Pen, size: f32) -> Params {
	match (pen, input) {
		(Pen::Highlighter, _) => Params {
			size:       size * HIGHLIGHTER_SCALE,
			thinning:   0.0,
			smoothing:  0.5,
			streamline: streamline_for(size),
			easing:     Easing::Sine,
			pressure:   Pressure::Simulated,
		},
		(Pen::Ink, Input::Pen) => Params {
			size,
			thinning: 1.0,
			smoothing: 0.62,
			streamline: 0.28,
			easing: Easing::Pen,
			pressure: Pressure::Real,
		},
		(Pen::Ink, Input::Mouse | Input::Touch) => Params {
			size,
			thinning: 0.5,
			smoothing: 0.5,
			streamline: streamline_for(size),
			easing: Easing::Sine,
			pressure: Pressure::Simulated,
		},
	}
}

/// Streamlining for simulated-pressure strokes: 0.38 up to size 9, ramping
/// to 0.46 at size 16 and above (wider strokes chase the pointer more
/// lazily).
#[must_use]
pub fn streamline_for(size: f32) -> f32 {
	let t = (size - 9.0) / (16.0 - 9.0);
	(0.38 + t * (0.46 - 0.38)).clamp(0.38, 0.46)
}

/// Reported pressure in `0..=1` (0.5 when the input reported nonsense).
const fn normalized(raw: f32) -> f32 {
	if raw.is_finite() {
		raw.clamp(0.0, 1.0)
	} else {
		0.5
	}
}

/// The raw pressure of an average pen touch (iPad reports force over the
/// maximum force, so ordinary writing reads ~0.1–0.35).
pub const AVERAGE_TOUCH: f32 = 0.24;
/// The curve's floor: a feather touch still draws a hairline.
const CURVE_FLOOR: f32 = 0.1;
/// The curve's ease-out power: how quickly it rises out of light touches.
const CURVE_POWER: f32 = 2.25;

/// The pen's pressure curve, `floor + (1 − floor)·(1 − (1 − raw)^2.25)`.
///
/// Steep through ordinary writing (0.1 → 0.35 doubles the width), flat
/// near full force, with a floor so a feather touch still draws. An
/// average touch ([`AVERAGE_TOUCH`]) draws 1.18× the nominal size.
#[must_use]
pub fn curve(raw: f32) -> f32 {
	let eased = 1.0 - (1.0 - normalized(raw)).powf(CURVE_POWER);
	(CURVE_FLOOR + (1.0 - CURVE_FLOOR) * eased).clamp(0.0, 1.0)
}

/// Smooths a pen's curved pressure across samples (an exponential moving
/// average), so pressure noise does not ripple the stroke's edge.
#[derive(Clone, Copy, Debug, Default)]
pub struct PenPressure {
	ema: Option<f32>,
}

impl PenPressure {
	/// Weight of a new committed sample (the steep curve amplifies sensor
	/// noise, so samples lean on the average: ~3 samples to settle).
	const ALPHA: f32 = 0.35;
	/// Weight of a predicted sample (it does not advance the average).
	const PREDICTED_ALPHA: f32 = 0.5;

	/// The stored pressure of a real sample reporting `raw`. The first one
	/// counts at most as an average touch: a Pencil's first force is an
	/// estimate, and taken as is a hard one blots the stroke's start.
	pub fn commit(&mut self, raw: f32) -> f32 {
		let curved = curve(raw);
		let next = self.ema.map_or_else(
			|| curved.min(curve(AVERAGE_TOUCH)),
			|ema| ema + (curved - ema) * Self::ALPHA,
		);
		self.ema = Some(next);
		next
	}

	/// The pressure of a predicted sample reporting `raw`.
	#[must_use]
	pub fn predict(&self, raw: f32) -> f32 {
		let curved = curve(raw);
		self
			.ema
			.map_or(curved, |ema| ema + (curved - ema) * Self::PREDICTED_ALPHA)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn presets_follow_the_input() {
		let pen = params(Input::Pen, Pen::Ink, 4.0);
		assert_eq!((pen.thinning, pen.smoothing, pen.streamline), (1.0, 0.62, 0.28));
		assert_eq!((pen.easing, pen.pressure), (Easing::Pen, Pressure::Real));

		for input in [Input::Mouse, Input::Touch] {
			let p = params(input, Pen::Ink, 8.0);
			assert_eq!((p.thinning, p.smoothing, p.streamline), (0.5, 0.5, 0.38));
			assert_eq!((p.easing, p.pressure), (Easing::Sine, Pressure::Simulated));
			assert_eq!(p.size, 8.0);
		}

		for input in [Input::Mouse, Input::Pen, Input::Touch] {
			let h = params(input, Pen::Highlighter, 8.0);
			assert_eq!(h.size, 24.0, "highlighter is three times wider");
			assert_eq!((h.thinning, h.smoothing), (0.0, 0.5));
			assert_eq!((h.easing, h.pressure), (Easing::Sine, Pressure::Simulated));
		}
	}

	#[test]
	fn streamline_ramps_between_sizes_nine_and_sixteen() {
		assert_eq!(streamline_for(2.0), 0.38);
		assert_eq!(streamline_for(9.0), 0.38);
		assert!((streamline_for(12.5) - 0.42).abs() < 1e-6);
		assert_eq!(streamline_for(16.0), 0.46);
		assert_eq!(streamline_for(40.0), 0.46);
	}

	#[test]
	fn pen_pressure_curve_rises_from_a_floor_and_saturates() {
		assert_eq!(curve(0.0), CURVE_FLOOR, "a feather touch still draws");
		let samples: Vec<f32> = (0..=100).map(|i| curve(i as f32 / 100.0)).collect();
		assert!(samples.windows(2).all(|w| w[1] > w[0]), "strictly rising");
		assert_eq!(curve(1.0), 1.0);
		assert_eq!(curve(f32::NAN), curve(0.5), "nonsense reads as half pressure");
		assert_eq!(curve(3.0), 1.0);
		assert_eq!(curve(-1.0), CURVE_FLOOR);
	}

	#[test]
	fn pen_pressure_is_smoothed_and_predictions_do_not_advance_it() {
		let mut p = PenPressure::default();
		let (low, high) = (curve(0.0), curve(1.0));
		assert_eq!(p.commit(0.0), low, "the first sample is taken as is");
		let predicted = p.predict(1.0);
		assert!((predicted - (low + (high - low) * 0.5)).abs() < 1e-6);
		let next = p.commit(1.0);
		assert!(
			(next - (low + (high - low) * PenPressure::ALPHA)).abs() < 1e-6,
			"prediction left the average alone"
		);
		let after = p.commit(1.0);
		assert!(after > next && after < 1.0);
		let mut hard = PenPressure::default();
		assert_eq!(hard.commit(1.0), curve(AVERAGE_TOUCH), "a hard first sample is capped");
		assert!(hard.commit(1.0) > curve(AVERAGE_TOUCH), "then the pressure rises");
	}
}
