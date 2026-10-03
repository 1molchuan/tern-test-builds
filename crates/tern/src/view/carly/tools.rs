//! Carly's hands in Tern: the host tools her agent calls through omp.
//!
//! [`definitions`] are what omp shows the model, [`run`] runs one against
//! this window's session, and [`context`] is what each request carries: the
//! time and the block the user was looking at when they called her, with
//! the end of its screen.
//!
//! Blocks are named as `tern` scripts name them ([`Session::resolve`]): an
//! id, `@focused`, a title or a program name. Typing into a terminal can
//! wait for the command it submits ([`Wait`]): the answer then comes when
//! the shell reports it finished (OSC 133), or at the deadline, with the
//! screen's last lines.
//!
//! [`Session::resolve`]: crate::session::Session::resolve

use std::{
	fmt::Write as _,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_carly::{Answer, Call, Tool};
use stencil_term::CaptureFormat;
use stencil_termview::TermHost as _;

use super::super::{
	Tern,
	commands::Command,
	file::{self, FileRef, Open, Where},
};
use crate::{
	daemon::wire,
	layout::Dir,
	session::{Body, Finished, Launch, Pane, display_path, hosts},
};

/// Lines `read_block` returns by default.
const READ_LINES: usize = 60;

/// Most lines `read_block` returns.
const MAX_READ_LINES: usize = 400;

/// Lines a finished `send_input` wait shows.
const WAIT_LINES: usize = 40;

/// The longest `send_input` wait.
const MAX_WAIT: Duration = Duration::from_mins(2);

/// The shortest wait after a submit: output gets a moment to arrive.
const MIN_SETTLE: Duration = Duration::from_millis(250);

/// How long a new terminal's shell gets to show its prompt before its
/// command is typed anyway.
const PROMPT_WAIT: Duration = Duration::from_secs(10);

/// The screen lines a request's context ends with.
const CONTEXT_LINES: usize = 15;

/// Most characters of one line in a context.
const CONTEXT_LINE_CHARS: usize = 200;

/// Commands Carly may not run: they close, quit or sign out.
const FORBIDDEN: &[Command] = &[
	Command::Quit,
	Command::RestartTern,
	Command::SignOut,
	Command::RestartToUpdate,
	Command::RestartSessionDaemon,
	Command::Carly,
];

/// What Carly is told about Tern.
pub fn guide() -> String {
	String::from(
		"Tern is the user's terminal app. A window holds sessions; a session holds tabs; a tab \
		 holds blocks laid out in splits, some floating as pictures in picture. A block is a \
		 terminal (a shell or an agent such as omp), a browser, a file, a git repository, a \
		 database, a notebook, a task board, the task manager, a screen share or a profile. Blocks \
		 have ids; `tern_state` lists them all with what runs in them.\n\nYour tools act in this \
		 window. `read_block` before you reason about a block's contents; `send_input` types into \
		 terminals (with `submit` and `wait_ms` it runs a command and returns its output); \
		 `focus_block` and `switch_tab` move the user's focus; `open` shows URLs and files; \
		 `new_terminal` starts shells and commands; `run_command` runs Tern's own commands (zoom, \
		 split_right, new_git_block, next_layout, theme, preferences, …).",
	)
}

/// The tools omp's agent sees.
pub fn definitions() -> Vec<Tool> {
	let block = json!({
		"type": "string",
		"description": "A block id, @focused (the block the user is on), a title or a program name (zsh, cargo, omp). Default @focused."
	});
	vec![
		Tool {
			name:        "tern_state",
			label:       "Look around",
			description: String::from(
				"List the window's tabs and their blocks: id, kind, title, directory, what runs in \
				 them and their state; marks the focused block. Other sessions are listed by name \
				 unless all_sessions is set.",
			),
			parameters:  json!({
				"type": "object",
				"properties": {
					"all_sessions": { "type": "boolean", "description": "List every session's tabs and blocks." }
				}
			}),
		},
		Tool {
			name:        "focus_block",
			label:       "Focus block",
			description: String::from(
				"Move the user's focus to a block, switching tab and session as needed.",
			),
			parameters:  json!({
				"type": "object",
				"properties": { "block": block },
				"required": ["block"]
			}),
		},
		Tool {
			name:        "switch_tab",
			label:       "Switch tab",
			description: String::from("Activate a tab of the current session."),
			parameters:  json!({
				"type": "object",
				"properties": {
					"tab": { "type": "string", "description": "1-based position, next, previous, or words of the tab's title." }
				},
				"required": ["tab"]
			}),
		},
		Tool {
			name:        "read_block",
			label:       "Read block",
			description: String::from(
				"Read what a block shows: a terminal's screen (its last lines, optionally with \
				 scrollback), a file's text (unsaved edits included), a browser's address and title, \
				 or what another block is.",
			),
			parameters:  json!({
				"type": "object",
				"properties": {
					"block": block,
					"lines": { "type": "integer", "description": "How many lines from the end (default 60, at most 400)." },
					"scrollback": { "type": "boolean", "description": "Include the terminal's history above the screen." }
				}
			}),
		},
		Tool {
			name:        "send_input",
			label:       "Type",
			description: String::from(
				"Type into a terminal block: keys first (each like ctrl+c, up, enter, tab, escape), \
				 then text, then Enter when submit is set. With wait_ms, wait for the output (until \
				 the shell reports the command finished, or the time runs out) and return the \
				 screen's last lines. Never submit a command that deletes, overwrites, pushes, \
				 deploys or spends money unless the user asked for exactly that.",
			),
			parameters:  json!({
				"type": "object",
				"properties": {
					"block": block,
					"text": { "type": "string", "description": "Text to type (several lines are pasted)." },
					"keys": { "type": "array", "items": { "type": "string" }, "description": "Keys to press before the text." },
					"submit": { "type": "boolean", "description": "Press Enter after the text." },
					"wait_ms": { "type": "integer", "description": "Wait up to this long for output (0 to 120000)." }
				}
			}),
		},
		Tool {
			name:        "open",
			label:       "Open",
			description: String::from(
				"Open a URL in a browser block, or a file or folder (absolute, ~/…, or relative to \
				 the focused block's directory; path:line works).",
			),
			parameters:  json!({
				"type": "object",
				"properties": {
					"target": { "type": "string", "description": "A URL, a file path or a folder." },
					"place": { "type": "string", "enum": ["default", "beside", "below", "tab", "pip"], "description": "Where it opens (default: Tern's usual place)." }
				},
				"required": ["target"]
			}),
		},
		Tool {
			name:        "new_terminal",
			label:       "New terminal",
			description: String::from(
				"Open a terminal block (the login shell) in a new tab or a split beside the focused \
				 block; it takes focus. With command, the command is typed into the shell once it is \
				 ready, so the block stays after it ends; with wait_ms too, the answer waits for its \
				 output as send_input's does.",
			),
			parameters:  json!({
				"type": "object",
				"properties": {
					"command": { "type": "string", "description": "A command line to run in the new shell." },
					"wait_ms": { "type": "integer", "description": "Wait up to this long for the command's output (0 to 120000)." },
					"cwd": { "type": "string", "description": "Where it starts (default the focused block's directory)." },
					"place": { "type": "string", "enum": ["tab", "right", "down"], "description": "Default tab." }
				}
			}),
		},
		Tool {
			name:        "run_command",
			label:       "Run command",
			description: String::from(
				"Run one of Tern's own commands by id (zoom, split_right, split_down, new_git_block, \
				 new_browser_block, next_layout, theme, preferences, files, find, …). An unknown id \
				 answers with every id available now.",
			),
			parameters:  json!({
				"type": "object",
				"properties": { "command": { "type": "string" } },
				"required": ["command"]
			}),
		},
	]
}

/// A terminal tool call waiting: `send_input` for its output, or
/// `new_terminal` for its shell's prompt, to type its command.
#[derive(Clone, Debug)]
pub struct Wait {
	/// The terminal block.
	pane:     u64,
	/// When the input went in.
	started:  Instant,
	/// When the answer comes regardless (or, while `typing`, when the
	/// command is typed regardless).
	deadline: Instant,
	/// How the wait ends early: when the shell reports commands, a newer
	/// last command than the one before the submit.
	settle:   Settle,
	/// A new terminal's command, typed once its shell shows its prompt,
	/// and how long to wait for its output then.
	typing:   Option<(String, Duration)>,
}

/// How a [`Wait`] may end before its deadline.
#[derive(Clone, Debug)]
enum Settle {
	/// Only at the deadline (no submit, or a shell that reports nothing).
	Deadline,
	/// Once the shell reports a command finished other than this last one
	/// (`None`: none finished yet).
	Finished(Option<(String, i32, Duration)>),
}

/// What a tool call does now.
pub enum Outcome {
	/// Its answer.
	Now(Answer),
	/// It waits for a terminal's output ([`finish`]).
	Wait(Wait),
}

impl From<Answer> for Outcome {
	fn from(answer: Answer) -> Self {
		Self::Now(answer)
	}
}

/// Runs `call` in the window.
pub fn run(app: &mut Tern, call: &Call) -> Outcome {
	let args = &call.args;
	let text = |key: &str| {
		args
			.get(key)
			.and_then(Value::as_str)
			.map(str::trim)
			.unwrap_or_default()
	};
	let outcome = match call.name.as_str() {
		"tern_state" => Answer::ok(state(
			app,
			args
				.get("all_sessions")
				.and_then(Value::as_bool)
				.unwrap_or(false),
		))
		.into(),
		"focus_block" => focus_block(app, text("block")).into(),
		"switch_tab" => switch_tab(app, text("tab")).into(),
		"read_block" => read_block(app, args).into(),
		"send_input" => send_input(app, args),
		"open" => open(app, text("target"), text("place")).into(),
		"new_terminal" => new_terminal(app, args),
		"run_command" => run_command(app, text("command")).into(),
		name => Answer::err(format!("Tern has no tool `{name}`")).into(),
	};
	app.render();
	outcome
}

/// Moves `wait` on at `now`: types a new terminal's command once its shell
/// shows its prompt (or at the deadline), then answers as [`finish`] does.
pub fn step(app: &mut Tern, wait: &mut Wait, now: Instant) -> Option<Answer> {
	let Some((command, then)) = wait.typing.take() else {
		return finish(app, wait, now);
	};
	let Some(pane) = app.session.pane(wait.pane) else {
		return Some(Answer::err(format!("block {} closed", wait.pane)));
	};
	if !pane.at_prompt() && now < wait.deadline {
		wait.typing = Some((command, then));
		return None;
	}
	wait.settle = if pane.cwd_reported {
		Settle::Finished(last_of(pane))
	} else {
		Settle::Deadline
	};
	let Some(term) = app
		.session
		.pane_mut(wait.pane)
		.filter(|p| p.alive())
		.and_then(|p| p.term.as_mut())
	else {
		return Some(Answer::err(format!("block {}'s shell did not start", wait.pane)));
	};
	term.write(format!("{command}\r").as_bytes());
	if then.is_zero() {
		return Some(Answer::ok(format!("Opened terminal block {} running `{command}`.", wait.pane)));
	}
	wait.started = now;
	wait.deadline = now + then;
	None
}

/// Whether [`step`] has something to do at `now` (the `carly tool` world
/// command polls it).
pub fn due(app: &Tern, wait: &Wait, now: Instant) -> bool {
	match &wait.typing {
		Some(_) => now >= wait.deadline || app.session.pane(wait.pane).is_none_or(Pane::at_prompt),
		None => finish(app, wait, now).is_some(),
	}
}

/// The answer to `wait` once it is due at `now`: the shell finished the
/// command (after [`MIN_SETTLE`]), the deadline passed, or the block went.
pub fn finish(app: &Tern, wait: &Wait, now: Instant) -> Option<Answer> {
	let Some(pane) = app.session.pane(wait.pane) else {
		return Some(Answer::err(format!("block {} closed", wait.pane)));
	};
	let finished = match &wait.settle {
		Settle::Deadline => false,
		Settle::Finished(before) => {
			pane.running.is_none() && last_of(pane) != *before && now >= wait.started + MIN_SETTLE
		},
	};
	if !finished && now < wait.deadline {
		return None;
	}
	let mut out = String::new();
	if finished {
		if let Some(last) = &pane.last {
			let _ = writeln!(
				out,
				"`{}` finished with status {} in {:.1}s.",
				last.line,
				last.status,
				last.took.as_secs_f32()
			);
		}
	} else if pane.running.is_some() {
		let _ = writeln!(
			out,
			"Still running after {:.1}s.",
			now.duration_since(wait.started).as_secs_f32()
		);
	}
	out.push_str(&screen_tail(pane, WAIT_LINES, false).unwrap_or_default());
	Some(Answer::ok(out.trim_end().to_owned()))
}

/// When `wait` is due at the latest.
pub const fn deadline(wait: &Wait) -> Instant {
	wait.deadline
}

/// The context a request carries: the time, where the user is, and the
/// block they were looking at (`target`) with the end of its screen.
pub fn context(app: &Tern, target: Option<u64>) -> String {
	let s = &app.session;
	let mut out = String::new();
	let now = jiff::Zoned::now();
	let _ = writeln!(out, "Time: {}", now.strftime("%A %-d %B %Y, %H:%M"));
	let space = s
		.spaces
		.iter()
		.find(|x| x.id == s.space)
		.map(|x| x.name.as_str())
		.unwrap_or_default();
	let tabs = s.space_tabs(s.space);
	if let Some(at) = tabs.iter().position(|&i| i == s.active) {
		let _ = writeln!(
			out,
			"Window: session \"{space}\", tab {} of {} \"{}\"",
			at + 1,
			tabs.len(),
			s.tab_title(&s.tabs[s.active])
		);
	}
	let Some(pane) = target.and_then(|id| s.pane(id)) else {
		out.push_str("Looking at: no block");
		return out;
	};
	let _ = writeln!(out, "Looking at: {}", describe(app, pane));
	if let Some(tail) = screen_tail(pane, CONTEXT_LINES, false) {
		let tail: Vec<String> = tail
			.lines()
			.map(|line| line.chars().take(CONTEXT_LINE_CHARS).collect())
			.collect();
		let _ = write!(out, "Its screen ends with:\n```\n{}\n```", tail.join("\n"));
	} else if let Some(f) = pane.file() {
		let _ = write!(out, "File: {}", display_path(&f.file.path));
	}
	out.trim_end().to_owned()
}

/// One line saying what block `pane` is: id, kind, title, directory and
/// state.
pub fn describe(app: &Tern, pane: &Pane) -> String {
	let mut out = format!("[{}] {} \"{}\"", pane.id, kind(pane), pane.label());
	match &pane.body {
		Body::Browser(page) => {
			let _ = write!(out, " · {}", page.url);
			if page.loading.is_some() {
				out.push_str(" · loading");
			}
		},
		Body::File(f) => {
			let _ = write!(out, " · {}", display_path(&f.file.path));
			if f.dirty {
				out.push_str(" · unsaved changes");
			}
		},
		Body::Git(g) => {
			let _ = write!(out, " · {}", display_path(&g.root));
		},
		_ => {
			let _ = write!(out, " · {}", display_path(&pane.cwd));
			if let Some(run) = pane.running.as_ref().filter(|r| !r.line.is_empty()) {
				let _ = write!(out, " · running `{}`", run.line);
			} else if let Some(last) = &pane.last {
				let _ = write!(out, " · last `{}` exited {}", last.line, last.status);
			}
			if let Some(status) = pane.exited {
				let _ = write!(out, " · program exited {status}");
			}
			if let Some(error) = &pane.error {
				let _ = write!(out, " · could not start: {error}");
			}
		},
	}
	if app.session.is_pip(pane.id) {
		out.push_str(" · floating");
	}
	if pane.alert.is_some() {
		out.push_str(" · needs attention");
	}
	out
}

/// What kind of block `pane` is, in words.
const fn kind(pane: &Pane) -> &'static str {
	match &pane.body {
		Body::Program if pane.plugin.is_some() => "plugin block",
		Body::Program if pane.command.is_some() => "agent terminal",
		Body::Program => "terminal",
		Body::Browser(_) => "browser",
		Body::File(_) => "file",
		Body::Procs(_) => "task manager",
		Body::Git(_) => "git",
		Body::Sqlite(_) => "database",
		Body::Notebook(_) => "notebook",
		Body::Board(_) => "board",
		Body::Screen(_) => "screen",
		Body::Profile(_) => "profile",
	}
}

