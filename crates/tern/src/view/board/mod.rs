//! Board blocks: a Markdown task file — a repository's `TODO.md`, an Obsidian
//! Kanban board, any `.md` with `- [ ]` items — shown as a kanban board or a
//! todo list among the terminals.
//!
//! The file is the board (`stencil_board` has the format: `##` headings are
//! lanes, list items cards, `[x]` done), on the block's host. It goes through
//! that host's file hub ([`io`]): every change is saved at once (no Save,
//! nothing unsaved), and what another program or an editor on the file writes
//! shows as it happens, so an agent ticking off `TODO.md` in the next pane
//! shows up here. A file that isn't there yet shows Todo · Doing · Done and is
//! written with the first change.
//!
//! Two views of the same cards, the block's [`View`] (every window shows the
//! same): **Board**, lanes side by side as columns of cards, and **List**, one
//! checklist with a section per lane that folds. Both are one DOM laid out per
//! view by `board.css` ([`render`]), so switching keeps the selection. A card
//! shows its title (inline code, links), `#tags` as chips, a due date
//! (`📅 2026-10-05`, `@{…}`, `due:…`; late in red, today in amber), subtask
//! progress and a notes glyph; done cards dim. The toolbar filters by words and
//! `#tags`, hides done cards and counts open and done ones. With a done lane
//! (`**Complete**`, or a lane called Done), marking a card done moves it there
//! and moving it there marks it done.
//!
//! | keys (the board focused, no field) | action |
//! |---|---|
//! | ↑↓ ←→, J K H L | select the card above / below, the lane left / right (List: ↑↓ run on through the sections) |
//! | Home End | the lane's first / last card (List: the board's) |
//! | ⌥↑↓ ⌥←→, ⇧J ⇧K ⇧H ⇧L | move the card up / down, to the lane left / right |
//! | Space, X | mark done / open |
//! | ⏎, F2 | edit the title (⏎ keeps it, Esc drops it) |
//! | N O / ⇧N ⇧O | new card below / above (⏎ keeps it and starts the next) |
//! | ⌫ ⌦ | delete the card (Undo in the toast) |
//! | ⌘Z / ⇧⌘Z | undo / redo |
//! | ⌘I, I | the card's details: title, subtasks to tick, Markdown notes |
//! | /, ⌘F | filter (↓ ⏎ back to the cards, Esc clears) |
//! | V / ⇧X | board ↔ list / hide done cards |
//! | Esc | close the details, else clear the filter, else the selection |
//!
//! The palette lists these and the lane actions (new, rename, move, delete,
//! done lane) while a board has focus (`keymap::board`). Mouse: a click
//! selects, the circle marks done, a double click edits, a drag moves the card
//! (between lanes too; a slot opens where it lands, [`drag`]); the secondary
//! button opens the card menu, on a lane header the lane menu. Changes undo
//! until the file changes outside (a reload starts a new history).

pub(crate) mod api;
mod drag;
mod io;
mod ops;
mod phone;
mod render;
#[cfg(native)]
pub mod world;

use std::{
	collections::{HashMap, HashSet},
	path::{Path, PathBuf},
};

use stencil_board::{Board, CardId, History, LaneId};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_textbuf::Rope;
use stencil_ui::{Event, NodeId, PointerButton};

use self::ops::Edit;
use super::{
	Tern,
	file::{self, DocHandle, FileRef, SaveState},
	guard,
	keymap::{self, BoardChord},
	menus,
};
use crate::{
	files::wire::EntryKind,
	session::{
		Pane,
		board::BoardBlock,
		file::Where,
		hosts::{self, HostId},
	},
};

/// Below this width (the toolbar's px, window px over the font size's
/// zoom) a block drops the file's folder from its toolbar and narrows the
/// filter (`narrow`).
const NARROW: f32 = 760.0;

/// Below this width it also drops the counts, the filter and the view
/// switch (`tiny`): a picture in picture.
const TINY: f32 = 500.0;

/// The task files New board block looks for at a project's root, in order;
/// the first names the file a project without one gets.
const NEW_FILES: [&str; 5] = ["TODO.md", "todo.md", "TASKS.md", "Tasks.md", "tasks.md"];

