//! The preferences page (`.pf`, `styles/prefs.css`) in one of two [`Form`]s.
//!
//! A full page over an app's panel has the page nav on the left and the
//! document on the right; a sheet docked beside the app's main surface
//! (`.pf.sheet`) has a header with the title, search and close, the pages
//! as an icon tab strip, and the document under it.
//!
//! A sheet can be stacked at runtime ([`set_stacked`], a phone): the pages
//! become a full-screen list (icon, title, headline, chevron) under the
//! search pill, a row pushes its page over it with a back button in the
//! header (`.pf.sheet.stack`, `.listing` while the list shows, `.searching`
//! while results do). [`back`] (and Esc) clears a search, else returns from
//! a page to the list, else closes; [`list`] opens at the list and [`show`]
//! pushes a page directly.
//!
//! A sheet with room is wide ([`set_wide`], a desktop settings window;
//! `.pf.sheet.wide`): its pages are a labeled column beside the document
//! instead of the icon strip, a page's header is its name alone, and text
//! fields sit beside their labels. Stacking wins over it.
//!
//! The nav lists the app's pages in [`Group`]s (a group may be off, with the
//! reason as its rows' title) under a brand line and, optionally, a search
//! field. The document is a headline and a lead, then sections of rows,
//! each a label, a hint and a control: [`switch`], [`stepper`], [`text`],
//! [`segmented`], [`keys`] (a command's shortcuts, to
//! remove, record — a chord, a sequence of them, or a modifier's taps — or
//! reset) or any control the app mounts into [`row`]'s slot (the bare
//! [`text_input`] and [`stepper_input`] among them). Every change
//! lands in the app's settings and goes through its persistence hook
//! ([`PrefsApp::save_settings`]): discrete controls save at once, text
//! fields shortly after the last keystroke ([`save_soon`]).
//!
//! Search lists every page's rows whose label, hint (or keys) contain each
//! word of the query, under their page's heading (a click or ⏎ opens that
//! page); a section whose title matches shows whole. Every page is built
//! once when a search starts, and each new query hides and shows what was
//! built; a result section far from view skips its style and layout
//! (`content-visibility: auto`) until scrolled near or focused.
//!
//! The page rebuilds only when its structure changes: the page, a search
//! starting or ending, the app's [`PrefsApp::Key`] or an explicit
//! [`refresh`]. The key is read after the build, so what building itself
//! opened (a repository a page reads) doesn't rebuild the page again.
//! Controls update in place, and a rebuild of the same page keeps the
//! scroll position and puts focus back on the same row and control.
//!
//! Keys (a settings page, natively). The page holds focus: Tab and ⇧Tab
//! cycle through its controls and never leave it. The page tabs are one Tab
//! stop whose arrows open the previous or next page. The document's stops —
//! its rows, list items (`.pf-item`), search result headings and any other
//! block of controls in a section (a gallery, a form) — take a focus ring:
//!
//! | keys | on a stop |
//! |---|---|
//! | ↑ ↓ | previous / next stop (↑ from the first: the search field; ↓ from the search field or the page tabs: the first) |
//! | ← → | previous / next page |
//! | `PgUp` `PgDn`, Home End | previous / next section, first / last stop |
//! | ⏎ Space | a switch flips, a segmented choice takes its next option, a shortcut row records; otherwise focus enters the stop's first control |
//! | letters | search (typed into the search field) |
//! | Esc | clears the search, else closes the page (a stacked page: back to the list) |
//!
//! Inside a stop, a control's own keys apply (←→ choose a segment, step a
//! stepper), ↑↓ still move between stops (a text area keeps them) and Esc
//! goes back to the stop. Custom content that takes arrows itself (a tile
//! gallery) stops the keys it uses and lets ↑↓ through at its edges.
//!
//! ```ignore
//! impl PrefsApp for MyApp {
//! 	type Page = Page;
//! 	type Settings = Settings;
//! 	type Place = ();
//! 	type Key = ();
//! 	const OWN: () = ();
//! 	fn prefs(&mut self) -> &mut Prefs<Self> { &mut self.prefs }
//! 	fn settings(&mut self, (): ()) -> &mut Settings { &mut self.settings }
//! 	fn save_settings(&mut self, (): ()) { let _ = self.settings.save(); }
//! 	fn place(&mut self, _: NodeId, _: &dyn Fn(&mut Settings)) {}
//! 	fn render(&mut self) { stencil_kit::prefs::sync(self) }
//! 	fn key(&self) {}
//! 	fn groups(&self) -> Vec<Group<Page>> { vec![Group::new("App", Page::ALL.to_vec())] }
//! 	fn build(&mut self, page: Page) {
//! 		let sec = section(self, "Text");
//! 		switch(self, sec, "Wrap lines", "Soft-wrap long lines.", |s| s.wrap, |s, v| s.wrap = v);
//! 	}
//! }
//! ```

use std::{borrow::Cow, rc::Rc};

use stencil_icons::{Icon, IconSet};
use stencil_ui::{
	Component, Event, EventKind, HasUi, Key, KeyPress, Modifiers, NodeId, ScrollBehavior,
	ScrollBlock, Shortcut, Tag, TimerId, Ui, text::FamilyInfo, ui,
};

use super::{FontPicker, Kbds};
use crate::focus::{self, Axis};

/// How long a text field waits after the last keystroke before saving (ms).
const SAVE_DELAY_MS: f64 = 450.0;

/// How long a sequence recorder ([`KeyEdit::then`]) waits after a chord for
/// the next before it adds what it has (ms).
pub const THEN_MS: f64 = 1_000.0;

/// Height a search result section stands in by until first laid out (px;
/// about the median section).
const RESULT_SECTION_PX: f32 = 280.0;

/// A preferences page of an app: its nav row and document header.
pub trait Page: Copy + Eq + 'static {
	/// The app's icon set, which [`Page::icon`] draws from.
	type Icon: IconSet;

	/// The nav label (and a wide sheet's header).
	fn title(self) -> Cow<'static, str>;
	/// The nav icon.
	fn icon(self) -> Self::Icon;
	/// The document's headline.
	fn headline(self) -> Cow<'static, str>;
	/// The lead paragraph under it.
	fn lead(self) -> Cow<'static, str>;
}

/// An app hosting the preferences page: where its state lives, what its
/// pages are and how settings persist.
pub trait PrefsApp: HasUi + Sized + 'static {
	/// The app's page type.
	type Page: Page;
	/// The settings the controls read and write.
	type Settings;
	/// Which copy of the settings a control reads and writes: `()` for an
	/// app with one, else its own and others' (another machine's).
	type Place: Copy + PartialEq + 'static;
	/// Everything besides the page and the query the pages' structure
	/// depends on (open repository, hosts, …); the page rebuilds when it
	/// changes.
	type Key: PartialEq;

	/// The app's own settings: where rows editing through the app's own
	/// handlers ([`keys`]) save.
	const OWN: Self::Place;

	/// The page's state.
	fn prefs(&mut self) -> &mut Prefs<Self>;
	/// The settings at `place`.
	fn settings(&mut self, place: Self::Place) -> &mut Self::Settings;
	/// Persists (and applies) the settings at `place`: the persistence
	/// hook.
	fn save_settings(&mut self, place: Self::Place);
	/// Where the control in row slot `ctl` reads and writes, told by what
	/// its setter changes: `probe` gives it another value on a copy of the
	/// app's own settings. The app may mark the row (with the machine it
	/// edits); a control the probe changes nothing of is the app's own.
	fn place(&mut self, ctl: NodeId, probe: &dyn Fn(&mut Self::Settings)) -> Self::Place;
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
	/// Localized title for the sheet/page nav header; when `Some`, updates the
	/// mounted title and nav label whenever the active locale changes.
	fn title(&self) -> Option<Cow<'static, str>> {
		None
	}
	/// The app's own level inside the open page on a stacked sheet (a
	/// machine's page under its list), by its title; `None` at the page.
	/// The header names it, Back (and Esc) leaves it
	/// ([`PrefsApp::leave_subpage`]); the app keeps it in [`Self::Key`] so
	/// the page rebuilds as it opens and closes.
	fn subpage(&self) -> Option<String> {
		None
	}
	/// Back from [`PrefsApp::subpage`] to the page.
	fn leave_subpage(&mut self) {}
	/// A stacked list's row for `page` was built (`row`, its `.nav-row`):
	/// the app may add to it (a count, a warning chip).
	fn nav_row(&mut self, _page: Self::Page, _row: NodeId) {}
	/// A stacked list's group labeled `label` was built (`items`, its rows'
	/// container): the app may append rows of its own (an action).
	fn nav_group(&mut self, _label: &str, _items: NodeId) {}
	/// What the text setting labeled `label` might be set to, given what it
	/// holds (`value`): a stacked sheet's editor lists them under its field.
	fn suggest(&mut self, _label: &str, _value: &str) -> Vec<String> {
		Vec::new()
	}
	/// A control changed in a way a finger feels ([`Feel`]): the app plays
	/// it (a phone's haptics).
	fn feel(&mut self, _feel: Feel) {}
}

/// What a control's change feels like ([`PrefsApp::feel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feel {
	/// A discrete value changed: a switch flipped, a choice or a step taken.
	Tick,
	/// A stepper hit its bound and stayed.
	Bound,
}

/// A labeled group of pages in the nav.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group<P> {
	/// The group's heading.
	pub label: Cow<'static, str>,
	/// A dim note after the heading (the open repository).
	pub meta:  Option<String>,
	/// Its pages, in order.
	pub pages: Vec<P>,
	/// Why its pages can't open now (their rows dim and say so), or `None`.
	pub off:   Option<Cow<'static, str>>,
}

impl<P> Group<P> {
	/// An enabled group without a note.
	pub fn new(label: impl Into<Cow<'static, str>>, pages: Vec<P>) -> Self {
		Self { label: label.into(), meta: None, pages, off: None }
	}
}

/// How the preferences sit in the app ([`Options::form`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
	/// A full page over the app's panel: the page nav down the left, the
	/// document beside it, Done at the top right.
	#[default]
	Page,
	/// A sheet docked beside the main surface, which stays live: a
	/// header with the title, close and search, the pages as an icon tab
	/// strip (`role=tablist`, each titled), a narrow document whose text
	/// fields sit under their labels. The app places and sizes `.pf.sheet`;
	/// [`set_stacked`] turns it into a phone's list-and-push stack and
	/// [`set_wide`] its strip into a labeled column of pages.
	Sheet,
}

/// What [`mount`] builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
	/// Heads the nav and names it.
	pub title:  Cow<'static, str>,
	/// Adds the search field over every page's rows.
	pub search: bool,
	/// Page or sheet.
	pub form:   Form,
}

/// What the document last showed: page, key (as the build left it),
/// whether it lists search results, revision, and the level inside the page
/// a stacked sheet showed ([`level`]).
type Shown<A> = (<A as PrefsApp>::Page, <A as PrefsApp>::Key, bool, u64, Option<String>);

/// A stacked sheet's editor for a text setting ([`text`]): the page pushed
/// over its row, with the field and what it might hold.
struct Editor<A: PrefsApp> {
	/// The row's label: the editor's title.
	label:       String,
	/// The field's placeholder.
	placeholder: String,
	/// Reads the setting.
	get:         Get<A, String>,
	/// Writes it.
	set:         Set<A, String>,
	/// Which copy of the settings it edits.
	place:       A::Place,
	/// The suggestions' list, once built.
	list:        NodeId,
	/// The setting names fonts: the suggestions are families, each in its
	/// own face ([`FontPicker::suggest`]), not [`PrefsApp::suggest`]'s.
	fonts:       Option<FontPicker>,
}

/// Where a stacked page opened from a search result lands ([`show_at`]):
/// the section (its `data-q`) and the query's words, whose rows flash.
struct Land {
	/// The section's `data-q`.
	section: String,
	/// The query's words.
	terms:   Vec<String>,
}

/// What a stacked sheet shows ([`face`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Face {
	/// The page list.
	List,
	/// A page pushed over it.
	Page,
	/// Search results.
	Search,
}

/// The search results' parts that follow the query, and the query they
/// show ([`show_matches`]).
struct Found {
	/// `Search · n settings`.
	eyebrow:    NodeId,
	/// `Settings matching “…”`.
	title:      NodeId,
	/// The note shown when nothing matches.
	none:       NodeId,
	/// Its title.
	none_title: NodeId,
	/// The query the results show.
	query:      String,
}

/// The mounted page and its state (a field of the app, [`PrefsApp::prefs`]).
pub struct Prefs<A: PrefsApp> {
	/// The open page.
	page:         Option<A::Page>,
	/// End of a pending exit; canceled if the sheet reopens before it goes.
	leave_timer:  Option<TimerId>,
	/// Page or sheet.
	form:         Form,
	/// Whether the sheet is stacked ([`set_stacked`]).
	stacked:      bool,
	/// Whether the sheet has room for its pages as a labeled column
	/// ([`set_wide`]; [`Prefs::wide`] says whether it shows so).
	wide:         bool,
	/// Whether a stacked sheet shows its page list rather than the page.
	listing:      bool,
	/// What the stacked sheet showed at the last [`sync`] (`None` unstacked).
	face:         Option<Face>,
	/// [`Options::title`], what the header says outside a pushed page.
	title:        Cow<'static, str>,
	/// The locale and catalog revision last applied.
	language:     Option<(stencil_i18n::Locale, u64)>,
	/// Done on the page or Close on the sheet.
	dismiss:      NodeId,
	/// `.pf`, the page root.
	root:         NodeId,
	/// The header's title.
	name:         NodeId,
	/// The sheet's back button.
	back:         Option<NodeId>,
	/// Its label: where it goes.
	back_label:   NodeId,
	/// What Back on a stacked list says (where closing returns to).
	exit:         String,
	/// A stacked sheet's editor pushed over a text row.
	edit:         Option<Editor<A>>,
	/// The page's scroll when a level inside it was pushed over it.
	under:        f32,
	/// Where the next build of a page opened from search lands.
	land:         Option<Land>,
	/// Bumped by each press on a stepper's button and each release: a
	/// pending repeat whose count is stale is dropped.
	hold_seq:     u64,
	/// A held stepper button repeated: the click its release makes is
	/// not another step.
	held:         bool,
	/// The nav's groups.
	groups:       NodeId,
	/// The search field, when the page has one.
	search:       Option<NodeId>,
	/// The search field's wrapper and clear control.
	search_field: Option<crate::FieldHandle>,
	/// The document scroller.
	scroll:       NodeId,
	/// The document.
	doc:          NodeId,
	/// Where [`section`] appends (the document, or a search result's page).
	into:         NodeId,
	/// The search query.
	query:        String,
	/// What the document last showed.
	shown:        Option<Shown<A>>,
	/// The search results, while the document lists them.
	found:        Option<Found>,
	/// Bumped to force a rebuild.
	rev:          u64,
	/// Debounced saves: the latest request.
	save_seq:     u64,
	/// Where settings changed but are not yet saved.
	pending:      Option<A::Place>,
	/// The chords a sequence recorder has so far.
	chords:       Vec<KeyPress>,
	/// The modifier key pressed alone on a recorder: a tap if it goes up
	/// before anything else goes down.
	tap:          Option<KeyPress>,
	/// Bumped by each recorded chord and each start or stop of a recorder:
	/// a pending add whose count is stale is dropped.
	chord_seq:    u64,
}

