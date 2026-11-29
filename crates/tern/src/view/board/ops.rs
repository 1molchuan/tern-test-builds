//! What a board block does: moving the selection, changing the board
//! (every change through [`change`]: onto the undo stack, then the file),
//! the inline editor, the filter, the details sheet's fields and the card
//! and lane menus.
//!
//! The selection walks the cards a lane *shows* (the filter and hide-done
//! applied), and moves land between shown cards: a card moved past a
//! hidden one keeps it where it was.

use stencil_board::{Board, CardId};
use stencil_i18n::tr;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, PointerButton};

use super::{BoardView, Phase, io, phone, render};
use crate::{
	session::{Pane, board::View, hosts},
	view::{
		Tern,
		file::{self, FileRef, Where},
		keymap::BoardChord,
		menus,
	},
};

/// How long notes wait after the last keystroke before they're written
/// (ms).
const NOTES_MS: f64 = 600.0;

/// An inline edit under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
	/// A card's title.
	Card(CardId),
	/// A new card's title before the card exists: in lane `lane` at `at`
	/// among its shown cards.
	New {
		/// The lane.
		lane: usize,
		/// Where among its shown cards.
		at:   usize,
	},
	/// A lane's title.
	Lane(usize),
	/// A new lane's title, the lane to go at this index.
	NewLane(usize),
}

impl Edit {
	/// Its name in `state`.
	pub(super) const fn code(self) -> &'static str {
		match self {
			Self::Card(_) => "card",
			Self::New { .. } => "new",
			Self::Lane(_) => "lane",
			Self::NewLane(_) => "new_lane",
		}
	}
}

/// A direction a card moves in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
	/// Up its lane (List: into the section above at its top).
	Up,
	/// Down its lane (List: into the section below).
	Down,
	/// Into the lane to the left.
	Left,
	/// Into the lane to the right.
	Right,
}

/// Block `id`'s view, mutably.
fn view_mut(app: &mut Tern, id: u64) -> Option<&mut BoardView> {
	app.stage.board_mut(id)
}

/// How block `id` shows its cards (the phone: always the list's sections).
pub(super) fn shown_as(app: &Tern, id: u64) -> View {
	if crate::view::phone::on(app) {
		return View::List;
	}
	app.session
		.pane(id)
		.and_then(Pane::board)
		.map_or(View::Board, |b| b.view)
}

/// Applies `f` to block `id`'s board; when the board changed, the old one
/// goes onto the undo stack and the file is written. `None` before the
/// board is read, and when its file takes no change (the board stays as it
/// was, and a toast says why).
pub(super) fn change<R>(app: &mut Tern, id: u64, f: impl FnOnce(&mut Board) -> R) -> Option<R> {
	change_result(app, id, f).map(|(value, _)| value)
}

/// The normal undo/autosave transaction, retaining for API callers whether
/// it asked a save (or why that failed).
pub(super) fn change_result<R>(
	app: &mut Tern,
	id: u64,
	f: impl FnOnce(&mut Board) -> R,
) -> Option<(R, Result<bool, String>)> {
	let view = view_mut(app, id)?;
	if view.phase != Phase::Ready {
		return None;
	}
	let before = view.board.clone();
	let out = f(&mut view.board);
	if view.board == before {
		return Some((out, Ok(false)));
	}
	if !io::writable(app, id) {
		if let Some(view) = view_mut(app, id) {
			view.board = before;
		}
		return None;
	}
	if let Some(view) = view_mut(app, id) {
		view.history.record(before);
		view.rev += 1;
	}
	Some((out, io::write(app, id)))
}

/// Runs `f`, then glides the cards it moved to their new places.
fn glide(app: &mut Tern, id: u64, f: impl FnOnce(&mut Tern)) {
	render::glide(app, id, None, |app| {
		f(app);
		render::sync_view(app, id);
	});
}

/// Selects `card` (or lane `lane` with no card) and scrolls it into view.
fn select(app: &mut Tern, id: u64, card: Option<CardId>, lane: usize) {
	if let Some(view) = view_mut(app, id) {
		view.cursor = card;
		view.lane = lane;
		view.reveal = true;
		view.touch();
	}
}

/// The model index in lane `lane`, with `card` taken out, of slot `slot`
/// among the cards it shows (without `card`): before the shown card there,
/// past the end after the last shown one (the top when none shows).
pub(super) fn slot_index(view: &BoardView, lane: usize, slot: usize, card: CardId) -> usize {
	let Some(cards) = view.board.lanes.get(lane).map(|l| &l.cards) else {
		return 0;
	};
	let rest: Vec<CardId> = cards.iter().map(|c| c.id).filter(|&c| c != card).collect();
	let shown: Vec<CardId> = view
		.visible
		.get(lane)
		.map_or_default(|v| v.iter().copied().filter(|&c| c != card).collect());
	let at = |c: &CardId| rest.iter().position(|r| r == c);
	match shown.get(slot) {
		Some(next) => at(next).unwrap_or(rest.len()),
		None => shown.last().and_then(at).map_or_default(|p| p + 1),
	}
}

