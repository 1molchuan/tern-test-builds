//! Inline content: inline element decorations (backgrounds, inset shadows,
//! borders per fragment), `::selection` highlights, glyph runs with
//! `color` / `background-clip: text`, text decorations, and text-field
//! spelling marks, carets and IME underlines. Paragraphs, decoration
//! fragments and glyph runs wholly outside the clip bounds are culled (see
//! [`emit`]).

use std::{cell::Ref, cmp::Ordering, ops::Range};

use smallvec::SmallVec;
use stencil_color::Rgba;

use super::{
	background, convert,
	emit::{self, Emitter},
	geometry::BoxGeom,
	look::Look,
};
use crate::{
	ComputedStyle, Document, NodeId, Tag,
	css::{self, Keyword, Property, Value},
	gfx, input, layout, style, text,
};

/// Paragraph geometry and inline ancestors retained while the IFC's content
/// or the document's non-scroll structure is unchanged. Scroll offsets and
/// the current clip are not cached.
#[derive(Clone, Debug, Default)]
pub(super) struct InlineCache {
	generation: Option<u64>,
	/// Stable document structure at preparation; scroll and timed repaints
	/// can change the content generation without changing paragraph geometry.
	structure:  Option<u64>,
	paragraphs: Vec<ParagraphInfo>,
}

/// Conservative vertical ink bounds and decoration order of one paragraph.
#[derive(Clone, Debug, Default)]
struct ParagraphInfo {
	nodes:       Vec<NodeId>,
	/// Decoration fragments in paragraph holder coordinates, flattened so
	/// every content generation reuses the same allocation.
	rects:       Vec<gfx::Rect>,
	decorations: Vec<Decoration>,
	top:         f32,
	bottom:      f32,
	grow:        f32,
	/// Largest glyph reach and line height, excluding inline decorations.
	glyph_reach: f32,
	line_height: f32,
	/// Line tops are finite and nondecreasing; heights finite and nonnegative.
	ordered:     bool,
}

/// An inline element's contiguous fragment range, in decoration paint order.
#[derive(Clone, Debug)]
struct Decoration {
	node:  NodeId,
	rects: Range<usize>,
	spill: f32,
}

impl ParagraphInfo {
	fn update(&mut self, doc: &Document, root: NodeId, inline: &layout::InlineLayout) {
		inline_elements(doc, root, inline, &mut self.nodes);
		let (mut top, mut bottom, mut grow) = (f32::INFINITY, f32::NEG_INFINITY, 0.0_f32);
		let (mut previous, mut height) = (f32::NEG_INFINITY, 0.0_f32);
		self.ordered = true;
		for line in &inline.paragraph.lines {
			self.ordered &= line.y.is_finite()
				&& line.y >= previous
				&& line.height.is_finite()
				&& line.height >= 0.0;
			previous = line.y;
			height = height.max(line.height);
			top = top.min(line.y);
			bottom = bottom.max(line.y + line.height);
			for run in &line.runs {
				grow = grow.max(reach(run.size));
			}
		}
		self.glyph_reach = grow;
		self.line_height = height;
		self.rects.clear();
		self.decorations.clear();
		let percent_base = doc.node(root).layout.width;
		for &el in &self.nodes {
			let en = doc.node(el);
			let style = &*en.style.computed;
			if convert::hidden(style) || !decorated(style) {
				continue;
			}
			// Fragments reach past the content area by the padding and border.
			let geo = inline_geom(style, gfx::Rect::default(), percent_base, [0.0, 0.0]);
			let edges = geo.padding[0] + geo.widths[0] + geo.padding[2] + geo.widths[2];
			let spill = Look::of_node(en).spill as f32;
			grow = grow.max(edges + spill + reach(style.font_size()));
			let start = self.rects.len();
			self
				.rects
				.extend(inline.span_rects(el).map(convert::rect4));
			self
				.decorations
				.push(Decoration { node: el, rects: start..self.rects.len(), spill });
		}
		self.top = top;
		self.bottom = bottom;
		self.grow = grow;
	}

