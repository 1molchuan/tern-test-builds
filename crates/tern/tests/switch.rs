//! Switching stays instant however much is open: a tab switch, a split, a
//! close and a session switch each settle in the first frame after the
//! command, and that frame's style and layout work does not grow with the
//! tabs hidden in another session (their panes stay mounted, off screen).
//!
//! Headless ([`hermetic::session`]: stock shells, no git repository), on the
//! session's virtual 120 Hz clock with Reduce Motion on (so
//! a split lands at once instead of gliding): `perf mark` before each
//! command, `perf since` after it. Timing is on from the start, so every
//! frame renders as a window's would and the measured frames pay no
//! first-render costs (pipelines, layer targets, glyphs) a window paid long
//! before.

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport, perf::REFRESH_MS};

/// The commands measured, in order, from the second tab of `main`: its
/// first tab and back (`tab prev|next` stay in the session, where `tab <n>`
/// counts every session's tabs), a split and its close, another session.
const SWITCHES: [&str; 5] =
	["tab prev", "tab next", "split right", "close", "session switch \"side\""];

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// One command's settled frames: how many, their `[restyled, laidOut,
/// emitted]`, and the elements behind those counts (`perf since`'s `nodes`).
struct Measured {
	/// Frames up to the settled one.
	frames: u64,
	/// Elements restyled, boxes laid out and written.
	work:   [u64; 3],
	/// Per frame, the element paths behind `work`.
	nodes:  Json,
}

/// What `many` restyled, laid out and wrote that `few` did not (element
/// paths, each surplus occurrence once), for a failure message.
fn surplus(few: &Json, many: &Json) -> String {
	let paths = |nodes: &Json, key: &str| -> Vec<String> {
		nodes
			.as_array()
			.into_iter()
			.flatten()
			.flat_map(|frame| frame[key].as_array().cloned().unwrap_or_default())
			.filter_map(|p| p.as_str().map(str::to_owned))
			.collect()
	};
	["restyled", "laidOut", "emitted"]
		.into_iter()
		.map(|key| {
			let mut left = paths(few, key);
			let extra: Vec<String> = paths(many, key)
				.into_iter()
				.filter(|p| match left.iter().position(|q| q == p) {
					Some(at) => {
						left.swap_remove(at);
						false
					},
					None => true,
				})
				.collect();
			format!("{key} +{}: {extra:#?}\n{key} only with fewer tabs: {left:#?}", extra.len())
		})
		.collect::<Vec<_>>()
		.join("\n")
}

/// Builds session `bulk` with `hidden` tabs more than its first (every other
/// one split), then `side` (one tab) and `main` (two tabs, the second
/// shown), and measures each of [`SWITCHES`].
fn measure(session: &mut Session<Tern>, hidden: usize) -> Vec<Measured> {
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-switch");
	session
		.open(&format!("switch-{hidden}"), out, viewport, false, "")
		.expect("tern boots");
	// The window out of focus: the cursors hold still (hollow), so no blink
	// phase lands in a measured frame.
	for line in
		["reduce-motion on", "window-focus off", "ready", "git-read", "session rename \"bulk\""]
	{
		run(session, line);
	}
	// Every shell at its prompt before anything is measured: a hidden
	// shell still starting would report its title, directory and prompt
	// (and start git reads) inside a measured frame.
	for i in 0..hidden {
		run(session, "tab new");
		run(session, "ready");
		if i % 2 == 0 {
			run(session, "split right");
			run(session, "ready");
		}
	}
	run(session, "git-read");
	for line in [
		"session new \"side\"",
		"ready",
		"session new \"main\"",
		"ready",
		"tab new",
		"ready",
		"git-read",
	] {
		run(session, line);
	}
	SWITCHES
		.iter()
		.map(|line| {
			// The shells quiet before each measurement: the previous command
			// resized panes (a split, a close), and a shell told its new size
			// (after the grid's prompt hold) redraws its prompt a moment
			// later, in real time. `run` lets real time pass until its output
			// deadline; its own prompt line lands then too.
			run(session, "run \"true\"");
			run(session, "perf mark");
			run(session, line);
			let since = run(session, "perf since").expect("perf since replies");
			let settled = &since["settled"];
			assert!(!settled.is_null(), "{line}: never settled: {since}");
			let n = |key: &str| {
				settled[key]
					.as_u64()
					.unwrap_or_else(|| panic!("{line}: no {key} in {since}"))
			};
			eprintln!("{hidden} hidden, {line}: {settled}");
			// Main-thread CPU, which other processes' load (the shells, other
			// tests) does not inflate as it does the phases' wall time. A
			// split forks its shell in this process (no daemon headless).
			let thread = settled["thread"].as_f64().unwrap_or(f64::MAX);
			if *line != "split right" {
				assert!(
					thread < REFRESH_MS,
					"{hidden} hidden, {line}: {thread} ms of CPU, over a refresh: {settled}"
				);
			}
			Measured {
				frames: n("frames"),
				work:   [n("restyled"), n("laidOut"), n("emitted")],
				nodes:  since["nodes"].clone(),
			}
		})
		.collect()
}

#[test]
fn switching_settles_in_one_frame_whatever_is_hidden() {
	let mut session = hermetic::session("switch");
	let few = measure(&mut session, 1);
	let many = measure(&mut session, 7);
	for ((line, few), many) in SWITCHES.iter().zip(&few).zip(&many) {
		assert_eq!(few.frames, 1, "{line}: settled in {} frames", few.frames);
		assert_eq!(many.frames, 1, "{line}: settled in {} frames", many.frames);
		// A split's new shell starts meanwhile: its prompt may reach the
		// frame or not, a prompt's worth of rows, far below what the eleven
		// hidden panes would add. Everything else is exact.
		let slack = |f: u64| {
			if *line == "split right" {
				f / 4 + 32
			} else {
				0
			}
		};
		for (f, m) in few.work.iter().zip(&many.work) {
			assert!(
				*m <= f + slack(*f),
				"{line}: [restyled, laid out, emitted] grew with the hidden tabs: {:?} → {:?}\n{}",
				few.work,
				many.work,
				surplus(&few.nodes, &many.nodes)
			);
		}
	}
}
