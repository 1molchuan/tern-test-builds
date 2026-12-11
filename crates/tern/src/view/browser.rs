//! Browser blocks: panes showing a web page among the terminals, each a
//! [`BrowserView`] over its block's page ([`Page`], kept in the session).
//!
//! Tern keeps the policy: the page is the session's (it persists as the
//! block's address), so what a web view reports lands there. Every window
//! of the session runs its own web view with its own cookies: each follows
//! where another sent the block ([`Page::sent`]: an address loaded, a store
//! picked), never where another's page went on its own. The page
//! hides while one of Tern's overlays covers the stage (a web view draws
//! above everything Tern draws; tab thumbnails freeze a block's view and
//! draw a still of its page, `peek`); the focused block's page has keyboard
//! focus unless its address field holds it; clicking the page focuses the
//! block; ⌘L focuses the address field; ⌘[ ⌘] (PCs Alt+← Alt+→) move the
//! page back and forward and ⌘R (PCs Ctrl+R, F5) reloads it ([`run`]); a
//! page asking for a new window gets
//! a browser block beside, keeping its data in the opener's website data
//! store. The profile chip in the address bar names the block's store and
//! switches it ([`super::webdata`]; macOS and Linux). ⌥⌘I and F12 open the
//! focused block's Web Inspector ([`inspect`]): in a window of its own, or (WPE
//! WebKit) as a page in a browser block beside, or a toast says where to
//! inspect it instead (iOS, the web). The page zooms with the font size (⌘+ ⌘−)
//! as everything in panes does ([`super::zoom`]), a browser's page zoom, times
//! its own: a pinch over the page zooms it alone, kept with the block's page
//! ([`super::zoom::magnify_page`]).
//!
//! Text typed into an address field that is no address is searched on Google
//! ([`POLICY`]), and goes to Google for the searches it predicts
//! ([`Predictions`]: one worker, the latest text only), listed under the
//! field; not in a browser tab, which cannot read Google's answers across
//! origins.
//!
//! On the phone the toolbar is a glass address pill at the foot of the
//! block, in the thumb's reach (`styles/browser-phone.css`): back, forward,
//! the address and ⋯, whose sheet ([`actions`]) holds Reload, Find on page,
//! Copy link, Share…, Open in Safari, Website data and Web Inspector. While
//! the page is read (the web view reports it scrolling down,
//! [`WebEvent::Scrolled`], [`reading`]) the pill shrinks to a line holding
//! the page's host, centered (`.bw-short`); scrolling up or a tap brings it
//! back.
//!
//! The `browser` world commands open blocks and focus the address field;
//! what a web view would report is the scenario's `webview` (`webview
//! ".tn-pane.on .kit-web-page" title "…"`).

#[cfg(native)]
use std::time::Duration;
use std::{cell::Cell, rc::Rc};

