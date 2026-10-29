//! Layout text metrics for the page's Ioskeley Mono labels, as Chrome
//! measures them while mermaid lays a diagram out.

use std::sync::Arc;

use merman::svg::{
	DeterministicTextMeasurer, MeasurementProfileId, TextMeasurementPolicy, TextMeasurementProfile,
	TextMeasurementProfileIdentity, TextMeasurer, TextMetrics, TextStyle, WrapMode,
};
use rustc_hash::FxHashMap;

/// Ioskeley Mono advance width in em (600 units per 1000 for every glyph but
/// the long arrows and zero-width marks, which [`Advances`] lists).
pub const MONO_ADVANCE_EM: f64 = 0.6;

/// Letter spacing every label inherits from the page's `body`
/// (`letter-spacing:-.003em` at `font-size:14px`, L80), in px. mermaid measures
/// labels in a scratch node appended to `body`, so layout sees it too; CSS
/// inherits the computed length, so it does not scale with the label's size.
pub const LETTER_SPACING_PX: f64 = -0.042;

/// Ioskeley Mono ascent in em as Chrome on macOS reads it: the hhea ascender,
/// 965 per 1000 (the OS/2 typo ascender is the same).
pub const MONO_ASCENT_EM: f64 = 0.965;

/// Ioskeley Mono descent in em as Chrome on macOS reads it: the hhea
/// descender, 220 per 1000, with a 65 line gap below. The stencil text stack
/// and resvg read the OS/2 typo descender when they draw (285, no gap; the
/// font sets `USE_TYPO_METRICS`); layout follows Chrome.
pub const MONO_DESCENT_EM: f64 = 0.220;

/// Height of an SVG `<text>` bounding box in em: ascent + descent.
const MONO_BBOX_HEIGHT_EM: f64 = MONO_ASCENT_EM + MONO_DESCENT_EM;

/// Advances in em of the characters that do not advance [`MONO_ADVANCE_EM`]:
/// Ioskeley Mono's long arrows (`1.2em`) and zero-width marks, and the
/// characters it lacks in the faces the text stack falls back to for them
/// ([`crate::Fonts`]).
pub type Advances = FxHashMap<char, f64>;

/// The measurement policy for [`render`](crate::render): a character
/// advances `0.6em`, or its own advance where `advances` lists one, plus the
/// inherited letter spacing; SVG text boxes are Ioskeley Mono's ascent +
/// descent tall.
pub fn policy(advances: Arc<Advances>) -> TextMeasurementPolicy {
	let id = MeasurementProfileId::new("stencil.mono").expect("static profile id is valid");
	let identity =
		TextMeasurementProfileIdentity::new(id, "1").expect("static profile version is valid");
	TextMeasurementPolicy::uniform(TextMeasurementProfile::new(
		identity,
		Arc::new(Mono { advances }),
	))
}

/// Ioskeley Mono metrics on top of merman's fixed-width measurer (its default
/// proportional heuristic is not exact for a monospace face), with the
/// advances of the characters that are not `0.6em` wide.
struct Mono {
	/// Advances of the characters that are not `0.6em` wide.
	advances: Arc<Advances>,
}

impl Mono {
	/// The fixed-width measurer for `style`'s size: letter spacing is a
	/// constant length, so the per-em advance depends on the size.
	fn at(style: &TextStyle) -> DeterministicTextMeasurer {
		DeterministicTextMeasurer {
			char_width_factor:  MONO_ADVANCE_EM + LETTER_SPACING_PX / style.font_size.max(1.0),
			line_height_factor: 0.0,
		}
	}

	/// How many em `ch` advances beyond `0.6em`, when it is not that wide.
	fn extra_em(&self, ch: char) -> Option<f64> {
		self
			.advances
			.get(&ch)
			.map(|advance| advance - MONO_ADVANCE_EM)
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

impl TextMeasurer for Mono {
	fn measure(&self, text: &str, style: &TextStyle) -> TextMetrics {
		self.measure_wrapped(text, style, None, WrapMode::SvgLike)
	}

	fn measure_wrapped(
		&self,
		text: &str,
		style: &TextStyle,
		max_width: Option<f64>,
		wrap_mode: WrapMode,
	) -> TextMetrics {
		self
			.measure_wrapped_with_raw_width(text, style, max_width, wrap_mode)
			.0
	}

	fn measure_wrapped_with_raw_width(
		&self,
		text: &str,
		style: &TextStyle,
		max_width: Option<f64>,
		wrap_mode: WrapMode,
	) -> (TextMetrics, Option<f64>) {
		Self::at(style)
			.measure_wrapped_with_advances(text, style, max_width, wrap_mode, &|ch| self.extra_em(ch))
	}

	/// One decoded line of an HTML label, as its wrapping measures candidate
	/// lines: no markup or line breaks left to read, and soft hyphens
	/// (U+00AD) the line did not break at have no advance.
	fn measure_html_line_width_px(&self, text: &str, style: &TextStyle) -> f64 {
		let font_size = style.font_size.max(1.0);
		let (count, extra_em) = text
			.chars()
			.filter(|&ch| ch != '\u{00ad}')
			.fold((0_usize, 0.0), |(count, extra_em), ch| {
				(count + 1, extra_em + self.extra_em(ch).unwrap_or(0.0))
			});
		let uniform = count as f64 * font_size * Self::at(style).char_width_factor;
		(uniform + extra_em * font_size).max(0.0)
	}

	/// mermaid's `calculateTextDimensions` measures the whitespace-collapsed
	/// text and rounds the SVG text box.
	fn measure_mermaid_calculate_text_dimensions(
		&self,
		text: &str,
		style: &TextStyle,
	) -> TextMetrics {
		let collapsed = text
			.split([' ', '\t', '\r', '\n'])
			.filter(|word| !word.is_empty());
		let collapsed = collapsed.collect::<Vec<_>>().join(" ");
		TextMetrics {
			width:      self.measure_svg_simple_text_bbox_width_for_wrap_px(&collapsed, style),
			height:     Self::bbox_height(&collapsed, style).round(),
			line_count: 1,
		}
	}

	fn measure_svg_simple_text_bbox_height_px(&self, text: &str, style: &TextStyle) -> f64 {
		Self::bbox_height(text, style)
	}

	fn measure_svg_tspan_text_bbox_height_px(&self, text: &str, style: &TextStyle) -> f64 {
		Self::bbox_height(text, style)
	}
}
