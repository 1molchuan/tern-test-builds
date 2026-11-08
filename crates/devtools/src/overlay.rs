//! The overlay the agent draws in the inspected document.
//!
//! Chrome's element highlight (margin, border, padding and content boxes in
//! their colors, with a `div.class  120 × 32` label) and the rect layers
//! other panels draw (paint flashing, layer borders, flex and grid outlines,
//! the fingers of touch emulation).
//!
//! It is real DOM, like the runtime's tooltip layer: one
//! `div[data-devtools=overlay]` last under `<body>`, `position:fixed`,
//! `pointer-events:none`, `aria-hidden`, styled inline only (no stylesheet
//! of its own), so hit testing, the accessibility tree and the app's sheets
//! never see it. The Elements tree hides it. Writes happen only when what it
//! shows changed.

use std::borrow::Cow;

use stencil_ui::{Document, NodeId, Tag, css::Property, gfx::Size};

use crate::{ATTR, link::Highlight, node};

/// Chrome's highlight colors.
mod color {
	/// The content box.
	pub const CONTENT: &str = "rgba(111,168,220,.66)";
	/// The padding.
	pub const PADDING: &str = "rgba(147,196,125,.55)";
	/// The border.
	pub const BORDER: &str = "rgba(255,229,153,.66)";
	/// The margin.
	pub const MARGIN: &str = "rgba(246,178,107,.66)";
	/// A highlighted rect without a box model (a layer).
	pub const RECT: &str = "rgba(111,168,220,.5)";
}

/// A rect a panel draws in a named overlay layer ([`Overlay::marks`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
	/// `[x, y, width, height]` in viewport CSS px.
	pub rect:    [f32; 4],
	/// Fill color (CSS).
	pub fill:    Option<Cow<'static, str>>,
	/// 1px outline color (CSS).
	pub outline: Option<Cow<'static, str>>,
	/// The outline is dashed.
	pub dashed:  bool,
	/// A small tag at its top-left corner.
	pub label:   Option<String>,
	/// It is the ellipse inside `rect` (a finger), not the rect.
	pub round:   bool,
}

/// The highlight's elements.
#[derive(Clone, Copy, Debug)]
struct Boxes {
	/// The margin ring.
	margin:  NodeId,
	/// The border ring.
	border:  NodeId,
	/// The padding ring, filled with the content color.
	padding: NodeId,
	/// The label.
	label:   NodeId,
	/// The label's name part.
	name:    NodeId,
	/// The label's size part.
	size:    NodeId,
}

/// A pooled mark element and what it last showed.
#[derive(Debug)]
struct Slot {
	/// The element.
	node:  NodeId,
	/// Its inline style.
	style: String,
	/// Its text.
	label: String,
}

/// The overlay in one inspected document.
#[derive(Debug, Default)]
pub struct Overlay {
	/// `div[data-devtools=overlay]`, once created.
	root:   Option<NodeId>,
	/// The highlight's elements, once created.
	boxes:  Option<Boxes>,
	/// What the highlight last wrote (inline styles per box and label
	/// text), to skip unchanged frames; `None` while hidden.
	shown:  Option<[String; 5]>,
	/// Named mark layers and their pooled elements.
	layers: Vec<(&'static str, Vec<Slot>)>,
}

impl Overlay {
	/// The overlay's root element, once created.
	pub const fn root(&self) -> Option<NodeId> {
		self.root
	}

	/// Whether `node` is the overlay or inside it.
	pub fn contains(&self, doc: &Document, node: NodeId) -> bool {
		self
			.root
			.is_some_and(|root| doc.inclusive_ancestors(node).any(|a| a == root))
	}

	/// Shows `what` (the element's box model, or a rect) or hides the
	/// highlight. Call every serve while it shows: the element may move.
	pub fn highlight(&mut self, doc: &mut Document, what: Option<&Highlight>) {
		let geometry = what.and_then(|what| match what {
			Highlight::Node(node) => node_geometry(doc, *node),
			Highlight::Rect { rect, label } => Some(rect_geometry(*rect, label)),
		});
		let Some(geometry) = geometry else {
			if self.shown.take().is_some()
				&& let Some(boxes) = self.boxes
			{
				for node in [boxes.margin, boxes.border, boxes.padding, boxes.label] {
					doc.set_style(node, "display:none");
				}
			}
			return;
		};
		let root = self.ensure_root(doc);
		let zoom = doc.node(root).style().computed.zoom();
		let boxes = match self.boxes {
			Some(boxes) if doc.contains(boxes.margin) => boxes,
			_ => {
				let boxes = make_boxes(doc, root);
				self.boxes = Some(boxes);
				self.shown = None;
				boxes
			},
		};
		let styles = geometry.styles(doc.viewport, zoom);
		if self.shown.as_ref() == Some(&styles) {
			return;
		}
		let nodes = [boxes.margin, boxes.border, boxes.padding, boxes.label];
		for (i, node) in nodes.into_iter().enumerate() {
			if self.shown.as_ref().is_none_or(|s| s[i] != styles[i]) {
				doc.set_style(node, styles[i].as_str());
			}
		}
		if self.shown.as_ref().is_none_or(|s| s[4] != styles[4]) {
			doc.set_text(boxes.name, &geometry.name);
			doc.set_text(boxes.size, &geometry.size);
		}
		self.shown = Some(styles);
	}

