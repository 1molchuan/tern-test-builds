//! `OpenCode`'s own ways: turns it starts without saying so, turns it ends
//! when the user turns something down, and the sessions it leaves behind.

use super::*;
use crate::model::{ToolStatus, TurnStatus};

/// A chat with `OpenCode` and its new session `s1` open.
fn open_code() -> Chat {
	let mut chat = Chat::opening();
	initialized(&mut chat);
	chat
}

/// The agent says it is `OpenCode` and opens the new session `s1`.
fn initialized(chat: &mut Chat) {
	let request = Request {
		what:   Pending::Initialize,
		method: acp::AGENT_METHOD_NAMES.initialize,
		params: Value::Null,
	};
	let init = json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "OpenCode", "version": "2.4.0"},
		"agentCapabilities": {"loadSession": true,
			"sessionCapabilities": {"close": {}, "delete": {}, "list": {}, "resume": {}}},
		"_meta": {"steering": {"supported": true}},
	});
	chat.app.answer(&mut chat.ui, request, Ok(init));
	chat.opens("s1");
}

impl Chat {
	/// The agent opens the session asked for as `id`.
	fn opens(&mut self, id: &str) {
		let new = |p: &Pending| matches!(p, Pending::New(..));
		self.reply(new, Ok(json!({"sessionId": id})));
	}

	/// The agent sends `update` of session `s1`.
	fn update(&mut self, update: Value) {
		let update = serde_json::from_value(update).expect("an update");
		let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
		self.app.event(&mut self.ui, Event::Update(note));
	}

	/// Nothing arrives for `quiet`.
	fn rest(&mut self, quiet: Duration) {
		let heard = self
			.app
			.prompts
			.turn
			.as_mut()
			.and_then(|turn| turn.woken.as_mut())
			.expect("a turn the agent started");
		*heard = heard.checked_sub(quiet).expect("an earlier time");
		self.app.settle_woken(&mut self.ui);
	}

	/// Each turn's status and text.
	fn listed_turns(&self) -> Vec<(TurnStatus, String)> {
		let items = self.app.transcript.items().iter();
		items
			.filter_map(|item| match &item.entry {
				Entry::Turn(turn) => {
					let text = turn.blocks.iter().filter_map(|block| match block {
						Block::Text(text, _) => Some(text.as_str()),
						_ => None,
					});
					Some((turn.status, text.collect()))
				},
				_ => None,
			})
			.collect()
	}
}

/// What it answers a prompt that ended by itself, and one it cancelled.
fn stopped(reason: &str) -> Value {
	json!({"stopReason": reason})
}

#[test]
fn updates_without_a_prompt_are_a_turn_that_ends_when_they_stop() {
	let mut chat = open_code();
	chat.submit("Build it in the background", Delivery::Interrupt);
	chat.stream("Started.");
	chat.answer(Some("Build it in the background"), Ok(stopped("end_turn")));
	chat.update(json!({"sessionUpdate": "config_option_update", "configOptions": []}));
	assert!(chat.app.prompts.turn.is_none(), "a setting is no work");

	chat.stream("The build ");
	assert!(chat.app.prompts.turn.is_some());
	chat.update(json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "shell",
		"kind": "execute", "status": "in_progress"}));
	chat.submit("later", Delivery::FollowUp);
	chat.rest(Duration::from_secs(600));
	assert!(chat.app.prompts.turn.is_some(), "a command still runs");
	chat.update(
		json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "completed"}),
	);
	chat.stream("passed.");
	chat.rest(Duration::from_secs(5));
	let turns = chat.listed_turns();
	assert_eq!(turns[1], (TurnStatus::Done, "The build passed.".to_owned()));
	// What waited for it goes.
	assert_eq!(turns.len(), 3);
	assert_eq!(chat.wire(3)[2]["params"]["prompt"][0]["text"], "later");
}

