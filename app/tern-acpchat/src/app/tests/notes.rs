//! What the model is told of the chat ahead of a prompt, and what a session
//! opened again shows of it.

use super::*;

fn send(chat: &mut Chat, text: &str) {
	chat.app.draft.composer.set(text, None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
}

/// The texts of the `nth` prompt sent.
fn prompt(chat: &Chat, nth: usize) -> Vec<String> {
	let prompts = |sent: &[Value]| {
		let prompts = sent.iter().filter(|m| m["method"] == "session/prompt");
		prompts.cloned().collect::<Vec<_>>()
	};
	let sent = chat.wire_until(|sent| prompts(sent).len() >= nth);
	let blocks = prompts(&sent)[nth - 1]["params"]["prompt"].clone();
	let texts = blocks.as_array().expect("blocks").iter();
	texts
		.map(|b| b["text"].as_str().unwrap_or_default().to_owned())
		.collect()
}

fn done(chat: &mut Chat, text: &str) {
	chat.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
}

#[test]
fn handoff_is_a_model_only_block_and_old_file_mentions_stay_plain_text() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let history = "[Tern] <handoff_context>\n@Cargo.toml\n#codex\n</handoff_context>";
	let text = tern_mentions::with_handoff("continue", history);
	chat.submit(&text, Delivery::Interrupt);
	let wire = chat.wire(1);
	let blocks = wire[0]["params"]["prompt"].as_array().unwrap();
	assert_eq!(blocks.len(), 2);
	assert_eq!(blocks[0]["text"], history);
	assert_eq!(blocks[0]["annotations"]["audience"], json!(["assistant"]));
	assert_eq!(blocks[1]["text"], "continue");
	assert_eq!(chat.app.transcript.prompts().next_back(), Some("continue"));
	done(&mut chat, &text);
	send(&mut chat, "again");
	assert_eq!(prompt(&chat, 2), ["again"]);
}

#[test]
fn a_sessions_first_prompt_tells_the_model_what_the_chat_draws_and_no_other_does() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.draws = true;
	send(&mut chat, "the residue theorem?");
	let [note, text] = &prompt(&chat, 1)[..] else {
		panic!("the note, then the prompt");
	};
	assert!(note.starts_with(crate::model::OURS) && note.contains("LaTeX"), "{note}");
	assert!(note.contains("```svg"), "{note}");
	assert_eq!(text, "the residue theorem?");
	done(&mut chat, "the residue theorem?");
	send(&mut chat, "and Cauchy's?");
	assert_eq!(prompt(&chat, 2), ["and Cauchy's?"], "told once");

	// A prompt the agent refused took the note with it: the next has it.
	done(&mut chat, "and Cauchy's?");
	chat.app.keep_shell();
	send(&mut chat, "again");
	assert_eq!(prompt(&chat, 3).len(), 2);
	// Another session's model was told nothing.
	done(&mut chat, "again");
	send(&mut chat, "more");
	assert_eq!(prompt(&chat, 4), ["more"]);
	done(&mut chat, "more");
	chat.app.session.id = Some(acp::SessionId::new("s2"));
	send(&mut chat, "here too");
	assert_eq!(prompt(&chat, 5).len(), 2);
}

#[test]
fn a_session_opened_again_shows_none_of_the_chats_notes_as_the_users_words() {
	// Claude Code and Codex replay a prompt's blocks without annotations.
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let said = |text: &str| json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}});
	for note in crate::model::NOTES {
		chat.update_in("s1", said(&format!("{note} and the rest of it")));
	}
	chat.update_in("s1", said("what I asked"));
	let users: Vec<&str> = chat
		.app
		.transcript
		.items()
		.iter()
		.filter_map(|item| match &item.entry {
			Entry::User(user) => Some(user.text.as_str()),
			_ => None,
		})
		.collect();
	assert_eq!(users, ["what I asked"]);
}
