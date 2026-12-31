//! A key held in a program's field (`hold` in
//! `docs/src/protocol/input.md`): the focused field of a pane's live surface
//! lists keys in its `hold` prop (omp's push-to-talk Space), and Tern, which
//! sees the key come up, tells the program when one is held and when that
//! ends, so it never guesses a hold from the key's auto-repeat.
//!
//! The press reaches the program as always, so a tap types. Down for
//! [`HOLD`] ms with nothing else pressed, it is a hold: the program hears
//! `on:true`. From its first auto-repeat until it comes up, the repeats go
//! nowhere. One `on:false` ends every hold: the key came up, another key went
//! down (the event goes ahead of that key), the grid lost the keys or the
//! window went to the background ([`window_blurred`]).
//!
//! Space held in the prompt composer of a program that dictates nothing
//! itself (Tern's agent chats; not omp, which lists Space while its own
//! push-to-talk is on) dictates into it with Tern's speech-to-text
//! ([`dictate`]) by the same rules: the program hears no `hold`, only the
//! `edit`s that take the press's space back and put the text in. While Tern
//! cannot dictate ([`dictate::offered`]) the key is the program's alone and
//! repeats as typed.
//!
//! A key held down never answers what the program asks: the question may have
//! come up under it, and a program can't tell its repeats from presses
//! ([`answers`]).
//!
//! Each decision is the document's capture listener's ([`event`]), ahead
//! of the grid's own handling of the key, and each event goes to the
//! program through the terminal the window lends the document while it
//! dispatches input; one that finds the terminal back with the app goes
//! once the app runs ([`tell`]).

use serde_json::{Value, json};
use stencil_term::{
	Surfaces, Terminal,
	surface::{Document as Doc, Kind, Node, part},
};
use stencil_termview::GridHandle;
use stencil_ui::{Code, Document, Event, EventKind, Key, KeyPress, NodeId, Shortcut, TimerId};

use crate::{
	session::Pane,
	view::{Tern, carly::dictate},
};

/// How long a key stays down before its press is a hold (ms): past a
/// typing tap's release.
pub(crate) const HOLD: f64 = 300.0;

/// A key down in a field that hears its holds, kept on the body from its
/// press until it comes up.
struct Down {
	/// The pane's grid, through which the program hears.
	grid:  GridHandle,
	/// The grid's input, which has the keys.
	input: NodeId,
	/// The key, known by its physical key when the host names it.
	key:   Key,
	code:  Code,
	/// Who hears of the hold.
	by:    Hearer,
	/// The timer making the press a hold; `None` once it is one.
	timer: Option<TimerId>,
}

/// Who hears of a hold.
enum Hearer {
	/// The program: field `id` of its surface `sf`, whose `hold` names the
	/// key `name`.
	Program { sf: String, id: String, name: String },
	/// Tern, which dictates into the field.
	Dictation,
	/// Nobody, as Tern cannot dictate now: the key repeats as typed.
	Nobody,
}

impl Down {
	/// Whether `press` is this key's: one of its repeats or its release.
	fn is(&self, press: &KeyPress) -> bool {
		match self.code {
			Code::Unidentified => press.key.lowercase() == self.key,
			code => press.physical.code == code,
		}
	}

	/// Tells who hears of the hold that it began (`on`) or ended.
	fn tell(&self, doc: &mut Document, on: bool) {
		match &self.by {
			Hearer::Program { sf, id, name } => {
				let event = json!({"ev": "hold", "sf": sf, "id": id, "key": name, "on": on});
				tell(doc, self.grid, event);
			},
			Hearer::Dictation if on => crate::view::defer(doc, dictate::hold_chat),
			Hearer::Dictation => crate::view::defer(doc, dictate::release_chat),
			Hearer::Nobody => {},
		}
	}
}

