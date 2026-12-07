//! SVG presentation attributes shared by live and static cascades.

use cssparser::Parser;
use stencil_color::{Rgb8, Rgba, Rgba8};

use crate::{
	CssWide, Keyword as K, Length, Position, Property, Property as P, Value,
	properties::longhand_value,
	values::{filters_with_units, matching_keyword},
};

/// Maps an SVG presentation attribute to its CSS longhand; shorthands need
/// separate expansion.
pub fn presentation_property(name: &str) -> Option<Property> {
	Some(match name.len() {
		2 => match name {
			"rx" => P::Rx,
			"ry" => P::Ry,
			_ => return None,
		},
		4 => match name {
			"fill" => P::Fill,
			"mask" => P::MaskImage,
			_ => return None,
		},
		5 => match name {
			"color" => P::Color,
			"width" => P::Width,
			_ => return None,
		},
		6 => match name {
			"cursor" => P::Cursor,
			"filter" => P::Filter,
			"height" => P::Height,
			"stroke" => P::Stroke,
			_ => return None,
		},
		7 => match name {
			"display" => P::Display,
			"opacity" => P::Opacity,
			_ => return None,
		},
		9 => match name {
			"clip-path" => P::ClipPath,
			"clip-rule" => P::ClipRule,
			"direction" => P::Direction,
			"fill-rule" => P::FillRule,
			"font-size" => P::FontSize,
			"mask-type" => P::MaskType,
			"transform" => P::Transform,
			_ => return None,
		},
		10 => match name {
			"font-style" => P::FontStyle,
			"marker-end" => P::MarkerEnd,
			"marker-mid" => P::MarkerMid,
			"mask-image" => P::MaskImage,
			"overflow-x" => P::OverflowX,
			"overflow-y" => P::OverflowY,
			"stop-color" => P::StopColor,
			"visibility" => P::Visibility,
			_ => return None,
		},
		11 => match name {
			"flood-color" => P::FloodColor,
			"font-family" => P::FontFamily,
			"font-weight" => P::FontWeight,
			"line-height" => P::LineHeight,
			"paint-order" => P::PaintOrder,
			"text-anchor" => P::TextAnchor,
			"white-space" => P::WhiteSpace,
			_ => return None,
		},
		12 => match name {
			"fill-opacity" => P::FillOpacity,
			"font-stretch" => P::FontStretch,
			"font-variant" => P::FontVariant,
			"marker-start" => P::MarkerStart,
			"stop-opacity" => P::StopOpacity,
			"stroke-width" => P::StrokeWidth,
			"unicode-bidi" => P::UnicodeBidi,
			"word-spacing" => P::WordSpacing,
			"writing-mode" => P::WritingMode,
			_ => return None,
		},
		13 => match name {
			"flood-opacity" => P::FloodOpacity,
			"vector-effect" => P::VectorEffect,
			_ => return None,
		},
		14 => match name {
			"baseline-shift" => P::BaselineShift,
			"letter-spacing" => P::LetterSpacing,
			"lighting-color" => P::LightingColor,
			"pointer-events" => P::PointerEvents,
			"stroke-linecap" => P::StrokeLinecap,
			"stroke-opacity" => P::StrokeOpacity,
			"text-rendering" => P::TextRendering,
			_ => return None,
		},
		15 => match name {
			"image-rendering" => P::ImageRendering,
			"shape-rendering" => P::ShapeRendering,
			"stroke-linejoin" => P::StrokeLinejoin,
			"text-decoration" => P::TextDecorationLine,
			_ => return None,
		},
		16 => match name {
			"stroke-dasharray" => P::StrokeDasharray,
			"transform-origin" => P::TransformOrigin,
			_ => return None,
		},
		17 => match name {
			"dominant-baseline" => P::DominantBaseline,
			"stroke-dashoffset" => P::StrokeDashoffset,
			"stroke-miterlimit" => P::StrokeMiterlimit,
			_ => return None,
		},
		18 if name == "alignment-baseline" => P::AlignmentBaseline,
		19 => match name {
			"color-interpolation" => P::ColorInterpolation,
			"font-optical-sizing" => P::FontOpticalSizing,
			_ => return None,
		},
		20 if name == "text-decoration-line" => P::TextDecorationLine,
		21 => match name {
			"text-decoration-color" => P::TextDecorationColor,
			"text-decoration-style" => P::TextDecorationStyle,
			_ => return None,
		},
		23 if name == "font-variation-settings" => P::FontVariationSettings,
		27 if name == "color-interpolation-filters" => P::ColorInterpolationFilters,
		_ => return None,
	})
}

