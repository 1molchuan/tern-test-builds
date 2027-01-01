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
#[cfg(desktop)]
pub(super) mod skill;

use std::{
	fmt::{self, Write as _},
	io, process,
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_i18n::{Arg, tr};
use stencil_window::grammar::quoted;

use super::script::{Script, spell_window};
use crate::{
	plugins::cx::agents::WaitFacts,
	session::orchestration::{PS5_PIPE, ledger::Setup},
};

/// The reference `spec` gives, whether alone or as the link agents write it
/// (`tern://chat/REF`).
pub(crate) fn bare(spec: &str) -> &str {
	const LINK: &str = "tern://chat/";
	let spec = spec.trim();
	match spec.split_at_checked(LINK.len()) {
		Some((link, rest)) if link.eq_ignore_ascii_case(LINK) => rest.trim_end_matches('/'),
		_ => spec,
	}
}

/// Delivery within a task. Older callers omit it and use the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SendMode {
	Queue,
	Steer,
}

/// One operation per relay line. The pane is resolved by the receiving window.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
	/// [`Self::Start`] with what the chat is started with and a note for the
	/// wake: an older window says that it knows no such thing rather than
	/// leave it out.
	Launch {
		agent:  String,
		host:   Option<String>,
		cwd:    Option<String>,
		title:  Option<String>,
		prompt: String,
		watch:  bool,
		#[serde(default)]
		setup:  Setup,
		#[serde(default)]
		note:   Option<String>,
	},
	Tasks {
		parent: Option<String>,
	},
	/// Every open chat, on one machine or all.
	Chats {
		host: Option<String>,
	},
	Read(String),
	/// The chat's last `turns` turns, prompts and replies.
	History {
		spec:  String,
		turns: u16,
	},
	/// Turns `from` to `to` of the chat, from 1, each with how it ended and
	/// what was done in it.
	Turns {
		spec: String,
		from: Option<usize>,
		to:   Option<usize>,
	},
	Send {
		spec:      String,
		prompt:    String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		delivery:  Option<SendMode>,
		interrupt: bool,
		watch:     bool,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		note:      Option<String>,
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
		#[serde(default, skip_serializing_if = "Option::is_none")]
		note: Option<String>,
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
	/// Whether it does something, which takes an agent's chat to answer for.
	pub(crate) const fn acts(&self) -> bool {
		!matches!(
			self,
			Self::Hosts
				| Self::Tasks { .. }
				| Self::Chats { .. }
				| Self::Read(_)
				| Self::History { .. }
				| Self::Turns { .. }
		)
	}

	/// It with the task or chat named by its reference alone, where it was
	/// given as the link ([`bare`]).
	fn bare(&self) -> Self {
		let mut op = self.clone();
		match &mut op {
			Self::Tasks { parent: Some(spec) }
			| Self::Read(spec)
			| Self::History { spec, .. }
			| Self::Turns { spec, .. }
			| Self::Send { spec, .. }
			| Self::Answer { spec, .. }
			| Self::Watch { spec, .. }
			| Self::Cancel(spec)
			| Self::Model { spec, .. }
			| Self::Archive(spec) => *spec = bare(spec).to_owned(),
			Self::Hosts
			| Self::Start { .. }
			| Self::Launch { .. }
			| Self::Tasks { parent: None }
			| Self::Chats { .. } => {},
		}
		op
	}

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
			Self::Start { agent, host, cwd, title, prompt, watch: _ }
			| Self::Launch { agent, host, cwd, title, prompt, watch: _, setup: _, note: _ } => {
				filled(agent, "an agent ID")?;
				for (value, what) in [(host, "a host"), (cwd, "a directory"), (title, "a title")] {
					value.as_ref().map_or(Ok(()), |value| filled(value, what))?;
				}
				prompted(prompt)
			},
			Self::Tasks { parent } => parent.as_deref().map_or(Ok(()), reference),
			Self::Chats { host } => host
				.as_deref()
				.map_or(Ok(()), |host| filled(host, "a host")),
			Self::Turns { spec, from, to } => reference(spec).and_then(|()| {
				if *from == Some(0) || *to == Some(0) {
					Err(String::from("turns count from 1"))
				} else if from.zip(*to).is_some_and(|(from, to)| from > to) {
					Err(String::from("expected the first turn before the last"))
				} else {
					Ok(())
				}
			}),
			Self::Send { interrupt: true, delivery: Some(_), .. } => {
				Err("choose only one of queue, steer or interrupt".into())
			},
			Self::Send { spec, prompt, .. } => reference(spec).and_then(|()| prompted(prompt)),
			Self::Answer { spec, reply, .. } => reference(spec).and_then(|()| match reply {
				Answer::Option(said) | Answer::Text(said) => filled(said, "an answer"),
				Answer::Refuse { why, .. } => filled(why, "a reason"),
				Answer::Answers(answers) if answers.is_empty() => {
					Err(String::from("expected an answer for each question"))
				},
				Answer::Answers(_) | Answer::Primary => Ok(()),
			}),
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
	/// The option with this id.
	Option(String),
	/// The option that says this, or an answer in other words.
	Text(String),
	/// What allows it.
	Primary,
	/// For each question the labels picked, or the answer in other words.
	Answers(Vec<Vec<String>>),
	/// The option that turns it down, and why.
	Refuse { option: Option<String>, why: String },
}

