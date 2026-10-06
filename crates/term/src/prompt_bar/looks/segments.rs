//! The elements the presets draw, ported from zsh's native prompt
//! (`_npp_seg_<element>`, themselves ports of p10k's `prompt_<element>`),
//! reading the bar's facts instead of the shell's state. Only the parts of
//! each element the presets' parameters reach are here.

use super::{
	icons,
	p10k::{COLOR1, COLOR2, Engine, Mode, Native, tcolor},
	prompt::{self, escape},
};
use crate::prompt_bar::{Span, Tone};

/// A native span.
fn span(text: impl Into<String>, style: &str) -> Span {
	Span { text: text.into(), style: style.to_owned() }
}

/// zsh's `$signals` on the BSDs and macOS, from `EXIT` (0).
const BSD_SIGNALS: [&str; 34] = [
	"EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "EMT", "FPE", "KILL", "BUS", "SEGV", "SYS",
	"PIPE", "ALRM", "TERM", "URG", "STOP", "TSTP", "CONT", "CHLD", "TTIN", "TTOU", "IO", "XCPU",
	"XFSZ", "VTALRM", "PROF", "WINCH", "INFO", "USR1", "USR2", "ZERR", "DEBUG",
];

/// zsh's `$signals` on Linux.
const LINUX_SIGNALS: [&str; 34] = [
	"EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV",
	"USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG",
	"XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "POLL", "PWR", "SYS", "ZERR", "DEBUG",
];

/// A git state's default background (zsh's `_npp_vcs_bg`).
fn vcs_bg(state: &str) -> &'static str {
	match state {
		"MODIFIED" | "CONFLICTED" => "3",
		"LOADING" => "8",
		_ => "2",
	}
}

/// A git state's native tone (zsh's `_npp_vcs_tone`).
fn vcs_tone(state: &str) -> Tone {
	match state {
		"MODIFIED" => Tone::Warning,
		"UNTRACKED" => Tone::Info,
		"LOADING" => Tone::Pending,
		"CONFLICTED" => Tone::Error,
		_ => Tone::Success,
	}
}

/// A part of the directory, as the dir segment shortens it.
enum Part {
	/// Shown whole.
	Whole(String),
	/// An anchor: shown whole, in the anchor style.
	Anchor(String),
	/// Shortened to this unique prefix.
	Short(String),
}

/// The `/`-free last component of a path.
fn basename(path: &str) -> &str {
	let path = path.trim_end_matches(['/', '\\']);
	path.rsplit(['/', '\\']).next().unwrap_or(path)
}

