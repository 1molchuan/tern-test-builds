//! A secret pasted into the composer: what is asked, what the draft, the
//! prompt and the history hold of it, and what the agent's shells get.
#![cfg(unix)]

use super::*;

const TOKEN: &str = "ghp_a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2";
const OTHER: &str = "sk-ant-api03-Zy9Zy9Zy9Zy9Zy9Zy9Zy9Zy9Zy9Zy9";
/// A random token of no service: its name is the chat's own.
const LONE: &str = "Xk7pQ2mZ9vL4tR8wN3bH6yJ1";

/// Presses `key`, after a look at what is asked.
fn key(chat: &mut Chat, key: tern_sdk::Key) {
	chat.read();
	chat.app.input(&mut chat.ui, tern_sdk::Input::Key(key));
}

fn paste(chat: &mut Chat, text: &str) {
	key(chat, tern_sdk::Key {
		name: "paste".into(),
		text: Some(text.to_owned()),
		..Default::default()
	});
}

fn press(chat: &mut Chat, chords: &[&str]) {
	for name in chords {
		key(chat, chord(name));
	}
}

fn typed(chat: &mut Chat, text: &str) {
	for c in text.chars() {
		let name = if c == ' ' {
			"space".to_owned()
		} else {
			c.to_string()
		};
		key(chat, tern_sdk::Key { name, text: Some(c.to_string()), ..Default::default() });
	}
}

/// The sheet asking about a secret, as it draws.
fn asking(chat: &Chat) -> Option<String> {
	let sheet = chat.app.overlays.dialog(DIALOG_ID)?;
	(sheet.props()["key"] == "secret").then(|| format!("{sheet:?}"))
}

/// The texts of the `nth` prompt sent, and everything sent with it.
fn prompt(chat: &Chat, nth: usize) -> (Vec<String>, String) {
	let prompts = |sent: &[Value]| {
		let prompts = sent.iter().filter(|m| m["method"] == "session/prompt");
		prompts.cloned().collect::<Vec<_>>()
	};
	let sent = chat.wire_until(|sent| prompts(sent).len() >= nth);
	let blocks = prompts(&sent)[nth - 1]["params"]["prompt"].clone();
	let texts = blocks.as_array().expect("blocks").iter();
	let texts = texts.map(|b| b["text"].as_str().unwrap_or_default().to_owned());
	(texts.collect(), serde_json::to_string(&sent).expect("JSON"))
}

/// What the agent's shells read.
fn shells(chat: &Chat) -> String {
	let env = chat.app.secrets.env();
	let (_, file) = env
		.iter()
		.find(|(name, _)| name == "TERN_AGENT_SECRETS")
		.expect("the file");
	std::fs::read_to_string(file).expect("the secrets' file")
}

fn draft(chat: &Chat) -> &str {
	&chat.app.draft.composer.text
}

#[test]
fn a_pasted_key_is_named_before_it_reaches_the_draft_the_prompt_or_the_history() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	paste(&mut chat, &format!("curl -H 'Authorization: Bearer {TOKEN}' api.github.com/user"));
	assert_eq!(draft(&chat), "", "held back");
	let sheet = asking(&chat).expect("asked about");
	assert!(sheet.contains("GitHub token") && !sheet.contains(TOKEN), "{sheet}");
	typed(&mut chat, "gh demo");
	press(&mut chat, &["enter"]);
	assert!(asking(&chat).is_none());
	assert_eq!(draft(&chat), "curl -H 'Authorization: Bearer $GH_DEMO' api.github.com/user");
	assert_eq!(shells(&chat), format!("export GH_DEMO='{TOKEN}'\n"));
	assert_eq!(chat.app.secrets.kept_names(), ["GH_DEMO"], "named: kept beyond the chat");

	// The model is told how to use the name, once, and never the value.
	press(&mut chat, &["enter"]);
	let (texts, wire) = prompt(&chat, 1);
	let [brief, text] = &texts[..] else {
		panic!("the brief, then the prompt: {texts:?}");
	};
	assert!(brief.contains("- $GH_DEMO: GitHub token") && brief.contains("environment variable"));
	assert_eq!(text, "curl -H 'Authorization: Bearer $GH_DEMO' api.github.com/user");
	assert!(!wire.contains(TOKEN), "nothing sent tells it");
	let history = chat.app.launch.state_dir.join(crate::history::FILE);
	let history = std::fs::read_to_string(history).unwrap_or_default();
	assert!(history.contains("$GH_DEMO") && !history.contains(TOKEN), "{history}");
	chat.answer(Some(text.as_str()), Ok(json!({"stopReason": "end_turn"})));
	chat.app.draft.composer.set("and $GH_DEMO again", None);
	press(&mut chat, &["enter"]);
	assert_eq!(prompt(&chat, 2).0, ["and $GH_DEMO again"], "told once");
	// Another session's model was told nothing.
	chat.answer(Some("and $GH_DEMO again"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.session.id = Some(acp::SessionId::new("s2"));
	chat.app.draft.composer.set("now $GH_DEMO here", None);
	press(&mut chat, &["enter"]);
	let (texts, _) = prompt(&chat, 3);
	assert!(texts.len() == 2 && texts[0].contains("- $GH_DEMO: GitHub token"), "{texts:?}");
}

#[test]
fn a_key_left_unnamed_lasts_this_chat_and_pasted_again_asks_nothing() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	paste(&mut chat, LONE);
	assert!(asking(&chat).is_some());
	press(&mut chat, &["enter"]);
	assert_eq!(draft(&chat), "$TERN_SECRET_1");
	assert!(chat.app.secrets.kept_names().is_empty(), "not kept beyond the chat");
	assert_eq!(shells(&chat), format!("export TERN_SECRET_1='{LONE}'\n"));
	paste(&mut chat, &format!(" {LONE}"));
	assert!(asking(&chat).is_none(), "known: nothing to ask");
	assert_eq!(draft(&chat), "$TERN_SECRET_1 $TERN_SECRET_1");
}

