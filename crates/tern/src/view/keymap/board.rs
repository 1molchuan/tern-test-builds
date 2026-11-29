//! Board block chords: the `board.ID` keymap actions, which run in the
//! focused board block (`crate::view::board`) and list in the palette while
//! one has focus.
//!
//! The keys apply while a board block has focus outside its text fields (a
//! card's title or notes, the filter); there the fields keep them, and
//! outside a board block they reach whatever has focus, so the
//! single-letter keys never reach a terminal. The arrows and their Vim
//! letters move the selection, ⌥ or ⇧ with them moves the card, as in
//! Trello and Obsidian Kanban.
//!
//! | keys | action |
//! |---|---|
//! | ↑ K / ↓ J | select the card above / below |
//! | ← H / → L | select a card in the lane to the left / right (in List: the previous / next lane) |
//! | Home / End | select the first / last card |
//! | ⌥↑ ⇧K / ⌥↓ ⇧J | move the card up / down |
//! | ⌥← ⇧H / ⌥→ ⇧L | move the card to the previous / next lane |
//! | Space X | mark done or open |
//! | ⏎ F2 | edit the card's title |
//! | N O / ⇧N ⇧O | new card below / above |
//! | ⌫ ⌦ | delete the card |
//! | ⌘Z / ⇧⌘Z (PCs: Ctrl+Z / Ctrl+Y) | undo / redo a board change |
//! | ⌘I I | card details (notes, subtasks) |
//! | / | filter cards |
//! | V | switch between the board and the list |
//! | ⇧X | hide done cards |
//! | Esc | clear the selection |
//!
//! The lane chords (new, rename, move, delete, done lane) and Open as
//! Markdown have no keys: the palette and the lane menus run them.

/// A board block action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chord {
	/// Select the card above.
	Up,
	/// Select the card below.
	Down,
	/// Select a card in the previous lane.
	Left,
	/// Select a card in the next lane.
	Right,
	/// Select the first card.
	First,
	/// Select the last card.
	Last,
	/// Move the selected card up its lane.
	MoveUp,
	/// Move the selected card down its lane.
	MoveDown,
	/// Move the selected card to the previous lane.
	MoveLeft,
	/// Move the selected card to the next lane.
	MoveRight,
	/// Mark the selected card done, or open again.
	Toggle,
	/// Edit the selected card's title.
	Edit,
	/// Add a card below the selected one.
	NewBelow,
	/// Add a card above the selected one.
	NewAbove,
	/// Delete the selected card.
	Delete,
	/// Undo the last board change.
	Undo,
	/// Redo the last undone board change.
	Redo,
	/// Open the selected card's details (notes, subtasks).
	Details,
	/// Focus the filter field.
	Filter,
	/// Switch between the board and the list view.
	SwitchView,
	/// Hide or show done cards.
	HideDone,
	/// Clear the selection (and the filter).
	Clear,
	/// Add a lane after the selected card's.
	NewLane,
	/// Rename the selected card's lane.
	RenameLane,
	/// Move the selected card's lane left.
	MoveLaneLeft,
	/// Move the selected card's lane right.
	MoveLaneRight,
	/// Delete the selected card's lane.
	DeleteLane,
	/// Mark the selected card's lane as the done lane, or not.
	DoneLane,
	/// Open the board's file in an editor.
	OpenMarkdown,
}

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
const DEFAULTS: &[(&str, Chord)] = &[
	("up", Chord::Up),
	("k", Chord::Up),
	("down", Chord::Down),
	("j", Chord::Down),
	("left", Chord::Left),
	("h", Chord::Left),
	("right", Chord::Right),
	("l", Chord::Right),
	("home", Chord::First),
	("end", Chord::Last),
	("alt+up", Chord::MoveUp),
	("shift+k", Chord::MoveUp),
	("alt+down", Chord::MoveDown),
	("shift+j", Chord::MoveDown),
	("alt+left", Chord::MoveLeft),
	("shift+h", Chord::MoveLeft),
	("alt+right", Chord::MoveRight),
	("shift+l", Chord::MoveRight),
	("space", Chord::Toggle),
	("x", Chord::Toggle),
	("enter", Chord::Edit),
	("f2", Chord::Edit),
	("n", Chord::NewBelow),
	("o", Chord::NewBelow),
	("shift+n", Chord::NewAbove),
	("shift+o", Chord::NewAbove),
	("backspace", Chord::Delete),
	("delete", Chord::Delete),
	("cmd+z", Chord::Undo),
	("apple:shift+cmd+z", Chord::Redo),
	("pc:ctrl+y", Chord::Redo),
	("cmd+i", Chord::Details),
	("i", Chord::Details),
	("/", Chord::Filter),
	("v", Chord::SwitchView),
	("shift+x", Chord::HideDone),
	("escape", Chord::Clear),
];

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
pub fn defaults() -> impl Iterator<Item = (&'static str, Chord)> {
	DEFAULTS.iter().copied()
}

impl Chord {
	/// Every chord, in palette order.
	pub fn all() -> Vec<Self> {
		vec![
			Self::Up,
			Self::Down,
			Self::Left,
			Self::Right,
			Self::First,
			Self::Last,
			Self::MoveUp,
			Self::MoveDown,
			Self::MoveLeft,
			Self::MoveRight,
			Self::Toggle,
			Self::Edit,
			Self::NewBelow,
			Self::NewAbove,
			Self::Delete,
			Self::Undo,
			Self::Redo,
			Self::Details,
			Self::Filter,
			Self::SwitchView,
			Self::HideDone,
			Self::Clear,
			Self::NewLane,
			Self::RenameLane,
			Self::MoveLaneLeft,
			Self::MoveLaneRight,
			Self::DeleteLane,
			Self::DoneLane,
			Self::OpenMarkdown,
		]
	}

