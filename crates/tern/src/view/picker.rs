//! Quick pickers on the palette's glass, one open at a time:
//!
//! - **Change interface style**: the layout, the material (Liquid Glass, clear
//!   or solid) and the density (islands or compact). Arrowing previews the
//!   highlighted option across the whole window, ↵ (or a click) keeps it, Esc
//!   or a press outside restores what was there.
//! - **Go to directory** (⇧⌘G) and **Insert path** (⌥⌘P): one file browser
//!   ([`crate::browse`]) with two entry points. It starts in the focused pane's
//!   directory. With no query it lists the directory's children; typing
//!   fuzzy-matches across the tree under it (walked in the background, bounded,
//!   `.gitignore`-aware) with the hits marked by tint. `/` or ⇥ descends into
//!   the highlighted directory, `..` or ⌫ on an empty query goes up, `~` goes
//!   home. Go to directory lists directories and ↵ opens a tab whose shell
//!   starts there (⌘↵ a split). Insert path lists files too, opens under the
//!   terminal cursor without dimming the window, and ↵ types the shell-quoted
//!   path at the cursor (bracketed paste when the program asked for it),
//!   relative to the pane's directory when it is inside it. In a pane on a
//!   remote host both browse that host's files through its daemon
//!   ([`browse::Source`]) and name the host in the field and the path line.
//! - **Move pane to tab…**: the session's other tabs, a new tab, then the other
//!   sessions' tabs on the focused pane's host (`Session › tab`); ↵ moves the
//!   focused pane there (the keyboard twin of dropping a pane on a tab).
//! - **Move pane to session…**: the other sessions on the focused pane's host;
//!   ↵ moves the pane into a new tab there (the keyboard twin of dropping a
//!   pane on a session).
//! - **Picture in picture over…**: every split block of every tab on the
//!   focused block's host; ↵ floats the focused block over it (bottom right).
//! - **Plugin questions** ([`ask`], a plugin's `cx:pick` and `cx:prompt`): the
//!   plugin's items to choose from, or a line to type, over the focused pane
//!   without dimming the window. The answer goes back to the plugin; closing
//!   the picker any other way answers `None`.
//!
//! Paths are mono: the parent dim, the name strong.

use std::{
	borrow::Cow,
	path::{Path, PathBuf},
	rc::Rc,
};

use stencil_icons::Icon;
use stencil_kit::{Kbd, Theme, fuzzy::fuzzy};
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, ScrollBlock, Ui,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_window::grammar::Grammar;

use super::{Tern, deck, palette::mark_hits};
use crate::{
	browse::{self, Entry, Listing, Source},
	layout::Axis,
	session::display_path,
	settings::{Density, Layout, Material},
};

/// Most rows listed for a query.
const LIMIT: usize = 200;

/// The window's look: what Change interface style picks from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
	/// The chrome.
	pub layout:   Layout,
	/// Glass, clear or solid surfaces.
	pub material: Material,
	/// Pane cards or flush panes.
	pub density:  Density,
}

impl Style {
	/// The style the settings hold.
	const fn of(app: &Tern) -> Self {
		let s = &app.session.settings;
		Self { layout: s.layout, material: s.material, density: s.density }
	}

	/// This style with `option` applied.
	const fn with(self, option: StyleOption) -> Self {
		match option {
			StyleOption::Layout(layout) => Self { layout, ..self },
			StyleOption::Material(material) => Self { material, ..self },
			StyleOption::Density(density) => Self { density, ..self },
		}
	}

	/// Whether `option` is this style's.
	fn has(self, option: StyleOption) -> bool {
		self.with(option) == self
	}
}

/// One choice of Change interface style, by its word (`style islands`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum StyleOption {
	/// A layout.
	#[op("{layout}")]
	Layout(Layout),
	/// A material.
	#[op("{material}")]
	Material(Material),
	/// A density.
	#[op("{density}")]
	Density(Density),
}

/// Which way into the file browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browse {
	/// Go to directory: directories; ↵ opens a tab there.
	Goto,
	/// Insert path: files and directories; ↵ types the path.
	Insert,
}

/// A plugin's question ([`ask`]).
pub struct Ask {
	/// The empty field's hint, also the card's accessible name.
	pub placeholder: String,
	/// The field's leading icon.
	pub icon:        Icon,
	/// What ↵ does, in the key legend (`create branch`).
	pub action:      String,
	/// What it asks for.
	pub question:    Question,
}

/// What a plugin asks for.
pub enum Question {
	/// One of these items, filtered by what is typed.
	Items(Vec<Item>),
	/// A line of text, starting as this (selected).
	Text(String),
}

/// One choice of a plugin's picker.
#[derive(Clone, Debug)]
pub struct Item {
	/// What the row says; the query filters on it.
	pub label:   String,
	/// Dim text after the label.
	pub detail:  String,
	/// The heading over a run of items in the same group (empty: none).
	pub group:   String,
	/// The row's icon.
	pub icon:    Icon,
	/// Checked as the current choice.
	pub current: bool,
}

/// What the user answered a plugin's question with.
pub enum Answer {
	/// The item at this index of [`Question::Items`].
	Item(usize),
	/// The text typed for [`Question::Text`].
	Text(String),
}

/// Takes the answer to a plugin's question once its picker closes: `None`
/// when it was dismissed (Esc, a press outside, another picker or the
/// palette taking its place).
pub type Reply = Box<dyn FnOnce(Option<Answer>)>;

/// What the open picker picks.
#[derive(Clone, Debug)]
enum Mode {
	/// Change interface style; the style to restore on Esc.
	Style(Style),
	/// The file browser.
	Browse {
		/// Which way in.
		kind:   Browse,
		/// The directory browsed.
		dir:    PathBuf,
		/// The focused pane's directory (Insert path makes paths relative
		/// to it).
		origin: PathBuf,
		/// The pane a path is typed into.
		pane:   u64,
	},
	/// Move pane `0` to a tab.
	MoveTo(u64),
	/// Move pane `0` to a session.
	MoveToSession(u64),
	/// Float pane `0` over a block.
	PipOver(u64),
	/// A plugin's items ([`Question::Items`]).
	Items(Rc<[Item]>),
	/// A plugin's line of text ([`Question::Text`]): the field, no list.
	Text,
}

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
enum Pick {
	/// Apply a style option.
	Style(StyleOption),
	/// The browsed directory itself.
	Here,
	/// Its parent.
	Up,
	/// A file or directory under it.
	Entry(Entry),
	/// Tab `0` (an index into the session's tabs).
	Tab(usize),
	/// A new tab.
	NewTab,
	/// A new tab in space `0`.
	Space(u64),
	/// Block `0` (a split pane of some tab).
	Block(u64),
	/// A plugin's item `0` (an index into [`Mode::Items`]).
	Item(usize),
}

