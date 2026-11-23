//! A transcript of long replies opens at its end and scrolls by the wheel's
//! travel both ways. Each reply is one block several viewports tall whose
//! markdown mounts only the chunks near the viewport, sizing the rest by
//! estimates; chunks measured as the viewport reaches them change the
//! reply's height above what shows, which the transcript's ruler (one child
//! per reply) can't see. Held only by the ruler, the view lurched against
//! the wheel at every step and opened short of the end.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Replies in the transcript.
const TURNS: usize = 12;
/// Wheel travel per step (px).
const STEP: f64 = 100.0;
/// Steps scrolled up from the end; half as many back down.
const STEPS: usize = 30;
/// The viewport's height (px).
const HEIGHT: f32 = 800.0;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (text, rect) of the elements `selector` matches.
fn boxes(session: &mut Session<Tern>, selector: &str) -> Vec<(String, DRect)> {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| {
				let r = n["rect"].as_array()?;
				let rect =
					DRect::from([0, 1, 2, 3].map(|i| r.get(i).and_then(Json::as_f64).unwrap_or(0.0)));
				Some((n["text"].as_str().unwrap_or_default().to_owned(), rect))
			})
			.collect()
	})
}

/// The paragraph starting nearest the viewport's middle: its leading words
/// (unique per paragraph) and its top.
fn reading(session: &mut Session<Tern>) -> (String, f64) {
	let middle = f64::from(HEIGHT) / 2.0;
	let shown = boxes(session, ".sf-main p, .sf-main li");
	shown
		.iter()
		.filter(|(text, r)| {
			(0.0..f64::from(HEIGHT) - 50.0).contains(&r.y) && text.starts_with("Turn ")
		})
		.min_by(|a, b| (a.1.y - middle).abs().total_cmp(&(b.1.y - middle).abs()))
		.map_or_else(
			|| panic!("no paragraph shows: {shown:?}"),
			|(text, r)| (text.split('.').next().unwrap_or_default().to_owned(), r.y),
		)
}

/// Paragraph or list item `key`'s top, while it is mounted.
fn top_of(session: &mut Session<Tern>, key: &str) -> Option<f64> {
	boxes(session, ".sf-main p, .sf-main li")
		.into_iter()
		.find(|(text, _)| text.split('.').next() == Some(key))
		.map(|(_, r)| r.y)
}

/// Reply `k`: prose paragraphs one source line each (wrapping to many
/// rows), a list and a code fence, in a few dozen markdown chunks.
fn reply(k: usize) -> [Value; 2] {
	let filler = "The frame loop settles once per drawn frame and the credit window refills from \
	              the bytes each frame carried. "
		.repeat(4);
	let output = (0..8)
		.map(|i| format!("test frame::ack_{i} ... ok"))
		.collect::<Vec<_>>()
		.join("\n");
	let closing: Vec<String> = (0..4)
		.map(|j| format!("Turn {k} closing {j}. {filler}"))
		.collect();
	let mut parts = Vec::new();
	for j in 0..14 {
		parts.push(format!("Turn {k} paragraph {j}. {filler}"));
		if j % 5 == 2 {
			parts.push(
				(0..6)
					.map(|i| format!("- Turn {k} item {j}-{i}. {filler}"))
					.collect::<Vec<_>>()
					.join("\n"),
			);
		}
		if j % 5 == 4 {
			let code = (0..10)
				.map(|i| format!("let x{i} = frame.ack({i});"))
				.collect::<Vec<_>>();
			parts.push(format!("```rust\n{}\n```", code.join("\n")));
		}
	}
	[
		json!({"id": format!("u{k}"), "k": "card", "p": {"role": "omp.user", "tone": "user"}, "c": [
			{"id": format!("u{k}.0"), "k": "md", "p": {"text": format!("step {k}")}},
		]}),
		json!({"id": format!("a{k}"), "k": "col", "p": {"role": "omp.assistant"}, "c": [
			{"id": format!("a{k}.0"), "k": "md", "p": {"text": parts.join("\n\n")}},
			{"id": format!("a{k}.b"), "k": "card", "p": {"role": "omp.tool.bash", "status": "done"}, "c": [
				{"id": format!("a{k}.b.out"), "k": "ansi", "p": {"follow": false, "text": output}},
			]},
			{"id": format!("a{k}.1"), "k": "md", "p": {"text": closing.join("\n\n")}},
		]}),
	]
}

#[test]
fn a_transcript_of_long_replies_opens_at_its_end_and_follows_the_wheel() {
	let mut session = hermetic::session("scroll-long-reply");
	let out = std::env::temp_dir().join(format!("stencil-scroll-long-reply-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let mut blocks: Vec<Value> = (0..TURNS).flat_map(reply).collect();
	blocks.push(json!({"id": "recap", "k": "text", "p": {"text": "Recap of the last turn."}}));
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("long-reply.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 900.0, height: HEIGHT, scale: 1.0 };
	session
		.open("scroll-long-reply", out, viewport, false, "")
		.expect("tern boots");
	// Timed frames paint, as a window's do: the windows mount past the
	// viewport only once it painted.
	for line in
		["ready", "perf on", &format!("surface-play {:?}", file.display().to_string()), "wait 500"]
	{
		run(&mut session, line);
	}
	let recap = boxes(&mut session, ".sf-main > [data-id=\"recap\"]");
	let boxed = recap.first().expect("the recap is mounted").1;
	let (y, h) = (boxed.y, boxed.h);
	assert!(
		y >= 0.0 && y + h <= f64::from(HEIGHT),
		"the transcript opens at its end: recap at {y}+{h}"
	);
	run(&mut session, "move 450 400");
	let steps = std::iter::repeat_n(-STEP, STEPS).chain(std::iter::repeat_n(STEP, STEPS / 2));
	for (step, dy) in steps.enumerate() {
		let (key, before) = reading(&mut session);
		run(&mut session, &format!("wheel 0 {dy} phase changed"));
		run(&mut session, "wait 300");
		let after = top_of(&mut session, &key)
			.unwrap_or_else(|| panic!("step {step}: {key:?} left the viewport"));
		let moved = after - before;
		assert!((moved + dy).abs() < 1.0, "step {step}: wheel 0 {dy} moved {key:?} {moved} px");
	}
}
