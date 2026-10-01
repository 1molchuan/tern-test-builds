//! WebKitGTK 4.1 (GTK 3), for systems without WPE WebKit: each page is a
//! `WebKitWebView` in a `GtkOffscreenWindow`, which GTK paints into an
//! image surface instead of a window. The window's `damage-event` says the
//! page drew; the surface's pixels go to the presenter as shared-memory
//! frames, one per acknowledged frame. Input is synthesized as `GdkEvent`s
//! and dispatched through `gtk_main_do_event`, as if GDK had read them.
//!
//! GDK opens its own Wayland connection (restricted to Wayland: the host is
//! a Wayland client, and only there is the offscreen surface known to be an
//! image surface); its source runs in the default main context the host's
//! loop drives, and the offscreen windows never map a surface on it.
//! Accelerated compositing (WebGL, composited layers) works into the
//! offscreen window as is: no environment changes are needed.
//!
//! GTK pop-ups cannot show from an offscreen window, so the context menu,
//! `<select>` pop-up menus and tooltips are suppressed (a `<select>` still
//! changes with the keyboard). File choosers and print dialogs open as
//! GTK's own windows on GDK's connection.

use std::{
	cell::{Cell, RefCell},
	collections::HashMap,
	ffi::{c_char, c_int, c_uint, c_void},
};

use wayland_client::protocol::wl_shm;

use super::{
	dl::{Library, api},
	engine::{Buttons, Frame, Input, Shm, Sink, TouchPhase, profile_dirs},
	glib::{self, Glib},
	webkit::{self, Report, View},
};
use crate::{MouseButton, conventions::Held, linux::now};

api! {
	/// GTK 3, GDK 3, cairo and the WebKitGTK-only functions (reached
	/// through WebKitGTK, which links them).
	struct Gtk {
		fn gdk_set_allowed_backends(*const c_char);
		fn gtk_disable_setlocale();
		fn gtk_init_check(*mut c_int, *mut *mut *mut c_char) -> c_int;
		fn gtk_offscreen_window_new() -> *mut c_void;
		fn gtk_offscreen_window_get_surface(*mut c_void) -> *mut c_void;
		fn gtk_container_add(*mut c_void, *mut c_void);
		fn gtk_widget_show(*mut c_void);
		fn gtk_widget_hide(*mut c_void);
		fn gtk_widget_destroy(*mut c_void);
		fn gtk_widget_grab_focus(*mut c_void);
		fn gtk_widget_set_size_request(*mut c_void, c_int, c_int);
		fn gtk_widget_get_window(*mut c_void) -> *mut c_void;
		fn gtk_main_do_event(*mut c_void);
		fn gtk_settings_get_default() -> *mut c_void;
		fn gdk_event_new(c_int) -> *mut c_void;
		fn gdk_event_free(*mut c_void);
		fn gdk_event_set_device(*mut c_void, *mut c_void);
		fn gdk_display_get_default() -> *mut c_void;
		fn gdk_display_get_default_seat(*mut c_void) -> *mut c_void;
		fn gdk_seat_get_pointer(*mut c_void) -> *mut c_void;
		fn gdk_seat_get_keyboard(*mut c_void) -> *mut c_void;
		fn cairo_surface_flush(*mut c_void);
		fn cairo_surface_get_type(*mut c_void) -> c_int;
		fn cairo_image_surface_get_format(*mut c_void) -> c_int;
		fn cairo_image_surface_get_data(*mut c_void) -> *mut u8;
		fn cairo_image_surface_get_width(*mut c_void) -> c_int;
		fn cairo_image_surface_get_height(*mut c_void) -> c_int;
		fn cairo_image_surface_get_stride(*mut c_void) -> c_int;
		fn webkit_website_data_manager_get_type() -> usize;
		fn webkit_web_context_new_with_website_data_manager(*mut c_void) -> *mut c_void;
		fn webkit_web_view_new_with_context(*mut c_void) -> *mut c_void;
		fn webkit_web_view_set_zoom_level(*mut c_void, f64);
		fn webkit_option_menu_close(*mut c_void);
		fn g_strdup(*const c_char) -> *mut c_char;
	}
}

/// `g_object_new`.
type ObjectNew = unsafe extern "C" fn(usize, *const c_char, ...) -> *mut c_void;
/// `g_object_get`.
type ObjectGet = unsafe extern "C" fn(*mut c_void, *const c_char, ...);