/// One listed row.
struct Row {
	/// What choosing it does.
	pick:  Pick,
	/// Group heading it lists under (empty: none).
	group: Cow<'static, str>,
	/// Leading icon.
	icon:  Icon,
	/// Dim leading part of the label (a path's parent).
	dim:   String,
	/// The label's strong part.
	label: String,
	/// Matched char indices into `dim` + `label`.
	hits:  Vec<usize>,
	/// Trailing detail.
	sub:   String,
	/// Shows a check (the current style option).
	check: bool,
	/// A deck instead of the icon (tabs).
	deck:  Option<deck::Deck>,
}

/// The mounted picker and its state.
#[derive(Default)]
pub struct Picker {
	/// `#pick`, the backdrop; `[hidden]` while closed.
	root:     NodeId,
	/// The glass card.
	card:     NodeId,
	/// The leading icon slot.
	icon:     NodeId,
	/// The query field.
	input:    NodeId,
	/// The browsed directory line.
	path:     NodeId,
	/// The scrolling list.
	list:     NodeId,
	/// The key legend.
	foot:     NodeId,
	/// What it picks (`None`: closed).
	mode:     Option<Mode>,
	/// Selected row.
	sel:      usize,
	/// Row picks in list order.
	picks:    Vec<Pick>,
	/// `.ck-item` rows, parallel to `picks`.
	rows:     Vec<NodeId>,
	/// The browsed directory's children.
	children: Vec<Entry>,
	/// Where the browsed files are.
	source:   Source,
	/// The children arriving (a remote host answers later).
	listing:  Option<Listing>,
	/// The host named on the path line (remote panes), with its separator.
	host:     String,
	/// The background walk under it.
	walk:     Option<Listing>,
	/// What the walk found so far.
	walked:   Vec<Entry>,
	/// The walk still runs.
	walking:  bool,
	/// Where focus was before it opened ([`super::stage::return_focus`]).
	restore:  Option<NodeId>,
	/// The window has glass (`html.glass`, set at boot outside headless
	/// runs), which the solid material takes off.
	glass:    bool,
	/// The opacity and appearance the glass alpha was set for.
	alpha:    Option<(u8, bool)>,
	/// Takes the answer to a plugin's question ([`ask`]).
	reply:    Option<Reply>,
}

/// Mounts the hidden picker into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="pick" class="tn-pick" hidden on:pointerdown={|app: &mut Tern, ev| if ev.target == app.picker.root { cancel(app); }}>
			<div ref=card class="cmdk tn-cmdk tn-pk" role="dialog" aria-label="Picker">
				<div class="ck-top">
					<span ref=icon class="tn-pk-ic"/>
					<input ref=input autocomplete="off" spellcheck="false" aria-label="Filter"
						on:input={|app: &mut Tern, _| query_changed(app)}
						on:keydown={keydown}/>
					<Kbd key="esc"/>
				</div>
				<div ref=path class="tn-pk-path"/>
				<div ref=list class="ck-list tn-pl-list" role="listbox" aria-label="Choices"></div>
				<div ref=foot class="ck-foot"/>
			</div>
		</div>
	);
	app.picker = Picker {
		root: r.root,
		card: r.card,
		icon: r.icon,
		input: r.input,
		path: r.path,
		list: r.list,
		foot: r.foot,
		..Picker::default()
	};
}

/// Applies the interface style's material, density and opacity to `<html>`.
///
/// `mat-glass`/`mat-clear`/`mat-solid` (solid takes `glass` off, so the kit
/// paints its opaque surfaces over the window's material),
/// `dense-compact`/`dense-islands` (`styles/style.css`), `chosen-glass`
/// while the user chose a see-through window
/// ([`crate::settings::Settings::translucency_chosen`]), which keeps it
/// see-through under Reduce Transparency, and the glass's alpha for the
/// opacity (`--tn-panel-a`/`--tn-page-a`, `styles/themes.css`).
/// The window's backdrop follows in `Doc::sync` (`view::window`).
pub fn sync_style(app: &mut Tern) {
	let s = &app.session.settings;
	let (material, islands) = (s.material, s.density == Density::Islands);
	let chosen = s.translucency_chosen();
	let alpha = (s.opacity, app.theme == Theme::Dark);
	let html = app.ui.root();
	let ui = &mut app.ui;
	if ui.has_class(html, "glass") {
		app.picker.glass = true;
	}
	ui.toggle_class(html, "glass", app.picker.glass && material != Material::Solid);
	ui.toggle_class(html, "mat-glass", material == Material::Glass);
	ui.toggle_class(html, "mat-clear", material == Material::Clear);
	ui.toggle_class(html, "mat-solid", material == Material::Solid);
	ui.toggle_class(html, "chosen-glass", chosen);
	ui.toggle_class(html, "dense-islands", islands);
	ui.toggle_class(html, "dense-compact", !islands);
	if app.picker.alpha != Some(alpha) {
		app.picker.alpha = Some(alpha);
		let (panel, page) = glass_alpha(alpha.0, alpha.1);
		ui.style(html)
			.var("--tn-panel-a", panel)
			.var("--tn-page-a", page);
	}
}

/// The glass's panel and page alpha for `opacity` (%) in the dark or light
/// appearance. Dark takes the opacity as is (black at .6); light
/// paper lifts it halfway to opaque (.6 → .8), since the desktop washes it
/// out sooner. The page's transparency follows the panel's, stretched by the
/// default look's ratio (a .38 page under a .6 dark panel, .62 under .8
/// light), so 100 % is opaque everywhere.
fn glass_alpha(opacity: u8, dark: bool) -> (f32, f32) {
	let o = f32::from(opacity.min(100)) / 100.0;
	let (panel, stretch) = if dark {
		(o, 0.62 / 0.4)
	} else {
		(1.0 - (1.0 - o) / 2.0, 0.38 / 0.2)
	};
	(panel, (1.0 - (1.0 - panel) * stretch).max(0.0))
}

