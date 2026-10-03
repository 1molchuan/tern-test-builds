//! The `carly` world command: Carly's states without omp (headless windows
//! never start it), and her Tern tools run for real.
//!
//! - `carly open|close|new`: show her with the keys, close her, start a new
//!   conversation.
//! - `carly ask "<text>"`: a question as typed, under way.
//! - `carly stream "<markdown>"`, `carly reply "<markdown>"`: the turn under
//!   way's answer so far, or its last answer (the turn ends).
//! - `carly chip run|ok|bad "<label>"`: a tool chip on the turn under way.
//! - `carly fail "<message>"`: the turn under way fails.
//! - `carly tool <name> [<json>]`: runs one of her Tern tools in this window
//!   (`state.carly.last_tool` holds the answer; a `send_input` or
//!   `new_terminal` wait settles before the command does).
//! - `carly voice connecting|listening|speaking|working|off [<level>]`, `carly
//!   heard "<text>"`, `carly said "<text>"`: the realtime voice.
//! - `carly alert "<text>"`: a heartbeat alert.
//! - `carly context`: what a question asked now would carry
//!   (`state.carly.last_tool`).

use std::{fmt, time::Instant};

use serde_json::Value;
use stencil_carly::{Answer, Call, Event, Origin, ToolState, Voice};
use stencil_window::{CommandError, Settle};

use super::{VoiceView, tools};
use crate::view::Tern;

/// A `carly` world command.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// `carly open`.
	Open,
	/// `carly close`.
	Close,
	/// `carly new`.
	New,
	/// `carly ask "<text>"`.
	Ask(String),
	/// `carly stream "<markdown>"`.
	Stream(String),
	/// `carly reply "<markdown>"`.
	Reply(String),
	/// `carly chip run|ok|bad "<label>"`.
	Chip(ToolState, String),
	/// `carly fail "<message>"`.
	Fail(String),
	/// `carly tool <name> [<json>]`.
	Tool(String, Value),
	/// `carly voice <phase>|off [<level>]`.
	Voice(Option<String>, f32),
	/// `carly heard "<text>"`.
	Heard(String),
	/// `carly said "<text>"`.
	Said(String),
	/// `carly alert "<text>"`.
	Alert(String),
	/// `carly context`.
	Context,
}

