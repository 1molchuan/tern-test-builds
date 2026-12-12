//! One block of a tab ([`Pane`]): its program or other body, what its
//! shell reported, and the commands it ran.

use super::*;

/// What a pane's shell last reported at its prompt over Tern's `tbr;`
/// bridge.
#[derive(Clone, Debug, Default)]
pub struct Shell {
	ready:   Option<stencil_term::BridgeReady>,
	dialect: Option<stencil_term::ShellDialect>,
}

impl Shell {
	/// Initial state of a pane before the first shell report.
	pub(crate) const EMPTY: Self = Self { ready: None, dialect: None };

	/// Takes a prompt report.
	pub(crate) fn observe(&mut self, ready: stencil_term::BridgeReady) {
		self.dialect = stencil_term::ShellDialect::parse_name(&ready.shell).or(self.dialect);
		self.ready = Some(ready);
	}

	/// The latest prompt report.
	pub(crate) const fn ready(&self) -> Option<&stencil_term::BridgeReady> {
		self.ready.as_ref()
	}

	/// The shell's syntax, zsh until it reports one.
	#[cfg(desktop)]
	pub(crate) fn dialect(&self) -> stencil_term::ShellDialect {
		self.dialect.unwrap_or(stencil_term::ShellDialect::Zsh)
	}

	/// The shell's own directory, falling back to the last pane directory.
	#[cfg(desktop)]
	pub(crate) fn cwd<'a>(&'a self, fallback: &'a Path) -> &'a Path {
		self
			.ready()
			.filter(|r| !r.cwd.is_empty())
			.map_or(fallback, |r| Path::new(&r.cwd))
	}
}

/// A command the shell reported started (OSC 133;C).
#[derive(Clone, Debug)]
pub struct Running {
	/// The command line (empty when the shell sent none).
	pub line:    String,
	/// When it started, on the clock durations are measured on
	/// ([`stencil_time::clock::instant`]).
	pub started: Instant,
}

/// A command the shell reported finished (OSC 133;D).
#[derive(Clone, Debug)]
pub struct Finished {
	/// The command line.
	pub line:   String,
	/// Its exit status.
	pub status: i32,
	/// How long it ran.
	pub took:   Duration,
}

/// A command a pane ran, as its history keeps it ([`Pane::ran`]).
#[derive(Clone, Debug)]
pub struct Ran {
	/// The command line.
	pub line:   String,
	/// Its exit status.
	pub status: i32,
	/// How long it ran.
	pub took:   Duration,
	/// When it finished, on the wall clock ([`stencil_time::clock::now`]).
	pub at:     jiff::Timestamp,
	/// Where its output starts in the pane's scrollback
	/// ([`stencil_term::Screen::command_row`]).
	pub row:    Option<u64>,
}

/// How many finished commands a pane's history keeps ([`Pane::ran`]).
pub const RAN: usize = 9;

/// Something a pane did while nobody was looking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
	/// It rang the bell.
	Bell,
	/// A long command finished with this status.
	Done(i32),
	/// The program exited with this (failing) status.
	Exited(i32),
	/// A program waits on the user: it says it is blocked (OSC 7501), or,
	/// not reporting its status, sent a notification (OSC 9/99/777).
	Waiting,
	/// Its program says it finished a piece of work (OSC 7501 `done`).
	Finished,
	/// Its program says it failed and stopped (OSC 7501 `error`).
	Failed,
}

impl Alert {
	/// Whether it calls a parked pane back for attention (anything but a
	/// bell): its card moves to the deck's calling stack ([`park`]).
	pub const fn is_calling(self) -> bool {
		!matches!(self, Self::Bell)
	}
}

/// What a block shows: its own program, a web page, a file, the machine's
/// processes, a repository, a database, a notebook, a task board, a
/// host's display or the conversation with Carly.
pub enum Body {
	/// A program on a pseudoterminal (a shell or agent block).
	Program,
	/// A browser block's pages as tabs; such a pane runs no program.
	Browser(Tabs),
	/// A file block ([`file`]); such a pane runs no program.
	File(Box<FileBlock>),
	/// A task-manager block ([`procs`]); such a pane runs no program.
	Procs(ProcsBlock),
	/// A git block ([`git`]); such a pane runs no program. Only desktop
	/// windows show its repository; elsewhere it stands as a card.
	Git(git::GitBlock),
	/// A SQLite block ([`sqlite`]); such a pane runs no program.
	Sqlite(Box<SqliteBlock>),
	/// A notebook block ([`notebook`]); such a pane runs no program (its
	/// kernel is each window's).
	Notebook(Box<NotebookBlock>),
	/// A board block ([`board`]); such a pane runs no program (the loaded
	/// board and its document are each window's).
	Board(Box<BoardBlock>),
	/// A canvas block ([`canvas`]); such a pane runs no program (the
	/// editor and its undo history are each window's).
	Canvas(Box<CanvasBlock>),
	/// A screen block ([`screen`]); such a pane runs no program (the
	/// session with its host is each window's).
	Screen(ScreenBlock),
	/// A profile block ([`profiler`]); such a pane runs no program (the
	/// recording and the loaded profile are each window's).
	Profile(Box<ProfileBlock>),
	/// A disassembler block ([`disasm`]); such a pane runs no program (the
	/// backend worker and views are each window's).
	Disasm(Box<DisasmBlock>),
	/// A Carly block ([`carly`]); such a pane runs no program (the
	/// conversation is each window's Carly).
	Carly,
	/// A Workplane ([`workplane`]): a plane its agents lie on as sheets,
	/// the only block of its tab's split; such a pane runs no program.
	Workplane(WorkplaneBlock),
	/// A chooser block ([`chooser`]): what a new tab or split opens while
	/// [`Settings::new_blocks`] asks; such a pane runs no program.
	Chooser,
}

