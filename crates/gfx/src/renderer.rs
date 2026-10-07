//! GPU resources, per-frame buffers, command encoding and the public
//! [`Renderer`] entry points. Scene traversal lives in `plan.rs`.

use std::{
	borrow::Cow,
	collections::VecDeque,
	ops::Range,
	sync::{Arc, Weak},
};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use stencil_color::Rgba;
#[cfg(not(target_arch = "wasm32"))]
use stencil_color::{PremulRgba8, Rgba8};
use wgpu::util::StagingBelt;

use crate::{
	Error, Gpu, Presented, RenderOptions, Surface,
	atlas::{Atlas, AtlasGeometry},
	gpu_types::{Comp, FParams, Globals, Prim, fmode},
	image::{ImageData, ImageFormat, ImageRegion},
	scene::{BlendMode, GlyphSource, ImageId, ImageLease, ImageRetirement, Scene},
	surface::Acquired,
};

/// Every internal render target uses this format (surfaces get a final blit).
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Most texel bytes of freed images [`Renderer::remove_image`] keeps for
/// [`Renderer::upload_image`] to write into again.
const FREE_IMAGE_BYTES: u64 = 16 << 20;
/// Stride of one dynamic-offset uniform slot.
pub const SLOT: u64 = 256;
/// Staging belt chunk size: a typical frame's uploads share one chunk.
const BELT_CHUNK: u64 = 1 << 20;

/// A texture referenced by planned draws and filter passes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tex {
	/// 1x1 transparent placeholder.
	Dummy,
	/// Index into the target pool.
	Pool(usize),
	/// A cached layer raster, by content key.
	Cache(u64),
	/// A backdrop-filter result atlas (one or more layers' results), by id.
	Backdrop(u64),
	/// The persistent frame (root surface), redrawn only where damaged.
	Frame,
	/// An uploaded image, by id.
	Image(u64),
}

/// Which pipeline a draw uses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pipe {
	/// The primitive uber-shader.
	Prim,
	/// Layer/backdrop composite with a blend mode.
	Comp(BlendMode),
}

/// An instanced draw: `range` indexes `prims` or `comps` depending on `pipe`.
#[derive(Clone, Debug)]
pub struct Draw {
	pub pipe:  Pipe,
	pub tex:   Tex,
	pub range: Range<u32>,
}

/// A GPU operation in execution order.
#[derive(Clone, Debug)]
pub enum Op {
	/// Render pass drawing instances into a target.
	Pass {
		target:  Tex,
		extent:  [u32; 2],
		globals: u32,
		clear:   Option<[f64; 4]>,
		draws:   Vec<Draw>,
	},
	/// Full-target filter pass.
	Filter { target: Tex, extent: [u32; 2], params: u32, src: Tex, aux: Tex },
	/// Texel copy of `src`'s top-left `extent` into `dst`.
	Copy { src: Tex, dst: Tex, extent: [u32; 2] },
	/// One render pass drawing several scissored slots into a cleared target,
	/// each with its own pass globals (backdrop sources packed in an atlas).
	Compose { target: Tex, extent: [u32; 2], slots: Vec<Slot> },
	/// Backdrop extraction of several regions of `src` into a cleared atlas:
	/// one scissored filter draw per `(params, rect)`.
	Extract { target: Tex, extent: [u32; 2], src: Tex, slots: Vec<(u32, [u32; 4])> },
}

/// One scissored slot of an [`Op::Compose`].
#[derive(Clone, Debug)]
pub struct Slot {
	/// Pass globals mapping the slot's logical px into the target.
	pub globals: u32,
	/// Scissor rect `[x, y, w, h]`, device px.
	pub rect:    [u32; 4],
	pub draws:   Vec<Draw>,
}

/// A render target texture with its sampling bind group.
#[derive(Debug)]
pub struct Target {
	pub texture:   wgpu::Texture,
	pub view:      wgpu::TextureView,
	pub bind:      wgpu::BindGroup,
	pub w:         u32,
	pub h:         u32,
	pub busy:      bool,
	pub last_used: u64,
}

/// A cached layer raster (after the layer's filters and minification).
#[derive(Debug)]
pub struct CacheEntry {
	pub target:   Target,
	/// Texel rect `[x0, y0, w, h]` of the raster (before minification),
	/// relative to the texel the layer's anchor falls in.
	pub rect:     [i64; 4],
	pub scale:    f32,
	pub offset:   [f32; 2],
	/// Minification factor applied after filters.
	pub factor:   f32,
	/// Used extent of `target`.
	pub ext:      [u32; 2],
	/// Frame that rendered it.
	pub created:  u64,
	/// Last frame that sampled it.
	pub used:     u64,
	/// Its passes run in planning order (it was planned outside every
	/// see-through surface), so later layers of the frame it was rendered
	/// in may sample it too.
	pub ordered:  bool,
	/// Every glyph drawn into it found atlas room; a raster missing glyphs
	/// is drawn again next frame instead of reused.
	pub complete: bool,
	/// What was drawn into it: `(bounds, hash)` per item, in its local px
	/// relative to the texel its anchor falls in.
	pub items:    Vec<(crate::Rect, u64)>,
	/// Cache entries of the layers nested in it: kept while it is reused.
	pub nested:   Vec<u64>,
}

/// A cached backdrop-filter result: a slot of a backdrop atlas.
#[derive(Debug)]
pub struct BackdropEntry {
	/// Atlas holding the result (`Renderer::backdrop_atlases`).
	pub atlas:   u64,
	/// Texel origin of the result (region plus margins) in the atlas.
	pub origin:  [u32; 2],
	/// Frame that rendered it.
	pub created: u64,
	/// Last frame that sampled it.
	pub used:    u64,
}

/// A texture of backdrop-filter results, filtered in one batch.
#[derive(Debug)]
pub struct BackdropAtlas {
	pub target: Target,
	/// Used extent (what the filter passes covered).
	pub ext:    [u32; 2],
	/// Last frame that rendered or sampled one of its results.
	pub used:   u64,
}

/// Renderer-local pixels for an immutable retained SVG source.
#[derive(Debug)]
pub(crate) struct SvgRasterCache {
	pub source:  Weak<crate::svg::DeferredSvg>,
	pub entries: Vec<SvgRasterEntry>,
}

#[derive(Debug)]
pub(crate) struct SvgRasterEntry {
	/// Requested pixel-grid rectangle in source-local coordinates.
	pub rect:   [i64; 4],
	pub scale:  f32,
	/// Actual placement returned by the source.
	pub bounds: crate::Rect,
	pub image:  crate::ImageId,
	pub used:   u64,
}

/// An uploaded image.
#[derive(Debug)]
pub struct ImageEntry {
	pub texture: wgpu::Texture,
	pub view:    wgpu::TextureView,
	pub bind:    wgpu::BindGroup,
	pub a8:      bool,
	/// Texel size.
	pub size:    [u32; 2],
	pub format:  wgpu::TextureFormat,
	/// Bumped by [`Renderer::update_image`] each time it rewrites texels:
	/// content hashes name an image by id and version
	/// ([`crate::damage::image_hash`]).
	pub version: u64,
}

impl ImageEntry {
	/// Texel bytes.
	fn bytes(&self) -> u64 {
		let bpp = self.format.block_copy_size(None).unwrap_or(4);
		u64::from(self.size[0]) * u64::from(self.size[1]) * u64::from(bpp)
	}
}

/// Freed images whose textures, views and bind groups
/// [`Renderer::upload_image`] reuses for an image of the same size and
/// format (a raster replaced every frame then only writes texels), oldest
/// first, at most [`FREE_IMAGE_BYTES`] of them.
#[derive(Debug, Default)]
struct FreeImages {
	entries: VecDeque<ImageEntry>,
	bytes:   u64,
}

impl FreeImages {
	/// Keeps `entry` for reuse, dropping the oldest beyond the byte budget.
	fn put(&mut self, entry: ImageEntry) {
		let bytes = entry.bytes();
		if bytes > FREE_IMAGE_BYTES {
			return;
		}
		self.bytes += bytes;
		self.entries.push_back(entry);
		while self.bytes > FREE_IMAGE_BYTES {
			let Some(old) = self.entries.pop_front() else {
				break;
			};
			self.bytes -= old.bytes();
		}
	}

