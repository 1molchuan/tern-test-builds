//! Window presentation target: a `CAMetalLayer` on macOS and iOS, a Win32
//! window (a DXGI flip-model swapchain on a `DirectComposition` visual over
//! its client area, below its child windows; the window itself on the
//! Vulkan and OpenGL fallbacks) on Windows, a Wayland surface or an X window
//! on Linux, an `ANativeWindow` on Android, an HTML canvas on wasm32.

#[cfg(windows)]
use std::num::NonZeroIsize;
#[cfg(target_os = "linux")]
use std::num::NonZeroU32;
#[cfg(any(
	target_os = "macos",
	target_os = "ios",
	target_os = "linux",
	target_os = "android"
))]
use std::{ffi::c_void, ptr::NonNull};

#[cfg(any(target_os = "macos", target_os = "ios"))]
use objc2_quartz_core::CAMetalLayer;

#[cfg(not(target_arch = "wasm32"))]
use crate::canvas::Showing;
use crate::{Error, Gpu, RenderOptions};

/// What became of a frame [`Renderer::present`](crate::Renderer::present)
/// was asked to present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
	/// It is on its way to the screen, or already there: a window frame that
	/// changed nothing since the last one shown presents nothing
	/// ([`Renderer::present`](crate::Renderer::present)).
	Shown,
	/// Skipped: the surface is unconfigured (zero size) or occluded. A
	/// resize or the window showing again brings the next frame.
	Hidden,
	/// Skipped: no swapchain texture came in time, or the surface stayed
	/// outdated. Nothing else asks for the next frame, so the caller should.
	Late,
}

/// What [`Surface::acquire`] got.
pub enum Acquired {
	/// A swapchain texture to draw and present.
	Texture(wgpu::SurfaceTexture),
	/// Nothing this refresh ([`Presented::Hidden`] or [`Presented::Late`]).
	Skip(Presented),
}