/// The document's capture listener for `KeyDown`, `KeyUp` and `FocusOut`:
/// a key a focused field lists goes down ([`arm`]), its repeats are
/// dropped, and its release, another key or the grid losing the keys ends
/// it ([`release`]). Modifier keys change nothing.
pub fn event(doc: &mut Document, ev: &mut Event) {
	let body = doc.body();
	if ev.kind == EventKind::FocusOut {
		if doc
			.state::<Down>(body)
			.is_some_and(|d| d.input == ev.target)
		{
			release(doc);
		}
		return;
	}
	let Some(press) = ev.key_press() else {
		return;
	};
	if press.key.modifier().is_some() {
		return;
	}
	let down = ev.kind == EventKind::KeyDown;
	if down && ev.repeat && answers(doc, ev.target, &press) {
		ev.prevent();
		ev.stop();
		return;
	}
	let Some(held) = doc.state::<Down>(body) else {
		if down {
			arm(doc, ev.target, &press);
		}
		return;
	};
	let same = held.is(&press);
	if down && same {
		if !matches!(held.by, Hearer::Nobody) {
			ev.prevent();
			ev.stop();
		}
	} else if down || same {
		release(doc);
	}
}

/// Whether `press` in grid input `input` could answer what its program asks:
/// Enter or Escape under an overlay or a question docked over the composer, and
/// there a digit, which picks an answer unless a field takes it as text. None
/// does while the composer has the focus.
fn answers(doc: &mut Document, input: NodeId, press: &KeyPress) -> bool {
	let m = press.mods;
	let digit = matches!(press.key, Key::Char('1'..='9'));
	let settles = matches!(press.key, Key::Enter | Key::Escape);
	if m.shift || m.alt || m.primary || m.secondary || !(digit || settles) {
		return false;
	}
	let asked = |term: &Terminal| {
		let doc = term.screen().surfaces().live()?.doc();
		let focus = doc.focus().and_then(|id| doc.get(id));
		if focus.is_some_and(|field| part::in_prompt_composer(doc, field)) {
			return Some(false);
		}
		let typing = focus.is_some_and(|field| matches!(field.kind(), Kind::Editor | Kind::Input));
		Some(match (digit, typing) {
			(true, true) => false,
			(true, false) | (false, true) => Pane::asks(doc),
			(false, false) => Pane::asks(doc) || Pane::modal(doc),
		})
	};
	super::super::input_grid(doc, input)
		.and_then(|grid| grid.with(doc, |_, _, term| term.and_then(|term| asked(term))))
		.flatten()
		.unwrap_or(false)
}

/// The window went to the background, where the key's release goes to
/// another app: the hold ends.
pub fn window_blurred(app: &mut Tern) {
	release(&mut app.ui);
}

/// `press` went down in grid input `input`: when its program's focused
/// field lists it, the timer that makes it a hold starts.
fn arm(doc: &mut Document, input: NodeId, press: &KeyPress) {
	if doc.layer_owns_keys() {
		return;
	}
	let Some(grid) = super::super::input_grid(doc, input) else {
		return;
	};
	let Some(by) = grid
		.with(doc, |_, _, term| term.and_then(|term| listing(term, press)))
		.flatten()
	else {
		return;
	};
	if matches!(by, Hearer::Dictation) {
		// Before the key's first repeat.
		crate::view::defer_tracked(doc, |app| {
			if !dictate::offered(app) {
				disarm(&mut app.ui);
			}
		});
	}
	let timer = doc.after_for(input, HOLD, held);
	let down = Down {
		grid,
		input,
		key: press.key.lowercase(),
		code: press.physical.code,
		by,
		timer: Some(timer),
	};
	doc.set_state(doc.body(), down);
}

/// Leaves a press waiting to dictate to the program, until its key comes up.
fn disarm(doc: &mut Document) {
	let body = doc.body();
	let Some(down) = doc
		.state_mut::<Down>(body)
		.filter(|d| matches!(d.by, Hearer::Dictation))
	else {
		return;
	};
	let Some(timer) = down.timer.take() else {
		return;
	};
	down.by = Hearer::Nobody;
	let input = down.input;
	doc.cancel_timer_for(input, timer);
}

