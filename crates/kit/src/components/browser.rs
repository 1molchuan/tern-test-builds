//! Browser views (`.kit-web`, `styles/browser.css`).
//!
//! A web page with a slim toolbar — back, forward, reload (stop while
//! loading), the address field, the profile chip, open in the default
//! browser — over the page area, a loading bar under the toolbar and a
//! failure note. A page whose security key or passkey request (WebAuthn)
//! the engine refused ([`WebEvent::SecurityKey`]; macOS `WebKit` serves
//! them only to entitled browsers) gets a note under the toolbar offering
//! the default browser, until its next navigation or the note is closed. A
//! page that tried to play audio or video the engine cannot load
//! ([`WebEvent::MediaBlocked`]; WebKitGTK on Linux) gets a note there too,
//! saying what the user can do about it, on the same terms.
//!
//! The page keeps its cookies, storage and caches in the website data
//! store its [`Page::profile`] names. Hosts with stores to offer label the
//! profile chip with the page's ([`BrowserView::show_profile`]; hidden
//! until then) and answer its press with a menu
//! ([`BrowserHost::profile_menu`]); moving the page to another store makes
//! its web view again there.
//!
//! The page area is the element the window's web view fills
//! ([`Document::embed_web`](stencil_webview::WebDocument::embed_web)); under
//! it, and on its own headless where there is no web view, a card shows the
//! page's title and address. The window's driver (`stencil_window::DocWindow`)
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
//! A page area never waits empty on an address it showed before: hosts
//! that keep stills of pages ([`PageStills`], [`use_page_stills`]) get one
//! of each page that loaded and showed (half a second after it loaded, at
//! its top, and again as it is left for another address), and a view
//! opening or sent to an address with one draws it in the page area at
//! once, in place of the card, until the page's first frame shows there
//! ([`WebEvent::Painted`]; hosts that never say: shortly after it loaded;
//! at most [`PREVIEW_MS`]). The native view keeps out of sight meanwhile,
//! since it shows another page's frame (a new view, its empty document's).
//! Private pages are neither kept nor recalled.
//!
//! The native view draws above the document, so the app's overlays (menus,
//! dialogs) would show under it: [`BrowserView::cover`] keeps it out of
//! sight while one covers the page, the page area drawing its still
//! blurred (`.veiled`: `.kit-web-veil`'s backdrop blur over
//! `.kit-web-snap`). The page keeps showing until a fresh still arrives,
//! so the blur starts from the page as it last showed, and comes back
//! into focus before the page shows again once uncovered.
//!
//! Where typed text may go is the host's [`BrowserPolicy`]
//! ([`BrowserHost::policy`]): a search engine and a suggestion service, or
//! (the default) neither, so the field loads addresses only. The address
//! field loads what it holds on ↵ ([`BrowserPolicy::target`]: an address,
//! else a search where the policy has a search engine; the same address
//! reloads), Esc puts the page's address back, and either way the page takes
//! keyboard focus again. ⌘L is the app's shortcut: it calls
//! [`BrowserView::focus_address`]. While the user types, the searches the
//! policy's suggestion service predicts for the text list under the field
//! (`.pop.kit-web-sugg`, cutting through the page): the host fetches them
//! ([`BrowserHost::predict`], [`BrowserPolicy::predict_url`],
//! [`predictions`]) and hands them back ([`BrowserView::predicted`]); ↓↑
//! move through them, the field showing the highlighted one, a click or ↵
//! loads it and Esc closes the list. Once typing pauses, the server of what
//! ↵ would load is readied in the page's store (`warm_typed`: its name looked
//! up and connected to where the engine can). [`BrowserView::inspect`]
//! opens the page's Web Inspector, in a window of its own where the platform
//! has one, else where [`BrowserHost::inspector`] shows it. A mouse's back and
//! forward side buttons anywhere over the view move through the page's
//! history, as in a browser: hosts whose engine ignores them (`WebKit`) hand
//! those presses over the native page to the document, `WebView2` goes
//! through history itself. So does a discrete sideways swipe over the view
//! (what mouse utilities send for the side buttons on macOS), read as
//! `WebKit` reads it, instead of reaching the window.
//!
//! The app hosts views through [`BrowserHost`], which hands the view with
//! the document to its handlers by id and receives what only the app can
//! decide. A view shows a [`Page`]: by default its own (the default hooks
//! apply reports and navigations to it), or the app's, which the app keeps
//! elsewhere (to persist it, or show it in several windows) and shows with
//! [`BrowserView::show`] after applying the reports itself. Policy stays
//! with the app: a web view draws above everything the document draws, so
//! the app covers it while its overlays draw over the page
//! ([`BrowserView::cover`]), hides it where it must not show at all
//! ([`Document::set_web_hidden`](stencil_webview::WebDocument::set_web_hidden)
//! on [`BrowserView::page`]) and says when the page should have keyboard focus
//! ([`Document::web_focus`](stencil_webview::WebDocument::web_focus)). The page
//! taking focus itself (a click into it, which the native view keeps from
//! the document) bubbles from the page area as a `Native` event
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
//! // The app owns its pages (e.g. browser blocks living in its session):
//! fn page_event(&mut self, id: u64, event: &WebEvent) {
//! 	if self.session.web_event(id, event) {
//! 		self.render(); // calls `view.show(ui, page)` for each block
//! 	}
//! }
//! ```

use std::{cell::Cell, fmt::Write as _, rc::Rc};

use serde_json::Value as Json;
use stencil_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, HasUi, ImageKey, Key, NodeId, PaintCx, Painted, PointerButton,
	ScrollPhase, SwipeDirection, SwipeKind, TimerId, Ui,
	css::{Length, Property as P},
	gfx, ui,
};
use stencil_webview::{
	WebCapture, WebDocument as _, WebEvent, WebInspector, WebNav, WebProfile, WebProxy,
};

use super::{IconButton, Listbox, ListboxHandle, ListboxReveal, ListboxRow, TextField};

/// What a blank page is called until it shows one.
const BLANK: &str = "New page";
/// How long a thawed view keeps its still under the native view (ms): one
/// 60 Hz refresh, so the still goes the frame after the page shows again.
const RELEASE_MS: f64 = 1000.0 / 60.0;
/// When a page is reloaded after its web process ended
/// ([`WebEvent::Gone`]), ms after each end in a row: a process that keeps
/// ending is left on its error after the last. Mirrors the file previews'
/// schedule (`stencil_editor`'s `media/external.rs` `RETRIES`).
const RETRIES: [f64; 3] = [2_000.0, 8_000.0, 30_000.0];
/// How long a page must stay up after it loaded (ms) for its next end to
/// count as the first in a row again.
const RETRY_RESET_MS: f64 = 60_000.0;
/// How long a covered page keeps showing while its still is on the way
/// ([`BrowserView::cover`], ms): past it the card shows until one arrives.
const COVER_WAIT_MS: f64 = 150.0;
/// How long an uncovered page's still takes to come back into focus before
/// the page shows again ([`BrowserView::cover`], ms): `.kit-web-veil`'s
/// `backdrop-filter` transition (styles/browser.css).
const UNCOVER_MS: f64 = 160.0;
/// How long the address field's text stays as typed before the server it
/// would load from is readied ([`warm_typed`], ms): typing on passes over
/// the addresses on the way.
const WARM_MS: f64 = 150.0;
/// The predicted searches the address field lists at most.
const PREDICTIONS: usize = 8;
/// How long a page's still kept from before ([`PageStills`]) stands in for
/// it at most (ms), for hosts that never say its first frame shows
/// ([`WebEvent::Painted`]).
pub const PREVIEW_MS: f64 = 3_000.0;
/// How long a kept still stands in for a page that loaded ([`PageStills`],
/// ms) on hosts that never say its first frame shows ([`WebEvent::Painted`]),
/// which comes sooner where they do.
const PAINT_WAIT_MS: f64 = 250.0;
/// How long after a page loaded its still is kept ([`PageStills`], ms):
/// late layout and images settle first.
const CAPTURE_MS: f64 = 500.0;

/// A web page as a browser view shows it: its address, what the web view
/// last reported and the zoom the user gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
	/// The address shown: what the page reports, else what was asked for
	/// (empty: a blank page).
	pub url:          String,
	/// The page's title, empty until it reports one.
	pub title:        String,
	/// Load progress (`0..1`) while loading.
	pub loading:      Option<f32>,
	/// History can go back.
	pub back:         bool,
	/// History can go forward.
	pub forward:      bool,
	/// Why the page could not load.
	pub error:        Option<String>,
	/// The page asked for a security key or passkey (WebAuthn) the engine
	/// refused ([`WebEvent::SecurityKey`]) since its navigation started: the
	/// view offers to open it in the default browser.
	pub security_key: bool,
	/// The page tried to play audio or video the engine cannot load
	/// ([`WebEvent::MediaBlocked`]) since its navigation started: what the
	/// user can do about it, which the view shows.
	pub media_hint:   Option<String>,
	/// The website data store the page keeps its cookies, storage and
	/// caches in ([`Document::set_web_profile`](stencil_webview::WebDocument::set_web_profile)):
	/// another one makes the web view again there, loading the address
	/// afresh.
	pub profile:      WebProfile,
	/// The zoom the user gave the page (1: none), on top of any the app
	/// applies; the app sets the product
	/// ([`Document::set_web_page_zoom`](stencil_webview::WebDocument::set_web_page_zoom)).
	pub zoom:         f32,
	/// How many times the page was sent somewhere ([`Page::navigate`],
	/// [`Page::move_to`]), not counting where it went on its own (redirects,
	/// form posts, links clicked in it): hosts showing one page in several
	/// web views follow each other's sends, never each other's addresses,
	/// which each view's own cookies decide.
	pub sent:         u64,
}

impl Default for Page {
	fn default() -> Self {
		Self {
			url:          String::new(),
			title:        String::new(),
			loading:      None,
			back:         false,
			forward:      false,
			error:        None,
			profile:      WebProfile::Default,
			security_key: false,
			media_hint:   None,
			zoom:         1.0,
			sent:         0,
		}
	}
}

impl Page {
	/// A page about to load `url` (blank while empty).
	pub fn new(url: String) -> Self {
		Self { loading: (!url.is_empty()).then_some(0.0), url, ..Self::default() }
	}