impl Engine<'_> {
	pub(super) fn os_icon(&mut self) {
		let icon = self.icon("os_icon", "", icons::os(&self.facts.os), "");
		self.segment("", "black", "white", "", &icon, Native::None);
	}

	pub(super) fn dir(&mut self) {
		let dir = &self.facts.dir;
		let path = self.path.clone();
		let (mut state, icon) = match dir.root.as_str() {
			"/" if path.get(1).is_some_and(|p| p == "etc") => ("ETC", "ETC_ICON"),
			"~" if path.len() == 1 => ("HOME", "HOME_ICON"),
			"~" => ("HOME_SUBFOLDER", "HOME_SUB_ICON"),
			_ => ("DEFAULT", "FOLDER_ICON"),
		};
		let mut icon = format!("\x01{}", self.icon("dir", state, icon, ""));
		let show_writable = matches!(self.global("DIR_SHOW_WRITABLE"), Some("true" | "v2" | "v3"));
		let locked = show_writable && !dir.writable;
		let owned_state;
		if locked {
			owned_state = if self.global("DIR_SHOW_WRITABLE") == Some("true") {
				String::from("NOT_WRITABLE")
			} else {
				format!("{state}_NOT_WRITABLE")
			};
			state = &owned_state;
			icon = String::from("LOCK_ICON");
		}
		let (parts, delim, unique) = self.dir_parts(&path);
		let (mut content, mut native) = self.dir_emit(state, &parts, &delim, 0, locked);
		if unique
			&& let Some(max) = self
				.global("DIR_MAX_LENGTH")
				.and_then(|m| m.parse::<usize>().ok())
		{
			let len = prompt::width(&content, &self.env());
			if max > 0 && len > max {
				(content, native) = self.dir_emit(state, &parts, &delim, len - max, locked);
			}
		}
		self.segment(state, "blue", COLOR1, &icon, &content, Native::Spans(None, native));
	}

	/// The directory's parts after the shortening strategy, each with the
	/// unique prefix `truncate_to_unique` may shorten it to and the columns
	/// that saves; the delimiter; whether the path shortens to fit
	/// `DIR_MAX_LENGTH`.
	#[expect(clippy::type_complexity, reason = "one private caller")]
	fn dir_parts(&self, path: &[String]) -> (Vec<(Part, Option<(String, usize)>)>, String, bool) {
		let dir = &self.facts.dir;
		let len_param = |default: usize| {
			self
				.global("SHORTEN_DIR_LENGTH")
				.and_then(|v| v.parse::<isize>().ok())
				.map_or(default, |n| {
					usize::try_from(n)
						.ok()
						.filter(|&n| n > 0)
						.unwrap_or(default)
				})
		};
		match self.global("SHORTEN_STRATEGY") {
			Some("truncate_to_unique") => {
				let delim = self.global("SHORTEN_DELIMITER").unwrap_or("*").to_owned();
				let d = prompt::text_width(&delim);
				let keep = self
					.global("SHORTEN_DIR_LENGTH")
					.and_then(|v| v.parse::<isize>().ok())
					.map_or(1, |n| usize::try_from(n).unwrap_or(1));
				let first = if path[0].is_empty() { 2 } else { 1 };
				let shortenable = first..path.len().saturating_sub(keep);
				let parts = path
					.iter()
					.enumerate()
					.map(|(i, part)| {
						let fact = i.wrapping_sub(1);
						let anchor = (i + 1 == first && !part.is_empty())
							|| (i >= first && !shortenable.contains(&i))
							|| (shortenable.contains(&i) && dir.anchors.contains(&fact));
						if anchor {
							return (Part::Anchor(part.clone()), None);
						}
						let short = shortenable
							.contains(&i)
							.then(|| dir.short.get(fact))
							.flatten()
							.and_then(|short| {
								let rest = part.strip_prefix(short.as_str())?;
								let saved = prompt::text_width(rest).checked_sub(d)?;
								(saved > 0).then(|| (short.clone(), saved))
							});
						(Part::Whole(part.clone()), short)
					})
					.collect();
				(parts, delim, true)
			},
			Some("truncate_to_last") => {
				let keep = len_param(1);
				let mut path = path.to_vec();
				if path.len() > keep + 1 || (!path[0].is_empty() && path.len() > keep) {
					path.drain(..path.len() - keep);
				}
				(path.into_iter().map(|p| (Part::Whole(p), None)).collect(), String::new(), false)
			},
			_ => (
				path
					.iter()
					.map(|p| (Part::Whole(p.clone()), None))
					.collect(),
				String::new(),
				false,
			),
		}
	}

	/// The dir segment's content and native spans, shortening unique-prefix
	/// parts from the left until `over` columns are saved (zsh's
	/// `_npp_dir_emit`).
	fn dir_emit(
		&self,
		state: &str,
		parts: &[(Part, Option<(String, usize)>)],
		delim: &str,
		over: usize,
		locked: bool,
	) -> (String, Vec<Span>) {
		let bg = self.color("dir", state, "BACKGROUND", "blue");
		let fg = self.color("dir", state, "FOREGROUND", COLOR1);
		let style = format!("%b{}{}", super::p10k::k(&bg), super::p10k::f(&fg));
		let n = parts.len();
		let mut native: Vec<Span> = Vec::new();
		let mut saved = 0;
		let mut shown: Vec<Part> = Vec::with_capacity(n);
		for (i, (part, short)) in parts.iter().enumerate() {
			let (Part::Whole(text) | Part::Anchor(text) | Part::Short(text)) = part;
			let kind = if matches!(part, Part::Anchor(_)) || i + 1 == n {
				"anchor"
			} else {
				"path"
			};
			let mut text = text.clone();
			if i + 1 < n {
				text.push('/');
			}
			match native.last_mut() {
				Some(last) if last.style == kind => last.text.push_str(&text),
				_ if !text.is_empty() => native.push(span(text, kind)),
				_ => {},
			}
			match short {
				Some((prefix, s)) if saved < over => {
					saved += s;
					shown.push(Part::Short(prefix.clone()));
				},
				_ => shown.push(match part {
					Part::Anchor(t) => Part::Anchor(t.clone()),
					Part::Whole(t) | Part::Short(t) => Part::Whole(t.clone()),
				}),
			}
		}
		if locked {
			native.push(span("", "lock"));
		}
		let mut anchor_style = String::new();
		if self.param("dir", state, "ANCHOR_BOLD") == Some("true") {
			anchor_style.push_str("%B");
		}
		if self.global("DIR_ANCHOR_FOREGROUND").is_some() {
			anchor_style.push_str(&super::p10k::f(&self.color("dir", state, "ANCHOR_FOREGROUND", "")));
		}
		let mut delim = escape(delim);
		let shortened = self
			.global("DIR_SHORTENED_FOREGROUND")
			.map(|_| super::p10k::f(&self.color("dir", state, "SHORTENED_FOREGROUND", "")));
		if delim.contains('%') {
			delim.push_str(&style);
			if let Some(s) = &shortened {
				delim.push_str(s);
			}
		}
		let shown: Vec<String> = shown
			.iter()
			.map(|part| match part {
				Part::Whole(t) => escape(t),
				Part::Anchor(t) if anchor_style.is_empty() => escape(t),
				Part::Anchor(t) => format!("{anchor_style}{}{style}", escape(t)),
				Part::Short(t) => match &shortened {
					Some(s) => format!("{s}{}{delim}{style}", escape(t)),
					None => format!("{}{delim}", escape(t)),
				},
			})
			.collect();
		let mut sep = self
			.param("dir", state, "PATH_SEPARATOR")
			.unwrap_or_else(|| self.sep())
			.to_owned();
		if sep.contains('%') {
			sep.push_str(&style);
		}
		(shown.join(&sep), native)
	}

	pub(super) fn vcs(&mut self) {
		let Some(v) = &self.facts.vcs else { return };
		if v.unknown() {
			let text = self.str_or("VCS_LOADING_TEXT", "loading");
			self.segment(
				"LOADING",
				"8",
				COLOR1,
				"VCS_LOADING_ICON",
				text,
				Native::Plain(Some(Tone::Pending)),
			);
			return;
		}
		let mut state = if v.loading { "LOADING" } else { "" };
		let mut spans = Vec::new();
		if !v.branch.is_empty() {
			spans.push(span(&v.branch, "branch"));
		} else if !v.tag.is_empty() {
			spans.push(span(&v.tag, "tag"));
		} else {
			spans.push(span(v.commit.chars().take(8).collect::<String>(), "commit"));
		}
		for (n, kind) in [(v.behind, "behind"), (v.ahead, "ahead"), (v.stashes, "stash")] {
			if n > 0 {
				spans.push(span(n.to_string(), kind));
			}
		}
		if !v.action.is_empty() {
			spans.push(span(&v.action, "action"));
		}
		for (n, kind) in [
			(v.conflicted, "conflicted"),
			(v.staged, "staged"),
			(v.unstaged, "modified"),
			(v.untracked, "untracked"),
		] {
			if n > 0 {
				spans.push(span(n.to_string(), kind));
			}
		}
		let conflicted_state = self.global("VCS_CONFLICTED_STATE") == Some("true");
		let detect = |untracked: bool| {
			if v.conflicted > 0 && conflicted_state {
				"CONFLICTED"
			} else if v.staged > 0 || v.unstaged > 0 {
				"MODIFIED"
			} else if untracked {
				"UNTRACKED"
			} else {
				""
			}
		};
		let remote_icon = icons::remote(&v.remote_url);
		if self.global("VCS_DISABLE_GITSTATUS_FORMATTING") == Some("true") {
			if state.is_empty() {
				state = detect(v.untracked > 0);
			}
			if state.is_empty() {
				state = "CLEAN";
			}
			let native = Native::Spans(Some(vcs_tone(state)), spans);
			self.segment(state, vcs_bg(state), COLOR1, remote_icon, "", native);
			return;
		}
		// p10k's own formatting (the style's hooks pick what it shows).
		let hooks = self.global("VCS_GIT_HOOKS").unwrap_or(
			"vcs-detect-changes git-untracked git-aheadbehind git-stash git-remotebranch git-tagname",
		);
		let hook = |name: &str| hooks.split(' ').any(|h| h == name);
		let max = |name: &str| self.global(name).and_then(|m| m.parse::<i64>().ok());
		let has_untracked = v.untracked > 0 && hook("git-untracked");
		let (mut ahead, mut behind) = if hook("git-aheadbehind") {
			(i64::from(v.ahead), i64::from(v.behind))
		} else {
			(0, 0)
		};
		let ahead_max = max("VCS_COMMITS_AHEAD_MAX_NUM").unwrap_or(-1);
		let behind_max = max("VCS_COMMITS_BEHIND_MAX_NUM").unwrap_or(-1);
		if ahead_max >= 0 && ahead > ahead_max {
			ahead = ahead_max;
		}
		if behind_max >= 0 && behind > behind_max {
			behind = behind_max;
		}
		let stashes = if hook("git-stash") { v.stashes } else { 0 };
		let remote = if hook("git-remotebranch") {
			v.remote.as_str()
		} else {
			""
		};
		let tag = if hook("git-tagname") {
			v.tag.as_str()
		} else {
			""
		};
		let icon = if hook("vcs-detect-changes") {
			if state.is_empty() {
				state = detect(has_untracked);
			}
			remote_icon
		} else {
			""
		};
		if state.is_empty() {
			state = "CLEAN";
		}
		let mut content = String::new();
		let mut fmt = |part: &str, text: &str| {
			content.push_str(&self.vcs_style(state, part));
			content.push_str(text);
		};
		let changeset = self.global("SHOW_CHANGESET") == Some("true") || v.branch.is_empty();
		let ws = if changeset { " " } else { "" };
		if changeset {
			let hash_len = max("CHANGESET_HASH_LENGTH").map_or(8, |n| usize::try_from(n).unwrap_or(0));
			let hash: String = v.commit.chars().take(hash_len).collect();
			let hash = if hash.is_empty() { "HEAD" } else { &hash };
			fmt("COMMIT", &format!("{}{hash}", self.icon("vcs", state, "VCS_COMMIT_ICON", "")));
		}
		if !v.branch.is_empty() {
			let icon = self.icon("vcs", state, "VCS_BRANCH_ICON", "");
			fmt("BRANCH", &format!("{ws}{icon}{}", escape(&v.branch)));
		}
		if !tag.is_empty() {
			fmt("TAG", &format!(" {}{}", self.icon("vcs", state, "VCS_TAG_ICON", ""), escape(tag)));
		}
		if v.action.is_empty() {
			if !remote.is_empty() && v.branch != remote {
				let icon = self.icon("vcs", state, "VCS_REMOTE_BRANCH_ICON", "");
				fmt("REMOTE_BRANCH", &format!(" {icon}{}", escape(remote)));
			}
			if v.staged > 0 || v.unstaged > 0 || has_untracked {
				fmt("DIRTY", &self.icon("vcs", state, "VCS_DIRTY_ICON", ""));
				for (has, n, part, name) in [
					(v.staged > 0, v.staged, "STAGED", "VCS_STAGED_MAX_NUM"),
					(v.unstaged > 0, v.unstaged, "UNSTAGED", "VCS_UNSTAGED_MAX_NUM"),
					(has_untracked, v.untracked, "UNTRACKED", "VCS_UNTRACKED_MAX_NUM"),
				] {
					if has {
						let mut text =
							format!(" {}", self.icon("vcs", state, &format!("VCS_{part}_ICON"), ""));
						if max(name).unwrap_or(1) != 1 {
							text.push_str(&n.to_string());
						}
						fmt(part, &text);
					}
				}
			}
			for (n, n_max, part) in
				[(behind, behind_max, "INCOMING_CHANGES"), (ahead, ahead_max, "OUTGOING_CHANGES")]
			{
				if n > 0 {
					let mut text =
						format!(" {}", self.icon("vcs", state, &format!("VCS_{part}_ICON"), ""));
					if n_max != 1 {
						text.push_str(&n.to_string());
					}
					fmt(part, &text);
				}
			}
			if stashes > 0 {
				fmt("STASH", &format!(" {}{stashes}", self.icon("vcs", state, "VCS_STASH_ICON", "")));
			}
		} else {
			fmt("ACTION", &format!(" | {}", escape(&v.action)));
		}
		let native = Native::Spans(Some(vcs_tone(state)), spans);
		self.segment(state, vcs_bg(state), COLOR1, icon, &content, native);
	}

	/// The style of a part of p10k's git status (zsh's `_npp_vcs_style`).
	fn vcs_style(&self, state: &str, part: &str) -> String {
		let bg = self.color("vcs", state, "BACKGROUND", vcs_bg(state));
		let fg = self
			.global(&format!("VCS_{state}_{part}FORMAT_FOREGROUND"))
			.or_else(|| self.global(&format!("VCS_{part}FORMAT_FOREGROUND")))
			.map_or_else(|| self.color("vcs", state, "FOREGROUND", COLOR1), tcolor);
		format!("%b{}{}", super::p10k::k(&bg), super::p10k::f(&fg))
	}

	pub(super) fn prompt_char(&mut self) {
		let (ok, fg) = if self.status == 0 {
			("OK", "76")
		} else {
			("ERROR", "196")
		};
		let ch = match self.mode {
			Mode::Cmd => "❮",
			Mode::Vis => "Ⅴ",
			Mode::Owr => "▶",
			Mode::Ins => "❯",
		};
		let state = format!("{ok}_{}", self.mode.name());
		self.segment(&state, COLOR1, fg, "", ch, Native::None);
	}

	pub(super) fn vi_mode(&mut self) {
		let ins = self.str_or("VI_INSERT_MODE_STRING", "INSERT");
		let cmd = self.str_or("VI_COMMAND_MODE_STRING", "NORMAL");
		let (state, fg, text) = match self.mode {
			Mode::Vis => match self.global("VI_VISUAL_MODE_STRING") {
				Some(vis) => ("VISUAL", "white", vis),
				None => ("NORMAL", "white", cmd),
			},
			Mode::Cmd => ("NORMAL", "white", cmd),
			Mode::Owr => match self.global("VI_OVERWRITE_MODE_STRING") {
				Some(owr) => ("OVERWRITE", "blue", owr),
				None if !ins.is_empty() => ("INSERT", "blue", ins),
				None => return,
			},
			Mode::Ins if !ins.is_empty() => ("INSERT", "blue", ins),
			Mode::Ins => return,
		};
		self.segment(state, COLOR1, fg, "", text, Native::Spans(None, vec![span(text, "strong")]));
	}

	pub(super) fn status_segment(&mut self) {
		let failed = self.status != 0;
		let mut state = String::from(if failed { "ERROR" } else { "OK" });
		if self.global("STATUS_EXTENDED_STATES") == Some("true") {
			if failed {
				if self.pipestatus.len() > 1 {
					state.push_str("_PIPE");
				} else if self.status > 128 {
					state.push_str("_SIGNAL");
				}
			} else if self.pipestatus.iter().any(|&s| s != 0) {
				state.push_str("_PIPE");
			}
		}
		if !self.bool_or(&format!("STATUS_{state}"), true) {
			return;
		}
		let mut text = if self.bool_or("STATUS_SHOW_PIPESTATUS", true) {
			let codes: Vec<String> = self.pipestatus.iter().map(|&c| self.exit_text(c)).collect();
			codes.join("|")
		} else {
			self.exit_text(self.status)
		};
		let verbose = self.bool_or("STATUS_VERBOSE", true);
		if failed {
			if !self.bool_or("STATUS_CROSS", false) && verbose {
				let native = Native::Spans(Some(Tone::Error), vec![span(&text, "num")]);
				self.segment(&state, "red", "yellow1", "CARRIAGE_RETURN_ICON", &text, native);
			} else {
				self.segment(&state, COLOR1, "red", "FAIL_ICON", "", Native::Plain(Some(Tone::Error)));
			}
		} else if verbose || self.bool_or("STATUS_OK_IN_NON_VERBOSE", false) {
			if state == "OK" {
				text.clear();
			}
			self.segment(
				&state,
				COLOR1,
				"green",
				"OK_ICON",
				&text,
				Native::Plain(Some(Tone::Success)),
			);
		}
	}

	/// An exit code as p10k's status segment shows it: a signal's name for
	/// a death by signal.
	fn exit_text(&self, code: i64) -> String {
		let signals: &[&str] = match self.facts.os.as_str() {
			"windows" => &[],
			"macos" | "freebsd" | "openbsd" | "netbsd" | "dragonfly" => &BSD_SIGNALS,
			_ => &LINUX_SIGNALS,
		};
		let n = code - 128;
		let Some(name) = usize::try_from(n)
			.ok()
			.filter(|&n| n >= 1)
			.and_then(|n| signals.get(n))
		else {
			return code.to_string();
		};
		if self.bool_or("STATUS_HIDE_SIGNAME", false) {
			code.to_string()
		} else if self.bool_or("STATUS_VERBOSE_SIGNAME", true) {
			format!("SIG{name}({n})")
		} else {
			(*name).to_owned()
		}
	}

	pub(super) fn command_execution_time(&mut self) {
		let Some(d) = self.facts.duration else { return };
		let threshold = self
			.global("COMMAND_EXECUTION_TIME_THRESHOLD")
			.and_then(|t| t.parse::<f64>().ok())
			.unwrap_or(3.0);
		if d < threshold {
			return;
		}
		let precision = self
			.global("COMMAND_EXECUTION_TIME_PRECISION")
			.and_then(|p| p.parse::<usize>().ok())
			.unwrap_or(2);
		#[expect(clippy::cast_possible_truncation, reason = "zsh's integer conversion")]
		let text = if d < 60.0 {
			if precision == 0 {
				format!("{}s", (d + 0.5) as i64)
			} else {
				format!("{d:.precision$}s")
			}
		} else {
			let d = (d + 0.5) as i64;
			if self.str_or("COMMAND_EXECUTION_TIME_FORMAT", "H:M:S") == "H:M:S" {
				let mut text = format!("{:02}", d % 60);
				if d >= 60 {
					text = format!("{:02}:{text}", d / 60 % 60);
					if d >= 36000 {
						text = format!("{}:{text}", d / 3600);
					} else if d >= 3600 {
						text = format!("0{}:{text}", d / 3600);
					}
				}
				text
			} else {
				let mut text = format!("{}s", d % 60);
				if d >= 60 {
					text = format!("{}m {text}", d / 60 % 60);
					if d >= 3600 {
						text = format!("{}h {text}", d / 3600 % 24);
						if d >= 86400 {
							text = format!("{}d {text}", d / 86400);
						}
					}
				}
				text
			}
		};
		let native = Native::Spans(None, vec![span(&text, "num")]);
		self.segment("", "red", "yellow1", "EXECUTION_TIME_ICON", &text, native);
	}

	pub(super) fn background_jobs(&mut self) {
		let jobs = self.facts.jobs;
		if jobs == 0 {
			return;
		}
		let verbose = self.global("BACKGROUND_JOBS_VERBOSE") != Some("false")
			&& (self.global("BACKGROUND_JOBS_VERBOSE_ALWAYS") == Some("true") || jobs != 1);
		let tone = Some(Tone::Info);
		if verbose {
			let text = jobs.to_string();
			let native = Native::Spans(tone, vec![span(&text, "num")]);
			self.segment("", COLOR1, "cyan", "BACKGROUND_JOBS_ICON", &text, native);
		} else {
			self.segment("", COLOR1, "cyan", "BACKGROUND_JOBS_ICON", "", Native::Plain(tone));
		}
	}

	pub(super) fn direnv(&mut self) {
		if self.facts.direnv {
			self.segment("", COLOR1, "yellow", "DIRENV_ICON", "", Native::Plain(None));
		}
	}

	pub(super) fn virtualenv(&mut self) {
		if self.facts.venv.is_empty() {
			return;
		}
		// zsh read the venv's `pyvenv.cfg` prompt first; the facts carry the
		// path, so the name is its last component (p10k's generic names never
		// matched in zsh's port, so neither do they here).
		let name = basename(&self.facts.venv).to_owned();
		let ld = self.str_or("VIRTUALENV_LEFT_DELIMITER", "(");
		let rd = self.str_or("VIRTUALENV_RIGHT_DELIMITER", ")");
		let msg = format!("{ld}{}{rd}", escape(&name));
		self.segment(
			"",
			"blue",
			COLOR1,
			"PYTHON_ICON",
			&msg,
			Native::Spans(None, vec![span(name, "")]),
		);
	}

	pub(super) fn anaconda(&mut self) {
		if self.facts.conda.is_empty() {
			return;
		}
		let ld = self.str_or("ANACONDA_LEFT_DELIMITER", "(");
		let rd = self.str_or("ANACONDA_RIGHT_DELIMITER", ")");
		let msg = format!("{ld}{}{rd}", escape(&self.facts.conda));
		self.segment("", "blue", COLOR1, "PYTHON_ICON", &msg, Native::Plain(None));
	}

	/// A tool version segment.
	fn version(&mut self, version: &str, bg: &str, fg: &str, icon: &str) {
		if !version.is_empty() {
			let native = Native::Spans(None, vec![span(version, "")]);
			self.segment("", bg, fg, icon, &escape(version), native);
		}
	}

	pub(super) fn rust_version(&mut self) {
		self.version(&self.facts.rust, "darkorange", COLOR1, "RUST_ICON");
	}

	pub(super) fn go_version(&mut self) {
		self.version(&self.facts.go, "green", "grey93", "GO_ICON");
	}

	pub(super) fn node_version(&mut self) {
		self.version(&self.facts.node, "green", "white", "NODE_ICON");
	}

	pub(super) fn context(&mut self) {
		let c = &self.facts.context;
		let (state, tone) = match (c.root, c.ssh, c.sudo) {
			(true, ..) => ("ROOT", Some(Tone::Warning)),
			(false, true, true) => ("REMOTE_SUDO", Some(Tone::Info)),
			(false, true, false) => ("REMOTE", Some(Tone::Info)),
			(false, false, true) => ("SUDO", None),
			(false, false, false) => ("DEFAULT", None),
		};
		let text = self
			.global(&format!("CONTEXT_{state}_TEMPLATE"))
			.unwrap_or_else(|| self.str_or("CONTEXT_TEMPLATE", "%n@%m"));
		self.segment(state, COLOR1, "yellow", "", text, Native::Plain(tone));
	}

	pub(super) fn time(&mut self) {
		let time = self.facts.time.clone();
		let native = Native::Spans(Some(Tone::Muted), vec![span(&time, "")]);
		self.segment("", COLOR2, COLOR1, "TIME_ICON", &escape(&time), native);
	}
}
