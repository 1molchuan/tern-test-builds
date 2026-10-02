//! The right sheet's panes: each mounts into the sheet's body the first
//! time it shows and hides (`.nb-pane` without `.on`) while another one
//! does. Contents ([`super::contents`]), Properties
//! ([`super::properties`]), Variables ([`super::variables`]) and Help
//! ([`super::help`]).

use stencil_ui::{EventKind, Ui};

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
