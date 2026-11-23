//! A scrolled-up transcript stays put while omp sends its tool cards again.
//! At the end of a turn omp re-renders the transcript, a `set` of every
//! card's props. A collapsed card with a preview clamps its body to the
//! preview's lines by a custom property; on the card's own element, which
//! the common props' inline style replaces at every `set`, it went with
//! it, so for one layout pass every clamped card stood at its whole
//! output's height. The view, held on what was at its top in that layout,
//! jumped by as much toward the end once the cards clamped again.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface of prose and collapsed tool cards previewing 4
//! of 40 lines, then a frame setting every card again.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Prose and tool card pairs in the transcript.
const PAIRS: usize = 40;
/// Wheel steps of 100 px up from the end before the re-render.
const UP: usize = 20;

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

/// Tool card `k`'s props: a collapsed grep previewing 4 lines.
fn card(k: usize) -> Value {
	json!({
		"name": "grep", "title": "Grep", "target": format!("pattern_{k}"), "targetKind": "pattern",
		"status": "done", "frame": "inline", "collapsible": true, "collapsed": true,
		"preview": {"lines": 4},
	})
}

#[test]
fn a_scrolled_view_stays_while_clamped_cards_render_again() {
	let mut session = hermetic::session("scroll-clamp-rerender");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-clamp-rerender-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let code = (1..=40)
		.map(|i| format!("let value_{i} = compute({i}).unwrap_or_default();"))
		.collect::<Vec<_>>()
		.join("\n");
	let blocks: Vec<Value> = (0..PAIRS)
		.flat_map(|k| {
			[
				json!({"id": format!("p{k}"), "k": "md", "p": {"text": format!("Step {k} greps again.")}}),
				json!({"id": format!("t{k}"), "k": "tool", "p": card(k), "c": [
					{"id": format!("t{k}.c"), "k": "code", "p": {"lang": "rust", "numbers": true, "text": code}},
				]}),
			]
		})
		.collect();
	let again: Vec<Value> = (0..PAIRS)
		.map(|k| json!(["set", format!("t{k}"), card(k)]))
		.collect();
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": blocks}],
		]}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 2, "ops": again}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("clamp-rerender.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 900.0, height: 600.0, scale: 1.0 };
	session
		.open("scroll-clamp-rerender", out, viewport, false, "")
		.expect("tern boots");
	for line in ["ready", &format!("surface-play {file:?} until 1"), "wait 500", "move 450 300"] {
		run(&mut session, line);
	}
	for _ in 0..UP {
		run(&mut session, "wheel 0 -100");
		run(&mut session, "wait 50");
	}
	run(&mut session, "wait 500");
	let (id, before) = (0..PAIRS)
		.map(|k| format!("p{k}"))
		.find_map(|id| {
			top_of(&mut session, &id)
				.filter(|y| (0.0..500.0).contains(y))
				.map(|y| (id, y))
		})
		.expect("a step paragraph in view");
	run(&mut session, &format!("surface-play {file:?} from 1"));
	run(&mut session, "wait 300");
	let after = top_of(&mut session, &id);
	assert!(
		after.is_some_and(|y| (y - before).abs() < 1.0),
		"{id} at {before} moved to {after:?} as the cards rendered again"
	);
}
