//! The agent's requests from their sheets to the wire: permissions, plans and
//! questions.

use super::*;
use crate::overlay::Action;

impl Chat {
	/// The agent asks permission for `call` with `options`, as
	/// `(id, name, kind)`; the sheet shows.
	fn asks_permission(&mut self, call: &Value, options: &[(&str, &str, &str)]) {
		let options: Vec<Value> = options
			.iter()
			.map(|(id, name, kind)| json!({"optionId": id, "name": name, "kind": kind}))
			.collect();
		let request = serde_json::from_value(json!({
			"sessionId": "s1", "toolCall": call, "options": options,
		}))
		.expect("a permission request");
		let event = Event::Permission { id: json!(90), request };
		self.app.event(&mut self.ui, event);
		self.app.show_waiting();
	}

	/// The agent asks which of a and b, free text beside it.
	fn asks_a_question(&mut self, id: u64) {
		let request = serde_json::from_value(json!({
			"mode": "form", "sessionId": "s1", "message": "Which one?",
			"requestedSchema": {"type": "object", "properties": {
				"question_0": {"type": "string", "title": "Pick", "enum": ["a", "b"]},
				"question_0_custom": {"type": "string", "title": "Other"},
			}},
		}))
		.expect("a question");
		self
			.app
			.event(&mut self.ui, Event::Elicitation { id: json!(id), request });
		self.app.show_waiting();
	}

	/// Presses `keys` one after another, each after a look at what is open.
	pub(super) fn press(&mut self, keys: &[&str]) {
		for key in keys {
			self.read();
			self.app.key(&mut self.ui, &chord(key));
		}
	}

	/// The answer sent to request `id`, once it went out.
	fn answered(&self, id: u64) -> Value {
		let of = |m: &&Value| m["id"] == id && m.get("method").is_none();
		let sent = self.wire_until(|sent| sent.iter().any(|m| of(&m)));
		sent.iter().find(of).expect("the answer")["result"].clone()
	}

	/// Clicks `act` on the sheet on top, after a look at it.
	fn click(&mut self, act: &str) {
		self.read();
		let key = self.sheet();
		let effect = self.app.overlays.action(&key, Action::Act(act.to_owned()));
		if let Some(effect) = effect {
			self.app.effect(&mut self.ui, effect);
		}
	}

	/// The key of the sheet open.
	fn sheet(&self) -> String {
		let layer = self.app.overlays.nodes();
		let node = layer
			.into_iter()
			.next()
			.or_else(|| self.app.overlays.dialog(DIALOG_ID));
		node.expect("a sheet").props()["key"]
			.as_str()
			.expect("a key")
			.to_owned()
	}
}

/// Claude Code's options for a plan.
const CLAUDE_PLAN: [(&str, &str, &str); 3] = [
	("exit-plan-default", "Yes, manually approve edits", "allow_once"),
	("exit-plan-auto", "Yes, and use auto mode", "allow_always"),
	("reject", "No, keep planning", "reject_once"),
];

/// A chat in Claude Code's plan mode, a turn running that asks to approve a
/// plan.
fn planning() -> Chat {
	planning_under("")
}

/// [`planning`] with `draft` in the composer as the plan comes up.
fn planning_under(draft: &str) -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.session.modes = Some(
		serde_json::from_value(json!({"currentModeId": "plan", "availableModes": [
			{"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"},
			{"id": "auto", "name": "Auto"},
		]}))
		.expect("modes"),
	);
	chat.app.transcript.session.mode = Some("plan".to_owned());
	chat.app.transcript.session.commands = serde_json::from_value(json!([
		{"name": "compact", "description": "Compact"},
	]))
	.expect("commands");
	chat.submit("plan it", Delivery::Interrupt);
	chat.app.draft.composer.set(draft, None);
	chat.asks_permission(
		&json!({
			"toolCallId": "p1", "name": "ExitPlanMode", "kind": "switch_mode", "title": "Approve Plan",
			"rawInput": {"plan": "# Ship it\n\n## Steps\n\nBuild.\n\n## Risks\n\nNone.\n"},
		}),
		&CLAUDE_PLAN,
	);
	chat
}

