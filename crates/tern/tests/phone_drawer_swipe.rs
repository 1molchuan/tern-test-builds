//! A split tab's pane swipes aside in the phone drawer on a Park and Close of
//! its own: Close ends that pane alone, whichever has focus. A finger that
//! swiped sends no click, so the tap after it is a tap of its own: it shows
//! the tab it lands on.

use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::{Tern, phone};
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The box (x, y, width, height) of the `nth` element `selector` matches.
fn rect(session: &mut Session<Tern>, selector: &str, nth: usize) -> DRect {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][nth]["rect"];
	DRect::from(std::array::from_fn(|i| {
		rect[i]
			.as_f64()
			.unwrap_or_else(|| panic!("no {selector} box {nth}: {dump}"))
	}))
}

/// A finger's tap on the middle of a box.
fn tap(session: &mut Session<Tern>, at: DRect) {
	let c = at.center();
	let (x, y) = (c.x, c.y);
	run(session, &format!("touch down 1 {x} {y}"));
	run(session, &format!("touch up 1 {x} {y}"));
}

/// The shown tab's panes and the one with focus.
fn panes(session: &mut Session<Tern>) -> (Vec<u64>, u64) {
	let state = run(session, "state").expect("state");
	let panes = state["panes"]
		.as_array()
		.expect("the tab's panes")
		.iter()
		.filter_map(|p| p["id"].as_u64())
		.collect();
	(panes, state["focused"]["id"].as_u64().expect("a focused pane"))
}

#[test]
fn a_pane_row_swiped_aside_closes_its_pane_and_the_next_tap_counts() {
	// The only test in this binary: hermetic sets HOME before starting any
	// threads.
	let mut session = hermetic::session("phone-drawer-swipe");
	let out =
		std::env::temp_dir().join(format!("stencil-phone-drawer-swipe-{}", std::process::id()));
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 1.0 };
	session
		.open("phone-drawer-swipe", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"window-focus on",
		"ready",
		"phone on",
		"wait 600",
		"split right",
		"ready",
		"click .ph-menu",
		"wait 600",
	] {
		run(&mut session, line);
	}
	let (split, focused) = panes(&mut session);
	assert_eq!(split.len(), 2, "the tab is split in two");

	// The row of the pane without focus follows the finger left and rests
	// on its actions.
	let pane = rect(&mut session, ".dw-pane:not(.on)", 0);
	let (x, y, w, h) = (pane.x, pane.y, pane.w, pane.h);
	let (from, to, mid) = (x + w * 0.8, x + w * 0.8 - 120.0, y + h / 2.0);
	run(&mut session, &format!("touch down 1 {from} {mid}"));
	run(&mut session, &format!("touch move 1 {to} {mid} steps 8"));
	run(&mut session, &format!("touch up 1 {to} {mid}"));
	run(&mut session, "wait 600");
	let close = rect(&mut session, ".ph-sw-open .ph-sw-act", 1);
	tap(&mut session, close);
	run(&mut session, "wait 600");
	assert_eq!(
		panes(&mut session),
		(vec![focused], focused),
		"Close under a pane's row ends that pane alone"
	);

	let tab = rect(&mut session, ".dw-tab", 0);
	tap(&mut session, tab);
	run(&mut session, "wait 600");
	assert_eq!(phone::state(session.app())["drawer"], false, "the tap after a swipe shows its tab");
}
