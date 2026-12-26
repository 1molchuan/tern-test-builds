//! GitHub Copilot CLI (`copilot --acp`), recorded from 1.0.129.
//!
//! - A permission request's `_meta["github.com/copilot"].readOnly`: the command
//!   changes nothing ([`read_only`]).
//! - The session's own events as `github.com/copilot/sessionEvent {sessionId,
//!   type, data}` notifications, only the ones a client names in
//!   `clientCapabilities._meta["github.com/copilot"].events` ([`events`],
//!   [`SessionEvent`]). They come beside the usual updates, which stay as they
//!   are.
//! - Its to-dos are rows the model writes with a `sql` tool; the plan it sends
//!   has them without their dependencies, which [`TodoGraph`] reads from those
//!   calls.
//! - Its models' `_meta.copilotUsage`: [`crate::models`].

use std::{collections::HashMap, iter::Peekable};

use serde_json::{Value, json};

use super::text;
use crate::acp;

/// The `_meta` key of Copilot's own fields.
pub const META: &str = "github.com/copilot";

/// `github.com/copilot/sessionEvent` (notification).
pub const SESSION_EVENT: &str = "github.com/copilot/sessionEvent";

/// Whether Copilot marks the command a permission request asks about as one
/// that only reads.
pub fn read_only(meta: Option<&acp::Meta>) -> bool {
	meta
		.and_then(|meta| meta.get(META)?.get("readOnly")?.as_bool())
		.unwrap_or(false)
}

/// What [`META`] holds in the client's capabilities: the events
/// [`SessionEvent`] knows.
pub fn events() -> Value {
	json!({ "events": ["assistant.turn_retry", "subagent.completed", "subagent.failed"] })
}

/// One of Copilot's session events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEvent {
	/// The session it happened in.
	pub session: acp::SessionId,
	/// What happened.
	pub kind:    SessionEventKind,
}

/// What a [`SessionEvent`] tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEventKind {
	/// `assistant.turn_retry`: the model call failed and runs again. Copilot
	/// sends one per try, without a number or a wait.
	Retry {
		/// The model called.
		model:  Option<String>,
		/// The kind of failure (`api_error`).
		reason: Option<String>,
	},
	/// `subagent.completed` or `subagent.failed`: what a subagent used.
	Subagent {
		/// The call that started it (`toolCallId`).
		call:        String,
		/// The model it ran on.
		model:       Option<String>,
		/// How many tools it called.
		tools:       Option<u64>,
		/// All tokens it used.
		tokens:      Option<u64>,
		/// How long it ran.
		duration_ms: Option<u64>,
		/// Why it failed.
		error:       Option<String>,
	},
}

impl SessionEvent {
	/// From a notification; `None` for other methods and events.
	pub fn parse(method: &str, params: &Value) -> Option<Self> {
		if method != SESSION_EVENT {
			return None;
		}
		let data = params.get("data")?;
		let number = |key: &str| data.get(key).and_then(Value::as_u64);
		let kind = match params.get("type")?.as_str()? {
			"assistant.turn_retry" => {
				SessionEventKind::Retry { model: text(data, "model"), reason: text(data, "reason") }
			},
			"subagent.completed" | "subagent.failed" => SessionEventKind::Subagent {
				call:        text(data, "toolCallId")?,
				model:       text(data, "model"),
				tools:       number("totalToolCalls"),
				tokens:      number("totalTokens"),
				duration_ms: number("durationMs"),
				error:       text(data, "error"),
			},
			_ => return None,
		};
		Some(Self { session: acp::SessionId::new(text(params, "sessionId")?), kind })
	}
}

/// Which of Copilot's to-dos wait for which, as its `sql` calls recorded it
/// (`INSERT INTO todos` and `INSERT INTO todo_deps`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoGraph {
	/// Each to-do's title, by id.
	titles: HashMap<String, String>,
	/// `(todo_id, depends_on)`, in order.
	deps:   Vec<(String, String)>,
}

