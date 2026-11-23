//! Drag and drop (the common props `drag` and `drop`): a mouse drag or a
//! finger's long press and drag moves a `drag` container's child to a new
//! index or onto another container's `drop` node, the program hears one
//! event on the release and nothing before, a click stays a click, and the
//! child shows where it landed until the program's frame answers (or goes
//! home when none does, or when a frame redraws the container mid-drag).

mod support;

use std::{cell::Cell, rc::Rc};

use serde_json::{Value, json};
use stencil_surface::{Haptic, Output};
use stencil_ui::{
	Event, EventKind, InputEvent, Modifiers, Pointer, PointerButton, PointerType, Ui,
};
use support::{App, Pane};

/// A finger.
const FINGER: Pointer =
	Pointer { kind: PointerType::Touch, id: 1, pressure: 0.5, primary: true, ..Pointer::MOUSE };

impl Pane {
	/// Puts the finger down at `(x, y)` and keeps it there until its long
	/// press fires.
	fn hold_at(&mut self, (x, y): (f32, f32)) {
		Ui::handle_input(&mut self.app, InputEvent::PointerDown {
			x,
			y,
			button: PointerButton::Primary,
			clicks: 1,
			pointer: FINGER,
			mods: Modifiers::default(),
		});
		let due = self.app.ui.now + self.app.ui.host_config().tuning.long_press_ms;
		self.now = due;
		self.app.ui.update(due);
		stencil_ui::run_callbacks(&mut self.app);
	}

	/// Moves the finger to `(x, y)`.
	fn drag_to(&mut self, (x, y): (f32, f32)) {
		Ui::handle_input(&mut self.app, InputEvent::PointerMove {
			x,
			y,
			pointer: FINGER,
			mods: Modifiers::default(),
		});
	}

	/// Lifts the finger at `(x, y)`.
	fn lift(&mut self, (x, y): (f32, f32)) {
		Ui::handle_input(&mut self.app, InputEvent::PointerUp {
			x,
			y,
			button: PointerButton::Primary,
			pointer: FINGER,
			mods: Modifiers::default(),
		});
	}

	/// Watches for the pane's context menu: a secondary press reaching the
	/// body, which opens it in a host.
	fn pane_menu(&mut self) -> Rc<Cell<bool>> {
		let asked = Rc::new(Cell::new(false));
		let seen = Rc::clone(&asked);
		let body = self.app.ui.body();
		self
			.app
			.ui
			.on(body, EventKind::PointerDown, move |_: &mut App, ev: &mut Event| {
				if ev.button == PointerButton::Secondary {
					seen.set(true);
				}
			});
		asked
	}

	/// Element `id`'s box.
	fn bounds(&mut self, id: &str) -> stencil_ui::gfx::Rect {
		let el = self.el(id).expect("drawn");
		self.app.ui.rect(el)
	}

	/// The middle of element `id`.
	fn middle(&mut self, id: &str) -> (f32, f32) {
		let r = self.bounds(id);
		(r.x + r.w / 2.0, r.y + r.h / 2.0)
	}

	/// A point in element `id` at `share` of its height.
	fn at(&mut self, id: &str, share: f32) -> (f32, f32) {
		let r = self.bounds(id);
		(r.x + r.w / 2.0, r.y + r.h * share)
	}

	/// The ids of container `id`'s child elements, in order (the slot
	/// shows as `slot`).
	fn order(&self, id: &str) -> Vec<String> {
		let ui = &self.app.ui;
		let el = self.el(id).expect("drawn");
		ui.children(el)
			.iter()
			.filter_map(|&c| {
				if ui.has_class(c, "sf-drag-slot") {
					return Some("slot".to_owned());
				}
				ui.attr(c, "data-id")
					.and_then(|v| v.text())
					.map(|v| v.into_owned())
			})
			.collect()
	}

	/// Whether element `id` has class `class`.
	fn has(&self, id: &str, class: &str) -> bool {
		self.app.ui.has_class(self.el(id).expect("drawn"), class)
	}

