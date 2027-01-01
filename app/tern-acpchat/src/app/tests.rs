use std::{
	io,
	path::{Path, PathBuf},
	process::Command,
	time::{Duration, Instant},
};

use jiff::Timestamp;
use serde_json::json;
use stencil_acp::{
	Event, RpcError,
	catalog::{Launch as Via, Source},
	ext::{QuotaStatus, SteerOutcome, cursor},
};
use tern_sdk::ui::Node;

use super::{
	agent::{claude_meta, client_caps, thinking},
	answers::advertised_name,
	commands::{Ran, log_name, log_text, next_mode, next_value},
	events::{owner, turn_is_ours},
	input::{Escape, Shortcut, escape, plan_outcome, shortcut},
	prompts::{
		Gate, Lane, decoded_len, enqueue, limit_images, preempted_end, run_status, settled_of, taken,
	},
	render::{legacy_current, placeholder},
	requests::{Cancel, Pending, Scope, Sheet, withdrawn_error},
	session::{
		By, Place, Preset, config_pick, legacy_find, list_request, mcp_for, merge_meta,
		pi_model_pick, place_of, saved_model, usable_dirs,
	},
	sign_in::{AuthNeed, auth_need, merge_methods},
	*,
};
use crate::{
	model::{Block, CardAction, Tone},
	overlay,
	transcript::End,
	view::dock::{self, Delivery, Dock},
};

mod btw;
mod carry;
mod diagnostics;
mod git;
mod modes;
mod news;
mod notes;
mod opencode;
mod panels;
mod picks;
mod reference;
mod restarts;
mod rewind;
mod secrets;
mod selection;
mod settings;
mod sheets;
mod shell;
mod titles;

/// `name` with modifiers (`"ctrl+r"`, `"shift+tab"`, a typed `"?"`).
fn chord(chord: &str) -> tern_sdk::Key {
	let mut key = tern_sdk::Key::default();
	let mut name = chord;
	while let Some((modifier, rest)) = name.split_once('+').filter(|(_, rest)| !rest.is_empty()) {
		match modifier {
			"ctrl" => key.ctrl = true,
			"alt" => key.alt = true,
			"shift" => key.shift = true,
			_ => break,
		}
		name = rest;
	}
	key.name = name.to_owned();
	if !(key.ctrl || key.alt) && name.chars().count() == 1 {
		key.text = Some(name.to_owned());
	}
	key
}

#[test]
fn claude_code_keys_reach_their_shortcuts() {
	for (keys, expected) in [
		("escape", Shortcut::Escape),
		("shift+tab", Shortcut::CycleThinking),
		("alt+m", Shortcut::CycleMode),
		("alt+up", Shortcut::Unqueue),
		("ctrl+enter", Shortcut::Steer),
		("ctrl+q", Shortcut::FollowUp),
		("ctrl+r", Shortcut::SearchHistory),
		("alt+p", Shortcut::PickModel),
		("alt+t", Shortcut::CycleThinking),
		("ctrl+o", Shortcut::ExpandAll),
		("ctrl+p", Shortcut::NextModel),
		("f5", Shortcut::Retry),
		("ctrl+t", Shortcut::Thinking),
		("ctrl+shift+o", Shortcut::Tools),
		("ctrl+g", Shortcut::EditOutside),
		("alt+shift+l", Shortcut::CopyLine),
		("alt+shift+c", Shortcut::CopyDraft),
		("alt+a", Shortcut::Agents),
		("alt+shift+t", Shortcut::Todos),
	] {
		for empty in [true, false] {
			assert_eq!(shortcut(&chord(keys), empty), Some(expected), "{keys}");
		}
	}
	// On an empty draft only: elsewhere Ctrl+D deletes and `?` types.
	assert_eq!(shortcut(&chord("ctrl+d"), true), Some(Shortcut::Quit));
	assert_eq!(shortcut(&chord("ctrl+d"), false), None);
	assert_eq!(shortcut(&chord("?"), true), Some(Shortcut::Help));
	assert_eq!(shortcut(&chord("?"), false), None);
	// The composer's own keys pass.
	for keys in ["enter", "ctrl+j", "ctrl+_", "tab", "up", "a", "/", "@", "!", "#"] {
		assert_eq!(shortcut(&chord(keys), true), None, "{keys}");
	}
}

#[test]
fn esc_stops_a_turn_and_clears_a_draft_only_on_a_second_press() {
	assert_eq!(escape(true, true, true), Escape::Stop);
	assert_eq!(escape(true, false, false), Escape::Stop);
	assert_eq!(escape(false, true, false), Escape::Arm);
	assert_eq!(escape(false, true, true), Escape::Clear);
	assert_eq!(escape(false, false, false), Escape::Arm);
	assert_eq!(escape(false, false, true), Escape::Rewind);
}

#[test]
fn alt_m_cycles_claudes_modes_through_plan_and_wraps() {
	let modes: acp::SessionModeState = serde_json::from_value(json!({
		"currentModeId": "default",
		"availableModes": [
			{"id": "default", "name": "Default"},
			{"id": "acceptEdits", "name": "Accept Edits"},
			{"id": "plan", "name": "Plan Mode"},
			{"id": "bypassPermissions", "name": "Bypass Permissions"},
		],
	}))
	.expect("modes");
	let next = |current| next_mode(&modes, current).0.to_string();
	assert_eq!(next(Some("acceptEdits")), "plan");
	assert_eq!(next(Some("bypassPermissions")), "default");
	assert_eq!(next(None), "default");
}

#[test]
fn codex_persistent_is_picked_only_when_the_agent_offers_it() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.id = "codex".to_owned();
	let option = |levels: &[&str]| {
		let choices: Vec<_> = levels
			.iter()
			.map(|level| json!({"value": level, "name": level}))
			.collect();
		serde_json::from_value(json!([{
			"id": "reasoning_effort", "name": "Reasoning effort", "category": "thought_level",
			"type": "select", "currentValue": "ultra", "options": choices
		}]))
		.unwrap()
	};
	chat.app.transcript.session.config = option(&["high", "ultra"]);
	chat.app.pick_effort("persistent");
	assert!(
		chat
			.app
			.requests
			.ids(|p| matches!(p, Pending::SetConfig { .. }))
			.is_empty()
	);
	chat.app.transcript.session.config = option(&["high", "ultra", "persistent"]);
	chat.app.pick_effort("persistent");
	let sent = chat.wire(1);
	assert_eq!(sent[0]["params"]["configId"], "reasoning_effort");
	assert_eq!(sent[0]["params"]["value"], "persistent");
}

/// Claude Code's options on a model with Fast mode, `fast` and `ultracode` as
/// told.
fn claude_options(fast: bool, ultracode: bool) -> Value {
	json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "fable", "options": [{"value": "fable", "name": "Fable 5.2"}]},
		{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
			"currentValue": "high", "options": [
				{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
		{"id": "fast", "name": "Fast mode", "category": "speed", "type": "boolean",
			"currentValue": fast},
		{"id": "ultracode", "name": "Ultracode", "category": "model_config", "type": "boolean",
			"currentValue": ultracode},
	])
}

/// Codex's speeds, `current` on.
fn codex_speeds(current: &str) -> Value {
	json!([{"id": "fast-mode", "name": "Speed", "category": "speed", "type": "select",
		"currentValue": current, "options": [{"value": "off", "name": "Standard"},
			{"value": "fast", "name": "Fast"}, {"value": "ultrafast", "name": "Ultrafast"}]}])
}

#[test]
fn an_agents_speeds_and_ultracode_are_commands_that_set_its_options() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let mut asked = 0;
	let mut run = |options: Value, line: &str| {
		chat.app.transcript.session.config = serde_json::from_value(options).unwrap();
		chat.submit(line, Delivery::FollowUp);
		let sent = chat
			.app
			.requests
			.ids(|p| matches!(p, Pending::SetConfig { .. }))
			.len();
		assert!(chat.prompted(0).is_empty(), "{line} is no prompt");
		if sent == asked {
			return None;
		}
		asked = sent;
		let last = chat.wire(sent).pop().unwrap();
		Some((last["params"]["configId"].clone(), last["params"]["value"].clone()))
	};
	let set = |id: &str, value: Value| Some((json!(id), value));
	let claude = |fast, ultracode| claude_options(fast, ultracode);
	assert_eq!(run(claude(false, false), "/fast"), set("fast", json!(true)));
	assert_eq!(run(claude(true, false), "/fast"), set("fast", json!(false)));
	assert_eq!(run(claude(true, false), "/fast on"), None);
	assert_eq!(run(claude(true, false), "/fast please"), None);
	assert_eq!(run(claude(false, false), "/ultracode on"), set("ultracode", json!(true)));
	// Claude Code's own way of writing it turns it on, never the other way.
	assert_eq!(run(claude(false, false), "/effort ultracode"), set("ultracode", json!(true)));
	assert_eq!(run(claude(false, true), "/effort ultracode"), None);
	assert_eq!(run(claude(false, true), "/effort ultracode off"), set("ultracode", json!(false)));
	assert_eq!(run(claude(false, true), "/effort low"), set("effort", json!("low")));

	assert_eq!(run(codex_speeds("off"), "/ultrafast"), set("fast-mode", json!("ultrafast")));
	// Codex's own does the same: the speed that is on goes back to Standard.
	assert_eq!(run(codex_speeds("fast"), "/fast"), set("fast-mode", json!("off")));
	assert_eq!(run(codex_speeds("fast"), "/ultrafast off"), None);
}

#[test]
fn an_option_the_agent_refuses_goes_back_to_where_it_was() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.transcript.session.config =
		serde_json::from_value(claude_options(false, false)).unwrap();
	chat.submit("/fast", Delivery::FollowUp);
	let fast = |chat: &Chat| {
		let toggles = crate::config::toggles(&chat.app.transcript.session.config);
		toggles.iter().any(|toggle| toggle.is("fast") && toggle.on)
	};
	assert!(fast(&chat), "shown at once");
	let refusal = RpcError::new(RpcError::INTERNAL, "Fast mode requires usage credits");
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), Err(refusal));
	assert!(!fast(&chat));
}

#[test]
fn the_commands_of_switches_are_listed_only_while_the_agent_has_them() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let listed = |chat: &Chat, name: &str| {
		let commands = chat.app.all_commands();
		let command = commands.into_iter().find(|c| c.name == name)?;
		Some(command.value)
	};
	assert_eq!(listed(&chat, "fast"), None);
	chat.app.transcript.session.config =
		serde_json::from_value(claude_options(true, false)).unwrap();
	assert_eq!(listed(&chat, "fast"), Some(Some("on".into())));
	assert_eq!(listed(&chat, "ultracode"), Some(Some("off".into())));
	assert_eq!(listed(&chat, "ultrafast"), None);
}

#[test]
fn the_model_chip_marks_the_speed_and_names_ultracode_while_they_are_on() {
	/// The keys of the marks between the chip's name and its chevron.
	fn marks(chat: &mut Chat, options: Value) -> Vec<Value> {
		fn chip(nodes: &[Node<Msg>]) -> Option<&Node<Msg>> {
			nodes.iter().find_map(|node| {
				let role = node.props().get("role").and_then(Value::as_str);
				if role == Some("omp.composer.model") {
					return Some(node);
				}
				chip(node.child_nodes())
			})
		}
		chat.app.transcript.session.config = serde_json::from_value(options).unwrap();
		let dock = chat.dock();
		let parts = chip(&dock).expect("the model chip").child_nodes();
		let keys: Vec<Value> = parts
			.iter()
			.map(|part| part.props()["key"].clone())
			.collect();
		let at = |key: &str| keys.iter().position(|k| k == key).expect("a part");
		keys[at("name") + 1..at("chev")].to_vec()
	}
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	assert!(marks(&mut chat, claude_options(false, false)).is_empty());
	assert_eq!(marks(&mut chat, claude_options(true, true)), ["fast", "ultracode-dot", "ultracode"]);
	assert!(marks(&mut chat, codex_speeds("off")).is_empty());
	assert_eq!(marks(&mut chat, codex_speeds("ultrafast")), ["fast-mode=ultrafast"]);
}

#[test]
fn stepping_through_the_levels_passes_over_persistent() {
	let options = |current: &str| -> Vec<acp::SessionConfigOption> {
		let levels = ["high", "ultra", "persistent"].map(|id| json!({"value": id, "name": id}));
		serde_json::from_value(json!([{"id": "effort", "name": "Effort",
			"category": "thought_level", "type": "select", "currentValue": current,
			"options": levels}]))
		.expect("options")
	};
	let next = |current: &str| {
		let level = acp::SessionConfigOptionCategory::ThoughtLevel;
		next_value(&options(current), &level).map(|(_, value)| value.0.to_string())
	};
	assert_eq!(next("high").as_deref(), Some("ultra"));
	assert_eq!(next("ultra").as_deref(), Some("high"));
	assert_eq!(next("persistent").as_deref(), Some("high"));
}

#[test]
fn pasted_pictures_follow_the_caret_into_the_prompt_and_back_into_the_editor() {
	let mut chat = Chat::with(
		json!({"protocolVersion":1, "agentCapabilities":{"promptCapabilities":{"image":true}}}),
	);
	chat.app.draft.composer.set("看🦀然后解释", Some(3));
	for packet in [
		"type=read:status=OK",
		"type=read:status=DATA:mime=Lg==;aW1hZ2UvcG5n",
		"type=read:status=DONE",
		"type=read:status=OK",
		"type=read:status=DATA:mime=aW1hZ2UvcG5n;iVBORw==",
		"type=read:status=DONE",
	] {
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Clipboard(packet.as_bytes().to_vec()));
	}
	let draft = "看🦀\u{f03e} #1 然后解释";
	assert_eq!(chat.app.draft.composer.text, draft);
	let dock = chat.dock();
	fn editor(node: &Node<Msg>) -> Option<&Node<Msg>> {
		if node.kind() == "editor" {
			return Some(node);
		}
		node.child_nodes().iter().find_map(editor)
	}
	let input = dock.iter().find_map(editor).unwrap();
	let mark = &input.props()["decor"][0];
	assert_eq!((&mark["from"], &mark["to"], &mark["atom"]), (&json!(3), &json!(7), &json!(true)));
	chat.app.send_draft(&mut chat.ui, Delivery::Interrupt);
	let sent = chat.wire(1);
	let blocks = &sent[0]["params"]["prompt"];
	assert_eq!(blocks[0]["text"], "看🦀");
	assert_eq!(blocks[1]["data"], "iVBORw==");
	assert_eq!(blocks[2]["text"], " 然后解释");
	let transcript = &chat.app.transcript;
	let user = transcript
		.items()
		.iter()
		.find_map(|item| match &item.entry {
			Entry::User(user) => Some(user),
			_ => None,
		})
		.unwrap();
	assert_eq!(user.text, draft);
	let editor = &mut chat.app.draft.composer;
	editor.restore(&user.text, user.sent.clone());
	let (_, _, key, _) = editor.pictures().next().unwrap();
	editor.detach(key);
	assert_eq!(editor.text, "看🦀然后解释");
	editor.undo();
	assert_eq!(editor.text, draft);
	assert_eq!(editor.pictures().count(), 1);
}

#[test]
fn a_watched_task_resumes_in_the_background_with_the_draft_still_editable() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let composer = &mut chat.app.draft.composer;
	composer.set("still writing", None);
	composer.paste_attachment(crate::composer::Attachment::new(vec![1], "image/png".into()));
	let draft = composer.text.clone();
	chat.app.render(&mut chat.ui);
	let text =
		"[tern wake abcdef012345] News\n- task (012345abcdef): completed\n\"$TERN_EXE\" agents read";
	let event = json!({"ev":"send","sf":SURFACE,"id":INPUT_ID,"text":text});
	chat
		.input
		.send(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes())
		.unwrap();
	let input = chat.ui.tern.next(Some(Duration::ZERO)).unwrap().unwrap();
	chat.app.input(&mut chat.ui, input);
	assert_eq!(chat.prompted(1), [text]);
	assert_eq!(chat.app.draft.composer.text, draft);
	assert_eq!(chat.app.draft.composer.pictures().count(), 1);
	assert_eq!(chat.app.transcript.prompts().count(), 0);
}

#[test]
fn a_word_from_an_agent_it_started_waits_for_the_turn() {
	// The agent takes no steers: a message of its user's would stop the turn.
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.draft.composer.set("still writing", None);
	chat.app.render(&mut chat.ui);
	let send = |chat: &mut Chat, text: &str| {
		let event = json!({"ev":"send","sf":SURFACE,"id":INPUT_ID,"text":text});
		chat
			.input
			.send(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes())
			.unwrap();
		let input = chat.ui.tern.next(Some(Duration::ZERO)).unwrap().unwrap();
		chat.app.input(&mut chat.ui, input);
	};
	send(&mut chat, "work");
	assert_eq!(chat.prompted(1), ["work"]);
	let word = "[tern message 0123] From an agent\n\nwhich branch?";
	send(&mut chat, word);
	let turn = chat.app.prompts.turn.as_ref().expect("the turn goes on");
	assert!(!turn.stopping);
	let waits: Vec<&str> = chat
		.app
		.prompts
		.queue
		.iter()
		.map(|q| q.text.as_str())
		.collect();
	assert_eq!((waits, chat.app.draft.composer.text.as_str()), (vec![word], "still writing"));
}

#[test]
fn shift_tab_steps_the_thought_level_and_leaves_other_options() {
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "opus", "options": [{"value": "sonnet", "name": "Sonnet"}, {"value": "opus", "name": "Opus"}]},
		{"id": "effort", "name": "Thinking", "category": "thought_level", "type": "select",
			"currentValue": "high", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
	]))
	.expect("config");
	let (id, value) =
		next_value(&config, &acp::SessionConfigOptionCategory::ThoughtLevel).expect("a level");
	assert_eq!((&*id.0, &*value.0), ("effort", "low"));
	assert_eq!(next_value(&config, &acp::SessionConfigOptionCategory::Mode), None);
}

#[test]
fn spawns_on_the_open_or_opening_session_are_root_others_nest() {
	let (open, child) = (acp::SessionId::new("sess-P"), acp::SessionId::new("a7f3c2"));
	assert_eq!(owner(&open, Some(&open), None), None);
	assert_eq!(owner(&child, Some(&open), None), Some("a7f3c2"));
	// A load replays the opening session's spawns before it is adopted.
	assert_eq!(owner(&open, None, Some(&open)), None);
	assert_eq!(owner(&child, Some(&child), Some(&open)), None);
	assert_eq!(owner(&child, None, Some(&open)), Some("a7f3c2"));
	// A session being created has no id yet: its spawns are root.
	assert_eq!(owner(&child, None, None), None);
}

#[test]
fn only_injected_and_started_turns_keep_a_steer_out_of_the_queue() {
	let outcome = |result: Value| SteerOutcome::parse(&result);
	assert!(taken(outcome(json!({"outcome": "injected"}))));
	assert!(taken(outcome(json!({"outcome": "startedNewTurn"}))));
	assert!(!taken(outcome(json!({"outcome": "promptRequired", "reason": "noRunningTurn"}))));
	assert!(!taken(outcome(json!({"outcome": "failed"}))));
	assert!(!taken(outcome(json!({}))));
	assert!(!taken(None));
}

/// A gate with a session, an idle agent that takes steers.
const IDLE: Gate = Gate {
	session:  true,
	settling: false,
	turn:     false,
	stopping: false,
	steering: false,
	steers:   true,
	owed:     false,
	held:     false,
};

#[test]
fn an_unanswered_steer_holds_every_submission_and_the_queue() {
	let running = Gate { turn: true, ..IDLE };
	assert_eq!(running.lane(Delivery::Interrupt), Lane::Steer);
	// A second steer, or a prompt after the turn ended, would overtake
	// the first if it were refused.
	assert_eq!(Gate { steering: true, ..running }.lane(Delivery::Interrupt), Lane::Queue);
	assert_eq!(Gate { steering: true, ..IDLE }.lane(Delivery::Interrupt), Lane::Queue);
	assert!(!Gate { steering: true, ..IDLE }.drains());
	assert!(IDLE.drains());
	assert_eq!(IDLE.lane(Delivery::Interrupt), Lane::Prompt);
}

#[test]
fn ctrl_enter_interrupts_a_running_turn_and_a_follow_up_waits_for_it() {
	let running = Gate { turn: true, ..IDLE };
	let plain = Gate { steers: false, ..running };
	// Without steering the turn stops so the prompt goes next.
	assert_eq!(plain.lane(Delivery::Interrupt), Lane::Interrupt);
	// A turn already stopping isn't stopped again.
	assert_eq!(Gate { stopping: true, ..plain }.lane(Delivery::Interrupt), Lane::Queue);
	assert_eq!(Gate { stopping: true, ..running }.lane(Delivery::Interrupt), Lane::Queue);
	// A follow-up neither steers nor stops the turn, and starts one when idle.
	assert_eq!(running.lane(Delivery::FollowUp), Lane::Queue);
	// One the agent can't take as a steer waits without stopping the turn.
	assert_eq!(Gate { held: true, ..running }.lane(Delivery::Interrupt), Lane::Queue);
	assert_eq!(Gate { held: true, ..plain }.lane(Delivery::Interrupt), Lane::Interrupt);
	assert_eq!(Gate { held: true, ..IDLE }.lane(Delivery::Interrupt), Lane::Prompt);
	assert_eq!(plain.lane(Delivery::FollowUp), Lane::Queue);
	assert_eq!(IDLE.lane(Delivery::FollowUp), Lane::Prompt);
	assert!(!running.drains());
	assert_eq!(Gate { session: false, ..IDLE }.lane(Delivery::Interrupt), Lane::Queue);
	assert!(!Gate { session: false, ..IDLE }.drains());
}

#[test]
fn whitespace_only_input_keeps_the_draft_and_running_queue() {
	for text in ["   ", "\t \n", "\u{a0}\u{2003}"] {
		for path in ["enter", "ctrl+enter", "native-send"] {
			let mut chat = Chat::agy();
			chat.submit("working", Delivery::Interrupt);
			assert_eq!(chat.sent(1), ["session/prompt"]);
			chat.submit("next", Delivery::FollowUp);
			chat.app.draft.composer.set(text, None);
			chat.app.render(&mut chat.ui);
			match path {
				"native-send" => {
					let event = json!({
						"ev": "send", "sf": SURFACE, "id": "dock.composer.editor.line.input", "text": text,
					});
					let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
					chat.input.send(bytes).expect("the terminal");
					let input = chat
						.ui
						.tern
						.next(Some(Duration::ZERO))
						.expect("reading the terminal")
						.expect("the send");
					chat.app.input(&mut chat.ui, input);
				},
				_ => {
					chat
						.app
						.input(&mut chat.ui, tern_sdk::Input::Key(chord(path)));
				},
			}
			assert_eq!(chat.app.draft.composer.text, text, "{path}");
			assert!(
				!chat
					.app
					.prompts
					.turn
					.as_ref()
					.expect("running turn")
					.stopping,
				"{path}"
			);
			assert_eq!(texts(&chat.app.prompts.queue), ["next"], "{path}");
		}
	}
}

#[test]
fn the_idle_send_button_leaves_whitespace_in_the_draft() {
	const SEND: &str = "dock.composer.editor.bar.send";
	let mut chat = Chat::agy();
	let whitespace = " \u{a0}\u{2003}";
	chat.app.draft.composer.set(whitespace, None);
	chat.act(SEND, "click", Value::Null);
	assert_eq!(chat.app.draft.composer.text, whitespace);
	assert!(chat.app.prompts.turn.is_none());

	chat.app.draft.composer.set("do work", None);
	chat.act(SEND, "click", Value::Null);
	assert_eq!(chat.wire(1)[0]["params"]["prompt"][0]["text"], "do work");
}

#[test]
fn a_native_send_with_other_text_leaves_the_stored_draft() {
	let mut chat = Chat::agy();
	chat.submit("working", Delivery::Interrupt);
	assert_eq!(chat.sent(1), ["session/prompt"]);
	chat.app.draft.composer.set("stored draft", None);
	chat.app.render(&mut chat.ui);
	let event = json!({
		"ev": "send", "sf": SURFACE, "id": "dock.composer.editor.line.input",
		"text": "send this instead",
	});
	chat
		.input
		.send(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes())
		.expect("the terminal");
	let input = chat
		.ui
		.tern
		.next(Some(Duration::ZERO))
		.expect("reading the terminal")
		.expect("the send");
	chat.app.input(&mut chat.ui, input);
	assert_eq!(chat.app.draft.composer.text, "stored draft");
	let sent = chat.wire(2);
	assert_eq!(sent[1]["params"]["prompt"][0]["text"], "send this instead");
}

#[test]
fn only_a_truly_empty_ctrl_enter_advances_the_running_queue() {
	let mut chat = Chat::agy();
	chat.submit("working", Delivery::Interrupt);
	assert_eq!(chat.sent(1), ["session/prompt"]);
	chat.submit("next", Delivery::FollowUp);
	chat.submit(" \u{a0}\u{2003}", Delivery::Interrupt);
	assert!(
		!chat
			.app
			.prompts
			.turn
			.as_ref()
			.expect("running turn")
			.stopping
	);
	assert_eq!(texts(&chat.app.prompts.queue), ["next"]);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("ctrl+enter")));
	assert_eq!(chat.sent(2), ["session/prompt", "session/cancel"]);
	assert!(
		chat
			.app
			.prompts
			.turn
			.as_ref()
			.expect("running turn")
			.stopping
	);
	assert_eq!(texts(&chat.app.prompts.queue), ["next"]);
	chat.answer(Some("working"), Ok(json!({"stopReason": "cancelled"})));
	let sent = chat.wire_until(|sent| {
		sent
			.iter()
			.filter(|m| m["method"] == "session/prompt")
			.count()
			== 2
	});
	let prompts: Vec<&Value> = sent
		.iter()
		.filter(|m| m["method"] == "session/prompt")
		.collect();
	assert_eq!(prompts[1]["params"]["prompt"][0]["text"].as_str(), Some("next"));
	assert!(texts(&chat.app.prompts.queue).is_empty());
}

#[test]
fn text_and_image_only_drafts_still_send_from_the_composer() {
	for image in [false, true] {
		let mut chat = Chat::with(json!({
			"protocolVersion": 1,
			"agentCapabilities": {"promptCapabilities": {"image": true}},
		}));
		chat
			.app
			.draft
			.composer
			.set(if image { "   " } else { "do work" }, None);
		if image {
			chat
				.app
				.draft
				.composer
				.attach(crate::composer::Attachment::new(vec![1, 2], "image/png".to_owned()));
		}
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
		let sent =
			chat.wire_until(|messages| messages.iter().any(|m| m["method"] == "session/prompt"));
		let prompt = &sent
			.iter()
			.find(|m| m["method"] == "session/prompt")
			.expect("a prompt")["params"]["prompt"];
		let content = prompt.as_array().expect("content blocks");
		if image {
			assert!(
				content.iter().any(|b| b["type"] == "image"
					&& b["data"] == "AQI="
					&& b["mimeType"] == "image/png")
			);
		} else {
			assert!(
				content
					.iter()
					.any(|b| b["type"] == "text" && b["text"] == "do work")
			);
		}
		assert!(chat.app.draft.composer.text.is_empty());
		assert!(chat.app.draft.composer.attachments().is_empty());
	}
}

/// A steer of `prompt` out with the agent, `before` prompts queued ahead.
fn steer(prompt: Queued, before: usize) -> Steer {
	Steer {
		prompt,
		images: Vec::new(),
		media: Vec::new(),
		pastes: Vec::new(),
		sent: Vec::new(),
		before,
	}
}

/// A queued prompt `text` without images, sent with Ctrl+Enter.
fn queued(text: &str) -> Queued {
	Queued {
		text:        text.to_owned(),
		attachments: Vec::new(),
		delivery:    Delivery::Interrupt,
		held:        false,
		own:         None,
	}
}

/// A queued follow-up `text` without images, sent with Enter.
fn follow_up(text: &str) -> Queued {
	Queued { delivery: Delivery::FollowUp, ..queued(text) }
}

#[test]
fn prompts_that_interrupt_queue_ahead_of_follow_ups() {
	let mut queue = Vec::new();
	enqueue(&mut queue, follow_up("X"));
	enqueue(&mut queue, queued("A"));
	enqueue(&mut queue, follow_up("Y"));
	enqueue(&mut queue, queued("B"));
	assert_eq!(texts(&queue), ["A", "B", "X", "Y"]);
	// A refused steer goes back among them, never behind a follow-up.
	steer(queued("S"), 4).requeue(&mut queue);
	assert_eq!(texts(&queue), ["A", "B", "S", "X", "Y"]);
}