	/// Conservative glyph-only line range. Selection rectangles and inline
	/// decorations are painted separately: their ink need not follow glyphs.
	/// A common height/reach makes both searches monotonic even when adjacent
	/// line boxes have different heights or overlap.
	fn lines(&self, para: &text::Paragraph, dy: f32, view: Option<gfx::Rect>) -> Range<usize> {
		let Some(view) = view.filter(|_| self.ordered && dy.is_finite()) else {
			return 0..para.lines.len();
		};
		// Extra reach keeps this coarse search outside the exact per-run
		// bounds, including their slightly different floating-point sums.
		let grow = self.glyph_reach + REACH;
		let start = para
			.lines
			.partition_point(|line| dy + line.y + self.line_height + grow < view.y);
		let end = para.lines.partition_point(|line| {
			view.bottom().partial_cmp(&(dy + line.y - grow)) != Some(Ordering::Less)
		});
		start.min(end)..end
	}

	/// Whether the paragraph at vertical origin `y` may paint inside `view`.
	fn shows(&self, y: f32, view: gfx::Rect) -> bool {
		self.top <= self.bottom
			&& !(y + self.bottom + self.grow < view.y || view.bottom() < y + self.top - self.grow)
	}
}

/// Shares the same preparation between the box preflight and paragraph paint,
/// and across builds whose content or non-scroll structure is unchanged.
/// Rebuilding retains the vectors' capacity, like the emitter's other scratch.
/// Content generations are current only while painting (a build bumps them
/// first), so other callers (`painting` false) reuse by structure alone.
fn prepared(doc: &Document, root: NodeId, painting: bool) -> Ref<'_, [ParagraphInfo]> {
	let n = doc.node(root);
	let structure = (!doc.styles.dirty && !doc.layout.dirty).then(|| doc.structure_generation());
	let cached = n.paint.inline.borrow();
	if (painting && cached.generation == Some(n.paint.generation))
		|| (structure.is_some() && cached.structure == structure)
	{
		return Ref::map(cached, |c| c.paragraphs.as_slice());
	}
	drop(cached);
	let mut cached = n.paint.inline.borrow_mut();
	let count = usize::from(n.layout.inline.is_some()) + n.layout.anonymous.len();
	cached.paragraphs.resize_with(count, ParagraphInfo::default);
	for (info, inline) in cached
		.paragraphs
		.iter_mut()
		.zip(n.layout.inline.iter().chain(&n.layout.anonymous))
	{
		info.update(doc, root, inline);
	}
	cached.generation = Some(n.paint.generation);
	cached.structure = structure;
	drop(cached);
	Ref::map(n.paint.inline.borrow(), |c| c.paragraphs.as_slice())
}

/// Caret blink half-period (ms).
const BLINK: f64 = 500.0;
/// Diameter of a spelling mark's dots (CSS px).
const SPELLING_DOT: f32 = 2.0;
/// Distance between the starts of consecutive spelling dots (CSS px).
const SPELLING_PITCH: f32 = 3.0;
/// Spelling mark color unless `--spelling-error-color` sets one.
const SPELLING_COLOR: Rgba = Rgba::new(1.0, 0.231, 0.188, 1.0);

/// Least distance glyphs may paint outside their run's advance and line box,
/// CSS px ([`reach`]).
const REACH: f32 = 64.0;

/// How far glyphs of font size `size` and their text decorations may paint
/// outside their run's advance and line box, CSS px: tall ascenders and
/// descenders, stacked marks, italic overhangs.
fn reach(size: f32) -> f32 {
	REACH.max(2.0 * size)
}

/// Per-span paint data of the paragraph being painted.
#[derive(Clone, Debug, Default)]
pub struct SpanInfo {
	/// Whether this slot has been resolved.
	ready:     bool,
	/// Element whose style the span's text uses.
	style_of:  NodeId,
	/// Text paint (color or `background-clip: text` gradient).
	paint:     Option<gfx::Paint>,
	/// Glyph coverage mask (`-webkit-font-smoothing` and paint luminance).
	mask:      text::GlyphMask,
	/// `visibility: hidden`.
	hidden:    bool,
	/// Underline color, if underlined.
	underline: Option<Rgba>,
	/// Line-through color, if struck.
	strike:    Option<Rgba>,
	/// Padding-top + border-top of the innermost padded inline box around
	/// the span: Chrome snaps that box's top, not the baseline, to whole px.
	pad:       f32,
}