/// The window's side of every board block: New board block's look for a
/// project's task file on a host whose disk this window can't read, and
/// the closed files plugins change.
#[derive(Default)]
pub struct Boards {
	/// New board block's look under way.
	probe:            Option<Probe>,
	/// The last look's generation: a newer New board block replaces an
	/// older look.
	probes:           u64,
	/// Closed files retain model identities across API edits.
	#[cfg(desktop)]
	pub(crate) files: std::sync::Arc<parking_lot::Mutex<HashMap<PathBuf, api::Closed>>>,
}

/// New board block on a host whose disk this window can't read: it asks the
/// host's hub, all at once, whether each folder above the pane's has a
/// `.git` (the deepest is the project's root), then which of [`NEW_FILES`]
/// the root holds, and opens the pick.
struct Probe {
	/// Which New board block it answers.
	generation: u64,
	/// The host looked on.
	host:       HostId,
	/// The folder looked from.
	dir:        PathBuf,
	/// Whether `.git` is under each of [`git_dirs`]'s folders (`None`: not
	/// answered yet).
	git:        Vec<Option<bool>>,
	/// The project's root, once every `.git` answered.
	root:       Option<PathBuf>,
	/// Whether each of [`NEW_FILES`] is a file under the root (`None`: not
	/// answered yet).
	files:      Vec<Option<bool>>,
}

/// Where a block's file stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
	/// Not read yet.
	Loading,
	/// Read (or missing: the template shows): the cards show.
	Ready,
	/// The file couldn't be read: the reason.
	Failed(String),
}

/// What the view last synced from, to skip unchanged syncs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// [`BoardView::rev`].
	rev:   u64,
	/// [`BoardView::edits`].
	edits: u64,
	/// The block.
	block: BoardBlock,
	/// The phase.
	phase: Phase,
	/// Shown on the phone shell.
	phone: bool,
}

/// One board block's mounted view.
pub struct BoardView {
	/// The block.
	pub id:    u64,
	/// `.tn-board`.
	root:      NodeId,
	/// The toolbar's nodes.
	bar:       render::Bar,
	/// `.bd-lanes`, the cards' area: lanes (Board) or sections (List); it
	/// takes the keys.
	lanes_el:  NodeId,
	/// The Add lane button, the area's last child.
	add_lane:  NodeId,
	/// The empty board's message (a file with no lanes).
	empty:     NodeId,
	/// The details sheet.
	sheet:     render::Sheet,
	/// The state card (loading, failed).
	state:     NodeId,
	/// The layer a dragged card floats in.
	ghosts:    NodeId,
	/// The lanes' nodes, in order.
	lanes:     Vec<render::LaneNodes>,
	/// The shown cards' nodes.
	cards:     HashMap<CardId, render::CardNodes>,
	/// Which card a card root shows.
	owner:     HashMap<NodeId, CardId>,
	/// Where the file stands.
	phase:     Phase,
	/// The board.
	board:     Board,
	/// Its undo and redo.
	history:   History,
	/// Invalidates API card and lane references when the file reloads.
	epoch:     u64,
	/// The block's file and its document (`None` until bound).
	doc:       Option<(FileRef, DocHandle)>,
	/// The text the board was last read from or wrote.
	base:      Rope,
	/// The document's version (`DocState::version`) that `base` matches.
	seen:      u64,
	/// The file doesn't exist: the template shows and the first change
	/// creates it.
	missing:   bool,
	/// The board's last change, waiting for the hub to save it.
	unsaved:   Option<io::Unsaved>,
	/// The save state [`io::settle`] last told about.
	settled:   SaveState,
	/// Another writer changed the text while an edit or a drag was under
	/// way: the board catches up once that ends.
	stale:     bool,
	/// The cards each lane shows (the filter and hide-done applied).
	visible:   Vec<Vec<CardId>>,
	/// The selected card.
	cursor:    Option<CardId>,
	/// The selected lane (the cursor's, or an empty one's).
	lane:      usize,
	/// The filter as typed.
	query:     String,
	/// The inline edit under way.
	edit:      Option<Edit>,
	/// The inline editor mounted for it.
	editor:    Option<render::Editor>,
	/// The card the details sheet shows.
	details:   Option<CardId>,
	/// When the details' notes are written (typing paused).
	notes_due: Option<stencil_ui::TimerId>,
	/// A card being dragged.
	drag:      Option<drag::Drag>,
	/// Folded sections (List).
	folded:    HashSet<LaneId>,
	/// Bumped by every change of the board.
	rev:       u64,
	/// Bumped by every change of the view's own state.
	edits:     u64,
	/// What the view last synced from.
	shown:     Option<Shown>,
	/// The cursor scrolls into view after the next sync.
	reveal:    bool,
	/// The cards' area takes keyboard focus after the next sync.
	refocus:   bool,
	/// The width the toolbar was last fitted to (px).
	width:     f32,
	/// Shown on the phone shell (lane sections, the card page, the pill).
	phone:     bool,
	/// The phone's own nodes and state ([`phone`]).
	ph:        phone::Ph,
}