/// `tern_state`: the current session's tabs and blocks (every session's
/// with `all`).
fn state(app: &Tern, all: bool) -> String {
	let s = &app.session;
	let focus = s.focus_id();
	let mut out = String::new();
	for space in &s.spaces {
		let current = space.id == s.space;
		let tabs = s.space_tabs(space.id);
		if !current && !all {
			continue;
		}
		let _ = writeln!(
			out,
			"Session \"{}\"{} — {} tab{}",
			space.name,
			if current { " (current)" } else { "" },
			tabs.len(),
			if tabs.len() == 1 { "" } else { "s" }
		);
		for (n, &index) in tabs.iter().enumerate() {
			let tab = &s.tabs[index];
			let active = current && index == s.active;
			let _ = writeln!(
				out,
				"Tab {} \"{}\"{}",
				n + 1,
				s.tab_title(tab),
				if active { " (active)" } else { "" }
			);
			for id in tab.blocks() {
				let Some(pane) = s.pane(id) else {
					continue;
				};
				let mark = if Some(id) == focus && active {
					" ← focused"
				} else {
					""
				};
				let _ = writeln!(out, "  {}{mark}", describe(app, pane));
			}
		}
	}
	let others: Vec<String> = s
		.spaces
		.iter()
		.filter(|x| x.id != s.space)
		.map(|x| format!("\"{}\" ({} tabs)", x.name, s.space_tabs(x.id).len()))
		.collect();
	if !all && !others.is_empty() {
		let _ = writeln!(out, "Other sessions: {}", others.join(", "));
	}
	out.trim_end().to_owned()
}