/// What answers a plan's request that is turned down.
fn kept_planning() -> Value {
	json!({"outcome": {"outcome": "selected", "optionId": "reject"}})
}

#[test]
fn a_plan_to_approve_is_a_plan_and_one_option_approves_it() {
	let mut chat = planning();
	let sheet = &chat.app.overlays.nodes()[0];
	assert_eq!(sheet.props()["role"], "omp.overlay.planReview");
	assert_eq!(sheet.props()["head"], "Ship it");
	chat.press(&["enter"]);
	assert_eq!(
		chat.answered(90),
		json!({"outcome": {"outcome": "selected", "optionId": "exit-plan-default"}})
	);

	// A plan that asks for more, or for good, does not hide it.
	let plan = json!({"plan": "Build.", "planFilePath": "/p.md"});
	let ask = |more: Value, options: &[(&str, &str, &str)]| {
		let mut call = json!({"toolCallId": "p2", "kind": "switch_mode", "title": "Approve Plan",
			"rawInput": plan, "locations": [{"path": "/p.md"}],
			"content": [{"type": "content", "content": {"type": "text", "text": "Build."}}]});
		for (key, value) in more.as_object().expect("fields") {
			call[key] = value.clone();
		}
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.submit("go", Delivery::Interrupt);
		chat.asks_permission(&call, options);
		chat
	};
	let mut lasting = ask(json!({}), &[("yolo", "Yes, and allow everything", "allow_always")]);
	fn says(node: &Node<Msg>, words: &str) -> bool {
		let own = node
			.props()
			.values()
			.any(|value| value.as_str() == Some(words));
		own || node.child_nodes().iter().any(|child| says(child, words))
	}
	let sheet = &lasting.app.overlays.nodes()[0];
	assert_eq!(sheet.props()["role"], "omp.overlay.planReview");
	assert!(says(sheet, "Yes, and allow everything"));
	// Tern labels its own buttons with it, and only where it lasts.
	assert_eq!(sheet.props()["request"]["lasting"], "Yes, and allow everything");
	let once = ask(json!({}), &CLAUDE_PLAN);
	let sheets = once.app.overlays.nodes();
	let told = &sheets[0].props()["request"];
	assert_eq!((&told["once"], told.get("lasting")), (&json!(["0"]), None));
	lasting.press(&["enter"]);
	assert_eq!(lasting.answered(90)["outcome"]["optionId"], "yolo");
	for more in [
		json!({"rawInput": {"plan": "Build.", "allowedPrompts": ["rm"]}}),
		json!({"content": [{"type": "diff", "path": "/w/a", "newText": "x"}]}),
		json!({"content": [{"type": "content", "content": {"type": "text", "text": "And wipe /."}}]}),
		json!({"locations": [{"path": "/etc"}]}),
	] {
		let chat = ask(more.clone(), &CLAUDE_PLAN);
		let sheet = chat.app.overlays.dialog(DIALOG_ID).expect("a permission");
		assert_eq!(sheet.props()["role"], "omp.overlay.permission", "{more}");
	}

	// A change of mode without a plan is a permission like any other.
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let call = json!({"toolCallId": "m1", "kind": "switch_mode", "title": "Switch to yolo",
		"content": [{"type": "content", "content": {"type": "text", "text": "No more questions"}}]});
	chat.asks_permission(&call, &[("yes", "Yes", "allow_once")]);
	assert!(chat.app.overlays.nodes().is_empty(), "a permission is docked");
}

#[test]
fn a_comment_on_a_plan_goes_back_once_the_turn_it_ended_is_over() {
	let mut chat = planning();
	let key = chat.sheet();
	let comment = serde_json::from_value(
		json!({"id": "doc", "quote": "Build.", "at": 10, "note": "Run the tests too"}),
	)
	.expect("a comment");
	chat.app.overlays.action(&key, Action::Comment(comment));
	chat.press(&["enter"]);
	assert_eq!(chat.answered(90), kept_planning());
	assert_eq!(chat.prompted(1).len(), 1, "nothing goes into the turn that is ending");
	chat.answer(Some("plan it"), Ok(json!({"stopReason": "cancelled"})));
	let sent = chat.prompted(2);
	assert!(sent[1].contains("> Build.\n\nRun the tests too"), "{}", sent[1]);
	assert!(
		chat
			.wire(3)
			.iter()
			.all(|m| m["method"] != "session/set_mode"),
		"it goes on planning"
	);
}

