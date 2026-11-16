//! Web engines speaking WebKit's GLib API, loaded at run time and drawn
//! offscreen: WPE WebKit ([`wpe`]: the one installed for the user,
//! `~/.o2/lib/abkit`, else on Linux the system's) and, on Linux, WebKitGTK 4.1
//! (`crate::linux::web::gtk`). One [`engine::Engine`] per process makes
//! [`engine::Page`]s; a page hands its frames to its host's presenter and
//! takes input the host routes to it.
//!
//! What every host shares lives here: loading ([`engine`]), GLib and its
//! main context ([`glib`]), the `WebKitWebView` API both engines export
//! ([`webkit`]), WPE Platform's display and views ([`wpe_platform`]), key
//! strokes ([`keys`]) and page driving ([`drive`], with [`capture`] and
//! [`play`]). A host adds what is its own: where frames show (its
//! [`Presenter`]), how GLib's main context runs inside its loop, and input.
//! Linux's is `crate::linux::web` (Wayland subsurfaces, X11 child windows);
//! macOS's is `crate::mac::wpe` (a layer-backed view) and Windows' is
//! `crate::win::wpe` (a child window). There WPE WebKit draws an app's pages
//! when it is installed; `STENCIL_WEBKIT` overrides that either way (`wpe`,
//! on macOS and Windows also `agent`; any other value keeps the system's web
//! view).
//!
//! On macOS and Windows the engine runs outside the app unless
//! `STENCIL_WEBKIT=wpe` loads it into it: the app's pages are blocks of an
//! `ABHost` child process ([`agent`]), shown by the same hosts
//! (`crate::mac::wpe`, `crate::win::wpe`) from the buffers the host's web
//! processes draw into (macOS) or drawn by them into the page windows
//! (Windows).
//!
//! [`Web`] is one web view's state as both sides see it: the host places
//! and feeds it, the driver reads its layout and grabs its frames.

#[cfg(any(target_os = "macos", windows))]
pub mod agent;
#[cfg(feature = "webview-drive")]
pub mod capture;
#[cfg(feature = "webview-drive")]
pub mod drive;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "touch and GPU buffers reach pages on Linux alone")
)]
pub mod engine;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "WebKitGTK uses more of GLib"))]
pub mod glib;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "DOM key strokes serve only `play`")
)]
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "clipboard chords are keys on Linux alone (menu actions on macOS)")
)]
pub mod keys;
#[cfg(feature = "webview-drive")]
pub mod play;
#[cfg(not(target_os = "linux"))]
pub mod pump;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "WebKitGTK's pages need more of the shared view")
)]
pub mod webkit;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
pub mod wpe;
#[cfg_attr(
	not(target_os = "linux"),
	allow(dead_code, reason = "GPU buffers (and their device) are Linux's")
)]
pub mod wpe_platform;

use std::cell::{Cell, RefCell};

use engine::Page;

#[cfg(not(windows))]
use crate::Point64;
#[cfg(target_os = "linux")]
pub use crate::linux::web::present::Presenter;
#[cfg(target_os = "macos")]
pub use crate::mac::wpe::Presenter;
#[cfg(windows)]
pub use crate::win::wpe::Presenter;
use crate::{ClipboardData, WebViewId, WebViewLook, WebViewSnapshot};
#[cfg(any(target_os = "macos", windows))]
use crate::{WebProxy, WebStore};

/// What erases a store's website data ([`Eraser::running`]): the engine
/// loaded into this process, or the app's running `ABHost`.
#[cfg(any(target_os = "macos", windows))]
pub enum Eraser {
	/// WPE WebKit in this process.
	Engine(&'static engine::Engine),
	/// The app's `ABHost`.
	Host(std::rc::Rc<agent::Host>),
}

#[cfg(any(target_os = "macos", windows))]
impl Eraser {
	/// What serves this process's pages now: the running host (`hosted`:
	/// they are an `ABHost`'s) or the loaded engine. `None` while neither
	/// runs ([`remove`](Self::remove) then).
	pub fn running(hosted: bool) -> Option<Self> {
		if hosted {
			agent::Host::running().map(Self::Host)
		} else {
			engine::Engine::loaded().map(Self::Engine)
		}
	}

