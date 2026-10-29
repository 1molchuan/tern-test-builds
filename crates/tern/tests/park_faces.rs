//! Parked panes' cards show what their panes show. A parked pane the window
//! never showed being parked (a window reopened over a session's parked
//! panes) still gets its card's face: the pile lays it out out of sight at
//! its terminal's size and captures it; the omp messages a parked pane
//! mounts there (ones that came while it was parked, or a reopened
//! window's) show as arrived, not at the first, invisible frame of their
//! arrival. A wide omp pane, whose chat reads on a measure centered in the
//! pane, shows that chat, not the empty margin left of it.

use stencil_harness::{Session, Viewport};
use stencil_image::{Format, Limits};
use stencil_tern::view::{Tern, park};
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A fresh window `name` at `width`×`height` px (device scale 1).
fn boot(name: &str, width: f32, height: f32) -> Session<Tern> {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width, height, scale: 1.0 };
	session
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	session
}

/// The share of the middle of the hand's card `nth` face (from 0) that
/// differs from its most common color, in shot `name`: 0 for an empty face.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	clippy::cast_precision_loss,
	reason = "px in the shot, and a share"
)]
fn ink(session: &mut Session<Tern>, nth: usize, name: &str) -> f64 {
	let faces = run(session, "dump .pk-hc .pk-face").expect("a dump");
	let face = &faces["elements"][nth];
	assert_eq!(face["visible"], serde_json::json!(true), "{faces:#}");
	let rect: Vec<f64> = (0..4)
		.map(|i| face["rect"][i].as_f64().expect("a rect"))
		.collect();
	let shot = run(session, &format!("shot {name}")).expect("a shot");
	let png = std::fs::read(shot["png"].as_str().expect("its path")).expect("the shot");
	let image = stencil_image::decode(Format::Png, &png, Limits::NONE).expect("a png");
	// The middle half each way: clear of the turned card's corners.
	let (x0, y0, x1, y1) = (
		(rect[0] + rect[2] / 4.0) as u32,
		(rect[1] + rect[3] / 4.0) as u32,
		(rect[0] + rect[2] * 3.0 / 4.0) as u32,
		(rect[1] + rect[3] * 3.0 / 4.0) as u32,
	);
	let pixels: Vec<[u8; 4]> = (y0..y1)
		.flat_map(|y| (x0..x1).map(move |x| (x, y)))
		.map(|(x, y)| image.pixels[(y * image.width + x) as usize].0)
		.collect();
	let mut counts = std::collections::HashMap::new();
	for &p in &pixels {
		*counts.entry(p).or_insert(0_usize) += 1;
	}
	let (&common, _) = counts.iter().max_by_key(|&(_, n)| *n).expect("pixels");
	let far = |p: &[u8; 4]| {
		p.iter()
			.zip(common)
			.map(|(&a, b)| u32::from(a.abs_diff(b)))
			.sum::<u32>()
			> 60
	};
	pixels.iter().filter(|p| far(p)).count() as f64 / pixels.len() as f64
}

#[test]
fn a_pane_parked_out_of_view_gets_a_face() {
	let mut session = boot("park-faces", 1200.0, 800.0);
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

#[test]
fn omp_messages_that_came_while_parked_show() {
	let mut session = boot("park-faces-omp-parked", 1200.0, 800.0);
	for line in
		["ready", "split down", "surface-play \"goldens/fixtures/omp-chat.jsonl\" until 3 paced"]
	{
		run(&mut session, line);
	}
	let app = session.app();
	let pane = app.session.focus_id().expect("a pane");
	// Parked before the chat comes in: it is never shown here.
	assert!(app.session.park_pane(pane));
	app.render();
	// The omp card shows its face; the other one turns over.
	for line in ["split right", "park", "wait 300", "park hand", "park pick 2"] {
		run(&mut session, line);
	}
	for _ in 0..5 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["label"], serde_json::json!("omp"), "{state:#}");
	let share = ink(&mut session, 0, "park-faces-omp-parked");
	assert!(share > 0.02, "the omp card's face is empty ({share:.4} of it drawn)");
}

#[test]
fn a_wide_omp_pane_shows_its_chat() {
	let mut session = boot("park-faces-omp", 1800.0, 1000.0);
	for line in [
		"ready",
		"split down",
		"surface-play \"goldens/fixtures/omp-chat.jsonl\" until 3",
		"wait 500",
		"park",
		"split right",
		"park",
		"park hand",
		// The omp card shows its face; the other one turns over.
		"park pick 2",
	] {
		run(&mut session, line);
	}
	for _ in 0..5 {
		run(&mut session, "wait 200");
	}
	let state = park::state(session.app());
	assert_eq!(state["cards"][0]["label"], serde_json::json!("omp"), "{state:#}");
	let share = ink(&mut session, 0, "park-faces-omp");
	assert!(share > 0.02, "the omp card's face is empty ({share:.4} of it drawn)");
}
