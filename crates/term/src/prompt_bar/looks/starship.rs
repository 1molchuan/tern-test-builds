//! Style "starship": Starship's default prompt (<https://starship.rs>, no
//! starship.toml), drawn with powerlevel10k parameters:
//! `stencil/crates/termview on <branch icon> main [!?⇡] via <node icon>
//! v22.11.0 took 2s ✦`, then
//! `❯`.
//!
//! Modules, in Starship's order: username and hostname (as root or over SSH),
//! directory (bold cyan, from the git repository's root, at most three
//! components, 🔒 when read-only), git branch (bold purple, `HEAD (hash)` when
//! detached), git state (`(REBASING)`), git status (bold red: `=$✘!+?`, then
//! `⇡⇣⇕`), golang, nodejs, python (virtualenv), rust, command duration (from
//! 2s), jobs (`✦`), then `❯`: bold green, bold red after a failure, `❮` in vi
//! command mode.
//!
//! Deviations: the jobs module sits at the end of the bar rather than before
//! `❯`; python shows the virtualenv without the interpreter's version; git
//! status has no renamed (`»`) state; language modules show in project trees;
//! durations round to the second.

use std::fmt::Write as _;

use super::{HookCx, Look, Style, git, prompt::escape};

/// The configuration.
pub(super) static STYLE: Style = Style {
	look:   Look::Styled,
	left:   &[
		"dir",
		"vcs",
		"go_version",
		"node_version",
		"virtualenv",
		"rust_version",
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
		("COMMAND_EXECUTION_TIME_CONTENT_EXPANSION", "%ftook %B%3F${P9K_CONTENT// }"),
		("COMMAND_EXECUTION_TIME_FOREGROUND", "3"),
		("COMMAND_EXECUTION_TIME_FORMAT", "d h m s"),
		("COMMAND_EXECUTION_TIME_PRECISION", "0"),
		("COMMAND_EXECUTION_TIME_THRESHOLD", "2"),
		("DIR_FOREGROUND", "6"),
		("GO_VERSION_CONTENT_EXPANSION", "%fvia %B%6F🐹 v${P9K_CONTENT#v}"),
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
		("NODE_VERSION_CONTENT_EXPANSION", "%fvia %B%2F\u{e718} v${P9K_CONTENT#v}"),
		("NODE_VERSION_FOREGROUND", "2"),
		("PROMPT_ADD_NEWLINE", "true"),
		("PROMPT_CHAR_ERROR_VICMD_CONTENT_EXPANSION", "%B❮"),
		("PROMPT_CHAR_ERROR_VICMD_FOREGROUND", "2"),
		("PROMPT_CHAR_ERROR_VIINS_CONTENT_EXPANSION", "%B❯"),
		("PROMPT_CHAR_ERROR_VIINS_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIOWR_CONTENT_EXPANSION", "%B❯"),
		("PROMPT_CHAR_ERROR_VIOWR_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIVIS_CONTENT_EXPANSION", "%B❮"),
		("PROMPT_CHAR_ERROR_VIVIS_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VICMD_CONTENT_EXPANSION", "%B❮"),
		("PROMPT_CHAR_OK_VICMD_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIINS_CONTENT_EXPANSION", "%B❯"),
		("PROMPT_CHAR_OK_VIINS_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIOWR_CONTENT_EXPANSION", "%B❯"),
		("PROMPT_CHAR_OK_VIOWR_FOREGROUND", "2"),
		("PROMPT_CHAR_OK_VIVIS_CONTENT_EXPANSION", "%B❮"),
		("PROMPT_CHAR_OK_VIVIS_FOREGROUND", "2"),
		("PROMPT_CHAR_OVERWRITE_STATE", "false"),
		("RIGHT_LEFT_WHITESPACE", ""),
		("RIGHT_RIGHT_WHITESPACE", ""),
		("RIGHT_SEGMENT_SEPARATOR", ""),
		("RIGHT_SUBSEGMENT_SEPARATOR", " "),
		("RUST_VERSION_CONTENT_EXPANSION", "%fvia %B%1F🦀 v${P9K_CONTENT#v}"),
		("RUST_VERSION_FOREGROUND", "1"),
		("VCS_COMMITS_AHEAD_MAX_NUM", "-1"),
		("VCS_COMMITS_BEHIND_MAX_NUM", "-1"),
		("VCS_DISABLE_GITSTATUS_FORMATTING", "true"),
		("VCS_FOREGROUND", "5"),
		("VCS_LOADING_TEXT", ""),
		("VCS_STAGED_MAX_NUM", "-1"),
		("VCS_UNSTAGED_MAX_NUM", "-1"),
		("VCS_UNTRACKED_MAX_NUM", "-1"),
		("VIRTUALENV_CONTENT_EXPANSION", "%fvia %B%3F🐍 (${P9K_CONTENT})"),
		("VIRTUALENV_FOREGROUND", "3"),
		("VIRTUALENV_LEFT_DELIMITER", ""),
		("VIRTUALENV_RIGHT_DELIMITER", ""),
		("VISUAL_IDENTIFIER_EXPANSION", ""),
	],
	hooks:  &[("DIR_CONTENT_EXPANSION", dir), ("VCS_CONTENT_EXPANSION", git_status)],
};

/// Username and hostname (as root or over SSH), then the directory: from
/// the repository's root, at most three components, 🔒 when read-only.
fn dir(cx: &HookCx<'_>) -> String {
	let (c, d) = (&cx.facts.context, &cx.facts.dir);
	let mut text = String::new();
	if c.ssh || c.root {
		text += if c.root { "%B%1F" } else { "%B%3F" };
		text += "%n%b%f in ";
	}
	if c.ssh {
		text += "%B%2F🌐 %m%b%f in ";
	}
	let sep = if d.sep.is_empty() { "/" } else { &d.sep };
	let repo = d
		.repo
		.and_then(|r| usize::try_from(r).ok())
		.and_then(|r| d.parts.get(r..));
	let mut p = match repo {
		Some(parts) => parts.join(sep),
		None if d.root == "~" => std::iter::once("~")
			.chain(d.parts.iter().map(String::as_str))
			.collect::<Vec<_>>()
			.join(sep),
		None => format!("{}{}", d.root, d.parts.join(sep)),
	};
	let comps: Vec<&str> = p.split(sep).collect();
	if comps.len() > 3 {
		p = comps[comps.len() - 3..].join(sep);
	}
	let _ = write!(text, "%B%6F{}%b", escape(&p));
	if !d.writable {
		text += "%1F🔒";
	}
	text
}

/// `on <branch icon> main (REBASING) [!?⇡]`.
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
	let mut res = String::from("%fon %B%5F\u{e0a0} ");
	if v.branch.is_empty() {
		let _ = write!(res, "HEAD%b %B%2F({})%b", git::short(v, 7));
	} else {
		let _ = write!(res, "{}%b", escape(&v.branch));
	}
	if !v.action.is_empty() {
		let state = [
			("merge", "MERGING"),
			("rebase", "REBASING"),
			("cherry", "CHERRY-PICKING"),
			("revert", "REVERTING"),
			("bisect", "BISECTING"),
			("am", "AM"),
		]
		.iter()
		.find(|(prefix, _)| v.action.starts_with(prefix))
		.map_or_else(|| escape(&v.action.to_uppercase()), |(_, state)| (*state).to_owned());
		let _ = write!(res, " %f(%B%3F{state}%b%f)");
	}
	let s = git::changes(v) + git::arrows(v);
	if !s.is_empty() {
		let _ = write!(res, " %B%1F[{s}]%b");
	}
	res
}