/// Whether a picker shows.
pub const fn is_open(app: &Tern) -> bool {
	app.picker.mode.is_some()
}

/// Opens Change interface style on the current style.
pub fn open_style(app: &mut Tern) {
	let before = Style::of(app);
	open(
		app,
		Mode::Style(before),
		Icon::Layers,
		"Change interface style",
		"Layout, material, density…",
	);
	legend(app, &[(&["↑", "↓"], "preview"), (&["↵"], "keep"), (&["esc"], "restore")]);
}

/// Opens the file browser `kind` in the focused pane's directory.
pub fn open_browse(app: &mut Tern, kind: Browse) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let (origin, id) = (pane.cwd.clone(), pane.id);
	let host = app.session.remote_host_of(id).map(|h| h.name.clone());
	let (icon, label, placeholder) = match kind {
		Browse::Goto => (Icon::Folder, "Go to directory", "Go to a directory"),
		Browse::Insert => (Icon::File, "Insert path", "Insert a path"),
	};
	let placeholder = match &host {
		Some(host) => format!("{placeholder} on {host}…"),
		None => format!("{placeholder}…"),
	};
	let mode = Mode::Browse { kind, dir: origin.clone(), origin, pane: id };
	open(app, mode, icon, label, &placeholder);
	app.picker.source = app.session.source_of(id);
	app.picker.host = host.map_or_default(|h| format!("{h}:"));
	let root = app.picker.root;
	app.ui
		.toggle_class(root, "anchored", kind == Browse::Insert);
	match kind {
		Browse::Goto => legend(app, &[
			(&["/"], "open folder"),
			(&["⌫"], "up"),
			(&["↵"], "new tab"),
			(&["⌘", "↵"], "split"),
		]),
		Browse::Insert => legend(app, &[(&["/"], "open folder"), (&["⌫"], "up"), (&["↵"], "insert")]),
	}
	enter_dir(app, None);
	if kind == Browse::Insert {
		place_at_cursor(app);
	}
}

/// Opens Move pane to tab for the focused pane.
pub fn open_move(app: &mut Tern) {
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	open(app, Mode::MoveTo(pane), Icon::Split, "Move pane to tab", "Move the pane to…");
	legend(app, &[(&["↑", "↓"], "choose"), (&["↵"], "move"), (&["esc"], "cancel")]);
}

/// Opens Move pane to session for the focused pane.
pub fn open_move_to_session(app: &mut Tern) {
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	let mode = Mode::MoveToSession(pane);
	open(app, mode, Icon::Layers, "Move pane to session", "Move the pane to a new tab in…");
	legend(app, &[(&["↑", "↓"], "choose"), (&["↵"], "move"), (&["esc"], "cancel")]);
}

/// Opens Picture in picture over… for the focused block.
pub fn open_pip_over(app: &mut Tern) {
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	open(app, Mode::PipOver(pane), Icon::Pip, "Picture in picture over", "Float the block over…");
	legend(app, &[(&["↑", "↓"], "choose"), (&["↵"], "float"), (&["esc"], "cancel")]);
}

/// Asks a plugin's question over the focused pane; `reply` takes the answer
/// once the picker closes.
///
/// The card sits across the pane near its top and the window stays
/// undimmed; without a pane on screen it is centered over the dimmed window.
pub fn ask(app: &mut Tern, ask: Ask, reply: Reply) {
	let Ask { placeholder, icon, action, question } = ask;
	let (mode, value) = match question {
		Question::Items(items) => (Mode::Items(items.into()), None),
		Question::Text(value) => (Mode::Text, Some(value)),
	};
	let label = match (&value, placeholder.is_empty()) {
		(_, false) => placeholder.as_str(),
		(None, true) => "Choose",
		(Some(_), true) => "Enter text",
	};
	open(app, mode, icon, label, &placeholder);
	app.picker.reply = Some(reply);
	let (root, input, list) = (app.picker.root, app.picker.input, app.picker.list);
	match value {
		Some(value) => {
			app.ui.set_attr(list, "hidden", true);
			app.ui.set_input_value(input, &value);
			app.ui.select_input(input);
			legend(app, &[(&["↵"], &action), (&["esc"], "cancel")]);
		},
		None => legend(app, &[(&["↑", "↓"], "choose"), (&["↵"], &action), (&["esc"], "cancel")]),
	}
	app.ui.add_class(root, "anchored");
	if !app
		.session
		.focus_id()
		.is_some_and(|pane| place_over(app, pane))
	{
		app.ui.remove_class(root, "anchored");
	}
}

/// Shows the picker for `mode`.
fn open(app: &mut Tern, mode: Mode, icon: Icon, label: &str, placeholder: &str) {
	super::palette::close(app);
	super::menus::close(app);
	cancel(app);
	let restore = super::palette::opener(app);
	let p = &mut app.picker;
	p.restore = restore;
	let (root, card, icon_host, input, list, path) =
		(p.root, p.card, p.icon, p.input, p.list, p.path);
	p.mode = Some(mode);
	p.sel = 0;
	p.walk = None;
	p.listing = None;
	p.source = Source::Local;
	p.host.clear();
	p.walked.clear();
	p.children.clear();
	p.walking = false;
	let ui = &mut app.ui;
	ui.remove_attr(root, "hidden");
	ui.remove_class(root, "anchored");
	ui.remove_attr(list, "hidden");
	ui.set_style(card, "");
	ui.set_attr(card, "aria-label", label.to_owned());
	ui.clear_children(icon_host);
	Component::<Tern>::mount(icon, ui, icon_host);
	ui.set_attr(input, "placeholder", placeholder.to_owned());
	ui.set_input_value(input, "");
	ui.set_text(path, "");
	ui.set_attr(path, "hidden", true);
	ui.set_scroll(list, 0.0, 0.0);
	render(app);
	app.ui.focus(input);
}

