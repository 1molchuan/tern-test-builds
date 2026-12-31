//! Going back, undoing it, branching off, and the pane's title.

use std::{cell::RefCell, rc::Rc};

use super::*;
use crate::{
	Branch, BranchFrom, Fork,
	carry::{Said, Speaker},
	model::Divider,
};

/// The index of the `n`th prompt.
fn prompt(chat: &Chat, n: usize) -> usize {
	chat
		.app
		.transcript
		.items()
		.iter()
		.enumerate()
		.filter(|(_, item)| matches!(item.entry, Entry::User(_)))
		.nth(n)
		.expect("the prompt")
		.0
}

/// A chat with Claude's adapter, which cuts forks, after two turns.
fn claude() -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {
		"loadSession": true, "promptCapabilities": {"image": true},
		"sessionCapabilities": {"fork": {}, "close": {}},
	}}));
	chat.app.launch.agent.launch = Via::Npm {
		package: "@agentclientprotocol/claude-agent-acp".into(),
		version: "1".into(),
		cli_env: "CLAUDE",
	};
	for (text, id) in [("first", "msg_1"), ("second", "msg_2")] {
		chat.submit(text, Delivery::Interrupt);
		reply_as(&mut chat, "s1", &format!("{text} answer"), id);
		chat.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
	}
	chat
}