/// A presentable swapchain on a `CAMetalLayer`, a Win32 window, a Wayland
/// surface, an X window, an `ANativeWindow` or an HTML canvas.
pub struct Surface {
	pub(crate) inner:      wgpu::Surface<'static>,
	pub(crate) config:     wgpu::SurfaceConfiguration,
	pub(crate) configured: bool,
	/// Optional content placement inside a larger native surface, device
	/// pixels `[left, top, width, height]`; other hosts use the full surface.
	pub(crate) content:    Option<[u32; 4]>,
	/// The alpha mode compositing premultiplied content with transparency,
	/// if the surface supports one.
	translucent:           Option<wgpu::CompositeAlphaMode>,
	/// The present modes the surface offers.
	present_modes:         Vec<wgpu::PresentMode>,
	/// The alpha mode that ignores alpha ([`opaque_mode`]).
	opaque:                wgpu::CompositeAlphaMode,
	/// The frame the renderer's courier thread is presenting into the
	/// surface ([`Renderer::present`](crate::Renderer::present), where it
	/// shows frames ahead): the swapchain texture it holds is out until
	/// then, so whatever reconfigures or drops the surface waits for it
	/// first ([`Self::settle`]).
	#[cfg(not(target_arch = "wasm32"))]
	showing:               parking_lot::Mutex<Option<Showing>>,
	/// The `CAMetalLayer` backing the surface.
	#[cfg(any(target_os = "macos", target_os = "ios"))]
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
	/// Wraps a `CAMetalLayer` (e.g. an `NSView`'s or `UIView`'s backing
	/// layer).
	///
	/// # Safety
	///
	/// `layer` must point to a live `CAMetalLayer` that outlives the returned
	/// surface.
	#[cfg(any(target_os = "macos", target_os = "ios"))]
	pub unsafe fn from_metal_layer(gpu: &Gpu, layer: NonNull<c_void>) -> Result<Self, Error> {
		// SAFETY: the caller guarantees `layer` is a live CAMetalLayer that
		// outlives the surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer.as_ptr()))
		}?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps, layer))
	}

	/// Wraps the client area of the Win32 window `hwnd`: a `DirectComposition`
	/// visual over it, below its child windows (web views), holding the
	/// swapchain, which composites with alpha once [`Self::set_opaque`] makes
	/// it translucent. Pixels it leaves transparent show the window's
	/// redirection surface, or, for a window without one
	/// (`WS_EX_NOREDIRECTIONBITMAP`), its DWM backdrop and the desktop.
	/// On the Vulkan and OpenGL fallbacks the swapchain presents to the window
	/// itself, opaque, and needs its redirection surface
	/// ([`Gpu::direct_composition`]).
	///
	/// # Safety
	///
	/// `hwnd` must be a live window that outlives the returned surface.
	#[cfg(windows)]
	pub unsafe fn from_hwnd(gpu: &Gpu, hwnd: NonZeroIsize) -> Result<Self, Error> {
		use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
		let window = Win32WindowHandle::new(hwnd);
		// SAFETY: the caller guarantees `hwnd` is a live window that outlives
		// the surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
					// wgpu 30 needs a display handle for every surface; the
					// instance has none, and Win32's carries no state.
					raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
					raw_window_handle:  RawWindowHandle::Win32(window),
				})
		}?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps))
	}

	/// Wraps the Wayland surface `surface` (a `wl_surface`) of the
	/// connection `display` (its `wl_display`, the one the device was opened
	/// on: [`Gpu::new_on_wayland`]).
	///
	/// # Safety
	///
	/// `display` and `surface` must be live and outlive the returned surface.
	#[cfg(target_os = "linux")]
	pub unsafe fn from_wayland(
		gpu: &Gpu,
		display: NonNull<c_void>,
		surface: NonNull<c_void>,
	) -> Result<Self, Error> {
		use wgpu::rwh::{
			RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
		};
		// SAFETY: the caller guarantees both objects are live and outlive the
		// surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
					raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
						display,
					))),
					raw_window_handle:  RawWindowHandle::Wayland(WaylandWindowHandle::new(surface)),
				})
		}?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps))
	}

	/// Wraps the X window `window` on `screen` of the connection
	/// `connection` (its `xcb_connection_t`, the one the device was opened
	/// on: [`Gpu::new_on_xcb`]). A window of a 32-bit visual gets a
	/// translucent swapchain where the driver offers premultiplied alpha.
	///
	/// # Safety
	///
	/// `connection` and `window` must be live and outlive the returned
	/// surface.
	#[cfg(target_os = "linux")]
	pub unsafe fn from_xcb(
		gpu: &Gpu,
		connection: NonNull<c_void>,
		screen: i32,
		window: NonZeroU32,
	) -> Result<Self, Error> {
		use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
		// SAFETY: the caller guarantees both are live and outlive the surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
					raw_display_handle: Some(RawDisplayHandle::Xcb(XcbDisplayHandle::new(
						Some(connection),
						screen,
					))),
					raw_window_handle:  RawWindowHandle::Xcb(XcbWindowHandle::new(window)),
				})
		}?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps))
	}

	/// Wraps the Android window `window` (an `ANativeWindow`).
	///
	/// # Safety
	///
	/// `window` must be live and outlive the returned surface.
	#[cfg(target_os = "android")]
	pub unsafe fn from_android_window(gpu: &Gpu, window: NonNull<c_void>) -> Result<Self, Error> {
		use wgpu::rwh::{
			AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
		};
		// SAFETY: the caller guarantees the window is live and outlives the
		// surface.
		let surface = unsafe {
			gpu.instance
				.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
					raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
					raw_window_handle:  RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
				})
		}?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps))
	}

	/// Presents into `canvas` through the browser's WebGPU canvas context.
	/// [`Self::configure`] also sets the canvas's backing size.
	#[cfg(target_arch = "wasm32")]
	pub fn from_canvas(gpu: &Gpu, canvas: web_sys::HtmlCanvasElement) -> Result<Self, Error> {
		let surface = gpu
			.instance
			.create_surface(wgpu::SurfaceTarget::Canvas(canvas))?;
		let (config, caps) = configuration(gpu, &surface)?;
		Ok(Self::new(surface, config, caps))
	}

	/// An unconfigured surface over `inner` (every platform constructor ends
	/// here).
	fn new(
		inner: wgpu::Surface<'static>,
		config: wgpu::SurfaceConfiguration,
		caps: wgpu::SurfaceCapabilities,
		#[cfg(any(target_os = "macos", target_os = "ios"))] layer: NonNull<c_void>,
	) -> Self {
		tracing::debug!(
			format = ?config.format,
			present_modes = ?caps.present_modes,
			alpha_modes = ?caps.alpha_modes,
			"surface created"
		);
		let translucent =
			[wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
				.into_iter()
				.find(|mode| caps.alpha_modes.contains(mode));
		let opaque = config.alpha_mode;
		Self {
			inner,
			config,
			configured: false,
			content: None,
			translucent,
			opaque,
			present_modes: caps.present_modes,
			#[cfg(not(target_arch = "wasm32"))]
			showing: parking_lot::Mutex::new(None),
			#[cfg(any(target_os = "macos", target_os = "ios"))]
			layer,
		}
	}

	/// The swapchain pixel format.
	pub const fn format(&self) -> wgpu::TextureFormat {
		self.config.format
	}

	/// Current size in device px.
	pub const fn size(&self) -> (u32, u32) {
		(self.config.width, self.config.height)
	}

	/// Places the document inside a native surface that also contains
	/// system decorations. Rendering retains the document's pixel density,
	/// clears the surrounding pixels, and clips the final blit to this
	/// rectangle. A zero extent skips presentation.
	pub const fn set_content_rect(&mut self, rect: [u32; 4]) {
		self.content = Some(rect);
	}

	/// The document's actual drawable rectangle, bounded by the swapchain.
	pub(crate) fn content_rect(&self) -> [u32; 4] {
		content_rect([self.config.width, self.config.height], self.content)
	}

	/// Makes the swapchain opaque (the default: alpha is ignored) or
	/// composited with its alpha, so a transparent clear color and
	/// translucent content show what lies behind (e.g. a macOS vibrancy
	/// material behind a non-opaque `CAMetalLayer`, a Windows DWM backdrop
	/// behind a composition swapchain). The renderer's output is
	/// premultiplied: the surface uses `PreMultiplied` where offered, else
	/// `PostMultiplied` (Metal, where it only clears `CAMetalLayer.opaque` and
	/// Core Animation composites the premultiplied contents). Returns whether
	/// the surface now composites with alpha as requested (`false` when it
	/// offers no transparent mode and stays opaque). Reconfigures right away
	/// when configured, else applies with the next [`Self::configure`].
	pub fn set_opaque(&mut self, gpu: &Gpu, opaque: bool) -> bool {
		let mode = if opaque {
			Some(self.opaque)
		} else {
			self.translucent
		};
		let Some(mode) = mode else {
			return false;
		};
		if self.config.alpha_mode != mode {
			self.config.alpha_mode = mode;
			if self.configured {
				self.reconfigure(gpu);
			}
		}
		true
	}

	/// Applies `options`' presentation settings: vsync picks the present mode
	/// (FIFO, or Mailbox on Linux and Windows; without vsync Immediate, else
	/// Mailbox, where offered: [`present_mode`]) and `frame_latency`
	/// (clamped to 1–3) the swapchain depth. Reconfigures right away when
	/// configured and changed, else applies with the next [`Self::configure`].
	pub fn set_options(&mut self, gpu: &Gpu, options: &RenderOptions) {
		let mode = present_mode(&self.present_modes, options.vsync);
		let latency = options.frame_latency.clamp(1, 3);
		if self.config.present_mode == mode && self.config.desired_maximum_frame_latency == latency {
			return;
		}
		self.config.present_mode = mode;
		self.config.desired_maximum_frame_latency = latency;
		if self.configured {
			self.reconfigure(gpu);
		}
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
		self.reconfigure(gpu);
		self.configured = true;
	}

	/// Applies the configuration. On a `CAMetalLayer` it then turns the
	/// layer's one-second `nextDrawable` timeout back on, which wgpu turns off
	/// with every configure: should a frame ask for a drawable while Core
	/// Animation holds them all, the main thread waits at most that long
	/// instead of until the display takes a frame (the hosts skip such
	/// refreshes beforehand: `Host::can_present`).
	fn reconfigure(&self, gpu: &Gpu) {
		#[cfg(not(target_arch = "wasm32"))]
		self.settle();
		tracing::debug!(
			width = self.config.width,
			height = self.config.height,
			format = ?self.config.format,
			present_mode = ?self.config.present_mode,
			alpha_mode = ?self.config.alpha_mode,
			frame_latency = self.config.desired_maximum_frame_latency,
			"configuring the surface"
		);
		self.inner.configure(&gpu.device, &self.config);
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		{
			// SAFETY: `from_metal_layer`'s contract keeps the layer alive and
			// it is a CAMetalLayer.
			let layer = unsafe { self.layer.cast::<CAMetalLayer>().as_ref() };
			layer.setAllowsNextDrawableTimeout(true);
		}
	}

	/// Toggles `CAMetalLayer.presentsWithTransaction` (synchronous presentation
	/// during live resize). wgpu's Metal backend reads the flag from the layer
	/// on every acquire and presents inside the Core Animation transaction.
	/// A change first waits for the frame the renderer's courier thread is
	/// presenting, which presents the other way.
	#[cfg(any(target_os = "macos", target_os = "ios"))]
	pub fn set_present_with_transaction(&mut self, on: bool) {
		// SAFETY: `from_metal_layer`'s contract keeps the layer alive and it
		// is a CAMetalLayer.
		let layer = unsafe { self.layer.cast::<CAMetalLayer>().as_ref() };
		if layer.presentsWithTransaction() != on {
			self.settle();
			layer.setPresentsWithTransaction(on);
		}
	}

	/// Whether the next frame presents inside the Core Animation transaction
	/// ([`Self::set_present_with_transaction`]): on the thread committing it,
	/// never on the renderer's courier thread.
	#[cfg(any(target_os = "macos", target_os = "ios"))]
	pub(crate) fn presents_with_transaction(&self) -> bool {
		// SAFETY: `from_metal_layer`'s contract keeps the layer alive and it
		// is a CAMetalLayer.
		let layer = unsafe { self.layer.cast::<CAMetalLayer>().as_ref() };
		layer.presentsWithTransaction()
	}

	/// Whether the next frame presents inside a Core Animation transaction:
	/// never off Apple's hosts.
	#[cfg(not(any(target_os = "macos", target_os = "ios", target_arch = "wasm32")))]
	pub(crate) const fn presents_with_transaction(&self) -> bool {
		false
	}

	/// Acquires the next swapchain texture, reconfiguring once when outdated.
	/// Skips the frame while unconfigured or occluded ([`Presented::Hidden`])
	/// and when no texture came in time or the surface stayed outdated
	/// ([`Presented::Late`]).
	pub(crate) fn acquire(&self, gpu: &Gpu) -> Result<Acquired, Error> {
		// One swapchain texture is out at a time.
		#[cfg(not(target_arch = "wasm32"))]
		self.settle();
		if !self.configured {
			return Ok(Acquired::Skip(Presented::Hidden));
		}
		for attempt in 0..2 {
			match self.inner.get_current_texture() {
				wgpu::CurrentSurfaceTexture::Success(t)
				| wgpu::CurrentSurfaceTexture::Suboptimal(t) => return Ok(Acquired::Texture(t)),
				wgpu::CurrentSurfaceTexture::Occluded => return Ok(Acquired::Skip(Presented::Hidden)),
				wgpu::CurrentSurfaceTexture::Timeout => {
					tracing::trace!("no surface texture in time");
					return Ok(Acquired::Skip(Presented::Late));
				},
				wgpu::CurrentSurfaceTexture::Outdated => {
					tracing::debug!(attempt, "surface outdated");
					if attempt == 0 {
						self.reconfigure(gpu);
					}
				},
				wgpu::CurrentSurfaceTexture::Lost => {
					tracing::warn!(attempt, "surface lost");
					if attempt == 0 {
						self.reconfigure(gpu);
					}
				},
				wgpu::CurrentSurfaceTexture::Validation => {
					tracing::error!("surface texture acquisition failed validation");
					return Err(Error::SurfaceTexture("validation error"));
				},
			}
		}
		Ok(Acquired::Skip(Presented::Late))
	}

	/// `frame` is on its way to the surface from another thread
	/// ([`Self::settle`] waits for it).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn showing(&self, frame: Showing) {
		*self.showing.lock() = Some(frame);
	}

	/// Returns once no frame is on its way to the surface from another
	/// thread: the swapchain is the caller's to acquire from, reconfigure
	/// or drop. Free when none is.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn settle(&self) {
		let frame = self.showing.lock().take();
		if let Some(frame) = frame {
			frame.wait();
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Surface {
	fn drop(&mut self) {
		self.settle();
	}
}

/// Bounds placement without rescaling or allowing a GPU viewport outside
/// the target, including during a native resize.
fn content_rect([width, height]: [u32; 2], requested: Option<[u32; 4]>) -> [u32; 4] {
	let [left, top, w, h] = requested.unwrap_or([0, 0, width, height]);
	let left = left.min(width);
	let top = top.min(height);
	[left, top, w.min(width - left), h.min(height - top)]
}

/// A display server connection handed to the instance for EGL: a Wayland
/// `wl_display` ([`Gpu::new_on_wayland`]) or an `xcb_connection_t` and its
/// screen ([`Gpu::new_on_xcb`]).
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub enum LinuxDisplay {
	/// A Wayland connection.
	Wayland(NonNull<c_void>),
	/// An X server connection and screen.
	Xcb(NonNull<c_void>, i32),
}

// SAFETY: a `wl_display` and an `xcb_connection_t` are thread-safe
// (libwayland and libxcb lock them), and the constructors' contracts keep
// them alive for the device.
#[cfg(target_os = "linux")]
unsafe impl Send for LinuxDisplay {}
// SAFETY: as for `Send`.
#[cfg(target_os = "linux")]
unsafe impl Sync for LinuxDisplay {}

#[cfg(target_os = "linux")]
impl wgpu::rwh::HasDisplayHandle for LinuxDisplay {
	fn display_handle(&self) -> Result<wgpu::rwh::DisplayHandle<'_>, wgpu::rwh::HandleError> {
		use wgpu::rwh::{RawDisplayHandle, WaylandDisplayHandle, XcbDisplayHandle};
		let raw = match *self {
			Self::Wayland(display) => RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display)),
			Self::Xcb(connection, screen) => {
				RawDisplayHandle::Xcb(XcbDisplayHandle::new(Some(connection), screen))
			},
		};
		// SAFETY: the display outlives the device (see the constructors).
		Ok(unsafe { wgpu::rwh::DisplayHandle::borrow_raw(raw) })
	}
}

