//! The conversation: one omp child per window, the work queued for it and
//! what the window hears back.
//!
//! The [`Agent`] lives on the window's thread. Work goes through a queue run
//! one job at a time (a prompt settles on its `prompt_result`); the child
//! starts with the first job and stops after [`Config::idle`] with nothing to
//! do. What omp says comes back from [`Agent::poll`] as [`Event`]s: the visible
//! turn's reply and tool chips, the host's tool calls to run and answer
//! ([`Agent::answer`]), heartbeat alerts and the voice's state. Memory tools
//! run here, never reaching the host.
//!
//! A conversation spans a day: the child resumes it (`--continue`) until
//! the date changes, then a silent memory flush lets Carly save what matters
//! before a new one starts ([`Agent::new_conversation`] does the same on
//! request).

use std::{
	collections::VecDeque,
	fmt::Write as _,
	fs,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use jiff::{Timestamp, Zoned, civil::Date};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
	heartbeat::{self, Beats},
	memory::{self, Workspace},
	prompt,
	rpc::{Launcher, Process, Wake},
};

/// How long the child may sit idle before it is stopped (it holds hundreds
/// of megabytes).
pub const IDLE: Duration = Duration::from_mins(10);

/// How long a heartbeat waits when Carly is busy before it tries again.
const BEAT_RETRY: Duration = Duration::from_mins(1);

/// The events Carly's child streams (the rest are filtered out by omp).
const EVENTS: &[&str] = &[
	"agent_start",
	"agent_end",
	"message_update",
	"message_end",
	"tool_execution_start",
	"tool_execution_end",
];

/// How Carly runs.
pub struct Config {
	/// Builds the omp command.
	pub launcher:  Launcher,
	/// The omp model selector (`@smol`).
	pub model:     String,
	/// The memory workspace ([`Workspace`]).
	pub workspace: PathBuf,
	/// This window's own state: the system prompt, omp's sessions and the
	/// conversation's day.
	pub state:     PathBuf,
	/// What the host says about itself.
	pub host:      prompt::Host,
	/// The host's tools.
	pub tools:     Vec<Tool>,
	/// How long an idle child lives.
	pub idle:      Duration,
}

/// A tool the host runs: what omp shows the model.
#[derive(Clone, Debug)]
pub struct Tool {
	/// Its name (`focus_block`).
	pub name:        &'static str,
	/// A short human label (`Focus block`).
	pub label:       &'static str,
	/// What it does, for the model.
	pub description: String,
	/// Its arguments' JSON schema.
	pub parameters:  Value,
}

/// Where a turn came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
	/// Typed into the popup.
	User,
	/// Delegated by the realtime voice.
	Voice,
	/// The heartbeat (silent unless it alerts).
	Heartbeat,
	/// The memory flush before a new conversation (silent).
	Flush,
}

impl Origin {
	/// Whether the window shows the turn as it happens.
	pub const fn shown(self) -> bool {
		matches!(self, Self::User | Self::Voice)
	}
}

/// What a tool chip shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
	/// Running.
	Running,
	/// Finished.
	Done,
	/// Failed.
	Failed,
}

/// A host tool call to run and [answer](Agent::answer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
	/// The call's id (what the answer names).
	pub id:   String,
	/// The tool.
	pub name: String,
	/// Its arguments.
	pub args: Value,
}

/// A tool's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
	/// What the model reads.
	pub text:  String,
	/// The call failed (`text` says why).
	pub error: bool,
}

impl Answer {
	/// A successful answer.
	pub fn ok(text: impl Into<String>) -> Self {
		Self { text: text.into(), error: false }
	}

	/// A failure.
	pub fn err(text: impl Into<String>) -> Self {
		Self { text: text.into(), error: true }
	}
}

/// The realtime voice's state.
#[derive(Clone, Debug, PartialEq)]
pub enum Voice {
	/// Connecting, listening, speaking, working, muted or error.
	Phase(String),
	/// Microphone and speaker levels (0–1).
	Levels(f32, f32),
	/// What the user is saying (final once the turn ends).
	Heard(String, bool),
	/// What Carly is saying.
	Said(String, bool),
	/// The voice stopped, with why when it failed.
	Ended(Option<String>),
}

/// What the window hears from [`Agent::poll`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
	/// A shown turn started.
	Started(Origin),
	/// The shown turn's reply so far (Markdown, whole).
	Reply(String),
	/// A tool of the shown turn started or ended: its call id and label.
	Tool(String, String, ToolState),
	/// A host tool to run.
	Call(Call),
	/// omp gave up on a call the host has not answered yet.
	Cancel(String),
	/// A shown turn ended: its reply, and the error when it failed.
	Done(Origin, String, Option<String>),
	/// The heartbeat is due: answer with [`Agent::beat`].
	Beat,
	/// The heartbeat found something.
	Alert(String),
	/// The realtime voice.
	Voice(Voice),
	/// omp could not start or stopped with work in flight.
	Failed(String),
}

/// A job for the child, run one at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Job {
	/// A prompt; settles on its `prompt_result`.
	Prompt(String, Origin),
	/// Archive the conversation and start a new one.
	NewSession,
}

/// The conversation's day, kept in [`Config::state`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Day {
	/// The day the conversation started.
	day:   Option<Date>,
	/// The turns the user took in it.
	turns: u32,
}

/// The running child and what is in flight on it.
struct Child {
	/// The process.
	process: Process,
	/// The job sent and not settled, with its request id.
	job:     Option<(String, Job)>,
	/// The agent run streaming now.
	turn:    Option<Turn>,
	/// The id of a `live_start` waiting for its response.
	live:    Option<String>,
}