#[cfg(native)]
use flume::{Receiver, Sender};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
#[cfg(native)]
use stencil_kit::browser::predictions;
use stencil_kit::{
	TextField,
	browser::{BrowserHost, BrowserMut, BrowserPolicy, BrowserView, Page, TabEdit, Tabs, address},
};
use stencil_platform::ShareData;
use stencil_tern_icons::Icon;
#[cfg(native)]
use stencil_thread::{Qos, Wake};
use stencil_ui::{
	Component, Event, EventKind, NodeId, Ui,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_webview::{
	WebDocument as _, WebEvent, WebInspector, WebNav, WebProfile, WebProxy,
	call::{WebCall, WebWorld},
};
use stencil_window::grammar::Grammar;

use super::{
	Tern,
	commands::Command,
	keymap::BrowserKey,
	phone_sheet::{self, Detent, Dismiss, Row, Spec},
	touch::{self, Haptic},
};
use crate::{
	session::{Pane, file::Where},
	settings::LinkTarget,
};

/// Where browser blocks' address fields send what is typed: Google, for
/// searches and the searches it predicts.
pub const POLICY: BrowserPolicy = BrowserPolicy {
	search_url:  Some("https://www.google.com/search?q="),
	suggest_url: Some("https://www.google.com/complete/search?client=firefox&q="),
};

/// Settle time after a `browser` world command (ms).
#[cfg(native)]
const SETTLED_MS: f64 = 450.0;

/// How long Google may take to predict searches: later ones come too late
/// to help.
#[cfg(native)]
const PREDICT_TIMEOUT: Duration = Duration::from_secs(3);

/// The largest answer read from Google's predictions, in bytes.
#[cfg(native)]
const PREDICT_BYTES: u64 = 64 * 1024;

/// What an address field asks the worker: the browser view's id, the text
/// typed and the window's wake.
#[cfg(native)]
type Ask = (u64, String, Wake);

/// What the worker answers: the browser view's id, the text and the
/// searches predicted for it.
#[cfg(native)]
type Answer = (u64, String, Vec<String>);

/// The searches Google predicts for what is typed into address fields
/// ([`BrowserHost::predict`]).
///
/// A worker started on the first ask fetches for the latest text only,
/// skipping any typed while it waited.
#[cfg(native)]
#[derive(Default)]
pub struct Predictions {
	/// The worker's asks and answers, once it started.
	worker: Option<(Sender<Ask>, Receiver<Answer>)>,
}

impl BrowserHost for Tern {
	fn browser(&mut self, id: u64) -> Option<BrowserMut<'_, Self>> {
		if id == super::quicklook::BLOCK {
			return super::quicklook::browser(self);
		}
		let Self { ui, stage, .. } = self;
		Some(BrowserMut { ui, view: stage.web_mut(id)? })
	}

	/// Through the window's system integration (a failure becomes a toast).
	fn open_outside(&mut self, _id: u64, url: &str) {
		self.system.open_url(url);
	}

	/// The session's page takes it, and every window shows it (the shown
	/// tab's scrolling folds the phone's pill, and a driven block's events
	/// record it too).
	fn page_event(&mut self, id: u64, tab: u64, event: &WebEvent) {
		if let WebEvent::Url(url) = event {
			navigating(id, url);
		}
		// The peek's page is its own.
		if id == super::quicklook::BLOCK {
			if let Some(mut view) = self.browser(id) {
				view.apply(tab, event);
			}
			return;
		}
		let shown = self
			.session
			.pane(id)
			.and_then(Pane::tabs)
			.is_some_and(|tabs| tabs.shown_key() == tab);
		if shown {
			if let WebEvent::Scrolled { y, down } = *event {
				scrolled(self, id, y, down);
			}
			super::automation::page_event(self, id, event);
		}
		if self.session.web_event(id, tab, event) {
			self.render();
		}
	}

	/// The session's page goes there, and every window's web view with it
	/// ([`load`]).
	fn navigate(&mut self, id: u64, url: &str) {
		if id == super::quicklook::BLOCK {
			navigating(id, url);
			if let Some(mut view) = self.browser(id) {
				view.navigate(url);
			}
			return;
		}
		load(self, id, url);
	}

	/// A tab right after the opener's in a block with tabs, else a browser
	/// block beside block `id` (beside its owner when it floats); a block
	/// scripts drive only reports it.
	fn new_window(&mut self, id: u64, tab: u64, url: &str) {
		if super::automation::new_window(self, id, url) {
			return;
		}
		let tabbed = self
			.session
			.pane(id)
			.and_then(Pane::tabs)
			.is_some_and(|tabs| tabs.len() > 1);
		if tabbed && self.session.open_web_tab(id, url, tab) {
			self.render();
			return;
		}
		// The new window keeps its data in its opener's store.
		let profile = opener_profile(self, id);
		// The peek's page opens a browser block beside the block it peeks
		// from.
		let id = if id == super::quicklook::BLOCK {
			let Some(owner) = super::quicklook::owner(self) else {
				return;
			};
			super::quicklook::close(self);
			owner
		} else {
			id
		};
		open_beside(self, id, url, profile);
	}

	/// The session's tabs take it (every window follows), and the block
	/// takes focus.
	fn edit_tabs(&mut self, id: u64, edit: TabEdit) {
		if id == super::quicklook::BLOCK {
			if let Some(mut view) = self.browser(id) {
				view.edit(edit);
			}
			return;
		}
		if self.session.focus_id() != Some(id) {
			self.session.focus(id);
		}
		self.session.edit_tabs(id, edit);
		self.render();
	}

	/// The block's website data profiles ([`super::webdata::menu`]).
	fn profile_menu(&mut self, id: u64, chip: NodeId) {
		super::webdata::menu(self, id, chip);
	}

	/// Its page opens in a browser block beside block `id`; a toast says
	/// where to inspect it when it has none.
	fn inspector(&mut self, id: u64, inspector: &WebInspector) {
		match inspector {
			WebInspector::Page(url) => {
				tracing::debug!(id, "browser inspector opening beside");
				let profile = opener_profile(self, id);
				open_beside(self, id, url, profile);
			},
			// The whole message: it says what to do (the sub-line keeps one
			// short line).
			WebInspector::Unavailable(why) => {
				stencil_kit::toast_level(&mut self.ui, stencil_kit::ToastLevel::Info, why, "");
			},
		}
	}

	/// The block's tab thumbnails may be waiting for it.
	fn page_still(&mut self, id: u64) {
		super::thumbs::page_still(self, id);
	}

	/// Google ([`POLICY`]).
	fn policy(&self) -> BrowserPolicy {
		POLICY
	}

	/// Loads it on the icon worker ([`super::favicons`]).
	#[cfg(native)]
	fn fetch_icon(&mut self, id: u64, url: &str) {
		super::favicons::fetch(self, id, url);
	}

	/// Asks the worker ([`Predictions`]), started now the first time.
	#[cfg(native)]
	fn predict(&mut self, id: u64, text: &str) {
		let wake = self.source_wake(super::woken::Source::Predictions);
		if self.predictions.worker.is_none() {
			self.predictions.worker = start_predicting();
		}
		if let Some((asks, _)) = &self.predictions.worker {
			let _ = asks.send((id, text.to_owned(), wake));
		}
	}
}

/// Starts the prediction worker; `None` when its thread does not start
/// (nothing is predicted).
#[cfg(native)]
fn start_predicting() -> Option<(Sender<Ask>, Receiver<Answer>)> {
	let (ask, asks) = flume::unbounded::<Ask>();
	let (answer, answers) = flume::unbounded();
	let spawned = stencil_thread::Builder::new("tern-predict", Qos::User).spawn(move || {
		let agent = predict_agent();
		while let Ok(mut latest) = asks.recv() {
			// Text typed meanwhile makes the older asks moot.
			while let Ok(newer) = asks.try_recv() {
				latest = newer;
			}
			let (id, text, wake) = latest;
			let _span = tracing::debug_span!("browser_predict").entered();
			// A failure keeps what the field lists.
			let queries = match predict_fetch(&agent, &text) {
				Ok(queries) => queries,
				Err(error) => {
					tracing::debug!(%error, "search predictions failed");
					continue;
				},
			};
			if answer.send((id, text, queries)).is_err() {
				return;
			}
			wake.wake();
		}
	});
	match spawned {
		Ok(_) => Some((ask, answers)),
		Err(error) => {
			tracing::warn!(%error, "cannot start the search prediction worker");
			None
		},
	}
}

