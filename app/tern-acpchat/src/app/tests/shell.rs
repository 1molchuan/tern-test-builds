//! The user's own commands: what runs, what the agent is told, and stopping.
#![cfg(unix)]

use super::*;
use crate::model::{Entry, ToolStatus};

/// Types `text` and presses Enter.
fn enter(chat: &mut Chat, text: &str) {
	chat.app.draft.composer.set(text, None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
}

/// The last command's card, once it settled.
fn settled(chat: &mut Chat) -> crate::model::Tool {
	let deadline = Instant::now() + Duration::from_secs(30);
	loop {
		chat.app.poll_shell();
		let tool = chat
			.app
			.transcript
			.items()
			.iter()
			.rev()
			.find_map(|item| match &item.entry {
				Entry::Shell(tool) => Some(tool),
				_ => None,
			})
			.expect("a command's card");
		if tool.status.settled() {
			return (**tool).clone();
		}
		assert!(Instant::now() < deadline, "still running");
		std::thread::sleep(Duration::from_millis(5));
	}
}

/// The texts of the prompt sent last.
fn told(chat: &Chat, count: usize) -> Vec<String> {
	let sent = chat.wire(count);
	let blocks = sent.last().expect("a prompt")["params"]["prompt"].clone();
	let blocks = blocks.as_array().expect("blocks");
	blocks
		.iter()
		.map(|b| b["text"].as_str().unwrap_or_default().to_owned())
		.collect()
}

#[test]
fn a_command_runs_here_and_goes_with_the_next_prompt_once() {
	let mut chat = Chat::agy();
	std::fs::write(chat.app.launch.cwd.join("a.txt"), "x").expect("a file");
	enter(&mut chat, "! ls; exit 3");
	let tool = settled(&mut chat);
	assert_eq!(tool.status, ToolStatus::Error);
	assert_eq!(tool.term.as_ref().and_then(|t| t.exit), Some(3));
	assert!(tool.term.expect("output").output.contains("a.txt"));
	enter(&mut chat, "!!echo secret");
	settled(&mut chat);
	enter(&mut chat, "why?");
	let blocks = told(&chat, 1);
	assert_eq!(blocks.len(), 2, "{blocks:?}");
	assert!(blocks[0].contains("ls; exit 3") && blocks[0].contains("a.txt"));
	assert!(blocks[0].contains("Exit code: 3") && !blocks[0].contains("secret"));
	assert_eq!(blocks[1], "why?");
	chat.answer(Some("why?"), Ok(json!({"stopReason": "end_turn"})));
	enter(&mut chat, "and now?");
	assert_eq!(told(&chat, 2), ["and now?"], "told once");
}

#[test]
fn run_again_runs_the_users_command_here() {
	let mut chat = Chat::agy();
	enter(&mut chat, "! echo x >> ran");
	let first = settled(&mut chat).id;
	assert!(chat.app.rerun_shell(&first));
	settled(&mut chat);
	let ran = std::fs::read_to_string(chat.app.launch.cwd.join("ran"));
	assert_eq!(ran.expect("its file"), "x\nx\n");
}

#[test]
fn esc_stops_the_command_and_not_the_turn() {
	let mut chat = Chat::agy();
	enter(&mut chat, "go");
	enter(&mut chat, "! sleep 60");
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("escape")));
	assert_eq!(settled(&mut chat).status, ToolStatus::Cancelled);
	assert!(chat.app.prompts.turn.as_ref().is_some_and(|t| !t.stopping));
}

/// A chat whose agent reopens sessions as `caps` says, with one command it
/// hasn't been told of and one still running.
fn busy(caps: Value) -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1, "agentCapabilities": caps}));
	enter(&mut chat, "! echo finished");
	settled(&mut chat);
	enter(&mut chat, "! sleep 60");
	chat
}

