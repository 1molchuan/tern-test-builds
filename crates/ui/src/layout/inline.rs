//! Inline formatting contexts: anonymous boxes holding runs of inline-level
//! content, item building (text runs, inline-element edge spacers, atomic
//! boxes), measurement as Taffy leaves, atomic placement and fragment rects.

use std::{ops::Range, rc::Rc};

use taffy::{
	AvailableSpace, Baselines, Cache, CollapsibleMarginSet, Layout, LayoutInput, LayoutOutput,
	LayoutPartialTree, Point, Rect, RunMode, Size, Style,
};

use super::{
	AnonKey, InlineLayout, computed,
	convert::{self, BORDER, MARGIN, PADDING, edges},
	tree::{Kind, Ref, Tree, decode, request, tid},
};
use crate::{
	ComputedStyle, Document, NodeId, NodeKind, Tag,
	css::{Keyword as K, Property as P},
	style, text,
};

/// Most paragraph layouts cached per anonymous box (one per width constraint).
const MAX_RESULTS: usize = 4;

/// An inline element's span range and box edges inside an IFC.
#[derive(Clone, Debug)]
pub(super) struct InlineElement {
	/// The element.
	pub node:         NodeId,
	/// Spans produced by the element and its descendants.
	pub spans:        Range<u32>,
	/// Whether a start edge spacer was emitted.
	pub start_spacer: bool,
	/// Whether an end edge spacer was emitted.
	pub end_spacer:   bool,
	/// Left and right margins.
	pub margin:       [f32; 2],
	/// Border + padding above the content area.
	pub top:          f32,
	/// Border + padding below the content area.
	pub bottom:       f32,
}

/// An atomic inline box inside an IFC.
#[derive(Clone, Copy, Debug)]
struct Atomic {
	/// Index of its `InlineItem::Box`.
	item:   usize,
	/// The box.
	node:   NodeId,
	/// Border-box size.
	size:   [f32; 2],
	/// Margins `[top, right, bottom, left]`.
	margin: [f32; 4],
}

/// An anonymous box: a run of inline-level children of `holder` laid out as
/// one inline formatting context.
#[derive(Debug, Default)]
pub(super) struct AnonBox {
	/// The containing element.
	pub holder:    NodeId,
	/// Top-level DOM nodes of the run.
	pub children:  Vec<NodeId>,
	/// Whether this is an anonymous flex/grid item (else an anonymous block).
	pub flex_item: bool,
	/// Taffy style (initial values, `display: block`).
	pub style:     Style,
	/// Taffy cache.
	pub cache:     Cache,
	/// Unrounded layout (location relative to the holder's border box).
	pub layout:    Layout,
	/// Inline items (rebuilt when `built` is false).
	items:         Vec<text::InlineItem>,
	/// Span id → node.
	pub spans:     Vec<NodeId>,
	/// Inline elements.
	pub elements:  Vec<InlineElement>,
	/// Atomic inline boxes.
	atomics:       Vec<Atomic>,
	/// Whether `items` are current.
	built:         bool,
	/// Paragraph settings from the holder.
	para:          text::ParagraphStyle,
	/// The holder's computed style `items` and `para` were built from.
	holder_style:  Option<Rc<ComputedStyle>>,
	/// `items` shaped: a width no paragraph in `results` has lays out from
	/// it without shaping again (a pane resized re-wraps its text).
	shaped:        Option<text::Shaped>,
	/// Paragraphs per width constraint (`f32::to_bits`, `None` = unbounded).
	results:       Vec<(Option<u32>, text::Paragraph)>,
	/// The paragraph of the last full layout.
	pub paragraph: text::Paragraph,
	/// Whether `paragraph` changed since output was last written.
	pub fresh:     bool,
}

impl AnonBox {
	/// A new anonymous box over `children` of `holder`.
	pub(super) fn new(holder: NodeId, children: Vec<NodeId>, flex_item: bool) -> Self {
		Self { holder, children, flex_item, style: convert::anonymous_style(), ..Self::default() }
	}

	/// Whether the items were built from `holder`, the holder's computed
	/// style: else they style its text after an older one.
	pub(super) fn built_from(&self, holder: &Rc<ComputedStyle>) -> bool {
		self
			.holder_style
			.as_ref()
			.is_some_and(|s| Rc::ptr_eq(s, holder))
	}

