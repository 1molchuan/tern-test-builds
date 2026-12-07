//! Files: the file tree pane at the left edge of the stage, in every
//! layout (`styles/files.css`; the state is [`crate::filetree`]).
//!
//! The pane hangs just outside the stage (`right:100%`, the settings
//! sheet's mirror) and the stage gives up its width (an inline
//! `margin-left` on the stage), so it keeps the stage's top and bottom
//! under every layout's bars and joins the active tab the way the
//! terminals do. Nothing mounts, no thread starts and no file is read
//! until it first shows.
//!
//! Tabs: **Files** (the tree), **Changes** (the working tree's staging
//! lists and commit composer, [`crate::view::git::changes`]) and **Refs**
//! (the ref digest, [`crate::view::git::refs`]). They drop down from the
//! header's Hide button ([`switch`]) only while the pane follows a git
//! checkout ([`crate::view::git::focused_root`]);
//! the chosen tab is kept ([`filetree::FilesTab`]). A git tab's body lies
//! over the tree, which stays laid out (hidden, not removed), so coming
//! back finds its rows and scroll as they were; the tree's keys apply on
//! the Files tab only.
//!
//! DOM:
//!
//! ```text
//! nav.ft[aria-label=Files]   (.t-changes / .t-refs: that tab shows)
//!   header.ft-head  glyph · root name · host chip · pin · new file · collapse · more · hide
//!     div.ft-views[role=tablist]  Files · Changes · Branches & tags, dropped from hide ([`switch`])
//!   div.ft-filter   funnel · input · count (shown on ⌘F or /)
//!   div.ft-main                 a retained fragment ([`sync_retention`])
//!     div.ft-body[role=tree]   the scroller: div.rows virtual container (rows.rs)
//!     div.ft-path              the folders the scrolled rows sit in, over the top (rows.rs)
//!     div.ft-ta                the type-ahead chip
//!     div.ft-state             loading, empty, nothing-to-follow and no-match cards
//!     div.ft-tab.changes       the Changes tab's body (view/git/changes)
//!     div.ft-tab.refs          the Refs tab's body (view/git/refs.rs)
//!   footer.ft-foot  the selection's count or "Not live" (shown when either applies)
//!   div.ft-grip               the resize edge
//! ```
//!
//! Keys, pointer and type-ahead live in [`input`], the rows in [`rows`],
//! the context menus in [`menu`], file operations and the inline
//! rename field in [`ops`], drag and drop in [`drag`], the file rows'
//! hover card in [`flyout`].
//!
//! A folder the tree can't show (deleted, no permission) shows no error:
//! the pane slides away while the Files tab follows it and slides back once
//! it follows one it can ([`shows`]).
//!
//! On the phone the pane never shows: Files is a page over the focused
//! pane, one folder at a time ([`phone`]).

pub mod drag;
pub mod flyout;
pub mod input;
pub mod menu;
pub mod ops;
pub mod phone;
pub mod rows;
mod switch;

use std::{
	collections::HashMap,
	path::{Path, PathBuf},
};

use stencil_files::{
	model::{Load, NodeIx},
	proto::{Prio, rel_of},
};
use stencil_kit::{
	Kbd, ToastLevel, TypeAhead,
	motion::{flip_spring, presented},
	rows as vrows,
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, Items, NodeId, PointerButton, Retention, ScrollBlock, Tag, TimerId,
	anim::{AnimId, Fill},
	css::{Length, Property as P},
	gfx::Rect,
	ui,
};

use super::{Tern, file, zoom};
use crate::{
	filetree::{self, Effect, FilesTab, RootKey},
	session::{file::FileRef, hosts},
	settings::{DEFAULT_TREE_WIDTH, MAX_TREE_WIDTH, MIN_TREE_WIDTH},
};

/// Below this stage width (px) the pane overlays the stage instead of
/// pushing it.
const NARROW: f32 = 480.0;
/// Below this pane width (px) the header's tools that the More menu also
/// holds (pin, new file, collapse all) hide, so the name keeps room.
const NARROW_HEAD: u16 = 248;
/// How long the pane's slide takes (ms): the stage's panes give way or grow
/// back over it too.
const SLIDE_MS: f64 = 280.0;
/// How long the pane's parts take to arrive one after another as it slides
/// in (ms; files.css `.enter`).
const ENTER_MS: f64 = 320.0;

/// The pane riding the stage's edge in or out ([`sync_width`]).
struct Slide {
	/// Its travel (`None`: it showed where it lands).
	anim: Option<AnimId>,
	/// The timer that ends it.
	end:  TimerId,
	/// It is sliding out.
	out:  bool,
}

/// What the header last showed.
#[derive(Clone, Debug, Default, PartialEq)]
struct HeadKey {
	/// Root name.
	name:       String,
	/// Remote host's name.
	host:       String,
	/// Pinned.
	pinned:     bool,
	/// Selected count (> 1: the foot counts it).
	selected:   usize,
	/// Live.
	live:       bool,
	/// The host is reconnecting.
	offline:    bool,
	/// The block doesn't report its directory.
	unreported: bool,
}

/// What the rows last showed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RowsKey {
	/// Which root (index into the roots' identity).
	root:    usize,
	/// The tree's generation.
	tree:    u64,
	/// The rows' generation.
	flat:    u64,
	/// Selection hash.
	sel:     u64,
	/// Filtering, and its generation.
	filter:  Option<u32>,
	/// The tree has focus.
	focused: bool,
	/// The marker, open files and cut paths.
	marks:   u64,
	/// Status repaints.
	repaint: u64,
}

/// The pane's refs and view state.
#[derive(Default)]
pub struct TreeView {
	/// Mounted yet.
	mounted:      bool,
	/// `nav.ft`.
	pub root:     NodeId,
	/// The header's folder glyph.
	glyph:        NodeId,
	/// The views' column under the Hide button (`role=tablist`).
	tabs:         NodeId,
	/// Its Files, Changes and Refs rows.
	tab_buttons:  [NodeId; 3],
	/// The Hide button, the views' door.
	hide:         NodeId,
	/// The view switcher.
	switch:       switch::Switch,
	/// The Changes tab's body.
	changes:      NodeId,
	/// The Refs tab's body.
	refs:         NodeId,
	/// The tab shown and whether the pane offers its views, as last drawn.
	tab_shown:    Option<(FilesTab, bool)>,
	/// The header (`.pinned` while the pin shows at rest).
	header:       NodeId,
	/// The root's name.
	name:         NodeId,
	/// The host chip.
	host:         NodeId,
	/// The status footer.
	foot:         NodeId,
	/// Meta text ("3 selected", "Not live").
	meta:         NodeId,
	/// The pin button.
	pin:          NodeId,
	/// The plugins' header buttons' host (`.ft-plugins`, before More).
	plugins:      NodeId,
	/// The plugins' header buttons as last drawn.
	plugin_btns:  Vec<crate::plugins::FilesButton>,
	/// The filter row.
	filter:       NodeId,
	/// Its input.
	pub input:    NodeId,
	/// Its count.
	count:        NodeId,
	/// The scroller.
	pub body:     NodeId,
	/// The path line.
	path:         NodeId,
	/// The type-ahead chip.
	ta:           NodeId,
	/// The state card.
	state:        NodeId,
	/// `div.ft-main`: the tree, its path line, the cards and the git tabs'
	/// bodies.
	main:         NodeId,
	/// Whether `main` paints into a fragment of its own
	/// ([`sync_retention`]).
	retained:     bool,
	/// The zoom the rows were last filled at (0 before the first fill).
	zoom:         f32,
	/// The body's scroll offset at the last fill, in the sheet's px: a new
	/// zoom keeps it (layouts at the new zoom may clamp the offset first).
	top:          f32,
	/// The rows' virtual container (in `body`).
	pub items:    Option<NodeId>,
	/// Each mounted row's caches, by row element.
	slots:        HashMap<NodeId, rows::Slot>,
	/// How the rows moved, for the next fill to play.
	motion:       Option<rows::Motion>,
	/// The folders the path line names.
	segs:         Vec<rows::Seg>,
	/// Rows' places among their siblings.
	sets:         rows::Sets,
	/// The open state the toggles last showed.
	toggles:      Option<bool>,
	/// What the header shows.
	head:         Option<HeadKey>,
	/// What the rows show.
	shown:        Option<RowsKey>,
	/// The state card shown.
	card:         Option<(u8, String)>,
	/// Document time (ms) the loading card went up; a skeleton that showed
	/// stays at least [`SKELETON_HOLD_MS`] ([`sync_card`]).
	loading_at:   Option<f64>,
	/// The stage's `margin-left` set (px) and whether overlaid.
	width:        Option<(u16, bool)>,
	/// Shown (the stage's margin changes at once: [`sync_width`]).
	open:         bool,
	/// The pane's on state when this window keeps its own apart from the
	/// setting: the quick terminal's, hidden as it opens whatever the other
	/// windows show ([`super::quick::mount`]).
	pub own:      Option<bool>,
	/// The slide in or out under way.
	slide:        Option<Slide>,
	/// The pane left with a tab sliding out on the carousel and is out of
	/// its room until the carousel settles ([`depart`], [`land`]).
	away:         bool,
	/// The grip being dragged: pointer x and width at the press.
	grip:         Option<(f32, f32)>,
	/// Type-to-select.
	pub ta_buf:   TypeAhead,
	/// The last root shown (for scroll save/restore).
	last_root:    Option<RootKey>,
	/// A pointer rests on a closed folder since (ms): prefetch after 250.
	pub hover:    Option<(NodeIx, f64)>,
	/// The row holding the hover tooltip (`title`), cleared when rows
	/// refill.
	pub titled:   Option<NodeId>,
	/// The filter field shows.
	filter_on:    bool,
	/// A key is being handled (`input::keydown`): the rows it folds show
	/// without moving ([`sync_rows`]).
	keyed:        bool,
	/// The active file auto-reveal last revealed.
	revealed:     Option<FileRef>,
	/// A compact row's earlier segment the row acts on (row, folder,
	/// segment index), set by clicking it.
	pub segment:  Option<(usize, NodeIx, u16)>,
	/// The files generation last saved and when (ms).
	saved:        (u64, f64),
	/// The row settings and index option the rows were built for.
	view_key:     Option<(stencil_files::model::View, bool)>,
	/// UI thread CPU time (ms) the last filter answer took to apply: the
	/// results' model and the rows, with the style and layout their scroll
	/// forced (`state`).
	pub apply_ms: f64,
	/// Drag and drop state ([`drag`]).
	pub drag:     drag::DragState,
	/// Operation UI state: the rename field, a phantom new entry
	/// ([`ops`]).
	pub ops:      ops::OpsState,
	/// The hover card's timing ([`flyout`]).
	pub flyout:   flyout::Flyout,
	/// The phone's page ([`phone`]).
	pub phone:    phone::Page,
}

