//! Inline materialization of fragment references. Every [`Fragment`] can
//! have a canvas of its own ([`crate::canvas::Fragments`]), which pays off
//! when it is reused: drawn unchanged frame after frame, referenced more
//! than once, or composited through effects that read its texels. A pane
//! that changes nearly every frame and is drawn once, 1:1, gains nothing
//! from it and pays a target, a command buffer, render passes and a
//! composite each frame. Such a reference is planned inline instead: its
//! recording's commands draw straight into the surface that references it,
//! in the canvas that plans that surface.
//!
//! [`Policy::decide`] picks the fragments a frame inlines. A fragment
//! inlines while
//! - it has exactly one reference this frame (the window's scene and every
//!   newest recording counted),
//! - that reference draws it 1:1 at the frame's device density (its rect is the
//!   recording's size, and the density planning wants for it is the device
//!   scale: no minification, no scaling layer),
//! - the reference is not the only content of a layer (a layer composites such
//!   a fragment's canvas directly, the scroll edge's masked fast path) nor
//!   inside a layer with filters, backdrop filters or a mask,
//! - and its recording changed (a new version) in a large share of the frames
//!   that drew it lately: at least [`ENTER`] of the last [`WINDOW`] to start,
//!   more than [`LEAVE`] to stay (hysteresis, so a fragment does not flip every
//!   frame). A new fragment starts with a canvas.
//!
//! An inlined fragment has no canvas this frame ([`Frame`]). The canvas
//! drawing the reference prepares it in its prepass
//! ([`Canvas::prepare_inline`]): the recording translated onto the
//! reference ([`Placed`], offset snapped to whole device px like a 1:1
//! canvas composite), its content hashes and its glyphs. Planning then draws
//! it in place of the composite (`Canvas::plan_inline` in `plan.rs`) under a
//! clip to the reference, recording a damage item per command, and the
//! reference hashes as those commands ([`SceneHashes::inlined`]), not its
//! version. A fragment leaving the inline set gets its canvas back, drawn in
//! full once like any new canvas.

use std::{hash::Hasher, sync::Arc};

use glam::{Affine2, Mat4, Vec2, Vec3};
use rustc_hash::{FxHashMap, FxHasher};

use crate::{
	Gpu,
	atlas::PageSet,
	canvas::{Canvas, MAX_DEPTH, place_glyphs},
	damage::{SceneHashes, image_hash, mix},
	renderer::{ImageEntry, Shared},
	scene::{
		Cmd, ColorAnchor, Fragment, FragmentId, GlyphSource, Layer, MeshVertex, Paint, Rect, Scene,
		Shape, ShapeSet, Tile,
	},
};

/// Frames of change history a decision looks back over.
const WINDOW: u32 = 16;
/// Changed frames among the last [`WINDOW`] at which a fragment with a
/// canvas starts planning inline.
const ENTER: u32 = 12;
/// Changed frames among the last [`WINDOW`] at or below which an inlined
/// fragment gets its canvas back.
const LEAVE: u32 = 4;
/// Frames after which the policy forgets a fragment no frame drew.
const FORGET: u64 = 600;

/// What the policy remembers of one fragment.
#[derive(Copy, Clone, Debug, Default)]
struct Track {
	/// Version seen last.
	version: u64,
	/// One bit per frame that drew it, newest lowest: set when that frame
	/// brought a new version.
	history: u32,
	/// Frames observed, at most [`WINDOW`].
	seen:    u32,
	/// Last frame observed.
	frame:   u64,
	/// Whether it plans inline (the last decision).
	inline:  bool,
}

impl Track {
	/// Records frame `frame` drawing `version` (once per frame).
	fn observe(&mut self, version: u64, frame: u64) {
		if self.seen > 0 && frame <= self.frame {
			return;
		}
		let changed = self.seen == 0 || version != self.version;
		self.history = (self.history << 1) | u32::from(changed);
		self.seen = (self.seen + 1).min(WINDOW);
		self.version = version;
		self.frame = frame;
	}

	/// Frames among the last [`WINDOW`] observed that brought a new version.
	const fn changed(&self) -> u32 {
		(self.history & ((1 << WINDOW) - 1)).count_ones()
	}
}

/// Whether a fragment plans inline this frame: `inline` is the last
/// decision, `eligible` whether this frame's reference allows it, `changed`
/// of the last `seen` frames (at most [`WINDOW`]) brought a new version.
const fn hysteresis(inline: bool, eligible: bool, changed: u32, seen: u32) -> bool {
	eligible
		&& if inline {
			changed > LEAVE
		} else {
			seen >= WINDOW && changed >= ENTER
		}
}