impl BoardView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &stencil_ui::Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the cards' area keyboard focus.
	pub fn focus(&self, ui: &mut stencil_ui::Ui<Tern>) {
		ui.focus(self.lanes_el);
	}

	/// Marks a change of the view's own state (selection, filter, edit).
	const fn touch(&mut self) {
		self.edits += 1;
	}

	/// Where card `id` is among the shown cards: lane and index.
	fn shown_at(&self, id: CardId) -> Option<(usize, usize)> {
		self
			.visible
			.iter()
			.enumerate()
			.find_map(|(l, cards)| cards.iter().position(|&c| c == id).map(|i| (l, i)))
	}
}

/// Mounts board block `id`'s view into its pane body; the file loads on the
/// first sync.
pub fn mount(
	ui: &mut stencil_ui::Ui<Tern>,
	body: NodeId,
	id: u64,
	block: &BoardBlock,
) -> BoardView {
	let view = render::mount(ui, body, id, block);
	ui.observe_size(view.root, resized);
	view
}

/// The focused pane, when it is a board block.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.board().is_some())
		.map(|p| p.id)
}

/// Drops toolbar parts that don't fit the board block whose root is `root`
/// (`narrow`, `tiny`) as its pane resizes or the font size changes (its
/// size observer, [`stencil_ui::Ui::observe_size`]).
fn resized(app: &mut Tern, root: NodeId, size: stencil_ui::gfx::Size) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board_views().find(|v| v.root == root) else {
		return;
	};
	let width = size.w / z;
	if width <= 0.0 || (width - view.width).abs() < 1.0 {
		return;
	}
	view.width = width;
	ui.toggle_class(view.root, "narrow", width < NARROW);
	ui.toggle_class(view.root, "tiny", width < TINY);
}

/// Brings every board block's view up to date: binds each to its file's
/// document, follows what changed in it, then the toolbar, lanes and cards.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("board_sync").entered();
	io::bind(app);
	let ids: Vec<u64> = app.stage.board_views_ref().map(|v| v.id).collect();
	for id in ids {
		io::follow(app, id);
		render::sync_view(app, id);
	}
}

/// Applies what the file hubs said since the last poll (after
/// `file::poll`): text another writer changed, how saves went; re-renders
/// when a board or a toast changed.
pub fn poll(app: &mut Tern) {
	let ids: Vec<u64> = app.stage.board_views_ref().map(|v| v.id).collect();
	let mut landed = false;
	for id in ids {
		landed |= io::follow(app, id);
		landed |= io::settle(app, id);
	}
	if landed {
		app.render();
	}
}

/// Whether `chord`'s keys run it now: in the focused, read board block
/// while its cards (not a field) hold the keys.
///
/// Undo, redo and Esc apply only when there is something to undo, redo or
/// clear, so the keys they share reach what comes after them otherwise.
pub fn applies(app: &Tern, chord: BoardChord) -> bool {
	let Some(view) = focused(app).and_then(|id| app.stage.board(id)) else {
		return false;
	};
	if view.phase != Phase::Ready || view.drag.is_some() {
		return false;
	}
	let Some(f) = app.ui.focused() else {
		return false;
	};
	let in_cards = f == view.lanes_el || app.ui.ancestors(f).any(|a| a == view.lanes_el);
	if !in_cards || app.ui.closest(f, "input,textarea").is_some() {
		return false;
	}
	match chord {
		BoardChord::Undo => view.history.can_undo(),
		BoardChord::Redo => view.history.can_redo(),
		BoardChord::Clear => {
			view.details.is_some() || !view.query.is_empty() || view.cursor.is_some()
		},
		_ => true,
	}
}

