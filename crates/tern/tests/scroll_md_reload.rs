//! A rendered Markdown block keeps what the user reads where it was when
//! another program (an agent) edits its file, as VS Code keeps its
//! viewport: the block at the top stays put whether the edit lands above,
//! inside or below the viewport, and a block scrolled to its top stays at
//! its top while content grows below. Before, a viewport whose top lay just
//! above the first block of a run of blocks (`section.mde-chunk`) was
//! anchored on the run before it, by that run's top: the top lay in the
//! band that run kept below its blocks (its last block's margin and an end
//! pixel), and scroll anchoring held the box straddling it. An edit growing
//! that run above the viewport pushed what the user read down by as much.
//! The band also made the gap above a run's first block its predecessor's
//! margin alone, narrower than the same gap between blocks inside a run.
//!
//! Headless ([`hermetic::session`]); the edits reach the block through the
//! file watcher, in real time.

use std::{
	fmt::Write as _,
	path::Path,
	time::{Duration, Instant},
};

use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Sections of the document: three runs of blocks.
const SECTIONS: usize = 39;

/// How far the viewport's top lies above the second run's first block (px):
/// in the gap between the runs, where the first run kept its band.
const ABOVE: f64 = 6.0;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A plan: a title, then [`SECTIONS`] sections of a heading, a paragraph
/// and a two-item list.
fn plan() -> String {
	let mut text = String::from("# Plan\n");
	for n in 1..=SECTIONS {
		let _ = write!(
			text,
			"\n## Section {n}\n\nParagraph for section {n} with some words so it wraps a bit and \
			 occupies vertical space in the rendered view.\n\n- item {n}.1\n- item {n}.2\n"
		);
	}
	text
}

/// A laid-out top-level block.
struct Block {
	/// Its text.
	text:   String,
	/// Its top in the viewport (px).
	top:    f64,
	/// Its bottom in the viewport (px).
	bottom: f64,
}

/// The laid-out top-level blocks of `selector`'s runs, in order.
fn blocks(session: &mut Session<Tern>, selector: &str) -> Vec<Block> {
	let line = format!("tree {selector} > *");
	let tree = run(session, &line).expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.map(|n| {
			let at = |i: usize| n["rect"][i].as_f64().expect("a box");
			Block {
				text:   n["text"].as_str().unwrap_or_default().to_owned(),
				top:    at(1),
				bottom: at(1) + at(3),
			}
		})
		.collect()
}

/// The top (viewport px) of the laid-out block reading `text`.
fn top_of(session: &mut Session<Tern>, text: &str) -> f64 {
	blocks(session, ".mde-chunk")
		.into_iter()
		.find(|b| b.text == text)
		.map_or_else(|| panic!("no block reads {text:?}"), |b| b.top)
}

/// The top of the scroller's viewport (viewport px).
fn view_top(session: &mut Session<Tern>) -> f64 {
	let dump = run(session, "dump div.mde").expect("dump");
	dump["elements"][0]["rect"][1]
		.as_f64()
		.unwrap_or_else(|| panic!("no div.mde box: {dump}"))
}

/// Writes `text` to `path` as another program would and drives the
/// session until the block shows a block reading `shows` (the watcher
/// answers on its own thread, in real time).
fn edit(session: &mut Session<Tern>, path: &Path, text: &str, shows: &str) {
	std::fs::write(path, text).expect("an outside change");
	let start = Instant::now();
	loop {
		run(session, "wait 50");
		let shown = blocks(session, ".mde-chunk");
		if shown.iter().any(|b| b.text == shows) {
			break;
		}
		assert!(start.elapsed() < Duration::from_secs(10), "the edit never showed {shows:?}");
		std::thread::sleep(Duration::from_millis(20));
	}
	run(session, "wait 300");
}