/// Whether the tree (or its filter) has keyboard focus.
pub fn has_focus(app: &Tern) -> bool {
	app.tree.mounted
		&& app
			.ui
			.focused()
			.is_some_and(|f| f == app.tree.root || app.ui.ancestors(f).any(|a| a == app.tree.root))
}

/// Whether the pane is on (what the toggles show: the window's own state
/// when it keeps one, [`TreeView::own`], else the setting); it shows unless
/// [`unreadable`].
pub const fn is_open(app: &Tern) -> bool {
	match app.tree.own {
		Some(open) => open,
		None => app.session.settings.file_tree.open,
	}
}

/// Whether the Files tab follows a folder it can't show
/// ([`filetree::Root::failed`]): the pane stays out of the way meanwhile.
fn unreadable(app: &Tern) -> bool {
	app.session.files.root().is_some_and(filetree::Root::failed) && tab(app) == FilesTab::Files
}

/// Whether the pane shows: on, and not [`unreadable`].
pub fn shows(app: &Tern) -> bool {
	is_open(app) && !unreadable(app)
}

/// The pane's tabs in strip order.
const TABS: [FilesTab; 3] = [FilesTab::Files, FilesTab::Changes, FilesTab::Refs];

/// Whether the pane follows a git checkout (its Changes and Refs tabs
/// show).
fn in_repo(app: &Tern) -> bool {
	super::git::focused_root(app).is_some()
}

/// The tab the pane shows: the chosen one, the tree outside a git
/// checkout.
pub fn tab(app: &Tern) -> FilesTab {
	let chosen = app.session.files.tab;
	if chosen == FilesTab::Files || in_repo(app) {
		chosen
	} else {
		FilesTab::Files
	}
}

/// Where `tab`'s body mounts: the tree's scroller for Files, else the
/// tab's host over it (`NodeId::default()` until the pane mounts).
pub const fn tab_body(app: &Tern, tab: FilesTab) -> NodeId {
	match tab {
		FilesTab::Files => app.tree.body,
		FilesTab::Changes => app.tree.changes,
		FilesTab::Refs => app.tree.refs,
	}
}

/// Shows the pane on `tab`, keeping the choice.
pub fn show_tab(app: &mut Tern, tab: FilesTab) {
	set_open(app, true);
	if app.session.files.tab != tab {
		filetree::set_tab(&mut app.session, tab);
		if !app.session.files.headless {
			app.ui
				.after(2100.0, |app: &mut Tern| app.session.files.store.flush_due(false));
		}
	}
	app.render();
}

/// Brings the views' column and the bodies to the tab shown.
fn sync_tabs(app: &mut Tern) {
	let repo = in_repo(app);
	let shown = (tab(app), repo);
	if app.tree.tab_shown == Some(shown) {
		return;
	}
	let had_focus = has_focus(app);
	app.tree.tab_shown = Some(shown);
	let t = &app.tree;
	let (root, tabs, buttons, hide) = (t.root, t.tabs, t.tab_buttons, t.hide);
	let ui = &mut app.ui;
	ui.toggle_class(tabs, "on", repo);
	if repo {
		ui.set_attr(hide, "aria-haspopup", "true");
	} else {
		ui.remove_attr(hide, "aria-haspopup");
	}
	for (button, of) in buttons.into_iter().zip(TABS) {
		let on = of == shown.0;
		ui.toggle_class(button, "on", on);
		ui.set_attr(button, "aria-selected", if on { "true" } else { "false" });
	}
	stencil_kit::focus::rove(ui, tabs);
	ui.toggle_class(root, "t-changes", shown.0 == FilesTab::Changes);
	ui.toggle_class(root, "t-refs", shown.0 == FilesTab::Refs);
	if !repo {
		switch::fold(app);
	}
	// Focus stays in the pane, on the tab now shown (on the views while
	// their arrows move through them).
	let on_views = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.ancestors(f).any(|a| a == tabs));
	if had_focus && !on_views {
		focus_tab(app);
	}
}

/// Gives the shown tab keyboard focus: the tree's rows, or a git tab's
/// body.
fn focus_tab(app: &mut Tern) {
	match tab(app) {
		FilesTab::Files => focus_rows(app),
		other => {
			let body = tab_body(app, other);
			app.ui.focus(body);
		},
	}
}

