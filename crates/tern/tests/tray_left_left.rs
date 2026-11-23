//! ←← into omp's agents tray, end to end on a headless Tern: Tern detects
//! the double tap itself (any two ← in a row under half a second apart,
//! with the composer's draft empty), on the main session and in an agent's
//! view alike, and the tray then keeps the navigation keys.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Three agents and a failing job under an empty draft, omp waiting on
/// them; then omp viewing IntentReview (its viewing header).
const FIXTURE: &str = "goldens/fixtures/omp-tray-viewing.jsonl";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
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

/// The node id of the tray card drawn selected.
fn selected(session: &mut Session<Tern>) -> Option<String> {
	let ui = &session.app().ui;
	ui.query_all(".sf-tray-card[aria-selected='true']")
		.expect("selector")
		.into_iter()
		.find_map(|el| {
			ui.attr(el, "data-id")
				.and_then(|v| v.text())
				.map(|s| s.into_owned())
		})
}

/// Whether the keyboard's selection is on the tray's MAIN bar.
fn main_selected(session: &mut Session<Tern>) -> bool {
	let ui = &session.app().ui;
	!ui.query_all(".sf-tray-main.sel")
		.expect("selector")
		.is_empty()
}

/// ← twice, `gap` ms apart, then a frame for the tray to draw.
fn left_left(session: &mut Session<Tern>, gap: u32) {
	run(session, "key Left");
	run(session, &format!("wait {gap}"));
	run(session, "key Left");
	run(session, "wait 50");
}

/// Escape back to the composer, and long enough that the next Escape is
/// no echo and the next ← starts a pair.
fn leave(session: &mut Session<Tern>) {
	run(session, "key Escape");
	run(session, "wait 700");
	assert_eq!(focused(session), "tv-input", "Escape gave the keyboard back");
}

#[test]
fn left_left_enters_the_tray_from_the_main_session_and_an_agents_view() {
	let mut session = hermetic::session("tray-left-left");
	let out =
		std::env::temp_dir().join(format!("stencil-tray-left-left-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("tray-left-left", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, &format!("surface-play \"{FIXTURE}\" until 1"));
	run(&mut session, "wait 700");
	assert_eq!(focused(&mut session), "tv-input");

	for gap in [20, 150, 450] {
		left_left(&mut session, gap);
		assert_eq!(focused(&mut session), "sf-tray-strip", "←← {gap}ms apart enters");
		assert_eq!(selected(&mut session).as_deref(), Some("tc.AppleMetal"), "on the first card");
		leave(&mut session);
	}
	left_left(&mut session, 600);
	assert_eq!(focused(&mut session), "tv-input", "600ms apart is no ←←");
	// The slow pair's second ← starts the next: a retry works at once.
	run(&mut session, "wait 100");
	run(&mut session, "key Left");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "sf-tray-strip", "a retry right after a miss enters");

	// The navigation keys stay the tray's; ↓ and Tab give the keyboard back.
	run(&mut session, "key Right");
	run(&mut session, "key Up");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "sf-tray-strip", "↑ does nothing");
	assert_eq!(selected(&mut session).as_deref(), Some("tc.IntentReview"));
	run(&mut session, "key Shift+Tab");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "tv-input", "⇧Tab goes back to the composer");
	run(&mut session, "wait 700");

	// In an agent's view ←← enters the tray too, on the viewed agent's card.
	run(&mut session, &format!("surface-play \"{FIXTURE}\" from 1 until 2"));
	run(&mut session, "wait 700");
	assert_eq!(focused(&mut session), "tv-input");
	left_left(&mut session, 150);
	assert_eq!(focused(&mut session), "sf-tray-strip", "←← in an agent's view enters");
	assert_eq!(selected(&mut session).as_deref(), Some("tc.IntentReview"));
	// In the tray ← is the tray's own, however fast: two of them walk to
	// the MAIN bar and never leave the agent's view.
	run(&mut session, "key Left");
	run(&mut session, "wait 100");
	assert_eq!(selected(&mut session).as_deref(), Some("tc.AppleMetal"));
	run(&mut session, "key Left");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "sf-tray-strip");
	assert!(main_selected(&mut session), "← from the first card reaches MAIN");
	run(&mut session, "key Right");
	run(&mut session, "key Right");
	run(&mut session, "wait 50");
	assert_eq!(selected(&mut session).as_deref(), Some("tc.IntentReview"));
	// ⏎ opens with the keyboard staying in the tray, to switch on; Tab
	// takes it to the composer.
	run(&mut session, "key Enter");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "sf-tray-strip", "⏎ keeps the keyboard in the tray");
	assert_eq!(selected(&mut session).as_deref(), Some("tc.IntentReview"));
	run(&mut session, "key Tab");
	run(&mut session, "wait 50");
	assert_eq!(focused(&mut session), "tv-input", "Tab goes to the composer");
}
