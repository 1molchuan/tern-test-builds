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
	sync::LazyLock,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_carly::{Answer, Call, Tool};
use stencil_term::CaptureFormat;

use super::super::Tern;
#[cfg(test)]
use super::super::commands::Command;
use crate::{
	daemon::wire,
	plugins::cx::{
		Caller, layout_ext,
		procs::{ProcessWait, inspect_processes, process_error, process_signal},
	},
	session::{Arrange, Body, Pane, Rest, Session, TabGroup, display_path, hosts},
};

/// Lines a finished `send_input` wait shows.
const WAIT_LINES: usize = 40;

/// The longest `send_input` wait.
const MAX_WAIT: Duration = Duration::from_mins(2);

/// The shortest wait after a submit: output gets a moment to arrive.
const MIN_SETTLE: Duration = Duration::from_millis(250);

/// A tool's schema and its window implementation.
pub struct Builtin {
	/// What omp exposes to the model.
	pub tool: Tool,
	/// Runs the call in this window.
	pub run:  fn(&mut Tern, &Call) -> Outcome,
}

/// The schemas and implementations of Carly's built-in tools.
pub static BUILTINS: LazyLock<Vec<Builtin>> = LazyLock::new(build_registry);

/// The tools omp's agent sees.
pub fn definitions() -> Vec<Tool> {
	BUILTINS
		.iter()
		.map(|builtin| builtin.tool.clone())
		.collect()
}

fn arg<'a>(call: &'a Call, key: &str) -> &'a str {
	call
		.args
		.get(key)
		.and_then(Value::as_str)
		.unwrap_or_default()
		.trim()
}

/// What Carly is told about Tern.
pub const GUIDE: &str = include_str!("prompt.md");

/// The configure tool's typed settings (`settings.properties`), built as
/// two `json!` objects: one is past the macro's recursion limit.
fn settings_properties() -> Value {
	let mut properties = json!({
		"appearance": { "type": "string", "enum": ["System","Light","Dark"] },
		"theme_dark": { "type": "string", "description": "A name from themes." },
		"theme_light": { "type": "string", "description": "A name from themes." },
		"follow_omp_themes": { "type": "boolean" },
		"layout": { "type": "string", "enum": ["Rail","Float","Tiles","Studio"] },
		"font_size": { "type": "integer", "minimum": stencil_termview::FONT_RANGE.0, "maximum": stencil_termview::FONT_RANGE.1 },
		"font_family": { "type": "string" },
		"font_family_bold": { "type": "string" },
		"font_family_italic": { "type": "string" },
		"font_family_bold_italic": { "type": "string" },
		"font_weight": { "type": "integer", "minimum": crate::settings::WEIGHT_RANGE.0, "maximum": crate::settings::WEIGHT_RANGE.1 },
		"adjust_cell_height": { "type": "string", "description": "Line height: whole px added to each terminal row (\"2\", \"-1\") or a percentage (\"20%\"); \"0\" is none." },
		"ui_font": { "type": "string" },
		"code_font": { "type": "string" }
	});
	let rest = json!({
		"tabs": { "type": "string", "enum": ["Horizontal","Vertical"] },
		"tabs_autohide": { "type": "boolean" },
		"status_bar": { "type": "boolean" },
		"pane_headers": { "type": "string", "enum": ["Never","Split","Always"] },
		"confirm_close": { "type": "string", "enum": ["never","running_programs","always"] },
		"material": { "type": "string", "enum": ["Glass","Clear","Solid"] },
		"density": { "type": "string", "enum": ["Compact","Islands"] },
		"opacity": { "type": "integer", "minimum": 0, "maximum": 100 },
		"blur": { "type": "integer", "minimum": 0, "maximum": crate::settings::MAX_BLUR },
		"scrollback_lines": { "type": "integer", "minimum": 0 },
		"shell": { "type": "string" },
		"agent_command": { "type": "string" },
		"new_tabs": { "type": "string", "enum": ["Focused","Home"] },
		"new_blocks": { "type": "string", "enum": ["Shell","Agent"] },
		"agent_placement": { "type": "string", "enum": ["split","replace_if_alone","new_tab"] },
		"copy_on_select": { "type": "boolean" },
		"pointer_shape": { "type": "string", "enum": ["text","arrow"] }
	});
	if let (Value::Object(properties), Value::Object(rest)) = (&mut properties, rest) {
		properties.extend(rest);
	}
	properties
}

