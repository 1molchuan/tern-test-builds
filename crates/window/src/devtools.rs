//! The devtools window ([`stencil_devtools`]) on this runtime: its
//! [`Doc`] hooks and window options, and the inspected window's side of it.
//!
//! The drivers hold the agent ([`stencil_devtools::Inspector`]) and lend it
//! the inspected document through a [`Target`]: the headless session as
//! `session.rs`'s `SessionTarget`, a [`DocWindow`] as [`WindowTarget`]
//! here. A window opens its devtools with ⌥⌘I (Ctrl+Shift+I off macOS) or
//! F12, unless its app binds the toggle itself
//! ([`Doc::devtools_shortcut`], [`crate::System::toggle_devtools`]: Tern's
//! keymap, so it can be rebound or unbound), and with the `devtools
//! [open|close]` control command, as a second window
//! named [`NAME`] (so `target devtools` drives it); it serves the agent
//! after every update of its document and on every wake, lets it see input
//! before the document does, and feeds it every drawn frame's timing. The
//! devtools close with the same keys, their own close button, or the
//! inspected window: the agent first undoes what it changed in the
//! document, then the devtools window closes itself.
//!
//! The devtools open on macOS, Linux and Windows. The iOS host cannot open
//! a second window (`Host::open_window`), so there they do not open (the
//! shortcut logs why, `devtools` fails with it). Headless sessions have
//! them everywhere.

use serde_json::Value as Json;
use stencil_devtools::{Clock, Devtools, Effect, FrameStats, Inspector, Media, Target};
use stencil_platform::{Event, Host, Key, Size, WindowOptions};
use stencil_thread::Wake;
use stencil_ui::{Document, EventKind, InputEvent, NodeId, Ui};

use crate::{Doc, DocWindow, menus::no_menus_json, perf, system::no_system_json};

/// The `target` name of a devtools document.
pub const NAME: &str = "devtools";

/// The devtools window: `title`, beside the inspected window, its
/// traffic lights in the toolbar.
pub fn options(title: String) -> WindowOptions {
	WindowOptions {
		title,
		size: Size { width: 1180.0, height: 780.0 },
		min_size: Size { width: 640.0, height: 360.0 },
		titlebar_height: 32.0,
		traffic_lights_x: 10.0,
		..WindowOptions::default()
	}
}

/// The root attribute remembering the title last pushed to the devtools
/// window (the host has no getter, and setting an unchanged title still
/// costs a window server round trip).
const TITLE_ATTR: &str = "data-window-title";

impl Doc for Devtools {
	fn waker(&mut self, wake: Wake) {
		self.set_waker(wake);
	}

	fn refresh(&mut self) {
		Self::refresh(self);
	}

	fn tick(&mut self, now_ms: f64) -> bool {
		Self::tick(self, now_ms)
	}

	fn appearance(&mut self, dark: bool) {
		Self::appearance(self, dark);
	}

	/// The close button closes the devtools through the link: the
	/// inspected window detaches the agent, and [`Doc::sync`] closes this
	/// window.
	fn host_event(&mut self, _host: &mut Host, event: &Event) -> bool {
		if matches!(event, Event::CloseRequested) {
			self.close();
			return true;
		}
		false
	}

	fn sync(&mut self, host: &mut Host) {
		for effect in self.take_effects() {
			let failed = match &effect {
				Effect::Reveal(path) => host.reveal_path(path),
				Effect::Open(url) => host.open_url(url),
			};
			if let Err(err) = failed {
				tracing::warn!(?effect, %err, "devtools request failed");
			}
		}
		if self.closed() {
			host.close();
			return;
		}
		let title = self.title();
		let ui = &mut self.ui;
		let root = ui.root();
		let pushed = ui
			.attr(root, TITLE_ATTR)
			.and_then(|v| v.text())
			.is_some_and(|v| v == title);
		if !pushed {
			host.set_title(&title);
			ui.set_attr(root, TITLE_ATTR, title);
		}
	}
}

/// `kVK_F12`: the code F12 arrives with on every host.
const F12: u16 = 111;

