//! The find bar of a file block stays in sight and in one place, end to end
//! on a headless Tern. Only a match the bar would cover at its place in the
//! view's top-right corner drops it to the view's foot: a match on the same
//! rows left of the bar leaves it there. Dropped, it went above the view
//! instead, out of sight, and every further character typed for the same
//! match sent it back and forth: it stays inside the view, down until the
//! match is clear of its place at the top.
//!
//! Headless ([`hermetic::session`]).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Whether the file block's open find bar has dropped to the view's foot;
/// panics when any of it is outside the code view.
fn dropped(session: &mut Session<Tern>) -> bool {
	let ui = &mut session.app().ui;
	let &[bar] = &ui
		.query_all(".tn-pane.file .find-bar.on")
		.expect("a selector")[..]
	else {
		panic!("one open find bar");
	};
	let &[view] = &ui.query_all(".tn-pane.file .ed-code").expect("a selector")[..] else {
		panic!("one code view");
	};
	let (bar_box, view_box) = (ui.rect(bar), ui.rect(view));
	assert!(
		bar_box.y >= view_box.y && bar_box.y + bar_box.h <= view_box.y + view_box.h,
		"the bar (y {}, h {}) left the view (y {}, h {})",
		bar_box.y,
		bar_box.h,
		view_box.y,
		view_box.h
	);
	ui.has_class(bar, "low")
}

#[test]
fn only_a_covered_match_drops_the_bar_and_it_stays() {
	let mut session = hermetic::session("file-find-bar");
	// Wide enough that the fixture's first line starts well left of the bar
	// and ends under it.
	let viewport = Viewport { width: 1600.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-file-find-bar");
	session
		.open("file-find-bar", out, viewport, false, "")
		.expect("tern boots");
	for line in ["window-focus on", "ready", "file open sample.rs split"] {
		run(&mut session, line);
	}

	// "small" starts the fixture's first line, on the bar's rows but left
	// of it: the bar stays.
	run(&mut session, "file find \"small\"");
	assert!(!dropped(&mut session), "the bar dropped for a match beside it");

	// "blocks" ends that line, under the bar, and the view cannot scroll
	// its first line clear: the bar drops, inside the view.
	run(&mut session, "file find \"blocks\"");
	assert!(dropped(&mut session), "the bar stayed over its match");

	// Typing the query again finds the same match at every character: the
	// bar stays where it dropped.
	run(&mut session, "click .tn-pane.file .find-bar .find-in");
	run(&mut session, "key Meta+a");
	for (typed, c) in "blocks".chars().enumerate() {
		run(&mut session, &format!("type \"{c}\""));
		assert!(dropped(&mut session), "the bar went back up after {} characters", typed + 1);
	}

	// A match well below the bar's place at the top: the bar returns there.
	run(&mut session, "file find \"VecDeque\"");
	assert!(!dropped(&mut session), "the bar stayed down with its match clear of the top");
}
