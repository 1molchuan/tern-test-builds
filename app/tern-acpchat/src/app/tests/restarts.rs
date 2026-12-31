//! What the user wrote and picked while the agent refused, restarted or was
//! still opening a session: none of it is lost, doubled or out of order, and
//! nothing of a session given up shows in another one.

use super::*;
use crate::{
	BranchFrom, Start,
	carry::{Said, Speaker},
	config::named,
	ledger::Choice,
	overlay::Effect,
	picks::{Pick, Picks},
};

fn auth_required() -> Result<Value, RpcError> {
	Err(RpcError::new(RpcError::AUTH_REQUIRED, "sign in"))
}

fn ended() -> Value {
	json!({"stopReason": "end_turn"})
}

const fn is_new(p: &Pending) -> bool {
	matches!(p, Pending::New(..))
}

const fn is_load(p: &Pending) -> bool {
	matches!(p, Pending::Load(_))
}

fn open_code() -> Value {
	json!({
		"protocolVersion": 1,
		"agentInfo": {"name": "OpenCode", "version": "2.4.0"},
		"agentCapabilities": {"loadSession": true,
			"sessionCapabilities": {"close": {}, "delete": {}, "resume": {}}},
	})
}

impl Chat {
	fn initialize(&mut self, init: Value) {
		let request = Request {
			what:   Pending::Initialize,
			method: acp::AGENT_METHOD_NAMES.initialize,
			params: Value::Null,
		};
		self.app.answer(&mut self.ui, request, Ok(init));
	}

	fn created(&mut self, id: &str) {
		self.created_on(id, json!({}));
	}

	/// Session `id` opens on `config`, an answer's `configOptions`.
	fn created_on(&mut self, id: &str, mut config: Value) {
		config["sessionId"] = json!(id);
		self.reply(is_new, Ok(config));
	}

	/// `act` stops the agent; the one started in its place initializes.
	#[expect(clippy::used_underscore_binding, reason = "held, not read: it keeps the traffic")]
	fn restarts(&mut self, act: impl FnOnce(&mut Self)) {
		act(self);
		let mut command = Command::new(std::env::current_exe().expect("this test binary"));
		command
			.args(["--exact", "app::tests::silent_agent_main", "--nocapture"])
			.env(SILENT_AGENT, "1");
		let (woke, wakes) = flume::unbounded();
		let cwd = self.app.launch.cwd.clone();
		let client = Client::spawn(command, cwd, Wake::Channel(woke)).expect("the agent");
		self._watch = client.watch_traffic();
		self.wakes = wakes;
		self.app.agent.client = Some(client);
		self.initialize(open_code());
	}

	/// The agent exits, and the user presses Restart.
	fn exits(&mut self) {
		let gone = Event::Closed { status: None, stderr: Vec::new() };
		self.app.event(&mut self.ui, gone);
		self.app.restart();
	}

	/// The first prompt the running agent got, whole.
	fn first_prompt(&self) -> String {
		let is_prompt = |m: &Value| m["method"] == "session/prompt";
		let sent = self.wire_until(|sent| sent.iter().any(is_prompt));
		let prompt = sent.iter().find(|m| is_prompt(m)).expect("a prompt");
		prompt["params"]["prompt"].to_string()
	}

	/// The user turns the open sign-in sheet down.
	fn declines(&mut self) {
		self.app.overlays.close(auth::KEY);
		self.app.effect(&mut self.ui, Effect::NotSignedIn);
	}

	fn queued(&self) -> Vec<&str> {
		texts(&self.app.prompts.queue)
	}
}

/// A chat with a branch told the conversation as text: its new session `s1`
/// knows nothing of it before the first prompt.
fn branched() -> Chat {
	let mut chat = Chat::opening();
	chat.app.launch.start = Start::Fork("s0".into());
	chat.app.launch.branch.from =
		BranchFrom::Said(vec![Said { by: Speaker::User, text: "first".into() }, Said {
			by:   Speaker::Agent,
			text: "first answer".into(),
		}]);
	chat.initialize(open_code());
	chat.created("s1");
	assert!(chat.says("first answer"));
	chat
}

