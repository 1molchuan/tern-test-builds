//! Scene traversal: turns a [`Scene`] into a canvas's instances, data records
//! and ordered list of GPU operations (`Canvas::ops`), and composites the
//! canvases of the fragments it references.
//!
//! Ordering: a layer's content passes and filter passes are appended to the
//! global op list as soon as the layer is met, so they run before any pass of
//! an ancestor. Each surface buffers its own passes as segments and emits them
//! when it is finished; backdrop work (which reads the parent's content so
//! far) is a segment of the parent, splitting its pass.

use std::{
	borrow::Cow,
	cell::RefCell,
	hash::{Hash, Hasher},
	ops::Range,
	ptr,
	rc::Rc,
	sync::{Arc, Weak},
};

use glam::{Affine2, Mat2, Mat3, Mat4, Vec2, Vec3, Vec4};
use stencil_color::{PremulRgba, Rgba};
use stencil_hash::HashMap;

use crate::{
	Rect,
	atlas::Lookup,
	bins,
	canvas::{Access, Canvas, FragViews, Published, View},
	custom::{FilterKind, MAX_FILTER_PARAMS, MAX_SPATIAL_PARAMS, PaintFill, PaintKind, PaintRecord},
	damage::{Feed, composite_params, filters_hash, hash_of, mix},
	gpu,
	gpu_types::{Comp, FParams, Globals, NONE, Prim, fmode, kind},
	limits::{MAX_TAPS, MAX_TILE_SEGMENTS},
	raster::{axis_aligned, transform_scale},
	renderer::{
		BackdropAtlas, BackdropEntry, CacheEntry, Draw, Op, Pipe, SLOT, Shared, Slot, SvgRasterCache,
		SvgRasterEntry, Tex,
	},
	scene::{
		BlendMode, Cmd, Dash, Filter, Fragment, FragmentId, Layer, LineStyle, Mask, Paint, Radii,
		Sampling, Scene, Shadow, ShapeSet, Stop, Tile,
	},
	slots::{SlotId, Slots},
};

/// Stroke tile edge, logical px.
const STROKE_TILE: f32 = 48.0;
/// Smallest stroke tile edge a crowded tile is halved to, device px.
const STROKE_MIN_TILE: f32 = 4.0;
/// Guard band around each backdrop atlas slot, in texels of the blur's
/// deepest downsampling level: a region's blur taps reach at most two such
/// texels past its margin, so neighbors never bleed in.
const SLOT_GUARD: u32 = 3;
/// Most draws (commands and nested layers) of a layer always planned without
/// a raster of its own (`Canvas::folded`): a larger group keeps its cached
/// raster, which moves and fades without planning its content again, unless
/// its content changes plan after plan (`Canvas::plan_layer`).
const FOLD_UNITS: usize = 8;
/// Steps per texel a cached layer raster's phases are told apart by: a
/// raster drawn for one is reused within a step of it, a sixteenth of a
/// texel off at most.
const PHASES: f32 = 16.0;
/// Largest total slot area (texels) of one backdrop atlas.
const ATLAS_BUDGET: u64 = 4096 * 4096;

/// Plan-wide inputs.
struct Cx<'a> {
	device: &'a gpu::Device,
	scene:  &'a Scene,
	/// The frame's device scale.
	scale:  f32,
	/// Canvases of the fragments the scene references (planned already).
	frags:  &'a FragViews,
	/// The fragment this canvas draws (references to it draw nothing).
	me:     Option<FragmentId>,
}

/// A run of a surface's work: instanced draws, or operations that must run
/// between two of its passes (backdrop filters).
#[derive(Debug)]
enum Seg {
	Draws(Vec<Draw>),
	Ops(Vec<Op>),
}

/// Appends draw `range` to `draws`, extending the last draw when compatible;
/// `bounds` (its instances' extent) widens the draw's.
fn append_draw(draws: &mut Vec<Draw>, pipe: Pipe, tex: Tex, range: Range<u32>, bounds: Rect) {
	if let Some(last) = draws.last_mut()
		&& last.pipe == pipe
		&& last.range.end == range.start
		&& (last.tex == tex || tex == Tex::Dummy || last.tex == Tex::Dummy)
	{
		last.range.end = range.end;
		last.bounds = last.bounds.union(&bounds);
		if last.tex == Tex::Dummy {
			last.tex = tex;
		}
		return;
	}
	draws.push(Draw { pipe, tex, range, bounds });
}

/// What a plan for `view` depends on of it: equal keys plan the same view.
fn view_key(view: &View) -> u64 {
	let mut h = stencil_hash::hasher();
	for v in view.px {
		h.write_u32(v);
	}
	h.write_u32(view.scale.to_bits());
	h.write_u32(view.device.to_bits());
	h.write_u64(hash_of(&view.clear));
	h.write_u64(hash_of(&view.clip));
	if let Some(w) = view.window {
		for v in w.at.into_iter().chain(w.cap) {
			h.write_u32(v);
		}
	}
	h.write_u8(u8::from(view.window.is_some()) | (u8::from(view.drawable.is_some()) << 1));
	h.finish()
}

/// The epoch of renderer-wide GPU state a plan's frame data names besides
/// its own arrays, the atlas and the canvases' targets: a replayed plan
/// ([`Replay`]) whose epoch moved is planned again, as its bind groups may
/// name what was replaced: the renderer-wide path store's buffer
/// ([`crate::path::PathStore::epoch`]), which a full store swaps.
const fn bind_epoch(sh: &Shared) -> u64 {
	sh.path_store.epoch()
}

/// How `layer` composites besides its raster and where it lands: what of a
/// layer's composite its items' hashes take on.
fn composite_look(layer: &Layer, images: &HashMap<u64, crate::renderer::ImageEntry>) -> u64 {
	mix(composite_params(layer, images), filters_hash(&layer.filters, images))
}

/// A layer's opacity as planning reads it (non-finite: none).
fn opacity_of(layer: &Layer) -> f32 {
	if layer.opacity.is_finite() {
		layer.opacity.clamp(0.0, 1.0)
	} else {
		0.0
	}
}

/// What replaying a fragment canvas's last plan takes
/// ([`Canvas::replay_plan`]). A plan that only drew into its persistent
/// frame (from its own draws, rasters already cached and canvases it
/// composites 1:1 at the top level) keeps it; while the recording and the
/// view stay, a frame where only what those canvases show changed, or only
/// the opacity of slotted layers composited at the top level, patches the
/// items and composites the plan recorded for them instead of planning
/// again: all a new plan would change.
#[derive(Debug, Default)]
pub(crate) struct Replay {
	/// The last plan can be replayed.
	ok:                 bool,
	/// [`view_key`] of the view it planned for.
	view:               u64,
	/// The atlas epoch its glyph instances were read under.
	epoch:              u64,
	/// [`bind_epoch`] when it planned.
	binds:              u64,
	/// MSAA samples it planned for.
	samples:            u32,
	/// Fragment references composited 1:1 at the top level.
	uses:               Vec<FragUse>,
	/// Per item of `uses`: the damage tile of the canvas it stands for.
	tiles:              Vec<u32>,
	/// Slotted layers composited at the top level from cached rasters.
	sites:              Vec<SlotSite>,
	/// Per item of `sites` but a key item: its hash inside the layer.
	hashes:             Vec<u64>,
	/// Unique slots of the recording that drive at least one layer outside
	/// `sites`, with the hash of their value when planned: any change
	/// invalidates replay.
	slots:              Vec<(SlotId, u64)>,
	/// Scratch per-slot layer minus site counts used when populating `slots`.
	slot_counts:        HashMap<SlotId, i32>,
	/// What a replay patched: root items' hashes and composites' opacities
	/// before, restored when it gives up.
	undo:               Vec<(usize, u64)>,
	undo_comps:         Vec<(usize, f32)>,
	/// The last replay changed composites: its frame data changed.
	pub(crate) patched: bool,
}

impl Replay {
	/// Starts recording a plan.
	fn reset(&mut self) {
		self.ok = true;
		self.uses.clear();
		self.tiles.clear();
		self.sites.clear();
		self.hashes.clear();
		self.slots.clear();
		self.slot_counts.clear();
		self.patched = false;
	}

	/// Records the unique slots from `own_slots` that drive at least one layer
	/// outside [`Self::sites`], with their current value hashes.
	fn record_slots(&mut self, own_slots: impl Iterator<Item = SlotId>, slots: &Slots) {
		self.slot_counts.clear();
		for slot in own_slots {
			*self.slot_counts.entry(slot).or_default() += 1;
		}
		if self.slot_counts.is_empty() {
			return;
		}
		for site in &self.sites {
			if let Some(count) = self.slot_counts.get_mut(&site.slot) {
				*count -= 1;
			}
		}
		for (&slot, &diff) in &self.slot_counts {
			if diff != 0 {
				self.slots.push((slot, slots.hash(slot)));
			}
		}
		self.slot_counts.clear();
	}

	/// The last plan cannot be replayed (its frame data is gone, or it drew
	/// more than its frame).
	pub(crate) const fn forget(&mut self) {
		self.ok = false;
	}
}

/// A fragment reference composited 1:1 at the top level ([`Replay`]).
#[derive(Debug)]
struct FragUse {
	id:    FragmentId,
	/// Its items in the root surface's.
	items: Range<usize>,
	/// Their canvas tiles, in [`Replay::tiles`].
	tiles: Range<usize>,
	/// What its items' hashes mix in besides the tiles'.
	how:   u64,
	/// What it read of the canvas.
	seen:  Composited,
}

/// What a reference read of the canvas it composites.
#[derive(Debug, PartialEq)]
struct Composited {
	generation: u64,
	size:       [f32; 2],
	scale:      f32,
	at:         [u32; 2],
	px:         [u32; 2],
	dims:       [u32; 2],
}

impl Composited {
	fn of(p: &Published) -> Self {
		Self {
			generation: p.generation,
			size:       p.size,
			scale:      p.scale,
			at:         p.at,
			px:         p.px,
			dims:       p.dims,
		}
	}

	/// Whether `other` composites the same way: only its pixels may differ.
	fn placed_alike(&self, other: &Self) -> bool {
		self.size == other.size
			&& self.scale == other.scale
			&& self.at == other.at
			&& self.px == other.px
			&& self.dims == other.dims
	}
}

/// A slotted layer composited at the top level from a cached raster
/// ([`Replay`]).
#[derive(Debug)]
struct SlotSite {
	slot:      SlotId,
	/// Its `PushLayer` command.
	cmd:       usize,
	/// Its composite.
	comp:      usize,
	/// Its transform as planned (a replay keeps it).
	transform: Mat4,
	/// Its opacity as planned or last replayed.
	opacity:   f32,
	/// What its items' hashes mix in besides [`composite_look`].
	placed:    u64,
	/// The clip chain's hash around it.
	clip:      u64,
	/// The raster key its first item hashes, when it tracks its whole output.
	key:       Option<u64>,
	/// Its items in the root surface's.
	items:     Range<usize>,
	/// Their hashes inside the layer, in [`Replay::hashes`].
	hashes:    Range<usize>,
}

/// A fragment canvas's top-level leaf commands (drawing on its root surface
/// outside any layer) as its last plan drew them, by key: the command's
/// content hash (absolute at the top level) mixed with its clip chain's. A
/// plan for the same view that meets a known key meets a command drawing
/// the same pixels with the same item, so it defers it
/// ([`Canvas::defer`]): the item stands for it in the damage, and it is
/// planned, among the others in paint order, only when the damage reaches
/// it ([`Canvas::plan_deferred`]).
#[derive(Debug, Default)]
pub(crate) struct Leaves {
	/// The last plan's leaves with their items (`None`: drew nothing).
	prev:               HashMap<u64, Option<(Rect, u64)>>,
	/// This plan's.
	cur:                HashMap<u64, Option<(Rect, u64)>>,
	/// [`view_key`] of the view `cur` was planned for.
	view:               Option<u64>,
	/// This plan records its leaves: a fragment canvas planning into its
	/// persistent frame.
	track:              bool,
	/// This plan defers the leaves `prev` holds.
	on:                 bool,
	/// The leaves deferred so far, in paint order.
	deferred:           Vec<Deferred>,
	/// Clip stacks deferred leaves draw under; this plan's are the first
	/// `clips_used`.
	clips:              Vec<Vec<ClipEntry>>,
	clips_used:         usize,
	/// The empty draw segment pushed after the last deferral, which draws
	/// planned since go to: a deferral meeting it still empty shares the
	/// last one's segment.
	fresh:              Option<usize>,
	/// Segments and draws a deferred leaf plans into.
	segs:               Vec<Seg>,
	draws:              Vec<Draw>,
	/// Bounds of the deferred leaves this plan left out: a replay of it
	/// whose damage reaches one plans instead ([`Canvas::replay_plan`]).
	kept_bounds:        Vec<Rect>,
	/// Top-level leaves this plan planned while walking.
	pub(crate) walked:  u32,
	/// Deferred leaves planned because the damage reaches them.
	pub(crate) redrawn: u32,
	/// Deferred leaves left out: the damage reaches none of their pixels.
	pub(crate) kept:    u32,
	/// Plans every leaf while walking (tests compare both ways).
	#[cfg(test)]
	pub(crate) whole:   bool,
}

impl Leaves {
	/// Whether this plan left leaves undrawn that the frame still shows.
	pub(crate) fn keeps(&self) -> bool {
		!self.kept_bounds.is_empty()
	}

	/// Starts a plan, recording leaves when `track`.
	fn begin(&mut self, track: bool) {
		std::mem::swap(&mut self.prev, &mut self.cur);
		self.cur.clear();
		if !track {
			self.prev.clear();
			self.view = None;
		}
		self.track = track;
		self.on = false;
		self.deferred.clear();
		self.kept_bounds.clear();
		self.clips_used = 0;
		self.fresh = None;
		self.walked = 0;
		self.redrawn = 0;
		self.kept = 0;
	}
}

/// A deferred leaf ([`Leaves`]).
#[derive(Debug)]
struct Deferred {
	/// Its command.
	at:     usize,
	/// Its key.
	key:    u64,
	/// Its item's bounds.
	bounds: Rect,
	/// The root surface's draw segment its draws join, in order.
	seg:    usize,
	/// Its clip stack, in [`Leaves::clips`].
	clips:  usize,
}

/// A planned glyph run's instances, kept for reuse by the next plan's
/// identical run (`Canvas::glyph_run`).
#[derive(Clone, Debug)]
pub struct GlyphRun {
	/// Its instances in `Canvas::prims` (`prev_prims` once the next plan
	/// starts).
	prims:   Range<u32>,
	/// Bounds of the emitted glyphs.
	bounds:  Option<Rect>,
	/// Atlas epoch its slots were read under.
	epoch:   u64,
	/// Extent of the emitted glyphs' quads (`None` without any).
	span:    Option<Span>,
	/// The clip and paint indices every instance holds, when all hold the
	/// same (`Canvas::clip_run`).
	wrote:   Option<(u32, u32)>,
	/// Visible rect this entry was planned for when clipped or culled.
	vis:     Rect,
	/// Whether any glyph in the run was culled by `vis` (so `prims` only
	/// holds the visible subset).
	clipped: bool,
	/// Unclipped span of all valid glyphs in the run, retained when culled
	/// offscreen so subsequent offscreen frames stay O(1).
	full:    Option<Span>,
}

/// The extent of some quads as a clip's interior test reads it: their least
/// left and top, and the greatest right and bottom (each quad's `x + w` and
/// `y + h`, as `f32` adds them). Every one of the quads lies inside an
/// interior exactly when the span does, so one test answers for a whole
/// glyph run.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
	lo: [f32; 2],
	hi: [f32; 2],
}

impl Span {
	/// The span of one `[x, y, w, h]` quad.
	const fn of(quad: &[f32; 4]) -> Self {
		Self { lo: [quad[0], quad[1]], hi: [quad[0] + quad[2], quad[1] + quad[3]] }
	}

	/// This span grown to hold `quad` too.
	fn with(self, quad: &[f32; 4]) -> Self {
		let quad = Self::of(quad);
		Self {
			lo: [self.lo[0].min(quad.lo[0]), self.lo[1].min(quad.lo[1])],
			hi: [self.hi[0].max(quad.hi[0]), self.hi[1].max(quad.hi[1])],
		}
	}

	/// Whether every quad in this span lies within non-empty `vis`.
	fn inside(self, vis: &Rect) -> bool {
		!vis.is_empty()
			&& self.lo[0] >= vis.x
			&& self.lo[1] >= vis.y
			&& self.hi[0] <= vis.right()
			&& self.hi[1] <= vis.bottom()
	}

	/// Whether every quad in this span is disjoint from non-empty `vis`.
	fn disjoint(self, vis: &Rect) -> bool {
		!vis.is_empty()
			&& (self.hi[0] <= vis.x
				|| self.lo[0] >= vis.right()
				|| self.hi[1] <= vis.y
				|| self.lo[1] >= vis.bottom())
	}
}

/// A backdrop filter result to recompute, waiting in its surface's batch.
struct BackdropJob {
	/// Result key in `Canvas::backdrops`.
	key:        u64,
	/// Region read, device px of the parent target: `[x, y, w, h]`.
	region:     [u32; 4],
	/// Mirrored margin around the region, texels.
	margin:     u32,
	/// Filtered extent (region plus margins).
	ext:        [u32; 2],
	/// Parent device px of the result's texel 0.
	tex_origin: [f32; 2],
	/// The punch and the composite sampling the result (`Canvas::comps`),
	/// pointed at its atlas slot once packed.
	comps:      [usize; 2],
	/// In a see-through parent, the draws composing what lies under the
	/// region (parent logical px); `None` reads the parent's target.
	draws:      Option<Vec<Draw>>,
	/// Lens placement (displacement filters).
	space:      DispSpace,
}

/// Backdrop jobs sharing one filter chain, filtered together in one atlas.
struct BackdropGroup {
	/// Hash of the filter chain; `None` for a job that shares with no other
	/// (a displacement is placed per layer, a huge region fills an atlas).
	sig:     Option<u64>,
	filters: Vec<Filter>,
	/// Id of the atlas the results land in (`Tex::Backdrop`).
	atlas:   u64,
	/// Slot alignment and guard band, texels ([`slot_spacing`]).
	align:   u32,
	guard:   u32,
	/// Total slot area so far.
	area:    u64,
	jobs:    Vec<BackdropJob>,
}

/// A surface's backdrop recomputation deferred so several layers share
/// passes. Its work runs at segment `seg` (where the first job was met): a
/// job may join while nothing drawn since then can show through its region.
struct BackdropBatch {
	/// Placeholder `Seg::Ops` receiving the batch's passes.
	seg:    usize,
	/// Surface items recorded before the batch (a parent that reads its own
	/// target conflicts with anything drawn after).
	mark:   usize,
	/// In a see-through parent, footprints (parent logical px) of draws
	/// whose textures are produced after `seg`: the batch's own composites
	/// and see-through children.
	late:   Vec<Rect>,
	groups: Vec<BackdropGroup>,
}

/// A surface on the planning stack, for backdrops that see through
/// transform-only layers (CSS backdrop roots: only opacity, filters, masks,
/// blend modes and backdrop filters isolate a layer's backdrop).
#[derive(Clone, Copy, Debug)]
pub struct ChainSurf {
	/// Render target.
	target:      Tex,
	/// Logical origin.
	origin:      [f32; 2],
	/// Extent in device px.
	extent:      [u32; 2],
	/// Texels per logical px.
	scale:       f32,
	/// Local px to the parent surface's px.
	to_parent:   Mat4,
	/// Whether backdrops inside see the parent's content too.
	see_through: bool,
	/// Origin its items' hashes are relative to ([`crate::damage::anchor`]).
	anchor:      [f32; 2],
}

/// Whether `layer` leaves its backdrop root to an ancestor (it only moves
/// or clips content).
fn see_through(layer: &Layer) -> bool {
	layer.opacity >= 1.0
		&& layer.filters.is_empty()
		&& layer.backdrop.is_empty()
		&& layer.mask.is_none()
		&& layer.blend == BlendMode::Normal
}

/// One level of a surface's clip stack: the rounded rect covering the chain
/// so far (see [`intersect_rounded`]), its data index and the chain's hash.
/// A level's record links to the one below it, so the stack is the chain
/// the shader's clip walk follows from its top.
#[derive(Clone, Debug)]
struct ClipEntry {
	rect:     Rect,
	radii:    Radii,
	data:     u32,
	hash:     u64,
	/// A rounded rect's fully covered interior, `[left, top, right,
	/// bottom]`: its rect inset by its largest corner radius and the
	/// antialiasing reach of its surface (`Canvas::clip_pad`), computed once
	/// as the level is pushed. `None` for a path or `ShapeSet` clip.
	inner:    Option<[f32; 4]>,
	/// This level and every one below it are rounded rects.
	pathless: bool,
}

impl ClipEntry {
	/// A rounded-rect level whose record holds the rows `r4(&rect)`, `r0`,
	/// `r1` at `data`; `pad` is the antialiasing reach on its surface and
	/// `pathless` whether the levels below are rounded rects too.
	fn rounded(
		(rect, radii): (Rect, Radii),
		[r0, r1]: [[f32; 4]; 2],
		data: u32,
		hash: u64,
		pad: f32,
		pathless: bool,
	) -> Self {
		let radius = r0.iter().chain(&r1).copied().fold(0.0, f32::max);
		let inset = radius + pad;
		let inner =
			[rect.x + inset, rect.y + inset, rect.x + rect.w - inset, rect.y + rect.h - inset];
		Self { rect, radii, data, hash, inner: Some(inner), pathless }
	}

	/// A path or `ShapeSet` level over `rect`, which every draw keeps.
	const fn curved(rect: Rect, data: u32, hash: u64) -> Self {
		Self { rect, radii: Radii::ZERO, data, hash, inner: None, pathless: false }
	}
}

/// How many levels of the clip stack `clips` a draw spanning `span` keeps,
/// and whether every quad within `span` keeps as many. From the top, a
/// level is dropped only when its fully covered interior contains the whole
/// span, keeping the antialiased edge and rounded corners out of that
/// interior; paths and `ShapeSet`s stay on the ordinary clip walk. Not
/// settled where the span crosses the edge of the top level kept: a quad
/// within it may still drop that level (asked of those levels alone).
fn kept_clips(clips: &[ClipEntry], span: &Span) -> (usize, bool) {
	for (below, clip) in clips.iter().enumerate().rev() {
		let Some(inner) = clip.inner else {
			return (below + 1, true);
		};
		if !(span.lo[0] >= inner[0]
			&& span.lo[1] >= inner[1]
			&& span.hi[0] <= inner[2]
			&& span.hi[1] <= inner[3])
		{
			return (below + 1, false);
		}
	}
	(0, true)
}

/// Data index of the top of the first `kept` levels of `clips` (`NONE`
/// without any): the clip a draw keeping them carries.
fn clip_index(clips: &[ClipEntry], kept: usize) -> u32 {
	kept.checked_sub(1).map_or(NONE, |top| clips[top].data)
}

/// Whether the first `kept` levels of `clips` are all rounded rects: they
/// need neither retained-path coverage nor `ShapeSet`s.
fn clips_pathless(clips: &[ClipEntry], kept: usize) -> bool {
	kept.checked_sub(1).is_none_or(|top| clips[top].pathless)
}

/// A render target being planned (the root or a layer).
struct Surf {
	target:        Tex,
	origin:        [f32; 2],
	extent:        [u32; 2],
	/// Texels per logical px of the render target.
	scale:         f32,
	/// Exact quads can replace analytic coverage on this pixel grid.
	single_sample: bool,
	/// Density at which the producer's glyph keys and bearings were baked.
	glyph_scale:   f32,
	bounds:        Rect,
	globals:       u32,
	clear:         [f64; 4],
	/// Clip stack; each entry is the intersection of the whole chain.
	clips:         Vec<ClipEntry>,
	segs:          Vec<Seg>,
	/// Index into `Canvas::items` (the chain depth), `usize::MAX` for
	/// scratch surfaces that record no items.
	depth:         usize,
	/// Bounds of what the current command drew so far.
	pending:       Option<Rect>,
	/// Origin the scene's command hashes are relative to here
	/// ([`crate::damage::anchor`]; the root's is zero), in this surface's px.
	anchor:        [f32; 2],
	/// What moves the scene's local px into this surface's px: minus the
	/// [`rebase`] of a layer's raster origin, zero elsewhere.
	offset:        [f32; 2],
	/// A see-through layer's surface (its backdrop work can run up front).
	through:       bool,
	/// Backdrop recomputation waiting to be flushed.
	batch:         Option<BackdropBatch>,
	/// The current command left glyphs out for want of atlas room.
	missing:       bool,
	/// Opacity of the layers folded into this surface around the current
	/// command (`Canvas::plan_folded`), which what it draws takes on: 1
	/// outside any.
	alpha:         f32,
}

impl Surf {
	/// Both ends of each axis fall exactly on the target's device pixel grid.
	fn pixel_aligned(&self, rect: [f32; 4]) -> bool {
		(0..2).all(|axis| {
			let lo = (rect[axis] - self.origin[axis]) * self.scale;
			let hi = (rect[axis] + rect[axis + 2] - self.origin[axis]) * self.scale;
			lo.fract() == 0.0 && hi.fract() == 0.0
		})
	}

	/// An identity-filter raster can disappear only if its resolved pixels land
	/// 1:1 and its parent's clip doesn't apply partial coverage to the group.
	/// Clipping each overlapping child separately would darken that edge.
	fn can_inline_filtered(&self, rect: Rect, scale: f32) -> bool {
		let bounds = r4(&rect);
		if !self.single_sample || self.scale != scale || !self.pixel_aligned(bounds) {
			return false;
		}
		let (kept, _) = kept_clips(&self.clips, &Span::of(&bounds));
		self.clips[..kept].iter().all(|clip| {
			clip.pathless && clip.radii == Radii::ZERO && self.pixel_aligned(r4(&clip.rect))
		})
	}

	/// Logical rect that can still receive pixels (bounds ∩ clip).
	fn visible(&self) -> Rect {
		self
			.clips
			.last()
			.map_or(self.bounds, |c| c.rect.intersect(&self.bounds))
	}

	fn clip_idx(&self) -> u32 {
		self.clips.last().map_or(NONE, |c| c.data)
	}

	fn clip_hash(&self) -> u64 {
		self.clips.last().map_or_default(|c| c.hash)
	}

	/// Grows the current command's drawn bounds.
	fn touch(&mut self, r: Rect) {
		self.pending = Some(self.pending.map_or(r, |p| p.union(&r)));
	}

	fn clip_f(&self) -> f32 {
		let c = self.clip_idx();
		if c == NONE { -1.0 } else { c as f32 }
	}

	/// Appends instances, extending the last draw when compatible.
	fn add_draw(&mut self, pipe: Pipe, tex: Tex, range: Range<u32>, bounds: Rect) {
		if !matches!(self.segs.last(), Some(Seg::Draws(_))) {
			self.segs.push(Seg::Draws(Vec::new()));
		}
		if let Some(Seg::Draws(draws)) = self.segs.last_mut() {
			append_draw(draws, pipe, tex, range, bounds);
		}
	}
}

/// Where a displacement pass lives relative to the map's local space.
struct DispSpace {
	/// Parent logical -> local linear part (columns).
	inv:        [f32; 4],
	/// Parent logical -> local translation.
	t:          [f32; 2],
	/// Local -> parent logical linear part (columns).
	fwd:        [f32; 4],
	/// Exact z=0-plane homographies for analytic spatial filters.
	project:    Mat3,
	unproject:  Mat3,
	/// Rect the map is stretched over (local).
	map:        Rect,
	/// Logical origin of the surface the filtered texture belongs to.
	origin:     [f32; 2],
	/// Device px of the filtered texture's texel 0 in that surface.
	tex_origin: [f32; 2],
	/// Texel of the filter input's texture that holds the filtered
	/// texture's texel 0: nonzero only when a spatial filter with an area
	/// ([`crate::Spatial::area`]) reads a crop of a larger texture (a
	/// fragment canvas) in place.
	src_at:     [f32; 2],
}

impl DispSpace {
	/// Space for a layer's own filters: local px are the surface's logical px.
	const fn identity(map: Rect, origin: [f32; 2]) -> Self {
		Self {
			inv: [1.0, 0.0, 0.0, 1.0],
			t: [0.0; 2],
			fwd: [1.0, 0.0, 0.0, 1.0],
			project: Mat3::IDENTITY,
			unproject: Mat3::IDENTITY,
			map,
			origin,
			tex_origin: [0.0; 2],
			src_at: [0.0; 2],
		}
	}

	/// Space for a backdrop under `m`. Legacy map displacement uses the
	/// affine part; analytic spatial effects use the exact plane homography.
	fn from_transform(m: &Mat4, map: Rect, origin: [f32; 2], tex_origin: [f32; 2]) -> Self {
		let fwd =
			Mat2::from_cols(Vec2::new(m.x_axis.x, m.x_axis.y), Vec2::new(m.y_axis.x, m.y_axis.y));
		let inv = if fwd.determinant().abs() > 1e-8 {
			fwd.inverse()
		} else {
			Mat2::IDENTITY
		};
		let t = -(inv * Vec2::new(m.w_axis.x, m.w_axis.y));
		let project = Mat3::from_cols(
			Vec3::new(m.x_axis.x, m.x_axis.y, m.x_axis.w),
			Vec3::new(m.y_axis.x, m.y_axis.y, m.y_axis.w),
			Vec3::new(m.w_axis.x, m.w_axis.y, m.w_axis.w),
		);
		let unproject = if project.determinant().abs() > 1e-8 {
			project.inverse()
		} else {
			Mat3::IDENTITY
		};
		Self {
			inv: inv.to_cols_array(),
			t: t.to_array(),
			fwd: fwd.to_cols_array(),
			project,
			unproject,
			map,
			origin,
			tex_origin,
			src_at: [0.0; 2],
		}
	}
}

/// A registered filter's passes as planned ([`Canvas::custom_filter`]).
struct CustomPass<'a> {
	kind:   FilterKind,
	params: &'a [[f32; 4]],
	/// Data row of the filter's shape ([`NONE`] without one).
	row:    u32,
	/// `FParams::flags`: bit 0 clamps to the used extent, bit 1 marks an
	/// A8 `aux`.
	flags:  u32,
	/// A spatial kind's plane mapping, and whether its first pass reads the
	/// filter input (so a crop of it in place, from `src_at`).
	space:  Option<(&'a DispSpace, bool)>,
}

/// Bounding box of non-empty damage rects `[x, y, w, h]`.
fn rects_union(rects: &[[u32; 4]]) -> Option<[u32; 4]> {
	let &[x0, y0, w0, h0] = rects.first()?;
	let (mut x, mut y, mut r, mut b) = (x0, y0, x0 + w0, y0 + h0);
	for &[rx, ry, rw, rh] in &rects[1..] {
		x = x.min(rx);
		y = y.min(ry);
		r = r.max(rx + rw);
		b = b.max(ry + rh);
	}
	Some([x, y, r - x, b - y])
}

