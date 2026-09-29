//! The editor's key table (the house convention: one documented table per
//! app; Tern's `keys.rs` points here for file blocks).
//!
//! Most text keys come from the platform's text system as editing commands
//! (macOS `doCommandBySelector:`, so custom `DefaultKeyBinding.dict`
//! bindings work): arrows, ⌥ word moves, ⌘←/→ row start/end, ⌘↑/↓ document
//! ends, ⇞/⇟, ⇧ variants extending, ⌫ ⌦ ⌥⌫ ⌘⌫, ⏎, ⌘A, ⌘C ⌘X ⌘V, ⌘Z ⇧⌘Z,
//! Esc. The chords below have no text-system command, so the view takes
//! them from the key press itself ([`chord`]); the host sees every key first
//! and keeps its own chords (`EditorHost::keeps`).
//!
//! | Keys | Code view | Hex view |
//! |---|---|---|
//! | ⌥↑ / ⌥↓ | move the selected lines up / down | — |
//! | ⌥⇧↑ / ⌥⇧↓ | duplicate the selected lines (selection on the upper / lower copy) | — |
//! | ⌃⇧↑ / ⌃⇧↓ | add a caret on the row above / below | — |
//! | ⌘D | select the word, then add the next occurrence | — |
//! | ⌥⌘D | skip to the next occurrence | — |
//! | ⇧⌘L | select every occurrence | — |
//! | ⌥⇧I | a caret at each line end of the selections | — |
//! | ⌘/ | toggle line comments | — |
//! | Tab / ⇧Tab | indent / outdent (a caret inserts one indent unit) | — |
//! | ⌘Z / ⇧⌘Z | undo / redo | — |
//! | ⌃K | delete to the line's end | — |
//! | ⌥F5 / ⇧⌥F5 | next / previous git change (wrapping) | — |
//! | ⌥Z | toggle soft wrap (persisted per kind by the host) | — |
//! | ⌘F / ⌥⌘F | find / find and replace | find (hex bytes `48 65` or text) |
//! | ⌘G / ⇧⌘G, ⏎ / ⇧⏎ in the find field | next / previous match | next / previous match |
//! | ⌥⌘⏎ in the find field | replace all (one undo step) | — |
//! | ⌘E | use the selection for find (code blocks only; Markdown blocks toggle their mode) | — |
//! | ⌃G | go to line (`120`, `120:8`, `-10`) | go to offset (`0x1f00`, `4096`) |
//! | ⌘⏎ | leave an inline code block (Markdown) | — |
//! | Esc | one layer: find bar, extra carets, the selection, an inline block | find bar, selection |
//! | ⌘C | copy (carets copy their lines) | copy the selected bytes as hex |
//! | ↑ ↓ ← → ⇞ ⇟ (⇧ extends) | caret motion | byte motion |
//!
//! Pointer: click places the caret, drag selects characters, double-click
//! and drag words, triple-click lines, ⇧-click extends, ⌥-click adds a
//! caret, ⌥-drag a column box, a press in the gutter selects its line,
//! ⌘-click opens a URL or path, the secondary button opens the menu. Pinch
//! changes the shared font size. Git changes: a press on a change's marker
//! in the gutter shows or hides its old lines inline (the peek where the
//! diff shows in the gutter only); the pointer over a change shows its
//! hover bar (Show old / Hide old, Stage, Revert).

use stencil_ui::{Key, Modifiers};