	/// Its name after `board.` (`move_left`, `new_below`).
	pub const fn id(self) -> &'static str {
		match self {
			Self::Up => "up",
			Self::Down => "down",
			Self::Left => "left",
			Self::Right => "right",
			Self::First => "first",
			Self::Last => "last",
			Self::MoveUp => "move_up",
			Self::MoveDown => "move_down",
			Self::MoveLeft => "move_left",
			Self::MoveRight => "move_right",
			Self::Toggle => "toggle",
			Self::Edit => "edit",
			Self::NewBelow => "new_below",
			Self::NewAbove => "new_above",
			Self::Delete => "delete",
			Self::Undo => "undo",
			Self::Redo => "redo",
			Self::Details => "details",
			Self::Filter => "filter",
			Self::SwitchView => "switch_view",
			Self::HideDone => "hide_done",
			Self::Clear => "clear",
			Self::NewLane => "new_lane",
			Self::RenameLane => "rename_lane",
			Self::MoveLaneLeft => "move_lane_left",
			Self::MoveLaneRight => "move_lane_right",
			Self::DeleteLane => "delete_lane",
			Self::DoneLane => "done_lane",
			Self::OpenMarkdown => "open_markdown",
		}
	}

	/// The chord [`Chord::id`] names.
	pub fn from_id(id: &str) -> Option<Self> {
		Self::all().into_iter().find(|c| c.id() == id)
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Up => stencil_i18n::tr!("files_carly.keymap_board.select_card_above"),
			Self::Down => stencil_i18n::tr!("files_carly.keymap_board.select_card_below"),
			Self::Left => {
				stencil_i18n::tr!("files_carly.keymap_board.select_card_in_the_previous_lane")
			},
			Self::Right => stencil_i18n::tr!("files_carly.keymap_board.select_card_in_the_next_lane"),
			Self::First => stencil_i18n::tr!("files_carly.keymap_board.select_first_card"),
			Self::Last => stencil_i18n::tr!("files_carly.keymap_board.select_last_card"),
			Self::MoveUp => stencil_i18n::tr!("files_carly.keymap_board.move_card_up"),
			Self::MoveDown => stencil_i18n::tr!("files_carly.keymap_board.move_card_down"),
			Self::MoveLeft => {
				stencil_i18n::tr!("files_carly.keymap_board.move_card_to_the_previous_lane")
			},
			Self::MoveRight => {
				stencil_i18n::tr!("files_carly.keymap_board.move_card_to_the_next_lane")
			},
			Self::Toggle => stencil_i18n::tr!("files_carly.keymap_board.mark_done_or_open"),
			Self::Edit => stencil_i18n::tr!("files_carly.keymap_board.edit_card_title"),
			Self::NewBelow => stencil_i18n::tr!("files_carly.keymap_board.new_card_below"),
			Self::NewAbove => stencil_i18n::tr!("files_carly.keymap_board.new_card_above"),
			Self::Delete => stencil_i18n::tr!("files_carly.keymap_board.delete_card"),
			Self::Undo => stencil_i18n::tr!("files_carly.keymap_board.undo_board_change"),
			Self::Redo => stencil_i18n::tr!("files_carly.keymap_board.redo_board_change"),
			Self::Details => stencil_i18n::tr!("files_carly.keymap_board.card_details"),
			Self::Filter => stencil_i18n::tr!("files_carly.keymap_board.filter_cards"),
			Self::SwitchView => stencil_i18n::tr!("files_carly.keymap_board.switch_board_list_view"),
			Self::HideDone => stencil_i18n::tr!("files_carly.keymap_board.hide_done_cards"),
			Self::Clear => stencil_i18n::tr!("files_carly.keymap_board.clear_selection"),
			Self::NewLane => stencil_i18n::tr!("files_carly.keymap_board.new_lane"),
			Self::RenameLane => stencil_i18n::tr!("files_carly.keymap_board.rename_lane"),
			Self::MoveLaneLeft => stencil_i18n::tr!("files_carly.keymap_board.move_lane_left"),
			Self::MoveLaneRight => stencil_i18n::tr!("files_carly.keymap_board.move_lane_right"),
			Self::DeleteLane => stencil_i18n::tr!("files_carly.keymap_board.delete_lane"),
			Self::DoneLane => stencil_i18n::tr!("files_carly.keymap_board.done_lane"),
			Self::OpenMarkdown => stencil_i18n::tr!("files_carly.keymap_board.open_as_markdown"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{Chord, DEFAULTS};

	#[test]
	fn chord_names_round_trip_and_are_unique() {
		let all = Chord::all();
		for chord in &all {
			assert_eq!(Chord::from_id(chord.id()), Some(*chord), "{}", chord.id());
		}
		let mut ids: Vec<&str> = all.iter().map(|c| c.id()).collect();
		ids.sort_unstable();
		ids.dedup();
		assert_eq!(ids.len(), all.len(), "two chords share a name");
		let mut keys: Vec<&str> = DEFAULTS.iter().map(|&(keys, _)| keys).collect();
		keys.sort_unstable();
		keys.dedup();
		assert_eq!(keys.len(), DEFAULTS.len(), "two chords share default keys");
	}
}