/// Appends the passes of a surface drawing `segs` into `target`: one pass
/// per draw segment, the work of op segments between them. An op segment
/// that neither touches the target nor overwrites a texture the pass
/// before it draws runs before that pass instead, and the draws after it
/// join the pass (the same commands in the same order per damage rect,
/// which are disjoint, without ending the pass). The target's clear rides
/// on its first drawing pass, and gets a pass of its own only before an op
/// that touches the target or, with nothing drawn, at the end (a recycled
/// target holds stale pixels). A pass that neither clears nor draws is not
/// emitted.
fn emit_segs(
	out: &mut Vec<Op>,
	target: Tex,
	extent: [u32; 2],
	globals: u32,
	clear: [f64; 4],
	segs: Vec<Seg>,
) {
	let mut cleared = false;
	// The last drawing pass, held off `out` so hoistable op segments append
	// directly before it without shifting elements.
	let mut open: Option<Op> = None;
	for seg in segs {
		match seg {
			Seg::Draws(draws) => {
				if draws.is_empty() {
					continue;
				}
				if let Some(Op::Pass { draws: drawn, .. }) = open.as_mut() {
					drawn.extend(draws);
					continue;
				}
				open = Some(Op::Pass {
					target,
					extent,
					globals,
					clear: (!cleared).then_some(clear),
					draws,
				});
				cleared = true;
			},
			Seg::Ops(ops) => {
				if let Some(Op::Pass { draws: drawn, .. }) = open.as_ref()
					&& !ops
						.iter()
						.any(|op| op_touches(op, target) || overwrites(op, drawn))
				{
					// Appended directly before the held open pass, which stays last.
					out.extend(ops);
					continue;
				}
				if let Some(pass) = open.take() {
					out.push(pass);
				}
				if !cleared && ops.iter().any(|op| op_touches(op, target)) {
					out.push(Op::Pass {
						target,
						extent,
						globals,
						clear: Some(clear),
						draws: Vec::new(),
					});
					cleared = true;
				}
				out.extend(ops);
			},
		}
	}
	if let Some(pass) = open.take() {
		out.push(pass);
	}
	if !cleared {
		out.push(Op::Pass { target, extent, globals, clear: Some(clear), draws: Vec::new() });
	}
}

/// Whether `op` writes a texture one of `draws` reads.
fn overwrites(op: &Op, draws: &[Draw]) -> bool {
	let written = match op {
		Op::Pass { target, .. }
		| Op::Filter { target, .. }
		| Op::Compose { target, .. }
		| Op::Extract { target, .. } => *target,
		Op::Copy { dst, .. } => *dst,
	};
	draws.iter().any(|d| d.tex == written)
}

/// Whether `op` reads or writes `t`.
fn op_touches(op: &Op, t: Tex) -> bool {
	let drawn = |draws: &[Draw]| draws.iter().any(|d| d.tex == t);
	match op {
		Op::Pass { target, draws, .. } => *target == t || drawn(draws),
		Op::Filter { target, src, aux, .. } => [*target, *src, *aux].contains(&t),
		Op::Copy { src, dst, .. } => *src == t || *dst == t,
		Op::Compose { target, slots, .. } => *target == t || slots.iter().any(|s| drawn(&s.draws)),
		Op::Extract { target, src, .. } => *target == t || *src == t,
	}
}

fn rect_contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
	(0..2).all(|a| outer[a] <= inner[a] && outer[a] + outer[a + 2] >= inner[a] + inner[a + 2])
}

const fn r4(r: &Rect) -> [f32; 4] {
	[r.x, r.y, r.w, r.h]
}

const fn radii4(r: &Radii) -> ([f32; 4], [f32; 4]) {
	([r.tl[0], r.tl[1], r.tr[0], r.tr[1]], [r.br[0], r.br[1], r.bl[0], r.bl[1]])
}

fn paint_tile(tile: Option<Tile>, origin: [f32; 2]) -> [f32; 4] {
	tile.map_or([origin[0], origin[1], 0.0, 0.0], |t| {
		[origin[0] + t.origin[0], origin[1] + t.origin[1], t.size[0].max(1e-3), t.size[1].max(1e-3)]
	})
}

fn tile_covers_plane(tile: Option<Tile>) -> bool {
	tile.is_none_or(|t| t.repeat == [true; 2] && t.spacing.iter().all(|s| *s <= 0.0))
}

fn paint_tile_meta(tile: Option<Tile>) -> [f32; 4] {
	tile.map_or([1.0, 1.0, 0.0, 0.0], |t| {
		[flag(t.repeat[0]), flag(t.repeat[1]), t.spacing[0].max(0.0), t.spacing[1].max(0.0)]
	})
}

const fn flag(b: bool) -> f32 {
	if b { 1.0 } else { 0.0 }
}

fn corners(r: &Rect) -> [(f32, f32); 4] {
	[(r.x, r.y), (r.right(), r.y), (r.x, r.bottom()), (r.right(), r.bottom())]
}

/// The rounded rect covering `a ∩ b` (both clamped rounded rects in one
/// space). Each corner keeps the radius of whichever input owns that corner
/// point (the larger when both do); corners formed by one input's edge
/// crossing the other's are square. Exact when one shape nests in the other
/// (e.g. a `clip-path: inset(... round r)` inside its own border box).
fn intersect_rounded(a: (Rect, Radii), b: (Rect, Radii)) -> (Rect, Radii) {
	const EPS: f32 = 0.01;
	let (ra, rb) = (a.0, b.0);
	let rect = ra.intersect(&rb);
	// Square corners stay square: clamping and merging radii that are all
	// `+0.0` yields `+0.0` again.
	let square = |r: &Radii| {
		[r.tl, r.tr, r.br, r.bl]
			.as_flattened()
			.iter()
			.all(|v| v.to_bits() == 0)
	};
	if rect.is_empty() || (square(&a.1) && square(&b.1)) {
		return (rect, Radii::ZERO);
	}
	let (qa, qb) = (a.1.clamped(&ra), b.1.clamped(&rb));
	let owns = |r: &Rect, x: f32, y: f32| {
		let ex = (x - r.x).abs() < EPS || (x - r.right()).abs() < EPS;
		let ey = (y - r.y).abs() < EPS || (y - r.bottom()).abs() < EPS;
		ex && ey
	};
	let corner = |x: f32, y: f32, ca: [f32; 2], cb: [f32; 2]| {
		let mut out = [0.0_f32; 2];
		for (r, c) in [(&ra, ca), (&rb, cb)] {
			if owns(r, x, y) {
				out = [out[0].max(c[0]), out[1].max(c[1])];
			}
		}
		out
	};
	let radii = Radii {
		tl: corner(rect.x, rect.y, qa.tl, qb.tl),
		tr: corner(rect.right(), rect.y, qa.tr, qb.tr),
		br: corner(rect.right(), rect.bottom(), qa.br, qb.br),
		bl: corner(rect.x, rect.bottom(), qa.bl, qb.bl),
	};
	(rect, radii.clamped(&rect))
}

/// `color` under a group opacity of `alpha`.
fn faded(color: PremulRgba, alpha: f32) -> PremulRgba {
	PremulRgba(color.0.map(|c| c * alpha))
}

/// A primitive of `k` with no paint, clip or extra data.
fn prim(k: u32) -> Prim {
	Prim { kind: k, paint: NONE, clip: NONE, extra: NONE, ..Prim::default() }
}

/// Distance from `p` to segment `ab`.
fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
	let (abx, aby) = (b[0] - a[0], b[1] - a[1]);
	let (apx, apy) = (p[0] - a[0], p[1] - a[1]);
	let l2 = abx * abx + aby * aby;
	let t = if l2 > 0.0 {
		((apx * abx + apy * aby) / l2).clamp(0.0, 1.0)
	} else {
		0.0
	};
	let (dx, dy) = (apx - t * abx, apy - t * aby);
	(dx * dx + dy * dy).sqrt()
}

/// Stroke tiles covering `area`, each with the polyline segments (indices of
/// their first point in `pts`) within `pad` of it: a grid of [`STROKE_TILE`]
/// tiles (coarser over huge areas) whose tiles holding more than
/// [`MAX_TILE_SEGMENTS`] segments are halved while at least `min_tile`
/// remains. A tile that small still over the cap keeps the segments nearest
/// its center.
fn stroke_tiles(pts: &[[f32; 2]], area: Rect, pad: f32, min_tile: f32) -> Vec<(Rect, Vec<u32>)> {
	let cap = MAX_TILE_SEGMENTS as usize;
	let mut tile = STROKE_TILE;
	for _ in 0..24 {
		if (area.w / tile).ceil() * (area.h / tile).ceil() <= 16384.0 {
			break;
		}
		tile *= 2.0;
	}
	let nx = ((area.w / tile).ceil() as usize).max(1);
	let ny = ((area.h / tile).ceil() as usize).max(1);
	let mut lists: Vec<Vec<u32>> = vec![Vec::new(); nx * ny];
	let reach = pad + tile * std::f32::consts::FRAC_1_SQRT_2;
	for (s, &[a, b]) in pts.array_windows().enumerate() {
		let sb = Rect::new(a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs())
			.outset(pad);
		let fx0 = ((sb.x - area.x) / tile).floor();
		let fx1 = ((sb.right() - area.x) / tile).floor();
		let fy0 = ((sb.y - area.y) / tile).floor();
		let fy1 = ((sb.bottom() - area.y) / tile).floor();
		if fx1 < 0.0 || fy1 < 0.0 || fx0 >= nx as f32 || fy0 >= ny as f32 {
			continue;
		}
		let (tx0, tx1) = (fx0.max(0.0) as usize, (fx1 as usize).min(nx - 1));
		let (ty0, ty1) = (fy0.max(0.0) as usize, (fy1 as usize).min(ny - 1));
		for ty in ty0..=ty1 {
			for tx in tx0..=tx1 {
				let c = [area.x + (tx as f32 + 0.5) * tile, area.y + (ty as f32 + 0.5) * tile];
				if seg_dist(c, a, b) <= reach {
					lists[ty * nx + tx].push(s as u32);
				}
			}
		}
	}
	let dist = |c: [f32; 2], s: u32| seg_dist(c, pts[s as usize], pts[s as usize + 1]);
	let mut tiles = Vec::new();
	let mut pending = Vec::new();
	for (i, list) in lists.into_iter().enumerate() {
		if list.is_empty() {
			continue;
		}
		let corner = [area.x + (i % nx) as f32 * tile, area.y + (i / nx) as f32 * tile];
		pending.push((corner, tile, list));
		while let Some((corner, size, mut list)) = pending.pop() {
			let rect = Rect::new(corner[0], corner[1], size, size).intersect(&area);
			if rect.is_empty() {
				continue;
			}
			let half = size * 0.5;
			let center = [corner[0] + half, corner[1] + half];
			if list.len() > cap && half >= min_tile {
				let reach = pad + half * std::f32::consts::FRAC_1_SQRT_2;
				for q in 0..4 {
					let x = corner[0] + (q % 2) as f32 * half;
					let y = corner[1] + (q / 2) as f32 * half;
					let c = [x + half * 0.5, y + half * 0.5];
					let part: Vec<u32> = list
						.iter()
						.copied()
						.filter(|&s| dist(c, s) <= reach)
						.collect();
					if !part.is_empty() {
						pending.push(([x, y], half, part));
					}
				}
				continue;
			}
			if list.len() > cap {
				list.sort_by(|&a, &b| dist(center, a).total_cmp(&dist(center, b)));
				list.truncate(cap);
			}
			tiles.push((rect, list));
		}
	}
	tiles
}

/// Local-space bounds of the parent rect `r` under the inverse of `m`
/// (a 2D homography on the z = 0 plane); `None` when it crosses the horizon.
fn inverse_bounds(m: &Mat4, r: &Rect) -> Option<Rect> {
	// Most layers only move or scale along the axes: two corners decide.
	if let Some((sx, sy, tx, ty)) = axis_aligned(m) {
		if (sx * sy).abs() < 1e-12 {
			return None;
		}
		let (x0, x1) = ((r.x - tx) / sx, (r.right() - tx) / sx);
		let (y0, y1) = ((r.y - ty) / sy, (r.bottom() - ty) / sy);
		return Some(Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()));
	}
	let h = Mat3::from_cols(
		Vec3::new(m.x_axis.x, m.x_axis.y, m.x_axis.w),
		Vec3::new(m.y_axis.x, m.y_axis.y, m.y_axis.w),
		Vec3::new(m.w_axis.x, m.w_axis.y, m.w_axis.w),
	);
	if h.determinant().abs() < 1e-12 {
		return None;
	}
	let inv = h.inverse();
	let mut out: Option<Rect> = None;
	for (x, y) in corners(r) {
		let p = inv * Vec3::new(x, y, 1.0);
		if p.z <= 1e-6 {
			return None;
		}
		let q = Rect::new(p.x / p.z, p.y / p.z, 0.0, 0.0);
		out = Some(out.map_or(q, |o| o.union(&q)));
	}
	out
}

/// Minified layers are box-filtered down until at most this many texels
/// cover a parent pixel.
const MAX_DENSITY: f32 = 1.45;

/// Texels per local px at the actual effective transform scale. Explicit
/// density may request supersampling but must not blur retained vectors at
/// high zoom, unless the layer holds it ([`Layer::raster_hold`]). Only the
/// device's real texture limit reduces quality.
fn layer_scale(
	layer: &Layer,
	transform: &Mat4,
	parent: f32,
	device: f32,
	area: &Rect,
	max: f32,
) -> f32 {
	// A turning layer's stretch is 1 give or take rounding: taken as 1, it
	// keeps one density and with it its cached raster.
	let stretch = transform_scale(transform, area);
	let stretch = if (stretch - 1.0).abs() < 1e-4 {
		1.0
	} else {
		stretch
	};
	let ideal = (parent * stretch).max(device / 64.0);
	let s = layer
		.raster_scale
		.filter(|s| s.is_finite() && *s > 0.0)
		.map_or(ideal, |s| if layer.raster_hold { s } else { s.max(ideal) });
	let fit = (max / area.w.max(1e-3)).min(max / area.h.max(1e-3));
	s.min(fit)
}

/// `m` with its translation nudged (by under half a parent texel) so the
/// layer's texel grid lands on the parent's, when the layer is axis-aligned
/// and resampled 1:1 (Chrome's raster translation for composited layers).
fn snap_transform(m: &Mat4, origin: [f32; 2], scale: f32, parent: &Surf) -> Mat4 {
	let Some((sx, sy, tx, ty)) = axis_aligned(m) else {
		return *m;
	};
	let ratio = |k: f32| (k * parent.scale / scale - 1.0).abs() < 1e-3;
	if !ratio(sx) || !ratio(sy) {
		return *m;
	}
	let px = (origin[0] * sx + tx - parent.origin[0]) * parent.scale;
	let py = (origin[1] * sy + ty - parent.origin[1]) * parent.scale;
	let d = Vec3::new((px.round() - px) / parent.scale, (py.round() - py) / parent.scale, 0.0);
	Mat4::from_translation(d) * *m
}

/// Whether a layer's texel grid (`scale` texels per px, a texel starting at
/// local `origin`) lies on `parent`'s once the translation `shift` places it
/// there, within a step of [`PHASES`], as a cached raster is reused: its
/// raster then composites texel for texel, so its content drawn straight
/// into `parent` shows the same pixels.
fn on_texels(origin: [f32; 2], shift: [f32; 2], scale: f32, parent: &Surf) -> bool {
	(0..2).all(|axis| {
		// Summed first: a far origin and the shift that brings it near
		// cancel without rounding.
		let texel = (origin[axis] + shift[axis] - parent.origin[axis]) * scale;
		(texel - texel.round()).abs() * PHASES <= 1.0
	})
}

/// An identity step at the density of the surface being filtered. It still
/// establishes a backdrop root even when it needs no filter pass.
fn identity_filter(filter: &Filter, scale: f32) -> bool {
	match *filter {
		Filter::Saturate(v) | Filter::Brightness(v) | Filter::Opacity(v) => v == 1.0,
		Filter::Blur(s) => s * scale < 0.2,
		_ => false,
	}
}

/// How much a raster seen at `density` texels per parent pixel is halved
/// before compositing: a power of two bringing it to at most [`MAX_DENSITY`].
fn minify_factor(density: f32) -> f32 {
	let mut f = 1.0_f32;
	while density.is_finite() && density / f > MAX_DENSITY && f < 65536.0 {
		f *= 2.0;
	}
	f
}

/// Texel rect `[x0, y0, w, h]` covering `area` on the grid with edges at
/// local `(n - offset) / scale`, at most `max` texels wide and high.
fn texel_rect(area: &Rect, scale: f32, offset: [f32; 2], max: f32) -> [i64; 4] {
	let x0 = (area.x * scale + offset[0]).floor();
	let y0 = (area.y * scale + offset[1]).floor();
	let x1 = (area.right() * scale + offset[0]).ceil().min(x0 + max);
	let y1 = (area.bottom() * scale + offset[1]).ceil().min(y0 + max);
	[x0 as i64, y0 as i64, ((x1 - x0) as i64).max(1), ((y1 - y0) as i64).max(1)]
}

/// Coordinate span a layer surface plans in: its raster's origin is moved
/// back by whole multiples of this ([`rebase`]).
const REBASE: f32 = 4096.0;

/// The whole multiples of [`REBASE`] toward zero of a layer raster's local
/// `origin`, which its surface plans relative to. The GPU then sees
/// coordinates within [`REBASE`] px of the raster however far down its
/// layer's space it lies: f32 keeps 1/32 px there at 2¹⁹ px, too coarse for
/// coverage, pixel centers and atlas lookups. Zero for rasters near their
/// space's origin, which plan as recorded.
fn rebase(origin: [f32; 2]) -> [f32; 2] {
	origin.map(|v| {
		let base = (v / REBASE).trunc() * REBASE;
		if base.is_finite() { base } else { 0.0 }
	})
}

/// Texels a cached raster extends past what is visible (per side).
const CACHE_MARGIN: i64 = 256;
/// Cached raster edges snap to multiples of this many texels.
const CACHE_ALIGN: i64 = 128;

/// `need` grown by [`CACHE_MARGIN`] on grid-aligned edges, within `full`
/// (the layer's whole content) and at most `max` texels per side.
fn expand(need: [i64; 4], full: [i64; 4], max: f32) -> [i64; 4] {
	let max = max as i64;
	let axis = |n0: i64, nw: i64, f0: i64, fw: i64| {
		let lo = ((n0 - CACHE_MARGIN).div_euclid(CACHE_ALIGN) * CACHE_ALIGN)
			.max(f0)
			.min(n0);
		let hi = ((n0 + nw + CACHE_MARGIN + CACHE_ALIGN - 1).div_euclid(CACHE_ALIGN) * CACHE_ALIGN)
			.min(f0 + fw)
			.max(n0 + nw);
		if hi - lo > max {
			(n0, nw)
		} else {
			(lo, hi - lo)
		}
	};
	let (x, w) = axis(need[0], need[2], full[0], full[2]);
	let (y, h) = axis(need[1], need[3], full[1], full[3]);
	[x, y, w, h]
}

/// A fragment layer's blurred band as `Canvas::band_raster` left it.
struct BandRaster {
	/// The filtered pixels.
	tex:   Tex,
	/// The canvas-local rect they hold (the band and the blur's reach).
	read:  Rect,
	/// Its cache entry.
	key:   u64,
	/// What it shows: the canvas tiles it was filtered from (hashed).
	shows: u64,
}

/// Where a layer's raster lies when planned under a surface whose visible
/// rect is `visible` at `parent` texels per logical px ([`layer_geom`]).
struct LayerGeom {
	opacity:        f32,
	destination_in: bool,
	/// Filter margin, local px.
	margin:         f32,
	/// Union of the layer's filters' output targets (local px,
	/// [`crate::Spatial::target`]).
	filter_target:  Option<Rect>,
	/// Texels per local px.
	scale:          f32,
	/// Producer-chosen raster translation, wrapped into one texel.
	offset:         Option<[f32; 2]>,
	/// Texel rect of what the parent can see.
	need:           [i64; 4],
	/// Texel rect of the layer's whole content.
	full:           [i64; 4],
}

impl LayerGeom {
	/// Phase of the texel grid: texel edges sit at local `(n - f) / scale`.
	fn phase(&self) -> [f32; 2] {
		self.offset.unwrap_or([0.0; 2])
	}

	/// Local px of the top-left of texel rect `r`.
	fn origin_of(&self, r: [i64; 4]) -> [f32; 2] {
		let [fx, fy] = self.phase();
		[(r[0] as f32 - fx) / self.scale, (r[1] as f32 - fy) / self.scale]
	}
}

/// The raster geometry of `layer` under a surface whose visible rect is
/// `visible` at `parent` texels per logical px, `to_parent` mapping the
/// layer's px into the surface's (`device` the frame's device scale, `max`
/// the texture size limit); `None` when the layer cannot show: transparent
/// (unless it erases its destination) or entirely outside `visible`.
fn layer_geom(
	layer: &Layer,
	to_parent: &Mat4,
	visible: &Rect,
	parent: f32,
	device: f32,
	max: f32,
) -> Option<LayerGeom> {
	layer_geometry(layer, to_parent, (layer.opacity, &layer.transform), visible, parent, device, max)
}

fn layer_geometry(
	layer: &Layer,
	to_parent: &Mat4,
	(opacity, transform): (f32, &Mat4),
	visible: &Rect,
	parent: f32,
	device: f32,
	max: f32,
) -> Option<LayerGeom> {
	let opacity = if opacity.is_finite() {
		opacity.clamp(0.0, 1.0)
	} else {
		0.0
	};
	let destination_in = layer.blend == BlendMode::DestinationIn;
	let mut full = layer.bounds;
	// A mask's transparent area still erases its destination. Its own
	// content clips must not shrink the area the composite acts upon.
	if !destination_in {
		if let Some((r, _)) = &layer.clip {
			full = full.intersect(r);
		}
		if let Some(shape) = &layer.shape {
			full = full.intersect(&shape.bounds());
		}
	}
	let margin = filter_margin(&layer.filters);
	let mut content = full;
	let filter_target = layer
		.filters
		.iter()
		.filter_map(|filter| match filter {
			Filter::Custom { kind, params, .. } => kind.target(params),
			_ => None,
		})
		.reduce(|a, b| a.union(&b));
	if filter_target.is_none()
		&& let Some(v) = inverse_bounds(to_parent, visible)
	{
		content = content.intersect(&v.outset(margin));
	}
	if content.is_empty() || (opacity <= 0.0 && !destination_in) {
		return None;
	}
	let area = filter_target
		.map_or(content, |target| content.union(&target))
		.outset(margin);
	let full_area = filter_target
		.map_or(full, |target| full.union(&target))
		.outset(margin);
	let scale = layer_scale(layer, transform, parent, device, &area, max);
	let offset = layer
		.raster_offset
		.filter(|o| o[0].is_finite() && o[1].is_finite())
		.map(|o| [o[0].rem_euclid(1.0), o[1].rem_euclid(1.0)]);
	let phase = offset.unwrap_or([0.0; 2]);
	Some(LayerGeom {
		opacity,
		destination_in,
		margin,
		filter_target,
		scale,
		offset,
		need: texel_rect(&area, scale, phase, max),
		full: texel_rect(&full_area, scale, phase, max),
	})
}

/// Structural inputs to the window graph: reference visibility and whether
/// its final pass may draw fragments over the root. Command positions and the
/// total length capture ordinary paint between or after references.
pub(crate) fn fragment_layout(scene: &Scene) -> u64 {
	let mut h = stencil_hash::hasher();
	if scene.structure_to_last_fragment().is_empty() {
		return h.finish();
	}
	h.write_usize(scene.cmds.len());
	for &at in scene.structure() {
		h.write_u32(at);
		match &scene.cmds[at as usize] {
			Cmd::Fragment { rect, .. } => {
				h.write_u8(0);
				rect.feed(&mut h);
			},
			Cmd::PushLayer(layer) => {
				h.write_u8(1);
				layer.bounds.feed(&mut h);
				layer.transform.feed(&mut h);
				layer.opacity.feed(&mut h);
				layer.clip.as_ref().map(|(rect, _)| *rect).feed(&mut h);
				layer.shape.as_ref().map(ShapeSet::bounds).feed(&mut h);
				layer.blend.feed(&mut h);
				layer.raster_scale.feed(&mut h);
				layer.raster_offset.feed(&mut h);
				layer.raster_hold.feed(&mut h);
				layer.filters.as_slice().feed(&mut h);
				layer.backdrop.is_empty().feed(&mut h);
				layer.slot.hash(&mut h);
			},
			Cmd::PopLayer => h.write_u8(2),
			Cmd::PushClip(rect, radii) => {
				h.write_u8(3);
				rect.feed(&mut h);
				radii.is_zero().feed(&mut h);
			},
			Cmd::PushPathClip { .. } => h.write_u8(4),
			Cmd::PopClip => h.write_u8(5),
			_ => unreachable!("the scene's structure only indexes structural commands"),
		}
	}
	h.finish()
}

/// Slots that can change a reference's visibility or raster geometry.
/// Slots in scenes without references or after the last one cannot.
pub(crate) fn fragment_slots(scene: &Scene) -> impl Iterator<Item = SlotId> + '_ {
	scene
		.structure_to_last_fragment()
		.iter()
		.filter_map(|&at| match &scene.cmds[at as usize] {
			Cmd::PushLayer(layer) => layer.slot,
			_ => None,
		})
}

/// Calls `f` with every fragment reference of `scene` that can show, the
/// device scale it draws at and the visible rect around it (its clips'
/// bounds) in the fragment's local px, unclipped to the fragment (what its
/// canvas's window must hold), walking layers like planning does: the top
/// level is `bounds` (logical px) at `base` texels per logical px, layers
/// take their raster densities ([`layer_scale`]),
/// transparent layers and those outside what their parent shows are
/// skipped, and a reference counts when its rect meets the visible rect
/// around it. Layer surfaces are taken at their cached extent (a superset
/// of what planning sees), so every reference planning composites is
/// reported, with every part of it planning can composite. `device` is the
/// frame's device scale, `max` the texture size limit.
///
/// The scene of a fragment met by an earlier walk on this thread is walked
/// once per set of these parameters and slot values ([`Analysed`]); asked
/// again, its references are reported from what that walk found.
pub fn fragment_refs(
	scene: &Scene,
	bounds: Rect,
	base: f32,
	device: f32,
	max: f32,
	slots: &Slots,
	f: &mut dyn FnMut(&Arc<Fragment>, f32, Rect),
) {
	// Nothing past the last reference can report one, and only the layers
	// and clips around a reference decide what shows of it.
	let structure = scene.structure_to_last_fragment();
	if structure.is_empty() {
		return;
	}
	let at = ptr::from_ref(scene).addr();
	let params = [bounds.x, bounds.y, bounds.w, bounds.h, base, device, max].map(f32::to_bits);
	let (known, found) = ANALYSED.with_borrow(|analysed| analysed.recall(at, &params, slots));
	if let Some(refs) = found {
		for seen in refs.iter() {
			if let Cmd::Fragment { fragment, .. } = &scene.cmds[seen.cmd as usize] {
				f(fragment, seen.scale, seen.visible);
			}
		}
		return;
	}
	let mut walked = known.then(Walked::default);
	walk_refs(&scene.cmds, structure, bounds, base, device, max, slots, walked.as_mut(), f);
	if let Some(walked) = walked {
		ANALYSED.with_borrow_mut(|analysed| analysed.keep(at, params, walked));
	}
}

/// A fragment reference a walk reported: its command in the scene, the
/// device scale it draws at and the visible rect around it in the
/// fragment's local px.
#[derive(Clone, Copy, Debug)]
struct Seen {
	cmd:     u32,
	scale:   f32,
	visible: Rect,
}

/// What a walk of a fragment's scene read besides the scene and found.
#[derive(Debug, Default)]
struct Walked {
	/// The slots of the layers it resolved, each with the hash of its value
	/// then ([`Slots::hash`]).
	slots: Vec<(SlotId, u64)>,
	refs:  Vec<Seen>,
}

/// A fragment whose scene [`fragment_refs`] may be asked about, and what its
/// last walk found. An `Arc<Fragment>` never changes, so the references
/// found hold while everything else the walk read does: the parameters
/// (compared by their bits) and the values of the slots its layers name
/// (by their hashes, as the canvases' own dependencies are). Anything else
/// walks again and replaces what was found.
#[derive(Debug)]
struct Analysed {
	/// Keeps the fragment's address from being reused while this entry
	/// names its scene by it.
	pin:   Weak<Fragment>,
	found: Option<(Bits, Vec<(SlotId, u64)>, Rc<[Seen]>)>,
}

/// Bits of a walk's `bounds`, `base`, `device` and `max`.
type Bits = [u32; 7];

/// The fragments whose scenes hold references themselves, as met by the
/// walks of this thread, by the address of their scene.
#[derive(Debug, Default)]
struct Analyses {
	by_scene: HashMap<usize, Analysed>,
	/// Entries at which those of dropped fragments are next looked for.
	sweep:    usize,
}

impl Analyses {
	/// Whether the scene at `scene` is a known fragment's, and its
	/// references when its last walk read what a walk would read now.
	fn recall(&self, scene: usize, params: &Bits, slots: &Slots) -> (bool, Option<Rc<[Seen]>>) {
		let Some(known) = self.by_scene.get(&scene) else {
			return (false, None);
		};
		let found = known
			.found
			.as_ref()
			.filter(|(bits, read, _)| {
				bits == params && read.iter().all(|&(id, hash)| slots.hash(id) == hash)
			})
			.map(|(.., refs)| Rc::clone(refs));
		(true, found)
	}

	/// Makes `fragment`'s scene known, so that its next walk is kept.
	fn pin(&mut self, fragment: &Arc<Fragment>) {
		let scene = ptr::from_ref(&fragment.scene).addr();
		if self.by_scene.contains_key(&scene) {
			return;
		}
		if self.by_scene.len() >= self.sweep {
			self
				.by_scene
				.retain(|_, known| known.pin.strong_count() > 0);
			self.sweep = (self.by_scene.len() * 2).max(16);
		}
		self
			.by_scene
			.insert(scene, Analysed { pin: Arc::downgrade(fragment), found: None });
	}

	/// Keeps what a walk of the known scene at `scene` found.
	fn keep(&mut self, scene: usize, params: Bits, walked: Walked) {
		if let Some(known) = self.by_scene.get_mut(&scene) {
			known.found = Some((params, walked.slots, walked.refs.into()));
		}
	}
}

thread_local! {
	/// What [`fragment_refs`] found on this thread (the one scheduling
	/// fragment canvases).
	static ANALYSED: RefCell<Analyses> = RefCell::new(Analyses::default());
}