impl<A: PrefsApp> Default for Prefs<A> {
	fn default() -> Self {
		Self {
			page:         None,
			leave_timer:  None,
			form:         Form::Page,
			stacked:      false,
			wide:         false,
			listing:      false,
			face:         None,
			title:        Cow::Borrowed(""),
			language:     None,
			dismiss:      NodeId::default(),
			root:         NodeId::default(),
			name:         NodeId::default(),
			back:         None,
			back_label:   NodeId::default(),
			exit:         String::new(),
			edit:         None,
			under:        0.0,
			land:         None,
			hold_seq:     0,
			held:         false,
			groups:       NodeId::default(),
			search:       None,
			search_field: None,
			scroll:       NodeId::default(),
			doc:          NodeId::default(),
			into:         NodeId::default(),
			query:        String::new(),
			shown:        None,
			found:        None,
			rev:          0,
			save_seq:     0,
			pending:      None,
			chords:       Vec::new(),
			tap:          None,
			chord_seq:    0,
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

	/// Whether the sheet is stacked (the app's phone shell reads it to
	/// route its own back gestures).
	pub const fn stacked(&self) -> bool {
		self.stacked
	}

	/// Whether the sheet shows its pages as a labeled column beside the
	/// document ([`set_wide`]; a stacked sheet never does).
	pub const fn wide(&self) -> bool {
		self.wide && !self.stacked
	}

	/// Whether a stacked sheet shows its page list rather than a page (the
	/// app's phone shell reads it to label its back affordance).
	pub const fn listing(&self) -> bool {
		self.listing
	}

	/// The search query.
	pub fn query(&self) -> &str {
		&self.query
	}

	/// Where [`section`] appends: while [`PrefsApp::build`] runs, the
	/// element off the document its page builds into (the app finishes the
	/// rows it just built there), else the document.
	pub const fn target(&self) -> NodeId {
		self.into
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

/// Structural slots of a preferences page.
pub struct PageFrame {
	/// Page root.
	pub root:   NodeId,
	/// Navigation container.
	pub nav:    NodeId,
	/// Branding and navigation actions.
	pub brand:  NodeId,
	/// Navigation groups.
	pub groups: NodeId,
	/// Document scroller.
	pub scroll: NodeId,
	/// Document content.
	pub doc:    NodeId,
}

/// Mounts the shared page structure, leaving branding and contents to the
/// caller.
pub fn page_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId) -> PageFrame {
	let r = ui!(ui, parent =>
		<div class="pf">
			<nav ref=nav class="pf-nav">
				<div ref=brand class="pf-brand"/>
				<div ref=groups class="pf-groups"/>
			</nav>
			<div ref=scroll class="pf-scroll"><div ref=doc class="pf-doc"/></div>
		</div>
	);
	PageFrame {
		root:   r.root,
		nav:    r.nav,
		brand:  r.brand,
		groups: r.groups,
		scroll: r.scroll,
		doc:    r.doc,
	}
}

/// Mounts the page, closed, into `parent`.
pub fn mount<A: PrefsApp>(app: &mut A, parent: NodeId, options: Options) {
	let Options { title, search, form } = options;
	let ui = app.ui();
	let r = ui!(ui, parent =>
		<div class="pf" class:sheet={form == Form::Sheet}>
			<nav ref=nav class="pf-nav" aria-label={title.clone()}>
				<div ref=brand class="pf-brand"><span class="pf-mark"><i:sliders/></span><span ref=name class="pf-name">{title.as_ref()}</span></div>
				<div ref=groups class="pf-groups"/>
			</nav>
			<div ref=scroll class="pf-scroll">
				<div ref=doc class="pf-doc"/>
			</div>
		</div>
	);
	ui.set_attr(r.groups, "role", "tablist");
	match form {
		Form::Page => {
			ui.set_attr(r.groups, "aria-orientation", "vertical");
			focus::roving(ui, r.groups, Axis::Column);
		},
		// A strip, or a column once the sheet is wide ([`face`]).
		Form::Sheet => {
			ui.set_attr(r.groups, "aria-orientation", "horizontal");
			focus::roving_oriented(ui, r.groups);
		},
	}
	focus::contain(ui, r.root);
	ui.on(r.root, EventKind::KeyDown, page_key::<A>);
	let (dismiss, back_button) = match form {
		Form::Page => {
			let done = ui!(ui, r.root =>
				<div class="pf-top">
					<span class="kbd">"esc"</span>
					<button ref=button class="btn sm" on:click={|app: &mut A, _| close(app)}><i:check/></button>
				</div>
			);
			(ui.append_text(done.button, ""), None)
		},
		Form::Sheet => {
			let close = ui!(ui, r.brand =>
				<button class="icon-btn pf-close"
					on:click={|app: &mut A, _| close(app)}><i:x/></button>
			);
			// Shown only while stacked (CSS): first in the header, named for
			// where it goes ([`face`]).
			let b = ui!(ui, r.brand =>
				<button class="icon-btn pf-back"
					on:click={|app: &mut A, _| back(app)}><i:chev-r/><span ref=label class="pf-back-l"/></button>
			);
			let first = ui.children(r.brand).first().copied();
			ui.insert_before(r.brand, b.root, first);
			(close.root, Some((b.root, b.label)))
		},
	};
	let (back_button, back_label) = back_button.unzip();
	let search = search.then(|| {
		let s = crate::SearchField::default()
			.on_input(|app: &mut A, query| set_query(app, query))
			.on_escape(back::<A>)
			.mount(ui, r.nav);
		ui.add_class(s.root, "pf-search");
		ui.on(s.input, EventKind::KeyDown, search_key::<A>);
		ui.insert_before(r.nav, s.root, Some(r.groups));
		s
	});
	let p = app.prefs();
	p.form = form;
	p.language = None;
	p.title = title;
	p.dismiss = dismiss;
	p.root = r.root;
	p.name = r.name;
	p.back = back_button;
	p.back_label = back_label.unwrap_or_default();
	p.groups = r.groups;
	p.search = search.map(|s| s.input);
	p.search_field = search;
	p.scroll = r.scroll;
	p.doc = r.doc;
	p.into = r.doc;
	localize(app);
}

/// Updates the mounted scaffold and invalidates the open document when the
/// language changes.
fn localize<A: PrefsApp>(app: &mut A) {
	let language = (stencil_i18n::active_locale(), stencil_i18n::revision());
	let p = app.prefs();
	if p.language.as_ref() == Some(&language) {
		return;
	}
	p.language = Some(language);
	p.rev += 1;
	let updated_title = app.title();
	let p = app.prefs();
	if let Some(title) = updated_title {
		p.title = title;
	}
	let (form, dismiss, back, groups, search, name) =
		(p.form, p.dismiss, p.back, p.groups, p.search_field, p.name);
	let title_text = p.title.clone();
	let lower_title = (form == Form::Sheet).then(|| p.title.to_lowercase());
	let ui = app.ui();
	ui.set_text(name, &title_text);
	if let Some(nav) = ui.parent(groups) {
		ui.set_attr(nav, "aria-label", title_text);
	}
	ui.set_attr(groups, "aria-label", stencil_i18n::tr!("prefs.pages"));
	if let Some(title) = lower_title {
		let close = stencil_i18n::tr!("prefs.close", title = title);
		ui.set_attr(dismiss, "title", format!("{close}  esc"));
		ui.set_attr(dismiss, "aria-label", close);
	} else {
		ui.set_text(dismiss, &stencil_i18n::tr!("prefs.done"));
	}
	if let Some(back) = back {
		let label = stencil_i18n::tr!("navigation.back");
		ui.set_attr(back, "title", format!("{label}  esc"));
		ui.set_attr(back, "aria-label", label);
	}
	if let Some(search) = search {
		let label = stencil_i18n::tr!("prefs.search");
		ui.set_attr(search.input, "title", format!("{label}  ⌘F"));
		ui.set_attr(search.input, "placeholder", label.clone());
		ui.set_attr(search.input, "aria-label", label);
		if let Some(clear) = search.clear {
			let label = stencil_i18n::tr!("field.clear");
			ui.set_attr(clear, "title", label.clone());
			ui.set_attr(clear, "aria-label", label);
		}
	}
}

/// The search field's keys: Esc clears a query (else goes [`back`]), ⏎
/// opens the first result's page, ↓ moves to the document's first stop.
fn search_key<A: PrefsApp>(app: &mut A, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	match ev.key {
		Some(Key::Down) => {
			ev.prevent();
			ev.stop();
			land_at(app, 0);
		},
		Some(Key::Enter) => {
			ev.prevent();
			let doc = app.prefs().doc;
			let ui = app.ui();
			let part = ui
				.children(doc)
				.iter()
				.copied()
				.find(|&n| ui.has_class(n, "pf-part") && ui.attr(n, "hidden").is_none());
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

/// Shows `page` (clearing a search; a stacked sheet pushes it, leaving the
/// list) and re-renders.
pub fn show<A: PrefsApp>(app: &mut A, page: A::Page) {
	app.showing(page);
	let p = app.prefs();
	p.page = Some(page);
	p.listing = false;
	p.edit = None;
	p.query.clear();
	if let Some(field) = p.search_field {
		field.set_value(app.ui(), "");
	}
	app.render();
}

/// Closes the page (saving pending edits); no-op while closed. Focus inside
/// it is dropped before [`PrefsApp::closed`] places it.
pub fn close<A: PrefsApp>(app: &mut A) {
	let root = app.prefs().root;
	if app.prefs().page.take().is_none() {
		return;
	}
	app.prefs().listing = false;
	app.prefs().edit = None;
	let ui = app.ui();
	if ui.focused().is_some_and(|f| within(ui, f, root)) {
		ui.blur();
	}
	flush(app);
	app.render();
	app.closed();
}

/// Esc while the page shows (the app's key handler calls it): goes
/// [`back`]; `false` while closed.
pub fn escape<A: PrefsApp>(app: &mut A) -> bool {
	if !app.prefs().is_open() {
		return false;
	}
	back(app);
	true
}

/// Switches a sheet's stacked presentation (a phone).
///
/// The pages show as a list, each page pushed over it with a back button.
/// The app's shell calls it as its width crosses the phone breakpoint. Sheet
/// form only (no-op for [`Form::Page`]); applied by the next [`sync`] (it
/// does not render).
pub fn set_stacked<A: PrefsApp>(app: &mut A, on: bool) {
	let p = app.prefs();
	if p.form == Form::Sheet && p.stacked != on {
		p.stacked = on;
		p.edit = None;
		// Rows build differently stacked (text rows push an editor, wide
		// choices become menus).
		p.rev += 1;
	}
}

/// Gives a sheet room for its pages as a labeled column (a desktop settings
/// window), or takes it back (the icon strip).
///
/// The app calls it as the box it gives the sheet crosses its own
/// breakpoint. Sheet form only (no-op for [`Form::Page`]); a stacked sheet
/// stays stacked; applied by the next [`sync`] (it does not render).
pub fn set_wide<A: PrefsApp>(app: &mut A, on: bool) {
	let p = app.prefs();
	if p.form == Form::Sheet && p.wide != on {
		p.wide = on;
		// The nav's rows, a page's header and its text rows build
		// differently.
		p.rev += 1;
	}
}

/// What Back says on a stacked sheet's list: where closing returns to (the
/// tab the phone came from). Applied by the next [`sync`].
pub fn set_exit<A: PrefsApp>(app: &mut A, label: &str) {
	label.clone_into(&mut app.prefs().exit);
}

/// Opens `page` from a stacked sheet's search results at the section whose
/// `data-q` is `section`: the page pushes in scrolled to it, and its rows
/// matching the query flash once.
pub fn show_at<A: PrefsApp>(app: &mut A, page: A::Page, section: &str) {
	let terms = terms(&app.prefs().query);
	app.prefs().land = Some(Land { section: section.to_owned(), terms });
	show(app, page);
}

/// Opens the stack at its page list, or goes back to it.
///
/// The open page (else the first that can open) stays selected underneath;
/// a search clears; renders. The app's phone shell calls it to open settings.
pub fn list<A: PrefsApp>(app: &mut A) {
	if app.prefs().page.is_none() {
		let Some(&first) = pages(app).first() else {
			return;
		};
		app.showing(first);
		app.prefs().page = Some(first);
	}
	let p = app.prefs();
	p.listing = true;
	p.edit = None;
	p.query.clear();
	if let Some(field) = p.search_field {
		field.set_value(app.ui(), "");
	}
	app.render();
}

/// The back button (and Esc, [`escape`]): goes back one level.
///
/// A search clears first; stacked on a page, an editor or the app's level
/// inside it goes back to the page, else the page back to the list; otherwise
/// closes. No-op while closed.
pub fn back<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	if p.page.is_none() {
		return;
	}
	if !p.query.is_empty() {
		set_query(app, "");
	} else if p.stacked && !p.listing {
		if p.edit.take().is_some() {
			flush(app);
		} else if app.subpage().is_some() {
			app.leave_subpage();
		} else {
			app.prefs().listing = true;
		}
		app.render();
	} else {
		close(app);
	}
}

/// Whether a stacked sheet shows a level pushed inside its page: an editor
/// or the app's [`PrefsApp::subpage`] (the phone shell's edge swipe goes
/// back from it as from a page).
pub fn deep<A: PrefsApp>(app: &mut A) -> bool {
	level(app).is_some()
}

/// The level inside the open page a stacked sheet shows, by its title: an
/// editor, else the app's [`PrefsApp::subpage`]; `None` at the page.
fn level<A: PrefsApp>(app: &mut A) -> Option<String> {
	let p = app.prefs();
	if !p.stacked || p.listing || !p.query.is_empty() || p.page.is_none() {
		return None;
	}
	match &p.edit {
		Some(e) => Some(e.label.clone()),
		None => app.subpage(),
	}
}

/// Focuses what the sheet shows, never the search field unless results show.
///
/// A stacked sheet's first row on the list, its back button on a page (the
/// app's phone shell opens settings so: focus in a search field would raise
/// the software keyboard). No-op while closed.
pub fn focus<A: PrefsApp>(app: &mut A) {
	if app.prefs().page.is_some() {
		refocus(app);
	}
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
	query.trim().clone_into(&mut p.query);
	if let Some(field) = p.search_field
		&& app.ui().input_value(field.input) != query
	{
		field.set_value(app.ui(), query);
	}
	app.render();
}

/// Shows or hides the page, applies a stacked sheet's face and rebuilds the
/// page when its structure changed.
pub fn sync<A: PrefsApp>(app: &mut A) {
	let root = app.prefs().root;
	let Some(page) = app.prefs().page else {
		let ui = app.ui();
		// Just closed: `leaving` marks the root for a host that fades its
		// sheet out (it must keep the sheet's box itself; unstyled, the
		// page is simply gone).
		if ui.has_class(root, "on") {
			ui.remove_class(root, "on");
			ui.add_class(root, "leaving");
			let ms = crate::motion::exit(ui, root).unwrap_or(LEAVE_MS);
			ui.set_attr(root, "inert", true);
			let timer = ui.after(ms, move |app: &mut A| {
				app.prefs().leave_timer = None;
				let ui = app.ui();
				ui.remove_class(root, "leaving");
				ui.remove_attr(root, "inert");
			});
			app.prefs().leave_timer = Some(timer);
		}
		app.prefs().shown = None;
		return;
	};
	if let Some(timer) = app.prefs().leave_timer.take() {
		let ui = app.ui();
		ui.cancel_timer(timer);
		ui.remove_class(root, "leaving");
		ui.remove_attr(root, "inert");
	}
	app.ui().add_class(root, "on");
	localize(app);
	let moved = face(app, page);
	rebuild(app, page);
	// The list, a page or the results took the sheet: focus left on what
	// just hid moves to what shows (the search field keeps it while shown).
	let p = app.prefs();
	let (root, search, face) = (p.root, p.search, p.face);
	let ui = app.ui();
	let kept = ui
		.focused()
		.filter(|&f| within(ui, f, root))
		.map(|f| Some(f) == search && face != Some(Face::Page));
	if moved && kept == Some(false) {
		refocus(app);
	}
}

/// Applies a stacked sheet's face: the root's `stack`, `listing` and
/// `searching` classes, and the header naming a pushed page (else the
/// sheet's title). `true` when the face changed since the last [`sync`].
fn face<A: PrefsApp>(app: &mut A, page: A::Page) -> bool {
	let p = app.prefs();
	let face = p.stacked.then_some(if !p.query.is_empty() {
		Face::Search
	} else if p.listing {
		Face::List
	} else {
		Face::Page
	});
	let moved = std::mem::replace(&mut p.face, face) != face;
	let (sheet, exit) = (p.title.clone(), p.exit.clone());
	let level = level(app);
	// The header names what shows; Back names where it goes.
	let (title, to) = match (face, level) {
		(Some(Face::Page), Some(level)) => (Cow::Owned(level), page.title()),
		(Some(Face::Page), None) => (page.title(), sheet),
		(Some(Face::Search), _) => (sheet.clone(), sheet),
		_ => (sheet, Cow::Owned(exit)),
	};
	let p = app.prefs();
	let wide = p.wide();
	let (root, name, label, back, groups) = (p.root, p.name, p.back_label, p.back, p.groups);
	let ui = app.ui();
	ui.toggle_class(root, "stack", face.is_some());
	ui.toggle_class(root, "listing", face == Some(Face::List));
	ui.toggle_class(root, "searching", face == Some(Face::Search));
	if ui.has_class(root, "wide") != wide {
		ui.toggle_class(root, "wide", wide);
		let orientation = if wide { "vertical" } else { "horizontal" };
		ui.set_attr(groups, "aria-orientation", orientation);
	}
	ui.set_text(name, &title);
	if face.is_some() {
		ui.set_text(label, &to);
		if let Some(back) = back {
			let named = if to.is_empty() {
				stencil_i18n::tr!("navigation.back")
			} else {
				Cow::Owned(stencil_i18n::tr!("prefs.back_to", title = to))
			};
			ui.set_attr(back, "aria-label", named);
		}
	}
	moved
}

/// Rebuilds the open `page` (or the search results) when the structure
/// changed, keeping scroll and focus on the same page.
fn rebuild<A: PrefsApp>(app: &mut A, page: A::Page) {
	let key = app.key();
	let level = level(app);
	let p = app.prefs();
	let searching = !p.query.is_empty();
	let rev = p.rev;
	let now = (page, key, searching, rev, level);
	if p.shown.as_ref() == Some(&now) {
		if searching {
			show_matches(app);
		}
		return;
	}
	let (page, _, searching, rev, level) = now;
	let same_page = p
		.shown
		.as_ref()
		.is_some_and(|s| s.0 == page && s.2 == searching);
	// A level pushed inside the page (an editor, the app's own) starts at
	// its top, and the page under it comes back where it was.
	let was = p.shown.as_ref().and_then(|s| s.4.clone());
	let (pushed, popped) = if same_page {
		(level.is_some() && was != level, was.is_some() && level.is_none())
	} else {
		(false, false)
	};
	let same = same_page && was == level;
	let (scroll, doc, root) = (p.scroll, p.doc, p.root);
	let focused = app.ui().focused().filter(|&f| within(app.ui(), f, root));
	let spot = same.then(|| spot(app.ui(), doc)).flatten();
	let at = app.ui().node(scroll).scroll[1];
	let top = if pushed {
		if was.is_none() {
			app.prefs().under = at;
		}
		0.0
	} else if popped {
		app.prefs().under
	} else if same_page {
		at
	} else {
		0.0
	};
	app.clearing();
	nav(app, (!searching).then_some(page));
	let ui = app.ui();
	ui.clear_children(doc);
	ui.toggle_class(doc, "arrive", !same_page);
	ui.toggle_class(doc, "pf-push", pushed);
	ui.toggle_class(doc, "pf-pop", popped);
	let editing = app.prefs().edit.is_some() && level.is_some();
	if searching {
		results(app);
	} else if editing {
		app.prefs().found = None;
		editor(app);
	} else {
		app.prefs().found = None;
		header(app, page);
		let off = app.ui().create(Tag::Div);
		build_off(app, page, off);
		let ui = app.ui();
		for child in ui.children(off).to_vec() {
			ui.append(doc, child);
		}
		ui.remove(off);
	}
	app.ui()
		.scroll_to(scroll, 0.0, top, ScrollBehavior::Instant);
	reveal_tab(app);
	let key = app.key();
	app.prefs().shown = Some((page, key, searching, rev, level));
	if !searching && let Some(land) = app.prefs().land.take() {
		land_on(app, &land);
	}
	if focused.is_some_and(|f| !app.ui().contains(f)) {
		match spot {
			Some(spot) => restore(app, &spot),
			None => refocus(app),
		}
	}
}

/// Brings the open page's icon into view in a sheet's strip, which a host
/// may let scroll sideways when it is too narrow for every page. The
/// stacked list keeps its own offset.
fn reveal_tab<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	if p.form != Form::Sheet || p.stacked {
		return;
	}
	let groups = p.groups;
	let ui = app.ui();
	// `.pf-groups > .pf-group > .pf-items > .nav-row`
	let on = ui
		.children(groups)
		.iter()
		.filter_map(|&g| ui.children(g).last().copied())
		.flat_map(|items| ui.children(items).to_vec())
		.find(|&n| ui.has_class(n, "on"));
	if let Some(on) = on {
		ui.scroll_into_view(on, ScrollBlock::Nearest);
	}
}

/// How long a landed-on row's flash lasts (ms; `pfFlash` in `prefs.css`).
const FLASH_MS: f64 = 700.0;

/// Default exit fade (ms) when the host hasn't specified `--leave`.
const LEAVE_MS: f64 = 120.0;

/// Scrolls a page opened from search to the section `land` names and
/// flashes its rows matching the query (all of them when its title
/// matched).
fn land_on<A: PrefsApp>(app: &mut A, land: &Land) {
	let doc = app.prefs().doc;
	let ui = app.ui();
	let Some(sec) = ui
		.query_all_in(doc, ".pf-sec")
		.unwrap_or_default()
		.into_iter()
		.find(|&s| search_text(ui, s) == land.section)
	else {
		return;
	};
	ui.scroll_into_view(sec, ScrollBlock::Start);
	let whole = matches(&land.section, &land.terms);
	let rows: Vec<NodeId> = ui
		.children(sec)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "pf-rows"))
		.flat_map(|rows| ui.children(rows).to_vec())
		.filter(|&r| {
			ui.has_class(r, "pf-row") && (whole || matches(&search_text(ui, r), &land.terms))
		})
		.collect();
	for &row in &rows {
		ui.add_class(row, "pf-flash");
	}
	app.ui().after(FLASH_MS, move |app: &mut A| {
		let ui = app.ui();
		for &row in &rows {
			if ui.contains(row) {
				ui.remove_class(row, "pf-flash");
			}
		}
	});
}

/// Puts focus back into the page after a rebuild dropped the focused
/// control: on the open page's nav row, else the search field. A stacked
/// sheet focuses what shows: the first nav row on the list, the search
/// field over results, the back button on a page.
fn refocus<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	let (groups, search, back, face) = (p.groups, p.search, p.back, p.face);
	let ui = app.ui();
	// `.pf-groups > .pf-group > .pf-items > .nav-row`
	let rows: Vec<NodeId> = ui
		.children(groups)
		.iter()
		.filter_map(|&g| ui.children(g).last().copied())
		.flat_map(|items| ui.children(items).to_vec())
		.collect();
	let target = match face {
		None => rows.into_iter().find(|&n| ui.has_class(n, "on")).or(search),
		Some(Face::List) => rows.into_iter().find(|&n| !ui.has_class(n, "off")),
		Some(Face::Search) => search,
		Some(Face::Page) => back,
	};
	if let Some(target) = target {
		ui.focus(target);
	}
}

// --------------------------------------------------------------- keyboard

/// Whether `n` is a stop that takes focus itself (a row, a list item, a
/// search result heading); other stops are blocks focus enters.
fn holds<A: 'static>(ui: &Ui<A>, n: NodeId) -> bool {
	ui.has_class(n, "pf-row") || ui.has_class(n, "pf-item") || ui.has_class(n, "pf-part-h")
}

