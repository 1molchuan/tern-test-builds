//! What the user types that only the agent's own interface has, and what the
//! chat offers to type.

use super::*;

/// A chat with built-in agent `id`, named `name`.
fn chat(id: &str, name: &str) -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = id.into();
	chat.app.launch.agent.name = name.into();
	chat
}

/// The hint the chat shows.
fn hint(chat: &Chat) -> String {
	let hint = chat.app.screen.hint.as_ref();
	hint.map_or_default(|hint| hint.text.clone())
}

/// The command `name` as the completion offers it.
fn offered(chat: &Chat, name: &str) -> Option<crate::overlays::completion::Command> {
	let commands = chat.app.all_commands();
	commands.into_iter().find(|command| command.name == name)
}

#[test]
fn a_command_of_the_agents_own_interface_costs_no_turn_unless_the_user_insists() {
	let mut chat = chat("claude", "Claude Code");
	chat.submit("/statusline show the branch", Delivery::FollowUp);
	assert!(chat.prompted(0).is_empty());
	assert!(hint(&chat).contains("//statusline"), "{}", hint(&chat));
	assert_eq!(chat.app.draft.composer.text, "/statusline show the branch", "to be sent so");
	chat.app.draft.composer.take();
	chat.submit("/statusline", Delivery::FollowUp);
	assert_eq!(chat.app.draft.composer.text, "", "there is nothing to lose");
	chat.submit("//statusline show the branch", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/statusline show the branch"]);
}

#[test]
fn a_command_the_agent_left_out_of_its_list_is_not_sent_as_a_message() {
	let mut chat = chat("claude", "Claude Code");
	chat.submit("/security-review", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/security-review"], "its list may still come");
	let mut chat = self::chat("claude", "Claude Code");
	chat.app.transcript.session.commands = ["init", "code-review"]
		.map(|name| acp::AvailableCommand::new(name, ""))
		.to_vec();
	chat.submit("/ship", Delivery::FollowUp);
	assert!(hint(&chat).contains("//ship"), "{}", hint(&chat));
	assert!(chat.prompted(0).is_empty());
	assert!(offered(&chat, "ship").is_none());
	assert!(offered(&chat, "doctor").is_some(), "it works, though it is never told of");
	// Another name of one it told of.
	chat.submit("/review", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/review"]);
}

/// What Enter on `line` makes of a chat with agent `id` that told of `told`.
fn entered(id: &str, told: &[&str], line: &str) -> Chat {
	let mut chat = chat(id, "The Agent");
	chat.app.transcript.session.commands = told
		.iter()
		.map(|name| acp::AvailableCommand::new(*name, ""))
		.collect();
	chat.app.draft.composer.set(line, None);
	chat.app.render(&mut chat.ui);
	let enter = tern_sdk::Input::Key(chord("enter"));
	chat.app.input(&mut chat.ui, enter);
	chat
}

#[test]
fn enter_runs_the_command_that_is_typed_not_one_like_it() {
	// In the list is only `/heapdump` with these letters.
	let chat = entered("claude", &["init"], "/app");
	assert!(hint(&chat).contains("//app"), "{}", hint(&chat));
	assert_eq!(chat.app.draft.composer.text, "");
	// Another name of `/rewind`, which Tern has; `/precise` has the letters.
	let chat = entered("claude", &["init"], "/undo");
	assert!(!chat.app.precise.on());
	assert_eq!(chat.app.draft.composer.text, "");
	let chat = entered("opencode", &["init", "resume_goal"], "/resume");
	assert_eq!(chat.app.draft.composer.text, "");
	// Tern's own, which this session has no use for.
	let chat = entered("claude", &["fork-lift"], "/fork");
	assert_eq!(chat.app.draft.composer.text, "");
	let chat = entered("claude", &["init"], "/setting");
	assert!(chat.app.overlays.contains("settings"));
	// Nothing is called so: Enter still completes it.
	let chat = entered("claude", &["init"], "/ini");
	assert_eq!(chat.app.draft.composer.text, "/init ");
}

#[test]
fn what_a_command_has_no_use_for_stays_in_the_composer() {
	let left = |line: &str| {
		let mut chat = chat("claude", "Claude Code");
		chat.app.transcript.session.config =
			serde_json::from_value(claude_options(false, false)).unwrap();
		chat.submit(line, Delivery::FollowUp);
		assert!(chat.prompted(0).is_empty(), "{line}");
		chat.app.draft.composer.text
	};
	for line in [
		"/ultracode audit the parser",
		"/fast fix this first",
		"/effort ultracode now audit",
		"/effort hard",
		"/model opus and then",
		"/mode plan the parser",
	] {
		assert_eq!(left(line), line);
	}
	assert_eq!(left("/new fix the parser"), "fix the parser");
	assert_eq!(left("/retry in short"), "in short");
	assert_eq!(left("/ultracode on"), "");
	assert_eq!(left("/effort ultracode off"), "");
}

#[test]
fn what_a_session_offers_is_not_denied_before_one_is_open() {
	let mut chat = Chat::opening();
	chat.app.launch.agent.id = "claude".into();
	let none = stencil_i18n::tr!("app_commands.no_session");
	let before = chat.app.transcript.items().len();
	for (line, left) in [
		("/model", ""),
		("/model opus", "/model opus"),
		("/effort ultracode", "/effort ultracode"),
		("/config", ""),
		("/fast", ""),
		("/precise model", ""),
	] {
		chat.app.screen.hint = None;
		chat.submit(line, Delivery::FollowUp);
		assert_eq!(hint(&chat), none, "{line}");
		assert_eq!(chat.app.draft.composer.text, left, "{line}");
		chat.app.draft.composer.take();
		let items = chat.app.transcript.items().len();
		assert_eq!(items, before, "{line}: nor does a notice say it lacks them");
	}
}

#[test]
fn another_name_of_a_command_goes_where_the_command_does() {
	let mut chat = chat("copilot", "Copilot");
	let told = vec![acp::AvailableCommand::new("allow-all", "")];
	chat.app.transcript.session.commands = told;
	chat.submit("/yolo on", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/yolo on"], "the agent told of it");
	// Tern has `/usage` itself, whatever the agent has of the name.
	let mut chat = self::chat("claude", "Claude Code");
	chat.app.transcript.session.commands = vec![acp::AvailableCommand::new("usage", "")];
	chat.submit("/cost", Delivery::FollowUp);
	assert!(chat.prompted(0).is_empty());
	assert!(chat.app.overlays.modal());
}

#[test]
fn a_command_typed_before_the_agents_list_may_be_the_users_own() {
	let mut chat = chat("opencode", "OpenCode");
	chat.submit("/update the deps", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/update the deps"], "its own takes no words");
	let mut chat = self::chat("opencode", "OpenCode");
	chat.submit("/update", Delivery::FollowUp);
	assert!(chat.app.overlays.contains("settings"));
}

#[test]
fn a_command_the_agent_dropped_goes_nowhere_even_where_it_tells_of_it() {
	let mut chat = chat("vibe", "Mistral Vibe");
	let told = ["leanstall", "compact"].map(|name| acp::AvailableCommand::new(name, ""));
	chat.app.transcript.session.commands = told.to_vec();
	chat.submit("/leanstall", Delivery::FollowUp);
	assert!(chat.prompted(0).is_empty());
	assert!(hint(&chat).contains("//leanstall"), "{}", hint(&chat));
	assert!(offered(&chat, "leanstall").is_none() && offered(&chat, "compact").is_some());
}

#[test]
fn a_draft_that_comes_back_outlives_the_window_emptying_what_it_sent() {
	let mut chat = chat("claude", "Claude Code");
	let draft = "/statusline ask #codex to check";
	let event = |chat: &mut Chat, event: Value| {
		let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
		chat.input.send(bytes).unwrap();
		let input = chat.ui.tern.next(Some(Duration::ZERO)).unwrap().unwrap();
		chat.app.input(&mut chat.ui, input);
	};
	chat.app.draft.composer.set(draft, None);
	chat.app.render(&mut chat.ui);
	let text = format!(
		"{draft}{}\nDelegate to the requested agent(s) using \"$TERN_EXE\" agents run",
		tern_mentions::INSTRUCTIONS
	);
	event(&mut chat, json!({"ev": "send", "sf": SURFACE, "id": INPUT_ID, "text": text}));
	assert_eq!(chat.app.draft.composer.text, draft);
	let len = draft.len();
	let empties = json!({"ev": "edit", "sf": SURFACE, "id": INPUT_ID, "from": 0, "to": len,
		"len": len, "text": "", "cursor": 0});
	event(&mut chat, empties.clone());
	assert_eq!(chat.app.draft.composer.text, draft);
	event(&mut chat, empties);
	assert_eq!(chat.app.draft.composer.text, "", "the next one is the user's");
}

#[test]
fn what_the_agent_tells_of_and_what_no_table_knows_go_to_it() {
	let mut chat = chat("claude", "Claude Code");
	chat.app.transcript.session.commands =
		vec![acp::AvailableCommand::new("statusline", "A skill of the user's")];
	chat.submit("/statusline", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/statusline"]);
	let mut chat = self::chat("claude", "Claude Code");
	chat.app.launch.agent.source = Source::Custom;
	chat.submit("/statusline", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["/statusline"], "another agent under the same id");
}

#[test]
fn terns_command_runs_in_place_of_the_agents_and_keeps_what_it_takes_no_part_of() {
	let mut chat = chat("claude", "Claude Code");
	chat.app.transcript.session.config = serde_json::from_value(json!([
		{"id":"mode", "name":"Mode", "category":"mode", "type":"select", "currentValue":"default",
		 "options":[{"value":"default","name":"Manual"},{"value":"plan","name":"Plan"}]},
	]))
	.unwrap();
	chat.submit("/plan tidy up the parser", Delivery::FollowUp);
	let set = &chat.wire(1)[0];
	assert_eq!(set["method"], "session/set_config_option");
	assert_eq!(set["params"]["value"], "plan");
	assert_eq!(chat.app.draft.composer.text, "tidy up the parser");

	let mut chat = self::chat("claude", "Claude Code");
	chat.submit("/permissions", Delivery::FollowUp);
	assert!(chat.app.overlays.contains("settings"));
	// Codex names it so where the session has no such speed.
	let mut chat = self::chat("codex", "Codex");
	chat.submit("/ultrafast", Delivery::FollowUp);
	assert!(hint(&chat).contains("/ultrafast"));
	assert!(chat.prompted(0).is_empty());
}

#[test]
fn the_completion_offers_what_works_here_with_its_arguments() {
	let mut chat = chat("codex", "Codex");
	chat.app.transcript.session.commands = vec![
		acp::AvailableCommand::new("goal", "Set a goal"),
		acp::AvailableCommand::new("review", "Review").input(
			acp::AvailableCommandInput::Unstructured(acp::UnstructuredCommandInput::new("what")),
		),
	];
	let goal = offered(&chat, "goal").unwrap();
	assert_eq!(goal.detail, "Set a goal", "the agent's own words in its language");
	assert_eq!(goal.args, "[<objective>|pause|resume|clear]");
	assert_eq!(goal.words, ["pause", "resume", "clear"]);
	assert_eq!(offered(&chat, "review").unwrap().args, "what");
	assert!(offered(&chat, "resume").is_some(), "Tern has it under another name");
	assert!(offered(&chat, "statusline").is_none());
	// Its own of a name of Tern's is offered where it does something else.
	chat.app.transcript.session.commands = ["mcp", "rename", "log"]
		.map(|name| acp::AvailableCommand::new(name, ""))
		.to_vec();
	assert!(offered(&chat, "/rename").is_none());
	assert!(offered(&chat, "/log").is_some());

	chat.app.transcript.session.config =
		serde_json::from_value(claude_options(false, false)).unwrap();
	let effort = offered(&chat, "effort").unwrap();
	assert!(effort.words.iter().any(|word| word == "ultracode"), "{:?}", effort.words);
	assert_eq!(offered(&chat, "fast").unwrap().args, "[on|off]");
}

#[test]
fn settings_open_on_the_page_or_the_words_asked_for() {
	let mut chat = chat("claude", "Claude Code");
	let shown = |chat: &mut Chat, line: &str| {
		chat.submit(line, Delivery::FollowUp);
		chat.app.render(&mut chat.ui);
		let page = chat.app.overlays.nodes().pop().unwrap();
		let props = page.props();
		(props["page"].clone(), props["query"].clone())
	};
	assert_eq!(shown(&mut chat, "/settings sandbox"), (json!("sandbox"), json!("")));
	assert_eq!(shown(&mut chat, "/settings ultracode").1, "ultracode");
	assert_eq!(shown(&mut chat, "/settings").1, "");
}