#[cfg(test)]
thread_local! {
	/// Walks [`walk_refs`] made on this thread.
	static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`fragment_refs`] by walking the commands of `cmds` (a scene's) that
/// `structure` lists: its layers, clips and references up to the last
/// reference (`Scene::structure_to_last_fragment`), never what it draws
/// between them. With `walked`, records there what it finds and the slot
/// values it reads.
fn walk_refs(
	cmds: &[Cmd],
	structure: &[u32],
	bounds: Rect,
	base: f32,
	device: f32,
	max: f32,
	slots: &Slots,
	mut walked: Option<&mut Walked>,
	f: &mut dyn FnMut(&Arc<Fragment>, f32, Rect),
) {
	/// A surface of the walk: its density and where its visible rects start
	/// in the walk's stack of them (the first is the surface's own).
	struct Level {
		scale: f32,
		clips: usize,
	}
	#[cfg(test)]
	WALKS.set(WALKS.get() + 1);
	let mut levels = vec![Level { scale: base, clips: 0 }];
	// The visible rect of every clip open on a surface being walked: the
	// last is the one around the next command.
	let mut clips = vec![bounds];
	// Depth of nested layers inside a skipped one.
	let mut skipped = 0_usize;
	for &at in structure {
		let cmd = &cmds[at as usize];
		if skipped > 0 {
			match cmd {
				Cmd::PushLayer(_) => skipped += 1,
				Cmd::PopLayer => skipped -= 1,
				_ => {},
			}
			continue;
		}
		match cmd {
			Cmd::PushLayer(layer) => {
				let (Some(level), Some(visible)) = (levels.last(), clips.last()) else {
					return;
				};
				if let (Some(walked), Some(id)) = (walked.as_deref_mut(), layer.slot) {
					walked.slots.push((id, slots.hash(id)));
				}
				let values = slots.values(layer);
				let Some(g) =
					layer_geometry(layer, values.1, values, visible, level.scale, device, max)
				else {
					skipped = 1;
					continue;
				};
				let rect = expand(g.need, g.full, max);
				let origin = g.origin_of(rect);
				let mut clip =
					Rect::new(origin[0], origin[1], rect[2] as f32 / g.scale, rect[3] as f32 / g.scale);
				if let Some((r, _)) = &layer.clip {
					clip = clip.intersect(r);
				}
				if let Some(shape) = &layer.shape {
					clip = clip.intersect(&shape.bounds());
				}
				levels.push(Level { scale: g.scale, clips: clips.len() });
				clips.push(clip);
			},
			Cmd::PopLayer => {
				if levels.len() > 1
					&& let Some(level) = levels.pop()
				{
					clips.truncate(level.clips);
				}
			},
			Cmd::PushClip(rect, _) => {
				if let Some(visible) = clips.last() {
					let clip = visible.intersect(rect);
					clips.push(clip);
				}
			},
			// Curved clips keep what is visible (a superset).
			Cmd::PushPathClip { .. } => {
				if let Some(&visible) = clips.last() {
					clips.push(visible);
				}
			},
			Cmd::PopClip => {
				if levels
					.last()
					.is_some_and(|level| clips.len() > level.clips + 1)
				{
					clips.pop();
				}
			},
			Cmd::Fragment { rect, fragment } => {
				let (Some(level), Some(visible)) = (levels.last(), clips.last()) else {
					return;
				};
				// A fragment drawing fragments is asked about in turn.
				if fragment.scene.fragments().next().is_some() {
					ANALYSED.with_borrow_mut(|analysed| analysed.pin(fragment));
				}
				let [w, h] = fragment.size;
				let k = (rect.w / w).abs().max((rect.h / h).abs());
				if k.is_finite() && k > 0.0 && fragment_shows(rect, visible) {
					let scale = level.scale * k;
					let local = local_visible(rect, fragment.size, visible);
					if let Some(walked) = walked.as_deref_mut() {
						walked.refs.push(Seen { cmd: at, scale, visible: local });
					}
					f(fragment, scale, local);
				}
			},
			_ => {},
		}
	}
}

/// Whether a fragment drawn over `rect` meets the `visible` rect around it.
fn fragment_shows(rect: &Rect, visible: &Rect) -> bool {
	!rect.is_empty() && rect.intersects(visible)
}

/// The `visible` rect around a fragment of `size` drawn over `rect` (not
/// empty), in the fragment's local px.
fn local_visible(rect: &Rect, size: [f32; 2], visible: &Rect) -> Rect {
	let (sx, sy) = (size[0] / rect.w, size[1] / rect.h);
	let x = [(visible.x - rect.x) * sx, (visible.right() - rect.x) * sx];
	let y = [(visible.y - rect.y) * sy, (visible.bottom() - rect.y) * sy];
	Rect::new(x[0].min(x[1]), y[0].min(y[1]), (x[1] - x[0]).abs(), (y[1] - y[0]).abs())
}

/// Points the last op at `to` when it is a filter pass writing `from` (so a
/// result lands in its cache entry without a copy); false otherwise.
fn retarget_last(ops: &mut [Op], from: Tex, to: Tex) -> bool {
	if let Some(Op::Filter { target, .. } | Op::Extract { target, .. }) = ops.last_mut()
		&& *target == from
	{
		*target = to;
		return true;
	}
	false
}

/// Slot alignment and guard band (texels) of a backdrop atlas filtered by
/// `filters` at `scale`: slots start on multiples of the blurs' deepest
/// downsampling factor, so every level's texel grid is the one a lone
/// region gets, and keep [`SLOT_GUARD`] texels of that level around them.
fn slot_spacing(filters: &[Filter], scale: f32) -> (u32, u32) {
	let mut align = 1_u32;
	for f in filters {
		let sigma = match f {
			Filter::Blur(s) => *s,
			Filter::Displacement { pre_blur, .. } => *pre_blur,
			Filter::Custom { kind, params, .. } => match kind.pre_blur(params) {
				Some(sigma) => sigma,
				None => continue,
			},
			_ => continue,
		};
		// The halvings `Canvas::blur` does (it stops at sigma 4).
		let mut s = sigma * scale;
		let mut factor = 1_u32;
		while s > 4.0 && factor < 4096 {
			s *= 0.5;
			factor *= 2;
		}
		align = align.max(factor);
	}
	(align, SLOT_GUARD * align)
}

/// Shelf-packs `cells` (`[w, h]`, multiples of a common alignment), tallest
/// first, into rows about as wide as the atlas ends up tall. Returns each
/// cell's origin and the used extent.
fn pack(cells: &[[u32; 2]], max: u32) -> (Vec<[u32; 2]>, [u32; 2]) {
	let area: u64 = cells
		.iter()
		.map(|c| u64::from(c[0]) * u64::from(c[1]))
		.sum();
	let widest = cells.iter().map(|c| c[0]).max().unwrap_or(1);
	let side = ((area as f64 * 1.2).sqrt().ceil() as u32).div_ceil(128) * 128;
	let width = side.max(widest).min(max);
	let mut order: Vec<usize> = (0..cells.len()).collect();
	order.sort_by_key(|&i| std::cmp::Reverse(cells[i][1]));
	let mut at = vec![[0, 0]; cells.len()];
	let (mut x, mut y, mut row, mut used) = (0, 0, 0, 0);
	for i in order {
		let [w, h] = cells[i];
		if x > 0 && x + w > width {
			y += row;
			x = 0;
			row = 0;
		}
		at[i] = [x, y];
		x += w;
		row = row.max(h);
		used = used.max(x);
	}
	(at, [used, y + row])
}

/// Texel rect `r` moved by `by` texels.
const fn shift(r: [i64; 4], by: [i64; 2]) -> [i64; 4] {
	[r[0] + by[0], r[1] + by[1], r[2], r[3]]
}

/// Whether texel rect `outer` covers `inner`.
const fn contains(outer: [i64; 4], inner: [i64; 4]) -> bool {
	let (outer_right, outer_bottom) = (outer[0] + outer[2], outer[1] + outer[3]);
	let (inner_right, inner_bottom) = (inner[0] + inner[2], inner[1] + inner[3]);
	outer[0] <= inner[0]
		&& outer[1] <= inner[1]
		&& outer_right >= inner_right
		&& outer_bottom >= inner_bottom
}

/// Bounds of `r` (local) mapped through `m` into parent px; `None` when a
/// corner falls behind the eye.
fn project_bounds(m: &Mat4, r: &Rect) -> Option<Rect> {
	// Most composites only move or scale along the axes: two corners decide.
	if let Some((sx, sy, tx, ty)) = axis_aligned(m) {
		let (x0, x1) = (r.x * sx + tx, r.right() * sx + tx);
		let (y0, y1) = (r.y * sy + ty, r.bottom() * sy + ty);
		return Some(Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()));
	}
	let mut out: Option<Rect> = None;
	for (x, y) in corners(r) {
		let h = *m * Vec4::new(x, y, 0.0, 1.0);
		if h.w <= 1e-6 {
			return None;
		}
		let p = Rect::new(h.x / h.w, h.y / h.w, 0.0, 0.0);
		out = Some(out.map_or(p, |o| o.union(&p)));
	}
	out
}

/// Fragment damage items keep their previous projection when only what the
/// child shows changed. A new transform, raster window, filter reach or
/// fallback surface bounds gets its own projection.
#[derive(Debug, Default)]
pub(crate) struct FragmentTiles {
	frame:     u64,
	bounds:    HashMap<TileProjection, ProjectedTiles>,
	#[cfg(test)]
	projected: usize,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct TileProjection {
	matrix:   [u32; 16],
	origin:   [u32; 2],
	src:      [u32; 4],
	fallback: [u32; 4],
	scale:    u32,
	spread:   u32,
	columns:  u32,
	count:    usize,
}

#[derive(Debug)]
struct ProjectedTiles {
	used:  u64,
	rects: Box<[Option<Rect>]>,
}

fn project_fragment_tile(
	matrix: &Mat4,
	origin: [f32; 2],
	src: Rect,
	fallback: Rect,
	(tile, spread, columns): (f32, f32, u32),
	i: usize,
) -> Option<Rect> {
	let (x, y) = ((i as u32 % columns) as f32, (i as u32 / columns) as f32);
	let local = Rect::new(origin[0] + x * tile, origin[1] + y * tile, tile, tile)
		.outset(spread)
		.intersect(&src);
	(!local.is_empty()).then(|| project_bounds(matrix, &local).unwrap_or(fallback))
}

impl FragmentTiles {
	fn items(
		&mut self,
		frame: u64,
		matrix: &Mat4,
		origin: [f32; 2],
		src: Rect,
		fallback: Rect,
		(scale, spread, columns): (f32, f32, u32),
		hashes: &[u64],
	) -> impl Iterator<Item = (usize, Rect, u64)> {
		if self.frame != frame {
			let before = std::mem::replace(&mut self.frame, frame);
			self.bounds.retain(|_, p| p.used == before);
		}
		let key = TileProjection {
			matrix: matrix.to_cols_array().map(f32::to_bits),
			origin: origin.map(f32::to_bits),
			src: r4(&src).map(f32::to_bits),
			fallback: r4(&fallback).map(f32::to_bits),
			scale: scale.to_bits(),
			spread: spread.to_bits(),
			columns,
			count: hashes.len(),
		};
		let tiles = self.bounds.entry(key).or_insert_with(|| {
			#[cfg(test)]
			{
				self.projected += hashes.len();
			}
			let t = crate::damage::TILE as f32 / scale;
			let rects = (0..hashes.len())
				.map(|i| project_fragment_tile(matrix, origin, src, fallback, (t, spread, columns), i))
				.collect();
			ProjectedTiles { used: frame, rects }
		});
		tiles.used = frame;
		tiles
			.rects
			.iter()
			.zip(hashes.iter().copied())
			.enumerate()
			.filter_map(|(i, (bounds, hash))| bounds.map(|r| (i, r, hash)))
	}
}

/// Tag of a registered paint kind's record (`Self::push_paint`): `[tag,
/// kind, origin.xy]`, its data rows after it. No built-in paint record
/// starts with a negative tag.
const CUSTOM_PAINT: f32 = -1.0;

/// Conservative spatial sampling margin in local px. Filters with an output
/// target ([`crate::Spatial::target`]) also require the union of the source
/// and target rectangles (not a scalar margin).
pub fn filter_margin(filters: &[Filter]) -> f32 {
	filters
		.iter()
		.map(|f| match f {
			Filter::Blur(s) => 3.0 * s.max(0.0),
			Filter::DropShadow { offset, sigma, .. } => {
				3.0 * sigma.max(0.0) + offset[0].abs().max(offset[1].abs())
			},
			Filter::Displacement { scale, pre_blur, .. } => {
				3.0 * pre_blur.max(0.0) + scale.iter().fold(0.0_f32, |m, s| m.max(s.abs())) * 0.5
			},
			Filter::Custom { kind, params, .. } => kind.margin(params).max(0.0),
			Filter::ColorMatrix(_)
			| Filter::LuminanceToAlpha
			| Filter::Saturate(_)
			| Filter::Brightness(_)
			| Filter::Opacity(_) => 0.0,
		})
		.sum()
}

/// CSS `saturate()` rows (Filter Effects 1 §feColorMatrix).
fn saturate_rows(s: f32) -> [[f32; 5]; 4] {
	[
		[0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0.0, 0.0],
		[0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0.0, 0.0],
		[0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0.0, 0.0],
		[0.0, 0.0, 0.0, 1.0, 0.0],
	]
}

const fn diag(r: f32, g: f32, b: f32, a: f32) -> [[f32; 5]; 4] {
	[[r, 0.0, 0.0, 0.0, 0.0], [0.0, g, 0.0, 0.0, 0.0], [0.0, 0.0, b, 0.0, 0.0], [
		0.0, 0.0, 0.0, a, 0.0,
	]]
}

impl Canvas {
	/// Plans `scene` into `self.ops` for `view` after its prepass
	/// ([`Canvas::prepare`]: content hashes, glyphs in the atlas),
	/// compositing the canvases of the fragments it references from `frags`
	/// (`me`: the fragment this canvas draws, if any). Reads the shared
	/// state only, except where `sh` grants write
	/// access (SVG rasters and render nodes, planned on the caller's
	/// thread).
	pub(crate) fn plan(
		&mut self,
		sh: &mut Access<'_>,
		device: &gpu::Device,
		frags: &FragViews,
		me: Option<FragmentId>,
		scene: &Scene,
		mut view: View,
	) {
		let View { px: [w, h], scale, device: device_scale, clear, clip, window, drawable } = view;
		let key = view_key(&view);
		self.replay.reset();
		self.leaves.begin(me.is_some() && drawable.is_none());
		self.timings.created = 0;
		self.timings.backdrops = 0;
		self.missing = 0;
		self.turbulence_passes.clear();
		#[cfg(feature = "custom-gpu")]
		self.node_passes.clear();
		self.path_tiles.begin();
		// The last plan's instances and glyph runs stay readable for reuse.
		std::mem::swap(&mut self.prims, &mut self.prev_prims);
		self.prims.clear();
		std::mem::swap(&mut self.runs, &mut self.prev_runs);
		self.runs.clear();
		std::mem::swap(&mut self.layers, &mut self.prev_layers);
		self.layers.clear();
		self.comps.clear();
		self.data.clear();
		self.globals.clear();
		self.fparams.clear();
		self.ops.clear();
		let root = Tex::Frame;
		let c = clear.clamp().premultiply().0.map(f64::from);
		self.frame_dims = view.frame_dims(sh.max_dim);
		if drawable.is_none() {
			self.ensure_frame(sh, device, view);
		}
		// Leaves drawn by the last plan of this view into this frame are
		// deferred (`Leaves`): its tiles and items describe what the frame
		// shows. Not under backdrops, which read what is drawn so far.
		self.leaves.on = self.leaves.track
			&& !self.full_redraw
			&& !self.hashes.backdrops
			&& self.leaves.view == Some(key)
			&& !self.leaves.prev.is_empty();
		#[cfg(test)]
		{
			self.leaves.on &= !self.leaves.whole;
		}
		let mut fill = FParams::new(fmode::FILL);
		fill.v[0] = clear.clamp().premultiply().0;
		self.clear_params = self.push_fparams(fill);
		// A fragment canvas's frame holds its window: the root surface starts
		// there, and everything outside it is culled.
		let origin = window.map_or_default(|v| v.at.map(|t| t as f32 / scale));
		let mut surf = self.new_surf(sh, root, origin, [w, h], scale, c, 0);
		// Glyph keys and bearings are baked at the frame's device density
		// (a fragment's canvas may raster below it, like a scaled layer).
		surf.glyph_scale = device_scale;
		self.root_reads.clear();
		self.read_mid.clear();
		self.read_mid.push(false);
		if self.items.is_empty() {
			self.items.push(Vec::new());
		}
		self.items[0].clear();
		if self.nested.is_empty() {
			self.nested.push(Vec::new());
		}
		self.nested[0].clear();
		self.hold = 0;
		self.chain.clear();
		self.chain.push(ChainSurf {
			target: root,
			origin,
			extent: [w, h],
			scale,
			to_parent: Mat4::IDENTITY,
			see_through: false,
			anchor: [0.0; 2],
		});
		if let Some(r) = clip {
			self.push_clip(&mut surf, r, Radii::ZERO);
		}
		let mut cx = Cx { device, scene, scale: device_scale, frags, me };
		let mut cursor = 0;
		let span = tracing::trace_span!("plan_cmds", commands = scene.cmds.len()).entered();
		self.plan_cmds(&mut cx, sh, &mut cursor, &mut surf, true);
		self.flush_backdrops(device, sh, &mut surf);
		let damaged = self.plan_deferred(&cx, sh, &mut surf, [w, h], origin, scale);
		self.emit(surf);
		if let Some(origin) = drawable {
			// A fresh drawable can serve as the frame only if the last pass
			// completely defines it and preceding work never touches it.
			view.drawable = match self.ops.split_last() {
				Some((Op::Pass { target: Tex::Frame, globals, clear: Some(_), draws, .. }, prefix))
					if draws.iter().all(|d| d.tex != root)
						&& !prefix.iter().any(|op| op_touches(op, root)) =>
				{
					self.globals[*globals as usize / SLOT as usize].viewport = origin.map(|v| v as f32);
					Some(origin)
				},
				_ => None,
			};
			self.ensure_frame(sh, device, view);
		}
		drop(span);
		if !damaged {
			let _span = tracing::trace_span!("damage").entered();
			self.damage([w, h], origin, scale);
		}
		self.plan_msaa(sh, device);
		self.leaves.view = self.leaves.track.then_some(key);
		// Replayable while it drew only into its frame, from targets that
		// outlive the frame.
		#[cfg(feature = "custom-gpu")]
		let nodes = self.node_passes.is_empty();
		#[cfg(not(feature = "custom-gpu"))]
		let nodes = true;
		let framed = self.ops.iter().all(|op| {
			matches!(op, Op::Pass { target: Tex::Frame, draws, .. } if draws.iter().all(|d| {
				matches!(d.tex, Tex::Dummy | Tex::Image(_) | Tex::Fragment(_) | Tex::Cache(_))
			}))
		});
		let r = &mut self.replay;
		r.ok &= me.is_some()
			&& view.drawable.is_none()
			&& self.missing == 0
			&& self.root_reads.is_empty()
			&& self.turbulence_passes.is_empty()
			&& nodes
			&& framed;
		r.view = key;
		r.epoch = sh.atlas.epoch();
		r.binds = bind_epoch(sh);
		r.samples = sh.pipes.passes().samples;
		if r.ok {
			r.record_slots(scene.own_slots(), &sh.slots);
		}
	}

	/// Replays the last plan for `view` instead of planning `scene` again
	/// ([`Replay`]): `scene` is the recording it planned, and only what the
	/// canvases it composites at the top level show, or the opacity of
	/// slotted layers it composites at the top level, may have changed. Their
	/// items (and composites) are patched as a plan would record them, the
	/// damage follows from the items, and the ops, instances and data stand
	/// (the frame data too, unless [`Replay::patched`]). False, with nothing
	/// changed, when that does not hold: the canvas then plans.
	pub(crate) fn replay_plan(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		frags: &FragViews,
		scene: &Scene,
		view: View,
	) -> bool {
		let r = &self.replay;
		// A full redraw follows caches reset (`drop_rasters`): plan.
		if !r.ok
			|| self.full_redraw
			|| r.view != view_key(&view)
			|| r.epoch != sh.atlas.epoch()
			|| r.binds != bind_epoch(sh)
			|| r.samples != sh.pipes.passes().samples
		{
			return false;
		}
		// A slot whose value changed may drive only layers composited from a
		// raster at the top level; `r.slots` holds the ones that also drive
		// other layers.
		for &(slot, was) in &r.slots {
			if sh.slots.hash(slot) != was {
				return false;
			}
		}
		// Only their opacity may change, without one ceasing to show or
		// turning opaque (a plan could then fold it).
		for site in &r.sites {
			let Some(Cmd::PushLayer(layer)) = scene.cmds.get(site.cmd) else {
				return false;
			};
			let layer = sh.slots.resolve(layer);
			let opacity = opacity_of(&layer);
			if layer.transform != site.transform
				|| opacity <= 0.0
				|| (site.opacity < 1.0 && opacity >= 1.0)
			{
				return false;
			}
		}
		for u in &r.uses {
			let Some(p) = frags.get(u.id).filter(|p| !p.blank) else {
				return false;
			};
			let seen = Composited::of(p);
			if !seen.placed_alike(&u.seen)
				|| r.tiles[u.tiles.clone()]
					.iter()
					.any(|&t| t as usize >= p.tiles.len())
			{
				return false;
			}
		}
		let _span = tracing::trace_span!("replay", commands = scene.cmds.len()).entered();
		// Patch the items (and composites), noting what they held.
		let Replay { uses, tiles, sites, hashes, undo, undo_comps, .. } = &mut self.replay;
		undo.clear();
		undo_comps.clear();
		let items = &mut self.items[0];
		for u in uses.iter() {
			let Some(p) = frags
				.get(u.id)
				.filter(|p| p.generation != u.seen.generation)
			else {
				continue;
			};
			for (at, &t) in u.items.clone().zip(&tiles[u.tiles.clone()]) {
				undo.push((at, items[at].1));
				items[at].1 = mix(p.tiles[t as usize], u.how);
			}
		}
		for site in sites.iter() {
			let Some(Cmd::PushLayer(layer)) = scene.cmds.get(site.cmd) else {
				continue;
			};
			let layer = sh.slots.resolve(layer);
			let opacity = opacity_of(&layer);
			if opacity.to_bits() == site.opacity.to_bits() {
				continue;
			}
			// What `plan_layer` composites and records, at the new opacity.
			let params = &mut self.comps[site.comp].params;
			undo_comps.push((site.comp, params[0]));
			params[0] = opacity;
			let how = mix(site.placed, composite_look(&layer, &sh.images));
			let mut inside = hashes[site.hashes.clone()].iter();
			for (k, at) in site.items.clone().enumerate() {
				let hash = match site.key {
					Some(key) if k == 0 => mix(key, mix(how, site.clip)),
					_ => {
						let Some(&h) = inside.next() else {
							break;
						};
						mix(mix(h, how), site.clip)
					},
				};
				undo.push((at, items[at].1));
				items[at].1 = hash;
			}
		}
		// The damage of the patched items, unless it reaches leaves the last
		// (partial) plan left out: they have no draws to redraw it with.
		let View { px, scale, window, .. } = view;
		let origin = window.map_or_default(|v| v.at.map(|t| t as f32 / scale));
		let redraw = self.damage_rects(px, origin, scale, self.full_redraw);
		let kept = &self.leaves.kept_bounds;
		let clash = !kept.is_empty()
			&& redraw.as_ref().is_none_or(|rects| {
				rects_union(rects).is_some_and(|u| {
					kept.iter().any(|b| {
						crate::canvas::bounds_reach(b, origin, scale, u)
							&& (rects.len() == 1
								|| rects
									.iter()
									.any(|&r| crate::canvas::bounds_reach(b, origin, scale, r)))
					})
				})
			});
		if clash {
			for &(at, hash) in self.replay.undo.iter().rev() {
				self.items[0][at].1 = hash;
			}
			for &(at, opacity) in self.replay.undo_comps.iter().rev() {
				self.comps[at].params[0] = opacity;
			}
			// The plan to come decides its damage against the tiles as shown.
			if let Some(rects) = redraw {
				self.rect_scratch = rects;
			}
			return false;
		}
		self.full_redraw = false;
		self.redraw = redraw;
		self.timings.full_redraw = self.redraw.is_none();
		std::mem::swap(&mut self.tiles, &mut self.tile_scratch);
		// What the patched plan read.
		let Replay { uses, sites, undo_comps, patched, .. } = &mut self.replay;
		for u in uses.iter_mut() {
			if let Some(p) = frags.get(u.id) {
				u.seen.generation = p.generation;
			}
		}
		for site in sites.iter_mut() {
			if let Some(Cmd::PushLayer(layer)) = scene.cmds.get(site.cmd) {
				site.opacity = opacity_of(&sh.slots.resolve(layer));
			}
		}
		*patched = !undo_comps.is_empty();
		self.timings.created = 0;
		self.timings.backdrops = 0;
		// The cached rasters it composites stay for the frames after.
		let nested = std::mem::take(&mut self.nested[0]);
		for &key in &nested {
			self.keep(sh, key);
		}
		self.nested[0] = nested;
		self.replan_msaa(sh, device);
		true
	}

	/// Ends a partial plan's walk ([`Leaves::on`]): decides the damage from
	/// the items (the deferred leaves' included), then plans the deferred
	/// leaves the damage reaches into their segments, in paint order (all
	/// of them when a backdrop reads the root surface). Returns whether it
	/// decided the damage, as it does when something was deferred.
	fn plan_deferred(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		surf: &mut Surf,
		px: [u32; 2],
		origin: [f32; 2],
		scale: f32,
	) -> bool {
		if self.leaves.deferred.is_empty() {
			return false;
		}
		{
			let _span = tracing::trace_span!("damage").entered();
			self.damage(px, origin, scale);
		}
		let all = !self.root_reads.is_empty() || self.read_mid.first().copied().unwrap_or(true);
		let redraw_union = (!all)
			.then(|| self.redraw.as_deref().and_then(rects_union))
			.flatten();
		let deferred = std::mem::take(&mut self.leaves.deferred);
		let mut segs = std::mem::replace(&mut surf.segs, std::mem::take(&mut self.leaves.segs));
		let clips = std::mem::take(&mut surf.clips);
		for d in &deferred {
			let reached = all
				|| self.redraw.as_ref().is_none_or(|rects| {
					redraw_union.is_some_and(|u| {
						crate::canvas::bounds_reach(&d.bounds, origin, scale, u)
							&& (rects.len() == 1
								|| rects
									.iter()
									.any(|&r| crate::canvas::bounds_reach(&d.bounds, origin, scale, r)))
					})
				});
			if !reached {
				self.leaves.kept += 1;
				self.leaves.kept_bounds.push(d.bounds);
				continue;
			}
			self.leaves.redrawn += 1;
			std::mem::swap(&mut surf.clips, &mut self.leaves.clips[d.clips]);
			surf
				.segs
				.push(Seg::Draws(std::mem::take(&mut self.leaves.draws)));
			surf.pending = None;
			let missing = self.missing;
			self.plan_leaf(cx, sh, surf, d.at);
			std::mem::swap(&mut surf.clips, &mut self.leaves.clips[d.clips]);
			surf.pending = None;
			surf.missing = false;
			if self.missing != missing {
				// Its item stood for it drawn whole: drawn without glyphs the
				// atlas had no room for, the next plan redraws everything and
				// plans it again.
				self.full_redraw = true;
				self.leaves.cur.remove(&d.key);
			}
			let mut drawn = match surf.segs.pop() {
				Some(Seg::Draws(drawn)) => drawn,
				_ => Vec::new(),
			};
			debug_assert!(surf.segs.is_empty(), "a leaf plans into one draw segment");
			if let Some(Seg::Draws(into)) = segs.get_mut(d.seg) {
				for draw in drawn.drain(..) {
					append_draw(into, draw.pipe, draw.tex, draw.range, draw.bounds);
				}
			}
			self.leaves.draws = drawn;
		}
		self.leaves.segs = std::mem::replace(&mut surf.segs, segs);
		surf.clips = clips;
		self.leaves.deferred = deferred;
		true
	}

	/// Decides this frame's redraw of the persistent frame: tiles whose drawn
	/// items changed, plus every root region a recomputed backdrop filter
	/// reads (it must see this frame's pixels there), or all of the frame
	/// when that is most of it ([`crate::damage::whole_if_most`]). `origin`
	/// is the logical px at the frame's top-left.
	fn damage(&mut self, px: [u32; 2], origin: [f32; 2], scale: f32) {
		let full = std::mem::take(&mut self.full_redraw);
		self.redraw = self.damage_rects(px, origin, scale, full);
		self.timings.full_redraw = self.redraw.is_none();
		std::mem::swap(&mut self.tiles, &mut self.tile_scratch);
	}

	/// [`Self::damage`] without deciding it: the root items' tile hashes go
	/// to `tile_scratch`, and the redraw is returned (`None`, all of it,
	/// when `full`). The last redraw's buffer is reused.
	fn damage_rects(
		&mut self,
		[w, h]: [u32; 2],
		origin: [f32; 2],
		scale: f32,
		full: bool,
	) -> Option<Vec<[u32; 4]>> {
		crate::damage::tile_hashes(&self.items[0], origin, scale, [w, h], 0, &mut self.tile_scratch);
		let mut rects = self
			.redraw
			.take()
			.unwrap_or_else(|| std::mem::take(&mut self.rect_scratch));
		rects.clear();
		if full {
			self.rect_scratch = rects;
			None
		} else {
			crate::damage::damaged_tiles(
				&self.tiles,
				&self.tile_scratch,
				[w, h],
				&mut rects,
				&mut self.damage_scratch,
			);
			for r in &self.root_reads {
				let r = r.translate(-origin[0], -origin[1]);
				let x0 = (r.x * scale - 1.0).floor().clamp(0.0, w as f32) as u32;
				let y0 = (r.y * scale - 1.0).floor().clamp(0.0, h as f32) as u32;
				let x1 = (r.right() * scale + 1.0).ceil().clamp(0.0, w as f32) as u32;
				let y1 = (r.bottom() * scale + 1.0).ceil().clamp(0.0, h as f32) as u32;
				if x1 > x0 && y1 > y0 {
					rects.push([x0, y0, x1 - x0, y1 - y0]);
				}
			}
			crate::damage::normalize(&mut rects);
			crate::damage::whole_if_most(&mut rects, [w, h]);
			Some(rects)
		}
	}

	/// What a backdrop filter in `parent` (the top of the chain) reads when
	/// the parent is see-through: draws (in the parent's logical px)
	/// composing the backdrop root's content so far (and any see-through
	/// surface between), then the parent's own draws so far replayed (so the
	/// parent's target is never read mid-render and its passes need not
	/// split; see [`Self::emit`]). `None` when the parent is its own backdrop
	/// root: its target is read directly.
	fn see_through_draws(&mut self, parent: &Surf) -> Option<Vec<Draw>> {
		let n = self.chain.len() - 1;
		if !self.chain[n].see_through {
			return None;
		}
		let (root, maps) = self.chain_maps();
		let mut draws = Vec::new();
		let (mask_kind, mask_geo, mask_base, mask_n) = self.push_mask(None, [0.0, 0.0]);
		for (i, &m) in (root..n).zip(&maps) {
			let s = self.chain[i];
			// Surfaces between the backdrop root and the parent are read
			// mid-render, so their passes must stay in order.
			if let Some(flag) = self.read_mid.get_mut(i) {
				*flag = true;
			}
			let src = Rect::new(
				s.origin[0],
				s.origin[1],
				s.extent[0] as f32 / s.scale,
				s.extent[1] as f32 / s.scale,
			);
			let dims = self.dims_of(s.target);
			let comp = Comp {
				m:      m.to_cols_array(),
				quad:   r4(&src),
				src:    r4(&src),
				shape:  [0.0; 4],
				sr0:    [0.0; 4],
				sr1:    [0.0; 4],
				mask:   mask_geo,
				params: [1.0, 0.0, -1.0, mask_kind],
				extra:  [
					s.extent[0] as f32 / dims[0] as f32,
					s.extent[1] as f32 / dims[1] as f32,
					mask_base,
					mask_n,
				],
			};
			let idx = self.comps.len() as u32;
			self.comps.push(comp);
			// No shape, no clip: never a ShapeSet or retained path.
			let bounds = project_bounds(&m, &src).unwrap_or(parent.bounds);
			append_draw(&mut draws, Pipe::CompPathless, s.target, idx..idx + 1, bounds);
		}
		for seg in &parent.segs {
			if let Seg::Draws(parent_draws) = seg {
				for d in parent_draws {
					append_draw(&mut draws, d.pipe, d.tex, d.range.clone(), d.bounds);
				}
			}
		}
		Some(draws)
	}