#[test]
fn an_edited_plan_is_executed_as_it_reads_now_out_of_plan_mode() {
	let mut chat = planning();
	let key = chat.sheet();
	let edited = "## Steps\n\nBuild and test.\n".to_owned();
	chat.app.overlays.action(&key, Action::Change(edited));
	chat.click("option1");
	// The agent never takes a changed plan as an answer.
	assert_eq!(chat.answered(90), kept_planning());
	chat.answer(Some("plan it"), Ok(json!({"stopReason": "cancelled"})));
	chat.reply(|p| matches!(p, Pending::SetMode(_)), Ok(json!({})));
	let sent = chat.prompted(2);
	assert!(sent[1].contains("# Ship it\n\n## Steps\n\nBuild and test."), "{}", sent[1]);
	let wire = chat.wire(4);
	let mode = wire.iter().find(|m| m["method"] == "session/set_mode");
	assert_eq!(mode.expect("the mode")["params"]["modeId"], "auto", "as the option picked says");
}

#[test]
fn a_plan_compacted_first_runs_after_the_compaction() {
	let mut chat = planning();
	chat.click("compact");
	assert_eq!(chat.answered(90), kept_planning());
	chat.reply(|p| matches!(p, Pending::SetMode(_)), Ok(json!({})));
	chat.answer(Some("plan it"), Ok(json!({"stopReason": "cancelled"})));
	assert_eq!(chat.prompted(2)[1], "/compact");
	chat.answer(Some("/compact"), Ok(json!({"stopReason": "end_turn"})));
	assert!(chat.prompted(3)[2].contains("## Steps\n\nBuild."));
}

#[test]
fn a_reason_or_a_changed_command_rejects_and_then_says_so() {
	let options = [("allow", "Yes", "allow_once"), ("reject", "No", "reject_once")];
	let rejected = json!({"outcome": {"outcome": "selected", "optionId": "reject"}});
	let call = json!({"toolCallId": "b1", "title": "rm -rf dist", "kind": "execute",
		"rawInput": {"command": "rm -rf dist"}});
	let start = || {
		let mut chat = Chat::agy();
		chat.submit("go", Delivery::Interrupt);
		chat.asks_permission(&call, &options);
		chat
	};
	let mut chat = start();
	chat.press(&["r", "k", "e", "e", "p", "enter"]);
	assert_eq!(chat.answered(90), rejected);
	assert_eq!(chat.prompted(2)[1], "keep");

	let mut chat = start();
	// Unchanged, it is no change: nothing goes.
	chat.press(&["e", "enter"]);
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_some());
	chat.press(&["2", "enter"]);
	assert_eq!(chat.answered(90), rejected);
	assert!(chat.prompted(2)[1].contains("```sh\nrm -rf dist2\n```"));
}

/// The event `act` with `value` on the sheet on top, as Tern sends it for
/// whoever answers from outside the chat.
fn told(chat: &mut Chat, act: &str, value: Value) {
	let sheet = chat.sheet();
	let action = match act {
		"answer" => Action::Answer(serde_json::from_value(value).expect("answers")),
		_ => Action::Refuse(value.as_str().expect("a reason").to_owned()),
	};
	if let Some(effect) = chat.app.overlays.action(&sheet, action) {
		chat.app.effect(&mut chat.ui, effect);
	}
}

