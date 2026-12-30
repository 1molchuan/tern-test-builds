//! What the chat asks of the agent of its own accord: the interview of a
//! guided goal and the goal it starts, precise mode's look at a reply and
//! the turn it goes on with.

use super::*;
use crate::app::{errand::What, precise::MAX};

fn ended() -> Value {
	json!({"stopReason": "end_turn"})
}

/// The user runs or sends `text`.
fn run(chat: &mut Chat, text: &str) {
	chat.app.draft.composer.set(text, None);
	chat
		.app
		.input(&mut chat.ui, tern_sdk::Input::Key(chord("enter")));
}

/// The agent offers its own commands `names`.
fn offers(chat: &mut Chat, names: &[&str]) {
	let commands: Vec<Value> = names
		.iter()
		.map(|name| json!({"name": name, "description": name}))
		.collect();
	let update =
		json!({"sessionUpdate": "available_commands_update", "availableCommands": commands});
	chat.update_in("s1", update);
}

/// The text blocks of each prompt sent to `session`, once `count` went out.
fn prompts(chat: &Chat, session: &str, count: usize) -> Vec<Vec<String>> {
	let of = |sent: &[Value]| -> Vec<Vec<String>> {
		sent
			.iter()
			.filter(|m| m["method"] == "session/prompt" && m["params"]["sessionId"] == session)
			.map(|m| {
				let blocks = m["params"]["prompt"].as_array().expect("blocks");
				let text = |block: &Value| block["text"].as_str().expect("a text").to_owned();
				blocks.iter().map(text).collect()
			})
			.collect()
	};
	of(&chat.wire_until(|sent| of(sent).len() >= count))
}

/// What the turns the chat asked for itself are labelled.
fn labels(chat: &Chat) -> Vec<&str> {
	let items = chat.app.transcript.items().iter();
	items
		.filter_map(|item| match &item.entry {
			Entry::Turn(turn) if turn.own => turn.source.as_deref(),
			_ => None,
		})
		.collect()
}

/// The agent answers the turn's prompt, sent as `text` (`None`: one of the
/// chat's own), saying `reply`.
fn replies(chat: &mut Chat, text: Option<&str>, reply: &str) {
	chat.stream(reply);
	chat.answer(text, Ok(ended()));
}

/// The agent uses a tool, the call `call`, in a turn the chat asked for
/// itself, and ends it saying `reply`.
fn works(chat: &mut Chat, call: &str, reply: &str) {
	let done = json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": call, "status": "completed"});
	chat.update_in("s1", done);
	replies(chat, None, reply);
}

/// The final objective of an interview.
const FINAL: &str = "# Goal\n\n## Objective\nMake hello.txt.\n\n## Success criteria\n- it holds \
                     `hi`\n\n## Verification\n`grep -qx hi hello.txt`\n\n## Boundaries\nOnly \
                     hello.txt.\n\n## Stop conditions\nAfter 2 tries.";

#[test]
fn a_guided_goal_is_an_interview_the_model_alone_is_told_of_and_then_the_agents_goal() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	// An agent with no goal mode has nothing to guide to.
	run(&mut chat, "/guided-goal a text file");
	assert!(chat.app.prompts.turn.is_none() && chat.cards() == 0);

	offers(&mut chat, &["goal"]);
	run(&mut chat, "/guided-goal a text file");
	let asked = &prompts(&chat, "s1", 1)[0];
	let [note, idea] = &asked[..] else {
		panic!("a note and the idea: {asked:?}");
	};
	assert!(note.starts_with("[Tern] The user asks for a guided goal"), "{note}");
	assert!(note.contains("their rough idea") && note.contains("`# Goal`"));
	assert_eq!(idea, "a text file");
	assert_eq!(chat.cards(), 1, "the idea is the user's");
	// A question, an answer, a draft to confirm: no goal yet.
	replies(&mut chat, Some("a text file"), "What should it hold?");
	run(&mut chat, "the line hi");
	let draft = FINAL.trim_start_matches("# Goal\n\n");
	replies(&mut chat, Some("the line hi"), &format!("Is this it?\n\n{draft}"));
	assert_eq!(prompts(&chat, "s1", 2)[1], ["the line hi"], "the interview is told once");
	assert!(chat.app.prompts.turn.is_none());
	// The final objective starts the agent's own goal mode, in a turn that is
	// no card of the user's.
	run(&mut chat, "yes");
	replies(&mut chat, Some("yes"), FINAL);
	let goal = &prompts(&chat, "s1", 4)[3];
	assert_eq!(goal.len(), 1);
	assert!(goal[0].starts_with("/goal ## Objective\nMake hello.txt."), "{}", goal[0]);
	assert!(goal[0].ends_with("After 2 tries."));
	assert_eq!(chat.cards(), 3);
	assert_eq!(labels(&chat), [stencil_i18n::tr!("transcript.goal")]);
	// The interview is over: the same words later start nothing.
	replies(&mut chat, None, "Goal set.");
	run(&mut chat, "show it again");
	replies(&mut chat, Some("show it again"), FINAL);
	assert!(chat.app.prompts.turn.is_none());
}

