//! Coming back from another agent's transcript shows the main one at its
//! end. omp views a subagent by replacing every block of its transcript
//! with the agent's, and goes back to the main session by replacing them
//! with the main transcript again, rebuilt under new ids. The viewport,
//! scrolled up through the agent's history, was held on a block that no
//! longer existed: it fell back to the block at the same index, or to the
//! same px into the transcript, and the main transcript showed scrolled
//! back by about as far.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface holding a header and a main transcript, which
//! a frame swaps for an agent's and a later frame swaps back.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Turns in each transcript.
const TURNS: usize = 16;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Block `id`'s bottom in the viewport (px), while it is mounted.
fn bottom_of(session: &mut Session<Tern>, id: &str) -> Option<f64> {
	let dump = run(session, &format!("dump .sf-main > [data-id=\"{id}\"]")).expect("dump");
	let rect = dump["elements"].get(0)?["rect"].as_array()?.clone();
	Some(rect[1].as_f64()? + rect[3].as_f64()?)
}

/// The blocks of a transcript whose ids start with `tag`: turns of a
/// prompt and a long reply.
fn transcript(tag: &str) -> Vec<Value> {
	let prose =
		"The quick brown fox jumps over the lazy dog while the transcript keeps growing. ".repeat(8);
	(0..TURNS)
		.flat_map(|k| {
			[
				json!({"id": format!("{tag}u{k}"), "k": "card", "p": {"role": "omp.user", "tone": "user"}, "c": [
					{"id": format!("{tag}u{k}.0"), "k": "md", "p": {"text": format!("step {k}")}},
				]}),
				json!({"id": format!("{tag}a{k}"), "k": "col", "p": {"role": "omp.assistant"}, "c": [
					{"id": format!("{tag}a{k}.0"), "k": "md", "p": {"text": format!("{prose}\n\n{prose}\n\n{prose}")}},
				]}),
			]
		})
		.collect()
}

/// Ops replacing the blocks of transcript `from` with transcript `to`.
fn swap(from: &[Value], to: Vec<Value>) -> Vec<Value> {
	from
		.iter()
		.map(|b| json!(["del", b["id"]]))
		.chain(
			to.into_iter()
				.map(|b| json!(["add", b["id"].clone(), "main", null, b])),
		)
		.collect()
}

#[test]
fn the_main_transcript_comes_back_at_its_end() {
	let mut session = hermetic::session("scroll-agent-switch");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-agent-switch-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let header = json!({"id": "welcome", "k": "card", "p": {"role": "omp.welcome"}, "c": [
		{"id": "welcome.0", "k": "md", "p": {"text": "omp"}},
	]});
	let (main, agent, back) = (transcript("m"), transcript("s"), transcript("n"));
	let last = back
		.last()
		.and_then(|b| b["id"].as_str())
		.expect("last block")
		.to_owned();
	let mut blocks = vec![header];
	blocks.extend(main.iter().cloned());
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
		]}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 2, "ops": swap(&main, agent.clone())}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 3, "ops": swap(&agent, back)}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("agent-switch.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 900.0, height: 700.0, scale: 1.0 };
	session
		.open("scroll-agent-switch", out, viewport, false, "")
		.expect("tern boots");
	for line in ["ready", &format!("surface-play {file:?} until 1"), "wait 500"] {
		run(&mut session, line);
	}
	// The main transcript, followed: where its last block ends.
	let end = bottom_of(&mut session, &format!("ma{}", TURNS - 1)).expect("the end shows");
	// Viewing the agent, scrolled back through its history.
	for line in [&format!("surface-play {file:?} from 1 until 2"), "wait 500", "move 450 300"] {
		run(&mut session, line);
	}
	for _ in 0..20 {
		run(&mut session, "wheel 0 -150");
		run(&mut session, "wait 50");
	}
	run(&mut session, "wait 500");
	assert!(
		bottom_of(&mut session, &format!("sa{}", TURNS - 1)).is_none_or(|y| y > end + 1000.0),
		"the agent's transcript is scrolled back"
	);
	for line in [&format!("surface-play {file:?} from 2"), "wait 500"] {
		run(&mut session, line);
	}
	let shown = bottom_of(&mut session, &last);
	assert!(
		shown.is_some_and(|y| (y - end).abs() < 2.0),
		"the main transcript's last block ends at {shown:?}, not at {end} as it did before"
	);
}