/// The queue's texts, in order.
fn texts(queue: &[Queued]) -> Vec<&str> {
	queue.iter().map(|q| q.text.as_str()).collect()
}

#[test]
fn a_refused_steer_requeues_between_earlier_and_later_submissions() {
	// X was queued before steer A; B and C while A was out.
	let mut queue = vec![queued("X"), queued("B"), queued("C")];
	steer(queued("A"), 1).requeue(&mut queue);
	assert_eq!(texts(&queue), ["X", "A", "B", "C"]);
	// Nothing queued before it: it goes first.
	let mut queue = vec![queued("B")];
	steer(queued("A"), 0).requeue(&mut queue);
	assert_eq!(texts(&queue), ["A", "B"]);
	// Earlier prompts pulled back out: it never lands past the end.
	let mut queue = Vec::new();
	steer(queued("A"), 2).requeue(&mut queue);
	assert_eq!(texts(&queue), ["A"]);
}

#[test]
fn a_withdrawn_or_cancelled_url_sheet_past_continue_gets_nothing_more() {
	let answered = Sheet::Link { elicitation: "e1".to_owned(), answered: true };
	assert!(!answered.owed());
	assert_eq!(answered.cancelled(), None);
	let open = Sheet::Link { elicitation: "e1".to_owned(), answered: false };
	assert!(open.owed());
	assert_eq!(open.cancelled(), Some(json!({"action": "cancel"})));
	assert_eq!(Sheet::Ask.cancelled(), Some(json!({"action": "cancel"})));
}

#[test]
fn cancelled_sheets_answer_in_their_requests_shape() {
	assert_eq!(Sheet::Permission.cancelled(), Some(json!({"outcome": {"outcome": "cancelled"}})));
	assert_eq!(Sheet::CursorAsk.cancelled(), Some(cursor::AskOutcome::Cancelled.to_result()));
	let plan = Sheet::Plan { tool_call: "t1".to_owned() };
	assert_eq!(plan.cancelled(), Some(cursor::PlanOutcome::Cancelled.to_result()));
	assert_eq!(withdrawn_error().code, -32800);
}

#[test]
fn esc_ends_its_sessions_requests_and_its_prompts_only() {
	let session =
		Scope::of(&acp::ElicitationSessionScope::new(acp::SessionId::new("sess-A")).into());
	assert_eq!(session, Scope::Session("sess-A".to_owned()));
	let request = Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Number(7)).into());
	assert_eq!(request, Scope::Request(7));
	let named =
		Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Str("x".into())).into());
	assert_eq!(named, Scope::Unscoped);

	let esc = Cancel { session: Some("sess-A"), requests: &[7] };
	assert!(session.ends(&esc));
	assert!(request.ends(&esc));
	assert!(Scope::Turn.ends(&esc));
	assert!(!Scope::Unscoped.ends(&esc));
	let other = Cancel { session: Some("sess-B"), requests: &[8] };
	assert!(!session.ends(&other));
	assert!(!request.ends(&other));
	// Withdrawing a request of ours ends only what it scopes, not the turn.
	let withdrawn = Cancel { session: None, requests: &[7] };
	assert!(request.ends(&withdrawn));
	assert!(!session.ends(&withdrawn));
	assert!(!Scope::Turn.ends(&withdrawn));
}

#[test]
fn an_approval_closes_once_its_call_settles_without_an_answer() {
	/// A subagent's call: its conversation id, then the call's.
	const CALL: &str = "3b3f949c-742c-4ba1-92fc-0f589485e94a:call_RC";
	let mut chat = Chat::agy();
	chat.submit("Check the exit code", Delivery::Interrupt);
	chat.asks(1, CALL, "echo sub-ok; exit 3");
	chat.asks(2, "call_LS", "ls");
	let mut asks_after = |session: &str, call: &str, status: &str| {
		chat.asks_after(
			session,
			json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": status}),
		)
	};
	let first = Some("echo sub-ok; exit 3".to_owned());
	assert_eq!(asks_after("s1", CALL, "pending"), first);
	assert_eq!(asks_after("s1", "call_RF", "failed"), first, "another call");
	assert_eq!(asks_after("child", CALL, "failed"), first, "another session's call");
	// What agy 1.6.3 sends after 60 seconds without an answer.
	assert_eq!(asks_after("s1", CALL, "in_progress"), first);
	assert_eq!(asks_after("s1", CALL, "failed").as_deref(), Some("ls"), "the next approval");
	assert_eq!(chat.wire(2)[1], cancelled(1));
}

#[test]
fn a_queued_approval_ends_with_its_call_and_a_retry_asks_again() {
	let mut chat = Chat::agy();
	chat.submit("Check the exit code", Delivery::Interrupt);
	chat.asks(1, "call_RC", "echo sub-ok; exit 3");
	chat.asks(2, "call_LS", "ls");
	let first = Some("echo sub-ok; exit 3".to_owned());
	// The one behind it ends, reported as a whole call.
	let done = |call: &str| json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": call, "status": "completed"});
	assert_eq!(chat.asks_after("s1", done("call_LS")), first);
	let update = |status: &str| json!({"sessionUpdate": "tool_call_update", "toolCallId": "call_RC", "status": status});
	assert_eq!(chat.asks_after("s1", update("failed")), None, "`ls` doesn't show up later");
	// Tried again, the call asks again: that it failed before doesn't count.
	chat.asks(3, "call_RC", "echo sub-ok; exit 3");
	assert_eq!(chat.asks_after("s1", update("in_progress")), first);
	assert_eq!(chat.asks_after("s1", done("call_RC")), None);
	assert_eq!(chat.wire(4)[1..], [2, 1, 3].map(cancelled));
}

/// The answer to request `id` that no longer needs one.
fn cancelled(id: u64) -> Value {
	json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
}

#[test]
fn mcp_servers_go_by_the_agents_transports() {
	let servers = vec![
		acp::McpServer::Stdio(acp::McpServerStdio::new("files", "/usr/bin/mcp-files")),
		acp::McpServer::Http(acp::McpServerHttp::new("docs", "https://mcp.example/docs")),
		acp::McpServer::Sse(acp::McpServerSse::new("events", "https://mcp.example/sse")),
	];
	// Goose and Kimi: HTTP only.
	let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new().http(true));
	assert_eq!(kept, servers[..2]);
	assert_eq!(skipped, ["events"]);
	// Vibe: none, stdio still goes.
	let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new());
	assert_eq!(kept, servers[..1]);
	assert_eq!(skipped, ["docs", "events"]);
	let both = acp::McpCapabilities::new().http(true).sse(true);
	let (kept, skipped) = mcp_for(&servers, &both);
	assert_eq!(kept, servers);
	assert!(skipped.is_empty());
}

#[test]
fn only_existing_absolute_directories_are_added() {
	let tmp = std::env::temp_dir();
	let missing = tmp.join("tern-acp-no-such-dir-4f1c");
	let relative = PathBuf::from("relative/dir");
	let dirs = vec![tmp.clone(), relative.clone(), missing.clone()];
	let (kept, skipped) = usable_dirs(&dirs);
	assert_eq!(kept, [tmp]);
	assert_eq!(skipped, [&relative, &missing]);
}

#[test]
fn auth_errors_and_gooses_missing_provider_open_the_sign_in_sheet() {
	let err = |code: i64, message: &str| RpcError { code, message: message.to_owned(), data: None };
	assert_eq!(
		auth_need(&err(-32000, "This client is no longer supported for Gemini Code Assist")),
		AuthNeed::SignIn
	);
	assert_eq!(
		auth_need(&err(
			-32603,
			"Failed to resolve provider: Configuration value not found: GOOSE_PROVIDER"
		)),
		AuthNeed::Configure
	);
	assert_eq!(auth_need(&err(-32603, "Internal error")), AuthNeed::None);
	assert_eq!(auth_need(&err(-32602, "Failed to resolve provider")), AuthNeed::None);
}

#[test]
fn images_past_the_agents_limits_stay_behind() {
	// `bytes` a multiple of 3: unpadded base64.
	let image = |bytes: usize| {
		acp::ContentBlock::Image(acp::ImageContent::new("AAAA".repeat(bytes / 3), "image/png"))
	};
	assert_eq!(decoded_len("AAAA"), 3);
	assert_eq!(decoded_len("AAA="), 2);
	assert_eq!(decoded_len("AA=="), 1);
	let blocks = vec![
		acp::ContentBlock::Text(acp::TextContent::new("look")),
		image(9),
		image(99),
		image(21),
		image(30),
	];
	let limits = ext::ImageLimits { max_bytes: Some(50), max_images: Some(2) };
	let mut prompt = crate::prompt::Prompt {
		blocks,
		images: vec![None, Some("large".into()), Some("kept".into()), Some("extra".into())],
		dropped: 0,
		media: Vec::new(),
		typed: Vec::new(),
		pastes: Vec::new(),
	};
	assert_eq!(limit_images(&mut prompt, &limits), 2);
	assert_eq!(prompt.images, [None, Some("kept".into())]);
	let blocks = prompt.blocks;
	let kept: Vec<u64> = blocks
		.iter()
		.filter_map(|b| match b {
			acp::ContentBlock::Image(i) => Some(decoded_len(&i.data)),
			_ => None,
		})
		.collect();
	assert_eq!(kept, [9, 21]);
	assert_eq!(blocks.len(), 3);
	let mut free = crate::prompt::Prompt {
		blocks:  vec![image(9_999)],
		images:  vec![None],
		dropped: 0,
		media:   Vec::new(),
		typed:   Vec::new(),
		pastes:  Vec::new(),
	};
	assert_eq!(limit_images(&mut free, &ext::ImageLimits::default()), 0);
}

#[test]
fn a_plan_sheets_answer_reads_back_as_its_outcome() {
	for outcome in [
		cursor::PlanOutcome::Accepted,
		cursor::PlanOutcome::Rejected(Some("smaller steps".to_owned())),
		cursor::PlanOutcome::Rejected(None),
		cursor::PlanOutcome::Cancelled,
	] {
		assert_eq!(plan_outcome(&outcome.to_result()), outcome);
	}
	assert_eq!(plan_outcome(&json!({})), cursor::PlanOutcome::Cancelled);
}

#[test]
fn launch_options_pick_config_values_by_id_then_name() {
	// Antigravity's: models without their thinking levels, which a level
	// option of its own picks.
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "gemini-4-neon", "options": [
				{"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
				{"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"}]},
		{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
			"type": "select", "currentValue": "high", "options": [
				{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]},
	]))
	.expect("config");
	let pick = |category, wanted| {
		config_pick(&config, &category, wanted)
			.map(|(id, value, current)| (id.0.to_string(), value.0.to_string(), current))
	};
	let model = acp::SessionConfigOptionCategory::Model;
	let level = acp::SessionConfigOptionCategory::ThoughtLevel;
	let hit = |id: &str, value: &str, current| Some((id.to_owned(), value.to_owned(), current));
	assert_eq!(pick(model.clone(), "gemini 4 carbon"), hit("model", "gemini-4-carbon", false));
	assert_eq!(pick(model.clone(), "gemini-4-neon"), hit("model", "gemini-4-neon", true));
	// Its legacy list's id, which `--model` then sets.
	assert_eq!(pick(model, "gemini-4-neon-high"), None);
	assert_eq!(pick(level.clone(), "xhigh"), hit("thought_level", "xhigh", false));
	assert_eq!(pick(level.clone(), "extra"), hit("thought_level", "xhigh", false));
	assert_eq!(pick(level, "max"), None);
	assert_eq!(pick(acp::SessionConfigOptionCategory::Mode, "plan"), None);
}

#[test]
fn saved_antigravity_model_resolves_orchestrators_and_separate_effort() {
	let dir = tempfile::tempdir().expect("home");
	let folder = dir.path().join(".gemini/antigravity-cli");
	std::fs::create_dir_all(&folder).expect("settings folder");
	let path = folder.join("settings.json");
	std::fs::write(&path, r#"{"model":" Orchestrator (Neon) ","other":true}"#).expect("settings");
	let saved = crate::agy::default_model(dir.path()).expect("model");
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id":"model","name":"Model","category":"model","type":"select","currentValue":"neon",
		"options":[{"value":"neon","name":"Gemini Neon"},{"value":"orch","name":"Orchestrator (Neon)"}]},
		{"id":"level","name":"Effort","category":"thought_level","type":"select","currentValue":"low",
		"options":[{"value":"xhigh","name":"Extra"},{"value":"low","name":"Low"}]}
	]))
	.expect("options");
	let pick = |s: &str| saved_model(&config, None, s);
	assert!(
		matches!(pick(&saved), Some((crate::overlay::ModelChoice::Config(_, id), None)) if &*id.0 == "orch")
	);
	assert!(matches!(pick("Gemini Neon (XHigh)"), Some((_, Some(id))) if &*id.0 == "xhigh"));
	assert!(pick("Gemini Neon (Low)").is_none());
	assert!(pick("Retired").is_none());
	std::fs::write(path, "{").expect("incomplete settings");
	assert!(crate::agy::default_model(dir.path()).is_none());
}

#[test]
fn saved_antigravity_model_under_its_older_name_resolves_through_its_id() {
	// agy 1.6.1's `session/new`, trimmed. Its CLI still resolves names that
	// earlier versions saved, such as `Gemini 4 Neon (XHigh)`.
	let session = json!({
		"sessionId": "s",
		"models": {"currentModelId": "gemini-4-neon-high", "availableModels": [
			{"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
			{"modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"},
			{"modelId": "gemini-4-carbon-high", "name": "Gemini Carbon (High)"}]},
		"configOptions": [
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": "gemini-4-neon", "options": [
					{"value": "gemini-4-neon", "name": "Gemini Neon"},
					{"value": "gemini-4-carbon", "name": "Gemini Carbon"}]},
			{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
				"type": "select", "currentValue": "high", "options": [
					{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]}]
	});
	let legacy = legacy::Models::from_response(&session).expect("models state");
	let config: Vec<acp::SessionConfigOption> =
		serde_json::from_value(session["configOptions"].clone()).expect("options");
	let pick = |saved: &str| {
		saved_model(&config, Some(&legacy), saved).map(|(model, effort)| match model {
			crate::overlay::ModelChoice::Config(_, value) => {
				(value.0.to_string(), effort.map(|e| e.0.to_string()))
			},
			crate::overlay::ModelChoice::Legacy(id) => (id, None),
		})
	};
	assert_eq!(
		pick("Gemini 4 Neon (XHigh)"),
		Some(("gemini-4-neon".to_owned(), Some("xhigh".to_owned())))
	);
	assert!(pick("Gemini 4 Neon (High)").is_none(), "already the session's model");
	assert!(pick("Gemini 3 Pro (High)").is_none());
}

#[test]
fn legacy_models_match_by_id_then_name_and_show_by_name() {
	let models = legacy::Models::from_response(&json!({
		"sessionId": "s",
		"models": {
			"currentModelId": "gemini-2.5-pro",
			"availableModels": [
				{"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
				{"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
			]
		}
	}))
	.expect("models state");
	assert_eq!(legacy_current(&models), "Gemini 2.5 Pro");
	assert_eq!(
		legacy_find(&models, "gemini-2.5-flash").map(|m| m.id.as_str()),
		Some("gemini-2.5-flash")
	);
	assert_eq!(
		legacy_find(&models, "gemini 2.5 flash").map(|m| m.id.as_str()),
		Some("gemini-2.5-flash")
	);
	assert!(legacy_find(&models, "gpt-5").is_none());
}

#[test]
fn a_custom_agent_without_a_name_takes_the_advertised_one() {
	let agent = |name: &str, source: Source| stencil_acp::catalog::Agent {
		id: "my-agent".to_owned(),
		name: name.to_owned(),
		cli: None,
		cli_path: None,
		launch: Via::Command {
			program: "my-agent".to_owned(),
			args:    Vec::new(),
			env:     Vec::new(),
		},
		source,
		version: None,
		icon: stencil_acp::catalog::AgentIcon::None,
		installed: None,
		available: true,
		typed: false,
		host_tools: true,
	};
	let info = acp::Implementation::new("fast-agent", "0.3").title("Fast Agent".to_owned());
	assert_eq!(
		advertised_name(&agent("my-agent", Source::Custom), &info).as_deref(),
		Some("Fast Agent")
	);
	assert_eq!(advertised_name(&agent("", Source::Custom), &info).as_deref(), Some("Fast Agent"));
	let untitled = acp::Implementation::new("fast-agent", "0.3");
	assert_eq!(
		advertised_name(&agent("", Source::Custom), &untitled).as_deref(),
		Some("fast-agent")
	);
	assert_eq!(advertised_name(&agent("Mine", Source::Custom), &info), None);
	assert_eq!(advertised_name(&agent("my-agent", Source::BuiltIn), &info), None);
}

#[test]
fn restart_installs_a_missing_adapter_once() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1}));
	chat.app.launch.agent.launch = Via::Npm {
		package: "@scope/fake-acp".to_owned(),
		version: "1.0.0".to_owned(),
		cli_env: "FAKE_CLI",
	};
	chat.app.stop_agent();
	chat.app.card(CardAction::Restart);
	assert!(chat.app.agent.install.is_some());
	let setup = chat.app.agent.setup;
	// The card keeps its button while the install runs.
	chat.app.card(CardAction::Restart);
	assert_eq!(chat.app.agent.setup, setup);
	// The session the chat had reopens once the adapter is there.
	assert!(matches!(&chat.app.launch.start, crate::Start::Resume(id) if id == "s1"));
}

#[test]
fn a_refused_steer_keeps_its_own_images() {
	let image = crate::composer::Attachment::new(vec![1, 2], "image/png".to_owned());
	let prompt = Queued { attachments: vec![image.clone()], ..queued("look") };
	let mut queue = vec![queued("later")];
	steer(prompt, 0).requeue(&mut queue);
	assert_eq!(queue[0].attachments, [image]);
	assert!(queue[1].attachments.is_empty());
}

#[test]
fn a_subagents_pictures_upload_once_it_opens_the_latest_first() {
	use crate::{
		agy,
		model::ToolStatus,
		transcript::{Log, now_ms},
	};

	let dir = tempfile::tempdir().expect("dir");
	// The result of `step`, its picture padded to 1.5 MB: not all go at once.
	// From step 8 on they are wider than Tern draws.
	let result = |step: u64| {
		let path = dir.path().join(format!("media_{step}.png"));
		let width = if step < 8 { 1 } else { 20_000 };
		let mut png = Vec::new();
		stencil_image::encode_png(width, 1, &vec![Default::default(); width as usize], &mut png)
			.expect("a PNG");
		png.resize(3 << 19, step as u8);
		std::fs::write(&path, png).expect("write the picture");
		json!({"type": "GENERIC", "status": "DONE", "step_index": step,
			"content": "Showing binary file of type image/png (MediaResolution=high)",
			"media": [{"mime_type": "image/png", "uri": path}]})
	};
	// A reply looking at a picture in each of `steps`, and their results.
	let look = |steps: std::ops::Range<u64>| {
		let call = json!({"name": "read_file", "args": {"Path": "\"shot.png\""}});
		let reply = json!({"type": "PLANNER_RESPONSE", "status": "DONE",
			"step_index": steps.start - 1, "created_at": "2026-12-23T17:10:15-07:00",
			"tool_calls": steps.clone().map(|_| &call).collect::<Vec<_>>()});
		std::iter::once(reply)
			.chain(steps.map(result))
			.map(|record| serde_json::from_value(record).expect("a record"))
			.collect()
	};
	let mut chat = Chat::agy();
	chat.app.transcript.submit("look", 0, now_ms());
	for status in ["in_progress", "completed"] {
		let launch = json!({"sessionUpdate": "tool_call", "toolCallId": "call", "status": status,
			"title": "Run invoke_subagent", "name": "invoke_subagent",
			"rawInput": {"Role": "Reader", "TypeName": "self", "Prompt": "look"}});
		let launch = serde_json::from_value(launch).expect("a launch");
		chat
			.app
			.transcript
			.apply(launch, now_ms(), &mut |_, _| None);
	}
	assert_eq!(chat.app.transcript.agy_launch("call").as_deref(), Some("call"));
	let observe = |chat: &mut Chat, steps: Vec<agy::Step>| {
		let update = agy::Update {
			call: "call".to_owned(),
			session: "child".to_owned(),
			status: ToolStatus::Running,
			steps,
		};
		chat.app.transcript.observe("s1", update, now_ms());
		chat.app.render(&mut chat.ui);
	};
	let shown = |chat: &Chat| -> Vec<u64> {
		let child = chat.app.transcript.observed().next().expect("the child");
		let Log::Local(log) = child.log else {
			panic!("a log of its own")
		};
		let drawn = |step: &u64| {
			log.tool(&format!("agy:{step}"))
				.is_some_and(|tool| tool.image(0).is_some())
		};
		(0..11).filter(drawn).collect()
	};

	observe(&mut chat, look(2..5));
	assert!(shown(&chat).is_empty(), "nobody looks at them yet");
	chat.app.view_child("call");
	chat.app.render(&mut chat.ui);
	assert_eq!(shown(&chat), [3, 4]);
	assert!(chat.app.screen.dirty, "the rest is still to come");
	chat.app.render(&mut chat.ui);
	assert_eq!(shown(&chat), [2, 3, 4]);
	assert!(!chat.app.screen.dirty);
	observe(&mut chat, look(6..7));
	assert_eq!(shown(&chat), [2, 3, 4, 6], "one it looks at while open");
	observe(&mut chat, look(8..11));
	assert!(chat.app.screen.dirty, "reading what it won't draw takes as long");
	chat.app.render(&mut chat.ui);
	assert!(!chat.app.screen.dirty);
	assert_eq!(shown(&chat), [2, 3, 4, 6]);
}

/// The reply that opens a TSP session.
const HELLO: &[u8] = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"credits\":2}\x1b\\";

/// A terminal that reads what the test queues, Tern's `hello` reply first,
/// and drops what the chat writes.
struct Scripted(flume::Receiver<Vec<u8>>);

impl tern_sdk::term::Terminal for Scripted {
	fn write(&mut self, _: &[u8]) -> io::Result<()> {
		Ok(())
	}

	fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
		let Ok(bytes) = self.0.try_recv() else {
			return Ok(None);
		};
		buf[..bytes.len()].copy_from_slice(&bytes);
		Ok(Some(bytes.len()))
	}
}

/// Set for this test binary rerun as the agent.
const SILENT_AGENT: &str = "TERN_ACPCHAT_SILENT_AGENT";

/// The agent the chat tests talk to: this binary rerun with
/// [`SILENT_AGENT`] reads what the chat sends until it closes and answers
/// nothing, the tests answering for it. Returns at once otherwise.
#[test]
fn silent_agent_main() {
	if std::env::var_os(SILENT_AGENT).is_some() {
		io::copy(&mut io::stdin().lock(), &mut io::sink()).expect("the chat's messages");
	}
}

/// The `omp.composer.fact` segments under `node`: their text and tooltip.
fn collect_facts(node: &Node<Msg>, out: &mut Vec<(String, Option<String>)>) {
	if node.props().get("role").and_then(Value::as_str) == Some("omp.composer.fact") {
		let mut text = String::new();
		collect_text(node, &mut text);
		let title = node
			.props()
			.get("title")
			.and_then(Value::as_str)
			.map(str::to_owned);
		out.push((text, title));
	}
	for child in node.child_nodes() {
		collect_facts(child, out);
	}
}

fn collect_text(node: &Node<Msg>, out: &mut String) {
	if let Some(text) = node.props().get("text").and_then(Value::as_str) {
		out.push_str(text);
	}
	if let Some(spans) = node.props().get("spans").and_then(Value::as_array) {
		for span in spans {
			if let Some(text) = span.get("t").and_then(Value::as_str) {
				out.push_str(text);
			}
		}
	}
	for child in node.child_nodes() {
		collect_text(child, out);
	}
}

/// A chat in session `s1` of a [`silent_agent_main`].
struct Chat {
	/// The chat.
	app:    App,
	/// Its TSP side.
	ui:     Ui,
	/// What the terminal reads next.
	input:  flume::Sender<Vec<u8>>,
	/// A wake for each message the chat sends or reads.
	wakes:  flume::Receiver<()>,
	/// Keeps the wakes coming.
	_watch: traffic::Watch,
	/// The chat's folder.
	_cwd:   tempfile::TempDir,
}