#[test]
fn a_prompt_written_while_another_waits_for_a_sign_in_goes_after_it() {
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.answer(Some("A"), auth_required());
	assert!(chat.app.overlays.lend(), "a click gives the composer the keys");
	chat.submit("B", Delivery::Interrupt);
	assert_eq!(chat.queued(), ["B"]);
	chat.sign_in();
	chat.answer(Some("A"), Ok(ended()));
	assert_eq!(chat.prompted(3), ["A", "A", "B"]);
}

#[test]
fn a_refused_prompt_keeps_its_place_when_the_sign_in_is_turned_down() {
	let mut chat = Chat::agy();
	chat.submit("A", Delivery::Interrupt);
	chat.app.draft.composer.set("B", None);
	chat.answer(Some("A"), auth_required());
	chat.declines();
	chat.app.draft.composer.take();
	chat.submit("B", Delivery::Interrupt);
	chat.answer(Some("A"), auth_required());
	chat.declines();
	assert_eq!(chat.queued(), ["A", "B"]);
	assert_eq!(chat.app.draft.composer.text, "");
}

#[test]
fn a_refused_prompt_goes_once_the_agent_that_exited_is_back() {
	let mut chat = Chat::with(open_code());
	chat.submit("A", Delivery::Interrupt);
	chat.answer(Some("A"), auth_required());
	chat.restarts(Chat::exits);
	chat.reply(is_load, Ok(json!({})));
	assert_eq!(chat.prompted(1), ["A"]);
}

#[test]
fn a_branch_told_as_text_keeps_the_conversation_when_its_session_reopens() {
	let told = |mut chat: Chat| {
		assert!(chat.says("first answer"), "it stays on screen");
		if chat.app.prompts.turn.is_none() {
			chat.submit("go on", Delivery::Interrupt);
		}
		assert!(chat.first_prompt().contains("first answer"), "the agent is told");
	};

	let mut restarted = branched();
	restarted.restarts(Chat::exits);
	restarted.reply(is_load, Ok(json!({})));
	told(restarted);

	let mut moved = branched();
	let there = moved.app.launch.cwd.join("there");
	std::fs::create_dir(&there).expect("the folder");
	moved.pick_folder(&there);
	moved.reply(is_load, Ok(json!({})));
	told(moved);

	let mut signed_in = branched();
	signed_in.submit("go on", Delivery::Interrupt);
	signed_in.answer(Some("go on"), auth_required());
	signed_in.restarts(|chat| chat.app.signed_in(&mut chat.ui));
	signed_in.reply(is_load, Ok(json!({})));
	told(signed_in);
}

#[test]
fn a_branch_told_as_text_runs_on_what_the_chat_it_left_does() {
	let mut chat = Chat::opening();
	let choice = Choice {
		model: Some("gemini-4-carbon".into()),
		effort: Some("low".into()),
		..Choice::default()
	};
	let ledger = &chat.app.session.ledger;
	ledger.choose("s0", choice).expect("written");
	let picked = Pick::Model("orchestrator-neon".into());
	Picks::keep(&chat.app.launch.state_dir, "agy", picked, None).expect("written");
	chat.app.launch.start = Start::Fork("s0".into());
	chat.app.launch.branch.from = BranchFrom::Said(Vec::new());
	chat.initialize(open_code());
	chat.created_on("s1", runs_on("gemini-4-neon", "high"));
	chat.reply(is_set, Ok(runs_on("gemini-4-carbon", "high")));
	assert_eq!(set(&chat, 2), [
		(json!("model"), json!("gemini-4-carbon")),
		(json!("thought_level"), json!("low")),
	]);
}

#[test]
fn a_commands_output_goes_again_with_the_prompt_a_sign_in_held_back() {
	let mut chat = Chat::with(open_code());
	chat.app.session.started = true;
	chat.app.owe_shell(vec!["cargo test output".into()]);
	chat.submit("fix this", Delivery::Interrupt);
	assert!(chat.first_prompt().contains("cargo test output"));
	chat.answer(Some("fix this"), auth_required());
	chat.restarts(|chat| chat.app.signed_in(&mut chat.ui));
	chat.reply(is_load, Ok(json!({})));
	assert!(chat.first_prompt().contains("cargo test output"));
}

