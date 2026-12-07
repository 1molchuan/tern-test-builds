use stencil_math::Vec2;
use stencil_path::{PathBuilder, Seg};
use stencil_svg::eval::{Evaluator, RootViewport, Shape, dimensions, radii};

use super::*;
use crate::paint::svg::{scene::Scratch, units};

/// A document with an `svg` holding one `tag` element with `attrs`.
fn document(tag: Tag, attrs: &[(&'static str, &'static str)]) -> (Document, NodeId, NodeId) {
	let mut doc = Document::new();
	doc.set_viewport(200.0, 200.0, 1.0);
	let svg = doc.create(Tag::Svg);
	let body = doc.body();
	doc.append(body, svg);
	let node = doc.create(tag);
	for &(name, value) in attrs {
		doc.set_attr(node, name, value);
	}
	doc.append(svg, node);
	doc.update(0.0);
	(doc, svg, node)
}

/// The outline kept after evaluating the node at viewport `vp`.
fn outlined(kept: &Paths, doc: &Document, node: NodeId, vp: Size) -> Vec<Seg> {
	let cursor = Cursor::default();
	let svg = doc.parent(node).expect("an SVG parent");
	let host = Dom { doc, root: svg, paths: kept, text: &cursor };
	let evaluator = Evaluator::new(&host, svg, units(vp, 16.0)).expect("an SVG root");
	let viewport = RootViewport::new(Rect::from_origin_size(Vec2::ZERO, vp));
	let mut sink = Scratch::default();
	evaluator
		.evaluate(&mut sink, viewport, None)
		.expect("SVG evaluation");
	kept.borrow()[&node]
		.shape
		.as_ref()
		.and_then(|shape| shape.path.as_ref())
		.expect("a kept outline")
		.segs()
		.to_vec()
}

/// The outline of shape `node` built with nothing kept.
fn fresh(doc: &Document, node: NodeId, vp: Size) -> Vec<Seg> {
	outlined(&Paths::default(), doc, node, vp)
}

#[test]
fn a_changed_geometry_attribute_rebuilds_the_outline() {
	type Attrs = &'static [(&'static str, &'static str)];
	let cases: [(Tag, Attrs, Attrs); 4] = [
		(Tag::Circle, &[("r", "5"), ("cx", "10"), ("cy", "10")], &[
			("r", "6"),
			("cx", "50%"),
			("cy", "2em"),
		]),
		(Tag::Rect, &[("width", "8"), ("height", "6"), ("x", "1"), ("y", "2")], &[
			("width", "9"),
			("height", "7"),
			("x", "3"),
			("y", "4"),
		]),
		(Tag::Line, &[("x1", "0"), ("y1", "0"), ("x2", "8"), ("y2", "8")], &[
			("x1", "1"),
			("y1", "2"),
			("x2", "9"),
			("y2", "10"),
		]),
		(Tag::Path, &[("d", "M0 0h8v8z")], &[("d", "M0 0h9v9z")]),
	];
	let vp = Size::new(100.0, 100.0);
	for (tag, attrs, changes) in cases {
		let (mut doc, svg, node) = document(tag, attrs);
		let kept = Paths::default();
		let mut before = outlined(&kept, &doc, node, vp);
		for &(name, value) in changes {
			doc.set_attr(node, name, value);
			let now = outlined(&kept, &doc, node, vp);
			assert_eq!(now, fresh(&doc, node, vp), "{tag:?} {name}");
			assert_ne!(now, before, "{tag:?} {name} kept the outline before");
			before = now;
		}
		let cursor = Cursor::default();
		let dom = Dom { doc: &doc, root: svg, paths: &kept, text: &cursor };
		let bases = units(vp, 16.0);
		let root_style = dom.style(svg, None, &bases, false);
		let style = dom.style(node, Some(&root_style), &bases, false);
		let shape = match tag {
			Tag::Circle => Shape::Circle,
			Tag::Rect => Shape::Rect,
			Tag::Line => Shape::Line,
			Tag::Path => Shape::Path,
			_ => unreachable!("the retained outline cases above"),
		};
		let font_size = style.font_size();
		let input = Outline {
			shape,
			size: if shape == Shape::Rect { dimensions(&style) } else { [None; 2] },
			radii: if shape == Shape::Rect { radii(&style) } else { [None; 2] },
			units: if shape == Shape::Path {
				units(Size::ZERO, 0.0)
			} else {
				UnitsContext {
					font_size,
					root_font_size: root_style.font_size(),
					x_height: font_size * 0.5,
					font_style: Some(&style),
					root_style: Some(&root_style),
					..bases
				}
			},
		};
		let mut scratch = PathBuilder::default();
		let path = dom
			.outline(node, input, || {
				scratch.segs.push(Seg::Move(Vec2::ZERO));
				None
			})
			.expect("an unchanged shape");
		assert_eq!(path.segs(), before);
		assert!(scratch.segs.is_empty(), "{tag:?} was built again");
	}
}