	/// Erases every cookie, storage and cache entry of the store kept in
	/// `dir`, then runs `then` (also when it failed, which is logged).
	pub fn clear(&self, dir: &str, then: impl FnOnce() + 'static) {
		match self {
			Self::Engine(engine) => engine.clear(dir, then),
			Self::Host(host) => host.clear(dir, then),
		}
	}

	/// Removes the store kept in `dir` while nothing runs to hold it: the
	/// host's profile (`hosted`) or the engine's directories, on a
	/// background thread.
	pub fn remove(hosted: bool, dir: &str) {
		if hosted {
			agent::remove_profile(dir);
		} else {
			engine::remove_store(dir);
		}
	}
}

/// A [`WebStore`] a web view keeps, to make its page
/// again elsewhere.
#[cfg(any(target_os = "macos", windows))]
pub enum KeptStore {
	/// [`WebStore::Default`].
	Default,
	/// [`WebStore::Named`].
	Named(String),
	/// [`WebStore::Private`].
	Private,
}

#[cfg(any(target_os = "macos", windows))]
impl KeptStore {
	/// Keeps `store`.
	pub fn of(store: WebStore<'_>) -> Self {
		match store {
			WebStore::Default => Self::Default,
			WebStore::Named(name) => Self::Named(name.to_owned()),
			WebStore::Private => Self::Private,
		}
	}

	/// The store kept.
	pub fn get(&self) -> WebStore<'_> {
		match self {
			Self::Default => WebStore::Default,
			Self::Named(name) => WebStore::Named(name),
			Self::Private => WebStore::Private,
		}
	}
}

/// A [`WebProxy`] a web view keeps, to make its page
/// again elsewhere.
#[cfg(any(target_os = "macos", windows))]
pub struct KeptProxy {
	/// [`WebProxy::realm`].
	realm:    String,
	/// [`WebProxy::port`].
	port:     u16,
	/// [`WebProxy::user`].
	user:     String,
	/// [`WebProxy::password`].
	password: String,
}

#[cfg(any(target_os = "macos", windows))]
impl KeptProxy {
	/// Keeps `proxy`.
	pub fn of(proxy: WebProxy<'_>) -> Self {
		Self {
			realm:    proxy.realm.to_owned(),
			port:     proxy.port,
			user:     proxy.user.to_owned(),
			password: proxy.password.to_owned(),
		}
	}

	/// The proxy kept.
	pub fn get(&self) -> WebProxy<'_> {
		WebProxy {
			realm:    &self.realm,
			port:     self.port,
			user:     &self.user,
			password: &self.password,
		}
	}
}

/// What a frame the presenter grabbed goes to.
pub type Grabbed = Box<dyn FnOnce(WebViewSnapshot)>;

/// What a presenter asks of the page after a call.
#[derive(Debug, Default)]
pub struct Effects {
	/// GPU buffers to hand back to the engine.
	pub release:    Vec<usize>,
	/// The page may draw its next frame.
	pub frame_done: bool,
	/// The frame [`Presenter::grab`] waited for.
	pub grabbed:    Option<WebViewSnapshot>,
}

/// The system clipboard as a driven page's Edit commands reach it
/// ([`WebEdit`](crate::WebEdit)): the engines' own clipboards are not the
/// system's.
pub trait Clipboard {
	/// What the system clipboard holds.
	fn read(&self) -> ClipboardData;
	/// Puts `data` on the system clipboard.
	fn write(&self, data: &ClipboardData);
}

/// Seconds on the host's monotonic clock: the time of the input events
/// pages get.
pub fn now() -> f64 {
	#[cfg(target_os = "linux")]
	{
		crate::linux::now()
	}
	#[cfg(target_os = "macos")]
	{
		crate::mac::wpe::now()
	}
	#[cfg(windows)]
	{
		crate::win::wpe::now()
	}
}

