//! The rendered Markdown editor's key table (the code view's is
//! [`crate::keys`]; Tern's `keys.rs` points to both).
//!
//! Text keys come from the platform's text system as editing commands, as
//! in the code view: arrows move over *visible* characters (hidden syntax
//! is never a stop; → onto an atom selects it), ⌥ by words, ⌘←/→ to the
//! visual line's edges, ⌘↑/↓ to the document's ends, ⇧ extends; ⌫ ⌦ ⌥⌫
//! ⌘⌫; ⏎; ⌘A; ⌘C ⌘X ⌘V; ⌘Z ⇧⌘Z; Tab; Esc. The chords below have no
//! text-system command; the view takes them from the key press ([`chord`]).
//! ⌘E (Rendered ↔ Source) and ⌘K (the palette) are the host's.
//!
//! | Keys | Rendered Markdown |
//! |---|---|
//! | ⌘B / ⌘I / ⇧⌘X | bold / italic / strikethrough: wrap or unwrap the selection; at a caret, the next typed text |
//! | `` ` `` `*` `_` `~` over a selection | wrap it in code / emphasis / strikethrough |
//! | ⇧⌘K | the link card: edit the link at the caret, or link the selection |
//! | ⏎ | split the block (lists continue, an empty item outdents or ends the list); in a table, the cell below (a new row past the last); on a selected atom, its source |
//! | ⇧⏎ | a hard break |
//! | Tab / ⇧Tab | nest / lift a list item; in a table, the next / previous cell (a new row past the last) |
//! | ⌫ at a block's start | a heading, list item or quote becomes text; text joins the block before |
//! | Esc | one layer: menu or popover, the slash menu, then block selection; with nothing open, select the block |
//! | ⇧↑ / ⇧↓ in block selection | extend it by a block |
//! | ⌥↑ / ⌥↓ | move the block (or the selected blocks) up / down |
//! | ⌘D in block selection | duplicate the block |
//! | ⌫ / ⌘C / ⌘X in block selection | delete / copy / cut the blocks' Markdown |
//! | `/` at an empty block or after a space | the slash menu (↑↓ ⏎ Esc, type to filter) |
//! | ⌘-click a link | open it (⌥⌘ beside); `#slug` scrolls to the heading |
//!
//! Pointer: click places the caret, drag selects, double-click words,
//! triple-click the block, ⇧-click extends; a press in the left margin
//! selects blocks; the handle (`⋮⋮`, hover or the caret's block on touch)
//! drags a block or opens its menu, `+` adds a block below; a task box
//! toggles; math, diagrams and HTML open their source on click; the
//! secondary button opens the context menu.

use stencil_ui::{Key, Modifiers};

/// A Markdown chord ([`chord`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chord {
	/// ⌘B.
	Bold,
	/// ⌘I.
	Italic,
	/// ⇧⌘X.
	Strike,
	/// ⇧⌘K.
	Link,
	/// ⌥↑ (false) / ⌥↓ (true).
	MoveBlock(bool),
	/// ⌘D (block selection).
	Duplicate,
	/// ⇧Tab.
	Outdent,
	/// ⇧⏎.
	HardBreak,
	/// ⇧↑ (false) / ⇧↓ (true) in block selection.
	ExtendBlocks(bool),
}

/// The Markdown chord `key` with `mods` presses, if any.
pub fn chord(key: &Key, mods: Modifiers) -> Option<Chord> {
	let Modifiers { shift, ctrl, alt, meta, .. } = mods;
	Some(match key {
		Key::Char(c) if meta && !ctrl && !alt => match (c.to_ascii_lowercase(), shift) {
			('b', false) => Chord::Bold,
			('i', false) => Chord::Italic,
			('x', true) => Chord::Strike,
			('k', true) => Chord::Link,
			('d', false) => Chord::Duplicate,
			_ => return None,
		},
		Key::Up | Key::Down if alt && !shift && !ctrl && !meta => Chord::MoveBlock(*key == Key::Down),
		Key::Up | Key::Down if shift && !alt && !ctrl && !meta => Chord::ExtendBlocks(*key == Key::Down),
		Key::Tab if shift && !alt && !ctrl && !meta => Chord::Outdent,
		Key::Enter if shift && !alt && !ctrl && !meta => Chord::HardBreak,
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, Modifiers};

	use super::{Chord, chord};

	#[test]
	fn the_palette_and_mode_chords_stay_the_hosts() {
		let meta = Modifiers { meta: true, ..Modifiers::default() };
		assert_eq!(chord(&Key::Char('k'), meta), None, "⌘K is the palette");
		assert_eq!(chord(&Key::Char('e'), meta), None, "⌘E toggles the mode");
		assert_eq!(chord(&Key::Char('k'), Modifiers { shift: true, ..meta }), Some(Chord::Link));
		assert_eq!(chord(&Key::Char('B'), meta), Some(Chord::Bold));
	}
}