/// `GdkEventType`s.
mod kind {
	use std::ffi::c_int;

	/// `GDK_MOTION_NOTIFY`.
	pub const MOTION: c_int = 3;
	/// `GDK_BUTTON_PRESS`.
	pub const PRESS: c_int = 4;
	/// `GDK_BUTTON_RELEASE`.
	pub const RELEASE: c_int = 7;
	/// `GDK_KEY_PRESS`.
	pub const KEY_PRESS: c_int = 8;
	/// `GDK_KEY_RELEASE`.
	pub const KEY_RELEASE: c_int = 9;
	/// `GDK_ENTER_NOTIFY`.
	pub const ENTER: c_int = 10;
	/// `GDK_LEAVE_NOTIFY`.
	pub const LEAVE: c_int = 11;
	/// `GDK_FOCUS_CHANGE`.
	pub const FOCUS: c_int = 12;
	/// `GDK_SCROLL`.
	pub const SCROLL: c_int = 31;
}

/// `GdkModifierType` bits.
mod mask {
	use std::ffi::c_uint;

	/// `GDK_SHIFT_MASK`.
	pub const SHIFT: c_uint = 1;
	/// `GDK_CONTROL_MASK`.
	pub const CONTROL: c_uint = 1 << 2;
	/// `GDK_MOD1_MASK` (Alt).
	pub const ALT: c_uint = 1 << 3;
	/// `GDK_MOD4_MASK`, `GDK_SUPER_MASK` (the Super key, as GDK reports it)
	/// and `GDK_META_MASK` (what WebKit reads as `metaKey`).
	pub const META: c_uint = (1 << 6) | (1 << 26) | (1 << 28);
	/// `GDK_BUTTON1_MASK` (left).
	pub const LEFT: c_uint = 1 << 8;
	/// `GDK_BUTTON2_MASK` (middle).
	pub const MIDDLE: c_uint = 1 << 9;
	/// `GDK_BUTTON3_MASK` (right).
	pub const RIGHT: c_uint = 1 << 10;
}

/// `GDK_SCROLL_SMOOTH`.
const SCROLL_SMOOTH: c_int = 4;
/// `GDK_NOTIFY_NONLINEAR`.
const NOTIFY_NONLINEAR: c_int = 3;
/// `CAIRO_SURFACE_TYPE_IMAGE`.
const SURFACE_IMAGE: c_int = 0;
/// `CAIRO_FORMAT_ARGB32`.
const FORMAT_ARGB32: c_int = 0;
/// `CAIRO_FORMAT_RGB24`.
const FORMAT_RGB24: c_int = 1;

/// `GdkEventMotion` (`gdk_event_new` zeroes what is not set).
#[repr(C)]
struct MotionEvent {
	/// `GdkEventType`.
	kind:       c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:     *mut c_void,
	/// Sent rather than read from the display.
	send_event: i8,
	/// Milliseconds.
	time:       u32,
	/// Position in the window.
	x:          f64,
	/// Position in the window.
	y:          f64,
	/// Device axes.
	axes:       *mut f64,
	/// `GdkModifierType`.
	state:      c_uint,
	/// A hint (not every position).
	is_hint:    i16,
	/// `GdkDevice` (set through `gdk_event_set_device`).
	device:     *mut c_void,
	/// Position on the screen.
	x_root:     f64,
	/// Position on the screen.
	y_root:     f64,
}

/// `GdkEventButton`.
#[repr(C)]
struct ButtonEvent {
	/// `GdkEventType`.
	kind:       c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:     *mut c_void,
	/// Sent rather than read from the display.
	send_event: i8,
	/// Milliseconds.
	time:       u32,
	/// Position in the window.
	x:          f64,
	/// Position in the window.
	y:          f64,
	/// Device axes.
	axes:       *mut f64,
	/// `GdkModifierType` before the event.
	state:      c_uint,
	/// 1 left, 2 middle, 3 right.
	button:     c_uint,
	/// `GdkDevice` (set through `gdk_event_set_device`).
	device:     *mut c_void,
	/// Position on the screen.
	x_root:     f64,
	/// Position on the screen.
	y_root:     f64,
}

