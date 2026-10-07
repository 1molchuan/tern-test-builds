//! Per-input ink presets and the pen's pressure curve (the TS engine's
//! `inkOptionsForPointerType` and `curvedPenForce`, the feel users liked).

use std::sync::Arc;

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
}

/// The options for a stroke drawn with `input` and `pen` at the chosen
/// `size`.
///
/// Pens get real pressure and the pen easing; mice and fingers simulate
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
			thinning: 0.62,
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

/// The pen's pressure curve: a light touch already draws a useful width
/// and full pressure saturates early.
#[must_use]
pub fn curve(raw: f32) -> f32 {
	(normalized(raw) / 1.6 + 0.375).clamp(0.0, 1.0)
}

/// Smooths a pen's curved pressure across samples (an exponential moving
/// average), so pressure noise does not ripple the stroke's edge.
#[derive(Clone, Copy, Debug, Default)]
pub struct PenPressure {
	ema: Option<f32>,
}

impl PenPressure {
	/// Weight of a new committed sample.
	const ALPHA: f32 = 0.4;
	/// Weight of a predicted sample (it does not advance the average).
	const PREDICTED_ALPHA: f32 = 0.5;

	/// The stored pressure of a real sample reporting `raw`.
	pub fn commit(&mut self, raw: f32) -> f32 {
		let curved = curve(raw);
		let next = self
			.ema
			.map_or(curved, |ema| ema + (curved - ema) * Self::ALPHA);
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
		assert_eq!((pen.thinning, pen.smoothing, pen.streamline), (0.62, 0.62, 0.28));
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
	fn pen_pressure_curve_lifts_light_touches_and_saturates() {
		assert_eq!(curve(0.0), 0.375);
		assert!((curve(0.5) - 0.6875).abs() < 1e-6);
		assert_eq!(curve(1.0), 1.0);
		assert_eq!(curve(f32::NAN), curve(0.5), "nonsense reads as half pressure");
		assert_eq!(curve(3.0), 1.0);
	}

	#[test]
	fn pen_pressure_is_smoothed_and_predictions_do_not_advance_it() {
		let mut p = PenPressure::default();
		assert_eq!(p.commit(0.0), 0.375, "the first sample is taken as is");
		let predicted = p.predict(1.0);
		assert!((predicted - (0.375 + 0.625 * 0.5)).abs() < 1e-6);
		let next = p.commit(1.0);
		assert!((next - (0.375 + 0.625 * 0.4)).abs() < 1e-6, "prediction left the average alone");
		let after = p.commit(1.0);
		assert!(after > next && after < 1.0);
	}
}