/// Nothing but its output says that the agent goes on with what a subagent
/// reported.
#[test]
fn a_turn_whose_subagent_runs_on_is_done_with_the_turn_it_wakes() {
	let mut chat = Told::by("opencode");
	let init = json!({"protocolVersion": 1, "agentInfo": {"name": "OpenCode", "version": "2.4.0"}});
	chat.chat.app.agent.init = Some(serde_json::from_value(init).expect("an initialize answer"));
	chat.delegates("A", &["c1"]);
	chat.now();
	chat.answered("A");
	assert_eq!(chat.now(), ["idle"]);
	chat.finishes("c1");
	assert!(chat.now().is_empty());
	chat.chat.stream("The audit passed.");
	assert_eq!(chat.now(), ["working", "c1 clear"]);
	chat.chat.rest(Duration::from_secs(5));
	assert_eq!(chat.now(), ["done"]);
	assert_eq!(chat.chat.app.tick(), None);
}

#[test]
fn a_woken_turn_that_paused_goes_on_as_itself() {
	let mut chat = open_code();
	chat.stream("One moment. ");
	chat.rest(Duration::from_secs(5));
	assert!(chat.app.prompts.turn.is_none());
	chat.stream("Done.");
	assert_eq!(chat.listed_turns(), [(TurnStatus::Live, "One moment. Done.".to_owned())]);
}

#[test]
fn a_message_ends_a_woken_turn_that_is_over_and_starts_its_own() {
	let mut chat = open_code();
	chat.stream("The build passed.");
	chat.submit("thanks", Delivery::Interrupt);
	assert_eq!(chat.sent(2)[1], "_session/steering");
	let over = json!({"outcome": "promptRequired", "reason": "noRunningTurn"});
	chat.reply(|p| matches!(p, Pending::Steer), Ok(over));
	assert_eq!(chat.sent(3)[2], "session/prompt");
	assert_eq!(chat.listed_turns()[0].0, TurnStatus::Done);
	assert_eq!(chat.listed_turns()[1].0, TurnStatus::Live);
}

#[test]
fn stopping_a_woken_turn_stops_the_agent_before_the_next_prompt() {
	let mut chat = open_code();
	chat.stream("Now I will");
	chat.app.cancel_turn(&mut chat.ui);
	assert_eq!(chat.listed_turns()[0].0, TurnStatus::Interrupted);
	// What was on its way starts nothing.
	chat.stream(" rewrite it all");
	assert!(chat.app.prompts.turn.is_none());
	chat.submit("wait", Delivery::Interrupt);
	chat.reply(|p| matches!(p, Pending::Halt), Ok(json!({})));
	chat.reply(|p| matches!(p, Pending::Reattach), Ok(json!({"configOptions": []})));
	let sent = chat.sent(4);
	assert_eq!(sent[1..], ["session/close", "session/resume", "session/prompt"]);
}

#[test]
fn turning_a_permission_down_is_no_failure_and_lets_the_queue_go() {
	let mut chat = open_code();
	chat.submit("edit it", Delivery::Interrupt);
	chat.update(json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "edit",
		"kind": "edit", "status": "in_progress"}));
	chat.submit("use tabs", Delivery::FollowUp);
	chat.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "failed",
		"rawOutput": {"metadata": {}, "error": "The user declined this tool call"}}));
	chat.answer(Some("edit it"), Ok(stopped("cancelled")));
	let call = chat.app.transcript.tool("t").expect("the call");
	assert_eq!(call.status, ToolStatus::Cancelled);
	assert_eq!(chat.listed_turns()[0].0, TurnStatus::Done);
	assert_eq!(chat.wire(3)[2]["params"]["prompt"][0]["text"], "use tabs");
	// Esc is still the user's own interruption.
	chat.app.cancel_turn(&mut chat.ui);
	chat.answer(Some("use tabs"), Ok(stopped("cancelled")));
	assert_eq!(chat.listed_turns()[1].0, TurnStatus::Interrupted);
}

#[test]
fn signing_in_during_a_woken_turn_restarts_the_agent_and_keeps_the_steer() {
	let mut chat = open_code();
	chat.stream("The build passed.");
	chat.app.signed_in(&mut chat.ui);
	assert!(chat.app.agent.client.is_some(), "its turn goes on");
	chat.submit("thanks", Delivery::Interrupt);
	assert!(chat.app.prompts.steering.is_some());
	chat.app.cancel_turn(&mut chat.ui);
	// The tests' folder has no agent to start again.
	assert!(chat.app.agent.client.is_none(), "the old accounts' agent stopped");
	assert!(matches!(&chat.app.launch.start, crate::Start::Resume(id) if id == "s1"));
	assert!(chat.app.prompts.steering.is_none(), "nothing holds the queue");
	assert_eq!(chat.app.prompts.queue[0].text, "thanks");
}

