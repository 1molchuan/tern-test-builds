//! [`Host`]: the app's handle to its Wayland window and host services;
//! [`Window`] and [`Proxy`] handles.

use std::{ffi::c_void, path::Path, ptr::NonNull, rc::Rc, sync::Arc};

use wayland_client::Proxy as _;

use super::{
	desktop,
	dialog::{self, Kind},
	now,
	shared::{Message, Waker},
	window::{self, Win},
};
use crate::{
	Accelerator, App, Backdrop, ClipboardData, Contents, Cursor, Decorations, DialogId, Display,
	DragData, DragOps, DropOp, Event, HostError, Image, KeepAwake, Menu, MessageBox, Notification,
	OpenDialog, Point, Progress, Rect, SaveDialog, ShareData, Size, Tray, WebNav, WebViewId,
	WindowOptions, menu,
};

/// Handle passed to every [`App`](crate::App) callback: the window and host
/// services.
///
/// Frame scheduling, cursors, text input, the clipboard, drag and drop,
/// full screen, moving and resizing, keeping the screen awake and asking
/// for attention map to Wayland protocols; dialogs, notifications and shell
/// services go through the desktop's tools (see [`super`]). Services
/// Wayland and the freedesktop specifications have no equivalent for are
/// documented no-ops or [`HostError::Unsupported`]. Main-thread only.
pub struct Host {
	/// This callback's window.
	win: Rc<Win>,
}

impl Host {
	/// Wraps `win`.
	pub(super) const fn new(win: Rc<Win>) -> Self {
		Self { win }
	}

	/// The connection's `wl_display`, for `Surface::from_wayland`.
	pub fn wayland_display(&self) -> NonNull<c_void> {
		NonNull::new(
			self
				.win
				.shared
				.conn
				.backend()
				.display_ptr()
				.cast::<c_void>(),
		)
		.expect("the host's connection has a display")
	}

	/// The window's `wl_surface`, for `Surface::from_wayland`. Valid until
	/// the window closes, which drops the app (and its GPU surface) first.
	pub fn wayland_surface(&self) -> NonNull<c_void> {
		NonNull::new(self.win.surface.id().as_ptr().cast::<c_void>())
			.expect("an open window's surface is alive")
	}

	/// Current content size in points.
	pub fn size(&self) -> Size {
		self.win.size.get()
	}

	/// Device pixels per point: the compositor's fractional scale, else the
	/// integer scale of the outputs the window is on.
	pub fn scale(&self) -> f64 {
		self.win.scale()
	}

	/// Current time in seconds on `CLOCK_MONOTONIC`.
	pub fn now(&self) -> f64 {
		now()
	}

	/// Requests a [`frame`](crate::App::frame) on the compositor's next frame
	/// callback (none arrive while the window is hidden).
	pub fn request_frame(&mut self) {
		self.win.request_frame();
	}

	/// Requests a frame after `seconds` (an earlier pending request wins).
	pub fn request_frame_after(&mut self, seconds: f64) {
		self.win.request_frame_after(seconds);
	}

	/// A handle other threads use to wake the app on the main thread
	/// ([`App::wake`](crate::App::wake)).
	pub fn proxy(&self) -> Proxy {
		Proxy { window: self.win.id, waker: Arc::clone(&self.win.shared.waker) }
	}

	/// Asks for a content size of `size` points; applied (through
	/// [`App::resized`](crate::App::resized) after the current callback)
	/// unless the compositor dictates the size (maximized, full screen,
	/// tiled).
	pub fn set_content_size(&mut self, size: Size) {
		self.win.set_content_size(size);
	}

	/// Whether the user is resizing the window interactively.
	pub fn live_resizing(&self) -> bool {
		self.win.states.get().resizing
	}

	/// Whether the window is in full screen (F11).
	pub fn is_fullscreen(&self) -> bool {
		self.win.states.get().fullscreen
	}