	/// Takes the most recently freed image of `size` and `format`.
	fn take(&mut self, size: [u32; 2], format: wgpu::TextureFormat) -> Option<ImageEntry> {
		let i = self
			.entries
			.iter()
			.rposition(|e| e.size == size && e.format == format)?;
		let entry = self.entries.remove(i)?;
		self.bytes -= entry.bytes();
		Some(entry)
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
/// shared buffer ([`splits_frame_data`]) every region is a buffer of its own,
/// bound at offset 0, uploaded with a copy each.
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

/// The primitive, composite and filter pipelines drawing into targets of one
/// sample count.
#[derive(Debug)]
struct Raster {
	samples:       u32,
	prim:          wgpu::RenderPipeline,
	comp_normal:   wgpu::RenderPipeline,
	comp_multiply: wgpu::RenderPipeline,
	comp_screen:   wgpu::RenderPipeline,
	comp_knockout: wgpu::RenderPipeline,
	comp_mask:     wgpu::RenderPipeline,
	comp_plus:     wgpu::RenderPipeline,
	filter:        wgpu::RenderPipeline,
}

/// Pipelines, layouts and fixed resources.
#[derive(Debug)]
struct Pipelines {
	main_g0:       wgpu::BindGroupLayout,
	tex_layout:    wgpu::BindGroupLayout,
	filter_g0:     wgpu::BindGroupLayout,
	main_layout:   wgpu::PipelineLayout,
	filter_layout: wgpu::PipelineLayout,
	filter_module: wgpu::ShaderModule,
	/// Single-sample pipelines: every pass without MSAA.
	base:          Raster,
	/// Multisampled pipelines for [`Op::Pass`]es while MSAA is on.
	msaa:          Option<Raster>,
	blit:          FxHashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
	sampler:       wgpu::Sampler,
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

/// How [`Renderer::encode`] runs an [`Op::Pass`] under MSAA.
#[derive(Copy, Clone, Debug)]
struct Msaa {
	/// Index into `Renderer::shadows`.
	shadow:    usize,
	/// Copy the target into the shadow first: the pass loads the target's
	/// pixels and the shadow does not hold them.
	unresolve: bool,
}

/// Replays [`Scene`]s on the GPU: instanced primitives, layers, filters,
/// backdrop effects and readback.
#[derive(Debug)]
pub struct Renderer {
	pipes: Pipelines,
	pub(crate) atlas: Atlas,
	dummy: Target,
	pub(crate) pool: Vec<Option<Target>>,
	pub(crate) cache: FxHashMap<u64, CacheEntry>,
	pub(crate) images: FxHashMap<u64, ImageEntry>,
	pub(crate) svg_rasters: FxHashMap<u64, SvgRasterCache>,
	/// Uploaded models and their renders, by [`crate::Model::id`].
	pub(crate) models: FxHashMap<u64, crate::model_render::ModelGpu>,
	/// Model pipelines, built when the first model is drawn.
	pub(crate) model_pipes: Option<crate::model_render::ModelPipes>,
	/// Model renders planned this frame, encoded before `ops`.
	pub(crate) model_passes: Vec<crate::model_render::ModelPass>,
	/// Multisampled attachments of model renders, per size.
	pub(crate) model_targets: Vec<crate::model_render::ModelTarget>,
	free_images: FreeImages,
	retired_images: Arc<Mutex<Vec<ImageId>>>,
	image_leases: FxHashMap<u64, Weak<ImageRetirement>>,
	next_image: u64,
	pub(crate) frame: u64,
	pub(crate) max_dim: u32,
	pub(crate) prims: Vec<Prim>,
	/// The previous plan's instances, which its glyph runs index.
	pub(crate) prev_prims: Vec<Prim>,
	/// Glyph runs planned this frame, by content key.
	pub(crate) runs: FxHashMap<u64, crate::plan::GlyphRun>,
	/// The previous plan's glyph runs, reusable by identical runs.
	pub(crate) prev_runs: FxHashMap<u64, crate::plan::GlyphRun>,
	pub(crate) comps: Vec<Comp>,
	pub(crate) data: Vec<[f32; 4]>,
	/// Reusable transformed path geometry, tile bins and winding sweep scratch.
	pub(crate) path_tiles: crate::path::Tiles,
	pub(crate) globals: Vec<Globals>,
	pub(crate) fparams: Vec<FParams>,
	pub(crate) ops: Vec<Op>,
	/// While > 0, `release` keeps targets busy: planned ops are being placed
	/// out of planning order (inside a surface that backdrop filters see
	/// through), so an early release could hand a target to an op that runs
	/// before its last reader.
	pub(crate) hold: u32,
	/// Surfaces being planned, root first (backdrop see-through chain).
	pub(crate) chain: Vec<crate::plan::ChainSurf>,
	/// Reused, mapped staging memory for each frame's buffer uploads.
	belt: StagingBelt,
	/// This frame's instances, data and uniforms on the GPU.
	frame_buf: FrameBuf,
	main_bind: wgpu::BindGroup,
	filter_bind: wgpu::BindGroup,
	/// CPU phases of the last [`Renderer::render`].
	pub(crate) timings: crate::FrameTimings,
	/// GPU frame timer ([`Renderer::set_gpu_timing`]).
	gpu_timer: Option<crate::timing::GpuTimer>,
	/// Target of [`Renderer::render_offscreen`].
	offscreen: Option<wgpu::Texture>,
	/// Cached backdrop-filter results by input key.
	pub(crate) backdrops: FxHashMap<u64, BackdropEntry>,
	/// Textures holding backdrop-filter results, by id (`Tex::Backdrop`).
	pub(crate) backdrop_atlases: FxHashMap<u64, BackdropAtlas>,
	/// Next backdrop atlas id.
	pub(crate) next_atlas: u64,
	/// The persistent frame and what it was drawn for `(w, h, scale, clear)`.
	pub(crate) frame_target: Option<(Target, [u32; 4])>,
	/// Per damage tile of the persistent frame: hash of what it shows.
	pub(crate) tiles: Vec<u64>,
	/// The next frame must be redrawn in full (caches reset, resize, ...).
	pub(crate) full_redraw: bool,
	/// This frame's redraw: `None` for the whole frame, else the damaged
	/// device rects of the persistent frame (possibly none).
	pub(crate) redraw: Option<Vec<[u32; 4]>>,
	/// Root-space rects that backdrop filters recomputed this frame read.
	pub(crate) root_reads: Vec<crate::Rect>,
	/// Drawn items per surface of `chain`: `(logical bounds, hash)`.
	pub(crate) items: Vec<Vec<(crate::Rect, u64)>>,
	/// Per surface of `chain`: cache entries its nested layers composite.
	pub(crate) nested: Vec<Vec<u64>>,
	/// Content hashes of the scene being planned.
	pub(crate) hashes: crate::damage::SceneHashes,
	/// Filter params of the frame's damage clear (the clear color).
	pub(crate) clear_params: u32,
	/// Per surface of `chain`: whether a backdrop composite reads its target
	/// before it is finished (its passes must then stay in drawing order).
	pub(crate) read_mid: Vec<bool>,
	/// Edge coverage slope of [`Op::Pass`] draws ([`Globals::edge`]): MSAA
	/// narrows it to the sample spacing, anti-aliasing off makes it a step.
	pub(crate) edge: f32,
	/// Edge coverage slope of single-sample [`Op::Compose`] draws.
	pub(crate) pixel_edge: f32,
	/// Multisampled stand-ins of pass targets (MSAA on).
	shadows: Vec<Shadow>,
	/// Per op of `ops`: how an MSAA pass runs (`None` single-sample).
	msaa_ops: Vec<Option<Msaa>>,
	/// Filter params copying a target into its shadow.
	copy_params: u32,
}

/// Edge ramp slope per device px that reads as a hard edge.
const HARD_EDGE: f32 = 1.0e4;

/// Milliseconds since `start`.
fn ms_since(start: web_time::Instant) -> f64 {
	start.elapsed().as_secs_f64() * 1000.0
}

const fn uniform_entry(
	binding: u32,
	size: u64,
	visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility,
		ty: wgpu::BindingType::Buffer {
			ty:                 wgpu::BufferBindingType::Uniform,
			has_dynamic_offset: true,
			min_binding_size:   wgpu::BufferSize::new(size),
		},
		count: None,
	}
}

/// Whether the renderer's pipelines run on `adapter`: the main bind group's
/// three storage buffers ([`storage_entry`]) are read in the vertex and
/// fragment stages, which GL offers from 4.3 (ES 3.1), and not on every
/// driver in the vertex stage.
pub fn runs_on(adapter: &wgpu::Adapter) -> bool {
	adapter
		.get_downlevel_capabilities()
		.flags
		.contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
		&& adapter.limits().max_storage_buffers_per_shader_stage >= 3
}

/// PCI vendor id of VMware's virtual `SVGA 3D` display adapter.
const VMWARE: u32 = 0x15ad;

/// Whether the per-frame arrays need a buffer per binding ([`FrameBuf`]):
/// VMware's SVGA 3D driver misreads uniform and storage bindings at nonzero
/// offsets into one shared buffer, so primitives decode from the wrong bytes
/// (oversized or missing text, stray gradient blocks). `STENCIL_GPU_SPLIT=1`
/// forces the split layout on other adapters and `=0` turns it off.
pub(crate) fn splits_frame_data(info: &wgpu::AdapterInfo) -> bool {
	split_policy(info.vendor, std::env::var("STENCIL_GPU_SPLIT").ok().as_deref())
}

fn split_policy(vendor: u32, forced: Option<&str>) -> bool {
	match forced {
		Some("1" | "true") => true,
		Some("0" | "false") => false,
		_ => vendor == VMWARE,
	}
}

const fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
		ty: wgpu::BindingType::Buffer {
			ty:                 wgpu::BufferBindingType::Storage { read_only: true },
			has_dynamic_offset: false,
			min_binding_size:   None,
		},
		count: None,
	}
}

