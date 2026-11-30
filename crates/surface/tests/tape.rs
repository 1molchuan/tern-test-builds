//! omp's Work Tape (`omp.tape`): what the keyboard and its doors send the
//! program, and which moment the inspector shows as the cursor moves.

use serde_json::{Value, json};
use stencil_surface::Output;
use stencil_ui::Key;

use crate::support::Pane;

/// Two minutes of fleet: `UxDialogs` editing since 0:40, `UxCharts` failing at
/// 1:00 on `cpu.rs:652` after editing until then, a running job.
fn pane() -> Pane {
	let span = |id: &str, t0: u64, t1: Option<u64>, state: &str, label: &str, target: Value| {
		let mut p = json!({"role": "omp.tape.span", "t0": t0, "state": state, "label": label});
		if let Some(t1) = t1 {
			p["t1"] = json!(t1);
		}
		if !target.is_null() {
			p["target"] = target;
		}
		json!({"id": id, "k": "row", "p": p})
	};
	let lane = |id: &str, name: &str, kind: &str, status: &str, spans: Vec<Value>| {
		json!({"id": id, "k": "col", "p": {"role": "omp.tape.lane", "ref": name, "name": name,
			"kind": kind, "status": status}, "c": spans})
	};
	let mut p = Pane::new();
	p.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col"}],
		["add", "layer", "s1", null, {"id": "layer", "k": "col", "c": [
			{"id": "ov", "k": "overlay", "p": {"role": "omp.overlay.tape", "size": "full", "modal": true}, "c": [
				{"id": "tape", "k": "col", "p": {"role": "omp.tape", "start": 0, "now": 120_000, "follow": true}, "c": [
					lane("l1", "UxDialogs", "agent", "running", vec![
						span("l1.0", 40_000, None, "run", "Edit dialog.css", Value::Null),
					]),
					lane("l2", "UxCharts", "agent", "failed", vec![
						span("l2.0", 10_000, Some(60_000), "ok", "Edit cpu.rs",
							json!({"kind": "file", "value": "crates/tern/src/view/charts/cpu.rs"})),
						span("l2.1", 60_000, Some(75_000), "err", "Error · cpu.rs:652",
							json!({"kind": "file", "value": "crates/tern/src/view/charts/cpu.rs", "line": 652})),
					]),
					lane("l3", "bg_7", "job", "running", vec![
						span("l3.0", 30_000, None, "run", "cargo build --release",
							json!({"kind": "job", "value": "bg_7"})),
					]),
				]},
			]},
		]}],
	]));
	p.sync();
	p
}

/// `act` with `value` on the Tape node, as sent.
fn act(act: &str, value: &str) -> Value {
	json!({"ev": "action", "id": "tape", "act": act, "value": value, "sf": "s1"})
}

/// Presses `key` at the focused element and syncs; returns what it handed
/// the host.
fn key(p: &mut Pane, key: Key) -> Vec<Output> {
	p.key(key);
	p.sync();
	p.view.take()
}

/// The text of the first element matching `sel`.
fn text(p: &Pane, sel: &str) -> String {
	let ui = &p.app.ui;
	ui.text_content(ui.query_all(sel).expect("selector")[0])
}

/// Clicks the moment's door; returns what it handed the host.
fn door(p: &mut Pane) -> Vec<Output> {
	let el = p.app.ui.query_all(".sf-tape-door").expect("selector")[0];
	p.click(el);
	p.sync();
	p.view.take()
}

#[test]
fn enter_unfolds_the_selected_lane_and_escape_closes() {
	let mut p = pane();
	// The selection rests on the first lane, the keyboard on the lanes.
	assert_eq!(key(&mut p, Key::Enter), vec![
		Output::Event(act("tray.thread", "UxDialogs")),
		Output::Event(act("fleet.tape", "off")),
	]);
	key(&mut p, Key::Down);
	key(&mut p, Key::Down);
	key(&mut p, Key::Down);
	// ↓ stops at the last lane.
	assert_eq!(key(&mut p, Key::Enter)[0], Output::Event(act("tray.thread", "bg_7")));
	assert_eq!(key(&mut p, Key::Escape), vec![Output::Event(act("fleet.tape", "off"))]);
}

#[test]
fn a_press_beside_its_controls_keeps_the_keys() {
	let mut p = pane();
	// The moment's title is no control: the press must not take the keys.
	let title = p.app.ui.query_all(".sf-tape-insp-title").expect("selector")[0];
	p.click(title);
	p.sync();
	assert_eq!(key(&mut p, Key::Escape), vec![Output::Event(act("fleet.tape", "off"))]);
}

#[test]
fn the_cursor_picks_the_moment_and_its_door() {
	let mut p = pane();
	key(&mut p, Key::Down);
	// At the live edge UxCharts' last span is its error, a door to its line.
	assert_eq!(text(&p, ".sf-tape-insp-title"), "Error · cpu.rs:652");
	assert_eq!(door(&mut p), vec![Output::Open {
		target: "crates/tern/src/view/charts/cpu.rs#L652".into(),
		mods:   Default::default(),
	}]);
	// Two steps back (1:00) is still the error's start; three (0:30) the edit.
	key(&mut p, Key::Left);
	key(&mut p, Key::Left);
	assert_eq!(text(&p, ".sf-tape-time"), "Time cursor · 01:00");
	key(&mut p, Key::Left);
	assert_eq!(text(&p, ".sf-tape-insp-title"), "Edit cpu.rs");
	assert_eq!(door(&mut p), vec![Output::Open {
		target: "crates/tern/src/view/charts/cpu.rs".into(),
		mods:   Default::default(),
	}]);
	// → back to the live edge follows it again.
	for _ in 0..3 {
		key(&mut p, Key::Right);
	}
	let root = p.el("tape").expect("drawn");
	assert!(p.app.ui.has_class(root, "follow"));
}

#[test]
fn a_job_opens_its_output_once_and_closes() {
	let mut p = pane();
	key(&mut p, Key::End);
	key(&mut p, Key::Down);
	key(&mut p, Key::Down);
	// Its span is about the job itself: no door beside the job's own button.
	let ui = &p.app.ui;
	let door = ui.query_all(".sf-tape-door").expect("selector")[0];
	assert!(ui.has_class(door, "sf-hidden"));
	assert_eq!(text(&p, ".sf-tape-open"), "Open job output↵");
	let open = p.app.ui.query_all(".sf-tape-open").expect("selector")[0];
	p.click(open);
	p.sync();
	let sent: Vec<Value> = p
		.view
		.take()
		.into_iter()
		.filter_map(|o| match o {
			Output::Event(ev) => Some(ev),
			_ => None,
		})
		.collect();
	assert_eq!(sent, vec![act("tray.thread", "bg_7"), act("fleet.tape", "off")]);
}