	/// Always 0: there are no traffic lights (the window controls are the
	/// compositor's decorations or the app's own).
	pub const fn traffic_lights_inset(&self) -> f64 {
		0.0
	}

	/// No-op: there are no traffic lights to center.
	pub const fn set_titlebar_height(&mut self, _height: f64) {}

	/// Sets what a window opened with a
	/// [`material`](crate::WindowOptions::material) shows behind its
	/// translucent content: the compositor blurs the desktop behind it for
	/// [`Backdrop::Material`] (the default) and [`Backdrop::Blur`] with a
	/// radius above 0 (the blur's strength is the compositor's policy), and
	/// nothing for `Blur(0)`, which leaves the desktop sharp. The blur
	/// covers the window, less its rounded corners, and follows its size;
	/// it applies with the window's next frame. Needs the compositor's
	/// `ext_background_effect_v1` with its blur capability (KDE Plasma);
	/// elsewhere (GNOME, Weston) and for windows without a material this is
	/// a no-op and the desktop shows through unblurred.
	pub fn set_backdrop(&mut self, backdrop: Backdrop) {
		self.win.set_backdrop(backdrop);
	}

	/// The radius of the window's rounded corners in points: libadwaita's
	/// 15 while the window shows its client-side frame (decorations are the
	/// client's, the chrome is not [`Chrome::None`](crate::Chrome::None), and
	/// the window is neither maximized, full screen nor tiled), else 0 for
	/// square corners. The host draws the frame's shadow and resize handles
	/// outside the window to match; the app clips its content to the
	/// rounded rect and leaves the corners transparent (which needs a
	/// translucent swapchain). Changes arrive with a resize or a frame.
	pub fn window_radius(&self) -> f64 {
		self.win.radius()
	}

	/// Sets the mouse cursor shown over the window.
	pub fn set_cursor(&mut self, cursor: Cursor) {
		self.win.set_cursor(cursor);
	}

	/// Moves the window with the pointer, like dragging a title bar
	/// (`xdg_toplevel.move`). Only effective while handling a
	/// [`Event::PointerDown`](crate::Event::PointerDown); the compositor
	/// takes the pointer, so no `PointerUp` follows.
	pub fn begin_window_drag(&mut self) {
		self.win.begin_move();
	}

	/// Maximizes or restores the window, like double-clicking a title bar.
	pub fn titlebar_double_click(&mut self) {
		self.win.toggle_maximized();
	}

	/// Who draws the window's decorations (`zxdg_decoration_manager_v1`):
	/// [`Decorations::Server`] once the compositor chose server-side ones,
	/// which [`Chrome::Integrated`](crate::Chrome::Integrated) asks for (and
	/// a compositor may impose on `Chrome::Client` windows: sway's tiled
	/// ones); else [`Decorations::Client`]: the client-side ones
	/// [`Chrome::Client`](crate::Chrome::Client) asks for, every window of
	/// compositors without the protocol (GNOME, Weston), and frameless
	/// [`Chrome::None`](crate::Chrome::None) windows. Client-side windows
	/// other than frameless ones get a GTK-like frame from the host (see
	/// [`window_radius`](Self::window_radius)); the app draws the title bar
	/// and window controls.
	pub fn decorations(&self) -> Decorations {
		if self.win.decorated() {
			Decorations::Server
		} else {
			Decorations::Client
		}
	}

	/// Asks the compositor for `decorations` in place of the ones the
	/// window's chrome asked for at open: server-side ones (a system title
	/// bar) or client-side ones (the app's). The compositor decides;
	/// [`decorations`](Self::decorations) reports its choice once its
	/// configure arrives. Frameless [`Chrome::None`](crate::Chrome::None)
	/// windows and compositors without `xdg-decoration` (always client-side)
	/// ignore it, as every window does a repeat of the last request.
	pub fn request_decorations(&mut self, decorations: Decorations) {
		self.win.request_decorations(decorations);
	}

