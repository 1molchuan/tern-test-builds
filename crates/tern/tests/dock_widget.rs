//! An omp extension's widget (autoresearch's status line, role
//! `omp.widget.autoresearch`) docks over the composer. The Console chat style
//! used to leave it at the pane's left edge, spanning the pane, while the
//! Reader and Spine kept it on the composer's measure. Every chat style keeps
//! it inside the transcript's column, and Console starts and ends it with the
//! transcript's rows.
//!
//! Headless ([`hermetic::session`]): the notice rows' transcript
//! (`omp-transcript-notice-rows.jsonl`) with the widget docked after it.

use serde_json::json;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The left and right edges (px) of the first element `selector` matches.
fn sides(session: &mut Session<Tern>, selector: &str) -> (f64, f64) {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	let (Some(x), Some(w)) = (rect[0].as_f64(), rect[2].as_f64()) else {
		panic!("no {selector} box: {dump}");
	};
	(x, x + w)
}

/// `recording` with autoresearch's collapsed widget docked over the composer
/// as frame 5, before the recording's closing line.
fn with_widget(recording: &str) -> String {
	let mut lines: Vec<&str> = recording.lines().collect();
	let close = lines.pop().expect("the recording's closing line");
	let widget = json!({
		"id": "widget",
		"k": "text",
		"p": {
			"truncate": "end",
			"role": "omp.widget.autoresearch",
			"spans": [
				{"t": "autoresearch", "s": "accent"},
				{"t": " baseline pending", "s": "warning"},
				{"t": " | run the baseline", "s": "dim"}
			]
		}
	});
	let frame = json!({
		"t": 1_790_625_066_200_u64,
		"dir": "out",
		"verb": "f",
		"body": {"sf": "s:1", "s": 5, "ops": [["add", "widget", "d", null, widget]]}
	});
	let mut out = lines.join("\n");
	out.push('\n');
	out.push_str(&frame.to_string());
	out.push('\n');
	out.push_str(close);
	out.push('\n');
	out
}

#[test]
fn a_docked_widget_keeps_the_chat_inset_in_every_chat_style() {
	let mut session = hermetic::session("dock-widget");
	let out = std::env::temp_dir().join(format!("stencil-dock-widget-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let file = out.join("widget.jsonl");
	let recording = include_str!("../goldens/fixtures/omp-transcript-notice-rows.jsonl");
	std::fs::write(&file, with_widget(recording)).expect("recording");
	let viewport = Viewport { width: 1100.0, height: 760.0, scale: 1.0 };
	session
		.open("dock-widget", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	for style in ["Reader", "Spine", "Console"] {
		for line in [
			&format!("palette \"Chat style: {style}\""),
			"key Enter",
			&format!("surface-play {:?} until 5", file.display().to_string()),
			"wait 700",
		] {
			run(&mut session, line);
		}
		let widget = sides(&mut session, "[data-role='omp.widget.autoresearch']");
		let column = sides(&mut session, ".sf-region.sf-main");
		assert!(
			widget.0 >= column.0 - 0.5 && widget.1 <= column.1 + 0.5,
			"{style}: the widget spans {widget:?} (left, right), outside the transcript's column \
			 {column:?}"
		);
		if style == "Console" {
			let notice = sides(&mut session, "[data-role='omp.notice.info']");
			assert!(
				(widget.0 - notice.0).abs() < 0.5 && (widget.1 - notice.1).abs() < 0.5,
				"Console: the widget spans {widget:?} (left, right), the transcript's rows {notice:?}"
			);
		}
	}
}