#[test]
fn nothing_of_a_session_given_up_while_it_loads_shows_in_the_next() {
	let mut chat = Chat::opening();
	chat.app.launch.start = Start::Resume("X".into());
	chat.initialize(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
	chat.app.local(&mut chat.ui, "new", "");
	chat.stream_in("X", "old words");
	chat.created("s2");
	chat.stream_in("X", "more of them");
	assert!(!chat.says("old words") && !chat.says("more of them"));
}

#[test]
fn a_new_session_given_up_before_it_opened_is_closed() {
	let mut chat = Chat::with(open_code());
	chat.app.new_session();
	let id = chat.app.requests.ids(is_new)[0];
	chat.app.reopen(acp::SessionId::new("X"));
	let opened = Event::Answer { id, result: Ok(json!({"sessionId": "s2"})) };
	chat.app.event(&mut chat.ui, opened);
	let closed = |sent: &[Value]| {
		let mut closes = sent.iter().filter(|m| m["method"] == "session/close");
		closes.any(|m| m["params"]["sessionId"] == "s2")
	};
	chat.wire_until(closed);
	assert_eq!(chat.app.session.opening, Some(acp::SessionId::new("X")), "X still opens");
}

#[test]
fn a_session_picked_before_a_sign_in_opens_after_it() {
	let mut chat = Chat::with(open_code());
	chat.app.transcript.session.title = Some("mine".into());
	let place = Place { cwd: chat.app.launch.cwd.clone(), add_dirs: Vec::new() };
	let picked = acp::SessionId::new("X");
	chat
		.app
		.reopen_in(picked.clone(), place, Some("theirs".into()));
	chat.reply(is_load, auth_required());
	chat.restarts(|chat| chat.app.signed_in(&mut chat.ui));
	// The chat's own session first, to stay in should the other not open.
	chat.reply(is_load, Ok(json!({})));
	assert_eq!(chat.app.transcript.session.title.as_deref(), Some("theirs"));
	chat.reply(is_load, Ok(json!({})));
	assert_eq!(chat.app.session.id, Some(picked));
}

#[test]
fn a_new_session_asked_for_opens_after_the_restart_a_sign_in_needs() {
	let mut chat = Chat::with(open_code());
	chat.submit("A", Delivery::Interrupt);
	chat.app.signed_in(&mut chat.ui);
	chat.app.local(&mut chat.ui, "new", "");
	chat.restarts(|chat| chat.answer(Some("A"), Ok(json!({"stopReason": "cancelled"}))));
	chat.reply(is_load, Ok(json!({})));
	chat.created("s2");
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s2")));
}

#[test]
fn a_prompt_written_during_a_refused_move_goes() {
	let init = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}});
	let mut chat = Chat::with(init);
	let there = chat.app.launch.cwd.join("there");
	std::fs::create_dir(&there).expect("the folder");
	chat.pick_folder(&there);
	chat.submit("hi", Delivery::Interrupt);
	chat.reply(is_load, Err(RpcError::new(RpcError::INTERNAL, "no")));
	assert_eq!(chat.prompted(1), ["hi"]);
}

#[test]
fn an_option_answered_after_an_undo_changes_nothing() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("first", Delivery::Interrupt);
	chat.answer(Some("first"), Ok(ended()));
	let mut items = chat.app.transcript.items().iter();
	let first = items.position(|item| matches!(item.entry, Entry::User(_)));
	chat.app.edit(first.expect("the prompt"));
	chat.created("s2");
	let high = acp::SessionConfigOptionValue::value_id("high");
	chat
		.app
		.set_config(acp::SessionConfigId::new("effort"), high, By::User);
	let asked = chat
		.app
		.requests
		.ids(|p| matches!(p, Pending::SetConfig { .. }));
	chat.app.undo_rewind(&mut chat.ui);
	let option = json!({"id": "effort", "name": "Effort", "category": "thought_level",
		"type": "select", "currentValue": "high", "options": [{"value": "high", "name": "High"}]});
	let answer = Event::Answer { id: asked[0], result: Ok(json!({"configOptions": [option]})) };
	chat.app.event(&mut chat.ui, answer);
	assert_eq!(chat.app.session.id, Some(acp::SessionId::new("s1")));
	assert!(chat.app.transcript.session.config.is_empty(), "s1 shows s2's options");
}

