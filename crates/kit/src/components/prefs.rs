//! The preferences page (`.pf`, `styles/prefs.css`) in one of two [`Form`]s.
//!
//! A full page over an app's panel has the page nav on the left and the
//! document on the right; a sheet docked beside the app's main surface
//! (`.pf.sheet`) has a header with the title, search and close, the pages
//! as an icon tab strip, and the document under it.
//!
//! The nav lists the app's pages in [`Group`]s (a group may be off, with the
//! reason as its rows' title) under a brand line and, optionally, a search
//! field. The document is an eyebrow (`01 · General`), a headline, a lead,
//! then sections of rows, each a label, a hint and a control: [`switch`],
//! [`stepper`], [`text`], [`segmented`], [`keys`] (a command's shortcuts, to
//! remove, record — a chord or a sequence of them — or reset) or any
//! control the app mounts into [`row`]'s
//! slot. Every change lands in the
//! app's settings and goes through its persistence hook
//! ([`PrefsApp::save_settings`]): discrete controls save at once, text
//! fields shortly after the last keystroke ([`save_soon`]).
//!
//! Search lists every page's rows whose label, hint (or keys) contain each
//! word of the query, under their page's heading (a click or ⏎ opens that
//! page); a section whose title matches shows whole.
//!
//! The page rebuilds only when its structure changes: the page, the query,
//! the app's [`PrefsApp::Key`] or an explicit [`refresh`]; controls update in
//! place, and a rebuild of the same page keeps the scroll position.
//!
//! ```ignore
//! impl PrefsApp for MyApp {
//! 	type Page = Page;
//! 	type Settings = Settings;
//! 	type Key = ();
//! 	fn prefs(&mut self) -> &mut Prefs<Self> { &mut self.prefs }
//! 	fn settings(&mut self) -> &mut Settings { &mut self.settings }
//! 	fn save_settings(&mut self) { let _ = self.settings.save(); }
//! 	fn render(&mut self) { stencil_kit::prefs::sync(self) }
//! 	fn key(&self) {}
//! 	fn groups(&self) -> Vec<Group<Page>> { vec![Group::new("App", Page::ALL.to_vec())] }
//! 	fn build(&mut self, page: Page) {
//! 		let sec = section(self, "Text");
//! 		switch(self, sec, "Wrap lines", "Soft-wrap long lines.", |s| s.wrap, |s, v| s.wrap = v);
//! 	}
//! }
//! ```

use stencil_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, Key, KeyPress, NodeId, ScrollBehavior, Shortcut, ui};

use super::Kbds;

/// How long a text field waits after the last keystroke before saving (ms).
const SAVE_DELAY_MS: f64 = 450.0;

/// How long a sequence recorder ([`KeyEdit::then`]) waits after a chord for
/// the next before it adds what it has (ms).
pub const THEN_MS: f64 = 1_000.0;

/// A preferences page of an app: its nav row and document header.
pub trait Page: Copy + Eq + 'static {
	/// The nav label (and the eyebrow's name).
	fn title(self) -> &'static str;
	/// The nav icon.
	fn icon(self) -> Icon;
	/// The document's headline.
	fn headline(self) -> &'static str;
	/// The lead paragraph under it.
	fn lead(self) -> &'static str;
}

/// An app hosting the preferences page: where its state lives, what its
/// pages are and how settings persist.
pub trait PrefsApp: HasUi + Sized + 'static {
	/// The app's page type.
	type Page: Page;
	/// The settings the controls read and write.
	type Settings;
	/// Everything besides the page and the query the pages' structure
	/// depends on (open repository, hosts, …); the page rebuilds when it
	/// changes.
	type Key: PartialEq;

	/// The page's state.
	fn prefs(&mut self) -> &mut Prefs<Self>;
	/// The settings.
	fn settings(&mut self) -> &mut Self::Settings;
	/// Persists (and applies) the settings: the persistence hook.
	fn save_settings(&mut self);
	/// Re-renders the app (which calls [`sync`]).
	fn render(&mut self);
	/// The current [`Self::Key`].
	fn key(&self) -> Self::Key;
	/// The nav's groups, in order.
	fn groups(&self) -> Vec<Group<Self::Page>>;
	/// Builds `page`'s sections with [`section`] and the controls.
	fn build(&mut self, page: Self::Page);
	/// About to show `page` (load what it needs).
	fn showing(&mut self, _page: Self::Page) {}
	/// About to rebuild the document (drop handles into the old one).
	fn clearing(&mut self) {}
	/// The page closed (after the render; give focus back).
	fn closed(&mut self) {}
}

/// A labelled group of pages in the nav.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group<P> {
	/// The group's heading.
	pub label: &'static str,
	/// A dim note after the heading (the open repository).
	pub meta:  Option<String>,
	/// Its pages, in order.
	pub pages: Vec<P>,
	/// Why its pages can't open now (their rows dim and say so), or `None`.
	pub off:   Option<&'static str>,
}

impl<P> Group<P> {
	/// An enabled group without a note.
	pub const fn new(label: &'static str, pages: Vec<P>) -> Self {
		Self { label, meta: None, pages, off: None }
	}
}