impl Answer {
	/// What the given ones come to: an option, one with a reason to turn it
	/// down, words, an answer for each question, or with none of them what
	/// allows it.
	///
	/// # Errors
	/// When they do not go together.
	pub(crate) fn given(
		option: Option<String>,
		text: Option<String>,
		answers: Option<Vec<Vec<String>>>,
	) -> Result<Self, String> {
		match (option, text, answers) {
			(None, None, Some(answers)) => Ok(Self::Answers(answers)),
			(_, _, Some(_)) => Err("answers go alone, without option or text".into()),
			(Some(id), None, None) => Ok(Self::Option(id)),
			(None, Some(text), None) => Ok(Self::Text(text)),
			(option @ Some(_), Some(why), None) => Ok(Self::Refuse { option, why }),
			(None, None, None) => Ok(Self::Primary),
		}
	}
}

const GUIDE: &str = r#"Run "$TERN_EXE" agents from your own agent pane.
In PowerShell use & "$env:TERN_EXE" agents, in cmd use "%TERN_EXE%" agents.
Append --json for structured output.
  hosts
  start --agent ID [--host H] [--cwd DIR] [--title T] [--model ID] [--mode ID] [--effort ID]
        [--option ID=VALUE]... [--worktree BRANCH [--base REV]] [--watch] [--note T] PROMPT
  tasks [--parent REF]
  chats [--host H]
  read REF [--turns N | --from N --to M]
  wait REF [--timeout SECONDS]
  send REF [--queue | --steer | --interrupt] [--watch] [--note T] TEXT
  answer REF --request ID [--option ID] [--text T] [--answers JSON]
  watch REF [--note T] | unwatch REF | cancel REF | archive REF
  model REF MODEL
  mcp (serves these commands as MCP tools over stdio)
Use - for PROMPT or TEXT to read stdin. Use a task ID or chat reference as REF: chats lists every
open chat, and you may read, message, answer, watch and stop any of them, not only your own tasks.
A Tern window has to stay open: it starts the agents and wakes you.
Use hosts to check availability and persistence. Its first column is what --host takes; under each
machine it lists the models, modes and efforts its agents take, and the folders in use there, for
--cwd. Without --mode an agent works in the one that decides by itself what is safe.
--worktree gives the agent a checkout of its own on a new branch, beside the repository. Use it when
several agents edit the same repository at once; what you have not committed is not in it. Tasks
show its path as checkout.
Send queues by default (--queue). Use --steer to insert a message into a running task or chat.
Use --interrupt to stop its turn first. After a turn that failed or was stopped, what was queued
waits until you send again or its user goes on there; cancel drops it. A closed or archived chat is opened again. The agent you
work for, if one started you, is parent as REF: send leaves it a message, without --watch. On another
machine that takes the user's leave.
After dispatching with --watch, end your turn and do not poll.
You will be woken when the task finishes, waits for an answer or stands still. The watch goes on until
the turn ends: do not watch again after answering. Read the result with "$TERN_EXE" agents read REF.
A task can finish while commands its agent started still run in the background: you are told how many
(background= in tasks). Where that says the agent goes on by itself once they are done, you are woken
again when it is through with that: end your turn until then, or unwatch REF.
Read shows all the agent said in its last turn; with --turns N, the prompts and replies of the last
N turns; with --from and --to, those turns with how each ended and what was done in it.
Wait ends when the turn does or it needs an answer, else after --timeout (300 seconds) with an error.
Archive a finished task once you need nothing more of it: that closes its chat. You can still read it.
Model changes what the agent runs on, from its next turn if one is under way.
When a task waits for an approval, you decide: allow what the work you gave it needs, deny
the rest, and ask the user when unsure. Before you answer, read all of the request: answer
takes the request ID read shows, and only for that request. Without --option it allows once.
Where more is asked right after, answer shows that too: go on with it.
An option marked [lasts] allows more than this one request. With an option that denies, --text says
why. One marked [incomplete] may leave something out. To questions, --text answers one in your own
words, and --answers takes a list for each: '[["Option A"],["B","C"]]'. Where read says that only the
user can answer, tell them that the task waits.
When you tell the user about a task or chat, link it as [title](tern://chat/REF): they can click it."#;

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
	let op = &op.bare();
	let start = Instant::now();
	loop {
		let result = operate_once(script, op)?;
		if result["asleep"] != true {
			return Ok(result);
		}
		if start.elapsed() >= AWAKE {
			let why = result["note"].as_str().unwrap_or_default();
			return Err(io::Error::new(io::ErrorKind::TimedOut, why.to_owned()));
		}
		std::thread::sleep(WAIT_POLL);
	}
}

