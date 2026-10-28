//! The controller (← Hermes `app.ts`): one inline Tern surface (role
//! `omp.session`, so Tern's chat styles apply) over one ACP agent. It
//! installs the agent's adapter when needed, spawns the agent, runs
//! `initialize` and opens a session, folds `session/update`s into the
//! transcript, sends keys to the top overlay, the completion list or the
//! composer, and renders the whole view once per batch of input; the SDK
//! diffs it into frame ops.
//!
//! The loop blocks in [`Session::next`] with no timeout: the agent's
//! threads and the install thread wake it through the session's
//! [`Waker`], and Tern animates spinners and timers itself.
//!
//! A closing pane (SIGHUP; SIGTERM too, and the console's close event on
//! Windows) wakes the loop the same way and quits it as the user would
//! ([`stencil_platform::hangup`]): `session/close`, then the agent stopped.

use std::{
	collections::{HashMap, HashSet, VecDeque},
	fs, io,
	path::{Path, PathBuf},
	process::Command,
	thread,
	time::{Duration, Instant},
};

use flume::{Receiver, Sender};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};
use stencil_acp::{
	Client, Event, HostTools, ProtocolVersion, RpcError, acp,
	catalog::{Launch as Via, Source},
	ext::{self, SteerOutcome, cursor, legacy},
	install::{self, Installed, Progress},
	launch, traffic,
};
use stencil_platform::hangup;
use stencil_thread::{Builder, Later, Qos, Wake};
use tern_sdk::{
	Input, Key, Options, Session, Surface, SurfaceOptions, View,
	wire::{self, feature},
};

use crate::{
	Exit, ForkAt, ForkRequest, Launch, Start,
	composer::{Attachment, Composer, KeyResult},
	files::Files,
	history::History,
	model::{CardAction, Entry, SetupState, Tone},
	msg::Msg,
	osc,
	overlay::{self, Effect, Feed, Outcome, Stack},
	overlays::{
		ask::{self, Ask},
		auth::{self, Auth, Method, SignOut},
		completion::{self, Completion},
		help::Help,
		link::Link,
		permission::{self, Permission},
		picker::{self, Picker},
		plan::PlanSheet,
		roster::Roster,
		traffic::Traffic,
	},
	paste::{Paste, PasteStep},
	prompt,
	sessions::Index,
	transcript::{self, End, Transcript, now_ms},
	view::{
		self, Context, Main,
		dock::{self, Queued},
	},
};

/// The composer's `editor` node id (dock → composer → line → input).
const INPUT_ID: &str = "dock.composer.line.input";
/// The surface id.
const SURFACE: &str = "acp";
/// How long a first Ctrl+C on an empty draft arms the exit.
const EXIT_ARM: Duration = Duration::from_millis(1500);
/// The stderr lines an exit card shows.
const STDERR_LINES: usize = 20;
/// How long leaving waits for `session/close`'s answer before the agent
/// is stopped.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// How long a closing Windows console waits for the chat to quit: the
/// close, the agent's grace, and a second to spare.
const QUIT_WAIT: Duration = CLOSE_WAIT
	.saturating_add(stencil_acp::rpc::GRACE)
	.saturating_add(Duration::from_secs(1));
/// The agent id whose sign-out and session deletion reach beyond the chat.
const CLAUDE: &str = "claude";
/// What Goose answers `session/new` with (`-32603`) before a provider is
/// configured.
const GOOSE_UNCONFIGURED: &str = "Failed to resolve provider";
/// The environment variable Claude's adapter reads its thinking budget from.
const MAX_THINKING_TOKENS: &str = "MAX_THINKING_TOKENS";

/// The chat's own slash commands: `(name, description)`.
const COMMANDS: &[(&str, &str)] = &[
	("agent", "Switch to another agent"),
	("model", "Choose the model"),
	("mode", "Choose the mode"),
	("config", "Change the agent's settings"),
	("sessions", "Open an earlier session"),
	("new", "Start a new session"),
	("fork", "Fork this chat into a new pane"),
	("agents", "Show the subagents"),
	("copy", "Copy the last answer"),
	("log", "Show the messages exchanged with the agent"),
	("logout", "Sign out of the agent"),
	("help", "Keys and commands"),
	("quit", "Leave the chat"),
	("exit", "Leave the chat"),
];

/// Opens the chat for `launch.agent` and runs it until the user quits,
/// switches agents or asks for the agent's own interface.
pub fn run(launch: Launch) -> Exit {
	let exit = chat(launch);
	hangup::finished();
	exit
}

/// [`run`]'s chat, up to the agent stopped.
fn chat(launch: Launch) -> Exit {
	let version = launch
		.agent
		.version
		.clone()
		.unwrap_or_else(|| launch.tern_version.clone());
	let options = Options::new()
		.app(launch.agent.id.as_str())
		.version(version)
		.feature(feature::EDIT)
		.feature(feature::UNDO)
		.feature(feature::SEND);
	let surface = SurfaceOptions::inline()
		.id(SURFACE)
		.role("omp.session")
		.title(launch.agent.name.as_str());
	// Before connecting too, so ours are what tern-sdk puts back on close.
	hangup::arm(QUIT_WAIT);
	let mut ui = match Ui::connect(options.clone(), surface) {
		Ok(Some(ui)) => ui,
		Ok(None) => return Exit::NoTsp,
		Err(err) => {
			tracing::warn!(%err, "connecting to Tern failed");
			return Exit::NoTsp;
		},
	};
	let mut app = App::new(launch, options, &mut ui);
	let wake = app.wake();
	hangup::watch(move || wake.wake());
	app.begin(&mut ui);
	loop {
		// Inputs that arrived while the last frame rendered are applied
		// together and drawn once: a long transcript makes a render cost more
		// than the gap between keys, and drawing after every key left typing
		// further and further behind.
		if read(&mut app, &mut ui, None) {
			while app.exit.is_none()
				&& app.login.is_none()
				&& read(&mut app, &mut ui, Some(Duration::ZERO))
			{}
		}
		if let Some(code) = hangup::exit_code() {
			tracing::info!(code, "hung up; leaving");
			app.login = None;
			app.exit = Some(Exit::Quit(code));
		}
		app.drain_install();
		app.poll(&mut ui);
		if let Some(method) = app.login.take() {
			let Some(next) = app.sign_in_here(ui, method) else {
				app.stop_agent();
				return Exit::Quit(1);
			};
			ui = next;
		}
		if let Some(exit) = app.exit.take() {
			return app.quit(ui, exit);
		}
		if app.dirty {
			app.render(&mut ui);
		}
	}
}

/// Waits up to `timeout` (`None`: until something arrives) for the next
/// input and applies it to `app`; whether one came. The end of input, or a
/// failed read, quits.
fn read(app: &mut App, ui: &mut Ui, timeout: Option<Duration>) -> bool {
	match ui.tern.next(timeout) {
		Ok(Some(input)) => {
			app.input(ui, input);
			app.dirty = true;
			true
		},
		Ok(None) => false,
		Err(tern_sdk::Error::InputClosed) => {
			app.exit = Some(Exit::Quit(0));
			false
		},
		Err(err) => {
			tracing::warn!(%err, "reading the terminal failed");
			app.exit = Some(Exit::Quit(0));
			false
		},
	}
}

/// The TSP side: the session, the surface and the caret's field.
struct Ui {
	/// The TSP session.
	tern:  Session<Msg>,
	/// The chat's surface.
	sf:    Surface,
	/// The field holding Tern's caret, as last sent.
	focus: Option<String>,
}

impl Ui {
	/// Connects and opens the surface; `Ok(None)` without TSP.
	fn connect(options: Options, surface: SurfaceOptions) -> Result<Option<Self>, tern_sdk::Error> {
		let Some(mut tern) = Session::connect(options)? else {
			return Ok(None);
		};
		// Over the handlers tern-sdk's raw mode just installed.
		hangup::arm(QUIT_WAIT);
		let sf = tern.open(surface)?;
		Ok(Some(Self { tern, sf, focus: None }))
	}

	/// Wakes the loop over TSP (nobody when the session has no waker).
	fn tsp_wake(&self) -> Wake {
		self
			.tern
			.waker()
			.map_or(Wake::Noop, |waker| Wake::new(move || waker.wake()))
	}

	/// Writes escape sequences outside TSP.
	fn raw(&mut self, bytes: &[u8]) {
		if let Err(err) = self.tern.write_raw(bytes) {
			tracing::warn!(%err, "writing to the terminal failed");
		}
	}
}

/// What an outstanding request was for.
#[derive(Clone, Debug)]
enum Pending {
	/// `initialize`.
	Initialize,
	/// `session/new`.
	New,
	/// `session/load` of this session.
	Load(acp::SessionId),
	/// `session/resume` of this session.
	Resume(acp::SessionId),
	/// `session/fork`.
	Fork,
	/// `session/list`, to continue the newest session.
	Newest,
	/// `session/list`, for the sessions picker.
	Sessions,
	/// `session/prompt`.
	Prompt,
	/// `authenticate`.
	Authenticate,
	/// `session/set_mode` to this mode.
	SetMode(acp::SessionModeId),
	/// `session/set_config_option`.
	SetConfig,
	/// `_session/steering` of the steer out (`App::steering`).
	Steer,
	/// `session/delete` of this session.
	Delete(acp::SessionId),
	/// `session/close` of a replaced session.
	Close,
	/// `logout`.
	Logout,
	/// The legacy `session/set_model` to this model.
	SetLegacyModel(String),
}

/// An outstanding request, kept whole so a sign-in can send it again.
#[derive(Clone, Debug)]
struct Request {
	/// What it is for.
	what:   Pending,
	/// The method.
	method: &'static str,
	/// Its params.
	params: Value,
}

/// The running turn, for the working row.
struct Turn {
	/// When it started.
	started:  Instant,
	/// The age the working row's timer was first sent with.
	age:      Option<i64>,
	/// Esc was pressed.
	stopping: bool,
	/// The agent started it on its own (`_qwencode/start_turn`): no prompt
	/// answer ends it.
	agent:    bool,
}

/// A request from the agent waiting for its sheet.
enum Waiting {
	/// `session/request_permission`.
	Permission(Value, Box<acp::RequestPermissionRequest>),
	/// Form-mode `elicitation/create`.
	Ask(Value, String, Box<acp::ElicitationFormMode>),
	/// URL-mode `elicitation/create`.
	Link(Value, String, Box<acp::ElicitationUrlMode>),
	/// Cursor's `cursor/ask_question`.
	CursorAsk(Value, Box<cursor::AskQuestion>),
	/// Cursor's `cursor/create_plan`.
	CursorPlan(Value, Box<cursor::CreatePlan>),
}

impl Waiting {
	/// The JSON-RPC id it answers.
	const fn id(&self) -> &Value {
		match self {
			Self::Permission(id, _)
			| Self::Ask(id, ..)
			| Self::Link(id, ..)
			| Self::CursorAsk(id, _)
			| Self::CursorPlan(id, _) => id,
		}
	}

	/// What cancelling ends it.
	fn scope(&self) -> Scope {
		match self {
			Self::Permission(..) | Self::CursorAsk(..) | Self::CursorPlan(..) => Scope::Turn,
			Self::Ask(_, _, form) => Scope::of(&form.scope),
			Self::Link(_, _, url) => Scope::of(&url.scope),
		}
	}

	/// The sheet it opens.
	fn sheet(&self) -> Sheet {
		match self {
			Self::Permission(..) => Sheet::Permission,
			Self::Ask(..) => Sheet::Ask,
			Self::Link(_, _, url) => {
				Sheet::Link { elicitation: url.elicitation_id.0.to_string(), answered: false }
			},
			Self::CursorAsk(..) => Sheet::CursorAsk,
			Self::CursorPlan(_, plan) => Sheet::Plan { tool_call: plan.tool_call_id.clone() },
		}
	}
}

/// What an agent request belongs to: cancelling that answers it and closes
/// its sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Scope {
	/// Whatever turn runs: a permission or one of Cursor's blocking asks
	/// (they may come from a subagent's session).
	Turn,
	/// An elicitation scoped to this session (or one of its tool calls).
	Session(String),
	/// An elicitation scoped to our request with this id.
	Request(u64),
	/// Nothing Tern can cancel.
	Unscoped,
}

impl Scope {
	/// An elicitation's `scope`.
	fn of(scope: &acp::ElicitationScope) -> Self {
		match scope {
			acp::ElicitationScope::Session(s) => Self::Session(s.session_id.0.to_string()),
			acp::ElicitationScope::Request(r) => match &r.request_id {
				acp::RequestId::Number(n) => u64::try_from(*n).map_or(Self::Unscoped, Self::Request),
				_ => Self::Unscoped,
			},
			_ => Self::Unscoped,
		}
	}

	/// Whether cancelling `cancel` ends it.
	fn ends(&self, cancel: &Cancel<'_>) -> bool {
		match self {
			Self::Turn => cancel.session.is_some(),
			Self::Session(s) => cancel.session == Some(s.as_str()),
			Self::Request(id) => cancel.requests.contains(id),
			Self::Unscoped => false,
		}
	}
}

/// What the user cancelled: a session's turn (Esc) and our requests
/// withdrawn with it.
#[derive(Clone, Copy, Debug)]
struct Cancel<'a> {
	/// The session whose turn stops.
	session:  Option<&'a str>,
	/// Our requests withdrawn (`$/cancel_request`) or stopped.
	requests: &'a [u64],
}

/// The kind of sheet answering an agent request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sheet {
	/// The permission sheet.
	Permission,
	/// The form question sheet.
	Ask,
	/// The URL sheet for `elicitation`.
	Link {
		/// Its `elicitationId`.
		elicitation: String,
		/// The user pressed Continue: the sheet waits for the browser.
		answered:    bool,
	},
	/// Cursor's question sheet.
	CursorAsk,
	/// Cursor's plan sheet for this tool call.
	Plan {
		/// The plan's `toolCallId`.
		tool_call: String,
	},
}

impl Sheet {
	/// Whether its request still waits for an answer: all but a URL sheet
	/// already answered with Continue do.
	const fn owed(&self) -> bool {
		!matches!(self, Self::Link { answered: true, .. })
	}

	/// The answer its request gets when the user's turn (or the request it
	/// belongs to) is cancelled; `None` when it was already answered.
	fn cancelled(&self) -> Option<Value> {
		if !self.owed() {
			return None;
		}
		Some(match self {
			Self::Permission => {
				params(&acp::RequestPermissionResponse::new(acp::RequestPermissionOutcome::Cancelled))
			},
			Self::Ask | Self::Link { .. } => {
				params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Cancel))
			},
			Self::CursorAsk => cursor::AskOutcome::Cancelled.to_result(),
			Self::Plan { .. } => cursor::PlanOutcome::Cancelled.to_result(),
		})
	}
}

/// The error a request the agent withdrew (`$/cancel_request`) is answered
/// with.
fn withdrawn_error() -> RpcError {
	RpcError {
		code:    RpcError::REQUEST_CANCELLED,
		message: "Request cancelled".to_owned(),
		data:    None,
	}
}

/// An agent request whose sheet is open.
struct Shown {
	/// The JSON-RPC id it answers.
	id:      Value,
	/// The sheet's overlay key.
	key:     String,
	/// Which sheet.
	sheet:   Sheet,
	/// What cancelling ends it.
	scope:   Scope,
	/// What the program status says the turn waits on, and its message.
	blocker: (osc::Kind, String),
}

impl Shown {
	/// Whether it holds back the next request's sheet: all but a URL sheet
	/// already waiting for the browser do.
	const fn blocks(&self) -> bool {
		self.sheet.owed()
	}
}

/// Where a `session/update` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
	/// The open (or opening) session's transcript.
	Open,
	/// A subagent's or Codex collab thread's card.
	Thread,
	/// A subagent's card if one claims it, else the session being created.
	Either,
}

/// What the install thread reports.
enum Installing {
	/// A step or output line.
	Progress(Progress),
	/// It finished.
	Done(Result<Installed, String>),
}

/// The chat's state.
struct App {
	/// How the chat was launched.
	launch:     Launch,
	/// The TSP options, for reconnecting after a terminal sign-in.
	options:    Options,
	/// Wakes the loop from other threads; replaced when TSP reconnects.
	waker:      Later,
	/// The transcript.
	transcript: Transcript,
	/// The `main` region's node cache.
	main:       Main,
	/// The prompt editor.
	composer:   Composer,
	/// The composer's completion list.
	completion: Completion,
	/// The working directory's files, for `@` completion.
	files:      Files,
	/// The OSC 5522 paste state machine.
	paste:      Paste,
	/// Open overlays.
	overlays:   Stack,
	/// The agent, once spawned and until it exits.
	client:     Option<Client>,
	/// `initialize`'s answer.
	init:       Option<acp::InitializeResponse>,
	/// The auth methods `initialize` and refusals (`error.data.authMethods`)
	/// listed, one per id.
	methods:    Vec<acp::AuthMethod>,
	/// The ways to sign in, from `methods`.
	auth:       Vec<auth::Entry>,
	/// How the agent was launched (terminal sign-ins rerun it).
	spec:       Option<launch::Spec>,
	/// The open session.
	session:    Option<acp::SessionId>,
	/// The session a load or resume is opening.
	opening:    Option<acp::SessionId>,
	/// The folder and directories the chat moves to once the session being
	/// loaded opens.
	moving:     Option<(acp::SessionId, Place)>,
	/// Which sessions the sessions picker lists.
	scope:      overlay::Scope,
	/// Tern's session index, for an agent that loads sessions but can't list
	/// them.
	index:      Option<Index>,
	/// The traffic and stderr tail of the agent that exited, for `/log`.
	last_run:   Option<LastRun>,
	/// The running agent's traffic the open log viewer was last fed up to.
	log_view:   Option<LogView>,
	/// How the last turn settled, for the program status; `None` reports
	/// nothing until something happens.
	settled:    Option<(osc::State, Option<String>)>,
	/// The program status report last written.
	reported:   Option<Vec<u8>>,
	/// The session's modes (the current one is the transcript's).
	modes:      Option<acp::SessionModeState>,
	/// The legacy `models` state (Gemini, Qwen, `OpenCode`; Grok's
	/// `initialize._meta.modelState`), used when no model option exists.
	legacy:     Option<legacy::Models>,
	/// What images the agent takes per prompt.
	images:     ext::ImageLimits,
	/// Requests in flight, by id.
	pending:    HashMap<u64, Request>,
	/// Requests in flight we withdrew (`$/cancel_request`).
	abandoned:  HashSet<u64>,
	/// The once-per-chat notices about launch options the agent can't take.
	noticed:    Noticed,
	/// A request refused for want of a sign-in.
	retry:      Option<Request>,
	/// A prompt refused for want of a sign-in.
	resend:     Option<String>,
	/// The last prompt sent.
	sent:       Option<String>,
	/// Prompts waiting for the turn to end, the session to exist or the
	/// steer to be answered, each with its own images.
	queue:      Vec<Queued>,
	/// The steer sent into the running turn, not answered yet. One at a
	/// time: while it is out everything else queues behind it.
	steering:   Option<Steer>,
	/// Who the agent says it is signed in as (`_auth/status_update`).
	account:    Option<ext::AuthStatus>,
	/// The running turn.
	turn:       Option<Turn>,
	/// Agent requests waiting for their sheet.
	waiting:    VecDeque<Waiting>,
	/// The agent requests whose sheets are open.
	shown:      Vec<Shown>,
	/// The install thread's reports.
	install:    Option<Receiver<Installing>>,
	/// The setup card's entry.
	setup:      Option<usize>,
	/// The welcome logo's bytes and blob id.
	logo:       Option<(Vec<u8>, String)>,
	/// The agent's version, as `initialize` reported it.
	version:    String,
	/// The git branch at the cwd.
	branch:     Option<String>,
	/// The user dismissed the sign-in sheet.
	signed_out: bool,
	/// The first session's `--model`/`--mode`/`--prompt` are applied.
	started:    bool,
	/// When a Ctrl+C armed the exit.
	exit_armed: Option<Instant>,
	/// A terminal sign-in to run with the pane.
	login:      Option<Method>,
	/// How to leave, once decided.
	exit:       Option<Exit>,
	/// Something changed since the last render.
	dirty:      bool,
}