/// How the preferences sit in the app ([`Options::form`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
	/// A full page over the app's panel: the page nav down the left, the
	/// document beside it, Done at the top right (Kraken).
	#[default]
	Page,
	/// A sheet docked beside the main surface, which stays live (Tern): a
	/// header with the title, close and search, the pages as an icon tab
	/// strip (`role=tablist`, each titled), a narrow document whose text
	/// fields sit under their labels. The app places and sizes `.pf.sheet`.
	Sheet,
}

/// What [`mount`] builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
	/// Heads the nav and names it.
	pub title:  &'static str,
	/// Adds the search field over every page's rows.
	pub search: bool,
	/// Page or sheet.
	pub form:   Form,
}

/// What the document last showed: page, key, query, revision.
type Shown<A> = (<A as PrefsApp>::Page, <A as PrefsApp>::Key, String, u64);

/// The mounted page and its state (a field of the app, [`PrefsApp::prefs`]).
pub struct Prefs<A: PrefsApp> {
	/// The open page.
	page:      Option<A::Page>,
	/// Page or sheet.
	form:      Form,
	/// `.pf`, the page root.
	root:      NodeId,
	/// The nav's groups.
	groups:    NodeId,
	/// The search field, when the page has one.
	search:    Option<NodeId>,
	/// The document scroller.
	scroll:    NodeId,
	/// The document.
	doc:       NodeId,
	/// Where [`section`] appends (the document, or a search result's page).
	into:      NodeId,
	/// The search query.
	query:     String,
	/// What the document last showed.
	shown:     Option<Shown<A>>,
	/// Bumped to force a rebuild.
	rev:       u64,
	/// Debounced saves: the latest request.
	save_seq:  u64,
	/// Settings changed but not yet saved.
	dirty:     bool,
	/// The chords a sequence recorder has so far.
	chords:    Vec<KeyPress>,
	/// Bumped by each recorded chord and each start or stop of a recorder:
	/// a pending add whose count is stale is dropped.
	chord_seq: u64,
}

impl<A: PrefsApp> Default for Prefs<A> {
	fn default() -> Self {
		Self {
			page:      None,
			form:      Form::Page,
			root:      NodeId::default(),
			groups:    NodeId::default(),
			search:    None,
			scroll:    NodeId::default(),
			doc:       NodeId::default(),
			into:      NodeId::default(),
			query:     String::new(),
			shown:     None,
			rev:       0,
			save_seq:  0,
			dirty:     false,
			chords:    Vec::new(),
			chord_seq: 0,
		}
	}
}

impl<A: PrefsApp> Prefs<A> {
	/// Whether the page shows.
	pub const fn is_open(&self) -> bool {
		self.page.is_some()
	}

	/// The open page.
	pub const fn page(&self) -> Option<A::Page> {
		self.page
	}

	/// Switches the open page without side effects (an app correcting a page
	/// that can't show, before [`sync`]); no-op while closed.
	pub const fn redirect(&mut self, page: A::Page) {
		if self.page.is_some() {
			self.page = Some(page);
		}
	}

	/// The search query.
	pub fn query(&self) -> &str {
		&self.query
	}

	/// `.pf`, the page root.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether keyboard focus is inside the page (a sheet shares the window
	/// with a live surface, whose keys win while it has focus).
	pub fn has_focus(&self, ui: &stencil_ui::Ui<A>) -> bool {
		self.page.is_some() && ui.focused().is_some_and(|f| within(ui, f, self.root))
	}

	/// The document (what [`section`]s go into outside search).
	pub const fn doc(&self) -> NodeId {
		self.doc
	}
}

/// Whether `node` is `root` or inside it.
fn within<A: 'static>(ui: &stencil_ui::Ui<A>, node: NodeId, root: NodeId) -> bool {
	ui.contains(node) && (node == root || ui.ancestors(node).any(|a| a == root))
}

/// Mounts the page, closed, into `parent`.
pub fn mount<A: PrefsApp>(app: &mut A, parent: NodeId, options: Options) {
	let Options { title, search, form } = options;
	let ui = app.ui();
	let r = ui!(ui, parent =>
		<div class="pf" class:sheet={form == Form::Sheet}>
			<nav ref=nav class="pf-nav" aria-label={title}>
				<div ref=brand class="pf-brand"><span class="pf-mark"><i:sliders/></span><span>{title}</span></div>
				<div ref=groups class="pf-groups"/>
			</nav>
			<div ref=scroll class="pf-scroll">
				<div ref=doc class="pf-doc"/>
			</div>
		</div>
	);
	match form {
		Form::Page => {
			ui!(ui, r.root =>
				<div class="pf-top">
					<span class="kbd">"esc"</span>
					<button class="btn sm" on:click={|app: &mut A, _| close(app)}><i:check/>"Done"</button>
				</div>
			);
		},
		Form::Sheet => {
			ui.set_attr(r.groups, "role", "tablist");
			ui.set_attr(r.groups, "aria-label", "Pages");
			ui!(ui, r.brand =>
				<button class="icon-btn pf-close" title={format!("Close {}  esc", title.to_lowercase())}
					aria-label={format!("Close {}", title.to_lowercase())}
					on:click={|app: &mut A, _| close(app)}><i:x/></button>
			);
		},
	}
	let search = search.then(|| {
		let s = ui!(ui, r.nav =>
			<label class="pf-search">
				<i:search/>
				<input ref=input autocomplete="off" spellcheck="false" placeholder="Search settings"
					aria-label="Search settings" title="Search settings  ⌘F"
					on:input={|app: &mut A, ev: &mut Event| {
						let query = app.ui().input_value(ev.current).to_owned();
						set_query(app, &query);
					}}
					on:keydown={search_key::<A>}/>
			</label>
		);
		ui.insert_before(r.nav, s.root, Some(r.groups));
		s.input
	});
	let p = app.prefs();
	p.form = form;
	p.root = r.root;
	p.groups = r.groups;
	p.search = search;
	p.scroll = r.scroll;
	p.doc = r.doc;
	p.into = r.doc;
}