impl Chat {
	/// A chat with Antigravity, which steers its turn with another
	/// `session/prompt`.
	fn agy() -> Self {
		Self::with(json!({
			"protocolVersion": 1,
			"agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.1"},
		}))
	}

	/// A chat with an agent that answered `initialize` with `init` and has
	/// session `s1` open.
	fn with(init: Value) -> Self {
		let mut chat = Self::opening();
		chat.app.agent.init = Some(serde_json::from_value(init).expect("an initialize answer"));
		chat.app.session.id = Some(acp::SessionId::new("s1"));
		chat
	}

	/// A chat after `initialize` answered `init` and its first session
	/// opened as `s1`. A `quota/status` request stays pending.
	fn opened(init: Value) -> Self {
		let mut chat = Self::opening();
		chat.open_first(init);
		chat
	}

	fn open_first(&mut self, init: Value) {
		self.app.answer(
			&mut self.ui,
			Request {
				what:   Pending::Initialize,
				method: acp::AGENT_METHOD_NAMES.initialize,
				params: Value::Null,
			},
			Ok(init),
		);
		assert_eq!(self.sent(1), ["session/new"]);
		self.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s1"})));
	}

	/// A chat connected to its scripted agent, before `initialize` answered
	/// and before a session opened.
	fn opening() -> Self {
		let cwd = tempfile::tempdir().expect("cwd");
		let dir = cwd.path();
		let agent = stencil_acp::catalog::Agent {
			id:         "agy".to_owned(),
			name:       "Antigravity".to_owned(),
			cli:        None,
			cli_path:   None,
			launch:     Via::Command {
				program: "agy".to_owned(),
				args:    vec!["acp".to_owned()],
				env:     Vec::new(),
			},
			source:     Source::BuiltIn,
			version:    None,
			icon:       stencil_acp::catalog::AgentIcon::None,
			installed:  None,
			available:  true,
			typed:      false,
			host_tools: true,
		};
		let launch = Launch {
			agent,
			agents: Vec::new(),
			omp: false,
			cwd: dir.to_owned(),
			start: crate::Start::New,
			branch: crate::Branch::default(),
			model: None,
			effort: None,
			mode: None,
			unattended: false,
			options: Vec::new(),
			prompt: None,
			dirs: stencil_acp::Dirs { agents: dir.join("agents"), cache: dir.join("cache") },
			path: std::ffi::OsString::new(),
			fork: None,
			open_sessions: None,
			git: stencil_git::GitConfig::default(),
			git_prompts: stencil_git::ai::AiPrompts::default(),
			git_pull: stencil_git::model::PullMode::default(),
			open_git: None,
			open_file: None,
			tern_version: "1.0.0".to_owned(),
			exe: None,
			mcp_servers: Vec::new(),
			add_dirs: Vec::new(),
			show_thinking: false,
			whats_new: false,
			auto_update: false,
			host_tools: false,
			state_dir: dir.join("state"),
			forward: crate::Forward::default(),
			auto_approve: false,
			carried: None,
			secrets: Some(std::sync::Arc::new(crate::secrets::tests::Memory::default())),
			draws: false,
			titles: false,
			prefs: crate::Prefs::default(),
			follow_prefs: None,
			diagnostics: None,
		};
		let (input, typed) = flume::unbounded();
		input.send(HELLO.to_vec()).expect("the terminal");
		let mut tern = Session::with_terminal(Scripted(typed), Options::new().record(None))
			.expect("the handshake")
			.expect("a TSP session");
		let sf = tern
			.open(SurfaceOptions::inline().id(SURFACE))
			.expect("the surface");
		let mut ui = Ui { tern, sf, focus: None };
		let mut app = App::new(launch, Options::new().record(None), &mut ui);
		// Not whatever Antigravity settings this machine has.
		app.home = None;
		let mut command = Command::new(std::env::current_exe().expect("this test binary"));
		command
			.args(["--exact", "app::tests::silent_agent_main", "--nocapture"])
			.env(SILENT_AGENT, "1");
		let (woke, wakes) = flume::unbounded();
		let client = Client::spawn(command, dir.to_owned(), Wake::Channel(woke)).expect("the agent");
		let watch = client.watch_traffic();
		app.agent.client = Some(client);
		// What the agent raises waits by the time the tests say it is.
		app.overlays.pass(Duration::ZERO);
		Self { app, ui, input, wakes, _watch: watch, _cwd: cwd }
	}

	/// What the agent raised has been on screen long enough to be answered.
	fn read(&mut self) {
		self.app.overlays.drawn();
		self.app.overlays.pass(overlay::ARM);
	}

	/// The user runs `act` with `value` on node `id`, as Tern reports it.
	fn act(&mut self, id: &str, act: &str, value: Value) {
		self.event(json!({"ev": "action", "id": id, "act": act, "value": value}));
	}

	/// Tern reports `event` on a node of the chat as it stands now.
	fn event(&mut self, event: Value) {
		let input = self.heard(event.clone());
		assert!(matches!(input, tern_sdk::Input::Msg(..)), "nothing takes {event}");
		self.app.input(&mut self.ui, input);
	}

	/// What the chat, as it stands now, reads of Tern's `event`.
	fn heard(&mut self, mut event: Value) -> tern_sdk::Input<Msg> {
		self.app.render(&mut self.ui);
		event["sf"] = json!(SURFACE);
		let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
		self.input.send(bytes).expect("the terminal");
		let input = self.ui.tern.next(Some(Duration::ZERO));
		input.expect("reading the terminal").expect("the event")
	}

	/// The user presses `key` this very moment, as Tern reports it.
	fn hit(&mut self, key: &str) {
		self
			.app
			.input(&mut self.ui, tern_sdk::Input::Key(chord(key)));
	}

	/// The user types `text` without a pause.
	fn types(&mut self, text: &str) {
		for c in text.chars() {
			let mut key = chord(&c.to_string());
			if c == ' ' {
				"space".clone_into(&mut key.name);
			}
			self.app.input(&mut self.ui, tern_sdk::Input::Key(key));
		}
	}

	/// The user picks `dir` from the composer bar's folder chip.
	fn pick_folder(&mut self, dir: &Path) {
		self.act("dock.composer.editor", "session.move", json!(dir));
	}

	/// Submits `text` from the composer as `delivery`.
	fn submit(&mut self, text: &str, delivery: Delivery) {
		self.app.submit(&mut self.ui, text, delivery);
	}

	/// The agent asks to approve `call`, titled `title`, as its request `id`.
	fn asks(&mut self, id: u64, call: &str, title: &str) {
		let request = serde_json::from_value(json!({"sessionId": "s1",
			"toolCall": {"toolCallId": call, "title": title, "kind": "execute", "status": "pending"},
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
				{"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}))
		.expect("a permission request");
		self
			.app
			.event(&mut self.ui, Event::Permission { id: json!(id), request });
	}

	/// The approval on screen once `session` sent `update`.
	fn asks_after(&mut self, session: &str, update: Value) -> Option<String> {
		self.update_in(session, update);
		self.app.show_waiting();
		self
			.app
			.requests
			.blocker()
			.map(|(_, title)| title.to_owned())
	}

	/// The agent answers the one request in flight `picks` chooses with
	/// `result`.
	fn reply(&mut self, picks: impl Fn(&Pending) -> bool, result: Result<Value, RpcError>) {
		let ids = self.app.requests.ids(picks);
		assert_eq!(ids.len(), 1, "requests in flight");
		let request = self.app.requests.answered(ids[0]).expect("in flight");
		self.app.answer(&mut self.ui, request, result);
	}

	/// The agent answers the prompt sent as `text` (`None`: the steer) with
	/// `result`.
	fn answer(&mut self, text: Option<&str>, result: Result<Value, RpcError>) {
		self.reply(|p| matches!(p, Pending::Prompt(t) if t.as_deref() == text), result);
	}

	/// The agent streams `text` into its reply.
	fn stream(&mut self, text: &str) {
		self.stream_in("s1", text);
	}

	fn stream_in(&mut self, session: &str, text: &str) {
		self.update_in(
			session,
			json!({
				"sessionUpdate": "agent_message_chunk",
				"content": {"type": "text", "text": text},
			}),
		);
	}

	/// Claude's adapter passes on the Claude Code `message` of `session`.
	fn claude_message(&mut self, session: &str, message: Value) {
		let params = json!({"sessionId": session, "message": message});
		let method = ext::CLAUDE_SDK_MESSAGE.to_owned();
		self
			.app
			.event(&mut self.ui, Event::Notification { method, params });
	}

	/// Claude Code starts a cycle.
	fn claude_init(&mut self) {
		self.claude_message("s1", json!({"type": "system", "subtype": "init"}));
	}

	/// Claude Code goes `running` or `idle`.
	fn claude_state(&mut self, state: &str) {
		self.claude_message(
			"s1",
			json!({"type": "system", "subtype": "session_state_changed", "state": state}),
		);
	}

	/// Claude Code's cycle ends after `turns` model turns, the session having
	/// cost `cost`; the adapter's usage follows.
	fn claude_result(&mut self, turns: u64, cost: f64) {
		self.claude_message(
			"s1",
			json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": turns,
				"terminal_reason": "completed", "total_cost_usd": cost}),
		);
		self.usage(Some(cost));
	}

	/// The agent reports its context, and the session's cost if given.
	fn usage(&mut self, cost: Option<f64>) {
		let mut update = json!({"sessionUpdate": "usage_update", "used": 1_000, "size": 200_000});
		if let Some(amount) = cost {
			update["cost"] = json!({"amount": amount, "currency": "USD"});
		}
		self.update_in("s1", update);
	}

	/// The chat's turns: their source label and cost in cents.
	fn turns(&self) -> Vec<(Option<&str>, Option<f64>)> {
		let cents = |cost: &crate::transcript::Cost| (cost.amount * 100.0).round();
		self
			.app
			.transcript
			.items()
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::Turn(turn) => Some((turn.source.as_deref(), turn.cost.as_ref().map(cents))),
				_ => None,
			})
			.collect()
	}

	/// Whether a turn runs, and whether the agent started it.
	fn running(&self) -> Option<bool> {
		self.app.prompts.turn.as_ref().map(|turn| turn.agent)
	}

	/// The agent sends `update` on `session`.
	fn update_in(&mut self, session: &str, update: Value) {
		let update = serde_json::from_value(update).expect("a session update");
		let note = acp::SessionNotification::new(acp::SessionId::new(session.to_owned()), update);
		self.app.event(&mut self.ui, Event::Update(note));
	}

	/// The user signs in from the sheet the chat opened.
	fn sign_in(&mut self) {
		assert!(self.app.overlays.contains(auth::KEY), "the sign-in sheet is open");
		let request = Request {
			what:   Pending::Authenticate,
			method: acp::AGENT_METHOD_NAMES.authenticate,
			params: Value::Null,
		};
		self.app.answer(&mut self.ui, request, Ok(json!({})));
	}

	/// The messages sent to the agent, once `done` says enough went out.
	fn wire_until(&self, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
		let client = self.app.agent.client.as_ref().expect("the agent");
		let deadline = Instant::now() + Duration::from_secs(30);
		loop {
			let sent: Vec<Value> = client
				.traffic_since(0)
				.0
				.into_iter()
				.filter(|m| m.direction == traffic::Direction::Out)
				.map(|m| serde_json::from_str(&m.json).expect("a JSON message"))
				.collect();
			if done(&sent) {
				return sent;
			}
			let left = deadline.saturating_duration_since(Instant::now());
			assert!(self.wakes.recv_timeout(left).is_ok(), "only {sent:?} went out");
		}
	}

	/// The methods sent to the agent, once `count` went out.
	fn sent(&self, count: usize) -> Vec<String> {
		self
			.wire(count)
			.iter()
			.map(|m| m["method"].as_str().expect("a method").to_owned())
			.collect()
	}

	/// The messages sent to the agent, once `count` went out.
	fn wire(&self, count: usize) -> Vec<Value> {
		self.wire_until(|sent| sent.len() >= count)
	}

	/// The idle chat's dock, with its limits and thought level.
	fn dock(&self) -> Vec<Node<Msg>> {
		let cx = Dock {
			composer:    &self.app.draft.composer,
			placeholder: "".into(),
			sendable:    true,
			failure:     self.app.agent.failure.as_deref(),
			busy:        None,
			queued:      &[],
			steering:    None,
			account:     None,
			transcript:  &self.app.transcript,
			limits:      self.app.limits(),
			tray:        false,
			aside:       None,
			reach:       view::tray::Reach::None,
			peek:        None,
			jobs:        &[],
			cwd:         std::path::Path::new("/work"),
			terminal:    &|_| None,
			child:       None,
			now:         10_000,
			model:       "Model",
			effort:      self.app.active_effort(),
			mode:        None,
			context:     None,
			cost:        None,
			ghost:       "",
			folded:      false,
			shell:       None,
			facts:       &crate::BarFact::ALL,
			mentions:    &[],
			typed:       &[],
		};
		dock::nodes(&cx, self.app.overlays.dialog(DIALOG_ID))
	}

	/// Why its composer says it can take no prompt.
	fn start_error(&self) -> Option<String> {
		fn find(node: &Node<Msg>) -> Option<String> {
			node
				.props()
				.get("startError")
				.and_then(Value::as_str)
				.map(str::to_owned)
				.or_else(|| node.child_nodes().iter().find_map(find))
		}
		self.dock().iter().find_map(find)
	}

	/// The dock's limit facts: each fact's text and tooltip.
	fn limit_facts(&self) -> Vec<(String, Option<String>)> {
		let mut facts = Vec::new();
		for node in self.dock() {
			collect_facts(&node, &mut facts);
		}
		facts
	}

	/// The level the composer's thinking ring draws, and its tooltip.
	fn ring(&self) -> Option<(String, String)> {
		fn find(nodes: &[Node<Msg>]) -> Option<(String, String)> {
			nodes.iter().find_map(|node| {
				let prop = |name| node.props().get(name).and_then(Value::as_str);
				if prop("role") == Some("omp.composer.model.effort") {
					return Some((prop("level")?.to_owned(), prop("title")?.to_owned()));
				}
				find(node.child_nodes())
			})
		}
		find(&self.dock())
	}

	/// The texts of the prompts sent to the agent, once `count` went out.
	fn prompted(&self, count: usize) -> Vec<String> {
		let texts = |sent: &[Value]| -> Vec<String> {
			sent
				.iter()
				.filter(|m| m["method"] == "session/prompt")
				.map(|m| {
					m["params"]["prompt"][0]["text"]
						.as_str()
						.expect("a text")
						.to_owned()
				})
				.collect()
		};
		texts(&self.wire_until(|sent| texts(sent).len() >= count))
	}

	/// Whether the agent's replies show `text`.
	fn says(&self, text: &str) -> bool {
		self.app.transcript.items().iter().any(|item| {
			let Entry::Turn(turn) = &item.entry else {
				return false;
			};
			turn
				.blocks
				.iter()
				.any(|block| matches!(block, Block::Text(said, _) if said.contains(text)))
		})
	}

	/// The user cards in the transcript.
	fn cards(&self) -> usize {
		self
			.app
			.transcript
			.items()
			.iter()
			.filter(|item| matches!(item.entry, Entry::User(_)))
			.count()
	}
}

#[test]
fn a_stopped_commands_retry_asks_the_agent_to_run_it_again() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("measure", Delivery::Interrupt);
	let call = serde_json::from_value(
		json!({"sessionUpdate": "tool_call", "toolCallId": "b", "title": "make bench",
		"kind": "execute", "status": "in_progress", "rawInput": {"command": "make bench"}}),
	)
	.expect("a tool call");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), call);
	chat.app.event(&mut chat.ui, Event::Update(note));
	chat.reply(|p| matches!(p, Pending::Prompt { .. }), Ok(json!({"stopReason": "cancelled"})));
	chat.act("main.tool:b", "retry", Value::Null);
	let sent = chat.wire(2);
	assert_eq!(sent[1]["method"], "session/prompt");
	let asked = sent[1]["params"]["prompt"][0]["text"]
		.as_str()
		.expect("text");
	assert!(asked.contains("make bench"), "{asked}");
}

/// [`Scripted`], keeping what the chat writes.
struct Taped(Scripted, std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);

impl tern_sdk::term::Terminal for Taped {
	fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
		self.1.lock().extend_from_slice(bytes);
		Ok(())
	}

	fn read(&mut self, buf: &mut [u8], wait: Option<Duration>) -> io::Result<Option<usize>> {
		self.0.read(buf, wait)
	}
}

impl Chat {
	/// Shows the chat on a new terminal that takes every frame at once, and
	/// returns what it writes there.
	fn taped(&mut self) -> Tape {
		let (input, typed) = flume::unbounded();
		let hello = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"credits\":1000,\"apc\":16777216}\x1b\\";
		input.send(hello.to_vec()).expect("the terminal");
		let tape = Tape::default();
		let terminal = Taped(Scripted(typed), std::sync::Arc::clone(&tape.0));
		let mut tern = Session::with_terminal(terminal, Options::new().record(None))
			.expect("the handshake")
			.expect("a TSP session");
		let sf = tern
			.open(SurfaceOptions::inline().id(SURFACE))
			.expect("the surface");
		self.ui = Ui { tern, sf, focus: None };
		self.input = input;
		tape
	}
}

/// What a chat wrote ([`Chat::taped`]).
#[derive(Default)]
struct Tape(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);

impl Tape {
	/// The frame ops written since the last look.
	fn ops(&self) -> Vec<Value> {
		let bytes = std::mem::take(&mut *self.0.lock());
		let mut ops = Vec::new();
		for frame in String::from_utf8_lossy(&bytes).split("\x1b_tsp;f;").skip(1) {
			let (body, _) = frame.split_once("\x1b\\").expect("a complete frame");
			let mut frame: Value = serde_json::from_str(body).expect("a JSON frame");
			ops.append(frame["ops"].as_array_mut().expect("frame ops"));
		}
		ops
	}
}

/// The age sent when a timer is added or reset.
fn timer_age(ops: &[Value], id: &str) -> Option<i64> {
	fn added(node: &Value, id: &str) -> Option<i64> {
		if node["id"] == id {
			return node["p"]["age"].as_i64();
		}
		node["c"]
			.as_array()?
			.iter()
			.find_map(|child| added(child, id))
	}
	ops.iter().find_map(|op| match op[0].as_str()? {
		"add" => added(&op[4], id),
		"set" if op[1] == id => op[2]["age"].as_i64(),
		_ => None,
	})
}

/// A running command moves the working row into the activity bar. Finishing
/// the command puts it back, still counting from the start of the turn.
#[test]
fn the_turns_clock_goes_on_as_its_row_moves() {
	let mut chat = Chat::agy();
	let tape = chat.taped();
	chat.submit("go", Delivery::Interrupt);
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "make",
		"kind": "execute", "status": "in_progress", "rawInput": {"command": "make"}}),
	);
	chat.app.render(&mut chat.ui);
	let first = timer_age(&tape.ops(), "dock.activity.hud.working.elapsed");
	assert!(first.is_some_and(|age| age < 60_000), "{first:?}");

	let turn = chat.app.prompts.turn.as_mut().expect("a turn");
	turn.started = turn
		.started
		.checked_sub(Duration::from_mins(1))
		.expect("a minute ago");
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
		"status": "completed"}),
	);
	chat.app.render(&mut chat.ui);
	let moved = timer_age(&tape.ops(), "dock.hud.working.elapsed");
	assert!(moved.is_some_and(|age| age >= 60_000), "{moved:?}");

	chat.app.render(&mut chat.ui);
	assert_eq!(timer_age(&tape.ops(), "dock.hud.working.elapsed"), None);
}

/// A chat its user quit takes its session back, so nothing takes the pane's
/// next command for it; one cut off by a hangup leaves it for the daemon to
/// reopen.
#[test]
fn only_a_chat_its_user_quit_takes_its_session_back() {
	for hung_up in [false, true] {
		let mut chat = Chat::agy();
		let (input, typed) = flume::unbounded();
		input.send(HELLO.to_vec()).expect("the terminal");
		let tape = std::sync::Arc::default();
		let terminal = Taped(Scripted(typed), std::sync::Arc::clone(&tape));
		let mut tern = Session::with_terminal(terminal, Options::new().record(None))
			.expect("the handshake")
			.expect("a TSP session");
		let sf = tern
			.open(SurfaceOptions::inline().id(SURFACE))
			.expect("the surface");
		chat.app.leave.hung_up = hung_up;
		chat.app.quit(Ui { tern, sf, focus: None }, Exit::Quit(0));
		let clear = b"\x1b]1337;SetUserVar=tern_acp_session\x07";
		let cleared = tape.lock().windows(clear.len()).any(|bytes| bytes == clear);
		assert_eq!(cleared, !hung_up);
	}
}

/// Tern's `interrupt` (a stop from `tern agents` or a plugin) stops the turn
/// also while a subagent's transcript is open, and between turns never arms
/// leaving the chat as Ctrl+C does.
#[test]
fn a_stop_from_tern_ends_the_turn_and_never_arms_leaving() {
	let mut chat = Chat::agy();
	chat.act("dock.composer.editor", "interrupt", Value::Null);
	assert!(chat.app.leave.armed.is_none());
	chat.submit("A", Delivery::Interrupt);
	let task = json!({"sessionUpdate": "tool_call", "toolCallId": "one", "status": "in_progress",
		"title": "Task", "kind": "think", "_meta": {"claudeCode": {"toolName": "Task"}},
		"rawInput": {"description": "Review", "prompt": "go", "subagent_type": "Explore"}});
	let task = serde_json::from_value(task).expect("a tool call");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), task);
	chat.app.event(&mut chat.ui, Event::Update(note));
	chat.app.view_child("one");
	assert!(chat.app.screen.child.is_some(), "the subagent shows");
	chat.act("dock.composer.editor", "interrupt", Value::Null);
	assert_eq!(chat.sent(2), ["session/prompt", "session/cancel"]);
}

#[test]
fn enter_and_send_wait_while_ctrl_enter_steers_ahead_of_them() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "_meta": {"steering": {"supported": true}}
	}));
	chat.app.draft.composer.set("first", None);
	chat.app.key(&mut chat.ui, &chord("enter"));
	chat.app.draft.composer.set("ordinary", None);
	chat.app.key(&mut chat.ui, &chord("enter"));
	chat.app.draft.composer.set("button", None);
	chat.act("dock.composer.editor.bar.send", "click", Value::Null);
	chat.app.draft.composer.set("now", None);
	chat.app.key(&mut chat.ui, &chord("ctrl+enter"));
	assert_eq!(texts(&chat.app.prompts.queue), ["ordinary", "button"]);
	let sent = chat.wire(2);
	assert_eq!(sent[0]["params"]["prompt"][0]["text"], "first");
	assert_eq!(sent[1]["method"], "_session/steering");
	assert_eq!(sent[1]["params"]["prompt"][0]["text"], "now");
	chat.reply(|p| matches!(p, Pending::Steer), Ok(json!({"outcome":"injected"})));
	chat.answer(Some("first"), Ok(json!({"stopReason":"end_turn"})));
	assert_eq!(chat.wire(3)[2]["params"]["prompt"][0]["text"], "ordinary");
	chat.answer(Some("ordinary"), Ok(json!({"stopReason":"end_turn"})));
	assert_eq!(chat.wire(4)[3]["params"]["prompt"][0]["text"], "button");
}

#[test]
fn a_window_annotated_draft_keeps_its_delivery_and_only_its_own_text_in_history() {
	let mut chat = Chat::agy();
	chat.submit("first", Delivery::Interrupt);
	for queue in [true, false] {
		let draft = if queue { "#codex later" } else { "#codex now" };
		chat.app.draft.composer.set(draft, None);
		chat.app.render(&mut chat.ui);
		let text = format!(
			"{draft}{}\nDelegate to the requested agent(s) using \"$TERN_EXE\" agents",
			tern_mentions::INSTRUCTIONS
		);
		let event = json!({"ev":"send","sf":SURFACE,"id":INPUT_ID,"text":text,"queue":queue});
		chat
			.input
			.send(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes())
			.unwrap();
		let input = chat.ui.tern.next(Some(Duration::ZERO)).unwrap().unwrap();
		chat.app.input(&mut chat.ui, input);
		assert!(chat.app.draft.composer.text.is_empty());
		assert_eq!(chat.app.prompts.queue.len(), 1);
	}
	assert_eq!(tern_mentions::visible(&chat.app.prompts.queue[0].text), "#codex later");
	assert_eq!(chat.app.transcript.prompts().next_back(), Some("#codex now"));
}

#[test]
fn a_refused_steer_replaces_the_running_prompt_before_queued_followups() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "_meta": {"steering": {"supported": true}}
	}));
	chat.submit("start", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	chat.submit("instead", Delivery::Interrupt);
	chat.reply(|p| matches!(p, Pending::Steer), Ok(json!({"outcome": "failed"})));
	assert_eq!(chat.sent(3)[2], "session/cancel");
	chat.answer(Some("start"), Ok(json!({"stopReason": "cancelled"})));
	assert_eq!(chat.wire(4)[3]["params"]["prompt"][0]["text"], "instead");
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	let next = chat
		.app
		.transcript
		.items()
		.iter()
		.rev()
		.find_map(|item| match &item.entry {
			Entry::User(user) => Some(user),
			_ => None,
		})
		.unwrap();
	assert!(next.steer);
}

