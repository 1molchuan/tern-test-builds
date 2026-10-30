//! Box layout: block, flex, grid, inline, table and positioned boxes.
//!
//! Block (with margin collapsing), flex, grid and absolute
//! positioning through `stencil-layout` over the document arena, plus
//! inline formatting contexts (text runs and atomic inline boxes via
//! [`crate::text`]), tables, list markers, replaced content, leaves sized by
//! an app's [`Measure`] and `position: fixed`.
//!
//! Geometry conventions (read by paint and input):
//! - every box that is not inside an inline formatting context has `x`/`y`
//!   relative to its layout parent's border-box origin (pre-transform,
//!   pre-scroll), in CSS px; the layout parent is [`layout_parent`] (the DOM
//!   parent, except `position: fixed` boxes, which are relative to the root at
//!   viewport coordinates, and nodes inside inline formatting contexts);
//! - an inline element (`display: inline`) has no box of its own: its content
//!   is part of the nearest block ancestor's [`InlineLayout`] (the IFC root)
//!   and its fragments come from [`InlineLayout::span_rects`]; atomic inline
//!   boxes (inline-block/flex, `svg`, …) inside an IFC get `x`/`y` relative to
//!   the IFC holder's border box;
//! - [`NodeLayout::inline`] is the node's own IFC; [`NodeLayout::anonymous`]
//!   holds the IFCs of anonymous boxes the node owns (text directly in a
//!   flex/grid container, inline runs between block children). Both kinds have
//!   `origin` relative to the owner's border box and are read identically;
//! - `scroll_width`/`scroll_height` are the scrollable overflow extents
//!   (content plus padding) of the padding box.
//!
//! Relayout happens only when [`LayoutState::dirty`] is set; nodes flagged
//! [`crate::Dirty::LAYOUT`] (found through
//! [`crate::Dirty::LAYOUT_DESCENDANT`]) rebuild their converted style and
//! structure and clear the layout caches along their ancestor chain, so clean
//! subtrees are answered from cache. Output is written only below boxes
//! whose structure was rebuilt or inside which a layout was written this
//! pass; a clean subtree keeps its [`NodeLayout`]s, so an edit costs its
//! ancestor chain and its own subtree, whatever the document's size
//! ([`crate::FlushTimes`] counts the boxes). Nothing is flagged above a
//! `display: none` ancestor ([`Document::mark_layout`]).
//!
//! The chain stops at a relayout boundary that was not restyled itself: a
//! box whose ancestors never read its layout (`display: none`, or laid out
//! after the flow: `position: fixed`, or absolute against a containing
//! block further up), or an absolutely positioned child of a block, flex or
//! grid container whose border-box size comes from its style alone
//! (definite `width`/`height`, or both insets of an axis it stretches
//! across). After the root pass, the latter's last layout request is
//! repeated from its stored input;
//! when its size or its scrollable overflow as its parent sees it changes,
//! the chain above it is invalidated up to the next boundary (or the root)
//! and laid out in turn, so the result matches a full relayout. A restyled
//! box stays such a boundary when its restyle changed only what its parent
//! places it by (px start insets over `auto` end insets: it is moved in
//! place) or its padding and borders inside an unchanged `border-box`; a
//! move counts as changed unless the box stays inside its parent's padding
//! box. Flex and grid items cache their sizes without margin-collapsing
//! metadata, which those containers never read.

mod convert;
mod inline;
mod table;
#[cfg(test)]
#[allow(clippy::literal_string_with_formatting_args, reason = "test CSS contains braces")]
mod tests;
mod tree;

use std::{num::NonZeroU32, rc::Rc};

use slotmap::SlotMap;
pub use stencil_layout::AvailableSpace;

use self::inline::AnonBox;
pub use self::inline::Fragments;
use crate::{ComputedStyle, Document, NodeId, gfx::Size, text};

/// Content measure of a leaf box whose size the layout cannot know, such as
/// a painter-backed element whose height follows its width.
///
/// Apps register it with [`Document::register_measure`]. Given the node, the
/// border-box dimensions the layout already knows (`None` where it asks) and
/// the space available to its content box, it returns the content-box
/// `[width, height]` in CSS px. Called only on the leaf layout's cache misses.
pub type Measure =
	fn(&Document, NodeId, known: [Option<f32>; 2], avail: [AvailableSpace; 2]) -> [f32; 2];

/// A [`Measure`] registered with a document, set on nodes with
/// [`Document::set_measure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeasureId(NonZeroU32);