	/// Minimizes the window (the compositor may ignore it).
	pub fn minimize(&mut self) {
		self.win.toplevel.set_minimized();
	}

	/// Opens the compositor's window menu (move, resize, always on top, …)
	/// at `at` (view points), as a right-click on a title bar does. Only
	/// effective while handling a pointer press.
	pub fn show_window_menu(&mut self, at: Point) {
		self.win.show_window_menu(at);
	}

	/// Focuses (`Some`, caret rect in view points) or blurs (`None`) text
	/// input. While focused, the input method (`zwp_text_input_v3`) is
	/// enabled with the caret rect; its preedit and commits arrive as
	/// [`Event::Preedit`](crate::Event::Preedit) and
	/// [`Event::Text`](crate::Event::Text), unconsumed key-downs as typed
	/// text (through the locale's compose sequences) and
	/// [`Event::Command`](crate::Event::Command)s.
	pub fn set_text_input(&mut self, caret: Option<Rect>) {
		self.win.set_text_input(caret);
	}

	/// Plain text of the clipboard (the seat's selection).
	pub fn clipboard_text(&self) -> Option<String> {
		self.win.shared.data.clipboard_text(&self.win.shared)
	}

	/// Replaces the clipboard's contents with plain text.
	pub fn set_clipboard_text(&mut self, text: &str) {
		let data = ClipboardData { text: Some(text.to_owned()), ..ClipboardData::default() };
		self.win.shared.data.set_clipboard(&self.win.shared, &data);
	}

	/// Every flavor on the clipboard: text, HTML, a PNG image and files
	/// (`text/uri-list`).
	pub fn clipboard(&self) -> ClipboardData {
		self.win.shared.data.clipboard(&self.win.shared)
	}

	/// Replaces the clipboard with `data`'s flavors (empty data clears it);
	/// files also go out as `x-special/gnome-copied-files` for file
	/// managers.
	pub fn set_clipboard(&mut self, data: &ClipboardData) {
		self.win.shared.data.set_clipboard(&self.win.shared, data);
	}

	/// Shows an open-file (or folder) dialog (`zenity`, else `kdialog`);
	/// answers with [`Event::Dialog`](crate::Event::Dialog).
	/// [`Pick::Both`](crate::Pick::Both) picks files; [`OpenDialog::message`]
	/// and hidden-file listing are the tool's.
	pub fn open_dialog(&mut self, dialog: &OpenDialog) -> DialogId {
		self.show(Kind::Open(dialog.clone()))
	}

	/// Shows a save dialog, which confirms replacing an existing file;
	/// answers with [`DialogResult::Save`](crate::DialogResult::Save).
	pub fn save_dialog(&mut self, dialog: &SaveDialog) -> DialogId {
		self.show(Kind::Save(dialog.clone()))
	}

	/// [`save_dialog`](Self::save_dialog), then writes `contents` to the
	/// chosen file; answers with
	/// [`DialogResult::Written`](crate::DialogResult::Written).
	pub fn save_file(&mut self, dialog: &SaveDialog, contents: Contents) -> DialogId {
		self.show(Kind::SaveFile(dialog.clone(), contents))
	}

	/// Shows a message box with the buttons in order; answers with
	/// [`DialogResult::Message`](crate::DialogResult::Message). The dialog
	/// tools have no checkbox: it reports its initial state.
	pub fn message_box(&mut self, message: &MessageBox) -> DialogId {
		self.show(Kind::Message(message.clone()))
	}

	/// Runs a dialog for this window.
	fn show(&self, kind: Kind) -> DialogId {
		dialog::show(&self.win.shared.waker, self.win.id, kind)
	}

	/// Opens `url` with the handler of its scheme (`xdg-open`). Text without
	/// a URL scheme is refused rather than run.
	pub fn open_url(&mut self, url: &str) -> Result<(), HostError> {
		desktop::open_url(url)
	}