/// The HTTP agent asking Google: rustls with the platform's trust store,
/// each request done within [`PREDICT_TIMEOUT`].
#[cfg(native)]
fn predict_agent() -> ureq::Agent {
	use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
	let tls = TlsConfig::builder()
		.provider(TlsProvider::Rustls)
		.root_certs(RootCerts::PlatformVerifier)
		.build();
	let config = ureq::Agent::config_builder()
		.tls_config(tls)
		.timeout_global(Some(PREDICT_TIMEOUT))
		.user_agent(format!("Tern/{}", crate::VERSION))
		.build();
	stencil_thread::ureq::agent(config)
}

/// The searches Google predicts for `text`.
#[cfg(native)]
fn predict_fetch(agent: &ureq::Agent, text: &str) -> Result<Vec<String>, ureq::Error> {
	let Some(url) = POLICY.predict_url(text) else {
		return Ok(Vec::new());
	};
	let mut response = agent.get(url).call()?;
	let answer = response
		.body_mut()
		.with_config()
		.limit(PREDICT_BYTES)
		.read_to_vec()?;
	Ok(predictions(&answer))
}

/// Lists the searches the worker predicted under the address fields that
/// asked (each drops what no longer matches its text).
#[cfg(native)]
pub fn poll(app: &mut Tern) {
	while let Some((id, text, queries)) = app
		.predictions
		.worker
		.as_ref()
		.and_then(|(_, answers)| answers.try_recv().ok())
	{
		if let Some(BrowserMut { ui, view }) = app.browser(id) {
			view.predicted(ui, &text, queries);
		}
	}
}

/// Opens a browser block on `url` beside block `id` (beside its owner when
/// it floats), keeping its page in `profile`'s store.
fn open_beside(app: &mut Tern, id: u64, url: &str, profile: WebProfile) {
	app.session.new_browser_beside(id, url, profile);
	app.render();
}

/// The website data store browser view `id`'s page keeps its data in: its
/// block's, or the peek's own page's.
fn opener_profile(app: &mut Tern, id: u64) -> WebProfile {
	if id == super::quicklook::BLOCK {
		return super::quicklook::browser(app)
			.and_then(|b| b.ui.web_slot(b.view.page()).map(|s| s.profile.clone()))
			.unwrap_or_default();
	}
	app.session
		.pane(id)
		.and_then(Pane::page)
		.map_or_default(|page| page.profile.clone())
}

/// Records only a web address's scheme and host, never credentials or its path.
pub(super) fn navigating(id: u64, url: &str) {
	if !tracing::enabled!(tracing::Level::DEBUG) {
		return;
	}
	if let Some((scheme @ ("http" | "https"), rest)) = url.split_once("://") {
		let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
		let host = authority.rsplit('@').next().unwrap_or("");
		tracing::debug!(id, scheme, host, "browser navigating");
	}
}

/// Points browser block `id`'s page at `url`: every window's web view loads
/// it, or, when this window's already shows that address (a web view never
/// loads the address it shows), reloads it as a browser does.
pub fn load(app: &mut Tern, id: u64, url: &str) {
	navigating(id, url);
	let page = app.stage.web(id).map(BrowserView::page);
	if let Some(page) = page
		&& app.ui.web_slot(page).is_some_and(|s| s.url == url)
	{
		app.ui.web_nav(page, WebNav::Reload);
		return;
	}
	app.session.navigate(id, url);
	app.render();
}

/// Mounts browser block `id`'s view showing `tabs` into its pane body.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, tabs: Tabs) -> BrowserView {
	let view = BrowserView::mount(ui, body, id, tabs);
	ui.set_attr(view.field(), "title", Command::FocusAddress.title());
	ui.on(view.area(), EventKind::Magnify, move |app: &mut Tern, ev: &mut Event| {
		super::zoom::magnify_page(app, id, ev);
	});
	// The phone's address capsule, as Safari's: the page menu leads it,
	// the address is centered over the field while it doesn't have the
	// keys ([`label`]) and reload ends it (the CSS shows them there only).
	if let Some(fld) = ui.parent(view.field()) {
		let menu = ui!(ui, fld =>
			<button class="bw-menu tp-press tp-btn" aria-label={tr!("stage.browser.more")} title={tr!("stage.browser.more")}
				aria-haspopup="dialog"
				on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
				on:click={move |app: &mut Tern, ev| actions(app, id, ev.current)}><i:page-menu/></button>
		);
		ui.insert_before(fld, menu.root, Some(view.field()));
		let url = ui!(ui, fld => <span class="bw-url" aria-hidden="true"/>).root;
		swipe_tabs(ui, url, id);
		ui!(ui, fld =>
			<button class="bw-reload tp-press tp-btn" aria-label={tr!("stage.browser.reload")} title={tr!("stage.browser.reload")}
				on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
				on:click={move |app: &mut Tern, _| reload_or_stop(app, id)}><i:refresh/><i:x/></button>
		);
	}
	// The phone's Tabs button ends the toolbar: the tab overview.
	ui!(ui, view.toolbar() =>
		<button class="icon-btn kit-web-btn bw-tabs tp-press tp-btn" aria-label={tr!("stage.browser.tabs")} title={tr!("stage.browser.tabs")}
			aria-haspopup="dialog"
			on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
			on:click={move |app: &mut Tern, _| overview(app, id)}><i:tab-stack/></button>
	);
	// A tap on the shrunk pill brings it back before anything in it acts:
	// its press neither focuses the address nor reaches a button, and its
	// click only restores the pill.
	let root = view.root();
	ui.on_capture(view.toolbar(), EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if app.ui.has_class(root, "bw-short") {
			ev.stop();
			ev.prevent();
		}
	});
	ui.on_capture(view.toolbar(), EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		if app.ui.has_class(root, "bw-short") {
			app.ui.remove_class(root, "bw-short");
			ev.stop();
			ev.prevent();
		}
	});
	view
}

