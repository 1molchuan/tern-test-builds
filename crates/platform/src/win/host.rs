//! [`Host`]: the app's handle to the window and host services.

use std::{num::NonZeroIsize, rc::Rc};

use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{
	clipboard, clock,
	window::{Deferred, Shared, WM_WAKE},
};
use crate::{Cursor, Rect, Size};

/// Handle passed to every [`App`](crate::App) callback: the window and host
/// services (frame scheduling, cursor, text input, clipboard, tooltips,
/// window actions, system settings).
///
/// Main-thread only (it is only ever handed out on the window's thread).
pub struct Host {
	/// State shared with the window procedure.
	shared: Rc<Shared>,
}

impl Host {
	/// Wraps the window's state.
	pub(super) const fn new(shared: Rc<Shared>) -> Self {
		Self { shared }
	}

	/// The window handle (`HWND`), for `Surface::from_hwnd`. Valid for the
	/// life of the process.
	pub fn hwnd(&self) -> NonZeroIsize {
		NonZeroIsize::new(self.shared.hwnd() as isize).expect("the window exists once attached")
	}

	/// Current client-area size in points.
	pub fn size(&self) -> Size {
		self.shared.size.get()
	}

	/// Device pixels per point (the window's DPI / 96).
	pub fn scale(&self) -> f64 {
		self.shared.scale.get()
	}

	/// Current time in seconds on the `QueryPerformanceCounter` clock.
	pub fn now(&self) -> f64 {
		clock::now()
	}

	/// Requests a [`frame`](crate::App::frame) on the next display refresh.
	pub fn request_frame(&mut self) {
		self.shared.request_frame();
	}

	/// Requests a frame after `seconds` (an earlier pending request wins).
	pub fn request_frame_after(&mut self, seconds: f64) {
		self.shared.request_frame_after(seconds);
	}

	/// A handle other threads use to wake the app on the window's thread
	/// ([`App::wake`](crate::App::wake)).
	pub fn proxy(&self) -> Proxy {
		Proxy { hwnd: self.shared.hwnd() as isize }
	}

	/// Resizes the window so its client area is `size` points (restoring it
	/// first when maximized; ignored in full screen); the window reports it
	/// through [`App::resized`](crate::App::resized) after the current
	/// callback returns.
	pub fn set_content_size(&mut self, size: Size) {
		self.shared.set_content_size(size);
	}

	/// Whether the user is moving or resizing the window (the system's
	/// size/move loop).
	pub fn live_resizing(&self) -> bool {
		self.shared.live_resizing.get()
	}

	/// Whether the window is in full screen (F11).
	pub fn is_fullscreen(&self) -> bool {
		self.shared.is_fullscreen()
	}

	/// Always 0: the caption buttons sit in the native title bar, not in the
	/// app's topbar.
	pub const fn traffic_lights_inset(&self) -> f64 {
		0.0
	}

	/// Sets the mouse cursor shown over the client area.
	pub fn set_cursor(&mut self, cursor: Cursor) {
		self.shared.set_cursor(cursor);
	}

	/// Moves the window with the pointer, like dragging its title bar. Only
	/// effective while handling a left-button
	/// [`Event::PointerDown`](crate::Event::PointerDown); runs after the
	/// callback returns.
	pub fn begin_window_drag(&mut self) {
		if self.shared.pressing.get() {
			self.shared.defer(Deferred::Drag);
		}
	}

	/// Performs the title-bar double-click action (maximize or restore).
	/// Runs after the callback returns.
	pub fn titlebar_double_click(&mut self) {
		self.shared.defer(Deferred::TitlebarDoubleClick);
	}

	/// Focuses (`Some`, caret rect in view points) or blurs (`None`) text
	/// input. While focused, the IME is enabled and unconsumed key-downs
	/// arrive as [`Event::Text`](crate::Event::Text),
	/// [`Event::Preedit`](crate::Event::Preedit) and
	/// [`Event::Command`](crate::Event::Command); the caret rect places the
	/// IME candidate window.
	pub fn set_text_input(&mut self, caret: Option<Rect>) {
		self.shared.set_text_input(caret);
	}

	/// Plain text on the clipboard (`CF_UNICODETEXT`, line breaks as `\n`).
	pub fn clipboard_text(&self) -> Option<String> {
		clipboard::text(self.shared.hwnd())
	}

	/// Replaces the clipboard's contents with plain text.
	pub fn set_clipboard_text(&mut self, text: &str) {
		clipboard::set_text(self.shared.hwnd(), text);
	}

	/// Sets (`Some`) or clears (`None`) the native tooltip shown after the
	/// pointer rests over the client area, like Chrome's `title` tooltips.
	pub fn set_tooltip(&mut self, text: Option<&str>) {
		self.shared.set_tooltip(text);
	}

	/// Whether client-area animations are off (Settings → Accessibility →
	/// Visual effects → Animation effects), Chrome's
	/// `prefers-reduced-motion` on Windows.
	pub fn reduce_motion(&self) -> bool {
		self.shared.reduce_motion.get()
	}

	/// Whether apps use the dark theme (Settings → Personalization → Colors).
	pub fn dark_appearance(&self) -> bool {
		self.shared.dark.get()
	}

	/// Closes the window, ending [`run`](crate::run), after the current
	/// callback returns.
	pub fn quit(&mut self) {
		self.shared.defer(Deferred::Quit);
	}
}

/// Wakes the app on the window's thread from any thread: each
/// [`wake`](Self::wake) posts one message that delivers one
/// [`App::wake`](crate::App::wake).
#[derive(Clone)]
pub struct Proxy {
	/// The window handle (window handles are process-global).
	hwnd: isize,
}

impl Proxy {
	/// Schedules [`App::wake`](crate::App::wake) on the window's thread.
	pub fn wake(&self) {
		// SAFETY: posting to a window handle is thread-safe; after the window
		// is gone the call fails harmlessly.
		unsafe { PostMessageW(self.hwnd as _, WM_WAKE, 0, 0) };
	}
}

impl std::fmt::Debug for Proxy {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("Proxy")
	}
}
