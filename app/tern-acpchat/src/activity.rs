//! What the agent is doing, in a few words: the working row's label and the
//! program status's message, read off the live turn.

use std::path::Path;

use stencil_acp::ext::CodexWait;

use crate::{
	model::{Block, Entry, Tool, Turn},
	transcript::Transcript,
};

/// The most bytes of a command, a pattern or a title that a line names.
const TARGET_MAX: usize = 80;
/// The most bytes of an answer's line that says how a turn ended.
const ENDING_MAX: usize = 240;

/// What the live turn is at.
#[derive(Clone, Copy, Debug)]
pub enum Doing<'a> {
	/// A call runs.
	Call(&'a Tool),
	/// Nothing but this many subagents run.
	Agents(usize),
	/// The agent waits for the user.
	User(CodexWait),
	/// The model thinks.
	Thinking,
	/// The model writes its reply.
	Writing,
	/// Nothing came from the model since this wall-clock ms.
	Model(u64),
}

impl<'a> Doing<'a> {
	/// What `transcript`'s live turn is at; `None` between turns.
	pub fn of(transcript: &'a Transcript) -> Option<Self> {
		let mut turns = transcript.live_turns().peekable();
		let last = turns.peek().and_then(|turn| turn.blocks.last());
		let mut agents = 0;
		let mut call = None;
		for tool in turns.flat_map(calls) {
			if tool.status.settled() {
				continue;
			}
			if tool.name == "task" {
				agents += 1;
			} else if call.is_none() {
				call = Some(tool);
			}
		}
		let since = transcript.asked_at()?;
		let wait = transcript.waits_for();
		Some(if wait != CodexWait::default() {
			Self::User(wait)
		} else if let Some(call) = call {
			Self::Call(call)
		} else {
			match last {
				Some(Block::Thinking(thought)) if thought.took.is_none() => Self::Thinking,
				Some(Block::Text(..)) => Self::Writing,
				_ if agents > 0 => Self::Agents(agents),
				_ => Self::Model(since),
			}
		})
	}

	/// It in a few words; `model` is the active model's name.
	pub fn label(self, model: &str) -> String {
		match self {
			Self::Call(tool) => call_label(tool),
			Self::Agents(count) => stencil_i18n::tr!("activity.agents", count = count),
			Self::User(wait) if wait.approval => stencil_i18n::tr!("activity.approval").into_owned(),
			Self::User(_) => stencil_i18n::tr!("activity.answer").into_owned(),
			Self::Thinking => stencil_i18n::tr!("activity.thinking").into_owned(),
			Self::Writing => stencil_i18n::tr!("activity.writing").into_owned(),
			Self::Model(_) => stencil_i18n::tr!("activity.model", model = model),
		}
	}
}

/// `turn`'s own calls, the newest first.
fn calls(turn: &Turn) -> impl Iterator<Item = &Tool> {
	turn.blocks.iter().rev().filter_map(|block| match block {
		Block::Tool(tool) => Some(&**tool),
		_ => None,
	})
}

/// A running call in a few words: what it does and to what.
fn call_label(tool: &Tool) -> String {
	let field = |keys: &[&str]| {
		let input = tool.raw_input.as_ref()?;
		keys
			.iter()
			.find_map(|key| input.get(key)?.as_str().map(str::trim))
			.filter(|text| !text.is_empty())
	};
	let file = || {
		let path = tool
			.locations
			.first()
			.map(|at| at.path.as_path())
			.or_else(|| field(&["file_path", "path", "notebook_path"]).map(Path::new))?;
		path.file_name()?.to_str()
	};
	let named = |target: Option<&'_ str>| line(target.unwrap_or(&tool.title)).to_owned();
	match tool.name.as_str() {
		"read" => {
			let target = named(field(&["url"]).or_else(file));
			stencil_i18n::tr!("activity.reading", target = target)
		},
		"edit" | "write" | "notebook" => {
			stencil_i18n::tr!("activity.editing", target = named(file()))
		},
		"bash" => {
			// A description says what is done already ("Run the tests").
			if let Some(what) = field(&["description"]) {
				return line(what).to_owned();
			}
			let target = named(field(&["command", "CommandLine"]));
			stencil_i18n::tr!("activity.running", target = target)
		},
		"grep" | "glob" | "find" | "web_search" => {
			let target = named(field(&["pattern", "query", "Query"]));
			stencil_i18n::tr!("activity.searching", target = target)
		},
		"ask" => stencil_i18n::tr!("activity.answer").into_owned(),
		name => {
			let mcp = name.strip_prefix("mcp__").and_then(|n| n.split_once("__"));
			let target = named(mcp.map(|(_, tool)| tool));
			if target.is_empty() {
				stencil_i18n::tr!("app_render.working").into_owned()
			} else {
				stencil_i18n::tr!("activity.using", target = target)
			}
		},
	}
}

/// `text`'s first line with something on it, cut to [`TARGET_MAX`] bytes.
pub fn line(text: &str) -> &str {
	let line = text
		.lines()
		.map(str::trim)
		.find(|line| !line.is_empty())
		.unwrap_or_default();
	line[..line.floor_char_boundary(TARGET_MAX)].trim_end()
}

