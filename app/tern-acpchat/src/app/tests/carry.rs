//! Conversations handed over to a chat on another machine.

use super::*;
use crate::{
	Start,
	carry::{Carried, Said, Speaker, Waiting},
};

fn said(messages: &[(Speaker, &str)]) -> Vec<Said> {
	messages
		.iter()
		.map(|&(by, text)| Said { by, text: text.to_owned() })
		.collect()
}

/// What two turns said.
fn sums() -> Vec<Said> {
	said(&[
		(Speaker::User, "What is 2+2?"),
		(Speaker::Agent, "It is 4."),
		(Speaker::User, "And 3+3?"),
		(Speaker::Agent, "It is 6."),
	])
}

/// A chat started with `--carried`, its agent having answered `initialize`.
fn arriving(carried: &Carried) -> Chat {
	let mut chat = Chat::opening();
	let state = chat.app.launch.state_dir.clone();
	let token = carried.leave(&state).expect("left");
	if let Some(session) = &carried.session {
		chat.app.launch.start = Start::Resume(session.clone());
	}
	chat.app.carried = Some(Waiting::named(&state, &token).expect("there"));
	chat.app.show_carried();
	chat
}

fn initialize(chat: &mut Chat) {
	let request = Request {
		what:   Pending::Initialize,
		method: acp::AGENT_METHOD_NAMES.initialize,
		params: Value::Null,
	};
	let init = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}});
	chat.app.answer(&mut chat.ui, request, Ok(init));
}

fn end_turn() -> Value {
	json!({"stopReason": "end_turn"})
}

#[test]
fn a_conversation_goes_on_in_a_new_session_that_gets_it_with_the_first_prompt() {
	let dir = tempfile::tempdir().expect("a folder");
	let mut from = Chat::agy();
	from.submit("What is 2+2?", Delivery::Interrupt);
	from.stream("It is 4.");
	from.answer(Some("What is 2+2?"), Ok(end_turn()));
	let file = dir.path().join("job/chat-0.json");
	from.act("dock.composer.editor", "session.hand_over", json!(file));
	let mut carried = Carried::read(&file).expect("handed over");
	assert_eq!(carried.said, sums()[..2]);
	assert_eq!((carried.agent.as_str(), carried.session.as_deref()), ("agy", Some("s1")));

	carried.session = None;
	let mut to = arriving(&carried);
	assert!(to.says("It is 4."), "shown before the agent says anything");
	initialize(&mut to);
	assert_eq!(to.sent(1), ["session/new"]);
	to.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s9"})));
	let state = to.app.launch.state_dir.clone();
	assert!(Waiting::of(&state, "agy", "s9").is_some(), "a chat stopped now would lose it");
	to.submit("And 3+3?", Delivery::Interrupt);
	let context = &to.prompted(1)[0];
	assert!(context.contains("What is 2+2?") && context.contains("It is 4."), "{context}");
	to.stream_in("s9", "It is 6.");
	to.answer(Some("And 3+3?"), Ok(end_turn()));
	assert!(Waiting::of(&state, "agy", "s9").is_none());

	// On the way back it is all one conversation, and the agent has it.
	let file = dir.path().join("job/chat-1.json");
	to.act("dock.composer.editor", "session.hand_over", json!(file));
	assert_eq!(Carried::read(&file).expect("handed over").said, sums());
	to.submit("Thanks", Delivery::Interrupt);
	assert_eq!(to.prompted(2)[1], "Thanks");
}

#[test]
fn a_waiting_conversation_goes_with_its_session_or_once_nobody_took_it_up() {
	let carried = Carried { agent: "agy".to_owned(), said: sums(), ..Carried::default() };
	let mut chat = arriving(&carried);
	initialize(&mut chat);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s9"})));
	let state = chat.app.launch.state_dir.clone();
	let files = || {
		std::fs::read_dir(state.join("carried"))
			.expect("the folder")
			.count()
	};
	assert_eq!(files(), 1);
	let request = Request {
		what:   Pending::Delete(acp::SessionId::new("s9")),
		method: acp::AGENT_METHOD_NAMES.session_delete,
		params: Value::Null,
	};
	chat.app.answer(&mut chat.ui, request, Ok(json!({})));
	assert_eq!(files(), 0, "deleted with its session");

	carried.leave(&state).expect("left");
	let day = Duration::from_hours(24);
	let now = std::time::SystemTime::now();
	crate::carry::sweep(&state, now + day * 29);
	assert_eq!(files(), 1);
	crate::carry::sweep(&state, now + day * 31);
	assert_eq!(files(), 0);
}

#[test]
fn a_session_still_here_gets_only_what_was_said_elsewhere() {
	let carried = Carried {
		agent: "agy".to_owned(),
		session: Some("s1".to_owned()),
		said: sums(),
		known: 2,
		..Carried::default()
	};
	let mut chat = arriving(&carried);
	initialize(&mut chat);
	assert_eq!(chat.sent(1), ["session/load"]);
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	chat.submit("Go on", Delivery::Interrupt);
	let context = &chat.prompted(1)[0];
	assert!(context.contains("And 3+3?") && context.contains("It is 6."), "{context}");
	assert!(!context.contains("What is 2+2?"), "the session has it: {context}");

	// The session is gone after all: a new one gets everything.
	let mut chat = arriving(&carried);
	initialize(&mut chat);
	let gone = Err(RpcError::new(RpcError::INVALID_PARAMS, "no such session"));
	chat.reply(|p| matches!(p, Pending::Load(_)), gone);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	chat.submit("Go on", Delivery::Interrupt);
	let context = &chat.prompted(1)[0];
	assert!(context.contains("What is 2+2?") && context.contains("It is 6."), "{context}");
}
