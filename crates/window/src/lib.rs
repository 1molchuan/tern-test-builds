//! The generic Stencil app runtime: every app (`stencil-app`, `tern`,
//! `reel`) is a [`Doc`] plus an [`App`] impl, and gets the same window
//! driver, headless session, command line and control protocol.
//!
//! - [`DocWindow`] runs a document in a `stencil-platform` window: GPU surface
//!   and renderer, input translation ([`translate`]), `-webkit-app-region`
//!   dragging, host sync ([`HostSync`]), frame pacing, frame timing
//!   (`STENCIL_PERF`), frozen timelines and, with a control endpoint, the live
//!   control channel.
//! - [`Session`] runs the same app offscreen on a virtual clock, driven by
//!   [`scenario`] commands (`shot`, `serve`); between commands `serve` still
//!   applies background results as they arrive, a frame each.
//! - [`cli::run`] is every app's command line (window, `shot`, `serve`, `ctl`,
//!   `register` / `unregister` of its URL schemes and file types for the
//!   current user, `bundle` into a macOS `.app`); [`#[app]`](app) on an app's
//!   boot function implements [`App`] and emits the `main` calling it. The
//!   runtime sets the app's identity ([`App::identity`]: id and display name)
//!   and associations ([`App::ASSOCIATIONS`]) before anything else, and takes
//!   `--open-url` / `--open-file` out of the launch's arguments (and of a
//!   single-instance app's forwarded second launches), delivering them as
//!   [`SystemEvent::OpenUrl`] / [`SystemEvent::OpenFiles`] once the document is
//!   attached.
//! - [`Menus`] are a document's native menus (Electron's application and window
//!   menus, context menus, Dock menu and tray): the app keeps them in its
//!   document and changes them from any handler; [`DocWindow`] installs them in
//!   the window (on Linux, where neither Wayland nor X11 has native menus, it
//!   draws context menus in the document as kit popovers, modal like native
//!   ones), and chosen items arrive at [`Doc::menu_action`] on every driver
//!   (headless through the scenario `menu` command).
//! - Tooltips are in-app: the document decides when the hovered element's
//!   `title` shows
//!   ([`InputState::tooltip`](stencil_ui::input::InputState::tooltip)), and
//!   every driver draws it with a [`stencil_kit::TooltipLayer`] per document
//!   after each update (a glass overlay styled by kit's `tooltip.css`,
//!   shortcuts as keycaps); timing is the document's, so headless `hover SEL` +
//!   `wait 700` shows it.
//! - Touch, pen and trackpad gestures: every pointer event carries its pointer
//!   (mouse, pen or finger, id, pressure, tilt), and trackpad pinches,
//!   rotations, smart magnify, swipes and Force Touch pressure arrive as their
//!   own events ([`translate`]: a pinch is a `Magnify` scale step, never a
//!   Ctrl+wheel); the document does touch's defaults (tap, scroll with
//!   momentum, long-press menu, two-finger pinch). Headless and over
//!   `--control`, the scenario's `pinch`, `rotate`, `smart-magnify`, `swipe`,
//!   `force-click` and `touch` commands play them.
//! - Accessibility: while an assistive technology reads a window, [`DocWindow`]
//!   keeps the host's AccessKit tree of the document current (a complete tree
//!   on activation, then one per frame that changed it) and routes the actions
//!   it requests (press, focus, scroll, set value, …) to the document. `ctl
//!   a11y` prints that tree on every driver, and the scenario's `a11y ACTION
//!   SELECTOR [VALUE]` performs those actions.
//! - System drag and drop (Electron's HTML5 drops and `startDrag`): drags over
//!   a window reach the document as HTML5 drag events (`DragEnter`, `DragOver`,
//!   `DragLeave`, `Drop` at the element under the pointer), and [`DocWindow`]
//!   answers the system with the operation the `DragOver` handlers chose; a
//!   document drags its data out with
//!   [`Document::start_drag`](stencil_ui::Document::start_drag) from a press
//!   handler (on the web only the primary `PointerDown` of a mouse or pen
//!   leaves the page; a later one stays inside it as below), [`HostSync`] hands
//!   it to the host, and the outcome reaches the source element as `DragEnd`.
//!   iOS and Android drag nothing out of the window: there the drag follows the
//!   press inside it ([`Ui::drag_inside`](stencil_ui::Ui::drag_inside)), over
//!   the same events. Headless (and over `--control`), the scenario's `drop
//!   TARGET …` plays a drag from another app and fails when the target rejects
//!   it, `drag-end [OP]` ends the document's drag out, and `ctl stats` shows it
//!   (`drag`).
//! - Web views (Electron's `WebContentsView`): an element given a web view slot
//!   with [`Document::embed_web`](stencil_ui::Document::embed_web) shows a page
//!   drawn by the system's browser engine; [`DocWindow`] keeps one native web
//!   view per slot over the element's box (hidden while it is out of sight or
//!   the app hides it for its overlays), loads, navigates, focuses and destroys
//!   it, and delivers what the page reports to the element as `WebView`. On
//!   Linux, where the engines show none, it draws the context menu a page asks
//!   for like the document's own and carries its rows out on the page. Headless
//!   there is no page: `ctl stats` lists the slots (`webviews`: element,
//!   address, title, box), `tree` marks their elements (`web`), and the
//!   scenario's `webview SELECTOR title|url|…` plays a page's reports.
//!   `stencil_kit::browser::BrowserView` is the browser component on top.
//! - [`System`] is a document's system integration (Electron's `dialog`,
//!   `shell`, `Notification`, clipboard writes, Dock / taskbar and window
//!   state, recent documents, `globalShortcut`, `powerSaveBlocker`, accent
//!   color and displays): handlers call it without a [`Host`], [`DocWindow`]
//!   pushes the requests (state only when it changed), and the answers (dialog
//!   results under the id the call returned, notification clicks, files and
//!   URLs to open, second launches, global shortcuts, power and accent changes,
//!   failed calls) arrive at [`Doc::system_event`] on every driver. It also
//!   shows the system share UI ([`System::share`], Electron's `ShareMenu`;
//!   [`MenuItem::Share`] rows do it from menus) and registers the app's URL
//!   schemes and file types ([`System::register_associations`], answered from a
//!   worker thread). It runs the global input monitor (key downs and scrolls
//!   anywhere, [`System::set_input_monitor`]), keeps the privacy permissions'
//!   answers and asks for them ([`System::permission`],
//!   [`System::request_permission`]) and plays sounds ([`System::play_sound`]).
//!   Headless sessions record every request (`ctl system`) and answer them
//!   deterministically through scenario commands (`dialog open /a`, `dialog
//!   button 1 checked`, `notification-click ID`, `global-shortcut ACCEL`,
//!   `global-input key`, `permission accessibility on`, `open-files`, `power
//!   lock`, `share-finish SERVICE`, …); registration there only flips the
//!   recorded state.
//! - [`Secrets`] ([`secrets()`]) is the app's secure storage (Electron's
//!   `safeStorage` and keychain secrets), for handlers and workers: the
//!   system's store under the app id in a window (owner-only files under the
//!   app's state directory instead in an ad-hoc signed or unsigned macOS build,
//!   which the keychain would re-ask about after every rebuild), a fresh
//!   in-memory store per boot headless (`ctl system` lists the account names of
//!   both, never values).
//! - Spell checking (Chromium's spellcheck in Electron text fields): windows
//!   install the platform checker ([`stencil_platform::spelling`]) and check
//!   the fields [`stencil_ui`] queues on a worker thread (debounced, latest
//!   text per field, stale results dropped); headless sessions check
//!   synchronously against a deterministic dictionary the scenario's `spelling
//!   WORD[=GUESS,…]…` / `spelling off` sets, and `ctl tree` lists a field's
//!   `misspelled` words. [`text_field_menu`] opens the Electron-style
//!   text-field context menu (guesses, `Learn Spelling`, `Ignore Spelling`,
//!   edit roles) and [`text_field_action`] handles its rows from
//!   [`Doc::menu_action`].
//!
//! ```ignore
//! // The app crate:
//! #[stencil_window::app(name = "example", world = World, window = options)]
//! pub fn boot(args: &[String], mode: Mode) -> Result<Example, String> { … }
//!
//! // Its src/main.rs:
//! use stencil_example::main;
//! ```
//!
//! Menus live in the document and report back through its hooks:
//!
//! ```ignore
//! impl Doc for Notes {
//! 	fn menus(&mut self) -> Option<&mut Menus> {
//! 		Some(&mut self.menus)
//! 	}
//!
//! 	fn menu_action(&mut self, id: &str) {
//! 		match id {
//! 			"wrap" => {
//! 				self.wrap = !self.wrap;
//! 				// Menus are data: install the new state.
//! 				self.menus.set_bar(Some(self.bar()));
//! 			},
//! 			"delete" => self.delete_selection(),
//! 			_ => {},
//! 		}
//! 	}
//! }
//!
//! // In a secondary-button `PointerDown` handler:
//! let menu = Menu::new().item(Action::new("delete", "Delete").keys("Backspace"));
//! notes.menus.popup(menu, event.x, event.y);
//! ```
//!
//! So do dialogs and other system calls, answered by id:
//!
//! ```ignore
//! // In a click handler:
//! let pick = OpenDialog { multiple: true, ..OpenDialog::default() };
//! notes.import = Some(notes.system.open_dialog(pick));
//! notes.system.set_badge(Some("3"));
//!
//! impl Doc for Notes {
//! 	fn system(&mut self) -> Option<&mut System> {
//! 		Some(&mut self.system)
//! 	}
//!
//! 	fn system_event(&mut self, event: &SystemEvent) {
//! 		match event {
//! 			SystemEvent::Dialog { id, result: DialogResult::Open { files, .. } }
//! 				if Some(*id) == self.import =>
//! 			{
//! 				self.import_files(files);
//! 			},
//! 			SystemEvent::Failed { error, .. } => self.toast(error.to_string()),
//! 			_ => {},
//! 		}
//! 	}
//! }
//!
//! // Headless: `click .import`, then `dialog open /tmp/a.md /tmp/b.md`.
//! ```
//!
//! The control protocol (the same on a headless `serve` and a live window,
//! on a Unix-domain socket or a loopback TCP port) takes one command per
//! line: any scenario command (harness input, the app's world commands),
//! plus `dump`, `tree`, `pick`, `state`, `stats`, `layers`, `a11y`, `menus`,
//! `system`, `css`, `perf`, `resize`, `thaw`, `quit`, `webcall` (a
//! [`webcall`] call on an element's native page, answered to the channel)
//! and `webreports` (what the element's driven page reported lately)
//! ([`control::Control`]).
//! Each gets one JSON line back: `{"ok":true,…}` or `{"ok":false,"error":…}`.
// Unix-domain control sockets on Windows.
#![cfg_attr(windows, feature(windows_unix_domain_sockets))]
// Proving the GPU device `Send` (it opens on a worker thread, `live::open_gpu`)
// walks wgpu's nested hub types deeper than the default limit.
#![recursion_limit = "256"]
// `#[derive(Grammar)]` names this crate `::stencil_window`, here too.
extern crate self as stencil_window;