/// Mounts the pane beside the stage (first show only).
fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let stride = rows::stride(app);
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<nav class="ft" aria-label={stencil_i18n::tr!("files_carly.files_mod.files")}>
			<header ref=head class="ft-head">
				<span ref=glyph class="ft-gl" aria-hidden="true"><i:folder/></span>
				<span class="ft-title">
					<span ref=name class="ft-name"/>
					<span ref=host class="ft-host"/>
				</span>
				<div class="ft-tools">
					<button ref=pin class="icon-btn ft-hb ft-rv ft-opt" aria-pressed="false" title={stencil_i18n::tr!("files_carly.files_mod.pin_this_folder")} aria-label={stencil_i18n::tr!("files_carly.files_mod.pin_folder")}
						on:click={|app: &mut Tern, _| toggle_pin(app)}><i:pin/></button>
					<button class="icon-btn ft-hb ft-rv ft-opt" title={stencil_i18n::tr!("files_carly.files_mod.new_file_n")} aria-label={stencil_i18n::tr!("files_carly.files_mod.new_file")}
						on:click={|app: &mut Tern, _| ops::new_entry(app, false)}><i:file-plus/></button>
					<button class="icon-btn ft-hb ft-rv ft-opt" title={stencil_i18n::tr!("files_carly.files_mod.collapse_all")} aria-label={stencil_i18n::tr!("files_carly.files_mod.collapse_all_2")}
						on:click={|app: &mut Tern, _| collapse_all(app)}><i:folder-minus/></button>
					<span ref=plugins class="ft-plugins"/>
					<button class="icon-btn ft-hb ft-rv" title={stencil_i18n::tr!("files_carly.files_mod.more")} aria-label={stencil_i18n::tr!("files_carly.files_mod.more")}
						on:click={|app: &mut Tern, ev| menu::more(app, ev.current)}><i:more/></button>
					<button ref=hide class="icon-btn ft-hb ft-hide" title={toggle_title(true)} aria-label={stencil_i18n::tr!("files_carly.files_mod.hide_files")}
						on:click={|app: &mut Tern, _| toggle(app)}><i:sidebar/></button>
				</div>
				<div ref=tabs class="ft-views" role="tablist" aria-label={stencil_i18n::tr!("files_carly.files_mod.files_pane")}>
					<button ref=t_files class="ft-view" role="tab" aria-selected="true" style="--i:0"
						on:click={|app: &mut Tern, _| switch::choose(app, FilesTab::Files)}><i:files/><span>{stencil_i18n::tr!("files_carly.files_mod.files")}</span></button>
					<button ref=t_changes class="ft-view" role="tab" aria-selected="false" style="--i:1"
						on:click={|app: &mut Tern, _| switch::choose(app, FilesTab::Changes)}><i:diff/><span>{stencil_i18n::tr!("files_carly.files_mod.changes")}</span></button>
					<button ref=t_refs class="ft-view" role="tab" aria-selected="false" style="--i:2"
						on:click={|app: &mut Tern, _| switch::choose(app, FilesTab::Refs)}><i:branch/><span>{stencil_i18n::tr!("files_carly.files_mod.branches_and_tags")}</span></button>
				</div>
			</header>
			<div ref=filter class="ft-filter" hidden="true">
				<i:funnel/>
				<input ref=input type="text" placeholder={stencil_i18n::tr!("files_carly.files_mod.filter_files")} spellcheck="false" aria-label={stencil_i18n::tr!("files_carly.files_mod.filter_files")}/>
				<span ref=count class="ft-count"/>
			</div>
			<div ref=main class="ft-main">
				<div ref=body class="ft-body" role="tree" aria-multiselectable="true" aria-label={stencil_i18n::tr!("files_carly.files_mod.files")}/>
				<div ref=path class="ft-path" aria-hidden="true"/>
				<div ref=ta class="ft-ta" aria-hidden="true"/>
				<div ref=state class="ft-state"/>
				<div ref=changes class="ft-tab changes" role="tabpanel" aria-label={stencil_i18n::tr!("files_carly.files_mod.changes")} tabindex="-1"/>
				<div ref=refs class="ft-tab refs" role="tabpanel" aria-label={stencil_i18n::tr!("files_carly.files_mod.refs")} tabindex="-1"/>
			</div>
			<footer ref=foot class="ft-foot">
				<span ref=meta class="ft-meta"/>
			</footer>
			<div class="ft-grip" title={stencil_i18n::tr!("files_carly.files_mod.drag_to_resize_double_click_for_the_default_width")}
				on:pointerdown={grip_down} on:pointermove={grip_move} on:pointerup={grip_up}
				on:dblclick={|app: &mut Tern, _| set_width(app, DEFAULT_TREE_WIDTH)}/>
		</nav>
	);
	let items = vrows::container(ui, r.body, 0, stride);
	ui.set_items(items, Items {
		mount:   Box::new(rows::mount),
		unmount: Box::new(|app: &mut Tern, _, node| rows::unmount(app, node)),
	});
	let t = &mut app.tree;
	t.mounted = true;
	t.root = r.root;
	t.header = r.head;
	t.glyph = r.glyph;
	t.tabs = r.tabs;
	t.tab_buttons = [r.t_files, r.t_changes, r.t_refs];
	t.hide = r.hide;
	t.changes = r.changes;
	t.refs = r.refs;
	t.name = r.name;
	t.host = r.host;
	t.foot = r.foot;
	t.meta = r.meta;
	t.pin = r.pin;
	t.plugins = r.plugins;
	t.filter = r.filter;
	t.input = r.input;
	t.count = r.count;
	t.body = r.body;
	t.path = r.path;
	t.ta = r.ta;
	t.state = r.state;
	t.main = r.main;
	t.items = Some(items);
	stencil_kit::focus::roving(&mut app.ui, r.tabs, stencil_kit::focus::Axis::Column);
	switch::attach(app);
	input::attach(app);
	drag::attach(app);
	filetree::restore_tab(&mut app.session);
	// The git tabs' bodies, filled at once (the git views synced before
	// the pane mounted in this render).
	super::git::changes::mount(app);
	super::git::refs::mount(app);
	super::git::changes::sync(app);
	super::git::refs::sync(app);
}

/// What the Files toggles do now: "Hide Files" while the pane shows.
pub fn toggle_label(open: bool) -> std::borrow::Cow<'static, str> {
	if open {
		stencil_i18n::tr!("files_carly.files_mod.hide_files")
	} else {
		stencil_i18n::tr!("files_carly.files_mod.show_files")
	}
}

/// A Files toggle's tooltip: its label and ⌃⌘E.
pub fn toggle_title(open: bool) -> String {
	format!("{}  {}", toggle_label(open), super::commands::Command::Files.shortcut())
}

/// Brings every Files toggle (toolbar, tab bar, rail buttons and the View
/// menu item) to the pane's state: pressed and "Hide Files" while it
/// shows. Toolbars mounted later read the state themselves.
fn sync_toggles(app: &mut Tern, open: bool) {
	app.tree.toggles = Some(open);
	app.bar.set_bar(super::window::menu_bar(app));
	let title = toggle_title(open);
	for button in app.ui.query_all(".tn-files-t").unwrap_or_default() {
		app.ui
			.set_attr(button, "aria-pressed", if open { "true" } else { "false" });
		app.ui.set_attr(button, "title", title.clone());
	}
}

/// Shows or hides the pane (⌃⌘E); on the phone, pushes the Files page at
/// the focused pane's folder.
pub fn toggle(app: &mut Tern) {
	if super::phone::on(app) {
		phone::open_here(app);
		return;
	}
	let open = !is_open(app);
	set_open(app, open);
	if !open && has_focus(app) {
		app.ui.blur();
		app.render();
		super::stage::focus_grid(app);
	}
	app.render();
}

/// Shows or hides the pane, keeping the setting (a window with a state of its
/// own keeps that instead: [`TreeView::own`]).
pub fn set_open(app: &mut Tern, open: bool) {
	if let Some(own) = &mut app.tree.own {
		*own = open;
		app.render();
	} else if app.session.settings.file_tree.open != open {
		app.session.settings.file_tree.open = open;
		app.session.save_settings();
	}
}

/// ⇧⌘E: hidden → show and focus; shown, unfocused → focus; focused →
/// hide, focus back to the focused block.
pub fn focus(app: &mut Tern) {
	if has_focus(app) {
		set_open(app, false);
		app.ui.blur();
		app.render();
		super::stage::focus_grid(app);
		return;
	}
	set_open(app, true);
	app.render();
	if shows(app) {
		focus_tab(app);
	}
}

/// Gives the shown pane keyboard focus, keeping it shown (← from a block
/// along the stage's left edge, `commands::focus_dir`).
pub fn enter(app: &mut Tern) {
	if shows(app) {
		focus_tab(app);
	}
}

/// Gives the cursor row (or the you-are-here folder, or the first row)
/// keyboard focus.
pub fn focus_rows(app: &mut Tern) {
	if !app.tree.mounted {
		return;
	}
	let cursor = {
		let Some(root) = app.session.files.root() else {
			let body = app.tree.body;
			app.ui.focus(body);
			return;
		};
		let (tree, flat, sel) = root.shown();
		sel.cursor()
			.and_then(|&key| flat.find(tree, key))
			.or_else(|| here(app).and_then(|n| flat.find(tree, n)))
			.or_else(|| (!flat.is_empty()).then_some(0))
	};
	if let Some(i) = cursor {
		if let Some(root) = app.session.files.root_mut() {
			let (_, flat, sel) = root.shown_mut();
			if let Some(row) = flat.get(i)
				&& sel.cursor() != Some(&row.tail)
			{
				sel.select_only(row.tail);
			}
		}
		sync(app);
		scroll_to(app, i, false);
		stencil_ui::settle_items(app);
		if let Some(node) = app
			.tree
			.items
			.and_then(|items| app.ui.item_element(items, i))
		{
			app.ui.focus(node);
		}
	} else {
		let body = app.tree.body;
		app.ui.focus(body);
	}
	sync(app);
}

/// The node of the focused block's directory in the shown root (the
/// you-are-here marker).
pub fn here(app: &Tern) -> Option<NodeIx> {
	let root = app.session.files.root()?;
	let pane = app.session.focused()?;
	if pane.dir.host.is_some() || hosts::host_of(pane.id) != root.key.host || pane.file().is_some() {
		return None;
	}
	let rel = rel_of(&root.key.path, &pane.dir.path)?;
	let (node, exact) = root.tree.nearest(&rel);
	(exact || node != root.tree.root()).then_some(node)
}

