//! Scrolling up into code blocks moves the transcript by the wheel's travel.
//! A code block mounts only its lines in view between two spacers, and one
//! out of view mounts none: all of it stands in the trailing spacer. The
//! viewport coming back up into such a block from below was anchored on
//! that spacer, and the fit then mounted the lines in view before it, which
//! pushed the spacer, and the viewport with it, down by their height: the
//! transcript snapped back toward the end at every block it scrolled into.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface of prose and 30-line code blocks, too short for
//! the transcript itself to window.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Prose and code pairs in the transcript.
const PAIRS: usize = 6;
/// Wheel travel per step (px, upward).
const STEP: f64 = 40.0;
/// Steps scrolled up from the end: through every code block.
const STEPS: usize = 60;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Block `id`'s box in the viewport (px), while it is mounted.
fn span_of(session: &mut Session<Tern>, id: &str) -> Option<DRect> {
	let dump = run(session, &format!("dump .sf-main > [data-id=\"{id}\"]")).expect("dump");
	let rect = dump["elements"].get(0)?["rect"].as_array()?.clone();
	let [x, y, w, h] = [0, 1, 2, 3].map(|i| rect.get(i).and_then(Json::as_f64));
	Some(DRect::new(x?, y?, w?, h?))
}

/// Block `id`'s top in the viewport (px), while it is mounted.
fn top_of(session: &mut Session<Tern>, id: &str) -> Option<f64> {
	span_of(session, id).map(|r| r.y)
}

#[test]
fn scrolling_up_into_code_blocks_follows_the_wheel() {
	let mut session = hermetic::session("scroll-code-window");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-code-window-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let code = (1..=30)
		.map(|i| format!("let value_{i} = compute({i}).unwrap_or_default();"))
		.collect::<Vec<_>>()
		.join("\n");
	let blocks: Vec<Value> = (0..PAIRS)
		.flat_map(|k| {
			[
				json!({"id": format!("p{k}"), "k": "md", "p": {"text": format!("Step {k} reads the code below.")}}),
				json!({"id": format!("c{k}"), "k": "code", "p": {"lang": "rust", "numbers": true, "text": code}}),
			]
		})
		.collect();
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
	let file = out.join("code-window.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 900.0, height: 600.0, scale: 1.0 };
	session
		.open("scroll-code-window", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		&format!("surface-play {:?}", file.display().to_string()),
		"wait 500",
		"move 450 300",
	] {
		run(&mut session, line);
	}
	for step in 0..STEPS {
		// A block showing now that stays in view a step later. A code block
		// is taller than the 500 px band, so at times no block starts in it.
		let (id, before) = ids
			.iter()
			.find_map(|id| {
				span_of(&mut session, id)
					.filter(|r| r.y < 500.0 && r.y + r.h > 0.0)
					.map(|r| (id.clone(), r.y))
			})
			.unwrap_or_else(|| {
				let tops: Vec<_> = ids
					.iter()
					.map(|id| (id, span_of(&mut session, id)))
					.collect();
				panic!("step {step}: no block in view; spans {tops:?}")
			});
		run(&mut session, &format!("wheel 0 -{STEP}"));
		run(&mut session, "wait 100");
		let moved = top_of(&mut session, &id).map(|after| after - before);
		assert!(
			moved.is_some_and(|m| (m - STEP).abs() < 1.0),
			"step {step}: scrolling up {STEP} px moved {id} by {moved:?}"
		);
	}
}