	/// The events queued since the last take.
	fn events(&mut self) -> Vec<Value> {
		self
			.view
			.take()
			.into_iter()
			.filter_map(|out| match out {
				Output::Event(ev) => Some(ev),
				_ => None,
			})
			.collect()
	}
}

/// A row of text `id`.
fn row(id: &str, props: Value) -> Value {
	let mut p = json!({"text": format!("layer {id}")});
	if let (Some(p), Some(extra)) = (p.as_object_mut(), props.as_object()) {
		p.extend(extra.clone());
	}
	json!({"id": id, "k": "text", "p": p})
}

/// Shows the layers (a `drag` column: a, b with a click action, c) over
/// the facts (f1 and f2, each a `drop` target).
fn show(pane: &mut Pane) {
	pane.frame(json!([["add", "main", "s1", null, {"id": "main", "k": "col", "c": [
		{"id": "layers", "k": "col", "p": {"drag": "reorder-layer"}, "c": [
			row("a", json!({})),
			row("b", json!({"actions": {"click": "open-layer"}})),
			row("c", json!({})),
		]},
		{"id": "facts", "k": "col", "p": {"gap": "md"}, "c": [
			row("f1", json!({"drop": "move-fact"})),
			row("f2", json!({"drop": "move-fact"})),
		]},
	]}]]));
	pane.sync();
	pane.view.take();
}

#[test]
fn a_mouse_drag_moves_a_child_to_a_new_index_with_one_event_on_the_release() {
	let mut pane = Pane::new();
	show(&mut pane);
	assert!(pane.has("a", "sf-drag-item"), "the children grab");
	let from = pane.middle("a");
	let top = pane.bounds("a").y;
	let to = pane.at("c", 0.8);
	pane.press(from, 1);
	pane.move_to(to);
	// Lifted: it floats, a slot opened after c, and the program heard nothing.
	assert!(pane.has("a", "sf-lifted"));
	assert!(pane.has("layers", "sf-dragging"));
	assert_eq!(pane.order("layers"), ["a", "b", "c", "slot"]);
	assert_eq!(pane.events(), Vec::<Value>::new(), "nothing per move");
	// Held where it was grabbed.
	let floating = pane.bounds("a");
	assert!((floating.y - (to.1 - (from.1 - top))).abs() < 1.0, "under the pointer: {floating:?}");

	pane.release(to);
	assert_eq!(pane.events(), [json!({
		"ev": "action", "sf": "s1", "id": "layers", "act": "reorder-layer", "item": "a", "value": 2,
	})]);
	// It shows where it landed until the program answers.
	assert!(!pane.has("a", "sf-lifted"));
	assert!(!pane.has("layers", "sf-dragging"));
	assert_eq!(pane.order("layers"), ["b", "c", "a"]);

	// The program moves it: the order is the document's, and it stays.
	pane.frame(json!([["move", "a", "layers", null]]));
	pane.sync();
	assert_eq!(pane.order("layers"), ["b", "c", "a"]);
	pane.now += 5000.0;
	pane.app.ui.update(pane.now);
	pane.view.tick(&mut pane.app.ui, pane.now);
	assert_eq!(pane.order("layers"), ["b", "c", "a"]);
}

#[test]
fn a_move_the_program_never_answers_goes_back_home() {
	let mut pane = Pane::new();
	show(&mut pane);
	let to = pane.at("c", 0.8);
	let from = pane.middle("a");
	pane.press(from, 1);
	pane.move_to(to);
	pane.release(to);
	assert_eq!(pane.events().len(), 1);
	assert_eq!(pane.order("layers"), ["b", "c", "a"]);
	pane.now += 5000.0;
	pane.app.ui.update(pane.now);
	pane.view.tick(&mut pane.app.ui, pane.now);
	assert_eq!(pane.order("layers"), ["a", "b", "c"]);
}

