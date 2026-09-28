//! [`Host`]: the app's handle to the canvas and host services in the browser.

use std::rc::{Rc, Weak};

use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::HtmlCanvasElement;

use super::shared::Shared;
use crate::{Cursor, Rect, Size};

/// Handle passed to every [`App`](crate::App) callback: the canvas and host
/// services.
///
/// Frame scheduling, cursor, text input, clipboard, tooltips and system
/// settings work as on macOS; window-chrome services have no web meaning and
/// are documented no-ops.
pub struct Host {
	/// State shared with the DOM listeners.
	shared: Rc<Shared>,
}

impl Host {
	/// Wraps the mounted canvas's state.
	pub(super) const fn new(shared: Rc<Shared>) -> Self {
		Self { shared }
	}

	/// The canvas the app renders into, for `Surface::from_canvas`.
	pub fn canvas(&self) -> HtmlCanvasElement {
		self.shared.canvas.clone()
	}

	/// Current canvas size in points (CSS px).
	pub fn size(&self) -> Size {
		self.shared.size()
	}

	/// Device pixels per point (`devicePixelRatio`).
	pub fn scale(&self) -> f64 {
		self.shared.scale()
	}

	/// Current time in seconds on the `performance.now()` clock.
	pub fn now(&self) -> f64 {
		self.shared.now()
	}

	/// Requests a [`frame`](crate::App::frame) on the next animation frame.
	pub fn request_frame(&mut self) {
		self.shared.request_frame();
	}

	/// Requests a frame after `seconds` (an earlier pending request wins).
	pub fn request_frame_after(&mut self, seconds: f64) {
		self.shared.request_frame_after(seconds);
	}

	/// A handle that wakes the app ([`App::wake`](crate::App::wake)) from a
	/// later task, e.g. when a future completes.
	pub fn proxy(&self) -> Proxy {
		Proxy { shared: Rc::downgrade(&self.shared) }
	}

	/// No-op: the page lays out the canvas; size changes arrive through
	/// [`App::resized`](crate::App::resized).
	pub const fn set_content_size(&mut self, _size: Size) {}

	/// Always `false`: the browser has no live-resize mode.
	pub const fn live_resizing(&self) -> bool {
		false
	}

	/// Whether the canvas is the page's fullscreen element.
	pub fn is_fullscreen(&self) -> bool {
		self.shared.fullscreen.get()
	}

	/// Always 0: the page has no traffic lights.
	pub const fn traffic_lights_inset(&self) -> f64 {
		0.0
	}

	/// Sets the mouse cursor shown over the canvas (its CSS `cursor`).
	pub fn set_cursor(&mut self, cursor: Cursor) {
		self.shared.set_cursor(cursor);
	}

	/// No-op: the page cannot move the browser window.
	pub const fn begin_window_drag(&mut self) {}

	/// No-op: the page has no titlebar.
	pub const fn titlebar_double_click(&mut self) {}

	/// Focuses (`Some`, caret rect in view points) or blurs (`None`) text
	/// input. While focused, a hidden `<textarea>` over the caret holds
	/// keyboard focus; unconsumed key-downs arrive as
	/// [`Event::Text`](crate::Event::Text),
	/// [`Event::Preedit`](crate::Event::Preedit) and
	/// [`Event::Command`](crate::Event::Command), and the caret rect places
	/// the IME candidate window.
	pub fn set_text_input(&mut self, caret: Option<Rect>) {
		self.shared.set_text_input(caret);
	}

	/// Plain text from the last paste into the canvas (or the last
	/// [`Self::set_clipboard_text`]). The browser only exposes the system
	/// clipboard synchronously inside a paste event, so this is current while
	/// handling [`EditCommand::Paste`](crate::EditCommand::Paste) and stale
	/// (or `None`) otherwise.
	pub fn clipboard_text(&self) -> Option<String> {
		self.shared.clipboard.borrow().clone()
	}

	/// Replaces the clipboard's contents with plain text: through the copy or
	/// cut event being handled, else `navigator.clipboard.writeText` (which
	/// the browser may refuse outside a user gesture).
	pub fn set_clipboard_text(&mut self, text: &str) {
		let shared = &self.shared;
		shared.clipboard.replace(Some(text.to_owned()));
		let written = shared
			.clipboard_event
			.borrow()
			.as_ref()
			.and_then(web_sys::ClipboardEvent::clipboard_data)
			.is_some_and(|data| data.set_data("text/plain", text).is_ok());
		if written {
			shared.clipboard_wrote.set(true);
			return;
		}
		let written = shared.window.navigator().clipboard().write_text(text);
		// Awaiting settles the promise quietly when the browser refuses.
		wasm_bindgen_futures::spawn_local(async move {
			let _ = wasm_bindgen_futures::JsFuture::from(written).await;
		});
	}

	/// Sets (`Some`) or clears (`None`) the canvas's `title` tooltip.
	pub fn set_tooltip(&mut self, text: Option<&str>) {
		self.shared.set_tooltip(text);
	}

	/// The `prefers-reduced-motion: reduce` media query.
	pub fn reduce_motion(&self) -> bool {
		self.shared.reduce_motion.get()
	}

	/// The `prefers-color-scheme: dark` media query.
	pub fn dark_appearance(&self) -> bool {
		self.shared.dark.get()
	}

	/// Unmounts (like [`Mount::unmount`](crate::Mount::unmount)) after the
	/// current callback returns.
	pub fn quit(&mut self) {
		self.shared.request_quit();
	}
}

/// Wakes the app from a later task: each [`wake`](Self::wake) schedules one
/// [`App::wake`](crate::App::wake) as a microtask. Unlike the macOS proxy it
/// is not `Send`: the page has one thread.
#[derive(Clone)]
pub struct Proxy {
	/// The mounted canvas's state; gone after unmount.
	shared: Weak<Shared>,
}

impl Proxy {
	/// Schedules [`App::wake`](crate::App::wake).
	pub fn wake(&self) {
		let Some(window) = web_sys::window() else {
			return;
		};
		let shared = Weak::clone(&self.shared);
		let task = Closure::once_into_js(move || {
			if let Some(shared) = shared.upgrade() {
				shared.wake();
			}
		});
		window.queue_microtask(task.unchecked_ref());
	}
}

impl std::fmt::Debug for Proxy {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("Proxy")
	}
}