#[cfg(not(target_arch = "wasm32"))]
mod app;
#[cfg(not(target_arch = "wasm32"))]
pub mod audit;
#[cfg(not(target_arch = "wasm32"))]
mod bundle;
#[cfg(not(target_arch = "wasm32"))]
pub mod cli;
#[cfg(not(target_arch = "wasm32"))]
pub mod control;
mod convert;
#[cfg(not(target_arch = "wasm32"))]
pub mod devtools;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod drawn_menu;
pub mod dump;
pub mod grammar;
#[cfg(not(target_arch = "wasm32"))]
mod help;
#[cfg(not(target_arch = "wasm32"))]
mod live;
mod menus;
#[cfg(target_os = "linux")]
mod page_menu;
#[cfg(not(target_arch = "wasm32"))]
mod pane;
pub mod perf;
#[cfg(not(target_arch = "wasm32"))]
mod record;
mod resample;
#[cfg(not(target_arch = "wasm32"))]
pub mod scenario;
mod secrets;
#[cfg(not(target_arch = "wasm32"))]
mod session;
mod spelling;
#[cfg(not(target_arch = "wasm32"))]
pub mod synth;
mod system;
pub mod webcall;
mod webviews;
mod window;

#[cfg(not(target_arch = "wasm32"))]
pub use app::{App, CommandError, Companion, Mode, Settle, SourceCrate, fixture_root};
pub use convert::{cursor, edit_command, key, modifiers, scroll_phase, translate};
#[cfg(not(target_arch = "wasm32"))]
pub use help::Help;
pub use menus::{Menus, icon_image};
#[cfg(not(target_arch = "wasm32"))]
pub use pane::Pane;
#[cfg(not(target_arch = "wasm32"))]
pub use secrets::use_window_store;
pub use secrets::{Secrets, secrets};
pub use serde_json::Value as Json;
#[cfg(not(target_arch = "wasm32"))]
pub use session::{Session, Viewport};
pub use spelling::{text_field_action, text_field_menu};
#[cfg(not(target_arch = "wasm32"))]
pub use stencil_macros::app;
use stencil_platform::{self as platform, Event, Host};
pub use stencil_platform::{
	AccelMods, Accelerator, Action, Agent, AppIcon, AppIdentity, Associations, Check, ClipboardData,
	Contents, DialogId, DialogResult, Display, FileFilter, FileRole, FileType, GlobalInput,
	HapticCapability, HapticFeedback, HapticOutcome, HostError, Image, KeepAwake, Menu, MenuItem,
	MessageBox, MessageKind, Notification, OpenDialog, Permission, Pick, PowerEvent, Progress, Rect,
	Role, RoleItem, SaveDialog, ShareData, ShareMenu, Sound, Submenu, SubmenuKind, Tray, UrlScheme,
	WindowOptions,
};
use stencil_thread::Wake;
pub use stencil_ui::gfx::{GpuChoice, RenderOptions};
use stencil_ui::{Document, HasUi, Ui, color::Rgba, paint};
pub use system::{Call, HapticId, System, SystemEvent, associations, set_associations};
pub use webcall::{WebCalls, WebReport};
pub use window::{DocWindow, Refusal};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub use window::{open, open_app};