/// A model and a thinking level option at `model` and `level`.
fn runs_on(model: &str, level: &str) -> Value {
	json!({"configOptions": [agy_models(model), agy_levels(level, &["low", "high"])]})
}

const fn is_set(p: &Pending) -> bool {
	matches!(p, Pending::SetConfig { .. })
}

/// What the chat asked the agent to set, once it asked `count` times.
fn set(chat: &Chat, count: usize) -> Vec<(Value, Value)> {
	let is_set = |m: &&Value| m["method"] == "session/set_config_option";
	let sent = chat.wire_until(|sent| sent.iter().filter(is_set).count() >= count);
	sent
		.iter()
		.filter(is_set)
		.map(|m| (m["params"]["configId"].clone(), m["params"]["value"].clone()))
		.collect()
}

/// A chat a sleeping pane wakes into, `launched` with more: session `s1`,
/// left on `model` and `level`, loads on Gemini Neon at high.
fn woken(model: &str, level: &str, launched: impl FnOnce(&mut Launch)) -> Chat {
	let mut chat = Chat::opening();
	let choice =
		Choice { model: Some(model.into()), effort: Some(level.into()), ..Choice::default() };
	chat
		.app
		.session
		.ledger
		.choose("s1", choice)
		.expect("written");
	chat.app.launch.start = Start::Resume("s1".into());
	launched(&mut chat.app.launch);
	chat.initialize(open_code());
	chat.reply(is_load, Ok(runs_on("gemini-4-neon", "high")));
	chat
}

/// A model option at `model` and, on Fable, a speed; Ultracode on every one.
fn claude_on(model: &str, fast: bool, ultracode: bool) -> Value {
	let mut options = json!([
		{"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": model, "options": [
				{"value": "opus", "name": "Opus"}, {"value": "fable", "name": "Fable"}]},
		{"id": "ultracode", "name": "Ultracode", "category": "model_config", "type": "boolean",
			"currentValue": ultracode},
	]);
	if model == "fable" {
		options
			.as_array_mut()
			.expect("a list")
			.push(json!({"id": "fast", "name": "Fast mode",
			"category": "speed", "type": "boolean", "currentValue": fast}));
	}
	json!({"configOptions": options})
}

/// A chat about to open session `s1`, left on Fable with its speed and
/// Ultracode turned on by the user.
fn left_fast() -> Chat {
	let mut chat = Chat::opening();
	let on = |id: &str| (id.to_owned(), "true".to_owned());
	let choice = Choice {
		model: Some("fable".into()),
		with: [on("fast"), on("ultracode")].into(),
		..Choice::default()
	};
	let ledger = &chat.app.session.ledger;
	ledger.choose("s1", choice).expect("written");
	chat.app.launch.start = Start::Resume("s1".into());
	chat
}

#[test]
fn a_session_opened_again_has_its_speed_and_ultracode_back_after_its_model() {
	let mut chat = left_fast();
	chat.initialize(open_code());
	chat.reply(is_load, Ok(claude_on("opus", false, false)));
	// Fast mode is Fable's: it waits for the model.
	assert_eq!(set(&chat, 1), [(json!("model"), json!("fable"))]);
	chat.reply(is_set, Ok(claude_on("fable", false, false)));
	assert_eq!(set(&chat, 3)[1..], [
		(json!("fast"), json!(true)),
		(json!("ultracode"), json!(true))
	]);
	// What is still owed is not lost to what the agent says meanwhile.
	assert_eq!(chat.app.session.ledger.choice("s1").expect("kept").with["fast"], "true");
	for id in chat.app.requests.ids(is_set) {
		let result = Ok(claude_on("fable", true, true));
		chat.app.event(&mut chat.ui, Event::Answer { id, result });
	}
	assert_eq!(set(&chat, 3).len(), 3);
}

