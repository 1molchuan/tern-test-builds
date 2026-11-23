//! A chat's turn marks (the prompts' ticks on the scrollbar's rail) stay
//! put while the transcript scrolls under them once every block was
//! measured, and the scroll never steps back.
//!
//! They jumped about: a tick moved with each block its virtual window
//! mounted and released, by three slips. A drawn prompt was placed by its
//! box (its border edge, after transforms) and the others by the ruler (their
//! margin edge); a prompt that was the window's first child lost its
//! `:not(:first-child)` margin, and the extent measured there stayed after
//! the window moved on; and a block mounted lays out once before its fit
//! clamps it, the marks read off that layout staying until the next scroll
//! read them again, every tick below it a few px low meanwhile.
//!
//! Headless ([`hermetic::session`]): omp's recorded session
//! (`omp-scrollback.jsonl`, long enough that the transcript windows its
//! blocks), scrolled through to its start and back to its end to measure
//! every block, then up again a wheel step at a time. The ticks and the
//! thumb are read off `state`'s report of the focused pane's rail.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The recording.
const FIXTURE: &str = "goldens/fixtures/omp-scrollback.jsonl";
/// Most a tick may move (px) while the transcript scrolls: the track's
/// rounding, not a block's margin (about 0.6 px at this length).
const STEADY: f64 = 0.3;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The focused pane's rail: its ticks' tops and its thumb's top (px).
fn rail(session: &mut Session<Tern>) -> (Vec<f64>, f64) {
	let state = run(session, "state").expect("state");
	let rail = &state["focused"]["rail"];
	let marks = rail["marks"]
		.as_array()
		.map_or_default(|marks| marks.iter().filter_map(Json::as_f64).collect());
	let thumb = rail["thumb"][0]
		.as_f64()
		.unwrap_or_else(|| panic!("the rail has a thumb: {rail}"));
	(marks, thumb)
}

#[test]
fn turn_marks_hold_still_while_a_measured_transcript_scrolls() {
	let mut session = hermetic::session("turn-marks");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	let out = std::env::temp_dir().join(format!("stencil-turn-marks-{}", std::process::id()));
	session
		.open("turn-marks", out, viewport, false, "")
		.expect("tern boots");
	let play = format!("surface-play \"{FIXTURE}\" until 224");
	for line in ["ready", &play, "wait 700", "move 640 400"] {
		run(&mut session, line);
	}
	// Every block measured: through to the start and back to the end.
	for _ in 0..80 {
		run(&mut session, "wheel 0 -120");
	}
	for _ in 0..80 {
		run(&mut session, "wheel 0 120");
	}
	// Scrolled back off the tail, as every step below is.
	run(&mut session, "wheel 0 -60");
	let (marks, mut thumb) = rail(&mut session);
	assert!(marks.len() > 3, "the transcript has turn marks: {marks:?}");

	for step in 0..120 {
		run(&mut session, "wheel 0 -60");
		let (now, at) = rail(&mut session);
		assert_eq!(now.len(), marks.len(), "step {step}: the marks {now:?} were {marks:?}");
		for (i, (&was, &is)) in marks.iter().zip(&now).enumerate() {
			assert!(
				(is - was).abs() <= STEADY,
				"step {step}: mark {i} moved from {was} to {is} ({now:?} were {marks:?})"
			);
		}
		assert!(
			at <= thumb + 0.01,
			"step {step}: scrolling up moved the thumb down, {thumb} to {at}"
		);
		thumb = at;
	}
	assert!(thumb < marks[0], "the steps scrolled back to the transcript's start");
}
