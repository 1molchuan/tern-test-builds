//! Vibrant ink's grammar: `-stencil-vibrancy`.

use stencil_css::{DeclValue, Property, Value, parse_stylesheet};

#[test]
fn vibrancy_takes_none_or_a_level() {
	for level in ["none", "primary", "secondary", "tertiary"] {
		let css = format!(".a {{ -stencil-vibrancy: {level} }}");
		let (sheet, errors) = parse_stylesheet(&css, "t.css");
		assert!(errors.is_empty(), "{level}: {errors:?}");
		let d = &sheet.rules[0].declarations[0];
		assert_eq!(d.property, Property::StencilVibrancy);
		assert!(
			matches!(&d.value, DeclValue::Value(v @ Value::Keyword(_)) if v.to_string() == level),
			"{level}: {:?}",
			d.value
		);
	}
	let (sheet, errors) = parse_stylesheet(".a { -stencil-vibrancy: PRIMARY }", "t.css");
	assert!(errors.is_empty(), "{errors:?}");
	assert_eq!(sheet.rules[0].declarations[0].value.to_string(), "primary");
	for bad in ["auto", "primary secondary", "1"] {
		let (_, errors) = parse_stylesheet(&format!(".a {{ -stencil-vibrancy: {bad} }}"), "t.css");
		assert!(!errors.is_empty(), "{bad} parses");
	}
}

#[test]
fn vibrancy_is_inherited_and_starts_none() {
	assert!(Property::StencilVibrancy.inherited());
	let initial = Property::StencilVibrancy.initial().map(|v| v.to_string());
	assert_eq!(initial.as_deref(), Some("none"));
}
