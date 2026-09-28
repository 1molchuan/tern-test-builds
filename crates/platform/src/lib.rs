//! Host for Stencil: a surface to render into, a frame clock, input (mouse,
//! trackpad and its gestures, pen, touch, keyboard, IME), cursors, clipboard
//! and accessibility/appearance signals, behind one API on every target.
//!
//! - macOS: [`run`] owns the AppKit event loop, opens the first window (by
//!   default with the native traffic lights integrated into the app's topbar;
//!   optionally frameless, vibrancy-backed and floating) with a
//!   `CAMetalLayer`-backed view, and drives an [`App`] per window until the
//!   last window closes. `Host::open_window` opens further windows, each driven
//!   by its own [`App`] and reachable through a `Window` handle. Input is
//!   the mouse and trackpad (phased scrolls; pinch, rotate, smart-magnify,
//!   swipe and Force Touch pressure gestures) and tablet pens (pressure,
//!   tilt); Macs have no touch screens, so touch pointers never arrive.
//!   Menus are native: each window's menu bar (shown while it is key),
//!   context menus, the Dock menu and status items. Each window's
//!   accessibility tree is exposed to `VoiceOver` through AccessKit's
//!   `NSAccessibility` adapter.
//!   Drag and drop is AppKit's: windows accept files (paths), URLs and text
//!   dragged from other apps (promised files are not read), and
//!   `Host::start_drag` runs an `NSDraggingSession` out to Finder, other apps
//!   or the app's own windows. Dialogs are sheets on the window
//!   (`NSOpenPanel`, `NSSavePanel`, `NSAlert`); `NSWorkspace` and
//!   `NSFileManager` open, reveal and trash files; notifications go through
//!   `UNUserNotificationCenter` (bundled apps only); the clipboard is the
//!   general `NSPasteboard` with text, HTML, image and file flavors. The
//!   Dock tile shows the badge, attention bounces and a progress bar drawn
//!   over the app icon; recent documents go to `NSDocumentController`
//!   (listed in the Dock menu of bundled apps). Files and URLs the system
//!   opens with the app (`application:openURLs:`) and forwarded second
//!   launches reach the key (or first) window. Global shortcuts are Carbon
//!   hot keys; sleep, wake, screen lock, accent-color and display changes
//!   are observed through `NSWorkspace`, distributed and `NSApplication`
//!   notifications, idle time comes from `CGEventSource`, and `IOKit` power
//!   assertions keep the system or display awake.
//! - Windows: [`run`] owns the Win32 message loop, creates one
//!   per-monitor-DPI-aware window with the native title bar (and the app's
//!   native menu bar, context menus and notification-area icon), and drives
//!   an [`App`] until the window closes. Input is the mouse and touchpad
//!   (wheel steps; pinches as phaseless Ctrl+wheel magnify steps) plus pen
//!   and touch contacts from `WM_POINTER*` messages (pressure, pen tilt);
//!   touch pinch and rotate are the document's to recognize from the
//!   touches. Its accessibility tree is exposed to
//!   Narrator and other UI Automation clients through AccessKit's Windows
//!   adapter. Drag and drop goes through OLE: the window is a drop target for
//!   files, text and URLs from other apps, and `Host::start_drag` runs
//!   `DoDragDrop` with a shell data object and drag image. Dialogs are
//!   modal, owned by the window (`IFileOpenDialog`, `IFileSaveDialog`, task
//!   dialogs); the shell opens, reveals and recycles files; notifications
//!   are `WinRT` toasts under an `AppUserModelID` derived from the
//!   executable's name; the clipboard carries text, HTML (`CF_HTML`),
//!   images (PNG and DIBs) and files (`CF_HDROP`). The taskbar
//!   button shows progress and a drawn badge overlay (`ITaskbarList3`) and
//!   flashes for attention; recent documents feed the Jump List; global
//!   shortcuts are hot keys (`RegisterHotKey`); sleep, wake, lock and unlock,
//!   accent-color and display changes come from window messages. There is no
//!   represented file or edited dot, and files and URLs the system opens the
//!   app with arrive on the command line (with [`single_instance`], as
//!   `Event::SecondInstance`), not as `Event::OpenFiles`/`Event::OpenUrl`.
//! - wasm32: [`run`] attaches to an HTML canvas and returns a [`Mount`]; the
//!   browser's event loop drives the [`App`] until it is unmounted. The
//!   window menu has no visible bar (its accelerators apply), context menus
//!   are an HTML overlay drawn by the host, and there is no Dock menu or
//!   tray. Input comes from DOM pointer events (mouse, pen and touch with
//!   pressure and tilt), wheel events (pinches as phaseless Ctrl+wheel
//!   magnify steps) and Safari's phased pinch and rotate `GestureEvent`s.
//!   The accessibility tree is mirrored into transparent ARIA elements
//!   over the canvas (always active: pages cannot detect screen readers),
//!   whose activation and focus arrive as accessibility actions. Drops onto
//!   the canvas arrive through HTML5 drag events with file contents as
//!   [`Blob`]s (pages see no paths; `Event::Drop` comes once they are read);
//!   `Host::start_drag` works from a press (browsers start drags themselves)
//!   and carries text and URLs out. The app badge uses the Badging API,
//!   keeping awake the Screen Wake Lock API, the accent color the CSS
//!   `AccentColor` keyword, and the screen is the one display; global
//!   shortcuts, idle time, the cursor position, power events and
//!   Dock/taskbar/recent-document state have no web source. The open dialog
//!   is the browser's file chooser (contents as [`Blob`]s, no folders),
//!   `Host::save_file` the File System Access save picker or a download,
//!   message boxes an in-page modal like the context menu; notifications use
//!   the Notification API, the clipboard's text, HTML and images come from
//!   the last paste and go out through the copy event or the Clipboard API,
//!   and URLs open in a new tab (paths cannot be opened, revealed or
//!   trashed).
//!
//! Everything happens on the main thread; the app receives a [`Host`] handle
//! in every callback.
// Unix-domain sockets for the single-instance handoff on Windows.
#![cfg_attr(windows, feature(windows_unix_domain_sockets))]