/// A fragment's references in one frame.
#[derive(Copy, Clone, Debug)]
struct Refs {
	/// How many there are.
	count: u32,
	/// The last one's rect.
	rect:  Rect,
	/// The last one is neither the only content of a layer nor inside a
	/// layer that needs the fragment's texels.
	plain: bool,
}

/// Which fragments frames plan inline, from their recent history.
#[derive(Debug, Default)]
pub struct Policy {
	/// Per fragment drawn lately.
	tracks: FxHashMap<FragmentId, Track>,
	/// Per fragment canvas: the key ([`Frame::key`] fold, see
	/// [`flatten`]) of the inlined recordings its last scheduled plan drew,
	/// and the frame that scheduled it.
	drawn:  FxHashMap<FragmentId, (u64, u64)>,
}

impl Policy {
	/// The fragments frame `frame` plans inline among `latest` (the newest
	/// recording of every fragment `scene`, the window's or a side render's,
	/// draws), given the density `wanted` for each (as
	/// [`crate::plan::fragment_refs`] reports; absent: no reference shows)
	/// and the frame's device scale `scale`. Records the frame in every
	/// fragment's history.
	pub(crate) fn decide(
		&mut self,
		scene: &Scene,
		latest: &FxHashMap<FragmentId, Arc<Fragment>>,
		wanted: &FxHashMap<FragmentId, f32>,
		scale: f32,
		frame: u64,
	) -> Frame {
		let mut refs: FxHashMap<FragmentId, Refs> = FxHashMap::default();
		let mut note = |fragment: &Arc<Fragment>, rect: Rect, plain: bool| {
			let r = refs
				.entry(fragment.id)
				.or_insert(Refs { count: 0, rect, plain });
			r.count += 1;
			r.rect = rect;
			r.plain = plain;
		};
		references(scene, &mut note);
		for recording in latest.values() {
			references(&recording.scene, &mut note);
		}
		let mut out = Frame { fragments: FxHashMap::default(), scale };
		for (&id, fragment) in latest {
			let track = self.tracks.entry(id).or_default();
			track.observe(fragment.version, frame);
			let eligible = refs
				.get(&id)
				.is_some_and(|r| r.count == 1 && r.plain && one_to_one(&r.rect, fragment.size))
				&& wanted
					.get(&id)
					.is_some_and(|&w| (w - scale).abs() <= scale * 1e-4);
			track.inline = hysteresis(track.inline, eligible, track.changed(), track.seen);
			if track.inline {
				out.fragments
					.insert(id, Inlined { fragment: Arc::clone(fragment), deps: 0 });
			}
		}
		self
			.tracks
			.retain(|_, t| frame.saturating_sub(t.frame) < FORGET);
		self
			.drawn
			.retain(|_, (_, at)| frame.saturating_sub(*at) < FORGET);
		out
	}

	/// Whether fragment `id`'s canvas, scheduled in frame `frame`, must plan
	/// because the inlined recordings it draws changed: `key` (from
	/// [`flatten`]) differs from the one its last scheduling recorded. Records
	/// `key`.
	pub(crate) fn stale(&mut self, id: FragmentId, key: u64, frame: u64) -> bool {
		let old = self.drawn.insert(id, (key, frame));
		old.map_or(0, |(k, _)| k) != key
	}
}

/// An inlined fragment of a [`Frame`].
#[derive(Debug)]
pub struct Inlined {
	/// Its newest recording, the one drawn.
	pub(crate) fragment: Arc<Fragment>,
	/// Hash of the contents of the images it draws ([`image_deps`]), set by
	/// [`Frame::key`].
	pub(crate) deps:     u64,
}

/// The fragments a frame plans inline ([`Policy::decide`]).
#[derive(Debug, Default)]
pub struct Frame {
	/// By id.
	pub(crate) fragments: FxHashMap<FragmentId, Inlined>,
	/// The frame's device scale: inlined recordings move by whole device px
	/// of it.
	pub(crate) scale:     f32,
}