	/// Shows `marks` as layer `layer` (replacing what it showed; empty
	/// removes it).
	pub fn marks(&mut self, doc: &mut Document, layer: &'static str, marks: &[Mark]) {
		if marks.is_empty() && !self.layers.iter().any(|(name, _)| *name == layer) {
			return;
		}
		let root = self.ensure_root(doc);
		let zoom = doc.node(root).style().computed.zoom();
		let at = self
			.layers
			.iter()
			.position(|(name, _)| *name == layer)
			.unwrap_or_else(|| {
				self.layers.push((layer, Vec::new()));
				self.layers.len() - 1
			});
		if marks.is_empty() {
			for slot in self.layers.remove(at).1 {
				doc.remove(slot.node);
			}
			return;
		}
		let pool = &mut self.layers[at].1;
		pool.retain(|slot| doc.contains(slot.node));
		while pool.len() < marks.len() {
			let node = doc.create(Tag::Div);
			doc.append(root, node);
			pool.push(Slot { node, style: String::new(), label: String::new() });
		}
		for (i, slot) in pool.iter_mut().enumerate() {
			let mark = marks.get(i);
			let style = mark.map_or_else(|| String::from("display:none"), |m| mark_style(m, zoom));
			if slot.style != style {
				doc.set_style(slot.node, style.as_str());
				slot.style = style;
			}
			let label = mark.and_then(|m| m.label.as_deref()).unwrap_or("");
			if slot.label != label {
				doc.set_text(slot.node, label);
				label.clone_into(&mut slot.label);
			}
		}
	}

	/// Removes the overlay from the document (the devtools closed).
	pub fn clear(&mut self, doc: &mut Document) {
		if let Some(root) = self.root.take() {
			doc.remove(root);
		}
		*self = Self::default();
	}