/// Fills the key legend.
fn legend(app: &mut Tern, keys: &[(&[&str], &str)]) {
	let foot = app.picker.foot;
	let ui = &mut app.ui;
	ui.clear_children(foot);
	for (caps, what) in keys {
		let span = ui!(ui, foot => <span/>).root;
		for &cap in *caps {
			ui!(ui, span => <Kbd key={cap}/>);
		}
		ui.append_text(span, what);
	}
}

/// Closes the picker, restoring a previewed style; focus returns to the
/// focused pane.
pub fn cancel(app: &mut Tern) {
	if let Some(Mode::Style(before)) = app.picker.mode {
		apply(app, before);
	}
	close(app);
}

/// Hides the picker and stops its walk; focus returns to the focused pane.
fn close(app: &mut Tern) {
	if app.picker.mode.is_none() {
		return;
	}
	dismiss(app);
	app.render();
	let restore = app.picker.restore.take();
	super::stage::return_focus(app, restore);
}

/// Hides the picker, stops its walk and drops its focus without
/// refocusing a pane: for picks that change the tab first. Refocusing the
/// old pane here would queue a `FocusIn` that, delivered after the change,
/// makes a file block activate its own pane and revert it.
fn dismiss(app: &mut Tern) {
	if app.picker.mode.take().is_none() {
		return;
	}
	let root = app.picker.root;
	app.picker.walk = None;
	app.picker.listing = None;
	app.picker.walked.clear();
	app.ui.set_attr(root, "hidden", true);
	app.ui.blur();
	if let Some(reply) = app.picker.reply.take() {
		reply(None);
	}
}

/// Closes a plugin's picker with `answer` ([`ask`]).
fn answer(app: &mut Tern, answer: Answer) {
	let reply = app.picker.reply.take();
	close(app);
	if let Some(reply) = reply {
		reply(Some(answer));
	}
}

/// Types `query` into the open picker (automation): `/`-separated
/// segments descend like typing `/` after each, the rest is the query.
pub fn set_query(app: &mut Tern, query: &str) {
	let browsing = matches!(app.picker.mode, Some(Mode::Browse { .. }));
	let (dirs, rest) = match query.rsplit_once('/') {
		Some((dirs, rest)) if browsing => (dirs, rest),
		_ => ("", query),
	};
	for segment in dirs.split('/').filter(|s| !s.is_empty()) {
		let input = app.picker.input;
		app.ui.set_input_value(input, segment);
		query_changed(app);
		descend(app);
	}
	let input = app.picker.input;
	app.ui.set_input_value(input, rest);
	query_changed(app);
}

/// Moves the highlight `step` rows (automation; previews a style).
pub fn step(app: &mut Tern, step: isize) {
	let n = app.picker.rows.len();
	if n > 0 {
		app.picker.sel = (app.picker.sel as isize + step).rem_euclid(n as isize) as usize;
		select(app);
	}
}

/// Chooses the highlighted row, or answers a plugin's line of text with
/// what was typed.
pub fn choose_selected(app: &mut Tern, split: bool) {
	if matches!(app.picker.mode, Some(Mode::Text)) {
		let text = app.ui.input_value(app.picker.input).to_owned();
		answer(app, Answer::Text(text));
		return;
	}
	let sel = app.picker.sel;
	choose(app, sel, split);
}

/// Whether the picker is idle: the children arrived and no walk runs
/// (automation).
pub const fn settled(app: &Tern) -> bool {
	!app.picker.walking && app.picker.listing.is_none()
}

/// The picker's automation state: its mode, query, browsed directory and
/// highlighted row.
pub fn state(app: &Tern) -> Option<serde_json::Value> {
	let p = &app.picker;
	let mode = p.mode.as_ref()?;
	let (kind, dir) = match mode {
		Mode::Style(_) => ("style", None),
		Mode::Browse { kind: Browse::Goto, dir, .. } => ("goto", Some(display_path(dir))),
		Mode::Browse { kind: Browse::Insert, dir, .. } => ("insert", Some(display_path(dir))),
		Mode::MoveTo(_) => ("move", None),
		Mode::MoveToSession(_) => ("move-session", None),
		Mode::PipOver(_) => ("pip-over", None),
		Mode::Items(_) => ("pick", None),
		Mode::Text => ("prompt", None),
	};
	let selected = p.rows.get(p.sel).map(|&r| app.ui.text_content(r));
	Some(serde_json::json!({
		"mode": kind,
		"query": app.ui.input_value(p.input),
		"dir": dir,
		"rows": p.rows.len(),
		"walked": p.walked.len(),
		"selected": selected,
	}))
}

/// Takes the children and what the background walk found so far and
/// re-lists (called on wakes).
pub fn poll(app: &mut Tern) {
	if take_listed(app) {
		render(app);
	}
}

/// Takes the children and walk entries that arrived; true when the list
/// should be rebuilt.
fn take_listed(app: &mut Tern) -> bool {
	let mut relist = false;
	if let Some(listing) = &mut app.picker.listing {
		let (entries, done) = listing.drain();
		let (root, error) = (listing.root(), listing.error());
		if done {
			app.picker.listing = None;
		}
		relist |= done || !entries.is_empty();
		app.picker.children.extend(entries);
		browse::sort_entries(&mut app.picker.children);
		if let Some(root) = root {
			resolve_dir(app, root);
		}
		if let Some(error) = error {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Could not list the folder",
				&error,
			);
		}
	}
	let query = app.ui.input_value(app.picker.input).trim().to_owned();
	if let Some(walk) = &mut app.picker.walk {
		let (entries, done) = walk.drain();
		if done {
			app.picker.walking = false;
		}
		relist |= !query.is_empty() && (done || !entries.is_empty());
		app.picker.walked.extend(entries);
	}
	relist
}

/// The browsed directory as its host resolved it (a remote `~` becomes
/// the remote home): shown from now on.
fn resolve_dir(app: &mut Tern, root: PathBuf) {
	let Some(Mode::Browse { dir, .. }) = &mut app.picker.mode else {
		return;
	};
	if *dir == root {
		return;
	}
	dir.clone_from(&root);
	let (path, host) = (app.picker.path, app.picker.host.clone());
	fill_path(&mut app.ui, path, &host, &root);
}

// ---------------------------------------------------------------- browse