#[test]
fn consecutive_steers_join_the_same_turn_in_order_ahead_of_followups() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "_meta": {"steering": {"supported": true}}
	}));
	chat.submit("start", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	for text in ["one", "two", "three"] {
		chat.submit(text, Delivery::Interrupt);
	}
	for (i, text) in ["one", "two", "three"].into_iter().enumerate() {
		let wire = chat.wire(i + 2);
		assert_eq!(wire[i + 1]["method"], "_session/steering");
		assert_eq!(wire[i + 1]["params"]["prompt"][0]["text"], text);
		chat.reply(|p| matches!(p, Pending::Steer), Ok(json!({"outcome": "injected"})));
	}
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	chat.answer(Some("start"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(chat.wire(5)[4]["params"]["prompt"][0]["text"], "later");
}

#[test]
fn codex_commands_wait_for_the_turn_while_other_agents_steer_them() {
	let init = |name: &str| {
		json!({
			"protocolVersion": 1,
			"agentInfo": {"name": name, "version": "1.0.0"},
			"_meta": {"steering": {"supported": true}},
		})
	};
	let commands = || {
		vec![
			acp::AvailableCommand::new("status", "Show status"),
			acp::AvailableCommand::new("$tidy", "Tidy up"),
		]
	};

	// The first turn can start before available_commands_update arrives.
	let mut early = Chat::opened(init("@agentclientprotocol/codex-acp"));
	early.submit("A", Delivery::Interrupt);
	early.submit("/STATUS", Delivery::Interrupt);
	assert_eq!(texts(&early.app.prompts.queue), ["/STATUS"]);
	early.answer(Some("A"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(early.prompted(2), ["A", "/STATUS"]);

	let mut codex = Chat::opened(init("@agentclientprotocol/codex-acp"));
	codex.app.transcript.session.commands = commands();
	codex.submit("A", Delivery::Interrupt);
	codex.submit("/status", Delivery::Interrupt);
	assert_eq!(codex.sent(2), ["session/new", "session/prompt"]);
	assert_eq!(texts(&codex.app.prompts.queue), ["/status"]);
	// What follows the command waits behind it, ahead of the follow-ups.
	codex.submit("later", Delivery::FollowUp);
	codex.submit("B", Delivery::Interrupt);
	assert_eq!(codex.sent(2), ["session/new", "session/prompt"]);
	assert_eq!(texts(&codex.app.prompts.queue), ["/status", "B", "later"]);
	codex.answer(Some("A"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(codex.sent(3), ["session/new", "session/prompt", "session/prompt"]);
	assert_eq!(codex.prompted(2), ["A", "/status"]);
	// Nor does anything overtake it during the command's own turn.
	codex.submit("C", Delivery::Interrupt);
	assert_eq!(codex.sent(3), ["session/new", "session/prompt", "session/prompt"]);
	assert_eq!(texts(&codex.app.prompts.queue), ["B", "C", "later"]);

	// A command queued as a follow-up holds nothing back.
	let mut follow = Chat::opened(init("@agentclientprotocol/codex-acp"));
	follow.app.transcript.session.commands = commands();
	follow.submit("A", Delivery::Interrupt);
	follow.submit("/status", Delivery::FollowUp);
	follow.submit("B", Delivery::Interrupt);
	assert_eq!(follow.sent(3), ["session/new", "session/prompt", "_session/steering"]);
	assert_eq!(texts(&follow.app.prompts.queue), ["/status"]);
	// C queues while B is unanswered, but it isn't waiting on a command: it
	// steers as soon as B is in, and D waits for its answer.
	follow.submit("C", Delivery::Interrupt);
	follow.reply(|p| matches!(p, Pending::Steer), Ok(json!({"outcome": "injected"})));
	follow.submit("D", Delivery::Interrupt);
	assert_eq!(texts(&follow.app.prompts.queue), ["D", "/status"]);
	assert_eq!(follow.sent(4)[3], "_session/steering");

	// A command that waited behind a steer still isn't steered once that is in.
	let mut behind = Chat::opened(init("@agentclientprotocol/codex-acp"));
	behind.app.transcript.session.commands = commands();
	behind.submit("A", Delivery::Interrupt);
	behind.submit("B", Delivery::Interrupt);
	behind.submit("/status", Delivery::Interrupt);
	behind.reply(|p| matches!(p, Pending::Steer), Ok(json!({"outcome": "injected"})));
	assert_eq!(texts(&behind.app.prompts.queue), ["/status"]);
	behind.answer(Some("A"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(behind.prompted(2), ["A", "/status"]);

	let mut skill = Chat::opened(init("@agentclientprotocol/codex-acp"));
	skill.app.transcript.session.commands = commands();
	skill.submit("A", Delivery::Interrupt);
	skill.submit("/$tidy", Delivery::Interrupt);
	assert_eq!(skill.sent(3), ["session/new", "session/prompt", "_session/steering"]);
	assert!(skill.app.prompts.queue.is_empty());

	let mut claude = Chat::opened(init("claude-agent-acp"));
	claude.app.transcript.session.commands = commands();
	claude.submit("A", Delivery::Interrupt);
	claude.submit("/status", Delivery::Interrupt);
	assert_eq!(claude.sent(3), ["session/new", "session/prompt", "_session/steering"]);
	assert!(claude.app.prompts.queue.is_empty());
}

#[test]
fn claudes_own_turns_run_from_their_first_output_to_their_result() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));

	// A prompt's turn has the same messages around it; its answer ends it.
	chat.submit("A", Delivery::Interrupt);
	chat.claude_state("running");
	chat.claude_init();
	chat.stream("waiting");
	chat.claude_result(1, 0.10);
	assert_eq!(chat.running(), Some(false));
	chat.answer(Some("A"), Ok(json!({"stopReason": "end_turn"})));
	chat.claude_state("idle");
	assert_eq!(chat.running(), None);

	// Three background tasks finished together: one cycle without work, then
	// the ones that answer them.
	chat.claude_state("running");
	chat.claude_message("s2", json!({"type": "system", "subtype": "init"}));
	chat.usage(None);
	assert_eq!(chat.running(), None, "another session's cycle");
	chat.claude_init();
	chat.claude_result(0, 0.10);
	assert_eq!(chat.running(), None);
	chat.claude_init();
	chat.usage(None);
	assert_eq!(chat.running(), Some(true));
	chat.stream("two of three passed");
	chat.submit("B", Delivery::FollowUp);
	assert_eq!(chat.prompted(1), ["A"], "queued behind Claude's turn");
	chat.claude_result(1, 0.15);
	assert_eq!(chat.prompted(2), ["A", "B"]);
	assert_eq!(chat.running(), Some(false));

	// The queued prompt pays for its own work only.
	chat.claude_init();
	chat.usage(None);
	chat.stream("all passed");
	chat.claude_result(1, 0.18);
	chat.answer(Some("B"), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(chat.turns(), [
		(None, Some(10.0)),
		(Some("Background"), Some(5.0)),
		(None, Some(3.0)),
	]);

	// The last subagent's report was answered already: no work, no turn.
	chat.claude_init();
	chat.claude_result(0, 0.18);
	assert_eq!(chat.running(), None);
	chat.claude_state("idle");
	assert_eq!(chat.running(), None);
	assert_eq!(chat.turns().len(), 3);
}

/// A chat whose program status reports (OSC 7501) are read as Tern gets them.
struct Told {
	chat: Chat,
	tape: std::sync::Arc<parking_lot::Mutex<Vec<u8>>>,
}

impl Told {
	/// A chat with `agent`.
	fn by(agent: &str) -> Self {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		agent.clone_into(&mut chat.app.launch.agent.id);
		let (input, typed) = flume::unbounded();
		input.send(HELLO.to_vec()).expect("the terminal");
		let tape = std::sync::Arc::default();
		let terminal = Taped(Scripted(typed), std::sync::Arc::clone(&tape));
		let mut tern = Session::with_terminal(terminal, Options::new().record(None))
			.expect("the handshake")
			.expect("a TSP session");
		let sf = tern
			.open(SurfaceOptions::inline().id(SURFACE))
			.expect("the surface");
		chat.ui = Ui { tern, sf, focus: None };
		chat.input = input;
		Self { chat, tape }
	}

	/// What the chat reports now, in order and without repeats: its state, and
	/// `<name> <state>` for its subagents and background commands.
	fn now(&mut self) -> Vec<String> {
		self.chat.app.sync_status(&mut self.chat.ui);
		let bytes = std::mem::take(&mut *self.tape.lock());
		let text = String::from_utf8_lossy(&bytes);
		let mut told: Vec<String> = Vec::new();
		for report in text.split("\x1b]7501;").skip(1) {
			let body = report.split('\x1b').next().unwrap_or_default();
			let field = |key: &str| body.split(':').find_map(|field| field.strip_prefix(key));
			let state = field("state=").expect("a state");
			let said = match field("id=") {
				Some(id) => format!("{} {state}", id.rsplit('/').next().unwrap_or_default()),
				None => state.to_owned(),
			};
			if told.last() != Some(&said) {
				told.push(said);
			}
		}
		told
	}

	/// The chat is at rest and doesn't say that it is done.
	#[track_caller]
	fn waits(&mut self) {
		let told = self.now();
		assert_eq!(told.last().map(String::as_str), Some("idle"), "{told:?}");
		assert!(!told.contains(&"done".to_owned()), "{told:?}");
	}

	/// The user asks for `text`, and the agent starts the subagents `ids`.
	fn delegates(&mut self, text: &str, ids: &[&str]) {
		self.chat.submit(text, Delivery::Interrupt);
		for id in ids {
			self.subagent(id, json!({"state": "running"}));
		}
		self.chat.stream("Started.");
	}

	/// Subagent `id` is in `state`.
	fn subagent(&mut self, id: &str, state: Value) {
		self.chat.update_in(
			"s1",
			json!({"sessionUpdate": "subagent_update", "sessionId": id, "title": id, "state": state}),
		);
	}

	/// Subagent `id` finished.
	fn finishes(&mut self, id: &str) {
		self.subagent(id, json!({"state": "idle", "stopReason": "end_turn"}));
	}

	/// The prompt `text` is answered.
	fn answered(&mut self, text: &str) {
		self
			.chat
			.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
	}

	/// Claude Code goes on by itself, says `text` and is done.
	fn goes_on(&mut self, text: &str) {
		self.chat.claude_init();
		self.chat.stream(text);
		self.chat.claude_result(1, 0.10);
	}

	/// The chat takes in what came, then nothing happens for `quiet`.
	fn rest(&mut self, quiet: Duration) {
		self.chat.app.sync_status(&mut self.chat.ui);
		let back = |at: &mut Instant| *at = at.checked_sub(quiet).expect("an earlier time");
		let app = &mut self.chat.app;
		app.status
			.left
			.iter_mut()
			.filter_map(|left| left.since.as_mut())
			.for_each(back);
		app.prompts.claude.begun.as_mut().map(back);
	}
}

#[test]
fn a_turn_whose_subagent_runs_on_is_done_once_nothing_follows() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	assert_eq!(chat.now(), ["c1 working", "working"]);
	chat.answered("A");
	assert_eq!(chat.now(), ["idle"], "at rest, its subagent at work");
	chat.finishes("c1");
	assert!(chat.now().is_empty(), "its report is with the agent");
	assert!(chat.chat.app.tick().is_some(), "it looks again by itself");
	chat.rest(Duration::from_secs(9));
	assert!(chat.now().is_empty());
	chat.rest(Duration::from_secs(1));
	assert_eq!(chat.now(), ["done", "c1 clear"]);
	assert_eq!(chat.chat.app.tick(), None);
	chat.rest(Duration::from_secs(60));
	assert!(chat.now().is_empty(), "once");
}

#[test]
fn a_turn_whose_subagent_runs_on_is_done_with_the_agents_own_turn_after_it() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	chat.answered("A");
	chat.waits();
	chat.finishes("c1");
	chat.now();
	chat.rest(Duration::from_secs(3));
	chat.chat.claude_init();
	// The model may take its time.
	chat.rest(Duration::from_secs(60));
	assert!(chat.now().is_empty());
	chat.chat.stream("The audit passed.");
	assert_eq!(chat.now(), ["working", "c1 clear"]);
	chat.chat.claude_result(1, 0.10);
	assert_eq!(chat.now(), ["done"]);
	assert_eq!(reported(&chat.chat).1.as_deref(), Some("The audit passed."));
	chat.rest(Duration::from_secs(60));
	assert!(chat.now().is_empty(), "once");
}

/// The agent answers what its first subagent reported, and later the second
/// one's report, which came before or after that turn ended.
#[test]
fn a_chat_is_done_once_the_last_of_its_subagents_was_answered() {
	for early in [false, true] {
		let mut chat = Told::by("claude");
		chat.delegates("A", &["c1", "c2"]);
		chat.answered("A");
		chat.waits();
		chat.finishes("c1");
		chat.chat.claude_init();
		chat.chat.stream("One passed.");
		assert_eq!(chat.now(), ["working", "c1 clear"]);
		if early {
			chat.finishes("c2");
			assert_eq!(chat.now().last().map(String::as_str), Some("c2 clear"));
		}
		chat.chat.claude_result(1, 0.10);
		let rests: &[&str] = if early {
			&["c2 working", "idle"]
		} else {
			&["idle"]
		};
		assert_eq!(chat.now(), rests, "ended early: {early}");
		chat.finishes("c2");
		chat.rest(Duration::from_secs(5));
		assert!(chat.now().is_empty());
		chat.goes_on("Both passed.");
		assert_eq!(chat.now(), ["done", "c2 clear"]);
		assert_eq!(reported(&chat.chat).1.as_deref(), Some("Both passed."));
	}
}

/// The agent doesn't hear from one it can't see any more, as after its own
/// `/clear`.
#[test]
fn a_subagent_the_agent_lost_sight_of_is_not_waited_for() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	chat.answered("A");
	chat.waits();
	chat.subagent("c1", json!({"state": "unknown"}));
	chat.rest(Duration::from_secs(10));
	assert_eq!(chat.now(), ["done", "c1 clear"]);
	chat.chat.submit("B", Delivery::Interrupt);
	chat.now();
	chat.answered("B");
	assert_eq!(chat.now(), ["done", "c1 clear"]);
}

/// Two reports can come together: the agent answers both at once.
#[test]
fn reports_that_come_together_are_answered_once() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1", "c2"]);
	chat.answered("A");
	chat.waits();
	// All of it arrives in one go.
	chat.finishes("c1");
	chat.finishes("c2");
	chat.chat.claude_init();
	chat.chat.claude_result(0, 0.10);
	chat.goes_on("Both passed.");
	let mut told = chat.now();
	told.sort();
	assert_eq!(told, ["c1 clear", "c2 clear", "done"]);
	chat.rest(Duration::from_secs(60));
	assert!(chat.now().is_empty());
}

#[test]
fn a_subagent_that_failed_or_was_stopped_is_waited_for_like_one_that_finished() {
	for reason in ["error", "refusal", "cancelled"] {
		let mut chat = Told::by("claude");
		chat.delegates("A", &["c1"]);
		chat.answered("A");
		chat.waits();
		chat.subagent("c1", json!({"state": "idle", "stopReason": reason}));
		assert!(!chat.now().contains(&"done".to_owned()), "{reason}");
		chat.rest(Duration::from_secs(10));
		assert_eq!(chat.now(), ["done", "c1 clear"], "{reason}");
	}
}

#[test]
fn an_agent_that_takes_reports_with_its_next_prompt_is_done_at_once() {
	let mut chat = Told::by("codex");
	chat.delegates("A", &["c1"]);
	chat.now();
	chat.answered("A");
	assert_eq!(chat.now(), ["done", "c1 clear"]);
	chat.finishes("c1");
	assert!(chat.now().is_empty());
}

/// Only a turn that ended well waits for what is still at work.
#[test]
fn a_stopped_or_failed_turn_says_so_at_once_whatever_runs_on() {
	let failed =
		|| Err(RpcError { code: -32603, message: "overloaded".to_owned(), data: None });
	let cancelled = || Ok(json!({"stopReason": "cancelled"}));
	for (end, says) in [(cancelled(), "idle"), (failed(), "error")] {
		let mut chat = Told::by("claude");
		chat.delegates("A", &["c1"]);
		chat.now();
		if says == "idle" {
			chat.chat.app.cancel_turn(&mut chat.chat.ui);
		}
		chat.chat.answer(Some("A"), end);
		assert_eq!(chat.now(), [says, "c1 clear"]);
		chat.finishes("c1");
		chat.rest(Duration::from_secs(60));
		assert!(chat.now().is_empty(), "{says} stays");
	}

	// So does a turn of its own that the user stops while another waits.
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1", "c2"]);
	chat.answered("A");
	chat.finishes("c1");
	chat.chat.claude_init();
	chat.chat.stream("Now I will");
	chat.now();
	chat.chat.app.cancel_turn(&mut chat.chat.ui);
	assert_eq!(chat.now(), ["idle", "c2 clear"]);
	chat.finishes("c2");
	chat.rest(Duration::from_secs(60));
	assert!(chat.now().is_empty(), "nothing is done after it");
}

#[test]
fn a_chat_whose_agent_exits_says_at_once_that_its_turn_is_done() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	chat.answered("A");
	chat.waits();
	let closed = Event::Closed { status: None, stderr: Vec::new() };
	chat.chat.app.event(&mut chat.chat.ui, closed);
	assert_eq!(chat.now(), ["done", "c1 clear", "clear"]);
}

/// A server or a build left running is no work the agent waits for.
#[test]
fn a_background_command_does_not_keep_a_turn_from_being_done() {
	let mut chat = Told::by("claude");
	chat.chat.submit("A", Delivery::Interrupt);
	let serve = json!({"sessionUpdate": "tool_call", "toolCallId": "b1", "title": "Bash",
		"kind": "execute", "status": "completed",
		"rawInput": {"command": "npm run dev", "run_in_background": true},
		"_meta": {"claudeCode": {"toolName": "Bash"}, "terminal_info": {"terminal_id": "b1"}}});
	chat.chat.update_in("s1", serve);
	chat.chat.stream("It serves.");
	assert_eq!(chat.now(), ["b1 working", "working"]);
	chat.answered("A");
	assert_eq!(chat.now(), ["done", "b1 clear"]);
	assert_eq!(chat.chat.app.transcript.jobs().count(), 1, "it runs on");
}

/// A message to a chat at rest starts a turn like any other.
#[test]
fn a_prompt_to_a_chat_whose_subagent_runs_on_is_done_with_it() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	chat.answered("A");
	chat.waits();
	chat.chat.submit("B", Delivery::Interrupt);
	assert_eq!(chat.now(), ["working"]);
	chat.chat.stream("Noted.");
	chat.answered("B");
	chat.waits();
	chat.finishes("c1");
	chat.rest(Duration::from_secs(10));
	assert_eq!(chat.now(), ["done", "c1 clear"]);
	assert_eq!(reported(&chat.chat).1.as_deref(), Some("Noted."));
}

/// A record takes those under it along when it goes, while what one of them
/// tells of still runs.
#[test]
fn a_subagent_that_outlives_the_one_that_started_it_is_still_told() {
	let mut chat = Told::by("claude");
	chat.delegates("A", &["c1"]);
	chat.chat.update_in(
		"c1",
		json!({"sessionUpdate": "subagent_update", "sessionId": "g1", "title": "g1",
			"state": {"state": "running"}}),
	);
	chat.answered("A");
	chat.waits();
	chat.finishes("c1");
	chat.now();
	chat.rest(Duration::from_secs(10));
	assert_eq!(chat.now(), ["c1 clear", "g1 working"], "not done yet");
	chat.subagent("g1", json!({"state": "idle", "stopReason": "end_turn"}));
	chat.now();
	chat.rest(Duration::from_secs(10));
	assert_eq!(chat.now(), ["done", "g1 clear"]);
}

#[test]
fn a_prompt_never_pays_for_a_background_result_before_the_first_usage_update() {
	for stop in [false, true] {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.claude_init();
		chat.stream("background");
		chat.submit("next", Delivery::FollowUp);
		if stop {
			chat.app.cancel_turn(&mut chat.ui);
			chat.claude_message(
				"s1",
				json!({"type": "result", "is_error": true, "terminal_reason": "aborted_streaming",
					"total_cost_usd": 0.10}),
			);
			chat.usage(Some(0.10));
		} else {
			chat.claude_result(1, 0.10);
		}
		assert_eq!(chat.running(), Some(false));
		chat.claude_init();
		chat.stream("answer");
		chat.claude_result(1, 0.13);
		chat.answer(Some("next"), Ok(json!({"stopReason": "end_turn"})));
		assert_eq!(chat.turns().last(), Some(&(None, Some(3.0))));
	}
}

#[test]
fn a_fork_does_not_inherit_the_parents_late_background_turn() {
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.app.fork_session(acp::SessionId::new("s1"), None);
	chat.claude_init();
	chat.stream("late output");
	chat.submit("continue", Delivery::FollowUp);
	chat.reply(|p| matches!(p, Pending::Fork), Ok(json!({"sessionId": "s2"})));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert_eq!(chat.running(), Some(false));
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "s2");
}

#[test]
fn a_placeholder_result_leaves_claudes_own_turn_and_the_queue_waiting() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.claude_init();
	chat.stream("looking");
	chat.submit("next", Delivery::FollowUp);
	chat.claude_result(0, 0.10);
	assert_eq!(chat.running(), Some(true));
	chat.stream("done");
	chat.claude_result(1, 0.15);
	assert_eq!(chat.prompted(1), ["next"]);
	assert_eq!(chat.running(), Some(false));
}

#[test]
fn an_idle_ends_claudes_own_turn_only_when_no_result_explains_it() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));

	// The idle after an earlier result comes late, past the next output.
	chat.claude_state("running");
	chat.claude_init();
	chat.stream("first");
	chat.claude_result(1, 0.10);
	chat.claude_init();
	chat.stream("second");
	chat.claude_state("idle");
	assert_eq!(chat.running(), Some(true));
	chat.claude_result(1, 0.15);
	assert_eq!(chat.running(), None);

	// Two independent results can both have an idle still on its way.
	chat.claude_init();
	chat.stream("another");
	chat.claude_result(1, 0.16);
	chat.claude_init();
	chat.stream("still working");
	chat.claude_state("idle");
	chat.claude_state("idle");
	assert_eq!(chat.running(), Some(true));
	chat.claude_result(1, 0.17);
	assert_eq!(chat.running(), None);

	// Claude Code goes idle without ever sending the result.
	chat.claude_state("idle");
	chat.claude_state("running");
	chat.claude_init();
	chat.stream("third");
	chat.claude_state("idle");
	assert_eq!(chat.running(), None);
}

#[test]
fn an_idle_ends_claudes_own_turn_that_only_placeholders_answered() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));

	// The idle of an earlier result comes first and is not this turn's.
	chat.claude_init();
	chat.stream("first");
	chat.claude_result(1, 0.10);
	chat.claude_init();
	chat.stream("a note no model call answers");
	chat.submit("next", Delivery::FollowUp);
	chat.claude_result(0, 0.10);
	chat.claude_state("idle");
	assert_eq!(chat.running(), Some(true));
	chat.claude_state("idle");
	assert_eq!(chat.prompted(1), ["next"], "the queue goes on");
	assert_eq!(chat.running(), Some(false));
}

/// The adapter compacts an idle session on its own before its prompt cache
/// expires; the messages are in the order Claude Code sent them.
#[test]
fn a_compaction_claude_started_while_idle_opens_no_turn() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let compaction = |status: &str| json!({"sessionUpdate": "compaction_update", "compactionId": "c1", "status": status});
	chat.claude_state("running");
	chat.update_in("s1", compaction("in_progress"));
	chat.update_in("s1", compaction("completed"));
	chat.claude_init();
	chat.claude_message(
		"s1",
		json!({"type": "system", "subtype": "compact_boundary",
			"compact_metadata": {"trigger": "manual", "pre_tokens": 17_565, "post_tokens": 2_893}}),
	);
	chat.usage(None);
	assert_eq!(chat.running(), None, "the context's new size is no output");
	chat.claude_message(
		"s1",
		json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0,
			"total_cost_usd": 0.01}),
	);
	chat.claude_state("idle");
	assert_eq!(chat.running(), None);

	// What Claude does on its own after it still shows.
	chat.claude_state("running");
	chat.claude_init();
	chat.usage(None);
	assert_eq!(chat.running(), Some(true));
	chat.claude_result(1, 0.02);
	assert_eq!(chat.running(), None);
}

#[test]
fn stopping_claudes_own_turn_settles_it_before_its_result() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.claude_init();
	chat.stream("Once upon");
	chat.app.cancel_turn(&mut chat.ui);
	assert_eq!(chat.sent(1), ["session/cancel"]);
	chat.stream(" a time");
	assert_eq!(chat.running(), None, "output still on its way opens no turn");

	// The stopped turn's late result leaves the next prompt's turn alone.
	chat.submit("next", Delivery::Interrupt);
	chat.claude_message(
		"s1",
		json!({"type": "result", "is_error": true, "terminal_reason": "aborted_streaming"}),
	);
	assert_eq!(chat.running(), Some(false));
}

#[test]
fn only_claude_is_asked_for_its_messages() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	assert_eq!(chat.app.session_meta(), None);
	chat.app.launch.agent.id = "claude".to_owned();
	let without_thinking = chat.app.session_meta().expect("the messages");
	assert_eq!(without_thinking, ext::claude_turns_meta());
	chat.app.launch.show_thinking = true;
	let meta = chat.app.session_meta().expect("the messages and thinking");
	assert_eq!(
		meta["claudeCode"]["emitRawSDKMessages"],
		without_thinking["claudeCode"]["emitRawSDKMessages"]
	);
}

#[test]
fn antigravity_turns_take_a_second_prompt_and_end_with_its_answer() {
	let end_turn = || Ok(json!({"stopReason": "end_turn"}));
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	// Ctrl+Enter steers the running turn with another prompt.
	chat.submit("B", Delivery::Interrupt);
	assert_eq!(chat.sent(2), ["session/prompt", "session/prompt"]);
	// The agent answers the first prompt at once and works on.
	chat.answer(Some("A"), end_turn());
	assert!(chat.app.prompts.turn.is_some());
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	// The steer's answer ends the turn, and the follow-up goes.
	chat.answer(None, end_turn());
	assert!(chat.app.prompts.queue.is_empty());
	assert_eq!(chat.sent(3), ["session/prompt", "session/prompt", "session/prompt"]);
	chat.answer(Some("later"), end_turn());
	assert!(chat.app.prompts.turn.is_none());
}

#[test]
fn a_used_up_quota_tells_when_it_resets() {
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	let mut refusal = RpcError::new(RpcError::QUOTA_EXCEEDED, "Weekly limit hit");
	refusal.data = Some(json!({"poolId": "plan", "resetsAt": "2026-12-29T04:00:00Z"}));
	chat.answer(Some("A"), Err(refusal));
	let message = chat
		.app
		.transcript
		.items()
		.iter()
		.find_map(|item| match &item.entry {
			Entry::Turn(turn) => turn.error.as_ref().map(|error| error.message.clone()),
			_ => None,
		})
		.expect("the turn failed");
	let reset = crate::view::dock::reset_time(1_798_516_800).expect("a time");
	assert!(message.starts_with("Weekly limit hit") && message.contains(&reset), "{message}");
}

#[test]
fn editing_an_antigravity_prompt_cuts_the_session_before_it_where_agy_can() {
	for (version, method) in [("1.6.0", "session/fork"), ("1.5.32", "session/new")] {
		let mut chat = Chat::with(json!({
			"protocolVersion": 1,
			"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"fork": {}}},
			"agentInfo": {"name": "Antigravity ACP Server", "version": version},
		}));
		for (text, id) in [("A", "step-1"), ("B", "step-2")] {
			chat.submit(text, Delivery::Interrupt);
			let update = serde_json::from_value(json!({
				"sessionUpdate": "agent_message_chunk",
				"messageId": id,
				"content": {"type": "text", "text": "reply"},
			}))
			.expect("a reply chunk");
			let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
			chat.app.event(&mut chat.ui, Event::Update(note));
			chat.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
		}
		let items = chat.app.transcript.items();
		let second = items
			.iter()
			.rposition(|item| matches!(item.entry, Entry::User(_)))
			.expect("B's card");
		chat.app.edit(second);
		assert_eq!(chat.app.draft.composer.text, "B");
		let edit = &chat.wire(3)[2];
		assert_eq!(edit["method"], method, "{version}");
		if method == "session/fork" {
			assert_eq!(edit["params"]["sessionId"], "s1");
			assert_eq!(edit["params"]["_meta"]["jetbrains"]["air"]["fork"]["messageId"], "step-1");
		}
	}
}

#[test]
fn a_steer_refused_for_a_sign_in_keeps_the_reply_and_asks_once_the_turn_settles() {
	let auth = || Err(RpcError::new(RpcError::AUTH_REQUIRED, "Authentication required"));
	let end_turn = || Ok(json!({"stopReason": "end_turn"}));
	let errors = |chat: &Chat| {
		let items = chat.app.transcript.items();
		items
			.iter()
			.filter(|item| matches!(item.entry, Entry::Notice { tone: Tone::Error, .. }))
			.count()
	};
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.stream("A's reply");
	chat.submit("B", Delivery::Interrupt);
	chat.submit("later", Delivery::FollowUp);
	// Refused while the first prompt runs: the turn and its reply stay, the
	// refusal shows as an error, and sign-in waits for the turn.
	chat.answer(None, auth());
	assert!(chat.app.prompts.turn.is_some());
	assert!(chat.says("A's reply"));
	assert_eq!(chat.cards(), 2);
	assert_eq!(errors(&chat), 1);
	assert!(!chat.app.overlays.contains(auth::KEY));
	// The turn settles: sign-in is asked for, and the follow-up waits for it.
	chat.answer(Some("A"), end_turn());
	assert!(chat.app.overlays.contains(auth::KEY));
	assert!(!chat.app.prompting());
	assert_eq!(texts(&chat.app.prompts.queue), ["later"]);
	chat.sign_in();
	assert!(chat.app.prompts.queue.is_empty());
	chat.answer(Some("later"), end_turn());

	// Refused once the first prompt was answered: the turn ends with its
	// reply, and sign-in is asked for at once.
	chat.submit("C", Delivery::Interrupt);
	chat.stream("C's reply");
	chat.submit("D", Delivery::Interrupt);
	chat.answer(Some("C"), end_turn());
	chat.answer(None, auth());
	assert!(chat.app.prompts.turn.is_none());
	assert!(chat.says("C's reply"));
	chat.sign_in();

	// The turn's own prompt refused is taken back and goes again once signed
	// in; no steer does.
	chat.submit("E", Delivery::Interrupt);
	chat.answer(Some("E"), auth());
	chat.sign_in();
	assert_eq!(chat.prompted(7), ["A", "B", "later", "C", "D", "E", "E"]);
}

#[test]
fn a_custom_antigravity_launch_keeps_the_edited_prompt_in_range() {
	let mut chat = Chat::agy();
	chat.app.launch.agent.id = "work-agy".to_owned();
	chat.app.launch.agent.source = Source::Custom;
	let end_turn = || Ok(json!({"stopReason": "end_turn"}));
	chat.submit("first", Delivery::Interrupt);
	chat.stream(&"x".repeat(200_000));
	chat.answer(Some("first"), end_turn());
	let second = chat.app.transcript.items().len();
	chat.submit("second", Delivery::Interrupt);
	chat.answer(Some("second"), end_turn());
	chat.app.edit(second);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	chat.submit("edited", Delivery::Interrupt);

	// The traffic log clips long requests. Inspect the pending request itself.
	let ids = chat.app.requests.ids(|p| matches!(p, Pending::Prompt(_)));
	assert_eq!(ids.len(), 1, "requests in flight");
	let request = chat.app.requests.answered(ids[0]).expect("in flight");
	let blocks = &request.params["prompt"];
	let history = blocks[0]["text"].as_str().expect("the context block");
	assert!(history.contains("<truncated ") && history.len() < 132_000);
	assert_eq!(blocks[1]["text"], "edited");
}

#[test]
fn a_long_new_prompt_leaves_antigravity_less_of_the_earlier_messages() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	for n in 0..40 {
		let text = format!("message {n}. {}", "soil, water, light\n".repeat(500));
		chat.app.transcript.submit(text, 0, 1_000);
		let done = End::Response(json!({"stopReason": "end_turn"}));
		chat.app.transcript.end_turn(done, 1_100);
	}
	let entries = chat.app.transcript.items().len();
	chat.app.transcript.start_session(entries);
	let mut earlier = |agent: &str, prompt: &str| {
		chat.app.launch.agent.id = agent.to_owned();
		let caps = acp::PromptCapabilities::new();
		let new = crate::prompt::build(prompt, Path::new("."), &[], &caps);
		match chat.app.earlier_messages(&new).into_iter().next() {
			Some(acp::ContentBlock::Text(history)) => history.text,
			other => panic!("no text: {other:?}"),
		}
	};
	let long = "a line of a log\n".repeat(5_000);
	for prompt in ["Why?", &long] {
		let agy = earlier("agy", prompt);
		let size = agy.len() + prompt.len();
		assert!((120_000..132_000).contains(&size), "{size} bytes");
		assert!(agy.contains("message 39.") && !agy.contains("message 0."));
		let other = earlier("other", prompt);
		assert!((0..40).all(|n| other.contains(&format!("message {n}."))));
	}
}

#[test]
fn an_approval_names_the_subagent_that_asks() {
	/// The text of the node with `role` in the sheet.
	fn text_of(node: &Node<Msg>, role: &str) -> Option<String> {
		if node.props().get("role").and_then(Value::as_str) == Some(role) {
			let mut text = String::new();
			collect_text(node, &mut text);
			return Some(text);
		}
		node.child_nodes().iter().find_map(|n| text_of(n, role))
	}
	const CHILD: &str = "3b3f949c-742c-4ba1-92fc-0f589485e94a";
	let mut chat = Chat::agy();
	chat.submit("Check the exit code", Delivery::Interrupt);
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "tool_call", "toolCallId": "call_IS", "name": "invoke_subagent",
			"title": "Run invoke_subagent", "kind": "other", "status": "completed",
			"rawInput": {"Prompt": "Run it.", "Role": "Exit checker", "TypeName": "self"}}),
	);
	chat.app.transcript.observe(
		"s1",
		crate::agy::Update {
			call:    "call_IS".into(),
			session: CHILD.into(),
			status:  crate::model::ToolStatus::Running,
			steps:   Vec::new(),
		},
		1_100,
	);
	// A subagent with an ACP session of its own, as Claude's and Codex's have.
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "subagent_update", "sessionId": "child", "title": "Reviewer",
			"description": "Review it", "state": {"state": "running"}}),
	);
	let mut sheet = |session: &str, call: &str| {
		// agy 1.6.3's request.
		let request = serde_json::from_value(json!({"sessionId": session, "toolCall": {
				"toolCallId": call, "name": "run_command", "kind": "execute", "status": "pending",
				"title": "echo sub-ok; exit 3", "rawInput": {"CommandLine": "echo sub-ok; exit 3"}},
			"options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
				{"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}))
		.expect("a permission request");
		chat
			.app
			.event(&mut chat.ui, Event::Permission { id: json!(1), request });
		chat.app.show_waiting();
		let node = chat.app.overlays.dialog(DIALOG_ID).expect("the sheet");
		chat.app.requests.clear(&mut chat.app.overlays);
		// Its own node: Tern's notifications read the question's.
		let question = text_of(&node, "omp.ask.question").expect("the question");
		let from = text_of(&node, "omp.ask.from");
		assert!(from.as_ref().is_none_or(|from| !question.contains(from)), "{question}");
		from
	};
	let asks = |name: &str| Some(stencil_i18n::tr!("subagents.asks", name = name));
	assert_eq!(sheet("s1", &format!("{CHILD}:call_RC")), asks("Exit checker"));
	assert_eq!(sheet("s1", "f8c1212e-8784-402f-8c84-e108523b26f3:call_RC"), asks("f8c1212e"));
	assert_eq!(sheet("child", "toolu_01"), asks("Reviewer"));
	assert_eq!(sheet("s1", "call_RC"), None, "the chat's own agent");
}

/// agy 1.6.1's `session/new` answer, trimmed: Gemini Neon at thinking level
/// high.
fn agy_session() -> Value {
	json!({
		"sessionId": "s1",
		"models": {"currentModelId": "gemini-4-neon-high", "availableModels": [
			{"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
			{"modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"}]},
		"configOptions": [
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": "gemini-4-neon", "options": [
					{"value": "gemini-4-neon", "name": "Gemini Neon"}]},
			{"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
				"type": "select", "currentValue": "high", "options": [
					{"value": "high", "name": "High"}, {"value": "xhigh", "name": "Extra"}]}]
	})
}

#[test]
fn a_saved_antigravity_model_lands_before_the_launch_prompt() {
	let session = agy_session();
	let config: Vec<acp::SessionConfigOption> =
		serde_json::from_value(session["configOptions"].clone()).expect("options");
	let answered = || Ok(json!({"configOptions": session["configOptions"]}));
	let mut chat = Chat::agy();
	chat.app.launch.prompt = Some("hi".to_owned());
	chat.app.session.legacy = legacy::Models::from_response(&session);
	let id = acp::SessionId::new("s1");
	let preset =
		Preset { configured: Some("Gemini 4 Neon (XHigh)".to_owned()), ..Preset::default() };
	chat.app.adopt(&mut chat.ui, id, None, Some(config), preset);
	// The model goes first, and the prompt waits for it and for the thinking
	// level, which only goes once the model is set.
	assert_eq!(chat.sent(1), ["session/set_config_option"]);
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), answered());
	let level = &chat.wire(2)[1]["params"];
	assert_eq!((&level["configId"], &level["value"]), (&json!("thought_level"), &json!("xhigh")));
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), answered());
	assert_eq!(chat.prompted(1), ["hi"]);
	assert_eq!(chat.sent(3), [
		"session/set_config_option",
		"session/set_config_option",
		"session/prompt"
	]);
}

