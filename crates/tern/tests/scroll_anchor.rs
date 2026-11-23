//! A small scroll inside a long output stays where it lands. An `ansi`
//! block paints only the lines near the viewport
//! ([`stencil_termview::mini`]), so its painted window moves wherever the
//! viewport goes; anchored to it, the pane would read each move as the
//! content moving and scroll on by it, frame after frame, to the output's
//! end.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface holding one 3000-line `ansi` block.

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The output's top in the viewport (px).
fn output_top(session: &mut Session<Tern>) -> f64 {
	let dump = run(session, "dump .tv-mini").expect("dump");
	dump["elements"][0]["rect"][1]
		.as_f64()
		.unwrap_or_else(|| panic!("no .tv-mini box: {dump}"))
}

#[test]
fn a_small_scroll_inside_long_output_stays_where_it_lands() {
	let mut session = hermetic::session("scroll-anchor");
	let out = std::env::temp_dir().join(format!("stencil-scroll-anchor-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let text: Vec<String> = (1..=3000).map(|i| format!("line {i}")).collect();
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col"}],
			["add", "out", "main", null, {"id": "out", "k": "ansi", "p": {"text": text.join("\n")}}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("long-output.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("scroll-anchor", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		&format!("surface-play {:?}", file.display().to_string()),
		"wait 500",
		"scroll -100000",
		"move 600 400",
	] {
		run(&mut session, line);
	}
	// From the live end back into the output, then a little toward the end
	// again: the output moves by the wheel's travel and then holds.
	for dy in [-40.0, 25.0] {
		let before = output_top(&mut session);
		run(&mut session, &format!("wheel 0 {dy}"));
		run(&mut session, "wait 1000");
		let moved = output_top(&mut session) - before;
		assert!((moved + dy).abs() < 0.5, "wheel 0 {dy} moved the output {moved} px");
	}
}
