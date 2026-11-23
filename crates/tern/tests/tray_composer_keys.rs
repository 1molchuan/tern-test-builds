//! Keys pressed while omp's agents tray has the keyboard, end to end on a
//! headless Tern: a window chord leaves the keyboard with the tray, and the
//! composer's editing keys hand it back and edit the draft. Before, they
//! ran while the tray still had the keyboard, so native editing never
//! applied and ⌘A (Ctrl+A with Ctrl and ⌘ swapped) selected nothing.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The draft "fix consequtive bugs" with omp applying `edit`, under a tray
/// of agent cards whose second frame asks for the keyboard.
const FIXTURE: &str = "goldens/fixtures/omp-tray-composer.jsonl";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The composer's natively selected words: its selected runs' text (which
/// `tree` trims), joined by spaces.
fn draft_selected(session: &mut Session<Tern>) -> String {
	let tree = run(session, "tree .sf-ed-sel").expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| n["text"].as_str())
			.collect::<Vec<_>>()
			.join(" ")
	})
}

/// The class of the focused element: the tray's row (`sf-tray-strip`) or
/// the grid's input (`tv-input`).
fn focused(session: &mut Session<Tern>) -> &'static str {
	let ui = &session.app().ui;
	let focus = ui.focused();
	["sf-tray-strip", "tv-input"]
		.into_iter()
		.find(|class| focus.is_some_and(|n| ui.has_class(n, class)))
		.unwrap_or("elsewhere")
}

#[test]
fn composer_keys_from_the_tray_edit_the_draft() {
	let mut session = hermetic::session("tray-composer-keys");
	let out =
		std::env::temp_dir().join(format!("stencil-tray-composer-keys-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("tray-composer-keys", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, &format!("surface-play \"{FIXTURE}\" until 1"));
	run(&mut session, "wait 700");
	run(&mut session, &format!("surface-play \"{FIXTURE}\" from 1 until 2"));
	run(&mut session, "wait 400");
	assert_eq!(focused(&mut session), "sf-tray-strip", "omp moved the keyboard to the tray");

	// Reset Font Size: the window's, so the tray keeps the keyboard.
	run(&mut session, "key Meta+0");
	run(&mut session, "wait 200");
	assert_eq!(focused(&mut session), "sf-tray-strip", "a window chord leaves the tray focused");

	run(&mut session, "key Meta+a");
	run(&mut session, "wait 200");
	assert_eq!(draft_selected(&mut session), "fix consequtive bugs", "⌘A selects the draft");
	assert_eq!(focused(&mut session), "tv-input", "the composer has the keyboard back");
}
