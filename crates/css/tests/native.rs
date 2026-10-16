//! Native-effect syntax and animation payload regressions.
use stencil_css::{
	DeclValue, FilterFn, Image, Length, LengthContext, Property as P, Scheme, Value, interpolate,
	parse_inline, parse_value, resolve_unresolved,
};

fn value(property: P, css: &str) -> Value {
	parse_value(property, css)
		.unwrap_or_else(|error| panic!("{}: {css}: {error:?}", property.name()))
}

#[test]
fn complete_native_authoring_surface_is_typed() {
	for (property, css) in [
		(
			P::StencilShape,
			"shape-union(8px, round-rect(0 0 80% 60px / 12px / 4), round-rect(60% 20px 40% 60px / \
			 20px))",
		),
		(P::StencilTextEffect, "morph"),
		(P::StencilProgress, "calc(1 / 2)"),
		(P::StencilTextStagger, ".02"),
		(P::StencilTextOffset, "calc(10% - 2px) 12px"),
		(P::StencilTextScale, ".8 1.2"),
		(P::StencilTextBlur, "4px"),
		(P::StencilTextDuration, "calc(2 * 150ms)"),
		(P::StencilSnapshotTransition, "genie"),
		(P::StencilSnapshotDuration, "350ms"),
		(P::StencilSnapshotTarget, "80% 90% 20px 30px"),
		(P::StencilBackgroundExtension, "mirror"),
		(P::StencilParticles, "particles(confetti, 4294967295, 128, 1200ms, -20)"),
		(P::StencilTime, "calc(1s + 250ms)"),
		(P::StencilFollow, "follow(3 .7 -1)"),
		(P::StencilFollowTarget, "10px 20%"),
		(P::StencilSquash, ".12"),
		(P::StencilDescendantAnimationDelay, "-60s"),
		(P::StencilDescendantAnimationDelay, "none"),
		(P::StencilCaretAnimation, "caret(680ms,320ms,70ms)"),
		(P::TransitionTimingFunction, "spring(400ms, .2)"),
		(P::Filter, "analytic-lens(12px, 2px 3px 4px, 1px) ripple(50% 50%, 8px, 12, 2, 120)"),
		(P::BackdropFilter, "variable-blur(12px, linear-gradient(transparent, black))"),
		(P::Filter, "snapshot-warp(.5, 10px 20px 40px 50px, -.8) dissolve(.5, 42)"),
		(P::Filter, "color-matrix(1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 0)"),
		(P::Filter, "monochrome() monochrome(currentColor) monochrome(#3ecf8e .6 1px)"),
		(
			P::BackgroundImage,
			"color-field(anchor(red, 20% 30%, 90px, 4px 5px, 1 2, 0 .5), anchor(blue, 80% 60%, \
			 120px))",
		),
		(
			P::BackgroundImage,
			"mesh-gradient(vertices(vertex(red, 0 0), vertex(blue, 100% 0), vertex(green, 0 100%)), \
			 triangles(triangle(0 1 2)))",
		),
		(P::BackgroundImage, "perimeter-gradient(20px, .25, red 0%, blue 50%, red 100%)"),
	] {
		value(property, css);
	}
	let Value::Particles(Some(particles)) =
		value(P::StencilParticles, "particles(poof, 4294967295, 8)")
	else {
		panic!()
	};
	assert_eq!(particles.seed, u32::MAX);
	assert_eq!(particles.count, 8);
	assert_eq!(particles.lifetime, 1.0);
	assert_eq!(particles.gravity, 120.0);
	// A knockout alone keeps the ink currentColor.
	let Value::Filters(filters) = value(P::Filter, "monochrome(.5)") else {
		panic!()
	};
	assert_eq!(filters, [FilterFn::Monochrome {
		ink:      None,
		knockout: 0.5,
		stroke:   Length::ZERO,
	}]);
}

