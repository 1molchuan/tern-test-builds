//! Claude's `Workflow` and the agents its script runs, replayed from a
//! recorded session (`workflow.jsonl`, trimmed; Claude Code 2.1.321): two
//! agents count side by side after the turn, a third sums up.

use std::ops::Range;

use stencil_acp::ext::claude::{SDK_MESSAGE, SdkMessage};

use super::*;

/// The workflow's call.
const CALL: &str = "toolu_01Efn5MN7nbs5D47cQMrYiTZ";
/// Its launch, and the first agent at work with the second in the queue.
const LAUNCH: Range<usize> = 0..5;
/// Until the first agent is done.
const COUNTING: Range<usize> = 5..9;
/// Until the third is.
const SUMMING: Range<usize> = 9..13;
/// The workflow's end.
const END: Range<usize> = 13..14;

fn play(t: &mut Transcript, lines: Range<usize>, now: u64) {
	let recording = include_str!("workflow.jsonl").lines();
	for line in recording.skip(lines.start).take(lines.len()) {
		let message: Value = serde_json::from_str(line).expect("a notification");
		let params = &message["params"];
		if message["method"] == SDK_MESSAGE {
			let (_, message) = SdkMessage::parse(params).expect("a message Tern reads");
			t.claude(message, now);
		} else {
			apply(t, params["update"].clone(), now);
		}
	}
}

/// The recorded workflow, launched in a turn that ended.
fn launched() -> Transcript {
	let mut t = Transcript::new();
	t.submit("Use a workflow", 0, 1_798_639_850_000);
	play(&mut t, LAUNCH, 1_798_639_856_200);
	t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 1_798_639_858_000);
	t
}

/// Each agent's name and state.
fn states(t: &Transcript) -> Vec<(&str, ToolStatus)> {
	t.observed()
		.map(|agent| (agent.name, agent.tool.status))
		.collect()
}

/// The receipts in the conversation: whose, and how it ended.
fn receipts(t: &Transcript) -> Vec<(&str, ToolStatus)> {
	t.items()
		.iter()
		.filter_map(|item| match &item.entry {
			Entry::Receipt(receipt) => Some((receipt.name.as_str(), receipt.ended)),
			_ => None,
		})
		.collect()
}

#[test]
fn a_workflows_agents_are_subagents_that_work_on_after_the_turn() {
	use ToolStatus::{Done, Pending, Running};
	let mut t = launched();
	assert_eq!(states(&t), [("count:one", Running), ("count:two", Pending)]);
	assert_eq!(t.running_subagents(), 2);

	play(&mut t, COUNTING, 1_798_639_863_000);
	assert_eq!(states(&t), [("count:one", Done), ("count:two", Running)]);
	let agents: Vec<_> = t.observed().collect();
	let spent = agents[0].spent();
	assert_eq!((spent.tokens, spent.tools, spent.took), (Some(9_715), Some(1), Some(6_817)));
	assert_eq!(agents[0].said().as_deref(), Some("one"));
	assert!(agents[0].unread());
	assert_eq!(
		agents[1].task(),
		"Run the shell command: echo two && sleep 4. Then reply with its output only."
	);
	let steps: Vec<_> = agents[1]
		.latest(5)
		.iter()
		.map(|step| (step.name.as_str(), step.command(), step.status))
		.collect();
	assert_eq!(steps, [("bash", Some("echo two && sleep 4"), Running)]);
	assert!(receipts(&t).is_empty());

	play(&mut t, SUMMING, 1_798_639_869_000);
	play(&mut t, END, 1_798_639_869_700);
	assert_eq!(states(&t), [("count:one", Done), ("count:two", Done), ("sum", Done)]);
	assert_eq!(t.running_subagents(), 0);
	assert_eq!(receipts(&t), [("probe", Done)], "one for them all");
}