/// Brings the pane up to date: shown/hidden, width, the followed root,
/// header, rows and cards.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("files_sync").entered();
	let on_phone = super::phone::on(app);
	if on_phone || phone::is_open(app) {
		phone::sync(app);
	}
	if on_phone {
		// The phone's page stands in for the pane, which stays out of sight.
		if app.tree.mounted && app.tree.open {
			sync_width(app, false);
			let root = app.tree.root;
			app.ui.toggle_class(root, "on", false);
		}
		if phone::is_open(app) {
			sync_view(app);
		} else {
			filetree::set_shown(&mut app.session, false);
		}
		return;
	}
	let open = is_open(app);
	if app.tree.toggles != Some(open) {
		sync_toggles(app, open);
	}
	if !open && !app.tree.mounted {
		return;
	}
	if !app.tree.mounted {
		mount(app);
	}
	filetree::set_shown(&mut app.session, open);
	if open {
		// First: the root it follows decides whether the pane shows.
		filetree::follow(&mut app.session);
	}
	let shows = open && !unreadable(app);
	sync_width(app, shows);
	let root = app.tree.root;
	app.ui.toggle_class(root, "on", shows);
	if !shows {
		// No pointer rests on a hidden row, and the keys go back to the
		// block.
		app.tree.hover = None;
		switch::fold(app);
		if has_focus(app) {
			app.ui.blur();
			super::stage::focus_grid(app);
		}
		return;
	}
	sync_view(app);
	let rezoomed = rezoom(app);
	auto_reveal(app);
	remember_scroll(app);
	sync_head(app);
	sync_plugin_buttons(app);
	sync_tabs(app);
	sync_filter(app);
	// A pending scroll (a filter's best match, a reveal) goes first, over
	// the new row count, so the rows fill once, where they land.
	if let Some(i) = app.session.files.pending_scroll.take() {
		set_rows_len(app);
		bring_into_view(app, i, true);
	}
	sync_rows(app, rezoomed);
	sync_card(app);
	sync_retention(app);
	// Expansion, scroll and selection go to `files.json` (the store writes
	// 2 s after the last change, off the UI thread).
	let generation = app.session.files.generation;
	let now = app.ui.now;
	if generation != app.tree.saved.0
		&& now - app.tree.saved.1 > 2000.0
		&& !app.session.files.headless
	{
		let body = app.tree.body;
		let scroll = app.ui.node(body).scroll[1] / zoom::factor(app);
		if let Some(root) = app.session.files.root_mut() {
			root.scroll = scroll;
		}
		filetree::save_state(&mut app.session);
		app.tree.saved = (generation, now);
		app.ui
			.after(2100.0, |app: &mut Tern| app.session.files.store.flush_due(false));
	}
}

/// Paints `div.ft-main` into a retained fragment of its own: a hovered or
/// selected row, a scroll, the pinned stack and the git tabs' lists then
/// record it alone, not the window around the pane. Nothing on it keeps the
/// fragment from standing alone (no opacity, filter, mask, clip or transform
/// of its own; its zoom is in its lengths), and the pane's grip, which
/// paints past the pane's edge, lies outside it.
///
/// A fragment clips its content to its box, so while the inline rename
/// field floats in it ([`ops`]: from the first row its ring reaches over
/// what is above the tree, from the last its message over what is below) it
/// paints with the window again.
fn sync_retention(app: &mut Tern) {
	let main = app.tree.main;
	let ui = &app.ui;
	let renaming = ui
		.children(main)
		.iter()
		.any(|&child| ui.has_class(child, "ft-rename-msg"));
	if app.tree.retained == renaming {
		let retention = if renaming {
			Retention::NONE
		} else {
			Retention::FRAGMENT
		};
		app.ui.set_retention(main, retention);
		app.tree.retained = !renaming;
	}
}

/// Rebuilds the rows when a view setting changed (hidden, ignored, compact,
/// searching ignored files).
fn sync_view(app: &mut Tern) {
	let settings = &app.session.settings.file_tree;
	let wanted = (filetree::view_of(settings), settings.search_ignored);
	if app.tree.view_key.is_some_and(|k| k != wanted) {
		filetree::rebuild_rows(&mut app.session);
		app.tree.shown = None;
	}
	app.tree.view_key = Some(wanted);
}

/// A new font size (or the first show): the pinned stack reads
/// the scroller over the zoom styled last, so this styles and lays out the
/// new one first and keeps the top row where it was. Returns whether the
/// rows must all refill.
fn rezoom(app: &mut Tern) -> bool {
	let z = zoom::factor(app);
	let was = app.tree.zoom;
	if was == z {
		return false;
	}
	let (body, top) = (app.tree.body, app.tree.top);
	app.tree.zoom = z;
	set_rows_len(app);
	app.ui.flush();
	if was > 0.0 {
		app.ui.set_scroll(body, 0.0, top * z);
	}
	true
}

/// Gives the rows' virtual container the shown row count at the zoom's
/// [`rows::stride`] (a pending scroll reveals over the new count; a new zoom
/// moves every row).
fn set_rows_len(app: &mut Tern) {
	let len = app
		.session
		.files
		.root()
		.map_or_default(|r| r.shown().1.len());
	let stride = rows::stride(app);
	if let Some(items) = app.tree.items {
		app.ui.set_uniform_items(items, len, stride);
	}
}

/// Keeps the scroll offset per root: saved when another root shows, put
/// back when it returns.
fn remember_scroll(app: &mut Tern) {
	let key = app.session.files.root().map(|r| r.key.clone());
	if key == app.tree.last_root {
		return;
	}
	let body = app.tree.body;
	let z = zoom::factor(app);
	let scroll = app.ui.node(body).scroll[1] / z;
	if let Some(old) = &app.tree.last_root
		&& let Some(r) = app.session.files.roots.iter_mut().find(|r| &r.key == old)
	{
		r.scroll = scroll;
	}
	app.tree.last_root = key;
	let to = app.session.files.root().map_or_default(|r| r.scroll);
	app.ui.set_scroll(body, 0.0, to * z);
	app.tree.shown = None;
	app.tree.head = None;
	// Its node indexes the old root's tree.
	app.tree.hover = None;
}

/// Sets the stage's `margin-left`: the pane's width while shown (0 when it
/// overlays a narrow stage, or hidden). The pane hangs outside the stage, so
/// it rides the stage's edge: the margin changes at once and the stage's
/// panes give way or grow back from where they stood
/// ([`super::stage::resize_from`]) as the pane slides in or out beside
/// them on their spring. A slide under way turns around from where it
/// shows.
fn sync_width(app: &mut Tern, open: bool) {
	let width = clamp_width(app, app.session.settings.file_tree.width);
	let panel = app.ui.viewport.w;
	let over = open && panel - f32::from(width) < NARROW;
	let want = (if open && !over { width } else { 0 }, over);
	let root = app.tree.root;
	app.ui
		.style(root)
		.var("--ft-w", Length::Px(f32::from(width)));
	// The head's tools grow with the font, the width doesn't.
	let narrow = f32::from(width) < f32::from(NARROW_HEAD) * zoom::factor(app);
	app.ui.toggle_class(app.tree.root, "narrow", narrow);
	if app.tree.width == Some(want) && app.tree.open == open {
		return;
	}
	let first = app.tree.width.is_none();
	let was_open = app.tree.open;
	// A pane away with a sliding tab takes its new place at once.
	let away = come_back(app);
	app.tree.open = open;
	app.tree.width = Some(want);
	let shown = stop_slide(app);
	let was = app.ui.rect(app.stage.root());
	let hides = !open && was_open && !away;
	// Where the pane leaves from: where it shows, else its place before the
	// stage takes its room back (or before it stops floating).
	let from = if hides { Some(shown.unwrap_or_else(|| app.ui.rect(app.tree.root))) } else { None };
	let shows = open && !was_open && !first;
	// The widget bar's edge glides with the slide (`.ft-glide`, files.css):
	// armed before the room changes, as the next rect read restyles it, and
	// kept through a slide turning around so its glide retargets from where
	// it shows; any other change of room lands at once. The slide's end
	// takes it off ([`ride`]).
	let bar = super::widgets::bar(app);
	app.ui.toggle_class(bar, "ft-glide", shows || hides);
	make_room(app, want);
	if shows {
		slide_in(app, was, shown);
	} else if let Some(from) = from {
		slide_out(app, was, from);
	}
}

/// Gives the stage's left `room` (px) and floats the pane over it or not.
/// A margin, not a custom property: a custom property changing on the
/// stage restyles every element under it (the pane and the terminals
/// included), a margin restyles the stage alone. The widget bar learns the
/// room too (`--ft-room` on `#widgetbar`, restyling the bar alone): where
/// the pane runs on to the window's foot, the bar starts where the stage
/// does (files.css).
fn make_room(app: &mut Tern, (room, over): (u16, bool)) {
	let stage = app.stage.root();
	app.ui.style(stage).set(P::MarginLeft, f32::from(room));
	let bar = super::widgets::bar(app);
	app.ui
		.style(bar)
		.var("--ft-room", Length::Px(f32::from(room)));
	let html = app.ui.root();
	app.ui.toggle_class(html, "ft-over", over);
}