/// How the last turn ended, in the agent's own words: the first line of the
/// last text of its reply, without the Markdown it is written in.
pub fn ending(transcript: &Transcript) -> Option<String> {
	let turn = transcript
		.items()
		.iter()
		.rev()
		.find_map(|item| match &item.entry {
			Entry::Turn(turn) => Some(turn),
			_ => None,
		})?;
	let text = turn.blocks.iter().rev().find_map(|block| match block {
		Block::Text(text, _) if !text.trim().is_empty() => Some(text),
		_ => None,
	})?;
	let line = text
		.lines()
		.map(|line| {
			line
				.trim_start_matches(['#', '>', '-', '*', ' ', '\t'])
				.trim()
		})
		.find(|line| !line.is_empty() && !line.starts_with("```"))?;
	let line: String = line.chars().filter(|c| !matches!(c, '*' | '`')).collect();
	Some(line[..line.floor_char_boundary(ENDING_MAX)].to_owned())
}

/// Whether agent `id` told in `text` that the turn failed. Copilot and
/// Antigravity end such a turn as any other, the failure its last words.
pub fn failed(id: &str, text: &str) -> bool {
	match id {
		"copilot" => text.starts_with("Error: Failed to get response from the AI model"),
		"agy" => text.starts_with('⚠'),
		_ => false,
	}
}

/// Whether model `answered` is what the user chose: `chosen` is the option's
/// value and name. Agents write one model many ways (`haiku`,
/// `claude-haiku-5-5`, `Haiku 5.5`, `openai/gpt-6`), so either's words being
/// among the other's counts; a choice that leaves the model to the agent
/// (`default`, `auto`) fits any.
pub fn same_model(answered: &str, chosen: [&str; 2]) -> bool {
	fn words(text: &str) -> Vec<String> {
		let text = text.rsplit('/').next().unwrap_or(text);
		let text = text.split(['[', '(']).next().unwrap_or(text);
		text
			.split(|c: char| !c.is_alphanumeric())
			.filter(|word| !word.is_empty())
			.map(str::to_lowercase)
			.collect()
	}
	let answered = words(answered);
	answered.is_empty()
		|| chosen.into_iter().any(|name| {
			let name = words(name);
			name.is_empty()
				|| name.iter().any(|word| word == "default" || word == "auto")
				|| name.iter().all(|word| answered.contains(word))
				|| answered.iter().all(|word| name.contains(word))
		})
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::transcript::End;

	fn apply(t: &mut Transcript, update: serde_json::Value, now: u64) {
		let update = serde_json::from_value(update).expect("valid update");
		t.apply(update, now, &mut |_, _| None);
	}

	fn says(t: &Transcript) -> Option<String> {
		Doing::of(t).map(|doing| doing.label("Opus"))
	}

	#[test]
	fn the_row_names_the_call_the_agents_or_the_wait_for_the_model() {
		let mut t = Transcript::new();
		assert_eq!(says(&t), None);
		t.submit("go", 0, 1_000);
		assert!(matches!(Doing::of(&t), Some(Doing::Model(1_000))));
		assert_eq!(says(&t).as_deref(), Some("Waiting for Opus"));
		let call = |id: &str, kind: &str, name: &str, input: serde_json::Value| {
			json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": id, "kind": kind,
				"status": "in_progress", "rawInput": input, "_meta": {"claudeCode": {"toolName": name}}})
		};
		let done = |id: &str| json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"});
		apply(&mut t, call("a1", "think", "Agent", json!({"description": "Audit"})), 2_000);
		apply(&mut t, call("a2", "think", "Agent", json!({"description": "Test"})), 2_000);
		assert_eq!(says(&t).as_deref(), Some("Waiting for 2 agents"));
		apply(&mut t, call("r", "read", "Read", json!({"file_path": "/work/src/auth.ts"})), 3_000);
		assert_eq!(says(&t).as_deref(), Some("Reading auth.ts"), "a call says more than agents");
		apply(&mut t, done("r"), 4_000);
		let make = json!({"command": "make", "description": "Run the build"});
		apply(&mut t, call("b", "execute", "Bash", make), 4_000);
		assert_eq!(says(&t).as_deref(), Some("Run the build"));
		apply(&mut t, done("b"), 4_000);
		apply(&mut t, done("a1"), 4_000);
		assert_eq!(says(&t).as_deref(), Some("Waiting for 1 agent"));
		apply(&mut t, done("a2"), 9_000);
		assert!(matches!(Doing::of(&t), Some(Doing::Model(9_000))), "waiting since the last result");
		let status = |flags: &[&str]| {
			json!({"sessionUpdate": "session_info_update",
			"_meta": {"codex": {"threadStatus": {"type": "active", "activeFlags": flags}}}})
		};
		apply(&mut t, status(&["waitingOnUserInput"]), 9_500);
		assert!(matches!(Doing::of(&t), Some(Doing::User(_))));
		apply(&mut t, status(&[]), 15_000);
		apply(&mut t, status(&[]), 15_300);
		assert!(matches!(Doing::of(&t), Some(Doing::Model(15_000))), "waiting since the answer");
		t.end_turn(End::Response(json!({"stopReason": "end_turn"})), 15_500);
		assert_eq!(says(&t), None);
	}

	#[test]
	fn a_model_written_another_way_is_the_same_model() {
		for (answered, value, name) in [
			("claude-haiku-5-5", "haiku", "Haiku"),
			("claude-opus-5-20260901", "claude-opus-5", "Opus 5"),
			("claude-opus-5", "opus[1m]", "Opus (1M context)"),
			("gpt-6-codex", "openai/gpt-6-codex", "GPT-6 Codex"),
			("claude-sonnet-5-6", "default", "Default (recommended)"),
		] {
			assert!(same_model(answered, [value, name]), "{answered} is {value}");
		}
		assert!(!same_model("claude-sonnet-5-6", ["haiku", "Haiku 5.5"]));
		assert!(!same_model("gpt-6-mini", ["gpt-6-codex", "GPT-6 Codex"]));
	}
}