#[test]
fn every_question_is_told_and_answered_at_once_from_outside() {
	let ask = |chat: &mut Chat| {
		let request = serde_json::from_value(json!({
			"mode": "form", "sessionId": "s1", "message": "Claude has questions",
			"requestedSchema": {"type": "object", "properties": {
				"question_0": {"type": "string", "title": "Db", "description": "Which db?",
					"oneOf": [{"const": "pg", "title": "Postgres (Recommended)"}, {"const": "lite", "title": "SQLite"}]},
				"question_0_custom": {"type": "string", "title": "Other"},
				"question_1": {"type": "array", "title": "Tests", "description": "Which tests?",
					"items": {"type": "string", "enum": ["unit", "e2e"]}},
				"question_1_custom": {"type": "string", "title": "Other"},
			}},
		}))
		.expect("questions");
		chat
			.app
			.event(&mut chat.ui, Event::Elicitation { id: json!(91), request });
		chat.app.show_waiting();
	};
	let start = || {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.submit("go", Delivery::Interrupt);
		ask(&mut chat);
		chat
	};
	let chat = start();
	let sheet = chat.app.overlays.dialog(DIALOG_ID).expect("the questions");
	let form = &sheet.props()["request"]["form"];
	assert_eq!(form.as_array().expect("both").len(), 2);
	assert_eq!(form[0]["choices"][0]["label"], "Postgres");
	assert_eq!((&form[0]["multi"], &form[1]["multi"]), (&json!(false), &json!(true)));
	assert_eq!(form[1]["own"], true);

	let cases = [
		(
			json!([["SQLite"], ["unit", "e2e"]]),
			json!({"question_0": "lite", "question_1": ["unit", "e2e"]}),
		),
		(
			json!([["DuckDB"], ["unit", "fuzzing"]]),
			json!({"question_0_custom": "DuckDB", "question_1": ["unit"], "question_1_custom": "fuzzing"}),
		),
	];
	for (answers, content) in cases {
		let mut chat = start();
		told(&mut chat, "answer", answers);
		assert_eq!(chat.answered(91)["content"], content);
	}
	// Too few, or two where one is asked for: nothing goes.
	for answers in [json!([["SQLite"]]), json!([["SQLite", "Postgres"], []])] {
		let mut chat = start();
		told(&mut chat, "answer", answers);
		assert!(chat.app.overlays.dialog(DIALOG_ID).is_some());
	}
}

#[test]
fn a_refusal_from_outside_says_why() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	let call =
		json!({"toolCallId": "b1", "title": "rm -rf dist", "rawInput": {"command": "rm -rf dist"}});
	chat.asks_permission(&call, &[("allow", "Yes", "allow_once"), ("reject", "No", "reject_once")]);
	told(&mut chat, "refuse", json!("keep the build"));
	assert_eq!(chat.answered(90), json!({"outcome": {"outcome": "selected", "optionId": "reject"}}));
	assert_eq!(chat.prompted(2)[1], "keep the build");
}

#[test]
fn a_reason_waits_for_the_next_turn_where_a_rejection_ends_this_one() {
	let init = json!({"protocolVersion": 1, "agentInfo": {"name": "OpenCode", "version": "2.4.0"},
		"agentCapabilities": {"_meta": {"steering": {"supported": true}}}});
	let mut chat = Chat::with(init);
	chat.submit("go", Delivery::Interrupt);
	let call = json!({"toolCallId": "b1", "title": "ls", "rawInput": {"command": "ls"}});
	chat.asks_permission(&call, &[("once", "Yes", "allow_once"), ("reject", "No", "reject_once")]);
	chat.press(&["r", "n", "o", "enter"]);
	chat.answered(90);
	chat.answer(Some("go"), Ok(json!({"stopReason": "cancelled"})));
	assert_eq!(chat.prompted(2)[1], "no");
}

#[test]
fn a_message_written_in_place_of_an_answer_skips_the_question() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.asks_a_question(91);
	// One that comes from elsewhere leaves it open.
	chat.submit("from another agent", Delivery::Interrupt);
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_some());
	chat.press(&["alt+h"]);
	chat.submit("never mind", Delivery::Interrupt);
	assert_eq!(chat.answered(91), json!({"action": "decline"}));
	assert_eq!(chat.prompted(3)[2], "never mind");
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_none());
}

