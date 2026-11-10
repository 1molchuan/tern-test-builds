//! Web views ([`crate::WebViewId`]): pages of an engine loaded
//! at run time ([`engine`]: WPE WebKit, else WebKitGTK 4.1), drawn on
//! subsurfaces of the window (Wayland) or a child window of it (X11)
//! ([`present`]), placed, cut and stacked as the app asks, taking input
//! from the seat while the pointer is over them or they have focus.
//!
//! On Wayland the compositor says which surface the pointer or a finger is
//! on (a page's or the app's). On X11 the pages' windows take no input:
//! the window gets every event and routes it by where the pages show
//! ([`WebViews::pointer_at`], [`WebViews::touch_down_at`]), crossing between
//! the app and a page as the compositor's enters and leaves would.
//!
//! Focus works as on the other hosts: a click into a page, or
//! [`Host::focus_webview`](crate::Host::focus_webview), gives it the
//! keyboard ([`WebViewEvent::Focus`]); a click into the app's own surface,
//! hiding the view or focusing it away hands the keyboard back. While a
//! page has focus its keys go to it, except chords with Ctrl, Alt or Super
//! and function keys, which go through the app first (its shortcuts, then
//! the menu's accelerators) and reach the page only when unused; a page's
//! copy, cut and paste chords go through the system clipboard, which the
//! engines' own clipboards do not reach here ([`clipboard`]). Pages get
//! the input method's composed text only as typed keys (no preedit), and
//! keep the app's cursor (neither engine reports the page's cursor here).
//! Neither engine shows a page's context menu here: it is reported
//! ([`WebViewEvent::ContextMenu`]) for the app to draw, and while a menu of
//! the app's shows it holds the pages' input as a native menu's grab would
//! ([`WebViews::set_menu_shown`]); its rows act through
//! [`WebViews::edit`] and the history.
//!
//! A page's first [`WebCall`] makes it driven ([`drive`]): scripts in the
//! page and an isolated world, captures ([`capture`]), trusted input
//! ([`play`]) and the page's dialogs, downloads and policies, reported as
//! [`WebPageEvent`](crate::WebPageEvent)s.
//!
//! Each page keeps its data in the store it was made in
//! ([`engine::store_dir`]); erasing a store's data reloads this window's
//! pages keeping theirs there ([`WebViews::clear`]).
//!
//! Everything a page reports is queued and delivered by the window's next
//! turn of the loop, never from inside the engine or an app callback.

#[cfg(feature = "webview-drive")]
mod capture;
pub mod dl;
#[cfg(feature = "webview-drive")]
mod drive;
mod egl;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
pub mod engine;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
pub mod glib;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
mod gtk;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "DOM key strokes serve only `play`")
)]
mod keys;
#[cfg(feature = "webview-drive")]
mod play;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "frame grabs serve only `capture`")
)]
pub mod present;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
mod webkit;
#[cfg_attr(
	not(feature = "webview-drive"),
	allow(dead_code, reason = "the engines' page-driving calls serve only `drive`")
)]
mod wpe;
mod wpe_platform;

use std::{
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
};

use engine::{Buttons, Caps, Display, Engine, Input, Page, Sink, TouchPhase};
use present::Presenter;
pub use present::{BufferData, Slot, WebFrame, WebSurface};
use stencil_input::Held;
use wayland_client::{Proxy, protocol::wl_buffer::WlBuffer};

use super::{
	payload::{HTML, PNG},
	shared::{Shared, Touch},
	window::Win,
};
use crate::{
	ClipboardData, Cursor, EditCommand, Event, Point64, PointerButton, Rect64, WebInspector, WebNav,
	WebProxy, WebStore, WebViewEvent, WebViewId, WebViewLook, WebViewSnapshot,
	conventions::{MultiClick, Press},
	linux::now,
};
#[cfg(feature = "webview-drive")]
use crate::{WebAnswer, WebCall};

/// GTK's default double-click time and distance.
const MULTI_CLICK: MultiClick = MultiClick { interval: 0.4, slop: 5.0 };
/// Evdev codes of the mouse buttons and their [`Buttons`] bits.
const BUTTONS: [(u32, PointerButton, Buttons); 5] = [
	(0x110, PointerButton::Primary, 1),
	(0x111, PointerButton::Secondary, 2),
	(0x112, PointerButton::Auxiliary, 4),
	(0x113, PointerButton::Back, 8),
	(0x114, PointerButton::Forward, 16),
];

/// Events the pages reported, waiting for the loop.
type Queue = Rc<RefCell<Vec<(WebViewId, WebViewEvent)>>>;

/// What a frame the presenter grabbed goes to.
type Grabbed = Box<dyn FnOnce(WebViewSnapshot)>;

/// One web view: its page (none when no engine loads) and its surfaces.
pub struct Web {
	/// The id the app knows it by.
	id:       WebViewId,
	/// The directory of the persistent store its page keeps its data in
	/// ([`engine::store_dir`]); `None`: a private one of its own.
	store:    Option<String>,
	/// The directory of the store its page's proxied one sits beside
	/// ([`engine::proxied_name`]), erased with it; `None` for a page
	/// loading directly.
	family:   Option<String>,
	/// The page.
	page:     RefCell<Option<Page>>,
	/// Its surfaces.
	present:  RefCell<Presenter>,
	/// Shown by the app.
	visible:  Cell<bool>,
	/// What the page was last laid out at: CSS px and device scale.
	layout:   Cell<(u32, u32, f64)>,
	/// The page has keyboard focus.
	focused:  Cell<bool>,
	/// Its driver, from the first call on.
	#[cfg(feature = "webview-drive")]
	driver:   RefCell<Option<drive::Driver>>,
	/// What the frame the presenter grabs goes to.
	grabbing: RefCell<Option<Grabbed>>,
}