	/// Opens `path` with its default app (`xdg-open`).
	pub fn open_path(&mut self, path: &Path) -> Result<(), HostError> {
		desktop::open_path(path)
	}

	/// Shows `path` selected in the file manager
	/// (`org.freedesktop.FileManager1`), else opens its folder.
	pub fn reveal_path(&mut self, path: &Path) -> Result<(), HostError> {
		desktop::reveal_path(path)
	}

	/// Moves `path` to the trash (the freedesktop.org trash specification,
	/// the free [`trash`](crate::trash)).
	pub fn trash_path(&mut self, path: &Path) -> Result<(), HostError> {
		crate::trash::trash_path(path)
	}

	/// [`HostError::Unsupported`]: the Linux desktop has no share sheet.
	pub const fn share(&mut self, _data: &ShareData, _anchor: Rect) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// Rings the system bell (`xdg_system_bell_v1`); silent on compositors
	/// without it.
	pub fn beep(&mut self) {
		if let Some(bell) = &self.win.shared.globals.bell {
			bell.ring(Some(&self.win.surface));
		}
	}

	/// Posts a notification (`notify-send`): title (with the subtitle after
	/// it), body and action buttons, replacing this process's notification
	/// with the same id. Clicks arrive as
	/// [`Event::NotificationClicked`](crate::Event::NotificationClicked).
	pub fn notify(&mut self, notification: &Notification) -> Result<(), HostError> {
		desktop::notify(&self.win.shared.waker, self.win.id, notification)
	}

	/// Closes this process's notification `id`; no-op without one.
	pub fn remove_notification(&mut self, id: &str) {
		desktop::remove_notification(id);
	}

	/// Whether the desktop turned animations off (GNOME's
	/// `enable-animations`, through the settings portal).
	pub fn reduce_motion(&self) -> bool {
		self.win.shared.appearance.get().reduce_motion
	}

	/// No reduced-transparency signal is exposed by the desktop settings portal.
	pub const fn reduce_transparency(&self) -> bool {
		false
	}

	/// The settings portal's `org.freedesktop.appearance` contrast preference.
	/// False until the initial asynchronous read, or if the portal lacks it.
	pub fn increase_contrast(&self) -> bool {
		self.win.shared.appearance.get().increase_contrast
	}

	/// The settings portal exposes no Differentiate Without Color preference.
	pub const fn differentiate_without_color(&self) -> bool {
		false
	}

	/// Whether the desktop prefers the dark color scheme (the settings
	/// portal's `color-scheme`).
	pub fn dark_appearance(&self) -> bool {
		self.win.shared.appearance.get().dark
	}

	/// Always `false`: the host does not export its accessibility tree
	/// (AT-SPI is not wired).
	pub const fn accessibility_active(&self) -> bool {
		false
	}

	/// No-op: see [`accessibility_active`](Self::accessibility_active).
	pub fn update_accessibility(&mut self, _update: accesskit::TreeUpdate) {}

	/// This window's menu: Wayland shows no menu bar, so only the
	/// accelerators of `menu`'s enabled items apply (`None` removes them). A
	/// key-down the app does not consume and that matches one performs the
	/// item (its [`Event::Menu`](crate::Event::Menu), an Edit role's
	/// [`Event::Command`](crate::Event::Command), Minimize, Close, Quit,
	/// Toggle Full Screen).
	pub fn set_menu(&mut self, menu: Option<&Menu>) {
		self.win.set_menu(menu);
	}

	/// Wayland has no native menus (toolkits draw their own): the menu is
	/// not shown and [`Event::MenuClosed`](crate::Event::MenuClosed) follows
	/// after the current callback, as if dismissed. Apps draw context menus
	/// in the document (`stencil-window` does, from the rows
	/// [`menu::resolve`] gives for [`menu::Target::Linux`]) and end them with
	/// [`end_drawn_menu`](Self::end_drawn_menu).
	pub fn popup_menu(&mut self, _menu: &Menu, _at: Point) {
		self.win.post(Event::MenuClosed);
	}

