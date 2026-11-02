//! The right sheet's panes: each mounts into the sheet's body the first
//! time it shows and hides (`.nb-pane` without `.on`) while another one
//! does. Contents ([`super::contents`]), Properties
//! ([`super::properties`]), Variables ([`super::variables`]) and Help
//! ([`super::help`]).
//!
//! Keyboard: opening a sheet from outside it (its toolbar toggle, its
//! chord, the palette) moves focus into the shown pane: the current
//! heading of Contents, Variables' filter, Properties' first field (Help
//! leaves focus where it is: it follows the edit caret). Tab and ⇧Tab cycle
//! inside the sheet; Esc gives focus back to the cells (command mode), as
//! does closing the sheet while it holds focus. In the Contents and
//! Variables lists ↑↓ Home End `PgUp` `PgDn` move between rows.

use stencil_ui::{Event, EventKind, Key, NodeId, Ui};

use super::{Phase, contents, properties, variables};
use crate::{
	session::{Pane, notebook::Sheet},
	view::Tern,
};

/// A block's sheet panes, mounted on first show.
#[derive(Default)]
pub struct Sheets {
	/// Contents.
	contents:       Option<contents::Pane>,
	/// Properties.
	pub properties: Option<properties::Pane>,
	/// Variables.
	pub variables:  Option<variables::Pane>,
	/// The sheet shown at the last sync.
	last:           Option<Sheet>,
}

impl Sheets {
	/// Turns the Contents numbering on or off.
	pub const fn toggle_numbers(&mut self) {
		if let Some(pane) = &mut self.contents {
			pane.toggle_numbers();
		}
	}

	/// The Contents tree, once mounted.
	pub fn contents_list(&self) -> Option<NodeId> {
		self.contents.as_ref().map(contents::Pane::list)
	}

	/// Every frame: the Properties editors; whether frames are still
	/// needed.
	pub fn tick(&mut self, ui: &mut Ui<Tern>, now: f64, window: bool) -> bool {
		self
			.properties
			.as_mut()
			.is_some_and(|p| ui.has_class(p.root, "on") && p.tick(ui, now, window))
	}
}

/// Whether `view`'s Variables sheet waits for the kernel's listing.
pub fn waiting(view: &super::NotebookView) -> bool {
	view
		.sheets
		.variables
		.as_ref()
		.is_some_and(|p| p.waiting(view))
}

/// Keys anywhere in block `id`'s sheet: Tab stays inside it, Esc gives
/// focus back to the cells.
pub fn key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	let (scroll, body) = (view.scroll, view.sheet_body);
	let Some(sheet) = app.ui.parent(body) else {
		return;
	};
	if stencil_kit::focus::trap(&mut app.ui, sheet, ev) {
		return;
	}
	let m = ev.mods;
	if ev.key == Some(Key::Escape) && !(m.primary || m.secondary || m.alt || m.shift) {
		ev.prevent();
		ev.stop();
		app.ui.focus(scroll);
	}
}

/// Whether focus is inside block `id`'s sheet.
pub fn holds_focus(app: &Tern, id: u64) -> bool {
	let Some(sheet) = app
		.stage
		.notebook(id)
		.and_then(|v| app.ui.parent(v.sheet_body))
	else {
		return false;
	};
	app.ui
		.focused()
		.is_some_and(|f| f == sheet || app.ui.ancestors(f).any(|a| a == sheet))
}

/// Moves focus into block `id`'s shown pane (after it synced): Contents'
/// current heading, Variables' filter, else the pane's first control;
/// Help keeps focus where it is.
pub fn enter(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	let ui = &mut app.ui;
	let Some(pane) = ui
		.children(view.sheet_body)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "on"))
	else {
		return;
	};
	if ui.has_class(pane, "nb-help") {
		return;
	}
	let all = stencil_kit::focus::focusables(ui, pane);
	let target = all
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "nb-toc-row") || ui.has_class(n, "nb-vars-filter"))
		.or_else(|| all.first().copied());
	if let Some(node) = target {
		stencil_kit::focus::focus(ui, node);
	}
}

/// The rows of a sheet list (`list`'s children with class `row`, its
/// header left out).
fn rows(ui: &Ui<Tern>, list: NodeId, row: &str) -> Vec<NodeId> {
	ui.children(list)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, row) && !ui.has_class(n, "head"))
		.collect()
}

