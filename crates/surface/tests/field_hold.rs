//! A finger held in the focused field: the field's own, not the pane's
//! context menu. Held still, it puts the caret under it and its lift asks for
//! the field's menu; dragged on, it moves the caret and asks for nothing.
//! Held on the composer around the field, it asks for that menu too.

mod support;

use std::{cell::Cell, rc::Rc};

use serde_json::json;
use stencil_surface::Output;
use stencil_ui::{
	Event, EventKind, InputEvent, Modifiers, NodeId, Pointer, PointerButton, PointerType, Ui,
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
		// Later syncs go on from here.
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

	/// Where the caret of the focused field is drawn, as `(left, middle)`.
	fn caret_at(&mut self) -> (f32, f32) {
		let caret = self.app.ui.query_all(".sf-caret").expect("selector")[0];
		let r = self.app.ui.rect(caret);
		(r.x, r.y + r.h / 2.0)
	}

	/// The middle of `el`.
	fn middle(&mut self, el: NodeId) -> (f32, f32) {
		let r = self.app.ui.rect(el);
		(r.x + r.w / 2.0, r.y + r.h / 2.0)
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
}

/// The carets (UTF-16) the caret-moving `edit` events among `out` put, in
/// order.
fn carets(out: &[Output]) -> Vec<u64> {
	out.iter()
		.filter_map(|o| match o {
			Output::Event(ev) if ev["ev"] == "edit" && ev["from"] == ev["to"] => ev["cursor"].as_u64(),
			_ => None,
		})
		.collect()
}

/// Whether `out` asks for the field's menu.
fn field_menu(out: &[Output]) -> bool {
	out.iter().any(|o| matches!(o, Output::FieldMenu { .. }))
}

#[test]
fn a_long_press_in_the_focused_input_opens_its_field_menu_not_the_panes() {
	let mut pane = Pane::new();
	pane.frame(json!([["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
		{"id": "in", "k": "input", "p": {"text": "hello world", "cursor": 0}},
	]}], ["focus", "in"]]));
	pane.sync();
	let (x, y) = pane.caret_at();
	let start = (x + 2.0, y);
	pane.frame(json!([["set", "in", {"cursor": 11}]]));
	pane.sync();
	let (x, y) = pane.caret_at();
	let end = (x - 2.0, y);
	pane.view.take();
	let pane_menu = pane.pane_menu();

	// Held still: the caret goes under the finger, the lift asks for the
	// field's menu.
	pane.hold_at(start);
	pane.lift(start);
	let out = pane.view.take();
	assert!(!pane_menu.get(), "the pane's menu stays shut");
	assert!(matches!(carets(&out)[..], [0 | 1]), "{out:?}");
	assert!(field_menu(&out), "{out:?}");
	assert!(!out.iter().any(|o| matches!(o, Output::Menu { .. })));

	// Dragged on: the caret follows the finger, and no menu.
	pane.hold_at(start);
	pane.drag_to(end);
	pane.lift(end);
	let out = pane.view.take();
	assert!(!pane_menu.get(), "the pane's menu stays shut");
	assert!(matches!(carets(&out)[..], [10 | 11]), "{out:?}");
	assert!(!field_menu(&out), "{out:?}");

	// A field without the focus leaves the hold to the pane.
	pane.frame(json!([["focus", null]]));
	pane.sync();
	pane.view.take();
	pane.hold_at(start);
	pane.lift(start);
	assert!(pane_menu.get(), "the pane's context menu");
	assert!(!field_menu(&pane.view.take()));
}

/// What a thumb holds a composer for is Paste, wherever on it the thumb
/// lands: on a chip of its bar, or on the caption it folds to. The pane's
/// menu (splits, Close) never opens there. + is a button: held, it asks for
/// nothing.
#[test]
fn a_finger_held_on_the_composer_asks_for_its_menu_not_the_panes() {
	let mut pane = Pane::new();
	pane.attach = true;
	pane.frame(json!([["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
		{"id": "n", "k": "col", "p": {"role": "omp.editor"}, "c": [
			{"id": "line", "k": "row", "p": {"role": "omp.composer.line"}, "c": [
				{"id": "ed", "k": "editor", "p": {"text": "draft", "cursor": 5}},
			]},
			{"id": "bar", "k": "row", "p": {"role": "omp.composer.bar"}, "c": [
				{"id": "model", "k": "text", "p": {"role": "omp.composer.model", "text": "opus"}},
				{"id": "usage", "k": "text", "p": {"role": "omp.composer.usage", "text": "9%"}},
			]},
		]},
	]}], ["focus", "ed"]]));
	pane.sync();
	pane.view.take();
	let pane_menu = pane.pane_menu();
	let asked_at = |out: &[Output]| {
		out.iter().find_map(|o| match o {
			Output::FieldMenu { x, y } => Some((*x, *y)),
			_ => None,
		})
	};

	let chip = pane.middle(pane.el("model").expect("the model chip"));
	pane.hold_at(chip);
	pane.lift(chip);
	let out = pane.view.take();
	assert_eq!(asked_at(&out), Some(chip), "where the thumb is: {out:?}");
	assert!(!pane_menu.get(), "the pane's menu stays shut");

	let plus = pane.app.ui.query_all(".sf-attach").expect("selector")[0];
	let plus = pane.middle(plus);
	pane.hold_at(plus);
	pane.lift(plus);
	let out = pane.view.take();
	assert_eq!(asked_at(&out), None, "{out:?}");
	assert!(!out.iter().any(|o| matches!(o, Output::Attach { .. })), "a hold is no tap: {out:?}");
	assert!(!pane_menu.get(), "the pane's menu stays shut");

	// Folded (the pane lost the focus): the caption stands for the composer.
	pane.focused = false;
	pane.sync();
	pane.now += 400.0;
	pane.app.ui.update(pane.now);
	pane.sync();
	pane.view.take();
	let docks = pane
		.app
		.ui
		.query_all(".sf-dock.sf-folded")
		.expect("selector");
	assert_eq!(docks.len(), 1, "the composer folded");
	let folded = pane.middle(pane.el("n").expect("the composer"));
	pane.hold_at(folded);
	pane.lift(folded);
	let out = pane.view.take();
	assert_eq!(asked_at(&out), Some(folded), "{out:?}");
	assert!(!pane_menu.get(), "the pane's menu stays shut");
}

/// Without native editing (its `hello` lists no `edit`) the hold leaves the
/// caret to the program and still opens the field's menu (Paste).
#[test]
fn a_long_press_without_native_editing_only_asks_for_the_menu() {
	let mut pane = Pane::for_program(&[]);
	pane.frame(json!([["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
		{"id": "in", "k": "input", "p": {"text": "hello world", "cursor": 11}},
	]}], ["focus", "in"]]));
	pane.sync();
	let (x, y) = pane.caret_at();
	let at = (x - 30.0, y);
	pane.view.take();
	pane.hold_at(at);
	pane.drag_to((x - 60.0, y));
	pane.drag_to(at);
	pane.lift(at);
	let out = pane.view.take();
	assert!(carets(&out).is_empty(), "{out:?}");
	assert!(!field_menu(&out), "a drag asks for no menu: {out:?}");
	pane.hold_at(at);
	pane.lift(at);
	let out = pane.view.take();
	assert!(carets(&out).is_empty(), "{out:?}");
	assert!(field_menu(&out), "{out:?}");
}