/// One agent run, from `agent_start` to its settling.
#[derive(Default)]
struct Turn {
	/// Where it came from.
	origin: Option<Origin>,
	/// Assistant messages' visible text, by message id, in order.
	texts:  Vec<(String, String)>,
	/// The last assistant message's error.
	error:  Option<String>,
	/// The reply changed since the window last heard it.
	dirty:  bool,
}

impl Turn {
	/// The reply: the messages' text, a blank line apart.
	fn text(&self) -> String {
		self
			.texts
			.iter()
			.map(|(_, text)| text.trim())
			.filter(|text| !text.is_empty())
			.collect::<Vec<_>>()
			.join("\n\n")
	}

	/// Message `id`'s text, made on first use.
	fn message(&mut self, id: &str) -> &mut String {
		let at = self
			.texts
			.iter()
			.position(|(m, _)| m == id)
			.unwrap_or_else(|| {
				self.texts.push((id.to_owned(), String::new()));
				self.texts.len() - 1
			});
		&mut self.texts[at].1
	}
}

/// Carly's agent: one window's assistant.
pub struct Agent {
	/// How it runs.
	config:    Config,
	/// The memory.
	workspace: Workspace,
	/// Pokes the window when frames arrive.
	wake:      Option<Wake>,
	/// The child, while it runs.
	child:     Option<Child>,
	/// Jobs waiting for the child.
	queue:     VecDeque<Job>,
	/// What the window hears next.
	events:    Vec<Event>,
	/// The last request id.
	next:      u64,
	/// When something last happened (the idle stop counts from it).
	active:    Instant,
	/// The heartbeat's interval (`None`: off).
	every:     Option<Duration>,
	/// When the heartbeat is next looked at.
	beat_at:   Option<Instant>,
	/// The voice is on (or starting).
	voice:     bool,
}

impl Agent {
	/// Carly over `config`; nothing starts until the first job.
	pub fn new(config: Config) -> Self {
		let workspace = Workspace::new(config.workspace.clone());
		Self {
			config,
			workspace,
			wake: None,
			child: None,
			queue: VecDeque::new(),
			events: Vec::new(),
			next: 0,
			active: Instant::now(),
			every: None,
			beat_at: None,
			voice: false,
		}
	}

	/// Sets how the window is woken (before the first job).
	pub fn set_wake(&mut self, wake: Wake) {
		self.wake = Some(wake);
	}

	/// The memory workspace.
	pub const fn workspace(&self) -> &Workspace {
		&self.workspace
	}

	/// Uses `model` from the next start (a running child is stopped when
	/// idle, so the change applies at once).
	pub fn set_model(&mut self, model: &str) {
		if self.config.model != model {
			model.clone_into(&mut self.config.model);
			if self.idle() {
				self.child = None;
			}
		}
	}

	/// Runs the heartbeat every `every` (`None`: never).
	pub fn set_heartbeat(&mut self, every: Option<Duration>) {
		if self.every == every {
			return;
		}
		self.every = every;
		self.beat_at = every.map(|every| {
			let due = Beats::load(&self.beats_file()).due_in(every, Timestamp::now());
			Instant::now() + due
		});
	}

	/// Whether a job or turn is in flight or waiting.
	pub fn busy(&self) -> bool {
		!self.queue.is_empty()
			|| self
				.child
				.as_ref()
				.is_some_and(|c| c.job.is_some() || c.turn.is_some())
	}

	/// Whether the voice is on.
	pub const fn voice(&self) -> bool {
		self.voice
	}

	/// Whether the child runs.
	pub const fn running(&self) -> bool {
		self.child.is_some()
	}

	/// Asks Carly `text`, the host's `context` ahead of it.
	pub fn ask(&mut self, text: &str, context: &str) {
		self.rollover();
		self
			.queue
			.push_back(Job::Prompt(prompt::request(context, text), Origin::User));
		self.pump();
	}

	/// Runs a heartbeat now (after [`Event::Beat`]): `false` when skipped,
	/// because the checklist holds no task or Carly is busy (then it tries
	/// again shortly).
	pub fn beat(&mut self, context: &str) -> bool {
		let Some(every) = self.every else {
			return false;
		};
		if self.busy() || self.voice {
			self.beat_at = Some(Instant::now() + BEAT_RETRY);
			return false;
		}
		self.beat_at = Some(Instant::now() + every);
		let beats = Beats { last: Some(Timestamp::now()) };
		if let Err(e) = beats.save(&self.beats_file()) {
			tracing::warn!(error = %e, "cannot record carly's heartbeat");
		}
		let Some(checklist) = self.workspace.checklist() else {
			return false;
		};
		self.rollover();
		let text = prompt::request(context, &heartbeat::prompt(&checklist));
		self.queue.push_back(Job::Prompt(text, Origin::Heartbeat));
		self.pump();
		true
	}

	/// Starts a new conversation: Carly saves what matters from this one
	/// first (when it had any turns).
	pub fn new_conversation(&mut self) {
		if self.load_day().turns == 0 {
			return;
		}
		self
			.queue
			.push_back(Job::Prompt(String::from(prompt::FLUSH), Origin::Flush));
		self.queue.push_back(Job::NewSession);
		self.pump();
	}

	/// Stops what Carly is doing: the running turn ends, waiting prompts go.
	pub fn abort(&mut self) {
		self
			.queue
			.retain(|job| !matches!(job, Job::Prompt(_, Origin::User)));
		if let Some(child) = &self.child
			&& (child.job.is_some() || child.turn.is_some())
		{
			child.process.send(&json!({ "type": "abort" }));
		}
	}

