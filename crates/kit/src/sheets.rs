//! The widgets' stylesheets (`styles/*.css`) and how apps add theirs: the
//! cascade orders sheets as they are added, so a later sheet's rule beats
//! an earlier one's of equal specificity.
//!
//! The sheets style kit's widgets through a theme's tokens (`var(--…)`,
//! [`crate::tokens`], [`crate::ThemePack`]). Each is a constant so an app
//! whose own sheets sit between them can list its whole cascade
//! ([`crate::install_with`]). Content crates own their sheets
//! (`stencil_markdown_view::SHEETS`, `stencil_diagram_view::SHEET`,
//! `stencil_highlight::SHEET`): an app adds them after [`crate::install`].

use stencil_ui::{Sheet, sheet};

/// The widgets' base skins (buttons, keycaps, segmented controls, menus,
/// navigation, badges, status dots) and the accessibility media policy,
/// between a theme's tokens and its skins ([`crate::install`]).
pub const BASE: Sheet = sheet!("base.css", "../styles/base.css", tokens = "styles/sheets.tokens");
/// Trees and the docked tree pane.
pub const TREE: Sheet = sheet!("tree.css", "../styles/tree.css", tokens = "styles/sheets.tokens");
/// The preferences page.
pub const PREFS: Sheet =
	sheet!("prefs.css", "../styles/prefs.css", tokens = "styles/sheets.tokens");
/// Browser views.
pub const BROWSER: Sheet =
	sheet!("browser.css", "../styles/browser.css", tokens = "styles/sheets.tokens");
/// The data grid.
pub const GRID: Sheet = sheet!("grid.css", "../styles/grid.css", tokens = "styles/sheets.tokens");
/// Form controls.
pub const CONTROLS: Sheet =
	sheet!("controls.css", "../styles/controls.css", tokens = "styles/sheets.tokens");
/// Scoped dialogs and forms.
pub const DIALOG: Sheet =
	sheet!("dialog.css", "../styles/dialog.css", tokens = "styles/sheets.tokens");
/// Split views.
pub const SPLIT: Sheet =
	sheet!("split.css", "../styles/split.css", tokens = "styles/sheets.tokens");
/// Caret-anchored completion lists.
pub const COMPLETION: Sheet =
	sheet!("completion.css", "../styles/completion.css", tokens = "styles/sheets.tokens");
/// Tabs, toolbars, breadcrumbs, pagers and status bars.
pub const CHROME_CONTROLS: Sheet =
	sheet!("chrome-controls.css", "../styles/chrome-controls.css", tokens = "styles/sheets.tokens");
/// Sortable virtual tables.
pub const TABLE: Sheet =
	sheet!("table.css", "../styles/table.css", tokens = "styles/sheets.tokens");
/// Meters.
pub const METER: Sheet =
	sheet!("meter.css", "../styles/meter.css", tokens = "styles/sheets.tokens");
/// JSON value trees.
pub const JSON_TREE: Sheet =
	sheet!("json-tree.css", "../styles/json-tree.css", tokens = "styles/sheets.tokens");
/// Decks of cards stacked in depth.
pub const CARD_STACK: Sheet =
	sheet!("card-stack.css", "../styles/card-stack.css", tokens = "styles/sheets.tokens");

/// The widget sheets in cascade order, after a theme's skins
/// ([`crate::install`]).
pub const SHEETS: &[Sheet] = &[
	TREE,
	PREFS,
	BROWSER,
	GRID,
	CONTROLS,
	DIALOG,
	SPLIT,
	COMPLETION,
	CHROME_CONTROLS,
	TABLE,
	METER,
	JSON_TREE,
	CARD_STACK,
];

/// Adds `sheets` to `doc` in order, after every sheet so far, kit's
/// longhands registered first ([`crate::Kit`]).
///
/// # Panics
/// In debug builds, if a sheet's rules have parse errors; a declaration's
/// panics when its rule first matches ([`stencil_ui::Document::add_compiled`]).
/// The crates' parse tests catch both first.
pub fn add_sheets(doc: &mut stencil_ui::Document, sheets: &[Sheet]) {
	let _span = tracing::debug_span!("add_sheets", count = sheets.len()).entered();
	<crate::Kit as stencil_ui::Plugin>::register();
	for sheet in sheets {
		let errors = doc.add_compiled(sheet);
		let name = sheet.name;
		if !errors.is_empty() {
			tracing::warn!(sheet = name, count = errors.len(), "stylesheet has parse errors");
		}
		debug_assert!(errors.is_empty(), "stylesheet {name} has errors: {errors:?}");
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::css::parse_stylesheet;

	use super::{BASE, SHEETS};

	#[test]
	fn every_sheet_parses() {
		<crate::Kit as stencil_ui::Plugin>::register();
		for sheet in SHEETS.iter().chain([&BASE]) {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}
}