#[test]
fn invalid_units_ranges_topologies_and_nonfinite_values_fail() {
	for (property, css) in [
		(P::StencilShape, "shape-union(0px)"),
		(P::StencilShape, "shape-union(0px, round-rect(0 0 -2px 20px / 4px))"),
		(P::StencilShape, "shape-union(0px, round-rect(0 0 20px 20px / 4px / 9))"),
		(P::StencilTextOffset, "2 3px"),
		(P::StencilTextOffset, "2px"),
		(P::StencilTextOffset, "calc(2px * 3px) 0"),
		(P::StencilTextOffset, "calc(2px + 1) 0"),
		(P::StencilTextOffset, "calc(2px / 0) 0"),
		(P::StencilTextOffset, "1e99px 0"),
		(P::StencilProgress, "1e99"),
		(P::StencilProgress, "calc(2s)"),
		(P::StencilProgress, "calc(1 / 0)"),
		(P::StencilTextScale, "1 2 3"),
		(P::StencilTextStagger, "-.1"),
		(P::StencilTextBlur, "-1px"),
		(P::StencilTextDuration, "10px"),
		(P::StencilTextDuration, "-1ms"),
		(P::StencilTime, "1e99s"),
		(P::StencilParticles, "particles(poof, -1, 2)"),
		(P::StencilParticles, "particles(poof, 4294967296, 2)"),
		(P::StencilParticles, "particles(poof, 1.5, 2)"),
		(P::StencilParticles, "particles(poof, 1, 2, 0s)"),
		(P::StencilFollow, "follow(0 1 1)"),
		(P::StencilFollow, "follow(1 -1 1)"),
		(P::StencilSquash, ".16"),
		(P::StencilDescendantAnimationDelay, "10px"),
		(P::StencilDescendantAnimationDelay, "-1e99s"),
		(P::StencilCaretAnimation, "caret(0s,1s,0s)"),
		(P::StencilCaretAnimation, "caret(1s,-1s,0s)"),
		(P::TransitionTimingFunction, "spring(0s, .2)"),
		(P::TransitionTimingFunction, "spring(1s, -1)"),
		(P::TransitionTimingFunction, "spring(1s, 1)"),
		(P::Filter, "analytic-lens(0px, 1px 1px 1px)"),
		(P::Filter, "analytic-lens(1px, 1px 1px)"),
		(P::Filter, "monochrome(red -1)"),
		(P::Filter, "monochrome(red 1.5)"),
		(P::Filter, "monochrome(red 1 -1px)"),
		(P::Filter, "monochrome(red 1 1px 0)"),
		(P::Filter, "color-matrix(1 0 0)"),
		(P::Filter, "color-matrix(1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 0 1)"),
		(P::Filter, "variable-blur(2px, none)"),
		(P::Filter, "ripple(0 0, 2px, 1, -1, 1)"),
		(P::BackgroundImage, "color-field()"),
		(P::BackgroundImage, "color-field(anchor(red, 0 0, 2px, 1px 2px))"),
		(P::BackgroundImage, "perimeter-gradient(2px, 0, red)"),
		(
			P::BackgroundImage,
			"mesh-gradient(vertices(vertex(red, 0 0), vertex(blue, 100% 0), vertex(green, 0 100%)), \
			 triangles(triangle(0 1 3)))",
		),
		(
			P::BackgroundImage,
			"mesh-gradient(vertices(vertex(red, 0 0), vertex(blue, 100% 0), vertex(green, 0 100%)), \
			 triangles(triangle(0 1 1)))",
		),
	] {
		assert!(
			parse_value(property, css).is_err(),
			"unexpectedly accepted {}: {css}",
			property.name()
		);
	}
}

#[test]
fn variables_and_calc_preserve_reference_geometry() {
	let raw = "shape-union(var(--blend), round-rect(calc(50% - 4px) 0 80px 40px / 8px))";
	let (decls, errors) = parse_inline(&format!("-stencil-shape:{raw}"));
	assert!(errors.is_empty());
	assert!(matches!(decls[0].value, DeclValue::Unresolved(_)));
	let resolved = resolve_unresolved(
		P::StencilShape,
		raw,
		&|name| (name == "--blend").then(|| "6px".into()),
		Scheme::Light,
	)
	.unwrap();
	let Value::ShapeUnion(Some(shape)) = &resolved[0].1 else {
		panic!()
	};
	assert_eq!(
		shape.shapes[0].rect[0].resolve(&LengthContext { percent_base: 200.0, ..Default::default() }),
		96.0
	);
	assert_eq!(shape.smoothness, Length::Px(6.0));
	let shapes = std::iter::repeat_n("round-rect(0 0 20px 20px / 4px)", 12)
		.collect::<Vec<_>>()
		.join(",");
	let Value::ShapeUnion(Some(shape)) =
		value(P::StencilShape, &format!("shape-union(4px,{shapes})"))
	else {
		panic!()
	};
	assert_eq!(shape.shapes.len(), 12);
}