/// Runs `chord` in the focused board block (keys, the palette, menus).
pub fn run_chord(app: &mut Tern, chord: BoardChord) {
	if let Some(id) = focused(app) {
		chord_in(app, id, chord);
	}
}

/// Runs `chord` in block `id`.
fn chord_in(app: &mut Tern, id: u64, chord: BoardChord) {
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
	}
	let _span = tracing::debug_span!("board_chord", id, chord = %chord.id()).entered();
	ops::chord(app, id, chord);
	app.render();
}

/// The chords the palette lists while a board block has focus.
pub fn palette_chords(app: &Tern) -> Vec<BoardChord> {
	let Some(view) = focused(app).and_then(|id| app.stage.board(id)) else {
		return Vec::new();
	};
	if view.phase != Phase::Ready {
		return vec![BoardChord::OpenMarkdown];
	}
	BoardChord::all()
}

/// A chord's tooltip: its label and keys (`New card below  N`).
fn chord_title(chord: BoardChord) -> String {
	let caps = keymap::shown_caps(&keymap::Action::Board(chord));
	if caps.is_empty() {
		chord.label().into_owned()
	} else {
		format!("{}  {}", chord.label(), caps.concat())
	}
}

/// The keycaps a menu row shows for `chord`.
fn chord_keys(chord: BoardChord) -> stencil_ui::Fragment<Tern> {
	crate::view::menus::chord(&keymap::shown_caps(&keymap::Action::Board(chord)))
}

/// A menu item running `chord` in block `id`.
fn chord_item(id: u64, chord: BoardChord, icon: Option<Icon>, disabled: bool) -> MenuItem<Tern> {
	let mut item = MenuItem::new(chord.label())
		.sub(chord_keys(chord))
		.disabled(disabled)
		.on_click(move |app: &mut Tern| chord_in(app, id, chord));
	if let Some(icon) = icon {
		item = item.lead(icon);
	}
	item
}

/// The pane menu's board rows for block `id`: the selected card's actions,
/// the views.
pub fn pane_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.board(id) else {
		return Vec::new();
	};
	if view.phase != Phase::Ready {
		return vec![
			chord_item(id, BoardChord::OpenMarkdown, Some(Icon::Markdown), false),
			MenuItem::separator(),
		];
	}
	let card = view.cursor.is_some();
	vec![
		chord_item(id, BoardChord::NewBelow, Some(Icon::Plus), false),
		chord_item(id, BoardChord::Edit, Some(Icon::Pen), !card),
		chord_item(id, BoardChord::Toggle, Some(Icon::Check), !card),
		chord_item(id, BoardChord::Details, Some(Icon::Note), !card),
		chord_item(id, BoardChord::Delete, Some(Icon::Trash), !card),
		chord_item(id, BoardChord::Undo, Some(Icon::Undo), !view.history.can_undo()),
		MenuItem::separator(),
		chord_item(id, BoardChord::SwitchView, None, false),
		chord_item(id, BoardChord::HideDone, None, false),
		MenuItem::separator(),
	]
}