/// The block `spec` names (empty: the focused one).
fn resolve(app: &Tern, spec: &str) -> Result<u64, Answer> {
	let spec = if spec.is_empty() { "@focused" } else { spec };
	app.session.resolve(spec).ok_or_else(|| {
		Answer::err(format!("No block is called `{spec}`. tern_state lists the blocks."))
	})
}

/// `focus_block`.
fn focus_block(app: &mut Tern, spec: &str) -> Answer {
	let id = match resolve(app, spec) {
		Ok(id) => id,
		Err(answer) => return answer,
	};
	app.session.focus(id);
	let Some(pane) = app.session.pane(id) else {
		return Answer::err(format!("block {id} is gone"));
	};
	Answer::ok(format!("Focused {}.", describe(app, pane)))
}

/// `switch_tab`.
fn switch_tab(app: &mut Tern, spec: &str) -> Answer {
	let s = &mut app.session;
	let tabs = s.space_tabs(s.space);
	match spec.to_lowercase().as_str() {
		"next" => s.cycle_tab(1),
		"previous" | "prev" => s.cycle_tab(-1),
		word => {
			let nth = match word.parse::<usize>() {
				Ok(n) if (1..=tabs.len()).contains(&n) => n - 1,
				Ok(_) => return Answer::err(format!("The session has {} tabs.", tabs.len())),
				Err(_) => {
					let found = tabs
						.iter()
						.position(|&i| s.tab_title(&s.tabs[i]).to_lowercase().contains(word));
					match found {
						Some(nth) => nth,
						None => return Answer::err(format!("No tab's title holds `{spec}`.")),
					}
				},
			};
			s.select_space_tab(nth);
		},
	}
	let s = &app.session;
	let at = s
		.space_tabs(s.space)
		.iter()
		.position(|&i| i == s.active)
		.map_or(0, |n| n + 1);
	match s.tab() {
		Some(tab) => Answer::ok(format!("Tab {at} \"{}\" is active.", s.tab_title(tab))),
		None => Answer::err("The session has no tabs."),
	}
}

