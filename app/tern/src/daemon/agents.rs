//! `tern agents`: a window's agents as its plugins see them
//! ([`super::cli`] reads the command line and prints).
//!
//! What an agent's conversation shows lives in the window, not in the
//! daemon: whether it waits for input, its model, its last message, its
//! transcript. So every verb asks the window, with the `agents` world
//! commands (`crate::view::sessworld`) over the control relay
//! ([`Script::control`]), and reads the fields of the reply line. The rows
//! are `cx.agents:list()`'s, with the window's key added as `window`.

pub(crate) mod mcp;

use std::{
	fmt::{self, Write as _},
	io, process,
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_i18n::{Arg, tr};
use stencil_window::grammar::quoted;

use super::script::{Script, spell_window};
use crate::{plugins::cx::agents::WaitFacts, session::orchestration::PS5_PIPE};

/// Delivery within a task. Older callers omit it and use the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SendMode {
	Queue,
	Steer,
}

/// One operation per relay line. The pane is resolved by the receiving window.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
	Hosts,
	Start {
		agent:  String,
		host:   Option<String>,
		cwd:    Option<String>,
		title:  Option<String>,
		prompt: String,
		watch:  bool,
	},
	Tasks {
		parent: Option<String>,
	},
	Read(String),
	/// The chat's last `turns` turns, prompts and replies.
	History {
		spec:  String,
		turns: u16,
	},
	Send {
		spec:      String,
		prompt:    String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		delivery:  Option<SendMode>,
		interrupt: bool,
		watch:     bool,
	},
	Answer {
		spec:    String,
		/// The request it is for, as [`Self::Read`] names it. An older command
		/// names none, which answers nothing.
		#[serde(default)]
		request: String,
		reply:   Answer,
	},
	Watch {
		spec: String,
		on:   bool,
	},
	Cancel(String),
	/// Changes the model of its agent.
	Model {
		spec:  String,
		model: String,
	},
	/// Puts an ended task away, its chat with it.
	Archive(String),
}

impl Operation {
	/// Fails when it leaves blank what it needs or was given.
	pub(crate) fn check(&self) -> Result<(), String> {
		let filled = |value: &str, what: &str| {
			if value.trim().is_empty() {
				Err(format!("expected {what}"))
			} else {
				Ok(())
			}
		};
		let reference = |spec: &str| filled(spec, "a task or chat reference");
		let prompted = |prompt: &str| filled(prompt, "a non-empty prompt");
		match self {
			Self::Hosts => Ok(()),
			Self::Start { agent, host, cwd, title, prompt, watch: _ } => {
				filled(agent, "an agent ID")?;
				for (value, what) in [(host, "a host"), (cwd, "a directory"), (title, "a title")] {
					value.as_ref().map_or(Ok(()), |value| filled(value, what))?;
				}
				prompted(prompt)
			},
			Self::Tasks { parent } => parent.as_deref().map_or(Ok(()), reference),
			Self::Send { interrupt: true, delivery: Some(_), .. } => {
				Err("choose only one of queue, steer or interrupt".into())
			},
			Self::Send { spec, prompt, .. } => reference(spec).and_then(|()| prompted(prompt)),
			Self::Answer { spec, reply: Answer::Option(reply) | Answer::Text(reply), .. } => {
				reference(spec).and_then(|()| filled(reply, "an answer"))
			},
			Self::Model { spec, model } => reference(spec).and_then(|()| filled(model, "a model")),
			Self::History { spec, turns } => reference(spec).and_then(|()| {
				if *turns == 0 {
					Err(String::from("expected at least one turn"))
				} else {
					Ok(())
				}
			}),
			Self::Read(spec) | Self::Watch { spec, .. } | Self::Cancel(spec) | Self::Archive(spec) => {
				reference(spec)
			},
		}
	}
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
	Option(String),
	Text(String),
}

impl Answer {
	/// The one of the two that is given; none when both or neither are.
	pub(crate) fn one_of(option: Option<String>, text: Option<String>) -> Option<Self> {
		match (option, text) {
			(Some(id), None) => Some(Self::Option(id)),
			(None, Some(text)) => Some(Self::Text(text)),
			_ => None,
		}
	}
}