impl Web {
	/// Gives the page keyboard focus or takes it away.
	fn set_focused(&self, focused: bool) {
		self.focused.set(focused);
		self.with_page(|page| page.set_focused(focused));
	}

	/// Runs `f` with the page, if it has one.
	fn with_page(&self, f: impl FnOnce(&Page)) {
		if let Ok(page) = self.page.try_borrow()
			&& let Some(page) = page.as_ref()
		{
			f(page);
		}
	}

	/// Carries out what the presenter asked of the page, and hands a grabbed
	/// frame on.
	fn apply(&self, effects: present::Effects) {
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

	/// Device px of the page's frames per window point.
	fn density(&self) -> (f64, f64) {
		let page = self.present.borrow().page();
		let (width, height, scale) = self.layout.get();
		(
			f64::from(width) * scale / page.width.max(1.0),
			f64::from(height) * scale / page.height.max(1.0),
		)
	}

	/// `pos` (window points) in device px of the page's frames.
	fn to_page(&self, pos: Point64) -> (f64, f64) {
		let page = self.present.borrow().page();
		let (sx, sy) = self.density();
		((pos.x - page.x) * sx, (pos.y - page.y) * sy)
	}
}

/// The pointer over a web view's strip.
#[derive(Clone, Copy, Debug)]
struct Over {
	/// The view.
	view:  WebViewId,
	/// The strip.
	strip: usize,
	/// Where, in window points.
	pos:   Point64,
}

/// A window's web views, back to front.
#[derive(Default)]
pub struct WebViews {
	/// The views.
	views:      RefCell<Vec<Rc<Web>>>,
	/// The view with keyboard focus.
	focused:    Cell<Option<WebViewId>>,
	/// Reports waiting for delivery.
	events:     Queue,
	/// The view under the pointer.
	over:       Cell<Option<Over>>,
	/// Mouse buttons held over a page.
	buttons:    Cell<Buttons>,
	/// Previous press into a page, for click counting.
	last_press: Cell<Option<Press>>,
	/// A context menu the app draws shows: like a native menu's grab, it
	/// takes the keyboard, presses, motion and the wheel from the pages
	/// ([`set_menu_shown`](Self::set_menu_shown)).
	menu:       Cell<bool>,
}

impl WebViews {
	/// Web view `id`.
	pub fn find(&self, id: WebViewId) -> Option<Rc<Web>> {
		self.views.borrow().iter().find(|w| w.id == id).cloned()
	}

	/// Queues `event` about `id` for the next turn of the loop.
	fn report(&self, id: WebViewId, event: WebViewEvent) {
		self.events.borrow_mut().push((id, event));
	}

	/// Adds a web view loading `url` at `rect` (points) to `win`, its data
	/// in `store` (through `proxy`: in the store of the proxy's realm beside
	/// it, [`engine::proxied_name`]); a page that cannot exist reports why
	/// ([`WebViewEvent::Failed`]).
	pub fn create(
		&self,
		win: &Win,
		url: &str,
		rect: Rect64,
		store: WebStore<'_>,
		proxy: Option<WebProxy<'_>>,
	) -> WebViewId {
		let proxied = proxy.and_then(|proxy| engine::proxied_name(store, proxy));
		let (store, family) = match &proxied {
			Some(name) => (WebStore::Named(name), engine::store_dir(store)),
			None => (store, None),
		};
		let id = WebViewId::next();
		let shared = &win.shared;
		let made = match (win.wayland(), win.x11()) {
			(Some(toplevel), _) => {
				let wl = &toplevel.wl;
				let caps = Caps {
					display: Display::Wayland(wl.connection.backend().display_ptr().cast()),
					dmabuf:  wl.globals.dmabuf.is_some(),
				};
				Presenter::wayland(wl, &toplevel.surface, win.id, id)
					.map(|presenter| (presenter, caps))
					.ok_or_else(|| String::from("the compositor lacks subsurfaces or wp_viewporter"))
			},
			(None, Some(toplevel)) => {
				let x = &toplevel.x;
				let caps = Caps {
					display: Display::X11 {
						connection: x11rb::xcb_ffi::XCBConnection::get_raw_xcb_connection(x.xcb),
						screen:     i32::try_from(x.screen).unwrap_or(0),
					},
					dmabuf:  true,
				};
				Presenter::x11(x, toplevel.window, id).map(|presenter| (presenter, caps))
			},
			(None, None) => Err(String::from("the window has no display server")),
		};
		let (presenter, caps) = match made {
			Ok(made) => made,
			Err(why) => {
				tracing::warn!(error = %why, "cannot show a web view");
				self.report(id, WebViewEvent::Failed(why));
				return id;
			},
		};
		let web = Rc::new(Web {
			id,
			store: engine::store_dir(store),
			family,
			page: RefCell::new(None),
			present: RefCell::new(presenter),
			visible: Cell::new(true),
			layout: Cell::new((0, 0, 0.0)),
			focused: Cell::new(false),
			#[cfg(feature = "webview-drive")]
			driver: RefCell::new(None),
			grabbing: RefCell::new(None),
		});
		self.views.borrow_mut().push(Rc::clone(&web));
		let engine = match Engine::get(caps) {
			Ok(engine) => engine,
			Err(why) => {
				tracing::debug!("web view created without an engine");
				self.report(id, WebViewEvent::Failed(why));
				return id;
			},
		};
		shared.glib.set(Some(engine.glib()));
		let events = Rc::clone(&self.events);
		let report = Box::new(move |event| events.borrow_mut().push((id, event)));
		let page = match engine.page(store, proxy, report, sink(&web)) {
			Ok(page) => page,
			Err(why) => {
				tracing::warn!(error = %why, "cannot create a web page");
				self.report(id, WebViewEvent::Failed(why));
				return id;
			},
		};
		tracing::debug!(
			id = id.0,
			wpe = matches!(page, Page::Wpe(_)),
			store = store.kind(),
			"web view created"
		);
		web.page.replace(Some(page));
		self.place(win, id, rect, None);
		if !url.is_empty() {
			web.with_page(|page| page.load(url));
		}
		id
	}

