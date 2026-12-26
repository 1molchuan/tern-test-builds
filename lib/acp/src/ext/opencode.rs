//! `OpenCode` (`opencode acp`), recorded from 2.4.0.
//!
//! - A finished `shell` call's `rawOutput.metadata {status, exit?, signal?,
//!   timeout?, interrupted?, notice?, shellID?, pid?}` is a [`Shell`].
//! - `session_info_update._meta` carries its retries ([`Retry`]) and, from 2.5
//!   on, its goal ([`Goal`]).
//! - A subagent is a child session, told of by [`CHILD_UPDATE`].

use serde_json::{Map, Value, json};

use super::text;
use crate::{acp, rpc::RpcError};

/// How a `shell` call went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shell {
	/// The command moved to the background and runs on.
	pub running:     bool,
	/// Its exit code; none when a signal ended it.
	pub exit:        Option<i32>,
	/// The signal that ended it (`SIGTERM`).
	pub signal:      Option<String>,
	/// It ran out of time.
	pub timed_out:   bool,
	/// The user stopped it.
	pub interrupted: bool,
	/// What `OpenCode` tells the model about an interrupted command, after
	/// its output.
	pub notice:      Option<String>,
	/// `shellID`: the background command.
	pub id:          Option<String>,
	/// The background command's process.
	pub pid:         Option<u32>,
}

impl Shell {
	/// From a call's `rawOutput`; `None` when it isn't such a result.
	pub fn from_output(output: &Value) -> Option<Self> {
		let meta = output.get("metadata")?;
		let flag = |key: &str| meta.get(key).and_then(Value::as_bool).unwrap_or(false);
		let status = meta.get("status").and_then(Value::as_str);
		let interrupted = flag("interrupted");
		if status.is_none() && !interrupted {
			return None;
		}
		Some(Self {
			running: status == Some("running"),
			exit: meta
				.get("exit")
				.and_then(Value::as_i64)
				.and_then(|code| i32::try_from(code).ok()),
			signal: text(meta, "signal"),
			timed_out: flag("timeout"),
			interrupted,
			notice: text(meta, "notice"),
			id: text(meta, "shellID"),
			pid: meta
				.get("pid")
				.and_then(Value::as_u64)
				.and_then(|pid| u32::try_from(pid).ok()),
		})
	}
}

// ---------------------------------------------------------------------------
// Retries, goals, answers turned down
// ---------------------------------------------------------------------------

/// `OpenCode` will call the model again after a failure
/// (`session_info_update._meta["opencode/retry"]`). It gives up after ten
/// tries, which it doesn't say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retry {
	/// Which retry it is, from 1.
	pub attempt: Option<u32>,
	/// When it starts (wall-clock ms).
	pub until:   Option<u64>,
	/// What went wrong.
	pub reason:  String,
}

impl Retry {
	/// The key in a `session_info_update`'s `_meta`.
	const KEY: &str = "opencode/retry";

	/// From a `session_info_update`'s `_meta`: `None` when it says nothing
	/// about retries, `Some(None)` when none waits any more.
	pub fn from_meta(meta: Option<&acp::Meta>) -> Option<Option<Self>> {
		let retry = meta?.get(Self::KEY)?;
		Some(retry.is_object().then(|| {
			Self {
				attempt: retry
					.get("attempt")
					.and_then(Value::as_u64)
					.and_then(|attempt| u32::try_from(attempt).ok()),
				until:   text(retry, "nextRetryAt")
					.and_then(|at| at.parse::<jiff::Timestamp>().ok())
					.and_then(|at| u64::try_from(at.as_millisecond()).ok()),
				reason:  retry
					.get("error")
					.and_then(|error| text(error, "message"))
					.unwrap_or_default(),
			}
		}))
	}
}

/// Where the goal `OpenCode` keeps working towards stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalStatus {
	/// It starts another round by itself.
	Active,
	/// It waits for `/resume_goal`.
	Paused,
	/// It is reached.
	Complete,
}

/// A session's goal (`session_info_update._meta["opencode/goal"]`, from 2.5
/// on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goal {
	/// Where it stands.
	pub status:    GoalStatus,
	/// What it is.
	pub objective: String,
	/// Why it stands there.
	pub reason:    Option<String>,
}

impl Goal {
	/// The key in a `session_info_update`'s `_meta`.
	const KEY: &str = "opencode/goal";

	/// From a `session_info_update`'s `_meta`: `None` when it says nothing
	/// about a goal, `Some(None)` when there is none any more.
	pub fn from_meta(meta: Option<&acp::Meta>) -> Option<Option<Self>> {
		let goal = meta?.get(Self::KEY)?;
		let status = match goal.get("status").and_then(Value::as_str) {
			Some("active") => GoalStatus::Active,
			Some("paused") => GoalStatus::Paused,
			Some("complete") => GoalStatus::Complete,
			_ => return Some(None),
		};
		Some(Some(Self {
			status,
			objective: text(goal, "objective").unwrap_or_default(),
			reason: text(goal, "reason").filter(|reason| !reason.trim().is_empty()),
		}))
	}
}