	/// Starts the realtime voice (`voice` names it; empty: omp's setting).
	pub fn voice_start(&mut self, voice: &str) {
		if self.voice {
			return;
		}
		self.voice = true;
		self.ensure_child();
		let id = self.id();
		let mut frame = json!({ "id": id, "type": "live_start", "instructions": prompt::LIVE });
		if !voice.trim().is_empty() {
			frame["voice"] = json!(voice.trim());
		}
		if let Some(child) = &mut self.child {
			child.process.send(&frame);
			child.live = Some(id);
		}
	}

	/// Stops the realtime voice.
	pub fn voice_stop(&mut self) {
		if !self.voice {
			return;
		}
		if let Some(child) = &self.child {
			child.process.send(&json!({ "type": "live_stop" }));
		}
	}

	/// Answers host tool call `id`.
	pub fn answer(&mut self, id: &str, answer: Answer) {
		self.active = Instant::now();
		if let Some(child) = &self.child {
			child.process.send(&json!({
				"type": "host_tool_result",
				"id": id,
				"result": { "content": [{ "type": "text", "text": answer.text }], "details": {} },
				"isError": answer.error,
			}));
		}
	}

	/// Applies what omp said and returns what the window should hear; stops
	/// an idle child and raises a due heartbeat.
	pub fn poll(&mut self, now: Instant) -> Vec<Event> {
		if let Some(child) = &self.child {
			let taken = child.process.take();
			if !taken.frames.is_empty() {
				self.active = now;
			}
			for frame in taken.frames {
				self.frame(frame);
			}
			if let Some(why) = taken.ended {
				self.ended(why);
			}
		}
		if let Some(turn) = self.child.as_mut().and_then(|c| c.turn.as_mut())
			&& turn.dirty
		{
			turn.dirty = false;
			if turn.origin.is_some_and(Origin::shown) {
				let text = turn.text();
				self.events.push(Event::Reply(text));
			}
		}
		self.pump();
		if self.idle() && now.duration_since(self.active) >= self.config.idle {
			tracing::debug!("stopping carly's idle omp");
			self.child = None;
		}
		if self.beat_at.is_some_and(|at| now >= at) {
			self.beat_at = None;
			self.events.push(Event::Beat);
		}
		std::mem::take(&mut self.events)
	}

	/// When [`Self::poll`] next has something to do on its own: the idle
	/// stop or the heartbeat.
	pub fn due(&self) -> Option<Instant> {
		let idle = self.idle().then(|| self.active + self.config.idle);
		match (idle, self.beat_at) {
			(Some(a), Some(b)) => Some(a.min(b)),
			(a, b) => a.or(b),
		}
	}

	/// Stops the child (the window closes).
	pub fn stop(&mut self) {
		self.child = None;
		self.queue.clear();
		self.voice = false;
	}

	/// Whether a running child has nothing to do.
	fn idle(&self) -> bool {
		!self.voice
			&& self.queue.is_empty()
			&& self
				.child
				.as_ref()
				.is_some_and(|c| c.job.is_none() && c.turn.is_none() && c.live.is_none())
	}

	/// The next request id.
	fn id(&mut self) -> String {
		self.next += 1;
		format!("c{}", self.next)
	}

	/// Sends the next job when the child is free, starting it first.
	fn pump(&mut self) {
		if self.queue.is_empty() {
			return;
		}
		self.ensure_child();
		let id = self.id();
		let Some(child) = self.child.as_mut().filter(|c| c.job.is_none()) else {
			return;
		};
		let Some(job) = self.queue.pop_front() else {
			return;
		};
		let frame = match &job {
			Job::Prompt(text, origin) => {
				let mut frame = json!({ "id": id, "type": "prompt", "message": text });
				// A voice turn may be streaming: this one follows it.
				if child.turn.is_some() {
					frame["streamingBehavior"] = json!("followUp");
				}
				tracing::debug!(origin = ?origin, "carly prompt sent");
				frame
			},
			Job::NewSession => json!({ "id": id, "type": "new_session" }),
		};
		child.process.send(&frame);
		child.job = Some((id, job));
		self.active = Instant::now();
	}

	/// Starts the child unless it runs: the system prompt as the workspace
	/// stands, the host's tools and Carly's, the event filter, and the
	/// conversation resumed (with a flush first when its day is over).
	fn ensure_child(&mut self) {
		if self.child.is_some() {
			return;
		}
		let Some(wake) = self.wake.clone() else {
			self
				.events
				.push(Event::Failed(String::from("Carly is not ready yet")));
			self.queue.clear();
			return;
		};
		match self.spawn(wake) {
			Ok(child) => self.child = Some(child),
			Err(why) => {
				self.queue.clear();
				self.voice = false;
				self.events.push(Event::Failed(why));
			},
		}
	}

	/// Writes the system prompt and starts omp.
	fn spawn(&mut self, wake: Wake) -> Result<Child, String> {
		if let Err(e) = self.workspace.ensure() {
			tracing::warn!(error = %e, "cannot seed carly's workspace");
		}
		let day = self.load_day();
		let today = Zoned::now().date();
		let resume = day.turns > 0;
		if resume && day.day != Some(today) && !self.queue.contains(&Job::NewSession) {
			self.queue.push_front(Job::NewSession);
			self
				.queue
				.push_front(Job::Prompt(String::from(prompt::FLUSH), Origin::Flush));
		} else if !resume {
			self.save_day(Day { day: Some(today), turns: 0 });
		}
		let state = &self.config.state;
		fs::create_dir_all(state.join("sessions"))
			.map_err(|e| format!("cannot prepare Carly's state: {e}"))?;
		let system =
			prompt::system(&self.config.host, &self.workspace, &self.workspace.bootstrap(today));
		let system_file = state.join("system.md");
		write_private(&system_file, &system)
			.map_err(|e| format!("cannot write Carly's prompt: {e}"))?;
		let mut args: Vec<String> = [
			"--mode",
			"rpc",
			"--no-tools",
			"--no-skills",
			"--no-rules",
			"--no-extensions",
			"--no-lsp",
			"--no-title",
		]
		.map(String::from)
		.to_vec();
		args.extend([
			String::from("--model"),
			self.config.model.clone(),
			String::from("--system-prompt"),
			system_file.display().to_string(),
			String::from("--session-dir"),
			state.join("sessions").display().to_string(),
		]);
		if resume {
			args.push(String::from("--continue"));
		}
		let process =
			Process::start(self.config.launcher.clone(), args, self.workspace.root().to_owned(), wake);
		let mut tools: Vec<Value> = self.config.tools.iter().map(definition).collect();
		tools.extend(memory_tools().iter().map(definition));
		process.send(&json!({ "type": "set_host_tools", "tools": tools }));
		process
			.send(&json!({ "type": "set_event_filter", "events": EVENTS, "messageUpdates": "delta" }));
		self.active = Instant::now();
		Ok(Child { process, job: None, turn: None, live: None })
	}

