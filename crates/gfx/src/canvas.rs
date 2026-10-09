//! Per-target render state. A [`Canvas`] owns a persistent frame target with
//! its damage tiles, the per-frame arrays planning fills (instances, data,
//! uniforms, ops), its target pool, layer cache and backdrop results, and
//! encodes what it planned. The window draws the root canvas, every side
//! render a scratch canvas of its size, and every [`Fragment`] a canvas of its
//! own ([`Fragments`]), planned only when the fragment changed. Scene traversal
//! (`Canvas::plan`) lives in `plan.rs`.
//!
//! Threading. A frame starts with a serial prepass on the caller's thread
//! ([`Shared::begin_frame`], then [`Canvas::prepare`] for every canvas that
//! plans: content hashes and every glyph placed in the atlas through the
//! `GlyphSource`). After it, planning reads the shared state only
//! ([`Access::Read`]), except in canvases drawing SVG rasters or models,
//! which upload while planning and so plan on the caller's thread with
//! [`Access::Write`]. Fragment canvases plan by dependency level, every
//! canvas after the canvases it draws ([`Schedule`]); each plans, uploads
//! and encodes into a command buffer of its own (its own frame buffer and
//! staging belt). A level with at least two read-only canvases and at least
//! [`PARALLEL_CMDS`] commands between them runs on a persistent pool of
//! planning threads (`stencil-gfx-plan-N`, created on the first such frame),
//! the caller planning one of them meanwhile; otherwise, and always on
//! wasm32, canvases plan in turn on the caller's thread. Workers own what
//! they touch: the canvas (moved in and back), the recording (`Arc`), the
//! shared state and the published fragment targets (`Arc`s they drop
//! before reporting, so the caller then has the shared state to itself
//! again). The root (or scratch) canvas plans last on the caller's thread
//! and the frame submits every command buffer at once, fragment canvases
//! first in children-first order. Canvases share nothing mutable while
//! planning, so the output does not depend on which thread planned what.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use stencil_color::Rgba;
use wgpu::util::StagingBelt;

use crate::{
	Gpu,
	atlas::PageSet,
	gpu_types::{Comp, FParams, Globals, Prim, fmode},
	renderer::{
		BackdropAtlas, BackdropEntry, CacheEntry, Draw, Op, Raster, SLOT, Shared, TARGET_FORMAT,
		Target, Tex, create_target, shared_mut,
	},
	scene::{Cmd, Fragment, FragmentId, GlyphSource, Rect, Scene},
	timing::Stamp,
};

/// Staging belt chunk size: a typical frame's uploads share one chunk.
const BELT_CHUNK: u64 = 1 << 20;
/// Most fragment levels below a scene that are planned (deeper references
/// draw nothing).
const MAX_DEPTH: usize = 16;
/// Fewest commands the read-only canvases of a dependency level must hold
/// between them to plan on the worker pool: below it, handing them over
/// costs about as much as planning them in turn.
pub const PARALLEL_CMDS: usize = 2048;
/// Most planning worker threads.
#[cfg(not(target_arch = "wasm32"))]
const MAX_WORKERS: usize = 4;

/// How planning reaches the shared state.
pub enum Access<'a> {
	/// Read-only: any thread.
	Read(&'a Shared),
	/// With write access, on the caller's thread: SVG rasters and model
	/// renders upload while planning.
	Write(&'a mut Shared, &'a Gpu),
}

impl std::ops::Deref for Access<'_> {
	type Target = Shared;

	fn deref(&self) -> &Shared {
		match self {
			Self::Read(sh) => sh,
			Self::Write(sh, _) => sh,
		}
	}
}

impl Access<'_> {
	/// The shared state to write and the GPU to upload with, when granted.
	pub(crate) const fn write(&mut self) -> Option<(&mut Shared, &Gpu)> {
		match self {
			Self::Read(_) => None,
			Self::Write(sh, gpu) => Some((&mut **sh, *gpu)),
		}
	}
}

/// What a parent canvas reads of a fragment canvas: how its last plan
/// rastered and the target to composite.
#[derive(Debug)]
pub struct Published {
	/// Logical size of the recording.
	pub(crate) size:       [f32; 2],
	/// Texels per local px of the target.
	pub(crate) scale:      f32,
	/// Size of the target, device px.
	pub(crate) px:         [u32; 2],
	/// Bumped by every plan that changed its pixels.
	pub(crate) generation: u64,
	/// Per damage tile of the target: hash of what it shows.
	pub(crate) tiles:      Vec<u64>,
	/// The target's sampling bind group.
	pub(crate) bind:       wgpu::BindGroup,
}

/// The fragment canvases a plan may composite, as published so far this
/// frame.
#[derive(Debug, Default)]
pub struct FragViews(FxHashMap<FragmentId, Arc<Published>>);

impl FragViews {
	/// What fragment `id`'s canvas published, if it has a target.
	pub(crate) fn get(&self, id: FragmentId) -> Option<&Published> {
		self.0.get(&id).map(|p| &**p)
	}
}

/// Regions of a [`FrameBuf`], in buffer order: the arrays every frame
/// rewrites, the largest (primitives) last.
#[derive(Copy, Clone, Debug)]
enum Region {
	/// Pass globals, one [`SLOT`] each (dynamic uniform offsets).
	Globals,
	/// Filter params, one [`SLOT`] each (dynamic uniform offsets).
	FParams,
	/// Layer and backdrop composites.
	Comps,
	/// Clip, paint and mask rows.
	Data,
	/// Primitive instances.
	Prims,
}

/// One GPU buffer holding a frame's per-frame arrays in fixed regions
/// ([`Region`]), so a frame uploads them with a single staged copy. Each
/// region's capacity is a power of two of at least [`SLOT`] bytes (keeping
/// every region offset aligned for uniform and storage bindings); a region
/// outgrowing it replaces the buffer.
///
/// On adapters whose drivers misread bindings at nonzero offsets into a
/// shared buffer ([`crate::renderer::splits_frame_data`]) every region is a
/// buffer of its own, bound at offset 0, uploaded with a copy each.
#[derive(Debug)]
struct FrameBuf {
	/// One buffer for every region, or one per region when split.
	raws:  Vec<wgpu::Buffer>,
	/// Byte capacity per region, indexed by [`Region`].
	caps:  [u64; 5],
	split: bool,
}

impl FrameBuf {
	fn new(device: &wgpu::Device, caps: [u64; 5], split: bool) -> Self {
		let create = |size| {
			device.create_buffer(&wgpu::BufferDescriptor {
				label: Some("stencil frame data"),
				size,
				usage: wgpu::BufferUsages::STORAGE
					| wgpu::BufferUsages::UNIFORM
					| wgpu::BufferUsages::COPY_DST,
				mapped_at_creation: false,
			})
		};
		let raws = if split {
			caps.iter().map(|&cap| create(cap)).collect()
		} else {
			vec![create(caps.iter().sum())]
		};
		Self { raws, caps, split }
	}

	/// The buffer holding `region`.
	fn buffer(&self, region: Region) -> &wgpu::Buffer {
		&self.raws[if self.split { region as usize } else { 0 }]
	}

	/// Byte offset of `region` in its [`Self::buffer`].
	fn offset(&self, region: Region) -> u64 {
		if self.split {
			0
		} else {
			self.caps[..region as usize].iter().sum()
		}
	}

	/// Grows the regions to hold `sizes` bytes each; true when the buffer
	/// was replaced (its bind groups must be rebuilt).
	fn ensure(&mut self, device: &wgpu::Device, sizes: [u64; 5]) -> bool {
		if sizes.iter().zip(&self.caps).all(|(s, c)| s <= c) {
			return false;
		}
		let caps = std::array::from_fn(|i| self.caps[i].max(sizes[i].next_power_of_two()));
		tracing::debug!(from = ?self.caps, to = ?caps, "growing the frame buffer");
		*self = Self::new(device, caps, self.split);
		true
	}

	/// `size` bytes of `region` (its whole capacity when `None`).
	fn binding(&self, region: Region, size: Option<u64>) -> wgpu::BindingResource<'_> {
		wgpu::BindingResource::Buffer(wgpu::BufferBinding {
			buffer: self.buffer(region),
			offset: self.offset(region),
			size:   wgpu::BufferSize::new(size.unwrap_or(self.caps[region as usize])),
		})
	}
}

fn make_main_bind(device: &wgpu::Device, sh: &Shared, buf: &FrameBuf) -> wgpu::BindGroup {
	device.create_bind_group(&wgpu::BindGroupDescriptor {
		label:   Some("stencil main"),
		layout:  &sh.pipes.main_g0,
		entries: &[
			wgpu::BindGroupEntry {
				binding:  0,
				resource: buf.binding(Region::Globals, Some(size_of::<Globals>() as u64)),
			},
			wgpu::BindGroupEntry { binding: 1, resource: buf.binding(Region::Prims, None) },
			wgpu::BindGroupEntry { binding: 2, resource: buf.binding(Region::Comps, None) },
			wgpu::BindGroupEntry { binding: 3, resource: buf.binding(Region::Data, None) },
			wgpu::BindGroupEntry {
				binding:  4,
				resource: wgpu::BindingResource::TextureView(sh.atlas.mono_view()),
			},
			wgpu::BindGroupEntry {
				binding:  5,
				resource: wgpu::BindingResource::TextureView(sh.atlas.color_view()),
			},
			wgpu::BindGroupEntry {
				binding:  6,
				resource: wgpu::BindingResource::Sampler(&sh.pipes.sampler),
			},
		],
	})
}