const GUIDE: &str = r#"Run "$TERN_EXE" agents from your own agent pane.
In PowerShell use & "$env:TERN_EXE" agents, in cmd use "%TERN_EXE%" agents.
Append --json for structured output.
  hosts
  start --agent ID [--host H] [--cwd DIR] [--title T] [--watch] PROMPT
  tasks [--parent REF]
  read REF [--turns N]
  send REF [--queue | --steer | --interrupt] [--watch] TEXT
  answer REF --request ID (--option ID | --text T)
  watch REF | unwatch REF | cancel REF | archive REF
  model REF MODEL
  mcp (serves these commands as MCP tools over stdio)
Use - for PROMPT or TEXT to read stdin. Use a task ID or chat reference as REF.
Send queues by default (--queue). Use --steer to insert a message into a running task or chat.
Use --interrupt to stop your task's turn first. Approval requests in a chat you join stay with its user.
After dispatching with --watch, end your turn and do not poll.
You will be woken when the task finishes. Read the result with "$TERN_EXE" agents read REF.
Read shows the last reply; with --turns N, the prompts and replies of the last N turns.
Archive a finished task once you need nothing more of it: that closes its chat.
Model changes what the task's agent runs on, from its next turn if one is under way.
Before you answer, read all of the request: answer takes the request ID read shows, and
only for that request. One marked [incomplete] can only be denied here. An option marked
[only the user] is not yours to give.
Use hosts to check availability and persistence. Its first column is what --host takes."#;

/// How to use `tern agents`, for an agent on this machine: a `windows` one
/// or not.
pub(crate) fn guide(windows: bool) -> String {
	let mut guide = String::from(GUIDE);
	if windows {
		let _ = write!(guide, "\n{PS5_PIPE}");
	}
	guide
}

fn operation_line(pane: Option<u64>, op: &Operation) -> io::Result<String> {
	let request = serde_json::to_string(&(pane, op))?;
	Ok(format!("agents operate {}", fmt::from_fn(|f| quoted(f, &request))))
}

pub(crate) fn operate(script: &Script, op: &Operation) -> io::Result<Value> {
	let pane = super::script::socket().and_then(|socket| super::script::pane_here(&socket));
	// Older daemons can relay commands without advertising their targets.
	let away = script
		.window_keys()
		.is_ok_and(|keys| !keys.iter().any(|key| key == script.key()));
	let mut reply = if away {
		// No window of this machine: one on another may show the pane, and
		// takes operations, never commands.
		if !script.relays_delegates() {
			return Err(io::Error::new(
				io::ErrorKind::NotConnected,
				tr!("daemon.cli.agents_remote_window_unavailable").into_owned(),
			));
		}
		let Some(pane) = pane else {
			return Err(io::Error::other(tr!("stage.tasks.no_chat").into_owned()));
		};
		answered(&script.delegate(pane, &serde_json::to_string(op)?, READ_TIMEOUT)?)?
	} else {
		ask(script, &operation_line(pane, op)?, READ_TIMEOUT)?
	};
	reply
		.get_mut("result")
		.map(Value::take)
		.ok_or_else(invalid_reply)
}

fn task_line(out: &mut String, task: &Value) {
	let field = |name: &str| task[name].as_str().unwrap_or_default();
	let _ = write!(
		out,
		"{}\t{}\t{}\t{}\t{}\tchat={} parent={}",
		field("id"),
		field("state"),
		field("host"),
		field("agent"),
		field("title"),
		field("chat"),
		field("parent")
	);
	if let Some(reason) = task["reason"].as_str() {
		let _ = write!(out, " {reason}");
	}
	if task["watched"] == true {
		out.push_str(" watched");
	}
	if task["persists"] == false {
		out.push_str(" (window only)");
	}
	out.push('\n');
}

