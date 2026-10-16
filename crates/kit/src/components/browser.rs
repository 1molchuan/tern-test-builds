//! Browser views (`.kit-web`, `styles/browser.css`).
//!
//! A web page with a slim toolbar — back, forward, reload (stop while
//! loading), the address field,
//! open in the default browser — over the page area, a loading bar under
//! the toolbar and a failure note.
//!
//! The page area is the element the window's web view fills
//! ([`Document::embed_web`](stencil_ui::Document::embed_web)); under it, and
//! on its own headless where there is no web view, a card shows the page's
//! title and address. The window's driver (`stencil_window::DocWindow`)
//! creates, places, hides, navigates and focuses the native view; what the
//! page reports reaches the view as `WebView` events and becomes its
//! [`Page`]: title, address, loading bar, history buttons, failure note.
//!
//! Motion the native view cannot follow (scaling or cropping the page area)
//! shows a still of the page instead: [`BrowserView::freeze`] keeps the
//! native view out of sight and draws the page's latest still in the page
//! area (`.kit-web-snap`, top-left anchored, covering it), or the card until
//! one arrives; [`BrowserView::thaw`] shows the native view again and drops
//! the still a frame later. [`BrowserView::prepare`] asks for a still ahead
//! of a freeze (on press, before a drag threshold), so the motion starts on
//! the page rather than the card. Hosts that take no stills (the web,
//! headless) keep the card. A still the window stands in with (a
//! transformed page where web views cannot transform) draws the same way.
//! The app hears each still arrive ([`BrowserHost::page_still`]): a capture
//! of the view (a thumbnail) waits for it, since the native page never
//! shows in one.
//!
//! The address field loads what it holds on ↵ ([`target`]: an address, else
//! a web search; the same address reloads), Esc puts the page's address
//! back, and either way the page takes keyboard focus again. ⌘L is the app's
//! shortcut: it calls [`BrowserView::focus_address`]. [`BrowserView::inspect`]
//! opens the page's Web Inspector, in a window of its own where the platform
//! has one, else where [`BrowserHost::inspector`] shows it. A mouse's back and
//! forward side buttons anywhere over the view move through the page's
//! history, as in a browser: hosts whose engine ignores them (`WebKit`) hand
//! those presses over the native page to the document, `WebView2` goes
//! through history itself.
//!
//! The app hosts views through [`BrowserHost`], which hands the view with
//! the document to its handlers by id and receives what only the app can
//! decide. A view shows a [`Page`]: by default its own (the default hooks
//! apply reports and navigations to it), or the app's, which the app keeps
//! elsewhere (to persist it, or show it in several windows) and shows with
//! [`BrowserView::show`] after applying the reports itself. Policy stays
//! with the app: a web view draws above everything the document draws, so
//! the app hides it while its overlays cover the page
//! ([`Document::set_web_hidden`](stencil_ui::Document::set_web_hidden) on
//! [`BrowserView::page`]) and says when the page should have keyboard focus
//! ([`Document::web_focus`](stencil_ui::Document::web_focus)). The page
//! taking focus itself (a click into it, which the native view keeps from
//! the document) bubbles from the page area as a `WebView` event
//! ([`WebEvent::Focus`]), where an app with several views makes that one the
//! active one.
//!
//! ```ignore
//! // The view owns its page: only the host hook and the default browser.
//! impl BrowserHost for App {
//! 	fn browser(&mut self, _id: u64) -> Option<BrowserMut<'_, Self>> {
//! 		let view = self.web.as_mut()?;
//! 		Some(BrowserMut { ui: &mut self.ui, view })
//! 	}
//!
//! 	fn open_outside(&mut self, _id: u64, url: &str) {
//! 		self.system.open_url(url);
//! 	}
//!
//! 	fn inspector(&mut self, id: u64, inspector: &WebInspector) {
//! 		match inspector {
//! 			WebInspector::Page(url) => self.open_outside(id, url),
//! 			WebInspector::Unavailable(why) => self.toast(why),
//! 		}
//! 	}
//! }
//!
//! app.web = Some(BrowserView::mount(&mut app.ui, panel, 0, Page::new(url)));
//!
//! // The app owns its pages (Tern's browser blocks live in its session):
//! fn page_event(&mut self, id: u64, event: &WebEvent) {
//! 	if self.session.web_event(id, event) {
//! 		self.render(); // calls `view.show(ui, page)` for each block
//! 	}
//! }
//! ```