fn make_filter_bind(device: &wgpu::Device, sh: &Shared, buf: &FrameBuf) -> wgpu::BindGroup {
	device.create_bind_group(&wgpu::BindGroupDescriptor {
		label:   Some("stencil filter"),
		layout:  &sh.pipes.filter_g0,
		entries: &[
			wgpu::BindGroupEntry { binding: 0, resource: buf.binding(Region::FParams, Some(SLOT)) },
			wgpu::BindGroupEntry {
				binding:  1,
				resource: wgpu::BindingResource::Sampler(&sh.pipes.sampler),
			},
			wgpu::BindGroupEntry { binding: 5, resource: buf.binding(Region::Data, None) },
		],
	})
}

/// A multisampled stand-in for a render target during MSAA passes: drawn
/// into, then resolved into the target.
#[derive(Debug)]
struct Shadow {
	view:  wgpu::TextureView,
	size:  [u32; 2],
	/// The target whose pixels its samples hold (the last pass into it
	/// resolved them there), if they still match it.
	holds: Option<Tex>,
	/// Last frame that drew into it.
	used:  u64,
}

/// How [`Canvas::encode`] runs an [`Op::Pass`] under MSAA.
#[derive(Copy, Clone, Debug)]
struct Msaa {
	/// Index into `Canvas::shadows`.
	shadow:    usize,
	/// Copy the target into the shadow first: the pass loads the target's
	/// pixels and the shadow does not hold them.
	unresolve: bool,
}

/// What a canvas is planned for.
#[derive(Copy, Clone, Debug)]
pub struct View {
	/// Size of the persistent frame target, device px.
	pub px:     [u32; 2],
	/// Texels per logical px of the frame target.
	pub scale:  f32,
	/// The frame's device scale (layer densities never fall far below it).
	pub device: f32,
	/// Color the frame target is cleared to.
	pub clear:  Rgba,
	/// Logical rect the recording is clipped to (a fragment's `[0, 0, size]`).
	pub clip:   Option<Rect>,
}

/// Shared state a canvas reads while encoding: images, the dummy target and
/// the fragment canvases it composites.
#[derive(Copy, Clone, Debug)]
pub struct Env<'a> {
	pub sh:    &'a Shared,
	pub frags: &'a FragViews,
}

/// One render target's planning and encoding state ([`crate::Renderer`]
/// holds the shared rest).
#[derive(Debug)]
pub struct Canvas {
	/// The persistent frame and what it was drawn for `(w, h, scale, clear)`.
	pub(crate) frame_target: Option<(Target, [u32; 4])>,
	/// Per damage tile of the persistent frame: hash of what it shows.
	pub(crate) tiles: Vec<u64>,
	/// The next plan must redraw the frame in full (caches reset, resize, ...).
	pub(crate) full_redraw: bool,
	/// This plan's redraw: `None` for the whole frame, else the damaged
	/// device rects of the persistent frame (possibly none).
	pub(crate) redraw: Option<Vec<[u32; 4]>>,
	/// Root-space rects that backdrop filters recomputed this plan read.
	pub(crate) root_reads: Vec<Rect>,
	/// Drawn items per surface of `chain`: `(logical bounds, hash)`.
	pub(crate) items: Vec<Vec<(Rect, u64)>>,
	/// Per surface of `chain`: cache entries its nested layers composite.
	pub(crate) nested: Vec<Vec<u64>>,
	/// Content hashes of the scene being planned.
	pub(crate) hashes: crate::damage::SceneHashes,
	/// Surfaces being planned, root first (backdrop see-through chain).
	pub(crate) chain: Vec<crate::plan::ChainSurf>,
	/// Per surface of `chain`: whether a backdrop composite reads its target
	/// before it is finished (its passes must then stay in drawing order).
	pub(crate) read_mid: Vec<bool>,
	/// While > 0, `release` keeps targets busy: planned ops are being placed
	/// out of planning order (inside a surface that backdrop filters see
	/// through), so an early release could hand a target to an op that runs
	/// before its last reader.
	pub(crate) hold: u32,
	pub(crate) prims: Vec<Prim>,
	/// The previous plan's instances, which its glyph runs index.
	pub(crate) prev_prims: Vec<Prim>,
	/// Glyph runs planned this plan, by content key.
	pub(crate) runs: FxHashMap<u64, crate::plan::GlyphRun>,
	/// The previous plan's glyph runs, reusable by identical runs.
	pub(crate) prev_runs: FxHashMap<u64, crate::plan::GlyphRun>,
	pub(crate) comps: Vec<Comp>,
	pub(crate) data: Vec<[f32; 4]>,
	pub(crate) globals: Vec<Globals>,
	pub(crate) fparams: Vec<FParams>,
	pub(crate) ops: Vec<Op>,
	/// Reusable transformed path geometry, tile bins and winding sweep scratch.
	pub(crate) path_tiles: crate::path::Tiles,
	pub(crate) pool: Vec<Option<Target>>,
	pub(crate) cache: FxHashMap<u64, CacheEntry>,
	/// Cached backdrop-filter results by input key.
	pub(crate) backdrops: FxHashMap<u64, BackdropEntry>,
	/// Textures holding backdrop-filter results, by id (`Tex::Backdrop`).
	pub(crate) backdrop_atlases: FxHashMap<u64, BackdropAtlas>,
	/// Next backdrop atlas id.
	pub(crate) next_atlas: u64,
	/// Reused, mapped staging memory for each plan's buffer uploads.
	belt: StagingBelt,
	/// This plan's instances, data and uniforms on the GPU.
	frame_buf: FrameBuf,
	main_bind: wgpu::BindGroup,
	pub(crate) filter_bind: wgpu::BindGroup,
	/// Multisampled stand-ins of pass targets (MSAA on).
	shadows: Vec<Shadow>,
	/// Per op of `ops`: how an MSAA pass runs (`None` single-sample).
	msaa_ops: Vec<Option<Msaa>>,
	/// Filter params copying a target into its shadow.
	copy_params: u32,
	/// Filter params of the plan's damage clear (the clear color).
	pub(crate) clear_params: u32,
	/// Model renders planned this plan, encoded before `ops`.
	pub(crate) model_passes: Vec<crate::model_render::ModelPass>,
	/// Counters of the last plan (and, for the root, the frame's phases).
	pub(crate) timings: crate::FrameTimings,
	/// Glyph lookups of this plan that found no atlas room.
	pub(crate) missing: u64,
	/// Glyph commands (by content hash) the last prepass placed in full:
	/// the atlas epoch then and their pages.
	glyph_cmds: FxHashMap<u64, (u64, PageSet)>,
}

/// Pooled texture extent for a requested extent (64 px buckets), at most
/// `max_dim`.
fn bucket(max_dim: u32, v: u32) -> u32 {
	(v.max(1).div_ceil(64) * 64)
		.min(max_dim)
		.max(v.min(max_dim))
}

impl Canvas {
	/// A canvas with nothing drawn, its buffers on `device`.
	pub(crate) fn new(device: &wgpu::Device, sh: &Shared) -> Self {
		let frame_buf = FrameBuf::new(
			device,
			[
				16 * SLOT,
				32 * SLOT,
				(64 * size_of::<Comp>() as u64).next_power_of_two(),
				4096 * 16,
				(1024 * size_of::<Prim>() as u64).next_power_of_two(),
			],
			sh.split,
		);
		let main_bind = make_main_bind(device, sh, &frame_buf);
		let filter_bind = make_filter_bind(device, sh, &frame_buf);
		Self {
			frame_target: None,
			tiles: Vec::new(),
			full_redraw: true,
			redraw: None,
			root_reads: Vec::new(),
			items: Vec::new(),
			nested: Vec::new(),
			hashes: crate::damage::SceneHashes::default(),
			chain: Vec::new(),
			read_mid: Vec::new(),
			hold: 0,
			prims: Vec::new(),
			prev_prims: Vec::new(),
			runs: FxHashMap::default(),
			prev_runs: FxHashMap::default(),
			comps: Vec::new(),
			data: Vec::new(),
			globals: Vec::new(),
			fparams: Vec::new(),
			ops: Vec::new(),
			path_tiles: crate::path::Tiles::default(),
			pool: Vec::new(),
			cache: FxHashMap::default(),
			backdrops: FxHashMap::default(),
			backdrop_atlases: FxHashMap::default(),
			next_atlas: 0,
			belt: StagingBelt::new(device.clone(), BELT_CHUNK),
			frame_buf,
			main_bind,
			filter_bind,
			shadows: Vec::new(),
			msaa_ops: Vec::new(),
			copy_params: 0,
			clear_params: 0,
			model_passes: Vec::new(),
			timings: crate::FrameTimings::default(),
			missing: 0,
			glyph_cmds: FxHashMap::default(),
		}
	}

