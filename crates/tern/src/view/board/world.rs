//! `board …` world commands: board blocks in scenarios and goldens.
//!
//! They open boards (fixtures, a project without a task file, a file),
//! switch the view and hide-done, select cards and lanes, run any board
//! chord, type into the inline editor, filter, fold sections, open the card
//! and lane menus, drag a card (optionally still held, for a shot of the
//! drag), and write the file as another program would. `state.board_blocks`
//! describes the blocks.

use std::{fmt, path::PathBuf, str::FromStr};

use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_ui::{NodeId, gfx::Vec2};
use stencil_window::grammar::{Arg, Grammar, OnOff};

use super::{Phase, drag, ops};
use crate::{
	session::{
		Pane,
		board::View,
		file::{FileRef, Where},
		hosts,
	},
	view::{Tern, keymap::BoardChord},
};

/// Where the committed board fixtures live, under the crate.
const FIXTURES: &str = "goldens/fixtures/board";

/// How long a command's effect gets to show (ms).
const SETTLE_MS: f64 = 350.0;

/// A `board` world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens a fresh copy of a board fixture beside the focused pane.
	///
	/// Fixture `NAME` is `goldens/fixtures/board/NAME.md`, copied into the
	/// session's scratch directory as `board/NAME/TODO.md`.
	#[op("board fixture {name}")]
	Fixture(String),
	/// Opens a board block on an empty folder in the session's scratch
	/// directory, `board/new` (no task file yet).
	#[op("board new")]
	New,
	/// Opens a board block on a file beside the focused pane.
	#[op("board open {path}")]
	Open(String),
	/// Shows the focused board as a board or a list.
	#[op("board view {view}")]
	View(View),
	/// Hides or shows the focused board's done cards.
	#[op("board hide-done {on}")]
	HideDone(OnOff),
	/// Selects the first card whose title holds the text.
	#[op("board select {text}")]
	Select(String),
	/// Selects a lane (0-based) with no card selected.
	#[op("board lane {lane}")]
	Lane(usize),
	/// Runs a board chord by its id (`board.ID`'s: `move_right`, `toggle`).
	#[op("board key {chord}")]
	Key(Chord),
	/// Replaces the inline editor's text.
	#[op("board type {text}")]
	Type(String),
	/// Presses ⏎ in the inline editor.
	#[op("board commit")]
	Commit,
	/// Filters the focused board's cards.
	#[op("board filter {text}")]
	Filter(String),
	/// Folds (or unfolds) a section (0-based) of the list view.
	#[op("board fold {lane}")]
	Fold(usize),
	/// Opens the selected card's menu, or with `lane` the selected lane's.
	#[op("board menu [lane]")]
	Menu {
		/// The lane's menu rather than the card's.
		lane: bool,
	},
	/// Drags the card whose title holds the text into a lane at a slot among
	/// its shown cards.
	///
	/// `hold` keeps it lifted over the slot, for a shot of the drag.
	#[op("board drag {lane} {slot} [hold] {card}")]
	Drag {
		/// Lane to drop into.
		lane: usize,
		/// Slot among its shown cards.
		slot: usize,
		/// Keep holding it.
		hold: bool,
		/// The card's title (a part of it).
		card: String,
	},
	/// Opens the card page (the phone; the details sheet elsewhere) of the
	/// first card whose title holds the text.
	#[op("board page {card}")]
	Page(String),
	/// Opens the phone's Move sheet for the selected card (the card page's
	/// card while it shows).
	#[op("board move-sheet")]
	MoveSheet,
	/// Swipes the card whose title holds the text on the phone: right marks
	/// it done, `left` reveals Move and Delete.
	#[op("board swipe [left] {card}")]
	Swipe {
		/// Reveal the actions rather than mark it done.
		left: bool,
		/// The card's title (a part of it).
		card: String,
	},
	/// Taps the phone's lane chip of a lane (0-based): its section scrolls
	/// to the top.
	#[op("board chip {lane}")]
	Chip(usize),
	/// Writes the focused board's file as another program would, then waits
	/// for the reload.
	#[op("board write {markdown}")]
	Write(Markdown),
	/// Waits until the focused board's file is read.
	#[op("board wait")]
	Wait,
}

