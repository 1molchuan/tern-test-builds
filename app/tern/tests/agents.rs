//! The `agents` world commands answer a control client what a window's
//! plugins read with `cx.agents`: every agent's row, one agent's row by its
//! id or `@focused`, and its conversation's last messages; a block that runs
//! no agent, or no block at all, fails the command.

use std::path::Path;

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use tern::view::Tern;

use crate::checkout;

/// What agent blocks run here: a program that prints and stays.
const AGENT: &str = "printf ready; sleep 600";

/// A headless Tern, booted, writing its shots to `shots`.
fn session(shots: &Path) -> Session<Tern> {
	let args = vec![String::from("--dir"), checkout::crate_dir().display().to_string()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 900.0, height: 600.0, scale: 1.0 };
	session
		.open("agents", shots.to_path_buf(), viewport, false, "")
		.expect("tern boots");
	session
}

/// Runs `line`, which must succeed; what it answered.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("`{line}` failed: {error}"))
}

/// What `line` answered, which must be something.
fn answer(session: &mut Session<Tern>, line: &str) -> Value {
	run(session, line).unwrap_or_else(|| panic!("`{line}` answered nothing"))
}

#[test]
fn agents_commands_answer_the_window_s_agents_and_their_conversations() {
	let shots = tempfile::tempdir().expect("a shots directory");
	let mut session = session(shots.path());
	run(&mut session, "ready");

	// A window of shells has no agents, and its focused shell is none.
	assert_eq!(answer(&mut session, "agents list"), json!({ "agents": [] }));
	let (shell, _) = session.control("agents get @focused");
	assert!(shell.is_err(), "a shell answered as an agent: {shell:?}");

	assert_eq!(run(&mut session, &format!("agent-command {AGENT:?}")), None);
	run(&mut session, "block agent");

	let listed = answer(&mut session, "agents list");
	let rows = listed["agents"].as_array().expect("the agents' rows");
	assert_eq!(rows.len(), 1, "one agent block was opened: {listed}");
	let row = &rows[0];
	assert_eq!(row["kind"], "agent");
	assert_eq!(row["command"], AGENT);
	assert!(
		matches!(row["state"].as_str(), Some("working" | "idle")),
		"a running agent is working or idle: {row}"
	);
	let pane = row["pane"].as_i64().expect("the agent's block id");

	// The agent is the focused block, and its id names it.
	assert_eq!(answer(&mut session, "agents get @focused")["agent"]["pane"], json!(pane));
	assert_eq!(answer(&mut session, &format!("agents get {pane}"))["agent"]["pane"], json!(pane));

	// A program that shows no conversation has no messages.
	assert_eq!(
		answer(&mut session, &format!("agents transcript {pane} 5")),
		json!({ "messages": [] })
	);

	let (missing, _) = session.control("agents transcript 999999");
	assert!(missing.is_err(), "no block has that id: {missing:?}");
}