/// The search field's keys: Esc clears a query (else closes the page), ⏎
/// opens the first result's page, ↓ moves into the results.
fn search_key<A: PrefsApp>(app: &mut A, ev: &mut Event) {
	match ev.key {
		Some(Key::Escape) if !app.prefs().query.is_empty() => {
			ev.prevent();
			ev.stop();
			set_query(app, "");
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			close(app);
		},
		Some(Key::Enter) => {
			ev.prevent();
			let doc = app.prefs().doc;
			let ui = app.ui();
			let part = ui
				.children(doc)
				.iter()
				.copied()
				.find(|&n| ui.has_class(n, "pf-part"));
			let heading = part.and_then(|p| ui.children(p).first().copied());
			if let Some(page) = heading.and_then(|h| part_page(app, h)) {
				show(app, page);
			}
		},
		_ => {},
	}
}

/// The page a search result heading opens (its index in the nav).
fn part_page<A: PrefsApp>(app: &mut A, heading: NodeId) -> Option<A::Page> {
	let index: usize = app.ui().attr(heading, "data-i")?.text()?.parse().ok()?;
	pages(app).get(index).copied()
}

/// Every page that can open, in nav order.
fn pages<A: PrefsApp>(app: &A) -> Vec<A::Page> {
	app.groups()
		.into_iter()
		.filter(|g| g.off.is_none())
		.flat_map(|g| g.pages)
		.collect()
}

/// Shows `page` (clearing a search) and re-renders.
pub fn show<A: PrefsApp>(app: &mut A, page: A::Page) {
	app.showing(page);
	let p = app.prefs();
	p.page = Some(page);
	p.query.clear();
	if let Some(input) = p.search {
		app.ui().set_input_value(input, "");
	}
	app.render();
}

/// Closes the page (saving pending edits); no-op while closed.
pub fn close<A: PrefsApp>(app: &mut A) {
	if app.prefs().page.take().is_none() {
		return;
	}
	flush(app);
	app.render();
	app.closed();
}

/// Esc while the page shows: clears the search, else closes the page;
/// `false` while closed.
pub fn escape<A: PrefsApp>(app: &mut A) -> bool {
	if !app.prefs().is_open() {
		return false;
	}
	if app.prefs().query.is_empty() {
		close(app);
	} else {
		set_query(app, "");
	}
	true
}

/// Focuses the search field (⌘F); `false` without one or while closed.
pub fn focus_search<A: PrefsApp>(app: &mut A) -> bool {
	let p = app.prefs();
	let Some(input) = p.search.filter(|_| p.page.is_some()) else {
		return false;
	};
	app.ui().focus(input);
	true
}

/// Searches for `query` (automation types it; the field calls this).
pub fn set_query<A: PrefsApp>(app: &mut A, query: &str) {
	let p = app.prefs();
	p.query = query.trim().to_owned();
	if let Some(input) = p.search
		&& app.ui().input_value(input) != query
	{
		app.ui().set_input_value(input, query);
	}
	app.render();
}

/// Shows or hides the page and rebuilds it when its structure changed.
pub fn sync<A: PrefsApp>(app: &mut A) {
	let root = app.prefs().root;
	let Some(page) = app.prefs().page else {
		app.ui().remove_class(root, "on");
		app.prefs().shown = None;
		return;
	};
	app.ui().add_class(root, "on");
	let key = app.key();
	let p = app.prefs();
	let next = (page, key, p.query.clone(), p.rev);
	if p.shown.as_ref() == Some(&next) {
		return;
	}
	let searching = !next.2.is_empty();
	let same_page = p
		.shown
		.as_ref()
		.is_some_and(|s| s.0 == page && s.2.is_empty() != searching);
	let (scroll, doc, root) = (p.scroll, p.doc, p.root);
	let focused = app.ui().focused().filter(|&f| within(app.ui(), f, root));
	let top = if same_page {
		app.ui().node(scroll).scroll[1]
	} else {
		0.0
	};
	app.clearing();
	nav(app, (!searching).then_some(page));
	let ui = app.ui();
	ui.clear_children(doc);
	ui.toggle_class(doc, "arrive", !same_page);
	if searching {
		results(app, &next.2);
	} else {
		header(app, page);
		app.build(page);
	}
	app.ui()
		.scroll_to(scroll, 0.0, top, ScrollBehavior::Instant);
	app.prefs().shown = Some(next);
	if focused.is_some_and(|f| !app.ui().contains(f)) {
		refocus(app);
	}
}

/// Puts focus back into the page after a rebuild dropped the focused
/// control: on the open page's nav row, else the search field.
fn refocus<A: PrefsApp>(app: &mut A) {
	let (groups, search) = (app.prefs().groups, app.prefs().search);
	let ui = app.ui();
	// `.pf-groups > .pf-group > .pf-items > .nav-row`
	let row = ui
		.children(groups)
		.iter()
		.filter_map(|&g| ui.children(g).last().copied())
		.flat_map(|items| ui.children(items).to_vec())
		.find(|&n| ui.has_class(n, "on"));
	if let Some(target) = row.or(search) {
		ui.focus(target);
	}
}