#[cfg(not(any(target_os = "macos", windows, target_arch = "wasm32")))]
compile_error!("stencil-platform supports macOS, Windows and wasm32 only");

mod accelerator;
mod associations;
#[cfg_attr(
	target_os = "macos",
	allow(dead_code, reason = "AppKit resolves input itself; macOS uses only the keymap and key characters")
)]
mod conventions;
mod dialog;
mod drag;
mod identity;
mod input;
mod instance;
mod menu;
mod plist;
pub mod secrets;
mod share;
pub mod spelling;
mod system;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(windows)]
mod win;

/// The accessibility tree vocabulary of [`Host::update_accessibility`] and
/// [`Event::AccessibilityAction`].
pub use accesskit;
pub use accelerator::{AccelMods, Accelerator, AcceleratorError};
pub use associations::{
	Associations, FileRole, FileType, Launch, OPEN_FILE_FLAG, OPEN_URL_FLAG, UrlScheme, info_plist,
	is_default_for_scheme, register as register_associations, split_launch,
	unregister as unregister_associations,
};
pub use identity::{AppIdentity, app_identity, set_app_identity};
pub use share::{ShareData, ShareMenu};
pub use dialog::{
	Contents, DialogId, DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, Pick, SaveDialog,
};
pub use drag::{Blob, DragData, DragKinds, DragOps, DropOp};
pub use instance::single_instance;
pub use system::{ClipboardData, Display, HostError, KeepAwake, Notification, PowerEvent, Progress};
pub use input::{
	Cursor, EditCommand, Event, Key, Modifiers, MouseButton, Pointer, PointerKind, ScrollPhase,
	SwipeDirection,
};
pub use menu::{Action, Check, Image, Menu, MenuItem, Role, RoleItem, Submenu, SubmenuKind, Tray};
#[cfg(target_os = "macos")]
pub use mac::{Host, Proxy, Window};
#[cfg(target_arch = "wasm32")]
pub use web::{Host, Mount, Proxy};
#[cfg(windows)]
pub use win::{Host, Proxy};

/// Width and height in points (top-left origin coordinate space).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
	/// Horizontal extent in points.
	pub width:  f64,
	/// Vertical extent in points.
	pub height: f64,
}

/// A position in view points, origin at the top-left corner of the view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
	/// Distance from the left edge.
	pub x: f64,
	/// Distance from the top edge.
	pub y: f64,
}

/// An axis-aligned rectangle in view points (top-left origin).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
	/// Left edge.
	pub x:      f64,
	/// Top edge.
	pub y:      f64,
	/// Width.
	pub width:  f64,
	/// Height.
	pub height: f64,
}

/// Configuration of a window: the first one, opened by [`run`], and on macOS
/// the ones opened through `Host::open_window`.
///
/// On the web only `background` applies: the page lays out the canvas. On
/// Windows the title bar is native, so `titlebar_height`,
/// `traffic_lights_x`, `chrome`, `resizable`, `material`, `level`, `visible`
/// and `position` do not apply.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
	/// Window title (hidden in the titlebar, shown in Mission Control and the
	/// Window menu).
	pub title:            String,
	/// Initial content size in points.
	pub size:             Size,
	/// Minimum content size in points.
	pub min_size:         Size,
	/// Window background as sRGB components in `0..=1` (`[r, g, b, a]`), shown
	/// before the first frame and behind the titlebar.
	pub background:       [f64; 4],
	/// Height of the app's topbar; the traffic lights are centered in it.
	pub titlebar_height:  f64,
	/// Left edge of the close button in points from the window's left edge.
	pub traffic_lights_x: f64,
	/// Window chrome: traffic lights integrated into the app's topbar, or
	/// none at all.
	pub chrome:           Chrome,
	/// Whether the user can resize the window.
	pub resizable:        bool,
	/// Vibrancy behind the content (macOS). `Some` makes the window, the view
	/// and its `CAMetalLayer` non-opaque over a clear background (ignoring
	/// `background`), so the app's translucent pixels show the material;
	/// render into a non-opaque swapchain. `Host::set_material_clip` limits
	/// the material to an animated rounded rect.
	pub material:         Option<Material>,
	/// Stacking level (macOS).
	pub level:            Level,
	/// Whether the window is shown when opened; hidden windows are shown
	/// later through `Window::show` (macOS).
	pub visible:          bool,
	/// Top-left corner of the window frame in screen points (origin at the
	/// top-left of the primary screen, y down); `None` centers the window
	/// (macOS).
	pub position:         Option<Point>,
}

