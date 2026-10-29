//! The editor's key table (the house convention: one documented table per
//! app; Tern's `keys.rs` points here for file blocks).
//!
//! Most text keys come from the platform's text system as editing commands
//! (macOS `doCommandBySelector:`, so custom `DefaultKeyBinding.dict`
//! bindings work): arrows, ⌥ word moves, ⌘←/→ row start/end, ⌘↑/↓ and ⇧Home
//! / ⇧End document ends, ⇞/⇟ (and ⌥⇞/⌥⇟, ⌃V) pages, Home/End, ⇧ variants
//! extending, ⌫ ⌦ ⌥⌫ ⌘⌫ ⌘⌦ (to the row's end; at its end, as ⌃K), ⏎, ⌘A,
//! ⌘C ⌘X ⌘V, ⌘Z ⇧⌘Z, Esc (PCs: Ctrl+Shift+Delete for ⌘⌦). In the code view,
//! typing and these commands hide the pointer until the mouse moves; ⌫ in a
//! line's leading spaces deletes back to the previous indent stop, and a `)`
//! `]` `}` typed after nothing but blanks takes its opener's indentation. The
//! chords below have no text-system command, so the view takes them from
//! the key press itself (`CodeHost::chord`, by default
//! [`chord`] over [`DEFAULTS`]; a host that rebinds keys names chords by
//! [`Chord::id`]); the host sees every key first and keeps its own chords
//! (`CodeHost::keeps`).
//!
//! | Keys | Code view | Hex view |
//! |---|---|---|
//! | ⌥↑ / ⌥↓ | move the selected lines up / down | — |
//! | ⌥⇧↑ / ⌥⇧↓ | duplicate the selected lines (selection on the upper / lower copy) | — |
//! | ⌃⇧↑ / ⌃⇧↓ | add a caret on the row above / below | — |
//! | ⌃⌥← / ⌃⌥→ (⇧ extends) | previous subword start / next subword end (camelCase humps, acronyms, digits, `snake_case` and `kebab-case` parts) | — |
//! | ⌃⌥⌫ / ⌃⌥⌦ | delete to the previous subword start / next subword end | — |
//! | ⌃⇧→ / ⌃⇧← | expand selection (subword, word, string contents, string, bracket contents, brackets, outward, whole lines, document) / shrink it back to the previous one | — |
//! | ⌘L | select the carets' whole lines, line breaks included (again: one more line; code views take it from Tern's location field) | — |
//! | ⌃J (Tern on PCs: Ctrl+J) | join each selection's lines (a caret's line with the next): each line break and the blanks around it become one space (none before `)` `]` `}` or a blank line); the carets go to the last join | — |
//! | ⌘D | select the word, then add the next occurrence | — |
//! | ⌥⌘D | skip to the next occurrence | — |
//! | ⇧⌘L | select every occurrence | — |
//! | ⌥⇧I | a caret at each line end of the selections | — |
//! | ⌘/ | toggle line comments | — |
//! | Tab / ⇧Tab | indent / outdent (a caret inserts one indent unit) | — |
//! | ⌘Z / ⇧⌘Z | undo / redo | — |
//! | ⌃K | delete to the line's end (at its end: the line break) into the kill buffer, shared by every code view and apart from the clipboard; presses with no other edit or caret move between them add to it | — |
//! | ⌃Y | insert the kill buffer at every caret (one piece per caret when the carets that killed them were as many) | — |
//! | ⌥F5 / ⇧⌥F5 | next / previous git change (wrapping) | — |
//! | ⌥Z | toggle soft wrap (persisted per kind by the host) | — |
//! | ⌘F / ⌥⌘F | find / find and replace | find (hex bytes `48 65` or text) |
//! | ⌘G / ⇧⌘G, ⏎ / ⇧⏎ in the find field | next / previous match | next / previous match |
//! | ⌥⌘⏎ in the find field | replace all (one undo step) | — |
//! | ⌘E | use the selection for find (code blocks only; Markdown blocks toggle their mode) | — |
//! | ⌃G | go to line (`120`, `120:8`, `-10`) | go to offset (`0x1f00`, `4096`) |
//! | ⌘⏎ / ⌥⌘⏎ | a new line below / above each caret's line, the line itself unsplit: below indented as ⏎ at its end would (a level more after an opener), above as the line (a level more before a closer); ⌘⏎ leaves an inline code block (Markdown) instead | — |
//! | Esc | one layer: a dragged selection, find bar, extra carets, the selection, an inline block | find bar, selection |
//! | ⌥⌘[ / ⌥⌘] | fold / unfold at the carets (the innermost range around a caret, every range starting in a multi-line selection) | — |
//! | ⌥⌘\ | toggle the fold at the primary caret | — |
//! | ⇧⌥⌘[ / ⇧⌥⌘] | fold all / unfold all | — |
//! | ⌘C | copy (carets copy their lines) | copy the selected bytes as hex |
//! | ↑ ↓ ← → (⇧ extends) | caret motion | byte motion |
//! | ⇞ / ⇟ (⇧ extends) | caret a viewport of rows less one up / down, the view scrolling with it (at the ends: the first / last line, then the document's start / end) | caret a page of rows up / down |
//! | Home / End | smart line start (first non-blank, then column 0) / line end (PCs: ⌃ the document's ends) | row start / end (PCs) |
//!
//! Rendered Markdown takes find's chords (⌘F, ⌘G / ⇧⌘G, Use Selection for
//! Find) too, searching the text it draws (stencil-editor's `markdown::keys`).
//!
//! Pointer: click places the caret, drag selects characters, double-click
//! and drag words, triple-click lines, four clicks everything; ⇧-click
//! extends the selection by the last pick's unit (words after a
//! double-click, lines after a triple-click or the gutter); ⌥-click adds a
//! caret, ⌥-drag a column box, ⇧⌥-drag a column box from the selection's
//! anchor, the middle button drags a column box too and a middle click
//! pastes the primary selection there (Linux, where a selection becomes the
//! primary selection once it stops changing); a press in the gutter
//! selects its line (⇧ extends by lines); pressing in the selection and
//! resting 300 ms before dragging moves its text (a quicker drag selects
//! from the press), ⌥ (PC: Ctrl) held at the drop copies it, Esc cancels;
//! dragging
//! past the text's edges scrolls, sideways too. ⌘ (PC: Ctrl) over a URL or
//! path underlines it, ⌘-click opens it; the secondary button opens the
//! menu. The pointer is the arrow over the gutter, the I-beam over the
//! text. Pinch changes the shared font size. Git changes: a press on a
//! change's marker in the gutter shows or hides its old lines inline (the
//! peek where the diff shows in the gutter only); the pointer over a change
//! shows its hover bar (Show old / Hide old, Stage, Revert). Folding: the
//! pointer over the gutter shows ▾ beside foldable lines (folded ones keep
//! ▸); a press on a chevron folds or unfolds, a press on a folded line's
//! `⋯` chip (or on the closer a folded block shows after it, `fn x() {⋯}`)
//! unfolds it.
//!
//! However it is made, a lone selection on one line (not only blanks, at
//! most 1,000 bytes) tints the other places its exact text appears — whole
//! words only when it is a whole word — and, once it rests 100 ms, ticks
//! them on the scrollbar; find's marks replace them while it has a query,
//! and several selections show none.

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
	/// ⌘⏎ in inline views (block views open a line below on it,
	/// [`Chord::NewLine`]).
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
	/// ⌃K: delete to the line's end into the kill buffer.
	KillLine,
	/// ⌃Y: insert the kill buffer.
	Yank,
	/// ⌘L: select the carets' lines (again: one more).
	SelectLine,
	/// ⌃J.
	JoinLines,
	/// ⌘⏎ (false: below; block views) / ⌥⌘⏎ (true: above): a new line.
	NewLine(bool),
	/// ⌥F5 (false) / ⇧⌥F5 (true: backwards).
	StepChange(bool),
	/// ⌃⌥← (false) / ⌃⌥→ (true): to the previous subword start / next
	/// subword end.
	SubwordMove(bool),
	/// ⌃⌥⇧← (false) / ⌃⌥⇧→ (true): extend by a subword.
	SubwordSelect(bool),
	/// ⌃⌥⌫ (false) / ⌃⌥⌦ (true: forward): delete a subword.
	SubwordDelete(bool),
	/// ⌃⇧→.
	Expand,
	/// ⌃⇧←.
	Shrink,
	/// ⌥⌘[: fold at the carets.
	Fold,
	/// ⌥⌘]: unfold at the carets.
	Unfold,
	/// ⌥⌘\: fold or unfold at the primary caret.
	ToggleFold,
	/// ⇧⌥⌘[.
	FoldAll,
	/// ⇧⌥⌘].
	UnfoldAll,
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
			Self::Yank => "yank",
			Self::SelectLine => "select_line",
			Self::JoinLines => "join_lines",
			Self::NewLine(false) => "newline_below",
			Self::NewLine(true) => "newline_above",
			Self::StepChange(false) => "next_change",
			Self::StepChange(true) => "previous_change",
			Self::SubwordMove(false) => "subword_left",
			Self::SubwordMove(true) => "subword_right",
			Self::SubwordSelect(false) => "select_subword_left",
			Self::SubwordSelect(true) => "select_subword_right",
			Self::SubwordDelete(false) => "delete_subword_backward",
			Self::SubwordDelete(true) => "delete_subword_forward",
			Self::Expand => "expand_selection",
			Self::Shrink => "shrink_selection",
			Self::Fold => "fold",
			Self::Unfold => "unfold",
			Self::ToggleFold => "toggle_fold",
			Self::FoldAll => "fold_all",
			Self::UnfoldAll => "unfold_all",
		}
	}

	/// The chord named `id` ([`Chord::id`]).
	pub fn from_id(id: &str) -> Option<Self> {
		DEFAULTS.iter().map(|&(_, c)| c).find(|c| c.id() == id)
	}
}

