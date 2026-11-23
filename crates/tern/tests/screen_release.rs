//! The release chord on a headless Tern's screen block (the synthetic host):
//! ⌃⌥⎋ (PCs Ctrl+Alt+Esc) switches a controlled block to view only, the way
//! out when the host is the machine the block runs on. Pressed again right
//! away it turns control back on and goes to the host; held down (its key
//! repeating), pressed again later or after another key, it leaves the
//! block in view only.

#![cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The release chord as the host reports it: PCs report Ctrl as `primary`.
const COMBO: &str = if cfg!(target_os = "macos") {
	"Control+Alt+Escape"
} else {
	"Meta+Alt+Escape"
};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Whether the screen block's control is on.
fn control(session: &mut Session<Tern>) -> bool {
	let state = run(session, "state").expect("state");
	state["screen_blocks"][0]["control"]
		.as_bool()
		.unwrap_or_else(|| panic!("no screen block in the state: {state}"))
}

#[test]
fn the_release_chord_switches_to_view_only_and_pressed_twice_goes_to_the_host() {
	let mut session = hermetic::session("screen-release");
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open(
			"screen-release",
			std::env::temp_dir().join("stencil-screen-release"),
			viewport,
			false,
			"",
		)
		.expect("tern boots");
	for line in ["window-focus on", "ready", "screen open", "click .sc-canvas"] {
		run(&mut session, line);
	}
	assert!(control(&mut session), "a screen block opens with control on");
	let chord = &format!("key {COMBO}");

	run(&mut session, chord);
	assert!(!control(&mut session), "the chord switches to view only");
	run(&mut session, chord);
	assert!(control(&mut session), "pressed again right away, control comes back");

	run(&mut session, &format!("keydown {COMBO}"));
	run(&mut session, &format!("keydown {COMBO}"));
	assert!(!control(&mut session), "held down, its key repeating, the block stays view only");
	run(&mut session, &format!("keyup {COMBO}"));

	run(&mut session, "screen control on");
	run(&mut session, chord);
	run(&mut session, "wait 600");
	run(&mut session, chord);
	assert!(!control(&mut session), "pressed again later, the block stays view only");

	run(&mut session, "screen control on");
	run(&mut session, chord);
	run(&mut session, "key a");
	run(&mut session, chord);
	assert!(!control(&mut session), "after another key, the block stays view only");
}