/// The document's stops in order (see the module docs): rows, list items
/// with controls, search result headings, and the other children of a
/// section's rows that hold controls. Unrendered ones are left out.
///
/// A search result section far from view has no boxes inside: its rows
/// count unless the search hid them (landing on one lays it out), its
/// other stops only once it is laid out.
fn stops<A: 'static>(ui: &mut Ui<A>, doc: NodeId) -> Vec<NodeId> {
	/// `skipped`: under an element whose contents skip layout.
	fn walk<A: 'static>(
		ui: &mut Ui<A>,
		node: NodeId,
		rows: bool,
		skipped: bool,
		out: &mut Vec<NodeId>,
	) {
		for n in ui.children(node).to_vec() {
			if ui.node(n).tag().is_none() {
				continue;
			}
			let shown = if skipped {
				ui.attr(n, "hidden").is_none()
			} else {
				let r = ui.rect(n);
				r.w > 0.0 || r.h > 0.0
			};
			if !shown {
				continue;
			}
			if ui.has_class(n, "pf-row") || ui.has_class(n, "pf-part-h") {
				out.push(n);
			} else if ui.has_class(n, "pf-item") || (rows && !ui.has_class(n, "pf-list")) {
				if !skipped && !focus::focusables(ui, n).is_empty() {
					out.push(n);
				}
			} else {
				let rows = ui.has_class(n, "pf-rows");
				let skipped = skipped || ui.skips_contents(n);
				walk(ui, n, rows, skipped, out);
			}
		}
	}
	let mut out = Vec::new();
	walk(ui, doc, false, false, &mut out);
	out
}

/// The index of the stop `node` is (or is in).
fn stop_of<A: 'static>(ui: &Ui<A>, stops: &[NodeId], node: NodeId) -> Option<usize> {
	stops
		.iter()
		.position(|&s| s == node || ui.ancestors(node).any(|a| a == s))
}

/// Focuses stop `stop`: the stop itself when it [`holds`] focus, else its
/// first control; the view follows.
fn land<A: 'static>(ui: &mut Ui<A>, stop: NodeId) {
	if holds(ui, stop) {
		if ui.attr(stop, "tabindex").is_none() {
			ui.set_attr(stop, "tabindex", "-1");
		}
		focus::focus(ui, stop);
	} else if let Some(&first) = focus::focusables(ui, stop).first() {
		focus::focus(ui, first);
	}
}

/// Focuses the document's stop `index` (clamped); `false` when it has none.
fn land_at<A: PrefsApp>(app: &mut A, index: usize) -> bool {
	let doc = app.prefs().doc;
	let ui = app.ui();
	let stops = stops(ui, doc);
	let Some(&stop) = stops.get(index.min(stops.len().saturating_sub(1))) else {
		return false;
	};
	land(ui, stop);
	true
}

/// Where focus is in the document, to put it back after a rebuild of the
/// same page: its stop's search text and index, and the control within it.
struct Spot {
	/// The stop's `data-q` (its label and hint), empty for blocks.
	q:     String,
	/// The stop's index.
	stop:  usize,
	/// The focused control's index among the stop's, `None` on the stop.
	inner: Option<usize>,
}

/// Where focus is in `doc`, if it is there.
fn spot<A: 'static>(ui: &mut Ui<A>, doc: NodeId) -> Option<Spot> {
	let focused = ui.focused().filter(|&f| within(ui, f, doc))?;
	let stops = stops(ui, doc);
	let stop = stop_of(ui, &stops, focused)?;
	let inner = (stops[stop] != focused)
		.then(|| {
			focus::focusables(ui, stops[stop])
				.iter()
				.position(|&n| n == focused)
		})
		.flatten();
	Some(Spot { q: search_text(ui, stops[stop]), stop, inner })
}

/// Puts focus back where `spot` was after a rebuild: the stop with the same
/// search text (else at the same index), the same control within it.
fn restore<A: PrefsApp>(app: &mut A, spot: &Spot) {
	let doc = app.prefs().doc;
	let ui = app.ui();
	let stops = stops(ui, doc);
	let same = (!spot.q.is_empty())
		.then(|| stops.iter().position(|&s| search_text(ui, s) == spot.q))
		.flatten();
	let Some(&stop) = same
		.or_else(|| stops.len().checked_sub(1).map(|last| spot.stop.min(last)))
		.and_then(|i| stops.get(i))
	else {
		refocus(app);
		return;
	};
	let control = spot
		.inner
		.and_then(|i| focus::focusables(ui, stop).get(i).copied());
	match control {
		Some(control) => focus::focus(ui, control),
		None => land(ui, stop),
	}
}

/// The first descendant of `root` with `class`.
fn find<A: 'static>(ui: &Ui<A>, root: NodeId, class: &str) -> Option<NodeId> {
	ui.children(root).iter().find_map(|&n| {
		if ui.has_class(n, class) {
			Some(n)
		} else {
			find(ui, n, class)
		}
	})
}

/// ⏎ / Space on stop `stop`: flips its switch, chooses its segmented
/// control's next option, records its shortcut, presses its only button
/// (a popup choice, an action), else moves focus to its first control. A
/// dimmed (`.off`) row does nothing.
fn activate<A: PrefsApp>(app: &mut A, stop: NodeId) {
	let ui = app.ui();
	if ui.has_class(stop, "off") {
		return;
	}
	let click = if let Some(sw) = find(ui, stop, "pf-sw") {
		Some(sw)
	} else if let Some(seg) = find(ui, stop, "pf-seg") {
		let options: Vec<NodeId> = ui
			.children(seg)
			.iter()
			.copied()
			.filter(|&o| !ui.has_class(o, "mthumb"))
			.collect();
		let at = options.iter().position(|&o| ui.has_class(o, "on"));
		at.map_or_else(|| options.first(), |i| options.get((i + 1) % options.len()))
			.copied()
	} else {
		find(ui, stop, "pf-add")
	};
	let controls = focus::focusables(ui, stop);
	// A plain button; a group's one Tab stop (a radio, a tab) is entered.
	let only = match controls[..] {
		[button]
			if ui.node(button).tag() == Some(Tag::Button) && ui.attr(button, "role").is_none() =>
		{
			Some(button)
		},
		_ => None,
	};
	match click.or(only) {
		Some(node) => {
			Ui::click(app, node);
		},
		None => {
			if let Some(&first) = controls.first() {
				focus::focus(ui, first);
			}
		},
	}
}

/// Opens the page `step` away from the open one in nav order (wrapping)
/// and focuses its first stop.
fn turn<A: PrefsApp>(app: &mut A, step: isize) {
	let pages = pages(app);
	let Some(at) = app
		.prefs()
		.page
		.and_then(|p| pages.iter().position(|&q| q == p))
	else {
		return;
	};
	let n = pages.len().cast_signed();
	let next = (at.cast_signed() + step).rem_euclid(n).cast_unsigned();
	show(app, pages[next]);
	if !land_at(app, 0) {
		refocus(app);
	}
}

/// The stop `PgUp` (`back`) or `PgDn` moves to from stop `at`: the first stop
/// of the previous section (of this one when `at` is inside it) or the next.
fn section_step<A: 'static>(ui: &Ui<A>, stops: &[NodeId], at: usize, back: bool) -> usize {
	let sec = |i: usize| ui.closest(stops[i], ".pf-sec");
	let first_of = |i: usize| {
		let s = sec(i);
		(0..=i)
			.rev()
			.take_while(|&j| sec(j) == s)
			.last()
			.unwrap_or(i)
	};
	if back {
		let start = first_of(at);
		if start < at || start == 0 {
			start
		} else {
			first_of(start - 1)
		}
	} else {
		let s = sec(at);
		(at + 1..stops.len())
			.find(|&j| sec(j) != s)
			.unwrap_or(stops.len() - 1)
	}
}

