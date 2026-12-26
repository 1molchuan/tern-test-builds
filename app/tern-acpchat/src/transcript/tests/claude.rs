//! Claude's own messages beside its usual updates, replayed from a recorded
//! session (`claude.jsonl`, trimmed): a prompt, to-dos, a background command, a
//! subagent and a compaction.

use std::ops::Range;

use stencil_acp::ext::claude::{SDK_MESSAGE, SdkMessage};

use super::*;
use crate::model::{PlanBody, PlanDoc};

/// The recorded session's id.
const SESSION: &str = "228350db";

/// The order the raw messages come in, against the usual updates of the same
/// part of the session.
#[derive(Clone, Copy, Debug)]
enum Raw {
	/// As recorded.
	Recorded,
	/// All before.
	First,
	/// All after.
	Last,
}

const ORDERS: [Raw; 3] = [Raw::Recorded, Raw::First, Raw::Last];

/// Folds in the notifications on `lines` of the recording at `now`.
fn play(t: &mut Transcript, lines: Range<usize>, raw: Raw, now: u64) {
	let is_raw = |message: &Value| message["method"] == SDK_MESSAGE;
	let mut messages: Vec<Value> = include_str!("claude.jsonl")
		.lines()
		.skip(lines.start)
		.take(lines.len())
		.map(|line| serde_json::from_str(line).expect("a notification"))
		.collect();
	match raw {
		Raw::Recorded => {},
		Raw::First => messages.sort_by_key(|message| !is_raw(message)),
		Raw::Last => messages.sort_by_key(is_raw),
	}
	for message in messages {
		let params = &message["params"];
		if is_raw(&message) {
			let (session, message) = SdkMessage::parse(params).expect("a message Tern reads");
			assert_eq!(session, SESSION);
			t.claude(message, now);
		} else {
			apply(t, params["update"].clone(), now);
		}
	}
}

/// Where the parts of the recording are.
const PROMPT: Range<usize> = 0..1;
const TODOS: Range<usize> = 1..4;
const COMMAND: Range<usize> = 4..9;
const SUBAGENT: Range<usize> = 9..13;
const COMMAND_END: Range<usize> = 13..15;
const COMPACTION: Range<usize> = 15..20;
const FAILING: Range<usize> = 20..24;
const FAILING_END: Range<usize> = 24..26;
const STOPPED: Range<usize> = 26..30;
const STOPPED_END: Range<usize> = 30..32;
const RETRIES: [Range<usize>; 2] = [32..33, 33..34];
const ANSWER: Range<usize> = 34..35;

fn end(t: &mut Transcript, now: u64) {
	t.end_turn(End::Response(json!({"stopReason": "end_turn"})), now);
}

#[test]
fn a_background_commands_real_end_reaches_its_card_after_the_turn() {
	for raw in ORDERS {
		let mut t = Transcript::new();
		t.submit("Make the to-dos", 0, 1_000);
		play(&mut t, COMMAND, raw, 2_000);
		end(&mut t, 3_000);
		assert_eq!(t.jobs().count(), 1, "{raw:?}");

		play(&mut t, COMMAND_END, raw, 11_000);
		assert_eq!(t.jobs().count(), 0, "{raw:?}");
		let tool = t.tool("toolu_01CUdaceRcobpmLdhawwK8BC").expect("the call");
		let term = tool.term.as_ref().expect("its terminal");
		assert_eq!((term.ended, term.exit, term.took), (true, Some(0), Some(8_050)), "{raw:?}");
		assert_eq!(
			term.summary.as_deref(),
			Some("Background command \"Echo x, wait 8 seconds, echo y\" completed (exit code 0)"),
		);
		assert_eq!(term.output, "Command running in background with ID: bm61d2s2k.");
	}
}

