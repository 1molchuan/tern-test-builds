//! wgpu renderer and compositor: primitives, glyph atlas, layers, effects,
//! backdrop filters, offscreen targets and readback.
//!
//! A [`Scene`] is a display list in logical (CSS) px. [`Renderer`] replays it
//! at a device scale onto a [`Surface`] or into an [`Image`]. All color math
//! happens on sRGB-encoded, premultiplied values (the way browsers blend), so
//! every target is a non-sRGB 8-bit format and nothing is linearized.
//!
//! [`Path`] fills, strokes and clips retain Bézier outlines and evaluate
//! coverage at the final device scale. [`Svg`] converts parsed documents into
//! these operations, including vector masks and patterns; embedded images
//! and isolated filter/blend effects use deferred pixel surfaces, and the
//! SVG noise idiom renders like Chrome's on the GPU (converting from linear
//! light internally).
//!
//! Apps extend the vocabulary without patching gfx: registered filter passes
//! ([`Filter::Custom`], [`register_filter`], [`Renderer::register_filter`]),
//! spatial ones among them sampling in the layer's plane ([`Spatial`]),
//! registered paint kinds encoding their own records ([`Paint::Custom`],
//! [`register_paint`], [`Renderer::register_paint`], [`PaintRecord`]) and,
//! with the `custom-gpu` feature, external render nodes (`RenderNode`,
//! `Scene::node`) rendered offscreen (3D views: `stencil-model`) and
//! composited like images. `stencil-effects` registers its analytic lens,
//! ripple, variable blur, snapshot warp, dissolve, color field and
//! perimeter paint this way.
//!
//! # Adapter and backend
//!
//! [`Gpu::open_with_options`] draws on a GPU wherever one runs the renderer:
//! a hardware adapter (discrete or integrated) beats a software one
//! (llvmpipe, lavapipe, WARP, any adapter of wgpu's CPU type), whatever its
//! backend. Linux and Android ask Vulkan and GL together; Windows asks
//! Direct3D 12, then (on an interactive desktop) Vulkan, then OpenGL, each
//! only while the backends before it offer no hardware adapter. A software
//! adapter draws only when no backend offers hardware. When the chosen
//! adapter refuses a device, the next one in line opens instead.
//!
//! On Linux an Intel integrated GPU (vendor `0x8086`) draws with GL rather
//! than Vulkan by default: Mesa's Vulkan driver took 100–250 ms of GPU time
//! per frame on a Gen9 Iris Plus 655 where GL took 3 ms. Vulkan draws where
//! the GPU has no GL adapter or its GL device fails. NVK on a Kepler GPU gives
//! way to GL the same way, since it draws text wrong.
//!
//! `WGPU_BACKEND` (`dx12`, `vulkan`, `gl`, or a comma list) names the
//! backends outright: no fallback backends and none of these driver
//! defaults, though hardware still beats software among them. [`GpuChoice`]
//! picks the GPU, not its backend. The log names the
//! adapter, its backend and why it was chosen, at info level.
// Proving `Gpu::open`'s future `Send` walks wgpu-core's whole type graph.
#![recursion_limit = "256"]

mod atlas;
mod belt;
mod bins;
mod canvas;
mod custom;
mod damage;
mod gpu_types;
mod image;
mod limits;
mod memory;
#[cfg(feature = "custom-gpu")]
mod node;
mod options;
mod path;
mod plan;
mod raster;
mod renderer;
mod scene;
mod scope;
mod shader_patch;
mod slots;
mod surface;
mod svg;
pub mod svg_path;
mod timing;
mod turbulence_render;

pub use atlas::AtlasGeometry;
pub use bins::BinDisc;
pub use custom::{
	FilterDesc, FilterKind, MAX_FILTER_PARAMS, MAX_SPATIAL_PARAMS, PaintDesc, PaintEncode,
	PaintFill, PaintKind, PaintRecord, Spatial, register_filter, register_paint,
};
/// Public dependency: [`Layer::transform`] and the path, mesh and paint
/// transforms are `glam` types; callers name them through this re-export.
pub use glam;
pub use image::{Image, ImageData, ImageFormat, ImageRegion};
pub use memory::{CanvasMemory, FragmentMemory, Memory};
#[cfg(feature = "custom-gpu")]
pub use node::{NodeEncode, NodeState, NodeUpload, RenderNode};
pub use options::RenderOptions;
pub use path::{FillRule, LineCap, LineJoin, Path, PathBuilder, StrokeStyle};
pub use plan::filter_margin;
pub use raster::{axis_aligned, raster_scale, transform_scale};
pub use renderer::Renderer;
pub use scene::{
	BlendMode, ConicGradient, Dash, Filter, Fragment, FragmentId, GlyphEffect, GlyphImage,
	GlyphInstance, GlyphKey, GlyphSource, ImageId, ImageLease, Layer, LineStyle, LinearGradient,
	Mask, Mesh, MeshVertex, Paint, RadialGradient, Radii, Sampling, Scene, Shadow, Shape, ShapeSet,
	Stop, Tile,
};
pub use scope::ErrorScope;
pub use shader_patch::patch_wgsl;
#[cfg(feature = "shader-patch")]
pub use shader_patch::{ShaderPatch, set_shader_patch};
pub use slots::{SlotId, SlotValue};
pub use stencil_geom::{Point, Rect, Size};
pub use surface::{Presented, Surface};
pub use svg::{Svg, SvgGradient, SvgReveal};
pub use timing::FrameTimings;
/// Public dependency: [`Svg::new`] converts a parsed `usvg` tree, which
/// callers build themselves (custom font resolvers, image hrefs) and share
/// with CPU rasterizers.
pub use usvg;
/// Public dependency: [`Gpu`], [`Surface`] and custom render nodes expose
/// wgpu's instance, device, queue and texture types.
pub use wgpu;

/// The only wgpu backend compiled for the target.
#[cfg(any(target_os = "macos", target_os = "ios"))]
const BACKENDS: wgpu::Backends = wgpu::Backends::METAL;
/// Direct3D 12, then [`fallbacks`].
#[cfg(windows)]
const BACKENDS: wgpu::Backends = wgpu::Backends::DX12;
/// The only wgpu backend compiled for the target.
#[cfg(target_arch = "wasm32")]
const BACKENDS: wgpu::Backends = wgpu::Backends::BROWSER_WEBGPU;
/// Vulkan and GL (EGL), ranked by [`rank`]: GL draws on Intel integrated
/// GPUs, on NVK's Kepler GPUs, and where no Vulkan driver is installed.
#[cfg(target_os = "linux")]
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::GL);
/// Vulkan, with GL (EGL) where the device has no Vulkan driver.
#[cfg(target_os = "android")]
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::GL);

/// Backends [`Gpu::open`] tries in turn, each on an instance of its own,
/// while [`BACKENDS`] has no hardware adapter the renderer runs on.
///
/// Windows: Vulkan, then OpenGL (WGL), where Direct3D 12 has only WARP (its
/// CPU rasterizer) or nothing: VMs whose display driver lacks Direct3D 12
/// (the `VMware SVGA 3D` adapter offers Direct3D 11 and OpenGL 4.3), GPUs
/// whose driver predates it. wgpu has no Direct3D 11 backend. Their
/// instances open only then, so other machines never load a Vulkan or OpenGL
/// driver. Off an interactive desktop (a service, an SSH session) none:
/// there is no window to draw, and display drivers' OpenGL can crash the
/// process there (Parallels' does), so WARP renders offscreen.
#[cfg(windows)]
fn fallbacks() -> &'static [wgpu::Backends] {
	if interactive() {
		&[wgpu::Backends::VULKAN, wgpu::Backends::GL]
	} else {
		&[]
	}
}

/// Backends [`Gpu::open`] tries after [`BACKENDS`]: none.
#[cfg(not(any(windows, target_os = "macos", target_arch = "wasm32")))]
const fn fallbacks() -> &'static [wgpu::Backends] {
	&[]
}

