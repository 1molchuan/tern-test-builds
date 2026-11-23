//! Float with tabs down the side on a headless Tern: the top bar gives way
//! to the tab column, its tools heading the column, and the terminal runs
//! to the window's top.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The `[x, y, width, height]` box of the first element matching `selector`.
fn rect(session: &mut Session<Tern>, selector: &str) -> [f64; 4] {
	let dump = run(session, &format!("dump {selector}")).expect("dump replies");
	let rect = &dump["elements"][0]["rect"];
	std::array::from_fn(|i| {
		rect[i]
			.as_f64()
			.unwrap_or_else(|| panic!("no box for {selector}: {dump}"))
	})
}

#[test]
fn float_side_tabs_put_the_tools_in_the_column() {
	let mut session = hermetic::session("float-side-tabs");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"float-side-tabs",
			std::env::temp_dir().join("stencil-float-side-tabs"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	for line in ["ready", "layout float", "tabs vertical", "wait 400"] {
		run(&mut session, line);
	}
	let column = rect(&mut session, "#sidebar");
	let bar = rect(&mut session, "#tabbar");
	let tools = rect(&mut session, "#tabbar .tb-tools");
	let panel = rect(&mut session, "#panel");
	assert!(
		bar[0] + bar[2] <= column[0] + column[2],
		"the bar {bar:?} reaches past the column {column:?}"
	);
	assert!(tools[0] >= column[0], "the tools {tools:?} sit outside the column {column:?}");
	assert!(
		tools[0] + tools[2] <= column[0] + column[2],
		"the tools {tools:?} sit outside the column {column:?}"
	);
	assert!(panel[1] <= 0.0, "the terminal starts {} px down", panel[1]);
}
