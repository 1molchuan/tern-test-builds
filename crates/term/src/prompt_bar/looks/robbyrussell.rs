//! Style "robbyrussell": oh-my-zsh's default theme, as powerlevel10k
//! reproduces it (config/p10k-robbyrussell.zsh). The theme is one line,
//! `➜  termview git:(main) ✗`; as a bar above an input line it splits where
//! state meets input: the bar holds the directory and git, the input line the
//! status arrow.
//!
//! Colors as in the theme: `➜` bold green/red, directory (last component)
//! bold cyan, `git:(` `)` bold blue, branch bold red, `✗` bold yellow when
//! dirty.
//
//! Derived from powerlevel10k (MIT license; © 2009-2014 Robby Russell and
//! contributors, © 2014-2017 Ben Hilburn, © 2019 Roman Perepelitsa and
//! contributors), config/p10k-robbyrussell.zsh.

use std::fmt::Write as _;

use super::{HookCx, Look, Style, git, prompt::escape};

/// The configuration.
pub(super) static STYLE: Style = Style {
	look:   Look::Styled,
	left:   &["dir", "vcs"],
	right:  &[],
	line2:  &["prompt_char"],
	params: &[
		("BACKGROUND", ""),
		("DIR_CONTENT_EXPANSION", "%B$P9K_CONTENT"),
		("DIR_FOREGROUND", "cyan"),
		("LEFT_LEFT_WHITESPACE", ""),
		("LEFT_RIGHT_WHITESPACE", ""),
		("LEFT_SEGMENT_SEPARATOR", ""),
		("LEFT_SUBSEGMENT_SEPARATOR", " "),
		("MULTILINE_FIRST_PROMPT_PREFIX", ""),
		("MULTILINE_FIRST_PROMPT_SUFFIX", ""),
		("MULTILINE_LAST_PROMPT_PREFIX", ""),
		("MULTILINE_LAST_PROMPT_SUFFIX", ""),
		("PROMPT_CHAR_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_ERROR_VICMD_FOREGROUND", "red"),
		("PROMPT_CHAR_ERROR_VIINS_FOREGROUND", "red"),
		("PROMPT_CHAR_ERROR_VIVIS_FOREGROUND", "red"),
		("PROMPT_CHAR_OK_VICMD_FOREGROUND", "green"),
		("PROMPT_CHAR_OK_VIINS_FOREGROUND", "green"),
		("PROMPT_CHAR_OK_VIVIS_FOREGROUND", "green"),
		("RIGHT_LEFT_WHITESPACE", ""),
		("RIGHT_RIGHT_WHITESPACE", ""),
		("RIGHT_SEGMENT_SEPARATOR", ""),
		("RIGHT_SUBSEGMENT_SEPARATOR", " "),
		("SHORTEN_STRATEGY", "truncate_to_last"),
		("VCS_DISABLE_GITSTATUS_FORMATTING", "true"),
		("VCS_LOADING_FOREGROUND", "246"),
		("VCS_LOADING_TEXT", ""),
		("VISUAL_IDENTIFIER_EXPANSION", ""),
	],
	hooks:  &[("VCS_CONTENT_EXPANSION", git_fresh), ("VCS_LOADING_CONTENT_EXPANSION", git_loading)],
};

/// `git:(main) ✗`, in the theme's colors when `fresh`, else plain.
fn git(cx: &HookCx<'_>, fresh: bool) -> String {
	if !cx.content.is_empty() {
		return cx.content.to_owned();
	}
	let Some(v) = &cx.facts.vcs else {
		return String::new();
	};
	if git::unknown(v) {
		return String::new();
	}
	let color = |code: &'static str| if fresh { code } else { "" };
	let head = if v.branch.is_empty() {
		git::short(v, 8)
	} else {
		escape(&v.branch)
	};
	let mut res = format!("{}git:({}{head}{})", color("%B%4F"), color("%1F"), color("%4F"));
	if v.conflicted > 0 || v.staged > 0 || v.unstaged > 0 || v.untracked > 0 {
		let _ = write!(res, " {}✗", color("%3F"));
	}
	res
}

/// [`git`] for fresh state.
fn git_fresh(cx: &HookCx<'_>) -> String {
	git(cx, true)
}

/// [`git`] while git loads.
fn git_loading(cx: &HookCx<'_>) -> String {
	git(cx, false)
}
