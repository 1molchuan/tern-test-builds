//! The Files pane follows the window's width as it changes: past the narrow
//! threshold it floats over the stage, wider it pushes the stage over, both
//! ways, without being toggled.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"));
}

/// A fresh window `name`, `width` px wide (device scale 1), with the Files
/// pane open on a small tree.
fn files(name: &str, width: f32) -> Session<Tern> {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width, height: 700.0, scale: 1.0 };
	session
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	for line in ["ready", "files fixture small", "ready", "files wait"] {
		run(&mut session, line);
	}
	session
}

/// Whether the pane floats over the stage (`html.ft-over`).
fn floats(session: &mut Session<Tern>) -> bool {
	let ui = &session.app().ui;
	ui.has_class(ui.root(), "ft-over")
}

#[test]
fn widening_a_narrow_window_docks_the_pane() {
	let mut session = files("files-widen", 700.0);
	assert!(floats(&mut session), "a 700px window is narrow");
	run(&mut session, "size 1280 700");
	run(&mut session, "wait 50");
	assert!(!floats(&mut session), "a 1280px window has room for it beside the stage");
}

#[test]
fn narrowing_a_wide_window_floats_the_pane() {
	let mut session = files("files-narrow-down", 1280.0);
	assert!(!floats(&mut session));
	run(&mut session, "size 700 700");
	run(&mut session, "wait 50");
	assert!(floats(&mut session), "a 700px window is narrow");
}