/// Paints the inline content of IFC root `root` whose border box is at
/// `origin` (`g` is its box geometry), culling what lies wholly outside
/// `view` (clip bounds in the same space).
pub fn paint_inline(
	e: &mut Emitter<'_>,
	root: NodeId,
	origin: [f32; 2],
	g: &BoxGeom,
	view: Option<gfx::Rect>,
) {
	let doc = e.doc;
	let n = doc.node(root);
	let is_field = n.tag().is_some_and(Tag::is_text_field);
	// An input scrolls its line by `scroll_x`; a textarea is a scroll
	// container.
	let scroll = n.painted_scroll();
	let scroll_x = if n.tag() == Some(Tag::Input) {
		n.input.scroll_x
	} else {
		scroll[0]
	};
	let bx = origin[0] - scroll_x;
	let by = origin[1] - scroll[1];
	let prepared = prepared(doc, root, true);
	for (inline, info) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(prepared.iter())
	{
		paragraph(e, root, inline, info, bx, by, g, view);
	}
	if is_field && let Some(inline) = &n.layout.inline {
		spelling_marks(e, root, inline, bx, by);
		field_overlays(e, root, inline, bx, by);
	}
}

/// Whether the inline content of IFC root `root` (not a text field), whose
/// border box is at `origin`, may paint inside `view`: some paragraph
/// [`ParagraphInfo::shows`] in it, or the document has a selection.
pub fn may_paint(e: &Emitter<'_>, root: NodeId, origin: [f32; 2], view: gfx::Rect) -> bool {
	if e.selecting {
		return true;
	}
	let doc = e.doc;
	let n = doc.node(root);
	let by = origin[1] - n.painted_scroll()[1];
	let prepared = prepared(doc, root, true);
	n.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(prepared.iter())
		.any(|(inline, info)| info.shows(by + inline.origin[1], view))
}

/// Vertical extent `[top, bottom]` the inline content of IFC root `root` may
/// paint over without a selection, relative to its border box before its
/// own scroll offset: the union of its paragraphs'
/// [`ParagraphInfo::shows`] bounds. Empty (`top > bottom`) without lines,
/// infinite when some bound is not finite.
pub fn extent(doc: &Document, root: NodeId) -> [f32; 2] {
	let n = doc.node(root);
	let prepared = prepared(doc, root, true);
	let mut out = [f32::INFINITY, f32::NEG_INFINITY];
	for (inline, info) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(prepared.iter())
	{
		if inline.paragraph.lines.is_empty() || info.top > info.bottom {
			continue;
		}
		let y = inline.origin[1];
		let [top, bottom] = [y + info.top - info.grow, y + info.bottom + info.grow];
		if !(top.is_finite() && bottom.is_finite()) {
			return [f32::NEG_INFINITY, f32::INFINITY];
		}
		out = [out[0].min(top), out[1].max(bottom)];
	}
	out
}

/// The text node of IFC root `root` (border box at `(bx, by)`, scroll
/// applied) whose fragment on some line
/// ([`layout::InlineLayout::span_rects`]) holds point `p`: the last in span
/// order, of the last paragraph holding one. Skips paragraphs whose retained
/// bounds miss `p` and looks only at the lines near it.
pub fn hit_span(doc: &Document, root: NodeId, bx: f32, by: f32, p: [f32; 2]) -> Option<NodeId> {
	let n = doc.node(root);
	let prepared = prepared(doc, root, false);
	let probe = gfx::Rect::new(p[0], p[1], 0.01, 0.01);
	// Each text span's fragment on the current line.
	let mut boxes: SmallVec<[(u32, [f32; 4]); 32]> = SmallVec::new();
	let mut hit = None;
	for (inline, info) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(prepared.iter())
	{
		let para = &inline.paragraph;
		let dy = by + inline.origin[1];
		if para.lines.is_empty() || !info.shows(dy, probe) {
			continue;
		}
		let [ox, oy] = inline.origin;
		let mut best: Option<u32> = None;
		for line in info.lines(para, dy, Some(probe)) {
			boxes.clear();
			for (span, (x, y, w, h)) in para.stop_boxes(line) {
				let text = inline
					.spans
					.get(span as usize)
					.is_some_and(|&s| s != root && doc.node(s).is_text());
				if !text {
					continue;
				}
				match boxes.iter_mut().rfind(|(s, _)| *s == span) {
					Some((_, [x0, y0, x1, y1])) => {
						*x0 = (*x0).min(x);
						*y0 = (*y0).min(y);
						*x1 = (*x1).max(x + w);
						*y1 = (*y1).max(y + h);
					},
					None => boxes.push((span, [x, y, x + w, y + h])),
				}
			}
			for &(span, [x0, y0, x1, y1]) in &boxes {
				let r = gfx::Rect::new(ox + x0, oy + y0, x1 - x0, y1 - y0).translate(bx, by);
				if r.intersects(&probe) && best.is_none_or(|b| span > b) {
					best = Some(span);
				}
			}
		}
		if let Some(span) = best {
			hit = inline.spans.get(span as usize).copied();
		}
	}
	hit
}