/// The default keys: every chord once, as a [`Shortcut`] string.
///
/// One key binds two chords only where the view picks one by its layout: ⌘⏎
/// leaves an inline view and opens a line below in a block view ([`chord`]
/// gives the first).
pub const DEFAULTS: [(&str, Chord); 45] = [
	("alt+up", Chord::MoveLines(false)),
	("alt+down", Chord::MoveLines(true)),
	("alt+shift+up", Chord::DuplicateLines(false)),
	("alt+shift+down", Chord::DuplicateLines(true)),
	("ctrl+shift+up", Chord::AddCaret(false)),
	("ctrl+shift+down", Chord::AddCaret(true)),
	("cmd+d", Chord::AddNext),
	("alt+cmd+d", Chord::SkipNext),
	("shift+cmd+l", Chord::SelectAllMatches),
	("cmd+l", Chord::SelectLine),
	("alt+shift+i", Chord::LineEnds),
	("cmd+/", Chord::Comment),
	("tab", Chord::Indent(false)),
	("shift+tab", Chord::Indent(true)),
	("cmd+z", Chord::Undo),
	("shift+cmd+z", Chord::Redo),
	("escape", Chord::Escape),
	("cmd+enter", Chord::Leave),
	("cmd+enter", Chord::NewLine(false)),
	("alt+cmd+enter", Chord::NewLine(true)),
	("alt+z", Chord::Wrap),
	("cmd+f", Chord::Find(false)),
	("alt+cmd+f", Chord::Find(true)),
	("ctrl+g", Chord::Goto),
	("cmd+g", Chord::FindStep(false)),
	("shift+cmd+g", Chord::FindStep(true)),
	("cmd+e", Chord::UseSelection),
	("ctrl+k", Chord::KillLine),
	("ctrl+y", Chord::Yank),
	("ctrl+j", Chord::JoinLines),
	("alt+f5", Chord::StepChange(false)),
	("alt+shift+f5", Chord::StepChange(true)),
	("ctrl+alt+left", Chord::SubwordMove(false)),
	("ctrl+alt+right", Chord::SubwordMove(true)),
	("ctrl+alt+shift+left", Chord::SubwordSelect(false)),
	("ctrl+alt+shift+right", Chord::SubwordSelect(true)),
	("ctrl+alt+backspace", Chord::SubwordDelete(false)),
	("ctrl+alt+delete", Chord::SubwordDelete(true)),
	("ctrl+shift+right", Chord::Expand),
	("ctrl+shift+left", Chord::Shrink),
	("alt+cmd+[", Chord::Fold),
	("alt+cmd+]", Chord::Unfold),
	("alt+cmd+\\", Chord::ToggleFold),
	("alt+shift+cmd+[", Chord::FoldAll),
	("alt+shift+cmd+]", Chord::UnfoldAll),
];