/// `GdkEventScroll`'s head.
#[repr(C)]
struct ScrollEvent {
	/// `GdkEventType`.
	kind:       c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:     *mut c_void,
	/// Sent rather than read from the display.
	send_event: i8,
	/// Milliseconds.
	time:       u32,
	/// Position in the window.
	x:          f64,
	/// Position in the window.
	y:          f64,
	/// `GdkModifierType`.
	state:      c_uint,
	/// `GdkScrollDirection`.
	direction:  c_int,
	/// `GdkDevice` (set through `gdk_event_set_device`).
	device:     *mut c_void,
	/// Position on the screen.
	x_root:     f64,
	/// Position on the screen.
	y_root:     f64,
	/// Smooth travel, in scroll units.
	delta_x:    f64,
	/// Smooth travel, in scroll units.
	delta_y:    f64,
}

/// `GdkEventKey`'s head.
#[repr(C)]
struct KeyEvent {
	/// `GdkEventType`.
	kind:             c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:           *mut c_void,
	/// Sent rather than read from the display.
	send_event:       i8,
	/// Milliseconds.
	time:             u32,
	/// `GdkModifierType`.
	state:            c_uint,
	/// The keysym.
	keyval:           c_uint,
	/// `string`'s length in bytes.
	length:           c_int,
	/// The text typed (`g_malloc`ed: the event frees it).
	string:           *mut c_char,
	/// The XKB keycode (evdev + 8).
	hardware_keycode: u16,
}

/// `GdkEventCrossing`'s head.
#[repr(C)]
struct CrossingEvent {
	/// `GdkEventType`.
	kind:       c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:     *mut c_void,
	/// Sent rather than read from the display.
	send_event: i8,
	/// The child window crossed.
	subwindow:  *mut c_void,
	/// Milliseconds.
	time:       u32,
	/// Position in the window.
	x:          f64,
	/// Position in the window.
	y:          f64,
	/// Position on the screen.
	x_root:     f64,
	/// Position on the screen.
	y_root:     f64,
	/// `GdkCrossingMode`.
	mode:       c_int,
	/// `GdkNotifyType`.
	detail:     c_int,
}

/// `GdkEventFocus`.
#[repr(C)]
struct FocusEvent {
	/// `GdkEventType`.
	kind:       c_int,
	/// The `GdkWindow` (a reference the event owns).
	window:     *mut c_void,
	/// Sent rather than read from the display.
	send_event: i8,
	/// Focus came in (1) or went out (0).
	focus_in:   i16,
}

/// WebKitGTK, loaded.
pub struct Engine {
	/// GLib.
	glib:     Glib,
	/// The shared WebKit API.
	webkit:   webkit::Api,
	/// GTK, GDK, cairo and the GTK-only WebKit functions.
	gtk:      Gtk,
	/// `g_object_new`.
	new:      ObjectNew,
	/// `g_object_get`.
	get:      ObjectGet,
	/// Web contexts by profile (kept for the process's life).
	contexts: RefCell<HashMap<String, usize>>,
}

impl Engine {
	/// Loads WebKitGTK 4.1 and starts GTK on GDK's own Wayland connection;
	/// fails when the library is missing or the display does not open.
	pub fn load() -> Result<Self, String> {
		let lib =
			Library::open(&[c"libwebkit2gtk-4.1.so.0"]).ok_or("libwebkit2gtk-4.1.so.0 not found")?;
		let gtk = Gtk::load(lib)?;
		let webkit = webkit::Api::load(lib)?;
		let new = lib.symbol(c"g_object_new").ok_or("missing g_object_new")?;
		let get = lib.symbol(c"g_object_get").ok_or("missing g_object_get")?;
		// SAFETY: the addresses of `g_object_new` and `g_object_get`, whose
		// variadic signatures the types declare.
		let (new, get) = unsafe {
			(
				std::mem::transmute::<*mut c_void, ObjectNew>(new),
				std::mem::transmute::<*mut c_void, ObjectGet>(get),
			)
		};
		let glib = Glib::load(lib)?;
		// SAFETY: once per process on the main thread, before anything else
		// of GTK; the host's C locale stays as it is; null arguments are
		// allowed.
		let started = unsafe {
			(gtk.gdk_set_allowed_backends)(c"wayland".as_ptr());
			(gtk.gtk_disable_setlocale)();
			(gtk.gtk_init_check)(std::ptr::null_mut(), std::ptr::null_mut()) != 0
		};
		if !started {
			return Err(String::from("GTK cannot open the Wayland display"));
		}
		Ok(Self { glib, webkit, gtk, new, get, contexts: RefCell::default() })
	}