	/// The serial prepass of a canvas about to plan `scene`: computes the
	/// scene's content hashes and places every glyph it draws in the atlas
	/// (rasterizing misses through `glyphs`), so planning only reads the
	/// atlas. A glyph command the last prepass placed in full, under the
	/// current atlas epoch, only marks its pages used. Returns whether the
	/// scene draws SVG rasters or models, which upload while planning (the
	/// canvas then plans on the caller's thread).
	pub(crate) fn prepare(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
	) -> bool {
		let _span = tracing::trace_span!("prepare", commands = scene.cmds.len()).entered();
		self.hashes.compute(scene, &sh.images);
		let frame = sh.frame;
		let prev = std::mem::take(&mut self.glyph_cmds);
		let mut uploads = false;
		for (at, cmd) in scene.cmds.iter().enumerate() {
			let range = match cmd {
				Cmd::Glyphs { range, .. } | Cmd::GlyphsEffects { range, .. } => range,
				Cmd::SvgRaster { .. } | Cmd::Model { .. } => {
					uploads = true;
					continue;
				},
				_ => continue,
			};
			let hash = self.hashes.cmd[at];
			let epoch = sh.atlas.epoch();
			if let Some(&(placed, pages)) = prev.get(&hash)
				&& placed == epoch
			{
				sh.atlas.touch(pages, frame);
				self.glyph_cmds.insert(hash, (epoch, pages));
				continue;
			}
			let unplaced = sh.atlas.unplaced();
			let mut pages = Some(0);
			for g in &scene.glyphs[range.clone()] {
				if let Some(slot) = sh.atlas.get(&gpu.queue, glyphs, g.key, frame) {
					pages = pages.zip(slot.page_set()).map(|(a, b)| a | b);
				}
			}
			// A glyph without room is looked up again next frame.
			if let Some(pages) = pages
				&& sh.atlas.unplaced() == unplaced
			{
				self.glyph_cmds.insert(hash, (sh.atlas.epoch(), pages));
			}
		}
		uploads
	}

	/// Appends filter parameters; returns the dynamic offset.
	pub(crate) fn push_fparams(&mut self, p: FParams) -> u32 {
		self.fparams.push(p);
		((self.fparams.len() - 1) as u64 * SLOT) as u32
	}

	/// Appends pass globals; returns the dynamic offset.
	pub(crate) fn push_globals(&mut self, g: Globals) -> u32 {
		self.globals.push(g);
		((self.globals.len() - 1) as u64 * SLOT) as u32
	}

	/// Makes the persistent frame a `size` target and marks it for a full
	/// redraw when its size, scale or clear color changed.
	pub(crate) fn ensure_frame(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		[w, h]: [u32; 2],
		scale: f32,
		clear: Rgba,
	) {
		let key = [w, h, scale.to_bits(), crate::damage::hash_of(&clear) as u32];
		match &mut self.frame_target {
			Some((t, k)) if t.w == w && t.h == h => {
				if *k != key {
					*k = key;
					self.full_redraw = true;
				}
			},
			_ => {
				tracing::debug!(width = w, height = h, "frame target created");
				let t = create_target(device, &sh.pipes.tex_layout, w, h);
				self.timings.created += 1;
				self.frame_target = Some((t, key));
				self.full_redraw = true;
			},
		}
	}

	/// The persistent frame's texture, once planned.
	pub(crate) fn frame_texture(&self) -> Option<&wgpu::Texture> {
		self.frame_target.as_ref().map(|f| &f.0.texture)
	}

	/// Drops every cached layer raster and backdrop result and redraws the
	/// next plan in full.
	pub(crate) fn drop_rasters(&mut self) {
		tracing::debug!(
			layers = self.cache.len(),
			backdrops = self.backdrops.len(),
			"dropping the layer rasters"
		);
		let entries: Vec<CacheEntry> = self.cache.drain().map(|(_, e)| e).collect();
		for e in entries {
			self.give_back(e.target);
		}
		self.backdrops.clear();
		let atlases: Vec<BackdropAtlas> = self.backdrop_atlases.drain().map(|(_, a)| a).collect();
		for a in atlases {
			self.give_back(a.target);
		}
		self.full_redraw = true;
	}

	/// Forgets the multisampled shadows (the sample count changed).
	pub(crate) fn drop_shadows(&mut self) {
		self.shadows.clear();
	}

	/// Index of the free pool target that best fits a `bw x bh` bucket among
	/// those `usable` allows: the smallest covering it with at most twice its
	/// area, so content of a new size reuses a target instead of creating one.
	fn best_fit(&self, bw: u32, bh: u32, usable: impl Fn(&Target) -> bool) -> Option<usize> {
		let area = |t: &Target| u64::from(t.w) * u64::from(t.h);
		let most = 2 * u64::from(bw) * u64::from(bh);
		self
			.pool
			.iter()
			.enumerate()
			.filter_map(|(i, slot)| slot.as_ref().map(|t| (i, t)))
			.filter(|(_, t)| !t.busy && t.w >= bw && t.h >= bh && area(t) <= most && usable(t))
			.min_by_key(|(_, t)| area(t))
			.map(|(i, _)| i)
	}

	/// Pool index of a free target at least `w x h` (64 px buckets).
	pub(crate) fn acquire(&mut self, sh: &Shared, device: &wgpu::Device, w: u32, h: u32) -> usize {
		let (bw, bh) = (bucket(sh.max_dim, w), bucket(sh.max_dim, h));
		let frame = sh.frame;
		if let Some(i) = self.best_fit(bw, bh, |_| true)
			&& let Some(t) = &mut self.pool[i]
		{
			t.busy = true;
			t.last_used = frame;
			return i;
		}
		let mut t = create_target(device, &sh.pipes.tex_layout, bw, bh);
		self.timings.created += 1;
		t.busy = true;
		t.last_used = frame;
		self.pool.push(Some(t));
		self.pool.len() - 1
	}

	/// Moves a target out of the pool (for the layer cache). Only slots not
	/// touched this frame qualify: a slot released earlier this frame may
	/// still be referenced as `Tex::Pool(i)` by planned operations, and taking
	/// it would leave those operations pointing at an empty slot.
	pub(crate) fn take_target(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		w: u32,
		h: u32,
	) -> Target {
		let (bw, bh) = (bucket(sh.max_dim, w), bucket(sh.max_dim, h));
		let frame = sh.frame;
		let free = self
			.best_fit(bw, bh, |t| t.last_used < frame)
			.and_then(|i| self.pool[i].take());
		let mut t = free.unwrap_or_else(|| {
			self.timings.created += 1;
			create_target(device, &sh.pipes.tex_layout, bw, bh)
		});
		t.busy = true;
		t.last_used = frame;
		t
	}

	/// Returns a cache target to the pool.
	pub(crate) fn give_back(&mut self, mut t: Target) {
		t.busy = false;
		self.pool.push(Some(t));
	}

	/// Marks a pooled target reusable by later operations this frame.
	pub(crate) fn release(&mut self, t: Tex) {
		if self.hold == 0
			&& let Tex::Pool(i) = t
			&& let Some(Some(target)) = self.pool.get_mut(i)
		{
			target.busy = false;
		}
	}

	/// The canvas's own render target `t` names, if live.
	fn target(&self, t: Tex) -> Option<&Target> {
		match t {
			Tex::Pool(i) => self.pool.get(i).and_then(Option::as_ref),
			Tex::Cache(k) => self.cache.get(&k).map(|e| &e.target),
			Tex::Backdrop(k) => self.backdrop_atlases.get(&k).map(|a| &a.target),
			Tex::Frame => self.frame_target.as_ref().map(|f| &f.0),
			Tex::Image(_) | Tex::Dummy | Tex::Fragment(_) => None,
		}
	}

	/// Texture dimensions of a planned texture of this canvas (1x1 for
	/// images, fragment canvases and missing targets).
	pub(crate) fn dims_of(&self, t: Tex) -> [u32; 2] {
		self.target(t).map_or([1, 1], |t| [t.w, t.h])
	}

	/// True when `t` names a live render target of this canvas (not the
	/// dummy fallback).
	fn is_render_target(&self, t: Tex) -> bool {
		self.target(t).is_some()
	}

	fn target_of<'a>(&'a self, env: Env<'a>, t: Tex) -> &'a Target {
		self.target(t).unwrap_or(&env.sh.dummy)
	}

	fn bind_of<'a>(&'a self, env: Env<'a>, t: Tex) -> &'a wgpu::BindGroup {
		match t {
			Tex::Image(k) => env
				.sh
				.images
				.get(&k)
				.map_or(&env.sh.dummy.bind, |e| &e.bind),
			Tex::Fragment(id) => env.frags.get(id).map_or(&env.sh.dummy.bind, |p| &p.bind),
			_ => &self.target_of(env, t).bind,
		}
	}

	fn view_of<'a>(&'a self, env: Env<'a>, t: Tex) -> &'a wgpu::TextureView {
		match t {
			Tex::Image(k) => env
				.sh
				.images
				.get(&k)
				.map_or(&env.sh.dummy.view, |e| &e.view),
			_ => &self.target_of(env, t).view,
		}
	}

	/// This plan's damaged rects when `target` is the persistent frame
	/// redrawn in part (`Some(&[])`: nothing to redraw); `None` for a whole
	/// redraw.
	fn partial(&self, target: Tex) -> Option<&[[u32; 4]]> {
		(target == Tex::Frame)
			.then_some(self.redraw.as_deref())
			.flatten()
	}