/// Moves `card` of block `id` to slot `slot` among lane `lane`'s shown
/// cards (marking it done or open when that lane is or was the done lane);
/// it stays selected.
pub(super) fn move_to(app: &mut Tern, id: u64, card: CardId, lane: usize, slot: usize) {
	let Some(at) = app.stage.board(id).map(|v| slot_index(v, lane, slot, card)) else {
		return;
	};
	if change(app, id, |b| b.move_card(card, lane, at))
		.flatten()
		.is_some()
	{
		select(app, id, Some(card), lane);
	}
}

/// Runs `chord` in block `id` (keys, palette, menus, toolbar).
pub(super) fn chord(app: &mut Tern, id: u64, chord: BoardChord) {
	match chord {
		BoardChord::Up => step(app, id, -1),
		BoardChord::Down => step(app, id, 1),
		BoardChord::Left => lane_step(app, id, -1),
		BoardChord::Right => lane_step(app, id, 1),
		BoardChord::First => edge(app, id, false),
		BoardChord::Last => edge(app, id, true),
		BoardChord::MoveUp => shift(app, id, Dir::Up),
		BoardChord::MoveDown => shift(app, id, Dir::Down),
		BoardChord::MoveLeft => shift(app, id, Dir::Left),
		BoardChord::MoveRight => shift(app, id, Dir::Right),
		BoardChord::Toggle => {
			if let Some(card) = app.stage.board(id).and_then(|v| v.cursor) {
				toggle(app, id, card);
			}
		},
		BoardChord::Edit => edit_cursor(app, id),
		BoardChord::NewBelow => new_card(app, id, true),
		BoardChord::NewAbove => new_card(app, id, false),
		BoardChord::Delete => delete(app, id),
		BoardChord::Undo => undo(app, id, false),
		BoardChord::Redo => undo(app, id, true),
		BoardChord::Details => {
			if let Some(view) = view_mut(app, id) {
				view.details = if view.details.is_some() && view.details == view.cursor {
					None
				} else {
					view.cursor
				};
				view.touch();
			}
		},
		BoardChord::Filter => focus_filter(app, id),
		BoardChord::SwitchView => {
			let next = match shown_as(app, id) {
				View::Board => View::List,
				View::List => View::Board,
			};
			app.session.set_board_view(id, next);
			if let Some(view) = view_mut(app, id) {
				view.reveal = true;
				view.refocus = true;
			}
		},
		BoardChord::HideDone => {
			let hide = app
				.session
				.pane(id)
				.and_then(Pane::board)
				.is_some_and(|b| b.hide_done);
			app.session.set_board_hide_done(id, !hide);
			if let Some(view) = view_mut(app, id) {
				view.refocus = true;
			}
		},
		BoardChord::Clear => clear(app, id),
		BoardChord::NewLane => {
			if let Some(view) = view_mut(app, id) {
				let at = if view.board.lanes.is_empty() {
					0
				} else {
					view.lane + 1
				};
				start(view, Edit::NewLane(at));
			}
		},
		BoardChord::RenameLane => {
			if let Some(view) = view_mut(app, id)
				&& view.lane < view.board.lanes.len()
			{
				start(view, Edit::Lane(view.lane));
			}
		},
		BoardChord::MoveLaneLeft => move_lane(app, id, -1),
		BoardChord::MoveLaneRight => move_lane(app, id, 1),
		BoardChord::DeleteLane => delete_lane(app, id),
		BoardChord::DoneLane => {
			let Some((lane, on)) = app
				.stage
				.board(id)
				.and_then(|v| Some((v.lane, !v.board.lanes.get(v.lane)?.complete)))
			else {
				return;
			};
			change(app, id, |b| b.set_complete(lane, on));
		},
		BoardChord::OpenMarkdown => {
			let Some(path) = app
				.session
				.pane(id)
				.and_then(Pane::board)
				.map(|b| b.path.clone())
			else {
				return;
			};
			file::open(app, file::Open {
				file: FileRef { host: hosts::host_of(id), path },
				line: None,
				col:  None,
				how:  Where::Beside,
			});
		},
	}
}

/// Starts `edit` in `view` (the editor mounts at the next sync).
const fn start(view: &mut BoardView, edit: Edit) {
	view.edit = Some(edit);
	view.touch();
}