/// How far a swipe along the phone's address capsule travels (px) before it
/// shows the next or previous tab, as Safari's.
const SWIPE_TAB: f32 = 56.0;

/// A press on the phone's address capsule ([`swipe_tabs`]): where it
/// started and whether it moves along the capsule.
#[derive(Clone, Copy, Debug)]
struct Press {
	/// Where it started (window px).
	x:     f32,
	/// Where it started (window px).
	y:     f32,
	/// It moves along the capsule.
	along: bool,
}

/// The phone's address capsule (`url`, its centered address over the
/// field) of browser block `id`, as Safari's: a tap gives the field the
/// keys, a swipe along it shows the next tab (leftward) or the previous
/// one (rightward), the address following the finger meanwhile.
fn swipe_tabs(ui: &mut Ui<Tern>, url: NodeId, id: u64) {
	let press: Rc<Cell<Option<Press>>> = Rc::default();
	let down = Rc::clone(&press);
	ui.on(url, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		app.ui.set_pointer_capture(ev.current);
		down.set(Some(Press { x: ev.x, y: ev.y, along: false }));
	});
	let moved = Rc::clone(&press);
	ui.on(url, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		let Some(mut p) = moved.get() else {
			return;
		};
		let (dx, dy) = (ev.x - p.x, ev.y - p.y);
		let tabbed = app
			.session
			.pane(id)
			.and_then(Pane::tabs)
			.is_some_and(|tabs| tabs.len() > 1);
		p.along |= tabbed && dx.abs() > 10.0 && dx.abs() > dy.abs();
		moved.set(Some(p));
		if p.along {
			let zoom = app.ui.current_zoom(ev.current);
			app.ui
				.style(ev.current)
				.set(P::Transform, TransformFn::translate_x(dx / zoom));
		}
	});
	let up = Rc::clone(&press);
	ui.on(url, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| {
		let Some(p) = up.take() else {
			return;
		};
		app.ui.style(ev.current).clear(P::Transform);
		let dx = ev.x - p.x;
		if !p.along {
			if let Some(view) = app.stage.web(id) {
				view.focus_address(&mut app.ui);
			}
			return;
		}
		if dx.abs() < SWIPE_TAB {
			return;
		}
		let next = app.session.pane(id).and_then(Pane::tabs).and_then(|tabs| {
			let at = tabs.shown_index();
			let to = if dx < 0.0 { at + 1 } else { at.checked_sub(1)? };
			tabs.iter().nth(to).map(|(key, _)| key)
		});
		if let Some(key) = next {
			touch::haptic(app, Haptic::Selection);
			app.edit_tabs(id, TabEdit::Select(key));
		}
	});
	ui.on(url, EventKind::PointerCancel, move |app: &mut Tern, ev: &mut Event| {
		press.set(None);
		app.ui.style(ev.current).clear(P::Transform);
	});
}

/// The phone's reload in the address capsule: stops a page loading, else
/// loads it again.
fn reload_or_stop(app: &mut Tern, id: u64) {
	let loading = app
		.session
		.pane(id)
		.and_then(Pane::page)
		.is_some_and(|page| page.loading.is_some());
	if let Some(view) = app.stage.web_mut(id) {
		if loading {
			app.ui.web_nav(view.page(), WebNav::Stop);
		} else {
			view.reload(&mut app.ui);
		}
	}
}

/// The phone's Tabs button: browser block `id`'s tab overview, as Safari's.
fn overview(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.web_mut(id) {
		view.show_overview(&mut app.ui, true);
	}
}

/// Opens a browser block on `url` (blank, with the address field focused,
/// while empty) beside the focused pane.
pub fn open(app: &mut Tern, url: &str) {
	let _span = tracing::debug_span!("browser_open").entered();
	tracing::debug!("browser block opening");
	navigating(0, url);
	app.session.new_browser(url, Where::Beside);
	app.render();
	if url.is_empty() {
		focus_field(app);
	}
}

/// Where browser block `id`'s pages load from and through what, for its
/// toolbar to name and its web view to use ([`Session::page_route`]):
/// `None` where they load from this machine, and wherever this window's
/// web views take no proxy (`stencil_platform::webview_proxies`: Windows,
/// iOS, Android, macOS before 14), which load them from here as before.
///
/// [`Session::page_route`]: crate::session::Session::page_route
#[cfg_attr(
	wasm,
	expect(clippy::missing_const_for_fn, reason = "native routes through webview proxies")
)]
pub(super) fn route(session: &crate::session::Session, id: u64) -> Option<(String, WebProxy)> {
	#[cfg(wasm)]
	{
		let _ = (session, id);
		None
	}
	#[cfg(native)]
	{
		if !stencil_platform::webview_proxies() {
			return None;
		}
		session.page_route(id)
	}
}