	/// Assigns every drawing pass a multisampled shadow of its target
	/// (`msaa_ops`, parallel to `ops`) while MSAA is on. A pass loading its
	/// target copies the target into the shadow first unless the shadow
	/// still holds its pixels; the persistent frame's shadow keeps holding
	/// them across frames, so damage redraws load it directly. Ops writing a
	/// target any other way (filters, copies, composes) end that holding.
	pub(crate) fn plan_msaa(&mut self, sh: &Shared, device: &wgpu::Device) {
		self.msaa_ops.clear();
		let samples = sh.pipes.passes().samples;
		if samples == 1 {
			return;
		}
		self.copy_params = self.push_fparams(FParams::new(fmode::COPY));
		// Pool slots and cache keys are reused by other content next frame.
		for s in &mut self.shadows {
			if s.holds != Some(Tex::Frame) {
				s.holds = None;
			}
		}
		for i in 0..self.ops.len() {
			let (target, pass) = match &self.ops[i] {
				Op::Pass { target, clear, .. } => (*target, Some(clear.is_some())),
				Op::Filter { target, .. }
				| Op::Compose { target, .. }
				| Op::Extract { target, .. }
				| Op::Copy { dst: target, .. } => (*target, None),
			};
			let Some(cleared) = pass else {
				self.forget(target);
				self.msaa_ops.push(None);
				continue;
			};
			let partial = self.partial(target).map(<[_]>::is_empty);
			if !self.is_render_target(target) || partial == Some(true) {
				self.msaa_ops.push(None);
				continue;
			}
			let loads = !cleared || partial.is_some();
			let shadow = self.shadow_for(sh.frame, device, target, samples);
			let unresolve = loads && self.shadows[shadow].holds != Some(target);
			self.forget(target);
			self.shadows[shadow].holds = Some(target);
			self.msaa_ops.push(Some(Msaa { shadow, unresolve }));
		}
	}

	/// Marks no shadow as holding `target`'s pixels.
	fn forget(&mut self, target: Tex) {
		for s in &mut self.shadows {
			if s.holds == Some(target) {
				s.holds = None;
			}
		}
	}

	/// A shadow the size of `target`'s texture: the one holding its pixels,
	/// else a free one, else one holding another target (never the
	/// persistent frame's), else a new one.
	fn shadow_for(&mut self, frame: u64, device: &wgpu::Device, target: Tex, samples: u32) -> usize {
		let size = self.dims_of(target);
		let find = |fits: &dyn Fn(Option<Tex>) -> bool| {
			self
				.shadows
				.iter()
				.position(|s| s.size == size && fits(s.holds))
		};
		let found = find(&|h| h == Some(target))
			.or_else(|| find(&|h| h.is_none()))
			.or_else(|| find(&|h| h != Some(Tex::Frame)));
		let i = found.unwrap_or_else(|| {
			let texture = device.create_texture(&wgpu::TextureDescriptor {
				label:           Some("stencil msaa"),
				size:            wgpu::Extent3d {
					width:                 size[0],
					height:                size[1],
					depth_or_array_layers: 1,
				},
				mip_level_count: 1,
				sample_count:    samples,
				dimension:       wgpu::TextureDimension::D2,
				format:          TARGET_FORMAT,
				usage:           wgpu::TextureUsages::RENDER_ATTACHMENT,
				view_formats:    &[],
			});
			self.timings.created += 1;
			let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
			self
				.shadows
				.push(Shadow { view, size, holds: None, used: 0 });
			self.shadows.len() - 1
		});
		self.shadows[i].used = frame;
		i
	}

	/// Stages this plan's instances, data and uniforms in the reused
	/// staging belt and records their single copy into the frame buffer at
	/// the start of `encoder`, growing it as needed. (`Queue::write_buffer`
	/// would allocate a fresh staging buffer per call and frame.)
	pub(crate) fn upload(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
	) {
		let _span = tracing::trace_span!("upload", prims = self.prims.len()).entered();
		if self.prims.is_empty() {
			self.prims.push(Prim::default());
		}
		if self.comps.is_empty() {
			self.comps.push(Comp::default());
		}
		if self.data.is_empty() {
			self.data.push([0.0; 4]);
		}
		if self.globals.is_empty() {
			self.globals.push(Globals::default());
		}
		if self.fparams.is_empty() {
			self.fparams.push(FParams::new(fmode::COPY));
		}
		let fparams: &[u8] = bytemuck::cast_slice(&self.fparams);
		let comps: &[u8] = bytemuck::cast_slice(&self.comps);
		let data: &[u8] = bytemuck::cast_slice(&self.data);
		let prims: &[u8] = bytemuck::cast_slice(&self.prims);
		let sizes = [
			self.globals.len() as u64 * SLOT,
			fparams.len() as u64,
			comps.len() as u64,
			data.len() as u64,
			prims.len() as u64,
		];
		let buf = &mut self.frame_buf;
		if buf.ensure(device, sizes) {
			self.main_bind = make_main_bind(device, sh, buf);
			self.filter_bind = make_filter_bind(device, sh, buf);
		}
		let globals = &self.globals;
		// Each pass's globals open a dynamic-offset slot; the rest of the slot
		// is never bound.
		let write = |view: &mut wgpu::BufferViewMut, region: Region, o: usize| match region {
			Region::Globals => {
				for (i, g) in globals.iter().enumerate() {
					let o = o + i * SLOT as usize;
					view
						.slice(o..o + size_of::<Globals>())
						.copy_from_slice(bytemuck::bytes_of(g));
				}
			},
			Region::FParams | Region::Comps | Region::Data | Region::Prims => {
				let bytes = match region {
					Region::FParams => fparams,
					Region::Comps => comps,
					Region::Data => data,
					_ => prims,
				};
				view.slice(o..o + bytes.len()).copy_from_slice(bytes);
			},
		};
		let regions = [Region::Globals, Region::FParams, Region::Comps, Region::Data, Region::Prims];
		if buf.split {
			for region in regions {
				let Some(size) = wgpu::BufferSize::new(sizes[region as usize]) else {
					continue;
				};
				let mut view = self.belt.write_buffer(encoder, buf.buffer(region), 0, size);
				write(&mut view, region, 0);
			}
			return;
		}
		// One copy up to the end of the primitives: the unused tails of the
		// other regions ride along and are never read.
		let end = buf.offset(Region::Prims) + sizes[Region::Prims as usize];
		let Some(size) = wgpu::BufferSize::new(end) else {
			return;
		};
		let mut view = self
			.belt
			.write_buffer(encoder, buf.buffer(Region::Globals), 0, size);
		for region in regions {
			write(&mut view, region, buf.offset(region) as usize);
		}
	}

	/// Hands the staging memory [`Self::upload`] wrote to `encoder`'s
	/// submission (recalled once it completes).
	pub(crate) fn finish_upload(&mut self, encoder: &wgpu::CommandEncoder) {
		self.belt.finish_and_recall_on_submit(encoder);
	}