/// `read_block`.
fn read_block(app: &Tern, args: &Value) -> Answer {
	let spec = args
		.get("block")
		.and_then(Value::as_str)
		.unwrap_or_default()
		.trim();
	let id = match resolve(app, spec) {
		Ok(id) => id,
		Err(answer) => return answer,
	};
	let Some(pane) = app.session.pane(id) else {
		return Answer::err(format!("block {id} is gone"));
	};
	let lines = args
		.get("lines")
		.and_then(Value::as_u64)
		.map_or(READ_LINES, |n| (n as usize).clamp(1, MAX_READ_LINES));
	let scrollback = args
		.get("scrollback")
		.and_then(Value::as_bool)
		.unwrap_or(false);
	let mut out = describe(app, pane);
	out.push('\n');
	if let Some(tail) = screen_tail(pane, lines, scrollback) {
		out.push_str(&tail);
	} else if pane.file().is_some() {
		match file::text(app, id) {
			Some(text) => out.push_str(&tail_of(&text, lines)),
			None => out.push_str("(the file is not shown as text)"),
		}
	} else if let Some(page) = pane.page() {
		let _ = write!(out, "Address: {}\nTitle: {}", page.url, page.title);
		if let Some(error) = &page.error {
			let _ = write!(out, "\nError: {error}");
		}
	} else {
		out.push_str("(this block has no text to read)");
	}
	Answer::ok(out.trim_end().to_owned())
}