/// Starts browsing `to` (`None`: the current directory again): lists its
/// children and walks the tree under it; the query clears.
fn enter_dir(app: &mut Tern, to: Option<PathBuf>) {
	let wake = app.session.waker();
	let Some(Mode::Browse { kind, dir, .. }) = &mut app.picker.mode else {
		return;
	};
	if let Some(to) = to {
		*dir = to;
	}
	let (kind, dir) = (*kind, dir.clone());
	let dirs_only = kind == Browse::Goto;
	let source = &app.picker.source;
	app.picker.children.clear();
	app.picker.listing = Some(source.children(&dir, dirs_only));
	app.picker.walked.clear();
	app.picker.walking = true;
	app.picker.walk = Some(source.walk(&dir, dirs_only, wake));
	app.picker.sel = 0;
	let (input, path, host) = (app.picker.input, app.picker.path, app.picker.host.clone());
	app.ui.set_input_value(input, "");
	fill_path(&mut app.ui, path, &host, &dir);
	take_listed(app);
	render(app);
}

/// Writes directory `dir` as a mono path: the host (remote panes) and the
/// parent dim, the name strong.
fn fill_path(ui: &mut Ui<Tern>, line: NodeId, host: &str, dir: &Path) {
	ui.clear_children(line);
	ui.remove_attr(line, "hidden");
	let shown = display_path(dir);
	let (parent, name) = match shown.rsplit_once('/') {
		Some((parent, name)) if !name.is_empty() => (format!("{host}{parent}/"), name.to_owned()),
		_ => (host.to_owned(), shown.clone()),
	};
	ui!(ui, line => <span class="dim">{parent}</span>);
	ui!(ui, line => <span class="nm">{name}</span>);
	ui.set_attr(line, "title", format!("{host}{shown}"));
}

/// Descends into the highlighted directory; false when it is not one.
fn descend(app: &mut Tern) -> bool {
	let Some(Mode::Browse { dir, .. }) = &app.picker.mode else {
		return false;
	};
	let target = match app.picker.picks.get(app.picker.sel) {
		Some(Pick::Entry(e)) if e.dir => dir.join(&e.rel),
		Some(Pick::Up) => dir.parent().map_or_else(|| dir.clone(), Path::to_path_buf),
		_ => return false,
	};
	enter_dir(app, Some(target));
	true
}

/// Goes up to the browsed directory's parent.
fn up(app: &mut Tern) {
	let parent = match &app.picker.mode {
		Some(Mode::Browse { dir, .. }) => dir.parent().map(Path::to_path_buf),
		_ => None,
	};
	if let Some(parent) = parent {
		enter_dir(app, Some(parent));
	}
}

/// The input changed: `..` goes up, `~` goes home, else re-list.
fn query_changed(app: &mut Tern) {
	let query = app.ui.input_value(app.picker.input).to_owned();
	if matches!(app.picker.mode, Some(Mode::Browse { .. })) {
		match query.as_str() {
			".." | "../" => return up(app),
			"~" | "~/" => return enter_dir(app, Some(app.picker.source.home())),
			_ => {},
		}
	}
	app.picker.sel = 0;
	render(app);
}

/// The browser's rows for `query`: without one, the directory itself, its
/// parent and its children; with one, fuzzy hits across the walked tree
/// (the children until the walk delivers), best first.
fn browse_rows(p: &Picker, kind: Browse, dir: &Path, query: &str) -> Vec<Row> {
	let entry_row = |e: &Entry, hits: Vec<usize>| {
		let (dim, label) = match e.rel.rsplit_once('/') {
			Some((parent, name)) => (format!("{parent}/"), name.to_owned()),
			None => (String::new(), e.rel.clone()),
		};
		let label = if e.dir { format!("{label}/") } else { label };
		Row {
			pick: Pick::Entry(e.clone()),
			group: Cow::Borrowed(""),
			icon: if e.dir { Icon::Folder } else { Icon::File },
			dim,
			label,
			hits,
			sub: String::new(),
			check: false,
			deck: None,
		}
	};
	if query.is_empty() {
		let here = match kind {
			Browse::Goto => "Open here",
			Browse::Insert => "This directory",
		};
		let mut rows = vec![Row {
			pick:  Pick::Here,
			group: Cow::Borrowed(""),
			icon:  Icon::Check,
			dim:   String::new(),
			label: String::from(here),
			hits:  Vec::new(),
			sub:   display_path(dir),
			check: false,
			deck:  None,
		}];
		if let Some(parent) = dir.parent() {
			rows.push(Row {
				pick:  Pick::Up,
				group: Cow::Borrowed(""),
				icon:  Icon::Back,
				dim:   String::new(),
				label: String::from(".."),
				hits:  Vec::new(),
				sub:   display_path(parent),
				check: false,
				deck:  None,
			});
		}
		rows.extend(
			p.children
				.iter()
				.take(LIMIT)
				.map(|e| entry_row(e, Vec::new())),
		);
		return rows;
	}
	let pool = if p.walked.is_empty() {
		&p.children
	} else {
		&p.walked
	};
	let mut hits: Vec<(&Entry, Vec<usize>, f64)> = pool
		.iter()
		.filter_map(|e| fuzzy(query, &e.rel).map(|m| (e, m.hits, m.score)))
		.collect();
	hits.sort_by(|a, b| {
		b.2.total_cmp(&a.2)
			.then(a.0.rel.len().cmp(&b.0.rel.len()))
			.then(a.0.rel.cmp(&b.0.rel))
	});
	hits
		.into_iter()
		.take(LIMIT)
		.map(|(e, hits, _)| entry_row(e, hits))
		.collect()
}

/// Places the Insert path card under the focused pane's cursor (kept on
/// screen); without a visible cursor it stays centered.
fn place_at_cursor(app: &mut Tern) {
	let cursor = app
		.ui
		.query_all(".tn-pane.on .tv-cursor")
		.ok()
		.and_then(|nodes| nodes.first().copied());
	let Some(cursor) = cursor else {
		return;
	};
	let r = app.ui.rect(cursor);
	if r.w <= 0.0 && r.h <= 0.0 {
		return;
	}
	let size = app.ui.rect(app.picker.card);
	let [vw, vh] = app.ui.viewport;
	let left = r.x.min(vw - size.w - 12.0).max(12.0);
	let below = r.y + r.h + 6.0;
	let top = if below + size.h > vh - 12.0 {
		(r.y - size.h - 6.0).max(12.0)
	} else {
		below
	};
	place(app, left, top);
}