/// Paints one paragraph whose holder border box is at `(bx, by)`, culling
/// what lies wholly outside `view`: the paragraph unless it shows (or
/// the document has a selection), decoration fragments and glyph runs.
fn paragraph(
	e: &mut Emitter<'_>,
	root: NodeId,
	inline: &layout::InlineLayout,
	info: &ParagraphInfo,
	bx: f32,
	by: f32,
	g: &BoxGeom,
	view: Option<gfx::Rect>,
) {
	let para = &inline.paragraph;
	if para.lines.is_empty() {
		return;
	}
	let dx = bx + inline.origin[0];
	let dy = by + inline.origin[1];
	if let Some(v) = view
		&& !e.selecting
		&& !info.shows(dy, v)
	{
		return;
	}
	e.spans.clear();
	e.spans.resize(inline.spans.len(), SpanInfo::default());
	decorate_inline(e, root, info, bx, by, view);
	selections(e, root, inline, dx, dy);
	let scale = e.scale;
	for line in &para.lines[info.lines(para, dy, view)] {
		let exact = dy + line.baseline;
		for run in &line.runs {
			let si = run.span as usize;
			if si >= inline.spans.len() || run.glyphs.is_empty() {
				continue;
			}
			if let Some(v) = view {
				let ink = gfx::Rect::new(dx + run.x, dy + line.y, run.width, line.height);
				if emit::outside(&ink.outset(reach(run.size)), &v) {
					continue;
				}
			}
			resolve(e, root, inline, si, bx, by, g);
			let info = &e.spans[si];
			if info.hidden {
				continue;
			}
			// Chrome snaps the enclosing inline box's top (baseline minus its
			// top padding and border) to whole CSS px in the local snapping
			// space and paints the text that far below it, before the device
			// scale applies.
			let base = super::geometry::snap_from(exact - info.pad, e.snap[1]) + info.pad;
			let Some(paint) = info.paint.clone() else {
				continue;
			};
			let (underline, strike, style_of, mask) =
				(info.underline, info.strike, info.style_of, info.mask);
			e.glyphs.clear();
			let run_glyphs = para.run_glyphs(e.fonts, run, mask, scale);
			let ox = e.offset[0];
			for glyph in &run.glyphs {
				let (key, pen) = run_glyphs.key(glyph, (dx + glyph.x) * scale + ox);
				e.glyphs.push(gfx::GlyphInstance {
					key: gfx::GlyphKey(key.0),
					x:   (pen - ox) / scale,
					y:   e.snap_y(base + glyph.y),
				});
			}
			e.scene.glyphs(e.glyphs, &paint);
			if underline.is_some() || strike.is_some() {
				let metrics = e
					.fonts
					.metrics(&style::text_style(&e.doc.node(style_of).style.computed));
				let thickness =
					emit::snap(metrics.underline_thickness.max(1.0 / scale), scale).max(1.0 / scale);
				let x = dx + run.x;
				if let Some(color) = underline {
					let y = e.snap_y(base + metrics.underline_offset);
					let r = gfx::Rect::new(x, y, run.width, thickness);
					e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
				}
				if let Some(color) = strike {
					let y = e.snap_y(base - metrics.x_height * 0.5 - thickness * 0.5);
					let r = gfx::Rect::new(x, y, run.width, thickness);
					e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
				}
			}
		}
	}
}

/// Whether text-field `root` is showing its placeholder.
fn showing_placeholder(e: &Emitter<'_>, root: NodeId) -> bool {
	let n = e.doc.node(root);
	n.tag().is_some_and(Tag::is_text_field)
		&& n.input.value.is_empty()
		&& n.input.preedit.is_none()
		&& e.doc.attr(root, "placeholder").is_some()
}

