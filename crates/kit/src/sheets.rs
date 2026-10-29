//! The widgets' stylesheets (`styles/*.css`) and how apps add theirs: the
//! cascade orders sheets as they are added, so a later sheet's rule beats
//! an earlier one's of equal specificity.
//!
//! The sheets style kit's widgets through a theme's tokens (`var(--…)`,
//! [`crate::ThemePack`]). Each is a constant so an app whose own sheets sit
//! between them can list its whole cascade ([`crate::install_with`]).

use stencil_ui::{Sheet, sheet};

/// Mermaid diagrams' SVG (`.mmd`).
pub const MERMAID: Sheet = sheet!("mermaid.css", "../styles/mermaid.css");
/// Toasts.
pub const TOAST: Sheet = sheet!("toast.css", "../styles/toast.css");
/// Trees and the docked tree pane.
pub const TREE: Sheet = sheet!("tree.css", "../styles/tree.css");
/// Tooltips.
pub const TOOLTIP: Sheet = sheet!("tooltip.css", "../styles/tooltip.css");
/// Syntax highlighting tokens.
pub const HIGHLIGHT: Sheet = sheet!("highlight.css", "../styles/highlight.css");
/// Markdown views.
pub const MARKDOWN: Sheet = sheet!("markdown.css", "../styles/markdown.css");
/// The preferences page.
pub const PREFS: Sheet = sheet!("prefs.css", "../styles/prefs.css");
/// Browser views.
pub const BROWSER: Sheet = sheet!("browser.css", "../styles/browser.css");
/// The data grid.
pub const GRID: Sheet = sheet!("grid.css", "../styles/grid.css");
/// Form controls.
pub const CONTROLS: Sheet = sheet!("controls.css", "../styles/controls.css");
/// Scoped dialogs and forms.
pub const DIALOG: Sheet = sheet!("dialog.css", "../styles/dialog.css");
/// Split views.
pub const SPLIT: Sheet = sheet!("split.css", "../styles/split.css");

/// The widget sheets in cascade order, after a theme's tokens and skins
/// ([`crate::install`]).
pub const SHEETS: &[Sheet] = &[
	MERMAID, TOAST, TREE, TOOLTIP, HIGHLIGHT, MARKDOWN, PREFS, BROWSER, GRID, CONTROLS, DIALOG,
	SPLIT,
];

/// Adds `sheets` to `ui` in order, after every sheet so far.
///
/// # Panics
/// In debug builds, if a sheet has parse errors (the crates' parse tests
/// catch them first).
pub fn add_sheets<A: 'static>(ui: &mut stencil_ui::Ui<A>, sheets: &[Sheet]) {
	let _span = tracing::debug_span!("add_sheets", count = sheets.len()).entered();
	for sheet in sheets {
		let errors = ui.add_compiled(sheet);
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

	use super::SHEETS;

	#[test]
	fn every_sheet_parses() {
		for sheet in SHEETS {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}
}
