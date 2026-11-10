//! [`Host`]: the app's handle to the activity's window and host services.

use std::{
	ffi::c_void,
	path::Path,
	ptr::NonNull,
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use android_activity::{AndroidAppWaker, WindowManagerFlags};
use jni::{jni_sig, jni_str, objects::JValue};

use super::{State, haptics, ime::on_ui_thread, now};
#[cfg(feature = "notifications")]
use crate::Notification;
#[cfg(feature = "share")]
use crate::ShareData;
#[cfg(feature = "tray")]
use crate::Tray;
use crate::{
	Accelerator, Backdrop, ClipboardData, Contents, Cursor, DialogId, DialogResult, Display, DropOp,
	Event, HapticCapability, HapticFeedback, HapticOutcome, HostError, KeepAwake, Menu, MessageBox,
	OpenDialog, Point, Progress, Rect, Rect64, SaveDialog, Size, TextFieldFrame, TextInput,
	menu::{self, Target},
};
#[cfg(feature = "webview")]
use crate::{WebNav, WebViewId};

/// Handle passed to every [`App`](crate::App) callback: the activity's
/// window and host services (frame scheduling, text input and the software
/// keyboard, menus' accelerators, system state).
///
/// Main-thread only (it is only ever handed out on the thread
/// [`run`](crate::run) runs on).
pub struct Host {
	/// What the host and the app share.
	state:             Rc<State>,
	/// Whether the device has a vibrator, asked once.
	haptic_capability: HapticCapability,
}

impl Host {
	/// The app's handle on `state`.
	pub(crate) fn new(state: Rc<State>) -> Self {
		let haptic_capability = haptics::capability(&state.activity);
		Self { state, haptic_capability }
	}

	/// The `ANativeWindow*` of the activity's window, for
	/// `wgpu::SurfaceTargetUnsafe::RawHandle`: valid until
	/// [`App::surface_destroyed`](crate::App::surface_destroyed).
	///
	/// # Panics
	/// Outside [`App::attached`](crate::App::attached) and
	/// [`App::surface_created`](crate::App::surface_created), while the
	/// activity has no window.
	pub fn native_window(&self) -> NonNull<c_void> {
		self
			.state
			.window
			.borrow()
			.as_ref()
			.expect("the activity has a window while its surface is created")
			.ptr()
			.cast()
	}

	/// Always `true`: Choreographer paces frames; the swapchain owns its
	/// buffers.
	pub const fn can_present(&self) -> bool {
		true
	}

	/// Visible content size in points, inside the system bars and above
	/// the software keyboard; the native surface can be larger.
	pub fn size(&self) -> Size {
		self.state.size.get().into()
	}

	/// The full native swapchain extent in device pixels.
	pub fn surface_size(&self) -> [u32; 2] {
		self.state.surface_size.get()
	}

	/// Content placement `[left, top, width, height]` in device pixels
	/// inside the native surface. Pointer events are already relative to it.
	pub fn content_rect(&self) -> [u32; 4] {
		self.state.content.get()
	}

	/// Device pixels per point (the display's density over 160 dpi).
	pub fn scale(&self) -> f64 {
		self.state.scale.get()
	}

	/// Current time in seconds on `CLOCK_MONOTONIC`, input events' clock.
	pub fn now(&self) -> f64 {
		now()
	}

	/// Requests a [`frame`](crate::App::frame) at the next display refresh.
	pub fn request_frame(&mut self) {
		self.state.frame.set(true);
	}

	/// As [`Self::request_frame`]: [`Self::can_present`] never says no.
	pub fn request_frame_when_presentable(&mut self) {
		self.request_frame();
	}

	/// Releases the launch screen only after a successful native present: the
	/// window driver reports each frame until one presented. A skipped first
	/// frame retries at the next refresh, not after a fixed delay.
	pub fn startup_frame(&mut self, presented: bool) {
		if !self.state.starting.get() {
			return;
		}
		if !presented {
			self.request_frame();
			return;
		}
		self.state.starting.set(false);
		// StencilActivity's pre-draw gate lives on the Java UI thread.
		on_ui_thread(&self.state.activity, "release the launch screen", |env, activity| {
			env.call_method(activity, jni_str!("firstFramePresented"), jni_sig!("()V"), &[])?;
			Ok(())
		});
	}

	/// Requests a frame after `seconds` (an earlier pending request wins).
	pub fn request_frame_after(&mut self, seconds: f64) {
		if seconds <= 0.0 {
			self.request_frame();
			return;
		}
		let due = now() + seconds;
		if self.state.due.get().is_none_or(|pending| due < pending) {
			self.state.due.set(Some(due));
		}
	}

	/// A handle other threads use to wake the app on the main thread
	/// ([`App::wake`](crate::App::wake)).
	pub fn proxy(&self) -> Proxy {
		Proxy {
			waker:  self.state.activity.create_waker(),
			queued: Arc::clone(&self.state.wake_queued),
		}
	}

	/// No-op: the system sizes the activity's window.
	pub const fn set_content_size(&mut self, _size: Size) {}

	/// No-op: the window has no material to trade for a blur.
	pub const fn set_backdrop(&mut self, _backdrop: Backdrop) {}

	/// Always `false`: the window is not resized live by a pointer.
	pub const fn live_resizing(&self) -> bool {
		false
	}

	/// Always `false`: the window has no full-screen mode of its own.
	pub const fn is_fullscreen(&self) -> bool {
		false
	}

	/// Always 0: there are no traffic lights.
	pub const fn traffic_lights_inset(&self) -> f64 {
		0.0
	}

	/// No-op: there is no titlebar.
	pub const fn set_titlebar_height(&mut self, _height: f64) {}

	/// No-op: the system draws the mouse pointer.
	pub const fn set_cursor(&mut self, _cursor: Cursor) {}

	/// No-op: see [`Self::set_cursor`].
	pub const fn hide_pointer(&mut self) {}

	/// No-op: the system places the window.
	pub const fn begin_window_drag(&mut self) {}

	/// No-op: there is no titlebar.
	pub const fn titlebar_double_click(&mut self) {}

	/// Focuses (`Some`) or blurs (`None`) the Android input connection.
	/// Keyboard commits arrive as [`Event::Text`](crate::Event::Text), and
	/// compositions as [`Event::Preedit`](crate::Event::Preedit). A finger
	/// tap shows the software keyboard; blurring hides it. Focus moving to
	/// another input ([`TextInput::element`]) restarts the connection.
	///
	/// The keyboard reads and edits the focused [`TextInput::field`]: its
	/// edits arrive as [`Event::SelectText`](crate::Event::SelectText)
	/// followed by the text, composition or Backspace that replaces the
	/// selection, and the app answers each with the field's new state before
	/// it returns. A prose field ([`TextInput::autocorrect`]) gets the
	/// keyboard's suggestions and autocorrection. Focus moving or the field's
	/// text or selection changing closes the edit menu.
	pub fn set_text_input(&mut self, input: Option<&TextInput>) {
		let edited = self.state.ime.set_field(
			input.and_then(|input| input.field.as_ref()),
			input.is_some_and(|input| input.autocorrect),
		);
		let element = input.map(|input| input.element);
		let was = self.state.text_input.replace(element);
		if element.is_none() || was.is_none() {
			self.state.touched.set(false);
		}
		self.state.sync_keyboard(false);
		self.state.ime.push_field(&self.state.activity);
		if edited || was != element {
			self.state.hide_edit_menu();
		}
	}

	/// A finger or pen tapped (a press that clicked, reported after the text
	/// input it focused): a finger's brings the software keyboard up over a
	/// focused field; a pan or long press reports none, so it brings none.
	pub fn tapped(&mut self, kind: crate::PointerType) {
		if kind == crate::PointerType::Touch {
			self.state.touched.set(true);
			self.state.sync_keyboard(true);
		}
	}

	/// Always `true`: the keyboard reads and edits the focused field
	/// ([`TextInput::field`]), so its suggestions replace the words it
	/// sees.
	pub const fn reads_text_fields(&self) -> bool {
		true
	}

	/// Shows the system's floating text toolbar beside `menu.rect` (view
	/// points) with the items it offers; a pick arrives as its
	/// [`Event::Command`](crate::Event::Command). The next touch closes it,
	/// as does a change of focus or of the field's text or selection
	/// ([`Self::set_text_input`]).
	pub fn show_edit_menu(&mut self, menu: &crate::EditMenu) {
		if !(menu.cut || menu.copy || menu.paste || menu.select_all) {
			self.state.hide_edit_menu();
			return;
		}
		let rect = menu.rect;
		let [left, top] = self.state.window_px(rect.x, rect.y);
		let [right, bottom] = self.state.window_px(rect.x + rect.w, rect.y + rect.h);
		let menu = *menu;
		self.state.edit_menu.set(true);
		on_ui_thread(&self.state.activity, "show the edit menu", move |env, activity| {
			env.call_method(activity, jni_str!("showEditMenu"), jni_sig!("(FFFFZZZZ)V"), &[
				JValue::Float(left),
				JValue::Float(top),
				JValue::Float(right),
				JValue::Float(bottom),
				JValue::Bool(menu.cut),
				JValue::Bool(menu.copy),
				JValue::Bool(menu.paste),
				JValue::Bool(menu.select_all),
			])?;
			Ok(())
		});
	}

	/// Magnifies the text around `at` (view points) above it, as a dragged
	/// selection handle does, or (`None`) stops: the system `Magnifier`,
	/// best effort (a window it cannot copy from shows none).
	pub fn show_loupe(&mut self, at: Option<crate::Point>) {
		let (shown, [x, y]) = match at {
			Some(at) => (true, self.state.window_px(at.x, at.y)),
			None => (false, [0.0, 0.0]),
		};
		on_ui_thread(&self.state.activity, "show the loupe", move |env, activity| {
			env.call_method(activity, jni_str!("showLoupe"), jni_sig!("(ZFF)V"), &[
				JValue::Bool(shown),
				JValue::Float(x),
				JValue::Float(y),
			])?;
			Ok(())
		});
	}

	/// No-op: nothing asks for handwriting targets
	/// ([`Event::FindTextFields`](crate::Event::FindTextFields)).
	pub const fn set_text_fields(&mut self, _fields: &[TextFieldFrame]) {}

	/// No-op: input methods compose into key presses' characters.
	pub const fn set_ime(&mut self, _on: bool) {}

	/// Keeps system-bar icons legible over the document's background.
	pub fn set_background(&mut self, color: stencil_color::Rgba) {
		let [r, g, b, _] = color.0;
		// Match iOS's status-bar contrast convention.
		let light = 0.2126 * r + 0.7152 * g + 0.0722 * b >= 0.5;
		if self.state.light_bars.replace(Some(light)) == Some(light) {
			return;
		}
		on_ui_thread(&self.state.activity, "set system-bar icon contrast", move |env, activity| {
			let window = env
				.call_method(activity, jni_str!("getWindow"), jni_sig!("()Landroid/view/Window;"), &[])?
				.l()?;
			let decor = env
				.call_method(&window, jni_str!("getDecorView"), jni_sig!("()Landroid/view/View;"), &[])?
				.l()?;
			let flags = env
				.call_method(&decor, jni_str!("getSystemUiVisibility"), jni_sig!("()I"), &[])?
				.i()?;
			// LIGHT_STATUS_BAR and LIGHT_NAVIGATION_BAR, supported on every
			// Android version we ship. Preserve layout/IME flags.
			const LIGHT_BARS: i32 = 0x2000 | 0x10;
			let flags = if light {
				flags | LIGHT_BARS
			} else {
				flags & !LIGHT_BARS
			};
			env.call_method(&decor, jni_str!("setSystemUiVisibility"), jni_sig!("(I)V"), &[
				JValue::Int(flags),
			])?;
			Ok(())
		});
	}

	/// No-op: the window stops above the navigation bar.
	pub const fn set_under_home_indicator(&mut self, _under: bool) {}

	/// Always 0: see [`Self::set_under_home_indicator`].
	pub const fn home_indicator(&self) -> f64 {
		0.0
	}

	/// The first Android clipboard item's coerced text. An empty string is
	/// distinct from an absent clip; unavailable or denied reads return `None`.
	pub fn clipboard_text(&self) -> Option<String> {
		super::clipboard::text(&self.state.activity)
	}

	/// Replaces the Android primary clip with plain text, including empty text.
	pub fn set_clipboard_text(&mut self, text: &str) {
		super::clipboard::set_text(&self.state.activity, text);
	}

	/// The first Android clipboard item's text and HTML. Images, files and
	/// arbitrary provider-backed formats are not transferred.
	pub fn clipboard(&self) -> ClipboardData {
		super::clipboard::read(&self.state.activity)
	}

	/// The actual primary clip's MIME types, including unsupported formats.
	pub fn clipboard_types(&self) -> Vec<String> {
		super::clipboard::types(&self.state.activity)
	}

	/// Requested, advertised `text/plain` and `text/html` values as UTF-8,
	/// in clipboard MIME order. Unsupported or unreadable values are omitted.
	pub fn clipboard_flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		super::clipboard::flavors(&self.state.activity, types)
	}

	/// Writes text and HTML together; equivalent UTF-8 custom flavors are
	/// accepted when the standard fields are absent. Empty data clears the
	/// primary clip. Images, files and other custom flavors are ignored and
	/// logged; unsupported-only data leaves the existing clip unchanged.
	pub fn set_clipboard(&mut self, data: &ClipboardData) {
		super::clipboard::write(&self.state.activity, data);
	}

	/// Always `false`: the system's animation scale is not read yet.
	pub const fn reduce_motion(&self) -> bool {
		false
	}

	/// Always `false`.
	pub const fn reduce_transparency(&self) -> bool {
		false
	}

	/// Always `false`: the system's high-contrast text is not read yet.
	pub const fn increase_contrast(&self) -> bool {
		false
	}

	/// Always `false`.
	pub const fn differentiate_without_color(&self) -> bool {
		false
	}

	/// Whether the night theme is in effect; changes arrive as
	/// [`Event::Appearance`](crate::Event::Appearance).
	pub fn dark_appearance(&self) -> bool {
		self.state.dark.get()
	}

	/// Always `false`: the host has no accessibility adapter on Android.
	pub const fn accessibility_active(&self) -> bool {
		false
	}

	/// Ignored: see [`accessibility_active`](Self::accessibility_active).
	pub fn update_accessibility(&mut self, update: accesskit::TreeUpdate) {
		drop(update);
	}

	/// The window menu (`None` removes it): no menu shows, but its
	/// accelerators apply to the keys the app leaves unconsumed.
	pub fn set_menu(&mut self, menu: Option<&Menu>) {
		let entries = menu
			.map_or_default(|menu| menu::resolve(menu, Target::Linux, &crate::app_identity().name));
		self.state.menu.replace(entries);
	}

	/// Closes at once: Android has no native context menu (the app draws
	/// its own, see [`end_drawn_menu`](Self::end_drawn_menu));
	/// [`Event::MenuClosed`](crate::Event::MenuClosed) follows.
	pub fn popup_menu(&mut self, _menu: &Menu, _at: Point) {
		self.state.post(Event::MenuClosed);
	}

	/// No-op: no native context menu is ever open (see
	/// [`popup_menu`](Self::popup_menu)).
	pub const fn close_popup_menu(&mut self) {}

	/// Ends a context menu the app drew in its document as a native one
	/// ends, after the current callback: the chosen row's
	/// [`Event::Menu`](crate::Event::Menu), or its Edit role as
	/// [`Event::Command`](crate::Event::Command) (other roles do nothing),
	/// then [`Event::MenuClosed`](crate::Event::MenuClosed). `None` ends it
	/// without a choice.
	pub fn end_drawn_menu(&mut self, chosen: Option<menu::Command>) {
		match chosen {
			Some(menu::Command::Id(id)) => self.state.post(Event::Menu(id)),
			Some(menu::Command::Role(role)) => {
				if let Some(edit) = super::input::edit_role(role) {
					self.state.post(Event::Command(edit));
				}
			},
			None => {},
		}
		self.state.post(Event::MenuClosed);
	}

	/// No-op: Android has no Dock.
	#[cfg(feature = "tray")]
	pub const fn set_dock_menu(&mut self, _menu: Option<&Menu>) {}

	/// No-op: the window always takes touches.
	pub const fn set_click_through(&mut self, _on: bool) {}

	/// No-op: Android has no status items.
	#[cfg(feature = "tray")]
	pub const fn set_tray(&mut self, _tray: Option<&Tray>) {}

	/// No-op: the window takes no system drops.
	pub const fn set_drop_operation(&mut self, _op: Option<DropOp>) {}

	/// Answers [`DialogResult::Open`] with nothing at once: the system file
	/// picker is not reached yet.
	pub fn open_dialog(&mut self, _dialog: &OpenDialog) -> DialogId {
		self.answer(DialogResult::Open { files: Vec::new(), blobs: Vec::new() })
	}

	/// Answers [`DialogResult::Save`] with `None` at once.
	pub fn save_dialog(&mut self, _dialog: &SaveDialog) -> DialogId {
		self.answer(DialogResult::Save(None))
	}

	/// Answers [`DialogResult::Written`] with an error at once.
	pub fn save_file(&mut self, _dialog: &SaveDialog, _contents: Contents) -> DialogId {
		self.answer(DialogResult::Written(Err(String::from(
			"saving files is not supported on Android yet",
		))))
	}

	/// Answers [`DialogResult::Message`] at once with the cancel button (else
	/// the default one): no alert shows yet.
	pub fn message_box(&mut self, message: &MessageBox) -> DialogId {
		let checked = message
			.checkbox
			.as_ref()
			.is_some_and(|(_, checked)| *checked);
		self.answer(DialogResult::Message {
			button: message.cancel.unwrap_or(message.default),
			checked,
		})
	}

	/// Posts the answer `result` to a new dialog.
	fn answer(&self, result: DialogResult) -> DialogId {
		let id = DialogId::next();
		self.state.post(Event::Dialog { id, result });
		id
	}

	/// Opening URLs is not supported yet.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	pub const fn open_url(&mut self, _url: &str) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// Opening paths is not supported.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	pub const fn open_path(&mut self, _path: &Path) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// Revealing paths is not supported.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	pub const fn reveal_path(&mut self, _path: &Path) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// Fails: Android has no trash (the free
	/// [`trash`](stencil_sys::trash::trash)).
	///
	/// # Errors
	/// Always.
	pub fn trash_path(&mut self, path: &Path) -> Result<(), HostError> {
		crate::host_trash::trash_path(path)
	}

	/// The share sheet is not reached yet.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	#[cfg(feature = "share")]
	pub const fn share(&mut self, _data: &ShareData, _anchor: Rect) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// No-op: phones have no system beep.
	pub const fn beep(&mut self) {}

	/// Whether the device has a vibrator (`Vibrator.hasVibrator`, asked at
	/// launch), without playing anything: [`HapticCapability::Available`] or
	/// [`HapticCapability::Unsupported`], or
	/// [`HapticCapability::Unverified`] when the question failed.
	pub const fn haptic_capability(&self) -> HapticCapability {
		self.haptic_capability
	}

	/// Performs `feedback` through `View.performHapticFeedback` on the decor
	/// view, with the closest `HapticFeedbackConstants` value for the
	/// device's API level (see [`HapticFeedback`] for the mapping). The
	/// user's touch-feedback setting is honored, never overridden; a
	/// refusal is logged, since the call runs on the Java UI thread after
	/// this returns.
	///
	/// # Errors
	/// [`HostError::Unsupported`] on devices without a vibrator.
	/// [`HapticOutcome::Submitted`] means handed to the UI thread, not felt.
	pub fn haptic(&mut self, feedback: HapticFeedback) -> Result<HapticOutcome, HostError> {
		if self.haptic_capability == HapticCapability::Unsupported {
			return Err(HostError::Unsupported);
		}
		haptics::perform(&self.state.activity, feedback);
		Ok(HapticOutcome::Submitted)
	}

	/// No-op: the app is in front whenever it can take input.
	pub const fn activate_app(&mut self) {}

	/// No-op: Home sends the app to the background.
	pub const fn hide_app(&mut self) {}

	/// Notifications are not posted yet.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	#[cfg(feature = "notifications")]
	pub const fn notify(&mut self, _notification: &Notification) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// No-op: see [`Self::notify`].
	#[cfg(feature = "notifications")]
	pub const fn remove_notification(&mut self, _id: &str) {}

	/// No-op: the system ends the activity.
	pub const fn quit(&mut self) {}

	/// No-op: the activity's one window is the system's to close.
	pub const fn close(&mut self) {}

	/// No-op: launchers badge apps from their notifications.
	pub const fn set_badge(&mut self, _text: Option<&str>) {}

	/// No-op: Android has no attention request.
	pub const fn request_attention(&mut self, _critical: bool) {}

	/// No-op: the app icon shows no progress.
	pub const fn set_progress(&mut self, _progress: Progress) {}

	/// No-op: the task's label is the manifest's.
	pub const fn set_title(&mut self, _title: &str) {}

	/// No-op: Android has no proxy icon.
	pub const fn set_represented_path(&mut self, _path: Option<&Path>) {}

	/// No-op: Android has no edited dot.
	pub const fn set_edited(&mut self, _edited: bool) {}

	/// No-op: Android keeps no recent documents per app.
	pub const fn add_recent_document(&mut self, _path: &Path) {}

	/// No-op: see [`add_recent_document`](Self::add_recent_document).
	pub const fn clear_recent_documents(&mut self) {}

	/// Global shortcuts do not exist on Android.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`].
	pub const fn register_global_shortcut(
		&mut self,
		_accelerator: Accelerator,
	) -> Result<(), HostError> {
		Err(HostError::Unsupported)
	}

	/// No-op: see [`register_global_shortcut`](Self::register_global_shortcut).
	pub const fn unregister_global_shortcut(&mut self, _accelerator: Accelerator) {}

	/// Always `None`: Android does not tell apps how long the user has been
	/// idle.
	pub const fn idle_seconds(&self) -> Option<f64> {
		None
	}

	/// Always `None`: the theme's accent is not read yet.
	pub const fn accent_color(&self) -> Option<stencil_color::Rgba> {
		None
	}

	/// The window's display: the window's bounds as its frame and work area,
	/// and its scale.
	pub fn displays(&self) -> Vec<Display> {
		let size = self.state.size.get();
		let frame =
			Rect::from(Rect64 { x: 0.0, y: 0.0, width: size.width, height: size.height });
		vec![Display { frame, work_area: frame, scale: self.state.scale.get(), primary: true }]
	}

	/// Where the mouse is while over the window; `None` for touches.
	pub fn cursor_position(&self) -> Option<Point> {
		self.state.mouse.get().map(Point::from)
	}

	/// Keeps the screen on while `Some` (`FLAG_KEEP_SCREEN_ON`); `None` lets
	/// it sleep again.
	pub fn prevent_sleep(&mut self, keep: Option<KeepAwake>) {
		let flag = WindowManagerFlags::KEEP_SCREEN_ON;
		tracing::debug!(prevented = keep.is_some(), "display sleep prevention set");
		if keep.is_some() {
			self
				.state
				.activity
				.set_window_flags(flag, WindowManagerFlags::empty());
		} else {
			self
				.state
				.activity
				.set_window_flags(WindowManagerFlags::empty(), flag);
		}
	}

	/// No-op: Android has no system-wide keyboard monitoring to guard
	/// against.
	pub const fn set_secure_input(&mut self, _on: bool) {}

	/// An id for a web view that never shows: web views are not embedded
	/// yet.
	#[cfg(feature = "webview")]
	pub fn create_webview(
		&mut self,
		_url: &str,
		_rect: Rect,
		_store: crate::WebStore<'_>,
		_proxy: Option<crate::WebProxy<'_>>,
	) -> WebViewId {
		WebViewId::next()
	}

	/// No-op: no page keeps website data here ([`Self::create_webview`]).
	#[cfg(feature = "webview")]
	pub const fn clear_web_data(&mut self, _store: crate::WebStore<'_>) {}

	/// Answers at once that Android cannot drive pages
	/// ([`WebCall`](crate::WebCall)).
	#[cfg(feature = "webview-drive")]
	pub fn webview_call(
		&mut self,
		_id: WebViewId,
		_call: u64,
		_op: crate::WebCall,
	) -> Option<Result<crate::WebAnswer, String>> {
		Some(crate::webcall::unsupported())
	}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn set_webview_visible(&mut self, _id: WebViewId, _visible: bool) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn webview_navigate(&mut self, _id: WebViewId, _url: &str) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn webview_go(&mut self, _id: WebViewId, _nav: WebNav) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn focus_webview(&mut self, _id: WebViewId, _on: bool) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn destroy_webview(&mut self, _id: WebViewId) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn place_webview(
		&mut self,
		_id: WebViewId,
		_rect: Rect,
		_look: Option<&crate::WebViewLook>,
	) {
	}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn order_webviews(&mut self, _order: &[WebViewId]) {}

	/// No-op: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub const fn webview_snapshot(&mut self, _id: WebViewId) {}

	/// Says the page has no Web Inspector: see [`Self::create_webview`].
	#[cfg(feature = "webview")]
	pub fn inspect_webview(&mut self, _id: WebViewId) -> Option<crate::WebInspector> {
		Some(crate::WebInspector::Unavailable(String::from("Web pages do not show on Android yet")))
	}

	/// No-op: there is no compositor transaction to open.
	pub const fn begin_geometry(&mut self) {}

	/// No-op: see [`Self::begin_geometry`].
	pub const fn commit_geometry(&mut self) {}

	/// Always `false`: no web view shows.
	#[cfg(feature = "webview")]
	pub const fn webviews_in_step(&self) -> bool {
		false
	}

	/// Always `false`: no web view shows.
	#[cfg(feature = "webview")]
	pub const fn webview_transforms(&self) -> bool {
		false
	}

	/// Always `false`: no web view shows.
	#[cfg(feature = "webview")]
	pub const fn webview_alpha(&self) -> bool {
		false
	}

	/// Always `false`: no web view shows.
	#[cfg(feature = "webview")]
	pub const fn webview_stills(&self) -> bool {
		false
	}

	/// When the event being delivered happened (seconds on
	/// [`now`](Self::now)'s clock): its motion or key event's time; `None`
	/// outside them.
	pub fn event_time(&self) -> Option<f64> {
		self.state.event_time.get()
	}

	/// Always empty: Android predicts no samples.
	pub const fn predicted(&self) -> Vec<crate::PointerSample> {
		Vec::new()
	}

	/// Raw touches for the touch sequence in progress: while `raw`, every
	/// further finger is a touch pointer of its own instead of a pinch or a
	/// two-finger swipe (see the iOS host's).
	pub fn set_raw_touches(&mut self, raw: bool) {
		self.state.fingers.borrow_mut().set_raw(raw);
	}
}

/// Wakes the app on the main thread from any thread.
///
/// A [`wake`](Self::wake) wakes the activity's looper unless a wake already
/// waits there; the app drains all of its pending work per wake.
#[derive(Clone)]
pub struct Proxy {
	/// Wakes the activity's looper.
	waker:  AndroidAppWaker,
	/// A wake waits for the loop; shared by every proxy.
	queued: Arc<AtomicBool>,
}

impl Proxy {
	/// Schedules [`App::wake`](crate::App::wake) on the main thread.
	pub fn wake(&self) {
		if !self.queued.swap(true, Ordering::AcqRel) {
			self.waker.wake();
		}
	}
}

impl std::fmt::Debug for Proxy {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("Proxy")
	}
}