	/// Sends the page to `url`: loading it, history, profile and zoom kept.
	pub fn navigate(&mut self, url: &str) {
		*self = Self {
			back: self.back,
			forward: self.forward,
			profile: std::mem::take(&mut self.profile),
			zoom: self.zoom,
			sent: self.sent + 1,
			..Self::new(url.to_owned())
		};
	}

	/// Sends the page to `profile`'s store (the web view is made again
	/// there, loading the address afresh); whether it was elsewhere.
	pub fn move_to(&mut self, profile: WebProfile) -> bool {
		if self.profile == profile {
			return false;
		}
		self.profile = profile;
		self.sent += 1;
		true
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
	/// A blank page's `about:blank` keeps the address empty (a page that
	/// went there shows it); a navigation starting clears the last failure.
	pub fn apply(&mut self, event: &WebEvent) -> bool {
		let before = self.clone();
		let blank = self.url.is_empty();
		match event {
			WebEvent::Title(title) => title.clone_into(&mut self.title),
			WebEvent::Url(url) if url.is_empty() || (blank && url == "about:blank") => {},
			WebEvent::Url(url) => url.clone_into(&mut self.url),
			WebEvent::Progress(p) if *p >= 1.0 => self.loading = None,
			WebEvent::Progress(p) => {
				if self.loading.is_none() {
					self.error = None;
					self.security_key = false;
					self.media_hint = None;
				}
				self.loading = Some(*p as f32);
			},
			WebEvent::Failed(error) | WebEvent::Gone(error) => {
				self.error = Some(error.clone());
				self.loading = None;
			},
			WebEvent::History { back, forward } => {
				self.back = *back;
				self.forward = *forward;
			},
			WebEvent::SecurityKey => self.security_key = true,
			WebEvent::MediaBlocked(hint) => self.media_hint = Some(hint.clone()),
			WebEvent::Focus(_)
			| WebEvent::NewWindow(_)
			| WebEvent::Snapshot { .. }
			| WebEvent::Inspector(_)
			| WebEvent::Scrolled { .. }
			| WebEvent::Painted => {},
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

/// Where a browser view's address field may send what is typed into it
/// ([`BrowserHost::policy`]). The default sends it nowhere: text that is no
/// address loads nothing and no searches are predicted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrowserPolicy {
	/// The search engine's URL, which text that is no address is appended
	/// to (form-encoded) to search for it; `None`: such text loads nothing.
	pub search_url:  Option<&'static str>,
	/// The suggestion service's URL, which typed text is appended to
	/// (form-encoded) for the searches it predicts, answered in the
	/// `OpenSearch` suggestions format ([`predictions`]); `None`: nothing is
	/// predicted.
	pub suggest_url: Option<&'static str>,
}

impl BrowserPolicy {
	/// What the address field loads for `input`: its [`address`], else a
	/// search for it on [`Self::search_url`]; `None` when it is blank, or no
	/// address without a search engine.
	pub fn target(&self, input: &str) -> Option<String> {
		let text = input.trim();
		if text.is_empty() {
			return None;
		}
		address(text).or_else(|| self.search_url.map(|base| with_query(base, text)))
	}

	/// Where [`Self::suggest_url`] predicts the searches starting with `text`
	/// (the address field's text as typed); [`predictions`] reads its
	/// answer. `None` without a suggestion service.
	pub fn predict_url(&self, text: &str) -> Option<String> {
		self.suggest_url.map(|base| with_query(base, text))
	}

	/// Whether the address field's `text` goes out for predicted searches:
	/// only with a suggestion service, and not blank, nor an address naming
	/// its scheme or on this machine (`localhost`, IP addresses), which are
	/// never searches and may be private.
	fn predictable(&self, text: &str) -> bool {
		self.suggest_url.is_some()
			&& !text.trim().is_empty()
			&& address(text).is_none_or(|url| url.starts_with("https://") && !text.contains("://"))
	}
}

/// The predicted searches in an answer from [`BrowserPolicy::predict_url`]
/// (`OpenSearch` suggestions: `["text", ["query", …], …]`), at most eight;
/// none when it reads otherwise.
pub fn predictions(answer: &[u8]) -> Vec<String> {
	let Ok(Json::Array(answer)) = serde_json::from_slice(answer) else {
		return Vec::new();
	};
	let Some(Json::Array(queries)) = answer.into_iter().nth(1) else {
		return Vec::new();
	};
	queries
		.into_iter()
		.filter_map(|query| match query {
			Json::String(query) if !query.trim().is_empty() => Some(query),
			_ => None,
		})
		.take(PREDICTIONS)
		.collect()
}

/// `base` followed by `text` form-encoded (spaces as `+`).
fn with_query(base: &str, text: &str) -> String {
	let mut url = String::from(base);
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
}

/// Where a document's browser views keep stills of the pages they showed,
/// by address and website data store ([`use_page_stills`]; see the module
/// docs). Never asked about private pages.
pub trait PageStills {
	/// The still kept of the page at `url` in `profile`'s store, if any:
	/// premultiplied RGBA8.
	fn recall(&self, url: &str, profile: &WebProfile) -> Option<gfx::ImageData>;

	/// Keeps `still`, of the page in `profile`'s store, as the still of
	/// every address in `urls` (the one it showed, and the one it was sent
	/// to when it redirected there).
	fn remember(&self, urls: &[&str], profile: &WebProfile, still: WebCapture);
}

/// The stills a document's browser views keep ([`use_page_stills`]).
#[derive(Default)]
struct Stills(Option<Rc<dyn PageStills>>);

/// Has the browser views of `ui`'s document keep stills of their pages in
/// `stills` and draw them ahead of the pages they stand for (see the module
/// docs); none are kept by default.
pub fn use_page_stills<A: 'static>(ui: &mut Ui<A>, stills: impl PageStills + 'static) {
	ui.ext::<Stills>().0 = Some(Rc::new(stills));
}

/// The stills `ui`'s browser views keep, if any.
fn stills<A: 'static>(ui: &Ui<A>) -> Option<Rc<dyn PageStills>> {
	ui.ext_ref::<Stills>().and_then(|s| s.0.clone())
}

/// The app document hosting browser views: gives the views' handlers the
/// view and the document by id, and receives what only the app decides.
pub trait BrowserHost: HasUi + Sized + 'static {
	/// Browser view `id` with the document; `None` once it is gone.
	fn browser(&mut self, id: u64) -> Option<BrowserMut<'_, Self>>;

	/// View `id`'s open button asks for `url` in the default browser: hosts
	/// route it to the platform (e.g. `stencil_system::System::open_url`).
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

	/// Where the address fields send what is typed into them: the search
	/// engine and suggestion service, if any. None by default (addresses
	/// only).
	fn policy(&self) -> BrowserPolicy {
		BrowserPolicy::default()
	}

	/// The user typed `text` into view `id`'s address field, text that may
	/// go out to the policy's suggestion service ([`Self::policy`]): hosts
	/// that reach it fetch the searches it predicts
	/// ([`BrowserPolicy::predict_url`], [`predictions`]) and list them with
	/// [`BrowserView::predicted`]. Nothing by default.
	fn predict(&mut self, _id: u64, _text: &str) {}

	/// View `id`'s Web Inspector ([`BrowserView::inspect`]) did not open in
	/// a window of its own: hosts show its page (WPE WebKit serves one) and
	/// tell the user where to inspect instead when it has none.
	fn inspector(&mut self, id: u64, inspector: &WebInspector);

	/// View `id`'s profile chip ([`BrowserView::show_profile`]) was pressed:
	/// hosts offer the page's website data stores in a menu at `chip` and
	/// move the page to the one picked (its [`Page::profile`]). Nothing by
	/// default.
	fn profile_menu(&mut self, _id: u64, _chip: NodeId) {}

	/// A still of view `id`'s page arrived ([`stencil_webview::WebSlot::still`],
	/// asked for by [`BrowserView::prepare`], [`BrowserView::freeze`] or
	/// [`BrowserView::cover`]); a frozen or covered view's page area draws it
	/// from its next paint. Nothing by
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

impl<A: BrowserHost> BrowserMut<'_, A> {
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
	root:      NodeId,
	/// `.kit-web-bar`.
	bar:       NodeId,
	/// The back button.
	back:      NodeId,
	/// The forward button.
	forward:   NodeId,
	/// The reload (stop while loading) button.
	reload:    NodeId,
	/// The address field.
	field:     NodeId,
	/// `.kit-web-chip`: the profile chip.
	chip:      NodeId,
	/// The profile chip's icon.
	chip_icon: NodeId,
	/// The profile chip's label.
	chip_text: NodeId,
	/// What the profile chip says (`None`: hidden).
	store:     Option<String>,
	/// `.kit-web-via`: where the page loads from.
	via:       NodeId,
	/// Its label.
	via_text:  NodeId,
	/// Where the page loads from and the proxy it loads through
	/// ([`BrowserView::show_route`]; `None`: directly).
	route:     Option<(String, WebProxy)>,
	/// `.kit-web-page`: the web view's element.
	page_el:   NodeId,
	/// The card's title.
	title:     NodeId,
	/// The card's address.
	address:   NodeId,
	/// The card's loading or failure note.
	note:      NodeId,
	/// The loading bar.
	loading:   NodeId,
	/// `.kit-web-snap`: where a still of the page draws.
	snap:      NodeId,
	/// `.kit-web-key`: the note offering the default browser to a page
	/// whose security key request the engine refused.
	key:       NodeId,
	/// The user closed that note for the page shown.
	key_shut:  bool,
	/// `.kit-web-media`: the note saying what to do about audio or video
	/// the engine cannot load.
	media:     NodeId,
	/// Its text: the page's [`Page::media_hint`].
	hint:      NodeId,
	/// The user closed that note for the page shown.
	hint_shut: bool,
	/// `.kit-web-sugg`: the predicted searches under the address field.
	list:      NodeId,
	/// What the user typed into the address field, which the predictions
	/// listed start with (empty while nobody types there).
	typed:     String,
	/// The predicted searches listed.
	predicted: Vec<String>,
	/// The view's id with its host.
	id:        u64,
	/// Frozen ([`BrowserView::freeze`]).
	frozen:    bool,
	/// Where covering the page is ([`BrowserView::cover`]).
	veil:      Veil,
	/// A claimed three-finger swipe moves over it ([`swipe`]): its end is
	/// no discrete swipe.
	fingers:   bool,
	/// The page shown.
	page:      Page,
	/// Ends of the page's web process in a row ([`RETRIES`]).
	crashes:   usize,
	/// The pending reload after the page's web process ended.
	retry:     Option<TimerId>,
	/// When the page last finished loading (document time).
	up_since:  Option<f64>,
	/// The kept still of the page's address standing in for it until its
	/// first frame ([`PageStills`]).
	preview:   Option<Preview>,
	/// What `.kit-web-snap` draws of `preview`, shared with the painter.
	drawn:     Drawn,
	/// Previews begun, numbering their timers.
	previews:  u64,
	/// The address the page was last sent to (before any redirect).
	asked:     String,
	/// Where the first load since then ended up.
	arrived:   Option<String>,
	/// The page's vertical scroll offset as last reported (CSS px).
	scroll_y:  f64,
	/// Loads finished and addresses sent, numbering the capture timers.
	loads:     u64,
}