/// Resolves paint data of span `si` (style, decorations propagated from
/// inline ancestors, inline opacity, `background-clip: text`).
fn resolve(
	e: &mut Emitter<'_>,
	root: NodeId,
	inline: &layout::InlineLayout,
	si: usize,
	bx: f32,
	by: f32,
	g: &BoxGeom,
) {
	if e.spans[si].ready {
		return;
	}
	let doc = e.doc;
	let span = inline.spans[si];
	let sn = doc.node(span);
	let style_of = if sn.is_text() {
		sn.parent.unwrap_or(root)
	} else {
		span
	};
	let own = &*doc.node(style_of).style.computed;
	let mut color = own.color(Property::Color);
	if span == root && showing_placeholder(e, root) {
		color = doc
			.node(root)
			.style
			.placeholder
			.as_ref()
			.map_or_else(|| color.fade(0.5), |p| p.color(Property::Color));
	}
	let mut alpha = 1.0;
	let mut underline = None;
	let mut strike = None;
	let mut clip_paint = None;
	let mut pad = None;
	let snap = e.snap;
	let percent_base = doc.node(root).layout.width;
	let mut at = Some(style_of);
	while let Some(el) = at {
		let es = &*doc.node(el).style.computed;
		if pad.is_none() && el != root && !doc.node(el).layout.has_box {
			let geo = inline_geom(es, gfx::Rect::default(), percent_base, [0.0, 0.0]);
			let top = geo.padding[0] + geo.widths[0];
			if top != 0.0 {
				pad = Some(top);
			}
		}
		if let Value::Keywords(lines) = es.get(Property::TextDecorationLine) {
			for k in lines {
				let c = es.color(Property::TextDecorationColor);
				match k {
					Keyword::Underline => underline = underline.or(Some(c)),
					Keyword::LineThrough => strike = strike.or(Some(c)),
					_ => {},
				}
			}
		}
		if clip_paint.is_none() && background::clips_to_text(es) {
			clip_paint = if el == root {
				background::text_paint(es, g)
			} else if !doc.node(el).layout.has_box {
				inline.span_rects(el).next().and_then(|r| {
					let border = convert::rect4(r).translate(bx, by);
					background::text_paint(es, &inline_geom(es, border, percent_base, snap))
				})
			} else {
				None
			};
		}
		if el == root {
			break;
		}
		alpha *= convert::opacity(es);
		at = doc.parent(el);
	}
	// Blink draws `background-clip: text` as a black text clip.
	let luminance = if clip_paint.is_some() {
		Rgba::new(0.0, 0.0, 0.0, 1.0)
	} else {
		color
	};
	let mask = convert::glyph_mask(own, &gfx::Paint::Solid(luminance));
	let paint = clip_paint.or_else(|| {
		let c = color.fade(alpha);
		(c.a() > 0.0).then_some(gfx::Paint::Solid(c))
	});
	let dim = |c: Rgba| c.fade(alpha);
	e.spans[si] = SpanInfo {
		ready: true,
		style_of,
		paint,
		mask,
		hidden: convert::hidden(own),
		underline: underline.map(dim),
		strike: strike.map(dim),
		pad: pad.unwrap_or(0.0),
	};
}

/// Box geometry of an inline fragment `border` from the element's own
/// border and padding.
fn inline_geom(
	style: &ComputedStyle,
	border: gfx::Rect,
	percent_base: f32,
	at: [f32; 2],
) -> BoxGeom {
	let border = super::geometry::snap_rect(border, at);
	let side = |w: Property, s: Property| {
		if matches!(style.keyword(s), Some(Keyword::None | Keyword::Hidden) | None) {
			0.0
		} else {
			style.px(w, 0.0)
		}
	};
	BoxGeom {
		border,
		radii: convert::radii(style, border.w, border.h),
		widths: [
			side(Property::BorderTopWidth, Property::BorderTopStyle),
			side(Property::BorderRightWidth, Property::BorderRightStyle),
			side(Property::BorderBottomWidth, Property::BorderBottomStyle),
			side(Property::BorderLeftWidth, Property::BorderLeftStyle),
		],
		padding: [
			style.px(Property::PaddingTop, percent_base),
			style.px(Property::PaddingRight, percent_base),
			style.px(Property::PaddingBottom, percent_base),
			style.px(Property::PaddingLeft, percent_base),
		],
	}
}