/// Whether the process's window station is the interactive one (visible),
/// which services and SSH sessions do not get.
#[cfg(windows)]
fn interactive() -> bool {
	use windows_sys::Win32::{
		System::StationsAndDesktops::{
			GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
		},
		UI::WindowsAndMessaging::WSF_VISIBLE,
	};
	// SAFETY: no arguments; the handle is the process's own (never closed).
	let station = unsafe { GetProcessWindowStation() };
	if station.is_null() {
		return false;
	}
	let mut flags = USEROBJECTFLAGS { fInherit: 0, fReserved: 0, dwFlags: 0 };
	// SAFETY: `flags` is writable for the size passed; the needed length is
	// not asked for.
	let read = unsafe {
		GetUserObjectInformationW(
			station,
			UOI_FLAGS,
			(&raw mut flags).cast(),
			size_of::<USEROBJECTFLAGS>() as u32,
			std::ptr::null_mut(),
		)
	};
	read != 0 && flags.dwFlags & WSF_VISIBLE as u32 != 0
}

/// Keeps the shaders Direct3D 12 compiles in `dir` between launches. They
/// compile with FXC on the CPU as the renderer's pipelines are created,
/// seconds each for its large shaders, and a window's first frame waited
/// for them on every launch. Call before the device opens; only the first
/// call counts.
#[cfg(windows)]
pub fn set_shader_cache(dir: std::path::PathBuf) {
	wgpu::hal::dx12::set_fxc_cache_dir(dir);
}

/// Errors from device, surface and frame setup.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// No GPU adapter (Metal on macOS, DX12, Vulkan or GL on Windows, Vulkan
	/// or GL on Linux, WebGPU in the browser) was found.
	#[error("no GPU adapter: {0}")]
	Adapter(#[from] wgpu::RequestAdapterError),
	/// The adapter refused the device request.
	#[error("device request failed: {0}")]
	Device(#[from] wgpu::RequestDeviceError),
	/// The `CAMetalLayer`, window or canvas could not back a surface.
	#[error("surface creation failed: {0}")]
	CreateSurface(#[from] wgpu::CreateSurfaceError),
	/// The surface offers neither `Bgra8Unorm` nor `Rgba8Unorm`.
	#[error("surface supports no 8-bit non-sRGB format")]
	NoSurfaceFormat,
	/// Acquiring the next surface texture failed validation.
	#[error("surface texture unavailable: {0}")]
	SurfaceTexture(&'static str),
	/// The GPU ran out of memory for work an [`ErrorScope`] covered (where
	/// it struck).
	#[error("out of GPU memory: {0}")]
	OutOfMemory(String),
	/// Work an [`ErrorScope`] covered failed the GPU's validation or hit an
	/// internal error (wgpu's description).
	#[error("GPU error: {0}")]
	Gpu(String),
}

/// Which device draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuChoice {
	/// The system's pick (the discrete GPU; the Intel one on Intel Macs that
	/// pair it with an AMD GPU), skipping adapters whose [`GpuInfo::name`] is in
	/// `avoid` (ones that hung before): an integrated GPU (headless allowed)
	/// when one is left, else the CPU renderer where there is one (not on
	/// macOS, which keeps the GPU that hung).
	Auto {
		/// Names of adapters not to draw on.
		avoid: Vec<String>,
	},
	/// The high-performance GPU, never substituted.
	Discrete,
	/// The low-power GPU, headless or not (falls back to `Auto` when there is
	/// none).
	Integrated,
	/// The CPU renderer: wgpu's fallback adapter (lavapipe, llvmpipe, WARP).
	/// Falls back to `Auto`, with a warning and [`GpuInfo::cpu_missing`],
	/// when there is none, as on macOS. On Linux, GL comes up on llvmpipe only
	/// when Mesa is told to rasterize in software before the process loads
	/// EGL (`stencil_platform::software_gl`).
	Cpu,
}

impl Default for GpuChoice {
	/// `Auto`, avoiding nothing.
	fn default() -> Self {
		Self::Auto { avoid: Vec::new() }
	}
}

/// How a [`Gpu`] opens ([`Gpu::open_with_options`]).
///
/// The device and the driver workarounds its renderers apply. Runtimes fill it
/// from their own configuration (`stencil-window` from its environment
/// variables); the default is the automatic behaviour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuOptions {
	/// Which device draws.
	pub choice:            GpuChoice,
	/// Per-frame arrays in a buffer per binding (`Some(true)`) or packed in
	/// one shared buffer (`Some(false)`); `None` splits them on `VMware`'s
	/// SVGA 3D adapter only, whose driver misreads bindings at nonzero
	/// offsets.
	pub split_frame_data:  Option<bool>,
	/// Per-frame arrays written straight into the buffers passes read
	/// (`Some(true)`, wherever the device maps storage buffers) or copied in
	/// (`Some(false)`); `None` writes them directly on unified memory only.
	pub direct_frame_data: Option<bool>,
}

/// The wgpu instance, adapter, device and queue shared by every renderer.
#[derive(Debug)]
pub struct Gpu {
	/// wgpu instance (Metal on macOS, Vulkan for its CPU renderer, DX12,
	/// Vulkan or GL on Windows, Vulkan or GL on Linux, the browser's WebGPU on
	/// wasm32).
	pub instance: wgpu::Instance,
	/// The GPU adapter.
	pub adapter: wgpu::Adapter,
	/// Logical device, created with the adapter's full limits.
	pub device: wgpu::Device,
	/// Submission queue.
	pub queue: wgpu::Queue,
	/// What the adapter is, for diagnostics and settings pages.
	pub info: GpuInfo,
	/// Set when the device is lost ([`Self::lost`]), from wgpu's callback.
	lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
	/// The errors no [`ErrorScope`] caught, which wgpu's handler logs.
	uncaptured: std::sync::Arc<scope::Uncaptured>,
	/// [`GpuOptions::split_frame_data`], for its renderers.
	pub(crate) split_frame_data: Option<bool>,
	/// The pipelines every renderer on the device starts from, the registered
	/// filters and paints included ([`Self::warm`], [`Self::pipelines`]).
	pipelines: parking_lot::Mutex<Option<renderer::Pipelines>>,
}

/// The adapter a [`Gpu`] renders on, as diagnostics and settings pages
/// report it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuInfo {
	/// The adapter's name ("Apple M3 Max", "llvmpipe (LLVM 17.0.6, 256
	/// bits)").
	pub name:        String,
	/// The graphics API it is driven through ("Metal", "Vulkan", "OpenGL",
	/// "OpenGL ES", "Direct3D 12", "WebGPU").
	pub backend:     &'static str,
	/// The driver's name and version, empty when the backend does not say.
	pub driver:      String,
	/// The adapter rasterizes on the CPU ([`is_software`]): every frame
	/// costs CPU time and effects such as backdrop blurs are slow.
	pub software:    bool,
	/// The adapter is the CPU renderer by choice ([`GpuChoice::Cpu`], or
	/// `Auto` avoiding every GPU), not for want of a GPU driver; `software`
	/// too.
	pub cpu:         bool,
	/// The CPU renderer was asked for ([`GpuChoice::Cpu`]) but the system
	/// has none (on Linux, neither Mesa's lavapipe nor its llvmpipe), so this
	/// adapter, the system's pick, draws instead.
	pub cpu_missing: bool,
}

impl GpuInfo {
	/// Describes `info`.
	#[must_use]
	pub fn of(info: &wgpu::AdapterInfo) -> Self {
		let backend = match info.backend {
			wgpu::Backend::Noop => "none",
			wgpu::Backend::Vulkan => "Vulkan",
			wgpu::Backend::Metal => "Metal",
			wgpu::Backend::Dx12 => "Direct3D 12",
			// WGL contexts are desktop OpenGL; EGL's are OpenGL ES.
			wgpu::Backend::Gl if cfg!(windows) => "OpenGL",
			wgpu::Backend::Gl => "OpenGL ES",
			wgpu::Backend::BrowserWebGpu => "WebGPU",
		};
		let driver = [info.driver.trim(), info.driver_info.trim()]
			.into_iter()
			.filter(|part| !part.is_empty())
			.collect::<Vec<_>>()
			.join(" ");
		Self {
			name: info.name.clone(),
			backend,
			driver,
			software: is_software(info.device_type, &info.name),
			cpu: false,
			cpu_missing: false,
		}
	}
}