/// A kept still standing in for a page until its first frame
/// ([`BrowserView::preview`]): the native view keeps out of sight
/// meanwhile, since it shows another page's frame (a new one, its empty
/// document's).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Preview {
	/// The image.
	key: ImageKey,
	/// Its number ([`BrowserView::previews`]).
	n:   u64,
}

/// Where covering a view's page is ([`BrowserView::cover`]).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Veil {
	/// Not covered.
	Off,
	/// Covered since this document time: the page shows until its still
	/// arrives, at most [`COVER_WAIT_MS`].
	Waiting(f64),
	/// Covered: the native view is out of sight and the page area draws
	/// the still, blurred.
	On,
	/// Uncovered at this document time: the still comes back into focus
	/// ([`UNCOVER_MS`]) before the page shows again.
	Lifting(f64),
}

impl BrowserView {
	/// Mounts browser view `id` showing `page` under `parent`.
	///
	/// DOM: `<div class="kit-web"><div class="kit-web-bar" role="toolbar">`
	/// back, forward, reload (`button.icon-btn.kit-web-btn`, reload also
	/// `.kit-web-reload`), the address
	/// field (`input.kit-web-url`) with its predicted searches' list
	/// (`.pop.kit-web-sugg`, `.mi` rows, `.sel` highlighted) in
	/// `.kit-web-addr`, where the page loads from (`.kit-web-via`: icon,
	/// `.kit-web-via-t` label; `hidden` until [`Self::show_route`] names
	/// it), the profile chip (`button.kit-web-chip`: icon,
	/// `.kit-web-chip-t` label, chevron; `hidden` until
	/// [`Self::show_profile`] labels it, `.private` for a private page),
	/// open in the default browser `</div><div class="kit-web-page">` (the
	/// web view's element) holding the card
	/// (`.kit-web-card`: icon, `.kit-web-t` title, `.kit-web-u` address,
	/// `.kit-web-note`), then `.kit-web-snap` (where a still of the page
	/// draws) and `.kit-web-veil` (blurring it) `</div><div
	/// class="kit-web-prog"/></div>`; `.failed` on the root after a failure,
	/// `.frozen` while frozen, `.veiled` while covered over a still, `.on` on
	/// the loading bar while loading.
	/// Between the toolbar and the page, `.kit-web-key` (`role="status"`,
	/// `hidden` unless [`Page::security_key`]) says the page asked for a
	/// security key the engine refused, with `button.kit-web-key-open`
	/// (open in the default browser) and `button.kit-web-key-x` (close).
	/// Under it, `.kit-web-media` (`role="status"`, `hidden` unless
	/// [`Page::media_hint`]) says what to do about audio or video the
	/// engine cannot load (`.kit-web-media-t`), with
	/// `button.kit-web-media-open` and `button.kit-web-media-x` alike.
	pub fn mount<A: BrowserHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, page: Page) -> Self {
		let r = ui!(ui, parent =>
			<div class="kit-web">
				<div ref=bar class="kit-web-bar" role="toolbar" aria-label="Browser">
					<div ref=nav class="kit-web-nav"/>
					<div ref=addr class="kit-web-addr"/>
					<span ref=via class="kit-web-via" role="note" hidden>
						<span class="kit-web-via-ic" aria-hidden="true"><i:server/></span>
						<span ref=via_text class="kit-web-via-t"/>
					</span>
					<button ref=chip class="kit-web-chip" aria-haspopup="menu" hidden
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| profile_menu(app, id)}>
						<span ref=chip_icon class="kit-web-chip-ic" aria-hidden="true"/>
						<span ref=chip_text class="kit-web-chip-t"/>
						<span class="kit-web-chip-chev" aria-hidden="true"><i:chev/></span>
					</button>
					<div ref=outside/>
				</div>
				<div ref=key class="kit-web-key" role="status" hidden>
					<span class="kit-web-key-ic" aria-hidden="true"><i:key/></span>
					<span class="kit-web-key-t">
						"This page asked for a security key or passkey, which can't be used here."
					</span>
					<button class="kit-web-key-open"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| open_outside(app, id)}>
						"Open in default browser"
					</button>
					<button class="icon-btn kit-web-btn kit-web-key-x" title="Close" aria-label="Close"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| shut_key(app, id)}><i:x/></button>
				</div>
				<div ref=media class="kit-web-media" role="status" hidden>
					<span class="kit-web-media-ic" aria-hidden="true"><i:play/></span>
					<span ref=hint class="kit-web-media-t"/>
					<button class="kit-web-media-open"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| open_outside(app, id)}>
						"Open in default browser"
					</button>
					<button class="icon-btn kit-web-btn kit-web-media-x" title="Close" aria-label="Close"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| shut_media(app, id)}><i:x/></button>
				</div>
				<div ref=page_el class="kit-web-page"
					on:native={move |app: &mut A, ev| reported(app, id, ev)}>
					<div class="kit-web-card">
						<span class="kit-web-ic"><i:globe/></span>
						<div ref=title class="kit-web-t"/>
						<div ref=address class="kit-web-u"/>
						<div ref=note class="kit-web-note"/>
					</div>
					<div ref=snap class="kit-web-snap" aria-hidden="true"/>
					<div class="kit-web-veil" aria-hidden="true"/>
				</div>
				<div ref=loading class="kit-web-prog"/>
			</div>
		);
		let back = IconButton::default()
			.icon(Icon::Back)
			.label("Back")
			.mount(ui, r.nav);
		let forward = IconButton::default()
			.icon(Icon::ChevR)
			.label("Forward")
			.mount(ui, r.nav);
		let reload = IconButton::default()
			.icon(Icon::Redo)
			.label("Reload")
			.mount(ui, r.nav);
		let outside = IconButton::default()
			.icon(Icon::Open)
			.label("Open in the default browser")
			.mount(ui, r.outside);
		for button in [back, forward, reload, outside] {
			ui.add_class(button, "kit-web-btn");
			ui.on(button, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		}
		ui.add_class(reload, "kit-web-reload");
		ui.on(back, EventKind::Click, move |app: &mut A, _| go(app, id, Some(WebNav::Back)));
		ui.on(forward, EventKind::Click, move |app: &mut A, _| go(app, id, Some(WebNav::Forward)));
		ui.on(reload, EventKind::Click, move |app: &mut A, _| go(app, id, None));
		ui.on(outside, EventKind::Click, move |app: &mut A, _| open_outside(app, id));
		let field = TextField::<A>::default()
			.label("Address")
			.placeholder("Search or enter an address")
			.on_input(move |app, _| typed(app, id))
			.mount(ui, r.addr);
		ui.add_class(field.root, "kit-web-field");
		ui.add_class(field.input, "kit-web-url");
		ui.set_attr(field.input, "role", "combobox");
		ui.set_attr(field.input, "aria-autocomplete", "list");
		ui.on(field.input, EventKind::Blur, move |app: &mut A, _| unlist(app, id));
		ui.on(field.input, EventKind::KeyDown, move |app: &mut A, ev| field_key(app, id, ev));
		let list = Listbox::<A>::new(Vec::new())
			.class("kit-web-sugg")
			.row_class("mi")
			.initial_selection(false)
			.keep_focus(true)
			.input(field.input)
			.empty(|_, _| {})
			.on_select(move |app, row| {
				if let Some(BrowserMut { ui, view }) = app.browser(id)
					&& let Some(query) = view.predicted.get(*row)
				{
					ui.set_input_value(view.field, query);
				}
			})
			.on_activate(move |app, row, _activation| choose(app, id, *row))
			.mount(ui, r.addr);
		ui.add_class(list.root, "pop");
		ui.on(list.root, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
		ui.set_attr(list.root, "aria-label", "Predicted searches");
		ui.set_attr(list.root, "hidden", true);
		ui.set_attr(field.input, "aria-expanded", "false");
		ui.set_state(r.root, list);
		let mut view = Self {
			root: r.root,
			bar: r.bar,
			back,
			forward,
			reload,
			field: field.input,
			chip: r.chip,
			chip_icon: r.chip_icon,
			chip_text: r.chip_text,
			store: None,
			via: r.via,
			via_text: r.via_text,
			route: None,
			page_el: r.page_el,
			title: r.title,
			address: r.address,
			note: r.note,
			loading: r.loading,
			snap: r.snap,
			key: r.key,
			key_shut: false,
			media: r.media,
			hint: r.hint,
			hint_shut: false,
			list: list.root,
			typed: String::new(),
			predicted: Vec::new(),
			id,
			frozen: false,
			veil: Veil::Off,
			fingers: false,
			page,
			crashes: 0,
			retry: None,
			up_since: None,
			preview: None,
			drawn: Rc::default(),
			previews: 0,
			asked: String::new(),
			arrived: None,
			scroll_y: 0.0,
			loads: 0,
		};
		ui.set_native_hole(view.list, true);
		ui.set_painted(view.snap, Still { page: view.page_el, preview: Rc::clone(&view.drawn) });
		// Captured: the toolbar's buttons keep their presses from bubbling.
		ui.on_capture(view.root, EventKind::PointerDown, move |app: &mut A, ev| {
			side_button(app, id, ev);
		});
		// Bubbling, before the window's own swipes see it.
		ui.on(view.root, EventKind::Swipe, move |app: &mut A, ev| swipe(app, id, ev));
		let page = view.page.clone();
		view.render(ui, &page);
		view.recall(ui, &page);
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
	/// [`Document::set_web_hidden`](stencil_webview::WebDocument::set_web_hidden)
	/// and [`Document::web_focus`](stencil_webview::WebDocument::web_focus)).
	pub const fn page(&self) -> NodeId {
		self.page_el
	}

	/// Shows `page`: toolbar, card, loading bar and the web view's address
	/// (a new address loads, drawing its kept still meanwhile,
	/// [`PageStills`]). Does nothing when it is the page shown.
	pub fn show<A: BrowserHost>(&mut self, ui: &mut Ui<A>, page: &Page) {
		if self.page != *page {
			self.render(ui, page);
		}
	}

	/// Shows the profile chip labeled `label`, the page's website data store
	/// as the host names it ("Shared", a profile's name), titled "Website
	/// data: `label`"; `None` hides it (the default, for hosts without
	/// stores). A press asks the host for its menu
	/// ([`BrowserHost::profile_menu`]). Does nothing when it says that
	/// already.
	pub fn show_profile<A: 'static>(&mut self, ui: &mut Ui<A>, label: Option<&str>) {
		if self.store.as_deref() == label {
			return;
		}
		ui.set_attr(self.chip, "hidden", label.is_none());
		if let Some(label) = label {
			set_text(ui, self.chip_text, label);
			let title = format!("Website data: {label}");
			ui.set_attr(self.chip, "title", title.clone());
			ui.set_attr(self.chip, "aria-label", title);
		}
		self.store = label.map(str::to_owned);
	}

	/// Loads the page through `route`'s proxy and says where it loads from:
	/// `Some((via, proxy))` shows `.kit-web-via` in the toolbar labeled
	/// `via` (the host the page loads from), titled "Loads from `via`";
	/// `None` (the default) loads it directly and hides that. Another proxy
	/// makes the web view again, loading the address afresh. Does nothing
	/// when it says that already.
	pub fn show_route<A: 'static>(&mut self, ui: &mut Ui<A>, route: Option<(&str, &WebProxy)>) {
		let same = match (&self.route, route) {
			(None, None) => true,
			(Some((was, kept)), Some((via, proxy))) => was == via && kept == proxy,
			_ => false,
		};
		if same {
			return;
		}
		ui.set_web_proxy(self.page_el, route.map(|(_, proxy)| proxy));
		ui.set_attr(self.via, "hidden", route.is_none());
		if let Some((via, _)) = route {
			set_text(ui, self.via_text, via);
			let title = format!("Loads from {via}");
			ui.set_attr(self.via, "title", title.clone());
			ui.set_attr(self.via, "aria-label", title);
		}
		self.route = route.map(|(via, proxy)| (via.to_owned(), proxy.clone()));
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

	/// Shows the native view again (in the next frame, unless
	/// [`Self::cover`] keeps it out of sight) and drops the still the frame
	/// after, once the page covers it. Does nothing unless frozen.
	pub fn thaw<A: BrowserHost>(&mut self, ui: &mut Ui<A>) {
		if !self.frozen {
			return;
		}
		self.frozen = false;
		ui.remove_class(self.root, "frozen");
		self.settle(ui);
	}

	/// Whether the view is frozen ([`Self::freeze`]).
	pub const fn frozen(&self) -> bool {
		self.frozen
	}

	/// Covers the page while `covered`: the app's overlays draw over it,
	/// where the native view would show above them. The native view stays
	/// live out of sight and the page area draws the page's still, blurring
	/// in (`.veiled`). A shown page whose view takes stills
	/// ([`stencil_webview::WebSlot::stills`]) keeps showing until a fresh
	/// one arrives (at most [`COVER_WAIT_MS`]), so the blur starts from the
	/// page as it last showed; without a still the card shows, sharp.
	/// Uncovered, the still comes back into focus before the page shows
	/// again. Asking for what it is already does nothing, so the app may
	/// call it on every turn.
	pub fn cover<A: BrowserHost>(&mut self, ui: &mut Ui<A>, covered: bool) {
		match (covered, self.veil) {
			(true, Veil::Off) => {
				let shown = ui.rect_now(self.page_el);
				let wait = !self.frozen
					&& shown.w > 0.0
					&& shown.h > 0.0
					&& ui.web_slot(self.page_el).is_some_and(|s| s.stills);
				if !wait {
					self.veil_on(ui);
					return;
				}
				let at = ui.now;
				self.veil = Veil::Waiting(at);
				ui.web_snapshot(self.page_el);
				let id = self.id;
				ui.after(COVER_WAIT_MS, move |app: &mut A| {
					if let Some(BrowserMut { ui, view }) = app.browser(id)
						&& view.veil == Veil::Waiting(at)
					{
						view.veil_on(ui);
					}
				});
			},
			(true, Veil::Lifting(_)) => self.veil_on(ui),
			(false, Veil::Waiting(_)) => self.veil = Veil::Off,
			// Nothing blurred: the page shows again at once.
			(false, Veil::On) if !ui.has_class(self.root, "veiled") => {
				self.veil = Veil::Off;
				self.settle(ui);
			},
			(false, Veil::On) => {
				let at = ui.now;
				self.veil = Veil::Lifting(at);
				ui.remove_class(self.root, "veiled");
				let id = self.id;
				ui.after(UNCOVER_MS, move |app: &mut A| {
					if let Some(BrowserMut { ui, view }) = app.browser(id)
						&& view.veil == Veil::Lifting(at)
					{
						view.veil = Veil::Off;
						view.settle(ui);
					}
				});
			},
			_ => {},
		}
	}

	/// Whether the app covers the page ([`Self::cover`]): its overlays draw
	/// over it.
	pub const fn covered(&self) -> bool {
		matches!(self.veil, Veil::Waiting(_) | Veil::On)
	}

	/// Puts the native view out of sight and the still, blurred, in its
	/// place.
	fn veil_on<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.veil = Veil::On;
		ui.set_web_frozen(self.page_el, true);
		self.blur(ui);
		ui.mark_paint(self.snap);
	}

	/// Blurs the page area (`.veiled`) while covered over a still: a page
	/// whose still has not arrived shows its card, sharp, and blurs in from
	/// the still once it does.
	fn blur<A: 'static>(&self, ui: &mut Ui<A>) {
		let still = ui.web_slot(self.page_el).is_some_and(|s| s.still.is_some());
		ui.toggle_class(self.root, "veiled", self.veil == Veil::On && still);
	}

	/// Whether the native view stays out of sight with the still in its
	/// place: frozen, covered, or a kept still stands in for the page until
	/// its first frame ([`Self::recall`]).
	const fn stilled(&self) -> bool {
		self.frozen || matches!(self.veil, Veil::On | Veil::Lifting(_)) || self.preview.is_some()
	}

	/// Shows the native view again (in the next frame) unless it is still
	/// out of sight for a freeze or a cover, and drops the still the frame
	/// after, once the page covers it.
	fn settle<A: BrowserHost>(&self, ui: &mut Ui<A>) {
		if self.stilled() {
			return;
		}
		ui.set_web_frozen(self.page_el, false);
		let id = self.id;
		ui.after(RELEASE_MS, move |app: &mut A| {
			if let Some(BrowserMut { ui, view }) = app.browser(id)
				&& !view.stilled()
			{
				ui.release_web_still(view.page_el);
				ui.mark_paint(view.snap);
			}
		});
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

	/// Lists `queries`, the searches predicted for `text`
	/// ([`BrowserHost::predict`]), under the address field: only while the
	/// user is typing `text` there with no prediction highlighted, so late
	/// answers go. None close the list.
	pub fn predicted<A: BrowserHost>(&mut self, ui: &mut Ui<A>, text: &str, queries: Vec<String>) {
		if ui
			.state::<ListboxHandle<A>>(self.root)
			.is_none_or(|handle| handle.selected(ui).is_none())
			&& self.typed == text
			&& ui.focused() == Some(self.field)
		{
			self.list(ui, queries);
		}
	}

	/// Lists `queries` under the address field, none highlighted; none hide
	/// the list.
	fn list<A: BrowserHost>(&mut self, ui: &mut Ui<A>, queries: Vec<String>) {
		if let Some(handle) = ui.state::<ListboxHandle<A>>(self.root).copied() {
			handle.clear_selection(ui);
		}
		if queries == self.predicted {
			return;
		}
		let (list, id) = (self.list, self.id);
		let rows = queries
			.iter()
			.map(|query| ListboxRow {
				label: query.clone(),
				icon: Some(Icon::Search.to_any()),
				..ListboxRow::default()
			})
			.collect();
		if let Some(handle) = ui.state::<ListboxHandle<A>>(self.root).copied() {
			handle.clear_selection(ui);
			handle.set_rows(ui, rows, "");
		}
		let open = !queries.is_empty();
		if open && self.predicted.is_empty() {
			ui.light_dismiss(list, Some(self.field), move |app: &mut A| unlist(app, id));
		}
		ui.set_attr(list, "hidden", !open);
		ui.set_attr(self.field, "aria-expanded", if open { "true" } else { "false" });
		self.predicted = queries;
	}

	/// Syncs the toolbar, the card, the loading bar and the web view with
	/// `page`; a page sent somewhere draws its address's kept still until
	/// its first frame.
	fn render<A: BrowserHost>(&mut self, ui: &mut Ui<A>, page: &Page) {
		let sent = page.sent != self.page.sent;
		if sent {
			// Kept as it last showed, while its frame still does.
			self.leave(ui);
		}
		// The store is chosen as the web view is made: set before the address.
		ui.set_web_profile(self.page_el, &page.profile);
		ui.embed_web(self.page_el, &page.url);
		let private = page.profile == WebProfile::Private;
		ui.clear_children(self.chip_icon);
		Component::<A>::mount(if private { Icon::EyeOff } else { Icon::Users }, ui, self.chip_icon);
		ui.toggle_class(self.chip, "private", private);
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
			(Some(error), _) if self.retry.is_some() => format!("{error} Reloading…"),
			(Some(error), _) => error.clone(),
			(None, Some(_)) => String::from("Loading…"),
			(None, None) => String::new(),
		};
		set_text(ui, self.note, &note);
		if !page.security_key {
			self.key_shut = false;
		}
		ui.set_attr(self.key, "hidden", !page.security_key || self.key_shut);
		if page.media_hint.is_none() {
			self.hint_shut = false;
		}
		set_text(ui, self.hint, page.media_hint.as_deref().unwrap_or_default());
		ui.set_attr(self.media, "hidden", page.media_hint.is_none() || self.hint_shut);
		ui.toggle_class(self.root, "failed", page.error.is_some());
		ui.toggle_class(self.loading, "on", page.loading.is_some());
		let width = page
			.loading
			.map_or_default(|p| (p * 100.0).clamp(8.0, 100.0));
		ui.style(self.loading).set(P::Width, Length::Percent(width));
		self.page = page.clone();
		if sent {
			self.recall(ui, page);
		}
	}

	/// Starts showing `page`, just sent to its address: draws the still
	/// kept of it ([`PageStills`]) in the page area until its first frame
	/// shows there ([`WebEvent::Painted`]; on hosts that never say, until
	/// [`PAINT_WAIT_MS`] after it loaded), at most [`PREVIEW_MS`]. The web
	/// view keeps out of sight meanwhile: it shows another page's frame (a
	/// new one, its empty document's, white).
	fn recall<A: BrowserHost>(&mut self, ui: &mut Ui<A>, page: &Page) {
		self.end_preview(ui);
		self.asked.clone_from(&page.url);
		self.arrived = None;
		self.scroll_y = 0.0;
		self.loads += 1;
		if page.url.is_empty() || page.profile == WebProfile::Private {
			return;
		}
		let Some(image) = stills(ui).and_then(|s| s.recall(&page.url, &page.profile)) else {
			return;
		};
		let size = [image.width, image.height];
		let key = ui.add_image(image);
		ui.set_web_frozen(self.page_el, true);
		self.previews += 1;
		let n = self.previews;
		self.preview = Some(Preview { key, n });
		self.drawn.set(Some((key, size)));
		ui.mark_paint(self.snap);
		tracing::debug!(id = self.id, width = size[0], height = size[1], "browser still recalled");
		let id = self.id;
		ui.after(PREVIEW_MS, move |app: &mut A| {
			if !end_preview(app, id, n, "outlasted its wait") {
				// The view went with it showing.
				app.ui().remove_image(key);
			}
		});
	}

	/// Ends the preview ([`Self::recall`]): the page shows instead, from
	/// the next frame, and the still goes the frame after.
	fn end_preview<A: BrowserHost>(&mut self, ui: &mut Ui<A>) {
		let Some(preview) = self.preview.take() else {
			return;
		};
		self.settle(ui);
		let (id, key) = (self.id, preview.key);
		ui.after(RELEASE_MS, move |app: &mut A| {
			if let Some(BrowserMut { ui, view }) = app.browser(id)
				&& view.drawn.get().is_some_and(|(drawn, _)| drawn == key)
			{
				view.drawn.set(None);
				ui.mark_paint(view.snap);
			}
			app.ui().remove_image(key);
		});
	}

	/// Whether a still of the page shown now is worth keeping
	/// ([`PageStills`]): the host keeps them, the page is no private one, it
	/// loaded without failing, shows at its top and its web view takes
	/// stills.
	fn keepable<A: BrowserHost>(&self, ui: &Ui<A>) -> bool {
		let shown = ui.rect_now(self.page_el);
		self.page.profile != WebProfile::Private
			&& self.page.loading.is_none()
			&& self.page.error.is_none()
			&& self.scroll_y < 1.0
			&& shown.w > 0.0
			&& shown.h > 0.0
			&& ui
				.web_slot(self.page_el)
				.is_some_and(|s| s.stills && !s.hidden && !s.url.is_empty())
			&& stills(ui).is_some()
	}

	/// Keeps a still of the page as it shows now with the host's
	/// [`PageStills`], when it is worth keeping (loaded, at its top, no
	/// private page): for a view about to go (its block closing), taken as
	/// the window next syncs its web views, should the page still be there.
	pub fn keep_still<A: BrowserHost>(&self, ui: &mut Ui<A>) {
		self.leave(ui);
	}

	/// Keeps a still of the page being left for another address, while its
	/// frame still shows.
	fn leave<A: BrowserHost>(&self, ui: &mut Ui<A>) {
		if self.keepable(ui) {
			ui.web_capture(self.page_el);
		}
	}

	/// The page finished loading: its still is kept [`CAPTURE_MS`] later,
	/// should it still show then ([`Self::keepable`]).
	fn loaded<A: BrowserHost>(&mut self, ui: &mut Ui<A>) {
		if self.arrived.is_none() {
			self.arrived = Some(self.page.url.clone());
		}
		// A host that never says the page's first frame shows: it has
		// once it loaded and drew.
		if let Some(Preview { n, .. }) = self.preview {
			let id = self.id;
			ui.after(PAINT_WAIT_MS, move |app: &mut A| {
				end_preview(app, id, n, "ended after the load");
			});
		}
		self.loads += 1;
		if stills(ui).is_none() {
			return;
		}
		let (id, n) = (self.id, self.loads);
		ui.after(CAPTURE_MS, move |app: &mut A| {
			if let Some(BrowserMut { ui, view }) = app.browser(id)
				&& view.loads == n
				&& view.keepable(ui)
			{
				ui.web_capture(view.page_el);
			}
		});
	}
}

