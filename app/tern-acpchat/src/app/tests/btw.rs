//! Side questions (`/btw`) amid what else the chat does: their settings, their
//! copies' requests and updates, and stopping them.

use super::*;
use crate::model::{Aside, AsideState};

/// `initialize`'s answer from an Antigravity that forks sessions.
fn init() -> Value {
	json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.4"},
		"agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true},
			"sessionCapabilities": {"fork": {}, "close": {}, "list": {}}},
	})
}

/// Select options at these values.
fn config(values: &[(&str, &str)]) -> Value {
	values
		.iter()
		.map(|(id, value)| {
			json!({"id": id, "name": id, "type": "select", "currentValue": value,
				"options": [{"value": value, "name": value}]})
		})
		.collect()
}

impl Chat {
	/// The side questions' notes.
	fn asides(&self) -> Vec<&Aside> {
		self
			.app
			.transcript
			.items()
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::Aside(aside) => Some(aside),
				_ => None,
			})
			.collect()
	}

	/// The agent makes the copy a side question is to be asked in.
	fn copied(&mut self, copy: Value) {
		self.reply(|p| matches!(p, Pending::Side(_)), Ok(copy));
	}

	/// Asks `/btw question` and has the agent copy the session as `copy`.
	fn ask_aside(&mut self, question: &str, copy: &str) {
		self.submit(&format!("/btw {question}"), Delivery::Interrupt);
		self.copied(json!({"sessionId": copy}));
	}

	/// The agent ends the answer to the side question.
	fn aside_ends(&mut self, reason: &str) {
		self.reply(|p| matches!(p, Pending::SidePrompt(_)), Ok(json!({"stopReason": reason})));
	}
}

#[test]
fn a_side_question_is_answered_in_its_note_while_the_turn_goes_on() {
	let mut chat = Chat::with(init());
	chat.submit("work", Delivery::Interrupt);
	chat.stream("working");
	chat.ask_aside("why?", "copy");

	let sent = chat.wire(3);
	assert_eq!(sent[1]["method"], "session/fork");
	assert_eq!(sent[1]["params"]["sessionId"], "s1");
	assert_eq!(sent[2]["method"], "session/prompt");
	assert_eq!(sent[2]["params"]["sessionId"], "copy");
	let prompt = sent[2]["params"]["prompt"].as_array().expect("blocks");
	assert_eq!(prompt.last().expect("the question")["text"], "why?");

	chat.stream_in("copy", "Let me look.");
	chat.update_in(
		"copy",
		json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Read a.rs",
			"kind": "read", "status": "in_progress"}),
	);
	assert_eq!(chat.asides()[0].call.as_ref().expect("a call").1, "Read a.rs");
	chat.update_in(
		"copy",
		json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed"}),
	);
	assert_eq!(chat.asides()[0].call, None);
	chat.stream_in("copy", "Because.");
	chat.update_in("copy", json!({"sessionUpdate": "session_info_update", "title": "Side"}));
	chat.stream(" still");

	// The answer ends the note alone: the turn runs on, and nothing of it
	// reached the chat.
	chat.aside_ends("end_turn");
	let aside = chat.asides()[0];
	assert_eq!(aside.answer, "Let me look.\n\nBecause.");
	assert_eq!(aside.state, AsideState::Done);
	assert_eq!(chat.running(), Some(false));
	assert!(chat.says("working still"));
	assert!(!chat.says("Because."));
	assert_eq!(chat.cards(), 1);
	assert_ne!(chat.app.transcript.session.title.as_deref(), Some("Side"));
	let sent = chat.wire(4);
	assert_eq!(sent[3]["method"], "session/close");
	assert_eq!(sent[3]["params"]["sessionId"], "copy");
	assert!(sent.iter().all(|m| m["method"] != "session/cancel"));

	// What the closed copy still sends goes nowhere.
	chat.stream_in("copy", "late");
	assert_eq!(chat.asides()[0].answer, "Let me look.\n\nBecause.");
	assert!(!chat.says("late"));
}

#[test]
fn a_side_question_the_agent_cant_take_stays_out_of_the_chat() {
	// An Antigravity from before it forked sessions.
	let mut chat = Chat::agy();
	chat.submit("/btw why?", Delivery::Interrupt);
	assert!(chat.asides().is_empty());
	assert!(chat.app.screen.hint.is_some(), "it says why");
	chat.submit("next", Delivery::Interrupt);
	assert_eq!(chat.prompted(1), ["next"], "only the next prompt went out");

	// It forks, but not this session.
	let mut chat = Chat::with(init());
	chat.submit("/btw why?", Delivery::Interrupt);
	let refusal = RpcError::new(-32603, "forking is not supported");
	chat.reply(|p| matches!(p, Pending::Side(_)), Err(refusal));
	let why = "forking is not supported".to_owned();
	assert_eq!(chat.asides()[0].state, AsideState::Failed(why));
	assert_eq!(chat.running(), None);

	// Without a question there is nothing to copy the session for.
	chat.submit("/btw", Delivery::Interrupt);
	assert_eq!(chat.asides().len(), 1);
	chat.submit("next", Delivery::Interrupt);
	assert_eq!(chat.sent(2), ["session/fork", "session/prompt"]);
}

