//! The New tab button's block strip: a plain click on + opens a terminal
//! tab; a secondary press stretches the strip out of it; a click on + then
//! still opens a terminal tab, folding it; a block's icon opens that block
//! in a tab of its own and folds the strip; dragged onto a pane's edge instead,
//! it opens its block on that side of the pane, in the same tab.
//!
//! Headless ([`hermetic::session`]).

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

/// How many elements `selector` matches.
fn count(session: &mut Session<Tern>, selector: &str) -> usize {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"].as_array().map_or_default(Vec::len)
}

/// The first shown element `selector` matches (other tabs' panes keep
/// theirs, hidden): its left, top, width and height.
fn rect(session: &mut Session<Tern>, selector: &str) -> DRect {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	dump["elements"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|e| {
			let r = e["rect"].as_array()?;
			let [x, y, w, h] = [0, 1, 2, 3].map(|i| r.get(i).and_then(Json::as_f64));
			Some(DRect::new(x?, y?, w?, h?))
		})
		.find(|r| r.w > 0.0 && r.h > 0.0)
		.unwrap_or_else(|| panic!("{selector}: nothing shown in {dump}"))
}

/// The tabs in the bar.
fn tabs(session: &mut Session<Tern>) -> usize {
	count(session, "nav#tabbar .tb-tabs > button.tt")
}

#[test]
fn the_new_tab_button_opens_terminals_and_its_strip_opens_blocks() {
	let mut session = hermetic::session("tab-add-strip");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"tab-add-strip",
			std::env::temp_dir().join("stencil-tab-add-strip"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	run(&mut session, "layout tiles");
	run(&mut session, "ready");
	let start = tabs(&mut session);

	run(&mut session, "click .tb-add");
	run(&mut session, "wait 300");
	assert_eq!(tabs(&mut session), start + 1, "a click on + opens a tab");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "and leaves the strip folded");

	run(&mut session, "click .tb-add right");
	run(&mut session, "wait 400");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 1, "a secondary press opens the strip");
	assert_eq!(count(&mut session, ".tb-add.open[aria-expanded=true]"), 1);
	run(&mut session, "click .tb-add");
	run(&mut session, "wait 400");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "a click on + folds the strip");
	assert_eq!(tabs(&mut session), start + 2, "and opens a tab");

	run(&mut session, "click .tb-add right");
	run(&mut session, "wait 400");
	run(&mut session, "click .tb-blk[aria-label=Browser]");
	run(&mut session, "wait 500");
	assert_eq!(tabs(&mut session), start + 3, "a block's icon opens a tab");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "and folds the strip");
	assert_eq!(
		count(&mut session, "input[aria-label=Address]"),
		1,
		"the new tab holds the browser, alone"
	);

	let pane = rect(&mut session, ".tn-pane.on");
	let (x, y, w, h) = (pane.x, pane.y, pane.w, pane.h);
	run(&mut session, "click .tb-add right");
	run(&mut session, "wait 400");
	run(&mut session, "hover .tb-add");
	run(&mut session, "down");
	run(&mut session, &format!("move {} {}", x + w / 2.0, y + h / 2.0));
	let (left, mid) = (x + w * 0.1, y + h / 2.0);
	let dropped =
		run(&mut session, &format!("drop {left} {mid} text \"tern-block:new_shell_block\" copy"))
			.expect("the browser takes the terminal");
	assert_eq!(dropped["op"], "copy");
	run(&mut session, "drag-end copy");
	run(&mut session, "wait 500");
	assert_eq!(tabs(&mut session), start + 3, "a block dropped on a pane opens no tab");
	assert_eq!(count(&mut session, ".tb-blocks.open"), 0, "and folds the strip");
	let term = rect(&mut session, ".tn-pane.on");
	let address = rect(&mut session, "input[aria-label=Address]");
	assert!(
		term.x + term.w <= x + w / 2.0 + 1.0 && address.x >= x + w / 2.0,
		"the terminal takes the browser's left half and focus: terminal {}+{}, address at {}, pane \
		 was {x}+{w}",
		term.x,
		term.w,
		address.x
	);
}
