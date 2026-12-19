//! A long press that selects a phone terminal's text types nothing at its
//! lift: the key row rising would resize the grid under the selection and
//! drop it. The selection and its edit menu stay, the keyboard down.
//!
//! The pane runs the machine's login shell, whose start prints what it
//! will above the first prompt (macOS's `/bin/bash` 3.2: a notice that zsh
//! is the default, with a link): the command clears the screen first, so
//! its output starts on the top row whatever came before.

use stencil_harness::{Session, Viewport};
use stencil_window::Json;
use tern::view::Tern;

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

#[test]
fn a_tablet_long_press_selects_shell_output_in_the_desktop_layout() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1180.0, height: 820.0, scale: 2.0 };
	session
		.open("tablet-select", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	for line in [
		"phone",
		"layout tiles",
		"ready",
		r#"run "clear && printf 'selectable\\040output\\n%.0s' 1 2 3 4 5 6 7 8 9 10""#,
		r#"expect "selectable output""#,
		"wait 300",
		"touch down 1 50 120",
		"wait 600",
		"touch up 1 50 120",
		"wait 300",
	] {
		run(&mut session, line);
	}
	assert_eq!(count(&mut session, ".ts-copy"), 1, "a finger gets the selection's Copy action");
}

#[test]
fn a_tap_on_interactive_console_output_keeps_the_keyboard_input_focused() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 3.0 };
	session
		.open("phone-console", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	for line in [
		"phone",
		"ready",
		r#"surface-play "goldens/fixtures/omp-console-minimized.jsonl" until 1"#,
		"wait 700",
	] {
		run(&mut session, line);
	}
	let ui = &session.app().ui;
	let console = ui.query_all("[data-id='con.screen']").unwrap()[0];
	let at = ui.rect_now(console).raw().center();
	for phase in ["down", "up"] {
		run(&mut session, &format!("touch {phase} 1 {} {}", at.x, at.y));
	}
	run(&mut session, "wait 300");
	let ui = &session.app().ui;
	assert!(
		ui.focused()
			.is_some_and(|node| ui.has_class(node, "tv-input"))
	);
}

#[test]
fn the_drawer_reveals_a_session_that_moved_to_the_top() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 550.0, scale: 2.0 };
	session
		.open("drawer", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "phone");
	run(&mut session, "ready");
	for i in 1..=6 {
		run(&mut session, &format!("session new project{i}"));
		run(&mut session, "ready");
	}
	run(&mut session, "click .ph-menu");
	run(&mut session, "wait 600");
	let ui = &mut session.app().ui;
	let last = *ui.query_all(".dw-space .dw-tab").unwrap().last().unwrap();
	let nav = ui.get_element_by_id("tn-dw-nav").unwrap();
	assert!(ui.rect_now(last).raw().bottom() > ui.rect_now(nav).raw().bottom());
	ui.scroll_into_view(last, stencil_ui::ScrollBlock::Nearest);
	let at = ui.rect(last).raw().center();
	run(&mut session, &format!("click {} {}", at.x, at.y));
	run(&mut session, "wait 600");
	run(&mut session, "click .ph-menu");
	run(&mut session, "wait 600");
	let ui = &session.app().ui;
	let visible = ui.rect_now(nav).raw();
	for selector in [".dw-space.on .dw-sh", ".dw-tab.on"] {
		let row = ui.rect_now(ui.query_all(selector).unwrap()[0]).raw();
		assert!(row.y >= visible.y && row.bottom() <= visible.bottom(), "{selector} off screen");
	}
}
