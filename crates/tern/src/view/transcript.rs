//! Copying text selected in a program's surfaces (omp's chat transcript, a
//! question, a panel) on PCs (Windows, Linux), ahead of the composer's keys
//! ([`super::composer`]) and the program's.
//!
//! Ctrl+C copies the selection and lets go of it, as Windows Terminal does,
//! so the next Ctrl+C interrupts the program as ever; with nothing selected
//! there Ctrl+C reaches the program (`^C`). Ctrl+Shift+C copies as before,
//! cells included.

use stencil_ui::{Key, KeyPress};

use super::Tern;

/// Whether `press` copies the surface text selected in the focused pane
/// (`TermHost::grid_keeps`): Ctrl alone with C on a PC keyboard while
/// there is some.
pub fn takes(app: &Tern, press: &KeyPress) -> bool {
	let m = press.mods;
	if !m.primary || m.secondary || m.alt || m.shift {
		return false;
	}
	matches!(press.latin_key(), Key::Char('c' | 'C'))
		&& app.session.settings.keyboard().is_pc()
		&& super::composer::focused_grid(app).is_some_and(|id| selects(app, id))
}

/// Whether text is selected in pane `id`'s surfaces (the document
/// selection, inside its grid).
fn selects(app: &Tern, id: u64) -> bool {
	let (Some(grid), Some(sel)) = (app.stage.grid(&app.ui, id), app.ui.input().selection()) else {
		return false;
	};
	sel.anchor != sel.focus
		&& app.ui.contains(sel.anchor.node)
		&& app.ui.ancestors(sel.anchor.node).any(|a| a == grid.root())
		&& !stencil_ui::input::selection_text(&app.ui).is_empty()
}

/// Copies the surface text selected in the focused pane, flashing it, and
/// lets go of the selection; false when `press` is not that copy
/// ([`takes`]).
pub fn key(app: &mut Tern, press: &KeyPress) -> bool {
	if !takes(app, press) {
		return false;
	}
	let Some(id) = super::composer::focused_grid(app) else {
		return false;
	};
	let Some(handle) = app.stage.grid_handle(id) else {
		return false;
	};
	let outcome = handle
		.with_grid(&mut app.ui, |grid, ui| grid.copy_outcome(ui, None, true))
		.unwrap_or(stencil_termview::CopyOutcome::None);
	match outcome {
		stencil_termview::CopyOutcome::None => return false,
		stencil_termview::CopyOutcome::Copied => app.ui.clear_selection(),
		stencil_termview::CopyOutcome::Deferred => {},
	}
	app.render();
	true
}