	/// Drops built items and cached layouts.
	pub(super) fn invalidate(&mut self) {
		self.built = false;
		self.shaped = None;
		self.results.clear();
		let _ = self.cache.clear();
	}

	/// Rebuilds the inline items from the DOM.
	fn build(&mut self, doc: &Document) {
		self.items.clear();
		self.spans.clear();
		self.elements.clear();
		self.atomics.clear();
		self.shaped = None;
		self.results.clear();
		let holder = &doc.nodes[self.holder].style.computed;
		self.holder_style = Some(Rc::clone(holder));
		// A zero-length run in the holder's style gives the root inline box's
		// strut.
		self.items.push(text::InlineItem::Text {
			text:  String::new(),
			style: style::text_style(holder),
			span:  0,
		});
		self.spans.push(self.holder);
		let mut para = style::paragraph_style(holder);
		para.ellipsis = para.ellipsis
			&& !self.flex_item
			&& clips(holder)
			&& matches!(para.white_space, text::WhiteSpace::NoWrap | text::WhiteSpace::Pre);
		// `line-clamp` applies to block containers, whose lines these are.
		para.line_clamp = para.line_clamp.filter(|_| !self.flex_item);
		self.para = para;
		let children = std::mem::take(&mut self.children);
		for &c in &children {
			self.walk(doc, c);
		}
		self.children = children;
		self.built = true;
	}

	/// Appends the items of inline-level node `c`.
	fn walk(&mut self, doc: &Document, c: NodeId) {
		let node = &doc.nodes[c];
		let data = &node.layout.data;
		let span = self.spans.len() as u32;
		match data.kind {
			Kind::Text => {
				if let NodeKind::Text(t) = &node.kind {
					let parent = node.parent.unwrap_or(self.holder);
					self.items.push(text::InlineItem::Text {
						text: t.clone(),
						style: style::text_style(&doc.nodes[parent].style.computed),
						span,
					});
					self.spans.push(c);
				}
			},
			Kind::Contents => {
				for &child in &node.children {
					self.walk(doc, child);
				}
			},
			Kind::Inline => {
				let cs = &node.style.computed;
				let m = edges(cs, MARGIN, 0.0);
				let b = edges(cs, BORDER, 0.0);
				let p = edges(cs, PADDING, 0.0);
				let first = self.spans.len() as u32;
				let start = m[3] + b[3] + p[3];
				let start_spacer = start != 0.0;
				if start_spacer {
					self.push_spacer(start, true, c);
				}
				for &child in &node.children {
					self.walk(doc, child);
				}
				let end = m[1] + b[1] + p[1];
				let end_spacer = end != 0.0;
				if end_spacer {
					self.push_spacer(end, false, c);
				}
				self.elements.push(InlineElement {
					node: c,
					spans: first..self.spans.len() as u32,
					start_spacer,
					end_spacer,
					margin: [m[3], m[1]],
					top: b[0] + p[0],
					bottom: b[2] + p[2],
				});
			},
			Kind::Hidden | Kind::Marker => {},
			_ if data.absolute => {},
			_ => {
				self.atomics.push(Atomic {
					item:   self.items.len(),
					node:   c,
					size:   [0.0; 2],
					margin: [0.0; 4],
				});
				let align = match node.style.computed.keyword(P::VerticalAlign) {
					Some(K::Top) => text::BoxAlign::Top,
					Some(K::Bottom) => text::BoxAlign::Bottom,
					_ => text::BoxAlign::Baseline,
				};
				self.items.push(text::InlineItem::Box {
					width: 0.0,
					height: 0.0,
					baseline: 0.0,
					align,
					span,
				});
				self.spans.push(c);
			},
		}
	}

	/// Index into `results` of the paragraph laid out at width `limit`,
	/// laying it out on a cache miss.
	fn paragraph_at(&mut self, fonts: &mut text::FontSystem, limit: Option<f32>) -> usize {
		let key = limit.map(f32::to_bits);
		if let Some(i) = self.results.iter().position(|(k, _)| *k == key) {
			return i;
		}
		let shaped = self
			.shaped
			.get_or_insert_with(|| text::shape(fonts, &self.items, &self.para));
		let paragraph = text::layout_shaped(fonts, shaped, &self.items, limit, &self.para);
		if self.results.len() >= MAX_RESULTS {
			self.results.remove(0);
		}
		self.results.push((key, paragraph));
		self.results.len() - 1
	}