/// One web view: its page (none when no engine loads) and where it shows.
pub struct Web {
	/// The id the app knows it by.
	pub id:       WebViewId,
	/// The directory of the persistent store its page keeps its data in
	/// ([`engine::store_dir`]); `None`: a private one of its own.
	pub store:    Option<String>,
	/// The directory of the store its page's proxied one sits beside
	/// ([`engine::proxied_name`]), erased with it; `None` for a page
	/// loading directly.
	pub family:   Option<String>,
	/// The page.
	pub page:     RefCell<Option<Page>>,
	/// Where it shows.
	pub present:  RefCell<Presenter>,
	/// Shown by the app.
	pub visible:  Cell<bool>,
	/// What the page was last laid out at: CSS px and device scale.
	pub layout:   Cell<(u32, u32, f64)>,
	/// The page has keyboard focus.
	pub focused:  Cell<bool>,
	/// Its driver, from the first call on.
	#[cfg(feature = "webview-drive")]
	pub driver:   RefCell<Option<drive::Driver>>,
	/// What the frame the presenter grabs goes to.
	pub grabbing: RefCell<Option<Grabbed>>,
}

impl Web {
	/// Gives the page keyboard focus or takes it away.
	pub fn set_focused(&self, focused: bool) {
		self.focused.set(focused);
		self.with_page(|page| page.set_focused(focused));
	}

	/// Runs `f` with the page, if it has one.
	pub fn with_page(&self, f: impl FnOnce(&Page)) {
		if let Ok(page) = self.page.try_borrow()
			&& let Some(page) = page.as_ref()
		{
			f(page);
		}
	}

	/// Carries out what the presenter asked of the page, and hands a grabbed
	/// frame on.
	pub fn apply(&self, effects: Effects) {
		self.with_page(|page| {
			for key in effects.release {
				page.release(key);
			}
			if effects.frame_done {
				page.frame_done();
			}
		});
		if let Some(still) = effects.grabbed {
			let then = self.grabbing.take();
			if let Some(then) = then {
				then(still);
			}
		}
	}

	/// Lays the page out for where it shows with `look`, in a window drawn
	/// at `scale` device px per point: at the look's page box (else its
	/// rectangle over its zoom) over its page zoom, drawn at the window's
	/// scale times both zooms.
	pub fn relayout(&self, look: &WebViewLook, scale: f64) {
		let rect = self.present.borrow().page();
		let zoom = if look.zoom > 0.0 { look.zoom } else { 1.0 };
		let page_zoom = if look.page_zoom > 0.0 {
			look.page_zoom
		} else {
			1.0
		};
		let (css_w, css_h) = if look.size.w > 0.0 && look.size.h > 0.0 {
			(f64::from(look.size.w), f64::from(look.size.h))
		} else {
			(rect.width / zoom, rect.height / zoom)
		};
		let (css_w, css_h) = (css_w / page_zoom, css_h / page_zoom);
		let layout =
			(css_w.round().max(1.0) as u32, css_h.round().max(1.0) as u32, scale * zoom * page_zoom);
		if self.layout.replace(layout) != layout {
			self.with_page(|page| page.resize(layout.0, layout.1, layout.2));
		}
	}

	/// Device px of the page's frames per window point.
	pub fn density(&self) -> (f64, f64) {
		let page = self.present.borrow().page();
		let (width, height, scale) = self.layout.get();
		(
			f64::from(width) * scale / page.width.max(1.0),
			f64::from(height) * scale / page.height.max(1.0),
		)
	}

	/// `pos` (window points) in device px of the page's frames. (The
	/// Windows host maps its page windows' own pixels instead.)
	#[cfg(not(windows))]
	pub fn to_page(&self, pos: Point64) -> (f64, f64) {
		let page = self.present.borrow().page();
		let (sx, sy) = self.density();
		((pos.x - page.x) * sx, (pos.y - page.y) * sy)
	}

	/// Stops driving the page, then destroys it, handing back the GPU
	/// buffers in `release` (the ones its presenter still held) first.
	pub fn close(&self, release: Vec<usize>) {
		#[cfg(feature = "webview-drive")]
		if let Some(driver) = self.driver.take() {
			driver.close();
		}
		self.grabbing.take();
		self.with_page(|page| {
			for key in release {
				page.release(key);
			}
		});
		drop(self.page.take());
	}
}