	/// Moves web view `id` to `rect` (points) with `look`; shows with the
	/// window's next commit (Wayland) or at once (X11).
	pub fn place(&self, win: &Win, id: WebViewId, rect: Rect64, look: Option<&WebViewLook>) {
		let Some(web) = self.find(id) else {
			return;
		};
		{
			let mut present = web.present.borrow_mut();
			present.place(rect, look, web.visible.get());
		}
		relayout(win, &web);
		win.commit_soon();
	}

	/// Lays every page out again for a new window scale (and places the X11
	/// windows anew: they are in pixels).
	pub fn rescale(&self, win: &Win) {
		let views = self.views.borrow().clone();
		for web in views {
			web.present.borrow_mut().rescaled();
			relayout(win, &web);
		}
	}

	/// Shows or hides web view `id`; hiding the focused one hands the
	/// keyboard back.
	pub fn set_visible(&self, win: &Win, id: WebViewId, visible: bool) {
		let Some(web) = self.find(id) else {
			return;
		};
		if web.visible.replace(visible) == visible {
			return;
		}
		{
			let mut present = web.present.borrow_mut();
			let (rect, look) = (present.page(), present.look().clone());
			present.place(rect, Some(&look), visible);
		}
		win.commit_soon();
		// A driven page runs on hidden (its scripts wait for its animation
		// frames); only its surfaces go.
		#[cfg(feature = "webview-drive")]
		let running = visible || web.driver.borrow().is_some();
		#[cfg(not(feature = "webview-drive"))]
		let running = visible;
		web.with_page(|page| page.set_visible(running));
		if !visible && self.focused.get() == Some(id) {
			self.blur();
		}
	}

	/// Loads `url` in web view `id`.
	pub fn navigate(&self, id: WebViewId, url: &str) {
		if let Some(web) = self.find(id) {
			web.with_page(|page| page.load(url));
		}
	}

	/// Opens web view `id`'s Web Inspector (`None`, also without such a
	/// view or a page), or says where it is instead ([`Page::inspect`]).
	pub fn inspect(&self, id: WebViewId) -> Option<WebInspector> {
		let web = self.find(id)?;
		let page = web.page.try_borrow().ok()?;
		page.as_ref()?.inspect()
	}

	/// Moves web view `id` through history, reloads or stops it.
	pub fn go(&self, id: WebViewId, nav: WebNav) {
		if let Some(web) = self.find(id) {
			web.with_page(|page| page.go(nav));
		}
	}

	/// Erases every cookie, storage and cache entry of `store` and of the
	/// proxied stores beside it this window's pages keep theirs in (nothing
	/// for a private one: its data goes with its page), then reloads this
	/// window's pages keeping their data there. Before any page loaded the
	/// engine, nothing holds the store: its directories are removed.
	pub fn clear(&self, store: WebStore<'_>) {
		let Some(dir) = engine::store_dir(store) else {
			return;
		};
		let Some(engine) = Engine::loaded() else {
			let (data, cache) = engine::store_dirs(&dir);
			tracing::debug!("removing an unused web store's directories");
			stencil_thread::pool(stencil_thread::Qos::Background).spawn(move || {
				for dir in [data, cache].into_iter().flatten() {
					if let Err(e) = std::fs::remove_dir_all(&dir)
						&& e.kind() != std::io::ErrorKind::NotFound
					{
						tracing::warn!(error = %e, "cannot remove website data");
					}
				}
			});
			return;
		};
		let erased: Vec<(String, Vec<Weak<Web>>)> = {
			let views = self.views.borrow();
			let mut dirs = vec![dir.clone()];
			for own in views
				.iter()
				.filter(|web| web.family.as_ref() == Some(&dir))
				.filter_map(|web| web.store.clone())
			{
				if !dirs.contains(&own) {
					dirs.push(own);
				}
			}
			dirs
				.into_iter()
				.map(|dir| {
					let pages = views
						.iter()
						.filter(|web| web.store.as_ref() == Some(&dir))
						.map(Rc::downgrade)
						.collect();
					(dir, pages)
				})
				.collect()
		};
		for (dir, pages) in erased {
			tracing::debug!(pages = pages.len(), "erasing website data");
			engine.clear(&dir, move || {
				for web in pages.iter().filter_map(Weak::upgrade) {
					web.with_page(|page| page.go(WebNav::Reload));
				}
			});
		}
	}