fn reply_as(chat: &mut Chat, session: &str, text: &str, id: &str) {
	let update = serde_json::from_value(json!({
		"sessionUpdate": "agent_message_chunk", "messageId": id,
		"content": {"type": "text", "text": text},
	}))
	.expect("a reply chunk");
	let note = acp::SessionNotification::new(acp::SessionId::new(session.to_owned()), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
}

fn dividers(chat: &Chat) -> Vec<Divider> {
	let items = chat.app.transcript.items().iter();
	items
		.filter_map(|item| match item.entry {
			Entry::Divider(divider) => Some(divider),
			_ => None,
		})
		.collect()
}

#[test]
fn a_prompts_image_goes_with_its_retry_and_back_with_its_edit() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1, "agentCapabilities": {
		"promptCapabilities": {"image": true},
	}}));
	let image = crate::composer::Attachment::new(vec![1, 2, 3], "image/png".to_owned());
	chat.app.draft.composer.attach(image.clone());
	chat.submit("look", Delivery::Interrupt);
	chat.answer(Some("look"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.retry(prompt(&chat, 0));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	chat.prompted(2);
	let sent = chat.wire(1);
	let prompts: Vec<&Value> = sent
		.iter()
		.filter(|m| m["method"] == "session/prompt")
		.map(|m| &m["params"]["prompt"])
		.collect();
	assert_eq!(prompts[0], prompts[1]);
	assert_eq!(prompts[1][1]["type"], "image");
	chat.answer(Some("look"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.edit(prompt(&chat, 0));
	assert_eq!(chat.app.draft.composer.text, "look");
	assert_eq!(chat.app.draft.composer.take_attachments(), [image]);
}

#[test]
fn a_rewind_is_undone_until_the_next_prompt() {
	let mut chat = claude();
	chat.app.edit(prompt(&chat, 1));
	let fork = &chat.wire(3)[2];
	assert_eq!(fork["method"], "session/fork");
	assert_eq!(fork["params"]["_meta"]["jetbrains"]["air"]["fork"]["messageId"], "msg_1");
	chat.reply(|p| matches!(p, Pending::Fork), Ok(json!({"sessionId": "s2"})));
	reply_as(&mut chat, "s2", "first answer", "msg_1");
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert!(!chat.says("second answer"));
	assert_eq!(dividers(&chat), [Divider::Rewound { turns: 1, undo: true }]);
	assert_eq!(chat.app.draft.composer.text, "second");

	chat.app.undo_rewind(&mut chat.ui);
	assert!(chat.says("second answer"));
	assert_eq!(chat.app.draft.composer.text, "");
	chat.submit("third", Delivery::Interrupt);
	let sent = chat.wire_until(|sent| {
		sent
			.iter()
			.any(|m| m["params"]["prompt"][0]["text"] == "third")
	});
	assert_eq!(sent.last().expect("the prompt")["params"]["sessionId"], "s1");
	chat.app.undo_rewind(&mut chat.ui);
	assert!(chat.says("second answer"), "one step only");
}

#[test]
fn an_agent_that_cuts_no_copy_goes_back_in_a_fresh_session_and_undoes_it_too() {
	let mut chat = claude();
	chat.app.edit(prompt(&chat, 1));
	chat.reply(|p| matches!(p, Pending::Fork), Err(RpcError::new(-32602, "no such message")));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert!(chat.says("first answer") && !chat.says("second answer"));
	assert_eq!(dividers(&chat), [Divider::Rewound { turns: 1, undo: true }]);
	chat.app.undo_rewind(&mut chat.ui);
	assert!(chat.says("first answer") && chat.says("second answer"));
	assert!(dividers(&chat).is_empty());
	chat.app.edit(prompt(&chat, 1));
	chat.reply(|p| matches!(p, Pending::Fork), Err(RpcError::new(-32602, "no such message")));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s3"})));
	chat.submit("other", Delivery::Interrupt);
	assert_eq!(dividers(&chat), [Divider::Rewound { turns: 1, undo: false }]);
	let sent = chat.wire_until(|sent| {
		sent
			.iter()
			.any(|m| m["params"]["prompt"][1]["text"] == "other")
	});
	let told = sent
		.iter()
		.rfind(|m| m["method"] == "session/prompt")
		.and_then(|m| m["params"]["prompt"][0]["text"].as_str())
		.expect("the earlier conversation");
	assert!(told.contains("first answer") && !told.contains("second"));
}

#[test]
fn a_branch_carries_its_cut_and_the_prompt_to_edit() {
	let mut chat = claude();
	let asked = Rc::new(RefCell::new(Vec::<Branch>::new()));
	let hook = Rc::clone(&asked);
	chat.app.launch.fork = Some(Box::new(move |request: crate::ForkRequest<'_>| {
		assert_eq!(request.session, "s1");
		hook.borrow_mut().push(request.branch);
		Ok(())
	}));
	let second = prompt(&chat, 1);
	chat.app.fork_from(second);
	chat.app.fork_from(second + 1);
	// opencode copies whole sessions only: it is told the conversation.
	chat.app.launch.agent.launch = Via::Native { args: Vec::new() };
	chat.app.launch.agent.id = "opencode".into();
	chat.app.fork_from(second);
	let asked = asked.borrow();
	assert!(matches!(&asked[0].from, BranchFrom::Cut(Fork::Answer(at)) if at.message_id == "msg_1"));
	assert_eq!(asked[0].draft.as_ref().expect("the prompt").text, "second");
	assert_eq!(asked[1], Branch::default(), "nothing follows the last answer");
	let BranchFrom::Said(said) = &asked[2].from else {
		panic!("{:?}", asked[2]);
	};
	let said: Vec<&str> = said.iter().map(|s| s.text.as_str()).collect();
	assert_eq!(said, ["first", "first answer"]);
}

#[test]
fn a_branch_told_the_conversation_shows_it_and_brings_it_to_the_first_prompt() {
	let mut chat = Chat::opening();
	chat.app.launch.start = crate::Start::Fork("s1".into());
	chat.app.launch.branch.from =
		BranchFrom::Said(vec![Said { by: Speaker::User, text: "first".into() }, Said {
			by:   Speaker::Agent,
			text: "first answer".into(),
		}]);
	chat.app.agent.init =
		Some(serde_json::from_value(json!({"protocolVersion": 1})).expect("an initialize answer"));
	chat.app.open_start();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert!(chat.says("first answer"));
	assert_eq!(dividers(&chat), [Divider::Branched]);
	chat.submit("go on", Delivery::Interrupt);
	let told = &chat.wire(2)[1]["params"]["prompt"];
	assert!(
		told[0]["text"]
			.as_str()
			.expect("a text")
			.contains("first answer")
	);
	assert_eq!(told[1]["text"], "go on");
}

#[test]
fn the_pane_is_titled_after_the_session_that_is_open() {
	let mut chat = claude();
	let title = |chat: &mut Chat| {
		chat.app.sync_title(&mut chat.ui);
		chat.app.session.titled.clone().expect("the pane is named")
	};
	assert_eq!(title(&mut chat).as_deref(), Some("first"), "no title from the agent");
	let there = Place { cwd: chat.app.launch.cwd.clone(), add_dirs: Vec::new() };
	chat
		.app
		.reopen_in(acp::SessionId::new("s2"), there.clone(), Some("Fix the login".into()));
	assert_eq!(title(&mut chat).as_deref(), Some("Fix the login"), "the title it was listed under");
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(RpcError::new(-32603, "gone")));
	assert_eq!(title(&mut chat).as_deref(), Some("first"), "the old session is back");
	chat.app.reopen_in(acp::SessionId::new("s3"), there, None);
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert_eq!(title(&mut chat), None);
	chat.submit("Rename the helper. Then test it", Delivery::Interrupt);
	assert_eq!(title(&mut chat).as_deref(), Some("Rename the helper."));
}

#[test]
fn a_session_that_did_not_resume_leaves_its_title_to_no_other() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": {}}},
	}));
	let there = Place { cwd: chat.app.launch.cwd.clone(), add_dirs: Vec::new() };
	let resume = |p: &Pending| matches!(p, Pending::Resume(_));
	let titled = || Some("Fix the login".to_owned());
	chat
		.app
		.reopen_in(acp::SessionId::new("s2"), there.clone(), titled());
	chat.reply(resume, Err(RpcError::new(-32603, "gone")));
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s3"})));
	assert_eq!(chat.app.transcript.session.title, None);
	// Nor when another is asked for first.
	chat
		.app
		.reopen_in(acp::SessionId::new("s2"), there, titled());
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s4"})));
	assert_eq!(chat.app.transcript.session.title, None);
}

