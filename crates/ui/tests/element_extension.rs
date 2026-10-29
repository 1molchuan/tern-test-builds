//! Element extensions through a real Document: restyle dispatch gated by the
//! extension's value groups, tracking, removal, frame hooks and paint.
//!
//! The extension and property tables are process-wide and freeze at the
//! first Document, so this binary registers once and holds one test.

use std::{cell::Cell, sync::LazyLock};

use stencil_color::{Rgba, Rgba8};
use stencil_ui::{
	ComputedStyle, Document, ElementExtension, ExtensionDesc, ExtensionId, Interest, NodeId,
	PaintCx, Tag,
	css::{Invalidation, Property, PropertyDesc, Syntax, Value, register_property},
	gfx, register_extension,
};

/// The probe's longhand, registered at the start of the test.
static GLOW: LazyLock<Property> = LazyLock::new(|| {
	register_property(PropertyDesc {
		name:         "-test-glow",
		syntax:       Syntax::Number,
		initial:      "0",
		inherited:    false,
		animatable:   true,
		invalidation: Invalidation::Paint,
	})
});

/// `-test-glow` of `style`.
fn glow(style: &ComputedStyle) -> f32 {
	match style.get(*GLOW) {
		Value::Number(n) => *n,
		_ => 0.0,
	}
}

/// Records every hook call.
#[derive(Default)]
struct Probe {
	changed: Vec<NodeId>,
	removed: Vec<NodeId>,
	ticks:   usize,
	flushes: usize,
	paints:  Cell<usize>,
}

impl ElementExtension for Probe {
	fn style_changed(
		&mut self,
		_doc: &mut Document,
		node: NodeId,
		style: &ComputedStyle,
	) -> Interest {
		self.changed.push(node);
		if glow(style) > 0.0 {
			Interest::Track
		} else {
			Interest::Ignore
		}
	}

	fn tick(&mut self, _doc: &mut Document) {
		self.ticks += 1;
	}

	fn flushed(&mut self, _doc: &mut Document) {
		self.flushes += 1;
	}

	fn paint(&self, cx: &mut PaintCx<'_>) {
		self.paints.set(self.paints.get() + 1);
		cx.scene.fill(
			cx.content,
			gfx::Radii::ZERO,
			&gfx::Paint::Solid(Rgba::new(1.0, 0.0, 0.0, 1.0)),
		);
	}

	fn ink(
		&self,
		_doc: &Document,
		_node: NodeId,
		_style: &ComputedStyle,
		content: gfx::Rect,
	) -> Option<gfx::Rect> {
		Some(content)
	}

	fn removed(&mut self, _doc: &mut Document, node: NodeId) {
		self.removed.push(node);
	}
}

/// Appends a `div` with `class` to `parent`.
fn element(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	doc.append(parent, node);
	node
}

#[test]
fn extensions_hear_only_declaring_or_tracked_elements_and_paint_their_looks() {
	let property = *GLOW;
	let id = register_extension(ExtensionDesc {
		name:       "test-glow",
		properties: vec![property],
		paints:     Some(|style| glow(style) > 0.0),
		transforms: None,
		prepare:    None,
		create:     |_| -> Box<dyn ElementExtension> { Box::new(Probe::default()) },
	});
	assert_eq!(id.name(), "test-glow");

	let mut doc = Document::new();
	doc.set_viewport(100.0, 100.0, 1.0);
	let errors = doc.add_sheet(
		"extension.css",
		"body{margin:0} div{width:20px;height:20px}
		 .glow{-test-glow:1} .off{-test-glow:0} .red{color:red}",
	);
	assert!(errors.is_empty(), "{errors:?}");
	let body = doc.body();
	let lit = element(&mut doc, body, "glow");
	let plain = element(&mut doc, body, "plain");
	doc.update(0.0);
	fn probe(doc: &Document, id: ExtensionId) -> &Probe {
		doc.extension::<Probe>(id).expect("the probe")
	}
	let changed = probe(&doc, id).changed.len();
	assert!(changed > 0, "the declaring element is dispatched");
	assert!(
		probe(&doc, id).changed.iter().all(|&node| node == lit),
		"only the declaring element is dispatched"
	);
	assert!(doc.extension_tracks(id, lit));
	assert!(!doc.extension_tracks(id, plain));
	assert_eq!(probe(&doc, id).ticks, 1, "update ticks every extension");
	assert!(probe(&doc, id).flushes >= 1, "flush reaches every extension");

	// A restyle that declares none of its longhands does not reach it.
	doc.add_class(plain, "red");
	doc.flush();
	assert_eq!(probe(&doc, id).changed.len(), changed);
	// A tracked element hears every change, also one leaving its longhands
	// at their initial values, and stops being tracked when the extension
	// loses interest.
	doc.add_class(lit, "red");
	doc.flush();
	assert_eq!(probe(&doc, id).changed.len(), changed + 1);
	doc.add_class(lit, "off");
	doc.flush();
	assert_eq!(probe(&doc, id).changed.len(), changed + 2);
	assert!(!doc.extension_tracks(id, lit));
	doc.add_class(lit, "red");
	doc.remove_class(lit, "red");
	doc.flush();
	assert_eq!(probe(&doc, id).changed.len(), changed + 2, "untracked and undeclared again");
	doc.remove_class(lit, "off");
	doc.flush();
	assert!(doc.extension_tracks(id, lit));

	// Paint and ink reach boxes whose look the extension paints.
	if let Ok(gpu) = gfx::Gpu::new() {
		let mut renderer = gfx::Renderer::new(&gpu);
		doc.flush();
		let scene = doc.scene(&gpu, &mut renderer).clone();
		let image = renderer.render_to_image(
			&gpu,
			&scene,
			&mut doc.glyph_source(),
			100,
			100,
			1.0,
			Rgba::WHITE,
		);
		assert!(probe(&doc, id).paints.get() >= 1);
		assert_eq!(image.pixel(10, 10), Rgba8([255, 0, 0, 255]), "the extension painted the box");
		assert_eq!(image.pixel(10, 30), Rgba8([255, 255, 255, 255]), "not the plain box");
	}

	// Removal reaches only the extensions tracking the element.
	doc.remove(plain);
	doc.remove(lit);
	assert_eq!(probe(&doc, id).removed, [lit]);

	// The table froze with the first Document.
	let late = std::panic::catch_unwind(|| {
		register_extension(ExtensionDesc {
			name:       "late",
			properties: Vec::new(),
			paints:     None,
			transforms: None,
			prepare:    None,
			create:     |_| -> Box<dyn ElementExtension> { Box::new(Probe::default()) },
		})
	});
	assert!(late.is_err(), "registration after the first Document panics");
}
