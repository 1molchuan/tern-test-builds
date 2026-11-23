//! A wheel step moves the view by its travel while an open card above the
//! viewport re-renders. omp sends a running task card's children again on
//! every update (`del` and `add` of the same ids); the card's context line,
//! a `text` clamped to two lines, shows its whole text until the next fit
//! clamps it again, so for one layout pass the card stands taller above
//! the viewport. Output read between two frames lands before the frame's
//! wheel glide moves the view: the move anchored the view on whatever stood
//! at its new top in that taller layout, and the clamp then threw the view
//! back up by the text's unclamped height, at every update.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface holding an open tool card.

use std::fmt::Write;

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Updates replayed, each during a wheel step's glide.
const UPDATES: u64 = 3;
/// The wheel step: a mouse wheel's notch, towards the end, which glides.
const STEP: &str = "wheel 0 40 lines";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The card's context line: a long `text` clamped to two lines.
fn context() -> Value {
	let text = (1..=60)
		.map(|i| {
			format!("Context sentence {i} names the goal, its constraints and the files it touches.")
		})
		.collect::<Vec<_>>()
		.join(" ");
	json!({"id": "t.0", "k": "text", "p": {"wrap": "word", "lines": 2, "text": text}})
}

/// Markdown of `n` numbered paragraphs, each starting with `word`.
fn paragraphs(word: &str, n: usize) -> String {
	(1..=n)
		.map(|i| format!("{word} {i}: one paragraph of the transcript."))
		.collect::<Vec<_>>()
		.join("\n\n")
}

/// The recording: the open card under an intro, then `UPDATES` frames that
/// send its context line again.
fn recording() -> String {
	let mut records = vec![
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col"}],
			["add", "intro", "main", null, {"id": "intro", "k": "md", "p": {"text": paragraphs("Intro", 30)}}],
			["add", "t", "main", null, {"id": "t", "k": "tool", "p": {
				"name": "task", "title": "Task", "status": "running", "frame": "card",
				"collapsible": true, "collapsed": false,
			}, "c": [
				context(),
				{"id": "t.1", "k": "md", "p": {"text": paragraphs("Step", 80)}},
			]}],
			["add", "outro", "main", null, {"id": "outro", "k": "md", "p": {"text": paragraphs("Outro", 3)}}],
		]}}),
	];
	for s in 2..=UPDATES + 1 {
		records.push(json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": s, "ops": [
			["del", "t.0"],
			["add", "t.0", "t", "t.1", context()],
		]}}));
	}
	let mut lines = String::new();
	for record in &records {
		writeln!(lines, "{record}").expect("recording line");
	}
	lines
}

/// The text and viewport top (px) of the first step paragraph whose top is
/// in the viewport.
fn first_step(session: &mut Session<Tern>) -> (String, f64) {
	let tree = run(session, "tree .sf-main [data-id='t.1'] p").expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|n| Some((n["text"].as_str()?.to_owned(), n["rect"][1].as_f64()?)))
		.find(|(_, y)| *y >= 0.0)
		.unwrap_or_else(|| panic!("no step paragraph in view: {tree}"))
}

/// The viewport top (px) of the step paragraph reading `text`.
fn top_of(session: &mut Session<Tern>, text: &str) -> f64 {
	let tree = run(session, "tree .sf-main [data-id='t.1'] p").expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.find(|n| n["text"].as_str() == Some(text))
		.and_then(|n| n["rect"][1].as_f64())
		.unwrap_or_else(|| panic!("{text:?} is gone: {tree}"))
}

#[test]
fn a_wheel_step_moves_by_its_travel_while_an_open_card_above_rerenders() {
	let mut session = hermetic::session("scroll-card-rerender");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-card-rerender-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("card-rerender.jsonl");
	std::fs::write(&file, recording()).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("scroll-card-rerender", out, viewport, false, "")
		.expect("tern boots");
	// Off the live end, into the card's steps: its context line is above.
	for line in [
		"ready",
		&format!("surface-play {file:?} until 1"),
		"wait 500",
		"scroll -100000",
		"move 600 400",
		"wheel 0 -1200",
		"wait 500",
	] {
		run(&mut session, line);
	}
	// A step with nothing arriving: the travel every step makes.
	let (text, before) = first_step(&mut session);
	run(&mut session, STEP);
	run(&mut session, "wait 300");
	let travel = top_of(&mut session, &text) - before;
	assert!(travel < -1.0, "the wheel step moved {text:?} {travel:.1} px");
	for s in 1..=UPDATES {
		let (text, before) = first_step(&mut session);
		// The update lands before the glide's first frame, as a program's
		// output read between two frames does.
		run(&mut session, STEP);
		run(&mut session, &format!("surface-play {file:?} from {s} until {}", s + 1));
		run(&mut session, "wait 300");
		let moved = top_of(&mut session, &text) - before;
		assert!(
			(moved - travel).abs() < 1.0,
			"update {s}: the wheel step moved {text:?} {moved:.1} px, not {travel:.1}"
		);
	}
}