/// Opens web page `url` where web links open (Settings › General › Links,
/// [`crate::settings::Settings::link_target`]): a browser block beside the
/// focused pane, or the default browser.
pub fn open_link(app: &mut Tern, url: &str) {
	if app.session.settings.link_target == LinkTarget::Tern {
		open(app, url);
	} else {
		app.system.open_url(url);
	}
}

/// The pointer rests on link `url` in pane `id`: readies its server, so a
/// click loads its page without the lookup and handshakes.
///
/// Only when a click would open it in a browser block (a web address, links
/// opening in Tern: Settings › General › Links), in the store that block
/// would start in ([`Session::new_page_profile`]); not for a pane of
/// another host, whose pages load through it ([`route`]).
///
/// [`Session::new_page_profile`]: crate::session::Session::new_page_profile
pub fn warm_link(app: &mut Tern, id: u64, url: &str) {
	if !is_web(url) || app.session.settings.link_target != LinkTarget::Tern {
		return;
	}
	let host = crate::session::hosts::host_of(id);
	if !crate::session::hosts::on_this_machine(host) {
		return;
	}
	let Some(pane) = app.session.pane(id) else {
		return;
	};
	let profile = app.session.new_page_profile(&pane.dir.path, host);
	app.ui.warm_web(&profile, url);
}

/// The URL the focused pane offers to open: its selection, when it is an
/// address.
pub fn offered(app: &Tern) -> Option<String> {
	app.session
		.focused()
		.and_then(|p| p.term.as_ref())
		.and_then(|t| t.screen().selection_text())
		.and_then(|text| address(&text))
}

/// Gives the focused browser block's address field keyboard focus, its text
/// selected (⌘L).
pub fn focus_field(app: &mut Tern) {
	if let Some(view) = app.session.focus_id().and_then(|id| app.stage.web(id)) {
		view.focus_address(&mut app.ui);
	}
}

/// Runs browser key `key` on the focused browser block.
///
/// Back or forward through its page's history (⌘[ ⌘], PCs Alt+← Alt+→:
/// `browser.back`, `browser.forward`), reload (⌘R, PCs Ctrl+R and F5:
/// `browser.reload`), and in a block with tabs Chrome's tab keys: a new tab
/// (⌘T, PCs Ctrl+T), close the shown one (⌘W, PCs Ctrl+W), the next or
/// previous one (⌃Tab ⌃⇧Tab).
pub fn run(app: &mut Tern, key: BrowserKey) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Some(view) = app.stage.web_mut(id) else {
		return;
	};
	let tabs = view.tabs();
	let (shown, at, count) = (tabs.shown_key(), tabs.shown_index(), tabs.len());
	let step = |by: usize| tabs.iter().nth((at + by) % count).map(|(key, _)| key);
	let edit = match key {
		BrowserKey::Back => return app.ui.web_nav(view.page(), WebNav::Back),
		BrowserKey::Forward => return app.ui.web_nav(view.page(), WebNav::Forward),
		BrowserKey::Reload => return view.reload(&mut app.ui),
		BrowserKey::NewTab => TabEdit::New,
		BrowserKey::CloseTab => TabEdit::Close(shown),
		BrowserKey::NextTab => TabEdit::Select(step(1).unwrap_or(shown)),
		BrowserKey::PrevTab => TabEdit::Select(step(count - 1).unwrap_or(shown)),
	};
	app.edit_tabs(id, edit);
	if key == BrowserKey::NewTab
		&& let Some(view) = app.stage.web(id)
	{
		view.focus_address(&mut app.ui);
	}
}

/// Whether the focused block is a browser block with tabs, where Chrome's
/// tab keys act on them ([`BrowserKey::on_tabs`]).
pub fn tabbed(app: &Tern) -> bool {
	app.session
		.focused()
		.and_then(Pane::tabs)
		.is_some_and(|tabs| tabs.len() > 1)
}

/// Opens the focused browser block's Web Inspector (⌥⌘I, F12).
pub fn inspect(app: &mut Tern) {
	if let Some(view) = app.session.focus_id().and_then(|id| app.stage.web(id)) {
		tracing::debug!("browser inspector requested");
		view.inspect(&mut app.ui);
	}
}

/// Whether `url` is a web address (`http:` or `https:`), what a browser
/// block shows.
pub fn is_web(url: &str) -> bool {
	url.split_once(':').is_some_and(|(scheme, _)| {
		scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
	})
}

/// Whether the focused pane is a browser block.
pub fn focused(app: &Tern) -> bool {
	app.session.focused().is_some_and(|p| p.page().is_some())
}

/// The phone: browser block `id`'s page scrolled down (`down`, being read)
/// or back up. Reading shrinks the address pill to a line holding the
/// page's host, centered; scrolling up brings it back.
fn reading(app: &mut Tern, id: u64, down: bool) {
	if !super::phone::on(app) {
		return;
	}
	if let Some(view) = app.stage.web(id) {
		let root = view.root();
		app.ui.toggle_class(root, "bw-short", down);
	}
}