	fn new_surf(
		&mut self,
		sh: &Shared,
		target: Tex,
		origin: [f32; 2],
		extent: [u32; 2],
		scale: f32,
		clear: [f64; 4],
		depth: usize,
	) -> Surf {
		let size = [extent[0] as f32, extent[1] as f32];
		let edge = sh.edge;
		let globals = self.push_globals(Globals { origin, size, scale, edge, viewport: [0.0; 2] });
		Surf {
			target,
			origin,
			extent,
			scale,
			single_sample: sh.pipes.passes().samples == 1,
			glyph_scale: scale,
			bounds: Rect::new(origin[0], origin[1], size[0] / scale, size[1] / scale),
			globals,
			clear,
			clips: Vec::new(),
			segs: Vec::new(),
			depth,
			pending: None,
			anchor: [0.0; 2],
			offset: [0.0; 2],
			through: false,
			batch: None,
			missing: false,
			alpha: 1.0,
		}
	}

	/// Appends a finished surface's passes (and interleaved backdrop work).
	/// A see-through surface whose target no backdrop reads mid-render runs
	/// all its backdrop work first and draws in a single pass.
	fn emit(&mut self, surf: Surf) {
		let hoist = surf.through && !self.read_mid.get(surf.depth).copied().unwrap_or(true);
		let Surf { target, extent, globals, clear, mut segs, .. } = surf;
		if hoist {
			let mut draws = Vec::new();
			for seg in segs {
				match seg {
					Seg::Ops(ops) => self.ops.extend(ops),
					Seg::Draws(d) => draws.extend(d),
				}
			}
			segs = vec![Seg::Draws(draws)];
		}
		emit_segs(&mut self.ops, target, extent, globals, clear, segs);
	}

	fn plan_cmds(
		&mut self,
		cx: &mut Cx<'_>,
		sh: &mut Access<'_>,
		cursor: &mut usize,
		surf: &mut Surf,
		top: bool,
	) {
		let scene = cx.scene;
		// Commands are in the scene's local px; the surface's are moved by its
		// offset (see `rebase`).
		let [ox, oy] = surf.offset;
		let moved = |r: &Rect| r.translate(ox, oy);
		let placed = |t: &Affine2| Affine2 { translation: t.translation + Vec2::new(ox, oy), ..*t };
		while *cursor < scene.cmds.len() {
			let at = *cursor;
			let cmd = &scene.cmds[at];
			*cursor += 1;
			surf.pending = None;
			match cmd {
				Cmd::PopLayer => {
					if !top {
						return;
					}
				},
				Cmd::PushLayer(layer) => {
					let layer = sh.slots.resolve(layer);
					self.plan_layer(cx, sh, cursor, surf, &layer, top);
				},
				Cmd::PushClip(rect, radii) => self.push_clip(surf, moved(rect), *radii),
				Cmd::PopClip => {
					surf.clips.pop();
				},
				Cmd::PushPathClip { path, rule, transform } => {
					self.path_clip(surf, path, *rule, placed(transform), self.hashes.cmd[at]);
				},
				// Their uploads stay only while plans ask for them: no replay.
				Cmd::SvgRaster { source, transform } => {
					self.replay.forget();
					self.plan_svg_raster(sh, surf, source, placed(transform));
				},
				#[cfg(feature = "custom-gpu")]
				Cmd::Node { rect, radii, node } => {
					self.replay.forget();
					self.plan_node(sh, surf, moved(rect), *radii, node);
				},
				Cmd::Fragment { rect, fragment } => {
					self.plan_fragment(cx, sh, surf, moved(rect), fragment, top);
				},
				// The root surface's walk.
				_ if top && self.leaves.track => {
					self.top_leaf(cx, sh, surf, at);
					continue;
				},
				_ => self.plan_leaf(cx, sh, surf, at),
			}
			if !matches!(cmd, Cmd::PushLayer(_) | Cmd::Fragment { .. }) {
				self.finish_item(sh, surf, self.hashes.cmd[at]);
			}
		}
	}

	/// Plans top-level leaf command `at` of a fragment canvas's root surface
	/// and records its item ([`Leaves`]), or defers it when the last plan
	/// drew it alike.
	fn top_leaf(&mut self, cx: &Cx<'_>, sh: &Shared, surf: &mut Surf, at: usize) {
		let hash = self.hashes.cmd[at];
		let key = mix(hash, surf.clip_hash());
		if self.leaves.on
			&& let Some(&item) = self.leaves.prev.get(&key)
		{
			self.defer(surf, at, key, item);
			return;
		}
		self.leaves.walked += 1;
		let first = self.items[0].len();
		let missing = self.missing;
		self.plan_leaf(cx, sh, surf, at);
		self.finish_item(sh, surf, hash);
		// A run missing glyphs has an item of this frame's: planned again.
		if self.missing == missing {
			let item = self.items[0].get(first).copied();
			self.leaves.cur.insert(key, item);
		}
	}

	/// Defers top-level leaf `at` (key `key`), which the last plan drew with
	/// `item` ([`Leaves`]): the item stands in the damage, and the leaf's
	/// draws, once planned, join the root surface's segments here.
	fn defer(&mut self, surf: &mut Surf, at: usize, key: u64, item: Option<(Rect, u64)>) {
		self.leaves.cur.insert(key, item);
		// It drew nothing: nothing to plan.
		let Some((bounds, hash)) = item else {
			return;
		};
		self.items[0].push((bounds, hash));
		let leaves = &mut self.leaves;
		// Nothing was drawn since the last deferral: its segment serves.
		let shared = leaves.fresh.is_some_and(|i| {
			i + 1 == surf.segs.len() && matches!(&surf.segs[i], Seg::Draws(d) if d.is_empty())
		});
		let seg = match leaves.deferred.last() {
			Some(last) if shared => last.seg,
			_ => {
				if !matches!(surf.segs.last(), Some(Seg::Draws(_))) {
					surf.segs.push(Seg::Draws(Vec::new()));
				}
				let seg = surf.segs.len() - 1;
				// What is planned from here on draws after the deferred draws.
				surf.segs.push(Seg::Draws(Vec::new()));
				leaves.fresh = Some(surf.segs.len() - 1);
				seg
			},
		};
		// A clip level's data row names it within the plan: the depth and the
		// top's row name the stack.
		let stack = |clips: &[ClipEntry]| clips.last().map(|c| (clips.len(), c.data));
		let same = leaves
			.clips_used
			.checked_sub(1)
			.is_some_and(|last| stack(&leaves.clips[last][..]) == stack(&surf.clips[..]));
		if !same {
			if leaves.clips_used == leaves.clips.len() {
				leaves.clips.push(Vec::new());
			}
			let kept = &mut leaves.clips[leaves.clips_used];
			kept.clear();
			kept.extend(surf.clips.iter().cloned());
			leaves.clips_used += 1;
		}
		let clips = leaves.clips_used - 1;
		leaves
			.deferred
			.push(Deferred { at, key, bounds, seg, clips });
	}

	/// Plans leaf command `at`: one that only draws on `surf`.
	fn plan_leaf(&mut self, cx: &Cx<'_>, sh: &Shared, surf: &mut Surf, at: usize) {
		let scene = cx.scene;
		let scale = surf.scale;
		let [ox, oy] = surf.offset;
		let moved = |r: &Rect| r.translate(ox, oy);
		let placed = |t: &Affine2| Affine2 { translation: t.translation + Vec2::new(ox, oy), ..*t };
		match &scene.cmds[at] {
			Cmd::FillPath { path, rule, transform, paint } => {
				self.path_prim(surf, path, *rule, None, placed(transform), paint);
			},
			Cmd::StrokePath { path, stroke, transform, paint, .. } => {
				self.path_prim(
					surf,
					path,
					crate::FillRule::NonZero,
					Some(stroke),
					placed(transform),
					paint,
				);
			},
			Cmd::FillShape { shape, paint } => self.shape_prim(scale, surf, shape, paint),
			Cmd::GlyphsEffects { range, effects, paint } => {
				self.glyph_run(
					cx,
					sh,
					surf,
					range.clone(),
					Some(effects.clone()),
					paint,
					self.hashes.cmd[at],
				);
			},
			Cmd::Fill { rect, radii, paint } => {
				self.rrect(scale, surf, moved(rect), *radii, paint, [0.0; 4]);
			},
			Cmd::Border { rect, radii, widths, colors, styles } => {
				self.border(scale, surf, moved(rect), *radii, *widths, *colors, *styles);
			},
			Cmd::Ring { rect, radii, width, paint } => {
				if *width > 0.0 {
					self.rrect(scale, surf, moved(rect), *radii, paint, [*width; 4]);
				}
			},
			Cmd::Shadow { rect, radii, shadow } => {
				self.shadow(scale, surf, moved(rect), *radii, shadow);
			},
			Cmd::Glyphs { range, paint } => {
				self.glyph_run(cx, sh, surf, range.clone(), None, paint, self.hashes.cmd[at]);
			},
			Cmd::Image { rect, radii, image, opacity, sampling } => {
				self.image(sh, scale, surf, moved(rect), *radii, image.0, *opacity, *sampling);
			},
			Cmd::Mask { rect, mask, paint } => {
				self.mask_prim(sh, scale, surf, moved(rect), mask.0, paint);
			},
			Cmd::Stroke { points, width, paint, dash, round_caps } => {
				let pts = &scene.points[points.clone()];
				let pts: Cow<'_, [[f32; 2]]> = if surf.offset == [0.0; 2] {
					Cow::Borrowed(pts)
				} else {
					pts.iter().map(|p| [p[0] + ox, p[1] + oy]).collect()
				};
				self.stroke(scale, surf, &pts, *width, paint, dash.as_ref(), *round_caps);
			},
			_ => debug_assert!(false, "command {at} draws beyond its surface"),
		}
	}

	/// Records what the current command drew (if anything) as one item of
	/// `surf`: its bounds and `hash` combined with the active clip chain. A
	/// glyph run missing glyphs gets a hash of its own this frame, so the
	/// next frame, drawing them, redraws its pixels.
	fn finish_item(&mut self, sh: &Shared, surf: &mut Surf, hash: u64) {
		let missing = std::mem::take(&mut surf.missing);
		let Some(bounds) = surf.pending.take() else {
			return;
		};
		let hash = if missing { mix(hash, sh.frame) } else { hash };
		if let Some(items) = self.items.get_mut(surf.depth) {
			items.push((bounds, mix(hash, surf.clip_hash())));
		}
	}

	fn push_data(&mut self, rows: &[[f32; 4]]) -> u32 {
		let at = self.data.len() as u32;
		self.data.extend_from_slice(rows);
		at
	}

	/// Rounded-rect clips need neither retained-path coverage nor `ShapeSet`s.
	/// Links only point backward, as in the shader's clip walk.
	fn pathless_clip(&self, mut clip: u32) -> bool {
		while clip != NONE {
			let record = self.data[clip as usize + 3];
			if record[0] > 0.5 {
				return false;
			}
			if record[1] < 0.0 || record[1] as u32 >= clip {
				break;
			}
			clip = record[1] as u32;
		}
		true
	}

	/// The narrowest pipeline that shades primitive `kind` with `paint`
	/// under the clips it keeps (`pathless`: all rounded rects,
	/// [`clips_pathless`]): [`Pipe::Prim`] for a retained path or under a
	/// path or `ShapeSet` clip.
	fn prim_pipe(&self, kind: u32, pathless: bool, paint: u32) -> Pipe {
		if let Some(kind) = self.custom_paint(paint) {
			return Pipe::Paint(kind);
		}
		if kind != kind::PATH && pathless {
			match kind {
				kind::RRECT if paint == NONE => Pipe::Rect,
				kind::SHADOW => Pipe::Shadow,
				_ => Pipe::PrimPathless,
			}
		} else {
			Pipe::Prim
		}
	}

	/// The registered kind of the paint record at data index `paint`
	/// ([`Self::push_paint`]); `None` for a built-in paint or none.
	fn custom_paint(&self, paint: u32) -> Option<PaintKind> {
		if paint == NONE {
			return None;
		}
		let header = self.data[paint as usize];
		if header[0] != CUSTOM_PAINT {
			return None;
		}
		PaintKind::from_id(header[1] as u16)
	}

	/// The narrowest pipeline that composites `comp` on `surf` with `pipe`'s
	/// blend: a pathless or blit composite for a normal blend whose shape and
	/// clips are rounded rects.
	fn comp_pipe(&self, surf: &Surf, pipe: Pipe, comp: &Comp) -> Pipe {
		if pipe == Pipe::Comp(BlendMode::Normal)
			&& (comp.params[2] < 0.0 || self.pathless_clip(comp.params[2] as u32))
			&& comp.shape[2] >= 0.0
		{
			if self.blit_comp(surf, comp) {
				Pipe::CompBlit
			} else {
				Pipe::CompPathless
			}
		} else {
			pipe
		}
	}

	/// A whole, pixel-aligned raster needs no geometric edge coverage. Keep
	/// fractional transforms, masks, rounded clips and MSAA on the general path.
	fn blit_comp(&self, surf: &Surf, c: &Comp) -> bool {
		if c.params[1] != 0.0
			|| c.params[3] != 0.0
			|| self.globals[surf.globals as usize / SLOT as usize].edge != 1.0
		{
			return false;
		}
		let translation = Mat4::from_translation(glam::Vec3::new(c.m[12], c.m[13], 0.0));
		if c.m != translation.to_cols_array() {
			return false;
		}
		if !rect_contains(c.quad, c.src) {
			return false;
		}
		if c.shape[2] > 0.0
			&& (c.sr0 != [0.0; 4] || c.sr1 != [0.0; 4] || !rect_contains(c.shape, c.src))
		{
			return false;
		}
		let bounds = [c.src[0] + c.m[12], c.src[1] + c.m[13], c.src[2], c.src[3]];
		let clip = if c.params[2] < 0.0 {
			NONE
		} else {
			c.params[2] as u32
		};
		surf.pixel_aligned(bounds) && self.square_clips_contain(clip, bounds)
	}

	/// At pixel-aligned edges every covered pixel center lies at least half a
	/// pixel inside a containing square clip, beyond its coverage ramp.
	fn square_clips_contain(&self, mut clip: u32, bounds: [f32; 4]) -> bool {
		while clip != NONE {
			let at = clip as usize;
			let record = self.data[at + 3];
			if record[0] > 0.5
				|| self.data[at + 1] != [0.0; 4]
				|| self.data[at + 2] != [0.0; 4]
				|| !rect_contains(self.data[at], bounds)
			{
				return false;
			}
			if record[1] < 0.0 || record[1] as u32 >= clip {
				break;
			}
			clip = record[1] as u32;
		}
		true
	}

	/// Antialiasing reach of a clip edge on `surf`, in logical px: a pixel
	/// plus the edge ramp (what [`ClipEntry::rounded`] insets a level's
	/// interior by).
	fn clip_pad(&self, surf: &Surf) -> f32 {
		(1.0
			+ self.globals[surf.globals as usize / SLOT as usize]
				.edge
				.recip())
			/ surf.scale
	}

	fn push_prim(&mut self, surf: &mut Surf, p: Prim, tex: Tex) {
		self.push_prim_quads(surf, p, tex, &[]);
	}

	/// Emits one draw, optionally restricted to disjoint strips of the original
	/// quad.
	fn push_prim_quads(&mut self, surf: &mut Surf, mut p: Prim, tex: Tex, quads: &[Rect]) {
		if surf.alpha < 1.0 {
			// A folded layer's opacity (`Self::folded` admits only what
			// scales with these): an image's own, else the solid color.
			if p.kind == kind::IMAGE {
				p.p0[0] *= surf.alpha;
			} else {
				p.color = faded(p.color, surf.alpha);
			}
		}
		let (kept, _) = kept_clips(&surf.clips, &Span::of(&p.quad));
		p.clip = clip_index(&surf.clips, kept);
		let pipe = match p.kind {
			kind::RRECT if p.paint == NONE && p.p0 == [0.0; 4] => Some(Pipe::Solid),
			kind::IMAGE if p.p0[1] == 0.0 && p.p0[2] == 0.0 => Some(Pipe::Image),
			_ => None,
		};
		let pipe = if let Some(pipe) = pipe
			&& surf.single_sample
			&& p.r0 == [0.0; 4]
			&& p.r1 == [0.0; 4]
			&& surf.pixel_aligned(p.rect)
			&& self.square_clips_contain(p.clip, p.rect)
		{
			// No fringe or clip coverage. The rasterizer supplies the exact edge.
			p.quad = p.rect;
			pipe
		} else {
			match self.prim_pipe(p.kind, clips_pathless(&surf.clips, kept), p.paint) {
				Pipe::Rect if p.p0 == [0.0; 4] => Pipe::Fill,
				pipe => pipe,
			}
		};
		let quad = Rect::new(p.quad[0], p.quad[1], p.quad[2], p.quad[3]);
		surf.touch(quad);
		let start = self.prims.len() as u32;
		if quads.is_empty() {
			self.prims.push(p);
		} else {
			self
				.prims
				.extend(quads.iter().map(|r| Prim { quad: r4(r), ..p }));
		}
		surf.add_draw(pipe, tex, start..self.prims.len() as u32, quad);
	}

	fn push_comp(&mut self, surf: &mut Surf, mut comp: Comp, pipe: Pipe, tex: Tex) {
		// Every composite's first parameter is its opacity.
		comp.params[0] *= surf.alpha;
		let pipe = self.comp_pipe(surf, pipe, &comp);
		if pipe == Pipe::CompBlit {
			// Integer source edges give the padded AA fringe zero coverage.
			// Omit it rather than sampling clamped edge texels outside the source.
			comp.quad = comp.src;
		}
		let m = Mat4::from_cols_array(&comp.m);
		let quad = Rect::new(comp.quad[0], comp.quad[1], comp.quad[2], comp.quad[3]);
		let bounds = project_bounds(&m, &quad).unwrap_or(surf.bounds);
		surf.touch(bounds);
		let idx = self.comps.len() as u32;
		self.comps.push(comp);
		surf.add_draw(pipe, tex, idx..idx + 1, bounds);
	}

	/// Pushes `rect`/`radii` intersected with the current clip. A nested clip
	/// keeps the rounded corners it shares with its ancestors (an
	/// `overflow: hidden` box filling a rounded card stays rounded).
	fn push_clip(&mut self, surf: &mut Surf, rect: Rect, radii: Radii) {
		let (rect, radii) = match surf.clips.last() {
			Some(top) => intersect_rounded((top.rect, top.radii), (rect, radii)),
			None => (rect, radii.clamped(&rect)),
		};
		let (a, b) = radii4(&radii);
		let data = self.push_data(&[r4(&rect), a, b, [0.0, surf.clip_f(), 0.0, 0.0]]);
		let hash = mix(surf.clip_hash(), hash_of(&(rect, radii)));
		let pathless = clips_pathless(&surf.clips, surf.clips.len());
		let pad = self.clip_pad(surf);
		surf
			.clips
			.push(ClipEntry::rounded((rect, radii), [a, b], data, hash, pad, pathless));
	}

	/// Appends the header of a stored path, or the inline grid and its edges
	/// for a placement that cannot use the store. Returns the target bounds
	/// of its bins and its first row; `None` when nothing shows.
	fn push_path(
		&mut self,
		surf: &Surf,
		path: &crate::Path,
		rule: crate::FillRule,
		stroke: Option<&tiny_skia::Stroke>,
		transform: glam::Affine2,
	) -> Option<(Rect, u32)> {
		let visible = surf.visible();
		if visible.is_empty() {
			return None;
		}
		let support = visible.outset(1.0 / surf.scale).intersect(&surf.bounds);
		self
			.path_memo
			.append(path, rule, stroke, transform, support, surf.scale, &mut self.data)
			.or_else(|| {
				self.path_tiles.append(
					path,
					rule,
					stroke,
					transform,
					support,
					surf.scale,
					&mut self.data,
				)
			})
	}

	fn path_prim(
		&mut self,
		surf: &mut Surf,
		path: &crate::Path,
		rule: crate::FillRule,
		stroke: Option<&tiny_skia::Stroke>,
		transform: glam::Affine2,
		paint: &Paint,
	) {
		// Path paints are evaluated in the path's own space.
		let (paint, color) = self.push_paint(paint, [0.0; 2], [0.0; 2], surf.scale);
		if paint == NONE && color.0[3] <= 0.0 {
			return;
		}
		let Some((bounds, base)) = self.push_path(surf, path, rule, stroke, transform) else {
			return;
		};
		let inverse = transform.inverse();
		let mut p = prim(kind::PATH);
		p.quad = r4(&bounds);
		p.paint = paint;
		p.color = color;
		p.extra = base;
		p.p0 = inverse.matrix2.to_cols_array();
		p.p1 = [inverse.translation.x, inverse.translation.y, 0.0, 0.0];
		self.push_prim(surf, p, Tex::Dummy);
	}

	fn path_clip(
		&mut self,
		surf: &mut Surf,
		path: &crate::Path,
		rule: crate::FillRule,
		transform: glam::Affine2,
		hash: u64,
	) {
		let (rect, path_data) = self
			.push_path(surf, path, rule, None, transform)
			.unwrap_or_else(|| (Rect::default(), NONE));
		let data = self.push_data(&[r4(&rect), [0.0; 4], [0.0; 4], [
			2.0,
			surf.clip_f(),
			if path_data == NONE {
				-1.0
			} else {
				path_data as f32
			},
			0.0,
		]]);
		let hash = mix(surf.clip_hash(), hash);
		surf.clips.push(ClipEntry::curved(rect, data, hash));
	}

	/// Pushes the shapes of `shape` moved by `shift` into the current
	/// surface's px.
	fn push_shape(&mut self, shape: &ShapeSet, shift: [f32; 2]) -> u32 {
		let smoothness = if shape.smoothness.is_finite() {
			shape.smoothness.max(0.0)
		} else {
			0.0
		};
		let base = self.push_data(&[[0.0, smoothness, 0.0, 0.0]]);
		let mut count = 0;
		for s in shape.drawn() {
			let (r0, r1) = radii4(&s.radii.clamped(&s.rect));
			let exponent = if s.exponent.is_finite() {
				s.exponent.clamp(2.0, 8.0)
			} else {
				2.0
			};
			let rect = s.rect.translate(shift[0], shift[1]);
			self.push_data(&[r4(&rect), r0, r1, [exponent, 0.0, 0.0, 0.0]]);
			count += 1;
		}
		self.data[base as usize][0] = count as f32;
		base
	}

	fn push_shape_clip(&mut self, surf: &mut Surf, shape: &ShapeSet) {
		let [ox, oy] = surf.offset;
		let shape_index = self.push_shape(shape, surf.offset);
		let rect = shape.bounds().translate(ox, oy).intersect(&surf.visible());
		let data = self.push_data(&[r4(&rect), [0.0; 4], [0.0; 4], [
			1.0,
			surf.clip_f(),
			shape_index as f32,
			0.0,
		]]);
		let hash = mix(surf.clip_hash(), hash_of(shape));
		surf.clips.push(ClipEntry::curved(rect, data, hash));
	}

	fn shape_prim(&mut self, scale: f32, surf: &mut Surf, shape: &ShapeSet, paint: &Paint) {
		let rect = shape.bounds();
		if rect.is_empty() {
			return;
		}
		let rect = rect.translate(surf.offset[0], surf.offset[1]);
		let quad = rect.outset(1.0 / scale);
		if !quad.intersects(&surf.visible()) {
			return;
		}
		let (paint, color) = self.push_paint(paint, [rect.x, rect.y], surf.offset, surf.scale);
		if paint == NONE && color.0[3] <= 0.0 {
			return;
		}
		let mut p = prim(kind::SHAPE);
		p.rect = r4(&rect);
		p.quad = r4(&quad);
		p.extra = self.push_shape(shape, surf.offset);
		p.paint = paint;
		p.color = color;
		self.push_prim(surf, p, Tex::Dummy);
	}

	/// Data index and solid color for a paint drawn at `scale` device px per
	/// logical px; gradient geometry is offset by `origin` (the primitive's
	/// rect origin) unless tiled, an SVG gradient's (in the space the
	/// primitive is evaluated in) by `shift`.
	fn push_paint(
		&mut self,
		paint: &Paint,
		origin: [f32; 2],
		shift: [f32; 2],
		scale: f32,
	) -> (u32, PremulRgba) {
		match paint {
			Paint::Solid(c) => (NONE, c.clamp().premultiply()),
			Paint::Linear(g) => {
				let o = if g.tile.is_some() { [0.0; 2] } else { origin };
				let geo = [g.start[0] + o[0], g.start[1] + o[1], g.end[0] + o[0], g.end[1] + o[1]];
				self.push_gradient(0.0, geo, &g.stops, g.repeating, g.tile, origin)
			},
			Paint::Radial(g) => {
				let o = if g.tile.is_some() { [0.0; 2] } else { origin };
				let geo = [g.center[0] + o[0], g.center[1] + o[1], g.radius[0], g.radius[1]];
				self.push_gradient(1.0, geo, &g.stops, g.repeating, g.tile, origin)
			},
			Paint::Conic(g) => {
				let o = if g.tile.is_some() { [0.0; 2] } else { origin };
				let geo = [g.center[0] + o[0], g.center[1] + o[1], g.angle, 0.0];
				self.push_gradient(2.0, geo, &g.stops, g.repeating, g.tile, origin)
			},
			Paint::SvgGradient(g) => {
				let inv = (Affine2::from_translation(Vec2::from(shift)) * g.transform).inverse();
				if !inv.is_finite() {
					return (NONE, PremulRgba::default());
				}
				let base = self.push_data(&[
					[if g.radial { 6.0 } else { 5.0 }, g.stops.len() as f32, g.spread as f32, 0.0],
					g.geometry,
					g.focus,
					[inv.matrix2.x_axis.x, inv.matrix2.y_axis.x, inv.translation.x, 0.0],
					[inv.matrix2.x_axis.y, inv.matrix2.y_axis.y, inv.translation.y, 0.0],
				]);
				// The shader binary-searches the offsets: keep them ordered.
				let mut previous = f32::NEG_INFINITY;
				for stop in g.stops.iter() {
					previous = stop.offset.max(previous);
					// SVG interpolates straight colors, then premultiplies the
					// result.
					self.push_data(&[[previous, 0.0, 0.0, 0.0], stop.color.clamp().0]);
				}
				(base, PremulRgba::default())
			},
			Paint::Mesh(mesh) => {
				let base = self.push_data(&[
					[3.0, 0.0, 0.0, flag(mesh.tile.is_some())],
					paint_tile(mesh.tile, origin),
					paint_tile_meta(mesh.tile),
				]);
				let Some((count, bins)) = bins::push_mesh(&mut self.data, mesh, scale) else {
					self.data.truncate(base as usize);
					return (NONE, PremulRgba::default());
				};
				self.data[base as usize][1] = count as f32;
				self.data[base as usize][2] = bins as f32;
				(base, PremulRgba::default())
			},
			Paint::Custom { kind, data, tile, offset } => {
				let at = [origin[0] + offset[0], origin[1] + offset[1]];
				let header = [CUSTOM_PAINT, f32::from(kind.id()), at[0], at[1]];
				let base = self.push_data(&[header]);
				let Some(encode) = kind.encode() else {
					let (rows, rest) = data.as_chunks::<4>();
					self.data.extend_from_slice(rows);
					if !rest.is_empty() {
						let mut last = [0.0; 4];
						last[..rest.len()].copy_from_slice(rest);
						self.data.push(last);
					}
					return (base, PremulRgba::default());
				};
				let mut record = PaintRecord::new(&mut self.data, data, origin, *tile, *offset, scale);
				match encode(&mut record) {
					PaintFill::Record => (base, PremulRgba::default()),
					PaintFill::Solid(color) => {
						self.data.truncate(base as usize);
						(NONE, color.clamp().premultiply())
					},
					PaintFill::Nothing => {
						self.data.truncate(base as usize);
						(NONE, PremulRgba::default())
					},
				}
			},
		}
	}

	fn push_gradient(
		&mut self,
		kind: f32,
		geo: [f32; 4],
		stops: &[Stop],
		repeating: bool,
		tile: Option<Tile>,
		origin: [f32; 2],
	) -> (u32, PremulRgba) {
		match stops {
			[] => return (NONE, PremulRgba::default()),
			[only] if tile_covers_plane(tile) => return (NONE, only.color.clamp().premultiply()),
			_ => {},
		}
		if stops.iter().all(|s| s.color.a() <= 0.0) {
			return (NONE, PremulRgba::default());
		}
		let base = self.data.len() as u32;
		let tile_row = paint_tile(tile, origin);
		self
			.data
			.push([kind, stops.len() as f32, flag(repeating), flag(tile.is_some())]);
		self.data.push(geo);
		self.data.push(tile_row);
		self.data.push(paint_tile_meta(tile));
		let mut prev = f32::NEG_INFINITY;
		for s in stops {
			let o = if s.offset.is_finite() {
				s.offset.max(prev)
			} else {
				prev.max(0.0)
			};
			prev = o;
			self.data.push([o, 0.0, 0.0, 0.0]);
			self.data.push(s.color.clamp().premultiply().0);
		}
		(base, PremulRgba::default())
	}

	/// Subtracts a fully covered part of `inner` from `quad`. In either the
	/// horizontal or the vertical straight band of a rounded rect the shader's
	/// ellipse branch cannot run: distance there is just distance to the box.
	/// Keep the wider saving, measured in the part the surface can see.
	fn outline_strips(
		quad: Rect,
		inner: Rect,
		radii: Radii,
		visible: Rect,
		pad: f32,
		scale: f32,
	) -> Option<[Rect; 4]> {
		let view = quad.intersect(&visible);
		let min_area = (32.0 / scale) * (32.0 / scale);
		if view.w * view.h < min_area || inner.is_empty() {
			return None;
		}

		// Also guard the shader's subtraction of large coordinates (e.g.
		// a long scrolled layer) when its f32 precision exceeds a pixel.
		let magnitude = (inner.x.abs() + inner.w)
			.max(inner.y.abs() + inner.h)
			.max(quad.x.abs() + quad.w)
			.max(quad.y.abs() + quad.h);
		let pad = pad.max(8.0 * f32::EPSILON * magnitude);
		let (l, r) = (inner.x + pad, inner.right() - pad);
		let (t, b) = (inner.y + pad, inner.bottom() - pad);
		let area = |l: f32, t: f32, r: f32, b: f32| {
			(r.min(view.right()) - l.max(view.x)).max(0.0)
				* (b.min(view.bottom()) - t.max(view.y)).max(0.0)
		};
		let (xl, xr) = (l + radii.tl[0].max(radii.bl[0]), r - radii.tr[0].max(radii.br[0]));
		let (yt, yb) = (t + radii.tl[1].max(radii.tr[1]), b - radii.bl[1].max(radii.br[1]));
		let horizontal = area(l, yt, r, yb);
		let vertical = area(xl, t, xr, b);
		// An extra three instances should buy at least a 32x32 device-pixel
		// patch and a material fraction of the visible quad.
		if horizontal.max(vertical) < min_area.max(view.w * view.h * 0.125) {
			return None;
		}
		let (l, t, r, b) = if horizontal >= vertical {
			(l, yt, r, yb)
		} else {
			(xl, t, xr, b)
		};
		let (l, t) = (l.max(quad.x), t.max(quad.y));
		let (r, b) = (r.min(quad.right()), b.min(quad.bottom()));
		let strips = [
			Rect::new(quad.x, quad.y, quad.w, t - quad.y),
			Rect::new(quad.x, t, l - quad.x, b - t),
			Rect::new(r, t, quad.right() - r, b - t),
			Rect::new(quad.x, b, quad.w, quad.bottom() - b),
		];
		// Vertex position is origin + size. If a difference can't reconstruct
		// its endpoint in f32, don't risk a rasterization crack or doubled seam.
		(strips[0].bottom() == t
			&& strips[1].right() == l
			&& strips[1].bottom() == b
			&& strips[2].right() == quad.right()
			&& strips[3].bottom() == quad.bottom())
		.then_some(strips)
	}

