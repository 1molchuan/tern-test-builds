//! Per-target render state. A [`Canvas`] owns a persistent frame target with
//! its damage tiles, the per-frame arrays planning fills (instances, data,
//! uniforms, ops), its target pool, layer cache and backdrop results, and
//! encodes what it planned. The window draws the root canvas, every side
//! render a scratch canvas of its size, and every [`Fragment`] a canvas of its
//! own ([`Fragments`]), planned only when the fragment changed and kept warm
//! while no frame draws it, within a byte budget and an age
//! ([`Fragments::end_frame`]).
//! Scene traversal (`Canvas::plan`) lives in `plan.rs`.
//!
//! Threading. A frame starts with a serial prepass on the caller's thread
//! ([`Shared::begin_frame`], then [`Canvas::prepare`] for every canvas that
//! plans: content hashes and every glyph placed in the atlas through the
//! `GlyphSource`, both kept for a fragment recording planned again
//! unchanged, [`Canvas::prepare_recording`]). After it, planning reads the
//! shared state only
//! ([`Access::Read`]), except in canvases drawing SVG rasters or render
//! nodes, which upload while planning and so plan on the caller's thread with
//! [`Access::Write`]. Fragment canvases plan by dependency level, every
//! canvas after the canvases it draws ([`Schedule`]; one scheduled only
//! because those plan is dropped when they show nothing new,
//! [`Fragments::settle`]); each plans, uploads
//! (its own frame buffer and staging belt) and encodes. Each canvas has a
//! cost estimate (its last measured render, finishing its commands
//! included, else [`CMD_MS`] per command); when a level's read-only
//! canvases cost enough that handing some over ([`HANDOFF_MS`] each) ends
//! the level sooner ([`offload`]), those go to the renderer's dedicated
//! interactive planning threads ([`Planners`], parked on a condvar between
//! jobs), each encoding into a command buffer of its own, while the
//! caller renders the rest and then takes back the jobs no planning thread
//! started ([`Batch`]); otherwise, and always on wasm32, canvases
//! render in turn on the caller's thread. Canvases rendered on the caller's
//! thread record into one shared command encoder, which the root (or
//! scratch) canvas then continues ([`Rendered::encoder`]), so a frame
//! without workers finishes one command buffer of passes; it is finished
//! early only before a level's worker buffers, which must follow the levels
//! below in submission, and, once every level rendered, when it holds
//! [`EARLY_PASSES`] render passes or more: the renderer's courier thread
//! ([`Courier`]) then finishes it (wgpu replays every recorded pass into
//! the backend at finish, the bulk of a frame's submission cost) while the
//! caller plans and records the root canvas into an encoder of its own
//! ([`Fragments::finish_early`]); not for a frame presented as it is drawn,
//! whose passes and final pass go out in one command buffer. The courier
//! also submits the passes of a window frame whose final pass waits for a
//! drawable ([`Fragments::submit_ahead`]) and, on Android and macOS, the
//! whole window frame including its final pass, then presents its drawable
//! ([`Fragments::show_ahead`]); nothing that must follow them in
//! submission happens before [`Fragments::land`]. Their frame-data copies
//! (the root's too) go to one
//! more encoder submitted first ([`Rendered::uploads`]), so they run in one
//! transfer section rather than each splitting the passes; a fragment
//! canvas whose plan encodes nothing uploads nothing. On unified memory
//! ([`Shared::direct`]) a plan writes its arrays straight into a mapped
//! frame buffer instead, one of a few per canvas, mapped again once the
//! frame was submitted: those uploads record no copies. Planning jobs own
//! what they touch: the canvas (moved in and back), the recording (`Arc`), the
//! shared state and the published fragment targets (`Arc`s they drop
//! before reporting, so the caller then has the shared state to itself
//! again). The root (or scratch) canvas plans last on the caller's thread
//! and the frame submits every command buffer at once, in children-first
//! order, the shared encoder's last (which a window frame's final pass into
//! its drawable joins, [`crate::Renderer::present`]). Canvases share nothing
//! mutable while planning but the [`Recycler`] (below), whose targets every use
//! clears, so the output does not depend on which thread planned what.
//!
//! Targets. Each canvas plans with its own pool of [`bucket`]-sized
//! targets (`Tex::Pool` slots, layer cache rasters, backdrop atlases and
//! its frame target, whose bucket holds the used extent so a small resize
//! allocates nothing). A pool miss takes from the renderer-wide
//! [`Recycler`] before creating a texture; the recycler is fed only between
//! frames, after the frame's work was submitted: pool targets idle for
//! [`POOL_FRAMES`], frame targets a canvas outgrew and every target of a
//! dropped canvas. So free textures move between canvases, and none is
//! handed to another canvas while an operation of its frame may name it.
//!
//! Hoisting. A window frame need not composite its top-level fragments at
//! all: where its scene, from its first reference on, only clips and
//! references, the frame's final pass into its drawable (copying the
//! frame's canvas, or drawing it there) draws their canvases over the
//! frame's own ([`Hoisting`], [`Piece`]), or over its clear when that canvas
//! drew nothing ([`Canvas::blank`]), and fragments that only place other
//! fragments need no canvas.
//!
//! Windows. A fragment canvas rasters only the part of its recording that
//! shows ([`window_of`]), never its full extent: the frame target holds a
//! window of the full raster, on whole damage tiles from its top-left and
//! [`WINDOW_MARGIN`] past what the frame's references show of it (their
//! clips' bounds, mapped into the fragment, [`crate::plan::fragment_refs`]),
//! and the canvas plans its recording with the window's top-left as its
//! root surface's origin, so everything outside is culled. The window stays
//! while it holds what shows and is not far larger, so a reference scrolled
//! by less than the margin plans nothing; a window that moves (or shrinks)
//! at the same raster scale keeps what it still holds (scroll reuse,
//! [`Canvas::ensure_frame`]): a target of the same size class is cleared,
//! the shared texels are copied over and the tile hashes carried along
//! ([`moved_tiles`]), so only the newly shown tiles redraw; when those are
//! most of the window it redraws whole instead and copies nothing
//! ([`crate::damage::whole_if_most`]). The texture is
//! sized for the window the references' clips allow ([`Window::cap`]), so a
//! moving window allocates nothing. Parents composite the window where it
//! lies ([`Published::at`]). Side renders (captures, thumbnails) share the
//! canvases and plan them for what they show: a reference wholly inside a
//! capture gets the whole fragment.

use std::{
	collections::VecDeque,
	ops::Range,
	sync::{
		Arc, Weak,
		atomic::{AtomicBool, Ordering},
	},
	time::Duration,
};

use parking_lot::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::{Condvar, MutexGuard};
use rustc_hash::{FxHashMap, FxHashSet};
use stencil_color::Rgba;
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::Qos;
use web_time::Instant;

use crate::{
	Gpu, Rect, RenderOptions,
	atlas::PageSet,
	belt::Belt,
	gpu_types::{Comp, FParams, Globals, Prim, fmode},
	memory::{CanvasMemory, FragmentMemory},
	renderer::{
		BackdropAtlas, BackdropEntry, CacheEntry, Draw, Op, Pipe, Raster, SLOT, Shared, SharedRef,
		TARGET_FORMAT, Target, Tex, create_target, shared_mut,
	},
	scene::{Cmd, Fragment, FragmentId, GlyphSource, ImageId, Scene},
	timing::Stamp,
};

/// Most fragment levels below a scene that are planned (deeper references
/// draw nothing).
const MAX_DEPTH: usize = 16;
/// Estimated render cost (ms) per scene command of a canvas without a
/// measured render to go by (never rendered, or redrawing in full).
#[cfg(not(target_arch = "wasm32"))]
const CMD_MS: f64 = 0.001;
/// Cost (ms) of handing a canvas to a planning job and taking it back
/// (queueing, moving the canvas, a command encoder and buffer of its own
/// with its own finish and submission, the caller's encoder cut early): a
/// canvas cheaper than it never leaves the caller's thread. Waking a
/// planning thread is not in it: the caller runs the jobs none started in
/// time.
#[cfg(not(target_arch = "wasm32"))]
const HANDOFF_MS: f64 = 0.25;
/// Render passes the fragment canvases of a frame must have recorded on the
/// caller's thread for their encoder to be finished on the courier thread
/// ([`Fragments::finish_early`]): finishing fewer costs the caller less
/// than waking the courier and a command buffer more to submit.
#[cfg(not(target_arch = "wasm32"))]
const EARLY_PASSES: u32 = 2;

/// How planning reaches the shared state.
pub enum Access<'a> {
	/// Read-only: any thread.
	Read(&'a Shared),
	/// With write access, on the caller's thread: SVG rasters and render
	/// nodes upload while planning.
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
	/// Texel of the recording's full raster (at `scale`) at the target's
	/// top-left: the target holds the window `px` texels from it
	/// ([`window_of`]), so local px `at / scale` is its texel 0.
	pub(crate) at:         [u32; 2],
	/// Used extent of the target (what the plan drew), device px.
	pub(crate) px:         [u32; 2],
	/// Texture size of the target (its capacity, at least `px`): sampling
	/// it in normalized coordinates scales by `px / dims`. Texels past `px`
	/// are transparent.
	pub(crate) dims:       [u32; 2],
	/// Bumped by every plan that changed its pixels.
	pub(crate) generation: u64,
	/// Per damage tile of the target: hash of what it shows.
	pub(crate) tiles:      Vec<u64>,
	/// The target's sampling bind group.
	pub(crate) bind:       wgpu::BindGroup,
	/// The canvas's plan drew nothing ([`Canvas::blank`]): the target is
	/// transparent throughout, so compositing it changes no pixel.
	pub(crate) blank:      bool,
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

	/// [`Self::get`] as the canvas shares it: the present pass keeps it to
	/// composite the canvas itself ([`Piece`]).
	pub(crate) fn shared(&self, id: FragmentId) -> Option<&Arc<Published>> {
		self.0.get(&id)
	}
}

/// Who composites the fragments a frame's scene references at its top level.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Compose {
	/// The frame's own canvas, always: a side render's, whose target is the
	/// result.
	Canvas,
	/// The pass that copies the frame's canvas into its drawable, when the
	/// scene allows ([`Schedule::pieces`]): a window frame's.
	Present,
	/// As [`Self::Present`], the frame's canvas drawing its final pass
	/// straight into the drawable at device px `origin` when nothing reads
	/// its frame.
	Drawable { origin: [u32; 2] },
}

impl Compose {
	/// Whether the window frame's final pass may draw the scene's top-level
	/// fragments itself ([`Fragments::schedule`]).
	const fn hoists(self) -> bool {
		!matches!(self, Self::Canvas)
	}
}

/// A fragment canvas the present pass draws 1:1 over the frame's own canvas
/// instead of that canvas compositing it ([`Fragments::schedule`] with
/// [`Compose::hoists`]), in device px of the frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
	/// The fragment whose canvas is drawn.
	pub(crate) id:   FragmentId,
	/// Where the fragment's local origin lands.
	pub(crate) at:   [i32; 2],
	/// What it is clipped to (`[x0, y0, x1, y1]`): the clips around its
	/// references and the boxes of the fragments it was hoisted out of,
	/// within the frame.
	pub(crate) clip: [i32; 4],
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

/// Region capacities of a canvas's first frame buffer, by [`Region`].
const FIRST_CAPS: [u64; 5] = [
	16 * SLOT,
	32 * SLOT,
	(64 * size_of::<Comp>() as u64).next_power_of_two(),
	4096 * 16,
	(1024 * size_of::<Prim>() as u64).next_power_of_two(),
];

/// One GPU buffer holding a frame's per-frame arrays in fixed regions
/// ([`Region`]), so a frame uploads them with a single staged copy, or
/// writes them in place ([`Shared::direct`]). Each region's capacity is a
/// power of two of at least [`SLOT`] bytes (keeping every region offset
/// aligned for uniform and storage bindings); a region outgrowing it
/// replaces the buffer.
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
	/// Buffers of `caps` for `sh`'s upload path: copied into, or (direct)
	/// mapped for writing from the start.
	fn new(device: &wgpu::Device, sh: &Shared, caps: [u64; 5]) -> Self {
		let usage = if sh.direct {
			wgpu::BufferUsages::MAP_WRITE
		} else {
			wgpu::BufferUsages::COPY_DST
		};
		let create = |size| {
			device.create_buffer(&wgpu::BufferDescriptor {
				label: Some("stencil frame data"),
				size,
				usage: usage | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::UNIFORM,
				mapped_at_creation: sh.direct,
			})
		};
		let raws = if sh.split {
			caps.iter().map(|&cap| create(cap)).collect()
		} else {
			vec![create(caps.iter().sum())]
		};
		Self { raws, caps, split: sh.split }
	}

	/// Whether every region holds `sizes` bytes.
	fn holds(&self, sizes: [u64; 5]) -> bool {
		sizes.iter().zip(&self.caps).all(|(s, c)| s <= c)
	}

	/// Region capacities holding `sizes` bytes, at least `caps`.
	fn grown(caps: [u64; 5], sizes: [u64; 5]) -> [u64; 5] {
		std::array::from_fn(|i| caps[i].max(sizes[i].next_power_of_two()))
	}

	/// Bytes of its buffers.
	fn bytes(&self) -> u64 {
		self.raws.iter().map(wgpu::Buffer::size).sum()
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
	let paths = sh.path_store.buffer();
	let entries = [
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
		wgpu::BindGroupEntry {
			binding:  7,
			resource: paths.map_or_else(
				|| buf.binding(Region::Data, None),
				wgpu::Buffer::as_entire_binding,
			),
		},
	];
	device.create_bind_group(&wgpu::BindGroupDescriptor {
		label:   Some("stencil main"),
		layout:  &sh.pipes.main_g0,
		entries: &entries[..7 + usize::from(paths.is_some())],
	})
}

/// A [`FrameBuf`] with the bind groups reading it.
#[derive(Debug)]
struct FrameData {
	buf:     FrameBuf,
	main:    wgpu::BindGroup,
	filter:  wgpu::BindGroup,
	/// The atlas texture count ([`crate::atlas::Atlas::textures`]) the
	/// glyph views of `main` are of.
	atlas:   u64,
	/// Renderer-wide path buffer bound by `main`.
	paths:   u64,
	/// Mapped for writing (direct uploads): no submission reads it.
	mapped:  Arc<AtomicBool>,
	/// Written and unmapped for this frame's passes, to be mapped again once
	/// they were submitted ([`Canvas::age_pool`]).
	written: bool,
}

impl FrameData {
	fn new(device: &wgpu::Device, sh: &Shared, caps: [u64; 5]) -> Self {
		let buf = FrameBuf::new(device, sh, caps);
		Self {
			main: make_main_bind(device, sh, &buf),
			filter: make_filter_bind(device, sh, &buf),
			atlas: sh.atlas.textures(),
			paths: sh.path_store.epoch(),
			mapped: Arc::new(AtomicBool::new(sh.direct)),
			written: false,
			buf,
		}
	}

	/// After the submissions reading what was written: maps it again for the
	/// next write, which it is free for once the GPU is done with them.
	fn remap(&mut self) {
		if !std::mem::take(&mut self.written) {
			return;
		}
		let mapped = Arc::clone(&self.mapped);
		self.buf.raws[0]
			.slice(..)
			.map_async(wgpu::MapMode::Write, move |done| {
				// A buffer that failed to map (a lost device) stays taken.
				if done.is_ok() {
					mapped.store(true, Ordering::Release);
				}
			});
	}

	/// Points a newly uploaded plan at the current atlas and path store.
	/// A replay retaining the old frame data keeps its original bind group.
	fn follow_atlas(&mut self, device: &wgpu::Device, sh: &Shared) {
		if self.atlas != sh.atlas.textures() || self.paths != sh.path_store.epoch() {
			self.main = make_main_bind(device, sh, &self.buf);
			self.atlas = sh.atlas.textures();
			self.paths = sh.path_store.epoch();
		}
	}

	/// Free for a direct write.
	fn free(&self) -> bool {
		self.mapped.load(Ordering::Acquire)
	}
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
	/// Texel bytes of its samples.
	bytes: u64,
	/// The target whose pixels its samples hold (the last pass into it
	/// resolved them there), if they still match it.
	holds: Option<Tex>,
	/// Last frame that drew into it.
	used:  u64,
}

/// State [`Canvas::draw_list`] set in a render pass so far: it persists for
/// the whole pass, so draws repeating it skip the call (wgpu validates and
/// tracks every call).
#[derive(Debug, Default)]
struct Bound {
	pipe:    Option<Pipe>,
	tex:     Option<Tex>,
	scissor: Option<[u32; 4]>,
	/// Where content-local scissors land in the attachment.
	origin:  [u32; 2],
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
	pub px:       [u32; 2],
	/// Texels per logical px of the frame target.
	pub scale:    f32,
	/// The frame's device scale (layer densities never fall far below it).
	pub device:   f32,
	/// Color the frame target is cleared to.
	pub clear:    Rgba,
	/// Logical rect the recording is clipped to (a fragment's `[0, 0, size]`).
	pub clip:     Option<Rect>,
	/// The window of its recording's full raster a fragment canvas's frame
	/// target holds (`px` texels of it); `None` for a frame whose target
	/// starts at logical `(0, 0)` (the window's, a side render's).
	pub window:   Option<Window>,
	/// Where this plan can draw directly to a fresh drawable, in device px.
	pub drawable: Option<[u32; 2]>,
}

impl View {
	/// The size class of the plan's frame texture, even before it is allocated.
	pub(crate) fn frame_dims(self, max_dim: u32) -> [u32; 2] {
		let [w, h] = self.px;
		let [cw, ch] = self.window.map_or(self.px, |v| v.cap);
		[bucket(max_dim, w.max(cw)), bucket(max_dim, h.max(ch))]
	}
}

/// Where a fragment canvas's frame target lies in its recording's full
/// raster ([`window_of`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Window {
	/// Texel of the full raster at the target's top-left: whole damage
	/// tiles ([`crate::damage::TILE`]) from the raster's, so windows of one
	/// raster share their tile grid.
	pub at:  [u32; 2],
	/// Least texture size of the target: the largest window the
	/// references' clips allow, so a window moving under them keeps its
	/// texture's size class.
	pub cap: [u32; 2],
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
	/// The persistent frame, unless this plan draws directly to the drawable.
	pub(crate) frame_target: Option<Target>,
	/// Extent, scale and clear color of the last plan, for damage tracking.
	frame_key: [u32; 4],
	/// Size class of the frame target; available to planning before it is
	/// allocated.
	pub(crate) frame_dims: [u32; 2],
	/// Where this plan's final pass lands in the drawable it draws straight
	/// into (device px); `None` while the frame is a retained target.
	pub(crate) drawable: Option<[u32; 2]>,
	/// Frame targets replaced this frame: a parent may still sample one
	/// through what this canvas published before, so they reach the
	/// recycler only once the frame ends ([`Self::end_frame`]).
	retired: Vec<Target>,
	/// Texel of the full raster at the frame target's top-left ([`Window`];
	/// `[0, 0]` without one).
	frame_at: [u32; 2],
	/// This plan's copy of what a moved window still holds
	/// ([`Self::ensure_frame`]), encoded before its passes.
	shift: Option<Shift>,
	/// Per damage tile of the persistent frame: hash of what it shows.
	pub(crate) tiles: Vec<u64>,
	pub(crate) tile_scratch: Vec<u64>,
	pub(crate) damage_scratch: crate::damage::DamageScratch,
	pub(crate) rect_scratch: Vec<[u32; 4]>,
	/// Destination bounds of fragment tiles, kept while their placement holds.
	pub(crate) fragment_tiles: crate::plan::FragmentTiles,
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
	/// The layers this plan looked up in the raster cache, by the index of
	/// their command: their content and whether no raster of it was there
	/// (`Canvas::plan_layer`).
	pub(crate) layers: FxHashMap<usize, (u64, bool)>,
	/// The previous plan's `layers`: one that found no raster then and holds
	/// other content now draws without a raster.
	pub(crate) prev_layers: FxHashMap<usize, (u64, bool)>,
	pub(crate) comps: Vec<Comp>,
	pub(crate) data: Vec<[f32; 4]>,
	pub(crate) globals: Vec<Globals>,
	pub(crate) fparams: Vec<FParams>,
	pub(crate) ops: Vec<Op>,
	/// Path tile bins of recent plans, reused by paths drawn again, and the
	/// scratch preparing new ones.
	pub(crate) path_tiles: crate::path::TileCache,
	/// Two-row headers for the path placements prepared in the shared store.
	pub(crate) path_memo: crate::path::PathMemo,
	/// Targets by `Tex::Pool` index (`None`: taken out this frame). Free
	/// ones idle for [`POOL_FRAMES`] move to the [`Recycler`].
	pub(crate) pool: Vec<Option<Target>>,
	pub(crate) cache: FxHashMap<u64, CacheEntry>,
	/// Cached backdrop-filter results by input key.
	pub(crate) backdrops: FxHashMap<u64, BackdropEntry>,
	/// Textures holding backdrop-filter results, by id (`Tex::Backdrop`).
	pub(crate) backdrop_atlases: FxHashMap<u64, BackdropAtlas>,
	/// Next backdrop atlas id.
	pub(crate) next_atlas: u64,
	#[cfg(feature = "custom-gpu")]
	device: wgpu::Device,
	/// Reused, mapped staging memory for each plan's buffer uploads, let go
	/// of [`POOL_FRAMES`] after the last ([`Self::age_pool`]). Unused with
	/// direct uploads ([`Shared::direct`]).
	belt: Belt,
	/// Frame of the last upload.
	uploaded: u64,
	/// Buffers of the plans' instances, data and uniforms on the GPU: one,
	/// filled through `belt`, or with direct uploads one per plan the GPU
	/// may still read, each written while mapped. Starts empty; grown buffers
	/// are released [`POOL_FRAMES`] after the last upload.
	bufs: Vec<FrameData>,
	/// The one of `bufs` the last upload wrote, which its passes read.
	current: usize,
	/// Multisampled stand-ins of pass targets (MSAA on).
	shadows: Vec<Shadow>,
	/// Per op of `ops`: how an MSAA pass runs (`None` single-sample).
	msaa_ops: Vec<Option<Msaa>>,
	/// Filter params copying a target into its shadow.
	copy_params: u32,
	/// Filter params of the plan's damage clear (the clear color).
	pub(crate) clear_params: u32,
	/// SVG noise renders planned this plan, encoded before `ops`.
	pub(crate) turbulence_passes: Vec<crate::turbulence_render::TurbulencePass>,
	/// External render node renders planned this plan, encoded before `ops`.
	#[cfg(feature = "custom-gpu")]
	pub(crate) node_passes: Vec<crate::node::NodePass>,
	/// Counters of the last plan (and, for the root, the frame's phases).
	pub(crate) timings: crate::FrameTimings,
	/// Glyph lookups of this plan that found no atlas room.
	pub(crate) missing: u64,
	/// Glyph commands (by content hash) the last prepass placed in full:
	/// the atlas epoch then and their pages.
	glyph_cmds: FxHashMap<u64, (u64, PageSet)>,
	/// The map `glyph_cmds` was before the last prepass, emptied: kept for
	/// its allocation.
	glyph_scratch: FxHashMap<u64, (u64, PageSet)>,
	/// What the last prepass derived from a fragment recording, reused
	/// while the same recording plans again ([`Self::prepare_recording`]).
	prepared: Option<Prepared>,
	/// What replaying the last plan takes ([`Self::replay_plan`]).
	pub(crate) replay: crate::plan::Replay,
	/// The top-level leaves the last plan drew, which a partial plan of the
	/// same view defers ([`crate::plan::Leaves`]).
	pub(crate) leaves: crate::plan::Leaves,
	/// The frame buffer holds the last staged upload whole (staged uploads
	/// only: nothing else writes it until the next).
	held: bool,
}

/// What a fragment canvas's moved window keeps of the one before
/// ([`Canvas::ensure_frame`]): the texels both hold, `extent` of them,
/// copied from `src` in the retired target (`Canvas::retired[from]`) to
/// `dst` in the new one, which is first cleared to transparent.
#[derive(Copy, Clone, Debug)]
struct Shift {
	from:   usize,
	src:    [u32; 2],
	dst:    [u32; 2],
	extent: [u32; 2],
}

/// What a prepass derived from a fragment recording, which the next
/// prepass of the same recording reuses instead of walking it again: an
/// `Arc<Fragment>` never changes (the nested recordings it references
/// included), so its content hashes hold while what they read besides it
/// (the images' contents, `key`) holds, and its glyphs stay placed while
/// the atlas epoch holds.
#[derive(Debug)]
struct Prepared {
	/// The recording, compared by address (holding the [`Weak`] keeps the
	/// address from being reused).
	recording: Weak<Fragment>,
	/// What the content hashes read besides the recording when computed.
	key:       u64,
	/// The recording draws SVG rasters or render nodes.
	uploads:   bool,
	/// The atlas epoch under which every glyph command of the recording was
	/// placed in full, and the pages they use; `None` when one was not (a
	/// later prepass looks its glyphs up again).
	glyphs:    Option<(u64, PageSet)>,
}

/// Whether `weak` is a handle to `arc`'s allocation.
fn same_recording(weak: &Weak<Fragment>, arc: &Arc<Fragment>) -> bool {
	std::ptr::eq(weak.as_ptr(), Arc::as_ptr(arc))
}

/// Places every glyph `scene` draws in the atlas (rasterizing misses
/// through `glyphs`), so planning only reads it. The placement keys name
/// only glyph identities. A run in `prev` under the current atlas epoch
/// only marks its pages used. Records in `out` (not cleared) every glyph
/// run placed in full: the epoch then and its
/// pages. Returns whether the scene draws SVG rasters or render nodes,
/// and, when every glyph command was placed in full under one atlas
/// epoch, that epoch and the pages they use.
fn place_glyphs(
	sh: &mut Shared,
	gpu: &Gpu,
	scene: &Scene,
	prev: &FxHashMap<u64, (u64, PageSet)>,
	out: &mut FxHashMap<u64, (u64, PageSet)>,
	glyphs: &mut dyn GlyphSource,
) -> (bool, Option<(u64, PageSet)>) {
	let frame = sh.frame;
	let start = sh.atlas.epoch();
	let mut whole: Option<PageSet> = Some(0);
	for (hash, run) in scene.glyph_runs() {
		let epoch = sh.atlas.epoch();
		let valid = |entry: &&(u64, PageSet)| entry.0 == epoch;
		if let Some(&(_, pages)) = out
			.get(&hash)
			.filter(valid)
			.or_else(|| prev.get(&hash).filter(valid))
		{
			sh.atlas.touch(pages, frame);
			out.insert(hash, (epoch, pages));
			whole = whole.map(|w| w | pages);
			continue;
		}
		let unplaced = sh.atlas.unplaced();
		let mut pages = Some(0);
		for g in run {
			if let Some(slot) = sh.atlas.get(gpu, glyphs, g.key, frame) {
				pages = pages.zip(slot.page_set()).map(|(a, b)| a | b);
			}
		}
		// A glyph without room is looked up again next frame.
		if let Some(pages) = pages
			&& sh.atlas.unplaced() == unplaced
		{
			out.insert(hash, (sh.atlas.epoch(), pages));
			whole = whole.map(|w| w | pages);
		} else {
			whole = None;
		}
	}
	// A new epoch mid-walk may have moved glyphs placed before it.
	let whole = whole
		.filter(|_| sh.atlas.epoch() == start)
		.map(|pages| (start, pages));
	(scene.needs_gpu_writes(), whole)
}

/// Pooled texture extent for a requested extent (64 px buckets), at most
/// `max_dim`.
fn bucket(max_dim: u32, v: u32) -> u32 {
	(v.max(1).div_ceil(64) * 64)
		.min(max_dim)
		.max(v.min(max_dim))
}

/// Window or side-render frames a free pool target stays with its canvas
/// after its last use (or after a cache, atlas or frame gave it back)
/// before moving to the [`Recycler`]; also how long an unused multisampled
/// shadow is kept.
const POOL_FRAMES: u64 = 120;
/// Most texel bytes of free targets the [`Recycler`] keeps (the oldest
/// arrivals are dropped beyond it).
const RECYCLE_BYTES: u64 = 64 << 20;
/// Frames a target stays in the [`Recycler`] at most.
const RECYCLE_FRAMES: u64 = 1200;

/// Whether target `t` can serve a `bw x bh` bucket: it is of that size
/// class, the texture a miss would create. Pixels sampled from a target
/// depend on its extent (normalized coordinates round by it), so serving
/// a larger one would make what a canvas draws depend on which targets its
/// pool, or another canvas's through the [`Recycler`], happened to hold;
/// content of a new size within its bucket still reuses its target.
const fn fits(t: &Target, bw: u32, bh: u32) -> bool {
	t.w == bw && t.h == bh
}

/// Free render targets any canvas of a renderer can take
/// ([`Shared::recycler`]) when its own pool has none that fits: the targets
/// a pool let go after [`POOL_FRAMES`] idle frames, the frame targets a
/// canvas outgrew and every target of a dropped canvas. Targets arrive
/// only between frames ([`Canvas::end_frame`], [`Canvas::age_pool`],
/// [`Canvas::recycle_into`]), after their frame's work was submitted, so no
/// operation planned later can still name them in their old canvas; they
/// leave on a canvas's pool miss (planning threads included, hence the
/// lock, which nothing else takes while canvases plan), each to one canvas.
/// Every target is a [`TARGET_FORMAT`] texture of a [`bucket`] size, so a
/// size class is its extent and a take hands out one that [`fits`].
/// At most [`RECYCLE_BYTES`] stay, each at most [`RECYCLE_FRAMES`].
#[derive(Debug, Default)]
pub struct Recycler(Mutex<Recycled>);

/// The [`Recycler`]'s targets.
#[derive(Debug, Default)]
struct Recycled {
	/// Free targets with the frame each arrived in, oldest first.
	free:  VecDeque<(Target, u64)>,
	/// Texel bytes of `free`.
	bytes: u64,
	/// The frame [`Recycler::age`] last advanced to: arrivals carry it.
	now:   u64,
}

impl Recycler {
	/// Takes the latest arrival that [`fits`] a `bw x bh` bucket.
	fn take(&self, bw: u32, bh: u32) -> Option<Target> {
		let mut r = self.0.lock();
		let i = r.free.iter().rposition(|(t, _)| fits(t, bw, bh))?;
		let (t, _) = r.free.remove(i)?;
		r.bytes -= t.bytes();
		drop(r);
		Some(t)
	}

	/// Keeps `targets` for any canvas to take, dropping the oldest arrivals
	/// beyond [`RECYCLE_BYTES`]. Only between frames: nothing planned may
	/// still name them.
	fn put(&self, targets: impl IntoIterator<Item = Target>) {
		let mut targets = targets.into_iter().peekable();
		if targets.peek().is_none() {
			return;
		}
		let mut r = self.0.lock();
		let now = r.now;
		for mut t in targets {
			t.busy = false;
			r.bytes += t.bytes();
			r.free.push_back((t, now));
		}
		while r.bytes > RECYCLE_BYTES {
			let Some((old, _)) = r.free.pop_front() else {
				break;
			};
			r.bytes -= old.bytes();
		}
	}

	/// Advances to `frame` (once per frame, between frames), dropping the
	/// targets kept [`RECYCLE_FRAMES`] or more.
	pub(crate) fn age(&self, frame: u64) {
		let mut r = self.0.lock();
		r.now = frame;
		while let Some((old, _)) = r
			.free
			.pop_front_if(|(_, since)| frame.saturating_sub(*since) >= RECYCLE_FRAMES)
		{
			r.bytes -= old.bytes();
		}
	}

	/// Texel bytes of the free targets kept.
	pub(crate) fn bytes(&self) -> u64 {
		self.0.lock().bytes
	}

