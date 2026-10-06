//! Style "spaceship": spaceship-prompt's defaults
//! (<https://spaceship-prompt.sh>, no configuration), drawn with powerlevel10k
//! parameters: `stencil/crates/termview on <branch icon> main [⇡!?] via ⬢
//! v22.11.0 took 2.3s ✦`, then `➜`.
//!
//! Sections, in Spaceship's order, all bold, each but the first after its
//! prefix (`in`, `at`, `on`, `via`, `took`): user (yellow; as root or over
//! SSH), dir (cyan, from the git repository's root, else at most three
//! components, a red lock when read-only), host (green, over SSH), git (branch
//! magenta, status red: `[⇡!?]` in Spaceship's order), node (`⬢`, green),
//! golang (`🐹`, cyan), rust (`🦀`, red), venv (blue), `exec_time` (yellow,
//! from 2s, tenths), jobs (`✦`, blue), then `➜`: green, red after a failure.
//!
//! Deviations: the jobs section sits at the end of the bar rather than before
//! `➜`; git status has no renamed (`»`) state; language sections show in
//! project trees.

use std::fmt::Write as _;

use super::{HookCx, Look, Style, git, prompt::escape};

/// The configuration.
pub(super) static STYLE: Style = Style {
	look:   Look::Styled,
	left:   &[
		"dir",
		"vcs",
		"node_version",
		"go_version",
		"rust_version",
		"virtualenv",
		"command_execution_time",
		"background_jobs",
	],
	right:  &[],
	line2:  &["prompt_char"],
	params: &[
		("BACKGROUND", ""),
		("BACKGROUND_JOBS_CONTENT_EXPANSION", "%B✦${P9K_CONTENT}"),
		("BACKGROUND_JOBS_FOREGROUND", "4"),
		("BACKGROUND_JOBS_VERBOSE", "true"),
		("BACKGROUND_JOBS_VERBOSE_ALWAYS", "false"),
		("COMMAND_EXECUTION_TIME_CONTENT_EXPANSION", "%f%Btook %b%B%3F${P9K_CONTENT}"),
		("COMMAND_EXECUTION_TIME_FOREGROUND", "3"),
		("COMMAND_EXECUTION_TIME_FORMAT", "d h m s"),
		("COMMAND_EXECUTION_TIME_PRECISION", "1"),
		("COMMAND_EXECUTION_TIME_THRESHOLD", "2"),
		("DIR_FOREGROUND", "6"),
		("GO_VERSION_CONTENT_EXPANSION", "%f%Bvia %b%B%6F🐹 v${P9K_CONTENT#v}"),
		("GO_VERSION_FOREGROUND", "6"),
		("ICON_PADDING", "none"),
		("LEFT_LEFT_WHITESPACE", ""),
		("LEFT_RIGHT_WHITESPACE", ""),
		("LEFT_SEGMENT_SEPARATOR", ""),
		("LEFT_SUBSEGMENT_SEPARATOR", " "),
		("MULTILINE_FIRST_PROMPT_PREFIX", ""),
		("MULTILINE_FIRST_PROMPT_SUFFIX", ""),
		("MULTILINE_LAST_PROMPT_PREFIX", ""),
		("MULTILINE_LAST_PROMPT_SUFFIX", ""),
		("NODE_VERSION_CONTENT_EXPANSION", "%f%Bvia %b%B%2F⬢ v${P9K_CONTENT#v}"),
		("NODE_VERSION_FOREGROUND", "2"),
		("PROMPT_ADD_NEWLINE", "true"),
		("PROMPT_CHAR_ERROR_VICMD_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_ERROR_VICMD_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIINS_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_ERROR_VIINS_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIOWR_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_ERROR_VIOWR_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIVIS_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_ERROR_VIVIS_FOREGROUND", "1"),
		("PROMPT_CHAR_OK_VICMD_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_OK_VICMD_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIINS_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_OK_VIINS_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIOWR_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_OK_VIOWR_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIVIS_CONTENT_EXPANSION", "%B➜"),
		("PROMPT_CHAR_OK_VIVIS_FOREGROUND", "2"),
		("PROMPT_CHAR_OVERWRITE_STATE", "false"),
		("RIGHT_LEFT_WHITESPACE", ""),
		("RIGHT_RIGHT_WHITESPACE", ""),
		("RIGHT_SEGMENT_SEPARATOR", ""),
		("RIGHT_SUBSEGMENT_SEPARATOR", " "),
		("RUST_VERSION_CONTENT_EXPANSION", "%f%Bvia %b%B%1F🦀 v${P9K_CONTENT#v}"),
		("RUST_VERSION_FOREGROUND", "1"),
		("VCS_COMMITS_AHEAD_MAX_NUM", "-1"),
		("VCS_COMMITS_BEHIND_MAX_NUM", "-1"),
		("VCS_DISABLE_GITSTATUS_FORMATTING", "true"),
		("VCS_FOREGROUND", "5"),
		("VCS_LOADING_TEXT", ""),
		("VCS_STAGED_MAX_NUM", "-1"),
		("VCS_UNSTAGED_MAX_NUM", "-1"),
		("VCS_UNTRACKED_MAX_NUM", "-1"),
		("VIRTUALENV_CONTENT_EXPANSION", "%f%Bvia %b%B%4F${P9K_CONTENT}"),
		("VIRTUALENV_FOREGROUND", "4"),
		("VIRTUALENV_LEFT_DELIMITER", ""),
		("VIRTUALENV_RIGHT_DELIMITER", ""),
		("VISUAL_IDENTIFIER_EXPANSION", ""),
	],
	hooks:  &[("DIR_CONTENT_EXPANSION", dir), ("VCS_CONTENT_EXPANSION", git_status)],
};

/// The user (as root or over SSH), the directory (from the repository's
/// root, else at most three components; a lock when read-only), the host
/// (over SSH).
fn dir(cx: &HookCx<'_>) -> String {
	let (c, d) = (&cx.facts.context, &cx.facts.dir);
	let mut text = String::new();
	if c.ssh || c.root {
		text += if c.root { "%B%1F" } else { "%B%3F" };
		text += "%n%b%f %Bin %b";
	}
	let sep = if d.sep.is_empty() { "/" } else { &d.sep };
	let repo = d.repo.and_then(|r| usize::try_from(r).ok());
	let p = match repo.and_then(|r| Some((r, d.parts.get(r..)?))) {
		Some((r, parts)) => {
			let p = parts.join(sep);
			escape(&if r == 0 && d.root == "/" {
				format!("/{p}")
			} else {
				p
			})
		},
		None => String::from("%3~"),
	};
	let _ = write!(text, "%B%6F{p}%b%f");
	if !d.writable {
		text += "%B%1F \u{e0a2}%b%f";
	}
	if c.ssh {
		text += " %Bat %b%B%2F%m%b%f";
	}
	text
}

/// `on <branch icon> main [⇡!?]`.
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
	let head = if v.branch.is_empty() {
		git::short(v, 7)
	} else {
		escape(&v.branch)
	};
	let mut res = format!("%f%Bon %b%B%5F\u{e0a0} {head}%b%f");
	let s = git::arrows(v).to_owned() + &git::changes(v);
	if !s.is_empty() {
		let _ = write!(res, "%B%1F [{s}]%b%f");
	}
	res
}
