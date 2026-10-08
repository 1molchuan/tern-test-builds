//! Board blocks: a Markdown task file — a repository's `TODO.md`, an Obsidian
//! Kanban board, any `.md` with `- [ ]` items — shown as a kanban board or a
//! todo list among the terminals.
//!
//! The file is the board (`stencil_board` has the format: `##` headings are
//! lanes, list items cards, `[x]` done). Every change rewrites it at once
//! ([`io`]: no Save, nothing unsaved) and a watch reloads what another program
//! writes, so an agent ticking off `TODO.md` in the next pane shows up here as
//! it happens. A file that isn't there yet shows Todo · Doing · Done and is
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
mod render;
#[cfg(not(target_arch = "wasm32"))]
pub mod world;

use std::{
	collections::{HashMap, HashSet},
	path::{Path, PathBuf},
	sync::{Arc, atomic::AtomicBool},
};

use stencil_board::{Board, CardId, History, LaneId};
use stencil_icons::Icon;
use stencil_kit::MenuItem;
use stencil_ui::{Event, NodeId, PointerButton};

pub use self::io::dialog;
use self::ops::Edit;
use super::{
	Tern, guard,
	keymap::{self, BoardChord},
	menus,
};
use crate::session::{Pane, board::BoardBlock, file::Where};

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

/// The window's side of every board block: the wake their file watches
/// report through and the Open board… dialog waiting for an answer.
#[derive(Default)]
pub struct Boards {
	/// The window's wake (`Doc::waker`).
	wake:             Option<stencil_window::Wake>,
	/// The open Open board… dialog.
	asks:             Vec<stencil_window::DialogId>,
	/// Closed files retain model identities across API edits.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) files: Arc<parking_lot::Mutex<HashMap<PathBuf, api::Closed>>>,
}

impl Boards {
	/// Hands the window's wake to the file watches.
	pub fn set_wake(&mut self, wake: stencil_window::Wake) {
		self.wake = Some(wake);
	}

	/// The wake for watch threads (a no-op before the window gave one).
	fn wake(&self) -> stencil_window::Wake {
		self.wake.clone().unwrap_or_else(|| Arc::new(|| {}))
	}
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
	/// This window can't reach local files (the web client).
	Away,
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
	/// The state card (loading, failed, away).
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
	/// The file's text as last read or written (`None`: no file yet).
	disk:      Option<String>,
	/// The file starts with a UTF-8 byte order mark (kept on writes).
	bom:       bool,
	/// The watch on the file.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	watch:     Option<stencil_platform::watch::FileWatch>,
	/// The file the watch follows.
	watched:   Option<PathBuf>,
	/// Set by the watch when the file changed.
	changed:   Arc<AtomicBool>,
	/// The file changed while an edit or a drag was under way: it reloads
	/// once that ends.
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
	render::mount(ui, body, id, block)
}

/// The focused pane, when it is a board block.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.board().is_some())
		.map(|p| p.id)
}

/// Drops toolbar parts that don't fit each board block's width (`narrow`,
/// `tiny`) as panes resize or the font size changes; every frame, cheap
/// while widths stay.
pub fn fit(app: &mut Tern) {
	let z = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	for view in stage.board_views() {
		let width = ui.box_size(view.root)[0] / z;
		if width <= 0.0 || (width - view.width).abs() < 1.0 {
			continue;
		}
		view.width = width;
		ui.toggle_class(view.root, "narrow", width < NARROW);
		ui.toggle_class(view.root, "tiny", width < TINY);
	}
}

/// Brings every board block's view up to date: reads files not read yet,
/// keeps the watches, then the toolbar, lanes and cards.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("board_sync").entered();
	let loading: Vec<u64> = app
		.stage
		.board_views_ref()
		.filter(|v| v.phase == Phase::Loading)
		.map(|v| v.id)
		.collect();
	for id in loading {
		io::load(app, id);
	}
	io::sync_watches(app);
	let ids: Vec<u64> = app.stage.board_views_ref().map(|v| v.id).collect();
	for id in ids {
		render::sync_view(app, id);
	}
}