#[test]
fn a_subagents_usage_goes_on_its_card_and_into_no_total() {
	for raw in ORDERS {
		let mut t = Transcript::new();
		t.submit("Make the to-dos", 0, 1_000);
		apply(
			&mut t,
			json!({"sessionUpdate": "usage_update", "used": 24_951, "size": 800_000}),
			1_500,
		);
		play(&mut t, SUBAGENT, raw, 2_000);
		let answer = json!({"stopReason": "end_turn", "usage": {
			"inputTokens": 10, "outputTokens": 774, "cachedReadTokens": 104_929,
			"cachedWriteTokens": 11_732, "totalTokens": 117_445,
		}});
		t.end_turn(End::Response(answer), 3_000);
		let spent = t.observed().next().expect("the subagent").spent();
		assert_eq!(
			(spent.tokens, spent.tools, spent.took),
			(Some(11_326), Some(1), Some(2_726)),
			"{raw:?}"
		);
		assert_eq!(turn(&t, 1).usage.map(|u| u.total), Some(117_445));
		assert_eq!(t.session.usage.as_ref().map(|u| u.used), Some(24_951));
	}
}

#[test]
fn a_background_command_that_failed_or_was_stopped_did_not_finish() {
	let how = |t: &Transcript| {
		let receipts = t.items().iter().filter_map(|item| match &item.entry {
			Entry::Receipt(receipt) => Some((receipt.ended, receipt.took)),
			_ => None,
		});
		receipts.collect::<Vec<_>>()
	};
	for raw in ORDERS {
		let mut t = Transcript::new();
		t.submit("Run both", 0, 1_000);
		play(&mut t, FAILING, raw, 2_000);
		play(&mut t, STOPPED, raw, 2_000);
		end(&mut t, 3_000);
		play(&mut t, STOPPED_END, raw, 4_000);
		play(&mut t, FAILING_END, raw, 5_000);
		let expected = [(ToolStatus::Cancelled, 1_991), (ToolStatus::Error, 3_160)];
		assert_eq!(how(&t), expected, "{raw:?}");
		let code = |id: &str| t.tool(id).and_then(|tool| tool.term.as_ref()?.exit);
		assert_eq!(code("toolu_01RL4Rk7cqKpz5Tf21eQC4Rr"), Some(3));
		assert_eq!(code("toolu_01Ah9ewZF8boxix6LHWLhTYu"), None);
	}
}

#[test]
fn a_failed_request_counts_down_until_the_answer_comes() {
	let mut t = Transcript::new();
	t.submit("say ok", 0, 1_000);
	play(&mut t, RETRIES[0].clone(), Raw::Recorded, 2_000);
	play(&mut t, RETRIES[1].clone(), Raw::Recorded, 3_000);
	let next = t.retrying().expect("it waits");
	assert_eq!((next.attempt, next.of, next.until), (Some(2), Some(10), Some(4_055)));
	assert_eq!(next.reason, "HTTP 529 (overloaded)");
	play(&mut t, ANSWER, Raw::Recorded, 5_000);
	assert!(t.retrying().is_none());
	assert!(matches!(turn(&t, 1).blocks.as_slice(),
		[Block::Retry(retry), Block::Text(..)] if retry.over && retry.tries.len() == 2));
}

/// Each entry of Claude's to-do plan and what it waits for.
fn todos(t: &Transcript) -> Vec<(String, Vec<String>)> {
	let entries = turn(t, 1).blocks.iter().find_map(|block| match block {
		Block::PlanDoc(PlanDoc { body: PlanBody::Items(entries), .. }) => Some(entries),
		_ => None,
	});
	let blockers = |entry: &acp::PlanEntry| {
		let meta = entry.meta.as_ref().and_then(|m| m.get(ext::BLOCKED_BY));
		meta.map_or_default(|m| serde_json::from_value(m.clone()).expect("texts"))
	};
	entries
		.expect("the plan")
		.iter()
		.map(|entry| (entry.content.clone(), blockers(entry)))
		.collect()
}