	/// Queues the flush and a new session when the conversation's day is
	/// over and it had turns.
	fn rollover(&mut self) {
		let day = self.load_day();
		let today = Zoned::now().date();
		if self.child.is_some()
			&& day.turns > 0
			&& day.day != Some(today)
			&& !self.queue.contains(&Job::NewSession)
		{
			self
				.queue
				.push_back(Job::Prompt(String::from(prompt::FLUSH), Origin::Flush));
			self.queue.push_back(Job::NewSession);
		}
	}

	/// Applies one frame.
	fn frame(&mut self, frame: Value) {
		let kind = frame
			.get("type")
			.and_then(Value::as_str)
			.unwrap_or_default();
		match kind {
			"response" => self.response(&frame),
			"prompt_result" => self.prompt_result(&frame),
			"agent_start" => self.agent_start(),
			"message_update" => self.message_update(&frame),
			"message_end" => self.message_end(&frame),
			"tool_execution_start" | "tool_execution_end" => self.tool_event(kind, &frame),
			"agent_end" => self.agent_end(&frame),
			"host_tool_call" => self.host_call(&frame),
			"host_tool_cancel" => {
				if let Some(id) = frame.get("targetId").and_then(Value::as_str) {
					self.events.push(Event::Cancel(id.to_owned()));
				}
			},
			"extension_ui_request" => self.ui_request(&frame),
			"live_phase" => {
				let phase = str_of(&frame, "phase");
				self.events.push(Event::Voice(Voice::Phase(phase)));
			},
			"live_levels" => {
				let level = |key| frame.get(key).and_then(Value::as_f64).unwrap_or(0.0) as f32;
				self
					.events
					.push(Event::Voice(Voice::Levels(level("input"), level("output"))));
			},
			"live_transcript" => {
				let text = str_of(&frame, "text");
				let done = frame.get("final").and_then(Value::as_bool).unwrap_or(false);
				let voice = if frame.get("role").and_then(Value::as_str) == Some("user") {
					Voice::Heard(text, done)
				} else {
					Voice::Said(text, done)
				};
				self.events.push(Event::Voice(voice));
			},
			"live_end" => {
				self.voice = false;
				let error = frame
					.get("error")
					.and_then(Value::as_str)
					.map(str::to_owned);
				self.events.push(Event::Voice(Voice::Ended(error)));
			},
			_ => {},
		}
	}

	/// A command's response: a failed job settles with its error, a failed
	/// voice start ends the voice, a new session starts the day afresh.
	fn response(&mut self, frame: &Value) {
		let Some(child) = &mut self.child else {
			return;
		};
		let id = frame.get("id").and_then(Value::as_str).unwrap_or_default();
		let ok = frame
			.get("success")
			.and_then(Value::as_bool)
			.unwrap_or(false);
		let error = || str_of(frame, "error");
		if child.live.as_deref() == Some(id) {
			child.live = None;
			if !ok {
				self.voice = false;
				let error = error();
				let error = if error.starts_with("Unknown command") {
					String::from("Voice needs a newer omp (`omp update`)")
				} else {
					error
				};
				self.events.push(Event::Voice(Voice::Ended(Some(error))));
			}
			return;
		}
		if child.job.as_ref().is_some_and(|(job, _)| job == id) {
			let Some((_, job)) = child.job.take() else {
				return;
			};
			match job {
				Job::NewSession => {
					if ok {
						self.save_day(Day { day: Some(Zoned::now().date()), turns: 0 });
					} else {
						tracing::warn!(error = %error(), "carly's new session failed");
					}
				},
				Job::Prompt(_, origin) if !ok => {
					let turn = child.turn.take();
					self.settle(origin, turn, Some(error()));
				},
				// Accepted: it settles on its `prompt_result`.
				job @ Job::Prompt(..) => child.job = Some((id.to_owned(), job)),
			}
			return;
		}
		if !ok {
			let command = str_of(frame, "command");
			tracing::warn!(command, error = %error(), "carly's omp refused a command");
			if command == "set_host_tools" {
				self
					.events
					.push(Event::Failed(format!("omp refused Carly's tools: {}", error())));
			}
		}
	}

	/// A prompt settled: its turn ends.
	fn prompt_result(&mut self, frame: &Value) {
		let Some(child) = &mut self.child else {
			return;
		};
		let id = frame.get("id").and_then(Value::as_str).unwrap_or_default();
		if child.job.as_ref().is_none_or(|(job, _)| job != id) {
			return;
		}
		let Some((_, Job::Prompt(_, origin))) = child.job.take() else {
			return;
		};
		let turn = child.turn.take();
		let error = match frame.get("status").and_then(Value::as_str) {
			Some("error") => Some(
				frame
					.pointer("/error/message")
					.and_then(Value::as_str)
					.unwrap_or("Carly's turn failed")
					.to_owned(),
			),
			Some("aborted") => Some(String::from("Stopped")),
			_ => None,
		};
		self.settle(origin, turn, error);
	}