	/// Only the raster quads change; the instances share the full outline's
	/// shading coordinates, clip, damage bounds, and draw range.
	fn push_outline(&mut self, surf: &mut Surf, p: Prim, quad: Rect, inner: Rect, radii: Radii) {
		let pad = self.clip_pad(surf);
		let visible = surf.visible().outset(pad);
		let Some(mut strips) = Self::outline_strips(quad, inner, radii, visible, pad, surf.scale)
		else {
			return self.push_prim(surf, p, Tex::Dummy);
		};
		let mut n = 0;
		for i in 0..strips.len() {
			if !strips[i].is_empty() {
				strips.swap(n, i);
				n += 1;
			}
		}
		if n == 0 {
			// A spread/offset shadow's entire quad can fall in the hole.
			// Keep the command's original damage item even without a draw.
			surf.touch(quad);
		} else {
			self.push_prim_quads(surf, p, Tex::Dummy, &strips[..n]);
		}
	}

	fn push_border(&mut self, surf: &mut Surf, p: Prim, quad: Rect, rect: Rect, radii: Radii) {
		let [t, r, b, l] = p.p0;
		// Match shade_rrect's inner rect, including subtraction order.
		let inner = Rect::new(rect.x + l, rect.y + t, rect.w - r - l, rect.h - t - b);
		self.push_outline(surf, p, quad, inner, radii.inset(p.p0));
	}

	/// Fill (`widths` zero) or uniform ring.
	fn rrect(
		&mut self,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		paint: &Paint,
		widths: [f32; 4],
	) {
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || !quad.intersects(&surf.visible()) {
			return;
		}
		let (paint_idx, color) = self.push_paint(paint, [rect.x, rect.y], surf.offset, surf.scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let radii = radii.clamped(&rect);
		let (r0, r1) = radii4(&radii);
		let mut p = prim(kind::RRECT);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.r0 = r0;
		p.r1 = r1;
		p.p0 = widths;
		p.color = color;
		p.paint = paint_idx;
		// Registered paint WGSL receives the entire Prim, including quad.
		if widths == [0.0; 4] || self.custom_paint(paint_idx).is_some() {
			self.push_prim(surf, p, Tex::Dummy);
		} else {
			self.push_border(surf, p, quad, rect, radii);
		}
	}

	fn border(
		&mut self,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		widths: [f32; 4],
		colors: [Rgba; 4],
		styles: [LineStyle; 4],
	) {
		let widths = widths.map(|w| if w.is_finite() { w.max(0.0) } else { 0.0 });
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || widths.iter().all(|w| *w <= 0.0) || !quad.intersects(&surf.visible()) {
			return;
		}
		let extra = self.push_data(&colors.map(|c| faded(c.clamp().premultiply(), surf.alpha).0));
		let radii = radii.clamped(&rect);
		let (r0, r1) = radii4(&radii);
		let mut p = prim(kind::RRECT);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.r0 = r0;
		p.r1 = r1;
		p.p0 = widths;
		p.p1 = styles.map(|s| s as u8 as f32);
		p.color = colors[0].clamp().premultiply();
		p.extra = extra;
		self.push_border(surf, p, quad, rect, radii);
	}

	fn shadow(&mut self, scale: f32, surf: &mut Surf, rect: Rect, radii: Radii, s: &Shadow) {
		if rect.is_empty() || s.color.a() <= 0.0 {
			return;
		}
		let sigma = s.blur.max(0.0) * 0.5;
		let box_radii = radii.clamped(&rect);
		let moved = rect.translate(s.offset[0], s.offset[1]);
		let (shape, shape_radii, quad) = if s.inset {
			(moved.outset(-s.spread), box_radii.spread(-s.spread), rect.outset(1.0 / scale))
		} else {
			let shape = moved.outset(s.spread);
			if shape.is_empty() {
				return;
			}
			(shape, box_radii.spread(s.spread), shape.outset(3.0 * sigma + 1.0 / scale))
		};
		if !quad.intersects(&surf.visible()) {
			return;
		}
		let shape = Rect { w: shape.w.max(0.0), h: shape.h.max(0.0), ..shape };
		let shape_radii = shape_radii.clamped(&shape);
		let (s0, s1) = radii4(&shape_radii);
		let (b0, b1) = radii4(&box_radii);
		let extra = self.push_data(&[b0, b1]);
		let mut p = prim(kind::SHADOW);
		p.quad = r4(&quad);
		p.rect = r4(&shape);
		p.r0 = s0;
		p.r1 = s1;
		p.p0 = [sigma, flag(s.inset), 0.0, 0.0];
		p.p1 = r4(&rect);
		p.color = s.color.clamp().premultiply();
		p.extra = extra;
		if !s.inset {
			// The unshifted box masks out the shadow, even with blur.
			self.push_outline(surf, p, quad, rect, box_radii);
		} else if sigma == 0.0 {
			// Here the translated/spread shape cuts the hole. A blurred
			// inset never quite reaches full coverage (truncated Gaussian).
			self.push_outline(surf, p, quad, shape, shape_radii);
		} else {
			self.push_prim(surf, p, Tex::Dummy);
		}
	}

	/// Plans a glyph run whose command hashes to `hash`. An unclipped run
	/// planned last frame with the same content, scale and anchor (under the
	/// same atlas epoch) copies last frame's instances whenever it still
	/// lies within the visible rect (or culls in O(1) when disjoint from
	/// it), and a clipped run reuses its instances when the visible rect
	/// matches; only the clip and paint indices are this frame's.
	fn glyph_run(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		surf: &mut Surf,
		range: Range<usize>,
		effects: Option<Range<usize>>,
		paint: &Paint,
		hash: u64,
	) {
		let scale = surf.scale;
		// Glyph runs have no rect: their paints lie in the scene's px.
		let (paint_idx, color) = self.push_paint(paint, surf.offset, surf.offset, scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let color = faded(color, surf.alpha);
		let vis = surf.visible();
		// Glyphs only drop clip levels, so the whole stack decides the
		// pipeline.
		let pathless = clips_pathless(&surf.clips, surf.clips.len());
		let pipe = if paint_idx == NONE && effects.is_none() && scale == surf.glyph_scale && pathless
		{
			Pipe::Text
		} else {
			self.prim_pipe(kind::GLYPH, pathless, paint_idx)
		};
		let start = self.prims.len() as u32;
		let offset = surf.offset.map(|v| if v == 0.0 { 0.0 } else { v });
		let key =
			mix(hash, hash_of(&(((scale, surf.glyph_scale), (surf.anchor, offset)), surf.alpha)));
		let epoch = sh.atlas.epoch();
		if let Some(run) = self.prev_runs.get(&key).filter(|r| r.epoch == epoch) {
			let hit = if !run.clipped {
				if let Some(span) = run.span {
					if span.disjoint(&vis) {
						self.runs.insert(key, GlyphRun {
							prims: start..start,
							bounds: None,
							epoch,
							span: None,
							wrote: None,
							vis,
							clipped: true,
							full: Some(span),
						});
						return;
					}
					run.vis == vis || span.inside(&vis)
				} else {
					self
						.runs
						.insert(key, GlyphRun { prims: start..start, wrote: None, ..run.clone() });
					return;
				}
			} else if run.full.is_some_and(|s| s.disjoint(&vis)) {
				self.runs.insert(key, GlyphRun {
					prims: start..start,
					bounds: None,
					span: None,
					wrote: None,
					vis,
					..run.clone()
				});
				return;
			} else {
				run.vis == vis
			};
			if hit {
				let run = run.clone();
				self.prims.extend_from_slice(
					&self.prev_prims[run.prims.start as usize..run.prims.end as usize],
				);
				let wrote = self.clip_run(surf, start, run.span, run.wrote, paint_idx);
				// Its pages were marked used by the prepass (`Canvas::prepare`).
				let end = self.prims.len() as u32;
				if let Some(bounds) = run.bounds {
					surf.touch(bounds);
					surf.add_draw(pipe, Tex::Dummy, start..end, bounds);
				}
				self
					.runs
					.insert(key, GlyphRun { prims: start..end, wrote, ..run });
				return;
			}
		}
		let missing = self.missing;
		let mut bounds: Option<Rect> = None;
		let mut span: Option<Span> = None;
		let mut clipped = false;
		// The run's effects, sliced once (when its first glyph would).
		let run_effects = effects
			.as_ref()
			.filter(|_| !range.is_empty())
			.map(|r| &cx.scene.glyph_effects[r.clone()]);
		let placing = tracing::trace_span!("place_glyphs", count = range.len()).entered();
		for (i, g) in cx.scene.glyphs[range].iter().enumerate() {
			let effect = run_effects.and_then(|effects| effects.get(i)).copied();
			// The prepass placed every glyph that found room.
			let slot = match sh.atlas.lookup(g.key) {
				Lookup::Placed(slot) => slot,
				Lookup::Inkless => continue,
				Lookup::Absent => {
					self.missing += 1;
					continue;
				},
			};
			let mut ink = Rect::new(
				g.x + surf.offset[0] + slot.left as f32 / surf.glyph_scale,
				g.y + surf.offset[1] - slot.top as f32 / surf.glyph_scale,
				slot.w as f32 / surf.glyph_scale,
				slot.h as f32 / surf.glyph_scale,
			);
			let e = effect.unwrap_or_default();
			if effect.is_some() {
				if !e
					.offset
					.iter()
					.chain(e.scale.iter())
					.chain([e.opacity, e.blur].iter())
					.all(|v| v.is_finite())
					|| e.opacity <= 0.0
					|| e.scale[0] == 0.0
					|| e.scale[1] == 0.0
				{
					continue;
				}
				let size = [ink.w * e.scale[0].abs(), ink.h * e.scale[1].abs()];
				ink = Rect::new(
					ink.x + (ink.w - size[0]) * 0.5 + e.offset[0],
					ink.y + (ink.h - size[1]) * 0.5 + e.offset[1],
					size[0],
					size[1],
				);
			}
			let quad = ink.outset(3.0 * e.blur.max(0.0));
			if !quad.intersects(&vis) {
				clipped = true;
				continue;
			}
			if !(quad.x + quad.w > quad.x && quad.y + quad.h > quad.y) {
				clipped = true;
			}
			let mut p = prim(if slot.color {
				kind::GLYPH_COLOR
			} else {
				kind::GLYPH
			});
			p.quad = r4(&quad);
			p.rect = r4(&ink);
			p.p0 = [slot.page as f32, 0.0, 0.0, 0.0];
			if effect.is_some() || scale != surf.glyph_scale {
				p.kind = if slot.color {
					kind::GLYPH_COLOR_EFFECT
				} else {
					kind::GLYPH_EFFECT
				};
				p.p0 = [slot.page as f32, e.opacity.clamp(0.0, 1.0), e.blur.max(0.0), 0.0];
				p.r0 = [e.scale[0].signum(), e.scale[1].signum(), 0.0, 0.0];
			}
			p.p1 = [slot.x as f32, slot.y as f32, slot.w as f32, slot.h as f32];
			p.color = color;
			p.paint = paint_idx;
			span = Some(match span {
				Some(span) => span.with(&p.quad),
				None => Span::of(&p.quad),
			});
			bounds = Some(bounds.map_or(quad, |r| r.union(&quad)));
			self.prims.push(p);
		}
		drop(placing);
		// So far the instances hold no clip, and this paint.
		let wrote = self.clip_run(surf, start, span, Some((NONE, paint_idx)), paint_idx);
		// Every glyph uses the same pipeline and texture. Publish the run
		// once, retaining only the bounds of glyphs actually emitted.
		let end = self.prims.len() as u32;
		if let Some(bounds) = bounds {
			surf.touch(bounds);
			surf.add_draw(pipe, Tex::Dummy, start..end, bounds);
		}
		surf.missing |= self.missing != missing;
		// A glyph without room is retried next frame, not frozen out.
		if self.missing == missing {
			self.runs.insert(key, GlyphRun {
				prims: start..end,
				bounds,
				epoch,
				span,
				wrote,
				vis,
				clipped,
				full: if clipped { None } else { span },
			});
		}
	}

	/// Gives a glyph run's instances (`prims` from `start`, their quads
	/// within `span`) the clip each keeps on `surf` and `paint`: one walk of
	/// the clip stack for the run ([`kept_clips`]), and one per glyph only
	/// where the run crosses the edge of the clip it keeps. `wrote` is the
	/// clip and paint every instance holds already, if all hold the same;
	/// returns what they hold now, likewise.
	fn clip_run(
		&mut self,
		surf: &Surf,
		start: u32,
		span: Option<Span>,
		wrote: Option<(u32, u32)>,
		paint: u32,
	) -> Option<(u32, u32)> {
		let (kept, settled) = kept_clips(&surf.clips, &span?);
		let prims = &mut self.prims[start as usize..];
		if !settled {
			let clips = &surf.clips[..kept];
			for p in prims {
				p.clip = clip_index(clips, kept_clips(clips, &Span::of(&p.quad)).0);
				p.paint = paint;
			}
			return None;
		}
		let now = (clip_index(&surf.clips, kept), paint);
		if wrote != Some(now) {
			for p in prims {
				p.clip = now.0;
				p.paint = now.1;
			}
		}
		Some(now)
	}

	/// Evaluates only retained raster/effect commands, at the active surface's
	/// final scale. Ordinary SVG geometry never reaches this path.
	fn plan_svg_raster(
		&mut self,
		sh: &mut Access<'_>,
		surf: &mut Surf,
		source: &Arc<crate::svg::DeferredSvg>,
		transform: glam::Affine2,
	) {
		let [a, b, c, d, x, y] = transform.to_cols_array();
		if ![a, b, c, d, x, y].iter().all(|v| v.is_finite())
			|| transform.matrix2.determinant().abs() <= f32::MIN_POSITIVE
		{
			return;
		}
		let m = Mat4::from_cols(
			Vec4::new(a, b, 0.0, 0.0),
			Vec4::new(c, d, 0.0, 0.0),
			Vec4::Z,
			Vec4::new(x, y, 0.0, 1.0),
		);
		let bounds = source.bounds();
		let scale = surf.scale * crate::path::stretch(transform);
		if !scale.is_finite() || scale <= 0.0 || bounds.is_empty() {
			return;
		}
		let visible = inverse_bounds(&m, &surf.visible())
			.map_or(bounds, |visible| visible.outset(1.0 / scale).intersect(&bounds));
		if visible.is_empty() {
			return;
		}
		let need = texel_rect(&visible, scale, [0.0; 2], f32::MAX);
		// Canvases drawing SVG rasters are planned with write access.
		let Some((sh, gpu)) = sh.write() else {
			debug_assert!(false, "an SVG raster planned without write access to the shared state");
			return;
		};
		// Neighboring tiles sample a shared one-texel guard, but draw disjoint
		// quads so transformed tile boundaries never double-composite.
		// Leave two further texels for outward float-grid rounding in the
		// source, so upload never silently crops at the GPU dimension limit.
		let edge = i64::from(sh.max_dim.saturating_sub(4).max(1));
		let mut top = need[1];
		while top < need[1] + need[3] {
			let height = edge.min(need[1] + need[3] - top);
			let mut left = need[0];
			while left < need[0] + need[2] {
				let width = edge.min(need[0] + need[2] - left);
				let requested = [left - 1, top - 1, width + 2, height + 2];
				let cached = sh.svg_rasters.get_mut(&source.id()).and_then(|cache| {
					cache
						.entries
						.iter_mut()
						.find(|entry| entry.scale == scale && contains(entry.rect, requested))
				});
				let raster = if let Some(entry) = cached {
					entry.used = sh.frame;
					Some((entry.image, entry.bounds))
				} else {
					let clip = Rect::new(
						requested[0] as f32 / scale,
						requested[1] as f32 / scale,
						requested[2] as f32 / scale,
						requested[3] as f32 / scale,
					);
					let raster = match source.turbulence() {
						Some(noise) => source.grid(scale, clip).map(|grid| {
							let image = self.render_turbulence(sh, gpu, noise, scale, grid);
							(crate::ImageId(image), grid.placement)
						}),
						None => source.rasterize(scale, clip).map(|(pixmap, placement)| {
							let image = sh.upload_image(gpu, &crate::ImageData {
								width:  pixmap.width(),
								height: pixmap.height(),
								format: crate::ImageFormat::Rgba8Premul,
								bytes:  pixmap.take(),
							});
							(image, placement)
						}),
					};
					raster.map(|(image, placement)| {
						sh.svg_rasters
							.entry(source.id())
							.or_insert_with(|| SvgRasterCache {
								source:  Arc::downgrade(source),
								entries: Vec::new(),
							})
							.entries
							.push(SvgRasterEntry {
								rect: requested,
								scale,
								bounds: placement,
								image,
								used: sh.frame,
							});
						(image, placement)
					})
				};
				if let Some((image, placement)) = raster {
					let quad = Rect::new(
						left as f32 / scale,
						top as f32 / scale,
						width as f32 / scale,
						height as f32 / scale,
					);
					let comp = Comp {
						m:      m.to_cols_array(),
						quad:   r4(&quad),
						src:    r4(&placement),
						shape:  r4(&bounds),
						sr0:    [0.0; 4],
						sr1:    [0.0; 4],
						mask:   [0.0; 4],
						params: [1.0, 0.0, surf.clip_f(), 0.0],
						extra:  [1.0, 1.0, 0.0, 0.0],
					};
					self.push_comp(surf, comp, Pipe::Comp(BlendMode::Normal), Tex::Image(image.0));
				}
				left += width;
			}
			top += height;
		}
	}

	/// Renders `node` at the surface's device scale (capped at the texture
	/// size limit) when its rect can show, then composites the render like
	/// an image clipped to `radii`.
	#[cfg(feature = "custom-gpu")]
	fn plan_node(
		&mut self,
		sh: &mut Access<'_>,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		node: &crate::node::NodeRef,
	) {
		let scale = surf.scale;
		if !(rect.w.is_finite()
			&& rect.h.is_finite()
			&& rect.w > 0.0
			&& rect.h > 0.0
			&& rect.outset(1.0 / scale).intersects(&surf.visible()))
		{
			return;
		}
		let (w, h) = (rect.w * scale, rect.h * scale);
		let fit = (sh.max_dim as f32 / w.max(h)).min(1.0);
		let size = [
			((w * fit).round() as u32).clamp(1, sh.max_dim),
			((h * fit).round() as u32).clamp(1, sh.max_dim),
		];
		// Canvases drawing nodes are planned with write access.
		let Some((shared, gpu)) = sh.write() else {
			debug_assert!(false, "a render node planned without write access to the shared state");
			return;
		};
		let Some(image) = self.render_node(shared, gpu, node, size, scale * fit) else {
			return;
		};
		self.image(sh, scale, surf, rect, radii, image, 1.0, Sampling::Linear);
	}

	fn image(
		&mut self,
		sh: &Shared,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		id: u64,
		opacity: f32,
		sampling: Sampling,
	) {
		let Some(a8) = sh.images.get(&id).map(|e| e.a8) else {
			return;
		};
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || opacity <= 0.0 || !quad.intersects(&surf.visible()) {
			return;
		}
		let (r0, r1) = radii4(&radii.clamped(&rect));
		let mut p = prim(kind::IMAGE);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.r0 = r0;
		p.r1 = r1;
		p.p0 = [opacity.min(1.0), flag(a8), flag(sampling == Sampling::Nearest), 0.0];
		p.p1 = [0.0, 0.0, 1.0, 1.0];
		self.push_prim(surf, p, Tex::Image(id));
	}

	fn mask_prim(
		&mut self,
		sh: &Shared,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		id: u64,
		paint: &Paint,
	) {
		let Some(a8) = sh.images.get(&id).map(|e| e.a8) else {
			return;
		};
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || !quad.intersects(&surf.visible()) {
			return;
		}
		let (paint_idx, color) = self.push_paint(paint, [rect.x, rect.y], surf.offset, surf.scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let mut p = prim(kind::MASK);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.p0 = [0.0, flag(!a8), 0.0, 0.0];
		p.p1 = [0.0, 0.0, 1.0, 1.0];
		p.color = color;
		p.paint = paint_idx;
		self.push_prim(surf, p, Tex::Image(id));
	}

	fn stroke(
		&mut self,
		scale: f32,
		surf: &mut Surf,
		pts: &[[f32; 2]],
		width: f32,
		paint: &Paint,
		dash: Option<&Dash>,
		round_caps: bool,
	) {
		if pts.len() < 2 || width <= 0.0 || !width.is_finite() {
			return;
		}
		let hw = width * 0.5;
		let pad = hw + 1.0 / scale;
		let mut bb = Rect::new(pts[0][0], pts[0][1], 0.0, 0.0);
		for p in pts {
			bb = bb.union(&Rect::new(p[0], p[1], 0.0, 0.0));
		}
		let area = bb.outset(pad).intersect(&surf.visible());
		if area.is_empty() {
			return;
		}
		// Strokes have no rect: their paints lie in the scene's px.
		let (paint_idx, color) = self.push_paint(paint, surf.offset, surf.offset, surf.scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let pts_base = self.data.len() as u32;
		let mut cum = 0.0_f32;
		let mut prev = pts[0];
		for p in pts {
			cum += ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2)).sqrt();
			self.data.push([p[0], p[1], cum, 0.0]);
			prev = *p;
		}
		let (mut dash_base, mut ndash, mut total, mut offset) = (0u32, 0u32, 1.0_f32, 0.0_f32);
		if let Some(d) = dash {
			let valid = !d.pattern.is_empty() && d.pattern.iter().all(|v| v.is_finite() && *v >= 0.0);
			let sum: f32 = d.pattern.iter().sum();
			if valid && sum > 0.0 {
				let reps = if d.pattern.len() % 2 == 1 { 2 } else { 1 };
				dash_base = self.data.len() as u32;
				// Lengths with their running sums before and after, which
				// the shader binary-searches.
				let mut acc = 0.0_f32;
				for _ in 0..reps {
					for v in &d.pattern {
						self.data.push([*v, acc, acc + *v, 0.0]);
						acc += *v;
					}
				}
				ndash = (d.pattern.len() * reps) as u32;
				total = sum * reps as f32;
				offset = if d.offset.is_finite() { d.offset } else { 0.0 };
			}
		}
		let hdr = self.push_data(&[
			[pts_base as f32, pts.len() as f32, dash_base as f32, ndash as f32],
			[total, offset, flag(round_caps), 0.0],
		]);
		for (t, list) in stroke_tiles(pts, area, pad, STROKE_MIN_TILE / scale) {
			let base = self.data.len() as u32;
			for chunk in list.chunks(4) {
				let mut v = [0.0_f32; 4];
				for (k, s) in chunk.iter().enumerate() {
					v[k] = *s as f32;
				}
				self.data.push(v);
			}
			let mut p = prim(kind::STROKE);
			p.quad = r4(&t);
			p.rect = p.quad;
			p.p0 = [hw, hdr as f32, base as f32, list.len() as f32];
			p.color = color;
			p.paint = paint_idx;
			self.push_prim(surf, p, Tex::Dummy);
		}
	}

	/// Mask kind, geometry (offset by `origin`), stop index and count. Stop
	/// rows are `[offset, alpha, repeating, 0]`.
	fn push_mask(&mut self, mask: Option<&Mask>, origin: [f32; 2]) -> (f32, [f32; 4], f32, f32) {
		let Some(mask) = mask else {
			return (0.0, [0.0; 4], 0.0, 0.0);
		};
		let (k, geo, stops, repeating) = match mask {
			Mask::Linear { start, end, stops, repeating } => (
				1.0,
				[start[0] + origin[0], start[1] + origin[1], end[0] + origin[0], end[1] + origin[1]],
				stops,
				*repeating,
			),
			Mask::Radial { center, radius, stops, repeating } => (
				2.0,
				[center[0] + origin[0], center[1] + origin[1], radius[0], radius[1]],
				stops,
				*repeating,
			),
			Mask::Conic { center, angle, stops, repeating } => {
				(3.0, [center[0] + origin[0], center[1] + origin[1], *angle, 0.0], stops, *repeating)
			},
		};
		if stops.is_empty() {
			return (0.0, [0.0; 4], 0.0, 0.0);
		}
		let base = self.data.len() as f32;
		let mut prev = f32::NEG_INFINITY;
		for (o, a) in stops {
			let o = o.max(prev);
			prev = o;
			self.data.push([o, a.clamp(0.0, 1.0), flag(repeating), 0.0]);
		}
		(k, geo, base, stops.len() as f32)
	}

	/// Whether `layer` (the command at `at`, landing in `parent` through `m`
	/// at `scale` texels per px with `opacity`) draws the same straight into
	/// `parent`, without a raster and a pass of its own; then where its local
	/// px land in `parent`'s. That holds for a layer that only moves by a
	/// translation, clips and fades at most `most` draws at the parent's
	/// density: nothing blends or filters the group as a whole, no backdrop
	/// inside reads it, and when it fades, every draw can take the opacity
	/// itself (solid paints, images, composites) and no two can overlap (one
	/// draw, or bounds known apart, which at most [`FOLD_UNITS`] are), so
	/// fading each is fading the group.
	fn folded(
		&self,
		cx: &Cx<'_>,
		sh: &Shared,
		parent: &Surf,
		layer: &Layer,
		m: &Mat4,
		(scale, opacity): (f32, f32),
		at: usize,
		most: usize,
	) -> Option<[f32; 2]> {
		let plain = layer.backdrop.is_empty()
			&& layer.mask.is_none()
			&& layer.blend == BlendMode::Normal
			&& !self.hashes.backdrop_below[at]
			&& (scale - parent.scale).abs() <= parent.scale * 1e-3;
		let (sx, sy, tx, ty) = axis_aligned(m).filter(|_| plain)?;
		if (sx - 1.0).abs() > 1e-6 || (sy - 1.0).abs() > 1e-6 {
			return None;
		}
		let cmds = &cx.scene.cmds;
		let end = self.hashes.end[at];
		if !matches!(cmds.get(end - 1), Some(Cmd::PopLayer)) {
			return None;
		}
		// Inside a folded layer that fades, its draws fade with that one's.
		let fades = opacity * parent.alpha < 1.0;
		let most = if fades { most.min(FOLD_UNITS) } else { most };
		let solid = |paint: &Paint| matches!(paint, Paint::Solid(_));
		// Bounds of each draw, in the layer's px, where the command tells.
		let mut units = [None; FOLD_UNITS];
		let mut count = 0;
		let mut clips = 0_usize;
		let mut next = at + 1;
		while next < end - 1 {
			let i = next;
			next += 1;
			let (bounds, fadable) = match &cmds[i] {
				Cmd::PushClip(..) | Cmd::PushPathClip { .. } => {
					clips += 1;
					continue;
				},
				Cmd::PopClip => {
					// One the raster's own surface would ignore.
					clips = clips.checked_sub(1)?;
					continue;
				},
				Cmd::PopLayer => return None,
				Cmd::PushLayer(inner) => {
					// A nested layer composites as one draw; blending it with
					// the group's content alone needs the group's raster.
					next = self.hashes.end[i];
					let inner = sh.slots.resolve(inner);
					if inner.blend != BlendMode::Normal {
						return None;
					}
					// Its filters spread it; a registered one who knows where.
					let custom = |f: &Filter| matches!(f, Filter::Custom { .. });
					let spread = inner.bounds.outset(filter_margin(&inner.filters));
					let bounds = if inner.filters.iter().any(custom) {
						None
					} else {
						project_bounds(&inner.transform, &spread)
					};
					(bounds, true)
				},
				Cmd::Fill { rect, paint, .. }
				| Cmd::Ring { rect, paint, .. }
				| Cmd::Mask { rect, paint, .. } => (Some(*rect), solid(paint)),
				Cmd::Border { rect, .. } | Cmd::Image { rect, .. } | Cmd::Fragment { rect, .. } => {
					(Some(*rect), true)
				},
				Cmd::FillShape { shape, paint } => (Some(shape.bounds()), solid(paint)),
				Cmd::Shadow { .. } => (None, true),
				Cmd::Glyphs { paint, .. }
				| Cmd::GlyphsEffects { paint, .. }
				| Cmd::FillPath { paint, .. }
				| Cmd::StrokePath { paint, .. }
				| Cmd::Stroke { paint, .. } => (None, solid(paint)),
				_ => (None, false),
			};
			if count == most || (fades && !fadable) {
				return None;
			}
			if let Some(unit) = units.get_mut(count) {
				*unit = bounds;
			}
			count += 1;
		}
		if fades && count > 1 {
			// Apart by more than their antialiased edges.
			let pad = 1.0 / scale;
			for (i, a) in units[..count].iter().enumerate() {
				let a = (*a)?.outset(pad);
				for b in &units[i + 1..count] {
					if a.intersects(&(*b)?) {
						return None;
					}
				}
			}
		}
		Some([tx, ty])
	}

	/// Plans `layer`, which [`Self::folded`] found to need no raster, as
	/// part of `parent`: its commands (up to its pop) draw there with their
	/// px moved to `shift`, within `bounds` (local px: the layer's, or the
	/// texels a raster of it would have held) and under its clips, with its
	/// `opacity`, at its glyph density. Their items are told apart by where
	/// the layer lands and how it fades, which their own hashes (relative to
	/// its anchor) leave out.
	fn plan_folded(
		&mut self,
		cx: &mut Cx<'_>,
		sh: &mut Access<'_>,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		bounds: &Rect,
		shift: [f32; 2],
		opacity: f32,
		glyph_scale: f32,
	) {
		let outer = (parent.offset, parent.anchor, parent.glyph_scale, parent.alpha);
		let clips = parent.clips.len();
		let first = self.items.get(parent.depth).map_or(0, Vec::len);
		let anchor = crate::damage::anchor(layer);
		let landed = [anchor[0] + shift[0], anchor[1] + shift[1]];
		let placed = [landed[0] - parent.anchor[0], landed[1] - parent.anchor[1]];
		parent.offset = shift;
		parent.anchor = landed;
		parent.glyph_scale = glyph_scale;
		parent.alpha *= opacity;
		let how = hash_of(&(parent.alpha, placed));
		// What the raster would leave out: content past the layer's bounds,
		// clip and shape.
		let moved = |r: &Rect| r.translate(shift[0], shift[1]);
		self.push_clip(parent, moved(bounds), Radii::ZERO);
		if let Some((r, radii)) = &layer.clip {
			self.push_clip(parent, moved(r), *radii);
		}
		if let Some(shape) = &layer.shape {
			self.push_shape_clip(parent, shape);
		}
		self.plan_cmds(cx, sh, cursor, parent, false);
		parent.clips.truncate(clips);
		(parent.offset, parent.anchor, parent.glyph_scale, parent.alpha) = outer;
		parent.pending = None;
		if let Some(items) = self.items.get_mut(parent.depth) {
			for (_, hash) in items.iter_mut().skip(first) {
				*hash = mix(*hash, how);
			}
		}
	}

	/// Plans `layer`, the command before `cursor`, into `parent`; `top`
	/// when that is the root surface's walk (outside every layer).
	fn plan_layer(
		&mut self,
		cx: &mut Cx<'_>,
		sh: &mut Access<'_>,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		top: bool,
	) {
		// The layer's px into the parent surface's (moved by its offset).
		let [ox, oy] = parent.offset;
		let to_parent = Mat4::from_translation(Vec3::new(ox, oy, 0.0)) * layer.transform;
		if self.plan_fragment_layer(cx, sh, cursor, parent, layer, &to_parent) {
			self.replay.forget();
			return;
		}
		let at = *cursor - 1;
		// What the fragments inside show keys its raster (`layer_showing`):
		// a replay patches no raster key.
		if !self.hashes.refs_in(at).is_empty() {
			self.replay.forget();
		}
		let max = sh.max_dim as f32;
		let visible = parent.visible();
		let Some(geom) = layer_geom(layer, &to_parent, &visible, parent.scale, cx.scale, max) else {
			*cursor = self.hashes.end[at];
			return;
		};
		let LayerGeom { opacity, destination_in, margin, filter_target, scale, offset, need, .. } =
			geom;
		let glyph_scale = layer
			.raster_scale
			.filter(|s| s.is_finite() && *s > 0.0)
			.unwrap_or(parent.glyph_scale);
		// Texel edges sit at local `(n - f) / scale`; `need` is the texel rect
		// the parent can see.
		let [fx, fy] = geom.phase();
		let origin_of = |r: [i64; 4]| geom.origin_of(r);
		// A producer-chosen raster translation already puts the texels on the
		// right grid; otherwise nudge 1:1 axis-aligned layers onto it.
		let m = if offset.is_some() {
			to_parent
		} else {
			snap_transform(&to_parent, origin_of(need), scale, parent)
		};
		let fold = (scale, opacity);
		let unfiltered = layer.filters.iter().all(|f| identity_filter(f, scale));
		let origin = origin_of(need);
		let need_src =
			Rect::new(origin[0], origin[1], need[2] as f32 / scale, need[3] as f32 / scale);
		// As with no filter, a folded group's colors blend into the parent
		// without rounding through an intermediate RGBA8 raster.
		let foldable_filters = layer.filters.is_empty()
			|| (unfiltered
				&& parent.can_inline_filtered(need_src.translate(m.w_axis.x, m.w_axis.y), scale));
		if foldable_filters
			&& let Some(shift) = self.folded(cx, sh, parent, layer, &m, fold, at, FOLD_UNITS)
		{
			// Removing a filtered raster must keep its texel-rounded reach,
			// including any padding reserved for a subthreshold blur.
			let bounds = if layer.filters.is_empty() {
				&layer.bounds
			} else {
				&need_src
			};
			self.plan_folded(cx, sh, cursor, parent, layer, bounds, shift, opacity, glyph_scale);
			return;
		}
		let backdrop = if layer.backdrop.is_empty() {
			None
		} else {
			layer
				.shape
				.as_ref()
				.map(|s| (s.bounds(), Radii::ZERO))
				.or(layer.backdrop_shape)
		};
		// Minified far below 1 texel per pixel: box-filter down so bilinear
		// compositing does not alias.
		let factor = minify_factor(scale / (parent.scale * transform_scale(&m, &need_src)));
		let frame = sh.frame;
		// A see-through layer's raster depends on its ancestors' content (the
		// backdrops inside read it), so it is never cached.
		let through = see_through(layer) && self.hashes.backdrop_below[at];
		// The layer's content hash is relative to its anchor: the raster is
		// keyed by it and the anchor's phase on the texel grid, and placed
		// by the texel the anchor falls in, so a layer moved by whole texels
		// (scrolled, or shifted by content above) keeps its raster. Phases
		// are told apart in steps ([`PHASES`]): such a move changes them by
		// rounding alone, at coordinates that are not whole fractions.
		let step = |v: f32| (v * PHASES).round();
		let anchor = crate::damage::anchor(layer);
		let at_texel = [anchor[0] * scale + fx, anchor[1] * scale + fy].map(|v| step(v) / PHASES);
		let grid = [at_texel[0].floor(), at_texel[1].floor()];
		let phase = [at_texel[0] - grid[0], at_texel[1] - grid[1]];
		let grid = [grid[0] as i64, grid[1] as i64];
		// That texel's origin in local px, which cached items are relative to.
		let lift = [grid[0] as f32 / scale, grid[1] as f32 / scale];
		// What the fragments referenced inside show is part of the content:
		// a recording kept around a fragment that recorded anew still holds
		// the old one, while its references draw the newest.
		let content = self
			.hashes
			.layer_showing(cx.scene, at, |id| cx.frags.get(id).map_or(0, |p| p.generation));
		let key = mix(content, hash_of(&(((scale, glyph_scale), [fx, fy].map(step)), phase)));
		let hit = !through
			&& self.cache.get(&key).is_some_and(|e| {
				(e.created < frame || e.ordered)
					&& e.scale == scale
					&& e.offset.map(step) == [fx, fy].map(step)
					&& e.factor == factor
					&& e.complete
					&& contains(shift(e.rect, grid), need)
			});
		// A group whose content changed in the plan before too (a list
		// scrolled by what it holds, text streaming in) would get a new
		// raster plan after plan and reuse none: it draws straight into the
		// parent, as a small one does, until a plan finds it as it was.
		// Only one whose raster would have been copied texel for texel
		// ([`on_texels`]), and within the texels it would have shown: with
		// and without a raster it then shows the same pixels.
		let restless = !hit
			&& self
				.prev_layers
				.get(&at)
				.is_some_and(|&(was, missed)| missed && was != content);
		self.layers.insert(at, (content, !hit));
		if restless
			&& foldable_filters
			&& let Some(shift) = self.folded(cx, sh, parent, layer, &m, fold, at, usize::MAX)
			&& on_texels([need_src.x, need_src.y], shift, scale, parent)
		{
			self.plan_folded(cx, sh, cursor, parent, layer, &need_src, shift, opacity, glyph_scale);
			return;
		}
		// Where the layer's drawn items are read from: its cache entry, or
		// the planning scratch of its depth.
		let (out, rect, [uw, uh], items_at) = if hit {
			self.keep(sh, key);
			let e = &self.cache[&key];
			let found = (Tex::Cache(key), shift(e.rect, grid), e.ext, None);
			*cursor = self.hashes.end[at];
			found
		} else {
			// A key already rendered or sampled this frame (the same content on
			// two layers) keeps its raster: replacing it would retarget every
			// planned reference to `Tex::Cache(key)`.
			let cacheable = !through && self.cache.get(&key).is_none_or(|e| e.used < frame);
			// Cached rasters cover more than is visible so small pans and
			// scrolls keep hitting.
			let rect = if cacheable {
				expand(need, geom.full, max)
			} else {
				need
			};
			let (w, h) = (rect[2] as u32, rect[3] as u32);
			let origin = origin_of(rect);
			let rel = shift(rect, [-grid[0], -grid[1]]);
			let direct = cacheable && unfiltered && factor == 1.0;
			let target = if direct {
				self.insert_cache(sh, cx.device, key, rel, scale, [fx, fy], factor, [w, h]);
				Tex::Cache(key)
			} else {
				Tex::Pool(self.acquire(sh, cx.device, w, h))
			};
			// A see-through layer's passes run inside the parent's pass stream
			// (after the parent's content so far), so backdrops inside can read
			// the ancestors' content.
			let saved = through.then(|| {
				self.hold += 1;
				std::mem::take(&mut self.ops)
			});
			// The surface plans relative to `base`, near its raster.
			let base = rebase(origin);
			let rebased = |p: [f32; 2]| [p[0] - base[0], p[1] - base[1]];
			let from_base = Mat4::from_translation(Vec3::new(base[0], base[1], 0.0));
			self.chain.push(ChainSurf {
				target,
				origin: rebased(origin),
				extent: [w, h],
				scale,
				to_parent: to_parent * from_base,
				see_through: through,
				anchor: rebased(anchor),
			});
			let depth = self.chain.len() - 1;
			if self.items.len() <= depth {
				self.items.resize_with(depth + 1, Vec::new);
			}
			self.items[depth].clear();
			if self.nested.len() <= depth {
				self.nested.resize_with(depth + 1, Vec::new);
			}
			self.nested[depth].clear();
			self.read_mid.truncate(depth);
			self.read_mid.resize(depth + 1, false);
			let missing = self.missing;
			let mut surf = self.new_surf(sh, target, rebased(origin), [w, h], scale, [0.0; 4], depth);
			surf.glyph_scale = glyph_scale;
			surf.through = through;
			surf.anchor = rebased(anchor);
			surf.offset = [-base[0], -base[1]];
			if let Some((r, radii)) = &layer.clip {
				self.push_clip(&mut surf, r.translate(-base[0], -base[1]), *radii);
			}
			if let Some(shape) = &layer.shape {
				self.push_shape_clip(&mut surf, shape);
			}
			self.plan_cmds(cx, sh, cursor, &mut surf, false);
			self.flush_backdrops(cx.device, sh, &mut surf);
			// A culled or backdrop-only foreground would just clear its
			// raster to transparent. Only filters or destination-in can
			// make that transparent foreground affect the parent.
			let empty = unfiltered && !destination_in && surf.segs.is_empty();
			if !empty {
				self.emit(surf);
			}
			self.chain.pop();
			if let Some(saved) = saved {
				let mine = std::mem::replace(&mut self.ops, saved);
				if !mine.is_empty() {
					parent.segs.push(Seg::Ops(mine));
				}
				self.hold -= 1;
			}
			if empty {
				if direct {
					if let Some(entry) = self.cache.remove(&key) {
						self.give_back(entry.target, frame);
					}
				} else {
					self.release(target);
				}
				if let Some((shape, radii)) = backdrop {
					self.plan_backdrop(cx, sh, parent, layer, &m, shape, radii, opacity);
				}
				return;
			}
			let mut ops = Vec::new();
			let filtered = if unfiltered {
				target
			} else {
				let space = DispSpace::identity(layer.bounds, origin);
				self.apply_filters(
					cx.device,
					sh,
					scale,
					target,
					[w, h],
					&layer.filters,
					false,
					&space,
					&mut ops,
					true,
				)
			};
			if filtered != target {
				self.release(target);
			}
			let (small, ext) =
				self.minify(sh, cx.device, filtered, [w, h], factor, &mut ops, !through);
			let out = if cacheable && small != Tex::Cache(key) {
				// The last pass writes the cache entry directly when it can.
				self.insert_cache(sh, cx.device, key, rel, scale, [fx, fy], factor, ext);
				if !retarget_last(&mut ops, small, Tex::Cache(key)) {
					ops.push(Op::Copy { src: small, dst: Tex::Cache(key), extent: ext });
				}
				if !through {
					self.release(small);
				}
				Tex::Cache(key)
			} else {
				small
			};
			if through {
				parent.segs.push(Seg::Ops(ops));
			} else {
				self.ops.extend(ops);
			}
			if let Some(e) = self
				.cache
				.get_mut(&key)
				.filter(|e| e.created == frame && cacheable)
			{
				// Planned relative to `base`, cached relative to `lift`.
				let [dx, dy] = [base[0] - lift[0], base[1] - lift[1]];
				e.items.clear();
				e.items.extend(
					self.items[depth]
						.iter()
						.map(|(b, h)| (b.translate(dx, dy), *h)),
				);
				e.nested.clone_from(&self.nested[depth]);
				// A raster missing glyphs is drawn again next frame, not reused.
				e.complete = self.missing == missing;
			}
			(out, rect, ext, Some(depth))
		};
		if out == Tex::Cache(key)
			&& let Some(nested) = self.nested.get_mut(parent.depth)
		{
			nested.push(key);
		}
		let origin = origin_of(rect);
		let src = Rect::new(origin[0], origin[1], rect[2] as f32 / scale, rect[3] as f32 / scale);
		// The composite reads the raster relative to `base` too, so the GPU
		// never sees the layer's far coordinates.
		let base = rebase(origin);
		let near = Rect::new(origin[0] - base[0], origin[1] - base[1], src.w, src.h);
		let near_used = Rect { w: uw as f32 * factor / scale, h: uh as f32 * factor / scale, ..near };
		if let Some((shape, radii)) = backdrop {
			self.plan_backdrop(cx, sh, parent, layer, &m, shape, radii, opacity);
		}
		let (mask_kind, mask_geo, mask_base, mask_n) =
			self.push_mask(layer.mask.as_ref(), [layer.bounds.x - base[0], layer.bounds.y - base[1]]);
		let dims = self.dims_of(out);
		let comp_at = self.comps.len();
		let comp = Comp {
			m:      (m * Mat4::from_translation(Vec3::new(base[0], base[1], 0.0))).to_cols_array(),
			quad:   r4(&near.outset(1.5 / scale)),
			src:    r4(&near_used),
			// Mask the entire texel footprint, not the geometric bounds:
			// fractional source edges already carry coverage in the parent.
			// Applying that edge coverage again leaves an unmasked fringe.
			shape:  if destination_in { r4(&near) } else { [0.0; 4] },
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   mask_geo,
			params: [opacity, if destination_in { 2.0 } else { 0.0 }, parent.clip_f(), mask_kind],
			extra:  [uw as f32 / dims[0] as f32, uh as f32 / dims[1] as f32, mask_base, mask_n],
		};
		self.push_comp(parent, comp, Pipe::Comp(layer.blend), out);
		// A see-through layer's raster is produced among the parent's
		// segments, after any pending backdrop batch.
		if through
			&& let Some(batch) = parent.batch.as_mut()
			&& let Some(bounds) = parent.pending
		{
			batch.late.push(bounds);
		}
		parent.pending = None;
		// The parent sees the layer's own items through the composite (so a
		// change inside damages and invalidates only around that item): each
		// spread by the filters and minification, clipped to the raster.
		// Filters can change the pixels without changing the raster extent
		// (brightness, shadow color/direction, ...). Include them here too,
		// not just in the raster cache key, so parents redraw those pixels.
		let placed = hash_of(&(((rect.map(|v| v as f32), anchor), [scale, fx, fy, factor]), m));
		let how = mix(placed, composite_look(layer, &sh.images));
		let spread = margin + factor / scale;
		let clip = parent.clip_hash();
		if parent.depth >= self.items.len() {
			return;
		}
		// A slotted layer composited at the top level: a replay patches its
		// opacity ([`Replay`]).
		let site = top && parent.depth == 0 && !through && layer.slot.is_some();
		let first = self.items[parent.depth].len();
		let inside = self.replay.hashes.len();
		// Alpha-biased filters and destination-in affect transparent pixels
		// too. Track the full output even when there are no child draw items.
		let keyed = destination_in
			|| layer
				.filters
				.iter()
				.any(|f| matches!(f, Filter::ColorMatrix(rows) if rows[3][4] > 0.0));
		if keyed {
			let bounds = project_bounds(&m, &src).unwrap_or(parent.bounds);
			self.items[parent.depth].push((bounds, mix(key, mix(how, clip))));
		}
		// Planned items are relative to `base`; cached ones relative to the
		// texel its anchor fell in.
		let (items, child_items, [dx, dy]) = match items_at {
			// The layer's chain depth is past its parent's.
			Some(depth) if depth > parent.depth => {
				let Ok([items, child]) = self.items.get_disjoint_mut([parent.depth, depth]) else {
					return;
				};
				(items, &*child, base)
			},
			Some(_) => return,
			None => match self.cache.get(&key) {
				Some(e) => (&mut self.items[parent.depth], &e.items, lift),
				None => return,
			},
		};
		for (b, h) in child_items {
			let local = b.translate(dx, dy).outset(spread);
			let local = filter_target
				.map_or(local, |target| local.union(&target))
				.intersect(&src);
			if local.is_empty() {
				continue;
			}
			let bounds = project_bounds(&m, &local).unwrap_or(parent.bounds);
			items.push((bounds, mix(mix(*h, how), clip)));
			if site {
				self.replay.hashes.push(*h);
			}
		}
		if let Some(slot) = layer.slot.filter(|_| site) {
			let end = self.items[parent.depth].len();
			self.replay.sites.push(SlotSite {
				slot,
				cmd: at,
				comp: comp_at,
				transform: layer.transform,
				opacity,
				placed,
				clip,
				key: keyed.then_some(key),
				items: first..end,
				hashes: inside..self.replay.hashes.len(),
			});
		}
	}

	/// Moves a fresh target into the layer cache under `key` (returning any
	/// previous entry's target to the pool).
	fn insert_cache(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		key: u64,
		rect: [i64; 4],
		scale: f32,
		offset: [f32; 2],
		factor: f32,
		ext: [u32; 2],
	) {
		let target = self.take_target(sh, device, ext[0], ext[1]);
		let frame = sh.frame;
		let entry = CacheEntry {
			target,
			rect,
			scale,
			offset,
			factor,
			ext,
			created: frame,
			used: frame,
			ordered: self.hold == 0,
			complete: true,
			items: Vec::new(),
			nested: Vec::new(),
			content: 0,
		};
		if let Some(old) = self.cache.insert(key, entry) {
			self.give_back(old.target, frame);
		}
	}

	/// Marks the cache entry `key` and every entry its raster was drawn from
	/// used this frame, so a reused raster keeps its nested layers' rasters
	/// for when it is redrawn.
	fn keep(&mut self, sh: &Shared, key: u64) {
		let frame = sh.frame;
		let mut stack = vec![key];
		while let Some(k) = stack.pop() {
			if let Some(e) = self.cache.get_mut(&k)
				&& e.used != frame
			{
				e.used = frame;
				stack.extend_from_slice(&e.nested);
			}
		}
	}

	/// Composites the canvas of `fragment` (planned before this canvas, with
	/// the newest version referenced this frame) with its local
	/// `[0, 0, size]` mapped onto `rect`, like a layer raster: snapped onto
	/// the surface's pixel grid when drawn 1:1, minified (and kept in the
	/// layer cache while the canvas is unchanged) when drawn smaller. The
	/// surface records one item per damage tile of the canvas, so while the
	/// reference stays put only the tiles the canvas redrew damage it. A
	/// reference that cannot show, to the canvas being planned or to one
	/// that drew nothing ([`Published::blank`]) draws nothing.
	/// `top` when the reference is in the root surface's walk (outside every
	/// layer): composited 1:1 there, a replay patches its items ([`Replay`]).
	fn plan_fragment(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		surf: &mut Surf,
		rect: Rect,
		fragment: &Fragment,
		top: bool,
	) {
		// Neither depends on what the canvas shows.
		if cx.me == Some(fragment.id) || !fragment_shows(&rect, &surf.visible()) {
			return;
		}
		let Some(f) = cx.frags.get(fragment.id).filter(|f| !f.blank) else {
			self.replay.forget();
			return;
		};
		let [w, h] = f.size;
		let (sx, sy) = (rect.w / w, rect.h / h);
		if f.scale <= 0.0 || !(sx.is_finite() && sy.is_finite() && sx != 0.0 && sy != 0.0) {
			self.replay.forget();
			return;
		}
		// The canvas holds a window of the fragment, `px` texels from `at`
		// (whole tiles: its texel grid is the fragment's).
		let (rs, px) = (f.scale, f.px);
		let origin = f.at.map(|t| t as f32 / rs);
		let src = Rect::new(origin[0], origin[1], px[0] as f32 / rs, px[1] as f32 / rs);
		let placed = Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0))
			* Mat4::from_scale(Vec3::new(sx, sy, 1.0));
		let m = snap_transform(&placed, [0.0; 2], rs, surf);
		let factor = minify_factor(rs / (surf.scale * transform_scale(&m, &src)));
		let canvas = Tex::Fragment(fragment.id);
		let frame = sh.frame;
		let key = mix(mix(fragment.id.get(), f.generation), hash_of(&(factor, rs)));
		let (out, [uw, uh]) = if factor <= 1.0 {
			(canvas, px)
		} else if let Some(e) = self
			.cache
			.get(&key)
			.filter(|e| (e.created < frame || e.ordered) && e.factor == factor)
		{
			let ext = e.ext;
			self.keep(sh, key);
			(Tex::Cache(key), ext)
		} else {
			let device = cx.device;
			let mut ops = Vec::new();
			let (small, ext) = self.minify(sh, device, canvas, px, factor, &mut ops, true);
			// A key already sampled this frame keeps its raster (see
			// `plan_layer`).
			let out = if self.cache.get(&key).is_none_or(|e| e.used < frame) {
				let [x, y] = f.at.map(i64::from);
				let texels = [x, y, i64::from(px[0]), i64::from(px[1])];
				self.insert_cache(sh, device, key, texels, rs, [0.0; 2], factor, ext);
				if !retarget_last(&mut ops, small, Tex::Cache(key)) {
					ops.push(Op::Copy { src: small, dst: Tex::Cache(key), extent: ext });
				}
				self.release(small);
				Tex::Cache(key)
			} else {
				small
			};
			self.ops.extend(ops);
			(out, ext)
		};
		if out == Tex::Cache(key)
			&& let Some(nested) = self.nested.get_mut(surf.depth)
		{
			nested.push(key);
		}
		// The canvas's frame target is a bucket holding `px`.
		let dims = if out == canvas {
			f.dims
		} else {
			self.dims_of(out)
		};
		let used = Rect::new(origin[0], origin[1], uw as f32 * factor / rs, uh as f32 * factor / rs);
		let comp = Comp {
			m:      m.to_cols_array(),
			quad:   r4(&src.outset(1.5 / rs)),
			src:    r4(&used),
			shape:  [0.0; 4],
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   [0.0; 4],
			params: [1.0, 0.0, surf.clip_f(), 0.0],
			extra:  [uw as f32 / dims[0] as f32, uh as f32 / dims[1] as f32, 0.0, 0.0],
		};
		self.push_comp(surf, comp, Pipe::Comp(BlendMode::Normal), out);
		surf.pending = None;
		let direct = top && surf.depth == 0 && out == canvas;
		if !direct {
			self.replay.forget();
		}
		let Some(items) = self.items.get_mut(surf.depth) else {
			return;
		};
		let first = items.len();
		let tiles = self.replay.tiles.len();
		// Where it lands relative to the surface's anchor, how it is sampled
		// and clipped: a change of any redraws the whole reference.
		let anchored = Mat4::from_translation(Vec3::new(-surf.anchor[0], -surf.anchor[1], 0.0)) * m;
		let how = mix(hash_of(&(anchored, ((rs, factor), f.size))), surf.clip_hash());
		let tile = crate::damage::TILE;
		let nx = px[0].div_ceil(tile).max(1);
		let spread = factor / rs;
		// The canvas tiles a replay patches the items of ([`Replay`]).
		let used_tiles = &mut self.replay.tiles;
		if f.tiles.len() <= 4 {
			// A handful of axis-aligned rects cost less than a cache lookup.
			let layout = (tile as f32 / rs, spread, nx);
			for (i, &hash) in f.tiles.iter().enumerate() {
				if let Some(bounds) = project_fragment_tile(&m, origin, src, surf.bounds, layout, i) {
					items.push((bounds, mix(hash, how)));
					if direct {
						used_tiles.push(i as u32);
					}
				}
			}
		} else {
			for (i, bounds, hash) in self.fragment_tiles.items(
				frame,
				&m,
				origin,
				src,
				surf.bounds,
				(rs, spread, nx),
				&f.tiles,
			) {
				items.push((bounds, mix(hash, how)));
				if direct {
					used_tiles.push(i as u32);
				}
			}
		}
		if direct {
			let end = self.items[0].len();
			self.replay.uses.push(FragUse {
				id: fragment.id,
				items: first..end,
				tiles: tiles..self.replay.tiles.len(),
				how,
				seen: Composited::of(f),
			});
		}
	}

