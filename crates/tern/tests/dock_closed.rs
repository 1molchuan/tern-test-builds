//! A pane's earlier omp sessions leave no room over the live one's composer.
//! Every session a pane ran keeps its dock region in the pane's dock, empty
//! once the session closed; the chat style's padding used to give each one a
//! box, stacking a blank band over the composer that grew by a row with every
//! session the pane ran.
//!
//! Headless ([`hermetic::session`]): omp's chat (`omp-chat.jsonl`) played to
//! its close, then again, live.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

const NAME: &str = "dock-closed";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The top (px) of every element `selector` matches; 0 for one without a box.
fn tops(session: &mut Session<Tern>, selector: &str) -> Vec<f64> {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"]
		.as_array()
		.into_iter()
		.flatten()
		.map(|e| {
			e["rect"][1]
				.as_f64()
				.unwrap_or_else(|| panic!("a {selector} rect: {dump}"))
		})
		.collect()
}

#[test]
fn closed_sessions_leave_no_room_over_the_composer() {
	let mut session = hermetic::session(NAME);
	let file = hermetic::work(NAME).join("chat.jsonl");
	std::fs::write(&file, include_str!("../goldens/fixtures/omp-chat.jsonl")).expect("recording");
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open(NAME, hermetic::work(NAME), viewport, false, "")
		.expect("tern boots");
	let play = format!("surface-play {:?}", file.display().to_string());
	for line in ["ready", &play, "wait 300", &format!("{play} until 3"), "wait 500"] {
		run(&mut session, line);
	}
	for style in ["Reader", "Spine"] {
		if style != "Reader" {
			for line in [&format!("palette \"Chat style: {style}\""), "key Enter", "wait 500"] {
				run(&mut session, line);
			}
		}
		let regions = tops(&mut session, ".tv-dock > .sf-dock");
		assert_eq!(regions.len(), 2, "{style}: the closed session's dock region and the live one's");
		let dock = tops(&mut session, ".tv-dock")[0];
		let live = regions[1];
		assert!(
			(live - dock).abs() < 0.5,
			"{style}: the live session's dock region starts at {live}, under the closed one's room \
			 from the dock's top at {dock}"
		);
	}
}
