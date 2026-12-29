//! One node of a surface drawn on its own
//! ([`tern_surface::View::mount_excerpt`]).

use serde_json::{Value, json};
use stencil_ui::{InputEvent, Key, NodeId};
use tern_surface::{Asker, ExcerptAct, Output, View};

use crate::support::Pane;

/// A chat asking for a permission over its composer, seen by a view of the
/// question alone in place of the chat's own.
fn asked(body: Value) -> Pane {
	let mut p = Pane::new();
	p.frame(json!([
		["add", "main", "s1", null, {"id": "main", "k": "col", "c": [
			{"id": "said", "k": "text", "p": {"text": "what the chat said"}},
		]}],
		["add", "dock", "s1", null, {"id": "dock", "k": "col", "c": [
			{"id": "column", "k": "col", "c": [
				{"id": "dialog", "k": "col", "p": {"role": "omp.dock.dialog"}, "c": [body]},
				{"id": "composer", "k": "col", "p": {"role": "omp.editor"}, "c": [
					{"id": "composer.input", "k": "editor", "p": {"text": "a draft"}},
				]},
			]},
		]}],
	]));
	let host = p.app.ui.create(stencil_ui::Tag::Div);
	let body = p.app.ui.body();
	p.app.ui.append(body, host);
	let view = View::mount_excerpt(&mut p.app.ui, host);
	drop(std::mem::replace(&mut p.view, view).unmount(&mut p.app.ui));
	p.view.set_excerpt("dialog", &asker(0));
	p.sync();
	p
}

fn asker(others: usize) -> Asker {
	Asker {
		name: "Run tests".into(),
		agent: "Codex".into(),
		machine: Some("devbox".into()),
		others,
		open: true,
		..Asker::default()
	}
}

fn button(id: &str, act: &str, tone: Option<&str>) -> Value {
	json!({"id": id, "k": "row",
	"p": {"role": "omp.btn", "title": format!("{id}  enter"), "tone": tone, "actions": {"click": act}},
	"c": [
		{"id": format!("{id}.label"), "k": "text", "p": {"text": id}},
		{"id": format!("{id}.keys"), "k": "kbd", "p": {"keys": ["enter"]}},
	]})
}

fn sheet(field: Option<Value>, buttons: &[Value]) -> Value {
	let mut kids = vec![json!({"id": "q", "k": "text", "p": {"text": "Run this?"}})];
	kids.extend(field);
	kids.push(json!({"id": "actions", "k": "row", "p": {"role": "omp.actions"}, "c": buttons}));
	json!({"id": "sheet", "k": "col", "p": {"role": "omp.overlay.permission"}, "c": kids})
}

fn shown(p: &Pane, sel: &str) -> Vec<NodeId> {
	p.app.ui.query_all(sel).expect("selector")
}

fn acts(p: &mut Pane) -> Vec<ExcerptAct> {
	let outs = p.view.take().into_iter();
	outs
		.filter_map(|out| match out {
			Output::Excerpt(act) => Some(act),
			_ => None,
		})
		.collect()
}

#[test]
fn only_the_question_shows_and_its_answer_goes_to_its_program() {
	let mut p =
		asked(sheet(None, &[button("deny", "no", None), button("allow", "yes", Some("accent"))]));
	assert!(p.el("sheet").is_some());
	assert!(p.el("said").is_none() && p.el("composer").is_none(), "the chat around it stays out");
	let head = shown(&p, ".sf-excerpt-head")[0];
	let text = p.app.ui.text_content(head);
	assert!(text.contains("Run tests") && text.contains("Codex · devbox"), "{text}");
	// The keys it names are its own chat's.
	let allow = p.el("allow").unwrap();
	assert!(p.app.ui.attr(allow, "title").is_none());
	assert!(p.app.ui.has_class(p.el("allow.keys").unwrap(), "sf-hidden"));
	p.click(allow);
	p.sync();
	let sent = p.events();
	assert_eq!(sent.len(), 1);
	assert_eq!(
		(&sent[0]["ev"], &sent[0]["id"], &sent[0]["act"]),
		(&json!("action"), &json!("allow"), &json!("yes"))
	);

	p.frame(json!([["del", "sheet"], ["add", "next", "dialog", null, {"id": "next", "k": "text", "p": {"text": "And this?"}}]]));
	p.sync();
	assert!(p.el("sheet").is_none() && p.el("next").is_some(), "it follows its program");
	p.frame(json!([["del", "dialog"]]));
	p.sync();
	assert!(shown(&p, ".sf-excerpt-head").is_empty());
}

#[test]
fn the_head_tells_who_else_waits_and_what_can_be_done() {
	let mut p = asked(sheet(None, &[button("allow", "yes", Some("accent"))]));
	assert!(shown(&p, ".sf-excerpt-next").is_empty());
	p.view.set_excerpt("dialog", &asker(2));
	p.sync();
	for (act, does) in
		[("next", ExcerptAct::Next), ("open", ExcerptAct::Open), ("later", ExcerptAct::Later)]
	{
		let el = shown(&p, &format!(".sf-excerpt-head [data-act='{act}']"))[0];
		p.click(el);
		assert_eq!(acts(&mut p), [does]);
	}
	// A sheet that puts itself aside needs no second way.
	p.frame(json!([["add", "hide", "actions", null, button("hide", "hide", None)]]));
	p.sync();
	assert!(shown(&p, ".sf-excerpt-head [data-act='later']").is_empty());
}

#[test]
fn a_field_takes_what_is_typed_without_its_chats_keys() {
	let field = json!({"id": "why", "k": "editor", "p": {"text": "", "variant": "field"}});
	let buttons = [button("back", "back", None), button("send", "send", Some("accent"))];
	let mut p = asked(sheet(Some(field), &buttons));
	let input = shown(&p, "textarea.sf-excerpt-text")[0];
	assert_ne!(p.app.ui.focused(), Some(input), "the chat it stands in keeps the keys");
	p.app.ui.focus(input);
	for (len, typed, text) in [(0, "不", "不"), (1, "要", "不要")] {
		p.app.ui.handle_input(InputEvent::Text(typed.to_owned()));
		p.sync();
		let sent = p.events();
		assert_eq!(sent.len(), 1, "{sent:?}");
		assert_eq!(sent[0]["ev"], "edit");
		assert_eq!(
			(&sent[0]["text"], &sent[0]["to"], &sent[0]["len"]),
			(&json!(text), &json!(len), &json!(len))
		);
	}
	// Its program's older frame does not take back what was typed since.
	p.frame(json!([["set", "why", {"text": "不"}]]));
	p.sync();
	assert_eq!(p.app.ui.input_value(input), "不要");
	p.frame(json!([["set", "why", {"text": "不要"}]]));
	p.sync();
	p.key(Key::Enter);
	p.sync();
	let sent = p.events();
	assert_eq!((&sent[0]["id"], &sent[0]["act"]), (&json!("send"), &json!("send")));
	// A text of the program's own shows.
	p.frame(json!([["set", "why", {"text": "cleared"}]]));
	p.sync();
	assert_eq!(p.app.ui.input_value(input), "cleared");
	p.key(Key::Escape);
	p.sync();
	assert!(p.view.take().contains(&Output::Compose), "the keys go back to the chat");
}