/// Places a plugin's question over pane `pane`: centered across it, a
/// little below its top, kept on screen. False when the pane isn't shown.
fn place_over(app: &mut Tern, pane: u64) -> bool {
	let Some(node) = app.stage.pane_root(pane) else {
		return false;
	};
	let r = app.ui.rect(node);
	if r.w <= 0.0 || r.h <= 0.0 {
		return false;
	}
	let size = app.ui.rect(app.picker.card);
	let [vw, vh] = app.ui.viewport;
	let left = (r.x + (r.w - size.w) / 2.0)
		.min(vw - size.w - 12.0)
		.max(12.0);
	let top = (r.y + (r.h * 0.12).min(64.0))
		.min(vh - size.h - 12.0)
		.max(12.0);
	place(app, left, top);
	true
}

/// Puts the card's corner at `left`, `top` (window px). The card follows the
/// font size, so the corner is written over its zoom.
fn place(app: &mut Tern, left: f32, top: f32) {
	let card = app.picker.card;
	let zoom = app.ui.current_zoom(card);
	app.ui.set_style(
		card,
		InlineStyle::new()
			.with(P::Left, left / zoom)
			.with(P::Top, top / zoom)
			.with(P::Transform, Vec::<TransformFn>::new()),
	);
}

// ---------------------------------------------------------------- style

/// The rows of Change interface style: every layout, material and
/// density, the current ones checked.
fn style_rows(current: Style, query: &str) -> Vec<Row> {
	let layouts = Layout::ALL
		.into_iter()
		.map(|l| (StyleOption::Layout(l), "Layout", l.label(), Icon::Layers));
	let materials = Material::ALL
		.into_iter()
		.map(|m| (StyleOption::Material(m), "Material", m.label(), Icon::Sparkle));
	let densities = Density::ALL
		.into_iter()
		.map(|d| (StyleOption::Density(d), "Density", d.label(), Icon::Split));
	layouts
		.chain(materials)
		.chain(densities)
		.filter_map(|(option, group, label, icon)| {
			let hits = fuzzy(query, label)?.hits;
			Some(Row {
				pick: Pick::Style(option),
				group: Cow::Borrowed(group),
				icon,
				dim: String::new(),
				label: label.to_owned(),
				hits,
				sub: style_detail(option).to_owned(),
				check: current.has(option),
				deck: None,
			})
		})
		.collect()
}

/// One line on what a style option looks like.
const fn style_detail(option: StyleOption) -> &'static str {
	match option {
		StyleOption::Layout(Layout::Rail) => "tabs down the left edge",
		StyleOption::Layout(Layout::Float) => "a glass pill that hides while you type",
		StyleOption::Layout(Layout::Tiles) => "every pane its own card",
		StyleOption::Layout(Layout::Studio) => "tab pills in the titlebar, a header on every pane",
		StyleOption::Material(Material::Glass) => "translucent, the desktop shows through",
		StyleOption::Material(Material::Clear) => "the desktop blurred, without the system tint",
		StyleOption::Material(Material::Solid) => "opaque system colors",
		StyleOption::Density(Density::Islands) => "padded pane cards with a gutter",
		StyleOption::Density(Density::Compact) => "flush panes, hairline dividers",
	}
}

/// Applies `style` to the settings (unsaved) and re-renders.
fn apply(app: &mut Tern, style: Style) {
	let s = &mut app.session.settings;
	s.layout = style.layout;
	s.material = style.material;
	s.density = style.density;
	app.session.settings_changed();
	app.render();
}

// -------------------------------------------------------------- listing

/// The rows for the mode and query.
fn rows(app: &Tern, query: &str) -> Vec<Row> {
	let p = &app.picker;
	match &p.mode {
		None => Vec::new(),
		Some(Mode::Style(before)) => style_rows(*before, query),
		Some(Mode::Browse { kind, dir, .. }) => browse_rows(p, *kind, dir, query),
		Some(Mode::MoveTo(pane)) => move_rows(app, *pane, query),
		Some(Mode::MoveToSession(pane)) => session_rows(app, *pane, query),
		Some(Mode::PipOver(pane)) => owner_rows(app, *pane, query),
		Some(Mode::Items(items)) => item_rows(items, query),
		Some(Mode::Text) => Vec::new(),
	}
}

/// The rows of a plugin's items matching `query`, in the plugin's order.
fn item_rows(items: &[Item], query: &str) -> Vec<Row> {
	items
		.iter()
		.enumerate()
		.filter_map(|(i, item)| {
			let hits = fuzzy(query, &item.label)?.hits;
			Some(Row {
				pick: Pick::Item(i),
				group: Cow::Owned(item.group.clone()),
				icon: item.icon,
				dim: String::new(),
				label: item.label.clone(),
				hits,
				sub: item.detail.clone(),
				check: item.current,
				deck: None,
			})
		})
		.take(LIMIT)
		.collect()
}

/// The rows of Picture in picture over…: every split block of every tab on
/// pane `pane`'s host but itself, its own tab's first.
fn owner_rows(app: &Tern, pane: u64, query: &str) -> Vec<Row> {
	let s = &app.session;
	let host = crate::session::hosts::host_of(pane);
	let own = s.tabs.iter().position(|t| t.holds(pane));
	let mut order: Vec<usize> = (0..s.tabs.len()).collect();
	order.sort_by_key(|&i| Some(i) != own);
	let mut out = Vec::new();
	for i in order {
		let tab = &s.tabs[i];
		if crate::session::hosts::host_of(tab.id) != host {
			continue;
		}
		let title = s.tab_title(tab);
		for id in tab.root.leaves().into_iter().filter(|&id| id != pane) {
			let Some(p) = s.pane(id) else {
				continue;
			};
			let label = p.label();
			let Some(m) = fuzzy(query, &label) else {
				continue;
			};
			let icon = p.icon();
			out.push(Row {
				pick: Pick::Block(id),
				group: Cow::Borrowed(if Some(i) == own {
					"This tab"
				} else {
					"Other tabs"
				}),
				icon,
				dim: String::new(),
				label,
				hits: m.hits,
				sub: title.clone(),
				check: s.pip(pane).is_some_and(|x| x.owner == id),
				deck: None,
			});
		}
	}
	out
}