#[test]
fn an_outline_follows_the_viewport_and_the_computed_radii() {
	let (mut doc, _, node) = document(Tag::Rect, &[("width", "50%"), ("height", "10")]);
	let kept = Paths::default();
	let narrow = outlined(&kept, &doc, node, Size::new(100.0, 100.0));
	let wide = outlined(&kept, &doc, node, Size::new(200.0, 100.0));
	assert_ne!(wide, narrow);
	assert_eq!(wide, fresh(&doc, node, Size::new(200.0, 100.0)));
	doc.set_style(node, "rx: 3px");
	doc.update(1.0);
	let round = outlined(&kept, &doc, node, Size::new(200.0, 100.0));
	assert_ne!(round, wide);
	assert_eq!(round, fresh(&doc, node, Size::new(200.0, 100.0)));
}

#[test]
fn a_changed_view_or_transform_attribute_parses_again() {
	let (mut doc, svg, node) = document(Tag::G, &[("transform", "translate(4 2)")]);
	let kept = Paths::default();
	let cursor = Cursor::default();
	let view = |doc: &Document| {
		let host = Dom { doc, root: svg, paths: &kept, text: &cursor };
		Evaluator::new(&host, svg, units(Size::new(200.0, 200.0), 16.0)).expect("an SVG root");
		host.view(svg, || panic!("the evaluator retained the view"))
	};
	let meet = PreserveAspectRatio::default();
	assert_eq!(view(&doc), None);
	doc.set_attr(svg, "viewBox", "0 0 16 8");
	assert_eq!(view(&doc), Some((Rect::new(0.0, 0.0, 16.0, 8.0), meet)));
	assert_eq!(view(&doc), Some((Rect::new(0.0, 0.0, 16.0, 8.0), meet)));
	doc.set_attr(svg, "viewBox", "0 0 32 8");
	assert_eq!(view(&doc), Some((Rect::new(0.0, 0.0, 32.0, 8.0), meet)));
	doc.set_attr(svg, "preserveAspectRatio", "none");
	let stretch =
		PreserveAspectRatio { defer: false, align: stencil_svg::Align::None, slice: false };
	assert_eq!(view(&doc), Some((Rect::new(0.0, 0.0, 32.0, 8.0), stretch)));
	doc.remove_attr(svg, "viewBox");
	assert_eq!(view(&doc), None);

	let origin = |doc: &Document| {
		let host = Dom { doc, root: svg, paths: &kept, text: &cursor };
		host
			.kept_transform(node)
			.unwrap_or(Affine2::IDENTITY)
			.transform_point2(Vec2::ZERO)
	};
	assert_eq!(origin(&doc), Vec2::new(4.0, 2.0));
	assert_eq!(origin(&doc), Vec2::new(4.0, 2.0));
	doc.set_attr(node, "transform", "translate(1 3)");
	assert_eq!(origin(&doc), Vec2::new(1.0, 3.0));
	doc.remove_attr(node, "transform");
	assert_eq!(origin(&doc), Vec2::ZERO);
}