#[test]
fn an_option_that_waits_for_the_model_is_set_once_that_is_answered_at_all() {
	let answers = [Ok(json!({})), Err(RpcError::new(-1, "no")), Err(withdrawn_error())];
	for answer in answers {
		let mut chat = left_fast();
		chat.initialize(open_code());
		let mut opened = claude_on("fable", false, false);
		opened["configOptions"]
			.as_array_mut()
			.expect("a list")
			.remove(0);
		opened["models"] = json!({"currentModelId": "opus", "availableModels": [
			{"modelId": "opus", "name": "Opus"}, {"modelId": "fable", "name": "Fable"}]});
		chat.reply(is_load, Ok(opened));
		assert_eq!(set(&chat, 0), []);
		chat.reply(|p| matches!(p, Pending::SetLegacyModel { .. }), answer);
		assert_eq!(set(&chat, 2), [(json!("fast"), json!(true)), (json!("ultracode"), json!(true))]);
	}
}

#[test]
fn a_restart_goes_by_the_agents_settings_in_what_the_user_did_not_choose() {
	let mut chat = Chat::opening();
	chat.app.launch.start = Start::Resume("s1".into());
	chat.initialize(open_code());
	chat.reply(is_load, Ok(claude_on("fable", false, false)));
	chat.app.local(&mut chat.ui, "fast", "on");
	chat.reply(is_set, Ok(claude_on("fable", true, false)));
	// Ultracode was turned on in the agent's settings meanwhile, and the
	// session comes back at the speed they say.
	chat.restarts(Chat::exits);
	chat.reply(is_load, Ok(claude_on("fable", false, true)));
	assert_eq!(set(&chat, 1), [(json!("fast"), json!(true))]);
	let ultracode = named(&chat.app.transcript.session.config, "ultracode", "true");
	assert!(ultracode.is_some_and(|(_, _, on)| on));
}

#[test]
fn what_the_user_sets_while_a_session_opens_outdoes_what_it_was_left_with() {
	let mut chat = left_fast();
	chat.initialize(open_code());
	chat.reply(is_load, Ok(claude_on("opus", false, true)));
	assert_eq!(set(&chat, 1), [(json!("model"), json!("fable"))]);
	chat.app.local(&mut chat.ui, "ultracode", "off");
	let ids = chat.app.requests.ids(is_set);
	for id in ids {
		let result = Ok(claude_on("fable", false, false));
		chat.app.event(&mut chat.ui, Event::Answer { id, result });
	}
	assert_eq!(set(&chat, 3)[1..], [
		(json!("ultracode"), json!(false)),
		(json!("fast"), json!(true))
	]);
}

#[test]
fn a_launch_option_of_the_model_asked_for_waits_for_it() {
	let launched = |options: &[(&str, &str)]| {
		let mut chat = Chat::opening();
		chat.app.launch.model = Some("fable".into());
		chat.app.launch.options = options
			.iter()
			.map(|(id, value)| ((*id).into(), (*value).into()))
			.collect();
		chat.app.launch.prompt = Some("go on".into());
		chat.initialize(open_code());
		chat.created_on("s1", claude_on("opus", false, false));
		assert_eq!(set(&chat, 1), [(json!("model"), json!("fable"))]);
		chat.reply(is_set, Ok(claude_on("fable", false, false)));
		chat
	};
	let warned = |chat: &Chat| {
		let mut items = chat.app.transcript.items().iter();
		items.any(|item| matches!(item.entry, Entry::Notice { tone: Tone::Warning, .. }))
	};
	let mut chat = launched(&[("fast", "true")]);
	assert_eq!(set(&chat, 2)[1..], [(json!("fast"), json!(true))]);
	assert_eq!(chat.queued(), ["go on"], "it waits for that too");
	chat.reply(is_set, Ok(claude_on("fable", true, false)));
	assert_eq!(chat.prompted(1), ["go on"]);
	assert!(!warned(&chat));
	let chat = launched(&[("warp", "true")]);
	assert!(warned(&chat), "the model has it neither");
	assert_eq!(chat.prompted(1), ["go on"]);
}