/// ↑↓: the shown card `delta` away in the lane (List: on through the
/// unfolded sections); with nothing selected, the lane's first (or last).
fn step(app: &mut Tern, id: u64, delta: isize) {
	let list = shown_as(app, id) == View::List;
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let flat: Vec<(usize, CardId)> = if list {
		view
			.visible
			.iter()
			.enumerate()
			.filter(|&(l, _)| !view.folded.contains(&view.board.lanes[l].id))
			.flat_map(|(l, cards)| cards.iter().map(move |&c| (l, c)))
			.collect()
	} else {
		view
			.visible
			.get(view.lane)
			.map_or_default(|cards| cards.iter().map(|&c| (view.lane, c)).collect())
	};
	if flat.is_empty() {
		return;
	}
	let at = view
		.cursor
		.and_then(|c| flat.iter().position(|&(_, f)| f == c));
	let to = match at {
		Some(at) => at.saturating_add_signed(delta).min(flat.len() - 1),
		None if delta < 0 => flat.len() - 1,
		None => 0,
	};
	let (lane, card) = flat[to];
	select(app, id, Some(card), lane);
}

/// ←→: the lane `delta` away, at the same place among its shown cards
/// (an empty or folded lane is selected itself).
fn lane_step(app: &mut Tern, id: u64, delta: isize) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let lanes = view.board.lanes.len();
	if lanes == 0 {
		return;
	}
	let index = view
		.cursor
		.and_then(|c| view.shown_at(c))
		.map_or_default(|(_, i)| i);
	let to = view.lane.saturating_add_signed(delta).min(lanes - 1);
	if to == view.lane && view.cursor.is_some() {
		return;
	}
	let folded = view.folded.contains(&view.board.lanes[to].id);
	let card = view
		.visible
		.get(to)
		.filter(|_| !folded)
		.and_then(|cards| cards.get(index.min(cards.len().saturating_sub(1))))
		.copied();
	select(app, id, card, to);
}

/// Home / End: the lane's first or last shown card (List: the board's).
fn edge(app: &mut Tern, id: u64, last: bool) {
	let list = shown_as(app, id) == View::List;
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let pick = |cards: &Vec<CardId>| if last { cards.last() } else { cards.first() }.copied();
	let found = if list {
		let mut lanes: Vec<usize> = (0..view.visible.len())
			.filter(|&l| !view.folded.contains(&view.board.lanes[l].id))
			.collect();
		if last {
			lanes.reverse();
		}
		lanes
			.into_iter()
			.find_map(|l| pick(&view.visible[l]).map(|c| (l, c)))
	} else {
		view
			.visible
			.get(view.lane)
			.and_then(pick)
			.map(|c| (view.lane, c))
	};
	if let Some((lane, card)) = found {
		select(app, id, Some(card), lane);
	}
}

/// ⌥↑↓←→: moves the selected card one place that way.
fn shift(app: &mut Tern, id: u64, dir: Dir) {
	let list = shown_as(app, id) == View::List;
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(card) = view.cursor else {
		return;
	};
	let Some((lane, at)) = view.shown_at(card) else {
		return;
	};
	let lanes = view.board.lanes.len();
	let len = view.visible[lane].len();
	let target = match dir {
		Dir::Up if at > 0 => Some((lane, at - 1)),
		Dir::Down if at + 1 < len => Some((lane, at + 1)),
		// The list runs on into the next section.
		Dir::Up if list && lane > 0 => Some((lane - 1, usize::MAX)),
		Dir::Down if list && lane + 1 < lanes => Some((lane + 1, 0)),
		Dir::Left if lane > 0 => Some((lane - 1, at)),
		Dir::Right if lane + 1 < lanes => Some((lane + 1, at)),
		_ => None,
	};
	let Some((to, slot)) = target else {
		return;
	};
	glide(app, id, |app| move_to(app, id, card, to, slot));
}

/// Marks `card` done (or open again). A card that leaves the lane (into
/// the done lane, or hidden) hands the selection to its neighbor there.
pub(super) fn toggle(app: &mut Tern, id: u64, card: CardId) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(done) = view.board.card(card).map(|c| !c.done()) else {
		return;
	};
	let place = view.shown_at(card);
	let next = place.and_then(|(l, i)| {
		let cards = &view.visible[l];
		cards
			.get(i + 1)
			.or_else(|| i.checked_sub(1).and_then(|p| cards.get(p)))
			.copied()
	});
	let selected = view.cursor == Some(card);
	glide(app, id, |app| {
		let Some(now) = change(app, id, |b| b.set_done(card, done)).flatten() else {
			return;
		};
		if let (Some((lane, _)), true) = (place, selected)
			&& now.0 != lane
		{
			select(app, id, next, lane);
		}
	});
}

