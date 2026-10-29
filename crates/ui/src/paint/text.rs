//! Inline content: inline element decorations (backgrounds, inset shadows,
//! borders per fragment), `::selection` highlights, glyph runs with
//! `color` / `background-clip: text`, text decorations, and text-field
//! atoms (in `--input-atom-color`), spelling marks, carets and IME
//! underlines. Paragraphs, decoration fragments and glyph runs wholly outside
//! the clip bounds are culled (see [`emit`]).
//!
//! What paints a paragraph is retained across builds while its content,
//! styles and layout stay ([`ParagraphPaint`]): each span's resolved paint
//! and each glyph run's atlas keys and device-snapped positions. A build
//! re-emits those by copy, recomputing only what moved: glyph keys and x
//! when the paragraph moves horizontally (or the raster scale or
//! translation changes), glyph y when it moves vertically.

use std::{
	cell::{Ref, RefCell},
	cmp::Ordering,
	ops::Range,
	rc::Rc,
};

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use stencil_color::Rgba;

use super::{
	background, convert,
	emit::{self, Emitter},
	geometry::{self, BoxGeom},
	look::Look,
};
use crate::{
	ComputedStyle, Document, NodeId, Tag,
	css::{Keyword, Property, Value},
	gfx, glyph_effect, input, layout, style, text,
};

/// Paragraph geometry and inline ancestors retained while the IFC's content
/// or the document's non-scroll structure is unchanged, with each
/// paragraph's retained paint. Scroll offsets and the current clip are not
/// cached.
#[derive(Clone, Debug, Default)]
pub(super) struct InlineCache {
	generation: Option<u64>,
	/// Stable document structure at preparation; scroll and timed repaints
	/// can change the content generation without changing paragraph geometry.
	structure:  Option<u64>,
	paragraphs: Vec<ParagraphInfo>,
	/// Retained paint of each paragraph. Every change to the spans' styles
	/// (and their ancestors') or to the layout bumps both the content
	/// generation and the structure, so it holds while either is still the
	/// one of `painted`.
	paint:      RefCell<Vec<ParagraphPaint>>,
	/// The content generation and structure `paint` was last known to hold
	/// at, by a paint ([`prepared`] with `painting`, where generations are
	/// current).
	painted:    (Option<u64>, Option<u64>),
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
	node:    NodeId,
	rects:   Range<usize>,
	spill:   f32,
	/// The element's border widths and padding ([`inline_insets`]).
	widths:  [f32; 4],
	padding: [f32; 4],
}

/// What painted a paragraph at the last build, reused while
/// [`InlineCache::paint`] is (see the [module](self) docs).
#[derive(Clone, Debug, Default)]
struct ParagraphPaint {
	/// Whether the other fields describe the current layout; cleared when
	/// the paragraph info is rebuilt, and the vectors reset (keeping their
	/// capacity) at the next paint.
	ready:      bool,
	/// Per span, resolved on first paint.
	spans:      Vec<SpanInfo>,
	/// Per span, its glyph-effect owner as last resolved. Kept when the rest
	/// resets: each slot checks the span it was resolved for.
	owners:     Vec<glyph_effect::OwnerSlot>,
	/// Resolved spans whose paint depends on where the paragraph lies
	/// (`background-clip: text`): resolved again at every paint.
	positional: Vec<u32>,
	/// Index in `runs` of each line's first glyph run.
	line_runs:  Vec<u32>,
	/// Per glyph run of the paragraph, line by line.
	runs:       Vec<RunPaint>,
	/// Glyph instances of the baked runs, each run's contiguous.
	glyphs:     Vec<gfx::GlyphInstance>,
	/// Reused only by opted-in glyph effects; the static path never fills it.
	effects:    Vec<gfx::GlyphEffect>,
}

/// A glyph run's baked instances in [`ParagraphPaint::glyphs`] and what
/// they were baked for.
#[derive(Clone, Copy, Debug)]
struct RunPaint {
	/// First instance; [`RunPaint::UNBAKED`] until the run first paints.
	start: u32,
	/// Bits of the paragraph's left edge, raster scale and raster x offset,
	/// the coverage mask and the pen snapping the keys and x were computed
	/// with.
	x:     Option<([u32; 3], text::GlyphMask, text::TextSnap)>,
	/// Bits of the paragraph's top edge, snapping origin y, raster scale and
	/// raster y offset the y were computed with.
	y:     Option<[u32; 4]>,
}

impl RunPaint {
	/// No instances yet.
	const UNBAKED: Self = Self { start: u32::MAX, x: None, y: None };
}

