//! omp's tray at rest: the agent that acted last comes first, on the
//! document clock (a 1s buffer, at most one reorder per 3s), in place
//! (only the cards' lines fade, nothing moves sideways, the tray keeps its
//! height), never while the user is over the tray.

use serde_json::{Value, json};
use stencil_surface::tray::{BUFFER_MS, FLOOR_MS, IN_MS, OUT_MS, REST_MS, STAGGER_MS};
use stencil_ui::{Key, NodeId, anim::AnimKind, css::Property};

mod support;

use support::Pane;

/// An agent card `id` that last acted at `acted`.
fn agent(id: &str, acted: f64) -> Value {
	json!({"id": id, "k": "col", "p": {"role": "omp.tray.card", "item": "agent", "ref": id,
		"status": "running", "acted": acted, "aria": id}, "c": [
		{"id": format!("{id}.head"), "k": "row", "p": {"role": "omp.tray.head"}, "c": [
			{"id": format!("{id}.name"), "k": "text", "p": {"role": "omp.tray.name", "text": id}},
		]},
		{"id": format!("{id}.doing"), "k": "text", "p": {"role": "omp.tray.doing", "text": "read · a file"}},
	]})
}

/// A pane whose dock shows the status row, a tray of agents `a`, `b`, `c`
/// (in that order, `a` having acted last) and a job `j`, and the composer,
/// at document time 0.
fn pane() -> Pane {
	let mut p = Pane::new();
	p.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col"}],
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
			{"id": "act", "k": "row", "p": {"role": "omp.hud.activity"}},
			{"id": "tray", "k": "col", "p": {"role": "omp.tray"}, "c": [
				agent("a", 300.0), agent("b", 200.0), agent("c", 100.0),
				{"id": "j", "k": "col", "p": {"role": "omp.tray.card", "item": "job", "ref": "bg_1",
					"status": "running", "aria": "bg_1"}, "c": [
					{"id": "j.head", "k": "row", "p": {"role": "omp.tray.head"}, "c": [
						{"id": "j.name", "k": "text", "p": {"role": "omp.tray.name", "text": "bench"}},
					]},
				]},
			]},
			{"id": "g", "k": "col", "c": [
				{"id": "n", "k": "col", "p": {"role": "omp.editor"}, "c": [
					{"id": "n.input", "k": "editor", "p": {"text": ""}},
				]},
			]},
		]}],
		["focus", "n.input"],
	]));
	p.sync();
	p
}

/// Moves the document clock to `t` (ms), as a host's frame does: the
/// timeline, the view's tick and a sync.
fn at(p: &mut Pane, t: f64) {
	p.now = t;
	p.app.ui.update(t);
	stencil_ui::run_callbacks(&mut p.app);
	p.view.tick(&mut p.app.ui, t);
	p.sync();
}

/// Moves the clock from where it is to `t` a frame (8ms) at a time.
fn run_to(p: &mut Pane, t: f64) {
	while p.now + 8.0 < t {
		let next = p.now + 8.0;
		at(p, next);
	}
	at(p, t);
}

/// Agent `id` acts at document time `t` (its `acted`: when, plus 10s).
fn acts(p: &mut Pane, id: &str, t: f64) {
	run_to(p, t);
	p.frame(json!([["set", id, {"acted": 10_000.0 + t}]]));
	p.sync();
}

/// Gives the tray the keyboard, as omp's ←← does (a new `focus`).
fn focus(p: &mut Pane) {
	p.frame(json!([["set", "tray", {"focus": 1}]]));
	p.sync();
}

/// How many of a reorder's fades are running.
fn fades(p: &Pane) -> usize {
	p.app
		.ui
		.animations()
		.into_iter()
		.filter(|a| a.kind == AnimKind::Waapi)
		.count()
}

/// The cards' ids in the order shown.
fn order(p: &Pane) -> Vec<String> {
	let ui = &p.app.ui;
	let strip = ui.query_all(".sf-tray-strip").expect("selector")[0];
	ui.children(strip)
		.iter()
		.filter_map(|&c| {
			ui.attr(c, "data-id")
				.and_then(|v| v.text())
				.map(|s| s.into_owned())
		})
		.collect()
}

