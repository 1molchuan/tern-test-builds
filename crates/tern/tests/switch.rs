//! Tab, pane and session switches settle in one frame with hidden tabs
//! retained in other sessions. Interactive switches stay within a refresh's
//! main-thread CPU budget; shell spawning during a split is measured
//! separately.
//!
//! Headless ([`hermetic::session`]: stock shells, no git repository), on the
//! session's virtual 120 Hz clock with Reduce Motion on (so
//! a split lands at once instead of gliding): `perf mark` before each
//! command, `perf since` after it. Timing is on from the start, so every
//! frame renders as a window's would and the measured frames pay no
//! first-render costs (pipelines, layer targets, glyphs) a window paid long
//! before.

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport, perf::REFRESH_MS};

/// The commands measured, in order, from the second tab of `main`: its
/// first tab and back (`tab prev|next` stay in the session, where `tab <n>`
/// counts every session's tabs), a split and its close, another session.
const SWITCHES: [&str; 5] =
	["tab prev", "tab next", "split right", "close", "session switch \"side\""];

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Builds session `bulk` with `hidden` tabs more than its first (every other
/// one split), then `side` (one tab) and `main` (two tabs, the second
/// shown), and measures each of [`SWITCHES`].
fn measure(session: &mut Session<Tern>, hidden: usize) -> Vec<u64> {
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-switch");
	session
		.open(&format!("switch-{hidden}"), out, viewport, false, "")
		.expect("tern boots");
	// The window out of focus: the cursors hold still (hollow), so no blink
	// phase lands in a measured frame.
	for line in
		["reduce-motion on", "window-focus off", "ready", "git-read", "session rename \"bulk\""]
	{
		run(session, line);
	}
	// Every shell at its prompt before anything is measured: a hidden
	// shell still starting would report its title, directory and prompt
	// (and start git reads) inside a measured frame.
	for i in 0..hidden {
		run(session, "tab new");
		run(session, "ready");
		if i % 2 == 0 {
			run(session, "split right");
			run(session, "ready");
		}
	}
	run(session, "git-read");
	for line in [
		"session new \"side\"",
		"ready",
		"session new \"main\"",
		"ready",
		"tab new",
		"ready",
		"git-read",
	] {
		run(session, line);
	}
	SWITCHES
		.iter()
		.map(|line| {
			// The shells quiet before each measurement: the previous command
			// resized panes (a split, a close), and a shell told its new size
			// (after the grid's prompt hold) redraws its prompt a moment
			// later, in real time. `run` lets real time pass until its output
			// deadline; its own prompt line lands then too.
			run(session, "run \"true\"");
			run(session, "perf mark");
			run(session, line);
			let since = run(session, "perf since").expect("perf since replies");
			let settled = &since["settled"];
			assert!(!settled.is_null(), "{line}: never settled: {since}");
			let frames = settled["frames"]
				.as_u64()
				.unwrap_or_else(|| panic!("{line}: no frames in {since}"));
			// Main-thread CPU, which other processes' load (the shells, other
			// tests) does not inflate as it does the phases' wall time. A
			// split forks its shell in this process (no daemon headless).
			let thread = settled["thread"].as_f64().unwrap_or(f64::MAX);
			if *line != "split right" {
				assert!(
					thread < REFRESH_MS,
					"{hidden} hidden, {line}: {thread} ms of CPU, over a refresh: {settled}"
				);
			}
			frames
		})
		.collect()
}

#[test]
fn switching_settles_in_one_frame_whatever_is_hidden() {
	let mut session = hermetic::session("switch");
	let few = measure(&mut session, 1);
	let many = measure(&mut session, 7);
	for ((line, few), many) in SWITCHES.iter().zip(&few).zip(&many) {
		assert_eq!(*few, 1, "{line}: settled in {few} frames");
		assert_eq!(*many, 1, "{line}: settled in {many} frames");
	}
}