/// Slides the shown pane into its room beside the stage's panes giving way
/// from the stage's old box `was` (viewport px), its edge on theirs: from
/// where it shows (`shown`, a slide out turning around), else from their
/// old edge, else (the stage kept its box: a narrow stage it floats over,
/// a carousel that settled) in from the window's edge. Its parts arrive
/// one after another (`.enter`, files.css); a pane turning around shows
/// them already.
fn slide_in(app: &mut Tern, was: Rect, shown: Option<Rect>) {
	let node = app.tree.root;
	// Laid out where it lands ([`sync`] keeps it on).
	app.ui.add_class(node, "on");
	let to = app.ui.rect(node);
	let dx = app.ui.rect(app.stage.root()).x - was.x;
	let from = shown.unwrap_or_else(|| {
		if dx.abs() < 0.5 {
			Rect::new(-to.w, to.y, to.w, to.h)
		} else {
			to.translate(-dx, 0.0)
		}
	});
	if shown.is_none() {
		app.ui.add_class(node, "enter");
	}
	super::stage::resize_from(app, was, SLIDE_MS);
	ride(app, from, to, false);
}

/// Slides the hidden pane out from `from` (viewport px) beside the stage's
/// panes growing into its room from the stage's old box `was`, its edge on
/// theirs, fading. Hits pass through the leaving pane: `inert`, not
/// `pointer-events`, which every element under it inherits (restyling them
/// all twice).
fn slide_out(app: &mut Tern, was: Rect, from: Rect) {
	let node = app.tree.root;
	let to = app.ui.rect(node);
	app.ui.add_class(node, "leave");
	app.ui.set_attr(node, "inert", true);
	super::stage::resize_from(app, was, SLIDE_MS);
	ride(app, from, to, true);
}

/// Has the pane travel from `from` into its place `to` (viewport px) on
/// the stage's spring and keeps the slide until it lands: then a pane
/// sliding in stands with its parts arrived, one sliding out goes, and the
/// widget bar's edge, gliding beside it ([`sync_width`]), stops gliding.
fn ride(app: &mut Tern, from: Rect, to: Rect, out: bool) {
	let node = app.tree.root;
	let bar = super::widgets::bar(app);
	let travel = flip_spring(
		&mut app.ui,
		node,
		from,
		to,
		super::stage::glide_spring(SLIDE_MS),
		Fill::None,
	);
	let ms = travel.map_or(0.0, |(_, ms)| ms);
	let ms = if out { ms } else { ms.max(ENTER_MS) };
	let end = app.ui.after(ms, move |app: &mut Tern| {
		app.tree.slide = None;
		app.ui.remove_class(node, "enter");
		app.ui.remove_class(node, "leave");
		app.ui.remove_attr(node, "inert");
		app.ui.remove_class(bar, "ft-glide");
	});
	app.tree.slide = Some(Slide { anim: travel.map(|(anim, _)| anim), end, out });
}

/// Stops the slide under way where the pane shows, returning that place
/// (viewport px; `None`: no slide, or one that had arrived).
fn stop_slide(app: &mut Tern) -> Option<Rect> {
	let slide = app.tree.slide.take()?;
	let node = app.tree.root;
	let shown = presented(&app.ui, node).map(|p| p.rect);
	app.ui.cancel_timer(slide.end);
	if let Some(anim) = slide.anim {
		app.ui.anim_cancel(anim);
	}
	app.ui.remove_class(node, "enter");
	app.ui.remove_class(node, "leave");
	app.ui.remove_attr(node, "inert");
	shown
}

/// Places the pane anew after the stage resized ([`super::stage`]'s size
/// observer).
///
/// The window may have crossed [`NARROW`] or moved the width's cap
/// ([`clamp_width`]): the pane pushes the stage or floats over it, at once.
/// A change of room resizes the stage again, which then finds it in place.
pub fn stage_resized(app: &mut Tern) {
	if app.tree.mounted && !super::phone::on(app) {
		let open = shows(app);
		sync_width(app, open);
	}
}

/// The room the pane takes beside the stage (px): its width while shown,
/// 0 while hidden or floating over a narrow stage. A tab on the stage's
/// carousel is the stage and this room ([`super::stage`]).
pub fn room(app: &Tern) -> f32 {
	app.tree.width.map_or(0.0, |(w, _)| f32::from(w))
}

/// Takes the pane away with the tab sliding out on the carousel.
///
/// Its node, for the stage to slide out with that tab's panes, while it
/// shows in its room; `None` otherwise. A pane already away (an earlier
/// slide took it) stays out of sight. It comes back on [`land`].
pub fn depart(app: &mut Tern) -> Option<NodeId> {
	let node = app.tree.root;
	if app.tree.away {
		app.ui.add_class(node, "away");
		return None;
	}
	if !app.tree.mounted || !app.tree.open || app.tree.slide.as_ref().is_some_and(|s| s.out) {
		return None;
	}
	stop_slide(app);
	// A slide it cut short lands the widget bar's edge too.
	let bar = super::widgets::bar(app);
	app.ui.remove_class(bar, "ft-glide");
	app.tree.away = true;
	app.ui.set_attr(node, "inert", true);
	Some(node)
}

/// Brings the pane back once the carousel settles ([`depart`]): it slides
/// into its room from the window's edge.
pub fn land(app: &mut Tern) {
	if come_back(app) {
		let was = app.ui.rect(app.stage.root());
		slide_in(app, was, None);
	}
}

/// Ends the pane's time [`away`](depart), in place at once; whether it was
/// away.
fn come_back(app: &mut Tern) -> bool {
	if !std::mem::take(&mut app.tree.away) {
		return false;
	}
	let node = app.tree.root;
	app.ui.remove_class(node, "away");
	app.ui.remove_attr(node, "inert");
	true
}

/// `width` within [`MIN_TREE_WIDTH`]…min([`MAX_TREE_WIDTH`], 45% of the
/// window).
fn clamp_width(app: &Tern, width: u16) -> u16 {
	let max = (app.ui.viewport.w * 0.45).max(f32::from(MIN_TREE_WIDTH)) as u16;
	width.clamp(MIN_TREE_WIDTH, MAX_TREE_WIDTH.min(max))
}

/// Keeps a new width.
fn set_width(app: &mut Tern, width: u16) {
	let width = clamp_width(app, width);
	if app.session.settings.file_tree.width != width {
		app.session.settings.file_tree.width = width;
		app.session.save_settings();
	}
	app.render();
}

/// Starts dragging the pane's edge.
fn grip_down(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	app.ui.add_class(ev.current, "dragging");
	app.tree.grip = Some((ev.x, f32::from(app.session.settings.file_tree.width)));
}

/// Follows the pointer with the pane's edge.
fn grip_move(app: &mut Tern, ev: &mut Event) {
	let Some((x0, w0)) = app.tree.grip else {
		return;
	};
	let raw = w0 + ev.x - x0;
	// Past half the minimum the edge lets go (Finder, VS Code): the pane
	// dims at its minimum and hides on release; dragging back keeps it.
	let collapsing = raw < f32::from(MIN_TREE_WIDTH) / 2.0;
	let root = app.tree.root;
	app.ui.toggle_class(root, "collapsing", collapsing);
	let width = clamp_width(app, raw.round().max(0.0) as u16);
	app.session.settings.file_tree.width = width;
	sync_width(app, true);
}

/// Ends the drag and keeps the width.
fn grip_up(app: &mut Tern, ev: &mut Event) {
	let Some((_, w0)) = app.tree.grip.take() else {
		return;
	};
	app.ui.remove_class(ev.current, "dragging");
	let root = app.tree.root;
	if app.ui.has_class(root, "collapsing") {
		app.ui.remove_class(root, "collapsing");
		// Reopening brings back the width the drag started from.
		app.session.settings.file_tree.width = w0 as u16;
		toggle(app);
		return;
	}
	app.session.save_settings();
	app.render();
}