/// The page's keys (see the module docs), after its controls' own.
fn page_key<A: PrefsApp>(app: &mut A, ev: &mut Event) {
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let Some(key) = ev.key else {
		return;
	};
	let (doc, groups, search, searching) = {
		let p = app.prefs();
		(p.doc, p.groups, p.search, !p.query.is_empty())
	};
	let ui = app.ui();
	let Some(focused) = ui.focused() else {
		return;
	};
	// Typing in the search field (or the nav) stands on no stop: no walk
	// over every result.
	let stops = if within(ui, focused, doc) {
		stops(ui, doc)
	} else {
		Vec::new()
	};
	let at = stop_of(ui, &stops, focused);
	let on_stop = at.is_some_and(|i| stops[i] == focused);
	let in_nav = within(ui, focused, groups);
	let tag = ui.node(focused).tag();
	let text = tag == Some(Tag::Input) || tag == Some(Tag::Textarea);
	// Multi-line text keeps its arrows.
	let lines = tag == Some(Tag::Textarea) || ui.edit_context(focused).is_some();
	match key {
		Key::Up | Key::Down if !lines => {
			let down = key == Key::Down;
			match at {
				Some(0) if !down => {
					// The search field, else the open page's tab.
					if let Some(back) = search.or_else(|| find(ui, groups, "on")) {
						focus::focus(ui, back);
					}
				},
				Some(i) => {
					let next = if down {
						(i + 1).min(stops.len() - 1)
					} else {
						i - 1
					};
					land(ui, stops[next]);
				},
				None if down && in_nav => {
					land_at(app, 0);
				},
				None => return,
			}
		},
		Key::Left | Key::Right if on_stop && !searching => {
			turn(app, if key == Key::Left { -1 } else { 1 });
		},
		Key::Home | Key::End if on_stop => {
			let i = if key == Key::Home { 0 } else { stops.len() - 1 };
			land(ui, stops[i]);
		},
		Key::PageUp | Key::PageDown if at.is_some() && !text => {
			let i = section_step(ui, &stops, at.unwrap_or(0), key == Key::PageUp);
			land(ui, stops[i]);
		},
		Key::Enter | Key::Space if on_stop && !ui.has_class(focused, "pf-part-h") => {
			activate(app, focused);
		},
		Key::Escape => match at {
			Some(i) if !on_stop => land(ui, stops[i]),
			_ => {
				escape(app);
				// A cleared search leaves focus in its field, as a web settings
				// page does.
				if searching {
					focus_search(app);
				}
			},
		},
		Key::Char(c) if on_stop && !c.is_control() => {
			let Some(input) = search else {
				return;
			};
			let query = format!("{}{c}", ui.input_value(input));
			set_query(app, &query);
			let ui = app.ui();
			ui.focus(input);
			let end = ui.input_value(input).len();
			ui.select_input_range(input, end, end);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Rebuilds the nav's groups with `page` highlighted.
fn nav<A: PrefsApp>(app: &mut A, page: Option<A::Page>) {
	let groups = app.groups();
	let (into, sheet) = (app.prefs().groups, app.prefs().form == Form::Sheet);
	let (stacked, wide) = (app.prefs().stacked, app.prefs().wide());
	app.ui().clear_children(into);
	for group in groups {
		let ui = app.ui();
		let r = ui!(ui, into =>
			<div class="nav-group pf-group">
				<div class="nav-head">{group.label.as_ref()}if let Some(meta) = group.meta { <span class="n">{meta}</span> }</div>
				<div ref=items class="pf-items"/>
			</div>
		);
		let enabled = group.off.is_none();
		let mut built = Vec::new();
		for p in group.pages {
			let ui = app.ui();
			let row = ui!(ui, r.items =>
				<button class="nav-row" class:on={Some(p) == page} class:off={!enabled}
					title={group.off.clone().unwrap_or_default()} role="tab"
					aria-selected={(Some(p) == page).to_string()}
					on:click={move |app: &mut A, _| {
						if enabled {
							show(app, p);
						}
					}}>
					{p.icon().any()}
					if sheet {
						<span class="pf-txt"><span class="lbl">{p.title()}</span><span class="pf-sub">{p.headline()}</span></span>
						<span class="pf-chev" aria-hidden="true"><i:chev-r/></span>
					} else {
						<span class="lbl">{p.title()}</span>
					}
				</button>
			)
			.root;
			// The sheet's strip shows icons only: the title is the tooltip
			// (stacked, the list spells out the title and headline; wide,
			// the column shows the title).
			if sheet {
				// The wide column shows titles: the headline says what is inside.
				if wide {
					ui.set_attr(row, "title", p.headline());
				}
				if !wide {
					let title = match &group.off {
						None => p.title(),
						Some(why) => Cow::Owned(stencil_i18n::tr!(
							"prefs.disabled_page",
							title = p.title(),
							reason = why.as_ref()
						)),
					};
					ui.set_attr(row, "title", title);
				}
				ui.set_attr(row, "aria-label", p.title());
			}
			built.push((p, row));
		}
		if stacked {
			for (p, row) in built {
				app.nav_row(p, row);
			}
			app.nav_group(&group.label, r.items);
		}
	}
	focus::rove(app.ui(), into);
}

/// Builds `page` ([`PrefsApp::build`]) into `into`, an element off the
/// document no style pass reached yet, for the caller to insert: the
/// elements a page adds there skip the `:has()` search each change in the
/// document costs, and inserting them matches them once.
fn build_off<A: PrefsApp>(app: &mut A, page: A::Page, into: NodeId) {
	app.prefs().into = into;
	app.build(page);
	let p = app.prefs();
	p.into = p.doc;
}

/// The headline and lead; in a wide sheet the page's name alone (its column
/// of pages already says where this is).
fn header<A: PrefsApp>(app: &mut A, page: A::Page) {
	let doc = app.prefs().doc;
	if app.prefs().wide() {
		let ui = app.ui();
		ui!(ui, doc => <header class="pf-head"><h1 class="pf-title">{page.title()}</h1></header>);
		return;
	}
	let ui = app.ui();
	ui!(ui, doc =>
		<header class="pf-head">
			<h1 class="pf-title">{page.headline()}</h1>
			<p class="pf-lead">{page.lead()}</p>
		</header>
	);
}

// ----------------------------------------------------------------- search

/// Builds every page into the document, each under its heading, and shows
/// what matches the query ([`show_matches`]). Each section stands in by
/// [`RESULT_SECTION_PX`] until it comes near the view.
fn results<A: PrefsApp>(app: &mut A) {
	let doc = app.prefs().doc;
	let ui = app.ui();
	let head = ui!(ui, doc =>
		<header class="pf-head pf-found">
			<div ref=eyebrow class="pf-eyebrow"/>
			<h1 ref=title class="pf-title"/>
		</header>
	);
	for (i, page) in pages(app).into_iter().enumerate() {
		let ui = app.ui();
		let r = ui!(ui, doc =>
			<section class="pf-part">
				<button class="pf-part-h" data-i={i.to_string()} on:click={move |app: &mut A, _| show(app, page)}>
					{page.icon().any()}<span class="t">{page.title()}</span><i:chev-r/>
				</button>
				<div ref=body class="pf-part-b"/>
			</section>
		);
		// Off the document while its page builds ([`build_off`]).
		app.ui().detach(r.root);
		build_off(app, page, r.body);
		let stacked = app.prefs().stacked;
		let ui = app.ui();
		for sec in ui.children(r.body).to_vec() {
			if !ui.has_class(sec, "pf-sec") {
				continue;
			}
			super::lazy_box(ui, sec, RESULT_SECTION_PX);
			// Stacked, each section says where it lives (`General › Saving`)
			// and goes there: the page pushes in scrolled to it.
			if stacked {
				let q = search_text(ui, sec);
				let name = ui
					.children(sec)
					.iter()
					.copied()
					.find(|&n| ui.has_class(n, "pf-sec-t"))
					.map_or_default(|t| ui.text_content(t));
				let crumb = ui!(ui, sec =>
					<button class="pf-crumb" title={stencil_i18n::tr!("prefs.open_section", page = page.title(), section = name.as_str())}
						on:click={move |app: &mut A, _| show_at(app, page, &q)}>
						<span class="p">{page.title()}</span><span class="s">" › "</span>{name}<i:chev-r/>
					</button>
				)
				.root;
				let first = ui.children(sec).first().copied();
				ui.insert_before(sec, crumb, first);
			}
		}
		ui.append(doc, r.root);
	}
	let ui = app.ui();
	let none = ui!(ui, doc =>
		<div class="pf-none">
			<span class="pf-none-ic"><i:search/></span>
			<div ref=title class="t"/>
			<div class="s">{stencil_i18n::tr!("prefs.search_hint")}</div>
		</div>
	);
	app.prefs().found = Some(Found {
		eyebrow:    head.eyebrow,
		title:      head.title,
		none:       none.root,
		none_title: none.title,
		query:      String::new(),
	});
	show_matches(app);
}

/// Shows the search results matching the query and hides the rest
/// ([`filter`]), heading them with the query and their count; nothing to
/// do while they show this query already.
fn show_matches<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	let doc = p.doc;
	let Some(found) = p.found.as_mut().filter(|f| f.query != p.query) else {
		return;
	};
	found.query.clone_from(&p.query);
	let &mut Found { eyebrow, title, none, none_title, .. } = found;
	let query = p.query.clone();
	let ui = app.ui();
	let hits = filter(ui, doc, &terms(&query));
	ui.set_text(eyebrow, &stencil_i18n::tr!("prefs.search_count", count = hits));
	ui.set_text(title, &stencil_i18n::tr!("prefs.search_matches", query = query.as_str()));
	ui.set_text(none_title, &stencil_i18n::tr!("prefs.search_none", query = query.as_str()));
	ui.set_attr(none, "hidden", hits > 0);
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
		.map_or_default(|t| t.into_owned())
}

/// Hides what doesn't match `terms` in the search results in `doc` and
/// shows what does, whatever an earlier query hid: rows (and anything else
/// in a section) unless the section's title matches, sections left empty,
/// pages left empty. Returns the rows shown (a whole section counts its
/// rows, at least one).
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
				ui.set_attr(sec, "hidden", true);
				continue;
			};
			let whole = matches(&search_text(ui, sec), terms);
			let mut hits = 0;
			for item in ui.children(rows).to_vec() {
				let row = ui.has_class(item, "pf-row");
				let shown = whole || (row && matches(&search_text(ui, item), terms));
				ui.set_attr(item, "hidden", !shown);
				hits += usize::from(shown && row);
			}
			if whole {
				hits = hits.max(1);
			}
			// A footnote's paragraphs show with their rows, the note
			// with any of them.
			if let Some(note) = ui
				.children(sec)
				.iter()
				.copied()
				.find(|&n| ui.has_class(n, "pf-fn"))
			{
				let mut any = false;
				for para in ui.children(note).to_vec() {
					let shown = whole || matches(&search_text(ui, para), terms);
					ui.set_attr(para, "hidden", !shown);
					any |= shown;
				}
				ui.set_attr(note, "hidden", !any);
			}
			ui.set_attr(sec, "hidden", hits == 0);
			kept += hits;
		}
		ui.set_attr(part, "hidden", kept == 0);
		total += kept;
	}
	total
}

// ------------------------------------------------------------ persistence

/// Saves the settings at `place` now (with edits elsewhere still waiting)
/// and re-renders (discrete controls).
pub fn save<A: PrefsApp>(app: &mut A, place: A::Place) {
	if let Some(other) = app.prefs().pending.take().filter(|&other| other != place) {
		app.save_settings(other);
	}
	app.prefs().save_seq += 1;
	app.save_settings(place);
	app.render();
}

/// Saves the settings at `place` shortly after the last keystroke (text
/// fields); edits waiting elsewhere save at once.
pub fn save_soon<A: PrefsApp>(app: &mut A, place: A::Place) {
	if let Some(other) = app
		.prefs()
		.pending
		.replace(place)
		.filter(|&other| other != place)
	{
		app.save_settings(other);
	}
	let p = app.prefs();
	p.save_seq += 1;
	let seq = p.save_seq;
	app.ui().after(SAVE_DELAY_MS, move |app: &mut A| {
		if app.prefs().save_seq == seq && app.prefs().pending.is_some() {
			save(app, place);
		}
	});
}

/// Saves edits still waiting for their debounce.
pub fn flush<A: PrefsApp>(app: &mut A) {
	let p = app.prefs();
	if let Some(place) = p.pending.take() {
		p.save_seq += 1;
		app.save_settings(place);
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

/// Mounts a titled section, leaving its contents to the caller.
pub fn section_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId, title: &str) -> NodeId {
	let section = ui.create(Tag::Section);
	ui.add_class(section, "pf-sec");
	ui.append(parent, section);
	let heading = ui.create(Tag::H2);
	ui.add_class(heading, "pf-sec-t");
	ui.append_text(heading, title);
	ui.append(section, heading);
	section
}

/// Appends a section's row container.
pub fn section_rows<A: 'static>(ui: &mut Ui<A>, section: NodeId) -> NodeId {
	let rows = ui.create(Tag::Div);
	ui.add_class(rows, "pf-rows");
	ui.append(section, rows);
	rows
}

/// Appends an empty row, whose contents can be built with [`row_slots`].
pub fn row_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId) -> NodeId {
	let row = ui.create(Tag::Div);
	ui.add_class(row, "pf-row");
	ui.append(parent, row);
	row
}

/// Appends a row's label, title and control slots, returning them in that
/// order.
pub fn row_slots<A: 'static>(ui: &mut Ui<A>, row: NodeId) -> (NodeId, NodeId, NodeId) {
	let label = ui.create(Tag::Div);
	ui.add_class(label, "pf-lbl");
	ui.append(row, label);
	let title = ui.create(Tag::Div);
	ui.add_class(title, "t");
	ui.append(label, title);
	let control = ui.create(Tag::Div);
	ui.add_class(control, "pf-ctl");
	ui.append(row, control);
	(label, title, control)
}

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
/// control slot. The row is a keyboard stop (focusable, out of Tab order).
///
/// Stacked (a phone), the hint's first sentence is the row's subtitle and
/// the rest a footnote under its group, and a tap anywhere on a row
/// holding a switch flips it.
pub fn row<A: PrefsApp>(app: &mut A, sec: NodeId, label: &str, hint: &str) -> NodeId {
	let q = format!("{label} {hint}").to_lowercase();
	let stacked = app.prefs().stacked;
	// One line of help under the title (its first sentence, the full hint
	// the row's tooltip); the rest goes to the section's footnote.
	let (sub, rest) = split_hint(hint);
	let ui = app.ui();
	let r = ui!(ui, sec =>
		<div class="pf-row" data-q={q.clone()} tabindex="-1">
			<div class="pf-lbl">
				<div class="t">{label.to_owned()}</div>
				if !sub.is_empty() { <div class="h">{sub.to_owned()}</div> }
			</div>
			<div ref=ctl class="pf-ctl"/>
		</div>
	);
	if !rest.is_empty() {
		ui.set_attr(r.root, "title", hint.trim().to_owned());
		footnote(ui, sec, label, &q, rest);
	}
	if stacked {
		ui.on(r.root, EventKind::Click, tap_row::<A>);
	}
	r.ctl
}

/// A hint's first sentence and the rest (either may be empty): a row's
/// help line and its section's footnote.
fn split_hint(hint: &str) -> (&str, &str) {
	let hint = hint.trim();
	let bytes = hint.as_bytes();
	for (i, _) in hint.match_indices(". ") {
		// A sentence ends where the next one starts with a capital; not
		// after an initial or an abbreviation (`e.g. this`).
		let next = bytes.get(i + 2).copied().unwrap_or(b' ');
		let word = hint[..i].rsplit(' ').next().unwrap_or("");
		if next.is_ascii_uppercase() && word.len() > 2 && !word.contains('.') {
			return (&hint[..=i], hint[i + 2..].trim_start());
		}
	}
	(hint, "")
}

/// Adds `text` to the footnote under the rows `rows` (`.pf-fn`, made the
/// first time).
///
/// Each paragraph leads with its row's `label` (`.pf-fn-row`, `--t2`), so
/// it reads on its own, and carries the row's search text `q`: search shows
/// it with its row only ([`filter`]).
fn footnote<A: 'static>(ui: &mut Ui<A>, rows: NodeId, label: &str, q: &str, text: &str) {
	let Some(sec) = ui.parent(rows) else {
		return;
	};
	let note = match ui
		.children(sec)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "pf-fn"))
	{
		Some(note) => note,
		None => ui!(ui, sec => <div class="pf-fn"/>).root,
	};
	ui!(ui, note =>
		<p data-q={q.to_owned()}><span class="pf-fn-row">{label.to_owned()}</span>{format!(": {text}")}</p>
	);
}

/// A tap on a stacked row: off its controls, a row holding a switch flips
/// it; a tap that flipped one is felt ([`PrefsApp::feel`]).
fn tap_row<A: PrefsApp>(app: &mut A, ev: &mut Event) {
	let ui = app.ui();
	let row = ev.current;
	let Some(sw) = find(ui, row, "pf-sw") else {
		return;
	};
	if ui.has_class(row, "off") {
		return;
	}
	if within(ui, ev.target, sw) {
		app.feel(Feel::Tick);
		return;
	}
	if ui
		.closest(ev.target, "button,input,textarea,a,select")
		.is_some_and(|c| within(ui, c, row) && c != row)
	{
		return;
	}
	Ui::click(app, sw);
}

/// Slots for a preferences page's brand, search, close actions and overlay.
pub struct PageChrome {
	/// Branding icon slot.
	pub mark:   NodeId,
	/// Branding title slot.
	pub title:  NodeId,
	/// Compact close action.
	pub close:  NodeId,
	/// Search icon and query container.
	pub search: NodeId,
	/// Search query slot.
	pub query:  NodeId,
	/// Full-page close action.
	pub done:   NodeId,
	/// Overlay content slot.
	pub editor: NodeId,
}