	/// Tells the window how a turn of `origin` ended.
	fn settle(&mut self, origin: Origin, turn: Option<Turn>, error: Option<String>) {
		let text = turn.as_ref().map(Turn::text).unwrap_or_default();
		match origin {
			Origin::User | Origin::Voice => {
				let mut day = self.load_day();
				day.turns += 1;
				day.day.get_or_insert_with(|| Zoned::now().date());
				self.save_day(day);
				self.events.push(Event::Done(origin, text, error));
			},
			Origin::Heartbeat => match error {
				Some(error) => tracing::warn!(%error, "carly's heartbeat failed"),
				None if !heartbeat::is_ack(&text) => self.events.push(Event::Alert(text)),
				None => {},
			},
			Origin::Flush => {
				if let Some(error) = error {
					tracing::warn!(%error, "carly's memory flush failed");
				}
			},
		}
	}

	/// A run began: the job's, else the voice's delegation.
	fn agent_start(&mut self) {
		let Some(child) = &mut self.child else {
			return;
		};
		if child.turn.is_some() {
			return;
		}
		let origin = match &child.job {
			Some((_, Job::Prompt(_, origin))) => *origin,
			_ => Origin::Voice,
		};
		child.turn = Some(Turn { origin: Some(origin), ..Turn::default() });
		if origin.shown() {
			self.events.push(Event::Started(origin));
		}
	}

	/// Streams a text delta into its message.
	fn message_update(&mut self, frame: &Value) {
		let Some(turn) = self.child.as_mut().and_then(|c| c.turn.as_mut()) else {
			return;
		};
		let event = frame.get("assistantMessageEvent");
		if event.and_then(|e| e.get("type")).and_then(Value::as_str) != Some("text_delta") {
			return;
		}
		let id = str_of(frame, "messageId");
		let delta = event
			.and_then(|e| e.get("delta"))
			.and_then(Value::as_str)
			.unwrap_or_default();
		turn.message(&id).push_str(delta);
		turn.dirty = true;
	}

	/// An assistant message ended: its final text, and its error.
	fn message_end(&mut self, frame: &Value) {
		let Some(turn) = self.child.as_mut().and_then(|c| c.turn.as_mut()) else {
			return;
		};
		let Some(message) = frame
			.get("message")
			.filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
		else {
			return;
		};
		let text = visible_text(message);
		let id = str_of(frame, "messageId");
		*turn.message(&id) = text;
		turn.error = (message.get("stopReason").and_then(Value::as_str) == Some("error"))
			.then(|| str_of(message, "errorMessage"));
		turn.dirty = true;
	}

	/// A tool chip starts or ends.
	fn tool_event(&mut self, kind: &str, frame: &Value) {
		let Some(turn) = self.child.as_ref().and_then(|c| c.turn.as_ref()) else {
			return;
		};
		if !turn.origin.is_some_and(Origin::shown) {
			return;
		}
		let id = str_of(frame, "toolCallId");
		let name = str_of(frame, "toolName");
		let label = frame
			.get("intent")
			.and_then(Value::as_str)
			.filter(|i| !i.trim().is_empty())
			.map_or_else(|| self.label(&name), str::to_owned);
		let state = if kind == "tool_execution_start" {
			ToolState::Running
		} else if frame
			.get("isError")
			.and_then(Value::as_bool)
			.unwrap_or(false)
		{
			ToolState::Failed
		} else {
			ToolState::Done
		};
		self.events.push(Event::Tool(id, label, state));
	}

	/// A run ended: a voice turn settles on its terminal end (a prompt's
	/// waits for its `prompt_result`).
	fn agent_end(&mut self, frame: &Value) {
		if frame.get("isTerminal").and_then(Value::as_bool) == Some(false) {
			return;
		}
		let Some(child) = &mut self.child else {
			return;
		};
		if child.job.is_some() {
			return;
		}
		if let Some(turn) = child.turn.take() {
			let error = turn.error.clone();
			let origin = turn.origin.unwrap_or(Origin::Voice);
			self.settle(origin, Some(turn), error);
		}
	}

	/// A host tool call: memory runs here, the rest goes to the window.
	fn host_call(&mut self, frame: &Value) {
		let id = str_of(frame, "id");
		let name = str_of(frame, "toolName");
		let args = frame.get("arguments").cloned().unwrap_or_else(|| json!({}));
		if let Some(answer) = self.memory_call(&name, &args) {
			self.answer(&id, answer);
		} else {
			self.events.push(Event::Call(Call { id, name, args }));
		}
	}

	/// Runs memory tool `name`; `None` for any other tool.
	fn memory_call(&self, name: &str, args: &Value) -> Option<Answer> {
		let ws = &self.workspace;
		let text = |key| args.get(key).and_then(Value::as_str).unwrap_or_default();
		let number = |key, default: usize| {
			args
				.get(key)
				.and_then(Value::as_u64)
				.map_or(default, |n| n as usize)
		};
		Some(match name {
			"memory_search" => match ws.search(text("query"), number("limit", 20)) {
				Ok(hits) if hits.is_empty() => Answer::ok("No matches."),
				Ok(hits) => Answer::ok(
					hits
						.iter()
						.fold(String::new(), |mut out, h| {
							let _ = writeln!(out, "{}:{}: {}", h.path, h.line, h.text);
							out
						})
						.trim_end()
						.to_owned(),
				),
				Err(e) => Answer::err(format!("cannot search memory: {e}")),
			},
			"memory_get" => match ws.read(text("path"), number("from", 1), number("lines", 200)) {
				Ok(text) => Answer::ok(text),
				Err(e) => Answer::err(e),
			},
			"memory_write" => {
				let Some(target) = memory::Target::named(text("file")) else {
					return Some(Answer::err(
						"file must be daily, MEMORY.md, USER.md, SOUL.md or HEARTBEAT.md",
					));
				};
				let mode = if text("mode") == "replace" {
					memory::Mode::Replace
				} else {
					memory::Mode::Append
				};
				if text("text").trim().is_empty() && mode == memory::Mode::Append {
					return Some(Answer::err("text is empty"));
				}
				match ws
					.ensure()
					.and_then(|()| ws.write(target, text("text"), mode, &Zoned::now()))
				{
					Ok(file) => Answer::ok(format!("Saved to {file}.")),
					Err(e) => Answer::err(format!("cannot write memory: {e}")),
				}
			},
			_ => return None,
		})
	}

