//! A long press that selects a phone terminal's text types nothing at its
//! lift: the key row rising would resize the grid under the selection and
//! drop it. The selection and its edit menu stay, the keyboard down.
//!
//! Replay marked output from the top row so the finger lands on the same
//! text regardless of the machine's shell, prompt and startup notices.

use stencil_harness::{Session, Viewport};
use stencil_window::Json;
use tern::view::Tern;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Feed a completed command's output without waiting for a shell prompt or
/// a directory refresh. OSC 133 keeps the block boundaries selectable.
fn output(dir: &tempfile::TempDir, text: &str) -> String {
	let path = dir.path().join("output.txt");
	let block = format!("\\e[2J\\e[H\\e]133;C\\a{text}\\e]133;D;0\\a");
	std::fs::write(&path, block).expect("write terminal output");
	format!("feed {:?}", path.to_str().expect("test path"))
}

/// A menu mounted above the visible grid can exist without being tappable.
fn assert_tappable(session: &mut Session<Tern>, selector: &str) {
	let ui = &session.app().ui;
	let buttons = ui.query_all(selector).expect("selector");
	let &[button] = buttons.as_slice() else {
		panic!("expected one {selector}, got {}", buttons.len());
	};
	let at = ui.rect_now(button).raw().center();
	assert!(
		ui.hit_test(at.x, at.y)
			.is_some_and(|hit| ui.inclusive_ancestors(hit).any(|el| el == button)),
		"{selector} is not tappable at {at:?}"
	);
}

#[test]
fn a_long_press_selection_in_a_phone_terminal_keeps_the_keyboard_down() {
	let dir = tempfile::tempdir().expect("fixtures and shots");
	let here = env!("CARGO_MANIFEST_DIR");
	let args = vec![String::from("--dir"), String::from(here)];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 3.0 };
	session
		.open("touch-select", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	// The finger holds `error` on the top row, off the path link below.
	let feed = output(
		&dir,
		"error[E0425]: cannot find value `total` in this scope\n --> src/main.rs:12:5\n",
	);
	for line in [
		"phone",
		"home-indicator 34",
		&feed,
		r#"expect "error[E0425]""#,
		"wait 300",
		"touch down 1 40 70",
		"wait 600",
		"touch up 1 40 70",
		"wait 300",
	] {
		run(&mut session, line);
	}
	assert!(session.app().ui.query_all(".ph-typing").unwrap().is_empty(), "the keyboard stays down");
	assert_tappable(&mut session, ".ts-block");
}

#[test]
fn a_tablet_long_press_selects_shell_output_in_the_desktop_layout() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1180.0, height: 820.0, scale: 2.0 };
	session
		.open("tablet-select", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	let feed = output(&dir, &"selectable output\n".repeat(10));
	for line in [
		"phone",
		"layout tiles",
		&feed,
		r#"expect "selectable output""#,
		"wait 300",
		"touch down 1 50 120",
		"wait 600",
		"touch up 1 50 120",
		"wait 300",
	] {
		run(&mut session, line);
	}
	assert_tappable(&mut session, ".ts-copy");
}

fn phone(dir: &tempfile::TempDir) -> Session<Tern> {
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 390.0, height: 844.0, scale: 3.0 };
	session
		.open("phone-input", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	run(&mut session, "phone");
	run(&mut session, "ready");
	session
}

fn tap(session: &mut Session<Tern>, selector: &str) {
	let ui = &session.app().ui;
	let node = ui.query_all(selector).unwrap()[0];
	let at = ui.rect_now(node).raw().center();
	run(session, &format!("touch tap 1 {} {}", at.x, at.y));
	run(session, "wait 300");
}

fn typing(session: &mut Session<Tern>) -> bool {
	let ui = &session.app().ui;
	ui.focused()
		.is_some_and(|node| ui.has_class(node, "tv-input"))
}

#[test]
fn a_tap_on_interactive_console_output_keeps_the_keyboard_input_focused() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = phone(&dir);
	run(&mut session, r#"surface-play "goldens/fixtures/omp-console-minimized.jsonl" until 1"#);
	run(&mut session, "wait 700");
	tap(&mut session, "[data-id='con.screen']");
	assert!(typing(&mut session));
}

/// Play through `frame` and return the command for continuing the recording.
fn play_picker(session: &mut Session<Tern>, name: &str, frame: u32) -> String {
	let play = format!(r#"surface-play "goldens/fixtures/omp-picker-{name}.jsonl""#);
	run(session, &format!("{play} until s:1#{frame}"));
	run(session, "wait 900");
	play
}

#[test]
fn a_slash_command_hands_the_keyboard_to_search_but_not_to_a_choice_list() {
	for (name, before, open, search) in [("sessions", 10, 12, true), ("copy", 69, 70, false)] {
		let dir = tempfile::tempdir().expect("shots");
		let mut session = phone(&dir);
		let play = play_picker(&mut session, name, before);
		tap(&mut session, "[data-role='omp.editor']");
		assert!(typing(&mut session), "{name}: typing the command");
		tap(&mut session, ".ph-strip .sf-item");
		assert!(typing(&mut session), "{name}: picking a suggestion");
		run(&mut session, &format!("{play} from s:1#{before} until s:1#{open}"));
		run(&mut session, "wait 700");
		assert_eq!(typing(&mut session), search, "{name}: keyboard after the command");
	}
}

#[test]
fn a_picker_opened_for_browsing_takes_typing_on_the_first_search_tap() {
	for (name, frame) in [("switch", 4), ("sessions", 12), ("models-search", 16)] {
		let dir = tempfile::tempdir().expect("shots");
		let mut session = phone(&dir);
		play_picker(&mut session, name, frame);
		assert!(!typing(&mut session), "{name}: opening alone must not summon the keyboard");
		tap(&mut session, ".pk-search");
		assert!(typing(&mut session), "{name}: the search has the keyboard");
		run(&mut session, "size 390 470 3");
		run(&mut session, "wait 500");
		assert_tappable(&mut session, ".pk-search");
		assert!(typing(&mut session), "{name}: still typing after the keyboard rose");
		if name == "models-search" {
			tap(&mut session, ".pk-segb");
			assert!(typing(&mut session), "changing the scope keeps the keyboard");
			// Replacing the recorded query asks the program to clear its
			// search before forwarding the text, not edit the composer.
			run(&mut session, "key Meta+a");
			run(&mut session, r#"commit "opus""#);
			let state = run(&mut session, "state").unwrap();
			let events = state["focused"]["surface_events"].as_array().unwrap();
			assert!(events.iter().any(|e| e["act"] == "clear"), "{events:?}");
		}
	}
}

#[test]
fn tablet_picker_search_takes_a_tap_above_the_text() {
	for (name, frame) in [("switch", 4), ("sessions", 12)] {
		let dir = tempfile::tempdir().expect("shots");
		let mut session = phone(&dir);
		run(&mut session, "size 1024 768 2");
		run(&mut session, "layout tiles");
		play_picker(&mut session, name, frame);
		let ui = &session.app().ui;
		let field = ui.query_all(".pk-search").unwrap()[0];
		let at = ui.rect_now(field).raw().center();
		run(&mut session, &format!("touch tap 1 {} {}", at.x, at.y - 20.0));
		assert!(typing(&mut session), "{name}: the top of the search row types");
	}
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
