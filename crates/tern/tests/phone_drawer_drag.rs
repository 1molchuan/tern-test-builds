//! A finger pulling the phone drawer out from the left edge moves the whole
//! window card: its top bar and the pane under it travel, shrunk, inside the
//! card's box instead of staying behind at the screen's.

use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The box (x, y, width, height) of the first element `selector` matches.
fn rect(session: &mut Session<Tern>, selector: &str) -> DRect {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	DRect::from(std::array::from_fn(|i| {
		rect[i]
			.as_f64()
			.unwrap_or_else(|| panic!("no {selector} box: {dump}"))
	}))
}

#[test]
fn the_card_carries_its_top_bar_and_pane_while_the_drawer_is_pulled() {
	// The only test in this binary: hermetic sets HOME before starting any
	// threads.
	let mut session = hermetic::session("phone-drawer-drag");
	let out = std::env::temp_dir().join(format!("stencil-phone-drawer-drag-{}", std::process::id()));
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 1.0 };
	session
		.open("phone-drawer-drag", out, viewport, false, "")
		.expect("tern boots");
	for line in ["window-focus on", "ready", "phone on", "wait 600"] {
		run(&mut session, line);
	}

	// Held halfway out, the finger still down: the card has left the edge.
	run(&mut session, "touch down 1 6 420");
	run(&mut session, "touch move 1 150 420 steps 6");
	run(&mut session, "wait 100");
	let card = rect(&mut session, "#tn-ph-win");
	assert!(card.x > 100.0, "the card follows the finger off the edge: {card:?}");

	for part in ["#tn-ph-top", "#panel"] {
		let inside = rect(&mut session, part);
		let (x, y, w, h) = (inside.x, inside.y, inside.w, inside.h);
		assert!(
			x >= card.x - 0.5 && x + w <= card.x + card.w + 0.5,
			"{part} lies inside the card across, not at the screen's width: {:?}",
			[x, w]
		);
		assert!(
			y >= card.y - 0.5 && y + h <= card.y + card.h + 0.5,
			"{part} lies inside the card down, not at the screen's height: {:?}",
			[y, h]
		);
	}
	run(&mut session, "touch up 1 150 420");
}
