//! The `doc` kind: edits reaching the program after the pause, the echo of
//! its own change keeping the caret, a comment on a selection, orphaned
//! comments and `jump`.

use std::fmt::Write;

use serde_json::{Value, json};
use stencil_math::Vec2;
use stencil_ui::{EditCommand, InputEvent, Key, Modifiers, NodeId, Tag};
use tern_surface::Output;

use crate::support::Pane;

/// Shows doc `d` with `props` alone in `main`.
fn show(pane: &mut Pane, props: Value) {
	let doc = json!({"id": "d", "k": "doc", "p": props});
	pane.frame(json!([["add", "main", "s1", null, {"id": "main", "k": "col", "c": [doc]}]]));
	pane.sync();
}

/// The events queued since the last take.
fn events(pane: &mut Pane) -> Vec<Value> {
	pane
		.view
		.take()
		.into_iter()
		.filter_map(|out| match out {
			Output::Event(ev) => Some(ev),
			_ => None,
		})
		.collect()
}

/// The events named `name` among `evs`.
fn named<'a>(evs: &'a [Value], name: &str) -> Vec<&'a Value> {
	evs.iter().filter(|e| e["ev"] == name).collect()
}

/// Every element under `root` (itself included) that `pred` picks, in tree
/// order.
fn find(pane: &Pane, root: NodeId, pred: impl Fn(NodeId) -> bool) -> Vec<NodeId> {
	let ui = &pane.app.ui;
	let mut out = Vec::new();
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if pred(n) {
			out.push(n);
		}
		stack.extend(ui.children(n).iter().rev());
	}
	out
}

/// Doc `d`'s first element with class `class`.
fn part(pane: &Pane, class: &str) -> NodeId {
	let el = pane.el("d").expect("doc drawn");
	find(pane, el, |n| pane.app.ui.has_class(n, class))[0]
}

/// A point on the first line of the text, near its start.
fn text_start(pane: &mut Pane) -> Vec2 {
	let text = part(pane, "sf-doc-text");
	let r = pane.app.ui.rect(text).raw();
	r.origin() + Vec2::new(2.0, 6.0)
}

/// Double-clicks at `at`.
fn dblclick(pane: &mut Pane, at: Vec2) {
	pane.press(at, 1);
	pane.release(at);
	pane.press(at, 2);
	pane.release(at);
}

/// Types `text` into whatever has focus.
fn type_text(pane: &mut Pane, text: &str) {
	pane.app.ui.handle_input(InputEvent::Text(text.to_owned()));
}

/// Sends editing command `cmd` to whatever has focus.
fn command(pane: &mut Pane, cmd: EditCommand) {
	pane.app.ui.handle_input(InputEvent::Command(cmd));
}

/// Presses `key` with no modifiers.
fn key(pane: &mut Pane, key: Key) {
	pane.app.ui.handle_input(InputEvent::KeyDown {
		key,
		mods: Modifiers::default(),
		repeat: false,
		physical: Default::default(),
	});
}

/// Lets `ms` of document time pass, running the timers due.
fn advance(pane: &mut Pane, ms: f64) {
	pane.now += ms;
	pane.app.ui.update(pane.now);
	pane.app.ui.run_callbacks();
}

/// Double-clicks into the text to edit it, checking the `editing` event.
fn start_editing(pane: &mut Pane) {
	let at = text_start(pane);
	dblclick(pane, at);
	let evs = events(pane);
	let editing = named(&evs, "editing");
	assert_eq!(editing.len(), 1, "{evs:?}");
	assert_eq!(editing[0]["on"], true);
	assert_eq!(editing[0]["id"], "d");
	assert!(pane.app.ui.has_class(pane.el("d").expect("doc"), "editing"));
}

#[test]
fn an_edit_sends_one_change_after_typing_pauses() {
	let mut pane = Pane::new();
	show(&mut pane, json!({"text": "Hello world", "edit": true}));
	start_editing(&mut pane);
	type_text(&mut pane, "X");
	advance(&mut pane, 200.0);
	type_text(&mut pane, "Y");
	advance(&mut pane, 200.0);
	assert!(named(&events(&mut pane), "change").is_empty(), "typing has not paused yet");
	advance(&mut pane, 150.0);
	let evs = events(&mut pane);
	let changes = named(&evs, "change");
	assert_eq!(changes.len(), 1, "{evs:?}");
	let text = changes[0]["text"].as_str().expect("text");
	assert_eq!(text.len(), "Hello world".len() + 2, "{text}");
	assert!(text.contains("XY"), "{text}");
	assert_eq!(changes[0]["id"], "d");
	// Nothing more to send.
	advance(&mut pane, 1000.0);
	assert!(named(&events(&mut pane), "change").is_empty());
}