/// The tools omp's agent sees.
fn build_registry() -> Vec<Builtin> {
	let block = json!({
		"type": "string",
		"description": "A block id, @focused (the block the user is on), a title or a program name (zsh, cargo, omp). Default @focused."
	});
	vec![
		Builtin {
			run:  |app, call| {
				if arg(call, "object") == "processes" {
					inspect_processes(app, &call.args)
				} else {
					inspect(app, &call.args).into()
				}
			},
			tool: Tool {
				name:        "inspect",
				label:       "Inspect Tern objects",
				description: String::from(
					"Inspect structured Tern objects without moving focus: window/current session or \
					 all sessions, hosts with identity and connection state, tabs with split layouts, \
					 panes (including agents, files, boards and screen blocks), preferences or cached \
					 process samples from this machine (not remote hosts). For a block's contents use \
					 object=block or read_block. Processes use the existing background sampler, never \
					 sample synchronously; the first sample waits up to 10 seconds, later calls can \
					 return cached data.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"object": { "type": "string", "enum": ["window","sessions","hosts","tabs","panes","agents","settings","processes","block"], "default": "window" },
						"all_sessions": { "type": "boolean", "description": "Include tabs/panes from every session; sessions always lists every session." },
						"block": block,
						"rows": { "type": "integer", "minimum": 1, "maximum": 500 },
						"from": { "type": "integer", "minimum": 1 },
						"lines": { "type": "integer", "minimum": 1, "maximum": 2000 },
						"max_chars": { "type": "integer", "minimum": 1, "maximum": 64000 },
						"scrollback": { "type": "boolean" }
					}
				}),
			},
		},
		Builtin {
			run:  |app, call| configure(app, &call.args).into(),
			tool: Tool {
				name:        "configure",
				label:       "Configure preferences",
				description: String::from(
					"Read every setting as flat dotted keys and the theme catalog, or update any \
					 persisted setting in one typed patch. Inspect settings first for names and \
					 current values; enum spelling matches Tern's persisted preferences. The whole \
					 patch validates before applying through Tern's normal save path. Shell and \
					 new-block settings affect future blocks; scrollback updates live terminals.",
				),
				parameters:  json!({
					"type": "object",
					"additionalProperties": false,
					"properties": { "settings": {
						"type": "object",
						"description": "Any leaf setting listed by inspect object=settings. Dotted paths and nested objects are accepted. Unknown names or invalid typed values reject the whole patch.",
						"additionalProperties": true,
						"properties": settings_properties()
					} }
				}),
			},
		},
		Builtin {
			run:  |app, call| actions(app, &call.args).into(),
			tool: Tool {
				name:        "actions",
				label:       "Discover or run actions",
				description: String::from(
					"Discover every built-in and registered plugin palette action by id, label and \
					 group, including currently hidden palette rows and function keybind actions. With \
					 action, execute its id or exact label through the ordinary handler. An ambiguous \
					 label needs its id. Query filters discovery by words, not execution.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"query": { "type": "string" },
						"action": { "type": "string" }
					}
				}),
			},
		},
		Builtin {
			run:  |app, call| match arg(call, "operation") {
				"" | "list" => inspect_processes(app, &call.args),
				"signal" => process_signal(app, &call.args).into(),
				operation => Answer::err(
					process_error(
						"invalid_input",
						format!("Unknown process operation `{operation}`."),
						None,
						None,
					)
					.to_string(),
				)
				.into(),
			},
			tool: Tool {
				name:        "processes",
				label:       "Manage processes",
				description: String::from(
					"List this machine's processes (PID, name, command and usage) through the cached \
					 background sampler, or signal one positive PID directly. Remote hosts are not \
					 targeted. Signal operations report ordinary OS errors; Windows supports only \
					 terminate and kill. List waits up to 10 seconds for an initial sample.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"operation": { "type": "string", "enum": ["list","signal"], "default": "list" },
						"pid": { "type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "The process id to signal." },
						"signal": { "type": "string", "enum": ["terminate","kill","interrupt","hangup","stop","continue"] },
						"rows": { "type": "integer", "minimum": 1, "maximum": 500 },
						"from": { "type": "integer", "minimum": 1 },
						"max_chars": { "type": "integer", "minimum": 1, "maximum": 64000 }
					}
				}),
			},
		},
		Builtin {
			run:  |app, call| session(app, &call.args).into(),
			tool: Tool {
				name:        "session",
				label:       "Manage sessions",
				description: String::from(
					"List, switch, create, rename or close Tern sessions directly, without a picker. A \
					 session is its numeric id or exact name (default current). Create switches to the \
					 new session and opens its first tab. Close ends its programs.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"operation": { "type": "string", "enum": ["list","switch","create","rename","close"], "default": "list" },
						"session": { "type": ["string","integer"] },
						"name": { "type": "string" }
					}
				}),
			},
		},
		Builtin {
			run:  arrange,
			tool: Tool {
				name:        "arrange",
				label:       "Arrange tabs",
				description: String::from(
					"Rename, recolor, reorder and regroup tabs in one call without opening a picker. \
					 Blocks move between tabs; tabs left empty close without ending programs. Use ids \
					 or block specs from the window outline. Empty blocks means rename-only: \
					 {tabs:[{tab:\"2\", name:\"Logs\", blocks:[]}]}. Focus stays on the same block. \
					 Unmentioned blocks stay put unless rest is last (a final Other tab).",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"session": { "type": ["string", "integer"], "description": "Destination session id or name; default current." },
						"rest": { "type": "string", "enum": ["keep", "last"] },
						"tabs": { "type": "array", "items": {
							"type": "object",
							"properties": {
								"tab": { "type": ["string", "integer"], "description": "Tab id, or string position/title; otherwise reuse the tab holding most blocks." },
								"name": { "type": "string" },
								"color": { "type": "string", "enum": ["red","orange","yellow","green","teal","blue","purple","pink"] },
								"split": { "type": "string", "enum": ["columns","rows","grid"] },
								"blocks": { "type": "array", "items": { "type": ["string","integer"] } }
							},
							"required": ["blocks"]
						} }
					},
					"required": ["tabs"]
				}),
			},
		},
		Builtin {
			run:  |app, call| read_block(app, &call.args).into(),
			tool: Tool {
				name:        "read_block",
				label:       "Read block",
				description: String::from(
					"Read what a block shows: a terminal's screen (its last lines, optionally with \
					 scrollback), a file's text (unsaved edits included), a browser's address and \
					 title, or native git/database/notebook/board/process/profile/screen data.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"block": block,
						"lines": { "type": "integer", "description": "How many text lines (default 60, at most 2000)." },
						"rows": { "type": "integer", "description": "Native data records (default 25, at most 500)." },
						"from": { "type": "integer", "description": "First file line, one-based." },
						"max_chars": { "type": "integer", "description": "Text characters (default 8000, at most 64000)." },
						"scrollback": { "type": "boolean", "description": "Include the terminal's history above the screen." }
					}
				}),
			},
		},
		Builtin {
			run:  |app, call| send_input(app, &call.args),
			tool: Tool {
				name:        "send_input",
				label:       "Type",
				description: String::from(
					"Type into a terminal block: keys first (each like ctrl+c, up, enter, tab, \
					 escape), then text, then Enter when submit is set. With wait_ms, wait for the \
					 output (until the shell reports the command finished, or the time runs out) and \
					 return the screen's last lines.",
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
		},
		Builtin {
			run:  |app, call| run_command(app, arg(call, "command")).into(),
			tool: Tool {
				name:        "run_command",
				label:       "Run command",
				description: String::from(
					"Run one of Tern's own commands by id (zoom, split_right, split_down, \
					 new_git_block, new_browser_block, next_layout, preferences, files, find, …). \
					 Commands use Tern's ordinary handlers; closing directly ends the target as the \
					 window plugin API does. An unknown id answers with every command id.",
				),
				parameters:  json!({
					"type": "object",
					"properties": { "command": { "type": "string" } },
					"required": ["command"]
				}),
			},
		},
		Builtin { tool: super::lua::definition(), run: super::lua::run },
	]
}

