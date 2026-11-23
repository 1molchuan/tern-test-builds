//! Tern's state: tabs of split panes.
//!
//! Each pane is a program on a
//! pseudoterminal, a web page (a browser block, [`Page`]), a file (a file
//! block, [`FileBlock`]), the machine's processes (a task-manager block,
//! [`ProcsBlock`]), a repository (a git block, [`GitBlock`]), a database (a
//! SQLite block, [`SqliteBlock`]), a Jupyter notebook (a notebook block,
//! [`NotebookBlock`]), a Markdown task file (a board block,
//! [`BoardBlock`]), a canvas of shapes and ink on its host (a canvas block,
//! [`CanvasBlock`]), its host's display (a screen block, [`ScreenBlock`]),
//! a process's sampled call stacks (a profile block, [`ProfileBlock`]),
//! the window's conversation with Carly (a Carly block, [`carly`]) or
//! a plugin's Lua block, which its host runs like a program
//! ([`PluginPane`], [`plugin`]).
//!
//! The session owns every [`Pane`] (its [`Terminal`], what shell integration
//! reported — working directory, running and last command — and unseen
//! alerts) and every [`Tab`] (a split tree over pane ids, the focused pane,
//! zoom). Views never mutate it from background results: terminals queue
//! output on their reader threads and wake the window; [`Session::poll`]
//! parses it on the UI thread, answers the program's requests and turns its
//! events into state, alerts and toasts.
//!
//! Panes created before the window's wake exists (the first tab at boot)
//! start once [`Session::set_wake`] provides it.
//!
//! Tabs belong to named sessions ([`Space`], "session" in the UI); the tab
//! bar and next/previous tab only see the current one, and so does ⌘1–9
//! unless the side tabs number every session's
//! ([`Session::numbered_tabs`]); panes parked
//! out of every tab, their programs still running, wait in their session's
//! deck ([`park`]); a program pane moves to another window of this process
//! as a [`Handoff`] (`handoff`). Each pane is
//! a block: the login shell, or an agent command through it. In a window
//! the programs run in the session daemon ([`crate::daemon`]; `attach`
//! adopts what it kept and publishes changes), so they outlive the window;
//! headless sessions and a window without a daemon run them here.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
	cell::RefCell,
	collections::{HashMap, VecDeque},
	num::NonZeroU32,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use serde::{Deserialize, Serialize};
use stencil_kit::{ToastLevel, browser::Page};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use stencil_plugins::clock::Clock;
use stencil_surface::Chat;
use stencil_term::{
	ClipboardTarget, Event, PermissionAnswer, ProgressState, PromptBar, PromptStyle, SurfaceClock,
	Terminal,
	status::{Record, Records, State, Update},
};
#[cfg(not(target_arch = "wasm32"))]
use stencil_term::{ShellIntegration, SpawnOptions};
use stencil_thread::Wake;
use web_time::{Instant, SystemTime, UNIX_EPOCH};

use crate::{
	attention::{self, AttentionState},
	layout::{self, Axis, Dir, Floor, Node, Place},
	limits::{Limits, Room, TabLimits},
	plugins::TurnEnd,
	profile, program,
	settings::{
		AgentPlacement, BlockKind, CrossSessionClick, Headings, Layout, PaneHeaders, Permission,
		Settings, TabDir, TabOrientation, ThemePref,
	},
	view::woken::{Source, Woken},
};

/// The room for tab resource limits a headless session offers on any
/// machine ([`Session::limits_room`]).
const HEADLESS_ROOM: Room = Room { cpus: 8, memory_mib: 32 * 1024 };

/// A command running at least this long is announced when it finishes
/// while its pane is out of sight.
const LONG_COMMAND: Duration = Duration::from_secs(5);
/// How soon a window polls again while a pane's output waits
/// ([`Session::backlogged`]), drawing or not: a window drawing polls each
/// frame meanwhile, so this paces the panes it gets no frames for (a
/// window out of sight), whose jobs wake it only as their output starts
/// and ends.
#[cfg(not(target_arch = "wasm32"))]
const BACKLOG_POLL: Duration = Duration::from_millis(250);
/// How far one keyboard resize step moves a divider (fraction of the
/// split's area).
pub const RESIZE_STEP: f32 = 0.05;

/// How far to move a pane's view through its scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
	/// Lines (positive: back into history).
	Lines(i32),
	/// Pages of the screen's height less a line (positive: back).
	Pages(i32),
	/// The oldest line.
	Top,
	/// The live screen.
	Bottom,
}

/// Where a new block that would open beside the focused pane, or a new tab,
/// lands ([`Session::landing`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Landing {
	/// Beside the focused pane, as its command says.
	#[default]
	Beside,
	/// In a tab of its own, after the last tab (as the tab bar's + adds them).
	Tab,
	/// On this side of the focused pane, half and half.
	Edge(Dir),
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
	/// A browser block's page; such a pane runs no program.
	Browser(Page),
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
	/// A Carly block ([`carly`]); such a pane runs no program (the
	/// conversation is each window's Carly).
	Carly,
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
			Self::Carly => stencil_tern_icons::Icon::Message,
			Self::Chooser => stencil_tern_icons::Icon::Plus,
		}
	}
}

/// One block: a program on a pseudoterminal, a web page (a browser block),
/// a file (a file block), the processes (a task-manager block) or another
/// block kind (git, SQLite, notebook, board): its [`Body`].
pub struct Pane {
	/// Stable id (the view's grid key).
	pub id:                  u64,
	/// The program, `None` before it starts, after it exits or when it
	/// could not start.
	pub term:                Option<Terminal>,
	/// The working directory: where it started, then what the shell reports
	/// (OSC 7), or, with no shell reporting it (an agent), where its daemon
	/// sees its program work.
	pub cwd:                 PathBuf,
	/// The host that reported `cwd` when it isn't this machine (`ssh` in the
	/// pane, or a remote host's shell): `cwd` names a directory there.
	pub cwd_host:            Option<String>,
	/// The shell reported its directory (OSC 7) at least once; otherwise
	/// `cwd` is where it started or where its program moved.
	pub cwd_reported:        bool,
	/// The title the program set (OSC 0/2), empty when none. The running
	/// command's first surface clears it: until then it is the shell's.
	pub title:               String,
	/// The running command opened a surface (a program speaking the surface
	/// protocol); a new command resets it.
	pub surfaced:            bool,
	/// Monotonic identity of the latest shell-reported command start.
	pub command_generation:  u64,
	/// Identity of the command in `last`, never inferred from its text.
	pub finished_generation: Option<u64>,
	/// The command running now.
	pub running:             Option<Running>,
	/// The last command that finished.
	pub last:                Option<Finished>,
	/// The commands that finished, newest first ([`Self::last`] the first),
	/// at most [`RAN`]: the Last command widget's card lists them.
	pub ran:                 VecDeque<Ran>,
	/// When the running command started, on the wall clock, and where its
	/// output starts in the scrollback ([`stencil_term::Screen::command_row`]).
	pub run_mark:            Option<(jiff::Timestamp, Option<u64>)>,
	/// The program exited with this status (the pane stays to show it).
	pub exited:              Option<i32>,
	/// Why the program could not start.
	pub error:               Option<String>,
	/// The newest unseen [`Alert`] (the inbox keeps the rest).
	pub alert:               Option<Alert>,
	/// Bells rung so far (the view flashes when it grows).
	pub bells:               u32,
	/// Pieces of work its program said it finished so far (OSC 7501
	/// `done`; the view closes the edge ring when it grows).
	pub turns:               u32,
	/// When its program's status ([`Pane::state`]) last changed
	/// ([`stencil_time::clock::now`]: pinned in headless runs); `None` before
	/// it said any or once it cleared it. The Agents widget's card tells how
	/// long each agent has been working or waiting.
	pub state_since:         Option<jiff::Timestamp>,
	/// Progress the program reported (OSC 9;4): state and percent.
	pub progress:            Option<(ProgressState, u8)>,
	/// The running command reported its status or progress at least once,
	/// so what it says, not its lifetime, says whether it works
	/// ([`Pane::busy`]).
	pub reports:             bool,
	/// What an agent block runs through the login shell; `None` for a
	/// shell block.
	pub command:             Option<String>,
	/// An agent prompt queued or submitted before its program said it took
	/// it up (working or blocked).
	pub agent_pending:       bool,
	/// A window-owned agent prompt, handed to its program once input is ready.
	pub agent_prompt:        Option<String>,
	/// Why a queued prompt cannot be delivered; reported by agent list/wait.
	pub agent_error:         Option<String>,
	/// Carly prompted the agent's turn, queued or under way. A user prompt or
	/// the program leaving work clears it ([`Pane::carly_working`]).
	pub carly_turn:          bool,
	/// The omp session file its daemon listed it with (`omp_session_file`)
	/// as the window attached, or again after its link came back, or that
	/// the window it moved from knew: what an omp that reported its session
	/// before this window saw its output runs (`Pane::omp_session`).
	pub listed_omp_session:  Option<String>,
	/// Chat session handle tracked from OSC 1337 user variables across OSC 133
	/// command boundaries (`shell_events`).
	handles:                 shell_events::HandleTracker,
	/// The exited program's screen, its surfaces closed (kept to draw the
	/// transcript it left without its live parts).
	pub ended:               Option<Terminal>,
	/// What it shows.
	pub body:                Body,
	/// The note attached to it (`note:<id>`, [`Session::pane_note`]):
	/// the structure names it, so it outlives every block showing it.
	pub note:                Option<String>,
	/// The plugin block it runs in place of a program ([`Body::Program`]
	/// still: its host runs the block like a program).
	pub plugin:              Option<PluginPane>,
	/// What the tmux client running in it shows, as its daemon reports
	/// ([`tmux`]); `None` while none runs there.
	pub tmux:                Option<tmux::Tmux>,
	/// Its program exiting with status 0 ends its whole session (`tern new
	/// … --end-on-success`); the structure keeps it.
	pub end_on_success:      bool,
	/// Whether `title` only names `cwd` ([`echoes_dir`]) as last worked out,
	/// with what it was worked out from: it reads the home directory and
	/// this machine's name, which a frame asking every pane's label must
	/// not do again while title and directory hold.
	echo:                    RefCell<Option<Echo>>,
	/// What the views outside its surface views last saw of its program's
	/// surfaces ([`Session::poll`]).
	surface_facts:           Option<SurfaceFacts>,
}

/// What views other than a pane's surface views read of its program's
/// surfaces: the live surface, its title (the pane's label), the program's
/// name, whether it listens and whether it speaks omp. A surface frame
/// changing none of them changes only the pane's screen ([`Session::poll`]).
#[derive(Debug, PartialEq, Eq)]
struct SurfaceFacts {
	/// The live surface.
	live:      Option<stencil_term::SurfaceId>,
	/// Its title.
	title:     Option<String>,
	/// The program's name.
	app:       Option<String>,
	/// The program listens.
	listening: bool,
	/// The live surface speaks omp.
	omp:       bool,
}

impl SurfaceFacts {
	/// What `surfaces` show now.
	fn of(surfaces: &stencil_term::Surfaces) -> Self {
		let live = surfaces.live();
		Self {
			live:      live.map(stencil_term::Surface::key),
			title:     live
				.and_then(stencil_term::Surface::title)
				.map(str::to_owned),
			app:       surfaces.app().map(str::to_owned),
			listening: surfaces.listening(),
			omp:       live.is_some_and(stencil_term::Surface::speaks_omp),
		}
	}

	/// Whether `surfaces` still show these, without allocating.
	fn holds(&self, surfaces: &stencil_term::Surfaces) -> bool {
		let live = surfaces.live();
		self.live == live.map(stencil_term::Surface::key)
			&& self.title.as_deref() == live.and_then(stencil_term::Surface::title)
			&& self.app.as_deref() == surfaces.app()
			&& self.listening == surfaces.listening()
			&& self.omp == live.is_some_and(stencil_term::Surface::speaks_omp)
	}
}

/// A [`Pane::program_title`] verdict on whether a title only names the
/// pane's directory, and the fields it read.
struct Echo {
	/// The title.
	title:    String,
	/// The directory.
	cwd:      PathBuf,
	/// The host that reported the directory.
	cwd_host: Option<String>,
	/// The title only names the directory.
	echoes:   bool,
}

impl Pane {
	/// A block about to start in `cwd`, running `command` (`None`: the
	/// shell).
	const fn new(id: u64, cwd: PathBuf, command: Option<String>) -> Self {
		Self {
			id,
			command,
			agent_pending: false,
			agent_prompt: None,
			agent_error: None,
			carly_turn: false,
			listed_omp_session: None,
			handles: shell_events::HandleTracker::new(),
			term: None,
			cwd,
			cwd_host: None,
			cwd_reported: false,
			title: String::new(),
			surfaced: false,
			running: None,
			command_generation: 0,
			finished_generation: None,
			last: None,
			ran: VecDeque::new(),
			run_mark: None,
			exited: None,
			error: None,
			alert: None,
			bells: 0,
			turns: 0,
			state_since: None,
			progress: None,
			reports: false,
			ended: None,
			body: Body::Program,
			note: None,
			plugin: None,
			tmux: None,
			end_on_success: false,
			echo: RefCell::new(None),
			surface_facts: None,
		}
	}

	/// A browser block showing `page`, in `cwd` (the directory of the pane
	/// it opened beside).
	fn browser(id: u64, cwd: PathBuf, page: Page) -> Self {
		Self { body: Body::Browser(page), ..Self::new(id, cwd, None) }
	}

	/// A file block showing `block`'s file, in the file's directory.
	fn file_block(id: u64, block: FileBlock) -> Self {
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
			return self.progress;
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
		self.working() || (self.running.is_some() && !self.reports)
	}

	/// Whether its agent works on the prompt Carly handed it: the turn is
	/// hers ([`Pane::carly_turn`]), delivered, and its program says it is
	/// mid-work. The view gives it the edge glow (stage.css `.tn-glow`).
	pub fn carly_working(&self) -> bool {
		self.carly_turn && self.agent_prompt.is_none() && self.working()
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
		if !self.body.is_program() {
			return false;
		}
		if self.plugin.is_some() {
			return self.chat_surface();
		}
		if self.command.is_some() {
			return true;
		}
		let hello = self
			.term
			.as_ref()
			.and_then(|t| t.screen().surfaces().app())
			.is_some_and(|app| program::Program::named(&app.to_lowercase()).is_chat_agent());
		hello
			|| self.chat_surface()
			|| self
				.running
				.as_ref()
				.is_some_and(|r| program::Program::of_line(&r.line).is_chat_agent())
	}

	/// Whether its live surface is a chat session
	/// ([`stencil_term::Surface::chat`]).
	fn chat_surface(&self) -> bool {
		self.term.as_ref().is_some_and(|t| {
			t.screen()
				.surfaces()
				.live()
				.is_some_and(stencil_term::Surface::chat)
		})
	}

