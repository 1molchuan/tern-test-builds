//! Choosing another session in the session switcher sticks while a file
//! block has focus, end to end on a headless Tern through the real key
//! path: the palette must not hand focus back to the old file block before
//! the switch, whose late `FocusIn` would activate it and switch back.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The name of the shown session.
fn current(session: &mut Session<Tern>) -> String {
	let state = run(session, "state").expect("state");
	state["sessions"]
		.as_array()
		.and_then(|s| s.iter().find(|x| x["current"] == true))
		.and_then(|x| x["name"].as_str())
		.unwrap_or_else(|| panic!("no current session: {}", state["sessions"]))
		.to_owned()
}

#[test]
fn switching_sessions_from_a_file_block_sticks() {
	let mut session = hermetic::session("palette-switch");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"palette-switch",
			std::env::temp_dir().join("stencil-palette-switch"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"session rename \"side\"",
		"session new \"main\"",
		"ready",
		"file scratch sample.rs split",
		"wait 50",
	] {
		run(&mut session, line);
	}
	assert_eq!(current(&mut session), "main");
	run(&mut session, "sessions \"side\"");
	run(&mut session, "key Return");
	run(&mut session, "wait 100");
	assert_eq!(current(&mut session), "side", "the switch was reverted");
}