/// Whether `event` is the devtools shortcut, ⌥⌘I (Ctrl+Shift+I off
/// macOS) or F12: `Some(true)` for a press that toggles them, `Some(false)`
/// for its repeats and its release (swallowed too), `None` for anything
/// else.
pub(crate) fn toggle_key(event: &Event) -> Option<bool> {
	let Event::Key { key, code, unshifted, mods, repeat, down, .. } = event else {
		return None;
	};
	// The I key by what the layout types, or by position where it types no
	// Latin letter.
	let letter_i = match unshifted {
		Some(c) if c.is_ascii() => c.eq_ignore_ascii_case(&'i'),
		_ => code.is_some() && *code == stencil_platform::us_physical(Key::Char('i')).0,
	};
	#[cfg(target_os = "macos")]
	let chord = mods.cmd && mods.alt && !mods.shift && !mods.ctrl;
	// `cmd` is Ctrl off macOS.
	#[cfg(not(target_os = "macos"))]
	let chord = mods.cmd && mods.shift && !mods.alt && !mods.ctrl;
	let bare = !(mods.cmd || mods.alt || mods.shift || mods.ctrl);
	let f12 = bare && (*key == Key::Other(F12) || *code == Some(F12));
	((chord && letter_i) || f12).then_some(*down && !*repeat)
}

/// A drawn frame's timing as the devtools' Performance panel takes it:
/// `sample` with the GPU time that came in with it, the input events and
/// wakes since the previous frame, at app time `at` ([`Target::now`]).
pub(crate) fn frame_stats(
	sample: &perf::Sample,
	gpu: Option<f64>,
	(events, wakes): (u32, u32),
	at: f64,
) -> FrameStats {
	let gfx = &sample.gfx;
	FrameStats {
		at,
		input: sample.input,
		tick: sample.tick,
		update: sample.update,
		style: sample.style,
		layout: sample.layout,
		paint: sample.paint,
		render: gfx.acquire_ms + gfx.plan_ms + gfx.fragments_ms + gfx.encode_ms + gfx.present_ms,
		gpu,
		thread: sample.thread,
		restyled: sample.restyled,
		laid_out: sample.laid_out,
		emitted: sample.emitted,
		flushes: sample.flushes,
		events,
		wakes,
		animated: sample.why.anim,
		ticked: sample.why.tick,
	}
}

/// Open devtools: the agent and the devtools window. Dropping it closes
/// the window (the inspected window closing does).
pub(crate) struct Attached {
	/// The agent.
	inspector: Inspector,
	/// The devtools window.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	window:    stencil_platform::Window,
}

impl Drop for Attached {
	fn drop(&mut self) {
		self.inspector.close();
	}
}

/// A window's devtools.
#[derive(Default)]
pub(crate) enum State {
	/// None open.
	#[default]
	Closed,
	/// Open.
	Open(Box<Attached>),
	/// Open, the agent busy with the document (serving, intercepting,
	/// detaching): input and commands that run meanwhile neither open
	/// another nor close these.
	Lent,
}

impl<D: Doc> DocWindow<D> {
	/// ⌥⌘I / F12 / [`crate::System::toggle_devtools`]: opens the devtools on
	/// this window, or closes them.
	pub(crate) fn toggle_devtools(&mut self, host: &mut Host) {
		match self.devtools {
			State::Open(_) => self.close_devtools(host),
			State::Closed => {
				if let Err(error) = self.open_devtools(host) {
					tracing::warn!(%error, "devtools");
				}
			},
			State::Lent => {},
		}
	}

