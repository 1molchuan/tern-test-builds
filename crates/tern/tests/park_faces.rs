//! A parked pane the window never showed being parked (a window reopened
//! over a session's parked panes) still gets its card's face: the pile lays
//! it out out of sight at its terminal's size and captures it.

use stencil_tern::view::{Tern, park};
use stencil_window::{Json, Session, Viewport};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

#[test]
fn a_pane_parked_out_of_view_gets_a_face() {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open("park-faces", std::env::temp_dir().join("stencil-park-faces"), viewport, false, "")
		.expect("tern boots");
	for line in ["ready", "run \"seq 1 40\"", "split right", "run \"echo parked\""] {
		run(&mut session, line);
	}
	let app = session.app();
	let pane = app.session.focus_id().expect("a pane");
	// As a reopened window finds it: parked, no face taken here.
	assert!(app.session.park_pane(pane));
	app.render();
	for _ in 0..10 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["face"], serde_json::json!(true), "{state:#}");
}