/// Mounts optional page chrome around an existing page frame.
pub fn page_chrome<A: 'static>(ui: &mut Ui<A>, frame: &PageFrame) -> PageChrome {
	let mark = ui.create(Tag::Span);
	ui.add_class(mark, "pf-mark");
	ui.append(frame.brand, mark);
	let title = ui.create(Tag::Span);
	ui.add_class(title, "pf-brand-t");
	ui.append(frame.brand, title);
	let close = ui.create(Tag::Button);
	ui.add_class(close, "icon-btn");
	ui.add_class(close, "pf-close");
	ui.append(frame.brand, close);
	let search = ui.create(Tag::Div);
	ui.add_class(search, "pf-search");
	ui.insert_before(frame.nav, search, Some(frame.groups));
	let query = ui.create(Tag::Span);
	ui.add_class(query, "q");
	let top = ui.create(Tag::Div);
	ui.add_class(top, "pf-top");
	ui.append(frame.root, top);
	let done = ui.create(Tag::Button);
	for class in ["btn", "sm", "quiet"] {
		ui.add_class(done, class);
	}
	ui.append(top, done);
	let editor = ui.create(Tag::Div);
	ui.add_class(editor, "pf-editor");
	ui.append(frame.root, editor);
	PageChrome { mark, title, close, search, query, done, editor }
}

/// Mounts a document heading with optional lead text; `eyebrow` is the line
/// over the title (a search's match count), which a page leaves out.
pub fn page_heading<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	eyebrow: Option<&str>,
	title: &str,
	lead: Option<&str>,
	found: bool,
) -> NodeId {
	let head = ui.create(Tag::Header);
	ui.add_class(head, "pf-head");
	ui.toggle_class(head, "pf-found", found);
	ui.append(parent, head);
	if let Some(eyebrow) = eyebrow {
		let overline = ui.create(Tag::Div);
		ui.add_class(overline, "pf-eyebrow");
		ui.append_text(overline, eyebrow);
		ui.append(head, overline);
	}
	let heading = ui.create(Tag::H1);
	ui.add_class(heading, "pf-title");
	ui.append_text(heading, title);
	ui.append(head, heading);
	if let Some(lead) = lead {
		let paragraph = ui.create(Tag::P);
		ui.add_class(paragraph, "pf-lead");
		ui.append_text(paragraph, lead);
		ui.append(head, paragraph);
	}
	head
}

/// Mounts a result page heading and returns its button and content slot.
pub fn result_part<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	label: &str,
	icon: impl FnOnce(&mut Ui<A>, NodeId),
	trailing: impl FnOnce(&mut Ui<A>, NodeId),
) -> (NodeId, NodeId) {
	let section = ui.create(Tag::Section);
	ui.add_class(section, "pf-part");
	ui.append(parent, section);
	let heading = ui.create(Tag::Button);
	ui.add_class(heading, "pf-part-h");
	icon(ui, heading);
	let title = ui.create(Tag::Span);
	ui.add_class(title, "t");
	ui.append_text(title, label);
	ui.append(heading, title);
	trailing(ui, heading);
	ui.append(section, heading);
	let body = ui.create(Tag::Div);
	ui.add_class(body, "pf-part-b");
	ui.append(section, body);
	(heading, body)
}

/// Mounts a preferences empty state with a host-supplied icon.
pub fn empty_frame<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	title: &str,
	hint: &str,
	icon: impl FnOnce(&mut Ui<A>, NodeId),
) {
	let root = ui.create(Tag::Div);
	ui.add_class(root, "pf-none");
	ui.append(parent, root);
	let icon_slot = ui.create(Tag::Span);
	ui.add_class(icon_slot, "pf-none-ic");
	ui.append(root, icon_slot);
	icon(ui, icon_slot);
	for (class, text) in [("t", title), ("s", hint)] {
		let node = ui.create(Tag::Div);
		ui.add_class(node, class);
		ui.append_text(node, text);
		ui.append(root, node);
	}
}

/// Mounts a navigation group and returns its item slot.
pub fn nav_group<A: 'static>(ui: &mut Ui<A>, parent: NodeId, title: Option<&str>) -> NodeId {
	let group = ui.create(Tag::Div);
	ui.add_class(group, "nav-group");
	ui.add_class(group, "pf-group");
	ui.append(parent, group);
	if let Some(title) = title {
		let head = ui.create(Tag::Div);
		ui.add_class(head, "nav-head");
		ui.append_text(head, title);
		ui.append(group, head);
	}
	let items = ui.create(Tag::Div);
	ui.add_class(items, "pf-items");
	ui.append(group, items);
	items
}

/// Mounts a navigation item with a host-provided leading icon.
pub fn nav_item<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	label: &str,
	icon: impl FnOnce(&mut Ui<A>, NodeId),
) -> NodeId {
	let row = ui.create(Tag::Button);
	ui.add_class(row, "nav-row");
	icon(ui, row);
	let text = ui.create(Tag::Span);
	ui.add_class(text, "lbl");
	ui.append_text(text, label);
	ui.append(row, text);
	ui.append(parent, row);
	row
}

/// Appends the changed-count indicator to a navigation item.
pub fn nav_changed<A: 'static>(ui: &mut Ui<A>, row: NodeId, count: usize) {
	let meta = ui.create(Tag::Span);
	ui.add_class(meta, "meta");
	ui.add_class(meta, "pf-changed");
	ui.set_attr(meta, "title", stencil_i18n::tr!("prefs.changed_count", count = count));
	ui.append_text(meta, count.format_into(&mut std::fmt::NumBuffer::new()));
	ui.append(row, meta);
}

/// Auxiliary preferences content slot.
pub enum ContentSlot {
	/// A section preview.
	Preview,
	/// Content following the document.
	Extra,
}

/// Appends an auxiliary content slot.
pub fn content_slot<A: 'static>(ui: &mut Ui<A>, parent: NodeId, kind: ContentSlot) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, match kind {
		ContentSlot::Preview => "pf-preview",
		ContentSlot::Extra => "pf-extra",
	});
	ui.append(parent, node);
	node
}

/// Kind of additional text beneath a setting label.
pub enum RowHint {
	/// Ordinary descriptive text.
	Description,
	/// Warning text.
	Warning,
	/// Reason the setting is disabled.
	Disabled,
}

/// Appends a setting label's hint slot.
pub fn row_hint<A: 'static>(ui: &mut Ui<A>, label: NodeId, kind: RowHint) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "h");
	match kind {
		RowHint::Description => {},
		RowHint::Warning => ui.add_class(node, "pf-warn"),
		RowHint::Disabled => ui.add_class(node, "pf-why"),
	}
	ui.append(label, node);
	node
}

/// Adds a warning icon to a preference label.
pub fn row_warning<A: 'static>(
	ui: &mut Ui<A>,
	title: NodeId,
	icon: impl FnOnce(&mut Ui<A>, NodeId) -> NodeId,
) {
	let node = icon(ui, title);
	ui.add_class(node, "pf-warn-ic");
}

/// Mounts a setting action button for host wiring.
pub fn action_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId, label: &str) -> NodeId {
	let button = ui.create(Tag::Button);
	ui.add_class(button, "btn");
	ui.add_class(button, "sm");
	ui.append_text(button, label);
	ui.append(parent, button);
	button
}

/// Sets the display of a controlled text field outside editing mode.
pub fn text_value<A: 'static>(
	ui: &mut Ui<A>,
	field: NodeId,
	value: &str,
	placeholder: &str,
	secret: bool,
) {
	let text = ui.create(Tag::Span);
	if value.is_empty() {
		ui.add_class(text, "ph");
		ui.append_text(text, placeholder);
	} else if secret {
		ui.add_class(text, "v");
		ui.add_class(text, "secret");
		ui.append_text(text, "••••••••");
		ui.set_attr(field, "title", stencil_i18n::tr!("prefs.hidden"));
	} else {
		ui.add_class(text, "v");
		ui.append_text(text, value);
		ui.set_attr(field, "title", value.to_owned());
	}
	ui.append(field, text);
}

/// Marks a row as a shortcut preference.
pub fn key_row<A: 'static>(ui: &mut Ui<A>, row: NodeId) {
	ui.add_class(row, "pf-key");
}

/// Renders a controlled field's text around its caret.
pub fn caret_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId, before: &str, after: &str) {
	for (class, text) in [("pre", before), ("pf-caret", ""), ("post", after)] {
		let node = ui.create(Tag::Span);
		ui.add_class(node, class);
		if !text.is_empty() {
			ui.append_text(node, text);
		}
		ui.append(parent, node);
	}
}

/// Appends a search match to a label.
pub fn match_frame<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str) {
	let mark = ui.create(Tag::Mark);
	ui.add_class(mark, "pf-hit");
	ui.append_text(mark, text);
	ui.append(parent, mark);
}

/// An option in a controlled preferences choice.
pub struct ChoiceOption<'a> {
	/// The option's value.
	pub value:  &'a str,
	/// Visible label.
	pub label:  &'a str,
	/// Optional explanatory text.
	pub detail: Option<&'a str>,
}

/// A node in a controlled preferences choice that the host can wire.
pub enum ChoiceTarget<'a> {
	/// A segmented option.
	Segment(&'a str),
	/// The menu-opening button.
	Picker,
	/// An option in the open menu.
	Option(&'a str),
}

/// Icons used by a controlled preferences choice.
pub enum ChoiceIcon {
	/// Opens the options menu.
	Chevron,
	/// Indicates the selected option.
	Check,
}

/// Data for a segmented or menu preferences choice.
pub struct ChoiceData<'a> {
	/// Accessible label.
	pub label:     &'a str,
	/// Currently selected value.
	pub value:     &'a str,
	/// Available options.
	pub options:   &'a [ChoiceOption<'a>],
	/// Use segments instead of a menu.
	pub segmented: bool,
	/// The highlighted option while the menu is open.
	pub highlight: Option<&'a str>,
	/// Identifier values (a model, a size): tabular figures in the UI face.
	pub tabular:   bool,
}

/// Mounts a controlled choice with host-provided icon and action hooks.
pub fn choice_frame<'a, A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	data: ChoiceData<'a>,
	mut icon: impl FnMut(&mut Ui<A>, NodeId, ChoiceIcon),
	mut target: impl FnMut(&mut Ui<A>, NodeId, ChoiceTarget<'a>),
) {
	fn part<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, classes: &str) -> NodeId {
		let n = ui.create(tag);
		for class in classes.split_whitespace() {
			ui.add_class(n, class);
		}
		ui.append(parent, n);
		n
	}
	if data.segmented {
		let group = part(ui, parent, Tag::Div, "pf-seg");
		ui.set_attr(group, "role", "radiogroup");
		ui.set_attr(group, "aria-label", data.label.to_owned());
		for option in data.options {
			let button = part(ui, group, Tag::Button, "");
			let on = option.value == data.value;
			ui.toggle_class(button, "on", on);
			ui.set_attr(button, "role", "radio");
			ui.set_attr(button, "aria-checked", on.to_string());
			if let Some(detail) = option.detail {
				ui.set_attr(button, "title", detail.to_owned());
			}
			ui.append_text(button, option.label);
			target(ui, button, ChoiceTarget::Segment(option.value));
		}
		super::slide_thumb(ui, group);
		return;
	}
	let wrap = part(ui, parent, Tag::Div, "pf-pop");
	let button = part(ui, wrap, Tag::Button, "btn sm pf-pick");
	ui.toggle_class(button, "on", data.highlight.is_some());
	ui.set_attr(button, "aria-haspopup", "menu");
	ui.set_attr(button, "aria-expanded", data.highlight.is_some().to_string());
	let value = part(ui, button, Tag::Span, if data.tabular { "v num" } else { "v" });
	ui.append_text(
		value,
		data
			.options
			.iter()
			.find(|o| o.value == data.value)
			.map_or(data.value, |o| o.label),
	);
	icon(ui, button, ChoiceIcon::Chevron);
	target(ui, button, ChoiceTarget::Picker);
	let Some(highlight) = data.highlight else {
		return;
	};
	let menu = part(ui, wrap, Tag::Div, "pop pf-menu");
	ui.set_attr(menu, "role", "menu");
	for option in data.options {
		let item = part(ui, menu, Tag::Button, "mi");
		ui.toggle_class(item, "cur", option.value == data.value);
		ui.toggle_class(item, "sel", option.value == highlight);
		ui.toggle_class(item, "two", option.detail.is_some());
		ui.set_attr(item, "role", "menuitemradio");
		ui.set_attr(item, "aria-checked", (option.value == data.value).to_string());
		target(ui, item, ChoiceTarget::Option(option.value));
		let check = part(ui, item, Tag::Span, "pf-check");
		if option.value == data.value {
			icon(ui, check, ChoiceIcon::Check);
		}
		let label = part(ui, item, Tag::Span, "pf-ml");
		let title = part(ui, label, Tag::Span, if data.tabular { "t num" } else { "t" });
		ui.append_text(title, option.label);
		if let Some(detail) = option.detail {
			let description = part(ui, label, Tag::Span, "d");
			ui.append_text(description, detail);
		}
	}
}

/// Icons in a multi-choice preference.
pub enum MultiIcon {
	/// Selected option.
	Check,
	/// Reordering grip.
	Grip,
}

/// Mounts a controlled multi-choice list with icon and action hooks.
pub fn multi_frame<'a, A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	options: &[ChoiceOption<'a>],
	values: &[&str],
	highlight: Option<&str>,
	ordered: bool,
	mut icon: impl FnMut(&mut Ui<A>, NodeId, MultiIcon),
	mut target: impl FnMut(&mut Ui<A>, NodeId, &'a str),
) {
	fn part<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, classes: &str) -> NodeId {
		let node = ui.create(tag);
		for class in classes.split_whitespace() {
			ui.add_class(node, class);
		}
		ui.append(parent, node);
		node
	}
	if !ordered {
		let group = part(ui, parent, Tag::Div, "pf-chips");
		for option in options {
			let on = values.contains(&option.value);
			let button = part(ui, group, Tag::Button, "kit-chip pf-chip");
			ui.toggle_class(button, "on", on);
			ui.toggle_class(button, "sel", highlight == Some(option.value));
			ui.set_attr(button, "role", "checkbox");
			ui.set_attr(button, "aria-checked", on.to_string());
			target(ui, button, option.value);
			if let Some(detail) = option.detail {
				ui.set_attr(button, "title", detail.to_owned());
			}
			if on {
				icon(ui, button, MultiIcon::Check);
			}
			ui.append_text(button, option.label);
		}
		return;
	}
	let mut sorted: Vec<_> = values
		.iter()
		.filter_map(|value| options.iter().find(|option| option.value == *value))
		.collect();
	sorted.extend(
		options
			.iter()
			.filter(|option| !values.contains(&option.value)),
	);
	let list = part(ui, parent, Tag::Div, "pf-order");
	for (i, option) in sorted.iter().enumerate() {
		let on = values.contains(&option.value);
		let item = part(ui, list, Tag::Div, "pf-oi");
		ui.toggle_class(item, "on", on);
		ui.toggle_class(item, "sel", highlight == Some(option.value));
		ui.set_attr(item, "data-v", option.value.to_owned());
		let grip = part(ui, item, Tag::Span, "pf-grip");
		ui.set_attr(grip, "title", stencil_i18n::tr!("prefs.reorder"));
		icon(ui, grip, MultiIcon::Grip);
		let number = part(ui, item, Tag::Span, "n");
		ui.append_text(
			number,
			&if on {
				(i + 1).to_string()
			} else {
				"–".to_owned()
			},
		);
		let label = part(ui, item, Tag::Span, "pf-ml");
		let title = part(ui, label, Tag::Span, "t");
		ui.append_text(title, option.label);
		if let Some(detail) = option.detail {
			let description = part(ui, label, Tag::Span, "d");
			ui.append_text(description, detail);
		}
		let switch = switch_frame(ui, item, on, option.label);
		ui.add_class(switch, "sm");
		target(ui, switch, option.value);
	}
}

