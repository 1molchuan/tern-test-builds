//! Web links open where Settings › General › Links says, end to end on a
//! headless Tern. With "Default browser" (`link_target: Browser`), a web
//! link a terminal or omp opens (`TermHost::open_url`, what their clicks
//! call) and the palette's first row for an address go to the system's
//! browser and open no browser block; ⌥ with a link still opens one.
//!
//! Headless ([`hermetic::session`]).

use serde_json::Value;
use stencil_harness::{Session, Viewport};
use stencil_termview::TermHost as _;
use stencil_tern::{settings::LinkTarget, view::Tern};
use stencil_ui::Modifiers;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The URLs the window asked the system to open, oldest first.
fn opened(session: &mut Session<Tern>) -> Vec<String> {
	let system = run(session, "system").expect("system state");
	system["log"]
		.as_array()
		.into_iter()
		.flatten()
		.filter(|request| request["op"] == "open-url")
		.filter_map(|request| request["url"].as_str().map(str::to_owned))
		.collect()
}

/// How many browser blocks the session has.
fn browser_blocks(session: &mut Session<Tern>) -> usize {
	session
		.app()
		.session
		.panes
		.iter()
		.filter(|p| p.page().is_some())
		.count()
}

#[test]
fn web_links_open_in_the_default_browser_when_tern_is_opted_out() {
	let mut session = hermetic::session("link-target");
	let out = std::env::temp_dir().join(format!("stencil-link-target-out-{}", std::process::id()));
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("link-target", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	session.app().session.settings.link_target = LinkTarget::Browser;
	let pane = session.app().session.focus_id().expect("a focused pane");

	// A link clicked in a terminal or an omp reply.
	session
		.app()
		.open_url(pane, "https://example.com/a", Modifiers::default());
	run(&mut session, "wait 50");
	// The palette's first row for an address.
	run(&mut session, "palette \"example.org\"");
	run(&mut session, "key Enter");
	run(&mut session, "wait 50");
	assert_eq!(opened(&mut session), ["https://example.com/a", "https://example.org"]);
	assert_eq!(browser_blocks(&mut session), 0, "no browser block opened");

	// ⌥ opens the link in the other place: a browser block.
	let alt = Modifiers { alt: true, ..Modifiers::default() };
	session.app().open_url(pane, "https://example.com/b", alt);
	run(&mut session, "wait 50");
	assert_eq!(browser_blocks(&mut session), 1);
	assert_eq!(opened(&mut session).len(), 2, "nothing more went to the system");
}
