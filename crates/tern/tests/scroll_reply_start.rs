//! Jump to start of reply (⌘↑ in a chat) takes a long reply read from its
//! end back to where it starts, then the one before, reply by reply.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface of prompts and replies, the last one long.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Turns in the transcript.
const TURNS: usize = 4;
/// Its default key: ⌘↑ on Apple keyboards, Ctrl+Shift+Z on PCs, where the
/// harness's `Meta` (the shortcut key) is Ctrl; its `ctrl` is the Super key.
const KEY: &str = if cfg!(target_os = "macos") {
	"key Meta+ArrowUp"
} else {
	"key Meta+Shift+z"
};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The first element matching `selector`'s top (px), while it is drawn.
fn top_of(session: &mut Session<Tern>, selector: &str) -> Option<f64> {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = dump["elements"].get(0)?["rect"].as_array()?.clone();
	rect[1].as_f64()
}

/// Reply `k`'s top below the pane's (px), while it is drawn.
fn reply_top(session: &mut Session<Tern>, k: usize) -> Option<f64> {
	let pane = top_of(session, ".tv").expect("the pane");
	Some(top_of(session, &format!(".sf-main > [data-id=\"a{k}\"]"))? - pane)
}

/// Turn `k`: a prompt and a reply of `paragraphs` paragraphs.
fn turn(k: usize, paragraphs: usize) -> [Value; 2] {
	let prose =
		"The quick brown fox jumps over the lazy dog while the transcript keeps growing. ".repeat(6);
	let reply = vec![prose; paragraphs].join("\n\n");
	[
		json!({"id": format!("u{k}"), "k": "card", "p": {"role": "omp.user", "tone": "user"}, "c": [
			{"id": format!("u{k}.0"), "k": "md", "p": {"text": format!("step {k}")}},
		]}),
		json!({"id": format!("a{k}"), "k": "col", "p": {"role": "omp.assistant"}, "c": [
			{"id": format!("a{k}.0"), "k": "md", "p": {"text": reply}},
		]}),
	]
}

#[test]
fn jump_to_start_of_reply_steps_back_reply_by_reply() {
	let mut session = hermetic::session("scroll-reply-start");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-reply-start-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let blocks: Vec<Value> = (0..TURNS)
		.flat_map(|k| turn(k, if k + 1 == TURNS { 30 } else { 6 }))
		.collect();
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("reply-start.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 900.0, height: 700.0, scale: 1.0 };
	session
		.open("scroll-reply-start", out, viewport, false, "")
		.expect("tern boots");
	for line in ["ready", &format!("surface-play {:?}", file.display().to_string()), "wait 500"] {
		run(&mut session, line);
	}
	let last = TURNS - 1;
	// Read from its end: the long reply starts far above the view.
	assert!(
		reply_top(&mut session, last).is_none_or(|y| y < -1000.0),
		"the long reply starts above the view"
	);
	// The palette's command, then its key.
	for line in ["palette \"Jump to start of reply\"", "key Enter", "wait 600"] {
		run(&mut session, line);
	}
	let landed = reply_top(&mut session, last).expect("the long reply is drawn");
	assert!((0.0..40.0).contains(&landed), "the long reply starts {landed} px below the pane's top");
	for k in (0..last).rev() {
		run(&mut session, KEY);
		run(&mut session, "wait 600");
		let at = reply_top(&mut session, k);
		assert!(
			at.is_some_and(|y| (y - landed).abs() < 1.0),
			"reply {k} starts at {at:?}, not at {landed} as the last one did"
		);
	}
	// None starts above the first: the view stays.
	run(&mut session, KEY);
	run(&mut session, "wait 600");
	let at = reply_top(&mut session, 0);
	assert!(at.is_some_and(|y| (y - landed).abs() < 1.0), "the first reply moved to {at:?}");
}