/// A board chord named by its id ([`BoardChord::id`]): what `board key`
/// runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord(pub BoardChord);

impl FromStr for Chord {
	type Err = String;

	fn from_str(id: &str) -> Result<Self, String> {
		BoardChord::from_id(id)
			.map(Self)
			.ok_or_else(|| tr!("blocks.board.not_a_board_chord_s_id_move_right_toggle").into_owned())
	}
}

impl fmt::Display for Chord {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.0.id())
	}
}

impl Arg for Chord {}

/// File text `board write` writes: one argument where `\n` stands for a
/// newline, so the command stays one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Markdown(pub String);

impl FromStr for Markdown {
	type Err = String;

	fn from_str(text: &str) -> Result<Self, String> {
		Ok(Self(text.replace("\\n", "\n")))
	}
}

impl fmt::Display for Markdown {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0.replace('\n', "\\n"))
	}
}

impl Arg for Markdown {}

impl Script {
	/// Runs it (`fixture`, `new`, `open`: a new block; the rest on the
	/// focused board block).
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let opened = match self {
			Self::Fixture(name) => Some(fixture(name).map_err(CommandError::Failed)?),
			Self::New => {
				let dir = crate::session::scratch_dir().join("board").join("new");
				// A project without a task file.
				let _ = std::fs::remove_dir_all(&dir);
				std::fs::create_dir_all(&dir).map_err(|e| CommandError::Failed(e.to_string()))?;
				Some(dir.join(super::NEW_FILES[0]))
			},
			Self::Open(path) => Some(PathBuf::from(path)),
			_ => None,
		};
		if let Some(path) = opened {
			let file = FileRef { host: hosts::LOCAL, path };
			super::open_path(app, &file, Where::Beside).ok_or_else(|| {
				CommandError::Failed(tr!("blocks.board.this_machine_is_not_attached").into_owned())
			})?;
			return Ok(Settle::Until { done: loaded, then: SETTLE_MS });
		}
		let id = super::focused(app).ok_or_else(|| {
			CommandError::Failed(tr!("blocks.board.no_board_block_has_focus").into_owned())
		})?;
		match self {
			Self::Fixture(_) | Self::New | Self::Open(_) => {},
			Self::View(view) => app.session.set_board_view(id, *view),
			Self::HideDone(on) => app.session.set_board_hide_done(id, on.on()),
			Self::Select(text) => select(app, id, text)?,
			Self::Lane(lane) => {
				let view = app.stage.board_mut(id).ok_or_else(gone)?;
				if *lane >= view.board.lanes.len() {
					return Err(CommandError::Failed(tr!(
						"blocks.board.there_is_no_lane_lane",
						lane = stencil_i18n::Arg::display(&lane)
					)));
				}
				view.cursor = None;
				view.lane = *lane;
				view.refocus = true;
				view.touch();
			},
			Self::Key(Chord(chord)) => {
				app.render();
				super::chord_in(app, id, *chord);
			},
			Self::Type(text) => {
				let input = editing(app, id)?;
				app.ui.set_input_value(input, text);
			},
			Self::Commit => {
				editing(app, id)?;
				ops::commit(app, id, false);
			},
			Self::Filter(text) => {
				let filter = app.stage.board(id).ok_or_else(gone)?.bar.filter_field;
				filter.set_value(&mut app.ui, text);
				let view = app.stage.board_mut(id).ok_or_else(gone)?;
				view.query.clone_from(text);
				view.touch();
			},
			Self::Fold(lane) => {
				if !fold(app, id, *lane) {
					return Err(CommandError::Failed(tr!(
						"blocks.board.there_is_no_lane_lane",
						lane = stencil_i18n::Arg::display(&lane)
					)));
				}
			},
			Self::Menu { lane } => {
				app.render();
				let view = app.stage.board(id).ok_or_else(gone)?;
				if *lane {
					let at = view.lane;
					let head = view.lanes.get(at).ok_or_else(gone)?.head;
					let r = app.ui.rect(head);
					ops::lane_menu(app, id, at, None, r.x + r.w - 24.0, r.y + r.h);
				} else {
					let card = view.cursor.ok_or_else(|| {
						CommandError::Failed(tr!("blocks.board.no_card_is_selected").into_owned())
					})?;
					let node = view.cards.get(&card).ok_or_else(gone)?.root;
					let r = app.ui.rect(node);
					ops::card_menu(app, id, card, r.x + r.w * 0.6, r.y + r.h * 0.6);
				}
				return Ok(Settle::After(SETTLE_MS));
			},
			Self::Drag { lane, slot, hold, card } => {
				app.render();
				drag_card(app, id, card, *lane, *slot, *hold)?;
				return Ok(Settle::After(SETTLE_MS));
			},
			Self::Write(Markdown(text)) => {
				let path = app
					.session
					.pane(id)
					.and_then(Pane::board)
					.map(|b| b.path.clone())
					.ok_or_else(gone)?;
				std::fs::write(&path, text).map_err(|e| CommandError::Failed(e.to_string()))?;
				return Ok(Settle::Until { done: caught_up, then: SETTLE_MS });
			},
			Self::Page(text) => {
				app.render();
				select(app, id, text)?;
				let card = app
					.stage
					.board(id)
					.and_then(|v| v.cursor)
					.ok_or_else(gone)?;
				super::phone::open_page(app, id, card);
			},
			Self::MoveSheet => {
				app.render();
				let view = app.stage.board(id).ok_or_else(gone)?;
				let card = view.details.or(view.cursor).ok_or_else(|| {
					CommandError::Failed(tr!("blocks.board.no_card_is_selected").into_owned())
				})?;
				super::phone::open_move(app, id, card);
				return Ok(Settle::After(SETTLE_MS));
			},
			Self::Swipe { left, card } => {
				app.render();
				select(app, id, card)?;
				let card = app
					.stage
					.board(id)
					.and_then(|v| v.cursor)
					.ok_or_else(gone)?;
				super::phone::swipe(app, id, card, *left);
				return Ok(Settle::After(SETTLE_MS * 2.0));
			},
			Self::Chip(lane) => {
				app.render();
				super::phone::jump(app, id, *lane);
				return Ok(Settle::After(SETTLE_MS * 2.0));
			},
			Self::Wait => return Ok(Settle::Until { done: loaded, then: SETTLE_MS }),
		}
		app.render();
		Ok(Settle::After(SETTLE_MS))
	}
}