#[test]
fn a_session_picked_while_another_opens_is_the_one_that_opens() {
	let load = |p: &Pending| matches!(p, Pending::Load(_));
	let new = |p: &Pending| matches!(p, Pending::New(..));
	let mut chat = claude();
	chat.app.new_session();
	chat.app.reopen(acp::SessionId::new("s2"));
	assert!(!chat.app.requests.in_flight(new), "its answer would be adopted");
	reply_as(&mut chat, "s2", "from before", "msg_9");
	chat.reply(load, Ok(json!({})));
	assert!(chat.says("from before") && !chat.says("first answer"));
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));

	// The other way round, the load gives way and the chat it left is back
	// until the new session opens.
	chat.app.reopen(acp::SessionId::new("s3"));
	reply_as(&mut chat, "s3", "half a replay", "msg_9");
	chat.app.new_session();
	assert!(!chat.app.requests.in_flight(load), "its answer would be adopted");
	assert!(chat.says("from before") && !chat.says("half a replay"));
	chat.reply(new, Err(RpcError::new(-32603, "not now")));
	assert!(chat.says("from before"));
	chat.app.new_session();
	chat.reply(new, Ok(json!({"sessionId": "s4"})));
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s4")));
	assert!(!chat.says("from before"));
	// A load that fails later goes back to this one.
	reply_as(&mut chat, "s4", "the new one", "msg_10");
	chat.app.reopen(acp::SessionId::new("s5"));
	chat.reply(load, Err(RpcError::new(-32603, "gone")));
	assert!(chat.says("the new one") && !chat.says("from before"));
}