	/// Carly typed a prompt into it and submitted it (`send_input`,
	/// `cx:run`): on an agent the turn is hers, as through `cx.agents:ask`,
	/// so it glows while it works on it ([`Pane::carly_working`]).
	pub fn carly_prompted(&mut self) {
		if self.is_agent() {
			self.agent_pending = true;
			self.carly_turn = true;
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
		if self.reports || program == Program::Omp || self.chat_surface() {
			return self.working();
		}
		self.running.is_some() || self.command.is_some() || program != Program::Shell
	}

	/// A browser block's page.
	pub const fn page(&self) -> Option<&Page> {
		match &self.body {
			Body::Browser(page) => Some(page),
			_ => None,
		}
	}

	/// A browser block's page, mutably.
	pub const fn page_mut(&mut self) -> Option<&mut Page> {
		match &mut self.body {
			Body::Browser(page) => Some(page),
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
			Body::Browser(web) => return Some(web.title.trim()).filter(|t| !t.is_empty()),
			Body::File(file) => return Some(file.name()),
			Body::Procs(_) => return Some(procs::TITLE),
			Body::Git(block) => return Some(block.name()),
			Body::Sqlite(block) => return Some(block.name()),
			Body::Notebook(block) => return Some(block.name()),
			Body::Board(block) => return Some(block.name()),
			Body::Canvas(_) => return Some(canvas::TITLE),
			Body::Screen(_) => return Some(screen::TITLE),
			Body::Profile(block) => return Some(&block.process),
			Body::Carly => return Some(carly::TITLE),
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
	fn program_title(&self) -> Option<&str> {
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
			Some(e) if e.title == self.title && e.cwd == self.cwd && e.cwd_host == self.cwd_host => {
				e.echoes
			},
			_ => {
				let here = hosts::on_this_machine(hosts::host_of(self.id));
				let names_cwd_host = |name: &str| match self.cwd_host.as_deref() {
					Some(host) => hosts::same_host(name, host),
					None => !here || hosts::names_this_machine(name),
				};
				let echoes = echoes_dir(title, &self.cwd, names_cwd_host);
				*echo = Some(Echo {
					title: self.title.clone(),
					cwd: self.cwd.clone(),
					cwd_host: self.cwd_host.clone(),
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub fn omp_session(&self) -> Option<&str> {
		if let Some(shell_events::SessionHandle::Omp { file, .. }) = &self.handles.handle {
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
			.or(self.listed_omp_session.as_deref())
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
	/// directory's name.
	pub fn label(&self) -> String {
		if let Some(title) = self.title() {
			return title.to_owned();
		}
		if let Some(web) = self.page() {
			return web.site();
		}
		if let Some(run) = self.running.as_ref().filter(|r| !r.line.is_empty()) {
			return run.line.clone();
		}
		if let Some(program) = self
			.command
			.as_deref()
			.and_then(|c| c.split_whitespace().next())
		{
			return program.to_owned();
		}
		dir_name(&self.cwd)
	}

	/// What a window title calls the pane (the studio layout's tabs and
	/// headers): the program's own
	/// [`title`](Self::title) when it set one, else its directory as `place`
	/// names it ([`place::Place::label`]) and the program — `~/Apps/web -
	/// zsh` at a prompt, `~: btop - btop` while a command runs.
	pub fn caption(&self, place: &str) -> String {
		if let Some(title) = self.title() {
			return title.to_owned();
		}
		if let Some(web) = self.page() {
			return web.site();
		}
		let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_owned();
		if let Some(line) = self
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.filter(|l| !l.is_empty())
		{
			let program = base(line.split_whitespace().next().unwrap_or(line));
			return format!("{place}: {line} - {program}");
		}
		let program = self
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
	fn front_word(&self) -> Option<&str> {
		self
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.filter(|l| !l.is_empty())
			.or(self.command.as_deref())
			.and_then(|l| l.split_whitespace().next())
			.map(word_base)
	}

	/// The arguments the block's shell `program` runs with: its
	/// [`profile::login_args`] (none for an empty program, whose daemon adds
	/// its own), then the agent command through it when there is one
	/// ([`profile::command_args`]).
	pub fn args(&self, program: &str) -> Vec<String> {
		let mut args = profile::login_args(program);
		if let Some(command) = &self.command {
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

/// A named session ("session" in the UI): a group of tabs. The tab bar
/// and next/previous tab only see the current one's tabs; ⌘1–9 too, unless
/// [`Session::numbers_globally`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
	/// Stable id.
	pub id:     u64,
	/// What the user calls it ("drifting cedar").
	pub name:   String,
	/// Its own random key (128 bits, hex), made when it is created and kept
	/// in the published structure: what names its browser blocks' website
	/// data store ([`webdata`]), so the store outlives restarts and renames
	/// and no later session shares it.
	pub key:    String,
	/// Locked by the user: closing it, its tabs or its blocks is refused
	/// (`view::guard`), so a stray ⌘W cannot end its programs.
	pub locked: bool,
	/// Folded in the vertical tab list: its group shows only its head.
	pub folded: bool,
	/// The session's note (`note:<id>`, [`Session::session_note`]): the
	/// structure names it, so it outlives every block showing it.
	pub note:   Option<String>,
	/// Its parked panes (the deck): out of every tab, their programs still
	/// running ([`park`]).
	pub park:   Park,
}

/// A tab: panes in a split tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
	/// Stable id.
	pub id:      u64,
	/// The [`Space`] it belongs to.
	pub space:   u64,
	/// The name the user gave it.
	pub name:    Option<String>,
	/// The color the user labeled it with (the tab menu's swatches).
	pub color:   Option<TabColor>,
	/// The resource ceilings its panes start under (the tab menu's
	/// sliders): each runs in the tab's sandbox ([`crate::limits`]).
	pub limits:  Limits,
	/// The split tree.
	pub root:    Node,
	/// The focused pane.
	pub focus:   u64,
	/// The focused pane (or a focused `PiP`'s owner) fills the tab.
	pub zoomed:  bool,
	/// Blocks floating over the tree, each bound to a leaf
	/// ([`crate::layout::Pip`], `session::pip`).
	pub pips:    Vec<crate::layout::Pip>,
	/// The block shown over the whole tab for a look, in no split
	/// (`session::glimpse`).
	pub glimpse: Option<Glimpse>,
}

impl Tab {
	/// The blocks drawn: the tree's panes ([`Tab::laid`]), the `PiPs` over
	/// them that are not stashed and the glimpse.
	pub fn visible(&self) -> Vec<u64> {
		let laid = self.laid();
		let pips: Vec<u64> = self
			.pips
			.iter()
			.filter(|p| p.stashed.is_none() && laid.contains(&p.owner))
			.map(|p| p.pane)
			.collect();
		let mut out = laid;
		out.extend(pips);
		out.extend(self.glimpse.map(|g| g.pane));
		out
	}
}

/// A tab's color label, picked from the tab menu: a dot beside its title
/// and a tint on its fill wherever the tab shows (`styles/tabs.css`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs, reason = "each variant is the color it names")]
pub enum TabColor {
	Red,
	Orange,
	Yellow,
	Green,
	Teal,
	Blue,
	Purple,
	Pink,
}

impl TabColor {
	/// Every color, in swatch order.
	pub const ALL: [Self; 8] = [
		Self::Red,
		Self::Orange,
		Self::Yellow,
		Self::Green,
		Self::Teal,
		Self::Blue,
		Self::Purple,
		Self::Pink,
	];

	/// Its key: the stylesheets' `data-tc` value, as the structure saves it.
	pub const fn key(self) -> &'static str {
		match self {
			Self::Red => "red",
			Self::Orange => "orange",
			Self::Yellow => "yellow",
			Self::Green => "green",
			Self::Teal => "teal",
			Self::Blue => "blue",
			Self::Purple => "purple",
			Self::Pink => "pink",
		}
	}

	/// What the swatch is called.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Red => "Red",
			Self::Orange => "Orange",
			Self::Yellow => "Yellow",
			Self::Green => "Green",
			Self::Teal => "Teal",
			Self::Blue => "Blue",
			Self::Purple => "Purple",
			Self::Pink => "Pink",
		}
	}
}

/// What a pane the window's plugins open runs (`cx.layout`'s `launch`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
	/// Where it starts (`None`: where a new tab or split would).
	pub cwd:     Option<PathBuf>,
	/// The command line its login shell runs (`None`: the shell).
	pub command: Option<String>,
	/// The plugin block it runs instead (`command` then goes unused).
	pub block:   Option<PluginBlock>,
}

/// A toast the view shows next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
	/// Kind.
	pub level: ToastLevel,
	/// Headline.
	pub text:  String,
	/// Detail (mono).
	pub sub:   String,
	/// The pane it is about: clicking the toast focuses it.
	pub pane:  Option<u64>,
}

/// Shell completion traffic for the window's popover
/// ([`crate::view::complete`], [`stencil_term::completion`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Completing {
	/// The focused pane's shell asked, and the request was acked.
	Asked {
		/// The pane.
		pane:    u64,
		/// Its candidates.
		request: stencil_term::completion::Request,
	},
	/// Pane `.0`'s shell moved on (a command started or finished): its
	/// completion widget is gone, so an open popover closes unanswered.
	Moved(u64),
	/// Pane `pane`'s widget for request `id` stopped waiting on its own
	/// (input reached it): a popover showing that request closes unanswered.
	Ended {
		/// The pane.
		pane: u64,
		/// The request.
		id:   u64,
	},
	/// Pane `pane`'s widget answered the popover's filter with the
	/// candidates it matches.
	Found {
		/// The pane.
		pane:  u64,
		/// The candidates, for request `found.id`.
		found: stencil_term::completion::Found,
	},
}

/// Everything Tern shows.
pub struct Session {
	/// Named sessions, in the order the switcher lists them (never empty).
	pub spaces:            Vec<Space>,
	/// The current space's id.
	pub space:             u64,
	/// Open tabs of every space (may be empty: the panel shows the empty
	/// state).
	pub tabs:              Vec<Tab>,
	/// The active tab's index; [`Self::tab`] is `None` when it is out of
	/// range or belongs to another space.
	pub active:            usize,
	/// Every pane of every tab.
	pub panes:             Vec<Pane>,
	/// Last measured tab area in logical pixels, for automatic placement;
	/// square until the view first lays out.
	pub(crate) stage_size: [f32; 2],
	/// Preferences.
	pub settings:          Settings,
	/// omp's themes and its choice among them ([`Self::theme`]).
	pub themes:            crate::themes::Themes,
	/// Toasts to show, oldest first.
	pub toasts:            Vec<Toast>,
	/// Text a program copied (OSC 52) for the view to put on the clipboard.
	pub clipboard:         Option<String>,
	/// Text a program copied (OSC 52) for the view to make the primary
	/// selection (Linux).
	pub primary:           Option<String>,
	/// Text programs asked to copy under [`Permission::Ask`], by pane and
	/// target, oldest first, for the view to confirm.
	pub copy_asks:         Vec<(u64, ClipboardTarget, String)>,
	/// [`Settings::notification_filters`], parsed.
	filters:               NotificationFilters,
	/// Completion requests and prompt changes for the view, oldest first.
	pub completions:       Vec<Completing>,
	/// Browser automation ops the daemons relayed, oldest first, for the
	/// view to run ([`Self::take_browser_calls`]).
	browser_calls:         Vec<web::BrowserCall>,
	/// `tern open` requests the daemons relayed, by host, oldest first, for
	/// the view to run ([`Self::take_relayed_opens`]).
	#[cfg(not(target_arch = "wasm32"))]
	relayed_opens:         Vec<(hosts::HostId, crate::daemon::open::Incoming)>,
	/// The owning view consumes relayed opens ([`Self::enable_open_routes`]).
	#[cfg(not(target_arch = "wasm32"))]
	open_routes:           bool,
	/// Where control lines this machine's daemon relayed go, for the window
	/// to run (the control source [`Self::enable_control_routes`] made);
	/// `None` until the owning view runs them.
	#[cfg(not(target_arch = "wasm32"))]
	control_calls:         Option<flume::Sender<stencil_harness::control::Request>>,
	/// The owning view starts Tern again when a restart asks
	/// ([`Self::enable_relaunch`]).
	#[cfg(not(target_arch = "wasm32"))]
	relaunches:            bool,
	/// This machine's daemon asked for a restart since the view last
	/// looked ([`Self::take_relaunch`]).
	#[cfg(not(target_arch = "wasm32"))]
	relaunch:              bool,
	/// This machine's daemon said it stops for its user since the view last
	/// looked ([`Self::take_quit`]).
	#[cfg(not(target_arch = "wasm32"))]
	quit:                  bool,
	/// This machine's daemon said it stops for its user: it is not
	/// redialled when it goes, until the window attaches to one again.
	#[cfg(not(target_arch = "wasm32"))]
	stopped:               bool,
	/// What the tray asked this window to show since the view last looked
	/// ([`Self::take_shows`]).
	#[cfg(not(target_arch = "wasm32"))]
	shows:                 Vec<crate::daemon::wire::Show>,
	/// Remote hosts whose own settings say they update automatically, as
	/// their first answer since attaching said
	/// ([`Self::take_auto_updates`]).
	auto_updates:          Vec<hosts::HostId>,
	/// The window has key focus.
	pub window_focused:    bool,
	/// The window draws a split tab one pane at a time, the focused one, as
	/// a zoom would (the phone shell; `view::stage::sync` says so): what
	/// [`Self::drawn`] counts as in sight.
	pub solo:              bool,
	/// The colors programs see ([`Session::set_colors`]).
	colors:                stencil_term::Theme,
	/// Lines of scrollback the panes keep, as told to the daemons
	/// ([`Settings::scrollback_lines`], applied by
	/// [`Self::apply_scrollback`]).
	scrollback:            usize,
	/// Whether shells draw native prompts, as told to the daemons
	/// ([`Settings::native_prompt`], applied by
	/// [`Self::apply_native_prompt`]).
	native_prompt:         bool,
	/// The built-in lenses every screen here runs, with the ones turned off
	/// as told to the daemons ([`Settings::lenses_disabled`], applied by
	/// [`Self::apply_lenses`]).
	lenses:                stencil_lens::Registry,
	/// How Tern-rendered prompts look, as told to the daemons and applied
	/// here ([`Settings::prompt_config`], [`Self::apply_prompt_config`]).
	prompt_config:         stencil_term::PromptConfig,
	/// How Tern-rendered prompts look while the user hovers a choice
	/// ([`Self::preview_prompt`]); `None`: as [`Self::prompt_config`].
	prompt_preview:        Option<stencil_term::PromptConfig>,
	/// The prompt engine of the panes whose programs run in this process.
	prompts:               prompt::Prompts,
	/// Bumped on every change views render.
	pub version:           u64,
	/// Settings stay in memory (headless sessions).
	ephemeral:             bool,
	/// The private home an ephemeral session's programs run in, removed
	/// with the session ([`stencil_login::home`], [`home_dir`],
	/// [`scratch_dir`]).
	#[cfg(unix)]
	private_home:          Option<Arc<stencil_login::home::Home>>,
	/// The window key this window attaches to its hosts' daemons as
	/// (empty: the first window; [`Self::set_window_key`]).
	window_key:            String,
	/// The machines the spaces run on, this one first ([`hosts`]): each
	/// with its daemon client and id block.
	hosts:                 Vec<hosts::Host>,
	/// Connection workers report here.
	#[cfg(not(target_arch = "wasm32"))]
	attempts:              hosts::Attempts,
	/// Remote hosts to reconnect to once the wake exists (a relaunch).
	#[cfg(not(target_arch = "wasm32"))]
	restore:               Option<hosts::Restore>,
	/// Wakes the window when a terminal has output.
	wake:                  Wake,
	/// The window has installed its wake and may start programs.
	wake_ready:            bool,
	/// Routes background results to their owning consumers.
	pub(crate) woken:      Option<Woken>,
	/// A wake to poll after [`BACKLOG_POLL`] is on its way
	/// ([`Self::poll_backlog_later`]).
	#[cfg(not(target_arch = "wasm32"))]
	backlog_poll:          Arc<AtomicBool>,
	/// Where this window started: where tabs start when no pane has a
	/// directory to inherit and no start folder is set ([`Self::local_home`]).
	home:                  PathBuf,
	/// The pane of the tab [`Self::new`] opened, until this machine's daemon
	/// replaces it ([`Self::launch_in`]).
	fresh:                 Option<u64>,
	/// What the launch asked to show ([`Self::launch_in`]): directories and
	/// the commands to run there (`None`: a new tab's block), for this
	/// machine's daemon to give tabs when it replaces the fresh one.
	launch:                Vec<(PathBuf, Option<String>)>,
	/// The tab each space showed last (space id → tab id).
	recent:                HashMap<u64, u64>,
	/// The spaces this window showed, least recently first, each once: the
	/// window goes back to the last of them when the space it shows ends
	/// ([`Self::came_from`]).
	visited:               Vec<u64>,
	/// State of the random space-name generator (fixed for ephemeral
	/// sessions, so headless runs name spaces alike).
	names:                 u64,
	/// A daemon was started at boot; [`Self::set_wake`] connects to it.
	#[cfg(not(target_arch = "wasm32"))]
	daemon_starting:       bool,
	/// This machine's daemon left the window's hello unanswered before the
	/// window had its wake; [`Self::set_wake`] waits for it
	/// ([`Self::wait_for_daemon`]).
	#[cfg(not(target_arch = "wasm32"))]
	daemon_silent:         bool,
	/// This machine's daemon is an older build the user has not yet chosen
	/// to replace or keep ([`Self::replace_daemon`],
	/// [`Self::keep_stale_daemon`]); this machine's panes wait for the answer.
	#[cfg(not(target_arch = "wasm32"))]
	pub stale_daemon:      Option<crate::daemon::client::Stale>,
	/// The build of this machine's attached daemon, as its welcome said
	/// (`None`: a development build; [`Self::daemon_outdated`]).
	#[cfg(not(target_arch = "wasm32"))]
	daemon_build:          Option<String>,
	/// The protocol level of this machine's attached daemon, from its
	/// welcome (0 until attached; [`Self::daemon_outdated`]).
	#[cfg(not(target_arch = "wasm32"))]
	daemon_version:        u32,
	/// This machine's attached daemon process holds another code identity
	/// than this window, as it was when it attached
	/// ([`Self::daemon_other_identity`]).
	#[cfg(target_os = "macos")]
	daemon_stale_identity: bool,
	/// This machine's daemon is not asked for until
	/// [`Self::resume_daemon`] ([`Self::defer_daemon`]); this machine's
	/// panes wait for it.
	#[cfg(not(target_arch = "wasm32"))]
	daemon_deferred:       bool,
	/// Redialling this machine's lost daemon, the window size the structure
	/// keeps, who else is attached to each host ([`attach`]).
	attached:              attach::Attached,
	/// The tab shown at the last change (tab id), for
	/// [`Self::show_previous_tab`].
	shown_tab:             Option<u64>,
	/// The tab shown before it (tab id).
	previous_tab:          Option<u64>,
	/// What panes did out of sight, newest first ([`crate::inbox`]).
	pub inbox:             crate::inbox::Inbox,
	/// The next render plays the melt over the window's last frame
	/// ([`crate::view::melt`]): the current session closed, or the daemon
	/// went away.
	pub melt:              bool,
	/// What programs learn in the surface `hello`
	/// ([`Self::set_surface_view`]).
	surface_env:           stencil_term::SurfaceEnv,
	/// Origin of the surface clock; `None` (ephemeral sessions) keeps it
	/// at 0 so headless runs stay deterministic.
	clock_origin:          Option<Instant>,
	/// The branch and changes of the visible panes' directories
	/// ([`crate::gitinfo`]).
	pub git:               crate::gitinfo::GitInfo,
	/// The pull requests of the branches the visible omp chats work on
	/// ([`crate::pulls`]).
	pub pulls:             crate::pulls::Pulls,
	/// The Files pane's roots, engines and history ([`crate::filetree`]).
	pub files:             crate::filetree::Files,
	/// Reviews' comments and reviewed files per repository
	/// ([`crate::reviews`]).
	pub reviews:           crate::reviews::Reviews,
	/// The repositories git blocks and the Files pane's git tabs show
	/// ([`git`]).
	pub repos:             stencil_git::repos::Repos,
	/// The ACP agents this machine can open chats with ([`crate::agents`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub agents:            crate::agents::Agents,
	/// Bumped when Tern itself may have made or removed a checkout (a
	/// local command finished, a clone or init completed), so answers
	/// cached per directory ([`crate::view::git::focused_root`]) are dropped.
	checkout_epoch:        u64,
	/// Where `tern open` in the panes this process runs reaches the window
	/// (started with the first of them).
	#[cfg(not(target_arch = "wasm32"))]
	opens:                 Option<crate::daemon::open::Listener>,
	/// What happened since the window's plugins last heard, oldest first
	/// ([`crate::plugins::poll`] drains it after the render).
	pub plugin_events:     Vec<crate::plugins::Event>,
	/// The focused pane the last [`crate::plugins::Event::Focus`] named.
	plugin_focus:          Option<u64>,
	/// The panes focused, least recently first (the focused one last):
	/// [`Self::focus_dir`] goes back to the one focus came from.
	focused:               Vec<u64>,
	/// The tabs the user closed, oldest first, to reopen ([`closed`]).
	closed:                Vec<ClosedTab>,
	/// Bumped whenever a host's plugin catalog changes (the palette's block
	/// rows and the plugins' style sheets follow).
	pub plugin_version:    u64,
	/// The icons this window's plugins chose for programs
	/// (`tern.chrome.program_icon`: program key or command name, icon),
	/// first registered first; [`Self::set_plugin_icons`] keeps it.
	pub plugin_icons:      Vec<(String, stencil_tern_icons::Icon)>,
	/// Lens views that arrived before their block ([`plugin`]), retried
	/// on every poll for a while.
	pending_views:         Vec<plugin::PendingView>,
	/// Canvas envelopes waiting for their pane's terminal transport.
	pending_canvas:        Vec<(u64, Vec<u8>)>,
	/// Canvas actions window Lua sent with `cx.session:event`, delivered
	/// like clicks once the call returns ([`crate::plugins::poll`]), with
	/// the canvas as the sender left it (`None`: nothing readable yet).
	#[cfg(not(target_arch = "wasm32"))]
	canvas_actions: Vec<(u64, serde_json::Value, Option<stencil_plugins::block::canvas::Canvas>)>,
	/// What host plugins asked of the window (toasts, opens, copies), with
	/// the pane they came from when known, oldest first
	/// ([`Self::take_plugin_effects`]).
	plugin_effects:        Vec<(Option<u64>, stencil_plugins::effect::Effect)>,
	/// This machine's daemon broadcast its plugin catalog: the window's
	/// plugins reload too, the one named or all when empty
	/// ([`Self::take_window_reload`]).
	window_reload:         Option<String>,
	/// Files `media` nodes named since the last [`Self::take_named_media`],
	/// with their pane, oldest first.
	named_media:           Vec<(u64, stencil_term::NamedMedia)>,
	/// Blocks opened over a pane ([`file::Where::Over`]), each with the
	/// parked pane that goes back into its slot when it closes
	/// ([`Self::open_over`]).
	covers:                Vec<(u64, u64)>,
	/// The glimpse a tab showed at the last [`Self::touch`], to end it
	/// should its tab go without it ([`Self::settle_glimpse`]).
	glimpsed:              Option<u64>,
	/// Where a new block that would split the focused pane, or a new tab,
	/// lands instead: the New tab button and its block strip run a command
	/// with it set (`view::addstrip::open_block`), for a tab of its own after
	/// the last or a pane's side the block was dropped on. Blocks that open
	/// later (after a dialog or a host's answer) still open beside.
	pub landing:           Landing,
	/// The chooser block whose choice is opening: the next block placed
	/// while it has focus takes its place ([`Self::take_choice`]).
	choosing:              Option<u64>,
	/// This machine's home directory ([`home_dir`]) as the environment
	/// named it when the session started: [`Self::place`] names every
	/// shown pane's directory against it each frame, and reading the
	/// environment takes its lock. Nothing changes it under a running
	/// session (what sets `HOME` does so before one starts).
	user_home:             PathBuf,
	/// The host halves of this machine's plugins, run here while no daemon
	/// runs this machine's panes (started with the first pane that runs
	/// here).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	plugins:               Option<plugin::Local>,
	/// What the timers of those host halves read: real time, or in an
	/// ephemeral (headless) session its virtual time, which its frames move
	/// ([`Self::tick_plugin_clock`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	plugin_clock:          Clock,
}

impl Session {
	/// A session with one tab starting in `dir` (its shell starts with
	/// [`Self::set_wake`]). `ephemeral`: never save settings.
	pub fn new(settings: Settings, dir: PathBuf, ephemeral: bool) -> Self {
		let _span = tracing::debug_span!("session_create", ephemeral).entered();
		tracing::info!(ephemeral, "session started");
		// Current before anything asks for the home or builds the
		// environment programs start from.
		#[cfg(unix)]
		let home = if ephemeral {
			match stencil_login::home::Home::new() {
				Ok(home) => {
					let home = Arc::new(home);
					stencil_login::home::enter(&home);
					Some(home)
				},
				Err(error) => {
					tracing::warn!(%error, "cannot make the private home");
					None
				},
			}
		} else {
			None
		};
		let native_surfaces = settings.native_surfaces;
		let command_lenses = settings.command_lenses;
		let native_completion = settings.native_completion;
		let no_tray = !settings.agents_tray;
		let fold_lines = NonZeroU32::new(settings.fold_output_lines);
		let scrollback = settings.scrollback_lines;
		let native_prompt = settings.native_prompt;
		let lenses = stencil_lens::Registry::new(&settings.lenses_disabled);
		let prompt_config = settings.prompt_config();
		let names = if ephemeral {
			NAME_SEED
		} else {
			SystemTime::now()
				.duration_since(UNIX_EPOCH)
				.map_or(NAME_SEED, |d| d.as_nanos().try_into().unwrap_or(NAME_SEED))
		};
		let repos = git::repos(&settings.git, ephemeral);
		let themes = if ephemeral {
			crate::themes::Themes::builtin()
		} else {
			crate::themes::Themes::load(&settings.omp_dir)
		};
		let mut session = Self {
			spaces: vec![Space {
				id:     1,
				name:   String::from(DEFAULT_SPACE),
				key:    webdata::space_key(),
				locked: false,
				folded: false,
				note:   None,
				park:   Park::default(),
			}],
			space: 1,
			tabs: Vec::new(),
			active: 0,
			panes: Vec::new(),
			stage_size: [1.0, 1.0],
			settings,
			themes,
			toasts: Vec::new(),
			clipboard: None,
			primary: None,
			copy_asks: Vec::new(),
			filters: NotificationFilters::default(),
			completions: Vec::new(),
			browser_calls: Vec::new(),
			#[cfg(not(target_arch = "wasm32"))]
			relayed_opens: Vec::new(),
			#[cfg(not(target_arch = "wasm32"))]
			open_routes: false,
			#[cfg(not(target_arch = "wasm32"))]
			control_calls: None,
			#[cfg(not(target_arch = "wasm32"))]
			relaunches: false,
			#[cfg(not(target_arch = "wasm32"))]
			relaunch: false,
			#[cfg(not(target_arch = "wasm32"))]
			quit: false,
			#[cfg(not(target_arch = "wasm32"))]
			stopped: false,
			#[cfg(not(target_arch = "wasm32"))]
			shows: Vec::new(),
			auto_updates: Vec::new(),
			window_focused: true,
			solo: false,
			colors: stencil_term::Theme::default(),
			scrollback,
			native_prompt,
			lenses: lenses.clone(),
			prompt_config,
			prompt_preview: None,
			prompts: prompt::Prompts::default(),
			version: 0,
			ephemeral,
			#[cfg(unix)]
			private_home: home,
			window_key: String::new(),
			hosts: vec![hosts::Host::local(2, lenses)],
			#[cfg(not(target_arch = "wasm32"))]
			attempts: hosts::Attempts::default(),
			#[cfg(not(target_arch = "wasm32"))]
			restore: None,
			wake: Wake::Noop,
			wake_ready: false,
			woken: None,
			#[cfg(not(target_arch = "wasm32"))]
			backlog_poll: Arc::default(),
			home: dir,
			fresh: None,
			launch: Vec::new(),
			recent: HashMap::new(),
			visited: Vec::new(),
			names,
			#[cfg(not(target_arch = "wasm32"))]
			daemon_starting: false,
			#[cfg(not(target_arch = "wasm32"))]
			daemon_silent: false,
			#[cfg(not(target_arch = "wasm32"))]
			stale_daemon: None,
			#[cfg(not(target_arch = "wasm32"))]
			daemon_build: None,
			#[cfg(not(target_arch = "wasm32"))]
			daemon_version: 0,
			#[cfg(target_os = "macos")]
			daemon_stale_identity: false,
			#[cfg(not(target_arch = "wasm32"))]
			daemon_deferred: false,
			attached: attach::Attached::default(),
			shown_tab: None,
			previous_tab: None,
			inbox: crate::inbox::Inbox::new(!ephemeral),
			melt: false,
			surface_env: stencil_term::SurfaceEnv {
				enabled: native_surfaces,
				dark: true,
				reduce_motion: false,
				// The system's clock, read once; headless runs keep 24-hour so
				// they stay deterministic.
				hour12: !ephemeral && stencil_platform::hour12().unwrap_or(false),
				lenses: command_lenses,
				complete: native_completion,
				fold_lines,
				no_tray,
			},
			clock_origin: (!ephemeral).then(Instant::now),
			git: crate::gitinfo::GitInfo::default(),
			pulls: crate::pulls::Pulls::default(),
			files: crate::filetree::Files::new(ephemeral),
			reviews: crate::reviews::Reviews::new(if ephemeral {
				None
			} else {
				crate::settings::config_dir().map(|dir| dir.join("reviews"))
			}),
			repos,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			agents: crate::agents::Agents::default(),
			checkout_epoch: 0,
			#[cfg(not(target_arch = "wasm32"))]
			opens: None,
			plugin_events: Vec::new(),
			plugin_focus: None,
			focused: Vec::new(),
			closed: Vec::new(),
			plugin_version: 0,
			plugin_icons: Vec::new(),
			pending_views: Vec::new(),
			pending_canvas: Vec::new(),
			#[cfg(not(target_arch = "wasm32"))]
			canvas_actions: Vec::new(),
			plugin_effects: Vec::new(),
			window_reload: None,
			named_media: Vec::new(),
			covers: Vec::new(),
			glimpsed: None,
			landing: Landing::Beside,
			choosing: None,
			user_home: home_dir(),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			plugins: None,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			plugin_clock: if ephemeral {
				Clock::manual()
			} else {
				Clock::default()
			},
		};
		session.new_tab();
		session.fresh = session.focus_id();
		session
	}

	/// Shows what the launch asked for: a tab in `cwd` running `command`
	/// (`None`: what [`Settings::new_blocks`] says) — a path argument, the
	/// folder a file manager started Tern in, `-e COMMAND`, a folder the
	/// system opened with Tern.
	///
	/// While the window launches, the fresh tab [`Self::new`] opened takes
	/// the first of them, so the launch shows one tab, not that and another
	/// (later ones open tabs beside it); should this machine's daemon
	/// replace it with the sessions it kept, their tabs open among them.
	/// Afterwards it opens a tab.
	pub fn launch_in(&mut self, cwd: PathBuf, command: Option<String>) {
		let fresh = self.fresh.and_then(|id| {
			self
				.panes
				.iter_mut()
				.find(|p| p.id == id && p.term.is_none() && p.exited.is_none() && p.error.is_none())
		});
		let mut chooser = None;
		match fresh {
			Some(pane) if self.launch.is_empty() => {
				pane.cwd.clone_from(&cwd);
				if command.is_some() {
					if pane.is_chooser() {
						chooser = Some(pane.id);
					} else {
						pane.command.clone_from(&command);
					}
				}
			},
			Some(_) => self.open_launch(self.space, cwd.clone(), command.clone()),
			None => return self.open_launch(self.space, cwd, command),
		}
		// A command names its block: the chooser the fresh tab opened (new
		// tabs ask) gives its place to it, the fresh tab's now.
		if let Some(old) = chooser {
			let new = self.add_block(cwd.clone(), command.clone(), None);
			self.swap_pane(old, new);
			self.fresh = Some(new);
		}
		self.launch.push((cwd, command));
	}

	/// Whether the window has installed its wake.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) const fn wake_ready(&self) -> bool {
		self.wake_ready
	}

	/// Installs source routes on this session and its attached clients.
	pub(crate) fn set_woken(&mut self, woken: Woken) {
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.set_woken(woken.clone());
		}
		self.repos.set_wake(woken.tagged(Source::Git));
		self.woken = Some(woken);
	}

	/// Routes terminal output wakes to `wake` and starts every pane waiting
	/// for it.
	pub fn set_wake(&mut self, wake: Wake) {
		let wake = self
			.woken
			.as_ref()
			.map_or(wake, |woken| woken.tagged(Source::Session));
		#[cfg(not(target_arch = "wasm32"))]
		self.finish_attach();
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			if let Some(woken) = &self.woken {
				client.set_woken(woken.clone());
			} else {
				client.set_wake(wake.clone());
			}
		}
		let git_wake = self
			.woken
			.as_ref()
			.map_or_else(|| wake.clone(), |woken| woken.tagged(Source::Git));
		#[cfg(not(target_arch = "wasm32"))]
		self.git.start(git_wake.clone());
		// Headless sessions ask GitHub nothing, so their output does not
		// depend on this machine's `gh`.
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		if !self.ephemeral {
			self.pulls.start(git_wake.clone());
		}
		self.repos.set_wake(git_wake);
		self.themes.watch(wake.clone());
		// Headless sessions list no agents, so their output does not depend
		// on this machine.
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		if !self.ephemeral {
			self.agents.start(wake.clone(), &self.settings.agents);
		}
		self.wake = wake;
		self.wake_ready = true;
		#[cfg(not(target_arch = "wasm32"))]
		if std::mem::take(&mut self.daemon_silent) {
			self.wait_for_daemon();
		}
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(restore) = self.restore.take()
			&& self.settings.reconnect_hosts
		{
			self.restore_hosts(restore);
		}
		self.start_waiting();
	}

	/// Starts every program pane that has not started yet. One whose daemon
	/// runs it, its screen still to come, is no such pane: starting it would
	/// end its program there. It waits for its screen
	/// ([`Session::restore_screens`]), or starts here should the daemon
	/// say it runs it no more ([`Session::start_gone`]).
	fn start_waiting(&mut self) {
		let waiting: Vec<u64> = self
			.panes
			.iter()
			.filter(|p| p.term.is_none() && p.body.is_program() && p.alive())
			.map(|p| p.id)
			.collect();
		for id in waiting {
			if self.screen_due(id) {
				self.attached.deferred.insert(id);
			} else {
				self.start(id);
			}
		}
	}

	/// iOS, where no daemon runs on the device: the remote hosts the last
	/// launch used reconnect once the wake exists ([`Self::set_wake`]), the
	/// first of them shown.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	pub fn remote_only(&mut self) {
		self.restore.get_or_insert_default();
	}

	/// A fresh id on the current space's host.
	fn id(&mut self) -> u64 {
		self.id_on(self.current_host())
	}

	/// Takes `icons` as the window plugins' program icons
	/// ([`Self::plugin_icons`]); a change redraws the views that show
	/// programs' icons.
	pub fn set_plugin_icons(&mut self, icons: Vec<(String, stencil_tern_icons::Icon)>) {
		if self.plugin_icons != icons {
			self.plugin_icons = icons;
			self.touch();
		}
	}

	/// The icon a plugin (`tern.chrome.program_icon`) or the
	/// `program_icons` setting chose for pane `pane`'s program `program`
	/// over its own ([`crate::program::chosen_icon`]).
	pub fn program_icon(
		&self,
		pane: &Pane,
		program: crate::program::Program,
	) -> Option<stencil_tern_icons::Icon> {
		if self.plugin_icons.is_empty() && self.settings.program_icons.is_empty() {
			return None;
		}
		crate::program::chosen_icon(
			&self.plugin_icons,
			&self.settings.program_icons,
			program,
			pane.command_word(),
		)
	}

	/// Marks a change for the views and notes a newly shown tab (and the
	/// space its host shows).
	fn touch(&mut self) {
		self.settle_glimpse();
		#[cfg(debug_assertions)]
		self.check_pips();
		self.version += 1;
		self.note_host_space();
		let panes = &self.panes;
		self
			.inbox
			.retain_panes(|id| panes.iter().any(|p| p.id == id));
		for space in &mut self.spaces {
			space.park.retain(|id| panes.iter().any(|p| p.id == id));
		}
		self.focused.retain(|&id| panes.iter().any(|p| p.id == id));
		if let Some(focus) = self.tab().map(|t| t.focus)
			&& self.focused.last() != Some(&focus)
		{
			self.focused.retain(|&id| id != focus);
			self.focused.push(focus);
		}
		let shown = self.tab().map(|t| t.id);
		if shown != self.shown_tab {
			if self.shown_tab.is_some() {
				self.previous_tab = self.shown_tab;
			}
			self.shown_tab = shown;
		}
		let spaces = &self.spaces;
		self.visited.retain(|id| spaces.iter().any(|s| s.id == *id));
		if self.visited.last() != Some(&self.space) {
			let space = self.space;
			self.visited.retain(|&id| id != space);
			self.visited.push(space);
		}
		let focus = self.tab().map(|t| (t.focus, t.id));
		if focus.map(|(pane, _)| pane) != self.plugin_focus {
			self.plugin_focus = focus.map(|(pane, _)| pane);
			if let Some((pane, tab)) = focus {
				self
					.plugin_events
					.push(crate::plugins::Event::Focus { pane, tab });
			}
		}
	}

	// ------------------------------------------------------------- lookups

	/// The active tab (`None` when the current space has none).
	pub fn tab(&self) -> Option<&Tab> {
		self.tabs.get(self.active).filter(|t| t.space == self.space)
	}

	/// Whether the window draws pane `id`: a block of the active tab
	/// ([`Tab::visible`]); where the window shows a split one pane at a time
	/// ([`Self::solo`]), only the focused leaf, the `PiPs` over it and the
	/// glimpse.
	fn drawn(&self, id: u64) -> bool {
		self.tab().is_some_and(|tab| {
			let leaf = tab.pip(id).map_or(id, |p| p.owner);
			tab.visible().contains(&id)
				&& (!self.solo
					|| leaf == tab.focused_leaf()
					|| tab.glimpse.is_some_and(|g| g.pane == id))
		})
	}

	/// The active tab, mutably.
	fn tab_mut(&mut self) -> Option<&mut Tab> {
		let space = self.space;
		self.tabs.get_mut(self.active).filter(|t| t.space == space)
	}

	/// Pane `id`.
	pub fn pane(&self, id: u64) -> Option<&Pane> {
		self.panes.iter().find(|p| p.id == id)
	}

	/// Pane `id`, mutably.
	pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
		self.panes.iter_mut().find(|p| p.id == id)
	}

	/// The active tab's focused pane.
	pub fn focused(&self) -> Option<&Pane> {
		self.tab().and_then(|t| self.pane(t.focus))
	}

	/// The active tab's focused pane id.
	pub fn focus_id(&self) -> Option<u64> {
		self.tab().map(|t| t.focus)
	}

	/// The git summary of pane `id`'s directory, when it is known and a
	/// git checkout on this machine.
	pub fn git_of(&self, id: u64) -> Option<&crate::gitinfo::Summary> {
		self
			.pane(id)
			.and_then(|p| self.checkout(p))
			.map(|c| &c.summary)
	}

	/// What pane `pane`'s directory shows as a git checkout, when it is
	/// known and on this machine (never a Carly block's: it names no
	/// directory).
	fn checkout(&self, pane: &Pane) -> Option<&crate::gitinfo::Checkout> {
		(hosts::host_of(pane.id) == hosts::LOCAL && !pane.is_carly())
			.then(|| self.git.get(&pane.cwd))
			.flatten()
	}

	/// How the window names pane `pane`'s directory ([`place::Place`]): by
	/// its linked worktree's project once its checkout is read. A Carly
	/// block is nowhere: she works across the window.
	pub fn place(&self, pane: &Pane) -> place::Place {
		if pane.is_carly() {
			return place::Place::default();
		}
		place::Place::of(&pane.cwd, &self.user_home, self.checkout(pane))
	}

	/// Tells the pull request reader ([`crate::pulls`]) which branches the
	/// omp chats on screen work on: those of the active tab's visible panes
	/// on this machine showing an omp surface in a known checkout; and the
	/// branch a visible review's repository on this machine is on (its
	/// root), which it can review as that pull request.
	pub fn watch_pulls(&mut self) {
		let keys = self
			.tab()
			.map_or_default(Tab::visible)
			.into_iter()
			.filter_map(|id| {
				let pane = self.pane(id)?;
				if let Some(block) = pane.git().filter(|g| g.review) {
					if hosts::host_of(id) != hosts::LOCAL {
						return None;
					}
					let root = stencil_git::repos::Place::local(block.root.clone());
					let branch = self.repos.get(&root)?.snap.head.branch()?.to_owned();
					return Some((block.root.clone(), branch));
				}
				if !pane.shows_omp() {
					return None;
				}
				let branch = self.checkout(pane)?.summary.branch.clone()?;
				Some((pane.cwd.clone(), branch))
			})
			.collect();
		self.pulls.watch(keys);
	}

	/// Tells the git reader which directories are on screen: those of the
	/// active tab's visible panes on this machine.
	pub fn watch_git(&mut self) {
		let dirs = self
			.tab()
			.map_or_default(Tab::visible)
			.into_iter()
			.filter(|&id| hosts::host_of(id) == hosts::LOCAL)
			.filter_map(|id| {
				self
					.pane(id)
					.filter(|p| !p.is_carly())
					.map(|p| p.cwd.clone())
			})
			.collect();
		self.git.watch(dirs);
	}

	/// The index of the tab holding pane `id`.
	pub fn tab_of(&self, id: u64) -> Option<usize> {
		self.tabs.iter().position(|t| t.holds(id))
	}

	/// The space of the tab holding pane `id`, or of the deck it is parked
	/// in.
	pub fn pane_space(&self, id: u64) -> Option<u64> {
		self
			.tab_of(id)
			.map(|at| self.tabs[at].space)
			.or_else(|| self.parked_in(id))
	}

	/// Whether space `id` is locked against closing ([`Space::locked`]).
	pub fn is_locked(&self, id: u64) -> bool {
		self.spaces.iter().any(|s| s.id == id && s.locked)
	}

	/// Folds (or unfolds) space `id`'s group in the vertical tab list.
	pub fn set_folded(&mut self, id: u64, folded: bool) {
		if let Some(space) = self
			.spaces
			.iter_mut()
			.find(|s| s.id == id && s.folded != folded)
		{
			space.folded = folded;
			self.touch();
		}
	}

	/// Folds (or unfolds) every space's group in the vertical tab list.
	pub fn set_all_folded(&mut self, folded: bool) {
		let mut changed = false;
		for space in &mut self.spaces {
			changed |= space.folded != folded;
			space.folded = folded;
		}
		if changed {
			self.touch();
		}
	}

	/// Locks (or unlocks) space `id` against closing.
	pub fn set_locked(&mut self, id: u64, locked: bool) {
		if let Some(space) = self
			.spaces
			.iter_mut()
			.find(|s| s.id == id && s.locked != locked)
		{
			space.locked = locked;
			self.touch();
		}
	}

	/// What to call tab `tab`: its name, else its [focused
	/// leaf](Tab::focused_leaf)'s label (a focused `PiP` never names it).
	pub fn tab_title(&self, tab: &Tab) -> String {
		tab.name
			.clone()
			.or_else(|| self.pane(tab.focused_leaf()).map(Pane::label))
			.unwrap_or_default()
	}

	/// [`Self::tab_title`] as a window title puts it: its name, else its
	/// focused leaf's [`Pane::caption`] (the studio layout).
	pub fn tab_caption(&self, tab: &Tab) -> String {
		tab.name
			.clone()
			.or_else(|| {
				self
					.pane(tab.focused_leaf())
					.map(|p| p.caption(&self.place(p).label))
			})
			.unwrap_or_default()
	}