	/// No-op: no native context menu is ever open (see
	/// [`popup_menu`](Self::popup_menu)).
	pub const fn close_popup_menu(&mut self) {}

	/// Ends a context menu the app drew in its document as a native one
	/// ends, after the current callback: the chosen row's
	/// [`Event::Menu`](crate::Event::Menu), or its role performed as the
	/// role's accelerator would (an Edit role arrives as
	/// [`Event::Command`](crate::Event::Command); Minimize, Close, Quit and
	/// Toggle Full Screen act on the window), then
	/// [`Event::MenuClosed`](crate::Event::MenuClosed). `None` ends it
	/// without a choice.
	pub fn end_drawn_menu(&mut self, chosen: Option<menu::Command>) {
		self.win.end_menu(chosen);
	}

	/// No-op: Linux has no Dock.
	pub const fn set_dock_menu(&mut self, _menu: Option<&Menu>) {}

	/// No-op: Wayland has no tray (status notifier items are D-Bus
	/// services the host does not run).
	pub const fn set_tray(&mut self, _tray: Option<&Tray>) {}

	/// Answers the [`Event::DragEnter`](crate::Event::DragEnter) /
	/// [`Event::DragOver`](crate::Event::DragOver) being handled: the
	/// operation a drop here would perform, or `None` to reject (the answer
	/// for any event the app leaves unanswered). An operation outside the
	/// event's `allowed` set rejects. No-op outside those events. Wayland has
	/// no link action: links are accepted as copies.
	pub fn set_drop_operation(&mut self, op: Option<DropOp>) {
		self.win.shared.data.set_answer(op);
	}

	/// Drags `data` out of the window, starting from the pointer press or
	/// pressed move being handled (otherwise
	/// [`Event::DragEnded`](crate::Event::DragEnded)`(None)` follows at
	/// once): `image` follows the pointer, held at its point; `allowed` is
	/// what targets may do. Starts after the callback returns; the
	/// compositor takes the pointer, so the button's release arrives as
	/// [`Event::PointerUp`](crate::Event::PointerUp) right before
	/// `DragEnded`. Files and URLs travel as `text/uri-list`, the text (else
	/// the URLs) as text.
	pub fn start_drag(&mut self, data: &DragData, image: Option<(&Image, Point)>, allowed: DragOps) {
		self
			.win
			.shared
			.data
			.request_drag(&self.win, data, image, allowed);
	}

	/// Closes every window and ends [`run`](crate::run) after the current
	/// callback returns.
	pub fn quit(&mut self) {
		self.win.shared.quitting.set(true);
	}

	/// Closes this window after the current callback returns, dropping its
	/// app; the last window closing ends [`run`](crate::run).
	pub fn close(&mut self) {
		self.win.close();
	}

	/// No-op: the badge of a launcher entry is a D-Bus service of the
	/// desktop's dock the host does not reach.
	pub const fn set_badge(&mut self, _text: Option<&str>) {}

	/// Asks the compositor for attention (`xdg_activation`: compositors
	/// that do not raise the window mark it as demanding attention);
	/// `critical` makes no difference.
	pub fn request_attention(&mut self, _critical: bool) {
		self.win.activate();
	}

	/// No-op: see [`set_badge`](Self::set_badge).
	pub const fn set_progress(&mut self, _progress: Progress) {}

	/// Sets the window title (the compositor's title bar, task switcher).
	/// Role labels keep the app name from
	/// [`WindowOptions::title`](crate::WindowOptions::title).
	pub fn set_title(&mut self, title: &str) {
		self.win.toplevel.set_title(title.to_owned());
	}

	/// No-op: Wayland windows have no proxy icon.
	pub const fn set_represented_path(&mut self, _path: Option<&Path>) {}