/// ⏎: edits the selected card's title (an empty lane: a new card there).
fn edit_cursor(app: &mut Tern, id: u64) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	match view.cursor {
		Some(card) => start(view, Edit::Card(card)),
		None if view.lane < view.board.lanes.len() => {
			start(view, Edit::New { lane: view.lane, at: 0 });
		},
		None => {},
	}
}

/// N / ⇧N: a new card's editor below (or above) the selected card, else at
/// the selected lane's end (or top); a board without lanes gets one first.
fn new_card(app: &mut Tern, id: u64, below: bool) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	if view.board.lanes.is_empty() {
		start(view, Edit::NewLane(0));
		return;
	}
	let edit = if let Some((lane, at)) = view.cursor.and_then(|c| view.shown_at(c)) {
		Edit::New { lane, at: if below { at + 1 } else { at } }
	} else {
		let shown = view.visible.get(view.lane).map_or_default(Vec::len);
		Edit::New { lane: view.lane, at: if below { shown } else { 0 } }
	};
	start(view, edit);
}

/// A new card's editor in lane `lane` at slot `at` (the lanes' + buttons).
pub(super) fn add_card(app: &mut Tern, id: u64, lane: usize, at: usize) {
	if let Some(view) = view_mut(app, id) {
		view.lane = lane;
		start(view, Edit::New { lane, at });
	}
	app.render();
}

/// ⌫: deletes the selected card; the toast offers Undo.
fn delete(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(card) = view.cursor else {
		return;
	};
	let next = view.shown_at(card).and_then(|(l, i)| {
		let cards = &view.visible[l];
		cards
			.get(i + 1)
			.or_else(|| i.checked_sub(1).and_then(|p| cards.get(p)))
			.map(|&c| (l, c))
	});
	let lane = view.lane;
	let mut text = String::new();
	glide(app, id, |app| {
		let Some(gone) = change(app, id, |b| b.remove_card(card)).flatten() else {
			return;
		};
		text = gone.text;
		select(app, id, next.map(|(_, c)| c), next.map_or(lane, |(l, _)| l));
		if let Some(view) = view_mut(app, id)
			&& view.details == Some(card)
		{
			view.details = None;
		}
	});
	if crate::view::phone::on(app) {
		phone::deleted(app, id, &tr!("blocks.board.deleted_card"));
		return;
	}
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("blocks.board.deleted_card"),
		&text,
		&tr!("blocks.board.undo"),
		"⌘Z",
		move |app: &mut Tern| super::chord_in(app, id, BoardChord::Undo),
	);
}

/// ⌘Z / ⇧⌘Z: the board before the last change (or after the last undo),
/// written to the file (none on a file that takes no change).
fn undo(app: &mut Tern, id: u64, redo: bool) {
	if !io::writable(app, id) {
		return;
	}
	glide(app, id, |app| {
		let Some(view) = view_mut(app, id) else {
			return;
		};
		let now = view.board.clone();
		let back = if redo {
			view.history.redo(now)
		} else {
			view.history.undo(now)
		};
		if let Some(board) = back {
			view.board = board;
			view.rev += 1;
			view.reveal = true;
			let _ = io::write(app, id);
		}
	});
}

/// Esc: closes the details, else clears the filter, else the selection.
fn clear(app: &mut Tern, id: u64) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	if view.details.take().is_none() && !view.query.is_empty() {
		view.query.clear();
	} else if view.details.is_none() {
		view.cursor = None;
	}
	view.refocus = true;
	view.touch();
}

/// Moves the selected lane `delta` places (with its cards).
fn move_lane(app: &mut Tern, id: u64, delta: isize) {
	let Some((from, lanes)) = app.stage.board(id).map(|v| (v.lane, v.board.lanes.len())) else {
		return;
	};
	let to = from
		.saturating_add_signed(delta)
		.min(lanes.saturating_sub(1));
	if to == from {
		return;
	}
	glide(app, id, |app| {
		if change(app, id, |b| b.move_lane(from, to)) == Some(true)
			&& let Some(view) = view_mut(app, id)
		{
			view.lane = to;
			view.touch();
		}
	});
}

/// Deletes the selected lane with its cards; the toast offers Undo.
fn delete_lane(app: &mut Tern, id: u64) {
	let Some(lane) = app.stage.board(id).map(|v| v.lane) else {
		return;
	};
	let Some(gone) = change(app, id, |b| b.remove_lane(lane)).flatten() else {
		return;
	};
	if let Some(view) = view_mut(app, id) {
		view.cursor = None;
		view.touch();
	}
	let title = gone
		.title
		.unwrap_or_else(|| render::untitled().into_owned());
	let cards = gone.cards.len();
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("blocks.board.deleted_lane"),
		&format!("{title} · {cards} card{}", if cards == 1 { "" } else { "s" }),
		&tr!("blocks.board.undo"),
		"⌘Z",
		move |app: &mut Tern| super::chord_in(app, id, BoardChord::Undo),
	);
}

