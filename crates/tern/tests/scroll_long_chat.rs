//! Scrolling up a long chat moves it by the wheel's travel. Its transcript
//! windows its blocks, sizing the ones not mounted by estimates, and a
//! collapsed tool card holding long output is estimated by all of it: as
//! the window reaches it the card measures thousands of px shorter. The
//! view holds its place as a block and how far into it
//! ([`stencil_termview::Spot`]), so that never moves what it shows; held as
//! px into the transcript, it snapped back down to the end.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface holding 80 turns of a prompt, a reply and a
//! collapsed tool card with 200 lines of output.

mod hermetic;

use serde_json::{Value, json};
use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Turns in the transcript.
const TURNS: usize = 80;
/// Wheel travel per step (px, upward).
const STEP: f64 = 100.0;
/// Steps scrolled up from the end.
const STEPS: usize = 60;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Block `id`'s top in the viewport (px), while it is mounted.
fn top_of(session: &mut Session<Tern>, id: &str) -> Option<f64> {
	let dump = run(session, &format!("dump .sf-main > [data-id=\"{id}\"]")).expect("dump");
	let rect = dump["elements"].get(0)?["rect"].as_array()?.clone();
	rect[1].as_f64()
}

/// Turn `k`: a prompt, a reply and a collapsed tool card.
fn turn(k: usize, output: &str) -> [Value; 3] {
	let prose =
		"The quick brown fox jumps over the lazy dog while the transcript keeps growing. ".repeat(6);
	[
		json!({"id": format!("u{k}"), "k": "card", "p": {"role": "omp.user", "tone": "user"}, "c": [
			{"id": format!("u{k}.0"), "k": "md", "p": {"text": format!("step {k}")}},
		]}),
		json!({"id": format!("a{k}"), "k": "col", "p": {"role": "omp.assistant"}, "c": [
			{"id": format!("a{k}.0"), "k": "md", "p": {"text": format!("{prose}\n\n{prose}")}},
		]}),
		json!({"id": format!("b{k}"), "k": "card", "p": {
			"role": "omp.tool.bash", "key": format!("call_{k}"), "status": "done",
			"collapsible": true, "collapsed": true, "preview": {"lines": 10}, "head": format!("b{k}.head"),
		}, "c": [
			{"id": format!("b{k}.head"), "k": "row", "p": {"gap": "sm", "align": "baseline"}, "c": [
				{"id": format!("b{k}.head/0"), "k": "text", "p": {"lines": 1, "grow": 1, "spans": [{"t": "Bash", "s": "toolTitle strong"}]}},
			]},
			{"id": format!("b{k}.1"), "k": "code", "p": {"lang": "bash", "role": "omp.tool.bash.command", "text": "seq 1 200"}},
			{"id": format!("b{k}.2"), "k": "ansi", "p": {"follow": false, "preview": {"lines": 10}, "role": "omp.tool.bash.output", "text": output}},
		]}),
	]
}

#[test]
fn scrolling_up_a_long_chat_follows_the_wheel() {
	let mut session = hermetic::session("scroll-long-chat");
	let out = std::env::temp_dir().join(format!("stencil-scroll-long-chat-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let output = (1..=200)
		.map(|i| format!("output line {i}"))
		.collect::<Vec<_>>()
		.join("\n");
	let blocks: Vec<Value> = (0..TURNS).flat_map(|k| turn(k, &output)).collect();
	let ids: Vec<String> = blocks
		.iter()
		.map(|b| b["id"].as_str().expect("block id").to_owned())
		.collect();
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("long-chat.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("scroll-long-chat", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		&format!("surface-play {:?}", file.display().to_string()),
		"wait 500",
		"scroll -100000",
		"wait 500",
		"move 600 400",
	] {
		run(&mut session, line);
	}
	for step in 0..STEPS {
		// The topmost block starting in the viewport, newest first: only the
		// mounted ones near the end are asked.
		let mut seen = None;
		for id in ids.iter().rev() {
			match top_of(&mut session, id) {
				Some(y) if (0.0..700.0).contains(&y) => seen = Some((id.clone(), y)),
				Some(_) => {},
				None if seen.is_some() => break,
				None => {},
			}
		}
		let (id, before) = seen.unwrap_or_else(|| panic!("step {step}: no block starts in view"));
		run(&mut session, &format!("wheel 0 -{STEP}"));
		run(&mut session, "wait 300");
		let moved = top_of(&mut session, &id).map(|after| after - before);
		assert!(
			moved.is_some_and(|m| (m - STEP).abs() < 1.0),
			"step {step}: scrolling up {STEP} px moved {id} by {moved:?}"
		);
	}
}