	/// Runs `op` on web view `id`'s page (driven from its first call on);
	/// `None` when the answer follows as [`WebViewEvent::Answer`].
	#[cfg(feature = "webview-drive")]
	pub fn call(
		&self,
		win: &Win,
		id: WebViewId,
		call: u64,
		op: WebCall,
	) -> Option<Result<WebAnswer, String>> {
		let Some(web) = self.find(id) else {
			tracing::debug!(id = id.0, call, "web call refused: no such web view");
			return Some(Err(format!("no web view {}", id.0)));
		};
		let Some(engine) = Engine::loaded() else {
			tracing::debug!(id = id.0, call, "web call refused: no web engine");
			return Some(Err(String::from("the page did not load: no web engine")));
		};
		if web.driver.borrow().is_none() {
			let events = Rc::clone(&self.events);
			let report = Box::new(move |event| events.borrow_mut().push((id, event)));
			let Some(driver) = drive::Driver::new(engine, &web, &win.shared, report) else {
				tracing::warn!(id = id.0, "cannot start driving a web view");
				return Some(Err(String::from("the page did not load")));
			};
			web.driver.replace(Some(driver));
			if !web.visible.get() {
				web.with_page(|page| page.set_visible(true));
			}
		}
		let driver = web.driver.borrow();
		let result = driver.as_ref().and_then(|driver| driver.call(call, op));
		if let Some(Err(why)) = &result {
			tracing::debug!(id = id.0, call, error = %why, "web call refused");
		}
		result
	}

	/// Gives web view `id` the keyboard (`on`) or hands it back to the app.
	pub fn focus(&self, win: &Win, id: WebViewId, on: bool) {
		if on {
			self.focus_page(win, id);
		} else if self.focused.get() == Some(id) {
			self.blur();
		}
	}

	/// Focuses web view `id`, blurring another. The new page's focus is
	/// reported before the old one's loss: the app brings its focus in step
	/// after each report, and a loss alone (no page focused yet) would have
	/// it focus the old page again, whose own pair of reports would then
	/// trade focus between the two forever.
	fn focus_page(&self, win: &Win, id: WebViewId) {
		if self.focused.get() == Some(id) || self.find(id).is_none() {
			return;
		}
		let previous = self.focused.replace(Some(id));
		if let Some(web) = previous.and_then(|old| self.find(old)) {
			web.set_focused(false);
		}
		let active = win.shared.seat.keyboard_focus.get() == Some(win.id);
		if let Some(web) = self.find(id) {
			web.set_focused(active);
		}
		self.report(id, WebViewEvent::Focus(true));
		if let Some(old) = previous {
			self.report(old, WebViewEvent::Focus(false));
		}
	}

	/// Takes the keyboard from the focused page, if any.
	pub fn blur(&self) {
		let Some(id) = self.focused.take() else {
			return;
		};
		if let Some(web) = self.find(id) {
			web.set_focused(false);
		}
		self.report(id, WebViewEvent::Focus(false));
	}

	/// The window gained or lost the keyboard: the focused page follows.
	pub fn window_focus(&self, focused: bool) {
		if let Some(web) = self.focused.get().and_then(|id| self.find(id)) {
			web.set_focused(focused);
		}
	}

	/// Removes web view `id`.
	pub fn destroy(&self, id: WebViewId) {
		let web = {
			let mut views = self.views.borrow_mut();
			let Some(at) = views.iter().position(|w| w.id == id) else {
				return;
			};
			views.remove(at)
		};
		if self.focused.get() == Some(id) {
			self.focused.set(None);
		}
		if self.over.get().is_some_and(|o| o.view == id) {
			self.over.set(None);
		}
		tracing::debug!(id = id.0, "web view closed");
		close(&web);
	}

	/// Removes every web view (the window is going).
	pub fn close_all(&self) {
		let views = std::mem::take(&mut *self.views.borrow_mut());
		if !views.is_empty() {
			tracing::debug!(count = views.len(), "web views closed with their window");
		}
		for web in &views {
			close(web);
		}
		self.focused.set(None);
		self.over.set(None);
		self.events.borrow_mut().clear();
	}

	/// Stacks the views in `order`, back to front, above the ones it leaves
	/// out; applies with the window's next commit (Wayland) or at once
	/// (X11).
	pub fn order(&self, win: &Win, order: &[WebViewId]) {
		win.commit_soon();
		let mut views = self.views.borrow_mut();
		let mut listed: Vec<_> = views.extract_if(.., |w| order.contains(&w.id)).collect();
		listed.sort_by_key(|w| order.iter().position(|id| *id == w.id));
		views.extend(listed);
		let mut below: Option<Rc<Web>> = None;
		for web in views.iter() {
			if let Some(below) = &below {
				web.present.borrow().stack_above(&below.present.borrow());
			}
			below = Some(Rc::clone(web));
		}
	}

	/// Queues a still of web view `id`'s frame ([`WebViewEvent::Snapshot`]);
	/// nothing before its first frame.
	pub fn snapshot(&self, id: WebViewId) {
		let still = self
			.find(id)
			.and_then(|web| web.present.borrow().snapshot());
		if let Some(still) = still {
			self.report(id, WebViewEvent::Snapshot(still));
		}
	}