/// Draws the kept still standing in for the page until its first frame
/// (`preview`, [`PageStills`]), else the still of `page`'s web view
/// ([`stencil_webview::WebSlot::still`]) while the view is frozen or
/// covered, or a still stands in for it: anchored at the top-left, scaled
/// to cover the box (the page area clips it).
struct Still {
	/// The page area.
	page:    NodeId,
	/// The view's preview ([`BrowserView::drawn`]).
	preview: Drawn,
}

/// The still a browser view draws in its page area, when one: its image and
/// device pixel size, shared between the view and its painter ([`Still`]).
type Drawn = Rc<Cell<Option<(ImageKey, [u32; 2])>>>;

impl Painted for Still {
	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		// Covering scales the still past the box.
		None
	}

	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let still = self.preview.get().or_else(|| {
			let slot = cx.doc.web_slot(self.page)?;
			slot.still.filter(|_| slot.frozen || slot.stand_in)
		});
		let Some((key, [w, h])) = still else {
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
	}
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
	if nav == WebNav::Reload
		&& let Some(BrowserMut { ui, view }) = app.browser(id)
		&& let Some(timer) = view.retry.take()
	{
		ui.cancel_timer(timer);
	}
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

/// A swipe over view `id`. A discrete one sideways (a lone `Ended`: AppKit's
/// `swipeWithEvent:`, which mouse utilities send for the side buttons) moves
/// the page through its history instead of reaching the window (which
/// switches tabs with it), the way `WebKit` reads it: a positive `deltaX`,
/// which the platform reports as [`SwipeDirection::Left`], goes back
/// (`WebViewImpl::swipeWithEvent`). A claimed three-finger swipe passes by:
/// its `Changed` steps come before its end.
fn swipe<A: BrowserHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.swipe_kind != SwipeKind::Fingers {
		return;
	}
	let phased = {
		let Some(view) = app.browser(id) else {
			return;
		};
		match ev.phase {
			ScrollPhase::Changed => {
				view.view.fingers = true;
				return;
			},
			ScrollPhase::Ended | ScrollPhase::Canceled => std::mem::take(&mut view.view.fingers),
			ScrollPhase::Began | ScrollPhase::None => return,
		}
	};
	if phased || ev.phase != ScrollPhase::Ended {
		return;
	}
	let nav = match ev.swipe {
		Some(SwipeDirection::Left) => WebNav::Back,
		Some(SwipeDirection::Right) => WebNav::Forward,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	go(app, id, Some(nav));
}

