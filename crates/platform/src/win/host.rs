//! [`Host`]: the app's handle to the window and host services.

use std::{num::NonZeroIsize, path::Path, rc::Rc};

use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{
	clipboard, clock,
	dialog::{Kind, Request},
	shell, system, taskbar,
	window::{Deferred, Shared, WM_WAKE},
};
use crate::{
	Accelerator, ClipboardData, Contents, Cursor, DialogId, Display, DragData, DragOps, DropOp,
	HostError, Image, KeepAwake, Menu, MessageBox, Notification, OpenDialog, Point, Progress, Rect,
	SaveDialog, ShareData, Size, Tray,
};

/// Handle passed to every [`App`](crate::App) callback: the window and host
/// services (frame scheduling, cursor, text input, clipboard, tooltips,
/// window actions, menus, the tray icon, drag and drop, system settings).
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

	/// This window's menu bar (`None` removes it; there is none by default)
	/// and its accelerators, which unconsumed key-downs trigger. The bar
	/// takes its height from the client area, except when installed before
	/// the window first shows (from [`App::attached`](crate::App::attached)),
	/// where the window grows to keep its content size; it is hidden in full
	/// screen, where its accelerators stay active. Alt, F10 and `&` access
	/// keys open it. Items show no [`sublabel`](crate::Action::sublabel) or
	/// [`tooltip`](crate::Action::tooltip).
	pub fn set_menu(&mut self, menu: Option<&Menu>) {
		self.shared.set_menu(menu);
	}

	/// Shows `menu` as a context menu with its top-left at `at` (view
	/// points), after the current callback returns; replaces an open one.
	/// Delivers [`Event::Menu`](crate::Event::Menu) for a chosen action
	/// (roles are performed) then
	/// [`Event::MenuClosed`](crate::Event::MenuClosed).
	pub fn popup_menu(&mut self, menu: &Menu, at: Point) {
		self.shared.popup_menu(menu, at);
	}

	/// Closes the open context menu (Electron `closePopup`);
	/// [`Event::MenuClosed`](crate::Event::MenuClosed) follows. No-op without
	/// one.
	pub fn close_popup_menu(&mut self) {
		self.shared.close_popup_menu();
	}

	/// The Dock menu: Windows has no Dock (a no-op).
	pub const fn set_dock_menu(&mut self, _menu: Option<&Menu>) {}

	/// This window's notification-area icon (`None` removes it; removed when
	/// the window closes). A left click (or keyboard selection) delivers
	/// [`Event::TrayClick`](crate::Event::TrayClick); a right click opens
	/// the tray's menu, or delivers the click without one. Windows shows the
	/// application icon without [`Tray::icon`] and no
	/// [`Tray::title`].
	pub fn set_tray(&mut self, tray: Option<&Tray>) {
		self.shared.set_tray(tray);
	}

	/// Whether an assistive technology is reading this window: a UI
	/// Automation or MSAA client (Narrator, NVDA, JAWS, Inspect, …) asked for
	/// the window's provider (`WM_GETOBJECT`), and
	/// [`Event::AccessibilityActive(true)`](crate::Event::AccessibilityActive)
	/// follows. UI Automation never reports clients leaving, so it stays
	/// `true` and `AccessibilityActive(false)` never arrives.
	pub fn accessibility_active(&self) -> bool {
		self.shared.a11y.active()
	}

	/// Replaces or amends this window's accessibility tree: an AccessKit
	/// update whose node bounds are in view points (top-left origin, the same
	/// space as [`Event`](crate::Event) positions) and whose root is the
	/// window node. The host scales the root node by [`scale`](Self::scale)
	/// into the client pixels UI Automation works in and raises the resulting
	/// UI Automation events before returning. Ignored while inactive, and
	/// after activation until an update carries the full tree
	/// ([`TreeUpdate::tree`](accesskit::TreeUpdate::tree) set).
	pub fn update_accessibility(&mut self, update: accesskit::TreeUpdate) {
		self.shared.a11y.update(update, self.shared.scale.get());
	}

	/// Answers the [`Event::DragEnter`](crate::Event::DragEnter)/
	/// [`Event::DragOver`](crate::Event::DragOver) being handled: the
	/// operation a drop here would perform, or `None` to reject (the answer
	/// for any event the app leaves unanswered). An operation outside the
	/// event's `allowed` set rejects. No-op outside those events.
	///
	/// The answer is OLE's reply (`DROPEFFECT`) to the same `IDropTarget`
	/// call. OLE also calls while nothing changes; those calls, and any that
	/// arrive while the app is mid-callback (the event is then queued), get
	/// the drag's previous answer.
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
	/// Files travel as `CF_HDROP` (absolute paths), text as
	/// `CF_UNICODETEXT` (the URLs, one per line, when there is no text) and
	/// the first URL as `UniformResourceLocatorW`, on a shell data object
	/// whose image the shell draws over targets that show drag images
	/// (Explorer, this window). OLE's modal drag loop (`DoDragDrop`) takes
	/// the mouse: releasing the buttons drops, Esc cancels. It swallows the
	/// release, which arrives as [`Event::PointerUp`](crate::Event::PointerUp)
	/// (at the pointer) right before `DragEnded`. Drags over this window
	/// meanwhile arrive as drag events like any other.
	pub fn start_drag(&mut self, data: &DragData, image: Option<(&Image, Point)>, allowed: DragOps) {
		self.shared.start_drag(data, image, allowed);
	}

	/// Shows an open-file (or folder) dialog: the shell's `IFileOpenDialog`,
	/// modal and owned by the window, after the current callback returns
	/// (its modal loop keeps the window painting and delivering events).
	/// Answers with [`Event::Dialog`](crate::Event::Dialog)
	/// ([`DialogResult::Open`](crate::DialogResult::Open), no blobs; empty
	/// when cancelled or the dialog failed). [`Pick::Both`](crate::Pick::Both)
	/// picks files; [`OpenDialog::message`] is not shown; hidden files are
	/// listed with their protected system neighbors
	/// (`FOS_FORCESHOWHIDDEN`).
	pub fn open_dialog(&mut self, dialog: &OpenDialog) -> DialogId {
		self.request(Kind::Open(dialog.clone()))
	}

	/// Shows a save dialog (`IFileSaveDialog`, which confirms replacing an
	/// existing file) after the current callback returns; answers with
	/// [`DialogResult::Save`](crate::DialogResult::Save). The first filter's
	/// first extension is appended to names typed without one;
	/// [`SaveDialog::message`] is not shown.
	pub fn save_dialog(&mut self, dialog: &SaveDialog) -> DialogId {
		self.request(Kind::Save(dialog.clone()))
	}

	/// [`save_dialog`](Self::save_dialog), then writes `contents` to the
	/// chosen file on the window's thread; answers with
	/// [`DialogResult::Written`](crate::DialogResult::Written).
	pub fn save_file(&mut self, dialog: &SaveDialog, contents: Contents) -> DialogId {
		self.request(Kind::SaveFile(dialog.clone(), contents))
	}

	/// Shows a message box after the current callback returns: a task dialog
	/// (custom buttons in order with `&` access keys, the default button,
	/// the checkbox as its verification checkbox; Escape and the close button
	/// only with a [`cancel`](MessageBox::cancel) button, choosing it),
	/// titled with the window's title when untitled. Answers with
	/// [`DialogResult::Message`](crate::DialogResult::Message).
	///
	/// Task dialogs need Common Controls 6, which the host activates from a
	/// temporary manifest on first use. Where that fails the box falls back
	/// to `MessageBoxW` with system-labelled buttons: OK for one button,
	/// OK/Cancel for two whose second cancels, Yes/No for two, Yes/No/Cancel
	/// for three (more are unreachable), and no checkbox (it reports its
	/// initial state).
	pub fn message_box(&mut self, message: &MessageBox) -> DialogId {
		self.request(Kind::Message(message.clone()))
	}

	/// Queues a dialog to run after the current callback.
	fn request(&self, kind: Kind) -> DialogId {
		let request = Request::new(kind);
		let id = request.id();
		self.shared.defer(Deferred::Dialog(Box::new(request)));
		id
	}

	/// Opens `url` with the app registered for its scheme
	/// (`ShellExecuteW`'s `open` verb). Text without a URL scheme is
	/// refused rather than run.
	pub fn open_url(&mut self, url: &str) -> Result<(), HostError> {
		shell::open_url(self.shared.hwnd(), url)
	}

	/// Opens `path` with its default app (folders in Explorer; programs
	/// run).
	pub fn open_path(&mut self, path: &Path) -> Result<(), HostError> {
		shell::open_path(self.shared.hwnd(), path)
	}

	/// Opens an Explorer window on `path`'s folder with `path` selected.
	pub fn reveal_path(&mut self, path: &Path) -> Result<(), HostError> {
		shell::reveal(path)
	}

	/// Moves `path` to the Recycle Bin, without confirmation or progress UI
	/// (`IFileOperation`). Items the Recycle Bin cannot hold would be deleted
	/// permanently: the shell asks first, and declining fails.
	pub fn trash_path(&mut self, path: &Path) -> Result<(), HostError> {
		shell::trash(self.shared.hwnd(), path)
	}

	/// Shows the Windows share sheet for `data` once the current callback
	/// returns (`IDataTransferManagerInterop::ShowShareUIForWindow`).
	/// Windows places the sheet itself, so `anchor` is unused. The package
	/// carries the title (the app's name without one: Windows requires a
	/// title), the text with every URL after the first on its own line, the
	/// first URL as the web link and the files as storage items.
	///
	/// [`Event::ShareFinished`](crate::Event::ShareFinished) follows: the
	/// display name of the app the user picked (`share` when Windows names
	/// none), or `None` when the sheet is dismissed (reported by Windows 11;
	/// on Windows 10, when the window is activated again without a pick) or
	/// fails to open. A share started while another is open ends the
	/// earlier one with `None`.
	///
	/// # Errors
	///
	/// [`HostError::Unsupported`] before Windows 10;
	/// [`HostError::Failed`] for empty `data` or when `WinRT` refuses. No
	/// event follows an error.
	pub fn share(&mut self, data: &ShareData, _anchor: Rect) -> Result<(), HostError> {
		self.shared.share(data)
	}

	/// Plays the default system sound (`MessageBeep`).
	pub fn beep(&mut self) {
		shell::beep();
	}

	/// Posts a toast notification (title, body, action buttons; no
	/// subtitle), replacing this window's toast with the same id. Clicks
	/// arrive as [`Event::NotificationClicked`](crate::Event::NotificationClicked)
	/// while the app runs; the window's toasts are removed when it closes.
	///
	/// The first post registers the process's `AppUserModelID`
	/// (the [`app_identity`](crate::app_identity) id) for the user, named
	/// after the app
	/// (the window's initial title). Windows asks no permission: when the
	/// user turned the app's notifications off, posts succeed and show
	/// nothing. `Err` when `WinRT` fails.
	pub fn notify(&mut self, notification: &Notification) -> Result<(), HostError> {
		let shared = &self.shared;
		shared
			.toasts
			.post(shared.hwnd(), shared.app_name(), notification)
	}

	/// Removes this window's toast `id` from the screen and the notification
	/// center; no-op without one.
	pub fn remove_notification(&mut self, id: &str) {
		self.shared.toasts.remove(self.shared.hwnd(), id);
	}

	/// Every flavor on the clipboard: text (`CF_UNICODETEXT`, `\n` line
	/// breaks), the HTML fragment (`HTML Format`), the image (a `PNG` when
	/// offered, else the `CF_DIBV5` bitmap; straight alpha, scale 1) and
	/// files (`CF_HDROP`). Empty when the clipboard cannot be opened.
	pub fn clipboard(&self) -> ClipboardData {
		clipboard::read(self.shared.hwnd())
	}

	/// Replaces the clipboard with `data`'s flavors (empty data clears it):
	/// text, HTML (as `CF_HTML`), the image (`PNG`, `CF_DIBV5` and `CF_DIB`)
	/// and files (`CF_HDROP`).
	pub fn set_clipboard(&mut self, data: &ClipboardData) {
		clipboard::write(self.shared.hwnd(), data);
	}

	/// Shows `text` as the taskbar button's badge (`None` or empty text
	/// removes it): an overlay icon, a red disc with the text in white bold
	/// drawn for the window's DPI (shrunk to fit, so only a few characters
	/// stay legible), which screen readers announce as the text. Shown once
	/// the taskbar has created the window's button, and again after Explorer
	/// restarts.
	pub fn set_badge(&mut self, text: Option<&str>) {
		self.shared.taskbar.set_badge(self.shared.hwnd(), text);
	}

	/// Flashes the taskbar button while the window is not in the foreground
	/// (`FlashWindowEx`): until it comes to the foreground (`critical`), or
	/// three times, after which the button stays highlighted until the
	/// window is activated.
	pub fn request_attention(&mut self, critical: bool) {
		taskbar::flash(self.shared.hwnd(), critical);
	}

	/// Sets the taskbar button's progress indicator (`ITaskbarList3`):
	/// [`Progress::Error`] shows red, [`Progress::Paused`] yellow. Shown once
	/// the taskbar has created the window's button, and again after Explorer
	/// restarts.
	pub fn set_progress(&mut self, progress: Progress) {
		self.shared.taskbar.set_progress(self.shared.hwnd(), progress);
	}

	/// Sets the window title (caption, taskbar button, Alt+Tab). Role labels
	/// and the About box keep the app name from
	/// [`WindowOptions::title`](crate::WindowOptions::title).
	pub fn set_title(&mut self, title: &str) {
		taskbar::set_title(self.shared.hwnd(), title);
	}

	/// The file the window represents (the macOS title-bar proxy icon):
	/// Windows has no such affordance (a no-op).
	pub const fn set_represented_path(&mut self, _path: Option<&Path>) {}

	/// Whether the document has unsaved changes (the macOS close-button
	/// dot): Windows has no such indicator (a no-op).
	pub const fn set_edited(&mut self, _edited: bool) {}

	/// Records `path` as recently used (`SHAddToRecentDocs`): Explorer's
	/// Recent items and, when the app is registered to open the file's type,
	/// the Recent category of the app's Jump List.
	pub fn add_recent_document(&mut self, path: &Path) {
		taskbar::add_recent_document(path);
	}

	/// Clears the Recent and Frequent categories of the app's Jump List
	/// (`IApplicationDestinations`); Explorer's Recent items belong to the
	/// user and stay.
	pub fn clear_recent_documents(&mut self) {
		taskbar::clear_recent_documents();
	}

	/// Registers a system-wide shortcut (`RegisterHotKey`): pressing it in any
	/// app delivers [`Event::GlobalShortcut`](crate::Event::GlobalShortcut)
	/// to this window, once per press (held keys do not repeat it), until
	/// it is unregistered or the window closes. Modifiers resolve as for
	/// menu accelerators on PCs (the shortcut key and Ctrl are Ctrl, Meta the
	/// Windows key); characters other than letters and digits use the key
	/// the current keyboard layout types them with, plus the modifiers that
	/// needs (`CmdOrCtrl+Plus` is Ctrl+Shift+= on US layouts). Registering
	/// one this window holds is a no-op.
	///
	/// Fails with [`HostError::Failed`] when another application (or Windows)
	/// holds the combination, and with [`HostError::Unsupported`] for a key
	/// the layout cannot type.
	pub fn register_global_shortcut(&mut self, accelerator: Accelerator) -> Result<(), HostError> {
		self.shared.shortcuts.register(self.shared.hwnd(), accelerator)
	}

	/// Unregisters a global shortcut of this window (a no-op for one it does
	/// not hold).
	pub fn unregister_global_shortcut(&mut self, accelerator: Accelerator) {
		self.shared.shortcuts.unregister(self.shared.hwnd(), accelerator);
	}

	/// Seconds since the user's last keyboard or mouse input in this session
	/// (`GetLastInputInfo`).
	pub fn idle_seconds(&self) -> Option<f64> {
		system::idle_seconds()
	}

	/// The accent color (Settings → Personalization → Colors) as opaque sRGB
	/// `[r, g, b, a]`; changes arrive as
	/// [`Event::AccentColor`](crate::Event::AccentColor).
	pub fn accent_color(&self) -> Option<[f64; 4]> {
		system::accent_color()
	}

	/// The connected displays; additions, removals, moves, resolution, scale
	/// and taskbar changes arrive as
	/// [`Event::DisplaysChanged`](crate::Event::DisplaysChanged). Frames are
	/// in screen points: each monitor's pixels divided by its own scale, from
	/// the primary monitor's top-left, so monitors of different scales may
	/// leave gaps or overlap.
	pub fn displays(&self) -> Vec<Display> {
		system::displays()
	}

	/// The pointer's position in screen points (the space of
	/// [`displays`](Self::displays)).
	pub fn cursor_position(&self) -> Option<Point> {
		system::cursor_position()
	}

	/// Keeps the system (with [`KeepAwake::Display`], also the display) from
	/// sleeping for idleness while `Some`; `None` lets it sleep again
	/// (`SetThreadExecutionState` on the window's thread).
	pub fn prevent_sleep(&mut self, keep: Option<KeepAwake>) {
		system::prevent_sleep(keep);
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