	/// The labels of tab `tab`'s blocks its [title](Self::tab_title) leaves
	/// out, in reading order ([`Tab::blocks`]): all but its focused leaf, or
	/// all of them once it has a name. Its tooltip lists them under the title.
	pub fn tab_rest(&self, tab: &Tab) -> Vec<String> {
		let lead = tab.name.is_none().then(|| tab.focused_leaf());
		tab.blocks()
			.into_iter()
			.filter(|&id| Some(id) != lead)
			.filter_map(|id| self.pane(id))
			.map(Pane::label)
			.collect()
	}

	/// The first unseen alert among tab `tab`'s panes.
	pub fn tab_alert(&self, tab: &Tab) -> Option<Alert> {
		tab.blocks()
			.iter()
			.filter_map(|&id| self.pane(id))
			.find_map(|p| p.alert)
	}

	/// Whether any of tab `tab`'s panes is [busy](Pane::busy).
	pub fn tab_busy(&self, tab: &Tab) -> bool {
		tab.blocks()
			.iter()
			.any(|&id| self.pane(id).is_some_and(Pane::busy))
	}

	/// The user's home for an explicit `~` path (remote `~` is daemon-expanded).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn shell_home(host: hosts::HostId) -> PathBuf {
		if hosts::on_this_machine(host) {
			home_dir()
		} else {
			hosts::remote_home()
		}
	}

	/// Where a new pane starts: the focused pane's directory, else
	/// [`Self::local_home`] (the remote user's home on a remote host).
	pub(crate) fn start_dir(&self) -> PathBuf {
		match self.focused() {
			Some(pane) => pane.cwd.clone(),
			None if self.current_host() == hosts::LOCAL => self.local_home(),
			None => hosts::remote_home(),
		}
	}

	/// Where a pane on this machine starts with no directory to inherit:
	/// the start folder ([`Settings::start_folder`]) once one is set, else
	/// where this window started (home, unless a launch named a folder).
	fn local_home(&self) -> PathBuf {
		if self.settings.start_folder.trim().is_empty() {
			self.home.clone()
		} else {
			self.settings.start_folder_dir()
		}
	}

	// ------------------------------------------------------------- panes

	/// What a `kind` block runs through the login shell: `None` for a shell
	/// (and for an agent while [`Settings::agent_command`] is blank).
	fn command(&self, kind: BlockKind) -> Option<String> {
		match kind {
			BlockKind::Shell => None,
			BlockKind::Agent => Some(self.settings.agent_command.trim())
				.filter(|c| !c.is_empty())
				.map(str::to_owned),
		}
	}

	/// Adds a block in `cwd` running `command` (`None`: the shell), bound
	/// for tab `into` ([`Self::add_pane_on`]), and starts it (once the wake
	/// exists).
	fn add_block(&mut self, cwd: PathBuf, command: Option<String>, into: Option<usize>) -> u64 {
		self.add_block_on(self.current_host(), cwd, command, into)
	}

	/// Adds what a new tab or split opens by [`Settings::new_blocks`] on host
	/// `host` in `cwd`, bound for tab `into` ([`Self::add_pane_on`]): a
	/// shell or agent block, or a chooser asking which block to open
	/// ([`chooser`]).
	fn add_new_block(&mut self, host: hosts::HostId, cwd: PathBuf, into: Option<usize>) -> u64 {
		match self.settings.new_blocks.kind() {
			Some(kind) => {
				let command = self.command(kind);
				self.add_block_on(host, cwd, command, into)
			},
			None => self.add_chooser(host, cwd),
		}
	}

	/// [`Self::add_block`] on host `host`.
	fn add_block_on(
		&mut self,
		host: hosts::HostId,
		cwd: PathBuf,
		command: Option<String>,
		into: Option<usize>,
	) -> u64 {
		self.add_pane_on(host, cwd, command, None, into)
	}

	/// Adds a block on host `host` in `cwd` running `command` (`None`: the
	/// shell), or plugin block `plugin` when given, and starts it (once the
	/// wake exists) under the resource ceilings of tab `into` (an index),
	/// where the caller puts it next; `None`: a tab of its own, which has
	/// none.
	fn add_pane_on(
		&mut self,
		host: hosts::HostId,
		cwd: PathBuf,
		command: Option<String>,
		plugin: Option<PluginPane>,
		into: Option<usize>,
	) -> u64 {
		let id = self.id_on(host);
		tracing::debug!(id, host, path = %cwd.display(), "pane created");
		self.push_pane(Pane { plugin, ..Pane::new(id, cwd, command) });
		if self.wake_ready {
			let limits = into.and_then(|at| self.tab_limits(at));
			self.start_in(id, limits);
		}
		id
	}

	/// Adds new block `pane` (not yet in a tab; the caller puts it there
	/// next) and tells plugins ([`Self::created`]).
	fn push_pane(&mut self, pane: Pane) {
		self.created(pane.id);
		self.panes.push(pane);
	}

	/// Tells plugins new block `id` exists (`pane_created`), whatever its
	/// kind: every block that ends with `pane_closed` starts with this.
	fn created(&mut self, id: u64) {
		self
			.plugin_events
			.push(crate::plugins::Event::PaneCreated { pane: id });
	}

	/// The resource ceilings tab `at`'s panes start under, as its host
	/// knows the tab; `None` when it has none.
	fn tab_limits(&self, at: usize) -> Option<TabLimits> {
		let tab = self.tabs.get(at)?;
		tab.limits.of_tab(hosts::native(tab.id))
	}

	/// Starts pane `id`'s program as [`Self::start_in`] does, under the
	/// resource ceilings of the tab holding it.
	fn start(&mut self, id: u64) {
		let limits = self.tab_of(id).and_then(|at| self.tab_limits(at));
		self.start_in(id, limits);
	}

	/// Starts pane `id`'s program in its directory: in its host's daemon
	/// when attached, else here (a remote host's pane waits for its host;
	/// a browser tab runs nothing of its own); in the sandbox `limits`
	/// names, when it names one. A daemon that would start it unconfined
	/// (one before [`crate::daemon::wire::LIMITS_LEVEL`]) starts nothing:
	/// the pane says why.
	fn start_in(&mut self, id: u64, limits: Option<TabLimits>) {
		if !self.wake_ready {
			return;
		}
		let colors = self.colors;
		let scrollback = self.scrollback;
		let surfaces = self.surface_env;
		let prompt = self.settings.prompt();
		let host = hosts::host_of(id);
		let here = hosts::on_this_machine(host);
		// Where this machine's panes run waits on the stale daemon's answer,
		// on a deferred daemon and on a silent one.
		#[cfg(not(target_arch = "wasm32"))]
		if here && (self.stale_daemon.is_some() || self.daemon_deferred || self.awaiting_daemon()) {
			return;
		}
		let daemon = self
			.hosts
			.iter()
			.find(|h| h.id == host)
			.and_then(|h| h.client.as_ref());
		let lenses = self.host_lenses(host);
		let unreachable = !here && daemon.is_none();
		let name = self.host(host).map_or_default(|h| h.name.clone());
		// The shell setting names a program on this machine.
		let program = self.settings.shell_program();
		let expected = self
			.pane(id)
			.and_then(|p| self.expected_shell_bar(prompt, host, &p.cwd));
		let (cols, rows) = self.start_size(id);
		let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) else {
			return;
		};
		// iOS runs no programs of its own: this device's panes wait for a host.
		#[cfg(any(target_os = "ios", target_os = "android"))]
		if host == hosts::LOCAL {
			let keys = crate::view::keymap::shown_label(&crate::view::keymap::Action::Run(
				crate::view::commands::Command::AddRemoteHost,
			));
			let base = "Shells run on your hosts: add a machine running `tern remote serve`";
			pane.error = Some(if keys.is_empty() {
				base.to_owned()
			} else {
				format!("{base} ({keys})")
			});
			return;
		}
		if unreachable {
			pane.error = Some(format!("Not connected to {name}"));
			return;
		}
		// A block runs no program to confine.
		let limits = limits.filter(|_| pane.plugin.is_none());
		if limits.is_some()
			&& let Some(daemon) = daemon
			&& !daemon.runs_limits()
		{
			pane.error = Some(if here {
				String::from(
					"This tab's resource limits need a newer session daemon: run Restart session daemon",
				)
			} else {
				let old = crate::view::hosts::too_old(&name, "run this tab under its resource limits");
				format!("{}. {}", old.title, old.detail)
			});
			return;
		}
		// A remote directory is the remote daemon's to resolve.
		let cwd = if !here || pane.cwd.is_dir() {
			pane.cwd.clone()
		} else {
			home_dir()
		};
		// A remote shell is the host's (its Shell setting, else the remote
		// account's login shell): an empty program, which that host's
		// daemon resolves and starts with its login flags.
		let program = if here { program } else { String::new() };
		let args = pane.args(&program);
		// A shell block's first prompt shows at once and takes what is typed
		// before the shell is up.
		let shell = pane.command.is_none() && pane.plugin.is_none();
		if let Some(daemon) = daemon {
			let spawn = crate::daemon::wire::Spawn {
				pane: hosts::native(id),
				cwd: stencil_files::proto::path_string(&cwd),
				program,
				args,
				cols,
				rows,
				theme: Some(Box::new(colors)),
				keep_open: false,
				prompt,
				plugin: pane
					.plugin
					.as_ref()
					.map(|p| crate::daemon::wire::PluginLaunch {
						kind:  p.kind.clone(),
						args:  p.args.clone(),
						state: None,
					}),
				limits,
			};
			daemon.surfaces(surfaces);
			let mut term = daemon.spawn(spawn, profile::config(colors, scrollback, lenses));
			if shell {
				if let Some(bar) = expected {
					term.screen_mut().expect_shell_bar(bar);
				}
				term.expect_prompt();
			}
			pane.term = Some(term);
			pane.ended = None;
			pane.error = None;
			// A browser tab has nothing after: it spawns through the daemon only.
			#[cfg(not(target_arch = "wasm32"))]
			return;
		}
		#[cfg(not(target_arch = "wasm32"))]
		self.spawn_here(id, &program, &args, &cwd, limits);
	}

	/// The bar a shell starting in `cwd` on host `host` is expected to bring
	/// with its first prompt, when its prompt is native in `prompt`: in
	/// [`PromptStyle::Imported`] (the shell's own powerlevel10k bar), the
	/// one a prompt of another of the host's panes showed there in a fresh
	/// shell's state ([`stencil_term::Screen::fresh_prompt_bar`]), which the
	/// new pane shows at once instead of waiting for the shell's startup
	/// files.
	fn expected_shell_bar(
		&self,
		prompt: Option<PromptStyle>,
		host: hosts::HostId,
		cwd: &Path,
	) -> Option<Arc<PromptBar>> {
		if prompt != Some(PromptStyle::Imported) {
			return None;
		}
		self
			.panes
			.iter()
			.filter(|p| hosts::host_of(p.id) == host)
			.filter_map(|p| p.term.as_ref()?.screen().fresh_prompt_bar())
			.find(|(dir, _)| Path::new(dir) == cwd)
			.map(|(_, bar)| Arc::clone(bar))
	}

	/// The size pane `id`'s program starts at until its view tells it the
	/// pane's own: half the focused pane's each way (no more than a split of
	/// it or a tab gets), else 80×24. Never wider than the pane: a shell that
	/// draws its first prompt before it hears of the pane pads zsh's
	/// `PROMPT_SP` mark to the width it knows, and a wider one wraps it onto
	/// a line of its own.
	fn start_size(&self, id: u64) -> (u16, u16) {
		self
			.focused()
			.filter(|p| p.id != id)
			.and_then(|p| p.term.as_ref())
			.map_or((80, 24), |term| {
				let screen = term.screen();
				((screen.cols() / 2).max(1), (screen.rows() / 2).max(1))
			})
	}

	/// Starts pane `id`'s `program` with `args` in `cwd` on a pseudoterminal
	/// of this process (no daemon: headless sessions, a window whose daemon
	/// is unavailable), in its tab's sandbox when `limits` names one.
	#[cfg(not(target_arch = "wasm32"))]
	fn spawn_here(
		&mut self,
		id: u64,
		program: &str,
		args: &[String],
		cwd: &Path,
		limits: Option<TabLimits>,
	) {
		let _span = tracing::debug_span!("pane_spawn", id, program, path = %cwd.display()).entered();
		let wake = self.wake.clone();
		let (cols, rows) = self.start_size(id);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		if let Some(plugin) = self.pane(id).and_then(|p| p.plugin.clone()) {
			self.start_block_here(id, &plugin, cwd);
			return;
		}
		let surfaces = self.surface_env;
		let mut env = self.open_env(id);
		env.push(profile::blob_dir_var());
		env.extend(crate::settings::pane_vars(
			self.settings.command_lenses,
			self.settings.native_completion,
		));
		env.push(crate::settings::acp_var(&self.settings.agents));
		let native = self.settings.prompt();
		let expected = self.expected_shell_bar(native, hosts::host_of(id), cwd);
		// A native prompt's bar is computed here, in the style shown now:
		// its shell reports what the engine's segments read and follows
		// its control file.
		let shown = native.map(|_| self.shown_prompt().clone());
		if let Some(config) = &shown {
			env.extend(self.prompts.prepare(id, config));
		}
		let (mut program, mut args, mut cwd) = (program.to_owned(), args.to_vec(), cwd.to_path_buf());
		// This process's panes share each tab's sandbox.
		let scope = format!("window-{}", std::process::id());
		let sandbox = match crate::limits::confine(limits.as_ref(), &scope) {
			Ok(sandbox) => sandbox,
			Err(error) => {
				let pane = self.panes.iter_mut().find(|p| p.id == id);
				if let Some(pane) = pane {
					pane.error = Some(error);
				}
				return;
			},
		};
		self.filter_spawn_here(&mut program, &mut args, &mut cwd, &mut env);
		let lenses = self.lenses_here(id);
		let (program, cwd) = (program.as_str(), cwd.as_path());
		let run = crate::daemon::own_acp(program, &args);
		let args: Vec<&str> = run
			.as_ref()
			.unwrap_or(&args)
			.iter()
			.map(String::as_str)
			.collect();
		let base_env = stencil_login::env::pane(program, &args);
		// Tern's omp, once installed, is the `omp` every pane runs.
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		crate::managed::pane_path(&mut env, base_env.as_deref());
		let launcher: Vec<&str> = sandbox.iter().map(String::as_str).collect();
		let options = SpawnOptions {
			program,
			args: &args,
			launcher: &launcher,
			cwd,
			cols,
			rows,
			config: profile::config(self.colors, self.scrollback, lenses),
			shell_integration: native
				.map_or(ShellIntegration::Enabled, ShellIntegration::NativePrompt),
			base_env: base_env.as_deref(),
			env: &env,
		};
		let engine_wake = wake.clone();
		let spawned = Terminal::spawn_with(options, wake);
		let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) else {
			return;
		};
		match spawned {
			Ok(mut term) => {
				term.screen_mut().set_surface_env(surfaces);
				if let Some(config) = &shown {
					term.screen_mut().set_prompt_config(config.clone());
					self.prompts.open(engine_wake, id, config, cwd);
				}
				// A shell block's first prompt shows at once and takes what is
				// typed before the shell is up.
				if pane.command.is_none() {
					if let Some(bar) = expected {
						term.screen_mut().expect_shell_bar(bar);
					}
					term.expect_prompt();
				}
				pane.term = Some(term);
				pane.ended = None;
				pane.error = None;
				self.sync_panes_here();
			},
			Err(error) => {
				tracing::error!(id, program, error = %error, "cannot start pane program");
				self.prompts.close(id);
				let text = error.to_string();
				pane.error = Some(text.clone());
				self.toasts.push(Toast {
					level: ToastLevel::Error,
					text:  String::from("Could not start the shell"),
					sub:   text,
					pane:  Some(id),
				});
			},
		}
	}

	/// Opens a tab with one pane where [`Settings::new_tabs`] says: the
	/// focused pane's directory, or home.
	pub fn new_tab(&mut self) {
		let cwd = self.tab_dir();
		self.new_tab_in(cwd);
	}

	/// Where a new tab starts by [`Settings::new_tabs`]: the focused pane's
	/// directory, or the start folder.
	fn tab_dir(&self) -> PathBuf {
		match self.settings.new_tabs {
			// omp's session worktrees go when their session ends: start at
			// the main checkout, where the next omp makes its own.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			TabDir::Focused if self.current_host() == hosts::LOCAL => {
				crate::omp::worktree::new_tab_dir(self.start_dir())
			},
			TabDir::Focused => self.start_dir(),
			TabDir::Home if self.current_host() == hosts::LOCAL => self.local_home(),
			TabDir::Home => hosts::remote_home(),
		}
	}

	/// Opens a tab in the current space with one pane running `launch` (in
	/// [`Self::new_tab`]'s directory unless it names one), and makes it
	/// active; returns the pane. `None` when `launch` names a block type its
	/// host lacks.
	pub fn new_tab_with(&mut self, launch: Launch) -> Option<u64> {
		let host = hosts::host_of(self.space);
		let plugin = match launch.block {
			Some(b) => Some(self.plugin_pane(host, &b.kind, b.args)?),
			None => None,
		};
		let cwd = launch.cwd.unwrap_or_else(|| self.tab_dir());
		let pane = self.add_pane_on(host, cwd, launch.command, plugin, None);
		self.open_split(None, pane, Axis::Row);
		Some(pane)
	}

	/// Splits pane `target` (a `PiP`: the leaf it floats over) with a new
	/// pane on its `dir` side running `launch` (in `target`'s directory
	/// unless it names one), on `target`'s host; the new pane takes its
	/// tab's focus. `None` when `target` is in no tab, or `launch` names a
	/// block type its host lacks.
	pub fn split_at(&mut self, target: u64, dir: Dir, launch: Launch) -> Option<u64> {
		let target = self.pip(target).map_or(target, |p| p.owner);
		let at = self.tab_of(target)?;
		let cwd = match launch.cwd {
			Some(cwd) => cwd,
			None => self.pane(target)?.cwd.clone(),
		};
		let host = hosts::host_of(target);
		let plugin = match launch.block {
			Some(b) => Some(self.plugin_pane(host, &b.kind, b.args)?),
			None => None,
		};
		let pane = self.add_pane_on(host, cwd, launch.command, plugin, Some(at));
		let split = self.id_on(host);
		let tab = &mut self.tabs[at];
		tab.root.insert(target, pane, split, dir);
		tab.focus = pane;
		tab.zoomed = false;
		self.touch();
		Some(pane)
	}

	/// Places a newly added, untiled block in a `PiP` over the focused leaf.
	/// Returns `None` without changing layout when there is no owner.
	pub(super) fn open_pip(&mut self, id: u64) -> Option<u64> {
		let owner = self.tab()?.focused_leaf();
		if hosts::host_of(owner) != hosts::host_of(id) {
			return None;
		}
		let at = self.panes.iter().position(|pane| pane.id == id)?;
		let pane = self.panes.remove(at);
		let id = self.new_pip(pane, owner, None)?;
		self.focus(id);
		Some(id)
	}

	/// Moves pane `pane`'s nearest divider toward `dir` by `step` (a
	/// fraction of its split's area), every pane keeping `floor`; false
	/// when no split on its path runs that way.
	pub fn resize_pane(&mut self, pane: u64, dir: Dir, step: f32, floor: Floor) -> bool {
		let Some(at) = self.tab_of(pane) else {
			return false;
		};
		let moved = self.tabs[at].root.resize(pane, dir, step, floor);
		if moved {
			self.touch();
		}
		moved
	}

	/// Gives pane `pane` `share` (0 to 1) of the split it is a direct child
	/// of, every pane keeping `floor`; false when no split holds it directly.
	pub fn set_share(&mut self, pane: u64, share: f32, floor: Floor) -> bool {
		let Some(at) = self.tab_of(pane) else {
			return false;
		};
		let set = self.tabs[at].root.set_share(pane, share, floor);
		if set {
			self.touch();
		}
		set
	}

	/// The pane `spec` names, as `tern` scripts name blocks: an id,
	/// `@focused`, an exact title, a title in any case, then a program
	/// name, parked panes included; among several, one in the active tab
	/// first, then one in any tab before a parked one.
	pub fn resolve(&self, spec: &str) -> Option<u64> {
		let spec = spec.trim();
		if spec == "@focused" {
			return self.focus_id();
		}
		let placed = |id: u64| self.tab_of(id).is_some() || self.parked(id);
		if let Ok(id) = spec.parse::<u64>()
			&& placed(id)
		{
			return Some(id);
		}
		let lower = spec.to_lowercase();
		let near = self.tab().map_or_default(Tab::blocks);
		let tiers: [&dyn Fn(&Pane) -> bool; 3] = [
			&|p: &Pane| p.label() == spec,
			&|p: &Pane| p.label().to_lowercase() == lower,
			&|p: &Pane| p.program_name().to_lowercase() == lower,
		];
		for tier in tiers {
			let found: Vec<u64> = self
				.panes
				.iter()
				.filter(|p| placed(p.id) && tier(p))
				.map(|p| p.id)
				.collect();
			if let Some(&first) = found.first() {
				return Some(
					found
						.iter()
						.copied()
						.find(|id| near.contains(id))
						.or_else(|| found.iter().copied().find(|&id| !self.parked(id)))
						.unwrap_or(first),
				);
			}
		}
		None
	}

	/// Opens a tab with one pane starting in `cwd`.
	pub fn new_tab_in(&mut self, cwd: PathBuf) {
		self.open_tab(self.space, cwd);
	}

	/// Opens a tab in space `space` (on its host) with what
	/// [`Settings::new_blocks`] says new tabs open starting in `cwd`
	/// ([`Self::add_new_block`]), and makes it active.
	fn open_tab(&mut self, space: u64, cwd: PathBuf) {
		let host = hosts::host_of(space);
		let pane = self.add_new_block(host, cwd, None);
		self.place_tab(space, pane);
	}

	/// Opens the tab a launch asked for ([`Self::launch_in`]) in space
	/// `space`: in `cwd` running `command`, else [`Self::open_tab`]'s block.
	fn open_launch(&mut self, space: u64, cwd: PathBuf, command: Option<String>) {
		match command {
			Some(command) => self.open_tab_running(space, cwd, Some(command)),
			None => self.open_tab(space, cwd),
		}
	}

	/// [`Self::open_tab`] with a block running `command` (`None`: the shell).
	fn open_tab_running(&mut self, space: u64, cwd: PathBuf, command: Option<String>) {
		let host = hosts::host_of(space);
		let pane = self.add_block_on(host, cwd, command, None);
		self.place_tab(space, pane);
	}

	/// Puts new pane `pane` (of space `space`'s host) alone in a new tab of
	/// `space` ([`Self::add_tab`]).
	fn place_tab(&mut self, space: u64, pane: u64) {
		let id = self.id_on(hosts::host_of(space));
		self.add_tab(id, space, pane);
		self.touch();
	}

	/// Adds tab `id` to space `space` with pane `pane` alone in it, right
	/// after the active tab when that one is in `space` (else, or when
	/// [`Self::landing`] is [`Landing::Tab`], after every tab), and makes it
	/// active.
	fn add_tab(&mut self, id: u64, space: u64, pane: u64) {
		tracing::debug!(id, space, pane, "tab created");
		self
			.plugin_events
			.push(crate::plugins::Event::TabCreated { tab: id });
		let at = self
			.tab()
			.filter(|t| t.space == space && self.landing != Landing::Tab)
			.map_or(self.tabs.len(), |_| self.active + 1);
		self.tabs.insert(at, Tab {
			id,
			space,
			name: None,
			color: None,
			limits: Limits::NONE,
			root: Node::Leaf(pane),
			focus: pane,
			zoomed: false,
			pips: Vec::new(),
			glimpse: None,
		});
		self.active = at;
	}

	/// Splits the focused pane along `axis`; the new block (what
	/// [`Settings::new_blocks`] says, in the same directory) takes focus.
	pub fn split(&mut self, axis: Axis) {
		self.split_in(axis, self.start_dir());
	}

	/// Splits the focused pane along `axis` with what
	/// [`Settings::new_blocks`] says splits open starting in `cwd`
	/// ([`Self::add_new_block`]), which takes focus (no tab open: opens one
	/// there).
	pub fn split_in(&mut self, axis: Axis, cwd: PathBuf) {
		// A focused PiP splits the leaf it floats over (PiPs are no splits).
		let Some(focus) = self.tab().map(Tab::focused_leaf) else {
			self.new_tab_in(cwd);
			return;
		};
		let pane = self.add_new_block(self.current_host(), cwd, Some(self.active));
		let split = self.id();
		if let Some(tab) = self.tab_mut() {
			tab.root.split(focus, pane, split, axis);
			tab.focus = pane;
			tab.zoomed = false;
		}
		self.touch();
	}

	/// Closes pane `id` (its program ends): the previous pane in reading
	/// order takes focus (a closed `PiP` gives it to its owner); its `PiPs`
	/// follow the pane taking its area over. The last pane closes its tab,
	/// unless a `PiP` floats over it: then that lands as the tab's pane. A
	/// parked pane just ends, its card gone from its deck. A block opened
	/// over a pane ([`file::Where::Over`]) gives its slot back to that pane
	/// instead ([`Self::uncover`]).
	pub fn close_pane(&mut self, id: u64) {
		if self.uncover(id) {
			tracing::debug!(id, "pane closed, the pane it covered back");
			self.end(&[id]);
			self.touch();
			return;
		}
		let Some(at) = self.tab_of(id) else {
			if self.parked(id) {
				tracing::debug!(id, "parked pane closed");
				self.end(&[id]);
				self.touch();
			}
			return;
		};
		tracing::debug!(id, "pane closed");
		if self.take_glimpse(at, id).is_some() {
			self.end(&[id]);
			self.touch();
			return;
		}
		let tab = &mut self.tabs[at];
		if let Some(owner) = tab.pip(id).map(|p| p.owner) {
			tab.pips.retain(|p| p.pane != id);
			if tab.focus == id {
				tab.focus = owner;
			}
			self.end(&[id]);
			self.touch();
			return;
		}
		if tab.root == Node::Leaf(id) {
			if self.hand_over_pips(at, id, pip::OVER_CLOSED) {
				self.end(&[id]);
				self.touch();
			} else {
				self.close_tab(at);
			}
			return;
		}
		self.hand_over_pips(at, id, pip::OVER_CLOSED);
		let tab = &mut self.tabs[at];
		let previous = tab.root.cycle(id, -1);
		tab.root.remove(id);
		if tab.focus == id {
			tab.focus = previous.unwrap_or(id);
			tab.zoomed = false;
		}
		self.end(&[id]);
		self.touch();
	}

	/// Puts new block `new` (added, placed nowhere yet) where pane `old`
	/// is — its slot in a tab's split tree, its `PiPs` following, or its
	/// `PiP` — and ends `old`: a CSV file's table and text taking each
	/// other's place. `new` takes focus, and gives back the pane `old` was
	/// opened over when it closes ([`Self::uncover`]). A pane in no tab
	/// (parked, closed) just closes, `new` going beside the focused pane.
	pub(super) fn swap_pane(&mut self, old: u64, new: u64) {
		let Some(at) = self.tab_of(old) else {
			self.close_pane(old);
			let focus = self.focus_id();
			self.open_beside(focus, new);
			return;
		};
		tracing::debug!(old, new, "block swapped in place");
		let tab = &mut self.tabs[at];
		match tab.pip_mut(old) {
			Some(pip) => pip.pane = new,
			None => {
				tab.root.replace(old, new);
			},
		}
		layout::rebind(&mut tab.pips, old, new);
		if tab.focus == old {
			tab.focus = new;
		}
		for (block, _) in &mut self.covers {
			if *block == old {
				*block = new;
			}
		}
		self.end(&[old]);
		self.focus(new);
	}

	/// Notes whether the window has focus; the daemon hands the programs'
	/// sizes to the focused window. On iOS and Android, where focus comes
	/// back as the app returns to the front (after the device may have
	/// slept), the remote links make sure their connections still answer
	/// ([`crate::daemon::client::Client::check_link`]).
	pub fn set_window_focused(&mut self, focused: bool) {
		let back = focused && !self.window_focused;
		self.window_focused = focused;
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.focus(focused);
			if back && cfg!(any(target_os = "ios", target_os = "android")) {
				client.check_link();
			}
		}
	}

	/// The user typed or pressed in this window: the programs it shows
	/// take its sizes again on every host, where another window (a phone,
	/// a browser) may have taken them while this one kept its focus
	/// ([`crate::daemon::client::Client::acted`]).
	pub fn acted(&self) {
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.acted();
		}
	}

	/// Opens a `kind` block beside the focused pane, in its directory (no
	/// tab open: a tab of its own), whatever [`Settings::new_blocks`] says;
	/// an agent block goes where [`Settings::agent_placement`] says.
	/// The new block takes focus.
	pub fn new_block(&mut self, kind: BlockKind) {
		let command = self.command(kind);
		let cwd = self.start_dir();
		let placement = match kind {
			BlockKind::Shell => AgentPlacement::Split,
			BlockKind::Agent => self.settings.agent_placement,
		};
		self.open_block(cwd, command, placement);
	}

	/// Opens an agent with explicit launch data and the usual agent placement.
	pub fn new_agent(
		&mut self,
		cwd: PathBuf,
		command: String,
		placement: Option<AgentPlacement>,
	) -> u64 {
		self.open_block(cwd, Some(command), placement.unwrap_or(self.settings.agent_placement))
	}

	/// Opens an agent block running `command` (`tern acp <id>`) in the
	/// focused pane's directory, where agent blocks go.
	pub fn new_agent_block(&mut self, command: String) -> u64 {
		self.open_block(self.start_dir(), Some(command), self.settings.agent_placement)
	}

	/// Opens a program using the same placement as New agent block.
	fn open_block(
		&mut self,
		cwd: PathBuf,
		command: Option<String>,
		placement: AgentPlacement,
	) -> u64 {
		let focus = self.focus_id();
		// The block joins the active tab unless it opens a tab of its own.
		let into = focus
			.filter(|_| !matches!(placement, AgentPlacement::NewTab) && self.landing != Landing::Tab)
			.map(|_| self.active);
		let pane = self.add_block(cwd, command, into);
		match placement {
			AgentPlacement::NewTab if focus.is_some() => {
				self.open_beside(None, pane);
			},
			AgentPlacement::ReplaceIfAlone if let Some(alone) = self.idle_lone_shell() => {
				if let Some(tab) = self.tab_mut() {
					tab.root = Node::Leaf(pane);
					tab.focus = pane;
					tab.zoomed = false;
					for pip in &mut tab.pips {
						if pip.owner == alone {
							pip.owner = pane;
						}
					}
				}
				self.end(&[alone]);
				self.touch();
			},
			_ => self.open_beside(focus, pane),
		}
		pane
	}

	/// The active tab's only pane when it is a shell (no command) whose
	/// program is alive, runs nothing and waits at a prompt shell
	/// integration marked: safe to replace. A shell without integration
	/// never reports its commands, so it never counts as idle.
	fn idle_lone_shell(&self) -> Option<u64> {
		let Node::Leaf(id) = self.tab()?.root else {
			return None;
		};
		self
			.pane(id)
			.filter(|p| {
				p.body.is_program()
					&& p.command.is_none()
					&& p.alive()
					&& p.running.is_none()
					&& p.term.as_ref().is_some_and(|t| t.screen().at_prompt())
			})
			.map(|p| p.id)
	}

	/// Places new pane `pane` beside pane `focus` (`None`: in a tab of its
	/// own) and focuses it.
	fn open_beside(&mut self, focus: Option<u64>, pane: u64) {
		self.open_split(focus, pane, Axis::Row);
	}

	/// Places new pane `pane` after pane `focus` along `axis` (`Row`: on
	/// its right; `Column`: below it; `focus` `None`: in a tab of its own),
	/// or where [`Self::landing`] says, and focuses it. The block a focused
	/// chooser's choice opens takes the chooser's place instead
	/// ([`Self::take_choice`]).
	fn open_split(&mut self, focus: Option<u64>, pane: u64, axis: Axis) {
		if self.take_choice(pane) {
			return;
		}
		let id = self.id();
		let landing = self.landing;
		// Beside a PiP or the glimpse means beside the leaf under it.
		let focus = focus
			.filter(|_| landing != Landing::Tab)
			.map(|f| self.leaf_under(f));
		if let Some(focus) = focus {
			if let Some(tab) = self.tab_mut() {
				match landing {
					Landing::Edge(dir) => tab.root.insert(focus, pane, id, dir),
					Landing::Beside | Landing::Tab => tab.root.split(focus, pane, id, axis),
				};
				tab.focus = pane;
				tab.zoomed = false;
			}
		} else {
			self.add_tab(id, self.space, pane);
		}
		self.touch();
	}

	/// Drops panes `ids`, ending their programs (in the daemon too), and
	/// their cards from the decks.
	fn end(&mut self, ids: &[u64]) {
		tracing::debug!(count = ids.len(), "panes closed");
		if self.choosing.is_some_and(|c| ids.contains(&c)) {
			self.choosing = None;
		}
		for &id in ids {
			if self
				.pane(id)
				.is_some_and(|p| p.term.is_some() && p.is_agent())
			{
				self
					.plugin_events
					.push(crate::plugins::Event::AgentFinished { pane: id, end: TurnEnd::Closed });
			}
			if self.pane(id).is_some_and(|p| p.body.is_program()) {
				self.kill(id);
			}
			self
				.plugin_events
				.push(crate::plugins::Event::PaneClosed { pane: id });
		}
		self.panes.retain(|p| !ids.contains(&p.id));
		for space in &mut self.spaces {
			space.park.retain(|id| !ids.contains(&id));
		}
		self
			.covers
			.retain(|(block, under)| !ids.contains(block) && !ids.contains(under));
	}

	/// Pane `id`'s program exited with `status`: a success of a pane that
	/// ends its session on success ([`Pane::end_on_success`]) ends that
	/// session ([`Self::close_space`]: the window goes back to the session
	/// it showed before), kept open or not, unless the session is locked.
	/// True when it did; otherwise the exit goes on as any other.
	fn end_session_on_success(&mut self, id: u64, status: i32) -> bool {
		if status != 0 || !self.pane(id).is_some_and(|p| p.end_on_success) {
			return false;
		}
		let Some(space) = self.pane_space(id).filter(|&s| !self.is_locked(s)) else {
			return false;
		};
		tracing::debug!(id, space, "block succeeded: its session ends");
		self.close_space(space);
		true
	}

	/// Whether pane `id`'s daemon keeps it after its program exits.
	fn keeps_open(&self, id: u64) -> bool {
		self
			.host(hosts::host_of(id))
			.and_then(|h| h.client.as_ref())
			.is_some_and(|client| client.keeps_open(hosts::native(id)))
	}

	/// Ends pane `id`'s program in its host's daemon (a local program ends
	/// with its terminal).
	fn kill(&self, id: u64) {
		if let Some(client) = self
			.host(hosts::host_of(id))
			.and_then(|h| h.client.as_ref())
		{
			client.kill(hosts::native(id));
		}
	}

	/// Closes the focused pane.
	pub fn close_focused(&mut self) {
		if let Some(id) = self.focus_id() {
			self.close_pane(id);
		}
	}

	/// Closes tab `index` and ends its programs; Reopen closed tab brings
	/// it back ([`Self::reopen_closed_tab`]). Blocks opened over its panes
	/// close first, each giving its slot back to the pane it covered
	/// ([`Self::uncover_tab`]): the tab closes, and reopens, as it was under
	/// them.
	pub fn close_tab(&mut self, index: usize) {
		let covering = self.uncover_tab(index);
		self.end(&covering);
		self.keep_closed(index);
		self.drop_tab(index);
	}

	/// Closes tab `index` and ends its programs, for good: it went to
	/// another machine, or its session closed. The panes blocks opened over
	/// its panes had parked end with it ([`Self::uncover_tab`]).
	pub fn drop_tab(&mut self, index: usize) {
		if index >= self.tabs.len() {
			return;
		}
		let mut ended = self.uncover_tab(index);
		let tab = self.remove_tab(index);
		ended.extend(tab.blocks());
		self.end(&ended);
		self.touch();
	}

	/// Takes tab `index` out without ending its panes; when it was active,
	/// the next tab of its space (else the previous) takes its place.
	fn remove_tab(&mut self, index: usize) -> Tab {
		let tab = self.tabs.remove(index);
		tracing::debug!(id = tab.id, "tab closed");
		self
			.plugin_events
			.push(crate::plugins::Event::TabClosed { tab: tab.id });
		if self.active > index {
			self.active -= 1;
		} else if self.active == index {
			// The next tab of the same space takes its place, else the
			// previous one.
			let next = self.tabs[index..]
				.iter()
				.position(|t| t.space == tab.space)
				.map(|i| i + index);
			let previous = self.tabs[..index]
				.iter()
				.rposition(|t| t.space == tab.space);
			self.active = next.or(previous).unwrap_or(0);
		}
		tab
	}

	/// Restarts pane `id`'s program in its directory.
	pub fn restart(&mut self, id: u64) {
		tracing::debug!(id, "pane restart requested");
		if self.pane(id).is_none_or(|p| !p.body.is_program()) {
			return;
		}
		self.kill(id);
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		pane.term = None;
		pane.exited = None;
		pane.error = None;
		pane.running = None;
		pane.progress = None;
		pane.title.clear();
		pane.surfaced = false;
		self.start(id);
		self.touch();
	}

	/// Retries pane `id` as its card's Retry (and ↵) asks: a remote pane
	/// whose host this window has no connection to connects that host again
	/// ([`Self::retry_host`], as the host's own Retry does), whose daemon
	/// then hands the pane its program back; any other pane restarts its
	/// program ([`Self::restart`]), which there would only say again that
	/// the host is not connected.
	pub fn retry(&mut self, id: u64) {
		// The web client has no other hosts to reconnect to.
		#[cfg(not(target_arch = "wasm32"))]
		{
			let host = hosts::host_of(id);
			if host != hosts::LOCAL && self.host(host).is_some_and(|h| h.client.is_none()) {
				tracing::debug!(id, host, "pane retry reconnects its host");
				self.retry_host(host);
				return;
			}
		}
		self.restart(id);
	}

	/// Pastes `text` into the focused pane (bracketed when its program asked).
	pub fn paste(&mut self, text: &str) {
		if let Some(id) = self.focus_id() {
			self.paste_into(id, text, Vec::new());
		}
	}

	/// Pastes `text` into pane `id` (bracketed when its program asked), the
	/// clipboard's other `flavors` offered beside it to a program that reads
	/// pastes itself ([`stencil_term::Terminal::paste`]).
	pub fn paste_into(&mut self, id: u64, text: &str, flavors: Vec<(String, Vec<u8>)>) {
		if let Some(term) = self.pane_mut(id).and_then(|p| p.term.as_mut()) {
			term.paste(text, flavors);
			self.touch();
		}
	}

	/// Clears pane `id`'s screen and scrollback and has the shell redraw its
	/// prompt (^L); a daemon's pane is cleared there, for every window.
	pub fn clear(&mut self, id: u64) {
		if let Some(term) = self.pane_mut(id).and_then(|p| p.term.as_mut()) {
			term.clear();
			term.pump();
			self.touch();
		}
	}

	// ------------------------------------------------------------- focus

	/// Focuses pane `id` (switching to its tab and space). Its alert stays
	/// until the view sees the pane stay in sight ([`Self::seen`]). A parked
	/// pane is dealt into the current tab first ([`Self::deal`]).
	pub fn focus(&mut self, id: u64) {
		let Some(at) = self.tab_of(id) else {
			self.deal(id);
			return;
		};
		self.activate(at);
		let tab = &mut self.tabs[at];
		let target = tab.focused_leaf();
		tab.focus = id;
		// Zoom holds while its pane (or a PiP over it) has focus.
		if tab.focused_leaf() != target {
			tab.zoomed = false;
		}
		// A stashed PiP comes back to be used.
		if let Some(pip) = tab.pip_mut(id) {
			pip.stashed = None;
		}
		self.touch();
	}

	/// Clears the focused pane's alert and inbox entries: it has been in
	/// sight long enough to count as read (the view's dwell,
	/// [`crate::view::inbox`]), so hopping through tabs on the way elsewhere
	/// leaves them be.
	pub fn seen(&mut self) {
		if let Some(id) = self.focus_id()
			&& let Some(pane) = self.pane_mut(id)
		{
			pane.alert = None;
			self.inbox.clear_pane(id);
		}
	}

	/// Moves focus to the pane in direction `dir` (`PiPs` float, so they are
	/// passed over; from a focused `PiP`: its owner's neighbor, else its
	/// owner); false when there is none. Of several panes on that side the
	/// one focused last wins ([`crate::layout::Node::neighbor_by`]), so going
	/// one way and back returns to where focus came from.
	pub fn focus_dir(&mut self, dir: Dir) -> bool {
		let recency = |id: u64| self.focus_recency(id);
		let next = self.tab().and_then(|t| match t.pip(t.focus) {
			Some(p) => t.root.neighbor_by(p.owner, dir, recency).or(Some(p.owner)),
			None => t.root.neighbor_by(t.focus, dir, recency),
		});
		next.inspect(|&id| self.focus(id)).is_some()
	}

	/// Focuses the active tab's block along its `side` edge, coming into the
	/// tab from there (the Files pane is left of every tab): the focused
	/// block when it is along that edge or zoomed, else the one along it
	/// focused last. False when no tab shows.
	pub fn focus_edge(&mut self, side: Dir) -> bool {
		let next = self.tab().and_then(|t| {
			let leaf = t.focused_leaf();
			let here = t.root.edge(side, |id| usize::from(id == leaf));
			if t.zoomed || here == Some(leaf) {
				return Some(t.focus);
			}
			t.root.edge(side, |id| self.focus_recency(id))
		});
		next.inspect(|&id| self.focus(id)).is_some()
	}

	/// Selects the current space's tab before the active one (`dir` left or
	/// up) or after it (right or down), wrapping, and focuses its block along
	/// the edge focus comes in from ([`Self::focus_edge`]): the focus keys
	/// going on past a tab's edge ([`Settings::focus_crosses_tabs`]). False
	/// when the space has no other tab.
	pub fn cross_tab(&mut self, dir: Dir) -> bool {
		let step = if dir.forward() { 1 } else { -1 };
		let Some(index) = self.cycled_tab(step).filter(|&i| i != self.active) else {
			return false;
		};
		self.select_tab(index);
		self.focus_edge(dir.opposite());
		true
	}

	/// How recently pane `id` had focus: higher is more recent, 0 when it
	/// never had it.
	pub fn focus_recency(&self, id: u64) -> usize {
		self
			.focused
			.iter()
			.rposition(|&f| f == id)
			.map_or(0, |at| at + 1)
	}

	/// Moves focus `step` blocks along in reading order, each owner's `PiPs`
	/// right after it, wrapping.
	pub fn focus_cycle(&mut self, step: isize) {
		let next = self.tab().and_then(|t| {
			let blocks = t.blocks();
			let at = blocks.iter().position(|&id| id == t.focus)?;
			let n = blocks.len().cast_signed();
			Some(blocks[(at.cast_signed() + step).rem_euclid(n).cast_unsigned()])
		});
		if let Some(id) = next {
			self.focus(id);
		}
	}

	/// Moves the focused pane's nearest divider in direction `dir` (a
	/// focused `PiP`'s size is the view's to change: it knows the frame),
	/// every pane keeping `floor`.
	pub fn resize(&mut self, dir: Dir, floor: Floor) {
		if let Some(tab) = self.tab_mut() {
			let focus = tab.focus;
			tab.root.resize(focus, dir, RESIZE_STEP, floor);
		}
		self.touch();
	}

	/// Sets split `split`'s ratio in the active tab, every pane keeping
	/// `floor`.
	pub fn set_ratio(&mut self, split: u64, ratio: f32, floor: Floor) {
		if let Some(tab) = self.tab_mut() {
			tab.root.set_ratio(split, ratio, floor);
		}
		self.touch();
	}

	/// Gives tab `id`'s panes equal shares, as far as `floor` lets them.
	pub fn equalize(&mut self, id: u64, floor: Floor) {
		if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
			tab.root.equalize(floor);
		}
		self.touch();
	}

	/// Zooms the focused pane to fill its tab, or back (a focused `PiP`
	/// expands in its window instead: view state).
	/// Moves the active tab's dividers so every pane keeps `floor` (the
	/// window shrank, the font grew, panes were added); true when any
	/// moved.
	pub fn fit(&mut self, floor: Floor) -> bool {
		let moved = self.tab_mut().is_some_and(|tab| tab.root.fit(floor));
		if moved {
			self.touch();
		}
		moved
	}

	/// Zooms the focused pane to fill its tab, or back (a focused `PiP`
	/// expands in its window instead: view state).
	pub fn toggle_zoom(&mut self) {
		if let Some(tab) = self.tab_mut()
			&& tab.pip(tab.focus).is_none()
		{
			tab.zoomed = !tab.zoomed && tab.root.leaves().len() > 1;
		}
		self.touch();
	}

	// -------------------------------------------------------------- tabs

	/// Makes tab `index` active, switching to its space.
	fn activate(&mut self, index: usize) {
		let Some(space) = self.tabs.get(index).map(|t| t.space) else {
			return;
		};
		if space != self.space {
			self.remember();
			self.space = space;
		}
		self.active = index;
	}

	/// Activates tab `index` (an index into [`Self::tabs`]; a tab of another
	/// space switches to that space).
	pub fn select_tab(&mut self, index: usize) {
		if index < self.tabs.len() {
			self.activate(index);
			self.touch();
		}
	}

	/// Whether a single press on tab `index` leaves the current space be:
	/// the tab is another space's and [`Settings::cross_session_click`] is
	/// [`CrossSessionClick::Stay`]. Callers then only point at the tab; a
	/// deliberate choice (a double click, ⏎) still [`Self::select_tab`]s.
	pub fn holds_press(&self, index: usize) -> bool {
		self.settings.cross_session_click == CrossSessionClick::Stay
			&& self.tabs.get(index).is_some_and(|t| t.space != self.space)
	}

	/// Whether tab numbers run through every session's tabs:
	/// [`Settings::global_tab_numbers`], while the tabs are down the side
	/// (the only place every session's tabs show).
	pub fn numbers_globally(&self) -> bool {
		self.settings.global_tab_numbers && self.settings.tabs == TabOrientation::Vertical
	}

	/// Indices into [`Self::tabs`] of the tabs the tab numbers count, in
	/// number order (tab 1 first): the current space's, or every space's in
	/// the vertical tab list's order ([`Self::listed_spaces`]) while
	/// [`Self::numbers_globally`]. Folding a session or filtering the list
	/// renumbers nothing.
	pub fn numbered_tabs(&self) -> Vec<usize> {
		if !self.numbers_globally() {
			return self.space_tabs(self.space);
		}
		self
			.listed_spaces()
			.into_iter()
			.flat_map(|sp| {
				let tabs = self.tabs.iter().enumerate();
				tabs.filter(move |(_, t)| t.space == sp.id).map(|(i, _)| i)
			})
			.collect()
	}

	/// Activates the `nth` numbered tab ([`Self::numbered_tabs`]; ⌘1–9).
	pub fn select_numbered_tab(&mut self, nth: usize) {
		if let Some(&index) = self.numbered_tabs().get(nth) {
			self.select_tab(index);
		}
	}

	/// Activates the last numbered tab ([`Self::numbered_tabs`]; cmux's
	/// ⌘9).
	pub fn select_last_numbered_tab(&mut self) {
		if let Some(&index) = self.numbered_tabs().last() {
			self.select_tab(index);
		}
	}

	/// Where the active tab sits among the current space's tabs, with them.
	fn space_position(&self) -> (Vec<usize>, Option<usize>) {
		let tabs = self.space_tabs(self.space);
		let at = tabs.iter().position(|&i| i == self.active);
		(tabs, at)
	}

	/// The index of the current space's tab `step` places along from the
	/// active one, wrapping: what [`Self::cycle_tab`] activates (the tab swipe
	/// names it before it does).
	pub fn cycled_tab(&self, step: isize) -> Option<usize> {
		let (tabs, at) = self.space_position();
		let n = isize::try_from(tabs.len()).ok().filter(|&n| n > 0)?;
		let from = at.and_then(|a| isize::try_from(a).ok()).unwrap_or(0);
		let to = usize::try_from((from + step).rem_euclid(n)).unwrap_or(0);
		tabs.get(to).copied()
	}

	/// Activates the current space's tab `step` places along, wrapping.
	pub fn cycle_tab(&mut self, step: isize) {
		if let Some(index) = self.cycled_tab(step) {
			self.select_tab(index);
		}
	}

	/// The index of the tab `step` places along from the active one across
	/// every space's tabs, the spaces in switcher order: past a space's last
	/// tab comes the next space's first, wrapping after the last space.
	pub fn cycled_tab_across(&self, step: isize) -> Option<usize> {
		let tabs: Vec<usize> = self
			.spaces
			.iter()
			.flat_map(|space| self.space_tabs(space.id))
			.collect();
		let n = isize::try_from(tabs.len()).ok().filter(|&n| n > 0)?;
		let at = tabs.iter().position(|&i| i == self.active);
		let from = at.and_then(|a| isize::try_from(a).ok()).unwrap_or(0);
		let to = usize::try_from((from + step).rem_euclid(n)).unwrap_or(0);
		tabs.get(to).copied()
	}

	/// Activates the tab `step` places along across sessions, wrapping
	/// ([`Self::cycled_tab_across`]): switches session at either end of one.
	pub fn cycle_tab_across(&mut self, step: isize) {
		if let Some(index) = self.cycled_tab_across(step) {
			self.select_tab(index);
		}
	}

	/// Moves the active tab `step` places along its space's tabs, wrapping.
	pub fn move_tab(&mut self, step: isize) {
		let (slots, Some(at)) = self.space_position() else {
			return;
		};
		let Some(n) = isize::try_from(slots.len()).ok().filter(|&n| n > 1) else {
			return;
		};
		let from = isize::try_from(at).unwrap_or(0);
		let to = usize::try_from((from + step).rem_euclid(n)).unwrap_or(0);
		let id = self.tabs[self.active].id;
		self.move_tab_to(id, to);
	}

	/// Moves tab `id` to place `nth` (clamped to the last) among its
	/// space's tabs, the others keeping their order and the active tab
	/// staying active (a tab dragged in a tab list).
	pub fn move_tab_to(&mut self, id: u64, nth: usize) {
		let Some(space) = self.tabs.iter().find(|t| t.id == id).map(|t| t.space) else {
			return;
		};
		let slots = self.space_tabs(space);
		let Some(from) = slots.iter().position(|&i| self.tabs[i].id == id) else {
			return;
		};
		let to = nth.min(slots.len() - 1);
		if from == to {
			return;
		}
		let active = self.tabs.get(self.active).map(|t| t.id);
		// The space's tabs may sit between other spaces' in `tabs`: the
		// moved one steps along its own slots only.
		if from < to {
			for k in from..to {
				self.tabs.swap(slots[k], slots[k + 1]);
			}
		} else {
			for k in (to..from).rev() {
				self.tabs.swap(slots[k], slots[k + 1]);
			}
		}
		if let Some(at) = active.and_then(|a| self.tabs.iter().position(|t| t.id == a)) {
			self.active = at;
		}
		self.touch();
	}

	/// Moves the whole tab to the end of `space`, keeping the current
	/// session and other active tab. Moving its active tab selects a
	/// neighbor in the source session, or leaves it empty.
	///
	/// Returns false for a missing tab or space, the same space, or
	/// another host (programs cannot move machines).
	pub fn move_tab_to_space(&mut self, id: u64, space: u64) -> bool {
		let Some(at) = self.tabs.iter().position(|t| t.id == id) else {
			return false;
		};
		let from = self.tabs[at].space;
		if from == space || self.space_of(space).is_none() || self.off_host(id, space) {
			return false;
		}
		let active = if self.tab().is_some_and(|t| t.id == id) {
			self.tabs[at + 1..]
				.iter()
				.find(|t| t.space == from)
				.or_else(|| self.tabs[..at].iter().rfind(|t| t.space == from))
				.map(|t| t.id)
		} else {
			self.tab().map(|t| t.id)
		};
		let mut tab = self.tabs.remove(at);
		tab.space = space;
		self.tabs.push(tab);
		self.active = active
			.and_then(|id| self.tabs.iter().position(|t| t.id == id))
			.unwrap_or(0);
		if self.recent.get(&from) == Some(&id) {
			self.recent.remove(&from);
		}
		self.touch();
		true
	}

	// ------------------------------------------------------------ spaces

	/// The current space.
	pub fn current_space(&self) -> &Space {
		self
			.spaces
			.iter()
			.find(|s| s.id == self.space)
			.unwrap_or(&self.spaces[0])
	}

	/// Space `id`.
	pub fn space_of(&self, id: u64) -> Option<&Space> {
		self.spaces.iter().find(|s| s.id == id)
	}

	/// The spaces in the vertical tab list's order: by host (in host
	/// order), then in switcher order.
	pub fn listed_spaces(&self) -> Vec<&Space> {
		let rank = |host: hosts::HostId| {
			self
				.hosts()
				.iter()
				.position(|h| h.id == host)
				.unwrap_or(usize::MAX)
		};
		let mut spaces: Vec<&Space> = self.spaces.iter().collect();
		spaces.sort_by_key(|sp| rank(hosts::host_of(sp.id)));
		spaces
	}

	/// Indices into [`Self::tabs`] of space `space`'s tabs, in tab order.
	pub fn space_tabs(&self, space: u64) -> Vec<usize> {
		self
			.tabs
			.iter()
			.enumerate()
			.filter(|(_, t)| t.space == space)
			.map(|(i, _)| i)
			.collect()
	}

	/// Notes which tab the current space shows, for switching back.
	fn remember(&mut self) {
		if let Some(id) = self.tab().map(|t| t.id) {
			self.recent.insert(self.space, id);
		}
	}

	/// Switches to space `id`, back to the tab it showed last.
	pub fn switch_space(&mut self, id: u64) {
		if self.space_of(id).is_none() {
			return;
		}
		if id != self.space {
			self.remember();
			self.space = id;
		}
		let recent = self
			.recent
			.get(&id)
			.and_then(|&tab| self.tabs.iter().position(|t| t.id == tab));
		if let Some(index) = recent.or_else(|| self.space_tabs(id).first().copied()) {
			self.active = index;
		}
		self.touch();
	}

	/// Creates a space named `name` (`None` or blank: a random two-word
	/// name), switches to it and opens its first tab; returns its id.
	pub fn new_space(&mut self, name: Option<String>) -> u64 {
		self.new_space_in(name, None)
	}

	/// Creates and shows a session whose first tab starts in `cwd` (default:
	/// new-tab directory).
	pub fn new_space_in(&mut self, name: Option<String>, cwd: Option<PathBuf>) -> u64 {
		let name = name
			.map(|n| n.trim().to_owned())
			.filter(|n| !n.is_empty())
			.unwrap_or_else(|| self.random_name());
		let id = self.id();
		self.spaces.push(Space {
			id,
			name,
			key: webdata::space_key(),
			locked: false,
			folded: false,
			note: None,
			park: Park::default(),
		});
		self.switch_space(id);
		let cwd = cwd.unwrap_or_else(|| self.tab_dir());
		self.new_tab_in(cwd);
		id
	}

	/// Renames space `id` (blank names are ignored).
	pub fn rename_space(&mut self, id: u64, name: String) {
		let name = name.trim();
		if name.is_empty() {
			return;
		}
		if let Some(space) = self.spaces.iter_mut().find(|s| s.id == id) {
			name.clone_into(&mut space.name);
			self.touch();
		}
	}

	/// Moves space `id` to place `nth` (clamped to the last) among its
	/// host's spaces, the others keeping their order (a session dragged in
	/// the vertical tab list): the switcher order, which the saved
	/// structure keeps.
	pub fn move_space_to(&mut self, id: u64, nth: usize) {
		let host = hosts::host_of(id);
		let slots: Vec<usize> = self
			.spaces
			.iter()
			.enumerate()
			.filter(|(_, s)| hosts::host_of(s.id) == host)
			.map(|(i, _)| i)
			.collect();
		let Some(from) = slots.iter().position(|&i| self.spaces[i].id == id) else {
			return;
		};
		let to = nth.min(slots.len() - 1);
		if from == to {
			return;
		}
		// Other hosts' spaces may sit between this host's in `spaces`: the
		// moved one steps along its own host's slots only.
		if from < to {
			for k in from..to {
				self.spaces.swap(slots[k], slots[k + 1]);
			}
		} else {
			for k in (to..from).rev() {
				self.spaces.swap(slots[k], slots[k + 1]);
			}
		}
		self.touch();
	}

	/// Moves space `space` `step` places along its host's spaces, wrapping.
	pub fn move_space(&mut self, space: u64, step: isize) {
		let ids: Vec<u64> = self
			.host_spaces(hosts::host_of(space))
			.iter()
			.map(|s| s.id)
			.collect();
		let Some(at) = ids.iter().position(|&s| s == space) else {
			return;
		};
		let Some(n) = isize::try_from(ids.len()).ok().filter(|&n| n > 1) else {
			return;
		};
		let from = isize::try_from(at).unwrap_or(0);
		let to = usize::try_from((from + step).rem_euclid(n)).unwrap_or(0);
		self.move_space_to(space, to);
	}

	/// Closes space `id` and ends its tabs' and parked panes' programs.
	/// Closing the current space melts the window ([`Self::melt`]) and goes
	/// back to the space the window showed before it ([`Self::came_from`]),
	/// else to the next one in the list (else the previous); closing the
	/// only space leaves it open and empty. Another space goes without a
	/// melt: the window shows the same. A space that goes tells the
	/// window's plugins (`session_ended`).
	pub fn close_space(&mut self, id: u64) {
		let Some(at) = self.spaces.iter().position(|s| s.id == id) else {
			return;
		};
		self.melt |= self.space == id;
		while let Some(&index) = self.space_tabs(id).last() {
			self.drop_tab(index);
		}
		let parked: Vec<u64> = self.spaces[at].park.cards().collect();
		self.end(&parked);
		self.recent.remove(&id);
		if self.spaces.len() == 1 {
			self.touch();
			return;
		}
		let gone = self.spaces.remove(at);
		let shown = self.space == id;
		if shown {
			let next = self
				.came_from(id)
				.unwrap_or_else(|| self.spaces[at.min(self.spaces.len() - 1)].id);
			self.space = next;
			self.switch_space(next);
		}
		self
			.plugin_events
			.push(crate::plugins::Event::SessionEnded { session: id, name: gone.name, shown });
		self.touch();
	}

	/// Closes every space left without tabs and parked panes
	/// ([`Self::close_space`]) while [`Settings::close_empty_sessions`] asks
	/// for it, locked ones and the last one aside. The current space goes
	/// last, so of spaces all empty it is the one that stays.
	pub fn close_empty_spaces(&mut self) {
		if !self.settings.close_empty_sessions {
			return;
		}
		let tabs = &self.tabs;
		let mut empty: Vec<u64> = self
			.spaces
			.iter()
			.filter(|s| !s.locked && s.park.is_empty() && !tabs.iter().any(|t| t.space == s.id))
			.map(|s| s.id)
			.collect();
		empty.sort_by_key(|&id| id == self.space);
		for id in empty {
			if self.spaces.len() > 1 {
				tracing::debug!(id, "empty session closed");
				self.close_space(id);
			}
		}
	}

	/// The space to show once space `gone` ends: the one this window showed
	/// most recently before it that is still there.
	fn came_from(&self, gone: u64) -> Option<u64> {
		self
			.visited
			.iter()
			.rev()
			.copied()
			.find(|&id| id != gone && self.space_of(id).is_some())
	}

	/// Where space `id` goes in a switcher list (lower first): the space
	/// shown before the current one, then the current one (so the first
	/// pick switches back), then the rest most recently shown first; spaces
	/// never shown last.
	pub fn switcher_rank(&self, id: u64) -> usize {
		let Some(age) = self.visited.iter().rev().position(|&v| v == id) else {
			return usize::MAX;
		};
		let current = self.visited.iter().rev().position(|&v| v == self.space);
		match current {
			Some(0) if age <= 1 => 1 - age,
			_ => age,
		}
	}

	/// A fresh two-word name no space has yet ("drifting cedar").
	fn random_name(&mut self) -> String {
		loop {
			let pick = |state: &mut u64, words: &'static [&'static str]| -> &'static str {
				let n = u64::try_from(words.len()).unwrap_or(1);
				words[usize::try_from(splitmix(state) % n).unwrap_or(0)]
			};
			let name =
				format!("{} {}", pick(&mut self.names, ADJECTIVES), pick(&mut self.names, NOUNS));
			if !self.spaces.iter().any(|s| s.name == name) {
				return name;
			}
		}
	}

	/// Names the active tab (`None` or blank: back to its pane's label).
	pub fn rename_tab(&mut self, name: Option<&str>) {
		if let Some(id) = self.tab().map(|t| t.id) {
			self.name_tab(id, name);
		}
	}

	/// Names tab `id`, active or not (`None` or blank: back to its pane's
	/// label).
	pub fn name_tab(&mut self, id: u64, name: Option<&str>) {
		let name = name
			.map(str::trim)
			.filter(|n| !n.is_empty())
			.map(str::to_owned);
		if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
			tab.name = name;
		}
		self.touch();
	}

	/// Labels tab `id` with `color` (`None`: back to none).
	pub fn color_tab(&mut self, id: u64, color: Option<TabColor>) {
		if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
			tab.color = color;
		}
		self.touch();
	}

	/// Holds tab `id` to `limits` (none: lifts them): its programs restart,
	/// each in the tab's sandbox with the new ceilings, or outside any. Asks
	/// nothing; `view::guard::limit` confirms first. On a Mac, a tab of this
	/// machine given limits registers Tern's limits helper
	/// ([`crate::limits::register_helper`]).
	pub fn limit_tab(&mut self, id: u64, limits: Limits) {
		let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
			return;
		};
		if tab.limits == limits {
			return;
		}
		tracing::debug!(id, ?limits, "tab limits changed");
		if !limits.is_none() && !self.ephemeral && hosts::on_this_machine(hosts::host_of(id)) {
			crate::limits::register_helper();
		}
		tab.limits = limits;
		let blocks = tab.blocks();
		for pane in blocks {
			self.restart(pane);
		}
		self.touch();
	}

	/// The most tab `id`'s resource ceilings can be on its host, or why they
	/// cannot be set there (phrased for the tab menu): a host not connected,
	/// or whose Tern predates them.
	pub fn limits_room(&self, id: u64) -> Result<Room, String> {
		let host = hosts::host_of(id);
		let name = self.host(host).map_or_default(|h| h.name.clone());
		match self.host(host).and_then(|h| h.client.as_ref()) {
			Some(client) if client.runs_limits() => client
				.room()
				.ok_or_else(|| format!("{name} runs no programs")),
			Some(_) if hosts::on_this_machine(host) => {
				Err(String::from("Needs a newer session daemon: run Restart session daemon"))
			},
			Some(_) => {
				let old = crate::view::hosts::too_old(&name, "limit its tabs");
				Err(format!("{}. {}", old.title, old.detail))
			},
			// Headless sessions offer every machine the same, so their output
			// does not depend on this one.
			None if hosts::on_this_machine(host) && self.ephemeral => Ok(HEADLESS_ROOM),
			None if hosts::on_this_machine(host) => {
				crate::limits::this_room().ok_or_else(|| String::from("Tern runs no programs here"))
			},
			None => Err(format!("Not connected to {name}")),
		}
	}

	/// Names the active tab after its panes (Tidy tab title): the focused
	/// pane's [`program::tidy`] label, then another pane's when it differs
	/// (`nvim notes.md · btop`). Returns the name and the title it replaced;
	/// renaming undoes it.
	pub fn tidy_tab_title(&mut self) -> Option<(String, String)> {
		let tab = self.tab()?;
		let before = self.tab_title(tab);
		let mut labels: Vec<String> = Vec::new();
		let order = std::iter::once(tab.focus).chain(tab.root.leaves());
		for label in order.filter_map(|id| self.pane(id)).map(program::tidy) {
			if !labels.contains(&label) {
				labels.push(label);
			}
		}
		labels.truncate(2);
		let name = labels.join(" · ");
		self.rename_tab(Some(&name));
		Some((name, before))
	}

	/// The window's conservative wake for work with an unspecified consumer.
	pub fn waker(&self) -> Wake {
		self.waker_for(Source::All)
	}

	/// The wake for `source`, falling back to the headless session's wake.
	pub(crate) fn waker_for(&self, source: Source) -> Wake {
		self
			.woken
			.as_ref()
			.map_or_else(|| self.wake.clone(), |woken| woken.tagged(source))
	}

	/// The tab shown before the current one (Show previous tab), while it
	/// is open.
	pub fn previous_tab(&self) -> Option<usize> {
		let id = self.previous_tab?;
		self.tabs.iter().position(|t| t.id == id)
	}

	/// Shows the tab shown before the current one (switching sessions when
	/// it belongs to another); pressed again, comes back. False without one.
	pub fn show_previous_tab(&mut self) -> bool {
		let Some(index) = self.previous_tab() else {
			return false;
		};
		self.select_tab(index);
		true
	}

	// ------------------------------------------------------- moving panes

	/// Takes pane `pane` out of its tab without ending it: its split
	/// collapses, or its tab goes when it was the only pane (a `PiP` just
	/// leaves its owner). Returns the `PiPs` it owned, which travel with it.
	fn detach(&mut self, pane: u64) -> Vec<crate::layout::Pip> {
		let Some(at) = self.tab_of(pane) else {
			return Vec::new();
		};
		if self.take_glimpse(at, pane).is_some() {
			return Vec::new();
		}
		let tab = &mut self.tabs[at];
		if let Some(owner) = tab.pip(pane).map(|p| p.owner) {
			tab.pips.retain(|p| p.pane != pane);
			if tab.focus == pane {
				tab.focus = owner;
			}
			return Vec::new();
		}
		let carried: Vec<crate::layout::Pip> = tab.pips.extract_if(.., |p| p.owner == pane).collect();
		// Focus on the pane or on a PiP traveling with it leaves the tab.
		let focus_leaves = tab.focus == pane || carried.iter().any(|p| p.pane == tab.focus);
		if tab.root == Node::Leaf(pane) {
			let gone = self.tabs.remove(at);
			self
				.plugin_events
				.push(crate::plugins::Event::TabClosed { tab: gone.id });
			if self.active > at {
				self.active -= 1;
			}
			return carried;
		}
		let previous = tab.root.cycle(pane, -1);
		tab.root.remove(pane);
		tab.zoomed = false;
		if focus_leaves {
			tab.focus = previous.unwrap_or(pane);
		}
		carried
	}

	/// Moves pane `pane` to `place` beside or onto pane `target`, in its own
	/// tab or another (a tab left empty closes); it takes the destination tab's
	/// focus, its `PiPs` travel with it. `Place::Float` floats it over `target`
	/// instead (see [`Self::float`]); a `PiP` moved beside a pane docks there.
	/// False, nothing changed, for a drop onto itself or onto a `PiP`, unknown
	/// panes or a pane on another host (its program cannot move machines).
	/// A parked pane is dealt there ([`Self::deal_onto`]); the glimpse lands
	/// as a block opened there would ([`Self::land_glimpse`]).
	pub fn move_pane(&mut self, pane: u64, target: u64, place: Place) -> bool {
		if self.parked(pane) {
			return self.deal_onto(pane, target, place);
		}
		if self.is_glimpse(pane) {
			return self.land_glimpse(target, place);
		}
		let (Some(from), Some(to)) = (self.tab_of(pane), self.tab_of(target)) else {
			return false;
		};
		if pane == target
			|| hosts::host_of(pane) != hosts::host_of(target)
			|| self.tabs[to].pip(target).is_some()
		{
			return false;
		}
		if let Place::Float(corner) = place {
			return self.float_onto(pane, target, corner);
		}
		let split = self.id_on(hosts::host_of(pane));
		if self.tabs[from].pip(pane).is_some() {
			let Place::Edge(dir) = place else {
				return false;
			};
			if from == to {
				return self.dock_pip(pane, Some(target), Some(dir), None);
			}
			self.detach(pane);
			let Some(to) = self.tab_of(target) else {
				return false;
			};
			self.tabs[to].root.insert(target, pane, split, dir);
			self.tabs[to].zoomed = false;
		} else if from == to {
			if !self.tabs[to].root.move_pane(pane, target, place, split) {
				return false;
			}
			self.tabs[to].zoomed = false;
		} else if let Place::Edge(dir) = place {
			let carried = self.detach(pane);
			let Some(to) = self.tab_of(target) else {
				return false;
			};
			self.tabs[to].root.insert(target, pane, split, dir);
			self.tabs[to].pips.extend(carried);
			self.tabs[to].zoomed = false;
		} else {
			self.tabs[from].root.replace(pane, target);
			self.tabs[to].root.replace(target, pane);
			// Each carries its PiPs into the other's tab.
			let (mine, stay) = std::mem::take(&mut self.tabs[from].pips)
				.into_iter()
				.partition::<Vec<_>, _>(|p| p.owner == pane);
			self.tabs[from].pips = stay;
			let (theirs, stay) = std::mem::take(&mut self.tabs[to].pips)
				.into_iter()
				.partition::<Vec<_>, _>(|p| p.owner == target);
			self.tabs[to].pips = stay;
			self.tabs[from].pips.extend(theirs);
			self.tabs[to].pips.extend(mine);
			for (at, gone, came) in [(from, pane, target), (to, target, pane)] {
				let tab = &mut self.tabs[at];
				tab.zoomed = false;
				if tab.focus == gone {
					tab.focus = came;
				}
			}
		}
		if let Some(at) = self.tab_of(pane) {
			self.tabs[at].focus = pane;
		}
		self.touch();
		true
	}

	/// Floats pane `pane` (a leaf or a `PiP`, of any tab on its host) over
	/// leaf `target` in `corner`; its tab's focus goes to `target`, without
	/// revealing it.
	fn float_onto(&mut self, pane: u64, target: u64, corner: crate::layout::Corner) -> bool {
		let (Some(from), Some(to)) = (self.tab_of(pane), self.tab_of(target)) else {
			return false;
		};
		if from == to {
			return if self.tabs[from].pip(pane).is_some() {
				self.place_pip(pane, target, corner) && {
					self.tabs[from].focus = target;
					self.touch();
					true
				}
			} else {
				self.float(pane, Some(target), Some(corner))
			};
		}
		let size = self
			.pip(pane)
			.map(|p| p.size)
			.or_else(|| self.pane(pane).map(pip::default_size));
		let mut carried = self.detach(pane);
		let raised = self.id_on(hosts::host_of(pane));
		let Some(to) = self.tab_of(target) else {
			return false;
		};
		// A PiP never owns PiPs: the moved pane's follow the target.
		crate::layout::rebind(&mut carried, pane, target);
		let tab = &mut self.tabs[to];
		tab.pips.extend(carried);
		tab.pips.push(crate::layout::Pip {
			pane,
			owner: target,
			corner,
			size: size.unwrap_or(pip::TERMINAL_SIZE),
			focus_size: None,
			stashed: None,
			raised,
			home: None,
			natural: None,
		});
		tab.zoomed = false;
		tab.focus = target;
		self.touch();
		true
	}

	/// Moves pane `pane` (a block or a parked pane) into tab `index` (of any
	/// session), beside that tab's focused pane on its right. False when it
	/// is already there, or the tab is on another host (which toasts why).
	pub fn move_pane_to_tab(&mut self, pane: u64, index: usize) -> bool {
		let Some((target, space)) = self
			.tabs
			.get(index)
			.filter(|t| !t.holds(pane))
			.map(|t| (t.focused_leaf(), t.space))
		else {
			return false;
		};
		(self.tab_of(pane).is_some() || self.parked(pane))
			&& !self.off_host(pane, space)
			&& self.move_pane(pane, target, Place::Edge(Dir::Right))
	}

	/// Moves pane `pane` out into a tab of its own in its session (with its
	/// `PiPs`; a parked pane, in its deck's session). False when it already
	/// is its tab's only pane.
	pub fn move_pane_to_new_tab(&mut self, pane: u64) -> bool {
		let Some(space) = self.pane_space(pane) else {
			return false;
		};
		self.move_pane_to_space(pane, space)
	}

	/// Moves pane `pane` (with its `PiPs`; or a parked pane) into a new last
	/// tab of space `space` without revealing it; a pane alone in its tab
	/// takes the tab along (its name and color). False, nothing changed, for
	/// unknown panes or spaces, a tab's only pane into its own space, or a
	/// space on another host (which toasts why: its program cannot move
	/// machines).
	pub fn move_pane_to_space(&mut self, pane: u64, space: u64) -> bool {
		let at = self.tab_of(pane);
		if (at.is_none() && !self.parked(pane))
			|| self.space_of(space).is_none()
			|| self.off_host(pane, space)
		{
			return false;
		}
		let pips = match at {
			Some(at) if self.tabs[at].root == Node::Leaf(pane) => {
				return self.move_tab_to_space(self.tabs[at].id, space);
			},
			Some(_) => self.detach(pane),
			None => {
				self.unpark(pane);
				Vec::new()
			},
		};
		let id = self.id_on(hosts::host_of(pane));
		self
			.plugin_events
			.push(crate::plugins::Event::TabCreated { tab: id });
		self.tabs.push(Tab {
			id,
			space,
			name: None,
			color: None,
			limits: Limits::NONE,
			root: Node::Leaf(pane),
			focus: pane,
			zoomed: false,
			pips,
			glimpse: None,
		});
		self.touch();
		true
	}

	/// Whether pane `pane` runs on another host than space `space`; then it
	/// toasts that the pane cannot go there (its program cannot move
	/// machines).
	fn off_host(&mut self, pane: u64, space: u64) -> bool {
		let (from, to) = (hosts::host_of(pane), hosts::host_of(space));
		if from == to {
			return false;
		}
		let name = |host| {
			self
				.host(host)
				.map_or_else(|| String::from("?"), |h| h.name.clone())
		};
		let sub = format!("{} → {}", name(from), name(to));
		self.toasts.push(Toast {
			level: ToastLevel::Info,
			text: String::from("Panes can't move to another host"),
			sub,
			pane: None,
		});
		true
	}

	/// Moves the focused pane past its neighbor in direction `dir` (⌃⌥
	/// arrows), or with none there to that edge of the tab. False when it
	/// cannot go further.
	pub fn move_focused(&mut self, dir: Dir) -> bool {
		let Some(tab) = self.tab() else {
			return false;
		};
		if tab.pip(tab.focus).is_some() {
			return self.move_focused_pip(dir);
		}
		let focus = tab.focus;
		if let Some(next) = tab.root.neighbor(focus, dir) {
			let moved = self.move_pane(focus, next, Place::Edge(dir));
			if moved {
				self.focus(focus);
			}
			return moved;
		}
		let split = self.id();
		let docked = self.tab_mut().is_some_and(|t| {
			t.zoomed = false;
			t.root.dock(focus, dir, split)
		});
		if docked {
			self.touch();
		}
		docked
	}

	/// A sample of the surface clock (TSP chunk timeouts, `elapsed` ages):
	/// since the window started with its measurement instant, fixed at 0
	/// in ephemeral sessions.
	pub fn surface_clock(&self) -> SurfaceClock {
		self
			.clock_origin
			.map_or(SurfaceClock::Fixed(0), SurfaceClock::realtime_since)
	}

	/// What the surface `hello` tells programs.
	pub const fn surface_env(&self) -> stencil_term::SurfaceEnv {
		self.surface_env
	}

	/// Follows the window's appearance and Reduce Motion for program
	/// surfaces, with the surface settings: every screen (and the daemons')
	/// answers `hello` with them, and programs with an open surface get
	/// `theme`/`motion` events when they flip, and a `features` event when
	/// the agents tray is turned on or off.
	pub fn set_surface_view(&mut self, dark: bool, reduce_motion: bool) {
		let env = stencil_term::SurfaceEnv {
			enabled: self.settings.native_surfaces,
			dark,
			reduce_motion,
			hour12: self.surface_env.hour12,
			lenses: self.settings.command_lenses,
			complete: self.settings.native_completion,
			fold_lines: NonZeroU32::new(self.settings.fold_output_lines),
			no_tray: !self.settings.agents_tray,
		};
		let was = self.surface_env;
		if env == was {
			return;
		}
		self.surface_env = env;
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.surfaces(env);
		}
		// Daemons from this level tell their programs whether the tray is
		// there themselves: they also hide it from a window too old to draw
		// it, which this window's mirror does not know of.
		let told: Vec<hosts::HostId> = self
			.hosts
			.iter()
			.filter(|h| {
				h.client
					.as_ref()
					.is_some_and(|c| c.level() >= crate::daemon::wire::FEATURES_LEVEL)
			})
			.map(|h| h.id)
			.collect();
		for (id, term) in self
			.panes
			.iter_mut()
			.filter_map(|p| Some((p.id, p.term.as_mut()?)))
		{
			let tells = !told.contains(&hosts::host_of(id));
			term.respond(|screen| {
				screen.set_surface_env(env);
				// Dropped by the screen unless a program listens.
				if env.dark != was.dark {
					screen.surface_event(&serde_json::json!({"ev": "theme", "dark": env.dark}));
				}
				if env.reduce_motion != was.reduce_motion {
					screen
						.surface_event(&serde_json::json!({"ev": "motion", "reduce": env.reduce_motion}));
				}
				if tells && env.no_tray != was.no_tray {
					let features = screen.surface_features();
					screen.surface_event(&serde_json::json!({"ev": "features", "features": features}));
				}
			});
		}
	}

	/// Turns native program surfaces on or off and saves it; off, programs
	/// asking from now on paint cells.
	pub fn toggle_native_surfaces(&mut self) {
		self.settings.native_surfaces = !self.settings.native_surfaces;
		self.save_settings();
		let stencil_term::SurfaceEnv { dark, reduce_motion, .. } = self.surface_env;
		self.set_surface_view(dark, reduce_motion);
	}

	/// Sets surface Markdown headings (`None`: the chat style's) and saves it.
	pub fn set_surface_headings(&mut self, headings: Option<Headings>) {
		self.settings.surface_headings = headings;
		self.save_settings();
	}

	/// Switches surface edits between inline and split and saves it.
	pub fn toggle_surface_diffs(&mut self) {
		self.settings.surface_diffs = self.settings.surface_diffs.next();
		self.save_settings();
	}

	/// Turns folding tool calls on surfaces on or off and saves it.
	pub fn toggle_surface_fold(&mut self) {
		self.settings.surface_fold = !self.settings.surface_fold;
		self.save_settings();
	}

	/// Turns holding omp's thoughts open on surfaces on or off and saves it.
	pub fn toggle_expand_thoughts(&mut self) {
		self.settings.expand_thoughts = !self.settings.expand_thoughts;
		self.save_settings();
	}

	/// Switches omp's composer between plain text and Markdown and saves it.
	pub fn toggle_composer_text(&mut self) {
		self.settings.composer_text = self.settings.composer_text.next();
		self.save_settings();
	}

	/// Draws chat transcripts on surfaces in `chat` and saves it.
	pub fn set_surface_chat(&mut self, chat: Chat) {
		self.settings.surface_chat = chat;
		self.save_settings();
	}

	/// Turns the native prompt on or off for shells started from now on and
	/// saves it.
	pub fn toggle_native_prompt(&mut self) {
		self.settings.native_prompt = !self.settings.native_prompt;
		self.save_settings();
	}

	/// Starts the native prompt from preset `style` (or the user's p10k
	/// config): every part goes back to the preset's but whether past
	/// prompts collapse. Saves it; every terminal follows.
	pub fn set_prompt_style(&mut self, style: stencil_term::PromptStyle) {
		self.settings.prompt_style = style;
		let collapse = self.settings.prompt_parts.collapse;
		self.settings.prompt_parts =
			stencil_term::prompt_bar::design::Parts { collapse, ..Default::default() };
		self.save_settings();
	}

	/// Uses `parts` over the native prompt's preset and saves them; every
	/// terminal draws them at once.
	pub fn set_prompt_parts(&mut self, parts: stencil_term::prompt_bar::design::Parts) {
		self.settings.prompt_parts = parts;
		self.save_settings();
	}

	/// The terminal colors programs see now ([`Self::set_colors`]).
	pub const fn colors(&self) -> &stencil_term::Theme {
		&self.colors
	}

	/// Switches every program (and those started later) to `colors`, the
	/// applied theme variant's ([`profile::theme`]); programs that asked
	/// get a color-scheme report when it flips between light and dark.
	pub fn set_colors(&mut self, colors: stencil_term::Theme) {
		if self.colors == colors {
			return;
		}
		self.colors = colors;
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.theme(colors);
		}
		for term in self.panes.iter_mut().filter_map(|p| p.term.as_mut()) {
			term.respond(|screen| screen.set_theme(colors));
		}
	}

	// ---------------------------------------------------------- settings

	/// Sets the terminal font size (clamped) and saves it; an interface
	/// following it ([`Settings::ui_font_size`] unset) follows.
	pub fn set_font(&mut self, px: u16) {
		let (min, max) = stencil_termview::FONT_RANGE;
		self.settings.font_size = px.clamp(min, max);
		self.save_settings();
	}

	/// Zooms the text to terminal size `px`, the interface by as much
	/// ([`Settings::zoom_font`]), and saves it.
	pub fn zoom_font(&mut self, px: u16) {
		self.settings.zoom_font(px);
		self.save_settings();
	}

	/// Puts both font sizes back to the default ([`Settings::reset_font`])
	/// and saves them.
	pub fn reset_font(&mut self) {
		self.settings.reset_font();
		self.save_settings();
	}

	/// The theme the omp profile of pane `id` shows for appearance `dark`:
	/// the profile its running command, else its agent command, runs omp
	/// with ([`crate::themes::profile_of`]), resolved as omp would from
	/// Tern's environment ([`crate::themes::Source::named`]). `None` for a
	/// pane without one, or whose profile is the one Tern itself reads,
	/// which wear the window's theme.
	pub fn pane_theme(&mut self, id: u64, dark: bool) -> Option<crate::themes::Variant> {
		let source = crate::themes::Source::named(&self.omp_profile(id)?)?;
		self.themes.shown_by(source, dark).map(|t| t.variant)
	}

	/// The named omp profile pane `id` runs omp with: the profile its
	/// running command, else its agent command, names
	/// ([`crate::themes::profile_of`]); `None` for the default profile or a
	/// pane running no omp.
	pub fn omp_profile(&self, id: u64) -> Option<String> {
		let pane = self.pane(id)?;
		let line = pane
			.running
			.as_ref()
			.map(|r| r.line.as_str())
			.filter(|l| !l.is_empty())
			.or(pane.command.as_deref())?;
		crate::themes::profile_of(line)
	}

	/// The pull request of the branch pane `id` works on, while it shows an
	/// omp chat on this machine ([`crate::pulls`]).
	pub fn pull_of(&self, id: u64) -> Option<&crate::pulls::Pull> {
		let pane = self.pane(id)?;
		let branch = self.checkout(pane)?.summary.branch.as_deref()?;
		self.pulls.get(&pane.cwd, branch)
	}

	/// What pane `id`'s omp chat shows in its composer bar beside its
	/// directory ([`stencil_surface::Tags`]): its omp profile (empty for
	/// the default one) and its branch's pull request; nothing for a pane
	/// showing no omp chat.
	pub fn chat_tags(&self, id: u64) -> (String, Option<crate::pulls::Pull>) {
		if !self.pane(id).is_some_and(Pane::shows_omp) {
			return (String::new(), None);
		}
		(self.omp_profile(id).unwrap_or_default(), self.pull_of(id).cloned())
	}

	/// Cycles the appearance (system, light, dark) and saves it.
	pub fn cycle_theme(&mut self) {
		self.set_appearance(self.settings.theme.next());
	}

	/// Sets the appearance (system, light, dark) and saves it.
	pub fn set_appearance(&mut self, appearance: ThemePref) {
		self.settings.theme = appearance;
		self.save_settings();
	}

	/// The catalog index of the theme for appearance `dark`: Tern's own
	/// choice, else omp's ([`crate::themes::Themes::chosen`]).
	pub fn theme(&self, dark: bool) -> usize {
		let pinned = if dark {
			&self.settings.theme_dark
		} else {
			&self.settings.theme_light
		};
		self.themes.chosen(dark, pinned.as_deref())
	}

	/// Pins theme `index` for appearance `dark` (Tern stops following omp's
	/// choice for it) and saves it.
	pub fn set_theme(&mut self, dark: bool, index: usize) {
		let Some(name) = self.themes.get(index).map(|t| t.name.clone()) else {
			return;
		};
		let slot = if dark {
			&mut self.settings.theme_dark
		} else {
			&mut self.settings.theme_light
		};
		*slot = Some(name);
		self.save_settings();
	}

	/// Follows omp's theme choice again for both appearances and saves it.
	pub fn follow_omp_themes(&mut self) {
		self.settings.theme_dark = None;
		self.settings.theme_light = None;
		self.save_settings();
	}

	/// Turns copy-on-select on or off and saves it.
	pub fn toggle_copy_on_select(&mut self) {
		self.settings.copy_on_select = !self.settings.copy_on_select;
		self.save_settings();
	}

	/// Moves automatic contrast correction to its next choice and saves it.
	pub fn cycle_contrast(&mut self) {
		self.settings.contrast = self.settings.contrast.next();
		self.save_settings();
	}

	/// Switches the window chrome and saves it.
	pub fn set_layout(&mut self, layout: Layout) {
		self.settings.layout = layout;
		self.save_settings();
	}

	/// Marks settings changed in memory without saving them (a live
	/// preview), so views re-render.
	pub fn settings_changed(&mut self) {
		self.touch();
	}

	/// Puts the tab list along the top or down the side, and saves it.
	pub fn set_tab_orientation(&mut self, tabs: TabOrientation) {
		self.settings.tabs = tabs;
		self.save_settings();
	}

	/// Sets when panes wear their headers, and saves it.
	pub fn set_pane_headers(&mut self, heads: PaneHeaders) {
		self.settings.pane_headers = heads;
		self.save_settings();
	}

	/// Sets how the widget bar sets its widgets apart, and saves it.
	pub fn set_widget_look(&mut self, look: crate::widgets::Look) {
		self.settings.widget_look = look;
		self.save_settings();
	}

	/// Puts the widget bar away, or shows it again, and saves it.
	pub fn set_widgets_hidden(&mut self, hidden: bool) {
		self.settings.widgets_hidden = hidden;
		self.save_settings();
	}

	/// Puts `widgets` in the widget bar, in order, and saves it.
	pub fn set_widgets(&mut self, widgets: Vec<crate::widgets::Placed>) {
		self.settings.widgets = widgets;
		self.save_settings();
	}

	/// Keeps Secure Keyboard Entry on whenever the window is focused, or
	/// only at password prompts again, and saves it.
	pub fn toggle_secure_keyboard_entry(&mut self) {
		self.settings.secure_keyboard_entry = !self.settings.secure_keyboard_entry;
		self.save_settings();
	}

	/// Shows or hides the desktop pet from now on, and saves it.
	pub fn set_clawdi(&mut self, on: bool) {
		if self.settings.clawdi != on {
			self.settings.clawdi = on;
			self.save_settings();
		}
	}

	/// Re-reads the saved settings (a hand-edited `settings.json`).
	pub fn reload_settings(&mut self) {
		if !self.ephemeral {
			self.settings = Settings::load();
		}
		self.repos.configure(&self.settings.git);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		self.agents.configure(&self.settings.agents);
		self.apply_scrollback();
		self.apply_native_prompt();
		self.apply_lenses();
		self.apply_prompt_config();
		self.apply_omp_dir();
		self.touch();
	}

	/// Applies a changed [`Settings::omp_dir`]: omp's themes and theme
	/// choice come from the folder it names now (ephemeral sessions keep
	/// the built-in themes alone).
	fn apply_omp_dir(&mut self) {
		if self.ephemeral {
			return;
		}
		let source = crate::themes::Source::find(&self.settings.omp_dir);
		let wake = self.wake_ready.then(|| self.wake.clone());
		self.themes.set_source(source, wake);
	}

	/// Applies a changed [`Settings::scrollback_lines`]: every pane (its
	/// screen here and its daemon's) keeps that many lines from now on, a
	/// lower cap dropping the oldest at once.
	fn apply_scrollback(&mut self) {
		let lines = self.settings.scrollback_lines;
		if lines == self.scrollback {
			return;
		}
		self.scrollback = lines;
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.scrollback(lines);
		}
		for term in self.panes.iter_mut().filter_map(|p| p.term.as_mut()) {
			term.screen_mut().set_scrollback_lines(lines);
		}
	}

	/// Applies a changed [`Settings::native_prompt`]: every daemon forks
	/// shells with or without their native prompt from now on.
	fn apply_native_prompt(&mut self) {
		let on = self.settings.native_prompt;
		if on == self.native_prompt {
			return;
		}
		self.native_prompt = on;
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.native_prompt(on);
		}
	}

	/// Applies a changed [`Settings::lenses_disabled`]: every pane (its
	/// screen here and its daemon's) leaves those built-in lenses off from
	/// its next command on.
	fn apply_lenses(&self) {
		if !self.lenses.set_off(&self.settings.lenses_disabled) {
			return;
		}
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.lenses(self.settings.lenses_disabled.clone());
		}
	}

	/// Whether the session leaves no files behind (headless ones): settings
	/// and screenshots are never written.
	pub const fn ephemeral(&self) -> bool {
		self.ephemeral
	}

	/// Clamps and applies a validated preference tree through the normal save
	/// pipeline.
	pub fn apply_settings(&mut self, mut settings: Settings) {
		settings.clamp();
		self.settings = settings;
		self.save_settings();
		let stencil_term::SurfaceEnv { dark, reduce_motion, .. } = self.surface_env;
		self.set_surface_view(dark, reduce_motion);
	}

	/// Saves the settings (never for ephemeral sessions; written off this
	/// thread); a failure becomes an error toast, at once or from
	/// [`Self::poll`] once the write fails.
	pub fn save_settings(&mut self) {
		self.touch();
		self.repos.configure(&self.settings.git);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		self.agents.configure(&self.settings.agents);
		self.apply_scrollback();
		self.apply_native_prompt();
		self.apply_lenses();
		self.apply_prompt_config();
		self.apply_omp_dir();
		if self.ephemeral {
			return;
		}
		if let Err(error) = self.settings.save(self.wake.clone()) {
			tracing::error!(error = %error, "cannot save session settings");
			self.toasts.push(unsaved_toast(error.to_string()));
		}
	}

	// ------------------------------------------------------------ output

	/// When the first held synchronized update among the panes times out
	/// ([`Terminal::sync_deadline`]); None when no pane holds one. Panes of
	/// held-back hosts are left out: [`Self::poll`] does not pump them.
	pub fn sync_deadline(&self) -> Option<Instant> {
		let held = self.held_hosts();
		let panes = self
			.panes
			.iter()
			.filter(|p| !held.contains(&hosts::host_of(p.id)))
			.filter_map(|p| p.term.as_ref()?.sync_deadline())
			.min();
		panes
			.into_iter()
			.chain(self.mirrors_sync_deadline(&held))
			.min()
	}

	/// What wakes the window when output of a pane was parsed in the
	/// background ([`Terminal::parse_in_background`]): every program pane's
	/// terminal does, once the window routes wakes, so a flood of output
	/// keeps off the window's thread. Headless sessions keep their explicit
	/// surface clock even when they install routes. `None` for a session
	/// without routes, whose terminals parse in its polls.
	#[cfg(not(target_arch = "wasm32"))]
	fn parse_wake(&self) -> Option<Wake> {
		self
			.woken
			.as_ref()
			.map(|woken| woken.tagged(Source::Session))
	}

	/// Ends the window's turn with its terminals' screens
	/// ([`Terminal::release`]): those parsing in the background parse on
	/// until the window looks again. Each poll ends with it, as does each
	/// event, wake and frame of a window. A held-back host's screens stay
	/// the window's ([`Self::hold_host`]): what its programs print waits
	/// unparsed until it is let through.
	pub fn release_screens(&mut self) {
		let held = self.held_hosts();
		for pane in &mut self.panes {
			if held.contains(&hosts::host_of(pane.id)) {
				continue;
			}
			let mirrors = pane.tmux.iter_mut().flat_map(|t| &mut t.mirrors);
			let terms = pane.term.iter_mut().chain(pane.ended.iter_mut());
			for term in terms.chain(mirrors.filter_map(|m| m.term.as_mut())) {
				term.release();
			}
		}
	}

	/// Whether a pane's output waits past the last poll's parse budget, is
	/// being parsed in the background or was parsed there since the last
	/// poll ([`Terminal::backlogged`]): the window polls again each frame
	/// until it has caught up, and without frames every `BACKLOG_POLL`. So
	/// do screens and scrollback the last poll left for the next
	/// (`Session::restore_screens`).
	pub fn backlogged(&self) -> bool {
		self
			.panes
			.iter()
			.any(|p| p.term.as_ref().is_some_and(Terminal::backlogged))
			|| self.mirrors_backlogged()
			|| self.attached.restoring
	}

	/// Wakes the window to poll again after [`BACKLOG_POLL`] while a pane's
	/// output waits, so what its program raised (a status, a bell, a
	/// notice) reaches the inbox and the pet then, not when something else
	/// wakes the window. Nothing in a session without routes (headless,
	/// whose terminals parse in its polls), nor while such a wake is on its
	/// way.
	#[cfg(not(target_arch = "wasm32"))]
	fn poll_backlog_later(&self) {
		let Some(woken) = &self.woken else {
			return;
		};
		if !self.backlogged() || self.backlog_poll.swap(true, Ordering::AcqRel) {
			return;
		}
		let armed = Arc::clone(&self.backlog_poll);
		let wake = woken.tagged(Source::Session);
		stencil_io::io(stencil_thread::Qos::User).spawn(async move {
			tokio::time::sleep(BACKLOG_POLL).await;
			armed.store(false, Ordering::Release);
			wake.wake();
		});
	}

	/// The files `media` nodes named since the last call, with their pane,
	/// oldest first: [`crate::view::surface_media`] reads them right away
	/// (in panes out of sight too), so they show as they were when named.
	pub fn take_named_media(&mut self) -> Vec<(u64, stencil_term::NamedMedia)> {
		std::mem::take(&mut self.named_media)
	}

	/// Parses queued output of every pane, handles what the programs asked
	/// for and notices exits; says what changed.
	pub fn poll(&mut self) -> Polled {
		let _span = tracing::trace_span!("session_poll", panes = self.panes.len()).entered();
		#[cfg(not(target_arch = "wasm32"))]
		let daemon_changed =
			self.poll_attempts() | self.apply_daemon() | self.poll_plugins() | self.poll_prompts();
		#[cfg(target_arch = "wasm32")]
		let daemon_changed = self.apply_daemon() | self.poll_prompts();
		self.flush_canvas();
		let heard = self.plugin_events.len();
		let visible: Vec<u64> = self.tab().map_or_default(Tab::visible);
		let focus = self.window_focused.then(|| self.focus_id()).flatten();
		let clock = self.surface_clock();
		let mut changed = daemon_changed;
		let mut screens = false;
		let mut exits = Vec::new();
		// Agent turns that ended: pane, how.
		let mut turn_ends = Vec::new();
		let mut toasts = Vec::new();
		let mut clipboard = None;
		let mut primary = None;
		enum AlertChange {
			New(u64, Alert, Option<String>),
			Refresh(u64, Alert, String),
		}
		let mut alerts = Vec::new();
		let held = self.held_hosts();
		let clipboard_policy = self.settings.clipboard_policy();
		let hyperlinks = self.settings.hyperlinks != Permission::Deny;
		#[cfg(not(target_arch = "wasm32"))]
		let parsed = self.parse_wake();
		for pane in &mut self.panes {
			let Some(term) = pane.term.as_mut() else {
				continue;
			};
			if held.contains(&hosts::host_of(pane.id)) {
				continue;
			}
			term.set_surface_clock(clock);
			#[cfg(not(target_arch = "wasm32"))]
			if let Some(wake) = &parsed {
				term.parse_in_background(wake.clone());
			}
			term.set_visible(visible.contains(&pane.id));
			let screen = term.screen_mut();
			screen.set_clipboard_policy(clipboard_policy);
			screen.set_allow_hyperlinks(hyperlinks);
			let listened = term.screen().surfaces().listening();
			screens |= term.pump();
			let events = term.events();
			let seen = focus == Some(pane.id);
			#[cfg(not(target_arch = "wasm32"))]
			let local = hosts::on_this_machine(hosts::host_of(pane.id));
			// A streamed surface frame (not the command's first surface) is
			// the pane's screen alone unless it changed what other views
			// read of the surfaces (below); every other event is state.
			let mut streamed = false;
			use shell_events::{HandleVar, ShellEvent};
			for event in events {
				let classified = shell_events::classify_event(event);
				if matches!(classified, ShellEvent::SurfaceChanged(_))
					&& (pane.surfaced || !term.screen().surfaces().listening())
				{
					streamed = true;
					continue;
				}
				changed = true;
				match classified {
					ShellEvent::HandleVar(var) => {
						let cleared_omp = matches!(var, HandleVar::OmpSession(None));
						pane.handles.apply_var(var);
						if cleared_omp {
							pane.listed_omp_session = None;
						}
					},
					ShellEvent::Bell => {
						pane.bells += 1;
						if !seen {
							alerts.push(AlertChange::New(pane.id, Alert::Bell, None));
						}
					},
					ShellEvent::TitleChanged { title } => {
						self
							.plugin_events
							.push(crate::plugins::Event::Title { pane: pane.id, title: title.clone() });
						pane.title = title;
					},
					ShellEvent::CwdChanged { path, host } => {
						pane.cwd_reported = true;
						let Some(path) = path else {
							continue;
						};
						let at = hosts::host_of(pane.id);
						pane.cwd_host = host.filter(|h| !hosts::names_machine_of(&self.hosts, at, h));
						self.plugin_events.push(crate::plugins::Event::Cwd {
							pane: pane.id,
							path: path.to_string_lossy().into_owned(),
						});
						// A new directory is read as it comes into sight
						// (`watch_git` below).
						pane.cwd = path;
						self.prompts.observe(pane.id, &pane.cwd, None, false);
					},
					// A pane running here (a mirror's shell is the daemon's
					// to observe).
					ShellEvent::PromptState { state, new_prompt } => {
						self
							.prompts
							.observe(pane.id, &pane.cwd, Some(state), new_prompt);
					},
					ShellEvent::CommandStarted { cmdline } => {
						pane.handles.command_started();
						self.completions.push(Completing::Moved(pane.id));
						self
							.plugin_events
							.push(crate::plugins::Event::CommandStarted {
								pane: pane.id,
								line: cmdline.clone(),
							});
						pane.command_generation = pane
							.command_generation
							.checked_add(1)
							.expect("shell command generation exhausted");
						pane.running =
							Some(Running { line: cmdline, started: stencil_time::clock::instant() });
						pane.run_mark = Some((stencil_time::clock::now(), term.screen().command_row()));
						pane.surfaced = false;
						pane.reports = false;
					},
					ShellEvent::SurfaceChanged(_)
						if !pane.surfaced && term.screen().surfaces().listening() =>
					{
						pane.surfaced = true;
						// The command's first surface: the title so far is the
						// shell's (zsh's preexec sets the command line), so the
						// surface's own title stands in until the program sets
						// one. A screen restored with open surfaces had them
						// before this window saw the command start.
						if !listened {
							pane.title.clear();
						}
					},
					ShellEvent::CommandFinished { exit_status, .. } => {
						let _ = pane.handles.command_finished();
						self.completions.push(Completing::Moved(pane.id));
						// A program that died mid-work leaves its progress up.
						pane.reports = false;
						pane.progress = None;
						let Some(run) = pane.running.take() else {
							continue;
						};
						// The command may have committed, staged or checked out.
						#[cfg(not(target_arch = "wasm32"))]
						if local {
							self.git.refresh(&pane.cwd);
							#[cfg(not(any(target_os = "ios", target_os = "android")))]
							{
								// It may also have made or removed a checkout.
								self.checkout_epoch += 1;
								if let Some(root) = crate::gitinfo::root_of(&pane.cwd) {
									self.repos.refresh(&stencil_git::repos::Place::local(root));
								}
							}
						}
						// On another host: the repository found holding the
						// directory there; a directory found outside one is
						// looked at again, as the command may have made one.
						if !hosts::runs_git_here(hosts::host_of(pane.id)) {
							use stencil_git::{repo::RepoSession, repos::Place};
							let dir = Place::new(hosts::host_of(pane.id), pane.cwd.clone());
							self.repos.retry(&dir);
							if let Some(root) = self.repos.holding(&dir).map(RepoSession::location) {
								self.repos.refresh(&root);
							}
						}
						let took = stencil_time::clock::since(run.started);
						self
							.plugin_events
							.push(crate::plugins::Event::CommandFinished {
								pane:    pane.id,
								line:    run.line.clone(),
								status:  exit_status,
								took_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
							});
						if took >= LONG_COMMAND && !seen {
							let detail = crate::inbox::done_detail(&run.line, exit_status, Some(took));
							alerts.push(AlertChange::New(pane.id, Alert::Done(exit_status), Some(detail)));
							toasts.push(finished_toast(pane.id, &run.line, exit_status, took));
						}
						pane.finished_generation = Some(pane.command_generation);
						pane.ran.push_front(Ran {
							line: run.line.clone(),
							status: exit_status,
							took,
							at: stencil_time::clock::now(),
							row: pane.run_mark.take().and_then(|(_, row)| row),
						});
						pane.ran.truncate(RAN);
						pane.last = Some(Finished { line: run.line, status: exit_status, took });
					},
					ShellEvent::Notification(n) => {
						let shown = self.settings.notifications
							&& !self
								.filters
								.drops(&self.settings.notification_filters, &n, &mut toasts);
						if !shown {
							continue;
						}
						let (text, sub) = attention::notice_text(n);
						// A program reporting its status says when it waits
						// or finished (`Event::Status`); its notices only toast.
						let alert = AttentionState::of_notice(term.screen())
							.and_then(AttentionState::alert)
							.filter(|_| !seen);
						if let Some(alert) = alert {
							let detail = attention::notice_line(&text, &sub);
							alerts.push(AlertChange::New(pane.id, alert, Some(detail)));
						}
						toasts.push(Toast { level: ToastLevel::Info, text, sub, pane: Some(pane.id) });
					},
					ShellEvent::Other(Event::Progress { state, percent }) => {
						pane.progress = (state != ProgressState::Unset).then_some((state, percent));
						pane.reports = true;
					},
					ShellEvent::Status(Update { record, entered }) => {
						pane.reports |= record.is_some();
						let (state, msg) = record.map_or_default(|r| {
							let state = r.state;
							let text = attention::status_text(r);
							(Some(state), (!text.is_empty()).then_some(text))
						});
						if !entered {
							if let Some(alert) = AttentionState::of(state).alert().filter(|_| !seen) {
								alerts.push(AlertChange::Refresh(pane.id, alert, msg.unwrap_or_default()));
							}
							continue;
						}
						pane.state_since = state.map(|_| stencil_time::clock::now());
						if state.is_some_and(State::under_way) {
							// The agent took up the prompt handed to it.
							if pane.agent_prompt.is_none() {
								pane.agent_pending = false;
							}
						} else if !pane.agent_pending {
							// Carly's turn ends when the agent leaves work
							// after taking her prompt.
							pane.carly_turn = false;
						}
						if state == Some(State::Done) {
							pane.turns += 1;
						}
						let end = match state {
							Some(State::Done) => Some(TurnEnd::Done),
							Some(State::Error) => Some(TurnEnd::Failed),
							_ => None,
						};
						// With a prompt waiting, the agent is about to work
						// again: the turn that ended is not the one asked for.
						if let Some(end) = end
							&& pane.agent_prompt.is_none()
							&& !pane.agent_pending
						{
							turn_ends.push((pane.id, end));
						}
						let alert = AttentionState::of(state).alert();
						if let Some(alert) = alert.filter(|_| !seen) {
							alerts.push(AlertChange::New(pane.id, alert, msg));
						}
					},
					// Only Linux has a primary selection.
					ShellEvent::Other(Event::ClipboardWrite { target, data })
						if target == ClipboardTarget::Clipboard || cfg!(target_os = "linux") =>
					{
						let text = data
							.into_iter()
							.find(|(mime, _)| mime.starts_with("text/plain"))
							.and_then(|(_, bytes)| String::from_utf8(bytes).ok());
						// A write already under way when the setting turned
						// to Never still arrives.
						match (self.settings.clipboard_write, text, target) {
							(Permission::Allow, text @ Some(_), ClipboardTarget::Clipboard) => {
								clipboard = text;
							},
							(Permission::Allow, text @ Some(_), ClipboardTarget::PrimarySelection) => {
								primary = text;
							},
							(Permission::Ask, Some(text), _) => {
								self.copy_asks.push((pane.id, target, text));
							},
							_ => {},
						}
					},
					ShellEvent::ClipboardRead(request) => {
						term.respond(|s| s.clipboard_read_denied(&request));
					},
					ShellEvent::ClipboardPermission(request) => {
						term
							.respond(|s| s.resolve_clipboard_permission(&request, PermissionAnswer::Deny));
					},
					// Only the window showing the focused pane answers (the
					// daemon never does); unanswered, the widget falls back to
					// the shell's own listing.
					ShellEvent::Other(Event::Completion(request))
						if seen && self.settings.native_completion =>
					{
						term.write(&stencil_term::completion::ack(request.id));
						self
							.completions
							.push(Completing::Asked { pane: pane.id, request });
					},
					ShellEvent::Other(Event::CompletionEnded(id)) if seen => {
						self
							.completions
							.push(Completing::Ended { pane: pane.id, id });
					},
					ShellEvent::Other(Event::CompletionFound(found)) if seen => {
						self
							.completions
							.push(Completing::Found { pane: pane.id, found });
					},
					ShellEvent::TransferRequest(request) => {
						term.respond(|s| s.permit_transfer(&request.id, false));
					},
					ShellEvent::Other(Event::MediaNamed(named)) => {
						self.named_media.push((pane.id, named))
					},
					ShellEvent::CloseNotification(_)
					| ShellEvent::SurfaceChanged(_)
					| ShellEvent::Other(_) => {},
				}
			}
			if streamed {
				let surfaces = term.screen().surfaces();
				if pane
					.surface_facts
					.as_ref()
					.is_some_and(|f| f.holds(surfaces))
				{
					screens = true;
				} else {
					pane.surface_facts = Some(SurfaceFacts::of(surfaces));
					changed = true;
				}
			}
			if let Some(status) = term.exit_status() {
				term.screen_mut().close_live_surfaces();
				term.screen_mut().program_exited();
				pane.ended = pane.term.take();
				pane.running = None;
				pane.title.clear();
				pane.progress = None;
				exits.push((pane.id, status));
				changed = true;
			}
		}
		screens |= self.pump_mirrors(&visible, &held, clock);
		for (pane, end) in turn_ends {
			// Only an agent's turns: other programs report status too.
			if self.pane(pane).is_some_and(Pane::is_agent) {
				self
					.plugin_events
					.push(crate::plugins::Event::AgentFinished { pane, end });
			}
		}
		changed |= crate::plugins::ops::agents::poll(self);
		self.hook_here(heard, &exits);
		screens |= self.retry_lens_views(Instant::now());
		for (id, status) in exits {
			tracing::debug!(id, status, "pane program exited");
			if self.pane(id).is_some_and(Pane::is_agent) {
				self
					.plugin_events
					.push(crate::plugins::Event::AgentFinished { pane: id, end: TurnEnd::Exited });
			}
			if self.end_session_on_success(id, status) {
				continue;
			}
			let kept = self.keeps_open(id);
			// In sight (drawn in the window that has the keys), the pane's own
			// card says how it ended: a toast would say it twice.
			let in_sight = status != 0 && self.window_focused && self.drawn(id);
			if status == 0 && !kept {
				self.close_pane(id);
			} else if let Some(place) = self.pane(id).map(|p| self.place(p).label)
				&& let Some(pane) = self.pane_mut(id)
			{
				pane.exited = Some(status);
				pane.agent_prompt = None;
				pane.agent_pending = false;
				pane.agent_error = None;
				pane.carly_turn = false;
				// A kept-open pane whose program succeeded just stays to be read.
				if status == 0 {
					continue;
				}
				if focus != Some(id) {
					alerts.push(AlertChange::New(
						id,
						Alert::Exited(status),
						Some(crate::inbox::exited_detail(status, &place)),
					));
				}
				if in_sight {
					continue;
				}
				let what = if pane.plugin.is_some() {
					"Block"
				} else {
					"Shell"
				};
				toasts.push(Toast {
					level: ToastLevel::Error,
					text:  format!("{what} exited with {status}"),
					sub:   place,
					pane:  Some(id),
				});
			}
		}
		for change in alerts {
			match change {
				AlertChange::New(id, alert, detail) => {
					let detail = detail
						.or_else(|| self.pane(id).map(Pane::label))
						.unwrap_or_default();
					self.record(id, alert, detail);
				},
				AlertChange::Refresh(id, alert, detail) => self.inbox.refresh(id, alert, detail),
			}
		}
		if clipboard.is_some() {
			self.clipboard = clipboard;
		}
		if primary.is_some() {
			self.primary = primary;
		}
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(error) = crate::settings::save_failure() {
			toasts.push(unsaved_toast(error));
			changed = true;
		}
		self.toasts.extend(toasts);
		// Routed windows drain git independently; headless sessions still
		// get every result through this full poll.
		let git_changed = self.woken.is_none() && self.poll_git();
		changed |= git_changed;
		changed |= self.themes.poll();
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		{
			changed |= self.agents.poll();
		}
		self.release_screens();
		#[cfg(not(target_arch = "wasm32"))]
		self.poll_backlog_later();
		if changed {
			if !git_changed {
				self.touch();
			}
			Polled::State
		} else if screens {
			Polled::Screens
		} else {
			Polled::Nothing
		}
	}
}

