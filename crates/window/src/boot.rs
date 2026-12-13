//! The app's main window launch ([`run`]): its GPU device opens on a
//! thread of its own ([`open_gpu`]) while the app boots and the platform
//! launches, and the window it shows the app in opens once both are
//! ready, without blocking a platform callback. On Linux the device must also
//! present to that window: where it cannot, the device of the other graphics
//! API (Vulkan or OpenGL) opens on the worker instead.

use std::{rc::Rc, sync::Arc, thread::JoinHandle};

use parking_lot::Mutex;
use serde_json::Value as Json;
use stencil_platform::{App as _, Event, Host, Proxy, WindowOptions};
use stencil_thread::{Builder, Qos};
use stencil_ui::gfx::{Gpu, GpuOptions};

use crate::{App, Doc, DocWindow};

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

/// The GPU device opening on a thread of its own ([`open_gpu`]).
pub struct GpuOpening {
	/// The thread: the device, or its error as text.
	thread:  JoinHandle<Result<Gpu, String>>,
	/// The app's GPU settings if the first API cannot present to the window.
	#[cfg(target_os = "linux")]
	options: fn() -> GpuOptions,
	/// Who the thread wakes as it ends.
	waker:   Arc<Mutex<Waker>>,
}

/// Who [`GpuOpening`]'s thread wakes as it ends.
enum Waker {
	/// Nobody yet.
	Nobody,
	/// The window the platform attached before the device was ready.
	Window(Proxy),
	/// The thread ended or is ending: joining it no longer waits for the
	/// device.
	Ended,
}

/// Marks [`GpuOpening`]'s thread ended and wakes the window waiting for it,
/// as the thread returns or unwinds.
struct EndsOpening(Arc<Mutex<Waker>>);

impl Drop for EndsOpening {
	fn drop(&mut self) {
		let waker = std::mem::replace(&mut *self.0.lock(), Waker::Ended);
		if let Waker::Window(proxy) = waker {
			proxy.wake();
		}
	}
}

impl GpuOpening {
	/// Wakes the window `proxy` wakes once the device is ready; `false`
	/// when it already is.
	fn wake_when_ready(&self, proxy: Proxy) -> bool {
		let mut waker = self.waker.lock();
		if matches!(*waker, Waker::Ended) {
			return false;
		}
		*waker = Waker::Window(proxy);
		true
	}

	/// Whether the device is ready: joining the thread no longer waits for
	/// it.
	fn ready(&self) -> bool {
		matches!(*self.waker.lock(), Waker::Ended)
	}
}

/// Starts opening the GPU device `app` asks for ([`App::gpu_options`],
/// called on that thread, under the GPU environment variables:
/// [`crate::gpu_options`]) on a thread of its own, so it overlaps the app's
/// boot and the platform's launch instead of preceding them. The first frame
/// waits for it, so the thread runs in [`Qos::Interactive`].
///
/// # Errors
/// The thread could not be spawned.
pub fn open_gpu(app: fn() -> GpuOptions) -> std::io::Result<GpuOpening> {
	open_selected_gpu(app, |options| options)
}

