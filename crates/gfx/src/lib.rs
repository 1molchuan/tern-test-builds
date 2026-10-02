//! wgpu renderer and compositor: primitives, glyph atlas, layers, effects,
//! backdrop filters, offscreen targets and readback.
//!
//! A [`Scene`] is a display list in logical (CSS) px. [`Renderer`] replays it
//! at a device scale onto a [`Surface`] or into an [`Image`]. All color math
//! happens on sRGB-encoded, premultiplied values (the way browsers blend), so
//! every target is a non-sRGB 8-bit format and nothing is linearized.
// Proving `Gpu::open`'s future `Send` walks wgpu-core's whole type graph.
#![recursion_limit = "256"]

mod atlas;
mod damage;
mod gpu_types;
mod image;
pub mod melt;
mod options;
mod plan;
mod raster;
mod renderer;
mod scene;
mod surface;
mod timing;

pub use atlas::AtlasGeometry;
pub use image::{Image, ImageData, ImageFormat, ImageRegion};
pub use options::RenderOptions;
pub use raster::{axis_aligned, raster_scale, transform_scale};
pub use renderer::Renderer;
pub use scene::{
	BlendMode, Dash, Filter, GlyphImage, GlyphInstance, GlyphKey, GlyphSource, ImageId, Layer,
	LineStyle, LinearGradient, Mask, Paint, RadialGradient, Radii, Rect, Sampling, Scene, Shadow,
	Stop, Tile,
};
pub use surface::{Presented, Surface};
pub use timing::FrameTimings;

/// The only wgpu backend compiled for the target.
#[cfg(any(target_os = "macos", target_os = "ios"))]
const BACKENDS: wgpu::Backends = wgpu::Backends::METAL;
/// The only wgpu backend compiled for the target.
#[cfg(windows)]
const BACKENDS: wgpu::Backends = wgpu::Backends::DX12;
/// The only wgpu backend compiled for the target.
#[cfg(target_arch = "wasm32")]
const BACKENDS: wgpu::Backends = wgpu::Backends::BROWSER_WEBGPU;
/// Vulkan, with GL (EGL) where no Vulkan driver is installed.
#[cfg(target_os = "linux")]
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::GL);

/// Errors from device, surface and frame setup.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// `STENCIL_GPU` names no known adapter preference.
	#[error("STENCIL_GPU={0:?}: expected `high-performance` or `low-power`")]
	Preference(String),
	/// No GPU adapter (Metal on macOS, DX12 on Windows, Vulkan or GL on
	/// Linux, WebGPU in the browser) was found.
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
	/// wgpu instance (Metal on macOS, DX12 on Windows, Vulkan or GL on
	/// Linux, the browser's WebGPU on wasm32).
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
	/// The graphics API it is driven through ("Metal", "Vulkan", "OpenGL
	/// ES", "Direct3D 12", "WebGPU").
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

/// Whether an adapter rasterizes on the CPU.
///
/// That is wgpu's [`wgpu::DeviceType::Cpu`] (lavapipe on Vulkan, llvmpipe on
/// GL, WARP on Direct3D 12), or the name of Mesa's or Google's software
/// rasterizers for drivers that report another type.
#[must_use]
pub fn is_software(device_type: wgpu::DeviceType, name: &str) -> bool {
	/// Software rasterizers, lowercase.
	const NAMES: [&str; 4] = ["llvmpipe", "lavapipe", "softpipe", "swiftshader"];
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
	/// unset or `high-performance` picks the discrete one. Single-GPU
	/// machines get their only adapter either way. The browser has no
	/// environment, so the web always asks for high performance.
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
		let display = Box::new(surface::WaylandDisplay(display));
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
		let power_preference = match std::env::var("STENCIL_GPU").as_deref() {
			Err(_) | Ok("high-performance") => wgpu::PowerPreference::HighPerformance,
			Ok("low-power") => wgpu::PowerPreference::LowPower,
			Ok(other) => return Err(Error::Preference(other.to_owned())),
		};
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
		let instance =
			wgpu::Instance::new(wgpu::InstanceDescriptor { backends: BACKENDS, flags, ..descriptor });
		let adapter = instance
			.request_adapter(&wgpu::RequestAdapterOptions { power_preference, ..Default::default() })
			.await?;
		let info = GpuInfo::of(&adapter.get_info());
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
		// The GL fallback is slower than Vulkan on the same GPU and easy to
		// land on by accident (no `libvulkan.so.1` on the loader's path, as
		// on NixOS).
		#[cfg(target_os = "linux")]
		if !info.software && adapter.get_info().backend == wgpu::Backend::Gl {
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
	use super::is_software;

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
		// Hardware stays hardware.
		assert!(!is_software(IntegratedGpu, "Apple M3 Max"));
		assert!(!is_software(DiscreteGpu, "NVIDIA GeForce RTX 4090"));
		assert!(!is_software(Other, "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"));
	}
}