#[test]
fn a_double_click_edits_without_selecting_a_word() {
	let mut pane = Pane::new();
	show(&mut pane, json!({"text": "Hello world", "edit": true}));
	let at = text_start(&mut pane);
	pane.press(at, 1);
	pane.release(at);
	pane.press(at, 2);
	// What a copy on select would take as the second press lifts.
	assert_eq!(stencil_ui::input::selection_text(&pane.app.ui), "");
	pane.release(at);
	let evs = events(&mut pane);
	assert_eq!(named(&evs, "editing").len(), 1, "{evs:?}");
}

#[test]
fn a_mermaid_fence_draws_its_diagram_and_its_source_while_editing() {
	let mut pane = Pane::new();
	let text = "Flow\n\n```mermaid\ngraph LR\n  A --> B\n```\n";
	show(&mut pane, json!({"text": text, "edit": true}));
	let figures = |pane: &Pane| {
		let el = pane.el("d").expect("doc");
		find(pane, el, |n| pane.app.ui.has_class(n, "mfig")).len()
	};
	assert_eq!(figures(&pane), 1, "reading draws the diagram");
	start_editing(&mut pane);
	assert_eq!(figures(&pane), 0, "editing shows the source");
	let text_el = part(&pane, "sf-doc-text");
	let code = find(&pane, text_el, |n| pane.app.ui.node(n).tag() == Some(Tag::Pre));
	assert_eq!(code.len(), 1);
	key(&mut pane, Key::Escape);
	assert_eq!(figures(&pane), 1, "the diagram is back once editing ends");
}

#[test]
fn escape_ends_editing_and_sends_the_edits_at_once() {
	let mut pane = Pane::new();
	show(&mut pane, json!({"text": "Hello world", "edit": true}));
	start_editing(&mut pane);
	type_text(&mut pane, "Z");
	key(&mut pane, Key::Escape);
	let evs = events(&mut pane);
	assert_eq!(named(&evs, "change").len(), 1, "{evs:?}");
	let editing = named(&evs, "editing");
	assert_eq!(editing.len(), 1, "{evs:?}");
	assert_eq!(editing[0]["on"], false);
	assert!(!pane.app.ui.has_class(pane.el("d").expect("doc"), "editing"));
}

#[test]
fn the_echo_of_a_change_keeps_the_caret() {
	let mut pane = Pane::new();
	show(&mut pane, json!({"text": "Hello world", "edit": true}));
	start_editing(&mut pane);
	type_text(&mut pane, "X");
	advance(&mut pane, 400.0);
	let evs = events(&mut pane);
	let sent = named(&evs, "change")[0]["text"]
		.as_str()
		.expect("text")
		.to_owned();
	// The program takes the change and sends it back as the doc's text.
	pane.frame(json!([["set", "d", {"text": sent, "edit": true}]]));
	pane.sync();
	type_text(&mut pane, "Y");
	advance(&mut pane, 400.0);
	let evs = events(&mut pane);
	let changes = named(&evs, "change");
	assert_eq!(changes.len(), 1, "{evs:?}");
	let text = changes[0]["text"].as_str().expect("text");
	assert!(text.contains("XY"), "the caret stayed after X: {text}");
}

#[test]
fn a_comment_carries_its_quote_and_utf16_offset() {
	let mut pane = Pane::new();
	let text = "é😀 intro\n\nPick the cache layer.";
	show(&mut pane, json!({"text": text, "edit": true, "comment": true}));
	start_editing(&mut pane);
	command(&mut pane, EditCommand::MoveDocEnd { extend: false });
	for _ in 0.."layer.".len() {
		command(&mut pane, EditCommand::MoveLeft { extend: true });
	}
	advance(&mut pane, 400.0);
	pane.sync();
	let bubble = part(&pane, "sf-doc-bubble");
	assert!(pane.app.ui.has_class(bubble, "on"), "a still selection offers the bubble");
	let button = part(&pane, "sf-doc-bubble-comment");
	pane.click(button);
	pane.sync();
	let card = part(&pane, "sf-doc-card");
	assert!(pane.app.ui.has_class(card, "draft"));
	let field = find(&pane, card, |n| pane.app.ui.node(n).tag() == Some(Tag::Textarea))[0];
	assert_eq!(pane.app.ui.focused(), Some(field), "the draft's field takes the keys");
	type_text(&mut pane, "Measure first");
	key(&mut pane, Key::Enter);
	let evs = events(&mut pane);
	let comments = named(&evs, "comment");
	assert_eq!(comments.len(), 1, "{evs:?}");
	let c = comments[0];
	assert_eq!(c["quote"], "layer.");
	// é is one UTF-16 unit, 😀 two.
	assert_eq!(c["at"], 26);
	assert_eq!(c["note"], "Measure first");
	assert_eq!(c["id"], "d");
	// The program holds it: the draft becomes that comment.
	let comments = json!([{"id": "c1", "quote": "layer.", "at": 26, "note": "Measure first"}]);
	pane.frame(
		json!([["set", "d", {"text": text, "edit": true, "comment": true, "comments": comments}]]),
	);
	pane.sync();
	let el = pane.el("d").expect("doc");
	let cards = find(&pane, el, |n| pane.app.ui.has_class(n, "sf-doc-card"));
	assert_eq!(cards.len(), 1);
	assert!(!pane.app.ui.has_class(cards[0], "draft"));
}

