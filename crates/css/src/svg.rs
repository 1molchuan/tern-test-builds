//! SVG presentation attributes shared by live and static cascades.

use cssparser::Parser;

use crate::{
	Length, Position, Property, Value, properties::longhand_value, values::filters_with_units,
};

/// Maps an SVG presentation attribute to its CSS longhand; shorthands need
/// separate expansion.
pub fn presentation_property(name: &str) -> Option<Property> {
	Some(match name {
		"alignment-baseline" => Property::AlignmentBaseline,
		"baseline-shift" => Property::BaselineShift,
		"clip-path" => Property::ClipPath,
		"clip-rule" => Property::ClipRule,
		"color" => Property::Color,
		"color-interpolation" => Property::ColorInterpolation,
		"color-interpolation-filters" => Property::ColorInterpolationFilters,
		"cursor" => Property::Cursor,
		"direction" => Property::Direction,
		"display" => Property::Display,
		"dominant-baseline" => Property::DominantBaseline,
		"fill" => Property::Fill,
		"fill-opacity" => Property::FillOpacity,
		"fill-rule" => Property::FillRule,
		"filter" => Property::Filter,
		"flood-color" => Property::FloodColor,
		"flood-opacity" => Property::FloodOpacity,
		"font-family" => Property::FontFamily,
		"font-size" => Property::FontSize,
		"font-stretch" => Property::FontStretch,
		"font-style" => Property::FontStyle,
		"font-variant" => Property::FontVariant,
		"font-variation-settings" => Property::FontVariationSettings,
		"font-weight" => Property::FontWeight,
		"height" => Property::Height,
		"image-rendering" => Property::ImageRendering,
		"letter-spacing" => Property::LetterSpacing,
		"lighting-color" => Property::LightingColor,
		"line-height" => Property::LineHeight,
		"marker-end" => Property::MarkerEnd,
		"marker-mid" => Property::MarkerMid,
		"marker-start" => Property::MarkerStart,
		"mask" => Property::MaskImage,
		"mask-image" => Property::MaskImage,
		"mask-type" => Property::MaskType,
		"opacity" => Property::Opacity,
		"overflow-x" => Property::OverflowX,
		"overflow-y" => Property::OverflowY,
		"paint-order" => Property::PaintOrder,
		"pointer-events" => Property::PointerEvents,
		"rx" => Property::Rx,
		"ry" => Property::Ry,
		"shape-rendering" => Property::ShapeRendering,
		"stop-color" => Property::StopColor,
		"stop-opacity" => Property::StopOpacity,
		"stroke" => Property::Stroke,
		"stroke-dasharray" => Property::StrokeDasharray,
		"stroke-dashoffset" => Property::StrokeDashoffset,
		"stroke-linecap" => Property::StrokeLinecap,
		"stroke-linejoin" => Property::StrokeLinejoin,
		"stroke-miterlimit" => Property::StrokeMiterlimit,
		"stroke-opacity" => Property::StrokeOpacity,
		"stroke-width" => Property::StrokeWidth,
		"text-anchor" => Property::TextAnchor,
		"text-decoration" => Property::TextDecorationLine,
		"text-decoration-color" => Property::TextDecorationColor,
		"text-decoration-line" => Property::TextDecorationLine,
		"text-decoration-style" => Property::TextDecorationStyle,
		"text-rendering" => Property::TextRendering,
		"transform" => Property::Transform,
		"transform-origin" => Property::TransformOrigin,
		"unicode-bidi" => Property::UnicodeBidi,
		"vector-effect" => Property::VectorEffect,
		"visibility" => Property::Visibility,
		"white-space" => Property::WhiteSpace,
		"width" => Property::Width,
		"word-spacing" => Property::WordSpacing,
		"writing-mode" => Property::WritingMode,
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
	if matches!(
		property,
		Property::Width
			| Property::Height
			| Property::Rx
			| Property::Ry
			| Property::FontSize
			| Property::LetterSpacing
			| Property::WordSpacing
			| Property::TransformOrigin
	) && text.as_bytes().last().is_some_and(u8::is_ascii_digit)
	{
		let start = input.state();
		if let Ok(value) = input.expect_number()
			&& text
				.bytes()
				.all(|b| matches!(b, b'0'..=b'9' | b'.' | b'+' | b'-' | b'e' | b'E'))
			&& input.is_exhausted()
		{
			let length = Length::Px(value);
			return Some(if property == Property::TransformOrigin {
				Value::Position(Position { x: length, y: Length::Percent(50.0) })
			} else {
				Value::Length(length)
			});
		}
		input.reset(&start);
	}
	longhand_value(property, &mut input).ok()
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
