//! On a phone a chat's dock lies over the end of the transcript. Its own box
//! and the room beside its chips let a finger through to the conversation
//! under them; the chips omp floats over the composer (the HUD's agents
//! chip, the way into the agent hub) take the finger themselves.
//!
//! Headless ([`hermetic::session`]): omp's main chat while two agents run
//! (`phone-agents-main.jsonl`).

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

/// The box (x, y, width, height) of the first element `selector` matches.
fn rect(session: &mut Session<Tern>, selector: &str) -> DRect {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	DRect::from(std::array::from_fn(|i| {
		rect[i]
			.as_f64()
			.unwrap_or_else(|| panic!("no {selector} box: {dump}"))
	}))
}

/// The path of the element a finger at (`x`, `y`) lands on.
fn under(session: &mut Session<Tern>, x: f64, y: f64) -> String {
	let pick = run(session, &format!("pick {x} {y}")).expect("pick");
	pick["path"]
		.as_str()
		.unwrap_or_else(|| panic!("nothing at {x},{y}: {pick}"))
		.to_owned()
}

#[test]
fn a_finger_reaches_the_agents_chip_and_passes_the_room_beside_it() {
	// The only test in this binary: hermetic sets HOME before starting any
	// threads.
	let mut session = hermetic::session("phone-dock-taps");
	let out = std::env::temp_dir().join(format!("stencil-phone-dock-taps-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("agents.jsonl");
	std::fs::write(&file, include_str!("../goldens/fixtures/phone-agents-main.jsonl"))
		.expect("recording");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 1.0 };
	session
		.open("phone-dock-taps", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"phone on",
		"ready",
		&format!("surface-play {:?} until 1", file.display().to_string()),
		"wait 400",
	] {
		run(&mut session, line);
	}
	let chip = rect(&mut session, ".ag-chip");
	let (x, y, w, h) = (chip.x, chip.y, chip.w, chip.h);
	let hit = under(&mut session, x + w / 2.0, y + h / 2.0);
	assert!(hit.contains(".ag-chip"), "a finger on the agents chip lands on {hit}");

	// The HUD row spans the dock with its chips at the end: the room before
	// them is the transcript's.
	let hud = rect(&mut session, "[data-role='omp.hud']");
	let (left, top, height) = (hud.x, hud.y, hud.h);
	assert!(left + 24.0 < x, "the HUD row at {left} leaves room before the chip at {x}");
	let hit = under(&mut session, left + 12.0, top + height / 2.0);
	assert!(
		!hit.contains(".sf-dock"),
		"a finger beside the chips lands on {hit}, not the transcript"
	);
}
