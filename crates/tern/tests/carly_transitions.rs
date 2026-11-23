//! Carly's background-task peeks preserve focus and route queued questions
//! correctly.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

fn card(session: &mut Session<Tern>) -> Json {
	let tree = run(session, "tree .cy-turn").expect("card tree");
	assert_eq!(tree["count"], 1, "Carly shows a single answer card");
	tree["nodes"][0].clone()
}

#[test]
fn carly_focus_and_task_request_transitions() {
	let mut session = hermetic::session("carly-transitions");
	session
		.open(
			"carly-transitions",
			std::env::temp_dir().join("stencil-carly-transitions"),
			Viewport { width: 1200.0, height: 800.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"carly open",
		"carly ask Q",
		"carly reply answer",
		"click .cy-reply",
		"font 14",
	] {
		run(&mut session, line);
		if !matches!(line, "window-focus on" | "ready") {
			let state = run(&mut session, "state").unwrap();
			assert_eq!(state["carly"]["open"], true, "{line} unexpectedly closed Carly: {state}");
		}
	}
	let focus = run(&mut session, "tree #carly").unwrap();
	assert_eq!(focus["nodes"][0]["focused"], true, "stage redraw stole card focus: {focus}");
	run(&mut session, "key Escape");
	assert_eq!(run(&mut session, "state").unwrap()["carly"]["open"], false);

	run(
		&mut session,
		"carly task add {\"title\":\"Build\",\"when\":\"every 30m\",\"prompt\":\"Check the build.\"}",
	);
	run(&mut session, "carly task fire 1");
	let state = run(&mut session, "state").unwrap();
	assert_eq!(state["carly"]["peek"], true);
	assert_eq!(state["carly"]["phase"], "thinking");
	let terminal = run(&mut session, "tree .tv-input").unwrap();
	assert!(
		terminal["nodes"]
			.as_array()
			.unwrap()
			.iter()
			.any(|n| n["focused"] == true)
	);

	// The user can dismiss an active peek, and a said result reopens as an
	// alert.
	run(&mut session, "click .tv-input");
	assert_eq!(run(&mut session, "state").unwrap()["carly"]["open"], false);
	run(&mut session, "carly task run 1 background-result");
	assert!(
		card(&mut session)["text"]
			.as_str()
			.unwrap()
			.contains("background-result")
	);

	// A queued user turn cannot swallow the task's stream or tool steps.
	for line in [
		"carly task fire 1",
		"carly open",
		"carly ask Q",
		"carly stream task-stream",
		"carly step ok task-step",
	] {
		run(&mut session, line);
	}
	let state = run(&mut session, "state").unwrap();
	// The conversation keeps every turn: the task and the question are its
	// last two.
	let turns = state["carly"]["turns"].as_array().unwrap();
	let [task, question] = &turns[turns.len() - 2..] else {
		panic!("the task and the question: {state}");
	};
	assert_eq!(task["answer"], "task-stream");
	assert_eq!(task["steps"][0]["label"], "task-step");
	assert_eq!(question["answer"], "");
	assert_eq!(question["started"], false);
	run(&mut session, "carly task run 1 task-result");
	run(&mut session, "carly reply requested-answer");
	assert!(
		card(&mut session)["text"]
			.as_str()
			.unwrap()
			.contains("requested-answer")
	);

	// Quiet peeks dismiss, but a pill press promotes the peek to a normal open.
	for line in ["carly close", "carly task fire 1", "carly task run 1 HEARTBEAT_OK", "wait 1300"] {
		run(&mut session, line);
	}
	assert_eq!(run(&mut session, "state").unwrap()["carly"]["open"], false);
	for line in ["carly task fire 1", "click .cy-pill", "carly task run 1 HEARTBEAT_OK", "wait 1300"]
	{
		run(&mut session, line);
	}
	assert_eq!(run(&mut session, "state").unwrap()["carly"]["open"], true);

	// The palette reset remains reachable while a question's field is disabled.
	for line in
		["carly ask abandoned", "font 14", "palette \"Carly: New conversation\"", "key Return"]
	{
		run(&mut session, line);
	}
	let state = run(&mut session, "state").unwrap();
	assert_eq!(state["carly"]["phase"], "idle");
	assert!(state["carly"]["turns"].as_array().unwrap().is_empty());
	for line in ["carly ask fresh", "carly reply fresh-answer"] {
		run(&mut session, line);
	}
	assert!(
		card(&mut session)["text"]
			.as_str()
			.unwrap()
			.contains("fresh-answer")
	);
}

#[test]
fn a_question_failing_before_omp_starts_it_stops_her_thinking() {
	let mut session = hermetic::session("carly-unstarted-failure");
	session
		.open(
			"carly-unstarted-failure",
			std::env::temp_dir().join("stencil-carly-unstarted-failure"),
			Viewport { width: 1200.0, height: 800.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	for line in ["window-focus on", "ready", "carly open", "carly queue Q"] {
		run(&mut session, line);
	}
	let state = run(&mut session, "state").unwrap();
	assert_eq!(state["carly"]["phase"], "thinking");
	assert_eq!(state["carly"]["turns"][0]["started"], false);
	// omp refused the prompt (no credentials, say) before any agent run.
	run(&mut session, "carly fail No API key");
	let state = run(&mut session, "state").unwrap();
	assert_eq!(state["carly"]["phase"], "idle", "{state}");
	assert_eq!(state["carly"]["turns"][0]["done"], true);
	assert!(
		card(&mut session)["text"]
			.as_str()
			.unwrap()
			.contains("No API key")
	);
}