#[test]
fn a_stopped_workflow_takes_its_agents_along() {
	use ToolStatus::{Cancelled, Done};
	let mut t = launched();
	play(&mut t, COUNTING, 1_798_639_863_000);
	let stopped = json!({"sessionId": "s", "message": {
		"type": "system", "subtype": "task_notification", "task_id": "w7qpogtyt",
		"tool_use_id": CALL, "status": "stopped", "summary": "Probe the progress messages",
	}});
	let (_, message) = SdkMessage::parse(&stopped).expect("a message Tern reads");
	t.claude(message, 1_798_639_864_000);
	assert_eq!(states(&t), [("count:one", Done), ("count:two", Cancelled)]);
	assert_eq!(receipts(&t), [("probe", Cancelled)]);
	let step = t.observed().nth(1).expect("the second").latest(1)[0].status;
	assert_eq!(step, Cancelled);
}

#[test]
fn a_workflow_agent_that_fails_says_why_and_can_try_again() {
	use ToolStatus::{Cancelled, Done, Error, Running};
	let mut t = launched();
	let mut tell = |agent: Value| {
		let mut row = json!({"type": "workflow_agent", "index": 1, "label": "count:one"});
		let fields = agent.as_object().expect("fields").clone();
		row.as_object_mut().expect("a row").extend(fields);
		let params = json!({"sessionId": "s", "message": {
			"type": "system", "subtype": "task_progress", "task_id": "w7qpogtyt",
			"tool_use_id": CALL, "workflow_progress": [row, {"type": "workflow_log", "index": 1}],
		}});
		let (_, message) = SdkMessage::parse(&params).expect("a message Tern reads");
		t.claude(message, 1_798_639_860_000);
		let agent = t.observed().next().expect("the agent");
		(agent.tool.status, agent.why().map(str::to_owned), agent.tool.took.is_some())
	};
	let overloaded = json!({"state": "error", "error": "Overloaded", "startedAt": 1});
	assert_eq!(tell(overloaded), (Error, Some("Overloaded".to_owned()), true));
	assert_eq!(
		tell(json!({"state": "start", "startedAt": 2, "attempt": 2})),
		(Running, None, false)
	);
	// A state of a later version leaves it as it is.
	assert_eq!(tell(json!({"state": "napping"})), (Running, None, false));
	assert_eq!(tell(json!({"state": "done", "resultPreview": "one"})), (Done, None, true));
	let skipped = json!({"state": "error", "error": "skipped by user", "skipped": true});
	assert_eq!(tell(skipped).0, Cancelled);
}

#[test]
fn a_workflows_agents_show_in_its_card_by_phase() {
	let mut t = launched();
	play(&mut t, COUNTING, 1_798_639_863_000);
	play(&mut t, SUMMING, 1_798_639_869_000);
	let nodes = crate::view::tools::testkit::render(&t);
	let card = crate::view::tools::testkit::tool(&nodes, CALL);
	assert_eq!(card.props()["target"], "Probe the progress messages");
	let rows: Vec<&str> = card
		.child_nodes()
		.iter()
		.filter_map(|node| {
			let name = if node.kind() == "agent" {
				"name"
			} else {
				"text"
			};
			node.props().get(name)?.as_str()
		})
		.collect();
	assert_eq!(rows, ["Count", "count:one", "count:two", "Sum", "sum"]);
	let agent = format!("{CALL}/3");
	let node = crate::view::transcript::tool_node(&t, &agent).expect("its node");
	assert!(node.ends_with(&format!("{CALL}.{agent}/agent")), "{node}");
}

#[test]
fn the_work_tape_shows_a_workflow_agents_whole_run() {
	use crate::{overlay::Overlay, overlays::tape::Tape, view::tools::testkit::all};
	let mut t = launched();
	play(&mut t, COUNTING, 1_798_639_863_000);
	let tape = Tape::new(&t, std::path::Path::new("/work")).node("");
	let spans: Vec<_> = all(&tape, "row")
		.into_iter()
		.map(|span| {
			let p = span.props();
			let ran = p
				.get("t1")
				.map(|end| end.as_u64().unwrap() - p["t0"].as_u64().unwrap());
			(p["label"].as_str().unwrap(), ran)
		})
		.collect();
	assert_eq!(spans, [("one", Some(6_817)), ("Bash echo two && sleep 4", None)]);
}
