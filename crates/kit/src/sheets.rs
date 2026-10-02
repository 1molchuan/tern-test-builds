//! The design system's stylesheet sections (`styles/*.css`): verbatim slices
//! of the prototype page keyed by their `@source` line, then kit-only
//! sections (`@kit` header) ordered after the page's last line.

/// One stylesheet section of index.html (kit's, or an app's).
#[derive(Clone, Copy, Debug)]
pub struct Sheet {
	/// File name, used as the parse-error source.
	pub name: &'static str,
	/// CSS text; its first line is the `/* @source L<line> */` (or kit-only
	/// `/* @kit L<line> … */`) header.
	pub css:  &'static str,
	/// The index.html line of the section's first line (the header's value;
	/// past the page's end for kit-only sections).
	pub line: u32,
}

impl Sheet {
	/// The `line_offset` making each rule's cascade order its index.html line.
	///
	/// The header is an extra first line, so file line `n` (1-based) is
	/// index.html line `line + n - 2`.
	pub const fn line_offset(&self) -> u32 {
		self.line - 2
	}
}

/// The design-system sections in source order.
///
/// Fonts, theme tokens and base elements, and the rules behind kit's
/// components (shell controls, nav and badges, markdown / diagram views,
/// palette and toast, reduced motion, docked tree, tooltips, dock, syntax
/// highlighting tokens, markdown beyond the prototype, preferences, browser
/// views, data grid, form controls, scoped dialogs and forms, split views).
/// The prototype's page-specific sections (canvas, sheets, tiles,
/// review, …) belong to `stencil-app`, which adds them with the same
/// `@source` lines so the cascade order is unchanged.
pub const SHEETS: &[Sheet] = &[
	Sheet { name: "fonts.css", css: include_str!("../styles/fonts.css"), line: 8 },
	Sheet { name: "theme.css", css: include_str!("../styles/theme.css"), line: 13 },
	Sheet { name: "shell.css", css: include_str!("../styles/shell.css"), line: 91 },
	Sheet { name: "sidebar.css", css: include_str!("../styles/sidebar.css"), line: 153 },
	Sheet { name: "expanded.css", css: include_str!("../styles/expanded.css"), line: 452 },
	Sheet { name: "mermaid.css", css: include_str!("../styles/mermaid.css"), line: 549 },
	Sheet { name: "diagram.css", css: include_str!("../styles/diagram.css"), line: 575 },
	Sheet { name: "palette.css", css: include_str!("../styles/palette.css"), line: 712 },
	Sheet { name: "motion.css", css: include_str!("../styles/motion.css"), line: 741 },
	Sheet { name: "toast.css", css: include_str!("../styles/toast.css"), line: 760 },
	Sheet { name: "statusbar.css", css: include_str!("../styles/statusbar.css"), line: 770 },
	Sheet { name: "tree.css", css: include_str!("../styles/tree.css"), line: 800 },
	Sheet { name: "navigator.css", css: include_str!("../styles/navigator.css"), line: 900 },
	Sheet { name: "tooltip.css", css: include_str!("../styles/tooltip.css"), line: 1000 },
	Sheet { name: "dock.css", css: include_str!("../styles/dock.css"), line: 1100 },
	Sheet { name: "highlight.css", css: include_str!("../styles/highlight.css"), line: 1200 },
	Sheet { name: "markdown.css", css: include_str!("../styles/markdown.css"), line: 1300 },
	Sheet { name: "prefs.css", css: include_str!("../styles/prefs.css"), line: 1400 },
	Sheet { name: "browser.css", css: include_str!("../styles/browser.css"), line: 1500 },
	Sheet { name: "grid.css", css: include_str!("../styles/grid.css"), line: 1600 },
	Sheet { name: "controls.css", css: include_str!("../styles/controls.css"), line: 1700 },
	Sheet { name: "dialog.css", css: include_str!("../styles/dialog.css"), line: 1850 },
	Sheet { name: "split.css", css: include_str!("../styles/split.css"), line: 1950 },
];

/// Adds `sheets` to `ui`, each rule ordered by its `@source` line.
///
/// # Panics
/// In debug builds, if a sheet has parse errors (the crates' parse tests
/// catch them first).
pub fn add_sheets<A: 'static>(ui: &mut stencil_ui::Ui<A>, sheets: &[Sheet]) {
	let _span = tracing::debug_span!("add_sheets", count = sheets.len()).entered();
	for sheet in sheets {
		let errors = ui.add_sheet(sheet.name, sheet.css, sheet.line_offset());
		if !errors.is_empty() {
			tracing::warn!(sheet = sheet.name, count = errors.len(), "stylesheet has parse errors");
		}
		debug_assert!(errors.is_empty(), "stylesheet {} has errors: {errors:?}", sheet.name);
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::css::parse_stylesheet;

	use super::SHEETS;

	#[test]
	fn every_sheet_parses() {
		for sheet in SHEETS {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name, sheet.line_offset());
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}

	#[test]
	fn rule_order_is_index_html_line() {
		let sidebar = SHEETS
			.iter()
			.find(|s| s.name == "sidebar.css")
			.expect("sidebar sheet");
		let (parsed, _) = parse_stylesheet(sidebar.css, sidebar.name, sidebar.line_offset());
		assert_eq!(parsed.rules[0].order, 154);
	}
}