	/// The root, created (or re-created after the app cleared `<body>`) as
	/// the body's last child.
	fn ensure_root(&mut self, doc: &mut Document) -> NodeId {
		if let Some(root) = self.root
			&& doc.is_attached(root)
		{
			return root;
		}
		*self = Self::default();
		let root = doc.create(Tag::Div);
		doc.set_attr(root, ATTR, "overlay");
		doc.set_attr(root, "aria-hidden", "true");
		doc.set_style(
			root,
			"position:fixed;left:0;top:0;width:0;height:0;overflow:visible;pointer-events:none;\
			 z-index:2147483647;margin:0;padding:0;border:0",
		);
		let body = doc.body();
		doc.append(body, root);
		self.root = Some(root);
		root
	}
}

/// What the highlight shows, in viewport CSS px.
struct Geometry {
	/// Margin box `[x, y, w, h]` (none for a bare rect).
	margin:  Option<[f32; 4]>,
	/// Margin widths `[top, right, bottom, left]`.
	margins: [f32; 4],
	/// Border box.
	border:  [f32; 4],
	/// Border widths.
	borders: [f32; 4],
	/// Padding widths.
	padding: [f32; 4],
	/// The fill when there is no box model.
	plain:   bool,
	/// The label's name.
	name:    String,
	/// The label's size.
	size:    String,
}

impl Geometry {
	/// The inline styles of margin, border, padding and label, plus the
	/// label text, in the overlay's CSS px (viewport px over `zoom`).
	fn styles(&self, viewport: Size, zoom: f32) -> [String; 5] {
		let z = |v: f32| v / zoom.max(0.01);
		let ring = |rect: [f32; 4], widths: [f32; 4], color: &str, fill: &str| {
			format!(
				"position:absolute;box-sizing:border-box;left:{}px;top:{}px;width:{}px;height:{}px;\
				 border-style:solid;border-color:{color};border-width:{}px {}px {}px \
				 {}px;background:{fill}",
				z(rect[0]),
				z(rect[1]),
				z(rect[2].max(0.0)),
				z(rect[3].max(0.0)),
				z(widths[0]),
				z(widths[1]),
				z(widths[2]),
				z(widths[3]),
			)
		};
		let hidden = String::from("display:none");
		let margin = self.margin.map_or_else(
			|| hidden.clone(),
			|rect| ring(rect, self.margins, color::MARGIN, "transparent"),
		);
		let border = if self.plain {
			hidden
		} else {
			ring(self.border, self.borders, color::BORDER, "transparent")
		};
		let b = self.borders;
		let inner = [
			self.border[0] + b[3],
			self.border[1] + b[0],
			self.border[2] - b[1] - b[3],
			self.border[3] - b[0] - b[2],
		];
		let padding = if self.plain {
			ring(self.border, [0.0; 4], "transparent", color::RECT)
		} else {
			ring(inner, self.padding, color::PADDING, color::CONTENT)
		};
		// Below the box when it fits in the viewport, else above it, else
		// inside its top.
		let outer = self.margin.unwrap_or(self.border);
		let (h, gap) = (22.0, 6.0);
		let y = if outer[1] + outer[3] + gap + h <= viewport.h {
			outer[1] + outer[3] + gap
		} else if outer[1] - gap - h >= 0.0 {
			outer[1] - gap - h
		} else {
			outer[1].max(0.0) + gap
		};
		let x = outer[0].clamp(0.0, (viewport.w - 120.0).max(0.0));
		let label = format!(
			"position:absolute;left:{}px;top:{}px;height:{}px;display:flex;align-items:center;gap:\
			 8px;padding:0 8px;border-radius:4px;background:#fff;color:#1d1d1f;box-shadow:0 0 0 1px \
			 rgba(0,0,0,.12),0 6px 16px -6px rgba(0,0,0,.4);font:500 11px/1 \
			 var(--mono,monospace);white-space:nowrap",
			z(x),
			z(y),
			z(h),
		);
		[margin, border, padding, label, format!("{}{}", self.name, self.size)]
	}
}

/// The box model of element `node`, or `None` when it shows nothing.
fn node_geometry(doc: &Document, node: NodeId) -> Option<Geometry> {
	if !doc.contains(node) || !doc.is_attached(node) || doc.node(node).is_text() {
		return None;
	}
	let r = doc.rect_now(node);
	let n = doc.node(node);
	let base = doc
		.parent(node)
		.map_or(doc.viewport.w, |p| doc.node(p).layout().width);
	let style = &n.style().computed;
	let margins =
		[Property::MarginTop, Property::MarginRight, Property::MarginBottom, Property::MarginLeft]
			.map(|p| style.px(p, base).max(0.0));
	let border = [r.x, r.y, r.w, r.h];
	let margin = [
		r.x - margins[3],
		r.y - margins[0],
		r.w + margins[1] + margins[3],
		r.h + margins[0] + margins[2],
	];
	Some(Geometry {
		margin: Some(margin),
		margins,
		border,
		borders: n.layout().border,
		padding: n.layout().padding,
		plain: false,
		name: node::describe(doc, node),
		size: format!("  {} × {}", round(r.w), round(r.h)),
	})
}

/// A bare highlighted rect.
fn rect_geometry(rect: [f32; 4], label: &str) -> Geometry {
	Geometry {
		margin:  None,
		margins: [0.0; 4],
		border:  rect,
		borders: [0.0; 4],
		padding: [0.0; 4],
		plain:   true,
		name:    label.to_owned(),
		size:    format!("  {} × {}", round(rect[2]), round(rect[3])),
	}
}

/// The highlight's elements under `root`.
fn make_boxes(doc: &mut Document, root: NodeId) -> Boxes {
	let mut div = || {
		let node = doc.create(Tag::Div);
		doc.append(root, node);
		node
	};
	let (margin, border, padding, label) = (div(), div(), div(), div());
	let name = doc.create(Tag::Span);
	doc.set_style(name, "color:#a626a4");
	doc.append(label, name);
	let size = doc.create(Tag::Span);
	doc.set_style(size, "color:#6e6e73");
	doc.append(label, size);
	Boxes { margin, border, padding, label, name, size }
}

/// The inline style of a layer mark.
fn mark_style(mark: &Mark, zoom: f32) -> String {
	let z = |v: f32| v / zoom.max(0.01);
	let [x, y, w, h] = mark.rect;
	let mut style = format!(
		"position:absolute;box-sizing:border-box;left:{}px;top:{}px;width:{}px;height:{}px;font:500 \
		 10px/14px var(--mono,monospace);color:#fff;padding:0 \
		 3px;white-space:nowrap;overflow:visible",
		z(x),
		z(y),
		z(w.max(0.0)),
		z(h.max(0.0)),
	);
	if let Some(fill) = &mark.fill {
		style.push_str(";background:");
		style.push_str(fill);
	}
	if let Some(outline) = &mark.outline {
		style.push_str(if mark.dashed {
			";border:1px dashed "
		} else {
			";border:1px solid "
		});
		style.push_str(outline);
	}
	if mark.round {
		style.push_str(";border-radius:50%");
	}
	style
}

/// `v` rounded to two decimals, without trailing zeros (`120`, `120.5`).
fn round(v: f32) -> String {
	let s = format!("{v:.2}");
	s.trim_end_matches('0').trim_end_matches('.').to_owned()
}