	/// Opens the devtools on this window as the window [`NAME`], or brings
	/// them to the front.
	///
	/// # Errors
	/// The host has no devtools window (see the [module docs](self)), or the
	/// agent is busy.
	#[cfg_attr(
		not(any(target_os = "macos", target_os = "linux", windows)),
		expect(
			clippy::unused_self,
			clippy::needless_pass_by_ref_mut,
			reason = "this host opens no devtools window"
		)
	)]
	pub(crate) fn open_devtools(&mut self, host: &mut Host) -> Result<(), String> {
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		match &self.devtools {
			State::Open(attached) => {
				attached.window.show(true);
				Ok(())
			},
			State::Lent => Err("devtools: busy inspecting".to_owned()),
			State::Closed => {
				let (mut inspector, front) = Inspector::open(&self.title);
				let proxy = host.proxy();
				inspector.set_waker(Wake::new(move || proxy.wake()));
				let options = options(front.title());
				let window = crate::window::open(host, front, &options, NAME);
				self.devtools = State::Open(Box::new(Attached { inspector, window }));
				host.request_frame();
				Ok(())
			},
		}
		#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
		{
			let _ = host;
			Err("devtools: this host has no devtools window".to_owned())
		}
	}

	/// Closes the devtools, the agent first undoing what it changed in the
	/// document.
	pub(crate) fn close_devtools(&mut self, host: &mut Host) {
		// Busy (`Lent`): input or a command run by the agent itself asked;
		// they stay open.
		let mut attached = match std::mem::replace(&mut self.devtools, State::Lent) {
			State::Open(attached) => attached,
			other => {
				self.devtools = other;
				return;
			},
		};
		attached
			.inspector
			.detach(&mut WindowTarget::new(self, host));
		self.devtools = State::Closed;
		// Dropping it closes the window.
		drop(attached);
		host.request_frame();
	}

	/// Lets the agent apply the devtools' requests and republish (after the
	/// document's update, or on a wake), or detaches it once the devtools
	/// closed. Returns whether the document changed meanwhile (the frame
	/// then updates it again before painting).
	pub(crate) fn serve_devtools(&mut self, host: &mut Host) -> bool {
		let State::Open(attached) = &self.devtools else {
			return false;
		};
		if attached.inspector.closed() {
			self.close_devtools(host);
			return true;
		}
		let State::Open(mut attached) = std::mem::replace(&mut self.devtools, State::Lent) else {
			return false;
		};
		let generation = self.doc.ui().generation();
		let again = attached.inspector.serve(&mut WindowTarget::new(self, host));
		self.devtools = State::Open(attached);
		if let Some(ms) = again {
			host.request_frame_after(ms.max(0.0) / 1000.0);
		}
		self.doc.ui().generation() != generation
	}

	/// Shows `event`, about to reach the document, to the agent first:
	/// whether it took it (picking).
	pub(crate) fn intercept_devtools(&mut self, host: &mut Host, event: &InputEvent) -> bool {
		if !matches!(self.devtools, State::Open(_)) {
			return false;
		}
		let State::Open(mut attached) = std::mem::replace(&mut self.devtools, State::Lent) else {
			return false;
		};
		let swallowed = attached
			.inspector
			.intercept(&mut WindowTarget::new(self, host), event);
		self.devtools = State::Open(attached);
		if swallowed {
			host.request_frame();
		}
		swallowed
	}

	/// Hands a drawn frame's timing to the agent (Performance).
	pub(crate) fn devtools_frame(&mut self, sample: &perf::Sample, gpu: Option<f64>) {
		if let State::Open(attached) = &mut self.devtools {
			let stats = frame_stats(sample, gpu, self.perf.pending(), self.now);
			attached.inspector.frame(&stats);
		}
	}
}

/// A [`DocWindow`]'s document and the app around it as the devtools' agent
/// reaches them.
pub(crate) struct WindowTarget<'a, D: Doc> {
	/// The window (its devtools lent out while this lives).
	window:   &'a mut DocWindow<D>,
	/// Its host.
	host:     &'a mut Host,
	/// The viewport when this was made: width, height (CSS px), scale.
	viewport: [f32; 3],
}

impl<'a, D: Doc> WindowTarget<'a, D> {
	/// Lends `window` and its `host` to the agent.
	pub(crate) fn new(window: &'a mut DocWindow<D>, host: &'a mut Host) -> Self {
		let ui = window.doc.ui();
		let viewport = [ui.viewport[0], ui.viewport[1], ui.scale];
		Self { window, host, viewport }
	}
}