impl std::fmt::Display for GpuInfo {
	/// `name (backend, driver)`.
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{} ({}", self.name, self.backend)?;
		if !self.driver.is_empty() {
			write!(f, ", {}", self.driver)?;
		}
		f.write_str(")")
	}
}

/// The adapters [`pick`] settled on, in the order their devices open.
struct Picked {
	/// The adapter to draw on.
	first:       Candidate,
	/// The ones to try in turn when an earlier one refuses a device.
	rest:        Vec<Candidate>,
	/// The CPU renderer, deliberately ([`GpuInfo::cpu`]).
	cpu:         bool,
	/// The CPU renderer was asked for, but none exists
	/// ([`GpuInfo::cpu_missing`]).
	cpu_missing: bool,
}

/// An adapter [`pick`] may draw on, with the instance it came from.
struct Candidate {
	instance: wgpu::Instance,
	adapter:  wgpu::Adapter,
	/// Why it draws, for the log.
	reason:   Reason,
}

/// Why [`pick`] draws on an adapter, as the log says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
	any(target_os = "macos", target_arch = "wasm32"),
	allow(dead_code, reason = "only `rank` makes most of them, and not on Metal or WebGPU")
)]
enum Reason {
	/// The best adapter among the backends `WGPU_BACKEND` names.
	Forced,
	/// The best hardware adapter the renderer runs on.
	Hardware,
	/// GL rather than Vulkan on an Intel integrated GPU (Linux).
	IntelGl,
	/// Vulkan on an Intel integrated GPU that has no hardware GL adapter.
	IntelNoGl,
	/// GL rather than Mesa's NVK on a Kepler GPU (Linux).
	NvkKepler,
	/// NVK on a Kepler GPU that has no hardware GL adapter.
	NvkNoGl,
	/// The next in line after an adapter that refused a device.
	Fallback,
	/// No backend offers a hardware adapter the renderer runs on.
	Software,
	/// The CPU renderer, as asked ([`GpuChoice::Cpu`]).
	Cpu,
	/// In place of a GPU that hung before ([`GpuChoice::Auto`]'s `avoid`).
	AvoidHung,
	/// The system's pick: Metal's, the browser's, or wgpu's where no adapter
	/// runs the renderer.
	System,
}

impl std::fmt::Display for Reason {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Forced => "WGPU_BACKEND names its backend",
			Self::Hardware => "the preferred hardware adapter",
			Self::IntelGl => "Intel integrated GPUs draw with OpenGL on Linux",
			Self::IntelNoGl => "Intel integrated GPU without an OpenGL adapter",
			Self::NvkKepler => "NVK draws text wrong on Kepler GPUs; OpenGL instead",
			Self::NvkNoGl => "NVK on a Kepler GPU without an OpenGL adapter",
			Self::Fallback => "the adapter before it refused a device",
			Self::Software => "no hardware adapter runs the renderer",
			Self::Cpu => "the cpu renderer, as asked",
			Self::AvoidHung => "avoiding a gpu that hung before",
			Self::System => "the system's pick",
		})
	}
}

/// The adapter for `choice`, on an instance made from `descriptor` with
/// `flags`.
///
/// # Errors
/// [`Error`] when no adapter is left.
#[cfg_attr(
	target_arch = "wasm32",
	expect(clippy::future_not_send, reason = "WebGPU handles are JS objects of the page's thread")
)]
async fn pick(
	descriptor: wgpu::InstanceDescriptor,
	flags: wgpu::InstanceFlags,
	choice: GpuChoice,
) -> Result<Picked, Error> {
	let power_preference = if choice == GpuChoice::Integrated {
		wgpu::PowerPreference::LowPower
	} else {
		wgpu::PowerPreference::HighPerformance
	};
	// The CPU renderer is wgpu's fallback adapter on the usual backends
	// (Metal has none).
	let fallback_cpu = choice == GpuChoice::Cpu;
	let options = wgpu::RequestAdapterOptions {
		power_preference,
		force_fallback_adapter: fallback_cpu,
		..Default::default()
	};
	// `WGPU_BACKEND=dx12|vulkan|gl` (a comma list) picks the backends
	// outright, with no fallbacks and no driver defaults ([`rank`]): an
	// escape hatch for drivers that open but draw wrong or slowly.
	let forced = wgpu::Backends::from_env();
	let backends = forced.unwrap_or(BACKENDS);
	let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, flags, ..descriptor });
	if fallback_cpu {
		let found = instance.request_adapter(&options).await;
		#[cfg(target_os = "linux")]
		let found = match found {
			Err(err) => named_software(&instance).await.ok_or(err),
			found => found,
		};
		match found {
			Ok(adapter) => {
				return Ok(Picked {
					first:       Candidate { instance, adapter, reason: Reason::Cpu },
					rest:        Vec::new(),
					cpu:         true,
					cpu_missing: false,
				});
			},
			Err(err) => {
				#[cfg(target_os = "linux")]
				tracing::warn!(
					%err,
					"the cpu renderer is unavailable: no software rasterizer (Mesa's lavapipe or \
					 llvmpipe) answered; install Mesa's Vulkan drivers (mesa-vulkan-drivers on \
					 Debian, Ubuntu and Fedora, vulkan-swrast on Arch); drawing on the system's \
					 pick"
				);
				#[cfg(not(target_os = "linux"))]
				tracing::warn!(
					%err,
					"the cpu renderer is unavailable; drawing on the system's pick"
				);
			},
		}
	}
	let cpu_missing = fallback_cpu;
	let options = wgpu::RequestAdapterOptions { force_fallback_adapter: false, ..options };
	#[cfg(any(target_os = "macos", target_arch = "wasm32"))]
	let (first, rest, cpu) = {
		let adapter = instance.request_adapter(&options).await?;
		#[cfg(target_os = "macos")]
		let adapter = choose_metal(&instance, &adapter, &choice)
			.await
			.unwrap_or(adapter);
		(Candidate { instance, adapter, reason: Reason::System }, Vec::new(), false)
	};
	#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
	let (first, rest, cpu) = {
		let policy = Policy {
			forced,
			low_power: choice == GpuChoice::Integrated,
			linux: cfg!(target_os = "linux"),
		};
		let mut order = ranked(&instance, flags, policy).await.into_iter();
		let mut first = if let Some(first) = order.next() {
			first
		} else {
			// Nothing runs the renderer: wgpu's pick tries anyway.
			let adapter = instance.request_adapter(&options).await?;
			Candidate { instance, adapter, reason: Reason::System }
		};
		let mut rest: Vec<Candidate> = order.collect();
		if first.reason == Reason::NvkNoGl {
			tracing::warn!(
				nvk = %first.adapter.get_info().name,
				"NVK on a Kepler GPU draws text wrong, but no OpenGL adapter can take over"
			);
		}
		let mut cpu = false;
		if let GpuChoice::Auto { avoid } = &choice {
			let avoided = first.adapter.get_info().name;
			cpu = avoid_hung(avoid, &first.instance, &mut first.adapter).await;
			if first.adapter.get_info().name != avoided {
				first.reason = Reason::AvoidHung;
				rest.clear();
			}
		}
		(first, rest, cpu)
	};
	Ok(Picked { first, rest, cpu, cpu_missing })
}

/// [`rank`]'s order over the adapters of `instance` (made for [`BACKENDS`],
/// or `WGPU_BACKEND`'s backends) and, while none of them is hardware, of each
/// of [`fallbacks`]' backends in turn on an instance of its own, made with
/// `flags`. Adapters the renderer cannot run on ([`renderer::runs_on`]) are
/// left out.
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
async fn ranked(
	instance: &wgpu::Instance,
	flags: wgpu::InstanceFlags,
	policy: Policy,
) -> Vec<Candidate> {
	let mut found = runnable(instance).await;
	let fallbacks = if policy.forced.is_some() {
		&[][..]
	} else {
		fallbacks()
	};
	for &backends in fallbacks {
		if found.iter().any(|(_, adapter)| !software(adapter)) {
			break;
		}
		let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
			backends,
			flags,
			..wgpu::InstanceDescriptor::new_without_display_handle()
		});
		let more = runnable(&instance).await;
		if more.is_empty() {
			tracing::debug!(?backends, "no fallback adapter");
		}
		found.extend(more);
	}
	let infos: Vec<wgpu::AdapterInfo> = found
		.iter()
		.map(|(_, adapter)| adapter.get_info())
		.collect();
	let mut found: Vec<Option<(wgpu::Instance, wgpu::Adapter)>> =
		found.into_iter().map(Some).collect();
	rank(&infos, policy)
		.into_iter()
		.filter_map(|(at, reason)| {
			let (instance, adapter) = found.get_mut(at)?.take()?;
			Some(Candidate { instance, adapter, reason })
		})
		.collect()
}

