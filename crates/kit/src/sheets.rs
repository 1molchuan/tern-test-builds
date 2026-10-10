//! The design system's stylesheets (`styles/*.css`) and how apps add theirs:
//! the cascade orders sheets as they are added, so a later sheet's rule beats
//! an earlier one's of equal specificity.

use stencil_ui::{Sheet, sheet};

/// The design-system sheets in cascade order.
///
/// Fonts, theme tokens and base elements, and the rules behind kit's
/// components (shell controls, nav and badges, markdown / diagram views,
/// palette and toast, reduced motion, docked tree, tooltips, dock, syntax
/// highlighting tokens, markdown beyond the prototype, preferences, browser
/// views, data grid, form controls, scoped dialogs and forms, split views).
/// The prototype's page-specific sheets (canvas, sheets, tiles, review, …)
/// belong to `stencil-app`, which slots them between these
/// ([`crate::install_with`]).
pub const SHEETS: &[Sheet] = &[
	sheet!("fonts.css", "../styles/fonts.css"),
	sheet!("theme.css", "../styles/theme.css"),
	sheet!("shell.css", "../styles/shell.css"),
	sheet!("sidebar.css", "../styles/sidebar.css"),
	sheet!("expanded.css", "../styles/expanded.css"),
	sheet!("mermaid.css", "../styles/mermaid.css"),
	sheet!("diagram.css", "../styles/diagram.css"),
	sheet!("palette.css", "../styles/palette.css"),
	sheet!("motion.css", "../styles/motion.css"),
	sheet!("toast.css", "../styles/toast.css"),
	sheet!("statusbar.css", "../styles/statusbar.css"),
	sheet!("tree.css", "../styles/tree.css"),
	sheet!("navigator.css", "../styles/navigator.css"),
	sheet!("tooltip.css", "../styles/tooltip.css"),
	sheet!("dock.css", "../styles/dock.css"),
	sheet!("highlight.css", "../styles/highlight.css"),
	sheet!("markdown.css", "../styles/markdown.css"),
	sheet!("prefs.css", "../styles/prefs.css"),
	sheet!("browser.css", "../styles/browser.css"),
	sheet!("grid.css", "../styles/grid.css"),
	sheet!("controls.css", "../styles/controls.css"),
	sheet!("dialog.css", "../styles/dialog.css"),
	sheet!("split.css", "../styles/split.css"),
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
