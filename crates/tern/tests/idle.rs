//! An idle window costs nothing: once the cursor stops blinking (10 s
//! after the last input) a focused window draws no frame, and a background
//! tab's motion redraws only itself.
//!
//! Headless ([`hermetic::session`]: stock shells, no git repository), on the
//! session's virtual 120 Hz clock with timing on (every frame the window
//! would draw is counted, what asked for it included).

mod checkout;
mod hermetic;

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Idle past the caret blink timeout (10 s after the last cursor move), a
/// focused window draws nothing.
#[test]
fn an_idle_window_stops_drawing_once_the_cursor_stops_blinking() {
	let mut session = hermetic::session("idle-timeout");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-idle");
	session
		.open("idle-timeout", out, viewport, false, "")
		.expect("tern boots");
	for line in ["window-focus on", "ready", "git-read", "wait 11000", "perf mark", "wait 3000"] {
		run(&mut session, line);
	}
	let since = run(&mut session, "perf since").expect("perf since replies");
	let frames = since["frames"].as_u64().expect("frames");
	assert!(frames <= 1, "{frames} frames idle past the blink timeout: {since}");
	// A click into the pane restarts the blink.
	for line in ["click .tv-rows", "perf mark", "wait 2000"] {
		run(&mut session, line);
	}
	let since = run(&mut session, "perf since").expect("perf since replies");
	assert!(since["frames"].as_u64().expect("frames") >= 3, "blinking again: {since}");
}

/// A background tab whose title glint and face pulse run redraws only
/// those: the window's recording, which holds the tab strip and the panes,
/// is reused, and each frame records the two animated elements at most.
#[test]
fn a_working_tab_redraws_only_its_motion() {
	let mut session = hermetic::session("working");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 2.0 };
	let out = std::env::temp_dir().join("stencil-idle");
	session
		.open("working", out, viewport, false, "")
		.expect("tern boots");
	let fixture = checkout::crate_dir().join("goldens/fixtures/status-working.txt");
	let feed = format!("feed {:?}", fixture.display().to_string());
	for line in [
		"layout tiles",
		"window-focus off",
		"ready",
		feed.as_str(),
		"tab new",
		"ready",
		"wait 1000",
		"perf mark",
		"wait 2400",
	] {
		run(&mut session, line);
	}
	let since = run(&mut session, "perf since").expect("perf since replies");
	let stat = |key: &str, field: &str| since[key][field].as_f64();
	assert!(stat("fragmentsReused", "p50") >= Some(1.0), "the window is reused: {since}");
	assert!(
		stat("fragmentsRecorded", "max") <= Some(2.0),
		"only the glint and the pulse record: {since}"
	);
}