const fn texture_entry(
	binding: u32,
	dim: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility: wgpu::ShaderStages::FRAGMENT,
		ty: wgpu::BindingType::Texture {
			sample_type:    wgpu::TextureSampleType::Float { filterable: true },
			view_dimension: dim,
			multisampled:   false,
		},
		count: None,
	}
}

const fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility: wgpu::ShaderStages::FRAGMENT,
		ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
		count: None,
	}
}

fn shader(device: &wgpu::Device, label: &str, src: Cow<'static, str>) -> wgpu::ShaderModule {
	let _span = tracing::debug_span!("shader", label, bytes = src.len()).entered();
	device.create_shader_module(wgpu::ShaderModuleDescriptor {
		label:  Some(label),
		source: wgpu::ShaderSource::Wgsl(src),
	})
}

/// A `common.wgsl`-based module for targets of `samples` samples: its
/// `SAMPLING` interpolation is per sample under MSAA.
fn sampled_shader(
	device: &wgpu::Device,
	label: &str,
	src: &'static str,
	samples: u32,
) -> wgpu::ShaderModule {
	let sampling = if samples > 1 { "sample" } else { "center" };
	shader(device, label, Cow::Owned(src.replace("SAMPLING", sampling)))
}

struct PipelineDesc<'a> {
	label:    &'a str,
	layout:   &'a wgpu::PipelineLayout,
	module:   &'a wgpu::ShaderModule,
	vs:       &'a str,
	fs:       &'a str,
	format:   wgpu::TextureFormat,
	blend:    Option<wgpu::BlendState>,
	topology: wgpu::PrimitiveTopology,
	samples:  u32,
}

fn pipeline(device: &wgpu::Device, d: &PipelineDesc<'_>) -> wgpu::RenderPipeline {
	let _span = tracing::debug_span!("pipeline", label = d.label, samples = d.samples).entered();
	device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
		label:          Some(d.label),
		layout:         Some(d.layout),
		vertex:         wgpu::VertexState {
			module:              d.module,
			entry_point:         Some(d.vs),
			compilation_options: wgpu::PipelineCompilationOptions::default(),
			buffers:             &[],
		},
		primitive:      wgpu::PrimitiveState { topology: d.topology, ..Default::default() },
		depth_stencil:  None,
		multisample:    wgpu::MultisampleState { count: d.samples, ..Default::default() },
		fragment:       Some(wgpu::FragmentState {
			module:              d.module,
			entry_point:         Some(d.fs),
			compilation_options: wgpu::PipelineCompilationOptions::default(),
			targets:             &[Some(wgpu::ColorTargetState {
				format:     d.format,
				blend:      d.blend,
				write_mask: wgpu::ColorWrites::ALL,
			})],
		}),
		multiview_mask: None,
		cache:          None,
	})
}

fn tex_bind(
	device: &wgpu::Device,
	layout: &wgpu::BindGroupLayout,
	view: &wgpu::TextureView,
) -> wgpu::BindGroup {
	device.create_bind_group(&wgpu::BindGroupDescriptor {
		label: Some("texture"),
		layout,
		entries: &[wgpu::BindGroupEntry {
			binding:  0,
			resource: wgpu::BindingResource::TextureView(view),
		}],
	})
}

impl Pipelines {
	fn new(device: &wgpu::Device) -> Self {
		let _span = tracing::debug_span!("pipelines").entered();
		let main_g0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil main g0"),
			entries: &[
				uniform_entry(0, size_of::<Globals>() as u64, wgpu::ShaderStages::VERTEX_FRAGMENT),
				storage_entry(1),
				storage_entry(2),
				storage_entry(3),
				texture_entry(4, wgpu::TextureViewDimension::D2Array),
				texture_entry(5, wgpu::TextureViewDimension::D2Array),
				sampler_entry(6),
			],
		});
		let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil texture"),
			entries: &[texture_entry(0, wgpu::TextureViewDimension::D2)],
		});
		let filter_g0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil filter g0"),
			entries: &[
				uniform_entry(0, SLOT, wgpu::ShaderStages::FRAGMENT),
				sampler_entry(1),
				storage_entry(5),
			],
		});
		let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("stencil main"),
			bind_group_layouts: &[Some(&main_g0), Some(&tex_layout)],
			immediate_size:     0,
		});
		let filter_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("stencil filter"),
			bind_group_layouts: &[Some(&filter_g0), Some(&tex_layout), Some(&tex_layout)],
			immediate_size:     0,
		});
		let filter_module = shader(
			device,
			"stencil filter",
			Cow::Borrowed(concat!(
				include_str!("shaders/shape_math.wgsl"),
				"\n",
				include_str!("shaders/shape_data.wgsl"),
				"\n",
				include_str!("shaders/filter.wgsl")
			)),
		);
		let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
			label: Some("stencil linear"),
			address_mode_u: wgpu::AddressMode::ClampToEdge,
			address_mode_v: wgpu::AddressMode::ClampToEdge,
			mag_filter: wgpu::FilterMode::Linear,
			min_filter: wgpu::FilterMode::Linear,
			..Default::default()
		});
		let base = Raster::new(device, &main_layout, &filter_layout, &filter_module, 1);
		Self {
			main_g0,
			tex_layout,
			filter_g0,
			main_layout,
			filter_layout,
			filter_module,
			base,
			msaa: None,
			blit: FxHashMap::default(),
			sampler,
		}
	}

	/// The pipelines of [`Op::Pass`]es: the multisampled ones while MSAA is
	/// on.
	fn passes(&self) -> &Raster {
		self.msaa.as_ref().unwrap_or(&self.base)
	}

	fn blit(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
		let filter_layout = &self.filter_layout;
		let filter_module = &self.filter_module;
		self.blit.entry(format).or_insert_with(|| {
			pipeline(device, &PipelineDesc {
				label: "stencil blit",
				layout: filter_layout,
				module: filter_module,
				vs: "vs_full",
				fs: "fs_filter",
				format,
				blend: None,
				topology: wgpu::PrimitiveTopology::TriangleList,
				samples: 1,
			})
		})
	}
}