	/// Records every planned operation; the first pass it begins takes
	/// `stamp` (the GPU frame timer's start timestamp). Passes into the
	/// persistent frame are limited to this plan's damage (scissored, with a
	/// clear of the damaged rects instead of the whole target). Returns how
	/// many render passes were begun.
	///
	/// Under MSAA ([`Self::plan_msaa`]) a drawing pass draws into its
	/// target's multisampled shadow (first filled from the target when it
	/// loads pixels the shadow lacks) and resolves into the target.
	pub(crate) fn encode(
		&self,
		env: Env<'_>,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> u32 {
		let mut passes = self.encode_models(env.sh, encoder, stamp);
		let base = &env.sh.pipes.base;
		let dummy = &env.sh.dummy;
		for (i, op) in self.ops.iter().enumerate() {
			match op {
				Op::Pass { target, extent, globals, clear, draws } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned pass renders into unresolved target {target:?}");
						continue;
					}
					let partial = self.partial(*target);
					if partial.is_some_and(<[_]>::is_empty) {
						continue;
					}
					let load = match (partial, clear) {
						(None, Some(c)) => {
							wgpu::LoadOp::Clear(wgpu::Color { r: c[0], g: c[1], b: c[2], a: c[3] })
						},
						_ => wgpu::LoadOp::Load,
					};
					let msaa = self.msaa_ops.get(i).copied().flatten();
					let raster = if msaa.is_some() {
						env.sh.pipes.passes()
					} else {
						base
					};
					let (view, resolve_target) = match msaa {
						Some(m) => {
							let shadow = &self.shadows[m.shadow].view;
							if m.unresolve {
								self.unresolve(env, encoder, raster, shadow, *target, stamp);
								passes += 1;
							}
							(shadow, Some(self.view_of(env, *target)))
						},
						None => (self.view_of(env, *target), None),
					};
					let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
						label: Some("stencil pass"),
						color_attachments: &[Some(wgpu::RenderPassColorAttachment {
							view,
							depth_slice: None,
							resolve_target,
							ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
						})],
						timestamp_writes: stamp.take(),
						..Default::default()
					});
					passes += 1;
					pass.set_viewport(0.0, 0.0, extent[0] as f32, extent[1] as f32, 0.0, 1.0);
					let rects = partial.unwrap_or(&[]);
					if clear.is_some() && !rects.is_empty() {
						pass.set_pipeline(&raster.filter);
						pass.set_bind_group(0, &self.filter_bind, &[self.clear_params]);
						pass.set_bind_group(1, &dummy.bind, &[]);
						pass.set_bind_group(2, &dummy.bind, &[]);
						for r in rects {
							pass.set_scissor_rect(r[0], r[1], r[2], r[3]);
							pass.draw(0..3, 0..1);
						}
					}
					if draws.is_empty() {
						continue;
					}
					let full = [[0, 0, extent[0], extent[1]]];
					let rects = if partial.is_some() { rects } else { &full[..] };
					for r in rects {
						if partial.is_some() {
							pass.set_scissor_rect(r[0], r[1], r[2], r[3]);
						}
						pass.set_bind_group(0, &self.main_bind, &[*globals]);
						self.draw_list(env, raster, &mut pass, draws);
					}
				},
				Op::Filter { target, extent, params, src, aux } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned filter renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(env, encoder, *target, *extent, stamp);
					passes += 1;
					pass.set_pipeline(&base.filter);
					pass.set_bind_group(0, &self.filter_bind, &[*params]);
					pass.set_bind_group(1, self.bind_of(env, *src), &[]);
					pass.set_bind_group(2, self.bind_of(env, *aux), &[]);
					pass.draw(0..3, 0..1);
				},
				Op::Compose { target, extent, slots } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned compose renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(env, encoder, *target, *extent, stamp);
					passes += 1;
					for slot in slots {
						let r = slot.rect;
						pass.set_scissor_rect(r[0], r[1], r[2], r[3]);
						pass.set_bind_group(0, &self.main_bind, &[slot.globals]);
						self.draw_list(env, base, &mut pass, &slot.draws);
					}
				},
				Op::Extract { target, extent, src, slots } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned extract renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(env, encoder, *target, *extent, stamp);
					passes += 1;
					pass.set_pipeline(&base.filter);
					pass.set_bind_group(1, self.bind_of(env, *src), &[]);
					pass.set_bind_group(2, &dummy.bind, &[]);
					for &(params, r) in slots {
						pass.set_scissor_rect(r[0], r[1], r[2], r[3]);
						pass.set_bind_group(0, &self.filter_bind, &[params]);
						pass.draw(0..3, 0..1);
					}
				},
				Op::Copy { src, dst, extent } => {
					if !self.is_render_target(*src) || !self.is_render_target(*dst) {
						debug_assert!(false, "planned copy between unresolved targets {src:?} {dst:?}");
						continue;
					}
					// One texel past the extent too (transparent in `src`, which
					// was cleared), so bilinear taps at the edge never read what
					// a reused `dst` held before.
					let (s, d) = (self.target_of(env, *src), self.target_of(env, *dst));
					encoder.copy_texture_to_texture(
						s.texture.as_image_copy(),
						d.texture.as_image_copy(),
						wgpu::Extent3d {
							width:                 (extent[0] + 1).min(s.w).min(d.w),
							height:                (extent[1] + 1).min(s.h).min(d.h),
							depth_or_array_layers: 1,
						},
					);
				},
			}
		}
		passes
	}

	/// Fills the multisampled `shadow` with `target`'s pixels (every sample
	/// of a pixel its color), for a pass that draws over them; takes the
	/// frame timer's `stamp`.
	fn unresolve(
		&self,
		env: Env<'_>,
		encoder: &mut wgpu::CommandEncoder,
		raster: &Raster,
		shadow: &wgpu::TextureView,
		target: Tex,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) {
		let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label: Some("stencil unresolve"),
			color_attachments: &[Some(wgpu::RenderPassColorAttachment {
				view:           shadow,
				depth_slice:    None,
				resolve_target: None,
				ops:            wgpu::Operations {
					load:  wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
					store: wgpu::StoreOp::Store,
				},
			})],
			timestamp_writes: stamp.take(),
			..Default::default()
		});
		pass.set_pipeline(&raster.filter);
		pass.set_bind_group(0, &self.filter_bind, &[self.copy_params]);
		pass.set_bind_group(1, self.bind_of(env, target), &[]);
		pass.set_bind_group(2, &env.sh.dummy.bind, &[]);
		pass.draw(0..3, 0..1);
	}

	/// Records instanced draws with `raster`'s pipelines (pass globals
	/// already bound).
	fn draw_list(
		&self,
		env: Env<'_>,
		raster: &Raster,
		pass: &mut wgpu::RenderPass<'_>,
		draws: &[Draw],
	) {
		let mut cur_pipe = None;
		let mut cur_tex = None;
		for d in draws {
			if cur_pipe != Some(d.pipe) {
				pass.set_pipeline(raster.pipeline(d.pipe));
				cur_pipe = Some(d.pipe);
			}
			if cur_tex != Some(d.tex) {
				pass.set_bind_group(1, self.bind_of(env, d.tex), &[]);
				cur_tex = Some(d.tex);
			}
			pass.draw(0..4, d.range.clone());
		}
	}

	/// Begins a render pass clearing `target` to transparent, with the
	/// viewport over its top-left `extent`; takes the frame timer's `stamp`.
	fn begin_cleared<'p>(
		&self,
		env: Env<'_>,
		encoder: &'p mut wgpu::CommandEncoder,
		target: Tex,
		extent: [u32; 2],
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> wgpu::RenderPass<'p> {
		let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label: Some("stencil filter"),
			color_attachments: &[Some(wgpu::RenderPassColorAttachment {
				view:           self.view_of(env, target),
				depth_slice:    None,
				resolve_target: None,
				ops:            wgpu::Operations {
					load:  wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
					store: wgpu::StoreOp::Store,
				},
			})],
			timestamp_writes: stamp.take(),
			..Default::default()
		});
		pass.set_viewport(0.0, 0.0, extent[0] as f32, extent[1] as f32, 0.0, 1.0);
		pass
	}

	/// Ends a plan made in `frame`: returns targets to the pool, evicts
	/// stale cache entries and textures.
	pub(crate) fn end_frame(&mut self, frame: u64) {
		let stale: Vec<u64> = self
			.cache
			.iter()
			.filter(|(_, e)| e.used < frame)
			.map(|(k, _)| *k)
			.collect();
		for k in stale {
			if let Some(e) = self.cache.remove(&k) {
				self.give_back(e.target);
			}
		}
		self.backdrops.retain(|_, e| e.used >= frame);
		// Every surviving result was sampled this frame, which marked its
		// atlas used.
		let stale: Vec<u64> = self
			.backdrop_atlases
			.iter()
			.filter(|(_, a)| a.used < frame)
			.map(|(k, _)| *k)
			.collect();
		for k in stale {
			if let Some(a) = self.backdrop_atlases.remove(&k) {
				self.give_back(a.target);
			}
		}
		for t in self.pool.iter_mut().flatten() {
			t.busy = false;
		}
		self.pool.retain(|t| {
			t.as_ref()
				.is_some_and(|t| frame.saturating_sub(t.last_used) < 120)
		});
		self.shadows.retain(|s| frame.saturating_sub(s.used) < 120);
	}
}

/// A fragment's canvas and what it was last planned for.
#[derive(Debug)]
pub struct FragCanvas {
	pub(crate) canvas: Canvas,
	/// Version of the recording last planned.
	version:           u64,
	/// Logical size of the recording last planned.
	size:              [f32; 2],
	/// Texels per local px of the canvas target.
	scale:             f32,
	/// Raster scale the references wanted at the last plan (settle tracking).
	ideal:             f32,
	/// Size of the canvas target, device px.
	px:                [u32; 2],
	/// Hash of the image contents the recording draws ([`image_deps`]).
	deps:              u64,
	/// Every glyph of the last plan found atlas room (else the next frame
	/// plans it again to draw them).
	complete:          bool,
	/// Bumped by every plan that changed the canvas's pixels: keys the
	/// minified copies parents cache.
	generation:        u64,
	/// Last frame that referenced it.
	used:              u64,
	/// Last frame that planned it.
	planned:           u64,
	/// What parents read of its last plan (`None` before the first).
	published:         Option<Arc<Published>>,
	/// What this frame plans it for ([`Fragments::schedule`]).
	next:              Option<View>,
	/// Its recording draws SVG rasters or models: it plans on the caller's
	/// thread ([`Canvas::prepare`]).
	uploads:           bool,
	/// Commands of the recording it plans this frame.
	cmds:              usize,
}

/// What a frame plans of the fragments its scene draws
/// ([`Fragments::schedule`]).
#[derive(Debug, Default)]
pub struct Schedule {
	/// The newest recording of every fragment drawn.
	latest: FxHashMap<FragmentId, Arc<Fragment>>,
	/// Canvases to plan per dependency level: each canvas in a level after
	/// every canvas it draws that plans too.
	levels: Vec<Vec<FragmentId>>,
	/// Every canvas to plan, children first: the submission order.
	order:  Vec<FragmentId>,
}

/// The fragment canvases a frame planned, encoded and waiting for
/// submission ([`Fragments::render`]).
#[derive(Debug, Default)]
pub struct Rendered {
	/// Command buffers in submission order (children first).
	pub(crate) buffers: Vec<wgpu::CommandBuffer>,
	/// The fragments planned, in that order.
	pub(crate) planned: Vec<FragmentId>,
	/// Render passes they began.
	pub(crate) passes:  u32,
	/// The frame's start timestamp was written by one of them.
	pub(crate) stamped: bool,
}

/// The canvases of the fragments frames draw, by [`FragmentId`].
#[derive(Debug, Default)]
pub struct Fragments {
	map: FxHashMap<FragmentId, FragCanvas>,
}

/// Records in `latest` the newest recording of every fragment `scene`
/// references, nested ones included (up to [`MAX_DEPTH`] levels).
fn latest_versions(scene: &Scene, depth: usize, latest: &mut FxHashMap<FragmentId, Arc<Fragment>>) {
	if depth >= MAX_DEPTH {
		return;
	}
	for cmd in &scene.cmds {
		let Cmd::Fragment { fragment, .. } = cmd else {
			continue;
		};
		if latest
			.get(&fragment.id)
			.is_some_and(|f| f.version >= fragment.version)
		{
			continue;
		}
		latest.insert(fragment.id, Arc::clone(fragment));
		latest_versions(&fragment.scene, depth + 1, latest);
	}
}

