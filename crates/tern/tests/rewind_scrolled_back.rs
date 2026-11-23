//! omp's rewind page (Esc Esc) opened over a transcript scrolled back fills
//! its pane. The IME field sat at the terminal cursor's row, out of sight
//! below the scrolled-back transcript, which made the grid's box scrollable;
//! the page scrolling its picked turn into view scrolled that box too, so the
//! page rose out of the pane, its bar near the top over a blank pane.
//!
//! Headless ([`hermetic::session`]): omp's recorded session
//! (`omp-scrollback.jsonl`), still open, scrolled back, then the rewind page
//! of `omp-rewind.jsonl` opening over it.

use serde_json::Value;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The top and bottom (px) of the first element `selector` matches.
fn edges(session: &mut Session<Tern>, selector: &str) -> (f64, f64) {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	let (top, h) = (rect[1].as_f64(), rect[3].as_f64());
	let (Some(top), Some(h)) = (top, h) else {
		panic!("no {selector} box: {dump}");
	};
	(top, top + h)
}

/// omp's recorded session without its closing message, then the rewind
/// page's surface (`s:2`) opening with its picked turn to reveal.
fn recording() -> String {
	let session = include_str!("../goldens/fixtures/omp-scrollback.jsonl");
	let rewind = include_str!("../goldens/fixtures/omp-rewind.jsonl");
	let open = |line: &&str| serde_json::from_str::<Value>(line).is_ok_and(|r| r["verb"] != "x");
	let page = |line: &&str| {
		serde_json::from_str::<Value>(line)
			.is_ok_and(|r| r["body"]["sf"] == "s:2" || r["body"]["id"] == "s:2")
	};
	let lines: Vec<&str> = session
		.lines()
		.filter(open)
		.chain(rewind.lines().filter(open).filter(page))
		.collect();
	lines.join("\n") + "\n"
}

#[test]
fn the_rewind_page_fills_its_pane_over_a_scrolled_back_transcript() {
	let mut session = hermetic::session("rewind-scrolled-back");
	let out = std::env::temp_dir().join(format!("stencil-rewind-scrolled-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("rewind.jsonl");
	std::fs::write(&file, recording()).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("rewind-scrolled-back", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		&format!("surface-play {file:?} until s:1#228"),
		"wait 700",
		"move 500 300",
		"wheel 0 -1500",
		"wait 300",
		&format!("surface-play {file:?} from s:1#228 until s:2#1"),
		"wait 500",
	] {
		run(&mut session, line);
	}
	let (pane_top, pane_bottom) = edges(&mut session, ".tv.covered");
	let (top, bottom) = edges(&mut session, ".tv-cover");
	assert!(
		top >= pane_top && bottom <= pane_bottom,
		"the rewind page spans {top}..{bottom}, out of its pane at {pane_top}..{pane_bottom}"
	);
}