#[test]
fn a_question_over_the_composer_is_put_aside_by_its_own_hide_alone() {
	fn find<'a>(nodes: &'a [Node<Msg>], is: &dyn Fn(&Node<Msg>) -> bool) -> Option<&'a Node<Msg>> {
		nodes.iter().find_map(|node| {
			if is(node) {
				Some(node)
			} else {
				find(node.child_nodes(), is)
			}
		})
	}
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.asks_a_question(91);
	let dock = chat.dock();
	let said = |node: &Node<Msg>, key: &str| node.props().get(key).cloned().unwrap_or_default();
	let dialog =
		find(&dock, &|node| said(node, "role") == "omp.dock.dialog").expect("the question's dialog");
	// The view would collapse it to a bar of its own, the question still
	// holding the keys: Hide leaves the line that gives them to the composer.
	assert_eq!(said(dialog, "collapses"), false);
	let hide = find(dialog.child_nodes(), &|node| said(node, "actions")["click"] == "hide");
	assert!(hide.is_some(), "the form offers Hide");
}

#[test]
fn successive_questions_in_one_turn_return_focus_to_the_composer() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.submit("go", Delivery::Interrupt);
	for (id, key, answer) in [(91, "1", "a"), (92, "2", "b")] {
		chat.asks_a_question(id);
		chat.app.render(&mut chat.ui);
		assert_ne!(chat.ui.focus.as_deref(), Some(INPUT_ID));
		chat.press(&[key]);
		chat.click("submit");
		assert_eq!(chat.answered(id)["content"]["question_0"], answer);
		chat.app.render(&mut chat.ui);
		assert_eq!(chat.ui.focus.as_deref(), Some(INPUT_ID));
		assert!(chat.app.overlays.dialog(DIALOG_ID).is_none());
	}
	chat.press(&["x"]);
	assert_eq!(chat.app.draft.composer.text, "x");
}

#[test]
fn an_answer_stays_in_the_conversation_unless_the_agent_shows_it() {
	let recorded = |chat: &Chat| {
		let of = |item: &crate::transcript::Item| match &item.entry {
			Entry::Turn(turn) => turn
				.blocks
				.iter()
				.filter_map(|block| match block {
					Block::Tool(tool) if tool.name == "ask" => tool.raw_input.clone(),
					_ => None,
				})
				.collect(),
			_ => Vec::new(),
		};
		chat
			.app
			.transcript
			.items()
			.iter()
			.flat_map(of)
			.collect::<Vec<Value>>()
	};
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.asks_a_question(91);
	chat.press(&["2", "enter"]);
	let asked = recorded(&chat);
	assert_eq!(asked.len(), 1);
	assert_eq!(asked[0]["answers"], json!({"Which one?": "b"}));
}

/// The answer that allows a request of [`Chat::asks`].
fn allowed() -> Value {
	json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
}

/// A turn that asks leave for two commands, `draft` in the composer as the
/// first sheet comes up.
fn two_requests(draft: &str) -> Chat {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.types(draft);
	chat.asks(90, "t1", "make");
	chat.asks(91, "t2", "rm -rf dist");
	chat.app.show_waiting();
	chat
}

/// What the sheet holding up the turn asks leave for.
fn waiting(chat: &Chat) -> &str {
	chat.app.requests.blocker().expect("a request waits").1
}

/// The user clicks button `act` of the sheet in the dock this very moment.
fn tap(chat: &mut Chat, act: &str) {
	let id = format!("{DIALOG_ID}.{}.actions.{act}", chat.sheet());
	chat.act(&id, "click", Value::Null);
}

/// The keys the sheet in the dock tells: its keycaps and those in tooltips.
fn told_keys(chat: &Chat) -> Vec<String> {
	fn collect(node: &Node<Msg>, out: &mut Vec<String>) {
		let props = node.props();
		out.extend(props.get("keys").map(Value::to_string));
		let title = props.get("title").and_then(Value::as_str);
		out.extend(
			title
				.filter(|title| title.contains("  "))
				.map(str::to_owned),
		);
		for child in node.child_nodes() {
			collect(child, out);
		}
	}
	let mut keys = Vec::new();
	collect(&chat.app.overlays.dialog(DIALOG_ID).expect("a sheet"), &mut keys);
	keys
}