/// Appends to `order` every fragment reachable from `scene` through the
/// `latest` recordings, children before their parents. References to a
/// fragment being walked (itself or an ancestor) are cut.
fn post_order(
	scene: &Scene,
	latest: &FxHashMap<FragmentId, Arc<Fragment>>,
	stack: &mut Vec<FragmentId>,
	seen: &mut FxHashSet<FragmentId>,
	order: &mut Vec<FragmentId>,
) {
	if stack.len() >= MAX_DEPTH {
		return;
	}
	for cmd in &scene.cmds {
		let Cmd::Fragment { fragment, .. } = cmd else {
			continue;
		};
		let id = fragment.id;
		if stack.contains(&id) {
			continue;
		}
		let Some(frag) = latest.get(&id) else {
			continue;
		};
		if !seen.insert(id) {
			continue;
		}
		stack.push(id);
		post_order(&frag.scene, latest, stack, seen, order);
		stack.pop();
		order.push(id);
	}
}

/// Hash of the content of every image `scene` draws (an image rewritten in
/// place changes the canvas without a new recording).
fn image_deps(scene: &Scene, images: &FxHashMap<u64, crate::renderer::ImageEntry>) -> u64 {
	scene
		.image_dependencies()
		.fold(0, |h, id| crate::damage::mix(h, crate::damage::image_hash(images, id)))
}

impl FragCanvas {
	fn new(device: &wgpu::Device, sh: &Shared) -> Self {
		Self {
			canvas:     Canvas::new(device, sh),
			version:    0,
			size:       [0.0; 2],
			scale:      0.0,
			ideal:      0.0,
			px:         [0; 2],
			deps:       0,
			complete:   true,
			generation: 0,
			used:       0,
			planned:    0,
			published:  None,
			next:       None,
			uploads:    false,
			cmds:       0,
		}
	}

	/// Plans this canvas for its scheduled view, uploads and encodes it into
	/// a command buffer of its own (the first pass taking `stamp`, if
	/// given), and publishes the result for parents. Returns the buffer, the
	/// render passes begun and whether `stamp` was written.
	fn render(
		&mut self,
		sh: &mut Access<'_>,
		device: &wgpu::Device,
		frags: &FragViews,
		id: FragmentId,
		recording: &Fragment,
		stamp: Option<&Stamp>,
	) -> (wgpu::CommandBuffer, u32, bool) {
		let _span =
			tracing::trace_span!("fragment_canvas", commands = recording.scene.cmds.len()).entered();
		let view = self.next.take().unwrap_or_else(|| View {
			px:     self.px,
			scale:  self.scale,
			device: self.scale,
			clear:  Rgba::TRANSPARENT,
			clip:   Some(Rect::new(0.0, 0.0, self.size[0], self.size[1])),
		});
		let canvas = &mut self.canvas;
		canvas.plan(sh, device, frags, Some(id), &recording.scene, view);
		self.complete = canvas.missing == 0;
		if canvas.redraw.as_ref().is_none_or(|r| !r.is_empty()) {
			self.generation += 1;
		}
		self.planned = sh.frame;
		self.published = canvas.frame_target.as_ref().map(|(t, _)| {
			Arc::new(Published {
				size:       self.size,
				scale:      self.scale,
				px:         self.px,
				generation: self.generation,
				tiles:      canvas.tiles.clone(),
				bind:       t.bind.clone(),
			})
		});
		let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
			label: Some("stencil fragment canvas"),
		});
		canvas.upload(sh, device, &mut encoder);
		let mut writes = stamp.map(Stamp::writes);
		let passes = canvas.encode(Env { sh, frags }, &mut encoder, &mut writes);
		let stamped = stamp.is_some() && writes.is_none();
		canvas.finish_upload(&encoder);
		(encoder.finish(), passes, stamped)
	}
}