use std::{fmt::Write as _, rc::Rc};

use stencil_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, HasUi, Key, NodeId, PaintCx, Painter, PointerButton, Ui, WebEvent,
	WebInspector, WebNav,
	css::{Length, Property as P},
	gfx, ui,
};

/// What a blank page is called until it shows one.
const BLANK: &str = "New page";
/// How long a thawed view keeps its still under the native view (ms): one
/// 60 Hz refresh, so the still goes the frame after the page shows again.
const RELEASE_MS: f64 = 1000.0 / 60.0;
/// Where text that is not an address is looked up.
const SEARCH: &str = "https://duckduckgo.com/?q=";

/// A web page as a browser view shows it: its address, what the web view
/// last reported and the zoom the user gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
	/// The address shown: what the page reports, else what was asked for
	/// (empty: a blank page).
	pub url:     String,
	/// The page's title, empty until it reports one.
	pub title:   String,
	/// Load progress (`0..1`) while loading.
	pub loading: Option<f32>,
	/// History can go back.
	pub back:    bool,
	/// History can go forward.
	pub forward: bool,
	/// Why the page could not load.
	pub error:   Option<String>,
	/// The website data store the page keeps its cookies and storage in
	/// (`None`: the app's default one; see
	/// [`Document::set_web_profile`](stencil_ui::Document::set_web_profile)).
	/// A web view already made keeps the store it was made with.
	pub profile: Option<String>,
	/// The zoom the user gave the page (1: none), on top of any the app
	/// applies; the app sets the product
	/// ([`Document::set_web_page_zoom`](stencil_ui::Document::set_web_page_zoom)).
	pub zoom:    f32,
}

impl Default for Page {
	fn default() -> Self {
		Self {
			url:     String::new(),
			title:   String::new(),
			loading: None,
			back:    false,
			forward: false,
			error:   None,
			profile: None,
			zoom:    1.0,
		}
	}
}

impl Page {
	/// A page about to load `url` (blank while empty).
	pub fn new(url: String) -> Self {
		Self { loading: (!url.is_empty()).then_some(0.0), url, ..Self::default() }
	}

	/// Points the page at `url`: loading it, history, profile and zoom kept.
	pub fn navigate(&mut self, url: &str) {
		*self = Self {
			back: self.back,
			forward: self.forward,
			profile: self.profile.take(),
			zoom: self.zoom,
			..Self::new(url.to_owned())
		};
	}

	/// The page's site: its host without `www.`, or "New page" while blank.
	pub fn site(&self) -> String {
		let rest = self
			.url
			.split_once("://")
			.map_or(self.url.as_str(), |(_, rest)| rest);
		let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
		let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
		let host = host.strip_prefix("www.").unwrap_or(host);
		if host.is_empty() || self.url.starts_with("about:") {
			String::from(BLANK)
		} else {
			host.to_owned()
		}
	}