/// [`Settings::notification_filters`] parsed, kept until the rules change.
#[derive(Default)]
struct NotificationFilters {
	/// The rules parsed.
	rules:  Vec<String>,
	/// Those of them that parsed.
	parsed: Vec<stencil_term::NotificationFilter>,
}

impl NotificationFilters {
	/// Whether one of `rules` drops `n`. Rules are parsed again when they
	/// changed; one that does not parse is ignored, as in kitty, and says
	/// so in an error toast pushed to `toasts`.
	fn drops(
		&mut self,
		rules: &[String],
		n: &stencil_term::Notification,
		toasts: &mut Vec<Toast>,
	) -> bool {
		if self.rules != rules {
			self.rules = rules.to_vec();
			self.parsed.clear();
			for rule in rules {
				match stencil_term::NotificationFilter::parse(rule) {
					Ok(filter) => self.parsed.push(filter),
					Err(error) => toasts.push(Toast {
						level: ToastLevel::Error,
						text:  format!("Ignoring notification filter {rule:?}"),
						sub:   error.to_string(),
						pane:  None,
					}),
				}
			}
		}
		self.parsed.iter().any(|f| f.matches(n))
	}
}

/// What [`Session::poll`] changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polled {
	/// Nothing.
	Nothing,
	/// Only panes' screens: output without events, exits or other state.
	Screens,
	/// The session's state (and maybe screens too).
	State,
}