/// The first document's name for the control protocol's `target` command.
pub const MAIN: &str = "main";

/// A document and its app-side behavior, run by [`DocWindow`] and
/// [`Session`].
///
/// Every hook has a default; handlers mutate the app and queue host
/// effects (show another window, quit) that [`Doc::sync`] applies. Hooks
/// without a [`Host`] run on every driver, headless ones included.
pub trait Doc: HasUi + 'static {
	/// The GPU adapter the driver renders with (a settings page shows it,
	/// [`GpuInfo::software`](stencil_ui::gfx::GpuInfo::software) warns of
	/// CPU rendering). Called once, right before [`Doc::waker`].
	fn gpu(&mut self, _info: &stencil_ui::gfx::GpuInfo) {}

	/// The device `info` names hung on command buffers since the window's
	/// last frame (the GPU's watchdog reset it): `hangs` is the process's
	/// count so far ([`Gpu::hangs`](stencil_ui::gfx::Gpu::hangs)). Checked
	/// after every frame a window renders; never headless.
	fn gpu_hung(&mut self, _info: &stencil_ui::gfx::GpuInfo, _hangs: u64) {}

	/// The device `info` names was lost
	/// ([`Gpu::lost`](stencil_ui::gfx::Gpu::lost): its driver removed or
	/// reset it), so the window draws nothing more until the process opens
	/// another device. `reason` is the system's, where it gives one
	/// ([`Gpu::lost_reason`](stencil_ui::gfx::Gpu::lost_reason)). Called
	/// once per window, before the frame that would have drawn; never
	/// headless.
	fn gpu_lost(&mut self, _info: &stencil_ui::gfx::GpuInfo, _reason: Option<&str>) {}

	/// The GPU refused another of the process's windows: setting it up
	/// failed (`refusal`; running out of GPU memory with many windows
	/// opening at once), so it closed as it opened instead of taking the
	/// app down. Called on each window attached by then, once per refused
	/// window, `info` naming the device; never headless.
	fn window_refused(&mut self, _info: &stencil_ui::gfx::GpuInfo, _refusal: Refusal) {}

	/// How to wake the driver from worker threads or other windows. Called
	/// once, before the first frame. Calling the wake from any thread schedules
	/// this document's [`Doc::refresh`] on the UI thread soon after.
	fn waker(&mut self, _wake: Wake) {}

	/// The window exists (host services are available, other windows can be
	/// opened). Called once, after [`Doc::waker`] (windows only).
	fn attached(&mut self, _host: &mut Host) {}

	/// Advances app logic to `now_ms` (app time, ms since start) before the
	/// document updates; the document's clock already reads the frame's
	/// document time. Returns whether the app needs a frame on every refresh;
	/// a change due later asks for one then instead
	/// ([`stencil_ui::Document::wake_at`]).
	fn tick(&mut self, _now_ms: f64) -> bool {
		false
	}

	/// Brings the document to document time `now_ms` (app time minus
	/// `freeze-anims` spans): animations, due timers and callbacks, style,
	/// layout, [`Doc::fit`] and hover. Returns whether another frame is
	/// needed.
	fn update(&mut self, now_ms: f64) -> bool {
		update(self, now_ms)
	}

	/// Fits what depends on measured sizes (text cut to its box, virtualized
	/// windows, terminal grids sized to their elements) to the frame's
	/// layout, right after [`update`] laid the document out: reads cost no
	/// further style or layout pass, and only a fit that writes the DOM
	/// lays the document out once more, before hover and paint. Writes that
	/// need no measurement belong in [`Doc::tick`].
	fn fit(&mut self) {}

	/// A [`Wake`] arrived: applies background results and changes made by
	/// other documents.
	fn refresh(&mut self) {}

	/// Control lines the document took for its own window (Tern's `tern ctl`
	/// in one of its panes, relayed by its session daemon): the window runs
	/// each as a `--control` client's line, on itself whatever `target`
	/// names, and sends the reply line on the request's channel. Taken after
	/// every [`Doc::refresh`] and frame (windows only).
	#[cfg(not(target_arch = "wasm32"))]
	fn control(&mut self) -> Vec<control::Request> {
		Vec::new()
	}

	/// The system appearance is (now) dark or light; called at start and on
	/// every change (the `appearance` scenario command headless).
	fn appearance(&mut self, _dark: bool) {}

	/// The system Reduce Motion setting is (now) on or off; called at start
	/// and on every change (the `reduce-motion` scenario command headless).
	/// By default the document follows it (`prefers-reduced-motion`); a
	/// document with its own motion setting overrides this and sets
	/// [`Document::set_reduced_motion`](stencil_ui::Document::set_reduced_motion)
	/// itself.
	fn reduce_motion(&mut self, on: bool) {
		self.ui().set_reduced_motion(on);
	}

	/// The system Reduce Transparency preference, at startup and on changes.
	/// Override only when the document supplies its own material preference.
	fn reduce_transparency(&mut self, on: bool) {
		self.ui().set_reduced_transparency(on);
	}

	/// The system Increase Contrast preference, at startup and on changes.
	fn increase_contrast(&mut self, on: bool) {
		self.ui().set_increased_contrast(on);
	}

	/// The system Differentiate Without Color preference, at startup and on
	/// changes.
	fn differentiate_without_color(&mut self, on: bool) {
		self.ui().set_differentiate_without_color(on);
	}

	/// The color behind the document: its canvas background (CSS root
	/// background propagation). Opaque drivers composite it over white.
	fn background(&mut self) -> Rgba {
		paint::canvas_color(self.ui())
	}

	/// How the document is drawn (anti-aliasing, MSAA) and, in a window,
	/// presented (vsync, frame latency): the user's rendering settings.
	/// Read before every frame; a change applies to that frame (headless
	/// drivers apply the drawing part to their shots and timed frames).
	fn render_options(&mut self) -> RenderOptions {
		RenderOptions::default()
	}

	/// A window or environment event, before it reaches the document
	/// (`WindowMoved`, `Fullscreen`, …). Return `true` to consume it
	/// (windows only).
	fn host_event(&mut self, _host: &mut Host, _event: &Event) -> bool {
		false
	}

	/// Whether the runtime's devtools shortcut (⌥⌘I, Ctrl+Shift+I off
	/// macOS, F12) opens the devtools on this document's window. An app
	/// whose own keymap binds the toggle, so people can rebind or unbind it,
	/// returns `false` and calls
	/// [`System::toggle_devtools`](crate::System::toggle_devtools) instead.
	fn devtools_shortcut(&mut self) -> bool {
		true
	}

	/// Edit ▸ Paste (the paste shortcut or Edit menu command, a host paste
	/// command, the scenario's paste key) is about to insert the clipboard's
	/// text into the focused field: return `true` to paste yourself instead,
	/// reading what the paste needs from `clipboard` (an image, files, raw
	/// flavors such as an app's own format or another app's). Every driver;
	/// in a window it runs after [`Doc::host_event`] passed the command on,
	/// headless sessions read the headless clipboard.
	fn paste(&mut self, _clipboard: &dyn Clipboard) -> bool {
		false
	}

	/// Applies host effects queued by handlers. Runs after every event, wake
	/// and frame (windows only).
	fn sync(&mut self, _host: &mut Host) {}

	/// The document's native menus (menu bar, Dock menu, tray icon, context
	/// menus), when it has any: drivers push their changes to the window
	/// after every event, wake and frame, and the scenario `menu` command
	/// and `menus` control command read them.
	fn menus(&mut self) -> Option<&mut Menus> {
		None
	}

	/// The [`Action`] `id` was chosen: from the menu bar, a context menu, the
	/// Dock or tray menu, or by its accelerator (every driver; headless
	/// through the scenario `menu` command).
	fn menu_action(&mut self, _id: &str) {}

	/// The context menu opened by [`Menus::popup`] closed, after its
	/// [`Doc::menu_action`] when an item was chosen. A pointer button the
	/// document still saw down (the menu swallowed its release) was released
	/// first.
	fn menu_closed(&mut self) {}

	/// The tray icon (without a menu; on Windows, a left click) was clicked.
	fn tray_clicked(&mut self) {}

	/// The document's system integration (dialogs, shell calls,
	/// notifications, Dock and window state, global shortcuts, …), when it
	/// uses any: drivers push its requests after every event, wake and
	/// frame, the scenario's `dialog`, `notification-click` and
	/// `global-shortcut` commands answer them headless, and the `system`
	/// control command reads them.
	fn system(&mut self) -> Option<&mut System> {
		None
	}

	/// A system event: a dialog's answer, a notification click, files or a
	/// URL to open, a second launch, a global shortcut, a power or accent
	/// color change, changed displays, or a failed [`System`] call (every
	/// driver; headless through scenario commands).
	fn system_event(&mut self, _event: &SystemEvent) {}

	/// The calls the app queued on its web views' pages, when it drives
	/// any: drivers hand them to the pages after every event, wake and
	/// frame. Headless drivers, which show no pages, answer each with an
	/// error.
	fn web_calls(&mut self) -> Option<&mut WebCalls> {
		None
	}

	/// Element `node`'s web view told the app something: its native view
	/// opened, a call's answer, or what its driven page reported on its own
	/// (every driver).
	fn web_report(&mut self, _node: stencil_ui::NodeId, _report: WebReport) {}
}

