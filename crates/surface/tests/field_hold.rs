//! A finger held in the focused field: the field's own, not the pane's
//! context menu. Held still, it puts the caret under it and its lift asks for
//! the field's menu; dragged on, it moves the caret and asks for nothing.

mod support;

use std::{cell::Cell, rc::Rc};

use serde_json::json;
use stencil_surface::Output;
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
	// The pane opens its context menu on a secondary press reaching it.
	let pane_menu = Rc::new(Cell::new(false));
	let seen = Rc::clone(&pane_menu);
	let body = pane.app.ui.body();
	pane
		.app
		.ui
		.on(body, EventKind::PointerDown, move |_: &mut App, ev: &mut Event| {
			if ev.button == PointerButton::Secondary {
				seen.set(true);
			}
		});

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
