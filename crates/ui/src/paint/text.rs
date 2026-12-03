//! Inline content: inline element decorations (backgrounds, inset shadows,
//! borders per fragment), `::selection` highlights, glyph runs with
//! `color` / `background-clip: text`, text decorations (underlines skip
//! descender ink under `text-decoration-skip-ink: auto`, the initial value,
//! and run straight through under `none`; inherited), and text-field
//! highlights (a field behavior's ranges, in their `::highlight()`), spelling
//! marks (in `::spelling-error`),
//! carets and IME underlines. Paragraphs, decoration fragments and glyph runs
//! wholly outside the clip bounds are culled (see [`emit`]).
//!
//! What paints a paragraph is retained across builds while its content,
//! styles and layout stay ([`ParagraphPaint`]): each span's resolved paint
//! and each glyph run's atlas keys and device-snapped positions. A build
//! re-emits those by copy, recomputing only what moved: glyph keys and x
//! when the paragraph moves horizontally (or the raster scale or
//! translation changes), glyph y when it moves vertically. A paragraph
//! painted whole is emitted again from the list of its runs as painted
//! ([`Replay`]), without a walk of its lines, also where it moved up or down
//! by whole pixels: its baked glyphs move with it.

use std::{
	cell::{Ref, RefCell},
	cmp::Ordering,
	ops::Range,
	rc::Rc,
};

use smallvec::SmallVec;
use stencil_color::Rgba;
use stencil_hash::{HashMap, HashSet};
use stencil_math::Vec2;

use super::{
	background, convert,
	emit::{self, Emitter},
	geometry::{self, BoxGeom},
	look::Look,
};
use crate::{
	ComputedStyle, Document, InlinePaintCx, NodeId, SpanMemo, Tag,
	css::{Keyword, Property, Value},
	extension, gfx,
	glyphs::{CapturedGlyph, GlyphCluster, GlyphSnapshot},
	input, layout, style, text,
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
	/// Least top and most bottom over every line box: the bounds hold each
	/// whole box, so they hold the selection highlights painted inside them
	/// too.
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
	widths:  gfx::Insets,
	padding: gfx::Insets,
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
	/// Per span, what the reaching extensions memoized for it
	/// ([`crate::ElementExtension::run_effects`]). Kept when the rest resets:
	/// each memo checks the span it was taken for.
	memos:      Vec<SpanMemo>,
	/// Resolved spans whose paint depends on where the paragraph lies
	/// (`background-clip: text`): resolved again at every paint.
	positional: Vec<u32>,
	/// Index in `runs` of each line's first glyph run.
	line_runs:  Vec<u32>,
	/// Per glyph run of the paragraph, line by line.
	runs:       Vec<RunPaint>,
	/// Glyph instances of the baked runs, each run's contiguous.
	glyphs:     Vec<gfx::GlyphInstance>,
	/// Reused only by extensions' run effects; the static path never fills
	/// it.
	effects:    Vec<gfx::GlyphEffect>,
	/// The glyph runs as the last paint emitted them, when it emitted the
	/// paragraph whole.
	replay:     Replay,
}

/// One glyph run as a paint emitted it ([`Replay::emits`]).
#[derive(Clone, Copy, Debug)]
struct Emit {
	/// Its [`RunPaint`] in [`ParagraphPaint::runs`].
	run:    u32,
	/// How many glyphs it has.
	len:    u32,
	/// Its span.
	span:   u32,
	/// Whether it joined the glyph command emitted before it.
	joined: bool,
	/// Its line in the retained layout.
	line:   u32,
	/// Where the top of its span's inline box (the baseline less
	/// [`SpanInfo::pad`]) landed in the scene ([`inline_top`]) when its
	/// glyphs' y were baked.
	top:    f32,
}

/// Raster and vertical snapping parameters a [`Replay`] is valid for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReplayAt {
	dx:     u32,
	scale:  u32,
	ox:     u32,
	oy:     u32,
	snap_y: u32,
}