/// The clipboard a paste reads ([`Doc::paste`]), on demand: the host's in a
/// window, the headless one ([`ClipboardData`]) in a [`Session`].
pub trait Clipboard {
	/// The plain text alone, for a paste that takes nothing else.
	fn text(&self) -> Option<String>;
	/// The standard flavors: text, HTML, image and files
	/// ([`ClipboardData::custom`] stays empty; read raw flavors with
	/// [`Clipboard::flavors`]).
	fn data(&self) -> ClipboardData;
	/// The type names present, distinct, in clipboard order (for prefixed
	/// families such as `com.apple.freeform.CRLAsset.*`): see
	/// [`Host::clipboard_types`].
	fn types(&self) -> Vec<String>;
	/// The raw bytes of each of `types` present, in clipboard order (the
	/// first of each type): see [`Host::clipboard_flavors`].
	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)>;
}

/// The host's clipboard.
impl Clipboard for Host {
	fn text(&self) -> Option<String> {
		self.clipboard_text()
	}

	fn data(&self) -> ClipboardData {
		self.clipboard()
	}

	fn types(&self) -> Vec<String> {
		self.clipboard_types()
	}

	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		self.clipboard_flavors(types)
	}
}

/// Clipboard contents held in memory (the headless clipboard): its raw
/// flavors are [`ClipboardData::custom`], whose types are the only ones
/// [`Clipboard::types`] names.
impl Clipboard for ClipboardData {
	fn text(&self) -> Option<String> {
		self.text.clone()
	}