#[test]
fn changes_refused_one_after_another_leave_an_option_where_it_was() {
	let mut chat = Chat::opening();
	chat.app.launch.start = Start::Resume("s1".into());
	chat.initialize(open_code());
	chat.reply(is_load, Ok(claude_on("fable", false, false)));
	let fast = |chat: &Chat| {
		let config = &chat.app.transcript.session.config;
		named(config, "fast", "true").expect("Fable has it").2
	};
	let refuse = |chat: &mut Chat| {
		let id = chat
			.app
			.requests
			.ids(is_set)
			.into_iter()
			.min()
			.expect("asked");
		let request = chat.app.requests.answered(id).expect("in flight");
		let refused = Err(RpcError::new(RpcError::INVALID_PARAMS, "no"));
		chat.app.answer(&mut chat.ui, request, refused);
	};
	for turn in ["on", "off", "on"] {
		chat.app.local(&mut chat.ui, "fast", turn);
	}
	assert!(fast(&chat));
	refuse(&mut chat);
	refuse(&mut chat);
	assert!(fast(&chat), "the last one is still out");
	refuse(&mut chat);
	assert!(!fast(&chat) && chat.app.session.chosen.is_empty());

	// One the agent took is where the next goes back to.
	chat.app.local(&mut chat.ui, "fast", "on");
	chat.reply(is_set, Ok(claude_on("fable", true, false)));
	chat.app.local(&mut chat.ui, "fast", "off");
	refuse(&mut chat);
	assert!(fast(&chat));
	assert_eq!(chat.app.session.chosen["fast"], "true");
}

#[test]
fn a_session_opened_again_lets_go_of_an_option_it_no_longer_has() {
	let mut chat = Chat::opening();
	let with = [("fast".to_owned(), "true".to_owned())].into();
	let choice = Choice { model: Some("opus".into()), with, ..Choice::default() };
	chat
		.app
		.session
		.ledger
		.choose("s1", choice)
		.expect("written");
	chat.app.launch.start = Start::Resume("s1".into());
	chat.initialize(open_code());
	chat.reply(is_load, Ok(claude_on("opus", false, false)));
	assert!(set(&chat, 0).is_empty() && chat.app.session.owed.is_empty());
	assert!(
		chat
			.app
			.transcript
			.items()
			.iter()
			.all(|item| { !matches!(&item.entry, Entry::Notice { .. }) })
	);
}

#[test]
fn a_session_opened_again_goes_on_with_the_model_it_was_left_on() {
	// What the user picks is kept once the agent agreed to all of it.
	let mut chat = Chat::with(open_code());
	chat.app.transcript.session.config =
		serde_json::from_value(runs_on("gemini-4-neon", "high")["configOptions"].clone())
			.expect("options");
	chat.app.apply_model("gemini-4-carbon", None, By::User);
	assert_eq!(chat.app.session.ledger.choice("s1"), None);
	chat.reply(is_set, Ok(runs_on("gemini-4-carbon", "low")));
	let kept = chat.app.session.ledger.choice("s1").expect("kept");
	assert_eq!(
		(kept.model.as_deref(), kept.named.as_deref(), kept.effort.as_deref()),
		(Some("gemini-4-carbon"), Some("Gemini Carbon"), Some("low"))
	);

	// The first prompt waits for both.
	let mut chat =
		woken("gemini-4-carbon", "low", |launch| launch.prompt = Some("go on".to_owned()));
	chat.reply(is_set, Ok(runs_on("gemini-4-carbon", "high")));
	assert_eq!(chat.queued(), ["go on"]);
	chat.reply(is_set, Ok(runs_on("gemini-4-carbon", "low")));
	assert_eq!(chat.first_prompt().matches("go on").count(), 1);
	assert_eq!(set(&chat, 2), [
		(json!("model"), json!("gemini-4-carbon")),
		(json!("thought_level"), json!("low")),
	]);
}