#[test]
fn a_guided_goal_with_no_idea_stated_starts_with_a_turn_of_the_chats_own() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	offers(&mut chat, &["goal"]);
	run(&mut chat, "/guided-goal");
	let asked = &prompts(&chat, "s1", 1)[0];
	assert_eq!(asked.len(), 1, "{asked:?}");
	assert!(asked[0].contains("stated no objective"));
	assert_eq!(chat.cards(), 0);
	assert_eq!(labels(&chat), [stencil_i18n::tr!("app_goals.guided")]);
	replies(&mut chat, None, "What do you want to achieve?");
	// The user's answer goes on with the interview, untold of it again.
	run(&mut chat, "a text file");
	assert_eq!(prompts(&chat, "s1", 2)[1], ["a text file"]);
}

/// A model's answer about a turn that left work undone, to go on with
/// `followup`.
fn undone(followup: &str) -> String {
	format!(
		"corner_cut: yes\nanomaly: no\nreadonly_or_closing: no\nfollowup: {followup}\ncloses_gap: \
		 yes\noptional_or_unrelated: no\nhas_side_effect: no\ninvents_user_report: \
		 no\nmakes_user_decision: no\noverrides_user: no\nchanges_user_resources: \
		 no\nauthorizes_vcs_write: no\n"
	)
}

const fn looking(p: &Pending) -> bool {
	matches!(p, Pending::ErrandNew(What::Precise))
}

/// The session precise mode looks in opens as `t` and says `answer`.
fn looked(chat: &mut Chat, t: &str, answer: &str) {
	chat.reply(looking, Ok(json!({"sessionId": t})));
	chat.stream_in(t, answer);
	chat.reply(|p| matches!(p, Pending::ErrandPrompt(What::Precise)), Ok(ended()));
}

/// A chat in precise mode whose user asked to fix a crash and whose agent
/// stopped to ask.
fn precise() -> Chat {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	run(&mut chat, "/precise");
	assert!(chat.app.precise.on());
	run(&mut chat, "fix the crash");
	replies(&mut chat, Some("fix the crash"), "I found the cause. Want me to apply the fix?");
	chat
}

#[test]
fn precise_mode_has_the_agent_go_on_with_what_a_reply_left_undone() {
	let mut chat = precise();
	looked(&mut chat, "j1", &undone("Apply the fix."));
	// The model was shown the turn, in a session of its own.
	let question = &prompts(&chat, "j1", 1)[0][0];
	assert!(question.contains("<user_request>\nfix the crash\n</user_request>"), "{question}");
	assert!(question.contains("Want me to apply the fix?"));
	assert!(chat.app.is_side(&acp::SessionId::new("j1")));
	// The agent is told what it left, for it alone, in a turn of the chat's.
	let told = &prompts(&chat, "s1", 2)[1];
	assert_eq!(told.len(), 1, "{told:?}");
	assert!(told[0].starts_with("[Tern] Precise mode"), "{}", told[0]);
	assert!(told[0].contains("\n> Apply the fix.\n") && told[0].ends_with("Correction 1/3"));
	assert_eq!(chat.cards(), 1);
	assert!(labels(&chat)[0].ends_with("1/3: Apply the fix."), "{:?}", labels(&chat));
	assert!(!chat.says("corner_cut"), "the look is no part of the conversation");

	// The turns it worked in are looked at too, and saying again what was
	// said for this prompt ends it.
	works(&mut chat, "edit", "Applied it, but I did not run the tests.");
	looked(&mut chat, "j2", &undone("Run the tests."));
	works(&mut chat, "test", "One fails, as before.");
	looked(&mut chat, "j3", &undone("APPLY the fix."));
	assert!(chat.app.prompts.turn.is_none());
	assert_eq!(prompts(&chat, "s1", 3).len(), 3);
}