#[test]
fn a_to_do_names_the_unfinished_ones_it_waits_for() {
	let row = |text: &str, waits: &[&str]| {
		(text.to_owned(), waits.iter().map(|&w| w.to_owned()).collect::<Vec<_>>())
	};
	let plan = |entries: &[(&str, &str)]| {
		let entries: Vec<Value> = entries
			.iter()
			.map(
				|(content, status)| json!({"content": content, "status": status, "priority": "medium"}),
			)
			.collect();
		json!({"sessionUpdate": "plan_update",
			"plan": {"type": "items", "planId": "plan", "entries": entries}})
	};
	for raw in ORDERS {
		let mut t = Transcript::new();
		t.submit("Make the to-dos", 0, 1_000);
		play(&mut t, TODOS, raw, 2_000);
		assert_eq!(todos(&t), [row("A", &[]), row("B", &["A"])], "{raw:?}");

		// Under way, a to-do shows what is being done.
		apply(&mut t, plan(&[("Doing A", "in_progress"), ("B", "pending")]), 3_000);
		assert_eq!(todos(&t), [row("Doing A", &[]), row("B", &["Doing A"])]);
		apply(&mut t, plan(&[("A", "completed"), ("B", "pending")]), 4_000);
		assert_eq!(todos(&t), [row("A", &[]), row("B", &[])]);

		// The dependency was taken back.
		play(&mut t, TODOS, raw, 5_000);
		let params = json!({"sessionId": SESSION, "message": {"type": "user", "tool_use_result": {
			"tasks": [{"id": "1", "subject": "A"}, {"id": "2", "subject": "B", "blockedBy": []}],
		}}});
		t.claude(SdkMessage::parse(&params).expect("the to-dos").1, 9_000);
		assert_eq!(todos(&t), [row("A", &[]), row("B", &[])]);
	}
}

#[test]
fn a_compaction_tells_its_own_counts_and_no_other_ones() {
	let counts = |t: &Transcript| -> Vec<(Option<u64>, Option<u64>)> {
		t.items()
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::Turn(turn) => Some(&turn.blocks),
				_ => None,
			})
			.flatten()
			.filter_map(|block| match block {
				Block::Compaction(c) => Some((c.before, c.after)),
				_ => None,
			})
			.collect()
	};
	for raw in ORDERS {
		let mut t = Transcript::new();
		// One from before the session was opened, which no count is told for.
		apply(
			&mut t,
			json!({"sessionUpdate": "compaction_update", "compactionId": "old", "status": "completed"}),
			500,
		);
		t.submit("/compact", 0, 1_000);
		play(&mut t, COMPACTION, raw, 2_000);
		end(&mut t, 3_000);
		assert_eq!(counts(&t), [(None, None), (Some(25_891), Some(3_615))], "{raw:?}");
		assert_eq!(t.session.usage.as_ref().map(|u| u.used), Some(3_615));
	}
}

#[test]
fn a_live_prompt_and_its_steer_get_the_ids_they_are_replayed_under() {
	let taken = |t: &mut Transcript, id: &str, text: &str| {
		let params = json!({"sessionId": SESSION, "message": {
			"type": "user", "uuid": id, "isReplay": true, "origin": {"kind": "human"},
			"parent_tool_use_id": null,
			"message": {"role": "user", "content": [{"type": "text", "text": text}]},
		}});
		t.claude(SdkMessage::parse(&params).expect("a prompt").1, 9_000);
	};
	let ids = |t: &Transcript| -> Vec<Option<String>> {
		t.items()
			.iter()
			.filter_map(|item| match &item.entry {
				Entry::User(user) => Some(user.message.clone()),
				_ => None,
			})
			.collect()
	};
	let mut t = Transcript::new();
	t.submit("Make the to-dos", 0, 1_000);
	play(&mut t, PROMPT, Raw::Recorded, 1_100);
	let first = Some("0d3dde2f-cc5d-4dee-98b4-14e75fe9f544".to_owned());
	assert_eq!(ids(&t), std::slice::from_ref(&first));

	// A steer Claude takes in before its request is answered, then one after.
	apply(&mut t, said("On it."), 1_200);
	taken(&mut t, "two", "also C");
	t.steer_user(User::new("also C".into(), 0, 1_300));
	apply(&mut t, said("C too."), 1_400);
	t.steer_user(User::new("and D".into(), 0, 1_500));
	taken(&mut t, "three", "and D");
	let named = [first, Some("two".into()), Some("three".into())];
	assert_eq!(ids(&t), named);

	// What someone wrote elsewhere, or a command Claude tells no id for, takes
	// none of another's.
	end(&mut t, 2_000);
	t.submit("/review", 0, 3_000);
	taken(&mut t, "elsewhere", "from the phone");
	assert_eq!(ids(&t)[3], None);
	t.submit("last", 0, 4_000);
	taken(&mut t, "four", "last");
	assert_eq!(ids(&t)[3..], [None, Some("four".into())]);
}