	/// Answers what an extension asks the user: Carly has no one to ask.
	fn ui_request(&self, frame: &Value) {
		let method = frame
			.get("method")
			.and_then(Value::as_str)
			.unwrap_or_default();
		if !matches!(method, "select" | "confirm" | "input" | "editor" | "ask") {
			return;
		}
		if let Some(child) = &self.child {
			let id = str_of(frame, "id");
			child
				.process
				.send(&json!({ "type": "extension_ui_response", "id": id, "cancelled": true }));
		}
	}

	/// The child ended: whatever was in flight fails with `why`.
	fn ended(&mut self, why: String) {
		let Some(child) = self.child.take() else {
			return;
		};
		tracing::debug!(reason = %why, "carly's omp ended");
		let mut said = false;
		if let Some((_, Job::Prompt(_, origin))) = child.job {
			self.settle(origin, child.turn, Some(why.clone()));
			said = origin.shown();
		} else if let Some(turn) = child.turn {
			let origin = turn.origin.unwrap_or(Origin::Voice);
			self.settle(origin, Some(turn), Some(why.clone()));
			said = origin.shown();
		}
		if self.voice {
			self.voice = false;
			self
				.events
				.push(Event::Voice(Voice::Ended(Some(why.clone()))));
			said = true;
		}
		if !self.queue.is_empty() {
			self.queue.clear();
			if !said {
				self.events.push(Event::Failed(why));
			}
		}
	}

	/// The host tool's label for `name` (memory tools have their own).
	fn label(&self, name: &str) -> String {
		self
			.config
			.tools
			.iter()
			.chain(memory_tools().iter())
			.find(|t| t.name == name)
			.map_or_else(|| name.to_owned(), |t| t.label.to_owned())
	}

	/// Where the heartbeat's last run is kept (shared by the windows).
	fn beats_file(&self) -> PathBuf {
		self
			.config
			.state
			.parent()
			.unwrap_or(&self.config.state)
			.join("heartbeat.json")
	}

	/// The conversation's day.
	fn load_day(&self) -> Day {
		fs::read(self.config.state.join("day.json"))
			.ok()
			.and_then(|bytes| serde_json::from_slice(&bytes).ok())
			.unwrap_or_default()
	}

	/// Records the conversation's day.
	fn save_day(&self, day: Day) {
		let file = self.config.state.join("day.json");
		let saved = fs::create_dir_all(&self.config.state)
			.and_then(|()| serde_json::to_vec(&day).map_err(std::io::Error::other))
			.and_then(|json| fs::write(&file, json));
		if let Err(e) = saved {
			tracing::warn!(error = %e, "cannot record carly's conversation day");
		}
	}
}

impl Drop for Agent {
	fn drop(&mut self) {
		self.stop();
	}
}

/// Carly's own tools: the memory.
pub fn memory_tools() -> &'static [Tool] {
	static TOOLS: std::sync::LazyLock<Vec<Tool>> = std::sync::LazyLock::new(|| {
		vec![
			Tool {
				name:        "memory_search",
				label:       "Search memory",
				description: String::from(
					"Search Carly's memory (MEMORY.md, USER.md, SOUL.md, HEARTBEAT.md and the daily \
					 notes, newest first) for lines holding every word of the query, any case.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"query": { "type": "string", "description": "Words to find." },
						"limit": { "type": "integer", "description": "Most lines (default 20, at most 40)." }
					},
					"required": ["query"]
				}),
			},
			Tool {
				name:        "memory_get",
				label:       "Read memory",
				description: String::from(
					"Read a file of Carly's workspace by its relative path (MEMORY.md, \
					 memory/2026-10-03.md), with line numbers.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"path": { "type": "string", "description": "Relative path inside the workspace." },
						"from": { "type": "integer", "description": "First line, 1-based (default 1)." },
						"lines": { "type": "integer", "description": "How many lines (default 200)." }
					},
					"required": ["path"]
				}),
			},
			Tool {
				name:        "memory_write",
				label:       "Remember",
				description: String::from(
					"Save to Carly's memory. file: daily (today's notes; appends a timed bullet), \
					 MEMORY.md (durable facts and decisions), USER.md (the user's preferences), \
					 SOUL.md (who Carly is) or HEARTBEAT.md (the heartbeat checklist). mode: append \
					 (default) or replace (the whole file: read it first and write it back edited).",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"file": { "type": "string", "enum": ["daily", "MEMORY.md", "USER.md", "SOUL.md", "HEARTBEAT.md"] },
						"text": { "type": "string", "description": "What to write (Markdown)." },
						"mode": { "type": "string", "enum": ["append", "replace"] }
					},
					"required": ["file", "text"]
				}),
			},
		]
	});
	&TOOLS
}