	/// No-op: Wayland windows have no unsaved-changes indicator.
	pub const fn set_edited(&mut self, _edited: bool) {}

	/// No-op: recent documents are the file choosers' own list.
	pub const fn add_recent_document(&mut self, _path: &Path) {}

	/// No-op: see [`add_recent_document`](Self::add_recent_document).
	pub const fn clear_recent_documents(&mut self) {}

	/// [`HostError::Unsupported`]: Wayland gives clients no global
	/// shortcuts.
	pub const fn register_global_shortcut(
		&mut self,
		_accelerator: Accelerator,
	) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// No-op: see
	/// [`register_global_shortcut`](Self::register_global_shortcut).
	pub const fn unregister_global_shortcut(&mut self, _accelerator: Accelerator) {}

	/// `None`: Wayland does not report idle time to clients.
	pub const fn idle_seconds(&self) -> Option<f64> {
		None
	}

	/// The desktop's accent color (the settings portal's `accent-color`);
	/// changes arrive as [`Event::AccentColor`](crate::Event::AccentColor).
	pub fn accent_color(&self) -> Option<stencil_color::Rgba> {
		self.win.shared.appearance.get().accent
	}

	/// The connected outputs in the compositor's space (points: pixels
	/// divided by each output's scale), the first announced as primary;
	/// work areas are the whole outputs (Wayland does not report panels).
	pub fn displays(&self) -> Vec<Display> {
		self
			.win
			.shared
			.outputs
			.borrow()
			.iter()
			.enumerate()
			.map(|(i, output)| {
				let scale = f64::from(output.scale.max(1));
				let frame = Rect {
					x:      f64::from(output.origin.0),
					y:      f64::from(output.origin.1),
					width:  f64::from(output.size.0) / scale,
					height: f64::from(output.size.1) / scale,
				};
				Display { frame, work_area: frame, scale, primary: i == 0 }
			})
			.collect()
	}

	/// `None`: Wayland hides the pointer's position outside the window.
	pub const fn cursor_position(&self) -> Option<Point> {
		None
	}

	/// Keeps the screen from blanking and the system from idling while
	/// `Some` and the window is visible (`zwp_idle_inhibitor_v1`); `None` or
	/// closing the window releases it.
	pub fn prevent_sleep(&mut self, keep: Option<KeepAwake>) {
		self.win.prevent_sleep(keep);
	}

	/// A handle to this callback's window.
	pub fn window(&self) -> Window {
		Window { win: Rc::clone(&self.win) }
	}

	/// Opens another top-level window driven by its own `app`: `app`
	/// receives [`attached`](crate::App::attached) before this returns, its
	/// first [`resized`](crate::App::resized) + [`frame`](crate::App::frame)
	/// when the compositor configures the window, then its own frames,
	/// events and wakes. Where it appears is the compositor's choice
	/// (`position` does not apply).
	pub fn open_window(&mut self, options: WindowOptions, app: impl App) -> Window {
		Window { win: window::open(&self.win.shared, &options, Box::new(app)) }
	}

	/// Embeds a web view loading `url` (nothing while empty) at `rect`
	/// (points), above the app's content and the views made before, its
	/// cookies and storage kept under the app's state directory in the
	/// store named `profile` (`WebKit/<profile>`, `default` without one).
	/// The page is WPE WebKit's, else WebKitGTK 4.1's (see the `web`
	/// module), loaded on the first web view; when neither is installed (or
	/// the compositor lacks subsurfaces or `wp_viewporter`)
	/// [`WebViewEvent::Failed`](crate::WebViewEvent::Failed) follows, naming
	/// the packages to install. The page runs in the engine's web process:
	/// when that dies (a crash, its memory limit) the view reports
	/// [`WebViewEvent::Failed`](crate::WebViewEvent::Failed) and shows
	/// nothing more until reloaded or navigated.
	pub fn create_webview(&mut self, url: &str, rect: Rect, profile: Option<&str>) -> WebViewId {
		self.win.webviews.create(&self.win, url, rect, profile)
	}

