//! Claude Code's own messages (`claude-agent-acp`, recorded from 0.118.1).
//!
//! Asked with a filter list in `_meta.claudeCode.emitRawSDKMessages` of the
//! session requests ([`raw_messages`]), the adapter also passes on the chosen
//! messages of Claude's SDK, as [`SDK_MESSAGE`] notifications `{sessionId,
//! message}`. The usual updates come as before. [`SdkMessage`] reads what they
//! lack:
//!
//! - `system` `task_progress` and `task_notification`: what a subagent has
//!   used, how a background command ended, and where each agent of a running
//!   workflow stands, which no other message tells ([`WorkflowAgent`]);
//! - `system` `compact_boundary`: the context before and after a compaction;
//! - `system` `api_retry`: a request to the API failed and goes again;
//! - `user`: the id of a prompt just sent, and the to-dos' dependencies in the
//!   results of the task tools.
//!
//! They come only live, never while a session's history is replayed.

use serde_json::{Value, json};

/// `_claude/sdkMessage` (notification).
pub const SDK_MESSAGE: &str = "_claude/sdkMessage";

/// The value of `_meta.claudeCode.emitRawSDKMessages`: the messages
/// [`SdkMessage`] reads, and those Claude's own turns start and end with
/// ([`crate::ext::ClaudeMessage`]). The filter can't tell the task tools'
/// results from others, so every `user` message comes.
pub fn raw_messages() -> Value {
	json!([
		{ "type": "system", "subtype": "init" },
		{ "type": "system", "subtype": "session_state_changed" },
		{ "type": "result" },
		{ "type": "system", "subtype": "task_progress" },
		{ "type": "system", "subtype": "task_notification" },
		{ "type": "system", "subtype": "compact_boundary" },
		{ "type": "system", "subtype": "api_retry" },
		{ "type": "user" },
	])
}

/// A message of Claude's SDK that tells something the usual updates don't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SdkMessage<'a> {
	/// `task_progress`, `task_notification`: where a subagent or a background
	/// command stands.
	Task(Task<'a>),
	/// `compact_boundary`: the context was compacted.
	Compacted {
		/// Tokens in context before.
		before: Option<u64>,
		/// Tokens in context after.
		after:  Option<u64>,
	},
	/// `api_retry`: a request to the API failed; Claude waits and sends it
	/// again.
	Retry {
		/// Which retry comes next, from 1.
		attempt: u32,
		/// How many it makes before it gives up.
		of:      Option<u32>,
		/// How long it waits before it (ms).
		wait:    Option<u64>,
		/// The answer's HTTP status; `None` when the connection failed.
		status:  Option<u64>,
		/// What kind of failure (`overloaded`, `rate_limit`); `None` when
		/// Claude doesn't know.
		error:   Option<&'a str>,
	},
	/// The user's prompt as Claude took it in.
	Prompt {
		/// The `messageId` it has when the session is replayed.
		id:    &'a str,
		/// Its text blocks: what the user typed, mentions as links.
		texts: Vec<&'a str>,
	},
	/// `TaskList`'s result: every to-do.
	Todos(Vec<Todo<'a>>),
	/// `TaskCreate`'s or `TaskGet`'s result: one to-do.
	Todo(Todo<'a>),
}

/// A subagent, a background command or a workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task<'a> {
	/// Its id; a subagent's is its session's.
	pub id:     &'a str,
	/// The call that started it.
	pub call:   Option<&'a str>,
	/// What a subagent used so far.
	pub usage:  Option<TaskUsage>,
	/// How it ended; `None` while it runs.
	pub end:    Option<TaskEnd<'a>>,
	/// A workflow's agents so far; empty when the message doesn't list them.
	pub agents: Vec<WorkflowAgent<'a>>,
}

/// An agent of a workflow (`workflow_progress[]` of type `workflow_agent`,
/// recorded from Claude Code 2.1.321).
///
/// Claude lists them all at each change of state, and every 10 seconds while
/// they only work on. The texts are previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkflowAgent<'a> {
	/// Which of the workflow's agents it is, the same over its retries.
	pub index:   u64,
	/// What the script calls it.
	pub label:   &'a str,
	/// The phase it belongs to.
	pub phase:   Option<&'a str>,
	/// The type of agent it is, when the script chose one.
	pub kind:    Option<&'a str>,
	/// The model it runs on.
	pub model:   Option<&'a str>,
	/// The start of what it was asked.
	pub prompt:  Option<&'a str>,
	/// Where it stands.
	pub state:   AgentState,
	/// When it started (Unix ms); `None` while it waits for its turn.
	pub started: Option<u64>,
	/// What it used so far.
	pub usage:   TaskUsage,
	/// Its latest call: the tool, and what it acts on.
	pub step:    Option<(&'a str, Option<&'a str>)>,
	/// The start of what it returned.
	pub result:  Option<&'a str>,
	/// Why it failed.
	pub error:   Option<&'a str>,
}