/// An empty board's Todo · Doing · Done.
pub(super) fn start_lanes(app: &mut Tern, id: u64) {
	change(app, id, |b| {
		for (at, title) in ["Todo", "Doing", "Done"].into_iter().enumerate() {
			b.insert_lane(at, title);
		}
	});
	if let Some(view) = view_mut(app, id) {
		view.lane = 0;
		view.refocus = true;
	}
	app.render();
}

/// Reads a block's file again after it failed.
pub(super) fn retry(app: &mut Tern, id: u64) {
	io::unbind(app, id);
	app.render();
}

// ---------------------------------------------------------------- editor

/// Keys in the inline editor: ⏎ keeps the text (a new card's ⏎ starts the
/// next one below it), Esc drops it.
pub(super) fn editor_key(app: &mut Tern, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) if !ev.mods.shift => {
			ev.prevent();
			ev.stop();
			commit(app, id, true);
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			cancel(app, id);
		},
		Some(Key::Tab) => {
			ev.prevent();
			ev.stop();
			commit(app, id, false);
		},
		_ => {},
	}
}

/// The inline editor lost focus: keeps a typed text (an empty new card or
/// lane goes). Ignored while focus is still in the current editor (an
/// older one went away).
pub(super) fn editor_blur(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(editor) = &view.editor else {
		return;
	};
	if app.ui.focused() == Some(editor.input) || view.edit != Some(editor.edit) {
		return;
	}
	commit(app, id, false);
}

/// Drops the inline edit.
pub(super) fn cancel(app: &mut Tern, id: u64) {
	if let Some(view) = view_mut(app, id) {
		view.edit = None;
		view.refocus = true;
		view.touch();
	}
	io::catch_up(app, id);
	app.render();
}

/// Keeps the inline editor's text: a card's or lane's new title, a new
/// card or lane. With `next`, a new card (or lane) goes on to the next new
/// card below it.
pub(super) fn commit(app: &mut Tern, id: u64, next: bool) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	let (Some(edit), Some(input)) = (view.edit.take(), view.editor.as_ref().map(|e| e.input)) else {
		return;
	};
	let text = app.ui.input_value(input).trim().to_owned();
	let _span = tracing::debug_span!("board_edit", id, kind = edit.code()).entered();
	match edit {
		Edit::Card(card) => {
			if !text.is_empty() {
				change(app, id, |b| b.set_text(card, &text));
			}
		},
		Edit::New { lane, at } => {
			if !text.is_empty() {
				let index = app
					.stage
					.board(id)
					.map(|v| slot_index(v, lane, at, CardId(u64::MAX)));
				let card =
					index.and_then(|index| change(app, id, |b| b.insert_card(lane, index, &text)));
				if let Some(card) = card {
					select(app, id, Some(card), lane);
					if next && let Some(view) = view_mut(app, id) {
						view.edit = Some(Edit::New { lane, at: at + 1 });
					}
				}
			}
		},
		Edit::Lane(lane) => {
			if !text.is_empty() {
				change(app, id, |b| b.rename_lane(lane, &text));
			}
		},
		Edit::NewLane(at) => {
			if !text.is_empty() && change(app, id, |b| b.insert_lane(at, &text)).is_some() {
				select(app, id, None, at);
				if next && let Some(view) = view_mut(app, id) {
					view.edit = Some(Edit::New { lane: at, at: 0 });
				}
			}
		},
	}
	if let Some(view) = view_mut(app, id) {
		view.refocus = view.edit.is_none();
		view.touch();
	}
	io::catch_up(app, id);
	app.render();
}

// ---------------------------------------------------------------- pointer

/// The lane holding `node` in block `id`.
pub(super) fn lane_of(app: &Tern, id: u64, node: stencil_ui::NodeId) -> Option<usize> {
	let lane = app.ui.closest(node, ".bd-lane")?;
	app.stage
		.board(id)?
		.lanes
		.iter()
		.position(|n| n.root == lane)
}

/// The card under `node` in block `id`.
pub(super) fn card_of(app: &Tern, id: u64, node: stencil_ui::NodeId) -> Option<CardId> {
	let root = app.ui.closest(node, ".bd-card")?;
	app.stage.board(id)?.owner.get(&root).copied()
}