#[test]
fn precise_mode_leaves_an_agent_alone_that_waits_for_the_user() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	run(&mut chat, "/precise");
	run(&mut chat, "ask me before any edit");
	replies(&mut chat, Some("ask me before any edit"), "OK.");
	looked(&mut chat, "j0", &undone("none").replace("corner_cut: yes", "corner_cut: no"));
	run(&mut chat, "fix the crash");
	replies(&mut chat, Some("fix the crash"), "I would guard the index. Proceed?");
	// The model that looks reads what the user said before, and its word that
	// going on would be against it leaves the turn ended.
	let against = undone("Apply the fix.").replace("overrides_user: no", "overrides_user: yes");
	looked(&mut chat, "j1", &against);
	let question = &prompts(&chat, "j1", 1)[0][0];
	let earlier = "<earlier_user_requests>\n- ask me before any edit\n</earlier_user_requests>";
	assert!(question.contains(earlier), "{question}");
	assert!(question.contains("<user_request>\nfix the crash\n</user_request>"));
	assert!(chat.app.prompts.turn.is_none());

	// A model that misses it has the agent told once. The agent answers
	// without working: it waits for the user, and isn't told again.
	run(&mut chat, "and the other crash");
	replies(&mut chat, Some("and the other crash"), "I would guard that too. Proceed?");
	looked(&mut chat, "j2", &undone("Apply the fix."));
	assert_eq!(prompts(&chat, "s1", 4).len(), 4);
	replies(&mut chat, None, "You asked to approve edits yourself. Proceed?");
	assert!(!chat.app.requests.in_flight(looking));
	assert!(chat.app.prompts.turn.is_none());
}

#[test]
fn precise_mode_goes_on_a_few_times_at_most_and_starts_over_with_the_user() {
	let mut chat = precise();
	for attempt in 1..=MAX {
		looked(&mut chat, &format!("j{attempt}"), &undone(&format!("Do part {attempt}.")));
		let told = prompts(&chat, "s1", usize::from(attempt) + 1);
		assert!(told[usize::from(attempt)][0].ends_with(&format!("Correction {attempt}/{MAX}")));
		works(&mut chat, &format!("call{attempt}"), "Did that, more is left.");
	}
	assert!(!chat.app.requests.in_flight(looking), "often enough");
	// What the user says next is theirs to have looked at again.
	run(&mut chat, "now the docs");
	replies(&mut chat, Some("now the docs"), "I only read them.");
	assert!(chat.app.requests.in_flight(looking));
}

#[test]
fn precise_mode_leaves_a_turn_ended_without_a_clear_answer_and_gives_way_to_the_user() {
	// Nothing left undone, a follow-up that isn't the chat's to send, or an
	// answer that can't be read.
	let done = undone("none").replace("corner_cut: yes", "corner_cut: no");
	let push = undone("Commit and push it.").replace("has_side_effect: no", "has_side_effect: yes");
	for answer in [done.as_str(), push.as_str(), "I can't tell."] {
		let mut chat = precise();
		looked(&mut chat, "j1", answer);
		assert!(chat.app.prompts.turn.is_none(), "{answer}");
		assert_eq!(prompts(&chat, "s1", 1).len(), 1, "{answer}");
	}

	// The user writes while the look is out: theirs goes, and the look's
	// answer about the turn before says nothing any more.
	let mut chat = precise();
	run(&mut chat, "never mind, just explain it");
	chat.reply(looking, Ok(json!({"sessionId": "j1"})));
	assert!(prompts(&chat, "j1", 0).is_empty(), "nothing is asked in a session given up");
	replies(&mut chat, Some("never mind, just explain it"), "It indexes an empty list.");
	assert!(chat.app.requests.in_flight(looking), "the new turn is looked at");

	// Off, nothing is looked at.
	let mut chat = precise();
	chat.reply(looking, Ok(json!({"sessionId": "j1"})));
	run(&mut chat, "/precise off");
	assert!(!chat.app.precise.on());
	run(&mut chat, "and the tests");
	replies(&mut chat, Some("and the tests"), "Want me to run them?");
	assert!(!chat.app.requests.in_flight(looking));
}