	/// Free targets kept.
	#[cfg(test)]
	fn len(&self) -> usize {
		self.0.lock().free.len()
	}
}

impl Canvas {
	/// A canvas with nothing drawn and no frame-data buffer yet.
	pub(crate) fn new(device: &wgpu::Device) -> Self {
		Self {
			frame_target: None,
			frame_key: [0; 4],
			frame_dims: [0; 2],
			drawable: None,
			retired: Vec::new(),
			frame_at: [0; 2],
			shift: None,
			tiles: Vec::new(),
			tile_scratch: Vec::new(),
			damage_scratch: crate::damage::DamageScratch::default(),
			rect_scratch: Vec::new(),
			fragment_tiles: crate::plan::FragmentTiles::default(),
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
			layers: FxHashMap::default(),
			prev_layers: FxHashMap::default(),
			comps: Vec::new(),
			data: Vec::new(),
			globals: Vec::new(),
			fparams: Vec::new(),
			ops: Vec::new(),
			path_tiles: crate::path::TileCache::default(),
			path_memo: crate::path::PathMemo::default(),
			pool: Vec::new(),
			cache: FxHashMap::default(),
			backdrops: FxHashMap::default(),
			backdrop_atlases: FxHashMap::default(),
			next_atlas: 0,
			#[cfg(feature = "custom-gpu")]
			device: device.clone(),
			belt: Belt::new(device.clone()),
			uploaded: 0,
			bufs: Vec::new(),
			current: 0,
			shadows: Vec::new(),
			msaa_ops: Vec::new(),
			copy_params: 0,
			clear_params: 0,
			turbulence_passes: Vec::new(),
			#[cfg(feature = "custom-gpu")]
			node_passes: Vec::new(),
			timings: crate::FrameTimings::default(),
			missing: 0,
			glyph_cmds: FxHashMap::default(),
			glyph_scratch: FxHashMap::default(),
			prepared: None,
			replay: crate::plan::Replay::default(),
			leaves: crate::plan::Leaves::default(),
			held: false,
		}
	}

	/// The serial prepass of a canvas about to plan `scene`, a scene without
	/// an identity to reuse a prepass by (the window's or a side render's):
	/// computes the scene's content hashes and places every glyph it draws
	/// in the atlas ([`Self::place_glyphs`]), so planning only reads the
	/// atlas. Returns whether the scene draws SVG rasters or render nodes,
	/// which upload while planning (the canvas then plans on the
	/// caller's thread).
	pub(crate) fn prepare(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
	) -> bool {
		let _span = tracing::trace_span!("prepare", commands = scene.cmds.len()).entered();
		self.prepared = None;
		self.hashes.compute(scene, &sh.images, &sh.slots);
		self.place_glyphs(sh, gpu, scene, glyphs).0
	}

	/// Places the paths of `scene` at the canvas's base raster scale. A
	/// nested raster whose scale differs first uses inline rows.
	pub(crate) fn prepare_paths(&mut self, sh: &mut Shared, gpu: &Gpu, scene: &Scene, scale: f32) {
		self.path_memo.prepare(&mut sh.path_store, &gpu.queue, scene, scale);
	}

	/// [`Self::prepare`] of fragment `recording`, `key` hashing what its
	/// content hashes read besides it (the contents of the images it draws,
	/// [`FragCanvas::deps`]). When the last prepass had the same
	/// recording ([`Prepared`]) it keeps the content hashes while `key` is
	/// unchanged, and when it placed every glyph in full under the current
	/// atlas epoch it only marks their pages used: an unchanged recording
	/// planned again (a new raster scale, a fragment it draws replanned) is
	/// not walked again.
	pub(crate) fn prepare_recording(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		recording: &Arc<Fragment>,
		key: u64,
		glyphs: &mut dyn GlyphSource,
	) -> bool {
		let scene = &recording.scene;
		let same = self
			.prepared
			.take()
			.filter(|p| same_recording(&p.recording, recording));
		let _span =
			tracing::trace_span!("prepare", commands = scene.cmds.len(), reused = same.is_some())
				.entered();
		let Some(mut p) = same else {
			self.hashes.compute(scene, &sh.images, &sh.slots);
			let (uploads, placed) = self.place_glyphs(sh, gpu, scene, glyphs);
			self.prepared =
				Some(Prepared { recording: Arc::downgrade(recording), key, uploads, glyphs: placed });
			return uploads;
		};
		// An image rewritten in place: the hashes that name it change.
		if p.key != key {
			self.hashes.compute(scene, &sh.images, &sh.slots);
			p.key = key;
		}
		match p.glyphs {
			Some((epoch, pages)) if epoch == sh.atlas.epoch() => sh.atlas.touch(pages, sh.frame),
			_ => p.glyphs = self.place_glyphs(sh, gpu, scene, glyphs).1,
		}
		let uploads = p.uploads;
		self.prepared = Some(p);
		uploads
	}

	/// [`place_glyphs`] of `scene`, using the runs placed by the last prepass
	/// ([`Self::glyph_cmds`], refilled).
	fn place_glyphs(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
	) -> (bool, Option<(u64, PageSet)>) {
		let mut prev = std::mem::take(&mut self.glyph_scratch);
		std::mem::swap(&mut prev, &mut self.glyph_cmds);
		self.glyph_cmds.clear();
		let out = place_glyphs(sh, gpu, scene, &prev, &mut self.glyph_cmds, glyphs);
		prev.clear();
		self.glyph_scratch = prev;
		out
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

	/// Makes the persistent frame hold a `size` frame and marks it for a
	/// full redraw when its size, scale or clear color changed. The frame
	/// target is the size's bucket ([`bucket`]): it stays while the size
	/// stays in its bucket ([`fits`]), so a small resize allocates nothing;
	/// else a fitting target comes from the pool or the recycler
	/// ([`Self::take_target`]) and the old one is retired until the frame
	/// ends. Everything reading the frame keeps to the used `size` (damage
	/// tiles, passes, the present blit, captures; [`Published::dims`] for
	/// parents).
	///
	/// A fragment canvas's frame holds a `window` of its full raster: its
	/// texture is sized for at least [`Window::cap`], and a window that
	/// moves or resizes at the same scale and clear color, with the last
	/// plan's tiles intact, keeps the pixels it still holds instead of
	/// redrawing in full. Grown in place (same origin and texture), texels
	/// past the old extent are transparent already; otherwise it takes a
	/// new target, cleared and given the shared texels when encoded
	/// ([`Shift`]; the old target is retired). Either way the tile hashes
	/// carry over where the old window held all of a tile ([`moved_tiles`]),
	/// so the damage that follows redraws only the rest.
	pub(crate) fn ensure_frame(&mut self, sh: &Shared, device: &wgpu::Device, view: View) {
		self.shift = None;
		self.drawable = view.drawable;
		let View { px: [w, h], scale, clear, window, .. } = view;
		let key = [w, h, scale.to_bits(), crate::damage::hash_of(&clear) as u32];
		let prev = std::mem::replace(&mut self.frame_key, key);
		if view.drawable.is_some() {
			self.retired.extend(self.frame_target.take());
			self.forget(Tex::Frame);
			self.full_redraw |= prev != key;
			return;
		}
		let at = window.map_or_default(|v| v.at);
		let [bw, bh] = self.frame_dims;
		let moved = at != self.frame_at;
		let fit = self.frame_target.as_ref().is_some_and(|t| fits(t, bw, bh));
		// The window the frame holds, when the new one can keep its pixels.
		let from = (window.is_some()
			&& self.frame_target.is_some()
			&& !self.full_redraw
			&& prev[2..] == key[2..])
			.then_some([self.frame_at[0], self.frame_at[1], prev[0], prev[1]]);
		let to = [at[0], at[1], w, h];
		// Redrawn in full, a moved window keeps a texture that fits too.
		if fit && (!moved || from.is_none()) {
			if !moved && prev == key {
				return;
			}
			let grown = from.filter(|f| !moved && w >= f[2] && h >= f[3]);
			match grown.and_then(|f| moved_tiles(&self.tiles, f, to)) {
				Some(tiles) => self.tiles = tiles,
				None => self.full_redraw = true,
			}
			self.frame_at = at;
			return;
		}
		let t = self.take_target(sh, device, bw, bh);
		tracing::debug!(width = w, height = h, texture = ?[t.w, t.h], ?at, "frame target replaced");
		self.frame_at = at;
		let Some(old) = self.frame_target.replace(t) else {
			self.full_redraw = true;
			return;
		};
		let kept = from.and_then(|f| Some((moved_tiles(&self.tiles, f, to)?, overlap(f, to)?)));
		if let Some((tiles, (src, dst, extent))) = kept {
			self.tiles = tiles;
			self.shift = Some(Shift { from: self.retired.len(), src, dst, extent });
			// A multisampled shadow still holds the old window's pixels.
			self.forget(Tex::Frame);
		} else {
			self.full_redraw = true;
		}
		self.retired.push(old);
	}

	/// The persistent frame's texture, once planned.
	pub(crate) fn frame_texture(&self) -> Option<&wgpu::Texture> {
		self.frame_target.as_ref().map(|f| &f.texture)
	}

	/// Drops every cached layer raster and backdrop result (their targets
	/// back to the pool, free from `frame`) and redraws the next plan in
	/// full. Between frames.
	pub(crate) fn drop_rasters(&mut self, frame: u64) {
		tracing::debug!(
			layers = self.cache.len(),
			backdrops = self.backdrops.len(),
			"dropping the layer rasters"
		);
		let entries: Vec<CacheEntry> = self.cache.drain().map(|(_, e)| e).collect();
		for e in entries {
			self.give_back(e.target, frame);
		}
		self.backdrops.clear();
		let atlases: Vec<BackdropAtlas> = self.backdrop_atlases.drain().map(|(_, a)| a).collect();
		for a in atlases {
			self.give_back(a.target, frame);
		}
		self.full_redraw = true;
	}

	/// Forgets the multisampled shadows (the sample count changed).
	pub(crate) fn drop_shadows(&mut self) {
		self.shadows.clear();
	}

	/// Index of a free pool target that [`fits`] a `bw x bh` bucket among
	/// those `usable` allows.
	fn best_fit(&self, bw: u32, bh: u32, usable: impl Fn(&Target) -> bool) -> Option<usize> {
		self
			.pool
			.iter()
			.enumerate()
			.filter_map(|(i, slot)| slot.as_ref().map(|t| (i, t)))
			.find(|(_, t)| !t.busy && fits(t, bw, bh) && usable(t))
			.map(|(i, _)| i)
	}

	/// A `bw x bh` bucket's target for a miss of the pool: the recycler's
	/// one that [`fits`] it, else a new one (counted in `timings.created`).
	fn fresh_target(&mut self, sh: &Shared, device: &wgpu::Device, bw: u32, bh: u32) -> Target {
		sh.recycler.take(bw, bh).unwrap_or_else(|| {
			self.timings.created += 1;
			create_target(device, &sh.pipes.tex_layout, bw, bh)
		})
	}

	/// Pool index of a free target at least `w x h` (64 px buckets), from
	/// the recycler or new when the pool has none that fits.
	pub(crate) fn acquire(&mut self, sh: &Shared, device: &wgpu::Device, w: u32, h: u32) -> usize {
		let (bw, bh) = (bucket(sh.max_dim, w), bucket(sh.max_dim, h));
		let frame = sh.frame;
		let i = self.best_fit(bw, bh, |_| true).unwrap_or_else(|| {
			let t = self.fresh_target(sh, device, bw, bh);
			self.pool.push(Some(t));
			self.pool.len() - 1
		});
		if let Some(t) = &mut self.pool[i] {
			t.busy = true;
			t.named = frame;
			t.used = frame;
		}
		i
	}

	/// Moves a target out of the pool (for the layer cache, a backdrop atlas
	/// or the frame), from the recycler or new when the pool has none that
	/// fits. Only slots no operation named this frame qualify: a slot
	/// released earlier this frame may still be referenced as `Tex::Pool(i)`
	/// by planned operations, and taking it would leave those operations
	/// pointing at an empty slot.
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
			.best_fit(bw, bh, |t| t.named < frame)
			.and_then(|i| self.pool[i].take());
		let mut t = free.unwrap_or_else(|| self.fresh_target(sh, device, bw, bh));
		t.busy = true;
		t.used = frame;
		t
	}