/// `send_input`.
fn send_input(app: &mut Tern, args: &Value) -> Outcome {
	let spec = args
		.get("block")
		.and_then(Value::as_str)
		.unwrap_or_default()
		.trim();
	let id = match resolve(app, spec) {
		Ok(id) => id,
		Err(answer) => return answer.into(),
	};
	let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
	let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
	let keys: Vec<&str> = args
		.get("keys")
		.and_then(Value::as_array)
		.map(|keys| keys.iter().filter_map(Value::as_str).collect())
		.unwrap_or_default();
	let wait = wait_of(args);
	let mut combos = Vec::with_capacity(keys.len());
	for key in &keys {
		match wire::parse_combo(key).and_then(|(name, mods)| Some((wire::key_named(&name)?, mods))) {
			Some(combo) => combos.push(combo),
			None => return Answer::err(format!("unknown key `{key}`")).into(),
		}
	}
	let Some(pane) = app.session.pane(id) else {
		return Answer::err(format!("block {id} is gone")).into();
	};
	let label = describe(app, pane);
	let settle = if submit && pane.cwd_reported {
		Settle::Finished(last_of(pane))
	} else {
		Settle::Deadline
	};
	let Some(term) = app
		.session
		.pane_mut(id)
		.filter(|p| p.alive())
		.and_then(|p| p.term.as_mut())
	else {
		return Answer::err(format!("{label} runs no program to type into")).into();
	};
	for (key, mods) in combos {
		let _ = term.press(key, mods);
	}
	if text.contains('\n') {
		term.paste(text);
	} else if !text.is_empty() {
		term.write(text.as_bytes());
	}
	if submit {
		term.write(b"\r");
	}
	if wait.is_zero() {
		return Answer::ok(format!("Typed into {label}.")).into();
	}
	let started = Instant::now();
	Outcome::Wait(Wait { pane: id, started, deadline: started + wait, settle, typing: None })
}