fn open_selected_gpu(
	app: fn() -> GpuOptions,
	select: impl FnOnce(GpuOptions) -> GpuOptions + Send + 'static,
) -> std::io::Result<GpuOpening> {
	let waker = Arc::new(Mutex::new(Waker::Nobody));
	let ends = EndsOpening(Arc::clone(&waker));
	let thread = Builder::new("stencil-gpu-open", Qos::Interactive).spawn(move || {
		let _ends = ends;
		let _span = tracing::debug_span!("gpu_open").entered();
		let options = crate::gpu_options(app()).map_err(|err| err.to_string());
		let gpu = options.and_then(|options| open(select(options)).map_err(|err| err.to_string()));
		crate::perf::launch_mark("gpu");
		// The renderer's pipelines compile here, beside the boot, instead of
		// on the main thread as the window attaches.
		if let Ok(gpu) = &gpu {
			gpu.warm();
		}
		gpu
	})?;
	Ok(GpuOpening {
		thread,
		waker,
		#[cfg(target_os = "linux")]
		options: app,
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

/// Starts the app's main window, delivering the launch's open requests
/// `opens` once it attached; never returns. The window waits for `gpu` only
/// when it attaches, so the platform launches while the device opens.
pub fn run<A: App>(app: Box<A>, gpu: GpuOpening, opens: Vec<Event>) -> ! {
	run_window(A::NAME, Some(A::DISPLAY_NAME), A::window(), gpu, move |gpu, options| {
		DocWindow::app(gpu, app, options).opening(opens)
	})
}

/// Runs a standalone desktop process with an extension's document as its
/// root window, using the same GPU opening and platform callbacks as an app.
///
/// # Errors
/// The GPU-opening thread could not start.
#[cfg(desktop)]
pub fn run_child<D: Doc>(
	name: &'static str,
	doc: D,
	extensions: crate::Extensions<D>,
	options: WindowOptions,
	gpu: fn() -> GpuOptions,
) -> std::io::Result<std::convert::Infallible> {
	let gpu = open_gpu(gpu)?;
	run_window(name, None, options, gpu, move |gpu, options| {
		DocWindow::new(gpu, Box::new(doc), extensions, options).named(name)
	})
}

fn run_window<D: Doc, F: FnOnce(Rc<Gpu>, &WindowOptions) -> DocWindow<D> + 'static>(
	name: &'static str,
	display: Option<&'static str>,
	options: WindowOptions,
	gpu: GpuOpening,
	build: F,
) -> ! {
	crate::i18n::init_system_locale();
	let options = crate::window::shown(&options);
	// A pending Launch can queue platform events but cannot answer AppKit's
	// synchronous key equivalent and text input queries. Don't make its view
	// key until the real client is attached.
	#[cfg(target_os = "macos")]
	let show_when_ready = options.visible && !gpu.ready();
	#[cfg(target_os = "macos")]
	let platform = WindowOptions { visible: options.visible && !show_when_ready, ..options.clone() };
	#[cfg(not(target_os = "macos"))]
	let platform = options.clone();
	stencil_platform::run(platform, Launch {
		name,
		display,
		pending: Some((build, gpu, options)),
		#[cfg(target_os = "macos")]
		show_when_ready,
		#[cfg(target_os = "linux")]
		first_device: None,
		waited: Vec::new(),
		window: None,
	})
}

/// Takes the device result after the opening worker signaled completion.
fn opened(opening: GpuOpening) -> Result<Gpu, String> {
	let joined = tracing::debug_span!("gpu_join").entered();
	let gpu = match opening.thread.join() {
		Ok(result) => result,
		Err(panic) => std::panic::resume_unwind(panic),
	};
	drop(joined);
	crate::perf::launch_mark("gpu_joined");
	gpu
}

/// The main window before and after it opens: until then the booted app,
/// its GPU device (still opening on its worker thread, joined as the window
/// opens), the window's options and the launch's open requests; from then on
/// the [`DocWindow`] every callback goes to (the platform drops events and
/// resizes before attaching, and a window waiting for its device keeps the
/// events until the device is ready).
struct Launch<D: Doc, F> {
	/// The process's window role and its label for launch failures.
	name:            &'static str,
	display:         Option<&'static str>,
	/// What the window is built from once it opens.
	pending:         Option<(F, GpuOpening, WindowOptions)>,
	/// Initial activation held back while the device opens.
	#[cfg(target_os = "macos")]
	show_when_ready: bool,
	/// A device that opened but could not present; retained until its
	/// alternative opens, so failure takes the original window refusal path.
	#[cfg(target_os = "linux")]
	first_device:    Option<Gpu>,
	/// Events that came while the attached window waited for its device,
	/// delivered once it opens.
	waited:          Vec<Event>,
	/// The window, once open.
	window:          Option<DocWindow<D>>,
}

impl<D: Doc, F> Drop for Launch<D, F> {
	fn drop(&mut self) {
		if let Some((_, gpu, _)) = &self.pending {
			let mut wake = gpu.waker.lock();
			if matches!(*wake, Waker::Window(_)) {
				*wake = Waker::Nobody;
			}
		}
	}
}

impl<D: Doc, F: FnOnce(Rc<Gpu>, &WindowOptions) -> DocWindow<D>> Launch<D, F> {
	/// Opens the window on `host` with the device, waiting for it if need be.
	fn open(&mut self, host: &mut Host) {
		let Some((build, gpu, options)) = self.pending.take() else {
			return;
		};
		#[cfg(target_os = "linux")]
		let gpu_options = gpu.options;
		let gpu = opened(gpu);
		#[cfg(target_os = "linux")]
		let (gpu, surface) = match (self.first_device.take(), gpu) {
			(Some(first), Ok(other)) => {
				match crate::window::checked_surface(&other, host, options.translucent()) {
					Ok(surface) => (other, Some(surface)),
					Err(err) => {
						tracing::error!(error = %err, "the other graphics api cannot present either");
						(first, None)
					},
				}
			},
			(Some(first), Err(err)) => {
				tracing::error!(error = %err, "no other graphics api opens a device");
				(first, None)
			},
			(None, result) => {
				let first = self.device_or_exit(result);
				match crate::window::checked_surface(&first, host, options.translucent()) {
					Ok(surface) => (first, Some(surface)),
					Err(err) => {
						tracing::warn!(error = %err, "trying another graphics api");
						let without = Some(first.api());
						match open_selected_gpu(gpu_options, move |options| GpuOptions {
							without,
							..options
						}) {
							Ok(other) => {
								let waits = other.wake_when_ready(host.proxy());
								self.first_device = Some(first);
								self.pending = Some((build, other, options));
								if !waits {
									host.proxy().wake();
								}
								return;
							},
							Err(err) => {
								tracing::error!(error = %err, "could not start the fallback gpu worker");
								(first, None)
							},
						}
					},
				}
			},
		};
		#[cfg(not(target_os = "linux"))]
		let gpu = self.device_or_exit(gpu);
		tracing::info!(app = self.name, "window opening");
		let _span = tracing::debug_span!("window_attach").entered();
		let window = build(Rc::new(gpu), &options);
		#[cfg(target_os = "linux")]
		let window = match surface {
			Some(surface) => window.presenting(surface),
			None => window,
		};
		let window = self.window.insert(window);
		window.attached(host);
		#[cfg(target_os = "macos")]
		if self.show_when_ready {
			host.window().show(true);
		}
	}

	fn device_or_exit(&self, result: Result<Gpu, String>) -> Gpu {
		result.unwrap_or_else(|err| {
			tracing::error!(app = self.name, error = %err, "no GPU");
			let message = stencil_i18n::tr!("gpu.unavailable", error = err,);
			if let Some(display) = self.display {
				stencil_sys::console::alert(display, &message);
			} else {
				stencil_trace::errln!("{}: {message}", self.name);
			}
			std::process::exit(1);
		})
	}
}

impl<D: Doc, F: FnOnce(Rc<Gpu>, &WindowOptions) -> DocWindow<D> + 'static> stencil_platform::App
	for Launch<D, F>
{
	fn attached(&mut self, host: &mut Host) {
		if self
			.pending
			.as_ref()
			.is_some_and(|(_, gpu, ..)| gpu.wake_when_ready(host.proxy()))
		{
			tracing::info!(app = self.name, "window waiting for the gpu device");
			return;
		}
		self.open(host);
	}

	fn resized(&mut self, host: &mut Host, size: stencil_platform::Size, scale: f64) {
		if let Some(window) = &mut self.window {
			window.resized(host, size, scale);
		}
	}

	fn frame(&mut self, host: &mut Host, time: stencil_platform::FrameTime) {
		// A window waiting for its device shows the view's background.
		if let Some(window) = &mut self.window {
			window.frame(host, time);
		}
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		if let Some(window) = &mut self.window {
			return window.event(host, event);
		}
		self.waited.push(event);
		true
	}

	fn wake(&mut self, host: &mut Host) {
		if let Some(window) = &mut self.window {
			window.wake(host);
			return;
		}
		if !self
			.pending
			.as_ref()
			.is_some_and(|(_, gpu, ..)| gpu.ready())
		{
			return;
		}
		self.open(host);
		let Some(window) = self.window.as_mut() else {
			return;
		};
		// The platform reported the view's size while there was no window.
		let size = host.size();
		if !size.is_empty() {
			window.resized(host, size, host.scale());
		}
		for event in std::mem::take(&mut self.waited) {
			let close = matches!(event, Event::CloseRequested);
			if !window.event(host, event) && close {
				host.close();
				return;
			}
		}
		host.request_frame();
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