impl Frame {
	/// For an inlined fragment `id`, what its drawing depends on: id,
	/// version, the contents of the images it draws (recorded for its
	/// prepass) and `kids`, the key of the inlined recordings it draws
	/// itself ([`flatten`]). `None` when `id` is not inlined.
	pub(crate) fn key(
		&mut self,
		id: FragmentId,
		images: &FxHashMap<u64, ImageEntry>,
		kids: u64,
	) -> Option<u64> {
		let inlined = self.fragments.get_mut(&id)?;
		inlined.deps = image_deps(&inlined.fragment.scene, images);
		Some(mix(mix(id.get(), inlined.fragment.version), mix(inlined.deps, kids)))
	}
}

/// Replaces the inlined fragments among fragment `id`'s `kids` (the
/// fragments it draws) by the fragments they draw (already flattened: kids
/// before parents), so `id` counts the canvases it composites through them.
/// Returns the order-independent fold of the inlined ones' `keys`
/// ([`Frame::key`]; 0: none).
pub fn flatten(
	kids: &mut FxHashMap<FragmentId, Vec<FragmentId>>,
	id: FragmentId,
	keys: &FxHashMap<FragmentId, u64>,
) -> u64 {
	if !kids
		.get(&id)
		.is_some_and(|mine| mine.iter().any(|k| keys.contains_key(k)))
	{
		return 0;
	}
	let mine = kids.remove(&id).unwrap_or_default();
	let mut key = 0_u64;
	let mut out = Vec::with_capacity(mine.len());
	for k in mine {
		if let Some(&kid) = keys.get(&k) {
			key = key.wrapping_add(kid);
			for g in kids.get(&k).into_iter().flatten() {
				if !out.contains(g) {
					out.push(*g);
				}
			}
		} else if !out.contains(&k) {
			out.push(k);
		}
	}
	kids.insert(id, out);
	key
}

/// Hash of the contents of every image `scene` draws ([`image_hash`]),
/// referenced recordings included.
pub fn image_deps(scene: &Scene, images: &FxHashMap<u64, ImageEntry>) -> u64 {
	scene
		.image_dependencies()
		.fold(0, |h, id| mix(h, image_hash(images, id)))
}

/// Calls `f` with every fragment reference of `scene`, its rect and whether
/// it is plain: neither the only content of a layer nor inside a layer with
/// filters, backdrop filters or a mask.
fn references(scene: &Scene, f: &mut dyn FnMut(&Arc<Fragment>, Rect, bool)) {
	// Per open layer: whether it needs its content's texels.
	let mut open: Vec<bool> = Vec::new();
	let mut effects = 0_usize;
	for (at, cmd) in scene.cmds.iter().enumerate() {
		match cmd {
			Cmd::PushLayer(layer) => {
				let e = has_effects(layer);
				open.push(e);
				effects += usize::from(e);
			},
			Cmd::PopLayer => {
				if let Some(e) = open.pop() {
					effects -= usize::from(e);
				}
			},
			Cmd::Fragment { rect, fragment } => {
				let alone = at
					.checked_sub(1)
					.is_some_and(|p| matches!(scene.cmds[p], Cmd::PushLayer(_)))
					&& matches!(scene.cmds.get(at + 1), Some(Cmd::PopLayer));
				f(fragment, *rect, effects == 0 && !alone);
			},
			_ => {},
		}
	}
}

/// Whether `layer` reads its content's texels (filters, backdrop filters,
/// a mask).
const fn has_effects(layer: &Layer) -> bool {
	!layer.filters.is_empty() || !layer.backdrop.is_empty() || layer.mask.is_some()
}

/// Whether `rect` draws a recording of `size` 1:1.
fn one_to_one(rect: &Rect, size: [f32; 2]) -> bool {
	(rect.w - size[0]).abs() <= 1e-3 && (rect.h - size[1]).abs() <= 1e-3
}

/// `v` (logical px) on the nearest whole device px at `scale`.
fn snap(v: f32, scale: f32) -> f32 {
	if scale.is_finite() && scale > 0.0 {
		(v * scale).round() / scale
	} else {
		v
	}
}

/// An inlined recording prepared for the canvas drawing its reference.
#[derive(Debug)]
pub struct Placed {
	/// The recording.
	pub(crate) fragment:  Arc<Fragment>,
	/// The reference's rect it was placed for.
	pub(crate) reference: Rect,
	/// What it draws within: the recording's `[0, 0, size]` at `offset`.
	pub(crate) clip:      Rect,
	/// Where the recording's origin lands (the reference's origin on whole
	/// device px).
	offset:               [f32; 2],
	/// [`Inlined::deps`] its hashes were computed under.
	deps:                 u64,
	/// The recording moved by `offset` ([`translate_into`]); `None` when
	/// the offset is zero and the recording draws as it is.
	pub(crate) moved:     Option<Scene>,
	/// Content hashes of the scene drawn.
	pub(crate) hashes:    SceneHashes,
	/// Hash of all its commands: the reference's content
	/// ([`SceneHashes::inlined`]).
	content:              u64,
}