impl Script {
	/// Parses the words after `carly`.
	///
	/// # Errors
	/// An unknown verb, or one missing its argument.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let rest = || {
			words
				.get(1..)
				.map(|w| w.join(" "))
				.filter(|w| !w.trim().is_empty())
				.ok_or_else(|| {
					format!("carly {} takes text", words.first().copied().unwrap_or_default())
				})
		};
		Ok(match words.first().copied() {
			Some("open") => Self::Open,
			Some("close") => Self::Close,
			Some("new") => Self::New,
			Some("ask") => Self::Ask(rest()?),
			Some("stream") => Self::Stream(rest()?),
			Some("reply") => Self::Reply(rest()?),
			Some("fail") => Self::Fail(rest()?),
			Some("chip") => {
				let state = match words.get(1).copied() {
					Some("run") => ToolState::Running,
					Some("ok") => ToolState::Done,
					Some("bad") => ToolState::Failed,
					_ => return Err(String::from("carly chip takes run, ok or bad, then a label")),
				};
				let label = words.get(2..).map(|w| w.join(" ")).unwrap_or_default();
				Self::Chip(state, label)
			},
			Some("tool") => {
				let name = words
					.get(1)
					.ok_or_else(|| String::from("carly tool takes a tool name"))?;
				let args = match words
					.get(2..)
					.map(|w| w.join(" "))
					.filter(|w| !w.is_empty())
				{
					Some(json) => {
						serde_json::from_str(&json).map_err(|e| format!("carly tool: bad JSON: {e}"))?
					},
					None => Value::Object(serde_json::Map::new()),
				};
				Self::Tool((*name).to_owned(), args)
			},
			Some("voice") => {
				let phase = match words.get(1).copied() {
					Some("off") => None,
					Some(
						phase @ ("connecting" | "listening" | "speaking" | "working" | "muted" | "error"),
					) => Some(phase.to_owned()),
					_ => {
						return Err(String::from(
							"carly voice takes connecting, listening, speaking, working, muted, error or \
							 off",
						));
					},
				};
				let level = words.get(2).and_then(|w| w.parse().ok()).unwrap_or(0.0);
				Self::Voice(phase, level)
			},
			Some("heard") => Self::Heard(rest()?),
			Some("said") => Self::Said(rest()?),
			Some("alert") => Self::Alert(rest()?),
			Some("context") => Self::Context,
			_ => {
				return Err(String::from(
					"carly takes open, close, new, ask, stream, reply, chip, fail, tool, voice, heard, \
					 said, alert or context",
				));
			},
		})
	}

	/// Puts the state in place.
	///
	/// # Errors
	/// None: every command applies.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Open => super::open(app),
			Self::Close => super::close(app),
			Self::New => super::new_conversation(app),
			Self::Ask(text) => {
				app.ui.set_input_value(app.carly.nodes.input, "");
				super::ask(app, text);
			},
			Self::Stream(text) => super::apply(app, Event::Reply(text.clone())),
			Self::Reply(text) => super::apply(app, Event::Done(Origin::User, text.clone(), None)),
			Self::Fail(error) => {
				super::apply(app, Event::Done(Origin::User, String::new(), Some(error.clone())));
			},
			Self::Chip(state, label) => {
				let id = format!("chip-{label}");
				super::apply(app, Event::Tool(id, label.clone(), *state));
			},
			Self::Tool(name, args) => {
				// Run again while a terminal wait has something to do: it types,
				// then answers.
				let outcome = app.carly.world.take().map_or_else(
					|| {
						let call =
							Call { id: String::from("world"), name: name.clone(), args: args.clone() };
						tools::run(app, &call)
					},
					tools::Outcome::Wait,
				);
				let answer = match outcome {
					tools::Outcome::Now(answer) => Some(answer),
					tools::Outcome::Wait(mut wait) => {
						let answer = tools::step(app, &mut wait, Instant::now());
						if answer.is_none() {
							app.carly.world = Some(wait);
							return Ok(Settle::Retry(waited));
						}
						answer
					},
				};
				app.carly.last = answer;
			},
			Self::Voice(phase, level) => {
				app.carly.voice = match phase {
					Some(phase) => VoiceView { on: true, phase: phase.clone(), level: *level },
					None => VoiceView::default(),
				};
				let root = app.carly.nodes.root;
				app.ui.style(root).var("--cy-level", level.min(1.0));
			},
			Self::Heard(text) => super::apply_voice(app, Voice::Heard(text.clone(), true)),
			Self::Said(text) => super::apply_voice(app, Voice::Said(text.clone(), true)),
			Self::Alert(text) => super::alert(app, text),
			Self::Context => {
				let target = app.carly.target.or_else(|| app.session.focus_id());
				app.carly.last = Some(Answer::ok(tools::context(app, target)));
			},
		}
		super::sync(app);
		Ok(Settle::After(350.0))
	}
}

/// Whether a `carly tool` wait has something to do (type or answer).
fn waited(app: &Tern) -> bool {
	app.carly
		.world
		.as_ref()
		.is_none_or(|wait| tools::due(app, wait, Instant::now()))
}

impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Open => write!(f, "carly open"),
			Self::Close => write!(f, "carly close"),
			Self::New => write!(f, "carly new"),
			Self::Ask(text) => write!(f, "carly ask {text:?}"),
			Self::Stream(text) => write!(f, "carly stream {text:?}"),
			Self::Reply(text) => write!(f, "carly reply {text:?}"),
			Self::Fail(text) => write!(f, "carly fail {text:?}"),
			Self::Chip(state, label) => {
				let state = match state {
					ToolState::Running => "run",
					ToolState::Done => "ok",
					ToolState::Failed => "bad",
				};
				write!(f, "carly chip {state} {label:?}")
			},
			Self::Tool(name, args) => write!(f, "carly tool {name} {args}"),
			Self::Voice(Some(phase), level) => write!(f, "carly voice {phase} {level}"),
			Self::Voice(None, _) => write!(f, "carly voice off"),
			Self::Heard(text) => write!(f, "carly heard {text:?}"),
			Self::Said(text) => write!(f, "carly said {text:?}"),
			Self::Alert(text) => write!(f, "carly alert {text:?}"),
			Self::Context => write!(f, "carly context"),
		}
	}
}