/// Raster scale and target size of a fragment canvas whose references want
/// `wanted` texels per local px this frame, at most the frame's `device`
/// scale. While the wanted scale moves the canvas keeps its raster within
/// the hysteresis band (else 1/8-octave steps), like layers the UI holds in
/// motion ([`crate::raster_scale`]); once it rests it gets the exact scale.
/// `None` when the fragment has no area or no reference shows it.
fn raster_of(
	prev: Option<&FragCanvas>,
	wanted: f32,
	device: f32,
	size: [f32; 2],
	max: f32,
) -> Option<(f32, f32, [u32; 2])> {
	let [w, h] = size;
	if !(wanted.is_finite() && wanted > 0.0 && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
	{
		return None;
	}
	let ideal = wanted.min(device);
	let near = |a: f32, b: f32| (a - b).abs() <= b * 1e-4;
	let scale = match prev.filter(|p| p.scale > 0.0) {
		Some(p) if !near(p.ideal, ideal) => crate::raster_scale(ideal, device, Some(p.scale), false),
		Some(p) if near(p.scale, crate::raster_scale(ideal, device, None, true)) => p.scale,
		_ => crate::raster_scale(ideal, device, None, true),
	};
	let fit = (max / w).min(max / h);
	let scale = scale.min(device).min(fit);
	let px = [
		((w * scale).ceil() as u32).clamp(1, max as u32),
		((h * scale).ceil() as u32).clamp(1, max as u32),
	];
	Some((ideal, scale, px))
}

impl Fragments {
	/// The canvas of fragment `id`, if it has one.
	#[cfg(test)]
	pub(crate) fn get(&self, id: FragmentId) -> Option<&FragCanvas> {
		self.map.get(&id)
	}

	/// What every fragment canvas published so far.
	pub(crate) fn views(&self) -> FragViews {
		FragViews(
			self
				.map
				.iter()
				.filter_map(|(id, f)| Some((*id, Arc::clone(f.published.as_ref()?))))
				.collect(),
		)
	}

	/// Every fragment canvas.
	pub(crate) fn canvases_mut(&mut self) -> impl Iterator<Item = &mut Canvas> {
		self.map.values_mut().map(|f| &mut f.canvas)
	}

	/// Decides which canvases of the fragments `scene` draws where they can
	/// show (within `bounds`, the logical rect the scene's target covers,
	/// outside transparent layers; nested ones included) plan this frame,
	/// and orders them by dependency. Only references that can show count
	/// toward a canvas's raster scale and keep it alive ([`Self::end_frame`]).
	/// A canvas plans when its recording (version, size), raster scale or
	/// drawn image contents changed, a fragment it draws plans, its last
	/// plan missed glyphs or its caches were dropped; it then redraws only
	/// its damaged tiles. When one frame references several versions of an
	/// id, the newest plans and every reference shows it. `scale` is the
	/// frame's device scale, which caps every canvas's raster scale.
	pub(crate) fn schedule(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		scene: &Scene,
		bounds: Rect,
		scale: f32,
	) -> Schedule {
		let mut latest = FxHashMap::default();
		latest_versions(scene, 0, &mut latest);
		if latest.is_empty() {
			return Schedule::default();
		}
		let _span = tracing::trace_span!("schedule_fragments", fragments = latest.len()).entered();
		let mut order = Vec::with_capacity(latest.len());
		post_order(scene, &latest, &mut Vec::new(), &mut FxHashSet::default(), &mut order);
		// Raster scales, parents first: a fragment's references draw at its
		// own canvas's scale.
		let max = sh.max_dim as f32;
		let frame = sh.frame;
		let mut wanted: FxHashMap<FragmentId, f32> = FxHashMap::default();
		let want = |wanted: &mut FxHashMap<FragmentId, f32>, id: FragmentId, s: f32| {
			let w = wanted.entry(id).or_insert(0.0);
			*w = w.max(s);
		};
		crate::plan::fragment_refs(scene, bounds, scale, scale, max, &mut |f, s| {
			want(&mut wanted, f.id, s);
		});
		let mut views: FxHashMap<FragmentId, (f32, f32, [u32; 2])> = FxHashMap::default();
		let mut kids: FxHashMap<FragmentId, Vec<FragmentId>> = FxHashMap::default();
		let mut done: FxHashSet<FragmentId> = FxHashSet::default();
		for &id in order.iter().rev() {
			done.insert(id);
			let frag = &latest[&id];
			let Some(view) = raster_of(
				self.map.get(&id),
				wanted.get(&id).copied().unwrap_or(0.0),
				scale,
				frag.size,
				max,
			) else {
				continue;
			};
			views.insert(id, view);
			let mine = kids.entry(id).or_default();
			let local = Rect::new(0.0, 0.0, frag.size[0], frag.size[1]);
			crate::plan::fragment_refs(&frag.scene, local, view.1, scale, max, &mut |f, s| {
				if done.contains(&f.id) {
					return;
				}
				want(&mut wanted, f.id, s);
				if !mine.contains(&f.id) {
					mine.push(f.id);
				}
			});
		}
		// Children first: a canvas plans one level above the deepest
		// planning canvas it draws.
		let mut levels: Vec<Vec<FragmentId>> = Vec::new();
		let mut level_of: FxHashMap<FragmentId, usize> = FxHashMap::default();
		let mut planned = Vec::new();
		for &id in &order {
			// A fragment no reference shows does not plan (and its canvas is
			// dropped at the end of a window frame).
			let Some(&(ideal, raster, px)) = views.get(&id) else {
				continue;
			};
			let frag = &latest[&id];
			let deps = image_deps(&frag.scene, &sh.images);
			let below = kids
				.get(&id)
				.into_iter()
				.flatten()
				.filter_map(|k| level_of.get(k))
				.max()
				.copied();
			let f = self
				.map
				.entry(id)
				.or_insert_with(|| FragCanvas::new(device, sh));
			f.used = frame;
			f.ideal = ideal;
			let dirty = f.canvas.full_redraw
				|| f.version != frag.version
				|| f.size != frag.size
				|| f.scale != raster
				|| f.px != px
				|| !f.complete
				|| f.deps != deps
				|| below.is_some();
			if !dirty {
				continue;
			}
			f.version = frag.version;
			f.size = frag.size;
			f.scale = raster;
			f.px = px;
			f.deps = deps;
			f.cmds = frag.scene.cmds.len();
			f.next = Some(View {
				px,
				scale: raster,
				device: scale,
				clear: Rgba::TRANSPARENT,
				clip: Some(Rect::new(0.0, 0.0, frag.size[0], frag.size[1])),
			});
			let level = below.map_or(0, |l| l + 1);
			level_of.insert(id, level);
			if levels.len() <= level {
				levels.resize_with(level + 1, Vec::new);
			}
			levels[level].push(id);
			planned.push(id);
		}
		Schedule { latest, levels, order: planned }
	}

	/// The serial prepass of every canvas `schedule` plans
	/// ([`Canvas::prepare`]).
	pub(crate) fn prepare(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		glyphs: &mut dyn GlyphSource,
		schedule: &Schedule,
	) {
		for id in &schedule.order {
			if let (Some(f), Some(recording)) = (self.map.get_mut(id), schedule.latest.get(id)) {
				f.uploads = f.canvas.prepare(sh, gpu, &recording.scene, glyphs);
			}
		}
	}

	/// Plans, uploads and encodes every canvas `schedule` plans, level by
	/// level: a level's read-only canvases on the worker pool `pool` when
	/// they are several and hold enough work ([`PARALLEL_CMDS`]), else in
	/// turn on the caller's thread, then its canvases that upload while
	/// planning on the caller's thread with write access to `sh`. The first
	/// canvas in submission order takes the frame's start timestamp `stamp`.
	pub(crate) fn render(
		&mut self,
		sh: &mut Arc<Shared>,
		gpu: &Gpu,
		pool: &mut Pool,
		schedule: &Schedule,
		stamp: Option<&Stamp>,
	) -> Rendered {
		let n = schedule.order.len();
		let mut out = Rendered { planned: schedule.order.clone(), ..Rendered::default() };
		if n == 0 {
			return out;
		}
		let _span = tracing::trace_span!("render_fragments", canvases = n).entered();
		let at: FxHashMap<FragmentId, usize> = schedule
			.order
			.iter()
			.enumerate()
			.map(|(i, id)| (*id, i))
			.collect();
		let first = schedule.order[0];
		let mut buffers: Vec<Option<wgpu::CommandBuffer>> =
			std::iter::repeat_with(|| None).take(n).collect();
		let mut keep =
			|id: FragmentId, (buffer, passes, stamped): (wgpu::CommandBuffer, u32, bool)| {
				if let Some(slot) = at.get(&id).and_then(|&i| buffers.get_mut(i)) {
					*slot = Some(buffer);
				}
				out.passes += passes;
				out.stamped |= stamped;
			};
		let stamp_of = |id: FragmentId| stamp.filter(|_| id == first);
		for level in &schedule.levels {
			let views = Arc::new(self.views());
			let (writers, readers): (Vec<FragmentId>, Vec<FragmentId>) = level
				.iter()
				.partition(|id| self.map.get(*id).is_some_and(|f| f.uploads));
			let work: usize = readers
				.iter()
				.filter_map(|id| self.map.get(id))
				.map(|f| f.cmds)
				.sum();
			let parallel = readers.len() >= 2 && work >= PARALLEL_CMDS;
			#[cfg(not(target_arch = "wasm32"))]
			let parallel = parallel && {
				let workers = pool.get_or_insert_with(Workers::spawn);
				for (id, result) in
					self.render_parallel(sh, &gpu.device, workers, &views, schedule, &readers, stamp_of)
				{
					keep(id, result);
				}
				true
			};
			#[cfg(target_arch = "wasm32")]
			let parallel = {
				let _ = (&pool, parallel);
				false
			};
			if !parallel {
				for &id in &readers {
					let result = self.render_one(
						&mut Access::Read(sh),
						&gpu.device,
						&views,
						schedule,
						id,
						stamp_of(id),
					);
					if let Some(result) = result {
						keep(id, result);
					}
				}
			}
			for &id in &writers {
				let mut access = Access::Write(shared_mut(sh), gpu);
				let result =
					self.render_one(&mut access, &gpu.device, &views, schedule, id, stamp_of(id));
				if let Some(result) = result {
					keep(id, result);
				}
			}
		}
		out.buffers = buffers.into_iter().flatten().collect();
		out
	}

	/// [`FragCanvas::render`] of the scheduled canvas `id` on the caller's
	/// thread.
	fn render_one(
		&mut self,
		sh: &mut Access<'_>,
		device: &wgpu::Device,
		views: &FragViews,
		schedule: &Schedule,
		id: FragmentId,
		stamp: Option<&Stamp>,
	) -> Option<(wgpu::CommandBuffer, u32, bool)> {
		let recording = schedule.latest.get(&id)?;
		let f = self.map.get_mut(&id)?;
		Some(f.render(sh, device, views, id, recording, stamp))
	}

	/// Renders the read-only canvases `ids` of one level concurrently: all
	/// but the first on `workers`, the first on the caller's thread
	/// meanwhile. A canvas whose plan panicked on a worker is dropped (the
	/// next frame plans it anew).
	#[cfg(not(target_arch = "wasm32"))]
	fn render_parallel<'s>(
		&mut self,
		sh: &Arc<Shared>,
		device: &wgpu::Device,
		workers: &Workers,
		views: &Arc<FragViews>,
		schedule: &Schedule,
		ids: &[FragmentId],
		stamp_of: impl Fn(FragmentId) -> Option<&'s Stamp>,
	) -> Vec<(FragmentId, (wgpu::CommandBuffer, u32, bool))> {
		let mut results = Vec::with_capacity(ids.len());
		let Some((&head, rest)) = ids.split_first() else {
			return results;
		};
		let mut sent = 0;
		for &id in rest {
			let Some(recording) = schedule.latest.get(&id) else {
				continue;
			};
			let Some(frag) = self.map.remove(&id) else {
				continue;
			};
			let job = Job {
				id,
				frag,
				recording: Arc::clone(recording),
				sh: Arc::clone(sh),
				views: Arc::clone(views),
				device: device.clone(),
				stamp: stamp_of(id).cloned(),
			};
			match workers.send(job) {
				None => sent += 1,
				// No worker runs: plan it here.
				Some(job) => self.finish(job.run(), &mut results),
			}
		}
		if let Some(result) =
			self.render_one(&mut Access::Read(sh), device, views, schedule, head, stamp_of(head))
		{
			results.push((head, result));
		}
		for _ in 0..sent {
			let Some(done) = workers.recv() else {
				tracing::error!("the planning workers stopped mid-frame");
				break;
			};
			self.finish(done, &mut results);
		}
		results
	}

	/// Takes a worker's canvas back and records its result.
	#[cfg(not(target_arch = "wasm32"))]
	fn finish(
		&mut self,
		done: Done,
		results: &mut Vec<(FragmentId, (wgpu::CommandBuffer, u32, bool))>,
	) {
		let Done { id, out } = done;
		if let Some((frag, result)) = out {
			self.map.insert(id, frag);
			results.push((id, result));
		} else {
			tracing::error!(?id, "planning a fragment canvas panicked; it is dropped");
		}
	}

	/// Targets created and backdrop results recomputed by the plans of
	/// `planned`.
	pub(crate) fn counts(&self, planned: &[FragmentId]) -> (u32, u32) {
		planned
			.iter()
			.filter_map(|id| self.map.get(id))
			.fold((0, 0), |(c, b), f| (c + f.canvas.timings.created, b + f.canvas.timings.backdrops))
	}

	/// Ends `frame` for the canvases planned in it; with `evict` (a window
	/// frame), drops the canvases no reference of the frame drew.
	pub(crate) fn end_frame(&mut self, frame: u64, evict: bool) {
		for f in self.map.values_mut() {
			if f.planned == frame {
				f.canvas.end_frame(frame);
			}
		}
		if evict {
			self.map.retain(|_, f| f.used == frame);
		}
	}
}

/// The planning worker pool, created on the first frame that plans in
/// parallel.
#[cfg(not(target_arch = "wasm32"))]
pub type Pool = Option<Workers>;
/// No planning threads on wasm32.
#[cfg(target_arch = "wasm32")]
pub type Pool = ();

/// A fragment canvas to plan, upload and encode on a worker, with
/// everything it reads.
#[cfg(not(target_arch = "wasm32"))]
struct Job {
	id:        FragmentId,
	frag:      FragCanvas,
	recording: Arc<Fragment>,
	sh:        Arc<Shared>,
	views:     Arc<FragViews>,
	device:    wgpu::Device,
	stamp:     Option<Stamp>,
}

/// A worker's result: the canvas back with its command buffer, render
/// passes and whether it wrote the start timestamp; `None` when planning
/// panicked.
#[cfg(not(target_arch = "wasm32"))]
struct Done {
	id:  FragmentId,
	out: Option<(FragCanvas, (wgpu::CommandBuffer, u32, bool))>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
	/// Renders the canvas ([`FragCanvas::render`]) read-only. The shared
	/// state and published views are dropped before this returns, so the
	/// caller has them to itself once every result is in.
	fn run(self) -> Done {
		let Self { id, mut frag, recording, sh, views, device, stamp } = self;
		let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
			let result =
				frag.render(&mut Access::Read(&sh), &device, &views, id, &recording, stamp.as_ref());
			(frag, result)
		}));
		Done { id, out: out.ok() }
	}
}