/// The slots' rects, left to right (the strip's children wherever they
/// are).
fn slots(p: &mut Pane) -> Vec<[f32; 4]> {
	let strip = p.app.ui.query_all(".sf-tray-strip").expect("selector")[0];
	let kids = p.app.ui.children(strip).to_vec();
	kids
		.into_iter()
		.map(|k| {
			let r = p.app.ui.rect(k);
			[r.x, r.y, r.w, r.h]
		})
		.collect()
}

/// The tray's element.
fn tray(p: &Pane) -> NodeId {
	p.el("tray").expect("tray drawn")
}

#[test]
fn the_agent_that_acted_last_comes_first_once_the_buffer_has_passed() {
	let mut p = pane();
	at(&mut p, 1000.0);
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 1000.0 + BUFFER_MS - 8.0);
	assert_eq!(order(&p), ["a", "b", "c", "j"], "the operation waits a second");
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS + 16.0);
	assert_eq!(order(&p), ["c", "a", "b", "j"], "then comes first, the job staying put");
	let sel = p
		.app
		.ui
		.query_all(".sf-tray-card[aria-selected='true']")
		.expect("selector");
	assert_eq!(sel, [p.el("c").expect("c")], "at rest the first card is the selection");
}

#[test]
fn agents_acting_within_a_second_land_together_most_recent_first() {
	let mut p = pane();
	acts(&mut p, "b", 1000.0);
	acts(&mut p, "c", 1400.0);
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS + 16.0);
	assert_eq!(order(&p), ["c", "b", "a", "j"]);
}

#[test]
fn reorders_come_at_most_every_three_seconds() {
	let mut p = pane();
	acts(&mut p, "c", 1000.0);
	let landed = 1000.0 + BUFFER_MS + OUT_MS;
	run_to(&mut p, landed + 16.0);
	assert_eq!(order(&p)[0], "c");
	acts(&mut p, "b", landed + 100.0);
	run_to(&mut p, landed + 100.0 + BUFFER_MS + OUT_MS + 16.0);
	assert_eq!(order(&p)[0], "c", "the floor holds the next one back");
	run_to(&mut p, landed + FLOOR_MS - 16.0);
	assert_eq!(order(&p)[0], "c", "the floor counts from the last landing");
	run_to(&mut p, landed + FLOOR_MS + OUT_MS + 16.0);
	assert_eq!(order(&p)[0], "b");
}

#[test]
fn the_order_holds_while_the_pointer_is_over_the_tray_and_catches_up_after_it_left() {
	let mut p = pane();
	let tray = tray(&p);
	let r = p.app.ui.rect(tray);
	p.move_to((r.x + 20.0, r.y + 20.0));
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 4000.0);
	assert_eq!(order(&p), ["a", "b", "c", "j"], "nothing moves under the pointer");
	p.move_to((r.x + 20.0, r.y - 200.0));
	run_to(&mut p, 4000.0 + REST_MS - 16.0);
	assert_eq!(order(&p), ["a", "b", "c", "j"], "nor for a moment after it left");
	run_to(&mut p, 4000.0 + REST_MS + OUT_MS + 24.0);
	assert_eq!(order(&p), ["c", "a", "b", "j"]);
}

#[test]
fn the_order_holds_while_the_keyboard_picks_cards_and_catches_up_after_it_left() {
	let mut p = pane();
	focus(&mut p);
	p.key(Key::Right);
	p.sync();
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 4000.0);
	assert_eq!(order(&p), ["a", "b", "c", "j"], "nothing moves under the keyboard");
	assert_eq!(p.tray_selected().as_deref(), Some("b"), "and the pick stays where the user put it");
	p.key(Key::Escape);
	p.sync();
	run_to(&mut p, 4000.0 + REST_MS + OUT_MS + 24.0);
	assert_eq!(order(&p), ["c", "a", "b", "j"]);
}