	/// GLib.
	pub const fn glib(&'static self) -> &'static Glib {
		&self.glib
	}

	/// `profile`'s web context (made once), with its own website data
	/// manager keeping data and cache under [`profile_dirs`].
	fn context(&self, profile: Option<&str>) -> Result<*mut c_void, String> {
		let name = profile.unwrap_or_default().to_owned();
		if let Some(&context) = self.contexts.borrow().get(&name) {
			return Ok(context as *mut c_void);
		}
		let (data, cache) = profile_dirs(profile);
		let path =
			|dir: Option<std::path::PathBuf>| dir.map(|d| glib::c_string(&d.to_string_lossy()));
		let (data, cache) = (path(data), path(cache));
		let ptr = |s: &Option<std::ffi::CString>| s.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
		// SAFETY: the data manager type with its construct properties
		// (NUL-terminated directories, or null: WebKit's defaults), the list
		// NUL-terminated.
		let manager = unsafe {
			(self.new)(
				(self.gtk.webkit_website_data_manager_get_type)(),
				c"base-data-directory".as_ptr(),
				ptr(&data),
				c"base-cache-directory".as_ptr(),
				ptr(&cache),
				std::ptr::null::<c_char>(),
			)
		};
		if manager.is_null() {
			return Err(String::from("WebKitGTK cannot make a website data manager"));
		}
		// SAFETY: a live manager, which the context keeps a reference to;
		// ours is released.
		let context = unsafe {
			let context = (self.gtk.webkit_web_context_new_with_website_data_manager)(manager);
			self.glib.unref(manager);
			context
		};
		if context.is_null() {
			return Err(String::from("WebKitGTK cannot make a web context"));
		}
		self.contexts.borrow_mut().insert(name, context as usize);
		Ok(context)
	}

	/// A page in `profile`'s context, in its own offscreen window, shown
	/// (at 1 × 1 px until resized).
	pub fn page(
		&'static self,
		profile: Option<&str>,
		report: Report,
		sink: Sink,
	) -> Result<Page, String> {
		let context = self.context(profile)?;
		let gtk = &self.gtk;
		// SAFETY: a live context; the new view's floating reference is sunk
		// into one this function owns.
		let raw = unsafe {
			let raw = (gtk.webkit_web_view_new_with_context)(context);
			if raw.is_null() {
				return Err(String::from("WebKitGTK cannot make a web view"));
			}
			(self.glib.api.g_object_ref_sink)(raw)
		};
		// SAFETY: a new view of this engine, whose reference is handed over.
		let view = unsafe { View::new(&self.webkit, &self.glib, raw, report) };
		// SAFETY: plain GTK calls on a new toplevel and the live view; the
		// window keeps a reference to the view; the handlers match their
		// signals and use no data but the engine's table, which lives for
		// the process.
		let window = unsafe {
			let window = (gtk.gtk_offscreen_window_new)();
			if window.is_null() {
				return Err(String::from("GTK cannot make an offscreen window"));
			}
			(gtk.gtk_container_add)(window, raw);
			(gtk.gtk_widget_set_size_request)(raw, 1, 1);
			let context_menu: glib::Callback =
				std::mem::transmute(on_context_menu as unsafe extern "C" fn(_, _, _, _, _) -> _);
			self
				.glib
				.connect(raw, c"context-menu", context_menu, std::ptr::null_mut(), None);
			let option_menu: glib::Callback =
				std::mem::transmute(on_option_menu as unsafe extern "C" fn(_, _, _, _, _) -> _);
			self
				.glib
				.connect(raw, c"show-option-menu", option_menu, gtk_data(gtk), None);
			let tooltip: glib::Callback =
				std::mem::transmute(on_query_tooltip as unsafe extern "C" fn(_, _, _, _, _, _) -> _);
			self
				.glib
				.connect(raw, c"query-tooltip", tooltip, std::ptr::null_mut(), None);
			window
		};
		let state = Box::new(State {
			gtk,
			window,
			sink,
			visible: Cell::new(true),
			dirty: Cell::new(false),
			ready: Cell::new(true),
		});
		let window = Window { engine: self, raw: window, state: (&raw const *state).cast_mut() };
		// SAFETY: a live window; the handler matches `damage-event` and
		// `state` lives until `Window`'s drop disconnects it.
		unsafe {
			let damage: glib::Callback =
				std::mem::transmute(on_damage as unsafe extern "C" fn(_, _, _) -> _);
			self
				.glib
				.connect(window.raw, c"damage-event", damage, window.state.cast(), None);
			(gtk.gtk_widget_show)(raw);
			(gtk.gtk_widget_show)(window.raw);
			(gtk.gtk_widget_grab_focus)(raw);
		}
		Ok(Page {
			engine: self,
			view,
			window,
			state,
			size: Cell::new((1.0, 1.0)),
			inside: Cell::new(false),
			touch: Cell::new(None),
			skew: Cell::new(0),
			press: Cell::new(0),
		})
	}
}

/// `gtk` as handler data (the engine's table lives for the process).
const fn gtk_data(gtk: &'static Gtk) -> *mut c_void {
	(&raw const *gtk).cast_mut().cast()
}

/// What the window's `damage-event` handler reaches.
struct State {
	/// GTK.
	gtk:     &'static Gtk,
	/// The offscreen window.
	window:  *mut c_void,
	/// Where frames go.
	sink:    Sink,
	/// The window is shown (hidden, its surface is cleared: no frames).
	visible: Cell<bool>,
	/// The page drew since the last frame delivered.
	dirty:   Cell<bool>,
	/// The presenter showed the last frame delivered (or none was).
	ready:   Cell<bool>,
}

impl State {
	/// The page drew: delivers it now if the presenter is ready.
	fn damaged(&self) {
		self.dirty.set(true);
		if self.ready.get() {
			self.deliver();
		}
	}

