//! The ⌘ underline of a terminal path stays on the path's cells when the
//! layout changes under a still pointer: a path the terminal autowrapped
//! across two rows is underlined on both while ⌘ is held over its second
//! row, and once the grid moves two cells right in its pane (a restyle:
//! no input, output or stage change reaches the link code, only the
//! frame's layout) the underline moves with the path's cells, not left
//! where they were.
//!
//! A selection that is a URL offers the link's items on a right-click
//! anywhere in the pane, not only on the URL's cells.
//!
//! Headless ([`hermetic::session`]).

use serde_json::Value;
use stencil_harness::{Session, Viewport};
use stencil_math::Rect;
use stencil_tern::view::Tern;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The link under the pointer (`Null`: none).
fn link(session: &mut Session<Tern>) -> Value {
	run(session, "state").expect("state")["term_link"].clone()
}

/// The underline's visible segments in the viewport: a zero-height rect
/// whose `x` and `w` are the segment's left and width and whose `y` is its
/// bottom.
fn segments(session: &mut Session<Tern>) -> Vec<Rect> {
	let dump = run(session, "dump .tn-link.on>span").expect("dump");
	dump["elements"]
		.as_array()
		.into_iter()
		.flatten()
		.filter(|e| e["visible"] != false)
		.map(|e| {
			let r = |i: usize| e["rect"][i].as_f64().expect("rect") as f32;
			Rect::new(r(0), r(1) + r(3), r(2), 0.0)
		})
		.filter(|s| s.w > 0.0)
		.collect()
}

/// The viewport rects of the cells link `link` covers, a row each.
fn cells(session: &mut Session<Tern>, link: &Value) -> Vec<Rect> {
	let n = |key: &str| u16::try_from(link[key].as_u64().expect(key)).expect(key);
	let (pane, row, from, len, rows) =
		(link["pane"].as_u64().expect("pane"), n("row"), n("from"), n("cols"), n("rows"));
	let app = session.app();
	let width = app
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.expect("the pane's terminal")
		.screen()
		.cols();
	let grid = app.stage.grid(pane).expect("the pane's grid");
	let (mut at, end) = (u32::from(from), u32::from(from) + u32::from(len));
	let mut out: Vec<Rect> = Vec::new();
	for r in 0..rows {
		let stop = end.min(u32::from(width) * u32::from(r + 1));
		let (col, cols) = (at - u32::from(width) * u32::from(r), stop - at);
		let rect = grid
			.cell_rect(&mut app.ui, row + r, col as u16, cols as u16)
			.expect("a measured grid");
		out.push(rect);
		at = stop;
	}
	out
}

/// Asserts the underline, if one shows, is on the cells of the link under
/// the pointer, one segment a row.
fn underline_on_link(session: &mut Session<Tern>, when: &str) {
	let link = link(session);
	let segs = segments(session);
	if link.is_null() || link["underlined"] != true {
		assert!(segs.is_empty(), "{when}: an underline without a link: {segs:?}");
		return;
	}
	let cells = cells(session, &link);
	assert_eq!(segs.len(), cells.len(), "{when}: a segment per row of {link}: {segs:?}");
	for (seg, cell) in segs.into_iter().zip(cells) {
		let (x, w, bottom) = (seg.x, seg.w, seg.y);
		assert!(
			(x - cell.x).abs() < 0.5 && (w - cell.w).abs() < 0.5,
			"{when}: {x}+{w} under {}+{}",
			cell.x,
			cell.w
		);
		assert!(
			cell.y < bottom && bottom <= cell.y + cell.h + 0.5,
			"{when}: {bottom} in {}+{}",
			cell.y,
			cell.h
		);
	}
}