/// A click in the lanes (delegated): a card's circle marks it done, the
/// lanes' buttons add cards, open the lane menu or fold a section (List: a
/// click on the section's header folds it too).
pub(super) fn click(app: &mut Tern, id: u64, ev: &mut Event) {
	if phone::click(app, id, ev) {
		return;
	}
	let t = ev.target;
	if app.ui.closest(t, ".bd-ck").is_some()
		&& let Some(card) = card_of(app, id, t)
	{
		ev.stop();
		toggle(app, id, card);
		app.render();
		return;
	}
	let Some(lane) = lane_of(app, id, t) else {
		return;
	};
	if app.ui.closest(t, ".bd-add").is_some() {
		let shown = app
			.stage
			.board(id)
			.and_then(|v| v.visible.get(lane))
			.map_or_default(Vec::len);
		add_card(app, id, lane, shown);
	} else if app.ui.closest(t, ".bd-lplus").is_some() {
		add_card(app, id, lane, 0);
	} else if let Some(more) = app.ui.closest(t, ".bd-lmore") {
		let r = app.ui.rect(more);
		lane_menu(app, id, lane, Some(more), r.x, r.y + r.h + 4.0);
	} else if app.ui.closest(t, ".bd-fold").is_some()
		|| (shown_as(app, id) == View::List
			&& app.ui.closest(t, ".bd-lh").is_some()
			&& app.ui.closest(t, "button,input,.bd-lt").is_none())
	{
		fold(app, id, lane);
	}
}

/// Folds or unfolds lane `lane`'s section (List).
pub(super) fn fold(app: &mut Tern, id: u64, lane: usize) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	let Some(key) = view.board.lanes.get(lane).map(|l| l.id) else {
		return;
	};
	if !view.folded.remove(&key) {
		view.folded.insert(key);
		if view
			.cursor
			.is_some_and(|c| view.board.find(c).is_some_and(|(l, _)| l == lane))
		{
			view.cursor = None;
		}
	}
	view.lane = lane;
	view.touch();
	app.render();
}

/// A double click: on a card, edit its title; on a lane's title, rename it.
pub(super) fn double_click(app: &mut Tern, id: u64, ev: &mut Event) {
	let t = ev.target;
	if app.ui.closest(t, ".bd-ck,input,button").is_some() {
		return;
	}
	if let Some(card) = card_of(app, id, t) {
		if let Some(view) = view_mut(app, id) {
			view.cursor = Some(card);
			start(view, Edit::Card(card));
		}
	} else if app.ui.closest(t, ".bd-lt").is_some()
		&& let Some(lane) = lane_of(app, id, t)
		&& let Some(view) = view_mut(app, id)
	{
		view.lane = lane;
		start(view, Edit::Lane(lane));
	} else {
		return;
	}
	ev.stop();
	app.render();
}

/// The menu of `card` at (`x`, `y`): edit, details, done, move, copy,
/// delete.
pub(super) fn card_menu(app: &mut Tern, id: u64, card: CardId, x: f32, y: f32) {
	if crate::view::phone::on(app) {
		phone::card_menu(app, id, card, x, y);
		return;
	}
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(done) = view.board.card(card).map(stencil_board::Card::done) else {
		return;
	};
	let here = view.board.find(card).map_or_default(|(l, _)| l);
	let lanes: Vec<MenuItem<Tern>> = view
		.board
		.lanes
		.iter()
		.enumerate()
		.map(|(l, lane)| {
			MenuItem::new(
				lane
					.title
					.clone()
					.unwrap_or_else(|| render::untitled().into_owned()),
			)
			.checked(l == here)
			.on_click(move |app: &mut Tern| {
				if l != here {
					glide(app, id, |app| move_to(app, id, card, l, 0));
					app.render();
				}
			})
		})
		.collect();
	let item = |chord: BoardChord, icon: Icon| super::chord_item(id, chord, Some(icon), false);
	let toggle = MenuItem::new(if done {
		tr!("blocks.board.mark_open")
	} else {
		tr!("blocks.board.mark_done")
	})
	.lead(Icon::Check)
	.sub(super::chord_keys(BoardChord::Toggle))
	.on_click(move |app: &mut Tern| {
		toggle(app, id, card);
		app.render();
	});
	let items = vec![
		item(BoardChord::Edit, Icon::Pen),
		item(BoardChord::Details, Icon::Note),
		toggle,
		MenuItem::submenu(tr!("blocks.board.move_to"), lanes),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.board.copy_as_markdown"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| {
				super::copy(app, id);
			}),
		MenuItem::separator(),
		item(BoardChord::Delete, Icon::Trash),
	];
	menus::open_at(app, x, y, items);
}