/// The phone capsule's site of browser block `view` showing `page`
/// (`.bw-url`), centered over the field while the field doesn't have the
/// keys, as Safari names it; reload turns stop while the page loads
/// (`.bw-loading`). A blank page leaves the field's placeholder showing
/// (`.bw-lab` off). The stage keeps it in step on every render.
pub(super) fn label(ui: &mut Ui<Tern>, view: &BrowserView, page: &Page) {
	let Some(fld) = ui.parent(view.field()) else {
		return;
	};
	let Some(&url) = ui
		.children(fld)
		.iter()
		.find(|&&n| ui.has_class(n, "bw-url"))
	else {
		return;
	};
	// Safari's capsule names the site alone; the field has the whole
	// address once it takes the keys.
	let text = if page.url.is_empty() {
		String::new()
	} else {
		page.site()
	};
	if ui.text_content(url) != text {
		ui.set_text(url, &text);
	}
	ui.toggle_class(fld, "bw-lab", !text.is_empty());
	ui.toggle_class(fld, "bw-loading", page.loading.is_some());
}

/// The first element under `root` matching `selector`: a part of the
/// phone's toolbar.
fn part(ui: &Ui<Tern>, root: NodeId, selector: &str) -> Option<NodeId> {
	ui.query_all_in(root, selector)
		.ok()
		.and_then(|found| found.first().copied())
}

/// How far down a page is read (CSS px) before its pill shrinks: nearer
/// the top it stays whole.
const SHRINK_AFTER: f64 = 48.0;

/// Browser block `id`'s page scrolled to `y` (CSS px), `down` or up
/// ([`WebEvent::Scrolled`]): reading down past [`SHRINK_AFTER`] shrinks the
/// phone's pill, scrolling up or back near the top brings it back.
fn scrolled(app: &mut Tern, id: u64, y: f64, down: bool) {
	let shrink = down && y > SHRINK_AFTER;
	let short = app
		.stage
		.web(id)
		.is_some_and(|v| app.ui.has_class(v.root(), "bw-short"));
	if shrink != short {
		reading(app, id, shrink);
	}
}

/// The address of browser block `id`'s page.
fn url_of(app: &Tern, id: u64) -> String {
	app.session
		.pane(id)
		.and_then(Pane::page)
		.map_or_default(|page| page.url.clone())
}

/// The phone's page menu of browser block `id` (`more`: its button), as
/// Safari's: Forward (while the page can go forward; the capsule holds
/// back and reload), Find on page, Copy link, Share…, Open in Safari,
/// Website data and Web Inspector.
fn actions(app: &mut Tern, id: u64, more: NodeId) {
	let forward = app
		.session
		.pane(id)
		.and_then(Pane::page)
		.is_some_and(|page| page.forward);
	let url = url_of(app, id);
	let title = app
		.session
		.pane(id)
		.and_then(Pane::page)
		.map(|page| page.title.clone())
		.filter(|t| !t.is_empty())
		.unwrap_or_else(|| tr!("stage.browser.page").into_owned());
	let store = super::webdata::chip_label(&app.session, id);
	let site = app
		.session
		.pane(id)
		.and_then(Pane::page)
		.map_or_default(|page| page.site());
	let spec = Spec::new(title)
		.sub(site)
		.dismiss(Dismiss::Done)
		.at(Detent::Medium)
		.class("bw-actions");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let page = phone_sheet::group(ui, parts.page, &tr!("stage.browser.page"));
		if forward {
			Row::new(tr!("stage.browser.forward"))
				.icon(Icon::ArrowRight)
				.key("forward")
				.on_click(move |app| {
					phone_sheet::close(app);
					if let Some(view) = app.stage.web(id) {
						app.ui.web_nav(view.page(), WebNav::Forward);
					}
				})
				.mount(ui, page);
		}
		Row::new(tr!("stage.browser.find_on_page"))
			.icon(Icon::Search)
			.chevron()
			.key("find")
			.on_click(move |app| find_page(app, id))
			.mount(ui, page);
		let share = phone_sheet::group(ui, parts.page, &tr!("stage.browser.share"));
		let link = url.clone();
		Row::new(tr!("stage.browser.copy_link"))
			.icon(Icon::Link)
			.key("copy")
			.on_click(move |app| {
				phone_sheet::close(app);
				app.ui.copy(link.clone());
				stencil_kit::toast(&mut app.ui, &tr!("stage.browser.copied"), &link);
			})
			.mount(ui, share);
		let link = url.clone();
		Row::new(tr!("stage.browser.share_2"))
			.icon(Icon::Share)
			.key("share")
			.on_click(move |app| {
				phone_sheet::close(app);
				let r = app.ui.rect(more);
				let data = ShareData { urls: vec![link.clone()], ..ShareData::default() };
				app.system.share(data, r);
			})
			.mount(ui, share);
		let link = url.clone();
		Row::new(tr!("stage.browser.open_in_safari"))
			.icon(Icon::Compass)
			.key("outside")
			.on_click(move |app| {
				phone_sheet::close(app);
				app.system.open_url(&link);
			})
			.mount(ui, share);
		let tools = phone_sheet::group(ui, parts.page, &tr!("stage.browser.tools"));
		if let Some(store) = store {
			Row::new(tr!("stage.browser.website_data"))
				.icon(Icon::Globe)
				.value(store)
				.chevron()
				.key("data")
				.on_click(move |app| {
					phone_sheet::close(app);
					super::webdata::menu(app, id, more);
				})
				.mount(ui, tools);
		}
		Row::new(tr!("stage.browser.web_inspector"))
			.icon(Icon::Code)
			.key("inspector")
			.on_click(move |app| {
				phone_sheet::close(app);
				if let Some(view) = app.stage.web(id) {
					view.inspect(&mut app.ui);
				}
			})
			.mount(ui, tools);
	});
}