mod arrangement;
#[cfg(not(target_arch = "wasm32"))]
pub use arrangement::Shown;
pub use arrangement::{
	Arrange, Arranged, Arrangement, Float, Grouping, Rest, TabArrangement, TabGroup, TabLayout,
	TabSpec, TabTree,
};
pub(crate) mod attach;
pub mod board;
pub mod canvas;
pub mod carly;
pub mod chooser;
mod closed;
#[cfg(not(target_arch = "wasm32"))]
mod control;
pub mod file;
pub mod git;
pub mod glimpse;
mod handoff;
pub mod host_prefs;
pub mod hosts;
mod layout_sync;
pub mod mark;
pub mod notebook;
pub mod park;
pub mod pip;
pub mod place;
pub mod plugin;
pub mod procs;
pub mod profiler;
pub(crate) mod prompt;
mod record;
#[cfg(not(target_arch = "wasm32"))]
mod relaunch;
pub mod screen;
pub mod shell_events;
pub mod sqlite;
pub mod tmux;
mod web;
pub mod webdata;

pub use board::BoardBlock;
pub use canvas::CanvasBlock;
pub use closed::ClosedTab;
pub use file::FileBlock;
pub use git::GitBlock;
pub use glimpse::Glimpse;
pub use handoff::Handoff;
pub use notebook::NotebookBlock;
pub use park::Park;
pub use plugin::{PluginBlock, PluginPane};
pub use procs::ProcsBlock;
pub use profiler::ProfileBlock;
pub use screen::ScreenBlock;
pub use sqlite::SqliteBlock;
pub use web::{BrowserCall, Caller, DRIVES_PAGES, Dock};