/// `instance`'s adapters the renderer runs on, each with the instance.
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
async fn runnable(instance: &wgpu::Instance) -> Vec<(wgpu::Instance, wgpu::Adapter)> {
	let adapters = instance.enumerate_adapters(wgpu::Backends::all()).await;
	adapters
		.into_iter()
		.filter(|adapter| {
			let runs = renderer::runs_on(adapter);
			if !runs {
				tracing::debug!(
					adapter = %adapter.get_info().name,
					backend = ?adapter.get_info().backend,
					"adapter lacks vertex storage buffers"
				);
			}
			runs
		})
		.map(|adapter| (instance.clone(), adapter))
		.collect()
}

/// PCI vendor id of Intel's GPUs, as Vulkan and GL (from the vendor
/// string) report it.
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
const INTEL: u32 = 0x8086;

/// How [`rank`] orders adapters.
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
#[derive(Clone, Copy, Debug, Default)]
struct Policy {
	/// `WGPU_BACKEND`'s backends: only theirs count, without driver
	/// defaults.
	forced:    Option<wgpu::Backends>,
	/// Integrated GPUs before discrete ones ([`GpuChoice::Integrated`]).
	low_power: bool,
	/// Linux's driver defaults: GL for Intel integrated GPUs and for NVK on
	/// Kepler.
	linux:     bool,
}

/// The order to open devices on `adapters` in, as indices into it, each
/// with why it would draw.
///
/// Hardware comes before software ([`is_software`]). Among hardware,
/// discrete GPUs come first (integrated ones with `low_power`), then other
/// and virtual ones; ties go to Direct3D 12 or Metal, then Vulkan, then GL,
/// then the order given. With `policy.forced` (`WGPU_BACKEND`) only adapters
/// of its backends count, in that order. Otherwise, with `policy.linux`, a
/// first Vulkan adapter on an Intel integrated GPU gives way to the first
/// hardware GL adapter of an Intel GPU, and NVK on a Kepler GPU to the first
/// hardware GL adapter; Vulkan stays next in line, for when GL's device
/// fails.
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
fn rank(adapters: &[wgpu::AdapterInfo], policy: Policy) -> Vec<(usize, Reason)> {
	let hardware = |info: &wgpu::AdapterInfo| !is_software(info.device_type, &info.name);
	let mut order: Vec<usize> = (0..adapters.len())
		.filter(|&at| {
			policy
				.forced
				.is_none_or(|forced| forced.contains(adapters[at].backend.into()))
		})
		.collect();
	order.sort_by_key(|&at| {
		let info = &adapters[at];
		(
			!hardware(info),
			device_order(info.device_type, policy.low_power),
			backend_order(info.backend),
		)
	});
	let Some(&top) = order.first() else {
		return Vec::new();
	};
	let top = &adapters[top];
	let vulkan = policy.forced.is_none()
		&& policy.linux
		&& top.backend == wgpu::Backend::Vulkan
		&& hardware(top);
	let gl = |intel: bool| {
		order.iter().position(|&at| {
			let info = &adapters[at];
			info.backend == wgpu::Backend::Gl && hardware(info) && (!intel || info.vendor == INTEL)
		})
	};
	let (swap, reason) =
		if vulkan && top.vendor == INTEL && top.device_type == wgpu::DeviceType::IntegratedGpu {
			gl(true).map_or((None, Reason::IntelNoGl), |at| (Some(at), Reason::IntelGl))
		} else if vulkan && is_nvk_kepler(top.backend, &top.name) {
			gl(false).map_or((None, Reason::NvkNoGl), |at| (Some(at), Reason::NvkKepler))
		} else if policy.forced.is_some() {
			(None, Reason::Forced)
		} else if hardware(top) {
			(None, Reason::Hardware)
		} else {
			(None, Reason::Software)
		};
	if let Some(at) = swap {
		let gl = order.remove(at);
		order.insert(0, gl);
	}
	order
		.into_iter()
		.enumerate()
		.map(|(n, at)| {
			let reason = if n == 0 {
				reason
			} else if hardware(&adapters[at]) {
				Reason::Fallback
			} else {
				Reason::Software
			};
			(at, reason)
		})
		.collect()
}

/// [`rank`]'s order of device types: discrete GPUs first, or integrated
/// ones when `low_power`, then other, virtual and CPU ones (as wgpu's
/// adapter request ranks them).
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
const fn device_order(device_type: wgpu::DeviceType, low_power: bool) -> u8 {
	match device_type {
		wgpu::DeviceType::IntegratedGpu if low_power => 0,
		wgpu::DeviceType::DiscreteGpu if low_power => 1,
		wgpu::DeviceType::DiscreteGpu => 0,
		wgpu::DeviceType::IntegratedGpu => 1,
		wgpu::DeviceType::Other => 2,
		wgpu::DeviceType::VirtualGpu => 3,
		wgpu::DeviceType::Cpu => 4,
	}
}

/// [`rank`]'s order of backends for one GPU: the platform's native API,
/// then Vulkan, then GL.
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
const fn backend_order(backend: wgpu::Backend) -> u8 {
	match backend {
		wgpu::Backend::Dx12 | wgpu::Backend::Metal | wgpu::Backend::BrowserWebGpu => 0,
		wgpu::Backend::Vulkan => 1,
		wgpu::Backend::Gl => 2,
		wgpu::Backend::Noop => 3,
	}
}

/// A software adapter of `instance`'s the renderer runs on whose type wgpu
/// does not report as the CPU's, which its fallback request skips: Mesa's
/// softpipe over GL, where Mesa was built without llvmpipe.
#[cfg(target_os = "linux")]
async fn named_software(instance: &wgpu::Instance) -> Option<wgpu::Adapter> {
	let adapter = instance
		.enumerate_adapters(wgpu::Backends::all())
		.await
		.into_iter()
		.find(|adapter| software(adapter) && renderer::runs_on(adapter))?;
	tracing::info!(
		adapter = %adapter.get_info().name,
		"drawing on a software rasterizer of no cpu type"
	);
	Some(adapter)
}

/// Whether a Metal adapter's device is low-power (an Intel Mac's integrated
/// GPU) and headless (drives no display); both false off Metal.
#[cfg(target_os = "macos")]
fn metal_kind(adapter: &wgpu::Adapter) -> (bool, bool) {
	use objc2_metal::MTLDevice as _;
	// SAFETY: the Metal device is only read, and the guard drops before
	// returning.
	unsafe { adapter.as_hal::<wgpu::hal::api::Metal>() }.map_or_default(|hal| {
		let device = hal.raw_device();
		(device.isLowPower(), device.isHeadless())
	})
}

