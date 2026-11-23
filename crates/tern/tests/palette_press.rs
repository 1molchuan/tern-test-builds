//! A press on a palette row survives the session changing before the
//! release, end to end on a headless Tern: a running program changes the
//! session many times a second, and re-listing the rows under the press
//! took its target away, so a trackpad's physical click (slower than a tap)
//! switched nothing. The re-list waits for the release instead.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_ui::NodeId;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The current session's name.
fn current(session: &mut Session<Tern>) -> String {
	let s = &session.app().session;
	s.spaces
		.iter()
		.find(|sp| sp.id == s.space)
		.map(|sp| sp.name.clone())
		.expect("a current session")
}

/// The palette's rows.
fn rows(session: &mut Session<Tern>) -> Vec<NodeId> {
	session
		.app()
		.ui
		.query_all(".tn-pl-item")
		.expect("a selector")
}

#[test]
fn a_press_on_a_row_outlives_session_changes() {
	let mut session = hermetic::session("palette-press");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"palette-press",
			std::env::temp_dir().join("stencil-palette-press"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	for line in
		["window-focus on", "ready", "session rename \"side\"", "session new \"main\"", "ready"]
	{
		run(&mut session, line);
	}

	// The session changes between the press and the release: the click
	// still switches.
	run(&mut session, "sessions \"side\"");
	run(&mut session, "hover .tn-pl-item");
	run(&mut session, "down");
	run(&mut session, "rename \"changed\"");
	run(&mut session, "up");
	assert_eq!(current(&mut session), "side", "the press lost its click");

	// Released off the rows: no click, and the held re-list follows.
	run(&mut session, "sessions \"\"");
	run(&mut session, "hover .tn-pl-item");
	let before = rows(&mut session);
	run(&mut session, "down");
	run(&mut session, "rename \"again\"");
	assert_eq!(rows(&mut session), before, "re-listed under the press");
	run(&mut session, "move 5 790");
	run(&mut session, "up");
	run(&mut session, "wait 50");
	assert_eq!(current(&mut session), "side");
	let after = rows(&mut session);
	assert_eq!(after.len(), before.len());
	assert_ne!(after, before, "never re-listed after the release");
}