impl Body {
	/// Whether the block runs a program of its own.
	pub const fn is_program(&self) -> bool {
		matches!(self, Self::Program)
	}

	/// The glyph lists of blocks show for it: a terminal, a globe, the
	/// file's type, the activity trace.
	pub fn icon(&self) -> stencil_tern_icons::Icon {
		match self {
			Self::Program => stencil_tern_icons::Icon::Terminal,
			Self::Browser(_) => stencil_tern_icons::Icon::Globe,
			Self::File(block) => block.glyph().icon(),
			Self::Procs(_) => stencil_tern_icons::Icon::Activity,
			Self::Git(_) => stencil_tern_icons::Icon::Branch,
			Self::Sqlite(_) => stencil_tern_icons::Icon::Database,
			Self::Notebook(_) => stencil_tern_icons::Icon::AppPython,
			Self::Board(_) => stencil_tern_icons::Icon::Kanban,
			Self::Canvas(_) => stencil_tern_icons::Icon::Sketch,
			Self::Screen(_) => stencil_tern_icons::Icon::Monitor,
			Self::Profile(_) => stencil_tern_icons::Icon::Flame,
			Self::Disasm(_) => stencil_tern_icons::Icon::Cpu,
			Self::Carly => stencil_tern_icons::Icon::Message,
			Self::Workplane(_) => stencil_tern_icons::Icon::Diagram,
			Self::Chooser => stencil_tern_icons::Icon::Plus,
		}
	}
}

/// One block: a program on a pseudoterminal, a web page (a browser block),
/// a file (a file block), the processes (a task-manager block) or another
/// block kind (git, SQLite, notebook, board): its [`Body`].
pub struct Pane {
	/// Stable id (the view's grid key).
	pub id:                   u64,
	/// The program, `None` before it starts, after it exits or when it
	/// could not start.
	pub term:                 Option<Terminal>,
	/// Where it works ([`WorkDir`]).
	pub dir:                  WorkDir,
	/// The title the program set (OSC 0/2), empty when none. The running
	/// command's first surface clears it: until then it is the shell's.
	pub title:                String,
	/// The running command opened a surface (a program speaking the surface
	/// protocol); a new command resets it.
	pub surfaced:             bool,
	/// The commands its shell reported ([`PaneCommands`]).
	pub commands:             PaneCommands,
	/// The program exited with this status (the pane stays to show it).
	pub exited:               Option<i32>,
	/// Why the program could not start.
	pub error:                Option<String>,
	/// What its program signalled ([`PaneSignals`]).
	pub signals:              PaneSignals,
	/// Its agent and the prompt handed to it ([`AgentTurn`]).
	pub agent:                AgentTurn,
	/// The exited program's screen, its surfaces closed (kept to draw the
	/// transcript it left without its live parts).
	pub ended:                Option<Terminal>,
	/// What it shows.
	pub body:                 Body,
	/// The note attached to it (`note:<id>`, [`Session::pane_note`]):
	/// the structure names it, so it outlives every block showing it.
	pub note:                 Option<String>,
	/// The plugin block it runs in place of a program ([`Body::Program`]
	/// still: its host runs the block like a program).
	pub plugin:               Option<PluginPane>,
	/// What the tmux client running in it shows, as its daemon reports
	/// ([`tmux`]); `None` while none runs there.
	pub tmux:                 Option<tmux::Tmux>,
	/// Active shell-bridge state when the pane's shell speaks Tern's `tbr;`
	/// protocol.
	pub bridge:               Shell,
	/// Prompt segment values computed by `stencil_prompt::Engine` for this pane.
	pub prompt_values:        Option<Arc<stencil_prompt::Values>>,
	/// Its program exiting with status 0 ends its whole session (`tern new
	/// … --end-on-success`); the structure keeps it.
	pub end_on_success:       bool,
	/// Whether `title` only names `cwd` ([`echoes_dir`]) as last worked out,
	/// with what it was worked out from: it reads the home directory and
	/// this machine's name, which a frame asking every pane's label must
	/// not do again while title and directory hold.
	pub(super) echo:          RefCell<Option<Echo>>,
	/// The formatted directory and its inputs, shared by every view of the pane.
	pub(super) place:         RefCell<Option<super::place::Cached>>,
	/// The last streamed frame classified by [`Session::poll`], not the
	/// current screen. An attach, a direct replay or the background parser
	/// can change that between polls: use [`Terminal::with_screen_summary`].
	pub(super) surface_facts: Option<SurfaceFacts>,
	/// This window sent the shell a Return its editor has not accepted a
	/// line for yet: for how many more prompt reports
	/// ([`Session::submitting`]; its accepted line is this window's then).
	pub(super) submit:        u8,
}

