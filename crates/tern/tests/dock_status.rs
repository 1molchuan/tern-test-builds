//! omp floats its status rows (the working row) over the composer on the
//! activity line (`omp.hud.activity`). Older omp, and ACP chats, dock the
//! status column (`omp.hud.status`) bare, without the line: it used to span
//! the pane, putting the working row at the pane's left edge instead of over
//! the composer. Every chat style places it where it places the line.
//!
//! Headless ([`hermetic::session`]): omp's activity line over its composer
//! (`omp-activity.jsonl`) and the same frame with the line unwrapped.

use std::path::Path;

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_math::DVec2;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The bottom-left corner (px) of the first element `selector` matches.
fn corner(session: &mut Session<Tern>, selector: &str) -> DVec2 {
	let dump = run(session, &format!("dump {selector}")).expect("dump");
	let rect = &dump["elements"][0]["rect"];
	let (Some(x), Some(y), Some(h)) = (rect[0].as_f64(), rect[1].as_f64(), rect[3].as_f64()) else {
		panic!("no {selector} box: {dump}");
	};
	DVec2::new(x, y + h)
}

/// Plays `file`'s first frame; the bottom-left corner of its working row.
fn working(session: &mut Session<Tern>, file: &Path) -> DVec2 {
	run(session, &format!("surface-play {:?} until 1", file.display().to_string()));
	run(session, "wait 700");
	corner(session, "[data-role='omp.working']")
}

/// `recording` with every activity line replaced by its status column, as
/// older omp docks it.
fn unwrap_lines(recording: &str) -> String {
	let mut out = String::new();
	for line in recording.lines() {
		let mut entry: Value = serde_json::from_str(line).expect("a recording line");
		if let Some(ops) = entry["body"]["ops"].as_array_mut() {
			for op in ops.iter_mut() {
				if op[0] != "add" || op[4]["p"]["role"] != "omp.hud.activity" {
					continue;
				}
				let status = op[4]["c"]
					.as_array()
					.and_then(|kids| kids.iter().find(|c| c["p"]["role"] == "omp.hud.status"))
					.expect("the line's status column")
					.clone();
				*op = json!(["add", status["id"], op[2], op[3], status]);
			}
		}
		out.push_str(&entry.to_string());
		out.push('\n');
	}
	out
}

#[test]
fn a_bare_status_column_sits_where_the_activity_line_does() {
	let mut session = hermetic::session("dock-status");
	let out = std::env::temp_dir().join(format!("stencil-dock-status-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	let recording = include_str!("../goldens/fixtures/omp-activity.jsonl");
	let (wrapped, unwrapped) = (out.join("line.jsonl"), out.join("bare.jsonl"));
	std::fs::write(&wrapped, recording).expect("recording");
	std::fs::write(&unwrapped, unwrap_lines(recording)).expect("recording");
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("dock-status", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	for style in ["Reader", "Spine", "Console"] {
		run(&mut session, &format!("palette \"Chat style: {style}\""));
		run(&mut session, "key Enter");
		let on_line = working(&mut session, &wrapped);
		let bare = working(&mut session, &unwrapped);
		assert!(
			(on_line.x - bare.x).abs() < 0.5 && (on_line.y - bare.y).abs() < 0.5,
			"{style}: the bare status column's working row ends at {bare:?} (left, bottom), on the \
			 activity line at {on_line:?}"
		);
	}
}
