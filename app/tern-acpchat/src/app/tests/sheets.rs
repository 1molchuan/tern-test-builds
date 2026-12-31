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

	/// Presses `keys` one after another.
	pub(super) fn press(&mut self, keys: &[&str]) {
		for key in keys {
			self.app.key(&mut self.ui, &chord(key));
		}
	}

	/// The answer sent to request `id`, once it went out.
	fn answered(&self, id: u64) -> Value {
		let of = |m: &&Value| m["id"] == id && m.get("method").is_none();
		let sent = self.wire_until(|sent| sent.iter().any(|m| of(&m)));
		sent.iter().find(of).expect("the answer")["result"].clone()
	}

	/// Clicks `act` on the sheet on top.
	fn click(&mut self, act: &str) {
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