/// Whether a call's `rawOutput` says it failed because the user turned down
/// its permission or its question. `OpenCode` ends the turn with it.
pub fn turned_down(output: &Value) -> bool {
	matches!(
		output.get("error").and_then(Value::as_str),
		Some("The user declined this tool call" | "The user dismissed this question")
	)
}

// ---------------------------------------------------------------------------
// Child sessions
// ---------------------------------------------------------------------------

/// The capability (`clientCapabilities._meta`) that has a subagent's updates
/// sent apart from its parent's, as [`CHILD_UPDATE`].
pub const CHILD_UPDATES: &str = "opencode/child-session-updates";

/// The notification carrying them: `{childSessionId, parentSessionId, title?}`
/// and `{type: "status", status, error?}` or `{type: "update", update}`.
pub const CHILD_UPDATE: &str = "opencode/session/child_update";

/// `_meta` key naming the child session a request or call belongs to.
const CHILD: &str = "opencode/child-session";

/// The child session `meta` says a request or call comes from.
pub fn child_of(meta: Option<&Map<String, Value>>) -> Option<&str> {
	meta?.get(CHILD)?.get("id")?.as_str()
}

/// [`CHILD_UPDATE`]'s `params` as those of the schema's `session/update`.
///
/// A status is the parent's `subagent_update`, an update the child's own, its
/// titles without the child's name before them. `None` when malformed or of an
/// unknown kind.
pub fn child_update(params: &Value) -> Option<Value> {
	let text = |key: &str| params.get(key)?.as_str();
	let child = text("childSessionId")?;
	let title = text("title").filter(|title| !title.is_empty());
	match text("type")? {
		"status" => {
			let state = match text("status")? {
				"created" | "running" => json!({ "state": "running" }),
				"completed" => json!({ "state": "idle", "stopReason": "end_turn" }),
				"interrupted" => json!({ "state": "idle", "stopReason": "cancelled" }),
				"failed" => {
					let message = params
						.get("error")
						.and_then(|error| error.get("message"))
						.and_then(Value::as_str);
					let error =
						message.map(|message| json!({ "code": RpcError::INTERNAL, "message": message }));
					json!({ "state": "idle", "stopReason": "error", "error": error })
				},
				_ => return None,
			};
			let mut update = json!({
				"sessionUpdate": "subagent_update",
				"sessionId": child,
				"capabilities": { "cancel": {} },
				"state": state,
			});
			if let Some(title) = title {
				update["title"] = title.into();
			}
			Some(json!({ "sessionId": text("parentSessionId")?, "update": update }))
		},
		"update" => {
			let mut update = params.get("update")?.clone();
			if let (Some(name), Some(Value::String(shown))) = (title, update.get_mut("title"))
				&& let Some(own) = shown
					.strip_prefix(name)
					.and_then(|rest| rest.strip_prefix(": "))
			{
				*shown = own.to_owned();
			}
			Some(json!({ "sessionId": child, "update": update }))
		},
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The three ends of a command, as 2.4.0 sent them.
	#[test]
	fn a_shell_result_tells_a_background_command_from_a_finished_one() {
		let shell = |meta: Value| Shell::from_output(&json!({ "metadata": meta }));
		let failed = shell(json!({ "status": "completed", "truncated": false, "exit": 3 }));
		assert_eq!(failed, Some(Shell { exit: Some(3), ..Shell::default() }));
		let background =
			shell(json!({ "shellID": "sh_2a", "status": "running", "truncated": false, "pid": 4717 }));
		assert_eq!(
			background,
			Some(Shell {
				running: true,
				id: Some("sh_2a".into()),
				pid: Some(4717),
				..Shell::default()
			})
		);
		assert_eq!(shell(json!({ "truncated": false })), None, "another tool's result");
	}

	#[test]
	fn a_retry_that_started_clears_the_last_one() {
		let read = |value: Value| Retry::from_meta(value.as_object());
		assert_eq!(
			read(json!({ "opencode/retry": { "attempt": 2, "nextRetryAt": "2026-12-23T04:26:40.000Z",
				"error": { "type": "provider", "message": "Overloaded" } } })),
			Some(Some(Retry {
				attempt: Some(2),
				until:   Some(1_798_000_000_000),
				reason:  "Overloaded".into(),
			}))
		);
		assert_eq!(read(json!({ "opencode/retry": null })), Some(None));
		assert_eq!(read(json!({})), None);
	}
}
