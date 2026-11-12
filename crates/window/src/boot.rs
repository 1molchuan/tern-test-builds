//! The app's main window launch ([`run`]): its GPU device opens on a
//! thread of its own ([`open_gpu`]) while the app boots and the platform
//! launches, and the window it shows the app in attaches once both are
//! ready.

use std::rc::Rc;

use serde_json::Value as Json;
use stencil_platform::{Event, Host, WindowOptions};
use stencil_thread::{Builder, Qos};
use stencil_ui::gfx::{Gpu, GpuChoice};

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
		let gpu = options.and_then(|options| {
			// Linux: on the display server connection the window presents to
			// (GL binds its EGL display to it); Vulkan alone would not need it.
			#[cfg(target_os = "linux")]
			let gpu = match stencil_platform::gpu_display() {
				// SAFETY: the platform's connection lives for the process.
				Ok(stencil_platform::GpuDisplay::Wayland(display)) => unsafe {
					Gpu::new_on_wayland(display, options)
				},
				// SAFETY: as above.
				Ok(stencil_platform::GpuDisplay::Xcb { connection, screen }) => unsafe {
					Gpu::new_on_xcb(connection, screen, options)
				},
				Err(_) => Gpu::with_options(options),
			};
			#[cfg(not(target_os = "linux"))]
			let gpu = Gpu::with_options(options);
			gpu.map_err(|err| err.to_string())
		});
		crate::perf::launch_mark("gpu");
		// The renderer's pipelines compile here, beside the boot, instead of
		// on the main thread as the window attaches.
		if let Ok(gpu) = &gpu {
			gpu.warm();
		}
		gpu
	})
}

/// Starts the app's main window, delivering the launch's open requests
/// `opens` once it attached; never returns. The window waits for `gpu` only
/// when it attaches, except on Windows: a window with a material has no
/// redirection surface, which only Direct3D 12's swapchains draw in
/// ([`Gpu::direct_composition`]), so the device opens first and a window on
/// the Vulkan or OpenGL fallback goes without its material.
pub fn run<A: App>(app: Box<A>, gpu: GpuOpening, opens: Vec<Event>) -> ! {
	let options = A::window();
	#[cfg(windows)]
	let (gpu, options) = {
		let gpu = opened::<A>(gpu);
		let material = options.material.filter(|_| gpu.direct_composition());
		(gpu, WindowOptions { material, ..options })
	};
	stencil_platform::run(options.clone(), Launch::<A> {
		pending: Some((app, gpu, options, opens)),
		window:  None,
	})
}

/// The main window's GPU device until the window attaches: still opening on
/// its worker thread, joined on attach so the platform launches meanwhile.
#[cfg(not(windows))]
type Device = GpuOpening;
/// The main window's GPU device until the window attaches: open already,
/// since its backend decides the window's style ([`run`]).
#[cfg(windows)]
type Device = Gpu;

/// The device `opening` opened, waiting for it; alerts and exits the process
/// when there is none.
fn opened<A: App>(opening: GpuOpening) -> Gpu {
	let joined = tracing::debug_span!("gpu_join").entered();
	let gpu = match opening.join() {
		Ok(Ok(gpu)) => gpu,
		Ok(Err(err)) => {
			tracing::error!(app = A::NAME, error = %err, "no GPU");
			stencil_sys::console::alert(A::DISPLAY_NAME, &format!("no GPU: {err}"));
			std::process::exit(1);
		},
		Err(panic) => std::panic::resume_unwind(panic),
	};
	drop(joined);
	crate::perf::launch_mark("gpu_joined");
	gpu
}

/// The main window before and after it attaches: until then the booted
/// app, its GPU device, the window's options and the launch's open
/// requests; from then on the [`DocWindow`] every callback goes to (the
/// platform drops events and resizes before attaching).
struct Launch<A: App> {
	/// What the window is built from once it attaches.
	pending: Option<(Box<A>, Device, WindowOptions, Vec<Event>)>,
	/// The window, once attached.
	window:  Option<DocWindow<A>>,
}

impl<A: App> stencil_platform::App for Launch<A> {
	fn attached(&mut self, host: &mut Host) {
		let Some((app, gpu, options, opens)) = self.pending.take() else {
			return;
		};
		#[cfg(not(windows))]
		let gpu = opened::<A>(gpu);
		tracing::info!(app = A::NAME, "window opening");
		let _span = tracing::debug_span!("window_attach").entered();
		self
			.window
			.insert(DocWindow::app(Rc::new(gpu), app, &options).opening(opens))
			.attached(host);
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