#[test]
fn a_rendered_markdown_block_keeps_its_place_when_another_program_edits_it() {
	let mut session = hermetic::session("scroll-md-reload");
	let path = hermetic::work("scroll-md-reload").join("plan.md");
	let mut text = plan();
	std::fs::write(&path, &text).expect("the document");
	let out = std::env::temp_dir().join(format!("stencil-scroll-md-reload-{}", std::process::id()));
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("scroll-md-reload", out, viewport, false, "")
		.expect("tern boots");
	for line in [
		"ready",
		&format!("file open {:?} tab", path.display().to_string()),
		"file mode rendered",
		"wait 300",
		"move 640 400",
		"wheel 0 2000",
		"wait 500",
	] {
		run(&mut session, line);
	}
	// The viewport's top just above the second run's first block.
	let second = blocks(&mut session, ".mde-chunk:nth-child(2)");
	let heading = second.first().expect("the second run shows").text.clone();
	let dy = top_of(&mut session, &heading) - view_top(&mut session) - ABOVE;
	run(&mut session, &format!("wheel 0 {dy:.0}"));
	run(&mut session, "wait 500");
	let before = top_of(&mut session, &heading);
	let below = before - view_top(&mut session);
	assert!((below - ABOVE).abs() < 1.0, "{heading:?} lies {below} px below the viewport's top");

	// The gap above a run's first block is the one between blocks inside a
	// run: above the heading of the section before it.
	let shown = blocks(&mut session, ".mde-chunk");
	let at = shown
		.iter()
		.position(|b| b.text == heading)
		.expect("the heading");
	let gap = |i: usize| shown[i].top - shown[i - 1].bottom;
	assert!(
		(gap(at) - gap(at - 3)).abs() < 0.5,
		"the gap above {heading:?} is {} px, above the heading before it {} px",
		gap(at),
		gap(at - 3)
	);

	// Paragraphs inserted and one rewritten far above the viewport: what
	// the user reads stays.
	text = text
		.replacen(
			"## Section 2\n",
			"## Section 2\n\nNew paragraph inserted.\n\nAnd another one.\n",
			1,
		)
		.replacen("Paragraph for section 3 ", "Paragraph for section 3 EDITED BY AGENT ", 1);
	edit(&mut session, &path, &text, "New paragraph inserted.");
	let after = top_of(&mut session, &heading);
	assert!(
		(after - before).abs() < 1.0,
		"an edit above the viewport moved {heading:?} from {before} to {after}"
	);

	// A paragraph inserted inside the viewport, below its top block: that
	// block stays, what follows the insertion moves down.
	let n: usize = heading
		.strip_prefix("Section ")
		.and_then(|n| n.parse().ok())
		.unwrap_or_else(|| panic!("{heading:?} is a section heading"));
	let (next, later) = (format!("Section {}", n + 1), format!("Section {}", n + 2));
	let later_before = top_of(&mut session, &later);
	text = text.replacen(&format!("## {next}\n"), &format!("## {next}\n\nInserted in view.\n"), 1);
	edit(&mut session, &path, &text, "Inserted in view.");
	let after = top_of(&mut session, &heading);
	assert!(
		(after - before).abs() < 1.0,
		"an edit inside the viewport moved {heading:?} from {before} to {after}"
	);
	let pushed = top_of(&mut session, &later) - later_before;
	assert!(pushed > 20.0, "{later:?} moved {pushed} px for the paragraph inserted above it");

	// Scrolled to the top: the view stays at the top, the content grows
	// below it.
	run(&mut session, "wheel 0 -100000");
	run(&mut session, "wait 500");
	let (title, first) = (top_of(&mut session, "Plan"), top_of(&mut session, "Section 1"));
	text = text.replacen("# Plan\n", "# Plan\n\nAn opening paragraph.\n", 1);
	edit(&mut session, &path, &text, "An opening paragraph.");
	let moved = top_of(&mut session, "Plan") - title;
	assert!(moved.abs() < 1.0, "an edit at the top moved the title {moved} px");
	let pushed = top_of(&mut session, "Section 1") - first;
	assert!(pushed > 20.0, "Section 1 moved {pushed} px for the paragraph inserted above it");
}
