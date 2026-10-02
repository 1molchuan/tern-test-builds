//! The design system's stylesheets (`styles/*.css`) and how apps add theirs:
//! the cascade orders sheets as they are added, so a later sheet's rule beats
//! an earlier one's of equal specificity.

/// The design-system sheets (`name`, CSS) in cascade order.
///
/// Fonts, theme tokens and base elements, and the rules behind kit's
/// components (shell controls, nav and badges, markdown / diagram views,
/// palette and toast, reduced motion, docked tree, tooltips, dock, syntax
/// highlighting tokens, markdown beyond the prototype, preferences, browser
/// views, data grid, form controls, scoped dialogs and forms, split views).
/// The prototype's page-specific sheets (canvas, sheets, tiles, review, …)
/// belong to `stencil-app`, which slots them between these
/// ([`crate::install_with`]).
pub const SHEETS: &[(&str, &str)] = &[
	("fonts.css", include_str!("../styles/fonts.css")),
	("theme.css", include_str!("../styles/theme.css")),
	("shell.css", include_str!("../styles/shell.css")),
	("sidebar.css", include_str!("../styles/sidebar.css")),
	("expanded.css", include_str!("../styles/expanded.css")),
	("mermaid.css", include_str!("../styles/mermaid.css")),
	("diagram.css", include_str!("../styles/diagram.css")),
	("palette.css", include_str!("../styles/palette.css")),
	("motion.css", include_str!("../styles/motion.css")),
	("toast.css", include_str!("../styles/toast.css")),
	("statusbar.css", include_str!("../styles/statusbar.css")),
	("tree.css", include_str!("../styles/tree.css")),
	("navigator.css", include_str!("../styles/navigator.css")),
	("tooltip.css", include_str!("../styles/tooltip.css")),
	("dock.css", include_str!("../styles/dock.css")),
	("highlight.css", include_str!("../styles/highlight.css")),
	("markdown.css", include_str!("../styles/markdown.css")),
	("prefs.css", include_str!("../styles/prefs.css")),
	("browser.css", include_str!("../styles/browser.css")),
	("grid.css", include_str!("../styles/grid.css")),
	("controls.css", include_str!("../styles/controls.css")),
	("dialog.css", include_str!("../styles/dialog.css")),
	("split.css", include_str!("../styles/split.css")),
];

/// Adds `sheets` (`name`, CSS) to `ui` in order, after every sheet so far.
///
/// # Panics
/// In debug builds, if a sheet has parse errors (the crates' parse tests
/// catch them first).
pub fn add_sheets<A: 'static>(ui: &mut stencil_ui::Ui<A>, sheets: &[(&str, &str)]) {
	let _span = tracing::debug_span!("add_sheets", count = sheets.len()).entered();
	for &(name, css) in sheets {
		let errors = ui.add_sheet(name, css);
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
		for &(name, css) in SHEETS {
			let (_, errors) = parse_stylesheet(css, name);
			assert!(errors.is_empty(), "{name}: {errors:?}");
		}
	}
}
