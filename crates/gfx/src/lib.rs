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
//! and isolated filter/blend effects use deferred pixel surfaces.
//!
//! [`Model`]s ([`Scene::model`]) render offscreen per draw, depth-tested and
//! multisampled, lit in linear light internally, and composite like images.
// Proving `Gpu::open`'s future `Send` walks wgpu-core's whole type graph.
#![recursion_limit = "256"]

mod atlas;
mod canvas;
mod damage;
mod gpu_types;
mod image;
pub mod melt;
mod model;
mod model_render;
mod options;
mod path;
mod plan;
mod raster;
mod renderer;
mod scene;
mod surface;
mod svg;
mod timing;

pub use atlas::AtlasGeometry;
pub use image::{Image, ImageData, ImageFormat, ImageRegion};
pub use model::{
	MAX_MODEL_LIGHTS, Model, ModelAlpha, ModelBackground, ModelChannel, ModelFog, ModelLight,
	ModelLightKind, ModelLighting, ModelMap, ModelMaterial, ModelPart, ModelPbr, ModelSlot,
	ModelState, ModelVertex, ModelView, ModelWrap, Topology,
};
pub use options::RenderOptions;
pub use path::Path;
pub use plan::filter_margin;
pub use raster::{axis_aligned, raster_scale, transform_scale};
pub use renderer::Renderer;
pub use scene::{
	AnalyticLens, BlendMode, ColorAnchor, ColorField, Dash, Filter, Fragment, FragmentId,
	GlyphEffect, GlyphImage, GlyphInstance, GlyphKey, GlyphSource, ImageId, ImageLease, Layer,
	LineStyle, LinearGradient, Mask, Mesh, MeshVertex, Paint, Perimeter, RadialGradient, Radii,
	Rect, Sampling, Scene, Shadow, Shape, ShapeSet, Stop, Tile,
};
pub use surface::{Presented, Surface};
pub use svg::{Svg, SvgGradient};
pub use timing::FrameTimings;

/// The only wgpu backend compiled for the target.
#[cfg(any(target_os = "macos", target_os = "ios"))]
const BACKENDS: wgpu::Backends = wgpu::Backends::METAL;
/// Direct3D 12, then [`fallbacks`].
#[cfg(windows)]
const BACKENDS: wgpu::Backends = wgpu::Backends::DX12;
/// The only wgpu backend compiled for the target.
#[cfg(target_arch = "wasm32")]
const BACKENDS: wgpu::Backends = wgpu::Backends::BROWSER_WEBGPU;
/// Vulkan, with GL (EGL) where no Vulkan driver is installed or the Vulkan
/// one is NVK on a Kepler GPU ([`gl_over_nvk_kepler`]).
#[cfg(target_os = "linux")]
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
#[cfg(not(windows))]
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

/// Errors from device, surface and frame setup.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// `STENCIL_GPU` names no known adapter preference.
	#[error("STENCIL_GPU={0:?}: expected `high-performance` or `low-power`")]
	Preference(String),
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
}

/// The wgpu instance, adapter, device and queue shared by every renderer.
#[derive(Debug)]
pub struct Gpu {
	/// wgpu instance (Metal on macOS, DX12, Vulkan or GL on Windows, Vulkan
	/// or GL on Linux, the browser's WebGPU on wasm32).
	pub instance: wgpu::Instance,
	/// The GPU adapter.
	pub adapter:  wgpu::Adapter,
	/// Logical device, created with the adapter's full limits.
	pub device:   wgpu::Device,
	/// Submission queue.
	pub queue:    wgpu::Queue,
	/// What the adapter is, for diagnostics and settings pages.
	pub info:     GpuInfo,
}

/// The adapter a [`Gpu`] renders on, as diagnostics and settings pages
/// report it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuInfo {
	/// The adapter's name ("Apple M3 Max", "llvmpipe (LLVM 17.0.6, 256
	/// bits)").
	pub name:     String,
	/// The graphics API it is driven through ("Metal", "Vulkan", "OpenGL",
	/// "OpenGL ES", "Direct3D 12", "WebGPU").
	pub backend:  &'static str,
	/// The driver's name and version, empty when the backend does not say.
	pub driver:   String,
	/// The adapter rasterizes on the CPU ([`is_software`]): every frame
	/// costs CPU time and effects such as backdrop blurs are slow.
	pub software: bool,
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