/// Parses a presentation value as CSS, accepting bare numbers as pixels for
/// lengths.
pub fn parse_presentation(property: Property, text: &str) -> Option<Value> {
	if property.is_shorthand() || property == Property::Custom {
		return None;
	}
	let text = text.trim();
	if let Some(value) =
		presentation_keyword(property, text).or_else(|| presentation_number(property, text))
	{
		return Some(value);
	}
	let mut input = Parser::new(text);
	if property == Property::Filter
		&& let Ok(filters) = input.try_parse(|i| i.parse_entirely(|i| filters_with_units(i, true)))
	{
		return Some(Value::Filters(filters));
	}
	// The CSS grammars for stroke lengths, dash arrays and baseline-shift
	// already accept unitless numbers. For the others, a standalone CSS
	// number has the same value it would have with `px` appended. Require a
	// bare number (no comments or other tokens), as the SVG fallback does.
	if bare_svg_length(property) && text.as_bytes().last().is_some_and(u8::is_ascii_digit) {
		let start = input.state();
		if let Ok(value) = input.expect_number()
			&& text
				.bytes()
				.all(|b| matches!(b, b'0'..=b'9' | b'.' | b'+' | b'-' | b'e' | b'E'))
			&& input.is_exhausted()
		{
			return Some(svg_length(property, value));
		}
		input.reset(&start);
	}
	longhand_value(property, &mut input).ok()
}

fn presentation_keyword(property: P, text: &str) -> Option<Value> {
	let first = *text.as_bytes().first()?;
	if !first.is_ascii_alphabetic() && first != b'#' {
		return None;
	}
	if let Some(keyword) = ["inherit", "initial", "unset"]
		.iter()
		.position(|name| text.eq_ignore_ascii_case(name))
	{
		return Some(Value::Wide([CssWide::Inherit, CssWide::Initial, CssWide::Unset][keyword]));
	}
	let allowed: &[K] = match property {
		P::Fill
		| P::Stroke
		| P::Color
		| P::StopColor
		| P::FloodColor
		| P::LightingColor
		| P::TextDecorationColor => {
			if matches!(property, P::Fill | P::Stroke)
				&& let Some(keyword) =
					matching_keyword(text, &[K::None, K::ContextFill, K::ContextStroke])
			{
				return Some(Value::Keyword(keyword));
			}
			let color = if first == b'#' {
				Rgba8::parse_hex(text)?.into()
			} else if text.eq_ignore_ascii_case("currentcolor") {
				return Some(Value::Keyword(K::CurrentColor));
			} else if text.eq_ignore_ascii_case("transparent") {
				Rgba::TRANSPARENT
			} else {
				let (r, g, b) = cssparser::color::parse_named_color(text).ok()?;
				Rgb8::new(r, g, b).into()
			};
			return Some(Value::Color(color));
		},
		P::Filter if text.eq_ignore_ascii_case("none") => return Some(Value::Filters(Vec::new())),
		P::Transform if text.eq_ignore_ascii_case("none") => {
			return Some(Value::Transforms(Vec::new()));
		},
		P::OverflowX | P::OverflowY => &[K::Visible, K::Hidden, K::Clip, K::Scroll, K::Auto],
		P::StrokeDasharray | P::ClipPath | P::MarkerStart | P::MarkerMid | P::MarkerEnd => &[K::None],
		P::FillRule | P::ClipRule => &[K::Nonzero, K::Evenodd],
		P::StrokeLinecap => &[K::Butt, K::Round, K::Square],
		P::StrokeLinejoin => &[K::Miter, K::MiterClip, K::Round, K::Bevel],
		P::ColorInterpolation | P::ColorInterpolationFilters => &[K::Auto, K::Srgb, K::LinearRgb],
		P::WhiteSpace => &[K::Normal, K::Nowrap, K::Pre, K::PreWrap, K::PreLine, K::BreakSpaces],
		_ => return None,
	};
	matching_keyword(text, allowed).map(Value::Keyword)
}

