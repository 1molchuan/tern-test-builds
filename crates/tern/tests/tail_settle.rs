//! A transcript followed at its end settles there. Its last reply is long
//! Markdown, mounted a chunk at a time (`stencil_surface`'s `md` kind), and
//! the tail it is followed at moves with every chunk's height: a chunk whose
//! height depended on where the viewport was (measured as the estimate a
//! nested window drew for it out of view, as its content in view) moved the
//! tail, which moved it into view and back out, every frame. The reply's end
//! then flickered between resting on the dock and a blank gap above it.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock
//! with timing on: omp's recorded session (`omp-scrollback.jsonl`), still
//! open, with a long reply (`omp-long-reply.md`) appended.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The top and bottom (px) of the first element `selector` matches.
fn edges(session: &mut Session<Tern>, selector: &str) -> (f64, f64) {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	let (top, h) = (rect[1].as_f64(), rect[3].as_f64());
	let (Some(top), Some(h)) = (top, h) else {
		panic!("no {selector} box: {dump}");
	};
	(top, top + h)
}

/// omp's recorded session without its closing message, then a frame
/// appending a prompt and a long Markdown reply to the transcript.
fn recording() -> String {
	let session = include_str!("../goldens/fixtures/omp-scrollback.jsonl");
	let reply = include_str!("../goldens/fixtures/omp-long-reply.md");
	let mut lines: Vec<String> = session
		.lines()
		.filter(|line| serde_json::from_str::<Value>(line).is_ok_and(|record| record["verb"] != "x"))
		.map(str::to_owned)
		.collect();
	let frame = json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 229, "ops": [
		["add", "zu", "main", null, {"id": "zu", "k": "card", "p": {"role": "omp.user", "tone": "user"}, "c": [
			{"id": "zu.0", "k": "md", "p": {"text": "summarize what changed"}},
		]}],
		["add", "za", "main", null, {"id": "za", "k": "col", "p": {"role": "omp.assistant"}, "c": [
			{"id": "za.t0", "k": "md", "p": {"text": reply}},
		]}],
	]}});
	lines.push(frame.to_string());
	lines.join("\n") + "\n"
}

#[test]
fn a_long_reply_at_the_tail_rests_on_the_dock() {
	let mut session = hermetic::session("tail-settle");
	let out = std::env::temp_dir().join(format!("stencil-tail-settle-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("long-reply.jsonl");
	std::fs::write(&file, recording()).expect("recording");
	let viewport = Viewport { width: 1208.0, height: 602.0, scale: 1.0 };
	session
		.open("tail-settle", out, viewport, false, "")
		.expect("tern boots");
	for line in
		["window-focus on", "ready", &format!("surface-play {:?}", file.display().to_string())]
	{
		run(&mut session, line);
	}
	run(&mut session, "wait 1000");
	let dock = edges(&mut session, ".tv-dock").0;
	for frame in 0..8 {
		run(&mut session, "wait 8");
		let end = edges(&mut session, ".tv-block").1;
		assert!(
			(end - dock).abs() < 0.5,
			"frame {frame}: the transcript ends at {end}, not on the dock at {dock}"
		);
	}
	// Settled, its frames (the caret's blink) lay out once at most: nothing
	// keeps measuring the reply into a new height.
	run(&mut session, "perf mark");
	run(&mut session, "wait 500");
	let settled = run(&mut session, "perf since").expect("perf since replies");
	let flushes = settled["flushes"]["max"].as_f64().unwrap_or(0.0);
	assert!(
		flushes <= 1.0,
		"a settled tail's frame ran {flushes} style and layout passes: {settled}"
	);
}
