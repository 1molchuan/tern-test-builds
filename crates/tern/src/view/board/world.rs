//! `board …` world commands: board blocks in scenarios and goldens.
//!
//! They open boards (a fixture copied from `goldens/fixtures/board/NAME.md`
//! into the temp folder as `NAME/TODO.md`, a project without a task file, a
//! file), switch the view and hide-done, select cards and lanes, run any
//! board chord, type into the inline editor, filter, fold sections, open the
//! card and lane menus, drag a card (optionally still held, for a shot of
//! the drag), and write the file as another program would. `state.board_blocks`
//! describes the blocks.

use std::{fmt, path::PathBuf};

use stencil_ui::NodeId;
use stencil_window::{CommandError, Settle};

use super::{Phase, drag, ops};
use crate::{
	session::{Pane, board::View, file::Where},
	view::{Tern, keymap::BoardChord},
};

/// Where the committed board fixtures live, under the crate.
const FIXTURES: &str = "goldens/fixtures/board";

/// How long a command's effect gets to show (ms).
const SETTLE_MS: f64 = 350.0;

/// A `board` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `board fixture NAME`: a fresh copy of
	/// `goldens/fixtures/board/NAME.md` (as `tern-fixtures/board/NAME/TODO.md`
	/// in the temp folder), open beside the focused pane.
	Fixture(String),
	/// `board new`: New board block on an empty temp folder (no task file
	/// yet).
	New,
	/// `board open PATH`.
	Open(String),
	/// `board view board|list`.
	View(View),
	/// `board hide-done on|off`.
	HideDone(bool),
	/// `board select "TEXT"`: the first card whose title holds TEXT.
	Select(String),
	/// `board lane N`: lane N (0-based) with no card selected.
	Lane(usize),
	/// `board key CHORD`: runs a board chord (`board.CHORD`'s id, e.g.
	/// `move_right`).
	Key(BoardChord),
	/// `board type "TEXT"`: replaces the inline editor's text.
	Type(String),
	/// `board commit`: ⏎ in the inline editor.
	Commit,
	/// `board filter "TEXT"`.
	Filter(String),
	/// `board fold N`: folds (or unfolds) section N (List).
	Fold(usize),
	/// `board menu [lane]`: the selected card's (or lane's) menu.
	Menu(bool),
	/// `board drag LANE SLOT [hold] "TEXT"`: drags the card titled TEXT
	/// into lane LANE at slot SLOT among its shown cards; `hold` keeps it
	/// lifted over the slot.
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
	/// `board write "MARKDOWN"`: writes the focused board's file as another
	/// program would (`\n` for newlines), then waits for the reload.
	Write(String),
	/// `board wait`: until the focused board's file is read.
	Wait,
}

/// The words after a verb, joined, quotes trimmed.
fn rest(words: &[&str], from: usize) -> String {
	words
		.get(from..)
		.unwrap_or_default()
		.join(" ")
		.trim_matches('"')
		.to_owned()
}

/// `on` or `off`.
fn switch(word: Option<&&str>, what: &str) -> Result<bool, String> {
	match word.copied() {
		Some("on") => Ok(true),
		Some("off") => Ok(false),
		_ => Err(format!("board {what} takes on or off")),
	}
}

/// A number argument.
fn number(word: Option<&&str>, what: &str) -> Result<usize, String> {
	word
		.and_then(|w| w.parse().ok())
		.ok_or_else(|| format!("board {what} takes a number (0-based)"))
}