#[test]
fn shift_tab_to_antigravitys_extra_level_fills_the_ring_as_xhigh() {
	let mut chat = Chat::agy();
	chat.app.transcript.session.config =
		serde_json::from_value(agy_session()["configOptions"].clone()).expect("options");
	let shows = |level: &str, name: &str| {
		let title = stencil_i18n::tr!("view_dock.thinking_title", effort = name);
		Some((level.to_owned(), title))
	};
	assert_eq!(chat.ring(), shows("high", "High"));
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("shift+tab")));
	// The ring knows levels by id; the tooltip keeps agy's name.
	assert_eq!(chat.ring(), shows("xhigh", "Extra"));
}

/// A thought level option with `levels`, at `current`.
fn agy_levels(current: &str, levels: &[&str]) -> Value {
	let levels: Vec<Value> = levels
		.iter()
		.map(|level| json!({"value": level, "name": level}))
		.collect();
	json!({"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
		"type": "select", "currentValue": current, "options": levels})
}

/// A model option at `current`, listing Neon, Carbon and an orchestrator.
fn agy_models(current: &str) -> Value {
	json!({"id": "model", "name": "Model", "category": "model", "type": "select",
		"currentValue": current, "options": [
			{"value": "gemini-4-neon", "name": "Gemini Neon"},
			{"value": "gemini-4-carbon", "name": "Gemini Carbon"},
			{"value": "orchestrator-neon", "name": "Orchestrator (Neon)"}]})
}

/// An Antigravity chat with `config`, whose `models` list has Neon and Carbon
/// once per level and the orchestrator once.
fn agy_choosing(config: &[Value]) -> Chat {
	let mut chat = Chat::agy();
	chat.app.session.legacy = legacy::Models::from_response(&json!({"models": {
		"currentModelId": "gemini-4-neon-high", "availableModels": [
			{"modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"},
			{"modelId": "gemini-4-neon-low", "name": "Gemini Neon (Low)"},
			{"modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"},
			{"modelId": "gemini-4-carbon-low", "name": "Gemini Carbon (Low)"},
			{"modelId": "gemini-4-carbon-high", "name": "Gemini Carbon (High)"},
			{"modelId": "orchestrator-neon", "name": "Orchestrator (Neon)"}]}}));
	chat.app.transcript.session.config = serde_json::from_value(json!(config)).expect("options");
	chat
}

/// The levels the open model switcher's slider offers, then the one it shows.
fn slider(chat: &Chat) -> Option<(String, String)> {
	let node = chat.app.overlays.nodes().pop().expect("the switcher");
	let level = node.props().get("level")?;
	let ids: Vec<&str> = level["steps"]
		.as_array()?
		.iter()
		.filter_map(|step| step["id"].as_str())
		.collect();
	Some((ids.join(" "), level["value"].as_str()?.to_owned()))
}

#[test]
fn an_antigravity_model_is_switched_to_with_a_level_it_has() {
	let neon = || {
		agy_choosing(&[agy_models("gemini-4-neon"), agy_levels("high", &["low", "high", "xhigh"])])
	};
	let press = |chat: &mut Chat, key: &str| {
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Key(chord(key)));
	};
	let shows = |levels: &str, at: &str| Some((levels.to_owned(), at.to_owned()));
	// The level set after the model, once the agent answered with `then`.
	let follows = |chat: &mut Chat, model: &str, then: &[Value]| {
		assert_eq!(chat.wire(1)[0]["params"]["value"], model);
		chat.reply(|p| matches!(p, Pending::SetConfig { .. }), Ok(json!({"configOptions": then})));
		assert!(
			!chat
				.app
				.transcript
				.items()
				.iter()
				.any(|item| matches!(item.entry, Entry::Notice { .. })),
			"{model} warns"
		);
		(!chat.app.requests.ids(|_| true).is_empty())
			.then(|| chat.wire(2)[1]["params"]["value"].clone())
	};

	// The slider follows the highlight, and keeps the level it was moved to
	// for the models that have it.
	let mut chat = neon();
	chat.app.open_model();
	press(&mut chat, "right");
	assert_eq!(slider(&chat), shows("low high xhigh", "xhigh"));
	press(&mut chat, "down");
	assert_eq!(slider(&chat), shows("low high", "high"));
	press(&mut chat, "down");
	assert_eq!(slider(&chat), None);
	press(&mut chat, "right");
	press(&mut chat, "up");
	press(&mut chat, "up");
	assert_eq!(slider(&chat), shows("low high xhigh", "xhigh"));
	// Carbon takes the highest it has, even if it opens on another; it is the
	// session's level already, so none follows (our branch's rule).
	press(&mut chat, "down");
	press(&mut chat, "enter");
	let carbon = [agy_models("gemini-4-carbon"), agy_levels("low", &["low", "high"])];
	assert_eq!(follows(&mut chat, "gemini-4-carbon", &carbon), None);

	let mut chat = neon();
	chat.app.open_model();
	for key in ["right", "down", "down", "enter"] {
		press(&mut chat, key);
	}
	let orchestrator = [agy_models("orchestrator-neon")];
	assert_eq!(follows(&mut chat, "orchestrator-neon", &orchestrator), None);

	// From an orchestrator, which has no level option: Neon's, without a
	// slider on the orchestrator itself. The level shown is the one set.
	let mut chat = agy_choosing(&orchestrator);
	chat.app.open_model();
	assert_eq!(slider(&chat), None);
	press(&mut chat, "up");
	press(&mut chat, "up");
	assert_eq!(slider(&chat), shows("low high xhigh", "high"));
	press(&mut chat, "right");
	press(&mut chat, "enter");
	let opened = [agy_models("gemini-4-neon"), agy_levels("high", &["low", "high", "xhigh"])];
	assert_eq!(follows(&mut chat, "gemini-4-neon", &opened), Some(json!("xhigh")));
}

#[test]
fn a_model_without_levels_keeps_an_empty_level_prop() {
	// Without the prop a phone draws omp's thinking stops in the sheet, which
	// do nothing in an ACP chat.
	let mut chat = agy_choosing(&[agy_models("orchestrator-neon")]);
	chat.app.open_model();
	let node = chat.app.overlays.nodes().pop().expect("the switcher");
	assert_eq!(node.props().get("level"), Some(&json!({"steps": []})));
}

#[test]
fn a_model_antigravity_tells_no_levels_for_offers_the_sessions() {
	let mut models = agy_models("gemini-4-neon");
	models["options"][1] = json!({"value": "gemini-5", "name": "Gemini 5"});
	let mut chat = agy_choosing(&[models, agy_levels("high", &["low", "high"])]);
	chat.app.open_model();
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("down")));
	assert_eq!(slider(&chat), Some(("low high".to_owned(), "high".to_owned())));
}

#[test]
fn rewinding_an_antigravity_chat_forks_it_after_the_answer_before_the_prompt() {
	// What agy 1.6.3 answers `initialize` with, trimmed. Its messages carry
	// their step as an id since 1.5.28, which also learned to cut there.
	let init = json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.3"},
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"fork": {}, "resume": {}}},
	});
	let rewound = |ids: bool| {
		let mut chat = Chat::with(init.clone());
		for (prompt, answer, step) in [("first", "ONE", "step-2"), ("second", "TWO", "step-4")] {
			chat.submit(prompt, Delivery::Interrupt);
			let mut chunk = json!({"sessionUpdate": "agent_message_chunk",
				"content": {"type": "text", "text": answer}});
			if ids {
				chunk["messageId"] = json!(step);
			}
			let update = serde_json::from_value(chunk).expect("a reply chunk");
			let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
			chat.app.event(&mut chat.ui, Event::Update(note));
			chat.answer(Some(prompt), Ok(json!({"stopReason": "end_turn"})));
		}
		let second = (0..chat.app.transcript.items().len())
			.find(|&i| chat.app.transcript.user_text(i) == Some("second"))
			.expect("the second prompt");
		chat.app.edit(second);
		assert_eq!(chat.app.draft.composer.text, "second");
		chat
	};

	let mut chat = rewound(true);
	let fork = &chat.wire(3)[2];
	assert_eq!(
		(&fork["method"], &fork["params"]["sessionId"]),
		(&json!("session/fork"), &json!("s1"))
	);
	assert_eq!(
		fork["params"]["_meta"]["jetbrains"]["air"]["fork"],
		json!({"version": 1, "messageId": "step-2", "messageFingerprint": ext::fingerprint("ONE"),
			"messageOccurrence": 1})
	);
	chat.reply(|p| matches!(p, Pending::Fork), Ok(json!({"sessionId": "s2"})));
	let load = &chat.wire(4)[3];
	assert_eq!(
		(&load["method"], &load["params"]["sessionId"]),
		(&json!("session/load"), &json!("s2"))
	);

	// agy won't fork a conversation that has run subagents: the messages
	// before the prompt go along as text.
	let mut chat = rewound(true);
	let error = RpcError {
		code:    -32603,
		message: "Failed to fork session s1: failed to fork conversation s1: forking is not \
		          supported for conversations that have invoked subagents"
			.to_owned(),
		data:    None,
	};
	chat.reply(|p| matches!(p, Pending::Fork), Err(error));
	assert_eq!(chat.wire(4)[3]["method"], "session/new");
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s3"})));
	assert_eq!(chat.app.draft.composer.text, "second");
	let texts: Vec<&str> = (0..chat.app.transcript.items().len())
		.filter_map(|i| chat.app.transcript.user_text(i))
		.collect();
	assert_eq!(texts, ["first"]);
	assert!(
		!chat
			.app
			.transcript
			.items()
			.iter()
			.any(|item| matches!(item.entry, Entry::Error { .. }))
	);
	// The new session counts its steps from the start, so the kept answer's id
	// names another message there: editing again can't cut at it.
	chat.submit("second", Delivery::Interrupt);
	let update = serde_json::from_value(json!({"sessionUpdate": "agent_message_chunk",
		"messageId": "step-2", "content": {"type": "text", "text": "TWO"}}))
	.expect("a reply chunk");
	let note = acp::SessionNotification::new(acp::SessionId::new("s3"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	chat.answer(Some("second"), Ok(json!({"stopReason": "end_turn"})));
	let second = (0..chat.app.transcript.items().len())
		.find(|&i| chat.app.transcript.user_text(i) == Some("second"))
		.expect("the second prompt");
	chat.app.edit(second);
	assert_eq!(chat.wire(6)[5]["method"], "session/new");

	// An older agy sends no ids to cut at.
	assert_eq!(rewound(false).wire(3)[2]["method"], "session/new");
}

/// The agent was stopped after a call: its last message is before the call,
/// and only its session cursor is after it.
#[test]
fn rewinding_past_a_stopped_turn_keeps_the_call_it_made() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"fork": {}},
			"promptCapabilities": {"image": true}},
	}));
	chat.app.launch.agent.id = "other".to_owned();
	chat.submit("first", Delivery::Interrupt);
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "agent_message_chunk", "messageId": "msg_1",
			"content": {"type": "text", "text": "Let me look."}}),
	);
	chat.update_in(
		"s1",
		json!({"sessionUpdate": "tool_call", "toolCallId": "call_1", "title": "Read notes",
			"kind": "read", "status": "completed", "rawInput": {"file_path": "/notes"},
			"content": [{"type": "content", "content": {"type": "text", "text": "the launch code"}}]}),
	);
	chat.answer(Some("first"), Ok(json!({"stopReason": "cancelled"})));
	for session in ["s1", "another"] {
		let anchor = ext::Anchor::AfterTool("call_1".to_owned());
		let cursor = ext::Cursor { id: format!("after:{session}"), at: anchor };
		let session_id = acp::SessionId::new(session);
		chat
			.app
			.event(&mut chat.ui, Event::Cursor { session_id, cursor });
	}
	let second = chat.app.transcript.items().len();
	chat.submit("second", Delivery::Interrupt);
	chat.answer(Some("second"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.edit(second);
	let fork = &chat.wire(3)[2];
	assert_eq!(fork["method"], "session/fork");
	assert_eq!(fork["params"]["cursorId"], "after:s1");

	// Refused, the next prompt brings the call itself.
	let refused = RpcError::new(RpcError::INVALID_PARAMS, "no such cursor");
	chat.reply(|p| matches!(p, Pending::Fork), Err(refused));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	chat.submit("edited", Delivery::Interrupt);
	let ids = chat.app.requests.ids(|p| matches!(p, Pending::Prompt(_)));
	assert_eq!(ids.len(), 1, "requests in flight");
	let request = chat.app.requests.answered(ids[0]).expect("in flight");
	let blocks = &request.params["prompt"];
	let history = blocks[0]["text"].as_str().expect("the context block");
	assert!(history.contains("Let me look.") && history.contains("the launch code"), "{history}");
	assert_eq!(blocks[1]["text"], "edited");
}

#[test]
fn a_launch_model_switches_with_its_effort_after_the_model_is_agreed() {
	let config = |current_model: &str, current_level: &str, levels: &[&str]| {
		let levels: Vec<_> = levels
			.iter()
			.map(|level| json!({"value": level, "name": level}))
			.collect();
		serde_json::from_value::<Vec<acp::SessionConfigOption>>(json!([
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": current_model, "options": [
					{"value": "ocgo/default", "name": "ocgo/default"},
					{"value": "other/model", "name": "other/model"}]},
			{"id": "thought_level", "name": "Thinking", "category": "thought_level", "type": "select",
				"currentValue": current_level, "options": levels}
		]))
		.expect("options")
	};
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "pi-acp", "title": "pi ACP adapter", "version": "0.0.36"},
	}));
	chat.app.launch.model = Some("other/model".to_owned());
	chat.app.launch.effort = Some("high".to_owned());
	chat.app.launch.prompt = Some("hi".to_owned());
	let id = acp::SessionId::new("s1");
	chat.app.adopt(
		&mut chat.ui,
		id,
		None,
		Some(config("ocgo/default", "low", &["low"])),
		Preset::default(),
	);
	// The model goes first; the effort waits for the model it belongs to,
	// and the prompt waits for both.
	assert_eq!(chat.sent(1), ["session/set_config_option"]);
	let model = &chat.wire(1)[0]["params"];
	assert_eq!((&model["configId"], &model["value"]), (&json!("model"), &json!("other/model")));
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	let new_config = config("other/model", "low", &["low", "high"]);
	chat.reply(
		|p| matches!(p, Pending::SetConfig { effort: Some(_), .. }),
		Ok(json!({"configOptions": new_config})),
	);
	// Now `high` is matched against the new model's levels.
	let level = &chat.wire(2)[1]["params"];
	assert_eq!((&level["configId"], &level["value"]), (&json!("thought_level"), &json!("high")));
	assert_eq!(texts(&chat.app.prompts.queue), ["hi"]);
	let final_config = config("other/model", "high", &["low", "high"]);
	chat.reply(
		|p| matches!(p, Pending::SetConfig { effort: None, .. }),
		Ok(json!({"configOptions": final_config})),
	);
	assert_eq!(chat.prompted(1), ["hi"]);
}

#[test]
fn a_launch_model_pattern_resolves_uniquely_or_holds_the_prompt() {
	let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": "openai/gpt-5", "options": [
				{"value": "openai/gpt-5", "name": "OpenAI GPT-5"},
				{"value": "anthropic/claude-sonnet-4-5", "name": "Claude Sonnet 4.5"}]},
	]))
	.expect("options");
	let mut chat = Chat::with(json!({"protocolVersion": 1, "agentInfo": {"name": "pi-acp"}}));
	chat.app.launch.agent.id = "pi".to_owned();
	chat.app.transcript.session.config = config.clone();
	assert!(chat.app.apply_model("anthropic/sonnet", None, By::User));
	let picked = &chat.wire(1)[0]["params"];
	assert_eq!(
		(&picked["configId"], &picked["value"]),
		(&json!("model"), &json!("anthropic/claude-sonnet-4-5"))
	);

	let mut chat = Chat::with(json!({"protocolVersion": 1, "agentInfo": {"name": "pi-acp"}}));
	chat.app.launch.agent.id = "pi".to_owned();
	chat.app.draft.composer.set("typed", None);
	chat.app.launch.model = Some("no-such-model".to_owned());
	chat.app.launch.prompt = Some("hi".to_owned());
	let id = acp::SessionId::new("s1");
	chat
		.app
		.adopt(&mut chat.ui, id, None, Some(config), Preset::default());
	assert!(chat.app.requests.ids(|_| true).is_empty(), "no model change");
	assert_eq!(chat.app.draft.composer.text, "hi\ntyped");
	assert!(chat.app.prompts.queue.is_empty());
	let warned = chat.app.transcript.items().iter().any(|item| {
		matches!(&item.entry, Entry::Notice { tone: Tone::Warning, text, .. } if text.contains("no-such-model"))
	});
	assert!(warned);
}

#[test]
fn a_model_pattern_picks_the_model_pi_would() {
	let models = |ids: &[&str]| -> Vec<acp::SessionConfigOption> {
		let options: Vec<Value> = ids
			.iter()
			.map(|id| json!({"value": id, "name": id}))
			.collect();
		serde_json::from_value(json!([{"id": "model", "name": "Model", "category": "model",
			"type": "select", "currentValue": ids[0], "options": options}]))
		.expect("options")
	};
	let config = models(&[
		"openai/gpt-5",
		"openai/gpt-5-mini",
		"anthropic/claude-sonnet-4",
		"anthropic/claude-sonnet-4-5",
		"anthropic/claude-sonnet-4-5-20250929",
		"openrouter/gpt-5-mini",
	]);
	let picked =
		|wanted: &str| pi_model_pick(&config, wanted).map(|(_, value, _)| value.0.to_string());
	assert_eq!(picked("Sonnet").as_deref(), Some("anthropic/claude-sonnet-4-5"));
	assert_eq!(picked("20250929").as_deref(), Some("anthropic/claude-sonnet-4-5-20250929"));
	assert_eq!(picked("gpt-5").as_deref(), Some("openai/gpt-5"));
	assert_eq!(picked("openai/mini").as_deref(), Some("openai/gpt-5-mini"));
	assert_eq!(picked("mini"), None, "two providers have it");
	assert_eq!(picked("gemini"), None);
}

#[test]
fn only_antigravity_takes_a_model_name_for_the_id_it_spells() {
	let mut agy = Chat::agy();
	agy.app.session.legacy = legacy::Models::from_response(&agy_session());
	agy.app.apply_model("Gemini 4 Neon (XHigh)", None, By::User);
	assert_eq!(agy.wire(1)[0]["params"]["modelId"], "gemini-4-neon-xhigh");
	// Grok lists `grok-4` as `Grok 4`: `grok/4` names neither.
	let mut grok = Chat::agy();
	grok.app.launch.agent.id = "grok".to_owned();
	grok.app.session.legacy = legacy::Models::from_response(&json!({"sessionId": "s1", "models": {
		"currentModelId": "grok-3", "availableModels": [
			{"modelId": "grok-3", "name": "Grok 3"}, {"modelId": "grok-4", "name": "Grok 4"}]}}));
	grok.app.apply_model("grok/4", None, By::User);
	assert!(grok.app.requests.ids(|_| true).is_empty(), "no model change");
	let warned = grok.app.transcript.items().iter().any(|item| {
		matches!(&item.entry, Entry::Notice { tone: Tone::Warning, text, .. } if text.contains("grok/4"))
	});
	assert!(warned);
}

#[test]
fn the_model_a_chat_opened_on_can_be_named_again_after_a_change() {
	let neon =
		|level| vec![agy_models("gemini-4-neon"), agy_levels(level, &["low", "high", "xhigh"])];
	let pick =
		|chat: &mut Chat, model| assert_eq!(chat.app.local(&mut chat.ui, "model", model), Ran::Done);
	// agy opened the chat on Neon (High), and its `models` list still says so
	// once its options tell another level or model.
	for options in [neon("xhigh"), vec![agy_models("orchestrator-neon")]] {
		let mut chat = agy_choosing(&options);
		pick(&mut chat, "Gemini Neon (High)");
		assert_eq!(chat.app.requests.ids(|_| true).len(), 1, "a model change");
		let sent = &chat.wire(1)[0];
		assert_eq!(sent["method"], "session/set_model");
		assert_eq!(sent["params"]["modelId"], "gemini-4-neon-high");
	}
	// Nothing changes where the chat is still on it.
	let mut chat = agy_choosing(&neon("high"));
	pick(&mut chat, "Gemini Neon (High)");
	assert!(!chat.app.settling());
	// agy answers a change before its options tell it.
	pick(&mut chat, "Gemini Neon (XHigh)");
	chat.reply(|p| matches!(p, Pending::SetLegacyModel { .. }), Ok(json!({})));
	pick(&mut chat, "Gemini Neon (High)");
	assert!(chat.app.settling());
}

#[test]
fn own_tools_turn_off_fs_and_terminals() {
	let host = params(&client_caps(true));
	assert_eq!(host["fs"], json!({"readTextFile": true, "writeTextFile": true}));
	assert_eq!(host["terminal"], json!(true));
	assert_eq!(host["_meta"]["terminal_output"], json!(true));
	assert_eq!(host["plan"], json!({}));
	assert_eq!(host["subagents"], json!({}));
	let own = params(&client_caps(false));
	assert_eq!(own["fs"], json!({"readTextFile": false, "writeTextFile": false}));
	assert_eq!(own["terminal"], json!(false));
	assert_eq!(own["_meta"].get("terminal_output"), None);
	assert_eq!(own["plan"], json!({}));
}

#[test]
fn claudes_thinking_follows_max_thinking_tokens() {
	let adaptive = json!({"type": "adaptive", "display": "summarized"});
	assert_eq!(thinking(None), Some(adaptive.clone()));
	assert_eq!(
		thinking(Some("8000")),
		Some(json!({"type": "enabled", "budgetTokens": 8000, "display": "summarized"}))
	);
	assert_eq!(thinking(Some("0")), None);
	assert_eq!(thinking(Some("lots")), Some(adaptive.clone()));
	let meta = claude_meta(Some(adaptive.clone()), false);
	assert_eq!(
		Value::Object(meta.clone()),
		json!({"claudeCode": {"options": {"thinking": adaptive}}})
	);
	// A fork point rides along with it.
	let fork = ext::fork_meta("msg_1", Some("sha256:ab"), Some(2));
	let both = merge_meta(Some(meta), fork);
	assert!(both.contains_key("claudeCode"));
	assert_eq!(both["jetbrains"]["air"]["fork"]["messageId"], json!("msg_1"));
	assert_eq!(merge_meta(None, acp::Meta::new()), acp::Meta::new());
	// Flags typed with `claude` sit beside the thinking, not over it.
	let Value::Object(typed) = json!({"claudeCode": {"options": {"extraArgs": {"bare": null}}}})
	else {
		unreachable!("an object");
	};
	let both = merge_meta(Some(both), typed);
	assert_eq!(
		both["claudeCode"],
		json!({"options": {"thinking": adaptive, "extraArgs": {"bare": null}}})
	);
}

#[test]
fn only_the_built_in_claude_is_asked_for_its_own_messages_and_what_was_typed_wins() {
	let mut chat = Chat::opening();
	let launch = &mut chat.app.launch;
	launch.agent.id = "claude".to_owned();
	let Value::Object(typed) = json!({"claudeCode": {"options": {"extraArgs": {"bare": null}}}})
	else {
		unreachable!("an object");
	};
	launch.forward.meta = typed.clone();
	let sent = chat.app.session_meta().expect("a meta");
	assert_eq!(
		sent["claudeCode"],
		json!({
			"options": {"extraArgs": {"bare": null}},
			"emitRawSDKMessages": ext::claude::raw_messages(),
		})
	);

	let forwarded = json!({"claudeCode": {"emitRawSDKMessages": false}});
	chat.app.launch.forward.meta = forwarded.as_object().cloned().expect("an object");
	assert_eq!(chat.app.session_meta().map(Value::Object), Some(forwarded));

	chat.app.launch.forward.meta = typed.clone();
	chat.app.launch.agent.source = Source::Custom;
	assert_eq!(chat.app.session_meta(), Some(typed));
	chat.app.launch.agent.id = "codex-acp".to_owned();
	chat.app.launch.agent.source = Source::BuiltIn;
	chat.app.launch.forward.meta.clear();
	assert_eq!(chat.app.session_meta(), None);
}

#[test]
fn refusal_auth_methods_merge_by_id_not_name() {
	let method = |id: &str, name: &str| {
		acp::AuthMethod::Agent(acp::AuthMethodAgent::new(id.to_owned(), name.to_owned()))
	};
	let mut methods = vec![method("oauth", "Sign in")];
	merge_methods(&mut methods, vec![
		method("oauth", "Sign in with a browser"),
		method("api-key", "Sign in"),
	]);
	let ids: Vec<&str> = methods.iter().map(|m| &*m.id().0).collect();
	assert_eq!(ids, ["oauth", "api-key"]);
	assert_eq!(methods[0], method("oauth", "Sign in"));
}

#[test]
fn qwen_turn_events_belong_to_their_session() {
	let open = acp::SessionId::new("s1");
	let ours = json!({"sessionId": "s1", "source": "goal"});
	let theirs = json!({"sessionId": "s2", "source": "goal"});
	let unnamed = json!({"source": "goal"});
	assert!(turn_is_ours(&ours, Some(&open)));
	assert!(!turn_is_ours(&theirs, Some(&open)));
	assert!(!turn_is_ours(&ours, None));
	assert!(turn_is_ours(&unnamed, Some(&open)));
}

#[test]
fn turns_settle_the_program_status() {
	let done = settled_of(&End::Response(json!({"stopReason": "end_turn"})));
	assert_eq!(done, (osc::State::Done, None));
	let stopped = settled_of(&End::Response(json!({"stopReason": "cancelled"})));
	assert_eq!(stopped, (osc::State::Idle, None));
	let failed = settled_of(&End::Failed { code: -32603, message: "quota".to_owned() });
	assert_eq!(failed, (osc::State::Error, Some("quota".to_owned())));
	assert_eq!(settled_of(&End::Interrupted), (osc::State::Idle, None));

	// Nothing happened yet: nothing to report.
	assert_eq!(run_status(None, None, None), None);
	assert_eq!(
		run_status(None, Some("Reading"), None),
		Some((osc::State::Working, None, Some("Reading")))
	);
	// A sheet blocks over a running turn; answered, the turn works on.
	let blocked = run_status(Some((osc::Kind::Permission, "npm test")), Some(""), Some(&done));
	assert_eq!(blocked, Some((osc::State::Blocked, Some(osc::Kind::Permission), Some("npm test"))));
	assert_eq!(run_status(None, Some(""), Some(&done)), Some((osc::State::Working, None, None)));
	assert_eq!(run_status(None, None, Some(&done)), Some((osc::State::Done, None, None)));
	assert_eq!(
		run_status(None, None, Some(&failed)),
		Some((osc::State::Error, None, Some("quota")))
	);
}