/// The header (root name, host chip, pin) and the footer (git part or
/// selection count, "Not live").
fn sync_head(app: &mut Tern) {
	let key = {
		let files = &app.session.files;
		let Some(root) = files.root() else {
			let pending = files.resolving_dir().map(|d| {
				d.file_name()
					.map_or_else(|| d.display().to_string(), |n| n.to_string_lossy().into_owned())
			});
			// "No folder" (dim, files.css) until a root shows; the folder's
			// name while its project is on its way.
			let name = app.tree.name;
			match pending.as_deref() {
				Some(p) => app.ui.set_text(name, p),
				None => app
					.ui
					.set_text(name, &stencil_i18n::tr!("files_carly.files_mod.no_folder")),
			}
			app.ui.toggle_class(name, "none", pending.is_none());
			if app.tree.head.is_some() {
				app.tree.head = None;
				let t = &app.tree;
				let (foot, meta, host) = (t.foot, t.meta, t.host);
				app.ui.set_attr(
					app.tree.body,
					"aria-label",
					stencil_i18n::tr!("files_carly.files_mod.files"),
				);
				app.ui.set_text(meta, "");
				app.ui.remove_class(foot, "on");
				app.ui.set_text(host, "");
				app.ui.remove_attr(host, "title");
			}
			return;
		};
		let host = app.session.host(root.key.host);
		let pinned = app
			.session
			.tab()
			.is_some_and(|t| files.pins.contains_key(&t.id));
		HeadKey {
			name: root.key.path.file_name().map_or_else(
				|| root.key.path.display().to_string(),
				|n| n.to_string_lossy().into_owned(),
			),
			host: host
				.filter(|h| !h.is_local())
				.map_or_default(|h| h.name.clone()),
			pinned,
			selected: root.shown().2.len(),
			live: root.live,
			offline: host
				.is_some_and(|h| !matches!(h.link.state, crate::session::hosts::HostState::Connected)),
			unreported: app
				.session
				.focused()
				.is_some_and(|p| p.body.is_program() && !p.dir.reported),
		}
	};
	if app.tree.head.as_ref() == Some(&key) {
		return;
	}
	let t = &app.tree;
	let (name, host, foot, meta, pin, root) = (t.name, t.host, t.foot, t.meta, t.pin, t.root);
	let ui = &mut app.ui;
	// A long name gives way in its middle (`.mid`): the head ends in the
	// ellipsis, the tail stays whole; `title` holds all of it.
	let tail = name_tail(&key.name);
	ui.toggle_class(name, "mid", tail.is_some());
	ui.remove_class(name, "none");
	if let Some(at) = tail {
		ui.clear_children(name);
		for (class, part) in [("h", &key.name[..at]), ("t", &key.name[at..])] {
			let span = ui.create(Tag::Span);
			ui.add_class(span, class);
			ui.append_text(span, part);
			ui.append(name, span);
		}
	} else {
		ui.set_text(name, &key.name);
	}
	ui.set_attr(name, "title", key.name.clone());
	// "Files · stencil": the tree says whose files it holds.
	ui.set_attr(
		t.body,
		"aria-label",
		stencil_i18n::tr!("files_carly.files_mod.files_name", name = key.name.as_str()),
	);
	ui.set_text(host, &key.host);
	ui.set_attr(host, "title", key.host.clone());
	ui.toggle_class(host, "on", !key.host.is_empty());
	ui.toggle_class(host, "off", key.offline);
	let meta_text = if key.selected > 1 {
		stencil_i18n::tr!(
			"files_carly.files_mod.count_selected",
			count = stencil_i18n::Arg::display(&key.selected)
		)
	} else if !key.live {
		stencil_i18n::tr!("files_carly.files_mod.not_live").into_owned()
	} else {
		String::new()
	};
	ui.set_text(meta, &meta_text);
	ui.toggle_class(foot, "on", !meta_text.is_empty());
	ui.set_attr(pin, "aria-pressed", if key.pinned { "true" } else { "false" });
	ui.toggle_class(pin, "on", key.pinned);
	ui.toggle_class(t.header, "pinned", key.pinned);
	let pin_title = if key.pinned {
		"Follow the focused block"
	} else if key.unreported {
		"Pin this folder · this block doesn't report its directory"
	} else {
		"Pin this folder"
	};
	ui.set_attr(pin, "title", pin_title);
	ui.toggle_class(root, "offline", key.offline);
	app.tree.head = Some(key);
}

/// Where root name `name`'s tail starts, the part the header keeps whole
/// when it cuts the name in its middle: its last word with the separator
/// before it (`-git` of `tern-files-git`) when that is 3 to 10 characters,
/// else its last 6; none for a name under 12 characters, cut at its end.
fn name_tail(name: &str) -> Option<usize> {
	let chars = name.chars().count();
	if chars < 12 {
		return None;
	}
	let word = name
		.rfind(['-', '_', '.', ' '])
		.filter(|&at| (3..=10).contains(&name[at..].chars().count()));
	word.or_else(|| name.char_indices().nth(chars - 6).map(|(at, _)| at))
}

/// Rebuilds the plugins' header buttons (`tern.files.button`) when they
/// changed: `.ft-plugin` buttons before More, shown with the other tools,
/// a click running the plugin's handler with the pane ([`plugin_input`]).
/// `--ft-pb` on the header counts them, for the name's fade.
fn sync_plugin_buttons(app: &mut Tern) {
	if app.tree.plugin_btns.as_slice() == app.plugins.files_buttons() {
		return;
	}
	let buttons = app.plugins.files_buttons().to_vec();
	let (host, header) = (app.tree.plugins, app.tree.header);
	let ui = &mut app.ui;
	ui.clear_children(host);
	for b in &buttons {
		let icon = stencil_surface::icons::named(&b.icon).unwrap_or(stencil_tern_icons::Icon::Puzzle);
		let button = ui!(ui, host =>
			<button class="icon-btn ft-hb ft-rv ft-plugin" data-plugin={b.plugin.clone()}
				data-id={b.id.clone()} title={b.title.clone()}
				aria-label={b.title.clone()}>{icon}</button>
		)
		.root;
		let (plugin, id) = (b.plugin.clone(), b.id.clone());
		ui.on(button, EventKind::Click, move |app: &mut Tern, _| {
			let files = plugin_input(app);
			crate::plugins::files_button(app, &plugin, &id, &files);
		});
	}
	ui.toggle_class(host, "on", !buttons.is_empty());
	ui.style(header).var("--ft-pb", buttons.len());
	app.tree.plugin_btns = buttons;
}

/// The pane as a plugin's header button sees it: the folder shown and its
/// host, the selection (else the cursor row) and the tab.
fn plugin_input(app: &Tern) -> crate::plugins::FilesInput {
	let root = app.session.files.root();
	crate::plugins::FilesInput {
		root:      root.map(|r| r.key.path.to_string_lossy().into_owned()),
		host:      root
			.and_then(|r| app.session.host(r.key.host))
			.map_or_default(|h| h.name.clone()),
		selection: ops::selection(app).map_or_default(|(_, paths)| {
			paths
				.iter()
				.map(|p| p.to_string_lossy().into_owned())
				.collect()
		}),
		tab:       match tab(app) {
			FilesTab::Files => "files",
			FilesTab::Changes => "changes",
			FilesTab::Refs => "refs",
		},
	}
}

/// The filter row: shown while typed in or focused; the count on its
/// right (`Indexing 212k` while the index builds, then the matches).
fn sync_filter(app: &mut Tern) {
	let (filter, input, count) = (app.tree.filter, app.tree.input, app.tree.count);
	let info = app
		.session
		.files
		.root()
		.and_then(|r| r.filter.as_ref())
		.map(|f| {
			let text = if !f.done && f.indexed > 0 {
				stencil_i18n::tr!(
					"files_carly.files_mod.indexing_count",
					count = compact_count(f.indexed)
				)
			} else if f.answered {
				f.total.to_string()
			} else {
				String::new()
			};
			(f.query.clone(), text)
		});
	let focused = app.ui.focused() == Some(input);
	let on = focused || info.is_some() || app.tree.filter_on;
	if on {
		app.ui.remove_attr(filter, "hidden");
	} else {
		app.ui.set_attr(filter, "hidden", true);
	}
	let text = info.as_ref().map_or_default(|(_, t)| t.as_str());
	app.ui.set_text(count, text);
	if info.is_none() && !focused && !app.ui.input_value(input).is_empty() {
		app.ui.set_input_value(input, "");
	}
}

/// `212k` for 212 345.
fn compact_count(n: u32) -> String {
	if n >= 1_000_000 {
		format!("{:.1}M", f64::from(n) / 1e6)
	} else if n >= 10_000 {
		format!("{}k", n / 1000)
	} else {
		n.to_string()
	}
}

/// Fills the rows again when anything they show changed (`all`: every row).
pub fn sync_rows(app: &mut Tern, all: bool) {
	let _span = tracing::trace_span!("file_rows", all).entered();
	// How the rows moved plays with the fill that shows it or not at all.
	let moved = app
		.session
		.files
		.root_mut()
		.map_or_default(|r| std::mem::take(&mut r.moved));
	let Some(key) = rows_key(app) else {
		return;
	};
	let changed = app.tree.shown != Some(key);
	if !changed && !all {
		return;
	}
	let layout_changed = app
		.tree
		.shown
		.is_none_or(|s| s.flat != key.flat || s.root != key.root || s.filter != key.filter);
	// Only the same rows changing move: not a root switch or the filter
	// coming or going.
	let same = app
		.tree
		.shown
		.is_some_and(|s| s.root == key.root && s.filter == key.filter && key.filter.is_none());
	// Nor a fold a key made: keys never animate.
	app.tree.motion = (same && layout_changed && !app.tree.keyed)
		.then(|| rows::Motion::new(moved))
		.flatten();
	app.tree.shown = Some(key);
	rows::fill(app, all || changed, layout_changed);
}

