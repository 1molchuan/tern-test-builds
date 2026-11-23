//! A phone merge card can be resolved on its first tap after opening.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs a headless control command, failing the test on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|err| panic!("{line}: {err}"))
}

#[test]
fn a_first_tap_keeps_ours_on_a_newly_opened_merge_card() {
	let mut session = hermetic::session("phone-merge");
	session
		.open(
			"phone-merge",
			hermetic::work("phone-merge"),
			Viewport { width: 390.0, height: 844.0, scale: 3.0 },
			false,
			"",
		)
		.expect("Tern boots");
	for line in ["phone", "home-indicator 34", "ready", "file scratch rows.rs"] {
		run(&mut session, line);
	}

	let buttons = run(&mut session, "tree .ed-mg-ours").expect("merge buttons");
	let rect = &buttons["nodes"][0]["rect"];
	let [x, y, w, h] = [0, 1, 2, 3].map(|i| rect[i].as_f64().expect("button coordinates"));
	run(&mut session, &format!("touch tap 1 {} {}", x + w / 2.0, y + h / 2.0));

	let kept = run(&mut session, "tree .ed-mg-res-t").expect("merge result");
	assert_eq!(kept["nodes"][0]["text"], "✓ Resolved (Ours)");
	let left = run(&mut session, "tree .ed-mg-card").expect("remaining conflicts");
	assert_eq!(left["count"], 1, "only the tapped conflict is resolved");
}