/// Where a pane works: its directory, the host that reported it, and
/// whether its shell did.
pub struct WorkDir {
	/// The working directory: where it started, then what the shell reports
	/// (OSC 7), or, with no shell reporting it (an agent), where its daemon
	/// sees its program work.
	pub path:     PathBuf,
	/// The host that reported `cwd` when it isn't this machine (`ssh` in the
	/// pane, or a remote host's shell): `cwd` names a directory there.
	pub host:     Option<String>,
	/// The shell reported its directory (OSC 7) at least once; otherwise
	/// `cwd` is where it started or where its program moved.
	pub reported: bool,
}

/// The commands a pane's shell reported: the one running, the ones that
/// finished, and the chat session handle they carried.
pub struct PaneCommands {
	/// Monotonic identity of the latest shell-reported command start.
	pub generation:     u64,
	/// Identity of the command in `last`, never inferred from its text.
	pub finished:       Option<u64>,
	/// The command running now.
	pub running:        Option<Running>,
	/// The last command that finished.
	pub last:           Option<Finished>,
	/// The commands that finished, newest first ([`Self::last`] the first),
	/// at most [`RAN`]: the Last command widget's card lists them.
	pub ran:            VecDeque<Ran>,
	/// When the running command started, on the wall clock, and where its
	/// output starts in the scrollback ([`stencil_term::Screen::command_row`]).
	pub run_mark:       Option<(jiff::Timestamp, Option<u64>)>,
	/// The running command reported its status or progress at least once,
	/// so what it says, not its lifetime, says whether it works
	/// ([`Pane::busy`]).
	pub reports:        bool,
	/// Chat session handle tracked from OSC 1337 user variables across OSC 133
	/// command boundaries (`shell_events`).
	pub(super) handles: shell_events::HandleTracker,
}

/// A pane's agent: what an agent block runs and the prompt handed to it.
pub struct AgentTurn {
	/// What an agent block runs through the login shell; `None` for a
	/// shell block.
	pub command:            Option<String>,
	/// An agent prompt queued or submitted before its program said it took
	/// it up (working or blocked).
	pub pending:            bool,
	/// A window-owned agent prompt, handed to its program once input is ready.
	pub prompt:             Option<String>,
	/// Why a queued prompt cannot be delivered; reported by agent list/wait.
	pub error:              Option<String>,
	/// Carly prompted the agent's turn, queued or under way. A user prompt or
	/// the program leaving work clears it ([`Pane::carly_working`]).
	pub carly_turn:         bool,
	/// A chat agent started in it ([`Pane::starting_chat`]) and its composer
	/// has not taken a submission since: a Return typed meanwhile waits
	/// (`view::composer::holds`).
	pub launching:          bool,
	/// The omp session file its daemon listed it with (`omp_session_file`)
	/// as the window attached, or again after its link came back, or that
	/// the window it moved from knew: what an omp that reported its session
	/// before this window saw its output runs (`Pane::omp_session`).
	pub listed_omp_session: Option<String>,
}

/// What a pane's program signalled: alerts, bells, finished turns and
/// progress.
pub struct PaneSignals {
	/// The newest unseen [`Alert`] (the inbox keeps the rest).
	pub alert:    Option<Alert>,
	/// Bells rung so far (the view flashes when it grows).
	pub bells:    u32,
	/// Pieces of work its program said it finished so far (OSC 7501
	/// `done`; the view closes the edge ring when it grows).
	pub turns:    u32,
	/// When its program's status ([`Pane::state`]) last changed
	/// ([`stencil_time::clock::now`]: pinned in headless runs); `None` before
	/// it said any or once it cleared it. The Agents widget's card tells how
	/// long each agent has been working or waiting.
	pub since:    Option<jiff::Timestamp>,
	/// Progress the program reported (OSC 9;4): state and percent.
	pub progress: Option<(ProgressState, u8)>,
}

