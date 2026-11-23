//! File paths in an omp reply open the file at their line, end to end on a
//! headless Tern: a whole code span (`src/lib.rs:30-34`), a bare path in
//! prose (`src/lib.rs#L12`) and a Markdown link to a path draw as linked
//! file badges, and a click on each opens the file, resolved against the
//! pane's directory, with the caret on that line. Before, the code span and
//! the bare path were plain text.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use std::{
	fmt::Write as _,
	time::{Duration, Instant},
};

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (text, rect) of the elements `selector` matches.
fn links(session: &mut Session<Tern>, selector: &str) -> Vec<(String, DRect)> {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| {
				let r = n["rect"].as_array()?;
				let rect =
					DRect::from([0, 1, 2, 3].map(|i| r.get(i).and_then(Json::as_f64).unwrap_or(0.0)));
				Some((n["text"].as_str().unwrap_or_default().to_owned(), rect))
			})
			.collect()
	})
}

/// Clicks the middle of the badge reading `text`.
fn click(session: &mut Session<Tern>, selector: &str, text: &str) {
	let shown = links(session, selector);
	let at = shown
		.iter()
		.find(|(t, _)| t == text)
		.unwrap_or_else(|| panic!("no {text:?} link in {shown:?}"))
		.1;
	let c = at.center();
	run(session, &format!("click {} {}", c.x, c.y));
}

/// Drives the session until the file block for `src/lib.rs` has loaded
/// with its caret on `line` (the hub answers on its own thread).
fn opened_at(session: &mut Session<Tern>, line: u64) {
	let start = Instant::now();
	loop {
		run(session, "wait 50");
		let state = run(session, "state").expect("state");
		let block = state["file_blocks"]
			.as_array()
			.and_then(|b| {
				b.iter().find(|b| {
					b["path"]
						.as_str()
						.is_some_and(|p| p.ends_with("src/lib.rs"))
				})
			})
			.cloned();
		if let Some(block) = &block
			&& block["load"] == "ready"
			&& block["caret"][0].as_u64() == Some(line)
		{
			return;
		}
		assert!(start.elapsed() < Duration::from_secs(10), "line {line}: {block:?}");
		std::thread::sleep(Duration::from_millis(20));
	}
}

#[test]
fn file_paths_in_a_reply_open_the_file_at_their_line() {
	let mut session = hermetic::session("surface-file-links");
	// The pane starts in the hermetic session's working directory.
	let root =
		std::env::temp_dir().join(format!("stencil-surface-file-links-{}", std::process::id()));
	let (work, out) = (root.join("work"), root.join("out"));
	std::fs::create_dir_all(work.join("src")).expect("source directory");
	std::fs::create_dir_all(&out).expect("output directory");
	let source = (1..=60).fold(String::new(), |mut s, i| {
		let _ = writeln!(s, "fn line_{i}() {{}}");
		s
	});
	std::fs::write(work.join("src/lib.rs"), source).expect("source file");
	let reply = "The parser is `src/lib.rs:30-34`; its entry is src/lib.rs#L12, and [the \
	             header](src/lib.rs:5) says why. Not files: `ui.now`, and/or.";
	let recording = [
		json!({"dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": [
				{"id": "a", "k": "col", "p": {"role": "omp.assistant"}, "c": [
					{"id": "a.0", "k": "md", "p": {"text": reply}},
				]},
			]}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat();
	let file = out.join("reply.jsonl");
	std::fs::write(&file, recording).expect("recording");
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("surface-file-links", out, viewport, false, "")
		.expect("tern boots");
	for line in ["ready", &format!("surface-play {:?}", file.display().to_string()), "wait 500"] {
		run(&mut session, line);
	}
	let badge = ".sf-md .sf-t-path.sf-link[data-href]";
	let texts: Vec<String> = links(&mut session, badge)
		.into_iter()
		.map(|(t, _)| t)
		.collect();
	assert_eq!(texts, ["src/lib.rs:30-34", "src/lib.rs#L12"], "the file badges");
	click(&mut session, badge, "src/lib.rs:30-34");
	opened_at(&mut session, 30);
	click(&mut session, badge, "src/lib.rs#L12");
	opened_at(&mut session, 12);
	click(&mut session, ".sf-md a[href]", "the header");
	opened_at(&mut session, 5);
}
