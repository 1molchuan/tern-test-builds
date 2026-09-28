//! Runs a `stencil-ui` document in a `stencil-platform` window.
//!
//! [`DocWindow`] is the generic windowed driver: it owns the GPU surface and
//! renderer, translates platform events into document input ([`translate`]),
//! drags the window from `-webkit-app-region: drag` areas, pushes cursor,
//! tooltip, text caret and copied text back to the host ([`HostSync`]) and
//! paces frames on the host's display clock. The app is any [`Doc`]: a
//! struct owning its `Ui<Self>` plus whatever host-side effects its handlers
//! queue.
//!
//! ```ignore
//! let gpu = Rc::new(Gpu::new()?);
//! let options = WindowOptions { chrome: Chrome::None, ..WindowOptions::default() };
//! stencil_platform::run(options.clone(), DocWindow::new(gpu, MyDoc::new(), &options))
//! ```
//!
//! `stencil-app` keeps its own driver (perf capture, the live control
//! channel, frozen timelines) but shares the conversions and [`HostSync`].

mod convert;

use std::rc::Rc;

pub use convert::{cursor, edit_command, key, modifiers, scroll_phase, translate};
use stencil_platform::{
	self as platform, App, EditCommand, Event, FrameTime, Host, MouseButton, Size, WindowOptions,
};
use stencil_ui::{
	HasUi, InputEvent, PointerButton, Ui,
	gfx::{self, Gpu, Renderer, Surface},
	input::InputState,
	paint,
};

/// An app shown in a [`DocWindow`]: its document plus host-side behavior.
///
/// Every hook has a no-op default; handlers mutate the app and queue
/// host effects (show another window, quit) that [`Doc::sync`] applies.
pub trait Doc: HasUi {
	/// The window exists (host services are available, other windows can be
	/// opened). Called once, before the first frame.
	fn attached(&mut self, _host: &mut Host) {}

	/// Advances app logic to `now_ms` (host clock, ms since attach) before the
	/// document updates. Returns whether the app needs another frame.
	fn tick(&mut self, _now_ms: f64) -> bool {
		false
	}

	/// A window or environment event, before it reaches the document
	/// (`WindowMoved`, `Appearance`, …). Return `true` to consume it.
	fn host_event(&mut self, _host: &mut Host, _event: &Event) -> bool {
		false
	}

	/// [`platform::Proxy::wake`] arrived (another window or a worker thread).
	fn wake(&mut self, _host: &mut Host) {}

	/// Applies host effects queued by handlers. Runs after every event, wake
	/// and frame.
	fn sync(&mut self, _host: &mut Host) {}
}

/// Host-side state last pushed from a document, to skip redundant calls.
#[derive(Debug, Default)]
pub struct HostSync {
	/// Cursor shape.
	cursor:  Option<platform::Cursor>,
	/// Tooltip text.
	tooltip: Option<String>,
	/// Focused field caret (CSS px).
	caret:   Option<[f32; 4]>,
}

impl HostSync {
	/// Pushes the document's cursor (when `cursor` is set; drivers skip it for
	/// injected pointer events), tooltip, text-input caret and copied text to
	/// the host.
	pub fn push(&mut self, host: &mut Host, input: &mut InputState, cursor: bool) {
		let shape = convert::cursor(input.cursor);
		if cursor && self.cursor != Some(shape) {
			self.cursor = Some(shape);
			host.set_cursor(shape);
		}
		if self.tooltip != input.tooltip {
			self.tooltip.clone_from(&input.tooltip);
			host.set_tooltip(input.tooltip.as_deref());
		}
		if self.caret != input.caret {
			self.caret = input.caret;
			let rect = input.caret.map(|[x, y, w, h]| platform::Rect {
				x:      f64::from(x),
				y:      f64::from(y),
				width:  f64::from(w),
				height: f64::from(h),
			});
			host.set_text_input(rect);
		}
		if let Some(text) = input.copied.take() {
			host.set_clipboard_text(&text);
		}
	}
}

/// A platform window showing a [`Doc`].
pub struct DocWindow<D: Doc> {
	/// GPU device, shared by every window of the process.
	gpu:         Rc<Gpu>,
	/// This window's renderer.
	renderer:    Renderer,
	/// Swapchain on the window (from [`App::attached`] on).
	surface:     Option<Surface>,
	/// The app.
	doc:         D,
	/// The window shows the desktop (vibrancy) through transparent pixels.
	transparent: bool,
	/// Host clock (s) at attach; document time is ms since then.
	start:       f64,
	/// Document time (ms) of the last frame, kept monotonic.
	now:         f64,
	/// Host state last pushed.
	synced:      HostSync,
}

impl<D: Doc> DocWindow<D> {
	/// Wraps `doc` for a window opened with `options` (a `material` makes the
	/// swapchain transparent).
	pub fn new(gpu: Rc<Gpu>, doc: D, options: &WindowOptions) -> Self {
		let renderer = Renderer::new(&gpu);
		Self {
			gpu,
			renderer,
			surface: None,
			doc,
			transparent: options.material.is_some(),
			start: 0.0,
			now: 0.0,
			synced: HostSync::default(),
		}
	}