/// Makes `node` (one of `list`'s rows) the list's one Tab stop.
pub fn rove_to(ui: &mut Ui<Tern>, list: NodeId, row: &str, node: Option<NodeId>) {
	let all = rows(ui, list, row);
	let node = node.or_else(|| all.first().copied());
	for n in all {
		ui.set_attr(n, "tabindex", if Some(n) == node { "0" } else { "-1" });
	}
}

/// Focuses `node`, a row of `list`, as its Tab stop, scrolled into view.
pub fn focus_row(ui: &mut Ui<Tern>, list: NodeId, row: &str, node: NodeId) {
	rove_to(ui, list, row, Some(node));
	stencil_kit::focus::focus(ui, node);
}

/// ↑↓ Home End `PgUp` `PgDn` on a row of `list` (rows with class `row`): moves
/// focus to another row. Whether the key was used.
pub fn list_key(ui: &mut Ui<Tern>, list: NodeId, row: &str, ev: &mut Event) -> bool {
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return false;
	}
	let all = rows(ui, list, row);
	let Some(last) = all.len().checked_sub(1) else {
		return false;
	};
	let at = ui
		.focused()
		.and_then(|f| ui.closest(f, &format!(".{row}")))
		.and_then(|r| all.iter().position(|&n| n == r));
	const PAGE: usize = 10;
	let to = match (ev.key.as_ref(), at) {
		(Some(Key::Down), None) | (Some(Key::Home), _) => 0,
		(Some(Key::Up), None) | (Some(Key::End), _) => last,
		(Some(Key::Down), Some(i)) => (i + 1).min(last),
		(Some(Key::Up), Some(i)) => i.saturating_sub(1),
		(Some(Key::PageDown), Some(i)) => (i + PAGE).min(last),
		(Some(Key::PageUp), Some(i)) => i.saturating_sub(PAGE),
		_ => return false,
	};
	ev.prevent();
	ev.stop();
	focus_row(ui, list, row, all[to]);
	true
}

/// Brings block `id`'s sheet up to date: the shown pane mounted and
/// synced, the others hidden.
pub fn sync(app: &mut Tern, id: u64) {
	let sheet = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.and_then(|b| b.sheet);
	let waker = <Tern as stencil_editor::EditorHost>::waker(app);
	{
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.notebook_mut(id) else {
			return;
		};
		let ready = view.phase == Phase::Ready;
		let shown = |s: Sheet| ready && sheet == Some(s);
		let opened = view.sheets.last != sheet;
		view.sheets.last = sheet;
		let body = view.sheet_body;
		if shown(Sheet::Contents) && view.sheets.contents.is_none() {
			view.sheets.contents = Some(contents::mount(ui, body, id));
		}
		if shown(Sheet::Properties) && view.sheets.properties.is_none() {
			view.sheets.properties = Some(properties::mount(ui, body, id, &waker));
			ui.on(body, EventKind::Scroll, move |app: &mut Tern, _| {
				let Tern { ui, stage, .. } = app;
				if let Some(p) = stage
					.notebook_mut(id)
					.and_then(|v| v.sheets.properties.as_mut())
				{
					p.page_scrolled(ui);
				}
			});
		}
		if shown(Sheet::Variables) && view.sheets.variables.is_none() {
			view.sheets.variables = Some(variables::mount(ui, body, id));
		}
		if let Some(mut pane) = view.sheets.contents.take() {
			let on = shown(Sheet::Contents);
			ui.toggle_class(pane.root, "on", on);
			if on {
				contents::sync(ui, &mut pane, view);
			}
			view.sheets.contents = Some(pane);
		}
		if let Some(mut pane) = view.sheets.properties.take() {
			let on = shown(Sheet::Properties);
			ui.toggle_class(pane.root, "on", on);
			if on {
				properties::sync(ui, &mut pane, view);
			}
			view.sheets.properties = Some(pane);
		}
		if let Some(mut pane) = view.sheets.variables.take() {
			let on = shown(Sheet::Variables);
			ui.toggle_class(pane.root, "on", on);
			if on {
				variables::sync(ui, &mut pane, view, opened);
			}
			view.sheets.variables = Some(pane);
		}
	}
	super::help::sync(app, id, sheet == Some(Sheet::Help));
}