impl ParagraphPaint {
	/// Makes the retained paint match paragraph `inline`: resets it when it
	/// does not (or its span and line counts differ), else marks the
	/// [`Self::positional`] spans for resolving again.
	fn prepare(&mut self, inline: &layout::InlineLayout) {
		if self.ready
			&& self.spans.len() == inline.spans.len()
			&& self.line_runs.len() == inline.paragraph.lines.len()
		{
			for si in self.positional.drain(..) {
				self.spans[si as usize].ready = false;
			}
			return;
		}
		self.spans.clear();
		self.spans.resize(inline.spans.len(), SpanInfo::default());
		self
			.owners
			.resize(inline.spans.len(), glyph_effect::OwnerSlot::default());
		self.positional.clear();
		self.line_runs.clear();
		self.runs.clear();
		self.glyphs.clear();
		for line in &inline.paragraph.lines {
			self.line_runs.push(self.runs.len() as u32);
			self
				.runs
				.resize(self.runs.len() + line.runs.len(), RunPaint::UNBAKED);
		}
		self.ready = true;
	}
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
			let (widths, padding) = inline_insets(style, percent_base);
			let edges = padding[0] + widths[0] + padding[2] + widths[2];
			let spill = Look::of_node(en).spill as f32;
			grow = grow.max(edges + spill + reach(style.font_size()));
			let start = self.rects.len();
			self.rects.extend(inline.span_rects(el).map(convert::rect4));
			self.decorations.push(Decoration {
				node: el,
				rects: start..self.rects.len(),
				spill,
				widths,
				padding,
			});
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
/// first), so other callers (`painting` false) reuse by structure alone, and
/// only painting resets the retained paint ([`InlineCache::painted`]): a hit
/// test rebuilding the paragraphs while the rest of the document changes
/// leaves it to hold.
fn prepared(doc: &Document, root: NodeId, painting: bool) -> Ref<'_, InlineCache> {
	let n = doc.node(root);
	let generation = Some(n.paint.generation);
	let structure = (!doc.styles.dirty && !doc.layout.dirty).then(|| doc.structure_generation());
	let holds = |(g, s): (Option<u64>, Option<u64>)| {
		(painting && g == generation) || (structure.is_some() && s == structure)
	};
	let cached = n.paint.inline.borrow();
	let current = holds((cached.generation, cached.structure));
	let baked = !painting || holds(cached.painted);
	if current && baked {
		return cached;
	}
	drop(cached);
	let mut cached = n.paint.inline.borrow_mut();
	let count = usize::from(n.layout.inline.is_some()) + n.layout.anonymous.len();
	let InlineCache { generation: built, structure: at, paragraphs, paint, painted } = &mut *cached;
	if !current {
		paragraphs.resize_with(count, ParagraphInfo::default);
		for (info, inline) in paragraphs
			.iter_mut()
			.zip(n.layout.inline.iter().chain(&n.layout.anonymous))
		{
			info.update(doc, root, inline);
		}
		*built = generation;
		*at = structure;
	}
	let paint = paint.get_mut();
	if !baked || paint.len() != count {
		paint.resize_with(count, ParagraphPaint::default);
		for p in paint {
			p.ready = false;
		}
	}
	if painting {
		*painted = (generation, structure);
	}
	drop(cached);
	n.paint.inline.borrow()
}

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

/// Paint data of one span of a paragraph ([`resolve`]).
#[derive(Clone, Debug, Default)]
struct SpanInfo {
	/// Whether this slot has been resolved.
	ready:      bool,
	/// Whether `paint` and `mask` depend on where the paragraph lies
	/// (`background-clip: text` on the span or an ancestor).
	positional: bool,
	/// Text paint (color or `background-clip: text` gradient).
	paint:      Option<gfx::Paint>,
	/// Glyph coverage mask (`-webkit-font-smoothing` and paint luminance).
	mask:       text::GlyphMask,
	/// Where glyph pens land (`-stencil-text-snap`).
	text_snap:  text::TextSnap,
	/// `visibility: hidden`.
	hidden:     bool,
	/// Underline color, if underlined.
	underline:  Option<Rgba>,
	/// Line-through color, if struck.
	strike:     Option<Rgba>,
	/// Metrics of the span's primary font when underlined or struck.
	metrics:    text::FontMetrics,
	/// Padding-top + border-top of the innermost padded inline box around
	/// the span: Chrome snaps that box's top, not the baseline, to whole px.
	pad:        f32,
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
	let cache = prepared(doc, root, true);
	let mut paints = cache.paint.borrow_mut();
	for ((inline, info), baked) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(&cache.paragraphs)
		.zip(paints.iter_mut())
	{
		paragraph(e, root, inline, info, baked, bx, by, g, view);
	}
	glyph_effect::paint_exits(e, root, [bx, by]);
	if is_field
		&& e.capture_root.is_none()
		&& let Some(inline) = &n.layout.inline
	{
		spelling_marks(e, root, inline, bx, by);
		field_overlays(e, root, inline, bx, by);
	}
}