/// A tool as `set_host_tools` defines it: always in the model's schema.
fn definition(tool: &Tool) -> Value {
	json!({
		"name": tool.name,
		"label": tool.label,
		"description": tool.description,
		"parameters": tool.parameters,
		"loadMode": "essential",
	})
}

/// An assistant message's visible text: its text blocks, joined.
fn visible_text(message: &Value) -> String {
	message
		.get("content")
		.and_then(Value::as_array)
		.map(|blocks| {
			blocks
				.iter()
				.filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
				.filter_map(|b| b.get("text").and_then(Value::as_str))
				.collect::<Vec<_>>()
				.join("")
		})
		.unwrap_or_default()
}

/// String field `key` of `value` (empty when missing).
fn str_of(value: &Value, key: &str) -> String {
	value
		.get(key)
		.and_then(Value::as_str)
		.unwrap_or_default()
		.to_owned()
}

/// Writes `text` to `file` readable by its owner alone (it holds memory).
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
	#[cfg(unix)]
	{
		use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
		let mut out = fs::OpenOptions::new()
			.write(true)
			.create(true)
			.truncate(true)
			.mode(0o600)
			.open(file)?;
		out.write_all(text.as_bytes())
	}
	#[cfg(not(unix))]
	{
		fs::write(file, text)
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::{process::Command, sync::Arc, thread};

	use super::*;

	/// A stand-in for `omp --mode rpc`: logs its arguments and every line it
	/// reads to `$CARLY_FAKE_LOG`, accepts commands with an id, and answers
	/// prompts by what they say: `use-tool` calls the host's `focus_block`,
	/// `remember` calls `memory_write`, `crash` dies saying why, `alert-me`
	/// (a heartbeat checklist's task) alerts, any other heartbeat is all
	/// clear, anything else gets `Hello there` in two parts.
	const FAKE_OMP: &str = r#"
log="$CARLY_FAKE_LOG"
echo "args: $*" >> "$log"
echo '{"type":"ready"}'
reply() {
	echo '{"type":"agent_start"}'
	echo "{\"type\":\"message_update\",\"messageId\":\"m-$1\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"$2\"}}"
	echo "{\"type\":\"message_end\",\"messageId\":\"m-$1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"$2$3\"}],\"stopReason\":\"stop\"}}"
	echo '{"type":"agent_end"}'
	echo "{\"type\":\"prompt_result\",\"id\":\"$1\",\"status\":\"completed\",\"agentInvoked\":true,\"sessionSettled\":true}"
}
call() {
	echo "{\"type\":\"host_tool_call\",\"id\":\"h-$1\",\"toolCallId\":\"t-$1\",\"toolName\":\"$1\",\"arguments\":$2}"
	while IFS= read -r line; do
		printf '%s\n' "$line" >> "$log"
		case $line in *'"type":"host_tool_result"'*) return ;; esac
	done
}
while IFS= read -r line; do
	printf '%s\n' "$line" >> "$log"
	id=$(printf '%s' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
	case $line in
	*'"type":"prompt"'*)
		echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"prompt\",\"success\":true}"
		case $line in
		*crash*) echo "Error: boom" >&2; exit 1 ;;
		*use-tool*) call focus_block '{"block":"3"}'; reply "$id" "Focused" ;;
		*remember*) call memory_write '{"file":"daily","text":"likes tea"}'; reply "$id" "Saved" ;;
		*alert-me*) reply "$id" "Build failed" ;;
		*heartbeat*) reply "$id" "HEARTBEAT_OK" ;;
		*) reply "$id" "Hello" " there" ;;
		esac ;;
	*'"type":"new_session"'*) echo "{\"id\":\"$id\",\"type\":\"response\",\"command\":\"new_session\",\"success\":true}" ;;
	esac