	/// When the window must run the views next: now with reports waiting,
	/// else when a page may draw again (a frame callback counts as lost on
	/// Wayland, a refresh passed on X11).
	pub fn due(&self) -> Option<f64> {
		if !self.events.borrow().is_empty() {
			return Some(0.0);
		}
		self
			.views
			.borrow()
			.iter()
			.filter_map(|w| w.present.borrow().due())
			.reduce(f64::min)
	}

	/// Lets pages whose frame callback is lost (Wayland) or whose refresh
	/// passed (X11) draw on, then delivers what they reported to `win`'s
	/// app.
	pub fn service(&self, win: &Win, now: f64) {
		let views = self.views.borrow().clone();
		for web in views {
			if web.present.borrow_mut().service(now) {
				web.with_page(Page::frame_done);
			}
		}
		let events = std::mem::take(&mut *self.events.borrow_mut());
		if events.is_empty() {
			return;
		}
		let _span = tracing::trace_span!("web_events", count = events.len()).entered();
		for (id, mut event) in events {
			if let WebViewEvent::ContextMenu(menu) = &mut event {
				menu.at = self.menu_at(id).into();
			}
			win.dispatch(Event::WebView { id, event });
		}
	}

	// ------------------------------------------------------------ surfaces

	/// The frame callback of web view `id` arrived (Wayland).
	pub fn frame_done(&self, id: WebViewId) {
		let Some(web) = self.find(id) else {
			return;
		};
		let done = match &mut *web.present.borrow_mut() {
			Presenter::Wayland(present) => present.frame_done(),
			Presenter::X11(_) => false,
		};
		if done {
			web.with_page(Page::frame_done);
		}
	}

	/// The compositor let go of a buffer of web view `id` (Wayland).
	pub fn released(&self, id: WebViewId, slot: Slot) {
		if let Some(web) = self.find(id) {
			let effects = match &mut *web.present.borrow_mut() {
				Presenter::Wayland(present) => present.released(slot),
				Presenter::X11(_) => return,
			};
			web.apply(effects);
		}
	}

	/// The compositor created (`Some`) or refused the buffer of web view
	/// `id`'s GPU buffer `key` (Wayland).
	pub fn imported(&self, id: WebViewId, key: usize, buffer: Option<WlBuffer>) {
		let web = self.find(id);
		let effects = if let Some(Presenter::Wayland(present)) = web
			.as_ref()
			.map(|web| web.present.borrow_mut())
			.as_deref_mut()
		{
			present.imported(key, buffer)
		} else {
			if let Some(buffer) = buffer {
				buffer.destroy();
			}
			return;
		};
		if let Some(web) = web {
			web.apply(effects);
		}
	}

	/// The X11 presenter of the page in child window `window`, if one of
	/// these views has it.
	fn x11_window(&self, window: u32) -> Option<Rc<Web>> {
		self
			.views
			.borrow()
			.iter()
			.find(|web| matches!(&*web.present.borrow(), Presenter::X11(p) if p.window() == window))
			.cloned()
	}

	// ------------------------------------------------------------ input

	/// Whether the pointer is over a page (its events are the views').
	pub const fn pointing(&self) -> bool {
		self.over.get().is_some()
	}

	/// Whether a mouse button pressed into a page is held (the press's
	/// implicit grab keeps the pointer's events coming).
	pub const fn pressed(&self) -> bool {
		self.buttons.get() != 0
	}

	// ------------------------------------------- input by position (X11)

	/// The frontmost web view taking the pointer at `pos` (window points):
	/// showing there, interactive or taking the wheel.
	fn view_at(&self, pos: Point64) -> Option<WebViewId> {
		self
			.views
			.borrow()
			.iter()
			.rev()
			.find(|web| web.present.borrow().takes_input_at(pos))
			.map(|web| web.id)
	}

	/// `pos` (window points) relative to web view `view`'s window, while it
	/// shows.
	fn local(&self, view: WebViewId, pos: Point64) -> Option<Point64> {
		let (x, y) = self.find(view)?.present.borrow().strip_origin(0)?;
		Some(Point64 { x: pos.x - x, y: pos.y - y })
	}

	/// The pointer came into `win` (`entered`) or moved within it to `pos`
	/// (window points), where the pages' windows take no input (X11): it
	/// crosses between the app and the frontmost page there as their
	/// surfaces' enters and leaves would (not while a button is held: what
	/// it was pressed on keeps it), then moves.
	pub fn pointer_at(&self, win: &Win, pos: Point64, entered: bool) {
		if self.cross(win, pos, entered) {
			return;
		}
		if let Some(local) = self.over.get().and_then(|over| self.local(over.view, pos)) {
			self.pointer_motion(win, local);
		} else {
			win.pointer_motion(pos);
		}
	}

	/// A mouse button (evdev `code`) went down or up at `pos` (window
	/// points; see [`pointer_at`](Self::pointer_at)): to the page there, else
	/// the app.
	pub fn button_at(&self, win: &Win, pos: Point64, code: u32, pressed: bool) {
		self.cross(win, pos, false);
		if self.pointing() {
			self.pointer_button(win, code, pressed);
		} else {
			win.pointer_button(code, pressed);
		}
	}