/// The menu of lane `lane` at (`x`, `y`): new card, rename, move, done
/// lane, delete. The lane's ⋯ button (`invoker`) toggles it.
pub(super) fn lane_menu(
	app: &mut Tern,
	id: u64,
	lane: usize,
	invoker: Option<stencil_ui::NodeId>,
	x: f32,
	y: f32,
) {
	if invoker.is_some_and(|i| menus::untoggle(app, i)) {
		return;
	}
	if crate::view::phone::on(app) {
		phone::lane_menu(app, id, lane, invoker, x, y);
		return;
	}
	let Some(view) = view_mut(app, id) else {
		return;
	};
	let Some(complete) = view.board.lanes.get(lane).map(|l| l.complete) else {
		return;
	};
	if view
		.cursor
		.and_then(|c| view.board.find(c))
		.is_none_or(|(l, _)| l != lane)
	{
		view.cursor = None;
	}
	view.lane = lane;
	view.touch();
	let lanes = view.board.lanes.len();
	let by_name = !complete && view.board.done_lane() == Some(lane);
	let item = |chord: BoardChord, icon: Option<Icon>, enabled: bool| {
		super::chord_item(id, chord, icon, !enabled)
	};
	let items = vec![
		MenuItem::new(tr!("blocks.board.new_card"))
			.lead(Icon::Plus)
			.on_click(move |app: &mut Tern| add_card(app, id, lane, 0)),
		item(BoardChord::RenameLane, Some(Icon::Pen), true),
		item(BoardChord::NewLane, Some(Icon::Columns), true),
		MenuItem::separator(),
		item(BoardChord::MoveLaneLeft, Some(Icon::ArrowLeft), lane > 0),
		item(BoardChord::MoveLaneRight, Some(Icon::ArrowRight), lane + 1 < lanes),
		MenuItem::new(BoardChord::DoneLane.label())
			.sub(if by_name {
				tr!("blocks.board.by_its_name")
			} else {
				std::borrow::Cow::Borrowed("")
			})
			.checked(complete || by_name)
			.disabled(by_name)
			.on_click(move |app: &mut Tern| super::chord_in(app, id, BoardChord::DoneLane)),
		MenuItem::separator(),
		item(BoardChord::DeleteLane, Some(Icon::Trash), true),
	];
	app.render();
	match invoker.filter(|&i| app.ui.contains(i)) {
		Some(invoker) => {
			menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			menus::open_at(app, x, y, items);
		},
	}
}

// ---------------------------------------------------------------- filter

/// Focuses block `id`'s filter, its text selected.
pub(super) fn focus_filter(app: &mut Tern, id: u64) {
	let Some(filter) = app.stage.board(id).map(|v| v.bar.filter) else {
		return;
	};
	app.ui.focus(filter);
	app.ui.select_input(filter);
}

/// The filter's text changed.
pub(super) fn filtered(app: &mut Tern, id: u64, text: &str) {
	if let Some(view) = view_mut(app, id) {
		text.clone_into(&mut view.query);
		view.touch();
	}
	app.render();
}

/// Keys in the filter: ↓ or ⏎ go back to the cards (the first shown one
/// selected), Esc clears it, then goes back.
pub(super) fn filter_key(app: &mut Tern, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Down | Key::Enter) => {
			ev.prevent();
			ev.stop();
			if let Some(view) = view_mut(app, id) {
				if view.cursor.is_none_or(|c| view.shown_at(c).is_none()) {
					let first = view
						.visible
						.iter()
						.enumerate()
						.find_map(|(l, cards)| Some((l, *cards.first()?)));
					if let Some((lane, card)) = first {
						view.cursor = Some(card);
						view.lane = lane;
					}
				}
				view.refocus = true;
				view.reveal = true;
				view.touch();
			}
			app.render();
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			clear_filter(app, id);
		},
		_ => {},
	}
}

/// Clears block `id`'s filter; the cards take the keys.
pub(super) fn clear_filter(app: &mut Tern, id: u64) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	view.query.clear();
	view.refocus = true;
	view.reveal = true;
	view.touch();
	let filter = view.bar.filter_field;
	filter.set_value(&mut app.ui, "");
	app.render();
}

// ---------------------------------------------------------------- details

/// Closes the details sheet; the cards take the keys.
pub(super) fn close_details(app: &mut Tern, id: u64) {
	commit_notes(app, id);
	if let Some(view) = view_mut(app, id) {
		view.details = None;
		view.refocus = true;
		view.touch();
	}
	app.render();
}

/// The sheet's circle: marks its card done or open.
pub(super) fn toggle_details(app: &mut Tern, id: u64) {
	if let Some(card) = app.stage.board(id).and_then(|v| v.details) {
		toggle(app, id, card);
		app.render();
	}
}

