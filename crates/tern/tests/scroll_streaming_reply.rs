//! A reply streaming in below the viewport leaves what the viewport shows
//! where the wheel put it. Each append re-renders the reply's tail chunk (a
//! long list), whose window mounts only the rows near the viewport and sizes
//! the rest by estimates. The append started that window over, unpainted:
//! the rows it had mounted above the viewport stood in by estimates until
//! the next frame mounted them again, so the text in view kicked by the
//! estimates' error, and back, at every append while scrolled up.
//!
//! Headless ([`hermetic::session`]), on the session's virtual 120 Hz clock.

use std::fmt::Write;

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// The viewport's height (px).
const HEIGHT: f32 = 800.0;
/// Appends streamed after the wheel, [`PACE`] ms apart.
const APPENDS: usize = 24;
/// Time between appends (ms): a few frames, as a model's tokens arrive.
const PACE: u64 = 30;
/// One frame on the session's clock (ms).
const FRAME: u64 = 8;
/// How far the text in view may settle (px): the first build after the
/// wheel may mount one more row at the window's far edge, which replaces
/// its estimate (a few px off) with its height once. The kick was a row's
/// worth and more at every append.
const SETTLE: f64 = 4.0;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The (leading words, top) of every mounted list item.
fn items(session: &mut Session<Tern>) -> Vec<(String, f64)> {
	let tree = run(session, "tree .sf-main li").expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| {
				let text = n["text"].as_str()?;
				let top = n["rect"].as_array()?.get(1)?.as_f64()?;
				Some((text.split('.').next().unwrap_or_default().to_owned(), top))
			})
			.collect()
	})
}

#[test]
fn appends_below_a_scrolled_up_reply_leave_the_view_still() {
	let mut session = hermetic::session("scroll-streaming-reply");
	let out =
		std::env::temp_dir().join(format!("stencil-scroll-streaming-reply-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	// A paragraph and a list in one chunk, as a reply often opens.
	let mut list = String::new();
	for i in 0..100 {
		write!(list, "\n- Item {i}. the frame loop settles once per drawn frame").expect("list");
	}
	let mut recording = vec![
		json!({"t": 0, "dir": "out", "verb": "o", "body": {"id": "s:1", "mode": "inline"}}),
		json!({"t": 0, "dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 1, "ops": [
			["add", "main", "s:1", null, {"id": "main", "k": "col", "c": [
				{"id": "a", "k": "col", "p": {"role": "omp.assistant"}, "c": [
					{"id": "a.0", "k": "md", "p": {"text": format!("Here is the plan.{list}"), "stream": true}},
				]},
			]}],
		]}}),
	];
	for k in 0..APPENDS {
		let text = if k % 3 == 0 {
			format!("\n- Item {}. streamed", 100 + k)
		} else {
			String::from(" and more words")
		};
		let t = PACE * (k as u64 + 1);
		recording.push(
			json!({"t": t, "dir": "out", "verb": "f", "body": {"sf": "s:1", "s": 2 + k, "ops": [
				["text", "a.0", "append", text],
			]}}),
		);
	}
	let file = out.join("streaming-reply.jsonl");
	let mut lines = String::new();
	for record in &recording {
		writeln!(lines, "{record}").expect("recording line");
	}
	std::fs::write(&file, lines).expect("recording");
	let file = file.display().to_string();
	let viewport = Viewport { width: 900.0, height: HEIGHT, scale: 1.0 };
	session
		.open("scroll-streaming-reply", out, viewport, false, "")
		.expect("tern boots");
	// Timed frames paint, as a window's do: the windows mount past the
	// viewport only once it painted.
	for line in [
		"ready",
		"perf on",
		&format!("surface-play {file:?} until 1"),
		"wait 500",
		"move 450 400",
		"wheel 0 -120 lines",
		"wait 1000",
	] {
		run(&mut session, line);
	}
	let shown: Vec<(String, f64)> = items(&mut session)
		.into_iter()
		.filter(|(_, top)| (0.0..f64::from(HEIGHT) - 200.0).contains(top))
		.collect();
	assert!(!shown.is_empty(), "no item shows");
	// Every frame while the appends arrive at their pace, mid-frame or not.
	run(&mut session, &format!("surface-play {file:?} from 1 paced"));
	for frame in 0..(APPENDS as u64 * PACE / FRAME) {
		run(&mut session, &format!("wait {FRAME}"));
		let now = items(&mut session);
		for (key, top) in &shown {
			let at = now.iter().find(|(k, _)| k == key).map(|&(_, t)| t);
			assert!(
				at.is_some_and(|t| (t - top).abs() < SETTLE),
				"frame {frame}: {key:?} at {top} moved to {at:?}"
			);
		}
	}
}