/// The JSON of a request's params.
fn params(value: &impl Serialize) -> Value {
	serde_json::to_value(value).unwrap_or_else(|err| {
		tracing::warn!(%err, "request params didn't serialize");
		Value::Null
	})
}

/// The values of a select option, groups flattened.
fn choices(select: &acp::SessionConfigSelect) -> Vec<&acp::SessionConfigSelectOption> {
	match &select.options {
		acp::SessionConfigSelectOptions::Ungrouped(list) => list.iter().collect(),
		acp::SessionConfigSelectOptions::Grouped(groups) => {
			groups.iter().flat_map(|g| &g.options).collect()
		},
		_ => Vec::new(),
	}
}

/// The select config option of `category`.
fn select_of<'a>(
	config: &'a [acp::SessionConfigOption],
	category: &acp::SessionConfigOptionCategory,
) -> Option<(&'a acp::SessionConfigOption, &'a acp::SessionConfigSelect)> {
	config.iter().find_map(|o| match &o.kind {
		acp::SessionConfigKind::Select(s) if o.category.as_ref() == Some(category) => Some((o, s)),
		_ => None,
	})
}

/// The name of a select option's current value.
fn current_name(select: &acp::SessionConfigSelect) -> Option<&str> {
	choices(select)
		.into_iter()
		.find(|o| o.value == select.current_value)
		.map(|o| o.name.as_str())
}

/// The owner [`Transcript::subagent`] takes for a spawn announced on session
/// `envelope`: `None` for the open (or opening) session, or for any session
/// while one is being created, else the subagent session that spawned it.
fn owner<'a>(
	envelope: &'a acp::SessionId,
	open: Option<&acp::SessionId>,
	opening: Option<&acp::SessionId>,
) -> Option<&'a str> {
	let root = match (open, opening) {
		(None, None) => true,
		_ => open == Some(envelope) || opening == Some(envelope),
	};
	(!root).then_some(&*envelope.0)
}

/// Which launch-option notices were shown (each once per chat).
#[derive(Clone, Copy, Debug, Default)]
struct Noticed {
	/// MCP servers left out for want of their transport.
	mcp:  bool,
	/// `--add-dir` directories left out.
	dirs: bool,
}

/// The MCP servers whose transport the agent takes (stdio always; HTTP and
/// SSE when `mcpCapabilities` says so), and the names of those left out.
fn mcp_for(
	servers: &[acp::McpServer],
	caps: &acp::McpCapabilities,
) -> (Vec<acp::McpServer>, Vec<String>) {
	let mut kept = Vec::with_capacity(servers.len());
	let mut skipped = Vec::new();
	for server in servers {
		let (takes, name) = match server {
			acp::McpServer::Stdio(s) => (true, &s.name),
			acp::McpServer::Http(s) => (caps.http, &s.name),
			acp::McpServer::Sse(s) => (caps.sse, &s.name),
			_ => {
				tracing::debug!("an MCP server of an unknown transport is left out");
				continue;
			},
		};
		if takes {
			kept.push(server.clone());
		} else {
			skipped.push(name.clone());
		}
	}
	(kept, skipped)
}

/// The `--add-dir` directories a session can take (absolute and existing),
/// and those left out.
fn usable_dirs(dirs: &[PathBuf]) -> (Vec<PathBuf>, Vec<&PathBuf>) {
	let (kept, skipped): (Vec<&PathBuf>, Vec<&PathBuf>) =
		dirs.iter().partition(|d| d.is_absolute() && d.is_dir());
	(kept.into_iter().cloned().collect(), skipped)
}

/// The folder a session runs in and the directories it reaches besides.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
	/// Its working directory.
	cwd:      PathBuf,
	/// Its `additionalDirectories`.
	add_dirs: Vec<PathBuf>,
}

/// Where a stored session the picker names (its `cwd` and
/// `additionalDirectories`) opens, for a chat in `here` launched with
/// `--add-dir` `launch_dirs`: in its own folder with its own directories when
/// that is elsewhere; else here, with the launch's directories and its own.
fn place_of(here: &Path, launch_dirs: &[PathBuf], cwd: Option<&Path>, dirs: &[PathBuf]) -> Place {
	if let Some(cwd) = cwd.filter(|cwd| *cwd != here) {
		Place { cwd: cwd.to_path_buf(), add_dirs: dirs.to_vec() }
	} else {
		let mut add_dirs = launch_dirs.to_vec();
		for dir in dirs {
			if !add_dirs.contains(dir) {
				add_dirs.push(dir.clone());
			}
		}
		Place { cwd: here.to_path_buf(), add_dirs }
	}
}

/// `session/list` from `cursor` of the sessions in `cwd`, or of every folder's
/// for [`overlay::Scope::All`].
fn list_request(
	cwd: &Path,
	scope: overlay::Scope,
	cursor: Option<String>,
) -> acp::ListSessionsRequest {
	let cwd = (scope == overlay::Scope::Here).then(|| cwd.to_path_buf());
	acp::ListSessionsRequest::new().cwd(cwd).cursor(cursor)
}

/// What an agent that exited left for `/log`.
/// The open log viewer's hold on the running agent's traffic.
struct LogView {
	/// The newest message sequence number it was fed.
	after:  u64,
	/// Wakes the chat when a message is recorded, so host-served traffic
	/// shows without an event.
	_watch: traffic::Watch,
}

struct LastRun {
	/// Its recorded traffic.
	traffic: Vec<traffic::Message>,
	/// The last lines of its stderr.
	stderr:  Vec<String>,
}

/// The capabilities `initialize` advertises. With `host_tools` Tern serves
/// the agent's file reads and writes and its terminals (streaming their
/// output, `_meta.terminal_output`); without, the agent uses its own tools.
fn client_caps(host_tools: bool) -> acp::ClientCapabilities {
	let mut meta = acp::Meta::new();
	if host_tools {
		meta.insert("terminal_output".to_owned(), Value::Bool(true));
	}
	meta.insert("terminal-auth".to_owned(), Value::Bool(true));
	acp::ClientCapabilities::new()
		.fs(
			acp::FileSystemCapabilities::new()
				.read_text_file(host_tools)
				.write_text_file(host_tools),
		)
		.terminal(host_tools)
		.auth(acp::AuthCapabilities::new().terminal(true))
		.elicitation(
			acp::ElicitationCapabilities::new()
				.form(acp::ElicitationFormCapabilities::new())
				.url(acp::ElicitationUrlCapabilities::new()),
		)
		.session(
			acp::ClientSessionCapabilities::new()
				.config_options(
					acp::SessionConfigOptionsCapabilities::new()
						.boolean(acp::BooleanConfigOptionCapabilities::new()),
				)
				.notices(acp::NoticeCapabilities::new())
				.compaction(acp::CompactionCapabilities::new()),
		)
		.plan(acp::PlanCapabilities::new())
		.subagents(acp::SubagentCapabilities::new())
		.meta(meta)
}

/// Claude's `options.thinking` for an adapter whose `MAX_THINKING_TOKENS` is
/// `max_tokens`: unset, adaptive; `N` > 0, that budget; either way with
/// summarized text, as recent models show none otherwise. `0` (thinking off)
/// sends nothing, keeping the adapter's own choice; so does an unreadable
/// value the adapter ignores.
fn thinking(max_tokens: Option<&str>) -> Option<Value> {
	let Some(max) = max_tokens.map(str::trim) else {
		return Some(json!({"type": "adaptive", "display": "summarized"}));
	};
	match max.parse::<u64>() {
		Ok(0) => None,
		Ok(budget) => {
			Some(json!({"type": "enabled", "budgetTokens": budget, "display": "summarized"}))
		},
		Err(_) => Some(json!({"type": "adaptive", "display": "summarized"})),
	}
}

/// `_meta.claudeCode.options.thinking` for a session request.
fn thinking_meta(thinking: Value) -> acp::Meta {
	let mut meta = acp::Meta::new();
	meta.insert("claudeCode".to_owned(), json!({"options": {"thinking": thinking}}));
	meta
}

/// `extra`'s keys added to `base`.
fn merge_meta(base: Option<acp::Meta>, extra: acp::Meta) -> acp::Meta {
	let mut meta = base.unwrap_or_default();
	meta.extend(extra);
	meta
}

/// `carried` (a refusal's `error.data.authMethods`) added to `methods`,
/// skipping the ids already listed.
fn merge_methods(methods: &mut Vec<acp::AuthMethod>, carried: Vec<acp::AuthMethod>) {
	for method in carried {
		if !methods.iter().any(|m| m.id() == method.id()) {
			methods.push(method);
		}
	}
}

/// Whether Qwen's turn event with `params` is about the `open` session: one
/// naming another session (or any while none is open) isn't; one naming
/// none is taken as ours.
fn turn_is_ours(params: &Value, open: Option<&acp::SessionId>) -> bool {
	match params.get("sessionId").and_then(Value::as_str) {
		Some(id) => open.is_some_and(|open| &*open.0 == id),
		None => true,
	}
}

/// How a turn that ended `end` settles the program status: stopped,
/// idle; failed, error with its message; else done.
fn settled_of(end: &End) -> (osc::State, Option<String>) {
	match end {
		End::Response(result)
			if result.get("stopReason").and_then(Value::as_str) == Some("cancelled") =>
		{
			(osc::State::Idle, None)
		},
		End::Response(_) => (osc::State::Done, None),
		End::Failed { message, .. } => (osc::State::Error, Some(message.clone())),
		End::Interrupted => (osc::State::Idle, None),
	}
}

/// The program status: blocked while a sheet waits on the user, working
/// while a turn runs, else how the last turn settled (`None`: nothing to
/// report).
fn run_status<'a>(
	blocker: Option<(osc::Kind, &'a str)>,
	turn: bool,
	settled: Option<&'a (osc::State, Option<String>)>,
) -> Option<(osc::State, Option<osc::Kind>, Option<&'a str>)> {
	if let Some((kind, msg)) = blocker {
		return Some((osc::State::Blocked, Some(kind), Some(msg)));
	}
	if turn {
		return Some((osc::State::Working, None, None));
	}
	settled.map(|(state, msg)| (*state, None, msg.as_deref()))
}

/// The exported log's file name: `<agent>-<UTC yyyymmdd-hhmmss>.jsonl`.
fn log_name(agent: &str, now: Timestamp) -> String {
	format!("{agent}-{}.jsonl", now.strftime("%Y%m%d-%H%M%S"))
}

/// The exported log: one `{at, dir, method?, id?, error, bytes, json}` line
/// per message (`json` as sent when it parses, else the cut text), then
/// `{stderr, initialize}` with the agent's stderr tail and what
/// `initialize` said.
fn log_text(
	messages: &[traffic::Message],
	stderr: &[String],
	init: Option<&acp::InitializeResponse>,
) -> String {
	let mut text = String::new();
	for message in messages {
		let json = serde_json::from_str::<Value>(&message.json)
			.unwrap_or_else(|_| Value::String(message.json.clone()));
		let line = json!({
			"at": message.at.to_string(),
			"dir": message.direction.as_str(),
			"method": message.method,
			"id": message.id,
			"error": message.error,
			"bytes": message.bytes,
			"json": json,
		});
		text.push_str(&line.to_string());
		text.push('\n');
	}
	let initialize = init.map_or(Value::Null, |init| {
		json!({
			"protocolVersion": init.protocol_version,
			"agentInfo": init.agent_info,
			"agentCapabilities": init.agent_capabilities,
			"authMethods": init.auth_methods.iter().map(acp::AuthMethod::id).collect::<Vec<_>>(),
		})
	});
	text.push_str(&json!({"stderr": stderr, "initialize": initialize}).to_string());
	text.push('\n');
	text
}

/// Writes `text` to `path`, creating its directory.
fn write_log(path: &Path, text: &str) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	fs::write(path, text)
}

/// What a refused session request or prompt asks of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthNeed {
	/// Nothing: it's an ordinary failure.
	None,
	/// A sign-in (`-32000`).
	SignIn,
	/// Goose's provider setup (`-32603 "Failed to resolve provider"`).
	Configure,
}

/// What error `err` on a session request or a prompt asks for.
fn auth_need(err: &RpcError) -> AuthNeed {
	match err.code {
		RpcError::AUTH_REQUIRED => AuthNeed::SignIn,
		RpcError::INTERNAL if err.message.contains(GOOSE_UNCONFIGURED) => AuthNeed::Configure,
		_ => AuthNeed::None,
	}
}

/// The bytes base64 `data` decodes to.
fn decoded_len(data: &str) -> u64 {
	let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
	let pad = if data.ends_with("==") {
		2
	} else {
		u64::from(data.ends_with('='))
	};
	(len / 4 * 3).saturating_sub(pad)
}

/// Drops the images `limits` don't allow from `blocks` (too large, or past
/// the count); how many it dropped.
fn limit_images(blocks: &mut Vec<acp::ContentBlock>, limits: &ext::ImageLimits) -> usize {
	let before = blocks.len();
	let mut kept = 0_usize;
	blocks.retain(|block| {
		let acp::ContentBlock::Image(image) = block else {
			return true;
		};
		let fits = limits
			.max_bytes
			.is_none_or(|max| decoded_len(&image.data) <= max);
		let room = limits.max_images.is_none_or(|max| kept < max);
		if fits && room {
			kept += 1;
		}
		fits && room
	});
	before - blocks.len()
}

/// The outcome a plan sheet's answer ([`cursor::PlanOutcome::to_result`],
/// `{outcome: {outcome, reason?}}`) carries, for the plan's card.
fn plan_outcome(result: &Value) -> cursor::PlanOutcome {
	let outcome = result.get("outcome");
	match outcome
		.and_then(|o| o.get("outcome"))
		.and_then(Value::as_str)
	{
		Some("accepted") => cursor::PlanOutcome::Accepted,
		Some("rejected") => {
			let reason = outcome
				.and_then(|o| o.get("reason"))
				.and_then(Value::as_str)
				.map(str::to_owned);
			cursor::PlanOutcome::Rejected(reason)
		},
		_ => cursor::PlanOutcome::Cancelled,
	}
}

/// The legacy state's current model, by name when listed.
fn legacy_current(models: &legacy::Models) -> &str {
	models
		.available
		.iter()
		.find(|m| m.id == models.current)
		.map_or(models.current.as_str(), |m| m.name.as_str())
}

/// The legacy model matching `model` by id, else by name
/// (case-insensitively).
fn legacy_find<'a>(models: &'a legacy::Models, model: &str) -> Option<&'a legacy::Model> {
	models.available.iter().find(|m| m.id == model).or_else(|| {
		models
			.available
			.iter()
			.find(|m| m.name.eq_ignore_ascii_case(model))
	})
}

/// The name `agentInfo` gives a custom agent configured without one (empty,
/// or just its id): its title, else its name.
fn advertised_name(
	agent: &stencil_acp::catalog::Agent,
	info: &acp::Implementation,
) -> Option<String> {
	let unnamed =
		agent.source == Source::Custom && (agent.name.trim().is_empty() || agent.name == agent.id);
	if !unnamed {
		return None;
	}
	info
		.title
		.as_deref()
		.filter(|t| !t.trim().is_empty())
		.or_else(|| Some(info.name.as_str()).filter(|n| !n.trim().is_empty()))
		.map(str::to_owned)
}

/// A steer the agent hasn't answered yet.
struct Steer {
	/// Its text and images, queued as they are when it is refused.
	prompt: Queued,
	/// The images the agent got, for its user card.
	images: usize,
	/// How many queued prompts were submitted before it.
	before: usize,
}

impl Steer {
	/// The refused steer back in `queue`, behind the prompts submitted
	/// before it and ahead of those submitted while it was out.
	fn requeue(self, queue: &mut Vec<Queued>) {
		let at = self.before.min(queue.len());
		queue.insert(at, self.prompt);
	}
}

/// Where a submission goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
	/// `_session/steering` into the running turn.
	Steer,
	/// The queue, for later.
	Queue,
	/// `session/prompt`, starting a turn.
	Prompt,
}