	/// Hands the window's surface to the presenter (copied during the
	/// call), unless there is none yet or the window is hidden.
	fn deliver(&self) {
		if !self.visible.get() {
			return;
		}
		let gtk = self.gtk;
		// SAFETY: a live offscreen window; its surface (owned by the window)
		// is flushed before its pixels are read, all on this thread.
		unsafe {
			let surface = (gtk.gtk_offscreen_window_get_surface)(self.window);
			if surface.is_null() || (gtk.cairo_surface_get_type)(surface) != SURFACE_IMAGE {
				return;
			}
			let format = match (gtk.cairo_image_surface_get_format)(surface) {
				FORMAT_ARGB32 => wl_shm::Format::Argb8888,
				FORMAT_RGB24 => wl_shm::Format::Xrgb8888,
				_ => return,
			};
			(gtk.cairo_surface_flush)(surface);
			let data = (gtk.cairo_image_surface_get_data)(surface);
			let width = (gtk.cairo_image_surface_get_width)(surface);
			let height = (gtk.cairo_image_surface_get_height)(surface);
			let stride = (gtk.cairo_image_surface_get_stride)(surface);
			let (Ok(width), Ok(height), Ok(stride)) =
				(u32::try_from(width), u32::try_from(height), u32::try_from(stride))
			else {
				return;
			};
			if data.is_null() || width == 0 || height == 0 {
				return;
			}
			self.dirty.set(false);
			self.ready.set(false);
			let data = std::slice::from_raw_parts(data, stride as usize * height as usize);
			(self.sink.frame)(Frame::Shm(Shm { width, height, stride, format, data }));
		}
	}
}

/// The offscreen window, destroyed (with the view in it) on drop.
struct Window {
	/// The engine.
	engine: &'static Engine,
	/// The `GtkOffscreenWindow`.
	raw:    *mut c_void,
	/// Its `damage-event` handler's data.
	state:  *mut State,
}

impl Drop for Window {
	fn drop(&mut self) {
		// SAFETY: the toplevel GTK owns, alive until destroyed here; with the
		// handler gone nothing reads `state`.
		unsafe {
			self
				.engine
				.glib
				.disconnect_data(self.raw, self.state.cast());
			(self.engine.gtk.gtk_widget_destroy)(self.raw);
		}
	}
}

/// One WebKitGTK page.
pub struct Page {
	/// The engine.
	engine: &'static Engine,
	/// The view (dropped first, releasing its reference).
	view:   View,
	/// Its window (destroyed next, which destroys the view).
	window: Window,
	/// The damage handler's state (freed last).
	state:  Box<State>,
	/// The view's size in device px.
	size:   Cell<(f64, f64)>,
	/// The pointer is over the page (it was told so).
	inside: Cell<bool>,
	/// The touch driving the pointer.
	touch:  Cell<Option<i32>>,
	/// Milliseconds the events' clock runs ahead of `CLOCK_MONOTONIC`.
	skew:   Cell<u32>,
	/// The last button press's time.
	press:  Cell<u32>,
}

impl Page {
	/// The shared view.
	pub const fn view(&self) -> &View {
		&self.view
	}