/// A stepper direction.
#[derive(Clone, Copy)]
pub enum StepDirection {
	/// Decrease the value.
	Decrease,
	/// Increase the value.
	Increase,
}

/// Mounts a stepper, delegating each button's icon and behavior to the host.
pub fn stepper_frame<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	label: &str,
	value: &str,
	mut button: impl FnMut(&mut Ui<A>, NodeId, StepDirection),
) {
	let stepper = ui.create(Tag::Div);
	ui.add_class(stepper, "pf-step");
	ui.append(parent, stepper);
	for direction in [StepDirection::Decrease, StepDirection::Increase] {
		let node = ui.create(Tag::Button);
		let name = match direction {
			StepDirection::Decrease => stencil_i18n::tr!("prefs.decrease", label = label),
			StepDirection::Increase => stencil_i18n::tr!("prefs.increase", label = label),
		};
		ui.set_attr(node, "aria-label", name.clone());
		ui.set_attr(node, "title", name);
		let first = matches!(direction, StepDirection::Decrease);
		button(ui, node, direction);
		ui.append(stepper, node);
		if first {
			let text = ui.create(Tag::Span);
			ui.add_class(text, "v");
			ui.append_text(text, value);
			ui.append(stepper, text);
		}
	}
}

/// Mounts a controlled text display; its children are a host-owned value slot.
pub fn text_frame<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	label: &str,
	tabular: bool,
	editing: bool,
) -> NodeId {
	let field = ui.create(Tag::Div);
	ui.add_class(field, "pf-in");
	ui.toggle_class(field, "num", tabular);
	ui.toggle_class(field, "editing", editing);
	ui.set_attr(field, "role", "textbox");
	ui.set_attr(field, "aria-label", label.to_owned());
	ui.append(parent, field);
	field
}

/// Appends a shortcut chord slot to a preference row.
pub fn chord_frame<A: 'static>(ui: &mut Ui<A>, row: NodeId, parent: NodeId) -> NodeId {
	ui.add_class(row, "pf-key");
	let chord = ui.create(Tag::Span);
	ui.add_class(chord, "pf-chord");
	ui.append(parent, chord);
	chord
}

/// Updates a preference row's changed marker and optional reset action.
pub fn changed_frame<A: 'static>(
	ui: &mut Ui<A>,
	row: NodeId,
	changed: bool,
	resettable: bool,
	default: &str,
	wire_reset: impl FnOnce(&mut Ui<A>, NodeId),
) {
	ui.toggle_class(row, "changed", changed);
	let dot = ui
		.children(row)
		.iter()
		.copied()
		.find(|&n| !ui.node(n).is_text() && ui.has_class(n, "pf-dot"));
	let slot = ui
		.children(row)
		.iter()
		.copied()
		.find(|&n| !ui.node(n).is_text() && ui.has_class(n, "pf-ctl"));
	let reset = slot
		.and_then(|s| ui.children(s).first().copied())
		.filter(|&n| ui.has_class(n, "pf-reset"));
	match (changed, dot) {
		(true, None) => {
			let dot = ui.create(Tag::Span);
			ui.add_class(dot, "pf-dot");
			let first = ui.children(row).first().copied();
			ui.insert_before(row, dot, first);
			let title = if default.is_empty() {
				stencil_i18n::tr!("prefs.changed")
			} else {
				Cow::Owned(stencil_i18n::tr!("prefs.changed_default", default = default))
			};
			ui.set_attr(dot, "title", title);
		},
		(false, Some(dot)) => ui.remove(dot),
		_ => {},
	}
	match (changed && resettable, reset, slot) {
		(true, None, Some(slot)) => {
			let reset = ui.create(Tag::Button);
			ui.add_class(reset, "pf-reset");
			ui.set_attr(reset, "title", stencil_i18n::tr!("prefs.reset_default"));
			ui.append_text(reset, &stencil_i18n::tr!("prefs.reset"));
			wire_reset(ui, reset);
			let first = ui.children(slot).first().copied();
			ui.insert_before(slot, reset, first);
		},
		(false, Some(reset), _) => ui.remove(reset),
		_ => {},
	}
}

/// Mounts a controlled switch; the host owns interaction and state updates.
pub fn switch_frame<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	checked: bool,
	label: &str,
) -> NodeId {
	let button = ui.create(Tag::Button);
	ui.add_class(button, "pf-sw");
	ui.toggle_class(button, "on", checked);
	ui.set_attr(button, "role", "switch");
	ui.set_attr(button, "aria-checked", checked.to_string());
	ui.set_attr(button, "aria-label", label.to_owned());
	let knob = ui.create(Tag::I);
	ui.add_class(knob, "knob");
	ui.append(button, knob);
	ui.append(parent, button);
	button
}

/// Puts a row's control under its label, full width (wide segmented
/// choices, galleries); `ctl` is the slot [`row`] returned.
pub fn stack<A: PrefsApp>(app: &mut A, ctl: NodeId) {
	let ui = app.ui();
	if let Some(row) = ui.parent(ctl) {
		ui.add_class(row, "stack");
	}
}

/// An editable preferences list. Row contents are supplied by the caller.
#[derive(Clone, Copy)]
pub struct EditableList {
	/// The list container.
	pub root: NodeId,
}

impl EditableList {
	/// Uses an existing container when its host owns the list semantics and
	/// rows.
	pub const fn in_slot(root: NodeId) -> Self {
		Self { root }
	}

	/// Mounts a list, showing `empty_text` when it has no rows.
	pub fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId, len: usize, empty_text: &str) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "pf-list");
		ui.append(parent, root);
		if len == 0 {
			empty(ui, root, empty_text);
		}
		Self { root }
	}

	/// Appends a row slot for arbitrary fields and actions.
	pub fn row<A: 'static>(self, ui: &mut Ui<A>, classes: &str) -> NodeId {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "pf-item");
		for class in classes.split_whitespace() {
			ui.add_class(row, class);
		}
		ui.append(self.root, row);
		row
	}

	/// Appends an icon action, including remove or reorder, with a host
	/// callback.
	pub fn action<A: 'static>(
		ui: &mut Ui<A>,
		row: NodeId,
		icon: impl IconSet,
		title: &str,
		label: &str,
		callback: impl Fn(&mut A) + 'static,
	) -> NodeId {
		let button = crate::IconButton::default()
			.icon(icon)
			.title(title)
			.label(label)
			.mount(ui, row);
		ui.on(button, EventKind::Click, move |app: &mut A, _| callback(app));
		button
	}

	/// Appends an add button to a caller-supplied slot.
	pub fn add<A: 'static>(
		ui: &mut Ui<A>,
		slot: NodeId,
		icon: impl IconSet,
		label: &str,
		callback: impl Fn(&mut A) + 'static,
	) -> NodeId {
		let button = crate::Button::default()
			.icon(Some(icon))
			.label(label)
			.sm(true)
			.mount(ui, slot);
		ui.on(button.root, EventKind::Click, move |app: &mut A, _| callback(app));
		button.root
	}
}

/// Mounts the compact empty message used in preferences lists.
pub fn empty<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str) -> NodeId {
	stencil_ui::Component::mount(
		crate::Empty::default()
			.size(crate::EmptySize::Inline)
			.body(text)
			.skin(super::EmptySkin { root: "pf-empty", ..Default::default() }),
		ui,
		parent,
	)
	.root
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
	let ctl = row(app, sec, label, hint);
	let place = app.place(ctl, &|s| set(s, !get(s)));
	let on = get(app.settings(place));
	let switch = crate::Switch::default()
		.checked(on)
		.aria_label(label.to_owned())
		.on_change(move |app: &mut A, on| {
			set(app.settings(place), *on);
			save(app, place);
		});
	stencil_ui::Component::mount(switch, app.ui(), ctl);
	ctl
}

/// How a stepper shows and bounds its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Steps {
	/// Smallest value.
	pub min:  i64,
	/// Largest value.
	pub max:  i64,
	/// Increment.
	pub step: i64,
	/// Unit after the number.
	pub unit: Cow<'static, str>,
	/// Shown instead of the minimum (`Off`).
	pub zero: Option<Cow<'static, str>>,
}

impl Steps {
	/// Bounds and increment for a stepper that shows only the number.
	pub const fn new(min: i64, max: i64, step: i64) -> Self {
		Self { min, max, step, unit: Cow::Borrowed(""), zero: None }
	}

	/// Appends `unit` to the number.
	pub fn unit(mut self, unit: impl Into<Cow<'static, str>>) -> Self {
		self.unit = unit.into();
		self
	}

	/// Shows `zero` instead of the minimum value.
	pub fn zero(mut self, zero: impl Into<Cow<'static, str>>) -> Self {
		self.zero = Some(zero.into());
		self
	}

	/// The label for `v`.
	pub fn label(&self, v: i64) -> String {
		match self.zero.as_deref() {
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
	let ctl = row(app, sec, label, hint);
	stepper_input(app, ctl, label, get, set, steps);
	ctl
}

/// A − value + control bound to a setting, under `parent`.
///
/// A row's own ([`stepper`]), or beside another control: a font's size
/// after its family's [`text_input`], drawn narrower. `label` names what its
/// buttons step; ← → step it while focus is on either.
pub fn stepper_input<A: PrefsApp>(
	app: &mut A,
	parent: NodeId,
	label: &str,
	get: Get<A, i64>,
	set: Set<A, i64>,
	steps: Steps,
) -> NodeId {
	let place = app.place(parent, &|s| {
		let v = get(s);
		set(
			s,
			if v < steps.max {
				v + steps.step.max(1)
			} else {
				v - steps.step.max(1)
			},
		);
	});
	let v = get(app.settings(place));
	let (less, more) = (
		stencil_i18n::tr!("prefs.decrease", label = label),
		stencil_i18n::tr!("prefs.increase", label = label),
	);
	let ui = app.ui();
	let r = ui!(ui, parent =>
		<div class="pf-step">
			<button ref=minus aria-label={less.clone()} title={less}><i:minus/></button>
			<span ref=value class="v">{steps.label(v)}</span>
			<button ref=plus aria-label={more.clone()} title={more}><i:plus/></button>
		</div>
	);
	let (minus, plus) = (r.minus, r.plus);
	ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
		if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
			return;
		}
		let button = match ev.key {
			Some(Key::Left) => minus,
			Some(Key::Right) => plus,
			_ => return,
		};
		ev.prevent();
		ev.stop();
		Ui::click(app, button);
	});
	let steps = Rc::new(steps);
	for (button, sign) in [(r.minus, -1), (r.plus, 1)] {
		let value = r.value;
		let steps = Rc::clone(&steps);
		ui.on(button, EventKind::Click, move |app: &mut A, _| {
			if std::mem::take(&mut app.prefs().held) {
				return;
			}
			let old = get(app.settings(place));
			let new = (old + sign * steps.step).clamp(steps.min, steps.max);
			if new == old {
				app.feel(Feel::Bound);
				return;
			}
			set(app.settings(place), new);
			app.ui().set_text(value, &steps.label(new));
			app.feel(Feel::Tick);
			save(app, place);
		});
	}
	if app.prefs().stacked {
		let ui = app.ui();
		for button in [r.minus, r.plus] {
			ui.on(button, EventKind::PointerDown, move |app: &mut A, _| hold(app, button));
			for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::PointerLeave] {
				ui.on(button, kind, |app: &mut A, _| {
					app.prefs().hold_seq += 1;
				});
			}
		}
		ui.add_class(r.value, "tap");
		ui.set_attr(r.value, "role", "button");
		ui.set_attr(r.value, "aria-label", stencil_i18n::tr!("prefs.type_value", label = label));
		let (root, value) = (r.root, r.value);
		ui.on(r.value, EventKind::Click, move |app: &mut A, _| {
			type_step(app, root, value, get, set, place, Rc::clone(&steps));
		});
	}
	r.root
}

/// How long a stepper's button is held before it repeats, and its first
/// repeat's interval (ms); each repeat comes a little sooner, down to
/// [`REPEAT_FASTEST_MS`].
const REPEAT_MS: f64 = 400.0;
/// The fastest a held stepper button repeats (ms between steps).
const REPEAT_FASTEST_MS: f64 = 60.0;

/// A press on a stacked stepper's `button`: held past [`REPEAT_MS`], it
/// steps again and again, faster as it goes, until it is let go (the click
/// its release makes is then no extra step).
fn hold<A: PrefsApp>(app: &mut A, button: NodeId) {
	let p = app.prefs();
	p.hold_seq += 1;
	p.held = false;
	let seq = p.hold_seq;
	fn tick<A: PrefsApp>(app: &mut A, button: NodeId, seq: u64, wait: f64) {
		app.ui().after(wait, move |app: &mut A| {
			if app.prefs().hold_seq != seq || !app.ui().contains(button) {
				return;
			}
			app.prefs().held = false;
			Ui::click(app, button);
			app.prefs().held = true;
			tick(app, button, seq, (wait * 0.8).max(REPEAT_FASTEST_MS));
		});
	}
	tick(app, button, seq, REPEAT_MS);
}

/// A tap on a stacked stepper's value (`value`, in `root`): it becomes a
/// number field (the number pad); ⏎ or leaving it sets what was typed,
/// clamped to the bounds and snapped to a step, Esc keeps the old value.
fn type_step<A: PrefsApp>(
	app: &mut A,
	root: NodeId,
	value: NodeId,
	get: Get<A, i64>,
	set: Set<A, i64>,
	place: A::Place,
	steps: Rc<Steps>,
) {
	let now = get(app.settings(place));
	let ui = app.ui();
	if find(ui, root, "pf-step-in").is_some() {
		return;
	}
	let named = ui
		.attr(value, "aria-label")
		.and_then(|v| v.text().map(|t| t.into_owned()))
		.unwrap_or_default();
	let input = ui!(ui, root =>
		<input class="pf-step-in" inputmode="numeric" autocomplete="off" spellcheck="false"
			aria-label={named}/>
	)
	.root;
	ui.insert_before(root, input, Some(value));
	ui.set_attr(value, "hidden", true);
	ui.set_input_value(input, &now.to_string());
	ui.focus(input);
	ui.select_input_range(input, 0, now.to_string().len());
	let done = move |app: &mut A, keep: bool| {
		let ui = app.ui();
		if !ui.contains(input) {
			return;
		}
		let typed = ui.input_value(input).trim().to_owned();
		ui.remove(input);
		ui.remove_attr(value, "hidden");
		if keep {
			return;
		}
		let Some(new) = typed_step(&typed, &steps) else {
			return;
		};
		let old = get(app.settings(place));
		if new != old {
			set(app.settings(place), new);
			app.ui().set_text(value, &steps.label(new));
			app.feel(Feel::Tick);
			save(app, place);
		}
	};
	let ui = app.ui();
	let done_on_key = done.clone();
	ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
		let keep = match ev.key {
			Some(Key::Enter) => false,
			Some(Key::Escape) => true,
			_ => return,
		};
		ev.prevent();
		ev.stop();
		done_on_key(app, keep);
	});
	ui.on(input, EventKind::Blur, move |app: &mut A, _| done(app, false));
}

/// What a stepper typed `typed` takes: the number in it clamped to the
/// bounds and snapped to the nearest step from the minimum; `None` when it
/// holds no number.
fn typed_step(typed: &str, steps: &Steps) -> Option<i64> {
	let digits: String = typed
		.chars()
		.enumerate()
		.filter(|&(i, c)| c.is_ascii_digit() || (i == 0 && c == '-'))
		.map(|(_, c)| c)
		.collect();
	let n: i64 = digits.parse().ok()?;
	let step = steps.step.max(1);
	let snapped = steps.min + ((n - steps.min) as f64 / step as f64).round() as i64 * step;
	Some(snapped.clamp(steps.min, steps.max))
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
	text_row(app, sec, label, hint, placeholder, get, set, None)
}

/// A font family row: a [`text`] row picking among the families there are
/// ([`FontPicker`]); returns its control slot.
///
/// Saved shortly after typing or a pick. Stacked, its editor suggests the
/// families. A size stepper goes beside the field.
pub fn font<A: PrefsApp>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	placeholder: &str,
	picker: FontPicker,
	get: Get<A, String>,
	set: Set<A, String>,
) -> NodeId {
	text_row(app, sec, label, hint, placeholder, get, set, Some(picker))
}