/// The profile chip: the host's menu at it.
fn profile_menu<A: BrowserHost>(app: &mut A, id: u64) {
	let Some(chip) = app.browser(id).map(|b| b.view.chip) else {
		return;
	};
	app.profile_menu(id, chip);
}

/// The security key note's close button: hidden until the page asks again
/// after its next navigation.
fn shut_key<A: BrowserHost>(app: &mut A, id: u64) {
	if let Some(BrowserMut { ui, view }) = app.browser(id) {
		view.key_shut = true;
		ui.set_attr(view.key, "hidden", true);
	}
}

/// The media note's close button: hidden until the page tries again after
/// its next navigation.
fn shut_media<A: BrowserHost>(app: &mut A, id: u64) {
	if let Some(BrowserMut { ui, view }) = app.browser(id) {
		view.hint_shut = true;
		ui.set_attr(view.media, "hidden", true);
	}
}

/// The open button: the page in the default browser.
fn open_outside<A: BrowserHost>(app: &mut A, id: u64) {
	if let Some((_, page)) = page_of(app, id)
		&& !page.url.is_empty()
	{
		app.open_outside(id, &page.url);
	}
}

/// The address field's keys: ↓↑ move through the predicted searches listed
/// and Esc closes their list (the field shows what was typed again); ↵
/// loads what the field holds, and Esc without a list puts the page's
/// address back ([`leave`]).
fn field_key<A: BrowserHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(BrowserMut { ui, view }) = app.browser(id) else {
		return;
	};
	let listed = !view.predicted.is_empty();
	let plain = !(ev.mods.primary || ev.mods.secondary || ev.mods.alt);
	match ev.key {
		Some(Key::Down | Key::Up) if listed && plain => {
			let handle = ui.state::<ListboxHandle<A>>(view.root).copied();
			if let Some(handle) = handle {
				let down = ev.key == Some(Key::Down);
				let pick = match (handle.selected(ui), down) {
					(None, true) => Some(0),
					(None, false) => view.predicted.len().checked_sub(1),
					(Some(i), true) => Some(i + 1).filter(|&next| next < view.predicted.len()),
					(Some(i), false) => i.checked_sub(1),
				};
				if pick.is_none() {
					ui.set_input_value(view.field, &view.typed);
				}
				handle.select(app, pick, ListboxReveal::Nearest);
			}
		},
		Some(Key::Escape) if listed => {
			if ui
				.state::<ListboxHandle<A>>(view.root)
				.is_some_and(|handle| handle.selected(ui).is_some())
			{
				ui.set_input_value(view.field, &view.typed);
			}
			unlist(app, id);
		},
		Some(Key::Enter) => leave(app, id, true),
		Some(Key::Escape) => leave(app, id, false),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// The address field's text changed as the user typed: the predictions
/// listed that still start with it stay until the host's arrive
/// ([`BrowserHost::predict`]); text that does not go out lists none.
fn typed<A: BrowserHost>(app: &mut A, id: u64) {
	let policy = app.policy();
	let Some(BrowserMut { ui, view }) = app.browser(id) else {
		return;
	};
	let text = ui.input_value(view.field).to_owned();
	let ask = policy.predictable(&text);
	let start = text.trim_start().to_lowercase();
	let kept = view
		.predicted
		.iter()
		.filter(|query| ask && query.to_lowercase().starts_with(&start))
		.cloned()
		.collect();
	view.list(ui, kept);
	view.typed.clone_from(&text);
	if policy.target(&text).is_some() {
		let typed = text.clone();
		ui.after(WARM_MS, move |app: &mut A| warm_typed(app, id, &typed));
	}
	if ask {
		app.predict(id, &text);
	}
}

/// [`WARM_MS`] after the user typed `text` into view `id`'s address field:
/// unless typing went on or the field was left, readies the server of what
/// ↵ would load ([`BrowserPolicy::target`]: the address, else a search on
/// the search engine, where the predicted searches lead too) in the page's
/// store ([`WebDocument::warm_web`](stencil_webview::WebDocument::warm_web)).
/// Not for a page loaded through a proxy.
fn warm_typed<A: BrowserHost>(app: &mut A, id: u64, text: &str) {
	let policy = app.policy();
	let Some(BrowserMut { ui, view }) = app.browser(id) else {
		return;
	};
	if view.typed != text
		|| ui
			.web_slot(view.page_el)
			.is_some_and(|slot| slot.proxy.is_some())
	{
		return;
	}
	if let Some(url) = policy.target(text) {
		ui.warm_web(&view.page.profile, &url);
	}
}

/// Closes the predicted searches' list and forgets what was typed, so late
/// predictions list nothing (the field lost focus, Esc).
fn unlist<A: BrowserHost>(app: &mut A, id: u64) {
	if let Some(BrowserMut { ui, view }) = app.browser(id) {
		view.typed.clear();
		view.list(ui, Vec::new());
	}
}

/// A listed prediction clicked: it loads as if typed.
fn choose<A: BrowserHost>(app: &mut A, id: u64, row: usize) {
	let Some(BrowserMut { ui, view }) = app.browser(id) else {
		return;
	};
	let Some(query) = view.predicted.get(row) else {
		return;
	};
	ui.set_input_value(view.field, query);
	leave(app, id, true);
}

/// Leaves the address field for the page, which takes keyboard focus
/// again: loading what the field holds (`load`; a search when it is no
/// address and the policy has a search engine, the same address reloads),
/// else putting the page's address back.
fn leave<A: BrowserHost>(app: &mut A, id: u64, load: bool) {
	unlist(app, id);
	let Some((field, node, url)) = app
		.browser(id)
		.map(|b| (b.view.field, b.view.page_el, b.view.page.url.clone()))
	else {
		return;
	};
	let load = if load {
		let policy = app.policy();
		policy.target(app.ui().input_value(field))
	} else {
		app.ui().set_input_value(field, &url);
		None
	};
	// Blurred first, so the field shows the address it loads.
	app.ui().blur();
	app.ui().web_focus(node, true);
	match load {
		Some(same) if same == url => app.ui().web_nav(node, WebNav::Reload),
		Some(other) => app.navigate(id, &other),
		None => {},
	}
}

/// What view `id`'s page reported (`Native` on its element).
fn reported<A: BrowserHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(event) = WebEvent::of(ev) else {
		return;
	};
	match event {
		// The host sees it bubble (see the module docs).
		WebEvent::Focus(_) => {},
		WebEvent::NewWindow(url) => app.new_window(id, url),
		WebEvent::Inspector(inspector) => app.inspector(id, inspector),
		// The slot keeps it; the still draws once the page area repaints.
		// The one a covered page waits for puts the page out of sight; one
		// arriving past the wait replaces the card and blurs in from sharp.
		WebEvent::Snapshot { .. } => {
			// One taken to keep ([`PageStills`]) goes there, even from a
			// view that is gone (its block closed meanwhile).
			let kept = app.ui().take_web_capture(ev.current);
			let keeping = kept.is_some();
			if let Some(capture) = kept {
				remember(app, id, ev.current, capture);
			}
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				if matches!(view.veil, Veil::Waiting(_)) {
					view.veil_on(ui);
				} else if keeping
					&& !view.stilled()
					&& ui
						.web_slot(view.page_el)
						.is_some_and(|s| !s.frozen && !s.stand_in)
				{
					// Nothing draws it: let go here, the driver drops its image.
					let _ = ui.take_web_still(view.page_el);
				} else {
					view.blur(ui);
					ui.mark_paint(view.snap);
				}
			}
			app.page_still(id);
		},
		// The page's own frame shows now: the still standing in goes.
		WebEvent::Painted => {
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				view.end_preview(ui);
			}
			app.page_event(id, event);
		},
		WebEvent::Failed(_) => {
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				view.end_preview(ui);
			}
			app.page_event(id, event);
		},
		WebEvent::Scrolled { y, .. } => {
			if let Some(BrowserMut { view, .. }) = app.browser(id) {
				view.scroll_y = *y;
			}
			app.page_event(id, event);
		},
		WebEvent::Gone(_) => {
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				view.end_preview(ui);
				view.schedule_retry(ui);
			}
			app.page_event(id, event);
		},
		WebEvent::Progress(p) => {
			if let Some(BrowserMut { ui, view }) = app.browser(id) {
				if *p >= 1.0 {
					view.up_since = Some(ui.now);
					view.loaded(ui);
				} else if let Some(timer) = view.retry.take() {
					// A load started: the pending reload is moot.
					ui.cancel_timer(timer);
				}
			}
			app.page_event(id, event);
		},
		other => app.page_event(id, other),
	}
}

