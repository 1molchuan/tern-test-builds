//! Backdrop sensing's grammar: `-stencil-backdrop-sense` and the
//! `:-stencil-backdrop-dark` / `-light` / `-busy` pseudo-classes.

use stencil_css::{DeclValue, Property, Value, parse_selectors, parse_stylesheet};

#[test]
fn sense_pseudo_classes_round_trip() {
	for src in [
		".pop:-stencil-backdrop-busy",
		".bar:-stencil-backdrop-dark > .ink",
		".bar:-stencil-backdrop-light .ink",
		":is(.pop, .card):not(:-stencil-backdrop-dark):-stencil-backdrop-busy",
		":is(.pop, .card):-stencil-backdrop-light:-stencil-backdrop-busy",
	] {
		let selectors = parse_selectors(src).unwrap();
		assert_eq!(selectors[0].to_string(), src);
	}
	let upper = parse_selectors(".pop:-STENCIL-Backdrop-Busy").unwrap();
	assert_eq!(upper[0].to_string(), ".pop:-stencil-backdrop-busy");
	assert!(parse_selectors(".pop:-stencil-backdrop-loud").is_err());
}

#[test]
fn sense_takes_none_or_auto() {
	let (sheet, errors) = parse_stylesheet(".a { -stencil-backdrop-sense: auto }", "t.css");
	assert!(errors.is_empty(), "{errors:?}");
	let d = &sheet.rules[0].declarations[0];
	assert_eq!(d.property, Property::StencilBackdropSense);
	assert!(matches!(&d.value, DeclValue::Value(v @ Value::Keyword(_)) if v.to_string() == "auto"));
	let (_, errors) = parse_stylesheet(".a { -stencil-backdrop-sense: on }", "t.css");
	assert!(!errors.is_empty());
}
