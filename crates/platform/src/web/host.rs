//! [`Host`]: the app's handle to the canvas and host services in the browser.

use std::rc::{Rc, Weak};

use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::HtmlCanvasElement;

use super::{drag, share, shared::Shared};
use crate::{
	Cursor, DragData, DragOps, DropOp, HostError, Image, Menu, Point, Rect, ShareData, Size, Tray,
};

/// Handle passed to every [`App`](crate::App) callback: the canvas and host
/// services.
///
/// Frame scheduling, cursor, text input, clipboard, tooltips, context menus,
/// accessibility, drag and drop and system settings work as on macOS (drags
/// out of the canvas within the browser's limits: see
/// [`Self::start_drag`]); window-chrome services (and the Dock menu and tray)
/// have no web meaning and are documented no-ops. Dialogs, notifications,
/// URLs and the clipboard go through the browser's APIs within its limits
/// (no file paths; see each method); file-system shell services are
/// [`HostError::Unsupported`](crate::HostError::Unsupported).
pub struct Host {
	/// State shared with the DOM listeners.
	pub(super) shared: Rc<Shared>,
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

	/// This canvas's menu. The page shows no menu bar: only the accelerators
	/// of `menu`'s enabled items apply (`None` removes them). A key-down the
	/// app does not consume and that matches one performs the item (its
	/// [`Event::Menu`](crate::Event::Menu), an Edit role's
	/// [`Event::Command`](crate::Event::Command), Toggle Full Screen) and is
	/// kept from the browser, before the Edit-menu key equivalents; Copy and
	/// Cut on ⌘C/⌘X (Ctrl+C/X) arrive through the browser's clipboard event
	/// instead, which can write the clipboard. The app name in role labels is
	/// `document.title`.
	pub fn set_menu(&mut self, menu: Option<&Menu>) {
		self.shared.set_menu(menu);
	}

	/// Shows `menu` as a context menu with its top-left at `at` (view
	/// points), flipped and clamped to stay in the viewport, after the
	/// current callback returns; replaces an open one (whose
	/// [`Event::MenuClosed`](crate::Event::MenuClosed) comes first). The page
	/// draws it as an HTML overlay with the pointer and keyboard (arrows,
	/// Home/End, Enter/Space, Escape, type-ahead); a press outside it, the
	/// page losing focus, a resize or a scroll dismisses it. Choosing an item
	/// delivers [`Event::Menu`](crate::Event::Menu) (roles are performed),
	/// then [`Event::MenuClosed`](crate::Event::MenuClosed); keyboard focus
	/// returns to the canvas (or the text-input element).
	pub fn popup_menu(&mut self, menu: &Menu, at: Point) {
		self.shared.request_popup(menu, at);
	}

	/// Closes the open context menu (Electron `closePopup`);
	/// [`Event::MenuClosed`](crate::Event::MenuClosed) follows. No-op without
	/// one.
	pub fn close_popup_menu(&mut self) {
		self.shared.close_popup();
	}

	/// No-op: the page has no Dock icon.
	pub const fn set_dock_menu(&mut self, _menu: Option<&Menu>) {}

	/// No-op: the page has no tray.
	pub const fn set_tray(&mut self, _tray: Option<&Tray>) {}

	/// Always true on the web: browsers don't reveal screen readers, so the
	/// mirror is kept current.
	pub const fn accessibility_active(&self) -> bool {
		true
	}

	/// Applies an AccessKit update (node bounds in view points = canvas CSS
	/// px, top-left origin; root = the window node) to the page's
	/// accessibility mirror.
	///
	/// The mirror is a transparent, pointer-inert DOM subtree over the canvas
	/// with one ARIA element per node at the node's bounds, which the browser
	/// exposes to screen readers. A screen reader activating an element
	/// delivers [`Event::AccessibilityAction`](crate::Event::AccessibilityAction)
	/// with [`Action::Click`](accesskit::Action::Click) for its nearest
	/// clickable node; moving DOM focus onto one delivers
	/// [`Action::ScrollIntoView`](accesskit::Action::ScrollIntoView) (when
	/// outside the canvas) and [`Action::Focus`](accesskit::Action::Focus).
	/// The focused node is announced through `aria-activedescendant` on the
	/// canvas and the text-input element, so the app moving focus never takes
	/// keyboard focus (or an IME composition) away from them; DOM focus
	/// follows the app's focus only while a screen reader holds it in the
	/// mirror. [`Event::AccessibilityActive`](crate::Event::AccessibilityActive)
	/// `(true)` arrives once after [`App::attached`](crate::App::attached)
	/// and the first frame, asking for the complete tree.
	pub fn update_accessibility(&mut self, update: accesskit::TreeUpdate) {
		self.shared.update_accessibility(update);
	}