/// The glyph commands of a paragraph the last paint emitted whole: every
/// line, no run culled, none shaped by a capture, a field's highlights or a
/// reaching extension, no span painted by where the paragraph lies.
///
/// [`ParagraphPaint::emit_whole`] emits them again without walking the
/// paragraph's lines, where a walk would emit the same. They hold while the
/// paragraph's retained paint does ([`ParagraphPaint::prepare`] drops them
/// with it) at the raster and snapping origin `at` names. Vertical scrolling
/// can keep the runs and glyph keys, re-snapping only the y coordinates.
#[derive(Clone, Debug, Default)]
struct Replay {
	/// The raster scale, raster offsets and vertical snapping origin the
	/// last whole paint was emitted at; `None` while there is nothing to emit
	/// again.
	at:    Option<ReplayAt>,
	/// Paragraph vertical origin `dy` at which `Emit::top` was last checked.
	dy:    f32,
	/// The runs in paint order.
	emits: Vec<Emit>,
	/// The bounds of the runs' line boxes from the paragraph's origin: while
	/// they lie inside the clips' bounds no run is culled.
	ink:   gfx::Rect,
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
	/// Bits of the snapped inline-box top, span top padding, raster scale
	/// and raster y offset the y were computed with.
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
		self.memos.resize(inline.spans.len(), SpanMemo::default());
		self.positional.clear();
		self.line_runs.clear();
		self.runs.clear();
		self.glyphs.clear();
		self.replay.at = None;
		for line in &inline.paragraph.lines {
			self.line_runs.push(self.runs.len() as u32);
			self
				.runs
				.resize(self.runs.len() + line.runs.len(), RunPaint::UNBAKED);
		}
		self.ready = true;
	}

	/// Replays a whole paragraph while its x coordinates and raster are
	/// unchanged. A vertical move re-snaps glyph heights exactly as a fresh
	/// paint would, without revisiting run culling, styling or glyph keys.
	fn emit_whole(
		&mut self,
		e: &mut Emitter<'_>,
		inline: &layout::InlineLayout,
		delta: gfx::Vec2,
		view: Option<gfx::Rect>,
	) -> bool {
		let (dx, dy) = (delta.x, delta.y);
		let Self { spans, positional, line_runs, runs, glyphs, replay, .. } = self;
		let (scale, off, snap) = (e.scale, e.offset, e.snap);
		let (ox, oy) = (off.x, off.y);
		let at = ReplayAt {
			dx:     dx.to_bits(),
			scale:  scale.to_bits(),
			ox:     ox.to_bits(),
			oy:     oy.to_bits(),
			snap_y: snap[1].to_bits(),
		};
		if replay.at != Some(at) || !positional.is_empty() {
			return false;
		}
		let ink = replay.ink;
		let shows_whole = view.is_none_or(|v| {
			v.x <= dx + ink.x
				&& dx + ink.right() <= v.right()
				&& v.y <= dy + ink.y
				&& dy + ink.bottom() <= v.bottom()
		});
		if !shows_whole {
			return false;
		}
		let moved = dy != replay.dy;
		for emit in &mut replay.emits {
			let info = &spans[emit.span as usize];
			let Some(paint) = &info.paint else {
				continue;
			};
			let at = emit.run as usize;
			let bake = &mut runs[at];
			let out = &mut glyphs[bake.start as usize..][..emit.len as usize];
			if moved {
				let line = emit.line as usize;
				let layout = &inline.paragraph.lines[line];
				let top = inline_top(dy + layout.baseline, info.pad, snap[1], e.doc.scale);
				let key = [top.to_bits(), info.pad.to_bits(), scale.to_bits(), oy.to_bits()];
				if bake.y != Some(key) {
					let base = top + info.pad;
					let run = &layout.runs[at - line_runs[line] as usize];
					for (out, glyph) in out.iter_mut().zip(&run.glyphs) {
						out.y = e.snap_y(base + glyph.y);
					}
					bake.y = Some(key);
				}
				emit.top = top;
			}
			if emit.joined {
				e.scene.extend_glyphs(out, paint);
			} else {
				e.scene.glyphs(out, paint);
			}
			let run = layout_run(inline, line_runs, emit.line, at);
			line_decorations(e, info, run, dx, emit.top + info.pad);
		}
		replay.dy = dy;
		true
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
			top = top.min(line.y.min(line.y + line.height));
			bottom = bottom.max(line.y.max(line.y + line.height));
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
			let edges = padding.vertical() + widths.vertical();
			let spill = Look::of_node(en).spill as f32;
			grow = grow.max(edges + spill + reach(style.font_size()));
			let start = self.rects.len();
			self.rects.extend(inline.span_rects(el));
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

	/// Whether the paragraph at vertical origin `y` may paint inside `view`:
	/// some line box, and so any selection highlight inside it, intersects
	/// the view.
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
	let cell = n.paint.inline.get_or_init(Box::default);
	let generation = Some(n.paint.generation);
	let structure = (!doc.styles.dirty && !doc.layout.dirty).then(|| doc.structure_generation());
	let holds = |(g, s): (Option<u64>, Option<u64>)| {
		(painting && g == generation) || (structure.is_some() && s == structure)
	};
	let cached = cell.borrow();
	let current = holds((cached.generation, cached.structure));
	let baked = !painting || holds(cached.painted);
	if current && baked {
		return cached;
	}
	drop(cached);
	let mut cached = cell.borrow_mut();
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
	cell.borrow()
}

/// Diameter of a spelling mark's dots (CSS px).
const SPELLING_DOT: f32 = 2.0;
/// Distance between the starts of consecutive spelling dots (CSS px).
const SPELLING_PITCH: f32 = 3.0;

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
	/// `text-decoration-skip-ink: auto`: the underline skips descenders.
	skip_ink:   bool,
	/// Line-through color, if struck.
	strike:     Option<Rgba>,
	/// Metrics of the span's primary font when underlined or struck.
	metrics:    text::FontMetrics,
	/// Padding-top + border-top of the innermost padded inline box around
	/// the span, whose snapped top its glyphs follow ([`inline_top`]).
	pad:        f32,
}

