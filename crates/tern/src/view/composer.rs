//! Native editing in a program's composer (Settings › Terminal › Native
//! composer editing): the program keeps the text, Tern keeps a selection
//! over it as a text field would (`stencil_surface::kinds::editing`).
//!
//! Keys reach here before the program: a focused grid leaves the ones
//! [`takes`] claims to the app (`TermHost::grid_keeps`), whose keydown runs
//! them ([`key`]); text typed or pasted over a selection comes through
//! `TermHost::grid_text` ([`insert`]); `edit.*` keybinds run [`run`]. A
//! change to the text or caret goes to the program as one `edit` event,
//! written to the pty at once so it stays in order with the keys around it.
//!
//! | Keys | |
//! | --- | --- |
//! | ⇧ ←/→, ⇧⌥ ←/→ (word), ⇧⌘ ←/→ or ⇧Home/End (line) | extend the selection |
//! | ⇧ ↑/↓ (visual line), ⇧⌘ ↑/↓ (text) | extend the selection |
//! | ↑/↓ | the drawn line above or below (the program wraps at its own width); on the first or last line, and while a list is open at the caret, the program's |
//! | ⌘←/⌘→, Home/End | the drawn line's start or end |
//! | ⌘A | select all |
//! | ⌘C, ⌘X | copy, cut the selection |
//! | ←/→/↑/↓ … , ⌫, ⌦, typing, pasting | collapse, delete or replace the selection |
//!
//! Without a selection only the selecting keys and the drawn-line moves are
//! Tern's; the rest stay the program's, and so does every key while it
//! edits in Vim mode or when the composer is empty.

use stencil_surface::EditOp;
use stencil_ui::{EditCommand, Key, Modifiers};

use super::Tern;

/// The text-field command `key` with `m` is, for the keys the composer
/// may take: macOS bindings, never with ⌃ (the program's control keys) or
/// ⌥⌘ (pane focus and moves).
const fn command(key: &Key, m: Modifiers) -> Option<EditCommand> {
	use EditCommand as E;
	if m.ctrl || (m.meta && m.alt) {
		return None;
	}
	let extend = m.shift;
	Some(match key {
		Key::Left if m.meta => E::MoveLineStart { extend },
		Key::Left if m.alt => E::MoveWordLeft { extend },
		Key::Left => E::MoveLeft { extend },
		Key::Right if m.meta => E::MoveLineEnd { extend },
		Key::Right if m.alt => E::MoveWordRight { extend },
		Key::Right => E::MoveRight { extend },
		Key::Up if m.meta => E::MoveDocStart { extend },
		Key::Up => E::MoveUp { extend },
		Key::Down if m.meta => E::MoveDocEnd { extend },
		Key::Down => E::MoveDown { extend },
		Key::Home => E::MoveLineStart { extend },
		Key::End => E::MoveLineEnd { extend },
		Key::Backspace if m.meta => E::DeleteToLineStart,
		Key::Backspace if m.alt => E::DeleteWordBackward,
		Key::Backspace => E::DeleteBackward,
		Key::Delete if m.alt => E::DeleteWordForward,
		Key::Delete => E::DeleteForward,
		Key::Char('a' | 'A') if m.meta && !m.shift => E::SelectAll,
		Key::Char('c' | 'C') if m.meta && !m.shift => E::Copy,
		Key::Char('x' | 'X') if m.meta && !m.shift => E::Cut,
		_ => return None,
	})
}

/// The pane whose grid has keyboard focus, when it is the focused pane and
/// no IME composition is open (its keys are the input method's).
fn focused_grid(app: &Tern) -> Option<u64> {
	app.ui
		.focused()
		.is_some_and(|n| app.ui.has_class(n, "tv-input") && app.ui.node(n).input.preedit.is_none())
		.then(|| app.session.focus_id())
		.flatten()
}

/// Whether the focused composer takes `key` from the program now.
pub fn takes(app: &Tern, key: &Key, mods: Modifiers) -> bool {
	command(key, mods).is_some_and(|c| accepts(app, EditOp::Command(c)))
}

/// Whether native editing applies `op` to the focused pane's composer.
pub fn accepts(app: &Tern, op: EditOp<'_>) -> bool {
	let Some(id) = focused_grid(app) else {
		return false;
	};
	let Some(term) = app.session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	app.stage
		.surfaces(id)
		.and_then(|v| v.live(term))
		.is_some_and(|v| v.accepts(&app.ui, op))
}

/// Runs `key` in the focused composer; false when it is not the
/// composer's.
pub fn key(app: &mut Tern, key: &Key, mods: Modifiers) -> bool {
	command(key, mods).is_some_and(|c| run(app, c))
}

/// Runs text-editing command `command` in the focused composer (a key or
/// an `edit.*` keybind); false when it does not apply there.
pub fn run(app: &mut Tern, command: EditCommand) -> bool {
	apply(app, EditOp::Command(command))
}

/// Puts `text` (typed, committed by an IME or pasted) over the focused
/// composer's selection; false when there is none.
pub fn insert(app: &mut Tern, text: &str) -> bool {
	apply(app, EditOp::Insert(text))
}

/// Applies `op` to the focused composer: sends its `edit` event, fills
/// the clipboard, redraws.
fn apply(app: &mut Tern, op: EditOp<'_>) -> bool {
	let Some(id) = focused_grid(app) else {
		return false;
	};
	let Tern { ui, session, stage, .. } = app;
	let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) else {
		return false;
	};
	let Some(view) = stage.surfaces_mut(id).and_then(|(_, v)| v.live_mut(term)) else {
		return false;
	};
	let Some(edited) = view.edit(ui, op) else {
		return false;
	};
	if let Some(event) = &edited.event {
		term.respond(|s| s.surface_event(event));
	}
	if let Some(text) = edited.copy {
		ui.input.copied = Some(text);
	}
	app.render();
	true
}

#[cfg(test)]
mod tests {
	use super::*;

	const fn mods(shift: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl: false, alt, meta, right_alt: false }
	}

	#[test]
	fn pane_and_program_chords_stay_out() {
		// ⌥⌘ arrows focus and move panes; ⌃ keys are the program's.
		assert_eq!(command(&Key::Left, mods(true, true, true)), None);
		assert_eq!(command(&Key::Up, mods(false, true, true)), None);
		let ctrl = Modifiers { ctrl: true, shift: true, ..Modifiers::default() };
		assert_eq!(command(&Key::Up, ctrl), None);
		assert_eq!(command(&Key::Char('a'), Modifiers { ctrl: true, ..Modifiers::default() }), None);
		// ⇧⌘A opens an agent block.
		assert_eq!(command(&Key::Char('A'), mods(true, false, true)), None);
	}
}