impl Raster {
	/// Builds the pipelines drawing into `samples`-sample targets.
	fn new(
		device: &wgpu::Device,
		main_layout: &wgpu::PipelineLayout,
		filter_layout: &wgpu::PipelineLayout,
		filter_module: &wgpu::ShaderModule,
		samples: u32,
	) -> Self {
		let _span = tracing::debug_span!("raster_pipelines", samples).entered();
		let prim_module = sampled_shader(
			device,
			"stencil prim",
			concat!(
				include_str!("shaders/shape_math.wgsl"),
				"\n",
				include_str!("shaders/shape_data.wgsl"),
				"\n",
				include_str!("shaders/common.wgsl"),
				"\n",
				include_str!("shaders/prim.wgsl")
			),
			samples,
		);
		let comp_module = sampled_shader(
			device,
			"stencil composite",
			concat!(
				include_str!("shaders/shape_math.wgsl"),
				"\n",
				include_str!("shaders/shape_data.wgsl"),
				"\n",
				include_str!("shaders/common.wgsl"),
				"\n",
				include_str!("shaders/composite.wgsl")
			),
			samples,
		);
		let strip = wgpu::PrimitiveTopology::TriangleStrip;
		let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
		let comp = |label: &str, color: wgpu::BlendComponent| {
			pipeline(device, &PipelineDesc {
				label,
				layout: main_layout,
				module: &comp_module,
				vs: "vs_comp",
				fs: "fs_comp",
				format: TARGET_FORMAT,
				blend: Some(wgpu::BlendState { color, alpha: wgpu::BlendComponent::OVER }),
				topology: strip,
				samples,
			})
		};
		let comp_normal = comp("stencil comp normal", over.color);
		// Multiply: Cs*Cd + Cd*(1-as); exact when the destination is opaque.
		let comp_multiply = comp("stencil comp multiply", wgpu::BlendComponent {
			src_factor: wgpu::BlendFactor::Dst,
			dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
			operation:  wgpu::BlendOperation::Add,
		});
		// Screen: Cs + Cd - Cs*Cd, exact on premultiplied values.
		let comp_screen = comp("stencil comp screen", wgpu::BlendComponent {
			src_factor: wgpu::BlendFactor::OneMinusDst,
			dst_factor: wgpu::BlendFactor::One,
			operation:  wgpu::BlendOperation::Add,
		});
		// Destination-out and plus act on alpha like on color.
		let comp_both = |label: &str, both: wgpu::BlendComponent| {
			pipeline(device, &PipelineDesc {
				label,
				layout: main_layout,
				module: &comp_module,
				vs: "vs_comp",
				fs: "fs_comp",
				format: TARGET_FORMAT,
				blend: Some(wgpu::BlendState { color: both, alpha: both }),
				topology: strip,
				samples,
			})
		};
		// Destination-out: Cd*(1-as).
		let comp_knockout = comp_both("stencil comp destination-out", wgpu::BlendComponent {
			src_factor: wgpu::BlendFactor::Zero,
			dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
			operation:  wgpu::BlendOperation::Add,
		});
		// Destination-in: Cd*as, including the alpha channel.
		let comp_mask = comp_both("stencil comp destination-in", wgpu::BlendComponent {
			src_factor: wgpu::BlendFactor::Zero,
			dst_factor: wgpu::BlendFactor::SrcAlpha,
			operation:  wgpu::BlendOperation::Add,
		});
		// Plus: Cs + Cd (the unorm target clamps).
		let comp_plus = comp_both("stencil comp plus", wgpu::BlendComponent {
			src_factor: wgpu::BlendFactor::One,
			dst_factor: wgpu::BlendFactor::One,
			operation:  wgpu::BlendOperation::Add,
		});
		let prim = pipeline(device, &PipelineDesc {
			label: "stencil prim",
			layout: main_layout,
			module: &prim_module,
			vs: "vs_prim",
			fs: "fs_prim",
			format: TARGET_FORMAT,
			blend: Some(over),
			topology: strip,
			samples,
		});
		let filter = pipeline(device, &PipelineDesc {
			label: "stencil filter",
			layout: filter_layout,
			module: filter_module,
			vs: "vs_full",
			fs: "fs_filter",
			format: TARGET_FORMAT,
			blend: None,
			topology: wgpu::PrimitiveTopology::TriangleList,
			samples,
		});
		Self {
			samples,
			prim,
			comp_normal,
			comp_multiply,
			comp_screen,
			comp_knockout,
			comp_mask,
			comp_plus,
			filter,
		}
	}

	const fn pipeline(&self, p: Pipe) -> &wgpu::RenderPipeline {
		match p {
			Pipe::Prim => &self.prim,
			Pipe::Comp(BlendMode::Normal) => &self.comp_normal,
			Pipe::Comp(BlendMode::Multiply) => &self.comp_multiply,
			Pipe::Comp(BlendMode::Screen) => &self.comp_screen,
			Pipe::Comp(BlendMode::DestinationOut) => &self.comp_knockout,
			Pipe::Comp(BlendMode::DestinationIn) => &self.comp_mask,
			Pipe::Comp(BlendMode::Plus) => &self.comp_plus,
		}
	}
}

/// The largest MSAA sample count up to `wanted` that [`TARGET_FORMAT`]
/// targets support on `gpu`, with per-sample shading (1 without it).
fn supported_samples(gpu: &Gpu, wanted: u32) -> u32 {
	let shading = gpu
		.adapter
		.get_downlevel_capabilities()
		.flags
		.contains(wgpu::DownlevelFlags::MULTISAMPLED_SHADING);
	let features = gpu.device.features();
	let flags = if features.contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
		gpu.adapter.get_texture_format_features(TARGET_FORMAT).flags
	} else {
		TARGET_FORMAT.guaranteed_format_features(features).flags
	};
	if !shading || !flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE) {
		return 1;
	}
	[8, 4, 2]
		.into_iter()
		.find(|&n| n <= wanted && flags.sample_count_supported(n))
		.unwrap_or(1)
}

fn create_target(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, w: u32, h: u32) -> Target {
	let texture = device.create_texture(&wgpu::TextureDescriptor {
		label:           Some("stencil target"),
		size:            wgpu::Extent3d {
			width:                 w,
			height:                h,
			depth_or_array_layers: 1,
		},
		mip_level_count: 1,
		sample_count:    1,
		dimension:       wgpu::TextureDimension::D2,
		format:          TARGET_FORMAT,
		usage:           wgpu::TextureUsages::RENDER_ATTACHMENT
			| wgpu::TextureUsages::TEXTURE_BINDING
			| wgpu::TextureUsages::COPY_SRC
			| wgpu::TextureUsages::COPY_DST,
		view_formats:    &[],
	});
	let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
	let bind = tex_bind(device, layout, &view);
	Target { texture, view, bind, w, h, busy: false, last_used: 0 }
}

impl Renderer {
	/// Builds pipelines, atlases and buffers on `gpu`'s device.
	pub fn new(gpu: &Gpu) -> Self {
		Self::with_atlas_geometry(gpu, AtlasGeometry::default())
	}

	/// [`Self::new`] with a custom glyph atlas size (memory budget).
	pub fn with_atlas_geometry(gpu: &Gpu, geometry: AtlasGeometry) -> Self {
		let device = &gpu.device;
		let pipes = Pipelines::new(device);
		let atlas = Atlas::new(device, geometry);
		let dummy = create_target(device, &pipes.tex_layout, 1, 1);
		let split = splits_frame_data(&gpu.adapter.get_info());
		if split {
			tracing::info!("splitting per-frame data into a buffer per binding for this adapter");
		}
		let frame_buf = FrameBuf::new(
			device,
			[
				16 * SLOT,
				32 * SLOT,
				(64 * size_of::<Comp>() as u64).next_power_of_two(),
				4096 * 16,
				(1024 * size_of::<Prim>() as u64).next_power_of_two(),
			],
			split,
		);
		let main_bind = Self::make_main_bind(device, &pipes, &atlas, &frame_buf);
		let filter_bind = Self::make_filter_bind(device, &pipes, &frame_buf);
		Self {
			pipes,
			atlas,
			dummy,
			pool: Vec::new(),
			cache: FxHashMap::default(),
			images: FxHashMap::default(),
			svg_rasters: FxHashMap::default(),
			models: FxHashMap::default(),
			model_pipes: None,
			model_passes: Vec::new(),
			model_targets: Vec::new(),
			free_images: FreeImages::default(),
			retired_images: Arc::new(Mutex::new(Vec::new())),
			image_leases: FxHashMap::default(),
			next_image: 1,
			frame: 0,
			max_dim: device.limits().max_texture_dimension_2d,
			prims: Vec::new(),
			prev_prims: Vec::new(),
			runs: FxHashMap::default(),
			prev_runs: FxHashMap::default(),
			comps: Vec::new(),
			data: Vec::new(),
			path_tiles: crate::path::Tiles::default(),
			globals: Vec::new(),
			fparams: Vec::new(),
			ops: Vec::new(),
			hold: 0,
			chain: Vec::new(),
			belt: StagingBelt::new(device.clone(), BELT_CHUNK),
			frame_buf,
			main_bind,
			filter_bind,
			timings: crate::FrameTimings::default(),
			gpu_timer: None,
			offscreen: None,
			backdrops: FxHashMap::default(),
			backdrop_atlases: FxHashMap::default(),
			next_atlas: 0,
			frame_target: None,
			tiles: Vec::new(),
			full_redraw: true,
			redraw: None,
			root_reads: Vec::new(),
			items: Vec::new(),
			nested: Vec::new(),
			hashes: crate::damage::SceneHashes::default(),
			clear_params: 0,
			read_mid: Vec::new(),
			edge: 1.0,
			pixel_edge: 1.0,
			shadows: Vec::new(),
			msaa_ops: Vec::new(),
			copy_params: 0,
		}
	}