fn claude_with_sessions() -> Chat {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"list": {}, "resume": {}}}
	}));
	chat.app.launch.agent.id = CLAUDE.into();
	chat
}

#[test]
fn claude_resume_opens_the_current_folders_sessions() {
	use crate::overlays::picker::SESSIONS;

	let mut chat = claude_with_sessions();
	chat.app.draft.composer.set("/resume", None);
	chat.app.render(&mut chat.ui);
	assert!(chat.app.draft.completion.is_open());
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
	let sent = chat.wire(1);
	assert_eq!(sent[0]["method"], "session/list");
	assert_eq!(sent[0]["params"]["cwd"], json!(chat.app.launch.cwd));
	assert!(chat.app.overlays.contains(SESSIONS));
}

#[test]
fn claude_resume_loads_a_locally_indexed_session() {
	let mut chat = Chat::opening();
	chat.app.launch.agent.id = CLAUDE.into();
	chat.open_first(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.submit("/new", Delivery::Interrupt);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));

	let commands = chat.app.all_commands();
	assert!(commands.iter().any(|c| c.name == "resume"));
	chat.submit("/resume", Delivery::Interrupt);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert_eq!(chat.sent(3), ["session/new", "session/new", "session/load"]);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s1")));
}

#[test]
fn an_agent_keeps_its_own_resume() {
	let mut chat = claude_with_sessions();
	chat.update_in(
		"s1",
		json!({
			"sessionUpdate": "available_commands_update",
			"availableCommands": [{"name": "resume", "description": "Agent resume"}]
		}),
	);
	let commands = chat.app.all_commands();
	let own: Vec<_> = commands.iter().filter(|c| c.name == "resume").collect();
	assert!(matches!(own[..], [own] if own.detail == "Agent resume"));
	chat.submit("/resume", Delivery::Interrupt);
	assert_eq!(chat.wire(1)[0]["params"]["prompt"][0]["text"], "/resume");
}

#[test]
fn sessions_from_elsewhere_open_in_their_own_folder() {
	let here = Path::new("/work/app");
	let launch = vec![PathBuf::from("/work/shared")];
	let theirs = vec![PathBuf::from("/work/lib-extra")];
	assert_eq!(place_of(here, &launch, Some(Path::new("/work/lib")), &theirs), Place {
		cwd:      PathBuf::from("/work/lib"),
		add_dirs: theirs.clone(),
	});
	assert_eq!(place_of(here, &launch, Some(here), &theirs), Place {
		cwd:      here.to_path_buf(),
		add_dirs: vec![PathBuf::from("/work/shared"), PathBuf::from("/work/lib-extra")],
	});
	assert_eq!(place_of(here, &launch, None, &launch), Place {
		cwd:      here.to_path_buf(),
		add_dirs: launch.clone(),
	});
}

#[test]
fn the_folder_chip_reopens_the_session_there_and_the_chat_follows_once_it_opens() {
	let load = |p: &Pending| matches!(p, Pending::Load(_));
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	let here = chat.app.launch.cwd.clone();
	let (there, elsewhere) = (here.join("there"), here.join("elsewhere"));
	std::fs::create_dir(&there).expect("the folder");
	chat.submit("hello", Delivery::Interrupt);
	chat.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
	chat.pick_folder(&there);
	let sent = chat.wire(2);
	assert_eq!(sent[1]["method"], "session/load");
	assert_eq!(sent[1]["params"]["sessionId"], "s1");
	assert_eq!(sent[1]["params"]["cwd"], json!(there));
	assert_eq!(chat.app.launch.cwd, here);
	// Refused: the conversation comes back and the chat stays.
	chat.reply(load, Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.app.launch.cwd, here);
	assert_eq!(chat.cards(), 1);
	// Another pick waits for the session opening, which decides the folder.
	chat.pick_folder(&there);
	chat.pick_folder(&elsewhere);
	chat.reply(load, Ok(json!({})));
	assert_eq!(chat.app.launch.cwd, there);
	assert_eq!(chat.wire(3)[2]["params"]["cwd"], json!(there));
}

#[cfg(unix)]
#[test]
fn a_move_to_a_folder_that_cannot_be_entered_says_so_and_stays() {
	use std::os::unix::fs::PermissionsExt as _;

	if stencil_os::user::is_elevated() {
		return; // Root enters any folder.
	}
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	let here = chat.app.launch.cwd.clone();
	let locked = here.join("locked");
	std::fs::create_dir(&locked).expect("the folder");
	std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
	chat.pick_folder(&locked);
	assert_eq!(chat.app.launch.cwd, here);
	assert!(!chat.app.opening_session(), "nothing is asked of the agent");
	let hint = chat.app.screen.hint.as_ref().expect("a word on why");
	assert!(hint.text.contains(&*locked.to_string_lossy()), "{}", hint.text);
}

#[test]
fn a_malformed_load_discards_the_partial_replay_and_keeps_the_original_chat() {
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.submit("hello", Delivery::Interrupt);
	chat.stream("original");
	chat.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.reopen(acp::SessionId::new("s2"));
	chat.stream_in("s2", "partial replay");
	assert!(chat.says("partial replay"));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!(true)));
	chat.stream_in("s2", "late chunk");
	assert!(chat.says("original"));
	assert!(!chat.says("partial replay") && !chat.says("late chunk"));
	chat.submit("continue", Delivery::Interrupt);
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "s1");
}

#[test]
fn a_malformed_resume_at_startup_falls_back_to_a_new_session() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
	}));
	chat.app.session.id = None;
	chat.app.reopen(acp::SessionId::new("saved"));
	chat.reply(|p| matches!(p, Pending::Resume(_)), Ok(json!(true)));
	assert_eq!(chat.sent(2), ["session/resume", "session/new"]);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
	chat.submit("hello", Delivery::Interrupt);
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "fresh");
}

/// Starts reopening an `OpenCode` session from a different pane directory.
fn restore_open_code(folder: &str, capabilities: Value) -> (Chat, PathBuf, PathBuf) {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "OpenCode", "version": "2.6.6"},
		"agentCapabilities": capabilities,
	}));
	let saved = chat.app.launch.cwd.clone();
	let pane = saved.join(folder);
	chat.app.session.id = None;
	chat.app.launch.cwd.clone_from(&pane);
	chat.app.launch.start = crate::Start::Resume("saved".into());
	chat.app.open_start();
	(chat, saved, pane)
}

/// The structured refusal `OpenCode` returns for `session` under `cwd`, with
/// the session's own directory.
fn cwd_mismatch(session: &str, cwd: &Path, directory: &Path) -> RpcError {
	RpcError {
		code:    RpcError::INVALID_PARAMS,
		message: format!(
			"Invalid params: session {session} does not belong to cwd: {}",
			cwd.display()
		),
		data:    Some(json!({"sessionId": session, "cwd": cwd, "directory": directory})),
	}
}

#[test]
fn opencode_startup_reopens_the_saved_session_in_its_own_directory() {
	for (method, load, folder) in
		[("session/load", true, "Документы"), ("session/resume", false, "node_modules")]
	{
		let (mut chat, saved, pane) = restore_open_code(
			folder,
			json!({"loadSession": load, "sessionCapabilities": {"resume": {}}}),
		);
		let reopening = |p: &Pending| matches!(p, Pending::Load(_) | Pending::Resume(_));
		chat.reply(reopening, Err(cwd_mismatch("saved", &pane, &saved)));
		let sent = chat.wire(2);
		assert_eq!(sent[0]["method"], method);
		assert_eq!(sent[0]["params"]["cwd"], json!(pane));
		assert_eq!(sent[1]["method"], method);
		assert_eq!(sent[1]["params"]["sessionId"], "saved");
		assert_eq!(sent[1]["params"]["cwd"], json!(saved));
		assert_eq!(chat.app.launch.cwd, pane);
		chat.reply(reopening, Ok(json!({})));
		assert_eq!(chat.app.launch.cwd, saved);
		chat.submit("continue", Delivery::Interrupt);
		assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "saved");
	}
}

#[test]
fn opencode_startup_does_not_follow_a_second_directory_refusal() {
	let (mut chat, saved, pane) = restore_open_code("elsewhere", json!({"loadSession": true}));
	let load = |p: &Pending| matches!(p, Pending::Load(_));
	chat.reply(load, Err(cwd_mismatch("saved", &pane, &saved)));
	chat.reply(load, Err(cwd_mismatch("saved", &saved, &pane)));
	let sent = chat.wire(3);
	assert_eq!(sent[2]["method"], "session/new");
	assert_eq!(sent[2]["params"]["cwd"], json!(pane));
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
	chat.submit("continue", Delivery::Interrupt);
	assert_eq!(chat.wire(4)[3]["params"]["sessionId"], "fresh");
}

/// The transcript's warnings, and the messages of its error cards.
fn complaints(chat: &Chat) -> (Vec<&str>, Vec<&str>) {
	let (mut warnings, mut errors) = (Vec::new(), Vec::new());
	for item in chat.app.transcript.items() {
		match &item.entry {
			Entry::Notice { tone: Tone::Warning, text, .. } => warnings.push(text.as_str()),
			Entry::Error { message, .. } => errors.push(message.as_str()),
			_ => {},
		}
	}
	(warnings, errors)
}

#[test]
fn a_session_refused_outside_its_folder_gives_way_to_a_new_one_where_it_was_asked_for() {
	let new = |p: &Pending| matches!(p, Pending::New(..));
	let reopening = |p: &Pending| matches!(p, Pending::Load(_) | Pending::Resume(_));
	let home = Path::new("/work/home");
	for caps in [json!({"loadSession": true}), json!({"sessionCapabilities": {"resume": {}}})] {
		// A restored pane whose folder changed.
		let mut chat = Chat::with(json!({"protocolVersion": 1, "agentCapabilities": caps}));
		let here = chat.app.launch.cwd.clone();
		chat.app.session.id = None;
		chat.app.reopen(acp::SessionId::new("saved"));
		chat.reply(reopening, Err(cwd_mismatch("saved", &here, home)));
		let sent = chat.wire(2);
		assert_eq!(sent[1]["method"], "session/new");
		assert_eq!(sent[1]["params"]["cwd"], json!(here));
		chat.reply(new, Ok(json!({"sessionId": "fresh"})));
		assert_eq!(chat.app.session.id, Some(acp::SessionId::new("fresh")));
		let (warnings, errors) = complaints(&chat);
		assert_eq!(errors, [""; 0]);
		assert!(matches!(warnings.as_slice(), [why] if why.contains("/work/home")), "{warnings:?}");

		// The folder chip: the chat follows the new session there.
		let there = here.join("there");
		std::fs::create_dir(&there).expect("there");
		chat.pick_folder(&there);
		chat.reply(reopening, Err(cwd_mismatch("fresh", &there, home)));
		assert_eq!(chat.app.launch.cwd, here);
		chat.reply(new, Ok(json!({"sessionId": "moved"})));
		assert_eq!(chat.app.launch.cwd, there);
		assert_eq!(chat.app.session.id, Some(acp::SessionId::new("moved")));
	}
}

#[test]
fn other_invalid_params_on_reopening_still_show_the_agents_error() {
	let mut chat =
		Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.app.reopen(acp::SessionId::new("gone"));
	let missing = RpcError {
		data: Some(json!({"sessionId": "gone"})),
		..RpcError::new(RpcError::INVALID_PARAMS, "Invalid params: session not found: gone")
	};
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(missing));
	assert_eq!(complaints(&chat), (vec![], vec!["Invalid params: session not found: gone"]));
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s1")));
}

#[test]
fn continuing_skips_subagents_sessions() {
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"list": {}}},
	}));
	chat.app.session.id = None;
	chat.app.launch.start = crate::Start::Continue;
	chat.app.open_start();
	chat.reply(
		|p| matches!(p, Pending::Newest),
		Ok(json!({"sessions": [
			{"sessionId": "child", "cwd": "/w", "updatedAt": "2026-12-22T15:21:00.000Z",
				"_meta": {"opencode/child-session": {"id": "child", "parentID": "mine"}}},
			{"sessionId": "mine", "cwd": "/w", "updatedAt": "2026-12-22T15:20:00.000Z"},
			{"sessionId": "older", "cwd": "/w", "updatedAt": "2026-12-22T15:19:00.000Z"},
		]})),
	);
	let sent = chat.wire(2);
	assert_eq!(sent[1]["method"], "session/load");
	assert_eq!(sent[1]["params"]["sessionId"], "mine");
}

#[test]
fn opencode_startup_replaces_a_session_that_was_deleted() {
	let (mut chat, ..) = restore_open_code("", json!({"loadSession": true}));
	let gone = RpcError {
		code:    RpcError::INVALID_PARAMS,
		message: "Invalid params: session not found: saved".into(),
		data:    Some(json!({"sessionId": "saved"})),
	};
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(gone));
	assert_eq!(chat.sent(2), ["session/load", "session/new"]);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
	let failed = |item: &crate::transcript::Item| matches!(item.entry, Entry::Error { .. });
	assert!(!chat.app.transcript.items().iter().any(failed));
	chat.submit("hello", Delivery::Interrupt);
	assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "fresh");
}

/// The error cards and the notices of tone info in `chat`'s transcript.
fn told(chat: &Chat) -> (usize, usize) {
	let count = |of: fn(&Entry) -> bool| {
		let items = chat.app.transcript.items();
		items.iter().filter(|item| of(&item.entry)).count()
	};
	(
		count(|entry| matches!(entry, Entry::Error { .. })),
		count(|entry| matches!(entry, Entry::Notice { tone: Tone::Info, .. })),
	)
}

/// The protocol's refusal of a request naming a session the agent has not,
/// as Claude Code's adapter 0.120.1 answers the load of one that was never
/// prompted.
fn unknown_session(id: &str) -> RpcError {
	RpcError {
		code:    RpcError::RESOURCE_NOT_FOUND,
		message: "Resource not found".into(),
		data:    Some(json!({"sessionId": id})),
	}
}

#[test]
fn startup_replaces_a_session_the_agent_does_not_know() {
	let reopening = |p: &Pending| matches!(p, Pending::Load(_) | Pending::Resume(_));
	let restore = |caps: Value| {
		let mut chat = Chat::with(json!({"protocolVersion": 1, "agentCapabilities": caps}));
		chat.app.session.id = None;
		chat.app.launch.start = crate::Start::Resume("saved".into());
		chat.app.open_start();
		chat
	};
	for (method, caps) in [
		("session/load", json!({"loadSession": true})),
		("session/resume", json!({"sessionCapabilities": {"resume": {}}})),
	] {
		let mut chat = restore(caps);
		chat.reply(reopening, Err(unknown_session("saved")));
		assert_eq!(chat.sent(2), [method, "session/new"]);
		// It is said in a line, and nothing keeps the chat from a prompt.
		assert_eq!(told(&chat), (0, 1));
		assert_eq!(chat.app.agent.failure, None);
		chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
		chat.submit("hello", Delivery::Interrupt);
		assert_eq!(chat.wire(3)[2]["params"]["sessionId"], "fresh");
	}
	// What the agent misses is another session's, or no session at all: an
	// error like any other.
	for data in [json!({"sessionId": "other"}), json!({"uri": "file:///work/notes"})] {
		let mut chat = restore(json!({"loadSession": true}));
		let missing = RpcError { data: Some(data), ..unknown_session("saved") };
		chat.reply(reopening, Err(missing));
		assert_eq!(told(&chat), (1, 0));
	}
}

#[test]
fn a_restarted_agent_replaces_the_session_nobody_wrote_in_without_a_word() {
	let opens = |sent: &[Value]| sent.iter().filter(|m| m["method"] == "session/new").count();
	let mut chat =
		Chat::opened(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	let before = told(&chat);
	// As a restart leaves it: the session it had is the one to come back to.
	chat.app.session.id = None;
	chat.app.launch.start = crate::Start::Resume("s1".into());
	chat.app.open_start();
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(unknown_session("s1")));
	chat.wire_until(|sent| opens(sent) == 2);
	assert_eq!(told(&chat), before);
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "fresh"})));
	chat.submit("hello", Delivery::Interrupt);
	let prompt = |m: &Value| m["method"] == "session/prompt";
	let sent = chat.wire_until(|sent| sent.iter().any(prompt));
	let sent = sent.iter().find(|m| prompt(m)).expect("the prompt");
	assert_eq!(sent["params"]["sessionId"], "fresh");
}

#[test]
fn continuing_skips_the_sessions_of_subagents() {
	let newest = |p: &Pending| matches!(p, Pending::Newest);
	let child = |id: &str| {
		json!({"sessionId": id, "cwd": "/w", "updatedAt": "2026-12-02T00:00:00Z",
			"_meta": {"opencode/child-session": {"id": id, "parentID": "own"}}})
	};
	let own = json!({"sessionId": "own", "cwd": "/w", "updatedAt": "2026-12-01T00:00:00Z"});
	let mut chat = Chat::with(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"list": {}}},
	}));
	chat.app.session.id = None;
	chat.app.launch.start = crate::Start::Continue;
	chat.app.open_start();
	// A page of nothing but subagents' sessions isn't the end.
	chat.reply(newest, Ok(json!({"sessions": [child("c1")], "nextCursor": "more"})));
	chat.reply(newest, Ok(json!({"sessions": [child("c2"), own]})));
	let sent = chat.wire(3);
	assert_eq!(sent[1]["params"]["cursor"], "more");
	assert_eq!(sent[2]["method"], "session/load");
	assert_eq!(sent[2]["params"]["sessionId"], "own");
}

#[test]
fn auto_approval_allows_once_and_leaves_plans_to_the_user() {
	let request = |kind: &str, options: Value| -> acp::RequestPermissionRequest {
		serde_json::from_value(json!({
			"sessionId": "s1",
			"toolCall": {"toolCallId": "t1", "title": "Run", "kind": kind},
			"options": options,
		}))
		.expect("a permission request")
	};
	let always = json!({"optionId": "always", "name": "Always", "kind": "allow_always"});
	let once = json!({"optionId": "once", "name": "Once", "kind": "allow_once"});
	let all = json!([always, once]);
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let mut ask = |auto: bool, id: u64, request: acp::RequestPermissionRequest| {
		chat.app.launch.auto_approve = auto;
		chat
			.app
			.event(&mut chat.ui, Event::Permission { id: json!(id), request });
		chat.app.requests.next_waiting(&chat.app.overlays).is_some()
	};
	assert!(ask(false, 1, request("execute", all.clone())));
	assert!(ask(true, 2, request("switch_mode", all.clone())));
	assert!(ask(true, 3, request("execute", json!([always]))));
	assert!(!ask(true, 4, request("execute", all)));
	let sent = chat.wire(1);
	assert_eq!(sent.len(), 1);
	assert_eq!(sent[0]["id"], 4);
	assert_eq!(sent[0]["result"]["outcome"], json!({"outcome": "selected", "optionId": "once"}));
}

#[test]
fn a_superseded_load_cannot_steal_the_next_prompt_or_undo_a_newer_replay() {
	for cancelled in [false, true] {
		let mut chat =
			Chat::with(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
		chat.app.reopen(acp::SessionId::new("s2"));
		let id = chat.wire(1)[0]["id"].as_u64().expect("load id");
		if cancelled {
			// Esc already withdrew this load; switching must not cancel it twice.
			chat.app.abandon(|p| matches!(p, Pending::Load(_)));
		}
		chat.app.reopen(acp::SessionId::new("s3"));
		chat.stream_in("s3", "latest replay");
		if cancelled {
			let result = Err(RpcError::new(-32800, "cancelled"));
			chat.app.event(&mut chat.ui, Event::Answer { id, result });
		}
		let latest = acp::SessionId::new("s3");
		chat.reply(|p| matches!(p, Pending::Load(s) if *s == latest), Ok(Value::Null));
		if !cancelled {
			chat
				.app
				.event(&mut chat.ui, Event::Answer { id, result: Ok(json!({})) });
		}
		assert!(chat.says("latest replay"));
		chat.submit("continue", Delivery::Interrupt);
		let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/prompt"));
		let cancelled_ids: Vec<_> = sent
			.iter()
			.filter(|m| m["method"] == "$/cancel_request")
			.map(|m| &m["params"]["requestId"])
			.collect();
		assert_eq!(cancelled_ids, [&json!(id)]);
		let prompt = sent
			.iter()
			.find(|m| m["method"] == "session/prompt")
			.unwrap();
		assert_eq!(prompt["params"]["sessionId"], "s3");
	}
}

#[test]
fn a_new_session_stands_in_for_one_the_agent_cant_reopen_once_it_opens() {
	let new = |p: &Pending| matches!(p, Pending::New(..));
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let here = chat.app.launch.cwd.clone();
	let there = here.join("there");
	std::fs::create_dir(&there).expect("the folder");
	chat.pick_folder(&there);
	let sent = chat.wire(1);
	assert_eq!(sent[0]["method"], "session/new");
	assert_eq!(sent[0]["params"]["cwd"], json!(there));
	// Refused: the chat and its session stay.
	chat.reply(new, Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.app.launch.cwd, here);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s1")));
	// Opened: the chat follows it and says why the conversation stayed.
	chat.pick_folder(&there);
	chat.reply(new, Ok(json!({"sessionId": "s2"})));
	assert_eq!(chat.app.launch.cwd, there);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
	let warned = chat
		.app
		.transcript
		.items()
		.iter()
		.any(|item| matches!(item.entry, Entry::Notice { tone: Tone::Warning, .. }));
	assert!(warned);
}

#[test]
fn clear_starts_a_new_chat_when_the_agent_has_no_own() {
	// Antigravity's own interface has it; no table tells of the other's.
	for source in [Source::BuiltIn, Source::Custom] {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.app.launch.agent.source = source;
		chat.app.draft.composer.set("/clear", None);
		let offered = chat.app.completions();
		assert_eq!(offered.iter().filter(|c| c.name == "clear").count(), 1);
		chat.submit("/clear", Delivery::Interrupt);
		assert_eq!(chat.sent(1), ["session/new"]);
		chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
		assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
	}
}

#[test]
fn clear_with_more_text_goes_to_the_agent() {
	for draft in ["/clear the build folder", "/clear\n\nA pasted explanation\nof two lines"] {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.app.launch.agent.source = Source::Custom;
		chat.submit(draft, Delivery::Interrupt);
		assert_eq!(chat.sent(1), ["session/prompt"]);
		assert_eq!(chat.prompted(1), [draft]);
	}
}

#[test]
fn an_agent_keeps_its_own_clear() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.launch.agent.source = Source::Custom;
	chat.app.transcript.session.commands =
		vec![acp::AvailableCommand::new("clear", "The agent's own")];
	let commands = chat.app.all_commands();
	let own: Vec<_> = commands.iter().filter(|c| c.name == "clear").collect();
	assert!(matches!(own[..], [own] if own.detail == "The agent's own"));
	chat.submit("/clear", Delivery::Interrupt);
	assert_eq!(chat.prompted(1), ["/clear"]);
}

/// A plan quota snapshot with the 5-hour and weekly windows used at
/// `five_hour` and `seven_day` percent.
fn quota_snapshot(five_hour: u64, seven_day: u64) -> Value {
	json!({ "pools": [
		{ "poolId": "plan", "label": "Plan usage", "meters": [
			{ "meterId": "five_hour", "label": "5-hour limit", "usedPercent": five_hour,
				"window": "PT5H", "status": "ok", "resetsAt": "2035-01-15T14:00:00Z" },
			{ "meterId": "seven_day", "label": "Weekly limit", "usedPercent": seven_day,
				"window": "P7D", "status": "ok", "resetsAt": "2035-01-20T14:00:00Z" },
		] },
	] })
}

/// The reset tooltip `dock` shows for the RFC 3339 time `at`.
fn reset_title(at: &str) -> String {
	let at = at
		.parse::<jiff::Timestamp>()
		.expect("a timestamp")
		.as_second();
	let time = jiff::Timestamp::from_second(at)
		.expect("a timestamp")
		.to_zoned(jiff::tz::TimeZone::system())
		.strftime("%a %H:%M")
		.to_string();
	stencil_i18n::tr!("view_dock.resets_at", time = time)
}

#[test]
fn the_dock_counts_the_tokens_of_the_sessions_turns_for_what_sums_chats() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1}));
	for (at, total) in [(1_000, 700), (5_000, 41_300)] {
		chat.app.transcript.submit("go", 0, at);
		let usage = json!({"stopReason": "end_turn", "usage": {"totalTokens": total}});
		chat
			.app
			.transcript
			.end_turn(End::Response(usage), at + 2_000);
	}
	fn counted(node: &Node<Msg>) -> Option<u64> {
		let count = node.props().get("tokens").and_then(Value::as_u64);
		count.or_else(|| node.child_nodes().iter().find_map(counted))
	}
	// Its text rounds them (`42K`); the number is whole.
	assert_eq!(chat.dock().iter().find_map(counted), Some(42_000));
}

#[test]
fn a_quota_capable_session_open_shows_plan_usage_before_the_first_prompt() {
	let mut chat = Chat::opened(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"quota": {}},
	}));
	assert_eq!(chat.sent(2), ["session/new", "quota/status"]);
	chat.reply(|p| matches!(p, Pending::QuotaStatus), Ok(quota_snapshot(41, 12)));
	let facts = chat.limit_facts();
	assert_eq!(facts.len(), 2);
	assert_eq!(facts[0].0, "5h 41%");
	assert_eq!(facts[0].1.as_deref(), Some(reset_title("2035-01-15T14:00:00Z").as_str()));
	assert_eq!(facts[1].0, "7d 12%");
	assert_eq!(facts[1].1.as_deref(), Some(reset_title("2035-01-20T14:00:00Z").as_str()));
	assert_eq!(chat.cards(), 0, "before the first prompt");

	// A legacy rate-limit event no longer replaces the snapshot's figures.
	let update: acp::SessionUpdate = serde_json::from_value(json!({
		"sessionUpdate": "usage_update", "used": 1, "size": 2,
		"_meta": {"_claude/rateLimit": {
			"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.9
		}},
	}))
	.expect("valid update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	assert_eq!(
		chat
			.app
			.transcript
			.session
			.limits
			.five_hour
			.as_ref()
			.and_then(|l| l.utilization),
		Some(0.9)
	);
	assert_eq!(chat.limit_facts()[0].0, "5h 41%");
}

#[test]
fn a_session_open_without_quota_capability_keeps_rate_limits() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1}));
	assert!(
		chat
			.app
			.requests
			.ids(|p| matches!(p, Pending::QuotaStatus))
			.is_empty()
	);
	assert_eq!(chat.sent(1), ["session/new"]);
	assert!(chat.limit_facts().is_empty());

	let update: acp::SessionUpdate = serde_json::from_value(json!({
		"sessionUpdate": "usage_update", "used": 1, "size": 2,
		"_meta": {"_claude/rateLimit": {
			"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.5
		}},
	}))
	.expect("valid update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	let facts = chat.limit_facts();
	assert_eq!(facts.len(), 2);
	assert_eq!(facts[0].0, "5h 50%");
	assert_eq!(facts[1].0, "7d N/A");
}

#[test]
fn a_prompt_after_the_agent_exited_waits_for_a_restart() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
	chat.submit("one more", Delivery::Interrupt);
	assert_eq!(chat.cards(), 0, "the prompt isn't shown as sent");
	assert_eq!(chat.running(), None, "no turn is started");
	assert_eq!(chat.app.prompts.queue.len(), 1, "the prompt waits for the agent");
}

#[test]
fn a_refused_session_load_keeps_the_quota_snapshot_until_the_connection_ends() {
	let mut chat = Chat::opened(json!({
		"protocolVersion": 1,
		"agentCapabilities": {"quota": {}, "loadSession": true},
	}));
	assert_eq!(chat.sent(2), ["session/new", "quota/status"]);
	chat.reply(|p| matches!(p, Pending::QuotaStatus), Ok(quota_snapshot(41, 12)));
	let there = chat.app.launch.cwd.join("there");
	std::fs::create_dir(&there).expect("the folder");
	chat.pick_folder(&there);
	assert_eq!(chat.wire(3)[2]["method"], "session/load");

	let pushed = QuotaStatus::parse(&quota_snapshot(55, 20)).expect("a snapshot");
	chat.app.event(&mut chat.ui, Event::QuotaStatus(pushed));
	chat.reply(|p| matches!(p, Pending::Load(_)), Err(RpcError::new(-32603, "no such folder")));
	assert_eq!(chat.limit_facts()[0].0, "5h 55%");

	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
	assert!(chat.app.agent.quota.limits.is_none());
	assert!(chat.limit_facts().is_empty());
}