/// Applies what the watches saw since the last poll; re-renders when a
/// file changed.
pub fn poll(app: &mut Tern) {
	let ids: Vec<u64> = app.stage.board_views_ref().map(|v| v.id).collect();
	let mut landed = false;
	for id in ids {
		landed |= io::poll_file(app, id);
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
		chord.label().to_owned()
	} else {
		format!("{}  {}", chord.label(), caps.concat())
	}
}

/// The keycaps a menu row shows for `chord`.
fn chord_keys(chord: BoardChord) -> String {
	keymap::label(&keymap::shown_caps(&keymap::Action::Board(chord)))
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
		let exists = view.is_some_and(|v| v.disk.is_some());
		let reveal = path.clone();
		items.push(
			MenuItem::new("Reveal in Finder")
				.lead(Icon::Folder)
				.disabled(!exists)
				.on_click(move |app: &mut Tern| app.system.reveal_path(reveal.clone())),
		);
		items.push(
			MenuItem::new("Copy path")
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| {
					app.session.clipboard = Some(path.to_string_lossy().into_owned());
					app.render();
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Close board")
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
	let r = app.ui.rect(ev.current);
	menus::open_at(app, r.x, r.y + r.h + 4.0, items);
}

/// A press anywhere in block `id`: the secondary button off cards, lanes
/// and fields opens the pane menu.
fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl);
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
	app.session.clipboard = Some(format!("- [{mark}] {}", card.text));
	app.render();
	true
}

/// The file New board block opens for the focused pane: the `TODO.md` (or
/// `TASKS.md`, …) at the root of its checkout, else in its directory (a
/// pane on another host: the home folder); `TODO.md` there when none exists
/// yet.
fn project_file(app: &Tern) -> PathBuf {
	let local = app
		.session
		.focused()
		.filter(|p| crate::session::hosts::host_of(p.id) == crate::session::hosts::LOCAL)
		.map(|p| p.cwd.clone());
	let dir = local.or_else(std::env::home_dir).unwrap_or_default();
	let root = dir
		.ancestors()
		.find(|d| d.join(".git").exists())
		.map_or_else(|| dir.clone(), Path::to_path_buf);
	NEW_FILES
		.iter()
		.map(|name| root.join(name))
		.find(|p| p.is_file())
		.unwrap_or_else(|| root.join(NEW_FILES[0]))
}

/// New board block: the focused pane's project's task file in a board block
/// beside it (the block already showing it takes focus).
pub fn open(app: &mut Tern) {
	let path = project_file(app);
	open_path(app, &path, Where::Default);
}

/// Opens `path` in a board block placed as `how` says (a block already
/// showing it takes focus); returns the block.
pub fn open_path(app: &mut Tern, path: &Path, how: Where) -> u64 {
	let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
	tracing::debug!("board block opening");
	let id = app.session.new_board(path, how);
	app.render();
	id
}

/// Open as board: the focused Markdown file block's file in a board block
/// beside it; whether one was focused.
pub fn open_focused_file(app: &mut Tern) -> bool {
	let Some(path) = markdown_file(app) else {
		return false;
	};
	open_path(app, &path, Where::Beside);
	true
}

/// The focused file block's Markdown file on this machine (Open as board's
/// subject).
pub fn markdown_file(app: &Tern) -> Option<PathBuf> {
	let id = super::file::focused(app)?;
	if crate::session::hosts::host_of(id) != crate::session::hosts::LOCAL {
		return None;
	}
	let block = app.session.pane(id)?.file()?;
	(block.kind == stencil_editor::Kind::Markdown)
		.then(|| block.file.path.clone())
		.filter(|p| p.is_absolute())
}

/// Open board…: asks which Markdown file.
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
			Phase::Away => "away",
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
					let shown = v.visible.get(l).map_or(0, Vec::len);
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
					Phase::Away => "away",
				},
				"exists": v.disk.is_some(),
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