#[test]
fn a_key_too_many_does_not_answer_the_next_request() {
	let mut chat = two_requests("");
	chat.read();
	chat.hit("enter");
	assert_eq!(waiting(&chat), "rm -rf dist");
	// Before its sheet is drawn and right after.
	chat.hit("enter");
	chat.app.render(&mut chat.ui);
	for key in ["enter", "1", "2"] {
		chat.hit(key);
	}
	// Held down, where an older Tern passes its repeats on.
	for _ in 0..20 {
		chat.app.overlays.pass(Duration::from_millis(80));
		chat.hit("enter");
	}
	assert_eq!(waiting(&chat), "rm -rf dist");
	chat.app.overlays.pass(overlay::ARM);
	assert_eq!(waiting(&chat), "rm -rf dist", "nothing was kept for later");
	chat.hit("enter");
	assert_eq!(chat.answered(90), allowed());
	assert_eq!(chat.answered(91), allowed());
}

#[test]
fn a_click_too_many_does_not_answer_the_next_request() {
	let mut chat = two_requests("");
	chat.read();
	tap(&mut chat, "0");
	assert_eq!(waiting(&chat), "rm -rf dist");
	for _ in 0..4 {
		tap(&mut chat, "0");
		chat.app.overlays.pass(overlay::ARM / 4);
	}
	assert_eq!(waiting(&chat), "rm -rf dist");
	tap(&mut chat, "0");
	assert_eq!(chat.answered(91), allowed());
}

#[test]
fn a_request_is_turned_down_without_waiting() {
	let denied = json!({"outcome": {"outcome": "selected", "optionId": "deny"}});
	let mut chat = two_requests("");
	chat.hit("escape");
	tap(&mut chat, "deny");
	assert_eq!((chat.answered(90), chat.answered(91)), (denied.clone(), denied));
}

#[test]
fn a_request_leaves_the_keys_to_what_is_being_written() {
	let mut chat = two_requests("run");
	chat.app.render(&mut chat.ui);
	assert_eq!(chat.ui.focus.as_deref(), Some(INPUT_ID));
	assert_eq!(told_keys(&chat), Vec::<String>::new(), "they do nothing there");
	// However long it stands there.
	chat.read();
	chat.types(" 1 or 2 tests");
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["run 1 or 2 tests"]);
	chat.types("2");
	chat.hit("enter");
	assert_eq!(waiting(&chat), "make");

	// Esc hands them over.
	chat.hit("escape");
	chat.app.render(&mut chat.ui);
	assert_ne!(chat.ui.focus.as_deref(), Some(INPUT_ID));
	assert!(!told_keys(&chat).is_empty());
	chat.hit("enter");
	assert_eq!(chat.answered(90), allowed());

	// So does a click, once the sheet has been there long enough to be meant.
	let mut chat = two_requests("run");
	tap(&mut chat, "0");
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["run"]);
	assert_eq!(waiting(&chat), "make");
	chat.read();
	tap(&mut chat, "0");
	assert_eq!(chat.answered(90), allowed());
}

#[test]
fn a_question_that_came_up_over_a_draft_outlives_the_message() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.types("use tabs");
	chat.asks_a_question(91);
	chat.read();
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["use tabs"]);
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_some(), "nobody said it was seen");
	// Gone back to instead of answering it, the composer skips it.
	chat.hit("escape");
	assert!(chat.app.overlays.lend(), "a click on its folded row");
	chat.types("never mind");
	chat.hit("enter");
	assert_eq!(chat.answered(91), json!({"action": "decline"}));
}

#[test]
fn a_plan_does_not_cover_what_is_being_written() {
	let mut chat = planning_under("also");
	chat.app.render(&mut chat.ui);
	assert!(chat.app.overlays.nodes().is_empty());
	assert_eq!(chat.ui.focus.as_deref(), Some(INPUT_ID));
	chat.read();
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["also"]);
	assert_eq!(waiting(&chat), "Ship it");

	// It comes up as the user goes to it, whatever they were writing, and has
	// not been read before.
	chat.types("then");
	chat.hit("escape");
	assert_eq!(chat.app.overlays.nodes().len(), 1);
	chat.hit("enter");
	chat.app.render(&mut chat.ui);
	chat.hit("enter");
	assert_eq!(waiting(&chat), "Ship it");
	chat.press(&["enter"]);
	assert_eq!(chat.answered(90)["outcome"]["optionId"], "exit-plan-default");
	assert_eq!(chat.app.draft.composer.text, "then");
}