impl TodoGraph {
	/// Adds what `sql` inserts; every other statement is skipped.
	pub fn read(&mut self, sql: &str) {
		let mut tokens = Tokens(sql).peekable();
		while let Some(token) = tokens.next() {
			if token.is("into")
				&& let Some(Token::Word(table)) = tokens.next()
			{
				if table.eq_ignore_ascii_case("todos") {
					rows(&mut tokens, ["id", "title"], |[id, title]| {
						self.titles.insert(id, title);
					});
				} else if table.eq_ignore_ascii_case("todo_deps") {
					rows(&mut tokens, ["todo_id", "depends_on"], |[id, on]| {
						if !self.deps.iter().any(|(a, b)| *a == id && *b == on) {
							self.deps.push((id, on));
						}
					});
				}
			}
		}
	}

	/// The titles of the to-dos the one titled `title` waits for.
	pub fn blockers<'a>(&'a self, title: &'a str) -> impl Iterator<Item = &'a str> {
		self
			.deps
			.iter()
			.filter(move |(id, _)| self.titles.get(id).is_some_and(|t| t == title))
			.filter_map(|(_, on)| self.titles.get(on).map(String::as_str))
	}
}

/// Hands `row` the `wanted` columns of each row of `(columns) VALUES (…), (…)`.
/// Rows without literal text in both are skipped; without a column list there
/// is nothing to go by.
fn rows(tokens: &mut Peekable<Tokens<'_>>, wanted: [&str; 2], mut row: impl FnMut([String; 2])) {
	let Some(columns) = tuple(tokens) else {
		return;
	};
	let place = |name: &str| {
		columns
			.iter()
			.position(|c| matches!(c, Some(Token::Word(w)) if w.eq_ignore_ascii_case(name)))
	};
	let (Some(a), Some(b)) = (place(wanted[0]), place(wanted[1])) else {
		return;
	};
	if tokens.next_if(|t| t.is("values")).is_none() {
		return;
	}
	while let Some(values) = tuple(tokens) {
		let value = |i: usize| match values.get(i) {
			Some(Some(Token::Text(text))) => Some(text.clone()),
			_ => None,
		};
		if let (Some(a), Some(b)) = (value(a), value(b)) {
			row([a, b]);
		}
		if tokens.next_if(|t| *t == Token::Mark(',')).is_none() {
			break;
		}
	}
}

/// The next `(…)`, one entry per comma-separated part: its token, or `None`
/// for an expression of several.
fn tuple<'a>(tokens: &mut Peekable<Tokens<'a>>) -> Option<Vec<Option<Token<'a>>>> {
	tokens.next_if(|t| *t == Token::Mark('('))?;
	let mut parts = Vec::new();
	let mut part = Vec::new();
	let mut depth = 0;
	loop {
		let token = tokens.next()?;
		match token {
			Token::Mark(end @ (',' | ')')) if depth == 0 => {
				parts.push(if part.len() == 1 { part.pop() } else { None });
				part.clear();
				if end == ')' {
					return Some(parts);
				}
				continue;
			},
			Token::Mark('(') => depth += 1,
			Token::Mark(')') => depth -= 1,
			_ => {},
		}
		part.push(token);
	}
}

/// A piece of SQL.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token<'a> {
	/// A keyword, name or number, without its quotes.
	Word(&'a str),
	/// A string's text.
	Text(String),
	/// Anything else.
	Mark(char),
}

impl Token<'_> {
	/// Whether it is keyword `word`.
	const fn is(&self, word: &str) -> bool {
		matches!(self, Self::Word(w) if w.eq_ignore_ascii_case(word))
	}
}

/// The tokens of the rest of a script; comments are skipped.
struct Tokens<'a>(&'a str);

impl<'a> Iterator for Tokens<'a> {
	type Item = Token<'a>;

