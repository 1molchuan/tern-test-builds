//! A desktop's right click on a chat's message or answer: the entries the
//! phone's long press offers (`actions.hold`), sending the same events, and
//! where the host's own menu stands instead.

use serde_json::{Value, json};
use stencil_math::Vec2;
use tern_surface::TurnAt;

use crate::support::Pane;

/// The entries omp lists for a turn.
fn hold(copy: &str) -> Value {
	json!({"hold": [
		{"id": copy, "label": "Copy", "icon": "copy"},
		{"id": "retry-turn", "label": "Retry turn", "icon": "refresh"},
		{"id": "rewind-turn", "label": "Rewind to here…", "icon": "rewind"},
		{"id": "fork-turn", "label": "Fork from here", "icon": "branch", "detail": "New session"},
	]})
}

/// A chat of one prompt (`ask`) and its reply (`answer`), then a notice.
fn chat(phone: bool) -> Pane {
	let mut pane = Pane::new();
	pane.phone = phone;
	if phone {
		let root = pane.app.ui.root();
		pane.app.ui.add_class(root, "tn-phone");
	}
	pane.main(&[
		json!({"id": "ask", "k": "card",
			"p": {"role": "omp.user", "tone": "user", "actions": hold("copy-message")},
			"c": [{"id": "ask.md", "k": "md", "p": {"text": "Why?"}}]}),
		json!({"id": "answer", "k": "col",
		"p": {"role": "omp.assistant", "actions": hold("copy-answer")},
		"c": [
			{"id": "answer.md", "k": "md", "p": {"text": "Because the lockfile is stale."}},
			{"id": "answer.link", "k": "md", "p": {"text": "[the docs](https://stencil.so)"}},
			{"id": "answer.code", "k": "md", "p": {"text": "```sh\ncargo update\n```"}},
		]}),
		json!({"id": "note", "k": "text", "p": {"text": "Compacted"}}),
	]);
	pane
}

impl Pane {
	/// A point on node `id`'s first words.
	fn words(&mut self, id: &str) -> Vec2 {
		let el = self.el(id).expect("drawn");
		let r = self.app.ui.rect(el).raw();
		Vec2::new(r.x + 12.0, r.center().y)
	}

	/// The turn a right click at `at` is on.
	fn turn_at(&self, at: Vec2) -> Option<TurnAt> {
		let surface = self.screen.surfaces().live().expect("a surface");
		self.view.turn_at(&self.app.ui, surface, at)
	}
}

/// The events choosing "Fork from here" sends from the phone's menu over
/// node `md`.
fn forked_on_the_phone(md: &str) -> Vec<Value> {
	let mut pane = chat(true);
	let at = pane.words(md);
	pane.hold_at(at);
	pane.lift(at);
	pane.sync();
	pane.pass(600.0);
	pane.events();
	let rows = pane.app.ui.query_all(".sf-hold-row").expect("selector");
	let fork = rows
		.into_iter()
		.find(|&r| pane.app.ui.text_content(r).contains("Fork from here"))
		.expect("the phone's row");
	let at = pane.middle(fork);
	pane.tap_at(at);
	pane.sync();
	pane.events()
}

#[test]
fn forking_from_a_right_click_sends_what_the_phone_sends() {
	for (md, turn, copy) in
		[("ask.md", "ask", "copy-message"), ("answer.md", "answer", "copy-answer")]
	{
		let mut pane = chat(false);
		let at = pane.words(md);
		let found = pane.turn_at(at).expect("the turn's entries");
		assert_eq!(found.node, turn);
		let acts: Vec<&str> = found.items.iter().map(|i| i.act.as_str()).collect();
		assert_eq!(acts, [copy, "retry-turn", "rewind-turn", "fork-turn"]);
		pane.events();
		pane.view.menu_chosen(&found.node, None, "fork-turn");
		pane.sync();
		let sent = pane.events();
		assert_eq!(sent, [json!({"ev": "action", "id": turn, "act": "fork-turn", "sf": "s1"})]);
		assert_eq!(sent, forked_on_the_phone(md));
	}
}

#[test]
fn the_hosts_menu_stands_beside_a_prompt_and_off_the_turns() {
	let mut pane = chat(false);
	let card = pane.el("ask").expect("drawn");
	let body = pane.child(card, "sf-card-body");
	let (row, bubble) = (pane.app.ui.rect(card).raw(), pane.app.ui.rect(body).raw());
	assert!(bubble.x > row.x + 20.0, "room beside the bubble: {row:?} {bubble:?}");
	assert_eq!(pane.turn_at(Vec2::new(row.x + 4.0, bubble.center().y)), None);
	let note = pane.words("note");
	assert_eq!(pane.turn_at(note), None);
}

#[test]
fn a_link_a_code_block_and_selected_text_keep_their_menu() {
	let mut pane = chat(false);
	let link = pane.words("answer.link");
	assert_eq!(pane.turn_at(link), None, "a link");
	let code = pane.app.ui.query_all(".code pre").expect("selector")[0];
	let code = pane.middle(code);
	assert_eq!(pane.turn_at(code), None, "a code block");

	let words = pane.words("answer.md");
	pane.press(words, 2);
	pane.release(words);
	assert!(!stencil_ui::input::selection_text(&pane.app.ui).is_empty());
	assert_eq!(pane.turn_at(words), None, "the selected word");
	let ask = pane.words("ask.md");
	assert!(pane.turn_at(ask).is_some(), "a selection elsewhere leaves the message its own");
}