/// How each session the chat left went away: the method and its id.
fn ended(sent: &[Value]) -> Vec<(String, String)> {
	let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
	sent
		.iter()
		.map(|m| (text(&m["method"]), text(&m["params"]["sessionId"])))
		.filter(|(method, _)| ["session/close", "session/delete"].contains(&method.as_str()))
		.collect()
}

/// The user sets an option on the open session.
fn set_effort(chat: &mut Chat) {
	let effort = acp::SessionConfigId::new("effort");
	chat
		.app
		.set_config(effort, acp::SessionConfigOptionValue::value_id("high"), By::User);
	let set = |p: &Pending| matches!(p, Pending::SetConfig { .. });
	chat.reply(set, Ok(json!({"configOptions": []})));
}

/// Leaves `s1`, which had an option set, for `s2`, with `panes` open in Tern.
fn left_with_option(panes: Option<&'static [(&'static str, bool)]>) -> Chat {
	let mut chat = open_code();
	let agent = chat.app.launch.agent.id.clone();
	chat.app.launch.open_sessions = Some(std::sync::Arc::new(move || {
		let open = |&(session, here): &(&str, bool)| crate::OpenSession {
			agent: agent.clone(),
			session: session.to_owned(),
			working: false,
			here,
		};
		Some(panes?.iter().map(open).collect())
	}));
	set_effort(&mut chat);
	chat.app.new_session();
	chat.opens("s2");
	let deadline = Instant::now() + Duration::from_secs(30);
	let replay = |p: &Pending| matches!(p, Pending::Replay(_) | Pending::Close);
	while chat.app.requests.ids(replay).is_empty() {
		assert!(Instant::now() < deadline, "the panes' answer");
		std::thread::sleep(Duration::from_millis(1));
		chat.app.drain_leaving();
	}
	chat
}

/// `session/list`'s answer with `s1` last changed `at`.
fn listed(at: jiff::Timestamp) -> Value {
	json!({"sessions": [{"sessionId": "s1", "cwd": "/w", "updatedAt": at.to_string()}]})
}

fn is_replay(p: &Pending) -> bool {
	matches!(p, Pending::Replay(_))
}

fn is_relist(p: &Pending) -> bool {
	matches!(p, Pending::Unchanged(_))
}

/// How `s1` went away.
fn end_of_s1(chat: &Chat) -> String {
	let sent = chat.wire_until(|sent| !ended(sent).is_empty());
	let [(method, id)] = &ended(&sent)[..] else {
		panic!("one session ended: {sent:?}");
	};
	assert_eq!(id, "s1");
	method.clone()
}

#[test]
fn an_empty_session_with_an_option_set_is_deleted() {
	let mut chat = left_with_option(Some(&[("s1", true)]));
	chat.reply(is_replay, Ok(json!({})));
	chat.reply(is_relist, Ok(listed(jiff::Timestamp::UNIX_EPOCH)));
	assert_eq!(end_of_s1(&chat), "session/delete");
}

#[test]
fn a_session_another_pane_shows_is_never_deleted() {
	assert_eq!(end_of_s1(&left_with_option(Some(&[("s1", false)]))), "session/close");
	// The daemon didn't answer.
	assert_eq!(end_of_s1(&left_with_option(None)), "session/close");
}

#[test]
fn a_session_written_in_elsewhere_is_never_deleted() {
	// Another pane prompted in it and closed.
	let mut chat = left_with_option(Some(&[]));
	chat.stream("Here is the plan.");
	chat.reply(is_replay, Ok(json!({})));
	assert_eq!(end_of_s1(&chat), "session/close");

	// It changed, though nothing was replayed.
	let mut chat = left_with_option(Some(&[]));
	chat.reply(is_replay, Ok(json!({})));
	let later = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(60);
	chat.reply(is_relist, Ok(listed(later)));
	assert_eq!(end_of_s1(&chat), "session/close");
}

