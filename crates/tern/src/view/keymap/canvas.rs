//! Canvas block chords: the `canvas.ID` keymap actions, which run in the
//! focused canvas block (`crate::view::canvas`) and list in the palette
//! while one has focus.
//!
//! The actions are the canvas editor's commands
//! ([`stencil_canvas::editor::Command`], named by [`Command::id`], with the
//! keys [`Command::keys`] gives them) plus the clipboard's. They apply while
//! the canvas holds the keys outside its text editor; there the text keeps
//! them, and outside a canvas block they reach whatever has focus, so the
//! single-letter tool keys never reach a terminal. Space (pan), Esc, ⏎,
//! ⌫ and the arrows are no chords: the canvas takes them itself.
//!
//! | keys | action |
//! |---|---|
//! | V S D H X K A L P T R O | select, lasso, draw, highlight, erase, laser pointer, arrow, line, polygon, text, rectangle, ellipse |
//! | Q | keep the tool selected |
//! | ⌘Z / ⇧⌘Z (PCs: Ctrl+Z / Ctrl+Y) | undo / redo |
//! | ⌘C ⌘X ⌘V | copy, cut, paste |
//! | ⌘D ⌘A | duplicate, select all |
//! | ⌘G / ⇧⌘G, ⇧⌘L | group / ungroup, lock |
//! | ] [ / ⌘] ⌘[ | forward / backward, to the front / back |
//! | ⇧1 ⇧2 ⇧0 ⌘= ⌘- | zoom to fit, to the selection, to 100%, in, out |

use stencil_canvas::{
	editor::{Command, Tool},
	model::{Look, Paper},
};

/// A canvas block action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chord {
	/// An editor command.
	Run(Command),
	/// Copy the selection.
	Copy,
	/// Cut the selection.
	Cut,
	/// Paste at the view's center.
	Paste,
}

/// The clipboard chords' defaults (the editor's commands bring their own).
const CLIPBOARD: [(&str, Chord); 3] =
	[("cmd+c", Chord::Copy), ("cmd+x", Chord::Cut), ("cmd+v", Chord::Paste)];

/// The default keys of every chord, in the keymap's syntax.
pub fn defaults() -> impl Iterator<Item = (&'static str, Chord)> {
	Command::ALL
		.iter()
		.flat_map(|&c| c.keys().iter().map(move |&keys| (keys, Chord::Run(c))))
		.chain(CLIPBOARD)
}

impl Chord {
	/// Every chord, in palette order.
	pub fn all() -> Vec<Self> {
		let mut all: Vec<Self> = Command::ALL.iter().map(|&c| Self::Run(c)).collect();
		// The clipboard after Redo, as in an Edit menu.
		let at = all
			.iter()
			.position(|&c| c == Self::Run(Command::Redo))
			.map_or(all.len(), |i| i + 1);
		all.splice(at..at, [Self::Cut, Self::Copy, Self::Paste]);
		all
	}

	/// Its name after `canvas.` (`tool_rect`, `bring_to_front`, `copy`).
	pub const fn id(self) -> &'static str {
		match self {
			Self::Run(command) => command.id(),
			Self::Copy => "copy",
			Self::Cut => "cut",
			Self::Paste => "paste",
		}
	}

	/// The chord [`Chord::id`] names.
	pub fn from_id(id: &str) -> Option<Self> {
		match id {
			"copy" => Some(Self::Copy),
			"cut" => Some(Self::Cut),
			"paste" => Some(Self::Paste),
			_ => Command::from_id(id).map(Self::Run),
		}
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Copy => "Copy",
			Self::Cut => "Cut",
			Self::Paste => "Paste",
			Self::Run(Command::Tool(Tool::Select)) => "Select tool",
			Self::Run(Command::Tool(Tool::Lasso)) => "Lasso tool",
			Self::Run(Command::Tool(Tool::Hand)) => "Hand tool",
			Self::Run(Command::Tool(Tool::Draw)) => "Draw tool",
			Self::Run(Command::Tool(Tool::Highlight)) => "Highlighter",
			Self::Run(Command::Tool(Tool::Eraser)) => "Eraser",
			Self::Run(Command::Tool(Tool::Text)) => "Text tool",
			Self::Run(Command::Look(Look::Clean)) => "Clean look",
			Self::Run(Command::Look(Look::Mono)) => "Mono look",
			Self::Run(Command::Look(Look::Sketch)) => "Hand-drawn look",
			Self::Run(Command::Paper(Paper::Dots)) => "Dotted paper",
			Self::Run(Command::Paper(Paper::Grid)) => "Grid paper",
			Self::Run(Command::Paper(Paper::Lines)) => "Lined paper",
			Self::Run(Command::Paper(Paper::None)) => "Plain paper",
			Self::Run(command) => command.label(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{Chord, defaults};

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
		let mut keys: Vec<&str> = defaults().map(|(keys, _)| keys).collect();
		let count = keys.len();
		keys.sort_unstable();
		keys.dedup();
		assert_eq!(keys.len(), count, "two chords share default keys");
	}
}