/// The ⋯ menu's rows: the views, lanes, undo and the file.
fn more_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let view = app.stage.board(id);
	let ready = view.is_some_and(|v| v.phase == Phase::Ready);
	let undo = view.is_some_and(|v| v.history.can_undo());
	let redo = view.is_some_and(|v| v.history.can_redo());
	let block = app.session.pane(id).and_then(Pane::board).cloned();
	let hide = block.as_ref().is_some_and(|b| b.hide_done);
	let row =
		|chord: BoardChord, icon: Option<Icon>, enabled: bool| chord_item(id, chord, icon, !enabled);
	let mut items = vec![
		row(BoardChord::NewBelow, Some(Icon::Plus), ready),
		row(BoardChord::NewLane, Some(Icon::Columns), ready),
		MenuItem::separator(),
		row(BoardChord::Undo, Some(Icon::Undo), undo),
		row(BoardChord::Redo, Some(Icon::Redo), redo),
		MenuItem::separator(),
		MenuItem::new(BoardChord::HideDone.label())
			.sub(chord_keys(BoardChord::HideDone))
			.checked(hide)
			.on_click(move |app: &mut Tern| chord_in(app, id, BoardChord::HideDone)),
		row(BoardChord::SwitchView, Some(Icon::List), true),
		MenuItem::separator(),
		row(BoardChord::OpenMarkdown, Some(Icon::Markdown), true),
	];
	if let Some(path) = block.map(|b| b.path) {
		// Only a file on this machine shows in its file manager.
		let exists = view.is_some_and(|v| v.phase == Phase::Ready && !v.missing)
			&& hosts::on_this_machine(hosts::host_of(id));
		let reveal = path.clone();
		items.push(
			MenuItem::new(stencil_platform::reveal_label())
				.lead(Icon::Folder)
				.disabled(!exists)
				.on_click(move |app: &mut Tern| app.system.reveal_path(reveal.clone())),
		);
		items.push(
			MenuItem::new(tr!("blocks.board.copy_path"))
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| {
					app.session.out.copy(path.to_string_lossy().into_owned());
					app.render();
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("blocks.board.close_board"))
			.lead(Icon::X)
			.on_click(move |app: &mut Tern| {
				guard::close(app, guard::Target::Pane(id));
			}),
	);
	items
}

/// The ⋯ button's menu under it.
fn more_menu(app: &mut Tern, id: u64, ev: &Event) {
	app.session.focus(id);
	let items = more_items(app, id);
	menus::toggle_below(app, ev.current, items);
}

/// A press anywhere in block `id`: the secondary button off cards, lanes
/// and fields opens the pane menu.
fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary
		&& app
			.ui
			.closest(ev.target, "input,textarea,.bd-card,.bd-lh")
			.is_none()
	{
		ev.prevent();
		ev.stop();
		menus::pane_menu(app, id, stencil_termview::GridMenu {
			x: ev.x,
			y: ev.y,
			..Default::default()
		});
	}
}

/// Find on a focused board block: its filter takes the keys; whether one
/// had focus.
pub fn find(app: &mut Tern) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	ops::focus_filter(app, id);
	true
}

/// Copies block `id`'s selected card as its Markdown line; false when it
/// isn't a board block, has nothing selected or a field holds the keys.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.board(id) else {
		return false;
	};
	if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, "input,textarea").is_some())
	{
		return false;
	}
	let Some(card) = view.cursor.and_then(|c| view.board.card(c)) else {
		return false;
	};
	let mark = if card.done() { 'x' } else { ' ' };
	app.session.out.copy(format!("- [{mark}] {}", card.text));
	app.render();
	true
}

/// Where New board block looks for a `.git` from `dir`: under `dir` itself,
/// then under each folder above it.
fn git_paths(dir: &Path) -> Vec<PathBuf> {
	dir.ancestors()
		.filter(|a| !a.is_empty())
		.map(|a| a.join(".git"))
		.collect()
}

/// The project's root for `dir`: the deepest folder whose `.git` is there
/// (`found[i]` answers [`git_paths`]'s `i`th), else `dir`.
fn root_of(dir: &Path, found: &[bool]) -> PathBuf {
	dir.ancestors()
		.filter(|a| !a.is_empty())
		.zip(found)
		.find(|&(_, &found)| found)
		.map_or_else(|| dir.to_path_buf(), |(a, _)| a.to_path_buf())
}

/// The task file New board block opens under `root`: the first of
/// [`NEW_FILES`] that is a file there (`files[i]` answers its `i`th), else
/// a new `TODO.md`.
fn pick(root: &Path, files: &[bool]) -> PathBuf {
	let name = NEW_FILES
		.iter()
		.zip(files)
		.find(|&(_, &file)| file)
		.map_or(NEW_FILES[0], |(name, _)| *name);
	root.join(name)
}

/// The file New board block opens on this machine from `dir` (the home
/// folder without one): the `TODO.md` (or `TASKS.md`, …) at the root of its
/// checkout, else in it; `TODO.md` there when none exists yet.
fn project_file(dir: Option<PathBuf>) -> PathBuf {
	let dir = dir.or_else(std::env::home_dir).unwrap_or_default();
	let found: Vec<bool> = git_paths(&dir).iter().map(|git| git.exists()).collect();
	let root = root_of(&dir, &found);
	let files: Vec<bool> = NEW_FILES
		.iter()
		.map(|name| root.join(name).is_file())
		.collect();
	pick(&root, &files)
}

