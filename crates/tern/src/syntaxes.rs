//! The user's own syntax highlighting: Sublime syntaxes dropped into
//! Tern's syntax folder ([`folder`]) highlight the languages they describe
//! in code, diffs and Markdown code blocks, beside the built-in ones.
//!
//! A `NAME.sublime-syntax` file lists the `file_extensions` it highlights
//! (compound ones too: `blade.php` beats `php` for `view.blade.php`) and
//! names its `scope`s (`keyword.control`, `string.quoted`, `comment.line`, …);
//! Tern colors them with the theme as it does the built-in grammars. One that
//! lists an extension or takes a name a built-in grammar has replaces it.
//! Tern reads the folder as it starts ([`install`]), so a change shows after
//! a restart.

use std::path::PathBuf;

/// Tern's syntax folder, or `None` without a suitable directory.
///
/// It is `syntaxes/` beside `settings.json`, or on iOS and Android
/// `<home>/Documents/Syntaxes` (the Files app's "On My iPhone › Tern
/// › Syntaxes", beside Themes and Plugins).
pub fn folder() -> Option<PathBuf> {
	if cfg!(any(target_os = "ios", target_os = "android")) {
		return stencil_sys::user::home().map(|home| home.join("Documents").join("Syntaxes"));
	}
	crate::settings::config_dir().map(|dir| dir.join("syntaxes"))
}

/// Makes the grammars of [`folder`] part of this process's highlighting; runs
/// before the first highlight, as Tern starts.
pub fn install() {
	if let Some(dir) = folder() {
		stencil_highlight::user_syntaxes(dir);
	}
}