/// The editor chord `press` presses under [`DEFAULTS`] (a key's first), if
/// any.
pub fn chord(press: &KeyPress) -> Option<Chord> {
	static KEYS: LazyLock<HashMap<Shortcut, Chord>> = LazyLock::new(|| {
		let mut keys: HashMap<Shortcut, Chord> = HashMap::with_capacity(DEFAULTS.len());
		for &(spelled, c) in &DEFAULTS {
			keys
				.entry(spelled.parse().expect("default editor chords parse"))
				.or_insert(c);
		}
		keys
	});
	Shortcut::pressed(press).find_map(|chord| KEYS.get(&chord).copied())
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, Modifiers};

	use super::*;

	/// Modifiers named by letters: `s`hift, `c`trl, `a`lt, `m`eta.
	fn m(held: &str) -> Modifiers {
		let has = |c| held.contains(c);
		Modifiers {
			shift:     has('s'),
			ctrl:      has('c'),
			alt:       has('a'),
			meta:      has('m'),
			right_alt: false,
		}
	}

	#[test]
	fn arrow_chords_differ_only_by_modifiers() {
		assert_eq!(chord(&KeyPress::new(Key::Up, m("a"))), Some(Chord::MoveLines(false)));
		assert_eq!(chord(&KeyPress::new(Key::Down, m("sa"))), Some(Chord::DuplicateLines(true)));
		assert_eq!(chord(&KeyPress::new(Key::Up, m("sc"))), Some(Chord::AddCaret(false)));
		// Plain and ⇧ arrows are the text system's.
		assert_eq!(chord(&KeyPress::new(Key::Up, m(""))), None);
		assert_eq!(chord(&KeyPress::new(Key::Down, m("s"))), None);
		assert_eq!(chord(&KeyPress::new(Key::Char('d'), m("am"))), Some(Chord::SkipNext));
		assert_eq!(chord(&KeyPress::new(Key::Char('z'), m("sm"))), Some(Chord::Redo));
		assert_eq!(chord(&KeyPress::new(Key::Char('z'), m("a"))), Some(Chord::Wrap));
	}

	#[test]
	fn every_default_parses_to_its_own_keys_and_names_its_chord() {
		let mut seen = Vec::new();
		for (keys, c) in DEFAULTS {
			let shortcut: Shortcut = keys.parse().expect(keys);
			let shared = c == Chord::NewLine(false);
			assert!(shared || !seen.contains(&shortcut), "{keys} is bound twice");
			seen.push(shortcut);
			assert_eq!(Chord::from_id(c.id()), Some(c));
		}
		// ⌘⏎ presses the inline views' chord; block views open a line below.
		let enter = KeyPress::new(Key::Enter, m("m"));
		assert_eq!(chord(&enter), Some(Chord::Leave));
		assert_eq!(chord(&KeyPress::new(Key::Enter, m("am"))), Some(Chord::NewLine(true)));
		assert_eq!(chord(&KeyPress::new(Key::Char('l'), m("m"))), Some(Chord::SelectLine));
		assert_eq!(chord(&KeyPress::new(Key::Char('l'), m("sm"))), Some(Chord::SelectAllMatches));
	}
}