/// Opens a new board block for the focused pane's project.
///
/// The task file is on that pane's
/// host, in a board block beside it (the block already showing it takes
/// focus). A host whose disk this window can't read is asked through its
/// hub first ([`Probe`]): the block opens once it answered.
pub fn open(app: &mut Tern) {
	app.boards.probe = None;
	let focused = app
		.session
		.focused()
		.map(|p| (hosts::host_of(p.id), p.dir.path.clone()));
	let host = focused
		.as_ref()
		.map_or_else(|| app.session.current_host(), |(host, _)| *host);
	let dir = focused.map(|(_, cwd)| cwd);
	if hosts::on_this_machine(host) {
		let path = project_file(dir);
		open_path(app, &FileRef { host, path }, Where::Default);
		return;
	}
	// The hub expands `~` to its user's home.
	probe(app, host, dir.unwrap_or_else(|| PathBuf::from("~")));
}

/// Which stat a [`Probe`] asked answered.
#[derive(Clone, Copy, Debug)]
enum Answer {
	/// [`git_paths`]'s `i`th.
	Git(usize),
	/// [`NEW_FILES`]'s `i`th under the root.
	File(usize),
}

/// Starts New board block's look on `host` from `dir` ([`Probe`]), in place
/// of any look under way.
fn probe(app: &mut Tern, host: HostId, dir: PathBuf) {
	app.boards.probes += 1;
	let generation = app.boards.probes;
	let gits = git_paths(&dir);
	tracing::debug!(host, dir = %dir.display(), "board looks for the project's task file");
	app.boards.probe = Some(Probe {
		generation,
		host,
		dir,
		git: vec![None; gits.len()],
		root: None,
		files: vec![None; NEW_FILES.len()],
	});
	for (at, path) in gits.into_iter().enumerate() {
		file::stat(app, &FileRef { host, path }, move |app, stat| {
			probed(app, generation, Answer::Git(at), stat.is_ok());
		});
	}
	advance(app);
}

/// Takes an answer to look `generation` (a replaced look's goes), then moves
/// the look on. A failed stat counts as nothing there.
fn probed(app: &mut Tern, generation: u64, answer: Answer, found: bool) {
	let Some(probe) = app
		.boards
		.probe
		.as_mut()
		.filter(|p| p.generation == generation)
	else {
		return;
	};
	let slot = match answer {
		Answer::Git(at) => probe.git.get_mut(at),
		Answer::File(at) => probe.files.get_mut(at),
	};
	if let Some(slot) = slot {
		*slot = Some(found);
	}
	advance(app);
}

/// Moves the look under way on once a step's answers are all in: from the
/// `.git`s to the task files under the root, from those to the block.
fn advance(app: &mut Tern) {
	let Some(probe) = app.boards.probe.as_mut() else {
		return;
	};
	let Some(git) = probe.git.iter().copied().collect::<Option<Vec<bool>>>() else {
		return;
	};
	let Some(root) = probe.root.clone() else {
		let root = root_of(&probe.dir, &git);
		probe.root = Some(root.clone());
		let (host, generation) = (probe.host, probe.generation);
		for (at, name) in NEW_FILES.iter().enumerate() {
			file::stat(app, &FileRef { host, path: root.join(name) }, move |app, stat| {
				let is_file = stat.is_ok_and(|s| s.kind == EntryKind::File);
				probed(app, generation, Answer::File(at), is_file);
			});
		}
		return;
	};
	let Some(files) = probe.files.iter().copied().collect::<Option<Vec<bool>>>() else {
		return;
	};
	let host = probe.host;
	app.boards.probe = None;
	open_path(app, &FileRef { host, path: pick(&root, &files) }, Where::Default);
}

