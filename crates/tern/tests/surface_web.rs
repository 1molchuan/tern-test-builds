//! A web page in a chat (a TSP `web` node, what omp sends for an
//! `<iframe>`), end to end on a headless Tern: the page gets a web view
//! once it shows, its caption follows what the page reports, a click gives
//! it the keyboard, Escape hands the keyboard back to the chat without
//! closing the page, a failed load shows the card with the message, and an
//! unfocused page goes idle after half a minute, its web view gone until
//! clicked.
//!
//! Headless ([`hermetic::session`]): there are no native pages, so the
//! `webview` command plays their reports and no still is ever taken.

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Where the page lives.
const URL: &str = "https://example.com/docs";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The window's web views: each one's address and whether it has the
/// keyboard.
fn pages(session: &mut Session<Tern>) -> Vec<(String, bool)> {
	run(session, "stats").expect("stats")["webviews"]
		.as_array()
		.map_or_default(|views| {
			views
				.iter()
				.map(|view| {
					(
						view["url"].as_str().unwrap_or_default().to_owned(),
						view["focused"].as_bool().unwrap_or_default(),
					)
				})
				.collect()
		})
}

/// `key` of the first visible element matching `selector` (its `text`, its
/// `class`); empty when none shows or it has none.
fn read(session: &mut Session<Tern>, selector: &str, key: &str) -> String {
	run(session, &format!("tree {selector}")).expect("tree")["nodes"][0][key]
		.as_str()
		.unwrap_or_default()
		.to_owned()
}

/// Whether the `web` node's element has `class`.
fn is(session: &mut Session<Tern>, class: &str) -> bool {
	read(session, ".sf-web", "class")
		.split_whitespace()
		.any(|c| c == class)
}

#[test]
fn a_page_in_a_chat_is_live_takes_the_keyboard_on_a_click_and_rests_when_left_alone() {
	let mut session = hermetic::session("surface-web");
	let out = std::env::temp_dir().join(format!("stencil-surface-web-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1000.0, height: 700.0, scale: 1.0 };
	session
		.open("surface-web", out.clone(), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");

	let recording = [
		json!({"dir": "out", "verb": "o", "body": {
			"id": "web.inline", "mode": "inline", "role": "web.inline",
		}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "web.inline", "s": 1, "ops": [
			["add", "main", "web.inline", null, {"id": "main", "k": "col", "c": [
				{"id": "docs", "k": "web", "p": {"url": URL, "title": "The docs", "h": "240px"}},
			]}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("web.jsonl");
	std::fs::write(&file, recording).expect("recording");
	run(&mut session, &format!("surface-play {:?}", file.display().to_string()));
	run(&mut session, "wait 200");

	assert_eq!(pages(&mut session), [(URL.to_owned(), false)], "in view: live, passive");
	assert!(is(&mut session, "live"));
	assert_eq!(read(&mut session, ".sf-web-title", "text"), "The docs");

	run(&mut session, "webview .sf-web-page title \"Example Domain\"");
	run(&mut session, "webview .sf-web-page url \"https://www.example.org/next\"");
	assert_eq!(read(&mut session, ".sf-web-title", "text"), "Example Domain");
	assert_eq!(read(&mut session, ".sf-web-host", "text"), "example.org");

	run(&mut session, "click .sf-web-box");
	run(&mut session, "wait 50");
	assert_eq!(
		pages(&mut session),
		[("https://www.example.org/next".to_owned(), true)],
		"a click gives the page the keyboard"
	);
	assert!(is(&mut session, "focused"));

	run(&mut session, "key Escape");
	run(&mut session, "wait 50");
	assert_eq!(
		pages(&mut session),
		[("https://www.example.org/next".to_owned(), false)],
		"Escape hands the keyboard back; the page stays"
	);
	assert!(!is(&mut session, "focused"));

	run(&mut session, "webview .sf-web-page failed \"The server could not be found\"");
	run(&mut session, "wait 50");
	assert!(pages(&mut session).is_empty(), "a failed page has no web view");
	assert!(is(&mut session, "failed"));
	assert_eq!(read(&mut session, ".sf-web-card-n", "text"), "The server could not be found");

	run(&mut session, "click .sf-web-box");
	run(&mut session, "key Escape");
	run(&mut session, "wait 50");
	assert_eq!(pages(&mut session).len(), 1, "a click tries again");
	assert!(!is(&mut session, "failed"));

	run(&mut session, "wait 31000");
	assert!(pages(&mut session).is_empty(), "left alone half a minute, its web view goes");
	assert!(!is(&mut session, "live"));
	assert_eq!(read(&mut session, ".sf-web-card-n", "text"), "Click to load");
}