/// The error for a focused board block whose view went away.
fn gone() -> CommandError {
	CommandError::Failed(tr!("blocks.board.the_board_block_has_no_view").into_owned())
}

/// Whether the focused board block read its file.
fn loaded(app: &Tern) -> bool {
	super::focused(app)
		.and_then(|id| app.stage.board(id))
		.is_some_and(|v| v.phase != Phase::Loading && v.shown.is_some())
}

/// Whether the focused board block shows what its file holds now (after
/// another program wrote it), or saw it change during an edit or a drag
/// (it catches up once that ends).
fn caught_up(app: &Tern) -> bool {
	let Some(view) = super::focused(app).and_then(|id| app.stage.board(id)) else {
		return false;
	};
	if view.stale {
		return true;
	}
	let path = app
		.session
		.pane(view.id)
		.and_then(Pane::board)
		.map(|b| &b.path);
	let disk = path.and_then(|p| std::fs::read_to_string(p).ok());
	disk.is_some_and(|disk| view.base == disk.as_str())
}

/// Copies fixture `name` (`goldens/fixtures/board/NAME.md`) to a fresh
/// `board/NAME/TODO.md` in the session's scratch directory
/// ([`crate::session::scratch_dir`]).
fn fixture(name: &str) -> Result<PathBuf, String> {
	let source = stencil_harness::fixture_root!()
		.map_err(|e| e.to_string())?
		.join(FIXTURES)
		.join(format!("{name}.md"));
	let dir = crate::session::scratch_dir().join("board").join(name);
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
	let path = dir.join(super::NEW_FILES[0]);
	std::fs::copy(&source, &path).map_err(|e| format!("{}: {e}", source.display()))?;
	Ok(path)
}

/// Selects block `id`'s first card whose title holds `text`.
fn select(app: &mut Tern, id: u64, text: &str) -> Result<(), CommandError> {
	let view = app.stage.board_mut(id).ok_or_else(gone)?;
	let (lane, card) = view
		.board
		.lanes
		.iter()
		.enumerate()
		.find_map(|(l, lane)| {
			lane
				.cards
				.iter()
				.find(|c| c.text.contains(text))
				.map(|c| (l, c.id))
		})
		.ok_or_else(|| {
			CommandError::Failed(tr!(
				"blocks.board.no_card_s_title_holds_text",
				text = format!("{text:?}")
			))
		})?;
	view.cursor = Some(card);
	view.lane = lane;
	view.reveal = true;
	view.refocus = true;
	view.touch();
	Ok(())
}

