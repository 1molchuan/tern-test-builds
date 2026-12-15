//! A long press that selects a phone terminal's text types nothing at its
//! lift: the key row rising would resize the grid under the selection and
//! drop it. The selection and its edit menu stay, the keyboard down.
//!
//! The pane runs the machine's login shell, whose start prints what it
//! will above the first prompt (macOS's `/bin/bash` 3.2: a notice that zsh
//! is the default, with a link): the command clears the screen first, so
//! its output starts on the top row whatever came before.

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// How many nodes match `selector`.
fn count(session: &mut Session<Tern>, selector: &str) -> usize {
	session
		.app()
		.ui
		.query_all(selector)
		.expect("selector")
		.len()
}

#[test]
fn a_long_press_selection_in_a_phone_terminal_keeps_the_keyboard_down() {
	let dir = std::env::temp_dir();
	let here = env!("CARGO_MANIFEST_DIR");
	let args = vec![String::from("--dir"), String::from(here)];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 3.0 };
	session
		.open("touch-select", dir.join("stencil-touch-select"), viewport, false, "")
		.expect("tern boots");
	// `\133` is the `[` printf writes: the line as typed shows `\133`, so
	// `expect` waits for the output itself, which a shell without
	// integration (it marks no command finishing) may print after `run`.
	// The finger holds `error` on the top row, off the path link below.
	for line in [
		"phone",
		"home-indicator 34",
		"ready",
		r#"run "clear && printf 'error\\133E0425]: cannot find value `total` in this scope\\n --> src/main.rs:12:5\\n'""#,
		r#"expect "error[E0425]""#,
		"wait 300",
		"touch down 1 40 70",
		"wait 600",
		"touch up 1 40 70",
		"wait 300",
	] {
		run(&mut session, line);
	}
	assert_eq!(count(&mut session, ".ph-typing"), 0, "the keyboard stays down");
	assert_eq!(count(&mut session, ".ts-block"), 1, "the selection's edit menu still shows");
}
