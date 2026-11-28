//! Material interpolation: `filter` and `backdrop-filter` lists pair up by
//! position, the shorter padded with the identity of the longer one's
//! functions, and background colors blend with their alpha, so glass can
//! arrive by ramping its material at `opacity: 1`.

use stencil_css::{FilterFn, Length, Property, Value, interpolate_property, parse_value};

fn value(property: Property, css: &str) -> Value {
	parse_value(property, css).unwrap_or_else(|error| panic!("{css}: {error:?}"))
}

/// The backdrop filter list `from` → `to` at `t`.
fn backdrop(from: &str, to: &str, t: f32) -> Option<Vec<FilterFn>> {
	let (a, b) = (value(Property::BackdropFilter, from), value(Property::BackdropFilter, to));
	match interpolate_property(Property::BackdropFilter, &a, &b, t)? {
		Value::Filters(list) => Some(list),
		other => panic!("not a filter list: {other:?}"),
	}
}

fn close(a: f32, b: f32) -> bool {
	(a - b).abs() < 1e-4
}

#[test]
fn matching_lists_interpolate_pairwise() {
	let mid = backdrop(
		"blur(10px) saturate(100%) brightness(1)",
		"blur(30px) saturate(180%) brightness(.8)",
		0.5,
	)
	.expect("same kinds interpolate");
	let [FilterFn::Blur(blur), FilterFn::Saturate(saturate), FilterFn::Brightness(brightness)] =
		&mid[..]
	else {
		panic!("{mid:?}")
	};
	assert_eq!(*blur, Length::Px(20.0));
	assert!(close(*saturate, 1.4), "{saturate}");
	assert!(close(*brightness, 0.9), "{brightness}");
}

#[test]
fn none_ramps_from_the_identity_of_every_function() {
	let list = "blur(30px) saturate(160%) brightness(.85) contrast(1.2) grayscale(1) sepia(1) \
	            invert(1) opacity(.5) hue-rotate(90deg)";
	let mid = backdrop("none", list, 0.5).expect("none pads with identities");
	assert_eq!(mid.len(), 9);
	assert_eq!(mid[0], FilterFn::Blur(Length::Px(15.0)));
	let amounts: Vec<f32> = mid[1..]
		.iter()
		.map(|f| match f {
			FilterFn::Saturate(x)
			| FilterFn::Brightness(x)
			| FilterFn::Contrast(x)
			| FilterFn::Grayscale(x)
			| FilterFn::Sepia(x)
			| FilterFn::Invert(x)
			| FilterFn::Opacity(x)
			| FilterFn::HueRotate(x) => *x,
			other => panic!("{other:?}"),
		})
		.collect();
	for (got, want) in amounts.iter().zip([1.3, 0.925, 1.1, 0.5, 0.5, 0.5, 0.75, 45.0]) {
		assert!(close(*got, want), "{amounts:?}");
	}

	// And back out: the end that lacks them takes their identity.
	let out = backdrop(list, "none", 1.0).expect("ramps out");
	assert_eq!(out[0], FilterFn::Blur(Length::Px(0.0)));
	assert_eq!(out[1], FilterFn::Saturate(1.0));
}

#[test]
fn a_shorter_list_is_padded_with_identities() {
	// The glass arrival: `blur(0)` → the `--pop-filter` recipe.
	let mid = backdrop("blur(0)", "blur(30px) saturate(180%)", 0.25).expect("prefix matches");
	assert!(
		matches!(&mid[..], [FilterFn::Blur(Length::Px(b)), FilterFn::Saturate(s)]
			if close(*b, 7.5) && close(*s, 1.2)),
		"{mid:?}"
	);
	let mid = backdrop("blur(30px) saturate(180%)", "blur(10px)", 0.5).expect("prefix matches");
	assert!(
		matches!(&mid[..], [FilterFn::Blur(Length::Px(b)), FilterFn::Saturate(s)]
			if close(*b, 20.0) && close(*s, 1.4)),
		"{mid:?}"
	);
}

#[test]
fn lists_that_differ_in_kind_are_discrete() {
	assert_eq!(backdrop("saturate(2) blur(4px)", "blur(4px) saturate(2)", 0.5), None);
	assert_eq!(backdrop("blur(4px)", "url(#f) blur(4px)", 0.5), None);
	assert_eq!(backdrop("none", "url(#f)", 0.5), None);
}

#[test]
fn background_alpha_ramps_in_premultiplied_srgb() {
	let (a, b) = (
		value(Property::BackgroundColor, "transparent"),
		value(Property::BackgroundColor, "rgb(245 245 246 / 86%)"),
	);
	let Some(Value::Color(mid)) = interpolate_property(Property::BackgroundColor, &a, &b, 0.5)
	else {
		panic!("colors interpolate")
	};
	assert!(close(mid.a(), 0.43), "{mid:?}");
	// Premultiplied: transparent black does not darken the face on the way.
	assert!(close(mid.r(), 245.0 / 255.0) && close(mid.b(), 246.0 / 255.0), "{mid:?}");
}
