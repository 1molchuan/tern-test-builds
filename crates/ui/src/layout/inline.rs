//! Inline formatting contexts: anonymous boxes holding runs of inline-level
//! content, item building (text runs, inline-element edge spacers, atomic
//! boxes), measurement as Taffy leaves, atomic placement and fragment rects.

use std::ops::Range;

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

	/// Drops built items and cached layouts.
	pub(super) fn invalidate(&mut self) {
		self.built = false;
		self.results.clear();
		let _ = self.cache.clear();
	}

	/// Rebuilds the inline items from the DOM.
	fn build(&mut self, doc: &Document) {
		self.items.clear();
		self.spans.clear();
		self.elements.clear();
		self.atomics.clear();
		self.results.clear();
		let holder = &doc.nodes[self.holder].style.computed;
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
		let paragraph = text::layout(fonts, &self.items, limit, &self.para);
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

/// Measures (and on full layout, places) anonymous box `k`.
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

/// Index of the line containing paragraph y `y`.
fn line_at(p: &text::Paragraph, y: f32) -> usize {
	p.lines
		.iter()
		.position(|l| y < l.y + l.height)
		.unwrap_or_else(|| p.lines.len().saturating_sub(1))
}

/// Implements [`InlineLayout::span_rects`].
pub(super) fn span_rects(ifc: &InlineLayout, node: NodeId) -> Vec<(f32, f32, f32, f32)> {
	let [ox, oy] = ifc.origin;
	let p = &ifc.paragraph;
	if p.lines.is_empty() {
		return Vec::new();
	}
	let Some(element) = ifc.elements.iter().find(|e| e.node == node) else {
		let mut rects = Vec::new();
		for (index, &span) in ifc.spans.iter().enumerate() {
			if span == node {
				rects.extend(
					p.span_rects(index as u32)
						.into_iter()
						.map(|(x, y, w, h)| (x + ox, y + oy, w, h)),
				);
			}
		}
		return rects;
	};
	let mut lines: Vec<Option<[f32; 4]>> = vec![None; p.lines.len()];
	for span in element.spans.clone() {
		for (x, y, w, h) in p.span_rects(span) {
			let slot = &mut lines[line_at(p, y + h * 0.5)];
			*slot = Some(slot.map_or([x, y, x + w, y + h], |[x0, y0, x1, y1]| {
				[x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)]
			}));
		}
	}
	let first = lines.iter().position(Option::is_some);
	let last = lines.iter().rposition(Option::is_some);
	lines
		.iter()
		.enumerate()
		.filter_map(|(i, r)| {
			let [mut x0, y0, mut x1, y1] = (*r)?;
			if Some(i) == first && element.start_spacer {
				x0 += element.margin[0];
			}
			if Some(i) == last && element.end_spacer {
				x1 -= element.margin[1];
			}
			Some((
				ox + x0,
				oy + y0 - element.top,
				(x1 - x0).max(0.0),
				y1 - y0 + element.top + element.bottom,
			))
		})
		.collect()
}