/// What decides where a submission goes and whether the queue drains.
#[derive(Clone, Copy, Debug)]
struct Gate {
	/// A session exists.
	session:  bool,
	/// A turn runs.
	turn:     bool,
	/// The running turn is being cancelled.
	stopping: bool,
	/// A steer is unanswered.
	steering: bool,
	/// The agent takes `_session/steering`.
	steers:   bool,
}

impl Gate {
	/// Nothing overtakes an unanswered steer: while one is out, and while
	/// there is no session, submissions queue. A running turn takes steers
	/// when the agent supports them and the turn isn't stopping; otherwise
	/// they wait for it to end.
	const fn lane(self) -> Lane {
		if !self.session || self.steering {
			return Lane::Queue;
		}
		if !self.turn {
			return Lane::Prompt;
		}
		if self.steers && !self.stopping {
			Lane::Steer
		} else {
			Lane::Queue
		}
	}

	/// Whether a queued prompt may go: a session exists, no turn runs and no
	/// steer is unanswered.
	const fn drains(self) -> bool {
		self.session && !self.turn && !self.steering
	}
}

/// Whether a steer's outcome means the agent has the text; anything else
/// (an error, `promptRequired`, `failed`) sends it as a prompt after the
/// turn.
const fn taken(outcome: Option<SteerOutcome>) -> bool {
	matches!(outcome, Some(SteerOutcome::Injected | SteerOutcome::StartedNewTurn))
}

impl App {
	/// The chat for `launch`, its welcome card on screen.
	fn new(launch: Launch, options: Options, ui: &mut Ui) -> Self {
		let history = History::path().map_or_else(History::default, History::load);
		let logo = view::welcome::logo_svg(&launch.agent.icon).and_then(|bytes| {
			let id = ui.tern.blob(bytes.clone(), Some("image/svg+xml")).ok()?;
			Some((bytes, id))
		});
		let mut transcript = Transcript::new();
		transcript.push(Entry::Welcome);
		let branch = dock::branch(&launch.cwd);
		Self {
			waker: {
				let waker = Later::default();
				waker.set(ui.tsp_wake());
				waker
			},
			transcript,
			main: Main::new(),
			composer: Composer::new(history),
			completion: Completion::default(),
			files: Files::default(),
			paste: Paste::new(),
			overlays: Stack::default(),
			client: None,
			init: None,
			methods: Vec::new(),
			auth: Vec::new(),
			spec: None,
			session: None,
			opening: None,
			moving: None,
			scope: overlay::Scope::Here,
			index: None,
			last_run: None,
			log_view: None,
			settled: None,
			reported: None,
			modes: None,
			legacy: None,
			images: ext::ImageLimits::default(),
			pending: HashMap::new(),
			abandoned: HashSet::new(),
			noticed: Noticed::default(),
			retry: None,
			resend: None,
			sent: None,
			queue: Vec::new(),
			steering: None,
			account: None,
			turn: None,
			waiting: VecDeque::new(),
			shown: Vec::new(),
			install: None,
			setup: None,
			logo,
			version: String::new(),
			branch,
			signed_out: false,
			started: false,
			exit_armed: None,
			login: None,
			exit: None,
			dirty: true,
			launch,
			options,
		}
	}

	/// The agent's name.
	fn name(&self) -> &str {
		&self.launch.agent.name
	}

	/// What wakes the loop from another thread.
	fn wake(&self) -> Wake {
		Wake::Later(self.waker.clone())
	}

	/// The agent's capabilities, once initialized.
	fn caps(&self) -> Option<&acp::AgentCapabilities> {
		self.init.as_ref().map(|i| &i.agent_capabilities)
	}