const fn bare_svg_length(property: P) -> bool {
	matches!(
		property,
		P::Width
			| P::Height
			| P::Rx
			| P::Ry
			| P::FontSize
			| P::LetterSpacing
			| P::WordSpacing
			| P::TransformOrigin
	)
}

const fn svg_length(property: P, value: f32) -> Value {
	let length = Length::Px(value);
	if matches!(property, P::TransformOrigin) {
		Value::Position(Position { x: length, y: Length::Percent(50.0) })
	} else {
		Value::Length(length)
	}
}

// A short decimal has too few significant digits to land on an f32 rounding
// boundary. Leave exponents and long decimals to the CSS number tokenizer.
fn presentation_number(property: P, text: &str) -> Option<Value> {
	let (text, percent) = text.strip_suffix('%').map_or((text, false), |n| (n, true));
	let bytes = text.as_bytes();
	let digits = bytes
		.strip_prefix(b"+")
		.or_else(|| bytes.strip_prefix(b"-"))
		.unwrap_or(bytes);
	if digits.len() > 7
		|| !digits.last().is_some_and(u8::is_ascii_digit)
		|| !digits.iter().all(|b| b.is_ascii_digit() || *b == b'.')
	{
		return None;
	}
	let n: f64 = text.parse().ok()?;
	let alpha = matches!(
		property,
		P::Opacity | P::FillOpacity | P::StrokeOpacity | P::StopOpacity | P::FloodOpacity
	);
	if alpha {
		let fraction = if percent { n / 100.0 } else { n };
		return Some(Value::Number((fraction as f32).clamp(0.0, 1.0)));
	}
	let value = n as f32;
	if percent {
		return None;
	}
	Some(match property {
		P::FontWeight if (1.0..=1000.0).contains(&value) => Value::Number(value),
		P::StrokeMiterlimit if value >= 0.0 => Value::Number(value),
		P::LineHeight => Value::Number(value),
		P::StrokeWidth | P::StrokeDashoffset | P::BaselineShift => Value::Length(Length::Px(value)),
		_ if bare_svg_length(property) => svg_length(property, value),
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{FilterFn, Keyword, parse_value};

	#[test]
	fn filter_presentation_lengths_can_be_unitless_but_not_percentages() {
		let source = "blur(4) drop-shadow(red -2 5 6)";
		let Some(Value::Filters(filters)) = parse_presentation(Property::Filter, source) else {
			panic!("expected SVG filter functions");
		};
		let [FilterFn::Blur(Length::Px(sigma)), FilterFn::DropShadow(shadow)] = filters.as_slice()
		else {
			panic!("expected a blur followed by a shadow");
		};
		assert_eq!(*sigma, 4.0);
		assert_eq!([&shadow.x, &shadow.y, &shadow.blur], [
			&Length::Px(-2.0),
			&Length::Px(5.0),
			&Length::Px(6.0)
		]);
		assert!(parse_value(Property::Filter, source).is_err());
		for invalid in ["opacity(.5) blur(4%)", "drop-shadow(red -2 5%)"] {
			assert!(parse_presentation(Property::Filter, invalid).is_none());
		}
	}

	#[test]
	fn svg_presentation_attributes() {
		assert_eq!(presentation_property("fill-rule"), Some(Property::FillRule));
		assert_eq!(presentation_property("fill-rulE"), None);
		assert_eq!(presentation_property("fill-rulx"), None);
		assert_eq!(presentation_property("viewBox"), None);
		assert_eq!(presentation_property("isolation"), None);
		assert_eq!(presentation_property("mix-blend-mode"), None);
		assert_eq!(
			parse_presentation(Property::FontSize, "21"),
			Some(Value::Length(Length::Px(21.0)))
		);
		assert_eq!(
			parse_presentation(Property::FillRule, "evenodd"),
			Some(Value::Keyword(Keyword::Evenodd))
		);
	}

	#[test]
	fn unitless_presentation_lengths_require_a_bare_number() {
		assert_eq!(
			parse_presentation(Property::Width, "+.25e2"),
			Some(Value::Length(Length::Px(25.0)))
		);
		assert_eq!(parse_presentation(Property::Width, "/* size */ 25"), None);
		assert_eq!(parse_presentation(Property::Width, "25."), None);
		assert_eq!(
			parse_presentation(Property::TransformOrigin, "25"),
			Some(Value::Position(Position { x: Length::Px(25.0), y: Length::Percent(50.0) }))
		);
	}
}
