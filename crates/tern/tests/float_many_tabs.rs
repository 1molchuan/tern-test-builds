//! Many tabs under the float layout (⌘T a bunch) keep the shell intact:
//! the glass pill stays inside the window with New tab in reach, its tabs
//! scroll inside it with the active one in view, and the terminal keeps
//! the window under the bar. The pill used to grow with its tabs, centered
//! past both window edges, `+` and the active tab out of reach.
//!
//! Headless ([`hermetic::session`]).

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// The window's width, px.
const WIDTH: f64 = 1280.0;
/// The tab strip inside the pill.
const STRIP: &str = "nav#tabbar>div.tb-in>div.tb-tabs";

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The box (x, y, width, height; px) of the first element `selector`
/// matches.
fn rect(session: &mut Session<Tern>, selector: &str) -> [f64; 4] {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let r = &dump["elements"][0]["rect"];
	match [0, 1, 2, 3].map(|i| r[i].as_f64()) {
		[Some(x), Some(y), Some(w), Some(h)] => [x, y, w, h],
		_ => panic!("no {selector} box: {dump}"),
	}
}

/// Asserts the active tab shows inside the strip.
fn active_shown(session: &mut Session<Tern>, when: &str) {
	let strip = rect(session, STRIP);
	let on = rect(session, &format!("{STRIP}>button.tt.on"));
	assert!(
		on[0] >= strip[0] - 0.5 && on[0] + on[2] <= strip[0] + strip[2] + 0.5,
		"{when}, the active tab at {on:?} is scrolled out of the strip at {strip:?}"
	);
}

#[test]
fn many_tabs_stay_inside_the_float_pill() {
	let mut session = hermetic::session("float-many-tabs");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"float-many-tabs",
			std::env::temp_dir().join("stencil-float-many-tabs"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "layout float");
	run(&mut session, "ready");
	let stage = rect(&mut session, "main#panel>div.tn-stage");
	for _ in 0..29 {
		run(&mut session, "tab new");
	}
	run(&mut session, "wait 500");

	for (selector, what) in
		[("nav#tabbar>div.tb-in", "the pill"), ("nav#tabbar>div.tb-in>button.tb-add", "New tab")]
	{
		let r = rect(&mut session, selector);
		assert!(
			r[0] >= 0.0 && r[0] + r[2] <= WIDTH && r[2] > 0.0,
			"{what} at {r:?} runs past the {WIDTH}px window"
		);
	}
	active_shown(&mut session, "after opening 29 tabs");
	assert_eq!(rect(&mut session, "main#panel>div.tn-stage"), stage, "the terminal moved");

	run(&mut session, "tab 1");
	run(&mut session, "wait 300");
	active_shown(&mut session, "back on the first tab");
}
