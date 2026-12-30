//! What the user wrote and picked while the agent refused, restarted or was
//! still opening a session: none of it is lost, doubled or out of order, and
//! nothing of a session given up shows in another one.

use super::*;
use crate::{
	BranchFrom, Start,
	carry::{Said, Speaker},
	ledger::Choice,
	overlay::Effect,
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
		self.reply(is_new, Ok(json!({"sessionId": id})));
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
		.set_config(acp::SessionConfigId::new("effort"), high);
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

#[test]
fn a_session_opened_again_goes_on_with_the_model_it_was_left_on() {
	// What the user picks is kept once the agent agreed to all of it.
	let mut chat = Chat::with(open_code());
	chat.app.transcript.session.config =
		serde_json::from_value(runs_on("gemini-4-neon", "high")["configOptions"].clone())
			.expect("options");
	chat.app.apply_model("gemini-4-carbon");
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
			Choice { model: Some(id.to_owned()), named: name.map(str::to_owned), effort: None };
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