pub(crate) fn operation_text(op: &Operation, result: &Value) -> String {
	let mut out = String::new();
	match op {
		Operation::Hosts => {
			for host in result.as_array().into_iter().flatten() {
				// First what `--host` takes, then what else it goes by.
				let host_arg = host["host"].as_str().unwrap_or_default();
				let other = ["address", "name"]
					.into_iter()
					.filter_map(|key| host[key].as_str())
					.find(|other| *other != host_arg)
					.unwrap_or(host_arg);
				let status = if host["connected"] == true {
					"connected"
				} else {
					"offline"
				};
				let persistence = if host["persists"] == true {
					"persistent"
				} else {
					"window only"
				};
				let _ = write!(out, "{host_arg}\t{other}\t{status}\t{persistence}");
				for agent in host["agents"].as_array().into_iter().flatten() {
					let _ = write!(out, "\t{}", agent["id"].as_str().unwrap_or_default());
				}
				out.push('\n');
			}
		},
		Operation::Tasks { .. } => {
			for task in result.as_array().into_iter().flatten() {
				task_line(&mut out, task);
			}
		},
		Operation::Read(_) => {
			if result["task"].is_object() {
				task_line(&mut out, &result["task"]);
			}
			for field in ["note", "error"] {
				if let Some(text) = result[field].as_str() {
					let _ = writeln!(out, "{text}");
				}
			}
			if let Some(reply) = result["reply"].as_str() {
				let _ = writeln!(out, "{reply}");
			}
			if result["truncated"] == true {
				out.push_str("[truncated]\n");
			}
			let question = &result["question"];
			if let Some(id) = question["request"].as_str() {
				let _ = writeln!(out, "request\t{id}");
			}
			for field in ["text", "detail"] {
				if let Some(text) = question[field].as_str() {
					let _ = writeln!(out, "{text}");
				}
			}
			if question["complete"] == false {
				out.push_str("[incomplete]\n");
			}
			for choice in question["options"].as_array().into_iter().flatten() {
				let effect = match choice["effect"].as_str() {
					Some("once") => "\t[allows once]",
					Some("deny") => "\t[denies]",
					Some("lasting") => "\t[only the user]",
					_ => "",
				};
				let _ = writeln!(
					out,
					"{}\t{}{effect}",
					choice["id"].as_str().unwrap_or_default(),
					choice["label"].as_str().unwrap_or_default()
				);
			}
		},
		Operation::History { .. } => {
			if result["task"].is_object() {
				task_line(&mut out, &result["task"]);
			}
			if result["truncated"] == true {
				out.push_str("[truncated]\n");
			}
			for message in result["messages"].as_array().into_iter().flatten() {
				let _ = writeln!(
					out,
					"[{}]\n{}",
					message["role"].as_str().unwrap_or_default(),
					message["text"].as_str().unwrap_or_default()
				);
			}
		},
		_ => task_line(&mut out, result),
	}
	out
}

/// How long [`wait`] waits unless told, as `cx.agents:wait` does.
pub const WAIT: Duration = Duration::from_secs(30);

/// How long a list or transcript gives its window to answer.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How often [`wait`] asks the window again.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// Runs the world command `line` and returns its successful reply.
fn ask(script: &Script, line: &str, timeout: Duration) -> io::Result<Value> {
	answered(&script.control(line, timeout)?)
}

/// What a window said in `reply`, or why it did not.
fn answered(reply: &str) -> io::Result<Value> {
	let value: Value = serde_json::from_str(reply)
		.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
	if value["ok"] != Value::Bool(true) {
		return Err(io::Error::other(value["error"].as_str().unwrap_or(reply).to_owned()));
	}
	Ok(value)
}

/// The window did not return the payload the command promised.
fn invalid_reply() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, tr!("daemon.cli.agents_invalid_reply").into_owned())
}

/// Takes the array of objects in the window's `field`.
fn object_rows(mut reply: Value, field: &str) -> io::Result<Vec<Value>> {
	match reply.get_mut(field).map(Value::take) {
		Some(Value::Array(rows)) if rows.iter().all(Value::is_object) => Ok(rows),
		_ => Err(invalid_reply()),
	}
}

/// A validated object `row` with the key of `script`'s window as its `window`.
fn keyed(script: &Script, mut row: Value) -> Value {
	row["window"] = script.key().into();
	row
}

/// The agents of `script`'s window, a row each.
///
/// # Errors
/// When no window on this machine shows these sessions, or it cannot answer.
pub fn list(script: &Script) -> io::Result<Vec<Value>> {
	let rows = object_rows(ask(script, "agents list", READ_TIMEOUT)?, "agents")?;
	Ok(rows.into_iter().map(|row| keyed(script, row)).collect())
}