/// A text row ([`text`]), picking fonts with `fonts` ([`font`]).
fn text_row<A: PrefsApp>(
	app: &mut A,
	sec: NodeId,
	label: &str,
	hint: &str,
	placeholder: &str,
	get: Get<A, String>,
	set: Set<A, String>,
	fonts: Option<FontPicker>,
) -> NodeId {
	let ctl = row(app, sec, label, hint);
	if app.prefs().stacked {
		link_row(app, ctl, label, placeholder, get, set, fonts);
		return ctl;
	}
	if app.prefs().form == Form::Sheet && !app.prefs().wide() {
		stack(app, ctl);
	}
	let input = text_input(app, ctl, placeholder, get, set);
	let ui = app.ui();
	ui.set_attr(input, "aria-label", label.to_owned());
	if let Some(picker) = fonts {
		// The chevron lies over the field's end (`prefs.css`).
		ui.add_class(input, "pf-font");
		let drop = ui!(ui, ctl => <button class="fld-drop pf-font-drop"/>).root;
		super::decorative_glyph(ui, |g| g.chev, drop);
		picker.attach(ui, input, Some(drop));
	}
	ctl
}

/// A stacked text row: its value (a path's folders dim, its leaf
/// strong; the placeholder dim while empty) and a chevron; a tap anywhere
/// on it pushes its editor ([`editor`]).
fn link_row<A: PrefsApp>(
	app: &mut A,
	ctl: NodeId,
	label: &str,
	placeholder: &str,
	get: Get<A, String>,
	set: Set<A, String>,
	fonts: Option<FontPicker>,
) {
	let place = app.place(ctl, &|s| set(s, format!("{}\u{1}", get(s))));
	let value = get(app.settings(place));
	let (dir, leaf) = if value.is_empty() {
		("", placeholder)
	} else {
		value
			.rfind('/')
			.filter(|&i| i + 1 < value.len())
			.map_or(("", value.as_str()), |i| value.split_at(i + 1))
	};
	let ui = app.ui();
	ui!(ui, ctl =>
		<span class="pf-val" class:empty={value.is_empty()} title={value.clone()}>
			<span class="dim">{dir.to_owned()}</span>{leaf.to_owned()}
		</span>
	);
	ui!(ui, ctl => <span class="pf-chev" aria-hidden="true"><i:chev-r/></span>);
	let Some(row) = ui.parent(ctl) else {
		return;
	};
	ui.add_class(row, "pf-link");
	ui.set_attr(row, "role", "button");
	ui.set_attr(
		row,
		"aria-label",
		stencil_i18n::tr!(
			"prefs.label_value",
			label = label,
			value = if value.is_empty() {
				placeholder
			} else {
				&value
			}
		),
	);
	let (label, placeholder) = (label.to_owned(), placeholder.to_owned());
	ui.on(row, EventKind::Click, move |app: &mut A, _| {
		app.prefs().edit = Some(Editor {
			label: label.clone(),
			placeholder: placeholder.clone(),
			get,
			set,
			place,
			list: NodeId::default(),
			fonts,
		});
		app.render();
	});
}

/// Builds a stacked sheet's editor: the field, focused (the software
/// keyboard comes up), and under it what the app suggests
/// ([`PrefsApp::suggest`]) for what it holds; picking one sets it and goes
/// back to the page.
fn editor<A: PrefsApp>(app: &mut A) {
	let Some((label, placeholder, get, set, place)) = app
		.prefs()
		.edit
		.as_ref()
		.map(|e| (e.label.clone(), e.placeholder.clone(), e.get, e.set, e.place))
	else {
		return;
	};
	let value = get(app.settings(place));
	let doc = app.prefs().doc;
	let ui = app.ui();
	let r = ui!(ui, doc =>
		<section class="pf-sec pf-edit">
			<div class="pf-rows">
				<div class="pf-row stack">
					<input ref=input class="pf-in" placeholder={placeholder} autocomplete="off"
						spellcheck="false" aria-label={label.clone()}
						on:input={move |app: &mut A, ev: &mut Event| {
							let v = app.ui().input_value(ev.current).to_owned();
							set(app.settings(place), v.clone());
							save_soon(app, place);
							suggestions(app, &v);
						}}
						on:keydown={|app: &mut A, ev: &mut Event| {
							if ev.key == Some(Key::Enter) {
								ev.prevent();
								ev.stop();
								back(app);
							}
						}}/>
				</div>
			</div>
			<h2 class="pf-sec-t">{stencil_i18n::tr!("prefs.suggestions")}</h2>
			<div ref=list class="pf-rows pf-sugg" role="listbox" aria-label={stencil_i18n::tr!("prefs.suggestions_for", label = label.as_str())}/>
		</section>
	);
	ui.set_input_value(r.input, &value);
	if let Some(e) = app.prefs().edit.as_mut() {
		e.list = r.list;
	}
	suggestions(app, &value);
	let ui = app.ui();
	ui.focus(r.input);
	let end = ui.input_value(r.input).len();
	ui.select_input_range(r.input, end, end);
}

/// Fills the editor's suggestions for `value` (hidden with their heading
/// when there are none): each what picking it sets, the family it names
/// (drawn in) when it picks a font.
fn suggestions<A: PrefsApp>(app: &mut A, value: &str) {
	let Some((label, list, set, place, fonts)) = app
		.prefs()
		.edit
		.as_ref()
		.map(|e| (e.label.clone(), e.list, e.set, e.place, e.fonts))
	else {
		return;
	};
	let found: Vec<(String, Option<FamilyInfo>)> = match fonts {
		Some(picker) => picker
			.suggest(&app.ui().fonts, value, value.len())
			.into_iter()
			.map(|(family, picked)| (picked, Some(family)))
			.collect(),
		None => app
			.suggest(&label, value)
			.into_iter()
			.map(|s| (s, None))
			.collect(),
	};
	let ui = app.ui();
	ui.clear_children(list);
	let head = ui.parent(list).and_then(|sec| {
		ui.children(sec)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "pf-sec-t"))
	});
	if let Some(head) = head {
		ui.set_attr(head, "hidden", found.is_empty());
	}
	ui.set_attr(list, "hidden", found.is_empty());
	for (s, family) in found {
		let on = s == value;
		let picked = s.clone();
		let r = ui!(ui, list =>
			<button class="pf-row pf-pick-s" role="option" aria-selected={on.to_string()}
				on:click={move |app: &mut A, _| {
					set(app.settings(place), picked.clone());
					app.feel(Feel::Tick);
					save(app, place);
					back(app);
				}}>
				<span ref=text>{family.as_ref().map_or(s, |f| f.name.clone())}</span>
				if on { <span class="pf-chk" aria-hidden="true"><i:check/></span> }
			</button>
		);
		if let Some(family) = family.filter(|f| !f.symbol) {
			super::font::set_family(ui, r.text, &family.name);
		}
	}
}

/// A text input bound to a setting, under `parent`.
pub fn text_input<A: PrefsApp>(
	app: &mut A,
	parent: NodeId,
	placeholder: &str,
	get: Get<A, String>,
	set: Set<A, String>,
) -> NodeId {
	let place = app.place(parent, &|s| set(s, format!("{}\u{1}", get(s))));
	let value = get(app.settings(place));
	let ui = app.ui();
	let input = ui!(ui, parent =>
		<input class="pf-in" dir="auto" placeholder={placeholder.to_owned()} autocomplete="off" spellcheck="false"
			on:input={move |app: &mut A, ev: &mut Event| {
				let v = app.ui().input_value(ev.current).to_owned();
				set(app.settings(place), v);
				save_soon(app, place);
			}}/>
	)
	.root;
	ui.set_input_value(input, &value);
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
	let ctl = row(app, sec, label, hint);
	let other = |current: T| options.iter().map(|&(v, _)| v).find(|&v| v != current);
	let place = app.place(ctl, &|s| {
		if let Some(v) = other(get(s)) {
			set(s, v);
		}
	});
	let current = get(app.settings(place));
	if app.prefs().stacked {
		let long = options
			.iter()
			.map(|(_, n)| n.chars().count())
			.sum::<usize>()
			> SEGMENT_CHARS;
		if options.len() > SEGMENTS || long {
			menu_row(app, ctl, label, options, place, current, set);
			return ctl;
		}
		// A few short choices: a full-width segment under the label.
		stack(app, ctl);
	}
	let ui = app.ui();
	let seg =
		ui!(ui, ctl => <div class="pf-seg" role="radiogroup" aria-label={label.to_owned()}/>).root;
	for &(value, name) in options {
		let on = value == current;
		ui!(ui, seg =>
			<button class:on={on} role="radio" aria-checked={on.to_string()}
				on:click={move |app: &mut A, ev: &mut Event| {
					let ui = app.ui();
					let was = ui.has_class(ev.current, "on");
					if let Some(seg) = ui.closest(ev.current, ".pf-seg") {
						for b in ui.children(seg).to_vec() {
							if ui.has_class(b, "mthumb") {
								continue;
							}
							ui.toggle_class(b, "on", b == ev.current);
							ui.set_attr(b, "aria-checked", (b == ev.current).to_string());
						}
						super::slide_thumb(ui, seg);
					}
					if !was {
						app.feel(Feel::Tick);
					}
					set(app.settings(place), value);
					save(app, place);
				}}>{name.to_owned()}</button>
		);
	}
	super::slide_thumb(ui, seg);
	focus::roving(ui, seg, Axis::Row);
	ctl
}

/// The most choices a stacked segmented row shows as a segment; more
/// become a menu ([`menu_row`]).
const SEGMENTS: usize = 3;
/// The most characters a stacked segment's labels add up to; longer ones
/// become a menu, whose lines have room for them.
const SEGMENT_CHARS: usize = 30;

/// A stacked row with many choices: the current one and a chevron at its
/// end; a tap opens a menu of them under it, checked on the current.
fn menu_row<A: PrefsApp, T: Copy + PartialEq + 'static>(
	app: &mut A,
	ctl: NodeId,
	label: &str,
	options: &[(T, &str)],
	place: A::Place,
	current: T,
	set: Set<A, T>,
) {
	let name = options
		.iter()
		.find(|(v, _)| *v == current)
		.map_or("", |(_, n)| *n);
	let choices: Vec<(T, String)> = options.iter().map(|&(v, n)| (v, n.to_owned())).collect();
	let ui = app.ui();
	let r = ui!(ui, ctl =>
		<button class="pf-pick" aria-haspopup="menu" aria-label={stencil_i18n::tr!("prefs.label_value", label = label, value = name)}>
			<span ref=value class="v">{name.to_owned()}</span><i:chev/>
		</button>
	);
	let (button, value) = (r.root, r.value);
	if let Some(row) = ui.parent(ctl) {
		ui.add_class(row, "pf-link");
	}
	let label = label.to_owned();
	ui.on(button, EventKind::Click, move |app: &mut A, _| {
		let now = get_choice(app, button, &choices, current);
		let items = choices.iter().map(|(v, n)| {
			let (v, n) = (*v, n.clone());
			let label = label.clone();
			crate::MenuItem::new(n.clone())
				.radio(v == now)
				.on_click(move |app: &mut A| {
					let ui = app.ui();
					ui.set_text(value, &n);
					let title = stencil_i18n::tr!(
						"prefs.label_value",
						label = label.as_str(),
						value = n.as_str(),
					);
					ui.set_attr(button, "aria-label", title);
					ui.set_attr(button, "data-v", n.clone());
					app.feel(Feel::Tick);
					set(app.settings(place), v);
					save(app, place);
				})
		});
		crate::Menu::default()
			.class("pf-menu")
			.items(items)
			.open_below(app.ui(), button);
	});
}

/// The choice a [`menu_row`]'s button shows now (`current` until one was
/// picked).
fn get_choice<A: HasUi + 'static, T: Copy>(
	app: &mut A,
	button: NodeId,
	choices: &[(T, String)],
	current: T,
) -> T {
	let shown = app
		.ui()
		.attr(button, "data-v")
		.and_then(|v| v.text().map(|t| t.into_owned()));
	shown
		.and_then(|s| choices.iter().find(|(_, n)| *n == s).map(|(v, _)| *v))
		.unwrap_or(current)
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
	/// listening. A modifier pressed and released alone arrives as its tap:
	/// its key with no modifier held ([`Shortcut::recorded`]); its press
	/// alone and a bare Esc (which cancels) never arrive.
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
	let recorder = stencil_i18n::tr!("prefs.add_shortcut_for", label = label);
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
			let dot = ui!(ui, row => <span class="pf-dot" title={stencil_i18n::tr!("prefs.shortcuts_changed")}/>).root;
			let first = ui.children(row).first().copied();
			ui.insert_before(row, dot, first);
			let (key, back) = (key.clone(), recorder.clone());
			ui!(ui, ctl =>
				<button class="pf-reset" title={stencil_i18n::tr!("prefs.shortcuts_restore")}
					aria-label={stencil_i18n::tr!("prefs.shortcuts_restore_for", label = label)}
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
			<button class="pf-chord-x" title={stencil_i18n::tr!("prefs.remove_shortcut", name = name.as_str())}
				aria-label={stencil_i18n::tr!("prefs.remove_shortcut_from", name = name.as_str(), label = label)}
				on:click={move |app: &mut A, _| {
					remove(app, &key, i);
					edited(app, &back);
				}}><i:x/></button>
		);
	}
	let up = key.clone();
	ui!(ui, ctl =>
		<button class="pf-add" title={stencil_i18n::tr!("prefs.add_shortcut")} aria-label={recorder}
			on:click={|app: &mut A, ev: &mut Event| {
				// Space and ↵ recorded in a sequence also activate the button.
				if !app.ui().has_class(ev.current, "rec") {
					record(app, ev.current, true);
				}
			}}
			on:blur={|app: &mut A, ev: &mut Event| record(app, ev.current, false)}
			on:keydown={move |app: &mut A, ev: &mut Event| recorded(app, ev, &key, add, then)}
			on:keyup={move |app: &mut A, ev: &mut Event| released(app, ev, &up, add, then)}>
			<i:plus/><span class="pf-rec">{stencil_i18n::tr!("prefs.shortcut_prompt")}</span>
		</button>
	);
	ctl
}

/// Starts (focusing it) or stops shortcut recorder `node` listening; either
/// drops the chords of a sequence it had so far.
fn record<A: PrefsApp>(app: &mut A, node: NodeId, on: bool) {
	let p = app.prefs();
	p.chords.clear();
	p.tap = None;
	p.chord_seq += 1;
	let ui = app.ui();
	if !ui.contains(node) {
		return;
	}
	ui.toggle_class(node, "rec", on);
	ui.remove_class(node, "bad");
	if let Some(&text) = ui.children(node).last() {
		ui.set_text(text, &stencil_i18n::tr!("prefs.shortcut_prompt"));
	}
	if on {
		ui.focus(node);
	}
}

/// A key pressed on a shortcut recorder: while it listens, every key is
/// its own; Esc alone stops it, a modifier waits for the key (or, pressed
/// alone, for its release: a tap), any other chord is [`taken`].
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
	app.prefs().tap = press.lone_modifier().map(|_| press.clone());
	if press.key.modifier().is_some() {
		return;
	}
	let m = press.mods;
	let bare = !(m.secondary || m.alt || m.shift || m.primary);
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
	taken(app, node, key, add, then, press);
}

/// A key released on a shortcut recorder: the modifier pressed alone, going
/// up alone, is a tap, [`taken`] as its key with no modifier held.
fn released<A: PrefsApp, K: Clone + 'static>(
	app: &mut A,
	ev: &mut Event,
	key: &K,
	add: fn(&mut A, &K, &[KeyPress]) -> Result<(), String>,
	then: Option<fn(&KeyPress) -> String>,
) {
	let node = ev.current;
	let (Some(up), Some(down)) = (ev.key_press(), app.prefs().tap.take()) else {
		return;
	};
	if !app.ui().has_class(node, "rec") || up.key != down.key || up.lone_modifier().is_none() {
		return;
	}
	ev.prevent();
	ev.stop();
	let tap = KeyPress { mods: Modifiers::default(), ..up };
	taken(app, node, key, add, then, tap);
}

