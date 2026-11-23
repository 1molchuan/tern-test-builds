//! Many tabs (⌘T a bunch) keep the tab bar intact in every layout with a
//! horizontal strip: New tab stays inside the window with the tabs clear of
//! it, the tabs keep a readable width and scroll in place with the active
//! one in view, and a mouse wheel over them scrolls them sideways. Float's
//! pill used to grow past both window edges; tiles squeezed its tabs down
//! to their icons, the last ones running under +.
//!
//! Headless ([`hermetic::session`]).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The window's width, px.
const WIDTH: f64 = 1280.0;
/// The tab strip.
const STRIP: &str = "nav#tabbar>div.tb-in>div.tb-tabs";
/// The active tab.
const ACTIVE: &str = "nav#tabbar>div.tb-in>div.tb-tabs>button.tt.on";
/// The narrowest a crowded tab gets where its own width is wider (studio's).
const FLOOR: f64 = 84.0;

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

/// Where an edge at `x` (px) paints: on whole px, halves rounding up, as
/// boxes and their clips are pixel-snapped (from 1/64 px, which also absorbs
/// the sums of the dump's rounded numbers).
fn painted(x: f64) -> f64 {
	((x * 64.0).round() / 64.0 + 0.5).floor()
}

/// Asserts the active tab paints whole inside the strip. Compared where
/// they paint: the strip's scroll extent is whole px too, so scrolled to
/// its end it leaves the last tab's own edge up to a pixel past the strip's
/// when their fractions differ, both painting on the same pixel.
fn active_shown(session: &mut Session<Tern>, when: &str) {
	let strip = rect(session, STRIP);
	let on = rect(session, ACTIVE);
	assert!(
		painted(on[0]) >= painted(strip[0]) && painted(on[0] + on[2]) <= painted(strip[0] + strip[2]),
		"{when}, the active tab at {on:?} is scrolled out of the strip at {strip:?}"
	);
}

#[test]
fn many_tabs_scroll_in_the_strip() {
	let mut session = hermetic::session("many-tabs");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("many-tabs", std::env::temp_dir().join("stencil-many-tabs"), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	let layouts = ["float", "tiles", "studio"];
	let mut alone = Vec::new();
	for layout in layouts {
		run(&mut session, &format!("layout {layout}"));
		run(&mut session, "wait 300");
		alone.push(rect(&mut session, ACTIVE)[2]);
	}
	for _ in 0..29 {
		run(&mut session, "tab new");
	}

	for (layout, alone) in layouts.into_iter().zip(alone) {
		run(&mut session, &format!("layout {layout}"));
		run(&mut session, "tab 30");
		run(&mut session, "wait 500");
		let stage = rect(&mut session, "main#panel>div.tn-stage");
		let add = rect(&mut session, "nav#tabbar>div.tb-in>button.tb-add");
		assert!(
			add[0] >= 0.0 && add[0] + add[2] <= WIDTH && add[2] > 0.0,
			"{layout}: New tab at {add:?} runs past the {WIDTH}px window"
		);
		let strip = rect(&mut session, STRIP);
		assert!(strip[0] + strip[2] <= add[0] + 0.5, "{layout}: the tabs at {strip:?} run under +");
		let width = rect(&mut session, ACTIVE)[2];
		assert!(
			width >= alone.min(FLOOR) - 0.5,
			"{layout}: a crowded tab shrank to {width}px ({alone}px alone)"
		);
		active_shown(&mut session, &format!("{layout}, on the last tab"));

		run(&mut session, "tab 1");
		run(&mut session, "wait 300");
		active_shown(&mut session, &format!("{layout}, back on the first tab"));
		let first = rect(&mut session, ACTIVE);
		run(
			&mut session,
			&format!("move {} {}", strip[0] + strip[2] / 2.0, strip[1] + strip[3] / 2.0),
		);
		run(&mut session, "wheel 0 120 lines");
		run(&mut session, "wait 500");
		let moved = rect(&mut session, ACTIVE);
		assert!(
			moved[0] < first[0] - 40.0,
			"{layout}: a mouse wheel over the strip left its first tab at {moved:?} (was {first:?})"
		);
		assert_eq!(
			rect(&mut session, "main#panel>div.tn-stage"),
			stage,
			"{layout}: the terminal moved"
		);
	}
}