/// Where a [`WorkflowAgent`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
	/// It waits for its turn.
	Queued,
	/// It works.
	Running,
	/// It ended.
	Ended(Outcome),
}

impl<'a> WorkflowAgent<'a> {
	/// From an entry of `workflow_progress`; `None` for a phase, a log line or
	/// an agent in a state Tern doesn't know.
	fn parse(entry: &'a Value) -> Option<Self> {
		if str_of(entry, "type") != Some("workflow_agent") {
			return None;
		}
		let text = |key: &str| str_of(entry, key).filter(|text| !text.trim().is_empty());
		let count = |key: &str| entry.get(key).and_then(Value::as_u64);
		let flag = |key: &str| entry.get(key).and_then(Value::as_bool) == Some(true);
		let started = count("startedAt");
		let state = match text("state")? {
			"start" if started.is_none() => AgentState::Queued,
			"start" | "progress" => AgentState::Running,
			"done" => AgentState::Ended(Outcome::Completed),
			// The user skipped it, or the workflow ended before it did.
			"error" if flag("skipped") || flag("endedWithRun") => AgentState::Ended(Outcome::Stopped),
			"error" => AgentState::Ended(Outcome::Failed),
			_ => return None,
		};
		Some(Self {
			index: count("index")?,
			label: text("label")?,
			phase: text("phaseTitle"),
			kind: text("agentType"),
			model: text("model"),
			prompt: text("promptPreview"),
			state,
			started,
			usage: TaskUsage {
				tokens: count("tokens"),
				tools:  count("toolCalls"),
				took:   count("durationMs"),
			},
			step: text("lastToolName").map(|tool| (tool, text("lastToolSummary"))),
			result: text("resultPreview"),
			error: text("error"),
		})
	}
}

/// What a subagent used over its run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskUsage {
	/// Its tokens.
	pub tokens: Option<u64>,
	/// The calls it made.
	pub tools:  Option<u64>,
	/// How long it worked (ms).
	pub took:   Option<u64>,
}

/// How a [`Task`] went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
	/// It ran to its end.
	Completed,
	/// It failed.
	Failed,
	/// The user or Claude stopped it.
	Stopped,
}

/// How a [`Task`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskEnd<'a> {
	/// How it went.
	pub outcome: Outcome,
	/// Claude's sentence about it (`Background command "…" completed (exit code
	/// 0)`, `… failed with exit code 3`); a stopped command's description; a
	/// subagent's report.
	pub summary: Option<&'a str>,
	/// How long a command ran (ms).
	pub took:    Option<u64>,
}

impl TaskEnd<'_> {
	/// The exit code of a command, which only the summary tells, after its
	/// quoted description.
	pub fn exit(&self) -> Option<i32> {
		let summary = self.summary.filter(|_| self.outcome != Outcome::Stopped)?;
		let tail = summary.rsplit_once('"').map_or(summary, |(_, tail)| tail);
		let (_, code) = tail.split_once("exit code ")?;
		let end = code
			.find(|c: char| c != '-' && !c.is_ascii_digit())
			.unwrap_or(code.len());
		code[..end].parse().ok()
	}
}

/// A to-do of the task tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Todo<'a> {
	/// Its id.
	pub id:         &'a str,
	/// Its title.
	pub subject:    &'a str,
	/// The ids of those it waits for.
	pub blocked_by: Vec<&'a str>,
}

impl<'a> SdkMessage<'a> {
	/// The session and the message of an [`SDK_MESSAGE`] notification; `None`
	/// for one that says nothing new, is unknown or can't be read.
	pub fn parse(params: &'a Value) -> Option<(&'a str, Self)> {
		let session = str_of(params, "sessionId");
		let message = params.get("message");
		let (Some(session), Some(message)) = (session, message) else {
			tracing::debug!("a Claude SDK message without a session or a body; dropped");
			return None;
		};
		let kind = str_of(message, "type").unwrap_or_default();
		let parsed = match (kind, str_of(message, "subtype")) {
			("user", _) => return Some((session, Self::user(message)?)),
			("system", Some("task_progress")) => Self::task(message, false),
			("system", Some("task_notification")) => Self::task(message, true),
			("system", Some("compact_boundary")) => Self::compacted(message),
			("system", Some("api_retry")) => Self::retry(message),
			_ => None,
		};
		if parsed.is_none() {
			let subtype = str_of(message, "subtype");
			tracing::debug!(kind, subtype, "a Claude SDK message Tern can't read; dropped");
		}
		Some((session, parsed?))
	}