/// Paints the inline content of IFC root `root` whose border box is at
/// `origin` (`g` is its box geometry), culling what lies wholly outside
/// `view` (clip bounds in the same space).
pub fn paint_inline(
	e: &mut Emitter<'_>,
	root: NodeId,
	origin: stencil_math::Vec2,
	g: &BoxGeom,
	view: Option<gfx::Rect>,
) {
	let doc = e.doc;
	let n = doc.node(root);
	let is_field = n.tag().is_some_and(Tag::is_text_field);
	// An input scrolls its line by `scroll_x`; a textarea is a scroll
	// container.
	let scroll = n.painted_scroll(doc.scale);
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
	if doc.extensions.reach() != 0 {
		extension::paint_inline(&mut InlinePaintCx {
			scene: &mut *e.scene,
			fonts: &mut *e.fonts,
			doc,
			root,
			origin: gfx::Vec2::new(bx, by),
			scale: e.scale,
			offset: e.offset,
			now: e.now,
			capture_root: e.capture_root,
		});
	}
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
/// [`ParagraphInfo::shows`] in it. The bounds hold every line box, so they
/// cover the selection highlights inside them.
pub fn may_paint(
	e: &Emitter<'_>,
	root: NodeId,
	origin: stencil_math::Vec2,
	view: gfx::Rect,
) -> bool {
	if extension::affects_subtree(e.doc, root) {
		return true;
	}
	let doc = e.doc;
	let n = doc.node(root);
	let by = origin[1] - n.painted_scroll(doc.scale)[1];
	let cache = prepared(doc, root, true);
	n.layout
		.inline
		.iter()
		.chain(&n.layout.anonymous)
		.zip(&cache.paragraphs)
		.any(|(inline, info)| info.shows(by + inline.origin[1], view))
}

/// Vertical extent `[top, bottom]` the inline content of IFC root `root` may
/// paint over, relative to its border box before its own scroll offset: the
/// union of its paragraphs' [`ParagraphInfo::shows`] bounds, which hold
/// every line box and so the selection highlights inside them. Empty
/// (`top > bottom`) without lines, infinite when some bound is not finite.
pub fn extent(doc: &Document, root: NodeId) -> [f32; 2] {
	if extension::affects_subtree(doc, root) {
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
pub fn hit_span(doc: &Document, root: NodeId, bx: f32, by: f32, p: gfx::Vec2) -> Option<NodeId> {
	let n = doc.node(root);
	let cache = prepared(doc, root, false);
	let probe = gfx::Rect::new(p.x, p.y, 0.01, 0.01);
	// Each text span's fragment on the current line.
	let mut boxes: SmallVec<[(u32, gfx::Rect); 32]> = SmallVec::new();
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
		let (ox, oy) = (inline.origin.x, inline.origin.y);
		let mut best: Option<u32> = None;
		for line in info.lines(para, dy, Some(probe)) {
			boxes.clear();
			for (span, r) in para.stop_boxes(line) {
				let text = inline
					.spans
					.get(span as usize)
					.is_some_and(|&s| s != root && doc.node(s).is_text());
				if !text {
					continue;
				}
				match boxes.iter_mut().rfind(|(s, _)| *s == span) {
					Some((_, cur)) => *cur = cur.union(&r),
					None => boxes.push((span, r)),
				}
			}
			for &(span, r) in &boxes {
				let r = r.translate(ox, oy).translate(bx, by);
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
/// what lies wholly outside `view`: the paragraph (its selection highlights
/// are in its line boxes), decoration fragments and glyph runs.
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
	let affected = extension::affects_subtree(e.doc, root);
	let view = view.filter(|_| !affected);
	let dx = bx + inline.origin[0];
	let dy = by + inline.origin[1];
	if let Some(v) = view
		&& !info.shows(dy, v)
	{
		e.mark_culled();
		return;
	}
	baked.prepare(inline);
	decorate_inline(e, info, bx, by, view);
	let doc = e.doc;
	let atoms = FieldAtoms::of(doc, root);
	if e
		.capture_root
		.is_none_or(|capture| e.doc.inclusive_ancestors(root).any(|id| id == capture))
	{
		if let Some(atoms) = &atoms {
			atoms.backgrounds(e, para, dx, dy);
		}
		selections(e, root, inline, dx, dy);
	}
	let lines = info.lines(para, dy, view);
	let all_lines = lines == (0..para.lines.len());
	if !all_lines {
		e.mark_culled();
	}
	// Every run paints as baked whatever the paint: no line or run is left
	// to cull, and no capture, field highlight or reaching extension (whose
	// run effects come with `affects_subtree`) picks or reshapes runs.
	let plain = all_lines && !affected && atoms.is_none() && e.capture_root.is_none();
	if plain && baked.emit_whole(e, inline, gfx::Vec2::new(dx, dy), view) {
		return;
	}
	let (scale, off, snap) = (e.scale, e.offset, e.snap);
	let (ox, oy) = (off.x, off.y);
	let x_at = [dx.to_bits(), scale.to_bits(), ox.to_bits()];
	let ParagraphPaint {
		spans, memos, positional, line_runs, runs, glyphs, effects, replay, ..
	} = baked;
	replay.at = None;
	replay.emits.clear();
	// Whether the walk emits the paragraph whole, for the next paint to
	// emit again ([`Replay`]), and the bounds of what it emits.
	let mut whole = plain;
	let mut ink: Option<gfx::Rect> = None;
	for li in lines {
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
					e.mark_culled();
					whole = false;
					continue;
				}
			}
			if !spans[si].ready {
				spans[si] = resolve(doc, e.fonts, root, inline, si, gfx::Vec2::new(bx, by), g, snap);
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
			let top = inline_top(exact, info.pad, snap[1], e.doc.scale);
			let base = top + info.pad;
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
			let y_key = [top.to_bits(), info.pad.to_bits(), scale.to_bits(), oy.to_bits()];
			if bake.y != Some(y_key) {
				for (out, glyph) in out.iter_mut().zip(&run.glyphs) {
					out.y = e.snap_y(base + glyph.y);
				}
				bake.y = Some(y_key);
			}
			if extension::run_effects(
				doc,
				root,
				inline.spans[si],
				&mut memos[si],
				run,
				inline.origin,
				line.baseline,
				effects,
			) {
				e.scene.glyphs_effects(out, effects, paint);
				joined = false;
				whole = false;
			} else if let Some(atoms) = &atoms {
				// The run splits where atoms start and end, each part in its paint.
				let mut at = 0;
				while at < out.len() {
					let atom = atoms.at(run.glyphs[at].cluster);
					let end = (at + 1..out.len())
						.find(|&i| atoms.at(run.glyphs[i].cluster) != atom)
						.unwrap_or(out.len());
					let part = atom.and_then(|i| atoms.looks[i].0.as_ref());
					e.scene.glyphs(&out[at..end], part.unwrap_or(paint));
					at = end;
				}
				joined = false;
			} else {
				if whole {
					replay.emits.push(Emit {
						run: (first + ri) as u32,
						len: run.glyphs.len() as u32,
						span: run.span,
						joined,
						line: li as u32,
						top,
					});
					let box_ = gfx::Rect::new(run.x, line.y, run.width, line.height);
					ink = Some(ink.map_or(box_, |i| i.union(&box_)));
				}
				if joined {
					e.scene.extend_glyphs(out, paint);
				} else {
					e.scene.glyphs(out, paint);
				}
				joined = true;
			}
			if line_decorations(e, info, run, dx, base) {
				joined = false;
			}
		}
	}
	if whole && positional.is_empty() {
		replay.at = Some(ReplayAt {
			dx:     dx.to_bits(),
			scale:  scale.to_bits(),
			ox:     ox.to_bits(),
			oy:     oy.to_bits(),
			snap_y: snap[1].to_bits(),
		});
		replay.dy = dy;
		replay.ink = ink.unwrap_or_default();
	}
}

/// Glyph run `at` (of all the paragraph's runs, in line order) of line
/// `line` of `inline`, `line_runs` the index of each line's first run.
fn layout_run<'a>(
	inline: &'a layout::InlineLayout,
	line_runs: &[u32],
	line: u32,
	at: usize,
) -> &'a text::GlyphRun {
	let line = line as usize;
	&inline.paragraph.lines[line].runs[at - line_runs[line] as usize]
}

/// Where the top of a span's inline box, the baseline `exact` less the
/// box's top padding and border `pad`, lands in the scene: its glyphs paint
/// `pad` below it, their y then snapped to device pixels
/// ([`Emitter::snap_y`]). A padded inline box's top snaps to whole device px
/// from the snapping origin `origin` like its background, which its text keeps
/// its place in. Any other text keeps its exact baseline and snaps to device
/// pixels alone, as Blink rounds a text fragment's top to the layout unit (a
/// device pixel): never further than half a device pixel from where layout
/// put it.
fn inline_top(exact: f32, pad: f32, origin: f32, scale: f32) -> f32 {
	if pad > 0.0 {
		geometry::snap_from(exact - pad, origin, scale)
	} else {
		exact
	}
}

/// Paints the underline and line-through of glyph `run` of the span `info`
/// describes, the paragraph's left edge at scene `dx` and the baseline at
/// `base`; whether the span has either. Under `text-decoration-skip-ink:
/// auto` the underline leaves gaps where glyph ink crosses it, a thickness
/// of clearance either side ([`underline_gaps`]).
fn line_decorations(
	e: &mut Emitter<'_>,
	info: &SpanInfo,
	run: &text::GlyphRun,
	dx: f32,
	base: f32,
) -> bool {
	if info.underline.is_none() && info.strike.is_none() {
		return false;
	}
	let scale = e.scale;
	let metrics = &info.metrics;
	let thickness = emit::snap(metrics.underline_thickness.max(1.0 / scale), scale).max(1.0 / scale);
	let (x, width) = (dx + run.x, run.width);
	if let Some(color) = info.underline {
		let y = e.snap_y(base + metrics.underline_offset);
		let paint = gfx::Paint::Solid(color);
		if info.skip_ink {
			let (top, bottom) = (y - base, y - base + thickness);
			let mut from = x;
			for (gap_start, gap_end) in underline_gaps(e.fonts, run, dx, top, bottom, thickness) {
				if gap_start > from {
					e.scene.fill(
						gfx::Rect::new(from, y, gap_start - from, thickness),
						gfx::Radii::ZERO,
						&paint,
					);
				}
				from = from.max(gap_end);
			}
			if x + width > from {
				e.scene.fill(
					gfx::Rect::new(from, y, x + width - from, thickness),
					gfx::Radii::ZERO,
					&paint,
				);
			}
		} else {
			e.scene
				.fill(gfx::Rect::new(x, y, width, thickness), gfx::Radii::ZERO, &paint);
		}
	}
	if let Some(color) = info.strike {
		let y = e.snap_y(base - metrics.x_height * 0.5 - thickness * 0.5);
		let r = gfx::Rect::new(x, y, width, thickness);
		e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
	}
	true
}

/// Where an underline from `top` to `bottom` (px below the baseline) skips
/// the ink of `run`'s glyphs (`text-decoration-skip-ink: auto`): each
/// glyph's ink across the band, widened by `clearance` either side, in
/// scene x (the paragraph's left edge at `dx`), sorted and merged.
fn underline_gaps(
	fonts: &mut text::FontSystem,
	run: &text::GlyphRun,
	dx: f32,
	top: f32,
	bottom: f32,
	clearance: f32,
) -> SmallVec<[(f32, f32); 8]> {
	let mut gaps: SmallVec<[(f32, f32); 8]> = SmallVec::new();
	if run.size <= 0.0 {
		return gaps;
	}
	for glyph in &run.glyphs {
		let (band_top, band_bottom) = ((top - glyph.y) / run.size, (bottom - glyph.y) / run.size);
		if let Some((left, right)) = fonts.ink_across(run.font, glyph.glyph, band_top, band_bottom) {
			let pen = dx + glyph.x;
			gaps.push((pen + left * run.size - clearance, pen + right * run.size + clearance));
		}
	}
	gaps.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
	let mut merged: SmallVec<[(f32, f32); 8]> = SmallVec::new();
	for (start, end) in gaps {
		match merged.last_mut() {
			Some(last) if start <= last.1 => last.1 = last.1.max(end),
			_ => merged.push((start, end)),
		}
	}
	merged
}

/// The highlighted ranges of a text field
/// ([`input::FieldBehavior::highlights`]) as its glyphs paint them: each in its
/// custom highlight's `::highlight()` style.
struct FieldAtoms<'a> {
	/// The ranges, in value order.
	atoms: &'a [input::FieldHighlight],
	/// Where the preedit is spliced into the shown text, and its length.
	caret: usize,
	shift: usize,
	/// Per atom: its glyph paint (`None`: the text's own) and background.
	looks: SmallVec<[(Option<gfx::Paint>, Rgba); 2]>,
}