/// A chord recorder `node` recorded: goes to [`KeyEdit::add`] at once or,
/// recording sequences ([`KeyEdit::then`]), with the chords after it once
/// [`THEN_MS`] pass without another or ↵ is pressed.
fn taken<A: PrefsApp, K: Clone + 'static>(
	app: &mut A,
	node: NodeId,
	key: &K,
	add: fn(&mut A, &K, &[KeyPress]) -> Result<(), String>,
	then: Option<fn(&KeyPress) -> String>,
	press: KeyPress,
) {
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
	save(app, A::OWN);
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

	use super::{Steps, filter, matches, split_hint, terms, typed_step};

	#[test]
	fn a_stacked_hint_keeps_its_first_sentence_and_footnotes_the_rest() {
		assert_eq!(
			split_hint("Splits always start here. Empty runs your login shell (zsh)."),
			("Splits always start here.", "Empty runs your login shell (zsh).")
		);
		assert_eq!(split_hint("One sentence only."), ("One sentence only.", ""));
		// Not after an abbreviation or before a lowercase word.
		assert_eq!(split_hint("Use e.g. Vim. then more"), ("Use e.g. Vim. then more", ""));
		assert_eq!(split_hint(""), ("", ""));
	}

	#[test]
	fn a_typed_step_is_clamped_and_snapped() {
		let steps = Steps::new(100, 5000, 100).unit("ms");
		assert_eq!(typed_step("1240", &steps), Some(1200));
		assert_eq!(typed_step("1250 ms", &steps), Some(1300));
		assert_eq!(typed_step("9", &steps), Some(100));
		assert_eq!(typed_step("99999", &steps), Some(5000));
		assert_eq!(typed_step("-5", &steps), Some(100));
		assert_eq!(typed_step("ms", &steps), None);
	}

	#[test]
	fn stepper_labels_name_the_minimum() {
		let steps = Steps::new(0, 60, 1).unit("min").zero("Off");
		assert_eq!(steps.label(0), "Off");
		assert_eq!(steps.label(5), "5 min");
		assert_eq!(Steps::new(8, 24, 1).label(8), "8");

		let localized = Steps::new(0, 60, 1)
			.unit(String::from("分"))
			.zero(String::from("オフ"));
		assert_eq!(localized.label(0), "オフ");
		assert_eq!(localized.label(5), "5 分");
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

	/// The `data-q` of every row under `node` no `hidden` hides.
	fn shown(ui: &Ui<()>, node: stencil_ui::NodeId) -> Vec<String> {
		if ui.attr(node, "hidden").is_some() {
			return Vec::new();
		}
		if ui.has_class(node, "pf-row") {
			return vec![super::search_text(ui, node)];
		}
		ui.children(node)
			.iter()
			.flat_map(|&n| shown(ui, n))
			.collect()
	}

	#[test]
	fn search_shows_matching_rows_whole_matching_sections_and_hides_empty_pages() {
		let mut ui = Ui::<()>::new();
		let doc = ui.body();
		page(&mut ui, doc, &[
			("Theme", &["Appearance system light dark"][..]),
			("Interface", &["Layout", "Tab orientation"][..]),
		]);
		page(&mut ui, doc, &[("Shell", &["Agent command"][..])]);
		let shell = ui.children(doc)[1];
		assert_eq!(filter(&mut ui, doc, &terms("tab")), 1);
		assert_eq!(shown(&ui, doc), ["tab orientation"]);
		assert!(ui.attr(shell, "hidden").is_some(), "the page without hits hides");
		assert_eq!(filter(&mut ui, doc, &terms("interface")), 2, "a whole section counts its rows");
		assert_eq!(
			shown(&ui, doc),
			["layout", "tab orientation"],
			"a matching section shows whole, rows the last query hid too"
		);
		assert_eq!(filter(&mut ui, doc, &terms("nothing here")), 0);
		assert!(shown(&ui, doc).is_empty());
		assert_eq!(filter(&mut ui, doc, &terms("a")), 4, "a broader query shows what was hidden");
		assert_eq!(shown(&ui, doc), [
			"appearance system light dark",
			"layout",
			"tab orientation",
			"agent command"
		]);
	}

	/// The keyboard model (module docs) on a sheet with two pages.
	mod keys {
		use std::borrow::Cow;

		use stencil_i18n::{Locale, active_locale, pseudo_localize, with_locale};
		use stencil_icons::Icon;
		use stencil_ui::{HasUi, InputEvent, Key, Modifiers, NodeId, Ui};

		use super::super::{
			Form, Group, Options, Page, Prefs, PrefsApp, back, find, list, mount, section, segmented,
			set_query, set_stacked, set_wide, show, switch,
		};

		#[derive(Clone, Copy, Debug, PartialEq, Eq)]
		enum P {
			One,
			Two,
		}

		fn fixture(text: &'static str) -> Cow<'static, str> {
			if active_locale() == Locale::EN_XA {
				pseudo_localize(text, false).into()
			} else {
				text.into()
			}
		}

		impl Page for P {
			type Icon = Icon;

			fn title(self) -> Cow<'static, str> {
				match self {
					Self::One => fixture("One"),
					Self::Two => fixture("Two"),
				}
			}

			fn icon(self) -> Icon {
				Icon::Check
			}

			fn headline(self) -> Cow<'static, str> {
				self.title()
			}

			fn lead(self) -> Cow<'static, str> {
				fixture("Lead copy")
			}
		}

		#[derive(Default)]
		struct Settings {
			wrap:  bool,
			mode:  u8,
			extra: bool,
		}

		struct App {
			ui:       Ui<Self>,
			prefs:    Prefs<Self>,
			settings: Settings,
			/// Something building page Two opens that the key reads (a
			/// repository a page shows).
			opened:   bool,
		}

		impl HasUi for App {
			fn ui(&mut self) -> &mut Ui<Self> {
				&mut self.ui
			}
		}

		impl PrefsApp for App {
			type Key = (bool, bool);
			type Page = P;
			type Place = ();
			type Settings = Settings;

			const OWN: () = ();

			fn prefs(&mut self) -> &mut Prefs<Self> {
				&mut self.prefs
			}

			fn settings(&mut self, (): ()) -> &mut Settings {
				&mut self.settings
			}

			fn save_settings(&mut self, (): ()) {}

			fn place(&mut self, _: NodeId, _: &dyn Fn(&mut Settings)) {}

			fn render(&mut self) {
				super::super::sync(self);
				self.ui.update(0.0);
			}

			// Turning Wrap on adds a row: the page rebuilds.
			fn key(&self) -> (bool, bool) {
				(self.settings.wrap, self.opened)
			}

			fn groups(&self) -> Vec<Group<P>> {
				vec![Group::new(fixture("App"), vec![P::One, P::Two])]
			}

			fn build(&mut self, page: P) {
				let sec = section(self, "Text");
				if page == P::Two {
					self.opened = true;
					switch(self, sec, "Extra", "", |s| s.extra, |s, v| s.extra = v);
					// Sections enough to reach far past the view.
					for i in 0..40 {
						let sec = section(self, &format!("Block {i}"));
						let label = format!("Row {i}");
						switch(self, sec, &label, "", |s| s.extra, |s, v| s.extra = v);
					}
					return;
				}
				if self.settings.wrap {
					switch(self, sec, "Margin", "", |s| s.extra, |s, v| s.extra = v);
				}
				switch(self, sec, &fixture("Wrap"), "", |s| s.wrap, |s, v| s.wrap = v);
				let modes = [(0, "A"), (1, "B"), (2, "C")];
				segmented(self, sec, "Mode", "", &modes, |s| s.mode, |s, v| s.mode = v);
			}
		}

		fn press(app: &mut App, key: Key, mods: Modifiers) {
			let event = InputEvent::KeyDown { key, mods, repeat: false, physical: Default::default() };
			Ui::handle_input(app, event);
			app.ui.update(0.0);
		}

		fn key(app: &mut App, key: Key) {
			press(app, key, Modifiers::default());
		}

		/// The focused element's `data-q` (a row's label), else its tag.
		fn at(app: &App) -> String {
			let f = app.ui.focused().expect("focus stays in the page");
			app.ui
				.attr(f, "data-q")
				.and_then(|v| v.text().map(|t| t.trim().to_owned()))
				.unwrap_or_else(|| format!("{:?}", app.ui.node(f).tag()))
		}

		fn open() -> (App, NodeId) {
			let mut app = App {
				ui:       Ui::new(),
				prefs:    Prefs::default(),
				settings: Settings::default(),
				opened:   false,
			};
			crate::install(&mut app.ui, &[&crate::testing::GEIST]);
			app.ui.set_viewport(500.0, 700.0, 1.0);
			let body = app.ui.body();
			let outside = app.ui.create(stencil_ui::Tag::Button);
			app.ui.append(body, outside);
			let opts = Options { title: "Settings".into(), search: true, form: Form::Sheet };
			mount(&mut app, body, opts);
			let root = app.prefs.root();
			app.ui.set_style(root, "position:absolute;inset:0");
			show(&mut app, P::One);
			assert!(super::super::focus_search(&mut app));
			(app, outside)
		}

		#[test]
		fn changing_locale_rebuilds_preferences_and_the_search_index() {
			let (mut app, _) = with_locale(Locale::EN, open);
			let doc = app.prefs.doc();
			let groups = app.prefs.groups;
			let search = app.prefs.search.expect("a search field");
			let row = find(&app.ui, doc, "pf-row").expect("the Wrap row");

			with_locale(Locale::EN_XA, || {
				app.render();
				assert!(!app.ui.contains(row));
				for (root, class, text) in [
					(groups, "nav-head", "App"),
					(groups, "lbl", "One"),
					(doc, "pf-title", "One"),
					(doc, "pf-lead", "Lead copy"),
					(doc, "pf-row", "Wrap"),
				] {
					let node = find(&app.ui, root, class).expect("translated content");
					assert!(app.ui.text_content(node).contains(fixture(text).as_ref()));
				}
				let placeholder = app
					.ui
					.attr(search, "placeholder")
					.and_then(|attr| attr.text());
				assert_eq!(placeholder, Some(stencil_i18n::tr!("prefs.search")));

				set_query(&mut app, &fixture("Wrap"));
				let none = find(&app.ui, doc, "pf-none").expect("an empty state");
				assert!(app.ui.attr(none, "hidden").is_some());
			});
			with_locale(Locale::EN, || {
				app.render();
				let none = find(&app.ui, doc, "pf-none").expect("a rebuilt empty state");
				assert!(app.ui.attr(none, "hidden").is_none());
			});
		}

		#[test]
		fn reopening_settings_cancels_only_the_old_exit() {
			let (mut app, _) = open();
			let root = app.prefs.root();
			app.ui.add_sheet("exit", ".pf.sheet { --leave: 630ms }");
			app.ui.update(0.0);
			super::super::close(&mut app);
			assert!(app.ui.attr(root, "inert").is_some());

			app.ui.update(250.0);
			show(&mut app, P::One);
			assert!(app.ui.attr(root, "inert").is_none());
			app.ui.update(300.0);
			super::super::close(&mut app);
			app.ui.update(650.0);
			stencil_ui::run_callbacks(&mut app);
			assert!(app.ui.has_class(root, "leaving"), "the first exit cannot hide the second");

			app.ui.update(940.0);
			stencil_ui::run_callbacks(&mut app);
			assert!(!app.ui.has_class(root, "leaving"));
			assert!(app.ui.attr(root, "inert").is_none());
		}

		#[test]
		fn arrows_walk_rows_enter_acts_and_focus_survives_rebuilds() {
			let (mut app, outside) = open();
			key(&mut app, Key::Down);
			assert_eq!(at(&app), "wrap", "↓ from the search field: the first row");
			key(&mut app, Key::Down);
			assert_eq!(at(&app), "mode");
			key(&mut app, Key::Enter);
			assert_eq!(app.settings.mode, 1, "⏎ takes the segmented row's next option");
			assert_eq!(at(&app), "mode", "and focus stays on the row");
			key(&mut app, Key::Up);
			key(&mut app, Key::Space);
			assert!(app.settings.wrap, "Space flips the switch row");
			assert_eq!(at(&app), "wrap", "the rebuild (a Margin row appeared) keeps the row");
			key(&mut app, Key::Up);
			assert_eq!(at(&app), "margin");
			key(&mut app, Key::Up);
			assert_eq!(app.ui.focused(), app.prefs.search, "↑ from the first row: search");

			key(&mut app, Key::Down);
			key(&mut app, Key::Right);
			assert_eq!(app.prefs.page(), Some(P::Two), "→ on a row: the next page");
			assert_eq!(at(&app), "extra", "focus lands on its first row");
			press(&mut app, Key::Tab, Modifiers::default());
			assert_eq!(at(&app), "Some(Button)", "Tab from a row: its control");
			key(&mut app, Key::Escape);
			assert_eq!(at(&app), "extra", "Esc in a row's control: back to the row");

			for _ in 0..8 {
				press(&mut app, Key::Tab, Modifiers::default());
				assert_ne!(app.ui.focused(), Some(outside), "Tab never leaves the page");
			}
			app.ui.focus(app.prefs.search.expect("a search field"));
			key(&mut app, Key::Escape);
			assert!(!app.prefs.is_open(), "Esc on an empty search closes");
		}

		#[test]
		fn a_page_opening_what_its_key_reads_is_built_once() {
			let (mut app, _) = open();
			show(&mut app, P::Two);
			let doc = app.prefs.doc();
			let row = find(&app.ui, doc, "pf-row").expect("page Two's first row");
			app.render();
			assert!(app.ui.contains(row), "the next render keeps the page it just built");
		}

		#[test]
		fn end_reaches_the_last_search_result_however_far() {
			let (mut app, _) = open();
			set_query(&mut app, "row 1");
			set_query(&mut app, "row");
			key(&mut app, Key::Down);
			let sections = app
				.ui
				.query_all(".pf-part .pf-sec")
				.expect("a valid selector");
			let &last = sections.last().expect("results");
			app.ui.flush();
			assert!(app.ui.skips_contents(last), "the last result section is far from view");
			key(&mut app, Key::End);
			assert_eq!(at(&app), "row 39", "End: the last result, which the last query showed");
			key(&mut app, Key::Up);
			assert_eq!(at(&app), "row 38");
		}

		#[test]
		fn a_stacked_sheet_lists_pushes_pages_and_goes_back() {
			let (mut app, _) = open();
			set_stacked(&mut app, true);
			list(&mut app);
			assert!(app.prefs.stacked() && app.prefs.listing(), "list: the page list");
			show(&mut app, P::Two);
			assert!(!app.prefs.listing(), "a row pushes its page");
			back(&mut app);
			assert!(app.prefs.listing(), "back from a page: the list");
			assert_eq!(app.prefs.page(), Some(P::Two), "the page stays selected underneath");
			set_query(&mut app, "wrap");
			back(&mut app);
			assert_eq!(app.prefs.query(), "", "back over results clears the query");
			assert!(app.prefs.is_open() && app.prefs.listing(), "and only that");
			back(&mut app);
			assert!(!app.prefs.is_open(), "back on the list closes");
		}

		#[test]
		fn a_wide_sheet_walks_its_pages_as_a_column_and_stacking_wins() {
			let (mut app, _) = open();
			set_wide(&mut app, true);
			app.render();
			let doc = app.prefs.doc();
			assert!(find(&app.ui, doc, "pf-eyebrow").is_none(), "the page's name is its only header");
			let tab = find(&app.ui, app.prefs.groups, "on").expect("the open page's tab");
			app.ui.focus(tab);
			key(&mut app, Key::Down);
			assert_eq!(app.prefs.page(), Some(P::Two), "↓ on a page: the next page");
			key(&mut app, Key::Up);
			assert_eq!(app.prefs.page(), Some(P::One), "↑: the previous one");
			key(&mut app, Key::Down);
			key(&mut app, Key::Down);
			assert_eq!(at(&app), "extra", "↓ past the last page: the document's first row");

			set_stacked(&mut app, true);
			app.render();
			assert!(!app.prefs.wide(), "a stacked sheet is never wide");
			assert!(!app.ui.has_class(app.prefs.root(), "wide"));
		}

		#[test]
		fn typing_on_a_row_searches() {
			let (mut app, _) = open();
			key(&mut app, Key::Down);
			key(&mut app, Key::Char('m'));
			assert_eq!(app.prefs.query(), "m");
			assert_eq!(app.ui.focused(), app.prefs.search);
		}
	}
}