	/// Runs `op` on web view `id`'s page, which reports
	/// [`WebPageEvent`](crate::WebPageEvent)s from its first call on (see
	/// the `web` module's `drive`); `None` when the answer follows as
	/// [`WebViewEvent::Answer`](crate::WebViewEvent::Answer) with `call`.
	/// Both engines answer every call but these: [`WebCall::Media`]
	/// (neither overrides the CSS media type) and, on WPE WebKit,
	/// [`WebCall::Appearance`] (WebKitGTK's applies to every page of the
	/// process); WPE WebKit's [`WebCall::Pdf`] is an image of the document.
	///
	/// [`WebCall::Media`]: crate::WebCall::Media
	/// [`WebCall::Appearance`]: crate::WebCall::Appearance
	/// [`WebCall::Pdf`]: crate::WebCall::Pdf
	pub fn webview_call(
		&mut self,
		id: WebViewId,
		call: u64,
		op: crate::WebCall,
	) -> Option<Result<crate::WebAnswer, String>> {
		self.win.webviews.call(&self.win, id, call, op)
	}

	/// Shows or hides web view `id` with the window's next commit; hiding
	/// the focused one hands the keyboard back (a
	/// [`WebViewEvent::Focus`](crate::WebViewEvent::Focus) of `false`). A
	/// hidden page stops rendering, unless it is driven
	/// ([`webview_call`](Self::webview_call)): that one runs on unseen.
	pub fn set_webview_visible(&mut self, id: WebViewId, visible: bool) {
		self.win.webviews.set_visible(&self.win, id, visible);
	}

	/// Loads `url` in web view `id`.
	pub fn webview_navigate(&mut self, id: WebViewId, url: &str) {
		self.win.webviews.navigate(id, url);
	}

	/// Moves web view `id` through its history, reloads or stops it.
	pub fn webview_go(&mut self, id: WebViewId, nav: WebNav) {
		self.win.webviews.go(id, nav);
	}

	/// Gives web view `id` the keyboard (`focus`) or hands it back to the
	/// app; [`WebViewEvent::Focus`](crate::WebViewEvent::Focus) follows.
	/// While a page has the keyboard
	/// its keys go to it, except chords with Ctrl, Alt or Super and function
	/// keys, which reach it only when the app and its menu leave them
	/// unused (the Edit menu's roles always reach it).
	pub fn focus_webview(&mut self, id: WebViewId, focus: bool) {
		self.win.webviews.focus(&self.win, id, focus);
	}

	/// Removes web view `id`.
	pub fn destroy_webview(&mut self, id: WebViewId) {
		self.win.webviews.destroy(id);
	}

	/// Moves web view `id` to `rect` (points) and, with `look`, shapes it:
	/// the part within the clip, less rounded corners and holes, shows in
	/// whole points (aliased corners); opacity needs the compositor's
	/// `wp_alpha_modifier_v1`, else a translucent page hides
	/// ([`webview_alpha`](Self::webview_alpha)); a transformed page hides
	/// ([`webview_transforms`](Self::webview_transforms)); a non-interactive
	/// page passes clicks and moves to the app (and the wheel too unless
	/// `look.wheel`). `look.zoom` draws the page at that scale (its layout
	/// stays at `look.size`). `look.scrollbars` is not applied. Goes out
	/// with the window's next commit.
	pub fn place_webview(&mut self, id: WebViewId, rect: Rect, look: Option<&crate::WebViewLook>) {
		self.win.webviews.place(&self.win, id, rect, look);
	}

	/// Stacks web views in `order`, back to front, above the ones it leaves
	/// out (with the window's next commit).
	pub fn order_webviews(&mut self, order: &[WebViewId]) {
		self.win.webviews.order(&self.win, order);
	}