impl Script {
	/// Parses the words after `board`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let arg = words.get(1);
		match words.first().copied() {
			Some("fixture") if words.len() > 1 => Ok(Self::Fixture(rest(words, 1))),
			Some("new") => Ok(Self::New),
			Some("open") if words.len() > 1 => Ok(Self::Open(rest(words, 1))),
			Some("view") => arg
				.and_then(|w| View::from_code(w))
				.map(Self::View)
				.ok_or_else(|| String::from("board view takes board or list")),
			Some("hide-done") => switch(arg, "hide-done").map(Self::HideDone),
			Some("select") if words.len() > 1 => Ok(Self::Select(rest(words, 1))),
			Some("lane") => number(arg, "lane").map(Self::Lane),
			Some("key") => arg
				.and_then(|w| BoardChord::from_id(w))
				.map(Self::Key)
				.ok_or_else(|| {
					String::from("board key takes a board chord's id (move_right, toggle, …)")
				}),
			Some("type") => Ok(Self::Type(rest(words, 1))),
			Some("commit") => Ok(Self::Commit),
			Some("filter") => Ok(Self::Filter(rest(words, 1))),
			Some("fold") => number(arg, "fold").map(Self::Fold),
			Some("menu") => match arg.copied() {
				None => Ok(Self::Menu(false)),
				Some("lane") => Ok(Self::Menu(true)),
				Some(_) => Err(String::from("board menu takes nothing or lane")),
			},
			Some("drag") => {
				let lane = number(arg, "drag")?;
				let slot = number(words.get(2), "drag")?;
				let hold = words.get(3) == Some(&"hold");
				let card = rest(words, if hold { 4 } else { 3 });
				if card.is_empty() {
					return Err(String::from("board drag takes LANE SLOT [hold] \"<card>\""));
				}
				Ok(Self::Drag { lane, slot, hold, card })
			},
			Some("write") if words.len() > 1 => Ok(Self::Write(rest(words, 1).replace("\\n", "\n"))),
			Some("wait") => Ok(Self::Wait),
			_ => Err(String::from(
				"board takes fixture, new, open, view, hide-done, select, lane, key, type, commit, \
				 filter, fold, menu, drag, write or wait",
			)),
		}
	}

	/// Runs it (`fixture`, `new`, `open`: a new block; the rest on the
	/// focused board block).
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let opened = match self {
			Self::Fixture(name) => Some(fixture(name).map_err(CommandError::Failed)?),
			Self::New => {
				let dir = std::env::temp_dir()
					.join("tern-fixtures")
					.join("board")
					.join("new");
				// A project without a task file.
				let _ = std::fs::remove_dir_all(&dir);
				std::fs::create_dir_all(&dir).map_err(|e| CommandError::Failed(e.to_string()))?;
				Some(dir.join(super::NEW_FILES[0]))
			},
			Self::Open(path) => Some(PathBuf::from(path)),
			_ => None,
		};
		if let Some(path) = opened {
			super::open_path(app, &path, Where::Beside);
			return Ok(Settle::Until { done: loaded, then: SETTLE_MS });
		}
		let id = super::focused(app)
			.ok_or_else(|| CommandError::Failed(String::from("no board block has focus")))?;
		match self {
			Self::Fixture(_) | Self::New | Self::Open(_) => {},
			Self::View(view) => app.session.set_board_view(id, *view),
			Self::HideDone(on) => app.session.set_board_hide_done(id, *on),
			Self::Select(text) => select(app, id, text)?,
			Self::Lane(lane) => {
				let view = app.stage.board_mut(id).ok_or_else(gone)?;
				if *lane >= view.board.lanes.len() {
					return Err(CommandError::Failed(format!("there is no lane {lane}")));
				}
				view.cursor = None;
				view.lane = *lane;
				view.refocus = true;
				view.touch();
			},
			Self::Key(chord) => {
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
				let filter = app.stage.board(id).ok_or_else(gone)?.bar.filter;
				app.ui.set_input_value(filter, text);
				let view = app.stage.board_mut(id).ok_or_else(gone)?;
				view.query.clone_from(text);
				view.touch();
			},
			Self::Fold(lane) => {
				if !fold(app, id, *lane) {
					return Err(CommandError::Failed(format!("there is no lane {lane}")));
				}
			},
			Self::Menu(lane) => {
				app.render();
				let view = app.stage.board(id).ok_or_else(gone)?;
				if *lane {
					let at = view.lane;
					let head = view.lanes.get(at).ok_or_else(gone)?.head;
					let r = app.ui.rect(head);
					ops::lane_menu(app, id, at, r.x + r.w - 24.0, r.y + r.h);
				} else {
					let card = view
						.cursor
						.ok_or_else(|| CommandError::Failed(String::from("no card is selected")))?;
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
			Self::Write(text) => {
				let path = app
					.session
					.pane(id)
					.and_then(Pane::board)
					.map(|b| b.path.clone())
					.ok_or_else(gone)?;
				std::fs::write(&path, text).map_err(|e| CommandError::Failed(e.to_string()))?;
				return Ok(Settle::Until { done: caught_up, then: SETTLE_MS });
			},
			Self::Wait => return Ok(Settle::Until { done: loaded, then: SETTLE_MS }),
		}
		app.render();
		Ok(Settle::After(SETTLE_MS))
	}
}

