//! The controller (← Hermes `app.ts`): one inline Tern surface (role
//! `omp.session`, so Tern's chat styles apply) over one ACP agent. It
//! installs the agent's adapter when needed, spawns the agent, runs
//! `initialize` and opens a session, folds `session/update`s into the
//! transcript, sends keys to the top overlay, the completion list or the
//! composer, and renders the whole view once per batch of input; the SDK
//! diffs it into frame ops.
//!
//! The loop blocks in [`Session::next`]: the agent's threads and the install
//! thread wake it through the session's [`Waker`], and Tern animates spinners
//! and timers itself. Only while a retry counts down, a background command
//! writes to a file, a turn `OpenCode` woke for may be over or the agent may
//! still go on with what a subagent reported does it look by itself, once a
//! second ([`App::tick`]).
//!
//! A closing pane (SIGHUP; SIGTERM too, and the console's close event on
//! Windows) wakes the loop the same way and quits it as the user would
//! ([`stencil_os::hangup`]): `session/close`, then the agent stopped.

use std::{
	collections::{BTreeMap, VecDeque},
	path::PathBuf,
	time::{Duration, Instant},
};

use flume::Receiver;
use serde::Serialize;
use serde_json::Value;
use stencil_acp::{
	Client, RpcError, acp,
	catalog::Source,
	ext::{self, legacy},
	launch, traffic,
};
use stencil_os::hangup;
use stencil_thread::{Later, Wake};
use tern_sdk::{Options, Session, Surface, SurfaceOptions, wire::feature};

use crate::{
	Exit, Launch, Prefs,
	clips::Clips,
	composer::{Composer, Preview},
	files::Files,
	history::History,
	ledger::Ledger,
	model::Entry,
	msg::Msg,
	osc,
	overlay::{self, Stack},
	overlays::{
		auth::{self, Method},
		completion::Completion,
	},
	paste::Paste,
	prompt::Named,
	sessions::Index,
	store,
	transcript::{Limits, Transcript, now_ms},
	view::{self, Hidden, Main, dock::Queued},
};

mod agent;
mod answers;
mod carry;
mod commands;
mod compacts;
mod diagnostics;
mod editor;
mod errand;
mod events;
mod git;
mod goals;
mod guard;
mod input;
mod jobs;
mod leaving;
mod lists;
mod news;
mod notes;
mod panels;
mod plans;
mod precise;
mod prompts;
mod quota;
mod render;
mod requests;
mod rewind;
mod session;
mod shell;
mod side;
mod sign_in;
mod subagents;
mod titles;
mod updates;
mod wake;

use agent::Installing;
use diagnostics::Diagnostics;
use jobs::Jobs;
use leaving::Leaving;
use lists::Lists;
use news::News;
use panels::Panels;
use prompts::Steer;
use requests::{Request, Requests};
use session::Place;

/// The id and label of Tern's synthetic Bypass mode for Antigravity
/// (`auto` mode plus client-side auto-approval of tool permission prompts).
pub const BYPASS_MODE: &str = "bypass";
/// Display name of Tern's synthetic Bypass mode for Antigravity.
pub const BYPASS_LABEL: &str = "Bypass";

/// How a switch that is `on` or off reads beside its command.
fn picker_toggle(on: bool) -> String {
	let key = if on {
		"overlays_picker.on"
	} else {
		"overlays_picker.off"
	};
	stencil_i18n::tr!(key).into_owned()
}
use side::Side;
use updates::Updates;

/// The composer's `editor` node id (dock → the composer's column → the
/// composer → line → input).
const INPUT_ID: &str = "dock.composer.editor.line.input";
/// The dialog over the composer holding a docked question (dock → the
/// composer's column → dialog).
const DIALOG_ID: &str = "dock.composer.dialog";
/// The surface id.
const SURFACE: &str = "acp";
/// How long leaving waits for `session/close`'s answer before the agent
/// is stopped.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// How long a closing Windows console waits for the chat to quit: the
/// close, the agent's grace, and a second to spare.
const QUIT_WAIT: Duration = CLOSE_WAIT
	.saturating_add(stencil_acp::rpc::GRACE)
	.saturating_add(Duration::from_secs(1));