/// Rebuilds the nav's groups with `page` highlighted.
fn nav<A: PrefsApp>(app: &mut A, page: Option<A::Page>) {
	let groups = app.groups();
	let (into, sheet) = (app.prefs().groups, app.prefs().form == Form::Sheet);
	let ui = app.ui();
	ui.clear_children(into);
	for group in groups {
		let r = ui!(ui, into =>
			<div class="nav-group pf-group">
				<div class="nav-head">{group.label}if let Some(meta) = group.meta { <span class="n">{meta}</span> }</div>
				<div ref=items class="pf-items"/>
			</div>
		);
		let off = group.off;
		for p in group.pages {
			let row = ui!(ui, r.items =>
				<button class="nav-row" class:on={Some(p) == page} class:off={off.is_some()}
					title={off.unwrap_or_default()}
					on:click={move |app: &mut A, _| {
						if off.is_none() {
							show(app, p);
						}
					}}>
					{p.icon()}<span class="lbl">{p.title()}</span>
				</button>
			)
			.root;
			// The sheet's strip shows icons only: the title is the tooltip.
			if sheet {
				let title =
					off.map_or_else(|| p.title().to_owned(), |why| format!("{} · {why}", p.title()));
				ui.set_attr(row, "title", title);
				ui.set_attr(row, "role", "tab");
				ui.set_attr(row, "aria-selected", (Some(p) == page).to_string());
			}
		}
	}
}

/// The eyebrow, headline and lead.
fn header<A: PrefsApp>(app: &mut A, page: A::Page) {
	let all: Vec<A::Page> = app.groups().into_iter().flat_map(|g| g.pages).collect();
	let index = all.iter().position(|&p| p == page).unwrap_or(0) + 1;
	let doc = app.prefs().doc;
	let ui = app.ui();
	ui!(ui, doc =>
		<header class="pf-head">
			<div class="pf-eyebrow mono">{format!("{index:02} · {}", page.title())}</div>
			<h1 class="pf-title">{page.headline()}</h1>
			<p class="pf-lead">{page.lead()}</p>
		</header>
	);
}

// ----------------------------------------------------------------- search

/// Builds every page into the document and keeps the rows matching
/// `query`, each page under its heading; says so when nothing matches.
fn results<A: PrefsApp>(app: &mut A, query: &str) {
	let doc = app.prefs().doc;
	let ui = app.ui();
	let head = ui!(ui, doc =>
		<header class="pf-head pf-found">
			<div ref=eyebrow class="pf-eyebrow mono"/>
			<h1 class="pf-title">{format!("Settings matching “{query}”")}</h1>
		</header>
	);
	for (i, page) in pages(app).into_iter().enumerate() {
		let ui = app.ui();
		let r = ui!(ui, doc =>
			<section class="pf-part">
				<button class="pf-part-h" data-i={i.to_string()} on:click={move |app: &mut A, _| show(app, page)}>
					{page.icon()}<span class="t">{page.title()}</span><i:chev-r/>
				</button>
				<div ref=body class="pf-part-b"/>
			</section>
		);
		app.prefs().into = r.body;
		app.build(page);
	}
	app.prefs().into = doc;
	let terms = terms(query);
	let ui = app.ui();
	let hits = filter(ui, doc, &terms);
	ui.set_text(head.eyebrow, &format!("Search · {}", count(hits)));
	if hits == 0 {
		ui!(ui, doc =>
			<div class="pf-none">
				<span class="pf-none-ic"><i:search/></span>
				<div class="t">{format!("No settings match “{query}”")}</div>
				<div class="s">"Try a shorter word, or the name of a page."</div>
			</div>
		);
	}
}

/// `n settings` / `1 setting`.
fn count(n: usize) -> String {
	if n == 1 {
		String::from("1 setting")
	} else {
		format!("{n} settings")
	}
}

/// The query's words, lowercased.
fn terms(query: &str) -> Vec<String> {
	query.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether `text` contains every term.
fn matches(text: &str, terms: &[String]) -> bool {
	terms.iter().all(|t| text.contains(t.as_str()))
}

/// A node's `data-q` search text.
fn search_text<A: 'static>(ui: &stencil_ui::Ui<A>, node: NodeId) -> String {
	ui.attr(node, "data-q")
		.and_then(|v| v.text())
		.map(|t| t.into_owned())
		.unwrap_or_default()
}