	/// Takes a still of web view `id`'s last frame
	/// ([`WebViewEvent::Snapshot`](crate::WebViewEvent::Snapshot) after the
	/// callback); nothing before its
	/// first frame.
	pub fn webview_snapshot(&mut self, id: WebViewId) {
		self.win.webviews.snapshot(id);
	}

	/// Whether web views move in the same displayed frame as what the app
	/// presents: yes, their subsurfaces' changes wait for the window's next
	/// commit.
	pub const fn webviews_in_step(&self) -> bool {
		true
	}

	/// Whether a web view can show transformed: no (a subsurface is an
	/// axis-aligned rectangle).
	pub const fn webview_transforms(&self) -> bool {
		false
	}

	/// Whether a web view can show translucent: where the compositor has
	/// `wp_alpha_modifier_v1`.
	pub fn webview_alpha(&self) -> bool {
		self.win.shared.globals.alpha_modifier.is_some()
	}

	/// Host time ([`now`](Self::now)'s clock) of the scroll being
	/// dispatched, from the compositor's timestamp; `None` for other input,
	/// which carries the document clock.
	pub fn event_time(&self) -> Option<f64> {
		self.win.shared.seat.event_time.get()
	}
}

/// A handle to an open window, from [`Host::window`] or
/// [`Host::open_window`]. Main-thread only; using it after the window
/// closed is harmless.
#[derive(Clone)]
pub struct Window {
	/// The window.
	win: Rc<Win>,
}

impl Window {
	/// Shows the window: `activate` asks the compositor to raise and focus
	/// it (`xdg_activation`); otherwise a no-op, as mapped windows are
	/// always shown.
	pub fn show(&self, activate: bool) {
		if activate && self.is_open() {
			self.win.activate();
		}
	}

	/// Minimizes the window: Wayland clients cannot hide their windows.
	pub fn hide(&self) {
		if self.is_open() {
			self.win.toplevel.set_minimized();
		}
	}

	/// Whether the window is open and not hidden from view (the
	/// compositor's `suspended` state).
	pub fn is_visible(&self) -> bool {
		self.is_open() && !self.win.states.get().suspended
	}

	/// Whether the window is still open.
	pub fn is_open(&self) -> bool {
		self.win.is_open()
	}

	/// The content area at the origin: Wayland hides where windows are.
	pub fn frame(&self) -> Rect {
		let size = self.win.size.get();
		Rect { x: 0.0, y: 0.0, width: size.width, height: size.height }
	}

	/// Schedules a [`frame`](crate::App::frame) of this window's app.
	pub fn request_frame(&self) {
		self.win.request_frame();
	}

	/// Asks the window to close as its close button would: its app may keep
	/// it open ([`Event::CloseRequested`](crate::Event::CloseRequested)).
	pub fn request_close(&self) {
		if self.is_open() {
			self.win.request_close();
		}
	}

	/// A handle other threads use to wake this window's app.
	pub fn proxy(&self) -> Proxy {
		Proxy { window: self.win.id, waker: Arc::clone(&self.win.shared.waker) }
	}
}

impl std::fmt::Debug for Window {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Window").field("id", &self.win.id).finish()
	}
}

/// Wakes the app on the main thread from any thread: a [`wake`](Self::wake)
/// delivers one [`App::wake`](crate::App::wake) unless one is already queued
/// for the window, which covers it.
#[derive(Clone)]
pub struct Proxy {
	/// The window to wake.
	window: u64,
	/// The event loop's waker.
	waker:  Arc<Waker>,
}

impl Proxy {
	/// Schedules [`App::wake`](crate::App::wake) on the main thread.
	pub fn wake(&self) {
		self.waker.send(Message::Wake(self.window));
	}
}

impl std::fmt::Debug for Proxy {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("Proxy")
	}
}