	/// Moves the pointer from what it is over to what takes it at `pos`
	/// (from outside the window when `entered`); `true` when it did (the
	/// enter carried the motion).
	fn cross(&self, win: &Win, pos: Point64, entered: bool) -> bool {
		let target = self.view_at(pos);
		let current = self.over.get().map(|over| over.view);
		let held = self.pressed() || win.shared.seat.buttons.get() != 0;
		if !entered && (current == target || held) {
			return false;
		}
		if !entered {
			match current {
				Some(_) => self.pointer_leave(win),
				None => win.pointer_leave(),
			}
		}
		if let Some((view, local)) = target.and_then(|view| Some((view, self.local(view, pos)?))) {
			self.pointer_enter(win, view, 0, local);
		} else {
			self.over.set(None);
			win.pointer_enter(pos, false);
		}
		true
	}

	/// A finger touched down at `pos` (window points) where the pages'
	/// windows take no input (X11): to the frontmost page taking input
	/// there, which keeps the touch (`false`: none, the app's).
	pub fn touch_down_at(&self, win: &Win, id: i32, pos: Point64) -> bool {
		let Some(view) = self.view_at(pos) else {
			return false;
		};
		win.shared.seat.touches.borrow_mut().push(Touch {
			id,
			window: win.id,
			pos,
			primary: false,
			web: Some((view, 0)),
		});
		self.touch_at(win, view, id, TouchPhase::Down, pos);
		true
	}

	/// A finger of web view `view` touched down, moved or lifted at `pos`
	/// (window points; see [`touch_down_at`](Self::touch_down_at)).
	pub fn touch_at(&self, win: &Win, view: WebViewId, id: i32, phase: TouchPhase, pos: Point64) {
		let Some(web) = self.find(view) else {
			return;
		};
		if phase == TouchPhase::Down {
			self.focus_page(win, view);
		}
		let (x, y) = web.to_page(pos);
		web.with_page(|page| page.input(&Input::Touch { id, phase, x, y }));
	}

	/// The web view of `over`, if it takes clicks, with the pointer's
	/// position in its frame's device px.
	fn interactive(&self, over: Over) -> Option<(Rc<Web>, (f64, f64))> {
		let web = self.find(over.view)?;
		let interactive = web.present.borrow().look().interactive && !self.menu.get();
		interactive.then(|| {
			let at = web.to_page(over.pos);
			(web, at)
		})
	}

	/// The pointer entered strip `strip` of web view `view` at `local`
	/// (surface-local points).
	pub fn pointer_enter(&self, win: &Win, view: WebViewId, strip: usize, local: Point64) {
		let Some(web) = self.find(view) else {
			return;
		};
		let Some((x, y)) = web.present.borrow().strip_origin(strip) else {
			return;
		};
		let pos = Point64 { x: x + local.x, y: y + local.y };
		let over = Over { view, strip, pos };
		self.over.set(Some(over));
		match self.interactive(over) {
			Some(_) => {
				win.apply_cursor(Cursor::Default);
				self.pointer_motion(win, local);
			},
			None => win.pointer_enter(pos, false),
		}
	}

	/// The pointer left the strip it was over.
	pub fn pointer_leave(&self, win: &Win) {
		let Some(over) = self.over.take() else {
			return;
		};
		self.buttons.set(0);
		match self.find(over.view) {
			Some(web) if web.present.borrow().look().interactive => {
				web.with_page(|page| page.input(&Input::Leave));
			},
			_ => win.pointer_leave(),
		}
	}

	/// Pointer motion to `local` on the strip it is over.
	pub fn pointer_motion(&self, win: &Win, local: Point64) {
		let Some(mut over) = self.over.get() else {
			return;
		};
		let Some(web) = self.find(over.view) else {
			return;
		};
		let Some((x, y)) = web.present.borrow().strip_origin(over.strip) else {
			return;
		};
		over.pos = Point64 { x: x + local.x, y: y + local.y };
		self.over.set(Some(over));
		match self.interactive(over) {
			Some((web, (x, y))) => {
				let held = win.shared.seat.held.get();
				let buttons = self.buttons.get();
				web.with_page(|page| page.input(&Input::Motion { x, y, buttons, held }));
			},
			None => win.pointer_motion(over.pos),
		}
	}

	/// A mouse button (evdev `code`) went down or up over a page: a press
	/// into it focuses it. The side buttons go to the app, which moves
	/// pages through their history with them as browsers do (neither engine
	/// does it for a page).
	pub fn pointer_button(&self, win: &Win, code: u32, pressed: bool) {
		let Some(over) = self.over.get() else {
			return;
		};
		// A button pressed into the page lifts there, also once a menu of
		// the app's shows (the press may have asked for it).
		let lifts = !pressed
			&& BUTTONS
				.iter()
				.any(|&(c, _, bit)| c == code && self.buttons.get() & bit != 0);
		let target = if lifts {
			self.find(over.view).map(|web| {
				let at = web.to_page(over.pos);
				(web, at)
			})
		} else {
			self.interactive(over)
		};
		let Some((web, (x, y))) = target.filter(|_| !side_button(code)) else {
			// Pointer motion over a page that takes it never reached the app.
			win.shared.seat.pointer_pos.set(over.pos);
			win.pointer_button(code, pressed);
			return;
		};
		let Some(&(_, button, bit)) = BUTTONS.iter().find(|(c, ..)| *c == code) else {
			return;
		};
		let held = win.shared.seat.held.get();
		let mut clicks = 1;
		if pressed {
			self.buttons.update(|held| held | bit);
			let press = Press::next(self.last_press.get(), now(), over.pos, button, MULTI_CLICK);
			self.last_press.set(Some(press));
			clicks = press.clicks;
			self.focus_page(win, over.view);
		} else {
			self.buttons.update(|held| held & !bit);
		}
		let buttons = self.buttons.get();
		web.with_page(|page| {
			page.input(&Input::Button { x, y, button, pressed, buttons, clicks, held });
		});
	}