#[test]
fn filter_parameters_interpolate_in_list_order() {
	let a = value(
		P::Filter,
		"snapshot-warp(0, 0 0 10px 20px, -1) dissolve(0, 7) ripple(0 0, 2px, 2, 0, 10)",
	);
	let b = value(
		P::Filter,
		"snapshot-warp(1, 20px 40px 30px 40px, 1) dissolve(1, 7) ripple(100% 100%, 6px, 4, 2, 30)",
	);
	let Value::Filters(f) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	assert!(
		matches!(&f[0],FilterFn::SnapshotWarp {progress,curvature,target} if *progress == 0.5 && *curvature == 0.0 && target[0] == Length::Px(10.0))
	);
	assert!(matches!(&f[1],FilterFn::Dissolve {progress,seed:7} if *progress == 0.5));
	assert!(
		matches!(&f[2],FilterFn::Ripple {amplitude,frequency,decay,speed,..} if *amplitude == Length::Px(4.0) && *frequency == 3.0 && *decay == 1.0 && *speed == 20.0)
	);
	assert!(
		interpolate(&value(P::Filter, "dissolve(0,1)"), &value(P::Filter, "dissolve(1,2)"), 0.5)
			.is_none()
	);
	assert!(interpolate(&a, &value(P::Filter, "snapshot-warp(1, 0 0 10px 10px)"), 0.5).is_none());
}

#[test]
fn shape_lens_matrix_and_mask_components_animate() {
	let a = value(P::StencilShape, "shape-union(0px,round-rect(0 0 20px 40px / 4px / 2))");
	let b = value(P::StencilShape, "shape-union(8px,round-rect(10px 20px 40px 60px / 12px / 6))");
	let Value::ShapeUnion(Some(shape)) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	assert_eq!(shape.smoothness, Length::Px(4.0));
	assert_eq!(shape.shapes[0].rect[1], Length::Px(10.0));
	assert_eq!(shape.shapes[0].exponent, 4.0);
	assert!(interpolate(&a, &value(P::StencilShape, "none"), 0.5).is_none());

	let a = value(
		P::Filter,
		"analytic-lens(2px, -2px 0px 2px, 0px) variable-blur(2px,linear-gradient(black \
		 0%,transparent 100%))",
	);
	let b = value(
		P::Filter,
		"analytic-lens(6px, 2px 4px 6px, 4px) variable-blur(6px,linear-gradient(transparent \
		 20%,black 80%))",
	);
	let Value::Filters(filters) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	assert!(
		matches!(&filters[0],FilterFn::AnalyticLens{band,strength,pre_blur} if *band == Length::Px(4.0) && strength[0] == Length::Px(0.0) && *pre_blur == Length::Px(2.0))
	);
	let FilterFn::VariableBlur { sigma, mask } = &filters[1] else {
		panic!()
	};
	assert_eq!(*sigma, Length::Px(4.0));
	let Image::Linear(mask) = mask.as_ref() else {
		panic!()
	};
	assert_eq!(mask.stops[0].position, Some(Length::Percent(10.0)));

	let a = value(P::Filter, "color-matrix(1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 0)");
	let b = value(P::Filter, "color-matrix(0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1)");
	let Value::Filters(filters) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	let FilterFn::ColorMatrix(rows) = &filters[0] else {
		panic!()
	};
	assert_eq!(rows[0][0], 0.5);
	assert_eq!(rows[3][4], 0.5);
}

#[test]
fn mesh_connectivity_is_discrete_but_vertices_animate() {
	let a = value(
		P::BackgroundImage,
		"mesh-gradient(vertices(vertex(red,0 0),vertex(blue,100% 0),vertex(green,0 \
		 100%)),triangles(triangle(0 1 2)))",
	);
	let b = value(
		P::BackgroundImage,
		"mesh-gradient(vertices(vertex(blue,20px 0),vertex(red,80% 0),vertex(green,0 \
		 80%)),triangles(triangle(0 1 2)))",
	);
	let Value::Images(images) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	let Image::Mesh(mesh) = &images[0] else {
		panic!()
	};
	assert_eq!(mesh.vertices[0].position[0], Length::Px(10.0));
	let changed = value(
		P::BackgroundImage,
		"mesh-gradient(vertices(vertex(red,0 0),vertex(blue,100% 0),vertex(green,0 \
		 100%)),triangles(triangle(0 2 1)))",
	);
	assert!(interpolate(&a, &changed, 0.5).is_none());
}