/// Whether an inline element paints any box decoration.
fn decorated(style: &ComputedStyle) -> bool {
	style.color(Property::BackgroundColor).a() > 0.0
		|| matches!(style.get(Property::BackgroundImage), Value::Images(l) if l.iter().any(|i| *i != crate::css::Image::None))
		|| !convert::shadows(style).is_empty()
		|| [
			Property::BorderTopStyle,
			Property::BorderRightStyle,
			Property::BorderBottomStyle,
			Property::BorderLeftStyle,
		]
		.iter()
		.any(|p| !matches!(style.keyword(*p), Some(Keyword::None | Keyword::Hidden) | None))
}

/// Lists the inline elements of paragraph `inline` of IFC root `root` (the
/// ancestors of its spans below `root` generating no box of their own)
/// into `nodes`, outermost first.
fn inline_elements(
	doc: &Document,
	root: NodeId,
	inline: &layout::InlineLayout,
	nodes: &mut Vec<NodeId>,
) {
	nodes.clear();
	// The ancestors below `root` of the previous span (itself when not text),
	// outermost first. Spans come in tree order, so the ancestors of a span
	// listed before are those it shares with the previous one: the walk up
	// stops at the first of these, in a few steps.
	let mut open: SmallVec<[NodeId; 16]> = SmallVec::new();
	let mut fresh: SmallVec<[NodeId; 16]> = SmallVec::new();
	for &span in &inline.spans {
		let sn = doc.node(span);
		let mut at = if sn.is_text() { sn.parent } else { Some(span) };
		let mut kept = 0;
		while let Some(el) = at {
			if el == root {
				break;
			}
			if let Some(i) = open.iter().rposition(|&o| o == el) {
				kept = i + 1;
				break;
			}
			fresh.push(el);
			at = doc.node(el).parent;
		}
		open.truncate(kept);
		for &el in fresh.iter().rev() {
			open.push(el);
			if !doc.node(el).layout.has_box {
				nodes.push(el);
			}
		}
		fresh.clear();
	}
}

/// Paints backgrounds, shadows and borders of the inline elements of the
/// paragraph, outermost first, one box per retained line fragment, but for
/// fragments wholly outside `view`.
fn decorate_inline(
	e: &mut Emitter<'_>,
	root: NodeId,
	info: &ParagraphInfo,
	bx: f32,
	by: f32,
	view: Option<gfx::Rect>,
) {
	let doc = e.doc;
	let percent_base = doc.node(root).layout.width;
	for decoration in &info.decorations {
		for r in &info.rects[decoration.rects.clone()] {
			let border = r.translate(bx, by);
			if view.is_some_and(|v| emit::outside(&border.outset(decoration.spill), &v)) {
				continue;
			}
			let style = &*doc.node(decoration.node).style.computed;
			let geo = inline_geom(style, border, percent_base, e.snap);
			emit::paint_decorations(e, style, &geo, true);
		}
	}
}

/// The `::selection` background for text styled by element `el`.
fn selection_color(e: &Emitter<'_>, el: NodeId) -> Rgba {
	let n = e.doc.node(el);
	n.style
		.selection
		.as_ref()
		.map(|s| s.color(Property::BackgroundColor))
		.filter(|c| c.a() > 0.0)
		.unwrap_or_else(|| convert::accent(&n.style.computed, 0.22))
}

/// Paints document selection highlights over text spans, and the focused
/// field's selection.
fn selections(e: &mut Emitter<'_>, root: NodeId, inline: &layout::InlineLayout, dx: f32, dy: f32) {
	let doc = e.doc;
	let para = &inline.paragraph;
	let n = doc.node(root);
	if n.tag().is_some_and(Tag::is_text_field) {
		if doc.input.focused != Some(root)
			|| n.input.anchor == n.input.caret
			|| showing_placeholder(e, root)
		{
			return;
		}
		let color = selection_color(e, root);
		for r in para.selection_rects((0, n.input.anchor), (0, n.input.caret)) {
			e.scene.fill(
				convert::rect4(r).translate(dx, dy),
				gfx::Radii::ZERO,
				&gfx::Paint::Solid(color),
			);
		}
		return;
	}
	if !e.selecting {
		return;
	}
	let Some(bounds) = input::Bounds::new(doc) else {
		return;
	};
	if bounds.excludes_subtree(doc, root) {
		return;
	}
	for (i, &span) in inline.spans.iter().enumerate() {
		let sn = doc.node(span);
		if !sn.is_text() {
			continue;
		}
		let Some((a, b)) = bounds.range_in(doc, span) else {
			continue;
		};
		if a >= b {
			continue;
		}
		let color = selection_color(e, sn.parent.unwrap_or(root));
		for r in para.selection_rects((i as u32, a), (i as u32, b)) {
			e.scene.fill(
				convert::rect4(r).translate(dx, dy),
				gfx::Radii::ZERO,
				&gfx::Paint::Solid(color),
			);
		}
	}
}