/// The Metal device `choice` draws on instead of `system`, the system's pick
/// (the high-performance device), among `instance`'s; `None` keeps `system`.
///
/// `Discrete` (and `Cpu`, which Metal has no adapter for) keeps `system`.
/// `Integrated` takes the first low-power device, headless or not (iMacs and
/// Mac Pros expose their Intel GPU headless, and macOS copies its frames to
/// the display's GPU), and keeps `system` where there is none (Apple
/// silicon). `Auto` takes `integrated_over_amd`'s pick, else `system`,
/// unless it is in `avoid`; then a low-power device not in `avoid`, headless
/// allowed, and with none left the avoided one after all.
#[cfg(target_os = "macos")]
async fn choose_metal(
	instance: &wgpu::Instance,
	system: &wgpu::Adapter,
	choice: &GpuChoice,
) -> Option<wgpu::Adapter> {
	let avoid = match choice {
		GpuChoice::Discrete | GpuChoice::Cpu => return None,
		GpuChoice::Integrated => &[][..],
		GpuChoice::Auto { avoid } => avoid.as_slice(),
	};
	let system_name = system.get_info().name;
	let adapters = instance.enumerate_adapters(wgpu::Backends::METAL).await;
	let avoided = |name: &str| avoid.iter().any(|avoided| avoided == name);
	let low_power = adapters
		.iter()
		.find(|adapter| metal_kind(adapter).0 && !avoided(&adapter.get_info().name));
	if *choice == GpuChoice::Integrated {
		if let Some(integrated) = low_power {
			tracing::info!(adapter = %integrated.get_info().name, "drawing on the low-power gpu, as asked");
		} else {
			tracing::info!(adapter = %system_name, "no low-power gpu; drawing on the system's pick");
		}
		return low_power.cloned();
	}
	let preferred = integrated_over_amd(&system_name, &adapters);
	let preferred_name = preferred.map_or(system_name, |adapter| adapter.get_info().name);
	if !avoided(&preferred_name) {
		return preferred.cloned();
	}
	if let Some(integrated) = low_power {
		tracing::info!(
			avoided = %preferred_name,
			adapter = %integrated.get_info().name,
			"avoiding a gpu that hung before; drawing on the integrated gpu"
		);
	} else {
		tracing::warn!(
			adapter = %preferred_name,
			"no gpu but the one that hung before; drawing on it"
		);
	}
	low_power.cloned()
}

/// The integrated GPU among `adapters` to draw on instead of the system's
/// pick (named `system`) when that is an AMD GPU (Metal names them "AMD
/// Radeon …"), on the Intel Macs that pair the two with automatic graphics
/// switching. Their AMD drivers hang under load and take the window server
/// down with them, restarting the Mac (a 2016 15-inch with a Radeon Pro 455,
/// the window's command buffers pending), while the Intel GPU drives the
/// display anyway. `None` keeps the AMD GPU: no AMD GPU, or no low-power GPU
/// that drives a display (iMacs and Mac Pros, whose Intel GPU, if exposed at
/// all, is headless and costs a copy every frame; `choose_metal` takes it
/// once the AMD GPU has hung).
#[cfg(target_os = "macos")]
fn integrated_over_amd<'a>(
	system: &str,
	adapters: &'a [wgpu::Adapter],
) -> Option<&'a wgpu::Adapter> {
	if !system.starts_with("AMD") {
		return None;
	}
	let integrated = adapters
		.iter()
		.find(|adapter| metal_kind(adapter) == (true, false));
	if let Some(integrated) = integrated {
		tracing::info!(
			amd = system,
			adapter = %integrated.get_info().name,
			"drawing on the integrated gpu: amd drivers hang intel macs"
		);
	} else {
		tracing::debug!(amd = system, "no integrated gpu drives a display; keeping the amd gpu");
	}
	integrated
}

/// Replaces `adapter` when [`GpuChoice::Auto`] avoids it (it hung before):
/// with the low-power adapter where that is another one, else wgpu's
/// fallback (CPU) adapter. Returns whether it is now the CPU renderer. On
/// macOS `choose_metal` does this with Metal's device properties.
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
async fn avoid_hung(
	avoid: &[String],
	instance: &wgpu::Instance,
	adapter: &mut wgpu::Adapter,
) -> bool {
	let avoided = adapter.get_info().name;
	if !avoid.contains(&avoided) {
		return false;
	}
	let low_power = wgpu::RequestAdapterOptions {
		power_preference: wgpu::PowerPreference::LowPower,
		..Default::default()
	};
	if let Ok(other) = instance.request_adapter(&low_power).await
		&& !avoid.contains(&other.get_info().name)
	{
		tracing::info!(
			%avoided,
			adapter = %other.get_info().name,
			"avoiding a gpu that hung before; drawing on the low-power gpu"
		);
		*adapter = other;
		return false;
	}
	let fallback =
		wgpu::RequestAdapterOptions { force_fallback_adapter: true, ..Default::default() };
	match instance.request_adapter(&fallback).await {
		Ok(other) => {
			tracing::info!(
				%avoided,
				adapter = %other.get_info().name,
				"avoiding a gpu that hung before; no other gpu, so drawing on the cpu"
			);
			*adapter = other;
			true
		},
		Err(err) => {
			tracing::warn!(%avoided, %err, "avoiding a gpu that hung before, but no other adapter draws");
			false
		},
	}
}

/// Whether an adapter is Mesa's NVK Vulkan driver on a Kepler GPU (the 600
/// and 700 series), which [`rank`] puts behind GL on Linux: text drew as
/// solid boxes on a GT 710 there, while the nouveau GL driver (what Mesa
/// still gives Kepler GPUs for GL, rather than GL on NVK) draws other apps'
/// text right. NVK names devices after their chipset, `NVIDIA GeForce GT 710
/// (NVK GK208B)` (or `NVK GK20A` when the chipset is the only name), and
/// Kepler's chipsets are the `GK` ones.
#[cfg(any(not(any(target_os = "macos", target_arch = "wasm32")), test))]
fn is_nvk_kepler(backend: wgpu::Backend, name: &str) -> bool {
	backend == wgpu::Backend::Vulkan && name.contains("NVK GK")
}

/// Whether `adapter` rasterizes on the CPU ([`is_software`]).
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
fn software(adapter: &wgpu::Adapter) -> bool {
	let info = adapter.get_info();
	is_software(info.device_type, &info.name)
}

/// Whether an adapter rasterizes on the CPU.
///
/// That is wgpu's [`wgpu::DeviceType::Cpu`] (lavapipe on Vulkan, llvmpipe on
/// GL, WARP on Direct3D 12), or the name of Mesa's or Google's software
/// rasterizers for drivers that report another type, or of WARP under
/// OpenGL and Vulkan layered on Direct3D 12 (Mesa's d3d12 and Dozen drivers).
#[must_use]
pub fn is_software(device_type: wgpu::DeviceType, name: &str) -> bool {
	/// Software rasterizers, lowercase.
	const NAMES: [&str; 5] =
		["llvmpipe", "lavapipe", "softpipe", "swiftshader", "microsoft basic render driver"];
	if device_type == wgpu::DeviceType::Cpu {
		return true;
	}
	let name = name.to_ascii_lowercase();
	NAMES.iter().any(|software| name.contains(software))
}

/// Whether canvases on an adapter write their per-frame arrays straight into
/// the buffers their passes read, which takes a device with mappable storage
/// buffers (`MAPPABLE_PRIMARY_BUFFERS`): as `forced`
/// ([`GpuOptions::direct_frame_data`]), else on unified-memory Metal and
/// Android hardware. A discrete GPU would read mapped
/// buffers across the bus on every draw.
fn direct_frame_data(info: &wgpu::AdapterInfo, forced: Option<bool>, os: &str) -> bool {
	forced.unwrap_or_else(|| match (os, info.backend, info.device_type) {
		// Metal calls a GPU integrated exactly when it has unified memory.
		("macos" | "ios", wgpu::Backend::Metal, wgpu::DeviceType::IntegratedGpu) => true,
		// Phone GPUs share RAM even when the Vulkan driver reports no device
		// type.
		(
			"android",
			wgpu::Backend::Vulkan,
			wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Other,
		) => !is_software(info.device_type, &info.name),
		_ => false,
	})
}

impl Gpu {
	/// Builds the built-in render pipelines ahead of the first renderer: the
	/// thread that opened the device calls it, so a window's first renderer
	/// does not compile them on the main thread.
	pub fn warm(&self) {
		let mut pipelines = self.pipelines.lock();
		if pipelines.is_none() {
			*pipelines = Some(renderer::Pipelines::new(&self.device));
		}
	}

	/// A new renderer's pipelines: the shared ones ([`Self::warm`], built now
	/// if not yet) with the filters and paints registered since.
	pub(crate) fn pipelines(&self) -> renderer::Pipelines {
		let mut pipelines = self.pipelines.lock();
		let pipes = pipelines.get_or_insert_with(|| renderer::Pipelines::new(&self.device));
		pipes.sync_custom(&self.device);
		pipes.clone()
	}