/// The integrated GPU to draw on instead of `adapter` when that is an AMD GPU
/// (Metal names them "AMD Radeon …"), on the Intel Macs that pair the two
/// with automatic graphics switching. Their AMD drivers hang under load and
/// take the window server down with them, restarting the Mac (a 2016 15-inch
/// with a Radeon Pro 455, the window's command buffers pending), while the
/// Intel GPU drives the display anyway. `None` keeps `adapter`: no AMD GPU,
/// or no low-power GPU that drives a display (iMacs and Mac Pros, whose Intel
/// GPU, if exposed at all, is headless and would cost a copy every frame).
#[cfg(target_os = "macos")]
async fn integrated_over_amd(
	instance: &wgpu::Instance,
	adapter: &wgpu::Adapter,
) -> Option<wgpu::Adapter> {
	use objc2_metal::MTLDevice as _;
	if !adapter.get_info().name.starts_with("AMD") {
		return None;
	}
	let options = wgpu::RequestAdapterOptions {
		power_preference: wgpu::PowerPreference::LowPower,
		..Default::default()
	};
	let integrated = instance.request_adapter(&options).await.ok()?;
	// SAFETY: the Metal device is only read, and the guard drops before
	// `integrated` is returned.
	let displays = unsafe { integrated.as_hal::<wgpu::hal::api::Metal>() }.is_some_and(|hal| {
		let device = hal.raw_device();
		device.isLowPower() && !device.isHeadless()
	});
	if !displays {
		tracing::debug!(
			integrated = %integrated.get_info().name,
			"integrated gpu drives no display; keeping the amd gpu"
		);
	}
	displays.then_some(integrated)
}

/// The GL adapter to draw on instead of `adapter` when that is Mesa's NVK on
/// a Kepler GPU ([`is_nvk_kepler`]). Text drew as solid boxes on a GT 710
/// there, while the nouveau GL driver (what Mesa still gives Kepler
/// GPUs for GL, rather than GL on NVK) draws other apps' text right. `None`
/// keeps `adapter`: another GPU or driver, or no hardware GL adapter the
/// renderer runs on. `WGPU_BACKEND=vulkan` keeps NVK.
#[cfg(target_os = "linux")]
async fn gl_over_nvk_kepler(
	instance: &wgpu::Instance,
	adapter: &wgpu::Adapter,
) -> Option<wgpu::Adapter> {
	let nvk = adapter.get_info();
	if !is_nvk_kepler(nvk.backend, &nvk.name) {
		return None;
	}
	let gl = instance
		.enumerate_adapters(wgpu::Backends::GL)
		.await
		.into_iter()
		.find(|gl| !software(gl) && renderer::runs_on(gl));
	if let Some(gl) = &gl {
		tracing::warn!(
			nvk = %nvk.name,
			gl = %gl.get_info().name,
			"NVK on a Kepler GPU draws text wrong; rendering with OpenGL instead"
		);
	} else {
		tracing::warn!(
			nvk = %nvk.name,
			"NVK on a Kepler GPU draws text wrong, but no OpenGL adapter can take over"
		);
	}
	gl
}

/// Whether an adapter is Mesa's NVK Vulkan driver on a Kepler GPU (the 600
/// and 700 series). NVK names devices after their chipset, `NVIDIA
/// GeForce GT 710 (NVK GK208B)` (or `NVK GK20A` when the chipset is the only
/// name), and Kepler's chipsets are the `GK` ones.
#[cfg(any(target_os = "linux", test))]
fn is_nvk_kepler(backend: wgpu::Backend, name: &str) -> bool {
	backend == wgpu::Backend::Vulkan && name.contains("NVK GK")
}

/// Whether `adapter` rasterizes on the CPU ([`is_software`]).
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