/// Who hears `press` held in the focused editor or input of `term`'s live
/// surface: its program when its `hold` lists the key, Tern when it is Space
/// in a composer Tern dictates into ([`dictates`]).
fn listing(term: &Terminal, press: &KeyPress) -> Option<Hearer> {
	let surfaces = term.screen().surfaces();
	let surface = surfaces.live()?;
	let doc = surface.doc();
	let id = doc.focus()?;
	let field = doc
		.get(id)
		.filter(|f| matches!(f.kind(), Kind::Editor | Kind::Input))?;
	let listed = field
		.props()
		.get("hold")
		.and_then(Value::as_array)
		.and_then(|keys| {
			keys.iter().filter_map(Value::as_str).find(|name| {
				name
					.parse::<Shortcut>()
					.is_ok_and(|chord| Shortcut::pressed(press).any(|c| c == chord))
			})
		});
	if let Some(name) = listed {
		return Some(Hearer::Program {
			sf:   surface.id().to_owned(),
			id:   id.to_owned(),
			name: name.to_owned(),
		});
	}
	let m = press.mods;
	let space = press.key == Key::Space && !(m.shift || m.alt || m.primary || m.secondary);
	(space && dictates(surfaces, surface.doc(), field)).then_some(Hearer::Dictation)
}

/// Whether Tern dictates into `field` of `doc`, the live document of
/// `surfaces`: a prompt composer's editor that takes `edit`s, of a program
/// other than omp, in a window with speech-to-text ([`dictate`]: a desktop's).
fn dictates(surfaces: &Surfaces, doc: &Doc, field: &Node) -> bool {
	let off = |prop| field.props().get(prop).and_then(Value::as_bool) == Some(true);
	cfg!(desktop)
		&& field.kind() == Kind::Editor
		&& surfaces.app().is_some_and(|app| app != "omp")
		&& surfaces.features().edit
		&& !field.props().contains_key("mode")
		&& !off("readonly")
		&& !off("disabled")
		&& part::in_prompt_composer(doc, field)
}

/// The press lasted [`HOLD`]: the program hears of the hold.
fn held(doc: &mut Document) {
	let body = doc.body();
	let Some(down) = doc.state_mut::<Down>(body) else {
		return;
	};
	if down.timer.take().is_none() {
		return;
	}
	let down = doc.take_state::<Down>(body);
	if let Some(down) = down {
		down.tell(doc, true);
		doc.set_state(body, down);
	}
}

/// Ends the press: a tap only stops its timer, a hold tells the program.
fn release(doc: &mut Document) {
	let Some(down) = doc.take_state::<Down>(doc.body()) else {
		return;
	};
	match down.timer {
		Some(timer) => doc.cancel_timer_for(down.input, timer),
		None => down.tell(doc, false),
	}
}