#[test]
fn a_session_opened_again_is_set_to_nothing_it_need_not_be() {
	let quiet = |chat: &Chat| !chat.app.requests.in_flight(is_set);
	assert!(quiet(&woken("gemini-4-neon", "high", |_| {})), "it runs on that already");
	assert!(quiet(&woken("default", "high", |_| {})), "the agent knows what it ran on");
	assert!(quiet(&woken("gone", "gone", |_| {})), "the agent offers neither any more");
	let model = |launch: &mut Launch| launch.model = Some("orchestrator-neon".to_owned());
	let chat = woken("gemini-4-carbon", "low", model);
	assert_eq!(set(&chat, 1), [(json!("model"), json!("orchestrator-neon"))]);
}

#[test]
fn a_forked_session_goes_on_with_the_model_of_the_one_it_copies() {
	let mut chat = Chat::with(open_code());
	let choice = Choice { model: Some("gemini-4-carbon".into()), ..Choice::default() };
	chat
		.app
		.session
		.ledger
		.choose("s1", choice)
		.expect("written");
	chat.app.fork_session(acp::SessionId::new("s1"), None);
	chat.reply(|p| matches!(p, Pending::Fork), Ok(json!({"sessionId": "s2"})));
	chat.reply(is_load, Ok(runs_on("gemini-4-neon", "high")));
	assert_eq!(set(&chat, 1), [(json!("model"), json!("gemini-4-carbon"))]);
}

#[test]
fn restart_starts_the_agent_anew_in_its_session_but_not_over_a_turn() {
	let mut chat = Chat::with(open_code());
	chat.submit("A", Delivery::Interrupt);
	chat.app.local(&mut chat.ui, "restart", "");
	assert!(chat.app.agent.client.is_some() && chat.app.prompts.turn.is_some(), "the turn goes on");
	chat.answer(Some("A"), Ok(ended()));
	chat.restarts(|chat| {
		chat.app.local(&mut chat.ui, "restart", "");
	});
	let is_load = |m: &Value| m["method"] == "session/load";
	let sent = chat.wire_until(|sent| sent.iter().any(is_load));
	let load = sent
		.iter()
		.find(|m| is_load(m))
		.expect("the session reopens");
	assert_eq!(load["params"]["sessionId"], "s1");
}

#[test]
fn a_model_listed_under_another_id_when_its_session_opens_again_is_found_by_its_name() {
	// Claude Code lists Haiku as `claude-haiku-5-5` in a new session and as
	// `haiku` in one it loads.
	let listed = |current: &str| {
		json!({"configOptions": [{
			"id": "model", "name": "Model", "category": "model", "type": "select",
			"currentValue": current, "options": [
				{"value": "claude-fable-5-2[1m]", "name": "Fable 5.2"},
				{"value": "haiku", "name": "Haiku 5.5"}],
		}]})
	};
	let left_on = |id: &str, name: Option<&str>| {
		let mut chat = Chat::opening();
		let choice =
			Choice { model: Some(id.to_owned()), named: name.map(str::to_owned), ..Choice::default() };
		chat
			.app
			.session
			.ledger
			.choose("s1", choice)
			.expect("written");
		chat.app.launch.start = Start::Resume("s1".into());
		chat.initialize(open_code());
		chat.reply(is_load, Ok(listed("claude-fable-5-2[1m]")));
		chat
	};
	let chat = left_on("claude-haiku-5-5", Some("Haiku 5.5"));
	assert_eq!(set(&chat, 1), [(json!("model"), json!("haiku"))]);
	// Without a name, or with one the session lists no more, nothing is set.
	for name in [None, Some("Haiku 4")] {
		let chat = left_on("claude-haiku-5-5", name);
		assert!(!chat.app.requests.in_flight(is_set), "{name:?}");
	}
	// The id is what counts while the session lists it.
	let chat = left_on("haiku", Some("Fable 5.2"));
	assert_eq!(set(&chat, 1), [(json!("model"), json!("haiku"))]);
}