done
"#;

	/// Carly on the fake omp, in a temporary home.
	struct Fake {
		/// Holds the workspace, state and script.
		dir:   tempfile::TempDir,
		/// The fake's log.
		log:   PathBuf,
		/// Carly.
		carly: Agent,
	}

	impl Fake {
		fn new() -> Self {
			let dir = tempfile::tempdir().expect("a temporary directory");
			let script = dir.path().join("omp.sh");
			let log = dir.path().join("omp.log");
			fs::write(&script, FAKE_OMP).unwrap();
			let carly = Self::carly(dir.path(), &script, &log);
			Self { dir, log, carly }
		}

		fn carly(root: &Path, script: &Path, log: &Path) -> Agent {
			let (script, log) = (script.to_owned(), log.to_owned());
			let launcher: Launcher = Arc::new(move || {
				let mut command = Command::new("/bin/sh");
				command.arg(&script).env("CARLY_FAKE_LOG", &log);
				Ok(command)
			});
			let mut carly = Agent::new(Config {
				launcher,
				model: String::from("@smol"),
				workspace: root.join("workspace"),
				state: root.join("state").join("main"),
				host: prompt::Host {
					name:  String::from("Tern"),
					guide: String::from("Blocks in tabs."),
				},
				tools: vec![Tool {
					name:        "focus_block",
					label:       "Focus block",
					description: String::from("Focuses a block."),
					parameters:  json!({ "type": "object", "properties": {} }),
				}],
				idle: IDLE,
			});
			carly.set_wake(Arc::new(|| {}));
			carly
		}

		/// A fresh Carly over the same home (a relaunch).
		fn relaunch(&mut self) {
			self.carly.stop();
			let script = self.dir.path().join("omp.sh");
			self.carly = Self::carly(self.dir.path(), &script, &self.log);
		}

		/// Polls until `done` holds for Carly and the events so far.
		fn until(&mut self, done: impl Fn(&Agent, &[Event]) -> bool) -> Vec<Event> {
			let deadline = Instant::now() + Duration::from_secs(10);
			let mut all = Vec::new();
			loop {
				all.extend(self.carly.poll(Instant::now()));
				if done(&self.carly, &all) {
					return all;
				}
				assert!(Instant::now() < deadline, "timed out with {all:?}");
				thread::sleep(Duration::from_millis(10));
			}
		}

		/// Polls until a shown turn settles.
		fn settled(&mut self) -> Vec<Event> {
			self.until(|_, events| events.iter().any(|e| matches!(e, Event::Done(..))))
		}

		fn log(&self) -> String {
			fs::read_to_string(&self.log).unwrap_or_default()
		}
	}

	#[test]
	fn a_question_streams_its_reply_and_settles_as_a_turn() {
		let mut fake = Fake::new();
		fake.carly.ask("hi", "Focused: block 3");
		let events = fake.settled();
		assert_eq!(events.first(), Some(&Event::Started(Origin::User)));
		assert_eq!(
			events.last(),
			Some(&Event::Done(Origin::User, String::from("Hello there"), None))
		);
		assert!(!fake.carly.busy());
		let log = fake.log();
		assert!(log.contains("--model @smol"), "{log}");
		assert!(!log.contains("--continue"), "a first conversation starts fresh: {log}");
		assert!(log.contains(r#""name":"focus_block","label":"Focus block""#), "{log}");
		assert!(log.contains(r#""properties":{}},"loadMode":"essential"}"#), "{log}");
		assert!(log.contains(r#""name":"memory_write""#), "{log}");
		assert!(log.contains(r"<context>\nFocused: block 3\n</context>\n\nhi"), "{log}");
		assert_eq!(fake.carly.load_day().turns, 1);
	}

	#[test]
	fn host_tools_reach_the_window_and_memory_stays_inside() {
		let mut fake = Fake::new();
		fake.carly.ask("use-tool", "");
		let events = fake.until(|_, events| events.iter().any(|e| matches!(e, Event::Call(_))));
		let call = events.iter().find_map(|e| match e {
			Event::Call(call) => Some(call.clone()),
			_ => None,
		});
		assert_eq!(
			call,
			Some(Call {
				id:   String::from("h-focus_block"),
				name: String::from("focus_block"),
				args: json!({ "block": "3" }),
			})
		);
		fake
			.carly
			.answer("h-focus_block", Answer::ok("Focused block 3"));
		let events = fake.settled();
		assert_eq!(events.last(), Some(&Event::Done(Origin::User, String::from("Focused"), None)));
		let log = fake.log();
		let answered = r#""result":{"content":[{"type":"text","text":"Focused block 3"}],"details":{}},"isError":false"#;
		assert!(log.contains(answered), "{log}");

		fake.carly.ask("remember", "");
		let events = fake.settled();
		assert!(!events.iter().any(|e| matches!(e, Event::Call(_))), "{events:?}");
		let notes = fs::read_to_string(fake.carly.workspace().daily(Zoned::now().date())).unwrap();
		assert!(notes.contains(" likes tea\n"), "{notes}");
		assert!(fake.log().contains("Saved to memory/"));
	}

	#[test]
	fn a_crash_fails_the_turn_in_omps_words() {
		let mut fake = Fake::new();
		fake.carly.ask("crash", "");
		let events = fake.settled();
		let failed =
			Event::Done(Origin::User, String::new(), Some(String::from("omp stopped: boom")));
		assert_eq!(events.last(), Some(&failed));
		assert!(!fake.carly.running());
	}

	#[test]
	fn the_heartbeat_speaks_only_to_alert_and_skips_an_empty_checklist() {
		let mut fake = Fake::new();
		fake.carly.set_heartbeat(Some(Duration::from_hours(1)));
		fake.carly.workspace().ensure().unwrap();
		assert!(!fake.carly.beat(""), "the seeded checklist holds no task");
		assert!(!fake.carly.running());

		let checklist = fake.carly.workspace().root().join(memory::HEARTBEAT);
		fs::write(&checklist, "- check the builds\n").unwrap();
		assert!(fake.carly.beat(""));
		let events = fake.until(|carly, _| !carly.busy());
		assert!(
			!events
				.iter()
				.any(|e| matches!(e, Event::Alert(_) | Event::Done(..))),
			"{events:?}"
		);

		fs::write(&checklist, "- alert-me when a build fails\n").unwrap();
		assert!(fake.carly.beat(""));
		let events = fake.until(|_, events| events.iter().any(|e| matches!(e, Event::Alert(_))));
		assert!(events.contains(&Event::Alert(String::from("Build failed"))), "{events:?}");
		assert!(
			!events
				.iter()
				.any(|e| matches!(e, Event::Started(_) | Event::Reply(_))),
			"{events:?}"
		);
		assert_eq!(fake.carly.load_day().turns, 0, "heartbeats are no turns of the user's");
	}

	#[test]
	fn a_new_day_flushes_memory_then_starts_a_new_conversation() {
		let mut fake = Fake::new();
		fake.carly.ask("hi", "");
		fake.settled();
		fake.relaunch();
		fake.carly.ask("again", "");
		fake.settled();
		assert_eq!(fake.log().matches("--continue").count(), 1, "today's conversation resumes");

		let yesterday = Zoned::now().date().yesterday().unwrap();
		fake.carly.save_day(Day { day: Some(yesterday), turns: 2 });
		fake.relaunch();
		fake.carly.ask("good morning", "");
		fake.settled();
		let log = fake.log();
		let flush = log.rfind("[memory flush]").expect("a flush");
		let new = log.rfind(r#""type":"new_session""#).expect("a new session");
		let ask = log.rfind("good morning").expect("the question");
		assert!(flush < new && new < ask, "{log}");
		assert_eq!(fake.carly.load_day(), Day { day: Some(Zoned::now().date()), turns: 1 });
	}
}