#[test]
fn a_release_where_it_started_or_a_click_sends_no_move() {
	let mut pane = Pane::new();
	show(&mut pane);
	// Lifted and put back in its own place: nothing.
	let from = pane.middle("a");
	pane.press(from, 1);
	pane.move_to((from.0, from.1 + 5.0));
	assert!(pane.has("a", "sf-lifted"));
	pane.release((from.0, from.1 + 5.0));
	assert_eq!(pane.events(), Vec::<Value>::new());
	assert_eq!(pane.order("layers"), ["a", "b", "c"]);
	// A click on a child stays its click.
	let b = pane.el("b").expect("drawn");
	pane.click(b);
	pane.sync();
	assert_eq!(pane.events(), [json!({
		"ev": "action", "sf": "s1", "id": "b", "act": "open-layer",
	})]);
}

#[test]
fn a_child_dropped_on_another_containers_node_names_it_and_the_side() {
	let mut pane = Pane::new();
	show(&mut pane);
	let to = pane.at("f1", 0.8);
	let from = pane.middle("a");
	pane.press(from, 1);
	pane.move_to(to);
	// The slot closes; f1 shows the child going after it.
	assert!(pane.has("f1", "sf-drop-at"));
	assert!(pane.has("f1", "sf-drop-after"));
	assert_eq!(pane.events(), Vec::<Value>::new());
	pane.release(to);
	assert_eq!(pane.events(), [json!({
		"ev": "action", "sf": "s1", "id": "f1", "act": "move-fact", "item": "a", "value": "after",
	})]);
	assert!(!pane.has("f1", "sf-drop-at"));
	assert!(pane.has("a", "sf-drag-gone"), "hidden until the program moves it");
	assert_eq!(pane.order("layers"), ["a", "b", "c"]);

	// Before f2's upper half: before it.
	pane.frame(json!([["del", "a"], [
		"add",
		"a2",
		"facts",
		"f2",
		row("a2", json!({"drop": "move-fact"}))
	]]));
	pane.sync();
	pane.view.take();
	let to = pane.at("f2", 0.2);
	let from = pane.middle("b");
	pane.press(from, 1);
	pane.move_to(to);
	pane.release(to);
	assert_eq!(pane.events(), [json!({
		"ev": "action", "sf": "s1", "id": "f2", "act": "move-fact", "item": "b", "value": "before",
	})]);
}

#[test]
fn a_frame_redrawing_the_container_mid_drag_puts_the_child_back() {
	let mut pane = Pane::new();
	show(&mut pane);
	let to = pane.at("c", 0.8);
	let from = pane.middle("a");
	pane.press(from, 1);
	pane.move_to(to);
	assert!(pane.has("a", "sf-lifted"));
	pane.frame(json!([["set", "c", {"text": "layer c, renamed"}]]));
	pane.sync();
	assert!(!pane.has("a", "sf-lifted"));
	assert_eq!(pane.order("layers"), ["a", "b", "c"]);
	pane.release(to);
	assert_eq!(pane.events(), Vec::<Value>::new());
}

#[test]
fn a_finger_held_on_a_child_lifts_it_instead_of_opening_a_menu() {
	let mut pane = Pane::new();
	pane.phone = true;
	show(&mut pane);
	let pane_menu = pane.pane_menu();
	let from = pane.middle("b");
	pane.hold_at(from);
	let out = pane.view.take();
	assert!(pane.has("b", "sf-lifted"), "the hold lifts it");
	assert!(!pane_menu.get(), "the pane's menu stays shut");
	assert!(
		out.iter()
			.any(|o| matches!(o, Output::Haptic(Haptic::Medium))),
		"{out:?}"
	);
	assert!(
		!out
			.iter()
			.any(|o| matches!(o, Output::Event(_) | Output::Menu { .. })),
		"{out:?}"
	);

	let to = pane.at("c", 0.8);
	pane.drag_to(to);
	assert_eq!(pane.order("layers"), ["a", "b", "c", "slot"]);
	pane.lift(to);
	assert_eq!(pane.events(), [json!({
		"ev": "action", "sf": "s1", "id": "layers", "act": "reorder-layer", "item": "b", "value": 2,
	})]);
	assert_eq!(pane.order("layers"), ["a", "c", "b"]);
}