/// What views other than a pane's surface views read of its program's
/// surfaces: the live surface, its title (the pane's label), the program's
/// name, whether it listens and whether it speaks omp. A surface frame
/// changing none of them changes only the pane's screen ([`Session::poll`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SurfaceFacts {
	/// Surface handles belong to this terminal, even across a pane reconnect.
	pub(super) screen:    u64,
	/// The live surface.
	pub(super) live:      Option<stencil_term::SurfaceId>,
	/// Its title.
	pub(super) title:     Option<String>,
	/// The program's name.
	pub(super) app:       Option<String>,
	/// The program listens.
	pub(super) listening: bool,
	/// The live surface speaks omp.
	pub(super) omp:       bool,
}

impl SurfaceFacts {
	/// What `term`'s surfaces show now.
	pub(super) fn of(term: &Terminal) -> Self {
		let surfaces = term.screen().surfaces();
		let live = surfaces.live();
		Self {
			screen:    term.screen_id(),
			live:      live.map(stencil_term::Surface::key),
			title:     live
				.and_then(stencil_term::Surface::title)
				.map(str::to_owned),
			app:       surfaces.app().map(str::to_owned),
			listening: surfaces.listening(),
			omp:       live.is_some_and(stencil_term::Surface::speaks_omp),
		}
	}

	/// Whether `term` still shows these, without allocating.
	pub(super) fn holds(&self, term: &Terminal) -> bool {
		let surfaces = term.screen().surfaces();
		let live = surfaces.live();
		self.screen == term.screen_id()
			&& self.live == live.map(stencil_term::Surface::key)
			&& self.title.as_deref() == live.and_then(stencil_term::Surface::title)
			&& self.app.as_deref() == surfaces.app()
			&& self.listening == surfaces.listening()
			&& self.omp == live.is_some_and(stencil_term::Surface::speaks_omp)
	}
}

/// A chat agent's `hello` name. Protocol names are usually lowercase:
/// don't allocate a normalized name on every window observation.
fn chat_hello(name: &str) -> bool {
	let lower;
	let name = if name
		.bytes()
		.any(|b| b.is_ascii_uppercase() || !b.is_ascii())
	{
		lower = name.to_lowercase();
		&lower
	} else {
		name
	};
	program::Program::named(name).is_chat_agent()
}

/// A [`Pane::program_title`] verdict on whether a title only names the
/// pane's directory, and the fields it read.
pub(super) struct Echo {
	/// The title.
	pub(super) title:    String,
	/// The directory.
	pub(super) cwd:      PathBuf,
	/// The host that reported the directory.
	pub(super) cwd_host: Option<String>,
	/// The title only names the directory.
	pub(super) echoes:   bool,
}

impl Session {
	/// Notes `bytes` this window sends pane `id`'s program
	/// ([`Pane::submitting`]).
	pub fn submitting(&mut self, id: u64, bytes: &[u8]) {
		let settings = &self.settings;
		for pane in self.panes.iter_mut().filter(|p| p.id == id) {
			pane.submitting(bytes, settings);
		}
	}
}

impl Pane {
	/// A block about to start in `cwd`, running `command` (`None`: the
	/// shell).
	pub(super) const fn new(id: u64, cwd: PathBuf, command: Option<String>) -> Self {
		Self {
			id,
			agent: AgentTurn {
				command,
				pending: false,
				prompt: None,
				error: None,
				carly_turn: false,
				launching: false,
				listed_omp_session: None,
			},
			commands: PaneCommands {
				handles:    shell_events::HandleTracker::new(),
				running:    None,
				generation: 0,
				finished:   None,
				last:       None,
				ran:        VecDeque::new(),
				run_mark:   None,
				reports:    false,
			},
			term: None,
			dir: WorkDir { path: cwd, host: None, reported: false },
			title: String::new(),
			surfaced: false,
			exited: None,
			error: None,
			signals: PaneSignals {
				alert:    None,
				bells:    0,
				turns:    0,
				since:    None,
				progress: None,
			},
			ended: None,
			body: Body::Program,
			note: None,
			plugin: None,
			tmux: None,
			bridge: Shell::EMPTY,
			prompt_values: None,
			end_on_success: false,
			echo: RefCell::new(None),
			place: RefCell::new(None),
			surface_facts: None,
			submit: 0,
		}
	}

	/// Takes on what its shell last reported to the native prompt
	/// (status, duration, jobs, dialect) from a screen this window did not
	/// see it on: attached, restored or resynced. A shell that reported
	/// nothing there leaves what the pane knew.
	pub(super) fn seed_bridge(&mut self) {
		if let Some(ready) = self
			.term
			.as_ref()
			.and_then(|term| term.screen().last_bridge_report())
		{
			self.bridge.observe(ready.clone());
		}
	}