/// Writes `event` to `grid`'s program now when the document holds its
/// terminal (input being dispatched), else as soon as the app runs.
fn tell(doc: &mut Document, grid: GridHandle, event: Value) {
	let send = |term: &mut Terminal, event: &Value| term.respond(|s| s.surface_event(event));
	let told = grid
		.with(doc, |_, _, term| term.map(|term| send(term, &event)))
		.flatten()
		.is_some();
	if told {
		return;
	}
	crate::view::defer_tracked(doc, move |app| {
		app.stage.lend_terms(&mut app.session);
		grid.with(&mut app.ui, |_, _, term| term.map(|term| send(term, &event)));
		app.stage.reclaim_terms(&mut app.session);
	});
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use parking_lot::Mutex;
	use stencil_ui::{InputEvent, Modifiers};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// omp's end of the pane: what the window writes to it.
	struct Written(Arc<Mutex<Vec<u8>>>);

	impl stencil_term::Link for Written {
		fn write(&mut self, bytes: &[u8]) {
			self.0.lock().extend_from_slice(bytes);
		}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	/// A window whose focused pane shows an omp chat, its composer listing
	/// Space in `hold`, and what the window writes to omp.
	fn chat() -> (Tern, Arc<Mutex<Vec<u8>>>) {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let pane = app.session.focus_id().expect("the first tab's pane");
		let written = Arc::new(Mutex::new(Vec::new()));
		let link = Written(Arc::clone(&written));
		let term = super::super::omp_chat(json!({"hold": ["space"]}), link);
		app.session.pane_mut(pane).expect("the pane").term = Some(term);
		app.render();
		app.ui.dispatch_pending();
		app.drain_deferred();
		let Tern { ui, stage, .. } = &app;
		assert!(stage.grid(ui, pane).is_some_and(|g| g.focused(ui)), "the grid has the keys");
		written.lock().clear();
		(app, written)
	}

	/// Dispatches `input` as a window does, its terminals lent to the
	/// document; whether a handler consumed it.
	fn send(app: &mut Tern, input: InputEvent) -> bool {
		app.stage.lend_terms(&mut app.session);
		let consumed = app.ui.handle_input(input);
		app.stage.reclaim_terms(&mut app.session);
		app.drain_deferred();
		consumed
	}

	/// `key` goes down (`repeat`: again, unreleased), typing `text` unless
	/// a handler took the press.
	fn down(app: &mut Tern, key: Key, text: &str, repeat: bool) {
		let mods = Modifiers::default();
		let physical = Default::default();
		if !send(app, InputEvent::KeyDown { key, mods, repeat, physical }) {
			send(app, InputEvent::Text(text.to_owned()));
		}
	}

	fn up(app: &mut Tern, key: Key) {
		let (mods, physical) = (Modifiers::default(), Default::default());
		send(app, InputEvent::KeyUp { key, mods, physical });
	}

	/// `ms` of the window's time pass, its timers firing.
	fn wait(app: &mut Tern, ms: f64) {
		let now = app.ui.now + ms;
		app.ui.update(now);
		app.ui.run_callbacks();
		app.drain_deferred();
	}

	/// What the window wrote to omp since the last call, in order: each
	/// typed character, `hold` events as `hold <key> <on>`; other events
	/// left out.
	fn heard(written: &Mutex<Vec<u8>>) -> Vec<String> {
		let bytes = std::mem::take(&mut *written.lock());
		let text = String::from_utf8(bytes).expect("UTF-8");
		let mut heard = Vec::new();
		let mut rest = text.as_str();
		while let Some((typed, event)) = rest.split_once("\x1b_tsp;e;") {
			heard.extend(typed.chars().map(String::from));
			let (body, after) = event.split_once("\x1b\\").expect("a whole event");
			let event: Value = serde_json::from_str(body).expect("an event");
			if event["ev"] == "hold" {
				heard.push(format!("hold {} {}", event["key"].as_str().expect("key"), event["on"]));
			}
			rest = after;
		}
		heard.extend(rest.chars().map(String::from));
		heard
	}

	#[test]
	fn a_held_space_is_told_once_held_and_once_up_while_a_tap_types() {
		let (mut app, written) = chat();

		down(&mut app, Key::Space, " ", false);
		wait(&mut app, 120.0);
		up(&mut app, Key::Space);
		wait(&mut app, 400.0);
		assert_eq!(heard(&written), [" "], "a tap is a space");

		down(&mut app, Key::Space, " ", false);
		wait(&mut app, 250.0);
		down(&mut app, Key::Space, " ", true);
		assert_eq!(heard(&written), [" "], "a repeat before the hold types nothing");
		wait(&mut app, 100.0);
		assert_eq!(heard(&written), ["hold space true"], "omp takes back the press's space");
		for _ in 0..3 {
			down(&mut app, Key::Space, " ", true);
			wait(&mut app, 30.0);
		}
		assert_eq!(heard(&written), Vec::<String>::new(), "nor do the hold's");
		up(&mut app, Key::Space);
		assert_eq!(heard(&written), ["hold space false"]);
		down(&mut app, Key::Space, " ", false);
		up(&mut app, Key::Space);
		assert_eq!(heard(&written), [" "], "the next tap types again");
	}

	#[test]
	fn another_key_ends_the_hold_before_it_reaches_the_program() {
		let (mut app, written) = chat();

		down(&mut app, Key::Space, " ", false);
		wait(&mut app, 400.0);
		down(&mut app, Key::Char('a'), "a", false);
		assert_eq!(heard(&written), [" ", "hold space true", "hold space false", "a"]);
		up(&mut app, Key::Space);
		up(&mut app, Key::Char('a'));
		wait(&mut app, 400.0);
		assert_eq!(heard(&written), Vec::<String>::new(), "it ended once");

		// Typed fast, a space and the next letter overlap: no hold.
		down(&mut app, Key::Space, " ", false);
		down(&mut app, Key::Char('b'), "b", false);
		up(&mut app, Key::Space);
		wait(&mut app, 400.0);
		assert_eq!(heard(&written), [" ", "b"]);
	}

	/// omp's frame `s` changes its chat by `ops`.
	fn frame(app: &mut Tern, s: u64, ops: Value) {
		let body = json!({"sf": "s:1", "s": s, "ops": ops});
		let pane = app.session.focus_id().expect("the chat's pane");
		let term = app.session.pane_mut(pane).and_then(|p| p.term.as_mut());
		let bytes = format!("\x1b_tsp;f;{body}\x1b\\");
		term.expect("the chat").screen_mut().feed(bytes.as_bytes());
		app.render();
		app.ui.dispatch_pending();
		app.drain_deferred();
	}

	#[test]
	fn a_key_held_since_before_answers_nothing_that_comes_up_under_it() {
		let (mut app, written) = chat();
		// What gets there of Enter, Escape and 1, each repeating twice.
		let held = |app: &mut Tern| {
			[(Key::Enter, "\r"), (Key::Escape, "\x1b"), (Key::Char('1'), "1")].map(|(key, text)| {
				down(app, key, text, true);
				down(app, key, text, true);
				heard(&written).concat()
			})
		};
		let typed = ["\r\r", "\x1b\x1b", "11"];
		assert_eq!(held(&mut app), typed, "in the composer");

		let asks = json!({"id": "asks", "k": "col", "p": {"role": "omp.dock.dialog"}, "c": [
			{"id": "asks/field", "k": "input", "p": {"text": "", "cursor": 0}},
		]});
		frame(&mut app, 5, json!([["add", "asks", "dock", null, asks], ["focus", null]]));
		assert_eq!(held(&mut app), ["", "", ""]);
		frame(&mut app, 6, json!([["focus", "asks/field"]]));
		assert_eq!(held(&mut app), ["", "", "11"], "a digit is text in its field");
		frame(&mut app, 7, json!([["focus", "k.line/input"]]));
		assert_eq!(held(&mut app), typed, "the composer has the keys under it");

		let over = json!({"id": "over", "k": "overlay", "p": {"modal": true}});
		let ops = json!([["del", "asks"], ["add", "over", "layer", null, over], ["focus", null]]);
		frame(&mut app, 8, ops);
		assert_eq!(held(&mut app), ["", "", "11"], "a picker filters by digits");
		down(&mut app, Key::Enter, "\r", false);
		assert_eq!(heard(&written), ["\r"], "one press is an answer");
	}

	#[test]
	fn a_key_the_field_does_not_list_repeats_as_typed() {
		let (mut app, written) = chat();

		down(&mut app, Key::Char('x'), "x", false);
		wait(&mut app, 400.0);
		down(&mut app, Key::Char('x'), "x", true);
		up(&mut app, Key::Char('x'));
		assert_eq!(heard(&written), ["x", "x"]);
	}
}
