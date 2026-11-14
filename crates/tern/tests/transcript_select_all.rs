//! ⌘A in an omp chat, end to end on a headless Tern: a click on the
//! conversation's text gives the transcript the focus, so ⌘A selects the
//! chat; typing after that click goes to the composer and takes the focus
//! back, so ⌘A selects the draft. Before, the caret the click left kept the
//! transcript focused while you typed, and ⌘A selected the whole chat.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

mod hermetic;

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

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

/// The document selection's text: the transcript's.
fn chat_selected(session: &mut Session<Tern>) -> String {
	stencil_ui::input::selection_text(&session.app().ui)
}

#[test]
fn typing_after_a_click_in_the_chat_gives_select_all_to_the_draft() {
	let mut session = hermetic::session("transcript-select-all");
	let out = std::env::temp_dir()
		.join(format!("stencil-transcript-select-all-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1315.0, height: 912.0, scale: 1.0 };
	session
		.open("transcript-select-all", out, viewport, false, "")
		.expect("tern boots");
	// The draft "fix consequtive bugs" under one exchange; omp applies `edit`.
	for line in
		["ready", "surface-play \"goldens/fixtures/omp-composer-typo.jsonl\" until 1", "wait 700"]
	{
		run(&mut session, line);
	}
	// On the reply's first line, "The ack path now settles …".
	let reply = "click 300 171";

	run(&mut session, reply);
	run(&mut session, "type \"x\"");
	run(&mut session, "key Meta+a");
	run(&mut session, "wait 200");
	assert_eq!(draft_selected(&mut session), "fix consequtive bugs", "⌘A selects the draft");
	assert_eq!(chat_selected(&mut session), "", "the chat keeps no selection");

	run(&mut session, reply);
	run(&mut session, "key Meta+a");
	run(&mut session, "wait 200");
	let chat = chat_selected(&mut session);
	assert!(
		chat.contains("The ack path now settles") && chat.contains("The budget test covers both."),
		"without typing, ⌘A after the click selects the whole chat: {chat:?}"
	);
}
