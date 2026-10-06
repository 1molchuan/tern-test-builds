//! Git formatting the looks share: powerlevel10k's wizard formatter (lean,
//! classic, rainbow) and helpers for the presets' own formats.

use std::fmt::Write as _;

use super::{HookCx, prompt::escape};
use crate::prompt_bar::facts::Vcs;

/// The colors of the wizard's formatter, as prompt escapes.
pub(super) struct Palette {
	/// Punctuation (`#`, `@`, `:`).
	pub meta:       &'static str,
	/// The branch, tag, commit, counts.
	pub clean:      &'static str,
	/// `wip`, staged and unstaged counts.
	pub modified:   &'static str,
	/// The untracked count.
	pub untracked:  &'static str,
	/// The action and conflicted count.
	pub conflicted: &'static str,
}

/// The wizard's formatter's palette while git is still loading.
pub(super) const LOADING: Palette = Palette {
	meta:       "%244F",
	clean:      "%244F",
	modified:   "%244F",
	untracked:  "%244F",
	conflicted: "%244F",
};

/// The branch icon the wizard styles set (`POWERLEVEL9K_VCS_BRANCH_ICON`).
const BRANCH_ICON: &str = "\u{f126} ";
/// The untracked icon the wizard styles set
/// (`POWERLEVEL9K_VCS_UNTRACKED_ICON`).
const UNTRACKED_ICON: &str = "?";

/// The first `n` characters of HEAD's hash.
pub(super) fn short(v: &Vcs, n: usize) -> String {
	v.commit.chars().take(n).collect()
}

/// Nothing is known yet (zsh's first status is still loading).
pub(super) const fn unknown(v: &Vcs) -> bool {
	v.branch.is_empty() && v.commit.is_empty()
}

/// A name the wizard's formatter keeps under 33 characters: the first and
/// last 12 around `…`.
fn clip(name: &str) -> String {
	let n = name.chars().count();
	if n <= 32 {
		return escape(name);
	}
	let head: String = name.chars().take(12).collect();
	let tail: String = name.chars().skip(n - 12).collect();
	escape(&format!("{head}…{tail}"))
}

/// p10k's wizard git formatter (`my_git_formatter` in its configurations):
/// `main ⇣1⇡2 *1 merge ~1 +2 !3 ?4`, in palette `p`.
pub(super) fn wizard(cx: &HookCx<'_>, p: &Palette) -> String {
	if !cx.content.is_empty() {
		return cx.content.to_owned();
	}
	let Some(v) = &cx.facts.vcs else {
		return String::new();
	};
	let mut res = String::new();
	if !v.branch.is_empty() {
		let _ = write!(res, "{}{BRANCH_ICON}{}", p.clean, clip(&v.branch));
	}
	if !v.tag.is_empty() && v.branch.is_empty() {
		let _ = write!(res, "{}#{}{}", p.meta, p.clean, clip(&v.tag));
	}
	if v.branch.is_empty() && v.tag.is_empty() {
		let _ = write!(res, "{}@{}{}", p.meta, p.clean, short(v, 8));
	}
	if !v.remote.is_empty() && v.remote != v.branch {
		let _ = write!(res, "{}:{}{}", p.meta, p.clean, escape(&v.remote));
	}
	if v.wip {
		let _ = write!(res, " {}wip", p.modified);
	}
	if v.ahead > 0 || v.behind > 0 {
		if v.behind > 0 {
			let _ = write!(res, " {}⇣{}", p.clean, v.behind);
		}
		if v.ahead > 0 && v.behind == 0 {
			res.push(' ');
		}
		if v.ahead > 0 {
			let _ = write!(res, "{}⇡{}", p.clean, v.ahead);
		}
	}
	if v.push_behind > 0 {
		let _ = write!(res, " {}⇠{}", p.clean, v.push_behind);
	}
	if v.push_ahead > 0 && v.push_behind == 0 {
		res.push(' ');
	}
	if v.push_ahead > 0 {
		let _ = write!(res, "{}⇢{}", p.clean, v.push_ahead);
	}
	if v.stashes > 0 {
		let _ = write!(res, " {}*{}", p.clean, v.stashes);
	}
	if !v.action.is_empty() {
		let _ = write!(res, " {}{}", p.conflicted, v.action);
	}
	if v.conflicted > 0 {
		let _ = write!(res, " {}~{}", p.conflicted, v.conflicted);
	}
	if v.staged > 0 {
		let _ = write!(res, " {}+{}", p.modified, v.staged);
	}
	if v.unstaged > 0 {
		let _ = write!(res, " {}!{}", p.modified, v.unstaged);
	}
	if v.untracked > 0 {
		let _ = write!(res, " {}{UNTRACKED_ICON}{}", p.untracked, v.untracked);
	}
	res
}

/// Starship's and Spaceship's ahead/behind symbol: `⇕`, `⇡` or `⇣`.
pub(super) const fn arrows(v: &Vcs) -> &'static str {
	match (v.ahead > 0, v.behind > 0) {
		(true, true) => "⇕",
		(true, false) => "⇡",
		(false, true) => "⇣",
		(false, false) => "",
	}
}

/// Starship's and Spaceship's change symbols, in their order: conflicts
/// `=`, stashes `$`, deletions `✘`, other unstaged `!`, other staged `+`,
/// untracked `?`.
pub(super) fn changes(v: &Vcs) -> String {
	let mut s = String::new();
	if v.conflicted > 0 {
		s.push('=');
	}
	if v.stashes > 0 {
		s.push('$');
	}
	if v.staged_deleted + v.unstaged_deleted > 0 {
		s.push('✘');
	}
	if v.unstaged > v.unstaged_deleted {
		s.push('!');
	}
	if v.staged > v.staged_deleted {
		s.push('+');
	}
	if v.untracked > 0 {
		s.push('?');
	}
	s
}

/// The anaconda content the wizard styles set: the environment's name.
pub(super) fn conda(cx: &HookCx<'_>) -> String {
	escape(&cx.facts.conda)
}