	/// CPU phases of the last [`Self::render`].
	pub const fn frame_timings(&self) -> crate::FrameTimings {
		self.timings
	}

	/// Turns GPU frame timing of [`Self::render`] on or off; returns whether
	/// it is on (the device needs timestamp queries).
	pub fn set_gpu_timing(&mut self, gpu: &Gpu, on: bool) -> bool {
		self.gpu_timer = if on {
			crate::timing::GpuTimer::new(gpu)
		} else {
			None
		};
		self.gpu_timer.is_some()
	}

	/// Applies `options`' rasterization settings: anti-aliased or hard edges
	/// and the MSAA sample count ([`RenderOptions::msaa`], lowered to what
	/// the GPU supports: [`Self::samples`]). A change rebuilds the pipelines
	/// when the sample count changed and redraws everything the next frame
	/// (cached layer rasters hold the old edges); an unchanged call is free,
	/// so drivers call it every frame.
	pub fn set_options(&mut self, gpu: &Gpu, options: &RenderOptions) {
		let samples = supported_samples(gpu, options.msaa);
		let (edge, pixel_edge) = if options.antialias {
			// Per-sample ramps as wide as the sample spacing.
			((samples as f32).sqrt(), 1.0)
		} else {
			(HARD_EDGE, HARD_EDGE)
		};
		if samples == self.samples() && edge == self.edge && pixel_edge == self.pixel_edge {
			return;
		}
		tracing::debug!(
			samples,
			previous_samples = self.samples(),
			antialias = options.antialias,
			"render options changed"
		);
		if samples != self.samples() {
			let p = &self.pipes;
			self.pipes.msaa = (samples > 1).then(|| {
				Raster::new(&gpu.device, &p.main_layout, &p.filter_layout, &p.filter_module, samples)
			});
			self.shadows.clear();
		}
		self.edge = edge;
		self.pixel_edge = pixel_edge;
		self.drop_rasters();
	}

	/// MSAA samples per pixel of drawing passes (1 without MSAA).
	pub fn samples(&self) -> u32 {
		self.pipes.passes().samples
	}

	/// Collects GPU times of frames that finished since the last frame (after
	/// waiting on the GPU, to have the latest frame's).
	pub fn poll_gpu_timing(&mut self, gpu: &Gpu) {
		if let Some(timer) = &mut self.gpu_timer {
			timer.collect(gpu);
		}
	}

	/// GPU times (ms) of presented frames that completed since the last call,
	/// oldest first (they trail the CPU by a frame or two).
	pub fn take_gpu_times(&mut self) -> Vec<f64> {
		self
			.gpu_timer
			.as_mut()
			.map(crate::timing::GpuTimer::take)
			.unwrap_or_default()
	}