/// Ends preview `n` of view `id` ([`BrowserView::recall`]) if it still
/// shows, logging `why`; whether the view is there.
fn end_preview<A: BrowserHost>(app: &mut A, id: u64, n: u64, why: &str) -> bool {
	let Some(BrowserMut { ui, view }) = app.browser(id) else {
		return false;
	};
	if view.preview.is_some_and(|p| p.n == n) {
		tracing::debug!(id, why, "browser still ended");
		view.end_preview(ui);
	}
	true
}

/// Keeps `capture`, the still taken of view `id`'s page (element `node`)
/// to keep ([`BrowserView::keepable`]), with the host's [`PageStills`]: as
/// the address it showed, and as the one it was sent to when its first load
/// redirected there.
fn remember<A: BrowserHost>(app: &mut A, id: u64, node: NodeId, capture: WebCapture) {
	let ui = app.ui();
	let Some(stills) = stills(ui) else {
		return;
	};
	let Some(profile) = ui.web_slot(node).map(|s| s.profile.clone()) else {
		return;
	};
	if profile == WebProfile::Private {
		return;
	}
	let asked = app.browser(id).and_then(|b| {
		let view = &*b.view;
		(view.arrived.as_deref() == Some(capture.url.as_str())
			&& !view.asked.is_empty()
			&& view.asked != capture.url)
			.then(|| view.asked.clone())
	});
	let url = capture.url.clone();
	let urls: Vec<&str> = std::iter::once(url.as_str())
		.chain(asked.as_deref())
		.collect();
	tracing::debug!(id, width = capture.width, height = capture.height, "browser still kept");
	stills.remember(&urls, &profile, capture);
}