	/// Appends the start or end edge spacer of inline element `node`; the text
	/// layout glues it to the adjacent content for line breaking.
	fn push_spacer(&mut self, width: f32, start: bool, node: NodeId) {
		let span = self.spans.len() as u32;
		self
			.items
			.push(text::InlineItem::Edge { width, start, span });
		self.spans.push(node);
	}
}

/// Whether `overflow-x` clips (so `text-overflow` applies).
fn clips(cs: &ComputedStyle) -> bool {
	matches!(cs.keyword(P::OverflowX), Some(K::Hidden | K::Clip | K::Scroll | K::Auto))
}

impl Tree<'_> {
	/// Sizes atomic inline box `node` for line width `limit`: margin-box
	/// `[width, height]`, baseline from the margin-box top (shifted by a
	/// `vertical-align` length; the margin-box bottom for line-relative `top`/
	/// `bottom`, which the text layout places by edges), border-box size and
	/// margins.
	fn atomic_box(
		&mut self,
		node: NodeId,
		limit: Option<f32>,
	) -> ([f32; 2], f32, [f32; 2], [f32; 4]) {
		let cs = computed(self.doc, node);
		let m = edges(&cs, MARGIN, limit.unwrap_or(0.0));
		let parent = Size { width: limit, height: None };
		let max = self
			.size_of(node, None, AvailableSpace::MaxContent, parent)
			.size
			.width;
		let width = match limit {
			Some(limit) => {
				let min = self
					.size_of(node, None, AvailableSpace::MinContent, parent)
					.size
					.width;
				max.min(min.max((limit - m[1] - m[3]).max(0.0)))
			},
			None => max,
		};
		let out = self.size_of(node, Some(width), AvailableSpace::Definite(width), parent);
		let height = out.size.height;
		let align = cs.keyword(P::VerticalAlign);
		let inner_baseline = if align == Some(K::Middle) {
			let parent = self.doc.nodes[node].parent.unwrap_or(node);
			let metrics = self
				.doc
				.fonts
				.metrics(&style::text_style(&self.doc.nodes[parent].style.computed));
			height * 0.5 + metrics.x_height * 0.5
		} else if matches!(align, Some(K::Top | K::Bottom)) {
			// Line-relative: the text layout places the box by its edges.
			height + m[2]
		} else {
			// Size-only passes carry no baselines (taffy's flexbox returns early),
			// so lay the box out at its final size; placement reuses this from
			// the cache.
			let full = self.compute_child_layout(
				tid(node),
				request(
					RunMode::PerformLayout,
					Size { width: Some(width), height: Some(height) },
					parent,
					Size {
						width:  AvailableSpace::Definite(width),
						height: AvailableSpace::Definite(height),
					},
				),
			);
			self
				.atomic_baseline(node, &cs, full.baselines.first, height, limit.unwrap_or(0.0))
				.unwrap_or(height + m[2])
		};
		// `vertical-align: <length>` raises the box that far above the parent
		// baseline (CSS 2.1 §10.8.1), so the parent baseline meets the box that
		// far below its own; percentages refer to the box's line-height.
		let raise = cs
			.length(P::VerticalAlign)
			.map_or(0.0, |l| l.resolve(&cs.length_context(self.line_height(node))));
		(
			[width + m[1] + m[3], height + m[0] + m[2]],
			m[0] + inner_baseline + raise,
			[width, height],
			m,
		)
	}
}

