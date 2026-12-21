//! `tern agents`: a window's agents as its plugins see them
//! ([`super::cli`] reads the command line and prints).
//!
//! What an agent's conversation shows lives in the window, not in the
//! daemon: whether it waits for input, its model, its last message, its
//! transcript. So every verb asks the window, with the `agents` world
//! commands (`crate::view::sessworld`) over the control relay
//! ([`Script::control`]), and reads the fields of the reply line. The rows
//! are `cx.agents:list()`'s, with the window's key added as `window`.

use std::{
	fmt::Write as _,
	io,
	time::{Duration, Instant},
};

use serde_json::Value;
use stencil_i18n::{Arg, tr};

use super::script::{Script, spell_window};

/// How long [`wait`] waits unless told, as `cx.agents:wait` does.
pub const WAIT: Duration = Duration::from_secs(30);

/// How often [`wait`] asks the window again.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// Runs the world command `line` in `script`'s window; the reply's `field`.
fn ask(script: &Script, line: &str, field: &str) -> io::Result<Value> {
	let reply = script.control(line)?;
	let mut value: Value = serde_json::from_str(&reply)
		.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
	if value["ok"] != Value::Bool(true) {
		return Err(io::Error::other(value["error"].as_str().unwrap_or(&reply).to_owned()));
	}
	Ok(value[field].take())
}

/// `text` as one word of a world command: quoted, with `"`, `\` and a
/// newline escaped.
fn word(text: &str) -> String {
	let escaped = text
		.replace('\\', "\\\\")
		.replace('"', "\\\"")
		.replace('\n', "\\n");
	format!("\"{escaped}\"")
}

/// `row` with the key of `script`'s window as its `window`.
fn keyed(script: &Script, mut row: Value) -> Value {
	row["window"] = script.key().into();
	row
}

/// The agents of `script`'s window, a row each.
///
/// # Errors
/// When no window on this machine shows these sessions, or it cannot answer.
pub fn list(script: &Script) -> io::Result<Vec<Value>> {
	let Value::Array(rows) = ask(script, "agents list", "agents")? else {
		return Ok(Vec::new());
	};
	Ok(rows.into_iter().map(|row| keyed(script, row)).collect())
}

/// The agents of every window on `script`'s machine, window by window.
///
/// # Errors
/// When a window cannot answer; the error names its key.
pub fn everywhere(script: &Script) -> io::Result<Vec<Value>> {
	let mut rows = Vec::new();
	for key in script.window_keys() {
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
	let mut line = format!("agents transcript {}", word(agent));
	if let Some(last) = last {
		let _ = write!(line, " {last}");
	}
	match ask(script, &line, "messages")? {
		Value::Array(messages) => Ok(messages),
		_ => Ok(Vec::new()),
	}
}

/// `agent`'s row in `script`'s window.
fn get(script: &Script, agent: &str) -> io::Result<Value> {
	ask(script, &format!("agents get {}", word(agent)), "agent").map(|row| keyed(script, row))
}

/// Waits until `agent` is idle, at most `timeout`; its row then.
///
/// The agent is found once: a title that changes while it works still
/// names the block it named first.
///
/// # Errors
/// When `agent` names no agent, it exits or could not take its prompt, the
/// window cannot answer, or the time runs out ([`io::ErrorKind::TimedOut`]).
pub fn wait(script: &Script, agent: &str, timeout: Duration) -> io::Result<Value> {
	let start = Instant::now();
	let mut row = get(script, agent)?;
	let pane = row["pane"].to_string();
	loop {
		if let Some(error) = row["delivery_error"].as_str() {
			return Err(io::Error::other(error.to_owned()));
		}
		let state = row["state"].as_str().unwrap_or_default();
		match state {
			"idle" => return Ok(row),
			"exited" => {
				return Err(io::Error::other(tr!(
					"cli.plugins_cx_agents.agent_exited_before_becoming_idle"
				)));
			},
			_ => {},
		}
		if start.elapsed() >= timeout {
			return Err(io::Error::new(
				io::ErrorKind::TimedOut,
				tr!(
					"daemon.cli.agents_wait_timed_out",
					agent = Arg::display(&agent),
					state = Arg::display(&state),
				),
			));
		}
		std::thread::sleep(WAIT_POLL.min(timeout.saturating_sub(start.elapsed())));
		row = get(script, &pane)?;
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