	/// Applies what the web view reported; whether anything shown changed.
	/// A blank page's `about:blank` keeps the address empty; a navigation
	/// starting clears the last failure.
	pub fn apply(&mut self, event: &WebEvent) -> bool {
		let before = self.clone();
		match event {
			WebEvent::Title(title) => title.clone_into(&mut self.title),
			WebEvent::Url(url) if url.is_empty() || url == "about:blank" => {},
			WebEvent::Url(url) => url.clone_into(&mut self.url),
			WebEvent::Progress(p) if *p >= 1.0 => self.loading = None,
			WebEvent::Progress(p) => {
				if self.loading.is_none() {
					self.error = None;
				}
				self.loading = Some(*p as f32);
			},
			WebEvent::Failed(error) => {
				self.error = Some(error.clone());
				self.loading = None;
			},
			WebEvent::History { back, forward } => {
				self.back = *back;
				self.forward = *forward;
			},
			WebEvent::Focus(_)
			| WebEvent::NewWindow(_)
			| WebEvent::Snapshot { .. }
			| WebEvent::Inspector(_) => {},
		}
		*self != before
	}
}

/// `input` as a web address when it reads as one, else `None`.
///
/// Kept when it names its scheme, `http://` for this machine (`localhost`
/// and its subdomains, IP addresses), else `https://` for a dotted host
/// name. `None` for anything else (words, spaces).
pub fn address(input: &str) -> Option<String> {
	let text = input.trim();
	if text.is_empty() || text.chars().any(char::is_whitespace) {
		return None;
	}
	if let Some((scheme, rest)) = text.split_once("://") {
		let scheme_ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
			&& scheme
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
		return (scheme_ok && !rest.is_empty()).then(|| text.to_owned());
	}
	if text.starts_with("about:") || text.starts_with("data:") {
		return Some(text.to_owned());
	}
	let host = text.split(['/', '?', '#']).next().unwrap_or_default();
	let name = match host.rsplit_once(':') {
		Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
		_ => host,
	};
	let name = name.trim_start_matches('[').trim_end_matches(']');
	if name.parse::<std::net::IpAddr>().is_ok() {
		return Some(format!("http://{text}"));
	}
	let labels_ok = name
		.split('.')
		.all(|label| !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-'));
	if !labels_ok {
		return None;
	}
	// `localhost` and every name under it are loopback (RFC 6761).
	if name.rsplit('.').next() == Some("localhost") {
		return Some(format!("http://{text}"));
	}
	name.contains('.').then(|| format!("https://{text}"))
}

/// What the address field loads for `input`: its [`address`], else a web
/// search for it; `None` when it is blank.
pub fn target(input: &str) -> Option<String> {
	let text = input.trim();
	if text.is_empty() {
		return None;
	}
	Some(address(text).unwrap_or_else(|| {
		let mut url = String::from(SEARCH);
		for byte in text.bytes() {
			match byte {
				b' ' => url.push('+'),
				b if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') => {
					url.push(char::from(b));
				},
				b => {
					write!(url, "%{b:02X}").ok();
				},
			}
		}
		url
	}))
}

/// The app document hosting browser views: gives the views' handlers the
/// view and the document by id, and receives what only the app decides.
pub trait BrowserHost: HasUi + Sized + 'static {
	/// Browser view `id` with the document; `None` once it is gone.
	fn browser(&mut self, id: u64) -> Option<BrowserMut<'_, Self>>;

	/// View `id`'s open button asks for `url` in the default browser: hosts
	/// route it to the platform (e.g. `stencil_window::System::open_url`).
	fn open_outside(&mut self, id: u64, url: &str);

	/// View `id`'s page reported its title, address, load progress, a
	/// failure or its history. The default applies it to the page the view
	/// shows ([`BrowserMut::apply`]); hosts keeping the page apply it to
	/// theirs and show the result ([`BrowserView::show`]).
	fn page_event(&mut self, id: u64, event: &WebEvent) {
		if let Some(mut view) = self.browser(id) {
			view.apply(event);
		}
	}

	/// The address field of view `id` asks to load `url` (not the address
	/// shown). The default points the page the view shows there
	/// ([`BrowserMut::navigate`]); hosts keeping the page point theirs.
	fn navigate(&mut self, id: u64, url: &str) {
		if let Some(mut view) = self.browser(id) {
			view.navigate(url);
		}
	}

	/// View `id`'s page asked for a new window at `url` (a
	/// `target="_blank"` link, `window.open`). The default loads it in the
	/// view; hosts may open a view beside instead.
	fn new_window(&mut self, id: u64, url: &str) {
		self.navigate(id, url);
	}

	/// View `id`'s Web Inspector ([`BrowserView::inspect`]) did not open in
	/// a window of its own: hosts show its page (WPE WebKit serves one) and
	/// tell the user where to inspect instead when it has none.
	fn inspector(&mut self, id: u64, inspector: &WebInspector);

	/// A still of view `id`'s page arrived ([`stencil_ui::WebSlot::still`],
	/// asked for by [`BrowserView::prepare`] or [`BrowserView::freeze`]); a
	/// frozen view's page area draws it from its next paint. Nothing by
	/// default; a host capturing the view (a thumbnail of it) captures it
	/// now.
	fn page_still(&mut self, _id: u64) {}
}