/// Window chrome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chrome {
	/// The native traffic lights sit inside the app's topbar
	/// (`titlebar_height`, `traffic_lights_x`); the app draws everything
	/// else.
	#[default]
	Integrated,
	/// No traffic lights (Electron `frame: false`): still a titled,
	/// rounded-corner, shadowed window that can become key, whose whole
	/// content the app draws. Moving it is up to the app
	/// (`Host::begin_window_drag`).
	None,
}

/// macOS vibrancy material behind a window's content (`NSVisualEffectView`,
/// blending behind the window, always active).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
	/// `NSVisualEffectMaterialSidebar`.
	Sidebar,
	/// `NSVisualEffectMaterialHUDWindow`.
	Hud,
}

/// Window stacking level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
	/// Regular application window.
	#[default]
	Normal,
	/// Above regular windows (`NSFloatingWindowLevel`; Electron
	/// `alwaysOnTop`).
	Floating,
}

impl Default for WindowOptions {
	fn default() -> Self {
		Self {
			title:            String::from("Stencil"),
			size:             Size { width: 1440.0, height: 900.0 },
			min_size:         Size { width: 720.0, height: 480.0 },
			background:       [1.0, 1.0, 1.0, 1.0],
			titlebar_height:  56.0,
			traffic_lights_x: 18.0,
			chrome:           Chrome::Integrated,
			resizable:        true,
			material:         None,
			level:            Level::Normal,
			visible:          true,
			position:         None,
		}
	}
}

/// Timing of a frame, in seconds on the host clock ([`Host::now`]:
/// `CACurrentMediaTime` on macOS, `QueryPerformanceCounter` on Windows,
/// `performance.now()` on the web).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTime {
	/// When the frame callback started.
	pub now:    f64,
	/// When the frame is expected to reach the display (the display link's
	/// `targetTimestamp`, or the frame's start plus one refresh interval on
	/// Windows and the web; equals `now` for synchronous resize frames).
	pub target: f64,
}

/// The application driven by the host. All callbacks run on the main thread.
pub trait App: 'static {
	/// The render target exists (the window, view and `CAMetalLayer` on
	/// macOS, the window on Windows, the canvas on the web); create the GPU
	/// surface here. Called once, before the first [`resized`](Self::resized).
	fn attached(&mut self, host: &mut Host);

	/// The view's size or backing scale changed. The host calls
	/// [`frame`](Self::frame) synchronously right after, so live resize stays
	/// smooth.
	fn resized(&mut self, host: &mut Host, size: Size, scale: f64);

	/// Render a frame. Called on display refreshes (display link, DWM
	/// composition, animation frames) while frames are requested
	/// ([`Host::request_frame`]) and right after every resize.
	fn frame(&mut self, host: &mut Host, time: FrameTime);

	/// Handle an input or environment event. Return `true` when consumed;
	/// unconsumed keys continue to text input (when a field is focused), the
	/// menus, or AppKit (the browser on the web, the system on Windows).
	fn event(&mut self, host: &mut Host, event: Event) -> bool;

	/// [`Proxy::wake`] was called (from another thread on macOS and
	/// Windows). Wakes that arrive while a callback runs are delivered right
	/// after it.
	fn wake(&mut self, _host: &mut Host) {}
}

/// Runs the AppKit application, opening the first window with `options`
/// driven by `app`, until the last window closes or the app quits. Must be
/// called on the main thread; never returns.
#[cfg(target_os = "macos")]
pub fn run(options: WindowOptions, app: impl App) -> ! {
	mac::run(options, Box::new(app))
}

/// Runs the Win32 message loop with one window until the window closes or
/// the app quits. Call it on the thread that should own the window; never
/// returns.
#[cfg(windows)]
pub fn run(options: WindowOptions, app: impl App) -> ! {
	win::run(options, Box::new(app))
}

/// Attaches `app` to `canvas` and returns immediately; the browser's event
/// loop drives it from then on.
///
/// The page sizes the canvas with CSS (its backing store follows the CSS
/// size times `devicePixelRatio`), and only `options.background` applies.
/// The app runs until the returned [`Mount`] is unmounted or dropped, or the
/// app calls [`Host::quit`].
#[cfg(target_arch = "wasm32")]
pub fn run(canvas: web_sys::HtmlCanvasElement, options: WindowOptions, app: impl App) -> Mount {
	web::run(canvas, &options, Box::new(app))
}