impl Tree<'_> {
	/// Baseline of laid-out atomic inline box `node` from its border-box top
	/// (`None` = bottom margin edge): inline-flex/grid use their first baseline
	/// (Flexbox §8.5, Grid §9.3); inline-block the baseline of its last line box
	/// unless `overflow` is not `visible` (CSS 2.1 §10.8.1); inputs their text
	/// baseline, textareas (scroll containers) none.
	fn atomic_baseline(
		&self,
		node: NodeId,
		cs: &ComputedStyle,
		first: Option<f32>,
		height: f32,
		basis: f32,
	) -> Option<f32> {
		let data = &self.doc.nodes[node].layout.data;
		match data.kind {
			Kind::Flex | Kind::Grid | Kind::Table => first,
			Kind::Block => {
				let visible = cs.is(P::OverflowX, K::Visible) && cs.is(P::OverflowY, K::Visible);
				if visible {
					self.last_baseline(node)
				} else {
					None
				}
			},
			Kind::Input if self.doc.nodes[node].tag() == Some(Tag::Textarea) => None,
			Kind::Input => {
				let field = data.input.as_ref()?;
				let b = edges(cs, BORDER, basis);
				let p = edges(cs, PADDING, basis);
				let content = height - b[0] - b[2] - p[0] - p[2];
				let top = b[0] + p[0] + ((content - field.line) * 0.5).max(0.0);
				field.paragraph.lines.first().map(|l| top + l.baseline)
			},
			_ => None,
		}
	}

	/// Baseline of the last in-flow line box inside block container `n`, from
	/// its border-box top.
	fn last_baseline(&self, n: NodeId) -> Option<f32> {
		for &c in self.doc.nodes[n].layout.data.children.iter().rev() {
			match decode(c) {
				Ref::Anon(k) => {
					let a = &self.doc.layout.anon[k];
					if let Some(line) = a.paragraph.lines.last() {
						return Some(a.layout.location.y + line.baseline);
					}
				},
				Ref::Node(c) => {
					let d = &self.doc.nodes[c].layout.data;
					if d.absolute || d.kind == Kind::Hidden {
						continue;
					}
					let own = match d.kind {
						Kind::Block | Kind::Flex | Kind::Grid => self.last_baseline(c),
						_ => None,
					};
					if let Some(b) = own {
						return Some(d.unrounded.location.y + b);
					}
				},
			}
		}
		None
	}
}

/// Measures (and on full layout, places) anonymous box `k` (out of line:
/// see `Tree::leaf`).
#[inline(never)]
pub(super) fn measure(tree: &mut Tree<'_>, k: AnonKey, inputs: LayoutInput) -> LayoutOutput {
	let mut a = std::mem::take(&mut tree.doc.layout.anon[k]);
	if !a.built {
		a.build(tree.doc);
	}
	let known = inputs.known_dimensions;
	let limit = known.width.or(match inputs.available_space.width {
		AvailableSpace::Definite(w) => Some(w),
		AvailableSpace::MinContent => Some(0.0),
		AvailableSpace::MaxContent => None,
	});
	let mut changed = false;
	for i in 0..a.atomics.len() {
		let atomic = a.atomics[i];
		let (outer, baseline, size, margin) = tree.atomic_box(atomic.node, limit);
		if let text::InlineItem::Box { width, height, baseline: b, .. } = &mut a.items[atomic.item]
			&& (*width != outer[0] || *height != outer[1] || *b != baseline)
		{
			*width = outer[0];
			*height = outer[1];
			*b = baseline;
			changed = true;
		}
		a.atomics[i].size = size;
		a.atomics[i].margin = margin;
	}
	if changed {
		// The boxes' sizes are part of the shaped content (updated in place,
		// the text stays shaped) and of every paragraph laid out from it.
		if let Some(shaped) = &mut a.shaped {
			shaped.resize_boxes(&a.items);
		}
		a.results.clear();
	}
	let mut index = a.paragraph_at(&mut tree.doc.fonts, limit);
	let p = &a.results[index].1;
	let width = known
		.width
		.unwrap_or_else(|| match inputs.available_space.width {
			AvailableSpace::Definite(w) => p.max_content.min(p.min_content.max(w)),
			AvailableSpace::MinContent => p.min_content,
			AvailableSpace::MaxContent => p.max_content,
		});
	// A shrink-to-fit box (e.g. an anonymous grid item under `justify-items:
	// center`) lays its lines out in its own width, so `text-align` offsets
	// are relative to the box rather than to the available space.
	if known.width.is_none()
		&& matches!(inputs.available_space.width, AvailableSpace::Definite(w) if w != width)
	{
		index = a.paragraph_at(&mut tree.doc.fonts, Some(width));
	}
	let p = &a.results[index].1;
	let height = known.height.unwrap_or(p.height);
	let output = LayoutOutput {
		size: Size { width, height },
		scrollable_overflow_rect: Rect {
			left:   0.0,
			right:  p.width,
			top:    0.0,
			bottom: p.height,
		},
		baselines: Baselines {
			first: p.lines.first().map(|l| l.baseline),
			last:  p.lines.last().map(|l| l.baseline),
		},
		top_margin: CollapsibleMarginSet::ZERO,
		bottom_margin: CollapsibleMarginSet::ZERO,
		margins_can_collapse_through: p.lines.is_empty() && height == 0.0,
	};
	if inputs.run_mode == RunMode::PerformLayout {
		if a.paragraph != *p {
			a.paragraph = p.clone();
			a.fresh = true;
		}
		for atomic in &a.atomics {
			tree.doc.nodes[atomic.node].layout.data.placed = false;
		}
		for line in &a.paragraph.lines {
			for placed in &line.boxes {
				let node = a.spans[placed.span as usize];
				let Some(atomic) = a.atomics.iter().find(|at| at.node == node) else {
					continue;
				};
				let [w, h] = atomic.size;
				let m = atomic.margin;
				let out = tree.compute_child_layout(
					tid(node),
					request(
						RunMode::PerformLayout,
						Size { width: Some(w), height: Some(h) },
						Size { width: limit, height: None },
						Size { width: AvailableSpace::Definite(w), height: AvailableSpace::Definite(h) },
					),
				);
				let cs = computed(tree.doc, node);
				let b = edges(&cs, BORDER, limit.unwrap_or(0.0));
				let pd = edges(&cs, PADDING, limit.unwrap_or(0.0));
				let data = &mut tree.doc.nodes[node].layout.data;
				data.placed = true;
				data.unrounded = Layout {
					order:                    0,
					location:                 Point { x: placed.x + m[3], y: placed.y + m[0] },
					size:                     Size { width: w, height: h },
					scrollable_overflow_rect: out.scrollable_overflow_rect,
					scrollbar_size:           Size::ZERO,
					border:                   Rect {
						top:    b[0],
						right:  b[1],
						bottom: b[2],
						left:   b[3],
					},
					padding:                  Rect {
						top:    pd[0],
						right:  pd[1],
						bottom: pd[2],
						left:   pd[3],
					},
					margin:                   Rect {
						top:    m[0],
						right:  m[1],
						bottom: m[2],
						left:   m[3],
					},
				};
				tree.wrote(tid(node));
			}
		}
	}
	tree.doc.layout.anon[k] = a;
	output
}