/// A browser view borrowed from its [`BrowserHost`] with the document.
pub struct BrowserMut<'a, A: 'static> {
	/// The document.
	pub ui:   &'a mut Ui<A>,
	/// The view.
	pub view: &'a mut BrowserView,
}

impl<A: 'static> BrowserMut<'_, A> {
	/// Applies what the page reported to the page the view shows, and shows
	/// the result.
	pub fn apply(&mut self, event: &WebEvent) {
		let mut page = self.view.page.clone();
		if page.apply(event) {
			self.view.show(self.ui, &page);
		}
	}

	/// Points the page the view shows at `url`, and shows it loading.
	pub fn navigate(&mut self, url: &str) {
		let mut page = self.view.page.clone();
		page.navigate(url);
		self.view.show(self.ui, &page);
	}
}

/// One mounted browser view (see the module docs).
pub struct BrowserView {
	/// `.kit-web`.
	root:    NodeId,
	/// `.kit-web-bar`.
	bar:     NodeId,
	/// The back button.
	back:    NodeId,
	/// The forward button.
	forward: NodeId,
	/// The reload (stop while loading) button.
	reload:  NodeId,
	/// The address field.
	field:   NodeId,
	/// `.kit-web-page`: the web view's element.
	page_el: NodeId,
	/// The card's title.
	title:   NodeId,
	/// The card's address.
	address: NodeId,
	/// The card's loading or failure note.
	note:    NodeId,
	/// The loading bar.
	loading: NodeId,
	/// `.kit-web-snap`: where a still of the page draws.
	snap:    NodeId,
	/// The view's id with its host.
	id:      u64,
	/// Frozen ([`BrowserView::freeze`]).
	frozen:  bool,
	/// The page shown.
	page:    Page,
}

