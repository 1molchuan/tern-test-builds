//! What runs in a pane, as an application of a catalog, and a short name
//! for it.
//!
//! [`Program::of`] reads the name a surface-protocol program's `hello` gave
//! (omp), else the running command line (OSC 133;C), else the title the
//! program set (OSC 0/2): `nvim`, `btop` and `lazygit` by their names,
//! Claude Code by its `✳ Claude Code` title; [`Program::of_process`] names
//! a task-manager block's rows the same way from their name and arguments.
//! Common tools have their own entry and app icon ([`Program::icon`]: the
//! Deck icon, `view::deck`, stacks them; process rows show one beside their
//! names); the rest fall into a family (editor, monitor, agent,
//! build) or [`Program::Other`]. A file block "runs" its file
//! ([`Program::File`], by the file's type), a board block its task file
//! ([`Program::Board`]), a screen block its host's display
//! ([`Program::Screen`]), a Carly block the conversation with Carly
//! ([`Program::Carly`]). [`tidy`] is Tidy tab title's label
//! (`user@host:` gone, paths down to their last component, the program and
//! its first argument).

use std::path::Path;

use stencil_icons::Icon;
use stencil_lens::command::{program_name, words};

use crate::session::{Pane, dir_name, file::FileGlyph};

/// Longest tidy label (chars) before it ends in `…`.
const TIDY_MAX: usize = 32;

/// Shells: a pane running one of these (or nothing) shows the prompt.
const SHELLS: &[&str] =
	&["zsh", "bash", "fish", "sh", "dash", "ksh", "tcsh", "nu", "pwsh", "xonsh", "elvish"];

/// The program a pane runs: a cataloged application or its family.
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
	/// Hermes Agent (its Tern frontend says `hello` as `hermes`).
	Hermes,
	/// Another coding agent: aider, gemini, opencode.
	Agent,
	/// Cargo.
	Cargo,
	/// Node and its package managers: node, npm, pnpm, yarn, vite.
	Node,
	/// Bun.
	Bun,
	/// Deno.
	Deno,
	/// Python, pip, uv.
	Python,
	/// Ruby, gem, bundler, rake.
	Ruby,
	/// Java and the JVM's tools: java, javac, kotlin.
	Java,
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
	/// A screen block: its host's display.
	Screen,
	/// A board block: its task file as a board or a list.
	Board,
	/// A Carly block: the conversation with Carly.
	Carly,
}