/// A chat with `OpenCode` whose session `s1` a carried conversation waits for.
fn awaited() -> Chat {
	use crate::carry::{Carried, Said, Speaker, Waiting};

	let mut chat = Chat::opening();
	let said = [(Speaker::User, "Fix the build."), (Speaker::Agent, "It passes.")];
	let carried = Carried {
		agent: chat.app.launch.agent.id.clone(),
		said: said
			.map(|(by, text)| Said { by, text: text.to_owned() })
			.into(),
		..Carried::default()
	};
	let state = chat.app.launch.state_dir.clone();
	let token = carried.leave(&state).expect("left");
	chat.app.carried = Some(Waiting::named(&state, &token).expect("there"));
	chat.app.show_carried();
	// Only these panes: nothing else keeps the session from being deleted.
	chat.app.launch.open_sessions = Some(std::sync::Arc::new(|| Some(Vec::new())));
	initialized(&mut chat);
	chat
}

#[test]
fn a_session_a_carried_conversation_waits_for_is_left_alone_and_gets_it_when_reopened() {
	let mut chat = awaited();
	set_effort(&mut chat);
	chat.app.local(&mut chat.ui, "new", "");
	chat.opens("s2");
	assert!(!chat.says("It passes."));

	// OpenCode lists it under a name that says nothing.
	chat.app.local(&mut chat.ui, "sessions", "");
	let listed = json!({"sessions": [
		{"sessionId": "s1", "cwd": chat.app.launch.cwd, "title": "New session - 2026-12-25"}]});
	chat.reply(|p| matches!(p, Pending::Sessions), Ok(listed));
	let list = format!("{:?}", chat.app.overlays.nodes());
	assert!(list.contains("Fix the build."), "{list}");
	assert!(!list.contains("New session - "), "once: {list}");

	chat.app.reopen(acp::SessionId::new("s1"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert!(chat.says("It passes."));
	chat.submit("go on", Delivery::Interrupt);
	let context = &chat.prompted(1)[0];
	assert!(context.contains("Fix the build.") && context.contains("It passes."), "{context}");
	// Only `s2`, which nothing waits for, was closed.
	let sent = chat.wire_until(|sent| !ended(sent).is_empty());
	assert_eq!(ended(&sent), [("session/close".to_owned(), "s2".to_owned())]);
}

#[test]
fn a_carried_conversation_goes_to_a_new_session_when_the_agent_lost_its_own() {
	let mut chat = awaited();
	chat.app.local(&mut chat.ui, "new", "");
	chat.opens("s2");
	// Many agents neither list nor load a session nobody wrote in.
	chat.app.local(&mut chat.ui, "sessions", "");
	chat.reply(|p| matches!(p, Pending::Sessions), Ok(json!({"sessions": []})));
	let list = format!("{:?}", chat.app.overlays.nodes());
	assert!(list.contains("Fix the build."), "{list}");

	chat.app.reopen(acp::SessionId::new("s1"));
	let gone = RpcError::new(RpcError::INVALID_PARAMS, "no such session");
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(gone));
	chat.opens("s3");
	assert!(chat.says("It passes."));
	chat.submit("go on", Delivery::Interrupt);
	assert!(chat.prompted(1)[0].contains("Fix the build."));
	let sent = chat.wire_until(|sent| !ended(sent).is_empty());
	assert_eq!(ended(&sent), [("session/close".to_owned(), "s2".to_owned())]);
}

#[test]
fn quitting_leaves_a_session_a_carried_conversation_waits_for() {
	let mut chat = awaited();
	set_effort(&mut chat);
	let mut client = chat.app.agent.client.take().expect("the agent");
	chat.app.leave_open(&mut client);
	chat.app.agent.client = Some(client);
	assert_eq!(ended(&chat.wire(2)), []);
}

#[test]
fn quitting_deletes_no_session_another_pane_shows() {
	let mut chat = open_code();
	let agent = chat.app.launch.agent.id.clone();
	chat.app.launch.open_sessions = Some(std::sync::Arc::new(move || {
		let (agent, session) = (agent.clone(), "s1".to_owned());
		Some(vec![crate::OpenSession { agent, session, working: true, here: false }])
	}));
	set_effort(&mut chat);
	let mut client = chat.app.agent.client.take().expect("the agent");
	chat.app.leave_open(&mut client);
	chat.app.agent.client = Some(client);
	assert_eq!(end_of_s1(&chat), "session/close");
}
