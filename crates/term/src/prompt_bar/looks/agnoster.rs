//! Style "agnoster": oh-my-zsh's agnoster theme with its defaults (dark
//! Solarized variant, no `DEFAULT_USER`), drawn with powerlevel10k
//! parameters. The theme is one line of powerline blocks ending in an arrow;
//! here the blocks make the bar and the input line holds one more arrow in
//! the directory's blue (red after a failure).
//!
//! Blocks, in the theme's order: status (black; `✘` red after a failure, `⚙`
//! cyan with background jobs), virtualenv (blue, `(name)`), context (black,
//! `user@host`, yellow as root), dir (blue, full path), git (green when clean,
//! yellow when dirty; the branch after the branch icon, or `↱` ahead, `↰`
//! behind, `⇅` both, `➦ hash` detached; `±` unstaged and `✚` staged changes;
//! `>M<` merge, `>R>` rebase, `<B>` bisect).

use std::fmt::Write as _;

use super::{HookCx, Look, Style, git, prompt::escape};

/// The configuration.
pub(super) static STYLE: Style = Style {
	look:   Look::Shaped,
	left:   &["status", "virtualenv", "context", "dir", "vcs"],
	right:  &[],
	line2:  &["prompt_char"],
	params: &[
		("CONTEXT_BACKGROUND", "0"),
		("CONTEXT_FOREGROUND", "default"),
		("CONTEXT_ROOT_TEMPLATE", "%3F%n@%m"),
		("CONTEXT_TEMPLATE", "%n@%m"),
		("DIR_BACKGROUND", "4"),
		("DIR_CONTENT_EXPANSION", "%~"),
		("DIR_FOREGROUND", "0"),
		("ICON_PADDING", "none"),
		("LEFT_LEFT_WHITESPACE", " "),
		("LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL", ""),
		("LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL", "\u{e0b0}"),
		("LEFT_RIGHT_WHITESPACE", " "),
		("LEFT_SEGMENT_SEPARATOR", "\u{e0b0}"),
		("LEFT_SUBSEGMENT_SEPARATOR", ""),
		("MULTILINE_FIRST_PROMPT_PREFIX", ""),
		("MULTILINE_FIRST_PROMPT_SUFFIX", ""),
		("MULTILINE_LAST_PROMPT_PREFIX", ""),
		("MULTILINE_LAST_PROMPT_SUFFIX", ""),
		("PROMPT_CHAR_BACKGROUND", ""),
		("PROMPT_CHAR_ERROR_VICMD_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_ERROR_VICMD_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIINS_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_ERROR_VIINS_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIOWR_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_ERROR_VIOWR_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIVIS_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_ERROR_VIVIS_FOREGROUND", "1"),
		("PROMPT_CHAR_LEFT_LEFT_WHITESPACE", ""),
		("PROMPT_CHAR_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL", ""),
		("PROMPT_CHAR_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL", ""),
		("PROMPT_CHAR_LEFT_RIGHT_WHITESPACE", ""),
		("PROMPT_CHAR_OK_VICMD_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_OK_VICMD_FOREGROUND", "4"),
		("PROMPT_CHAR_OK_VIINS_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_OK_VIINS_FOREGROUND", "4"),
		("PROMPT_CHAR_OK_VIOWR_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_OK_VIOWR_FOREGROUND", "4"),
		("PROMPT_CHAR_OK_VIVIS_CONTENT_EXPANSION", "\u{e0b0}"),
		("PROMPT_CHAR_OK_VIVIS_FOREGROUND", "4"),
		("PROMPT_CHAR_OVERWRITE_STATE", "false"),
		("RIGHT_LEFT_WHITESPACE", " "),
		("RIGHT_RIGHT_WHITESPACE", " "),
		("STATUS_BACKGROUND", "0"),
		("STATUS_ERROR", "true"),
		("STATUS_ERROR_FOREGROUND", "1"),
		("STATUS_EXTENDED_STATES", "false"),
		("STATUS_OK", "true"),
		("STATUS_OK_FOREGROUND", "6"),
		("VCS_CLEAN_BACKGROUND", "2"),
		("VCS_CONFLICTED_BACKGROUND", "3"),
		("VCS_DISABLE_GITSTATUS_FORMATTING", "true"),
		("VCS_FOREGROUND", "0"),
		("VCS_LOADING_BACKGROUND", "2"),
		("VCS_LOADING_TEXT", ""),
		("VCS_MODIFIED_BACKGROUND", "3"),
		("VCS_UNTRACKED_BACKGROUND", "3"),
		("VIRTUALENV_BACKGROUND", "4"),
		("VIRTUALENV_FOREGROUND", "0"),
		("VIRTUALENV_LEFT_DELIMITER", "("),
		("VIRTUALENV_RIGHT_DELIMITER", ")"),
		("VISUAL_IDENTIFIER_EXPANSION", ""),
	],
	hooks:  &[
		("STATUS_ERROR_CONTENT_EXPANSION", status_error),
		("STATUS_OK_CONTENT_EXPANSION", status_ok),
		("VCS_CONTENT_EXPANSION", git_status),
	],
};

/// The status block after success: `⚙` with background jobs.
fn status_ok(cx: &HookCx<'_>) -> String {
	String::from(if cx.facts.jobs > 0 { "⚙" } else { "" })
}

/// The status block after a failure: `✘`, then `⚙` with background jobs.
fn status_error(cx: &HookCx<'_>) -> String {
	String::from(if cx.facts.jobs > 0 {
		"✘ %6F⚙"
	} else {
		"✘"
	})
}

/// `<branch icon> main ±✚ >M<`: the branch after its ahead/behind symbol, or `➦
/// hash`; unstaged and staged changes; the operation in progress.
fn git_status(cx: &HookCx<'_>) -> String {
	if !cx.content.is_empty() {
		return cx.content.to_owned();
	}
	let Some(v) = &cx.facts.vcs else {
		return String::new();
	};
	if git::unknown(v) {
		return String::new();
	}
	let mut res = if v.branch.is_empty() {
		format!("➦ {}", git::short(v, 7))
	} else {
		let symbol = match (v.ahead > 0, v.behind > 0) {
			(true, true) => "⇅",
			(true, false) => "↱",
			(false, true) => "↰",
			(false, false) => "\u{e0a0}",
		};
		format!("{symbol} {}", escape(&v.branch))
	};
	let mut changes = String::new();
	if v.unstaged > 0 {
		changes.push('±');
	}
	if v.staged > 0 {
		changes.push('✚');
	}
	if !changes.is_empty() {
		let _ = write!(res, " {changes}");
	}
	let action = &v.action;
	if action.starts_with("bisect") {
		res += " <B>";
	} else if action.starts_with("merge") {
		res += " >M<";
	} else if action.starts_with("rebase") || action.starts_with("am") {
		res += " >R>";
	}
	res
}
