//! A long chat transcript streaming into a pane lays out about once a
//! frame: its views and grids fit to the layout the frame's own style and
//! layout pass left (`Doc::fit`) instead of forcing passes of their own,
//! so a frame with nothing arriving runs at most that one pass, and a frame
//! a recorded transcript frame arrives in only a few more, for fits that
//! move what a later fit measures.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock
//! with timing on: omp's recorded session (`omp-scrollback.jsonl`, tool
//! cards and all, long enough that the transcript windows its blocks)
//! played a recorded frame at a time into the left of two split panes.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The recording.
const FIXTURE: &str = "goldens/fixtures/omp-scrollback.jsonl";
/// Recorded frames played before measuring: a long, windowed transcript.
const LEAD: usize = 150;
/// Recorded frames played one at a time while measuring.
const PLAYED: usize = 40;
/// Most style and layout passes the stream's frames may run at p95: the
/// frame's own, the fits reading it without another.
const ARRIVAL_P95: f64 = 1.0;
/// Most passes any frame of the stream may run: a tool card whose output
/// streams, rewraps and clamps (each depth of fits measuring what the one
/// below wrote, then the tail followed again).
const ARRIVAL_MAX: f64 = 7.0;
/// How long the settled transcript idles while measured (ms).
const SETTLED_MS: u64 = 1_000;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A `perf since` statistic.
fn stat(s: &Json, key: &str, of: &str) -> f64 {
	s[key][of].as_f64().unwrap_or(0.0)
}

#[test]
fn a_streaming_transcript_lays_out_about_once_a_frame() {
	let mut session = hermetic::session("transcript");
	let viewport = Viewport { width: 1315.0, height: 912.0, scale: 1.0 };
	let out = std::env::temp_dir().join("stencil-transcript");
	session
		.open("transcript", out, viewport, false, "")
		.expect("tern boots");
	let lead = format!("surface-play \"{FIXTURE}\" until {LEAD}");
	for line in
		["window-focus on", "ready", "split right", "ready", "focus left", &lead, "wait 1000"]
	{
		run(&mut session, line);
	}

	run(&mut session, "perf mark");
	for k in LEAD..LEAD + PLAYED {
		run(&mut session, &format!("surface-play \"{FIXTURE}\" from {k} until {}", k + 1));
		run(&mut session, "wait 17");
	}
	let streamed = run(&mut session, "perf since").expect("perf since replies");
	assert!(
		stat(&streamed, "flushes", "p95") <= ARRIVAL_P95,
		"p95 of style and layout passes a streaming frame: {streamed}"
	);
	assert!(
		stat(&streamed, "flushes", "max") <= ARRIVAL_MAX,
		"most style and layout passes a streaming frame: {streamed}"
	);

	// Settled, the transcript's frames (its timers and spinners) lay out
	// once at most: nothing fits again.
	run(&mut session, "wait 1000");
	run(&mut session, "perf mark");
	run(&mut session, &format!("wait {SETTLED_MS}"));
	let settled = run(&mut session, "perf since").expect("perf since replies");
	assert!(
		stat(&settled, "flushes", "max") <= 1.0,
		"a settled transcript's frame ran more than one style and layout pass: {settled}"
	);
}