#[test]
fn fill_topology_interpolates_or_switches_discretely() {
	let a = value(P::BackgroundImage, "color-field(anchor(red, 0 0, 10px, 0 0, 0 0, 0 0))");
	let b =
		value(P::BackgroundImage, "color-field(anchor(blue, 100% 100%, 30px, 4px 8px, 2 4, 1 2))");
	let Value::Images(images) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	let Image::ColorField(field) = &images[0] else {
		panic!()
	};
	assert_eq!(field.anchors[0].radius, Length::Px(20.0));
	assert_eq!(field.anchors[0].frequency, [1.0, 2.0]);
	assert_eq!(field.anchors[0].amplitude, [Length::Px(2.0), Length::Px(4.0)]);
	assert_ne!(Value::Color(field.anchors[0].color), value(P::Color, "red"));
	let extra =
		value(P::BackgroundImage, "color-field(anchor(red, 0 0, 10px),anchor(blue, 0 0, 10px))");
	assert!(interpolate(&a, &extra, 0.5).is_none());
	let a = value(P::BackgroundImage, "perimeter-gradient(0px, 0, red 0%, blue 100%)");
	let b = value(P::BackgroundImage, "perimeter-gradient(20px, 1, blue 20%, red 80%)");
	let Value::Images(images) = interpolate(&a, &b, 0.5).unwrap() else {
		panic!()
	};
	let Image::Perimeter(p) = &images[0] else {
		panic!()
	};
	assert_eq!(p.phase, 0.5);
	assert_eq!(p.radius, Length::Px(10.0));
	assert_eq!(p.stops[0].position, Some(Length::Percent(10.0)));
}

#[test]
fn keyframe_payloads_use_the_same_interpolator_as_transitions() {
	let (sheet, errors) = stencil_css::parse_stylesheet(
		"@keyframes wave { from { -stencil-time:0s; filter:ripple(0 0, 2px, 1, 0, 10) } to { \
		 -stencil-time:2s; filter:ripple(100% 100%, 6px, 3, 2, 30) } }",
		"native.css",
	);
	assert!(errors.is_empty(), "{errors:?}");
	let frames = &sheet.keyframes[0].frames;
	for property in [P::StencilTime, P::Filter] {
		assert!(property.animatable());
		let endpoint = |index: usize| {
			let declaration = frames[index]
				.declarations
				.iter()
				.find(|d| d.property == property)
				.unwrap();
			let DeclValue::Value(value) = &declaration.value else {
				panic!()
			};
			value
		};
		let halfway = interpolate(endpoint(0), endpoint(1), 0.5).unwrap();
		assert_ne!(&halfway, endpoint(0));
		assert_ne!(&halfway, endpoint(1));
	}
}

#[test]
fn clocks_caret_and_spring_use_existing_animation_values() {
	assert_eq!(
		interpolate(&value(P::StencilTime, "0s"), &value(P::StencilTime, "2s"), 0.25),
		Some(Value::Time(0.5))
	);
	assert_eq!(
		interpolate(
			&value(P::StencilCaretAnimation, "caret(1s,0s,0s)"),
			&value(P::StencilCaretAnimation, "caret(2s,1s,100ms)"),
			0.5
		),
		Some(Value::CaretAnimation(Some([1.5, 0.5, 0.05])))
	);
	assert!(
		interpolate(
			&value(P::StencilCaretAnimation, "auto"),
			&value(P::StencilCaretAnimation, "blink"),
			0.5
		)
		.is_none()
	);
	let Value::Timings(t) = value(P::TransitionTimingFunction, "spring(400ms,.3)") else {
		panic!()
	};
	assert_eq!(t[0].evaluate(0.0), 0.0);
	assert_eq!(t[0].evaluate(1.0), 1.0);
	let expected = 1.0
		+ stencil_css::physics::SpringParams::from_duration(0.4, 0.3)
			.eval(-1.0, 0.0, 0.2)
			.0;
	assert!((f64::from(t[0].evaluate(0.5)) - expected).abs() < 1e-5);
	let fast = stencil_css::TimingFunction::Spring { duration: 0.1, bounce: 0.0 };
	let slow = stencil_css::TimingFunction::Spring { duration: 0.8, bounce: 0.0 };
	assert!(fast.evaluate_in(0.1, 1.0) > 0.95);
	assert!(slow.evaluate_in(0.1, 1.0) < 0.3);
	assert!((fast.evaluate_in(0.2, 0.5) - fast.evaluate_in(0.1, 1.0)).abs() < 1e-6);
}
