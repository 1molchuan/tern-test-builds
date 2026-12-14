//! A tab counts as read once it stays in sight (focused, its window in
//! front) for a second of the document clock: hopping through tabs on the way
//! elsewhere (⇧⌘[ / ⇧⌘]) leaves their alerts and inbox entries unread, and
//! time with the window in the background does not count.

use stencil_harness::{Session, Viewport};
use stencil_tern::{session::Alert, view::Tern};
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// Each tab's alert, in order, and how many inbox entries there are.
fn unread(session: &mut Session<Tern>) -> (Vec<Option<Alert>>, usize) {
	let s = &session.app().session;
	(s.tabs.iter().map(|t| s.tab_alert(t)).collect(), s.inbox.len())
}

#[test]
fn a_hop_through_a_tab_leaves_it_unread_and_a_stay_reads_it() {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("read-dwell", std::env::temp_dir().join("stencil-read-dwell"), viewport, false, "")
		.expect("tern boots");
	for line in
		["ready", "alert bell", "tab new", "ready", "alert bell", "tab new", "ready", "wait 1100"]
	{
		run(&mut session, line);
	}
	let bell = Some(Alert::Bell);
	assert_eq!(unread(&mut session), (vec![bell, bell, None], 2), "two tabs rang out of sight");

	// Through tab 2 to tab 1 (each switch settles for 450 ms of the clock):
	// the hop reads nothing.
	run(&mut session, "tab prev");
	run(&mut session, "wait 300");
	run(&mut session, "tab prev");
	assert_eq!(unread(&mut session), (vec![bell, bell, None], 2), "passing through reads nothing");

	// The window in the background: no time counts, and coming back starts
	// the wait over.
	run(&mut session, "window-focus off");
	run(&mut session, "wait 1500");
	assert_eq!(unread(&mut session), (vec![bell, bell, None], 2), "out of sight reads nothing");
	run(&mut session, "window-focus on");
	run(&mut session, "wait 900");
	assert_eq!(unread(&mut session), (vec![bell, bell, None], 2), "the wait starts over");

	// Staying the full second reads tab 1 alone.
	run(&mut session, "wait 200");
	assert_eq!(unread(&mut session), (vec![None, bell, None], 1), "a stay reads the tab");
}

#[test]
fn a_folded_composer_dismisses_each_reported_result_after_focus_dwell() {
	let dir = tempfile::tempdir().expect("fixtures and shots");
	let feed = |state| {
		let path = dir.path().join(format!("{state}.txt"));
		std::fs::write(&path, format!(r"\e]7501;state={state}:app=omp\a"))
			.expect("write program report");
		format!("feed {:?}", path.to_str().expect("test path"))
	};
	let done = feed("done");
	let working = feed("working");
	let error = feed("error");

	let mut session = Session::<Tern>::new(Vec::new()).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("composer-dwell", dir.path().to_path_buf(), viewport, false, "")
		.expect("tern boots");
	let folded = |session: &mut Session<Tern>, state| {
		let ui = &session.app().ui;
		let captions = ui
			.query_all(".sf-folded .sf-caption")
			.expect("caption selector");
		assert_eq!(captions.len(), 1);
		let turn = ui
			.attr(captions[0], "data-turn")
			.and_then(stencil_ui::AttrValue::text);
		assert_eq!(turn.as_deref(), Some(state));
	};
	for line in [
		"ready",
		"layout tiles",
		r#"surface-play "goldens/fixtures/omp-dissolve.jsonl" until 1"#,
		"split down",
		"focus up",
		&done,
		"focus down",
	] {
		run(&mut session, line);
	}
	folded(&mut session, "finished");

	// Time in a different pane does not dismiss the result. Neither does a hop
	// back.
	for line in ["wait 1200", "focus up", "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "finished");

	for line in ["focus up", "wait 600", "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "idle");

	// A new result in a pane we're already looking at is seen on arrival.
	for line in ["focus up", "wait 600", &error, "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "idle");

	// Starting another turn rearms the indicator. A new failure before
	// the dwell is over survives a hop just like the earlier success.
	for line in ["focus up", &working, "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "working");
	for line in ["focus up", &error, "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "failed");
	for line in ["focus up", "wait 600", "focus down"] {
		run(&mut session, line);
	}
	folded(&mut session, "idle");
}