/// Paints the misspelled words of text field `root`
/// ([`input::spelling`]): a row of dots under each, just below the baseline
/// (kept inside the line box), in `--spelling-error-color`.
fn spelling_marks(
	e: &mut Emitter<'_>,
	root: NodeId,
	inline: &layout::InlineLayout,
	bx: f32,
	by: f32,
) {
	let doc = e.doc;
	let ranges = input::spelling::shown(doc, root);
	if ranges.is_empty() {
		return;
	}
	let n = doc.node(root);
	let style = &*n.style.computed;
	let color = style
		.var("--spelling-error-color")
		.and_then(|text| css::parse_value(Property::Color, text.trim()).ok())
		.and_then(|value| match value {
			Value::Color(c) => Some(c),
			_ => None,
		})
		.unwrap_or(SPELLING_COLOR);
	let paint = gfx::Paint::Solid(color);
	let metrics = e.fonts.metrics(&style::text_style(style));
	let para = &inline.paragraph;
	let (dx, dy) = (bx + inline.origin[0], by + inline.origin[1]);
	// The paragraph shows the value with the preedit spliced in at the caret.
	let (caret, shift) = (n.input.caret, n.input.preedit.as_ref().map_or(0, |p| p.text.len()));
	let display = |at: usize| if at > caret { at + shift } else { at };
	for range in ranges {
		for (x, y, w, h) in para.selection_rects((0, display(range.start)), (0, display(range.end))) {
			let mid = y + h * 0.5;
			let Some(line) = para
				.lines
				.iter()
				.find(|l| mid >= l.y && mid < l.y + l.height)
			else {
				continue;
			};
			let top = (line.baseline + metrics.underline_offset)
				.min(line.y + line.height - SPELLING_DOT)
				.max(line.baseline);
			let count = ((w + SPELLING_PITCH - SPELLING_DOT) / SPELLING_PITCH)
				.floor()
				.max(1.0);
			let span = (count - 1.0).mul_add(SPELLING_PITCH, SPELLING_DOT);
			let start = dx + x + (w - span) * 0.5;
			for i in 0..count as u32 {
				let dot = gfx::Rect::new(
					(i as f32).mul_add(SPELLING_PITCH, start),
					dy + top,
					SPELLING_DOT,
					SPELLING_DOT,
				);
				e.scene
					.fill(dot, gfx::Radii::all(SPELLING_DOT * 0.5), &paint);
			}
		}
	}
}

/// Paints the caret (blinking) and IME underline of a focused text field.
fn field_overlays(
	e: &mut Emitter<'_>,
	root: NodeId,
	inline: &layout::InlineLayout,
	bx: f32,
	by: f32,
) {
	let doc = e.doc;
	if doc.input.focused != Some(root) {
		return;
	}
	let n = doc.node(root);
	let style = &*n.style.computed;
	let para = &inline.paragraph;
	let (dx, dy) = (bx + inline.origin[0], by + inline.origin[1]);
	let text_color = style.color(Property::Color);
	let mut caret = n.input.caret;
	if let Some(p) = &n.input.preedit {
		let end = n.input.caret + p.text.len();
		for r in para.selection_rects((0, n.input.caret), (0, end)) {
			let r = convert::rect4(r).translate(dx, dy);
			let line = gfx::Rect::new(r.x, e.snap_y(r.bottom() - 2.0), r.w, 1.0);
			e.scene
				.fill(line, gfx::Radii::ZERO, &gfx::Paint::Solid(text_color));
		}
		caret += p.cursor.map_or(p.text.len(), |c| c.1);
	}
	if doc.input.caret_hidden() {
		return;
	}
	// The blink repaints the field at each phase change (`input::tick`,
	// woken by `input::caret_due`), not every frame.
	let phase = ((e.now - n.input.caret_epoch).max(0.0) / BLINK) as u64;
	if phase % 2 == 1 {
		return;
	}
	let color = input::caret_color(style);
	let (x, y, h) = para.caret(0, caret);
	let r = gfx::Rect::new(e.snap_x(dx + x), dy + y, 1.0, h);
	e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
}
