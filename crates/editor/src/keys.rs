//! The editor's key table (the house convention: one documented table per
//! app; Tern's `keys.rs` points here for file blocks).
//!
//! Most text keys come from the platform's text system as editing commands
//! (macOS `doCommandBySelector:`, so custom `DefaultKeyBinding.dict`
//! bindings work): arrows, ⌥ word moves, ⌘←/→ row start/end, ⌘↑/↓ document
//! ends, ⇞/⇟, ⇧ variants extending, ⌫ ⌦ ⌥⌫ ⌘⌫, ⏎, ⌘A, ⌘C ⌘X ⌘V, ⌘Z ⇧⌘Z,
//! Esc. The chords below have no text-system command, so the view takes
//! them from the key press itself (`EditorHost::chord`, by default
//! [`chord`] over [`DEFAULTS`]; a host that rebinds keys names chords by
//! [`Chord::id`]); the host sees every key first and keeps its own chords
//! (`EditorHost::keeps`).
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

use std::{collections::HashMap, sync::LazyLock};

use stencil_ui::{KeyPress, Shortcut};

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

impl Chord {
	/// Its name in a host's keymap (`add_next_occurrence`).
	pub const fn id(self) -> &'static str {
		match self {
			Self::MoveLines(false) => "move_lines_up",
			Self::MoveLines(true) => "move_lines_down",
			Self::DuplicateLines(false) => "duplicate_lines_up",
			Self::DuplicateLines(true) => "duplicate_lines_down",
			Self::AddCaret(false) => "add_caret_above",
			Self::AddCaret(true) => "add_caret_below",
			Self::AddNext => "add_next_occurrence",
			Self::SkipNext => "skip_occurrence",
			Self::SelectAllMatches => "select_all_occurrences",
			Self::LineEnds => "carets_at_line_ends",
			Self::Comment => "toggle_comment",
			Self::Indent(false) => "indent",
			Self::Indent(true) => "outdent",
			Self::Undo => "undo",
			Self::Redo => "redo",
			Self::Escape => "escape",
			Self::Leave => "leave_inline_block",
			Self::Wrap => "toggle_wrap",
			Self::Find(false) => "find",
			Self::Find(true) => "find_replace",
			Self::Goto => "go_to_line",
			Self::FindStep(false) => "find_next",
			Self::FindStep(true) => "find_previous",
			Self::UseSelection => "use_selection_for_find",
			Self::KillLine => "delete_to_line_end",
			Self::StepChange(false) => "next_change",
			Self::StepChange(true) => "previous_change",
		}
	}

	/// The chord named `id` ([`Chord::id`]).
	pub fn from_id(id: &str) -> Option<Self> {
		DEFAULTS.iter().map(|&(_, c)| c).find(|c| c.id() == id)
	}
}

/// The default keys: every chord once, as a [`Shortcut`] string.
pub const DEFAULTS: [(&str, Chord); 27] = [
	("alt+up", Chord::MoveLines(false)),
	("alt+down", Chord::MoveLines(true)),
	("alt+shift+up", Chord::DuplicateLines(false)),
	("alt+shift+down", Chord::DuplicateLines(true)),
	("ctrl+shift+up", Chord::AddCaret(false)),
	("ctrl+shift+down", Chord::AddCaret(true)),
	("cmd+d", Chord::AddNext),
	("alt+cmd+d", Chord::SkipNext),
	("shift+cmd+l", Chord::SelectAllMatches),
	("alt+shift+i", Chord::LineEnds),
	("cmd+/", Chord::Comment),
	("tab", Chord::Indent(false)),
	("shift+tab", Chord::Indent(true)),
	("cmd+z", Chord::Undo),
	("shift+cmd+z", Chord::Redo),
	("escape", Chord::Escape),
	("cmd+enter", Chord::Leave),
	("alt+z", Chord::Wrap),
	("cmd+f", Chord::Find(false)),
	("alt+cmd+f", Chord::Find(true)),
	("ctrl+g", Chord::Goto),
	("cmd+g", Chord::FindStep(false)),
	("shift+cmd+g", Chord::FindStep(true)),
	("cmd+e", Chord::UseSelection),
	("ctrl+k", Chord::KillLine),
	("alt+f5", Chord::StepChange(false)),
	("alt+shift+f5", Chord::StepChange(true)),
];

/// The editor chord `press` presses under [`DEFAULTS`], if any.
pub fn chord(press: &KeyPress) -> Option<Chord> {
	static KEYS: LazyLock<HashMap<Shortcut, Chord>> = LazyLock::new(|| {
		DEFAULTS
			.iter()
			.map(|&(keys, c)| (keys.parse().expect("default editor chords parse"), c))
			.collect()
	});
	Shortcut::pressed(press).find_map(|chord| KEYS.get(&chord).copied())
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, Modifiers};

	use super::*;

	fn m(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta, right_alt: false }
	}

	#[test]
	fn arrow_chords_differ_only_by_modifiers() {
		assert_eq!(
			chord(&KeyPress::new(Key::Up, m(false, false, true, false))),
			Some(Chord::MoveLines(false))
		);
		assert_eq!(
			chord(&KeyPress::new(Key::Down, m(true, false, true, false))),
			Some(Chord::DuplicateLines(true))
		);
		assert_eq!(
			chord(&KeyPress::new(Key::Up, m(true, true, false, false))),
			Some(Chord::AddCaret(false))
		);
		// Plain and ⇧ arrows are the text system's.
		assert_eq!(chord(&KeyPress::new(Key::Up, m(false, false, false, false))), None);
		assert_eq!(chord(&KeyPress::new(Key::Down, m(true, false, false, false))), None);
		assert_eq!(
			chord(&KeyPress::new(Key::Char('d'), m(false, false, true, true))),
			Some(Chord::SkipNext)
		);
		assert_eq!(
			chord(&KeyPress::new(Key::Char('z'), m(true, false, false, true))),
			Some(Chord::Redo)
		);
		assert_eq!(
			chord(&KeyPress::new(Key::Char('z'), m(false, false, true, false))),
			Some(Chord::Wrap)
		);
	}

	#[test]
	fn every_default_parses_to_its_own_keys_and_names_its_chord() {
		let mut seen = Vec::new();
		for (keys, c) in DEFAULTS {
			let shortcut: Shortcut = keys.parse().expect(keys);
			assert!(!seen.contains(&shortcut), "{keys} is bound twice");
			seen.push(shortcut);
			assert_eq!(Chord::from_id(c.id()), Some(c));
		}
	}
}