/// The inline editor's field.
fn editing(app: &mut Tern, id: u64) -> Result<NodeId, CommandError> {
	app.render();
	app.stage
		.board(id)
		.and_then(|v| v.editor.as_ref())
		.map(|e| e.input)
		.ok_or_else(|| {
			CommandError::Failed(tr!("blocks.board.no_inline_edit_is_under_way").into_owned())
		})
}

/// Folds (or unfolds) section `lane` (List); whether there is one.
fn fold(app: &mut Tern, id: u64, lane: usize) -> bool {
	let Some(view) = app.stage.board_mut(id) else {
		return false;
	};
	let Some(key) = view.board.lanes.get(lane).map(|l| l.id) else {
		return false;
	};
	if !view.folded.remove(&key) {
		view.folded.insert(key);
	}
	view.touch();
	true
}

/// Drags the card titled `text` into lane `lane` at slot `slot` in a few
/// pointer moves; `hold` keeps it lifted there.
fn drag_card(
	app: &mut Tern,
	id: u64,
	text: &str,
	lane: usize,
	slot: usize,
	hold: bool,
) -> Result<(), CommandError> {
	let view = app.stage.board(id).ok_or_else(gone)?;
	let card = view
		.board
		.lanes
		.iter()
		.flat_map(|l| &l.cards)
		.find(|c| c.text.contains(text))
		.map(|c| c.id)
		.ok_or_else(|| {
			CommandError::Failed(tr!(
				"blocks.board.no_card_s_title_holds_text",
				text = format!("{text:?}")
			))
		})?;
	let node = view.cards.get(&card).ok_or_else(gone)?.root;
	let lane_nodes = view.lanes.get(lane).ok_or_else(|| {
		CommandError::Failed(tr!(
			"blocks.board.there_is_no_lane_lane",
			lane = stencil_i18n::Arg::display(&lane)
		))
	})?;
	let (cards_el, lane_root) = (lane_nodes.cards, lane_nodes.root);
	let others: Vec<NodeId> = view.visible[lane]
		.iter()
		.filter(|&&c| c != card)
		.filter_map(|c| view.cards.get(c).map(|n| n.root))
		.collect();
	let from = app.ui.rect(node);
	let start = from.center();
	let lane_box = app.ui.rect(lane_root);
	let x = lane_box.x + lane_box.w / 2.0;
	let y = match (others.get(slot), others.last()) {
		(Some(&next), _) => app.ui.rect(next).y + 2.0,
		(None, Some(&last)) => {
			let r = app.ui.rect(last);
			r.y + r.h + 4.0
		},
		(None, None) => app.ui.rect(cards_el).y + 6.0,
	};
	let target = Vec2::new(x, y);
	drag::grab(app, id, card, start);
	const STEPS: u8 = 6;
	for step in 1..=STEPS {
		let f = f32::from(step) / f32::from(STEPS);
		let at = start + (target - start) * f;
		drag::hover(app, id, at);
	}
	if !hold {
		drag::let_go(app, id);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::{Markdown, Script};

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"board fixture launch",
			"board new",
			"board view list",
			"board hide-done on",
			"board select parser",
			"board lane 2",
			"board key move_right",
			"board type \"Ship it\"",
			"board commit",
			"board filter \"#ui\"",
			"board fold 1",
			"board menu",
			"board menu lane",
			"board drag 2 0 hold \"Write the parser\"",
			"board drag 1 3 parser",
			"board write \"- [ ] One\\\\n- [x] Two\"",
			"board wait",
		] {
			let script: Script = text.parse().expect(text);
			assert_eq!(script.to_string(), text);
		}
	}

	#[test]
	fn write_takes_backslash_n_for_newlines() {
		let script: Script = "board write \"a\\\\nb\"".parse().expect("parses");
		assert_eq!(script, Script::Write(Markdown(String::from("a\nb"))));
	}
}
