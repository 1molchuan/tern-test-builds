//! Choosing another pane in the phone drawer shows it, whatever held focus
//! in the pane left behind. A canvas keeps keyboard focus on its own surface
//! (a terminal's input gives it up), and a drawer pulled in from the edge or
//! raised by Back hands focus back to it as it closes: that focus must not
//! claim the canvas back as the focused pane.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::{Tern, phone};
use stencil_window::Json;

use crate::hermetic;

/// Runs a scenario command against the real document.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|error| panic!("{line}: {error}"))
}

/// What an inspection command (`state`, `dump`) answers.
fn ask(session: &mut Session<Tern>, line: &str) -> Json {
	run(session, line).unwrap_or_else(|| panic!("{line}: no reply"))
}

/// A finger's tap at a point.
fn tap(session: &mut Session<Tern>, x: f64, y: f64) {
	run(session, &format!("touch down 1 {x} {y}"));
	run(session, &format!("touch up 1 {x} {y}"));
}

/// The focused pane's id.
fn focused(session: &mut Session<Tern>) -> u64 {
	ask(session, "state")["focused"]["id"]
		.as_u64()
		.expect("a focused pane")
}

#[test]
fn a_pane_chosen_in_the_drawer_shows_over_a_focused_canvas() {
	// The only test in this binary: hermetic sets HOME before starting any
	// threads. Its directories and this output directory are process-local.
	let mut session = hermetic::session("phone-drawer-switch");
	let out = std::env::temp_dir()
		.join(format!("stencil-phone-drawer-switch-{}", std::process::id()))
		.join("shots");
	session
		.open(
			"phone-drawer-switch",
			out,
			Viewport { width: 390.0, height: 844.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	for line in ["window-focus on", "ready", "phone on", "wait 600"] {
		run(&mut session, line);
	}
	let terminal = focused(&mut session);
	run(&mut session, "canvas new");
	run(&mut session, "canvas wait");
	let canvas = focused(&mut session);
	assert_ne!(canvas, terminal, "the canvas block opened beside the terminal and shows");

	// A tap on the drawing gives its surface the keys.
	tap(&mut session, 195.0, 450.0);
	run(&mut session, "wait 100");
	let held = ask(&mut session, "dump .cv-surface:focus");
	assert_eq!(held["elements"].as_array().map(Vec::len), Some(1), "the canvas holds focus");

	// Pulled in from the edge, the drawer takes focus from the canvas
	// itself (the menu button would have taken it first).
	run(&mut session, "touch down 1 8 400");
	run(&mut session, "touch move 1 64 400 steps 1");
	run(&mut session, "touch up 1 64 400");
	run(&mut session, "wait 600");
	assert_eq!(phone::state(session.app())["drawer"], true, "the fling opened the drawer");

	let rows = ask(&mut session, "dump .dw-pane:not(.on)");
	let rect = rows["elements"][0]["rect"]
		.as_array()
		.expect("the terminal pane's row");
	let at = |i: usize| rect[i].as_f64().expect("a row's box");
	tap(&mut session, at(0) + at(2) / 2.0, at(1) + at(3) / 2.0);
	run(&mut session, "wait 600");
	assert_eq!(phone::state(session.app())["drawer"], false, "choosing a row closes the drawer");
	assert_eq!(focused(&mut session), terminal, "the chosen pane shows, not the canvas left behind");
}