impl MeasureId {
	/// Its index in [`LayoutState::measures`].
	const fn index(self) -> usize {
		self.0.get() as usize - 1
	}
}

slotmap::new_key_type! {
	/// Handle to an anonymous inline-formatting box.
	struct AnonKey;
}

/// Per-node layout output.
#[derive(Clone, Debug, Default)]
pub struct NodeLayout {
	/// Border-box left relative to the layout parent's border-box origin, CSS
	/// px.
	pub x:             f32,
	/// Border-box top relative to the layout parent's border-box origin, CSS px.
	pub y:             f32,
	/// Border-box width.
	pub width:         f32,
	/// Border-box height.
	pub height:        f32,
	/// Border widths `[top, right, bottom, left]`.
	pub border:        [f32; 4],
	/// Padding `[top, right, bottom, left]`.
	pub padding:       [f32; 4],
	/// Scrollable overflow width (content plus padding) of the padding box.
	pub scroll_width:  f32,
	/// Scrollable overflow height of the padding box.
	pub scroll_height: f32,
	/// Whether the node generates a box this frame (`display: none` and inline
	/// elements do not).
	pub has_box:       bool,
	/// Inline content, when this node is an inline formatting context root.
	pub inline:        Option<InlineLayout>,
	/// Inline formatting contexts of anonymous boxes owned by this node, in
	/// document order (origins relative to this node's border box).
	pub anonymous:     Vec<InlineLayout>,
	/// Symbol drawn instead of text by a `disc`/`circle`/`square` outside
	/// `::marker` box.
	pub symbol:        Option<MarkerSymbol>,
	/// The node `x`/`y` are relative to.
	parent:            Option<NodeId>,
	/// Last layout pass that changed this node's or a descendant's geometry
	/// or laid-out availability. Kept even when skipped contents shed state.
	revision:          u64,
	/// Internal per-node layout state.
	data:              tree::Slot,
}

impl NodeLayout {
	/// Whether `content-visibility` skips the node's contents this layout
	/// (it is a placeholder box; nothing below it has a box).
	pub(crate) fn skipped(&self) -> bool {
		self.data.kind == tree::Kind::Skipped
	}

	/// Whether the box was laid out out of flow (`position: absolute` or
	/// `fixed`). Virtual items retain their natural in-flow measurements.
	pub(crate) fn out_of_flow(&self) -> bool {
		self.data.absolute || self.data.fixed
	}

	/// Resolved margins `[top, right, bottom, left]` as last laid out.
	pub(crate) fn margins(&self) -> [f32; 4] {
		let m = self.data.unrounded.margin;
		[m.top, m.right, m.bottom, m.left]
	}
}

/// Shape of a list marker symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolShape {
	/// Filled ellipse.
	Disc,
	/// 1px stroked ellipse.
	Circle,
	/// Filled rectangle.
	Square,
}

/// A list marker symbol painted in the marker's `color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerSymbol {
	/// What to draw.
	pub shape: SymbolShape,
	/// `[x, y, w, h]` relative to the marker's border box.
	pub rect:  [f32; 4],
}
/// Laid-out inline content of an IFC root.
#[derive(Clone, Debug)]
pub struct InlineLayout {
	/// Shaped, wrapped paragraph; positions relative to `origin`.
	pub paragraph: text::Paragraph,
	/// Span index → the node that produced it (a text node, an inline element,
	/// or an atomic inline box). Text runs are styled by their node's parent
	/// element; runs whose span is an element (the holder's strut or the
	/// ellipsis) use that element's style.
	pub spans:     Vec<NodeId>,
	/// Content origin of the formatting context inside the owner's border box.
	pub origin:    [f32; 2],
	/// Inline elements with their span ranges and box edges.
	elements:      Vec<inline::InlineElement>,
	/// The paragraph's stops united per span run and line.
	segments:      Vec<inline::Segment>,
	/// Where each line's `segments` begin, plus their end.
	lines:         Vec<u32>,
	/// Where each node's fragments are, sorted by node.
	placements:    Vec<inline::Placement>,
}

impl InlineLayout {
	/// Laid-out `paragraph` over `spans` (span index → node) and inline
	/// `elements`, at `origin`, with its fragments indexed by node.
	fn new(
		paragraph: text::Paragraph,
		spans: Vec<NodeId>,
		origin: [f32; 2],
		elements: Vec<inline::InlineElement>,
	) -> Self {
		let (segments, lines) = inline::segments(&paragraph);
		let placements = inline::placements(&segments, &lines, &spans, &elements);
		Self { paragraph, spans, origin, elements, segments, lines, placements }
	}