/// What the first space is called.
pub const DEFAULT_SPACE: &str = "Default";
/// The name generator's seed for ephemeral (headless) sessions.
const NAME_SEED: u64 = 0x5eed_7e24;
/// First words of random space names.
const ADJECTIVES: &[&str] = &[
	"amber",
	"bright",
	"calm",
	"drifting",
	"early",
	"falling",
	"gentle",
	"hidden",
	"idle",
	"jade",
	"keen",
	"lucid",
	"misty",
	"nimble",
	"open",
	"patient",
	"quiet",
	"rising",
	"silver",
	"tidal",
	"upper",
	"velvet",
	"wandering",
	"young",
];
/// Second words of random space names.
const NOUNS: &[&str] = &[
	"alder", "brook", "cedar", "delta", "ember", "fjord", "grove", "harbor", "island", "juniper",
	"kestrel", "lagoon", "meadow", "nebula", "orchard", "pine", "quarry", "ridge", "summit",
	"thicket", "upland", "valley", "willow", "yarrow",
];

/// The next value of a `SplitMix64` sequence in `state`.
const fn splitmix(state: &mut u64) -> u64 {
	*state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
	let mut z = *state;
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// The toast for settings that could not be saved, saying why.
fn unsaved_toast(error: String) -> Toast {
	Toast {
		level: ToastLevel::Error,
		text:  String::from("Could not save settings"),
		sub:   error,
		pane:  None,
	}
}

/// The toast for a long command that finished out of sight in pane `id`.
fn finished_toast(id: u64, line: &str, status: i32, took: Duration) -> Toast {
	let name = if line.is_empty() {
		String::from("Command")
	} else {
		format!("“{line}”")
	};
	let (level, text) = if status == 0 {
		(ToastLevel::Success, format!("{name} finished"))
	} else {
		(ToastLevel::Error, format!("{name} failed"))
	};
	Toast { level, text, sub: format!("exit {status} · {}", duration(took)), pane: Some(id) }
}

/// A short duration: `850ms`, `12.3s`, `4m 05s`, `1h 02m`.
pub fn duration(d: Duration) -> String {
	let ms = d.as_millis();
	match ms {
		0..1_000 => format!("{ms}ms"),
		1_000..60_000 => format!("{:.1}s", d.as_secs_f64()),
		60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1_000 % 60),
		_ => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
	}
}

/// The user's home directory (the filesystem root without one).
///
/// In a headless session its private home, where its programs run
/// ([`stencil_login::home::current`]: the session this thread made, else
/// the one the process made last); in a browser tab, which has none, `~`
/// for the daemon's machine to expand.
pub fn home_dir() -> PathBuf {
	if cfg!(target_arch = "wasm32") {
		return hosts::remote_home();
	}
	#[cfg(unix)]
	if let Some(home) = stencil_login::home::current() {
		return home.path().to_owned();
	}
	stencil_sys::user::home().unwrap_or_else(|| PathBuf::from("/"))
}

/// Where world commands stage fixtures (`scratch_dir().join(name)`, no
/// process id: nothing else uses it).
///
/// In a headless session its private home's `tmp`, its programs' `TMPDIR`,
/// empty when the session starts and removed with it, found as
/// [`home_dir`] finds the home; in a window the system's temporary
/// directory.
pub fn scratch_dir() -> PathBuf {
	#[cfg(unix)]
	if let Some(home) = stencil_login::home::current() {
		return home.tmp();
	}
	std::env::temp_dir()
}

#[cfg(unix)]
impl Session {
	/// The private home an ephemeral session's programs run in: whoever
	/// owns programs that outlive the session's own fields (the app, whose
	/// views start a notebook's kernel) holds it until they ended, so none
	/// writes into a home already removed.
	pub(crate) fn private_home(&self) -> Option<Arc<stencil_login::home::Home>> {
		self.private_home.clone()
	}
}

/// `path` with the home directory abbreviated to `~`.
pub fn display_path(path: &Path) -> String {
	tilde(path, &home_dir())
}

/// Command word `word` without directories or the `-` that marks a login
/// shell ([`Pane::program_name`]).
fn word_base(word: &str) -> &str {
	word
		.rsplit('/')
		.next()
		.unwrap_or(word)
		.trim_start_matches('-')
}