	/// Notes `bytes` this window sends the pane's program: a Return in them
	/// (outside a full-screen program) may submit a line to the shell's
	/// editor, which then is this window's to answer ([`Self::submit`]),
	/// not every window's showing the pane. Sent while the editor reads,
	/// it counts until the next prompt report; typed ahead (a command runs,
	/// the editor is not ready yet), until the report after that one.
	fn submitting(&mut self, bytes: &[u8], settings: &Settings) {
		if !bytes.iter().any(|b| matches!(b, b'\r' | b'\n')) {
			return;
		}
		let Some(term) = &mut self.term else {
			return;
		};
		// A shell this process runs resolves the line with the agents
		// settings as they are now, changed since it started or not (a
		// daemon's does the same with its own, `Pane::submitting`).
		if !term.is_remote() && term.screen().bridge_active() {
			term
				.screen_mut()
				.set_command_options(crate::settings::command_options(&settings.agents));
		}
		let screen = term.screen();
		if screen.alt_screen() {
			return;
		}
		self.submit = self.submit.max(if screen.bridge_ready() { 1 } else { 2 });
	}

	/// A browser block showing `tabs`, in `cwd` (the directory of the pane
	/// it opened beside).
	pub(super) fn browser(id: u64, cwd: PathBuf, tabs: Tabs) -> Self {
		Self { body: Body::Browser(tabs), ..Self::new(id, cwd, None) }
	}

	/// A file block showing `block`'s file, in the file's directory.
	pub(super) fn file_block(id: u64, block: FileBlock) -> Self {
		let cwd = block.file.dir();
		Self { body: Body::File(Box::new(block)), ..Self::new(id, cwd, None) }
	}

	/// Every program status record, including completed work after exit.
	pub fn statuses(&self) -> Option<&Records> {
		Some(
			self
				.term
				.as_ref()
				.or(self.ended.as_ref())?
				.screen()
				.status(),
		)
	}

	/// The record its program says most with (OSC 7501, or its `OSC 9;4`
	/// progress standing in: [`stencil_term::status`]), also after it
	/// exited.
	pub fn status(&self) -> Option<&Record> {
		self.statuses()?.current()
	}

	/// The current report's app for program icons, inherited from its
	/// nearest ancestor; old completions no longer name the next command.
	pub fn status_app(&self) -> Option<&str> {
		let records = self.statuses().filter(|r| r.reported())?;
		records.app(records.current()?)
	}

	/// What its program says it is doing ([`Pane::status`]).
	pub fn state(&self) -> Option<State> {
		self.status().map(|r| r.state)
	}

	/// Progress for pane chrome and inspection: OSC 7501 takes precedence
	/// over legacy progress, including when it clears or omits a percentage.
	pub fn progress(&self) -> Option<(ProgressState, u8)> {
		let records = self.statuses();
		if !records.is_some_and(Records::reported) {
			return self.signals.progress;
		}
		let record = records?.current()?;
		let state = match record.state {
			State::Working if record.progress.is_some() => ProgressState::Set,
			State::Working => ProgressState::Indeterminate,
			State::Blocked => ProgressState::Paused,
			State::Error => ProgressState::Error,
			State::Idle | State::Done => return None,
		};
		Some((state, record.progress.unwrap_or(0)))
	}

	/// Whether its program says it is mid-work: working, or blocked on the
	/// user.
	pub fn working(&self) -> bool {
		self.state().is_some_and(State::under_way)
	}

	/// Whether it works: while the running command reports its status (omp
	/// rests between turns), whether that says it is mid-work; else whether a
	/// command runs at all.
	pub fn busy(&self) -> bool {
		self.working() || (self.commands.running.is_some() && !self.commands.reports)
	}

	/// Whether its agent works on the prompt Carly handed it: the turn is
	/// hers ([`Pane::carly_turn`]), delivered, and its program says it is
	/// mid-work. The view gives it the edge glow (stage.css `.tn-glow`).
	pub fn carly_working(&self) -> bool {
		self.agent.carly_turn && self.agent.prompt.is_none() && self.working()
	}

	/// Whether it is an agent, however it started: an agent block (it runs
	/// [`Pane::command`]), or a shell running omp or Hermes now, typed at its
	/// prompt by the user or Carly. They are known by their surface `hello` or
	/// the running command line, never by a title that may outlive it. Agents
	/// wear the Agent chip, and Carly prompts them through `cx.agents` (both
	/// speak omp's chat vocabulary and the TSP `send` feature), as is any
	/// program whose live surface is a chat. A plugin block is one exactly
	/// while its live surface is a chat.
	pub fn is_agent(&self) -> bool {
		if self.body.is_program() && self.plugin.is_none() && self.agent.command.is_some() {
			return true;
		}
		self.with_agent_summary(|_| ()).is_some()
	}