impl BrowserView {
	/// Mounts browser view `id` showing `page` under `parent`.
	///
	/// DOM: `<div class="kit-web"><div class="kit-web-bar" role="toolbar">`
	/// back, forward, reload (`button.icon-btn.kit-web-btn`), the address
	/// field (`input.kit-web-url`), open in the default browser `</div><div
	/// class="kit-web-page">` (the web view's element) holding the card
	/// (`.kit-web-card`: icon, `.kit-web-t` title, `.kit-web-u` address,
	/// `.kit-web-note`) `</div><div class="kit-web-prog"/></div>`; `.failed`
	/// on the root after a failure, `.on` on the loading bar while loading.
	pub fn mount<A: BrowserHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, page: Page) -> Self {
		let r = ui!(ui, parent =>
			<div class="kit-web">
				<div ref=bar class="kit-web-bar" role="toolbar" aria-label="Browser">
					<button ref=back class="icon-btn kit-web-btn" title="Back" aria-label="Back"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| go(app, id, Some(WebNav::Back))}><i:back/></button>
					<button ref=forward class="icon-btn kit-web-btn" title="Forward" aria-label="Forward"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| go(app, id, Some(WebNav::Forward))}><i:chev-r/></button>
					<button ref=reload class="icon-btn kit-web-btn" title="Reload" aria-label="Reload"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| go(app, id, None)}><i:redo/></button>
					<input ref=field class="kit-web-url" autocomplete="off" spellcheck="false"
						placeholder="Search or enter an address" aria-label="Address"
						on:keydown={move |app: &mut A, ev| field_key(app, id, ev)}/>
					<button class="icon-btn kit-web-btn" title="Open in the default browser"
						aria-label="Open in the default browser"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| open_outside(app, id)}><i:open/></button>
				</div>
				<div ref=page_el class="kit-web-page"
					on:webview={move |app: &mut A, ev| reported(app, id, ev)}>
					<div class="kit-web-card">
						<span class="kit-web-ic"><i:globe/></span>
						<div ref=title class="kit-web-t"/>
						<div ref=address class="kit-web-u"/>
						<div ref=note class="kit-web-note"/>
					</div>
					<div ref=snap class="kit-web-snap" aria-hidden="true"/>
				</div>
				<div ref=loading class="kit-web-prog"/>
			</div>
		);
		let mut view = Self {
			root: r.root,
			bar: r.bar,
			back: r.back,
			forward: r.forward,
			reload: r.reload,
			field: r.field,
			page_el: r.page_el,
			title: r.title,
			address: r.address,
			note: r.note,
			loading: r.loading,
			snap: r.snap,
			id,
			frozen: false,
			page,
		};
		ui.set_painter(view.snap, Some(still_painter(view.page_el)));
		// Captured: the toolbar's buttons keep their presses from bubbling.
		ui.on_capture(view.root, EventKind::PointerDown, move |app: &mut A, ev| {
			side_button(app, id, ev);
		});
		let page = view.page.clone();
		view.render(ui, &page);
		view
	}

	/// `.kit-web`, the view's root.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The toolbar, where hosts may append controls of their own.
	pub const fn toolbar(&self) -> NodeId {
		self.bar
	}

	/// The address field.
	pub const fn field(&self) -> NodeId {
		self.field
	}

	/// The page area: the element the web view fills (for
	/// [`Document::set_web_hidden`](stencil_ui::Document::set_web_hidden)
	/// and [`Document::web_focus`](stencil_ui::Document::web_focus)).
	pub const fn page(&self) -> NodeId {
		self.page_el
	}

	/// Shows `page`: toolbar, card, loading bar and the web view's address
	/// (a new address loads). Does nothing when it is the page shown.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, page: &Page) {
		if self.page != *page {
			self.render(ui, page);
		}
	}

	/// Asks for a still of the page ahead of a [`Self::freeze`] (on press,
	/// before a drag threshold), so the motion starts on the page. Nothing
	/// while frozen.
	pub fn prepare<A: 'static>(&self, ui: &mut Ui<A>) {
		if !self.frozen {
			ui.web_snapshot(self.page_el);
		}
	}

	/// Shows a still of the page instead of the native view, for motion it
	/// cannot follow (scaling, cropping): the native view stays live where
	/// it was, out of sight and taking no input, from the next frame; the
	/// page area draws the latest still ([`Self::prepare`]'s), or the card
	/// until one arrives (one is asked for when there is none). Does
	/// nothing while frozen.
	pub fn freeze<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.frozen {
			return;
		}
		self.frozen = true;
		ui.set_web_frozen(self.page_el, true);
		if ui.web_slot(self.page_el).is_some_and(|s| s.still.is_none()) {
			ui.web_snapshot(self.page_el);
		}
		ui.add_class(self.root, "frozen");
		ui.mark_paint(self.snap);
	}

	/// Shows the native view again (in the next frame) and drops the still
	/// the frame after, once the page covers it. Does nothing unless frozen.
	pub fn thaw<A: BrowserHost>(&mut self, ui: &mut Ui<A>) {
		if !self.frozen {
			return;
		}
		self.frozen = false;
		ui.set_web_frozen(self.page_el, false);
		ui.remove_class(self.root, "frozen");
		let id = self.id;
		ui.after(RELEASE_MS, move |app: &mut A| {
			if let Some(BrowserMut { ui, view }) = app.browser(id)
				&& !view.frozen
			{
				ui.release_web_still(view.page_el);
				ui.mark_paint(view.snap);
			}
		});
	}

	/// Whether the view is frozen ([`Self::freeze`]).
	pub const fn frozen(&self) -> bool {
		self.frozen
	}

	/// Gives the address field keyboard focus with its text selected (the
	/// app's ⌘L).
	pub fn focus_address<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.field);
		ui.select_input(self.field);
	}

	/// Opens the page's Web Inspector: in a window of its own where the
	/// platform has one, else where [`BrowserHost::inspector`] shows it.
	pub fn inspect<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.web_inspect(self.page_el);
	}

	/// Syncs the toolbar, the card, the loading bar and the web view with
	/// `page`.
	fn render<A: 'static>(&mut self, ui: &mut Ui<A>, page: &Page) {
		// The store is chosen as the web view is made: set before the address.
		ui.set_web_profile(self.page_el, page.profile.as_deref());
		ui.embed_web(self.page_el, &page.url);
		// The field keeps what is being typed into it.
		if ui.focused() != Some(self.field) {
			ui.set_input_value(self.field, &page.url);
		}
		ui.set_attr(self.back, "disabled", !page.back);
		ui.set_attr(self.forward, "disabled", !page.forward);
		ui.clear_children(self.reload);
		let (icon, label) = if page.loading.is_some() {
			(Icon::Stop, "Stop")
		} else {
			(Icon::Refresh, "Reload")
		};
		Component::<A>::mount(icon, ui, self.reload);
		ui.set_attr(self.reload, "title", label);
		ui.set_attr(self.reload, "aria-label", label);
		let title = if page.title.trim().is_empty() {
			page.site()
		} else {
			page.title.trim().to_owned()
		};
		set_text(ui, self.title, &title);
		let address = if page.url.is_empty() {
			"Type an address or a search above"
		} else {
			page.url.as_str()
		};
		set_text(ui, self.address, address);
		let note = match (&page.error, page.loading) {
			(Some(error), _) => error.clone(),
			(None, Some(_)) => String::from("Loading…"),
			(None, None) => String::new(),
		};
		set_text(ui, self.note, &note);
		ui.toggle_class(self.root, "failed", page.error.is_some());
		ui.toggle_class(self.loading, "on", page.loading.is_some());
		let width = page.loading.map_or(0.0, |p| (p * 100.0).clamp(8.0, 100.0));
		ui.style(self.loading).set(P::Width, Length::Percent(width));
		self.page = page.clone();
	}
}

