//! A plugin's host timer runs on a headless session's virtual clock: `t` on
//! the hello fixture's counter block starts a one-second timer that adds a
//! "Rang" badge, and `wait` fires it once virtual time passes the second,
//! never sooner, however long the frames take in real time.
//!
//! Headless ([`hermetic::session`]: an empty home, so the plugins' data and
//! settings are the test's own).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Whether a visible surface badge reads `text`.
fn badge(session: &mut Session<Tern>, text: &str) -> bool {
	let badges = run(session, "tree .sf-badge").expect("tree replies");
	badges["nodes"]
		.as_array()
		.is_some_and(|nodes| nodes.iter().any(|node| node["text"] == text))
}

#[test]
fn a_plugin_timer_fires_when_virtual_time_reaches_it() {
	let mut session = hermetic::session("plugin-timer");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-plugin-timer");
	session
		.open("plugin-timer", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		"plugins fixtures",
		r#"palette "New Counter""#,
		"key Enter",
		r#"plugins expect "Count: 0""#,
		r#"type "t""#,
		"wait 900",
	] {
		run(&mut session, line);
	}
	assert!(badge(&mut session, "-"), "the counter's badges show");
	assert!(!badge(&mut session, "Rang"), "the timer fired before its second");
	run(&mut session, "wait 200");
	assert!(badge(&mut session, "Rang"), "`wait` past its second fired the timer");
}