	/// Whether the agent can list sessions.
	fn can_list(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.list.is_some())
	}

	/// Whether the agent can fork sessions.
	fn can_fork(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.fork.is_some())
	}

	/// Whether the agent can delete sessions.
	fn can_delete(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.delete.is_some())
	}

	/// Whether the agent can close sessions.
	fn can_close(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.close.is_some())
	}

	/// Whether the agent can sign out.
	fn can_logout(&self) -> bool {
		self.caps().is_some_and(|c| c.auth.logout.is_some())
	}

	/// `picker` with Delete when the agent can delete sessions.
	fn deletable(&self, picker: Picker) -> Picker {
		if !self.can_delete() {
			return picker;
		}
		let note = if self.launch.agent.id == CLAUDE {
			"This deletes its transcript."
		} else {
			""
		};
		picker.deletable(note)
	}

	// ── Start ──────────────────────────────────────────────────────────

	/// Turns paste reports on, draws the welcome card, then installs or
	/// spawns the agent.
	fn begin(&mut self, ui: &mut Ui) {
		let on = self.paste.start();
		ui.raw(&on);
		self.render(ui);
		self.install_or_spawn();
	}

	/// The version an adapter install targets, for agents Tern installs.
	fn install_target(&self) -> Option<String> {
		match &self.launch.agent.launch {
			Via::Npm { version, .. } => Some(version.clone()),
			_ => None,
		}
	}

	/// Installs the adapter on a thread when it's missing or outdated, else
	/// spawns the agent.
	fn install_or_spawn(&mut self) {
		let agent = &self.launch.agent;
		let Some(target) = self.install_target() else {
			return self.spawn();
		};
		let have = install::installed(&agent.id, &self.launch.dirs).map(|i| i.version);
		if have.as_deref() == Some(target.as_str()) {
			return self.spawn();
		}
		let (tx, rx) = flume::unbounded();
		let (agent, dirs, path, wake) =
			(agent.clone(), self.launch.dirs.clone(), self.launch.path.clone(), self.wake());
		let spawned = Builder::new("acp-install", Qos::User).spawn(move || {
			let send = |tx: &Sender<Installing>, msg: Installing| {
				let _ = tx.send(msg);
				wake.wake();
			};
			let result =
				install::ensure(&agent, &dirs, &path, &mut |p| send(&tx, Installing::Progress(p)))
					.map_err(|err| err.to_string());
			send(&tx, Installing::Done(result));
		});
		if let Err(err) = spawned {
			self.transcript.error(
				format!("Couldn't set up {}", self.name()),
				None,
				err.to_string(),
				vec![CardAction::RetryInstall],
			);
			return;
		}
		self.install = Some(rx);
		self.setup = Some(self.transcript.push(Entry::Setup {
			name:   self.name().to_owned(),
			step:   "Preparing".to_owned(),
			output: Vec::new(),
			state:  SetupState::Running,
		}));
	}

	/// Folds the install thread's reports in.
	fn drain_install(&mut self) {
		let Some(rx) = &self.install else {
			return;
		};
		let reports: Vec<Installing> = rx.try_iter().collect();
		for report in reports {
			self.dirty = true;
			let setup = self.setup;
			match report {
				Installing::Progress(progress) => {
					if let Some(i) = setup {
						self.transcript.update(i, |e| {
							if let Entry::Setup { step, output, .. } = e {
								match progress {
									Progress::Step(s) => *step = s,
									Progress::Output(line) => output.push(line),
								}
							}
						});
					}
				},
				Installing::Done(result) => {
					self.install = None;
					let ok = result.is_ok();
					if let Some(i) = setup {
						self.transcript.update(i, |e| {
							if let Entry::Setup { state, step, .. } = e {
								*state = if ok {
									SetupState::Done
								} else {
									SetupState::Failed
								};
								if ok {
									"Ready".clone_into(step);
								}
							}
						});
					}
					match result {
						Ok(_) => self.spawn(),
						Err(err)
							if install::installed(&self.launch.agent.id, &self.launch.dirs).is_some() =>
						{
							self.transcript.notice(
								Tone::Warning,
								format!("Couldn't update {}'s adapter: {err}", self.name()),
							);
							self.spawn();
						},
						Err(err) => {
							let mut actions = vec![CardAction::RetryInstall];
							if self.launch.agent.source == Source::BuiltIn {
								actions.push(CardAction::Passthrough);
							}
							self.transcript.error(
								format!("Couldn't set up {}", self.name()),
								None,
								err,
								actions,
							);
						},
					}
					return;
				},
			}
		}
	}

	/// Spawns the agent and sends `initialize`.
	fn spawn(&mut self) {
		let agent = &self.launch.agent;
		let spec = match launch::spec(agent, &self.launch.dirs, &self.launch.path) {
			Ok(spec) => spec,
			Err(err) => return self.failed_to_start(err.to_string()),
		};
		let cwd = self.launch.cwd.clone();
		let mut client = match Client::spawn(spec.command(&cwd), cwd, self.wake()) {
			Ok(client) => client,
			Err(err) => return self.failed_to_start(err.to_string()),
		};
		self.methods = Vec::new();
		self.auth = Vec::new();
		if !self.launch.host_tools {
			client.set_host_tools(HostTools::Refused);
		}
		// An open log viewer goes on with the new run's traffic.
		self.log_view = self
			.overlays
			.contains(Traffic::KEY)
			.then(|| LogView { after: 0, _watch: client.watch_traffic() });
		self.last_run = None;
		self.client = Some(client);
		self.spec = Some(spec);
		let request = acp::InitializeRequest::new(ProtocolVersion::V1)
			.client_capabilities(client_caps(self.launch.host_tools))
			.client_info(
				acp::Implementation::new("tern", self.launch.tern_version.clone())
					.title("Tern".to_owned()),
			);
		self.request(acp::AGENT_METHOD_NAMES.initialize, &request, Pending::Initialize);
	}

	/// The agent's `MAX_THINKING_TOKENS`: its launch's own, else the pane's.
	fn max_thinking_tokens(&self) -> Option<String> {
		self
			.spec
			.as_ref()
			.and_then(|s| s.env.iter().find(|(k, _)| k == MAX_THINKING_TOKENS))
			.map(|(_, v)| v.clone())
			.or_else(|| std::env::var(MAX_THINKING_TOKENS).ok())
	}

	/// The `_meta` every session request carries: Claude's thinking shown
	/// (summarized) unless turned off in Settings.
	fn session_meta(&self) -> Option<acp::Meta> {
		if self.launch.agent.id != CLAUDE || !self.launch.show_thinking {
			return None;
		}
		thinking(self.max_thinking_tokens().as_deref()).map(thinking_meta)
	}

	/// The agent couldn't start: an exit card with Restart.
	fn failed_to_start(&mut self, err: String) {
		self
			.transcript
			.error(format!("{} couldn't start", self.name()), None, err, vec![CardAction::Restart]);
		self.dirty = true;
	}

	/// Sends a request and remembers what it was for.
	fn request(&mut self, method: &'static str, value: &impl Serialize, what: Pending) {
		self.send(Request { what, method, params: params(value) });
	}

	/// Sends `request` (again).
	fn send(&mut self, request: Request) {
		let Some(client) = &self.client else {
			return;
		};
		let id = client.request(request.method, &request.params);
		self.pending.insert(id, request);
	}

	/// Opens the session `launch.start` asks for, once initialized.
	fn open_start(&mut self) {
		match self.launch.start.clone() {
			Start::New => self.new_session(),
			Start::Resume(id) => self.reopen(acp::SessionId::new(id)),
			Start::Fork(id, at) => {
				if self.can_fork() {
					let dirs = self.launch.add_dirs.clone();
					let (servers, dirs) = self.extras(&dirs);
					let mut meta = self.session_meta();
					if let Some(at) = &at {
						let fork =
							ext::fork_meta(&at.message_id, at.fingerprint.as_deref(), at.occurrence);
						meta = Some(merge_meta(meta, fork));
					}
					let request =
						acp::ForkSessionRequest::new(acp::SessionId::new(id), self.launch.cwd.clone())
							.mcp_servers(servers)
							.additional_directories(dirs)
							.meta(meta);
					self.request(acp::AGENT_METHOD_NAMES.session_fork, &request, Pending::Fork);
				} else {
					self.transcript.notice(
						Tone::Warning,
						format!("{} can't fork sessions; this is a new one", self.name()),
					);
					self.new_session();
				}
			},
			Start::Continue if self.can_list() => self.list(None, Pending::Newest),
			Start::Continue if self.index.is_some() => {
				let newest = self.index.as_ref().and_then(|i| {
					i.sessions(Some(self.launch.cwd.as_path()))
						.into_iter()
						.next()
				});
				match newest {
					Some(info) => self.reopen(info.session_id),
					None => self.new_session(),
				}
			},
			Start::Pick if self.can_list() || self.index.is_some() => {
				let picker = Picker::startup()
					.scoped(overlay::Scope::Here)
					.in_folder(&self.launch.cwd);
				let picker = self.deletable(picker);
				self.overlays.open(Box::new(picker));
				self.scope = overlay::Scope::Here;
				self.fetch_sessions(None);
			},
			Start::Continue | Start::Pick => self.new_session(),
		}
	}

	/// `session/new`.
	fn new_session(&mut self) {
		let dirs = self.launch.add_dirs.clone();
		let (servers, dirs) = self.extras(&dirs);
		let request = acp::NewSessionRequest::new(self.launch.cwd.clone())
			.mcp_servers(servers)
			.additional_directories(dirs)
			.meta(self.session_meta());
		self.request(acp::AGENT_METHOD_NAMES.session_new, &request, Pending::New);
	}

	/// The launch's MCP servers and the directories `add_dirs` as this agent
	/// takes them, with one notice each (per chat) for what it can't.
	fn extras(&mut self, add_dirs: &[PathBuf]) -> (Vec<acp::McpServer>, Vec<PathBuf>) {
		let none = acp::McpCapabilities::default();
		let caps = self.caps();
		let mcp = caps.map_or(&none, |c| &c.mcp_capabilities);
		let roots = caps.is_some_and(|c| c.session_capabilities.additional_directories.is_some());
		let (servers, left_out) = mcp_for(&self.launch.mcp_servers, mcp);
		let (dirs, unusable) = if roots {
			let (dirs, unusable) = usable_dirs(add_dirs);
			let unusable: Vec<String> = unusable.iter().map(|d| d.display().to_string()).collect();
			(dirs, unusable)
		} else {
			(Vec::new(), Vec::new())
		};
		if !left_out.is_empty() && !self.noticed.mcp {
			self.noticed.mcp = true;
			self.transcript.notice(
				Tone::Info,
				format!(
					"{} can't reach these MCP servers' transports; left out: {}",
					self.launch.agent.name,
					left_out.join(", ")
				),
			);
		}
		if !add_dirs.is_empty() && !self.noticed.dirs {
			if !roots {
				self.noticed.dirs = true;
				self.transcript.notice(
					Tone::Info,
					format!(
						"{} doesn't take extra directories; --add-dir is ignored",
						self.launch.agent.name
					),
				);
			} else if !unusable.is_empty() {
				self.noticed.dirs = true;
				self.transcript.notice(
					Tone::Warning,
					format!("Not an existing absolute directory, left out: {}", unusable.join(", ")),
				);
			}
		}
		(servers, dirs)
	}

	/// Reopens stored session `id` in the chat's folder.
	fn reopen(&mut self, id: acp::SessionId) {
		let place =
			Place { cwd: self.launch.cwd.clone(), add_dirs: self.launch.add_dirs.clone() };
		self.reopen_in(id, place);
	}

	/// Reopens stored session `id` in `place`: `session/load` (the transcript
	/// replays from empty), else `session/resume`, else a new session. The
	/// chat moves to `place` once the session opens.
	fn reopen_in(&mut self, id: acp::SessionId, place: Place) {
		let caps = self.caps();
		let load = caps.is_some_and(|c| c.load_session);
		let resume = caps.is_some_and(|c| c.session_capabilities.resume.is_some());
		let here = place.cwd == self.launch.cwd && place.add_dirs == self.launch.add_dirs;
		self.moving = (!here && (load || resume)).then(|| (id.clone(), place.clone()));
		self.opening = Some(id.clone());
		if load {
			self.transcript.clear();
			self.transcript.push(Entry::Welcome);
			let (servers, dirs) = self.extras(&place.add_dirs);
			let request = acp::LoadSessionRequest::new(id.clone(), place.cwd)
				.mcp_servers(servers)
				.additional_directories(dirs)
				.meta(self.session_meta());
			self.request(acp::AGENT_METHOD_NAMES.session_load, &request, Pending::Load(id));
		} else if resume {
			let (servers, dirs) = self.extras(&place.add_dirs);
			let request = acp::ResumeSessionRequest::new(id.clone(), place.cwd)
				.mcp_servers(servers)
				.additional_directories(dirs)
				.meta(self.session_meta());
			self.request(acp::AGENT_METHOD_NAMES.session_resume, &request, Pending::Resume(id));
		} else {
			self.transcript.notice(
				Tone::Warning,
				format!("{} can't reopen sessions; this is a new one", self.name()),
			);
			self.new_session();
		}
	}

	/// `session/close` of `session`, replaced by another, when the agent
	/// supports it.
	fn close_session(&mut self, session: acp::SessionId) {
		if self.can_close() {
			let request = acp::CloseSessionRequest::new(session);
			self.request(acp::AGENT_METHOD_NAMES.session_close, &request, Pending::Close);
		}
	}

	/// `session/list` from `cursor`: the chat's folder's sessions, or every
	/// folder's for the sessions picker scoped to all.
	fn list(&mut self, cursor: Option<String>, what: Pending) {
		let scope = match what {
			Pending::Sessions => self.scope,
			_ => overlay::Scope::Here,
		};
		let request = list_request(&self.launch.cwd, scope, cursor);
		self.request(acp::AGENT_METHOD_NAMES.session_list, &request, what);
	}

	/// The sessions picker's next page from `cursor` (the first without):
	/// `session/list`, else Tern's own index.
	fn fetch_sessions(&mut self, cursor: Option<String>) {
		if self.can_list() {
			return self.list(cursor, Pending::Sessions);
		}
		let Some(index) = &self.index else {
			return;
		};
		let folder = (self.scope == overlay::Scope::Here).then_some(self.launch.cwd.as_path());
		let list = index.sessions(folder);
		self
			.overlays
			.feed(picker::SESSIONS, Feed::Sessions { list, next: None });
	}

	/// The sessions picker switched to `scope`: the page loading for the
	/// other one is dropped and the first of this one fetched.
	fn rescope(&mut self, scope: overlay::Scope) {
		self.scope = scope;
		let stale: Vec<u64> = self
			.pending
			.iter()
			.filter(|(_, r)| matches!(r.what, Pending::Sessions))
			.map(|(id, _)| *id)
			.collect();
		for id in stale {
			self.pending.remove(&id);
			if let Some(client) = &self.client {
				client.cancel_request(id);
			}
		}
		self.fetch_sessions(None);
	}

	/// Whether Tern keeps its own index of the agent's sessions: it can load
	/// them but not list them.
	fn indexes(&self) -> bool {
		self.caps().is_some_and(|c| c.load_session) && !self.can_list()
	}

	/// Records the open session in Tern's index (when kept) as used now,
	/// with `title` when given.
	fn index_session(&mut self, title: Option<&str>) {
		let (Some(index), Some(session)) = (&mut self.index, &self.session) else {
			return;
		};
		if let Err(err) = index.touch(&session.0, &self.launch.cwd, title, Timestamp::now()) {
			tracing::warn!(%err, "saving the session index failed");
		}
	}

	/// The chat moves to `place`: host terminals, `@` completion and paths
	/// resolve there, the branch follows and Tern hears the folder (OSC 7).
	fn move_to(&mut self, ui: &mut Ui, place: Place) {
		if place.cwd != self.launch.cwd {
			tracing::info!(cwd = %place.cwd.display(), "the chat follows the session's folder");
			ui.raw(&osc::place(&place.cwd));
			self.branch = dock::branch(&place.cwd);
			if let Some(client) = &mut self.client {
				client.set_cwd(place.cwd.clone());
			}
		}
		self.launch.cwd = place.cwd;
		self.launch.add_dirs = place.add_dirs;
	}

	/// A session exists: the user variable, its modes and options, the
	/// launch's `--model`/`--mode`/`--prompt`, then the queue.
	fn adopt(
		&mut self,
		ui: &mut Ui,
		id: acp::SessionId,
		modes: Option<acp::SessionModeState>,
		config: Option<Vec<acp::SessionConfigOption>>,
	) {
		ui.raw(&osc::session(&self.launch.agent.id, &id.0));
		self.opening = None;
		if let Some(old) = self.session.take_if(|old| *old != id) {
			self.close_session(old);
			self.clear_status(ui);
		}
		if let Some((_, place)) = self.moving.take_if(|(session, _)| *session == id) {
			self.move_to(ui, place);
		}
		self.moving = None;
		if let Some(modes) = &modes {
			self.transcript.session.mode = Some(modes.current_mode_id.0.to_string());
		}
		self.modes = modes;
		if let Some(config) = config {
			self.transcript.session.config = config;
		}
		self.session = Some(id);
		self.signed_out = false;
		self.index_session(None);
		if !self.started {
			self.started = true;
			if let Some(model) = self.launch.model.clone() {
				self.apply_model(&model);
			}
			if let Some(mode) = self.launch.mode.clone() {
				self.apply_mode(&mode);
			}
			if let Some(text) = self.launch.prompt.take() {
				self
					.queue
					.insert(0, Queued { text, attachments: Vec::new() });
			}
		}
		self.drain_queue(ui);
	}

	/// `--model`: the model option's value matching `model` by id, else by
	/// name (case-insensitively).
	fn apply_model(&mut self, model: &str) {
		let found =
			select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Model)
				.and_then(|(option, select)| {
					let values = choices(select);
					let hit = values
						.iter()
						.find(|v| &*v.value.0 == model)
						.or_else(|| values.iter().find(|v| v.name.eq_ignore_ascii_case(model)))?;
					Some((option.id.clone(), hit.value.clone(), hit.value == select.current_value))
				});
		let has_option =
			select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Model)
				.is_some();
		let legacy = if has_option {
			None
		} else {
			self
				.legacy
				.as_ref()
				.and_then(|m| legacy_find(m, model).map(|hit| (hit.id.clone(), hit.id == m.current)))
		};
		match (found, legacy) {
			(Some((_, _, true)), _) | (None, Some((_, true))) => {},
			(Some((id, value, false)), _) => {
				self.set_config(id, acp::SessionConfigOptionValue::value_id(value));
			},
			(None, Some((id, false))) => self.set_legacy_model(id),
			(None, None) => {
				self
					.transcript
					.notice(Tone::Warning, format!("{} has no model named {model}", self.name()));
			},
		}
	}

	/// The legacy `session/set_model`; the chip follows once the agent
	/// agrees.
	fn set_legacy_model(&mut self, model: String) {
		let Some(session) = &self.session else {
			return;
		};
		let body = legacy::set_model_params(session, &model);
		self.send(Request {
			what:   Pending::SetLegacyModel(model),
			method: legacy::SET_MODEL,
			params: body,
		});
	}

	/// `--mode`: a session mode by id or name, else the mode option's value.
	fn apply_mode(&mut self, mode: &str) {
		let by_mode = self.modes.as_ref().and_then(|m| {
			m.available_modes
				.iter()
				.find(|x| &*x.id.0 == mode)
				.or_else(|| {
					m.available_modes
						.iter()
						.find(|x| x.name.eq_ignore_ascii_case(mode))
				})
				.map(|x| x.id.clone())
		});
		if let Some(id) = by_mode {
			return self.set_mode(id);
		}
		let by_option =
			select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Mode)
				.and_then(|(option, select)| {
					let values = choices(select);
					let hit = values
						.iter()
						.find(|v| &*v.value.0 == mode)
						.or_else(|| values.iter().find(|v| v.name.eq_ignore_ascii_case(mode)))?;
					Some((option.id.clone(), hit.value.clone()))
				});
		match by_option {
			Some((id, value)) => self.set_config(id, acp::SessionConfigOptionValue::value_id(value)),
			None => {
				self
					.transcript
					.notice(Tone::Warning, format!("{} has no mode named {mode}", self.name()));
			},
		}
	}

	/// `session/set_mode`.
	fn set_mode(&mut self, mode: acp::SessionModeId) {
		let Some(session) = self.session.clone() else {
			return;
		};
		// Shown at once; the answer (or a `current_mode_update`) confirms.
		self.transcript.session.mode = Some(mode.0.to_string());
		let request = acp::SetSessionModeRequest::new(session, mode.clone());
		self.request(acp::AGENT_METHOD_NAMES.session_set_mode, &request, Pending::SetMode(mode));
	}

	/// `session/set_config_option`.
	fn set_config(&mut self, id: acp::SessionConfigId, value: acp::SessionConfigOptionValue) {
		let Some(session) = self.session.clone() else {
			return;
		};
		// Shown at once; the answer carries the whole set.
		for option in &mut self.transcript.session.config {
			if option.id != id {
				continue;
			}
			match (&mut option.kind, &value) {
				(
					acp::SessionConfigKind::Select(s),
					acp::SessionConfigOptionValue::ValueId { value },
				) => {
					s.current_value = value.clone();
				},
				(
					acp::SessionConfigKind::Boolean(b),
					acp::SessionConfigOptionValue::Boolean { value },
				) => {
					b.current_value = *value;
				},
				_ => {},
			}
		}
		let request = acp::SetSessionConfigOptionRequest::new(session, id, value);
		self.request(acp::AGENT_METHOD_NAMES.session_set_config_option, &request, Pending::SetConfig);
	}

	// ── Agent events ───────────────────────────────────────────────────

	/// Takes the agent's events.
	fn poll(&mut self, ui: &mut Ui) {
		let Some(client) = &mut self.client else {
			return;
		};
		let events = client.poll();
		let changed = !events.is_empty();
		for event in events {
			self.dirty = true;
			self.event(ui, event);
		}
		if changed && self.overlays.contains(Roster::KEY) {
			self
				.overlays
				.feed(Roster::KEY, Feed::Agents(self.transcript.subagents()));
		}
		self.refresh_log();
		self.show_waiting();
		self.sync_status(ui);
	}

	/// One event from the agent.
	fn event(&mut self, ui: &mut Ui, event: Event) {
		match event {
			Event::Update(note) => {
				let now = now_ms();
				let tern = &mut ui.tern;
				let mut blob = |bytes: Vec<u8>, mime: &str| {
					tern
						.blob(bytes, Some(mime))
						.map_err(|err| tracing::warn!(%err, "an image didn't upload"))
						.ok()
				};
				match self.route(&note.session_id) {
					Route::Open => {},
					Route::Thread => {
						// A subagent's or Codex collab agent's thread lands under
						// its card.
						self
							.transcript
							.apply_thread(&note.session_id.0, note.update, now, &mut blob);
						return;
					},
					Route::Either => {
						if self.transcript.apply_thread(
							&note.session_id.0,
							note.update.clone(),
							now,
							&mut blob,
						) {
							return;
						}
					},
				}
				let effect = self.transcript.apply(note.update, now, &mut blob);
				if effect == transcript::Effect::Title
					&& let Some(title) = self.transcript.session.title.clone()
				{
					ui.raw(&osc::title(&title));
					// A load's replay titles the session being opened.
					if self.session.as_ref() == Some(&note.session_id) {
						self.index_session(Some(&title));
					}
				}
			},
			Event::Answer { id, result } => {
				self.abandoned.remove(&id);
				if let Some(request) = self.pending.remove(&id) {
					self.answer(ui, request, result);
				}
			},
			Event::Permission { id, request } => {
				self
					.waiting
					.push_back(Waiting::Permission(id, Box::new(request)));
			},
			Event::Elicitation { id, request } => match request.mode {
				acp::ElicitationMode::Form(form) => {
					self
						.waiting
						.push_back(Waiting::Ask(id, request.message, Box::new(form)));
				},
				acp::ElicitationMode::Url(url) => {
					self
						.waiting
						.push_back(Waiting::Link(id, request.message, Box::new(url)));
				},
				_ => {
					if let Some(client) = &self.client {
						client.respond(
							id,
							Err(RpcError {
								code:    RpcError::INVALID_PARAMS,
								message: "Tern doesn't know this elicitation mode".to_owned(),
								data:    None,
							}),
						);
					}
				},
			},
			Event::ElicitationComplete { elicitation_id } => {
				self.elicitation_complete(&elicitation_id);
			},
			Event::CancelRequest { id } => self.withdrawn(&id),
			Event::Request { id, method, params } => self.agent_request(ui, id, &method, &params),
			Event::Notification { method, params } => self.agent_notification(ui, &method, &params),
			Event::AuthStatus(status) => self.account = Some(status),
			Event::Subagent { session_id, update } => {
				let owner = owner(&session_id, self.session.as_ref(), self.opening.as_ref());
				self.transcript.subagent(owner, update, now_ms());
			},
			Event::Terminal { id } => self.transcript.terminal_changed(&id),
			Event::Closed { status, stderr } => self.closed(ui, status, &stderr),
		}
	}

	/// Where updates for `session` go: the open session's and the one being
	/// opened onto the screen; while a new or forked session awaits its
	/// answer, unknown ids may be it; everything else is a subagent's or a
	/// collab agent's thread.
	fn route(&self, session: &acp::SessionId) -> Route {
		if self.session.as_ref() == Some(session) || self.opening.as_ref() == Some(session) {
			return Route::Open;
		}
		if self.opening.is_some() {
			return Route::Thread;
		}
		let creating = self.session.is_none()
			|| self
				.pending
				.values()
				.any(|r| matches!(r.what, Pending::New | Pending::Fork));
		if creating {
			Route::Either
		} else {
			Route::Thread
		}
	}

	/// `elicitation/complete`: the URL flow `elicitation` finished. Its sheet
	/// closes (or its request leaves the queue), accepted first when the user
	/// hadn't answered.
	fn elicitation_complete(&mut self, elicitation: &str) {
		let accept = || {
			params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Accept(
				acp::ElicitationAcceptAction::new(),
			)))
		};
		let client = self.client.as_ref();
		self.waiting.retain(|w| match w {
			Waiting::Link(id, _, url) if &*url.elicitation_id.0 == elicitation => {
				if let Some(client) = client {
					client.respond(id.clone(), Ok(accept()));
				}
				false
			},
			_ => true,
		});
		let overlays = &mut self.overlays;
		self.shown.retain(|s| match &s.sheet {
			Sheet::Link { elicitation: e, answered } if e == elicitation => {
				if !answered && let Some(client) = client {
					client.respond(s.id.clone(), Ok(accept()));
				}
				overlays.close(&s.key);
				false
			},
			_ => true,
		});
	}

	/// `$/cancel_request`: the agent withdrew request `id`; its sheet closes
	/// (or it leaves the queue) and it is answered `-32800`, unless the user
	/// already answered it (a URL sheet past Continue).
	fn withdrawn(&mut self, id: &Value) {
		self.end_requests(
			|request, _| request == id,
			|sheet| sheet.owed().then(|| Err(withdrawn_error())),
		);
	}

	/// The user cancelled `cancel`: the agent requests it scopes close and
	/// are answered `cancel` (cancelled for permissions and Cursor's asks).
	fn cancel_scoped(&mut self, cancel: &Cancel<'_>) {
		self.end_requests(|_, scope| scope.ends(cancel), |sheet| sheet.cancelled().map(Ok));
	}

	/// Closes the sheets (and drops the queued agent requests) `ends`
	/// picks, answering each with `answer` unless it gives `None`; a plan
	/// ended this way shows cancelled.
	fn end_requests(
		&mut self,
		ends: impl Fn(&Value, &Scope) -> bool,
		answer: impl Fn(&Sheet) -> Option<Result<Value, RpcError>>,
	) {
		let now = now_ms();
		let client = self.client.as_ref();
		let transcript = &mut self.transcript;
		let mut end = |id: &Value, sheet: &Sheet| {
			if let Sheet::Plan { tool_call } = sheet {
				transcript.cursor_plan_outcome(tool_call, &cursor::PlanOutcome::Cancelled, now);
			}
			if let (Some(client), Some(result)) = (client, answer(sheet)) {
				client.respond(id.clone(), result);
			}
		};
		self.waiting.retain(|w| {
			if !ends(w.id(), &w.scope()) {
				return true;
			}
			end(w.id(), &w.sheet());
			false
		});
		let overlays = &mut self.overlays;
		self.shown.retain(|s| {
			if !ends(&s.id, &s.scope) {
				return true;
			}
			overlays.close(&s.key);
			end(&s.id, &s.sheet);
			false
		});
	}

	/// An agent request the host doesn't serve: Cursor's blocking asks wait
	/// for their sheets (a plan shows its card at once); Qwen's
	/// `_qwencode/start_turn` asking to run a background turn of the open
	/// session is admitted unless a turn runs (one of another session never
	/// is); anything else is answered `METHOD_NOT_FOUND`.
	fn agent_request(&mut self, ui: &mut Ui, id: Value, method: &str, params: &Value) {
		if let Some(turn) = ext::AgentTurn::parse(method, params) {
			let ours = turn_is_ours(params, self.session.as_ref());
			if !ours {
				tracing::debug!(method, "a turn event of another session; refused");
			}
			let accepted = ours && (!turn.start || self.turn.is_none());
			if let Some(client) = &self.client {
				client.respond(id, Ok(serde_json::json!({ "accepted": accepted })));
			}
			if accepted {
				self.agent_turn(ui, &turn);
			}
			return;
		}
		let waiting = match method {
			cursor::ASK_QUESTION => cursor::AskQuestion::parse(params)
				.map(|question| Waiting::CursorAsk(id.clone(), Box::new(question))),
			cursor::CREATE_PLAN => cursor::CreatePlan::parse(params).map(|plan| {
				self.transcript.cursor_plan(&plan, now_ms());
				Waiting::CursorPlan(id.clone(), Box::new(plan))
			}),
			_ => {
				tracing::debug!(method, "the agent asked for a method Tern doesn't serve");
				if let Some(client) = &self.client {
					client.respond(
						id,
						Err(RpcError {
							code:    RpcError::METHOD_NOT_FOUND,
							message: format!("Tern doesn't handle {method}"),
							data:    None,
						}),
					);
				}
				return;
			},
		};
		if let Some(waiting) = waiting {
			self.waiting.push_back(waiting);
		} else {
			tracing::warn!(method, "the agent sent a request Tern couldn't read");
			if let Some(client) = &self.client {
				client.respond(
					id,
					Err(RpcError {
						code:    RpcError::INVALID_PARAMS,
						message: format!("Tern couldn't read this {method}"),
						data:    None,
					}),
				);
			}
		}
	}

	/// An agent notification other than `session/update`: Cursor's todos,
	/// tasks and images land in the transcript; Qwen's
	/// `_qwencode/start_turn`/`end_turn` bracket a turn the agent started.
	fn agent_notification(&mut self, ui: &mut Ui, method: &str, params: &Value) {
		let now = now_ms();
		match method {
			cursor::UPDATE_TODOS => {
				if let Some(update) = cursor::UpdateTodos::parse(params) {
					self.transcript.todos(update, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::TASK => {
				if let Some(task) = cursor::Task::parse(params) {
					self.transcript.cursor_task(task, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::GENERATE_IMAGE => {
				let Some(image) = cursor::GenerateImage::parse(params) else {
					tracing::debug!(method, "an agent notification didn't parse");
					return;
				};
				let tern = &mut ui.tern;
				let mut blob = |bytes: Vec<u8>, mime: &str| {
					tern
						.blob(bytes, Some(mime))
						.map_err(|err| tracing::warn!(%err, "an image didn't upload"))
						.ok()
				};
				self.transcript.generated_image(image, now, &mut blob);
			},
			_ => {
				if let Some(turn) = ext::AgentTurn::parse(method, params) {
					if turn_is_ours(params, self.session.as_ref()) {
						self.agent_turn(ui, &turn);
					} else {
						tracing::debug!(method, "a turn event of another session; ignored");
					}
				} else {
					tracing::debug!(method, "an agent notification Tern doesn't handle");
				}
			},
		}
	}

	/// Qwen's `_qwencode/start_turn` opens a live turn without a user card
	/// (only when no turn runs); `_qwencode/end_turn` closes it.
	fn agent_turn(&mut self, ui: &mut Ui, turn: &ext::AgentTurn) {
		if turn.start {
			if self.turn.is_some() {
				tracing::debug!(source = %turn.source, "the agent started a turn while one runs");
				return;
			}
			self.transcript.agent_turn(&turn.source, now_ms());
			self.turn = Some(Turn {
				started:  Instant::now(),
				age:      None,
				stopping: false,
				agent:    true,
			});
			ui.raw(osc::BUSY);
		} else if self.turn.as_ref().is_some_and(|t| t.agent) {
			let settled = match turn.reason.as_deref() {
				Some("cancelled") => (osc::State::Idle, None),
				_ => (osc::State::Done, None),
			};
			self.end_agent_turn(ui, settled);
		}
	}

	/// The agent's own turn ended, settling the program status as
	/// `settled`: the transcript closes it, then the queue drains.
	fn end_agent_turn(&mut self, ui: &mut Ui, settled: (osc::State, Option<String>)) {
		self.transcript.end_agent_turn(now_ms());
		self.turn = None;
		self.settled = Some(settled);
		ui.raw(osc::IDLE);
		self.drain_queue(ui);
	}

	/// The agent exited: an exit card with its stderr tail and Restart.
	fn closed(&mut self, ui: &mut Ui, status: Option<std::process::ExitStatus>, stderr: &[String]) {
		if let Some(client) = self.client.take() {
			let (traffic, _) = client.traffic_since(0);
			self.last_run = Some(LastRun { traffic, stderr: stderr.to_vec() });
		}
		self.log_view = None;
		self.pending.clear();
		self.abandoned.clear();
		self.waiting.clear();
		for shown in self.shown.drain(..) {
			self.overlays.close(&shown.key);
		}
		self.overlays.close(auth::KEY);
		// An unanswered steer may never have reached the turn: it goes again
		// once the agent is back.
		if let Some(steer) = self.steering.take() {
			steer.requeue(&mut self.queue);
		}
		if self.turn.take().is_some() {
			self.transcript.end_turn(End::Interrupted, now_ms());
			ui.raw(osc::IDLE);
		}
		self.transcript.agent_gone(now_ms());
		self.clear_status(ui);
		let status = status.map_or_else(|| "killed".to_owned(), |s| s.to_string());
		let tail = stderr[stderr.len().saturating_sub(STDERR_LINES)..].join("\n");
		self
			.transcript
			.error(format!("{} exited ({status})", self.name()), None, tail, vec![
				CardAction::Restart,
			]);
	}

	/// Respawns the agent and reopens the session it had.
	fn restart(&mut self) {
		self.launch.start = self
			.session
			.take()
			.map_or(Start::New, |id| Start::Resume(id.0.to_string()));
		self.init = None;
		self.spawn();
	}

	/// An answer to one of our requests.
	fn answer(&mut self, ui: &mut Ui, request: Request, result: Result<Value, RpcError>) {
		let result = match result {
			Ok(value) => value,
			Err(err) => return self.refused(ui, request, err),
		};
		// Gemini, Qwen and OpenCode answer with the legacy `models` state.
		if matches!(
			request.what,
			Pending::New | Pending::Load(_) | Pending::Resume(_) | Pending::Fork
		) && let Some(models) = legacy::Models::from_response(&result)
		{
			self.legacy = Some(models);
		}
		match request.what {
			Pending::Initialize => match serde_json::from_value::<acp::InitializeResponse>(result) {
				Ok(init) if init.protocol_version != ProtocolVersion::V1 => {
					self.transcript.error(
						format!(
							"{} speaks ACP version {}; Tern supports version 1",
							self.name(),
							init.protocol_version.as_u16()
						),
						None,
						String::new(),
						Vec::new(),
					);
					// The schema says to disconnect from an agent of another
					// version.
					self.stop_agent();
				},
				Ok(init) => {
					if let Some(info) = &init.agent_info {
						self.version.clone_from(&info.version);
						if let Some(name) = advertised_name(&self.launch.agent, info) {
							self.launch.agent.name = name;
						}
					}
					self.methods = Vec::new();
					merge_methods(&mut self.methods, init.auth_methods.clone());
					self.auth = auth::entries(&self.methods, self.spec.as_ref());
					if let Some(models) = legacy::Models::from_init_meta(init.meta.as_ref()) {
						self.legacy = Some(models);
					}
					self.images = ext::ImageLimits::from_init(&init);
					self.init = Some(init);
					if self.indexes() {
						if self.index.is_none() {
							self.index = Some(Index::open(&self.launch.state_dir, &self.launch.agent.id));
						}
					} else {
						self.index = None;
					}
					self.open_start();
				},
				Err(err) => self.malformed("initialize", &err),
			},
			Pending::New => match serde_json::from_value::<acp::NewSessionResponse>(result) {
				Ok(r) => {
					if self.session.is_some() {
						self.transcript.notice(Tone::Info, "New session");
					}
					self.adopt(ui, r.session_id, r.modes, r.config_options);
				},
				Err(err) => self.malformed("session/new", &err),
			},
			Pending::Load(id) => match serde_json::from_value::<acp::LoadSessionResponse>(result) {
				Ok(r) => self.adopt(ui, id, r.modes, r.config_options),
				Err(err) => self.malformed("session/load", &err),
			},
			Pending::Resume(id) => {
				match serde_json::from_value::<acp::ResumeSessionResponse>(result) {
					Ok(r) => {
						self.transcript.notice(
							Tone::Info,
							format!("{} resumed without showing earlier messages", self.name()),
						);
						self.adopt(ui, id, r.modes, r.config_options);
					},
					Err(err) => self.malformed("session/resume", &err),
				}
			},
			Pending::Fork => match serde_json::from_value::<acp::ForkSessionResponse>(result) {
				Ok(r) if self.caps().is_some_and(|c| c.load_session) => self.reopen(r.session_id),
				Ok(r) => self.adopt(ui, r.session_id, r.modes, r.config_options),
				Err(err) => self.malformed("session/fork", &err),
			},
			Pending::Newest => match serde_json::from_value::<acp::ListSessionsResponse>(result) {
				Ok(r) => match r
					.sessions
					.into_iter()
					.max_by(|a, b| a.updated_at.cmp(&b.updated_at))
				{
					Some(newest) => self.reopen(newest.session_id),
					None => self.new_session(),
				},
				Err(err) => {
					self.malformed("session/list", &err);
					self.new_session();
				},
			},
			Pending::Sessions => match serde_json::from_value::<acp::ListSessionsResponse>(result) {
				Ok(r) => self
					.overlays
					.feed(picker::SESSIONS, Feed::Sessions { list: r.sessions, next: r.next_cursor }),
				Err(err) => self
					.overlays
					.feed(picker::SESSIONS, Feed::Failed(err.to_string())),
			},
			Pending::Prompt => {
				self.end_turn(ui, End::Response(result));
			},
			Pending::Authenticate => {
				self.overlays.close(auth::KEY);
				self.signed_in(ui);
			},
			Pending::SetMode(mode) => {
				if let Some(modes) = &mut self.modes {
					modes.current_mode_id = mode;
				}
			},
			Pending::SetConfig => {
				if let Ok(r) = serde_json::from_value::<acp::SetSessionConfigOptionResponse>(result) {
					self.transcript.session.config = r.config_options;
				}
			},
			Pending::Steer => self.steered(ui, SteerOutcome::parse(&result)),
			Pending::Delete(id) => {
				if let Some(index) = &mut self.index
					&& let Err(err) = index.remove(&id.0)
				{
					tracing::warn!(%err, "saving the session index failed");
				}
				self.overlays.feed(picker::SESSIONS, Feed::Deleted(id));
			},
			Pending::Close => {},
			Pending::Logout => {
				self
					.transcript
					.notice(Tone::Success, format!("Signed out of {}", self.name()));
			},
			Pending::SetLegacyModel(model) => {
				if let Some(models) = &mut self.legacy {
					models.current = model;
				}
			},
		}
	}

	/// An answer that didn't parse.
	fn malformed(&mut self, method: &str, err: &serde_json::Error) {
		self.transcript.error(
			format!("{} answered {method} in a way Tern doesn't understand", self.name()),
			None,
			err.to_string(),
			Vec::new(),
		);
	}

	/// A request failed: `-32000` (and Goose's missing provider) opens the
	/// sign-in sheet; `-32800` means it was cancelled.
	fn refused(&mut self, ui: &mut Ui, request: Request, err: RpcError) {
		if err.code == RpcError::REQUEST_CANCELLED {
			return self.request_cancelled(ui, request);
		}
		let need = auth_need(&err);
		let auth = need != AuthNeed::None;
		match request.what {
			Pending::Prompt if auth => {
				self.transcript.retract();
				self.turn = None;
				self.settled = Some((osc::State::Idle, None));
				ui.raw(osc::IDLE);
				self.resend = self.sent.take();
				self.open_auth_for(&err, need);
			},
			Pending::Prompt => {
				self.end_turn(ui, End::Failed { code: err.code, message: err.message });
			},
			Pending::New | Pending::Load(_) | Pending::Resume(_) | Pending::Fork if auth => {
				self.retry = Some(request);
				self.open_auth_for(&err, need);
			},
			Pending::New | Pending::Load(_) | Pending::Resume(_) | Pending::Fork => {
				self.transcript.error(
					format!("{} couldn't open a session", self.name()),
					Some(err.code.to_string()),
					err.message,
					Vec::new(),
				);
				if self.session.is_none() && !matches!(request.what, Pending::New) {
					self.new_session();
				}
			},
			Pending::Authenticate => self.overlays.feed(auth::KEY, Feed::Failed(err.message)),
			Pending::Sessions => self
				.overlays
				.feed(picker::SESSIONS, Feed::Failed(err.message)),
			Pending::Newest => self.new_session(),
			Pending::Initialize => {
				self.transcript.error(
					format!("{} didn't initialize", self.name()),
					Some(err.code.to_string()),
					err.message,
					vec![CardAction::Restart],
				);
			},
			Pending::SetMode(_) | Pending::SetConfig => {
				self.transcript.notice(Tone::Error, err.message);
			},
			Pending::Steer => {
				tracing::debug!(code = err.code, message = %err.message, "a steer was refused");
				self.steered(ui, None);
			},
			Pending::Delete(_) => self
				.overlays
				.feed(picker::SESSIONS, Feed::Failed(err.message)),
			Pending::Close => {
				tracing::debug!(code = err.code, message = %err.message, "session/close failed");
			},
			Pending::Logout => {
				self.transcript.notice(
					Tone::Error,
					format!("Couldn't sign out of {}: {}", self.name(), err.message),
				);
			},
			Pending::SetLegacyModel(_) => {
				self.transcript.notice(Tone::Error, err.message);
			},
		}
	}

	/// Our request was answered `-32800` (usually because we withdrew it):
	/// it ends quietly, and what waited on it moves on.
	fn request_cancelled(&mut self, ui: &mut Ui, request: Request) {
		tracing::debug!(method = request.method, "a request was cancelled");
		match request.what {
			Pending::Prompt => self.end_turn(ui, End::Interrupted),
			Pending::Load(_) | Pending::Resume(_) => {
				self.opening = None;
				if self.session.is_none() {
					self.new_session();
				}
			},
			Pending::New | Pending::Fork if self.session.is_none() => {
				self
					.transcript
					.notice(Tone::Info, "Stopped opening the session; /new starts one");
			},
			Pending::Newest => self.new_session(),
			Pending::Sessions => self
				.overlays
				.feed(picker::SESSIONS, Feed::Failed("Cancelled".to_owned())),
			Pending::Steer => self.steered(ui, None),
			// The sign-in sheet's spinner stops; it stays for another try.
			Pending::Authenticate => self
				.overlays
				.feed(auth::KEY, Feed::Failed("The sign-in was cancelled".to_owned())),
			_ => {},
		}
	}

	/// Withdraws our requests in flight that `abandoned` picks
	/// (`$/cancel_request`), closing the agent requests scoped to them.
	fn abandon(&mut self, abandoned: impl Fn(&Pending) -> bool) {
		let Some(client) = &self.client else {
			return;
		};
		let ids: Vec<u64> = self
			.pending
			.iter()
			.filter(|(id, r)| abandoned(&r.what) && !self.abandoned.contains(*id))
			.map(|(id, _)| *id)
			.collect();
		if ids.is_empty() {
			return;
		}
		for id in &ids {
			tracing::debug!(id, "withdrawing a request");
			client.cancel_request(*id);
		}
		self.abandoned.extend(ids.iter().copied());
		self.cancel_scoped(&Cancel { session: None, requests: &ids });
	}

	// ── Sign-in ────────────────────────────────────────────────────────

	/// Opens the sign-in sheet.
	fn open_auth(&mut self) {
		let sheet = Auth::new(&self.launch.agent.name, self.auth.clone());
		self.overlays.open(Box::new(sheet));
	}

	/// Opens the sign-in sheet for refusal `err`: the agent's message under
	/// the head, the auth methods its `data` carries (Kimi, Qwen) added, and
	/// for Goose's missing provider a "Run goose configure" entry.
	fn open_auth_for(&mut self, err: &RpcError, need: AuthNeed) {
		let carried = ext::error_auth_methods(err.data.as_ref());
		if !carried.is_empty() {
			merge_methods(&mut self.methods, carried);
			self.auth = auth::entries(&self.methods, self.spec.as_ref());
		}
		let mut sheet = Auth::new(&self.launch.agent.name, self.auth.clone());
		if !err.message.trim().is_empty() {
			sheet = sheet.reason(err.message.as_str());
		}
		if need == AuthNeed::Configure {
			sheet = sheet.configure("Run goose configure", self.goose_configure());
		}
		self.overlays.open(Box::new(sheet));
	}

	/// `goose configure`, with the Goose binary the chat runs when it is one.
	fn goose_configure(&self) -> Vec<String> {
		let program = self
			.spec
			.as_ref()
			.map(|s| &s.program)
			.filter(|p| p.file_stem().is_some_and(|s| s == "goose"))
			.map_or_else(|| "goose".to_owned(), |p| p.display().to_string());
		vec![program, "configure".to_owned()]
	}

	/// Signed in: the refused request or prompt goes again.
	fn signed_in(&mut self, ui: &mut Ui) {
		self.signed_out = false;
		if let Some(request) = self.retry.take() {
			self.send(request);
		}
		if let Some(text) = self.resend.take() {
			self.submit(ui, &text);
		}
	}

	/// Runs a terminal sign-in with the pane: TSP closes, the program runs
	/// in the foreground, then TSP reconnects and the refused request goes
	/// again. `None` when TSP can't come back.
	fn sign_in_here(&mut self, mut ui: Ui, method: Method) -> Option<Ui> {
		let Method::Terminal { program, args, env } = method else {
			return Some(ui);
		};
		let off = self.paste.stop();
		ui.raw(&off);
		if let Err(err) = ui.tern.close() {
			tracing::warn!(%err, "closing TSP for a sign-in failed");
		}
		let status = Command::new(&program)
			.args(&args)
			.envs(env)
			.current_dir(&self.launch.cwd)
			.status();
		let surface = SurfaceOptions::inline()
			.id(SURFACE)
			.role("omp.session")
			.title(self.launch.agent.name.as_str())
			.adopt(true);
		let mut ui = match Ui::connect(self.options.clone(), surface) {
			Ok(Some(ui)) => ui,
			Ok(None) => return None,
			Err(err) => {
				tracing::warn!(%err, "reconnecting to Tern after a sign-in failed");
				return None;
			},
		};
		self.waker.set(ui.tsp_wake());
		let on = self.paste.start();
		ui.raw(&on);
		if let Some((bytes, id)) = &mut self.logo
			&& let Ok(blob) = ui.tern.blob(bytes.clone(), Some("image/svg+xml"))
		{
			*id = blob;
		}
		self.main = Main::new();
		match status {
			Ok(s) if s.success() => self.signed_in(&mut ui),
			Ok(s) => {
				self
					.transcript
					.notice(Tone::Warning, format!("{} exited ({s})", program.display()));
				self.signed_in(&mut ui);
			},
			Err(err) => {
				self
					.transcript
					.notice(Tone::Error, format!("Couldn't run {}: {err}", program.display()));
			},
		}
		self.dirty = true;
		Some(ui)
	}

	// ── Input ──────────────────────────────────────────────────────────

	/// One input from Tern.
	fn input(&mut self, ui: &mut Ui, input: Input<Msg>) {
		match input {
			Input::Key(key) => self.key(ui, &key),
			Input::Msg(msg, _) => self.msg(ui, msg),
			Input::Event(event) => self.tern_event(ui, &event),
			Input::Clipboard(bytes) => {
				for step in self.paste.feed(&bytes) {
					match step {
						PasteStep::Write(bytes) => ui.raw(&bytes),
						PasteStep::Image(image) => self.composer.attach(image),
						PasteStep::Text(text) => {
							let at = self.composer.cursor;
							self.composer.splice(at, at, &text);
						},
					}
				}
			},
		}
		// The sessions picker closed with a page still loading.
		if !self.overlays.contains(picker::SESSIONS) {
			self.abandon(|p| matches!(p, Pending::Sessions));
		}
		self.show_waiting();
		self.sync_status(ui);
	}

	/// A key: Ctrl+C, the top overlay, completion, the chat's keys, then
	/// the composer.
	fn key(&mut self, ui: &mut Ui, key: &Key) {
		if key.is("ctrl+c") {
			return self.ctrl_c(ui);
		}
		match self.overlays.key_press(key) {
			Outcome::Taken(Some(effect)) => return self.effect(ui, effect),
			Outcome::Taken(None) => return,
			Outcome::Pass => {},
		}
		if self.completion.key_press(key, &mut self.composer) {
			return;
		}
		if key.is("escape") {
			if self.turn.is_some() {
				self.cancel_turn(ui);
			} else {
				// A slow session open or sign-in the user gave up on.
				self.abandon(|p| {
					matches!(
						p,
						Pending::New | Pending::Load(_) | Pending::Resume(_) | Pending::Authenticate
					)
				});
			}
			return;
		}
		if key.is("shift+tab") {
			return self.cycle_mode();
		}
		if key.is("alt+up") {
			return self.unqueue();
		}
		if key.is("ctrl+d") && self.composer.text.is_empty() {
			self.exit = Some(Exit::Quit(0));
			return;
		}
		if self.composer.key(key) == KeyResult::Submit {
			let text = self.composer.take();
			self.submit(ui, &text);
		}
	}

	/// Ctrl+C: clears the draft, else stops the turn, else arms the exit
	/// (a second press within 1.5 s quits).
	fn ctrl_c(&mut self, ui: &mut Ui) {
		if !self.composer.text.is_empty() {
			self.composer.set("", None);
		} else if self.turn.is_some() {
			self.cancel_turn(ui);
		} else if self.exit_armed.is_some_and(|at| at.elapsed() < EXIT_ARM) {
			self.exit = Some(Exit::Quit(0));
		} else {
			self.exit_armed = Some(Instant::now());
			self
				.transcript
				.notice(Tone::Info, "Press Ctrl+C again to exit");
		}
	}

	/// A handler's message.
	fn msg(&mut self, ui: &mut Ui, msg: Msg) {
		match msg {
			Msg::Transcript(view::Action::Toggle { key, collapsed }) => {
				self.transcript.toggle(&key, collapsed);
			},
			Msg::Transcript(view::Action::Copy(index)) => {
				if let Some(text) = self.transcript.user_text(index) {
					let bytes = osc::copy(text);
					ui.raw(&bytes);
				}
			},
			Msg::Transcript(view::Action::Card(action, index)) => self.card(action, index),
			Msg::Dock(action) => self.dock(ui, action),
			Msg::Overlay(key, action) if key == completion::KEY => {
				self.completion.action(&action, &mut self.composer);
			},
			Msg::Overlay(key, action) => {
				if let Some(effect) = self.overlays.action(&key, action) {
					self.effect(ui, effect);
				}
			},
		}
	}

	/// A transcript card's button; `index` is the card's entry.
	fn card(&mut self, action: CardAction, index: usize) {
		match action {
			CardAction::RetryInstall => self.install_or_spawn(),
			CardAction::Passthrough => self.exit = Some(Exit::Passthrough),
			CardAction::Restart if self.client.is_none() => self.restart(),
			CardAction::Restart => {},
			CardAction::SignIn => self.open_auth(),
			CardAction::ForkHere => match self.transcript.fork_point(index) {
				Some(point) => {
					let at = ForkAt {
						message_id:  point.message_id,
						fingerprint: point.fingerprint,
						occurrence:  point.occurrence,
					};
					self.fork(Some(&at));
				},
				None => {
					self
						.transcript
						.notice(Tone::Info, "This message can't be forked from");
				},
			},
		}
	}

	/// Splits the pane into a copy of the open session (`/fork`), cut at
	/// `at` when given ('Fork from here').
	fn fork(&mut self, at: Option<&ForkAt>) {
		if !self.can_fork() {
			self
				.transcript
				.notice(Tone::Info, format!("{} can't fork sessions", self.name()));
			return;
		}
		match (&self.launch.fork, &self.session) {
			(Some(fork), Some(session)) => {
				let request = ForkRequest { session: &session.0, add_dirs: &self.launch.add_dirs, at };
				if let Err(err) = fork(&request) {
					self.transcript.notice(Tone::Error, err);
				}
			},
			(Some(_), None) => {
				self.transcript.notice(Tone::Info, "No session to fork yet");
			},
			(None, _) => {
				self
					.transcript
					.notice(Tone::Info, "Forking needs a Tern pane");
			},
		}
	}

	/// A dock node's action.
	fn dock(&mut self, ui: &mut Ui, action: dock::Action) {
		match action {
			dock::Action::Edit(edit) => self.composer.edit(&edit),
			dock::Action::Undo => self.composer.undo(),
			dock::Action::Send(text) => {
				if text == self.composer.text {
					self.composer.take();
				}
				self.submit(ui, &text);
			},
			dock::Action::Submit => {
				let text = self.composer.take();
				self.submit(ui, &text);
			},
			dock::Action::Stop => self.cancel_turn(ui),
			dock::Action::Model => self.open_model(),
			dock::Action::Effort => self.cycle_effort(),
			dock::Action::Mode => self.open_mode(),
			dock::Action::Unqueue => self.unqueue(),
			dock::Action::Detach(i) => self.composer.detach(i),
			dock::Action::Agents => self.open_roster(),
		}
	}

	/// A Tern event no handler took.
	fn tern_event(&self, ui: &mut Ui, event: &wire::Event) {
		// A click in the composer asks for the keys back from an overlay.
		if let wire::Event::Focus(focus) = event
			&& focus.id == INPUT_ID
			&& !self.overlays.modal()
		{
			ui.focus = Some(INPUT_ID.to_owned());
			if let Err(err) = ui.tern.focus(ui.sf, Some(INPUT_ID)) {
				tracing::warn!(%err, "focusing the composer failed");
			}
		}
	}

	/// What an overlay asked for.
	fn effect(&mut self, ui: &mut Ui, effect: Effect) {
		match effect {
			Effect::Permission { id, outcome } => {
				self.shown.retain(|s| s.id != id);
				if let Some(client) = &self.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
			},
			Effect::Elicitation { id, response } => {
				// A URL sheet's Continue keeps it open, waiting for the browser.
				let accepted = matches!(response.action, acp::ElicitationAction::Accept(_));
				self.shown.retain_mut(|s| {
					if s.id != id {
						return true;
					}
					match &mut s.sheet {
						Sheet::Link { answered, .. } if accepted => {
							*answered = true;
							true
						},
						_ => false,
					}
				});
				if let Some(client) = &self.client {
					client.respond(id, Ok(params(&response)));
				}
			},
			Effect::DeleteSession(id) => {
				let request = acp::DeleteSessionRequest::new(id.clone());
				self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, Pending::Delete(id));
			},
			Effect::Logout => {
				self.request(
					acp::AGENT_METHOD_NAMES.logout,
					&acp::LogoutRequest::new(),
					Pending::Logout,
				);
			},
			Effect::Reveal(id) => self.reveal(ui, &id),
			Effect::Authenticate(Method::Agent(id)) => {
				self.request(
					acp::AGENT_METHOD_NAMES.authenticate,
					&acp::AuthenticateRequest::new(id),
					Pending::Authenticate,
				);
			},
			Effect::Authenticate(Method::ApiKey { id, prompt, key }) => {
				// The key goes on the wire only; nothing keeps or logs it.
				let body = prompt.params(&id, &key);
				if let Some(client) = &self.client {
					let sent = client.request(acp::AGENT_METHOD_NAMES.authenticate, &body);
					self.pending.insert(sent, Request {
						what:   Pending::Authenticate,
						method: acp::AGENT_METHOD_NAMES.authenticate,
						params: Value::Null,
					});
				}
			},
			Effect::Authenticate(method) => self.login = Some(method),
			Effect::NotSignedIn => {
				self.abandon(|p| matches!(p, Pending::Authenticate));
				self.signed_out = true;
				if let Some(text) = self.resend.take()
					&& self.composer.text.is_empty()
				{
					self.composer.set(text, None);
				}
				self.transcript.error(
					"Not signed in".to_owned(),
					None,
					format!("{} needs you to sign in before it can answer", self.name()),
					vec![CardAction::SignIn],
				);
			},
			Effect::SetConfig { id, value } => self.set_config(id, value),
			Effect::SetMode(mode) => self.set_mode(mode),
			Effect::Load { id, cwd, add_dirs } => {
				if self.turn.is_some() {
					self
						.transcript
						.notice(Tone::Warning, "Stop the turn (Esc) before opening another session");
				} else {
					let place =
						place_of(&self.launch.cwd, &self.launch.add_dirs, cwd.as_deref(), &add_dirs);
					self.reopen_in(id, place);
				}
			},
			Effect::MoreSessions(cursor) => {
				self.fetch_sessions((!cursor.is_empty()).then_some(cursor));
			},
			Effect::SessionScope(scope) => self.rescope(scope),
			Effect::StopSubagent(id) => {
				if let Some(client) = &self.client {
					client.notify(
						acp::AGENT_METHOD_NAMES.session_cancel,
						&acp::CancelNotification::new(acp::SessionId::new(id)),
					);
				}
			},
			Effect::ExportLog => self.export_log(),
			Effect::Copy(text) => {
				ui.raw(&osc::copy(&text));
				self.transcript.notice(Tone::Success, "Copied");
			},
			Effect::NewSession => self.new_session(),
			Effect::Switch(target) => self.exit = Some(Exit::Switch(target)),
			Effect::Open(overlay) => self.overlays.open(overlay),
			Effect::Respond { id, result } => {
				if let Some(at) = self.shown.iter().position(|s| s.id == id) {
					let shown = self.shown.remove(at);
					if let Sheet::Plan { tool_call } = &shown.sheet {
						self
							.transcript
							.cursor_plan_outcome(tool_call, &plan_outcome(&result), now_ms());
					}
				}
				if let Some(client) = &self.client {
					client.respond(id, Ok(result));
				}
			},
			Effect::SetLegacyModel(model) => self.set_legacy_model(model),
		}
	}

	/// Opens the next agent request's sheet when none shows.
	fn show_waiting(&mut self) {
		let overlays = &self.overlays;
		self.shown.retain(|s| overlays.contains(&s.key));
		if self.shown.iter().any(Shown::blocks) {
			return;
		}
		let Some(next) = self.waiting.pop_front() else {
			return;
		};
		self.dirty = true;
		self.completion.dismiss();
		let (sheet, scope) = (next.sheet(), next.scope());
		let question = |msg: String| (osc::Kind::Question, msg);
		let (id, key, blocker) = match next {
			Waiting::Permission(id, request) => {
				let known = self
					.transcript
					.tool_title(&request.tool_call.tool_call_id.0)
					.map(str::to_owned);
				let title = known
					.clone()
					.or_else(|| request.tool_call.fields.title.clone())
					.unwrap_or_else(|| "Permission".to_owned());
				let sheet = Permission::new(id.clone(), *request, known.as_deref());
				self.overlays.open(Box::new(sheet));
				(id, permission::KEY.to_owned(), (osc::Kind::Permission, title))
			},
			Waiting::Ask(id, message, form) => {
				let blocker = question(message.clone());
				self
					.overlays
					.open(Box::new(Ask::new(id.clone(), message, &form)));
				(id, ask::KEY.to_owned(), blocker)
			},
			Waiting::Link(id, message, url) => {
				let key = Link::key_for(&url.elicitation_id.0);
				let blocker = question(message.clone());
				let sheet = Link::new(self.name(), id.clone(), message, *url);
				self.overlays.open(Box::new(sheet));
				(id, key, blocker)
			},
			Waiting::CursorAsk(id, asked) => {
				let msg = asked
					.title
					.clone()
					.or_else(|| asked.questions.first().map(|q| q.prompt.clone()))
					.unwrap_or_else(|| "Question".to_owned());
				self
					.overlays
					.open(Box::new(Ask::cursor(id.clone(), *asked)));
				(id, ask::KEY.to_owned(), question(msg))
			},
			Waiting::CursorPlan(id, plan) => {
				let msg = plan.name.clone().unwrap_or_else(|| "Plan".to_owned());
				let sheet = PlanSheet::new(self.name(), id.clone(), *plan);
				self.overlays.open(Box::new(sheet));
				(id, PlanSheet::KEY.to_owned(), question(msg))
			},
		};
		self.shown.push(Shown { id, key, sheet, scope, blocker });
	}

	// ── Program status ─────────────────────────────────────────────────

	/// Reports the program status (OSC 7501) when it changed: blocked on the
	/// first sheet waiting on the user, working while a turn runs, else how
	/// the last turn settled; cleared once none of those remain (a sheet
	/// opened before any turn was answered).
	fn sync_status(&mut self, ui: &mut Ui) {
		let blocker = self
			.shown
			.iter()
			.find(|s| s.blocks())
			.map(|s| (s.blocker.0, s.blocker.1.as_str()));
		let Some((state, kind, msg)) =
			run_status(blocker, self.turn.is_some(), self.settled.as_ref())
		else {
			if self.reported.take().is_some() {
				ui.raw(osc::STATUS_CLEAR);
			}
			return;
		};
		let report = osc::status(state, kind, &self.launch.agent.id, msg);
		if self.reported.as_ref() != Some(&report) {
			ui.raw(&report);
			self.reported = Some(report);
		}
	}

	/// Removes the program status (the session was replaced, the agent
	/// exited, the chat closes); nothing is reported until the next turn.
	fn clear_status(&mut self, ui: &mut Ui) {
		self.settled = None;
		if self.reported.take().is_some() {
			ui.raw(osc::STATUS_CLEAR);
		}
	}

	// ── Prompts ────────────────────────────────────────────────────────

	/// Sends what the user wrote with the composer's images: a local command
	/// runs here; else it goes where [`Gate::route`] says.
	fn submit(&mut self, ui: &mut Ui, raw: &str) {
		let text = raw.trim();
		if text.is_empty() && self.composer.attachments().is_empty() {
			return;
		}
		if self.command(ui, text) {
			return;
		}
		let prompt =
			Queued { text: text.to_owned(), attachments: self.composer.take_attachments() };
		match self.gate().lane() {
			Lane::Steer => self.steer(prompt),
			Lane::Queue => self.queue.push(prompt),
			Lane::Prompt => self.prompt(ui, prompt),
		}
	}

	/// Runs `text` when it is a local slash command; false when it goes to
	/// the agent.
	fn command(&mut self, ui: &mut Ui, text: &str) -> bool {
		let Some(command) = text.strip_prefix('/') else {
			return false;
		};
		let (name, arg) = command
			.split_once(char::is_whitespace)
			.unwrap_or((command, ""));
		self.local(ui, name, arg.trim())
	}

	/// The state routing submissions and draining the queue.
	fn gate(&self) -> Gate {
		Gate {
			session:  self.session.is_some(),
			turn:     self.turn.is_some(),
			stopping: self.turn.as_ref().is_some_and(|t| t.stopping),
			steering: self.steering.is_some(),
			steers:   self.init.as_ref().is_some_and(ext::steering),
		}
	}

	/// `text` and `attachments` as prompt blocks for this agent, with a
	/// notice when images had to stay behind.
	fn build(&mut self, text: &str, attachments: Vec<Attachment>) -> prompt::Prompt {
		let none = acp::PromptCapabilities::default();
		let caps = self.caps().map_or(&none, |c| &c.prompt_capabilities);
		let mut built = prompt::build(text, &self.launch.cwd, attachments, caps);
		if built.dropped > 0 {
			self
				.transcript
				.notice(Tone::Warning, format!("{} doesn't take images", self.name()));
		}
		let cut = limit_images(&mut built.blocks, &self.images);
		if cut > 0 {
			built.images = built.images.saturating_sub(cut);
			self.transcript.notice(
				Tone::Warning,
				format!("Left out {cut} image(s) {} can't take: too large or too many", self.name()),
			);
		}
		built
	}

	/// Sends `prompt` into the running turn (`_session/steering`); the dock
	/// shows it until the agent answers.
	fn steer(&mut self, prompt: Queued) {
		let Some(session) = self.session.clone() else {
			return;
		};
		// The images are kept to go with the text if it has to queue.
		let built = self.build(&prompt.text, prompt.attachments.clone());
		if built.blocks.is_empty() {
			return;
		}
		let request = ext::SteerRequest::new(session, built.blocks);
		self.steering = Some(Steer { prompt, images: built.images, before: self.queue.len() });
		self.request(ext::STEERING, &request, Pending::Steer);
	}

	/// The agent answered the steer: taken, it joins the transcript (its own
	/// user card when the turn already ended); else it queues with its
	/// images, ahead of what was submitted while it was out. Either way the
	/// queue it held back may drain.
	fn steered(&mut self, ui: &mut Ui, outcome: Option<SteerOutcome>) {
		let Some(steer) = self.steering.take() else {
			return;
		};
		if taken(outcome) {
			self
				.transcript
				.steer(steer.prompt.text, steer.images, now_ms());
		} else {
			steer.requeue(&mut self.queue);
		}
		self.drain_queue(ui);
	}

	/// Sends `prompt` as `session/prompt`.
	fn prompt(&mut self, ui: &mut Ui, prompt: Queued) {
		let Some(session) = self.session.clone() else {
			return;
		};
		let built = self.build(&prompt.text, prompt.attachments);
		if built.blocks.is_empty() {
			return;
		}
		self
			.transcript
			.submit(prompt.text.as_str(), built.images, now_ms());
		self.sent = Some(prompt.text);
		let request = acp::PromptRequest::new(session, built.blocks);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::Prompt);
		self.index_session(None);
		self.turn =
			Some(Turn { started: Instant::now(), age: None, stopping: false, agent: false });
		ui.raw(osc::BUSY);
	}

	/// The turn ended: the transcript closes it, then the queue drains.
	fn end_turn(&mut self, ui: &mut Ui, end: End) {
		self.settled = Some(settled_of(&end));
		self.transcript.end_turn(end, now_ms());
		self.turn = None;
		ui.raw(osc::IDLE);
		self.drain_queue(ui);
	}

	/// Sends the oldest queued prompt once a session exists, no turn runs
	/// and no steer is out ([`Gate::drains`]); a queued local command (the
	/// launch's `--prompt`) runs and the next one goes.
	fn drain_queue(&mut self, ui: &mut Ui) {
		while self.gate().drains() && !self.queue.is_empty() {
			let next = self.queue.remove(0);
			if !self.command(ui, &next.text) {
				self.prompt(ui, next);
			}
		}
	}

	/// Alt+Up / the queue's Edit: the last queued prompt back into the
	/// composer, text and images ahead of the draft's.
	fn unqueue(&mut self) {
		let Some(last) = self.queue.pop() else {
			return;
		};
		// A prompt submitted before the steer out left: the steer's place
		// moves up with it.
		if let Some(steer) = &mut self.steering {
			steer.before = steer.before.min(self.queue.len());
		}
		let text = if self.composer.text.is_empty() {
			last.text
		} else {
			format!("{}\n{}", last.text, self.composer.text)
		};
		self.composer.set(text, None);
		let mut attachments = last.attachments;
		attachments.extend(self.composer.take_attachments());
		for attachment in attachments {
			self.composer.attach(attachment);
		}
	}

	/// Esc while busy: `session/cancel`; the agent requests the turn scopes
	/// (permissions, Cursor's asks, elicitations of the session or of the
	/// prompt request) close, answered cancelled. A turn the agent started
	/// itself ends here, as no prompt answer will.
	fn cancel_turn(&mut self, ui: &mut Ui) {
		let (Some(turn), Some(session)) = (&mut self.turn, self.session.clone()) else {
			return;
		};
		turn.stopping = true;
		let agent = turn.agent;
		let Some(client) = &self.client else {
			return;
		};
		client.notify(
			acp::AGENT_METHOD_NAMES.session_cancel,
			&acp::CancelNotification::new(session.clone()),
		);
		let prompts: Vec<u64> = self
			.pending
			.iter()
			.filter(|(_, r)| matches!(r.what, Pending::Prompt))
			.map(|(id, _)| *id)
			.collect();
		self.cancel_scoped(&Cancel { session: Some(&*session.0), requests: &prompts });
		if agent {
			self.end_agent_turn(ui, (osc::State::Idle, None));
		}
	}

	/// A local slash command; false when `name` isn't one (it goes to the
	/// agent as prompt text).
	fn local(&mut self, ui: &mut Ui, name: &str, arg: &str) -> bool {
		match name {
			"agent" => self.overlays.open(Box::new(Picker::agents(&self.launch))),
			"model" if arg.is_empty() => self.open_model(),
			"model" => self.apply_model(arg),
			"mode" if arg.is_empty() => self.open_mode(),
			"mode" => self.apply_mode(arg),
			"config" => {
				if self.transcript.session.config.is_empty() {
					self
						.transcript
						.notice(Tone::Info, format!("{} has no settings to change", self.name()));
				} else {
					self
						.overlays
						.open(Box::new(Picker::config(&self.transcript.session.config)));
				}
			},
			"sessions" if self.can_list() || self.index.is_some() => {
				let current = self.session.as_ref().map(|s| s.0.to_string());
				let picker = Picker::sessions(current.as_deref())
					.scoped(overlay::Scope::Here)
					.in_folder(&self.launch.cwd);
				let picker = self.deletable(picker);
				self.overlays.open(Box::new(picker));
				self.scope = overlay::Scope::Here;
				self.fetch_sessions(None);
			},
			"new" => {
				if self.turn.is_some() {
					self.cancel_turn(ui);
				}
				self.new_session();
			},
			"sessions" => {
				self
					.transcript
					.notice(Tone::Info, format!("{} can't list sessions", self.name()));
			},
			"fork" => self.fork(None),
			"log" => {
				let (messages, log_view) = match (&self.client, &self.last_run) {
					(Some(client), _) => {
						let (messages, after) = client.traffic_since(0);
						(messages, Some(LogView { after, _watch: client.watch_traffic() }))
					},
					(None, Some(last)) => (last.traffic.clone(), None),
					(None, None) => (Vec::new(), None),
				};
				self.log_view = log_view;
				let sheet = Traffic::new(self.name(), messages);
				self.overlays.open(Box::new(sheet));
			},
			"copy" => match self.transcript.last_assistant_text() {
				Some(text) => {
					let bytes = osc::copy(&text);
					ui.raw(&bytes);
					self
						.transcript
						.notice(Tone::Success, "Copied the last answer");
				},
				None => {
					self.transcript.notice(Tone::Info, "Nothing to copy yet");
				},
			},
			"agents" => self.open_roster(),
			"logout" if self.can_logout() => {
				let note = (self.launch.agent.id == CLAUDE)
					.then(|| "This also signs you out of the claude command line.".to_owned());
				let sheet = SignOut::new(self.name(), note);
				self.overlays.open(Box::new(sheet));
			},
			"logout" => {
				self
					.transcript
					.notice(Tone::Info, format!("{} can't sign out", self.name()));
			},
			"help" => {
				let theirs = self.agent_commands();
				self
					.overlays
					.open(Box::new(Help::new(self.local_commands(), self.name(), theirs)));
			},
			"quit" | "exit" => self.exit = Some(Exit::Quit(0)),
			_ => return false,
		}
		true
	}

	/// The local commands this agent supports.
	fn local_commands(&self) -> Vec<(String, String)> {
		let list = self.can_list() || self.index.is_some();
		let fork = self.can_fork() && self.launch.fork.is_some();
		let logout = self.can_logout();
		COMMANDS
			.iter()
			.filter(|(name, _)| match *name {
				"sessions" => list,
				"fork" => fork,
				"logout" => logout,
				_ => true,
			})
			.map(|(n, d)| ((*n).to_owned(), (*d).to_owned()))
			.collect()
	}

	/// The agent's commands a typed `/name` reaches: those named like one of
	/// the chat's own run the chat's.
	fn agent_commands(&self) -> Vec<(String, String)> {
		self
			.transcript
			.session
			.commands
			.iter()
			.filter(|c| !COMMANDS.iter().any(|(name, _)| *name == c.name))
			.map(|c| (c.name.clone(), c.description.clone()))
			.collect()
	}

	/// Local and agent commands, for completion.
	fn all_commands(&self) -> Vec<(String, String)> {
		let mut commands = self.local_commands();
		commands.extend(self.agent_commands());
		commands
	}

	/// Feeds the open log viewer the messages recorded since it was last
	/// fed; lets go of the traffic once it is closed.
	fn refresh_log(&mut self) {
		let (Some(view), Some(client)) = (&mut self.log_view, &self.client) else {
			return;
		};
		if !self.overlays.contains(Traffic::KEY) {
			self.log_view = None;
			return;
		}
		let (new, last) = client.traffic_since(view.after);
		view.after = last;
		if !new.is_empty() {
			self.overlays.feed(Traffic::KEY, Feed::TrafficAppend(new));
			// Host-served requests wake the loop without an event.
			self.dirty = true;
		}
	}

	/// Writes the traffic, the agent's stderr tail and what `initialize`
	/// said to `<state dir>/logs/<agent>-<UTC time>.jsonl`, then says where.
	fn export_log(&mut self) {
		let (messages, stderr) = match (&self.client, &self.last_run) {
			(Some(client), _) => (client.traffic_since(0).0, client.stderr_tail()),
			(None, Some(last)) => (last.traffic.clone(), last.stderr.clone()),
			(None, None) => (Vec::new(), Vec::new()),
		};
		let text = log_text(&messages, &stderr, self.init.as_ref());
		let path = self
			.launch
			.state_dir
			.join("logs")
			.join(log_name(&self.launch.agent.id, Timestamp::now()));
		match write_log(&path, &text) {
			Ok(()) => {
				let text = format!("Saved the log to {}", path.display());
				match stencil_platform::path::file_url(&path) {
					Some(url) => self.transcript.notice_link(Tone::Success, text, url),
					None => self.transcript.notice(Tone::Success, text),
				};
			},
			Err(err) => {
				tracing::warn!(%err, path = %path.display(), "exporting the ACP log failed");
				self
					.transcript
					.notice(Tone::Error, format!("Couldn't save the log to {}: {err}", path.display()));
			},
		}
	}

	/// The subagent roster.
	fn open_roster(&mut self) {
		let roster = Roster::new(self.transcript.subagents());
		self.overlays.open(Box::new(roster));
	}

	/// Unfolds subagent `id`'s card, its contents and every card it sits in,
	/// then scrolls it to the top.
	fn reveal(&mut self, ui: &mut Ui, id: &str) {
		for key in self.transcript.reveal_folds(id) {
			self.transcript.toggle(&key, false);
		}
		// The card shows unfolded before it is scrolled to.
		self.render(ui);
		let Some(node) = view::transcript::tool_node(&self.transcript, id) else {
			return;
		};
		if let Err(err) = ui.tern.reveal(ui.sf, &node, wire::RevealAt::Start) {
			tracing::warn!(%err, "revealing a subagent failed");
		}
	}

	/// The model picker (the `category: model` option's values), else the
	/// legacy `models` state's.
	fn open_model(&mut self) {
		let option =
			select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Model);
		let picker = match option {
			Some((option, _)) => Picker::values(option),
			None => self.legacy.as_ref().map(Picker::legacy_models),
		};
		match picker {
			Some(picker) => self.overlays.open(Box::new(picker)),
			None => {
				self
					.transcript
					.notice(Tone::Info, format!("{} offers no model choice", self.name()));
			},
		}
	}

	/// The mode picker: the session modes, else the mode option's values.
	fn open_mode(&mut self) {
		if let Some(modes) = self.modes.as_ref().filter(|m| m.available_modes.len() > 1) {
			let mut modes = modes.clone();
			if let Some(current) = &self.transcript.session.mode {
				modes.current_mode_id = acp::SessionModeId::new(current.as_str());
			}
			return self.overlays.open(Box::new(Picker::modes(&modes)));
		}
		match select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Mode)
			.and_then(|(option, _)| Picker::values(option))
		{
			Some(picker) => self.overlays.open(Box::new(picker)),
			None => {
				self
					.transcript
					.notice(Tone::Info, format!("{} has no modes", self.name()));
			},
		}
	}

	/// Shift+Tab: the next session mode, else the mode option's next value.
	fn cycle_mode(&mut self) {
		if let Some(modes) = self.modes.as_ref().filter(|m| m.available_modes.len() > 1) {
			let current = self.transcript.session.mode.as_deref();
			let at = modes
				.available_modes
				.iter()
				.position(|m| Some(&*m.id.0) == current);
			let next = at.map_or(0, |i| (i + 1) % modes.available_modes.len());
			let id = modes.available_modes[next].id.clone();
			return self.set_mode(id);
		}
		self.cycle_option(&acp::SessionConfigOptionCategory::Mode);
	}

	/// The thought level chip: its option's next value.
	fn cycle_effort(&mut self) {
		self.cycle_option(&acp::SessionConfigOptionCategory::ThoughtLevel);
	}

	/// Steps the select option of `category` to its next value.
	fn cycle_option(&mut self, category: &acp::SessionConfigOptionCategory) {
		let next =
			select_of(&self.transcript.session.config, category).and_then(|(option, select)| {
				let values = choices(select);
				let at = values
					.iter()
					.position(|v| v.value == select.current_value)?;
				let next = values.get((at + 1) % values.len())?;
				Some((option.id.clone(), next.value.clone()))
			});
		if let Some((id, value)) = next {
			self.set_config(id, acp::SessionConfigOptionValue::value_id(value));
		}
	}

	// ── View ───────────────────────────────────────────────────────────

	/// Renders the whole view (only while the surface is open) and moves
	/// the caret to the field that should hold it.
	fn render(&mut self, ui: &mut Ui) {
		self.dirty = false;
		if !ui.tern.is_open(ui.sf) {
			return;
		}
		let modal = self.overlays.modal();
		if modal {
			self.completion.dismiss();
		} else {
			let commands = self.all_commands();
			self.completion.update(
				&self.composer,
				&commands,
				&self.transcript.session.commands,
				&mut self.files,
				&self.launch.cwd,
			);
		}
		let now = now_ms();
		let client = self.client.as_ref();
		let terminal = |id: &str| {
			client
				.and_then(|c| c.terminal(id))
				.map(|t| (t.output.to_owned(), t.exit, t.running))
		};
		let version = if self.version.is_empty() {
			self.launch.agent.version.clone().unwrap_or_default()
		} else {
			self.version.clone()
		};
		let fork = self.can_fork() && self.launch.fork.is_some();
		let main = self.main.nodes(&self.transcript, &Context {
			cwd: &self.launch.cwd,
			now,
			terminal: &terminal,
			name: &self.launch.agent.name,
			version: &version,
			logo: self.logo.as_ref().map(|(_, id)| id.as_str()),
			fork,
		});
		let config = &self.transcript.session.config;
		let model = match select_of(config, &acp::SessionConfigOptionCategory::Model) {
			Some((_, s)) => current_name(s),
			None => self.legacy.as_ref().map(legacy_current),
		}
		.unwrap_or(&self.launch.agent.name);
		let effort = select_of(config, &acp::SessionConfigOptionCategory::ThoughtLevel)
			.and_then(|(_, s)| current_name(s));
		let mode = match self.modes.as_ref().filter(|m| m.available_modes.len() > 1) {
			Some(modes) => {
				let current = self.transcript.session.mode.as_deref();
				modes
					.available_modes
					.iter()
					.find(|m| Some(&*m.id.0) == current)
					.map(|m| m.name.as_str())
			},
			None => select_of(config, &acp::SessionConfigOptionCategory::Mode)
				.filter(|(_, s)| choices(s).len() > 1)
				.and_then(|(_, s)| current_name(s)),
		};
		let label = self.transcript.working().unwrap_or(match &self.turn {
			Some(turn) if turn.stopping => "Stopping…",
			_ => "Working",
		});
		let age = self.turn.as_mut().map(|turn| {
			*turn
				.age
				.get_or_insert_with(|| i64::try_from(turn.started.elapsed().as_millis()).unwrap_or(0))
		});
		let usage = self.transcript.session.usage.as_ref();
		let readonly = self.client.is_none() || self.signed_out || self.install.is_some();
		let placeholder = format!("Ask {} — / commands · @ files", self.launch.agent.name);
		let ghost = if modal {
			String::new()
		} else {
			self.completion.ghost(&self.composer)
		};
		let dock = dock::nodes(&dock::Dock {
			composer: &self.composer,
			placeholder: &placeholder,
			sendable: self.session.is_some() && !readonly,
			readonly,
			busy: age.map(|age| dock::Busy { label, age }),
			queued: &self.queue,
			steering: self.steering.as_ref().map(|s| s.prompt.text.as_str()),
			account: self.account.as_ref(),
			limit: self.transcript.session.rate_limit.as_ref(),
			agents: self.transcript.running_subagents(),
			model,
			effort,
			mode,
			branch: self.branch.as_deref(),
			context: usage.map(|u| (u.used, u.size)),
			cost: usage.and_then(|u| u.cost.as_ref()),
			ghost: &ghost,
		});
		let mut layer = self.overlays.nodes();
		if !modal && let Some(node) = self.completion.node(INPUT_ID) {
			layer.push(node);
		}
		let view = View::new().main(main).dock(dock).layer(layer);
		if let Err(err) = ui.tern.render(ui.sf, view) {
			tracing::warn!(%err, "rendering the chat failed");
			return;
		}
		let focus = self.overlays.focus(INPUT_ID);
		if focus != ui.focus {
			if let Err(err) = ui.tern.focus(ui.sf, focus.as_deref()) {
				tracing::warn!(%err, "moving the caret failed");
			}
			ui.focus = focus;
		}
	}

	// ── Quit ───────────────────────────────────────────────────────────

	/// Leaves: the progress ring, the program status and paste reports off,
	/// TSP closed, then the agent stopped.
	fn quit(mut self, mut ui: Ui, exit: Exit) -> Exit {
		ui.raw(osc::IDLE);
		self.clear_status(&mut ui);
		let off = self.paste.stop();
		ui.raw(&off);
		if let Err(err) = ui.tern.close() {
			tracing::warn!(%err, "closing TSP failed");
		}
		self.stop_agent();
		exit
	}

	/// Stops the agent: `session/close` for the open session when supported
	/// (its answer awaited up to [`CLOSE_WAIT`]), then its stdin closes and it
	/// is reaped (killed if it lingers), so it never outlives the chat.
	fn stop_agent(&mut self) {
		let Some(mut client) = self.client.take() else {
			return;
		};
		if self.can_close()
			&& let Some(session) = &self.session
		{
			let id = client.request(
				acp::AGENT_METHOD_NAMES.session_close,
				&acp::CloseSessionRequest::new(session.clone()),
			);
			let deadline = Instant::now() + CLOSE_WAIT;
			'wait: while Instant::now() < deadline {
				for event in client.poll() {
					match event {
						Event::Answer { id: answered, .. } if answered == id => break 'wait,
						Event::Closed { .. } => break 'wait,
						_ => {},
					}
				}
				thread::sleep(Duration::from_millis(10));
			}
		}
		client.shutdown();
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn spawns_on_the_open_or_opening_session_are_root_others_nest() {
		let (open, child) = (acp::SessionId::new("sess-P"), acp::SessionId::new("a7f3c2"));
		assert_eq!(owner(&open, Some(&open), None), None);
		assert_eq!(owner(&child, Some(&open), None), Some("a7f3c2"));
		// A load replays the opening session's spawns before it is adopted.
		assert_eq!(owner(&open, None, Some(&open)), None);
		assert_eq!(owner(&child, Some(&child), Some(&open)), None);
		assert_eq!(owner(&child, None, Some(&open)), Some("a7f3c2"));
		// A session being created has no id yet: its spawns are root.
		assert_eq!(owner(&child, None, None), None);
	}

	#[test]
	fn only_injected_and_started_turns_keep_a_steer_out_of_the_queue() {
		let outcome = |result: Value| SteerOutcome::parse(&result);
		assert!(taken(outcome(json!({"outcome": "injected"}))));
		assert!(taken(outcome(json!({"outcome": "startedNewTurn"}))));
		assert!(!taken(outcome(json!({"outcome": "promptRequired", "reason": "noRunningTurn"}))));
		assert!(!taken(outcome(json!({"outcome": "failed"}))));
		assert!(!taken(outcome(json!({}))));
		assert!(!taken(None));
	}

	/// A gate with a session, an idle agent that takes steers.
	const IDLE: Gate =
		Gate { session: true, turn: false, stopping: false, steering: false, steers: true };

	#[test]
	fn an_unanswered_steer_holds_every_submission_and_the_queue() {
		let running = Gate { turn: true, ..IDLE };
		assert_eq!(running.lane(), Lane::Steer);
		// A second steer, or a prompt after the turn ended, would overtake
		// the first if it were refused.
		assert_eq!(Gate { steering: true, ..running }.lane(), Lane::Queue);
		assert_eq!(Gate { steering: true, ..IDLE }.lane(), Lane::Queue);
		assert!(!Gate { steering: true, ..IDLE }.drains());
		assert!(IDLE.drains());
		assert_eq!(IDLE.lane(), Lane::Prompt);
	}

	#[test]
	fn a_stopping_turn_or_an_agent_without_steering_queues() {
		let running = Gate { turn: true, ..IDLE };
		assert_eq!(Gate { stopping: true, ..running }.lane(), Lane::Queue);
		assert_eq!(Gate { steers: false, ..running }.lane(), Lane::Queue);
		assert!(!running.drains());
		assert_eq!(Gate { session: false, ..IDLE }.lane(), Lane::Queue);
		assert!(!Gate { session: false, ..IDLE }.drains());
	}

	/// A queued prompt `text` without images.
	fn queued(text: &str) -> Queued {
		Queued { text: text.to_owned(), attachments: Vec::new() }
	}

	/// The queue's texts, in order.
	fn texts(queue: &[Queued]) -> Vec<&str> {
		queue.iter().map(|q| q.text.as_str()).collect()
	}

	#[test]
	fn a_refused_steer_requeues_between_earlier_and_later_submissions() {
		// X was queued before steer A; B and C while A was out.
		let mut queue = vec![queued("X"), queued("B"), queued("C")];
		Steer { prompt: queued("A"), images: 0, before: 1 }.requeue(&mut queue);
		assert_eq!(texts(&queue), ["X", "A", "B", "C"]);
		// Nothing queued before it: it goes first.
		let mut queue = vec![queued("B")];
		Steer { prompt: queued("A"), images: 0, before: 0 }.requeue(&mut queue);
		assert_eq!(texts(&queue), ["A", "B"]);
		// Earlier prompts pulled back out: it never lands past the end.
		let mut queue = Vec::new();
		Steer { prompt: queued("A"), images: 0, before: 2 }.requeue(&mut queue);
		assert_eq!(texts(&queue), ["A"]);
	}

	#[test]
	fn a_withdrawn_or_cancelled_url_sheet_past_continue_gets_nothing_more() {
		let answered = Sheet::Link { elicitation: "e1".to_owned(), answered: true };
		assert!(!answered.owed());
		assert_eq!(answered.cancelled(), None);
		let open = Sheet::Link { elicitation: "e1".to_owned(), answered: false };
		assert!(open.owed());
		assert_eq!(open.cancelled(), Some(json!({"action": "cancel"})));
		assert_eq!(Sheet::Ask.cancelled(), Some(json!({"action": "cancel"})));
	}

	#[test]
	fn cancelled_sheets_answer_in_their_requests_shape() {
		assert_eq!(Sheet::Permission.cancelled(), Some(json!({"outcome": {"outcome": "cancelled"}})));
		assert_eq!(Sheet::CursorAsk.cancelled(), Some(cursor::AskOutcome::Cancelled.to_result()));
		let plan = Sheet::Plan { tool_call: "t1".to_owned() };
		assert_eq!(plan.cancelled(), Some(cursor::PlanOutcome::Cancelled.to_result()));
		assert_eq!(withdrawn_error().code, -32800);
	}

	#[test]
	fn esc_ends_its_sessions_requests_and_its_prompts_only() {
		let session =
			Scope::of(&acp::ElicitationSessionScope::new(acp::SessionId::new("sess-A")).into());
		assert_eq!(session, Scope::Session("sess-A".to_owned()));
		let request = Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Number(7)).into());
		assert_eq!(request, Scope::Request(7));
		let named =
			Scope::of(&acp::ElicitationRequestScope::new(acp::RequestId::Str("x".into())).into());
		assert_eq!(named, Scope::Unscoped);

		let esc = Cancel { session: Some("sess-A"), requests: &[7] };
		assert!(session.ends(&esc));
		assert!(request.ends(&esc));
		assert!(Scope::Turn.ends(&esc));
		assert!(!Scope::Unscoped.ends(&esc));
		let other = Cancel { session: Some("sess-B"), requests: &[8] };
		assert!(!session.ends(&other));
		assert!(!request.ends(&other));
		// Withdrawing a request of ours ends only what it scopes, not the turn.
		let withdrawn = Cancel { session: None, requests: &[7] };
		assert!(request.ends(&withdrawn));
		assert!(!session.ends(&withdrawn));
		assert!(!Scope::Turn.ends(&withdrawn));
	}

	#[test]
	fn mcp_servers_go_by_the_agents_transports() {
		let servers = vec![
			acp::McpServer::Stdio(acp::McpServerStdio::new("files", "/usr/bin/mcp-files")),
			acp::McpServer::Http(acp::McpServerHttp::new("docs", "https://mcp.example/docs")),
			acp::McpServer::Sse(acp::McpServerSse::new("events", "https://mcp.example/sse")),
		];
		// Goose and Kimi: HTTP only.
		let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new().http(true));
		assert_eq!(kept, servers[..2]);
		assert_eq!(skipped, ["events"]);
		// Vibe: none, stdio still goes.
		let (kept, skipped) = mcp_for(&servers, &acp::McpCapabilities::new());
		assert_eq!(kept, servers[..1]);
		assert_eq!(skipped, ["docs", "events"]);
		let both = acp::McpCapabilities::new().http(true).sse(true);
		let (kept, skipped) = mcp_for(&servers, &both);
		assert_eq!(kept, servers);
		assert!(skipped.is_empty());
	}

	#[test]
	fn only_existing_absolute_directories_are_added() {
		let tmp = std::env::temp_dir();
		let missing = tmp.join("tern-acp-no-such-dir-4f1c");
		let relative = PathBuf::from("relative/dir");
		let dirs = vec![tmp.clone(), relative.clone(), missing.clone()];
		let (kept, skipped) = usable_dirs(&dirs);
		assert_eq!(kept, [tmp]);
		assert_eq!(skipped, [&relative, &missing]);
	}

	#[test]
	fn auth_errors_and_gooses_missing_provider_open_the_sign_in_sheet() {
		let err =
			|code: i64, message: &str| RpcError { code, message: message.to_owned(), data: None };
		assert_eq!(
			auth_need(&err(-32000, "This client is no longer supported for Gemini Code Assist")),
			AuthNeed::SignIn
		);
		assert_eq!(
			auth_need(&err(
				-32603,
				"Failed to resolve provider: Configuration value not found: GOOSE_PROVIDER"
			)),
			AuthNeed::Configure
		);
		assert_eq!(auth_need(&err(-32603, "Internal error")), AuthNeed::None);
		assert_eq!(auth_need(&err(-32602, "Failed to resolve provider")), AuthNeed::None);
	}

	#[test]
	fn images_past_the_agents_limits_stay_behind() {
		// `bytes` a multiple of 3: unpadded base64.
		let image = |bytes: usize| {
			acp::ContentBlock::Image(acp::ImageContent::new("AAAA".repeat(bytes / 3), "image/png"))
		};
		assert_eq!(decoded_len("AAAA"), 3);
		assert_eq!(decoded_len("AAA="), 2);
		assert_eq!(decoded_len("AA=="), 1);
		let mut blocks = vec![
			acp::ContentBlock::Text(acp::TextContent::new("look")),
			image(9),
			image(99),
			image(21),
			image(30),
		];
		let limits = ext::ImageLimits { max_bytes: Some(50), max_images: Some(2) };
		assert_eq!(limit_images(&mut blocks, &limits), 2);
		let kept: Vec<u64> = blocks
			.iter()
			.filter_map(|b| match b {
				acp::ContentBlock::Image(i) => Some(decoded_len(&i.data)),
				_ => None,
			})
			.collect();
		assert_eq!(kept, [9, 21]);
		assert_eq!(blocks.len(), 3);
		let mut free = vec![image(9_999)];
		assert_eq!(limit_images(&mut free, &ext::ImageLimits::default()), 0);
	}

	#[test]
	fn a_plan_sheets_answer_reads_back_as_its_outcome() {
		for outcome in [
			cursor::PlanOutcome::Accepted,
			cursor::PlanOutcome::Rejected(Some("smaller steps".to_owned())),
			cursor::PlanOutcome::Rejected(None),
			cursor::PlanOutcome::Cancelled,
		] {
			assert_eq!(plan_outcome(&outcome.to_result()), outcome);
		}
		assert_eq!(plan_outcome(&json!({})), cursor::PlanOutcome::Cancelled);
	}

	#[test]
	fn legacy_models_match_by_id_then_name_and_show_by_name() {
		let models = legacy::Models::from_response(&json!({
			"sessionId": "s",
			"models": {
				"currentModelId": "gemini-2.5-pro",
				"availableModels": [
					{"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
					{"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
				]
			}
		}))
		.expect("models state");
		assert_eq!(legacy_current(&models), "Gemini 2.5 Pro");
		assert_eq!(
			legacy_find(&models, "gemini-2.5-flash").map(|m| m.id.as_str()),
			Some("gemini-2.5-flash")
		);
		assert_eq!(
			legacy_find(&models, "gemini 2.5 flash").map(|m| m.id.as_str()),
			Some("gemini-2.5-flash")
		);
		assert!(legacy_find(&models, "gpt-5").is_none());
	}

	#[test]
	fn a_custom_agent_without_a_name_takes_the_advertised_one() {
		let agent = |name: &str, source: Source| stencil_acp::catalog::Agent {
			id: "my-agent".to_owned(),
			name: name.to_owned(),
			cli: None,
			cli_path: None,
			launch: Via::Command {
				program: "my-agent".to_owned(),
				args:    Vec::new(),
				env:     Vec::new(),
			},
			source,
			version: None,
			icon: stencil_acp::catalog::AgentIcon::None,
			installed: None,
			available: true,
			typed: false,
		};
		let info = acp::Implementation::new("fast-agent", "0.3").title("Fast Agent".to_owned());
		assert_eq!(
			advertised_name(&agent("my-agent", Source::Custom), &info).as_deref(),
			Some("Fast Agent")
		);
		assert_eq!(advertised_name(&agent("", Source::Custom), &info).as_deref(), Some("Fast Agent"));
		let untitled = acp::Implementation::new("fast-agent", "0.3");
		assert_eq!(
			advertised_name(&agent("", Source::Custom), &untitled).as_deref(),
			Some("fast-agent")
		);
		assert_eq!(advertised_name(&agent("Mine", Source::Custom), &info), None);
		assert_eq!(advertised_name(&agent("my-agent", Source::BuiltIn), &info), None);
	}

	#[test]
	fn a_refused_steer_keeps_its_own_images() {
		let image = crate::composer::Attachment { data: vec![1, 2], mime: "image/png".to_owned() };
		let prompt = Queued { text: "look".to_owned(), attachments: vec![image.clone()] };
		let mut queue = vec![queued("later")];
		Steer { prompt, images: 1, before: 0 }.requeue(&mut queue);
		assert_eq!(queue[0].attachments, [image]);
		assert!(queue[1].attachments.is_empty());
	}

	#[test]
	fn own_tools_turn_off_fs_and_terminals() {
		let host = params(&client_caps(true));
		assert_eq!(host["fs"], json!({"readTextFile": true, "writeTextFile": true}));
		assert_eq!(host["terminal"], json!(true));
		assert_eq!(host["_meta"], json!({"terminal_output": true, "terminal-auth": true}));
		assert_eq!(host["plan"], json!({}));
		assert_eq!(host["subagents"], json!({}));
		let own = params(&client_caps(false));
		assert_eq!(own["fs"], json!({"readTextFile": false, "writeTextFile": false}));
		assert_eq!(own["terminal"], json!(false));
		assert_eq!(own["_meta"], json!({"terminal-auth": true}));
		assert_eq!(own["plan"], json!({}));
	}

	#[test]
	fn claudes_thinking_follows_max_thinking_tokens() {
		let adaptive = json!({"type": "adaptive", "display": "summarized"});
		assert_eq!(thinking(None), Some(adaptive.clone()));
		assert_eq!(
			thinking(Some("8000")),
			Some(json!({"type": "enabled", "budgetTokens": 8000, "display": "summarized"}))
		);
		assert_eq!(thinking(Some("0")), None);
		assert_eq!(thinking(Some("lots")), Some(adaptive.clone()));
		let meta = thinking_meta(adaptive.clone());
		assert_eq!(
			Value::Object(meta.clone()),
			json!({"claudeCode": {"options": {"thinking": adaptive}}})
		);
		// A fork point rides along with it.
		let fork = ext::fork_meta("msg_1", Some("sha256:ab"), Some(2));
		let both = merge_meta(Some(meta), fork);
		assert!(both.contains_key("claudeCode"));
		assert_eq!(both["jetbrains"]["air"]["fork"]["messageId"], json!("msg_1"));
		assert_eq!(merge_meta(None, acp::Meta::new()), acp::Meta::new());
	}

	#[test]
	fn refusal_auth_methods_merge_by_id_not_name() {
		let method = |id: &str, name: &str| {
			acp::AuthMethod::Agent(acp::AuthMethodAgent::new(id.to_owned(), name.to_owned()))
		};
		let mut methods = vec![method("oauth", "Sign in")];
		merge_methods(&mut methods, vec![
			method("oauth", "Sign in with a browser"),
			method("api-key", "Sign in"),
		]);
		let ids: Vec<&str> = methods.iter().map(|m| &*m.id().0).collect();
		assert_eq!(ids, ["oauth", "api-key"]);
		assert_eq!(methods[0], method("oauth", "Sign in"));
	}

	#[test]
	fn qwen_turn_events_belong_to_their_session() {
		let open = acp::SessionId::new("s1");
		let ours = json!({"sessionId": "s1", "source": "goal"});
		let theirs = json!({"sessionId": "s2", "source": "goal"});
		let unnamed = json!({"source": "goal"});
		assert!(turn_is_ours(&ours, Some(&open)));
		assert!(!turn_is_ours(&theirs, Some(&open)));
		assert!(!turn_is_ours(&ours, None));
		assert!(turn_is_ours(&unnamed, Some(&open)));
	}

	#[test]
	fn turns_settle_the_program_status() {
		let done = settled_of(&End::Response(json!({"stopReason": "end_turn"})));
		assert_eq!(done, (osc::State::Done, None));
		let stopped = settled_of(&End::Response(json!({"stopReason": "cancelled"})));
		assert_eq!(stopped, (osc::State::Idle, None));
		let failed = settled_of(&End::Failed { code: -32603, message: "quota".to_owned() });
		assert_eq!(failed, (osc::State::Error, Some("quota".to_owned())));
		assert_eq!(settled_of(&End::Interrupted), (osc::State::Idle, None));

		// Nothing happened yet: nothing to report.
		assert_eq!(run_status(None, false, None), None);
		assert_eq!(run_status(None, true, None), Some((osc::State::Working, None, None)));
		// A sheet blocks over a running turn; answered, the turn works on.
		let blocked = run_status(Some((osc::Kind::Permission, "npm test")), true, Some(&done));
		assert_eq!(
			blocked,
			Some((osc::State::Blocked, Some(osc::Kind::Permission), Some("npm test")))
		);
		assert_eq!(run_status(None, true, Some(&done)), Some((osc::State::Working, None, None)));
		assert_eq!(run_status(None, false, Some(&done)), Some((osc::State::Done, None, None)));
		assert_eq!(
			run_status(None, false, Some(&failed)),
			Some((osc::State::Error, None, Some("quota")))
		);
	}

	#[test]
	fn sessions_from_elsewhere_open_in_their_own_folder() {
		let here = Path::new("/work/app");
		let launch = vec![PathBuf::from("/work/shared")];
		let theirs = vec![PathBuf::from("/work/lib-extra")];
		assert_eq!(place_of(here, &launch, Some(Path::new("/work/lib")), &theirs), Place {
			cwd:      PathBuf::from("/work/lib"),
			add_dirs: theirs.clone(),
		});
		assert_eq!(place_of(here, &launch, Some(here), &theirs), Place {
			cwd:      here.to_path_buf(),
			add_dirs: vec![PathBuf::from("/work/shared"), PathBuf::from("/work/lib-extra")],
		});
		assert_eq!(place_of(here, &launch, None, &launch), Place {
			cwd:      here.to_path_buf(),
			add_dirs: launch.clone(),
		});
	}

	#[test]
	fn all_folders_lists_without_the_cwd_filter() {
		let here = Path::new("/work/app");
		let mine = params(&list_request(here, overlay::Scope::Here, None));
		assert_eq!(mine, json!({"cwd": "/work/app"}));
		let all = params(&list_request(here, overlay::Scope::All, Some("c2".to_owned())));
		assert_eq!(all, json!({"cursor": "c2"}));
	}

	#[test]
	fn an_exported_log_has_each_message_then_stderr_and_initialize() {
		let at = Timestamp::from_second(1_791_892_800).expect("a timestamp");
		assert_eq!(log_name("claude", at), "claude-20261013-120000.jsonl");
		let message = |direction, json: &str| traffic::Message {
			at,
			direction,
			method: Some("session/new".to_owned()),
			id: Some(json!(1)),
			error: false,
			bytes: json.len(),
			json: json.to_owned(),
		};
		let messages = vec![
			message(traffic::Direction::Out, r#"{"jsonrpc":"2.0","id":1,"method":"session/new"}"#),
			message(traffic::Direction::In, r#"{"jsonrpc":"2.0","id":1,"res … [truncated: 99 bytes]"#),
		];
		let init: acp::InitializeResponse = serde_json::from_value(json!({
			"protocolVersion": 1,
			"agentInfo": {"name": "claude-agent-acp", "version": "1.2.3"},
			"authMethods": [{"id": "claude-login", "name": "Log in"}]
		}))
		.expect("an initialize answer");
		let text = log_text(&messages, &["boom".to_owned()], Some(&init));
		let lines: Vec<Value> = text
			.lines()
			.map(|l| serde_json::from_str(l).expect("a JSON line"))
			.collect();
		assert_eq!(lines.len(), 3);
		assert_eq!(lines[0]["dir"], json!("out"));
		assert_eq!(lines[0]["json"]["method"], json!("session/new"));
		assert_eq!(lines[1]["dir"], json!("in"));
		assert!(lines[1]["json"].is_string(), "a cut message stays text");
		assert_eq!(lines[2]["stderr"], json!(["boom"]));
		assert_eq!(lines[2]["initialize"]["agentInfo"]["version"], json!("1.2.3"));
		assert_eq!(lines[2]["initialize"]["authMethods"], json!(["claude-login"]));
		let empty: Value = serde_json::from_str(&log_text(&[], &[], None)).expect("one JSON line");
		assert_eq!(empty, json!({"stderr": [], "initialize": null}));
	}
}
