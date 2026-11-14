//! The transcript runs on under the rows omp floats over its composer (HUD
//! pills, the working row) instead of ending at the dock's top, cut off
//! above the first HUD pill: under a flush dock (Spine) it fades out at the
//! composer, under the Reader's floating composer card it runs on under the
//! card too, to the dock's bottom. A chat style without an underlap
//! (Console) still ends it at the dock. Reduce Transparency changes none of
//! it, where it used to cut the transcript off at the dock's top.
//!
//! Headless ([`hermetic::session`]): omp's composer under HUD pills and a
//! working row (`omp-composer-hud.jsonl`).

mod hermetic;

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Switches the chat style to `style` (its palette title's suffix).
fn style(session: &mut Session<Tern>, style: &str) {
	for line in [&format!("palette \"Chat style: {style}\""), "key Enter", "wait 500"] {
		run(session, line);
	}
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

#[test]
fn the_transcript_runs_under_the_floating_rows_by_chat_style() {
	let mut session = hermetic::session("dock-underlap");
	let out = std::env::temp_dir().join(format!("stencil-dock-underlap-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("hud.jsonl");
	std::fs::write(&file, include_str!("../goldens/fixtures/omp-composer-hud.jsonl"))
		.expect("recording");
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("dock-underlap", out, viewport, false, "")
		.expect("tern boots");
	for line in
		["ready", &format!("surface-play {:?} until 1", file.display().to_string()), "wait 700"]
	{
		run(&mut session, line);
	}
	let dock = edges(&mut session, ".sf-dock").1;
	let end = edges(&mut session, ".tv-blocks").1;
	assert!(
		(end - dock).abs() < 0.5,
		"the Reader's transcript ends at {end}, not under its floating card at the dock's bottom at \
		 {dock}"
	);

	for line in ["reduce-transparency on", "wait 500"] {
		run(&mut session, line);
	}
	let dock = edges(&mut session, ".sf-dock").1;
	let end = edges(&mut session, ".tv-blocks").1;
	assert!(
		(end - dock).abs() < 0.5,
		"under Reduce Transparency the Reader's transcript ends at {end}, not at the dock's bottom \
		 at {dock}"
	);
	for line in ["reduce-transparency off", "wait 500"] {
		run(&mut session, line);
	}

	style(&mut session, "Spine");
	let hud = edges(&mut session, "[data-role='omp.hud']").0;
	let top = edges(&mut session, ".sf-dock > .sf-col:not([data-role])").0;
	assert!(hud < top, "the HUD row at {hud} floats over the composer at {top}");
	let end = edges(&mut session, ".tv-blocks").1;
	assert!(
		(end - top).abs() < 0.5,
		"Spine's transcript ends at {end}, not at the composer's top at {top}"
	);

	style(&mut session, "Console");
	let dock = edges(&mut session, ".sf-dock").0;
	let end = edges(&mut session, ".tv-blocks").1;
	assert!(
		(end - dock).abs() < 0.5,
		"Console's transcript ends at {end}, not at its dock at {dock}"
	);
}