	/// [`Self::open_with_options`] with the default options
	/// ([`GpuChoice::Auto`], avoiding nothing). The only constructor on
	/// wasm32, where the browser resolves adapter and device asynchronously.
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::future_not_send,
			reason = "WebGPU handles are JS objects of the page's thread"
		)
	)]
	pub async fn open() -> Result<Self, Error> {
		Self::open_with_options(GpuOptions::default()).await
	}

	/// Opens the adapter `options` choose ([`GpuOptions::choice`]) and a
	/// device with the adapter's own limits (16384 px textures on Apple GPUs
	/// and D3D12).
	///
	/// `Discrete` asks for the high-performance GPU and `Integrated` for the
	/// low-power one on dual-GPU machines; `Auto` picks the discrete one,
	/// except that an Intel Mac draws on its Intel GPU rather than its AMD one
	/// (`integrated_over_amd`), and skips adapters it avoids. Single-GPU
	/// machines get their only adapter either way. The browser has no
	/// environment, so the web always asks for high performance.
	///
	/// `Cpu` draws on wgpu's fallback adapter (lavapipe, llvmpipe, WARP), on
	/// Linux else on a software rasterizer known by name (softpipe); macOS has
	/// none. Without one the system's pick draws ([`GpuInfo::cpu_missing`]).
	///
	/// Otherwise a hardware adapter the renderer runs on beats a software
	/// one (WARP on Windows, lavapipe or llvmpipe on Linux) on any backend:
	/// Windows tries Vulkan and then OpenGL before settling for one
	/// ([`fallbacks`]). On Linux an Intel integrated GPU and a Kepler GPU
	/// under NVK draw with OpenGL rather than Vulkan (`rank`), unless
	/// `WGPU_BACKEND` names the backends. When an adapter refuses a device,
	/// the next one in line opens.
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::future_not_send,
			reason = "WebGPU handles are JS objects of the page's thread"
		)
	)]
	pub async fn open_with_options(options: GpuOptions) -> Result<Self, Error> {
		Self::open_with(wgpu::InstanceDescriptor::new_without_display_handle(), options).await
	}

	/// [`Self::with_options`] on the Wayland connection `display` (a
	/// `wl_display`), which windows' surfaces ([`Surface::from_wayland`]) then
	/// present to. Vulkan needs no display up front, but GL does: EGL binds
	/// its display to the connection when the instance is created. Offscreen
	/// rendering works either way.
	///
	/// # Safety
	///
	/// `display` must be a live `wl_display` that outlives the device.
	#[cfg(target_os = "linux")]
	pub unsafe fn new_on_wayland(
		display: std::ptr::NonNull<std::ffi::c_void>,
		options: GpuOptions,
	) -> Result<Self, Error> {
		let display = Box::new(surface::LinuxDisplay::Wayland(display));
		pollster::block_on(Self::open_with(
			wgpu::InstanceDescriptor::new_with_display_handle(display),
			options,
		))
	}

	/// [`Self::with_options`] on the X server connection `connection` (an
	/// `xcb_connection_t`) and its `screen`, which windows' surfaces
	/// ([`Surface::from_xcb`]) then present to. As on Wayland, GL needs the
	/// display up front (EGL's XCB platform); Vulkan does not.
	///
	/// # Safety
	///
	/// `connection` must be a live `xcb_connection_t` that outlives the
	/// device.
	#[cfg(target_os = "linux")]
	pub unsafe fn new_on_xcb(
		connection: std::ptr::NonNull<std::ffi::c_void>,
		screen: i32,
		options: GpuOptions,
	) -> Result<Self, Error> {
		let display = Box::new(surface::LinuxDisplay::Xcb(connection, screen));
		pollster::block_on(Self::open_with(
			wgpu::InstanceDescriptor::new_with_display_handle(display),
			options,
		))
	}

	/// [`Self::open_with_options`] with `descriptor`'s display handle. On
	/// Windows, window surfaces become DXGI swapchains on a
	/// `DirectComposition` visual over the window
	/// (`Dx12SwapchainKind::DxgiFromVisual`) instead of swapchains made from
	/// the `HWND`: only those offer premultiplied alpha, which translucent
	/// windows ([`Surface::set_opaque`]) need. `RenderDoc` cannot capture
	/// them.
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::future_not_send,
			reason = "WebGPU handles are JS objects of the page's thread"
		)
	)]
	async fn open_with(
		descriptor: wgpu::InstanceDescriptor,
		options: GpuOptions,
	) -> Result<Self, Error> {
		let GpuOptions { choice, split_frame_data, direct_frame_data: direct } = options;
		// FXC ships with Windows. wgpu's default (`Auto`) loads a bare
		// `dxcompiler.dll` through the DLL search path, which includes `PATH`,
		// so another app's copy (Obsidian's crashes with 0xc000001d) ends up
		// in our process.
		#[cfg(windows)]
		let descriptor = wgpu::InstanceDescriptor {
			backend_options: wgpu::BackendOptions {
				dx12: wgpu::Dx12BackendOptions {
					shader_compiler: wgpu::Dx12Compiler::Fxc,
					presentation_system: wgpu::Dx12SwapchainKind::DxgiFromVisual,
					..descriptor.backend_options.dx12
				},
				..descriptor.backend_options
			},
			..descriptor
		};
		// wgpu-core opens two backend command buffers per render pass, and a
		// label costs a native string (an `NSString` on Metal) for each of
		// them and every pass encoder, every frame. Release builds drop them;
		// debug builds keep them for GPU captures.
		let flags = if cfg!(debug_assertions) {
			descriptor.flags
		} else {
			descriptor.flags | wgpu::InstanceFlags::DISCARD_HAL_LABELS
		};
		let Picked { first, rest, cpu, cpu_missing } = pick(descriptor, flags, choice).await?;
		let mut rest = rest.into_iter();
		let mut candidate = first;
		let (device, queue) = loop {
			let adapter = &candidate.adapter;
			let mappable = if direct_frame_data(&adapter.get_info(), direct, std::env::consts::OS) {
				wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
			} else {
				wgpu::Features::empty()
			};
			let opened = adapter
				.request_device(&wgpu::DeviceDescriptor {
					label: Some("stencil-gfx"),
					// Timestamp queries back the opt-in GPU frame timer; the
					// adapter's own format features allow MSAA counts beyond 4.
					// Mappable storage buffers let canvases write per-frame data
					// in place, asked for only where that pays off.
					required_features: adapter.features()
						& (wgpu::Features::TIMESTAMP_QUERY
							| wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
							| mappable),
					required_limits: adapter.limits(),
					// A UI renderer's working set is small; `Performance` sizes
					// 128-256 MB blocks for games (Vulkan/DX12 read it, Metal
					// not).
					memory_hints: wgpu::MemoryHints::MemoryUsage,
					..Default::default()
				})
				.await;
			match opened {
				Ok(opened) => break opened,
				Err(err) => {
					let Some(next) = rest.next() else {
						return Err(err.into());
					};
					let (failed, next_info) = (adapter.get_info(), next.adapter.get_info());
					tracing::warn!(
						%err,
						failed = %failed.name,
						failed_backend = ?failed.backend,
						adapter = %next_info.name,
						backend = ?next_info.backend,
						"the gpu adapter refused a device; trying the next one"
					);
					candidate = next;
				},
			}
		};
		let Candidate { instance, adapter, reason } = candidate;
		let raw = adapter.get_info();
		let info = GpuInfo { cpu, cpu_missing, ..GpuInfo::of(&raw) };
		tracing::info!(
			adapter = %info.name,
			backend = info.backend,
			%reason,
			driver = %info.driver,
			software = info.software,
			cpu = info.cpu,
			max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d,
			timestamp_query = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
			"gpu adapter"
		);
		// Without a GPU driver wgpu silently settles on a CPU rasterizer
		// (lavapipe or llvmpipe on Linux), which is easy to land on by
		// accident and makes every frame slow, so say so; the CPU renderer
		// asked for is no accident.
		if info.cpu {
			tracing::info!("drawing on the cpu: {info}");
		} else if info.software {
			tracing::warn!(
				"software rendering on {info}: no usable GPU driver, so every frame is drawn on the \
				 CPU (on Linux, install Mesa's Vulkan driver for the GPU)"
			);
		}
		// A fallback renders on the GPU, but its windows are opaque and lose
		// their materials ([`Self::direct_composition`]).
		#[cfg(windows)]
		if !info.software && raw.backend != wgpu::Backend::Dx12 {
			tracing::warn!(
				"no Direct3D 12 driver for the GPU; rendering with {info}, without translucent windows"
			);
		}
		// GL in place of Vulkan, where no driver default or `WGPU_BACKEND`
		// chose it, is easy to land on by accident (no `libvulkan.so.1` on
		// the loader's path, as on NixOS).
		#[cfg(target_os = "linux")]
		if !info.software
			&& raw.backend == wgpu::Backend::Gl
			&& matches!(reason, Reason::Hardware | Reason::Fallback)
		{
			tracing::warn!(
				"no Vulkan device (is libvulkan.so.1 and a Vulkan driver installed?); rendering with \
				 {info}"
			);
		}
		let lost = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
		let flag = std::sync::Arc::clone(&lost);
		device.set_device_lost_callback(move |reason, message| {
			if reason == wgpu::DeviceLostReason::Destroyed {
				tracing::debug!(%message, "gpu device destroyed");
			} else {
				tracing::error!(?reason, %message, "gpu device lost");
				flag.store(true, std::sync::atomic::Ordering::Relaxed);
			}
		});
		// wgpu panics on an error nothing catches; log it instead.
		let uncaptured = std::sync::Arc::new(scope::Uncaptured::default());
		let handler = std::sync::Arc::clone(&uncaptured);
		device.on_uncaptured_error(std::sync::Arc::new(move |error: wgpu::Error| {
			handler.log(error);
		}));
		Ok(Self {
			instance,
			adapter,
			device,
			queue,
			info,
			lost,
			uncaptured,
			split_frame_data,
			pipelines: parking_lot::Mutex::new(None),
		})
	}

	/// Whether the device was lost: its driver removed or reset it (a hang
	/// past the system's watchdog, a driver update or crash, the GPU going
	/// away). Nothing draws on it any more; frames fail until the process
	/// opens another device.
	#[must_use]
	pub fn lost(&self) -> bool {
		self.lost.load(std::sync::atomic::Ordering::Relaxed)
	}

	/// Why the system removed the device ([`Self::lost`]), as Direct3D 12
	/// says (`GetDeviceRemovedReason`: hung, reset, a driver error, out of
	/// memory, ...); `None` on other backends or while it is not removed.
	#[cfg(windows)]
	#[must_use]
	pub fn lost_reason(&self) -> Option<String> {
		// SAFETY: the Direct3D 12 device is only asked why it was removed, and
		// the guard drops before returning.
		let hal = unsafe { self.device.as_hal::<wgpu::hal::api::Dx12>() }?;
		// SAFETY: a plain query of a live device.
		let removed = unsafe { hal.raw_device().GetDeviceRemovedReason() };
		removed.err().map(|e| e.to_string())
	}

	/// Why the system removed the device: only Direct3D 12 says.
	#[cfg(not(windows))]
	#[must_use]
	pub const fn lost_reason(&self) -> Option<String> {
		None
	}

	/// Whether window surfaces are swapchains on a `DirectComposition` visual
	/// (Direct3D 12): only those draw in a window without a redirection
	/// surface (`WS_EX_NOREDIRECTIONBITMAP`, which a window with a material
	/// has) and composite with alpha. The Vulkan and OpenGL fallbacks
	/// ([`fallbacks`]) present through the window's redirection surface,
	/// opaque.
	#[cfg(windows)]
	#[must_use]
	pub fn direct_composition(&self) -> bool {
		self.adapter.get_info().backend == wgpu::Backend::Dx12
	}

	/// [`Self::open`], blocking the calling thread until the device is ready.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn new() -> Result<Self, Error> {
		Self::with_options(GpuOptions::default())
	}

	/// [`Self::open_with_options`], blocking the calling thread until the
	/// device is ready.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn with_options(options: GpuOptions) -> Result<Self, Error> {
		pollster::block_on(Self::open_with_options(options))
	}

	/// Metal command buffers that hung the GPU in this process so far (ran
	/// past its watchdog, or were ignored by macOS for that); 0 off Metal.
	#[must_use]
	#[cfg_attr(
		not(any(target_os = "macos", target_os = "ios")),
		expect(clippy::missing_const_for_fn, reason = "not const where Metal is counted")
	)]
	pub fn hangs(&self) -> u64 {
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		if self.info.backend == "Metal" {
			return wgpu::hal::metal::command_buffer_hangs();
		}
		0
	}

	/// Metal command buffers that failed in this process so far, for any
	/// reason ([`Self::hangs`] among them; iOS refuses all of an app's work
	/// in the background); 0 off Metal. Nothing a failed one carried ran:
	/// glyph uploads and canvas pixels it was to write are missing, which
	/// [`Renderer::reset_caches`] starts over from.
	#[must_use]
	#[cfg_attr(
		not(any(target_os = "macos", target_os = "ios")),
		expect(clippy::missing_const_for_fn, reason = "not const where Metal is counted")
	)]
	pub fn failures(&self) -> u64 {
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		if self.info.backend == "Metal" {
			return wgpu::hal::metal::command_buffer_failures();
		}
		0
	}

	/// Bytes of GPU memory the device holds for this process (Metal's
	/// `currentAllocatedSize`: every buffer and texture, drawables and the
	/// driver's padding included), the total [`Renderer::memory`] breaks
	/// down; `None` off Metal.
	#[cfg(target_os = "macos")]
	#[must_use]
	pub fn allocated(&self) -> Option<u64> {
		use objc2_metal::MTLDevice as _;
		// SAFETY: the Metal device is only read, and the guard drops before
		// returning.
		let hal = unsafe { self.device.as_hal::<wgpu::hal::api::Metal>() }?;
		Some(hal.raw_device().currentAllocatedSize() as u64)
	}

	/// Bytes of GPU memory the device holds: only Metal says.
	#[cfg(not(target_os = "macos"))]
	#[must_use]
	pub const fn allocated(&self) -> Option<u64> {
		None
	}

	/// Blocks until the GPU has finished all submitted work (and runs its
	/// completion callbacks). Native only: the browser cannot block on the
	/// GPU.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn wait_idle(&self) {
		if let Err(e) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
			tracing::warn!(error = %e, "waiting for the gpu to go idle failed");
		}
	}
}