impl BrowserView {
	/// Reloads the page after its web process ended (a crash, the engine's
	/// host restarting), unless it ended [`RETRIES`] times in a row; a page
	/// that stayed up [`RETRY_RESET_MS`] since it loaded starts the count
	/// again. The card says it reloads meanwhile.
	fn schedule_retry<A: BrowserHost>(&mut self, ui: &mut Ui<A>) {
		if self
			.up_since
			.take()
			.is_some_and(|at| ui.now - at >= RETRY_RESET_MS)
		{
			self.crashes = 0;
		}
		if let Some(timer) = self.retry.take() {
			ui.cancel_timer(timer);
		}
		let Some(&ms) = RETRIES.get(self.crashes) else {
			return;
		};
		self.crashes += 1;
		let id = self.id;
		self.retry = Some(ui.after(ms, move |app: &mut A| {
			if let Some(BrowserMut { ui, view }) = app.browser(id)
				&& view.retry.take().is_some()
			{
				ui.web_nav(view.page_el, WebNav::Reload);
			}
		}));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The policy the tests' host searches and predicts with.
	const GOOGLE: BrowserPolicy = BrowserPolicy {
		search_url:  Some("https://www.google.com/search?q="),
		suggest_url: Some("https://www.google.com/complete/search?client=firefox&q="),
	};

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
			GOOGLE.target("rust borrow checker?").as_deref(),
			Some("https://www.google.com/search?q=rust+borrow+checker%3F")
		);
		assert_eq!(GOOGLE.target("example.org").as_deref(), Some("https://example.org"));
		assert_eq!(GOOGLE.target("  "), None);
	}

	#[test]
	fn predictions_read_opensearch_suggestions() {
		assert_eq!(
			GOOGLE.predict_url("café pa&").as_deref(),
			Some("https://www.google.com/complete/search?client=firefox&q=caf%C3%A9+pa%26")
		);
		let answer = br#"["rust bor",["rust borrow checker","","rust borrowing"],[],{"google:suggestsubtypes":[[512],[512]]}]"#;
		assert_eq!(predictions(answer), ["rust borrow checker", "rust borrowing"]);
		let many = format!(
			r#"["a",[{}]]"#,
			(0..12)
				.map(|i| format!(r#""a{i}""#))
				.collect::<Vec<_>>()
				.join(",")
		);
		assert_eq!(predictions(many.as_bytes()).len(), PREDICTIONS);
		assert!(predictions(b"<html>rate limited</html>").is_empty());
		assert!(predictions(br#"["a"]"#).is_empty());
		assert!(predictions(br#"{"a":["b"]}"#).is_empty());
	}

	#[test]
	fn only_text_that_may_be_a_search_goes_out_for_predictions() {
		assert!(GOOGLE.predictable("rust bor"));
		assert!(GOOGLE.predictable("github.co"), "a host name being typed may be a search");
		assert!(!GOOGLE.predictable("  "));
		assert!(!GOOGLE.predictable("https://example.com/a"));
		assert!(!GOOGLE.predictable("localhost:3000"));
		assert!(!GOOGLE.predictable("app.localhost:5173/x"));
		assert!(!GOOGLE.predictable("192.168.1.20"));
		assert!(!GOOGLE.predictable("about:blank"));
	}

	#[test]
	fn reports_update_the_page_and_only_a_blank_page_keeps_no_address() {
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
		// A page that went to `about:blank` shows it: an address kept from
		// before would make the web view load that again.
		assert!(page.apply(&WebEvent::Url(String::from("about:blank"))));
		assert_eq!(page.url, "about:blank");
	}

	#[test]
	fn only_sends_count_not_where_the_page_went_on_its_own() {
		let mut page = Page::new(String::from("https://www.google.com/search?q=rust"));
		page.apply(&WebEvent::Url(String::from("https://consent.google.com/ml")));
		assert_eq!(page.sent, 0, "a redirect is no send");
		page.navigate("https://example.com/");
		assert!(page.move_to(WebProfile::Private));
		assert!(!page.move_to(WebProfile::Private), "already there");
		assert_eq!((page.sent, &page.profile), (2, &WebProfile::Private));
	}

	/// An app hosting one browser view.
	struct App {
		/// The document.
		ui:     Ui<Self>,
		/// The view.
		view:   Option<BrowserView>,
		/// The texts the view asked predictions for.
		asked:  Vec<String>,
		/// The profile chips pressed (view id, chip).
		chips:  Vec<(u64, NodeId)>,
		/// The addresses handed to the default browser.
		opened: Vec<String>,
	}

	/// An app showing a browser view on `url`.
	fn app(url: &str) -> App {
		let mut app = App {
			ui:     Ui::new(),
			view:   None,
			asked:  Vec::new(),
			chips:  Vec::new(),
			opened: Vec::new(),
		};
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(900.0, 600.0, 1.0);
		let body = app.ui.body();
		app.view = Some(BrowserView::mount(&mut app.ui, body, 7, Page::new(url.to_owned())));
		app.ui.update(0.0);
		app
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

		fn open_outside(&mut self, _id: u64, url: &str) {
			self.opened.push(url.to_owned());
		}

		fn inspector(&mut self, _id: u64, _inspector: &WebInspector) {}

		fn policy(&self) -> BrowserPolicy {
			GOOGLE
		}

		fn predict(&mut self, _id: u64, text: &str) {
			self.asked.push(text.to_owned());
		}

		fn profile_menu(&mut self, id: u64, chip: NodeId) {
			self.chips.push((id, chip));
		}
	}

	/// Sends `event` to the app.
	fn input(app: &mut App, event: stencil_ui::InputEvent) {
		Ui::handle_input(app, event);
	}

	/// Presses `key`.
	fn key(app: &mut App, key: Key) {
		input(app, stencil_ui::InputEvent::KeyDown {
			key,
			mods: stencil_ui::Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		});
	}

	/// The predicted searches listed under the address field.
	fn listed(app: &App) -> Vec<String> {
		let list = app.view.as_ref().expect("the view").list;
		if app.ui.attr(list, "hidden").is_some() {
			return Vec::new();
		}
		app.ui
			.children(list)
			.iter()
			.map(|&row| app.ui.text_content(row))
			.collect()
	}

	/// The view's address field.
	fn field(app: &App) -> NodeId {
		app.view.as_ref().expect("the view").field
	}

	/// Hands the view the searches predicted for `text`.
	fn answer(app: &mut App, text: &str, queries: &[&str]) {
		let App { ui, view, .. } = app;
		let queries = queries.iter().map(|&q| q.to_owned()).collect();
		view
			.as_mut()
			.expect("the view")
			.predicted(ui, text, queries);
	}

	#[test]
	fn typing_lists_the_predicted_searches_and_arrows_pick_one() {
		let mut app = app("https://a.dev");
		let field = field(&app);
		app.ui.focus(field);
		app.ui.set_input_value(field, "");
		input(&mut app, stencil_ui::InputEvent::Text(String::from("rust b")));
		assert_eq!(app.asked, ["rust b"]);
		answer(&mut app, "rust", &["rust lang"]);
		assert!(listed(&app).is_empty(), "an answer for older text lists nothing");
		answer(&mut app, "rust b", &["rust borrow checker", "rust book"]);
		assert_eq!(listed(&app), ["rust borrow checker", "rust book"]);

		input(&mut app, stencil_ui::InputEvent::Text(String::from("or")));
		assert_eq!(app.asked, ["rust b", "rust bor"]);
		assert_eq!(listed(&app), ["rust borrow checker"], "what still starts with it stays");
		answer(&mut app, "rust bor", &["rust borrow checker", "rust borrowing"]);

		key(&mut app, Key::Down);
		key(&mut app, Key::Down);
		assert_eq!(app.ui.input_value(field), "rust borrowing");
		answer(&mut app, "rust bor", &["rust border"]);
		assert_eq!(listed(&app).len(), 2, "answers wait while one is highlighted");
		key(&mut app, Key::Up);
		key(&mut app, Key::Up);
		assert_eq!(app.ui.input_value(field), "rust bor", "past the top: what was typed");
		key(&mut app, Key::Up);
		assert_eq!(app.ui.input_value(field), "rust borrowing", "up from the field wraps");

		key(&mut app, Key::Enter);
		let view = app.view.as_ref().expect("the view");
		assert_eq!(view.page.url, "https://www.google.com/search?q=rust+borrowing");
		assert!(listed(&app).is_empty());
		answer(&mut app, "rust bor", &["rust borrow checker"]);
		assert!(listed(&app).is_empty(), "a late answer after leaving lists nothing");
	}

	#[test]
	fn pointer_and_arrow_selection_share_the_same_highlight() {
		let mut app = app("https://a.dev");
		let field = field(&app);
		app.ui.focus(field);
		app.ui.set_input_value(field, "");
		input(&mut app, stencil_ui::InputEvent::Text(String::from("rust")));
		answer(&mut app, "rust", &["rust one", "rust two", "rust three"]);
		let root = app.view.as_ref().unwrap().root;
		let list = *app.ui.state::<ListboxHandle<App>>(root).unwrap();
		list.select(&mut app, Some(0), ListboxReveal::None);
		key(&mut app, Key::Down);
		assert_eq!(app.ui.input_value(field), "rust two");
		list.select(&mut app, Some(0), ListboxReveal::None);
		assert_eq!(app.ui.input_value(field), "rust one");
		assert_eq!(list.selected(&app.ui), Some(0));
	}

	#[test]
	fn escape_closes_the_predictions_before_putting_the_address_back() {
		let mut app = app("https://a.dev/");
		let field = field(&app);
		app.ui.focus(field);
		app.ui.set_input_value(field, "");
		input(&mut app, stencil_ui::InputEvent::Text(String::from("rust")));
		answer(&mut app, "rust", &["rust language", "rust belt"]);
		key(&mut app, Key::Down);
		key(&mut app, Key::Escape);
		assert!(listed(&app).is_empty());
		assert_eq!(app.ui.input_value(field), "rust", "what was typed comes back");
		assert_eq!(app.ui.focused(), Some(field), "the field keeps focus");
		answer(&mut app, "rust", &["rust language"]);
		assert!(listed(&app).is_empty(), "a late answer lists nothing");
		key(&mut app, Key::Escape);
		assert_eq!(app.ui.input_value(field), "https://a.dev/");
		assert_ne!(app.ui.focused(), Some(field));
	}

	#[test]
	fn local_addresses_never_go_out_for_predictions() {
		let mut app = app("");
		let field = field(&app);
		app.ui.focus(field);
		input(&mut app, stencil_ui::InputEvent::Text(String::from("localhost:3000")));
		assert!(app.asked.is_empty());
	}

	/// Presses and releases `button` over the middle of `node`.
	fn press(app: &mut App, node: NodeId, button: PointerButton) {
		use stencil_ui::{InputEvent, Modifiers, Pointer};
		let r = app.ui.rect(node);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		Ui::handle_input(app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		Ui::handle_input(app, InputEvent::PointerUp { x, y, button, pointer, mods });
	}

	#[test]
	fn a_report_arriving_before_a_sent_page_loads_does_not_take_its_address() {
		let mut app = app("about:blank");
		let page = app.view.as_ref().expect("the view").page_el;
		// The web view made at about:blank took its address.
		app.ui.take_web_requests(page);
		let report = |app: &mut App, event| {
			stencil_webview::deliver(app, page, event);
			app.ui.update(0.0);
		};
		report(&mut app, WebEvent::Url(String::from("about:blank")));
		report(&mut app, WebEvent::Progress(1.0));
		BrowserHost::navigate(&mut app, 7, "https://example.com/");
		// The blank page's load reports again before the web view is pointed
		// at the new address.
		report(&mut app, WebEvent::Url(String::from("about:blank")));
		report(&mut app, WebEvent::Progress(1.0));
		let shown = &app.view.as_ref().expect("the view").page.url;
		assert_eq!(shown, "https://example.com/", "the page keeps the address it was sent to");
		let slot = app.ui.web_slot(page).expect("its web view");
		assert_eq!(slot.url, "https://example.com/");
		assert!(app.ui.take_web_requests(page).load, "the sent address is what loads");
		// Once it loads, the page's own reports count again: one that went to
		// about:blank shows it.
		report(&mut app, WebEvent::Url(String::from("https://example.com/")));
		report(&mut app, WebEvent::Url(String::from("about:blank")));
		assert_eq!(app.view.as_ref().expect("the view").page.url, "about:blank");
		assert!(!app.ui.take_web_requests(page).load, "the page went there itself");
	}

	#[test]
	fn a_refused_security_key_offers_the_default_browser_until_the_next_load() {
		let mut app = app("https://login.example.com");
		let (key, page) = {
			let view = app.view.as_ref().expect("the view");
			(view.key, view.page_el)
		};
		let shown = |app: &App| app.ui.attr(key, "hidden").is_none();
		let report = |app: &mut App, event| {
			stencil_webview::deliver(app, page, event);
			app.ui.update(0.0);
		};
		report(&mut app, WebEvent::Progress(1.0));
		assert!(!shown(&app), "hidden until the page asks");
		report(&mut app, WebEvent::SecurityKey);
		assert!(shown(&app));
		let buttons = app.ui.children(key).to_vec();
		press(&mut app, buttons[2], PointerButton::Primary);
		assert_eq!(app.opened, ["https://login.example.com"]);
		press(&mut app, buttons[3], PointerButton::Primary);
		assert!(!shown(&app), "closed");
		report(&mut app, WebEvent::SecurityKey);
		assert!(!shown(&app), "stays closed on the same page");
		report(&mut app, WebEvent::Progress(0.2));
		report(&mut app, WebEvent::Progress(1.0));
		assert!(!shown(&app), "a new load forgets the request");
		report(&mut app, WebEvent::SecurityKey);
		assert!(shown(&app), "and a new request shows the note again");
	}

	#[test]
	fn media_the_engine_cannot_load_says_what_to_do_until_the_next_load() {
		let mut app = app("https://video.example.com");
		let (media, hint, page) = {
			let view = app.view.as_ref().expect("the view");
			(view.media, view.hint, view.page_el)
		};
		let shown = |app: &App| app.ui.attr(media, "hidden").is_none();
		let report = |app: &mut App, event| {
			stencil_webview::deliver(app, page, event);
			app.ui.update(0.0);
		};
		let blocked = || WebEvent::MediaBlocked(String::from("Install WPE WebKit"));
		report(&mut app, WebEvent::Progress(1.0));
		assert!(!shown(&app), "hidden until the page plays something");
		report(&mut app, blocked());
		assert!(shown(&app));
		assert_eq!(app.ui.text_content(hint), "Install WPE WebKit");
		let buttons = app.ui.children(media).to_vec();
		press(&mut app, buttons[2], PointerButton::Primary);
		assert_eq!(app.opened, ["https://video.example.com"]);
		press(&mut app, buttons[3], PointerButton::Primary);
		assert!(!shown(&app), "closed");
		report(&mut app, blocked());
		assert!(!shown(&app), "stays closed on the same page");
		report(&mut app, WebEvent::Progress(0.2));
		report(&mut app, WebEvent::Progress(1.0));
		assert!(!shown(&app), "a new load forgets it");
		report(&mut app, blocked());
		assert!(shown(&app), "and the next page's blocked media shows it again");
	}

	#[test]
	fn the_profile_chip_shows_once_labeled_and_asks_the_host_for_its_menu() {
		let mut app = app("https://a.dev");
		let chip = app.view.as_ref().expect("the view").chip;
		let attr = |app: &App, name: &str| {
			app.ui
				.attr(chip, name)
				.and_then(stencil_ui::AttrValue::text)
				.map(|v| v.into_owned())
		};
		assert!(attr(&app, "hidden").is_some(), "hidden until the host labels it");
		let App { ui, view, .. } = &mut app;
		view
			.as_mut()
			.expect("the view")
			.show_profile(ui, Some("Work"));
		app.ui.update(0.0);
		assert_eq!(attr(&app, "hidden"), None);
		assert_eq!(attr(&app, "title").as_deref(), Some("Website data: Work"));
		press(&mut app, chip, PointerButton::Primary);
		assert_eq!(app.chips, [(7, chip)]);
		// A private page wears its own mark.
		let App { ui, view, .. } = &mut app;
		let view = view.as_mut().expect("the view");
		let page = Page { profile: WebProfile::Private, ..view.page.clone() };
		view.show(ui, &page);
		let node = view.page();
		assert!(app.ui.has_class(chip, "private"));
		assert_eq!(app.ui.web_slot(node).map(|s| &s.profile), Some(&WebProfile::Private));
	}

	/// A page loading through a host names it in the toolbar and gives its
	/// web view the proxy; loading directly again hides the name and drops
	/// the proxy.
	#[test]
	fn a_routed_page_names_its_host_and_loads_through_its_proxy() {
		let mut app = app("https://a.dev");
		let (via, node) = {
			let view = app.view.as_ref().expect("the view");
			(view.via, view.page())
		};
		let attr = |app: &App, name: &str| {
			app.ui
				.attr(via, name)
				.and_then(stencil_ui::AttrValue::text)
				.map(|v| v.into_owned())
		};
		assert!(attr(&app, "hidden").is_some(), "hidden while the page loads directly");
		let proxy = WebProxy {
			realm:    String::from("me@devbox"),
			port:     4321,
			user:     String::from("tern"),
			password: String::from("secret"),
		};
		let App { ui, view, .. } = &mut app;
		view
			.as_mut()
			.expect("the view")
			.show_route(ui, Some(("devbox", &proxy)));
		app.ui.update(0.0);
		assert_eq!(attr(&app, "hidden"), None);
		assert_eq!(attr(&app, "title").as_deref(), Some("Loads from devbox"));
		assert_eq!(app.ui.web_slot(node).and_then(|s| s.proxy.as_ref()), Some(&proxy));
		let App { ui, view, .. } = &mut app;
		view.as_mut().expect("the view").show_route(ui, None);
		app.ui.update(0.0);
		assert!(attr(&app, "hidden").is_some());
		assert_eq!(app.ui.web_slot(node).and_then(|s| s.proxy.as_ref()), None);
	}

	#[test]
	fn the_side_buttons_move_the_page_through_its_history() {
		let mut app = app("https://a.dev");
		let view = app.view.as_ref().expect("the view");
		let (page, reload) = (view.page(), view.reload);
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
	fn a_discrete_swipe_moves_the_page_through_its_history() {
		use stencil_ui::InputEvent;
		let mut app = app("https://a.dev");
		let page = app.view.as_ref().expect("the view").page();
		app.ui.take_web_requests(page);
		// The window switches tabs with every swipe it sees.
		let body = app.ui.body();
		app.ui
			.on(body, EventKind::Swipe, |_: &mut App, ev: &mut Event| {
				if ev.phase == ScrollPhase::Began {
					ev.prevent();
				}
			});
		let r = app.ui.rect(page);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		// What mouse utilities send for the side buttons: lone swipes, back
		// the way `WebKit` goes back.
		for direction in [SwipeDirection::Left, SwipeDirection::Right, SwipeDirection::Up] {
			Ui::handle_input(&mut app, InputEvent::Swipe { x, y, direction });
		}
		assert_eq!(app.ui.take_web_requests(page).navs, [WebNav::Back, WebNav::Forward]);
		// Three fingers moving on the trackpad stay the window's swipe.
		for (dx, phase) in
			[(0.0, ScrollPhase::Began), (300.0, ScrollPhase::Changed), (0.0, ScrollPhase::Ended)]
		{
			Ui::handle_input(&mut app, InputEvent::FingerSwipe { x, y, dx, dy: 0.0, phase });
		}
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

	/// Advances the document to `ms` and runs the timers due.
	fn tick(app: &mut App, ms: f64) {
		app.ui.update(ms);
		stencil_ui::run_callbacks(app);
	}

	/// The app's view's page element, its native view taking stills when
	/// `stills`.
	fn page_el(app: &mut App, stills: bool) -> NodeId {
		let page = app.view.as_ref().expect("the view").page_el;
		app.ui.set_web_stills(page, stills);
		page
	}

	/// Covers or uncovers the app's view.
	fn cover(app: &mut App, covered: bool) {
		let App { ui, view, .. } = app;
		view.as_mut().expect("the view").cover(ui, covered);
	}

	/// The page's still arrives.
	fn still(app: &mut App, page: NodeId) {
		let key = app.ui.add_image(gfx::ImageData {
			width:  4,
			height: 4,
			format: gfx::ImageFormat::Rgba8Premul,
			bytes:  vec![255; 64],
		});
		stencil_webview::deliver(app, page, WebEvent::Snapshot { key, size: [4, 4] });
	}

	/// Whether the native view is out of sight (the page area drawing what
	/// it has instead) and whether the page area is blurred.
	fn veiled(app: &App, page: NodeId) -> (bool, bool) {
		let root = app.view.as_ref().expect("the view").root;
		let frozen = app.ui.web_slot(page).is_some_and(|s| s.frozen);
		(frozen, app.ui.has_class(root, "veiled"))
	}

	#[test]
	fn a_covered_page_shows_until_its_still_arrives_and_comes_back_after_the_blur() {
		let mut app = app("https://a.dev/");
		let page = page_el(&mut app, true);
		cover(&mut app, true);
		assert_eq!(veiled(&app, page), (false, false), "the page shows while its still comes");
		assert!(app.ui.take_web_requests(page).snapshot);
		tick(&mut app, 50.0);
		still(&mut app, page);
		assert_eq!(veiled(&app, page), (true, true), "the still, blurred, takes its place");
		tick(&mut app, 1000.0);
		assert_eq!(veiled(&app, page), (true, true), "the wait's end changes nothing");

		cover(&mut app, false);
		assert_eq!(veiled(&app, page), (true, false), "the still comes back into focus first");
		tick(&mut app, 1000.0 + UNCOVER_MS);
		assert_eq!(veiled(&app, page), (false, false), "then the page shows");
		tick(&mut app, 1000.0 + UNCOVER_MS + RELEASE_MS);
		assert!(app.ui.web_slot(page).is_some_and(|s| s.still.is_none()), "the still goes");
	}

	#[test]
	fn a_still_late_past_the_wait_blurs_over_the_card_it_replaces() {
		let mut app = app("https://a.dev/");
		let page = page_el(&mut app, true);
		cover(&mut app, true);
		tick(&mut app, COVER_WAIT_MS);
		assert_eq!(veiled(&app, page), (true, false), "the card shows, sharp");
		still(&mut app, page);
		assert_eq!(veiled(&app, page), (true, true));
	}

	#[test]
	fn without_stills_a_covered_page_hides_at_once_and_returns_at_once() {
		let mut app = app("https://a.dev/");
		let page = page_el(&mut app, false);
		cover(&mut app, true);
		assert_eq!(veiled(&app, page), (true, false));
		assert!(!app.ui.take_web_requests(page).snapshot, "no still to wait for");
		cover(&mut app, false);
		assert_eq!(veiled(&app, page), (false, false), "nothing blurred to bring back");
	}

	#[test]
	fn a_freeze_and_a_cover_keep_the_page_out_of_sight_until_both_end() {
		let mut app = app("https://a.dev/");
		let page = page_el(&mut app, true);
		{
			let App { ui, view, .. } = &mut app;
			view.as_mut().expect("the view").freeze(ui);
		}
		still(&mut app, page);
		cover(&mut app, true);
		assert_eq!(veiled(&app, page), (true, true), "a frozen page's still blurs at once");
		{
			let App { ui, view, .. } = &mut app;
			view.as_mut().expect("the view").thaw(ui);
		}
		tick(&mut app, 100.0);
		assert_eq!(veiled(&app, page), (true, true), "still covered");
		assert!(app.ui.web_slot(page).is_some_and(|s| s.still.is_some()), "its still stays");
		cover(&mut app, false);
		tick(&mut app, 100.0 + UNCOVER_MS);
		assert_eq!(veiled(&app, page), (false, false));
	}
}
