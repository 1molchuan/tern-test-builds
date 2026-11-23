//! A transcript keeps its place while its tab is out of sight. Mission
//! Control (and the tab peek) draws the panes of tabs out of sight for its
//! thumbnails, but such a pane is not rendered: its blocks have no layout.
//! Fitted anyway, the transcript measured every block it had mounted as
//! 0 px tall and the pane re-took its scroll anchor from nothing, so a
//! transcript that took output while away came back thrown far up or down,
//! or shifted by what arrived above the line being read.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! a recorded inline surface in one session's tab, Mission Control open
//! from another session while frames arrive at their recorded pace.

use std::fmt::Write;

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The viewport's height (px).
const HEIGHT: f32 = 800.0;
/// The paragraphs of the transcript's own pane.
const SHOWN: &str = ".tn-pane.on .tv-block .sf-main p";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (text, top, bottom) of the transcript's paragraphs, in viewport px.
fn paragraphs_shown(session: &mut Session<Tern>) -> Vec<(String, f64, f64)> {
	let tree = run(session, &format!("tree {SHOWN}")).expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|n| {
			let (y, h) = (n["rect"][1].as_f64()?, n["rect"][3].as_f64()?);
			Some((n["text"].as_str()?.to_owned(), y, y + h))
		})
		.collect()
}

/// The text and top of the first step paragraph starting in the viewport.
fn reading(session: &mut Session<Tern>) -> (String, f64) {
	let shown = paragraphs_shown(session);
	shown
		.iter()
		.find(|(text, y, _)| text.starts_with("Step ") && *y >= 0.0)
		.map_or_else(
			|| panic!("no step paragraph in view: {shown:?}"),
			|(text, y, _)| (text.clone(), *y),
		)
}

/// The top of the paragraph reading `text`.
fn top_of(session: &mut Session<Tern>, text: &str) -> f64 {
	let shown = paragraphs_shown(session);
	shown
		.iter()
		.find(|(t, ..)| t == text)
		.map_or_else(|| panic!("{text:?} is gone: {shown:?}"), |&(_, y, _)| y)
}

/// The bottom of the transcript's last paragraph, which must read
/// `text`.
fn last_bottom(session: &mut Session<Tern>, text: &str) -> f64 {
	let shown = paragraphs_shown(session);
	match shown.last() {
		Some((t, _, bottom)) if t == text => *bottom,
		_ => panic!("the transcript does not end at {text:?}: {shown:?}"),
	}
}

/// Markdown of `n` numbered paragraphs, each starting with `word`.
fn paragraphs(word: &str, n: usize) -> String {
	(1..=n)
		.map(|i| format!("{word} {i}: one paragraph of the transcript."))
		.collect::<Vec<_>>()
		.join("\n\n")
}

/// A frame at recorded time `t` (ms).
fn frame(t: u64, s: u64, ops: &Value) -> Value {
	json!({"t": t, "dir": "out", "verb": "f", "body": {"sf": "s:1", "s": s, "ops": ops}})
}

/// The recording: an open card of steps between an intro and an outro,
/// then two paced plays (`from 1 until 3`, `from 3`) that each start with
/// an empty frame and, two seconds on, add notes above the steps inside
/// the card, and later paragraphs at the transcript's end.
fn recording() -> String {
	let md = |id: &str, text: String| json!({"id": id, "k": "md", "p": {"text": text}});
	let records = [
		json!({"t": 0, "dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		frame(
			0,
			1,
			&json!([
				["add", "main", "s:1", null, {"id": "main", "k": "col"}],
				["add", "intro", "main", null, md("intro", paragraphs("Intro", 30))],
				["add", "t", "main", null, {"id": "t", "k": "tool", "p": {
					"name": "task", "title": "Task", "status": "running", "frame": "card",
					"collapsible": true, "collapsed": false,
				}, "c": [md("t.1", paragraphs("Step", 80))]}],
				["add", "outro", "main", null, md("outro", paragraphs("Outro", 3))],
			]),
		),
		frame(10_000, 2, &json!([])),
		frame(12_000, 3, &json!([["add", "t.0", "t", "t.1", md("t.0", paragraphs("Note", 12))]])),
		frame(20_000, 4, &json!([])),
		frame(22_000, 5, &json!([["add", "late", "main", null, md("late", paragraphs("Late", 12))]])),
	];
	let mut lines = String::new();
	for record in &records {
		writeln!(lines, "{record}").expect("recording line");
	}
	lines
}

/// Plays `play` paced into the transcript's pane, then goes to the other
/// session's tab and holds Mission Control open while the play's second
/// frame arrives, and comes back.
fn away_while(session: &mut Session<Tern>, play: &str) {
	for line in [
		play,
		"session switch \"side\"",
		"peek mission",
		"wait 3000",
		"peek close",
		"session switch \"main\"",
		"wait 500",
	] {
		run(session, line);
	}
}

#[test]
fn a_transcript_keeps_its_place_while_mission_control_draws_it_out_of_sight() {
	let mut session = hermetic::session("scroll-tab-return");
	let out = std::env::temp_dir().join(format!("stencil-scroll-tab-return-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("tab-return.jsonl");
	std::fs::write(&file, recording()).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 1200.0, height: HEIGHT, scale: 1.0 };
	session
		.open("scroll-tab-return", out, viewport, false, "")
		.expect("tern boots");
	// The transcript in session `main`, a shell in session `side`; then off
	// the live end, into the card's steps.
	for line in [
		"ready",
		"session rename \"main\"",
		&format!("surface-play {file:?} until 1"),
		"wait 500",
		"session new \"side\"",
		"ready",
		"session switch \"main\"",
		"wait 500",
		"scroll -100000",
		"move 600 400",
		"wheel 0 -1200",
		"wait 500",
	] {
		run(&mut session, line);
	}
	let (text, before) = reading(&mut session);
	away_while(&mut session, &format!("surface-play {file:?} from 1 until 3 paced"));
	let after = top_of(&mut session, &text);
	assert!(
		(after - before).abs() < 0.5,
		"scrolled up: {text:?} came back at {after:.1} px, not {before:.1}"
	);
	// At the live end, it follows what arrived while away.
	run(&mut session, "scroll -100000");
	run(&mut session, "wait 500");
	let end = last_bottom(&mut session, "Outro 3: one paragraph of the transcript.");
	assert!((0.0..=f64::from(HEIGHT)).contains(&end), "the live end shows: Outro 3 ends at {end}");
	away_while(&mut session, &format!("surface-play {file:?} from 3 paced"));
	let end = last_bottom(&mut session, "Late 12: one paragraph of the transcript.");
	assert!(
		(0.0..=f64::from(HEIGHT)).contains(&end),
		"following: the paragraphs that arrived end at {end}, out of view"
	);
}