/// Find on page, a page of the ⋯ sheet: what is typed is found in browser
/// block `id`'s page (the engine's own find, from the next match on).
fn find_page(app: &mut Tern, id: u64) {
	phone_sheet::push(app, tr!("stage.browser.find_on_page"), move |app, page| {
		let field = TextField::<Tern>::default()
			.label(tr!("stage.browser.find_on_page"))
			.placeholder(tr!("stage.browser.find_on_page"))
			.on_commit(move |app, text| find_next(app, id, text))
			.mount(&mut app.ui, page);
		app.ui.add_class(field.root, "bw-find");
		app.ui.focus(field.input);
	});
}

/// Finds `text` in browser block `id`'s page, after the current match
/// (wrapping).
fn find_next(app: &mut Tern, id: u64, text: &str) {
	if text.is_empty() {
		return;
	}
	let Some(page) = app.stage.web(id).map(BrowserView::page) else {
		return;
	};
	touch::haptic(app, Haptic::Selection);
	let call = WebCall::Eval {
		function: "(text) => window.find(text, false, false, true)".to_owned(),
		args:     serde_json::json!([text]).to_string(),
		world:    WebWorld::Page,
		frame:    None,
	};
	app.automation.web_calls().call(page, call);
}

/// Whether one of Tern's overlays holds the keyboard over the stage, so no
/// page may take it. (Where an overlay paints over a page, the window's
/// driver covers that page by itself.)
const fn overlay_open(app: &Tern) -> bool {
	super::phone_sheet::is_open(app)
		|| super::palette::is_open(app)
		|| super::menus::is_open(app)
		|| super::picker::is_open(app)
		|| super::theme_picker::is_open(app)
		|| super::inbox::is_open(app)
		|| super::quicklook::is_open(app)
		|| super::lightbox::is_open(app)
		|| super::annotate::is_open(app)
		|| super::glass::is_open(app)
		|| super::hosts::popover_open(app)
		|| super::hosts::dialog_open(app)
		|| git_covers(app)
		|| sheet_covers(app)
		|| app.pane_drag.dragging().is_some()
}

/// Whether the stage shows where web views must not: the tab peek or
/// Mission Control pushes it aside (their thumbnails draw its pages'
/// stills, as they showed), or a screen transition plays over the window.
fn away(app: &Tern) -> bool {
	super::peek::is_open(app) || stencil_effects::screen::playing(&app.ui).is_some()
}

/// Whether a git form dialog or commit peek is open.
const fn git_covers(app: &Tern) -> bool {
	super::git::dialog::is_open(app) || super::git::peek::root(app).is_some()
}

/// Whether the Connect from mobile or the Cloud environment sheet is open
/// (the platforms without one have neither).
#[cfg(desktop)]
const fn sheet_covers(app: &Tern) -> bool {
	super::pair::is_open(app) || super::cloud_env::is_open(app)
}

/// Neither sheet exists on the web, iOS and Android.
#[cfg(not(desktop))]
const fn sheet_covers(_: &Tern) -> bool {
	false
}

/// Applies Tern's policy to the web views on the stage before the window
/// syncs them.
///
/// Every one hides while the stage is away or another tab shows, except
/// pages scripts drive, which stay live out of sight
/// ([`super::automation::keep_live`]); whatever paints over a page covers it
/// by itself (the window's driver blurs its still in). Keyboard focus goes
/// to the focused browser block's page unless its address field or an
/// overlay holds it, else back to the document. Browser pages zoom by the
/// font size's `--tn-zoom` times the block's own page zoom.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("browser_sync").entered();
	let (overlay, away) = (overlay_open(app), away(app));
	let focus = app.session.focus_id();
	let zoom = super::zoom::factor(app);
	let Tern { ui, stage, session, .. } = app;
	let root = stage.root();
	for i in 0..ui.native_slots().len() {
		let page = ui.native_slots()[i].node;
		if ui.web_slot(page).is_none() {
			continue;
		}
		if ui.ancestors(page).any(|a| a == root) {
			ui.set_web_hidden(page, away);
		}
	}
	for (id, view) in stage.webs() {
		let want = !overlay && !away && focus == Some(id) && ui.focused() != Some(view.field());
		let tabs = session.pane(id).and_then(Pane::tabs);
		let shown = view.page();
		for (tab, page) in view.pages() {
			ui.web_focus(page, want && page == shown);
			let own = tabs
				.and_then(|tabs| tabs.get(tab))
				.map_or(1.0, |page| page.zoom);
			ui.set_web_page_zoom(page, zoom * own);
		}
	}
	// File blocks showing video or audio in the platform's player:
	// keys go to the page while the block has focus and no field of the
	// block (location, find) holds them.
	for (id, view) in stage.files() {
		if let Some(external) = view.external() {
			let want = !overlay
				&& !away
				&& focus == Some(id)
				&& view.mode() == stencil_code::Mode::External
				&& !view.editing_location(ui);
			ui.web_focus(external.page(), want);
		}
	}
	super::automation::keep_live(app);
}