/// Whether the inline content of IFC root `root` (not a text field), whose
/// border box is at `origin`, may paint inside `view`: some paragraph
/// [`ParagraphInfo::shows`] in it, or the document has a selection.
pub fn may_paint(e: &Emitter<'_>, root: NodeId, origin: [f32; 2], view: gfx::Rect) -> bool {
	if e.selecting || glyph_effect::affects_subtree(e.doc, root) {
		return true;
	}
	let doc = e.doc;
	let n = doc.node(root);
	let by = origin[1] - n.painted_scroll()[1];
	let cache = prepared(doc, root, true);
	n.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(&cache.paragraphs)
		.any(|(inline, info)| info.shows(by + inline.origin[1], view))
}

/// Vertical extent `[top, bottom]` the inline content of IFC root `root` may
/// paint over without a selection, relative to its border box before its
/// own scroll offset: the union of its paragraphs'
/// [`ParagraphInfo::shows`] bounds. Empty (`top > bottom`) without lines,
/// infinite when some bound is not finite.
pub fn extent(doc: &Document, root: NodeId) -> [f32; 2] {
	if glyph_effect::affects_subtree(doc, root) {
		return [f32::NEG_INFINITY, f32::INFINITY];
	}
	let n = doc.node(root);
	let cache = prepared(doc, root, true);
	let mut out = [f32::INFINITY, f32::NEG_INFINITY];
	for (inline, info) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(&cache.paragraphs)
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
	let cache = prepared(doc, root, false);
	let probe = gfx::Rect::new(p[0], p[1], 0.01, 0.01);
	// Each text span's fragment on the current line.
	let mut boxes: SmallVec<[(u32, [f32; 4]); 32]> = SmallVec::new();
	let mut hit = None;
	for (inline, info) in n
		.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(&cache.paragraphs)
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
/// Spans and glyph runs are resolved and baked into `baked` on first paint
/// and re-emitted from it while they hold (see the [module](self) docs).
fn paragraph(
	e: &mut Emitter<'_>,
	root: NodeId,
	inline: &layout::InlineLayout,
	info: &ParagraphInfo,
	baked: &mut ParagraphPaint,
	bx: f32,
	by: f32,
	g: &BoxGeom,
	view: Option<gfx::Rect>,
) {
	let para = &inline.paragraph;
	if para.lines.is_empty() {
		return;
	}
	// Effects may move glyphs in from outside the ordinary paragraph bounds.
	// Scene clips still apply; only this coarse pre-effect culling is disabled.
	let view = view.filter(|_| !glyph_effect::affects_subtree(e.doc, root));
	let dx = bx + inline.origin[0];
	let dy = by + inline.origin[1];
	if let Some(v) = view
		&& !e.selecting
		&& !info.shows(dy, v)
	{
		return;
	}
	baked.prepare(inline);
	decorate_inline(e, info, bx, by, view);
	if e
		.capture_root
		.is_none_or(|capture| e.doc.inclusive_ancestors(root).any(|id| id == capture))
	{
		selections(e, root, inline, dx, dy);
	}
	let doc = e.doc;
	let atoms = FieldAtoms::of(doc, root);
	let (scale, [ox, oy], snap) = (e.scale, e.offset, e.snap);
	// What baked glyph keys and x, and glyph y, depend on.
	let x_at = [dx.to_bits(), scale.to_bits(), ox.to_bits()];
	let y_at = [dy.to_bits(), snap[1].to_bits(), scale.to_bits(), oy.to_bits()];
	let ParagraphPaint { spans, owners, positional, line_runs, runs, glyphs, effects, .. } = baked;
	for li in info.lines(para, dy, view) {
		let line = &para.lines[li];
		let exact = dy + line.baseline;
		let first = line_runs[li] as usize;
		// Whether the last command is a glyph run of this line the next one
		// may join (nothing painted between them).
		let mut joined = false;
		for (ri, run) in line.runs.iter().enumerate() {
			let si = run.span as usize;
			if si >= spans.len() || run.glyphs.is_empty() {
				continue;
			}
			if e.capture_root.is_some_and(|capture| {
				!doc
					.inclusive_ancestors(inline.spans[si])
					.any(|id| id == capture)
			}) {
				continue;
			}
			if let Some(v) = view {
				let ink = gfx::Rect::new(dx + run.x, dy + line.y, run.width, line.height);
				if emit::outside(&ink.outset(reach(run.size)), &v) {
					continue;
				}
			}
			if !spans[si].ready {
				spans[si] = resolve(doc, e.fonts, root, inline, si, [bx, by], g, snap);
				if spans[si].positional {
					positional.push(si as u32);
				}
			}
			let info = &spans[si];
			if info.hidden {
				continue;
			}
			let Some(paint) = &info.paint else {
				continue;
			};
			// Chrome snaps the enclosing inline box's top (baseline minus its
			// top padding and border) to whole CSS px in the local snapping
			// space and paints the text that far below it, before the device
			// scale applies.
			let base = geometry::snap_from(exact - info.pad, snap[1]) + info.pad;
			let bake = &mut runs[first + ri];
			if bake.start == RunPaint::UNBAKED.start {
				bake.start = glyphs.len() as u32;
				glyphs.extend(run.glyphs.iter().map(|_| gfx::GlyphInstance {
					key: gfx::GlyphKey(0),
					x:   0.0,
					y:   0.0,
				}));
			}
			let out = &mut glyphs[bake.start as usize..][..run.glyphs.len()];
			let keyed = (x_at, info.mask, info.text_snap);
			if bake.x != Some(keyed) {
				let run_glyphs = para.run_glyphs(e.fonts, run, info.mask, info.text_snap, scale);
				for (out, glyph) in out.iter_mut().zip(&run.glyphs) {
					let (key, pen) = run_glyphs.key(glyph, (dx + glyph.x) * scale + ox);
					out.key = gfx::GlyphKey(key.0);
					out.x = (pen - ox) / scale;
				}
				bake.x = Some(keyed);
			}
			if bake.y != Some(y_at) {
				for (out, glyph) in out.iter_mut().zip(&run.glyphs) {
					out.y = e.snap_y(base + glyph.y);
				}
				bake.y = Some(y_at);
			}
			if glyph_effect::run_effects(
				doc,
				root,
				inline.spans[si],
				&mut owners[si],
				run,
				inline.origin,
				line.baseline,
				effects,
			) {
				e.scene.glyphs_effects(out, effects, paint);
				joined = false;
			} else if let Some(atoms) = &atoms {
				// The run splits where atoms start and end, each part in its paint.
				let mut at = 0;
				while at < out.len() {
					let inside = atoms.holds(run.glyphs[at].cluster);
					let end = (at + 1..out.len())
						.find(|&i| atoms.holds(run.glyphs[i].cluster) != inside)
						.unwrap_or(out.len());
					e.scene
						.glyphs(&out[at..end], if inside { &atoms.paint } else { paint });
					at = end;
				}
				joined = false;
			} else {
				if joined {
					e.scene.extend_glyphs(out, paint);
				} else {
					e.scene.glyphs(out, paint);
				}
				joined = true;
			}
			if info.underline.is_some() || info.strike.is_some() {
				let metrics = &info.metrics;
				let thickness =
					emit::snap(metrics.underline_thickness.max(1.0 / scale), scale).max(1.0 / scale);
				let x = dx + run.x;
				if let Some(color) = info.underline {
					let y = e.snap_y(base + metrics.underline_offset);
					let r = gfx::Rect::new(x, y, run.width, thickness);
					e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
				}
				if let Some(color) = info.strike {
					let y = e.snap_y(base - metrics.x_height * 0.5 - thickness * 0.5);
					let r = gfx::Rect::new(x, y, run.width, thickness);
					e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
				}
				joined = false;
			}
		}
	}
}

/// The atoms of a text field ([`Document::insert_input_atom`]) as its glyphs
/// paint them.
struct FieldAtoms<'a> {
	/// Byte ranges of the value.
	ranges: &'a [Range<usize>],
	/// Where the preedit is spliced into the shown text, and its length.
	caret:  usize,
	shift:  usize,
	/// `--input-atom-color`, else the accent.
	paint:  gfx::Paint,
}

