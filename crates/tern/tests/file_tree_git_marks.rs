//! Recycled file-tree rows keep the correct Git mark for the entry they show.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs a control command, panicking on failure.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Checks the visible mark for a modified row. Directories draw their dot
/// with CSS and have no glyph text.
fn mark(session: &mut Session<Tern>, entry: &str, text: &str) {
	let tree =
		run(session, &format!("tree .ft-row.s-mod[data-name='{entry}'] .ft-st")).expect("tree");
	let [mark] = tree["nodes"].as_array().expect("nodes").as_slice() else {
		panic!("expected one status mark for {entry}: {tree}");
	};
	assert_eq!(mark["text"].as_str().unwrap_or_default(), text, "{entry}");
}

#[test]
fn modified_folders_and_files_keep_their_marks_when_rows_are_reused() {
	let mut session = hermetic::session("file-tree-git-marks");
	session
		.open(
			"file-tree-git-marks",
			hermetic::work("file-tree-git-marks"),
			Viewport { width: 1280.0, height: 800.0, scale: 2.0 },
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "reduce-motion on");
	run(&mut session, "files fixture git");
	run(&mut session, "ready");
	run(&mut session, "files expand src");
	mark(&mut session, "view", "");
	mark(&mut session, "lib.rs", "●");

	run(&mut session, "files expand notes");
	mark(&mut session, "view", "");
	mark(&mut session, "lib.rs", "●");

	run(&mut session, "files collapse notes");
	mark(&mut session, "view", "");
	mark(&mut session, "lib.rs", "●");
}
