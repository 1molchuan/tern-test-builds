//! What the information panels, `/btw` and `/delete` send, and when.

use super::*;
use crate::{model::AsideState, overlay::Report};

#[test]
fn hub_opens_during_a_turn_and_shows_the_selected_subagent_in_place() {
	let mut chat = claude(false);
	chat.submit("review", Delivery::Interrupt);
	chat.submit("/hub", Delivery::FollowUp);
	assert!(chat.app.overlays.contains("tape"));
	assert!(chat.app.prompts.queue.is_empty());
	chat.tells(
		"s1",
		json!({
			"sessionUpdate": "tool_call", "toolCallId": "one", "status": "in_progress",
			"title": "Task", "kind": "think", "_meta": {"claudeCode": {"toolName": "Task"}},
			"rawInput": {"description": "Review", "prompt": "go", "subagent_type": "Explore"}
		}),
	);
	chat.tells(
		"s1",
		json!({
			"sessionUpdate": "tool_call", "toolCallId": "search", "status": "in_progress",
			"title": "Grep", "kind": "search", "rawInput": {"pattern": "parse"},
			"_meta": {"claudeCode": {"toolName": "Grep", "parentToolUseId": "one"}}
		}),
	);
	chat.app.feed_panels();
	let overlay = chat.app.overlays.nodes().pop().unwrap();
	let lane = &overlay.child_nodes()[0].child_nodes()[0];
	assert_eq!(lane.child_nodes()[0].props()["tool"], "grep");
	chat.act("layer.tape.tracks", "tray.thread", lane.props()["ref"].clone());
	assert_eq!(chat.app.screen.child.as_ref().unwrap().0, "one");
	assert!(!chat.app.overlays.contains("tape"));
	chat.app.key(&mut chat.ui, &chord("escape"));
	assert!(chat.app.screen.child.is_none());
}

#[test]
fn a_tray_of_hosted_chats_alone_can_open_and_close_the_work_tape() {
	let mut chat = Chat::agy();
	chat.act("dock", "fleet.tape", json!("on"));
	assert!(chat.app.overlays.contains("tape"));
	chat.act("layer.tape.tracks", "fleet.tape", json!("off"));
	assert!(!chat.app.overlays.modal());
}

/// Claude's adapter, able to fork and delete.
fn claude(delete: bool) -> Chat {
	let mut session = json!({"fork": {}, "close": {}, "list": {}});
	if delete {
		session["delete"] = json!({});
	}
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "claude-agent-acp", "version": "0.118.1"},
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": session},
	}));
	chat.app.launch.agent.id = "claude".to_owned();
	chat.tells(
		"s1",
		json!({
			"sessionUpdate": "available_commands_update",
			"availableCommands": [{"name": "context", "description": "Context"}],
		}),
	);
	chat
}

impl Chat {
	fn tells(&mut self, session: &str, update: Value) {
		let update = serde_json::from_value(update).expect("an update");
		let note = acp::SessionNotification::new(acp::SessionId::new(session.to_owned()), update);
		self.app.event(&mut self.ui, Event::Update(note));
	}

	fn says_as(&mut self, session: &str, id: &str, text: &str) {
		self.tells(
			session,
			json!({
				"sessionUpdate": "agent_message_chunk", "messageId": id,
				"content": {"type": "text", "text": text},
			}),
		);
	}

	/// One finished turn.
	fn talk(&mut self) {
		self.submit("hello", Delivery::Interrupt);
		self.says_as("s1", "m1", "hi");
		self.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
	}

	/// The newest side question's state and answer.
	fn note(&self) -> (AsideState, String, bool) {
		self
			.app
			.transcript
			.items()
			.iter()
			.rev()
			.find_map(|item| match &item.entry {
				Entry::Aside(a) => Some((a.state.clone(), a.answer.clone(), a.left.is_some())),
				_ => None,
			})
			.expect("a note")
	}
}

const CONTEXT: &str = "**Tokens:** 15.5k / 800k (2%)\n\n| Category | Tokens | Percentage \
                       |\n|---|---|---|\n| System prompt | 3.2k | 0.4% |\n| Autocompact buffer | \
                       33k | 4.1% |\n";