/// Removes what doesn't match `terms` from the search results in `doc`:
/// rows (and anything else in a section) unless the section's title
/// matches, sections left empty, pages left empty. Returns the rows kept
/// (a whole section counts its rows, at least one).
fn filter<A: 'static>(ui: &mut stencil_ui::Ui<A>, doc: NodeId, terms: &[String]) -> usize {
	let mut total = 0;
	for part in ui.children(doc).to_vec() {
		if !ui.has_class(part, "pf-part") {
			continue;
		}
		let Some(&body) = ui
			.children(part)
			.iter()
			.find(|&&n| ui.has_class(n, "pf-part-b"))
		else {
			continue;
		};
		let mut kept = 0;
		for sec in ui.children(body).to_vec() {
			let rows = ui
				.children(sec)
				.iter()
				.copied()
				.find(|&n| ui.has_class(n, "pf-rows"));
			let Some(rows) = rows.filter(|_| ui.has_class(sec, "pf-sec")) else {
				ui.remove(sec);
				continue;
			};
			let items = ui.children(rows).to_vec();
			if matches(&search_text(ui, sec), terms) {
				kept += items
					.iter()
					.filter(|&&n| ui.has_class(n, "pf-row"))
					.count()
					.max(1);
				continue;
			}
			let mut hits = 0;
			for item in items {
				if ui.has_class(item, "pf-row") && matches(&search_text(ui, item), terms) {
					hits += 1;
				} else {
					ui.remove(item);
				}
			}
			if hits == 0 {
				ui.remove(sec);
			}
			kept += hits;
		}
		if kept == 0 {
			ui.remove(part);
		}
		total += kept;
	}
	total
}

// ------------------------------------------------------------ persistence

/// Saves the settings now and re-renders (discrete controls).
pub fn save<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	p.dirty = false;
	p.save_seq += 1;
	app.save_settings();
	app.render();
}

/// Saves shortly after the last keystroke (text fields).
pub fn save_soon<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	p.dirty = true;
	p.save_seq += 1;
	let seq = p.save_seq;
	app.ui().after(SAVE_DELAY_MS, move |app: &mut A| {
		let p = app.prefs();
		if p.save_seq == seq && p.dirty {
			save(app);
		}
	});
}

/// Saves edits still waiting for their debounce.
pub fn flush<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	if p.dirty {
		p.dirty = false;
		p.save_seq += 1;
		app.save_settings();
	}
}

/// Forces the page to rebuild on the next render.
pub fn refresh<A: PrefsApp>(app: &mut A) {
	app.prefs().rev += 1;
}

// --------------------------------------------------------------- controls

/// Reads a setting.
pub type Get<A, T> = fn(&<A as PrefsApp>::Settings) -> T;
/// Writes a setting.
pub type Set<A, T> = fn(&mut <A as PrefsApp>::Settings, T);

/// A titled group of rows; returns the rows' container (rows and other
/// content go in it).
pub fn section<A: PrefsApp>(app: &mut A, title: &str) -> NodeId {
	let into = app.prefs().into;
	let ui = app.ui();
	ui!(ui, into =>
		<section class="pf-sec" data-q={title.to_lowercase()}>
			<h2 class="pf-sec-t">{title.to_owned()}</h2>
			<div ref=rows class="pf-rows"/>
		</section>
	)
	.rows
}

/// A row with `label` and `hint` (what search matches); returns the
/// control slot.
pub fn row<A: PrefsApp>(app: &mut A, sec: NodeId, label: &str, hint: &str) -> NodeId {
	let q = format!("{label} {hint}").to_lowercase();
	let ui = app.ui();
	ui!(ui, sec =>
		<div class="pf-row" data-q={q}>
			<div class="pf-lbl">
				<div class="t">{label.to_owned()}</div>
				if !hint.is_empty() { <div class="h">{hint.to_owned()}</div> }
			</div>
			<div ref=ctl class="pf-ctl"/>
		</div>
	)
	.ctl
}

/// Puts a row's control under its label, full width (wide segmented
/// choices, galleries); `ctl` is the slot [`row`] returned.
pub fn stack<A: PrefsApp>(app: &mut A, ctl: NodeId) {
	let ui = app.ui();
	if let Some(row) = ui.parent(ctl) {
		ui.add_class(row, "stack");
	}
}

/// A switch row; returns its control slot.
pub fn switch<A: PrefsApp>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	get: Get<A, bool>,
	set: Set<A, bool>,
) -> NodeId {
	let on = get(app.settings());
	let ctl = row(app, sec, label, hint);
	let ui = app.ui();
	ui!(ui, ctl =>
		<button class="pf-sw" class:on={on} role="switch" aria-checked={on.to_string()} aria-label={label.to_owned()}
			on:click={move |app: &mut A, ev: &mut Event| {
				let on = !get(app.settings());
				set(app.settings(), on);
				let ui = app.ui();
				ui.toggle_class(ev.current, "on", on);
				ui.set_attr(ev.current, "aria-checked", on.to_string());
				save(app);
			}}><i class="knob"/></button>
	);
	ctl
}

/// How a stepper shows and bounds its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steps {
	/// Smallest value.
	pub min:  i64,
	/// Largest value.
	pub max:  i64,
	/// Increment.
	pub step: i64,
	/// Unit after the number.
	pub unit: &'static str,
	/// Shown instead of the minimum (`Off`).
	pub zero: Option<&'static str>,
}

impl Steps {
	/// The label for `v`.
	pub fn label(&self, v: i64) -> String {
		match self.zero {
			Some(zero) if v == self.min => zero.to_owned(),
			_ if self.unit.is_empty() => v.to_string(),
			_ => format!("{v} {}", self.unit),
		}
	}
}