/// Everything the rows show, as a comparable key.
fn rows_key(app: &Tern) -> Option<RowsKey> {
	let files = &app.session.files;
	let root = files.root()?;
	let (tree, flat, sel) = root.shown();
	let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
	let mut mix = |v: u64| {
		hash ^= v;
		hash = hash.wrapping_mul(0x100_0000_01b3);
	};
	for row in flat.rows() {
		if sel.contains(&row.tail) {
			mix(u64::from(row.tail.0));
		}
	}
	mix(sel.cursor().map_or(u64::MAX, |c| u64::from(c.0)));
	let mut marks: u64 = here(app).map_or_default(|n| u64::from(n.0) + 1);
	marks = marks.wrapping_mul(31).wrapping_add(app.session.version);
	marks = marks
		.wrapping_mul(31)
		.wrapping_add(files.cut.as_ref().map_or_default(|(_, c)| c.len() as u64));
	Some(RowsKey {
		root: files.roots.len(),
		tree: tree.generation(),
		flat: flat.generation(),
		sel: hash,
		filter: root
			.filter
			.as_ref()
			.filter(|f| f.answered)
			.map(|f| f.generation),
		focused: has_focus(app),
		marks,
		repaint: root.repaint,
	})
}

/// The least time (ms) skeleton rows stay once they show.
const SKELETON_HOLD_MS: f64 = 300.0;

/// The state card over the body: loading skeleton, empty, nothing to
/// follow, no match.
fn sync_card(app: &mut Tern) {
	/// The skeleton rows' delay (files.css `.ft-skel`), so a quick listing
	/// never flashes them.
	const SKELETON_DELAY_MS: f64 = 120.0;
	/// Card kinds.
	const NONE: u8 = 0;
	const LOADING: u8 = 1;
	const EMPTY: u8 = 2;
	const NOTHING: u8 = 3;
	const NO_MATCH: u8 = 4;
	let files = &app.session.files;
	let card = match files.root() {
		// A folder is chosen and its project is on its way: loading, not
		// "No folder".
		None if files.resolving_dir().is_some() => (LOADING, String::new()),
		None => (NOTHING, String::new()),
		// The pane slides away from it on the Files tab ([`unreadable`]);
		// the git tabs cover the card.
		Some(r) if r.failed() => (NONE, String::new()),
		Some(r) if !r.loaded() => (LOADING, String::new()),
		Some(r)
			if r
				.filter
				.as_ref()
				.is_some_and(|f| f.answered && f.total == 0 && f.done) =>
		{
			(NO_MATCH, r.filter.as_ref().map_or_default(|f| f.query.clone()))
		},
		Some(r) if r.flat.is_empty() && !r.filtering() => (EMPTY, String::new()),
		Some(_) => (NONE, String::new()),
	};
	let now = app.ui.now;
	let was_loading = app.tree.card.as_ref().is_some_and(|c| c.0 == LOADING);
	if was_loading && card.0 != LOADING {
		// A skeleton that has shown stays long enough to read as a state,
		// not a flicker; a sync after the hold swaps it.
		let shown = app
			.tree
			.loading_at
			.map_or(f64::MAX, |at| now - at - SKELETON_DELAY_MS);
		if shown > 0.0 && shown < SKELETON_HOLD_MS {
			app.ui.after(SKELETON_HOLD_MS - shown, |app: &mut Tern| {
				sync_card(app);
				app.render();
			});
			return;
		}
	}
	if app.tree.card.as_ref() == Some(&card) {
		return;
	}
	app.tree.loading_at = (card.0 == LOADING).then_some(now);
	let state = app.tree.state;
	let ui = &mut app.ui;
	ui.clear_children(state);
	ui.toggle_class(state, "on", card.0 != NONE);
	match card.0 {
		LOADING => {
			// Irregular widths, as names are (an even ramp reads generated).
			for w in [46.0, 62.0, 38.0, 55.0, 70.0, 42.0] {
				let row = ui!(ui, state => <div class="ft-skel"><span class="sk-ic"/><span class="sk-l"/></div>).root;
				ui.style(row).var("--w", Length::Percent(w));
			}
		},
		EMPTY => {
			ui!(ui, state =>
				<div class="ft-calm">
					<div class="ft-calm-t">{stencil_i18n::tr!("files_carly.files_mod.this_folder_is_empty")}</div>
					<button class="btn sm" on:click={|app: &mut Tern, _| ops::new_entry(app, false)}><i:file-plus/>{stencil_i18n::tr!("files_carly.files_mod.new_file")}</button>
				</div>
			);
		},
		NOTHING => {
			ui!(ui, state =>
				<div class="ft-calm">
					<div class="ft-calm-t">{stencil_i18n::tr!("files_carly.files_mod.no_folder")}</div>
					<button class="btn sm" on:click={|app: &mut Tern, _| open_folder(app)}><i:folder-go/>{stencil_i18n::tr!("files_carly.files_mod.open_folder")}</button>
				</div>
			);
		},
		NO_MATCH => {
			let q = card.1.clone();
			ui!(ui, state =>
				<div class="ft-nomatch">
					<div class="ft-nomatch-t">{stencil_i18n::tr!("files_carly.files_mod.no_files_match")}<em>{q}</em></div>
					<div class="ft-nomatch-h"><Kbd key="esc"/>{stencil_i18n::tr!("files_carly.files_mod.clears_the_filter")}</div>
				</div>
			);
		},
		_ => {},
	}
	app.tree.card = Some(card);
}

/// Scrolls row `i` into view (centered when it is more than a page away).
pub fn scroll_to(app: &mut Tern, i: usize, center: bool) {
	bring_into_view(app, i, center);
	// The body moved without a scroll event: the pinned stack follows
	// now, not a frame late.
	rows::scrolled(app);
}

/// Scrolls the body so row `i` shows (centered when it is more than a page
/// away and `center`), clear of the pinned stack; the rows follow on the
/// next fill.
fn bring_into_view(app: &mut Tern, i: usize, center: bool) {
	let Tern { ui, tree, .. } = app;
	if let Some(items) = tree.items
		&& i < ui.items_len(items)
	{
		ui.flush();
		let v = vrows::visible(ui, items, tree.body);
		let far = i + v.len() < v.start || i > v.end + v.len();
		let block = if center && far {
			ScrollBlock::Center
		} else {
			ScrollBlock::Nearest
		};
		ui.reveal_item(items, i, block);
	}
	clear_path(app, i);
}

/// Rows under the path line are hidden: brings row `i` out below it,
/// unless the line names it (the line comes and goes as the body scrolls,
/// so this settles in a step or two).
fn clear_path(app: &mut Tern, i: usize) {
	let Some(root) = app.session.files.root() else {
		return;
	};
	let flat = root.shown().1;
	let body = app.tree.body;
	let row_h = stencil_kit::TREE_ROW;
	let top = i as f32 * row_h;
	let z = zoom::factor(app);
	for _ in 0..3 {
		let scroll = app.ui.node(body).scroll[1] / z;
		let named = rows::folders(flat, scroll, row_h);
		let bottom = if named.is_empty() { 0.0 } else { row_h };
		if named.contains(&i) || top >= scroll + bottom - 0.5 {
			return;
		}
		app.ui.set_scroll(body, 0.0, (top - bottom).max(0.0) * z);
	}
}

/// Opens a file row (`how` per the gesture) or toggles a folder row. A
/// glimpse opens from the pane, whose presses leave it open
/// ([`super::glimpse::set_invoker`]); `focus_editor` focuses it.
pub fn activate(app: &mut Tern, i: usize, how: file::Where, focus_editor: bool) {
	let Some((host, path, dir)) = row_path(app, i) else {
		return;
	};
	if dir {
		input::toggle_row(app, i, false);
		return;
	}
	if how == file::Where::Glimpse {
		super::glimpse::set_invoker(app, app.tree.root);
	}
	let open = file::Open::new(FileRef { host, path }, how);
	let opened = file::open_from(app, open, crate::plugins::Origin::Files).block();
	match opened {
		Some(id) if focus_editor && how == file::Where::Glimpse => {
			app.session.focus(id);
			app.render();
		},
		Some(_) if !focus_editor => focus_rows(app),
		_ => {},
	}
}