/// The rows of Move pane to tab: the current session's other tabs, a new
/// tab, then the other sessions' tabs on the pane's host, each labeled
/// `Session › tab` (a pane cannot move to another host).
fn move_rows(app: &Tern, pane: u64, query: &str) -> Vec<Row> {
	let s = &app.session;
	let row = |i: usize, group: &'static str, dim: String| {
		let tab = &s.tabs[i];
		let deck = deck::Deck::of(s, tab);
		let label = deck.beside(s.tab_title(tab));
		let hits = fuzzy(query, &format!("{dim}{label}"))?.hits;
		let sub = s.pane(tab.focus).map_or_default(|p| s.place(p).label);
		Some(Row {
			pick: Pick::Tab(i),
			group: Cow::Borrowed(group),
			icon: Icon::Terminal,
			dim,
			label,
			hits,
			sub,
			check: false,
			deck: Some(deck),
		})
	};
	let mut out: Vec<Row> = s
		.space_tabs(s.space)
		.into_iter()
		.filter(|&i| !s.tabs[i].root.contains(pane))
		.filter_map(|i| row(i, "Tabs", String::new()))
		.collect();
	let alone = s.tab().is_some_and(|t| t.root.leaves().len() < 2);
	if !alone && let Some(m) = fuzzy(query, "New tab") {
		out.push(Row {
			pick:  Pick::NewTab,
			group: Cow::Borrowed("Tabs"),
			icon:  Icon::Plus,
			dim:   String::new(),
			label: String::from("New tab"),
			hits:  m.hits,
			sub:   String::from("break the pane out"),
			check: false,
			deck:  None,
		});
	}
	for space in other_spaces(app, pane) {
		let dim = format!("{} › ", space.name);
		out.extend(
			s.space_tabs(space.id)
				.into_iter()
				.filter_map(|i| row(i, "Other sessions", dim.clone())),
		);
	}
	out
}

/// The rows of Move pane to session: the other sessions on the pane's
/// host.
fn session_rows(app: &Tern, pane: u64, query: &str) -> Vec<Row> {
	let s = &app.session;
	other_spaces(app, pane)
		.into_iter()
		.filter_map(|space| {
			let hits = fuzzy(query, &space.name)?.hits;
			let tabs = s.space_tabs(space.id).len();
			Some(Row {
				pick: Pick::Space(space.id),
				group: Cow::Borrowed("Sessions"),
				icon: Icon::Layers,
				dim: String::new(),
				label: space.name.clone(),
				hits,
				sub: format!("{tabs} tab{}", if tabs == 1 { "" } else { "s" }),
				check: false,
				deck: None,
			})
		})
		.collect()
}

/// The sessions besides the current one on pane `pane`'s host, in
/// switcher order.
fn other_spaces(app: &Tern, pane: u64) -> Vec<&crate::session::Space> {
	let s = &app.session;
	s.host_spaces(crate::session::hosts::host_of(pane))
		.into_iter()
		.filter(|space| space.id != s.space)
		.collect()
}

/// Rebuilds the list.
fn render(app: &mut Tern) {
	let _span = tracing::trace_span!("picker_render").entered();
	let query = app.ui.input_value(app.picker.input).trim().to_owned();
	let rows = rows(app, &query);
	let list = app.picker.list;
	app.ui.clear_children(list);
	let sel = app.picker.sel.min(rows.len().saturating_sub(1));
	app.picker.sel = sel;
	let mut nodes = Vec::with_capacity(rows.len());
	if rows.is_empty() && !matches!(app.picker.mode, Some(Mode::Text)) {
		let text = if app.picker.walking {
			"Looking…"
		} else {
			"Nothing matches"
		};
		let ui = &mut app.ui;
		ui!(ui, list => <div class="ck-empty tn-pk-empty">{text}</div>);
	}
	let mut group = "";
	for row in &rows {
		if row.group != group && !row.group.is_empty() {
			group = &row.group;
			let ui = &mut app.ui;
			ui!(ui, list => <div class="ck-group">{group.to_owned()}</div>);
		}
		let i = nodes.len();
		nodes.push(mount_row(app, list, row, i == sel));
	}
	app.picker.picks = rows.into_iter().map(|row| row.pick).collect();
	app.picker.rows = nodes;
	app.ui.clamp_scroll(list);
	if let Some(&row) = app.picker.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// One `.ck-item` row.
fn mount_row(app: &mut Tern, list: NodeId, row: &Row, on: bool) -> NodeId {
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="ck-item tn-pk-item" role="option" aria-selected={if on { "true" } else { "false" }}>
			<span ref=ic class="ck-ic"/>
			<span ref=label class="ck-label"/>
		</div>
	);
	match &row.deck {
		Some(d) => {
			ui.add_class(r.ic, "deck");
			deck::mount(ui, r.ic, d, None);
		},
		None => {
			Component::<Tern>::mount(row.icon, ui, r.ic);
		},
	}
	let path = matches!(row.pick, Pick::Entry(_));
	ui.toggle_class(r.label, "path", path);
	let split = row.dim.chars().count();
	let (dim_hits, name_hits): (Vec<usize>, Vec<usize>) = row.hits.iter().partition(|&&h| h < split);
	if !row.dim.is_empty() {
		let dim = ui!(ui, r.label => <span class="dim"/>).root;
		mark_hits(ui, dim, &row.dim, &dim_hits);
	}
	let name_hits: Vec<usize> = name_hits.into_iter().map(|h| h - split).collect();
	mark_hits(ui, r.label, &row.label, &name_hits);
	if !row.sub.is_empty() {
		ui!(ui, r.label => <span class="ck-sub">{row.sub.clone()}</span>);
	}
	if row.check {
		ui!(ui, r.root => <span class="tn-pk-check" aria-label="Current"><i:check/></span>);
	}
	let root = r.root;
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(i) = app.picker.rows.iter().position(|&r| r == root)
			&& app.picker.sel != i
		{
			app.picker.sel = i;
			select(app);
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		if let Some(i) = app.picker.rows.iter().position(|&r| r == root) {
			choose(app, i, ev.mods.meta);
		}
	});
	root
}