impl<'a> FieldAtoms<'a> {
	/// Text field `root`'s atoms; `None` when it has none or no highlight
	/// style of theirs changes how they paint.
	fn of(doc: &'a Document, root: NodeId) -> Option<Self> {
		let n = doc.node(root);
		if !n.tag().is_some_and(Tag::is_text_field) || n.style.highlights.is_empty() {
			return None;
		}
		let atoms = doc.field_highlights(root);
		let looks: SmallVec<[(Option<gfx::Paint>, Rgba); 2]> = atoms
			.iter()
			.map(|atom| {
				let Some((_, style)) = n
					.style
					.highlights
					.iter()
					.find(|(h, _)| *h == atom.highlight)
				else {
					return (None, Rgba::TRANSPARENT);
				};
				let color = match style.get(Property::Color) {
					Value::Color(c) => Some(gfx::Paint::Solid(*c)),
					_ => None,
				};
				(color, style.color(Property::BackgroundColor))
			})
			.collect();
		if looks
			.iter()
			.all(|(paint, back)| paint.is_none() && back.a() <= 0.0)
		{
			return None;
		}
		Some(Self {
			atoms,
			caret: n.input.field().caret,
			shift: n
				.input
				.field()
				.preedit
				.as_ref()
				.map_or_default(|p| p.text.len()),
			looks,
		})
	}

