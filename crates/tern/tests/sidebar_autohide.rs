//! The hidden sidebar (studio, tabs down the side, hidden with ⌘B) end to
//! end on a headless Tern: ⌥⌫ in a terminal deletes a word there and leaves
//! the column where it is, and the column sliding out and back restyles
//! the column, not the window.
//!
//! ⌥ alone shows the tabs' numbers and, held a moment, brings the hidden
//! column out with them; an ⌥ chord ends them. A focused grid keeps ⌫ from
//! the document's own key listeners, so the numbers follow keys in the
//! capture phase: when they did not, ⌥⌫ left them up until ⌥ went up, and
//! the column slid out and back around every word deleted. Each slide
//! flips a class on the root that `html.tn-vt-out #sidebar > *` tests; when
//! a universal subject there re-matched every element of the window, a
//! slide took over a second in a window holding a long transcript.
//!
//! Unix only: the word delete is the POSIX shells' ⌥⌫ (`ESC DEL`).

#![cfg(unix)]

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Most elements a frame of the column sliding out or back may restyle:
/// the column, its grip and the bar heading it, far fewer than the
/// window's.
const SLIDE_RESTYLED: f64 = 32.0;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Whether the hidden column is out.
fn out(session: &mut Session<Tern>) -> bool {
	let state = run(session, "state").expect("state");
	state["tabs_out"]
		.as_bool()
		.unwrap_or_else(|| panic!("no tabs_out in the state: {state}"))
}

/// Whether the tab lists show their numbers (`.tn-nums` on `#sidebar`).
fn numbers(session: &mut Session<Tern>) -> bool {
	let app = session.app();
	app.ui.has_class(app.regions.sidebar, "tn-nums")
}

/// Sends `input` and lets `ms` pass: the most elements one of those frames
/// restyled, and their `perf since`.
fn slide(session: &mut Session<Tern>, input: &str, ms: f64) -> (f64, Json) {
	run(session, "perf mark");
	run(session, input);
	run(session, &format!("wait {ms}"));
	let since = run(session, "perf since").expect("perf since replies");
	(since["restyled"]["max"].as_f64().unwrap_or(0.0), since)
}

#[test]
fn option_chords_in_a_terminal_leave_the_hidden_sidebar_alone() {
	let mut session = hermetic::session("sidebar-autohide");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"sidebar-autohide",
			std::env::temp_dir().join("stencil-sidebar-autohide"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"layout studio",
		"tabs vertical",
		"tabs autohide on",
		"move 900 400",
		"wait 600",
	] {
		run(&mut session, line);
	}
	assert!(!out(&mut session), "the column starts hidden");

	// ⌥ held alone for a moment brings the column out with the numbers.
	run(&mut session, "keydown Alt");
	assert!(numbers(&mut session), "⌥ alone shows the tabs' numbers");
	run(&mut session, "wait 600");
	assert!(out(&mut session), "⌥ held alone brings the column out");
	run(&mut session, "keyup Alt");
	run(&mut session, "wait 400");
	assert!(!out(&mut session), "releasing ⌥ puts the column back");

	// ⌥⌫ typed as usual, the ⌫ well within that moment: the numbers come
	// and go, the column stays in, and the shell gets the chord.
	run(&mut session, "type \"echo one two\"");
	run(&mut session, "keydown Alt");
	assert!(numbers(&mut session), "⌥ alone shows the tabs' numbers");
	assert!(!out(&mut session), "⌥ brought the column out at once");
	run(&mut session, "key Alt+Backspace");
	assert!(!numbers(&mut session), "the grid kept ⌥⌫ from ending the numbers");
	run(&mut session, "wait 600");
	assert!(!out(&mut session), "the column came out under the ⌥ of ⌥⌫");
	run(&mut session, "keyup Alt");
	run(&mut session, "wait 400");
	assert!(!out(&mut session), "the column came out after ⌥⌫");
	// The word went: the line reads `echo one three`, not `echo one twothree`.
	run(&mut session, "type \"three\"");
	run(&mut session, "expect \"one three\"");

	// Resting on the strip slides the column out and leaving its room slides
	// it back, each restyling the column alone.
	let (restyled, since) = slide(&mut session, "move 2 400", 700.0);
	assert!(out(&mut session), "resting on the strip brings the column out");
	assert!(
		restyled <= SLIDE_RESTYLED,
		"sliding out restyled {restyled} elements in a frame: {}",
		since["nodes"]
	);
	let (restyled, since) = slide(&mut session, "move 900 400", 900.0);
	assert!(!out(&mut session), "leaving the column's room slides it back");
	assert!(
		restyled <= SLIDE_RESTYLED,
		"sliding back restyled {restyled} elements in a frame: {}",
		since["nodes"]
	);
}