/// Draws the still of `page`'s web view ([`stencil_ui::WebSlot::still`])
/// while the view is frozen or a still stands in for it: anchored at the
/// top-left, scaled to cover the box (the page area clips it).
fn still_painter(page: NodeId) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let Some(slot) = cx.doc.web_slot(page) else {
			return;
		};
		let Some((key, [w, h])) = slot.still.filter(|_| slot.frozen || slot.stand_in) else {
			return;
		};
		let Some(image) = cx.image(key) else {
			return;
		};
		let (w, h) = (w as f32, h as f32);
		if w <= 0.0 || h <= 0.0 {
			return;
		}
		let r = cx.content;
		let cover = (r.w / w).max(r.h / h);
		let rect = gfx::Rect { x: r.x, y: r.y, w: w * cover, h: h * cover };
		cx.scene
			.image(rect, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
	})
}

/// Replaces element `node`'s text (no text node while empty).
fn set_text<A: 'static>(ui: &mut Ui<A>, node: NodeId, text: &str) {
	ui.clear_children(node);
	if !text.is_empty() {
		ui.append_text(node, text);
	}
}

/// View `id`'s page element and the page it shows.
fn page_of<A: BrowserHost>(app: &mut A, id: u64) -> Option<(NodeId, Page)> {
	app.browser(id)
		.map(|b| (b.view.page_el, b.view.page.clone()))
}