impl<'a> FieldAtoms<'a> {
	/// Text field `root`'s atoms; `None` when it has none.
	fn of(doc: &'a Document, root: NodeId) -> Option<Self> {
		let n = doc.node(root);
		if !n.tag().is_some_and(Tag::is_text_field) {
			return None;
		}
		let ranges = doc.input_atoms(root);
		if ranges.is_empty() {
			return None;
		}
		let style = &*n.style.computed;
		let color = style
			.var_color("--input-atom-color")
			.unwrap_or_else(|| convert::accent(style, 1.0));
		Some(Self {
			ranges,
			caret: n.input.caret,
			shift: n.input.preedit.as_ref().map_or_default(|p| p.text.len()),
			paint: gfx::Paint::Solid(color),
		})
	}

	/// Whether the glyph cluster at shown byte offset `cluster` is an atom's
	/// (the preedit never is).
	fn holds(&self, cluster: u32) -> bool {
		let at = cluster as usize;
		let at = if at >= self.caret + self.shift {
			at - self.shift
		} else if at >= self.caret && self.shift > 0 {
			return false;
		} else {
			at
		};
		self.ranges.iter().any(|r| r.contains(&at))
	}
}

/// Captures shaped source clusters and resolved paints before text replacement.
/// Raw font/glyph IDs are retained, not scale-specific atlas bitmaps.
pub fn capture_glyphs(doc: &mut Document, target: NodeId) -> glyph_effect::Snapshot {
	let anchor = if doc.node(target).layout.has_box {
		target
	} else {
		layout::inline_layout(doc, target).map_or_else(
			|| {
				doc.inclusive_ancestors(target)
					.find(|&id| doc.node(id).layout.has_box)
					.unwrap_or(target)
			},
			|(owner, _)| owner,
		)
	};
	let mut holders = Vec::new();
	let mut seen = FxHashSet::default();
	if let Some((holder, _)) = layout::inline_layout(doc, target) {
		holders.push(holder);
		seen.insert(holder);
	}
	let mut stack = vec![target];
	while let Some(id) = stack.pop() {
		let node = doc.node(id);
		if (node.layout.inline.is_some() || !node.layout.anonymous.is_empty()) && seen.insert(id) {
			holders.push(id);
		}
		stack.extend(node.children.iter().rev().copied());
	}
	let mut snapshot =
		glyph_effect::Snapshot { anchor, clusters: Vec::new(), lookup: FxHashMap::default(), len: 0 };
	let mut fonts = std::mem::take(&mut doc.fonts);
	for holder in holders {
		let relative = glyph_effect::relative_origin(doc, holder, anchor);
		let geom = BoxGeom::of(doc, holder, relative, [0.0; 2]);
		let n = doc.node(holder);
		for inline in n.layout.inline.iter().chain(&n.layout.anonymous) {
			for line in &inline.paragraph.lines {
				for run in &line.runs {
					let Some(&span) = inline.spans.get(run.span as usize) else {
						continue;
					};
					if !doc.inclusive_ancestors(span).any(|id| id == target) {
						continue;
					}
					let info = resolve(
						doc,
						&mut fonts,
						holder,
						inline,
						run.span as usize,
						relative,
						&geom,
						[0.0; 2],
					);
					if info.hidden {
						continue;
					}
					let Some(paint) = info.paint else {
						continue;
					};
					let paint = Rc::new(paint);
					let source = match &doc.node(span).kind {
						crate::NodeKind::Text(value) => value.as_str(),
						_ if doc.node(span).tag().is_some_and(Tag::is_text_field) => {
							doc.node(span).input.value.as_str()
						},
						_ => "",
					};
					// Cluster IDs are source byte offsets, even when visual bidi
					// order decreases. A sorted boundary list also includes the
					// complete multi-grapheme range of a ligature.
					let mut boundaries: Vec<_> = run.glyphs.iter().map(|g| g.cluster as usize).collect();
					boundaries.push(run.text_range.end);
					boundaries.sort_unstable();
					boundaries.dedup();
					for glyph in &run.glyphs {
						let start = glyph.cluster as usize;
						let end = boundaries
							.get(boundaries.partition_point(|&b| b <= start))
							.copied()
							.unwrap_or(run.text_range.end);
						let key = (span, glyph.cluster);
						let ci = if let Some(&ci) = snapshot.lookup.get(&key) {
							ci
						} else {
							let ci = snapshot.clusters.len();
							snapshot.lookup.insert(key, ci);
							snapshot.clusters.push(glyph_effect::Cluster {
								node:   span,
								source: start..end,
								text:   source.get(start..end).unwrap_or("").to_owned(),
								first:  snapshot.len,
								glyphs: Vec::new(),
							});
							ci
						};
						snapshot.clusters[ci]
							.glyphs
							.push(glyph_effect::CapturedGlyph {
								glyph:        *glyph,
								font:         run.font,
								size:         run.size,
								at:           [
									relative[0] + inline.origin[0] + glyph.x,
									relative[1] + inline.origin[1] + line.baseline + glyph.y,
								],
								mask:         info.mask,
								text_snap:    info.text_snap,
								paint:        Rc::clone(&paint),
								paint_offset: [0.0; 2],
								effect:       gfx::GlyphEffect::default(),
							});
						snapshot.len += 1;
					}
				}
			}
		}
	}
	doc.fonts = fonts;
	snapshot
}