#[cfg(test)]
mod tests {
	use wgpu::{
		Backend::{Dx12, Gl, Metal, Vulkan},
		Backends,
		DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other},
	};

	use super::{INTEL, Policy, Reason, direct_frame_data, is_nvk_kepler, is_software, rank};

	/// Linux's defaults with no `WGPU_BACKEND`, asking for high performance.
	const LINUX: Policy = Policy { forced: None, low_power: false, linux: true };

	/// What an adapter reports, as [`rank`] reads it.
	fn adapter(
		backend: wgpu::Backend,
		device_type: wgpu::DeviceType,
		vendor: u32,
		name: &str,
	) -> wgpu::AdapterInfo {
		wgpu::AdapterInfo {
			name: name.to_owned(),
			vendor,
			..wgpu::AdapterInfo::new(device_type, backend)
		}
	}

	/// The reporter's Iris Plus 655 under Mesa's ANV (Vulkan) and iris (GL).
	fn iris() -> [wgpu::AdapterInfo; 2] {
		[
			adapter(Vulkan, IntegratedGpu, INTEL, "Intel(R) Iris(R) Plus Graphics 655 (CFL GT3)"),
			adapter(Gl, IntegratedGpu, INTEL, "Mesa Intel(R) Iris(R) Plus Graphics 655 (CFL GT3)"),
		]
	}

	/// Mesa's software rasterizer on `backend`.
	fn mesa_software(backend: wgpu::Backend) -> wgpu::AdapterInfo {
		adapter(backend, Cpu, 0x1_0005, "llvmpipe (LLVM 17.0.6, 256 bits)")
	}

	#[test]
	fn intel_integrated_gpus_draw_with_gl_on_linux() {
		let [vk, gl] = iris();
		let adapters = [vk.clone(), gl.clone(), mesa_software(Vulkan)];
		// GL first, Vulkan next in line, software last.
		assert_eq!(rank(&adapters, LINUX), [
			(1, Reason::IntelGl),
			(0, Reason::Fallback),
			(2, Reason::Software)
		]);
		// Elsewhere Vulkan keeps its place.
		let elsewhere = Policy { linux: false, ..LINUX };
		assert_eq!(rank(&adapters, elsewhere)[0], (0, Reason::Hardware));
		// Intel's discrete GPUs keep Vulkan (GL calls every Intel GPU
		// integrated).
		let arc = [
			adapter(Vulkan, DiscreteGpu, INTEL, "Intel(R) Arc(tm) A770 Graphics (DG2)"),
			adapter(Gl, IntegratedGpu, INTEL, "Mesa Intel(R) Arc(tm) A770 Graphics (DG2)"),
		];
		assert_eq!(rank(&arc, LINUX)[0], (0, Reason::Hardware));
		// Beside a discrete GPU, the Intel one draws only when low power is
		// asked.
		let nvidia = adapter(Vulkan, DiscreteGpu, 0x10de, "NVIDIA GeForce RTX 3050 Laptop GPU");
		let hybrid = [vk, gl, nvidia];
		assert_eq!(rank(&hybrid, LINUX)[0], (2, Reason::Hardware));
		let low_power = Policy { low_power: true, ..LINUX };
		assert_eq!(rank(&hybrid, low_power)[..2], [(1, Reason::IntelGl), (0, Reason::Fallback)]);
	}

	#[test]
	fn wgpu_backend_wins_over_the_defaults() {
		let adapters = iris();
		let forced = |backends| Policy { forced: Some(backends), ..LINUX };
		assert_eq!(rank(&adapters, forced(Backends::VULKAN)), [(0, Reason::Forced)]);
		assert_eq!(rank(&adapters, forced(Backends::GL)), [(1, Reason::Forced)]);
		// Naming both drops the Intel default too.
		assert_eq!(rank(&adapters, forced(Backends::VULKAN | Backends::GL)), [
			(0, Reason::Forced),
			(1, Reason::Fallback)
		]);
		// A named backend draws even on software.
		let software = [mesa_software(Vulkan), adapters[1].clone()];
		assert_eq!(rank(&software, forced(Backends::VULKAN)), [(0, Reason::Forced)]);
	}

	#[test]
	fn hardware_beats_software_on_any_backend() {
		// lavapipe against a GPU only GL drives (no Vulkan driver installed).
		let radeon = adapter(Gl, Other, 0x1002, "AMD Radeon RX 580 Series (radeonsi, polaris10)");
		let adapters = [mesa_software(Vulkan), radeon];
		assert_eq!(rank(&adapters, LINUX), [(1, Reason::Hardware), (0, Reason::Software)]);
		// Software that reports no CPU type is known by name.
		let softpipe = adapter(Gl, Other, 0x1_0005, "softpipe");
		let integrated = adapter(Vulkan, IntegratedGpu, 0x1002, "AMD Radeon Graphics (RADV RENOIR)");
		assert_eq!(rank(&[softpipe, integrated], LINUX)[0], (1, Reason::Hardware));
		// WARP against a VM's GL adapter on Windows.
		let windows = Policy { linux: false, ..LINUX };
		let warp = adapter(Dx12, Cpu, 0x1414, "Microsoft Basic Render Driver");
		let svga = adapter(Gl, Other, 0x15ad, "SVGA3D; build: RELEASE; LLVM;");
		assert_eq!(rank(&[warp, svga], windows), [(1, Reason::Hardware), (0, Reason::Software)]);
		// Only software: Vulkan's before GL's.
		let only = [mesa_software(Gl), mesa_software(Vulkan)];
		assert_eq!(rank(&only, LINUX), [(1, Reason::Software), (0, Reason::Software)]);
	}

	#[test]
	fn a_failed_request_falls_back() {
		let [vk, gl] = iris();
		// No GL adapter for the Intel GPU (EGL failed): Vulkan draws.
		assert_eq!(rank(&[vk.clone(), mesa_software(Vulkan)], LINUX), [
			(0, Reason::IntelNoGl),
			(1, Reason::Software)
		]);
		// No Vulkan driver: GL draws.
		assert_eq!(rank(&[gl.clone(), mesa_software(Gl)], LINUX), [
			(0, Reason::Hardware),
			(1, Reason::Software)
		]);
		// GL's device fails: Vulkan opens next.
		assert_eq!(rank(&[vk, gl], LINUX)[1], (0, Reason::Fallback));
		// NVK on Kepler gives way to nouveau's GL the same way.
		let nvk = adapter(Vulkan, DiscreteGpu, 0x10de, "NVIDIA GeForce GT 710 (NVK GK208B)");
		let nouveau = adapter(Gl, Other, 0, "NV106");
		assert_eq!(rank(&[nvk.clone(), nouveau], LINUX), [
			(1, Reason::NvkKepler),
			(0, Reason::Fallback)
		]);
		assert_eq!(rank(&[nvk], LINUX), [(0, Reason::NvkNoGl)]);
		// Nothing at all.
		assert!(rank(&[], LINUX).is_empty());
	}

	#[test]
	fn only_nvk_on_kepler_chipsets_matches() {
		assert!(is_nvk_kepler(Vulkan, "NVIDIA GeForce GT 710 (NVK GK208B)"));
		assert!(is_nvk_kepler(Vulkan, "NVK GK20A"));
		// Maxwell and later under NVK, nouveau GL and NVIDIA's own driver.
		assert!(!is_nvk_kepler(Vulkan, "NVIDIA GeForce GTX 750 Ti (NVK GM107)"));
		assert!(!is_nvk_kepler(Gl, "NV106"));
		assert!(!is_nvk_kepler(Vulkan, "NVIDIA GeForce GT 710"));
	}

	#[test]
	fn cpu_adapters_and_known_rasterizers_are_software() {
		// lavapipe (Vulkan) and WARP report the CPU device type.
		assert!(is_software(Cpu, "llvmpipe (LLVM 17.0.6, 256 bits)"));
		assert!(is_software(Cpu, "Microsoft Basic Render Driver"));
		// Drivers that report another type are caught by name.
		assert!(is_software(Other, "llvmpipe (LLVM 15.0.7, 256 bits)"));
		assert!(is_software(Other, "softpipe"));
		assert!(is_software(Other, "SwiftShader Device (Subzero)"));
		assert!(is_software(Other, "Lavapipe"));
		// WARP under OpenGL and Vulkan layered on Direct3D 12.
		assert!(is_software(Other, "D3D12 (Microsoft Basic Render Driver)"));
		assert!(is_software(Other, "Microsoft Direct3D12 (Microsoft Basic Render Driver)"));
		// Hardware stays hardware.
		assert!(!is_software(IntegratedGpu, "Apple M3 Max"));
		assert!(!is_software(DiscreteGpu, "NVIDIA GeForce RTX 4090"));
		assert!(!is_software(Other, "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"));
	}

	#[test]
	fn only_unified_memory_maps_frame_data_unless_forced() {
		let apple = adapter(Metal, IntegratedGpu, 0, "Apple M3 Max");
		let radeon = adapter(Metal, DiscreteGpu, 0x1002, "AMD Radeon Pro 5500M");
		let rtx = adapter(Vulkan, DiscreteGpu, 0x10de, "NVIDIA GeForce RTX 4090");
		let [iris, _] = iris();
		let adreno = adapter(Vulkan, Other, 0x5143, "Adreno (TM) 830");
		let mali = adapter(Vulkan, IntegratedGpu, 0x13b5, "Mali-G78");
		let swiftshader = adapter(Vulkan, Other, 0x1ae0, "SwiftShader Device (Subzero)");
		assert!(direct_frame_data(&apple, None, "macos"));
		assert!(direct_frame_data(&apple, None, "ios"));
		assert!(direct_frame_data(&adreno, None, "android"));
		assert!(direct_frame_data(&mali, None, "android"));
		assert!(!direct_frame_data(&swiftshader, None, "android"));
		// wgpu warns against mappable storage buffers on a discrete GPU.
		assert!(!direct_frame_data(&radeon, None, "macos"));
		assert!(!direct_frame_data(&rtx, None, "android"));
		assert!(!direct_frame_data(&iris, None, "linux"));
		// A forced choice wins either way.
		assert!(direct_frame_data(&rtx, Some(true), "linux"));
		assert!(!direct_frame_data(&adreno, Some(false), "android"));
	}
}