#[test]
fn a_comment_whose_quote_is_gone_is_orphaned() {
	let mut pane = Pane::new();
	let comments = json!([
		{"id": "gone", "quote": "removed words", "at": 3, "note": "Still relevant?"},
		{"id": "here", "quote": "world", "at": 6, "note": "Which one?"},
	]);
	show(&mut pane, json!({"text": "Hello world", "comment": true, "comments": comments}));
	pane.sync();
	let el = pane.el("d").expect("doc");
	let ui = &pane.app.ui;
	assert!(ui.has_class(el, "margin"));
	let gone = pane.el("gone").expect("orphan card");
	let here = pane.el("here").expect("anchored card");
	assert!(ui.has_class(gone, "orphan"));
	assert!(!ui.has_class(here, "orphan"));
	let tints = find(&pane, el, |n| pane.app.ui.has_class(n, "sf-doc-hl"));
	assert_eq!(tints.len(), 1, "only the anchored comment tints its quote");
	// Orphans come first in the margin.
	assert!(pane.app.ui.rect(gone).raw().y < pane.app.ui.rect(here).raw().y);
}

/// A program that moves its doc mounts it anew with the jump it made last
/// (omp's plan review, once a comment hides its Contents): the doc stays at
/// its top instead of scrolling back to that heading, and a later jump
/// still scrolls.
#[test]
fn a_doc_mounted_with_a_jump_does_not_replay_it() {
	let mut pane = Pane::new();
	let mut text = String::new();
	for h in 0..4 {
		writeln!(text, "## Part {h}\n").unwrap();
		for p in 0..4 {
			writeln!(text, "Paragraph {p} of part {h} says enough to take a line.\n").unwrap();
		}
	}
	show(&mut pane, json!({"text": text, "max": {"h": "8lines"}, "jump": {"heading": 2, "n": 3}}));
	let scroll = part(&pane, "sf-doc-scroll");
	assert!(pane.app.ui.max_scroll(scroll)[1] > 0.0, "the doc has scrollable content");
	assert_eq!(pane.app.ui.node(scroll).scroll[1], 0.0, "the old jump is not replayed");
	pane.frame(
		json!([["set", "d", {"text": text, "max": {"h": "8lines"}, "jump": {"heading": 1, "n": 4}}]]),
	);
	pane.sync();
	assert!(pane.app.ui.node(scroll).scroll[1] > 0.0, "a new jump scrolls");
}

#[test]
fn jump_scrolls_the_heading_to_the_top() {
	let mut pane = Pane::new();
	let mut text = String::new();
	for h in 0..4 {
		writeln!(text, "## Part {h}\n").unwrap();
		for p in 0..4 {
			writeln!(text, "Paragraph {p} of part {h} says enough to take a line.\n").unwrap();
		}
	}
	show(&mut pane, json!({"text": text, "max": {"h": "8lines"}}));
	let scroll = part(&pane, "sf-doc-scroll");
	assert_eq!(pane.app.ui.node(scroll).scroll[1], 0.0);
	assert!(pane.app.ui.max_scroll(scroll)[1] > 0.0, "the doc has scrollable content");
	pane.frame(
		json!([["set", "d", {"text": text, "max": {"h": "8lines"}, "jump": {"heading": 2, "n": 1}}]]),
	);
	pane.sync();
	let text_el = part(&pane, "sf-doc-text");
	let heads = find(&pane, text_el, |n| pane.app.ui.node(n).tag() == Some(Tag::H2));
	assert_eq!(heads.len(), 4);
	let head = pane.app.ui.rect(heads[2]).raw();
	let view = pane.app.ui.rect(scroll).raw();
	assert!(pane.app.ui.node(scroll).scroll[1] > 0.0, "the doc scrolled");
	assert!((head.y - view.y).abs() < 1.0, "heading at {} vs top {}", head.y, view.y);
}