/// A − value + row; returns its control slot.
pub fn stepper<A: PrefsApp>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	get: Get<A, i64>,
	set: Set<A, i64>,
	steps: Steps,
) -> NodeId {
	let v = get(app.settings());
	let ctl = row(app, sec, label, hint);
	let (less, more) = (format!("Decrease {label}"), format!("Increase {label}"));
	let ui = app.ui();
	let r = ui!(ui, ctl =>
		<div class="pf-step">
			<button ref=minus aria-label={less.clone()} title={less}><i:minus/></button>
			<span ref=value class="v mono">{steps.label(v)}</span>
			<button ref=plus aria-label={more.clone()} title={more}><i:plus/></button>
		</div>
	);
	for (button, sign) in [(r.minus, -1), (r.plus, 1)] {
		let value = r.value;
		ui.on(button, EventKind::Click, move |app: &mut A, _| {
			let old = get(app.settings());
			let new = (old + sign * steps.step).clamp(steps.min, steps.max);
			if new != old {
				set(app.settings(), new);
				app.ui().set_text(value, &steps.label(new));
				save(app);
			}
		});
	}
	ctl
}

/// A text field row (saved shortly after typing); returns its control
/// slot.
pub fn text<A: PrefsApp>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	placeholder: &str,
	get: Get<A, String>,
	set: Set<A, String>,
) -> NodeId {
	let v = get(app.settings());
	let ctl = row(app, sec, label, hint);
	if app.prefs().form == Form::Sheet {
		stack(app, ctl);
	}
	let input = text_input(app, ctl, placeholder, &v, set);
	app.ui().set_attr(input, "aria-label", label.to_owned());
	ctl
}

/// A text input bound to a setting, under `parent`.
pub fn text_input<A: PrefsApp>(
	app: &mut A,
	parent: NodeId,
	placeholder: &str,
	value: &str,
	set: Set<A, String>,
) -> NodeId {
	let ui = app.ui();
	let input = ui!(ui, parent =>
		<input class="pf-in mono" placeholder={placeholder.to_owned()} autocomplete="off" spellcheck="false"
			on:input={move |app: &mut A, ev: &mut Event| {
				let v = app.ui().input_value(ev.current).to_owned();
				set(app.settings(), v);
				save_soon(app);
			}}/>
	)
	.root;
	ui.set_input_value(input, value);
	input
}

/// A segmented choice row; returns its control slot.
pub fn segmented<A: PrefsApp, T: Copy + PartialEq + 'static>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	options: &[(T, &str)],
	get: Get<A, T>,
	set: Set<A, T>,
) -> NodeId {
	let current = get(app.settings());
	let ctl = row(app, sec, label, hint);
	let ui = app.ui();
	let seg =
		ui!(ui, ctl => <div class="pf-seg" role="radiogroup" aria-label={label.to_owned()}/>).root;
	for &(value, name) in options {
		let on = value == current;
		ui!(ui, seg =>
			<button class:on={on} role="radio" aria-checked={on.to_string()}
				on:click={move |app: &mut A, ev: &mut Event| {
					let ui = app.ui();
					if let Some(seg) = ui.closest(ev.current, ".pf-seg") {
						for b in ui.children(seg).to_vec() {
							ui.toggle_class(b, "on", b == ev.current);
							ui.set_attr(b, "aria-checked", (b == ev.current).to_string());
						}
					}
					set(app.settings(), value);
					save(app);
				}}>{name.to_owned()}</button>
		);
	}
	ctl
}

/// A row of buttons; returns the slot.
pub fn actions<A: PrefsApp>(app: &mut A, sec: NodeId, label: &str, hint: &str) -> NodeId {
	let ctl = row(app, sec, label, hint);
	app.ui().add_class(ctl, "acts");
	ctl
}

/// How a [`keys`] row edits its shortcuts. The handlers get `key`, the
/// app's own name for the row; after one changes the settings the page
/// saves and rebuilds.
pub struct KeyEdit<A, K> {
	/// The row, as the handlers know it.
	pub key:    K,
	/// Removes the row's chord at this index (its × button); `None` shows
	/// no × (a row that always has its one chord).
	pub remove: Option<fn(&mut A, &K, usize)>,
	/// Binds the keys pressed while recording (its + button) to the row:
	/// one chord, or with [`KeyEdit::then`] the chords of a sequence; or
	/// says why it can't, which the recorder shows while it keeps
	/// listening. Presses of a modifier alone and a bare Esc (which cancels)
	/// never arrive.
	pub add:    fn(&mut A, &K, &[KeyPress]) -> Result<(), String>,
	/// Restores the row's default shortcuts; `None` while they are in
	/// effect. `Some` marks the row changed (dot, Reset button).
	pub reset:  Option<fn(&mut A, &K)>,
	/// Records sequences (⌃B, then %): after each chord the recorder shows
	/// the chords so far, each spelled by this, and waits [`THEN_MS`] for
	/// another before it adds them; a bare ↵ adds them at once. `None` adds
	/// the first chord.
	pub then:   Option<fn(&KeyPress) -> String>,
}

/// What the recorder says while it listens.
const RECORD_PROMPT: &str = "Type a shortcut";