/// The agents of every window on `script`'s machine, window by window.
///
/// # Errors
/// When the daemon does not report relay targets or a window cannot answer.
/// A window's error names its key.
pub fn everywhere(script: &Script) -> io::Result<Vec<Value>> {
	let mut rows = Vec::new();
	for key in script.window_keys()? {
		let found = script
			.in_window(&key)
			.and_then(|window| list(&window))
			.map_err(|error| {
				io::Error::new(
					error.kind(),
					tr!(
						"daemon.cli.agents_window_failed",
						window = Arg::display(&spell_window(&key)),
						error = Arg::display(&error),
					),
				)
			})?;
		rows.extend(found);
	}
	Ok(rows)
}

/// The last `last` messages of `agent`'s conversation in `script`'s window
/// (50 unless given, at most 1000).
///
/// # Errors
/// When `agent` names no agent there, or the window cannot answer.
pub fn transcript(script: &Script, agent: &str, last: Option<u16>) -> io::Result<Vec<Value>> {
	let mut line = format!("agents transcript {}", fmt::from_fn(|f| quoted(f, agent)));
	if let Some(last) = last {
		let _ = write!(line, " {last}");
	}
	object_rows(ask(script, &line, READ_TIMEOUT)?, "messages")
}

/// The agent's id, row and queued-turn facts from a successful `agents get`.
fn wait_reply(mut reply: Value) -> io::Result<(i64, Value, WaitFacts<String>)> {
	let row = reply
		.get_mut("agent")
		.map(Value::take)
		.ok_or_else(invalid_reply)?;
	let pane = row["pane"].as_i64().ok_or_else(invalid_reply)?;
	if !matches!(row["state"].as_str(), Some("working" | "waiting_input" | "idle" | "exited")) {
		return Err(invalid_reply());
	}
	let facts = reply
		.get_mut("wait")
		.map(Value::take)
		.ok_or_else(invalid_reply)?;
	let facts = serde_json::from_value(facts).map_err(|_| invalid_reply())?;
	Ok((pane, row, facts))
}

/// The states of an agent that end a [`wait`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Until {
	/// It is idle.
	pub idle:          bool,
	/// It needs the user's input.
	pub waiting_input: bool,
}

/// Waits until `agent` is in one of the states `until` holds, at most
/// `timeout`; its row then.
///
/// The agent is found once: a title that changes while it works still
/// names the block it named first.
/// If its prompt was queued, an idle snapshot of the previous reply does
/// not end the wait; a question does, as the prompt waits behind it. One
/// already open counts too, unless its user just answered it and its
/// program still shows it: the daemon of the agent's host, which sees every
/// answer, tells the window.
///
/// # Errors
/// When `agent` names no agent, it exits or could not take its prompt, the
/// window cannot answer, or the time runs out ([`io::ErrorKind::TimedOut`]).
pub fn wait(script: &Script, agent: &str, until: Until, timeout: Duration) -> io::Result<Value> {
	let start = Instant::now();
	let timed_out = || {
		io::Error::new(
			io::ErrorKind::TimedOut,
			tr!("daemon.cli.agents_wait_timed_out", agent = Arg::display(&agent)),
		)
	};
	let remaining = || timeout.saturating_sub(start.elapsed());
	let reply = |line: &str| {
		let budget = remaining();
		if budget.is_zero() {
			return Err(timed_out());
		}
		let reply = ask(script, line, budget);
		if remaining().is_zero()
			|| matches!(&reply, Err(error) if error.kind() == io::ErrorKind::TimedOut)
		{
			return Err(timed_out());
		}
		reply
	};
	let get = |line: &str| wait_reply(reply(line)?);
	let line = format!("agents get {}", fmt::from_fn(|f| quoted(f, agent)));
	let (pane, mut row, mut facts) = get(&line)?;
	let baseline = facts.baseline();
	let line = format!("agents get \"{pane}\"");
	// The question was open when last looked: the row asked for after that
	// shows it, not the one before it.
	let mut open = false;
	// After an early read, the budget the regular poll would have had.
	// Zero means the next sleep runs out the clock.
	let mut poll_reserve = None;
	// Every question to the window has a number of its own, so that none
	// gets the answer to an earlier one, of another `tern` either.
	let mut asks = u64::from(process::id()) << 32;
	loop {
		if remaining().is_zero() {
			return Err(timed_out());
		}
		if let Some(error) = row["delivery_error"].as_str() {
			return Err(io::Error::other(error.to_owned()));
		}
		match row["state"].as_str() {
			Some("idle")
				if until.idle && facts.accepts_idle(&baseline, row["last_message"].is_string()) =>
			{
				return Ok(keyed(script, row));
			},
			Some("waiting_input") if until.waiting_input => {
				if open {
					return Ok(keyed(script, row));
				}
				asks += 1;
				let line = format!("agents settled {} {asks}", pane.cast_unsigned());
				// Null while its host is out of reach: asked again.
				open = reply(&line)?["settled"] == false;
			},
			Some("exited") => {
				return Err(io::Error::other(tr!("daemon.cli.agents_wait_exited")));
			},
			_ => open = false,
		}
		if !open {
			let budget = remaining();
			let delay = if let Some(reserve) = poll_reserve {
				// Keep the regular poll, counting time spent on the early read.
				// Once out of polls, reply rejects a read at the deadline.
				poll_reserve = Some(Duration::ZERO);
				budget.saturating_sub(reserve)
			} else if budget <= WAIT_POLL + WAIT_POLL / 4 {
				// A full interval would leave little or no time for an answer.
				poll_reserve = Some(budget.saturating_sub(WAIT_POLL));
				budget.saturating_sub(budget / 4)
			} else {
				WAIT_POLL
			};
			std::thread::sleep(delay);
		}
		let (found, next, next_facts) = get(&line)?;
		if found != pane {
			return Err(io::Error::other(tr!("cli.plugins_cx_agents.agent_is_gone").into_owned()));
		}
		row = next;
		facts = next_facts;
	}
}