/// A canvas's inline state: the recordings its prepass placed and the
/// planning stack.
#[derive(Debug, Default)]
pub struct Inlines {
	/// The recordings this frame's prepass placed, by fragment.
	pub(crate) copies: FxHashMap<FragmentId, Placed>,
	/// Glyph commands of `copies` placed in full: the atlas epoch then and
	/// their pages (see [`place_glyphs`]).
	glyph_cmds:        FxHashMap<u64, (u64, PageSet)>,
	/// Inlined fragments being planned, outermost first (cycles and
	/// [`MAX_DEPTH`] cut there).
	pub(crate) stack:  Vec<FragmentId>,
}

/// One canvas's inline prepass ([`Canvas::prepare_inline`]).
struct Build<'a> {
	sh:          &'a mut Shared,
	gpu:         &'a Gpu,
	glyphs:      &'a mut dyn GlyphSource,
	frame:       &'a Frame,
	/// The last prepass's recordings, reused when unchanged.
	prev:        FxHashMap<FragmentId, Placed>,
	prev_glyphs: FxHashMap<u64, (u64, PageSet)>,
	glyph_cmds:  FxHashMap<u64, (u64, PageSet)>,
	copies:      FxHashMap<FragmentId, Placed>,
	/// Fragments being placed, outermost first.
	stack:       Vec<FragmentId>,
	/// A placed recording draws SVG rasters or models.
	uploads:     bool,
}

impl Build<'_> {
	/// Places every inlined recording `scene` references (the recordings
	/// they reference first); returns their content hashes by fragment.
	fn place_refs(&mut self, scene: &Scene) -> FxHashMap<FragmentId, u64> {
		let mut out = FxHashMap::default();
		if self.stack.len() >= MAX_DEPTH {
			return out;
		}
		let frame = self.frame;
		for cmd in &scene.cmds {
			let Cmd::Fragment { rect, fragment } = cmd else {
				continue;
			};
			let id = fragment.id;
			if self.stack.contains(&id) {
				continue;
			}
			if let Some(p) = self.copies.get(&id) {
				out.insert(id, p.content);
				continue;
			}
			let Some(inlined) = frame.fragments.get(&id) else {
				continue;
			};
			let placed = self.place(id, *rect, inlined);
			out.insert(id, placed.content);
			self.copies.insert(id, placed);
		}
		out
	}

	/// The recording of inlined fragment `id` placed for its reference at
	/// `rect`: translated, hashed (unless the last prepass's still holds)
	/// and its glyphs in the atlas.
	fn place(&mut self, id: FragmentId, rect: Rect, inlined: &Inlined) -> Placed {
		let fragment = &inlined.fragment;
		let scale = self.frame.scale;
		let offset = [snap(rect.x, scale), snap(rect.y, scale)];
		let clip = Rect::new(offset[0], offset[1], fragment.size[0], fragment.size[1]);
		let old = self.prev.remove(&id);
		let same = old
			.as_ref()
			.is_some_and(|p| Arc::ptr_eq(&p.fragment, fragment) && p.offset == offset);
		let mut placed = match old {
			Some(p) if same => p,
			old => {
				let (moved, hashes) =
					old.map_or_else(|| (None, SceneHashes::default()), |p| (p.moved, p.hashes));
				let moved = (offset != [0.0; 2]).then(|| {
					let mut moved = moved.unwrap_or_default();
					translate_into(&fragment.scene, offset, &mut moved);
					moved
				});
				Placed {
					fragment: Arc::clone(fragment),
					reference: rect,
					clip,
					offset,
					deps: 0,
					moved,
					hashes,
					content: 0,
				}
			},
		};
		placed.reference = rect;
		placed.clip = clip;
		self.stack.push(id);
		let scene = placed.moved.as_ref().unwrap_or(&placed.fragment.scene);
		let kids = self.place_refs(scene);
		self.stack.pop();
		if !same || placed.deps != inlined.deps || placed.hashes.inlined != kids {
			placed.hashes.inlined = kids;
			placed.hashes.compute(scene, &self.sh.images);
			placed.deps = inlined.deps;
			placed.content = content_hash(&placed.hashes, fragment.size);
		}
		let (uploads, _) = place_glyphs(
			&mut *self.sh,
			self.gpu,
			scene,
			&placed.hashes.cmd,
			&self.prev_glyphs,
			&mut self.glyph_cmds,
			&mut *self.glyphs,
		);
		self.uploads |= uploads;
		placed
	}
}