	fn make_main_bind(
		device: &wgpu::Device,
		pipes: &Pipelines,
		atlas: &Atlas,
		buf: &FrameBuf,
	) -> wgpu::BindGroup {
		device.create_bind_group(&wgpu::BindGroupDescriptor {
			label:   Some("stencil main"),
			layout:  &pipes.main_g0,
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
					resource: wgpu::BindingResource::TextureView(atlas.mono_view()),
				},
				wgpu::BindGroupEntry {
					binding:  5,
					resource: wgpu::BindingResource::TextureView(atlas.color_view()),
				},
				wgpu::BindGroupEntry {
					binding:  6,
					resource: wgpu::BindingResource::Sampler(&pipes.sampler),
				},
			],
		})
	}

	fn make_filter_bind(
		device: &wgpu::Device,
		pipes: &Pipelines,
		buf: &FrameBuf,
	) -> wgpu::BindGroup {
		device.create_bind_group(&wgpu::BindGroupDescriptor {
			label:   Some("stencil filter"),
			layout:  &pipes.filter_g0,
			entries: &[
				wgpu::BindGroupEntry {
					binding:  0,
					resource: buf.binding(Region::FParams, Some(SLOT)),
				},
				wgpu::BindGroupEntry {
					binding:  1,
					resource: wgpu::BindingResource::Sampler(&pipes.sampler),
				},
				wgpu::BindGroupEntry { binding: 5, resource: buf.binding(Region::Data, None) },
			],
		})
	}

	/// Uploads an image for [`Scene::image`] / [`Scene::mask`] and
	/// [`Filter::Displacement`](crate::Filter::Displacement) maps. An image
	/// freed by [`Self::remove_image`] with the same size and format lends
	/// its texture, so replacing a raster only writes texels.
	pub fn upload_image(&mut self, gpu: &Gpu, image: &ImageData) -> ImageId {
		self.drain_retired_images();
		let _span =
			tracing::trace_span!("upload_image", width = image.width, height = image.height).entered();
		let bpp = image.format.bytes_per_pixel();
		let format = match image.format {
			ImageFormat::Rgba8Premul => wgpu::TextureFormat::Rgba8Unorm,
			ImageFormat::A8 => wgpu::TextureFormat::R8Unorm,
		};
		let w = image.width.clamp(1, self.max_dim);
		let h = image.height.clamp(1, self.max_dim);
		let mut entry = self.free_images.take([w, h], format).unwrap_or_else(|| {
			let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
				label: Some("stencil image"),
				size: wgpu::Extent3d {
					width:                 w,
					height:                h,
					depth_or_array_layers: 1,
				},
				mip_level_count: 1,
				sample_count: 1,
				dimension: wgpu::TextureDimension::D2,
				format,
				usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
				view_formats: &[],
			});
			let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
			let bind = tex_bind(&gpu.device, &self.pipes.tex_layout, &view);
			ImageEntry { texture, view, bind, a8: false, size: [w, h], format, version: 0 }
		});
		entry.a8 = image.format == ImageFormat::A8;
		let row = w as usize * bpp;
		let len = row * h as usize;
		// Texels as given when they fit; else cropped to the size limit and
		// zero-padded where short.
		let bytes = if image.width == w && image.bytes.len() >= len {
			Cow::Borrowed(&image.bytes[..len])
		} else {
			let src_row = image.width as usize * bpp;
			let mut bytes = vec![0u8; len];
			for y in 0..h as usize {
				let from = y * src_row;
				let n = row.min(image.bytes.len().saturating_sub(from));
				if n == 0 {
					break;
				}
				bytes[y * row..y * row + n].copy_from_slice(&image.bytes[from..from + n]);
			}
			Cow::Owned(bytes)
		};
		gpu.queue.write_texture(
			wgpu::TexelCopyTextureInfo {
				texture:   &entry.texture,
				mip_level: 0,
				origin:    wgpu::Origin3d::ZERO,
				aspect:    wgpu::TextureAspect::All,
			},
			&bytes,
			wgpu::TexelCopyBufferLayout {
				offset:         0,
				bytes_per_row:  Some(row as u32),
				rows_per_image: Some(h),
			},
			wgpu::Extent3d {
				width:                 w,
				height:                h,
				depth_or_array_layers: 1,
			},
		);
		let id = self.next_image;
		self.next_image += 1;
		self.images.insert(id, entry);
		ImageId(id)
	}

	/// Rewrites `region` of uploaded image `id` in place from `pixels`: rows
	/// of `region.width` texels in the image's format (4 bytes of
	/// premultiplied RGBA, or 1 of A8 coverage), `stride` bytes apart. A
	/// raster that changes a little at a time (a shared screen) then costs
	/// only its changed texels instead of a new upload. The next frame
	/// redraws wherever the image shows and re-rasters the cached layers
	/// that draw it.
	///
	/// The region is clipped to the image's texture (an upload beyond the
	/// GPU's size limit was cropped) and to the rows `pixels` holds in full
	/// ([`ImageRegion::clip_to`]). Nothing happens when `id` was removed,
	/// nothing of the region is left, or `stride` is shorter than a row.
	pub fn update_image(
		&mut self,
		gpu: &Gpu,
		id: ImageId,
		region: ImageRegion,
		pixels: &[u8],
		stride: usize,
	) {
		let Some(entry) = self.images.get_mut(&id.0) else {
			return;
		};
		let bpp = entry.format.block_copy_size(None).unwrap_or(4) as usize;
		let r = region.clip_to(entry.size, bpp, pixels.len(), stride);
		let Ok(bytes_per_row) = u32::try_from(stride) else {
			return;
		};
		if r.is_empty() {
			return;
		}
		let _span =
			tracing::trace_span!("update_image", width = r.width, height = r.height).entered();
		let len = (r.height as usize - 1) * stride + r.width as usize * bpp;
		gpu.queue.write_texture(
			wgpu::TexelCopyTextureInfo {
				texture:   &entry.texture,
				mip_level: 0,
				origin:    wgpu::Origin3d { x: r.x, y: r.y, z: 0 },
				aspect:    wgpu::TextureAspect::All,
			},
			&pixels[..len],
			wgpu::TexelCopyBufferLayout {
				offset:         0,
				bytes_per_row:  Some(bytes_per_row),
				rows_per_image: Some(r.height),
			},
			wgpu::Extent3d {
				width:                 r.width,
				height:                r.height,
				depth_or_array_layers: 1,
			},
		);
		entry.version += 1;
	}

	/// Makes the persistent frame a `size` target and marks it for a full
	/// redraw when its size, scale or clear color changed.
	pub(crate) fn ensure_frame(
		&mut self,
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
				let t = create_target(device, &self.pipes.tex_layout, w, h);
				self.timings.created += 1;
				self.frame_target = Some((t, key));
				self.full_redraw = true;
			},
		}
	}

	/// Whether the last frame left glyphs out for want of atlas room. The next
	/// frame makes room and draws them: render one even when the scene is
	/// unchanged.
	pub const fn missing_glyphs(&self) -> bool {
		self.atlas.overflowed(self.frame)
	}

	/// Drops every glyph in the atlas and every cached layer raster.
	///
	/// Glyph keys and layer cache keys are only meaningful to the producer
	/// that minted them (a font system, a document's node ids). Call this when
	/// that producer is replaced, e.g. a fresh document with its own
	/// `FontSystem`, so reused keys cannot pick up the old glyphs or rasters.
	pub fn reset_caches(&mut self) {
		tracing::debug!(
			layers = self.cache.len(),
			images = self.images.len(),
			"resetting the caches"
		);
		self.atlas.clear();
		for (_, cache) in self.svg_rasters.drain() {
			for entry in cache.entries {
				self.images.remove(&entry.image.0);
			}
		}
		self.drop_models();
		self.drop_rasters();
	}

	/// Inserts a `size` image that model renders draw into (render target
	/// and sampled like an upload); returns its id.
	pub(crate) fn insert_render_image(&mut self, device: &wgpu::Device, [w, h]: [u32; 2]) -> u64 {
		let texture = device.create_texture(&wgpu::TextureDescriptor {
			label:           Some("stencil model render"),
			size:            wgpu::Extent3d {
				width:                 w,
				height:                h,
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count:    1,
			dimension:       wgpu::TextureDimension::D2,
			format:          TARGET_FORMAT,
			// Copy destination too: like any image, it may be handed to
			// `upload_image` for reuse.
			usage:           wgpu::TextureUsages::RENDER_ATTACHMENT
				| wgpu::TextureUsages::TEXTURE_BINDING
				| wgpu::TextureUsages::COPY_DST,
			view_formats:    &[],
		});
		let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
		let bind = tex_bind(device, &self.pipes.tex_layout, &view);
		let id = self.next_image;
		self.next_image += 1;
		self.images.insert(id, ImageEntry {
			texture,
			view,
			bind,
			a8: false,
			size: [w, h],
			format: TARGET_FORMAT,
			version: 0,
		});
		id
	}

	/// Drops every cached layer raster and backdrop result and redraws the
	/// next frame in full.
	fn drop_rasters(&mut self) {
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

	/// Current content revision, or `None` after the image was removed.
	/// Only successful pixel updates advance this stamp.
	pub fn image_version(&self, image: ImageId) -> Option<u64> {
		self.images.get(&image.0).map(|entry| entry.version)
	}

	/// Arranges retirement when the last lease (including scene references)
	/// drops. Repeated registration of a live image shares the same lifetime.
	pub fn retire_image_on_drop(&mut self, image: ImageId) -> ImageLease {
		if let Some(lease) = self.image_leases.get(&image.0).and_then(Weak::upgrade) {
			return ImageLease(lease);
		}
		let lease = Arc::new(ImageRetirement { image, queue: Arc::downgrade(&self.retired_images) });
		self.image_leases.insert(image.0, Arc::downgrade(&lease));
		ImageLease(lease)
	}

	/// Releases dead sources and superseded scale/viewport variants. The
	/// latest variants stay cached while their retained source remains alive,
	/// even when an enclosing layer reuses its own raster without traversal.
	pub(crate) fn retire_svg_rasters(&mut self) {
		let frame = self.frame;
		let images = &mut self.images;
		self.svg_rasters.retain(|_, cache| {
			let alive = cache.source.strong_count() > 0;
			let refreshed = cache.entries.iter().any(|entry| entry.used == frame);
			cache.entries.retain(|entry| {
				let keep = alive && (!refreshed || entry.used == frame);
				if !keep {
					images.remove(&entry.image.0);
				}
				keep
			});
			alive
		});
	}

	pub(crate) fn drain_retired_images(&mut self) {
		let mut queue = self.retired_images.lock();
		for id in queue.drain(..) {
			if self
				.image_leases
				.get(&id.0)
				.and_then(Weak::upgrade)
				.is_some()
			{
				continue;
			}
			self.image_leases.remove(&id.0);
			if let Some(entry) = self.images.remove(&id.0) {
				self.free_images.put(entry);
			}
		}
	}

	/// Frees an uploaded image; later references to it draw nothing. Its
	/// texture stays for a while for [`Self::upload_image`] to reuse.
	pub fn remove_image(&mut self, id: ImageId) {
		self.image_leases.remove(&id.0);
		if let Some(entry) = self.images.remove(&id.0) {
			self.free_images.put(entry);
		}
	}

	/// Renders `scene` at `scale` device px per logical px and presents it,
	/// unless the surface has nothing to present into ([`Presented`]).
	pub fn render(
		&mut self,
		gpu: &Gpu,
		surface: &mut Surface,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
		scale: f32,
		clear: Rgba,
	) -> Result<Presented, Error> {
		let start = web_time::Instant::now();
		let span = tracing::trace_span!("acquire").entered();
		let acquired = surface.acquire(gpu)?;
		drop(span);
		self.timings.acquire_ms = ms_since(start);
		let frame = match acquired {
			Acquired::Texture(frame) => frame,
			Acquired::Skip(skip) => return Ok(skip),
		};
		let view = frame
			.texture
			.create_view(&wgpu::TextureViewDescriptor::default());
		let (w, h) = (surface.config.width, surface.config.height);
		self.draw_frame(gpu, &view, surface.config.format, [w, h], scene, glyphs, scale, clear);
		let start = web_time::Instant::now();
		let span = tracing::trace_span!("present").entered();
		gpu.queue.present(frame);
		drop(span);
		self.timings.present_ms = ms_since(start);
		self.end_frame();
		Ok(Presented::Shown)
	}

	/// Renders `scene` exactly like [`Self::render`] (same planning, passes
	/// and final blit) into an offscreen `width_px x height_px` target in the
	/// window's swapchain format, without presenting or reading back: a
	/// headless driver's frame, for timing ([`Self::frame_timings`], GPU
	/// timing).
	pub fn render_offscreen(
		&mut self,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
		width_px: u32,
		height_px: u32,
		scale: f32,
		clear: Rgba,
	) {
		let (w, h) = (width_px.clamp(1, self.max_dim), height_px.clamp(1, self.max_dim));
		let _span = tracing::trace_span!("render_offscreen", width = w, height = h).entered();
		let format = wgpu::TextureFormat::Bgra8Unorm;
		let stale = self
			.offscreen
			.as_ref()
			.is_none_or(|t| t.width() != w || t.height() != h);
		if stale {
			self.offscreen = Some(gpu.device.create_texture(&wgpu::TextureDescriptor {
				label: Some("stencil offscreen frame"),
				size: wgpu::Extent3d {
					width:                 w,
					height:                h,
					depth_or_array_layers: 1,
				},
				mip_level_count: 1,
				sample_count: 1,
				dimension: wgpu::TextureDimension::D2,
				format,
				usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
				view_formats: &[],
			}));
		}
		let Some(view) = self
			.offscreen
			.as_ref()
			.map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()))
		else {
			return;
		};
		self.timings.acquire_ms = 0.0;
		self.draw_frame(gpu, &view, format, [w, h], scene, glyphs, scale, clear);
		self.timings.present_ms = 0.0;
		self.end_frame();
	}

	/// Plans, encodes and submits one frame into `view` (a `size` texture in
	/// `format`): every planned pass, then the blit of the root surface.
	#[expect(clippy::too_many_arguments, reason = "one frame's full inputs")]
	fn draw_frame(
		&mut self,
		gpu: &Gpu,
		view: &wgpu::TextureView,
		format: wgpu::TextureFormat,
		[w, h]: [u32; 2],
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
		scale: f32,
		clear: Rgba,
	) {
		let ms = ms_since;
		self.timings.created = 0;
		let start = web_time::Instant::now();
		let span = tracing::trace_span!("plan").entered();
		let root = self.plan_frame(gpu, scene, glyphs, w, h, scale, clear);
		let blit_params = self.push_fparams(FParams::new(fmode::COPY));
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("stencil frame") });
		self.upload(gpu, &mut encoder);
		drop(span);
		self.timings.plan_ms = ms(start);
		let start = web_time::Instant::now();
		let span = tracing::trace_span!("encode").entered();
		if let Some(timer) = &mut self.gpu_timer {
			timer.select();
		}
		let mut stamp = self
			.gpu_timer
			.as_ref()
			.and_then(crate::timing::GpuTimer::first_pass);
		let passes = self.encode(&mut encoder, &mut stamp) + 1;
		let unstamped = stamp.is_some();
		self.pipes.blit(&gpu.device, format);
		{
			let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
				label: Some("stencil present"),
				timestamp_writes: self.gpu_timer.as_ref().and_then(|t| t.last_pass(unstamped)),
				color_attachments: &[Some(wgpu::RenderPassColorAttachment {
					view,
					depth_slice: None,
					resolve_target: None,
					ops: wgpu::Operations {
						load:  wgpu::LoadOp::Clear(wgpu::Color::BLACK),
						store: wgpu::StoreOp::Store,
					},
				})],
				..Default::default()
			});
			pass.set_pipeline(&self.pipes.blit[&format]);
			pass.set_bind_group(0, &self.filter_bind, &[blit_params]);
			pass.set_bind_group(1, self.bind_of(root), &[]);
			pass.set_bind_group(2, &self.dummy.bind, &[]);
			pass.draw(0..3, 0..1);
		}
		if let Some(timer) = &self.gpu_timer {
			timer.resolve(&mut encoder);
		}
		self.belt.finish_and_recall_on_submit(&encoder);
		gpu.queue.submit([encoder.finish()]);
		self.timings.passes = passes;
		if let Some(timer) = &mut self.gpu_timer {
			timer.submitted(gpu);
		}
		drop(span);
		self.timings.encode_ms = ms(start);
	}

	/// Renders `scene` like [`Self::render_to_image`] but keeps the pixels on
	/// the GPU: a new uploaded image (premultiplied, `width_px x height_px`)
	/// for [`Scene::image`], freed with [`Self::remove_image`]. Screen
	/// transitions capture the frame they play over with it.
	#[expect(clippy::too_many_arguments, reason = "one frame's full inputs")]
	pub fn render_to_texture(
		&mut self,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
		width_px: u32,
		height_px: u32,
		scale: f32,
		clear: Rgba,
	) -> ImageId {
		let w = width_px.clamp(1, self.max_dim);
		let h = height_px.clamp(1, self.max_dim);
		let _span = tracing::trace_span!("render_to_texture", width = w, height = h).entered();
		let root = self.plan_frame(gpu, scene, glyphs, w, h, scale, clear);
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor {
				label: Some("stencil capture"),
			});
		self.upload(gpu, &mut encoder);
		self.timings.passes = self.encode(&mut encoder, &mut None);
		let size = wgpu::Extent3d {
			width:                 w,
			height:                h,
			depth_or_array_layers: 1,
		};
		let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
			label: Some("stencil captured frame"),
			size,
			mip_level_count: 1,
			sample_count: 1,
			dimension: wgpu::TextureDimension::D2,
			format: TARGET_FORMAT,
			usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
			view_formats: &[],
		});
		encoder.copy_texture_to_texture(
			wgpu::TexelCopyTextureInfo {
				texture:   &self.target_of(root).texture,
				mip_level: 0,
				origin:    wgpu::Origin3d::ZERO,
				aspect:    wgpu::TextureAspect::All,
			},
			wgpu::TexelCopyTextureInfo {
				texture:   &texture,
				mip_level: 0,
				origin:    wgpu::Origin3d::ZERO,
				aspect:    wgpu::TextureAspect::All,
			},
			size,
		);
		self.belt.finish_and_recall_on_submit(&encoder);
		gpu.queue.submit([encoder.finish()]);
		self.end_frame();
		let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
		let bind = tex_bind(&gpu.device, &self.pipes.tex_layout, &view);
		let id = self.next_image;
		self.next_image += 1;
		self.images.insert(id, ImageEntry {
			texture,
			view,
			bind,
			a8: false,
			size: [w, h],
			format: TARGET_FORMAT,
			version: 0,
		});
		ImageId(id)
	}

	/// Renders `scene` into a `width_px x height_px` offscreen image and reads
	/// it back (straight alpha). Native only: the readback blocks on the GPU,
	/// which the browser cannot do.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn render_to_image(
		&mut self,
		gpu: &Gpu,
		scene: &Scene,
		glyphs: &mut dyn GlyphSource,
		width_px: u32,
		height_px: u32,
		scale: f32,
		clear: Rgba,
	) -> crate::Image {
		let w = width_px.clamp(1, self.max_dim);
		let h = height_px.clamp(1, self.max_dim);
		let _span = tracing::trace_span!("render_to_image", width = w, height = h).entered();
		let root = self.plan_frame(gpu, scene, glyphs, w, h, scale, clear);
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor {
				label: Some("stencil offscreen"),
			});
		self.upload(gpu, &mut encoder);
		self.timings.passes = self.encode(&mut encoder, &mut None);
		let row = (w * 4).div_ceil(256) * 256;
		let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("stencil readback"),
			size:               u64::from(row) * u64::from(h),
			usage:              wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		encoder.copy_texture_to_buffer(
			wgpu::TexelCopyTextureInfo {
				texture:   self.texture_of(root),
				mip_level: 0,
				origin:    wgpu::Origin3d::ZERO,
				aspect:    wgpu::TextureAspect::All,
			},
			wgpu::TexelCopyBufferInfo {
				buffer: &readback,
				layout: wgpu::TexelCopyBufferLayout {
					offset:         0,
					bytes_per_row:  Some(row),
					rows_per_image: Some(h),
				},
			},
			wgpu::Extent3d {
				width:                 w,
				height:                h,
				depth_or_array_layers: 1,
			},
		);
		self.belt.finish_and_recall_on_submit(&encoder);
		gpu.queue.submit([encoder.finish()]);
		self.end_frame();
		let slice = readback.slice(..);
		let (tx, rx) = crossbeam_channel::unbounded();
		slice.map_async(wgpu::MapMode::Read, move |r| {
			let _ = tx.send(r.is_ok());
		});
		let readback_span = tracing::trace_span!("readback").entered();
		if let Err(e) = gpu.device.poll(wgpu::PollType::wait_indefinitely()) {
			tracing::warn!(error = %e, "waiting for the offscreen readback failed");
		}
		drop(readback_span);
		let mut out =
			crate::Image { width: w, height: h, pixels: vec![Rgba8::TRANSPARENT; (w * h) as usize] };
		if rx.recv().unwrap_or(false)
			&& let Ok(mapped) = slice.get_mapped_range()
		{
			let (w, row) = (w as usize, row as usize);
			for (dst, src) in out.pixels.chunks_exact_mut(w).zip(mapped.chunks(row)) {
				let src = bytemuck::cast_slice::<u8, PremulRgba8>(&src[..w * 4]);
				for (d, s) in dst.iter_mut().zip(src) {
					*d = s.unpremultiply();
				}
			}
			drop(mapped);
			readback.unmap();
		} else {
			tracing::warn!(width = w, height = h, "cannot map the offscreen readback buffer");
		}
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

	/// Pooled texture extent for a requested extent (64 px buckets).
	fn bucket(&self, v: u32) -> u32 {
		(v.max(1).div_ceil(64) * 64)
			.min(self.max_dim)
			.max(v.min(self.max_dim))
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
	pub(crate) fn acquire(&mut self, device: &wgpu::Device, w: u32, h: u32) -> usize {
		let (bw, bh) = (self.bucket(w), self.bucket(h));
		let frame = self.frame;
		if let Some(i) = self.best_fit(bw, bh, |_| true)
			&& let Some(t) = &mut self.pool[i]
		{
			t.busy = true;
			t.last_used = frame;
			return i;
		}
		let mut t = create_target(device, &self.pipes.tex_layout, bw, bh);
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
	pub(crate) fn take_target(&mut self, device: &wgpu::Device, w: u32, h: u32) -> Target {
		let (bw, bh) = (self.bucket(w), self.bucket(h));
		let frame = self.frame;
		let free = self
			.best_fit(bw, bh, |t| t.last_used < frame)
			.and_then(|i| self.pool[i].take());
		let mut t = free.unwrap_or_else(|| {
			self.timings.created += 1;
			create_target(device, &self.pipes.tex_layout, bw, bh)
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

	/// Texture dimensions of a planned texture.
	pub(crate) fn dims_of(&self, t: Tex) -> [u32; 2] {
		match t {
			Tex::Pool(i) => self
				.pool
				.get(i)
				.and_then(Option::as_ref)
				.map_or([1, 1], |t| [t.w, t.h]),
			Tex::Image(_) | Tex::Dummy => [1, 1],
			_ => {
				let t = self.target_of(t);
				[t.w, t.h]
			},
		}
	}

	fn target_of(&self, t: Tex) -> &Target {
		match t {
			Tex::Pool(i) => self
				.pool
				.get(i)
				.and_then(Option::as_ref)
				.unwrap_or(&self.dummy),
			Tex::Cache(k) => self.cache.get(&k).map_or(&self.dummy, |e| &e.target),
			Tex::Backdrop(k) => self
				.backdrop_atlases
				.get(&k)
				.map_or(&self.dummy, |a| &a.target),
			Tex::Frame => self.frame_target.as_ref().map_or(&self.dummy, |f| &f.0),
			Tex::Image(_) | Tex::Dummy => &self.dummy,
		}
	}

	/// True when `t` names a live render target (not the dummy fallback).
	fn is_render_target(&self, t: Tex) -> bool {
		match t {
			Tex::Pool(i) => self.pool.get(i).is_some_and(Option::is_some),
			Tex::Cache(k) => self.cache.contains_key(&k),
			Tex::Backdrop(k) => self.backdrop_atlases.contains_key(&k),
			Tex::Frame => self.frame_target.is_some(),
			Tex::Image(_) | Tex::Dummy => false,
		}
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn texture_of(&self, t: Tex) -> &wgpu::Texture {
		&self.target_of(t).texture
	}

	fn bind_of(&self, t: Tex) -> &wgpu::BindGroup {
		match t {
			Tex::Image(k) => self.images.get(&k).map_or(&self.dummy.bind, |e| &e.bind),
			_ => &self.target_of(t).bind,
		}
	}

	fn view_of(&self, t: Tex) -> &wgpu::TextureView {
		match t {
			Tex::Image(k) => self.images.get(&k).map_or(&self.dummy.view, |e| &e.view),
			_ => &self.target_of(t).view,
		}
	}

	/// This frame's damaged rects when `target` is the persistent frame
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
	pub(crate) fn plan_msaa(&mut self, device: &wgpu::Device) {
		self.msaa_ops.clear();
		let samples = self.samples();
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
			let shadow = self.shadow_for(device, target, samples);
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
	fn shadow_for(&mut self, device: &wgpu::Device, target: Tex, samples: u32) -> usize {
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
		self.shadows[i].used = self.frame;
		i
	}

	/// Stages this frame's instances, data and uniforms in the reused
	/// staging belt and records their single copy into the frame buffer at
	/// the start of `encoder`, growing it as needed. (`Queue::write_buffer`
	/// would allocate a fresh staging buffer per call and frame.)
	fn upload(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder) {
		let _span = tracing::trace_span!("upload", prims = self.prims.len()).entered();
		let device = &gpu.device;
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
			self.main_bind = Self::make_main_bind(device, &self.pipes, &self.atlas, buf);
			self.filter_bind = Self::make_filter_bind(device, &self.pipes, buf);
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

	/// Records every planned operation; the first pass it begins takes
	/// `stamp` (the GPU frame timer's start timestamp). Passes into the
	/// persistent frame are limited to this frame's damage (scissored, with a
	/// clear of the damaged rects instead of the whole target). Returns how
	/// many render passes were begun.
	///
	/// Under MSAA ([`Self::plan_msaa`]) a drawing pass draws into its
	/// target's multisampled shadow (first filled from the target when it
	/// loads pixels the shadow lacks) and resolves into the target.
	fn encode<'s>(
		&'s self,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'s>>,
	) -> u32 {
		let mut passes = self.encode_models(encoder, stamp);
		let base = &self.pipes.base;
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
						self.pipes.passes()
					} else {
						base
					};
					let (view, resolve_target) = match msaa {
						Some(m) => {
							let shadow = &self.shadows[m.shadow].view;
							if m.unresolve {
								self.unresolve(encoder, raster, shadow, *target, stamp);
								passes += 1;
							}
							(shadow, Some(self.view_of(*target)))
						},
						None => (self.view_of(*target), None),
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
						pass.set_bind_group(1, &self.dummy.bind, &[]);
						pass.set_bind_group(2, &self.dummy.bind, &[]);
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
						self.draw_list(raster, &mut pass, draws);
					}
				},
				Op::Filter { target, extent, params, src, aux } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned filter renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(encoder, *target, *extent, stamp);
					passes += 1;
					pass.set_pipeline(&base.filter);
					pass.set_bind_group(0, &self.filter_bind, &[*params]);
					pass.set_bind_group(1, self.bind_of(*src), &[]);
					pass.set_bind_group(2, self.bind_of(*aux), &[]);
					pass.draw(0..3, 0..1);
				},
				Op::Compose { target, extent, slots } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned compose renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(encoder, *target, *extent, stamp);
					passes += 1;
					for slot in slots {
						let r = slot.rect;
						pass.set_scissor_rect(r[0], r[1], r[2], r[3]);
						pass.set_bind_group(0, &self.main_bind, &[slot.globals]);
						self.draw_list(base, &mut pass, &slot.draws);
					}
				},
				Op::Extract { target, extent, src, slots } => {
					if !self.is_render_target(*target) {
						debug_assert!(false, "planned extract renders into unresolved target {target:?}");
						continue;
					}
					let mut pass = self.begin_cleared(encoder, *target, *extent, stamp);
					passes += 1;
					pass.set_pipeline(&base.filter);
					pass.set_bind_group(1, self.bind_of(*src), &[]);
					pass.set_bind_group(2, &self.dummy.bind, &[]);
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
					let (s, d) = (self.target_of(*src), self.target_of(*dst));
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
		pass.set_bind_group(1, self.bind_of(target), &[]);
		pass.set_bind_group(2, &self.dummy.bind, &[]);
		pass.draw(0..3, 0..1);
	}

	/// Records instanced draws with `raster`'s pipelines (pass globals
	/// already bound).
	fn draw_list(&self, raster: &Raster, pass: &mut wgpu::RenderPass<'_>, draws: &[Draw]) {
		let mut cur_pipe = None;
		let mut cur_tex = None;
		for d in draws {
			if cur_pipe != Some(d.pipe) {
				pass.set_pipeline(raster.pipeline(d.pipe));
				cur_pipe = Some(d.pipe);
			}
			if cur_tex != Some(d.tex) {
				pass.set_bind_group(1, self.bind_of(d.tex), &[]);
				cur_tex = Some(d.tex);
			}
			pass.draw(0..4, d.range.clone());
		}
	}

	/// Begins a render pass clearing `target` to transparent, with the
	/// viewport over its top-left `extent`; takes the frame timer's `stamp`.
	fn begin_cleared<'p>(
		&self,
		encoder: &'p mut wgpu::CommandEncoder,
		target: Tex,
		extent: [u32; 2],
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> wgpu::RenderPass<'p> {
		let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label: Some("stencil filter"),
			color_attachments: &[Some(wgpu::RenderPassColorAttachment {
				view:           self.view_of(target),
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

	/// Returns targets to the pool, evicts stale cache entries and textures.
	fn end_frame(&mut self) {
		let frame = self.frame;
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
		let stale: Vec<u64> = self
			.backdrops
			.iter()
			.filter(|(_, e)| e.used < frame)
			.map(|(k, _)| *k)
			.collect();
		for k in stale {
			self.backdrops.remove(&k);
		}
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

#[cfg(test)]
mod tests {
	use super::{VMWARE, split_policy};

	#[test]
	fn vmware_splits_frame_data_unless_overridden() {
		const NVIDIA: u32 = 0x10de;
		assert!(split_policy(VMWARE, None));
		assert!(!split_policy(NVIDIA, None));
		assert!(split_policy(NVIDIA, Some("1")));
		assert!(!split_policy(VMWARE, Some("0")));
		assert!(split_policy(VMWARE, Some("bogus")));
	}
}
