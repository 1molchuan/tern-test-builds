//! A chat pane resized by its divider holds its reading position in the
//! frame that rewraps it: at the live end, the transcript's end stays at the
//! pane's bottom in that very frame, also while another pane has the keys
//! (the chat pane sampled at the background rate).

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The bottom of the chat pane's transcript block.
fn transcript_end(session: &mut Session<Tern>) -> f32 {
	let ui = &session.app().ui;
	let block = ui
		.query_all(".tn-pane.agent .tv-block")
		.expect("block selector")[0];
	ui.rect_now(block).raw().bottom()
}

/// omp can send the welcome separately from saved turns. The first
/// frame showing the reply must already leave room for the dock.
#[test]
fn resumed_chat_opens_with_its_reply_and_composer_in_place() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1000.0, height: 700.0, scale: 2.0 };
	session
		.open("chat-resume", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		"freeze-anims",
		r#"surface-play "goldens/fixtures/omp-chat.jsonl" until 1"#,
		"motion-at 40",
	] {
		run(&mut session, line);
	}
	let positions = |session: &mut Session<Tern>| {
		let ui = &session.app().ui;
		[".sf-main .md", ".sf-editor"].map(|selector| {
			let elements = ui.query_all(selector).expect("chat selector");
			ui.rect_now(*elements.last().expect("chat element"))
				.raw()
				.bottom()
		})
	};
	run(&mut session, r#"surface-play "goldens/fixtures/omp-chat.jsonl" from 1 until 3"#);
	run(&mut session, "motion-at 80");
	let opened = positions(&mut session);
	run(&mut session, "motion-at 700");
	let settled = positions(&mut session);
	assert_eq!(opened, settled, "the reply and draft start at their final positions");
}

#[test]
fn a_background_chat_keeps_its_end_pinned_in_the_frame_a_divider_drag_rewraps_it() {
	let dir = tempfile::tempdir().expect("shots");
	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1000.0, height: 700.0, scale: 1.0 };
	session
		.open("pane-resize", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	// The chat plays in the left pane of a split; the shell beside it takes
	// the keys, so the chat, neither focused nor hovered, goes to the
	// background rate. Split first and focus by clicks: world commands that
	// wait for every pane's prompt never see one from the chat.
	for line in [
		"ready",
		"layout tiles",
		"split right",
		"click 250 350",
		r#"surface-play "goldens/fixtures/omp-chat.jsonl""#,
		"wait 700",
		"click 750 350",
		"wait 1000",
	] {
		run(&mut session, line);
	}
	let pinned = transcript_end(&mut session);
	let divider = {
		let ui = &session.app().ui;
		let el = ui.query_all(".tn-div.row").expect("divider selector")[0];
		ui.rect_now(el).raw()
	};
	let (x, y) = (divider.center().x, divider.center().y);
	run(&mut session, &format!("down {x} {y}"));
	// Far enough that the transcript's paragraphs rewrap.
	run(&mut session, &format!("move {} {y}", x - 60.0));
	let moved = transcript_end(&mut session);
	run(&mut session, "wait 200");
	let settled = transcript_end(&mut session);
	run(&mut session, &format!("up {} {y}", x - 60.0));
	assert!((settled - pinned).abs() < 0.5, "the end stays pinned: {pinned} then {settled}");
	assert!(
		(moved - settled).abs() < 0.5,
		"the resizing frame shows the end where it settles: {moved}, then {settled}"
	);
}
