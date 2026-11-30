//! The app's main window launch ([`run`]): its GPU device opens on a
//! thread of its own ([`open_gpu`]) while the app boots and the platform
//! launches, and the window it shows the app in attaches once both are
//! ready. On Linux the device must also present to that window: where it
//! cannot, the device of the other graphics API (Vulkan or OpenGL) draws
//! instead (`presentable`).

use std::rc::Rc;

use serde_json::Value as Json;
use stencil_platform::{Event, Host, WindowOptions};
use stencil_thread::{Builder, Qos};
#[cfg(target_os = "linux")]
use stencil_ui::gfx::Surface;
use stencil_ui::gfx::{Gpu, GpuChoice, GpuOptions};

use crate::{App, DocWindow};

impl<A: App> DocWindow<A> {
	/// The app's main window, opened with `options` ([`App::window`]'s, as
	/// [`run`] adapts them), with its extensions ([`App::extensions`]), its
	/// `state` and the app's control channel
	/// ([`set_channels`](crate::set_channels)).
	pub(crate) fn app(gpu: Rc<Gpu>, app: Box<A>, options: &WindowOptions) -> Self {
		let mut window = Self::with_channel(gpu, app, A::extensions(), options, true);
		window.state = Some(A::state);
		window
	}
}

impl<D: crate::Doc> DocWindow<D> {
	/// The app's state as the `state` command reports it (`null` for a
	/// window other than the app's main one).
	pub(crate) fn app_state(&mut self) -> Json {
		self.state.map_or(Json::Null, |state| state(&mut *self.doc))
	}
}

/// The GPU device opening on a thread of its own (its error as text).
pub type GpuOpening = std::thread::JoinHandle<Result<Gpu, String>>;

/// Starts opening the GPU device `choice` picks ([`App::gpu_choice`], called
/// on that thread, under the GPU environment variables:
/// [`crate::gpu_options`]) on a thread of its own, so it overlaps the app's
/// boot and the platform's launch instead of preceding them. The first frame
/// waits for it, so the thread runs in [`Qos::Interactive`].
///
/// # Errors
/// The thread could not be spawned.
pub fn open_gpu(choice: fn() -> GpuChoice) -> std::io::Result<GpuOpening> {
	Builder::new("stencil-gpu-open", Qos::Interactive).spawn(move || {
		let _span = tracing::debug_span!("gpu_open").entered();
		let options = crate::gpu_options(choice()).map_err(|err| err.to_string());
		let gpu = options.and_then(|options| open(options).map_err(|err| err.to_string()));
		crate::perf::launch_mark("gpu");
		// The renderer's pipelines compile here, beside the boot, instead of
		// on the main thread as the window attaches.
		if let Ok(gpu) = &gpu {
			gpu.warm();
		}
		gpu
	})
}

/// Opens the device `options` pick, on the display server connection the
/// windows present to (GL binds its EGL display to it; Vulkan alone would
/// not need it).
#[cfg(target_os = "linux")]
fn open(options: GpuOptions) -> Result<Gpu, stencil_ui::gfx::Error> {
	match stencil_platform::gpu_display() {
		// SAFETY: the platform's connection lives for the process.
		Ok(stencil_platform::GpuDisplay::Wayland(display)) => unsafe {
			Gpu::new_on_wayland(display, options)
		},
		// SAFETY: as above.
		Ok(stencil_platform::GpuDisplay::Xcb { connection, screen }) => unsafe {
			Gpu::new_on_xcb(connection, screen, options)
		},
		Err(_) => Gpu::with_options(options),
	}
}

/// Opens the device `options` pick.
#[cfg(not(target_os = "linux"))]
fn open(options: GpuOptions) -> Result<Gpu, stencil_ui::gfx::Error> {
	Gpu::with_options(options)
}