impl Gpu {
	/// Opens the adapter and a device with the adapter's own limits (16384 px
	/// textures on Apple GPUs and D3D12). The only constructor on wasm32, where
	/// the browser resolves adapter and device asynchronously.
	///
	/// `STENCIL_GPU=low-power` picks the integrated GPU on dual-GPU machines;
	/// unset or `high-performance` picks the discrete one, except that unset,
	/// an Intel Mac draws on its Intel GPU rather than its AMD one
	/// (`integrated_over_amd`). Single-GPU machines get their only adapter
	/// either way. The browser has no environment, so the web always asks for
	/// high performance.
	///
	/// A software adapter (WARP on Windows) is the last resort: Windows tries
	/// Vulkan and then OpenGL first ([`fallbacks`]). On Linux, a Kepler GPU
	/// under NVK draws with OpenGL instead of Vulkan (`gl_over_nvk_kepler`).
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::future_not_send,
			reason = "WebGPU handles are JS objects of the page's thread"
		)
	)]
	pub async fn open() -> Result<Self, Error> {
		Self::open_with(wgpu::InstanceDescriptor::new_without_display_handle()).await
	}

	/// [`Self::new`] on the Wayland connection `display` (a `wl_display`),
	/// which windows' surfaces ([`Surface::from_wayland`]) then present to.
	/// Vulkan needs no display up front, but GL does: EGL binds its display
	/// to the connection when the instance is created. Offscreen rendering
	/// works either way.
	///
	/// # Safety
	///
	/// `display` must be a live `wl_display` that outlives the device.
	#[cfg(target_os = "linux")]
	pub unsafe fn new_on_wayland(
		display: std::ptr::NonNull<std::ffi::c_void>,
	) -> Result<Self, Error> {
		let display = Box::new(surface::LinuxDisplay::Wayland(display));
		pollster::block_on(Self::open_with(wgpu::InstanceDescriptor::new_with_display_handle(
			display,
		)))
	}

	/// [`Self::new`] on the X server connection `connection` (an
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
	) -> Result<Self, Error> {
		let display = Box::new(surface::LinuxDisplay::Xcb(connection, screen));
		pollster::block_on(Self::open_with(wgpu::InstanceDescriptor::new_with_display_handle(
			display,
		)))
	}

	/// [`Self::open`] with `descriptor`'s display handle. On Windows, window
	/// surfaces become DXGI swapchains on a `DirectComposition` visual over the
	/// window (`Dx12SwapchainKind::DxgiFromVisual`) instead of swapchains
	/// made from the `HWND`: only those offer premultiplied alpha, which
	/// translucent windows ([`Surface::set_opaque`]) need. `RenderDoc` cannot
	/// capture them.
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::future_not_send,
			reason = "WebGPU handles are JS objects of the page's thread"
		)
	)]
	async fn open_with(descriptor: wgpu::InstanceDescriptor) -> Result<Self, Error> {
		let chosen = match std::env::var("STENCIL_GPU").as_deref() {
			Err(_) => None,
			Ok("high-performance") => Some(wgpu::PowerPreference::HighPerformance),
			Ok("low-power") => Some(wgpu::PowerPreference::LowPower),
			Ok(other) => return Err(Error::Preference(other.to_owned())),
		};
		let power_preference = chosen.unwrap_or(wgpu::PowerPreference::HighPerformance);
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
		let options = wgpu::RequestAdapterOptions { power_preference, ..Default::default() };
		// `WGPU_BACKEND=dx12|vulkan|gl` (a comma list) picks the backends
		// outright, with no fallbacks: an escape hatch for drivers that open
		// but draw wrong.
		let forced = wgpu::Backends::from_env();
		let backends = forced.unwrap_or(BACKENDS);
		let fallbacks = if forced.is_some() {
			&[][..]
		} else {
			fallbacks()
		};
		let instance =
			wgpu::Instance::new(wgpu::InstanceDescriptor { backends, flags, ..descriptor });
		let mut found = instance
			.request_adapter(&options)
			.await
			.map(|adapter| (instance, adapter));
		#[cfg(target_os = "macos")]
		let power_preference = if chosen.is_none()
			&& let Ok((instance, adapter)) = &mut found
			&& let Some(integrated) = integrated_over_amd(instance, adapter).await
		{
			*adapter = integrated;
			wgpu::PowerPreference::LowPower
		} else {
			power_preference
		};
		#[cfg(target_os = "linux")]
		let gl_over_nvk = if forced.is_none()
			&& let Ok((instance, adapter)) = &mut found
			&& let Some(gl) = gl_over_nvk_kepler(instance, adapter).await
		{
			*adapter = gl;
			true
		} else {
			false
		};
		// A fallback replaces a software adapter with a hardware one, and no
		// adapter with any; one the renderer cannot run on never does.
		for &backends in fallbacks {
			if found.as_ref().is_ok_and(|(_, adapter)| !software(adapter)) {
				break;
			}
			let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
				backends,
				flags,
				..wgpu::InstanceDescriptor::new_without_display_handle()
			});
			match instance.request_adapter(&options).await {
				Ok(adapter) if !renderer::runs_on(&adapter) => tracing::debug!(
					adapter = %adapter.get_info().name,
					"fallback adapter lacks vertex storage buffers"
				),
				Ok(adapter) if found.is_err() || !software(&adapter) => {
					found = Ok((instance, adapter));
				},
				Ok(_) => {},
				Err(err) => tracing::debug!(?backends, %err, "no fallback adapter"),
			}
		}
		let (instance, adapter) = found?;
		let raw = adapter.get_info();
		let info = GpuInfo::of(&raw);
		tracing::info!(
			adapter = %info.name,
			backend = info.backend,
			driver = %info.driver,
			software = info.software,
			power_preference = ?power_preference,
			max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d,
			timestamp_query = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
			"gpu adapter"
		);
		// Without a GPU driver wgpu silently settles on a CPU rasterizer
		// (lavapipe or llvmpipe on Linux), which is easy to land on by
		// accident and makes every frame slow, so say so.
		if info.software {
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
		// The GL fallback is slower than Vulkan on the same GPU and easy to
		// land on by accident (no `libvulkan.so.1` on the loader's path, as
		// on NixOS).
		#[cfg(target_os = "linux")]
		if !info.software && raw.backend == wgpu::Backend::Gl && !gl_over_nvk {
			tracing::warn!(
				"no Vulkan device (is libvulkan.so.1 and a Vulkan driver installed?); rendering with \
				 {info}"
			);
		}
		let (device, queue) = adapter
			.request_device(&wgpu::DeviceDescriptor {
				label: Some("stencil-gfx"),
				// Timestamp queries back the opt-in GPU frame timer; the
				// adapter's own format features allow MSAA counts beyond 4.
				required_features: adapter.features()
					& (wgpu::Features::TIMESTAMP_QUERY
						| wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
				required_limits: adapter.limits(),
				..Default::default()
			})
			.await?;
		device.set_device_lost_callback(|reason, message| {
			if reason == wgpu::DeviceLostReason::Destroyed {
				tracing::debug!(%message, "gpu device destroyed");
			} else {
				tracing::error!(?reason, %message, "gpu device lost");
			}
		});
		Ok(Self { instance, adapter, device, queue, info })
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
		pollster::block_on(Self::open())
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
	use super::{is_nvk_kepler, is_software};

	#[test]
	fn only_nvk_on_kepler_chipsets_matches() {
		use wgpu::Backend::{Gl, Vulkan};
		assert!(is_nvk_kepler(Vulkan, "NVIDIA GeForce GT 710 (NVK GK208B)"));
		assert!(is_nvk_kepler(Vulkan, "NVK GK20A"));
		// Maxwell and later under NVK, nouveau GL and NVIDIA's own driver.
		assert!(!is_nvk_kepler(Vulkan, "NVIDIA GeForce GTX 750 Ti (NVK GM107)"));
		assert!(!is_nvk_kepler(Gl, "NV106"));
		assert!(!is_nvk_kepler(Vulkan, "NVIDIA GeForce GT 710"));
	}

	#[test]
	fn cpu_adapters_and_known_rasterizers_are_software() {
		use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other};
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
}