/// The present mode for `vsync` among the surface's `modes`.
///
/// With vsync: FIFO, or Mailbox on display-paced desktop hosts where
/// offered. Their hosts already pace frames on the display (Wayland's frame
/// callbacks, the X11 host's refresh-rate timer, `DwmFlush`). FIFO can block
/// the presenting UI thread for a refresh once frames queue (or indefinitely
/// while a Mesa window is hidden), holding back input and the next display
/// callback. Mailbox still never tears: the compositor shows the newest whole
/// frame at each refresh. Android keeps FIFO: its frames start on the
/// Choreographer's callback, and Mailbox (swap interval 0) queues none
/// ahead there, so one that misses SurfaceFlinger's deadline repeats the
/// last and the next one replaces it: motion stutters, where FIFO shows each
/// a refresh later.
/// Without: Immediate (may tear), else Mailbox, else FIFO (always offered).
fn present_mode(modes: &[wgpu::PresentMode], vsync: bool) -> wgpu::PresentMode {
	use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
	let paced = cfg!(any(target_os = "linux", target_os = "windows"));
	let wanted: &[wgpu::PresentMode] = match (vsync, paced) {
		(true, true) => &[Mailbox],
		(true, false) => &[],
		(false, _) => &[Immediate, Mailbox],
	};
	wanted
		.iter()
		.copied()
		.find(|mode| modes.contains(mode))
		.unwrap_or(Fifo)
}