/// `open`.
fn open(app: &mut Tern, target: &str, place: &str) -> Answer {
	if target.is_empty() {
		return Answer::err("open needs a target");
	}
	let focus = app.session.focus_id();
	let local = focus.is_none_or(|id| hosts::host_of(id) == hosts::LOCAL);
	let path = file::file_url(target).or_else(|| match focus {
		Some(id) => file::link_path(app, id, target),
		None => Path::new(target)
			.is_absolute()
			.then(|| (PathBuf::from(target), None, None)),
	});
	if let Some((path, line, col)) = path.filter(|(p, ..)| !local || !p.is_dir()) {
		let how = match place {
			"beside" | "pip" => Where::Beside,
			"below" => Where::Below,
			"tab" => Where::Tab,
			_ => Where::Default,
		};
		let host = focus.map_or(hosts::LOCAL, hosts::host_of);
		let shown = display_path(&path);
		file::open(app, Open { file: FileRef { host, path }, line, col, how });
		return Answer::ok(format!("Opened {shown}."));
	}
	if super::super::browser::is_web(target) || target.contains("://") {
		let id = match place {
			"beside" => Some(app.session.new_browser(target)),
			"tab" => Some(app.session.new_browser_tab(target)),
			"pip" => app.session.new_browser_pip(target),
			_ => {
				app.open_url(focus.unwrap_or_default(), target, stencil_ui::Modifiers::default());
				return Answer::ok(format!("Opened {target}."));
			},
		};
		return match id {
			Some(id) => Answer::ok(format!("Opened {target} in browser block {id}.")),
			None => Answer::err("No tab to open it in."),
		};
	}
	app.open_url(focus.unwrap_or_default(), target, stencil_ui::Modifiers::default());
	Answer::ok(format!("Opened {target}."))
}