	/// Classifies the pane and observes the very same parse. Only a live
	/// terminal identifies an agent through its surfaces; an agent block
	/// that exited can still have a chat transcript and a final status.
	pub(crate) fn with_agent_summary<T>(
		&self,
		read: impl FnOnce(stencil_term::ScreenSummary<&str>) -> T,
	) -> Option<T> {
		if !self.body.is_program() {
			return None;
		}
		let observe = |summary: stencil_term::ScreenSummary<&str>| {
			let live = self.term.is_some();
			let chat = live && summary.live_chat;
			let agent = if self.plugin.is_some() {
				chat
			} else {
				self.agent.command.is_some()
					|| chat
					|| (live && summary.app.is_some_and(chat_hello))
					|| self
						.commands
						.running
						.as_ref()
						.is_some_and(|r| program::Program::of_line(&r.line).is_chat_agent())
			};
			agent.then(|| read(summary))
		};
		match self.term.as_ref().or(self.ended.as_ref()) {
			Some(term) => term.with_screen_summary(observe),
			None => observe(stencil_term::ScreenSummary::default()),
		}
	}

	/// Whether a chat agent is starting in it: an agent block, or a command
	/// line running omp or Hermes ([`program::Program::launches_chat`]),
	/// whose program is alive, shows no surface yet and draws no frames in
	/// the cells either: one drawing them (omp's terminal interface) reads
	/// its keys from the pty and never shows the surface that would end the
	/// hold. Its grid holds the typing meanwhile (`view::composer::holds`).
	pub fn starting_chat(&self) -> bool {
		if !self.body.is_program()
			|| self.plugin.is_some()
			|| self.exited.is_some()
			|| self.error.is_some()
		{
			return false;
		}
		let Some(term) = self.term.as_ref() else {
			return false;
		};
		self
			.commands
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.or(self.agent.command.as_deref())
			.is_some_and(program::Program::launches_chat)
			&& term.with_screen_summary(|summary| !summary.live && !summary.drew)
	}

	/// Whether its live surface is a chat session
	/// ([`stencil_term::Surface::chat`]).
	pub(super) fn chat_surface(&self) -> bool {
		self
			.term
			.as_ref()
			.is_some_and(|term| term.with_screen_summary(|summary| summary.live_chat))
	}

	/// Carly typed a prompt into it and submitted it (`send_input`,
	/// `cx:run`): on an agent the turn is hers, as through `cx.agents:ask`,
	/// so it glows while it works on it ([`Pane::carly_working`]).
	pub fn carly_prompted(&mut self) {
		if self.is_agent() {
			self.agent.pending = true;
			self.agent.carly_turn = true;
		}
	}

	/// Whether closing it ends more than an idle shell: its program is alive
	/// and runs a command or names itself something other than a shell (an
	/// editor that set its title). A program that reports its status, omp
	/// (which rests between turns, also before this window saw a report) and
	/// a plugin block count only while they say they are mid-work: an agent
	/// that finished its turn is idle. A program whose open surface says
	/// `closable:true` never counts.
	pub fn runs_program(&self) -> bool {
		use program::Program;
		if !self.body.is_program()
			|| self.exited.is_some()
			|| self.error.is_some()
			|| self
				.term
				.as_ref()
				.is_some_and(|t| t.screen().surfaces().closable())
		{
			return false;
		}
		if self.plugin.is_some() {
			return self.working();
		}
		let program = Program::of(self);
		if self.commands.reports || program == Program::Omp || self.chat_surface() {
			return self.working();
		}
		self.commands.running.is_some() || self.agent.command.is_some() || program != Program::Shell
	}

	/// A browser block's shown page.
	pub fn page(&self) -> Option<&Page> {
		self.tabs().map(Tabs::shown)
	}

	/// A browser block's shown page, mutably.
	pub fn page_mut(&mut self) -> Option<&mut Page> {
		self.tabs_mut().map(Tabs::shown_mut)
	}

	/// A browser block's tabs.
	pub const fn tabs(&self) -> Option<&Tabs> {
		match &self.body {
			Body::Browser(tabs) => Some(tabs),
			_ => None,
		}
	}

	/// A browser block's tabs, mutably.
	pub const fn tabs_mut(&mut self) -> Option<&mut Tabs> {
		match &mut self.body {
			Body::Browser(tabs) => Some(tabs),
			_ => None,
		}
	}

	/// A file block's state.
	pub fn file(&self) -> Option<&FileBlock> {
		match &self.body {
			Body::File(file) => Some(file),
			_ => None,
		}
	}

	/// A file block's state, mutably.
	pub fn file_mut(&mut self) -> Option<&mut FileBlock> {
		match &mut self.body {
			Body::File(file) => Some(file),
			_ => None,
		}
	}