#[test]
fn all_folders_lists_without_the_cwd_filter() {
	let here = Path::new("/work/app");
	let mine = params(&list_request(here, overlay::Scope::Here, None));
	assert_eq!(mine, json!({"cwd": "/work/app"}));
	let all = params(&list_request(here, overlay::Scope::All, Some("c2".to_owned())));
	assert_eq!(all, json!({"cursor": "c2"}));
}

#[test]
fn an_exported_log_has_each_message_then_stderr_and_initialize() {
	let at = Timestamp::from_second(1_791_892_800).expect("a timestamp");
	assert_eq!(log_name("claude", at), "claude-20261013-120000.jsonl");
	let message = |direction, json: &str| traffic::Message {
		at,
		direction,
		method: Some("session/new".to_owned()),
		id: Some(json!(1)),
		error: false,
		bytes: json.len(),
		json: json.to_owned(),
	};
	let messages = vec![
		message(traffic::Direction::Out, r#"{"jsonrpc":"2.0","id":1,"method":"session/new"}"#),
		message(traffic::Direction::In, r#"{"jsonrpc":"2.0","id":1,"res … [truncated: 99 bytes]"#),
	];
	let init: acp::InitializeResponse = serde_json::from_value(json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "claude-agent-acp", "version": "1.2.3"},
		"authMethods": [{"id": "claude-login", "name": "Log in"}]
	}))
	.expect("an initialize answer");
	let text = log_text(&messages, &["boom".to_owned()], Some(&init));
	let lines: Vec<Value> = text
		.lines()
		.map(|l| serde_json::from_str(l).expect("a JSON line"))
		.collect();
	assert_eq!(lines.len(), 3);
	assert_eq!(lines[0]["dir"], json!("out"));
	assert_eq!(lines[0]["json"]["method"], json!("session/new"));
	assert_eq!(lines[1]["dir"], json!("in"));
	assert!(lines[1]["json"].is_string(), "a cut message stays text");
	assert_eq!(lines[2]["stderr"], json!(["boom"]));
	assert_eq!(lines[2]["initialize"]["agentInfo"]["version"], json!("1.2.3"));
	assert_eq!(lines[2]["initialize"]["authMethods"], json!(["claude-login"]));
	let empty: Value = serde_json::from_str(&log_text(&[], &[], None)).expect("one JSON line");
	assert_eq!(empty, json!({"stderr": [], "initialize": null}));
}

#[test]
fn preempted_turns_quiet_cancellations_without_hiding_failures() {
	let cancelled = json!({"stopReason": "cancelled", "usage": {"totalTokens": 42}});
	assert!(matches!(
		preempted_end(End::Response(cancelled.clone())),
		End::Preempted(Some(v)) if v == cancelled
	));
	assert!(matches!(preempted_end(End::Interrupted), End::Preempted(None)));
	assert!(matches!(
		preempted_end(End::Response(json!({"stopReason": "end_turn"}))),
		End::Response(_)
	));
	assert!(matches!(
		preempted_end(End::Failed { code: -32603, message: "boom".to_owned() }),
		End::Failed { .. }
	));
	assert_eq!(settled_of(&End::Preempted(None)), (osc::State::Idle, None));
}

#[test]
fn composer_placeholder_uses_session_title_once_named() {
	assert_eq!(
		serde_json::to_value(placeholder(Some("Frame queue"), "Antigravity")).unwrap(),
		json!([{"t": "“Frame queue”", "s": "em"}])
	);
	assert_eq!(
		serde_json::to_value(placeholder(Some("   "), "Antigravity")).unwrap(),
		json!("Ask Antigravity — / commands · @ files")
	);
	assert_eq!(
		serde_json::to_value(placeholder(None, "Antigravity")).unwrap(),
		json!("Ask Antigravity — / commands · @ files")
	);
}

#[test]
fn delegate_options_are_cached_on_session_open_and_config_update() {
	let mut chat = Chat::agy();
	let session = agy_session();
	let config = serde_json::from_value(session["configOptions"].clone()).unwrap();
	chat.app.session.legacy = legacy::Models::from_response(&session);
	chat
		.app
		.adopt(&mut chat.ui, acp::SessionId::new("s1"), None, Some(config), Preset::default());
	let cached = crate::delegate_options::read_all(&chat.app.launch.state_dir);
	assert!(cached["agy"].known);
	assert!(!cached["agy"].model.is_empty());
	assert!(!cached["agy"].effort.is_empty());
	let update: acp::SessionNotification = serde_json::from_value(json!({
		"sessionId":"s1", "update": {"sessionUpdate":"config_option_update", "configOptions":[
			{"id":"model","name":"Model","category":"model","type":"select","currentValue":"new","options":[{"value":"new","name":"New model"}]}
		]}
	})).unwrap();
	chat.app.event(&mut chat.ui, Event::Update(update));
	let cached = crate::delegate_options::read_all(&chat.app.launch.state_dir);
	assert_eq!(cached["agy"].model, [("new".into(), "New model".into())]);
	assert!(cached["agy"].effort.is_empty());
}

#[test]
fn delegate_options_stale_launch_selections_warn_and_prompt_uses_agent_default() {
	let mut chat = Chat::agy();
	chat.app.launch.model = Some("deleted-model".into());
	chat.app.launch.mode = Some("deleted-mode".into());
	chat.app.launch.effort = Some("deleted-effort".into());
	chat.app.launch.prompt = Some("perform the task".into());
	let session = agy_session();
	let config = serde_json::from_value(session["configOptions"].clone()).unwrap();
	chat
		.app
		.adopt(&mut chat.ui, acp::SessionId::new("s1"), None, Some(config), Preset::default());
	assert_eq!(chat.prompted(1), ["perform the task"]);
	assert_eq!(chat.sent(1), ["session/prompt"]);
	// Every missing selection leaves a visible transcript notice.
	let notices = chat
		.app
		.transcript
		.items()
		.iter()
		.filter(|item| matches!(item.entry, Entry::Notice { tone: Tone::Warning, .. }))
		.count();
	assert_eq!(notices, 3);
}

#[test]
fn delegated_defaults_reach_agent_unchanged_through_acp() {
	for value in ["claude-opus-5-6[1m]", "a b", "a'b", "a\"b", "中文", "--", "$(whoami)"] {
		let mut chat = Chat::agy();
		chat.app.launch.model = Some(value.into());
		chat.app.launch.mode = Some(value.into());
		chat.app.launch.effort = Some(value.into());
		let config = [("model", "model"), ("mode", "mode"), ("effort", "thought_level")]
			.into_iter()
			.map(|(id, category)| {
				json!({
					"id":id, "name":id, "category":category, "type":"select", "currentValue":"default",
					"options":[{"value":"default","name":"Default"},{"value":value,"name":value}]
				})
			})
			.collect::<Vec<_>>();
		chat.app.adopt(
			&mut chat.ui,
			acp::SessionId::new("s1"),
			None,
			Some(serde_json::from_value(json!(config)).unwrap()),
			Preset::default(),
		);
		// The level goes once the agent is on the model it belongs to.
		let model = |p: &Pending| matches!(p, Pending::SetConfig { effort: Some(_), .. });
		chat.reply(model, Ok(json!({})));
		let requests = chat.wire(3);
		for id in ["model", "mode", "effort"] {
			let request = requests
				.iter()
				.find(|request| request["params"]["configId"] == id)
				.unwrap();
			assert_eq!(request["method"], "session/set_config_option");
			assert_eq!(request["params"]["value"], value);
		}
	}
}

#[test]
fn a_chat_another_agent_started_works_on_its_own_unless_told_how() {
	let config = |mode: &str| {
		json!([
			{"id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": mode,
				"options": [{"value": "ask", "name": "Manual"}, {"value": "auto", "name": "Auto"},
					{"value": "yolo", "name": "Bypass permissions"}]},
			{"id": "fast", "name": "Fast", "type": "boolean", "currentValue": false},
			{"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
				"currentValue": "low", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
		])
	};
	let started = |unattended: bool, mode: Option<&str>, options: &[(&str, &str)]| {
		let mut chat = Chat::agy();
		chat.app.launch.unattended = unattended;
		chat.app.launch.mode = mode.map(str::to_owned);
		chat.app.launch.options = options
			.iter()
			.map(|(id, value)| ((*id).into(), (*value).into()))
			.collect();
		chat.app.adopt(
			&mut chat.ui,
			acp::SessionId::new("s1"),
			None,
			Some(serde_json::from_value(config("ask")).unwrap()),
			Preset::default(),
		);
		let set = options.len() + usize::from(unattended);
		chat
			.wire(set)
			.iter()
			.filter(|m| m["method"] == "session/set_config_option")
			.map(|m| (m["params"]["configId"].clone(), m["params"]["value"].clone()))
			.collect::<Vec<_>>()
	};
	assert_eq!(started(true, None, &[]), [(json!("mode"), json!("auto"))]);
	assert_eq!(started(true, Some("yolo"), &[]), [(json!("mode"), json!("yolo"))]);
	assert_eq!(started(false, None, &[]), []);
	assert_eq!(started(false, None, &[("fast", "true"), ("reasoning", "High")]), [
		(json!("fast"), json!(true)),
		(json!("effort"), json!("high"))
	]);
}

#[test]
fn delegated_defaults_invalid_values_warn_and_allow_prompt() {
	for value in ["", " ", "a\nb", "a\0b", &"x".repeat(4097)] {
		let mut chat = Chat::agy();
		chat.app.launch.model = Some(value.into());
		chat.app.launch.mode = Some(value.into());
		chat.app.launch.effort = Some(value.into());
		chat.app.launch.prompt = Some("task".into());
		chat
			.app
			.adopt(&mut chat.ui, acp::SessionId::new("s1"), None, None, Preset::default());
		assert_eq!(chat.sent(1), ["session/prompt"]);
		assert_eq!(chat.prompted(1), ["task"]);
		assert_eq!(
			chat
				.app
				.transcript
				.items()
				.iter()
				.filter(|item| matches!(item.entry, Entry::Notice { tone: Tone::Warning, .. }))
				.count(),
			3
		);
	}
}

#[test]
fn an_install_says_it_failed_only_once_it_did_and_until_it_is_tried_again() {
	let mut chat = Chat::opening();
	chat.app.agent.client = None;
	let (tx, rx) = flume::unbounded();
	chat.app.agent.install = Some(rx);
	tx.send(super::agent::Installing::Progress(stencil_acp::install::Progress::Output(
		"error: retrying".into(),
	)))
	.unwrap();
	chat.app.drain_install();
	assert_eq!(chat.start_error(), None, "still at it, whatever the installer prints");
	tx.send(super::agent::Installing::Done(Err("npm or Bun is needed".into())))
		.unwrap();
	chat.app.drain_install();
	let error = chat.start_error().expect("it failed");
	assert!(
		error.starts_with(&*stencil_i18n::tr!("app_agent.couldn_t_set_up", agent = "Antigravity"))
	);
	assert!(error.ends_with("\nnpm or Bun is needed"));
	// Tried again: it is on its way, then ready.
	let (tx, rx) = flume::unbounded();
	chat.app.agent.failure = None;
	chat.app.agent.install = Some(rx);
	assert_eq!(chat.start_error(), None);
	tx.send(super::agent::Installing::Done(Err("still none".into())))
		.unwrap();
	chat.app.drain_install();
	assert!(
		chat
			.start_error()
			.is_some_and(|e| e.ends_with("still none"))
	);
}

#[test]
fn an_agent_that_does_not_start_says_so_and_retrying_takes_it_back() {
	let mut chat = Chat::opening();
	chat.app.agent.client = None;
	// Its program is not there.
	chat.app.launch.agent.launch = Via::Command {
		program: "tern-test-no-such-program".into(),
		args:    Vec::new(),
		env:     Vec::new(),
	};
	chat.app.install_or_spawn();
	assert!(chat.app.agent.client.is_none());
	let error = chat.start_error().expect("it cannot start");
	assert!(error.contains("tern-test-no-such-program"), "{error}");
	// Its Retry runs one that does start.
	let exe = std::env::current_exe().unwrap().display().to_string();
	chat.app.launch.agent.launch = Via::Command {
		program: exe,
		args:    vec!["--exact".into(), "app::tests::silent_agent_main".into()],
		env:     vec![(SILENT_AGENT.into(), "1".into())],
	};
	chat.app.install_or_spawn();
	assert!(chat.app.agent.client.is_some());
	assert_eq!(chat.start_error(), None);
}

#[test]
fn an_agent_that_opens_no_session_says_so_until_one_opens() {
	let refusal = |code, message: &str| -> RpcError {
		serde_json::from_value(json!({"code": code, "message": message})).expect("an error")
	};
	let initialize = |chat: &mut Chat, result| {
		let request = Request {
			what:   Pending::Initialize,
			method: acp::AGENT_METHOD_NAMES.initialize,
			params: Value::Null,
		};
		chat.app.answer(&mut chat.ui, request, result);
	};
	let mut chat = Chat::opening();
	initialize(&mut chat, Err(refusal(-32603, "adapter too old")));
	assert!(
		chat
			.start_error()
			.is_some_and(|e| e.ends_with("adapter too old"))
	);

	let mut chat = Chat::opening();
	initialize(&mut chat, Ok(json!({"protocolVersion": 9})));
	assert!(chat.start_error().is_some(), "another protocol version");

	let mut chat = Chat::opening();
	initialize(&mut chat, Ok(json!({"protocolVersion": 1})));
	assert_eq!(chat.start_error(), None);
	chat.reply(|p| matches!(p, Pending::New(..)), Err(refusal(-32603, "no such folder")));
	assert!(
		chat
			.start_error()
			.is_some_and(|e| e.ends_with("no such folder"))
	);
	chat.app.new_session();
	assert_eq!(chat.start_error(), None, "it is asked again");
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s1"})));
	assert_eq!(chat.start_error(), None);
	// A new one refused leaves the open one in use.
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Err(refusal(-32603, "not now")));
	assert_eq!(chat.start_error(), None);

	// Wanting a sign-in is no failure while the sheet asks for it.
	let mut chat = Chat::opening();
	initialize(&mut chat, Ok(json!({"protocolVersion": 1})));
	chat.reply(
		|p| matches!(p, Pending::New(..)),
		Err(refusal(RpcError::AUTH_REQUIRED, "sign in first")),
	);
	assert!(chat.app.overlays.contains(auth::KEY));
	assert_eq!(chat.start_error(), None);
	// The agent gone, whatever it was at.
	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: vec!["boom".into()] });
	assert!(chat.start_error().is_some_and(|e| e.ends_with("boom")));
}

#[test]
fn a_draft_edited_and_sent_before_the_session_opens_goes_once_when_it_does() {
	let refused = || Err(RpcError::new(-32603, "no such folder"));
	let text = "ask #codex\n\n[tern orchestration]\nhow to";
	let mut chat = Chat::opening();
	// Nothing runs yet, and Tern can already change the draft.
	let client = chat.app.agent.client.take();
	chat.app.render(&mut chat.ui);
	let edit = json!({"ev": "edit", "sf": SURFACE, "id": INPUT_ID, "len": 0, "from": 0, "to": 0,
		"text": text, "cursor": text.len()});
	chat
		.input
		.send(format!("\x1b_tsp;e;{edit}\x1b\\").into_bytes())
		.expect("the terminal");
	let input = chat.ui.tern.next(Some(Duration::ZERO));
	let input = input.expect("reading the terminal").expect("the edit");
	chat.app.input(&mut chat.ui, input);
	assert_eq!(chat.app.draft.composer.text, text);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(tern_sdk::Key::named("enter")));
	assert_eq!(chat.app.draft.composer.text, "");
	assert_eq!(texts(&chat.app.prompts.queue), [text]);

	// No session opens: it stays, however often that is tried.
	chat.app.agent.client = client;
	for _ in 0..2 {
		chat.app.new_session();
		chat.reply(|p| matches!(p, Pending::New(..)), refused());
		assert!(chat.start_error().is_some());
		assert_eq!(texts(&chat.app.prompts.queue), [text]);
	}
	chat.app.new_session();
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s1"})));
	assert_eq!(chat.prompted(1), [text]);
	assert!(chat.app.prompts.queue.is_empty());
	chat.answer(Some(text), Ok(json!({"stopReason": "end_turn"})));
	assert_eq!(chat.prompted(1), [text], "just once");
}

#[test]
fn retry_sends_a_prompt_again_from_where_it_was_and_keeps_the_draft() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1, "agentCapabilities": {}}));
	chat.app.submit(&mut chat.ui, "first", Delivery::Interrupt);
	chat.answer(Some("first"), Ok(json!({"stopReason": "end_turn"})));
	chat.app.draft.composer.set("half a thought", None);
	let asked = chat
		.app
		.transcript
		.items()
		.iter()
		.position(|item| matches!(item.entry, Entry::User(_)))
		.expect("the prompt");
	chat.app.retry(asked);
	assert_eq!(chat.app.draft.composer.text, "half a thought");
	assert_eq!(chat.prompted(1), ["first"], "not into the session it leaves");
	chat.reply(|p| matches!(p, Pending::New(..)), Ok(json!({"sessionId": "s2"})));
	assert_eq!(chat.prompted(2), ["first", "first"]);
	assert!(chat.app.prompts.queue.is_empty());
}

#[test]
fn every_way_to_open_a_session_hands_over_the_same_mcp_servers() {
	let mut chat = Chat::opening();
	let server = acp::McpServerStdio::new("tern", "/opt/tern")
		.args(vec!["agents".into(), "mcp".into()])
		.env(vec![acp::EnvVariable::new("TERN_PANE", "7")]);
	chat.app.launch.mcp_servers = vec![acp::McpServer::Stdio(server)];
	let init = |load: bool| {
		serde_json::from_value(json!({"protocolVersion": 1, "agentCapabilities": {
			"loadSession": load, "sessionCapabilities": {"fork": {}, "resume": {}}
		}}))
		.expect("an initialize answer")
	};
	let mut opened = Vec::new();
	let mut open = |chat: &mut Chat, act: &dyn Fn(&mut App)| {
		act(&mut chat.app);
		// Each takes the place of the one still opening, which is cancelled.
		let asked = |m: &&Value| m["method"] != "$/cancel_request";
		let count = opened.len() + 1;
		let sent = chat.wire_until(|sent| sent.iter().filter(asked).count() >= count);
		let sent = sent.iter().rfind(asked).unwrap();
		assert_eq!(
			sent["params"]["mcpServers"][0]["env"],
			// The traffic log keeps no values.
			json!([{"name": "TERN_PANE", "value": "<redacted>"}]),
			"{sent}"
		);
		opened.push(sent["method"].as_str().unwrap().to_owned());
	};
	chat.app.agent.init = Some(init(true));
	open(&mut chat, &|app| app.new_session());
	open(&mut chat, &|app| app.reopen(acp::SessionId::new("s2")));
	open(&mut chat, &|app| app.fork_session(acp::SessionId::new("s2"), None));
	chat.app.agent.init = Some(init(false));
	chat.app.session.opening = None;
	open(&mut chat, &|app| app.reopen(acp::SessionId::new("s3")));
	assert_eq!(opened, ["session/new", "session/load", "session/fork", "session/resume"]);
}

#[test]
fn quota_switch_discards_the_pending_answer_and_never_renames_a_reading() {
	let mut chat = Chat::opened(json!({"protocolVersion":1,"agentCapabilities":{"quota":{}}}));
	let auth = |email: &str| {
		Event::AuthStatus(
			serde_json::from_value(json!({"kind":"account","label":"Plan","account":{"email":email}}))
				.unwrap(),
		)
	};
	chat.app.event(&mut chat.ui, auth("sun@example.org"));
	let pushed = || Event::QuotaStatus(QuotaStatus::parse(&quota_snapshot(10, 20)).unwrap());
	chat.app.event(&mut chat.ui, pushed());
	assert_eq!(
		chat
			.app
			.agent
			.quota
			.snapshot
			.as_ref()
			.unwrap()
			.account
			.as_deref(),
		Some("sun@example.org")
	);
	let asked = |chat: &Chat| chat.app.requests.ids(|p| matches!(p, Pending::QuotaStatus));
	let old = asked(&chat);
	assert_eq!(old.len(), 1);
	chat.app.event(&mut chat.ui, auth("moon@example.org"));
	assert!(chat.app.agent.quota.snapshot.is_none());
	let new = asked(&chat);
	assert_eq!(new.len(), 1, "asked once for the new account");
	assert_ne!(new, old);
	let answer = Event::Answer { id: old[0], result: Ok(quota_snapshot(10, 20)) };
	chat.app.event(&mut chat.ui, answer);
	assert!(chat.app.agent.quota.snapshot.is_none(), "the old account's answer");
	// The same account told again changes nothing.
	chat.app.event(&mut chat.ui, auth("moon@example.org"));
	assert_eq!(asked(&chat), new);
	chat.app.event(&mut chat.ui, pushed());
	assert_eq!(
		chat
			.app
			.agent
			.quota
			.snapshot
			.as_ref()
			.unwrap()
			.account
			.as_deref(),
		Some("moon@example.org")
	);
}

#[test]
fn signing_out_drops_the_accounts_limits_without_an_auth_push() {
	let mut chat = Chat::opened(json!({"protocolVersion":1,"agentCapabilities":{"quota":{}}}));
	let auth = |status: Value| Event::AuthStatus(serde_json::from_value(status).unwrap());
	let account = json!({"kind":"account","label":"Plan","account":{"email":"sun@example.org"}});
	chat.app.event(&mut chat.ui, auth(account));
	let pushed = QuotaStatus::parse(&quota_snapshot(10, 20)).unwrap();
	chat.app.event(&mut chat.ui, Event::QuotaStatus(pushed));
	assert!(chat.app.agent.quota.snapshot.is_some());

	let sign_out = |chat: &mut Chat| {
		let request = Request {
			what:   Pending::Logout,
			method: acp::AGENT_METHOD_NAMES.logout,
			params: Value::Null,
		};
		chat.app.answer(&mut chat.ui, request, Ok(json!({})));
	};
	sign_out(&mut chat);
	assert!(chat.app.agent.quota.snapshot.is_none());
	assert!(chat.limit_facts().is_empty());
	assert!(chat.app.sign_in.account.is_none(), "the next reading is not this account's");
	assert!(
		!chat
			.app
			.requests
			.in_flight(|p| matches!(p, Pending::QuotaStatus))
	);

	// What an agent that does report it says stays.
	let out = json!({"kind":"none","label":"Not logged in"});
	chat.app.event(&mut chat.ui, auth(out));
	sign_out(&mut chat);
	assert!(chat.app.sign_in.account.is_some());
}

#[test]
fn signing_in_asks_for_the_limits_again() {
	let mut chat = Chat::opened(json!({"protocolVersion":1,"agentCapabilities":{"quota":{}}}));
	let pushed = QuotaStatus::parse(&quota_snapshot(10, 20)).unwrap();
	chat.app.event(&mut chat.ui, Event::QuotaStatus(pushed));
	assert!(chat.app.agent.quota.snapshot.is_some());

	let request = Request {
		what:   Pending::Authenticate,
		method: acp::AGENT_METHOD_NAMES.authenticate,
		params: Value::Null,
	};
	chat.app.answer(&mut chat.ui, request, Ok(json!({})));
	assert!(chat.app.agent.quota.snapshot.is_none(), "it may be another account's");
	assert!(chat.limit_facts().is_empty());
	let asked = |sent: &[Value]| {
		sent
			.iter()
			.filter(|m| m["method"] == ext::QUOTA_STATUS)
			.count()
	};
	chat.wire_until(|sent| asked(sent) == 2);
}

/// The agent may tell the new account only after the sign-in ended, with the
/// limits asked for already.
#[test]
fn an_account_told_after_signing_in_still_gets_its_limits() {
	let mut chat = Chat::opened(json!({"protocolVersion":1,"agentCapabilities":{"quota":{}}}));
	let auth = |status: Value| Event::AuthStatus(serde_json::from_value(status).unwrap());
	let account = |email: &str| json!({"kind":"account","label":"Plan","account":{"email":email}});
	chat
		.app
		.event(&mut chat.ui, auth(account("sun@example.org")));
	let request = Request {
		what:   Pending::Authenticate,
		method: acp::AGENT_METHOD_NAMES.authenticate,
		params: Value::Null,
	};
	chat.app.answer(&mut chat.ui, request, Ok(json!({})));
	chat
		.app
		.event(&mut chat.ui, auth(account("moon@example.org")));
	chat.reply(|p| matches!(p, Pending::QuotaStatus), Ok(quota_snapshot(10, 20)));
	let snapshot = chat.app.agent.quota.snapshot.as_ref().expect("the limits");
	assert_eq!(snapshot.account.as_deref(), Some("moon@example.org"));

	// Signed out, there are none to ask for.
	chat
		.app
		.event(&mut chat.ui, auth(json!({"kind":"none","label":"Not logged in"})));
	assert!(
		!chat
			.app
			.requests
			.in_flight(|p| matches!(p, Pending::QuotaStatus))
	);
}

#[test]
fn an_agent_without_quota_cannot_publish_unsolicited_limits() {
	let mut chat = Chat::opened(json!({"protocolVersion":1}));
	chat.app.event(
		&mut chat.ui,
		Event::QuotaStatus(QuotaStatus::parse(&quota_snapshot(10, 20)).unwrap()),
	);
	assert!(chat.app.agent.quota.snapshot.is_none());
}

#[test]
fn agy_quota_never_runs_the_command_for_old_clients_or_when_acp_can_answer() {
	for (version, capabilities) in
		[("1.6.0", json!({})), ("1.6.1", json!({"quota":{}})), ("1.6.1-preview", json!({}))]
	{
		let mut chat = Chat::opened(
			json!({"protocolVersion":1,"agentInfo":{"name":"agy","version":version},"agentCapabilities":capabilities}),
		);
		chat.app.agent.spec = Some(stencil_acp::launch::Spec {
			program: "missing-agent".into(),
			args:    vec![],
			env:     vec![],
		});
		chat.app.refresh_agy(true);
		assert!(!chat.app.agent.quota.agy.pending());
	}
	assert!(crate::agy::quota::supports("1.6.1"));
}

#[test]
fn a_hint_shows_each_time_and_never_joins_the_conversation() {
	let mut chat = Chat::agy();
	let entries = chat.app.transcript.items().len();
	let shown = |chat: &mut Chat| -> Vec<(String, String)> {
		let main = chat
			.app
			.screen
			.with_hint(Node::from(Vec::<Node<Msg>>::new()));
		main
			.child_nodes()
			.iter()
			.filter(|n| n.kind() == "toast")
			.map(|n| (n.props()["key"].to_string(), n.props()["text"].to_string()))
			.collect()
	};
	assert!(shown(&mut chat).is_empty());
	chat.app.draft.composer.set("half a thought", None);
	let mut seen = Vec::new();
	for _ in 0..2 {
		// A key in between disarms the clearing, so Esc says so again.
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Key(chord("escape")));
		seen.extend(shown(&mut chat));
		chat
			.app
			.input(&mut chat.ui, tern_sdk::Input::Key(chord("left")));
	}
	assert_eq!(seen.len(), 2);
	assert_ne!(seen[0].0, seen[1].0, "the same text shows again only as a new node");
	assert_eq!(seen[0].1, seen[1].1);
	assert_eq!(chat.app.transcript.items().len(), entries);
	chat.app.hint_for("gone", Duration::ZERO);
	assert!(shown(&mut chat).is_empty());
}

/// The program status last reported: its state and kind as sent, and its
/// message decoded.
fn reported(chat: &Chat) -> (String, Option<String>) {
	use stencil_encoding::base64::{Engine as _, STANDARD};
	let bytes = chat.app.status.reported.as_deref().unwrap_or_default();
	let text = std::str::from_utf8(bytes).expect("ascii");
	let body = text
		.trim_start_matches("\u{1b}]7501;")
		.trim_end_matches("\u{1b}\\");
	let head = body.split(":app=").next().unwrap_or_default().to_owned();
	let msg = body
		.split(':')
		.find_map(|field| field.strip_prefix("msg="))
		.map(|msg| String::from_utf8(STANDARD.decode(msg).expect("base64")).expect("utf-8"));
	(head, msg)
}