/// A history button (`nav`), or reload (`None`: stop while loading).
fn go<A: BrowserHost>(app: &mut A, id: u64, nav: Option<WebNav>) {
	let Some((node, page)) = page_of(app, id) else {
		return;
	};
	let nav = nav.unwrap_or_else(|| {
		if page.loading.is_some() {
			WebNav::Stop
		} else {
			WebNav::Reload
		}
	});
	app.ui().web_nav(node, nav);
}

/// A press of a mouse's back or forward side button over view `id`: the
/// page goes back or forward in its history.
fn side_button<A: BrowserHost>(app: &mut A, id: u64, ev: &mut Event) {
	let nav = match ev.button {
		PointerButton::Back => WebNav::Back,
		PointerButton::Forward => WebNav::Forward,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	go(app, id, Some(nav));
}

/// The open button: the page in the default browser.
fn open_outside<A: BrowserHost>(app: &mut A, id: u64) {
	if let Some((_, page)) = page_of(app, id)
		&& !page.url.is_empty()
	{
		app.open_outside(id, &page.url);
	}
}

/// The address field's keys: ↵ loads what it holds (a search when it is no
/// address; the same address reloads), Esc puts the page's address back.
/// Either way the page takes keyboard focus again.
fn field_key<A: BrowserHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some((field, node, url)) = app
		.browser(id)
		.map(|b| (b.view.field, b.view.page_el, b.view.page.url.clone()))
	else {
		return;
	};
	let load = match ev.key {
		Some(Key::Enter) => target(app.ui().input_value(field)),
		Some(Key::Escape) => {
			app.ui().set_input_value(field, &url);
			None
		},
		_ => return,
	};
	ev.prevent();
	ev.stop();
	// Blurred first, so the field shows the address it loads.
	app.ui().blur();
	app.ui().web_focus(node, true);
	match load {
		Some(same) if same == url => app.ui().web_nav(node, WebNav::Reload),
		Some(other) => app.navigate(id, &other),
		None => {},
	}
}