#[test]
fn what_the_user_says_is_no_secret_goes_in_as_it_is_and_nothing_gets_it() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	paste(&mut chat, OTHER);
	press(&mut chat, &["escape"]);
	assert_eq!(draft(&chat), OTHER);
	assert_eq!(shells(&chat), "");
	// Text with no secret in it is pasted as ever.
	paste(&mut chat, " and a note about src/main.rs");
	assert!(asking(&chat).is_none());
	assert_eq!(draft(&chat), format!("{OTHER} and a note about src/main.rs"));
}

#[test]
fn the_secrets_of_one_paste_are_asked_about_one_after_the_other() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	paste(&mut chat, &format!("A={TOKEN}\nB={OTHER}\nC={TOKEN}"));
	assert!(asking(&chat).expect("the first").contains("(1/2)"));
	typed(&mut chat, "first");
	press(&mut chat, &["enter"]);
	let second = asking(&chat).expect("the second");
	assert!(second.contains("(2/2)") && second.contains("Anthropic API key"), "{second}");
	assert_eq!(draft(&chat), "", "held until every one is answered");
	press(&mut chat, &["down", "enter"]);
	assert!(asking(&chat).is_none());
	assert_eq!(draft(&chat), format!("A=$FIRST\nB={OTHER}\nC=$FIRST"));
}

#[test]
fn a_kept_secret_named_in_another_chats_prompt_is_given_to_its_agent_then() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat
		.app
		.secrets
		.give("DEPLOY_KEY", "s3cr3t-value", "API key", true)
		.expect("kept");
	let vault = chat.app.launch.secrets.clone();
	// Another chat of the same user: its own process's files, the one vault.
	let mut other = Chat::with(json!({"protocolVersion": 1}));
	let state = other.app.launch.state_dir.join("another");
	other.app.secrets = crate::secrets::Secrets::open(&state, vault);
	assert_eq!(shells(&other), "", "none it did not use");
	other
		.app
		.draft
		.composer
		.set("deploy with $DEPLOY_KEY to $HOME", None);
	press(&mut other, &["enter"]);
	let (texts, wire) = prompt(&other, 1);
	assert!(texts[0].contains("- $DEPLOY_KEY\n") && !texts[0].contains("HOME"), "{texts:?}");
	assert_eq!(shells(&other), "export DEPLOY_KEY='s3cr3t-value'\n");
	assert!(!wire.contains("s3cr3t-value"));

	// `/secrets` tells the names; forgetting one takes it from the agent.
	other.answer(Some("deploy with $DEPLOY_KEY to $HOME"), Ok(json!({"stopReason": "end_turn"})));
	other
		.app
		.draft
		.composer
		.set("/secrets forget $DEPLOY_KEY", None);
	press(&mut other, &["enter"]);
	assert!(other.app.secrets.kept_names().is_empty());
	assert_eq!(shells(&other), "");
}

#[test]
fn a_prompt_is_not_sent_without_the_key_pasted_into_it() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.types("use ");
	paste(&mut chat, LONE);
	// The Enter of who typed on without looking.
	chat.hit("enter");
	assert!(asking(&chat).is_some());
	assert_eq!(draft(&chat), "use ");
	press(&mut chat, &["enter", "enter"]);
	let (texts, _) = prompt(&chat, 1);
	assert_eq!(texts.last().map(String::as_str), Some("use $TERN_SECRET_1"));
}
