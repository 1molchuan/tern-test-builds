//! Auto-save after a delay, end to end on a headless Tern: typing into a
//! file block writes the file by itself once the delay runs out after the
//! last keystroke (not before), and never over a change made on disk that
//! the block had not seen (the conflict bar shows instead).

use std::time::{Duration, Instant};

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The newest file block's state row.
fn block(session: &mut Session<Tern>) -> Json {
	let state = run(session, "state").expect("state");
	state["file_blocks"]
		.as_array()
		.and_then(|b| b.last().cloned())
		.expect("a file block")
}

/// Drives the session until `done` holds for the newest block (the hub
/// answers on its own thread, in real time).
fn until(session: &mut Session<Tern>, what: &str, done: impl Fn(&Json) -> bool) -> Json {
	let start = Instant::now();
	loop {
		run(session, "wait 50");
		let row = block(session);
		if done(&row) {
			return row;
		}
		assert!(start.elapsed() < Duration::from_secs(10), "{what}: {row}");
		std::thread::sleep(Duration::from_millis(20));
	}
}

#[test]
fn after_a_delay_saves_by_itself_but_never_over_a_change_on_disk() {
	let mut session = hermetic::session("autosave");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("autosave", std::env::temp_dir().join("stencil-autosave"), viewport, false, "")
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"file autosave 800",
		"file scratch sample.rs split",
		"file select 0 0",
	] {
		run(&mut session, line);
	}
	let path = block(&mut session)["path"]
		.as_str()
		.expect("a path")
		.to_owned();
	let disk = || std::fs::read_to_string(&path).expect("the scratch file");
	let before = disk();

	// Typing twice 500 ms apart: 500 ms after the second keystroke the
	// delay has not run out (it restarts with each one), so nothing is
	// written yet.
	run(&mut session, r#"type "// one\n""#);
	run(&mut session, "wait 500");
	run(&mut session, r#"type "// two\n""#);
	run(&mut session, "wait 500");
	std::thread::sleep(Duration::from_millis(300));
	run(&mut session, "wait 10");
	assert_eq!(disk(), before, "saved before the delay ran out after the last keystroke");
	assert_eq!(block(&mut session)["dirty"], true);

	// Past the delay: written, and the block is clean.
	run(&mut session, "wait 400");
	until(&mut session, "the delay ran out: saved and clean", |b| b["dirty"] == false);
	assert!(disk().starts_with("// one\n// two\n"), "{}", disk());

	// Unsaved text and an outside change: the delay running out writes
	// nothing; the conflict bar asks.
	run(&mut session, r#"type "// mine\n""#);
	std::fs::write(&path, "// theirs\n").expect("an outside change");
	until(&mut session, "the outside change reached the block", |b| b["bar"] == "conflict");
	run(&mut session, "wait 1200");
	std::thread::sleep(Duration::from_millis(500));
	let row = until(&mut session, "the delay ran out", |_| true);
	assert_eq!(disk(), "// theirs\n", "auto-save wrote over a change on disk");
	assert_eq!(
		(row["dirty"].clone(), row["bar"].clone()),
		(Json::Bool(true), Json::from("conflict"))
	);
}