impl Program {
	/// The program pane `pane` runs: a file block's file, else the program
	/// speaking the surface protocol by the name its `hello` gave (omp,
	/// even when this window attached after it started and never saw its
	/// command line), else its command line's, else its title's (an unknown
	/// command may still title itself), else the shell's.
	pub fn of(pane: &Pane) -> Self {
		if let Some(block) = pane.file() {
			return Self::File(block.glyph());
		}
		if pane.procs().is_some() {
			return Self::Monitor;
		}
		if pane.git().is_some() {
			return Self::Git;
		}
		if pane.sqlite().is_some() {
			return Self::Database;
		}
		if pane.notebook().is_some() {
			return Self::Python;
		}
		if pane.board().is_some() {
			return Self::Board;
		}
		if pane.screen().is_some() {
			return Self::Screen;
		}
		if pane.is_carly() {
			return Self::Carly;
		}
		let app = pane
			.term
			.as_ref()
			.and_then(|t| t.screen().surfaces().app())
			.map(|app| Self::named(&app.to_lowercase()));
		if let Some(program) = app.filter(|&p| p != Self::Other) {
			return program;
		}
		if app == Some(Self::Other)
			&& pane.term.as_ref().is_some_and(|t| {
				t.screen()
					.surfaces()
					.live()
					.is_some_and(|s| s.role() == Some("omp.session"))
			}) {
			return Self::Agent;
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

	/// The program a process runs, from its name and arguments: a runtime
	/// running a known tool's script names the tool (`node …/bin/claude`,
	/// `bun …/omp/cli.ts`, omp's `__omp_*` workers), else its name.
	pub fn of_process(name: &str, cmd: &[String]) -> Self {
		let named = Self::named(&base(name).to_lowercase());
		if !matches!(named, Self::Node | Self::Bun | Self::Deno | Self::Python | Self::Other) {
			return named;
		}
		for arg in cmd.iter().skip(1).take(6) {
			let lower = arg.to_lowercase();
			if lower.starts_with("__omp") || lower.contains("/omp/") {
				return Self::Omp;
			}
			if lower.starts_with('-') {
				continue;
			}
			let script = base(&lower);
			let stem = script.split('.').next().unwrap_or(script);
			let tool = Self::named(stem);
			if !matches!(tool, Self::Other | Self::Node | Self::Bun | Self::Deno | Self::Python) {
				return tool;
			}
		}
		named
	}

	/// An agent whose surface speaks omp's chat vocabulary, so Tern can read
	/// its transcript and prompt it (`cx.agents`): omp and Hermes.
	pub const fn is_chat_agent(self) -> bool {
		matches!(self, Self::Omp | Self::Hermes)
	}

	/// Its full-color app icon (`tile-*`): an app's own, else its family's;
	/// anything else the generic executable's.
	pub const fn icon(self) -> Icon {
		match self {
			Self::Shell => Icon::TileShell,
			Self::Vim => Icon::TileVim,
			Self::Helix => Icon::TileHelix,
			Self::Editor => Icon::TileEditor,
			Self::Btop => Icon::TileBtop,
			Self::Htop => Icon::TileHtop,
			Self::Top => Icon::TileTop,
			Self::Monitor => Icon::TileMonitor,
			Self::Git => Icon::TileGit,
			Self::Lazygit => Icon::TileLazygit,
			Self::Claude => Icon::TileClaude,
			Self::Codex => Icon::TileCodex,
			Self::Omp => Icon::TileOmp,
			Self::Hermes => Icon::TileHermes,
			Self::Agent => Icon::TileAgent,
			Self::Cargo => Icon::TileCargo,
			Self::Node => Icon::TileNode,
			Self::Bun => Icon::TileBun,
			Self::Deno => Icon::TileDeno,
			Self::Python => Icon::TilePython,
			Self::Ruby => Icon::TileRuby,
			Self::Java => Icon::TileJava,
			Self::Docker => Icon::TileDocker,
			Self::Go => Icon::TileGo,
			Self::Make => Icon::TileMake,
			Self::Build => Icon::TileBuild,
			Self::Ssh => Icon::TileSsh,
			Self::Pager => Icon::TilePager,
			Self::Database => Icon::TileDatabase,
			Self::Other => Icon::TileExec,
			Self::File(glyph) => glyph.tile(),
			Self::Screen => Icon::TileScreen,
			Self::Board => Icon::TileBoard,
			Self::Carly => Icon::TileCarly,
		}
	}

	/// Its monochrome symbol (`app-*` and the line icons, drawn in
	/// `currentColor`): what a text-only tab shows for it beside text, where
	/// [`Program::icon`]'s full-color tile would stand out of the line.
	pub const fn glyph(self) -> Icon {
		match self {
			Self::Shell | Self::Other => Icon::Terminal,
			Self::Vim => Icon::AppVim,
			Self::Helix => Icon::AppHelix,
			Self::Editor => Icon::Pen,
			Self::Btop => Icon::AppBtop,
			Self::Htop => Icon::AppHtop,
			Self::Top | Self::Monitor => Icon::Activity,
			Self::Git | Self::Lazygit => Icon::Branch,
			Self::Claude => Icon::AppClaude,
			Self::Codex => Icon::AppCodex,
			Self::Omp => Icon::AppOmp,
			Self::Hermes => Icon::AppHermes,
			Self::Agent => Icon::Sparkle,
			Self::Cargo => Icon::AppRust,
			Self::Node => Icon::AppNode,
			Self::Bun => Icon::AppBun,
			Self::Deno => Icon::AppDeno,
			Self::Python => Icon::AppPython,
			Self::Ruby => Icon::AppRuby,
			Self::Java => Icon::AppJava,
			Self::Docker => Icon::AppDocker,
			Self::Go => Icon::AppGo,
			Self::Make | Self::Build => Icon::AppHammer,
			Self::Ssh => Icon::Server,
			Self::Pager => Icon::Doc,
			Self::Database => Icon::Database,
			Self::File(glyph) => glyph.icon(),
			Self::Screen => Icon::Monitor,
			Self::Board => Icon::Kanban,
			Self::Carly => Icon::Message,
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

	/// The program called `name` (lowercase, no directories); process
	/// blocks name their rows' programs with it.
	pub fn named(name: &str) -> Self {
		match name {
			n if SHELLS.contains(&n.trim_start_matches('-')) => Self::Shell,
			"nvim" | "vim" | "vi" | "gvim" | "neovim" => Self::Vim,
			"hx" | "helix" => Self::Helix,
			"nano" | "emacs" | "micro" | "kak" | "kakoune" | "ed" | "pico" | "zed" | "code"
			| "cursor" | "subl" | "windsurf" => Self::Editor,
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
			"hermes" => Self::Hermes,
			"aider" | "gemini" | "opencode" | "amp" | "goose" | "cursor-agent" | "copilot"
			| "qwen" => Self::Agent,
			"cargo" | "rustc" | "cango" | "bacon" | "rust-analyzer" | "rustup" => Self::Cargo,
			"node" | "npm" | "npx" | "pnpm" | "yarn" | "vite" | "next" | "nx" | "turbo" | "tsx"
			| "tsserver" => Self::Node,
			"bun" | "bunx" => Self::Bun,
			"deno" => Self::Deno,
			n if n == "python" || n.starts_with("python3") => Self::Python,
			"ipython" | "pip" | "pip3" | "uv" | "uvicorn" | "gunicorn" | "jupyter" => Self::Python,
			"ruby" | "irb" | "gem" | "bundle" | "bundler" | "rake" | "puma" => Self::Ruby,
			"java" | "javac" | "kotlin" | "jshell" => Self::Java,
			"docker" | "podman" | "docker-compose" | "lazydocker" => Self::Docker,
			"go" | "air" => Self::Go,
			"make" | "gmake" | "just" => Self::Make,
			"gradle" | "mvn" | "cmake" | "ninja" | "bazel" | "rails" | "mix" | "watchexec" => {
				Self::Build
			},
			"ssh" | "mosh" | "et" | "sftp" | "telnet" | "tailscale" => Self::Ssh,
			"less" | "more" | "most" | "man" | "bat" | "tldr" => Self::Pager,
			"psql" | "pgcli" | "mysql" | "sqlite3" | "redis-cli" | "mongosh" | "duckdb" | "usql"
			| "postgres" | "mysqld" | "redis-server" | "mongod" => Self::Database,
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
			Self::Hermes => "Hermes",
			Self::Agent => "Agent",
			Self::Cargo => "Cargo",
			Self::Node => "Node",
			Self::Bun => "Bun",
			Self::Deno => "Deno",
			Self::Python => "Python",
			Self::Ruby => "Ruby",
			Self::Java => "Java",
			Self::Docker => "Docker",
			Self::Go => "Go",
			Self::Make => "make",
			Self::Build => "Build",
			Self::Ssh => "SSH",
			Self::Pager => "Pager",
			Self::Database => "Database",
			Self::Other => "Program",
			Self::File(glyph) => glyph.label(),
			Self::Screen => "Screen",
			Self::Board => "Board",
			Self::Carly => "Carly",
		}
	}
}

/// `word` without directories.
fn base(word: &str) -> &str {
	word.rsplit(['/', '\\']).next().unwrap_or(word)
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

/// A short clean name for pane `pane` (Tidy tab title).
///
/// Its command line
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
	let Some(first) = words.first().map(String::as_str) else {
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
	fn a_runtime_running_a_known_tools_script_is_named_for_the_tool() {
		let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
		let of = |name: &str, words: &[&str]| Program::of_process(name, &argv(words));
		assert_eq!(of("node", &["node", "--no-warnings", "/opt/bin/claude"]), Program::Claude);
		assert_eq!(of("bun", &["bun", "cli.ts", "__omp_worker_daemon"]), Program::Omp);
		assert_eq!(
			of("python3.14", &["python3.14", "/home/u/.local/bin/hermes", "chat"]),
			Program::Hermes
		);
		assert_eq!(of("bun", &["bun", "run", "dev"]), Program::Bun, "no tool: the runtime");
		assert_eq!(of("python3.12", &["python3.12", "-m", "http.server"]), Program::Python);
		assert_eq!(of("Google Chrome", &["/Applications/x", "--type=gpu"]), Program::Other);
		assert_eq!(of("nvim", &["nvim", "bun.lock"]), Program::Vim, "a tool keeps its own name");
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