	/// The title the program set, unless it only restates the working
	/// directory (a shell's `user@host:~/dir`), which the crumbs already show.
	///
	/// A program speaking the surface protocol (omp) names its session in
	/// the title, so that title stands even when it reads like a directory,
	/// and until it sets one the title its surface opened with stands in.
	pub fn title(&self) -> Option<&str> {
		match &self.body {
			Body::Browser(tabs) => {
				return Some(tabs.shown().title.trim()).filter(|t| !t.is_empty());
			},
			Body::File(file) => return Some(file.name()),
			Body::Procs(_) => return Some(procs::TITLE),
			Body::Git(block) => return Some(block.name()),
			Body::Sqlite(block) => return Some(block.name()),
			Body::Notebook(block) => return Some(block.name()),
			Body::Board(block) => return Some(block.name()),
			Body::Canvas(_) => return Some(canvas::TITLE),
			Body::Screen(_) => return Some(screen::TITLE),
			Body::Profile(block) => return Some(&block.process),
			Body::Disasm(block) => return Some(block.name()),
			Body::Carly => return Some(carly::TITLE),
			Body::Workplane(_) => return Some(workplane::TITLE),
			Body::Chooser => return Some(chooser::TITLE),
			Body::Program => {},
		}
		self
			.program_title()
			.or_else(|| self.plugin.as_ref().map(|p| p.title.as_str()))
	}

