//! Mistral Vibe (`vibe-acp`).
//!
//! - `_session/retrying {sessionId, category, detail}` (notification): the
//!   model call failed and runs again ([`Retrying`]). Vibe says neither which
//!   try it is nor how long it waits.
//! - A `task` call's `_meta {agent, task, child_session_id, turn_count,
//!   response}` ([`ChildRun`]).
//! - `usage_update._meta.tokensPerSecond` ([`output_rate`]).
//! - Its models' `_meta.thinking_levels`: [`crate::models`].

use serde_json::Value;

use super::text;
use crate::acp;

/// `_session/retrying` (notification).
pub const RETRYING: &str = "_session/retrying";

/// [`RETRYING`]: Vibe calls the model again after a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retrying {
	/// The session it happened in.
	pub session: acp::SessionId,
	/// What kind of failure it was.
	pub cause:   RetryCause,
	/// The failure itself (`HTTP 500`).
	pub detail:  Option<String>,
}

/// Why Vibe tries again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryCause {
	/// Too many requests.
	RateLimited,
	/// The provider failed.
	ServerError,
	/// No answer in time.
	TimedOut,
	/// No connection.
	Connection,
	/// Something else.
	Unknown,
}

impl Retrying {
	/// From a notification; `None` for other methods and without a session.
	pub fn parse(method: &str, params: &Value) -> Option<Self> {
		if method != RETRYING {
			return None;
		}
		Some(Self {
			session: acp::SessionId::new(text(params, "sessionId")?),
			cause:   match params.get("category").and_then(Value::as_str) {
				Some("rate_limited") => RetryCause::RateLimited,
				Some("server_error") => RetryCause::ServerError,
				Some("timed_out") => RetryCause::TimedOut,
				Some("connection") => RetryCause::Connection,
				_ => RetryCause::Unknown,
			},
			detail:  text(params, "detail").filter(|d| !d.trim().is_empty()),
		})
	}
}

/// The subagent a `task` call runs. Vibe names its session only once it has
/// one, and the turns and the reply only once it is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildRun {
	/// The kind of agent (`explore`).
	pub agent:    String,
	/// What it was asked to do.
	pub task:     Option<String>,
	/// Its session (`child_session_id`).
	pub session:  Option<String>,
	/// How many turns it took.
	pub turns:    Option<u64>,
	/// What it answered.
	pub response: Option<String>,
}

impl ChildRun {
	/// From a call's `_meta`; `None` for calls of other tools and agents.
	pub fn from_meta(meta: &acp::Meta) -> Option<Self> {
		let field = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
		// Every Vibe call says what it is; only a subagent's names an agent.
		meta.get("effect_kind")?;
		Some(Self {
			agent:    field("agent")?,
			task:     field("task"),
			session:  field("child_session_id"),
			turns:    meta.get("turn_count").and_then(Value::as_u64),
			response: field("response"),
		})
	}
}

/// The output tokens per second of the last turn, from a `usage_update`'s
/// `_meta`; `None` before the first answer.
pub fn output_rate(meta: Option<&acp::Meta>) -> Option<f64> {
	meta?
		.get("tokensPerSecond")?
		.as_f64()
		.filter(|rate| *rate > 0.0)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// As vibe-acp 3.2.9 sent it on a 500 from its provider.
	#[test]
	fn a_retry_names_its_cause() {
		let params =
			json!({ "sessionId": "92446a77", "category": "server_error", "detail": "HTTP 500" });
		assert_eq!(
			Retrying::parse(RETRYING, &params),
			Some(Retrying {
				session: acp::SessionId::new("92446a77"),
				cause:   RetryCause::ServerError,
				detail:  Some("HTTP 500".into()),
			})
		);
		assert_eq!(Retrying::parse("_session/other", &params), None);
	}

	#[test]
	fn only_a_subagents_call_is_a_child_run() {
		let meta = |value: Value| value.as_object().cloned().expect("an object");
		let task = meta(json!({ "tool_name": "task", "effect_kind": "subagent", "agent": "explore",
			"task": "Find the parser", "child_session_id": "c1", "turn_count": 3, "response": "In src." }));
		let run = ChildRun::from_meta(&task).expect("a child run");
		assert_eq!((run.session.as_deref(), run.turns), (Some("c1"), Some(3)));
		let bash = meta(json!({ "tool_name": "bash", "effect_kind": "shell" }));
		assert_eq!(ChildRun::from_meta(&bash), None);
	}
}