/// [`Placement::element`] of a node that is no inline element.
const NO_ELEMENT: u32 = u32::MAX;

/// [`Placement::lines`] before any line is found (empty, and the identity
/// of uniting ranges).
const NO_LINES: Range<u32> = Range { start: u32::MAX, end: 0 };

/// Where the fragments of one node of an inline formatting context are: an
/// inline element, or a node producing spans of its own (a text node, an
/// atomic box, the holder's strut).
#[derive(Clone, Debug)]
pub(super) struct Placement {
	/// The node.
	pub(super) node: NodeId,
	/// Spans it covers (an element's descendants' too).
	spans:           Range<u32>,
	/// Lines holding stops of those spans (empty when none does).
	lines:           Range<u32>,
	/// Index of its [`InlineElement`], or [`NO_ELEMENT`].
	element:         u32,
}

/// The union of a run of consecutive caret stops of one span on one line:
/// what [`span_rects`] unites per node and line, without visiting every
/// stop again.
#[derive(Clone, Copy, Debug)]
pub(super) struct Segment {
	/// The span.
	span: u32,
	/// `[x0, y0, x1, y1]` relative to the content origin.
	rect: [f32; 4],
}

/// The [`Segment`]s of `paragraph`, in line and visual order, and where each
/// line's begin (one entry per line plus the end): one pass over the stops.
pub(super) fn segments(paragraph: &text::Paragraph) -> (Vec<Segment>, Vec<u32>) {
	let mut out: Vec<Segment> = Vec::new();
	let mut lines = Vec::with_capacity(paragraph.lines.len() + 1);
	for line in 0..paragraph.lines.len() {
		let start = out.len();
		lines.push(index(start));
		for (span, (x, y, w, h)) in paragraph.stop_boxes(line) {
			let rect = [x, y, x + w, y + h];
			match out[start..].last_mut() {
				Some(last) if last.span == span => last.rect = unite_rects(last.rect, rect),
				_ => out.push(Segment { span, rect }),
			}
		}
	}
	lines.push(index(out.len()));
	(out, lines)
}

/// A segment index as stored.
fn index(i: usize) -> u32 {
	u32::try_from(i).expect("segment count fits u32")
}