/// Persistent planning threads (`stencil-gfx-plan-N`) taking [`Job`]s.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Workers {
	/// `None` once dropping (the threads then end).
	jobs:    Option<crossbeam_channel::Sender<Job>>,
	done:    crossbeam_channel::Receiver<Done>,
	threads: Vec<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Workers {
	/// Starts `min(available parallelism - 1, MAX_WORKERS)` threads, at
	/// least one. With none started, sending fails and jobs run on the
	/// caller's thread.
	fn spawn() -> Self {
		let n = std::thread::available_parallelism()
			.map_or(1, std::num::NonZero::get)
			.saturating_sub(1)
			.clamp(1, MAX_WORKERS);
		let (jobs, rx) = crossbeam_channel::unbounded::<Job>();
		let (tx, done) = crossbeam_channel::unbounded::<Done>();
		let mut threads = Vec::with_capacity(n);
		for i in 0..n {
			let (rx, tx) = (rx.clone(), tx.clone());
			let spawned = std::thread::Builder::new()
				.name(format!("stencil-gfx-plan-{i}"))
				.spawn(move || {
					for job in rx {
						if tx.send(job.run()).is_err() {
							break;
						}
					}
				});
			match spawned {
				Ok(thread) => threads.push(thread),
				Err(e) => {
					tracing::warn!(error = %e, "cannot start a planning thread");
					break;
				},
			}
		}
		tracing::debug!(threads = threads.len(), "planning threads started");
		Self { jobs: Some(jobs), done, threads }
	}

	/// Hands `job` to a thread; gives it back when none runs.
	fn send(&self, job: Job) -> Option<Job> {
		match &self.jobs {
			Some(jobs) => jobs
				.send(job)
				.err()
				.map(crossbeam_channel::SendError::into_inner),
			None => Some(job),
		}
	}

	/// The next finished job; `None` when every thread is gone.
	fn recv(&self) -> Option<Done> {
		self.done.recv().ok()
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Workers {
	fn drop(&mut self) {
		self.jobs = None;
		for thread in self.threads.drain(..) {
			if thread.join().is_err() {
				tracing::warn!("a planning thread panicked");
			}
		}
	}
}

// What crosses to the planning threads must be `Send` (and what they share
// `Sync`), without unsafe impls.
#[cfg(not(target_arch = "wasm32"))]
const _: fn() = || {
	const fn send<T: Send>() {}
	const fn sync<T: Sync>() {}
	send::<Job>();
	send::<Done>();
	send::<FragCanvas>();
	send::<Canvas>();
	sync::<Shared>();
	sync::<FragViews>();
	sync::<Fragment>();
	send::<Arc<Shared>>();
	send::<Arc<Fragment>>();
	send::<wgpu::CommandBuffer>();
};

#[cfg(test)]
mod tests {
	use glam::{Mat4, Vec3};

	use super::*;
	use crate::{GlyphImage, GlyphKey, Layer, Paint, Radii, Renderer};

	struct NoGlyphs;

	impl GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _: GlyphKey) -> Option<GlyphImage> {
			None
		}
	}

	fn fill(scene: &mut Scene, rect: Rect, color: Rgba) {
		scene.fill(rect, Radii::ZERO, &Paint::Solid(color));
	}

	/// A fragment's content: a rounded card, a stripe running past its
	/// right edge (clipped) and a translucent overlap.
	fn content(scene: &mut Scene) {
		scene.fill(
			Rect::new(2.0, 3.0, 30.0, 20.0),
			Radii::all(6.0),
			&Paint::Solid(Rgba::new(0.2, 0.4, 0.9, 1.0)),
		);
		fill(scene, Rect::new(20.0, 10.0, 40.0, 6.0), Rgba::new(0.9, 0.1, 0.1, 1.0));
		fill(scene, Rect::new(5.0, 5.0, 12.0, 12.0), Rgba::new(0.1, 0.8, 0.2, 0.5));
	}

	fn fragment(version: u64, id: FragmentId) -> Arc<Fragment> {
		let mut scene = Scene::new();
		content(&mut scene);
		if version > 1 {
			fill(&mut scene, Rect::new(0.0, 24.0, 8.0, 6.0), Rgba::WHITE);
		}
		Arc::new(Fragment { id, version, size: [40.0, 30.0], scene })
	}

	fn frame(renderer: &mut Renderer, gpu: &Gpu, scene: &Scene) -> crate::FrameTimings {
		renderer.render_offscreen(gpu, scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		renderer.frame_timings()
	}

	#[test]
	fn side_renders_leave_the_root_canvas_alone() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let mut scene = Scene::new();
		fill(&mut scene, Rect::new(4.0, 4.0, 20.0, 20.0), Rgba::WHITE);
		assert!(frame(&mut renderer, &gpu, &scene).full_redraw, "the first frame draws in full");
		assert!(!frame(&mut renderer, &gpu, &scene).full_redraw);
		let image = renderer.render_to_texture(&gpu, &scene, &mut NoGlyphs, 32, 16, 1.0, Rgba::BLACK);
		renderer.remove_image(image);
		let t = frame(&mut renderer, &gpu, &scene);
		assert!(!t.full_redraw, "a side render of another size keeps the window's frame");
		assert_eq!(t.created, 0, "and its target");
		assert_eq!((t.side_renders, t.side_created), (1, 1), "the side render made its own target");
		let image = renderer.render_to_texture(&gpu, &scene, &mut NoGlyphs, 32, 16, 1.0, Rgba::BLACK);
		renderer.remove_image(image);
		let t = frame(&mut renderer, &gpu, &scene);
		assert!(!t.full_redraw);
		assert_eq!((t.side_renders, t.side_created), (1, 0), "a repeated size reuses its target");
	}

	#[test]
	fn fragments_draw_like_their_inline_layer() {
		let gpu = Gpu::new().unwrap();
		let rect = Rect::new(10.0, 12.0, 40.0, 30.0);
		let backdrop = |scene: &mut Scene| {
			fill(scene, Rect::new(0.0, 0.0, 64.0, 64.0), Rgba::new(0.3, 0.3, 0.3, 1.0));
		};
		let mut referenced = Scene::new();
		backdrop(&mut referenced);
		referenced.fragment(rect, &fragment(1, FragmentId::next()));
		let mut inline = Scene::new();
		backdrop(&mut inline);
		let local = Rect::new(0.0, 0.0, 40.0, 30.0);
		let mut layer = Layer::new(local);
		layer.transform = Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0));
		inline.push_layer(layer);
		inline.push_clip(local, Radii::ZERO);
		content(&mut inline);
		inline.pop_clip();
		inline.pop_layer();
		let draw = |scene: &Scene| {
			Renderer::new(&gpu).render_to_image(&gpu, scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK)
		};
		let (a, b) = (draw(&referenced), draw(&inline));
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
		}
	}

	/// Four dirty fragment canvases with enough commands between them plan
	/// on the worker pool and draw like their content inlined.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn dirty_fragment_canvases_plan_on_workers_like_inline_content() {
		let gpu = Gpu::new().unwrap();
		let size = [40.0, 30.0];
		let dots = |scene: &mut Scene, o: [f32; 2]| {
			for i in 0..PARALLEL_CMDS / 2 {
				let (x, y) = ((i % 40) as f32, ((i / 40) % 30) as f32);
				let color = Rgba::new(x / 40.0, y / 30.0, 0.5, 0.8);
				fill(scene, Rect::new(o[0] + x, o[1] + y, 1.0, 1.0), color);
			}
		};
		let at = |i: usize| {
			Rect::new(4.0 + 46.0 * (i % 2) as f32, 4.0 + 34.0 * (i / 2) as f32, size[0], size[1])
		};
		let mut referenced = Scene::new();
		let mut inline = Scene::new();
		for i in 0..4 {
			let mut scene = Scene::new();
			dots(&mut scene, [0.0; 2]);
			let frag = Arc::new(Fragment { id: FragmentId::next(), version: 1, size, scene });
			referenced.fragment(at(i), &frag);
			let r = at(i);
			inline.push_clip(r, Radii::ZERO);
			dots(&mut inline, [r.x, r.y]);
			inline.pop_clip();
		}
		let mut renderer = Renderer::new(&gpu);
		let a = renderer.render_to_image(&gpu, &referenced, &mut NoGlyphs, 96, 72, 1.0, Rgba::BLACK);
		assert!(renderer.pool.is_some(), "the canvases planned on the workers");
		assert_eq!(renderer.frame_timings().canvases, 4);
		let b = Renderer::new(&gpu).render_to_image(
			&gpu,
			&inline,
			&mut NoGlyphs,
			96,
			72,
			1.0,
			Rgba::BLACK,
		);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 96, i / 96);
		}
	}

	#[test]
	fn unchanged_fragments_replan_nothing() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let id = FragmentId::next();
		let rect = Rect::new(8.0, 8.0, 40.0, 30.0);
		let mut scene = Scene::new();
		scene.fragment(rect, &fragment(1, id));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1);
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!((t.canvases, t.full_redraw), (0, false), "an unchanged version replans nothing");
		let mut scene = Scene::new();
		scene.fragment(rect, &fragment(2, id));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "a new version replans");
		// A reference that cannot show plans nothing and drops the canvas.
		let mut hidden = Scene::new();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 64.0, 64.0));
		layer.opacity = 0.0;
		hidden.push_layer(layer);
		hidden.fragment(rect, &fragment(3, id));
		hidden.pop_layer();
		hidden.fragment(Rect::new(500.0, 8.0, 40.0, 30.0), &fragment(3, id));
		assert_eq!(frame(&mut renderer, &gpu, &hidden).canvases, 0);
		assert!(renderer.fragments.get(id).is_none(), "an unshown fragment's canvas is dropped");
	}
}
