//! The New tab button's block strip: a plain click on + opens a terminal
//! tab; a secondary press stretches the strip out of it (+ turning into ×);
//! × folds it without opening a tab; a block's icon opens that block in a
//! tab of its own and folds the strip.
//!
//! Headless ([`hermetic::session`]).

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// How many elements `selector` matches.
fn count(session: &mut Session<Tern>, selector: &str) -> usize {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"].as_array().map_or(0, Vec::len)
}

/// The tabs in the bar.
fn tabs(session: &mut Session<Tern>) -> usize {
	count(session, "nav#tabbar .tb-tabs > button.tt")
}

#[test]
fn the_new_tab_button_opens_terminals_and_its_strip_opens_blocks() {
	let mut session = hermetic::session("tab-add-strip");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"tab-add-strip",
			std::env::temp_dir().join("stencil-tab-add-strip"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "layout tiles");
	run(&mut session, "ready");
	let start = tabs(&mut session);

	run(&mut session, "click .tb-add");
	run(&mut session, "wait 300");
	assert_eq!(tabs(&mut session), start + 1, "a click on + opens a tab");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "and leaves the strip folded");

	run(&mut session, "click .tb-add right");
	run(&mut session, "wait 400");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 1, "a secondary press opens the strip");
	assert_eq!(count(&mut session, ".tb-add.open[aria-expanded=true]"), 1);
	run(&mut session, "click .tb-add");
	run(&mut session, "wait 400");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "× folds the strip");
	assert_eq!(tabs(&mut session), start + 1, "without opening a tab");

	run(&mut session, "click .tb-add right");
	run(&mut session, "wait 400");
	run(&mut session, "click .tb-blk[aria-label=Browser]");
	run(&mut session, "wait 500");
	assert_eq!(tabs(&mut session), start + 2, "a block's icon opens a tab");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "and folds the strip");
	assert_eq!(
		count(&mut session, "input[aria-label=Address]"),
		1,
		"the new tab holds the browser, alone"
	);
}
