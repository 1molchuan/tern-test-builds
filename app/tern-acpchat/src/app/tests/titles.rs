//! The session's name, asked of the agent: when it is asked, in what
//! session, what of the answer the session takes, and where it is kept.

use super::*;
use crate::app::{errand::What, titles::EVERY};

/// An agent that deletes and names sessions and takes instructions for one.
fn able() -> Value {
	json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {
		"delete": {}, "title": {}, "systemPrompt": {"mode": {"override": {}}},
	}}})
}

fn naming(init: Value) -> Chat {
	let mut chat = Chat::with(init);
	chat.app.launch.titles = true;
	chat
}

/// The user asks for `text` and the agent answers.
fn turn(chat: &mut Chat, text: &str) {
	chat.app.draft.composer.set(text, None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
	chat.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
}

/// The user runs the chat's command `text`.
fn run(chat: &mut Chat, text: &str) {
	chat.app.draft.composer.set(text, None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
}

/// How many sessions were opened to ask in.
fn asked(chat: &Chat) -> usize {
	chat
		.app
		.requests
		.ids(|p| matches!(p, Pending::ErrandNew(What::Title)))
		.len()
}

/// The messages sent with `method`, once `count` of them went out.
fn sent_as(chat: &Chat, method: &str, count: usize) -> Vec<Value> {
	let of = |sent: &[Value]| {
		let hits = sent.iter().filter(|m| m["method"] == method);
		hits.cloned().collect::<Vec<_>>()
	};
	of(&chat.wire_until(|sent| of(sent).len() >= count))
}

/// The session to ask in opens as `t`, offering a big and a small model
/// and a mode that changes nothing.
fn open(chat: &mut Chat, t: &str) {
	let result = json!({
		"sessionId": t,
		"modes": {"currentModeId": "default", "availableModes": [
			{"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"},
		]},
		"configOptions": [{
			"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "big",
			"options": [{"value": "big", "name": "Big"}, {"value": "big-mini", "name": "Big mini"}],
		}],
	});
	chat.reply(|p| matches!(p, Pending::ErrandNew(What::Title)), Ok(result));
}

/// The session asked in takes its settings, then says `answer`.
fn answer(chat: &mut Chat, t: &str, steps: usize, answer: &str) {
	for _ in 0..steps {
		chat.reply(|p| matches!(p, Pending::ErrandStep { .. }), Ok(json!({})));
	}
	chat.stream_in(t, answer);
	chat.reply(
		|p| matches!(p, Pending::ErrandPrompt(What::Title)),
		Ok(json!({"stopReason": "end_turn"})),
	);
}

fn title(chat: &Chat) -> Option<&str> {
	chat.app.transcript.session.title.as_deref()
}

#[test]
fn a_session_without_a_name_is_named_by_the_agents_small_model_in_a_session_of_its_own() {
	let mut chat = naming(able());
	turn(&mut chat, "fix the build of the docs");
	assert_eq!(title(&chat), Some("fix the build of the docs"), "its first prompt stands in");
	let new = &sent_as(&chat, "session/new", 1)[0]["params"];
	assert_eq!(new["systemPrompt"]["mode"], "override", "{new}");
	open(&mut chat, "t1");
	// Its cheapest model, a mode that changes nothing, then the question.
	let set = &sent_as(&chat, "session/set_config_option", 1)[0]["params"];
	assert_eq!((&set["sessionId"], &set["value"]), (&json!("t1"), &json!("big-mini")));
	chat.reply(|p| matches!(p, Pending::ErrandStep { .. }), Ok(json!({})));
	let mode = &sent_as(&chat, "session/set_mode", 1)[0]["params"];
	assert_eq!((&mode["sessionId"], &mode["modeId"]), (&json!("t1"), &json!("plan")));
	chat.reply(|p| matches!(p, Pending::ErrandStep { .. }), Ok(json!({})));
	let question = &sent_as(&chat, "session/prompt", 2)[1]["params"];
	let text = question["prompt"][0]["text"].as_str().expect("text");
	assert_eq!(question["sessionId"], "t1");
	assert!(text.ends_with("- fix the build of the docs\n") && !text.contains("KEEP"), "{text}");

	// What it says is the name, and no part of the conversation; it may not act.
	assert!(chat.app.is_side(&acp::SessionId::new("t1")));
	answer(&mut chat, "t1", 0, "\"Docs build fix\"");
	assert_eq!(title(&chat), Some("Docs build fix"));
	assert!(!chat.says("Docs build fix"));
	// The agent keeps the name, and the session asked in goes.
	let stored = &sent_as(&chat, "session/set_title", 1)[0]["params"];
	assert_eq!((&stored["sessionId"], &stored["title"]), (&json!("s1"), &json!("Docs build fix")));
	assert_eq!(sent_as(&chat, "session/delete", 1)[0]["params"]["sessionId"], "t1");
	chat.reply(|p| matches!(p, Pending::ErrandDelete(_)), Ok(json!({})));
	assert!(chat.app.left().is_empty(), "nothing to keep out of the lists");
	// The name the agent gives the session asked in is nobody's.
	chat.update_in("t1", json!({"sessionUpdate": "session_info_update", "title": "Naming a chat"}));
	assert_eq!(title(&chat), Some("Docs build fix"));
	// Named, it isn't asked about after each turn.
	turn(&mut chat, "and the tests");
	assert_eq!(asked(&chat), 0);
}

#[test]
fn a_named_session_is_asked_about_as_the_conversation_moves_on_and_keeps_a_name_that_fits() {
	// An agent that neither deletes nor names: Tern keeps the name.
	let mut chat = naming(json!({"protocolVersion": 1}));
	chat
		.app
		.draft
		.composer
		.set("fix the build of the docs", None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
	chat.update_in("s1", json!({"sessionUpdate": "session_info_update", "title": "Docs build"}));
	chat.answer(Some("fix the build of the docs"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(asked(&chat), 0, "the agent named it");
	for n in 2..EVERY {
		turn(&mut chat, &format!("request {n}"));
		assert_eq!(asked(&chat), 0, "after {n} prompts");
	}
	turn(&mut chat, "now write the release notes");
	assert_eq!(asked(&chat), 1);
	assert!(sent_as(&chat, "session/new", 1)[0]["params"]["systemPrompt"].is_null());
	open(&mut chat, "t1");
	answer(&mut chat, "t1", 2, "KEEP");
	assert_eq!(title(&chat), Some("Docs build"));
	let text = sent_as(&chat, "session/prompt", EVERY + 1)[EVERY]["params"]["prompt"][0]["text"]
		.as_str()
		.expect("text")
		.to_owned();
	assert!(text.contains("Its title is now: Docs build\n"), "{text}");
	assert!(text.ends_with("- now write the release notes\n"), "{text}");
	assert_eq!(chat.app.left().len(), 1, "kept out of the lists, as the agent keeps it");

	// Asked about again only after as many prompts more.
	for n in 1..EVERY {
		turn(&mut chat, &format!("notes {n}"));
		assert_eq!(asked(&chat), 0);
	}
	turn(&mut chat, "publish them");
	open(&mut chat, "t2");
	answer(&mut chat, "t2", 2, "Release notes");
	assert_eq!(title(&chat), Some("Release notes"));
	let s1 = acp::SessionId::new("s1");
	assert_eq!(chat.app.name_here(&s1).as_deref(), Some("Release notes"), "where the list reads it");
	let stored = |m: &Value| m["method"] == "session/set_title";
	assert!(!chat.wire(1).iter().any(stored), "an agent that keeps no names is told none");
}

#[test]
fn a_session_the_user_named_keeps_its_name_until_they_ask_for_another() {
	let mut chat = naming(json!({"protocolVersion": 1}));
	turn(&mut chat, "fix the build of the docs");
	open(&mut chat, "t1");
	// The user names it while the agent is asked: theirs stands.
	run(&mut chat, "/rename My own name");
	answer(&mut chat, "t1", 2, "Docs build fix");
	assert_eq!(title(&chat), Some("My own name"));
	for n in 0..EVERY {
		turn(&mut chat, &format!("request {n}"));
	}
	assert_eq!(asked(&chat), 0, "not asked about");

	// `/rename` alone hands it back to the agent, whatever the setting.
	chat.app.launch.titles = false;
	run(&mut chat, "/rename");
	assert_eq!(asked(&chat), 1);
	open(&mut chat, "t2");
	answer(&mut chat, "t2", 2, "Docs build fix");
	assert_eq!(title(&chat), Some("Docs build fix"));
	assert!(!chat.app.named_by_user(&acp::SessionId::new("s1")));
}

#[test]
fn a_question_the_agent_refuses_leaves_the_name_and_is_not_asked_again_at_once() {
	let mut chat = naming(able());
	turn(&mut chat, "fix the build of the docs");
	let refused = RpcError { code: -32603, message: "no".to_owned(), data: None };
	chat.reply(|p| matches!(p, Pending::ErrandNew(What::Title)), Err(refused.clone()));
	assert_eq!(title(&chat), Some("fix the build of the docs"));
	turn(&mut chat, "and the tests");
	assert_eq!(asked(&chat), 0, "not after every turn");

	// A model it can't be set to: the question isn't asked of a dearer one.
	for n in 2..EVERY {
		turn(&mut chat, &format!("request {n}"));
	}
	turn(&mut chat, "last");
	open(&mut chat, "t1");
	chat.reply(|p| matches!(p, Pending::ErrandStep { needed: true, .. }), Err(refused));
	assert_eq!(sent_as(&chat, "session/delete", 1)[0]["params"]["sessionId"], "t1");
	let asked_in_t1 =
		|m: &Value| m["method"] == "session/prompt" && m["params"]["sessionId"] == "t1";
	assert!(!chat.wire(1).iter().any(asked_in_t1));
	assert_eq!(title(&chat), Some("fix the build of the docs"));
}
