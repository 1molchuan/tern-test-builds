//! An idle window costs nothing: with shells at their prompts, a focused
//! terminal and nothing arriving, frames come only for the cursor's blink
//! (a phase change every 530 ms) and restyle and lay out next to nothing.
//!
//! Headless ([`hermetic::session`]: stock shells, no git repository), on the
//! session's virtual 120 Hz clock with timing on (every frame the window
//! would draw is counted, what asked for it included).

mod hermetic;

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

/// How long the window idles (ms): a few blink phases.
const IDLE_MS: u64 = 2_000;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Idles `layout` with a split tab and a second tab (and, with `files`, the
/// Files pane shown on a git fixture, listed and watched, the pointer
/// resting over one of its rows); returns the
/// frames drawn meanwhile and the most elements restyled and boxes laid
/// out in any of them.
fn idle(session: &mut Session<Tern>, layout: &str, files: bool) -> (u64, f64, f64, Json) {
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-idle");
	session
		.open(&format!("idle-{layout}-{files}"), out, viewport, false, "")
		.expect("tern boots");
	let pane: &[&str] = if files {
		&["files fixture git", "ready", "files expand src", "files wait"]
	} else {
		&[]
	};
	let layout_line = format!("layout {layout}");
	for line in
		[layout_line.as_str(), "window-focus on", "ready", "tab new", "ready", "split right", "ready"]
			.into_iter()
			.chain(pane.iter().copied())
			.chain(["git-read"])
	{
		run(session, line);
	}
	if files {
		// The pointer rests over a row: hovering settles and costs nothing.
		let body = run(session, "dump .ft-body").expect("dump");
		let rect = &body["elements"][0]["rect"];
		let (Some(x), Some(y)) = (rect[0].as_f64(), rect[1].as_f64()) else {
			panic!("no .ft-body box: {body}");
		};
		let (x, y) = (x + 60.0, y + 30.0);
		run(session, &format!("move {x} {y}"));
	}
	for line in [
		// Settle what the commands started (a split's motion, the shells'
		// titles).
		"wait 1000",
		"perf mark",
		&format!("wait {IDLE_MS}"),
	] {
		run(session, line);
	}
	let since = run(session, "perf since").expect("perf since replies");
	let frames = since["frames"].as_u64().expect("frames");
	let max = |key: &str| since[key]["max"].as_f64().unwrap_or(0.0);
	(frames, max("restyled"), max("laidOut"), since)
}

#[test]
fn an_idle_window_draws_only_for_the_cursor_blink() {
	let mut session = hermetic::session("idle");
	for layout in ["tiles", "studio", "float"] {
		let (hidden, ..) = idle(&mut session, layout, false);
		for files in [false, true] {
			let (frames, restyled, laid_out, since) = idle(&mut session, layout, files);
			// One frame per blink phase change, one to spare.
			assert!(
				frames <= IDLE_MS / 530 + 2,
				"{layout} (files {files}): {frames} frames in {IDLE_MS} ms idle: {since}"
			);
			// The Files pane shown and watching costs no frame of its own.
			assert!(
				frames <= hidden + 1,
				"{layout}: files shown drew {frames} frames, hidden {hidden}: {since}"
			);
			assert!(
				restyled <= 4.0,
				"{layout} (files {files}): an idle frame restyled {restyled}: {since}"
			);
			assert!(
				laid_out <= 4.0,
				"{layout} (files {files}): an idle frame laid out {laid_out}: {since}"
			);
		}
	}
}
