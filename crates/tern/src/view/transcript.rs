//! Keys over a program's transcript (omp's chat: a surface's `main`) and
//! the text selected in its pane, ahead of the composer's
//! ([`super::composer`]) and the program's.
//!
//! The transcript has the focus while the document selection, or the caret
//! a click on its text leaves, lies in it
//! ([`stencil_surface::View::holds_selection`]); a click in the composer or
//! on the cells takes it away, and so does input reaching the composer or
//! the program ([`leave`]), as typing into a field takes a page's selection.
//! Then Select All (⌘A, Ctrl+A on PCs, Edit › Select All: [`select_all`])
//! selects the whole transcript, however long the chat: every block is
//! mounted for the selection, which keeps them while it lasts, so copying
//! takes all of it.
//!
//! On PCs (Windows, Linux) Ctrl+C copies text selected in the pane's
//! surfaces (the transcript, a question, a panel) and lets go of the
//! selection, as Windows Terminal does, so the next Ctrl+C interrupts the
//! program as ever; with nothing selected there Ctrl+C reaches the program
//! (`^C`). Ctrl+Shift+C copies as before, cells included.

use stencil_ui::{Key, KeyPress};

use super::Tern;

/// What a press does here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Selects the whole transcript.
	SelectAll,
	/// Copies the surface text selected in the pane, then lets go of it.
	Copy,
}

/// What `press` does in the focused pane now, if anything: the platform's
/// shortcut key (⌘, or Ctrl on PCs) alone with A while the transcript has
/// the focus, or with C on PCs while surface text is selected.
fn act(app: &Tern, press: &KeyPress) -> Option<Act> {
	let m = press.mods;
	if !m.primary || m.secondary || m.alt || m.shift {
		return None;
	}
	let id = super::composer::focused_grid(app)?;
	match press.latin_key() {
		Key::Char('a' | 'A') if focused(app, id) => Some(Act::SelectAll),
		Key::Char('c' | 'C') if app.session.settings.keyboard().is_pc() && selects(app, id) => {
			Some(Act::Copy)
		},
		_ => None,
	}
}

/// Whether one of pane `id`'s transcripts has the focus.
fn focused(app: &Tern, id: u64) -> bool {
	app.stage
		.surfaces(id)
		.is_some_and(|views| views.transcript_focused(&app.ui))
}

/// Input reached pane `id`'s composer or its program (typing, a key, a
/// paste, a native edit, [`super::composer`]): the composer has the focus
/// again, so the transcript lets go of the document selection or caret it
/// holds.
pub fn leave(app: &mut Tern, id: u64) {
	if focused(app, id) {
		app.ui.clear_selection();
	}
}

/// Whether text is selected in pane `id`'s surfaces (the document
/// selection, inside its grid).
fn selects(app: &Tern, id: u64) -> bool {
	let (Some(grid), Some(sel)) = (app.stage.grid(id), app.ui.input().selection()) else {
		return false;
	};
	sel.anchor != sel.focus
		&& app.ui.contains(sel.anchor.node)
		&& app.ui.ancestors(sel.anchor.node).any(|a| a == grid.root())
		&& !stencil_ui::input::selection_text(&app.ui).is_empty()
}

/// Whether the transcript or its selection takes `press` from the program
/// and the composer (`TermHost::grid_keeps`).
pub fn takes(app: &Tern, press: &KeyPress) -> bool {
	act(app, press).is_some()
}

/// Runs `press` over the focused pane's transcript or its selection; false
/// when it is not theirs ([`takes`]).
pub fn key(app: &mut Tern, press: &KeyPress) -> bool {
	match act(app, press) {
		Some(Act::SelectAll) => select_all(app),
		Some(Act::Copy) => copy(app),
		None => false,
	}
}

/// Selects all of the focused pane's transcript while it has the focus
/// (Select All: ⌘A, Ctrl+A on PCs, Edit › Select All), letting go of the
/// cells' selection; false, nothing done, otherwise.
pub fn select_all(app: &mut Tern) -> bool {
	let Some(id) = super::composer::focused_grid(app) else {
		return false;
	};
	if !app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.select_transcript(&app.ui))
	{
		return false;
	}
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.screen_mut().clear_selection();
	}
	app.render();
	true
}

/// Copies the surface text selected in the focused pane, flashing it, and
/// lets go of the selection.
fn copy(app: &mut Tern) -> bool {
	let Some(id) = super::composer::focused_grid(app) else {
		return false;
	};
	let Tern { ui, stage, .. } = app;
	if !stage.grid_mut(id).is_some_and(|grid| grid.copy(ui, None)) {
		return false;
	}
	app.ui.clear_selection();
	app.render();
	true
}
