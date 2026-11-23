//! A press that focuses an omp pane also activates what it lands on, end to
//! end on a headless Tern: with omp's pane left and a shell focused right,
//! omp's composer is folded; pressing a code block's Copy in the omp pane
//! focuses it, and the composer stays folded until the release, so the
//! Copy under the pointer stays put and is clicked. Before, the composer
//! unfolded at the press, moved the transcript up under the pointer, and
//! the release landed beside the button: nothing was copied.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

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

/// The (text, rect) of the visible elements `selector` matches.
fn shown(session: &mut Session<Tern>, selector: &str) -> Vec<(String, DRect)> {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| {
				let r = n["rect"].as_array()?;
				let rect =
					DRect::from([0, 1, 2, 3].map(|i| r.get(i).and_then(Json::as_f64).unwrap_or(0.0)));
				Some((n["text"].as_str().unwrap_or_default().to_owned(), rect))
			})
			.collect()
	})
}

#[test]
fn a_press_that_focuses_an_omp_pane_clicks_its_copy() {
	let mut session = hermetic::session("surface-focus-click");
	let out =
		std::env::temp_dir().join(format!("stencil-surface-focus-click-out-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let viewport = Viewport { width: 1315.0, height: 912.0, scale: 1.0 };
	session
		.open("surface-focus-click", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"layout tiles",
		"ready",
		"surface-play \"goldens/fixtures/omp-chat.jsonl\" until 3",
		"wait 500",
		"split right",
		"wait 700",
	] {
		run(&mut session, line);
	}
	assert!(!shown(&mut session, ".sf-folded").is_empty(), "omp's composer folds");
	let (width, height) = (f64::from(viewport.width), f64::from(viewport.height));
	let copies = shown(&mut session, ".code-copy");
	let at = copies
		.iter()
		.rev()
		.map(|(_, r)| *r)
		// In omp's (left) pane, clear of the folded composer at its foot.
		.find(|r| r.x < width / 2.0 && r.y > 0.0 && r.y + r.h < height - 200.0)
		.unwrap_or_else(|| panic!("no Copy in omp's pane: {copies:?}"));
	let c = at.center();
	let (cx, cy) = (c.x, c.y);
	// Whether a Copy's center is the pressed one's: a held `.btn` shrinks
	// about its center (`:active`'s scale), so its box does not stay equal.
	let at_press =
		|r: &DRect| (r.x + r.w / 2.0 - cx).abs() < 0.5 && (r.y + r.h / 2.0 - cy).abs() < 0.5;
	run(&mut session, &format!("move {cx} {cy}"));
	run(&mut session, &format!("down {cx} {cy}"));
	// Long enough for an unfolding composer to finish moving the transcript.
	run(&mut session, "wait 500");
	let held = shown(&mut session, ".code-copy");
	assert!(held.iter().any(|(_, r)| at_press(r)), "the pressed Copy stays put: {held:?}");
	run(&mut session, &format!("up {cx} {cy}"));
	run(&mut session, "wait 50");
	let copied = shown(&mut session, ".code-copy");
	assert!(
		copied.iter().any(|(text, _)| text == "Copied"),
		"the release clicks the Copy it pressed: {copied:?}"
	);
	run(&mut session, "wait 700");
	assert!(shown(&mut session, ".sf-folded").is_empty(), "the composer unfolds after the click");
	let moved = shown(&mut session, ".code-copy");
	assert!(
		!moved.iter().any(|(_, r)| at_press(r)),
		"unfolding moves the transcript, so a release after it would miss: {moved:?}"
	);
}