/// The rows as lines: block id, state, model (`-` for none) and title,
/// separated by tabs; with `windows`, each after its window's key.
pub fn text(rows: &[Value], windows: bool) -> String {
	let mut out = String::new();
	for row in rows {
		if windows {
			let key = row["window"].as_str().unwrap_or_default();
			let _ = write!(out, "{}\t", spell_window(key));
		}
		let _ = writeln!(
			out,
			"{}\t{}\t{}\t{}",
			row["pane"],
			row["state"].as_str().unwrap_or_default(),
			row["model"].as_str().unwrap_or("-"),
			row["title"].as_str().unwrap_or_default(),
		);
	}
	out
}

/// The messages as text: each as `role: text`, a blank line between them.
pub fn transcript_text(messages: &[Value]) -> String {
	let mut out = String::new();
	for message in messages {
		if !out.is_empty() {
			out.push('\n');
		}
		let _ = writeln!(
			out,
			"{}: {}",
			message["role"].as_str().unwrap_or_default(),
			message["text"].as_str().unwrap_or_default(),
		);
	}
	out
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn agent_request_round_trips_through_window_grammar() {
		use crate::view::sessworld::Sess;
		let op = Operation::Send {
			spec:      "abc".into(),
			prompt:    "  #中文\n\"a\" \\path\r\n".repeat(1024),
			delivery:  Some(SendMode::Steer),
			interrupt: false,
			watch:     false,
		};
		let line = operation_line(Some(12), &op).unwrap();
		let Sess::Operate(request) = line.parse().unwrap() else {
			panic!("wrong window command")
		};
		let received: (Option<u64>, Operation) = serde_json::from_str(&request).unwrap();
		assert_eq!(received, (Some(12), op));
	}

	#[test]
	fn the_guide_tells_of_powershells_pipes_on_windows_alone() {
		assert_eq!(guide(false), GUIDE);
		assert_eq!(guide(true), format!("{GUIDE}\n{PS5_PIPE}"));
		assert!(PS5_PIPE.contains("$OutputEncoding = [Text.Encoding]::UTF8"));
	}

	#[test]
	fn malformed_success_payloads_are_invalid_data_not_empty_or_agent_rows() {
		for field in ["agents", "messages"] {
			for reply in [
				json!({ "ok": true }),
				json!({ "ok": true, (field): {} }),
				json!({ "ok": true, (field): [null] }),
			] {
				let error = object_rows(reply, field).expect_err("a missing or malformed array");
				assert_eq!(error.kind(), io::ErrorKind::InvalidData);
			}
		}
		for reply in [
			json!({ "ok": true }),
			json!({ "ok": true, "agent": [] }),
			json!({ "ok": true, "agent": "idle" }),
			json!({ "ok": true, "agent": {"pane": 7, "state": "idle"} }),
		] {
			let error = wait_reply(reply)
				.err()
				.expect("a missing or malformed agent payload");
			assert_eq!(error.kind(), io::ErrorKind::InvalidData);
		}
	}
}
