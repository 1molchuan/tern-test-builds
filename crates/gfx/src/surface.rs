//! Window presentation target: a `CAMetalLayer` on macOS, a Win32 window
//! (DXGI flip-model swapchain) on Windows, an HTML canvas on wasm32.

#[cfg(windows)]
use std::num::NonZeroIsize;
#[cfg(target_os = "macos")]
use std::{ffi::c_void, ptr::NonNull};

#[cfg(target_os = "macos")]
use objc2_quartz_core::CAMetalLayer;

use crate::{Error, Gpu};

/// A presentable swapchain on a `CAMetalLayer`, a Win32 window or an HTML
/// canvas.
pub struct Surface {
	pub(crate) inner:      wgpu::Surface<'static>,
	pub(crate) config:     wgpu::SurfaceConfiguration,
	pub(crate) configured: bool,
	/// The alpha mode compositing premultiplied content with transparency,
	/// if the surface supports one.
	translucent:           Option<wgpu::CompositeAlphaMode>,
	/// The `CAMetalLayer` backing the surface.
	#[cfg(target_os = "macos")]
	layer:                 NonNull<c_void>,
}

impl std::fmt::Debug for Surface {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Surface")
			.field("format", &self.config.format)
			.field("width", &self.config.width)
			.field("height", &self.config.height)
			.finish()
	}
}

