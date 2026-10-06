//! Style "pure": sindresorhus/pure as powerlevel10k's configuration wizard
//! draws it (config/p10k-pure.zsh, "Original" colors, no time):
//! `~/work/stencil/crates/termview main* ⇡ 5s`, then `❯`.
//!
//! Deviation from the wizard's config: `virtualenv` sits at the end of the bar
//! instead of before `❯`, since the input line holds only the prompt
//! character.
//
//! Derived from powerlevel10k (MIT license; © 2009-2014 Robby Russell and
//! contributors, © 2014-2017 Ben Hilburn, © 2019 Roman Perepelitsa and
//! contributors), config/p10k-pure.zsh.

use super::{HookCx, Look, Style};

/// The configuration.
pub(super) static STYLE: Style = Style {
	look:   Look::Styled,
	left:   &["context", "dir", "vcs", "command_execution_time", "virtualenv"],
	right:  &[],
	line2:  &["prompt_char"],
	params: &[
		("BACKGROUND", ""),
		("COMMAND_EXECUTION_TIME_FOREGROUND", "3"),
		("COMMAND_EXECUTION_TIME_FORMAT", "d h m s"),
		("COMMAND_EXECUTION_TIME_PRECISION", "0"),
		("COMMAND_EXECUTION_TIME_THRESHOLD", "5"),
		("CONTEXT_DEFAULT_CONTENT_EXPANSION", ""),
		("CONTEXT_ROOT_TEMPLATE", "%F{7}%n%f%F{242}@%m%f"),
		("CONTEXT_SUDO_CONTENT_EXPANSION", ""),
		("CONTEXT_TEMPLATE", "%F{242}%n@%m%f"),
		("DIR_FOREGROUND", "4"),
		("LEFT_LEFT_WHITESPACE", ""),
		("LEFT_RIGHT_WHITESPACE", ""),
		("LEFT_SEGMENT_SEPARATOR", ""),
		("LEFT_SUBSEGMENT_SEPARATOR", " "),
		("PROMPT_ADD_NEWLINE", "true"),
		("PROMPT_CHAR_ERROR_VICMD_CONTENT_EXPANSION", "❮"),
		("PROMPT_CHAR_ERROR_VICMD_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIINS_CONTENT_EXPANSION", "❯"),
		("PROMPT_CHAR_ERROR_VIINS_FOREGROUND", "1"),
		("PROMPT_CHAR_ERROR_VIVIS_CONTENT_EXPANSION", "❮"),
		("PROMPT_CHAR_ERROR_VIVIS_FOREGROUND", "1"),
		("PROMPT_CHAR_OK_VICMD_CONTENT_EXPANSION", "❮"),
		("PROMPT_CHAR_OK_VICMD_FOREGROUND", "5"),
		("PROMPT_CHAR_OK_VIINS_CONTENT_EXPANSION", "❯"),
		("PROMPT_CHAR_OK_VIINS_FOREGROUND", "5"),
		("PROMPT_CHAR_OK_VIVIS_CONTENT_EXPANSION", "❮"),
		("PROMPT_CHAR_OK_VIVIS_FOREGROUND", "5"),
		("PROMPT_CHAR_OVERWRITE_STATE", "false"),
		("RIGHT_LEFT_WHITESPACE", ""),
		("RIGHT_RIGHT_WHITESPACE", ""),
		("RIGHT_SEGMENT_SEPARATOR", ""),
		("RIGHT_SUBSEGMENT_SEPARATOR", " "),
		("TIME_FOREGROUND", "242"),
		("VCS_BRANCH_ICON", ""),
		("VCS_COMMIT_ICON", "@"),
		("VCS_COMMITS_AHEAD_MAX_NUM", "1"),
		("VCS_COMMITS_BEHIND_MAX_NUM", "1"),
		("VCS_DIRTY_ICON", "*"),
		("VCS_FOREGROUND", "242"),
		("VCS_GIT_HOOKS", "vcs-detect-changes git-untracked git-aheadbehind"),
		("VCS_INCOMING_CHANGES_ICON", ":⇣"),
		("VCS_INCOMING_CHANGESFORMAT_FOREGROUND", "6"),
		("VCS_LOADING_TEXT", ""),
		("VCS_OUTGOING_CHANGES_ICON", ":⇡"),
		("VCS_OUTGOING_CHANGESFORMAT_FOREGROUND", "6"),
		("VCS_STAGED_ICON", ""),
		("VCS_UNSTAGED_ICON", ""),
		("VCS_UNTRACKED_ICON", ""),
		("VIRTUALENV_FOREGROUND", "242"),
		("VIRTUALENV_LEFT_DELIMITER", ""),
		("VIRTUALENV_RIGHT_DELIMITER", ""),
		("VISUAL_IDENTIFIER_EXPANSION", ""),
	],
	hooks:  &[("VCS_CONTENT_EXPANSION", git_status)],
};

/// p10k's git status as pure shows it: no spaces, `⇣⇡` together, `:`
/// (the arrows' icons) as a space (`${${${P9K_CONTENT/⇣* :⇡/⇣⇡}// }//:/ }`).
fn git_status(cx: &HookCx<'_>) -> String {
	let mut s = cx.content.to_owned();
	if let Some(at) = s.find('⇣')
		&& let Some(end) = s.rfind(" :⇡").filter(|&e| e >= at + '⇣'.len_utf8())
	{
		s.replace_range(at..end + " :⇡".len(), "⇣⇡");
	}
	s.replace(' ', "").replace(':', " ")
}