/// A subagent's question holds the chat up as the main agent's does, and says
/// whose it is.
#[test]
fn a_subagent_that_needs_the_user_makes_the_chat_wait_for_them() {
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	let mut tell = |update: Value| {
		let update = serde_json::from_value(update).expect("an update");
		let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
		chat.app.event(&mut chat.ui, Event::Update(note));
		chat.app.sync_status(&mut chat.ui);
		reported(&chat)
	};
	let child = |state: &str| {
		json!({"sessionUpdate": "subagent_update", "sessionId": "c1", "title": "Audit",
			"state": {"state": state}})
	};
	assert!(tell(child("running")).0.starts_with("state=working"));
	assert_eq!(
		tell(child("requires_action")),
		("state=blocked:kind=question".to_owned(), Some("Audit needs you".to_owned()))
	);
	assert!(tell(child("running")).0.starts_with("state=working"), "it was answered elsewhere");

	let request =
		serde_json::from_value(json!({"sessionId": "c1", "mode": "form", "message": "Go?",
		"requestedSchema": {"type": "object", "properties": {"q": {"type": "string",
			"oneOf": [{"const": "Yes", "title": "Yes"}, {"const": "No", "title": "No"}]}}}}))
		.expect("a form");
	chat
		.app
		.event(&mut chat.ui, Event::Elicitation { id: json!(7), request });
	assert_eq!(chat.app.transcript.waiting_subagent(), Some("Audit"));
	chat.app.show_waiting();
	let sheet = chat.app.overlays.dialog(DIALOG_ID).expect("the question");
	let mut text = String::new();
	collect_text(&sheet, &mut text);
	assert!(text.contains("Audit asks"), "{text}");
}

#[test]
fn a_sign_in_waits_on_the_user_as_a_sign_in() {
	let mut chat = Chat::agy();
	chat.app.open_auth();
	chat.app.sync_status(&mut chat.ui);
	let sign_in = ("state=blocked:kind=auth".to_owned(), Some("Sign in to Antigravity".to_owned()));
	assert_eq!(reported(&chat), sign_in);
	chat.sign_in();
	chat.app.overlays.close(auth::KEY);
	chat.app.sync_status(&mut chat.ui);
	assert_eq!(chat.app.status.reported, None);
	// A page to visit is no question either.
	let request =
		serde_json::from_value(json!({"sessionId": "s1", "mode": "url", "elicitationId": "e1",
		"url": "https://example.com/device", "message": "Sign in to GitHub"}))
		.expect("a url elicitation");
	chat
		.app
		.event(&mut chat.ui, Event::Elicitation { id: json!(7), request });
	chat.app.show_waiting();
	chat.app.sync_status(&mut chat.ui);
	assert_eq!(
		reported(&chat),
		("state=blocked:kind=auth".to_owned(), Some("Sign in to GitHub".to_owned()))
	);
}

#[test]
fn the_status_says_what_a_turn_is_at_and_how_it_ended() {
	let mut chat = Chat::agy();
	let ended = || Ok(json!({"stopReason": "end_turn"}));
	chat.submit("A", Delivery::Interrupt);
	let read = serde_json::from_value(json!({"sessionUpdate": "tool_call", "toolCallId": "r",
		"title": "Read auth.ts", "kind": "read", "status": "in_progress", "rawInput": {"path": "/w/auth.ts"}}))
	.expect("a call");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), read);
	chat.app.event(&mut chat.ui, Event::Update(note));
	chat.app.sync_status(&mut chat.ui);
	assert_eq!(reported(&chat), ("state=working".to_owned(), Some("Reading auth.ts".to_owned())));
	chat.stream("Fixed the **race** in `auth.ts`.\n\nMore detail.");
	chat.answer(Some("A"), ended());
	chat.app.sync_status(&mut chat.ui);
	assert_eq!(
		reported(&chat),
		("state=done".to_owned(), Some("Fixed the race in auth.ts.".to_owned()))
	);
	// Antigravity ends a failed turn like any other.
	chat.submit("B", Delivery::Interrupt);
	chat.stream("\n⚠ The model is overloaded.");
	chat.answer(Some("B"), ended());
	chat.app.sync_status(&mut chat.ui);
	assert_eq!(reported(&chat).0, "state=error");
}

/// Copilot's and Vibe's retries as they were recorded: neither numbers them,
/// and Copilot writes a line about each into the reply.
#[test]
fn retries_without_a_number_are_counted_and_join_one_entry() {
	let copilot = json!({"sessionId": "s1", "type": "assistant.turn_retry",
		"data": {"turnId": "0", "model": "m", "reason": "api_error"}});
	let vibe = json!({"sessionId": "s1", "category": "rate_limited", "detail": "HTTP 429"});
	let line = "Info: Request failed due to a transient API error. Retrying...";
	for (method, params, line) in
		[("github.com/copilot/sessionEvent", copilot, Some(line)), ("_session/retrying", vibe, None)]
	{
		let mut chat = Chat::agy();
		chat.submit("A", Delivery::Interrupt);
		for attempt in 1..=3 {
			let event = Event::Notification { method: method.to_owned(), params: params.clone() };
			chat.app.event(&mut chat.ui, event);
			if let Some(line) = line {
				chat.stream(line);
			}
			let next = chat.app.transcript.retrying().expect("it waits");
			assert_eq!(next.attempt, Some(attempt), "{method}");
		}
		chat.stream("Done.");
		let last = chat.app.transcript.items().last().expect("the turn");
		let Entry::Turn(turn) = &last.entry else {
			panic!("a turn")
		};
		assert!(matches!(turn.blocks.as_slice(),
			[Block::Retry(retry), Block::Text(text, _)] if retry.tries.len() == 3 && text == "Done."));
	}
}

/// Has `chat`'s agent start as another scripted one from now on.
fn restartable(chat: &mut Chat) {
	chat.app.launch.agent.launch = Via::Command {
		program: std::env::current_exe()
			.expect("this test binary")
			.display()
			.to_string(),
		args:    vec!["--exact".into(), "app::tests::silent_agent_main".into()],
		env:     vec![(SILENT_AGENT.into(), "1".into())],
	};
}

/// The params of the one request in flight `picks` chooses. A restarted agent
/// wakes the chat, not the test, so its wire can't be waited on.
fn asked(chat: &mut Chat, picks: impl Fn(&Pending) -> bool) -> Value {
	let ids = chat.app.requests.ids(picks);
	assert_eq!(ids.len(), 1, "requests in flight");
	let request = chat.app.requests.answered(ids[0]).expect("in flight");
	request.params
}

/// An agent that loads sessions.
fn loads() -> Value {
	json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}})
}

#[test]
fn a_prompt_written_after_the_agent_exited_goes_once_it_is_back() {
	let mut chat = Chat::with(loads());
	restartable(&mut chat);
	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
	chat.submit("still there?", Delivery::Interrupt);
	assert!(chat.app.prompts.turn.is_none(), "nothing runs it");
	assert_eq!(texts(&chat.app.prompts.queue), ["still there?"]);
	chat.app.restart();
	chat.reply(|p| matches!(p, Pending::Initialize), Ok(loads()));
	chat.reply(|p| matches!(p, Pending::Load(id) if &*id.0 == "s1"), Ok(json!({})));
	let prompt = asked(&mut chat, |p| matches!(p, Pending::Prompt(_)));
	assert_eq!(prompt["prompt"][0]["text"], "still there?");
}

#[test]
fn restarting_twice_before_the_session_opens_still_opens_it() {
	let mut chat = Chat::with(loads());
	restartable(&mut chat);
	for _ in 0..2 {
		chat
			.app
			.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
		chat.app.restart();
	}
	chat.reply(|p| matches!(p, Pending::Initialize), Ok(loads()));
	assert!(
		chat
			.app
			.requests
			.in_flight(|p| matches!(p, Pending::Load(id) if &*id.0 == "s1"))
	);
}

#[test]
fn a_branch_whose_agent_died_before_it_opened_is_cut_there_again() {
	let init = || {
		json!({"protocolVersion": 1,
			"agentCapabilities": {"sessionCapabilities": {"fork": {}}}})
	};
	let mut chat = Chat::opening();
	restartable(&mut chat);
	chat.app.launch.start = crate::Start::Fork("s1".into());
	chat.app.launch.branch.from =
		crate::BranchFrom::Cut(crate::transcript::Fork::Prompt("msg_1".into()));
	chat.app.agent.init = Some(serde_json::from_value(init()).expect("an initialize answer"));
	chat.app.open_start();
	chat
		.app
		.event(&mut chat.ui, Event::Closed { status: None, stderr: Vec::new() });
	chat.app.restart();
	chat.reply(|p| matches!(p, Pending::Initialize), Ok(init()));
	let fork = asked(&mut chat, |p| matches!(p, Pending::Fork));
	assert!(fork["_meta"].to_string().contains("msg_1"), "{fork}");
}

/// A session's model option at `model`.
fn model_at(model: &str) -> Value {
	json!([{"id": "model", "name": "Model", "category": "model", "type": "select",
		"currentValue": model, "options": [
			{"value": "a", "name": "A"}, {"value": "b", "name": "B"}, {"value": "c", "name": "C"}]}])
}

#[test]
fn late_answers_about_the_old_session_leave_the_new_one_alone() {
	let model = |chat: &Chat| {
		let config = &chat.app.transcript.session.config;
		let (_, select) = crate::config::select_of(config, &acp::SessionConfigOptionCategory::Model)
			.expect("a model option");
		select.current_value.0.to_string()
	};
	let session = acp::SessionId::new("s1");
	for what in [
		Pending::Halt,
		Pending::Reattach,
		Pending::Report,
		Pending::SetConfig { session, effort: None, before: None, picked: None },
		Pending::SetMode(acp::SessionModeId::new("plan")),
		Pending::SetLegacyModel { model: "b".into(), effort: None, picked: None },
	] {
		let name = format!("{what:?}");
		let mut chat = Chat::with(loads());
		if matches!(what, Pending::Report) {
			chat.app.launch.agent.id = "copilot".into();
			chat.app.transcript.session.commands =
				vec![acp::AvailableCommand::new("context", "What fills the context")];
			chat.submit("hello", Delivery::Interrupt);
			chat.answer(Some("hello"), Ok(json!({"stopReason": "end_turn"})));
			chat.app.ask_report(crate::overlay::Report::Context);
		} else {
			let params = json!({"sessionId": "s1"});
			chat.app.send(Request { what, method: "test/late", params });
		}
		let old = chat
			.app
			.requests
			.ids(|p| !matches!(p, Pending::QuotaStatus | Pending::Account));
		assert_eq!(old.len(), 1, "{name}");
		chat.app.new_session();
		chat.reply(
			|p| matches!(p, Pending::New(..)),
			Ok(json!({"sessionId": "s2", "configOptions": model_at("c")})),
		);
		chat.submit("next", Delivery::Interrupt);
		assert!(chat.app.prompts.turn.is_some(), "{name} holds the new session's prompt");
		let result = Ok(json!({"configOptions": model_at("b")}));
		chat
			.app
			.event(&mut chat.ui, Event::Answer { id: old[0], result });
		assert_eq!(model(&chat), "c", "{name}");
		chat.stream_in("s2", "hi there");
		assert!(chat.says("hi there"), "{name}: the reply belongs to the conversation");
	}
}

#[test]
fn an_option_answered_while_another_session_loads_stays_with_its_own() {
	let mut chat = Chat::with(loads());
	chat.app.send(Request {
		what:   Pending::SetConfig {
			session: acp::SessionId::new("s1"),
			effort:  None,
			before:  None,
			picked:  None,
		},
		method: "test/late",
		params: json!({"sessionId": "s1"}),
	});
	chat.app.reopen(acp::SessionId::new("s2"));
	let answer = json!({"configOptions": model_at("b")});
	chat.reply(|p| matches!(p, Pending::SetConfig { .. }), Ok(answer));
	chat.reply(|p| matches!(p, Pending::Load(_)), Ok(json!({})));
	assert!(chat.app.transcript.session.config.is_empty());
}

#[test]
fn a_prompt_refused_for_a_sign_in_waits_beside_the_draft_begun_since() {
	let refusal = || Err(RpcError::new(RpcError::AUTH_REQUIRED, "sign in"));
	let mut chat = Chat::agy();
	chat.submit("first", Delivery::Interrupt);
	chat.app.draft.composer.set("half a thought", None);
	chat.answer(Some("first"), refusal());
	chat
		.app
		.effect(&mut chat.ui, crate::overlay::Effect::NotSignedIn);
	assert_eq!(chat.app.draft.composer.text, "half a thought");
	assert_eq!(texts(&chat.app.prompts.queue), ["first"]);
	// What is sent next doesn't overtake it, nor once signed in.
	chat.submit("second", Delivery::Interrupt);
	assert_eq!(chat.prompted(2), ["first", "first"]);
	chat.answer(Some("first"), refusal());
	chat.sign_in();
	assert_eq!(chat.prompted(3), ["first", "first", "first"]);
	assert_eq!(texts(&chat.app.prompts.queue), ["second"]);
}

#[test]
fn open_config_picker_refreshes_on_select_change_response_update_and_adopt() {
	let options = |mode: &str, effort: &str, fast: bool| -> Value {
		json!([
			{"id": "model", "name": "Model", "category": "model", "type": "select",
				"currentValue": "astra", "options": [
					{"value": "astra", "name": "6.3 Astra"},
					{"value": "nova", "name": "6.3 Nova"}]},
			{"id": "effort", "name": "Reasoning effort", "category": "thought_level", "type": "select",
				"currentValue": effort, "options": [
					{"value": "low", "name": "Low"},
					{"value": "max", "name": "Max"}]},
			{"id": "fast", "name": "Fast mode", "type": "boolean", "currentValue": fast},
			{"id": "mode", "name": "Mode", "category": "mode", "type": "select",
				"currentValue": mode, "options": [
					{"value": "read_only", "name": "Read-only"},
					{"value": "workspace", "name": "Workspace access"},
					{"value": "auto", "name": "Auto review"},
					{"value": "full", "name": "Full access"}]},
		])
	};
	let config_value = |chat: &mut Chat, id: &str| -> Option<String> {
		chat.app.render(&mut chat.ui);
		let nodes = chat.app.overlays.nodes();
		let config = nodes.first().expect("config overlay");
		config
			.props()
			.get("items")?
			.as_array()?
			.iter()
			.find(|item| item["id"] == id)
			.and_then(|item| item["facts"]["value"].as_str())
			.map(str::to_owned)
	};
	let activate = |chat: &mut Chat, id: &str, item: &str| {
		chat.app.render(&mut chat.ui);
		let event = json!({"ev": "activate", "sf": SURFACE, "id": id, "item": item});
		let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
		chat.input.send(bytes).expect("the terminal");
		let input = chat
			.ui
			.tern
			.next(Some(Duration::ZERO))
			.expect("reading the terminal")
			.expect("the activate event");
		assert!(matches!(input, tern_sdk::Input::Msg(..)), "nothing on {id} activates {item}");
		chat.app.input(&mut chat.ui, input);
	};

	let mut chat = Chat::agy();
	chat.app.transcript.session.config =
		serde_json::from_value(options("auto", "max", false)).expect("options");

	// Open Settings and switch Mode from Auto review to Full access.
	assert_eq!(chat.app.local(&mut chat.ui, "config", ""), Ran::Done);
	assert_eq!(config_value(&mut chat, "mode").as_deref(), Some("Auto review"));

	activate(&mut chat, "layer.config", "mode");
	assert_eq!(chat.app.overlays.nodes().len(), 2);
	assert_eq!(chat.app.overlays.nodes()[1].props().get("current"), Some(&json!(["auto"])));

	activate(&mut chat, "layer.modes", "full");
	assert_eq!(chat.app.overlays.nodes().len(), 1);
	assert_eq!(chat.wire(1)[0]["method"], "session/set_config_option");
	assert_eq!(chat.wire(1)[0]["params"]["value"], "full");
	assert_eq!(
		config_value(&mut chat, "mode").as_deref(),
		Some("Full access"),
		"optimistic change refreshes the still-open Settings menu"
	);

	// Reopening Mode from the same Settings menu checks Full access.
	activate(&mut chat, "layer.config", "mode");
	assert_eq!(chat.app.overlays.nodes()[1].props().get("current"), Some(&json!(["full"])));
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("escape")));

	// An authoritative SetConfig answer updates every affected row.
	chat.reply(
		|p| matches!(p, Pending::SetConfig { .. }),
		Ok(json!({"configOptions": options("workspace", "max", true)})),
	);
	assert_eq!(config_value(&mut chat, "mode").as_deref(), Some("Workspace access"));
	assert_eq!(config_value(&mut chat, "fast").as_deref(), Some("on"));

	// A pushed config_option_update refreshes values and the model's thinking
	// slider.
	let update: acp::SessionUpdate = serde_json::from_value(json!({
		"sessionUpdate": "config_option_update",
		"configOptions": options("read_only", "low", false),
	}))
	.expect("valid update");
	let note = acp::SessionNotification::new(acp::SessionId::new("s1"), update);
	chat.app.event(&mut chat.ui, Event::Update(note));
	assert_eq!(config_value(&mut chat, "mode").as_deref(), Some("Read-only"));
	assert_eq!(config_value(&mut chat, "effort").as_deref(), Some("Low"));
	assert_eq!(config_value(&mut chat, "fast").as_deref(), Some("off"));
	activate(&mut chat, "layer.config", "model");
	assert_eq!(
		chat.app.overlays.nodes()[1]
			.props()
			.get("level")
			.and_then(|l| l.get("value")),
		Some(&json!("low"))
	);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("escape")));

	// Adopting a session's config options also refreshes an open Settings menu.
	let adopted: Vec<acp::SessionConfigOption> =
		serde_json::from_value(options("full", "max", true)).expect("options");
	chat
		.app
		.adopt(&mut chat.ui, acp::SessionId::new("s2"), None, Some(adopted), Preset::default());
	assert_eq!(config_value(&mut chat, "mode").as_deref(), Some("Full access"));
	assert_eq!(config_value(&mut chat, "effort").as_deref(), Some("Max"));
	assert_eq!(config_value(&mut chat, "fast").as_deref(), Some("on"));
}

#[test]
fn the_command_list_shows_each_commands_own_icon() {
	let mut chat = Chat::opened(json!({"protocolVersion": 1}));
	chat.update_in(
		"s1",
		json!({
			"sessionUpdate": "available_commands_update",
			"availableCommands": [{"name": "triage", "description": "Sort the bugs"}],
		}),
	);
	/// The icon of the item labelled `label` under `node`.
	fn icon<'a>(node: &'a Value, label: &str) -> Option<&'a Value> {
		if node["k"] == "item"
			&& node["p"]["label"]
				.to_string()
				.contains(&format!("\"{label}\""))
		{
			return Some(&node["p"]["icon"]);
		}
		node["c"].as_array()?.iter().find_map(|c| icon(c, label))
	}
	let [new, rewind, triage] = ["new", "rewind", "triage"].map(|name| {
		chat.app.draft.composer.set(format!("/{name}"), None);
		chat.app.render(&mut chat.ui);
		let list = chat.app.draft.completion.node("dock.composer.editor");
		let list = list.expect("the open list").to_json();
		icon(&list, name).expect("the command's row").clone()
	});
	assert_eq!(triage, "action", "an agent's own command");
	assert_ne!(new, "slash");
	assert_ne!(rewind, "slash");
	assert_ne!(new, rewind);
}

fn agy_modes(current: &str) -> Value {
	json!([{
		"id": "mode", "name": "Mode", "category": "mode", "type": "select",
		"currentValue": current,
		"options": [
			{"value": "default", "name": "Default"},
			{"value": "accept-edits", "name": "Accept edits"},
			{"value": "auto", "name": "Auto"},
			{"value": "plan", "name": "Plan"},
		],
	}])
}

#[test]
fn antigravity_bypass_waits_for_an_execution_mode() {
	let mut chat = Chat::agy();
	for result in [
		Err(RpcError::new(RpcError::INTERNAL, "Mode unavailable")),
		Err(withdrawn_error()),
		Ok(json!({"configOptions": agy_modes("plan")})),
	] {
		chat.app.transcript.session.config = serde_json::from_value(agy_modes("plan")).unwrap();
		assert!(chat.app.apply_mode("bypass"));
		assert!(!chat.app.auto_approve());
		chat.reply(|p| matches!(p, Pending::SetConfig { .. }), result);
		assert_eq!(chat.app.active_mode(), Some("Plan"));
		assert!(!chat.app.auto_approve());
	}

	let mut only_plan = agy_modes("plan");
	only_plan[0]["options"] = json!([{"value": "plan", "name": "Plan"}]);
	chat.app.transcript.session.config = serde_json::from_value(only_plan).unwrap();
	assert!(!chat.app.apply_mode("bypass"));
	assert!(!chat.app.auto_approve());
}

#[test]
fn antigravity_bypass_keeps_permission_open_when_the_agent_refuses_the_mode() {
	let mut chat = Chat::agy();
	chat.app.session.modes = Some(
		serde_json::from_value(json!({
			"currentModeId": "plan", "availableModes": [
				{"id":"auto", "name":"Auto"}, {"id":"plan", "name":"Plan"},
			]
		}))
		.unwrap(),
	);
	chat.asks(10, "call", "Run");
	chat.app.show_waiting();
	assert!(chat.app.apply_mode("bypass"));
	assert!(chat.app.requests.blocker().is_some());
	chat.reply(|p| matches!(p, Pending::SetMode(_)), Err(withdrawn_error()));
	assert_eq!(chat.app.active_mode(), Some("Plan"));
	assert!(!chat.app.auto_approve());
	assert!(chat.app.requests.blocker().is_some());
	assert!(chat.app.apply_mode("bypass"));
	chat.reply(|p| matches!(p, Pending::SetMode(_)), Ok(json!({})));
	assert!(chat.app.requests.blocker().is_none());
	assert_eq!(chat.wire(3)[2]["result"]["outcome"]["optionId"], "allow");
}

#[test]
fn antigravity_synthetic_bypass_mode_uses_auto_and_auto_approves_permissions() {
	let permission = |id: u64, kind: &str| Event::Permission {
		id:      json!(id),
		request: serde_json::from_value(json!({
			"sessionId": "s1",
			"toolCall": {"toolCallId": format!("t{id}"), "title": "Run", "kind": kind},
			"options": [
				{"optionId": "once", "name": "Allow once", "kind": "allow_once"},
				{"optionId": "reject", "name": "Reject", "kind": "reject_once"},
			],
		}))
		.expect("permission request"),
	};

	let mut chat = Chat::agy();
	let config: Vec<acp::SessionConfigOption> =
		serde_json::from_value(agy_modes("default")).expect("agy modes");
	chat.app.transcript.session.config = config;

	// The mode picker includes synthetic Bypass; switching into it sets `auto`
	// on the wire and marks Bypass active.
	chat.app.open_mode();
	let picker = chat.app.overlays.nodes()[0].to_json();
	assert!(picker.to_string().contains("\"bypass\""), "Bypass row is listed");
	chat.app.render(&mut chat.ui);
	let activate_mode = |chat: &mut Chat, item: &str| {
		chat.app.render(&mut chat.ui);
		let event = json!({"ev": "activate", "sf": SURFACE, "id": "layer.modes", "item": item});
		let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
		chat.input.send(bytes).expect("the terminal");
		let input = chat
			.ui
			.tern
			.next(Some(Duration::ZERO))
			.expect("reading the terminal")
			.expect("the activate event");
		assert!(matches!(input, tern_sdk::Input::Msg(..)), "nothing activates {item}");
		chat.app.input(&mut chat.ui, input);
	};
	activate_mode(&mut chat, "bypass");
	assert_eq!(chat.app.active_mode(), Some("Bypass"));
	let sent = chat.wire(1);
	assert_eq!(sent[0]["method"], "session/set_config_option");
	assert_eq!(sent[0]["params"]["value"], "auto");
	chat.reply(
		|p| matches!(p, Pending::SetConfig { .. }),
		Ok(json!({"configOptions": agy_modes("auto")})),
	);
	assert_eq!(chat.app.active_mode(), Some("Bypass"));

	// Tool permissions are auto-approved with AllowOnce; plan approvals still
	// ask.
	chat.app.event(&mut chat.ui, permission(10, "execute"));
	assert!(chat.app.requests.next_waiting(&chat.app.overlays).is_none());
	let sent = chat.wire(2);
	assert_eq!(sent[1]["id"], 10);
	assert_eq!(sent[1]["result"]["outcome"], json!({"outcome": "selected", "optionId": "once"}));
	chat.app.event(&mut chat.ui, permission(11, "switch_mode"));
	assert!(chat.app.requests.next_waiting(&chat.app.overlays).is_some());

	// Reopening the mode picker checks Bypass, so picking Auto exits Bypass
	// even though the underlying agent mode is already `auto`.
	chat.app.open_mode();
	assert_eq!(chat.app.overlays.nodes()[0].props().get("current"), Some(&json!(["bypass"])));
	activate_mode(&mut chat, "auto");
	assert_eq!(chat.app.active_mode(), Some("Auto"));
	chat.reply(
		|p| matches!(p, Pending::SetConfig { .. }),
		Ok(json!({"configOptions": agy_modes("auto")})),
	);
	chat.app.event(&mut chat.ui, permission(12, "execute"));
	assert!(chat.app.requests.next_waiting(&chat.app.overlays).is_some());

	// An open tool permission sheet is approved at once when switching into
	// Bypass.
	chat.app.event(&mut chat.ui, permission(13, "execute"));
	chat.app.show_waiting();
	assert!(chat.app.requests.blocker().is_some());
	assert!(chat.app.apply_mode("bypass"));
	assert_eq!(chat.app.active_mode(), Some("Bypass"));
	assert!(chat.app.requests.blocker().is_none());
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["id"] == 13));
	let reply = sent.iter().find(|m| m["id"] == 13).expect("approved sheet");
	assert_eq!(reply["result"]["outcome"], json!({"outcome": "selected", "optionId": "once"}));

	// Alt+M cycles through Bypass and back to Default.
	chat.app.cycle_mode();
	assert_eq!(chat.app.active_mode(), Some("Default"));
	for want in ["Accept edits", "Auto", "Plan", "Bypass", "Default"] {
		chat.app.cycle_mode();
		assert_eq!(chat.app.active_mode(), Some(want));
	}
}

#[test]
fn agy_launched_with_dangerously_skip_permissions_opens_in_bypass_mode() {
	let mut chat = Chat::opening();
	chat.app.launch.forward.args = vec!["--dangerously-skip-permissions".to_owned()];
	chat.app.answer(
		&mut chat.ui,
		Request {
			what:   Pending::Initialize,
			method: acp::AGENT_METHOD_NAMES.initialize,
			params: Value::Null,
		},
		Ok(json!({"protocolVersion": 1, "agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.7"}})),
	);
	assert_eq!(chat.sent(1), ["session/new"]);
	chat.reply(
		|p| matches!(p, Pending::New(..)),
		Ok(json!({"sessionId": "s1", "configOptions": agy_modes("default")})),
	);
	assert_eq!(chat.app.active_mode(), Some("Bypass"));
	assert!(!chat.app.auto_approve());
	chat.reply(
		|p| matches!(p, Pending::SetConfig { .. }),
		Ok(json!({"configOptions": agy_modes("auto")})),
	);
	assert!(chat.app.auto_approve());
	let sent = chat.wire_until(|sent| {
		sent
			.iter()
			.any(|m| m["method"] == "session/set_config_option")
	});
	let set = sent
		.iter()
		.find(|m| m["method"] == "session/set_config_option")
		.expect("set_config_option");
	assert_eq!(set["params"]["value"], "auto");

	// Non-Antigravity agents do not get a synthetic Bypass mode.
	let mut other = Chat::opening();
	other.app.launch.agent.id = "codex".to_owned();
	other.app.answer(
		&mut other.ui,
		Request {
			what:   Pending::Initialize,
			method: acp::AGENT_METHOD_NAMES.initialize,
			params: Value::Null,
		},
		Ok(json!({"protocolVersion": 1})),
	);
	assert_eq!(other.sent(1), ["session/new"]);
	other.reply(
		|p| matches!(p, Pending::New(..)),
		Ok(json!({"sessionId": "s1", "configOptions": agy_modes("default")})),
	);
	assert!(!other.app.has_synthetic_bypass());
}