	/// Plans `layer` without a raster of its own when its only content is one
	/// fragment reference drawn 1:1 and its only effects are opacity, a mask
	/// and spatial filters confined to an area ([`crate::Spatial::area`]): the
	/// fragment's canvas composites straight into `parent` under the layer's
	/// mask down to the blurred band, and only the band gets a raster,
	/// filtered from the canvas with the blurs' reach above it and kept
	/// while the canvas tiles it reads are unchanged. So a change elsewhere
	/// in the fragment redraws its canvas tile and nothing more, and the
	/// parent records the canvas per damage tile as [`Self::plan_fragment`]
	/// does. False, with nothing planned, for any other layer, or a fragment
	/// drawn smaller than its canvas or not yet drawn. `to_parent` maps the
	/// layer's px into the parent's.
	fn plan_fragment_layer(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		to_parent: &Mat4,
	) -> bool {
		let at = *cursor - 1;
		let (Some(&end), Some(Cmd::Fragment { rect, fragment })) =
			(self.hashes.end.get(at), cx.scene.cmds.get(at + 1))
		else {
			return false;
		};
		let plain = end == at + 3
			&& layer.backdrop.is_empty()
			&& layer.shape.is_none()
			&& layer.clip.is_none()
			&& layer.blend == BlendMode::Normal
			&& layer.opacity.is_finite()
			&& layer.filters.iter().all(
				|f| matches!(f, Filter::Custom { kind, params, .. } if kind.area(params).is_some()),
			);
		if !plain || cx.me == Some(fragment.id) {
			return false;
		}
		let Some(f) = cx.frags.get(fragment.id) else {
			return false;
		};
		let (rs, px) = (f.scale, f.px);
		if rs <= 0.0 || (rect.w - f.size[0]).abs() > 1e-3 || (rect.h - f.size[1]).abs() > 1e-3 {
			return false;
		}
		// Canvas-local px: the layer's local px less the reference's origin;
		// the canvas holds its window from `origin`.
		let origin = f.at.map(|t| t as f32 / rs);
		let src = Rect::new(origin[0], origin[1], px[0] as f32 / rs, px[1] as f32 / rs);
		let placed = *to_parent * Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0));
		let m = snap_transform(&placed, [0.0; 2], rs, parent);
		if minify_factor(rs / (parent.scale * transform_scale(&m, &src))) > 1.0 {
			return false;
		}
		*cursor = end;
		let opacity = layer.opacity.clamp(0.0, 1.0);
		let shown = project_bounds(&m, &src).is_some_and(|b| fragment_shows(&b, &parent.visible()));
		if opacity <= 0.0 || !shown {
			return true;
		}
		let to_canvas = |r: &Rect| r.translate(-rect.x, -rect.y);
		// The blurred band, from its first row to the canvas's bottom and on
		// whole texels, so the canvas above it and the band's raster meet on
		// the texel grid.
		let band = layer
			.filters
			.iter()
			.filter_map(|f| match f {
				Filter::Custom { kind, params, .. } => kind.area(params).map(|area| to_canvas(&area)),
				_ => None,
			})
			.reduce(|a, b| a.union(&b))
			.map(|area| area.intersect(&src))
			.filter(|area| !area.is_empty())
			.map(|area| {
				let top = (area.y * rs).floor() / rs;
				Rect::new(src.x, top, src.w, src.bottom() - top)
			});
		let (mask_kind, mask_geo, mask_base, mask_n) =
			self.push_mask(layer.mask.as_ref(), [layer.bounds.x - rect.x, layer.bounds.y - rect.y]);
		let comp = |quad: Rect, src: Rect, extra: [f32; 2], clip: f32| Comp {
			m:      m.to_cols_array(),
			quad:   r4(&quad),
			src:    r4(&src),
			shape:  [0.0; 4],
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   mask_geo,
			params: [opacity, 0.0, clip, mask_kind],
			extra:  [extra[0], extra[1], mask_base, mask_n],
		};
		// Quads reach past the canvas's edges for their anti-aliasing, but
		// the canvas and the band meet exactly at the band's top.
		let pad = 1.5 / rs;
		let split = band.map_or_else(|| src.bottom() + pad, |b| b.y);
		let top = Rect::new(src.x - pad, src.y - pad, src.w + 2.0 * pad, split - src.y + pad);
		let canvas = Tex::Fragment(fragment.id);
		if top.h > 0.0 {
			// The canvas's frame target is a bucket holding `px`.
			let ratio = [px[0] as f32 / f.dims[0] as f32, px[1] as f32 / f.dims[1] as f32];
			let c = comp(top, src, ratio, parent.clip_f());
			self.push_comp(parent, c, Pipe::Comp(BlendMode::Normal), canvas);
		}
		let banded = band.map(|band| {
			let b = self.band_raster(cx, sh, layer, rect, (fragment.id, f), band);
			let dims = self.dims_of(b.tex);
			let ext = [b.read.w * rs, b.read.h * rs];
			let quad = Rect::new(band.x - pad, band.y, band.w + 2.0 * pad, band.h + pad);
			let extra = [ext[0] / dims[0] as f32, ext[1] / dims[1] as f32];
			let c = comp(quad, b.read, extra, parent.clip_f());
			self.push_comp(parent, c, Pipe::Comp(BlendMode::Normal), b.tex);
			if b.tex == Tex::Cache(b.key)
				&& let Some(nested) = self.nested.get_mut(parent.depth)
			{
				nested.push(b.key);
			}
			(band, b.shows)
		});
		parent.pending = None;
		let Some(items) = self.items.get_mut(parent.depth) else {
			return true;
		};
		// As `plan_fragment`: one item per canvas tile above the band, and the
		// band as one, each under where and how the whole composites.
		let anchored =
			Mat4::from_translation(Vec3::new(-parent.anchor[0], -parent.anchor[1], 0.0)) * m;
		let how = mix(
			hash_of(&(anchored, (rs, f.size))),
			mix(composite_params(layer, &sh.images), parent.clip_hash()),
		);
		let above = Rect::new(src.x, src.y, src.w, split.min(src.bottom()) - src.y);
		let tile = crate::damage::TILE;
		let nx = px[0].div_ceil(tile).max(1);
		let t = tile as f32 / rs;
		for (i, hash) in f.tiles.iter().enumerate() {
			let (tx, ty) = ((i as u32 % nx) as f32, (i as u32 / nx) as f32);
			let local = Rect::new(origin[0] + tx * t, origin[1] + ty * t, t, t).intersect(&above);
			if !local.is_empty() {
				items.push((project_bounds(&m, &local).unwrap_or(parent.bounds), mix(*hash, how)));
			}
		}
		if let Some((band, shows)) = banded {
			items.push((project_bounds(&m, &band).unwrap_or(parent.bounds), mix(shows, how)));
		}
		true
	}

	/// The raster of `band` (canvas-local px, on whole texels) of fragment
	/// `id`'s canvas `f`, referenced at `rect` in `layer`, put through the
	/// layer's filters: read from the canvas with the filters' reach around
	/// it. Cached under where it lies and the filters, it is reused while the
	/// canvas tiles it reads are unchanged and filtered again into the same
	/// target when they change, so a band refreshed every frame allocates
	/// nothing.
	fn band_raster(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		layer: &Layer,
		rect: &Rect,
		(id, f): (FragmentId, &Published),
		band: Rect,
	) -> BandRaster {
		let (rs, px) = (f.scale, f.px);
		let reach = filter_margin(&layer.filters);
		let texel = |v: f32, up: bool| {
			let t = v * rs;
			(if up { t.ceil() } else { t.floor() }) as i64
		};
		// Texels of the fragment's full raster, within the canvas's window
		// (`px` of them from `at`).
		let [ax, ay] = f.at.map(i64::from);
		let read = band.outset(reach);
		let x0 = texel(read.x, false).max(ax);
		let y0 = texel(read.y, false).max(ay);
		let x1 = texel(read.right(), true).min(ax + i64::from(px[0]));
		let y1 = texel(read.bottom(), true).min(ay + i64::from(px[1]));
		let ext = [(x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32];
		let origin = [x0 as f32 / rs, y0 as f32 / rs];
		let read = Rect::new(origin[0], origin[1], ext[0] as f32 / rs, ext[1] as f32 / rs);
		// The band's identity: the canvas, the texels it covers and the
		// filters; and what it shows: the canvas tiles it reads.
		let mut h = stencil_hash::hasher();
		h.write_u64(id.get());
		for v in [x0, y0, x1, y1] {
			h.write_i64(v);
		}
		h.write_u64(filters_hash(&layer.filters, &sh.images));
		[layer.bounds.x - rect.x, layer.bounds.y - rect.y, rs].feed(&mut h);
		let key = h.finish();
		let tile = i64::from(crate::damage::TILE);
		let nx = i64::from(px[0].div_ceil(crate::damage::TILE).max(1));
		let mut h = stencil_hash::hasher();
		for ty in (y0 - ay).div_euclid(tile)..=(y1 - 1 - ay).div_euclid(tile) {
			for tx in (x0 - ax).div_euclid(tile)..=(x1 - 1 - ax).div_euclid(tile) {
				let i = usize::try_from(ty * nx + tx).unwrap_or(usize::MAX);
				h.write_u64(f.tiles.get(i).copied().unwrap_or(0));
			}
		}
		// Never 0, which marks other rasters.
		let content = h.finish() | 1;
		let frame = sh.frame;
		let entry = self.cache.get(&key);
		if entry.is_some_and(|e| {
			e.content == content && e.ext == ext && e.complete && (e.created < frame || e.ordered)
		}) {
			self.keep(sh, key);
			return BandRaster { tex: Tex::Cache(key), read, key, shows: content };
		}
		// A target this frame has not sampled yet takes the new pixels.
		let refill =
			entry.is_some_and(|e| e.used < frame && e.target.w >= ext[0] && e.target.h >= ext[1]);
		let device = cx.device;
		let mut ops = Vec::new();
		let map = layer.bounds.translate(-rect.x, -rect.y);
		let mut space = DispSpace::identity(map, origin);
		// The first filter pass reads the band's texels straight from the
		// canvas (every filter here has an area and reads crops in place,
		// see `plan_fragment_layer`), so no copy of them is made first.
		space.src_at = [(x0 - ax) as f32, (y0 - ay) as f32];
		let canvas = Tex::Fragment(id);
		let mut filtered = self.apply_filters(
			device,
			sh,
			rs,
			canvas,
			ext,
			&layer.filters,
			false,
			&space,
			&mut ops,
			true,
		);
		if filtered == canvas {
			// No filter ran (masks not uploaded): the band is the canvas's
			// texels, copied out.
			let target = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
			let mut surf = self.new_surf(sh, target, origin, ext, rs, [0.0; 4], self.chain.len());
			let copy = Comp {
				m:      Mat4::IDENTITY.to_cols_array(),
				quad:   r4(&read),
				src:    [ax as f32 / rs, ay as f32 / rs, px[0] as f32 / rs, px[1] as f32 / rs],
				shape:  [0.0; 4],
				sr0:    [0.0; 4],
				sr1:    [0.0; 4],
				mask:   [0.0; 4],
				params: [1.0, 0.0, surf.clip_f(), 0.0],
				extra:  [px[0] as f32 / f.dims[0] as f32, px[1] as f32 / f.dims[1] as f32, 0.0, 0.0],
			};
			self.push_comp(&mut surf, copy, Pipe::Comp(BlendMode::Normal), canvas);
			self.emit(surf);
			filtered = target;
		}
		let texels = [x0, y0, i64::from(ext[0]), i64::from(ext[1])];
		let ordered = self.hold == 0;
		let cached = if refill {
			true
		} else if self.cache.get(&key).is_none_or(|e| e.used < frame) {
			self.insert_cache(sh, device, key, texels, rs, [0.0; 2], 1.0, ext);
			true
		} else {
			false
		};
		let out = if cached {
			if !retarget_last(&mut ops, filtered, Tex::Cache(key)) {
				ops.push(Op::Copy { src: filtered, dst: Tex::Cache(key), extent: ext });
			}
			self.release(filtered);
			if let Some(e) = self.cache.get_mut(&key) {
				e.rect = texels;
				e.ext = ext;
				e.created = frame;
				e.used = frame;
				e.ordered = ordered;
				e.complete = true;
				e.content = content;
			}
			Tex::Cache(key)
		} else {
			filtered
		};
		self.ops.extend(ops);
		BandRaster { tex: out, read, key, shows: content }
	}

	/// The backdrop root's chain index and, per surface from it up to the top
	/// of the chain, the map from that surface's px to the top surface's px.
	fn chain_maps(&self) -> (usize, Vec<Mat4>) {
		let n = self.chain.len() - 1;
		let mut root = n;
		while root > 0 && self.chain[root].see_through {
			root -= 1;
		}
		let mut maps = vec![Mat4::IDENTITY; n - root + 1];
		for i in (root..n).rev() {
			maps[i - root] = maps[i + 1 - root] * self.chain[i + 1].to_parent.inverse();
		}
		(root, maps)
	}

	fn plan_backdrop(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		parent: &mut Surf,
		layer: &Layer,
		m: &Mat4,
		shape: Rect,
		radii: Radii,
		opacity: f32,
	) {
		let scale = parent.scale;
		if shape.is_empty() {
			return;
		}
		let m = *m;
		let mut bb: Option<Rect> = None;
		for (x, y) in corners(&shape) {
			let h = m * Vec4::new(x, y, 0.0, 1.0);
			if h.w <= 1e-6 {
				return;
			}
			let p = Rect::new(h.x / h.w, h.y / h.w, 0.0, 0.0);
			bb = Some(bb.map_or(p, |b| b.union(&p)));
		}
		let Some(bb) = bb else {
			return;
		};
		if !bb.outset(1.0).intersects(&parent.visible()) {
			return;
		}
		let pb = bb.intersect(&parent.bounds);
		let rx0 = ((pb.x - parent.origin[0]) * scale).floor().max(0.0);
		let ry0 = ((pb.y - parent.origin[1]) * scale).floor().max(0.0);
		let rx1 = ((pb.right() - parent.origin[0]) * scale)
			.ceil()
			.min(parent.extent[0] as f32);
		let ry1 = ((pb.bottom() - parent.origin[1]) * scale)
			.ceil()
			.min(parent.extent[1] as f32);
		if rx1 <= rx0 || ry1 <= ry0 {
			return;
		}
		let (rw, rh) = ((rx1 - rx0) as u32, (ry1 - ry0) as u32);
		let margin = (filter_margin(&layer.backdrop) * scale * transform_scale(&m, &shape))
			.ceil()
			.clamp(0.0, 2048.0) as u32;
		let (align, guard) = slot_spacing(&layer.backdrop, scale);
		let fit = sh.max_dim.saturating_sub(2 * guard).max(1);
		let tw = (rw + 2 * margin).min(fit);
		let th = (rh + 2 * margin).min(fit);
		let tex_origin = [rx0 - margin as f32, ry0 - margin as f32];
		// The region actually read, in the parent's logical px.
		let read = Rect::new(
			parent.origin[0] + rx0 / scale,
			parent.origin[1] + ry0 / scale,
			rw as f32 / scale,
			rh as f32 / scale,
		);
		// Everything the filtered result depends on: the filter chain, where it
		// lands, and every item drawn so far under the region in each surface
		// the backdrop sees (up to its backdrop root).
		let (root, maps) = self.chain_maps();
		let mut h = stencil_hash::hasher();
		filters_hash(&layer.backdrop, &sh.images).feed(&mut h);
		(shape, radii).feed(&mut h);
		layer.shape.feed(&mut h);
		(m, layer.clip).feed(&mut h);
		(parent.origin, parent.scale).feed(&mut h);
		[rx0, ry0, rx1, ry1].feed(&mut h);
		parent.clear.map(f64::to_bits).feed(&mut h);
		let mut root_read = None;
		for (i, map) in (root..self.chain.len()).zip(&maps) {
			let s = self.chain[i];
			(s.to_parent, ((s.origin, s.anchor), s.scale)).feed(&mut h);
			let region = inverse_bounds(map, &read);
			if i == 0 {
				root_read = Some(region.unwrap_or(Rect::new(-1e9, -1e9, 2e9, 2e9)));
			}
			for (b, item) in self.items.get(i).map_or_default(Vec::as_slice) {
				if region.is_none_or(|r| r.intersects(b)) {
					h.write_u64(*item);
				}
			}
		}
		let key = h.finish();
		let frame = sh.frame;
		let space = DispSpace::from_transform(&m, shape, parent.origin, tex_origin);
		let reused = self
			.backdrops
			.get_mut(&key)
			.filter(|e| e.created < frame)
			.map(|e| {
				e.used = frame;
				(e.atlas, e.origin)
			});
		let job = if let Some((atlas, origin)) = reused {
			if let Some(a) = self.backdrop_atlases.get_mut(&atlas) {
				a.used = frame;
			}
			(atlas, Some(origin))
		} else {
			let cell =
				[(tw + 2 * guard).div_ceil(align) * align, (th + 2 * guard).div_ceil(align) * align];
			let area = u64::from(cell[0]) * u64::from(cell[1]);
			let shares = !layer
				.backdrop
				.iter()
				.any(|f| matches!(f, Filter::Displacement { .. } | Filter::Custom { .. }))
				&& cell[0].max(cell[1]) <= sh.max_dim / 2;
			let sig = shares.then(|| hash_of(&layer.backdrop[..]));
			// Something drawn since the batch began shows through this region:
			// its passes must run later than the batch's.
			if parent
				.batch
				.as_ref()
				.is_some_and(|b| self.batch_conflicts(b, parent, &read))
			{
				self.flush_backdrops(cx.device, sh, parent);
			}
			let draws = self.see_through_draws(parent);
			if parent.batch.is_none() {
				parent.segs.push(Seg::Ops(Vec::new()));
				parent.batch = Some(BackdropBatch {
					seg:    parent.segs.len() - 1,
					mark:   self.items.get(parent.depth).map_or_default(Vec::len),
					late:   Vec::new(),
					groups: Vec::new(),
				});
			}
			let Some(batch) = parent.batch.as_mut() else {
				return;
			};
			let at = if let Some(at) = batch
				.groups
				.iter()
				.position(|g| sig.is_some() && g.sig == sig && g.area + area <= ATLAS_BUDGET)
			{
				at
			} else {
				let atlas = self.next_atlas;
				self.next_atlas += 1;
				batch.groups.push(BackdropGroup {
					sig,
					filters: layer.backdrop.clone(),
					atlas,
					align,
					guard,
					area: 0,
					jobs: Vec::new(),
				});
				batch.groups.len() - 1
			};
			let group = &mut batch.groups[at];
			group.area += area;
			group.jobs.push(BackdropJob {
				key,
				region: [rx0 as u32, ry0 as u32, rw, rh],
				margin,
				ext: [tw, th],
				tex_origin,
				// The punch and composite pushed below.
				comps: [self.comps.len(), self.comps.len() + 1],
				draws,
				space,
			});
			// Reading the persistent frame needs it redrawn there first.
			if let Some(r) = root_read {
				self.root_reads.push(r);
			}
			(group.atlas, None)
		};
		let out = Tex::Backdrop(job.0);
		// The layer's clip (CSS `clip-path`) clips the filtered backdrop too;
		// the filter itself (lens map placement) still spans the full shape.
		let (shape, radii) = match layer.clip {
			Some(clip) => intersect_rounded((shape, radii), clip),
			None => (shape, radii.clamped(&shape)),
		};
		let (mut sr0, sr1) = radii4(&radii);
		let mut coverage = r4(&shape);
		if let Some(set) = &layer.shape {
			let index = self.push_shape(set, [0.0; 2]);
			let local_clip = if let Some((r, radii)) = layer.clip {
				let (a, b) = radii4(&radii.clamped(&r));
				self.push_data(&[r4(&r), a, b, [0.0, -1.0, 0.0, 0.0]]) as f32
			} else {
				-1.0
			};
			coverage[2] = -1.0;
			sr0 = [index as f32, local_clip, 0.0, 0.0];
		}
		let (mask_kind, mask_geo, mask_base, mask_n) =
			self.push_mask(layer.mask.as_ref(), [layer.bounds.x, layer.bounds.y]);
		// A result computed this frame gets its slot once its batch is packed.
		let (src, ext) = job
			.1
			.map_or_default(|origin| self.backdrop_src(job.0, origin, tex_origin));
		let comp = Comp {
			m: m.to_cols_array(),
			quad: r4(&shape.outset(1.5 / scale)),
			src,
			shape: coverage,
			sr0,
			sr1,
			mask: mask_geo,
			params: [opacity, 1.0, parent.clip_f(), mask_kind],
			extra: [ext[0], ext[1], mask_base, mask_n],
		};
		parent.pending = None;
		// The filtered backdrop replaces the parent's pixels under the shape
		// rather than lying over them: where it is translucent (a see-through
		// window's page), the unfiltered content must not show through it.
		// The punch clears what the composite leaves of them (see mode 3 in
		// `composite.wgsl`); over an opaque result it clears nothing.
		let punch = Comp { params: [opacity, 3.0, parent.clip_f(), mask_kind], ..comp };
		self.push_comp(parent, punch, Pipe::Comp(BlendMode::DestinationOut), out);
		self.push_comp(parent, comp, Pipe::Comp(BlendMode::Normal), out);
		if job.1.is_none()
			&& let Some(batch) = parent.batch.as_mut()
			&& let Some(bounds) = parent.pending
		{
			batch.late.push(bounds);
		}
		let how = composite_params(layer, &sh.images);
		self.finish_item(sh, parent, mix(key, how));
	}

	/// Composite `src` rect and texel scale (`Comp::src`, `Comp::extra.xy`)
	/// sampling the backdrop result at texel `origin` of `atlas`, whose texel
	/// 0 sits at parent device px `tex_origin`.
	fn backdrop_src(
		&self,
		atlas: u64,
		origin: [u32; 2],
		tex_origin: [f32; 2],
	) -> ([f32; 4], [f32; 2]) {
		let ext = self.backdrop_atlases.get(&atlas).map_or([1, 1], |a| a.ext);
		let dims = self.dims_of(Tex::Backdrop(atlas));
		let (w, h) = (ext[0] as f32, ext[1] as f32);
		([tex_origin[0] - origin[0] as f32, tex_origin[1] - origin[1] as f32, w, h], [
			w / dims[0] as f32,
			h / dims[1] as f32,
		])
	}

	/// Whether a backdrop reading `read` (the parent's logical px) must not
	/// join `batch`: something drawn since the batch began, whose pixels its
	/// source would miss, overlaps the region.
	fn batch_conflicts(&self, batch: &BackdropBatch, parent: &Surf, read: &Rect) -> bool {
		let read = read.outset(1.0 / parent.scale);
		if parent.through {
			// The source replays the parent's draws as of this backdrop; only
			// textures produced after the batch's passes are missing.
			return batch.late.iter().any(|b| b.intersects(&read));
		}
		self
			.items
			.get(parent.depth)
			.and_then(|items| items.get(batch.mark..))
			.is_some_and(|items| items.iter().any(|(b, _)| b.intersects(&read)))
	}

	/// Runs `surf`'s pending backdrop batch: per group, the sources of every
	/// region packed into one atlas (composed in one pass for a see-through
	/// surface), one extraction pass with mirrored margins, the filter chain
	/// once over the atlas, the result kept as the group's backdrop atlas.
	/// The passes land in the batch's placeholder segment.
	fn flush_backdrops(&mut self, device: &gpu::Device, sh: &Shared, surf: &mut Surf) {
		let Some(batch) = surf.batch.take() else {
			return;
		};
		let frame = sh.frame;
		let scale = surf.scale;
		let mut ops = Vec::new();
		for group in batch.groups {
			let BackdropGroup { filters, atlas, align, guard, mut jobs, .. } = group;
			let cells: Vec<[u32; 2]> = jobs
				.iter()
				.map(|j| {
					[
						(j.ext[0] + 2 * guard).div_ceil(align) * align,
						(j.ext[1] + 2 * guard).div_ceil(align) * align,
					]
				})
				.collect();
			let (cell_at, ext) = pack(&cells, sh.max_dim);
			debug_assert!(ext[0] <= sh.max_dim && ext[1] <= sh.max_dim, "atlas {ext:?}");
			let slots: Vec<[u32; 2]> = cell_at
				.iter()
				.map(|c| [c[0] + guard, c[1] + guard])
				.collect();
			// A see-through surface's regions are composed into an atlas of
			// the same layout (each region where its slot's margin ends).
			let see_through = jobs.iter().any(|j| j.draws.is_some());
			let source = if see_through {
				let target = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
				let mut compose = Vec::with_capacity(jobs.len());
				for (j, slot) in jobs.iter_mut().zip(&slots) {
					let at = [slot[0] + j.margin, slot[1] + j.margin];
					let origin = [
						surf.origin[0] + (j.region[0] as f32 - at[0] as f32) / scale,
						surf.origin[1] + (j.region[1] as f32 - at[1] as f32) / scale,
					];
					let size = [ext[0] as f32, ext[1] as f32];
					// Compose passes are single-sample (see `Canvas::encode`).
					let edge = sh.pixel_edge;
					let globals =
						self.push_globals(Globals { origin, size, scale, edge, viewport: [0.0; 2] });
					compose.push(Slot {
						globals,
						rect: [at[0], at[1], j.region[2], j.region[3]],
						draws: j.draws.take().unwrap_or_default(),
					});
				}
				ops.push(Op::Compose { target, extent: ext, slots: compose });
				Some(target)
			} else {
				None
			};
			let tmp = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
			let mut extract = Vec::with_capacity(jobs.len());
			for ((j, slot), (cell, size)) in jobs.iter().zip(&slots).zip(cell_at.iter().zip(&cells)) {
				let from = if see_through {
					[slot[0] + j.margin, slot[1] + j.margin]
				} else {
					[j.region[0], j.region[1]]
				};
				let mut p = FParams::new(fmode::EXTRACT);
				p.v[0] = [from[0] as f32, from[1] as f32, j.region[2] as f32, j.region[3] as f32];
				p.v[1] = [j.margin as f32, slot[0] as f32, slot[1] as f32, 0.0];
				p.v[2] = [j.ext[0] as f32, j.ext[1] as f32, 0.0, 0.0];
				extract.push((self.push_fparams(p), [cell[0], cell[1], size[0], size[1]]));
			}
			ops.push(Op::Extract {
				target: tmp,
				extent: ext,
				src:    source.unwrap_or(surf.target),
				slots:  extract,
			});
			// Only a group of one can hold a displacement (placed per layer).
			let space = &mut jobs[0].space;
			space.tex_origin =
				[space.tex_origin[0] - slots[0][0] as f32, space.tex_origin[1] - slots[0][1] as f32];
			let out = self.apply_filters(
				device,
				sh,
				scale,
				tmp,
				ext,
				&filters,
				true,
				&jobs[0].space,
				&mut ops,
				false,
			);
			let target = self.take_target(sh, device, ext[0], ext[1]);
			self
				.backdrop_atlases
				.insert(atlas, BackdropAtlas { target, ext, used: frame });
			if !retarget_last(&mut ops, out, Tex::Backdrop(atlas)) {
				ops.push(Op::Copy { src: out, dst: Tex::Backdrop(atlas), extent: ext });
			}
			self.timings.backdrops += jobs.len() as u32;
			for (j, slot) in jobs.iter().zip(&slots) {
				self.backdrops.insert(j.key, BackdropEntry {
					atlas,
					origin: *slot,
					created: frame,
					used: frame,
				});
				let (src, texel) = self.backdrop_src(atlas, *slot, j.tex_origin);
				for at in j.comps {
					if let Some(c) = self.comps.get_mut(at) {
						c.src = src;
						c.extra[0] = texel[0];
						c.extra[1] = texel[1];
					}
				}
			}
		}
		if let Some(Seg::Ops(placeholder)) = surf.segs.get_mut(batch.seg) {
			*placeholder = ops;
		}
	}

	/// Applies `filters` in order to `input` (extent `ext`), appending passes
	/// to `ops`. With `release`, intermediate targets return to the pool as
	/// soon as their last reader is planned (only valid when `ops` runs in
	/// planning order, i.e. goes straight to the global list).
	fn apply_filters(
		&mut self,
		device: &gpu::Device,
		sh: &Shared,
		scale: f32,
		input: Tex,
		ext: [u32; 2],
		filters: &[Filter],
		clamp: bool,
		space: &DispSpace,
		ops: &mut Vec<Op>,
		release: bool,
	) -> Tex {
		let mut cur = input;
		for f in filters {
			// Identity steps cost a pass and change nothing.
			if identity_filter(f, scale) {
				continue;
			}
			let next = match *f {
				Filter::ColorMatrix(rows) => self.color_matrix(sh, device, cur, ext, rows, ops),
				Filter::LuminanceToAlpha => self.filter_op(
					sh,
					device,
					ext,
					FParams::new(fmode::LUMINANCE_TO_ALPHA),
					cur,
					Tex::Dummy,
					ops,
				),
				Filter::Blur(s) => self.blur(sh, device, cur, ext, s * scale, clamp, ops, release),
				Filter::Saturate(s) => self.color_matrix(sh, device, cur, ext, saturate_rows(s), ops),
				Filter::Brightness(b) => {
					self.color_matrix(sh, device, cur, ext, diag(b, b, b, 1.0), ops)
				},
				Filter::Opacity(o) => {
					self.color_matrix(sh, device, cur, ext, diag(1.0, 1.0, 1.0, o.clamp(0.0, 1.0)), ops)
				},
				Filter::DropShadow { offset, sigma, color } => {
					self.drop_shadow(sh, device, cur, ext, offset, sigma, color, scale, ops, release)
				},
				Filter::Displacement { map, scale: s, pre_blur } => {
					if !sh.images.contains_key(&map.0) {
						continue;
					}
					let src = self.blur(sh, device, cur, ext, pre_blur * scale, clamp, ops, release);
					let out = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
					let mut p = FParams::new(fmode::DISPLACE);
					p.v[0] = space.inv;
					p.v[1] = [space.t[0], space.t[1], 0.0, 0.0];
					p.v[2] = space.fwd;
					p.v[3] = r4(&space.map);
					p.v[4] = [s[0], s[1], s[2], 0.0];
					p.v[5] = [space.tex_origin[0], space.tex_origin[1], scale, 0.0];
					p.v[6] = [space.origin[0], space.origin[1], 0.0, 0.0];
					let params = self.push_fparams(p);
					ops.push(Op::Filter {
						target: out,
						extent: ext,
						params,
						src,
						aux: Tex::Image(map.0),
						kind: None,
					});
					if release && src != cur {
						self.release(src);
					}
					out
				},
				Filter::Custom { kind, ref params, aux, ref shape } => {
					let (aux, a8) = match aux {
						Some(image) => match sh.images.get(&image.0) {
							Some(entry) => (Tex::Image(image.0), entry.a8),
							None => continue,
						},
						None => (cur, false),
					};
					// A spatial kind's pre-blur feeds its first pass.
					let src = match kind.pre_blur(params) {
						Some(sigma) => {
							self.blur(sh, device, cur, ext, sigma.max(0.0) * scale, clamp, ops, release)
						},
						None => cur,
					};
					let row = shape
						.as_ref()
						.map_or(NONE, |s| self.push_shape(s, [0.0; 2]));
					let pass = CustomPass {
						kind,
						params,
						row,
						flags: u32::from(clamp && kind.spatial().is_some_and(|s| s.clamp))
							| (u32::from(a8) << 1),
						space: kind.spatial().map(|_| (space, src == input)),
					};
					let next = self.custom_filter(sh, device, &pass, scale, src, aux, ext, ops, release);
					if release && src != cur {
						self.release(src);
					}
					next
				},
			};
			if release && next != cur && cur != input {
				self.release(cur);
			}
			cur = next;
		}
		cur
	}

	/// Halves `src` (extent `ext`) with 2x2 box filtering until reduced by
	/// `target` (a power of two, see [`minify_factor`]). Returns the texture
	/// and its used extent. With `release`, inputs return to the pool once read
	/// (only when `ops` runs in planning order).
	fn minify(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		src: Tex,
		ext: [u32; 2],
		target: f32,
		ops: &mut Vec<Op>,
		release: bool,
	) -> (Tex, [u32; 2]) {
		let mut cur = src;
		let mut cw = ext;
		for _ in 0..target.log2().round().max(0.0) as u32 {
			let nw = [cw[0].div_ceil(2), cw[1].div_ceil(2)];
			let mut p = FParams::new(fmode::RESAMPLE);
			p.v[0] = [2.0, 2.0, 0.0, 0.0];
			p.v[1] = [cw[0] as f32, cw[1] as f32, 0.0, 0.0];
			let t = self.filter_op(sh, device, nw, p, cur, Tex::Dummy, ops);
			if release {
				self.release(cur);
			}
			cur = t;
			cw = nw;
		}
		(cur, cw)
	}

	fn filter_op(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		ext: [u32; 2],
		p: FParams,
		src: Tex,
		aux: Tex,
		ops: &mut Vec<Op>,
	) -> Tex {
		let target = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
		let params = self.push_fparams(p);
		ops.push(Op::Filter { target, extent: ext, params, src, aux, kind: None });
		target
	}

	/// The passes of `custom` over `src` (extent `ext`, `scale` device px
	/// per logical px), each reading the one before and `aux`. With
	/// `release`, intermediate results return to the pool once read (only
	/// when `ops` runs in planning order).
	fn custom_filter(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		custom: &CustomPass<'_>,
		scale: f32,
		src: Tex,
		aux: Tex,
		ext: [u32; 2],
		ops: &mut Vec<Op>,
		release: bool,
	) -> Tex {
		let kind = custom.kind;
		let mut p = FParams::new(fmode::CUSTOM);
		p.flags = custom.flags;
		p.row = custom.row;
		let mut src_at = [0.0; 2];
		if let Some((space, in_place)) = custom.space {
			p.v[0] = space.inv;
			p.v[1] = [space.t[0], space.t[1], 0.0, 0.0];
			p.v[2] = space.fwd;
			p.v[3] = r4(&space.map);
			p.v[5] = [space.tex_origin[0], space.tex_origin[1], scale, 0.0];
			p.v[6] = [space.origin[0], space.origin[1], ext[0] as f32, ext[1] as f32];
			for (row, column) in p.v[8..11]
				.iter_mut()
				.zip(space.unproject.to_cols_array_2d())
			{
				*row = [column[0], column[1], column[2], 0.0];
			}
			for (row, column) in p.v[11..14].iter_mut().zip(space.project.to_cols_array_2d()) {
				*row = [column[0], column[1], column[2], 0.0];
			}
			for (at, param) in [4, 7]
				.into_iter()
				.zip(custom.params.iter().take(MAX_SPATIAL_PARAMS))
			{
				p.v[at] = *param;
			}
			if in_place {
				src_at = space.src_at;
			}
		} else {
			for (v, param) in
				p.v.iter_mut()
					.zip(custom.params.iter().take(MAX_FILTER_PARAMS))
			{
				*v = *param;
			}
		}
		p.v[MAX_FILTER_PARAMS] = [ext[0] as f32, ext[1] as f32, scale, f32::from(kind.passes())];
		let mut cur = src;
		for pass in 0..kind.passes() {
			p.n = i32::from(pass);
			// Only the first pass reads the input, in place from `src_at` on.
			if custom.space.is_some() {
				let at = if pass == 0 { src_at } else { [0.0; 2] };
				p.v[1][2] = at[0];
				p.v[1][3] = at[1];
			}
			let target = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
			let params = self.push_fparams(p);
			ops.push(Op::Filter { target, extent: ext, params, src: cur, aux, kind: Some(kind) });
			if release && cur != src {
				self.release(cur);
			}
			cur = target;
		}
		cur
	}

	/// Applies color matrix `rows` (four rows of RGBA weights and a bias, on
	/// unpremultiplied values) to `src`: folded into the pass that produced
	/// `src` when it can take one, else a pass of its own.
	fn color_matrix(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		src: Tex,
		ext: [u32; 2],
		rows: [[f32; 5]; 4],
		ops: &mut Vec<Op>,
	) -> Tex {
		// Fold into the pass that produced `src` when it can take a matrix.
		let folded = match ops.last() {
			Some(Op::Filter { target, params, .. }) if *target == src => {
				self.fold_matrix(std::iter::once(*params), rows)
			},
			Some(Op::Extract { target, slots, .. }) if *target == src => {
				self.fold_matrix(slots.iter().map(|s| s.0), rows)
			},
			_ => false,
		};
		if folded {
			return src;
		}
		let mut p = FParams::new(fmode::MATRIX);
		for (c, col) in p.v.iter_mut().take(5).enumerate() {
			*col = [rows[0][c], rows[1][c], rows[2][c], rows[3][c]];
		}
		self.filter_op(sh, device, ext, p, src, Tex::Dummy, ops)
	}

	/// Folds color matrix `rows` into the resample or extraction passes with
	/// filter params `params` (all of them or none); true when folded. A
	/// bias folds only into resamples: they write their whole target, as the
	/// matrix's own pass would, while an extraction leaves its guard bands
	/// transparent, which a bias would have tinted.
	fn fold_matrix(
		&mut self,
		params: impl Iterator<Item = u32> + Clone,
		rows: [[f32; 5]; 4],
	) -> bool {
		let slot = |p: u32| p as usize / SLOT as usize;
		let biased = rows.iter().any(|row| row[4] != 0.0);
		let foldable = params.clone().all(|p| {
			self.fparams.get(slot(p)).is_some_and(|p| {
				let modes = if biased {
					matches!(p.mode, fmode::RESAMPLE)
				} else {
					matches!(p.mode, fmode::RESAMPLE | fmode::EXTRACT)
				};
				modes && p.flags & 2 == 0
			})
		});
		if !foldable {
			return false;
		}
		for p in params {
			if let Some(p) = self.fparams.get_mut(slot(p)) {
				p.flags |= 2;
				for (c, col) in p.v[8..13].iter_mut().enumerate() {
					*col = [rows[0][c], rows[1][c], rows[2][c], rows[3][c]];
				}
			}
		}
		true
	}

	/// Skia-style Gaussian: halve resolution until sigma <= 4, separable
	/// blur, bilinear upsample. `sigma` is in device px.
	fn blur(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		src: Tex,
		ext: [u32; 2],
		sigma: f32,
		clamp: bool,
		ops: &mut Vec<Op>,
		release: bool,
	) -> Tex {
		if sigma.is_nan() || sigma < 0.2 {
			return src;
		}
		let flags = u32::from(clamp);
		let mut cur = src;
		let mut cw = ext;
		let mut s = sigma;
		let mut factor = 1.0_f32;
		if let Some((t, w, f)) = self.fold_downsample(sh, device, src, ext, sigma, ops) {
			cur = t;
			cw = w;
			factor = f as f32;
			s = sigma / factor;
		}
		while s > 4.0 && cw[0] > 4 && cw[1] > 4 {
			let nw = [cw[0].div_ceil(2), cw[1].div_ceil(2)];
			let mut p = FParams::new(fmode::RESAMPLE);
			p.flags = flags;
			p.v[0] = [2.0, 2.0, 0.0, 0.0];
			p.v[1] = [cw[0] as f32, cw[1] as f32, 0.0, 0.0];
			let t = self.filter_op(sh, device, nw, p, cur, Tex::Dummy, ops);
			if release && cur != src {
				self.release(cur);
			}
			cur = t;
			cw = nw;
			s *= 0.5;
			factor *= 2.0;
		}
		let r = ((3.0 * s).ceil() as usize).clamp(1, MAX_TAPS as usize);
		let mut weights = [0.0_f32; MAX_TAPS as usize + 1];
		let mut sum = 0.0;
		for (i, w) in weights.iter_mut().enumerate().take(r + 1) {
			let x = i as f32;
			*w = (-(x * x) / (2.0 * s * s)).exp();
			sum += if i == 0 { *w } else { 2.0 * *w };
		}
		let pass = |dir: [f32; 2]| {
			let mut p = FParams::new(fmode::BLUR);
			p.n = r as i32;
			p.flags = flags;
			p.v[0] = [dir[0], dir[1], cw[0] as f32, cw[1] as f32];
			for (i, w) in weights.iter().enumerate().take(r + 1) {
				p.v[1 + i / 4][i % 4] = w / sum;
			}
			p
		};
		let (ph, pv) = (pass([1.0, 0.0]), pass([0.0, 1.0]));
		let t1 = self.filter_op(sh, device, cw, ph, cur, Tex::Dummy, ops);
		if release && cur != src {
			self.release(cur);
		}
		let t2 = self.filter_op(sh, device, cw, pv, t1, Tex::Dummy, ops);
		if release {
			self.release(t1);
		}
		if factor <= 1.0 {
			return t2;
		}
		let mut p = FParams::new(fmode::RESAMPLE);
		p.flags = flags;
		p.v[0] = [1.0 / factor, 1.0 / factor, 0.0, 0.0];
		p.v[1] = [cw[0] as f32, cw[1] as f32, 0.0, 0.0];
		let up = self.filter_op(sh, device, ext, p, t2, Tex::Dummy, ops);
		if release {
			self.release(t2);
		}
		up
	}

	/// Moves [`Self::blur`]'s halvings of `src` (extent `ext`, for `sigma`)
	/// into the extraction pass that writes it, when that pass is the last
	/// planned op: the extraction then writes the downsampled atlas (each
	/// texel the mean of its block, which the halvings compute level by
	/// level; slots and the atlas extent are multiples of the block, see
	/// [`slot_spacing`]). Returns the new texture, its extent and the factor.
	fn fold_downsample(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		src: Tex,
		ext: [u32; 2],
		sigma: f32,
		ops: &mut [Op],
	) -> Option<(Tex, [u32; 2], u32)> {
		let Some(Op::Extract { target, extent, slots, .. }) = ops.last() else {
			return None;
		};
		if *target != src || *extent != ext {
			return None;
		}
		let (mut s, mut cw, mut f) = (sigma, ext, 1_u32);
		while s > 4.0 && cw[0] > 4 && cw[1] > 4 {
			cw = [cw[0].div_ceil(2), cw[1].div_ceil(2)];
			s *= 0.5;
			f *= 2;
		}
		let slot = |p: u32| p as usize / SLOT as usize;
		let exact = ext[0].is_multiple_of(f)
			&& ext[1].is_multiple_of(f)
			&& slots.iter().all(|&(p, r)| {
				r.iter().all(|v| v.is_multiple_of(f))
					&& self.fparams.get(slot(p)).is_some_and(|p| p.v[1][3] <= 1.0)
			});
		if f == 1 || !exact {
			return None;
		}
		let out = Tex::Pool(self.acquire(sh, device, cw[0], cw[1]));
		let Some(Op::Extract { target, extent, slots, .. }) = ops.last_mut() else {
			return None;
		};
		*target = out;
		*extent = cw;
		for (p, r) in slots.iter_mut() {
			*r = r.map(|v| v / f);
			if let Some(p) = self.fparams.get_mut(slot(*p)) {
				p.v[1][3] = f as f32;
			}
		}
		self.release(src);
		Some((out, cw, f))
	}

	/// CSS `drop-shadow()`: blurred, tinted, offset alpha under the source.
	fn drop_shadow(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		src: Tex,
		ext: [u32; 2],
		offset: [f32; 2],
		sigma: f32,
		color: Rgba,
		scale: f32,
		ops: &mut Vec<Op>,
		release: bool,
	) -> Tex {
		let mut p = FParams::new(fmode::TINT);
		p.v[0] = color.clamp().premultiply().0;
		let tint = self.filter_op(sh, device, ext, p, src, Tex::Dummy, ops);
		let blurred = self.blur(sh, device, tint, ext, sigma * scale, false, ops, release);
		if release && blurred != tint {
			self.release(tint);
		}
		let mut p = FParams::new(fmode::MERGE);
		p.v[0] = [offset[0] * scale, offset[1] * scale, 0.0, 0.0];
		let out = self.filter_op(sh, device, ext, p, src, blurred, ops);
		if release {
			self.release(blurred);
		}
		out
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{GlyphSource, Gpu, Renderer};

	struct NoGlyphs;

	impl GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _: crate::GlyphKey) -> Option<crate::GlyphImage> {
			None
		}
	}

	#[test]
	fn fragment_tile_bounds_survive_pixel_updates_but_not_placement_changes() {
		let mut cache = FragmentTiles::default();
		let src = Rect::new(32.0, 64.0, 256.0, 320.0);
		let fallback = Rect::new(0.0, 0.0, 480.0, 480.0);
		let first: Vec<_> = cache
			.items(1, &Mat4::IDENTITY, [src.x, src.y], src, fallback, (1.0, 1.0, 2), &[1; 6])
			.collect();
		let changed = [1, 1, 2, 1, 1, 1];
		let second: Vec<_> = cache
			.items(2, &Mat4::IDENTITY, [src.x, src.y], src, fallback, (1.0, 1.0, 2), &changed)
			.collect();
		assert_eq!(cache.projected, 6, "changing hashes does not project any tile again");
		assert_eq!(second[2], (first[2].0, first[2].1, 2));
		let moved = Mat4::from_translation(Vec3::new(8.0, 0.0, 0.0));
		let placed: Vec<_> = cache
			.items(3, &moved, [src.x, src.y], src, fallback, (1.0, 1.0, 2), &changed)
			.collect();
		assert_eq!(cache.projected, 12);
		assert_eq!(placed[2], (first[2].0, first[2].1.translate(8.0, 0.0), 2));
	}

	#[test]
	fn held_layers_keep_their_density_under_magnification() {
		let area = Rect::new(0.0, 0.0, 256.0, 256.0);
		let mut layer = Layer::new(area);
		layer.transform = Mat4::from_scale(glam::Vec3::new(1.5, 1.5, 1.0));
		layer.raster_scale = Some(2.0);
		assert_eq!(
			layer_scale(&layer, &layer.transform, 2.0, 2.0, &area, 16384.0),
			3.0,
			"magnification raises it"
		);
		layer.raster_hold = true;
		assert_eq!(
			layer_scale(&layer, &layer.transform, 2.0, 2.0, &area, 16384.0),
			2.0,
			"a held layer upsamples"
		);
		layer.raster_scale = Some(1e6);
		assert!(
			layer_scale(&layer, &layer.transform, 2.0, 2.0, &area, 16384.0) <= 64.0,
			"still within the texture"
		);
	}

	#[test]
	fn deferred_svg_tiles_reuse_uploads_and_retire_with_source() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		// Exercise tiling without requiring a huge viewport or allocation.
		crate::renderer::shared_mut(&mut renderer.sh).max_dim = 16;
		let tree = usvg::Tree::from_str(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
			<defs><filter id="blur"><feGaussianBlur stdDeviation="1"/></filter></defs>
			<rect x="4" y="4" width="24" height="24" fill="red" filter="url(#blur)"/>
			</svg>"#,
			&usvg::Options::default(),
		)
		.unwrap();
		let svg = crate::Svg::new(Arc::new(tree));
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 32.0, 32.0), None);
		let mut glyphs = NoGlyphs;
		renderer.plan_frame(&gpu, &scene, &mut glyphs, 32, 32, 1.0, Rgba::TRANSPARENT, None);
		let uploaded = renderer.sh.images.len();
		assert!(uploaded > 1, "visible effect output is tiled, not downscaled");
		assert!(
			renderer
				.sh
				.images
				.values()
				.all(|image| image.size[0] <= 16 && image.size[1] <= 16)
		);
		let handles: Vec<_> = renderer.sh.images.keys().copied().collect();
		renderer.plan_frame(&gpu, &scene, &mut glyphs, 32, 32, 1.0, Rgba::TRANSPARENT, None);
		assert_eq!(renderer.sh.images.len(), uploaded);
		assert!(
			handles.iter().all(|id| renderer.sh.images.contains_key(id)),
			"identical views reuse uploads"
		);
		renderer.plan_frame(&gpu, &scene, &mut glyphs, 64, 64, 2.0, Rgba::TRANSPARENT, None);
		assert!(
			renderer
				.sh
				.svg_rasters
				.values()
				.flat_map(|cache| &cache.entries)
				.any(|entry| entry.scale == 2.0)
		);
		scene.clear();
		drop(svg);
		renderer.plan_frame(&gpu, &scene, &mut glyphs, 32, 32, 1.0, Rgba::TRANSPARENT, None);
		assert!(renderer.sh.svg_rasters.is_empty());
		assert!(renderer.sh.images.is_empty(), "dead retained sources release GPU images");
	}

	fn draws(tex: Tex) -> Vec<Draw> {
		vec![Draw { pipe: Pipe::Prim, tex, range: 0..1, bounds: Rect::new(0.0, 0.0, 4.0, 4.0) }]
	}

	/// `(clear, draw count)` of each pass `ops` holds into `target`.
	fn passes(ops: &[Op], target: Tex) -> Vec<(bool, usize)> {
		ops.iter()
			.filter_map(|op| match op {
				Op::Pass { target: t, clear, draws, .. } if *t == target => {
					Some((clear.is_some(), draws.len()))
				},
				_ => None,
			})
			.collect()
	}

	#[test]
	fn surfaces_emit_no_pass_that_neither_clears_nor_draws() {
		let target = Tex::Pool(0);
		let mut ops = Vec::new();
		let segs = vec![
			Seg::Draws(draws(Tex::Pool(2))),
			Seg::Draws(Vec::new()),
			Seg::Ops(vec![Op::Copy { src: Tex::Pool(1), dst: Tex::Pool(2), extent: [4, 4] }]),
			Seg::Draws(Vec::new()),
			Seg::Draws(draws(Tex::Dummy)),
		];
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], segs);
		assert_eq!(passes(&ops, target), [(true, 1), (false, 1)]);
		assert_eq!(ops.len(), 3, "the copy between them stays");
	}

	/// Work between a surface's draws that neither touches its target nor
	/// overwrites what its open pass drew runs before that pass, which the
	/// draws after it join.
	#[test]
	fn work_between_draws_runs_before_the_open_pass() {
		let target = Tex::Pool(0);
		let copy = |dst| Op::Copy { src: Tex::Pool(1), dst, extent: [4, 4] };
		let mut ops = Vec::new();
		let segs = vec![
			Seg::Draws(draws(Tex::Pool(2))),
			Seg::Ops(vec![copy(Tex::Pool(3))]),
			Seg::Draws(draws(Tex::Pool(3))),
			Seg::Ops(vec![copy(Tex::Pool(2))]),
			Seg::Draws(draws(Tex::Dummy)),
		];
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], segs);
		assert!(matches!(&ops[0], Op::Copy { dst: Tex::Pool(3), .. }));
		assert_eq!(passes(&ops, target), [(true, 2), (false, 1)]);
		assert!(
			matches!(&ops[2], Op::Copy { dst: Tex::Pool(2), .. }),
			"the copy overwriting what the pass drew stays after it"
		);
	}

	#[test]
	fn surfaces_keep_every_needed_clear() {
		let target = Tex::Pool(0);
		let filter = |src| Op::Filter {
			target: Tex::Pool(3),
			extent: [4, 4],
			params: 0,
			src,
			aux: Tex::Dummy,
			kind: None,
		};
		// Backdrop work reading the target first: the clear runs before it.
		let mut ops = Vec::new();
		let segs = vec![Seg::Ops(vec![filter(target)]), Seg::Draws(draws(Tex::Dummy))];
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], segs);
		assert!(matches!(&ops[0], Op::Pass { clear: Some(_), draws, .. } if draws.is_empty()));
		assert_eq!(passes(&ops, target), [(true, 0), (false, 1)]);
		// Work not touching the target: the clear rides on the first draw.
		let mut ops = Vec::new();
		let segs = vec![Seg::Ops(vec![filter(Tex::Pool(1))]), Seg::Draws(draws(Tex::Dummy))];
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], segs);
		assert!(matches!(&ops[0], Op::Filter { .. }));
		assert_eq!(passes(&ops, target), [(true, 1)]);
		// Nothing drawn: the (recycled, stale) target is still cleared.
		let mut ops = Vec::new();
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], vec![Seg::Draws(Vec::new())]);
		assert_eq!(passes(&ops, target), [(true, 0)]);
		let mut ops = Vec::new();
		emit_segs(&mut ops, target, [4, 4], 0, [0.0; 4], vec![Seg::Ops(vec![filter(Tex::Pool(1))])]);
		assert_eq!(passes(&ops, target), [(true, 0)]);
		assert!(matches!(&ops[1], Op::Pass { .. }), "after the work that does not read it");
	}

	#[test]
	fn rounded_intersection_keeps_the_owning_corner_radii() {
		let border = (Rect::new(0.0, 0.0, 400.0, 58.0), Radii::all(29.0));
		// `clip-path: inset(0 91px round 29px)` inside a 29px-rounded pill.
		let clip = (Rect::new(91.0, 0.0, 218.0, 58.0), Radii::all(29.0));
		assert_eq!(intersect_rounded(border, clip), clip);
		// Nested square clip: corners formed by crossing edges are square.
		let square = (Rect::new(100.0, -10.0, 50.0, 100.0), Radii::ZERO);
		let (rect, radii) = intersect_rounded(border, square);
		assert_eq!(rect, Rect::new(100.0, 0.0, 50.0, 58.0));
		assert_eq!(radii, Radii::ZERO);
		// Coincident corners take the larger radius.
		let (_, radii) = intersect_rounded(border, (border.0, Radii::all(10.0)));
		assert_eq!(radii, Radii::all(29.0));
	}

	#[test]
	fn crowded_stroke_tiles_split_and_keep_every_nearby_segment() {
		let cap = MAX_TILE_SEGMENTS as usize;
		// A zigzag of 500 steep segments, 0.2 px apart: about 58 of them
		// reach a 6 px tile, the smallest a 48 px tile halves to.
		let pts: Vec<[f32; 2]> = (0..501)
			.map(|i| [10.0 + i as f32 * 0.2, if i % 2 == 0 { 10.0 } else { 90.0 }])
			.collect();
		let (area, pad) = (Rect::new(0.0, 0.0, 120.0, 100.0), 1.5);
		let tiles = stroke_tiles(&pts, area, pad, STROKE_MIN_TILE);
		assert!(tiles.iter().all(|(_, list)| list.len() <= cap));
		assert!(tiles.iter().any(|(t, _)| t.w == 6.0), "split down to the minimum");
		for y in 0..200 {
			for x in 0..240 {
				let p = [x as f32 * 0.5 + 0.25, y as f32 * 0.5 + 0.25];
				let near: Vec<u32> = (0..pts.len() as u32 - 1)
					.filter(|&s| seg_dist(p, pts[s as usize], pts[s as usize + 1]) <= pad)
					.collect();
				let tile = tiles.iter().find(|(t, _)| {
					(t.x..t.right()).contains(&p[0]) && (t.y..t.bottom()).contains(&p[1])
				});
				match tile {
					Some((_, list)) => {
						assert!(near.iter().all(|s| list.contains(s)), "segments near {p:?}");
					},
					None => assert!(near.is_empty(), "no tile at {p:?}"),
				}
			}
		}
	}

	#[test]
	fn stroke_tiles_past_the_minimum_keep_the_nearest_segments() {
		let cap = MAX_TILE_SEGMENTS as usize;
		// 500 segments scribbled inside a 2 px square around (50, 50).
		let pts: Vec<[f32; 2]> = (0..501)
			.map(|i| {
				let t = i as f32 * 2.399;
				[50.0 + t.cos(), 50.0 + (t * 1.7).sin()]
			})
			.collect();
		let tiles = stroke_tiles(&pts, Rect::new(0.0, 0.0, 100.0, 100.0), 1.5, STROKE_MIN_TILE);
		assert!(
			tiles
				.iter()
				.all(|(t, list)| list.len() <= cap && t.w >= STROKE_MIN_TILE)
		);
		let (tile, list) = tiles
			.iter()
			.find(|(t, _)| (t.x..t.right()).contains(&50.5) && (t.y..t.bottom()).contains(&50.5))
			.unwrap();
		assert_eq!(list.len(), cap);
		let center = [tile.x + tile.w * 0.5, tile.y + tile.h * 0.5];
		let dist = |s: u32| seg_dist(center, pts[s as usize], pts[s as usize + 1]);
		let farthest_kept = list.iter().map(|&s| dist(s)).fold(0.0, f32::max);
		assert!(
			(0..500)
				.filter(|s| !list.contains(s))
				.all(|s| dist(s) >= farthest_kept),
			"the dropped segments are the farthest"
		);
	}

	/// How many passes `scene` plans into targets other than the frame's,
	/// and the instances it draws.
	fn planned(scene: &Scene) -> (usize, Vec<Prim>) {
		planned_at_scale(scene, 1.0)
	}

	fn planned_at_scale(scene: &Scene, scale: f32) -> (usize, Vec<Prim>) {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let mut glyphs = NoGlyphs;
		renderer.plan_frame(&gpu, scene, &mut glyphs, 64, 64, scale, Rgba::TRANSPARENT, None);
		let rasters = renderer
			.root
			.ops
			.iter()
			.filter(|op| matches!(op, Op::Pass { target, .. } if *target != Tex::Frame))
			.count();
		(rasters, renderer.root.prims.clone())
	}

	#[test]
	fn identity_filter_layers_fold_at_their_raster_density() {
		let rasters = |filters: Vec<Filter>, scale| {
			let mut scene = Scene::new();
			let rect = Rect::new(2.0, 2.0, 10.0, 10.0);
			scene.push_layer(Layer { filters, ..Layer::new(rect) });
			scene.fill(rect, Radii::ZERO, &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 1.0)));
			scene.pop_layer();
			planned_at_scale(&scene, scale).0
		};
		assert_eq!(
			rasters(
				vec![
					Filter::Opacity(1.0),
					Filter::Saturate(1.0),
					Filter::Brightness(1.0),
					Filter::Blur(0.0),
					Filter::Blur(0.1),
				],
				1.0
			),
			0
		);
		assert!(rasters(vec![Filter::Blur(0.1)], 2.0) > 0);
		assert!(rasters(vec![Filter::Brightness(1.0), Filter::Opacity(0.99)], 1.0) > 0);
	}

	#[test]
	fn a_fading_layer_over_draws_that_cannot_overlap_needs_no_raster() {
		let white = Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 1.0));
		let group = |rects: &[Rect]| {
			let mut scene = Scene::new();
			let mut layer = Layer::new(Rect::new(0.0, 0.0, 40.0, 40.0));
			layer.opacity = 0.5;
			layer.transform = Mat4::from_translation(Vec3::new(8.0, 4.0, 0.0));
			scene.push_layer(layer);
			for rect in rects {
				scene.fill(*rect, Radii::ZERO, &white);
			}
			scene.pop_layer();
			scene
		};
		let (a, b) = (Rect::new(2.0, 2.0, 10.0, 10.0), Rect::new(20.0, 2.0, 10.0, 10.0));
		// Fills apart: drawn in place, moved and faded.
		let (rasters, prims) = planned(&group(&[a, b]));
		assert_eq!(rasters, 0);
		assert_eq!(prims.len(), 2);
		assert_eq!(prims[0].rect, [10.0, 6.0, 10.0, 10.0]);
		assert_eq!(prims[1].color, PremulRgba([0.5; 4]));
		// Fills that overlap fade as one: the group keeps its raster.
		let (rasters, prims) = planned(&group(&[a, a.translate(4.0, 4.0)]));
		assert_eq!(rasters, 1);
		assert_eq!(prims[0].color, PremulRgba([1.0; 4]));
	}

	/// A rounded-rect clip level over `rect` with data index `data`, half a
	/// px of antialiasing reach.
	fn level(rect: Rect, radius: f32, data: u32) -> ClipEntry {
		let radii = Radii::all(radius);
		let (r0, r1) = radii4(&radii);
		ClipEntry::rounded((rect, radii), [r0, r1], data, 0, 0.5, true)
	}

	#[test]
	fn a_run_asks_its_clips_once_unless_it_crosses_the_edge_it_keeps() {
		// The middle level's corners reach 20.5 px in; the top one is square.
		let clips = [
			level(Rect::new(0.0, 0.0, 200.0, 100.0), 0.0, 4),
			level(Rect::new(10.0, 10.0, 100.0, 50.0), 20.0, 8),
			level(Rect::new(12.0, 12.0, 96.0, 46.0), 0.0, 12),
		];
		let inside = [[40.0, 32.0, 8.0, 6.0], [70.0, 31.0, 8.0, 6.0]];
		// Within the middle level's corner reach; past the top level's edge.
		let (corner, outside) = ([20.0, 20.0, 8.0, 12.0], [104.0, 30.0, 8.0, 12.0]);
		let alone = |quad: &[f32; 4]| clip_index(&clips, kept_clips(&clips, &Span::of(quad)).0);
		assert_eq!(inside.map(|quad| alone(&quad)), [NONE, NONE]);
		assert_eq!([alone(&corner), alone(&outside)], [8, 12]);
		// A run inside every interior: no clip, for all of its quads at once.
		let run = Span::of(&inside[0]).with(&inside[1]);
		assert_eq!(kept_clips(&clips, &run), (0, true));
		// A run crossing an edge: each quad is asked, from the level crossed.
		for (crossing, from) in [(corner, 2), (outside, 3)] {
			let run = run.with(&crossing);
			assert_eq!(kept_clips(&clips, &run), (from, false));
			for quad in [inside[0], inside[1], crossing] {
				let kept = kept_clips(&clips[..from], &Span::of(&quad)).0;
				assert_eq!(clip_index(&clips[..from], kept), alone(&quad), "{quad:?}");
			}
		}
		// Under a path clip every quad keeps it.
		let [outer, middle, top] = clips;
		let curved = [outer, middle, top, ClipEntry::curved(Rect::new(0.0, 0.0, 50.0, 50.0), 16, 0)];
		assert_eq!(kept_clips(&curved, &run), (4, true));
		assert!(!clips_pathless(&curved, 4) && clips_pathless(&curved, 3));
	}

	#[test]
	fn a_known_fragment_scene_is_walked_once_per_parameters_and_slot_values() {
		let fragment = |scene: Scene| {
			Arc::new(Fragment { id: FragmentId::next(), version: 1, size: [100.0, 100.0], scene })
		};
		let whole = Rect::new(0.0, 0.0, 100.0, 100.0);
		let leaf = fragment(Scene::new());
		let slot = SlotId::next();
		let mut scene = Scene::new();
		scene.fragment(whole, &leaf);
		scene.push_layer(Layer { slot: Some(slot), ..Layer::new(whole) });
		scene.fragment(Rect::new(10.0, 10.0, 50.0, 50.0), &leaf);
		scene.pop_layer();
		let inner = fragment(scene);
		let mut outer = Scene::new();
		outer.fragment(whole, &inner);
		let refs = |scene: &Scene, bounds: Rect, base: f32, slots: &Slots| {
			let mut out = Vec::new();
			fragment_refs(scene, bounds, base, 2.0, 8192.0, slots, &mut |f, scale, visible| {
				out.push((f.id, scale, visible));
			});
			out
		};
		let mut slots = Slots::default();
		// Walking the scene that draws it makes `inner` known.
		assert_eq!(refs(&outer, whole, 2.0, &slots), [(inner.id, 2.0, whole)]);
		let walks = WALKS.get();
		let first = refs(&inner.scene, whole, 2.0, &slots);
		assert_eq!(first.len(), 2);
		assert_eq!(first[0], (leaf.id, 2.0, whole));
		assert_eq!(WALKS.get(), walks + 1);
		assert_eq!(refs(&inner.scene, whole, 2.0, &slots), first);
		assert_eq!(WALKS.get(), walks + 1, "reported again without a walk");
		// Other bounds, another scale and a new slot value each walk again.
		let left = Rect::new(0.0, 0.0, 30.0, 100.0);
		let narrowed = refs(&inner.scene, left, 2.0, &slots);
		assert_eq!(narrowed[0], (leaf.id, 2.0, left));
		assert_eq!(narrowed[1], first[1], "the layer's surface holds the reference whole");
		let denser = refs(&inner.scene, left, 4.0, &slots);
		assert_eq!(denser[0], (leaf.id, 4.0, left));
		slots.set(slot, crate::SlotValue { opacity: Some(0.0), transform: None });
		assert_eq!(refs(&inner.scene, left, 4.0, &slots), [(leaf.id, 4.0, left)], "layer gone");
		assert_eq!(WALKS.get(), walks + 4);
		// The scene nothing drew is walked every time.
		assert_eq!(refs(&outer, whole, 2.0, &slots).len(), 1);
		assert_eq!(WALKS.get(), walks + 5);
	}

	#[test]
	fn emit_segs_hoists_independent_ops_before_open_pass() {
		let extent = [64, 64];
		let clear = [0.0; 4];
		let draw = |tex, range| Draw {
			pipe: Pipe::Solid,
			tex,
			range,
			bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
		};
		let copy = |src, dst| Op::Copy { src, dst, extent };
		let mut out = vec![copy(Tex::Pool(9), Tex::Pool(10))];
		emit_segs(&mut out, Tex::Frame, extent, 0, clear, vec![
			Seg::Draws(Vec::new()),
			Seg::Draws(vec![draw(Tex::Pool(0), 0..1)]),
			Seg::Ops(vec![copy(Tex::Pool(1), Tex::Pool(2))]),
			Seg::Ops(vec![copy(Tex::Pool(3), Tex::Pool(4))]),
			Seg::Draws(vec![draw(Tex::Dummy, 1..2)]),
		]);
		assert_eq!(out.len(), 4);
		assert!(matches!(out[0], Op::Copy { src: Tex::Pool(9), dst: Tex::Pool(10), .. }));
		assert!(matches!(out[1], Op::Copy { src: Tex::Pool(1), dst: Tex::Pool(2), .. }));
		assert!(matches!(out[2], Op::Copy { src: Tex::Pool(3), dst: Tex::Pool(4), .. }));
		match &out[3] {
			Op::Pass { target, clear: pass_clear, draws, .. } => {
				assert_eq!(*target, Tex::Frame);
				assert_eq!(*pass_clear, Some(clear));
				assert_eq!(draws.len(), 2);
				assert_eq!(draws[0].range, 0..1);
				assert_eq!(draws[1].range, 1..2);
			},
			other => panic!("expected hoisted pass last, got {other:?}"),
		}
	}

	#[test]
	fn emit_segs_flushes_open_pass_on_touch_and_overwrite() {
		let extent = [64, 64];
		let clear = [1.0, 0.0, 0.0, 1.0];
		let draw = |tex, range| Draw {
			pipe: Pipe::Solid,
			tex,
			range,
			bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
		};
		// Op touching `target` flushes the open pass and leaves the next pass
		// uncleared.
		let mut out = Vec::new();
		emit_segs(&mut out, Tex::Frame, extent, 0, clear, vec![
			Seg::Draws(vec![draw(Tex::Dummy, 0..1)]),
			Seg::Ops(vec![Op::Copy { src: Tex::Frame, dst: Tex::Pool(1), extent }]),
			Seg::Draws(vec![draw(Tex::Dummy, 1..2)]),
		]);
		assert_eq!(out.len(), 3);
		assert!(matches!(&out[0], Op::Pass { clear: Some(_), draws, .. } if draws.len() == 1));
		assert!(matches!(out[1], Op::Copy { src: Tex::Frame, dst: Tex::Pool(1), .. }));
		assert!(matches!(&out[2], Op::Pass { clear: None, draws, .. } if draws.len() == 1));

		// Op overwriting a texture read by the open pass also flushes it before
		// the op.
		let mut out = Vec::new();
		emit_segs(&mut out, Tex::Frame, extent, 0, clear, vec![
			Seg::Draws(vec![draw(Tex::Pool(0), 0..1)]),
			Seg::Ops(vec![Op::Copy { src: Tex::Pool(2), dst: Tex::Pool(0), extent }]),
			Seg::Draws(vec![draw(Tex::Pool(0), 1..2)]),
		]);
		assert_eq!(out.len(), 3);
		assert!(matches!(&out[0], Op::Pass { clear: Some(_), draws, .. } if draws.len() == 1));
		assert!(matches!(out[1], Op::Copy { src: Tex::Pool(2), dst: Tex::Pool(0), .. }));
		assert!(matches!(&out[2], Op::Pass { clear: None, draws, .. } if draws.len() == 1));
	}

	#[test]
	fn emit_segs_places_clear_pass_before_target_touch_or_at_end() {
		let extent = [32, 32];
		let clear = [0.5; 4];
		// Op touching `target` before any draws triggers an empty clear pass
		// first.
		let mut out = Vec::new();
		emit_segs(&mut out, Tex::Frame, extent, 0, clear, vec![Seg::Ops(vec![Op::Copy {
			src: Tex::Frame,
			dst: Tex::Pool(0),
			extent,
		}])]);
		assert_eq!(out.len(), 2);
		assert!(matches!(&out[0], Op::Pass { clear: Some(_), draws, .. } if draws.is_empty()));
		assert!(matches!(out[1], Op::Copy { src: Tex::Frame, dst: Tex::Pool(0), .. }));

		// No draws and only independent ops: clear pass goes at the end.
		let mut out = Vec::new();
		emit_segs(&mut out, Tex::Frame, extent, 0, clear, vec![Seg::Ops(vec![Op::Copy {
			src: Tex::Pool(1),
			dst: Tex::Pool(2),
			extent,
		}])]);
		assert_eq!(out.len(), 2);
		assert!(matches!(out[0], Op::Copy { src: Tex::Pool(1), dst: Tex::Pool(2), .. }));
		assert!(matches!(&out[1], Op::Pass { clear: Some(_), draws, .. } if draws.is_empty()));
	}

	#[test]
	fn replay_record_slots_preaggregates_pinned_slots() {
		let mut slots = Slots::default();
		let all_sited = SlotId::next();
		let partial = SlotId::next();
		let unsited = SlotId::next();
		slots.set(all_sited, crate::SlotValue { opacity: Some(0.5), transform: None });
		slots.set(partial, crate::SlotValue { opacity: Some(0.25), transform: None });
		slots.set(unsited, crate::SlotValue { opacity: Some(0.75), transform: None });

		let make_site = |slot| SlotSite {
			slot,
			cmd: 0,
			comp: 0,
			transform: Mat4::IDENTITY,
			opacity: 0.5,
			placed: 0,
			clip: 0,
			key: None,
			items: 0..0,
			hashes: 0..0,
		};

		let mut replay = Replay::default();
		replay.reset();
		replay.sites.push(make_site(all_sited));
		replay.sites.push(make_site(all_sited));
		replay.sites.push(make_site(partial));
		replay.record_slots(
			[all_sited, all_sited, partial, partial, unsited, unsited, unsited].into_iter(),
			&slots,
		);
		assert_eq!(replay.slots.len(), 2);
		assert!(!replay.slots.iter().any(|&(s, _)| s == all_sited));
		assert!(replay.slots.contains(&(partial, slots.hash(partial))));
		assert!(replay.slots.contains(&(unsited, slots.hash(unsited))));

		replay.reset();
		replay.record_slots(std::iter::empty(), &slots);
		assert!(replay.slots.is_empty());
	}

	#[test]
	fn rects_union_computes_tight_bounding_box() {
		assert_eq!(rects_union(&[]), None);
		assert_eq!(rects_union(&[[10, 20, 30, 40]]), Some([10, 20, 30, 40]));
		assert_eq!(
			rects_union(&[[10, 50, 20, 10], [5, 10, 15, 20], [40, 25, 10, 50]]),
			Some([5, 10, 45, 65]),
		);
	}
}