#[test]
fn a_side_question_takes_the_drafts_pictures_and_the_earlier_messages_along() {
	let mut chat = Chat::with(init());
	chat.submit("first", Delivery::Interrupt);
	chat.stream("an answer");
	chat.answer(Some("first"), Ok(json!({"stopReason": "end_turn"})));
	// The chat went back, and the agent hasn't been told of it yet.
	let kept = chat.app.transcript.items().len();
	chat.app.transcript.start_session(kept);
	let picture = crate::composer::Attachment::new(vec![1, 2, 3], "image/png".to_owned());
	chat.app.draft.composer.restore("", vec![picture]);
	assert_eq!(chat.app.draft.composer.attachments().len(), 1);
	chat.ask_aside("why?", "copy");
	assert!(chat.app.draft.composer.attachments().is_empty());
	let sent = chat.wire(3);
	let prompt = sent[2]["params"]["prompt"].as_array().expect("blocks");
	let earlier = prompt[0]["text"].as_str().expect("the earlier messages");
	assert!(earlier.contains("an answer"), "{earlier}");
	assert!(prompt.iter().any(|block| block["type"] == "image"));
	assert!(chat.app.transcript.awaits_context(), "the chat's own session still needs them");
}

#[test]
fn the_copy_gets_the_sessions_settings_before_the_question() {
	let mut chat = Chat::with(init());
	let open = [("model", "orchestrator"), ("orchestrator_planner", "neon"), ("mode", "plan")];
	chat.app.transcript.session.config = serde_json::from_value(config(&open)).expect("options");
	chat.submit("/btw why?", Delivery::Interrupt);
	// The planner shows only once the model is the orchestrator.
	chat.copied(json!({"sessionId": "copy",
		"configOptions": config(&[("model", "neon"), ("mode", "plan")])}));
	let set = &chat.wire(2)[1]["params"];
	assert_eq!((&set["sessionId"], &set["configId"]), (&json!("copy"), &json!("model")));
	assert_eq!(set["value"], "orchestrator");
	let set =
		config(&[("model", "orchestrator"), ("orchestrator_planner", "carbon"), ("mode", "plan")]);
	let setting = |p: &Pending| matches!(p, Pending::SideSetting(_));
	chat.reply(setting, Ok(json!({"configOptions": set})));
	assert_eq!(chat.wire(3)[2]["params"]["configId"], "orchestrator_planner");
	// A value that doesn't take is set once, not forever.
	chat.reply(setting, Ok(json!({"configOptions": set})));
	assert_eq!(chat.wire(4)[3]["method"], "session/prompt");
}

/// Codex's `persistent` works until it is told to stop, which nobody tells a
/// side question's copy.
#[test]
fn a_side_question_never_runs_at_a_level_that_doesnt_end() {
	let levels = |current: &str| {
		json!([{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
			"currentValue": current, "options": [{"value": "low", "name": "Low"},
				{"value": "high", "name": "High"}, {"value": "persistent", "name": "Persistent"}]}])
	};
	for copy in ["low", "persistent"] {
		let mut chat = Chat::with(init());
		chat.app.transcript.session.config =
			serde_json::from_value(levels("persistent")).expect("options");
		chat.submit("/btw why?", Delivery::Interrupt);
		chat.copied(json!({"sessionId": "copy", "configOptions": levels(copy)}));
		assert_eq!(chat.wire(2)[1]["params"]["value"], "high");
	}
}

#[test]
fn stopping_a_side_question_leaves_the_turn_alone() {
	let mut chat = Chat::with(init());
	chat.submit("work", Delivery::Interrupt);
	chat.ask_aside("why?", "copy");
	chat.stream_in("copy", "Because");
	let id = chat.app.transcript.items().last().expect("the note").id;
	chat.act(&format!("main.e{id}.head.tools.btw-stop"), "btw-stop", Value::Null);
	chat.stream_in("copy", " of");
	assert_eq!(chat.asides()[0].state, AsideState::Stopped);
	assert_eq!(chat.asides()[0].answer, "Because");
	assert_eq!(chat.running(), Some(false));
	chat.aside_ends("cancelled");
	let sent = chat.wire(5);
	let stops: Vec<_> = sent[3..]
		.iter()
		.map(|m| (m["method"].as_str(), m["params"]["sessionId"].as_str()))
		.collect();
	assert_eq!(stops, [
		(Some("session/cancel"), Some("copy")),
		(Some("session/close"), Some("copy"))
	]);

	// Stopped before the copy was made: it closes unasked.
	chat.submit("/btw and?", Delivery::Interrupt);
	assert!(chat.app.stop_asides());
	chat.copied(json!({"sessionId": "copy2"}));
	let sent = chat.wire(7);
	assert_eq!(sent[6]["method"], "session/close");
	assert_eq!(sent[6]["params"]["sessionId"], "copy2");
	assert_eq!(chat.running(), Some(false));
}