/// Hash of every command of a placed recording (`hashes`) and its `size`.
fn content_hash(hashes: &SceneHashes, size: [f32; 2]) -> u64 {
	let mut h = FxHasher::default();
	h.write_u32(size[0].to_bits());
	h.write_u32(size[1].to_bits());
	h.write_usize(hashes.cmd.len());
	for (cmd, layer) in hashes.cmd.iter().zip(&hashes.layer) {
		h.write_u64(*cmd);
		h.write_u64(*layer);
	}
	h.finish()
}

impl Canvas {
	/// The inline prepass of a canvas about to plan `scene`, before its
	/// [`Canvas::prepare`] (or `prepare_recording`): places every recording
	/// `frame` inlines that `scene` references, nested inlined recordings
	/// included ([`Placed`]: translated onto its reference, hashed, its
	/// glyphs in the atlas), and records their content hashes for the
	/// scene's ([`SceneHashes::inlined`]). Recordings placed last frame are
	/// reused while unchanged; the others are dropped. Returns whether a
	/// placed recording draws SVG rasters or models (the canvas then plans
	/// on the caller's thread).
	pub(crate) fn prepare_inline(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		scene: &Scene,
		frame: &Frame,
		glyphs: &mut dyn GlyphSource,
	) -> bool {
		if frame.fragments.is_empty() && self.inline.copies.is_empty() {
			self.hashes.inlined.clear();
			return false;
		}
		let _span =
			tracing::trace_span!("prepare_inline", fragments = frame.fragments.len()).entered();
		let mut build = Build {
			sh,
			gpu,
			glyphs,
			frame,
			prev: std::mem::take(&mut self.inline.copies),
			prev_glyphs: std::mem::take(&mut self.inline.glyph_cmds),
			glyph_cmds: FxHashMap::default(),
			copies: FxHashMap::default(),
			stack: Vec::new(),
			uploads: false,
		};
		self.hashes.inlined = build.place_refs(scene);
		self.inline.copies = build.copies;
		self.inline.glyph_cmds = build.glyph_cmds;
		build.uploads
	}
}

/// Fills `out` with `scene` moved by `d` (logical px): every top-level
/// command's geometry, and the paints whose geometry is in the current
/// space (glyphs, polyline strokes); a top-level layer moves by its
/// transform, so what it holds stays as it is.
fn translate_into(scene: &Scene, d: [f32; 2], out: &mut Scene) {
	out.clear();
	out.glyphs.extend_from_slice(&scene.glyphs);
	out.points.extend_from_slice(&scene.points);
	out.glyph_effects.extend_from_slice(&scene.glyph_effects);
	out.leases.extend(scene.leases.iter().cloned());
	out.cmds.reserve(scene.cmds.len());
	let [dx, dy] = d;
	let mut depth = 0_usize;
	for cmd in &scene.cmds {
		let top = depth == 0;
		match cmd {
			Cmd::PushLayer(_) => depth += 1,
			Cmd::PopLayer => depth = depth.saturating_sub(1),
			_ => {},
		}
		let mut cmd = cmd.clone();
		if top {
			match &mut cmd {
				Cmd::PushLayer(layer) => {
					layer.transform = Mat4::from_translation(Vec3::new(dx, dy, 0.0)) * layer.transform;
				},
				Cmd::PopLayer | Cmd::PopClip => {},
				Cmd::PushClip(rect, _)
				| Cmd::Fill { rect, .. }
				| Cmd::Border { rect, .. }
				| Cmd::Ring { rect, .. }
				| Cmd::Shadow { rect, .. }
				| Cmd::Image { rect, .. }
				| Cmd::Mask { rect, .. }
				| Cmd::Model { rect, .. }
				| Cmd::Fragment { rect, .. } => *rect = rect.translate(dx, dy),
				Cmd::FillPath { transform, .. }
				| Cmd::StrokePath { transform, .. }
				| Cmd::PushPathClip { transform, .. }
				| Cmd::SvgRaster { transform, .. } => transform.translation += Vec2::new(dx, dy),
				Cmd::FillShape { shape, .. } => *shape = translate_shape(shape, d),
				Cmd::Glyphs { range, paint } | Cmd::GlyphsEffects { range, paint, .. } => {
					for g in &mut out.glyphs[range.clone()] {
						g.x += dx;
						g.y += dy;
					}
					translate_paint(paint, d);
				},
				Cmd::Stroke { points, paint, .. } => {
					for p in &mut out.points[points.clone()] {
						p[0] += dx;
						p[1] += dy;
					}
					translate_paint(paint, d);
				},
			}
		}
		out.cmds.push(cmd);
	}
}