#[test]
fn a_failed_load_brings_back_the_stopped_command_and_what_the_agent_is_owed() {
	let mut chat = busy(json!({"loadSession": true}));
	chat.app.reopen(acp::SessionId::new("s2"));
	enter(&mut chat, "! echo elsewhere");
	settled(&mut chat);
	// Another pick replaces the first.
	chat.app.reopen(acp::SessionId::new("s3"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(RpcError::new(-32603, "no")));
	assert_eq!(settled(&mut chat).status, ToolStatus::Cancelled);
	enter(&mut chat, "go on");
	let blocks = told(&chat, 4);
	assert!(blocks[0].contains("finished") && blocks[0].contains("sleep 60"), "{blocks:?}");
	assert!(!blocks[0].contains("elsewhere"));
}

#[test]
fn a_resumed_session_is_not_told_of_the_commands_run_before_it() {
	let mut chat = busy(json!({"sessionCapabilities": {"resume": {}}}));
	chat.app.reopen(acp::SessionId::new("s2"));
	chat.reply(|p| matches!(p, Pending::Resume(_)), Ok(json!({})));
	assert_eq!(settled(&mut chat).status, ToolStatus::Cancelled);
	enter(&mut chat, "hello");
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/prompt"));
	let prompt = sent
		.iter()
		.find(|m| m["method"] == "session/prompt")
		.expect("the prompt");
	assert_eq!(prompt["params"]["prompt"], json!([{"type": "text", "text": "hello"}]));
}

#[test]
fn an_undone_rewind_brings_back_the_stopped_command_and_what_the_agent_is_owed() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("first", Delivery::Interrupt);
	chat.answer(Some("first"), Ok(json!({"stopReason": "end_turn"})));
	enter(&mut chat, "! echo finished");
	settled(&mut chat);
	enter(&mut chat, "! sleep 60");
	let first = chat
		.app
		.transcript
		.items()
		.iter()
		.position(|item| matches!(item.entry, Entry::User(_)))
		.expect("the prompt");
	chat.app.edit(first);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	enter(&mut chat, "! echo elsewhere");
	settled(&mut chat);
	chat.app.undo_rewind(&mut chat.ui);
	assert_eq!(settled(&mut chat).status, ToolStatus::Cancelled);
	enter(&mut chat, "go on");
	let sent = chat.wire_until(|sent| {
		sent
			.iter()
			.filter(|m| m["method"] == "session/prompt")
			.count()
			== 2
	});
	let prompt = sent
		.iter()
		.rfind(|m| m["method"] == "session/prompt")
		.expect("the prompt");
	assert_eq!(prompt["params"]["sessionId"], "s1");
	let owed = prompt["params"]["prompt"][0]["text"]
		.as_str()
		.expect("the commands");
	assert!(owed.contains("finished") && owed.contains("sleep 60"), "{owed}");
	assert!(!owed.contains("elsewhere"));
}

#[test]
fn a_chat_moved_to_another_folder_still_tells_the_agent_of_the_commands() {
	let mut chat = busy(json!({"loadSession": true}));
	chat.app.reopen(acp::SessionId::new("s1"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	enter(&mut chat, "go on");
	assert!(told(&chat, 2)[0].contains("finished"));
}

#[test]
fn a_command_being_typed_as_a_request_comes_up_still_runs_here() {
	let mut chat = Chat::agy();
	enter(&mut chat, "go");
	chat.types("! echo x >> ran");
	chat.asks(90, "t1", "make");
	chat.app.show_waiting();
	chat.hit("enter");
	assert_eq!(settled(&mut chat).status, ToolStatus::Done);
	assert!(chat.app.launch.cwd.join("ran").exists());
	assert!(chat.app.requests.blocker().is_some(), "the request waits on");
}

#[test]
fn only_the_composer_runs_commands() {
	let mut chat = Chat::agy();
	chat.app.render(&mut chat.ui);
	// What `tern agents send` or a phone's reply hands the composer.
	let event = json!({"ev": "send", "sf": SURFACE, "id": INPUT_ID, "text": "!touch ran"});
	let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
	chat.input.send(bytes).expect("the terminal");
	let input = chat.ui.tern.next(Some(Duration::ZERO));
	let input = input.expect("reading the terminal").expect("the prompt");
	chat.app.input(&mut chat.ui, input);
	assert_eq!(told(&chat, 1), ["!touch ran"]);
	assert!(!chat.app.launch.cwd.join("ran").exists());
}
