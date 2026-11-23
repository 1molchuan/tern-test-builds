//! `PageUp` and `PageDown` in omp's composer page the transcript, as with ⇧
//! held; while its autocomplete list is open at the caret they stay omp's.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface of prompts and replies with the composer in
//! its dock holding the focus, and a later frame opening a list at its
//! caret.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Turns in the transcript.
const TURNS: usize = 4;
/// The composer's editor.
const EDITOR: &str = "k.line/input";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The last reply's top (px), while it is drawn.
fn last_top(session: &mut Session<Tern>) -> Option<f64> {
	let selector = format!(".sf-main > [data-id=\"a{}\"]", TURNS - 1);
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = dump["elements"].get(0)?["rect"].as_array()?.clone();
	rect[1].as_f64()
}

/// Presses `key` and lets the pane settle.
fn press(session: &mut Session<Tern>, key: &str) {
	run(session, &format!("key {key}"));
	run(session, "wait 300");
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
fn page_keys_in_the_composer_page_the_transcript() {
	let mut session = hermetic::session("scroll-composer-page");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-composer-page-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let blocks: Vec<Value> = (0..TURNS)
		.flat_map(|k| turn(k, if k + 1 == TURNS { 30 } else { 6 }))
		.collect();
	let composer = json!({"id": "k", "k": "col", "p": {"role": "omp.editor"}, "c": [
		{"id": "k.line", "k": "row", "p": {"role": "omp.composer.line"}, "c": [
			{"id": EDITOR, "k": "editor", "p": {"text": "/", "cursor": 1, "maxLines": 18}},
		]},
	]});
	let list = json!({"id": "complete", "k": "overlay", "p": {"anchor": {"caret": EDITOR}, "role": "omp.autocomplete"}, "c": [
		{"id": "complete.list", "k": "list", "p": {"selected": "complete.list/help"}, "c": [
			{"id": "complete.list/help", "k": "item", "p": {"label": [{"t": "help"}]}},
		]},
	]});
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
			["add", "dock", "s:1", null, {"id": "dock", "k": "col", "c": [composer]}],
			["add", "layer", "s:1", null, {"id": "layer", "k": "col"}],
			["focus", EDITOR],
		]}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 2, "ops": [
			["add", "complete", "layer", null, list],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("composer-page.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 900.0, height: 700.0, scale: 1.0 };
	session
		.open("scroll-composer-page", out, viewport, false, "")
		.expect("tern boots");
	for line in ["ready", &format!("surface-play {file:?} until 1"), "wait 500"] {
		run(&mut session, line);
	}
	let end = last_top(&mut session).expect("the last reply is drawn");
	press(&mut session, "PageUp");
	let back = last_top(&mut session).expect("the last reply is still drawn");
	assert!(back > end + 300.0, "PageUp moved the last reply from {end} to {back}, not a page down");
	press(&mut session, "PageDown");
	let again = last_top(&mut session).expect("the last reply is drawn");
	assert!(
		again < back - 300.0,
		"PageDown moved the last reply from {back} to {again}, not a page up"
	);
	// With the list open the keys walk it in omp: the transcript stays.
	for line in [&format!("surface-play {file:?} from 1"), "wait 500"] {
		run(&mut session, line);
	}
	let before = last_top(&mut session).expect("the last reply is drawn");
	press(&mut session, "PageUp");
	let listed = last_top(&mut session);
	assert!(
		listed.is_some_and(|y| (y - before).abs() < 1.0),
		"PageUp with the list open moved the last reply to {listed:?} from {before}"
	);
}