	fn next(&mut self) -> Option<Token<'a>> {
		loop {
			self.0 = self.0.trim_start();
			if let Some(rest) = self.0.strip_prefix("--") {
				self.0 = rest.split_once('\n').map_or("", |(_, rest)| rest);
			} else if let Some(rest) = self.0.strip_prefix("/*") {
				self.0 = rest.split_once("*/").map_or("", |(_, rest)| rest);
			} else {
				break;
			}
		}
		let first = self.0.chars().next()?;
		match first {
			'\'' => {
				let mut text = String::new();
				let mut rest = &self.0[1..];
				loop {
					// An unfinished string (the call still streams) is no text.
					let (part, after) = rest.split_once('\'')?;
					text.push_str(part);
					let Some(more) = after.strip_prefix('\'') else {
						self.0 = after;
						return Some(Token::Text(text));
					};
					text.push('\'');
					rest = more;
				}
			},
			'"' | '`' => {
				let (name, rest) = self.0[1..].split_once(first)?;
				self.0 = rest;
				Some(Token::Word(name))
			},
			_ => {
				let end = self
					.0
					.find(|c: char| !c.is_alphanumeric() && c != '_')
					.unwrap_or(self.0.len());
				if end == 0 {
					self.0 = &self.0[first.len_utf8()..];
					return Some(Token::Mark(first));
				}
				let (word, rest) = self.0.split_at(end);
				self.0 = rest;
				Some(Token::Word(word))
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The script Copilot's own instructions teach its model.
	#[test]
	fn dependencies_come_from_the_inserts_of_a_script() {
		let mut graph = TodoGraph::default();
		graph.read(
			"-- Todo dependency example\nINSERT INTO todos (id, title, description) \
			 VALUES\n('user-model', 'Creating user model', 'Define the User schema (and relations), \
			 see src'),\n('api-routes', 'Creating the user''s API routes', 'Use the User \
			 model');\nINSERT OR IGNORE INTO todo_deps (todo_id, depends_on) VALUES ('api-routes', \
			 'user-model');\nSELECT t.* FROM todos t WHERE t.status = 'pending'",
		);
		let blockers = |title| graph.blockers(title).collect::<Vec<_>>();
		assert_eq!(blockers("Creating the user's API routes"), ["Creating user model"]);
		assert!(blockers("Creating user model").is_empty());
		// The same call again, as each update of it repeats its input.
		let before = graph.clone();
		graph.read("INSERT INTO todo_deps (todo_id, depends_on) VALUES ('api-routes', 'user-model')");
		assert_eq!(graph, before);
		// Cut off while it streams.
		graph.read("INSERT INTO todo_deps (todo_id, depends_on) VALUES ('user-model', 'api-ro");
		assert_eq!(graph, before);
	}

	#[test]
	fn a_retry_and_a_subagents_use_are_read_and_other_events_skipped() {
		let event = |kind: &str, data: Value| {
			let params = json!({ "sessionId": "s1", "type": kind, "timestamp": "2026-12-25T16:18:15.862Z", "data": data });
			SessionEvent::parse(SESSION_EVENT, &params).map(|event| event.kind)
		};
		assert_eq!(
			event(
				"assistant.turn_retry",
				json!({ "turnId": "0", "model": "m", "reason": "api_error" })
			),
			Some(SessionEventKind::Retry {
				model:  Some("m".into()),
				reason: Some("api_error".into()),
			})
		);
		assert_eq!(
			event(
				"subagent.completed",
				json!({ "toolCallId": "c1", "agentName": "explore", "model": "m",
					"totalToolCalls": 4, "totalTokens": 1200, "durationMs": 900 })
			),
			Some(SessionEventKind::Subagent {
				call:        "c1".into(),
				model:       Some("m".into()),
				tools:       Some(4),
				tokens:      Some(1200),
				duration_ms: Some(900),
				error:       None,
			})
		);
		assert_eq!(event("session.idle", json!({})), None);
	}

	#[test]
	fn only_a_marked_command_is_read_only() {
		let meta = json!({ META: { "readOnly": true } });
		assert!(read_only(meta.as_object()));
		assert!(!read_only(json!({ META: {} }).as_object()));
		assert!(!read_only(None));
	}
}