/// Row `i`, a file, shows in the glimpse when one shows a file (the cursor
/// moving through the tree with a file glimpsed).
pub fn follow_glimpse(app: &mut Tern, i: usize) {
	let glimpsing = app
		.session
		.glimpse()
		.and_then(|g| app.session.pane(g.pane))
		.is_some_and(|p| p.file().is_some());
	if glimpsing && matches!(row_path(app, i), Some((_, _, false))) {
		activate(app, i, file::Where::Glimpse, false);
	}
}

/// Row `i`'s host, absolute path (its chain's last folder) and whether it
/// is a folder.
pub fn row_path(app: &Tern, i: usize) -> Option<(hosts::HostId, PathBuf, bool)> {
	let root = app.session.files.root()?;
	let (tree, flat, _) = root.shown();
	let row = flat.get(i)?;
	let node = match app.tree.segment {
		Some((r, n, _)) if r == i && !root.filtering() && tree.is_live(n) => n,
		_ => row.tail,
	};
	Some((root.key.host, root.abs(&tree.rel(node)), tree.kind(node).is_dir()))
}

/// Toggles the active tab's pin (pinning the shown root).
pub fn toggle_pin(app: &mut Tern) {
	let Some(tab) = app.session.tab().map(|t| t.id) else {
		return;
	};
	if app.session.files.pins.contains_key(&tab) {
		filetree::pin(&mut app.session, None);
	} else if let Some(key) = app.session.files.root().map(|r| r.key.clone()) {
		filetree::pin(&mut app.session, Some(key));
	}
	app.render();
}

/// Collapses every folder (⌘←).
pub fn collapse_all(app: &mut Tern) {
	let view = filetree::view_of(&app.session.settings.file_tree);
	if let Some(root) = app.session.files.root_mut() {
		root.filter = None;
		let mut stack = vec![root.tree.root()];
		while let Some(at) = stack.pop() {
			for j in 0..root.tree.kids(at).len() {
				let kid = root.tree.kids(at)[j];
				if root.tree.is_open(kid) {
					root.tree.set_open(kid, false);
					stack.push(kid);
				}
			}
		}
		root.rebuild(view);
		root.sel.clear();
	}
	app.session.files.generation += 1;
	app.render();
}

/// Picks a local folder and pins it (Open folder…).
pub fn open_folder(app: &mut Tern) {
	let dialog = stencil_system::OpenDialog {
		title: Some(stencil_i18n::tr!("files_carly.files_mod.open_folder_2").into_owned()),
		button: Some(stencil_i18n::tr!("files_carly.files_mod.open").into_owned()),
		pick: stencil_system::Pick::Directories,
		..stencil_system::OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, |app: &mut Tern, result| {
			if let stencil_system::DialogResult::Open { files, .. } = result
				&& let Some(path) = files.into_iter().next()
			{
				open_dir(app, &FileRef { host: hosts::LOCAL, path });
			}
		});
}

/// Shows directory `dir` in the tree: revealed and selected when it is
/// under the shown root, else pinned as the tab's root (a directory given
/// to `view::file::open`, Open folder…).
pub fn open_dir(app: &mut Tern, dir: &FileRef) {
	set_open(app, true);
	filetree::set_tab(&mut app.session, FilesTab::Files);
	let under = app
		.session
		.files
		.root()
		.and_then(|r| filetree::under_root(r, dir.host, &dir.path));
	match under {
		Some(rel) if !rel.is_empty() => filetree::reveal(&mut app.session, rel, true),
		Some(_) => {},
		None => {
			filetree::pin(&mut app.session, Some(RootKey { host: dir.host, path: dir.path.clone() }));
		},
	}
	app.render();
	focus_rows(app);
}

/// Reveals the active editor block's file (`focus`: and focuses the
/// tree); auto-reveal passes `false`.
pub fn reveal_active(app: &mut Tern, focus: bool) {
	let Some(file) = app.session.active_file() else {
		return;
	};
	reveal_path(app, file.host, &file.path, focus);
}

/// Reveals the focused block's directory (Files: Reveal directory).
pub fn reveal_cwd(app: &mut Tern) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let (host, dir) = (hosts::host_of(pane.id), pane.dir.path.clone());
	reveal_path(app, host, &dir, true);
}

/// Reveals `path` on `host` when it is under the shown root; outside a
/// pinned root, says so.
fn reveal_path(app: &mut Tern, host: hosts::HostId, path: &Path, focus: bool) {
	set_open(app, true);
	if focus {
		filetree::set_tab(&mut app.session, FilesTab::Files);
	}
	app.render();
	let under = app
		.session
		.files
		.root()
		.and_then(|r| filetree::under_root(r, host, path));
	match under {
		Some(rel) => {
			filetree::reveal(&mut app.session, rel, focus);
			app.render();
			if focus {
				focus_rows(app);
			}
		},
		None if focus => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&stencil_i18n::tr!("files_carly.files_mod.outside_the_pinned_folder"),
				&stencil_i18n::tr!("files_carly.files_mod.files_pin_folder_follow_block_unpins_it"),
			);
		},
		None => {},
	}
}

/// Auto-reveal: the active editor block's file changed (checked on every
/// sync, so a click into another editor block reveals at once).
fn auto_reveal(app: &mut Tern) {
	if !app.session.settings.file_tree.reveal || has_focus(app) {
		return;
	}
	let Some(file) = app.session.active_file() else {
		return;
	};
	if app.tree.revealed.as_ref() == Some(&file) {
		return;
	}
	app.tree.revealed = Some(file.clone());
	let Some(root) = app.session.files.root() else {
		return;
	};
	let Some(rel) = filetree::under_root(root, file.host, &file.path) else {
		return;
	};
	// Not into ignored folders, nor ones collapsed in the last 2 s.
	let (node, _) = root.tree.nearest(&rel);
	let mut at = node;
	while at != NodeIx::NONE && at != root.tree.root() {
		if root
			.tree
			.flags(at)
			.has(stencil_files::listing::Flags::IGNORED)
			|| root
				.collapsed_at
				.get(&at)
				.is_some_and(|&t| app.ui.now - t < 2000.0)
		{
			return;
		}
		at = root.tree.parent(at);
	}
	filetree::reveal(&mut app.session, rel, false);
}

/// Applies the engines' answers; re-syncs only the pane (and the blocks
/// that follow a moved or trashed file).
pub fn poll(app: &mut Tern) {
	let _span = tracing::trace_span!("files_poll").entered();
	let start = stencil_window::perf::thread_cpu_ms();
	let answer = |app: &Tern| {
		let filter = app.session.files.root().and_then(|r| r.filter.as_ref());
		filter.map(|f| (f.generation, f.answered, f.total, f.indexed, f.done))
	};
	let before = answer(app);
	let Some(effects) = filetree::poll(&mut app.session) else {
		return;
	};
	let mut render = false;
	for effect in effects {
		match effect {
			Effect::Toast { text, sub, error, undo } => {
				ops::toast(app, &text, &sub, error, undo);
			},
			Effect::Scroll(i) => app.session.files.pending_scroll = Some(i),
			Effect::Restored => {
				let to = app.session.files.root().map_or_default(|r| r.scroll) * zoom::factor(app);
				let body = app.tree.body;
				app.ui.set_scroll(body, 0.0, to);
			},
			Effect::Moved(host, from, to) => {
				file::moved(app, &FileRef { host, path: from }, &FileRef { host, path: to });
				render = true;
			},
			Effect::Removed(host, path) => {
				file::removed(app, &FileRef { host, path });
				render = true;
			},
			Effect::Preview(host, path) => {
				file::open(app, file::Open::new(FileRef { host, path }, file::Where::Preview));
				render = true;
			},
			Effect::Rename(path) => ops::rename_path(app, &path),
		}
	}
	if render {
		app.render();
	} else if (app.tree.mounted && is_open(app)) || phone::is_open(app) {
		sync(app);
	}
	if let Some(now) = answer(app)
		&& now.1
		&& Some(now) != before
	{
		app.tree.apply_ms = stencil_window::perf::thread_cpu_ms() - start;
	}
}

/// Asks for a closed folder's listing when the pointer rests on it
/// (hover prefetch hides one round trip).
pub fn prefetch(app: &mut Tern, node: NodeIx) {
	let Some(root) = app.session.files.root() else {
		return;
	};
	// The folder may have gone since the hover (a re-listing freed it).
	if root.filtering()
		|| !root.tree.is_live(node)
		|| root.tree.load(node) != Load::Unloaded
		|| !root.tree.kind(node).is_dir()
	{
		return;
	}
	app.session.files.list(node, Prio::Prefetch);
}
