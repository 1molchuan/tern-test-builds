//! What runs in a pane, as an application of a catalogue, and a short name
//! for it.
//!
//! [`Program::of`] reads the running command line (OSC 133;C), else the
//! title the program set (OSC 0/2): `nvim`, `btop` and `lazygit` by their
//! names, Claude Code by its `✳ Claude Code` title. Common tools have
//! their own entry (the Deck icon draws each with its own icon and tile,
//! `view::deck`); the rest fall into a family (editor, monitor, agent,
//! build) or [`Program::Other`]. A file block "runs" its file
//! ([`Program::File`], by the file's type). [`tidy`] is Tidy tab title's label
//! (`user@host:` gone, paths down to their last component, the program and
//! its first argument).

use std::path::Path;

use crate::session::{Pane, dir_name, file::FileGlyph};

/// Longest tidy label (chars) before it ends in `…`.
const TIDY_MAX: usize = 32;

/// Words a command line starts with before the program it runs.
const WRAPPERS: &[&str] = &[
	"sudo",
	"doas",
	"exec",
	"time",
	"nice",
	"nohup",
	"env",
	"command",
	"builtin",
	"caffeinate",
	"npx",
	"bunx",
	"pnpx",
	"uvx",
	"pipx",
];

/// Shells: a pane running one of these (or nothing) shows the prompt.
const SHELLS: &[&str] =
	&["zsh", "bash", "fish", "sh", "dash", "ksh", "tcsh", "nu", "pwsh", "xonsh", "elvish"];

/// The program a pane runs: a catalogued application or its family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Program {
	/// The shell at its prompt.
	Shell,
	/// Vim and Neovim.
	Vim,
	/// Helix (`hx`).
	Helix,
	/// Another editor: emacs, nano, micro, kakoune.
	Editor,
	/// btop.
	Btop,
	/// htop.
	Htop,
	/// top.
	Top,
	/// Another system monitor: glances, bottom, k9s.
	Monitor,
	/// git, gh, tig.
	Git,
	/// lazygit, gitui.
	Lazygit,
	/// Claude Code.
	Claude,
	/// Codex.
	Codex,
	/// omp.
	Omp,
	/// Another coding agent: aider, gemini, opencode.
	Agent,
	/// Cargo.
	Cargo,
	/// Node and its package managers: node, npm, pnpm, yarn, bun, vite.
	Node,
	/// Python, pip, uv.
	Python,
	/// Docker, Podman, compose.
	Docker,
	/// Go.
	Go,
	/// make and just.
	Make,
	/// Another build or dev server: gradle, cmake, bazel.
	Build,
	/// A remote login: ssh, mosh, et.
	Ssh,
	/// A pager or manual: less, man, bat.
	Pager,
	/// A database shell: psql, sqlite3, redis-cli.
	Database,
	/// Anything else.
	Other,
	/// A file block, by what its file is.
	File(FileGlyph),
}

impl Program {
	/// The program pane `pane` runs: a file block's file, else its command
	/// line's, else its title's (an unknown command may still title
	/// itself), else the shell's.
	pub fn of(pane: &Pane) -> Self {
		if let Some(block) = pane.file() {
			return Self::File(block.glyph());
		}
		let running = pane
			.running
			.as_ref()
			.map(|r| r.line.trim())
			.filter(|l| !l.is_empty());
		if let Some(line) = running {
			let program = Self::of_line(line);
			if program != Self::Other {
				return program;
			}
		}
		let titled = pane.title().map_or(Self::Other, Self::of_line);
		match titled {
			Self::Other if pane.running.is_some() => Self::Other,
			Self::Other => Self::Shell,
			program => program,
		}
	}

	/// The program a command line or title names.
	pub fn of_line(line: &str) -> Self {
		let line = strip_login(line);
		// Titles like `✳ Claude Code` name the agent past a status glyph.
		let lower = line.to_lowercase();
		if lower.contains("claude") {
			return Self::Claude;
		}
		if lower.contains("codex") {
			return Self::Codex;
		}
		program_name(line).map_or(Self::Other, |name| Self::named(&name.to_lowercase()))
	}