/// Keys in the sheet's title: ⏎ keeps it and goes back to the cards, Esc
/// restores it.
pub(super) fn sheet_title_key(app: &mut Tern, id: u64, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			commit_sheet_title(app, id);
			if let Some(view) = view_mut(app, id) {
				view.refocus = true;
				view.touch();
			}
			app.render();
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			let Some(view) = view_mut(app, id) else {
				return;
			};
			let phone = view.phone;
			let (field, text) = (
				view.sheet.title_field(phone),
				view
					.details
					.and_then(|c| view.board.card(c))
					.map_or_default(|c| c.text.clone()),
			);
			view.refocus = true;
			view.touch();
			if phone {
				app.ui.set_input_value(field, &phone::title_text(&text));
			} else {
				app.ui.set_input_value(field, &text);
			}
			app.render();
		},
		_ => {},
	}
}

/// Keeps the sheet's title (an empty one changes nothing). The card page
/// edits the title alone, as Markdown while it has the keys (`.src`,
/// [`phone::title_focus`]): the card keeps its tags and due date.
pub(super) fn commit_sheet_title(app: &mut Tern, id: u64) {
	let Some((card, text)) = app.stage.board(id).and_then(|v| {
		let card = v.board.card(v.details?)?;
		let field = v.sheet.title_field(v.phone);
		if v.phone && !app.ui.has_class(field, "src") {
			return None;
		}
		let typed = app.ui.input_value(field).trim();
		if typed.is_empty() {
			return None;
		}
		let text = if v.phone {
			phone::retitle(card, typed)?
		} else {
			typed.to_owned()
		};
		Some((card.id, text))
	}) else {
		return;
	};
	change(app, id, |b| b.set_text(card, &text));
	app.render();
}

/// The notes changed: they're written once typing pauses.
pub(super) fn notes_typed(app: &mut Tern, id: u64) {
	let due = app
		.ui
		.after(NOTES_MS, move |app: &mut Tern| commit_notes(app, id));
	if let Some(view) = view_mut(app, id)
		&& let Some(old) = view.notes_due.replace(due)
	{
		app.ui.cancel_timer(old);
	}
}

/// Esc in the notes keeps them and gives the cards the keys back.
pub(super) fn notes_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.key != Some(Key::Escape) {
		return;
	}
	ev.prevent();
	ev.stop();
	commit_notes(app, id);
	if let Some(view) = view_mut(app, id) {
		view.refocus = true;
		view.touch();
	}
	app.render();
}

/// Keeps the sheet's notes when they differ from the card's.
pub(super) fn commit_notes(app: &mut Tern, id: u64) {
	let Some(view) = view_mut(app, id) else {
		return;
	};
	if let Some(due) = view.notes_due.take() {
		app.ui.cancel_timer(due);
	}
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(card) = view.details else {
		return;
	};
	let mut text = app.ui.input_value(view.sheet.notes).to_owned();
	if view.phone {
		// The card page's notes are the prose; the subtasks stay.
		text = phone::with_prose(&view.board.notes(card), &text);
	}
	if view.board.notes(card) != text.trim_end() {
		change(app, id, |b| b.set_notes(card, &text));
		app.render();
	}
}

/// Ticks (or unticks) subtask `n` of the sheet's card.
pub(super) fn toggle_subtask(app: &mut Tern, id: u64, n: usize) {
	if let Some(card) = app.stage.board(id).and_then(|v| v.details) {
		change(app, id, |b| b.toggle_subtask(card, n));
		app.render();
	}
}

/// A press on a card: it becomes the selection; the secondary button opens
/// its menu, on a lane's header the lane's menu. Whether it was on a card.
pub(super) fn press_card(app: &mut Tern, id: u64, ev: &mut Event) -> Option<CardId> {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	let card = card_of(app, id, ev.target);
	if secondary {
		if let Some(card) = card {
			ev.prevent();
			ev.stop();
			let lane = app
				.stage
				.board(id)
				.and_then(|v| v.board.find(card))
				.map_or_default(|(l, _)| l);
			select(app, id, Some(card), lane);
			app.render();
			card_menu(app, id, card, ev.x, ev.y);
		} else if app.ui.closest(ev.target, ".bd-lh").is_some()
			&& let Some(lane) = lane_of(app, id, ev.target)
		{
			ev.prevent();
			ev.stop();
			lane_menu(app, id, lane, None, ev.x, ev.y);
		}
		return None;
	}
	if ev.button != PointerButton::Primary {
		return None;
	}
	let Some(card) = card else {
		if let Some(lane) = lane_of(app, id, ev.target)
			&& app.ui.closest(ev.target, "button,input").is_none()
		{
			select(app, id, None, lane);
			app.render();
		}
		return None;
	};
	let lane = app
		.stage
		.board(id)
		.and_then(|v| v.board.find(card))
		.map_or_default(|(l, _)| l);
	if let Some(view) = view_mut(app, id) {
		view.cursor = Some(card);
		view.lane = lane;
		view.touch();
	}
	app.render();
	Some(card)
}
