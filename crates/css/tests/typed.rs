//! Typed values: how a bare number declares each longhand, and length text
//! that parses back to the same length.

use stencil_css::{DeclValue, Length, Property, TransformFn, Value, parse_inline};

/// The value `css` declares for `property`.
fn parsed(property: Property, css: &str) -> Value {
	let mut errors = Vec::new();
	let declarations = parse_inline(&format!("{}:{css}", property.name()), Some(&mut errors));
	assert!(errors.is_empty(), "{css}: {errors:?}");
	match declarations.as_slice() {
		[d] if d.property == property => match &d.value {
			DeclValue::Value(v) => v.clone(),
			other => panic!("{css}: {other:?}"),
		},
		other => panic!("{css}: {other:?}"),
	}
}

#[test]
fn a_bare_number_takes_the_unit_the_property_reads() {
	assert_eq!(Property::Top.coerce(12.0.into()), Some(Value::Length(Length::Px(12.0))));
	assert_eq!(Property::Width.coerce(3.into()), Some(Value::Length(Length::Px(3.0))));
	assert_eq!(Property::LineHeight.coerce(1.5.into()), Some(Value::Number(1.5)), "unitless");
	assert_eq!(Property::Opacity.coerce(0.5.into()), Some(Value::Number(0.5)));
	assert_eq!(Property::Opacity.coerce(1.5.into()), Some(Value::Number(1.0)), "alpha clamps");
	assert_eq!(Property::ZIndex.coerce(3.into()), Some(Value::Integer(3)));
	assert_eq!(Property::ZIndex.coerce(Value::Number(3.0)), Some(Value::Integer(3)));
	assert_eq!(Property::Display.coerce(1.0.into()), None, "keywords take no number");
	assert_eq!(Property::AnimationDelay.coerce(1.0.into()), None, "times need a unit");
	let length = Value::Length(Length::Percent(50.0));
	assert_eq!(Property::Top.coerce(length.clone()), Some(length), "typed values pass");
}

#[test]
fn coerced_numbers_match_what_css_parses() {
	for (property, n, css) in [
		(Property::Top, 12.0, "12px"),
		(Property::BorderTopLeftRadius, 4.0, "4px"),
		(Property::StrokeDasharray, 2.0, "2"),
		(Property::StrokeWidth, 1.5, "1.5"),
		(Property::FlexGrow, 2.0, "2"),
		(Property::FontWeight, 600.0, "600"),
		(Property::Order, 2.0, "2"),
		(Property::LineClamp, 3.0, "3"),
	] {
		assert_eq!(property.number_value(n), Some(parsed(property, css)), "{}", property.name());
	}
}

#[test]
fn lengths_print_as_css_that_parses_back() {
	assert_eq!(Length::Px(9.6).to_string(), "9.6px");
	assert_eq!(Length::Px(17.0).to_string(), "17px");
	let cases = [
		"calc(100% - 20px)",
		"calc((100% + 2em) * 3)",
		"calc(50% / 2 + 1em)",
		"calc(min(10px, 5%) + 1em)",
		"calc(max(1vw, 10px, 2em) - 3px)",
	];
	for css in cases {
		let Value::Length(length) = parsed(Property::Width, css) else {
			panic!("{css}")
		};
		let printed = length.to_string();
		assert_eq!(parsed(Property::Width, &printed), Value::Length(length), "{css} → {printed}");
	}
}

#[test]
fn filter_amounts_reject_negative_values_but_accept_extended_ranges() {
	for function in ["brightness", "contrast", "grayscale", "invert", "opacity", "saturate", "sepia"]
	{
		for amount in ["-0.1", "-10%"] {
			let mut errors = Vec::new();
			let _ = parse_inline(&format!("filter:{function}({amount})"), Some(&mut errors));
			assert!(!errors.is_empty(), "{function}({amount}) must be invalid");
		}
		// Upper bounds are applied at use/interpolation time, not rejected.
		parsed(Property::Filter, &format!("{function}(200%)"));
	}
	parsed(Property::Filter, "hue-rotate(-450deg)");
	assert_eq!(
		parsed(Property::MixBlendMode, "plus-lighter"),
		Value::Keyword(stencil_css::Keyword::PlusLighter),
	);
}

#[test]
fn transform_constructors_match_parsed_transforms() {
	assert_eq!(
		Value::from(vec![
			TransformFn::translate(3.0, Length::Percent(50.0)),
			TransformFn::translate_y(2.0),
			TransformFn::scale(1.5),
			TransformFn::rotate(45.0),
		]),
		parsed(Property::Transform, "translate(3px, 50%) translateY(2px) scale(1.5) rotate(45deg)"),
	);
}