/// How long a chat that slept may take to wake.
const AWAKE: Duration = Duration::from_secs(20);

fn operate_once(script: &Script, op: &Operation) -> io::Result<Value> {
	let pane = super::script::socket().and_then(|socket| super::script::pane_here(&socket));
	// Older daemons can relay commands without advertising their targets.
	let mut reply = if away(script) {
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
	let mut result = reply
		.get_mut("result")
		.map(Value::take)
		.ok_or_else(invalid_reply)?;
	if let Operation::Answer { spec, request, .. } = op
		&& let Some(next) = next_question(|op| operate(script, op), spec, request)
	{
		result["next"] = next;
	}
	Ok(result)
}

/// How long the next question may take to stand where the last was answered,
/// and how long none has to be there for there to be none.
const NEXT: (Duration, Duration) = (Duration::from_secs(3), Duration::from_millis(600));

/// What the task or chat `spec` names asks after `request` was answered, if it
/// had more to ask at once: whoever answers deals with it right away, rather
/// than be woken for each.
fn next_question(
	read: impl Fn(&Operation) -> io::Result<Value>,
	spec: &str,
	request: &str,
) -> Option<Value> {
	let start = Instant::now();
	let mut none = None;
	while start.elapsed() < NEXT.0 {
		std::thread::sleep(WAIT_POLL);
		let mut now = read(&Operation::Read(spec.to_owned())).ok()?;
		let question = now.get_mut("question").map(Value::take)?;
		match question["request"].as_str() {
			Some(id) if id != request.trim() => return Some(question),
			Some(_) => none = None,
			None if none.get_or_insert_with(Instant::now).elapsed() >= NEXT.1 => return None,
			None => {},
		}
	}
	None
}

/// What a task or chat waits on, and the answers that takes; nothing when it
/// waits on nothing.
fn question_text(out: &mut String, question: &Value) {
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
			Some("lasting") => "\t[lasts]",
			_ => "",
		};
		let _ = writeln!(
			out,
			"{}\t{}{effect}",
			choice["id"].as_str().unwrap_or_default(),
			choice["label"].as_str().unwrap_or_default()
		);
	}
	for (at, asked) in question["form"]
		.as_array()
		.into_iter()
		.flatten()
		.enumerate()
	{
		let _ = write!(out, "{}. {}", at + 1, asked["question"].as_str().unwrap_or_default());
		for (key, mark) in [
			("multi", " [several]"),
			("own", " [own words]"),
			("required", " [required]"),
			("secret", " [secret]"),
		] {
			if asked[key] == true {
				out.push_str(mark);
			}
		}
		out.push('\n');
		if let Some(text) = asked["note"].as_str() {
			let _ = writeln!(out, "   {text}");
		}
		for choice in asked["choices"].as_array().into_iter().flatten() {
			let _ = write!(out, "   - {}", choice["label"].as_str().unwrap_or_default());
			if let Some(detail) = choice["detail"].as_str() {
				let _ = write!(out, ": {detail}");
			}
			out.push('\n');
		}
	}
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
	for name in ["cwd", "checkout"] {
		if !field(name).is_empty() {
			let _ = write!(out, " {name}={}", field(name));
		}
	}
	if let Some(reason) = task["reason"].as_str() {
		let _ = write!(out, " {reason}");
	}
	if task["watched"] == true {
		out.push_str(" watched");
	}
	if let Some(left) = task["background"].as_u64() {
		let _ = write!(out, " background={left}");
	}
	if let Some(branch) = task["setup"]["worktree"]["branch"].as_str() {
		let _ = write!(out, " worktree={branch}");
	}
	if task["persists"] == false {
		out.push_str(" (window only)");
	}
	out.push('\n');
}