	/// Returns a cache, atlas or frame target to the pool, free from `frame`
	/// on: its idle time starts then, however long its holder kept it.
	pub(crate) fn give_back(&mut self, mut t: Target, frame: u64) {
		t.busy = false;
		t.used = frame;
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
			Tex::Frame => self.frame_target.as_ref(),
			Tex::Image(_) | Tex::Dummy | Tex::Fragment(_) => None,
		}
	}

	/// Texture dimensions of a planned texture of this canvas (1x1 for
	/// images, fragment canvases and missing targets).
	pub(crate) fn dims_of(&self, t: Tex) -> [u32; 2] {
		if t == Tex::Frame {
			self.frame_dims
		} else {
			self.target(t).map_or([1, 1], |t| [t.w, t.h])
		}
	}

	/// True when `t` names a live render target of this canvas or its frame
	/// (whose last pass may get its attachment at present).
	fn is_render_target(&self, t: Tex) -> bool {
		t == Tex::Frame || self.target(t).is_some()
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

	/// Whether this plan redraws all `extent` of `target`: any target but
	/// the persistent frame, and that one when its damage is all of it
	/// (most of it counts as all: [`crate::damage::whole_if_most`]). None of
	/// its old pixels survive then, so its first pass clears it instead of
	/// loading it: a load plus a clear draw over all of it would have a
	/// tile-based GPU read and shade an entire dead frame.
	fn whole(&self, target: Tex, extent: [u32; 2]) -> bool {
		self
			.partial(target)
			.is_none_or(|rects| rects == [[0, 0, extent[0], extent[1]]])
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
		self.assign_shadows(sh, device, samples);
	}

	/// [`Self::plan_msaa`] for a replayed plan ([`Self::replay_plan`]): its
	/// copy params stand, its damage is new.
	pub(crate) fn replan_msaa(&mut self, sh: &Shared, device: &wgpu::Device) {
		self.msaa_ops.clear();
		let samples = sh.pipes.passes().samples;
		if samples == 1 {
			return;
		}
		self.assign_shadows(sh, device, samples);
	}

	/// [`Self::plan_msaa`]'s shadow per pass, for `samples` samples.
	fn assign_shadows(&mut self, sh: &Shared, device: &wgpu::Device, samples: u32) {
		// Pool slots and cache keys are reused by other content next frame.
		for s in &mut self.shadows {
			if s.holds != Some(Tex::Frame) {
				s.holds = None;
			}
		}
		// A drawable takes the final pass whole, with a shadow of its own.
		let retained = self.ops.len() - usize::from(self.drawable.is_some());
		for i in 0..retained {
			let (target, pass) = match &self.ops[i] {
				// A pass that neither clears nor draws is not encoded and
				// leaves every shadow's pixels as they are.
				Op::Pass { clear: None, draws, .. } if draws.is_empty() => {
					self.msaa_ops.push(None);
					continue;
				},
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
			let bpp = TARGET_FORMAT.block_copy_size(None).unwrap_or(4);
			let bytes = u64::from(size[0]) * u64::from(size[1]) * u64::from(bpp) * u64::from(samples);
			self
				.shadows
				.push(Shadow { view, size, bytes, holds: None, used: 0 });
			self.shadows.len() - 1
		});
		self.shadows[i].used = frame;
		i
	}

	/// Puts this plan's instances, data and uniforms where its passes read
	/// them. Staged: copies them from the reused staging belt into the frame
	/// buffer in `encoder` (growing the buffer as needed), which must precede
	/// this plan's passes in submission, and hands the staging memory to
	/// `encoder`'s submission (recalled once it completes).
	/// (`Queue::write_buffer` would allocate a fresh staging buffer per call
	/// and frame.) Direct ([`Shared::direct`]): writes them into a mapped
	/// frame buffer no submission reads, mapped again after the frame
	/// ([`Self::age_pool`]): no copy, so a frame records no transfer work.
	pub(crate) fn upload(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
	) {
		self.stage(sh, device, encoder);
		self.belt.finish(encoder);
		self.uploaded = sh.frame;
	}

	/// Whether a replayed plan whose arrays are unchanged
	/// ([`crate::plan::Replay::patched`]) can draw from the frame buffer as
	/// the last upload left it ([`Self::keep_upload`]): staged uploads, and
	/// that one wrote all of it, and idle shrinking has not let the buffer
	/// go since. Direct uploads map the buffer again after each frame, so a
	/// replay writes them anew.
	pub(crate) fn holds_upload(&self, sh: &Shared) -> bool {
		!sh.direct && self.held && self.current < self.bufs.len()
	}

	/// [`Self::upload`] for a replayed plan whose arrays the frame buffer
	/// holds ([`Self::holds_upload`]): it only follows the atlas and counts
	/// as an upload, so the buffer is kept.
	pub(crate) fn keep_upload(&mut self, sh: &Shared, device: &wgpu::Device) {
		if let Some(d) = self.bufs.get_mut(self.current) {
			d.follow_atlas(device, sh);
		}
		self.uploaded = sh.frame;
	}

	/// Whether [`Self::encode`] records nothing for this plan: no node or
	/// noise render and only passes that change no pixel
	/// ([`Self::idle_pass`]). Such a plan reads none of its frame data, so
	/// it needs no upload.
	pub(crate) fn encodes_nothing(&self) -> bool {
		#[cfg(feature = "custom-gpu")]
		if !self.node_passes.is_empty() {
			return false;
		}
		self.turbulence_passes.is_empty()
			&& self.ops.iter().all(|op| {
				matches!(op, Op::Pass { target, clear, draws, .. }
					if self.idle_pass(*target, clear.is_some(), draws))
			})
	}

	/// Whether this plan draws nothing: none of its passes has a draw, and
	/// no other operation feeds one. Its frame then shows its clear color
	/// and nothing else (whatever an earlier plan drew there is damage,
	/// which this one clears), so compositing a transparent one, or copying
	/// one over that color, changes no pixel. A partial plan that kept
	/// leaves undrawn ([`crate::plan::Leaves`]) still shows them.
	pub(crate) fn blank(&self) -> bool {
		!self.leaves.keeps()
			&& self
				.ops
				.iter()
				.all(|op| matches!(op, Op::Pass { draws, .. } if draws.is_empty()))
	}

	/// Whether [`Self::encode`] skips a planned pass into `target`: the
	/// target is not live, the persistent frame has no damage, or the pass
	/// has nothing to clear and nothing to draw.
	fn idle_pass(&self, target: Tex, clear: bool, draws: &[Draw]) -> bool {
		!self.is_render_target(target)
			|| self.partial(target).is_some_and(<[_]>::is_empty)
			|| (!clear && draws.is_empty())
	}

	/// [`Self::upload`]'s staging and copy.
	fn stage(&mut self, sh: &Shared, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
		let _span = tracing::trace_span!("upload", prims = self.prims.len()).entered();
		self.held = false;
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
		let sizes = [
			self.globals.len() as u64 * SLOT,
			size_of_val(self.fparams.as_slice()) as u64,
			size_of_val(self.comps.as_slice()) as u64,
			size_of_val(self.data.as_slice()) as u64,
			size_of_val(self.prims.as_slice()) as u64,
		];
		self.current = self.frame_data_for(sh, device, sizes);
		let fparams: &[u8] = bytemuck::cast_slice(&self.fparams);
		let comps: &[u8] = bytemuck::cast_slice(&self.comps);
		let data: &[u8] = bytemuck::cast_slice(&self.data);
		let prims: &[u8] = bytemuck::cast_slice(&self.prims);
		let d = &mut self.bufs[self.current];
		d.follow_atlas(device, sh);
		let buf = &d.buf;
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
		// Up to the end of the primitives: the unused tails of the other
		// regions ride along and are never read.
		let end = buf.offset(Region::Prims) + sizes[Region::Prims as usize];
		if sh.direct {
			debug_assert!(!buf.split, "direct uploads write one buffer");
			let raw = buf.buffer(Region::Globals);
			let Ok(mut view) = raw.slice(..end).get_mapped_range_mut() else {
				// Its creation ran out of GPU memory, or the device is lost: it
				// stays taken, and this frame draws without its upload.
				d.mapped.store(false, Ordering::Release);
				return;
			};
			for region in regions {
				write(&mut view, region, buf.offset(region) as usize);
			}
			drop(view);
			raw.unmap();
			d.mapped.store(false, Ordering::Release);
			d.written = true;
			return;
		}
		if buf.split {
			let mut whole = true;
			for region in regions {
				let Some(size) = wgpu::BufferSize::new(sizes[region as usize]) else {
					continue;
				};
				// Out of GPU memory for staging: this frame draws without it.
				if let Some(mut view) = self.belt.write(encoder, buf.buffer(region), size) {
					write(&mut view, region, 0);
				} else {
					whole = false;
				}
			}
			self.held = whole;
			return;
		}
		let Some(size) = wgpu::BufferSize::new(end) else {
			return;
		};
		let Some(mut view) = self.belt.write(encoder, buf.buffer(Region::Globals), size) else {
			return;
		};
		for region in regions {
			write(&mut view, region, buf.offset(region) as usize);
		}
		self.held = true;
	}

	/// The one of `bufs` this plan's arrays of `sizes` bytes go into: staged,
	/// the only one, grown to hold them; direct, a free one holding them,
	/// else a new one (free ones too small for them are let go).
	fn frame_data_for(&mut self, sh: &Shared, device: &wgpu::Device, sizes: [u64; 5]) -> usize {
		let caps = self
			.bufs
			.iter()
			.fold(FIRST_CAPS, |c, d| std::array::from_fn(|i| c[i].max(d.buf.caps[i])));
		if !sh.direct {
			if let Some(buffer) = self.bufs.first_mut() {
				if !buffer.buf.holds(sizes) {
					let to = FrameBuf::grown(caps, sizes);
					tracing::debug!(from = ?caps, ?to, "growing the frame buffer");
					*buffer = FrameData::new(device, sh, to);
				}
			} else {
				self.bufs.push(FrameData::new(device, sh, FrameBuf::grown(caps, sizes)));
			}
			return 0;
		}
		if let Some(i) = self
			.bufs
			.iter()
			.position(|d| d.free() && d.buf.holds(sizes))
		{
			return i;
		}
		self.bufs.retain(|d| !d.free());
		self
			.bufs
			.push(FrameData::new(device, sh, FrameBuf::grown(caps, sizes)));
		self.bufs.len() - 1
	}

	/// Lets go of excess frame data without allocating its replacement.
	fn shrink_frame_data(&mut self) {
		if self.bufs.len() > 1 || self.bufs.first().is_some_and(|d| d.buf.caps != FIRST_CAPS) {
			self.bufs.clear();
			self.current = 0;
			self.held = false;
		}
	}

	/// The filter bind group of the last upload's frame buffer.
	pub(crate) fn filter_bind(&self) -> &wgpu::BindGroup {
		&self.bufs[self.current].filter
	}

	/// Records every planned operation; the first pass it begins takes
	/// `stamp` (the GPU frame timer's start timestamp). Passes into the
	/// persistent frame are limited to this plan's damage (scissored, with a
	/// clear of the damaged rects instead of the whole target). Returns the
	/// render passes begun and the draws issued. Draws whose bounds miss a
	/// damage rect are not issued for it.
	///
	/// Under MSAA ([`Self::plan_msaa`]) a drawing pass draws into its
	/// target's multisampled shadow (first filled from the target when it
	/// loads pixels the shadow lacks) and resolves into the target.
	pub(crate) fn encode(
		&self,
		env: Env<'_>,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> Recorded {
		let mut draws_issued = 0;
		let mut passes = self.encode_shift(env, encoder, stamp);
		#[cfg(feature = "custom-gpu")]
		{
			passes += self.encode_nodes(env.sh, &self.device, encoder);
		}
		passes += self.encode_turbulence(env.sh, encoder, stamp);
		let base = &env.sh.pipes.base;
		let dummy = &env.sh.dummy;
		let ops = if self.drawable.is_some() {
			// This plan's last pass needs the drawable; everything else can
			// be encoded before acquisition and submitted even on a skip.
			self.ops.split_last().map_or(&[][..], |(_, prefix)| prefix)
		} else {
			&self.ops
		};
		for (i, op) in ops.iter().enumerate() {
			match op {
				Op::Pass { target, extent, globals, clear, draws } => {
					debug_assert!(
						self.is_render_target(*target),
						"planned pass renders into unresolved target {target:?}"
					);
					// The pass would change no pixel (`plan_msaa` gave it no
					// shadow).
					if self.idle_pass(*target, clear.is_some(), draws) {
						continue;
					}
					let partial = self.partial(*target);
					let whole = self.whole(*target, *extent);
					let load = match (whole, clear) {
						(true, Some(c)) => {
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
					if clear.is_some() && !whole && !rects.is_empty() {
						pass.set_pipeline(&raster.filter);
						pass.set_bind_group(0, &self.bufs[self.current].filter, &[self.clear_params]);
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
					pass.set_bind_group(0, &self.bufs[self.current].main, &[*globals]);
					let mut bound = Bound::default();
					for r in rects {
						self.draw_list(
							env,
							raster,
							&mut pass,
							&mut bound,
							draws,
							*globals,
							*r,
							&mut draws_issued,
						);
					}
				},
				Op::Filter { target, extent, params, src, aux, kind } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned filter renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(env, encoder, *target, *extent, stamp);
					passes += 1;
					pass.set_pipeline(env.sh.pipes.filter(*kind));
					pass.set_bind_group(0, &self.bufs[self.current].filter, &[*params]);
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
					let mut bound = Bound::default();
					for slot in slots {
						let r = slot.rect;
						pass.set_bind_group(0, &self.bufs[self.current].main, &[slot.globals]);
						self.draw_list(
							env,
							base,
							&mut pass,
							&mut bound,
							&slot.draws,
							slot.globals,
							r,
							&mut draws_issued,
						);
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
						pass.set_bind_group(0, &self.bufs[self.current].filter, &[params]);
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
		Recorded { passes, draws: draws_issued, replayed: false }
	}

	/// Records the final pass [`Self::encode`] leaves to the drawable into
	/// `pass`, begun on the drawable (or its multisampled stand-in) with this
	/// plan's clear, drawing with `raster` (the drawable's format and sample
	/// count). It draws whole: a drawable holds nothing of earlier frames.
	/// Returns the draws issued.
	pub(crate) fn draw_final(
		&self,
		env: Env<'_>,
		pass: &mut wgpu::RenderPass<'_>,
		raster: &Raster,
	) -> u32 {
		let (Some(origin), Some(Op::Pass { extent: [w, h], globals, draws, .. })) =
			(self.drawable, self.ops.last())
		else {
			debug_assert!(false, "only a plan for a drawable ends in one");
			return 0;
		};
		let mut issued = 0;
		if !draws.is_empty() {
			pass.set_viewport(origin[0] as f32, origin[1] as f32, *w as f32, *h as f32, 0.0, 1.0);
			pass.set_bind_group(0, &self.bufs[self.current].main, &[*globals]);
			let mut bound = Bound { origin, ..Default::default() };
			self.draw_list(
				env,
				raster,
				pass,
				&mut bound,
				draws,
				*globals,
				[0, 0, *w, *h],
				&mut issued,
			);
		}
		issued
	}

	/// Records this plan's [`Shift`], if any, unless the plan redraws the
	/// frame whole ([`Self::whole`]): clears the new frame target to
	/// transparent (texels past the window's extent stay so, for bilinear
	/// taps at its edge) and copies over what the old window still holds.
	/// The clear takes the frame timer's `stamp`. Returns the render passes
	/// begun.
	fn encode_shift(
		&self,
		env: Env<'_>,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> u32 {
		fn at(texture: &wgpu::Texture, [x, y]: [u32; 2]) -> wgpu::TexelCopyTextureInfo<'_> {
			wgpu::TexelCopyTextureInfo {
				origin: wgpu::Origin3d { x, y, z: 0 },
				..texture.as_image_copy()
			}
		}
		let Some(shift) = self.shift else {
			return 0;
		};
		let (Some(old), Some(new)) = (self.retired.get(shift.from), &self.frame_target) else {
			return 0;
		};
		// Redrawn whole, the frame starts from its first pass's clear:
		// nothing the old window held is kept.
		let [w, h, ..] = self.frame_key;
		if self.whole(Tex::Frame, [w, h]) {
			return 0;
		}
		drop(self.begin_cleared(env, encoder, Tex::Frame, [new.w, new.h], stamp));
		encoder.copy_texture_to_texture(
			at(&old.texture, shift.src),
			at(&new.texture, shift.dst),
			wgpu::Extent3d {
				width:                 shift.extent[0],
				height:                shift.extent[1],
				depth_or_array_layers: 1,
			},
		);
		1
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
		pass.set_bind_group(0, &self.bufs[self.current].filter, &[self.copy_params]);
		pass.set_bind_group(1, self.bind_of(env, target), &[]);
		pass.set_bind_group(2, &env.sh.dummy.bind, &[]);
		pass.draw(0..3, 0..1);
	}

	/// Records instanced draws with `raster`'s pipelines (pass globals
	/// already bound), skipping the state `bound` says `pass` already has
	/// from the draws recorded into it before (and updating it). Draws whose
	/// bounds miss `scissor` ([`reaches`]) are skipped; `draws` counts those
	/// issued.
	fn draw_list(
		&self,
		env: Env<'_>,
		raster: &Raster,
		pass: &mut wgpu::RenderPass<'_>,
		bound: &mut Bound,
		draws: &[Draw],
		globals: u32,
		scissor: [u32; 4],
		issued: &mut u32,
	) {
		let g = &self.globals[globals as usize / SLOT as usize];
		for d in draws {
			if !reaches(d, g, scissor) {
				continue;
			}
			let r = self.composite_scissor(d, g, scissor);
			if r[2] == 0 || r[3] == 0 {
				continue;
			}
			if bound.scissor != Some(r) {
				pass.set_scissor_rect(r[0] + bound.origin[0], r[1] + bound.origin[1], r[2], r[3]);
				bound.scissor = Some(r);
			}
			if bound.pipe != Some(d.pipe) {
				pass.set_pipeline(raster.pipeline(d.pipe));
				bound.pipe = Some(d.pipe);
			}
			if bound.tex != Some(d.tex) {
				pass.set_bind_group(1, self.bind_of(env, d.tex), &[]);
				bound.tex = Some(d.tex);
			}
			*issued += 1;
			pass.draw(0..4, d.range.clone());
		}
	}

	/// Bound composites by their parent clips before fragment shading. Keep
	/// the original quad: trimming its vertices changes interpolation rounding
	/// at gradient-mask hard stops. Rounded edges still use shader coverage.
	fn composite_scissor(&self, draw: &Draw, g: &Globals, scissor: [u32; 4]) -> [u32; 4] {
		if !matches!(draw.pipe, Pipe::Comp(_) | Pipe::CompPathless | Pipe::CompBlit) || g.edge <= 0.0
		{
			return scissor;
		}
		let end = [scissor[0] + scissor[2], scissor[1] + scissor[3]];
		let mut lo = end;
		let mut hi = [scissor[0], scissor[1]];
		// Cover the entire ramp and one extra pixel for float rounding and
		// derivative helper lanes. This is in device pixels, for any MSAA rate.
		let pad = 0.5 / g.edge + 1.0;
		for c in &self.comps[draw.range.start as usize..draw.range.end as usize] {
			if c.params[2] < 0.0 {
				return scissor;
			}
			let clip = c.params[2] as usize;
			if self.data[clip + 3][0] >= 0.5 {
				// ShapeSet and retained-path records are not rounded-rect bounds.
				return scissor;
			}
			let rect = self.data[clip];
			for axis in 0..2 {
				let a = ((rect[axis] - g.origin[axis]) * g.scale - pad)
					.floor()
					.clamp(scissor[axis] as f32, end[axis] as f32) as u32;
				let b = ((rect[axis] + rect[axis + 2] - g.origin[axis]) * g.scale + pad)
					.ceil()
					.clamp(scissor[axis] as f32, end[axis] as f32) as u32;
				lo[axis] = lo[axis].min(a);
				hi[axis] = hi[axis].max(b);
			}
		}
		// A batched draw needs the union of its instances' conservative bounds,
		// intersected with the caller's damage rectangle or backdrop-atlas slot.
		[lo[0], lo[1], hi[0].saturating_sub(lo[0]), hi[1].saturating_sub(lo[1])]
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

	/// Ends a plan made in `frame`, once its work was submitted: returns
	/// targets to the pool, evicts stale cache entries and textures, and
	/// hands long idle pool targets and replaced frame targets to the
	/// recycler ([`Self::age_pool`]).
	pub(crate) fn end_frame(&mut self, sh: &Shared, frame: u64) {
		let stale: Vec<u64> = self
			.cache
			.iter()
			.filter(|(_, e)| e.used < frame)
			.map(|(k, _)| *k)
			.collect();
		for k in stale {
			if let Some(e) = self.cache.remove(&k) {
				self.give_back(e.target, frame);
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
				self.give_back(a.target, frame);
			}
		}
		for t in self.pool.iter_mut().flatten() {
			t.busy = false;
		}
		self.age_pool(sh, frame);
		self
			.shadows
			.retain(|s| frame.saturating_sub(s.used) < POOL_FRAMES);
	}

	/// Between frames (for a canvas that did not plan in `frame`, or from
	/// [`Self::end_frame`]): hands the free pool targets idle for
	/// [`POOL_FRAMES`] or more and the frame targets replaced this frame to
	/// the recycler, where any canvas can take them, maps again the frame
	/// buffers this frame wrote in place (every submission reading them was
	/// made), and once [`POOL_FRAMES`] passed without an upload lets go of
	/// the staging memory and the frame buffers past one of the first size.
	/// Caches and the frame target stay.
	pub(crate) fn age_pool(&mut self, sh: &Shared, frame: u64) {
		for d in &mut self.bufs {
			d.remap();
		}
		if frame.saturating_sub(self.uploaded) >= POOL_FRAMES {
			// A belt owning nothing has nothing in flight either.
			if self.belt.bytes() > 0 {
				self.belt.trim();
			}
			self.shrink_frame_data();
		}
		let recycler = &sh.recycler;
		let idle = |t: &Target| !t.busy && frame.saturating_sub(t.used) >= POOL_FRAMES;
		if !self.pool.is_empty() {
			recycler.put(
				self
					.pool
					.extract_if(.., |slot| slot.as_ref().is_none_or(idle))
					.flatten(),
			);
		}
		if !self.retired.is_empty() {
			recycler.put(self.retired.drain(..));
		}
		self.shift = None;
	}

	/// Hands every target of this canvas (frame, pool, layer cache,
	/// backdrop atlases) to `recycler`, leaving it as new (the next plan
	/// redraws in full). For a canvas about to be dropped, between frames.
	pub(crate) fn recycle_into(&mut self, recycler: &Recycler) {
		let frame = self.frame_target.take();
		recycler.put(
			frame
				.into_iter()
				.chain(self.retired.drain(..))
				.chain(self.pool.drain(..).flatten())
				.chain(self.cache.drain().map(|(_, e)| e.target))
				.chain(self.backdrop_atlases.drain().map(|(_, a)| a.target)),
		);
		self.backdrops.clear();
		self.shadows.clear();
		self.belt.trim();
		self.tiles.clear();
		self.shift = None;
		self.full_redraw = true;
	}

	/// Texel bytes of the textures this canvas holds: its frame, pool,
	/// layer cache, backdrop atlases and multisampled shadows.
	pub(crate) fn resident_bytes(&self) -> u64 {
		let m = self.memory();
		m.frames + m.pool + m.cache + m.backdrops + m.msaa
	}

	/// The GPU memory it holds, by role ([`crate::Renderer::memory`]).
	pub(crate) fn memory(&self) -> CanvasMemory {
		fn sum<'a>(targets: impl Iterator<Item = &'a Target>) -> u64 {
			targets.map(Target::bytes).sum()
		}
		CanvasMemory {
			count:      1,
			frames:     sum(self.frame_target.iter().chain(&self.retired)),
			pool:       sum(self.pool.iter().flatten()),
			cache:      sum(self.cache.values().map(|e| &e.target)),
			backdrops:  sum(self.backdrop_atlases.values().map(|a| &a.target)),
			msaa:       self.shadows.iter().map(|s| s.bytes).sum(),
			frame_data: self.bufs.iter().map(|d| d.buf.bytes()).sum(),
			staging:    self.belt.bytes(),
		}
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
	/// Size of the canvas target, device px: its window of the full raster.
	px:                [u32; 2],
	/// Where the window lies in the full raster and the texture size it
	/// asks for ([`window_of`]).
	window:            Window,
	/// Hash of the image contents the recording draws and of the values of
	/// its layers' slots ([`Self::deps`]).
	deps:              u64,
	/// Image and slot epochs at which `deps` was last checked.
	dep_epochs:        [u64; 2],
	/// The slots of the layers of the recording `images` was listed for (its
	/// own, not nested ones).
	slots:             Vec<crate::SlotId>,
	/// The recording [`Self::deps`] last listed the images of, and
	/// those images (each once, nested recordings' included).
	images:            Option<(Weak<Fragment>, Vec<ImageId>)>,
	/// The external render nodes that recording draws (nested recordings'
	/// included): their versions count as its images' contents do.
	#[cfg(feature = "custom-gpu")]
	nodes:             Vec<Weak<dyn crate::RenderNode>>,
	/// Every glyph of the last plan found atlas room (else the next frame
	/// plans it again to draw them).
	complete:          bool,
	/// Bumped by every plan that changed the canvas's pixels: keys the
	/// minified copies parents cache.
	generation:        u64,
	/// When last used by a side render or before it became hidden.
	shown:             Instant,
	/// The last window frame drew it ([`Fragments::end_frame`]).
	on_screen:         bool,
	/// Last frame that planned it.
	planned:           u64,
	/// What parents read of its last plan (`None` before the first).
	published:         Option<Arc<Published>>,
	/// What this frame plans it for ([`Fragments::schedule`]).
	next:              Option<View>,
	/// Its recording draws SVG rasters or render nodes: it plans on
	/// the caller's thread ([`Canvas::prepare_recording`]).
	uploads:           bool,
	/// Commands of the recording it plans this frame.
	cmds:              usize,
	/// Wall time (ms) of its last render: planning, uploading, encoding and
	/// its share of finishing the command buffer (`None` before the first).
	cost:              Option<f64>,
	/// Its last plan left the fragments its recording references out: the
	/// present pass draws them over it ([`Schedule::hoists`]). A frame that
	/// wants it the other way plans it again.
	hoists:            bool,
	/// The image half of [`Self::deps`] when last scheduled to plan.
	content:           u64,
	/// The image half of [`Self::deps`] as last computed.
	images_hash:       u64,
	/// This frame it is scheduled for the recording, view and image contents
	/// it last planned: only canvases it composites or its slots changed,
	/// so it may replay that plan ([`Canvas::replay_plan`]).
	same:              bool,
}

/// What a frame plans of the fragments its scene draws
/// ([`Fragments::schedule`]). [`Fragments::recycle`] takes it back once the
/// frame rendered, so the next one fills the same allocations.
#[derive(Debug, Default)]
pub struct Schedule {
	/// The newest recording of every fragment drawn.
	latest:  FxHashMap<FragmentId, Arc<Fragment>>,
	/// Canvases to plan per dependency level: each canvas in a level after
	/// every canvas it draws that plans too. Levels past the frame's last
	/// are empty (kept for their allocations).
	levels:  Vec<Vec<FragmentId>>,
	/// Every canvas to plan, children first: the submission order (less
	/// the canvases [`Fragments::settle`] drops).
	order:   Vec<FragmentId>,
	/// Canvases scheduled only because canvases they draw plan, with those
	/// canvases (a range of `waiting`): each plans only when one of them
	/// shows something new ([`Fragments::settle`]).
	waits:   FxHashMap<FragmentId, Range<usize>>,
	/// The canvases `waits` names, one run per waiting canvas.
	waiting: Vec<FragmentId>,
	/// What every scheduled canvas showed parents before this frame.
	shown:   FxHashMap<FragmentId, Option<Shown>>,
	/// The final pass composites the scene's top-level fragments
	/// ([`Compose::hoists`], and the scene allowed it): `pieces` in paint
	/// order over the frame's own canvas, which plans without them.
	direct:  bool,
	/// The canvases the present pass draws when `direct`.
	pieces:  Vec<Piece>,
	/// The fragments among them whose recordings reference others drawn as
	/// pieces of their own: their canvases plan without those (with no
	/// fragment views at all, as every reference of theirs is hoisted).
	hoists:  Vec<FragmentId>,
}

impl Schedule {
	/// Takes back the per-frame plan lists without discarding the graph.
	fn clear_plans(&mut self) {
		for level in &mut self.levels {
			level.clear();
		}
		self.order.clear();
		self.waits.clear();
		self.waiting.clear();
		self.shown.clear();
	}

	/// Discards the graph of a side render or an invalidated window.
	fn clear_graph(&mut self) {
		self.latest.clear();
		self.clear_composition();
	}

	fn clear_composition(&mut self) {
		self.direct = false;
		self.pieces.clear();
		self.hoists.clear();
	}

	/// The canvases the present pass draws over the frame's own, in paint
	/// order, when it composites the scene's top-level fragments; `None`
	/// when the frame's own canvas composites them.
	pub(crate) fn pieces(&self) -> Option<&[Piece]> {
		self.direct.then_some(&self.pieces[..])
	}
}

/// Working memory of [`Fragments::schedule`]. The full visibility walk uses
/// the first group; the stable window fast path consumes `graph` and `spare`.
#[derive(Debug, Default)]
struct Scheduling {
	/// Every fragment the scene reaches, children before their parents.
	all:       Vec<FragmentId>,
	/// The fragments being walked ([`post_order`]).
	stack:     Vec<FragmentId>,
	/// The fragments walked ([`post_order`]).
	visited:   FxHashSet<FragmentId>,
	/// The scale each fragment's references want and what they show of it.
	wanted:    FxHashMap<FragmentId, (f32, Seen)>,
	/// Ideal scale, raster scale, window and extent of every fragment that
	/// shows.
	views:     FxHashMap<FragmentId, RasterView>,
	/// The fragments each one's window draws: a range of `kid_ids`.
	kids:      FxHashMap<FragmentId, Range<usize>>,
	/// The fragments `kids` names, one run per parent.
	kid_ids:   Vec<FragmentId>,
	/// The fragments whose references were walked.
	done:      FxHashSet<FragmentId>,
	/// The dependency level of every canvas that plans.
	level_of:  FxHashMap<FragmentId, usize>,
	/// The images listed for a recording so far ([`FragCanvas::deps`]).
	image_set: FxHashSet<ImageId>,
	/// The slots listed for a recording so far ([`FragCanvas::deps`]).
	slot_set:  FxHashSet<crate::SlotId>,
	/// The clips open around the commands [`Hoisting::walk`] is at.
	clips:     Vec<Option<[i32; 4]>>,
	/// The last frame's schedule, with its window's graph still attached.
	spare:     Schedule,
	graph:     WindowGraph,
	/// Whether the next recycle is taking back a side render's schedule.
	side:      bool,
}

/// The exact root frame parameters under which the visibility graph holds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct GraphFrame {
	bounds:  [u32; 4],
	scale:   u32,
	compose: Compose,
}

/// Ideal scale, raster scale, window and extent of a showing fragment.
type RasterView = (f32, f32, Window, [u32; 2]);

/// One showing fragment in the visibility graph. Its edges are already
/// clipped to its window and cut in the full walk's order.
#[derive(Debug)]
struct GraphNode {
	order:   usize,
	view:    RasterView,
	hoists:  bool,
	kids:    Vec<FragmentId>,
	parents: Vec<FragmentId>,
}

/// The visibility of the last window scene and the invalidation inputs
/// that can change it. A version-only publication changes one recording;
/// its waiting ancestors are reached by reverse edges, not by walking
/// the recordings or checking the other visible canvases.
#[derive(Debug, Default)]
struct WindowGraph {
	versions_known: bool,
	frame:        Option<GraphFrame>,
	root_stamp:   u64,
	root_layout:  u64,
	root_refs:    Vec<Weak<Fragment>>,
	/// Ids met more than once by discovery and whether their effective arcs
	/// differed. A changed root reference needs a unique occurrence; a
	/// publication can also replace repeated occurrences of a single arc.
	repeated:     FxHashMap<FragmentId, bool>,
	nodes:        FxHashMap<FragmentId, GraphNode>,
	/// Membership of the last window plan, even if a side render replaces
	/// `nodes` before the window's draw reaches the present pass.
	visible:      FxHashSet<FragmentId>,
	/// Slot values read by reference visibility, as opposed to pixels alone.
	geometry:     FxHashMap<crate::SlotId, u64>,
	epochs:       [u64; 2],
	image_users:  FxHashSet<FragmentId>,
	slot_users:   FxHashSet<FragmentId>,
	#[cfg(feature = "custom-gpu")]
	node_users:   FxHashSet<FragmentId>,
	publications: FxHashSet<FragmentId>,
	retry:        FxHashSet<FragmentId>,
	/// Reused queues for a delta visit, and whether each queued canvas has
	/// a reason of its own or was only reached by a dependency edge.
	check:        FxHashSet<FragmentId>,
	dirty:        FxHashMap<FragmentId, bool>,
	queue:        Vec<FragmentId>,
	last_window:  Option<Instant>,
	membership_changed: bool,
	#[cfg(test)]
	discoveries:  usize,
	#[cfg(test)]
	walks:        usize,
	#[cfg(test)]
	checked:      usize,
}

/// What the window schedule can keep. Visibility can move (for example
/// during a scroll) while the same recordings still form the same graph.
enum ReuseGraph {
	Neither,
	Versions,
	Visibility,
}

impl WindowGraph {
	fn remember_root(&mut self, scene: &Scene, inputs: GraphFrame, stable: bool) {
		self.frame = stable.then_some(inputs);
		self.root_stamp = scene.stamp();
		self.root_layout = crate::plan::fragment_layout(scene, inputs.compose == Compose::Present);
		if !self.versions_known {
			self.root_refs.clear();
			self.root_refs.extend(scene.fragments().map(Arc::downgrade));
			self.versions_known = true;
		}
	}

	fn read_slots(&mut self, scene: &Scene, slots: &crate::slots::Slots) {
		for id in crate::plan::fragment_slots(scene) {
			self.geometry.entry(id).or_insert_with(|| slots.hash(id));
		}
	}

	/// Compares only the root's reference inputs and changed recordings.
	/// Placement changes rewalk visibility, not version/dependency order.
	/// Changed topology or ambiguous version selection starts over.
	fn reuse(
		&mut self,
		scene: &Scene,
		inputs: GraphFrame,
		sh: &Shared,
		newest: &FxHashMap<FragmentId, Arc<Fragment>>,
		out: &mut Schedule,
	) -> ReuseGraph {
		if !self.versions_known {
			return ReuseGraph::Neither;
		}
		let present = inputs.compose == Compose::Present;
		let stamp = scene.stamp();
		let epochs = [sh.image_epoch, sh.slots.epoch()];
		let mut visible = self.frame == Some(inputs)
			&& (stamp == self.root_stamp
				|| crate::plan::fragment_layout(scene, present) == self.root_layout)
			&& (self.epochs[1] == epochs[1]
				|| self.geometry.iter().all(|(&id, &hash)| sh.slots.hash(id) == hash));
		self.check.clear();
		self.check.extend(self.retry.drain());
		if self.epochs[0] != epochs[0] {
			self.check.extend(&self.image_users);
		}
		if self.epochs[1] != epochs[1] {
			self.check.extend(&self.slot_users);
		}
		self.epochs = epochs;
		#[cfg(feature = "custom-gpu")]
		self.check.extend(&self.node_users);

		if stamp != self.root_stamp {
			let mut roots = scene.fragments();
			for known in &mut self.root_refs {
				let Some(current) = roots.next() else {
					return ReuseGraph::Neither;
				};
				if same_recording(known, current) {
					continue;
				}
				let id = current.id;
				let Some(old) = out.latest.get_mut(&id) else {
					return ReuseGraph::Neither;
				};
				if !same_recording(known, old) || self.repeated.contains_key(&id) {
					return ReuseGraph::Neither;
				}
				// Visibility uses the original arc's size even when a
				// publication overrides the recording it draws.
				visible &= old.size.map(f32::to_bits) == current.size.map(f32::to_bits);
				let new = newest.get(&id).filter(|p| p.version > current.version).unwrap_or(current);
				if !Arc::ptr_eq(old, new) {
					if new.version <= old.version || !same_references(old, new) {
						return ReuseGraph::Neither;
					}
					visible = visible && same_fragment_layout(old, new, present);
					*old = Arc::clone(new);
					if self.nodes.contains_key(&id) {
						self.check.insert(id);
					}
				}
				*known = Arc::downgrade(current);
			}
			if roots.next().is_some() {
				return ReuseGraph::Neither;
			}
			self.root_stamp = stamp;
		}
		for id in self.publications.drain() {
			let Some(old) = out.latest.get_mut(&id) else {
				continue;
			};
			let new = &newest[&id];
			if new.version <= old.version {
				continue;
			}
			if self.repeated.get(&id) == Some(&true) || !same_references(old, new) {
				return ReuseGraph::Neither;
			}
			visible = visible && same_fragment_layout(old, new, present);
			*old = Arc::clone(new);
			if self.nodes.contains_key(&id) {
				self.check.insert(id);
			}
		}
		if visible { ReuseGraph::Visibility } else { ReuseGraph::Versions }
	}

	fn dependents(&mut self, id: FragmentId, canvas: &FragCanvas) {
		let has_images = canvas.images.as_ref().is_some_and(|(_, ids)| !ids.is_empty());
		if has_images {
			self.image_users.insert(id);
		} else {
			self.image_users.remove(&id);
		}
		if canvas.slots.is_empty() {
			self.slot_users.remove(&id);
		} else {
			self.slot_users.insert(id);
		}
		#[cfg(feature = "custom-gpu")]
		if canvas.nodes.is_empty() {
			self.node_users.remove(&id);
		} else {
			self.node_users.insert(id);
		}
	}
}

/// Whether replacing the selected recording preserves its outgoing edges.
fn same_references(old: &Fragment, new: &Fragment) -> bool {
	old.scene.fragments().map(Arc::as_ptr).eq(new.scene.fragments().map(Arc::as_ptr))
}

/// Whether replacing the selected recording with the same references
/// preserves every visibility / hoist decision based on its local scene.
fn same_fragment_layout(old: &Fragment, new: &Fragment, present: bool) -> bool {
	old.size.map(f32::to_bits) == new.size.map(f32::to_bits)
		&& crate::plan::fragment_layout(&old.scene, present)
			== crate::plan::fragment_layout(&new.scene, present)
}

/// The canvases being scheduled, plus the frame inputs their plans consume.
struct SchedulingWork<'a> {
	sh:     &'a Shared,
	device: &'a wgpu::Device,
	map:    &'a mut FxHashMap<FragmentId, FragCanvas>,
	born:   &'a mut u64,
	scale:  f32,
	now:    Option<Instant>,
}

impl Scheduling {
	/// Checks only the invalidated canvases and reaches their waiting
	/// ancestors by reverse edges. Sorting the affected subset in the
	/// original postorder preserves both planning levels and paint order.
	fn plan_graph(&mut self, work: &mut SchedulingWork<'_>, out: &mut Schedule, full: bool) {
		let Self { graph, level_of, image_set, slot_set, side, all, .. } = self;
		graph.dirty.clear();
		graph.queue.clear();
		#[cfg(test)]
		{
			graph.checked = 0;
		}
		// On a full walk `all` supplies the original construction order.
		// A delta checks only the invalidated set.
		let mut check = std::mem::take(&mut graph.check);
		let all_to_check = if full { &all[..] } else { &[] };
		for id in all_to_check.iter().copied().chain(check.drain()) {
			let Some(node) = graph.nodes.get(&id) else {
				continue;
			};
			#[cfg(test)]
			{
				graph.checked += 1;
			}
			let (ideal, raster, window, px) = node.view;
			let hoists = node.hoists;
			let frag = &out.latest[&id];
			let f = work.map.entry(id).or_insert_with(|| {
				*work.born += 1;
				let now = *work.now.get_or_insert_with(Instant::now);
				FragCanvas::new(work.device, *work.born, now)
			});
			if *side {
				f.shown = *work.now.get_or_insert_with(Instant::now);
			}
			f.ideal = ideal;
			let deps = f.deps(frag, work.sh, image_set, slot_set);
			graph.dependents(id, f);
			let placed = !f.canvas.full_redraw
				&& f.hoists == hoists
				&& f.version == frag.version
				&& f.size == frag.size
				&& f.scale == raster
				&& f.px == px
				&& f.window.at == window.at
				&& f.complete;
			let own = !placed || f.deps != deps;
			if own {
				// Only its slots changed: it may replay its last plan.
				f.same = placed && f.content == f.images_hash;
				f.content = f.images_hash;
				f.deps = deps;
				graph.dirty.insert(id, true);
				graph.queue.push(id);
			}
		}
		graph.check = check;

		let WindowGraph { nodes, dirty, queue, .. } = graph;
		let mut i = 0;
		while let Some(&id) = queue.get(i) {
			for &parent in &nodes[&id].parents {
				if let std::collections::hash_map::Entry::Vacant(entry) = dirty.entry(parent) {
					entry.insert(false);
					queue.push(parent);
				}
			}
			i += 1;
		}
		if full {
			queue.clear();
			queue.extend(all.iter().filter(|id| dirty.contains_key(*id)));
		} else {
			queue.sort_unstable_by_key(|id| nodes[id].order);
		}

		level_of.clear();
		for &id in queue.iter() {
			let node = &nodes[&id];
			let (_, raster, window, px) = node.view;
			let f = work.map.get_mut(&id).expect("a showing fragment has a canvas");
			let frag = &out.latest[&id];
			let below = node.kids.iter().filter_map(|k| level_of.get(k)).max().copied();
			if !dirty[&id] {
				debug_assert!(below.is_some(), "a waiting canvas has a scheduled child");
				// Nothing of its own changed: only what it composites.
				f.same = !f.canvas.full_redraw && f.complete;
				let first = out.waiting.len();
				out.waiting.extend(node.kids.iter().filter(|k| level_of.contains_key(*k)));
				out.waits.insert(id, first..out.waiting.len());
			}
			out.shown.insert(id, Shown::of(f));
			f.version = frag.version;
			f.size = frag.size;
			f.scale = raster;
			f.px = px;
			f.window = window;
			f.hoists = node.hoists;
			f.cmds = frag.scene.cmds.len();
			f.next = Some(View {
				px,
				scale: raster,
				device: work.scale,
				clear: Rgba::TRANSPARENT,
				clip: Some(Rect::new(0.0, 0.0, frag.size[0], frag.size[1])),
				window: Some(window),
				drawable: None,
			});
			let level = below.map_or_default(|l| l + 1);
			level_of.insert(id, level);
			if out.levels.len() <= level {
				out.levels.resize_with(level + 1, Vec::new);
			}
			out.levels[level].push(id);
			out.order.push(id);
		}
	}
}

/// What a parent's plan reads of a fragment canvas besides its target's
/// texels ([`Published`]): equal before and after a plan, the plan showed
/// nothing new. The generation stands for the pixels and per-tile hashes:
/// a plan that redraws nothing keeps both (tiles of another count damage
/// the whole frame), and a recreated target redraws in full.
#[derive(Copy, Clone, Debug, PartialEq)]
struct Shown {
	generation: u64,
	size:       [f32; 2],
	scale:      f32,
	at:         [u32; 2],
	px:         [u32; 2],
}

impl Shown {
	/// What `f` shows parents now (`None` before its first plan).
	fn of(f: &FragCanvas) -> Option<Self> {
		f.published.as_deref().map(|p| Self {
			generation: p.generation,
			size:       p.size,
			scale:      p.scale,
			at:         p.at,
			px:         p.px,
		})
	}
}

/// The fragment canvases a frame planned, encoded and waiting for
/// submission ([`Fragments::render`], then [`Fragments::submit`]).
#[derive(Debug, Default)]
pub struct Rendered {
	/// Finished command buffers in submission order (children first): one
	/// per canvas rendered on a planning worker, and before a level's worker
	/// buffers the caller's thread's encoder so far (the levels below).
	pub(crate) buffers: Vec<wgpu::CommandBuffer>,
	/// The encoder the canvases rendered on the caller's thread since the
	/// last of `buffers` recorded into: left open for the frame's own canvas
	/// ([`Self::take_encoder`]), which finishes it last.
	pub(crate) encoder: Option<wgpu::CommandEncoder>,
	/// The encoder holding the frame-data copies of every canvas rendered on
	/// the caller's thread (opened by the first that draws), submitted before
	/// all of the frame's passes: the copies run in one transfer section
	/// instead of each ending the render passes before it (a Metal render
	/// encoder ends, a blit encoder and command buffer start). Each canvas's
	/// passes read only its own frame buffer, written once per frame.
	uploads:            Option<wgpu::CommandEncoder>,
	/// The canvases recorded into `encoder` and the render passes each
	/// began: they share the cost of finishing it ([`Fragments::charge`]).
	members:            Vec<(FragmentId, u32)>,
	/// The encoder those canvases recorded into, once handed to the courier
	/// thread to finish ([`Fragments::finish_early`]) while the frame's own
	/// canvas plans and records into another: its buffer follows `buffers`
	/// and precedes the frame's last in submission.
	#[cfg(not(target_arch = "wasm32"))]
	early:              Option<Early>,
	/// What every fragment canvas publishes now that these rendered
	/// ([`Self::take_views`]; `None` when none did).
	views:              Option<FragViews>,
	/// The canvases the present pass draws over the frame's own, which
	/// planned without them ([`Schedule::pieces`]); `None` when that canvas
	/// composites every fragment itself.
	pub(crate) pieces:  Option<Vec<Piece>>,
	/// The fragments rendered, children before their parents.
	pub(crate) planned: Vec<FragmentId>,
	/// Of those, the ones that replayed their last plan
	/// ([`Canvas::replay_plan`]).
	pub(crate) replayed: u32,
	/// Render passes they began.
	pub(crate) passes:  u32,
	/// Instanced draws they issued.
	pub(crate) draws:   u32,
	/// The frame's start timestamp was written by one of them.
	pub(crate) stamped: bool,
}

/// The encoder a frame's fragment canvases recorded into on the caller's
/// thread, finishing on the courier thread, with those canvases and the
/// render passes each began ([`Rendered::members`] until handed over).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct Early {
	flight:  Arc<Flight<Passes>>,
	members: Vec<(FragmentId, u32)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Early {
	/// The finished buffer, awaited, and its canvases with the time (ms)
	/// finishing took ([`Finished::early`]); `None` when finishing
	/// panicked on the courier: the passes are lost.
	fn land(self) -> Option<(wgpu::CommandBuffer, (Vec<(FragmentId, u32)>, f64))> {
		let Some((buffer, ms)) = self.flight.land() else {
			tracing::error!("finishing a frame's fragment passes panicked; they are dropped");
			return None;
		};
		Some((buffer, (self.members, ms)))
	}
}

/// What finishing a frame's command buffers took ([`Rendered::submit`]),
/// for the canvases recorded into them to share
/// ([`Fragments::charge_finished`]).
#[derive(Debug, Default)]
pub(crate) struct Finished {
	/// The canvases recorded into the frame's last command buffer with the
	/// render passes each began, and the time (ms) finishing it and the
	/// uploads took.
	last:  (Vec<(FragmentId, u32)>, f64),
	/// The same of the buffer the courier finished early, if one was.
	early: Option<(Vec<(FragmentId, u32)>, f64)>,
}

impl Rendered {
	/// What every fragment canvas publishes after [`Fragments::render`], for
	/// the frame's own canvas to composite; `None` when the frame rendered
	/// none (their views are then as before it) or it was taken.
	pub(crate) const fn take_views(&mut self) -> Option<FragViews> {
		self.views.take()
	}

	/// Whether these canvases left nothing to submit: none rendered, so no
	/// command buffer, upload encoder or buffer finishing early holds work.
	pub(crate) const fn is_empty(&self) -> bool {
		#[cfg(not(target_arch = "wasm32"))]
		if self.early.is_some() {
			return false;
		}
		self.planned.is_empty() && self.buffers.is_empty() && self.uploads.is_none()
	}

	/// Finishes `encoder`, the frame's last command buffer, and submits it
	/// after these canvases' buffers (the one finished early last of them,
	/// awaited here), all after their upload encoder. Runs on any thread.
	/// With `present`, `encoder` renders the drawable presented next, and on
	/// Metal the submission's last command buffer presents it
	/// ([`PresentOnSubmit`]).
	pub(crate) fn submit(
		self,
		queue: &wgpu::Queue,
		encoder: wgpu::CommandEncoder,
		present: bool,
	) -> Finished {
		let Self {
			buffers,
			uploads,
			members,
			#[cfg(not(target_arch = "wasm32"))]
			early,
			..
		} = self;
		let start = web_time::Instant::now();
		let uploads = uploads.map(wgpu::CommandEncoder::finish);
		let last = finish_passes(encoder);
		let ms = ms_since(start);
		#[cfg(not(target_arch = "wasm32"))]
		let early = early.and_then(Early::land);
		#[cfg(target_arch = "wasm32")]
		let early = None::<(wgpu::CommandBuffer, (Vec<(FragmentId, u32)>, f64))>;
		let (early, charged) = early.unzip();
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		let _present = present.then(PresentOnSubmit::on);
		#[cfg(not(any(target_os = "macos", target_os = "ios")))]
		let _ = present;
		queue.submit(
			uploads
				.into_iter()
				.chain(buffers)
				.chain(early)
				.chain([last]),
		);
		Finished { last: (members, ms), early: charged }
	}

	/// The encoder the frame's own canvas records into after the fragment
	/// canvases: their open [`Self::encoder`], else a new one labeled
	/// `label`. [`Fragments::submit`] finishes it.
	pub(crate) fn take_encoder(
		&mut self,
		device: &wgpu::Device,
		label: &str,
	) -> wgpu::CommandEncoder {
		self.encoder.take().unwrap_or_else(|| {
			device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
		})
	}

	/// [`Canvas::upload`] of the frame's own canvas, which records into
	/// `encoder` ([`Self::take_encoder`]): into [`Self::uploads`] when a
	/// fragment canvas opened it, else at the start of `encoder` (direct
	/// uploads, which copy nothing, always with `encoder`).
	pub(crate) fn upload(
		&mut self,
		canvas: &mut Canvas,
		sh: &Shared,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
	) {
		let to = match &mut self.uploads {
			Some(open) if !sh.direct => open,
			_ => encoder,
		};
		canvas.upload(sh, device, to);
	}
}

/// Finishes an encoder holding a frame's render passes. On Metal its
/// consecutive passes then share one command buffer instead of having one
/// each (wgpu ends a backend encoding per pass), which
/// `wgpu::hal::metal::share_pass_command_buffers` allows for encoders like
/// these: every draw is direct, and a query set is resolved only after the
/// last pass (the frame timer's, drawing into the drawable). Render
/// nodes record into these encoders too and must keep to that.
pub(crate) fn finish_passes(encoder: wgpu::CommandEncoder) -> wgpu::CommandBuffer {
	#[cfg(any(target_os = "macos", target_os = "ios"))]
	let _sharing = SharedPasses::on();
	encoder.finish()
}

/// Metal command buffer sharing among the passes of the encodings this
/// thread begins, until dropped ([`finish_passes`]): off again before
/// anything is submitted, as what wgpu encodes then must not join a shared
/// command buffer.
#[cfg(any(target_os = "macos", target_os = "ios"))]
struct SharedPasses {
	/// Whether the thread shared them before.
	before: bool,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl SharedPasses {
	fn on() -> Self {
		Self { before: wgpu::hal::metal::share_pass_command_buffers(true) }
	}
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl Drop for SharedPasses {
	fn drop(&mut self) {
		wgpu::hal::metal::share_pass_command_buffers(self.before);
	}
}

/// Presenting from the submission on Metal, for the submits this thread makes
/// until dropped ([`Rendered::submit`]): the command buffer holding a frame's
/// last pass also presents its drawable, so the present that follows commits
/// no command buffer of its own (`wgpu::hal::metal::present_on_submit`).
#[cfg(any(target_os = "macos", target_os = "ios"))]
struct PresentOnSubmit {
	/// Whether the thread presented on submit before.
	before: bool,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl PresentOnSubmit {
	fn on() -> Self {
		Self { before: wgpu::hal::metal::present_on_submit(true) }
	}
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl Drop for PresentOnSubmit {
	fn drop(&mut self) {
		wgpu::hal::metal::present_on_submit(self.before);
	}
}

/// A new encoder for [`Rendered::uploads`].
fn uploads_encoder(device: &wgpu::Device) -> wgpu::CommandEncoder {
	device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("stencil uploads") })
}

/// What [`Canvas::encode`] recorded: render passes begun and instanced draw
/// calls issued, and whether the canvas replayed its last plan
/// ([`Canvas::replay_plan`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Recorded {
	pub(crate) passes:   u32,
	pub(crate) draws:    u32,
	pub(crate) replayed: bool,
}

/// Device px a draw's bounds are widened by before [`reaches`] tests them:
/// float rounding of the quad's corners.
const REACH_PAD: f32 = 2.0;

/// Whether `draw` can change a pixel of `rect` (`[x, y, w, h]`, device px) in a
/// pass mapped by `g`. Non-finite bounds always reach.
fn reaches(draw: &Draw, g: &Globals, rect: [u32; 4]) -> bool {
	bounds_reach(&draw.bounds, g.origin, g.scale, rect)
}

/// Whether what lies within `b` (logical px of a surface whose texel 0 is at
/// `origin`, `scale` texels per px) can change a pixel of `rect`, as
/// [`reaches`] tells for a draw with those bounds.
pub(crate) fn bounds_reach(b: &Rect, origin: [f32; 2], scale: f32, rect: [u32; 4]) -> bool {
	// Bounds the planner could not measure reach everything.
	if ![b.x, b.y, b.w, b.h].iter().all(|v| v.is_finite()) {
		return true;
	}
	let [ox, oy] = origin;
	let x0 = (b.x - ox) * scale - REACH_PAD;
	let y0 = (b.y - oy) * scale - REACH_PAD;
	let x1 = (b.right() - ox) * scale + REACH_PAD;
	let y1 = (b.bottom() - oy) * scale + REACH_PAD;
	let [rx, ry, rw, rh] = rect.map(|v| v as f32);
	!(x1 <= rx || y1 <= ry || x0 >= rx + rw || y0 >= ry + rh)
}

/// A canvas a planning worker rendered: its command buffer, what it recorded
/// (the render passes it began and draws it issued) and whether it wrote the
/// start timestamp.
#[cfg(not(target_arch = "wasm32"))]
type Encoded = (wgpu::CommandBuffer, Recorded, bool);

/// The canvases of the fragments frames draw, by [`FragmentId`]. Canvases a
/// window frame did not draw stay, unplanned, within their [`Retention`]
/// ([`Self::end_frame`], [`Self::trim`]).
#[derive(Debug, Default)]
pub struct Fragments {
	map:        FxHashMap<FragmentId, FragCanvas>,
	/// Canvases created so far: seeds each new canvas's generations, so a
	/// canvas made again for an id never repeats a generation of the one
	/// dropped before it (parents key their copies by id and generation).
	born:       u64,
	/// Recordings published newer than the references scenes may still hold
	/// ([`Self::publish`]): the newest version of their id is drawn.
	newest:     FxHashMap<FragmentId, Arc<Fragment>>,
	/// Scratch of [`Self::end_frame`]: the canvases the frame did not draw.
	hidden:     Vec<Hidden>,
	/// What of those stays ([`Self::set_options`]).
	retain:     Retention,
	/// Threads planning the canvases a parallel level hands over.
	#[cfg(not(target_arch = "wasm32"))]
	planners:   Planners,
	/// [`Self::schedule`]'s working memory.
	scheduling: Scheduling,
	/// Frames that rendered canvases so far ([`Self::epoch`]).
	epoch:      u64,
	/// The thread finishing and submitting command buffers off the caller's
	/// ([`Self::finish_early`], [`Self::submit_ahead`]).
	#[cfg(not(target_arch = "wasm32"))]
	courier:    Courier,
	/// A window frame was finished and submitted on the caller's thread
	/// ([`Self::end_setup`]): the next ones may go through the courier.
	#[cfg(not(target_arch = "wasm32"))]
	past_setup: bool,
	/// A frame's passes the courier is submitting ([`Self::submit_ahead`])
	/// with the render passes of the frame's own canvas among them, until
	/// [`Self::land`].
	#[cfg(not(target_arch = "wasm32"))]
	ahead:      Option<(Arc<Flight<Outgoing>>, u32)>,
}

/// The budget of the canvases the last window frame did not draw
/// ([`retained`]): [`RenderOptions::fragment_retain_bytes`] and
/// [`RenderOptions::fragment_retain_age`].
#[derive(Copy, Clone, Debug)]
struct Retention {
	/// Most resident texel bytes ([`Canvas::resident_bytes`]) they keep.
	bytes: u64,
	/// Longest one stays undrawn.
	age:   Duration,
}

impl Retention {
	/// The budget `options` set.
	const fn of(options: &RenderOptions) -> Self {
		Self { bytes: options.fragment_retain_bytes, age: options.fragment_retain_age }
	}
}

impl Default for Retention {
	/// [`RenderOptions::default`]'s budget.
	fn default() -> Self {
		Self::of(&RenderOptions::default())
	}
}

/// A fragment canvas the last window frame did not draw ([`retained`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Hidden {
	/// The fragment the canvas draws.
	id:    FragmentId,
	/// When a frame last drew it.
	shown: Instant,
	/// Its resident texel bytes ([`Canvas::resident_bytes`]).
	bytes: u64,
}

/// Orders `hidden` most recently drawn first and returns how many of them
/// are kept at `now`: the longest such prefix holding at most `budget`
/// bytes and no canvas undrawn for more than `max_age`. The rest, the least
/// recently drawn, are dropped.
fn retained(now: Instant, budget: u64, max_age: Duration, hidden: &mut [Hidden]) -> usize {
	hidden.sort_unstable_by(|a, b| b.shown.cmp(&a.shown).then(b.id.get().cmp(&a.id.get())));
	let mut bytes = 0u64;
	hidden
		.iter()
		.position(|h| {
			bytes = bytes.saturating_add(h.bytes);
			bytes > budget || now.saturating_duration_since(h.shown) > max_age
		})
		.unwrap_or(hidden.len())
}

/// Records in `latest` the newest recording of every fragment `scene`
/// references, nested ones included (up to [`MAX_DEPTH`] levels).
/// A version [`Fragments::publish`]ed for a referenced id stands for every
/// older one.
fn latest_versions(
	scene: &Scene,
	depth: usize,
	published: &FxHashMap<FragmentId, Arc<Fragment>>,
	latest: &mut FxHashMap<FragmentId, Arc<Fragment>>,
	repeated: &mut FxHashMap<FragmentId, bool>,
) {
	if depth >= MAX_DEPTH {
		return;
	}
	for fragment in scene.fragments() {
		let fragment = published
			.get(&fragment.id)
			.filter(|newer| newer.version > fragment.version)
			.unwrap_or(fragment);
		if let Some(f) = latest.get(&fragment.id) {
			*repeated.entry(fragment.id).or_default() |= !Arc::ptr_eq(f, fragment);
			if f.version >= fragment.version {
				continue;
			}
		}
		latest.insert(fragment.id, Arc::clone(fragment));
		latest_versions(&fragment.scene, depth + 1, published, latest, repeated);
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
	for fragment in scene.fragments() {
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

/// Commands of a recording [`Hoisting::walk`] reads looking for its first
/// fragment reference.
const HOIST_PREFIX: usize = 64;

/// The device px `v` logical px lies at when that is a whole one at `scale`
/// (within a thousandth), which a 1:1 copy of texels needs.
fn whole_px(v: f32, scale: f32) -> Option<i32> {
	let px = v * scale;
	let whole = px.round();
	((px - whole).abs() <= 1e-3 && whole.abs() < 1e7).then_some(whole as i32)
}

/// The part two `[x0, y0, x1, y1]` rects share (empty when an end is not
/// past its start).
fn meet(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
	[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Lists the fragment canvases the present pass can draw itself
/// ([`Fragments::schedule`] with [`Compose::Present`]) instead of the canvas
/// of the scene referencing them compositing them into its own target.
///
/// A scene is composed this way when, from its first fragment reference on,
/// it holds nothing but references, plain clips and layers faded out
/// altogether ([`unseen`]): whatever shows of what it draws itself then lies
/// under every fragment it references, so its canvas without them followed
/// by theirs in recording order paints the same picture. Each
/// reference must draw its fragment 1:1 at a whole device px (the present
/// pass copies texels) outside any layer, under clips that are whole device
/// px rects. A referenced fragment whose recording is composed this way too
/// is hoisted in turn: its canvas (none when it draws nothing itself) is a
/// piece and its references are pieces after it, clipped to its box.
/// Recordings that are not stay one piece, composited by their own canvas.
/// Not attempted: content of the scene after a reference that happens not to
/// overlap it, rounded clips, references inside layers or drawn scaled.
struct Hoisting<'a> {
	/// The newest recording of every fragment the frame draws.
	latest: &'a FxHashMap<FragmentId, Arc<Fragment>>,
	/// Device px per logical px of the frame.
	scale:  f32,
	/// The fragments being walked: a reference to one of them is cut, as
	/// planning cuts it.
	stack:  &'a mut Vec<FragmentId>,
	/// The clips open around the command walked, each with everything
	/// around it (`None`: one of them is no whole device px rect).
	clips:  &'a mut Vec<Option<[i32; 4]>>,
	/// The canvases to draw, in paint order.
	pieces: &'a mut Vec<Piece>,
	/// The fragments among them whose references became pieces.
	hoists: &'a mut Vec<FragmentId>,
}

impl Hoisting<'_> {
	/// Lists the pieces of `scene`, the recording of fragment `me` with the
	/// clip around its reference (`None`: the frame's scene, whose own
	/// canvas the present pass draws first anyway), with its local origin at
	/// device px `at` and its content clipped to `clip`. False, with nothing
	/// listed, when the scene is not composed this way (it references
	/// nothing, or [`Self::commands`] refuses it).
	fn walk(
		&mut self,
		scene: &Scene,
		me: Option<(FragmentId, [i32; 4])>,
		at: [i32; 2],
		clip: [i32; 4],
	) -> bool {
		// Looked for among its first commands only: a long recording is a
		// canvas of its own, and is not read again every frame to find out.
		let Some(first) = scene
			.cmds_to_last_fragment()
			.iter()
			.take(HOIST_PREFIX)
			.position(|cmd| matches!(cmd, Cmd::Fragment { .. }))
		else {
			return false;
		};
		let (clips, pieces, hoists) = (self.clips.len(), self.pieces.len(), self.hoists.len());
		let composed = self.commands(&scene.cmds, first, me, at, clip);
		self.clips.truncate(clips);
		if !composed {
			self.pieces.truncate(pieces);
			self.hoists.truncate(hoists);
		}
		composed
	}

	/// [`Self::walk`] of `cmds`, whose first fragment reference is at
	/// `first`; what it listed is taken back by the caller when it refuses.
	fn commands(
		&mut self,
		cmds: &[Cmd],
		first: usize,
		me: Option<(FragmentId, [i32; 4])>,
		at: [i32; 2],
		clip: [i32; 4],
	) -> bool {
		let scale = self.scale;
		let base = self.clips.len();
		// The rect in device px of the frame, when its edges are whole ones.
		let px = |r: &Rect| {
			Some([
				at[0] + whole_px(r.x, scale)?,
				at[1] + whole_px(r.y, scale)?,
				at[0] + whole_px(r.right(), scale)?,
				at[1] + whole_px(r.bottom(), scale)?,
			])
		};
		// What the clips open here leave of `clip`.
		let open = |clips: &[Option<[i32; 4]>]| {
			if clips.len() > base {
				clips.last().copied().flatten()
			} else {
				Some(clip)
			}
		};
		// What the scene draws itself: its canvas keeps it.
		let (mut own, mut layers) = (false, 0_usize);
		for cmd in &cmds[..first] {
			match cmd {
				Cmd::PushClip(rect, radii) => {
					let around = open(&self.clips[..]);
					let inner = px(rect).filter(|_| radii.is_zero());
					self.clips.push(around.zip(inner).map(|(a, b)| meet(a, b)));
				},
				// No rect: nothing is hoisted from under it.
				Cmd::PushPathClip { .. } => self.clips.push(None),
				Cmd::PopClip => {
					if self.clips.len() == base {
						return false;
					}
					self.clips.pop();
				},
				Cmd::PushLayer(_) => {
					layers += 1;
					own = true;
				},
				Cmd::PopLayer => {
					layers = layers.saturating_sub(1);
				},
				_ => own = true,
			}
		}
		if layers != 0 || open(&self.clips[..]).is_none() {
			return false;
		}
		if own && let Some((id, clip)) = me {
			self.pieces.push(Piece { id, at, clip });
			self.hoists.push(id);
		}
		let mut rest = cmds[first..].iter();
		while let Some(cmd) = rest.next() {
			match cmd {
				// A layer faded out altogether paints over no reference: it
				// stays in the scene's own canvas, which draws under them.
				Cmd::PushLayer(layer) if unseen(layer) => {
					let mut depth = 1_usize;
					for inner in rest.by_ref() {
						match inner {
							Cmd::PushLayer(_) => depth += 1,
							Cmd::PopLayer if depth == 1 => break,
							Cmd::PopLayer => depth -= 1,
							_ => {},
						}
					}
				},
				Cmd::PushClip(rect, radii) => {
					let (Some(around), Some(inner)) = (open(&self.clips[..]), px(rect)) else {
						return false;
					};
					if !radii.is_zero() {
						return false;
					}
					self.clips.push(Some(meet(around, inner)));
				},
				Cmd::PopClip => {
					if self.clips.len() == base {
						return false;
					}
					self.clips.pop();
				},
				Cmd::Fragment { rect, fragment } => {
					let Some(around) = open(&self.clips[..]) else {
						return false;
					};
					let frag = self.latest.get(&fragment.id).unwrap_or(fragment);
					let [w, h] = frag.size;
					if (rect.w - w).abs() > 1e-3 || (rect.h - h).abs() > 1e-3 {
						return false;
					}
					let (Some(x), Some(y)) = (whole_px(rect.x, scale), whole_px(rect.y, scale)) else {
						return false;
					};
					let at = [at[0] + x, at[1] + y];
					// Its content is clipped to its box, as its canvas is.
					let [bw, bh] = [w, h].map(|v| (v * scale - 1e-3).ceil().clamp(0.0, 1e7) as i32);
					let inside = meet(around, [at[0], at[1], at[0] + bw, at[1] + bh]);
					if inside[2] <= inside[0] || inside[3] <= inside[1] {
						continue;
					}
					if self.stack.len() >= MAX_DEPTH || self.stack.contains(&frag.id) {
						continue;
					}
					let id = frag.id;
					let frag = Arc::clone(frag);
					self.stack.push(id);
					let hoisted = self.walk(&frag.scene, Some((id, around)), at, inside);
					self.stack.pop();
					if !hoisted {
						self.pieces.push(Piece { id, at, clip: around });
					}
				},
				_ => return false,
			}
		}
		true
	}
}

/// Whether `layer` shows nothing whatever it holds: its own opacity is zero
/// for good (no value slot fades it in while compositing), and it filters no
/// backdrop.
fn unseen(layer: &crate::Layer) -> bool {
	layer.opacity <= 0.0 && layer.slot.is_none() && layer.backdrop.is_empty()
}

impl FragCanvas {
	/// Hash of the image contents, animated slots and custom nodes the
	/// recording draws. Images are listed once per recording and hashed
	/// only when their epoch changes. Custom nodes report versions directly.
	/// `image_set` and `slot_set` are scratch for a new listing.
	fn deps(
		&mut self,
		recording: &Arc<Fragment>,
		sh: &Shared,
		image_set: &mut FxHashSet<ImageId>,
		slot_set: &mut FxHashSet<crate::SlotId>,
	) -> u64 {
		let slots = &sh.slots;
		let epochs = [sh.image_epoch, slots.epoch()];
		let same = self
			.images
			.as_ref()
			.is_some_and(|(r, _)| same_recording(r, recording));
		let has_nodes = {
			#[cfg(feature = "custom-gpu")]
			{ !self.nodes.is_empty() }
			#[cfg(not(feature = "custom-gpu"))]
			{ false }
		};
		let images_changed = self.dep_epochs[0] != epochs[0]
			&& self.images.as_ref().is_some_and(|(_, ids)| !ids.is_empty());
		let slots_changed = self.dep_epochs[1] != epochs[1] && !self.slots.is_empty();
		self.dep_epochs = epochs;
		if same && !images_changed && !slots_changed && !has_nodes {
			return self.deps;
		}
		if !same {
			let (listed, ids) = self.images.get_or_insert_with(|| (Weak::new(), Vec::new()));
			*listed = Arc::downgrade(recording);
			image_set.clear();
			ids.clear();
			ids.extend(
				recording
					.scene
					.image_dependencies()
					.filter(|id| image_set.insert(*id)),
			);
			slot_set.clear();
			self.slots.clear();
			self.slots.extend(
				recording
					.scene
					.own_slots()
					.filter(|id| slot_set.insert(*id)),
			);
			#[cfg(feature = "custom-gpu")]
			{
				self.nodes.clear();
				crate::node::collect(&recording.scene, &mut self.nodes);
			}
		}
		// The nodes' versions (0 without any) seed the images' hash.
		#[cfg(feature = "custom-gpu")]
		let seed = crate::node::versions(&self.nodes);
		#[cfg(not(feature = "custom-gpu"))]
		let seed = 0;
		let h = self.images.as_ref().map_or(seed, |(_, ids)| {
			ids.iter()
				.fold(seed, |h, &id| crate::damage::mix(h, crate::damage::image_hash(&sh.images, id)))
		});
		self.images_hash = h;
		self
			.slots
			.iter()
			.fold(h, |h, &id| crate::damage::mix(h, slots.hash(id)))
	}

	/// A canvas never planned, the `born`-th made: its generations start at
	/// `born << 32`, apart from every earlier canvas's.
	fn new(device: &wgpu::Device, born: u64, now: Instant) -> Self {
		Self {
			canvas: Canvas::new(device),
			version: 0,
			size: [0.0; 2],
			scale: 0.0,
			ideal: 0.0,
			px: [0; 2],
			window: Window { at: [0; 2], cap: [0; 2] },
			deps: 0,
			dep_epochs: [0; 2],
			slots: Vec::new(),
			images: None,
			#[cfg(feature = "custom-gpu")]
			nodes: Vec::new(),
			complete: true,
			generation: born << 32,
			shown: now,
			on_screen: false,
			planned: 0,
			published: None,
			next: None,
			uploads: false,
			cmds: 0,
			cost: None,
			hoists: false,
			content: 0,
			images_hash: 0,
			same: false,
		}
	}

	/// Estimated wall time (ms) of rendering it this frame: its last
	/// measured render, or at least [`CMD_MS`] per command of the recording
	/// when it was never rendered or redraws in full.
	#[cfg(not(target_arch = "wasm32"))]
	fn estimate(&self) -> f64 {
		let cold = self.cmds as f64 * CMD_MS;
		match self.cost {
			Some(ms) if self.canvas.full_redraw => ms.max(cold),
			Some(ms) => ms,
			None => cold,
		}
	}

	/// Plans this canvas for its scheduled view, uploads and encodes it into
	/// `encoder` (the first pass it begins takes `stamp`, when still there),
	/// and publishes the result for parents. The upload goes to the frame's
	/// `uploads` encoder (opened when none is) when given, else to the start
	/// of `encoder`, and is skipped when the plan encodes nothing. Returns
	/// what it recorded. Sets [`Self::cost`] to the wall time this
	/// took; whoever finishes `encoder` adds its share of that.
	fn render(
		&mut self,
		sh: &mut Access<'_>,
		device: &wgpu::Device,
		frags: &FragViews,
		id: FragmentId,
		recording: &Fragment,
		uploads: Option<&mut Option<wgpu::CommandEncoder>>,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> Recorded {
		let start = web_time::Instant::now();
		let _span = tracing::trace_span!("fragment_canvas", commands = self.cmds).entered();
		let view = self.next.take().unwrap_or_else(|| View {
			px:       self.px,
			scale:    self.scale,
			device:   self.scale,
			clear:    Rgba::TRANSPARENT,
			clip:     Some(Rect::new(0.0, 0.0, self.size[0], self.size[1])),
			window:   Some(self.window),
			drawable: None,
		});
		let canvas = &mut self.canvas;
		// Only what it composites or its slots changed: patching the last
		// plan is all a new one would change.
		let replayed = self.same && canvas.replay_plan(sh, device, frags, &recording.scene, view);
		if !replayed {
			canvas.plan(sh, device, frags, Some(id), &recording.scene, view);
			self.planned = sh.frame;
		}
		self.complete = canvas.missing == 0;
		// A moved window's new target is new pixels too, whatever it redraws.
		if canvas.redraw.as_ref().is_none_or(|r| !r.is_empty()) || canvas.shift.is_some() {
			self.generation += 1;
		}
		self.published = canvas.frame_target.as_ref().map(|t| {
			Arc::new(Published {
				size:       self.size,
				scale:      self.scale,
				at:         self.window.at,
				px:         self.px,
				dims:       [t.w, t.h],
				generation: self.generation,
				tiles:      canvas.tiles.clone(),
				bind:       t.bind.clone(),
				blank:      canvas.blank(),
			})
		});
		if !canvas.encodes_nothing() {
			if replayed && !canvas.replay.patched && canvas.holds_upload(sh) {
				canvas.keep_upload(sh, device);
			} else {
				// Direct uploads copy nothing: they go with the passes.
				let to = match uploads {
					Some(open) if !sh.direct => open.get_or_insert_with(|| uploads_encoder(device)),
					_ => &mut *encoder,
				};
				canvas.upload(sh, device, to);
			}
		}
		let mut recorded = canvas.encode(Env { sh, frags }, encoder, stamp);
		recorded.replayed = replayed;
		self.cost = Some(ms_since(start));
		recorded
	}

	/// [`Self::render`] into a command buffer of its own, finished here (its
	/// cost included); the first pass takes `stamp`, if given. Returns the
	/// buffer, what it recorded and whether `stamp` was written.
	#[cfg(not(target_arch = "wasm32"))]
	fn render_alone(
		&mut self,
		sh: &mut Access<'_>,
		device: &wgpu::Device,
		frags: &FragViews,
		id: FragmentId,
		recording: &Fragment,
		stamp: Option<&Stamp>,
	) -> (wgpu::CommandBuffer, Recorded, bool) {
		let start = web_time::Instant::now();
		let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
			label: Some("stencil fragment canvas"),
		});
		let mut writes = stamp.map(Stamp::writes);
		let recorded = self.render(sh, device, frags, id, recording, None, &mut encoder, &mut writes);
		let stamped = stamp.is_some() && writes.is_none();
		let buffer = finish_passes(encoder);
		self.cost = Some(ms_since(start));
		(buffer, recorded, stamped)
	}
}

/// Milliseconds since `start`.
fn ms_since(start: web_time::Instant) -> f64 {
	start.elapsed().as_secs_f64() * 1000.0
}

/// Which of a dependency level's read-only canvases, of estimated render
/// costs `costs` (ms), go to `workers` planning threads while the caller's
/// thread renders the others. Costliest first, each canvas goes where it
/// would be done soonest: the caller's thread, or the least loaded thread
/// at [`HANDOFF_MS`] more (ties stay on the caller, and so does every
/// canvas cheaper than the handoff). All `false` when handing over gains
/// nothing: the level then renders in turn on the caller's thread.
#[cfg(not(target_arch = "wasm32"))]
fn offload(costs: &[f64], workers: usize) -> Vec<bool> {
	let mut off = vec![false; costs.len()];
	if costs.len() < 2 || workers == 0 {
		return off;
	}
	let mut by_cost: Vec<usize> = (0..costs.len()).collect();
	by_cost.sort_by(|&a, &b| costs[b].total_cmp(&costs[a]));
	let mut caller = 0.0;
	let mut lanes = vec![0.0_f64; workers.min(costs.len() - 1)];
	for i in by_cost {
		let cost = costs[i];
		let Some(lane) = lanes.iter_mut().min_by(|a, b| a.total_cmp(b)) else {
			break;
		};
		let there = *lane + cost + HANDOFF_MS;
		if cost >= HANDOFF_MS && there < caller + cost {
			*lane = there;
			off[i] = true;
		} else {
			caller += cost;
		}
	}
	off
}

/// Planning threads a level can hand canvases to ([`Planners`]): one less
/// than the available parallelism (the caller's thread renders too), at
/// most `max` ([`RenderOptions::planner_lanes`]) and at least one. The
/// parallelism is read once: the query is a syscall (cgroup files on
/// Linux), and the planners it sizes do not grow either.
#[cfg(not(target_arch = "wasm32"))]
fn lanes(max: usize) -> usize {
	static PARALLELISM: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
		std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
	});
	PARALLELISM.saturating_sub(1).clamp(1, max.max(1))
}

/// The fraction of the device scale from which a fragment canvas stays at
/// device scale: a small transform (a phone's card shrunk beside its drawer)
/// samples the full-size raster, slightly minified, instead of rasterizing
/// every pane and its glyphs again at a new scale on the way in and out.
const NEAR_DEVICE: f32 = 0.8;

/// Raster scale and full raster size (the target holds a window of it,
/// [`window_of`]) of a fragment canvas whose references want
/// `wanted` texels per local px this frame, at most the frame's `device`
/// scale, and device scale from [`NEAR_DEVICE`] up. While the wanted scale
/// moves the canvas keeps its raster through a mild shrink or a smaller
/// growth (else 1/8-octave steps), like layers the UI holds in motion
/// ([`crate::raster_scale`]); once it rests it gets the exact scale. `None`
/// when the fragment has no area or no reference shows it.
fn raster_of(
	prev: Option<(f32, f32)>,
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
	let ideal = if ideal >= device * NEAR_DEVICE {
		device
	} else {
		ideal
	};
	let near = |a: f32, b: f32| (a - b).abs() <= b * 1e-4;
	let scale = match prev.filter(|&(_, raster)| raster > 0.0) {
		Some((before, raster)) if !near(before, ideal) => {
			crate::raster_scale(ideal, device, Some(raster), false)
		},
		Some((_, raster)) if near(raster, crate::raster_scale(ideal, device, None, true)) => raster,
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

/// Texels a fragment canvas's window reaches past what shows of it on each
/// side ([`window_of`]): a reference scrolled by less keeps the window and
/// plans nothing.
const WINDOW_MARGIN: u32 = 2 * crate::damage::TILE;

/// A hash no damage tile shows: the tiles a moved window must redraw get it
/// ([`moved_tiles`]).
const STALE_TILE: u64 = u64::MAX;

/// What a frame's references show of a fragment ([`Fragments::schedule`]),
/// local px.
#[derive(Copy, Clone, Debug, Default)]
struct Seen {
	/// Union of what each shows: the visible rect around it (its clips'
	/// bounds) within the fragment.
	shown: Option<Rect>,
	/// Size of the largest visible rect around one, unclipped: what the
	/// clips could show of the fragment scrolled under them.
	reach: [f32; 2],
}

impl Seen {
	/// Adds a reference to a fragment of `size` whose visible rect, mapped
	/// into the fragment, is `visible`.
	fn add(&mut self, visible: Rect, size: [f32; 2]) {
		self.reach = [self.reach[0].max(visible.w), self.reach[1].max(visible.h)];
		let shown = visible.intersect(&Rect::new(0.0, 0.0, size[0], size[1]));
		if !shown.is_empty() {
			self.shown = Some(self.shown.map_or(shown, |s| s.union(&shown)));
		}
	}
}

/// The window of a fragment canvas rastering `full` texels at `scale`
/// texels per local px, whose references show `seen`, with its extent: on
/// each axis what shows (and a texel around it, for anti-aliased clip
/// edges) grown by [`WINDOW_MARGIN`] onto whole damage tiles, within the
/// raster. `prev`, the window last planned at this scale with its extent,
/// stays on an axis while it holds what shows and reaches at most twice
/// the margin past it: a reference scrolled within the margin keeps it, and
/// a window grown for a reference showing more (a capture of the whole
/// fragment) shrinks back once only the smaller part shows. The texture
/// asked for holds the window the largest visible rect allows, so a window
/// moving under the same clips keeps its size class. Without anything
/// shown (no visible rect recorded) the window is the whole raster.
fn window_of(
	prev: Option<(Window, [u32; 2])>,
	seen: Seen,
	scale: f32,
	full: [u32; 2],
) -> (Window, [u32; 2]) {
	let t = crate::damage::TILE;
	let (mut at, mut px, mut cap) = ([0; 2], [0; 2], [0; 2]);
	for axis in 0..2 {
		let f = full[axis].max(1);
		let (lo, hi) = match seen.shown {
			Some(r) if axis == 0 => (r.x, r.right()),
			Some(r) => (r.y, r.bottom()),
			None => (0.0, f32::INFINITY),
		};
		// Float to int casts saturate (NaN to 0).
		let n0 = ((lo * scale).floor() as u32).saturating_sub(1).min(f - 1);
		let n1 = ((hi * scale).ceil() as u32)
			.saturating_add(1)
			.clamp(n0 + 1, f);
		let grown = |m: u32| {
			let a = n0.saturating_sub(m) / t * t;
			let b = n1.saturating_add(m).div_ceil(t).saturating_mul(t).min(f);
			(a, b)
		};
		let (lo2, hi2) = grown(2 * WINDOW_MARGIN);
		let kept = prev
			.map(|(w, e)| (w.at[axis], w.at[axis].saturating_add(e[axis])))
			.filter(|&(a, b)| a <= n0 && n1 <= b && lo2 <= a && b <= hi2);
		let (a, b) = kept.unwrap_or_else(|| grown(WINDOW_MARGIN));
		at[axis] = a;
		px[axis] = b - a;
		let reach = ((seen.reach[axis] * scale).ceil() as u32).saturating_add(2);
		cap[axis] = reach
			.saturating_add(2 * (WINDOW_MARGIN + t))
			.min(f)
			.next_multiple_of(2 * WINDOW_MARGIN)
			.min(f)
			.max(b - a);
	}
	(Window { at, cap }, px)
}

/// The tile hashes a frame target holding window `to` (`[x, y, w, h]`
/// texels of its full raster) starts from, its pixels drawn for window
/// `from` with tile hashes `prev`: a tile of `to` all of whose texels in
/// `to` lay in `from` keeps its hash, the others get [`STALE_TILE`], so the
/// damage that follows redraws them. `None` when the windows' origins are
/// not a whole number of tiles apart (their tiles cover other texels) or
/// `prev` is not of `from`'s tiles.
fn moved_tiles(prev: &[u64], from: [u32; 4], to: [u32; 4]) -> Option<Vec<u64>> {
	let t = crate::damage::TILE;
	let [fx, fy, fw, fh] = from;
	let [tx, ty, tw, th] = to;
	if !fx.abs_diff(tx).is_multiple_of(t) || !fy.abs_diff(ty).is_multiple_of(t) {
		return None;
	}
	let fnx = fw.div_ceil(t) as usize;
	if prev.len() != fnx * fh.div_ceil(t) as usize {
		return None;
	}
	let (nx, ny) = (tw.div_ceil(t), th.div_ceil(t));
	let mut out = Vec::with_capacity(nx as usize * ny as usize);
	for j in 0..ny {
		let y0 = ty + j * t;
		let y1 = (y0 + t).min(ty + th);
		for i in 0..nx {
			let x0 = tx + i * t;
			let x1 = (x0 + t).min(tx + tw);
			let held = x0 >= fx && y0 >= fy && x1 <= fx + fw && y1 <= fy + fh;
			out.push(if held {
				prev[((y0 - fy) / t) as usize * fnx + ((x0 - fx) / t) as usize]
			} else {
				STALE_TILE
			});
		}
	}
	Some(out)
}

/// The texels windows `a` and `b` (`[x, y, w, h]` of one full raster)
/// share: where they start in `a`, in `b`, and their extent; `None` when
/// they share none.
fn overlap(a: [u32; 4], b: [u32; 4]) -> Option<([u32; 2], [u32; 2], [u32; 2])> {
	let x0 = a[0].max(b[0]);
	let y0 = a[1].max(b[1]);
	let x1 = (a[0] + a[2]).min(b[0] + b[2]);
	let y1 = (a[1] + a[3]).min(b[1] + b[3]);
	(x1 > x0 && y1 > y0)
		.then(|| ([x0 - a[0], y0 - a[1]], [x0 - b[0], y0 - b[1]], [x1 - x0, y1 - y0]))
}

impl Fragments {
	/// The canvas of fragment `id`, if it has one.
	#[cfg(test)]
	pub(crate) fn get(&self, id: FragmentId) -> Option<&FragCanvas> {
		self.map.get(&id)
	}

	/// The canvas of fragment `id`, if it has one, to change.
	#[cfg(test)]
	pub(crate) fn get_mut(&mut self, id: FragmentId) -> Option<&mut FragCanvas> {
		self.map.get_mut(&id)
	}

	/// What fragment `id`'s canvas publishes now, if it has a target.
	pub(crate) fn published(&self, id: FragmentId) -> Option<&Arc<Published>> {
		self.map.get(&id)?.published.as_ref()
	}

	/// Bumped whenever a frame renders canvases: what a canvas published
	/// before may since have been drawn over or replaced.
	pub(crate) const fn epoch(&self) -> u64 {
		self.epoch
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
		// Renderer-wide cache and raster changes can dirty every canvas.
		self.scheduling.graph.frame = None;
		self.map.values_mut().map(|f| &mut f.canvas)
	}

	/// Decides which canvases of the fragments `scene` draws where they can
	/// show (within `bounds`, the logical rect the scene's target covers,
	/// outside transparent layers; nested ones included) plan this frame,
	/// and orders them by dependency. Only references that can show count
	/// toward a canvas's raster scale and keep it alive ([`Self::end_frame`]).
	/// Each canvas rasters only the window of its fragment the references
	/// show, with a margin ([`window_of`]; what a reference shows is its
	/// clips' bounds, and a canvas's own references show only what lies in
	/// its window). A canvas plans when its recording (version, size),
	/// raster scale, window or drawn image contents changed, its last plan
	/// missed glyphs or its caches were dropped; it then redraws only its
	/// damaged tiles (and a moved window only what it did not hold). A
	/// canvas whose only reason is that fragments it draws plan is
	/// scheduled too, but plans only when one of them then shows something
	/// new ([`Self::settle`]). When one frame references several versions
	/// of an id, the newest plans and every reference shows it. `scale` is
	/// the frame's device scale, which caps every canvas's raster scale.
	///
	/// With [`Compose::Present`], a scene whose top-level fragments the
	/// present pass can draw itself ([`Hoisting`]) schedules them as its
	/// [`Schedule::pieces`]: the fragments that only place others get no
	/// canvas, those that draw under the ones they reference plan without
	/// them, and so does the frame's own canvas. It falls back to the
	/// frame's canvas compositing them when a piece would not raster at the
	/// frame's scale or a canvas that hoists is referenced elsewhere too.
	///
	/// Window frames keep their recording and visibility graph. A stable
	/// graph only checks invalidated canvases and follows their parent
	/// edges; placement changes recompute visibility, topology changes
	/// rediscover recordings, and side renders always do both.
	pub(crate) fn schedule(
		&mut self,
		sh: &Shared,
		device: &wgpu::Device,
		scene: &Scene,
		bounds: Rect,
		scale: f32,
		compose: Compose,
	) -> Schedule {
		// Planning writes to the queue (glyphs, images), which the passes of
		// the frame before must not see.
		#[cfg(not(target_arch = "wasm32"))]
		debug_assert!(self.ahead.is_none(), "a frame plans once the last one's passes are submitted");
		let Self { map, born, newest, scheduling, .. } = self;
		let mut out = std::mem::take(&mut scheduling.spare);
		out.clear_plans();
		let inputs = GraphFrame {
			bounds: [bounds.x, bounds.y, bounds.w, bounds.h].map(f32::to_bits),
			scale: scale.to_bits(),
			compose,
		};
		scheduling.side = compose == Compose::Canvas;
		let mut work = SchedulingWork { sh, device, map, born, scale, now: None };
		let reuse = if scheduling.side {
			ReuseGraph::Neither
		} else {
			scheduling.graph.reuse(scene, inputs, sh, newest, &mut out)
		};
		if matches!(reuse, ReuseGraph::Visibility) {
			scheduling.plan_graph(&mut work, &mut out, false);
			return out;
		}

		out.clear_composition();
		let Scheduling {
			all,
			stack,
			visited,
			wanted,
			views,
			kids,
			kid_ids,
			done,
			clips,
			graph,
			..
		} = scheduling;
		graph.frame = None;
		#[cfg(test)]
		{
			graph.walks += 1;
		}
		if matches!(reuse, ReuseGraph::Neither) {
			graph.versions_known = false;
			graph.root_refs.clear();
			graph.publications.clear();
			graph.repeated.clear();
			out.latest.clear();
			#[cfg(test)]
			{
				graph.discoveries += 1;
			}
			latest_versions(scene, 0, newest, &mut out.latest, &mut graph.repeated);
			all.clear();
			stack.clear();
			visited.clear();
			post_order(scene, &out.latest, stack, visited, all);
		}
		let Schedule { latest, direct, pieces, hoists, .. } = &mut out;
		let _span = tracing::trace_span!("schedule_fragments", fragments = latest.len()).entered();
		// Raster scales, parents first: a fragment's references draw at its
		// own canvas's scale.
		let max = sh.max_dim as f32;
		let want = |wanted: &mut FxHashMap<FragmentId, (f32, Seen)>,
		            f: &Arc<Fragment>,
		            s: f32,
		            visible: Rect| {
			let (w, seen) = wanted.entry(f.id).or_default();
			*w = w.max(s);
			seen.add(visible, f.size);
		};
		// Whether the present pass draws the scene's top-level fragments: its
		// commands from the first reference on then only clip and reference.
		if compose.hoists() && bounds.x == 0.0 && bounds.y == 0.0 {
			let frame_px = [bounds.w, bounds.h].map(|v| (v * scale).round() as i32);
			stack.clear();
			clips.clear();
			let mut hoisting = Hoisting {
				latest: &*latest,
				scale,
				stack: &mut *stack,
				clips: &mut *clips,
				pieces: &mut *pieces,
				hoists: &mut *hoists,
			};
			*direct = hoisting.walk(scene, None, [0; 2], [0, 0, frame_px[0], frame_px[1]]);
		}
		let mut stable;
		loop {
			stable = true;
			let composed = *direct;
			wanted.clear();
			if composed {
				// A piece is a reference drawn 1:1 showing what its clip leaves.
				for piece in pieces.iter() {
					let Some(frag) = latest.get(&piece.id) else {
						continue;
					};
					let [x0, y0, x1, y1] = piece.clip;
					let visible = Rect::new(
						(x0 - piece.at[0]) as f32 / scale,
						(y0 - piece.at[1]) as f32 / scale,
						(x1 - x0) as f32 / scale,
						(y1 - y0) as f32 / scale,
					);
					want(&mut *wanted, frag, scale, visible);
				}
			} else {
				crate::plan::fragment_refs(
					scene,
					bounds,
					scale,
					scale,
					max,
					&sh.slots,
					&mut |f, s, visible| {
						want(&mut *wanted, f, s, visible);
					},
				);
			}
			views.clear();
			kids.clear();
			kid_ids.clear();
			done.clear();
			// A canvas that hoists is referenced elsewhere too: that reference
			// needs it whole.
			let mut clash = false;
			for &id in all.iter().rev() {
				done.insert(id);
				let frag = &latest[&id];
				let (s, seen) = wanted.get(&id).copied().unwrap_or_default();
				let prev = work.map.get(&id);
				let prior = prev.map(|p| (p.ideal, p.scale));
				let Some((ideal, raster, full)) = raster_of(prior, s, scale, frag.size, max)
				else {
					continue;
				};
				if prior.is_some_and(|(old_ideal, _)| old_ideal != ideal) {
					// Motion may have kept a coarser raster. Even if no inputs
					// change next frame, that frame settles at the exact scale.
					stable &= raster_of(Some((ideal, raster)), s, scale, frag.size, max)
						.is_some_and(|(_, next, _)| next == raster);
				}
				// Only what shows of its full raster, the last window while it
				// holds that (same scale, a target to keep).
				let last = prev
					.filter(|p| p.scale == raster && p.published.is_some())
					.map(|p| (p.window, p.px));
				let (window, px) = window_of(last, seen, raster, full);
				views.insert(id, (ideal, raster, window, px));
				let first = kid_ids.len();
				// Every reference of a canvas that hoists is a piece of its own.
				if composed && hoists.contains(&id) {
					kids.insert(id, first..first);
					continue;
				}
				// Its references show only what lies in its window.
				let local = Rect::new(
					window.at[0] as f32 / raster,
					window.at[1] as f32 / raster,
					px[0] as f32 / raster,
					px[1] as f32 / raster,
				);
				crate::plan::fragment_refs(
					&frag.scene,
					local,
					raster,
					scale,
					max,
					&sh.slots,
					&mut |f, s, v| {
						if done.contains(&f.id) {
							return;
						}
						clash |= composed && hoists.contains(&f.id);
						want(&mut *wanted, f, s, v);
						if !kid_ids[first..].contains(&f.id) {
							kid_ids.push(f.id);
						}
					},
				);
				kids.insert(id, first..kid_ids.len());
			}
			// The present pass copies texels: every piece rasters at the
			// frame's scale, or the frame's own canvas composites as ever.
			let scaled = |p: &Piece| views.get(&p.id).is_some_and(|v| v.1 != scale);
			if composed && (clash || pieces.iter().any(scaled)) {
				*direct = false;
				pieces.clear();
				hoists.clear();
				continue;
			}
			break;
		}
		graph.nodes.retain(|id, _| views.contains_key(id));
		graph.geometry.clear();
		graph.image_users.clear();
		graph.slot_users.clear();
		#[cfg(feature = "custom-gpu")]
		graph.node_users.clear();
		graph.check.clear();
		graph.retry.clear();
		if !scheduling.side {
			graph.membership_changed = true;
			graph.visible.clear();
			graph.visible.extend(views.keys());
			graph.remember_root(scene, inputs, stable);
			graph.read_slots(scene, &sh.slots);
		}
		graph.epochs = [sh.image_epoch, sh.slots.epoch()];
		for (order, &id) in all.iter().enumerate() {
			let Some(&view) = views.get(&id) else {
				continue;
			};
			let hoists = *direct && hoists.contains(&id);
			let node = graph.nodes.entry(id).or_insert_with(|| GraphNode {
				order,
				view,
				hoists,
				kids: Vec::new(),
				parents: Vec::new(),
			});
			node.order = order;
			node.view = view;
			node.hoists = hoists;
			node.parents.clear();
			node.kids.clear();
			if let Some(run) = kids.get(&id) {
				node
					.kids
					.extend(kid_ids[run.clone()].iter().filter(|k| views.contains_key(*k)));
			}
			if !scheduling.side {
				graph.read_slots(&latest[&id].scene, &sh.slots);
			}
		}
		for (&parent, run) in kids.iter() {
			for child in &kid_ids[run.clone()] {
				if let Some(node) = graph.nodes.get_mut(child) {
					node.parents.push(parent);
				}
			}
		}
		scheduling.plan_graph(&mut work, &mut out, true);
		out
	}

	/// The serial prepass of every canvas `schedule` plans
	/// ([`Canvas::prepare_recording`]: a recording planned again unchanged
	/// reuses its last prepass).
	pub(crate) fn prepare(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		glyphs: &mut dyn GlyphSource,
		schedule: &Schedule,
	) {
		for id in &schedule.order {
			if let (Some(f), Some(recording)) = (self.map.get_mut(id), schedule.latest.get(id)) {
				f.canvas.prepare_paths(sh, gpu, &recording.scene, f.scale);
				f.uploads = f
					.canvas
					.prepare_recording(sh, gpu, recording, f.deps, glyphs);
			}
		}
	}

	/// The canvases of `level` (of `schedule`) that plan, once the levels
	/// below it rendered: a canvas scheduled only because canvases it draws
	/// plan ([`Schedule::waits`]) plans only when one of them now shows
	/// something new ([`Shown`]: pixels, size, raster scale, window;
	/// one dropped mid-frame counts as new). The others keep their last
	/// plan and drop the view scheduled for them. Called by
	/// [`Self::render`] before each level.
	pub(crate) fn settle(&mut self, schedule: &Schedule, level: &[FragmentId]) -> Vec<FragmentId> {
		let mut out = Vec::with_capacity(level.len());
		for &id in level {
			let new = schedule.waits.get(&id).is_none_or(|run| {
				schedule.waiting[run.clone()].iter().any(|k| {
					let before = schedule.shown.get(k).copied().flatten();
					self.map.get(k).is_none_or(|f| Shown::of(f) != before)
				})
			});
			if new {
				out.push(id);
			} else if let Some(f) = self.map.get_mut(&id) {
				tracing::trace!(?id, "fragment canvas kept: what it draws shows nothing new");
				f.next = None;
			}
		}
		out
	}

	/// Plans, uploads and encodes every canvas `schedule` plans, level by
	/// level (each level [`Self::settle`]d first): the level's read-only
	/// canvases [`offload`] picks by their cost estimates on the interactive
	/// pool, each into a command buffer of its own, while the caller's
	/// thread renders the other ones, then the level's canvases that upload
	/// while planning, on the caller's thread with write access to `sh`.
	/// Every canvas the caller's thread renders records into one shared
	/// encoder ([`Rendered::encoder`]), finished early only before a level's
	/// worker buffers (which must follow every level below in submission)
	/// and else left open for the frame's own canvas. The first render pass
	/// in submission order takes the frame's start timestamp `stamp`.
	pub(crate) fn render(
		&mut self,
		sh: &mut SharedRef,
		gpu: &Gpu,
		schedule: &Schedule,
		stamp: Option<&Stamp>,
	) -> Rendered {
		let mut out = Rendered::default();
		// The glyphs every prepass placed (the frame's own canvas included)
		// upload before any canvas plans or samples the atlas.
		let atlas = &mut shared_mut(sh).atlas;
		if atlas.has_pending_uploads() {
			let uploads = out.uploads.get_or_insert_with(|| uploads_encoder(&gpu.device));
			atlas.encode_uploads(&gpu.device, uploads);
		}
		if schedule.order.is_empty() {
			return out;
		}
		let _span =
			tracing::trace_span!("render_fragments", canvases = schedule.order.len()).entered();
		let mut stamp = stamp;
		self.epoch += 1;
		// What the canvases publish, listed once and kept current level by
		// level: a level changes only what its own canvases publish.
		let mut views = Arc::new(self.views());
		for level in &schedule.levels {
			let level = self.settle(schedule, level);
			if level.is_empty() {
				continue;
			}
			let (writers, local): (Vec<FragmentId>, Vec<FragmentId>) = level
				.iter()
				.partition(|id| self.map.get(*id).is_some_and(|f| f.uploads));
			#[cfg(not(target_arch = "wasm32"))]
			let local =
				self.render_offloaded(sh, &gpu.device, &views, schedule, local, &mut stamp, &mut out);
			for &id in &local {
				let mut access = Access::Read(sh);
				self.render_local(&mut access, &gpu.device, &views, schedule, id, &mut stamp, &mut out);
			}
			for &id in &writers {
				let mut access = Access::Write(shared_mut(sh), gpu);
				self.render_local(&mut access, &gpu.device, &views, schedule, id, &mut stamp, &mut out);
			}
			// The planners dropped their handles before reporting.
			match Arc::get_mut(&mut views) {
				Some(views) => self.republish(views, &level),
				None => views = Arc::new(self.views()),
			}
		}
		out.views = Arc::into_inner(views);
		out
	}

	/// Brings `views` up to what the canvases of `level` publish after they
	/// rendered: each one's new target, or none for a canvas without one or
	/// dropped mid-frame. Every other canvas publishes what it did before
	/// the level, so `views` then equals [`Self::views`].
	fn republish(&self, views: &mut FragViews, level: &[FragmentId]) {
		for id in level {
			match self.map.get(id).and_then(|f| f.published.as_ref()) {
				Some(published) => {
					views.0.insert(*id, Arc::clone(published));
				},
				None => {
					views.0.remove(id);
				},
			}
		}
	}

	/// [`FragCanvas::render`] of the scheduled canvas `id` on the caller's
	/// thread into `out`'s open encoder (opened when none is), its upload
	/// into `out`'s upload encoder; the canvas takes the start timestamp
	/// `stamp` when no pass took it yet.
	fn render_local(
		&mut self,
		sh: &mut Access<'_>,
		device: &wgpu::Device,
		views: &FragViews,
		schedule: &Schedule,
		id: FragmentId,
		stamp: &mut Option<&Stamp>,
		out: &mut Rendered,
	) {
		let (Some(recording), Some(f)) = (schedule.latest.get(&id), self.map.get_mut(&id)) else {
			return;
		};
		// A canvas that hoists composites none of the fragments it references:
		// the present pass draws them over it.
		let none = FragViews::default();
		let views = if schedule.hoists.contains(&id) {
			&none
		} else {
			views
		};
		let encoder = out.encoder.get_or_insert_with(|| {
			device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
				label: Some("stencil frame"),
			})
		});
		let mut writes = stamp.map(Stamp::writes);
		let uploads = Some(&mut out.uploads);
		let recorded = f.render(sh, device, views, id, recording, uploads, encoder, &mut writes);
		if stamp.is_some() && writes.is_none() {
			*stamp = None;
			out.stamped = true;
		}
		out.members.push((id, recorded.passes));
		out.passes += recorded.passes;
		out.draws += recorded.draws;
		out.replayed += u32::from(recorded.replayed);
		out.planned.push(id);
	}

	/// Finishes `encoder`, the frame's last command buffer: `rendered`'s
	/// open encoder continued with the frame's own canvas (`passes` render
	/// passes of it, the drawable pass included when it holds one), else
	/// that canvas's alone. Submits it after `rendered`'s buffers, all after
	/// `rendered`'s upload encoder, and charges the fragment canvases
	/// recorded into it their share of the finish (the uploads' included,
	/// [`Self::charge`]). The buffer the courier finished early
	/// ([`Self::finish_early`]) goes between `rendered`'s buffers and the
	/// last, where its passes were recorded, and is awaited here. `present`:
	/// the drawable `encoder` renders is presented next
	/// ([`Rendered::submit`]).
	pub(crate) fn submit(
		&mut self,
		queue: &wgpu::Queue,
		rendered: Rendered,
		encoder: wgpu::CommandEncoder,
		passes: u32,
		present: bool,
	) {
		let finished = rendered.submit(queue, encoder, present);
		self.charge_finished(&finished, passes);
	}

	/// Charges the fragment canvases their shares of finishing the command
	/// buffers they were recorded into ([`Self::charge`]): the frame's last,
	/// which also holds `passes` render passes of the frame's own canvas,
	/// and the one finished early.
	fn charge_finished(&mut self, finished: &Finished, passes: u32) {
		let (members, ms) = &finished.last;
		let passes = passes + members.iter().map(|&(_, p)| p).sum::<u32>();
		self.charge(members, *ms, passes);
		if let Some((members, ms)) = &finished.early {
			self.charge(members, *ms, members.iter().map(|&(_, p)| p).sum());
		}
	}

	/// [`Self::submit`] on the courier thread, for a frame whose last pass
	/// waits (for a drawable): the caller goes on while the passes are
	/// finished and submitted, in the order handed over. [`Self::land`]
	/// must come before anything that has to follow them in submission
	/// (another submission, a queue write, mapping the frame buffers they
	/// read again at the end of the frame). Submits here when the courier
	/// cannot start, during setup ([`Self::end_setup`]) and always on
	/// wasm32.
	pub(crate) fn submit_ahead(
		&mut self,
		queue: &wgpu::Queue,
		rendered: Rendered,
		encoder: wgpu::CommandEncoder,
		passes: u32,
	) {
		#[cfg(not(target_arch = "wasm32"))]
		{
			self.land();
			if !self.past_setup {
				self.submit(queue, rendered, encoder, passes, false);
				return;
			}
			let cargo = Outgoing { queue: queue.clone(), rendered, encoder, show: None };
			self.send_ahead(cargo, passes);
		}
		#[cfg(target_arch = "wasm32")]
		self.submit(queue, rendered, encoder, passes, false);
	}

	/// [`Self::submit_ahead`] for a window frame whose `encoder` also holds
	/// the final pass into the drawable `frame`: the courier presents
	/// `frame` once its passes are submitted, so neither their submission
	/// nor a present that waits on the GPU (Android's does, for the frame
	/// before) holds the caller. [`Self::land`] returns once it is
	/// presented, and so does [`Showing::wait`], for the surface. `None`
	/// when it was submitted and presented here instead: the courier cannot
	/// start, or a window is setting up ([`Self::end_setup`]).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn show_ahead(
		&mut self,
		queue: &wgpu::Queue,
		rendered: Rendered,
		encoder: wgpu::CommandEncoder,
		passes: u32,
		frame: wgpu::SurfaceTexture,
	) -> Option<Showing> {
		self.land();
		if !self.past_setup {
			self.submit(queue, rendered, encoder, passes, true);
			queue.present(frame);
			return None;
		}
		let cargo = Outgoing { queue: queue.clone(), rendered, encoder, show: Some(frame) };
		self.send_ahead(cargo, passes)
	}

	/// Hands `cargo`, a frame with `passes` render passes of its own canvas,
	/// to the courier; `None` when the courier cannot start and it ran here.
	#[cfg(not(target_arch = "wasm32"))]
	fn send_ahead(&mut self, cargo: Outgoing, passes: u32) -> Option<Showing> {
		let flight = Flight::new(cargo);
		let fly = Arc::clone(&flight);
		let sent = self.courier.send(fly);
		self.ahead = Some((Arc::clone(&flight), passes));
		if !sent {
			self.land();
			return None;
		}
		Some(Showing(flight))
	}

	/// Whether a window frame was finished and submitted on the caller's
	/// thread ([`Self::end_setup`]): the courier takes the next ones.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) const fn past_setup(&self) -> bool {
		self.past_setup
	}

	/// Returns once the passes [`Self::submit_ahead`] handed to the courier
	/// are submitted, and the frame [`Self::show_ahead`] handed it
	/// presented (running them here when it has not started them), and
	/// charges the fragment canvases as [`Self::submit`] does. Nothing to
	/// wait for is free.
	pub(crate) fn land(&mut self) {
		#[cfg(not(target_arch = "wasm32"))]
		{
			let Some((flight, passes)) = self.ahead.take() else {
				return;
			};
			let _span = tracing::trace_span!("land").entered();
			match flight.land() {
				Some(finished) => self.charge_finished(&finished, passes),
				None => tracing::error!("submitting a frame's passes panicked; they are dropped"),
			}
		}
	}

	/// Hands the encoder `out`'s canvases recorded into on the caller's
	/// thread to the courier to finish, when they began at least
	/// [`EARLY_PASSES`] render passes: wgpu replays every pass into the
	/// backend at finish, most of a frame's submission cost, which then
	/// runs while the caller plans and records the frame's own canvas into
	/// an encoder of its own ([`Rendered::take_encoder`]). Its buffer keeps
	/// its place in submission ([`Rendered::submit`]). Called once every
	/// level rendered.
	pub(crate) fn finish_early(&mut self, out: &mut Rendered) {
		#[cfg(not(target_arch = "wasm32"))]
		{
			let passes: u32 = out.members.iter().map(|&(_, p)| p).sum();
			if !self.past_setup || passes < EARLY_PASSES {
				return;
			}
			let Some(encoder) = out.encoder.take() else {
				return;
			};
			let flight = Flight::new(Passes(encoder));
			let fly = Arc::clone(&flight);
			// Unsent (no courier), it is finished where it is submitted.
			self.courier.send(fly);
			out.early = Some(Early { flight, members: std::mem::take(&mut out.members) });
		}
		#[cfg(target_arch = "wasm32")]
		let _ = out;
	}

	/// Lets the frames that follow use the courier thread
	/// ([`Self::finish_early`], [`Self::submit_ahead`]): called once a
	/// window frame was finished and submitted on the caller's thread. A
	/// renderer's first frames are a window's setup, drawn under error
	/// scopes that catch only what the caller's thread raises
	/// ([`crate::ErrorScope`]), so they stay on it.
	pub(crate) fn end_setup(&mut self) {
		#[cfg(not(target_arch = "wasm32"))]
		{
			self.past_setup = true;
		}
	}

	/// Takes back the frame's schedule once its canvases rendered. A window
	/// retains the recording and visibility graph; side renders release theirs.
	pub(crate) fn recycle(&mut self, mut schedule: Schedule) {
		let Scheduling { graph, side, spare, .. } = &mut self.scheduling;
		if *side {
			schedule.clear_graph();
		} else {
			for &id in &schedule.order {
				match self.map.get(&id) {
					Some(f) if f.canvas.full_redraw || !f.complete => {
						graph.retry.insert(id);
					},
					// A panicked planning job dropped the canvas and its old
					// raster/window state. Rebuild from what is left.
					None => graph.frame = None,
					_ => {},
				}
			}
		}
		schedule.clear_plans();
		*spare = schedule;
	}

	/// Adds `ms`, the time finishing a command buffer of `passes` render
	/// passes took, to the costs of `members` (canvases recorded into it,
	/// with the passes each began) by their share of those passes (evenly
	/// when it began none).
	fn charge(&mut self, members: &[(FragmentId, u32)], ms: f64, passes: u32) {
		let n = members.len().max(1) as f64;
		for &(id, p) in members {
			let share = if passes == 0 {
				1.0 / n
			} else {
				f64::from(p) / f64::from(passes)
			};
			if let Some(cost) = self.map.get_mut(&id).and_then(|f| f.cost.as_mut()) {
				*cost += ms * share;
			}
		}
	}

	/// Finishes `out`'s open encoder, if any, into its next command buffer
	/// (a level's worker buffers must follow it) and charges the canvases
	/// recorded into it their share of the finish ([`Self::charge`]).
	#[cfg(not(target_arch = "wasm32"))]
	fn cut(&mut self, out: &mut Rendered) {
		let Some(encoder) = out.encoder.take() else {
			return;
		};
		let start = web_time::Instant::now();
		out.buffers.push(finish_passes(encoder));
		let ms = ms_since(start);
		let passes = out.members.iter().map(|&(_, p)| p).sum();
		self.charge(&out.members, ms, passes);
		out.members.clear();
	}

	/// Renders a level's read-only canvases `readers` concurrently when
	/// [`offload`] sends some of them, by their cost estimates, to the
	/// planning threads: those there and the rest on the caller's thread
	/// ([`Self::render_parallel`]).
	/// Returns the canvases left to render in turn on the caller's thread:
	/// none when the level went parallel, else all of `readers`.
	#[cfg(not(target_arch = "wasm32"))]
	fn render_offloaded(
		&mut self,
		sh: &Arc<Shared>,
		device: &wgpu::Device,
		views: &Arc<FragViews>,
		schedule: &Schedule,
		mut readers: Vec<FragmentId>,
		stamp: &mut Option<&Stamp>,
		out: &mut Rendered,
	) -> Vec<FragmentId> {
		if readers.len() < 2 {
			return readers;
		}
		let costs: Vec<f64> = readers
			.iter()
			.map(|id| self.map.get(id).map_or_default(FragCanvas::estimate))
			.collect();
		let off = offload(&costs, self.planners.lanes);
		if !off.contains(&true) {
			return readers;
		}
		let mut at = off.iter();
		let remote: Vec<FragmentId> = readers
			.extract_if(.., |_| at.next() != Some(&false))
			.collect();
		tracing::trace!(remote = remote.len(), caller = readers.len(), "fragment level in parallel");
		self.render_parallel(sh, device, views, schedule, (&remote, &readers), stamp, out);
		Vec::new()
	}

	/// Renders one level's read-only canvases concurrently: `remote` as
	/// jobs of the planning threads ([`Planners`], started on the first such
	/// level), each into a command buffer of its own, and `local` on the
	/// caller's thread meanwhile, into `out`'s open encoder, after which the
	/// caller runs the jobs no planning thread started yet itself and waits,
	/// parked, for those running ([`Batch`]). That encoder is cut first: the
	/// jobs' buffers follow every level below in submission (and precede the
	/// encoder opened next, which holds this level's later canvases, the
	/// levels above and the frame's own canvas).
	/// The first canvas sent takes the start timestamp `stamp` when no pass
	/// took it yet; the jobs' buffers go out in send order. A
	/// canvas whose plan panicked in a job is dropped (the next frame
	/// plans it anew).
	#[cfg(not(target_arch = "wasm32"))]
	fn render_parallel(
		&mut self,
		sh: &Arc<Shared>,
		device: &wgpu::Device,
		views: &Arc<FragViews>,
		schedule: &Schedule,
		(remote, local): (&[FragmentId], &[FragmentId]),
		stamp: &mut Option<&Stamp>,
		out: &mut Rendered,
	) {
		self.cut(out);
		let mut results: Vec<Option<(FragmentId, Encoded)>> =
			std::iter::repeat_with(|| None).take(remote.len()).collect();
		let batch = self.planners.start();
		// The planners idle between levels: none contends for the lock here.
		let mut pending = batch.pending.lock();
		for (slot, &id) in remote.iter().enumerate() {
			let Some(recording) = schedule.latest.get(&id) else {
				continue;
			};
			let Some(frag) = self.map.remove(&id) else {
				continue;
			};
			pending.queued.push(Job {
				slot,
				id,
				frag,
				recording: Arc::clone(recording),
				sh: Arc::clone(sh),
				views: if schedule.hoists.contains(&id) {
					Arc::default()
				} else {
					Arc::clone(views)
				},
				device: device.clone(),
				stamp: stamp.take().cloned(),
			});
		}
		// Popped from the back: the lowest slots start first.
		pending.queued.reverse();
		let jobs = pending.queued.len();
		drop(pending);
		// One parked planner per job, at most all of them.
		for _ in 0..jobs {
			batch.ready.notify_one();
		}
		for &id in local {
			self.render_local(&mut Access::Read(sh), device, views, schedule, id, stamp, out);
		}
		// Rather than wait for a planner to wake, run what none started.
		while let Some(job) = batch.reclaim() {
			self.finish(job.run(), &mut results);
		}
		let mut pending = batch.wait();
		for done in pending.done.drain(..) {
			self.finish(done, &mut results);
		}
		drop(pending);
		for (id, (buffer, recorded, stamped)) in results.into_iter().flatten() {
			out.buffers.push(buffer);
			out.passes += recorded.passes;
			out.draws += recorded.draws;
			out.replayed += u32::from(recorded.replayed);
			out.stamped |= stamped;
			out.planned.push(id);
		}
	}

	/// Takes a job's canvas back and records its result in its slot.
	#[cfg(not(target_arch = "wasm32"))]
	fn finish(&mut self, done: Done, results: &mut [Option<(FragmentId, Encoded)>]) {
		let Done { slot, id, out } = done;
		if let Some((frag, result)) = out {
			self.map.insert(id, frag);
			if let Some(r) = results.get_mut(slot) {
				*r = Some((id, result));
			}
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

	/// Ends `frame` for the canvases planned in it and ages the free pool
	/// targets of the others. With `evict` (a window frame), the canvases no
	/// reference of the frame drew stay unplanned, their targets and caches
	/// kept for when they show again (their multisampled shadows dropped:
	/// the next plan loads from the target), but only within the budget of
	/// [`Self::trim`].
	pub(crate) fn end_frame(&mut self, sh: &Shared, frame: u64, evict: bool) {
		// Ending a frame maps its frame buffers again, which a submission
		// still to come could not read.
		#[cfg(not(target_arch = "wasm32"))]
		debug_assert!(self.ahead.is_none(), "a frame ends once its passes are submitted");
		let graph = &mut self.scheduling.graph;
		let now = evict.then(Instant::now);
		let previous = now.and_then(|now| graph.last_window.replace(now));
		let changed = evict && std::mem::take(&mut graph.membership_changed);
		for (&id, f) in &mut self.map {
			if f.planned == frame {
				f.canvas.end_frame(sh, frame);
			} else {
				f.canvas.age_pool(sh, frame);
			}
			if changed {
				let visible = graph.visible.contains(&id);
				if f.on_screen && !visible && let Some(last) = previous {
					f.shown = f.shown.max(last);
				}
				f.on_screen = visible;
			}
			if evict && !f.on_screen {
				f.canvas.drop_shadows();
			}
		}
		if let Some(now) = now {
			self.trim(sh, now);
		}
	}

	/// Takes the cache policy of `options`: the budget of the canvases a
	/// window frame did not draw, and the planning threads' count until
	/// they start. Called with every frame's options, so it only copies.
	pub(crate) fn set_options(&mut self, options: &RenderOptions) {
		self.retain = Retention::of(options);
		#[cfg(not(target_arch = "wasm32"))]
		self.planners.set_max(options.planner_lanes);
	}

	/// Between frames, drops the canvases the last window frame did not draw
	/// beyond the most recently drawn within their [`Retention`] at `now`
	/// ([`retained`]), their targets handed to the renderer-wide recycler.
	/// Returns how long until the oldest left outlives the age (`None`:
	/// none is left).
	pub(crate) fn trim(&mut self, sh: &Shared, now: Instant) -> Option<Duration> {
		let Self { map, hidden, retain, .. } = self;
		hidden.clear();
		hidden.extend(
			map.iter()
				.filter(|(_, f)| !f.on_screen)
				.map(|(&id, f)| Hidden { id, shown: f.shown, bytes: f.canvas.resident_bytes() }),
		);
		let keep = retained(now, retain.bytes, retain.age, &mut hidden[..]);
		for h in &hidden[keep..] {
			if let Some(mut f) = map.remove(&h.id) {
				tracing::debug!(
					id = ?h.id,
					bytes = h.bytes,
					hidden_s = now.saturating_duration_since(h.shown).as_secs_f64(),
					"fragment canvas dropped"
				);
				f.canvas.recycle_into(&sh.recycler);
			}
		}
		let oldest = hidden[..keep].last()?;
		Some(
			retain
				.age
				.saturating_sub(now.saturating_duration_since(oldest.shown)),
		)
	}

	/// Draws `fragment` for its id wherever a scene references an older
	/// version, until a newer one is published or the id is removed: a
	/// parent's recording kept while the fragment recorded alone shows it.
	pub(crate) fn publish(&mut self, fragment: &Arc<Fragment>) {
		let newer = self
			.newest
			.get(&fragment.id)
			.is_none_or(|known| known.version < fragment.version);
		if newer {
			self.newest.insert(fragment.id, Arc::clone(fragment));
			self.scheduling.graph.publications.insert(fragment.id);
		}
	}

	/// What the canvases hold, those the last window frame drew and the
	/// others, and each canvas, most first.
	pub(crate) fn memory(&self) -> (CanvasMemory, CanvasMemory, Vec<FragmentMemory>) {
		let (mut shown, mut hidden) = (CanvasMemory::default(), CanvasMemory::default());
		let mut each: Vec<FragmentMemory> = self
			.map
			.iter()
			.map(|(&id, f)| {
				let bytes = f.canvas.memory();
				if f.on_screen { &mut shown } else { &mut hidden }.add(&bytes);
				FragmentMemory { id, px: f.px, scale: f.scale, on_screen: f.on_screen, bytes }
			})
			.collect();
		each.sort_unstable_by(|a, b| {
			b.bytes
				.total()
				.cmp(&a.bytes.total())
				.then(a.id.get().cmp(&b.id.get()))
		});
		(shown, hidden, each)
	}

	/// Between frames, drops fragment `id`'s canvas, its targets handed to
	/// the renderer-wide recycler, and its published recording.
	pub(crate) fn remove(&mut self, sh: &Shared, id: FragmentId) {
		let Scheduling { graph, spare, .. } = &mut self.scheduling;
		graph.publications.remove(&id);
		if self.newest.remove(&id).is_some() && spare.latest.contains_key(&id) {
			// Discard the published recording and any recordings it alone
			// reached now, rather than pinning them until another window frame.
			spare.clear_graph();
			graph.root_refs.clear();
			graph.versions_known = false;
		}
		if graph.nodes.contains_key(&id) {
			graph.frame = None;
		}
		if let Some(mut f) = self.map.remove(&id) {
			tracing::debug!(?id, bytes = f.canvas.resident_bytes(), "fragment canvas removed");
			f.canvas.recycle_into(&sh.recycler);
		}
	}
}

/// A fragment canvas to plan, upload and encode in a planning job, with
/// everything it reads.
#[cfg(not(target_arch = "wasm32"))]
struct Job {
	/// Its place among the level's offloaded buffers (submission order).
	slot:      usize,
	id:        FragmentId,
	frag:      FragCanvas,
	recording: Arc<Fragment>,
	sh:        Arc<Shared>,
	views:     Arc<FragViews>,
	device:    wgpu::Device,
	stamp:     Option<Stamp>,
}

/// The renderer's dedicated planning threads, [`lanes`] of them, which
/// render the canvases a parallel level hands over
/// ([`Fragments::render_parallel`]): started on the first such level,
/// parked on [`Batch::ready`] while no job is queued (never spinning or
/// yielding) and joined on drop.
#[cfg(not(target_arch = "wasm32"))]
struct Planners {
	/// The jobs and results shared with the threads.
	batch:   Arc<Batch>,
	/// The threads (`None`: not started yet).
	threads: Option<Vec<std::thread::JoinHandle<()>>>,
	/// Threads [`offload`] plans a level's handed-over canvases on and
	/// [`Self::start`] starts ([`lanes`]); fixed once they started.
	lanes:   usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for Planners {
	/// Not started, sized by [`RenderOptions::default`].
	fn default() -> Self {
		Self {
			batch:   Arc::default(),
			threads: None,
			lanes:   lanes(RenderOptions::default().planner_lanes),
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Planners {
	/// Sizes the threads by [`RenderOptions::planner_lanes`] `max` while
	/// they have not started; started ones stay as they are.
	fn set_max(&mut self, max: usize) {
		if self.threads.is_none() {
			self.lanes = lanes(max);
		}
	}

	/// The batch the threads serve, starting them when they are not yet. A
	/// thread the OS refuses only means fewer helpers: the caller runs every
	/// job none started.
	fn start(&mut self) -> Arc<Batch> {
		let Self { batch, threads, lanes } = self;
		threads.get_or_insert_with(|| {
			(0..*lanes)
				.filter_map(|i| {
					let batch = Arc::clone(batch);
					stencil_thread::Builder::new(format!("frag-planner-{i}"), Qos::Interactive)
						.spawn(move || batch.work())
						.inspect_err(|err| tracing::warn!(%err, "cannot start a planner"))
						.ok()
				})
				.collect()
		});
		Arc::clone(batch)
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Planners {
	fn drop(&mut self) {
		let Some(threads) = self.threads.take() else {
			return;
		};
		self.batch.pending.lock().stop = true;
		self.batch.ready.notify_all();
		for thread in threads {
			if thread.join().is_err() {
				tracing::error!("a fragment planning thread panicked");
			}
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Debug for Planners {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let threads = self.threads.as_ref().map(Vec::len);
		f.debug_struct("Planners")
			.field("threads", &threads)
			.finish_non_exhaustive()
	}
}

/// The planning jobs of the level in progress, shared by the [`Planners`]
/// and the caller, which takes back the jobs no planner started once its
/// own canvases are done and then waits (parked, never spinning or
/// yielding) only for the jobs running. Between levels it is empty.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Batch {
	pending: Mutex<Pending>,
	/// Signalled once per queued job (to all on stop): wakes a parked
	/// planner.
	ready:   Condvar,
	/// Signalled when the last running job reports.
	idle:    Condvar,
}

/// What a [`Batch`] has left and what came back; the lock is only held to
/// move a job or result in or out (or while the caller queues a level).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Pending {
	/// Jobs no thread started yet, the next one last.
	queued:  Vec<Job>,
	/// Jobs a planner runs.
	running: usize,
	/// Results of the jobs planners ran.
	done:    Vec<Done>,
	/// The planners return ([`Planners`] dropped).
	stop:    bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Batch {
	/// A planner's loop: runs the jobs no thread started, parked on
	/// [`Self::ready`] while none is queued, until stopped.
	fn work(&self) {
		let mut pending = self.pending.lock();
		while !pending.stop {
			let Some(job) = pending.queued.pop() else {
				self.ready.wait(&mut pending);
				continue;
			};
			pending.running += 1;
			let done = MutexGuard::unlocked(&mut pending, || job.run());
			pending.running -= 1;
			pending.done.push(done);
			if pending.running == 0 {
				self.idle.notify_one();
			}
		}
	}

	/// The next job no thread started, for the caller to run.
	fn reclaim(&self) -> Option<Job> {
		self.pending.lock().queued.pop()
	}

	/// Once nothing is queued, waits until no planner runs a job; the
	/// planners' results are then in [`Pending::done`].
	fn wait(&self) -> MutexGuard<'_, Pending> {
		let mut pending = self.pending.lock();
		while pending.running > 0 {
			self.idle.wait(&mut pending);
		}
		pending
	}
}

/// A planning job's result: the canvas back with its command buffer, render
/// passes and whether it wrote the start timestamp; `None` when planning
/// panicked.
#[cfg(not(target_arch = "wasm32"))]
struct Done {
	/// The job's [`Job::slot`].
	slot: usize,
	id:   FragmentId,
	out:  Option<(FragCanvas, Encoded)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
	/// Renders the canvas read-only into a command buffer of its own,
	/// finished on this thread ([`FragCanvas::render_alone`]). The shared
	/// state and published views are dropped before this returns, so the
	/// caller has them to itself once every result is in.
	fn run(self) -> Done {
		let Self { slot, id, mut frag, recording, sh, views, device, stamp } = self;
		let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
			let result = frag.render_alone(
				&mut Access::Read(&sh),
				&device,
				&views,
				id,
				&recording,
				stamp.as_ref(),
			);
			(frag, result)
		}));
		Done { slot, id, out: out.ok() }
	}
}

/// Work the courier thread does for the caller ([`Flight`]).
#[cfg(not(target_arch = "wasm32"))]
trait Cargo: Send + 'static {
	/// What the work yields.
	type Out: Send + 'static;

	/// Does the work, on whichever thread got to it.
	fn run(self) -> Self::Out;
}

/// A command encoder to finish: its command buffer and the time (ms)
/// finishing took ([`Fragments::finish_early`]).
#[cfg(not(target_arch = "wasm32"))]
struct Passes(wgpu::CommandEncoder);

#[cfg(not(target_arch = "wasm32"))]
impl Cargo for Passes {
	type Out = (wgpu::CommandBuffer, f64);

	fn run(self) -> Self::Out {
		let _span = tracing::trace_span!("finish_passes").entered();
		let start = web_time::Instant::now();
		let buffer = finish_passes(self.0);
		(buffer, ms_since(start))
	}
}

/// A frame's passes to finish and submit ([`Fragments::submit_ahead`]) and,
/// for a frame whose last pass copied into a drawable, that drawable to
/// present once they are ([`Fragments::show_ahead`]).
#[cfg(not(target_arch = "wasm32"))]
struct Outgoing {
	queue:    wgpu::Queue,
	rendered: Rendered,
	encoder:  wgpu::CommandEncoder,
	show:     Option<wgpu::SurfaceTexture>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Cargo for Outgoing {
	type Out = Finished;

	fn run(self) -> Finished {
		let Self { queue, rendered, encoder, show } = self;
		let span = tracing::trace_span!("submit_passes").entered();
		let finished = rendered.submit(&queue, encoder, show.is_some());
		drop(span);
		if let Some(frame) = show {
			// The system may hold this thread until the GPU finished the
			// frame before (Android's buffer queue does).
			let _span = tracing::trace_span!("present").entered();
			queue.present(frame);
		}
		finished
	}
}

/// A window frame the courier is submitting and presenting
/// ([`Fragments::show_ahead`]), for the surface it presents into: nothing
/// may reconfigure or drop the surface before [`Self::wait`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Showing(Arc<Flight<Outgoing>>);

#[cfg(not(target_arch = "wasm32"))]
impl Showing {
	/// Returns once the frame was presented (or dropped by a panic),
	/// presenting it here when the courier has not started on it.
	pub(crate) fn wait(&self) {
		self.0.wait();
	}
}

/// A [`Flight`] as the courier thread sees it.
#[cfg(not(target_arch = "wasm32"))]
trait Fly: Send + Sync {
	/// Runs the cargo on this thread, unless the caller took it back.
	fn fly(&self);
}

/// One piece of work handed to the [`Courier`], shared with the caller:
/// whoever gets to it first runs it, exactly once, and the caller collects
/// what it yields ([`Self::land`]).
#[cfg(not(target_arch = "wasm32"))]
struct Flight<C: Cargo> {
	state:  Mutex<FlightState<C>>,
	/// Signalled when the courier is done with it.
	landed: Condvar,
}

/// Where a [`Flight`]'s cargo is.
#[cfg(not(target_arch = "wasm32"))]
enum FlightState<C: Cargo> {
	/// With no thread yet.
	Queued(C),
	/// The courier runs it.
	Flying,
	/// The courier ran it: what it yielded, `None` when it panicked.
	Landed(Option<C::Out>),
	/// The caller took the cargo or what it yielded.
	Taken,
}

#[cfg(not(target_arch = "wasm32"))]
impl<C: Cargo> Flight<C> {
	fn new(cargo: C) -> Arc<Self> {
		Arc::new(Self { state: Mutex::new(FlightState::Queued(cargo)), landed: Condvar::new() })
	}

	/// What the cargo yields, once: runs it here when the courier has not
	/// started it, else waits (parked) for the courier to finish it. `None`
	/// when it panicked on the courier, or was collected before.
	fn land(&self) -> Option<C::Out> {
		let mut state = self.state.lock();
		loop {
			match std::mem::replace(&mut *state, FlightState::Taken) {
				FlightState::Queued(cargo) => {
					drop(state);
					return Some(cargo.run());
				},
				FlightState::Flying => {
					*state = FlightState::Flying;
					self.landed.wait(&mut state);
				},
				FlightState::Landed(out) => return out,
				FlightState::Taken => return None,
			}
		}
	}

	/// Returns once the cargo ran, leaving what it yielded for
	/// [`Self::land`]: runs it here when no thread started it, else waits
	/// (parked) for the courier to finish it.
	fn wait(&self) {
		self.fly();
		let mut state = self.state.lock();
		while matches!(*state, FlightState::Flying) {
			self.landed.wait(&mut state);
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl<C: Cargo> Fly for Flight<C> {
	fn fly(&self) {
		let cargo = {
			let mut state = self.state.lock();
			match std::mem::replace(&mut *state, FlightState::Flying) {
				FlightState::Queued(cargo) => cargo,
				other => {
					*state = other;
					return;
				},
			}
		};
		let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || cargo.run()));
		*self.state.lock() = FlightState::Landed(out.ok());
		self.landed.notify_all();
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl<C: Cargo> std::fmt::Debug for Flight<C> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Flight").finish_non_exhaustive()
	}
}

/// The renderer's courier thread: finishes command encoders and submits
/// command buffers for the caller, one [`Flight`] at a time in the order
/// sent, so the backend work of a frame's passes (wgpu replays every
/// recorded pass at finish) runs beside the caller instead of in its
/// frame. Started on the first flight, parked on [`Desk::ready`] between
/// flights and joined on drop; flights still queued then are dropped.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Courier {
	/// The flights shared with the thread.
	desk:   Arc<Desk>,
	/// The thread (`None`: not started, or the OS refused it).
	thread: Option<std::thread::JoinHandle<()>>,
	/// A start was tried: a refused thread is not asked for again.
	tried:  bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Courier {
	/// Queues `flight` for the thread, starting it on the first. False,
	/// with nothing queued, when the OS refuses the thread: the caller runs
	/// the cargo itself ([`Flight::land`]).
	fn send(&mut self, flight: Arc<dyn Fly>) -> bool {
		if !std::mem::replace(&mut self.tried, true) {
			let desk = Arc::clone(&self.desk);
			self.thread = stencil_thread::Builder::new("gfx-courier", Qos::Interactive)
				.spawn(move || desk.work())
				.inspect_err(|err| tracing::warn!(%err, "cannot start the courier"))
				.ok();
		}
		if self.thread.is_none() {
			return false;
		}
		self.desk.outbox.lock().flights.push_back(flight);
		self.desk.ready.notify_one();
		true
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Courier {
	fn drop(&mut self) {
		let Some(thread) = self.thread.take() else {
			return;
		};
		self.desk.outbox.lock().stop = true;
		self.desk.ready.notify_all();
		if thread.join().is_err() {
			tracing::error!("the courier thread panicked");
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Debug for Courier {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Courier")
			.field("started", &self.thread.is_some())
			.finish_non_exhaustive()
	}
}

/// What the [`Courier`] shares with its thread.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Desk {
	outbox: Mutex<Outbox>,
	/// Signalled once per flight sent (and on stop): wakes the thread.
	ready:  Condvar,
}

/// The flights sent to the [`Courier`]'s thread; the lock is held only to
/// move one in or out.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Outbox {
	/// Flights the thread has not looked at, the next one first.
	flights: VecDeque<Arc<dyn Fly>>,
	/// The thread returns ([`Courier`] dropped).
	stop:    bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Desk {
	/// The thread's loop: flies the flights in the order sent, parked on
	/// [`Self::ready`] while none is queued, until stopped.
	fn work(&self) {
		let mut outbox = self.outbox.lock();
		while !outbox.stop {
			let Some(flight) = outbox.flights.pop_front() else {
				self.ready.wait(&mut outbox);
				continue;
			};
			MutexGuard::unlocked(&mut outbox, || flight.fly());
		}
	}
}

// What crosses to the planning threads and the courier must be `Send` (and
// what they share `Sync`), without unsafe impls.
#[cfg(not(target_arch = "wasm32"))]
const _: fn() = || {
	const fn send<T: Send>() {}
	const fn sync<T: Sync>() {}
	send::<Passes>();
	send::<Outgoing>();
	sync::<Flight<Passes>>();
	sync::<Flight<Outgoing>>();
	sync::<Desk>();
	send::<Job>();
	send::<Done>();
	sync::<Batch>();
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

	/// Eight 128 px tiles in a row, each with a fill and a ring (alternating
	/// pipelines, so every shape is a draw of its own): a change in one tile
	/// issues only that tile's two draws.
	#[test]
	fn partial_redraws_issue_only_the_draws_their_damage_reaches() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let tiles = |hot: Rgba| {
			let mut scene = Scene::new();
			for i in 0..8 {
				let x = i as f32 * 128.0 + 32.0;
				fill(
					&mut scene,
					Rect::new(x, 32.0, 24.0, 24.0),
					if i == 3 { hot } else { Rgba::WHITE },
				);
				scene.ring(
					Rect::new(x + 40.0, 32.0, 24.0, 24.0),
					Radii::ZERO,
					2.0,
					&Paint::Solid(Rgba::WHITE),
				);
			}
			scene
		};
		let mut frame = |scene: &Scene| {
			renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, 1024, 128, 1.0, Rgba::BLACK);
			renderer.frame_timings()
		};
		let t = frame(&tiles(Rgba::WHITE));
		assert_eq!((t.passes, t.draws), (2, 16), "a full redraw issues every shape");
		let t = frame(&tiles(Rgba::new(1.0, 0.0, 0.0, 1.0)));
		assert_eq!((t.passes, t.draws), (2, 2), "the damaged tile issues its own two shapes");
	}

	/// Sixteen 128 px tiles with a square each: half of them changing is
	/// redrawn alone, three quarters redraw the frame whole, the squares
	/// that did not change included.
	#[test]
	fn damage_of_most_of_a_frame_redraws_all_of_it() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let tiles = |hot: usize| {
			let mut scene = Scene::new();
			for i in 0..16 {
				let (x, y) = ((i % 4) as f32 * 128.0 + 32.0, (i / 4) as f32 * 128.0 + 32.0);
				let color = if i < hot {
					Rgba::new(1.0, 0.0, 0.0, 1.0)
				} else {
					Rgba::WHITE
				};
				fill(&mut scene, Rect::new(x, y, 24.0, 24.0), color);
			}
			scene
		};
		let shown = |renderer: &mut Renderer, scene: &Scene| {
			renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, 512, 512, 1.0, Rgba::BLACK);
			renderer.offscreen_texels(&gpu)
		};
		shown(&mut renderer, &tiles(0));
		shown(&mut renderer, &tiles(8));
		assert_eq!(renderer.root.redraw, Some(vec![[0, 0, 512, 256]]), "half the frame");
		shown(&mut renderer, &tiles(0));
		let whole = shown(&mut renderer, &tiles(12));
		assert_eq!(renderer.root.redraw, Some(vec![[0, 0, 512, 512]]), "three quarters of it");
		assert_eq!(whole, shown(&mut Renderer::new(&gpu), &tiles(12)), "as a first frame draws it");
	}

	#[test]
	fn draws_reach_only_rects_their_bounds_touch() {
		let g = Globals {
			origin:   [10.0, 0.0],
			size:     [256.0, 256.0],
			scale:    2.0,
			edge:     1.0,
			viewport: [0.0; 2],
		};
		let draw = |bounds| Draw { pipe: Pipe::Fill, tex: Tex::Dummy, range: 0..1, bounds };
		let d = draw(Rect::new(10.0, 0.0, 8.0, 8.0));
		assert!(reaches(&d, &g, [0, 0, 4, 4]));
		assert!(reaches(&d, &g, [17, 0, 8, 8]), "within the pad");
		assert!(!reaches(&d, &g, [19, 0, 8, 8]));
		assert!(reaches(&draw(Rect::new(f32::NAN, 0.0, 1.0, 1.0)), &g, [100, 100, 4, 4]));
	}

	#[test]
	fn window_frames_that_draw_nothing_keep_the_frame_version() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let mut scene = Scene::new();
		fill(&mut scene, Rect::new(4.0, 4.0, 20.0, 20.0), Rgba::WHITE);
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!(t.passes, 2, "the root pass and the copy");
		let first = renderer.frame_version;
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!(
			(renderer.frame_version, t.passes, t.draws),
			(first, 1, 0),
			"unchanged: the copy alone"
		);
		let image = renderer.render_to_texture(&gpu, &scene, &mut NoGlyphs, 32, 16, 1.0, Rgba::BLACK);
		renderer.remove_image(image);
		frame(&mut renderer, &gpu, &scene);
		assert_eq!(renderer.frame_version, first, "a side render leaves the window's pixels");
		fill(&mut scene, Rect::new(30.0, 30.0, 10.0, 10.0), Rgba::WHITE);
		frame(&mut renderer, &gpu, &scene);
		assert!(renderer.frame_version > first);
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

	/// Four dirty fragment canvases never rendered, each with enough
	/// commands to cost more than the handoff ([`CMD_MS`], [`HANDOFF_MS`]),
	/// plan on the planning threads and draw like their content inlined.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn dirty_fragment_canvases_plan_on_the_planners_like_inline_content() {
		let gpu = Gpu::new().unwrap();
		let size = [40.0, 30.0];
		let dots = |scene: &mut Scene, o: [f32; 2]| {
			for i in 0..1024 {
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
		let (rendered, _) = Renderer::new(&gpu).plan_frame(
			&gpu,
			&referenced,
			&mut NoGlyphs,
			96,
			72,
			1.0,
			Rgba::BLACK,
			None,
		);
		assert!(!rendered.buffers.is_empty(), "the canvases planned in planning jobs");
		let mut renderer = Renderer::new(&gpu);
		let a = renderer.render_to_image(&gpu, &referenced, &mut NoGlyphs, 96, 72, 1.0, Rgba::BLACK);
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

	/// Cheap fragment canvases, over two dependency levels, render in turn
	/// on the caller's thread into one encoder, their uploads into one more
	/// (none when they write their frame data in place). The encoder stays
	/// open for the root canvas in a renderer's first frame; past it, one
	/// holding [`EARLY_PASSES`] passes or more goes to the courier to finish
	/// while the root canvas plans.
	#[test]
	fn serial_fragment_canvases_share_one_command_buffer() {
		let gpu = Gpu::new().unwrap();
		let mut outer = Scene::new();
		content(&mut outer);
		outer.fragment(Rect::new(0.0, 0.0, 20.0, 15.0), &fragment(1, FragmentId::next()));
		let outer = Arc::new(Fragment {
			id:      FragmentId::next(),
			version: 1,
			size:    [40.0, 30.0],
			scene:   outer,
		});
		let mut scene = Scene::new();
		scene.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &fragment(1, FragmentId::next()));
		scene.fragment(Rect::new(20.0, 30.0, 40.0, 30.0), &outer);
		let mut renderer = Renderer::new(&gpu);
		let (rendered, _) =
			renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
		assert_eq!(rendered.planned.len(), 3, "both levels rendered");
		assert!(rendered.buffers.is_empty(), "nothing finished before the root canvas");
		assert!(rendered.encoder.is_some(), "the root canvas records into their encoder");
		assert_eq!(
			rendered.uploads.is_some(),
			!renderer.sh.direct,
			"their copies precede all of their passes; written in place, nothing is copied"
		);
		#[cfg(not(target_arch = "wasm32"))]
		{
			let mut renderer = Renderer::new(&gpu);
			renderer.render_offscreen(&gpu, &Scene::new(), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
			let (rendered, _) =
				renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
			assert!(rendered.buffers.is_empty(), "nothing finished on this thread");
			assert!(rendered.encoder.is_none(), "their encoder went to the courier");
			let members = rendered.early.as_ref().map(|early| early.members.len());
			assert_eq!(members, Some(3), "every canvas shares its finish");
			let mut lone = Scene::new();
			lone.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &fragment(1, FragmentId::next()));
			let mut renderer = Renderer::new(&gpu);
			renderer.render_offscreen(&gpu, &Scene::new(), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
			let (rendered, _) =
				renderer.plan_frame(&gpu, &lone, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
			assert_eq!(rendered.planned.len(), 1);
			assert!(rendered.encoder.is_some(), "one pass stays with the root canvas");
		}
	}

	/// The views kept current level by level while a frame's canvases
	/// render are those listed afresh once they did, in a first frame and
	/// in one that replans only the canvases that changed.
	#[test]
	fn views_kept_while_rendering_match_a_fresh_listing() {
		let gpu = Gpu::new().unwrap();
		let ids = [FragmentId::next(), FragmentId::next(), FragmentId::next()];
		let scene_of = |version: u64| {
			let mut outer = Scene::new();
			content(&mut outer);
			outer.fragment(Rect::new(0.0, 0.0, 20.0, 15.0), &fragment(version, ids[0]));
			let outer = Arc::new(Fragment { id: ids[1], version, size: [40.0, 30.0], scene: outer });
			let mut scene = Scene::new();
			scene.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &fragment(1, ids[2]));
			scene.fragment(Rect::new(20.0, 30.0, 40.0, 30.0), &outer);
			scene
		};
		let mut renderer = Renderer::new(&gpu);
		let same = |renderer: &Renderer, kept: &FragViews| {
			let fresh = renderer.fragments.views();
			assert_eq!(kept.0.len(), fresh.0.len());
			for (id, published) in &fresh.0 {
				let held = kept.0.get(id).is_some_and(|p| Arc::ptr_eq(p, published));
				assert!(held, "{id:?} publishes what was kept for it");
			}
		};
		let (rendered, kept) =
			renderer.plan_frame(&gpu, &scene_of(1), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
		assert_eq!(rendered.planned.len(), 3);
		same(&renderer, &kept);
		drop((rendered, kept));
		renderer.render_offscreen(&gpu, &scene_of(1), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		let (rendered, kept) =
			renderer.plan_frame(&gpu, &scene_of(2), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
		assert!(!rendered.planned.is_empty() && rendered.planned.len() < 3);
		same(&renderer, &kept);
	}

	/// A schedule filled into the last frame's allocations holds its own
	/// frame's facts alone, and one taken back keeps no recording alive.
	#[test]
	fn schedules_reuse_allocations_without_leaking_frames() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let bounds = Rect::new(0.0, 0.0, 64.0, 64.0);
		let inner = fragment(1, FragmentId::next());
		let mut outer = Scene::new();
		content(&mut outer);
		outer.fragment(Rect::new(0.0, 0.0, 20.0, 15.0), &inner);
		let outer = Arc::new(Fragment {
			id:      FragmentId::next(),
			version: 1,
			size:    [40.0, 30.0],
			scene:   outer,
		});
		let mut nested = Scene::new();
		nested.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &outer);
		let first = renderer.fragments.schedule(
			&renderer.sh,
			&gpu.device,
			&nested,
			bounds,
			1.0,
			Compose::Canvas,
		);
		assert_eq!(first.order, [inner.id, outer.id]);
		assert_eq!(first.levels.iter().filter(|l| !l.is_empty()).count(), 2);
		let held = Arc::strong_count(&inner);
		renderer.fragments.recycle(first);
		assert_eq!(Arc::strong_count(&inner), held - 1, "taken back, it holds no recording");
		let lone = fragment(1, FragmentId::next());
		let mut flat = Scene::new();
		flat.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &lone);
		let second = renderer.fragments.schedule(
			&renderer.sh,
			&gpu.device,
			&flat,
			bounds,
			1.0,
			Compose::Canvas,
		);
		assert_eq!(second.order, [lone.id]);
		assert_eq!(second.levels.concat(), [lone.id], "no level keeps the last frame's canvases");
		assert!(second.latest.keys().eq([&lone.id]));
		assert!(second.waits.is_empty() && second.shown.len() == 1);
	}

	/// A freshly assembled root and a leaf publication keep the same graph.
	/// The version-only change checks one canvas and reaches its parent by
	/// the reverse edge; unrelated fragments are not checked.
	#[test]
	fn window_schedule_checks_only_the_published_leaf_and_matches_a_full_walk() {
		let gpu = Gpu::new().unwrap();
		let mut delta = Renderer::new(&gpu);
		let mut full = Renderer::new(&gpu);
		let leaf = fragment(1, FragmentId::next());
		let sibling = fragment(1, FragmentId::next());
		let parent = recording([48.0, 36.0], |s| {
			s.fragment(Rect::new(2.0, 2.0, 40.0, 30.0), &leaf);
			// Drawing above its child makes the parent composite it.
			fill(s, Rect::new(0.0, 0.0, 4.0, 4.0), Rgba::WHITE);
		});
		let root = |y| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(4.0, y, 48.0, 36.0), &parent);
			scene.fragment(Rect::new(18.0, 34.0, 40.0, 30.0), &sibling);
			scene
		};
		let compare = |delta: &mut Renderer, full: &mut Renderer, y, planned| {
			full.fragments.scheduling.graph.versions_known = false;
			let a = frame(delta, &gpu, &root(y));
			let b = frame(full, &gpu, &root(y));
			assert_eq!((a.canvases, a.draws, a.passes), (b.canvases, b.draws, b.passes));
			assert_eq!(a.canvases, planned);
			assert_eq!(delta.offscreen_texels(&gpu), full.offscreen_texels(&gpu));
		};
		compare(&mut delta, &mut full, 4.0, 3);
		assert_eq!(delta.fragments.scheduling.graph.walks, 1);
		compare(&mut delta, &mut full, 4.0, 0);
		assert_eq!(delta.fragments.scheduling.graph.checked, 0);

		let next = fragment(2, leaf.id);
		delta.publish_fragment(&next);
		full.publish_fragment(&next);
		compare(&mut delta, &mut full, 4.0, 2);
		assert_eq!(delta.fragments.scheduling.graph.walks, 1);
		assert_eq!(delta.fragments.scheduling.graph.checked, 1);

		// A placement change really does walk visibility again.
		compare(&mut delta, &mut full, 6.0, 0);
		let graph = &delta.fragments.scheduling.graph;
		assert_eq!(graph.walks, 2);
		assert_eq!(graph.discoveries, 1, "a move does not rediscover the recordings");
	}

	/// A recording of `size` drawing what `record` records.
	fn recording(size: [f32; 2], record: impl FnOnce(&mut Scene)) -> Arc<Fragment> {
		let mut scene = Scene::new();
		record(&mut scene);
		Arc::new(Fragment { id: FragmentId::next(), version: 1, size, scene })
	}

	/// The pieces of `scene` in a 100 x 100 px frame at `scale` and the
	/// fragments that hoist, when the present pass can composite it.
	fn hoisted(scene: &Scene, scale: f32) -> Option<(Vec<Piece>, Vec<FragmentId>)> {
		let mut latest = FxHashMap::default();
		latest_versions(scene, 0, &FxHashMap::default(), &mut latest, &mut Default::default());
		let (mut stack, mut clips, mut pieces, mut hoists) =
			(Vec::new(), Vec::new(), Vec::new(), Vec::new());
		let mut hoisting = Hoisting {
			latest: &latest,
			scale,
			stack: &mut stack,
			clips: &mut clips,
			pieces: &mut pieces,
			hoists: &mut hoists,
		};
		hoisting
			.walk(scene, None, [0; 2], [0, 0, 100, 100])
			.then_some((pieces, hoists))
	}

	/// The present pass composites a scene's references once nothing but
	/// plain clips and references follows the first: a fragment that only
	/// places others dissolves into them, one that draws under them keeps a
	/// canvas without them, each clipped to the boxes and clips around it.
	#[test]
	fn references_with_nothing_painted_over_them_are_hoisted() {
		let leaf = recording([20.0, 10.0], content);
		let placer = recording([30.0, 30.0], |s| {
			s.push_clip(Rect::new(0.0, 0.0, 30.0, 25.0), Radii::ZERO);
			s.fragment(Rect::new(2.0, 3.0, 20.0, 10.0), &leaf);
			s.fragment(Rect::new(15.0, 20.0, 20.0, 10.0), &leaf);
			s.pop_clip();
		});
		let framed = recording([40.0, 20.0], |s| {
			fill(s, Rect::new(0.0, 0.0, 40.0, 20.0), Rgba::WHITE);
			s.fragment(Rect::new(4.0, 4.0, 20.0, 10.0), &leaf);
		});
		let mut scene = Scene::new();
		fill(&mut scene, Rect::new(0.0, 0.0, 100.0, 100.0), Rgba::BLACK);
		scene.fragment(Rect::new(10.0, 10.0, 30.0, 30.0), &placer);
		scene.fragment(Rect::new(50.0, 60.0, 40.0, 20.0), &framed);
		let (pieces, hoists) = hoisted(&scene, 1.0).expect("references last");
		let piece = |id, at, clip| Piece { id, at, clip };
		assert_eq!(pieces, [
			piece(leaf.id, [12, 13], [10, 10, 40, 35]),
			piece(leaf.id, [25, 30], [10, 10, 40, 35]),
			piece(framed.id, [50, 60], [0, 0, 100, 100]),
			piece(leaf.id, [54, 64], [50, 60, 90, 80]),
		]);
		assert_eq!(hoists, [framed.id], "the placer has no canvas, the framed one keeps its fill");
		let (doubled, _) = hoisted(&scene, 2.0).expect("whole px at any whole scale");
		assert_eq!(doubled[1], piece(leaf.id, [50, 60], [20, 20, 80, 70]));
	}

	/// What is painted after a reference may cover it, a rounded clip or a
	/// layer cannot be a scissor, and a scaled or half-px reference is no
	/// copy of texels: such a scene's own canvas composites its fragments,
	/// and such a fragment stays one piece.
	#[test]
	fn references_that_need_compositing_are_not_hoisted() {
		let leaf = recording([20.0, 10.0], content);
		let reference = |s: &mut Scene| s.fragment(Rect::new(2.0, 3.0, 20.0, 10.0), &leaf);
		let refused = |record: &dyn Fn(&mut Scene)| {
			let mut scene = Scene::new();
			record(&mut scene);
			hoisted(&scene, 1.0).is_none()
		};
		assert!(refused(&|s| fill(s, Rect::new(0.0, 0.0, 5.0, 5.0), Rgba::WHITE)), "no reference");
		assert!(refused(&|s| {
			reference(s);
			fill(s, Rect::new(0.0, 0.0, 5.0, 5.0), Rgba::WHITE);
		}));
		assert!(refused(&|s| {
			s.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0), Radii::all(4.0));
			reference(s);
			s.pop_clip();
		}));
		assert!(refused(&|s| s.fragment(Rect::new(2.5, 3.0, 20.0, 10.0), &leaf)), "half a px");
		assert!(refused(&|s| s.fragment(Rect::new(2.0, 3.0, 10.0, 5.0), &leaf)), "scaled");
		assert!(refused(&|s| {
			s.push_layer(Layer::new(Rect::new(0.0, 0.0, 50.0, 50.0)));
			reference(s);
			s.pop_layer();
		}));
		// Inside another fragment the same recordings are one piece each.
		let covered = recording([30.0, 30.0], |s| {
			reference(s);
			fill(s, Rect::new(0.0, 0.0, 5.0, 5.0), Rgba::WHITE);
		});
		let mut scene = Scene::new();
		scene.fragment(Rect::new(10.0, 10.0, 30.0, 30.0), &covered);
		let (pieces, hoists) = hoisted(&scene, 1.0).expect("the scene itself only references");
		assert_eq!(pieces, [Piece { id: covered.id, at: [10, 10], clip: [0, 0, 100, 100] }]);
		assert!(hoists.is_empty());
	}

	/// A layer faded out altogether after the references covers none of
	/// them, whatever it holds: they stay hoisted, the ones after it too. One
	/// that shows at all, or that a value slot may fade in as it composites,
	/// leaves them to the scene's canvas.
	#[test]
	fn a_faded_out_layer_after_the_references_leaves_them_hoisted() {
		let leaf = recording([20.0, 10.0], content);
		let layer = |opacity: f32| {
			let mut layer = Layer::new(Rect::new(0.0, 0.0, 50.0, 50.0));
			layer.opacity = opacity;
			layer
		};
		let scene_of = |layer: Layer| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(2.0, 3.0, 20.0, 10.0), &leaf);
			scene.push_layer(layer);
			fill(&mut scene, Rect::new(0.0, 0.0, 50.0, 50.0), Rgba::WHITE);
			scene.push_layer(Layer::new(Rect::new(0.0, 0.0, 5.0, 5.0)));
			scene.pop_layer();
			scene.pop_layer();
			scene.fragment(Rect::new(30.0, 30.0, 20.0, 10.0), &leaf);
			scene
		};
		let (pieces, _) = hoisted(&scene_of(layer(0.0)), 1.0).expect("nothing shows over them");
		assert_eq!(pieces.iter().map(|p| p.at).collect::<Vec<_>>(), [[2, 3], [30, 30]]);
		assert!(hoisted(&scene_of(layer(0.5)), 1.0).is_none(), "a layer that shows");
		let mut slotted = layer(0.0);
		slotted.slot = Some(crate::SlotId::next());
		assert!(hoisted(&scene_of(slotted), 1.0).is_none(), "a slot may fade it in");
	}

	/// A window frame whose copy draws the scene's fragment canvases itself
	/// shows what the root canvas compositing them shows, with a canvas and
	/// passes fewer.
	#[test]
	fn fragments_drawn_by_the_copy_match_the_root_canvas_compositing_them() {
		let gpu = Gpu::new().unwrap();
		let leaf = recording([40.0, 30.0], content);
		let small = recording([20.0, 10.0], |s| {
			fill(s, Rect::new(0.0, 0.0, 20.0, 10.0), Rgba::new(0.9, 0.6, 0.1, 0.7));
		});
		// Only places others, the second past its right and bottom edges.
		let placer = recording([60.0, 50.0], |s| {
			s.push_clip(Rect::new(0.0, 0.0, 60.0, 50.0), Radii::ZERO);
			s.fragment(Rect::new(4.0, 4.0, 40.0, 30.0), &leaf);
			s.fragment(Rect::new(30.0, 26.0, 40.0, 30.0), &leaf);
			s.pop_clip();
		});
		// Draws under the one it references.
		let framed = recording([30.0, 20.0], |s| {
			fill(s, Rect::new(0.0, 0.0, 30.0, 20.0), Rgba::new(0.2, 0.7, 0.3, 0.6));
			s.fragment(Rect::new(6.0, 5.0, 20.0, 10.0), &small);
		});
		let scene_of = |sealed: bool| {
			let mut scene = Scene::new();
			fill(&mut scene, Rect::new(0.0, 0.0, 96.0, 80.0), Rgba::new(0.1, 0.1, 0.3, 1.0));
			scene.fragment(Rect::new(8.0, 6.0, 60.0, 50.0), &placer);
			scene.fragment(Rect::new(60.0, 56.0, 30.0, 20.0), &framed);
			// Something painted after the references leaves them to the root
			// canvas, and paints nothing.
			if sealed {
				fill(&mut scene, Rect::new(0.0, 0.0, 1.0, 1.0), Rgba::TRANSPARENT);
			}
			scene
		};
		for scale in [1.0, 2.0] {
			let (w, h) = ((96.0 * scale) as u32, (80.0 * scale) as u32);
			let shown = |scene: &Scene| {
				let mut renderer = Renderer::new(&gpu);
				renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, w, h, scale, Rgba::BLACK);
				let t = renderer.frame_timings();
				// Shown again unchanged, as any later frame.
				renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, w, h, scale, Rgba::BLACK);
				assert_eq!(renderer.frame_timings().canvases, 0, "nothing replans");
				(renderer.offscreen_texels(&gpu), t)
			};
			let (direct, t) = shown(&scene_of(false));
			let (composited, u) = shown(&scene_of(true));
			assert_eq!((t.canvases, u.canvases), (3, 4), "the placer needs no canvas");
			assert!(t.passes < u.passes, "{} passes against {}", t.passes, u.passes);
			assert_eq!(direct.len(), (w * h * 4) as usize);
			let off = direct
				.iter()
				.zip(&composited)
				.map(|(a, b)| a.abs_diff(*b))
				.max();
			assert!(off <= Some(1), "scale {scale}: texels differ by {off:?}");
		}
	}

	/// A window whose scene only places fragments leaves its own canvas
	/// blank: the copy clears the drawable to the window's color instead of
	/// copying that canvas, and shows what the root canvas compositing the
	/// fragments shows.
	#[test]
	fn a_blank_root_canvas_shows_as_the_windows_color_under_its_pieces() {
		let gpu = Gpu::new().unwrap();
		let leaf = recording([40.0, 30.0], content);
		let scene_of = |sealed: bool| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(8.0, 6.0, 40.0, 30.0), &leaf);
			// Painted after the reference, which the root canvas then
			// composites, and painting nothing.
			if sealed {
				fill(&mut scene, Rect::new(0.0, 0.0, 1.0, 1.0), Rgba::TRANSPARENT);
			}
			scene
		};
		// Translucent: premultiplied in the drawable.
		let clear = Rgba::new(1.0, 0.0, 0.2, 0.2);
		let shown = |scene: &Scene| {
			let mut renderer = Renderer::new(&gpu);
			renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, 64, 48, 1.0, clear);
			(renderer.offscreen_texels(&gpu), renderer.root.blank())
		};
		let (direct, blank) = shown(&scene_of(false));
		let (composited, drawn) = shown(&scene_of(true));
		assert!(blank && !drawn, "only the scene that places alone leaves its canvas blank");
		assert_eq!(direct[..4], [10, 0, 51, 51], "the window's color, BGRA");
		let off = direct
			.iter()
			.zip(&composited)
			.map(|(a, b)| a.abs_diff(*b))
			.max();
		assert!(direct.len() == 64 * 48 * 4 && off <= Some(1), "texels differ by {off:?}");
	}

	/// A reference to a fragment whose canvas drew nothing costs the canvas
	/// around it no draw and no pixel; the fragment is composited once it
	/// draws, and no longer when it is emptied again.
	#[test]
	fn fragments_that_drew_nothing_are_not_composited() {
		let gpu = Gpu::new().unwrap();
		let id = FragmentId::next();
		// Empty but for version 2, which holds a square.
		let hollow = |version: u64| {
			let mut scene = Scene::new();
			if version == 2 {
				fill(&mut scene, Rect::new(4.0, 4.0, 16.0, 16.0), Rgba::WHITE);
			}
			Arc::new(Fragment { id, version, size: [40.0, 30.0], scene })
		};
		let scene_of = |version: Option<u64>| {
			let mut scene = Scene::new();
			fill(&mut scene, Rect::new(0.0, 0.0, 64.0, 64.0), Rgba::new(0.1, 0.1, 0.3, 1.0));
			if let Some(version) = version {
				scene.fragment(Rect::new(8.0, 6.0, 40.0, 30.0), &hollow(version));
			}
			// Painted after the reference: the root canvas composites it.
			scene.ring(Rect::new(2.0, 2.0, 60.0, 60.0), Radii::ZERO, 1.0, &Paint::Solid(Rgba::WHITE));
			scene
		};
		let shown = |renderer: &mut Renderer, version: Option<u64>| {
			let scene = scene_of(version);
			renderer.render_offscreen(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
			(renderer.offscreen_texels(&gpu), renderer.frame_timings().draws)
		};
		let (bare, draws) = shown(&mut Renderer::new(&gpu), None);
		let (square, with_square) = shown(&mut Renderer::new(&gpu), Some(2));
		assert!(with_square > draws && square != bare, "a fragment that draws is composited");
		let mut renderer = Renderer::new(&gpu);
		assert_eq!(shown(&mut renderer, Some(1)), (bare.clone(), draws), "an empty one is not");
		assert_eq!(shown(&mut renderer, Some(2)).0, square, "it drew");
		assert_eq!(shown(&mut renderer, Some(3)).0, bare, "and was emptied");
	}

	/// The window's frame version follows what the copy draws besides the
	/// root canvas: the same pieces keep it (the frame needs no present), a
	/// piece whose canvas redrew or that moved advances it.
	#[test]
	fn pieces_drawn_by_the_copy_advance_the_frame_version() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let id = FragmentId::next();
		let scene_of = |version: u64, x: f32| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(x, 4.0, 40.0, 30.0), &fragment(version, id));
			scene
		};
		let mut frame = |scene: &Scene| {
			renderer.render_offscreen(&gpu, scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
			renderer.frame_version
		};
		let first = frame(&scene_of(1, 4.0));
		assert_eq!(frame(&scene_of(1, 4.0)), first, "the same pieces");
		let redrawn = frame(&scene_of(2, 4.0));
		assert!(redrawn > first, "a piece's canvas redrew");
		assert!(frame(&scene_of(2, 8.0)) > redrawn, "a piece moved");
	}

	/// Fragment passes handed to the courier for submission draw what passes
	/// submitted on the caller's thread do, and a side render that follows
	/// waits for them: it composites the canvases they drew without planning
	/// them again.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn passes_submitted_ahead_draw_like_passes_submitted_here() {
		let gpu = Gpu::new().unwrap();
		let mut scene = Scene::new();
		scene.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &fragment(1, FragmentId::next()));
		scene.fragment(Rect::new(20.0, 30.0, 40.0, 30.0), &fragment(2, FragmentId::next()));
		let mut renderer = Renderer::new(&gpu);
		renderer.render_offscreen(&gpu, &Scene::new(), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		let (mut rendered, _) =
			renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
		assert_eq!(rendered.planned.len(), 2);
		let encoder = rendered.take_encoder(&gpu.device, "stencil frame");
		renderer
			.fragments
			.submit_ahead(&gpu.queue, rendered, encoder, 0);
		assert!(renderer.fragments.ahead.is_some(), "the courier has them");
		let ahead = renderer.render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		assert!(renderer.fragments.ahead.is_none(), "the side render waited for them");
		assert_eq!(renderer.frame_timings().canvases, 0, "it planned no canvas again");
		let here =
			Renderer::new(&gpu).render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		for (i, (p, q)) in ahead.pixels.iter().zip(&here.pixels).enumerate() {
			assert_eq!(p.0, q.0, "pixel {} {}", i % 64, i / 64);
		}
	}

	/// A window frame the courier is still showing ends before the next
	/// render plans: the books kept between frames do not wait for it, a
	/// side render does, lets its canvases end their frame and draws what a
	/// renderer that submitted on its own thread draws.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn a_frame_shown_ahead_ends_before_the_next_render() {
		let gpu = Gpu::new().unwrap();
		let mut scene = Scene::new();
		scene.fragment(Rect::new(0.0, 0.0, 40.0, 30.0), &fragment(1, FragmentId::next()));
		scene.fragment(Rect::new(20.0, 30.0, 40.0, 30.0), &fragment(2, FragmentId::next()));
		let mut renderer = Renderer::new(&gpu);
		renderer.render_offscreen(&gpu, &Scene::new(), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		let (mut rendered, _) =
			renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK, None);
		let encoder = rendered.take_encoder(&gpu.device, "stencil frame");
		renderer
			.fragments
			.submit_ahead(&gpu.queue, rendered, encoder, 0);
		// As `Renderer::present` leaves a frame it handed the courier whole.
		renderer.ending = true;
		renderer.publish_fragment(&fragment(3, FragmentId::next()));
		assert!(renderer.ending, "publishing a fragment plans nothing");
		let ahead = renderer.render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		assert!(!renderer.ending, "the side render had the frame end");
		assert!(renderer.fragments.ahead.is_none(), "once the courier was done with it");
		let here =
			Renderer::new(&gpu).render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		for (i, (p, q)) in ahead.pixels.iter().zip(&here.pixels).enumerate() {
			assert_eq!(p.0, q.0, "pixel {} {}", i % 64, i / 64);
		}
	}

	/// A flight's cargo runs once, whoever gets to it: taken back by the
	/// caller, the courier leaves it; flown by the courier, the caller
	/// collects what it yielded once, and nothing when it panicked there.
	/// Waiting for one (a surface for the frame on its way to it) runs it
	/// when nobody has and leaves what it yielded to collect.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn a_flight_runs_its_cargo_once() {
		struct Count(Arc<std::sync::atomic::AtomicU32>);
		impl Cargo for Count {
			type Out = u32;

			fn run(self) -> u32 {
				self.0.fetch_add(1, Ordering::Relaxed) + 1
			}
		}
		struct Boom;
		impl Cargo for Boom {
			type Out = ();

			fn run(self) {
				panic!("the cargo fails");
			}
		}
		let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
		let reclaimed = Flight::new(Count(Arc::clone(&runs)));
		assert_eq!(reclaimed.land(), Some(1));
		reclaimed.fly();
		assert_eq!(reclaimed.land(), None, "collected once");
		let flown = Flight::new(Count(Arc::clone(&runs)));
		let mut courier = Courier::default();
		assert!(courier.send(flown.clone()));
		assert_eq!(flown.land(), Some(2));
		drop(courier);
		assert_eq!(runs.load(Ordering::Relaxed), 2);
		let waited = Flight::new(Count(Arc::clone(&runs)));
		waited.wait();
		waited.wait();
		assert_eq!(waited.land(), Some(3), "run once, by the first wait, and still to collect");
		let failed = Flight::new(Boom);
		failed.fly();
		assert_eq!(failed.land(), None, "a panic on the courier is not the caller's");
	}

	/// A lone canvas, canvases cheaper than the handoff, or no worker keep
	/// a level on the caller's thread.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn offload_keeps_cheap_or_lone_canvases_on_the_caller() {
		assert_eq!(offload(&[], 4), Vec::<bool>::new());
		assert_eq!(offload(&[50.0], 4), [false]);
		assert_eq!(offload(&[HANDOFF_MS / 2.0; 3], 4), [false; 3]);
		assert_eq!(offload(&[5.0, 0.01, 0.01], 4), [false; 3], "cheap ones stay with the costly one");
		assert_eq!(offload(&[5.0, 5.0], 0), [false; 2], "no worker");
		assert_eq!(offload(&[f64::NAN, 5.0], 4), [false; 2], "an unknown cost stays");
	}

	/// Two or more costly independent canvases spread over the workers, the
	/// costliest staying on the caller's thread, each worker taking a
	/// canvas only while that ends the level sooner.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn offload_spreads_costly_canvases_over_the_workers() {
		assert_eq!(offload(&[1.0, 1.0], 4), [false, true]);
		assert_eq!(offload(&[1.0, 2.0, 1.0, 1.0], 4), [true, false, true, true]);
		// One worker: it takes two 1 ms canvases (2.5 ms with the handoffs)
		// while the caller renders 2 + 1 ms.
		assert_eq!(offload(&[2.0, 1.0, 1.0, 1.0], 1), [false, true, true, false]);
		// Just above the handoff it still pays off, below it never does.
		let above = HANDOFF_MS * 1.5;
		assert_eq!(offload(&[above, above], 1), [false, true]);
		assert_eq!(offload(&[HANDOFF_MS * 0.9; 2], 1), [false; 2]);
	}

	/// A separable 7-tap box blur confined to an area (`v4`, relative to the
	/// layer's bounds; `params[2]` in local px for the planner): a stand-in
	/// for an area-confined spatial filter reading its input in place.
	const BAND_BLUR: &str = "
fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let at = spatial_src_at();
	let local = spatial_local(pos.xy).xy - fp.v[3].xy;
	let area = fp.v[4];
	if any(local < area.xy) || any(local > area.xy + area.zw) {
		return textureLoad(src, q + vec2i(at), 0);
	}
	let axis = select(vec2f(0.0, 1.0), vec2f(1.0, 0.0), fp.n == 0);
	var sum = vec4f(0.0);
	for (var i = -3; i <= 3; i++) {
		sum += spatial_sample_at(pos.xy + axis * f32(i), at);
	}
	return sum / 7.0;
}
";

	/// The kind of [`BAND_BLUR`].
	fn band_blur() -> crate::FilterKind {
		fn margin(_: &[[f32; 4]]) -> f32 {
			3.0
		}
		fn area(p: &[[f32; 4]]) -> Option<Rect> {
			p.get(2).map(|r| Rect::new(r[0], r[1], r[2], r[3]))
		}
		crate::register_filter(crate::FilterDesc {
			label: "canvas test band blur",
			wgsl: BAND_BLUR.into(),
			margin,
			passes: 2,
			spatial: Some(crate::Spatial { area: Some(area), ..crate::Spatial::default() }),
		})
	}

	/// A fragment layer blurring a band at its bottom (a scroll edge) filters
	/// the band straight from the fragment's canvas: no pass copies the
	/// band out first, and it draws like the same blur over inline content.
	#[test]
	fn edge_bands_blur_straight_from_the_canvas() {
		let gpu = Gpu::new().unwrap();
		let rect = Rect::new(10.0, 12.0, 40.0, 30.0);
		let mut renderer = Renderer::new(&gpu);
		let kind = band_blur();
		let blur = |area: Rect, bounds: Rect| {
			let r = [area.x, area.y, area.w, area.h];
			let rel = [area.x - bounds.x, area.y - bounds.y, area.w, area.h];
			crate::Filter::Custom {
				kind,
				params: vec![rel, [0.0; 4], r].into(),
				aux: None,
				shape: None,
			}
		};
		let backdrop = |scene: &mut Scene| {
			fill(scene, Rect::new(0.0, 0.0, 64.0, 64.0), Rgba::new(0.3, 0.3, 0.3, 1.0));
		};
		let id = FragmentId::next();
		let mut referenced = Scene::new();
		backdrop(&mut referenced);
		let mut layer = Layer::new(rect);
		layer
			.filters
			.push(blur(Rect::new(rect.x, rect.y + 12.0, rect.w, 18.0), rect));
		referenced.push_layer(layer);
		referenced.fragment(rect, &fragment(1, id));
		referenced.pop_layer();
		frame(&mut renderer, &gpu, &referenced);
		let ops = &renderer.root.ops;
		let in_place = ops
			.iter()
			.filter(|op| matches!(op, Op::Filter { src, .. } if *src == Tex::Fragment(id)))
			.count();
		assert_eq!(in_place, 1, "the horizontal blur reads the canvas in place");
		assert!(
			!ops.iter().any(|op| matches!(
				op,
				Op::Pass { target: Tex::Pool(_), draws, .. }
					if draws.iter().any(|d| d.tex == Tex::Fragment(id))
			)),
			"no pass copies the band out of the canvas"
		);
		let a = renderer.render_to_image(&gpu, &referenced, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		let mut inline = Scene::new();
		backdrop(&mut inline);
		let local = Rect::new(0.0, 0.0, 40.0, 30.0);
		let mut layer = Layer::new(local);
		layer.transform = Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0));
		layer
			.filters
			.push(blur(Rect::new(0.0, 12.0, 40.0, 18.0), local));
		inline.push_layer(layer);
		inline.push_clip(local, Radii::ZERO);
		content(&mut inline);
		inline.pop_clip();
		inline.pop_layer();
		let b = renderer.render_to_image(&gpu, &inline, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(2), "pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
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
		// A reference that cannot show plans nothing and keeps the canvas.
		let mut hidden = Scene::new();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 64.0, 64.0));
		layer.opacity = 0.0;
		hidden.push_layer(layer);
		hidden.fragment(rect, &fragment(2, id));
		hidden.pop_layer();
		hidden.fragment(Rect::new(500.0, 8.0, 40.0, 30.0), &fragment(2, id));
		assert_eq!(frame(&mut renderer, &gpu, &hidden).canvases, 0);
		assert!(renderer.fragments.get(id).is_some(), "an unshown fragment's canvas stays warm");
		assert_eq!(frame(&mut renderer, &gpu, &hidden).canvases, 0, "and is not planned");
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!(
			(t.canvases, t.created),
			(0, 0),
			"shown again unchanged, it replans nothing and needs no target"
		);
		let mut scene = Scene::new();
		scene.fragment(rect, &fragment(3, id));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "a new version replans");
	}

	/// After GPU work failed (a Mac waking from sleep, an iPhone app sent to
	/// the background), [`Renderer::reset_caches`] has every canvas draw again
	/// in full, an unchanged fragment's too: its pixels may never have been
	/// drawn, and nothing else would replan it until its size changed.
	#[test]
	fn reset_caches_replans_unchanged_fragments_in_full() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let id = FragmentId::next();
		let mut scene = Scene::new();
		scene.fragment(Rect::new(8.0, 8.0, 40.0, 30.0), &fragment(1, id));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "unchanged, it replans nothing");
		renderer.reset_caches();
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "reset, it draws again");
		let canvas = &renderer.fragments.get(id).unwrap().canvas;
		assert!(!canvas.full_redraw, "in full: the redraw it owed is done");
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "and then rests again");
	}

	/// A hidden canvas ages by wall time, between frames too, and a removed
	/// fragment's canvas goes at once; drawn again, it starts over.
	#[test]
	fn hidden_canvases_age_without_frames_and_removed_ones_go_at_once() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let (kept, removed) = (FragmentId::next(), FragmentId::next());
		let rect = Rect::new(8.0, 8.0, 40.0, 30.0);
		let mut both = Scene::new();
		both.fragment(rect, &fragment(1, kept));
		both.fragment(Rect::new(8.0, 40.0, 40.0, 20.0), &fragment(1, removed));
		assert_eq!(frame(&mut renderer, &gpu, &both).canvases, 2);
		renderer.remove_fragment(removed);
		assert!(renderer.fragments.get(removed).is_none(), "a removed fragment's canvas goes");
		assert!(renderer.fragments.get(kept).is_some());
		frame(&mut renderer, &gpu, &Scene::new());
		let now = Instant::now();
		let age = RenderOptions::default().fragment_retain_age;
		let due = renderer.fragments.trim(&renderer.sh, now);
		assert!(due.is_some_and(|d| d <= age), "a hidden canvas stays for a while");
		assert!(renderer.fragments.get(kept).is_some());
		let later = now + age + Duration::from_secs(1);
		assert_eq!(renderer.fragments.trim(&renderer.sh, later), None, "none is left");
		assert!(renderer.fragments.get(kept).is_none(), "an old hidden canvas goes unframed");
		let t = frame(&mut renderer, &gpu, &both);
		assert_eq!(t.canvases, 2, "both draw anew");
	}

	/// Hidden canvases stay most recently drawn first while they fit the
	/// byte budget and are young enough; the least recently drawn go first.
	#[test]
	fn hidden_canvases_keep_the_most_recently_drawn_within_budget_and_age() {
		let ids: Vec<FragmentId> = (0..4).map(|_| FragmentId::next()).collect();
		let start = Instant::now();
		let at = |s: u64| start + Duration::from_secs(s);
		let h = |i: usize, shown: u64, bytes: u64| Hidden { id: ids[i], shown: at(shown), bytes };
		let (now, long) = (at(100), Duration::from_secs(1000));
		let mut hidden = [h(0, 99, 40), h(1, 90, 40), h(2, 95, 40), h(3, 50, 40)];
		assert_eq!(retained(now, 100, long, &mut hidden), 2, "two fit 100 bytes");
		assert_eq!(
			hidden.map(|h| h.id),
			[ids[0], ids[2], ids[1], ids[3]],
			"most recently drawn first: the least recently drawn are dropped"
		);
		let mut hidden = [h(1, 90, 40), h(0, 99, 60)];
		assert_eq!(retained(now, 100, long, &mut hidden), 2, "exactly the budget stays");
		let mut hidden = [h(2, 10, 1), h(0, 99, 1), h(1, 90, 1)];
		let age = Duration::from_secs(50);
		assert_eq!(retained(now, 100, age, &mut hidden), 2, "a canvas undrawn too long goes");
		assert_eq!(hidden[2].id, ids[2]);
		let mut hidden = [h(0, 99, 200), h(1, 98, 1)];
		assert_eq!(
			retained(now, 100, long, &mut hidden),
			0,
			"one canvas beyond the budget goes with every older one"
		);
		assert_eq!(retained(now, 100, long, &mut []), 0);
	}

	#[test]
	fn glyph_effect_changes_reuse_atlas_placement() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let sh = shared_mut(&mut renderer.sh);
		let mut canvas = Canvas::new(&gpu.device);
		let scene = |x, opacity, color| {
			let mut scene = Scene::new();
			scene.glyphs_effects(
				&[crate::GlyphInstance { key: crate::GlyphKey(17), x, y: 5.0 }],
				&[crate::GlyphEffect { opacity, ..Default::default() }],
				&Paint::Solid(color),
			);
			scene
		};
		canvas.prepare(sh, &gpu, &scene(1.0, 1.0, Rgba::WHITE), &mut NoGlyphs);
		assert_eq!(sh.atlas.lookups(), 1);
		canvas.prepare(sh, &gpu, &scene(2.0, 0.5, Rgba::BLACK), &mut NoGlyphs);
		assert_eq!(
			sh.atlas.lookups(),
			1,
			"effects, position and paint do not look up glyph keys again"
		);
	}

	#[test]
	fn canvas_allocates_frame_data_only_on_first_upload() {
		let gpu = Gpu::new().unwrap();
		let renderer = Renderer::new(&gpu);
		let mut canvas = Canvas::new(&gpu.device);
		assert_eq!(canvas.memory().frame_data, 0);
		canvas.age_pool(&renderer.sh, POOL_FRAMES);
		assert_eq!(canvas.memory().frame_data, 0);
		assert_eq!(canvas.frame_data_for(&renderer.sh, &gpu.device, FIRST_CAPS), 0);
		assert!(canvas.memory().frame_data > 0);
	}

	/// A prepass of the recording the last prepass had keeps its content
	/// hashes while what they read besides it (`key`) holds; new image
	/// contents, another recording or a scene without identity hash again.
	#[test]
	fn unchanged_recordings_keep_their_hashes() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let sh = shared_mut(&mut renderer.sh);
		let mut canvas = Canvas::new(&gpu.device);
		let id = FragmentId::next();
		let recording = fragment(1, id);
		canvas.prepare_recording(sh, &gpu, &recording, 7, &mut NoGlyphs);
		let hashes = canvas.hashes.cmd.clone();
		assert_eq!(hashes.len(), recording.scene.cmds.len());
		// A prepass that hashes again overwrites the mark.
		let mark = |canvas: &mut Canvas| canvas.hashes.cmd[0] = !hashes[0];
		mark(&mut canvas);
		canvas.prepare_recording(sh, &gpu, &recording, 7, &mut NoGlyphs);
		assert_eq!(canvas.hashes.cmd[0], !hashes[0], "the same recording is not hashed again");
		canvas.prepare_recording(sh, &gpu, &recording, 8, &mut NoGlyphs);
		assert_eq!(canvas.hashes.cmd, hashes, "new image contents hash it again");
		mark(&mut canvas);
		let copy = fragment(1, id);
		canvas.prepare_recording(sh, &gpu, &copy, 8, &mut NoGlyphs);
		assert_eq!(canvas.hashes.cmd, hashes, "another recording of the same content is hashed");
		mark(&mut canvas);
		canvas.prepare(sh, &gpu, &copy.scene, &mut NoGlyphs);
		assert_eq!(canvas.hashes.cmd, hashes, "a scene without identity is always hashed");
	}

	/// An image rewritten in place replans the unchanged recording drawing
	/// it, which redraws the image and shows parents new pixels.
	#[test]
	fn images_rewritten_in_place_damage_unchanged_recordings() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let image = renderer.upload_image(&gpu, &crate::ImageData {
			width:  2,
			height: 2,
			format: crate::ImageFormat::Rgba8Premul,
			bytes:  vec![255; 16],
		});
		let id = FragmentId::next();
		let mut content = Scene::new();
		let at = Rect::new(4.0, 4.0, 16.0, 16.0);
		content.image(at, Radii::ZERO, image, 1.0, crate::Sampling::Nearest);
		let recording = Arc::new(Fragment { id, version: 1, size: [40.0, 30.0], scene: content });
		let mut scene = Scene::new();
		scene.fragment(Rect::new(8.0, 8.0, 40.0, 30.0), &recording);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "unchanged, nothing replans");
		let generation = renderer.fragments.get(id).unwrap().generation;
		let region = crate::ImageRegion { x: 0, y: 0, width: 1, height: 1 };
		renderer.update_image(&gpu, image, region, &[0, 0, 0, 255], 4);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "new texels replan it");
		let f = renderer.fragments.get(id).unwrap();
		assert!(f.canvas.redraw.as_ref().is_some_and(|r| !r.is_empty()), "and redraw the image");
		assert!(f.generation > generation, "which parents see");
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "then it rests again");
	}

	/// A parent scheduled only because a fragment it draws into its own
	/// canvas plans keeps its last plan when that fragment then shows
	/// nothing new, and plans when it does. A parent that paints nothing
	/// over the fragment leaves it to the present pass in a window frame
	/// ([`Hoisting`]): it draws none of it, so it never plans for it, and
	/// the frame shows the fragment's new pixels all the same.
	#[test]
	fn parents_replan_only_when_children_show_something_new() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let (parent, child) = (FragmentId::next(), FragmentId::next());
		// Version `version` of the child, drawing what `fragment(look, ..)`
		// draws.
		let kid = |version: u64, look: u64| {
			let scene = fragment(look, child).scene.clone();
			Arc::new(Fragment { id: child, version, size: [40.0, 30.0], scene })
		};
		let first = kid(1, 1);
		let mut inner = Scene::new();
		fill(&mut inner, Rect::new(0.0, 0.0, 60.0, 40.0), Rgba::new(0.2, 0.2, 0.2, 1.0));
		inner.fragment(Rect::new(2.0, 2.0, 40.0, 30.0), &first);
		// Painted over the child: only the parent's own canvas can composite
		// the two in order.
		fill(&mut inner, Rect::new(30.0, 20.0, 20.0, 15.0), Rgba::new(0.9, 0.9, 0.9, 0.5));
		let host =
			Arc::new(Fragment { id: parent, version: 1, size: [60.0, 40.0], scene: inner });
		// The window draws the parent and, below it, the child's newest
		// version (which the parent's reference shows too).
		let window = |newest: &Arc<Fragment>| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(0.0, 0.0, 60.0, 40.0), &host);
			scene.fragment(Rect::new(10.0, 42.0, 40.0, 30.0), newest);
			scene
		};
		assert_eq!(frame(&mut renderer, &gpu, &window(&first)).canvases, 2);
		assert_eq!(frame(&mut renderer, &gpu, &window(&first)).canvases, 0);
		let t = frame(&mut renderer, &gpu, &window(&kid(2, 1)));
		assert_eq!(t.canvases, 1, "a new version drawing the same replans the child only");
		let kept = renderer.fragments.get(parent).unwrap();
		assert!(kept.next.is_none(), "the parent drops the view it was scheduled for");
		let planned = renderer.fragments.get(parent).unwrap().planned;
		let t = frame(&mut renderer, &gpu, &window(&kid(3, 2)));
		assert_eq!(t.canvases, 2, "a child showing something new renders its parent");
		assert_eq!(t.replayed, 1, "which replays its plan");
		assert_eq!(renderer.fragments.get(parent).unwrap().planned, planned);
		// The same parent without anything over the child.
		let mut renderer = Renderer::new(&gpu);
		let (parent, child) = (FragmentId::next(), FragmentId::next());
		let kid = |version: u64| fragment(version, child);
		let mut inner = Scene::new();
		fill(&mut inner, Rect::new(0.0, 0.0, 60.0, 40.0), Rgba::new(0.2, 0.2, 0.2, 1.0));
		inner.fragment(Rect::new(2.0, 2.0, 40.0, 30.0), &kid(1));
		let host =
			Arc::new(Fragment { id: parent, version: 1, size: [60.0, 40.0], scene: inner });
		let window = |newest: &Arc<Fragment>| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(0.0, 0.0, 60.0, 40.0), &host);
			scene.fragment(Rect::new(10.0, 42.0, 40.0, 30.0), newest);
			scene
		};
		assert_eq!(frame(&mut renderer, &gpu, &window(&kid(1))).canvases, 2);
		let shown = renderer.frame_version;
		let planned = renderer.fragments.get(parent).unwrap().planned;
		let t = frame(&mut renderer, &gpu, &window(&kid(2)));
		assert_eq!(t.canvases, 1, "the child alone: the parent's canvas holds none of it");
		assert_eq!(renderer.fragments.get(parent).unwrap().planned, planned);
		assert!(renderer.frame_version > shown, "the copy draws the child's new pixels");
	}

	/// A parent waiting on a child that shows new pixels replays its plan
	/// (patching the items of the reference) and draws like a parent planned
	/// afresh.
	#[test]
	fn waiting_parents_replay_their_plan_like_a_fresh_one() {
		let gpu = Gpu::new().unwrap();
		let (parent, child) = (FragmentId::next(), FragmentId::next());
		let kid = |version: u64, shade: f32| {
			let mut scene = Scene::new();
			content(&mut scene);
			fill(&mut scene, Rect::new(0.0, 24.0, 8.0, 6.0), Rgba::new(shade, shade, shade, 1.0));
			Arc::new(Fragment { id: child, version, size: [40.0, 30.0], scene })
		};
		let first = kid(1, 1.0);
		let mut inner = Scene::new();
		fill(&mut inner, Rect::new(0.0, 0.0, 60.0, 40.0), Rgba::new(0.2, 0.2, 0.2, 1.0));
		inner.fragment(Rect::new(2.0, 2.0, 40.0, 30.0), &first);
		fill(&mut inner, Rect::new(30.0, 20.0, 20.0, 15.0), Rgba::new(0.9, 0.9, 0.9, 0.5));
		let host =
			Arc::new(Fragment { id: parent, version: 1, size: [60.0, 40.0], scene: inner });
		let window = |newest: &Arc<Fragment>| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(0.0, 0.0, 60.0, 40.0), &host);
			scene.fragment(Rect::new(10.0, 42.0, 40.0, 30.0), newest);
			scene
		};
		let draw = |renderer: &mut Renderer, newest: &Arc<Fragment>| {
			renderer.render_to_image(&gpu, &window(newest), &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK)
		};
		let mut renderer = Renderer::new(&gpu);
		draw(&mut renderer, &first);
		let planned = renderer.fragments.get(parent).unwrap().planned;
		let second = kid(2, 0.0);
		let a = draw(&mut renderer, &second);
		let t = renderer.frame_timings();
		assert_eq!((t.canvases, t.replayed), (2, 1), "the child plans, its parent replays");
		assert_eq!(renderer.fragments.get(parent).unwrap().planned, planned, "without planning");
		let b = draw(&mut Renderer::new(&gpu), &second);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
		}
	}

	/// A new opacity of a slotted layer the canvas composites from its cached
	/// raster replays the canvas's plan (patching the composite and its
	/// items), which draws like a canvas planned afresh at that opacity.
	#[test]
	fn slot_opacity_ticks_replay_the_plan_compositing_the_layer() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let id = FragmentId::next();
		let slot = crate::SlotId::next();
		let mut inner = Scene::new();
		fill(&mut inner, Rect::new(0.0, 0.0, 48.0, 40.0), Rgba::new(0.2, 0.2, 0.2, 1.0));
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 40.0, 30.0));
		layer.transform = Mat4::from_translation(Vec3::new(4.0, 4.0, 0.0));
		layer.slot = Some(slot);
		inner.push_layer(layer);
		content(&mut inner);
		inner.pop_layer();
		let recording = Arc::new(Fragment { id, version: 1, size: [48.0, 40.0], scene: inner });
		let mut scene = Scene::new();
		scene.fragment(Rect::new(8.0, 8.0, 48.0, 40.0), &recording);
		let value = |opacity| crate::SlotValue { opacity: Some(opacity), transform: None };
		renderer.set_slot(slot, value(0.6));
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!((t.canvases, t.replayed), (1, 0), "the first plan rasters the layer");
		renderer.set_slot(slot, value(0.5));
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!((t.canvases, t.replayed), (1, 0), "one that rastered plans again");
		let planned = renderer.fragments.get(id).unwrap().planned;
		renderer.set_slot(slot, value(0.4));
		let t = frame(&mut renderer, &gpu, &scene);
		assert_eq!((t.canvases, t.replayed), (1, 1), "one from the cached raster replays");
		assert_eq!(renderer.fragments.get(id).unwrap().planned, planned, "without planning");
		renderer.set_slot(slot, value(0.3));
		let a = renderer.render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		assert_eq!(renderer.frame_timings().replayed, 1);
		let mut fresh = Renderer::new(&gpu);
		fresh.set_slot(slot, value(0.3));
		let b = fresh.render_to_image(&gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
		}
	}

	/// A recording changed in one of eight damage tiles plans its changed
	/// command and, of the commands it draws as before, only those its
	/// damage reaches: its tiles, redraw and pixels are those of a plan of
	/// every command.
	#[test]
	fn rerecorded_fragments_plan_only_what_their_damage_reaches() {
		let gpu = Gpu::new().unwrap();
		let id = FragmentId::next();
		let tiles = |version: u64, hot: Rgba| {
			let mut scene = Scene::new();
			for i in 0..8 {
				let x = i as f32 * 128.0 + 32.0;
				let color = if i == 3 { hot } else { Rgba::WHITE };
				fill(&mut scene, Rect::new(x, 32.0, 24.0, 24.0), color);
				scene.ring(
					Rect::new(x + 40.0, 32.0, 24.0, 24.0),
					Radii::ZERO,
					2.0,
					&Paint::Solid(Rgba::WHITE),
				);
			}
			Arc::new(Fragment { id, version, size: [1024.0, 128.0], scene })
		};
		let window = |frag: &Arc<Fragment>| {
			let mut scene = Scene::new();
			scene.fragment(Rect::new(0.0, 0.0, 1024.0, 128.0), frag);
			scene
		};
		let run = |whole: bool| {
			let mut renderer = Renderer::new(&gpu);
			let first = window(&tiles(1, Rgba::WHITE));
			renderer.render_to_image(&gpu, &first, &mut NoGlyphs, 1024, 128, 1.0, Rgba::BLACK);
			renderer.fragments.get_mut(id).unwrap().canvas.leaves.whole = whole;
			let second = window(&tiles(2, Rgba::new(1.0, 0.0, 0.0, 1.0)));
			let image =
				renderer.render_to_image(&gpu, &second, &mut NoGlyphs, 1024, 128, 1.0, Rgba::BLACK);
			let canvas = &renderer.fragments.get(id).unwrap().canvas;
			let leaves = (canvas.leaves.walked, canvas.leaves.redrawn, canvas.leaves.kept);
			(image, canvas.tiles.clone(), canvas.redraw.clone(), leaves)
		};
		let (a, tiles_a, redraw_a, leaves) = run(false);
		assert_eq!(leaves, (1, 1, 14), "the new square planned, its tile's ring redrawn, 14 kept");
		let (b, tiles_b, redraw_b, whole) = run(true);
		assert_eq!(whole, (16, 0, 0), "every command planned");
		assert_eq!(tiles_a, tiles_b);
		assert_eq!(redraw_a, redraw_b);
		for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			assert!(off <= Some(1), "pixel {} {}: {p:?} vs {q:?}", i % 1024, i / 1024);
		}
	}

	/// Free targets move between canvases through the recycler, and only
	/// between frames: a target freed mid-frame stays with its canvas, a
	/// pool's long idle targets and a dropped canvas's targets then serve
	/// another canvas's misses (frame targets included) without creating
	/// textures.
	#[test]
	fn free_targets_move_between_canvases_through_the_recycler() {
		let gpu = Gpu::new().unwrap();
		let device = &gpu.device;
		let mut renderer = Renderer::new(&gpu);
		let sh = shared_mut(&mut renderer.sh);
		sh.frame = 1;
		let mut a = Canvas::new(device);
		let mut b = Canvas::new(device);
		let i = a.acquire(sh, device, 100, 70);
		a.release(Tex::Pool(i));
		assert_eq!(a.timings.created, 1);
		b.acquire(sh, device, 100, 70);
		assert_eq!(b.timings.created, 1, "a target freed mid-frame stays with its canvas");
		a.end_frame(sh, 1);
		assert_eq!(sh.recycler.len(), 0, "a target just used stays in its pool");
		let late = 1 + POOL_FRAMES;
		a.age_pool(sh, late);
		assert_eq!(a.pool.iter().flatten().count(), 0, "idle long, it leaves its pool");
		assert_eq!(sh.recycler.len(), 1);
		sh.frame = late + 1;
		b.timings.created = 0;
		b.acquire(sh, device, 90, 64);
		assert_eq!(b.timings.created, 1, "a miss of another size class creates its own");
		assert_eq!(sh.recycler.len(), 1);
		b.timings.created = 0;
		b.acquire(sh, device, 90, 70);
		assert_eq!(b.timings.created, 0, "another canvas's miss of its size class takes it");
		assert_eq!(sh.recycler.len(), 0);
		let mut c = Canvas::new(device);
		let ensure = |canvas: &mut Canvas, px| {
			let view = View {
				px,
				scale: 1.0,
				device: 1.0,
				clear: Rgba::TRANSPARENT,
				clip: None,
				window: None,
				drawable: None,
			};
			canvas.frame_dims = view.frame_dims(sh.max_dim);
			canvas.ensure_frame(sh, device, view);
		};
		ensure(&mut c, [200, 100]);
		assert_eq!(c.timings.created, 1);
		c.recycle_into(&sh.recycler);
		assert!(c.frame_target.is_none() && c.full_redraw, "a recycled canvas starts over");
		ensure(&mut b, [250, 90]);
		assert_eq!(b.timings.created, 0, "a dropped canvas's frame serves another frame");
		assert_eq!(b.frame_target.as_ref().map(|t| [t.w, t.h]), Some([256, 128]));
	}

	/// A cache raster sampled for longer than a free pool target lives
	/// returns to the pool with a fresh idle time when it is no longer
	/// sampled, so the next miss reuses it instead of a new texture.
	#[test]
	fn a_long_lived_cache_raster_returns_to_the_pool_alive() {
		let gpu = Gpu::new().unwrap();
		let device = &gpu.device;
		let mut renderer = Renderer::new(&gpu);
		let sh = shared_mut(&mut renderer.sh);
		sh.frame = 1;
		let mut c = Canvas::new(device);
		let target = c.take_target(sh, device, 64, 64);
		c.cache.insert(7, CacheEntry {
			target,
			rect: [0, 0, 64, 64],
			scale: 1.0,
			offset: [0.0; 2],
			factor: 1.0,
			ext: [64, 64],
			created: 1,
			used: 1,
			ordered: true,
			complete: true,
			items: Vec::new(),
			nested: Vec::new(),
			content: 0,
		});
		let last = 3 * POOL_FRAMES;
		for frame in 1..=last {
			if let Some(e) = c.cache.get_mut(&7) {
				e.used = frame;
			}
			c.end_frame(sh, frame);
		}
		assert_eq!(c.cache.len(), 1, "sampled every frame, it stays cached");
		c.end_frame(sh, last + 1);
		assert!(c.cache.is_empty(), "unsampled, it returns to the pool");
		assert_eq!(c.pool.iter().flatten().count(), 1, "alive, not expired at once");
		assert_eq!(sh.recycler.len(), 0);
		sh.frame = last + 2;
		c.timings.created = 0;
		c.acquire(sh, device, 64, 64);
		assert_eq!(c.timings.created, 0, "the next miss reuses it");
	}

	/// The persistent frame target is a bucket around the frame's size: a
	/// small resize redraws in full but allocates nothing.
	#[test]
	fn small_resizes_keep_the_frame_target() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let mut scene = Scene::new();
		fill(&mut scene, Rect::new(4.0, 4.0, 20.0, 20.0), Rgba::WHITE);
		let mut draw = |w: u32, h: u32| {
			renderer.render_offscreen(&gpu, &scene, &mut NoGlyphs, w, h, 1.0, Rgba::BLACK);
			renderer.frame_timings()
		};
		assert!(draw(60, 50).full_redraw);
		assert!(!draw(60, 50).full_redraw);
		for (w, h) in [(61, 50), (61, 51), (59, 49), (64, 64)] {
			let t = draw(w, h);
			assert!(t.full_redraw, "{w}x{h} redraws in full");
			assert_eq!(t.created, 0, "{w}x{h} keeps the target");
		}
		assert_eq!(draw(65, 64).created, 1, "beyond its bucket it takes another");
	}

	/// What a fragment's references see of it, `shown` within it.
	fn seen(shown: Rect, reach: [f32; 2]) -> Seen {
		Seen { shown: Some(shown), reach }
	}

	/// A window holds what shows and the margin around it on whole tiles,
	/// stays while a scroll keeps within it, moves past it, and shrinks
	/// back after showing the whole fragment once.
	#[test]
	fn windows_hold_what_shows_and_move_only_past_their_margin() {
		let t = crate::damage::TILE;
		let full = [400, 20000];
		let reach = [400.0, 600.0];
		let at = |y: f32| seen(Rect::new(0.0, y, 400.0, 600.0), reach);
		let (w, px) = window_of(None, at(5000.0), 1.0, full);
		assert_eq!((w.at, px), ([0, 4736], [400, 1152]), "what shows, a texel and the margin");
		assert_eq!(w.cap, [400, 1536], "the texture holds what the clips allow, in steps");
		assert!(px[1] <= 600 + 2 * (WINDOW_MARGIN + t) + 2);
		let kept = window_of(Some((w, px)), at(5100.0), 1.0, full);
		assert_eq!(kept, (w, px), "a scroll within the margin keeps the window");
		let (moved, mpx) = window_of(Some((w, px)), at(5300.0), 1.0, full);
		assert_eq!(moved.at[1] % t, 0, "on whole tiles");
		assert!(moved.at[1] < 5299 && moved.at[1] + mpx[1] > 5901, "holding what shows");
		assert!(mpx[1] <= moved.cap[1]);
		let whole = seen(Rect::new(0.0, 0.0, 400.0, 20000.0), [400.0, 20000.0]);
		let (big, bpx) = window_of(Some((moved, mpx)), whole, 1.0, full);
		assert_eq!((big.at, bpx), ([0, 0], full), "a capture of all of it gets all of it");
		let back = window_of(Some((big, bpx)), at(5300.0), 1.0, full);
		assert_eq!(back, (moved, mpx), "and the window shrinks back once less shows");
		let (none, npx) = window_of(None, Seen::default(), 1.0, full);
		assert_eq!((none.at, npx), ([0, 0], full), "nothing recorded as shown: the whole raster");
	}

	/// A moved window keeps the hashes of the tiles it held in full; the
	/// rest redraw. Origins off the tile grid keep nothing.
	#[test]
	fn moved_windows_keep_the_tiles_they_held() {
		let prev: Vec<u64> = (0..12).collect();
		let s = STALE_TILE;
		let from = [0, 0, 300, 512];
		assert_eq!(
			moved_tiles(&prev, from, [0, 128, 300, 512]),
			Some(vec![3, 4, 5, 6, 7, 8, 9, 10, 11, s, s, s]),
			"scrolled down a tile: the bottom row is new",
		);
		assert_eq!(
			moved_tiles(&prev, from, [128, 0, 172, 256]),
			Some(vec![1, 2, 4, 5]),
			"a window within the old one keeps everything, edge tiles included",
		);
		assert_eq!(
			moved_tiles(&prev, from, [0, 0, 400, 128]),
			Some(vec![0, 1, s, s]),
			"a tile reaching past the old extent redraws",
		);
		assert_eq!(moved_tiles(&prev, from, [0, 100, 300, 512]), None, "off the tile grid");
		assert_eq!(moved_tiles(&prev[..6], from, [0, 128, 300, 512]), None, "other tiles");
		assert_eq!(overlap(from, [0, 128, 300, 512]), Some(([0, 128], [0, 0], [300, 384])));
		assert_eq!(overlap(from, [0, 512, 300, 512]), None);
	}

	/// A fragment far taller than the frame rasters only a window around
	/// what shows: scrolled within the margin it plans nothing; scrolled
	/// past it, its window moves keeping the tiles it still holds (no full
	/// redraw, and the second move allocates nothing), unless those are
	/// few: then it redraws whole and copies none over; and it draws like
	/// its content inlined throughout.
	#[test]
	fn tall_fragments_raster_only_a_window_around_what_shows() {
		let gpu = Gpu::new().unwrap();
		let size = [40.0, 4000.0];
		let stripes = |scene: &mut Scene, o: [f32; 2]| {
			for i in 0..400 {
				let k = i as f32;
				let color = Rgba::new((k % 7.0) / 7.0, (k % 5.0) / 5.0, (k % 3.0) / 3.0, 1.0);
				fill(scene, Rect::new(o[0], o[1] + k * 10.0, size[0], 10.0), color);
			}
		};
		let id = FragmentId::next();
		let mut recording = Scene::new();
		stripes(&mut recording, [0.0; 2]);
		let frag = Arc::new(Fragment { id, version: 1, size, scene: recording });
		let rect = |y: f32| Rect::new(10.0, -y, size[0], size[1]);
		let referenced = |y: f32| {
			let mut scene = Scene::new();
			scene.fragment(rect(y), &frag);
			scene
		};
		let check = |renderer: &mut Renderer, y: f32| {
			let mut inline = Scene::new();
			inline.push_clip(rect(y), Radii::ZERO);
			stripes(&mut inline, [10.0, -y]);
			inline.pop_clip();
			let draw = |r: &mut Renderer, s: &Scene| {
				r.render_to_image(&gpu, s, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK)
			};
			let a = draw(renderer, &referenced(y));
			let b = draw(&mut Renderer::new(&gpu), &inline);
			for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
				let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
				assert!(off <= Some(1), "scrolled {y}, pixel {} {}: {p:?} vs {q:?}", i % 64, i / 64);
			}
		};
		let mut renderer = Renderer::new(&gpu);
		assert_eq!(frame(&mut renderer, &gpu, &referenced(1000.0)).canvases, 1);
		let f = renderer.fragments.get(id).unwrap();
		let (window, px) = (f.window, f.px);
		assert!(px[1] <= 64 + 2 * (WINDOW_MARGIN + crate::damage::TILE) + 2, "{px:?}");
		let texture = f.canvas.frame_target.as_ref().map_or_default(|t| t.h);
		assert!(texture <= window.cap[1].next_multiple_of(64), "the target holds the window");
		assert!(texture < 2048, "not the fragment's 4000 px");
		check(&mut renderer, 1000.0);
		let t = frame(&mut renderer, &gpu, &referenced(1100.0));
		assert_eq!(t.canvases, 0, "scrolled within the margin it plans nothing");
		assert_eq!(renderer.fragments.get(id).unwrap().window, window);
		check(&mut renderer, 1100.0);
		// Half a window on, twice, then far enough to keep a tile of five.
		for (y, created, kept) in
			[(1400.0, None, true), (1700.0, Some(0), true), (2200.0, Some(0), false)]
		{
			let t = frame(&mut renderer, &gpu, &referenced(y));
			assert_eq!(t.canvases, 1, "scrolled to {y}, past the margin, the window moves");
			if let Some(created) = created {
				assert_eq!(t.created, created, "into a target of its size class, recycled");
			}
			let f = renderer.fragments.get(id).unwrap();
			assert_ne!(f.window.at, window.at);
			let area = |r: &[u32; 4]| u64::from(r[2]) * u64::from(r[3]);
			let redrawn = f
				.canvas
				.redraw
				.as_ref()
				.map(|r| r.iter().map(area).sum::<u64>());
			let whole = u64::from(f.px[0]) * u64::from(f.px[1]);
			if kept {
				assert!(redrawn.is_some_and(|a| a < whole), "only what it did not hold: {redrawn:?}");
			} else {
				assert_eq!(redrawn, Some(whole), "most of it: all of it");
				assert_eq!(t.passes, 2, "its own pass and the copy: nothing is copied over first");
			}
			check(&mut renderer, y);
		}
	}
	/// A slot's value replans the canvases drawing a layer that names it, with
	/// no new recording; the same value again, or none, replans nothing.
	#[test]
	fn slot_values_replan_canvases_without_new_versions() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let id = FragmentId::next();
		let slot = crate::SlotId::next();
		let mut inner = Scene::new();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 40.0, 30.0));
		layer.slot = Some(slot);
		inner.push_layer(layer);
		content(&mut inner);
		inner.pop_layer();
		let recording = Arc::new(Fragment { id, version: 1, size: [40.0, 30.0], scene: inner });
		let mut scene = Scene::new();
		scene.fragment(Rect::new(8.0, 8.0, 40.0, 30.0), &recording);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "unchanged");
		let value = |opacity| crate::SlotValue { opacity: Some(opacity), transform: None };
		renderer.set_slot(slot, value(0.5));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "a new slot value replans it");
		assert_eq!(renderer.fragments.get(id).unwrap().version, 1, "the recording is the same");
		renderer.set_slot(slot, value(0.5));
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 0, "the same value again");
		renderer.remove_slot(slot);
		assert_eq!(frame(&mut renderer, &gpu, &scene).canvases, 1, "a removed slot replans it");
	}

	/// A slotted layer of the root scene damages only the tiles its old and new
	/// composite touch.
	#[test]
	fn slotted_root_layer_damages_only_its_tiles() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let slot = crate::SlotId::next();
		let bounds = Rect::new(300.0, 300.0, 40.0, 40.0);
		let mut scene = Scene::new();
		fill(&mut scene, Rect::new(0.0, 0.0, 512.0, 512.0), Rgba::new(0.9, 0.9, 0.9, 1.0));
		let mut layer = Layer::new(bounds);
		layer.slot = Some(slot);
		scene.push_layer(layer);
		fill(&mut scene, bounds, Rgba::new(0.1, 0.2, 0.8, 1.0));
		scene.pop_layer();
		let draw = |renderer: &mut Renderer| {
			renderer.render_offscreen(&gpu, &scene, &mut NoGlyphs, 512, 512, 1.0, Rgba::BLACK);
			renderer.frame_timings()
		};
		draw(&mut renderer);
		// Device rects `[x, y, w, h]` of the redraw, within `[x0, y0, x1, y1]`.
		let within = |renderer: &Renderer, [x0, y0, x1, y1]: [u32; 4]| {
			let rects = renderer.root.redraw.as_ref().expect("a partial redraw");
			!rects.is_empty()
				&& rects
					.iter()
					.all(|r| r[0] >= x0 && r[1] >= y0 && r[0] + r[2] <= x1 && r[1] + r[3] <= y1)
		};
		renderer.set_slot(slot, crate::SlotValue { opacity: Some(0.4), transform: None });
		let t = draw(&mut renderer);
		assert!(!t.full_redraw);
		assert!(within(&renderer, [256, 256, 384, 384]), "{:?}", renderer.root.redraw);
		let shift = Mat4::from_translation(Vec3::new(40.0, 0.0, 0.0));
		renderer.set_slot(slot, crate::SlotValue { opacity: Some(0.4), transform: Some(shift) });
		let t = draw(&mut renderer);
		assert!(!t.full_redraw);
		assert!(within(&renderer, [256, 256, 512, 384]), "{:?}", renderer.root.redraw);
	}
}