	/// The card form of its [`title`](Self::title) (an omp session's
	/// `🧪 FLAKY: Fix flaky park tests`), whose icon its Deck tile wears.
	pub fn mark(&self) -> Option<mark::Mark<'_>> {
		self.title().and_then(mark::Mark::of)
	}

	/// The glyph lists of blocks show for it: its body's, or a plugin
	/// block's own icon.
	pub fn icon(&self) -> stencil_tern_icons::Icon {
		match &self.plugin {
			Some(plugin) => {
				stencil_surface::icons::named(&plugin.icon).unwrap_or(stencil_tern_icons::Icon::Puzzle)
			},
			None => self.body.icon(),
		}
	}

	/// [`Self::title`] of a pane running a program.
	pub(super) fn program_title(&self) -> Option<&str> {
		let title = self.title.trim();
		let surfaces = self
			.term
			.as_ref()
			.map(|t| t.screen().surfaces())
			.filter(|s| s.listening());
		if let Some(surfaces) = surfaces {
			return Some(title).filter(|t| !t.is_empty()).or_else(|| {
				surfaces
					.live()
					.and_then(|s| s.title())
					.map(str::trim)
					.filter(|t| !t.is_empty())
			});
		}
		// The machine `cwd` is on: the host that reported it, else this one
		// (a remote host's pane, whose machine the pane doesn't know, takes
		// any).
		if title.is_empty() {
			return None;
		}
		let mut echo = self.echo.borrow_mut();
		let echoes = match &*echo {
			Some(e)
				if e.title == self.title && e.cwd == self.dir.path && e.cwd_host == self.dir.host =>
			{
				e.echoes
			},
			_ => {
				let here = hosts::on_this_machine(hosts::host_of(self.id));
				let names_cwd_host = |name: &str| match self.dir.host.as_deref() {
					Some(host) => hosts::same_host(name, host),
					None => !here || hosts::names_this_machine(name),
				};
				let echoes = echoes_dir(title, &self.dir.path, names_cwd_host);
				*echo = Some(Echo {
					title: self.title.clone(),
					cwd: self.dir.path.clone(),
					cwd_host: self.dir.host.clone(),
					echoes,
				});
				echoes
			},
		};
		(!echoes).then_some(title)
	}

	/// The session file of the omp it runs: the one omp reported since this
	/// window saw its output (the OSC 1337 user variable
	/// [`OMP_SESSION_VAR`](crate::daemon::OMP_SESSION_VAR)), else the one its
	/// daemon listed it with ([`Pane::listed_omp_session`]); `None` when
	/// neither said one.
	#[cfg(desktop)]
	pub fn omp_session(&self) -> Option<&str> {
		if let Some(shell_events::SessionHandle::Omp(file)) = &self.commands.handles.handle {
			return Some(file.as_str());
		}
		self
			.term
			.as_ref()
			.and_then(|t| {
				t.screen()
					.user_vars()
					.iter()
					.find(|(name, _)| name == shell_events::OMP_SESSION_VAR)
			})
			.and_then(|(_, file)| shell_events::parse_omp_session(file))
			.or(self.agent.listed_omp_session.as_deref())
	}

	/// Where the omp session it runs keeps its `local://` files, when this
	/// machine can read that directory: the pane and what it reports are
	/// both of this machine. omp keeps them beside the session file:
	/// `…/<session>.jsonl` has `…/<session>/local/`.
	#[cfg(desktop)]
	pub fn omp_local_dir(&self) -> Option<PathBuf> {
		if !hosts::on_this_machine(hosts::host_of(self.id)) || self.dir.host.is_some() {
			return None;
		}
		Some(
			Path::new(self.omp_session()?)
				.with_extension("")
				.join("local"),
		)
	}

	/// Whether the pane shows an omp chat: its program's live surface speaks
	/// omp's dialect ([`stencil_term::Surface::speaks_omp`]).
	pub fn shows_omp(&self) -> bool {
		self
			.term
			.as_ref()
			.and_then(|t| t.screen().surfaces().live())
			.is_some_and(stencil_term::Surface::speaks_omp)
	}

	/// What to call the pane: the program's [`title`](Self::title), else the
	/// running command, else an agent block's program, else the working
	/// directory's name, but at home a shell's (`zsh`): `~` alone names a
	/// tab too narrow to hit.
	pub fn label(&self) -> String {
		if let Some(title) = self.display_title() {
			return title.into_owned();
		}
		if let Some(web) = self.page() {
			return web.site();
		}
		if let Some(run) = self
			.commands
			.running
			.as_ref()
			.filter(|r| !r.line.is_empty())
		{
			return run.line.clone();
		}
		if let Some(program) = self
			.agent
			.command
			.as_deref()
			.and_then(|c| c.split_whitespace().next())
		{
			return program.to_owned();
		}
		if self.dir.path == home_dir()
			&& let Some(shell) = self.command_word()
		{
			return shell.to_owned();
		}
		dir_name(&self.dir.path)
	}

	fn display_title(&self) -> Option<std::borrow::Cow<'_, str>> {
		Some(match &self.body {
			Body::Procs(_) => stencil_i18n::tr!("cli.session_pane.processes"),
			Body::Canvas(_) => stencil_i18n::tr!("cli.session_pane.canvas"),
			Body::Screen(_) => stencil_i18n::tr!("cli.session_pane.screen"),
			Body::Carly => stencil_i18n::tr!("cli.session_pane.carly"),
			Body::Workplane(_) => stencil_i18n::tr!("cli.session_pane.workplane"),
			Body::Chooser => stencil_i18n::tr!("cli.session_pane.new_block"),
			Body::File(file) if file.is_note() && file.title.is_none() => {
				stencil_i18n::tr!("cli.session_pane.untitled_note")
			},
			_ => return self.title().map(std::borrow::Cow::Borrowed),
		})
	}

	/// What a window title calls the pane (the studio layout's tabs and
	/// headers): the program's own
	/// [`title`](Self::title) when it set one, else its directory as `place`
	/// names it ([`place::Place::label`]) and the program — `~/Apps/web -
	/// zsh` at a prompt, `~: btop - btop` while a command runs.
	pub fn caption(&self, place: &str) -> String {
		if let Some(title) = self.display_title() {
			return title.into_owned();
		}
		if let Some(web) = self.page() {
			return web.site();
		}
		let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_owned();
		if let Some(line) = self
			.commands
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.filter(|l| !l.is_empty())
		{
			let program = base(line.split_whitespace().next().unwrap_or(line));
			return format!("{place}: {line} - {program}");
		}
		let program = self
			.agent
			.command
			.as_deref()
			.and_then(|c| c.split_whitespace().next())
			.unwrap_or_else(|| profile::shell());
		if program.is_empty() {
			return place.to_owned();
		}
		format!("{place} - {}", base(program))
	}

	/// The name of the program in front: the running command's, else the
	/// block's command's, else the login shell's (`cargo`, `zsh`).
	pub fn program_name(&self) -> String {
		self
			.front_word()
			.unwrap_or_else(|| word_base(profile::shell()))
			.to_owned()
	}

	/// [`Self::program_name`] of a terminal block, borrowed (`cargo`,
	/// `codex`, `zsh` at the prompt); `None` in a block that runs no program
	/// (a file, git or browser block).
	pub fn command_word(&self) -> Option<&str> {
		if !matches!(self.body, Body::Program) {
			return None;
		}
		Some(
			self
				.front_word()
				.unwrap_or_else(|| word_base(profile::shell())),
		)
		.filter(|word| !word.is_empty())
	}

	/// The running command's name, else the block's command's.
	pub(super) fn front_word(&self) -> Option<&str> {
		self
			.commands
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.filter(|l| !l.is_empty())
			.or(self.agent.command.as_deref())
			.and_then(|l| l.split_whitespace().next())
			.map(word_base)
	}

	/// The arguments the block's shell `program` runs with: its
	/// [`profile::login_args`] (none for an empty program, whose daemon adds
	/// its own), then the agent command through it when there is one
	/// ([`profile::command_args`]).
	pub fn args(&self, program: &str) -> Vec<String> {
		let mut args = profile::login_args(program);
		if let Some(command) = &self.agent.command {
			args.extend(profile::command_args(program, command));
		}
		args
	}

	/// Whether a program runs (or is about to start) in the pane.
	pub const fn alive(&self) -> bool {
		self.exited.is_none() && self.error.is_none()
	}

	/// Whether the program is settled for tests and scenarios: a shell shows
	/// its prompt, or a program speaking the surface protocol (omp) listens,
	/// which draws no prompt on the grid.
	pub fn at_prompt(&self) -> bool {
		self.term.as_ref().is_some_and(|t| {
			let screen = t.screen();
			screen.surfaces().listening()
				|| screen
					.cursor()
					.is_some_and(|(row, col)| col > 0 && !screen.runs(row).is_empty())
		})
	}
}
