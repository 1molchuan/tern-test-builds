//! A view scrolled up into a transcript keeps its place as output arrives
//! below it, in a scrollback filled to its cap. Output moved the view off
//! the transcript twice over:
//!
//! - on the live screen, the transcript's block moves up a row for every line
//!   the screen scrolls while the terminal's display offset stays at the live
//!   end; the view held its place in the block by the row the block was on, so
//!   the first line lost the block and threw the view to the end;
//! - in a full scrollback, every line drops the oldest one: the display offset
//!   moves back with each line to keep the text in view while the scrollback's
//!   length stays put, which the view took for someone else's scroll (find,
//!   keys) and left the transcript for.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! the default scrollback filled, a recorded inline surface that closes,
//! leaving its transcript, then lines printed after it.

use std::fmt::Write;

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The viewport's height (px).
const HEIGHT: f32 = 800.0;
/// Lines printed before the transcript: more than the default scrollback
/// keeps.
const FILLER: usize = 200_100;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (text, top) of the transcript's paragraphs, in viewport px.
fn paragraphs_shown(session: &mut Session<Tern>) -> Vec<(String, f64)> {
	let tree = run(session, "tree .tv-block .sf-main p").expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|n| Some((n["text"].as_str()?.to_owned(), n["rect"][1].as_f64()?)))
		.collect()
}

/// The text and top of the first paragraph starting in the viewport.
fn reading(session: &mut Session<Tern>) -> (String, f64) {
	let shown = paragraphs_shown(session);
	shown
		.iter()
		.find(|(_, y)| *y >= 0.0)
		.cloned()
		.unwrap_or_else(|| panic!("no paragraph in view: {shown:?}"))
}

/// The top of the paragraph reading `text`, while it is mounted.
fn top_of(session: &mut Session<Tern>, text: &str) -> Option<f64> {
	paragraphs_shown(session)
		.into_iter()
		.find(|(t, _)| t == text)
		.map(|(_, y)| y)
}

/// `n` numbered lines starting with `word`, after a line break.
fn lines(word: &str, n: usize) -> String {
	(1..=n).fold(String::from("\n"), |mut s, i| {
		writeln!(s, "{word} line {i}").expect("line");
		s
	})
}

#[test]
fn a_view_in_a_transcript_keeps_its_place_as_output_arrives_below() {
	let mut session = hermetic::session("scroll-output-below");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-output-below-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let text = (1..=120)
		.map(|i| format!("Turn {i}: one paragraph of the transcript."))
		.collect::<Vec<_>>()
		.join("\n\n");
	let records = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col"}],
			["add", "turns", "main", null, {"id": "turns", "k": "md", "p": {"text": text}}],
		]}}),
		json!({"dir": "out", "verb": "x", "body": {"id": "s:1", "keep": true}}),
	];
	let mut recording = String::new();
	for record in &records {
		writeln!(recording, "{record}").expect("recording line");
	}
	let file = out.join("closed.jsonl").display().to_string();
	std::fs::write(&file, recording).expect("recording");
	// Each batch scrolls the screen by more than its height.
	let [filler, first, second] =
		[("filler", FILLER), ("first", 60), ("second", 60)].map(|(word, n)| {
			let path = out.join(format!("{word}.txt"));
			std::fs::write(&path, lines(word, n)).expect("fixture");
			path.display().to_string()
		});
	let viewport = Viewport { width: 1200.0, height: HEIGHT, scale: 1.0 };
	session
		.open("scroll-output-below", out, viewport, false, "")
		.expect("tern boots");
	// The transcript ends on the live screen; the view goes up into it.
	for line in [
		"ready",
		&format!("feed {filler:?}"),
		&format!("surface-play {file:?}"),
		"wait 500",
		"move 600 400",
		"wheel 0 -1200",
		"wait 500",
	] {
		run(&mut session, line);
	}
	// Scrolling the transcript off the live screen into the scrollback,
	// then on through the full scrollback.
	for batch in [first, second] {
		let (text, before) = reading(&mut session);
		run(&mut session, &format!("feed {batch:?}"));
		run(&mut session, "wait 500");
		let after = top_of(&mut session, &text);
		assert!(
			after.is_some_and(|after| (after - before).abs() < 0.5),
			"{batch}: {text:?} moved from {before:.1} px to {after:?}"
		);
	}
}
