//! The `carly` world command: Carly's states without omp (headless windows
//! never start it), and her Tern tools run for real.
//!
//! - `carly open|close|new`: show her with the keys, close her, start a new
//!   conversation.
//! - `carly paste text "<text>"|image <width> <height>|file "<path>"`: the
//!   clipboard (a gray bitmap for `image`) pasted into her field, which she
//!   opens with the keys first ([`super::attach`]).
//! - `carly ask "<text>"`: a question as typed, under way.
//! - `carly queue "<text>"`: a question as typed that omp has not started.
//! - `carly stream "<markdown>"`, `carly reply "<markdown>"`: the turn under
//!   way's answer so far, or its last answer (the turn ends).
//! - `carly step run|ok|bad "<label>"`: a tool call on the turn under way;
//!   `carly command run|ok|bad "<command line>"`: a command her Lua ran.
//! - `carly fail "<message>"`: the turn under way, else the question waiting,
//!   fails.
//! - `carly tool <name> [<json>]`: runs one of her Tern tools in this window
//!   (`state.carly.last_tool` holds the answer; pending calls settle before the
//!   command does).
//! - `carly lua "<code>"`: runs her `lua` tool and shows its output in a turn.
//! - `carly voice connecting|listening|speaking|working|muted|error|off
//!   [<level>]`, `carly heard "<text>"`, `carly said "<text>"`: the realtime
//!   voice.
//! - `carly task add|fire|run|fail|event`: scheduled tasks and their outcomes.
//! - `carly last ["<contains>"]`: shows the last tool answer or queued canvas
//!   request, optionally requiring that it contains the given text.
//! - `carly ok`: requires that the last tool answer exists and is no error.
//! - `carly context`: what a question asked now would carry
//!   (`state.carly.last_tool`).
//! - `carly history "<file>"`: what omp kept from before this window, as its
//!   `get_messages` answers it (a JSON array of omp's messages), for Carly
//!   blocks ([`super::block`]).

use std::{fmt, path::PathBuf, sync::Arc, time::Instant};

use serde_json::Value;
use stencil_carly::{
	Answer, Call, Event, Origin, ToolState, Voice,
	schedule::{By, TaskId},
};
use stencil_color::Rgba8;
use stencil_window::{ClipboardData, CommandError, Settle};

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
	/// `carly paste text|image|file …`.
	Paste(Clip),
	/// `carly ask "<text>"`.
	Ask(String),
	/// `carly queue "<text>"`.
	Queue(String),
	/// `carly stream "<markdown>"`.
	Stream(String),
	/// `carly reply "<markdown>"`.
	Reply(String),
	/// `carly step|command run|ok|bad "<label>"`.
	Step {
		/// `run`, `ok` or `bad`.
		state:   ToolState,
		/// What the step does.
		label:   String,
		/// `carly command`: the label is a command line.
		command: bool,
	},
	/// `carly fail "<message>"`.
	Fail(String),
	/// `carly tool <name> [<json>]`.
	Tool(String, Value),
	/// `carly lua "<code>"`.
	Lua(String),
	/// `carly voice <phase>|off [<level>]`.
	Voice(Option<String>, f32),
	/// `carly heard "<text>"`.
	Heard(String),
	/// `carly said "<text>"`.
	Said(String),
	/// `carly context`.
	Context,
	/// `carly last ["<contains>"]`.
	Last(Option<String>),
	/// `carly ok`: the last tool answer exists and is no error (a scenario's
	/// assertion after `carly lua`, whose own errors only show in the card).
	Ok,
	/// Creates a task from its Lua API JSON spec.
	TaskAdd(Value),
	/// Fires a task's check or model turn.
	TaskFire(TaskId),
	/// Settles a simulated task turn.
	TaskRun(TaskId, String),
	/// Fails a simulated task turn.
	TaskFail(TaskId, String),
	/// Delivers a simulated shell completion event.
	TaskEvent(u64, i32, String),
	/// `carly history "<file>"`.
	History(PathBuf),
}

/// What `carly paste` puts on the clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
	/// `text "<text>"`.
	Text(String),
	/// `image <width> <height>`: a gray bitmap.
	Image(u32, u32),
	/// `file "<path>"`.
	File(PathBuf),
}