	/// Lays out at `width` × `height` CSS px at `scale` device px per CSS
	/// px: the view is the device-px size and zoomed by `scale`, so frames
	/// are device px and the page's viewport (and `devicePixelRatio`)
	/// follow.
	pub fn resize(&self, width: u32, height: u32, scale: f64) {
		let device = |css: u32| (f64::from(css) * scale).round().max(1.0);
		let (w, h) = (device(width), device(height));
		self.size.set((w, h));
		let gtk = &self.engine.gtk;
		// SAFETY: the live view; the offscreen window takes its size.
		#[allow(clippy::cast_possible_truncation, reason = "whole device px of a view")]
		unsafe {
			(gtk.gtk_widget_set_size_request)(self.view.raw(), w as c_int, h as c_int);
			(gtk.webkit_web_view_set_zoom_level)(self.view.raw(), scale);
		}
	}

	/// Shows or hides the window: hidden, the view is unmapped, so WebKit
	/// stops drawing (and throttles the page) until shown again.
	pub fn set_visible(&self, visible: bool) {
		let gtk = &self.engine.gtk;
		let call = if visible {
			gtk.gtk_widget_show
		} else {
			gtk.gtk_widget_hide
		};
		self.state.visible.set(visible);
		// SAFETY: the live window.
		unsafe { call(self.window.raw) };
	}

	/// Gives the view keyboard focus and its window the focus a focused
	/// toplevel has (`true`), or takes the window's away.
	pub fn set_focused(&self, focused: bool) {
		let gtk = &self.engine.gtk;
		if focused {
			// SAFETY: the live view.
			unsafe { (gtk.gtk_widget_grab_focus)(self.view.raw()) };
		}
		let Some(event) = self.event(kind::FOCUS, self.window.raw, false) else {
			return;
		};
		// SAFETY: a focus-change event.
		unsafe { (*event.cast::<FocusEvent>()).focus_in = i16::from(focused) };
		self.send(event);
	}