	/// A pointer frame's scroll over a page (`dx`, `dy` in points, positive
	/// towards the bottom right). Wheel-only views take it too.
	pub fn scroll(&self, win: &Win, dx: f64, dy: f64) -> bool {
		let Some(over) = self.over.get() else {
			return false;
		};
		let Some(web) = self.find(over.view) else {
			return false;
		};
		if !web.present.borrow().look().wheel || self.menu.get() {
			return false;
		}
		let (x, y) = web.to_page(over.pos);
		let (sx, sy) = web.density();
		let held = win.shared.seat.held.get();
		web.with_page(|page| {
			page.input(&Input::Scroll { x, y, dx: dx * sx, dy: dy * sy, held });
		});
		true
	}

	/// A finger touched down, moved or lifted on strip `strip` of `view` at
	/// `local` (`None` for moves and lifts: the last strip touched).
	pub fn touch(
		&self,
		win: &Win,
		view: WebViewId,
		strip: usize,
		id: i32,
		phase: TouchPhase,
		local: Point64,
	) {
		let Some(web) = self.find(view) else {
			return;
		};
		let Some((sx0, sy0)) = web.present.borrow().strip_origin(strip) else {
			return;
		};
		let pos = Point64 { x: sx0 + local.x, y: sy0 + local.y };
		if phase == TouchPhase::Down {
			self.focus_page(win, view);
		}
		let (x, y) = web.to_page(pos);
		web.with_page(|page| page.input(&Input::Touch { id, phase, x, y }));
	}

	/// Whether the focused page takes the keys: one has focus and no menu
	/// of the app's shows (which takes them, as a native menu would).
	pub const fn keyed(&self) -> bool {
		self.focused.get().is_some() && !self.menu.get()
	}

	/// A context menu the app draws in the window shows (`true`) or no
	/// longer does. While it shows, the keyboard, presses, motion and the
	/// wheel over the pages go to the app as a native menu's grab would
	/// take them, so a press on a page dismisses the menu instead of
	/// reaching the page.
	pub fn set_menu_shown(&self, shown: bool) {
		if self.menu.replace(shown) != shown {
			tracing::debug!(shown, "the app's menu holds the pages' input");
		}
	}

	/// Feeds a key to the focused page; `false` without one. Its clipboard
	/// chords ([`keys::clipboard_chord`]) go through the system clipboard
	/// ([`clipboard`]); Ctrl+Shift+V pastes plain text.
	pub fn key(
		&self,
		win: &Win,
		code: u32,
		sym: u32,
		pressed: bool,
		text: Option<String>,
		held: Held,
	) -> bool {
		let Some(web) = self.focused.get().and_then(|id| self.find(id)) else {
			return false;
		};
		if pressed
			&& let Some(command) = keys::clipboard_chord(code, sym, held)
			&& clipboard(win, &web, command, held.ctrl && held.shift)
		{
			return true;
		}
		web.with_page(|page| page.input(&Input::Key { code, sym, pressed, text, held }));
		true
	}

	/// Carries Edit command `command` out in web view `id`'s page (a row of
	/// the context menu it asked for, [`WebViewEvent::ContextMenu`]) as its
	/// key would, through the system clipboard ([`clipboard`]).
	pub fn edit(&self, win: &Win, id: WebViewId, command: EditCommand) {
		let Some(web) = self.find(id) else {
			return;
		};
		let name = match command {
			EditCommand::Undo => c"Undo",
			EditCommand::Redo => c"Redo",
			EditCommand::Cut => c"Cut",
			EditCommand::Copy => c"Copy",
			EditCommand::Paste => c"Paste",
			EditCommand::SelectAll => c"SelectAll",
			_ => return,
		};
		if clipboard(win, &web, command, false) {
			return;
		}
		web.with_page(|page| page.view().edit(name));
	}

