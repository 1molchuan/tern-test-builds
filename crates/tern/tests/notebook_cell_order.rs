//! A notebook cell turned into another kind keeps its place: the first
//! cell of the `tour` fixture becomes Raw and stays first. Before, the
//! rebuilt cell's view was mounted at the end of the list and stayed there,
//! the cells' order (unchanged) saying nothing needed reordering.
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

/// Whether each cell in the list, in DOM order, is a Raw cell.
fn raw_cells(session: &mut Session<Tern>) -> Vec<bool> {
	let dump = run(session, "dump .nb-cells > .nb-cell").expect("dump");
	dump["elements"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|e| e["path"].as_str())
		.map(|path| {
			path
				.rsplit('>')
				.next()
				.is_some_and(|el| el.split('.').any(|c| c == "kraw"))
		})
		.collect()
}

#[test]
fn a_cell_turned_into_another_kind_keeps_its_place() {
	let mut session = hermetic::session("notebook-cell-order");
	let viewport = Viewport { width: 1280.0, height: 900.0, scale: 1.0 };
	session
		.open(
			"notebook-cell-order",
			std::env::temp_dir().join("stencil-notebook-cell-order"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, "notebook fixture tour");
	let before = raw_cells(&mut session);
	assert!(before.len() > 2 && !before[0], "the fixture starts with a cell that isn't Raw");

	run(&mut session, "notebook select 0");
	run(&mut session, "notebook kind raw");
	run(&mut session, "wait 200");
	let after = raw_cells(&mut session);
	let mut expected = before;
	expected[0] = true;
	assert_eq!(after, expected, "the first cell, now Raw, is still first");
}