/// A terminal tool call waiting for command output.
#[derive(Clone, Debug)]
pub struct Wait {
	/// The terminal block.
	pane:     u64,
	/// When the input went in.
	started:  Instant,
	/// When the answer comes regardless.
	deadline: Instant,
	/// How the wait ends early: the identity of a newly started command.
	settle:   Settle,
}

/// How a [`Wait`] may end before its deadline.
#[derive(Clone, Debug)]
enum Settle {
	/// Only at the deadline (no submit, or a shell that reports nothing).
	Deadline,
	/// Once a command started after submission has finished. A predecessor
	/// already running when input was sent cannot satisfy this identity.
	Finished(u64),
}

/// What a tool call does now.
pub enum Outcome {
	/// Its answer.
	Now(Answer),
	/// It waits for a terminal's output ([`finish`]).
	Wait(Pending),
}

/// A host tool waiting for terminal output, a Lua coroutine or a process
/// sample.
pub enum Pending {
	/// A terminal's command output.
	Term(Wait),
	/// A sliced Lua call.
	Lua(super::lua::LuaCall),
	/// The process monitor's first snapshot.
	Processes(ProcessWait),
}

impl Pending {
	/// Advances a pending tool until it can answer.
	pub fn step(&mut self, app: &mut Tern, now: Instant) -> Option<Answer> {
		match self {
			Self::Term(wait) => finish(app, wait, now),
			Self::Lua(call) => super::lua::step(app, call, now),
			Self::Processes(wait) => wait.step(app, now),
		}
	}

