//! Words people type for a setting that its label and hint don't say, added to
//! what Settings search matches.

use std::borrow::Cow;

use crate::view::Tern;

/// Words people type for a setting that its label and hint don't say ("dark
/// mode" for Appearance), added to what Settings search matches. English: a
/// translated label keeps these.
pub(super) fn tag(app: &mut Tern) {
	let table = [
		(
			stencil_i18n::tr!("prefs.appearance.appearance"),
			"dark mode light mode night color scheme theme",
		),
		(stencil_i18n::tr!("prefs.appearance.markdown_colors"), "colorful heading code colors"),
		(stencil_i18n::tr!("prefs.files.wrap_code"), "word wrap soft wrap long lines"),
		(stencil_i18n::tr!("prefs.files.wrap_prose"), "word wrap soft wrap long lines"),
		(stencil_i18n::tr!("prefs.files.line_numbers"), "gutter"),
		(stencil_i18n::tr!("prefs.files.markdown_opens_as"), "preview rendered source"),
		(
			stencil_i18n::tr!("prefs.git.editor"),
			"external editor vscode visual studio code cursor sublime zed vim ide open in",
		),
		(stencil_i18n::tr!("prefs.agents.fold_work"), "tool calls work worked expand collapse steps"),
		(stencil_i18n::tr!("prefs.agents.fold_thinking"), "thoughts expand reasoning collapse"),
		(stencil_i18n::tr!("prefs.agents.thought_lines"), "thought lines thinking lines max lines"),
		(stencil_i18n::tr!("prefs.pages.show_hidden_files"), "dotfiles"),
		(stencil_i18n::tr!("prefs.pages.auto_save"), "autosave"),
		(stencil_i18n::tr!("core.update_view.update_automatically"), "auto update upgrade"),
	];
	for row in app.ui.query_all(".pf-row").unwrap_or_default() {
		let Some(q) = app
			.ui
			.attr(row, "data-q")
			.and_then(|v| v.text())
			.map(Cow::into_owned)
		else {
			continue;
		};
		for (label, words) in &table {
			let label = label.to_lowercase();
			if (q == label || q.starts_with(&format!("{label} "))) && !q.contains(words) {
				app.ui.set_attr(row, "data-q", format!("{q} {words}"));
				break;
			}
		}
	}
}