/// `gpu` and its surface on the app's main window `host` shows
/// ([`crate::window::checked_surface`]); or, when `gpu` cannot make one, the
/// device of another graphics API (Vulkan's in place of OpenGL's, or
/// OpenGL's in place of Vulkan's) and its surface, so a driver that opens a
/// device but cannot present to the window draws with the other API rather
/// than taking the window down. The reason is logged. Without a surface
/// from either, `gpu` and none: the window refuses it as it attaches,
/// saying why.
#[cfg(target_os = "linux")]
fn presentable<A: App>(gpu: Gpu, host: &Host, translucent: bool) -> (Gpu, Option<Surface>) {
	let error = match crate::window::checked_surface(&gpu, host, translucent) {
		Ok(surface) => return (gpu, Some(surface)),
		Err(error) => error,
	};
	tracing::warn!(
		gpu = %gpu.info,
		%error,
		"the gpu cannot present to the window; trying another graphics api"
	);
	let without = Some(gpu.api());
	let other = crate::gpu_options(A::gpu_choice())
		.map_err(|err| err.to_string())
		.and_then(|options| open(GpuOptions { without, ..options }).map_err(|err| err.to_string()));
	let other = match other {
		Ok(other) => other,
		Err(err) => {
			tracing::error!(error = %err, "no other graphics api opens a device");
			return (gpu, None);
		},
	};
	match crate::window::checked_surface(&other, host, translucent) {
		Ok(surface) => {
			tracing::warn!(
				failed = %gpu.info,
				gpu = %other.info,
				"drawing with another graphics api"
			);
			drop(gpu);
			other.warm();
			(other, Some(surface))
		},
		Err(err) => {
			tracing::error!(
				gpu = %other.info,
				error = %err,
				"the other graphics api cannot present to the window either"
			);
			drop(other);
			(gpu, None)
		},
	}
}

/// Starts the app's main window, delivering the launch's open requests
/// `opens` once it attached; never returns. The window waits for `gpu` only
/// when it attaches, so the platform launches while the device opens.
pub fn run<A: App>(app: Box<A>, gpu: GpuOpening, opens: Vec<Event>) -> ! {
	crate::i18n::init_system_locale();
	let options = crate::window::shown(&A::window());
	stencil_platform::run(options.clone(), Launch::<A> {
		pending: Some((app, gpu, options, opens)),
		window:  None,
	})
}

/// The device `opening` opened, waiting for it; alerts and exits the process
/// when there is none.
fn opened<A: App>(opening: GpuOpening) -> Gpu {
	let joined = tracing::debug_span!("gpu_join").entered();
	let gpu = match opening.join() {
		Ok(Ok(gpu)) => gpu,
		Ok(Err(err)) => {
			tracing::error!(app = A::NAME, error = %err, "no GPU");
			stencil_sys::console::alert(
				A::DISPLAY_NAME,
				&stencil_i18n::tr!("gpu.unavailable", error = err,),
			);
			std::process::exit(1);
		},
		Err(panic) => std::panic::resume_unwind(panic),
	};
	drop(joined);
	crate::perf::launch_mark("gpu_joined");
	gpu
}

/// The main window before and after it attaches: until then the booted
/// app, its GPU device (still opening on its worker thread, joined on
/// attach), the window's options and the launch's open
/// requests; from then on the [`DocWindow`] every callback goes to (the
/// platform drops events and resizes before attaching).
struct Launch<A: App> {
	/// What the window is built from once it attaches.
	pending: Option<(Box<A>, GpuOpening, WindowOptions, Vec<Event>)>,
	/// The window, once attached.
	window:  Option<DocWindow<A>>,
}

impl<A: App> stencil_platform::App for Launch<A> {
	fn attached(&mut self, host: &mut Host) {
		let Some((app, gpu, options, opens)) = self.pending.take() else {
			return;
		};
		let gpu = opened::<A>(gpu);
		tracing::info!(app = A::NAME, "window opening");
		let _span = tracing::debug_span!("window_attach").entered();
		#[cfg(target_os = "linux")]
		let (gpu, surface) = presentable::<A>(gpu, host, options.translucent());
		let window = DocWindow::app(Rc::new(gpu), app, &options).opening(opens);
		#[cfg(target_os = "linux")]
		let window = match surface {
			Some(surface) => window.presenting(surface),
			None => window,
		};
		self.window.insert(window).attached(host);
	}

	fn resized(&mut self, host: &mut Host, size: stencil_platform::Size, scale: f64) {
		if let Some(window) = &mut self.window {
			window.resized(host, size, scale);
		}
	}

	fn frame(&mut self, host: &mut Host, time: stencil_platform::FrameTime) {
		if let Some(window) = &mut self.window {
			window.frame(host, time);
		}
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		self
			.window
			.as_mut()
			.is_some_and(|window| window.event(host, event))
	}

	fn wake(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.wake(host);
		}
	}

	#[cfg(target_os = "android")]
	fn surface_destroyed(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.surface_destroyed(host);
		}
	}

	#[cfg(target_os = "android")]
	fn surface_created(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.surface_created(host);
		}
	}
}
