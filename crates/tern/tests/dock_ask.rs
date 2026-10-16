//! A tall omp ask stays inside its pane. In a pane shorter than the window
//! (the lower half of a split) the ask used to grow to the window's 60vh cap
//! and run off the pane's top, its tabs and question out of sight; now the
//! dock never outgrows the pane, the ask's options (and its Review tab's
//! answers) scroll, and its actions stay at its foot.
//!
//! Headless: omp's three-question ask (`omp-panel-ask-multi.jsonl`) in the
//! lower pane of a 760×600 window split down.

use std::path::Path;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The top and bottom (px) of every element `selector` matches.
fn spans(session: &mut Session<Tern>, selector: &str) -> Vec<(f64, f64)> {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let spans: Vec<(f64, f64)> = dump["elements"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|e| Some((e["rect"][1].as_f64()?, e["rect"][3].as_f64()?)))
		.map(|(top, h)| (top, top + h))
		.collect();
	assert!(!spans.is_empty(), "no {selector} box: {dump}");
	spans
}

/// Asserts the ask lies inside the lower pane with its actions at its foot.
fn assert_inside(session: &mut Session<Tern>, tab: &str) {
	const ASK: &str = ".sf-col[data-role='omp.editor.ask']";
	let pane = spans(session, ".tv")
		.into_iter()
		.max_by(|a, b| a.0.total_cmp(&b.0))
		.expect("the lower pane");
	let ask = spans(session, ASK)[0];
	let actions = spans(session, &format!("{ASK} > [data-role='omp.actions']"))[0];
	assert!(
		ask.0 >= pane.0 && ask.1 <= pane.1 + 0.5,
		"{tab}: the ask spans {ask:?}, outside its pane at {pane:?}"
	);
	assert!(
		actions.1 <= ask.1 + 0.5,
		"{tab}: the ask's actions end at {}, below the ask's foot at {}",
		actions.1,
		ask.1
	);
}

#[test]
fn a_tall_ask_stays_inside_a_split_pane() {
	let name = "dock-ask";
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 760.0, height: 600.0, scale: 1.0 };
	session
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	let fixture =
		Path::new(env!("CARGO_MANIFEST_DIR")).join("goldens/fixtures/omp-panel-ask-multi.jsonl");
	let play =
		|until: u32| format!("surface-play {:?} until {until}", fixture.display().to_string());

	for line in ["ready", "split down", &play(8), "wait 500"] {
		run(&mut session, line);
	}
	assert_inside(&mut session, "the Tests question");

	for line in [&play(9), "wait 500"] {
		run(&mut session, line);
	}
	assert_inside(&mut session, "Review");
}