	/// The document's clear color: its canvas background, over white in
	/// opaque windows.
	fn clear_color(&mut self) -> gfx::Color {
		let c = paint::canvas_color(self.doc.ui());
		if self.transparent {
			return c;
		}
		let over_white = |v: f32| v * c.a + (1.0 - c.a);
		gfx::Color::new(over_white(c.r), over_white(c.g), over_white(c.b), 1.0)
	}

	/// Brings the document clock to the host's current time before handlers
	/// run, so animations and timers they start begin now rather than at the
	/// (possibly long past) last frame, like the DOM's `document.timeline`.
	fn catch_up(&mut self, host: &Host) {
		self.now = ((host.now() - self.start) * 1000.0).max(self.now);
		self.doc.ui().now = self.now;
	}

	/// Feeds one input event to the document.
	fn dispatch(&mut self, event: InputEvent) -> bool {
		Ui::handle_input(&mut self.doc, D::ui, event)
	}

	/// Pushes document state and the app's queued effects to the host.
	fn sync(&mut self, host: &mut Host) {
		self.synced.push(host, &mut self.doc.ui().input, true);
		self.doc.sync(host);
	}

	/// [`App::event`] for events the document may handle.
	fn input(&mut self, host: &mut Host, event: Event) -> bool {
		if let Event::PointerDown { pos, button: MouseButton::Left, mods, .. } = event {
			let (x, y) = (pos.x as f32, pos.y as f32);
			if self.doc.ui().drag_region_at(x, y) {
				host.begin_window_drag();
				// The native drag loop swallows the mouse-up.
				let mods = modifiers(mods);
				self.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary, mods });
				return true;
			}
		}
		translate(event).is_some_and(|input| self.dispatch(input))
	}
}

impl<D: Doc> App for DocWindow<D> {
	fn attached(&mut self, host: &mut Host) {
		#[cfg(target_os = "macos")]
		// SAFETY: the host's CAMetalLayer lives until its window closes, which
		// ends this app and drops the surface first.
		let surface = unsafe { Surface::from_metal_layer(&self.gpu, host.metal_layer()) };
		#[cfg(windows)]
		// SAFETY: the host's window outlives this app, which owns the surface.
		let surface = unsafe { Surface::from_hwnd(&self.gpu, host.hwnd()) };
		#[cfg(target_arch = "wasm32")]
		let surface = Surface::from_canvas(&self.gpu, host.canvas());
		match surface {
			Ok(mut surface) => {
				if self.transparent && !surface.set_opaque(&self.gpu, false) {
					eprintln!("stencil-window: no transparent swapchain; the window stays opaque");
				}
				self.surface = Some(surface);
			},
			Err(err) => panic!("stencil-window: cannot create the window surface: {err}"),
		}
		self.start = host.now();
		self.doc.ui().set_reduced_motion(host.reduce_motion());
		self.doc.attached(host);
		host.request_frame();
	}

	#[cfg_attr(
		not(target_os = "macos"),
		expect(unused_variables, reason = "live-resize presentation is macOS-only")
	)]
	fn resized(&mut self, host: &mut Host, size: Size, scale: f64) {
		self
			.doc
			.ui()
			.set_viewport(size.width as f32, size.height as f32, scale as f32);
		if let Some(surface) = &mut self.surface {
			let px = |v: f64| (v * scale).round() as u32;
			surface.configure(&self.gpu, px(size.width), px(size.height));
			#[cfg(target_os = "macos")]
			surface.set_present_with_transaction(host.live_resizing());
		}
	}

	fn frame(&mut self, host: &mut Host, time: FrameTime) {
		self.now = ((time.target - self.start) * 1000.0).max(self.now);
		let ticking = self.doc.tick(self.now);
		let animating = self.doc.ui().update(self.now);
		stencil_ui::run_callbacks(&mut self.doc);
		self.doc.ui().flush();
		let hovered = Ui::update_hover(&mut self.doc, D::ui);
		let clear = self.clear_color();
		if let Some(surface) = &mut self.surface {
			let ui = self.doc.ui();
			let scale = ui.scale;
			let (scene, mut glyphs) = ui.frame(&self.gpu, &mut self.renderer);
			if let Err(err) =
				self
					.renderer
					.render(&self.gpu, surface, scene, &mut glyphs, scale, clear)
			{
				eprintln!("stencil-window: frame skipped: {err}");
			}
		}
		self.sync(host);
		if ticking || animating || hovered {
			host.request_frame();
		} else if let Some(due) = self.doc.ui().next_timer_due() {
			host.request_frame_after(((due - self.now) / 1000.0).max(0.0));
		}
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		self.catch_up(host);
		let handled = match event {
			Event::ReduceMotion(on) => {
				self.doc.ui().set_reduced_motion(on);
				false
			},
			ref other if self.doc.host_event(host, other) => true,
			Event::Command(EditCommand::Paste) => host
				.clipboard_text()
				.is_some_and(|text| self.dispatch(InputEvent::Paste(text))),
			other => self.input(host, other),
		};
		self.sync(host);
		host.request_frame();
		handled
	}

	fn wake(&mut self, host: &mut Host) {
		self.catch_up(host);
		self.doc.wake(host);
		self.sync(host);
		host.request_frame();
	}
}