#[test]
fn the_rewind_page_goes_with_the_conversation_it_walks() {
	let mut chat = claude();
	// Not over a conversation about to go.
	chat.app.new_session();
	chat.app.open_rewind(None);
	assert!(chat.app.screen.walk.is_none());
	chat.reply(|p| matches!(p, Pending::New(..)), Err(RpcError::new(-32603, "not now")));

	chat.app.open_rewind(Some(prompt(&chat, 0) + 1));
	chat.app.reopen(acp::SessionId::new("s2"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	chat.app.poll(&mut chat.ui);
	assert!(chat.app.screen.walk.is_none());
	chat.app.rewind_here(&mut chat.ui);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
}

#[test]
fn a_session_reopened_by_id_gets_its_title_from_the_agents_list() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"list": {}}},
	}));
	chat.app.session.id = None;
	chat.app.sync_title(&mut chat.ui);
	assert_eq!(chat.app.session.titled, Some(None), "the pane has the agent's name");
	chat.app.reopen(acp::SessionId::new("s2"));
	let update = json!({"sessionUpdate": "user_message_chunk",
		"content": {"type": "text", "text": "it broke again"}});
	let update = serde_json::from_value(update).expect("a prompt chunk");
	let note = acp::SessionNotification::new(acp::SessionId::new("s2"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	let title = |chat: &Chat| chat.app.transcript.session.title.clone();
	assert_eq!(title(&chat).as_deref(), Some("it broke again"), "until the agent says");
	let sessions = json!([
		{"sessionId": "s1", "cwd": "/w", "title": "Another"},
		{"sessionId": "s2", "cwd": "/w", "title": "Fix the login"},
	]);
	chat.reply(|p| matches!(p, Pending::Title(_)), Ok(json!({"sessions": sessions})));
	assert_eq!(title(&chat).as_deref(), Some("Fix the login"));
}

#[test]
fn a_session_opened_again_shows_when_its_turns_ran_and_what_they_used() {
	let mut chat = claude();
	chat.submit("third", Delivery::Interrupt);
	reply_as(&mut chat, "s1", "third answer", "msg_3");
	let usage = json!({"inputTokens": 10, "outputTokens": 5, "totalTokens": 15});
	chat.answer(Some("third"), Ok(json!({"stopReason": "end_turn", "usage": usage})));
	let shown = |chat: &Chat| {
		let items = chat.app.transcript.items();
		items
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::User(user) => Some((user.at, None)),
				Entry::Turn(turn) => Some((turn.started, turn.usage.map(|u| u.total))),
				_ => None,
			})
			.collect::<Vec<_>>()
	};
	let live = shown(&chat);
	assert_eq!(live[5].1, Some(15));
	std::thread::sleep(Duration::from_millis(2));
	chat.app.reopen(acp::SessionId::new("s1"));
	for (text, id) in [("first", "msg_1"), ("second", "msg_2"), ("third", "msg_3")] {
		let update =
			json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}});
		let update = serde_json::from_value(update).expect("a prompt chunk");
		let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
		chat.app.event(&mut chat.ui, Event::Update(note));
		reply_as(&mut chat, "s1", &format!("{text} answer"), id);
	}
	assert_ne!(shown(&chat), live, "the agent doesn't tell");
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert_eq!(shown(&chat), live);
}

#[test]
fn the_rewind_page_steps_prompts_and_answers_and_goes_back_to_the_pick() {
	let mut chat = claude();
	chat.app.open_rewind(None);
	let picked = |chat: &Chat| {
		let walk = chat.app.screen.walk.as_ref().expect("the page");
		walk.picked()
	};
	let second = prompt(&chat, 1);
	assert_eq!(picked(&chat).entry, second);
	chat.app.render(&mut chat.ui);
	chat.app.rewind_key(&mut chat.ui, &chord("up"));
	assert_eq!((picked(&chat).prompt, picked(&chat).dropped), (false, 1));
	chat.app.rewind_key(&mut chat.ui, &chord("left"));
	assert_eq!((picked(&chat).entry, picked(&chat).dropped), (prompt(&chat, 0), 2));
	// The filter leaves only the prompts that match and their answers.
	for key in ["f", "s", "e", "c"] {
		chat.app.rewind_key(&mut chat.ui, &chord(key));
	}
	assert_eq!(picked(&chat).entry, second);
	chat.app.rewind_key(&mut chat.ui, &chord("up"));
	assert_eq!(picked(&chat).entry, second);
	chat.app.rewind_key(&mut chat.ui, &chord("escape"));
	chat.app.rewind_key(&mut chat.ui, &chord("up"));
	chat.app.rewind_key(&mut chat.ui, &chord("enter"));
	assert!(chat.app.screen.walk.is_none());
	assert_eq!(chat.wire(3)[2]["method"], "session/fork");
	assert_eq!(chat.app.draft.composer.text, "", "an answer puts nothing in the composer");
}