/// How long a hint stays, as omp's do.
const HINT_STAY: Duration = Duration::from_millis(2400);
/// How long one stays that says what to type instead: as long as Tern's
/// notices do.
const ADVICE_STAY: Duration = Duration::from_millis(5200);
/// The agent id whose sign-out and session deletion reach beyond the chat.
const CLAUDE: &str = "claude";
/// The agent id whose turns report the whole session's tokens.
const COPILOT: &str = "copilot";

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
	app.follow_prefs();
	app.begin(&mut ui);
	loop {
		// Inputs that arrived while the last frame rendered are applied
		// together and drawn once: a long transcript makes a render cost more
		// than the gap between keys, and drawing after every key left typing
		// further and further behind.
		// Poll between picture batches. Waking ourselves instead would make
		// `next` return before reading any keys waiting at the terminal.
		let tick = app.tick();
		let timeout = if app.screen.dirty {
			Some(Duration::ZERO)
		} else {
			tick
		};
		if read(&mut app, &mut ui, timeout) {
			while app.leave.exit.is_none()
				&& app.sign_in.login.is_none()
				&& !app.draft.outside
				&& read(&mut app, &mut ui, Some(Duration::ZERO))
			{}
		}
		if tick.is_some() {
			app.ticked();
		}
		if let Some(code) = hangup::exit_code() {
			tracing::info!(code, "hung up; leaving");
			app.sign_in.login = None;
			app.leave.hung_up = true;
			app.leave.exit = Some(Exit::Quit(code));
		}
		app.drain_install();
		app.drain_news();
		app.drain_updates();
		app.drain_lists();
		app.drain_leaving();
		app.drain_diagnostics();
		app.poll(&mut ui);
		app.poll_shell();
		app.poll_git();
		app.take_prefs();
		if let Some(method) = app.sign_in.login.take() {
			let Some(next) = app.sign_in_here(ui, method) else {
				app.stop_agent();
				return Exit::Quit(1);
			};
			ui = next;
		}
		if std::mem::take(&mut app.draft.outside) {
			let Some(next) = app.edit_outside(ui) else {
				app.stop_agent();
				return Exit::Quit(1);
			};
			ui = next;
		}
		if let Some(exit) = app.leave.exit.take() {
			return app.quit(ui, exit);
		}
		if app.screen.dirty {
			app.render(&mut ui);
			app.draw_git(&mut ui);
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
			app.screen.dirty = true;
			true
		},
		Ok(None) => false,
		Err(tern_sdk::Error::InputClosed) => {
			app.leave.hung_up = true;
			app.leave.exit = Some(Exit::Quit(0));
			false
		},
		Err(err) => {
			tracing::warn!(%err, "reading the terminal failed");
			app.leave.hung_up = true;
			app.leave.exit = Some(Exit::Quit(0));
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

	/// Uploads an image of type `mime`; its blob id.
	fn blob(&mut self, bytes: Vec<u8>, mime: &str) -> Option<String> {
		self
			.tern
			.blob(bytes, Some(mime))
			.map_err(|err| tracing::warn!(%err, "an image didn't upload"))
			.ok()
	}

	/// Writes escape sequences outside TSP.
	fn raw(&mut self, bytes: &[u8]) {
		if let Err(err) = self.tern.write_raw(bytes) {
			tracing::warn!(%err, "writing to the terminal failed");
		}
	}
}

/// The chat's state.
struct App {
	/// How the chat was launched.
	launch:       Launch,
	/// The user's home folder, where Antigravity keeps its settings.
	home:         Option<PathBuf>,
	/// The TSP connection's settings and waker.
	tsp:          Tsp,
	/// The agent: its install, its process and what it said about itself.
	agent:        Agent,
	/// Signing in: the ways to, what waits on it and who is signed in.
	sign_in:      SignIn,
	/// The open session, the one opening, and its modes and models.
	session:      SessionState,
	/// Our requests in flight and the agent's requests waiting on the user.
	requests:     Requests,
	/// The running turn, the prompts waiting for it and the steer out.
	prompts:      Prompts,
	/// The program status (OSC 7501).
	status:       Status,
	/// Per-terminal OSC 7577 token captured at launch (`None` when unsupported).
	resume_token: Option<String>,
	/// The transcript.
	transcript:   Transcript,
	/// What came from another machine and the agent hasn't got yet.
	carried:      Option<crate::carry::Waiting>,
	/// Open overlays.
	overlays:     Stack,
	/// The prompt being written and what feeds it.
	draft:        Draft,
	/// What the view keeps between renders.
	screen:       Screen,
	/// What the lists show besides what the agent lists.
	lists:        Lists,
	/// The agent's release notes being read.
	news:         News,
	/// The agent's version and its update.
	updates:      Updates,
	/// The readings the information panels show.
	panels:       Panels,
	/// The side questions out.
	side:         Side,
	/// The questions of the chat's own out, each in a session of its own.
	errands:      errand::Errands,
	/// The session's name, asked of the agent.
	titles:       titles::Titles,
	/// Precise mode: replies looked at for work left undone.
	precise:      precise::Precise,
	/// The interview a guided goal comes of.
	goals:        goals::Goals,
	/// The files the agent edited, followed for what is wrong with them.
	diagnostics:  Diagnostics,
	/// The user's own shell commands.
	shell:        shell::Shell,
	/// The secrets the chat was given by name.
	secrets:      crate::secrets::Secrets,
	/// The pastes held back while their secrets are asked about, the first
	/// first.
	held:         std::collections::VecDeque<guard::Held>,
	/// The session whose model was told what the chat draws and of the
	/// secrets it names, and how often its context was compacted by then:
	/// another one's knows nothing of them, nor may this one's after the
	/// next compaction.
	briefed:      Option<(Option<acp::SessionId>, usize)>,
	/// The user's preferences, and their changes.
	prefs:        Followed,
	/// The output files of background commands.
	jobs:         Jobs,
	/// Leaving the chat.
	leave:        Leave,
}

/// The chat's preferences as they change.
#[derive(Default)]
struct Followed {
	changes: Option<Receiver<Prefs>>,
	/// Keeps the changes coming.
	_watch:  Option<stencil_os::watch::FileWatch>,
}

/// The TSP side the chat keeps across a terminal sign-in's reconnect.
struct Tsp {
	/// The TSP options, for reconnecting after a terminal sign-in.
	options: Options,
	/// Wakes the loop from other threads; replaced when TSP reconnects.
	waker:   Later,
}

/// The agent: its adapter install, the running process and what
/// `initialize` said, and the traffic `/log` shows.
#[derive(Default)]
struct Agent {
	/// The agent, once spawned and until it exits.
	client:   Option<Client>,
	/// `initialize`'s answer.
	init:     Option<acp::InitializeResponse>,
	/// How the agent was launched (terminal sign-ins rerun it).
	spec:     Option<launch::Spec>,
	/// The agent's version, as `initialize` reported it.
	version:  String,
	/// What images the agent takes per prompt.
	images:   ext::ImageLimits,
	/// The connection's quota capability and latest snapshot.
	quota:    Quota,
	/// The install thread's reports.
	install:  Option<Receiver<Installing>>,
	/// The setup card's entry.
	setup:    Option<usize>,
	/// Why the chat can take no prompt until its user does something: the
	/// agent couldn't be installed or started, exited, or opened no session.
	/// `None` while it is on its way or ready. The composer carries it
	/// (`startError`), so Tern need not read the card.
	failure:  Option<String>,
	/// The traffic and stderr tail of the agent that exited, for `/log`.
	last_run: Option<LastRun>,
	/// The running agent's traffic the open log viewer was last fed up to.
	log_view: Option<LogView>,
}

/// The connection's quota capability and the limits from its latest snapshot.
#[derive(Default)]
struct Quota {
	/// Whether `initialize` advertised `agentCapabilities.quota`.
	supported: bool,
	/// The limits from the latest `quota/status` or `quota/status_update`.
	/// While present, they replace the transcript's legacy `_claude/rateLimit`
	/// limits in the dock. They belong to the connection, so replaying or
	/// restoring a session's transcript never changes them.
	limits:    Option<Limits>,
	/// The latest reading whole, for `/usage`, and when it came (ms).
	status:    Option<(ext::QuotaStatus, u64)>,
	/// Why the last reading failed.
	error:     Option<String>,
	/// The plan, when the reading named one.
	plan:      Option<String>,
	/// Bound to the identity at receipt, not at render.
	snapshot:  Option<crate::quota::Snapshot>,
	agy:       crate::agy::quota::Reader,
}

/// Signing in: the ways the agent offers, what a sign-in would send again,
/// and who the agent says is signed in.
#[derive(Default)]
struct SignIn {
	/// The auth methods `initialize` and refusals (`error.data.authMethods`)
	/// listed, one per id.
	methods:    Vec<acp::AuthMethod>,
	/// The ways to sign in, from `methods`.
	auth:       Vec<auth::Entry>,
	/// A request refused for want of a sign-in.
	retry:      Option<Request>,
	/// The turn's own prompt refused for want of a sign-in.
	resend:     Option<Queued>,
	/// A steer was refused for want of a sign-in: queued prompts wait until
	/// signed in, or until a prompt sent later goes through.
	owed:       bool,
	/// That refusal, which the sign-in sheet opens with once the turn
	/// settles.
	offer:      Option<RpcError>,
	/// Signed in while a turn ran: the agent restarts after it.
	restart:    bool,
	/// The user dismissed the sign-in sheet.
	signed_out: bool,
	/// A terminal sign-in to run with the pane.
	login:      Option<Method>,
	/// Who the agent says it is signed in as (`_auth/status_update`).
	account:    Option<ext::AuthStatus>,
}

/// The session: the open one, the one being opened, its modes and legacy
/// models, and how the sessions picker lists the others.
struct SessionState {
	/// The open session.
	id:            Option<acp::SessionId>,
	/// Local Antigravity work belongs to one parent, even during session/load.
	observer:      Option<(acp::SessionId, crate::agy::Observer)>,
	/// The session a load or resume is opening.
	opening:       Option<acp::SessionId>,
	/// The sessions the user gave up while they opened: what the agent still
	/// says of them isn't shown.
	given_up:      std::collections::HashSet<acp::SessionId>,
	/// What the user asked to open as the agent had to restart, for once the
	/// chat's own session is back.
	wanted:        Option<session::Wanted>,
	/// The folder and directories the chat moves to once the session being
	/// loaded opens.
	moving:        Option<(acp::SessionId, Place)>,
	/// The chat a `session/load` set aside, back should the load fail.
	kept:          Option<Transcript>,
	/// Where the session being opened comes from, for a rewind or a branch.
	origin:        Option<rewind::Origin>,
	/// What undoes the last rewind, until the next prompt.
	undo:          Option<rewind::Undo>,
	/// The sessions this one took the place of as its user went back
	/// ([`tern_mentions::STANDING`]), and whether the one opening does.
	was:           (Vec<acp::SessionId>, bool),
	/// When its turns ran and what they used, for when it is opened again.
	ledger:        Ledger,
	/// The title of the session a resume is opening, which replays none.
	resumed_title: Option<String>,
	/// The session title the pane is named after (`Some(None)`: the session
	/// has none, the pane has the agent's name); `None` before it was named.
	#[expect(clippy::option_option, reason = "outer: named; inner: the session has a title")]
	titled:        Option<Option<String>>,
	/// Which sessions the sessions picker lists.
	scope:         overlay::Scope,
	/// Tern's session index, for an agent that loads sessions but can't list
	/// them.
	index:         Option<Index>,
	/// The session's modes (the current one is the transcript's).
	modes:         Option<acp::SessionModeState>,
	/// The user selected Bypass. Approval waits for the agent to confirm
	/// the underlying execution mode.
	bypass:        bool,
	/// The legacy `models` state (Gemini, Qwen, Antigravity; Grok's
	/// `initialize._meta.modelState`), used when no model option exists.
	legacy:        Option<legacy::Models>,
	/// The once-per-chat notices about launch options the agent can't take.
	noticed:       Noticed,
	/// The first session's `--model`/`--mode`/`--prompt` are applied.
	started:       bool,
	/// The session `/delete` leaves, deleted once another opened.
	doomed:        Option<acp::SessionId>,
	/// The sessions this chat may leave empty.
	leaving:       Leaving,
	/// What waits for a session the agent can't open any more, for the new one
	/// opening in its place.
	untold:        Option<crate::carry::Waiting>,
	/// What the user chose in this chat of the options that go with its model
	/// ([`Choice::with`](crate::ledger::Choice::with)), by id.
	chosen:        BTreeMap<String, String>,
	/// Those of a session opened again (id and value), to be set once its
	/// model and level are: which it has may be the model's.
	owed:          Vec<(String, String)>,
	/// The launch's options that the session had not before its model is set.
	launched:      Vec<(String, String)>,
}

/// The user's turns: the running one, the prompts waiting for it and the
/// steer sent into it.
#[derive(Default)]
struct Prompts {
	/// The running turn.
	turn:     Option<Turn>,
	/// Prompts waiting for the turn to end, the session to exist or the
	/// steer to be answered, each with its own images; the follow-ups last
	/// ([`prompts::enqueue`]).
	queue:    Vec<Queued>,
	/// The `_session/steering` sent into the running turn, not answered yet.
	/// One at a time: while it is out everything else queues behind it.
	steering: Option<Steer>,
	/// Claude Code's cycles, for the turns it starts itself.
	claude:   ClaudeCycle,
}

/// What Claude Code said about its cycles
/// ([`stencil_acp::ext::ClaudeMessage`]).
#[derive(Default)]
struct ClaudeCycle {
	/// When a cycle started with no turn running that showed no output yet. Its
	/// first output opens a turn: many cycles end without any.
	begun:      Option<Instant>,
	/// The cycle opened a background turn. Its final cost still belongs to
	/// it if Stop lets the next prompt go before the result arrives.
	background: bool,
	/// Each result can have a trailing idle, even past the next output.
	owed_idles: usize,
	/// How many of them placeholder results owe that came during the
	/// background turn that runs. With no others owed, an idle ends the turn:
	/// no model call followed to do it.
	stand_ins:  usize,
	/// The context was compacted, and its new size not told yet. That is no
	/// output: Claude's adapter compacts an idle session on its own.
	compacted:  bool,
}

/// The program status (OSC 7501): what was last reported and what it
/// falls back to between turns.
#[derive(Default)]
struct Status {
	/// How the last turn settled, for the program status; `None` reports
	/// nothing until something happens.
	settled:  Option<(osc::State, Option<String>)>,
	/// How a finished turn settled that isn't told yet: the agent goes on by
	/// itself with what the subagents [left](Self::left) at work report, and is
	/// done after that.
	held:     Option<(osc::State, Option<String>)>,
	/// The subagents that were at work while no turn ran, until the agent went
	/// on with what they reported or won't any more ([`App::follow_left`]).
	left:     Vec<Left>,
	/// The program status report last written.
	reported: Option<Vec<u8>>,
	/// The reports last written of the subagents and background commands, by
	/// record id.
	children: stencil_hash::HashMap<String, Vec<u8>>,
}

/// A subagent that goes on without the turn that started it.
struct Left {
	/// Its launch call.
	call:  String,
	/// Since when the agent could go on with what it reported: it ended, and no
	/// turn runs.
	since: Option<Instant>,
}

/// The prompt being written: the editor and what feeds it.
struct Draft {
	/// The prompt editor.
	composer:   Composer,
	/// The composer's completion list.
	completion: Completion,
	/// The working directory's files, for `@` completion.
	files:      Files,
	/// The OSC 5522 paste state machine.
	paste:      Paste,
	/// When an Esc armed the draft's clearing (a second Esc clears it).
	escaped:    Option<Instant>,
	/// The composer's revision [`Self::named`] was read from.
	looked:     Option<u64>,
	/// What the draft names: files, folders, agents.
	named:      Named,
	/// The image files it names, with the thumbnails its chips show.
	typed:      Vec<(PathBuf, Preview)>,
	/// The thumbnails of the image files named lately, for prompts that wait
	/// in the queue.
	previews:   VecDeque<(PathBuf, Preview)>,
	/// The draft goes to the user's editor, with the pane, next.
	outside:    bool,
	/// The window sent the draft and it came back: the edit that empties it
	/// there is about to come.
	returned:   bool,
	/// The user composes text in it with an input method: the window's until
	/// that is committed (`compose` events).
	composing:  bool,
}

/// What the view keeps between renders.
struct Screen {
	/// The `main` region's node cache.
	main:      Main,
	/// Launch call and a separate node cache while reading its transcript.
	child:     Option<(String, Main)>,
	/// The rewind page, while it is open.
	walk:      Option<rewind::Walk>,
	/// The Git page, while it is open.
	git:       Option<Box<git::GitPage>>,
	/// The one closed last: it opens again with what was begun on it.
	git_rest:  Option<Box<git::GitPage>>,
	/// What the user does with the subagents.
	subagents: subagents::Subagents,
	/// The welcome logo's bytes and blob id.
	logo:      Option<(Vec<u8>, String)>,
	/// What the user hid from the transcript.
	hidden:    Hidden,
	/// The welcome card's tip.
	tip:       String,
	/// Something changed since the last render.
	dirty:     bool,
	/// The message going away by itself ([`App::hint`]).
	hint:      Option<Hint>,
	/// How many hints were shown: each is a node of its own, so the same
	/// text shows again.
	hints:     u64,
}

/// A message that goes away by itself.
struct Hint {
	/// What it says.
	text:  String,
	/// How long it stays.
	stay:  Duration,
	/// When it was first asked for.
	since: Instant,
}

/// Leaving the chat: the armed Ctrl+C and the decided exit.
#[derive(Default)]
struct Leave {
	/// When a Ctrl+C armed the exit.
	armed:   Option<Instant>,
	/// How to leave, once decided.
	exit:    Option<Exit>,
	/// Left because of SIGHUP/SIGTERM or terminal loss (must not clear OSC
	/// 7577).
	hung_up: bool,
}

/// The running turn, for the working row.
struct Turn {
	/// When it started.
	started:   Instant,
	/// Esc or a prompt that interrupts cancelled the turn.
	stopping:  bool,
	/// A prompt interrupted the turn to go next: it ends without an abort
	/// error.
	preempted: bool,
	/// The agent started it on its own (`_qwencode/start_turn`, or Claude's
	/// [`ClaudeCycle`]): no prompt answer ends it.
	agent:     bool,
	/// The agent started it without saying so ([`wake`]): when it last sent
	/// something.
	woken:     Option<Instant>,
}

/// Which launch-option notices were shown (each once per chat).
#[derive(Clone, Copy, Debug, Default)]
struct Noticed {
	/// MCP servers left out for want of their transport.
	mcp:  bool,
	/// `--add-dir` directories left out.
	dirs: bool,
}

/// The open log viewer's hold on the running agent's traffic.
struct LogView {
	/// The newest message sequence number it was fed.
	after:  u64,
	/// Wakes the chat when a message is recorded, so host-served traffic
	/// shows without an event.
	_watch: traffic::Watch,
}

/// What an agent that exited left for `/log`.
struct LastRun {
	/// Its recorded traffic.
	traffic: Vec<traffic::Message>,
	/// The last lines of its stderr.
	stderr:  Vec<String>,
}

/// The JSON of a request's params.
fn params(value: &impl Serialize) -> Value {
	serde_json::to_value(value).unwrap_or_else(|err| {
		tracing::warn!(%err, "request params didn't serialize");
		Value::Null
	})
}

impl App {
	/// The chat for `launch`, its welcome card on screen.
	fn new(mut launch: Launch, options: Options, ui: &mut Ui) -> Self {
		let mut history = History::open(&launch.state_dir);
		history.set_cwd(launch.cwd.clone());
		let logo = view::welcome::logo_svg(&launch.agent.icon).and_then(|bytes| {
			let id = ui
				.tern
				.blob(bytes.clone(), Some(stencil_filetype::mime::IMAGE_SVG_XML))
				.ok()?;
			Some((bytes, id))
		});
		let mut transcript = Transcript::keeping(Clips::open(&launch.state_dir));
		transcript.push(Entry::Welcome);
		Self {
			tsp: Tsp {
				options,
				waker: {
					let waker = Later::default();
					waker.set(ui.tsp_wake());
					waker
				},
			},
			agent: Agent::default(),
			sign_in: SignIn::default(),
			session: SessionState {
				id:            None,
				observer:      None,
				opening:       None,
				given_up:      std::collections::HashSet::new(),
				wanted:        None,
				moving:        None,
				kept:          None,
				origin:        None,
				undo:          None,
				was:           (Vec::new(), false),
				ledger:        Ledger::new(&launch.state_dir, &launch.agent.id),
				resumed_title: None,
				titled:        None,
				scope:         overlay::Scope::Here,
				index:         None,
				modes:         None,
				bypass:        false,
				legacy:        None,
				noticed:       Noticed::default(),
				started:       false,
				leaving:       Leaving::default(),
				untold:        None,
				chosen:        BTreeMap::new(),
				owed:          Vec::new(),
				launched:      Vec::new(),
				doomed:        None,
			},
			requests: Requests::default(),
			prompts: Prompts::default(),
			status: Status::default(),
			// An elevated daemon takes no reports.
			resume_token: std::env::var(osc::RESUME_TOKEN_ENV)
				.ok()
				.filter(|t| (22..=64).contains(&t.len()) && !stencil_os::user::is_elevated()),
			transcript,
			carried: launch.carried.take(),
			overlays: Stack::default(),
			draft: Draft {
				composer:   Composer::new(history),
				completion: Completion::default(),
				files:      Files::default(),
				paste:      Paste::new(),
				escaped:    None,
				outside:    false,
				returned:   false,
				composing:  false,
				looked:     None,
				named:      Named::default(),
				typed:      Vec::new(),
				previews:   VecDeque::new(),
			},
			screen: Screen {
				main: Main::new(),
				child: None,
				walk: None,
				git: None,
				git_rest: None,
				subagents: subagents::Subagents::default(),
				logo,
				hidden: store::read(&launch.state_dir.join(view::HIDDEN)),
				// Another one each time a chat opens.
				tip: view::welcome::tip(&launch.agent.id, now_ms() / 1000),
				dirty: true,
				hint: None,
				hints: 0,
			},
			lists: Lists::new(&launch.state_dir, &launch.agent.id),
			news: News::new(&launch.tern_version),
			updates: Updates::default(),
			panels: Panels::default(),
			side: Side::default(),
			errands: errand::Errands::default(),
			titles: titles::Titles::default(),
			precise: precise::Precise::open(&launch.state_dir, &launch.agent.id),
			goals: goals::Goals::default(),
			shell: shell::Shell::default(),
			secrets: crate::secrets::Secrets::open(&launch.state_dir, launch.secrets.clone()),
			held: std::collections::VecDeque::new(),
			briefed: None,
			prefs: Followed::default(),
			diagnostics: Diagnostics::new(),
			jobs: Jobs::default(),
			leave: Leave::default(),
			home: std::env::home_dir().filter(|home| home.is_absolute()),
			launch,
		}
	}

	/// The agent's name.
	fn name(&self) -> &str {
		&self.launch.agent.name
	}

	/// Whether the agent is Tern's own Antigravity entry.
	fn agy(&self) -> bool {
		self.launch.agent.id == "agy" && self.launch.agent.source == Source::BuiltIn
	}

	/// Whether the agent is Tern's own Pi entry.
	fn pi(&self) -> bool {
		self.launch.agent.id == "pi" && self.launch.agent.source == Source::BuiltIn
	}

	/// Whether the agent is Antigravity: Tern's own entry, or another that
	/// says so.
	fn antigravity(&self) -> bool {
		let server = self.agent.init.as_ref().and_then(|i| i.agent_info.as_ref());
		self.agy() || server.is_some_and(|info| info.name == ext::ANTIGRAVITY)
	}

	/// Whether the chat answers tool permission requests itself: from its
	/// launch (`opencode --auto`) or Antigravity's synthetic Bypass mode.
	pub(super) fn auto_approve(&self) -> bool {
		self.launch.auto_approve
			|| (self.session.bypass && self.session.id.is_some() && !self.setting_mode())
	}

	/// Whether the chat was launched with `agy --dangerously-skip-permissions`.
	pub(super) fn agy_launched_bypass(&self) -> bool {
		self.antigravity()
			&& self
				.launch
				.forward
				.args
				.iter()
				.any(|arg| arg == "--dangerously-skip-permissions")
	}

	/// The limits the dock shows: the connection's quota snapshot, else the
	/// transcript's legacy `_claude/rateLimit` limits.
	pub(super) fn limits(&self) -> &Limits {
		self
			.agent
			.quota
			.limits
			.as_ref()
			.unwrap_or(&self.transcript.session.limits)
	}

	/// Says `text` in a message that goes away by itself (omp's
	/// `omp.toast.status`), in place of the one still up: for what answers a
	/// key or a command and is worth nothing later. Never part of the
	/// conversation; what the user may need to read again is a
	/// [`Transcript::notice`].
	fn hint(&mut self, text: impl Into<String>) {
		self.hint_for(text, HINT_STAY);
	}

	/// [`App::hint`], up for `stay`.
	fn hint_for(&mut self, text: impl Into<String>, stay: Duration) {
		self.screen.hints += 1;
		self.screen.hint = Some(Hint { text: text.into(), stay, since: Instant::now() });
		self.screen.dirty = true;
	}

	/// Starts following the user's preferences.
	fn follow_prefs(&mut self) {
		self.apply_prefs();
		let Some(follow) = self.launch.follow_prefs.take() else {
			return;
		};
		let (tx, rx) = flume::unbounded();
		let wake = self.wake();
		self.prefs = Followed {
			changes: Some(rx),
			_watch:  follow(Box::new(move |prefs| {
				if tx.send(prefs).is_ok() {
					wake.wake();
				}
			})),
		};
	}

	/// Applies the preferences changed since.
	fn take_prefs(&mut self) {
		let last = self
			.prefs
			.changes
			.as_ref()
			.and_then(|rx| rx.try_iter().last());
		if let Some(prefs) = last.filter(|p| *p != self.launch.prefs) {
			self.launch.prefs = prefs;
			self.apply_prefs();
			self.screen.dirty = true;
		}
	}

	/// Has the composer and the transcript follow the preferences; the status
	/// bar reads them as it draws.
	fn apply_prefs(&mut self) {
		self.draft.composer.set_vim(self.launch.prefs.vim);
		self.transcript.open_tools(!self.launch.prefs.fold_tools);
	}

	/// What wakes the loop from another thread.
	fn wake(&self) -> Wake {
		Wake::Later(self.tsp.waker.clone())
	}
}

#[cfg(test)]
mod tests;