/// What agent `agent` of a machine can be started with, the default marked.
fn offer_line(out: &mut String, agent: &Value) {
	if !agent["model"].is_object() {
		return;
	}
	let _ = write!(out, "  {}", agent["id"].as_str().unwrap_or_default());
	for key in ["mode", "effort", "model"] {
		let default = agent[key]["default"].as_str();
		let values: Vec<String> = agent[key]["choices"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(Value::as_str)
			.map(|value| {
				if Some(value) == default {
					format!("{value}*")
				} else {
					value.to_owned()
				}
			})
			.collect();
		if !values.is_empty() {
			let _ = write!(out, "\t{key}={}", values.join(","));
		}
	}
	for option in agent["options"].as_array().into_iter().flatten() {
		let values: Vec<&str> = option["choices"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(Value::as_str)
			.collect();
		let _ = write!(out, "\t{}={}", option["id"].as_str().unwrap_or_default(), values.join(","));
	}
	out.push('\n');
}

/// An open chat: its reference, state, machine, agent and title, then what
/// else is known.
fn chat_line(out: &mut String, chat: &Value) {
	let field = |name: &str| chat[name].as_str().unwrap_or_default();
	let _ = write!(
		out,
		"{}\t{}\t{}\t{}\t{}\tcwd={}",
		field("id"),
		field("state"),
		field("host"),
		field("agent"),
		field("title"),
		field("cwd"),
	);
	for name in ["model", "task", "parent"] {
		if !field(name).is_empty() {
			let _ = write!(out, " {name}={}", field(name));
		}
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
				let agents = || host["agents"].as_array().into_iter().flatten();
				for agent in agents() {
					let _ = write!(out, "\t{}", agent["id"].as_str().unwrap_or_default());
				}
				out.push('\n');
				for agent in agents() {
					offer_line(&mut out, agent);
				}
				for folder in host["folders"].as_array().into_iter().flatten() {
					let _ = writeln!(out, "  folder\t{}", folder.as_str().unwrap_or_default());
				}
			}
		},
		Operation::Tasks { .. } => {
			for task in result.as_array().into_iter().flatten() {
				task_line(&mut out, task);
			}
		},
		Operation::Chats { .. } => {
			for chat in result.as_array().into_iter().flatten() {
				chat_line(&mut out, chat);
			}
		},
		Operation::Turns { .. } => {
			if result["task"].is_object() {
				task_line(&mut out, &result["task"]);
			}
			let _ = writeln!(out, "{} turns", result["total"]);
			if result["truncated"] == true {
				out.push_str("[truncated]\n");
			}
			for turn in result["turns"].as_array().into_iter().flatten() {
				let said = |key: &str| turn[key].as_str().unwrap_or_default();
				let _ = writeln!(out, "\nturn {} {}", turn["index"], said("outcome"));
				let _ = writeln!(out, "[user]\n{}", said("prompt"));
				for did in turn["activities"].as_array().into_iter().flatten() {
					let _ = writeln!(out, "- {}", did.as_str().unwrap_or_default());
				}
				let _ = writeln!(out, "[assistant]\n{}", said("reply"));
			}
		},
		Operation::Read(_) => {
			if result["task"].is_object() {
				task_line(&mut out, &result["task"]);
			}
			if result["info"].is_object() {
				chat_line(&mut out, &result["info"]);
			}
			if result["archived"] == true {
				out.push_str("[archived]\n");
			}
			if result["timed_out"] == true {
				out.push_str("[timed out]\n");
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
			question_text(&mut out, &result["question"]);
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
		// A chat that is no task goes by its own reference.
		_ if result["id"] == result["chat"] => chat_line(&mut out, result),
		_ => task_line(&mut out, result),
	}
	question_text(&mut out, &result["next"]);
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

/// How long [`wait_for`] waits unless told, as an agent's turn takes longer.
pub(crate) const WAIT_REF: Duration = Duration::from_secs(300);

/// How often [`wait_for`] asks: a window on another machine may answer.
const REF_POLL: Duration = Duration::from_millis(500);

/// Whether `spec` reads as a task's ID or a chat's reference, or a start of
/// one that is no pane's id.
pub(crate) fn is_ref(spec: &str) -> bool {
	matches!(spec.len(), 8..=32) && spec.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Waits until the turn of the task or chat `spec` names is over, or, with
/// `questions`, it waits for an answer; what [`Operation::Read`] tells of it
/// then. `stop` gives up, as the time running out does: what it tells then is
/// marked `timed_out`.
///
/// # Errors
/// When `spec` names nothing or nobody can answer.
pub(crate) fn wait_for(
	mut read: impl FnMut(&Operation) -> io::Result<Value>,
	spec: &str,
	questions: bool,
	timeout: Duration,
	stop: impl Fn() -> bool,
) -> io::Result<Value> {
	let start = Instant::now();
	let op = Operation::Read(bare(spec).to_owned());
	loop {
		let mut now = read(&op)?;
		let state = now["task"]["state"]
			.as_str()
			.or_else(|| now["info"]["state"].as_str())
			.unwrap_or_default();
		let over = match state {
			"queued" | "starting" | "running" | "offline" => false,
			"awaiting_approval" => questions,
			_ => true,
		};
		if over || questions && now["question"].is_object() {
			return Ok(now);
		}
		let left = timeout.saturating_sub(start.elapsed());
		if left.is_zero() || stop() {
			now["timed_out"] = true.into();
			return Ok(now);
		}
		std::thread::sleep(left.min(REF_POLL));
	}
}

/// Whether no window of this machine shows the pane this runs in: one on
/// another may, and takes operations alone.
pub(crate) fn away(script: &Script) -> bool {
	script
		.window_keys()
		.is_ok_and(|keys| !keys.iter().any(|key| key == script.key()))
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
	// Remaining budgets at which to start the last reads.
	let mut final_polls = None;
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
			let delay = if budget <= WAIT_POLL + WAIT_POLL / 4 {
				// A slow first snapshot can leave less than a full interval.
				// Check halfway and three quarters through what remains, then
				// keep the regular poll if it still fits. Count time spent on
				// the reads themselves against the same deadline.
				let polls = final_polls.get_or_insert_with(|| {
					[budget / 2, budget / 4, budget.saturating_sub(WAIT_POLL)].into_iter()
				});
				budget.saturating_sub(polls.next().unwrap_or_default())
			} else {
				WAIT_POLL
			};
			// macOS can batch an ordinary sleep past the deadline. Only
			// the last two intervals need a precise wake.
			if budget <= WAIT_POLL * 2 {
				stencil_thread::sleep_until(Instant::now() + delay);
			} else {
				std::thread::sleep(delay);
			}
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
	fn an_answer_brings_the_next_question_where_there_is_one() {
		let asked =
			|id: &str| json!({"task": {"state": "awaiting_approval"}, "question": {"request": id}});
		let none = json!({"task": {"state": "running"}, "question": null});
		let next = |mut told: Vec<Value>| {
			told.reverse();
			let told = std::cell::RefCell::new(told);
			let read = |op: &Operation| {
				assert_eq!(*op, Operation::Read("t".into()));
				let mut told = told.borrow_mut();
				// The last of them goes on.
				let now = told.last().cloned().unwrap();
				if told.len() > 1 {
					told.pop();
				}
				Ok(now)
			};
			next_question(read, "t", "one").map(|question| question["request"].clone())
		};
		// The one answered stands there for a moment still.
		assert_eq!(next(vec![asked("one"), none.clone(), asked("two")]), Some(json!("two")));
		assert_eq!(next(vec![asked("one"), none]), None);
	}

	#[test]
	fn a_chat_is_named_by_its_link_too() {
		assert_eq!(bare(" tern://chat/0123abcd/ "), "0123abcd");
		assert_eq!(bare("Tern://Chat/0123abcd"), "0123abcd");
		for plain in ["0123abcd", "tern://pair", "聊天"] {
			assert_eq!(bare(plain), plain);
		}
		let op = Operation::Cancel("tern://chat/0123abcd".into());
		assert_eq!(op.bare(), Operation::Cancel("0123abcd".into()));
	}

	#[test]
	fn agent_request_round_trips_through_window_grammar() {
		use crate::view::sessworld::Sess;
		let op = Operation::Send {
			spec:      "abc".into(),
			prompt:    "  #中文\n\"a\" \\path\r\n".repeat(1024),
			delivery:  Some(SendMode::Steer),
			interrupt: false,
			watch:     false,
			note:      None,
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