/// An editable shortcut row; returns its control slot.
///
/// `label`, `hint` and each chord's keycaps (a sequence's chords with
/// [`Kbds::THEN`](super::Kbds::THEN) between them), the first one
/// strongest, each with a × that removes it, then a + that records a new
/// one ([`KeyEdit`]). Search matches the keys too, as keycaps (`⌘T`) or
/// spelled out (`cmd+t`, `ctrl+b>%`).
pub fn keys<A: PrefsApp, K: Clone + 'static>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	chords: &[&[&str]],
	edit: KeyEdit<A, K>,
) -> NodeId {
	let KeyEdit { key, remove, add, reset, then } = edit;
	let recorder = format!("Add a shortcut for {label}");
	let ctl = row(app, sec, label, hint);
	let ui = app.ui();
	if let Some(row) = ui.parent(ctl) {
		let typed: Vec<String> = chords
			.iter()
			.map(|c| format!("{} {}", c.concat(), spelled(c)))
			.collect();
		let q = format!("{label} {hint} {}", typed.join(" ")).to_lowercase();
		ui.set_attr(row, "data-q", q);
		ui.add_class(row, "pf-key");
		if let Some(reset) = reset {
			ui.add_class(row, "changed");
			let dot = ui!(ui, row => <span class="pf-dot" title="Changed from the defaults"/>).root;
			let first = ui.children(row).first().copied();
			ui.insert_before(row, dot, first);
			let (key, back) = (key.clone(), recorder.clone());
			ui!(ui, ctl =>
				<button class="pf-reset" title="Restore the default shortcuts"
					aria-label={format!("Restore the default shortcuts of {label}")}
					on:click={move |app: &mut A, _| {
						reset(app, &key);
						edited(app, &back);
					}}><i:undo/></button>
			);
		}
	}
	for (i, &chord) in chords.iter().enumerate() {
		let span = ui!(ui, ctl => <span class="pf-chord"><Kbds keys={chord}/></span>).root;
		let Some(remove) = remove else {
			continue;
		};
		let name: String = chord
			.split(|&k| k == super::Kbds::THEN)
			.map(<[&str]>::concat)
			.collect::<Vec<_>>()
			.join(" ");
		let (key, back) = (key.clone(), recorder.clone());
		ui!(ui, span =>
			<button class="pf-chord-x" title={format!("Remove {name}")}
				aria-label={format!("Remove {name} from {label}")}
				on:click={move |app: &mut A, _| {
					remove(app, &key, i);
					edited(app, &back);
				}}><i:x/></button>
		);
	}
	ui!(ui, ctl =>
		<button class="pf-add" title="Add a shortcut" aria-label={recorder}
			on:click={|app: &mut A, ev: &mut Event| {
				// Space and ↵ recorded in a sequence also activate the button.
				if !app.ui().has_class(ev.current, "rec") {
					record(app, ev.current, true);
				}
			}}
			on:blur={|app: &mut A, ev: &mut Event| record(app, ev.current, false)}
			on:keydown={move |app: &mut A, ev: &mut Event| recorded(app, ev, &key, add, then)}>
			<i:plus/><span class="pf-rec">{RECORD_PROMPT}</span>
		</button>
	);
	ctl
}

/// Starts (focusing it) or stops shortcut recorder `node` listening; either
/// drops the chords of a sequence it had so far.
fn record<A: PrefsApp>(app: &mut A, node: NodeId, on: bool) {
	let p = app.prefs();
	p.chords.clear();
	p.chord_seq += 1;
	let ui = app.ui();
	if !ui.contains(node) {
		return;
	}
	ui.toggle_class(node, "rec", on);
	ui.remove_class(node, "bad");
	if let Some(&text) = ui.children(node).last() {
		ui.set_text(text, RECORD_PROMPT);
	}
	if on {
		ui.focus(node);
	}
}

/// A key pressed on a shortcut recorder: while it listens, every key is
/// its own; Esc alone stops it, a modifier alone waits for the key, any
/// other chord goes to [`KeyEdit::add`], at once or, recording sequences
/// ([`KeyEdit::then`]), with the chords after it once [`THEN_MS`] pass
/// without another or ↵ is pressed.
fn recorded<A: PrefsApp, K: Clone + 'static>(
	app: &mut A,
	ev: &mut Event,
	key: &K,
	add: fn(&mut A, &K, &[KeyPress]) -> Result<(), String>,
	then: Option<fn(&KeyPress) -> String>,
) {
	let node = ev.current;
	if !app.ui().has_class(node, "rec") {
		return;
	}
	let Some(press) = ev.key_press() else {
		return;
	};
	ev.prevent();
	ev.stop();
	let m = press.mods;
	let bare = !(m.ctrl || m.alt || m.shift || m.meta);
	if press.key == Key::Escape && bare {
		record(app, node, false);
		return;
	}
	if press.key == Key::Enter && bare && !app.prefs().chords.is_empty() {
		let chords = std::mem::take(&mut app.prefs().chords);
		app.prefs().chord_seq += 1;
		commit(app, node, key, add, &chords);
		return;
	}
	if Shortcut::recorded(&press).is_none() {
		return;
	}
	let Some(spell) = then else {
		commit(app, node, key, add, &[press]);
		return;
	};
	let p = app.prefs();
	p.chords.push(press);
	p.chord_seq += 1;
	let seq = p.chord_seq;
	let so_far: Vec<String> = p.chords.iter().map(spell).collect();
	let ui = app.ui();
	ui.remove_class(node, "bad");
	if let Some(&text) = ui.children(node).last() {
		ui.set_text(text, &format!("{} …", so_far.join(" ")));
	}
	let key = key.clone();
	ui.after(THEN_MS, move |app: &mut A| {
		if app.prefs().chord_seq == seq {
			let chords = std::mem::take(&mut app.prefs().chords);
			commit(app, node, &key, add, &chords);
		}
	});
}