/// Whether text-field `root` is showing its placeholder.
fn showing_placeholder(doc: &Document, root: NodeId) -> bool {
	let n = doc.node(root);
	n.tag().is_some_and(Tag::is_text_field)
		&& n.input.value.is_empty()
		&& n.input.preedit.is_none()
		&& doc.attr(root, "placeholder").is_some()
}

/// Resolves paint data of span `si` (style, decorations propagated from
/// inline ancestors, inline opacity, `background-clip: text`) of paragraph
/// `inline` whose holder border box is at `holder`, snapped from `snap`.
fn resolve(
	doc: &Document,
	fonts: &mut text::FontSystem,
	root: NodeId,
	inline: &layout::InlineLayout,
	si: usize,
	holder: [f32; 2],
	g: &BoxGeom,
	snap: [f32; 2],
) -> SpanInfo {
	let span = inline.spans[si];
	let sn = doc.node(span);
	let style_of = if sn.is_text() {
		sn.parent.unwrap_or(root)
	} else {
		span
	};
	let own = &*doc.node(style_of).style.computed;
	let mut color = own.color(Property::Color);
	if span == root && showing_placeholder(doc, root) {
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
	let mut positional = false;
	let mut pad = None;
	let percent_base = doc.node(root).layout.width;
	let mut at = Some(style_of);
	while let Some(el) = at {
		let es = &*doc.node(el).style.computed;
		if pad.is_none() && el != root && !doc.node(el).layout.has_box {
			let top = es.px(Property::PaddingTop, percent_base)
				+ border_width(es, Property::BorderTopWidth, Property::BorderTopStyle);
			if top != 0.0 {
				pad = Some(top);
			}
		}
		if let Value::Keywords(lines) = es.get(Property::TextDecorationLine) {
			for k in lines.iter() {
				let c = es.color(Property::TextDecorationColor);
				match k {
					Keyword::Underline => underline = underline.or(Some(c)),
					Keyword::LineThrough => strike = strike.or(Some(c)),
					_ => {},
				}
			}
		}
		if clip_paint.is_none() && background::clips_to_text(es) {
			positional = true;
			clip_paint = if el == root {
				background::text_paint(es, g)
			} else if !doc.node(el).layout.has_box {
				inline.span_rects(el).next().and_then(|r| {
					let border = convert::rect4(r).translate(holder[0], holder[1]);
					let (widths, padding) = inline_insets(es, percent_base);
					background::text_paint(es, &inline_geom(es, border, widths, padding, snap))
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
	let metrics = if underline.is_some() || strike.is_some() {
		fonts.metrics(&style::text_style(own))
	} else {
		text::FontMetrics::default()
	};
	SpanInfo {
		ready: true,
		positional,
		paint,
		mask,
		text_snap: style::text_snap(own),
		hidden: convert::hidden(own),
		underline: underline.map(dim),
		strike: strike.map(dim),
		metrics,
		pad: pad.unwrap_or(0.0),
	}
}

/// The used width of a border side: `width` unless side style `style` is
/// `none` or `hidden`.
fn border_width(style: &ComputedStyle, width: Property, side: Property) -> f32 {
	if matches!(style.keyword(side), Some(Keyword::None | Keyword::Hidden) | None) {
		0.0
	} else {
		style.px(width, 0.0)
	}
}

/// Border widths and padding `[t, r, b, l]` of inline element `style`, its
/// percentages against `percent_base`.
fn inline_insets(style: &ComputedStyle, percent_base: f32) -> ([f32; 4], [f32; 4]) {
	(
		[
			border_width(style, Property::BorderTopWidth, Property::BorderTopStyle),
			border_width(style, Property::BorderRightWidth, Property::BorderRightStyle),
			border_width(style, Property::BorderBottomWidth, Property::BorderBottomStyle),
			border_width(style, Property::BorderLeftWidth, Property::BorderLeftStyle),
		],
		[
			style.px(Property::PaddingTop, percent_base),
			style.px(Property::PaddingRight, percent_base),
			style.px(Property::PaddingBottom, percent_base),
			style.px(Property::PaddingLeft, percent_base),
		],
	)
}

/// Box geometry of an inline fragment `border`, pixel-snapped from `at`,
/// with the element's border `widths` and `padding` ([`inline_insets`]).
fn inline_geom(
	style: &ComputedStyle,
	border: gfx::Rect,
	widths: [f32; 4],
	padding: [f32; 4],
	at: [f32; 2],
) -> BoxGeom {
	let border = geometry::snap_rect(border, at);
	BoxGeom { border, radii: convert::radii(style, border.w, border.h), widths, padding }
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
	info: &ParagraphInfo,
	bx: f32,
	by: f32,
	view: Option<gfx::Rect>,
) {
	let doc = e.doc;
	for decoration in &info.decorations {
		if e.capture_root.is_some_and(|capture| {
			!doc
				.inclusive_ancestors(decoration.node)
				.any(|id| id == capture)
		}) {
			continue;
		}
		for r in &info.rects[decoration.rects.clone()] {
			let border = r.translate(bx, by);
			if view.is_some_and(|v| emit::outside(&border.outset(decoration.spill), &v)) {
				continue;
			}
			let style = &*doc.node(decoration.node).style.computed;
			let geo = inline_geom(style, border, decoration.widths, decoration.padding, e.snap);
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
			|| showing_placeholder(doc, root)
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
		.var_color("--spelling-error-color")
		.unwrap_or(SPELLING_COLOR);
	let paint = gfx::Paint::Solid(color);
	let metrics = e.fonts.metrics(&style::text_style(style));
	let para = &inline.paragraph;
	let (dx, dy) = (bx + inline.origin[0], by + inline.origin[1]);
	// The paragraph shows the value with the preedit spliced in at the caret.
	let (caret, shift) = (n.input.caret, n.input.preedit.as_ref().map_or_default(|p| p.text.len()));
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
	let opacity = input::caret_opacity(doc, root);
	if opacity <= 0.0 {
		return;
	}
	let color = input::caret_color(style).fade(opacity);
	let (x, y, h) = para.caret(0, caret);
	let r = gfx::Rect::new(e.snap_x(dx + x), dy + y, 1.0, h);
	e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use super::*;

	#[test]
	fn css_reveal_scene_preserves_pixels_and_baked_glyph_cache() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.fonts
			.add_face(
				"Geist",
				&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/GeistVariable.ttf"),
				(100.0, 900.0),
				false,
			)
			.unwrap();
		doc.set_viewport(240.0, 64.0, 1.0);
		assert!(
			doc.add_sheet(
				"glyph-pixels.css",
				"body{margin:0}div{font-family:Geist;font-size:24px;color:black}
				.reveal{-stencil-text-effect:reveal;
				-stencil-text-offset:0 8px;-stencil-text-scale:.75 1.25;-stencil-text-blur:2px;
				animation:resolve 100ms linear both}
				@keyframes resolve{from{-stencil-progress:0}to{-stencil-progress:1}}"
			)
			.is_empty()
		);
		let node = doc.create(Tag::Div);
		doc.append(doc.body(), node);
		doc.set_text(node, "office e\u{301} שלום");
		let frame = |doc: &mut Document, renderer: &mut gfx::Renderer| {
			doc.flush();
			let scene = doc.scene(&gpu, renderer).clone();
			renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 240, 64, 1.0, Rgba::WHITE)
		};
		let plain = frame(&mut doc, &mut renderer);
		let white = stencil_color::Rgba8([255; 4]);
		assert!(plain.pixels.iter().any(|pixel| *pixel != white));
		doc.add_class(node, "reveal");
		let hidden = frame(&mut doc, &mut renderer);
		assert!(
			hidden.pixels.iter().all(|pixel| *pixel == white),
			"forced layout publishes zero-progress CSS reveal without advancing time"
		);
		let cache_identity = |doc: &Document| {
			let cache = doc.node(node).paint.inline.borrow();
			let paint = cache.paint.borrow();
			(cache.structure, paint[0].runs.as_ptr(), paint[0].glyphs.as_ptr())
		};
		let retained = cache_identity(&doc);
		let laid_out = doc.flush_times.laid_out;
		doc.seek_animations(50.0);
		let halfway = frame(&mut doc, &mut renderer);
		assert_ne!(halfway.pixels, hidden.pixels, "intermediate glyph effects paint visible ink");
		assert_ne!(halfway.pixels, plain.pixels, "intermediate geometry is not final text");
		assert_eq!(cache_identity(&doc), retained, "progress reuses the baked glyph path");
		assert_eq!(doc.flush_times.laid_out, laid_out);
		doc.seek_animations(100.0);
		let finished = frame(&mut doc, &mut renderer);
		assert_eq!(finished.pixels, plain.pixels, "identity reveal restores exact static pixels");
		assert_eq!(cache_identity(&doc), retained);
		doc.remove_class(node, "reveal");
		let cleared = frame(&mut doc, &mut renderer);
		assert_eq!(cleared.pixels, plain.pixels, "class removal restores ordinary glyph paint");
	}

	#[test]
	fn retained_text_paint_follows_its_current_glyph_effect_owner() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.fonts
			.add_face(
				"Geist",
				&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/GeistVariable.ttf"),
				(100.0, 900.0),
				false,
			)
			.unwrap();
		doc.set_viewport(240.0, 96.0, 1.0);
		assert!(
			doc.add_sheet(
				"glyph-owners.css",
				"body{margin:0}div{font-family:Geist;font-size:24px;color:black}"
			)
			.is_empty()
		);
		let (owner, other) = (doc.create(Tag::Div), doc.create(Tag::Div));
		let (wrapper, label) = (doc.create(Tag::Div), doc.create(Tag::Div));
		doc.append(doc.body(), owner);
		doc.append(doc.body(), other);
		doc.append(owner, wrapper);
		doc.append(wrapper, label);
		doc.set_text(label, "office");
		// An unrelated owner, so the first paint resolves the label's (none).
		doc.set_glyph_effects(other, &[gfx::GlyphEffect::default()]);
		let mut shows = |doc: &mut Document| {
			doc.flush();
			let scene = doc.scene(&gpu, &mut renderer).clone();
			let image = renderer.render_to_image(
				&gpu,
				&scene,
				&mut doc.glyph_source(),
				240,
				96,
				1.0,
				Rgba::WHITE,
			);
			image
				.pixels
				.iter()
				.any(|pixel| *pixel != stencil_color::Rgba8([255; 4]))
		};
		assert!(shows(&mut doc));
		doc.set_glyph_effects(owner, &[gfx::GlyphEffect { opacity: 0.0, ..Default::default() }; 8]);
		assert!(!shows(&mut doc), "a new owner hides text painted before it");
		// Moving an ancestor keeps the label's own retained paint.
		doc.append(other, wrapper);
		assert!(shows(&mut doc), "text moved out from under its owner shows");
		doc.append(owner, wrapper);
		assert!(!shows(&mut doc), "text moved back under its owner hides again");
		doc.set_glyph_effects(wrapper, &[gfx::GlyphEffect::default()]);
		assert!(shows(&mut doc), "a nearer owner overrides the outer one");
		// Reordering under the same parent changes no owner.
		let sibling = doc.create(Tag::Div);
		doc.insert_before(owner, sibling, Some(wrapper));
		doc.append(owner, wrapper);
		assert!(shows(&mut doc));
		doc.clear_glyph_effects(wrapper);
		assert!(!shows(&mut doc), "a removed nearer owner hands its text back to the outer one");
		doc.clear_glyph_effects(owner);
		assert!(shows(&mut doc), "a removed owner releases its text");
	}

	/// A hit test rebuilding a paragraph's bounds before the next paint
	/// leaves its retained paint for that paint to judge: a span restyled in
	/// between paints in its new color.
	#[test]
	fn retained_text_paint_resolves_again_after_a_hit_test_rebuilds_its_paragraph() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.set_viewport(200.0, 40.0, 1.0);
		let errors = doc.add_sheet("t.css", "body{margin:0;font:14px/20px sans-serif;color:black}");
		assert!(errors.is_empty(), "{errors:?}");
		let para = doc.create(Tag::Div);
		doc.append(doc.body(), para);
		let span = doc.create(Tag::Span);
		doc.append(para, span);
		doc.append_text(span, "hover");
		doc.update(0.0);
		doc.scene(&gpu, &mut renderer);
		doc.style(span).text(Property::Color, "#f00");
		doc.flush();
		let _ = hit_span(&doc, para, 0.0, 0.0, [4.0, 10.0]);
		doc.update(16.0);
		doc.scene(&gpu, &mut renderer);
		let red = gfx::Paint::Solid(doc.node(span).style.computed.color(Property::Color));
		assert!(
			format!("{:?}", doc.paint.scene).contains(&format!("{red:?}")),
			"the restyled span paints in its new color"
		);
	}
}