#[test]
fn a_selected_url_offers_its_link_items() {
	let mut session = hermetic::session("term-link-selected");
	let out =
		std::env::temp_dir().join(format!("stencil-term-link-selected-out-{}", std::process::id()));
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("term-link-selected", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, r#"run "clear && printf 'see https://example.com/a. ok\\n'""#);
	run(&mut session, r#"expect "example.com/a. ok""#);

	let pane = session.app().session.focus_id().expect("a focused pane");
	let mut center = |col: u16| {
		let app = session.app();
		let grid = app.stage.grid(pane).expect("the pane's grid");
		let cell = grid
			.cell_rect(&mut app.ui, 0, col, 1)
			.expect("a measured grid");
		let c = cell.center();
		(c.x, c.y)
	};
	// The space before the URL to the sentence's dot after it.
	let (from, to, word) = (center(3), center(25), center(1));
	run(&mut session, &format!("down {} {}", from.0, from.1));
	run(&mut session, &format!("move {} {}", to.0, to.1));
	run(&mut session, &format!("up {} {}", to.0, to.1));
	let selected = session
		.app()
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.expect("the pane's terminal")
		.screen()
		.selection_text();
	assert_eq!(selected.as_deref(), Some(" https://example.com/a."));

	// Pressed on another word: no link is under the press.
	run(&mut session, &format!("click {} {} right", word.0, word.1));
	let items = run(&mut session, "tree [role=menuitem]").expect("menu items");
	let texts: Vec<_> = items["nodes"]
		.as_array()
		.expect("menu item list")
		.iter()
		.filter_map(|item| item["text"].as_str())
		.collect();
	assert!(
		texts.starts_with(&["Open link in Tern", "Open link in browser", "Copy link"]),
		"the selected URL's items lead the menu: {texts:?}"
	);
}

#[test]
fn the_underline_follows_the_link_when_the_pane_reflows() {
	let mut session = hermetic::session("term-link-follow");
	let file = hermetic::work("term-link-follow").join("sample.rs");
	std::fs::write(&file, "fn a() {}\nfn b() {}\nfn c() {}\n").expect("the sample file");
	let out =
		std::env::temp_dir().join(format!("stencil-term-link-follow-out-{}", std::process::id()));
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("term-link-follow", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	// The path starts six columns before the right edge and wraps.
	run(&mut session, r#"run "clear && printf '%*s%s\\n' $((COLUMNS-6)) '' 'sample.rs:2:4'""#);
	run(&mut session, r#"expect ".rs:2:4""#);

	// ⌘ over the second row's half of the path.
	let pane = session.app().session.focus_id().expect("a focused pane");
	let app = session.app();
	let grid = app.stage.grid(pane).expect("the pane's grid");
	let cell = grid
		.cell_rect(&mut app.ui, 1, 2, 1)
		.expect("a measured grid");
	let c = cell.center();
	let (x, y) = (c.x, c.y);
	run(&mut session, &format!("move {x} {y}"));
	run(&mut session, "keydown Meta");
	run(&mut session, "link-read");
	let held = link(&mut session);
	assert_eq!(held["underlined"], true, "⌘ on the second row underlines the path: {held}");
	assert_eq!(held["rows"], 2, "the path links whole across both rows: {held}");
	underline_on_link(&mut session, "on the second row");

	// The grid moves two cells right under the still pointer, ⌘ held: the
	// pointer is on the path's first cell of that row now.
	let css =
		std::env::temp_dir().join(format!("stencil-term-link-follow-{}.css", std::process::id()));
	let shift = 2.0 * cell.w;
	std::fs::write(&css, format!(".tn-body > .tv {{ position: relative; left: {shift}px; }}"))
		.expect("the stylesheet");
	run(&mut session, &format!("css shift {}", css.display()));
	run(&mut session, "wait 100");
	let app = session.app();
	let grid = app.stage.grid(pane).expect("the pane's grid");
	let moved = grid
		.cell_rect(&mut app.ui, 1, 0, 1)
		.expect("a measured grid");
	assert!((moved.x - cell.x).abs() < 1.0, "the grid moved two cells: {moved:?} from {cell:?}");
	let followed = link(&mut session);
	assert_eq!(followed["underlined"], true, "the path is still under the pointer: {followed}");
	underline_on_link(&mut session, "after the grid moved");

	run(&mut session, "keyup Meta");
	assert!(segments(&mut session).is_empty(), "releasing ⌘ clears the underline");
}