impl Clip {
	/// The clipboard holding it.
	fn data(&self) -> ClipboardData {
		match self {
			Self::Text(text) => ClipboardData { text: Some(text.clone()), ..ClipboardData::default() },
			Self::Image(width, height) => ClipboardData {
				image: Some(stencil_window::Image {
					width:    *width,
					height:   *height,
					scale:    1.0,
					pixels:   Arc::from(vec![
						Rgba8::new(128, 128, 128, 255);
						*width as usize * *height as usize
					]),
					template: false,
				}),
				..ClipboardData::default()
			},
			Self::File(path) => {
				ClipboardData { files: vec![path.clone()], ..ClipboardData::default() }
			},
		}
	}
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
			Some("task") => {
				let id = || {
					words
						.get(2)
						.and_then(|n| n.parse::<u32>().ok())
						.map(TaskId)
						.ok_or_else(|| String::from("task id: expected an integer"))
				};
				let text = || words.get(3..).map(|w| w.join(" ")).unwrap_or_default();
				match words.get(1).copied() {
					Some("add") => Self::TaskAdd(
						serde_json::from_str(&words.get(2..).unwrap_or_default().join(" "))
							.map_err(|why| format!("task spec: {why}"))?,
					),
					Some("fire") => Self::TaskFire(id()?),
					Some("run") => Self::TaskRun(id()?, text()),
					Some("fail") => Self::TaskFail(id()?, text()),
					Some("event") if words.get(2) == Some(&"command_finished") => {
						let pane = words
							.get(3)
							.and_then(|v| v.parse().ok())
							.ok_or("task event pane: expected integer")?;
						let status = words
							.get(4)
							.and_then(|v| v.parse().ok())
							.ok_or("task event status: expected integer")?;
						Self::TaskEvent(pane, status, words.get(5..).unwrap_or_default().join(" "))
					},
					_ => return Err(String::from("carly task takes add, fire, run, fail or event")),
				}
			},
			Some("open") => Self::Open,
			Some("close") => Self::Close,
			Some("new") => Self::New,
			Some("paste") => {
				let text = || {
					words
						.get(2..)
						.map(|w| w.join(" "))
						.filter(|w| !w.is_empty())
				};
				let size = |at: usize| words.get(at).and_then(|w| w.parse::<u32>().ok());
				let clip = match words.get(1).copied() {
					Some("text") => text().map(Clip::Text),
					Some("image") => size(2).zip(size(3)).map(|(w, h)| Clip::Image(w, h)),
					Some("file") => text().map(|path| Clip::File(PathBuf::from(path))),
					_ => None,
				};
				Self::Paste(clip.ok_or_else(|| {
					String::from(
						"carly paste takes text \"<text>\", image <width> <height> or file \"<path>\"",
					)
				})?)
			},
			Some("ask") => Self::Ask(rest()?),
			Some("queue") => Self::Queue(rest()?),
			Some("stream") => Self::Stream(rest()?),
			Some("reply") => Self::Reply(rest()?),
			Some("fail") => Self::Fail(rest()?),
			Some("lua") => Self::Lua(rest()?),
			Some(verb @ ("step" | "command")) => {
				let state = match words.get(1).copied() {
					Some("run") => ToolState::Running,
					Some("ok") => ToolState::Done,
					Some("bad") => ToolState::Failed,
					_ => return Err(format!("carly {verb} takes run, ok or bad, then a label")),
				};
				let label = words.get(2..).map(|w| w.join(" ")).unwrap_or_default();
				Self::Step { state, label, command: verb == "command" }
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
			Some("context") => Self::Context,
			Some("last") => Self::Last(rest().ok()),
			Some("ok") => Self::Ok,
			Some("history") => Self::History(PathBuf::from(rest()?)),
			_ => {
				return Err(String::from(
					"carly takes open, close, new, paste, ask, queue, stream, reply, step, command, \
					 fail, tool, voice, heard, said, task, lua, last, ok, context or history",
				));
			},
		})
	}

	/// Puts the state in place.
	///
	/// # Errors
	/// `carly last` fails when no answer exists or its required text is absent.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::TaskAdd(spec) => {
				let id =
					super::tasks::add(app, spec.clone(), By::User).map_err(CommandError::Failed)?;
				app.carly.last = Some(Answer::ok(id.0.to_string()));
			},
			Self::TaskFire(id) => super::tasks::run_now(app, *id),
			Self::TaskRun(id, text) | Self::TaskFail(id, text) => {
				if !app
					.carly
					.turns
					.iter()
					.any(|t| t.task == Some(*id) && !t.done)
				{
					super::apply(app, Event::Started(Origin::Task(*id)));
				}
				let failed = matches!(self, Self::TaskFail(..));
				super::apply(
					app,
					Event::Done(
						Origin::Task(*id),
						if failed { String::new() } else { text.clone() },
						failed.then(|| text.clone()),
					),
				);
			},
			Self::TaskEvent(pane, status, line) => {
				super::tasks::events(app, &[crate::plugins::Event::CommandFinished {
					pane:    *pane,
					status:  *status,
					line:    line.clone(),
					took_ms: 1200,
				}]);
			},
			Self::Paste(clip) => {
				if !super::attach::takes_paste(app) {
					super::open(app);
				}
				super::attach::paste(app, clip.data());
			},
			Self::Open => super::open(app),
			Self::Close => super::close(app),
			Self::New => super::new_conversation(app),
			Self::Ask(text) => {
				app.ui.set_input_value(app.carly.nodes.input, text);
				super::submit(app);
				if !app.carly.turns.iter().any(|t| t.started && !t.done) {
					super::apply(app, Event::Started(Origin::User));
				}
			},
			Self::Queue(text) => {
				app.ui.set_input_value(app.carly.nodes.input, text);
				super::submit(app);
			},
			Self::Stream(text) => super::apply(app, Event::Reply(text.clone())),
			Self::Reply(text) => {
				super::apply(app, Event::Started(Origin::User));
				super::apply(app, Event::Done(Origin::User, text.clone(), None));
			},
			Self::Fail(error) => {
				super::apply(app, Event::Done(Origin::User, String::new(), Some(error.clone())));
			},
			Self::Step { state, label, command } => super::record(app, super::Step {
				id:      format!("step-{label}"),
				label:   label.clone(),
				state:   *state,
				command: *command,
			}),
			Self::Lua(code) => {
				if app.carly.world.is_none() {
					super::push(app, super::Turn::new(super::Kind::Asked, code.clone()));
					super::apply(app, Event::Started(Origin::User));
				}
				let settle =
					Self::Tool(String::from("lua"), serde_json::json!({ "code": code })).run(app)?;
				if app.carly.world.is_none() {
					if let Some(answer) = app.carly.last.clone() {
						super::apply(app, Event::Done(Origin::User, literal(&answer.text), None));
						super::sync(app);
					}
				}
				return Ok(settle);
			},
			Self::Tool(name, args) => {
				// Advance pending calls until they answer.
				let outcome = app.carly.world.take().map_or_else(
					|| {
						let call = Call {
							id:     String::from("world"),
							name:   name.clone(),
							args:   args.clone(),
							origin: Origin::User,
						};
						tools::run(app, &call)
					},
					tools::Outcome::Wait,
				);
				let answer = match outcome {
					tools::Outcome::Now(answer) => Some(answer),
					tools::Outcome::Wait(mut wait) => {
						let answer = wait.step(app, Instant::now());
						if answer.is_none() {
							app.carly.world = Some(wait);
							// World calls start outside Tern::poll; arm window/plugin
							// callbacks before waiting, even when no shell wake
							// arrives.
							app.poll();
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
			Self::Ok => {
				let answer = app
					.carly
					.last
					.as_ref()
					.ok_or_else(|| CommandError::Failed(String::from("carly ok: no answer")))?;
				if answer.error {
					return Err(CommandError::Failed(format!("carly ok: {}", answer.text)));
				}
			},
			Self::Last(contains) => {
				let answer = app
					.carly
					.last
					.clone()
					.ok_or_else(|| CommandError::Failed(String::from("carly last: no answer")))?;
				if let Some(contains) = contains
					&& !answer.text.contains(contains)
				{
					return Err(CommandError::Failed(format!(
						"carly last: answer does not contain {contains:?}; answer was {:?}",
						answer.text,
					)));
				}
				if super::current(app).is_none() {
					super::push(
						app,
						super::Turn::new(super::Kind::Asked, String::from("Last tool result")),
					);
					super::apply(app, Event::Started(Origin::Action));
				}
				super::apply(app, Event::Done(Origin::Action, literal(&answer.text), None));
				super::open(app);
			},
			Self::Context => {
				let target = app.carly.target.or_else(|| app.session.focus_id());
				app.carly.last = Some(Answer::ok(tools::context(app, target)));
			},
			Self::History(file) => {
				let failed = |why: String| {
					CommandError::Failed(format!("carly history {}: {why}", file.display()))
				};
				let text = std::fs::read_to_string(file).map_err(|e| failed(e.to_string()))?;
				let messages: Vec<Value> =
					serde_json::from_str(&text).map_err(|e| failed(e.to_string()))?;
				let exchanges = stencil_carly::history::exchanges(&messages, super::tool_label);
				app.carly.past = super::Past::Loading;
				super::apply(app, Event::History(Ok(exchanges)));
			},
		}
		super::sync(app);
		Ok(Settle::After(350.0))
	}
}

/// Preserves raw Lua output when the headless card renders Markdown.
fn literal(text: &str) -> String {
	let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
	let fence = "`".repeat(longest.max(2) + 1);
	format!("{fence}text\n{text}\n{fence}")
}

/// Whether a `carly tool` wait has something to do (type or answer).
fn waited(app: &Tern) -> bool {
	app.carly
		.world
		.as_ref()
		.is_none_or(|wait| wait.due(app, Instant::now()))
}

#[cfg(test)]
mod tests {
	use super::literal;

	#[test]
	fn last_shows_new_context_after_the_previous_turn_completed() {
		use super::Script;
		use crate::{session::Session, settings::Settings, view::Tern};

		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		Script::Ask(String::from("a question"))
			.run(&mut app)
			.unwrap();
		Script::Reply(String::from("previous answer"))
			.run(&mut app)
			.unwrap();
		Script::Context.run(&mut app).unwrap();
		Script::Last(Some(String::from("Window outline")))
			.run(&mut app)
			.unwrap();
		let turn = app.carly.turns.last().unwrap();
		assert!(turn.reply.contains("Window outline"));
		assert!(!turn.reply.contains("previous answer"));
	}

	#[test]
	fn lua_output_preserves_lines_and_cannot_close_its_display_fence() {
		let output = "hello\n→ 42\n```\nstack traceback:\nlua#3:1";
		assert_eq!(literal(output), format!("````text\n{output}\n````"));
		assert_eq!(literal("plain"), "```text\nplain\n```");
	}
}

impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::TaskAdd(spec) => write!(f, "carly task add {spec}"),
			Self::TaskFire(id) => write!(f, "carly task fire {}", id.0),
			Self::TaskRun(id, text) => write!(f, "carly task run {} {text:?}", id.0),
			Self::TaskFail(id, text) => write!(f, "carly task fail {} {text:?}", id.0),
			Self::TaskEvent(pane, status, line) => {
				write!(f, "carly task event command_finished {pane} {status} {line:?}")
			},
			Self::Open => write!(f, "carly open"),
			Self::Close => write!(f, "carly close"),
			Self::New => write!(f, "carly new"),
			Self::Paste(Clip::Text(text)) => write!(f, "carly paste text {text:?}"),
			Self::Paste(Clip::Image(width, height)) => write!(f, "carly paste image {width} {height}"),
			Self::Paste(Clip::File(path)) => write!(f, "carly paste file {:?}", path.display()),
			Self::Ask(text) => write!(f, "carly ask {text:?}"),
			Self::Queue(text) => write!(f, "carly queue {text:?}"),
			Self::Stream(text) => write!(f, "carly stream {text:?}"),
			Self::Reply(text) => write!(f, "carly reply {text:?}"),
			Self::Fail(text) => write!(f, "carly fail {text:?}"),
			Self::Step { state, label, command } => {
				let verb = if *command { "command" } else { "step" };
				let state = match state {
					ToolState::Running => "run",
					ToolState::Done => "ok",
					ToolState::Failed => "bad",
				};
				write!(f, "carly {verb} {state} {label:?}")
			},
			Self::Tool(name, args) => write!(f, "carly tool {name} {args}"),
			Self::Lua(code) => write!(f, "carly lua {code:?}"),
			Self::Last(Some(contains)) => write!(f, "carly last {contains:?}"),
			Self::Last(None) => write!(f, "carly last"),
			Self::Ok => write!(f, "carly ok"),
			Self::Voice(Some(phase), level) => write!(f, "carly voice {phase} {level}"),
			Self::Voice(None, _) => write!(f, "carly voice off"),
			Self::Heard(text) => write!(f, "carly heard {text:?}"),
			Self::Said(text) => write!(f, "carly said {text:?}"),
			Self::Context => write!(f, "carly context"),
			Self::History(file) => write!(f, "carly history {:?}", file.display()),
		}
	}
}