/// The error for a focused board block whose view went away.
fn gone() -> CommandError {
	CommandError::Failed(String::from("the board block has no view"))
}

/// Whether the focused board block read its file.
fn loaded(app: &Tern) -> bool {
	super::focused(app)
		.and_then(|id| app.stage.board(id))
		.is_some_and(|v| v.phase != Phase::Loading && v.shown.is_some())
}

/// Whether the focused board block shows what its file holds now (after
/// another program wrote it).
fn caught_up(app: &Tern) -> bool {
	let Some(view) = super::focused(app).and_then(|id| app.stage.board(id)) else {
		return false;
	};
	let path = app
		.session
		.pane(view.id)
		.and_then(Pane::board)
		.map(|b| &b.path);
	let disk = path.and_then(|p| std::fs::read_to_string(p).ok());
	disk.is_some() && disk == view.disk
}

/// Copies fixture `name` (`goldens/fixtures/board/NAME.md`) to a fresh
/// `NAME/TODO.md` under the temp folder.
fn fixture(name: &str) -> Result<PathBuf, String> {
	let source = stencil_window::fixture_root!()
		.map_err(|e| e.to_string())?
		.join(FIXTURES)
		.join(format!("{name}.md"));
	let dir = std::env::temp_dir()
		.join("tern-fixtures")
		.join("board")
		.join(name);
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
		.ok_or_else(|| CommandError::Failed(format!("no card's title holds {text:?}")))?;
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
		.ok_or_else(|| CommandError::Failed(String::from("no inline edit is under way")))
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
		.ok_or_else(|| CommandError::Failed(format!("no card's title holds {text:?}")))?;
	let node = view.cards.get(&card).ok_or_else(gone)?.root;
	let lane_nodes = view
		.lanes
		.get(lane)
		.ok_or_else(|| CommandError::Failed(format!("there is no lane {lane}")))?;
	let (cards_el, lane_root) = (lane_nodes.cards, lane_nodes.root);
	let others: Vec<NodeId> = view.visible[lane]
		.iter()
		.filter(|&&c| c != card)
		.filter_map(|c| view.cards.get(c).map(|n| n.root))
		.collect();
	let from = app.ui.rect(node);
	let start = (from.x + from.w / 2.0, from.y + from.h / 2.0);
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
	drag::grab(app, id, card, start);
	const STEPS: u8 = 6;
	for step in 1..=STEPS {
		let f = f32::from(step) / f32::from(STEPS);
		let at = (start.0 + (x - start.0) * f, start.1 + (y - start.1) * f);
		drag::hover(app, id, at);
	}
	if !hold {
		drag::let_go(app, id);
	}
	Ok(())
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Fixture(name) => write!(f, "board fixture {name}"),
			Self::New => write!(f, "board new"),
			Self::Open(path) => write!(f, "board open {path}"),
			Self::View(view) => write!(f, "board view {}", view.code()),
			Self::HideDone(on) => write!(f, "board hide-done {}", if *on { "on" } else { "off" }),
			Self::Select(text) => write!(f, "board select {text:?}"),
			Self::Lane(lane) => write!(f, "board lane {lane}"),
			Self::Key(chord) => write!(f, "board key {}", chord.id()),
			Self::Type(text) => write!(f, "board type {text:?}"),
			Self::Commit => write!(f, "board commit"),
			Self::Filter(text) => write!(f, "board filter {text:?}"),
			Self::Fold(lane) => write!(f, "board fold {lane}"),
			Self::Menu(false) => write!(f, "board menu"),
			Self::Menu(true) => write!(f, "board menu lane"),
			Self::Drag { lane, slot, hold, card } => {
				let hold = if *hold { " hold" } else { "" };
				write!(f, "board drag {lane} {slot}{hold} {card:?}")
			},
			Self::Write(text) => write!(f, "board write {:?}", text.replace('\n', "\\n")),
			Self::Wait => write!(f, "board wait"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"board fixture launch",
			"board new",
			"board view list",
			"board hide-done on",
			"board select \"parser\"",
			"board lane 2",
			"board key move_right",
			"board type \"Ship it\"",
			"board commit",
			"board filter \"#ui\"",
			"board fold 1",
			"board menu lane",
			"board drag 2 0 hold \"Write the parser\"",
			"board wait",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
	}
}