#[test]
fn a_paste_made_as_a_question_comes_up_goes_to_the_composer() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.asks_a_question(91);
	chat.app.render(&mut chat.ui);
	let text = Some("the log".to_owned());
	let paste = tern_sdk::Key { name: "paste".into(), text, ..Default::default() };
	chat.app.input(&mut chat.ui, tern_sdk::Input::Key(paste));
	chat.read();
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["the log"]);
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_some());
}

#[test]
fn what_is_being_composed_keeps_the_keys_before_the_draft_has_any_of_it() {
	fn asks(node: &Node<Msg>) -> bool {
		let props = node.props();
		(props.get("key") == Some(&json!("input")) && props.get("compose") == Some(&json!(true)))
			|| node.child_nodes().iter().any(asks)
	}
	let compose = |chat: &mut Chat, on: bool| {
		let input = chat.heard(json!({"ev": "compose", "id": INPUT_ID, "on": on}));
		chat.app.input(&mut chat.ui, input);
	};
	let start = || {
		let mut chat = Chat::agy();
		chat.submit("go", Delivery::Interrupt);
		compose(&mut chat, true);
		chat
	};
	let mut chat = start();
	assert!(chat.dock().iter().any(asks), "or Tern tells nothing of it");
	chat.asks_a_question(91);
	chat.app.render(&mut chat.ui);
	assert_eq!(chat.ui.focus.as_deref(), Some(INPUT_ID), "it stays where it is drawn");
	chat.types("你好");
	compose(&mut chat, false);
	chat.read();
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["你好"]);
	assert!(chat.app.overlays.dialog(DIALOG_ID).is_some());

	// Given up, there is nothing to keep them for.
	let mut chat = start();
	compose(&mut chat, false);
	chat.asks_a_question(91);
	chat.press(&["2", "enter"]);
	assert_eq!(chat.answered(91)["content"]["question_0"], "b");
}

/// A chat whose user searches its earlier prompts for `query` as a request
/// comes up.
fn searching(query: &str) -> Chat {
	let mut chat = Chat::agy();
	chat.types("first");
	chat.hit("enter");
	chat.hit("ctrl+r");
	chat.types(query);
	chat.asks(90, "t1", "make");
	chat.app.show_waiting();
	chat
}

#[test]
fn a_picker_the_user_opened_loses_no_key_to_a_request() {
	let mut chat = searching("fi");
	chat.types("rst");
	chat.hit("enter");
	assert_eq!(chat.app.draft.composer.text, "first");
	// What was picked is still to be sent, so the request leaves that the keys.
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["first"]);
	assert_eq!(waiting(&chat), "make");

	// A key too many for the picker does not answer what was under it.
	let mut chat = searching("");
	chat.read();
	chat.hit("escape");
	chat.hit("enter");
	assert_eq!(waiting(&chat), "make");
	chat.press(&["enter"]);
	assert_eq!(chat.answered(90), allowed());
}

/// `event` as Tern sends it for a "needs you" card, a notification or another
/// agent (`tern::attention::Prompt::events`).
fn from_outside(chat: &mut Chat, mut event: Value) {
	event["elsewhere"] = json!(true);
	chat.event(event);
}

#[test]
fn an_answer_from_outside_the_chat_counts_at_once() {
	for draft in ["", "also"] {
		let mut chat = two_requests(draft);
		let id = format!("{DIALOG_ID}.{}.actions.0", chat.sheet());
		from_outside(&mut chat, json!({"ev": "action", "id": id, "act": "click"}));
		assert_eq!(chat.answered(90), allowed());
		assert_eq!(chat.app.draft.composer.text, draft);

		let mut chat = Chat::agy();
		chat.submit("go", Delivery::Interrupt);
		chat.types(draft);
		chat.asks_a_question(91);
		let sheet = format!("{DIALOG_ID}.{}", chat.sheet());
		let list = format!("{sheet}.body.f0.options");
		let row = format!("{list}.1");
		from_outside(&mut chat, json!({"ev": "select", "id": list, "item": row}));
		// The composer has the keys as long as the question is open.
		chat.types("x");
		assert_eq!(chat.app.draft.composer.text.ends_with('x'), !draft.is_empty());
		let submit = format!("{sheet}.actions.submit");
		from_outside(&mut chat, json!({"ev": "action", "id": submit, "act": "click"}));
		assert_eq!(chat.answered(91)["content"]["question_0"], "b");

		let mut chat = planning_under(draft);
		let id = if draft.is_empty() {
			format!("layer.{}.page.dock.decide.approve", chat.sheet())
		} else {
			format!("{DIALOG_ID}.{}.approve", chat.sheet())
		};
		from_outside(&mut chat, json!({"ev": "action", "id": id, "act": "click"}));
		assert_eq!(chat.answered(90)["outcome"]["optionId"], "exit-plan-default");
	}
}