#[test]
fn escape_and_ctrl_c_stop_a_side_question_before_anything_else() {
	for key in ["escape", "ctrl+c"] {
		let mut chat = Chat::with(init());
		chat.ask_aside("why?", "copy");
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Key(chord(key)));
		assert_eq!(chat.asides()[0].state, AsideState::Stopped, "{key}");
		assert!(chat.app.leave.armed.is_none(), "the next one arms the exit");
		assert!(chat.app.screen.walk.is_none());
	}
}

#[test]
fn what_a_side_question_asks_the_user_is_declined_without_a_sheet() {
	let mut chat = Chat::with(init());
	// Nor does a chat that allows all it is asked let a copy act.
	chat.app.launch.auto_approve = true;
	chat.ask_aside("why?", "copy");
	let request = |session: &str| {
		serde_json::from_value(json!({"sessionId": session,
			"toolCall": {"toolCallId": "c1", "title": "rm", "kind": "execute", "status": "pending"},
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
				{"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}))
		.expect("a permission request")
	};
	let ask = Event::Permission { id: json!(7), request: request("copy") };
	chat.app.event(&mut chat.ui, ask);
	// A question can name its session, or only the prompt it came of.
	let prompt = chat
		.app
		.requests
		.ids(|p| matches!(p, Pending::SidePrompt(_)))[0];
	for (id, scope) in [(8, json!({"sessionId": "copy"})), (9, json!({"requestId": prompt}))] {
		let mut form = json!({"mode": "form", "message": "Which?",
			"requestedSchema": {"type": "object", "properties": {"a": {"type": "string"}}}});
		for (key, value) in scope.as_object().expect("a scope") {
			form[key] = value.clone();
		}
		let request = serde_json::from_value(form).expect("a form");
		let ask = Event::Elicitation { id: json!(id), request };
		chat.app.event(&mut chat.ui, ask);
	}
	chat.app.show_waiting();
	assert!(chat.app.requests.blocker().is_none());
	let answers = chat.wire(5);
	assert_eq!(answers[2]["id"], 7);
	assert_eq!(answers[2]["result"]["outcome"]["optionId"], "deny");
	for (answer, id) in answers[3..].iter().zip([8, 9]) {
		assert_eq!((&answer["id"], &answer["result"]["action"]), (&json!(id), &json!("decline")));
	}

	// The chat's own still ask.
	chat.app.launch.auto_approve = false;
	let ask = Event::Permission { id: json!(10), request: request("s1") };
	chat.app.event(&mut chat.ui, ask);
	chat.app.show_waiting();
	assert!(chat.app.requests.blocker().is_some());
}

#[test]
fn leaving_the_session_stops_its_side_questions() {
	let mut chat = Chat::with(init());
	chat.ask_aside("why?", "copy");
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert!(!chat.app.stop_asides(), "none runs any more");
	chat.aside_ends("cancelled");
	chat.wire_until(|sent| {
		let ended = |method: &str, id: &str| {
			sent
				.iter()
				.any(|m| m["method"] == method && m["params"]["sessionId"] == id)
		};
		ended("session/cancel", "copy")
			&& ended("session/close", "copy")
			&& ended("session/close", "s1")
	});

	// The agent exits: the note doesn't wait for an answer.
	chat.ask_aside("again?", "copy2");
	let closed = Event::Closed { status: None, stderr: Vec::new() };
	chat.app.event(&mut chat.ui, closed);
	assert_eq!(chat.asides()[0].state, AsideState::Stopped);
}

#[test]
fn a_page_of_side_questions_alone_is_followed_to_the_chats_behind_it() {
	use crate::overlays::picker::SESSIONS;

	let mut chat = Chat::with(init());
	chat.ask_aside("why?", "copy");
	let page = |id: &str, next: Option<&str>| {
		let session = json!({"sessionId": id, "cwd": "/w", "title": id});
		json!({"sessions": [session], "nextCursor": next})
	};
	// The picker would show no row to scroll past.
	chat.submit("/sessions", Delivery::Interrupt);
	let listed = |p: &Pending| matches!(p, Pending::Sessions);
	chat.reply(listed, Ok(page("copy", Some("p2"))));
	chat.reply(listed, Ok(page("s0", None)));
	assert!(chat.app.overlays.contains(SESSIONS));
	let mut rows = String::new();
	for node in chat.app.overlays.nodes() {
		rows.push_str(&node.to_json().to_string());
	}
	assert!(rows.contains("\"s0\"") && !rows.contains("\"copy\""), "{rows}");

	// Nor does `--continue` open one.
	chat.app.session.id = None;
	chat.app.list(None, Pending::Newest);
	let newest = |p: &Pending| matches!(p, Pending::Newest);
	chat.reply(newest, Ok(page("copy", Some("p2"))));
	assert_eq!(chat.app.session.opening, None);
	chat.reply(newest, Ok(page("s0", None)));
	assert_eq!(chat.app.session.opening, Some(acp::SessionId::new("s0")));
}