/// `Opaque` where the surface offers it, else the first mode it offers
/// (Android's Vulkan swapchains offer only `Inherit`: the window's own,
/// opaque without a translucent theme).
fn opaque_mode(caps: &wgpu::SurfaceCapabilities) -> wgpu::CompositeAlphaMode {
	if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
		wgpu::CompositeAlphaMode::Opaque
	} else {
		caps
			.alpha_modes
			.first()
			.copied()
			.unwrap_or(wgpu::CompositeAlphaMode::Auto)
	}
}

/// The unconfigured (zero-size) swapchain setup for `surface` and its
/// capabilities: the first 8-bit non-sRGB format it offers, the default
/// [`RenderOptions`]' presentation, opaque.
fn configuration(
	gpu: &Gpu,
	surface: &wgpu::Surface<'static>,
) -> Result<(wgpu::SurfaceConfiguration, wgpu::SurfaceCapabilities), Error> {
	let caps = surface.get_capabilities(&gpu.adapter);
	use wgpu::TextureFormat::{Bgra8Unorm, Rgba8Unorm};
	// Prefer the internal format on Android so a direct pass can share its
	// pipelines.
	let formats = if cfg!(target_os = "android") {
		[Rgba8Unorm, Bgra8Unorm]
	} else {
		[Bgra8Unorm, Rgba8Unorm]
	};
	let format = formats
		.into_iter()
		.find(|f| caps.formats.contains(f))
		.ok_or(Error::NoSurfaceFormat)?;
	let defaults = RenderOptions::default();
	let alpha_mode = opaque_mode(&caps);
	let config = wgpu::SurfaceConfiguration {
		usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
		format,
		color_space: wgpu::SurfaceColorSpace::Auto,
		width: 0,
		height: 0,
		present_mode: present_mode(&caps.present_modes, defaults.vsync),
		desired_maximum_frame_latency: defaults.frame_latency,
		alpha_mode,
		view_formats: Vec::new(),
	};
	Ok((config, caps))
}

#[cfg(test)]
mod tests {
	use super::content_rect;

	#[test]
	fn stale_or_empty_content_cannot_escape_the_surface() {
		assert_eq!(content_rect([1080, 1200], Some([0, 113, 1080, 2368])), [0, 113, 1080, 1087]);
		assert_eq!(content_rect([1080, 1200], Some([2000, 1300, 10, 10])), [1080, 1200, 0, 0]);
		assert_eq!(content_rect([0, 0], Some([0, 113, 1080, 2368])), [0, 0, 0, 0]);
		assert_eq!(content_rect([1080, 2520], Some([0, 0, 0, 0])), [0, 0, 0, 0]);
	}
}