/// Opens `file` in a board block on its host.
///
/// Placed as `how` says (a block
/// already showing it takes focus); returns the block, `None` when the host
/// isn't attached. A path on this machine opens canonical; another host's
/// hub keys its buffers by canonical path itself.
pub fn open_path(app: &mut Tern, file: &FileRef, how: Where) -> Option<u64> {
	let path = if hosts::on_this_machine(file.host) {
		std::fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone())
	} else {
		file.path.clone()
	};
	tracing::debug!(host = file.host, "board block opening");
	let id = app.session.new_board(file.host, path, how);
	app.render();
	id
}

/// Open as board: the focused Markdown file block's file in a board block
/// beside it, on its host; whether one was focused.
pub fn open_focused_file(app: &mut Tern) -> bool {
	let Some(file) = markdown_file(app) else {
		return false;
	};
	open_path(app, &file, Where::Beside);
	true
}

/// The focused file block's Markdown file, on its host (Open as board's
/// subject).
pub fn markdown_file(app: &Tern) -> Option<FileRef> {
	let id = file::focused(app)?;
	let block = app.session.pane(id)?.file()?;
	let path = &block.file.path;
	// Another host's POSIX path has a root but no drive on Windows.
	let full = path.is_absolute() || (!hosts::on_this_machine(block.file.host) && path.has_root());
	(block.kind == stencil_code::Kind::Markdown && full).then(|| block.file.clone())
}

/// Open board…: asks which Markdown file on the focused pane's host.
pub fn open_dialog(app: &mut Tern) {
	io::open_dialog(app);
}

/// Reads one board's loaded lanes and cards without exposing its loading
/// template.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(v) = app.stage.board(id) else {
		return json!({ "phase": "loading" });
	};
	let block = app.session.pane(id).and_then(Pane::board);
	let mut value = json!({
		"path": block.map(|b| b.path.to_string_lossy()),
		"view": block.map(|b| b.view.code()),
		"hide_done": block.is_some_and(|b| b.hide_done),
		"filter": super::read::prefix(&v.query, caps.chars),
		"phase": match &v.phase {
			Phase::Loading => "loading",
			Phase::Ready => "ready",
			Phase::Failed(_) => "failed",
		},
	});
	if let Phase::Failed(message) = &v.phase {
		value["error"] = json!(super::read::prefix(message, caps.chars));
	}
	if v.phase != Phase::Ready {
		return value;
	}
	let model = read_model(&v.board, caps);
	for (key, field) in model.as_object().expect("board object") {
		value[key] = field.clone();
	}
	if let Some(lanes) = value["lanes"].as_array_mut() {
		for lane in lanes {
			let id = LaneId(lane["id"].as_u64().unwrap_or_default());
			lane["folded"] = json!(v.folded.contains(&id));
			if let Some(cards) = lane["cards"].as_array_mut() {
				for card in cards {
					card["cursor"] = json!(v.cursor == card["id"].as_u64().map(CardId));
				}
			}
		}
	}
	value
}

/// Reads the same bounded lanes and cards for mounted and closed board models.
pub(crate) fn read_model(board: &Board, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let mut left = caps.rows;
	let from = caps
		.from
		.unwrap_or(1)
		.saturating_sub(1)
		.min(board.lanes.len());
	let lanes: Vec<_> = board
		.lanes
		.iter()
		.skip(from)
		.take(caps.rows)
		.map(|lane| {
			let cards: Vec<_> = lane
				.cards
				.iter()
				.take(left)
				.map(|card| {
					let meta = card.meta();
					json!({
						"id": card.id.0, "text": super::read::prefix(&card.text, caps.chars),
						"text_clipped": super::read::prefix(&card.text, caps.chars).len() < card.text.len(),
						"done": card.done(), "tags": meta.tags, "due": meta.due.map(|d| d.to_string()),
						"subtasks": card.subtasks().map(|(done, total)| json!({
							"done": done, "total": total,
						})),
						"cursor": false,
					})
				})
				.collect();
			left = left.saturating_sub(cards.len());
			json!({
				"id": lane.id.0,
				"title": lane.title.as_deref().map(|s| super::read::prefix(s, caps.chars)),
				"complete": lane.complete, "folded": false,
				"more": lane.cards.len().saturating_sub(cards.len()), "cards": cards,
			})
		})
		.collect();
	let (open, done) = board.counts();
	json!({
		"open": open, "done": done, "first": from + 1, "total": board.lanes.len(),
		"more": board.lanes.len().saturating_sub(from + lanes.len()), "lanes": lanes,
	})
}