/// A model option offering three models, the session on `big`.
fn three_models() -> Value {
	json!([{
		"id": "model", "name": "Model", "category": "model", "type": "select",
		"currentValue": "big", "options": [
			{"value": "big", "name": "Big"}, {"value": "bigger", "name": "Bigger"},
			{"value": "big-mini", "name": "Big mini"}],
	}])
}

#[test]
fn precise_mode_looks_with_the_model_the_user_picked_for_the_agent() {
	let picked = |command: &str| {
		let mut chat = Chat::with(json!({"protocolVersion": 1}));
		chat.app.transcript.session.config = serde_json::from_value(three_models()).expect("options");
		run(&mut chat, command);
		run(&mut chat, "/precise on");
		run(&mut chat, "fix the crash");
		replies(&mut chat, Some("fix the crash"), "Want me to apply the fix?");
		chat.reply(looking, Ok(json!({"sessionId": "j1", "configOptions": three_models()})));
		let is_set = |m: &Value| m["method"] == "session/set_config_option";
		let sent = chat.wire_until(|sent| sent.iter().any(is_set));
		let set = sent.iter().find(|m| is_set(m)).expect("the model is set");
		assert_eq!(set["params"]["sessionId"], "j1");
		(set["params"]["value"].clone(), chat)
	};
	// By name, whatever it costs; else the cheapest the agent offers.
	let (model, chat) = picked("/precise model bigger");
	assert_eq!(model, "bigger");
	assert_eq!(picked("/precise model auto").0, "big-mini");
	// The pick is the agent's, for the chats opened after.
	let state = &chat.app.launch.state_dir;
	let again = crate::app::precise::Precise::open(state, &chat.app.launch.agent.id);
	let judge = again.model().expect("kept");
	assert_eq!((judge.id.as_str(), judge.name.as_str()), ("bigger", "Bigger"));
	assert!(!again.on(), "each chat turns it on itself");
}

#[test]
fn the_model_picked_is_asked_under_whatever_id_the_session_asked_in_lists_it() {
	// Picked where the agent lists it as `mini`; the session to ask in lists
	// the same model as `big-mini`.
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let listed = json!([{
		"id": "model", "name": "Model", "category": "model", "type": "select",
		"currentValue": "big",
		"options": [{"value": "big", "name": "Big"}, {"value": "mini", "name": "Big mini"}],
	}]);
	chat.app.transcript.session.config = serde_json::from_value(listed).expect("options");
	run(&mut chat, "/precise model mini");
	run(&mut chat, "/precise on");
	run(&mut chat, "fix the crash");
	replies(&mut chat, Some("fix the crash"), "Want me to apply the fix?");
	let offered = json!([{
		"id": "model", "name": "Model", "category": "model", "type": "select",
		"currentValue": "big", "options": [
			{"value": "big", "name": "Big"}, {"value": "tiny-nano", "name": "Tiny"},
			{"value": "big-mini", "name": "Big mini"}],
	}]);
	chat.reply(looking, Ok(json!({"sessionId": "j1", "configOptions": offered})));
	let is_set = |m: &Value| m["method"] == "session/set_config_option";
	let sent = chat.wire_until(|sent| sent.iter().any(is_set));
	let set = sent.iter().find(|m| is_set(m)).expect("the model is set");
	assert_eq!(set["params"]["value"], "big-mini", "not the cheapest, `tiny-nano`");
}

#[test]
fn git_opens_terns_view_on_a_folder_of_a_repository_and_nothing_elsewhere() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let (asked, opened) = flume::unbounded();
	chat.app.launch.open_git = Some(std::sync::Arc::new(move |dir: &Path| {
		asked.send(dir.to_owned()).expect("the test listens");
		Ok(())
	}));
	// The chat's folder is in no repository: nothing is asked of the window.
	run(&mut chat, "/git");
	run(&mut chat, "/git no-such-folder");
	// A folder of a repository, named from the chat's own.
	let repo = chat.app.launch.cwd.join("repo");
	std::fs::create_dir_all(repo.join(".git")).expect("a repository");
	std::fs::create_dir_all(repo.join("src/deep")).expect("a folder in it");
	run(&mut chat, "/git repo/src/deep");
	let dir = opened
		.recv_timeout(Duration::from_secs(30))
		.expect("the view is asked for");
	assert!(dir.ends_with("repo/src/deep"), "{}", dir.display());
	assert!(opened.try_recv().is_err(), "asked once, for that folder alone");
	assert!(chat.app.prompts.turn.is_none(), "none of it went to the agent");
}
