//! Browser blocks: panes showing a web page among the terminals, each a
//! [`BrowserView`] over its block's page ([`Page`], kept in the session).
//!
//! Tern keeps the policy: the page is the session's (every window of it
//! shows the same page, and it persists as the block's address), so what a
//! web view reports lands there and every window shows it again. The page
//! hides while one of Tern's overlays covers the stage (a web view draws
//! above everything Tern draws; tab thumbnails freeze a block's view and
//! draw a still of its page, `peek`); the focused block's page has keyboard
//! focus unless its address field holds it; clicking the page focuses the
//! block; ⌘L focuses the address field; a page asking for a new window gets
//! a browser block beside. ⌥⌘I and F12 open the focused block's Web
//! Inspector ([`inspect`]): in a window of its own, or (WPE WebKit) as a
//! page in a browser block beside, or a toast says where to inspect it
//! instead (iOS, the web). The page zooms with the font size (⌘+ ⌘−) as
//! everything in panes does ([`super::zoom`]), a browser's page zoom, times
//! its own: a pinch over the page zooms it alone, kept with the block's page
//! ([`super::zoom::magnify_page`]).
//!
//! The `browser` world commands open blocks and focus the address field;
//! what a web view would report is the scenario's `webview` (`webview
//! ".tn-pane.on .kit-web-page" title "…"`).

#[cfg(not(target_arch = "wasm32"))]
use stencil_kit::browser::target;
use stencil_kit::browser::{BrowserHost, BrowserMut, BrowserView, Page, address};
use stencil_ui::{Event, EventKind, NodeId, Ui, WebEvent, WebInspector, WebNav};
use stencil_window::grammar::Grammar;
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use super::{Tern, commands::Command};
use crate::{
	session::{Pane, file::Where},
	settings::LinkTarget,
};

/// Settle time after a `browser` world command (ms).
#[cfg(not(target_arch = "wasm32"))]
const SETTLED_MS: f64 = 450.0;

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

	/// The session's page takes it, and every window shows it (a driven
	/// block's events record it too).
	fn page_event(&mut self, id: u64, event: &WebEvent) {
		if let WebEvent::Url(url) = event {
			navigating(id, url);
		}
		// The peek's page is its own.
		if id == super::quicklook::BLOCK {
			if let Some(mut view) = self.browser(id) {
				view.apply(event);
			}
			return;
		}
		super::automation::page_event(self, id, event);
		if self.session.web_event(id, event) {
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

	/// A browser block beside block `id` (beside its owner when it floats);
	/// a block scripts drive only reports it.
	fn new_window(&mut self, id: u64, url: &str) {
		if super::automation::new_window(self, id, url) {
			return;
		}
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
		open_beside(self, id, url);
	}

	/// Its page opens in a browser block beside block `id`; a toast says
	/// where to inspect it when it has none.
	fn inspector(&mut self, id: u64, inspector: &WebInspector) {
		match inspector {
			WebInspector::Page(url) => {
				tracing::debug!(id, "browser inspector opening beside");
				open_beside(self, id, url);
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
}

/// Opens a browser block on `url` beside block `id` (beside its owner when
/// it floats).
fn open_beside(app: &mut Tern, id: u64, url: &str) {
	let beside = app.session.pip(id).map_or(id, |p| p.owner);
	app.session.focus(beside);
	app.session.new_browser(url, Where::Beside);
	app.render();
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

/// Mounts browser block `id`'s view showing `page` into its pane body.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, page: Page) -> BrowserView {
	let view = BrowserView::mount(ui, body, id, page);
	ui.set_attr(view.field(), "title", Command::FocusAddress.title());
	ui.on(view.page(), EventKind::Magnify, move |app: &mut Tern, ev: &mut Event| {
		super::zoom::magnify_page(app, id, ev);
	});
	view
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

/// Whether one of Tern's overlays covers the stage, where web views (which
/// draw above the document) must not show.
fn covered(app: &Tern) -> bool {
	super::palette::is_open(app)
		|| super::menus::is_open(app)
		|| super::peek::is_open(app)
		|| super::picker::is_open(app)
		|| super::theme_picker::is_open(app)
		|| super::inbox::is_open(app)
		|| super::quicklook::is_open(app)
		|| super::lightbox::is_open(app)
		|| super::glass::is_open(app)
		|| super::hosts::popover_open(app)
		|| super::hosts::dialog_open(app)
		|| git_covers(app)
		|| app.pane_drag.dragging().is_some()
		|| app.ui.effect_playing().is_some()
}

/// Whether a git form dialog or commit peek is open.
const fn git_covers(app: &Tern) -> bool {
	super::git::dialog::is_open(app) || super::git::peek::root(app).is_some()
}

/// Applies Tern's policy to the web views on the stage before the window
/// syncs them.
///
/// Every one (browser pages, files in the platform's reader, notebooks'
/// interactive outputs) hides while an overlay covers the stage, or another
/// tab shows, except pages scripts drive, which stay live out of sight
/// ([`super::automation::keep_live`]). Keyboard focus goes to the focused
/// browser block's page unless its address field holds it, else back to
/// the document. Browser pages zoom by the font size's `--tn-zoom` times
/// the block's own page zoom.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("browser_sync").entered();
	let covered = covered(app);
	let focus = app.session.focus_id();
	let zoom = super::zoom::factor(app);
	let Tern { ui, stage, session, .. } = app;
	let root = stage.root();
	for i in 0..ui.web_slots().len() {
		let page = ui.web_slots()[i].node;
		if ui.ancestors(page).any(|a| a == root) {
			ui.set_web_hidden(page, covered);
		}
	}
	for (id, view) in stage.webs() {
		let want = !covered && focus == Some(id) && ui.focused() != Some(view.field());
		ui.web_focus(view.page(), want);
		let own = session
			.pane(id)
			.and_then(Pane::page)
			.map_or(1.0, |page| page.zoom);
		ui.set_web_page_zoom(view.page(), zoom * own);
	}
	// File blocks showing a PDF, video or audio in the platform's reader:
	// keys go to the page while the block has focus and no field of the
	// block (location, find) holds them.
	for (id, view) in stage.files() {
		if let Some(external) = view.external() {
			let want = !covered
				&& focus == Some(id)
				&& view.mode() == stencil_editor::Mode::External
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
}

impl Script {
	/// Runs it.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Open(input) => {
				let url = input.as_deref().and_then(target).unwrap_or_default();
				open(app, &url);
			},
			Self::Address => {
				app.render();
				focus_field(app);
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