	/// Fragments `(x, y, w, h)` of a node's inline content relative to the
	/// owner's border box, one per line it touches, top to bottom: text nodes
	/// and atomic boxes give their content area; inline elements the union
	/// of their content expanded by their padding and border (for
	/// backgrounds, borders and hit testing). Visits only the lines the node
	/// is on.
	pub fn span_rects(&self, node: NodeId) -> Fragments<'_> {
		inline::span_rects(self, node)
	}

	/// Whether `node` contributes content to this formatting context,
	/// including inline elements with no edge spacer span of their own.
	pub fn contains(&self, node: NodeId) -> bool {
		self
			.placements
			.binary_search_by_key(&node, |placement| placement.node)
			.is_ok()
	}
}

/// Document-wide layout state.
#[derive(Default)]
pub struct LayoutState {
	/// Something needs relayout.
	pub dirty:   bool,
	/// Anonymous inline boxes (runs of inline content in block/flex/grid
	/// containers).
	anon:        SlotMap<AnonKey, AnonBox>,
	/// Relayout pass counter (stamps visited nodes).
	pass:        u64,
	/// Scratch list of dirty nodes, reused across passes.
	dirty_nodes: Vec<NodeId>,
	/// The [`text::FontSystem::cascade_generation`] the text was shaped at.
	cascade:     u64,
	/// Registered leaf measures ([`Document::register_measure`]).
	measures:    Vec<Measure>,
	/// The `calc()` expressions behind converted styles' handles.
	calcs:       convert::Calcs,
}

impl LayoutState {
	/// Counts layout passes: two reads with the same count saw no layout in
	/// between.
	pub(crate) const fn pass(&self) -> u64 {
		self.pass
	}

	/// Frees the anonymous boxes and `calc()` handles of a node being freed,
	/// laid out as `layout`.
	pub(crate) fn freed(&mut self, layout: &NodeLayout) {
		for &k in &layout.data.anons {
			self.anon.remove(k);
		}
		self.calcs.release(&layout.data.calcs);
	}
}

/// Shapes all text again once fonts registered since changed which faces
/// its characters take ([`text::FontSystem::cascade_generation`]), so the
/// boxes drawn for characters no face had become glyphs. Custom painters
/// repaint too: they may shape text of their own.
pub(crate) fn sync_fonts(doc: &mut Document) {
	let cascade = doc.fonts.cascade_generation();
	if doc.layout.cascade == cascade {
		return;
	}
	doc.layout.cascade = cascade;
	let holders: Vec<NodeId> = doc
		.layout
		.anon
		.values_mut()
		.map(|anon| {
			anon.invalidate();
			anon.holder
		})
		.collect();
	for holder in holders {
		if doc.contains(holder) {
			doc.relayout(holder);
		}
	}
	let painted: Vec<NodeId> = doc
		.nodes
		.iter()
		.filter(|(_, n)| n.painter.is_some())
		.map(|(id, _)| id)
		.collect();
	for id in painted {
		doc.mark_repaint(id);
	}
	doc.bump();
}

/// Recomputes geometry when anything is dirty; marks paint dirty for
/// moved/resized boxes.
pub(crate) fn layout(doc: &mut Document) {
	doc.layout.dirty = false;
	tree::run(doc);
}

/// The node whose border box `node`'s `x`/`y` are relative to.
pub fn layout_parent(doc: &Document, node: NodeId) -> Option<NodeId> {
	doc.nodes[node].layout.parent.or_else(|| doc.parent(node))
}

/// The inline formatting context containing text node, inline element or
/// atomic inline box `node`: its owner and the layout.
pub fn inline_layout(doc: &Document, node: NodeId) -> Option<(NodeId, &InlineLayout)> {
	let owner = doc.nodes.get(node)?.layout.parent?;
	let l = &doc.nodes.get(owner)?.layout;
	l.inline
		.iter()
		.chain(&l.anonymous)
		.find(|ifc| ifc.contains(node))
		.map(|ifc| (owner, ifc))
}

/// The computed style of `node`, held apart from the document while layout
/// mutates it.
fn computed(doc: &Document, node: NodeId) -> Rc<ComputedStyle> {
	Rc::clone(&doc.nodes[node].style.computed)
}