	/// Feeds `input` to the page as GDK events. Touches drive the pointer
	/// (the first finger down presses the left button), as GDK does for
	/// widgets without touch support: WebKitGTK only takes touch events
	/// from a seat with a touchscreen, which GDK's connection may not have.
	pub fn input(&self, input: &Input) {
		match *input {
			Input::Motion { x, y, buttons, held } => {
				if !self.inside.replace(true) {
					self.crossing(kind::ENTER, x, y);
				}
				let Some(event) = self.event(kind::MOTION, self.view.raw(), true) else {
					return;
				};
				// SAFETY: a motion event.
				unsafe {
					let motion = &mut *event.cast::<MotionEvent>();
					motion.time = self.clock();
					(motion.x, motion.y) = (x, y);
					motion.state = state(held, buttons);
					(motion.x_root, motion.y_root) = (x, y);
				}
				self.send(event);
			},
			Input::Button { x, y, button, pressed, buttons, clicks, held } => {
				let (number, bit) = match button {
					MouseButton::Left => (1, 1),
					MouseButton::Right => (3, 2),
					MouseButton::Middle => (2, 4),
				};
				let kind = if pressed { kind::PRESS } else { kind::RELEASE };
				let time = if pressed {
					self.press_time(clicks)
				} else {
					self.clock()
				};
				let before = if pressed {
					buttons & !bit
				} else {
					buttons | bit
				};
				let Some(event) = self.event(kind, self.view.raw(), true) else {
					return;
				};
				// SAFETY: a button event.
				unsafe {
					let press = &mut *event.cast::<ButtonEvent>();
					press.time = time;
					(press.x, press.y) = (x, y);
					press.state = state(held, before);
					press.button = number;
					(press.x_root, press.y_root) = (x, y);
				}
				self.send(event);
			},
			Input::Leave => {
				if self.inside.replace(false) {
					self.crossing(kind::LEAVE, -1.0, -1.0);
				}
			},
			Input::Scroll { x, y, dx, dy, held } => {
				// WebKitGTK scrolls a smooth unit by the view's size (device
				// px) to the power 2/3, as GTK's own scrolling does.
				let (w, h) = self.size.get();
				let Some(event) = self.event(kind::SCROLL, self.view.raw(), true) else {
					return;
				};
				// SAFETY: a scroll event.
				unsafe {
					let scroll = &mut *event.cast::<ScrollEvent>();
					scroll.time = self.clock();
					(scroll.x, scroll.y) = (x, y);
					(scroll.x_root, scroll.y_root) = (x, y);
					scroll.state = state(held, 0);
					scroll.direction = SCROLL_SMOOTH;
					scroll.delta_x = dx / w.powf(2.0 / 3.0);
					scroll.delta_y = dy / h.powf(2.0 / 3.0);
				}
				self.send(event);
			},
			Input::Key { code, sym, pressed, ref text, held } => {
				let kind = if pressed {
					kind::KEY_PRESS
				} else {
					kind::KEY_RELEASE
				};
				let Some(event) = self.event(kind, self.window.raw, false) else {
					return;
				};
				let text = glib::c_string(text.as_deref().unwrap_or_default());
				// SAFETY: a key event, which frees the copied text.
				unsafe {
					let key = &mut *event.cast::<KeyEvent>();
					key.time = self.clock();
					key.state = state(held, 0);
					key.keyval = sym;
					key.string = (self.engine.gtk.g_strdup)(text.as_ptr());
					key.length = c_int::try_from(text.as_bytes().len()).unwrap_or(0);
					key.hardware_keycode = u16::try_from(code + 8).unwrap_or(0);
				}
				self.send(event);
			},
			Input::Touch { id, phase, x, y } => {
				let held = Held::default();
				let button = |pressed: bool| Input::Button {
					x,
					y,
					button: MouseButton::Left,
					pressed,
					buttons: u8::from(pressed),
					clicks: 1,
					held,
				};
				match phase {
					TouchPhase::Down if self.touch.get().is_none() => {
						self.touch.set(Some(id));
						self.input(&Input::Motion { x, y, buttons: 0, held });
						self.input(&button(true));
					},
					TouchPhase::Motion if self.touch.get() == Some(id) => {
						self.input(&Input::Motion { x, y, buttons: 1, held });
					},
					TouchPhase::Up if self.touch.get() == Some(id) => {
						self.touch.set(None);
						self.input(&button(false));
					},
					_ => {},
				}
			},
		}
	}

	/// The presenter showed the last frame: the next goes out now if the
	/// page drew meanwhile.
	pub fn frame_done(&self) {
		self.state.ready.set(true);
		if self.state.dirty.get() {
			self.state.deliver();
		}
	}

	/// Nothing to release: frames are copied while delivered.
	#[allow(clippy::unused_self, reason = "both engines' pages take it")]
	pub const fn release(&self, _key: usize) {}

	/// A new event of `kind` on `window`'s `GdkWindow`, with the seat's
	/// pointer (`pointer`) or keyboard as its device, if there is a seat;
	/// `None` while the window is unrealized.
	fn event(&self, kind: c_int, widget: *mut c_void, pointer: bool) -> Option<*mut c_void> {
		let gtk = &self.engine.gtk;
		// SAFETY: a live widget; the event takes a reference to the window
		// (`gdk_event_free` releases it); the device is the default
		// display's (a seat-less display gives none).
		unsafe {
			let window = (gtk.gtk_widget_get_window)(widget);
			if window.is_null() {
				return None;
			}
			let event = (gtk.gdk_event_new)(kind);
			let any = &mut *event.cast::<FocusEvent>();
			any.window = (self.engine.glib.api.g_object_ref)(window);
			any.send_event = 1;
			let display = (gtk.gdk_display_get_default)();
			let seat = if display.is_null() {
				std::ptr::null_mut()
			} else {
				(gtk.gdk_display_get_default_seat)(display)
			};
			if !seat.is_null() {
				let device = if pointer {
					(gtk.gdk_seat_get_pointer)(seat)
				} else {
					(gtk.gdk_seat_get_keyboard)(seat)
				};
				if !device.is_null() {
					(gtk.gdk_event_set_device)(event, device);
				}
			}
			Some(event)
		}
	}