	fn data(&self) -> ClipboardData {
		Self { custom: Vec::new(), ..self.clone() }
	}

	fn types(&self) -> Vec<String> {
		self.custom_types()
	}

	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		Self::flavors(self, types)
	}
}

/// The default [`Doc::update`]: document update, due callbacks, forced
/// style and layout, [`Doc::fit`] (and style and layout again when it
/// wrote), hover. Returns whether another frame is needed.
pub fn update<D: Doc>(doc: &mut D, now_ms: f64) -> bool {
	doc.ui().begin_layout_batch();
	let animating = doc.ui().update(now_ms);
	stencil_ui::run_callbacks(doc);
	doc.ui().flush();
	stencil_ui::finish_layout(doc, |doc| doc.fit());
	let hovered = Ui::update_hover(doc, D::ui);
	animating || hovered || doc.ui().animating()
}

/// `background` composited for an opaque surface: over white, unless the
/// surface is `transparent`.
pub fn clear_color(background: Rgba, transparent: bool) -> Rgba {
	if transparent {
		return background;
	}
	let Rgba([r, g, b, a]) = background;
	let over_white = |v: f32| v.mul_add(a, 1.0 - a);
	Rgba::new(over_white(r), over_white(g), over_white(b), 1.0)
}

/// Host-side state last pushed from a document, to skip redundant calls.
#[derive(Debug, Default)]
pub struct HostSync {
	/// Cursor shape.
	cursor:     Option<platform::Cursor>,
	/// The input method is on for the focused text input.
	ime:        Option<bool>,
	/// The focused text input as last pushed.
	text_input: Option<platform::TextInput>,
}

