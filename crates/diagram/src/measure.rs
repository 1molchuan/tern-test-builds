//! Layout text metrics for the page's Berkeley Mono labels, as Chrome
//! measures them while mermaid lays a diagram out.

use std::sync::Arc;

use merman::svg::{
	DeterministicTextMeasurer, MeasurementProfileId, TextMeasurementPolicy, TextMeasurementProfile,
	TextMeasurementProfileIdentity, TextMeasurer, TextMetrics, TextStyle, WrapMode,
};

/// Berkeley Mono advance width in em (600 units per 1000 for every glyph).
pub const MONO_ADVANCE_EM: f64 = 0.6;

/// Letter spacing every label inherits from the page's `body`
/// (`letter-spacing:-.003em` at `font-size:14px`, L80), in px. mermaid measures
/// labels in a scratch node appended to `body`, so layout sees it too; CSS
/// inherits the computed length, so it does not scale with the label's size.
pub const LETTER_SPACING_PX: f64 = -0.042;

/// Berkeley Mono ascent in em (hhea/typo ascender 956 per 1000).
pub const MONO_ASCENT_EM: f64 = 0.956;

/// Berkeley Mono descent in em (hhea/typo descender 245 per 1000).
pub const MONO_DESCENT_EM: f64 = 0.245;

/// Height of an SVG `<text>` bounding box in em: ascent + descent.
const MONO_BBOX_HEIGHT_EM: f64 = MONO_ASCENT_EM + MONO_DESCENT_EM;

/// The measurement policy for [`render`](crate::render): every glyph advances
/// `0.6em` plus the inherited letter spacing, and SVG text boxes are Berkeley
/// Mono's ascent + descent tall.
pub fn policy() -> TextMeasurementPolicy {
	let id = MeasurementProfileId::new("stencil.berkeley-mono").expect("static profile id is valid");
	let identity =
		TextMeasurementProfileIdentity::new(id, "2").expect("static profile version is valid");
	TextMeasurementPolicy::uniform(TextMeasurementProfile::new(identity, Arc::new(BerkeleyMono)))
}

/// Berkeley Mono metrics on top of merman's fixed-width measurer (its default
/// proportional heuristic is not exact for a monospace face).
struct BerkeleyMono;

impl BerkeleyMono {
	/// The fixed-width measurer for `style`'s size: letter spacing is a
	/// constant length, so the per-em advance depends on the size.
	fn at(style: &TextStyle) -> DeterministicTextMeasurer {
		DeterministicTextMeasurer {
			char_width_factor:  MONO_ADVANCE_EM + LETTER_SPACING_PX / style.font_size.max(1.0),
			line_height_factor: 0.0,
		}
	}

	/// `getBBox().height` of a one-line SVG `<text>` in `style` (zero for blank
	/// text, which has no box).
	fn bbox_height(text: &str, style: &TextStyle) -> f64 {
		if text.trim().is_empty() {
			0.0
		} else {
			MONO_BBOX_HEIGHT_EM * style.font_size.max(1.0)
		}
	}
}

impl TextMeasurer for BerkeleyMono {
	fn measure(&self, text: &str, style: &TextStyle) -> TextMetrics {
		Self::at(style).measure(text, style)
	}

	fn measure_wrapped(
		&self,
		text: &str,
		style: &TextStyle,
		max_width: Option<f64>,
		wrap_mode: WrapMode,
	) -> TextMetrics {
		Self::at(style).measure_wrapped(text, style, max_width, wrap_mode)
	}

	fn measure_wrapped_with_raw_width(
		&self,
		text: &str,
		style: &TextStyle,
		max_width: Option<f64>,
		wrap_mode: WrapMode,
	) -> (TextMetrics, Option<f64>) {
		Self::at(style).measure_wrapped_with_raw_width(text, style, max_width, wrap_mode)
	}

	/// mermaid's `calculateTextDimensions` rounds the measured SVG text box.
	fn measure_mermaid_calculate_text_dimensions(
		&self,
		text: &str,
		style: &TextStyle,
	) -> TextMetrics {
		let metrics = Self::at(style).measure_mermaid_calculate_text_dimensions(text, style);
		TextMetrics { height: Self::bbox_height(text, style).round(), ..metrics }
	}

	fn measure_svg_simple_text_bbox_height_px(&self, text: &str, style: &TextStyle) -> f64 {
		Self::bbox_height(text, style)
	}

	fn measure_svg_tspan_text_bbox_height_px(&self, text: &str, style: &TextStyle) -> f64 {
		Self::bbox_height(text, style)
	}
}