/// Adds the chords recorder `node` recorded ([`KeyEdit::add`]): rebuilds
/// the page on success, else shows why on the recorder, which keeps
/// listening.
fn commit<A: PrefsApp, K>(
	app: &mut A,
	node: NodeId,
	key: &K,
	add: fn(&mut A, &K, &[KeyPress]) -> Result<(), String>,
	chords: &[KeyPress],
) {
	if !app.ui().contains(node) {
		return;
	}
	match add(app, key, chords) {
		Ok(()) => {
			let recorder = app
				.ui()
				.attr(node, "aria-label")
				.and_then(|v| v.text())
				.map(String::from);
			edited(app, &recorder.unwrap_or_default());
		},
		Err(why) => {
			let ui = app.ui();
			ui.add_class(node, "bad");
			if let Some(&text) = ui.children(node).last() {
				ui.set_text(text, &why);
			}
		},
	}
}

/// A [`keys`] row changed the settings: saves them, rebuilds the page and
/// puts focus back on the row, on its recorder (aria-label `recorder`).
fn edited<A: PrefsApp>(app: &mut A, recorder: &str) {
	refresh(app);
	save(app);
	let ui = app.ui();
	let found = ui.query_all(".pf-add").ok().and_then(|nodes| {
		nodes.into_iter().find(|&n| {
			ui.attr(n, "aria-label")
				.and_then(|v| v.text())
				.is_some_and(|l| l == recorder)
		})
	});
	if let Some(node) = found {
		ui.focus(node);
	}
}

/// Keycaps with their modifiers spelled out (`cmd+shift+t`), a sequence's
/// chords `>`-joined (`ctrl+b>%`).
fn spelled(keys: &[&str]) -> String {
	let chords: Vec<String> = keys
		.split(|&key| key == super::Kbds::THEN)
		.map(|chord| {
			let words: Vec<&str> = chord
				.iter()
				.map(|&key| match key {
					"⌃" => "ctrl",
					"⌥" => "opt",
					"⇧" => "shift",
					"⌘" => "cmd",
					key => key,
				})
				.collect();
			words.join("+")
		})
		.collect();
	chords.join(">")
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Tag, Ui};

	use super::{Steps, filter, matches, terms};

	#[test]
	fn stepper_labels_name_the_minimum() {
		let steps = Steps { min: 0, max: 60, step: 1, unit: "min", zero: Some("Off") };
		assert_eq!(steps.label(0), "Off");
		assert_eq!(steps.label(5), "5 min");
		let plain = Steps { min: 8, max: 24, step: 1, unit: "", zero: None };
		assert_eq!(plain.label(8), "8");
	}

	#[test]
	fn every_word_of_the_query_must_match() {
		let t = terms("  Tab  ORIENT ");
		assert!(matches("tab orientation where the tab list sits", &t));
		assert!(!matches("tab bar", &t));
		assert!(matches("anything", &terms("")));
	}

	/// A search result page: `(section title, [row texts])` → the document.
	fn page(ui: &mut Ui<()>, doc: stencil_ui::NodeId, sections: &[(&str, &[&str])]) {
		let part = ui.create(Tag::Section);
		ui.add_class(part, "pf-part");
		let body = ui.create(Tag::Div);
		ui.add_class(body, "pf-part-b");
		ui.append(part, body);
		ui.append(doc, part);
		for (title, rows) in sections {
			let sec = ui.create(Tag::Section);
			ui.add_class(sec, "pf-sec");
			ui.set_attr(sec, "data-q", title.to_lowercase());
			let list = ui.create(Tag::Div);
			ui.add_class(list, "pf-rows");
			ui.append(sec, list);
			ui.append(body, sec);
			for text in *rows {
				let row = ui.create(Tag::Div);
				ui.add_class(row, "pf-row");
				ui.set_attr(row, "data-q", text.to_lowercase());
				ui.append(list, row);
			}
			// Non-row content (a gallery) only survives a section match.
			let extra = ui.create(Tag::Div);
			ui.append(list, extra);
		}
	}

	#[test]
	fn search_keeps_matching_rows_whole_matching_sections_and_drops_empty_pages() {
		let mut ui = Ui::<()>::new();
		let doc = ui.body();
		page(&mut ui, doc, &[
			("Theme", &["Appearance system light dark"][..]),
			("Interface", &["Layout", "Tab orientation"][..]),
		]);
		page(&mut ui, doc, &[("Shell", &["Agent command"][..])]);
		assert_eq!(filter(&mut ui, doc, &terms("tab")), 1);
		assert_eq!(ui.children(doc).len(), 1, "the page without hits goes");
		assert_eq!(
			filter(&mut ui, doc, &terms("interface")),
			1,
			"a matching section keeps what is left of it"
		);
		let mut ui = Ui::<()>::new();
		let doc = ui.body();
		page(&mut ui, doc, &[
			("Theme", &["Appearance"][..]),
			("Interface", &["Layout", "Density"][..]),
		]);
		assert_eq!(filter(&mut ui, doc, &terms("interface")), 2, "a whole section counts its rows");
		assert_eq!(filter(&mut ui, doc, &terms("nothing here")), 0);
		assert!(ui.children(doc).is_empty());
	}
}