	/// The program called `name` (lowercase, no directories).
	fn named(name: &str) -> Self {
		match name {
			n if SHELLS.contains(&n.trim_start_matches('-')) => Self::Shell,
			"nvim" | "vim" | "vi" | "gvim" | "neovim" => Self::Vim,
			"hx" | "helix" => Self::Helix,
			"nano" | "emacs" | "micro" | "kak" | "kakoune" | "ed" | "pico" => Self::Editor,
			"btop" | "bpytop" => Self::Btop,
			"htop" => Self::Htop,
			"top" | "atop" => Self::Top,
			"gtop" | "btm" | "bottom" | "glances" | "nvtop" | "k9s" | "iotop" | "bandwhich" => {
				Self::Monitor
			},
			"git" | "gh" | "tig" | "jj" => Self::Git,
			"lazygit" | "gitui" | "lazyjj" => Self::Lazygit,
			"claude" => Self::Claude,
			"codex" => Self::Codex,
			"omp" => Self::Omp,
			"aider" | "gemini" | "opencode" | "amp" | "goose" | "cursor-agent" => Self::Agent,
			"cargo" | "rustc" | "cango" | "bacon" => Self::Cargo,
			"node" | "npm" | "pnpm" | "yarn" | "bun" | "deno" | "vite" | "next" | "nx" | "turbo"
			| "tsx" => Self::Node,
			"python" | "python3" | "ipython" | "pip" | "pip3" | "uv" | "uvicorn" | "gunicorn" => {
				Self::Python
			},
			"docker" | "podman" | "docker-compose" | "lazydocker" => Self::Docker,
			"go" | "air" => Self::Go,
			"make" | "gmake" | "just" => Self::Make,
			"gradle" | "mvn" | "cmake" | "ninja" | "bazel" | "rails" | "mix" | "watchexec" => {
				Self::Build
			},
			"ssh" | "mosh" | "et" | "sftp" | "telnet" | "tailscale" => Self::Ssh,
			"less" | "more" | "most" | "man" | "bat" | "tldr" => Self::Pager,
			"psql" | "pgcli" | "mysql" | "sqlite3" | "redis-cli" | "mongosh" | "duckdb" | "usql" => {
				Self::Database
			},
			_ => Self::Other,
		}
	}

	/// What it is called (tooltips, `state`).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Shell => "Shell",
			Self::Vim => "Vim",
			Self::Helix => "Helix",
			Self::Editor => "Editor",
			Self::Btop => "btop",
			Self::Htop => "htop",
			Self::Top => "top",
			Self::Monitor => "Monitor",
			Self::Git => "Git",
			Self::Lazygit => "lazygit",
			Self::Claude => "Claude Code",
			Self::Codex => "Codex",
			Self::Omp => "omp",
			Self::Agent => "Agent",
			Self::Cargo => "Cargo",
			Self::Node => "Node",
			Self::Python => "Python",
			Self::Docker => "Docker",
			Self::Go => "Go",
			Self::Make => "make",
			Self::Build => "Build",
			Self::Ssh => "SSH",
			Self::Pager => "Pager",
			Self::Database => "Database",
			Self::Other => "Program",
			Self::File(glyph) => glyph.label(),
		}
	}
}

/// `line` without a shell title's `user@host:` prefix.
fn strip_login(line: &str) -> &str {
	match line.split_once(':') {
		Some((prefix, rest)) if prefix.contains('@') && !prefix.contains(char::is_whitespace) => {
			rest.trim()
		},
		_ => line.trim(),
	}
}

/// `word` without leading status glyphs (`✳`, spinner dots, bullets).
fn unglyph(word: &str) -> &str {
	word.trim_start_matches(|c: char| {
		!c.is_alphanumeric() && !matches!(c, '/' | '~' | '.' | '-' | '_')
	})
}

/// The words of `line` from the program on: environment assignments and
/// wrappers (`sudo`, `env`, `npx` and their flags) skipped.
fn words(line: &str) -> Vec<&str> {
	let mut out = Vec::new();
	let mut leading = true;
	let mut wrapper = false;
	for word in line
		.split_whitespace()
		.map(unglyph)
		.filter(|w| !w.is_empty())
	{
		if leading {
			let assignment = word.contains('=') && !word.starts_with('-') && !word.contains('/');
			if WRAPPERS.contains(&word) {
				wrapper = true;
				continue;
			}
			if assignment || (wrapper && word.starts_with('-')) {
				continue;
			}
			leading = false;
		}
		out.push(word);
	}
	out
}