/// A `browser` world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens a browser block on an address or search beside the focused pane.
	///
	/// Without one the block opens blank, its address field focused.
	#[op("browser open [{address}]")]
	Open(Option<String>),
	/// Focuses the focused browser block's address field (⌘L).
	#[op("browser address")]
	Address,
	/// Opens the focused browser block's ⋯ sheet (the phone).
	#[op("browser actions")]
	Actions,
}

impl Script {
	/// Runs it.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Open(input) => {
				let url = input
					.as_deref()
					.and_then(|input| POLICY.target(input))
					.unwrap_or_default();
				open(app, &url);
			},
			Self::Address => {
				app.render();
				focus_field(app);
			},
			Self::Actions => {
				// The page menu leads the address capsule ([`mount`]).
				let more = app.session.focus_id().and_then(|id| {
					let root = app.stage.web(id)?.root();
					Some((id, part(&app.ui, root, ".bw-menu")?))
				});
				let Some((id, more)) = more else {
					return Err(CommandError::Failed(
						tr!("stage.browser.no_browser_block_has_focus").into_owned(),
					));
				};
				actions(app, id, more);
			},
		}
		Ok(Settle::After(SETTLED_MS))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn the_font_size_keys_zoom_the_focused_browser_page() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		let id = app.session.new_browser("https://example.com/", Where::Tab);
		app.render();
		let zoom = |app: &mut Tern| {
			sync(app);
			let page = app.stage.web(id).expect("the block's view").page();
			app.ui.web_slot(page).expect("its web view").page_zoom
		};
		let before = zoom(&mut app);
		Command::FontUp.run(&mut app);
		let after = zoom(&mut app);
		assert!(after > before, "⌘+ zooms the page ({before} → {after})");
		assert_eq!(after, super::super::zoom::factor(&app), "as the window's chrome");
		Command::FontReset.run(&mut app);
		assert_eq!(zoom(&mut app), 1.0, "⌘0 sets it back");
	}

	#[test]
	fn the_pages_scroll_shrinks_the_phones_address_pill_and_not_the_desktops() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.ui.set_viewport(390.0, 844.0, 3.0);
		let id = app
			.session
			.new_browser("https://www.example.com/a/b", Where::Tab);
		app.render();
		let short = |app: &mut Tern, y: f64, down: bool| {
			app.page_event(id, 0, &WebEvent::Scrolled { y, down });
			let root = app.stage.web(id).expect("the block's view").root();
			app.ui.has_class(root, "bw-short")
		};
		assert!(!short(&mut app, 640.0, true), "the desktop keeps its toolbar");
		super::super::phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone shell");
		assert!(!short(&mut app, 20.0, true), "near the top the pill stays whole");
		assert!(short(&mut app, 640.0, true), "reading down shrinks it");
		let field = app.stage.web(id).expect("the block's view").field();
		let fld = app.ui.parent(field).expect("the field's box");
		let label = app
			.ui
			.children(fld)
			.iter()
			.copied()
			.find(|&n| app.ui.has_class(n, "bw-url"))
			.expect("the pill's centered address");
		assert_eq!(app.ui.text_content(label), "example.com", "the host alone");
		assert!(short(&mut app, 1280.0, true), "reading on keeps it short");
		assert!(!short(&mut app, 900.0, false), "scrolling up brings it back");
		assert_eq!(app.ui.text_content(label), "example.com", "the site, as Safari names it");
	}

	#[test]
	fn the_divider_between_two_pages_covers_neither_and_stays_in_reach() {
		let settings = Settings {
			shell: String::from("/bin/sh"),
			layout: crate::settings::Layout::Rail,
			..Default::default()
		};
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.ui.set_viewport(1280.0, 800.0, 2.0);
		let left = app.session.new_browser("https://a.example/", Where::Tab);
		let right = app.session.new_browser("https://b.example/", Where::Beside);
		app.render();
		let (mut layers, mut holes) = (Vec::new(), Vec::new());
		app.ui.native_layers(&mut layers, &mut holes);
		for id in [left, right] {
			let page = app.stage.web(id).expect("the block's view").page();
			let layer = layers
				.iter()
				.find(|l| l.node == page)
				.expect("its web view");
			let rect = layer.rect.expect("it shows");
			// Something listed as covering it would hide the page behind a
			// blurred still for as long as the split lasts.
			assert!(
				!layer.occluded(),
				"page {id} at {rect:?} is covered by {:?}",
				&holes[layer.occluders.clone()]
			);
			assert!(
				holes[layer.holes.clone()]
					.iter()
					.any(|h| h.rect.h >= rect.h && h.rect.w < 10.0),
				"page {id} leaves the divider at its edge showing and in reach"
			);
		}
	}

	#[test]
	fn a_pinched_page_zooms_alone_on_top_of_the_font_size() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		let id = app.session.new_browser("https://example.com/", Where::Tab);
		app.render();
		let zoom = |app: &mut Tern| {
			sync(app);
			let page = app.stage.web(id).expect("the block's view").page();
			app.ui.web_slot(page).expect("its web view").page_zoom
		};
		let factor = super::super::zoom::factor;
		let font = app.session.settings.font_size;
		assert!(app.session.set_page_zoom(id, 1.5));
		assert_eq!(zoom(&mut app), factor(&app) * 1.5, "the page zooms");
		assert_eq!(app.session.settings.font_size, font, "the window does not");
		Command::FontUp.run(&mut app);
		assert!(app.session.settings.font_size > font);
		assert_eq!(zoom(&mut app), factor(&app) * 1.5, "⌘+ still zooms it with the window");
	}
}