	/// Sends an enter or leave event at `(x, y)`.
	fn crossing(&self, kind: c_int, x: f64, y: f64) {
		let Some(event) = self.event(kind, self.view.raw(), true) else {
			return;
		};
		// SAFETY: a crossing event.
		unsafe {
			let crossing = &mut *event.cast::<CrossingEvent>();
			crossing.time = self.clock();
			(crossing.x, crossing.y) = (x, y);
			(crossing.x_root, crossing.y_root) = (x, y);
			crossing.detail = NOTIFY_NONLINEAR;
		}
		self.send(event);
	}

	/// Dispatches `event` as if GDK had read it, then frees it.
	fn send(&self, event: *mut c_void) {
		let gtk = &self.engine.gtk;
		// SAFETY: a complete event this page made and owns.
		unsafe {
			(gtk.gtk_main_do_event)(event);
			(gtk.gdk_event_free)(event);
		}
	}

	/// The events' clock: `CLOCK_MONOTONIC` in milliseconds (GDK's 32 bits,
	/// wrapping), plus the skew presses added.
	fn clock(&self) -> u32 {
		#[allow(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "GDK's wrapping milliseconds"
		)]
		let ms = (now() * 1000.0) as u64 as u32;
		ms.wrapping_add(self.skew.get())
	}

	/// A press's time, such that WebKitGTK (which counts clicks itself, by
	/// GTK's double-click time) counts what the host did: a first click
	/// within the double-click time of the last press moves the clock past
	/// it.
	fn press_time(&self, clicks: u32) -> u32 {
		let mut time = self.clock();
		let since = time.wrapping_sub(self.press.get());
		if clicks <= 1 {
			let double = self.double_click_time();
			if since < double {
				self
					.skew
					.set(self.skew.get().wrapping_add(double - since + 1));
				time = self.clock();
			}
		}
		self.press.set(time);
		time
	}

	/// GTK's double-click time in milliseconds.
	fn double_click_time(&self) -> u32 {
		let mut time: c_int = 400;
		// SAFETY: GTK's settings object and an `int` property, the list
		// NUL-terminated.
		unsafe {
			let settings = (self.engine.gtk.gtk_settings_get_default)();
			if !settings.is_null() {
				(self.engine.get)(
					settings,
					c"gtk-double-click-time".as_ptr(),
					&raw mut time,
					std::ptr::null::<c_char>(),
				);
			}
		}
		u32::try_from(time).unwrap_or(0)
	}
}

/// GDK's modifier state for `held` and the `buttons` down.
fn state(held: Held, buttons: Buttons) -> c_uint {
	let bits = [
		(held.shift, mask::SHIFT),
		(held.ctrl, mask::CONTROL),
		(held.alt, mask::ALT),
		(held.meta, mask::META),
		(buttons & 1 != 0, mask::LEFT),
		(buttons & 2 != 0, mask::RIGHT),
		(buttons & 4 != 0, mask::MIDDLE),
	];
	bits
		.iter()
		.filter(|(on, _)| *on)
		.fold(0, |state, (_, bit)| state | bit)
}

/// The window's `damage-event`: the page drew into the offscreen surface.
unsafe extern "C" fn on_damage(
	_window: *mut c_void,
	_event: *mut c_void,
	data: *mut c_void,
) -> c_int {
	// SAFETY: the data connected with the handler, alive while connected.
	unsafe { (*data.cast::<State>()).damaged() };
	0
}

/// `context-menu`: suppressed (GTK menus cannot pop up from an offscreen
/// window).
const unsafe extern "C" fn on_context_menu(
	_view: *mut c_void,
	_menu: *mut c_void,
	_event: *mut c_void,
	_hit: *mut c_void,
	_data: *mut c_void,
) -> c_int {
	1
}

/// `show-option-menu`: a `<select>`'s pop-up is closed at once (it cannot
/// show from an offscreen window); the keyboard still changes the choice.
unsafe extern "C" fn on_option_menu(
	_view: *mut c_void,
	menu: *mut c_void,
	_event: *mut c_void,
	_rect: *mut c_void,
	data: *mut c_void,
) -> c_int {
	// SAFETY: the engine's table connected with the handler, and the live
	// menu WebKit passes.
	unsafe { ((*data.cast::<Gtk>()).webkit_option_menu_close)(menu) };
	1
}

/// `query-tooltip`: no tooltip (it cannot show from an offscreen window).
const unsafe extern "C" fn on_query_tooltip(
	_widget: *mut c_void,
	_x: c_int,
	_y: c_int,
	_keyboard: c_int,
	_tooltip: *mut c_void,
	_data: *mut c_void,
) -> c_int {
	0
}