/// `path` with `home` abbreviated to `~`.
fn tilde(path: &Path, home: &Path) -> String {
	match path.strip_prefix(home) {
		Ok(rest) if rest.is_empty() => String::from("~"),
		Ok(rest) => format!("~/{}", rest.display()),
		Err(_) => path.display().to_string(),
	}
}

/// Whether a window title only names `dir`: its path (absolute or
/// `~`-abbreviated) or last component, optionally after a shell's
/// `user@host:` prefix whose host is where `dir` is (`names_dir_host`):
/// another machine's `~` (an `ssh` with no shell integration, which reports
/// no directory) is another directory.
fn echoes_dir(title: &str, dir: &Path, names_dir_host: impl Fn(&str) -> bool) -> bool {
	let (host, rest) = match title.split_once(':') {
		Some((prefix, rest)) if prefix.contains('@') && !prefix.contains(char::is_whitespace) => {
			(prefix.rsplit_once('@').map(|(_, host)| host), rest.trim())
		},
		_ => (None, title),
	};
	(rest == display_path(dir) || rest == dir.display().to_string() || rest == dir_name(dir))
		&& host.is_none_or(names_dir_host)
}

/// The last component of `path` (`~` for home, `/` for the root).
pub fn dir_name(path: &Path) -> String {
	if path == home_dir() {
		return String::from("~");
	}
	path
		.file_name()
		.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
pub(crate) mod tests {
	use std::sync::Arc;

	use super::*;

	/// A session whose shells never start (no wake).
	fn session() -> Session {
		Session::new(Settings::default(), PathBuf::from("/tmp"), true)
	}

	#[test]
	fn an_agent_guards_closing_only_mid_turn() {
		let running = |line: &str| Some(Running { line: line.into(), started: Instant::now() });
		let said = |report: &[u8]| {
			let mut screen = stencil_term::Screen::new(80, 24);
			screen.feed(report);
			Some(Terminal::remote(screen, Box::new(Played), &stencil_term::Inbox::new()))
		};
		let mut omp = Pane::new(1, PathBuf::from("/tmp"), Some(String::from("omp")));
		omp.running = running("omp");
		assert!(!omp.runs_program(), "omp between turns, before any report");
		omp.term = said(b"\x1b]7501;state=working:app=omp\x07");
		assert!(omp.runs_program(), "omp mid-turn");
		omp.term = said(b"\x1b]7501;state=done:app=omp\x07");
		assert!(!omp.runs_program(), "omp done with its turn");

		let mut build = Pane::new(2, PathBuf::from("/tmp"), None);
		build.running = running("sleep 100");
		assert!(build.runs_program(), "a command that never reports");
		build.reports = true;
		assert!(!build.runs_program(), "a reporting command with its progress cleared");
	}

	#[test]
	fn a_plugin_block_is_an_agent_only_as_a_chat_and_guards_closing_only_mid_work() {
		let shown = |frames: &[&str]| {
			let config = stencil_term::Config { surfaces: true, ..stencil_term::Config::default() };
			let mut screen = stencil_term::Screen::with_config(80, 24, config);
			for frame in frames {
				screen.feed(frame.as_bytes());
			}
			Some(Terminal::remote(screen, Box::new(Played), &stencil_term::Inbox::new()))
		};
		let mut block = Pane::new(1, PathBuf::from("/tmp"), None);
		block.plugin = Some(PluginPane {
			kind:  String::from("demo.chat"),
			args:  Vec::new(),
			title: String::from("Chat"),
			icon:  String::from("puzzle"),
		});
		block.term = shown(&["\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\"}\x1b\\"]);
		assert!(!block.is_agent(), "a block whose surface is no chat");
		block.term = shown(&["\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\",\"chat\":true}\x1b\\"]);
		assert!(block.is_agent(), "a chat block");
		assert!(!block.runs_program(), "a block that reported nothing");
		block.term = shown(&[
			"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\",\"chat\":true}\x1b\\",
			"\x1b]7501;state=working\x07",
		]);
		assert!(block.runs_program(), "a block mid-work");
		block.term = shown(&[
			"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\",\"chat\":true}\x1b\\",
			"\x1b]7501;state=done\x07",
		]);
		assert!(!block.runs_program(), "a block done with its work");
	}

	#[test]
	fn a_closable_surface_lets_its_pane_close_without_asking() {
		let opened = |body: &str| {
			let config = stencil_term::Config { surfaces: true, ..stencil_term::Config::default() };
			let mut screen = stencil_term::Screen::with_config(80, 24, config);
			screen.feed(format!("\x1b_tsp;o;{body}\x1b\\").as_bytes());
			Some(Terminal::remote(screen, Box::new(Played), &stencil_term::Inbox::new()))
		};
		let mut app = Pane::new(1, PathBuf::from("/tmp"), None);
		app.running = Some(Running { line: "viewer".into(), started: Instant::now() });
		app.term = opened(r#"{"id":"s1","mode":"screen"}"#);
		assert!(app.runs_program(), "a surface program guards closing by default");
		app.term = opened(r#"{"id":"s1","mode":"screen","closable":true}"#);
		assert!(!app.runs_program(), "closable:true closes without asking");
		let term = app.term.as_mut().expect("a terminal");
		term.screen_mut().feed(b"\x1b_tsp;x;{\"id\":\"s1\"}\x1b\\");
		assert!(app.runs_program(), "the program guards again once that surface closes");
	}

	#[test]
	fn splits_focus_the_new_pane_and_close_back_to_the_previous() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let second = s.focus_id().expect("a pane");
		assert_ne!(first, second);
		s.split(Axis::Column);
		let third = s.focus_id().expect("a pane");
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![first, second, third]));
		assert!(s.focus_dir(Dir::Left));
		assert_eq!(s.focus_id(), Some(first));
		s.focus(third);
		s.close_focused();
		assert_eq!(s.focus_id(), Some(second));
		assert_eq!(s.panes.len(), 2);
	}

	#[test]
	fn focus_left_then_right_returns_to_the_pane_it_left_at_a_t_junction() {
		let mut s = session();
		let left = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let top = s.focus_id().expect("a pane");
		s.split(Axis::Column);
		let bottom = s.focus_id().expect("a pane");
		assert!(s.focus_dir(Dir::Left));
		assert_eq!(s.focus_id(), Some(left));
		assert!(s.focus_dir(Dir::Right));
		assert_eq!(s.focus_id(), Some(bottom));
		s.focus(top);
		assert!(s.focus_dir(Dir::Left));
		assert!(s.focus_dir(Dir::Right));
		assert_eq!(s.focus_id(), Some(top));
	}

	#[test]
	fn crossing_tabs_lands_on_the_block_along_the_edge_it_enters() {
		let mut s = session();
		assert!(!s.cross_tab(Dir::Right), "a lone tab has nowhere to go");
		let left = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let right = s.focus_id().expect("a pane");
		s.new_tab();
		let first = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		s.split(Axis::Column);
		s.select_tab(0);
		s.focus(left);
		assert!(s.cross_tab(Dir::Right));
		assert_eq!(s.focus_id(), Some(first), "the next tab's block along its left edge");
		assert!(s.cross_tab(Dir::Left));
		assert_eq!(s.focus_id(), Some(right), "the edge it comes in from, not the tab's focus");
		assert!(s.cross_tab(Dir::Left), "wraps past the first tab");
		assert_eq!(s.active, 1);
	}

	#[test]
	fn new_tabs_and_splits_open_the_chosen_kind_and_explicit_blocks_keep_theirs() {
		let settings =
			Settings { new_blocks: crate::settings::NewBlocks::Agent, ..Settings::default() };
		let mut s = Session::new(settings, PathBuf::from("/tmp"), true);
		let command = |s: &Session| s.focused().and_then(|p| p.command.clone());
		let agent = Some(String::from(crate::settings::DEFAULT_AGENT));
		assert_eq!(command(&s), agent, "the first tab");
		s.new_tab();
		assert_eq!(command(&s), agent);
		s.split(Axis::Column);
		assert_eq!(command(&s), agent);
		s.new_block(BlockKind::Shell);
		assert_eq!(command(&s), None, "New shell block ignores the setting");
		// A blank agent command leaves new tabs to the shell.
		s.settings.agent_command = String::from("  ");
		s.new_tab();
		assert_eq!(command(&s), None);
	}

	#[test]
	fn panes_with_nothing_to_inherit_start_in_the_start_folder() {
		let tmp = tempfile::tempdir().expect("tmp");
		let code = tmp.path().join("code");
		let project = tmp.path().join("project");
		std::fs::create_dir(&code).expect("code");
		std::fs::create_dir(&project).expect("project");
		let settings =
			Settings { start_folder: code.to_string_lossy().into_owned(), ..Settings::default() };
		let mut s = Session::new(settings, PathBuf::from("/tmp"), true);
		let cwd = |s: &Session| s.focused().map(|p| p.cwd.clone());
		// A new session's first tab has no pane to inherit from.
		s.new_space(None);
		assert_eq!(cwd(&s), Some(code.clone()));
		// ⌘T and splits keep the focused pane's folder.
		let focus = s.focus_id().expect("a pane");
		s.pane_mut(focus).expect("pane").cwd.clone_from(&project);
		s.new_tab();
		assert_eq!(cwd(&s), Some(project.clone()));
		s.split(Axis::Row);
		assert_eq!(cwd(&s), Some(project));
		// New tabs set to the start folder go there whatever is focused.
		s.settings.new_tabs = TabDir::Home;
		s.new_tab();
		assert_eq!(cwd(&s), Some(code));
		// A start folder that is gone starts at home.
		s.settings.start_folder = tmp.path().join("gone").to_string_lossy().into_owned();
		s.new_space(None);
		assert_eq!(cwd(&s), Some(home_dir()));
		// None set: where the window started, as before.
		s.settings.start_folder.clear();
		s.new_space(None);
		assert_eq!(cwd(&s), Some(PathBuf::from("/tmp")));
	}

	#[test]
	fn stay_holds_presses_on_other_sessions_tabs_only() {
		let mut s = session();
		let here = s.active;
		s.new_space(None);
		let there = s.active;
		s.new_tab();
		let beside = s.active;
		let current = s.space;
		// Back in the first session, its tab and the other session's.
		s.select_tab(here);
		assert!(!s.holds_press(there), "Switch, the default, never holds");
		s.settings.cross_session_click = CrossSessionClick::Stay;
		assert!(s.holds_press(there));
		assert!(!s.holds_press(here), "the current session's tabs still select");
		assert!(!s.holds_press(usize::MAX));
		// A deliberate choice still switches, and the session it lands in
		// is the current one: its tabs select again.
		s.select_tab(there);
		assert_eq!(s.space, current);
		assert!(!s.holds_press(beside));
		assert!(s.holds_press(here));
	}

	/// A shell session whose agent blocks open by `placement`.
	fn placing(placement: AgentPlacement) -> Session {
		let settings = Settings { agent_placement: placement, ..Settings::default() };
		Session::new(settings, PathBuf::from("/tmp"), true)
	}

	#[test]
	fn split_placement_opens_the_agent_beside_the_focused_pane() {
		let mut s = placing(AgentPlacement::Split);
		let shell = s.focus_id().expect("a pane");
		s.new_block(BlockKind::Agent);
		let agent = s.focus_id().expect("a pane");
		assert_eq!(s.tabs.len(), 1);
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![shell, agent]));
		assert!(s.focused().is_some_and(|p| p.command.is_some()));
	}

	#[test]
	fn new_tab_placement_opens_the_agent_in_a_tab_of_its_own() {
		let mut s = placing(AgentPlacement::NewTab);
		let shell = s.focus_id().expect("a pane");
		s.new_block(BlockKind::Agent);
		let agent = s.focus_id().expect("a pane");
		assert_eq!(s.tabs.len(), 2);
		assert_eq!(s.active, 1);
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![agent]));
		assert_eq!(s.tabs[0].root.leaves(), vec![shell]);
		// A shell block still splits.
		s.new_block(BlockKind::Shell);
		assert_eq!(s.tabs.len(), 2);
	}

	/// Gives pane `id` a terminal that has shown `output` (its far end
	/// discards input).
	fn showing(s: &mut Session, id: u64, output: &str) {
		let inbox = stencil_term::Inbox::new();
		let screen = stencil_term::Screen::with_config(
			80,
			24,
			profile::config(
				stencil_term::Theme::default(),
				profile::SCROLLBACK_LINES,
				Arc::new(stencil_lens::Registry::default()),
			),
		);
		s.pane_mut(id).expect("the pane").term =
			Some(Terminal::remote(screen, Box::new(Played), &inbox));
		inbox.push(output.as_bytes());
		s.poll();
	}

	#[test]
	fn replace_placement_takes_an_idle_lone_shells_place_and_splits_otherwise() {
		/// A prompt shell integration marked.
		const PROMPT: &str = "\x1b]133;A\x07$ ";
		// After an agent opens in a session whose lone shell showed
		// `output`: the tab's panes, the shell, the agent, and whether the
		// shell is gone.
		let open = |output: &str| {
			let mut s = placing(AgentPlacement::ReplaceIfAlone);
			let shell = s.focus_id().expect("a pane");
			showing(&mut s, shell, output);
			s.new_block(BlockKind::Agent);
			let agent = s.focus_id().expect("a pane");
			assert!(s.focused().is_some_and(|p| p.command.is_some()), "the agent has focus");
			(s.tab().map(|t| t.root.leaves()), shell, agent, s.pane(shell).is_none())
		};

		let (leaves, _, agent, ended) = open(PROMPT);
		assert_eq!(leaves, Some(vec![agent]));
		assert!(ended, "the idle shell ended");

		// A shell running a command is never replaced…
		let (leaves, shell, agent, ended) = open(&format!("{PROMPT}\x1b]133;C;cmdline=vim\x07"));
		assert_eq!(leaves, Some(vec![shell, agent]));
		assert!(!ended);
		// …nor one without shell integration, which never says it runs one.
		let (leaves, shell, agent, ended) = open("$ ");
		assert_eq!(leaves, Some(vec![shell, agent]));
		assert!(!ended);

		// Nor is an idle shell sharing its tab.
		let mut s = placing(AgentPlacement::ReplaceIfAlone);
		s.split(Axis::Row);
		let before = s.tab().map_or_default(|t| t.root.leaves());
		for &id in &before {
			showing(&mut s, id, PROMPT);
		}
		s.new_block(BlockKind::Agent);
		let after = s.tab().map_or_default(|t| t.root.leaves());
		assert_eq!(after.len(), before.len() + 1);
		assert!(before.iter().all(|id| after.contains(id)));
	}

	#[test]
	fn closing_the_last_pane_closes_its_tab_and_keeps_a_valid_active_index() {
		let mut s = session();
		s.new_tab();
		s.new_tab();
		assert_eq!(s.active, 2);
		s.close_focused();
		assert_eq!((s.tabs.len(), s.active), (2, 1));
		s.select_tab(0);
		s.close_focused();
		assert_eq!((s.tabs.len(), s.active), (1, 0));
		s.close_focused();
		assert!(s.tabs.is_empty());
		assert!(s.panes.is_empty());
		assert!(s.focused().is_none());
		// Splitting with nothing open opens a tab instead.
		s.split(Axis::Row);
		assert_eq!(s.tabs.len(), 1);
	}

	#[test]
	fn a_new_tab_opens_right_of_the_active_one_and_the_plus_buttons_last() {
		let mut s = session();
		let home = s.space;
		s.new_tab();
		s.new_space(None);
		let ids = |s: &Session| s.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
		let [first, second, theirs] = ids(&s)[..] else {
			panic!("three tabs");
		};
		s.switch_space(home);
		s.select_tab(0);
		s.new_tab();
		let new = s.tab().expect("the new tab").id;
		assert_eq!(ids(&s), [first, new, second, theirs]);
		assert_eq!(s.active, 1);

		s.select_tab(0);
		s.landing = Landing::Tab;
		s.new_tab();
		s.landing = Landing::Beside;
		let plus = s.tab().expect("the + tab").id;
		assert_eq!(ids(&s), [first, new, second, theirs, plus]);
		assert_eq!(s.active, 4);
	}

	#[test]
	fn what_a_program_says_it_does_marks_it_out_of_sight_in_place_of_its_notices() {
		/// A completion notification (OSC 99, its type `completion`
		/// base64-encoded as kitty's protocol has it).
		const COMPLETE: &str = "\x1b]99;t=Y29tcGxldGlvbg==;Complete\x1b\\";
		let mut s = session();
		let agent = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let other = s.focus_id().expect("a pane");
		let mut feeds = Vec::new();
		for id in [agent, other] {
			let feed = stencil_term::Inbox::new();
			let screen = stencil_term::Screen::new(80, 24);
			s.pane_mut(id).expect("the pane").term =
				Some(Terminal::remote(screen, Box::new(Played), &feed));
			feeds.push(feed);
		}
		let play = |s: &mut Session, pane: usize, output: &str| {
			feeds[pane].push(output.as_bytes());
			s.poll();
		};
		// omp on the left reports its status (OSC 7501); the program on the
		// right only its progress (OSC 9;4).
		play(&mut s, 0, "\x1b]133;A\x07$ \x1b]133;C;cmdline=omp\x07");
		play(&mut s, 1, "\x1b]133;A\x07$ \x1b]133;C;cmdline=claude\x07");
		s.focus(agent);
		let turns = |s: &Session| s.pane(agent).map_or_default(|p| p.turns);
		let entries = |s: &Session| {
			s.inbox
				.entries()
				.iter()
				.map(|e| (e.pane, e.alert, e.detail.clone()))
				.collect::<Vec<_>>()
		};
		// In sight, finished work counts but marks nothing.
		play(&mut s, 0, "\x1b]7501;state=working:app=omp\x07");
		assert!(s.pane(agent).is_some_and(Pane::busy));
		play(&mut s, 0, &format!("\x1b]7501;state=done:app=omp\x07{COMPLETE}"));
		assert_eq!((turns(&s), s.inbox.len()), (1, 0));
		assert!(!s.pane(agent).is_some_and(Pane::busy), "done is not running");
		// Out of sight (the window in the background) each state it enters
		// marks it with its message; its notices add nothing.
		s.set_window_focused(false);
		play(&mut s, 0, "\x1b]7501;state=working:app=omp\x07");
		play(&mut s, 0, "\x1b]7501;state=blocked:kind=permission:app=omp:msg=QWxsb3cgZWRpdD8=\x07");
		play(&mut s, 0, &format!("\x1b]7501;state=error:app=omp:msg=QnVpbGQgZmFpbGVk\x07{COMPLETE}"));
		assert_eq!(turns(&s), 1, "failing is not finishing");
		assert_eq!(s.tabs.first().and_then(|t| s.tab_alert(t)), Some(Alert::Failed));
		assert_eq!(entries(&s), [
			(agent, Alert::Failed, String::from("Build failed")),
			(agent, Alert::Waiting, String::from("Allow edit?")),
		]);
		// Progress standing in for a status never says it finished; the
		// program's notice is what waits.
		play(&mut s, 1, "\x1b]9;4;3\x07");
		assert!(s.pane(other).is_some_and(Pane::working));
		play(&mut s, 1, &format!("\x1b]9;4;0\x07{COMPLETE}"));
		assert_eq!(s.pane(other).map(|p| p.turns), Some(0));
		assert_eq!(entries(&s).first(), Some(&(other, Alert::Waiting, String::from("Complete"))));
	}

	#[test]
	fn program_status_refreshes_attention_and_progress_without_repeating_completion() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let feed = stencil_term::Inbox::new();
		s.pane_mut(id).expect("the pane").term =
			Some(Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Played), &feed));
		s.set_window_focused(false);
		let play = |s: &mut Session, report: &str| {
			feed.push(format!("\x1b]7501;{report}\x07").as_bytes());
			s.poll();
		};
		play(&mut s, "state=working:app=terraform:progress=25");
		assert_eq!(s.pane(id).and_then(Pane::progress), Some((ProgressState::Set, 25)));
		feed.push(b"\x1b]9;4;1;95\x07");
		s.poll();
		assert_eq!(s.pane(id).and_then(Pane::progress), Some((ProgressState::Set, 25)));
		play(&mut s, "state=working:app=terraform");
		assert_eq!(s.pane(id).and_then(Pane::progress), Some((ProgressState::Indeterminate, 0)));
		play(&mut s, "state=blocked:kind=permission:app=terraform:progress=60:msg=QWxsb3cgZWRpdD8=");
		let first = s.inbox.entries()[0].seq;
		play(&mut s, "state=blocked:kind=question:app=terraform:progress=75:msg=QWxsb3cgcnVuPw==");
		let entry = &s.inbox.entries()[0];
		assert_eq!((entry.seq, entry.count, entry.detail.as_str()), (first, 1, "Allow run?"));
		assert_eq!(s.pane(id).and_then(Pane::progress), Some((ProgressState::Paused, 75)));
		play(&mut s, "state=blocked:id=build/test:title=VGVzdHM=:msg=UmV0cnk/");
		assert_eq!(program::Program::of(s.pane(id).expect("the pane")), program::Program::Terraform);
		assert_eq!(
			(s.inbox.entries()[0].count, s.inbox.entries()[0].detail.as_str()),
			(2, "Tests: Retry?")
		);
		play(&mut s, "state=clear:id=build");
		assert_eq!(
			(s.inbox.entries()[0].count, s.inbox.entries()[0].detail.as_str()),
			(3, "Allow run?")
		);
		play(&mut s, "state=done:msg=UmVhZHk=");
		let first = s.inbox.entries()[0].seq;
		play(&mut s, "state=done:msg=UmVhZHkgdG8gcmV2aWV3");
		let entry = &s.inbox.entries()[0];
		assert_eq!((entry.seq, entry.count, entry.detail.as_str()), (first, 1, "Ready to review"));
		assert_eq!(s.pane(id).map(|p| p.turns), Some(1));
		assert_eq!(s.pane(id).and_then(Pane::progress), None);
		play(&mut s, "state=clear");
		assert_eq!(s.pane(id).and_then(Pane::progress), None, "legacy progress stays superseded");
		feed
			.push(b"\x1b]7501;state=blocked:msg=Rmlyc3Q/\x07\x1b]7501;state=blocked:msg=TmV4dD8=\x07");
		s.poll();
		let entry = &s.inbox.entries()[0];
		assert_eq!(entry.detail, "Next?", "one output batch keeps the latest question");
	}

	#[test]
	fn an_agent_turn_ends_for_plugins_unless_a_prompt_waits_for_it() {
		let mut s = session();
		let agent = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let other = s.focus_id().expect("a pane");
		let mut feeds = Vec::new();
		for id in [agent, other] {
			let feed = stencil_term::Inbox::new();
			let screen = stencil_term::Screen::new(80, 24);
			s.pane_mut(id).expect("the pane").term =
				Some(Terminal::remote(screen, Box::new(Played), &feed));
			feeds.push(feed);
		}
		let play = |s: &mut Session, pane: usize, output: &str| {
			feeds[pane].push(output.as_bytes());
			s.poll();
		};
		let ended = |s: &mut Session| -> Vec<(u64, TurnEnd)> {
			s.plugin_events
				.drain(..)
				.filter_map(|event| match event {
					crate::plugins::Event::AgentFinished { pane, end } => Some((pane, end)),
					_ => None,
				})
				.collect()
		};
		play(&mut s, 0, "\x1b]133;A\x07$ \x1b]133;C;cmdline=omp\x07");
		play(&mut s, 1, "\x1b]133;A\x07$ \x1b]133;C;cmdline=make\x07");
		play(&mut s, 0, "\x1b]7501;state=working:app=omp\x07");
		play(&mut s, 0, "\x1b]7501;state=done:app=omp\x07");
		assert_eq!(ended(&mut s), [(agent, TurnEnd::Done)]);
		// Other programs report their status too.
		play(&mut s, 1, "\x1b]7501;state=working\x07");
		play(&mut s, 1, "\x1b]7501;state=done\x07");
		assert_eq!(ended(&mut s), []);
		// Asked again mid-turn: the turn under way ends before the agent
		// takes the prompt up, which is no answer to it.
		play(&mut s, 0, "\x1b]7501;state=working:app=omp\x07");
		s.pane_mut(agent).expect("the agent").agent_pending = true;
		play(&mut s, 0, "\x1b]7501;state=done:app=omp\x07");
		assert_eq!(ended(&mut s), []);
		play(&mut s, 0, "\x1b]7501;state=working:app=omp\x07");
		play(&mut s, 0, "\x1b]7501;state=error:app=omp\x07");
		assert_eq!(ended(&mut s), [(agent, TurnEnd::Failed)]);
		s.close_pane(agent);
		assert_eq!(ended(&mut s), [(agent, TurnEnd::Closed)]);
	}

	#[test]
	fn zoom_needs_several_panes_and_ends_when_focus_moves() {
		let mut s = session();
		s.toggle_zoom();
		assert!(!s.tab().is_some_and(|t| t.zoomed));
		s.split(Axis::Row);
		s.toggle_zoom();
		assert_eq!(s.tab().map(Tab::visible).map(|v| v.len()), Some(1));
		s.focus_cycle(1);
		assert!(!s.tab().is_some_and(|t| t.zoomed));
	}

	#[test]
	fn focusing_a_pane_switches_to_its_tab_and_seeing_it_clears_its_alert() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.new_tab();
		if let Some(p) = s.pane_mut(first) {
			p.alert = Some(Alert::Bell);
		}
		assert_eq!(s.tabs.first().and_then(|t| s.tab_alert(t)), Some(Alert::Bell));
		s.focus(first);
		assert_eq!(s.active, 0);
		assert_eq!(s.pane(first).and_then(|p| p.alert), Some(Alert::Bell), "a hop keeps it");
		s.seen();
		assert_eq!(s.pane(first).and_then(|p| p.alert), None);
	}

	#[test]
	fn moving_a_tabs_only_pane_into_another_tab_closes_the_empty_tab() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.new_tab();
		s.split(Axis::Row);
		let moved = s.focus_id().expect("a pane");
		// A split pane breaks out into a tab of its own, then goes back.
		assert!(s.move_pane_to_new_tab(moved));
		assert_eq!(s.tabs.len(), 3);
		assert!(!s.move_pane_to_new_tab(moved));
		assert!(s.move_pane_to_tab(first, 2));
		s.focus(first);
		assert_eq!(s.tabs.len(), 2);
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![moved, first]));
		assert_eq!(s.focus_id(), Some(first));
		assert_eq!(s.panes.len(), 3);
		assert!(!s.move_pane(first, first, Place::Swap));
	}

	#[test]
	fn panes_move_into_other_sessions_on_their_host_only() {
		let mut s = session();
		let home = s.space;
		s.split(Axis::Row);
		let moved = s.focus_id().expect("a pane");
		let other = s.new_space(Some(String::from("other")));
		let theirs = s.focus_id().expect("a pane");
		s.switch_space(home);
		// A split pane breaks out into a new last tab of the other session.
		assert!(s.move_pane_to_space(moved, other));
		assert_eq!(s.space, home, "core move does not reveal");
		s.focus(moved);
		assert_eq!(s.space, other);
		assert_eq!(s.focus_id(), Some(moved));
		assert_eq!(s.space_tabs(other).len(), 2);
		assert_eq!(s.space_tabs(home).len(), 1);
		// A tab's only pane takes its tab (name and all) back home.
		let index = s.active;
		s.tabs[index].name = Some(String::from("named"));
		assert!(s.move_pane_to_space(moved, home));
		assert_eq!(s.space, other, "core move does not reveal");
		s.focus(moved);
		assert_eq!(s.space, home);
		assert_eq!(s.tab().and_then(|t| t.name.as_deref()), Some("named"));
		assert_eq!(s.space_tabs(other).len(), 1);
		assert!(!s.move_pane_to_space(moved, home), "already its tab in that session");
		// Switching back shows the other session's own tab, not the one gone.
		s.switch_space(other);
		assert_eq!(s.focus_id(), Some(theirs));
		// Another host's session and tabs refuse it, with a toast.
		let remote = hosts::tagged(1, 50);
		s.spaces.push(Space {
			id:     remote,
			name:   String::from("far"),
			key:    webdata::space_key(),
			locked: false,
			folded: false,
			note:   None,
			park:   Park::default(),
		});
		s.tabs.push(Tab {
			id:      hosts::tagged(1, 51),
			space:   remote,
			name:    None,
			color:   None,
			limits:  Limits::NONE,
			root:    Node::Leaf(hosts::tagged(1, 52)),
			focus:   hosts::tagged(1, 52),
			zoomed:  false,
			pips:    Vec::new(),
			glimpse: None,
		});
		let before = s.tabs.len();
		s.toasts.clear();
		assert!(!s.move_pane_to_space(theirs, remote));
		assert!(!s.move_pane_to_tab(theirs, before - 1));
		assert_eq!(s.tabs.len(), before);
		assert_eq!(s.focus_id(), Some(theirs));
		assert_eq!(s.toasts.len(), 2);
	}

	#[test]
	fn show_previous_tab_toggles_between_the_last_two() {
		let mut s = session();
		s.new_tab();
		s.new_tab();
		s.select_tab(0);
		assert!(s.show_previous_tab());
		assert_eq!(s.active, 2);
		assert!(s.show_previous_tab());
		assert_eq!(s.active, 0);
		s.close_tab(2);
		assert!(!s.show_previous_tab());
	}

	#[test]
	fn moving_a_tab_wraps_and_keeps_it_active() {
		let mut s = session();
		s.new_tab();
		s.new_tab();
		let ids = |s: &Session| s.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
		let before = ids(&s);
		s.move_tab(1);
		assert_eq!(ids(&s), [before[2], before[0], before[1]]);
		assert_eq!(s.active, 0);
		s.move_tab(-1);
		assert_eq!(ids(&s), before);
		assert_eq!(s.active, 2);
	}

	#[test]
	fn moving_a_tab_to_a_place_steps_over_its_own_session_only_and_keeps_the_active_tab() {
		let mut s = session();
		let first = s.space;
		s.new_tab();
		let second = s.new_space(Some(String::from("api")));
		s.new_tab();
		s.switch_space(first);
		// Its third tab comes after the other session's in `tabs`.
		s.new_tab();
		let ids = |s: &Session, space: u64| {
			s.space_tabs(space)
				.iter()
				.map(|&i| s.tabs[i].id)
				.collect::<Vec<_>>()
		};
		let (a, b) = (ids(&s, first), ids(&s, second));
		let others: Vec<usize> = s.space_tabs(second);
		s.select_numbered_tab(1);
		s.move_tab_to(a[0], 2);
		assert_eq!(ids(&s, first), [a[1], a[2], a[0]]);
		assert_eq!(ids(&s, second), b);
		assert_eq!(s.space_tabs(second), others);
		assert_eq!(s.tab().map(|t| t.id), Some(a[1]));
		s.move_tab_to(a[0], 0);
		assert_eq!(ids(&s, first), a);
		// Past the end lands last.
		s.move_tab_to(a[1], 9);
		assert_eq!(ids(&s, first), [a[0], a[2], a[1]]);
		assert_eq!(s.tab().map(|t| t.id), Some(a[1]));
	}

	#[test]
	fn moving_a_whole_tab_keeps_its_panes_and_the_other_active_tab() {
		let mut s = session();
		let source = s.space;
		s.split(Axis::Row);
		let floating = s.focus_id().unwrap();
		assert!(s.float(floating, None, None));
		s.split(Axis::Column);
		s.rename_tab(Some("server"));
		let id = s.tab().unwrap().id;
		s.color_tab(id, Some(TabColor::Teal));
		let mut moved = s.tab().unwrap().clone();
		let destination = s.new_space(Some(String::from("website")));
		let active = s.tab().unwrap().id;
		moved.space = destination;

		assert!(s.move_tab_to_space(id, destination));
		assert_eq!(s.tab().unwrap().id, active);
		assert_eq!(s.tabs.last(), Some(&moved));
		for pane in moved.blocks() {
			assert_eq!(s.pane_space(pane), Some(destination));
			assert!(s.pane(pane).is_some());
		}
		s.switch_space(source);
		assert!(s.tab().is_none(), "the emptied session must not recall the moved tab");
		s.switch_space(destination);
		assert_eq!(s.tab().unwrap().id, active);
	}

	#[test]
	fn moving_the_active_tab_selects_a_source_neighbor_or_leaves_it_empty() {
		let mut s = session();
		let source = s.space;
		let first = s.tab().unwrap().id;
		s.new_tab();
		let second = s.tab().unwrap().id;
		s.new_tab();
		let third = s.tab().unwrap().id;
		let destination = s.new_space(None);
		s.switch_space(source);
		s.select_numbered_tab(1);

		assert!(s.move_tab_to_space(second, destination));
		assert_eq!(s.space, source);
		assert_eq!(s.tab().unwrap().id, third, "prefer the next source tab");
		assert!(s.move_tab_to_space(third, destination));
		assert_eq!(s.tab().unwrap().id, first, "fall back to the previous source tab");
		assert!(s.move_tab_to_space(first, destination));
		assert_eq!(s.space, source);
		assert!(s.tab().is_none());
	}

	#[test]
	fn empty_sessions_close_once_asked_but_locked_parked_and_last_ones_stay() {
		let mut s = session();
		let ids = |s: &Session| s.spaces.iter().map(|sp| sp.id).collect::<Vec<_>>();
		let first = s.space;
		let locked = s.new_space(Some(String::from("locked")));
		s.set_locked(locked, true);
		s.close_tab(s.active);
		let parked = s.new_space(Some(String::from("parked")));
		let pane = s.focus_id().unwrap();
		assert!(s.park_pane(pane));
		let shown = s.new_space(Some(String::from("shown")));
		s.close_tab(s.active);
		s.close_empty_spaces();
		assert_eq!(ids(&s), [first, locked, parked, shown], "off by default");

		s.settings.close_empty_sessions = true;
		s.close_empty_spaces();
		assert_eq!(ids(&s), [first, locked, parked]);
		assert_eq!(s.space, parked, "back to the session shown before");

		// Of sessions all empty, the one shown stays.
		s.set_locked(locked, false);
		s.close_pane(pane);
		s.switch_space(first);
		s.close_tab(s.active);
		s.close_empty_spaces();
		assert_eq!((ids(&s), s.space), (vec![first], first));
	}

	#[test]
	fn moving_a_tab_rejects_missing_same_and_cross_host_destinations() {
		let mut s = session();
		let id = s.tab().unwrap().id;
		let remote = hosts::tagged(1, 50);
		s.spaces.push(Space {
			id:     remote,
			name:   String::from("remote"),
			key:    webdata::space_key(),
			locked: false,
			folded: false,
			note:   None,
			park:   Park::default(),
		});
		let before = s.tabs.clone();
		assert!(!s.move_tab_to_space(id, s.space));
		assert!(!s.move_tab_to_space(id, u64::MAX));
		assert!(!s.move_tab_to_space(u64::MAX, remote));
		assert!(!s.move_tab_to_space(id, remote));
		assert_eq!(s.tabs, before);
		assert_eq!(s.tab().unwrap().id, id);
	}

	#[test]
	fn tab_titles_prefer_the_name_then_the_pane() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let title = |s: &Session| s.tab().map_or_default(|t| s.tab_title(t));
		assert_eq!(title(&s), "tmp");
		if let Some(p) = s.pane_mut(id) {
			p.title = String::from("vim notes.md");
		}
		assert_eq!(title(&s), "vim notes.md");
		s.rename_tab(Some("  build "));
		assert_eq!(title(&s), "build");
		s.rename_tab(Some(" "));
		assert_eq!(title(&s), "vim notes.md");
	}

	#[test]
	fn tab_rest_names_the_blocks_the_title_leaves_out() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let second = s.focus_id().expect("a pane");
		for (id, title) in [(first, "omp: review"), (second, "omp: fix")] {
			s.pane_mut(id).expect("the pane").title = title.to_owned();
		}
		let rest = |s: &Session| s.tab().map_or_default(|t| s.tab_rest(t));
		// The title names the focused pane; the other goes by its own title.
		assert_eq!(rest(&s), ["omp: review"]);
		s.focus(first);
		assert_eq!(rest(&s), ["omp: fix"]);
		// A name stands for no pane: every one is listed, in reading order.
		s.rename_tab(Some("work"));
		assert_eq!(rest(&s), ["omp: review", "omp: fix"]);
	}

	#[test]
	fn shell_titles_that_restate_the_directory_fall_back_to_its_name() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let label = |s: &mut Session, title: &str| {
			let p = s.pane_mut(id).expect("the pane");
			p.title = title.to_owned();
			p.label()
		};
		// The shell on studio reported /tmp.
		s.pane_mut(id).expect("the pane").cwd_host = Some(String::from("studio.lan"));
		assert_eq!(label(&mut s, "can@studio:/tmp"), "tmp");
		assert_eq!(label(&mut s, "can@studio: /tmp"), "tmp");
		assert_eq!(label(&mut s, "/tmp"), "tmp");
		assert_eq!(label(&mut s, "tmp"), "tmp");
		assert_eq!(label(&mut s, "can@studio:/tmp/other"), "can@studio:/tmp/other");
		assert_eq!(label(&mut s, "vim: notes.md"), "vim: notes.md");
		// Another machine's /tmp is another directory.
		assert_eq!(label(&mut s, "can@build:/tmp"), "can@build:/tmp");
		// An ssh that reports no directory: its `~` isn't this machine's home.
		let p = s.pane_mut(id).expect("the pane");
		(p.cwd, p.cwd_host) = (home_dir(), None);
		assert_eq!(label(&mut s, "can@far.invalid: ~"), "can@far.invalid: ~");
		if let Some(me) = stencil_sys::user::host_name() {
			assert_eq!(label(&mut s, &format!("can@{me}: ~")), "~");
		}
	}

	/// The far end of a pane whose output the test plays (here, and in the
	/// view's tests): input goes nowhere.
	pub struct Played;

	impl stencil_term::Link for Played {
		fn write(&mut self, _: &[u8]) {}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	#[test]
	fn a_surface_program_is_not_named_after_the_command_line_that_started_it() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let inbox = stencil_term::Inbox::new();
		let screen = stencil_term::Screen::with_config(
			80,
			24,
			profile::config(
				stencil_term::Theme::default(),
				profile::SCROLLBACK_LINES,
				Arc::new(stencil_lens::Registry::default()),
			),
		);
		s.pane_mut(id).expect("the pane").term =
			Some(Terminal::remote(screen, Box::new(Played), &inbox));
		let play = |s: &mut Session, output: &str| {
			inbox.push(output.as_bytes());
			s.poll();
			s.pane(id).map_or_default(Pane::label)
		};
		let tsp = |verb: &str, body: serde_json::Value| format!("\x1b_tsp;{verb};{body}\x1b\\");
		let open =
			|id: &str| tsp("o", serde_json::json!({"id": id, "mode": "inline", "title": "omp"}));
		let close = tsp("x", serde_json::json!({"id": "s:1", "keep": true}));
		// zsh's preexec: the command starts and the shell titles the pane
		// with its line.
		let preexec = "\x1b]133;C;cmdline=bun\\ cli.ts\x07\x1b]2;bun cli.ts\x07";
		assert_eq!(play(&mut s, preexec), "bun cli.ts");
		// omp opens its surface before it titles the session: the
		// surface's title stands in.
		assert_eq!(play(&mut s, &open("s:1")), "omp");
		assert_eq!(play(&mut s, "\x1b]0;Ack path refactor\x07"), "Ack path refactor");
		// A stop/start cycle in the same command (an external editor)
		// keeps the program's title, even one set just before its surface
		// is adopted.
		let stop = format!("{close}\x1b]0;π > Ack path refactor\x07");
		assert_eq!(play(&mut s, &stop), "π > Ack path refactor");
		let adopt = tsp("o", serde_json::json!({"id": "s:1", "mode": "inline", "adopt": true}));
		let resume = format!("\x1b]0;Ack path refactor\x07{adopt}");
		assert_eq!(play(&mut s, &resume), "Ack path refactor");
		// The next command's first surface drops its shell title again.
		let exit = format!("{close}\x1b]133;D;0\x07\x1b]2;/tmp\x07");
		assert_eq!(play(&mut s, &exit), "tmp");
		assert_eq!(play(&mut s, preexec), "bun cli.ts");
		assert_eq!(play(&mut s, &open("s:2")), "omp");
	}

	#[test]
	fn a_streamed_surface_frame_changes_the_pane_screen_not_the_session() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let inbox = stencil_term::Inbox::new();
		let screen = stencil_term::Screen::with_config(
			80,
			24,
			profile::config(
				stencil_term::Theme::default(),
				profile::SCROLLBACK_LINES,
				Arc::new(stencil_lens::Registry::default()),
			),
		);
		s.pane_mut(id).expect("the pane").term =
			Some(Terminal::remote(screen, Box::new(Played), &inbox));
		let play = |s: &mut Session, output: &str| {
			inbox.push(output.as_bytes());
			s.poll()
		};
		let tsp = |verb: &str, body: serde_json::Value| format!("\x1b_tsp;{verb};{body}\x1b\\");
		let frame = |seq: u64, ops: serde_json::Value| {
			tsp("f", serde_json::json!({"sf": "s:1", "s": seq, "ops": ops}))
		};
		play(&mut s, "\x1b]133;C;cmdline=omp\x07");
		let open = tsp("o", serde_json::json!({"id": "s:1", "mode": "inline", "title": "omp"}));
		assert_eq!(play(&mut s, &open), Polled::State, "the command's first surface");
		let add = serde_json::json!([["add", "main", "s:1", null,
			{"id": "main", "k": "col", "c": [{"id": "t", "k": "text", "p": {"text": "a"}}]}]]);
		assert_eq!(play(&mut s, &frame(1, add)), Polled::State, "what the views read is noted");
		let version = s.version;
		let set = |text: &str| serde_json::json!([["set", "t", {"text": text}]]);
		for (seq, text) in [(2, "b"), (3, "c")] {
			assert_eq!(play(&mut s, &frame(seq, set(text))), Polled::Screens, "frame {seq}");
		}
		assert_eq!(s.version, version, "a streamed frame publishes nothing");
		// Another event in the same poll is state.
		let rang = format!("{}\x07", frame(4, set("d")));
		assert_eq!(play(&mut s, &rang), Polled::State);
	}

	#[test]
	fn tab_navigation_stays_inside_the_current_space() {
		let mut s = session();
		s.new_tab();
		let first_space = s.space;
		let first_tabs: Vec<u64> = s
			.space_tabs(first_space)
			.iter()
			.map(|&i| s.tabs[i].id)
			.collect();
		let second = s.new_space(Some(String::from("api")));
		s.new_tab();
		s.new_tab();
		let second_tabs: Vec<u64> = s.space_tabs(second).iter().map(|&i| s.tabs[i].id).collect();
		assert_eq!(second_tabs.len(), 3);
		let active_id = |s: &Session| s.tab().map(|t| t.id);
		// Cycling wraps within the space, never into the other one.
		for _ in 0..4 {
			s.cycle_tab(1);
			assert!(second_tabs.contains(&active_id(&s).expect("a tab")));
		}
		s.select_numbered_tab(0);
		assert_eq!(active_id(&s), Some(second_tabs[0]));
		s.select_numbered_tab(5);
		assert_eq!(active_id(&s), Some(second_tabs[0]));
		// Moving a tab reorders only its space's tabs.
		s.move_tab(-1);
		let moved: Vec<u64> = s.space_tabs(second).iter().map(|&i| s.tabs[i].id).collect();
		assert_eq!(moved, [second_tabs[1], second_tabs[2], second_tabs[0]]);
		assert_eq!(active_id(&s), Some(second_tabs[0]));
		// Switching back lands on the tab the space showed last.
		s.switch_space(first_space);
		assert_eq!(active_id(&s), Some(first_tabs[1]));
		s.select_numbered_tab(0);
		s.switch_space(second);
		assert_eq!(active_id(&s), Some(second_tabs[0]));
		// Selecting another space's tab by index switches to its space.
		let other = s.space_tabs(first_space)[0];
		s.select_tab(other);
		assert_eq!(s.space, first_space);
	}

	#[test]
	fn tab_navigation_across_sessions_runs_on_into_the_next_and_wraps() {
		let mut s = session();
		s.new_tab();
		let first = s.space;
		let second = s.new_space(Some(String::from("api")));
		s.new_tab();
		let ids = |s: &Session, space: u64| -> Vec<u64> {
			s.space_tabs(space).iter().map(|&i| s.tabs[i].id).collect()
		};
		let (a, b) = (ids(&s, first), ids(&s, second));
		let all: Vec<u64> = a.iter().chain(&b).copied().collect();
		assert_eq!(all.len(), 4);
		s.select_tab(s.space_tabs(first)[0]);
		let active = |s: &Session| (s.space, s.tab().map(|t| t.id));
		// Forwards: through the first session, on into the second, back round.
		for step in 1..=4 {
			s.cycle_tab_across(1);
			let id = all[step % 4];
			let space = if a.contains(&id) { first } else { second };
			assert_eq!(active(&s), (space, Some(id)), "step {step}");
		}
		// Backwards from the first tab: the last session's last tab.
		s.cycle_tab_across(-1);
		assert_eq!(active(&s), (second, Some(b[1])));
		s.cycle_tab_across(-1);
		s.cycle_tab_across(-1);
		assert_eq!(active(&s), (first, Some(a[1])));
	}

	#[test]
	fn closing_the_current_space_moves_to_its_neighbor_and_ends_its_panes() {
		let mut s = session();
		let default = s.space;
		let a = s.new_space(Some(String::from("a")));
		let b = s.new_space(Some(String::from("b")));
		s.split(Axis::Row);
		let panes = s.panes.len();
		s.switch_space(a);
		s.close_space(a);
		assert_eq!(s.space, b, "the next space takes over");
		assert!(s.tab().is_some_and(|t| t.space == b));
		assert_eq!(s.panes.len(), panes - 1);
		s.close_space(b);
		assert_eq!(s.space, default, "the last one falls back to the previous");
		assert!(s.tab().is_some_and(|t| t.space == default));
		s.close_space(default);
		assert_eq!(s.spaces.len(), 1, "the only space stays, empty");
		assert!(s.tabs.is_empty() && s.panes.is_empty() && s.tab().is_none());
		s.rename_space(default, String::from("  "));
		assert_eq!(s.current_space().name, DEFAULT_SPACE);
		s.rename_space(default, String::from(" work "));
		assert_eq!(s.current_space().name, "work");
	}

	#[test]
	fn moving_a_space_reorders_the_switcher_and_keeps_the_current_one() {
		let mut s = session();
		let first = s.space;
		let a = s.new_space(Some(String::from("a")));
		let b = s.new_space(Some(String::from("b")));
		let order = |s: &Session| s.spaces.iter().map(|sp| sp.id).collect::<Vec<_>>();
		s.move_space_to(b, 0);
		assert_eq!(order(&s), [b, first, a]);
		assert_eq!(s.space, b, "the current session stays current");
		// Past the end lands last.
		s.move_space_to(b, 9);
		assert_eq!(order(&s), [first, a, b]);
		s.move_space(first, -1);
		assert_eq!(order(&s), [a, b, first], "up from the top wraps to the bottom");
		s.move_space(a, 1);
		assert_eq!(order(&s), [b, a, first]);
		let version = s.version;
		s.move_space_to(a, 1);
		assert_eq!(s.version, version, "staying put changes nothing");
	}

	#[test]
	fn only_closing_the_shown_space_melts_the_window() {
		let mut s = session();
		let shown = s.space;
		let other = s.new_space(Some(String::from("other")));
		s.switch_space(shown);
		s.close_space(other);
		assert!(!s.melt, "a space out of sight closes in place");
		assert_eq!(s.space, shown);
		s.close_space(shown);
		assert!(s.melt);
	}

	/// The `session_ended` events since the last look: (session, shown).
	fn ended(s: &mut Session) -> Vec<(u64, bool)> {
		s.plugin_events
			.drain(..)
			.filter_map(|e| match e {
				crate::plugins::Event::SessionEnded { session, shown, .. } => Some((session, shown)),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn switchers_list_spaces_most_recently_shown_first() {
		let mut s = session();
		let a = s.new_space(Some(String::from("a")));
		let b = s.new_space(Some(String::from("b")));
		let c = s.new_space(Some(String::from("c")));
		s.switch_space(a);
		s.switch_space(b);
		s.switch_space(c);
		let mut ids: Vec<u64> = s.spaces.iter().map(|x| x.id).collect();
		ids.sort_by_key(|&id| s.switcher_rank(id));
		assert_eq!(ids[..4], [b, c, a, ids[3]], "previous, current, then older");
		assert_ne!(ids[3], c);
	}

	#[test]
	fn closing_the_shown_space_goes_back_to_the_one_shown_before_it() {
		let mut s = session();
		let first = s.space;
		let a = s.new_space(Some(String::from("a")));
		let b = s.new_space(Some(String::from("b")));
		let c = s.new_space(Some(String::from("c")));
		s.switch_space(a);
		s.switch_space(c);
		ended(&mut s);
		s.close_space(c);
		assert_eq!(s.space, a, "back where the user came from, not c's neighbour b");
		assert!(s.tab().is_some_and(|t| t.space == a));
		assert_eq!(ended(&mut s), [(c, true)]);
		s.switch_space(first);
		s.switch_space(b);
		s.close_space(first);
		assert_eq!(s.space, b, "a space out of sight goes without a switch");
		assert_eq!(ended(&mut s), [(first, false)]);
		// The space shown before b is gone: the one before that.
		s.close_space(b);
		assert_eq!(s.space, a);
		assert_eq!(ended(&mut s), [(b, true)]);
		// The only space stays, empty: it did not end.
		s.close_space(a);
		assert_eq!(s.spaces.len(), 1);
		assert!(ended(&mut s).is_empty());
	}

	#[test]
	fn a_block_ending_on_success_ends_its_session_only_when_it_succeeds() {
		let mut s = session();
		let home = s.space;
		let other = s.new_space(Some(String::from("other")));
		let work = s.new_space(Some(String::from("work")));
		let run = s.focus_id().expect("work's first block");
		s.pane_mut(run).expect("the block").end_on_success = true;
		s.split(Axis::Row);
		let beside = s.focus_id().expect("the split");
		s.switch_space(home);
		s.switch_space(work);
		ended(&mut s);
		assert!(!s.end_session_on_success(run, 1), "a failure leaves the session");
		assert!(!s.end_session_on_success(run, 130), "so does a signal");
		assert!(!s.end_session_on_success(beside, 0), "only the marked block ends it");
		s.set_locked(work, true);
		assert!(!s.end_session_on_success(run, 0), "a locked session stays");
		s.set_locked(work, false);
		assert!(s.space_of(work).is_some() && s.pane(run).is_some());
		assert!(ended(&mut s).is_empty());
		assert!(s.end_session_on_success(run, 0));
		assert!(s.space_of(work).is_none());
		assert!(s.pane(run).is_none() && s.pane(beside).is_none(), "its blocks end with it");
		assert_eq!(s.space, home, "back to the session shown before, not its neighbour");
		assert!(s.space_of(other).is_some());
		assert_eq!(ended(&mut s), [(work, true)]);
	}

	#[test]
	fn random_space_names_are_two_words_distinct_and_fixed_when_ephemeral() {
		let names = |s: &mut Session| {
			(0..6)
				.map(|_| {
					let id = s.new_space(None);
					s.space_of(id).map_or_default(|x| x.name.clone())
				})
				.collect::<Vec<_>>()
		};
		let first = names(&mut session());
		assert_eq!(first, names(&mut session()), "headless sessions name spaces alike");
		assert_eq!(session().current_space().name, DEFAULT_SPACE);
		for (i, name) in first.iter().enumerate() {
			assert_eq!(name.split(' ').count(), 2, "{name}");
			assert!(!first[..i].contains(name), "{name} repeats");
		}
	}

	/// A limited tab's programs start in its sandbox: its restarted pane
	/// and a split into it do, a new tab's pane doesn't, and lifting the
	/// limits restarts them unconfined. A daemon that would ignore the
	/// limits starts nothing there and the pane says why.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	#[test]
	fn a_limited_tabs_panes_start_in_its_sandbox() {
		use std::num::{NonZeroU16, NonZeroU32};

		use crate::daemon::{
			client::{self, Welcome},
			identity::Identity,
			wire::{LIMITS_LEVEL, Request},
		};

		let attached = |level| {
			let room = Room { cpus: 8, memory_mib: 16_384 };
			let (client, sent) = client::recording(level, Some(room));
			let welcome = Welcome {
				ids:      1 << 20,
				layout:   None,
				identity: Identity::local(),
				conn:     1,
				build:    None,
				version:  level,
				plugins:  None,
				window:   Some(String::new()),
			};
			let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
			let mut s = Session::new(settings, std::env::temp_dir(), true);
			s.attach(client, welcome);
			s.set_wake(Wake::Noop);
			(s, sent)
		};
		let spawns = |sent: &parking_lot::Mutex<Vec<Request>>| -> Vec<(u64, Option<TabLimits>)> {
			let sent = sent.lock();
			let spawns = sent.iter().filter_map(|r| match r {
				Request::Spawn(spawn) => Some((spawn.pane, spawn.limits)),
				_ => None,
			});
			spawns.collect()
		};
		let limits = Limits { cpus: NonZeroU16::new(2), memory_mib: NonZeroU32::new(4096) };

		let (mut s, sent) = attached(LIMITS_LEVEL);
		let (tab, first) = s.tab().map(|t| (t.id, t.focus)).expect("a tab");
		assert_eq!(s.limits_room(tab), Ok(Room { cpus: 8, memory_mib: 16_384 }));
		sent.lock().clear();
		s.limit_tab(tab, limits);
		s.split(Axis::Row);
		let split = s.focus_id().expect("a split");
		s.new_tab_in(std::env::temp_dir());
		let other = s.focus_id().expect("a new tab's pane");
		let confined = Some(TabLimits { tab: hosts::native(tab), limits });
		assert_eq!(spawns(&sent), [
			(hosts::native(first), confined),
			(hosts::native(split), confined),
			(hosts::native(other), None),
		]);
		sent.lock().clear();
		s.limit_tab(tab, Limits::NONE);
		let lifted = spawns(&sent);
		assert_eq!(lifted, [(hosts::native(first), None), (hosts::native(split), None)]);

		let (mut s, sent) = attached(LIMITS_LEVEL - 1);
		let (tab, first) = s.tab().map(|t| (t.id, t.focus)).expect("a tab");
		assert!(s.limits_room(tab).is_err(), "an older daemon has no room to give");
		sent.lock().clear();
		s.limit_tab(tab, limits);
		assert!(spawns(&sent).is_empty(), "nothing starts unconfined");
		assert!(s.pane(first).is_some_and(|p| p.error.is_some()), "the pane says why");
	}

	/// A daemon of the pull level sends no screen with its welcome: a
	/// window launching against it (a relaunch, Tern's restart) takes the
	/// panes its structure names for the programs it runs, never for panes
	/// to start (a `Spawn` of a running pane's id hung up every agent in
	/// them once). Each takes its screen as it comes; one the daemon runs
	/// no more starts, as at a launch against a daemon that pushes.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	#[test]
	fn a_launch_never_starts_the_panes_its_daemon_runs() {
		use bytes::Bytes;

		use crate::daemon::{
			client::{self, Client, Welcome},
			identity::Identity,
			wire::{PULL_LEVEL, Reply, Request},
		};

		// The structure the daemon kept: a tab with one shell.
		let kept = session();
		let pane = kept.focus_id().expect("a pane");
		let native = hosts::native(pane);
		let layout = serde_json::to_string(&kept.structure(hosts::LOCAL)).expect("a structure");
		let launch = |level| -> (Session, Client, Arc<parking_lot::Mutex<Vec<Request>>>) {
			let (client, sent) = client::recording(level, None);
			let welcome = Welcome {
				ids:      1 << 20,
				layout:   Some(layout.clone()),
				identity: Identity::local(),
				conn:     1,
				build:    None,
				version:  level,
				plugins:  None,
				window:   Some(String::new()),
			};
			let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
			let mut s = Session::new(settings, std::env::temp_dir(), true);
			s.attach(client.clone(), welcome);
			s.set_wake(Wake::Noop);
			(s, client, sent)
		};
		let started = |sent: &parking_lot::Mutex<Vec<Request>>| {
			sent
				.lock()
				.iter()
				.any(|r| matches!(r, Request::Spawn(spawn) if spawn.pane == native))
		};
		let synced = |gone| Reply::Synced {
			pane: native,
			seq: 0,
			lines: 0,
			replayed: false,
			gone,
			generation: 0,
		};

		// It runs there: its screen is asked for and shows.
		let (mut s, client, sent) = launch(PULL_LEVEL);
		assert!(!started(&sent), "the running pane is not started again");
		assert!(s.pane(pane).is_some_and(|p| p.term.is_none() && p.alive()), "it waits");
		client.hear(Reply::Panes { epoch: 1, panes: vec![native] });
		s.poll();
		let asked = sent
			.lock()
			.iter()
			.any(|r| matches!(r, Request::Sync { pane: p, .. } if *p == native));
		assert!(asked, "its screen is asked for");
		let screen = stencil_term::Screen::with_config(80, 24, stencil_term::Config::default());
		client.hear(Reply::Snapshot {
			pane:      native,
			cols:      80,
			rows:      24,
			exited:    None,
			keep_open: false,
			screen:    Bytes::from(screen.save()),
		});
		client.hear(synced(false));
		s.poll();
		assert!(s.pane(pane).is_some_and(|p| p.term.is_some()), "it shows its screen");
		assert!(!started(&sent));

		// The daemon lists the panes it runs without it: it starts here.
		let (mut s, client, sent) = launch(PULL_LEVEL);
		client.hear(Reply::Panes { epoch: 1, panes: Vec::new() });
		s.poll();
		assert!(started(&sent), "a pane the daemon doesn't run starts");

		// Gone as its screen is asked for: it starts here.
		let (mut s, client, sent) = launch(PULL_LEVEL);
		client.hear(Reply::Panes { epoch: 1, panes: vec![native] });
		s.poll();
		assert!(!started(&sent));
		client.hear(synced(true));
		s.poll();
		assert!(started(&sent), "a pane the daemon found gone starts");

		// A daemon that pushes sent its screens with the welcome: none came
		// for the pane, so it runs no such pane and the pane starts.
		let (_, _, sent) = launch(PULL_LEVEL - 1);
		assert!(started(&sent));
	}

	#[test]
	fn durations_read_at_every_scale() {
		assert_eq!(duration(Duration::from_millis(850)), "850ms");
		assert_eq!(duration(Duration::from_millis(12_340)), "12.3s");
		assert_eq!(duration(Duration::from_secs(245)), "4m 05s");
		assert_eq!(duration(Duration::from_mins(62)), "1h 02m");
	}
}