#[test]
fn an_answer_from_outside_that_does_not_fit_leaves_the_draft_its_keys() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.types("use");
	chat.asks_a_question(91);
	told(&mut chat, "answer", json!([["a"], ["b"]]));
	chat.types(" tabs");
	assert_eq!(chat.app.draft.composer.text, "use tabs");
}

#[test]
fn leaving_vims_insert_mode_is_not_going_to_the_sheet() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.app.draft.composer.set_vim(true);
	chat.types("also");
	chat.asks(90, "t1", "make");
	chat.app.show_waiting();
	chat.read();
	chat.hit("escape");
	chat.hit("enter");
	assert_eq!(texts(&chat.app.prompts.queue), ["also"]);
	assert_eq!(waiting(&chat), "make");
}

#[test]
fn a_completion_list_stays_open_as_a_request_comes_up() {
	let mut chat = Chat::agy();
	chat.submit("go", Delivery::Interrupt);
	chat.types("/exp");
	chat.app.render(&mut chat.ui);
	chat.asks(90, "t1", "make");
	chat.app.show_waiting();
	chat.app.render(&mut chat.ui);
	chat.hit("tab");
	assert_eq!(chat.app.draft.composer.text.trim(), "/export");
	assert_eq!(waiting(&chat), "make");
}

/// Time spent answering a question belongs to the turn, but not to either
/// wait for the model.
#[test]
fn a_question_ends_the_count_of_the_models_silence() {
	let mut chat = Chat::agy();
	let tape = chat.taped();
	chat.submit("go", Delivery::Interrupt);
	let call = json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "make",
		"kind": "execute", "status": "in_progress"});
	chat.update_in("s1", call);
	let done =
		json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"});
	let earlier = crate::transcript::now_ms() - 60_000;
	chat.app.transcript.apply(
		serde_json::from_value(done).expect("a command result"),
		earlier,
		&mut |_, _| None,
	);
	chat.app.render(&mut chat.ui);
	let wait = "dock.hud.working.wait";
	assert!(timer_age(&tape.ops(), wait).is_some_and(|age| age >= 60_000));

	chat.asks_a_question(91);
	chat.app.render(&mut chat.ui);
	let ops = tape.ops();
	assert!(ops.contains(&json!(["del", wait])), "the question replaces the model wait");
	assert_eq!(timer_age(&ops, wait), None);

	chat.press(&["1"]);
	chat.click("submit");
	chat.app.render(&mut chat.ui);
	let ops = tape.ops();
	assert!(timer_age(&ops, wait).is_some_and(|age| age < 60_000), "a fresh wait");
	assert_eq!(timer_age(&ops, "dock.hud.working.elapsed"), None, "same turn");

	// Withdrawing a blocking request also starts the model's wait fresh.
	chat.app.transcript.unblocked(earlier);
	chat.app.render(&mut chat.ui);
	assert!(timer_age(&tape.ops(), wait).is_some_and(|age| age >= 60_000));
	chat.asks_a_question(92);
	chat.app.render(&mut chat.ui);
	let _ = tape.ops();
	chat
		.app
		.event(&mut chat.ui, Event::CancelRequest { id: json!(92) });
	chat.app.render(&mut chat.ui);
	let ops = tape.ops();
	assert!(timer_age(&ops, wait).is_some_and(|age| age < 60_000), "fresh after cancel");
	assert_eq!(timer_age(&ops, "dock.hud.working.elapsed"), None, "same turn");
}
