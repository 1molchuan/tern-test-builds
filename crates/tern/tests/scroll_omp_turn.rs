//! A real omp turn streaming in below a scrolled-up transcript leaves what
//! the viewport shows where the wheel put it, from the first frame of the
//! turn to its last. On Windows the scrollbar was seen teleporting to the
//! end during omp's output: a turn's tool cards, code previews and the
//! end of the turn (omp sends every card again) each moved a scrolled-up
//! view toward the end.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock:
//! the benchmark's first recorded omp session resumed, then its next turn
//! played at its recorded pace.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::{checkout, hermetic};

/// How far the wheel scrolls up from the end before the turn (px).
const UP: usize = 600;
/// Wheel travel per step (px, upward).
const STEP: usize = 40;
/// One frame on the session's clock (ms).
const FRAME: u64 = 8;
/// The recorded turn's length and then some (ms).
const TURN: u64 = 14_400;
/// How far what shows may settle (px).
const SETTLE: f64 = 4.0;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (leading text, top) of every block of the transcript drawn.
fn blocks(session: &mut Session<Tern>) -> Vec<(String, f64)> {
	let tree = run(session, "tree .sf-main > *").expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| {
				let text: String = n["text"].as_str()?.chars().take(80).collect();
				Some((text, n["rect"].as_array()?.get(1)?.as_f64()?))
			})
			.collect()
	})
}

#[test]
fn an_omp_turn_below_a_scrolled_up_transcript_leaves_the_view_still() {
	let mut session = hermetic::session("scroll-omp-turn");
	let out = std::env::temp_dir().join(format!("stencil-scroll-omp-turn-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let bench = checkout::crate_dir().join("bench/omp");
	let bench = bench.display();
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("scroll-omp-turn", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		"perf on",
		&format!("surface-play \"{bench}/01-resume.jsonl\""),
		"wait 1500",
		"move 600 300",
	] {
		run(&mut session, line);
	}
	for _ in 0..UP / STEP {
		run(&mut session, &format!("wheel 0 -{STEP}"));
		run(&mut session, "wait 30");
	}
	run(&mut session, "wait 800");
	let shown = blocks(&mut session);
	let unique = |text: &String| shown.iter().filter(|(t, _)| t == text).count() == 1;
	let (held, top) = shown
		.iter()
		.find(|(text, y)| (40.0..500.0).contains(y) && unique(text))
		.cloned()
		.expect("a block starts in view");
	run(&mut session, &format!("surface-play \"{bench}/01-turn.jsonl\" paced"));
	for frame in 0..TURN / FRAME {
		run(&mut session, &format!("wait {FRAME}"));
		let at = blocks(&mut session)
			.into_iter()
			.find(|(text, _)| *text == held)
			.map(|(_, y)| y);
		assert!(
			at.is_some_and(|y| (y - top).abs() < SETTLE),
			"frame {frame}: the block at {top} moved to {at:?}"
		);
	}
}