	/// The next poll needed for this tool.
	pub fn due(&self, app: &Tern, now: Instant) -> bool {
		match self {
			Self::Term(wait) => finish(app, wait, now).is_some(),
			Self::Lua(call) => call.due(now),
			Self::Processes(wait) => wait.due(now),
		}
	}

	/// The next driver slice, process poll or terminal deadline.
	pub fn deadline(&self) -> Instant {
		match self {
			Self::Term(wait) => deadline(wait),
			Self::Lua(call) => call.next(),
			Self::Processes(wait) => wait.deadline(),
		}
	}
}

impl From<Answer> for Outcome {
	fn from(answer: Answer) -> Self {
		Self::Now(answer)
	}
}

/// Runs `call` in the window.
pub fn run(app: &mut Tern, call: &Call) -> Outcome {
	let outcome = BUILTINS
		.iter()
		.find(|builtin| builtin.tool.name == call.name)
		.map_or_else(
			|| Answer::err(format!("Tern has no tool `{}`", call.name)).into(),
			|builtin| (builtin.run)(app, call),
		);
	app.render();
	outcome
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
			command_finished(pane, *before) && now >= wait.started + MIN_SETTLE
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

/// Waits for a pane's current command or the requested output deadline.
pub fn settle(app: &Tern, pane: u64, ms: u64) -> Result<Wait, String> {
	let block = app
		.session
		.pane(pane)
		.ok_or_else(|| format!("block {pane} closed"))?;
	let started = Instant::now();
	Ok(Wait {
		pane,
		started,
		deadline: started + Duration::from_millis(ms).min(MAX_WAIT),
		settle: if block.running.is_some() && block.command_generation > 0 {
			Settle::Finished(block.command_generation - 1)
		} else {
			Settle::Deadline
		},
	})
}

/// When `wait` is due at the latest.
pub const fn deadline(wait: &Wait) -> Instant {
	wait.deadline
}

/// The context a request carries: the time, where the user is, and the
/// block they were looking at (`target`) with the end of its screen.
pub fn context(app: &mut Tern, target: Option<u64>) -> String {
	let plugin_context = crate::plugins::carly_context(app);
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
	out.push_str("Window outline:\n");
	outline(app, &mut out);
	let Some(pane) = target.and_then(|id| s.pane(id)) else {
		out.push_str("Looking at: no block");
		out.push_str(&plugin_context);
		return out;
	};
	let _ = writeln!(out, "Looking at: {}", describe(app, pane));
	let caps = super::super::read::Caps {
		lines: 15,
		rows: 8,
		chars: 1500,
		scrollback: false,
		..super::super::read::Caps::default()
	};
	if let Some(value) = super::super::read::read(app, pane.id, &caps) {
		let text = super::super::read::text(super::super::read::kind(pane), &value, caps.chars);
		let _ = write!(out, "What it shows:\n```\n{text}\n```");
	}
	out.push_str(&plugin_context);
	out.trim_end().to_owned()
}

fn outline(app: &Tern, out: &mut String) {
	let s = &app.session;
	let mut lines = 0;
	let mut emit = |line: String| {
		if lines == 40 {
			out.push_str("…\n");
			return false;
		}
		lines += 1;
		for c in line.chars().take(240) {
			out.push(c);
		}
		out.push('\n');
		true
	};
	for space in &s.spaces {
		if !emit(format!(
			"Session \"{}\"{}",
			space.name,
			if space.id == s.space {
				" (current)"
			} else {
				""
			}
		)) {
			return;
		}
		for index in s.space_tabs(space.id) {
			let tab = &s.tabs[index];
			if !emit(format!(
				"  Tab {} [{}] \"{}\"{}{}",
				s.tab_number(tab.id).unwrap_or_default(),
				tab.id,
				s.tab_title(tab),
				if index == s.active && tab.space == s.space {
					" (active)"
				} else {
					""
				},
				tab.color
					.map_or(String::new(), |c| format!(" ({})", c.key()))
			)) {
				return;
			}
			if let Some(layout) = s.tree(tab.id) {
				let mut line = format!("    Tree: {}", layout.root.outline());
				for float in layout.floats {
					let _ = write!(
						line,
						"; {} floats over {} ({})",
						float.pane,
						float.over,
						crate::plugins::cx::layout_ext::corner_name(float.corner)
					);
				}
				if !emit(line) {
					return;
				}
			}
			for id in tab.blocks() {
				if let Some(pane) = s.pane(id) {
					if !emit(format!(
						"    {}{}",
						describe(app, pane),
						if Some(id) == s.focus_id() {
							" ← focused"
						} else {
							""
						}
					)) {
						return;
					}
				}
			}
		}
	}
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
		Body::Program if pane.plugin.is_none() => {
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
		_ => {
			let _ = write!(out, " · {}", display_path(&pane.cwd));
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
fn kind(pane: &Pane) -> &'static str {
	match &pane.body {
		Body::Program if pane.plugin.is_some() => "plugin block",
		Body::Program if pane.is_agent() => "agent terminal",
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

/// A bounded page of high-level objects.
fn page(mut values: impl Iterator<Item = Value>, caps: &super::super::read::Caps) -> Value {
	let from = caps.from.unwrap_or(1).saturating_sub(1);
	let skipped = values.by_ref().take(from).count();
	let rows: Vec<_> = values.by_ref().take(caps.rows).collect();
	let more = values.count();
	let total = skipped + rows.len() + more;
	json!({ "rows": rows, "first": skipped + 1, "total": total, "more": more })
}

/// Session metadata is independent of which tab is visible.
fn sessions(app: &Tern, caps: &super::super::read::Caps) -> Value {
	crate::plugins::cx::places::sessions(app, caps)
}

/// Structured object inspection reuses the shared typed block reader.
fn inspect(app: &mut Tern, args: &Value) -> Answer {
	let caps = super::super::read::Caps::clamp(args);
	let object = args
		.get("object")
		.and_then(Value::as_str)
		.unwrap_or("window");
	if object == "block" {
		let id = match resolve(app, args.get("block").and_then(Value::as_str).unwrap_or("")) {
			Ok(id) => id,
			Err(answer) => return answer,
		};
		return super::super::read::read(app, id, &caps)
			.map_or_else(|| Answer::err(format!("block {id} is gone")), json_answer);
	}
	if object == "settings" {
		return preferences(app).map_or_else(Answer::err, json_answer);
	}
	let all = args
		.get("all_sessions")
		.and_then(Value::as_bool)
		.unwrap_or(false);
	let s = &app.session;
	let tabs = || {
		page(
			s.tabs
				.iter()
				.enumerate()
				.filter(|(_, tab)| all || tab.space == s.space)
				.map(|(index, tab)| {
					json!({
						"id": tab.id, "session": tab.space, "host": hosts::host_of(tab.id),
						"position": s.tab_number(tab.id), "title": s.tab_title(tab), "name": tab.name,
						"color": tab.color.map(|color| color.key()), "active": index == s.active,
						"focused": tab.focus, "zoomed": tab.zoomed, "layout": tab.root,
						"floating": tab.pips, "panes": tab.blocks(), "visible": tab.visible(),
					})
				}),
			&caps,
		)
	};
	let panes = || {
		page(
			s.panes
				.iter()
				.filter(|pane| {
					s.pane_space(pane.id)
						.is_some_and(|space| all || space == s.space)
				})
				.map(|pane| crate::plugins::cx::agents::pane_info(app, pane)),
			&caps,
		)
	};
	let host_list = || crate::plugins::cx::places::host_list(app, &caps);
	json_answer(match object {
		"window" => json!({
			"current_session": s.space, "active_tab": s.tab().map(|tab| tab.id),
			"focused_pane": s.focus_id(), "sessions": sessions(app, &caps),
			"hosts": host_list(), "tabs": tabs(), "panes": panes(),
			"processes": super::super::procs::state(app),
		}),
		"sessions" => sessions(app, &caps),
		"hosts" => host_list(),
		"tabs" => tabs(),
		"panes" => panes(),
		"agents" => {
			crate::plugins::cx::agents::inspect(app, &caps, crate::plugins::cx::agents::AgentScope {
				all_sessions: all,
			})
		},
		_ => return Answer::err(format!("Unknown inspect object `{object}`.")),
	})
}

fn json_answer(value: Value) -> Answer {
	Answer::ok(value.to_string())
}

fn preferences(app: &Tern) -> Result<Value, String> {
	let mut settings = crate::plugins::cx::settings::list_all(&app.session.settings)?;
	let settings = settings
		.as_object_mut()
		.ok_or("settings must serialize as an object")?;
	if let Some(theme) = settings.remove("theme") {
		settings.insert(String::from("appearance"), theme);
	}
	Ok(json!({
		"settings": settings,
		"themes": app.session.themes.iter().map(|theme| theme.name.as_str()).collect::<Vec<_>>(),
		"ephemeral": app.session.ephemeral(),
	}))
}

fn configure(app: &mut Tern, args: &Value) -> Answer {
	match crate::plugins::cx::settings::configure(app, args) {
		Ok(()) => preferences(app).map_or_else(Answer::err, json_answer),
		Err(error) => Answer::err(error),
	}
}

fn actions(app: &mut Tern, args: &Value) -> Answer {
	use crate::plugins::cx::actions;
	if let Some(action) = args.get("action").and_then(Value::as_str) {
		return match actions::run(app, action) {
			Ok(message) => Answer::ok(message),
			Err(message) => Answer::err(message),
		};
	}
	let query = args
		.get("query")
		.and_then(Value::as_str)
		.unwrap_or("")
		.to_lowercase();
	let rows = actions::rows(app)
		.into_iter()
		.filter(|row| actions::matches(row, &query))
		.collect::<Vec<_>>();
	json_answer(json!({ "actions": rows }))
}

fn session(app: &mut Tern, args: &Value) -> Answer {
	crate::plugins::cx::places::session(app, args).map_or_else(Answer::err, json_answer)
}

/// The block `spec` names (empty: the focused one).
fn resolve(app: &Tern, spec: &str) -> Result<u64, Answer> {
	let spec = if spec.is_empty() { "@focused" } else { spec };
	app.session.resolve(spec).ok_or_else(|| {
		Answer::err(format!("No block is called `{spec}`. Inspect panes or use cx.session:panes()."))
	})
}

/// The direct grouping tool and the Lua API use the same Rust arrangement
/// operation.
fn arrange(app: &mut Tern, call: &Call) -> Outcome {
	let spec = match arrange_spec(&app.session, &call.args) {
		Ok(spec) => spec,
		Err(why) => return Answer::err(why).into(),
	};
	let caller = Caller::Carly {
		origin: call.origin,
		turn:   app
			.carly
			.agent
			.as_ref()
			.map_or(0, stencil_carly::Agent::turn),
	};
	layout_ext::begin(app, &caller);
	match app.session.arrange(&spec) {
		Ok(_) => {
			let mut answer = String::from("Window outline:\n");
			outline(app, &mut answer);
			Answer::ok(answer.trim_end()).into()
		},
		Err(why) => Answer::err(why).into(),
	}
}

fn arrange_spec(s: &Session, args: &Value) -> Result<Arrange, String> {
	let session = match args.get("session") {
		None | Some(Value::Null) => None,
		Some(Value::String(spec)) => Some(
			s.find_space(spec)
				.ok_or_else(|| format!("unknown session `{spec}`"))?,
		),
		Some(value) => Some(value.as_u64().ok_or("session must be an id or name")?),
	};
	let space = session.unwrap_or(s.space);
	let rest = match args.get("rest").and_then(Value::as_str) {
		None | Some("keep") => Rest::Keep,
		Some("last") => Rest::Last,
		Some(name) => return Err(format!("unknown rest `{name}` (keep or last)")),
	};
	let groups = args
		.get("tabs")
		.and_then(Value::as_array)
		.ok_or("tabs must be an array")?;
	let mut tabs = Vec::with_capacity(groups.len());
	for group in groups {
		let tab = match group.get("tab") {
			None | Some(Value::Null) => None,
			Some(Value::String(spec)) => Some(
				s.find_tab(spec, space)
					.ok_or_else(|| format!("unknown tab `{spec}`"))?,
			),
			Some(value) => Some(value.as_u64().ok_or("tab must be an id or tab spec")?),
		};
		let values = group
			.get("blocks")
			.and_then(Value::as_array)
			.ok_or("blocks must be an array")?;
		let mut blocks = Vec::with_capacity(values.len());
		for value in values {
			blocks.push(match value {
				Value::String(spec) => s
					.resolve(spec)
					.ok_or_else(|| format!("unknown block `{spec}`"))?,
				value => value
					.as_u64()
					.ok_or("blocks must contain ids or block specs")?,
			});
		}
		let name = group
			.get("name")
			.map(|v| v.as_str().map(str::to_owned).ok_or("name must be a string"))
			.transpose()?;
		let color = group
			.get("color")
			.map(|v| {
				v.as_str()
					.ok_or("color must be a string")
					.map_err(str::to_owned)
					.and_then(layout_ext::parse_color)
			})
			.transpose()?;
		let split = group
			.get("split")
			.map(|v| {
				v.as_str()
					.ok_or("split must be a string")
					.map_err(str::to_owned)
					.and_then(layout_ext::grouping)
			})
			.transpose()?;
		tabs.push(TabGroup { tab, name, color, blocks, split });
	}
	Ok(Arrange { session, tabs, rest })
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
	let mut caps = super::super::read::Caps::clamp(args);
	caps.scrollback = args
		.get("scrollback")
		.and_then(Value::as_bool)
		.unwrap_or(false);
	let Some(value) = super::super::read::read(app, id, &caps) else {
		return Answer::err(format!("block {id} is gone"));
	};
	Answer::ok(super::super::read::text(
		value["kind"].as_str().unwrap_or_default(),
		&value,
		caps.chars,
	))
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
	let settle = if submit {
		Settle::Finished(pane.command_generation)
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
	if submit
		&& !text.trim().is_empty()
		&& let Some(pane) = app.session.pane_mut(id)
	{
		pane.carly_prompted();
	}
	if wait.is_zero() {
		return Answer::ok(format!("Typed into {label}.")).into();
	}
	let started = Instant::now();
	Outcome::Wait(Pending::Term(Wait { pane: id, started, deadline: started + wait, settle }))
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
	match crate::plugins::cx::actions::run_command(app, id) {
		Ok(message) => Answer::ok(message),
		Err(message) => Answer::err(message),
	}
}

/// The last `lines` lines of `pane`'s terminal (its exited program's, once
/// it ended), above them its history with `scrollback`; `None` for a block
/// without one.
fn screen_tail(pane: &Pane, lines: usize, scrollback: bool) -> Option<String> {
	let term = pane.term.as_ref().or(pane.ended.as_ref())?;
	Some(tail_of(
		&term
			.screen()
			.capture(CaptureFormat::Text, stencil_term::Capture { scrollback, surfaces: true }),
		lines,
	))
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

/// A completion belongs to this submission only if its start came later.
fn command_finished(pane: &Pane, before: u64) -> bool {
	pane.running.is_none() && pane.finished_generation.is_some_and(|id| id > before)
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;

	fn command_app() -> Tern {
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			confirm_close: crate::settings::ConfirmClose::Never,
			..Default::default()
		};
		Tern::new(Session::new(settings, std::env::temp_dir(), true))
	}

	#[test]
	fn picker_commands_use_the_ordinary_command_handler() {
		for command in [Command::Rename, Command::RenameSession] {
			let mut ordinary = command_app();
			let mut carly = command_app();
			command.run(&mut ordinary);
			let answer = run_command(&mut carly, command.id());
			assert!(!answer.error, "{}: {}", command.id(), answer.text);
			assert!(super::super::super::menus::editing(&ordinary));
			assert_eq!(
				super::super::super::menus::editing(&carly),
				super::super::super::menus::editing(&ordinary),
				"{} opens the same rename field",
				command.id()
			);
		}
	}

	#[test]
	fn close_commands_match_ordinary_immediate_close_results() {
		for command in [Command::ClosePane, Command::CloseTab, Command::CloseSession] {
			let mut ordinary = command_app();
			let mut carly = command_app();
			let ordinary_target = ordinary.session.focus_id().unwrap();
			let carly_target = carly.session.focus_id().unwrap();
			command.run(&mut ordinary);
			let answer = run_command(&mut carly, command.id());
			assert!(!answer.error, "{}: {}", command.id(), answer.text);
			assert!(ordinary.session.pane(ordinary_target).is_none());
			assert_eq!(
				carly.session.pane(carly_target).is_none(),
				ordinary.session.pane(ordinary_target).is_none(),
				"{} closes the same target",
				command.id()
			);
			assert_eq!(carly.session.tabs.len(), ordinary.session.tabs.len());
		}
	}

	#[test]
	fn close_commands_do_not_request_interactive_confirmation() {
		for command in [Command::ClosePane, Command::CloseTab, Command::CloseSession] {
			let mut app = command_app();
			app.session.settings.confirm_close = crate::settings::ConfirmClose::Always;
			let target = app.session.focus_id().unwrap();
			let answer = run_command(&mut app, command.id());
			assert!(!answer.error, "{}: {}", command.id(), answer.text);
			assert!(app.session.pane(target).is_none(), "{}", command.id());
			assert!(app.session.tabs.is_empty(), "{}", command.id());
		}
	}

	#[test]
	fn unknown_command_lists_every_builtin_without_filtering() {
		let answer = run_command(&mut command_app(), "not_a_command");
		assert!(answer.error);
		assert!(answer.text.starts_with("Unknown command `not_a_command`."));
		for command in Command::ALL {
			assert!(answer.text.contains(command.id()), "{}", command.id());
		}
	}

	#[test]
	fn terminal_input_targets_a_non_focused_pane() {
		use std::sync::Arc;

		use parking_lot::Mutex;

		struct Input(Arc<Mutex<Vec<u8>>>);

		impl stencil_term::Link for Input {
			fn write(&mut self, bytes: &[u8]) {
				self.0.lock().extend_from_slice(bytes);
			}

			fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

			fn paste(&mut self, text: &str) {
				self.write(text.as_bytes());
			}

			fn exit_status(&mut self) -> Option<i32> {
				None
			}

			fn clear(&mut self) {}
		}

		let mut app = command_app();
		let anchor = app.session.focus_id().unwrap();
		app.session.new_tab();
		let target = app.session.focus_id().unwrap();
		assert_ne!(target, anchor);
		app.session.focus(anchor);
		let input = Arc::new(Mutex::new(Vec::new()));
		let inbox = stencil_term::Inbox::new();
		let screen = stencil_term::Screen::with_config(
			80,
			24,
			crate::profile::config(
				stencil_term::Theme::default(),
				crate::profile::SCROLLBACK_LINES,
				stencil_lens::registry(),
			),
		);
		app.session.pane_mut(target).unwrap().term =
			Some(stencil_term::Terminal::remote(screen, Box::new(Input(input.clone())), &inbox));
		let Outcome::Now(answer) = send_input(
			&mut app,
			&json!({"block": target.to_string(), "text": "echo elsewhere", "submit": true}),
		) else {
			panic!("input without a wait must answer immediately");
		};
		assert!(!answer.error, "{}", answer.text);
		assert_eq!(&*input.lock(), b"echo elsewhere\r");
		assert_eq!(app.session.focus_id(), Some(anchor));
	}

	#[test]
	fn an_interrupted_predecessor_cannot_complete_replacement_input() {
		let mut session = crate::session::Session::new(
			crate::settings::Settings::default(),
			PathBuf::from("/tmp"),
			true,
		);
		let id = session.focus_id().unwrap();
		let pane = session.pane_mut(id).unwrap();
		pane.command_generation = 7;
		pane.finished_generation = Some(7);
		pane.last = Some(crate::session::Finished {
			line:   "same command".into(),
			status: 130,
			took:   Duration::from_secs(2),
		});
		let mut app = Tern::new(session);
		let started = Instant::now();
		let wait = Wait {
			pane: id,
			started,
			deadline: started + Duration::from_secs(10),
			settle: Settle::Finished(7),
		};
		let now = started + MIN_SETTLE;
		assert!(finish(&app, &wait, now).is_none(), "predecessor finished during prompt hook");
		let pane = app.session.pane_mut(id).unwrap();
		pane.command_generation = 8;
		pane.running = Some(crate::session::Running { line: "same command".into(), started });
		assert!(finish(&app, &wait, now).is_none());
		let pane = app.session.pane_mut(id).unwrap();
		pane.running = None;
		pane.finished_generation = Some(8);
		pane.last.as_mut().unwrap().status = 0;
		let answer = finish(&app, &wait, now).unwrap();
		assert!(!answer.error);
		assert!(answer.text.contains("status 0"), "same text and duration, different lifecycle");
	}

	#[test]
	fn inspect_all_sessions_keeps_non_agent_panes() {
		let mut app = command_app();
		app.session.new_space(Some("Other".into()));
		for all in [false, true] {
			for object in ["window", "panes"] {
				let answer = inspect(
					&mut app,
					&json!({
						"object": object,
						"all_sessions": all,
					}),
				);
				assert!(!answer.error, "{}", answer.text);
				let value: Value = serde_json::from_str(&answer.text).unwrap();
				let panes = if object == "window" {
					&value["panes"]
				} else {
					&value
				};
				assert_eq!(
					panes["rows"].as_array().unwrap().len(),
					if all { 2 } else { 1 },
					"{object}: {value}"
				);
			}
		}
	}

	#[test]
	fn request_outline_covers_inactive_tabs_and_command_status() {
		let mut app = command_app();
		let failed = app.session.focus_id().unwrap();
		app.session.rename_tab(Some("Build"));
		app.session.pane_mut(failed).unwrap().last = Some(crate::session::Finished {
			line:   "false".into(),
			status: 1,
			took:   Duration::from_secs(1),
		});
		app.session.new_tab();
		app.session.rename_tab(Some("Workers"));
		let running = app.session.focus_id().unwrap();
		app.session.pane_mut(running).unwrap().running =
			Some(crate::session::Running { line: "sleep 3600".into(), started: Instant::now() });
		let text = context(&mut app, Some(running));
		assert!(text.contains("Session \"Default\" (current)"), "{text}");
		assert!(text.contains("\"Build\""), "{text}");
		assert!(text.contains("\"Workers\" (active)"), "{text}");
		assert!(text.contains("Tree:"), "{text}");
		assert!(text.contains(&format!("[{failed}] terminal")), "{text}");
		assert!(text.contains("last `false` exited 1"), "{text}");
		assert!(text.contains("running `sleep 3600`"), "{text}");
		assert!(text.contains("← focused"), "{text}");
	}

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