impl Document {
	/// Revision of the last published layout change in `node`'s DOM subtree.
	///
	/// Changes when geometry or laid-out availability changes, including
	/// descendants becoming available under `content-visibility`. Unrelated
	/// layout passes and painting leave it unchanged. Read after flushing
	/// layout; a revision of zero means no layout has been published yet.
	pub fn layout_revision(&self, node: NodeId) -> u64 {
		self.nodes[node].layout.revision
	}

	/// Registers a leaf measure for [`Self::set_measure`]; apps register
	/// each once per document.
	pub fn register_measure(&mut self, measure: Measure) -> MeasureId {
		self.layout.measures.push(measure);
		let id = u32::try_from(self.layout.measures.len())
			.ok()
			.and_then(NonZeroU32::new)
			.expect("fewer than 2^32 measures");
		MeasureId(id)
	}

	/// Sizes `node` by a registered [`Measure`] whenever it lays out as a leaf
	/// (no children in its layout, or replaced content), as replaced content
	/// is sized by its natural size; `None` drops it. Layout caches the result
	/// like any leaf size: call [`Self::mark_layout`] on `node` when what the
	/// measure reads changes.
	pub fn set_measure(&mut self, node: NodeId, measure: Option<MeasureId>) {
		if self.nodes[node].measure != measure {
			self.nodes[node].measure = measure;
			self.mark_layout(node);
		}
	}

	/// Whether layout-dependent callbacks can read real content geometry,
	/// rather than a skipped placeholder or an element outside the render tree.
	pub fn layout_ready(&self, node: NodeId) -> bool {
		let node = &self.nodes[node];
		node.layout.has_box && !crate::visibility::skips(node)
	}

	/// Records a published geometry change along the DOM ancestor chain.
	/// Each ancestor is visited at most once per layout pass.
	fn changed_layout(&mut self, node: NodeId) {
		let revision = self.layout.pass;
		let mut at = Some(node);
		while let Some(n) = at {
			let node = &mut self.nodes[n];
			if node.layout.revision == revision {
				break;
			}
			node.layout.revision = revision;
			at = node.parent;
		}
	}

	/// Border-box size (`offsetWidth`/`offsetHeight`) from the last layout.
	pub fn box_size(&self, node: NodeId) -> Size {
		let l = &self.nodes[node].layout;
		Size::new(l.width, l.height)
	}

	/// Padding-box size (`clientWidth`/`clientHeight`; overlay scrollbars take
	/// no space) from the last layout.
	pub fn client_size(&self, node: NodeId) -> Size {
		let l = &self.nodes[node].layout;
		Size::new(
			(l.width - l.border[1] - l.border[3]).max(0.0),
			(l.height - l.border[0] - l.border[2]).max(0.0),
		)
	}

	/// Scrollable size (`scrollWidth`/`scrollHeight`): at least the client
	/// size.
	pub fn scroll_size(&self, node: NodeId) -> Size {
		let Size { w, h } = self.client_size(node);
		let l = &self.nodes[node].layout;
		Size::new(l.scroll_width.max(w), l.scroll_height.max(h))
	}

	/// Border-box offset through layout and scrolling, ignoring transforms.
	/// Subtracts each layout parent's scroll, including `ancestor`'s, but
	/// not `node`'s own scroll. For ancestor-content coordinates, add the
	/// ancestor's scroll back. Like [`Self::offset_in`], walks to the root
	/// when `ancestor` is not on the layout-parent chain.
	pub fn scrolled_offset_in(&self, node: NodeId, ancestor: NodeId) -> [f32; 2] {
		let mut at = node;
		let mut offset = [0.0, 0.0];
		while at != ancestor {
			let l = &self.nodes[at].layout;
			offset[0] += l.x;
			offset[1] += l.y;
			match layout_parent(self, at) {
				Some(parent) => {
					let scroll = self.nodes[parent].scroll;
					offset[0] -= scroll[0];
					offset[1] -= scroll[1];
					at = parent;
				},
				None => break,
			}
		}
		offset
	}

	/// Offset of `node`'s border box from `ancestor`'s border box, summing
	/// layout offsets (pre-transform, pre-scroll; like chained `offsetTop`).
	/// Sums up to the root when `ancestor` is not on the layout-parent chain.
	pub fn offset_in(&self, node: NodeId, ancestor: NodeId) -> [f32; 2] {
		let mut at = node;
		let mut offset = [0.0, 0.0];
		while at != ancestor {
			let l = &self.nodes[at].layout;
			offset[0] += l.x;
			offset[1] += l.y;
			match layout_parent(self, at) {
				Some(parent) => at = parent,
				None => break,
			}
		}
		offset
	}
}
