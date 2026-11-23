//! A right-click on a link in Carly's answer opens its menu (open in Tern,
//! open in the browser, copy) over her card, so each item can be seen and
//! chosen: the card sits above the other menus.
//!
//! Headless ([`hermetic::session`]).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

#[test]
fn a_links_menu_shows_over_carly() {
	let mut session = hermetic::session("carly-links");
	session
		.open(
			"carly-links",
			std::env::temp_dir().join("stencil-carly-links"),
			Viewport { width: 1200.0, height: 800.0, scale: 1.0 },
			false,
			"",
		)
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"carly open",
		"carly ask Q",
		"carly reply See https://example.com/issues/148 and [the docs](https://example.com/docs).",
		"click .tn-carly a right",
	] {
		run(&mut session, line);
	}
	let items = run(&mut session, "tree [role=menuitem]").expect("menu items");
	let items = items["nodes"].as_array().expect("menu item list");
	let texts: Vec<_> = items
		.iter()
		.filter_map(|item| item["text"].as_str())
		.collect();
	assert_eq!(texts, ["Open link in Tern", "Open link in browser", "Copy link"]);
	for item in items {
		let rect = item["rect"].as_array().expect("item rect");
		let at = |i: usize| rect[i].as_f64().expect("rect number");
		let (x, y) = (at(0) + at(2) / 2.0, at(1) + at(3) / 2.0);
		let picked = run(&mut session, &format!("pick {x} {y}")).expect("pick");
		let path = picked["path"].as_str().unwrap_or_default();
		assert!(path.ends_with("button.mi"), "{} is under {path}", item["text"]);
	}
}