/// The union of two `[x0, y0, x1, y1]` rectangles.
const fn unite_rects(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
	[a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Indexes the fragments of the nodes of an IFC over `spans` and inline
/// `elements`, by node, from its `segments` (per line from `lines`), so
/// [`span_rects`] visits only the lines a node is on.
pub(super) fn placements(
	segments: &[Segment],
	lines: &[u32],
	spans: &[NodeId],
	elements: &[InlineElement],
) -> Vec<Placement> {
	let mut span_lines = vec![NO_LINES; spans.len()];
	for (line, range) in lines.windows(2).enumerate() {
		let line = index(line);
		for s in &segments[range[0] as usize..range[1] as usize] {
			if let Some(r) = span_lines.get_mut(s.span as usize) {
				r.start = r.start.min(line);
				r.end = r.end.max(line + 1);
			}
		}
	}
	let unite = |a: &Range<u32>, b: &Range<u32>| a.start.min(b.start)..a.end.max(b.end);
	let mut out = Vec::with_capacity(elements.len() + spans.len());
	for (i, e) in elements.iter().enumerate() {
		let lines = span_lines
			.get(e.spans.start as usize..e.spans.end as usize)
			.unwrap_or_default()
			.iter()
			.fold(NO_LINES, |a, b| unite(&a, b));
		out.push(Placement { node: e.node, spans: e.spans.clone(), lines, element: i as u32 });
	}
	for (i, &node) in spans.iter().enumerate() {
		let i = i as u32;
		out.push(Placement {
			node,
			spans: i..i + 1,
			lines: span_lines[i as usize].clone(),
			element: NO_ELEMENT,
		});
	}
	// An element's entry goes before the spans of its own edges, and wins.
	out.sort_by_key(|p| (p.node, p.element == NO_ELEMENT));
	out.dedup_by(|p, kept| {
		if p.node != kept.node {
			return false;
		}
		if kept.element == NO_ELEMENT {
			kept.spans = unite(&kept.spans, &p.spans);
			kept.lines = unite(&kept.lines, &p.lines);
		}
		true
	});
	out
}

/// Implements [`InlineLayout::span_rects`].
pub(super) fn span_rects(ifc: &InlineLayout, node: NodeId) -> Fragments<'_> {
	let place = ifc
		.placements
		.binary_search_by_key(&node, |p| p.node)
		.ok()
		.map(|i| &ifc.placements[i]);
	Fragments { ifc, line: place.map_or(0, |p| p.lines.start), place }
}

/// The per-line fragments of one node of an inline formatting context
/// ([`InlineLayout::span_rects`]).
#[derive(Clone, Debug)]
pub struct Fragments<'a> {
	ifc:   &'a InlineLayout,
	place: Option<&'a Placement>,
	/// The next line to look at.
	line:  u32,
}

impl Iterator for Fragments<'_> {
	type Item = (f32, f32, f32, f32);

	fn next(&mut self) -> Option<Self::Item> {
		let place = self.place?;
		let ifc = self.ifc;
		let element = ifc.elements.get(place.element as usize);
		while self.line < place.lines.end {
			let line = self.line;
			self.line += 1;
			let mut bounds: Option<[f32; 4]> = None;
			let range = ifc.lines[line as usize] as usize..ifc.lines[line as usize + 1] as usize;
			for s in &ifc.segments[range] {
				// A node that is no element covers the spans it produced; an
				// element every span in its range.
				if !place.spans.contains(&s.span)
					|| (element.is_none() && ifc.spans.get(s.span as usize) != Some(&place.node))
				{
					continue;
				}
				bounds = Some(bounds.map_or(s.rect, |b| unite_rects(b, s.rect)));
			}
			let Some([mut x0, y0, mut x1, y1]) = bounds else {
				continue;
			};
			let [ox, oy] = ifc.origin;
			let Some(e) = element else {
				return Some((ox + x0, oy + y0, x1 - x0, y1 - y0));
			};
			// The first and last lines hold the edges (`lines` spans exactly
			// the lines with stops).
			if line == place.lines.start && e.start_spacer {
				x0 += e.margin[0];
			}
			if line + 1 == place.lines.end && e.end_spacer {
				x1 -= e.margin[1];
			}
			return Some((ox + x0, oy + y0 - e.top, (x1 - x0).max(0.0), y1 - y0 + e.top + e.bottom));
		}
		None
	}
}