/// The program a command line runs, without directories (`nvim`).
fn program_name(line: &str) -> Option<&str> {
	words(line)
		.first()
		.map(|w| w.rsplit('/').next().unwrap_or(w))
}

/// Whether `word` reads as a path.
fn is_path(word: &str) -> bool {
	word.contains('/') || word.starts_with('~')
}

/// The last component of path `word` (`~` for home, `/` for the root).
fn last_component(word: &str) -> String {
	let trimmed = word.trim_end_matches('/');
	if trimmed.is_empty() {
		return String::from("/");
	}
	if trimmed == "~" {
		return String::from("~");
	}
	Path::new(trimmed)
		.file_name()
		.map_or_else(|| trimmed.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// A short clean name for pane `pane` (Tidy tab title): its command line
/// or title without `user@host:`, paths down to their last component, the
/// program and its first argument (`nvim notes.md`, `cargo run`,
/// `Claude Code`); a shell or a bare path names the directory.
pub fn tidy(pane: &Pane) -> String {
	let source = pane
		.running
		.as_ref()
		.map(|r| r.line.trim())
		.filter(|l| !l.is_empty())
		.or_else(|| Some(pane.title.trim()).filter(|t| !t.is_empty()));
	let label = source.map_or_else(|| dir_name(&pane.cwd), |text| tidy_text(text, &pane.cwd));
	ellipsize(&label)
}

/// [`tidy`] of a command line or title, in `cwd`.
fn tidy_text(text: &str, cwd: &Path) -> String {
	let text = strip_login(text);
	let words = words(text);
	let Some(&first) = words.first() else {
		return dir_name(cwd);
	};
	if words.len() == 1 && is_path(first) {
		return last_component(first);
	}
	let program = first.rsplit('/').next().unwrap_or(first);
	if Program::named(&program.to_lowercase()) == Program::Shell {
		return dir_name(cwd);
	}
	match words.iter().skip(1).find(|w| !w.starts_with('-')) {
		Some(arg) if is_path(arg) => format!("{program} {}", last_component(arg)),
		Some(arg) => format!("{program} {arg}"),
		None => program.to_owned(),
	}
}

/// `label` cut to [`TIDY_MAX`] chars with a trailing `…`.
fn ellipsize(label: &str) -> String {
	if label.chars().count() <= TIDY_MAX {
		return label.to_owned();
	}
	let mut out: String = label.chars().take(TIDY_MAX - 1).collect();
	out.push('…');
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn command_lines_and_titles_name_their_program() {
		assert_eq!(Program::of_line("nvim src/main.rs"), Program::Vim);
		assert_eq!(Program::of_line("sudo btop"), Program::Btop);
		assert_eq!(Program::of_line("RUST_LOG=debug cargo run -p tern"), Program::Cargo);
		assert_eq!(Program::of_line("/opt/homebrew/bin/lazygit"), Program::Lazygit);
		assert_eq!(Program::of_line("✳ Claude Code"), Program::Claude);
		assert_eq!(Program::of_line("npx codex --full-auto"), Program::Codex);
		assert_eq!(Program::of_line("sudo -E nano /etc/hosts"), Program::Editor);
		assert_eq!(Program::of_line("ssh prod-1"), Program::Ssh);
		assert_eq!(Program::of_line("can@studio:~/src"), Program::Other);
		assert_eq!(Program::of_line("-zsh"), Program::Shell);
		assert_eq!(Program::of_line("frobnicate --all"), Program::Other);
	}

	#[test]
	fn tidy_labels_drop_logins_paths_and_flags() {
		let cwd = Path::new("/tmp/work");
		assert_eq!(tidy_text("can@studio:~/src/tern", cwd), "tern");
		assert_eq!(tidy_text("/Users/can/src/stencil/", cwd), "stencil");
		assert_eq!(tidy_text("nvim ~/src/tern/notes.md", cwd), "nvim notes.md");
		assert_eq!(tidy_text("cargo --locked run -p tern", cwd), "cargo run");
		assert_eq!(tidy_text("✳ Claude Code", cwd), "Claude Code");
		assert_eq!(tidy_text("zsh", cwd), "work");
		assert_eq!(tidy_text("btop", cwd), "btop");
		assert_eq!(ellipsize(&"x".repeat(40)).chars().count(), TIDY_MAX);
	}
}