	fn task(message: &'a Value, ended: bool) -> Option<Self> {
		let count = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64);
		Some(Self::Task(Task {
			id:     str_of(message, "task_id")?,
			call:   str_of(message, "tool_use_id"),
			usage:  message
				.get("usage")
				.filter(|usage| usage.is_object())
				.map(|usage| TaskUsage {
					tokens: count(usage, "total_tokens"),
					tools:  count(usage, "tool_uses"),
					took:   count(usage, "duration_ms"),
				}),
			end:    ended.then(|| TaskEnd {
				outcome: match str_of(message, "status") {
					Some("failed") => Outcome::Failed,
					Some("stopped") => Outcome::Stopped,
					_ => Outcome::Completed,
				},
				summary: str_of(message, "summary").filter(|summary| !summary.trim().is_empty()),
				took:    count(message, "duration_ms"),
			}),
			agents: message
				.get("workflow_progress")
				.and_then(Value::as_array)
				.into_iter()
				.flatten()
				.filter_map(WorkflowAgent::parse)
				.collect(),
		}))
	}

	fn compacted(message: &'a Value) -> Option<Self> {
		let count = |key: &str| message.get("compact_metadata")?.get(key)?.as_u64();
		let (before, after) = (count("pre_tokens"), count("post_tokens"));
		(before.is_some() || after.is_some()).then_some(Self::Compacted { before, after })
	}

	fn retry(message: &'a Value) -> Option<Self> {
		let count = |key: &str| message.get(key).and_then(Value::as_u64);
		Some(Self::Retry {
			attempt: u32::try_from(count("attempt")?).ok()?,
			of:      count("max_retries").and_then(|of| u32::try_from(of).ok()),
			wait:    count("retry_delay_ms"),
			status:  count("error_status"),
			error:   str_of(message, "error").filter(|&error| error != "unknown"),
		})
	}

	/// A `user` message: mostly a tool's result, which the call's own updates
	/// carry.
	fn user(message: &'a Value) -> Option<Self> {
		if let Some(result) = message.get("tool_use_result") {
			if let Some(todos) = result.get("tasks").and_then(Value::as_array) {
				return todos
					.iter()
					.map(Todo::parse)
					.collect::<Option<_>>()
					.map(Self::Todos);
			}
			return result.get("task").and_then(Todo::parse).map(Self::Todo);
		}
		let human = message
			.get("origin")
			.is_some_and(|origin| str_of(origin, "kind") == Some("human"));
		if !human || str_of(message, "parent_tool_use_id").is_some() {
			return None;
		}
		let texts = match message.get("message")?.get("content")? {
			Value::String(text) => vec![text.as_str()],
			Value::Array(blocks) => blocks
				.iter()
				.filter_map(|block| str_of(block, "text"))
				.collect(),
			_ => return None,
		};
		Some(Self::Prompt { id: str_of(message, "uuid")?, texts })
	}
}

impl<'a> Todo<'a> {
	fn parse(todo: &'a Value) -> Option<Self> {
		Some(Self {
			id:         str_of(todo, "id")?,
			subject:    str_of(todo, "subject")?,
			blocked_by: todo
				.get("blockedBy")
				.and_then(Value::as_array)
				.into_iter()
				.flatten()
				.filter_map(Value::as_str)
				.collect(),
		})
	}
}

/// `value[key]`, a string.
fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
	value.get(key)?.as_str()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The exit code of a command that ended as `outcome` with `summary`.
	fn exit(outcome: Outcome, summary: &str) -> Option<i32> {
		TaskEnd { outcome, summary: Some(summary), took: None }.exit()
	}

	#[test]
	fn an_exit_code_is_the_commands_not_its_descriptions() {
		use Outcome::{Completed, Failed, Stopped};
		assert_eq!(exit(Completed, "Background command \"Echo x\" completed (exit code 0)"), Some(0));
		assert_eq!(exit(Failed, "Background command \"Build\" failed with exit code 101"), Some(101));
		assert_eq!(exit(Failed, "Background command \"Check exit code 3\" failed"), None);
		assert_eq!(
			exit(Failed, "Background command \"Say \"hi\"\" failed with exit code -1"),
			Some(-1)
		);
		// A stopped command's summary is its description alone.
		assert_eq!(exit(Stopped, "Check exit code 3"), None);
	}

	#[test]
	fn unreadable_messages_are_dropped() {
		let read = |message: Value| {
			let params = json!({ "sessionId": "s", "message": message });
			SdkMessage::parse(&params).is_some()
		};
		assert!(!read(json!({ "type": "system", "subtype": "task_progress", "usage": {} })));
		assert!(!read(json!({ "type": "system", "subtype": "compact_boundary" })));
		assert!(!read(json!({ "type": "system", "subtype": "api_retry", "error": "overloaded" })));
		assert!(!read(json!({ "type": "system", "subtype": "brand_new", "task_id": "t" })));
		assert!(!read(json!({ "type": "user", "tool_use_result": { "tasks": [{ "id": 1 }] } })));
		assert!(!read(json!({ "type": "user", "tool_use_result": "plain text" })));
		assert!(!read(json!("text")));
		assert!(SdkMessage::parse(&json!({ "message": {} })).is_none());
		// What it can't read of a message doesn't cost the rest.
		assert!(read(json!({
			"type": "system", "subtype": "task_notification", "task_id": "t", "usage": "none"
		})));
	}
}