/// Moves the highlight to the selected row; a style option previews.
fn select(app: &mut Tern) {
	let sel = app.picker.sel;
	for (i, &row) in app.picker.rows.clone().iter().enumerate() {
		app.ui
			.set_attr(row, "aria-selected", if i == sel { "true" } else { "false" });
	}
	if let Some(&row) = app.picker.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
	if let (Some(Mode::Style(before)), Some(Pick::Style(option))) =
		(&app.picker.mode, app.picker.picks.get(sel))
	{
		let preview = before.with(*option);
		apply(app, preview);
	}
}

/// Runs row `i` (`split`: ⌘↵, Go to directory opens a split).
fn choose(app: &mut Tern, i: usize, split: bool) {
	let (Some(pick), Some(mode)) = (app.picker.picks.get(i).cloned(), app.picker.mode.clone())
	else {
		return;
	};
	match (mode, pick) {
		(Mode::Style(before), Pick::Style(option)) => {
			apply(app, before.with(option));
			app.session.save_settings();
			close(app);
		},
		(Mode::Browse { .. }, Pick::Up) => up(app),
		(Mode::Browse { kind, dir, origin, pane }, pick) => {
			let (target, folder) = match &pick {
				Pick::Entry(e) if e.dir => (dir.join(&e.rel), dir.join(&e.rel)),
				Pick::Entry(e) => {
					let file = dir.join(&e.rel);
					let folder = file.parent().map_or_else(|| dir.clone(), Path::to_path_buf);
					(file, folder)
				},
				_ => (dir.clone(), dir),
			};
			dismiss(app);
			match kind {
				Browse::Goto => open_dir(app, folder, split),
				Browse::Insert => insert(app, pane, &origin, target),
			}
			app.render();
			super::stage::focus_grid(app);
		},
		(Mode::MoveTo(pane), Pick::Tab(index)) => {
			dismiss(app);
			if app.session.move_pane_to_tab(pane, index) {
				app.session.focus(pane);
			}
			app.render();
			super::stage::focus_grid(app);
		},
		(Mode::MoveTo(pane), Pick::NewTab) => {
			dismiss(app);
			if app.session.move_pane_to_new_tab(pane) {
				app.session.focus(pane);
			}
			app.render();
			super::stage::focus_grid(app);
		},
		(Mode::MoveToSession(pane), Pick::Space(space)) => {
			close(app);
			if app.session.move_pane_to_space(pane, space) {
				app.session.focus(pane);
			}
			app.render();
		},
		(Mode::Items(_), Pick::Item(i)) => answer(app, Answer::Item(i)),
		(Mode::PipOver(pane), Pick::Block(owner)) => {
			close(app);
			let corner = app
				.session
				.pip(pane)
				.map_or(crate::layout::Corner::BottomRight, |p| p.corner);
			if app
				.session
				.move_pane(pane, owner, crate::layout::Place::Float(corner))
			{
				app.session.focus(owner);
				app.render();
			}
		},
		_ => {},
	}
}

/// Opens a tab (or with `split` a split) whose shell starts in `dir`, on
/// the focused pane's host.
fn open_dir(app: &mut Tern, dir: PathBuf, split: bool) {
	if split {
		app.session.split_in(Axis::Row, dir);
	} else {
		app.session.new_tab_in(dir);
	}
	app.render();
}

/// Types `target` into pane `pane` at its cursor as
/// [`browse::insert_text`] words it for `origin`, and focuses the pane.
fn insert(app: &mut Tern, pane: u64, origin: &Path, target: PathBuf) {
	let text = browse::insert_text(origin, &[target]);
	if app.session.focus_id() != Some(pane) {
		app.session.focus(pane);
	}
	app.paste_into(pane, &text, Vec::new());
	app.render();
}

/// The field's keys: ↑/↓ (⌃P/⌃N) move, ⇞/⇟ page, Home/End (empty query)
/// go to the ends, ↵ chooses (⌘↵ splits), Esc cancels (focus goes back
/// where it was); in the browser `/` and ⇥ descend, ⌫ on an empty query
/// goes up and `~` goes home; elsewhere ⇥ stays in the picker.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let browsing = matches!(app.picker.mode, Some(Mode::Browse { .. }));
	let empty = app.ui.input_value(app.picker.input).is_empty();
	if let Some(to) = super::palette::list_jump(ev, app.picker.sel, app.picker.rows.len(), empty) {
		app.picker.sel = to;
		select(app);
		ev.prevent();
		ev.stop();
		return;
	}
	let card = app.picker.card;
	if !browsing && stencil_kit::focus::trap(&mut app.ui, card, ev) {
		return;
	}
	match ev.key {
		Some(Key::Down) => step(app, 1),
		Some(Key::Char('n')) if super::palette::ctrl_key(ev) => step(app, 1),
		Some(Key::Up) => step(app, -1),
		Some(Key::Char('p')) if super::palette::ctrl_key(ev) => step(app, -1),
		Some(Key::Enter) => choose_selected(app, ev.mods.meta),
		Some(Key::Escape) => cancel(app),
		Some(Key::Char('/') | Key::Tab) if browsing => {
			descend(app);
		},
		Some(Key::Backspace) if browsing && empty => up(app),
		Some(Key::Char('~')) if browsing && empty => enter_dir(app, Some(app.picker.source.home())),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

#[cfg(test)]
mod tests {
	use super::glass_alpha;

	/// Rounded to the three decimals the CSS gets.
	fn at(opacity: u8, dark: bool) -> (String, String) {
		let (panel, page) = glass_alpha(opacity, dark);
		(format!("{panel:.3}"), format!("{page:.3}"))
	}

	#[test]
	fn default_keeps_the_look_and_full_opacity_is_opaque() {
		let s = |a: &str, b: &str| (a.to_owned(), b.to_owned());
		assert_eq!(at(60, true), s("0.600", "0.380"));
		assert_eq!(at(60, false), s("0.800", "0.620"));
		assert_eq!(at(100, true), s("1.000", "1.000"));
		assert_eq!(at(100, false), s("1.000", "1.000"));
		assert_eq!(at(0, true), s("0.000", "0.000"));
		assert_eq!(at(0, false), s("0.500", "0.050"));
		assert_eq!(at(250, true), at(100, true));
	}
}