/// An editor chord ([`chord`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chord {
	/// ⌥↑ (false) / ⌥↓ (true).
	MoveLines(bool),
	/// ⌥⇧↑ (false) / ⌥⇧↓ (true).
	DuplicateLines(bool),
	/// ⌃⇧↑ (false) / ⌃⇧↓ (true).
	AddCaret(bool),
	/// ⌘D.
	AddNext,
	/// ⌥⌘D.
	SkipNext,
	/// ⇧⌘L.
	SelectAllMatches,
	/// ⌥⇧I.
	LineEnds,
	/// ⌘/.
	Comment,
	/// Tab (false) / ⇧Tab (true).
	Indent(bool),
	/// ⌘Z.
	Undo,
	/// ⇧⌘Z.
	Redo,
	/// Esc.
	Escape,
	/// ⌘⏎ (inline views).
	Leave,
	/// ⌥Z.
	Wrap,
	/// ⌘F (false) / ⌥⌘F (true: with replace).
	Find(bool),
	/// ⌃G.
	Goto,
	/// ⌘G (false) / ⇧⌘G (true: backwards).
	FindStep(bool),
	/// ⌘E.
	UseSelection,
	/// ⌃K.
	KillLine,
	/// ⌥F5 (false) / ⇧⌥F5 (true: backwards).
	StepChange(bool),
}

/// The macOS key code of F5 (`kVK_F5`).
const F5: u16 = 0x60;

/// The editor chord `key` with `mods` presses, if any.
pub fn chord(key: &Key, mods: Modifiers) -> Option<Chord> {
	let Modifiers { shift, ctrl, alt, meta, .. } = mods;
	Some(match key {
		Key::Up | Key::Down => {
			let down = *key == Key::Down;
			match (shift, ctrl, alt, meta) {
				(false, false, true, false) => Chord::MoveLines(down),
				(true, false, true, false) => Chord::DuplicateLines(down),
				(true, true, false, false) => Chord::AddCaret(down),
				_ => return None,
			}
		},
		Key::Char('d') if meta && !ctrl && !shift => {
			if alt {
				Chord::SkipNext
			} else {
				Chord::AddNext
			}
		},
		Key::Char('l') if meta && shift && !ctrl && !alt => Chord::SelectAllMatches,
		Key::Char('i') if alt && shift && !meta && !ctrl => Chord::LineEnds,
		Key::Char('/') if meta && !ctrl && !alt => Chord::Comment,
		Key::Tab if !meta && !ctrl && !alt => Chord::Indent(shift),
		Key::Char('z') if meta && !ctrl && !alt => {
			if shift {
				Chord::Redo
			} else {
				Chord::Undo
			}
		},
		Key::Char('z') if alt && !meta && !ctrl && !shift => Chord::Wrap,
		Key::Escape if !meta && !ctrl && !alt && !shift => Chord::Escape,
		Key::Enter if meta && !ctrl && !alt && !shift => Chord::Leave,
		Key::Char('f') if meta && !ctrl && !shift => Chord::Find(alt),
		Key::Char('g') if ctrl && !meta && !alt && !shift => Chord::Goto,
		Key::Char('g') if meta && !ctrl && !alt => Chord::FindStep(shift),
		Key::Char('e') if meta && !ctrl && !alt && !shift => Chord::UseSelection,
		Key::Char('k') if ctrl && !meta && !alt && !shift => Chord::KillLine,
		Key::Other(F5) if alt && !meta && !ctrl => Chord::StepChange(shift),
		_ => return None,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn m(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta, right_alt: false }
	}

	#[test]
	fn arrow_chords_differ_only_by_modifiers() {
		assert_eq!(chord(&Key::Up, m(false, false, true, false)), Some(Chord::MoveLines(false)));
		assert_eq!(chord(&Key::Down, m(true, false, true, false)), Some(Chord::DuplicateLines(true)));
		assert_eq!(chord(&Key::Up, m(true, true, false, false)), Some(Chord::AddCaret(false)));
		// Plain and ⇧ arrows are the text system's.
		assert_eq!(chord(&Key::Up, m(false, false, false, false)), None);
		assert_eq!(chord(&Key::Down, m(true, false, false, false)), None);
		assert_eq!(chord(&Key::Char('d'), m(false, false, true, true)), Some(Chord::SkipNext));
		assert_eq!(chord(&Key::Char('z'), m(true, false, false, true)), Some(Chord::Redo));
		assert_eq!(chord(&Key::Char('z'), m(false, false, true, false)), Some(Chord::Wrap));
	}
}