	/// Where the context menu web view `id` asked for opens (window points):
	/// at the pointer over it, else in its middle (the Menu key).
	fn menu_at(&self, id: WebViewId) -> Point64 {
		if let Some(over) = self.over.get().filter(|over| over.view == id) {
			return over.pos;
		}
		let page = self
			.find(id)
			.map_or_default(|web| web.present.borrow().page());
		Point64 { x: page.x + page.width / 2.0, y: page.y + page.height / 2.0 }
	}
}

/// Carries clipboard chord `command` of `web`'s page through the system
/// clipboard, which the engines' own never reach here: WPE WebKit keeps
/// one in memory, and WebKitGTK's connection to a Wayland compositor never
/// has the keyboard focus the compositor gives the clipboard to (its reads
/// fail, and crash WebKitGTK 2.54.0 and 2.54.1; its writes are refused).
/// A paste takes the system clipboard's text and HTML (only its text when
/// `plain`): staged on WPE WebKit's clipboard for the key's own paste (a
/// plain one runs WebKit's `PasteAsPlainText` instead of the key), handed
/// to a WebKitGTK page with its image too as a `paste` event of the page's
/// own instead of the key ([`View::paste`](webkit::View::paste); `true`:
/// the key is used up). What a copy or cut puts on the engine's clipboard
/// goes on the system's too. WebKitGTK on X11 reaches the clipboard itself.
fn clipboard(win: &Win, web: &Web, command: EditCommand, plain: bool) -> bool {
	let Ok(page) = web.page.try_borrow() else {
		return false;
	};
	let Some(page) = page.as_ref() else {
		return false;
	};
	let wpe = page.is_wpe();
	if !wpe && win.wayland().is_none() {
		return false;
	}
	let shared = &win.shared;
	match command {
		EditCommand::Paste => {
			let text = shared.server.clipboard_text(shared).unwrap_or_default();
			// WPE WebKit's clipboard takes no image.
			let kinds: &[&str] = match (plain, wpe) {
				(true, _) => &[],
				(false, true) => &[HTML],
				(false, false) => &[HTML, PNG],
			};
			let flavors = shared.server.clipboard_flavors(kinds);
			let flavor = |kind: &str| {
				flavors
					.iter()
					.find(|(k, _)| k == kind)
					.map(|(_, bytes)| bytes.as_slice())
			};
			let html = flavor(HTML).and_then(|bytes| std::str::from_utf8(bytes).ok());
			tracing::debug!(
				bytes = text.len(),
				html = html.is_some(),
				plain,
				wpe,
				"system clipboard pasted into a page"
			);
			if !wpe {
				page.view().paste(&text, html, flavor(PNG));
				return true;
			}
			if let Some(engine) = Engine::loaded() {
				engine.stage_paste(&text, html);
			}
			if plain {
				page.view().edit(c"PasteAsPlainText");
			}
			plain
		},
		EditCommand::Copy | EditCommand::Cut => {
			let shared = Rc::downgrade(shared);
			page.view().watch_copy(move |text| {
				let Some(text) = text.filter(|text| !text.is_empty()) else {
					return;
				};
				if let Some(shared) = shared.upgrade() {
					tracing::debug!(bytes = text.len(), "page copy placed on the clipboard");
					let data = ClipboardData { text: Some(text), ..ClipboardData::default() };
					shared.server.set_clipboard(&shared, &data);
				}
			});
			false
		},
		_ => false,
	}
}

/// Where `web`'s frames go: its presenter, then its page for what the
/// presenter asks back.
fn sink(web: &Rc<Web>) -> Sink {
	let (frames, gone): (Weak<Web>, Weak<Web>) = (Rc::downgrade(web), Rc::downgrade(web));
	Sink {
		frame: Box::new(move |frame| {
			let Some(web) = frames.upgrade() else {
				return;
			};
			let effects = web.present.borrow_mut().frame(frame);
			web.apply(effects);
		}),
		gone:  Box::new(move |key| {
			if let Some(web) = gone.upgrade() {
				web.present.borrow_mut().gone(key);
			}
		}),
	}
}

/// Lays `web`'s page out for its rectangle, look and `win`'s scale: at the
/// look's page box (else the rectangle over its zoom) over its page zoom,
/// drawn at the window's scale times both zooms.
fn relayout(win: &Win, web: &Web) {
	let (rect, look) = {
		let present = web.present.borrow();
		(present.page(), present.look().clone())
	};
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
	let layout = (
		css_w.round().max(1.0) as u32,
		css_h.round().max(1.0) as u32,
		win.scale() * zoom * page_zoom,
	);
	if web.layout.replace(layout) != layout {
		web.with_page(|page| page.resize(layout.0, layout.1, layout.2));
	}
}

/// Stops driving `web`'s page, destroys its surfaces, then the page.
fn close(web: &Web) {
	#[cfg(feature = "webview-drive")]
	if let Some(driver) = web.driver.take() {
		driver.close();
	}
	web.grabbing.take();
	let release = web.present.borrow_mut().destroy();
	web.with_page(|page| {
		for key in release {
			page.release(key);
		}
	});
	drop(web.page.take());
}

/// X11: the server exposed child window `window` of a page: its frame goes
/// in again.
pub fn exposed(shared: &Shared, window: u32) {
	for win in shared.all_windows() {
		if let Some(web) = win.webviews.x11_window(window) {
			if let Presenter::X11(present) = &mut *web.present.borrow_mut() {
				present.exposed();
			}
			return;
		}
	}
}

/// X11: the server finished reading shared-memory segment `seg` put into
/// child window `window` of a page.
pub fn put_done(shared: &Shared, window: u32, seg: u32) {
	for win in shared.all_windows() {
		if let Some(web) = win.webviews.x11_window(window) {
			if let Presenter::X11(present) = &mut *web.present.borrow_mut() {
				present.completed(seg);
			}
			return;
		}
	}
}

/// Whether evdev button `code` is a side button (`BTN_SIDE`, `BTN_EXTRA`:
/// back and forward).
fn side_button(code: u32) -> bool {
	BUTTONS.iter().any(|&(c, button, _)| {
		c == code && matches!(button, PointerButton::Back | PointerButton::Forward)
	})
}

/// The web surface `surface` belongs to, if it is one.
pub fn surface_of(surface: &wayland_client::protocol::wl_surface::WlSurface) -> Option<WebSurface> {
	surface.data::<WebSurface>().copied()
}