	/// The atom whose glyph cluster sits at shown byte offset `cluster`, if
	/// any (the preedit is no atom's).
	fn at(&self, cluster: u32) -> Option<usize> {
		let at = cluster as usize;
		let at = if at >= self.caret + self.shift {
			at - self.shift
		} else if at >= self.caret && self.shift > 0 {
			return None;
		} else {
			at
		};
		self.atoms.iter().position(|a| a.range.contains(&at))
	}

	/// Paints the highlight backgrounds of the atoms, under the selection's,
	/// with the paragraph at `(dx, dy)`.
	fn backgrounds(&self, e: &mut Emitter<'_>, para: &text::Paragraph, dx: f32, dy: f32) {
		let display = |at: usize| if at > self.caret { at + self.shift } else { at };
		for (atom, &(_, back)) in self.atoms.iter().zip(&self.looks) {
			if back.a() <= 0.0 {
				continue;
			}
			let (from, to) = (display(atom.range.start), display(atom.range.end));
			for r in para.selection_rects((0, from), (0, to)) {
				e.scene
					.fill(r.translate(dx, dy), gfx::Radii::ZERO, &gfx::Paint::Solid(back));
			}
		}
	}
}

/// [`Document::capture_glyphs`].
pub fn capture_glyphs(doc: &mut Document, target: NodeId) -> GlyphSnapshot {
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
	let mut seen = HashSet::default();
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
		GlyphSnapshot { anchor, clusters: Vec::new(), lookup: HashMap::default(), len: 0 };
	let mut fonts = std::mem::take(&mut doc.fonts);
	for holder in holders {
		let relative = doc.relative_origin(holder, anchor);
		let geom = BoxGeom::of(doc, holder, relative, stencil_math::Vec2::ZERO, doc.scale);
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
						stencil_math::Vec2::ZERO,
					);
					if info.hidden {
						continue;
					}
					let Some(paint) = info.paint else {
						continue;
					};
					let paint = Rc::new(paint);
					// A secret field's glyphs are masks, one per character.
					let secret = doc.is_secret(span);
					let source = match &doc.node(span).kind {
						crate::NodeKind::Text(value) => value.as_str(),
						_ if doc.node(span).tag().is_some_and(Tag::is_text_field) => {
							doc.node(span).input.field().value.as_str()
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
							snapshot.clusters.push(GlyphCluster {
								node:   span,
								source: start..end,
								text:   if secret {
									crate::a11y::text::MASK.to_string()
								} else {
									source.get(start..end).unwrap_or("").to_owned()
								},
								first:  snapshot.len,
								glyphs: Vec::new(),
							});
							ci
						};
						snapshot.clusters[ci].glyphs.push(CapturedGlyph {
							glyph:        *glyph,
							font:         run.font,
							size:         run.size,
							at:           stencil_math::Vec2::new(
								relative.x + inline.origin[0] + glyph.x,
								relative.y + inline.origin[1] + line.baseline + glyph.y,
							),
							mask:         info.mask,
							text_snap:    info.text_snap,
							paint:        Rc::clone(&paint),
							paint_offset: stencil_math::Vec2::ZERO,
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
		&& n.input.field().value.is_empty()
		&& n.input.field().preedit.is_none()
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
	holder: gfx::Vec2,
	g: &BoxGeom,
	snap: stencil_math::Vec2,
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
					let border = r + holder;
					let (widths, padding) = inline_insets(es, percent_base);
					background::text_paint(
						es,
						&inline_geom(es, border, widths, padding, snap, doc.scale),
					)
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
		skip_ink: own.keyword(Property::TextDecorationSkipInk) != Some(Keyword::None),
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
fn inline_insets(style: &ComputedStyle, percent_base: f32) -> (gfx::Insets, gfx::Insets) {
	(
		gfx::Insets::new(
			border_width(style, Property::BorderTopWidth, Property::BorderTopStyle),
			border_width(style, Property::BorderRightWidth, Property::BorderRightStyle),
			border_width(style, Property::BorderBottomWidth, Property::BorderBottomStyle),
			border_width(style, Property::BorderLeftWidth, Property::BorderLeftStyle),
		),
		gfx::Insets::new(
			style.px(Property::PaddingTop, percent_base),
			style.px(Property::PaddingRight, percent_base),
			style.px(Property::PaddingBottom, percent_base),
			style.px(Property::PaddingLeft, percent_base),
		),
	)
}

/// Box geometry of an inline fragment `border`, pixel-snapped from `at`,
/// with the element's border `widths` and `padding` ([`inline_insets`]).
fn inline_geom(
	style: &ComputedStyle,
	border: gfx::Rect,
	widths: gfx::Insets,
	padding: gfx::Insets,
	at: stencil_math::Vec2,
	scale: f32,
) -> BoxGeom {
	let border = geometry::snap_rect(border, at, scale);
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
				e.mark_culled();
				continue;
			}
			let style = &*doc.node(decoration.node).style.computed;
			let geo =
				inline_geom(style, border, decoration.widths, decoration.padding, e.snap, e.doc.scale);
			emit::paint_decorations(e, decoration.node, style, &geo, true);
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
		let field = n.input.field();
		// The host's text interaction draws the selection of a field it
		// edits.
		if doc.input.focused != Some(root)
			|| field.anchor == field.caret
			|| showing_placeholder(doc, root)
			|| doc.host_interacts(root)
		{
			return;
		}
		let color = selection_color(e, root);
		for r in para.selection_rects((0, field.anchor), (0, field.caret)) {
			e.scene
				.fill(r.translate(dx, dy), gfx::Radii::ZERO, &gfx::Paint::Solid(color));
		}
		return;
	}
	let Some(bounds) = e.selection.as_ref() else {
		return;
	};
	let (start, end) = bounds.ends();
	let single = (start.node == end.node).then_some(start.node);
	if single.is_none() && bounds.excludes_subtree(doc, root) {
		return;
	}
	for (i, &span) in inline.spans.iter().enumerate() {
		if single.is_some_and(|node| node != span) {
			continue;
		}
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
			e.scene
				.fill(r.translate(dx, dy), gfx::Radii::ZERO, &gfx::Paint::Solid(color));
		}
	}
}

/// Paints the misspelled words of text field `root`
/// ([`input::spelling`]): a row of dots under each, just below the baseline
/// (kept inside the line box), in the `text-decoration-color` of its
/// `::spelling-error`.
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
	let color = n
		.style
		.spelling_error
		.as_ref()
		.map_or(input::spelling::MARK_COLOR, |s| s.color(Property::TextDecorationColor));
	let paint = gfx::Paint::Solid(color);
	let metrics = e.fonts.metrics(&style::text_style(style));
	let para = &inline.paragraph;
	let (dx, dy) = (bx + inline.origin[0], by + inline.origin[1]);
	// The paragraph shows the value with the preedit spliced in at the caret.
	let field = n.input.field();
	let (caret, shift) = (field.caret, field.preedit.as_ref().map_or_default(|p| p.text.len()));
	let display = |at: usize| if at > caret { at + shift } else { at };
	for range in ranges {
		for r in para.selection_rects((0, display(range.start)), (0, display(range.end))) {
			let mid = r.center().y;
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
			let count = ((r.w + SPELLING_PITCH - SPELLING_DOT) / SPELLING_PITCH)
				.floor()
				.max(1.0);
			let span = (count - 1.0).mul_add(SPELLING_PITCH, SPELLING_DOT);
			let start = dx + r.x + (r.w - span) * 0.5;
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

/// Paints the caret (blinking) and IME underline of a focused text field. A
/// caret that changes with time paints in a layer of the document's caret
/// slot ([`super::PaintState::caret_slot`]): its blink and fade steps push
/// the slot's opacity instead of recording the field again.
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
	let field = n.input.field();
	let mut caret = field.caret;
	if let Some(p) = &field.preedit {
		let end = field.caret + p.text.len();
		for r in para.selection_rects((0, field.caret), (0, end)) {
			let r = r.translate(dx, dy);
			let line = gfx::Rect::new(r.x, e.snap_y(r.bottom() - 2.0), r.w, 1.0);
			e.scene
				.fill(line, gfx::Radii::ZERO, &gfx::Paint::Solid(text_color));
		}
		caret += p.cursor.map_or(p.text.len(), |c| c.1);
	}
	let Some((opacity, blinks)) = input::caret_paint(doc, root) else {
		doc.paint.caret_painted(root, false);
		return;
	};
	let slot = doc.paint.caret_slot().filter(|_| blinks);
	doc.paint.caret_painted(root, slot.is_some());
	let color = input::caret_color(style);
	let (x, y, h) = para.caret(0, caret);
	let r = gfx::Rect::new(e.snap_x(dx + x), dy + y, 1.0, h);
	let Some(slot) = slot else {
		if opacity > 0.0 {
			e.scene
				.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color.fade(opacity)));
		}
		return;
	};
	// On the texel grid of the layer around it, so it copies 1:1.
	let mut layer = gfx::Layer::new(r.outset(1.0));
	layer.opacity = opacity;
	layer.slot = Some(slot);
	layer.raster_scale = Some(e.scale);
	layer.raster_offset = Some(Vec2::from(e.offset.to_array()));
	e.scene.push_layer(layer);
	e.scene.fill(r, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
	e.scene.pop_layer();
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A blinking caret's steps push its slot's opacity: no recording or
	/// emit, and each frame renders like a full paint of the same moment.
	#[test]
	fn a_blinking_caret_steps_through_its_slot_without_a_record() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.set_viewport(120.0, 40.0, 1.0);
		let errors = doc.add_sheet("t.css", "body{margin:0;font:14px/20px sans-serif}");
		assert!(errors.is_empty(), "{errors:?}");
		let pane = doc.create(Tag::Div);
		doc.append(doc.body(), pane);
		let field = doc.create(Tag::Input);
		doc.append(pane, field);
		doc.set_retention(pane, crate::Retention::FRAGMENT);
		doc.focus(field);
		let render = |doc: &mut Document, renderer: &mut gfx::Renderer| {
			let (scene, glyphs) = doc.last_frame();
			renderer.render_to_image(&gpu, scene, glyphs, 120, 40, 1.0, Rgba::WHITE)
		};
		doc.update(0.0);
		doc.scene(&gpu, &mut renderer);
		let shown = render(&mut doc, &mut renderer);
		let mut kept = doc.fragment(pane).expect("the pane is recorded");
		doc.paint_counts = Default::default();
		for (t, on) in [(500.0, false), (1000.0, true), (1500.0, false)] {
			doc.update(t);
			assert!(doc.paint.flagged.is_empty(), "t={t}: the blink flags nothing");
			doc.scene(&gpu, &mut renderer);
			let counts = std::mem::take(&mut doc.paint_counts);
			assert_eq!((counts.recorded, counts.reused), (0, 0), "t={t}: nothing is emitted");
			let now = doc.fragment(pane).expect("still recorded");
			assert!(std::sync::Arc::ptr_eq(&kept, &now), "t={t}: the recording is kept");
			let slotted = render(&mut doc, &mut renderer);
			assert_eq!(slotted.pixels == shown.pixels, on, "t={t}: the caret shows {on}");
			doc.mark_repaint(field);
			doc.scene(&gpu, &mut renderer);
			let full = render(&mut doc, &mut renderer);
			assert_eq!(slotted.pixels, full.pixels, "t={t}: as a full paint of the moment");
			kept = doc.fragment(pane).expect("recorded again");
			doc.paint_counts = Default::default();
		}
	}

	/// Text whose baseline lands between CSS px paints on the device pixel
	/// nearest it, not up to half a CSS px off: at 2x, capitals trimmed to
	/// `cap alphabetic` end their ink within a device pixel's half of the
	/// trimmed box's bottom (the baseline) at every fraction of a px.
	#[test]
	fn text_baselines_snap_to_device_pixels() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		for top in [10.0, 10.2, 10.4, 10.6, 10.8] {
			let mut doc = Document::new();
			doc.set_viewport(80.0, 50.0, 2.0);
			let errors = doc.add_sheet(
				"t.css",
				&format!(
					"body{{margin:0;font:20px/20px sans-serif;color:black}}
					.t{{position:absolute;left:4px;top:{top}px;text-box:trim-both cap alphabetic}}"
				),
			);
			assert!(errors.is_empty(), "{errors:?}");
			let t = doc.create(Tag::Div);
			doc.add_class(t, "t");
			doc.append(doc.body(), t);
			doc.append_text(t, "HHH");
			doc.update(0.0);
			let baseline = doc.rect(t).bottom();
			doc.scene(&gpu, &mut renderer);
			let (scene, glyphs) = doc.last_frame();
			let image = renderer.render_to_image(&gpu, scene, glyphs, 160, 100, 2.0, Rgba::WHITE);
			// The bottom edge of the ink: the last row at least half covered.
			let inked = |row: u32| {
				let pixels = &image.pixels[(row * image.width) as usize..][..image.width as usize];
				pixels.iter().any(|p| p.0[0] < 128)
			};
			let last = (0..image.height)
				.rev()
				.find(|&row| inked(row))
				.expect("the capitals paint");
			let bottom = (last + 1) as f32 / 2.0;
			assert!(
				(bottom - baseline).abs() <= 0.25 + 1e-3,
				"top {top}px: ink ends at {bottom}, the baseline is at {baseline}"
			);
		}
	}

	/// `text-decoration-skip-ink: auto` (initial) breaks an underline where
	/// descenders cross it; `none` draws it through in one piece.
	#[test]
	fn underlines_skip_descender_ink_unless_told_not_to() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.set_viewport(240.0, 40.0, 1.0);
		let errors = doc.add_sheet(
			"t.css",
			"body{margin:0;font:20px/30px sans-serif;color:black}
			.u{text-decoration:underline #00f}
			.through{text-decoration-skip-ink:none}",
		);
		assert!(errors.is_empty(), "{errors:?}");
		let para = doc.create(Tag::Div);
		doc.add_class(para, "u");
		doc.append(doc.body(), para);
		doc.append_text(para, "gypsy jumpy");
		doc.flush();
		let blue = doc
			.node(para)
			.style
			.computed
			.color(Property::TextDecorationColor);
		let blue = format!("{:?}", gfx::Paint::Solid(blue));
		let mut pieces = |doc: &mut Document, now: f64| {
			doc.update(now);
			doc.scene(&gpu, &mut renderer);
			format!("{:?}", doc.paint.scene).matches(&blue).count()
		};
		let skipping = pieces(&mut doc, 0.0);
		assert!(skipping > 2, "the underline breaks around g, y, p and j: {skipping} pieces");
		doc.add_class(para, "through");
		assert_eq!(pieces(&mut doc, 16.0), 1, "skip-ink: none draws one line");
		assert_eq!(
			doc.node(para)
				.style
				.computed
				.keyword(Property::TextDecorationSkipInk),
			Some(Keyword::None)
		);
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
		let _ = hit_span(&doc, para, 0.0, 0.0, stencil_math::Vec2::new(4.0, 10.0));
		doc.update(16.0);
		doc.scene(&gpu, &mut renderer);
		let red = gfx::Paint::Solid(doc.node(span).style.computed.color(Property::Color));
		assert!(
			format!("{:?}", doc.paint.scene).contains(&format!("{red:?}")),
			"the restyled span paints in its new color"
		);
	}

	/// Scrolled glyphs and their decorations raster as on a fresh paint.
	#[test]
	fn scrolled_text_matches_a_fresh_paint() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut fresh_renderer = gfx::Renderer::new(&gpu);
		let setup = |doc: &mut Document| {
			doc.set_viewport(400.0, 200.0, 2.0);
			let errors = doc.add_sheet(
				"t.css",
				"body{margin:0;font:14px/20px sans-serif}
				.port{width:300px;height:120px;overflow:auto}
				.text{width:600px;height:300px;margin:40px;text-decoration:underline}",
			);
			assert!(errors.is_empty(), "{errors:?}");
			let port = doc.create(Tag::Div);
			doc.add_class(port, "port");
			doc.append(doc.body(), port);
			let para = doc.create(Tag::Div);
			doc.add_class(para, "text");
			doc.append_text(para, "scrolled inline replay");
			doc.append(port, para);
			port
		};
		let mut doc = Document::new();
		let port = setup(&mut doc);
		doc.update(0.0);
		doc.scene(&gpu, &mut renderer);

		let paint = |doc: &mut Document, renderer: &mut gfx::Renderer| {
			doc.scene(&gpu, renderer);
			let (scene, glyphs) = doc.last_frame();
			renderer.render_to_image(&gpu, scene, glyphs, 800, 400, 2.0, Rgba::WHITE)
		};
		let mut before = paint(&mut doc, &mut renderer).pixels;
		for (t, sx, sy) in [(16.0, 12.0, 0.0), (32.0, 12.0, 15.0), (48.0, 12.0, 31.75)] {
			doc.set_scroll(port, sx, sy);
			doc.update(t);
			let shown = paint(&mut doc, &mut renderer).pixels;
			assert!(shown != before, "scroll ({sx}, {sy}) did not move the paint");

			let mut fresh = Document::new();
			let fport = setup(&mut fresh);
			fresh.update(0.0);
			fresh.set_scroll(fport, sx, sy);
			fresh.update(t);
			let expected = paint(&mut fresh, &mut fresh_renderer).pixels;
			assert!(shown == expected, "scroll ({sx}, {sy}) differs from fresh paint");
			before = shown;
		}
	}
}