impl<D: Doc> Target for WindowTarget<'_, D> {
	fn document(&mut self) -> &mut Document {
		self.window.doc.ui()
	}

	fn title(&self) -> String {
		self.window.title.clone()
	}

	fn now(&self) -> f64 {
		self.window.now
	}

	fn listeners(&mut self, node: NodeId) -> Vec<(EventKind, bool)> {
		self.window.doc.ui().listeners(node)
	}

	fn remove_listeners(&mut self, node: NodeId, kind: EventKind) {
		self.window.doc.ui().off(node, kind);
	}

	fn input(&mut self, event: InputEvent) -> bool {
		self.host.request_frame();
		self.window.dispatch(event)
	}

	fn click(&mut self, node: NodeId) -> bool {
		self.host.request_frame();
		Ui::click(&mut self.window.doc, D::ui, node)
	}

	fn state(&mut self) -> Json {
		self.window.app_state()
	}

	fn menus(&mut self) -> Json {
		self
			.window
			.doc
			.menus()
			.map_or_else(no_menus_json, |menus| menus.json())
	}

	fn system(&mut self) -> Json {
		self
			.window
			.doc
			.system()
			.map_or_else(no_system_json, |system| system.json())
	}

	fn emulate(&mut self, media: &Media) {
		let was = std::mem::replace(&mut self.window.emulated, *media);
		self.window.sync_media();
		if was.focused != media.focused {
			let focused = media.focused.unwrap_or(self.window.settings.focused);
			self.window.dispatch(InputEvent::WindowFocus(focused));
		}
		self.host.request_frame();
	}

	fn viewport(&self) -> [f32; 3] {
		self.viewport
	}

	fn set_viewport(&mut self, width: f32, height: f32, _scale: Option<f32>) {
		self.viewport[..2].copy_from_slice(&[width, height]);
		let size = Size { width: f64::from(width), height: f64::from(height) };
		self.host.set_content_size(size);
	}

	fn clock(&mut self, clock: Clock) {
		let window = &mut *self.window;
		let now = window.now;
		match clock {
			Clock::Run { rate } => {
				window.timeline.thaw(now);
				window.timeline.set_rate(now, rate);
			},
			Clock::Freeze => window.timeline.freeze(now),
			Clock::MotionAt(ms) => {
				window.timeline.freeze(now);
				window.doc.ui().seek_animations(ms);
			},
		}
		self.host.request_frame();
	}

	fn run(&mut self, command: &str) -> Result<Json, String> {
		self.window.run_for_devtools(self.host, command)
	}

	fn copy(&mut self, text: &str) {
		self.host.set_clipboard_text(text);
	}

	fn gpu_memory(&mut self, largest: usize) -> Option<stencil_devtools::GpuMemory> {
		Some(stencil_devtools::GpuMemory {
			renderer: self.window.renderer.memory(largest),
			device:   self.window.gpu.allocated(),
		})
	}
}

#[cfg(test)]
mod tests {
	use stencil_platform::{Event, Key, Modifiers};

	use super::{F12, toggle_key};

	/// A key event: `key` with `mods`, down or up, maybe repeating.
	fn press(key: Key, unshifted: Option<char>, mods: Modifiers, down: bool, repeat: bool) -> Event {
		let code = matches!(key, Key::Other(_)).then_some(F12);
		Event::Key { key, code, unshifted, chars: String::new(), mods, repeat, down }
	}

	#[test]
	fn f12_and_the_chord_toggle_once_per_press_and_nothing_else_does() {
		let none = Modifiers::default();
		let f12 = Key::Other(F12);
		assert_eq!(toggle_key(&press(f12, None, none, true, false)), Some(true));
		assert_eq!(toggle_key(&press(f12, None, none, true, true)), Some(false), "a repeat");
		assert_eq!(toggle_key(&press(f12, None, none, false, false)), Some(false), "the release");
		let shift = Modifiers { shift: true, ..none };
		assert_eq!(toggle_key(&press(f12, None, shift, true, false)), None, "⇧F12 is the app's");
		#[cfg(target_os = "macos")]
		let chord = Modifiers { cmd: true, alt: true, ..none };
		#[cfg(not(target_os = "macos"))]
		let chord = Modifiers { cmd: true, shift: true, ..none };
		let i = Key::Char('i');
		assert_eq!(toggle_key(&press(i, Some('i'), chord, true, false)), Some(true));
		let cmd = Modifiers { cmd: true, ..none };
		assert_eq!(toggle_key(&press(i, Some('i'), cmd, true, false)), None, "⌘I is the app's");
	}
}