impl Surface {
	/// Wraps a `CAMetalLayer` (e.g. an `NSView`'s backing layer).
	///
	/// # Safety
	///
	/// `layer` must point to a live `CAMetalLayer` that outlives the returned
	/// surface.
	#[cfg(target_os = "macos")]
	pub unsafe fn from_metal_layer(gpu: &Gpu, layer: NonNull<c_void>) -> Result<Self, Error> {
		// SAFETY: the caller guarantees `layer` is a live CAMetalLayer that
		// outlives the surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer.as_ptr()))
		}?;
		let (config, translucent) = configuration(gpu, &surface)?;
		Ok(Self { inner: surface, config, configured: false, translucent, layer })
	}

	/// Wraps the client area of the Win32 window `hwnd`.
	///
	/// # Safety
	///
	/// `hwnd` must be a live window that outlives the returned surface.
	#[cfg(windows)]
	pub unsafe fn from_hwnd(gpu: &Gpu, hwnd: NonZeroIsize) -> Result<Self, Error> {
		let window = wgpu::rwh::Win32WindowHandle::new(hwnd);
		// SAFETY: the caller guarantees `hwnd` is a live window that outlives
		// the surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
					raw_display_handle: None,
					raw_window_handle:  wgpu::rwh::RawWindowHandle::Win32(window),
				})
		}?;
		let (config, translucent) = configuration(gpu, &surface)?;
		Ok(Self { inner: surface, config, configured: false, translucent })
	}

	/// Presents into `canvas` through the browser's WebGPU canvas context.
	/// [`Self::configure`] also sets the canvas's backing size.
	#[cfg(target_arch = "wasm32")]
	pub fn from_canvas(gpu: &Gpu, canvas: web_sys::HtmlCanvasElement) -> Result<Self, Error> {
		let surface = gpu
			.instance
			.create_surface(wgpu::SurfaceTarget::Canvas(canvas))?;
		let (config, translucent) = configuration(gpu, &surface)?;
		Ok(Self { inner: surface, config, configured: false, translucent })
	}

	/// The swapchain pixel format.
	pub const fn format(&self) -> wgpu::TextureFormat {
		self.config.format
	}

	/// Current size in device px.
	pub const fn size(&self) -> (u32, u32) {
		(self.config.width, self.config.height)
	}

	/// Makes the swapchain opaque (the default: alpha is ignored) or
	/// composited with its alpha, so a transparent clear color and
	/// translucent content show what lies behind (e.g. a macOS vibrancy
	/// material behind a non-opaque `CAMetalLayer`). The renderer's output is
	/// premultiplied: the surface uses `PreMultiplied` where offered, else
	/// `PostMultiplied` (Metal, where it only clears `CAMetalLayer.opaque` and
	/// Core Animation composites the premultiplied contents). Returns whether
	/// the surface now composites with alpha as requested (`false` when it
	/// offers no transparent mode and stays opaque). Reconfigures right away
	/// when configured, else applies with the next [`Self::configure`].
	pub fn set_opaque(&mut self, gpu: &Gpu, opaque: bool) -> bool {
		let mode = if opaque {
			Some(wgpu::CompositeAlphaMode::Opaque)
		} else {
			self.translucent
		};
		let Some(mode) = mode else {
			return false;
		};
		if self.config.alpha_mode != mode {
			self.config.alpha_mode = mode;
			if self.configured {
				self.inner.configure(&gpu.device, &self.config);
			}
		}
		true
	}

	/// Resizes the swapchain; a zero dimension leaves it unconfigured (frames
	/// are skipped until a real size arrives).
	pub fn configure(&mut self, gpu: &Gpu, width_px: u32, height_px: u32) {
		let max = gpu.device.limits().max_texture_dimension_2d;
		self.config.width = width_px.min(max);
		self.config.height = height_px.min(max);
		if self.config.width == 0 || self.config.height == 0 {
			self.configured = false;
			return;
		}
		self.inner.configure(&gpu.device, &self.config);
		self.configured = true;
	}

	/// Toggles `CAMetalLayer.presentsWithTransaction` (synchronous presentation
	/// during live resize). wgpu's Metal backend reads the flag from the layer
	/// on every acquire and presents inside the Core Animation transaction.
	#[cfg(target_os = "macos")]
	pub fn set_present_with_transaction(&mut self, on: bool) {
		// SAFETY: `from_metal_layer`'s contract keeps the layer alive and it
		// is a CAMetalLayer.
		let layer = unsafe { self.layer.cast::<CAMetalLayer>().as_ref() };
		layer.setPresentsWithTransaction(on);
	}

	/// Acquires the next swapchain texture, reconfiguring once when outdated.
	/// `Ok(None)` means skip this frame (occluded, timed out, unconfigured).
	pub(crate) fn acquire(&self, gpu: &Gpu) -> Result<Option<wgpu::SurfaceTexture>, Error> {
		if !self.configured {
			return Ok(None);
		}
		for attempt in 0..2 {
			match self.inner.get_current_texture() {
				wgpu::CurrentSurfaceTexture::Success(t)
				| wgpu::CurrentSurfaceTexture::Suboptimal(t) => return Ok(Some(t)),
				wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
					return Ok(None);
				},
				wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
					if attempt == 0 {
						self.inner.configure(&gpu.device, &self.config);
					}
				},
				wgpu::CurrentSurfaceTexture::Validation => {
					return Err(Error::SurfaceTexture("validation error"));
				},
			}
		}
		Ok(None)
	}
}

/// The unconfigured (zero-size) swapchain setup for `surface`: the first
/// 8-bit non-sRGB format it offers, FIFO, opaque; with the alpha mode that
/// composites premultiplied content with transparency, if any.
fn configuration(
	gpu: &Gpu,
	surface: &wgpu::Surface<'static>,
) -> Result<(wgpu::SurfaceConfiguration, Option<wgpu::CompositeAlphaMode>), Error> {
	let caps = surface.get_capabilities(&gpu.adapter);
	let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
		.into_iter()
		.find(|f| caps.formats.contains(f))
		.ok_or(Error::NoSurfaceFormat)?;
	let translucent =
		[wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
			.into_iter()
			.find(|mode| caps.alpha_modes.contains(mode));
	let config = wgpu::SurfaceConfiguration {
		usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
		format,
		color_space: wgpu::SurfaceColorSpace::Auto,
		width: 0,
		height: 0,
		present_mode: wgpu::PresentMode::Fifo,
		desired_maximum_frame_latency: 2,
		alpha_mode: wgpu::CompositeAlphaMode::Opaque,
		view_formats: Vec::new(),
	};
	Ok((config, translucent))
}