/// `shape` moved by `d`.
fn translate_shape(shape: &ShapeSet, [dx, dy]: [f32; 2]) -> ShapeSet {
	let shapes: Vec<Shape> = shape
		.shapes
		.iter()
		.map(|s| Shape { rect: s.rect.translate(dx, dy), ..*s })
		.collect();
	ShapeSet::new(shapes, shape.smoothness)
}

/// Moves a tiled paint's grid by `d`; false when untiled.
fn translate_tile(tile: &mut Option<Tile>, [dx, dy]: [f32; 2]) -> bool {
	let Some(t) = tile else {
		return false;
	};
	t.origin[0] += dx;
	t.origin[1] += dy;
	true
}

/// Moves a paint whose geometry is in the current space (a glyph run's or
/// a polyline stroke's) by `d`: its tile grid when tiled, else its
/// geometry.
fn translate_paint(paint: &mut Paint, d: [f32; 2]) {
	let [dx, dy] = d;
	match paint {
		Paint::Solid(_) => {},
		Paint::Linear(g) => {
			if !translate_tile(&mut g.tile, d) {
				g.start = [g.start[0] + dx, g.start[1] + dy];
				g.end = [g.end[0] + dx, g.end[1] + dy];
			}
		},
		Paint::Radial(g) => {
			if !translate_tile(&mut g.tile, d) {
				g.center = [g.center[0] + dx, g.center[1] + dy];
			}
		},
		Paint::SvgGradient(g) => {
			let mut moved = (**g).clone();
			moved.transform = Affine2::from_translation(Vec2::new(dx, dy)) * moved.transform;
			*g = Arc::new(moved);
		},
		Paint::ColorField(field) => {
			if !translate_tile(&mut field.tile, d) {
				field.anchors = field
					.anchors
					.iter()
					.map(|a| ColorAnchor { position: [a.position[0] + dx, a.position[1] + dy], ..*a })
					.collect();
			}
		},
		Paint::Mesh(mesh) => {
			if !translate_tile(&mut mesh.tile, d) {
				mesh.vertices = mesh
					.vertices
					.iter()
					.map(|v| MeshVertex { position: [v.position[0] + dx, v.position[1] + dy], ..*v })
					.collect();
			}
		},
		Paint::Perimeter(p) => {
			if !translate_tile(&mut p.tile, d) {
				p.rect = p.rect.translate(dx, dy);
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba;

	use super::*;
	use crate::{
		Filter, GlyphImage, GlyphInstance, GlyphKey, ImageId, LinearGradient, Radii, Renderer, Stop,
	};

	struct NoGlyphs;

	impl GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _: GlyphKey) -> Option<GlyphImage> {
			None
		}
	}

	/// A 40×30 recording of `id` at `version`: content that differs between
	/// odd and even versions.
	fn pane(id: FragmentId, version: u64) -> Arc<Fragment> {
		let mut scene = Scene::new();
		scene.fill(
			Rect::new(2.0, 3.0, 30.0, 20.0),
			Radii::all(6.0),
			&Paint::Solid(Rgba::new(0.2, 0.4, 0.9, 1.0)),
		);
		// Runs past the right edge: the clip to the reference cuts it.
		let x = if version.is_multiple_of(2) {
			20.0
		} else {
			14.0
		};
		scene.fill(
			Rect::new(x, 10.0, 40.0, 6.0),
			Radii::ZERO,
			&Paint::Solid(Rgba::new(0.9, 0.1, 0.1, 1.0)),
		);
		scene.fill(
			Rect::new(5.0, 5.0, 12.0, 12.0),
			Radii::ZERO,
			&Paint::Solid(Rgba::new(0.1, 0.8, 0.2, 0.5)),
		);
		Arc::new(Fragment { id, version, size: [40.0, 30.0], scene })
	}

	/// What [`Policy::decide`] inlines of `scene` (drawing `fragment` at
	/// density 1 unless `wanted` says otherwise) in frame `frame`.
	fn decide(
		policy: &mut Policy,
		scene: &Scene,
		fragment: &Arc<Fragment>,
		wanted: f32,
		frame: u64,
	) -> bool {
		let latest: FxHashMap<FragmentId, Arc<Fragment>> =
			std::iter::once((fragment.id, Arc::clone(fragment))).collect();
		let wanted = std::iter::once((fragment.id, wanted)).collect();
		policy
			.decide(scene, &latest, &wanted, 1.0, frame)
			.fragments
			.contains_key(&fragment.id)
	}

	#[test]
	fn hysteresis_enters_late_and_leaves_late() {
		assert!(!hysteresis(false, true, WINDOW, WINDOW - 1), "a short history keeps the canvas");
		assert!(!hysteresis(false, true, ENTER - 1, WINDOW));
		assert!(hysteresis(false, true, ENTER, WINDOW));
		assert!(
			hysteresis(true, true, LEAVE + 1, WINDOW),
			"inlined stays well below the entry share"
		);
		assert!(!hysteresis(true, true, LEAVE, WINDOW));
		assert!(
			!hysteresis(true, false, WINDOW, WINDOW),
			"an ineligible reference always materializes"
		);
	}

	#[test]
	fn a_lone_pane_changing_every_frame_inlines_and_settles_back() {
		let id = FragmentId::next();
		let mut policy = Policy::default();
		let place = |f: &Arc<Fragment>| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(10.0, 12.0, 40.0, 30.0), f);
			scene
		};
		let mut frame = 0;
		let mut version = 0;
		let mut step = |policy: &mut Policy, bump: bool| {
			frame += 1;
			version += u64::from(bump);
			let f = pane(id, version.max(1));
			decide(policy, &place(&f), &f, 1.0, frame)
		};
		for i in 1..WINDOW {
			assert!(!step(&mut policy, true), "frame {i}: not enough history yet");
		}
		assert!(step(&mut policy, true), "the 16th changed frame inlines it");
		// Stops changing: stays inline until the changed share falls to LEAVE.
		let mut kept = 0;
		while step(&mut policy, false) {
			kept += 1;
		}
		assert_eq!(kept, WINDOW - LEAVE - 1, "it leaves once at most LEAVE recent frames changed");
		assert!(!step(&mut policy, true), "one change does not bring it back");
	}

	#[test]
	fn shared_scaled_or_layered_references_keep_their_canvas() {
		let id = FragmentId::next();
		let rect = Rect::new(10.0, 12.0, 40.0, 30.0);
		let run = |scene: &dyn Fn(&Arc<Fragment>) -> Scene, wanted: f32| {
			let mut policy = Policy::default();
			(1..=2 * WINDOW as u64).fold(false, |_, frame| {
				let f = pane(id, frame);
				decide(&mut policy, &scene(&f), &f, wanted, frame)
			})
		};
		let once = |f: &Arc<Fragment>| {
			let mut s = Scene::new();
			s.fragment(rect, f);
			s
		};
		assert!(run(&once, 1.0), "the control inlines");
		assert!(!run(&once, 0.5), "drawn below the device density (minified)");
		let twice = |f: &Arc<Fragment>| {
			let mut s = once(f);
			s.fragment(rect.translate(50.0, 0.0), f);
			s
		};
		assert!(!run(&twice, 1.0), "two references");
		let stretched = |f: &Arc<Fragment>| {
			let mut s = Scene::new();
			s.fragment(Rect::new(10.0, 12.0, 80.0, 60.0), f);
			s
		};
		assert!(!run(&stretched, 1.0), "not drawn 1:1");
		// The scroll edge: a layer whose only content is the fragment, blurred
		// in a band, composites the canvas directly.
		let edge = |f: &Arc<Fragment>| {
			let mut s = Scene::new();
			let mut layer = Layer::new(rect);
			layer.filters.push(Filter::VariableBlur {
				mask:  ImageId(1),
				sigma: 4.0,
				area:  Some(Rect::new(10.0, 32.0, 40.0, 10.0)),
			});
			s.push_layer(layer);
			s.fragment(rect, f);
			s.pop_layer();
			s
		};
		assert!(!run(&edge, 1.0), "the edge fragment keeps its canvas");
		let alone = |f: &Arc<Fragment>| {
			let mut s = Scene::new();
			let mut layer = Layer::new(rect);
			layer.opacity = 0.5;
			s.push_layer(layer);
			s.fragment(rect, f);
			s.pop_layer();
			s
		};
		assert!(!run(&alone, 1.0), "a layer of only the fragment composites its canvas");
		let filtered = |f: &Arc<Fragment>| {
			let mut s = Scene::new();
			let mut layer = Layer::new(Rect::new(0.0, 0.0, 64.0, 64.0));
			layer.filters.push(Filter::Blur(2.0));
			s.push_layer(layer);
			s.fill(Rect::new(0.0, 0.0, 4.0, 4.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
			s.fragment(rect, f);
			s.pop_layer();
			s
		};
		assert!(!run(&filtered, 1.0), "under a filtered layer");
	}

	#[test]
	fn translation_moves_top_level_geometry_and_space_paints() {
		let mut scene = Scene::new();
		scene.push_clip(Rect::new(1.0, 2.0, 3.0, 4.0), Radii::ZERO);
		let gradient = Paint::Linear(LinearGradient {
			start:     [0.0, 0.0],
			end:       [10.0, 0.0],
			stops:     vec![Stop { offset: 0.0, color: Rgba::WHITE }, Stop {
				offset: 1.0,
				color:  Rgba::BLACK,
			}],
			repeating: false,
			tile:      None,
		});
		scene.glyphs(&[GlyphInstance { key: GlyphKey(7), x: 5.0, y: 6.0 }], &gradient);
		scene.pop_clip();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 8.0, 8.0));
		layer.transform = Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0));
		scene.push_layer(layer);
		scene.fill(Rect::new(1.0, 1.0, 2.0, 2.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
		scene.pop_layer();
		let mut out = Scene::new();
		translate_into(&scene, [10.0, 20.0], &mut out);
		let Cmd::PushClip(clip, _) = &out.cmds[0] else {
			panic!("{:?}", out.cmds[0])
		};
		assert_eq!(*clip, Rect::new(11.0, 22.0, 3.0, 4.0));
		let Cmd::Glyphs { range, paint: Paint::Linear(g) } = &out.cmds[1] else {
			panic!("{:?}", out.cmds[1])
		};
		assert_eq!((out.glyphs[range.clone()][0].x, out.glyphs[range.clone()][0].y), (15.0, 26.0));
		assert_eq!(
			(g.start, g.end),
			([10.0, 20.0], [20.0, 20.0]),
			"glyph paints are in the current space"
		);
		let Cmd::PushLayer(l) = &out.cmds[3] else {
			panic!("{:?}", out.cmds[3])
		};
		assert_eq!(l.transform, Mat4::from_translation(Vec3::new(13.0, 20.0, 0.0)));
		let Cmd::Fill { rect, .. } = &out.cmds[4] else {
			panic!("{:?}", out.cmds[4])
		};
		assert_eq!(*rect, Rect::new(1.0, 1.0, 2.0, 2.0), "a layer's content stays in its space");
		assert_eq!(scene.cmds.len(), out.cmds.len());
	}

	/// A pane changing every frame ends up planned in the window's canvas
	/// (no fragment canvas planned) and draws what its canvas drew.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn inlined_panes_draw_like_their_canvas() {
		let gpu = Gpu::new().unwrap();
		let id = FragmentId::next();
		let scene_of = |version: u64| {
			let mut scene = Scene::new();
			scene.fill(
				Rect::new(0.0, 0.0, 64.0, 64.0),
				Radii::ZERO,
				&Paint::Solid(Rgba::new(0.3, 0.3, 0.3, 1.0)),
			);
			scene.fragment(Rect::new(10.0, 12.0, 40.0, 30.0), &pane(id, version));
			scene
		};
		let mut renderer = Renderer::new(&gpu);
		let mut canvases = Vec::new();
		for version in 1..=2 * u64::from(WINDOW) {
			renderer.render_offscreen(
				&gpu,
				&scene_of(version),
				&mut NoGlyphs,
				64,
				64,
				1.0,
				Rgba::BLACK,
			);
			canvases.push(renderer.frame_timings().canvases);
		}
		assert_eq!(canvases[0], 1, "a new fragment draws through its canvas");
		assert_eq!(*canvases.last().unwrap(), 0, "a pane changing every frame plans inline");
		let last = scene_of(2 * u64::from(WINDOW) + 1);
		let a = renderer.render_to_image(&gpu, &last, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		let b =
			Renderer::new(&gpu).render_to_image(&gpu, &last, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
		}
	}
}