/// What view `id`'s page reported (`WebView` on its element).
fn reported<A: BrowserHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(event) = ev.web.as_ref() else {
		return;
	};
	match event {
		// The host sees it bubble (see the module docs).
		WebEvent::Focus(_) => {},
		WebEvent::NewWindow(url) => app.new_window(id, url),
		WebEvent::Inspector(inspector) => app.inspector(id, inspector),
		// The slot keeps it; the still draws once the page area repaints.
		WebEvent::Snapshot { .. } => {
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				ui.mark_paint(view.snap);
			}
			app.page_still(id);
		},
		other => app.page_event(id, other),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn addresses_gain_a_scheme_only_when_they_read_as_one() {
		assert_eq!(address("example.com").as_deref(), Some("https://example.com"));
		assert_eq!(address(" docs.rs/serde?x=1 ").as_deref(), Some("https://docs.rs/serde?x=1"));
		assert_eq!(address("localhost:3000/app").as_deref(), Some("http://localhost:3000/app"));
		assert_eq!(address("127.0.0.1:8080").as_deref(), Some("http://127.0.0.1:8080"));
		assert_eq!(address("app-1.localhost:5173").as_deref(), Some("http://app-1.localhost:5173"));
		assert_eq!(address("a..localhost"), None);
		assert_eq!(address("http://example.com").as_deref(), Some("http://example.com"));
		assert_eq!(address("about:blank").as_deref(), Some("about:blank"));
		assert_eq!(address("hello"), None);
		assert_eq!(address("two words.com"), None);
		assert_eq!(address("a..b"), None);
		assert_eq!(address("://x"), None);
		assert_eq!(address(""), None);
	}

	#[test]
	fn text_that_is_no_address_is_searched() {
		assert_eq!(
			target("rust borrow checker?").as_deref(),
			Some("https://duckduckgo.com/?q=rust+borrow+checker%3F")
		);
		assert_eq!(target("example.org").as_deref(), Some("https://example.org"));
		assert_eq!(target("  "), None);
	}

	#[test]
	fn reports_update_the_page_and_a_blank_page_keeps_no_address() {
		let mut page = Page::new(String::new());
		assert!(!page.apply(&WebEvent::Url(String::from("about:blank"))));
		assert_eq!(page.site(), BLANK);
		page = Page::new(String::from("https://www.example.com/a"));
		assert_eq!(page.loading, Some(0.0));
		assert_eq!(page.site(), "example.com");
		assert!(page.apply(&WebEvent::Title(String::from("Example Domain"))));
		assert!(page.apply(&WebEvent::Progress(1.0)));
		assert_eq!(page.loading, None);
		assert!(!page.apply(&WebEvent::Focus(true)));
	}

	/// An app hosting one browser view.
	struct App {
		/// The document.
		ui:   Ui<Self>,
		/// The view.
		view: Option<BrowserView>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl BrowserHost for App {
		fn browser(&mut self, _id: u64) -> Option<BrowserMut<'_, Self>> {
			let view = self.view.as_mut()?;
			Some(BrowserMut { ui: &mut self.ui, view })
		}

		fn open_outside(&mut self, _id: u64, _url: &str) {}

		fn inspector(&mut self, _id: u64, _inspector: &WebInspector) {}
	}

	/// Presses and releases `button` over the middle of `node`.
	fn press(app: &mut App, node: NodeId, button: PointerButton) {
		use stencil_ui::{InputEvent, Modifiers, Pointer};
		let r = app.ui.rect(node);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		Ui::handle_input(app, |app| &mut app.ui, InputEvent::PointerDown {
			x,
			y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		Ui::handle_input(app, |app| &mut app.ui, InputEvent::PointerUp {
			x,
			y,
			button,
			pointer,
			mods,
		});
	}

	#[test]
	fn the_side_buttons_move_the_page_through_its_history() {
		let mut app = App { ui: Ui::new(), view: None };
		crate::install(&mut app.ui);
		app.ui.set_viewport(900.0, 600.0, 1.0);
		let body = app.ui.body();
		let view = BrowserView::mount(&mut app.ui, body, 7, Page::new(String::from("https://a.dev")));
		let (page, reload) = (view.page(), view.reload);
		app.view = Some(view);
		app.ui.take_web_requests(page);

		press(&mut app, page, PointerButton::Back);
		press(&mut app, page, PointerButton::Forward);
		assert_eq!(app.ui.take_web_requests(page).navs, [WebNav::Back, WebNav::Forward]);
		// Over the toolbar too, without pressing the button under the pointer.
		press(&mut app, reload, PointerButton::Back);
		assert_eq!(app.ui.take_web_requests(page).navs, [WebNav::Back]);
		// Other buttons leave history alone.
		press(&mut app, page, PointerButton::Auxiliary);
		press(&mut app, page, PointerButton::Secondary);
		assert!(app.ui.take_web_requests(page).navs.is_empty());
	}

	#[test]
	fn a_failure_ends_loading_and_the_next_navigation_clears_it() {
		let mut page = Page::new(String::from("https://nowhere.invalid"));
		page.apply(&WebEvent::History { back: true, forward: false });
		page.apply(&WebEvent::Failed(String::from(
			"A server with the specified hostname could not be found.",
		)));
		assert_eq!(page.loading, None);
		assert!(page.error.is_some());
		page.apply(&WebEvent::Progress(0.1));
		assert_eq!(page.error, None);
		assert_eq!(page.loading, Some(0.1));
		page.navigate("https://example.com");
		assert_eq!(page.url, "https://example.com");
		assert!(page.back, "history stays");
	}
}