/// `new_terminal`: a shell, with the command typed into it once it shows
/// its prompt, so the block stays when the command ends.
fn new_terminal(app: &mut Tern, args: &Value) -> Outcome {
	let text = |key: &str| {
		args
			.get(key)
			.and_then(Value::as_str)
			.map(str::trim)
			.filter(|t| !t.is_empty())
	};
	let cwd = text("cwd").map(|cwd| match cwd.strip_prefix("~/") {
		Some(rest) => crate::session::home_dir().join(rest),
		None => PathBuf::from(cwd),
	});
	let launch = Launch { cwd, command: None, block: None };
	let id = match (text("place"), app.session.focus_id()) {
		(Some("right"), Some(focus)) => app.session.split_at(focus, Dir::Right, launch),
		(Some("down"), Some(focus)) => app.session.split_at(focus, Dir::Down, launch),
		_ => app.session.new_tab_with(launch),
	};
	let Some(id) = id else {
		return Answer::err("Tern could not open a terminal here.").into();
	};
	let Some(command) = text("command") else {
		return Answer::ok(format!("Opened terminal block {id}.")).into();
	};
	let started = Instant::now();
	Outcome::Wait(Wait {
		pane: id,
		started,
		deadline: started + PROMPT_WAIT,
		settle: Settle::Deadline,
		typing: Some((command.to_owned(), wait_of(args))),
	})
}

/// A call's `wait_ms`, at most [`MAX_WAIT`] (none: zero).
fn wait_of(args: &Value) -> Duration {
	args
		.get("wait_ms")
		.and_then(Value::as_u64)
		.map_or(Duration::ZERO, |ms| Duration::from_millis(ms).min(MAX_WAIT))
}

/// `run_command`.
fn run_command(app: &mut Tern, id: &str) -> Answer {
	let allowed = |c: &Command| !c.danger() && !FORBIDDEN.contains(c) && c.available(app);
	if let Some(command) = Command::from_id(id).filter(allowed) {
		command.run(app);
		return Answer::ok(format!("Ran {}.", command.label()));
	}
	let ids: Vec<String> = Command::ALL
		.into_iter()
		.filter(allowed)
		.map(|c| format!("{} ({})", c.id(), c.label()))
		.collect();
	Answer::err(format!("`{id}` is not a command Carly can run. Available: {}", ids.join(", ")))
}

/// The last `lines` lines of `pane`'s terminal (its exited program's, once
/// it ended), above them its history with `scrollback`; `None` for a block
/// without one.
fn screen_tail(pane: &Pane, lines: usize, scrollback: bool) -> Option<String> {
	let term = pane.term.as_ref().or(pane.ended.as_ref())?;
	Some(tail_of(&term.screen().capture(CaptureFormat::Text, scrollback), lines))
}

/// The last `lines` lines of `text`, a note of how many came before.
fn tail_of(text: &str, lines: usize) -> String {
	let all: Vec<&str> = text.trim_end().lines().collect();
	let skip = all.len().saturating_sub(lines);
	let mut out = String::new();
	if skip > 0 {
		let _ = writeln!(out, "[… {skip} earlier lines]");
	}
	out.push_str(&all[skip..].join("\n"));
	out
}

/// What identifies `pane`'s last finished command.
fn last_of(pane: &Pane) -> Option<(String, i32, Duration)> {
	pane
		.last
		.as_ref()
		.map(|Finished { line, status, took }| (line.clone(), *status, *took))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tails_note_what_they_leave_out() {
		assert_eq!(tail_of("a\nb\nc\n\n", 2), "[… 1 earlier lines]\nb\nc");
		assert_eq!(tail_of("a\nb", 5), "a\nb");
	}

	#[test]
	fn every_tool_has_an_object_schema_and_a_unique_name() {
		let tools = definitions();
		let mut names: Vec<&str> = tools.iter().map(|t| t.name).collect();
		names.sort_unstable();
		names.dedup();
		assert_eq!(names.len(), tools.len());
		for tool in &tools {
			assert_eq!(tool.parameters["type"], "object", "{}", tool.name);
			for required in tool.parameters["required"].as_array().into_iter().flatten() {
				let key = required.as_str().unwrap_or_default();
				assert!(tool.parameters["properties"].get(key).is_some(), "{}: {key}", tool.name);
			}
		}
	}
}