#[test]
fn only_the_button_asks_for_the_context_and_the_answer_stays_out_of_the_chat() {
	let mut chat = claude(true);
	// Before the first message `/context` would name the session.
	chat.submit("/context", Delivery::Interrupt);
	chat.app.ask_report(Report::Context);
	chat.talk();
	chat.submit("/context", Delivery::Interrupt);
	assert_eq!(chat.prompted(1), ["hello"], "opening the panel sends nothing");

	chat.app.ask_report(Report::Context);
	assert_eq!(chat.prompted(2), ["hello", "/context"]);
	chat.submit("next", Delivery::Interrupt);
	assert_eq!(texts(&chat.app.prompts.queue), ["next"], "a prompt waits for the reading");
	chat.says_as("s1", "a", CONTEXT);
	chat.says_as("s1", "b", CONTEXT);
	chat.reply(|p| matches!(p, Pending::Report), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(
		chat.app.transcript.session.compacts,
		Some(crate::transcript::Compacts::Buffer(33_000))
	);
	assert!(!chat.says("Category"));
	assert_eq!(chat.prompted(3), ["hello", "/context", "next"]);
}

#[test]
fn a_typed_double_slash_reaches_the_agents_own_command_and_shows_its_answer_once() {
	let mut chat = claude(true);
	chat.submit("//context", Delivery::Interrupt);
	assert_eq!(chat.prompted(1), ["/context"]);
	chat.says_as("s1", "a", CONTEXT);
	chat.says_as("s1", "b", CONTEXT);
	let shown = chat
		.app
		.transcript
		.last_assistant_text()
		.expect("an answer");
	assert_eq!(shown.matches("Category").count(), 1);
}

#[test]
fn a_side_question_is_asked_read_only_in_a_copy_that_is_deleted() {
	let mut chat = claude(true);
	chat.talk();
	chat.submit("/btw why?", Delivery::Interrupt);
	chat.reply(
		|p| matches!(p, Pending::Side(_)),
		Ok(json!({
			"sessionId": "copy",
			"modes": {"currentModeId": "bypassPermissions", "availableModes": [
				{"id": "bypassPermissions", "name": "Bypass"}, {"id": "plan", "name": "Plan"}]},
		})),
	);
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/set_mode"));
	assert_eq!(
		sent.last().expect("a message")["params"],
		json!({"sessionId": "copy", "modeId": "plan"})
	);
	assert_eq!(chat.prompted(1), ["hello"], "nothing is asked before it is read-only");
	chat.reply(|p| matches!(p, Pending::SideMode(_)), Ok(json!({})));
	let sent = chat.wire_until(|sent| sent.last().is_some_and(|m| m["method"] == "session/prompt"));
	let prompt = &sent.last().expect("a message")["params"];
	assert_eq!(prompt["sessionId"], "copy");
	let asked = prompt["prompt"].as_array().expect("blocks").last();
	assert_eq!(asked.expect("the question")["text"], "why?");

	// The conversation goes on meanwhile, and the copy may not act.
	chat.submit("go on", Delivery::Interrupt);
	let request = serde_json::from_value(json!({
		"sessionId": "copy", "toolCall": {"toolCallId": "t"},
		"options": [{"optionId": "yes", "name": "Yes", "kind": "allow_once"},
			{"optionId": "no", "name": "No", "kind": "reject_once"}],
	}))
	.expect("a permission request");
	chat
		.app
		.event(&mut chat.ui, Event::Permission { id: json!(7), request });
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["id"] == 7 && m["result"].is_object()));
	let refused = sent
		.iter()
		.find(|m| m["id"] == 7 && m["result"].is_object());
	assert_eq!(refused.expect("an answer")["result"]["outcome"]["optionId"], "no");

	chat.says_as("copy", "x", "because");
	chat.reply(|p| matches!(p, Pending::SidePrompt(_)), Ok(json!({"stopReason": "end_turn"})));
	assert!(!chat.says("because"), "the answer isn't part of the conversation");
	assert!(chat.app.left().contains("copy"), "kept out of the lists until it is gone");
	chat.reply(|p| matches!(p, Pending::SideDelete(_)), Ok(json!({})));
	assert_eq!(chat.note(), (AsideState::Done, "because".to_owned(), false));
	assert!(chat.app.left().is_empty());
	assert!(chat.app.prompts.turn.is_some(), "the chat's own turn still runs");
}

#[test]
fn a_copy_the_agent_keeps_is_left_out_of_the_lists_and_said() {
	let mut chat = claude(false);
	chat.talk();
	chat.submit("/btw why?", Delivery::Interrupt);
	chat.reply(|p| matches!(p, Pending::Side(_)), Ok(json!({"sessionId": "copy"})));
	chat.says_as("copy", "x", "because");
	chat.reply(|p| matches!(p, Pending::SidePrompt(_)), Ok(json!({"stopReason": "end_turn"})));
	let (state, _, left) = chat.note();
	assert_eq!((state, left), (AsideState::Done, true));
	// `--continue` must not reopen it.
	chat.app.list(None, Pending::Newest);
	chat.reply(
		|p| matches!(p, Pending::Newest),
		Ok(json!({"sessions": [
			{"sessionId": "copy", "cwd": "/w", "updatedAt": "2026-12-26T02:00:00Z"},
			{"sessionId": "mine", "cwd": "/w", "updatedAt": "2026-12-26T01:00:00Z"},
		]})),
	);
	assert!(
		chat
			.app
			.requests
			.in_flight(|p| matches!(p, Pending::Load(id) if &*id.0 == "mine"))
	);
}

#[test]
fn deleting_the_open_session_waits_for_the_new_one() {
	let deleted = |chat: &Chat| {
		chat
			.app
			.requests
			.in_flight(|p| matches!(p, Pending::Delete(id) if &*id.0 == "s1"))
	};
	let mut chat = claude(true);
	chat.talk();
	chat.app.delete_open();
	assert!(!deleted(&chat));
	let refused = RpcError::new(RpcError::INTERNAL, "no");
	chat.reply(|p| matches!(p, Pending::New(..)), Err(refused));
	// Without a new session nothing is deleted, nor by a later `/new`.
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert!(!deleted(&chat));

	let mut chat = claude(true);
	chat.talk();
	chat.app.delete_open();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert!(deleted(&chat));
}