	/// Answers the [`Event::DragEnter`](crate::Event::DragEnter) /
	/// [`Event::DragOver`](crate::Event::DragOver) being handled: the
	/// operation a drop here would perform, or `None` to reject (the answer
	/// for any event the app leaves unanswered). An operation outside the
	/// event's `allowed` set rejects. No-op outside those events.
	///
	/// The answer becomes the browser event's `dropEffect` (`none` rejects;
	/// the event is cancelled either way, so a file dropped on the canvas
	/// never replaces the page). Browsers repeat `dragover` while the pointer
	/// rests; those repeats reuse the last answer without an event, as does
	/// one that arrives while the app is mid-callback (queued; delivered
	/// afterwards, it answers the next one), and a queued `DragEnter` rejects
	/// until then.
	pub fn set_drop_operation(&mut self, op: Option<DropOp>) {
		self.shared.drag.set_answer(op);
	}

	/// Drags `data` out of the window, starting from the pointer press or
	/// drag being handled (no-op otherwise): `image` follows the pointer,
	/// held at its point (image points from its top-left; a small default
	/// image when `None`); `allowed` is what targets may do. Runs after the
	/// callback returns; ends with
	/// [`Event::DragEnded`](crate::Event::DragEnded).
	///
	/// Browsers start drags themselves, from a press on a `draggable`
	/// element that moves past their threshold, and decide at the press, so
	/// on the web this works only while handling the primary button's
	/// [`Event::PointerDown`](crate::Event::PointerDown): the canvas becomes
	/// `draggable` for that press (which keeps its default action and gives
	/// up pointer capture), and once the pointer moves the browser takes over
	/// the gesture: no further pointer events or `PointerUp` for it, only the
	/// drag, then `DragEnded` with the operation the target reported (browsers
	/// may report none for drops into other apps). Released first, the press
	/// delivers `DragEnded(None)` before its
	/// [`Event::PointerUp`](crate::Event::PointerUp). Called anywhere else
	/// (including a pointer move after the press), or with an empty `allowed`
	/// set, it delivers `DragEnded(None)` after the callback.
	///
	/// The drag carries `data.text` as `text/plain` and `data.urls` as
	/// `text/uri-list`; pages cannot hand files to other apps, so
	/// `data.files` and `data.blobs` only reach this page's canvases, where a
	/// drop delivers `data` unchanged. The image is placed out of view in the
	/// page for the browser to render (Safari may show its default image
	/// instead).
	pub fn start_drag(&mut self, data: &DragData, image: Option<(&Image, Point)>, allowed: DragOps) {
		drag::start(&self.shared, data, image, allowed);
	}

	/// Shares `data` through `navigator.share` (the Web Share API), called
	/// right away so it runs inside the user gesture being handled (browsers
	/// refuse it otherwise); the browser places its sheet itself, so `anchor`
	/// is unused. The first URL is shared as the link, further ones are
	/// appended to the text. [`Event::ShareFinished`](crate::Event::ShareFinished)
	/// follows: `Some("share")` once shared, `None` when cancelled.
	///
	/// # Errors
	///
	/// [`HostError::Unsupported`] without the API or with files (pages have
	/// no file paths); [`HostError::Failed`] when the browser throws (e.g.
	/// outside a user gesture). No event follows an error.
	pub fn share(&mut self, data: &ShareData, _anchor: Rect) -> Result<(), HostError> {
		share::share(&self.shared, data)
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