/// Every board block's view for `state.board_blocks[]`: the file, view,
/// lanes and cards shown, the selection, filter, edit and history.
pub fn state(app: &Tern) -> serde_json::Value {
	let blocks: Vec<serde_json::Value> = app
		.stage
		.board_views_ref()
		.map(|v| {
			let block = app.session.pane(v.id).and_then(Pane::board);
			let lanes: Vec<serde_json::Value> = v
				.board
				.lanes
				.iter()
				.enumerate()
				.map(|(l, lane)| {
					let shown = v.visible.get(l).map_or_default(Vec::len);
					let cards: Vec<serde_json::Value> = lane
						.cards
						.iter()
						.map(|c| serde_json::json!({ "text": c.text, "done": c.done() }))
						.collect();
					serde_json::json!({
						"title": lane.title,
						"complete": lane.complete,
						"shown": shown,
						"folded": v.folded.contains(&lane.id),
						"cards": cards,
					})
				})
				.collect();
			let card = |id: Option<CardId>| id.and_then(|c| v.board.card(c)).map(|c| c.text.clone());
			let (open, done) = v.board.counts();
			serde_json::json!({
				"id": v.id,
				"path": block.map(|b| b.path.to_string_lossy().into_owned()),
				"view": block.map(|b| b.view.code()),
				"hide_done": block.is_some_and(|b| b.hide_done),
				"phase": match &v.phase {
					Phase::Loading => "loading",
					Phase::Ready => "ready",
					Phase::Failed(_) => "failed",
				},
				"exists": v.phase == Phase::Ready && !v.missing,
				"done_lane": v.board.done_lane(),
				"open": open,
				"done": done,
				"lanes": lanes,
				"cursor": card(v.cursor),
				"lane": v.lane,
				"filter": v.query,
				"editing": v.edit.map(|e| e.code()),
				"details": card(v.details),
				"dragging": v.drag.as_ref().map(|d| d.lifted()),
				"can_undo": v.history.can_undo(),
				"can_redo": v.history.can_redo(),
			})
		})
		.collect();
	serde_json::Value::Array(blocks)
}

/// The phone's levels above where block `id` is
/// ([`super::phone_nav`]), root first; empty at its root: the card page
/// sits under the board (`["TODO.md"]`).
pub fn phone_crumbs(app: &Tern, id: u64) -> Vec<super::phone_nav::Crumb> {
	phone::crumbs(app, id)
}

/// Goes up `levels` of block `id`'s [`phone_crumbs`]: the card page goes.
pub fn phone_pop(app: &mut Tern, id: u64, levels: usize) {
	phone::pop(app, id, levels);
}

#[cfg(test)]
mod tests {
	use std::path::{Path, PathBuf};

	use super::{git_paths, pick, root_of};

	#[test]
	fn the_look_asks_for_git_from_the_folder_up_to_the_root() {
		assert_eq!(git_paths(Path::new("/home/me/src/app")), [
			PathBuf::from("/home/me/src/app/.git"),
			PathBuf::from("/home/me/src/.git"),
			PathBuf::from("/home/me/.git"),
			PathBuf::from("/home/.git"),
			PathBuf::from("/.git"),
		]);
		// A remote home the hub expands.
		assert_eq!(git_paths(Path::new("~")), [PathBuf::from("~/.git")]);
	}

	#[test]
	fn the_deepest_checkout_is_the_root_else_the_folder() {
		let dir = Path::new("/home/me/src/app/web");
		assert_eq!(root_of(dir, &[false, true, false, true, false]), Path::new("/home/me/src/app"));
		assert_eq!(root_of(dir, &[true, true, false, false, false]), dir);
		assert_eq!(root_of(dir, &[false; 5]), dir);
	}

	#[test]
	fn the_first_task_file_found_wins_else_a_new_todo() {
		let root = Path::new("/home/me/app");
		assert_eq!(pick(root, &[false, false, true, false, true]), root.join("TASKS.md"));
		assert_eq!(pick(root, &[false, true, false, false, false]), root.join("todo.md"));
		assert_eq!(pick(root, &[false; 5]), root.join("TODO.md"));
	}
}
