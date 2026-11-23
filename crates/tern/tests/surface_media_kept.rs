//! A picture a transcript's `media` node named outlives its file, end to
//! end on a headless Tern: an inline surface's slot shows a PNG, the PNG is
//! deleted, and the node is removed and added again (a remount, as
//! scrolling it away and back does): the picture shows again. Before, the
//! new slot read the file again and showed "Not found". A node named while
//! its pane is out of sight shows its picture too, though the file went
//! before the pane showed: its slot never mounted to read it. A screen
//! surface's slot (an app's live view) still reads its file again.
//!
//! Headless ([`hermetic::session`]).

use std::path::Path;

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// A 1200×400 PNG.
const PNG: &[u8] = include_bytes!("../goldens/fixtures/files/wide.png");

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// How many `media` slots of the surface with role `role` show a picture
/// (their Expand button shows), and how many a card.
fn slots(session: &mut Session<Tern>, role: &str) -> (usize, usize) {
	let mut count = |selector: &str| {
		let line = format!("tree [data-surface='{role}'] {selector}");
		run(session, &line).expect("tree")["nodes"]
			.as_array()
			.map_or_default(Vec::len)
	};
	(count(".tn-smedia-full"), count(".ed-mcard"))
}

/// A recording of surface `role` opened in `mode` with a `media` node of
/// `png` (frame 1), which frame 2 removes and frame 3 adds again.
fn recording(role: &str, mode: &str, png: &Path) -> String {
	let shot = json!({"id": "shot", "k": "media", "p": {"path": png}});
	[
		json!({"dir": "out", "verb": "o", "body": {"id": role, "mode": mode, "role": role}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": role, "s": 1, "ops": [
			["add", "main", role, null, {"id": "main", "k": "col", "c": [shot]}],
		]}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": role, "s": 2, "ops": [["del", "shot"]]}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": role, "s": 3, "ops": [
			["add", "shot", "main", null, shot],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat()
}

/// Plays surface `role`'s recording: shows `png`, deletes it, then removes
/// and adds its node again; its slots after ([`slots`]).
fn remount(session: &mut Session<Tern>, out: &Path, role: &str, mode: &str) -> (usize, usize) {
	let png = out.join(format!("{role}.png"));
	std::fs::write(&png, PNG).expect("png");
	let file = out.join(format!("{role}.jsonl"));
	std::fs::write(&file, recording(role, mode, &png)).expect("recording");
	let file = file.display().to_string();
	run(session, &format!("surface-play {file:?} until 1"));
	run(session, "media wait");
	assert_eq!(slots(session, role), (1, 0), "{role}: the picture shows");
	std::fs::remove_file(&png).expect("png deleted");
	run(session, &format!("surface-play {file:?} from 1 until 2"));
	run(session, "wait 100");
	run(session, &format!("surface-play {file:?} from 2"));
	run(session, "media wait");
	slots(session, role)
}

/// Plays surface `role`'s recording into the focused pane at its pace,
/// its `media` node of a PNG arriving once another tab hides the pane;
/// deletes the PNG, shows the pane again: its slots after ([`slots`]).
fn named_out_of_sight(session: &mut Session<Tern>, out: &Path, role: &str) -> (usize, usize) {
	let png = out.join(format!("{role}.png"));
	std::fs::write(&png, PNG).expect("png");
	let shot = json!({"id": "shot", "k": "media", "p": {"path": png}});
	let recording = [
		json!({"t": 0, "dir": "out", "verb": "o", "body": {"id": role, "mode": "inline", "role": role}}),
		json!({"t": 1000, "dir": "out", "verb": "f", "body": {"sf": role, "s": 1, "ops": [
			["add", "main", role, null, {"id": "main", "k": "col", "c": [shot]}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join(format!("{role}.jsonl"));
	std::fs::write(&file, recording).expect("recording");
	run(session, &format!("surface-play {:?} paced", file.display().to_string()));
	run(session, "tab new");
	run(session, "wait 2000");
	run(session, "media wait");
	std::fs::remove_file(&png).expect("png deleted");
	run(session, "tab 1");
	run(session, "media wait");
	slots(session, role)
}

#[test]
fn a_transcript_picture_outlives_its_file() {
	let mut session = hermetic::session("surface-media-kept");
	let out =
		std::env::temp_dir().join(format!("stencil-surface-media-kept-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1000.0, height: 600.0, scale: 1.0 };
	session
		.open("surface-media-kept", out.clone(), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	assert_eq!(
		remount(&mut session, &out, "kept.inline", "inline"),
		(1, 0),
		"the transcript shows the picture it read"
	);
	assert_eq!(
		remount(&mut session, &out, "kept.screen", "screen"),
		(0, 1),
		"the app reads its file again: Not found"
	);
	assert_eq!(
		named_out_of_sight(&mut session, &out, "kept.hidden"),
		(1, 0),
		"the picture named in a tab not shown"
	);
}