#[test]
fn an_arrow_pressed_mid_fade_drops_the_reorder_before_the_next_frame() {
	let mut p = pane();
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS / 2.0);
	focus(&mut p);
	p.key(Key::Right);
	p.sync();
	assert_eq!(order(&p), ["a", "b", "c", "j"]);
	assert_eq!(fades(&p), 0, "the fades out are gone, the lines whole again");
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS + IN_MS + 200.0);
	assert_eq!(order(&p), ["a", "b", "c", "j"], "and nothing lands while the keyboard is in it");
}

#[test]
fn a_reorder_caught_mid_fade_is_dropped_and_its_lines_come_back() {
	let mut p = pane();
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS / 2.0);
	let tray = tray(&p);
	let r = p.app.ui.rect(tray);
	p.move_to((r.x + 20.0, r.y + 20.0));
	let next = p.now + 8.0;
	at(&mut p, next);
	assert_eq!(order(&p), ["a", "b", "c", "j"]);
	assert_eq!(fades(&p), 0, "the fades out are gone, the lines whole again");
}

#[test]
fn a_reorder_moves_nothing_sideways_and_keeps_the_trays_height() {
	let mut p = pane();
	let before = slots(&mut p);
	let tray = tray(&p);
	let height = p.app.ui.rect(tray).h;
	acts(&mut p, "c", 1000.0);
	let start = 1000.0 + BUFFER_MS;
	let end = start + OUT_MS + 3.0 * STAGGER_MS + IN_MS + 100.0;
	let cards: Vec<NodeId> = ["a", "b", "c", "j"]
		.iter()
		.map(|id| p.el(id).expect("card"))
		.collect();
	let mut seen = 0;
	while p.now < end {
		let next = p.now + 8.0;
		at(&mut p, next);
		assert_eq!(slots(&mut p), before, "the slots stay where they are at {next}ms");
		assert_eq!(p.app.ui.rect(tray).h, height, "the tray keeps its height at {next}ms");
		for anim in p.app.ui.animations() {
			if anim.kind != AnimKind::Waapi {
				continue;
			}
			seen += 1;
			assert!(!cards.contains(&anim.node), "a card's box never animates");
			let parent = p.app.ui.parent(anim.node).expect("a line");
			assert!(cards.contains(&parent), "only a card's lines animate");
			assert!(
				anim
					.properties
					.iter()
					.all(|&q| q == Property::Opacity || q == Property::Transform),
				"only opacity and a translate: {:?}",
				anim.properties
			);
			let line = p.app.ui.rect(anim.node);
			let card = p.app.ui.rect(parent);
			assert!(line.x >= card.x - 0.5, "a line stays over its card's slot");
		}
	}
	assert!(seen > 0, "the reorder rolls");
	assert_eq!(order(&p), ["c", "a", "b", "j"]);
}

#[test]
fn under_reduced_motion_the_order_changes_at_once() {
	let mut p = pane();
	p.still = true;
	p.sync();
	acts(&mut p, "c", 1000.0);
	run_to(&mut p, 1000.0 + BUFFER_MS + 8.0);
	assert_eq!(order(&p), ["c", "a", "b", "j"]);
	assert!(
		p.app
			.ui
			.animations()
			.iter()
			.all(|a| a.kind != AnimKind::Waapi)
	);
}

#[test]
fn the_scrubbers_segments_follow_the_order_shown() {
	let mut p = pane();
	p.frame(json!([["set", "b", {"status": "failed"}]]));
	p.sync();
	acts(&mut p, "b", 1000.0);
	run_to(&mut p, 1000.0 + BUFFER_MS + OUT_MS + 8.0);
	let ui = &p.app.ui;
	let segs = ui.query_all(".sf-tray-segs > i").expect("selector");
	let states: Vec<String> = segs
		.iter()
		.map(|&s| {
			ui.attr(s, "data-status")
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
				.unwrap_or_default()
		})
		.collect();
	assert_eq!(order(&p), ["b", "a", "c", "j"]);
	assert_eq!(states, ["failed", "running", "running", "running"]);
}