impl HostSync {
	/// Pushes the document's cursor (when `cursor` is set; drivers skip it for
	/// injected pointer events), whether the focused text input takes the
	/// input method ([`Document::set_ime`]), its caret (with the focused
	/// field's text and glyphs for a host that reads fields), a finger's or
	/// pen's tap (iOS, Android and phone browsers bring the software keyboard
	/// up on it), the edit menu a long press asks for (iOS shows it), copied
	/// text, the
	/// primary selection (Linux; dropped elsewhere), a hide of the pointer
	/// while typing and requested drag out of the window
	/// ([`Document::start_drag`](stencil_ui::Document::start_drag); iOS and
	/// Android drag nothing out: the window carries it inside, see
	/// [`Ui::drag_inside`](stencil_ui::Ui::drag_inside)) to the host.
	/// Tooltips are not native: drivers draw them into the document
	/// ([`stencil_kit::TooltipLayer`]).
	pub fn push(&mut self, host: &mut Host, doc: &mut Document, cursor: bool) {
		let ime = doc.focused().is_none_or(|n| doc.ime(n));
		let text_input = convert::text_input(doc, host.reads_text_fields());
		let input = &mut doc.input;
		let shape = convert::cursor(input.cursor);
		if cursor && self.cursor != Some(shape) {
			self.cursor = Some(shape);
			host.set_cursor(shape);
		}
		// Before the caret: text input coming on takes the input's choice
		// from its first key.
		if self.ime != Some(ime) {
			self.ime = Some(ime);
			host.set_ime(ime);
		}
		if self.text_input != text_input {
			host.set_text_input(text_input.as_ref());
			self.text_input = text_input;
		}
		// After the text input: a tap that focused a field brings its
		// keyboard up (phone browsers' too).
		#[cfg(any(target_os = "ios", target_os = "android", target_arch = "wasm32"))]
		if let Some(kind) = input.tapped.take() {
			host.tapped(convert::host_pointer_kind(kind));
		}
		// Elsewhere no software keyboard waits for one.
		#[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
		{
			input.tapped = None;
		}
		// After the text input: the menu edits the field a long press
		// focused. Only iOS shows one.
		#[cfg(target_os = "ios")]
		if let Some(menu) = input.edit_menu.take() {
			host.show_edit_menu(&convert::host_edit_menu(menu));
		}
		#[cfg(not(target_os = "ios"))]
		{
			input.edit_menu = None;
		}
		let html = input.copied_html.take();
		if let Some(text) = input.copied.take() {
			match html {
				Some(html) => host.set_clipboard(&ClipboardData {
					text: Some(text),
					html: Some(html),
					..ClipboardData::default()
				}),
				None => host.set_clipboard_text(&text),
			}
		}
		let primary = input.primary.take();
		#[cfg(target_os = "linux")]
		if let Some(text) = primary {
			host.set_primary(text);
		}
		#[cfg(not(target_os = "linux"))]
		drop(primary);
		if std::mem::take(&mut input.hide_pointer) {
			host.hide_pointer();
		}
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		if let Some(out) = input.start_drag_request() {
			let data = convert::host_drag_data(&out.data);
			let image = out.image.as_ref().map(convert::host_drag_image);
			let image = image.as_ref().map(|(bitmap, grab)| (bitmap, *grab));
			host.start_drag(&data, image, convert::host_drag_ops(out.allowed));
		}
	}
}
