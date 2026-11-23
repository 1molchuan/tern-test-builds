//! The daemon's side (see the [module docs](super)): one loop over the
//! notes other threads and tasks send, a connection task per attached
//! window, and each pane's terminal reading its pseudoterminal (on Unix a
//! thread only while output flows, `stencil_term`'s poller otherwise),
//! which queues the output and sends a note ([`Note::Pane`]) for the loop
//! to parse it. On Unix the loop polls a wake socket the other threads
//! (and a stop signal's handler) poke after each note; on Windows it waits
//! on the note channel itself, which each pane's exit thread feeds too.
//!
//! Only the daemon's own user (and on Unix root: the network service's
//! proxy) may talk to it ([`transport`](super::transport) sees to it). A
//! connection must say hello before anything but `Whoami`, or it is
//! dropped. Its first frame also picks its protocol: protobuf
//! ([`wire`]), or JSON for a script that drives browser blocks or forks
//! the omp it is into a block of its own ([`json`], [`fork`]).
//!
//! The loop also captures what a restarted daemon needs ([`super::state`]):
//! right after a structure arrives and, while panes write, every few
//! seconds, and as `tern daemon` stops on a signal ([`serve_process`]); a
//! crashed or stopped daemon's state is restored before the first window.
//!
//! Each window key ([`Request::Hello`]'s `window`) has a structure of its
//! own, and each pane belongs to one key: the key of the client that
//! started it, else of the structure that names it. A pane's screens,
//! output and exits reach only its key's windows (one that pulls its
//! screens only once it synced the pane, [`Daemon::sync`]), a structure
//! only its key's other windows, and among a key's windows sizes follow the one
//! focused last. A window opening afresh (`fresh`) whose key another window
//! of the daemon's own user shows gets a key of its own ([`Daemon::claim`]),
//! unless it is a launch's first window and a window of this machine left
//! sessions without closing for good: then it takes that window's key
//! ([`Daemon::dropped_for_launch`]). A window quitting with its app leaves
//! at once rather than as its process exits
//! (`Session::leave_daemon`), so a launch while that Tern tears down finds
//! the first key free. One whose key only another machine's window shows
//! mirrors that window.
//! A window closed for good ends its key's panes ([`Request::CloseWindow`]);
//! a launch's first window, its key's structure gone so, takes a kept
//! window's key instead ([`Daemon::kept_for_first`]). The first window of a
//! launch or of a restart's replacement hears the keys whose structure no
//! window shows, the empty one's included, and opens their windows
//! ([`Daemon::opens_kept`]): a restart never leaves a window's sessions
//! running unseen, whichever keys its windows showed.
//!
//! The daemon hosts this machine's plugins' host halves ([`plugins`]):
//! their lenses read its panes' commands, their blocks run as panes, and
//! their hooks hear its shells. A CLI's `tern open` goes through a window
//! that takes opens ([`Relay`]), so its routes see it.

use std::{
	cell::OnceCell,
	collections::{BTreeMap, HashMap},
	io,
	num::NonZeroU32,
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	time::{Duration, Instant, SystemTime},
};
#[cfg(unix)]
use std::{
	io::{Read as _, Write as _},
	os::{
		fd::{AsRawFd as _, RawFd},
		unix::net::UnixStream,
	},
};

use bytes::Bytes;
#[cfg(windows)]
use flume::RecvTimeoutError;
use flume::{Receiver, Sender};
use stencil_files::{proto as fs, worker::Worker};
use stencil_lens::Registry;
use stencil_screen::{Failure, FailureKind, proto as screen};
use stencil_term::{
	CellSize, Inbox, MouseEvent, PromptConfig, PromptStyle, RelayedBlob, RelayedImage,
	ShellIntegration, ShellState, SpawnOptions, SurfaceClock, SurfaceEnv, Tee, Terminal, Theme,
};

use super::{
	QUICK_WINDOW,
	identity::{IDENTITY_ENV, Identity, PANE_ENV, PANE_SOCKET_ENV, WINDOW_KEY_ENV},
	json,
	outbox::{Budget, Outbox, SharedFrame},
	process,
	relay::Relay,
	state::{self, Handle, Opening, Reopen, StateDelta, StateUpdate, Store},
	tmux,
	transport::{self, Claim, Listener},
	wire::{
		self, ClientInfo, ClientKind, DecodeError, Depth, Event, Events, Inspect, PaneInfo,
		PaneState, PluginLaunch, ProcessInfo, Reply, Request, Route, Spawn, State, Until,
	},
};
use crate::{
	browse::{self, Batch, Walk},
	canvas,
	files::{
		self,
		hub::{Access, Hub, Sink, expand_home},
	},
	limits::TabLimits,
	profile,
	session::shell_events::{self, HandleTracker, ShellEvent},
	settings::Settings,
};

/// What panes learn before a window says ([`Request::Surfaces`]):
/// `settings`' native surfaces, command lenses, native completion and
/// output folding, in the dark, on a 24-hour clock.
const fn surfaces_of(settings: &Settings) -> SurfaceEnv {
	SurfaceEnv {
		enabled:       settings.native_surfaces,
		dark:          true,
		reduce_motion: false,
		hour12:        false,
		lenses:        settings.command_lenses,
		complete:      settings.native_completion,
		fold_lines:    NonZeroU32::new(settings.fold_output_lines),
		no_tray:       !settings.agents_tray,
	}
}

mod attention;
mod fork;
#[cfg(unix)]
mod handoff;
mod host_settings;
mod notebooks;
#[cfg_attr(
	any(target_os = "ios", target_os = "android"),
	allow(dead_code, reason = "hosted sessions park only where they run")
)]
mod park;
mod paste;
mod plugins;
mod prompt;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod push;
mod put;
mod recordings;
mod replay;
mod restart;
mod shared_hosts;
mod sqlite;
mod tray;
mod watch;

use attention::{Attention, Feed};
use plugins::Hook;
use put::PutJob;
use replay::Replay;

/// How long the daemon lingers with no window and nothing running.
const IDLE_EXIT: Duration = Duration::from_secs(10);
/// How long a daemon no client has reached yet lingers instead of
/// [`IDLE_EXIT`]: the window that started it connects only after its first
/// frame, which a cold start can take well past [`IDLE_EXIT`] to present
/// (Direct3D setup, shader compilation and font loading on Windows).
const FIRST_CLIENT: Duration = Duration::from_secs(60);
/// How often the daemon checks that its socket is still its own.
const CLAIM_CHECK: Duration = Duration::from_secs(1);
/// How often panes running a command read where their programs work, and
/// panes with a tmux client in front ask its server where its pane works
/// ([`Daemon::follow_dirs`]).
const FOLLOW_EVERY: Duration = Duration::from_secs(2);
/// How often, while a window is attached, the panes are checked for a
/// program waiting for a password ([`Daemon::check_passwords`]): nothing
/// signals a terminal turning its echo off.
#[cfg(unix)]
const PASSWORD_EVERY: Duration = Duration::from_millis(200);
/// The id block each window gets (see [`Reply::Welcome`]).
const ID_BLOCK: u64 = 1 << 32;
/// The snapshot size past which an older network window gets the screen
/// bare first ([`wire::LATE_SNAPSHOTS`]); a grid alone stays well below.
const BARE_OVER: usize = 64 << 10;
/// The replay size a window resuming a pane's mirror ([`Daemon::sync`])
/// takes without weighing it against the screen: no larger than many
/// screens, and a replay keeps the scrollback the window has, which a
/// snapshot makes it page in again, so only a longer one is worth saving
/// the screen to compare.
const CHEAP_REPLAY: usize = 64 << 10;

/// Per-pane unacknowledged byte credit granted to each `CREDIT_LEVEL` viewer.
/// Bounds in-flight mirror memory per pane while keeping high-throughput
/// streaming saturated.
const PANE_CREDIT: u64 = 4 << 20;
/// Maximum aggregate unacknowledged pane-stream bytes across all panes of one
/// `CREDIT_LEVEL` viewer (kept well below the 16 MiB transport outbox cap so
/// pane floods cannot exhaust the connection budget).
const CLIENT_PANE_CREDIT: u64 = 8 << 20;
/// Ordinary outbox headroom reserved for control/non-pane replies when sending
/// pane-stream frames to a `CREDIT_LEVEL` viewer; hitting this pauses the pane
/// instead of closing the connection.
const PANE_OUTBOX_HEADROOM: usize = 4 << 20;
/// Minimum returned credit required before resuming a paused pane, avoiding
/// thrashing between pause and checkpoint on tiny trickle parses.
const PANE_RESUME_CREDIT: u64 = 1 << 20;
/// Largest request decoded inline without monopolizing the shared IO driver.
const INLINE_DECODE: usize = 64 << 10;
/// Most Files tree sessions one client may keep open.
const MAX_TREES: usize = 8;
/// Most screen sharing sessions one client may keep open.
const MAX_SCREENS: usize = 4;
/// Most git sessions (repository engines) one client may keep open.
const MAX_GITS: usize = 32;
/// Most profile sessions (recordings followed) one client may keep open.
const MAX_PROFILES: usize = 16;
/// Most process sessions (samplers) one client may keep open.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_PROCS: usize = 4;
/// Most omp gateway posts one client may have in flight, across its omp
/// sessions (AI staging fans out 16 at once).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_OMP_POSTS: usize = 64;
/// Most omp sessions one client may hold a hosted Carly through.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_CARLY_SESSIONS: usize = 1;
/// Most live hosted Carlys per daemon: each holds an omp child of hundreds
/// of megabytes until it idles out.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_HOSTED: usize = 8;
/// How long a hosted Carly nobody holds stays parked.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CARLY_PARK: Duration = Duration::from_mins(10);
/// Most parked hosted Carlys (the oldest is retired first).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CARLY_PARKED: usize = 8;
/// Most bytes of a hosted Carly's replies kept for a reconnect.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CARLY_BACKLOG: usize = 1 << 20;

/// A hosted Carly's key: who acts and the window key.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
type CarlyKey = (super::identity::Actor, String);

/// A hosted Carly ([`super::omp::OmpRequest::Agent`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct Hosted {
	/// Her thread.
	worker:  stencil_carly::worker::Worker,
	/// The client and omp session holding her.
	holder:  (u64, u64),
	/// The last reply number sent.
	seq:     u64,
	/// The replies sent, for a reconnect to pick up after what it saw.
	backlog: park::Backlog,
}

/// Where hosted Carlys keep their files: the memory (`config/carly`) and
/// Tern's Carly cache folder (`cache/Tern/carly`).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Debug)]
struct CarlyDirs {
	/// The memory workspace.
	workspace: PathBuf,
	/// The cache folder.
	cache:     PathBuf,
}

/// A client's process session: the sampler, and the last sample sent.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct ProcsFeed {
	/// The sampler thread.
	sampler: Sampler,
	/// The number of the last sample the client got.
	sent:    u64,
}

/// What a process session samples: the machine's processes
/// ([`super::procs::ProcsRequest::Run`]) or its vital signs
/// ([`super::procs::ProcsRequest::Vitals`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
enum Sampler {
	/// The process table.
	Procs(stencil_procs::Monitor),
	/// The meters.
	Vitals(stencil_procs::VitalsMonitor),
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Sampler {
	/// Samples every `every` while `on`, else pauses.
	fn run(&self, on: bool, every: Duration) {
		match self {
			Self::Procs(monitor) => {
				monitor.set_interval(every);
				monitor.set_paused(!on);
			},
			Self::Vitals(monitor) => {
				monitor.set_interval(every);
				monitor.set_paused(!on);
			},
		}
	}

	/// Samples at once, also while paused.
	fn refresh(&self) {
		match self {
			Self::Procs(monitor) => monitor.refresh(),
			Self::Vitals(monitor) => monitor.refresh(),
		}
	}
}

/// A client's process session: never one where processes cannot be read.
#[cfg(any(target_os = "ios", target_os = "android"))]
enum ProcsFeed {}

/// A git session's engine (one repository's git thread).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
type GitWorker = stencil_git::worker::Worker;

/// A git session's engine: never one where the git client core is not
/// built.
#[cfg(any(target_os = "ios", target_os = "android"))]
enum GitWorker {}

/// A screen sharing session the daemon hosts.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
type Screen = stencil_screen::Server;

/// A screen sharing session the daemon hosts: never one on a target that
/// cannot host ([`stencil_screen::SUPPORTED`]).
#[cfg(any(target_os = "ios", target_os = "android"))]
enum Screen {}

#[cfg(any(target_os = "ios", target_os = "android"))]
impl Screen {
	/// Never starts.
	fn start(_: stencil_thread::Wake) -> io::Result<Self> {
		Err(io::ErrorKind::Unsupported.into())
	}

	/// Never called: there is no session.
	fn send(&self, _: screen::Request) {
		match *self {}
	}

	/// Never called: there is no session.
	const fn try_recv(&self) -> Option<screen::Event> {
		match *self {}
	}
}

/// What the other threads tell the loop.
enum Note {
	/// The machine keeper asks whether current omp panes wrote recently.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Keepalive(Sender<super::keepalive::Decision>),
	/// A window connected; frames for it go to this sender. Its process,
	/// where the system says.
	Joined(u64, Outbox, Option<u32>),
	/// A window sent a request.
	Request(u64, Request),
	/// A JSON script ([`json`]) said hello.
	JsonHello(u64),
	/// The push sender says what became of a message
	/// ([`Daemon::push_outcome`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Push(super::push::Outcome),
	/// A poll of a push gateway brought the answers given on a phone's
	/// live surface ([`Daemon::push_answers`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Answers(super::push::Polled),
	/// A JSON script asked for a fork ([`json::Fork`]).
	Fork {
		/// The script.
		client: u64,
		/// Its id for the answer.
		id:     u64,
		/// The op, or what is wrong with it.
		op:     Result<json::Fork, String>,
	},
	/// A window disconnected.
	Gone(u64),
	/// A client's Files tree session has events ready.
	Fs {
		/// The client.
		client: u64,
		/// The session.
		id:     u64,
	},
	/// A client's git session has events ready.
	Git {
		/// The client.
		client: u64,
		/// The session.
		id:     u64,
	},
	/// A client's avatar fetcher resolved pictures.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	GitAvatars {
		/// The client.
		client: u64,
	},
	/// A client's screen sharing session has events ready.
	Screen {
		/// The client.
		client: u64,
		/// The session.
		id:     u64,
	},
	/// A recording has news ([`recordings::Recordings::events`]).
	Profile(super::profile::Key),
	/// A client's process session sampled.
	Procs {
		/// The client.
		client: u64,
		/// The session.
		id:     u64,
	},
	/// A pane's program wrote (its terminal queued the output), its
	/// pseudoterminal closed or (Windows) it exited.
	Pane(u64),
	/// The plugins have outputs waiting, or their directory changed.
	Plugins,
	/// The prompt engine has fresh values for panes' bars
	/// ([`Daemon::prompt_values`]).
	Prompt,
	/// `settings.json` changed: whether its user wants the tray icon now
	/// (read off the loop, [`tray::Tray::of`]).
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	TrayIcon(bool),
	/// A hosted Carly queued replies ([`Daemon::carly_events`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Carly(CarlyKey),
	/// A kernel ([`notebooks::Kernels`]) queued events, or its start
	/// answered ([`Daemon::notebook_events`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Notebook {
		/// The kernel.
		kernel: u64,
	},
	/// A SQLite engine ([`sqlite::Feeds`]) queued events
	/// ([`Daemon::sqlite_events`]).
	Sqlite {
		/// Its feed.
		feed: u64,
	},
	/// The server of the tmux client in front of a pane said where the tmux
	/// pane it shows works and which session it shows (`None`: it did not
	/// answer).
	Tmux {
		/// The pane.
		pane:   u64,
		/// The client.
		client: tmux::Client,
		/// What its server said.
		answer: Option<tmux::Answer>,
	},
	/// A watched tmux session's control client heard something
	/// ([`Daemon::tmux_control`]).
	TmuxControl {
		/// The helper.
		helper: u64,
		/// What it heard, in order.
		events: Vec<tmux::control::Event>,
	},
}

/// How other threads reach the loop: the note channel, and on Unix the
/// wake socket its poll watches, poked after each note (on Windows the loop
/// waits on the channel itself).
struct Notes {
	/// The channel.
	tx:   Sender<Note>,
	/// The wake socket's write end.
	#[cfg(unix)]
	poke: UnixStream,
}

impl Notes {
	/// Sends `note` and wakes the loop; false once the loop is gone.
	fn send(&self, note: Note) -> bool {
		let sent = self.tx.send(note).is_ok();
		#[cfg(unix)]
		if sent {
			let _ = (&self.poke).write_all(&[1]);
		}
		sent
	}
}

/// What the loop sleeps on besides its timeout: the note channel, and on
/// Unix the wake socket's read end, which it polls.
struct Wakeup {
	/// The note channel.
	rx:   Receiver<Note>,
	/// The wake socket's read end (non-blocking).
	#[cfg(unix)]
	poke: UnixStream,
}

/// The loop's side of the note channel and the other threads'.
#[cfg_attr(windows, allow(clippy::unnecessary_wraps, reason = "the Unix wake socket may not open"))]
fn channel() -> io::Result<(Wakeup, Notes)> {
	let (tx, rx) = flume::unbounded();
	#[cfg(unix)]
	{
		let (poke, wake) = UnixStream::pair()?;
		poke.set_nonblocking(true)?;
		// A full wake socket already has a pending wake for the queued notes.
		wake.set_nonblocking(true)?;
		Ok((Wakeup { rx, poke }, Notes { tx, poke: wake }))
	}
	#[cfg(windows)]
	{
		Ok((Wakeup { rx }, Notes { tx }))
	}
}

/// How long keys typed into a pane wait for the command its shell is typed
/// ([`Typed`]): a shell that shows no marked prompt by then gets them.
const HOLD_TYPING: Duration = Duration::from_secs(10);

/// What a pane's shell is typed at its first prompt ([`Pane::typed`]) and
/// the keys typed into the pane before that command starts, which go to it
/// once it runs instead of reaching the shell's prompt before the line.
struct Typed {
	/// The line, until it is typed.
	line:  Option<String>,
	/// When the pane began waiting for it.
	since: Instant,
	/// The keys typed meanwhile.
	held:  Vec<u8>,
}

impl Typed {
	/// Waiting to type `line`.
	fn new(line: String) -> Self {
		Self { line: Some(line), since: Instant::now(), held: Vec::new() }
	}
}

/// One pane's program.
struct Pane {
	/// The program and its authoritative screen.
	term:        Terminal,
	/// Its pseudoterminal is still open: its program runs, or its output
	/// has not ended yet ([`Terminal::output_closed`]).
	open:        bool,
	/// Its exit status once it ended.
	exited:      Option<i32>,
	/// Who started it (`tern whoami`).
	identity:    Identity,
	/// Where it started.
	cwd:         PathBuf,
	/// The program started (a login shell resolved to its path).
	program:     String,
	/// The pixel size of its grid, as the window last said (0: unknown).
	pixels:      (u16, u16),
	/// The program's arguments.
	args:        Vec<String>,
	/// It stays after its program exits, until killed.
	keep_open:   bool,
	/// The native prompt style its shell started with.
	prompt:      Option<PromptStyle>,
	/// When its program last wrote (or started).
	wrote_at:    Instant,
	/// The window key whose windows show it.
	window:      String,
	/// Chat session handle and `--restore` flag tracked from OSC 1337 user
	/// variables across OSC 133 command boundaries (`shell_events`).
	handles:     HandleTracker,
	/// What its shell is typed at its first prompt to open a chat session
	/// ([`state::typed_reopen`]) or run a program again
	/// ([`state::typed_rerun`]): a restored shell's, the chat or program it
	/// ran, or a fork's, the chat it forks; `None` once the command it
	/// typed (or one the shell ran first) starts. Keys typed into the pane
	/// meanwhile wait for that command ([`Pane::input`]).
	typed:       Option<Typed>,
	/// The plugin block it runs in place of a program, with the state the
	/// block saved last.
	plugin:      Option<PluginLaunch>,
	/// Where a plugin block's output goes (its terminal reads it).
	inbox:       Option<Inbox>,
	/// The shell command it runs and when that began (hooks hear how long
	/// it took).
	running:     Option<(String, Instant)>,
	/// The shell command that ended without its user quitting it
	/// ([`state::quit`]: a shutdown's SIGTERM, a crash), with the chat it
	/// reported; `None` once another starts. Saves keep both as though it
	/// still ran, so a restore brings it back.
	cut_off:     Option<(String, Option<Handle>)>,
	/// Where its program works, as the system last said
	/// ([`Daemon::follow_dir`]; `None` until read): a pane running a
	/// command, whose shell reports no directory, follows its program
	/// (an agent resuming a session elsewhere moves there).
	moved_to:    Option<PathBuf>,
	/// The tmux client in front of its shell ([`Daemon::follow_tmux`]).
	tmux:        FollowedTmux,
	/// Whether its windows were last told its program waits for a password
	/// ([`Reply::PasswordInput`]); `None` until they were told at all.
	password:    Option<bool>,
	/// The tmux pane it mirrors ([`watch`]): no user's pane, so no
	/// structure, state file, plugin or event names it, and only windows
	/// at [`wire::TMUX_LEVEL`] get it.
	shadow:      Option<watch::Shadow>,
	/// Its tab's resource ceilings, whose sandbox its program runs in
	/// ([`Spawn::limits`]).
	limits:      Option<TabLimits>,
	/// Its outputs teed so far ([`Reply::Output`]'s `seq`).
	seq:         u64,
	/// What windows that pull their screens got of it, for one resuming
	/// ([`Daemon::sync`]).
	sent:        Replay,
	/// What its program asks of its user, for the clients following it
	/// ([`Request::Attention`]).
	attention:   Attention,
	/// Whether any field serialized into [`PaneState`] changed since this pane
	/// was last snapshotted for incremental autosave.
	state_dirty: bool,
	/// Whether this pane has been sent to [`Store`] at least once.
	persisted:   bool,
}

/// What the daemon knows of a tmux client in front of a pane's shell,
/// which keeps the directories its own shells report (OSC 7) to itself.
#[derive(Debug, Default)]
struct FollowedTmux {
	/// Where the tmux pane it shows works, as its server last said; `None`
	/// while no tmux client is in front, or before its server answered.
	dir:    Option<PathBuf>,
	/// A question to its server is on its way ([`Note::Tmux`]).
	asking: bool,
}

impl Pane {
	/// Writes the keys a window typed to its program, holding them while
	/// its shell is yet to run the line it is typed ([`Typed`]), at most
	/// [`HOLD_TYPING`]: past that the line is given up and the keys held
	/// go first.
	fn input(&mut self, bytes: &[u8]) {
		if let Some(typed) = &mut self.typed {
			if typed.since.elapsed() < HOLD_TYPING {
				typed.held.extend_from_slice(bytes);
				return;
			}
			if let Some(typed) = self.typed.take()
				&& !typed.held.is_empty()
			{
				self.term.write(&typed.held);
			}
		}
		self.term.write(bytes);
	}
}

impl Pane {
	/// Its directory: where the tmux pane a tmux client in front of its
	/// shell shows works ([`Pane::tmux`]), else as its shell last reported
	/// it (OSC 7), else where its program works ([`Pane::moved_to`]), else
	/// where it started.
	fn dir(&self) -> &Path {
		self
			.tmux
			.dir
			.as_deref()
			.or_else(|| self.term.screen().cwd())
			.or(self.moved_to.as_deref())
			.unwrap_or(self.cwd.as_path())
	}

	/// Whether its program, still running, waits for a password.
	fn password_input(&self) -> bool {
		self.open && self.exited.is_none() && self.term.password_input()
	}

	/// Whether it follows where its program works ([`Pane::moved_to`]): it
	/// runs a command (`-c`: an agent), which still runs, and no shell
	/// reported a directory (OSC 7), which would say better.
	fn follows_dir(&self) -> bool {
		self.plugin.is_none()
			&& self.exited.is_none()
			&& self.args.iter().any(|a| a == "-c")
			&& self.term.screen().cwd().is_none()
	}

	/// Resizes its pseudoterminal to `cols`×`rows` over a `width`×`height`
	/// pixel grid (0: unknown); true when its columns or rows changed.
	fn resize(&mut self, cols: u16, rows: u16, width: u16, height: u16) -> bool {
		let before = (self.term.screen().cols(), self.term.screen().rows());
		if width > 0 && height > 0 {
			let cell = CellSize::new(
				u32::from(width) / u32::from(cols.max(1)),
				u32::from(height) / u32::from(rows.max(1)),
			);
			self.term.resize_pixels(cols, rows, cell);
		} else {
			self.term.resize(cols, rows);
		}
		self.pixels = (width, height);
		before != (self.term.screen().cols(), self.term.screen().rows())
	}

	/// What [`Request::Inspect`] tells about it.
	fn info(&self, pane: u64) -> PaneInfo {
		let screen = self.term.screen();
		PaneInfo {
			pane,
			program: self.program.clone(),
			args: self.args.clone(),
			cwd: self.dir().to_string_lossy().into_owned(),
			cols: screen.cols(),
			rows: screen.rows(),
			width: self.pixels.0,
			height: self.pixels.1,
			exited: self.exited,
			identity: self.identity.clone(),
			keep_open: self.keep_open,
			title: screen.title().to_owned(),
			followed: self.tmux.dir.is_some(),
			omp_session_file: match &self.handles.handle {
				Some(Handle::Omp { file, .. }) => Some(file.clone()),
				_ => None,
			},
			quiet_ms: u64::try_from(self.wrote_at.elapsed().as_millis()).unwrap_or(u64::MAX),
			working: screen
				.status()
				.current()
				.is_some_and(|record| record.state.under_way()),
		}
	}

	/// Whether it meets `until`, `since` being when the wait began: `None`
	/// while it does not yet, the error when it never will.
	fn meets(&self, until: Until, since: Instant) -> Option<Result<Option<i32>, &'static str>> {
		match until {
			Until::Exit => self.exited.map(|status| Ok(Some(status))),
			Until::Prompt if self.term.screen().at_shell_prompt() => Some(Ok(None)),
			Until::Prompt => self
				.exited
				.map(|_| Err("the program exited without a prompt")),
			Until::Idle(ms) => {
				let quiet = self.wrote_at.max(since).elapsed();
				(self.exited.is_some() || quiet >= Duration::from_millis(u64::from(ms)))
					.then_some(Ok(None))
			},
		}
	}
}

/// One connection: a window, a script, or a client on another machine.
struct Client {
	/// Its byte-budgeted reply queue, shared with its workers.
	tx:             Outbox,
	/// It said hello with the right version.
	ready:          bool,
	/// The protocol level its hello gave ([`wire::VERSION`] of its build).
	version:        u32,
	/// Who it is: what the network service verified, else the daemon's
	/// own user.
	identity:       Identity,
	/// What it is (a hello the network service stamped is remote).
	kind:           ClientKind,
	/// When it said hello, in milliseconds since the Unix epoch.
	since:          u64,
	/// The events it hears.
	events:         Events,
	/// Its Files tree sessions' engines by session id.
	fs:             HashMap<u64, Worker>,
	/// Its screen sharing sessions by session id.
	screens:        HashMap<u64, Screen>,
	/// Its git sessions' engines by session id.
	gits:           HashMap<u64, GitWorker>,
	/// Its process sessions by session id.
	procs:          HashMap<u64, ProcsFeed>,
	/// The recording each of its profile sessions follows, by session id
	/// ([`MAX_PROFILES`] at most).
	profiles:       HashMap<u64, super::profile::Key>,
	/// Its repository finds running ([`MAX_GIT_FINDS`] at most).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	finds:          Arc<GitFinds>,
	/// Its git sessions' avatar fetcher, once one asked.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	avatars:        Option<GitAvatars>,
	/// Its omp sessions' posts by session id.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	omps:           HashMap<u64, Arc<OmpPosts>>,
	/// Its omp posts in flight, across its sessions ([`MAX_OMP_POSTS`] at
	/// most).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	posting:        Arc<std::sync::atomic::AtomicUsize>,
	/// Its notebook sessions by session id.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	notebooks:      HashMap<u64, notebooks::Session>,
	/// Its SQLite sessions' feeds ([`sqlite::Feeds`]) by session id.
	sqlites:        HashMap<u64, u64>,
	/// A local window that runs browser ops ([`Request::Browsers`]).
	browsers:       bool,
	/// A window that takes relayed opens ([`Request::Opens`]).
	opens:          bool,
	/// A local window that runs relayed control lines
	/// ([`Request::Controls`]).
	controls:       bool,
	/// A local window that starts Tern again when a restart asks
	/// ([`Request::Relaunches`]).
	relaunches:     bool,
	/// The process at the other end, where the system says: a restart ends
	/// it when the window hangs ([`restart`]).
	pid:            Option<u32>,
	/// The window key it shows or scripts (empty: the first window).
	window:         String,
	/// The next id of the block its welcome gave it, for what the daemon
	/// makes on its behalf (a JSON script's forks).
	next_id:        u64,
	/// It spawned a block or sent a layout, which may name ids of its block:
	/// a script that did neither hands the block back when it leaves.
	spent:          bool,
	/// The newest revision of its key's structure it is known to hold: the
	/// one its welcome carried, or the one its last structure kept got
	/// ([`Request::SwapLayout`]). An edit it sends goes in over that one
	/// even when its `base` is older: a window that sends edits one after
	/// another before hearing back builds each over its own last.
	known:          u64,
	/// A JSON script ([`json`]): it says only hello and its ops, so it hears
	/// only its welcome and their answers, through [`Self::frame`] (forks
	/// through [`json::fork_answer`]).
	json:           bool,
	/// Its window closed for good ([`Request::CloseWindow`]): it no longer
	/// shows its key, though its connection has not ended yet.
	closed:         bool,
	/// The size it last asked for each pane (cols, rows, pixel width and
	/// height), applied or not: the panes take them when its sizes come to
	/// apply ([`Daemon::take_sizes`]).
	sizes:          HashMap<u64, (u16, u16, u16, u16)>,
	/// The panes whose mirror it brought into sync ([`Request::Sync`]), if
	/// it pulls its screens ([`Client::pulls`]): only theirs reach it.
	synced:         stencil_hash::HashSet<u64>,
	/// Per-pane flow-control state for [`wire::CREDIT_LEVEL`] windows:
	/// unacknowledged bytes sent to each pane and whether the pane is paused
	/// waiting for credit / outbox headroom before replaying or checkpointing.
	pane_flow:      HashMap<u64, PaneFlow>,
	/// Sum of [`PaneFlow::in_flight`] across every pane of this client.
	pane_in_flight: u64,
	/// A checkpoint or asset larger than a pane's ordinary window.
	pane_bulk:      Option<u64>,
	/// The panes it shows now, as it last said ([`Request::Shown`]).
	shown:          Vec<u64>,
	/// It follows what the panes ask of their user
	/// ([`Request::Attention`]).
	attention:      bool,
	/// Its app left the front ([`Request::Presence`]) and has not come
	/// back: its user looks at nothing here, so what the panes ask is
	/// pushed.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	away:           bool,
}

/// Per-pane flow-control state for one [`wire::CREDIT_LEVEL`] viewer.
#[derive(Clone, Copy, Debug, Default)]
struct PaneFlow {
	/// Output/blob/image bytes sent to this viewer's mirror and not yet
	/// acknowledged via [`Request::PaneCredit`].
	in_flight:   u64,
	/// When `Some(seq)`, live delivery for this pane is paused (last `seq`
	/// delivered before pausing) because credit or outbox headroom ran out;
	/// once credit returns, the daemon catches this pane up via replay or a
	/// live checkpoint without dropping the connection.
	paused_at:   Option<u64>,
	/// A frame after the last output marker already reached the viewer.
	prefix_sent: bool,
}

impl Client {
	/// A window that pulls each pane's screen ([`wire::PULL_LEVEL`]): its
	/// welcome brings none, and a pane's replies reach it only once it
	/// synced that pane.
	fn pulls(&self) -> bool {
		self.version >= wire::PULL_LEVEL && self.kind.is_window()
	}

	/// A window that speaks per-pane parsed-byte credit
	/// ([`wire::CREDIT_LEVEL`]).
	fn metered(&self) -> bool {
		self.version >= wire::CREDIT_LEVEL && self.kind.is_window() && !self.json
	}

	/// Whether pane `pane`'s replies reach it (when it shows the pane).
	fn hears(&self, pane: u64) -> bool {
		!self.pulls() || self.synced.contains(&pane)
	}

	/// Whether pane `pane` is currently paused on flow control for this viewer.
	fn pane_paused(&self, pane: u64) -> bool {
		self
			.pane_flow
			.get(&pane)
			.is_some_and(|flow| flow.paused_at.is_some())
	}

	/// Resets per-pane flow-control accounting for `pane` after a fresh
	/// snapshot or pane start (the mirror starts with a fresh empty inbox).
	fn reset_pane_flow(&mut self, pane: u64) {
		self.forget_pane_flow(pane);
		if self.metered() {
			self.pane_flow.insert(pane, PaneFlow::default());
		}
	}

	/// Drops per-pane flow-control tracking when `pane` leaves this client.
	fn forget_pane_flow(&mut self, pane: u64) {
		if let Some(flow) = self.pane_flow.remove(&pane) {
			if self.pane_bulk == Some(pane) {
				self.pane_bulk = None;
			} else {
				self.pane_in_flight -= flow.in_flight;
			}
		}
	}

	/// Charges `bytes` of in-flight pane stream data to `pane`.
	fn charge_pane(&mut self, pane: u64, bytes: u64) {
		if bytes == 0 || !self.metered() {
			return;
		}
		let flow = self.pane_flow.entry(pane).or_default();
		flow.in_flight = flow.in_flight.saturating_add(bytes);
		if bytes > PANE_CREDIT {
			self.pane_bulk = Some(pane);
		} else {
			self.pane_in_flight += bytes;
		}
	}

	/// Returns `bytes` of parsed credit for `pane`.
	fn credit_pane(&mut self, pane: u64, bytes: u64) {
		if bytes == 0 || !self.metered() {
			return;
		}
		let Some(flow) = self.pane_flow.get_mut(&pane) else {
			return;
		};
		let delta = bytes.min(flow.in_flight);
		flow.in_flight -= delta;
		if self.pane_bulk == Some(pane) {
			if flow.in_flight == 0 {
				self.pane_bulk = None;
			}
		} else {
			self.pane_in_flight -= delta;
		}
	}

	/// Whether a `bytes`-sized pane stream payload fits within this viewer's
	/// per-pane and aggregate credit windows (always admitting a single payload
	/// when the pane has zero in-flight bytes so large single frames still make
	/// forward progress).
	fn has_pane_credit(&self, pane: u64, bytes: u64) -> bool {
		let in_flight = self.pane_flow.get(&pane).map_or(0, |f| f.in_flight);
		if bytes > PANE_CREDIT {
			return in_flight == 0 && self.pane_bulk.is_none();
		}
		self.pane_bulk != Some(pane)
			&& in_flight.saturating_add(bytes) <= PANE_CREDIT
			&& self.pane_in_flight.saturating_add(bytes) <= CLIENT_PANE_CREDIT
	}

	/// Whether a paused pane `pane` now has enough credit and outbox headroom
	/// to resume live delivery.
	fn can_resume_pane(&self, pane: u64) -> bool {
		// Finish everything from the old inbox before replacing it. Its final
		// credit must never be mistaken for consumption of the new stream.
		let pane_ready = self.pane_flow.get(&pane).is_none_or(|f| f.in_flight == 0);
		let total_ready =
			CLIENT_PANE_CREDIT.saturating_sub(self.pane_in_flight) >= PANE_RESUME_CREDIT;
		let outbox_ready = self.tx.ordinary_used()
			<= self
				.tx
				.ordinary_limit()
				.saturating_sub(PANE_OUTBOX_HEADROOM);
		pane_ready && total_ready && outbox_ready
	}

	/// What [`Request::Inspect`] and client events tell about it.
	fn info(&self, conn: u64) -> ClientInfo {
		ClientInfo {
			conn,
			identity: self.identity.clone(),
			kind: self.kind,
			since: self.since,
			window: Some(self.window.clone()),
		}
	}

	/// Queues a reply in this connection's protocol. False if it has left
	/// or fallen behind; a reply its protocol skips is not a send failure.
	fn send(&self, reply: &Reply) -> bool {
		self
			.frame(reply)
			.is_none_or(|frame| self.tx.send(frame).is_ok())
	}

	/// `reply` as a frame for it: protobuf, or for a JSON script the
	/// replies it reads (`None` for the rest).
	fn frame(&self, reply: &Reply) -> Option<Bytes> {
		if !self.json {
			return framed(reply);
		}
		wire::frame(&json::encode(reply)?)
			.map_err(|error| tracing::warn!(%error, "cannot frame a script reply"))
			.ok()
	}
}

/// A [`Request::Wait`] not answered yet.
struct Waiter {
	/// The connection waiting.
	client: u64,
	/// Its request id.
	id:     u64,
	/// The pane.
	pane:   u64,
	/// The condition.
	until:  Until,
	/// When the wait began.
	since:  Instant,
}

/// The daemon's state.
struct Daemon {
	/// Panes by id.
	panes:          BTreeMap<u64, Pane>,
	/// Connections by id.
	clients:        HashMap<u64, Client>,
	/// Waits not answered yet, oldest first.
	waits:          Vec<Waiter>,
	/// The structure the last window of each key sent, by window key.
	layouts:        BTreeMap<String, String>,
	/// The revision of each structure in `layouts`, by window key: what
	/// `revision` was when it changed last ([`Daemon::revise`]); a key
	/// without one has none (0). A script's edit goes in only over the
	/// revision it edited ([`Request::SwapLayout`]).
	revisions:      HashMap<String, u64>,
	/// The last revision a structure got.
	revision:       u64,
	/// The window keys whose last window, one of this machine's
	/// ([`ClientKind::Window`]), left without closing for good (killed,
	/// crashed, quit, its connection lost) and that no window showed since:
	/// a launch beside another window takes their sessions
	/// ([`Daemon::dropped_for_launch`]).
	dropped:        stencil_hash::HashSet<String>,
	/// The next window's id block.
	next_block:     u64,
	/// The colors programs get.
	theme:          Theme,
	/// The window focused last (browser ops go to it).
	focused:        Option<u64>,
	/// The window whose sizes apply, by window key.
	sizing:         HashMap<String, u64>,
	/// The socket the daemon listens on (panes learn it to ask back).
	socket:         PathBuf,
	/// Stop flags of running listings by window and listing id.
	listings:       HashMap<(u64, u64), Arc<AtomicBool>>,
	/// The daemon's own user at this machine (local windows' identity).
	local:          Identity,
	/// What the screens tell programs in the surface `hello` (the daemon's
	/// screens answer it), and whether new panes' shells get
	/// `TERN_LENSES`/`TERN_COMPLETE`: the user's settings until a window
	/// says ([`Request::Surfaces`]; kept in the state file).
	surfaces:       SurfaceEnv,
	/// A window said [`Self::surfaces`] (or the state file kept what one
	/// said): saved with the state, overriding the settings next start.
	told:           bool,
	/// Lines of scrollback each pane keeps: the user's `scrollback_lines`
	/// setting, then what a window says ([`Request::Scrollback`]).
	scrollback:     usize,
	/// The built-in lenses every pane's screen runs, with the ones turned off:
	/// the user's `lenses_disabled` setting, then what a window says
	/// ([`Request::Lenses`]).
	lenses:         Registry,
	/// A shell's fork keeps its native prompt: true until a window says the
	/// user turned native prompts off ([`Request::NativePrompt`]).
	native_prompt:  bool,
	/// The surface clock's origin (TSP chunk timeouts, `elapsed` ages).
	started:        Instant,
	/// The state file.
	store:          Store,
	/// Panes changed (output, sizes, exits) since the last save.
	dirty:          bool,
	/// A structure arrived since the last save.
	relaid:         bool,
	/// The state file may hold a structure (one was saved, restored or
	/// handed over): [`Daemon::state`] empties it once none is left.
	stored:         bool,
	/// When the state was last saved.
	saved_at:       Option<Instant>,
	/// When a layout or pane autosave was last sent.
	relaid_at:      Option<Instant>,
	/// Since when no client but the tray is attached and no program runs
	/// (`None` while one is or does): [`Daemon::idled_out`].
	idle_since:     Option<Instant>,
	/// A client other than the tray has connected since the daemon started,
	/// so it idles out after [`IDLE_EXIT`] rather than [`FIRST_CLIENT`].
	joined:         bool,
	/// A local window asked it to stop ([`Request::Stop`]): the loop ends
	/// as on a stop signal.
	stopping:       bool,
	/// A local window asked it to become another build
	/// ([`Request::Upgrade`]): the client, its question's id and the
	/// executable.
	upgrade:        Option<(u64, u64, String)>,
	/// The lock file and listening socket a `tern daemon` process keeps
	/// open across the `exec` of an upgrade (`None` in process: tests and
	/// stand-ins never `exec`).
	#[cfg(unix)]
	held:           Option<(RawFd, RawFd)>,
	/// The executable a `tern daemon` process started from, which a
	/// restart has it become again once it changed on disk; in process,
	/// why it never does.
	#[cfg(unix)]
	exe:            Result<restart::Exe, String>,
	/// A restart or a stop waiting for the windows it told to leave
	/// ([`Request::Restart`], [`Request::Shutdown`]).
	restarting:     Option<restart::Restarting>,
	/// Whether a build was installed over the one it started from, as it
	/// last looked ([`Daemon::outdated`]).
	outdated:       restart::Outdated,
	/// The helper process that shows it in the menu bar or system tray.
	tray:           tray::Tray,
	/// The note channel, for Files tree engines' wakes (and on Windows
	/// panes' reader and exit threads).
	notes:          Arc<Notes>,
	/// The file hub: open files' buffers, saves, watching, journals
	/// (`None` when its threads could not start).
	files:          Option<Hub>,
	/// The canvas hub: open canvases' records, autosaves (`None` when its
	/// threads could not start).
	canvases:       Option<canvas::hub::Hub>,
	/// The hubs were told which notes and canvases the structure names
	/// (once: orphaned ones are looked for then).
	notes_told:     bool,
	/// Scripts' browser ops in flight to windows, and which window each
	/// automated browser block lives in; CLIs' opens in flight.
	relay:          Relay,
	/// The host halves of this machine's plugins (`None`: none load here).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	plugins:        Option<stencil_plugins::host::Runtime>,
	/// The writer thread's queue for [`Request::Put`] chunks (`None` until
	/// the first).
	puts:           Option<Sender<PutJob>>,
	/// How Tern-rendered prompts look: the user's settings until a window
	/// says ([`Request::PromptConfig`]); every native prompt takes it.
	prompt:         PromptConfig,
	/// A window's preview of a config ([`Request::PromptPreview`]), shown
	/// instead of [`Self::prompt`] while set.
	preview:        Option<PromptConfig>,
	/// The prompt engine and the panes it computes bars for.
	prompts:        crate::session::prompt::Prompts,
	/// The user's `omp auth-gateway stdio`, shared by every client's omp
	/// session posts (`None` until the first).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	omp:            Option<stencil_git::omp::Omp>,
	/// Builds the gateway's omp command (the user's omp; tests stand one in).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	omp_launcher:   stencil_git::omp::Launcher,
	/// Hosted Carlys someone holds.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	carlys:         HashMap<CarlyKey, Hosted>,
	/// Hosted Carlys whose holder went, for a reconnect to adopt.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	parked_carlys:  park::Parked<CarlyKey, Hosted>,
	/// Builds hosted Carlys' omp command (tests stand one in).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	carly_launcher: stencil_carly::Launcher,
	/// Where hosted Carlys keep their files (`None`: no config or cache
	/// folder).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	carly_dirs:     Option<CarlyDirs>,
	/// The kernels notebook sessions run, live, starting and parked.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	kernels:        notebooks::Kernels,
	/// The engines SQLite sessions run, live and parked.
	sqlites:        sqlite::Feeds,
	/// The profiles this daemon records for windows, which outlive them.
	recordings:     recordings::Recordings,
	/// The tmux sessions panes' tmux clients show, and their mirrors.
	watch:          watch::Watch,
	/// This run's random name ([`Reply::Panes`]): output counts go on only
	/// within one, so a mirror resumes only from one it kept of this run.
	epoch:          u64,
	/// What the clients following the panes' attention were told
	/// ([`Daemon::attention_due`]).
	feed:           Feed,
	/// The grants phones gave this host and what they were pushed
	/// ([`Daemon::push_due`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	push:           push::Pushes,
}

/// Why the loop ended.
#[derive(Clone, Copy)]
enum End {
	/// No window and nothing running. Its programs may have been killed
	/// rather than quit (a host shutting down), so the next daemon restores
	/// what it saved.
	Idle,
	/// Polling failed.
	Failed,
	/// Its socket was removed or taken over: no window can reach it any
	/// more, so what it runs ends with it and its state is left as last
	/// saved.
	Orphaned,
	/// Told to stop: `tern daemon` by this signal (Unix), or by a local
	/// window's [`Request::Stop`] (`None`).
	Stopped(Option<i32>),
}

/// Serves on `socket` until idle; returns at once when another daemon holds
/// it.
///
/// # Errors
/// When the socket or its lock cannot be set up.
pub fn serve(socket: &Path) -> io::Result<()> {
	serve_with(socket, Host::InProcess).map(drop)
}

/// Serves on `socket` as the `tern daemon` process: [`serve`], and on Unix
/// SIGTERM, SIGHUP and SIGINT, like a window's [`Request::Stop`], write the
/// state one last time (kept for the next daemon) and end it early; the
/// signal that did is returned. A local window may have it become another
/// build in place ([`Request::Upgrade`]): the image that build starts is
/// given the handoff file `handoff` names, and takes the socket and every
/// pane over from it.
///
/// # Errors
/// When the socket, its lock or the signal handlers cannot be set up.
pub(super) fn serve_process(socket: &Path, handoff: Option<&Path>) -> io::Result<Option<i32>> {
	serve_with(socket, Host::Process(handoff))
}

/// The omp and folders hosted Carlys get on the daemons tests serve, by
/// socket ([`carly_for_tests`]).
#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
static CARLY_FOR_TESTS: parking_lot::Mutex<
	std::collections::BTreeMap<PathBuf, (stencil_carly::Launcher, CarlyDirs)>,
> = parking_lot::Mutex::new(std::collections::BTreeMap::new());

/// Has the daemon a test is about to serve on `socket` run hosted Carlys
/// with `launcher`, keeping their memory in `workspace` and their state in
/// `cache`.
#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
pub fn carly_for_tests(
	socket: &Path,
	launcher: stencil_carly::Launcher,
	workspace: PathBuf,
	cache: PathBuf,
) {
	CARLY_FOR_TESTS
		.lock()
		.insert(socket.to_owned(), (launcher, CarlyDirs { workspace, cache }));
}

/// Where a daemon runs.
#[derive(Clone, Copy)]
enum Host<'a> {
	/// Inside another program (tests, stand-ins): no stop signals, never an
	/// `exec`.
	InProcess,
	/// As `tern daemon`, with the handoff file an upgrade left it, if any.
	Process(
		#[cfg_attr(windows, expect(dead_code, reason = "only a Unix daemon is handed over"))]
		Option<&'a Path>,
	),
}

/// [`serve`] as `host` says; the signal that stopped it, if one did.
fn serve_with(socket: &Path, host: Host<'_>) -> io::Result<Option<i32>> {
	let process = matches!(host, Host::Process(_));
	let (claimed, handoff): (_, Option<wire::Handoff>) = match host {
		#[cfg(unix)]
		Host::Process(Some(path)) if let Some(taken) = handoff::take(path) => {
			match transport::adopt(socket, taken.lock, taken.listener) {
				Ok(claimed) => (Some(claimed), Some(taken)),
				Err(error) => {
					tracing::error!(error = %error, "cannot take over the daemon's socket");
					handoff::release(&taken);
					(transport::bind(socket)?, None)
				},
			}
		},
		_ => (transport::bind(socket)?, None),
	};
	let Some((claim, listener)) = claimed else {
		return Ok(None);
	};
	tracing::info!(path = %socket.display(), handed = handoff.is_some(), "daemon started");
	#[cfg(unix)]
	if process {
		stencil_login::env::warm();
	}
	// Its panes' programs reach the local network as this process (Tern.app,
	// from its launch agent), but end before macOS could ask about it, so it
	// never would: the daemon has it ask once for Tern.
	#[cfg(target_os = "macos")]
	if process
		&& let Err(error) =
			stencil_thread::Builder::new("tern-local-network", stencil_thread::Qos::Utility).spawn(
				|| stencil_platform::request_permission(stencil_platform::Permission::LocalNetwork),
			) {
		tracing::warn!(error = %error, "cannot ask for local network access");
	}
	// Builds from October to November 2026 wrote Start at login's autostart
	// entry malformed; each daemon repairs it in place. A failure is logged
	// where it happens, and without a config directory there is none.
	#[cfg(target_os = "linux")]
	if process {
		let _ = stencil_platform::repair_login_agent(&crate::daemon::LOGIN);
	}
	#[cfg(unix)]
	let held = process.then(|| transport::descriptors(&claim, &listener));
	let (wakeup, notes) = channel()?;
	if process {
		#[cfg(unix)]
		stencil_os::signal::catch(&STOP_SIGNALS)?;
	}
	if let Some(dir) = profile::blob_cache() {
		stencil_thread::Builder::new("tern-daemon-prune", stencil_thread::Qos::Background)
			.spawn(move || {
				if let Err(error) = stencil_term::prune_blob_cache(&dir, profile::BLOB_CACHE_BYTES) {
					tracing::warn!(path = %dir.display(), error = %error, "cannot prune the blob cache");
				}
			})
			.expect("cannot start daemon blob cache pruning");
	}
	let mut daemon = Daemon::new(socket, Store::new(state::path(socket)), notes);
	// Its machine has a user, who is told there while they are at it.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	daemon.push.idle_from(stencil_platform::user_idle);
	// Whoever started this daemon, its user is back: phones and windows may
	// start it again from now on.
	if let Some(marker) = daemon.store.marker() {
		state::release(&marker);
	}
	#[cfg(unix)]
	{
		daemon.held = held;
		if process {
			daemon.exe = restart::Exe::current();
		}
	}
	#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
	{
		let hosted = CARLY_FOR_TESTS.lock().remove(socket);
		if let Some((launcher, dirs)) = hosted {
			daemon.carly_launcher = launcher;
			daemon.carly_dirs = Some(dirs);
		}
	}
	// SQLite sessions stage their windows' files in the cache, where an
	// earlier daemon's leftovers go now.
	if process {
		daemon.sqlites.stage_in_cache();
	}
	// Panes started before any window says (restored ones, scripts') follow
	// the settings.
	let settings = Settings::load();
	daemon.surfaces = surfaces_of(&settings);
	daemon.scrollback = settings.scrollback_lines;
	daemon.lenses.set_off(&settings.lenses_disabled);
	daemon.prompt = settings.prompt_config();
	// Control files of panes an earlier daemon ran: those handed over or
	// restored below get theirs again.
	daemon.prompts.clear_files();
	daemon.load_plugins(&settings);
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	if process {
		daemon.tray = tray::Tray::of(socket, settings.tray_icon, &daemon.notes);
	}
	accept(listener, Arc::clone(&daemon.notes))?;
	match handoff {
		#[cfg(unix)]
		Some(handoff) => daemon.take_over(handoff),
		// Holding the socket, a state file left is an earlier daemon's, and
		// so is a handoff no image took over (one that died or hung in its
		// `exec`), which nothing reads any more.
		_ => {
			#[cfg(unix)]
			if let Some(path) = daemon.store.handoff() {
				let _ = std::fs::remove_file(path);
			}
			if let Some(saved) = daemon.store.load() {
				daemon.restore(saved);
			}
		},
	}
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	{
		let keeper_notes = Arc::clone(&daemon.notes);
		super::keepalive::start(move || {
			let (tx, rx) = flume::bounded(1);
			if !keeper_notes.send(Note::Keepalive(tx)) {
				return None;
			}
			rx.recv().ok()
		});
	}
	let end = daemon.run(wakeup, &claim);
	daemon.stop_plugins();
	daemon.tmux_stop();
	// What the programs showed last is saved for the next daemon to restore:
	// stopped, they die with this one; idle, they ended while no window
	// watched. An orphaned daemon's socket, and so its state file, may be
	// another daemon's by now.
	if matches!(end, End::Stopped(_) | End::Idle)
		&& let Some(saved) = daemon.state()
	{
		daemon.store.save(StateUpdate::Full(saved));
	}
	let signal = match end {
		End::Stopped(signal) => signal,
		End::Idle | End::Failed | End::Orphaned => None,
	};
	tracing::info!(
		kind = match end {
			End::Idle => "idle",
			End::Failed => "failed",
			End::Orphaned => "orphaned",
			End::Stopped(_) => "stopped",
		},
		"daemon stopped"
	);
	daemon.store.close();
	drop(claim);
	Ok(signal)
}

/// Starts the accept task: each window gets a connection task.
fn accept(listener: Listener, notes: Arc<Notes>) -> io::Result<()> {
	let mut listener = listener.into_async()?;
	stencil_io::io(stencil_thread::Qos::User).spawn(async move {
		for id in 1u64.. {
			let stream = match listener.accept().await {
				Ok(Some(stream)) => stream,
				Ok(None) => break,
				Err(error) => {
					tracing::warn!(error = %error, "cannot accept daemon client");
					continue;
				},
			};
			let pid = transport::client_pid(&stream).ok();
			tokio::spawn(connection(id, stream, pid, Arc::clone(&notes), Budget::default()));
		}
	});
	Ok(())
}

/// Relays requests and replies for one window. A read EOF still lets its
/// queued replies finish, and a failed write (the window stopped reading)
/// still lets the requests it sent before it hung up be read. Overflow, in
/// contrast, drops even a blocked write: the receiver can't continue from
/// the missing frame.
async fn connection(
	id: u64,
	stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
	pid: Option<u32>,
	notes: Arc<Notes>,
	budget: Budget,
) {
	use tokio::io::AsyncWriteExt as _;

	let (frames, queue) = budget.channel();
	// While saving, keep answering and immediately hanging up until the
	// claim goes, so clients do not take this daemon for gone early.
	if !notes.send(Note::Joined(id, frames, pid)) {
		return;
	}
	let (reader, mut writer) = tokio::io::split(stream);
	let drain = async {
		while let Ok(frame) = queue.recv_async().await {
			if let Err(error) = frame.bytes.write_to(&mut writer).await {
				tracing::debug!(id, error = %error, "daemon client writer ended");
				break;
			}
		}
		let _ = writer.shutdown().await;
	};
	let outbound = async {
		tokio::select! {
			biased;
			() = budget.overflowed() => {
				tracing::warn!(id, "daemon client reply budget exceeded");
				true
			},
			() = drain => false,
		}
	};
	tokio::pin!(outbound);
	let requests = read_requests(id, reader, &notes);
	tokio::pin!(requests);
	let read_ended = tokio::select! {
		overflowed = &mut outbound => {
			// A window closing for good says so, then shuts its socket both
			// ways, which on Linux fails a write here before the read takes
			// what it said.
			if !overflowed {
				requests.await;
			}
			false
		},
		() = &mut requests => true,
	};
	notes.send(Note::Gone(id));
	if read_ended {
		// Once the loop has processed Gone, its last queued reply (e.g. a
		// script's answer) can still be on its way to the socket.
		outbound.await;
	}
}

/// Reads a window's requests in order until it leaves; the first picks
/// the connection's protocol.
async fn read_requests(id: u64, mut reader: impl tokio::io::AsyncRead + Unpin, notes: &Notes) {
	let mut is_json = None;
	loop {
		let payload = match wire::read_frame_async(&mut reader).await {
			Ok(payload) => payload,
			Err(error) => {
				if !matches!(
					error.kind(),
					io::ErrorKind::UnexpectedEof
						| io::ErrorKind::ConnectionReset
						| io::ErrorKind::BrokenPipe
				) {
					tracing::warn!(id, error = %error, "cannot read daemon request");
				}
				return;
			},
		};
		let is_json = *is_json.get_or_insert_with(|| json::opens(&payload));
		let decoded = if payload.len() <= INLINE_DECODE {
			decode_request(id, payload, is_json)
		} else {
			let (done, result) = flume::bounded(1);
			stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
				let _ = done.send(decode_request(id, payload, is_json));
			});
			match result.recv_async().await {
				Ok(decoded) => decoded,
				Err(error) => {
					tracing::error!(id, %error, "daemon request decoder ended");
					return;
				},
			}
		};
		match decoded {
			Ok(note) => {
				if !notes.send(note) {
					return;
				}
			},
			Err(DecodeError::Unknown) => {
				tracing::debug!(id, "request of a newer protocol ignored");
			},
			Err(error @ DecodeError::Malformed) => {
				tracing::warn!(id, error = %error, "malformed daemon request");
				return;
			},
		}
	}
}

/// Decodes one request on the IO driver for small frames, or the CPU pool for
/// large ones.
fn decode_request(id: u64, payload: Vec<u8>, is_json: bool) -> Result<Note, DecodeError> {
	let _span = tracing::trace_span!(
		"daemon_decode",
		id,
		kind = payload.first().copied(),
		bytes = payload.len()
	)
	.entered();
	if is_json {
		json::decode(&payload).map(|message| match message {
			json::Message::Hello => Note::JsonHello(id),
			json::Message::Browser { id: op, json } => {
				Note::Request(id, Request::Browser { id: op, json })
			},
			json::Message::Fork { id: op_id, op } => Note::Fork { client: id, id: op_id, op },
		})
	} else {
		Request::decode(Bytes::from(payload)).map(|request| Note::Request(id, request))
	}
}

impl Daemon {
	/// A daemon without panes or clients, listening on `socket`, saving to
	/// `store`; Files tree engines (and on Windows panes) report through
	/// `notes`.
	fn new(socket: &Path, store: Store, notes: Notes) -> Self {
		let files = Hub::start(store.journals())
			.inspect_err(|error| {
				tracing::error!(error = %error, "cannot start daemon file hub");
			})
			.ok();
		let canvases = canvas::hub::Hub::start(store.journals())
			.inspect_err(|error| {
				tracing::error!(error = %error, "cannot start daemon canvas hub");
			})
			.ok();
		let notes = Arc::new(notes);
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		let push = push::Pushes::new(store.push_grants(), &notes);
		Self {
			panes: BTreeMap::new(),
			clients: HashMap::new(),
			waits: Vec::new(),
			layouts: BTreeMap::new(),
			revisions: HashMap::new(),
			revision: 0,
			dropped: stencil_hash::HashSet::default(),
			next_block: 1,
			theme: Theme::default(),
			focused: None,
			sizing: HashMap::new(),
			socket: socket.to_path_buf(),
			listings: HashMap::new(),
			local: Identity::local(),
			surfaces: surfaces_of(&Settings::default()),
			told: false,
			scrollback: profile::SCROLLBACK_LINES,
			lenses: Registry::default(),
			native_prompt: true,
			started: Instant::now(),
			store,
			dirty: false,
			relaid: false,
			stored: false,
			saved_at: None,
			relaid_at: None,
			idle_since: None,
			joined: false,
			stopping: false,
			upgrade: None,
			#[cfg(unix)]
			held: None,
			#[cfg(unix)]
			exe: Err(String::from("this daemon runs inside another program")),
			restarting: None,
			outdated: restart::Outdated::default(),
			tray: tray::Tray::none(),
			notes,
			files,
			canvases,
			notes_told: false,
			relay: Relay::default(),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			plugins: None,
			puts: None,
			prompt: PromptConfig::default(),
			preview: None,
			prompts: crate::session::prompt::Prompts::in_dir(prompt::control_dir(socket)),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			omp: None,
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			omp_launcher: crate::omp::command,
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			carlys: HashMap::new(),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			parked_carlys: park::Parked::new(CARLY_PARK, CARLY_PARKED),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			carly_launcher: Arc::new(crate::omp::hosted_carly_command),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			carly_dirs: crate::settings::config_dir()
				.zip(stencil_sys::user::Env::current().cache_dir("Tern"))
				.map(|(config, cache)| CarlyDirs {
					workspace: config.join("carly"),
					cache:     cache.join("carly"),
				}),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			kernels: notebooks::Kernels::default(),
			sqlites: sqlite::Feeds::default(),
			recordings: recordings::Recordings::default(),
			watch: watch::Watch::default(),
			epoch: epoch(),
			feed: Feed::default(),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			push,
		}
	}

	/// A daemon on Windows cannot become another build in place (no
	/// `exec`): why, for [`Request::Upgrade`].
	#[cfg(windows)]
	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		reason = "the Unix `hand_over`'s signature, which takes the held socket"
	)]
	fn hand_over(&mut self, _exe: &str) -> String {
		String::from("a daemon on Windows cannot upgrade in place")
	}

	/// Hands the file hub the notes and the canvas hub the canvases the
	/// structure names, the first time there is one (restored or
	/// published): note files and canvases nothing names are orphans
	/// ([`Hub::reconcile_notes`], [`canvas::hub::Hub::reconcile`]).
	fn tell_notes(&mut self) {
		if self.notes_told || self.layouts.is_empty() {
			return;
		}
		if let Some(hub) = &self.files {
			let named = self
				.layouts
				.values()
				.flat_map(|layout| files::hub::note_ids_in(layout))
				.collect();
			hub.reconcile_notes(named);
		}
		if let Some(hub) = &self.canvases {
			let named = self
				.layouts
				.values()
				.flat_map(|layout| canvas::canvas_ids_in(layout))
				.collect();
			hub.reconcile(named);
		}
		self.notes_told = true;
	}

	/// The structure of window key `window` a window of that key is
	/// welcomed with; a launch's or a restart's `first` window
	/// ([`Daemon::opens_kept`]) that is local also gets the other keys whose
	/// structure no window shows ([`with_windows`]), the first window's
	/// among them, for it to open their windows.
	fn welcome_layout(&self, window: &str, first: bool, kind: ClientKind) -> Option<String> {
		let layout = self.layouts.get(window);
		if !first || kind != ClientKind::Window {
			return layout.cloned();
		}
		let detached: Vec<&str> = self.detached().filter(|&key| key != window).collect();
		match layout {
			Some(layout) => Some(with_windows(layout, &detached)),
			None if detached.is_empty() => None,
			None => Some(with_windows("{}", &detached)),
		}
	}

	/// The keys whose structure no window shows: windows a launch or a
	/// restart reopens. The quick terminal's ([`QUICK_WINDOW`]) is never
	/// one: its structure waits for the quick terminal to open again.
	fn detached(&self) -> impl Iterator<Item = &str> {
		self
			.layouts
			.keys()
			.map(String::as_str)
			.filter(move |&key| reopens(key) && !self.shows(key))
	}

	/// Whether window client `id`, saying hello for window key `window`
	/// (`fresh`: afresh), opens the other kept windows
	/// ([`Daemon::welcome_layout`]): it is the first window of a launch
	/// (asking afresh for the empty key) or of a restart's replacement
	/// (taking its first key as it is, whatever key that is: the window
	/// that restarted may have shown another than the empty one, whose
	/// sessions the daemon still keeps), so the first of its process
	/// attached here. One whose process the system did not say counts by
	/// its key alone, as the empty one's.
	///
	/// A window its own process reopens beside its first (a kept window,
	/// the tray's Reopen Window, `tern reopen`) opens none: its first did.
	fn opens_kept(&self, id: u64, window: &str, fresh: bool) -> bool {
		let Some(pid) = self.clients.get(&id).and_then(|c| c.pid) else {
			return window.is_empty();
		};
		let beside = self
			.clients
			.iter()
			.any(|(&conn, c)| conn != id && c.ready && c.kind.is_window() && c.pid == Some(pid));
		!beside && (window.is_empty() || !fresh)
	}

	/// The kept window a launch's first window takes instead of the empty
	/// key, `None` to keep it. A local window ([`ClientKind::Window`])
	/// asking afresh (`fresh`) for the empty key `window` whose structure
	/// is gone (that window was closed for good while another stayed open)
	/// takes the lowest key no window shows: else it would open an empty
	/// session beside the windows it reopens, launch after launch.
	fn kept_for_first(&self, window: &str, fresh: bool, kind: ClientKind) -> Option<String> {
		let launch = window.is_empty() && fresh && kind == ClientKind::Window;
		if !launch || self.layouts.contains_key("") {
			return None;
		}
		// Keys count from 2: shorter is lower.
		self
			.detached()
			.min_by_key(|key| (key.len(), *key))
			.map(str::to_owned)
	}

	/// Whether a welcomed window (not a script) shows window key `key`, one
	/// closed for good aside.
	fn shows(&self, key: &str) -> bool {
		self
			.clients
			.values()
			.any(|c| c.ready && c.kind.is_window() && !c.closed && c.window == key)
	}

	/// Whether a window of the daemon's own user ([`ClientKind::Window`]:
	/// not a script, nor a client the network service vouched for) shows
	/// window key `key`, one closed for good aside: a window opening
	/// afresh makes way for those alone. Another machine's window keeps
	/// the key it asked for to mirror this machine's window of that key,
	/// so this machine's window mirrors it in turn, whichever came first.
	fn shown_here(&self, key: &str) -> bool {
		self
			.clients
			.values()
			.any(|c| c.ready && c.kind == ClientKind::Window && !c.closed && c.window == key)
	}

	/// The window key a window asking for `asked` attaches as: `asked`,
	/// unless it opens afresh (`fresh`: a launch, New Window) while another
	/// window of the daemon's own user shows that key
	/// ([`Daemon::shown_here`]), or (a numbered key) its structure waits for
	/// its own window to reopen. Then a launch's first window of this
	/// machine (the empty key; by `kind` a window, not a script, that the
	/// network service did not vouch for, `vouched`) takes the sessions a
	/// window of this machine left running ([`Daemon::dropped_for_launch`]),
	/// if there are any; any other (New Window among them) gets the lowest
	/// key from 2 that no window (another machine's included) shows and no
	/// structure holds: a window of its own. Another machine's window
	/// (`vouched` for, and a window) may take kept sessions instead
	/// ([`Daemon::orphan_for`]).
	fn claim(&self, asked: String, fresh: bool, vouched: bool, kind: ClientKind) -> String {
		if vouched
			&& kind == ClientKind::Window
			&& let Some(kept) = self.orphan_for(&asked)
		{
			tracing::info!(asked = %asked, kept = %kept, "remote window takes kept sessions");
			return kept;
		}
		let held = |key: &str| !key.is_empty() && self.layouts.contains_key(key);
		if !fresh || !(self.shown_here(&asked) || held(&asked)) {
			return asked;
		}
		// A window, not a script or the tray: a hello cannot claim to be
		// another machine's.
		let launch = asked.is_empty() && !vouched && kind.is_window();
		if launch && let Some(kept) = self.dropped_for_launch() {
			tracing::info!(kept = %kept, "launch takes a dropped window's sessions");
			return kept;
		}
		// Every taken key is a client's or a structure's, so one of the first
		// `clients + layouts + 1` numbers is free.
		let last = 2 + (self.clients.len() + self.layouts.len()) as u64;
		(2..=last)
			.map(|n| n.to_string())
			.find(|key| !self.shows(key) && !held(key))
			.unwrap_or(asked)
	}

	/// The key whose sessions another machine's window asking for window
	/// key `asked` takes, `None` to keep `asked`: when no structure holds
	/// `asked` and no window shows it, the lowest window key whose
	/// structure names panes no window shows. Their window quit and never
	/// came back (or was of another machine, or another key): their
	/// programs, agents among them, run on here, and without this no window
	/// of another key could show them again, each opening an empty session
	/// beside them. Keys of windows alone (empty or numbered): a cloud
	/// job's work window neither takes nor gives any.
	fn orphan_for(&self, asked: &str) -> Option<String> {
		if !window_key(asked) || self.layouts.contains_key(asked) || self.shows(asked) {
			return None;
		}
		self
			.layouts
			.iter()
			.filter(|(key, layout)| {
				window_key(key.as_str()) && !self.shows(key) && !pane_ids(layout).is_empty()
			})
			.map(|(key, _)| key.as_str())
			// Keys count from 2 after the empty one: shorter is lower.
			.min_by_key(|key| (key.len(), *key))
			.map(str::to_owned)
	}

	/// The key whose sessions a launch's first window takes, beside another
	/// window of this machine showing the first key, rather than a key of
	/// its own; `None` for none: the lowest key whose window of this machine
	/// left without closing for good and no window showed since
	/// ([`Daemon::dropped`]), and whose structure still names panes. That
	/// window was killed, crashed or replaced by a relaunch: without this
	/// each relaunch would leave its programs running unseen, and the next
	/// launch with no window open would reopen them all.
	fn dropped_for_launch(&self) -> Option<String> {
		self
			.dropped
			.iter()
			.map(String::as_str)
			.filter(|&key| {
				self
					.layouts
					.get(key)
					.is_some_and(|layout| !pane_ids(layout).is_empty())
			})
			// Keys count from 2 after the empty one: shorter is lower.
			.min_by_key(|key| (key.len(), *key))
			.map(str::to_owned)
	}

	/// Client `from`'s window closed for good, not as the app quit: it no
	/// longer shows its key, and unless another window does (a mirror: a
	/// browser tab, another machine), that key's programs end and its
	/// structure goes, so no launch reopens it. Mirrors closing at once
	/// each stop showing it, so the last close ends it. Scripts close no
	/// windows.
	fn close_window(&mut self, from: u64) {
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		if !client.kind.is_window() {
			return;
		}
		client.closed = true;
		let window = client.window.clone();
		if self.shows(&window) {
			return;
		}
		let ended: Vec<u64> = self
			.panes
			.iter()
			.filter(|(_, p)| p.window == window)
			.map(|(&pane, _)| pane)
			.collect();
		tracing::info!(window = %window, panes = ended.len(), "window closed for good");
		for pane in ended {
			self.panes.remove(&pane);
			self.prompts.close(pane);
			self.emit(&Event::PaneClosed { pane, by: from });
		}
		self.layouts.remove(&window);
		self.revisions.remove(&window);
		self.sizing.remove(&window);
		self.dirty = true;
		self.relaid = true;
		self.sync_panes();
		self.emit(&Event::LayoutChanged { by: from });
	}

	/// Sends `reply` to every welcomed window (not scripts) of window key
	/// `window` except `skip`.
	fn broadcast(&mut self, reply: &Reply, skip: Option<u64>, window: &str) {
		self.broadcast_at(reply, skip, window, |_| true);
	}

	/// [`Daemon::broadcast`] to only the windows whose protocol level
	/// `level` admits, for a reply older windows get in another form.
	fn broadcast_at(
		&mut self,
		reply: &Reply,
		skip: Option<u64>,
		window: &str,
		level: impl Fn(u32) -> bool,
	) {
		let pane_seq = match reply.route() {
			Some(Route::Pane(pane)) => self.panes.get(&pane).map(|p| p.seq).unwrap_or(0),
			_ => 0,
		};
		Self::broadcast_frame(
			&mut self.clients,
			reply,
			&OnceCell::new(),
			skip,
			window,
			pane_seq,
			level,
		);
	}

	/// [`Daemon::broadcast_at`] of `reply` as `frame`, framed when it is
	/// still empty. A pane's reply reaches a window that pulls its screens
	/// only once that pane is in sync there ([`Client::hears`]).
	///
	/// For [`wire::CREDIT_LEVEL`] windows, pane-stream replies are bounded by
	/// per-pane/aggregate parsed-byte credit and outbox headroom: when a
	/// viewer lags behind on a pane, only that pane pauses (recording its last
	/// delivered `seq`) instead of terminating the connection, and catches up
	/// cleanly once credit returns.
	fn broadcast_frame(
		clients: &mut HashMap<u64, Client>,
		reply: &Reply,
		frame: &OnceCell<Option<SharedFrame>>,
		skip: Option<u64>,
		window: &str,
		pane_seq: u64,
		level: impl Fn(u32) -> bool,
	) {
		let pane = match reply.route() {
			Some(Route::Pane(pane)) => Some(pane),
			_ => None,
		};
		let metered_stream = matches!(
			reply,
			Reply::Output { .. }
				| Reply::Blob { .. }
				| Reply::Image { .. }
				| Reply::PasswordInput { .. }
				| Reply::Tmux { .. }
				| Reply::KeepOpen { .. }
				| Reply::PromptValues { .. }
				| Reply::PromptConfig { .. }
				| Reply::LensView { .. }
				| Reply::Exited { .. }
		);
		let receipt = OnceCell::new();
		for (&id, client) in clients {
			if !(client.ready
				&& client.kind.is_window()
				&& client.window == window
				&& Some(id) != skip
				&& level(client.version)
				&& pane.is_none_or(|pane| client.hears(pane)))
			{
				continue;
			}
			if let Some(pane) = pane
				&& client.metered()
				&& metered_stream
			{
				if client.pane_paused(pane) {
					continue;
				}
				let Some(frame) =
					frame.get_or_init(|| shared_frame(reply, wire::MAX_FRAME + size_of::<u32>()))
				else {
					client.pane_flow.entry(pane).or_default().paused_at = Some(u64::MAX);
					continue;
				};
				let charge = pane_charge(frame);
				let sent = client.has_pane_credit(pane, charge)
					&& receipt
						.get_or_init(|| pane_receipt(pane, charge))
						.as_ref()
						.is_some_and(|ack| {
							client
								.tx
								.try_send_pane_batch(&[frame.clone(), ack.clone()], PANE_OUTBOX_HEADROOM)
								.is_ok()
						});
				let flow = client.pane_flow.entry(pane).or_default();
				if sent {
					flow.prefix_sent = !matches!(reply, Reply::Output { .. });
					client.charge_pane(pane, charge);
				} else {
					// Replay is safe only when the window didn't already take
					// any of the frames after the last Output marker.
					let last = match reply {
						Reply::Output { seq, .. } => seq.saturating_sub(1),
						_ => pane_seq,
					};
					flow.paused_at = Some(if flow.prefix_sent { u64::MAX } else { last });
					tracing::debug!(id, pane, "pane output paused for a slow mirror");
				}
				continue;
			}
			if let Some(frame) = frame.get_or_init(|| shared_frame(reply, usize::MAX)) {
				let _ = client.tx.send_frame(frame.clone());
			}
		}
	}

	/// Client `id` may have used ids of its block ([`Client::spent`]).
	fn spend(&mut self, id: u64) {
		if let Some(client) = self.clients.get_mut(&id) {
			client.spent = true;
		}
	}

	/// The window key of client `id` (empty when it is gone).
	fn window_of(&self, id: u64) -> String {
		self.clients.get(&id).map_or_default(|c| c.window.clone())
	}

	/// Whether client `from` may say how every pane looks (theme, surface
	/// settings, scrollback, prompt config and preview): any but a window on
	/// another machine ([`ClientKind::Remote`]), which may only while none
	/// of the daemon's own user's windows is attached, so a phone or
	/// another computer showing this machine's panes doesn't restyle them
	/// under its owner (who sent them on attach; they stay when it goes).
	fn sets_looks(&self, from: u64) -> bool {
		self
			.clients
			.get(&from)
			.is_some_and(|c| c.kind != ClientKind::Remote)
			|| !self
				.clients
				.values()
				.any(|c| c.ready && c.kind == ClientKind::Window && !c.closed)
	}

	/// Client `from`'s sizes apply to its window key's panes from now on:
	/// each pane takes the size it last asked for there, which went unapplied
	/// while another window's applied.
	fn take_sizes(&mut self, from: u64) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let sizes: Vec<(u64, (u16, u16, u16, u16))> = client
			.sizes
			.iter()
			.map(|(&pane, &size)| (pane, size))
			.collect();
		self.sizing.insert(client.window.clone(), from);
		for (pane, size) in sizes {
			self.resize_pane(pane, size);
		}
	}

	/// Client `id` left: another window of each key whose sizes it held
	/// takes them (this machine's own first), so its programs don't keep
	/// the size of a phone that went away.
	fn sizes_left(&mut self, id: u64) {
		let held: Vec<String> = self
			.sizing
			.iter()
			.filter(|&(_, &holder)| holder == id)
			.map(|(window, _)| window.clone())
			.collect();
		for window in held {
			self.sizing.remove(&window);
			let next = self
				.clients
				.iter()
				.filter(|(_, c)| {
					c.ready
						&& c.kind.is_window()
						&& !c.closed
						&& c.window == window
						&& !c.sizes.is_empty()
				})
				.max_by_key(|&(&conn, c)| (c.kind == ClientKind::Window, conn))
				.map(|(&conn, _)| conn);
			if let Some(next) = next {
				self.take_sizes(next);
			}
		}
	}

	/// Resizes pane `pane` to `(cols, rows, width, height)` as the window
	/// whose sizes apply asked (a tmux mirror takes only the pixels: tmux
	/// sizes its panes). Its program hears it (`SIGWINCH`), and so does its
	/// live surface (TSP `resize`, which windows of
	/// [`wire::SURFACE_SIZE_LEVEL`] leave to the daemon) when its columns or
	/// cell size changed, so it hears one width however many windows show it.
	fn resize_pane(&mut self, pane: u64, (cols, rows, width, height): (u16, u16, u16, u16)) {
		let Some(p) = self.panes.get_mut(&pane) else {
			return;
		};
		let (cols, rows) = if p.shadow.is_some() {
			(p.term.screen().cols(), p.term.screen().rows())
		} else {
			(cols, rows)
		};
		self.dirty = true;
		p.state_dirty = true;
		let before = (p.term.screen().cols(), p.term.screen().cell_size());
		let resized = p.resize(cols, rows, width, height);
		// A rewrap renumbers the scrollback: no replay spans it.
		p.sent.numbered(p.seq, p.term.screen().history_generation());
		let screen = p.term.screen();
		let (cols, rows, cell) = (screen.cols(), screen.rows(), screen.cell_size());
		let live = screen.surfaces().live().map(|s| s.id().to_owned());
		if (cols, cell) != before
			&& let Some(sf) = live
		{
			let event = serde_json::json!({
				"ev": "resize",
				"sf": sf,
				"cols": cols,
				"cell": {"w": cell.width, "h": cell.height},
				"visible": true,
			});
			p.term.respond(|s| s.surface_event(&event));
		}
		if resized {
			self.emit(&Event::PaneResized { pane, cols, rows });
		}
	}

	/// Pane `pane`'s pane-scoped `reply` to its window key's windows.
	fn tell_pane(&mut self, pane: u64, reply: &Reply) {
		self.tell_pane_at(pane, reply, |_| true);
	}

	/// [`Daemon::tell_pane`] to only the windows whose protocol level
	/// `level` admits ([`Daemon::broadcast_at`]). A reply on the pane's
	/// stream that windows pulling their screens get in this form is kept
	/// for one resuming ([`Pane::sent`]), whether one listens now or not.
	fn tell_pane_at(&mut self, pane: u64, reply: &Reply, level: impl Fn(u32) -> bool) {
		let Some(p) = self.panes.get_mut(&pane) else {
			return;
		};
		let log = level(wire::PULL_LEVEL) && reply.route() == Some(Route::Pane(pane));
		let frame = OnceCell::new();
		Self::broadcast_frame(&mut self.clients, reply, &frame, None, &p.window, p.seq, level);
		if log {
			let output = matches!(reply, Reply::Output { .. });
			// Reuse the live frame. Without a listener, don't build one
			// larger than the entire replay log just to evict it.
			let bytes = frame
				.into_inner()
				.unwrap_or_else(|| shared_frame(reply, replay::REPLAY_CAP));
			if let Some(bytes) = bytes {
				p.sent.log(p.seq, output, bytes);
			} else {
				p.sent.gap(p.seq, output);
			}
		}
	}

	/// Tells pane `id`'s windows whether its program waits for a password
	/// ([`Reply::PasswordInput`]) when that changed since they were last
	/// told, so they protect the keystrokes typed into it.
	fn check_password(&mut self, id: u64) {
		let Some(pane) = self.panes.get_mut(&id).filter(|p| p.shadow.is_none()) else {
			return;
		};
		let on = pane.password_input();
		if pane.password == Some(on) {
			return;
		}
		pane.password = Some(on);
		self.tell_pane(id, &Reply::PasswordInput { pane: id, on });
	}

	/// [`Daemon::check_password`] for every pane whose windows' news is old.
	#[cfg(unix)]
	fn check_passwords(&mut self) {
		let changed: Vec<u64> = self
			.panes
			.iter()
			.filter(|(_, p)| p.shadow.is_none() && p.password != Some(p.password_input()))
			.map(|(&id, _)| id)
			.collect();
		for id in changed {
			self.check_password(id);
		}
	}

	/// A window is attached: someone hears about the panes.
	#[cfg(unix)]
	fn watched(&self) -> bool {
		self.clients.values().any(|c| c.ready && c.kind.is_window())
	}

	/// The loop: waits for the notes, applies requests, parses and tees
	/// output, notices exits, saves the state, until it idles out, polling
	/// fails, a stop signal arrives or `claim` is lost.
	fn run(&mut self, wakeup: Wakeup, claim: &Claim) -> End {
		stencil_thread::set(stencil_thread::Qos::User);
		let mut checked = Instant::now();
		let mut followed = Instant::now();
		#[cfg(unix)]
		let mut asked = Instant::now();
		loop {
			// Closed pseudoterminals whose program has not been reaped yet
			// are checked again shortly, as is a structure waiting to be
			// saved.
			let reaping = self.panes.values().any(|p| !p.open && p.exited.is_none());
			// Idle waits wake it when they may hold.
			let paused = self
				.clients
				.values()
				.any(|c| c.pane_flow.values().any(|f| f.paused_at.is_some()));
			let timeout = if reaping || self.relaid || paused {
				50
			} else {
				self.idle_wait().map_or(1000, |ms| ms.min(1000))
			};
			// A held synchronized update or a predicted prompt times out
			// on the screen itself, without output to wake the loop.
			let timeout = self.sync_wait().map_or(timeout, |ms| timeout.min(ms));
			// What changed too soon after the followers' last summary is
			// told once it may be.
			let timeout = self
				.attention_wait(Instant::now())
				.map_or(timeout, |ms| timeout.min(ms));
			// A push held back while somebody looked goes when its time
			// comes.
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			let timeout = self
				.push_wait(Instant::now())
				.map_or(timeout, |ms| timeout.min(ms));
			// A daemon nobody watches does not poll the panes' terminals.
			#[cfg(unix)]
			let timeout = if self.watched() {
				let left = PASSWORD_EVERY.saturating_sub(asked.elapsed()).as_millis();
				timeout.min(i32::try_from(left).unwrap_or(i32::MAX))
			} else {
				timeout
			};
			if !self.wait(&wakeup, timeout) {
				return End::Failed;
			}
			#[cfg(unix)]
			if let Some(signal) = stencil_os::signal::take().first(&STOP_SIGNALS) {
				return End::Stopped(Some(signal));
			}
			// Before the stop it may ask for.
			self.restart_due(Instant::now());
			if self.stopping {
				return End::Stopped(None);
			}
			if let Some((from, id, exe)) = self.upgrade.take() {
				// Back only when it failed.
				let error = self.hand_over(&exe);
				tracing::warn!(error = %error, "cannot hand the daemon over");
				self.send(from, &Reply::Error { id, error });
			}
			self.tray_due(Instant::now());
			if checked.elapsed() >= CLAIM_CHECK {
				if !claim.held() {
					return End::Orphaned;
				}
				checked = Instant::now();
			}
			self.pump_due();
			self.resume_paused_panes();
			self.reap();
			if followed.elapsed() >= FOLLOW_EVERY {
				self.follow_dirs();
				followed = Instant::now();
			}
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			self.sweep_carlys();
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			self.sweep_notebooks();
			self.sweep_sqlites(Instant::now());
			#[cfg(unix)]
			if asked.elapsed() >= PASSWORD_EVERY && self.watched() {
				self.check_passwords();
				asked = Instant::now();
			}
			self.answer_waits();
			self.attention_due(Instant::now());
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			self.push_due(Instant::now());
			self.autosave();
			if self.idled_out(Instant::now()) {
				return End::Idle;
			}
		}
	}

	/// Whether, at `now`, no client has been attached and no program has
	/// run (a pane kept open outlives its program until it is killed) for
	/// [`IDLE_EXIT`], or [`FIRST_CLIENT`] while no client has connected yet;
	/// the idle stretch starts at the first call that finds it so. The
	/// tray is no client here: the daemon's own helper neither holds it
	/// nor is the first window it waits for.
	fn idled_out(&mut self, now: Instant) -> bool {
		let idle = self.clients.values().all(|c| c.kind == ClientKind::Tray)
			&& self
				.panes
				.values()
				.all(|p| p.shadow.is_some() || (p.exited.is_some() && !p.keep_open));
		if !idle {
			self.idle_since = None;
			return false;
		}
		let since = *self.idle_since.get_or_insert(now);
		let linger = if self.joined { IDLE_EXIT } else { FIRST_CLIENT };
		now.saturating_duration_since(since) >= linger
	}

	/// Milliseconds until the first pane's screen times out a held
	/// synchronized update or a predicted prompt
	/// ([`Terminal::sync_deadline`]); `None` when none holds one.
	fn sync_wait(&self) -> Option<i32> {
		let first = self
			.panes
			.values()
			.filter_map(|p| p.term.sync_deadline())
			.min()?;
		let left = first.saturating_duration_since(Instant::now()).as_millis();
		Some(i32::try_from(left).unwrap_or(i32::MAX))
	}

	/// Pumps the panes whose screens are past their
	/// [`Terminal::sync_deadline`], so a timed-out prediction or update is
	/// undone on the authoritative screen (and in the snapshots new windows
	/// get) though the program wrote nothing; windows' mirrors time out on
	/// their own.
	fn pump_due(&mut self) {
		let now = Instant::now();
		let due: Vec<u64> = self
			.panes
			.iter()
			.filter(|(_, p)| p.term.sync_deadline().is_some_and(|at| at <= now))
			.map(|(&id, _)| id)
			.collect();
		for id in due {
			if let Some(p) = self.panes.get_mut(&id) {
				p.state_dirty = true;
			}
			self.dirty = true;
			self.output(id);
		}
	}

	/// Sleeps until the wake socket is poked (at most `timeout`
	/// milliseconds), then applies every note waiting; false when polling
	/// fails.
	#[cfg(unix)]
	fn wait(&mut self, wakeup: &Wakeup, timeout: i32) -> bool {
		// The stop signals' socket too ([`STOP_SIGNALS`]; -1, skipped, in a
		// daemon that does not catch them): the loop takes them after.
		let signals = stencil_os::signal::fd().map_or(-1, |fd| fd.as_raw_fd());
		let mut fds = [
			libc::pollfd { fd: wakeup.poke.as_raw_fd(), events: libc::POLLIN, revents: 0 },
			libc::pollfd { fd: signals, events: libc::POLLIN, revents: 0 },
		];
		// SAFETY: two valid pollfds that outlive the call.
		let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
		if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
			tracing::error!(error = %io::Error::last_os_error(), "daemon polling failed");
			return false;
		}
		if fds[0].revents != 0 {
			drain(&wakeup.poke);
			while let Ok(note) = wakeup.rx.try_recv() {
				self.note(note);
			}
		}
		true
	}

	/// Sleeps until a note arrives (at most `timeout` milliseconds), then
	/// applies it and every other waiting. False when no thread can send
	/// any more.
	#[cfg(windows)]
	fn wait(&mut self, wakeup: &Wakeup, timeout: i32) -> bool {
		let timeout = Duration::from_millis(u64::try_from(timeout).unwrap_or(0));
		match wakeup.rx.recv_timeout(timeout) {
			Ok(note) => self.note(note),
			Err(RecvTimeoutError::Timeout) => return true,
			Err(_) => return false,
		}
		while let Ok(note) = wakeup.rx.try_recv() {
			self.note(note);
		}
		true
	}

	/// Milliseconds until the first idle wait may hold (the loop wakes for
	/// it), `None` without idle waits.
	fn idle_wait(&self) -> Option<i32> {
		self
			.waits
			.iter()
			.filter_map(|w| {
				let Until::Idle(ms) = w.until else {
					return None;
				};
				let pane = self.panes.get(&w.pane)?;
				let quiet = pane.wrote_at.max(w.since).elapsed();
				let left = Duration::from_millis(u64::from(ms)).saturating_sub(quiet);
				Some(i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1))
			})
			.min()
	}

	/// Answers the waits whose condition holds, and those that can no
	/// longer be met.
	fn answer_waits(&mut self) {
		if self.waits.is_empty() {
			return;
		}
		let mut answers = Vec::new();
		self.waits.retain(|w| {
			let outcome = match self.panes.get(&w.pane) {
				Some(pane) => pane.meets(w.until, w.since),
				None => Some(Err("the pane was closed")),
			};
			let Some(outcome) = outcome else {
				return true;
			};
			answers.push((w.client, match outcome {
				Ok(status) => Reply::Waited { id: w.id, status },
				Err(error) => Reply::Error { id: w.id, error: error.to_owned() },
			}));
			false
		});
		for (client, reply) in answers {
			self.send(client, &reply);
		}
	}

	/// Saves the state when due: a new structure at once (at most every
	/// [`state::LAYOUT_GAP`], serializing zero panes), and changed panes every
	/// [`state::SAVE_EVERY`] (serializing only panes marked `state_dirty`).
	fn autosave(&mut self) {
		let now = Instant::now();
		let pane_due = self.dirty
			&& self
				.saved_at
				.is_none_or(|at| now.duration_since(at) >= state::SAVE_EVERY);
		let layout_due = self.relaid
			&& self
				.relaid_at
				.is_none_or(|at| now.duration_since(at) >= state::LAYOUT_GAP);
		if !pane_due && !layout_due {
			return;
		}
		if self.layouts.is_empty() {
			if std::mem::take(&mut self.stored) {
				self.store.save(StateUpdate::Full(State {
					next_block: self.next_block,
					layouts:    BTreeMap::new(),
					theme:      self.theme,
					surfaces:   self.told.then_some(self.surfaces),
					panes:      Vec::new(),
				}));
				self.saved_at = Some(now);
				self.relaid_at = Some(now);
				self.dirty = false;
			}
			// Nothing stored yet: clear `relaid` so the loop does not spin at
			// 50 ms, but keep `dirty` and per-pane `state_dirty` so the first
			// layout save snapshots panes spawned before it.
			self.relaid = false;
			return;
		}
		self.stored = true;
		let live_ids: Vec<u64> = self
			.panes
			.iter()
			.filter(|(_, p)| p.shadow.is_none())
			.map(|(&pane, _)| pane)
			.collect();
		let dirty_panes: Vec<_> = self
			.panes
			.iter_mut()
			.filter(|(_, p)| p.shadow.is_none() && ((pane_due && p.state_dirty) || !p.persisted))
			.map(|(&pane, p)| {
				p.state_dirty = false;
				p.persisted = true;
				Self::snapshot_pane(pane, p, state::PANE_HISTORY_CAP)
			})
			.collect();
		self.store.save(StateUpdate::Delta(StateDelta {
			next_block: self.next_block,
			layouts: self.layouts.clone(),
			theme: self.theme,
			surfaces: self.told.then_some(self.surfaces),
			live_ids,
			dirty_panes,
		}));
		self.relaid_at = Some(now);
		self.relaid = false;
		if pane_due {
			self.saved_at = Some(now);
			self.dirty = false;
		}
	}

	/// What the state file keeps now, for the caller to save: the
	/// structure, every pane's program and arguments, directory, sizes,
	/// screen and newest scrollback (up to [`state::PANE_HISTORY_CAP`]
	/// bytes), and the omp session file it reported (`None` until a window
	/// sent a structure: panes without one are nobody's to restore). Once
	/// the last structure is gone (windows closed for good), an empty state
	/// replaces the one saved before, which would restore them.
	fn state(&mut self) -> Option<State> {
		if !self.layouts.is_empty() {
			self.stored = true;
			return Some(self.snapshot(state::PANE_HISTORY_CAP));
		}
		std::mem::take(&mut self.stored).then(|| State {
			next_block: self.next_block,
			layouts:    BTreeMap::new(),
			theme:      self.theme,
			surfaces:   self.told.then_some(self.surfaces),
			panes:      Vec::new(),
		})
	}

	/// Serializes a single non-shadow pane `p` with at most `history_cap` bytes
	/// of newest scrollback.
	fn snapshot_pane(pane: u64, p: &Pane, history_cap: usize) -> PaneState {
		let screen = p.term.screen();
		// A chat its user did not quit is kept as though it still ran.
		let cut_off = p.cut_off.as_ref().and_then(|(_, handle)| handle.as_ref());
		let handle = p.handles.handle.as_ref().or(cut_off);
		PaneState {
			pane,
			program: p.program.clone(),
			args: p.args.clone(),
			omp_session_file: match handle {
				Some(Handle::Omp { file, .. }) => Some(file.clone()),
				_ => None,
			},
			omp_restore: matches!(handle, Some(Handle::Omp { restore: true, .. })),
			acp_session: match handle {
				Some(Handle::Acp(session)) => Some(session.clone()),
				_ => None,
			},
			command: p
				.running
				.as_ref()
				.map(|(line, _)| line)
				.or(p.cut_off.as_ref().map(|(line, _)| line))
				.cloned(),
			cut_off: p.cut_off.is_some(),
			cwd: p.dir().to_string_lossy().into_owned(),
			width: p.pixels.0,
			height: p.pixels.1,
			identity: p.identity.clone(),
			cols: screen.cols(),
			rows: screen.rows(),
			exited: p.exited,
			keep_open: p.keep_open,
			prompt: p.prompt,
			screen: Bytes::from(screen.save()),
			history: Bytes::from(screen.save_history_within(history_cap)),
			plugin: p.plugin.clone(),
			limits: p.limits,
		}
	}

	/// Everything [`Daemon::state`] keeps, each scrollback's newest
	/// `history_cap` bytes (`usize::MAX`: whole), structure or not.
	fn snapshot(&self, history_cap: usize) -> State {
		let _span = tracing::debug_span!("daemon_snapshot", count = self.panes.len()).entered();
		// Mirrors of tmux panes are made again from tmux's output.
		let panes = self
			.panes
			.iter()
			.filter(|(_, p)| p.shadow.is_none())
			.map(|(&pane, p)| Self::snapshot_pane(pane, p, history_cap))
			.collect();
		State {
			next_block: self.next_block,
			layouts: self.layouts.clone(),
			theme: self.theme,
			surfaces: self.told.then_some(self.surfaces),
			panes,
		}
	}

	/// Takes over what the daemon before it saved (it crashed, was stopped
	/// or idled out): its structure for the next
	/// window, and each pane afresh in its last directory at its last size,
	/// under its saved screen and scrollback (its surfaces closed, read-only
	/// there): an agent pane whose chat session is known resuming it
	/// ([`state::relaunch`]) or else, when restartable, running its command
	/// again ([`state::rerun`]), any other its program as a login shell
	/// (with its native prompt style), which resumes the chat it was
	/// running once its prompt shows ([`state::typed_reopen`]), else runs
	/// the restartable program it was running ([`state::typed_rerun`]);
	/// an omp that understands
	/// `--restore` restores it instead ([`Handle::reopen`]), going on with
	/// what the end cut off. A plugin block starts
	/// again from the state it saved last, on a blank screen. The structure
	/// marks the login shells restored so windows drop the agent commands
	/// they named ([`mark_restored`]).
	fn restore(&mut self, saved: State) {
		let _span = tracing::debug_span!("daemon_restore", count = saved.panes.len()).entered();
		tracing::info!(count = saved.panes.len(), "restoring daemon panes");
		self.stored = true;
		self.next_block = self.next_block.max(saved.next_block);
		self.theme = saved.theme;
		// The restored shells get what the last window said.
		if let Some(surfaces) = saved.surfaces {
			self.surfaces = surfaces;
			self.told = true;
		}
		let (mut restored, mut lost) = (Vec::new(), Vec::new());
		let mut seeded = Vec::with_capacity(saved.panes.len());
		// Each pane goes back to the window key whose structure names it.
		let owners: HashMap<u64, &str> = saved
			.layouts
			.iter()
			.flat_map(|(window, layout)| pane_ids(layout).into_iter().map(|id| (id, window.as_str())))
			.collect();
		for pane in saved.panes {
			let id = pane.pane;
			let kept = pane.clone();
			let window = owners.get(&id).copied().unwrap_or_default().to_owned();
			// A safe start (#113): a pane whose restore panics is left out,
			// the others restore. AssertUnwindSafe: a panic leaves at most
			// this pane half started, which goes below.
			let restore = std::panic::AssertUnwindSafe(|| self.restore_pane(pane, window));
			match crate::unwind::isolate("daemon restore", id, restore) {
				Some(true) => {
					restored.push(id);
					seeded.push(kept);
				},
				Some(false) => seeded.push(kept),
				None => {
					self.panes.remove(&id);
					self.prompts.close(id);
					self.sync_panes();
					lost.push(id);
				},
			}
		}
		self.store.seed(seeded);
		// A pane left out leaves the structure too: no window keeps a leaf
		// naming it.
		self.layouts = saved
			.layouts
			.iter()
			.map(|(window, layout)| {
				(window.clone(), without_panes(&mark_restored(layout, &restored), &lost))
			})
			.collect();
		self.revise_all();
		self.tell_notes();
	}

	/// Starts saved pane `pane` again in window key `window`
	/// ([`Self::restore`]); true when it runs a login shell in place of its
	/// program (the structure marks it restored).
	fn restore_pane(&mut self, pane: PaneState, window: String) -> bool {
		if pane.plugin.is_some() {
			self.restore_block(pane, window);
			return false;
		}
		let seed =
			state::seed(&pane, profile::config(self.theme, self.scrollback, self.mirror_lenses()));
		let restore = pane.omp_restore;
		let handle = pane.acp_session.map(Handle::Acp).or_else(|| {
			pane
				.omp_session_file
				.map(|file| Handle::Omp { file, restore })
		});
		let handle = handle.as_ref();
		let reopen = handle.map_or(Reopen::Resume, Handle::reopen);
		let filter = |opening: Opening<'_>| {
			let line = pane.command.as_deref();
			self.filter_reopen(pane.pane, &pane.cwd, &pane.program, line, opening)
		};
		let relaunch =
			state::relaunch(&pane.program, &pane.args, handle, reopen, filter).or_else(|| {
				pane
					.exited
					.is_none()
					.then(|| state::rerun(&pane.program, &pane.args))
					.flatten()
			});
		let relaunched = relaunch.is_some();
		let args = relaunch.unwrap_or_else(|| profile::login_args(&pane.program));
		let typed = (pane.cut_off || seed.as_ref().is_some_and(|s| s.running))
			.then(|| {
				state::typed_reopen(&pane.program, &pane.args, handle, reopen, filter)
					.or_else(|| state::typed_rerun(&pane.args, pane.command.as_deref()))
			})
			.flatten();
		let spawn = Spawn {
			pane: pane.pane,
			cwd: pane.cwd,
			program: pane.program,
			args,
			cols: pane.cols,
			rows: pane.rows,
			theme: None,
			keep_open: pane.keep_open,
			// The native prompt is the window's to give (a viewer
			// preference): a restored shell starts again with the one it had.
			prompt: pane.prompt,
			plugin: None,
			limits: pane.limits,
		};
		if let Err(error) = self.start(&spawn, pane.identity, window) {
			tracing::warn!(id = spawn.pane, error = %error, "cannot restore daemon pane");
			return false;
		}
		if let Some(p) = self.panes.get_mut(&pane.pane) {
			p.resize(pane.cols, pane.rows, pane.width, pane.height);
			p.typed = typed.map(Typed::new);
			if let Some(seed) = seed {
				let screen = p.term.screen_mut();
				screen.seed_surfaces(seed.surfaces.0, &seed.surfaces.1);
				if let Err(error) = screen.restore_history(&seed.history) {
					tracing::warn!(id = pane.pane, error = %error, "cannot restore pane history");
				}
				// The caption windows seed the pane's title from.
				let title: String = seed.title.chars().filter(|c| !c.is_control()).collect();
				if !title.is_empty() {
					screen.feed(format!("\x1b]2;{title}\x07").as_bytes());
				}
			}
		}
		!relaunched
	}

	/// Starts saved plugin block pane `pane` again in window key `window`:
	/// its block with the state it saved last, at its last size, on a blank
	/// screen.
	fn restore_block(&mut self, pane: PaneState, window: String) {
		let spawn = Spawn {
			pane:      pane.pane,
			cwd:       pane.cwd,
			program:   String::new(),
			args:      Vec::new(),
			cols:      pane.cols,
			rows:      pane.rows,
			theme:     None,
			keep_open: pane.keep_open,
			prompt:    None,
			plugin:    pane.plugin,
			limits:    None,
		};
		if let Err(error) = self.start(&spawn, pane.identity, window) {
			tracing::warn!(id = spawn.pane, error = %error, "cannot restore plugin block");
			return;
		}
		if let Some(p) = self.panes.get_mut(&spawn.pane) {
			p.resize(pane.cols, pane.rows, pane.width, pane.height);
		}
	}

	/// Pane `id`'s reader queued output or reached the end of it: parses
	/// what it queued ([`Daemon::output`]) and notes a closed
	/// pseudoterminal, whose program the loop then reaps.
	fn pane_wrote(&mut self, id: u64) {
		self.output(id);
		if let Some(pane) = self.panes.get_mut(&id)
			&& pane.open
			&& pane.term.output_closed()
		{
			tracing::debug!(id, "pane pty output ended");
			pane.open = false;
		}
	}

	/// The surface clock sample (ms since [`Self::started`], with the
	/// instant used to measure them).
	fn clock(&self) -> SurfaceClock {
		SurfaceClock::realtime_since(self.started)
	}

	/// Parses what pane `id`'s program wrote (queued in its terminal), tees
	/// it to the windows and tells subscribers what it changed.
	///
	/// Windows at [`wire::BLOB_LEVEL`] or later get the surface images the
	/// screen took in as [`Reply::Blob`]s, then the output without the TSP
	/// `b` messages that carried them, so they neither receive the images
	/// base64-encoded nor decode and hash them again; windows at
	/// [`wire::IMAGE_LEVEL`] also get the kitty graphics images the screen
	/// decoded from direct uploads as [`Reply::Image`]s, and the output with
	/// a reference in place of each upload, so they neither receive nor
	/// decode those either; older windows get the output raw. Only the forms
	/// some window takes are made.
	fn output(&mut self, id: u64) {
		let _span = tracing::trace_span!("daemon_output", id).entered();
		let clock = self.clock();
		let Some(pane) = self.panes.get_mut(&id) else {
			return;
		};
		// A tmux pane's mirror reaches only the windows that know them.
		let shadow = pane.shadow.is_some();
		let floor = if shadow { wire::TMUX_LEVEL } else { 0 };
		let mut tee = output_tee(&self.clients, &pane.window, floor);
		// The form windows pulling their screens get, attached or not: one
		// resuming takes what it missed from it ([`Pane::sent`]).
		tee.imageless.get_or_insert_default();
		pane.term.set_surface_clock(clock);
		pane.term.pump_tee(&mut tee);
		let blobs = pane.term.screen_mut().take_relayed_blobs();
		let images = pane.term.screen_mut().take_relayed_images();
		if tee.parsed == 0 && blobs.is_empty() {
			return;
		}
		self.dirty = true;
		pane.state_dirty = true;
		pane.wrote_at = Instant::now();
		let (events, hooks, observed) = answer(id, pane);
		// Nobody hears of a mirror: its program is the tmux pane's.
		let (events, hooks, observed) = if shadow {
			(Vec::new(), Vec::new(), None)
		} else {
			(events, hooks, observed)
		};
		if let Some((state, new_prompt)) = observed {
			self.prompt_observe(id, state, new_prompt);
		}
		let Some(pane) = self.panes.get_mut(&id) else {
			return;
		};
		if pane.typed.as_ref().is_some_and(|t| t.line.is_some())
			&& state::at_prompt(pane.term.screen())
			&& let Some(line) = pane.typed.as_mut().and_then(|t| t.line.take())
		{
			tracing::debug!(id, "shell reopening the program it ran");
			pane.term.write(format!("{line}\r").as_bytes());
		}
		let blobbed = |level: u32| level >= floor && level >= wire::BLOB_LEVEL;
		let imaged = |level: u32| level >= floor && level >= wire::IMAGE_LEVEL;
		for RelayedBlob { id: blob, mime, bytes } in blobs {
			let bytes = Bytes::from_owner(bytes);
			self.tell_pane_at(id, &Reply::Blob { pane: id, id: blob, mime, bytes }, blobbed);
		}
		for RelayedImage { serial, command, width, height, opaque, pixels } in images {
			let command = Bytes::from(command);
			let pixels = Bytes::from_owner(Pixels(pixels));
			let image = Reply::Image { pane: id, serial, command, width, height, opaque, pixels };
			self.tell_pane_at(id, &image, imaged);
		}
		let Some(pane) = self.panes.get_mut(&id) else {
			return;
		};
		pane.seq += 1;
		let seq = pane.seq;
		// Output that folds or unscrolls renumbers the scrollback.
		let numbering = pane.term.screen().history_generation();
		pane.sent.numbered(seq, numbering);
		let output = |bytes: Option<Vec<u8>>| {
			let bytes = Bytes::from(bytes.filter(|bytes| !bytes.is_empty())?);
			Some(Reply::Output { pane: id, bytes, seq })
		};
		// Each output reaches a window that pulls, if only as its count, so
		// the last one it applied says exactly where it is.
		let imageless = tee.imageless.unwrap_or_default();
		let empty = imageless.is_empty();
		let imageless = Reply::Output { pane: id, bytes: Bytes::from(imageless), seq };
		self.tell_pane_at(id, &imageless, |level| {
			imaged(level) && (level >= wire::PULL_LEVEL || !empty)
		});
		if let Some(blobless) = output(tee.blobless) {
			self.tell_pane_at(id, &blobless, |level| blobbed(level) && !imaged(level));
		}
		if let Some(raw) = output(tee.raw) {
			self.tell_pane_at(id, &raw, |level| level >= floor && !blobbed(level));
		}
		for event in events {
			self.emit(&event);
		}
		let relist = hooks
			.iter()
			.any(|hook| matches!(hook, Hook::Cwd(_) | Hook::Title(_)));
		// An agent retitles itself as it moves to another project.
		let titled = hooks.iter().any(|hook| matches!(hook, Hook::Title(_)));
		for hook in hooks {
			self.hook(id, hook);
		}
		if titled {
			self.follow_dir(id);
		}
		if relist {
			self.sync_panes();
		}
		// A prompt printed right after the echo went off. It is the last
		// thing the program prints before it waits, so while more output is
		// on its way (whose batch asks again) the terminal isn't asked: a
		// stream costs no `tcgetattr` per batch.
		if self
			.panes
			.get(&id)
			.is_some_and(|p| !p.term.output_pending())
		{
			self.check_password(id);
		}
	}

	/// Follows tmux clients in front of the panes' shells
	/// ([`Daemon::follow_tmux`]), and where the programs of the panes
	/// running a command work ([`Daemon::follow_dir`]); the tmux sessions
	/// watched are queried again ([`Daemon::tmux_sweep`]). Where neither can
	/// be read ([`process::FOLLOWS`]: Windows) no pane is looked into: the
	/// process in front would cost a snapshot of the whole system per pane,
	/// on the loop that carries keys to the panes.
	fn follow_dirs(&mut self) {
		let ids: Vec<u64> = self
			.panes
			.iter()
			.filter(|_| process::FOLLOWS)
			.filter(|(_, p)| p.plugin.is_none() && p.shadow.is_none() && p.exited.is_none())
			.map(|(&id, _)| id)
			.collect();
		for id in ids {
			if !self.follow_tmux(id) {
				self.follow_dir(id);
			}
		}
		self.tmux_sweep();
	}

	/// Follows a tmux client in front of pane `id`'s shell into the
	/// directory of the tmux pane it shows, asking its server on a thread of
	/// its own ([`Note::Tmux`], [`Daemon::tmux_answered`]); once it left,
	/// tells the shell's own directory again and stops watching for it
	/// ([`Daemon::tmux_unhost`]). True while one is in front.
	fn follow_tmux(&mut self, id: u64) -> bool {
		let Some(pane) = self.panes.get_mut(&id) else {
			return false;
		};
		let client = pane
			.term
			.foreground_pgid()
			.and_then(|g| u32::try_from(g).ok())
			.and_then(process::worker)
			.and_then(tmux::client);
		let Some(client) = client else {
			if pane.tmux.dir.take().is_some() {
				let dir = pane.dir().to_string_lossy().into_owned();
				tracing::debug!(id, dir = %dir, "tmux left the pane; back to its shell's directory");
				self.moved(id, dir, true);
			}
			self.tmux_unhost(id);
			return false;
		};
		if !pane.tmux.asking {
			pane.tmux.asking = true;
			let notes = Arc::clone(&self.notes);
			let asked = stencil_thread::Builder::new("tern-daemon-tmux", stencil_thread::Qos::User)
				.spawn(move || {
					let answer = tmux::ask(&client);
					notes.send(Note::Tmux { pane: id, client, answer });
				});
			if let Err(error) = asked {
				tracing::warn!(id, error = %error, "cannot ask tmux where its pane works");
				pane.tmux.asking = false;
			}
		}
		true
	}

	/// Pane `id`'s tmux server said where the tmux pane its client
	/// (`client`) shows works and which session it shows: the session is
	/// watched ([`Daemon::tmux_host`]), and when the directory moved,
	/// subscribers hear ([`Event::CwdChanged`], `followed`), as do the
	/// plugins' hooks and their pane list.
	fn tmux_answered(&mut self, id: u64, client: &tmux::Client, answer: Option<tmux::Answer>) {
		let Some(pane) = self.panes.get_mut(&id) else {
			return;
		};
		pane.tmux.asking = false;
		let Some(answer) = answer else {
			return;
		};
		if pane.exited.is_none() {
			self.tmux_host(id, client, answer.session);
		}
		let Some(dir) = answer.dir else {
			return;
		};
		let Some(pane) = self.panes.get_mut(&id) else {
			return;
		};
		if pane.tmux.dir.as_deref() == Some(Path::new(&dir)) {
			return;
		}
		pane.tmux.dir = Some(PathBuf::from(&dir));
		tracing::debug!(id, dir = %dir, "pane followed tmux into another directory");
		self.moved(id, dir, true);
	}

	/// Tells subscribers ([`Event::CwdChanged`]), the plugins' hooks and
	/// their pane list that pane `id` works in `dir` now; `followed` when
	/// windows take it over what its shell reported.
	fn moved(&mut self, id: u64, dir: String, followed: bool) {
		if let Some(pane) = self.panes.get_mut(&id) {
			pane.state_dirty = true;
		}
		self.dirty = true;
		self.emit(&Event::CwdChanged { pane: id, cwd: dir.clone(), followed });
		self.hook(id, Hook::Cwd(dir));
		self.sync_panes();
	}

	/// Reads where pane `id`'s program works when the pane follows it
	/// ([`Pane::follows_dir`]: no shell reports its directory) and, when it
	/// moved, tells subscribers ([`Event::CwdChanged`]), the plugins' hooks
	/// and their pane list. The first read only counts as a move when it
	/// is not where the pane started.
	fn follow_dir(&mut self, id: u64) {
		let Some(pane) = self.panes.get_mut(&id).filter(|p| p.follows_dir()) else {
			return;
		};
		// The job in front (the program itself, unless it handed the
		// terminal to another), or the command a shell leading it waits on.
		let pid = pane
			.term
			.foreground_pgid()
			.and_then(|g| u32::try_from(g).ok())
			.or_else(|| pane.term.child_pid());
		let Some(dir) = pid.and_then(process::worker).and_then(process::cwd) else {
			return;
		};
		if pane.moved_to.as_deref() == Some(Path::new(&dir)) {
			return;
		}
		let first = pane.moved_to.replace(PathBuf::from(&dir)).is_none();
		let started_here = || {
			pane.cwd == Path::new(&dir)
				|| std::fs::canonicalize(&pane.cwd).is_ok_and(|start| start == Path::new(&dir))
		};
		if first && started_here() {
			return;
		}
		tracing::debug!(id, dir = %dir, "pane program changed directory");
		self.moved(id, dir, false);
	}

	/// Notices programs that exited and tells every window.
	fn reap(&mut self) {
		let mut exits = Vec::new();
		let mut mirrors = Vec::new();
		for (&id, pane) in &mut self.panes {
			if pane.shadow.is_some() {
				if let Some(status) = pane.term.exit_status() {
					mirrors.push((id, status));
				}
				continue;
			}
			if pane.exited.is_none()
				&& let Some(status) = pane.term.exit_status()
			{
				tracing::debug!(
					id,
					program = %pane.program,
					pid = pane.term.child_pid(),
					status,
					"pane process exited"
				);
				pane.exited = Some(status);
				pane.state_dirty = true;
				pane.open = false;
				pane.attention.ended();
				exits.push((id, status));
			}
		}
		for (pane, status) in mirrors {
			self.tmux_shadow_ended(pane, status);
		}
		if exits.is_empty() {
			return;
		}
		self.dirty = true;
		for (pane, status) in exits {
			self.prompts.close(pane);
			self.tell_pane(pane, &Reply::Exited { pane, status });
			self.emit(&Event::PaneExited { pane, status });
			self.hook(pane, Hook::Exited(status));
		}
		self.sync_panes();
	}

	/// Applies one note from another thread.
	fn note(&mut self, note: Note) {
		match note {
			Note::Joined(id, tx, pid) => {
				self.clients.insert(id, Client {
					tx,
					ready: false,
					version: 0,
					identity: self.local.clone(),
					kind: ClientKind::Window,
					since: 0,
					events: Events::NONE,
					fs: HashMap::new(),
					screens: HashMap::new(),
					gits: HashMap::new(),
					procs: HashMap::new(),
					profiles: HashMap::new(),
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					finds: Arc::default(),
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					avatars: None,
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					omps: HashMap::new(),
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					posting: Arc::default(),
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					notebooks: HashMap::new(),
					sqlites: HashMap::new(),
					browsers: false,
					opens: false,
					controls: false,
					relaunches: false,
					pid,
					window: String::new(),
					next_id: 0,
					spent: false,
					known: 0,
					json: false,
					closed: false,
					sizes: HashMap::new(),
					synced: stencil_hash::HashSet::default(),
					pane_flow: HashMap::new(),
					pane_in_flight: 0,
					pane_bulk: None,
					shown: Vec::new(),
					attention: false,
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					away: false,
				});
			},
			Note::Gone(id) => {
				if let Some(hub) = &self.files {
					hub.leave(id);
				}
				if let Some(hub) = &self.canvases {
					hub.leave(id);
				}
				if let Some(mut client) = self.clients.remove(&id) {
					tracing::info!(id, kind = ?client.kind, "daemon client detached");
					// The last window of its key, one of this machine's,
					// leaving without closing for good leaves its sessions
					// for a launch beside another window to take.
					if client.ready
						&& client.kind == ClientKind::Window
						&& !client.closed
						&& window_key(&client.window)
						&& !self.shows(&client.window)
					{
						self.dropped.insert(client.window.clone());
					}
					// One that left without a hello came all the same.
					self.joined |= !client.ready;
					// A script that used none of the ids its welcome gave it
					// (`tern ls`) hands the block back while it is the last
					// one out, so scripts polling the daemon don't push the
					// next window's ids up, past what a double holds exactly.
					if client.ready
						&& !client.kind.is_window()
						&& !client.spent
						&& self.next_block == client.next_id + ID_BLOCK
					{
						self.next_block = client.next_id;
					}
					retire(client.fs.drain().map(|(_, worker)| worker).collect());
					retire(client.screens.drain().map(|(_, screen)| screen).collect());
					retire(client.gits.drain().map(|(_, worker)| worker).collect());
					retire(client.procs.drain().map(|(_, feed)| feed).collect());
					// Its recordings go on, followed by others or none.
					self.recordings.leave(id);
					// Finds still running answer nobody.
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					client.finds.gone.store(true, Ordering::Relaxed);
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					retire(client.avatars.take().into_iter().collect());
					// Nor do omp posts.
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					for posts in client.omps.values() {
						posts.gone.store(true, Ordering::Relaxed);
					}
					// Its hosted Carly parks, or ends with a window closed
					// for good.
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					self.carly_release(|holder| holder.0 == id, !client.closed);
					// Its kernels park, or end with a window closed for good.
					#[cfg(not(any(target_os = "ios", target_os = "android")))]
					self.notebooks_gone(id, client.closed);
					// Its databases park, or close with a window closed for
					// good.
					self.sqlites_gone(id, client.closed);
					if client.ready && client.kind != ClientKind::Tray {
						self.emit(&Event::ClientLeft(client.info(id)));
					}
				}
				self.waits.retain(|w| w.client != id);
				if self.focused == Some(id) {
					self.focused = None;
				}
				self.sizes_left(id);
				for (to, reply) in self.relay.left(id) {
					self.send(to, &reply);
				}
				self.listings.retain(|&(client, _), stop| {
					if client == id {
						stop.store(true, Ordering::Relaxed);
					}
					client != id
				});
				// A window too old for the agents tray may have been the last.
				self.apply_screen_env();
			},
			Note::Request(id, request) => self.request(id, request),
			Note::Fork { client, id, op } => self.fork(client, id, op),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::Push(outcome) => self.push_outcome(&outcome),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::Answers(polled) => self.push_answers(&polled),
			Note::JsonHello(id) => {
				if let Some(client) = self.clients.get_mut(&id) {
					client.json = true;
				}
				self.relay.session(id);
				let hello = Request::Hello {
					version:  wire::VERSION,
					identity: None,
					kind:     ClientKind::Cli,
					window:   String::new(),
					fresh:    false,
				};
				self.request(id, hello);
			},
			Note::Fs { client, id } => self.fs_events(client, id),
			Note::Git { client, id } => self.git_events(client, id),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::GitAvatars { client } => self.git_avatars(client),
			Note::Screen { client, id } => self.screen_events(client, id),
			Note::Procs { client, id } => self.procs_events(client, id),
			Note::Profile(key) => {
				let sends = self.recordings.events(key);
				self.send_profiles(sends);
			},
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::Keepalive(reply) => {
				let output = self
					.panes
					.values()
					.filter(|pane| matches!(pane.handles.handle, Some(Handle::Omp { .. })))
					.map(|pane| pane.wrote_at);
				let decision = super::keepalive::decide(Instant::now(), output, None);
				let _ = reply.send(decision);
			},
			Note::Pane(id) => self.pane_wrote(id),
			Note::Plugins => self.plugins_ready(),
			Note::Tmux { pane, client, answer } => self.tmux_answered(pane, &client, answer),
			Note::TmuxControl { helper, events } => self.tmux_control(helper, events),
			Note::Prompt => self.prompt_values(),
			#[cfg(any(target_os = "macos", target_os = "linux", windows))]
			Note::TrayIcon(on) => self.tray.want(on),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::Carly(key) => self.carly_events(&key),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Note::Notebook { kernel } => self.notebook_events(kernel),
			Note::Sqlite { feed } => self.sqlite_events(feed),
		}
	}

	/// Applies client `from`'s request.
	fn request(&mut self, from: u64, request: Request) {
		let _span = tracing::trace_span!(
			"daemon_request",
			id = from,
			kind = request_kind(&request),
			bytes = match &request {
				Request::Input { bytes, .. } => bytes.len(),
				Request::Layout(json)
				| Request::SwapLayout { json, .. }
				| Request::Browser { json, .. }
				| Request::BrowserAnswer { json, .. }
				| Request::BlockEvent { event: json, .. }
				| Request::Open { request: json, .. }
				| Request::OpenAnswer { reply: json, .. }
				| Request::Control { line: json, .. }
				| Request::ControlAnswer { reply: json, .. } => json.len(),
				Request::Paste { text, flavors, .. } => {
					text.len() + flavors.iter().map(|(_, data)| data.len()).sum::<usize>()
				},
				_ => 0,
			}
		)
		.entered();
		// Nothing but a hello (or `tern whoami`'s question) before the
		// hello: a connection that skips it is dropped.
		let greeted = self.clients.get(&from).is_some_and(|c| c.ready);
		if !greeted && !matches!(request, Request::Hello { .. } | Request::Whoami { .. }) {
			tracing::warn!(id = from, "daemon request before hello");
			self.note(Note::Gone(from));
			return;
		}
		// What the user types into a pane answers the notice it waited
		// with.
		let typed = match &request {
			Request::Input { pane, .. } | Request::Key { pane, .. } | Request::Paste { pane, .. } => {
				Some(*pane)
			},
			_ => None,
		};
		if let Some(p) = typed.and_then(|pane| self.panes.get_mut(&pane)) {
			p.attention.answered();
		}
		// A phone that speaks may have handed the gateway the token its
		// live surface's state waits for.
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		self.push_heard(from, Instant::now());
		match request {
			Request::Hello { version, identity, kind, window, fresh } => {
				let window = self.claim(window, fresh, identity.is_some(), kind);
				self.hello(from, version, identity, kind, window, fresh);
				// A window too old for the agents tray takes it away.
				self.apply_screen_env();
			},
			Request::Spawn(spawn) => {
				self.spend(from);
				self.spawn(from, &spawn);
			},
			Request::Input { pane, bytes } => self.input(from, pane, &bytes),
			Request::Resize { pane, cols, rows, width, height } => {
				let size = (cols, rows, width, height);
				let Some(client) = self.clients.get_mut(&from) else {
					return;
				};
				// Kept for when its sizes come to apply.
				client.sizes.insert(pane, size);
				let window = client.window.clone();
				let script = !client.kind.is_window();
				// The first window to size its key's panes holds the sizes
				// until another takes them (focus, typing, it leaving), so
				// two windows' sizes never mix.
				let holder = match self.sizing.get(&window).copied() {
					Some(holder) => holder,
					None if !script => {
						self.sizing.insert(window, from);
						from
					},
					None => from,
				};
				if holder == from {
					self.resize_pane(pane, size);
				}
			},
			Request::Clear { pane } => {
				if let Some(p) = self.panes.get_mut(&pane) {
					p.term.clear();
					p.state_dirty = true;
					self.dirty = true;
					self.output(pane);
				}
			},
			// A mirror ends with its tmux pane.
			Request::Kill { pane } if self.is_shadow(pane) => {},
			Request::Kill { pane } => {
				if self.panes.remove(&pane).is_some() {
					for client in self.clients.values_mut() {
						client.synced.remove(&pane);
						client.forget_pane_flow(pane);
					}
					self.prompts.close(pane);
					self.dirty = true;
					self.emit(&Event::PaneClosed { pane, by: from });
					self.sync_panes();
				}
			},
			Request::Layout(json) => {
				self.spend(from);
				let window = self.window_of(from);
				self.relay_layout(from, window, json);
			},
			Request::SwapLayout { id, base, json } => {
				self.spend(from);
				self.swap_layout(from, id, base, json);
			},
			// A phone or another computer showing this machine's panes
			// leaves them looking as this machine's own windows say.
			Request::Theme(_)
			| Request::Scrollback { .. }
			| Request::Lenses { .. }
			| Request::NativePrompt(_)
			| Request::Surfaces { .. }
			| Request::PromptConfig(_)
			| Request::PromptPreview(_)
				if !self.sets_looks(from) =>
			{
				tracing::debug!(client = from, "network window's look ignored");
			},
			Request::Theme(theme) => {
				self.theme = *theme;
				self.dirty = true;
				for pane in self.panes.values_mut() {
					pane.term.respond(|s| s.set_theme(self.theme));
				}
			},
			Request::Scrollback { lines } => {
				self.scrollback = usize::try_from(lines).unwrap_or(usize::MAX);
				for pane in self.panes.values_mut() {
					pane.term.screen_mut().set_scrollback_lines(self.scrollback);
				}
			},
			Request::Lenses { off } => {
				self.lenses.set_off(&off);
			},
			Request::NativePrompt(on) => self.native_prompt = on,
			Request::HostSettings { patch } => self.host_settings(from, patch.as_deref()),
			Request::SharedHosts => self.shared_hosts(from),
			Request::WidgetAction { plugin, widget, row, act } => {
				let action = stencil_plugins::widget::WidgetAction { widget, row, act };
				self.widget_action(from, &plugin, action);
			},
			Request::Surfaces {
				enabled,
				dark,
				reduce_motion,
				lenses,
				complete,
				hour12,
				fold_lines,
				no_tray,
			} => {
				let surfaces = SurfaceEnv {
					enabled,
					dark,
					reduce_motion,
					hour12,
					lenses,
					complete,
					fold_lines,
					no_tray,
				};
				self.dirty |= !self.told || surfaces != self.surfaces;
				self.surfaces = surfaces;
				self.told = true;
				self.apply_screen_env();
			},
			Request::CloseWindow => self.close_window(from),
			Request::Focus => {
				self.focused = Some(from);
				let window = self.window_of(from);
				if self.sizing.get(&window) != Some(&from) {
					self.take_sizes(from);
				}
			},
			Request::Stop => {
				self.stopping |= self
					.clients
					.get(&from)
					.is_some_and(|c| matches!(c.kind, ClientKind::Window | ClientKind::Tray));
			},
			// The build it became would serve again what its user stopped.
			Request::Upgrade { id, .. } if self.stopping_for_user() => {
				let error = String::from("the session daemon is stopping");
				self.send(from, &Reply::Error { id, error });
			},
			Request::Upgrade { id, exe } => {
				if self
					.clients
					.get(&from)
					.is_some_and(|c| matches!(c.kind, ClientKind::Window | ClientKind::Tray))
				{
					self.upgrade = Some((from, id, exe));
				} else {
					let error =
						String::from("only a window or the tray on this machine may upgrade the daemon");
					self.send(from, &Reply::Error { id, error });
				}
			},
			Request::PluginReload { id, plugin } => self.reload_plugins(from, id, &plugin),
			Request::BlockEvent { pane, block, event } => {
				self.block_event(from, pane, block, event);
			},
			Request::Open { id, request } => {
				let window = self.window_of(from);
				let to = open_window(&self.clients, &window, self.focused);
				let (to, reply) = self.relay.open(from, id, request, to);
				self.send(to, &reply);
			},
			Request::OpenAnswer { call, reply } => {
				if let Some((to, reply)) = self.relay.open_answer(from, call, reply) {
					self.send(to, &reply);
				}
			},
			Request::Blobs { pane, ids } => self.send_blobs(from, pane, &ids),
			// The network service orders its streams by it; here it says
			// which panes somebody looks at.
			Request::Shown { panes } => {
				if let Some(client) = self.clients.get_mut(&from) {
					client.shown = panes;
				}
			},
			Request::Attention { on } => self.follow_attention(from, on, Instant::now()),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Request::PushGrant { id, grant } => self.push_grant(from, id, grant),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Request::PushRevoke { grant } => self.push_revoke(from, &grant),
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Request::Presence { active } => self.presence(from, active),
			// A phone's daemon serves no phones: it keeps no grant and
			// pushes to nobody.
			#[cfg(any(target_os = "ios", target_os = "android"))]
			Request::PushGrant { id, .. } => {
				let error = Some(String::from("this host is a phone: it sends no notifications"));
				self.send(from, &Reply::PushGrant { id, error });
			},
			#[cfg(any(target_os = "ios", target_os = "android"))]
			Request::PushRevoke { .. } | Request::Presence { .. } => {},
			Request::Sync { pane, epoch, have } => self.sync(from, pane, epoch, have),
			Request::PaneCredit { pane, bytes } => self.pane_credit(from, pane, bytes),
			Request::HistoryPage { pane, before, max, generation } => {
				self.history_page(from, pane, before, max, generation);
			},
			Request::Opens => {
				if let Some(client) = self.clients.get_mut(&from)
					&& client.kind.is_window()
				{
					client.opens = true;
				}
			},
			Request::ListDir { id, path, depth, dirs_only } => {
				self.list(from, id, &path, depth, dirs_only);
			},
			Request::CancelList { id } => {
				if let Some(stop) = self.listings.remove(&(from, id)) {
					stop.store(true, Ordering::Relaxed);
				}
			},
			Request::Whoami { pane } => {
				let Some(client) = self.clients.get(&from) else {
					return;
				};
				let reply = match self.panes.get(&pane) {
					Some(p) => Reply::Identity(p.identity.clone()),
					None => Reply::Failed { pane, error: String::from(NO_PANE) },
				};
				queue(&client.tx, &reply);
			},
			Request::SetKeepOpen { pane, on } => {
				let Some(p) = self.panes.get_mut(&pane) else {
					return;
				};
				p.keep_open = on;
				p.state_dirty = true;
				self.dirty = true;
				self.tell_pane(pane, &Reply::KeepOpen { pane, on });
			},
			Request::Inspect { id } => {
				let window = self.window_of(from);
				let inspect = Inspect {
					layout:   self.layouts.get(&window).cloned(),
					panes:    self
						.panes
						.iter()
						.filter(|(_, p)| p.window == window && p.shadow.is_none())
						.map(|(&pane, p)| p.info(pane))
						.collect(),
					clients:  self
						.clients
						.iter()
						.filter(|(_, c)| c.ready && c.kind != ClientKind::Tray)
						.map(|(&conn, c)| c.info(conn))
						.collect(),
					revision: self.revision_of(&window),
				};
				self.send(from, &Reply::Inspect { id, inspect });
			},
			Request::Process { id, pane } => {
				let reply = match self.panes.get(&pane) {
					Some(p) => Reply::Process { id, process: process_info(pane, p) },
					None => Reply::Error { id, error: String::from(NO_PANE) },
				};
				self.send(from, &reply);
			},
			Request::Put { id, path, offset, bytes, done, mode } => {
				self.put(from, id, &path, put::Chunk { offset, bytes, done, mode });
			},
			Request::Capture { id, pane, format, scrollback, surfaces } => {
				let reply = match self.panes.get(&pane) {
					Some(p) => Reply::Capture {
						id,
						text: p
							.term
							.screen()
							.capture(format, stencil_term::Capture { scrollback, surfaces }),
					},
					None => Reply::Error { id, error: String::from(NO_PANE) },
				};
				self.send(from, &reply);
			},
			Request::PaneSave { id, pane } => {
				let reply = match self.panes.get(&pane) {
					Some(p) => {
						let screen = p.term.screen();
						Reply::PaneSaved {
							id,
							cols: screen.cols(),
							rows: screen.rows(),
							exited: p.exited,
							keep_open: p.keep_open,
							screen: Bytes::from(screen.save()),
							history: Bytes::from(screen.save_history()),
						}
					},
					None => Reply::Error { id, error: String::from(NO_PANE) },
				};
				self.send(from, &reply);
			},
			Request::Key { pane, key, mods } => {
				if let (Some(p), Some(key)) = (self.panes.get_mut(&pane), wire::key_named(&key)) {
					let _ = p.term.press(key, mods);
				}
			},
			Request::Mouse { pane, action, button, col, row, mods } => {
				if let Some(p) = self.panes.get_mut(&pane) {
					let cell = p.term.screen().cell_size();
					let _ = p.term.mouse(&MouseEvent {
						action,
						button,
						mods,
						col,
						row,
						x: u32::from(col) * cell.width,
						y: u32::from(row) * cell.height,
					});
				}
			},
			Request::Paste { pane, text, flavors } => self.paste(pane, &text, flavors),
			Request::Subscribe { events } => {
				if let Some(client) = self.clients.get_mut(&from) {
					client.events = events;
				}
			},
			Request::Wait { id, pane, until } => {
				if self.panes.contains_key(&pane) {
					self
						.waits
						.push(Waiter { client: from, id, pane, until, since: Instant::now() });
				} else {
					self.send(from, &Reply::Error { id, error: String::from(NO_PANE) });
				}
			},
			Request::Fs { id, request } => self.fs_request(from, id, request),
			Request::Git { id, json } => self.git_request(from, id, &json),
			Request::Procs { id, json } => self.procs_request(from, id, &json),
			Request::Profile { id, json } => self.profile_request(from, id, &json),
			Request::Omp { id, json } => self.omp_request(from, id, &json),
			Request::Notebook { id, json } => self.notebook_request(from, id, &json),
			Request::Sqlite { id, json } => self.sqlite_request(from, id, &json),
			Request::PromptConfig(config) => self.set_prompt_config(config),
			Request::PromptPreview(preview) => self.set_prompt_preview(preview),
			Request::Screen { id, request } => self.screen_request(from, id, request),
			Request::File(request) => self.file(from, request),
			Request::Canvas(request) => self.canvas(from, request),
			// Scripts drive browsers; windows and remote clients do not.
			Request::Browser { id, json } => {
				if self
					.clients
					.get(&from)
					.is_some_and(|c| c.kind == ClientKind::Cli)
				{
					let window = self.window_of(from);
					let Self { relay, clients, focused, .. } = self;
					let (to, reply) = relay
						.ask(from, id, json, |pinned| browser_window(clients, &window, *focused, pinned));
					self.send(to, &reply);
				}
			},
			Request::Browsers => {
				if let Some(client) = self.clients.get_mut(&from)
					&& client.kind == ClientKind::Window
				{
					client.browsers = true;
				}
			},
			Request::BrowserAnswer { call, json } => {
				if let Some((to, reply)) = self.relay.answer(from, call, json) {
					self.send(to, &reply);
				}
			},
			// CLIs in panes drive windows' controls; nothing else does.
			Request::Control { id, line } => {
				if self
					.clients
					.get(&from)
					.is_some_and(|c| c.kind == ClientKind::Cli)
				{
					let window = self.window_of(from);
					let to = control_window(&self.clients, &window, self.focused);
					let (to, reply) = self.relay.control(from, id, line, to);
					self.send(to, &reply);
				}
			},
			Request::ControlAnswer { call, reply } => {
				if let Some((to, reply)) = self.relay.control_answer(from, call, reply) {
					self.send(to, &reply);
				}
			},
			Request::Controls => {
				if let Some(client) = self.clients.get_mut(&from)
					&& client.kind == ClientKind::Window
				{
					client.controls = true;
				}
			},
			Request::Restart { id } => self.restart(from, id),
			Request::Shutdown { id, confirmed } => self.shutdown(from, id, confirmed),
			Request::Show { id, what } => self.show(from, id, what),
			Request::Relaunches => {
				if let Some(client) = self.clients.get_mut(&from)
					&& client.kind == ClientKind::Window
				{
					client.relaunches = true;
				}
			},
			Request::TmuxWindow { pane, window } => self.tmux_select_window(pane, window),
			Request::TmuxPane { pane } => self.tmux_select_pane(pane),
		}
	}

	/// Hands client `from`'s file request to the hub, whose workers answer
	/// on the client's writer; without a hub, questions fail at once.
	fn file(&self, from: u64, request: files::wire::Request) {
		if let Some(hub) = &self.files {
			hub.request(from, request);
			return;
		}
		let (files::wire::Request::Open { id, .. }
		| files::wire::Request::Resume { id, .. }
		| files::wire::Request::Bytes { id, .. }
		| files::wire::Request::Stat { id, .. }
		| files::wire::Request::Search { id, .. }) = request
		else {
			return;
		};
		let error = files::wire::Error::Io(String::from("the file hub is not running"));
		self.send(from, &Reply::File(files::wire::Reply::Failed { id, error }));
	}

	/// Hands client `from`'s canvas request to the canvas hub; without
	/// one, opens fail at once.
	fn canvas(&self, from: u64, request: canvas::wire::Request) {
		if let Some(hub) = &self.canvases {
			hub.request(from, request);
			return;
		}
		if let canvas::wire::Request::Open { id, canvas: name, .. } = request {
			let error = canvas::wire::Error::Io(String::from("the canvas hub is not running"));
			let reply = canvas::wire::Reply::Failed { id, canvas: name, error };
			self.send(from, &Reply::Canvas(reply));
		}
	}

	/// Answers client `from`'s [`Request::Blobs`]: sends it alone each of
	/// blobs `ids` that pane `pane`'s screen holds or this machine's blob
	/// cache keeps, else another pane's screen holds (its cache copy may
	/// still be on its way to disk), as a [`Reply::Blob`].
	fn send_blobs(&self, from: u64, pane: u64, ids: &[String]) {
		let Some(p) = self.panes.get(&pane) else {
			return;
		};
		let mut found = 0;
		for id in ids {
			let blob = p.term.screen().find_blob(id).or_else(|| {
				self.panes.values().find_map(|other| {
					let blob = other.term.screen().surfaces().blob(id)?;
					Some(RelayedBlob {
						id:    id.clone(),
						mime:  blob.mime().to_owned(),
						bytes: blob.shared(),
					})
				})
			});
			let Some(RelayedBlob { id, mime, bytes }) = blob else {
				continue;
			};
			found += 1;
			self.send(from, &Reply::Blob { pane, id, mime, bytes: Bytes::from_owner(bytes) });
		}
		tracing::debug!(pane, asked = ids.len(), found, "sent a window blobs it lacked");
	}

	/// Sends `reply` to client `to`.
	fn send(&self, to: u64, reply: &Reply) {
		if let Some(client) = self.clients.get(&to) {
			client.send(reply);
		}
	}

	/// Tells every client subscribed to its kind about `event`.
	fn emit(&self, event: &Event) {
		let kind = event.kind();
		let mut frame: Option<Option<Bytes>> = None;
		for client in self.clients.values() {
			if client.ready
				&& client.events.contains(kind)
				&& let Some(frame) = frame.get_or_insert_with(|| framed(&Reply::Event(event.clone())))
			{
				let _ = client.tx.send(frame.clone());
			}
		}
	}

	/// Hands client `from`'s Files tree session `id` a request, starting the
	/// session's engine on the first (at most [`MAX_TREES`] per client: more
	/// are refused as a failed open); [`fs::Request::Close`] ends it.
	fn fs_request(&mut self, from: u64, id: u64, request: fs::Request) {
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		if request == fs::Request::Close {
			retire(client.fs.remove(&id).into_iter().collect());
			return;
		}
		if !client.fs.contains_key(&id) {
			let started = if client.fs.len() >= MAX_TREES {
				Err(String::from("Too many file trees open"))
			} else {
				// The engine's threads only nudge the loop, which forwards
				// what they queued ([`Daemon::fs_events`]).
				let notes = Arc::clone(&self.notes);
				let wake = stencil_thread::Wake::new(move || {
					let _ = notes.send(Note::Fs { client: from, id });
				});
				let config = stencil_files::worker::Config {
					quiet: crate::filetree::quiet_dirs(),
					..Default::default()
				};
				Worker::start(config, wake).map_err(|e| e.to_string())
			};
			match started {
				Ok(worker) => {
					client.fs.insert(id, worker);
				},
				Err(error) => {
					let root = match request {
						fs::Request::Open { root, .. } => root,
						_ => PathBuf::new(),
					};
					let event = fs::Event::Opened { root, repo: None, error: Some(error) };
					queue(&client.tx, &Reply::Fs { id, event });
					return;
				},
			}
		}
		if let Some(worker) = client.fs.get(&id) {
			worker.send(request);
		}
	}

	/// Sends client `client` what its Files tree session `id` queued.
	fn fs_events(&self, client: u64, id: u64) {
		let Some(c) = self.clients.get(&client) else {
			return;
		};
		let Some(worker) = c.fs.get(&id) else {
			return;
		};
		while let Some(event) = worker.try_recv() {
			queue(&c.tx, &Reply::Fs { id, event });
		}
	}

	/// Hands client `from`'s git session `id` a request
	/// ([`super::git::GitRequest`] JSON): `Find` answers from a thread of
	/// its own, `Open` starts (or replaces) the session's engine (at most
	/// [`MAX_GITS`] per client: more fail under the open's ticket), `Job`
	/// goes to the engine and `Close` ends it; `Create` makes a repository
	/// on a thread of its own ([`git_create`]) and `Avatar` asks the
	/// client's avatar fetcher ([`GitAvatars`]).
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn git_request(&mut self, from: u64, id: u64, json: &str) {
		use stencil_files::proto::path_string;
		use stencil_git::{
			Repo,
			worker::{Event as GitEvent, Job},
		};

		use super::git::{GitReply, GitRequest};

		let request = match serde_json::from_str::<GitRequest>(json) {
			Ok(request) => request,
			Err(error) => {
				tracing::warn!(from, id, %error, "malformed git request");
				return;
			},
		};
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		match request {
			GitRequest::Find { dir, config } => {
				let finds = Arc::clone(&client.finds);
				if finds.running.fetch_add(1, Ordering::AcqRel) >= MAX_GIT_FINDS {
					finds.running.fetch_sub(1, Ordering::AcqRel);
					let reply =
						GitReply::Found(Err(String::from("Too many repository lookups at once")));
					send_git(&client.tx, id, &reply);
					return;
				}
				let tx = client.tx.clone();
				let found =
					stencil_thread::Builder::new("tern-daemon-git-find", stencil_thread::Qos::User)
						.spawn(move || {
							let found = stencil_git::discover(Path::new(&dir), &config)
								.map(|root| path_string(&root));
							finds.running.fetch_sub(1, Ordering::AcqRel);
							if !finds.gone.load(Ordering::Relaxed) {
								send_git(&tx, id, &GitReply::Found(found));
							}
						});
				if let Err(error) = found {
					client.finds.running.fetch_sub(1, Ordering::AcqRel);
					let reply = GitReply::Found(Err(error.to_string()));
					send_git(&client.tx, id, &reply);
				}
			},
			GitRequest::Open { root, config, ticket, limit } => {
				if !client.gits.contains_key(&id) && client.gits.len() >= MAX_GITS {
					let event = GitEvent::Failed {
						what:  "repository".into(),
						error: String::from("Too many repositories open"),
					};
					send_git(&client.tx, id, &GitReply::Event { ticket, event });
					return;
				}
				// The engine's thread only nudges the loop, which forwards
				// what it queued ([`Daemon::git_events`]).
				let notes = Arc::clone(&self.notes);
				let wake = stencil_thread::Wake::new(move || {
					notes.send(Note::Git { client: from, id });
				});
				let cache = stencil_sys::user::Env::current()
					.cache_dir("Tern")
					.map(|dir| dir.join("git"));
				let repo = Repo { root: PathBuf::from(root), config };
				let worker = GitWorker::spawn(repo, cache, limit, wake);
				worker.submit_with(ticket, Job::Open);
				retire(client.gits.insert(id, worker).into_iter().collect());
			},
			GitRequest::Job { ticket, job } => {
				if let Some(worker) = client.gits.get(&id) {
					worker.submit_with(ticket, job);
				}
			},
			GitRequest::Close => retire(client.gits.remove(&id).into_iter().collect()),
			GitRequest::Create { how, config } => git_create(client, id, how, config),
			GitRequest::Avatar { email, github } => {
				let notes = Arc::clone(&self.notes);
				client
					.avatars
					.get_or_insert_with(|| GitAvatars::new(from, notes))
					.ask(id, email, github);
			},
		}
	}

	/// Sends client `client` the avatars its fetcher resolved, each under
	/// the git session that last asked for it.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn git_avatars(&self, client: u64) {
		let Some(c) = self.clients.get(&client) else {
			return;
		};
		let Some(avatars) = &c.avatars else {
			return;
		};
		for (email, avatar) in avatars.fetcher.drain() {
			let id = avatars.asked.get(&email).copied().unwrap_or_default();
			send_git(&c.tx, id, &super::git::GitReply::Avatar { email, avatar });
		}
	}

	/// Drops git requests: this build has no git client core.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	fn git_request(&mut self, from: u64, id: u64, _: &str) {
		tracing::warn!(from, id, "git request on a daemon without git");
	}

	/// Sends client `client` what its git session `id` queued.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn git_events(&self, client: u64, id: u64) {
		let Some(c) = self.clients.get(&client) else {
			return;
		};
		let Some(worker) = c.gits.get(&id) else {
			return;
		};
		for (ticket, event) in worker.drain() {
			send_git(&c.tx, id, &super::git::GitReply::Event { ticket, event });
		}
	}

	/// Never called: there is no git session.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	#[allow(clippy::unused_self, reason = "the desktop build's signature")]
	const fn git_events(&self, _: u64, _: u64) {}

	/// Hands client `from`'s process session `id` a request
	/// ([`super::procs::ProcsRequest`] JSON): the first `Run` (processes) or
	/// `Vitals` (meters) that samples starts the session's sampler (at most
	/// [`MAX_PROCS`] per client: more fail), later ones set its interval or
	/// pause it, `Refresh` samples at once, `Signal` signals processes on
	/// this machine and answers how it went, and `Close` ends the session.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn procs_request(&mut self, from: u64, id: u64, json: &str) {
		use super::procs::{ProcsReply, ProcsRequest, Refusal};

		let request = match serde_json::from_str::<ProcsRequest>(json) {
			Ok(request) => request,
			Err(error) => {
				tracing::warn!(from, id, %error, "malformed process request");
				return;
			},
		};
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		match request {
			ProcsRequest::Run { on, every_ms } | ProcsRequest::Vitals { on, every_ms } => {
				let every = Duration::from_millis(every_ms.max(100));
				if let Some(feed) = client.procs.get(&id) {
					feed.sampler.run(on, every);
					return;
				}
				if !on {
					return;
				}
				if client.procs.len() >= MAX_PROCS {
					let reply = ProcsReply::Failed(String::from("Too many process lists open"));
					send_procs(&client.tx, id, serde_json::to_string(&reply));
					return;
				}
				// The sampler only nudges the loop, which sends its newest
				// sample ([`Daemon::procs_events`]).
				let notes = Arc::clone(&self.notes);
				let wake = stencil_thread::Wake::new(move || {
					notes.send(Note::Procs { client: from, id });
				});
				let sampler = if matches!(request, ProcsRequest::Vitals { .. }) {
					Sampler::Vitals(stencil_procs::VitalsMonitor::start(every, wake))
				} else {
					Sampler::Procs(stencil_procs::Monitor::start(every, wake))
				};
				tracing::debug!(client = from, id, every_ms, "daemon process session opened");
				client.procs.insert(id, ProcsFeed { sampler, sent: 0 });
			},
			ProcsRequest::Refresh => {
				if let Some(feed) = client.procs.get(&id) {
					feed.sampler.refresh();
				}
			},
			ProcsRequest::Signal { signal, targets } => {
				let results = targets
					.into_iter()
					.map(|(pid, name)| {
						let refusal = stencil_procs::signal(pid, signal)
							.err()
							.map(|error| Refusal::from(&error));
						(pid, name, refusal)
					})
					.collect();
				let reply = ProcsReply::Signaled { signal, results };
				send_procs(&client.tx, id, serde_json::to_string(&reply));
				if let Some(feed) = client.procs.get(&id) {
					feed.sampler.refresh();
				}
			},
			ProcsRequest::Close => retire(client.procs.remove(&id).into_iter().collect()),
		}
	}

	/// Answers process requests: this machine cannot read its processes.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	fn procs_request(&mut self, from: u64, id: u64, _: &str) {
		if let Some(client) = self.clients.get(&from) {
			let reply =
				super::procs::ProcsReply::Failed(String::from("This machine can't read its processes"));
			send_procs(&client.tx, id, serde_json::to_string(&reply));
		}
	}

	/// Sends client `client` the newest sample of its process session `id`
	/// when it has not had it yet.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn procs_events(&mut self, client: u64, id: u64) {
		let Some(c) = self.clients.get_mut(&client) else {
			return;
		};
		let Some(feed) = c.procs.get_mut(&id) else {
			return;
		};
		let json = match &feed.sampler {
			Sampler::Procs(monitor) => {
				let Some(snapshot) = monitor.latest().filter(|s| s.seq > feed.sent) else {
					return;
				};
				feed.sent = snapshot.seq;
				super::procs::sample_json(&snapshot)
			},
			Sampler::Vitals(monitor) => {
				let Some(vitals) = monitor.latest().filter(|v| v.seq > feed.sent) else {
					return;
				};
				feed.sent = vitals.seq;
				serde_json::to_string(&super::procs::ProcsReply::Vitals(vitals))
			},
		};
		send_procs(&c.tx, id, json);
	}

	/// Never called: there is no process session.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	#[allow(clippy::unused_self, reason = "the desktop build's signature")]
	const fn procs_events(&mut self, _: u64, _: u64) {}

	/// Hands client `from`'s profile session `id` a request
	/// ([`super::profile::ProfileRequest`] JSON): `Record` starts a
	/// recording in the daemon's table (or follows the one under its key),
	/// `Watch` follows one, `Stop` and `Cancel` act on the one the session
	/// follows, `Close` stops following it. At most [`MAX_PROFILES`]
	/// sessions per client.
	fn profile_request(&mut self, from: u64, id: u64, json: &str) {
		use super::profile::{ProfileReply, ProfileRequest};

		let request = match serde_json::from_str::<ProfileRequest>(json) {
			Ok(request) => request,
			Err(error) => {
				tracing::warn!(from, id, %error, "malformed profile request");
				return;
			},
		};
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		let watcher = (from, id);
		let sends = match request {
			ProfileRequest::Record { key, .. } | ProfileRequest::Watch { key } => {
				if !client.profiles.contains_key(&id) && client.profiles.len() >= MAX_PROFILES {
					let why = String::from("Too many profiles followed at once");
					send_profile(&client.tx, id, &ProfileReply::Refused(why));
					return;
				}
				if let Some(old) = client.profiles.insert(id, key)
					&& old != key
				{
					self.recordings.close(watcher, old);
				}
				let sends = match request {
					ProfileRequest::Record { key, pid, process, secs, forget } => {
						let notes = Arc::clone(&self.notes);
						let wake = stencil_thread::Wake::new(move || {
							let _ = notes.send(Note::Profile(key));
						});
						self
							.recordings
							.record(watcher, key, pid, &process, secs, forget.as_deref(), wake)
					},
					_ => self.recordings.watch(watcher, key),
				};
				// A session the daemon follows nothing for keeps no entry.
				if sends.iter().any(|(w, reply)| {
					*w == watcher && matches!(reply, ProfileReply::Unknown | ProfileReply::Refused(_))
				}) {
					client.profiles.remove(&id);
				}
				sends
			},
			ProfileRequest::Stop => match client.profiles.get(&id) {
				Some(&key) => self.recordings.stop(key),
				None => Vec::new(),
			},
			ProfileRequest::Cancel => match client.profiles.remove(&id) {
				Some(key) => self.recordings.cancel(key),
				None => Vec::new(),
			},
			ProfileRequest::Close => {
				if let Some(key) = client.profiles.remove(&id) {
					self.recordings.close(watcher, key);
				}
				Vec::new()
			},
		};
		self.send_profiles(sends);
	}

	/// Sends each profile session its reply.
	fn send_profiles(&self, sends: recordings::Sends) {
		for ((client, id), reply) in sends {
			if let Some(c) = self.clients.get(&client) {
				send_profile(&c.tx, id, &reply);
			}
		}
	}

	/// Hands client `from`'s omp session `id` a request
	/// ([`super::omp::OmpRequest`] JSON): `Post` goes to the daemon's shared
	/// omp gateway on a thread of its own, which answers under its ticket
	/// (at most [`MAX_OMP_POSTS`] in flight per client: more are refused),
	/// `Cancel` drops a ticket's answer and `Close` drops every answer the
	/// session has in flight.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn omp_request(&mut self, from: u64, id: u64, json: &str) {
		use super::omp::{OmpFailure, OmpReply, OmpRequest};

		let request = match serde_json::from_str::<OmpRequest>(json) {
			Ok(request) => request,
			Err(error) => {
				tracing::warn!(from, id, %error, "malformed omp request");
				return;
			},
		};
		if !self.clients.contains_key(&from) {
			return;
		}
		match request {
			OmpRequest::Post { ticket, path, body, timeout_ms } => {
				let launcher = self.omp_launcher;
				let omp = self
					.omp
					.get_or_insert_with(|| stencil_git::omp::Omp::new(launcher))
					.clone();
				let Some(client) = self.clients.get_mut(&from) else {
					return;
				};
				let refuse = |tx: &Outbox, why: String| {
					let result = Err(OmpFailure::Refused(why));
					send_omp(tx, id, &OmpReply::Posted { ticket, result });
				};
				let posting = Arc::clone(&client.posting);
				if posting.fetch_add(1, Ordering::AcqRel) >= MAX_OMP_POSTS {
					posting.fetch_sub(1, Ordering::AcqRel);
					refuse(&client.tx, String::from("Too many omp requests at once"));
					return;
				}
				let posts = Arc::clone(client.omps.entry(id).or_default());
				posts.tickets.lock().insert(ticket, false);
				let tx = client.tx.clone();
				let thread_posts = Arc::clone(&posts);
				let thread_posting = Arc::clone(&posting);
				let posted =
					stencil_thread::Builder::new("tern-daemon-omp-post", stencil_thread::Qos::User)
						.spawn(move || {
							let result = omp
								.post(&path, &body, Duration::from_millis(timeout_ms))
								.map_err(OmpFailure::from);
							thread_posting.fetch_sub(1, Ordering::AcqRel);
							let cancelled = thread_posts.tickets.lock().remove(&ticket) != Some(false);
							if !cancelled && !thread_posts.gone.load(Ordering::Relaxed) {
								send_omp(&tx, id, &OmpReply::Posted { ticket, result });
							}
						});
				if let Err(error) = posted {
					posting.fetch_sub(1, Ordering::AcqRel);
					posts.tickets.lock().remove(&ticket);
					let result = Err(OmpFailure::Start(error.to_string()));
					send_omp(&client.tx, id, &OmpReply::Posted { ticket, result });
				}
			},
			OmpRequest::Cancel { ticket } => {
				let Some(client) = self.clients.get(&from) else {
					return;
				};
				if let Some(posts) = client.omps.get(&id)
					&& let Some(cancelled) = posts.tickets.lock().get_mut(&ticket)
				{
					*cancelled = true;
				}
			},
			OmpRequest::Close => {
				let Some(client) = self.clients.get_mut(&from) else {
					return;
				};
				if let Some(posts) = client.omps.remove(&id) {
					posts.gone.store(true, Ordering::Relaxed);
				}
				self.carly_release(|holder| holder == (from, id), true);
			},
			OmpRequest::Agent(request) => self.carly_request(from, id, request),
		}
	}

	/// Hands client `from`'s omp session `id` a request for its hosted
	/// Carly: [`Request::Open`](stencil_carly::remote::Request::Open) holds
	/// her ([`Self::carly_open`]); the rest go to her worker when this
	/// session holds her, and are dropped otherwise.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_request(&mut self, from: u64, id: u64, request: stencil_carly::remote::Request) {
		use stencil_carly::remote::Request as CarlyRequest;

		if let CarlyRequest::Open(open) = request {
			self.carly_open(from, id, open);
			return;
		}
		if let Some(hosted) = self
			.carlys
			.values()
			.find(|hosted| hosted.holder == (from, id))
		{
			hosted.worker.send(request);
		} else {
			tracing::warn!(from, id, "a Carly request from a session not holding her");
		}
	}

	/// Client `from`'s omp session `id` holds the hosted Carly of its user
	/// and window key: the one held elsewhere when `open.take` says so (the
	/// old holder hears [`Reply::Taken`](stencil_carly::remote::Reply)), else
	/// the parked one, else a new one (at most [`MAX_HOSTED`] live). The
	/// window then hears what it missed: the replies after `open.seen`, or
	/// for a new window process only the host calls still unanswered.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_open(&mut self, from: u64, id: u64, open: stencil_carly::remote::Open) {
		use stencil_carly::remote::{Reply as CarlyReply, Request as CarlyRequest, State};

		use super::omp::OmpReply;

		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let tx = client.tx.clone();
		let say = |reply: CarlyReply| send_omp(&tx, id, &OmpReply::Agent(reply));
		if !client.kind.is_window() {
			say(CarlyReply::Failed(String::from("Only windows talk to Carly")));
			return;
		}
		let key: CarlyKey = (client.identity.actor(), client.window.clone());
		let Some(dirs) = self.carly_dirs.clone() else {
			say(CarlyReply::Failed(String::from("This host has no folder to keep Carly's files in")));
			return;
		};
		let workspace = dirs.workspace.display().to_string();
		let held_elsewhere = self
			.carlys
			.iter()
			.filter(|(held, hosted)| hosted.holder.0 == from && hosted.holder.1 != id && **held != key)
			.count();
		if held_elsewhere >= MAX_CARLY_SESSIONS {
			say(CarlyReply::Failed(String::from("This window already holds a Carly")));
			return;
		}
		let seen = open.seen;
		if let Some(hosted) = self.carlys.get_mut(&key) {
			if hosted.holder.0 != from {
				if !open.take {
					say(CarlyReply::Elsewhere);
					return;
				}
				if let Some(old) = self.clients.get(&hosted.holder.0) {
					send_omp(&old.tx, hosted.holder.1, &OmpReply::Agent(CarlyReply::Taken));
				}
			}
			hosted.holder = (from, id);
			let state = hosted.worker.state();
			say(CarlyReply::Opened { workspace, fresh: false, state });
			carly_catch_up(hosted, &tx, seen);
			hosted.worker.send(CarlyRequest::Open(open));
			self.carly_events(&key);
			return;
		}
		if let Some((mut hosted, backlog)) = self.parked_carlys.adopt(&key) {
			let missed = seen.is_some_and(|seen| {
				seen < hosted.seq
					&& backlog
						.after(seen)
						.next()
						.is_none_or(|(at, _)| *at != seen + 1)
			});
			if backlog.overflowed() || missed {
				// What the window missed is gone: she starts over.
				retire(vec![hosted]);
			} else {
				hosted.backlog = backlog;
				hosted.holder = (from, id);
				hosted.worker.set_lease(true);
				let state = hosted.worker.state();
				say(CarlyReply::Opened { workspace, fresh: false, state });
				carly_catch_up(&mut hosted, &tx, seen);
				hosted.worker.send(CarlyRequest::Open(open));
				self.carlys.insert(key.clone(), hosted);
				self.carly_events(&key);
				return;
			}
		}
		if self.carlys.len() >= MAX_HOSTED {
			say(CarlyReply::Failed(String::from("Too many Carly windows on this host")));
			return;
		}
		match self.carly_spawn(&key, &dirs, open) {
			Ok(worker) => {
				worker.set_lease(true);
				say(CarlyReply::Opened { workspace, fresh: true, state: State::default() });
				self.carlys.insert(key, Hosted {
					worker,
					holder: (from, id),
					seq: 0,
					backlog: park::Backlog::new(CARLY_BACKLOG),
				});
			},
			Err(error) => say(CarlyReply::Failed(format!("Cannot start Carly: {error}"))),
		}
	}

	/// A new hosted Carly for `key`, her state in her actor's folder of
	/// `dirs`, her wake noting [`Note::Carly`].
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_spawn(
		&self,
		key: &CarlyKey,
		dirs: &CarlyDirs,
		open: stencil_carly::remote::Open,
	) -> io::Result<stencil_carly::worker::Worker> {
		let name = if key.1.is_empty() {
			"main"
		} else {
			key.1.as_str()
		};
		let hosted = stencil_carly::worker::Hosted {
			launcher:  Arc::clone(&self.carly_launcher),
			workspace: dirs.workspace.clone(),
			state:     dirs
				.cache
				.join("hosted")
				.join(actor_dir(&key.0))
				.join(sanitized(name)),
			schedule:  dirs.workspace.join("schedule.json"),
			runs:      dirs.cache.join("runs.json"),
			lease:     dirs
				.cache
				.join("owners")
				.join(format!("{}.lock", sanitized(name))),
			idle:      stencil_carly::IDLE,
		};
		let notes = Arc::clone(&self.notes);
		let woken = key.clone();
		let wake = stencil_thread::Wake::new(move || {
			notes.send(Note::Carly(woken.clone()));
		});
		stencil_carly::worker::Worker::spawn(hosted, open, wake)
	}

	/// Sends the holder of hosted Carly `key` what her worker queued, each
	/// [`Reply::Events`](stencil_carly::remote::Reply::Events) numbered and
	/// kept in her backlog.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_events(&mut self, key: &CarlyKey) {
		let Some(hosted) = self.carlys.get_mut(key) else {
			return;
		};
		let Some(client) = self.clients.get(&hosted.holder.0) else {
			return;
		};
		for reply in hosted.worker.take() {
			carly_deliver(hosted, &client.tx, reply);
		}
	}

	/// Lets go of the hosted Carlys whose holder `held` says: each parks
	/// (`park`) for a reconnect to adopt, releasing her lease, or is retired.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_release(&mut self, held: impl Fn((u64, u64)) -> bool, park: bool) {
		for (key, mut hosted) in self.carlys.extract_if(|_, hosted| held(hosted.holder)) {
			if !park {
				retire(vec![hosted]);
				continue;
			}
			hosted.worker.set_lease(false);
			// Only what was dropped while parked loses a resume: start the
			// parked backlog from what the live one kept.
			let mut backlog = park::Backlog::new(CARLY_BACKLOG);
			for (seq, bytes) in hosted.backlog.after(0) {
				backlog.push(*seq, bytes.clone());
			}
			hosted.backlog = park::Backlog::new(0);
			if let Some(old) = self.parked_carlys.park(key, hosted, backlog) {
				retire(vec![old]);
			}
		}
	}

	/// Retires hosted Carlys parked past [`CARLY_PARK`]: dropping a worker
	/// reaps her omp.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn sweep_carlys(&mut self) {
		if !self.parked_carlys.is_empty() {
			retire(self.parked_carlys.sweep(Instant::now()));
		}
	}

	/// Refuses omp requests: this build cannot run omp.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	fn omp_request(&mut self, from: u64, id: u64, json: &str) {
		use super::omp::{OmpFailure, OmpReply, OmpRequest};

		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let why = String::from("This machine can't run omp");
		match serde_json::from_str::<OmpRequest>(json) {
			Ok(OmpRequest::Post { ticket, .. }) => {
				send_omp(&client.tx, id, &OmpReply::Posted {
					ticket,
					result: Err(OmpFailure::Refused(why)),
				});
			},
			Ok(OmpRequest::Agent(stencil_carly::remote::Request::Open(_))) => {
				let failed = stencil_carly::remote::Reply::Failed(why);
				send_omp(&client.tx, id, &OmpReply::Agent(failed));
			},
			_ => {},
		}
	}

	/// Hands client `from`'s screen sharing session `id` a request:
	/// [`screen::Request::Open`] starts the session where this machine can
	/// host one (at most [`MAX_SCREENS`] per client: more are refused with
	/// [`screen::Event::Failed`]), [`screen::Request::Close`] ends it, and
	/// anything else for a session that is not open is dropped. The session
	/// shares the graphical session a window on this machine named
	/// ([`Daemon::screen_ask`]), else the daemon's own.
	fn screen_request(&mut self, from: u64, id: u64, request: screen::Request) {
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		let request = Self::screen_ask(client.kind, request);
		if matches!(request, screen::Request::Close) {
			retire(client.screens.remove(&id).into_iter().collect());
			return;
		}
		if !client.screens.contains_key(&id) {
			if !matches!(request, screen::Request::Open(_)) {
				return;
			}
			let started = if client.screens.len() >= MAX_SCREENS {
				Err(Failure::new(FailureKind::Other, "Too many screens open"))
			} else if stencil_screen::SUPPORTED {
				// The session's threads only nudge the loop, which forwards
				// what they queued ([`Daemon::screen_events`]).
				let notes = Arc::clone(&self.notes);
				let wake = stencil_thread::Wake::new(move || {
					let _ = notes.send(Note::Screen { client: from, id });
				});
				Screen::start(wake).map_err(|e| Failure::new(FailureKind::Other, e.to_string()))
			} else {
				Err(Failure::new(FailureKind::Unsupported, "This machine cannot share its screen"))
			};
			match started {
				Ok(session) => {
					tracing::debug!(client = from, "daemon screen session opened");
					client.screens.insert(id, session);
				},
				Err(failure) => {
					let event = screen::Event::Failed(failure);
					queue(&client.tx, &Reply::Screen { id, event });
					return;
				},
			}
		}
		if let Some(session) = client.screens.get(&id) {
			session.send(request);
		}
	}

	/// `request` as a client of `kind` may ask it. A client on this machine
	/// names the graphical session to share ([`screen::Open::session`]: the
	/// daemon's own environment has none when it started before the
	/// compositor); one on another machine ([`ClientKind::Remote`]) is in no
	/// session here, so what it names is dropped.
	fn screen_ask(kind: ClientKind, request: screen::Request) -> screen::Request {
		match request {
			screen::Request::Open(open) if kind == ClientKind::Remote => {
				screen::Request::Open(screen::Open { session: None, ..open })
			},
			request => request,
		}
	}

	/// Sends client `client` what its screen sharing session `id` queued.
	fn screen_events(&self, client: u64, id: u64) {
		let Some(c) = self.clients.get(&client) else {
			return;
		};
		let Some(session) = c.screens.get(&id) else {
			return;
		};
		while let Some(event) = session.try_recv() {
			queue(&c.tx, &Reply::Screen { id, event });
		}
	}

	/// Lists `path` for window `from` on a thread of its own, the batches
	/// going straight to the window's writer.
	fn list(&mut self, from: u64, id: u64, path: &str, depth: Depth, dirs_only: bool) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		// Listings that finished drop their thread's flag.
		self.listings.retain(|_, stop| Arc::strong_count(stop) > 1);
		let stop = Arc::new(AtomicBool::new(false));
		self.listings.insert((from, id), Arc::clone(&stop));
		let tx = client.tx.clone();
		let root = expand_home(path);
		if let Err(error) =
			stencil_thread::Builder::new("tern-daemon-list", stencil_thread::Qos::User)
				.spawn(move || list(id, &root, depth, dirs_only, &stop, &tx))
		{
			tracing::error!(id, error = %error, "cannot start daemon directory listing");
		}
	}

	/// What the screens tell programs in the surface `hello`: what the
	/// windows asked ([`Self::surfaces`]), without the agents tray while a
	/// window too old to draw it is attached ([`Self::tray_blind`]).
	fn screen_env(&self) -> SurfaceEnv {
		SurfaceEnv { no_tray: self.surfaces.no_tray || self.tray_blind(), ..self.surfaces }
	}

	/// Whether a window below [`wire::AGENTS_TRAY_LEVEL`] is attached (a
	/// phone not yet updated, say): it would draw omp's tray as a plain
	/// column of every card, finished ones included, over the transcript.
	fn tray_blind(&self) -> bool {
		self
			.clients
			.values()
			.any(|c| c.ready && c.kind.is_window() && c.version < wire::AGENTS_TRAY_LEVEL)
	}

	/// Gives every pane's screen [`Self::screen_env`], and tells the
	/// programs listening on one whose `tray` came or went (a `features`
	/// event, as a window tells an older daemon's, [`wire::FEATURES_LEVEL`]).
	fn apply_screen_env(&mut self) {
		let env = self.screen_env();
		for p in self.panes.values_mut() {
			let was = p.term.screen().surface_env();
			if was == env {
				continue;
			}
			p.term.screen_mut().set_surface_env(env);
			if was.no_tray != env.no_tray {
				p.term.respond(|s| {
					let features = s.surface_features();
					s.surface_event(&serde_json::json!({"ev": "features", "features": features}));
				});
			}
		}
	}

	/// Welcomes client `id`: its id block and the structure of its window
	/// key `window` (a launch's first window may take a kept one,
	/// [`Daemon::kept_for_first`]; `fresh`: it asked afresh), then for a
	/// window every screen and every scrollback of that key's panes, or for
	/// one that pulls them ([`Client::pulls`]) the panes it may sync.
	fn hello(
		&mut self,
		id: u64,
		version: u32,
		identity: Option<Identity>,
		kind: ClientKind,
		window: String,
		fresh: bool,
	) {
		// Only the network service says who connects; a local connection
		// cannot pass for a remote one.
		let kind = match (identity.is_some(), kind) {
			(true, _) => ClientKind::Remote,
			(false, ClientKind::Remote) => ClientKind::Window,
			(false, kind) => kind,
		};
		if kind == ClientKind::Tray {
			self.replace_tray(id);
		} else {
			self.joined = true;
		}
		let first = self.opens_kept(id, &window, fresh);
		let window = self.kept_for_first(&window, fresh, kind).unwrap_or(window);
		let layout = self.welcome_layout(&window, first, kind);
		let catalog = self.catalog_json();
		// What the plugins' host halves show in the widget bar, for a window.
		let widgets =
			(kind.is_window() && !self.host_widgets().is_empty()).then(|| self.widgets_reply());
		// Mirrors of tmux panes and tmux views go only to windows that know
		// them (and no script).
		let tmux = watch::takes_tmux(version);
		let tmux_views = if tmux {
			self.tmux_views_of(&window)
		} else {
			Vec::new()
		};
		let clock = self.clock();
		let known = self.revision_of(&window);
		let Some(client) = self.clients.get_mut(&id) else {
			return;
		};
		client.kind = kind;
		client.known = known;
		if let Some(identity) = identity {
			client.identity = identity;
		}
		// Served all the same: unknown messages and fields are skipped on
		// both sides.
		if version != wire::VERSION {
			tracing::info!(id, version, daemon = wire::VERSION, "client protocol level differs");
		}
		client.ready = true;
		client.version = version;
		tracing::info!(id, kind = ?kind, "daemon client attached");
		client.window = window;
		// Shown again, its sessions are no launch's to take.
		if client.kind.is_window() {
			self.dropped.remove(&client.window);
		}
		// A JSON script asks for no files or canvases.
		if !client.json {
			// Scripts only look; windows edit as the daemon's user could.
			let access = if client.kind.is_window() {
				Access::Edit
			} else {
				Access::View
			};
			if let Some(hub) = &self.files {
				hub.join(id, access, Sink::Frames(client.tx.clone()));
			}
			if let Some(hub) = &self.canvases {
				hub.join(id, access, canvas::hub::Sink::Frames(client.tx.clone()));
			}
		}
		client.since = SystemTime::now()
			.duration_since(SystemTime::UNIX_EPOCH)
			.map_or_default(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
		let ids = self.next_block;
		self.next_block += ID_BLOCK;
		client.next_id = ids;
		// A script gets no screens: it asks for what it needs. A window that
		// pulls them asks for each in turn ([`Daemon::sync`]).
		let screens = client.kind.is_window();
		let pulls = client.pulls();
		// Ages go out as they are now, not as of a quiet program's last
		// output, so its timers go on where they are.
		if screens && !pulls {
			for p in self
				.panes
				.values_mut()
				.filter(|p| p.window == client.window)
			{
				p.term.set_surface_clock(clock);
			}
		}
		let shown: Vec<(u64, &Pane)> = self
			.panes
			.iter()
			.filter(|(_, p)| screens && p.window == client.window && (tmux || p.shadow.is_none()))
			.map(|(&pane, p)| (pane, p))
			.collect();
		let count = if pulls {
			0
		} else {
			u32::try_from(shown.len()).unwrap_or(u32::MAX)
		};
		if !client.send(&Reply::Welcome {
			ids,
			layout,
			panes: count,
			identity: client.identity.clone(),
			conn: id,
			build: crate::commit().map(str::to_owned),
			version: wire::VERSION,
			plugins: catalog,
			window: Some(client.window.clone()),
			room: crate::limits::this_room(),
		}) {
			return;
		}
		if pulls {
			let panes = shown.iter().map(|&(pane, _)| pane).collect();
			if !client.send(&Reply::Panes { epoch: self.epoch, panes }) {
				return;
			}
		} else if screens {
			// An older network window waits for every screen before it
			// connects: a large one goes bare first, whole after the rest.
			let bare_first = kind == ClientKind::Remote && version < wire::LATE_SNAPSHOTS;
			let snapshot = |pane, p: &Pane, bytes: Vec<u8>| Reply::Snapshot {
				pane,
				cols: p.term.screen().cols(),
				rows: p.term.screen().rows(),
				exited: p.exited,
				keep_open: p.keep_open,
				screen: Bytes::from(bytes),
			};
			let mut whole = Vec::new();
			for &(pane, p) in &shown {
				let screen = p.term.screen();
				let saved = screen.save();
				let bytes = if bare_first && saved.len() > BARE_OVER {
					// Remember the pane, not a full screen per pane outside
					// the connection's budget.
					whole.push((pane, p));
					screen.save_bare()
				} else {
					saved
				};
				if !client.send(&snapshot(pane, p, bytes)) {
					return;
				}
			}
			for (pane, p) in whole {
				if !client.send(&snapshot(pane, p, p.term.screen().save())) {
					return;
				}
			}
			for &(pane, p) in &shown {
				let screen = p.term.screen();
				if !client.send(&Reply::History {
					pane,
					cols: screen.cols(),
					bytes: Bytes::from(screen.save_history()),
					top: 0,
					more: false,
					generation: 0,
				}) {
					return;
				}
			}
			// After every history: the handshake reads only the snapshots.
			for &(pane, p) in &shown {
				if !client.send(&Reply::PasswordInput { pane, on: p.password_input() }) {
					return;
				}
			}
			// After the mirrors' snapshots: what the key's tmux clients show.
			for view in tmux_views {
				if !client.send(&view) {
					return;
				}
			}
		}
		// After the handshake's snapshots: what the plugins' host halves show
		// in the widget bar.
		if let Some(widgets) = widgets
			&& !client.send(&widgets)
		{
			return;
		}
		let shown: Vec<u64> = shown.into_iter().map(|(pane, _)| pane).collect();
		// No list names the tray: a build from before it would not read
		// its kind.
		if kind != ClientKind::Tray {
			let joined = client.info(id);
			self.emit(&Event::ClientConnected(joined));
		}
		// The key's other windows learn what this one just did.
		for pane in shown {
			self.check_password(pane);
		}
		self.joined_while_stopping(id, kind);
	}

	/// Starts client `from`'s new pane in its window key; that key's other
	/// windows get its blank screen so its output has somewhere to go.
	///
	/// A pane of that id still running (its program, block or tmux mirror)
	/// stays as it is, and the client hears [`Reply::Failed`]: new panes
	/// take ids from their window's own block, so only a window that took a
	/// running pane for an unstarted one asks this, and replacing the pane
	/// would hang its program up. One whose program exited starts again
	/// under its id, as does one [`Request::Kill`] removed.
	fn spawn(&mut self, from: u64, spawn: &Spawn) {
		if self
			.panes
			.get(&spawn.pane)
			.is_some_and(|p| p.exited.is_none())
		{
			tracing::warn!(client = from, id = spawn.pane, "spawn of a running pane refused");
			if let Some(client) = self.clients.get(&from) {
				let error = String::from("it is running already");
				queue(&client.tx, &Reply::Failed { pane: spawn.pane, error });
			}
			return;
		}
		let identity = self
			.clients
			.get(&from)
			.map_or_else(|| self.local.clone(), |c| c.identity.clone());
		let window = self.window_of(from);
		match self.start(spawn, identity, window) {
			Ok(()) => self.started(spawn.pane, from, Some(from)),
			Err(error) => {
				tracing::error!(id = spawn.pane, error = %error, "cannot spawn pane process");
				if let Some(client) = self.clients.get(&from) {
					let failed = Reply::Failed { pane: spawn.pane, error };
					queue(&client.tx, &failed);
				}
			},
		}
	}

	/// Tells pane `pane`'s windows (but `skip`, which has it already) about
	/// it, just started for client `by`: its blank screen, so its output
	/// has somewhere to go, and subscribers that it started.
	fn started(&mut self, pane: u64, by: u64, skip: Option<u64>) {
		self.dirty = true;
		if !self.panes.contains_key(&pane) {
			return;
		}
		self.announce(pane, skip, |_| true);
		self.emit(&Event::PaneSpawned { pane, by });
	}

	/// Tells pane `pane`'s windows whose protocol level `level` admits
	/// about it, just started: its blank screen, and to windows that pull
	/// their screens, that it is in sync ([`Reply::Synced`]), so its output
	/// reaches them from the first on. `skip` has it already: one that pulls
	/// is in sync with the blank mirror it made.
	fn announce(&mut self, pane: u64, skip: Option<u64>, level: impl Fn(u32) -> bool) {
		let Some(p) = self.panes.get(&pane) else {
			return;
		};
		let window = p.window.clone();
		for client in self.clients.values_mut() {
			if client.ready && client.pulls() && client.window == window && level(client.version) {
				client.synced.insert(pane);
				client.reset_pane_flow(pane);
			}
		}
		let screen = p.term.screen();
		let blank = Reply::Snapshot {
			pane,
			cols: screen.cols(),
			rows: screen.rows(),
			exited: None,
			keep_open: p.keep_open,
			screen: Bytes::from(screen.save()),
		};
		let synced = Reply::Synced {
			pane,
			seq: p.seq,
			lines: scrollback_end(screen),
			replayed: false,
			gone: false,
			generation: screen.history_generation(),
		};
		self.broadcast_at(&blank, skip, &window, &level);
		self.broadcast_at(&synced, skip, &window, |version| {
			version >= wire::PULL_LEVEL && level(version)
		});
	}

	/// Brings pane `pane`'s mirror in client `from` into sync
	/// ([`Request::Sync`]): replays the frames it missed since output `have`
	/// of run `epoch` when that is this run, the pane's log holds them all
	/// and they cost less than its screen, else sends the screen as a
	/// window's welcome did (but its scrollback, which goes by the page);
	/// then [`Reply::Synced`]. From then on the pane's replies reach it, the
	/// first right after these. A pane it may not show is gone.
	///
	/// A replay leaves the mirror's scrollback paging where it was, so none
	/// spans a renumbering of the pane's scrollback ([`Replay::since`]); a
	/// snapshot starts the paging over in the pane's numbering now (the
	/// `Synced`'s `generation`).
	fn sync(&mut self, from: u64, pane: u64, epoch: u64, have: Option<u64>) {
		self.sync_pane(from, pane, epoch, have, false);
	}

	/// Sends one complete replay or checkpoint to a mirror.
	fn sync_pane(&mut self, from: u64, pane: u64, epoch: u64, have: Option<u64>, resuming: bool) {
		let clock = self.clock();
		let current = self.epoch;
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let tmux = watch::takes_tmux(client.version);
		let shows = self
			.panes
			.get(&pane)
			.is_some_and(|p| p.window == client.window && (tmux || p.shadow.is_none()));
		if !shows {
			let gone =
				Reply::Synced { pane, seq: 0, lines: 0, replayed: false, gone: true, generation: 0 };
			self.send(from, &gone);
			return;
		}
		let view = self.tmux_view_of(pane).filter(|_| tmux);
		let Some(p) = self.panes.get_mut(&pane) else {
			return;
		};
		// A fresh inbox cannot replace one still holding paid-for frames.
		if client.metered()
			&& client
				.pane_flow
				.get(&pane)
				.is_some_and(|flow| flow.in_flight != 0)
		{
			if let Some(client) = self.clients.get_mut(&from) {
				client.pane_flow.entry(pane).or_default().paused_at = Some(u64::MAX);
			}
			return;
		}
		let have = have.filter(|_| !client.json && epoch == current);
		p.term.set_surface_clock(clock);
		let numbering = p.term.screen().history_generation();
		p.sent.numbered(p.seq, numbering);
		let live_checkpoint = client.version >= wire::CREDIT_LEVEL;
		let save_screen = |screen: &stencil_term::Screen| {
			if live_checkpoint {
				screen.save_live()
			} else {
				screen.save()
			}
		};
		let mut saved = None;
		let replay = p
			.sent
			.since_for(current, p.seq, epoch, have)
			.filter(|frames| {
				let size: usize = frames.clone().map(SharedFrame::len).sum();
				size <= CHEAP_REPLAY || {
					if live_checkpoint && !p.term.screen().can_save_live() {
						return true;
					}
					let screen = save_screen(p.term.screen());
					let cheaper = size < screen.len();
					saved = Some(screen);
					cheaper
				}
			});
		let mut frames = Vec::new();
		let replayed = replay.is_some();
		let screen = p.term.screen();
		let (lines, generation) = if let Some(replay) = replay {
			frames.extend(replay.cloned());
			(0, 0)
		} else {
			if live_checkpoint && !screen.can_save_live() {
				if let Some(client) = self.clients.get_mut(&from) {
					client.pane_flow.entry(pane).or_default().paused_at = Some(u64::MAX);
				}
				return;
			}
			let mut screen_bytes = Bytes::from(saved.unwrap_or_else(|| save_screen(screen)));
			if client.metered() && screen_bytes.len() > wire::MAX_FRAME / 2 {
				if screen_bytes.len() > wire::MAX_CHECKPOINT {
					tracing::warn!(from, pane, "terminal checkpoint exceeds its size limit");
					return;
				}
				const PART: usize = 32 << 20;
				for start in (0..screen_bytes.len()).step_by(PART) {
					let bytes = screen_bytes.slice(start..(start + PART).min(screen_bytes.len()));
					let Some(frame) =
						shared_frame(&Reply::CheckpointPart { pane, bytes }, wire::MAX_FRAME)
					else {
						return;
					};
					frames.push(frame);
				}
				screen_bytes = Bytes::new();
			}
			let snapshot = Reply::Snapshot {
				pane,
				cols: screen.cols(),
				rows: screen.rows(),
				exited: p.exited,
				keep_open: p.keep_open,
				screen: screen_bytes,
			};
			let Some(frame) = shared_frame(&snapshot, wire::MAX_FRAME + size_of::<u32>()) else {
				tracing::warn!(from, pane, "terminal checkpoint exceeds the daemon frame limit");
				return;
			};
			frames.push(frame);
			let password = Reply::PasswordInput { pane, on: p.password_input() };
			frames.extend(framed(&password).map(SharedFrame::from));
			frames.extend(view.as_ref().and_then(framed).map(SharedFrame::from));
			(scrollback_end(screen), numbering)
		};
		let synced = Reply::Synced { pane, seq: p.seq, lines, replayed, gone: false, generation };
		let Some(done) = framed(&synced) else {
			return;
		};
		frames.push(done.into());
		let mut charge = 0;
		let sent = if client.metered() {
			charge = frames.iter().map(pane_charge).sum();
			client.has_pane_credit(pane, charge)
				&& pane_receipt(pane, charge).is_some_and(|receipt| {
					frames.push(receipt);
					client
						.tx
						.try_send_pane_batch(&frames, PANE_OUTBOX_HEADROOM)
						.is_ok()
				})
		} else {
			frames
				.into_iter()
				.all(|frame| client.tx.send_frame(frame).is_ok())
		};
		if sent && let Some(client) = self.clients.get_mut(&from) {
			client.synced.insert(pane);
			if let Some(flow) = client.pane_flow.get_mut(&pane) {
				flow.paused_at = None;
				flow.prefix_sent = false;
			}
			client.charge_pane(pane, charge);
			tracing::debug!(id = from, pane, replayed, "pane synced");
		} else if !resuming
			&& let Some(client) = self.clients.get_mut(&from)
			&& client.metered()
		{
			client.pane_flow.entry(pane).or_default().paused_at = Some(have.unwrap_or(u64::MAX));
		}
	}

	/// Handles [`Request::PaneCredit`] from client `from`: returns parsed-byte
	/// credit for `pane` and resumes paused panes that now have room.
	fn pane_credit(&mut self, from: u64, pane: u64, bytes: u64) {
		let Some(client) = self.clients.get_mut(&from) else {
			return;
		};
		client.credit_pane(pane, bytes);
		self.resume_paused_for(from);
	}

	/// Resumes paused panes across every metered viewer whose credit and
	/// outbox headroom have recovered.
	fn resume_paused_panes(&mut self) {
		let clients: Vec<u64> = self
			.clients
			.iter()
			.filter(|(_, c)| c.pane_flow.values().any(|f| f.paused_at.is_some()))
			.map(|(&id, _)| id)
			.collect();
		for id in clients {
			self.resume_paused_for(id);
		}
	}

	/// Resumes paused panes of client `from` (shown panes first) once credit
	/// and outbox headroom allow.
	fn resume_paused_for(&mut self, from: u64) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		if !client.metered() {
			return;
		}
		let mut paused: Vec<(bool, u64, u64)> = client
			.pane_flow
			.iter()
			.filter_map(|(&pane, flow)| {
				let seq = flow.paused_at?;
				let shown = client.shown.contains(&pane);
				Some((!shown, pane, seq))
			})
			.collect();
		if paused.is_empty() {
			return;
		}
		paused.sort_unstable();
		let epoch = self.epoch;
		for (_, pane, have) in paused {
			let Some(client) = self.clients.get(&from) else {
				return;
			};
			if !client.can_resume_pane(pane) {
				continue;
			}
			if !self.panes.contains_key(&pane) {
				if let Some(client) = self.clients.get_mut(&from) {
					client.forget_pane_flow(pane);
				}
				continue;
			}
			self.sync_pane(from, pane, epoch, (have != u64::MAX).then_some(have), true);
		}
	}

	/// Answers client `from`'s [`Request::HistoryPage`]: pane `pane`'s
	/// scrollback lines before absolute line `before`, the newest that fit
	/// in `max` bytes; none (empty bytes) for a pane it may not show. When
	/// the pane's scrollback was renumbered under those lines since
	/// numbering `generation`, which `before` counts in (a resize rewrapped
	/// them, output folded), `before` names other lines now: the mirror is
	/// brought into sync afresh instead (a snapshot, then [`Reply::Synced`]
	/// with where paging starts now).
	fn history_page(&mut self, from: u64, pane: u64, before: u64, max: u32, generation: u64) {
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		let stale = self.panes.get(&pane).is_some_and(|p| {
			p.window == client.window && !p.term.screen().history_numbered_below(generation, before)
		});
		if stale {
			tracing::debug!(id = from, pane, before, "scrollback renumbered; pane synced afresh");
			self.sync(from, pane, self.epoch, None);
			return;
		}
		let page = self
			.panes
			.get(&pane)
			.filter(|p| p.window == client.window)
			.map(|p| p.term.screen())
			.map(|screen| {
				let max = usize::try_from(max).unwrap_or(usize::MAX);
				let (bytes, top, more) = screen.save_history_page(before, max);
				(screen.cols(), Bytes::from(bytes), top, more, screen.history_generation())
			});
		let (cols, bytes, top, more, generation) =
			page.unwrap_or((0, Bytes::new(), before, false, generation));
		self.send(from, &Reply::History { pane, cols, bytes, top, more, generation });
	}

	/// Adopts structure `json` client `by` made for window key `window`:
	/// relays it to the key's windows (but `by`, when it is one of them and
	/// has it already), gives them the panes it names and keeps it for the
	/// key's next window. Panes it takes from another key (a window of
	/// this process handed one to another, `session::Handoff`) are listed
	/// again to both keys' windows ([`Daemon::relist`]). Returns the key's
	/// revision now ([`Daemon::revision_of`]).
	fn relay_layout(&mut self, by: u64, window: String, json: String) -> u64 {
		let named = pane_ids(&json);
		// Another window whose blocks are all closed is forgotten
		// (no launch reopens it); the first window's stays, as does one
		// showing a remote host's session: its sessions are there, and it
		// reopens to show them again.
		let kept = !named.is_empty() || window.is_empty() || shows_remote(&json);
		let revision = if kept {
			self.revise(&window)
		} else {
			self.revisions.remove(&window);
			0
		};
		self.broadcast(&Reply::Layout { json: json.clone(), revision }, Some(by), &window);
		let (mut moved, mut keys) = (Vec::new(), Vec::new());
		for &id in &named {
			if let Some(p) = self.panes.get_mut(&id)
				&& p.window != window
			{
				let left = std::mem::replace(&mut p.window, window.clone());
				tracing::debug!(id, from = %left, to = %window, "pane changed window keys");
				moved.push(id);
				if !keys.contains(&left) {
					keys.push(left);
				}
			}
		}
		if !moved.is_empty() {
			keys.push(window.clone());
			self.relist(&moved, &keys);
		}
		if kept {
			self.layouts.insert(window, json);
		} else {
			self.layouts.remove(&window);
		}
		self.relaid = true;
		self.tell_notes();
		self.emit(&Event::LayoutChanged { by });
		revision
	}

	/// Adopts structure `json` client `by` (a script or a window) edited
	/// from window key `window`'s at revision `base`, as
	/// [`Daemon::relay_layout`] does, only while that is still the key's
	/// ([`Request::SwapLayout`]), or the one `by` is known to hold since
	/// ([`Client::known`]): else another client's came in meanwhile, which
	/// `by` is to edit again (a script) or has coming to it and makes its
	/// edit again over (a window). Answers whether it went in and the key's
	/// revision now.
	fn swap_layout(&mut self, by: u64, id: u64, base: u64, json: String) {
		let Some(known) = self.clients.get(&by).map(|c| c.known) else {
			return;
		};
		let window = self.window_of(by);
		let now = self.revision_of(&window);
		let base = base.max(known);
		let swapped = base == now;
		let revision = if swapped {
			let revision = self.relay_layout(by, window, json);
			if let Some(client) = self.clients.get_mut(&by) {
				client.known = revision;
			}
			revision
		} else {
			tracing::debug!(client = by, window = %window, base, now, "stale structure edit refused");
			now
		};
		self.send(by, &Reply::LayoutSwapped { id, swapped, revision });
	}

	/// The revision of window key `window`'s structure (0: none kept).
	fn revision_of(&self, window: &str) -> u64 {
		self.revisions.get(window).copied().unwrap_or(0)
	}

	/// Gives window key `window`'s structure, which changed, a revision of
	/// its own, and returns it.
	fn revise(&mut self, window: &str) -> u64 {
		self.revision += 1;
		let revision = self.revision;
		match self.revisions.get_mut(window) {
			Some(kept) => *kept = revision,
			None => {
				self.revisions.insert(window.to_owned(), revision);
			},
		}
		revision
	}

	/// Gives every structure a revision of its own after they all came
	/// back at once (restored, taken over).
	fn revise_all(&mut self) {
		let mut revision = self.revision;
		self.revisions = self
			.layouts
			.keys()
			.map(|key| {
				revision += 1;
				(key.clone(), revision)
			})
			.collect();
		self.revision = revision;
	}

	/// Lists again to each window of keys `keys` that pulls its screens the
	/// panes it may sync, as its welcome did ([`Reply::Panes`]): panes
	/// `moved` changed keys, so the windows they came to sync them
	/// ([`Request::Sync`]) and those they left stop counting them as their
	/// own (they hear them no more: their replies go to their key's
	/// windows alone). None of these windows hears a moved pane until it
	/// syncs it again: output counted on a mirror without its screen would
	/// have a later sync skip that screen.
	fn relist(&mut self, moved: &[u64], keys: &[String]) {
		for client in self.clients.values_mut() {
			if !client.ready || !client.pulls() || !keys.contains(&client.window) {
				continue;
			}
			client.synced.retain(|pane| !moved.contains(pane));
			for &pane in moved {
				client.forget_pane_flow(pane);
			}
			let tmux = watch::takes_tmux(client.version);
			let panes = self
				.panes
				.iter()
				.filter(|(_, p)| p.window == client.window && (tmux || p.shadow.is_none()))
				.map(|(&pane, _)| pane)
				.collect();
			client.send(&Reply::Panes { epoch: self.epoch, panes });
		}
	}

	/// Starts `spawn`'s program as pane `spawn.pane` of window key
	/// `window`, on behalf of `identity`: its plugin block when it names
	/// one, else its program (no program means this machine's shell) as the
	/// plugins' `spawn` filters leave it. This machine's host preferences
	/// apply ([`crate::settings::side`]): its shell, its start folder and
	/// whether typed agent CLIs open as chats.
	///
	/// # Errors
	/// When the block type is unknown here, or the pseudoterminal or the
	/// program cannot start.
	fn start(&mut self, spawn: &Spawn, identity: Identity, window: String) -> Result<(), String> {
		let _span = tracing::debug_span!("pane_spawn", id = spawn.pane).entered();
		if let Some(launch) = &spawn.plugin {
			return self.start_block(spawn, launch, identity, window);
		}
		let settings = Settings::load();
		let (mut program, mut args) = if spawn.program.is_empty() {
			login_shell(&settings, &spawn.args)
		} else {
			(spawn.program.clone(), spawn.args.clone())
		};
		let sandbox = crate::limits::confine(spawn.limits.as_ref(), &self.socket.to_string_lossy())?;
		// A window cannot know a remote home: a bare `~` (a window's
		// "nothing to inherit" on another machine) is this machine's start
		// folder, `~/…` expands here, and a directory that is gone starts
		// the program at home.
		let asked = if spawn.cwd == "~" {
			settings.start_folder_dir()
		} else {
			expand_home(&spawn.cwd)
		};
		let mut cwd = Some(asked)
			.filter(|dir| dir.is_dir())
			.unwrap_or_else(crate::session::home_dir);
		let mut env = vec![
			(String::from(IDENTITY_ENV), identity.to_env()),
			(String::from(PANE_ENV), spawn.pane.to_string()),
			(String::from(PANE_SOCKET_ENV), self.socket.to_string_lossy().into_owned()),
			// Scripts run in the pane edit its window's structure.
			(String::from(WINDOW_KEY_ENV), window.clone()),
			// `tern open` here goes to this daemon, never to a window the
			// daemon's own environment came from.
			(String::from(super::open::WINDOW_SOCKET_ENV), String::new()),
			// Images the program leaves in this machine's blob cache reach
			// the windows as `Reply::Blob`s.
			profile::blob_dir_var(),
		];
		env.extend(crate::settings::pane_vars(self.surfaces.lenses, self.surfaces.complete));
		// A host preference: this machine's own switch.
		env.push(crate::settings::acp_var(&settings.agents));
		// A native prompt's shell reports the variables the engine's segments
		// read and follows its control file.
		if spawn.prompt.is_some() {
			let shown = self.shown_prompt().clone();
			env.extend(self.prompts.prepare(spawn.pane, &shown));
		}
		self.filter_spawn(&mut program, &mut args, &mut cwd, &mut env);
		// The pane keeps `args` as written: a restore reads them back.
		let run = state::own_acp(&program, &args);
		let argv: Vec<&str> = run
			.as_ref()
			.unwrap_or(&args)
			.iter()
			.map(String::as_str)
			.collect();
		let base_env = stencil_login::env::pane(&program, &argv);
		// Opened from another machine, `pbcopy` copies to that machine's
		// clipboard.
		#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
		super::copy::remote_pbcopy(&mut env, base_env.as_deref(), &identity);
		// Tern's omp, once installed, is the `omp` every pane runs.
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		crate::managed::pane_path(&mut env, base_env.as_deref());
		let launcher: Vec<&str> = sandbox.iter().map(String::as_str).collect();
		let options = SpawnOptions {
			program:           &program,
			args:              &argv,
			launcher:          &launcher,
			cwd:               &cwd,
			cols:              spawn.cols,
			rows:              spawn.rows,
			config:            profile::daemon_config(
				spawn.theme.as_deref().copied().unwrap_or(self.theme),
				self.scrollback,
				self.lenses_for(spawn.pane),
			),
			shell_integration: spawn
				.prompt
				.map_or(ShellIntegration::Enabled, ShellIntegration::NativePrompt),
			base_env:          base_env.as_deref(),
			env:               &env,
		};
		let (notes, pane) = (self.notes.clone(), spawn.pane);
		let spawned = Terminal::spawn_with(
			options,
			stencil_thread::Wake::new(move || {
				let _ = notes.send(Note::Pane(pane));
			}),
		);
		let mut term = match spawned {
			Ok(term) => term,
			Err(error) => {
				self.prompts.close(pane);
				return Err(error.to_string());
			},
		};
		tracing::debug!(
			id = spawn.pane,
			program = %program,
			pid = term.child_pid(),
			"pane process spawned"
		);
		term.screen_mut().set_surface_env(self.screen_env());
		self.panes.insert(spawn.pane, Pane {
			term,
			open: true,
			exited: None,
			identity,
			cwd,
			program,
			pixels: (0, 0),
			args,
			keep_open: spawn.keep_open,
			prompt: spawn.prompt,
			wrote_at: Instant::now(),
			window,
			handles: HandleTracker::new(),
			typed: None,
			plugin: None,
			inbox: None,
			running: None,
			cut_off: None,
			moved_to: None,
			tmux: FollowedTmux::default(),
			password: None,
			shadow: None,
			limits: spawn.limits,
			seq: 0,
			sent: Replay::default(),
			attention: Attention::new(),
			state_dirty: true,
			persisted: false,
		});
		self.prompt_open(spawn.pane);
		self.sync_panes();
		Ok(())
	}
}

/// A request's kind, never its input or other payload.
const fn request_kind(request: &Request) -> &'static str {
	match request {
		Request::Hello { .. } => "hello",
		Request::Spawn(_) => "spawn",
		Request::Input { .. } => "input",
		Request::Resize { .. } => "resize",
		Request::Kill { .. } => "kill",
		Request::Clear { .. } => "clear",
		Request::Layout(_) => "layout",
		Request::SwapLayout { .. } => "swap_layout",
		Request::Theme(_) => "theme",
		Request::Focus => "focus",
		Request::CloseWindow => "close_window",
		Request::ListDir { .. } => "list_dir",
		Request::CancelList { .. } => "cancel_list",
		Request::Whoami { .. } => "whoami",
		Request::Surfaces { .. } => "surfaces",
		Request::Scrollback { .. } => "scrollback",
		Request::Lenses { .. } => "lenses",
		Request::NativePrompt(_) => "native_prompt",
		Request::HostSettings { .. } => "host_settings",
		Request::SharedHosts => "shared_hosts",
		Request::WidgetAction { .. } => "widget_action",
		Request::SetKeepOpen { .. } => "set_keep_open",
		Request::Inspect { .. } => "inspect",
		Request::Process { .. } => "process",
		Request::Put { .. } => "put",
		Request::Capture { .. } => "capture",
		Request::PaneSave { .. } => "pane_save",
		Request::PaneCredit { .. } => "pane_credit",
		Request::Key { .. } => "key",
		Request::Mouse { .. } => "mouse",
		Request::Paste { .. } => "paste",
		Request::Subscribe { .. } => "subscribe",
		Request::Wait { .. } => "wait",
		Request::Fs { .. } => "fs",
		Request::Git { .. } => "git",
		Request::Procs { .. } => "procs",
		Request::Profile { .. } => "profile",
		Request::Omp { .. } => "omp",
		Request::Notebook { .. } => "notebook",
		Request::Sqlite { .. } => "sqlite",
		Request::PromptConfig(_) => "prompt_config",
		Request::PromptPreview(_) => "prompt_preview",
		Request::Screen { .. } => "screen",
		Request::File(_) => "file",
		Request::Canvas(_) => "canvas",
		Request::Browser { .. } => "browser",
		Request::BrowserAnswer { .. } => "browser_answer",
		Request::Browsers => "browsers",
		Request::Stop => "stop",
		Request::Upgrade { .. } => "upgrade",
		Request::PluginReload { .. } => "plugin_reload",
		Request::BlockEvent { .. } => "block_event",
		Request::Open { .. } => "open",
		Request::OpenAnswer { .. } => "open_answer",
		Request::Opens => "opens",
		Request::Control { .. } => "control",
		Request::ControlAnswer { .. } => "control_answer",
		Request::Controls => "controls",
		Request::Restart { .. } => "restart",
		Request::Relaunches => "relaunches",
		Request::Blobs { .. } => "blobs",
		Request::Sync { .. } => "sync",
		Request::HistoryPage { .. } => "history_page",
		Request::Shown { .. } => "shown",
		Request::Attention { .. } => "attention",
		Request::Shutdown { .. } => "shutdown",
		Request::Show { .. } => "show",
		Request::PushGrant { .. } => "push_grant",
		Request::PushRevoke { .. } => "push_revoke",
		Request::Presence { .. } => "presence",
		Request::TmuxWindow { .. } => "tmux_window",
		Request::TmuxPane { .. } => "tmux_pane",
	}
}

/// The forms of a pane's output the windows of window key `window` among
/// `clients` take (those [`Daemon::broadcast_at`] reaches): raw below
/// [`wire::BLOB_LEVEL`], blobless below [`wire::IMAGE_LEVEL`], imageless
/// from there; none without windows. Windows below protocol level `floor`
/// get none.
fn output_tee(clients: &HashMap<u64, Client>, window: &str, floor: u32) -> Tee {
	let mut tee = Tee::default();
	for client in clients.values() {
		if client.ready
			&& client.kind.is_window()
			&& client.window == window
			&& client.version >= floor
		{
			let form = if client.version >= wire::IMAGE_LEVEL {
				&mut tee.imageless
			} else if client.version >= wire::BLOB_LEVEL {
				&mut tee.blobless
			} else {
				&mut tee.raw
			};
			form.get_or_insert_default();
		}
	}
	tee
}

/// A relayed image's pixels owning the [`Bytes`] that send them, so they
/// are not copied.
struct Pixels(Arc<Vec<u8>>);

impl AsRef<[u8]> for Pixels {
	fn as_ref(&self) -> &[u8] {
		&self.0
	}
}

/// The window a CLI of window key `window` has open its files among
/// `clients`: `focused` when it takes relayed opens ([`Request::Opens`])
/// and shows that key, else the one of them that said hello last.
fn open_window(clients: &HashMap<u64, Client>, window: &str, focused: Option<u64>) -> Option<u64> {
	pick_window(clients, focused, |c| c.ready && c.kind.is_window() && c.opens && c.window == window)
}

/// The window a CLI of window key `window` has run its control lines among
/// `clients`: `focused` when it is a local window ([`ClientKind::Window`],
/// never a remote client) of that key that runs them
/// ([`Request::Controls`]), else the one of them that said hello last.
fn control_window(
	clients: &HashMap<u64, Client>,
	window: &str,
	focused: Option<u64>,
) -> Option<u64> {
	pick_window(clients, focused, |c| {
		c.ready && c.kind == ClientKind::Window && c.controls && c.window == window
	})
}

/// The relay target among `clients` for which `qualifies`: `focused` when
/// it does, else the qualifying one that said hello last. Shared by
/// [`open_window`], [`control_window`] and [`browser_window`].
fn pick_window(
	clients: &HashMap<u64, Client>,
	focused: Option<u64>,
	qualifies: impl Fn(&Client) -> bool,
) -> Option<u64> {
	focused
		.filter(|id| clients.get(id).is_some_and(&qualifies))
		.or_else(|| {
			clients
				.iter()
				.filter(|&(_, c)| qualifies(c))
				.max_by_key(|&(&id, c)| (c.since, id))
				.map(|(&id, _)| id)
		})
}

/// The window a browser op of window key `window`'s script goes to among
/// `clients`: `pinned` (the window its block lives in) while it is
/// connected, else `focused`, else the one that said hello last among the
/// windows of that key, else among any key's (a JSON script, omp's
/// `browser` tool, always says the first window's key, which may be closed
/// or not the one showing its pane); only local windows that run browser
/// ops ([`Request::Browsers`]: not a remote client, whose pages are not
/// this machine's, nor a browser tab of `tern web serve`, which drives
/// none).
fn browser_window(
	clients: &HashMap<u64, Client>,
	window: &str,
	focused: Option<u64>,
	pinned: Option<u64>,
) -> Option<u64> {
	let browses = |c: &Client| c.ready && c.kind == ClientKind::Window && c.browsers;
	pinned
		.filter(|id| clients.get(id).is_some_and(browses))
		.or_else(|| pick_window(clients, focused, |c| browses(c) && c.window == window))
		.or_else(|| pick_window(clients, focused, browses))
}

/// Pane `pane`'s processes for [`Request::Process`]: the program it
/// started and the leader of its terminal's foreground process group.
fn process_info(pane: u64, p: &Pane) -> ProcessInfo {
	let alive = p.exited.is_none();
	let group = p
		.term
		.foreground_pgid()
		.filter(|_| alive)
		.and_then(|g| u32::try_from(g).ok());
	ProcessInfo {
		pane,
		child: p
			.term
			.child_pid()
			.filter(|_| alive)
			.and_then(process::describe),
		group,
		foreground: group.and_then(process::describe),
	}
}

/// The `id` of each entry of structure `layout`'s `panes` list (none when
/// it does not read).
fn pane_ids(layout: &str) -> Vec<u64> {
	let Ok(value) = serde_json::from_str::<serde_json::Value>(layout) else {
		return Vec::new();
	};
	value
		.get("panes")
		.and_then(serde_json::Value::as_array)
		.map_or_default(|list| {
			list
				.iter()
				.filter_map(|entry| entry.get("id")?.as_u64())
				.collect()
		})
}

/// Whether `key` is a window's own key (empty: the first window's; else
/// numbered from 2), not another client's (a cloud job's work window).
fn window_key(key: &str) -> bool {
	key.bytes().all(|b| b.is_ascii_digit())
}

/// Whether a launch or a restart reopens the window of key `key` whose
/// structure no window shows, and the tray offers it
/// ([`wire::Summary::kept`]): any but the quick terminal's
/// ([`QUICK_WINDOW`]), which only the quick terminal opens. The first
/// window's (the empty key) is one too, for a restart whose windows showed
/// other keys: a launch's first window takes it itself.
fn reopens(key: &str) -> bool {
	key != QUICK_WINDOW
}

/// Whether structure `layout` names the remote session its window shows
/// (`crate::session::attach::Structure::shown`).
fn shows_remote(layout: &str) -> bool {
	serde_json::from_str::<serde_json::Value>(layout)
		.is_ok_and(|value| value.get("shown").is_some_and(|shown| !shown.is_null()))
}

/// The first window's structure `layout` with `"windows"`: the keys of
/// the other windows whose structures no window shows, for it to open
/// (`crate::session::attach::Structure::windows`). Without any, or when
/// it does not read, `layout` as it is.
fn with_windows(layout: &str, windows: &[&str]) -> String {
	if windows.is_empty() {
		return layout.to_owned();
	}
	let Ok(mut value) = serde_json::from_str::<serde_json::Value>(layout) else {
		return layout.to_owned();
	};
	let Some(object) = value.as_object_mut() else {
		return layout.to_owned();
	};
	object.insert(String::from("windows"), serde_json::json!(windows));
	value.to_string()
}

/// The structure `layout` (opaque to the daemon but for this) with
/// `"restored": true` on each entry of its `panes` list whose `id` is in
/// `panes`: windows run those panes' login shells instead of the agent
/// commands the entries name, and republish them unmarked. A structure
/// that does not read is kept as it is.
fn mark_restored(layout: &str, panes: &[u64]) -> String {
	let Ok(mut value) = serde_json::from_str::<serde_json::Value>(layout) else {
		return layout.to_owned();
	};
	let Some(list) = value
		.get_mut("panes")
		.and_then(serde_json::Value::as_array_mut)
	else {
		return layout.to_owned();
	};
	for entry in list {
		if entry
			.get("id")
			.and_then(serde_json::Value::as_u64)
			.is_some_and(|id| panes.contains(&id))
			&& let Some(entry) = entry.as_object_mut()
		{
			entry.insert(String::from("restored"), serde_json::Value::Bool(true));
		}
	}
	value.to_string()
}

/// The structure `layout` without the entries of its `panes` list whose
/// `id` is in `gone` (panes the daemon could not bring back): a window
/// then takes their leaves out of its tabs, and a tab of them alone
/// closes. A structure that does not read is kept as it is.
fn without_panes(layout: &str, gone: &[u64]) -> String {
	if gone.is_empty() {
		return layout.to_owned();
	}
	let Ok(mut value) = serde_json::from_str::<serde_json::Value>(layout) else {
		return layout.to_owned();
	};
	let Some(list) = value
		.get_mut("panes")
		.and_then(serde_json::Value::as_array_mut)
	else {
		return layout.to_owned();
	};
	list.retain(|entry| {
		!entry
			.get("id")
			.and_then(serde_json::Value::as_u64)
			.is_some_and(|id| gone.contains(&id))
	});
	value.to_string()
}

/// This machine's shell running `args`: the Shell setting of `settings`
/// (this machine's, a host preference: [`Settings::shell_program`]), else
/// the daemon user's login shell, with its login flags
/// ([`profile::login_args`]) in front unless `args` has them.
fn login_shell(settings: &Settings, args: &[String]) -> (String, Vec<String>) {
	let program = settings.shell_program();
	let mut all = profile::login_args(&program);
	all.retain(|flag| !args.contains(flag));
	all.extend_from_slice(args);
	(program, all)
}

/// Answers what pane `id`'s program asked of the terminal itself
/// (clipboard reads, permissions and file transfers are refused, as windows
/// do), follows the omp it runs ([`Pane::omp`]) and the command its shell
/// runs ([`Pane::running`]), and returns what subscribers hear of the rest
/// (title, directory, bell), what the plugins' hooks hear (commands,
/// title, directory) and what the prompt engine observes: when the
/// directory changed or the shell reported its state, the last state
/// reported and whether a new prompt came ([`Observed`]). What the program
/// asks of its user goes to the pane's [`Attention`].
fn answer(id: u64, pane: &mut Pane) -> (Vec<Event>, Vec<Hook>, Observed) {
	let term = &mut pane.term;
	let mut heard = Vec::new();
	let mut hooks = Vec::new();
	let mut observed: Observed = None;
	// Its state or a surface changed: the approval it waits on is read
	// again once the events are through.
	let mut asked = false;
	for event in term.events() {
		match shell_events::classify_event(event) {
			ShellEvent::HandleVar(var) => pane.handles.apply_var(var),
			ShellEvent::CommandStarted { cmdline } => {
				pane.handles.command_started();
				pane.cut_off = None;
				// The chat it typed runs: the keys typed meanwhile are its.
				if let Some(typed) = pane.typed.take()
					&& !typed.held.is_empty()
				{
					term.write(&typed.held);
				}
				let cwd = term
					.screen()
					.cwd()
					.map(|dir| dir.to_string_lossy().into_owned());
				hooks.push(Hook::Started { line: cmdline.clone(), cwd });
				pane.running = Some((cmdline, Instant::now()));
			},
			ShellEvent::CommandFinished { exit_status, quit } => {
				let handle = pane.handles.command_finished();
				pane.attention.answered();
				asked = true;
				if let Some((line, began)) = pane.running.take() {
					let took_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
					pane.cut_off = (!quit).then(|| (line.clone(), handle));
					hooks.push(Hook::Finished { line, status: exit_status, took_ms });
				}
			},
			ShellEvent::ClipboardRead(request) => term.respond(|s| s.clipboard_read_denied(&request)),
			ShellEvent::ClipboardPermission(request) => {
				term.respond(|s| {
					s.resolve_clipboard_permission(&request, stencil_term::PermissionAnswer::Deny);
				});
			},
			ShellEvent::TransferRequest(request) => {
				term.respond(|s| s.permit_transfer(&request.id, false));
			},
			ShellEvent::TitleChanged { title } => {
				hooks.push(Hook::Title(title.clone()));
				heard.push(Event::TitleChanged { pane: id, title });
			},
			ShellEvent::CwdChanged { path, .. } => {
				let cwd = path.map_or_default(|p| p.to_string_lossy().into_owned());
				if !cwd.is_empty() {
					hooks.push(Hook::Cwd(cwd.clone()));
				}
				heard.push(Event::CwdChanged { pane: id, cwd, followed: false });
				observed.get_or_insert((None, false));
			},
			ShellEvent::PromptState { state, new_prompt } => {
				let seen = observed.get_or_insert((None, false));
				*seen = (Some(state), seen.1 || new_prompt);
			},
			ShellEvent::Bell => heard.push(Event::Bell { pane: id }),
			ShellEvent::Status(update) => {
				pane.attention.reported(update);
				asked = true;
			},
			ShellEvent::Notification(notification) => {
				pane.attention.notified(notification, term.screen());
				asked = true;
			},
			ShellEvent::CloseNotification(_) => {
				pane.attention.answered();
				asked = true;
			},
			ShellEvent::SurfaceChanged(_) => asked = true,
			ShellEvent::Other(_) => {},
		}
	}
	if asked {
		pane.attention.settle(term.screen());
	}
	(heard, hooks, observed)
}

/// What the prompt engine observes of a pane's output ([`answer`]): when
/// its directory changed or its shell reported its state, the last state
/// reported (if any) and whether a new prompt came.
type Observed = Option<(Option<ShellState>, bool)>;

/// Why a request about a pane that does not exist fails.
const NO_PANE: &str = "no such pane in this session daemon";

/// Entries per [`Reply::Dir`] of a children listing.
const DIR_BATCH: usize = 1024;

/// The listing thread: `root`'s children or tree to `tx` as
/// [`Reply::Dir`] batches, until done or `stop`.
fn list(id: u64, root: &Path, depth: Depth, dirs_only: bool, stop: &AtomicBool, tx: &Outbox) {
	let name = root.to_string_lossy().into_owned();
	let send = |entries: Vec<browse::Entry>, done: bool, error: Option<String>| {
		queue(tx, &Reply::Dir { id, root: name.clone(), entries, done, error })
	};
	match std::fs::metadata(root) {
		Ok(meta) if meta.is_dir() => {},
		Ok(_) => {
			send(Vec::new(), true, Some(String::from("not a directory")));
			return;
		},
		Err(error) => {
			send(Vec::new(), true, Some(error.to_string()));
			return;
		},
	}
	match depth {
		Depth::Children { hidden } => {
			let mut entries = browse::children(root, dirs_only, hidden);
			while entries.len() > DIR_BATCH {
				let rest = entries.split_off(DIR_BATCH);
				if stop.load(Ordering::Relaxed) || !send(entries, false, None) {
					return;
				}
				entries = rest;
			}
			send(entries, true, None);
		},
		Depth::Tree => {
			let walk = Walk::start(root.to_path_buf(), dirs_only, stencil_thread::Wake::Noop);
			while let Some(batch) = walk.recv() {
				if stop.load(Ordering::Relaxed) {
					return;
				}
				let sent = match batch {
					Batch::Entries(entries) => send(entries, false, None),
					Batch::Done => {
						send(Vec::new(), true, None);
						return;
					},
				};
				if !sent {
					return;
				}
			}
		},
	}
}

/// `reply` as one frame for any number of clients (`None`, logged, when it
/// cannot be framed).
fn framed(reply: &Reply) -> Option<Bytes> {
	reply
		.frame()
		.map_err(|error| tracing::warn!(%error, "cannot frame a daemon reply"))
		.ok()
}

/// Accounts for both payload ownership and small frame descriptors.
fn pane_charge(frame: &SharedFrame) -> u64 {
	(frame.len().max(256) + 256) as u64
}

/// The ordered boundary after which the mirror can return its reservation.
fn pane_receipt(pane: u64, bytes: u64) -> Option<SharedFrame> {
	framed(&Reply::PaneReceipt { pane, bytes }).map(SharedFrame::from)
}

/// The frame shared among a pane's listeners and replay, if it fits `limit`.
fn shared_frame(reply: &Reply, limit: usize) -> Option<SharedFrame> {
	reply
		.shared_frame(limit)
		.map_err(|error| tracing::warn!(%error, "cannot frame a daemon reply"))
		.ok()
		.flatten()
}

/// Where paging a screen's scrollback starts ([`Reply::Synced`]'s
/// `lines`): just past its newest line, or 0 with none.
fn scrollback_end(screen: &stencil_term::Screen) -> u64 {
	if screen.history_len() == 0 {
		0
	} else {
		screen.lines_pushed()
	}
}

/// A random name for a daemon's run ([`Reply::Panes`]'s `epoch`), else
/// one from the clock and the process.
fn epoch() -> u64 {
	let mut bytes = [0; 8];
	if let Err(error) = getrandom::fill(&mut bytes) {
		tracing::warn!(%error, "no random daemon epoch; taking the clock's");
		let now = SystemTime::now()
			.duration_since(SystemTime::UNIX_EPOCH)
			.unwrap_or_default();
		return (now.as_secs() << 30) ^ u64::from(now.subsec_nanos()) ^ u64::from(std::process::id());
	}
	u64::from_le_bytes(bytes)
}

/// Queues `reply` on a client's writer; false if it left or fell behind.
fn queue(tx: &Outbox, reply: &Reply) -> bool {
	framed(reply).is_none_or(|frame| tx.send(frame).is_ok())
}

/// Sends process session `id`'s reply (`super::procs::ProcsReply` JSON) on
/// a client's frame queue.
fn send_procs(tx: &Outbox, id: u64, json: serde_json::Result<String>) {
	match json {
		Ok(json) => {
			queue(tx, &Reply::Procs { id, json });
		},
		Err(error) => tracing::warn!(id, %error, "cannot encode a process reply"),
	}
}

/// Sends profile session `id`'s `reply` on a client's frame queue.
fn send_profile(tx: &Outbox, id: u64, reply: &super::profile::ProfileReply) {
	match serde_json::to_string(reply) {
		Ok(json) => {
			queue(tx, &Reply::Profile { id, json });
		},
		Err(error) => tracing::warn!(id, %error, "cannot encode a profile reply"),
	}
}

/// Sends omp session `id`'s `reply` on a client's frame queue (from the
/// loop or a post's thread).
fn send_omp(tx: &Outbox, id: u64, reply: &super::omp::OmpReply) {
	match serde_json::to_string(reply) {
		Ok(json) => {
			queue(tx, &Reply::Omp { id, json });
		},
		Err(error) => tracing::warn!(id, %error, "cannot encode an omp reply"),
	}
}

/// Sends hosted Carly's `reply` to her holder: a
/// [`Reply::Events`](stencil_carly::remote::Reply::Events) gets the next
/// number and is kept in her backlog.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn carly_deliver(hosted: &mut Hosted, tx: &Outbox, mut reply: stencil_carly::remote::Reply) {
	let numbered = if let stencil_carly::remote::Reply::Events { seq, .. } = &mut reply {
		hosted.seq += 1;
		*seq = hosted.seq;
		Some(hosted.seq)
	} else {
		None
	};
	let json = match serde_json::to_string(&super::omp::OmpReply::Agent(reply)) {
		Ok(json) => json,
		Err(error) => {
			tracing::warn!(%error, "cannot encode a Carly reply");
			return;
		},
	};
	if let Some(seq) = numbered {
		hosted.backlog.push(seq, Bytes::from(json.clone()));
	}
	queue(tx, &Reply::Omp { id: hosted.holder.1, json });
}

/// Sends a window that (re)opened hosted Carly what it missed: her replies
/// after `seen`, or for a new window process (`None`) only the host calls
/// still waiting on a window (replaying answered ones would run tools
/// twice; the conversation shows again through her history).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn carly_catch_up(hosted: &mut Hosted, tx: &Outbox, seen: Option<u64>) {
	use stencil_carly::{Event, remote::Reply as CarlyReply};

	let Some(seen) = seen else {
		drop(hosted.worker.take());
		let calls = hosted.worker.pending_calls();
		if !calls.is_empty() {
			let events = calls.into_iter().map(Event::Call).collect();
			let state = hosted.worker.state();
			carly_deliver(hosted, tx, CarlyReply::Events { seq: 0, events, state });
		}
		return;
	};
	let id = hosted.holder.1;
	for (_, json) in hosted.backlog.after(seen) {
		if let Ok(json) = std::str::from_utf8(json) {
			queue(tx, &Reply::Omp { id, json: json.to_owned() });
		}
	}
}

/// `text` as one path component: letters, digits, `-` and `_` kept, the
/// rest `_`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn sanitized(text: &str) -> String {
	text
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || c == '-' {
				c
			} else {
				'_'
			}
		})
		.collect()
}

/// The folder of `actor`'s hosted Carlys' state: their principal, method
/// and user.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn actor_dir(actor: &super::identity::Actor) -> String {
	sanitized(&format!("{}-{:?}-{}", actor.principal, actor.method, actor.user))
}

/// Sends git session `id`'s `reply` on a client's frame queue (from the
/// loop or a thread of its own).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn send_git(tx: &Outbox, id: u64, reply: &super::git::GitReply) {
	if let Some(json) = git_json(id, reply, GIT_REPLY_MAX) {
		queue(tx, &Reply::Git { id, json });
	}
}

/// The most JSON one git reply carries: well inside a frame
/// ([`wire::MAX_FRAME`]), which a remote link refuses to pass whole.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const GIT_REPLY_MAX: usize = wire::MAX_FRAME / 4;

/// `reply` as JSON of at most `max` bytes: a larger event is answered in
/// its place with a failure under its ticket (`Event::Done` failing for an
/// operation), so its asker stops waiting and the link stays up.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn git_json(id: u64, reply: &super::git::GitReply, max: usize) -> Option<String> {
	use stencil_git::worker::Event;

	use super::git::GitReply;

	let json = serde_json::to_string(reply)
		.inspect_err(|error| tracing::warn!(id, %error, "cannot encode a git reply"))
		.ok()?;
	if json.len() <= max {
		return Some(json);
	}
	let GitReply::Event { ticket, event } = reply else {
		tracing::warn!(id, bytes = json.len(), "git reply too large to send");
		return None;
	};
	tracing::warn!(id, ticket, bytes = json.len(), "git result too large to send");
	let error = String::from("The result is too large to send from the host");
	let event = match event {
		Event::Done { op, .. } => Event::Done { op: op.clone(), result: Err(error) },
		Event::Diff(_) | Event::DiffStream(_) => Event::Failed { what: "diff".into(), error },
		Event::File(_) => Event::Failed { what: "file".into(), error },
		Event::Snapshot(_) => Event::Failed { what: "snapshot".into(), error },
		Event::StageUnits(_) => {
			Event::StageUnits(Err(String::from("Too many changes to judge at once")))
		},
		Event::Blob { spec, .. } => {
			Event::Blob { spec: spec.clone(), blob: stencil_git::asset::Blob::Failed(error) }
		},
		_ => Event::Failed { what: "result".into(), error },
	};
	serde_json::to_string(&GitReply::Event { ticket: *ticket, event }).ok()
}

/// A client's repository finds ([`Daemon::git_request`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Debug, Default)]
struct GitFinds {
	/// Finds running.
	running:  std::sync::atomic::AtomicUsize,
	/// Clones and inits running ([`MAX_GIT_CREATES`] at most).
	creating: std::sync::atomic::AtomicUsize,
	/// The client went: finds and creates still running answer nobody.
	gone:     AtomicBool,
}

/// Most repository finds one client may have running at once.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_GIT_FINDS: usize = 8;

/// Most clones and inits one client may have running at once.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_GIT_CREATES: usize = 2;

/// Most distinct avatars one client may ask for; more are dropped.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_GIT_AVATARS: usize = 4096;

/// Creates the repository `how` says for client `client`'s git session `id`
/// on a thread of its own (at most [`MAX_GIT_CREATES`] at once), then
/// answers the new worktree's root ([`super::git::GitReply::Created`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn git_create(client: &Client, id: u64, how: super::git::Create, config: stencil_git::GitConfig) {
	use stencil_files::proto::path_string;

	use super::git::{Create, GitReply};

	let finds = Arc::clone(&client.finds);
	if finds.creating.fetch_add(1, Ordering::AcqRel) >= MAX_GIT_CREATES {
		finds.creating.fetch_sub(1, Ordering::AcqRel);
		let reply =
			GitReply::Created(Err(String::from("Too many repositories being created at once")));
		send_git(&client.tx, id, &reply);
		return;
	}
	// Paths are the host's: `~` is its user's home.
	let home = |path: &str| path_string(&crate::files::hub::expand_home(path));
	let how = match how {
		Create::Init { dir, branch } => Create::Init { dir: home(&dir), branch },
		Create::Clone { url, dest } => Create::Clone { url, dest: home(&dest) },
	};
	let tx = client.tx.clone();
	let made = stencil_thread::Builder::new("tern-daemon-git-create", stencil_thread::Qos::User)
		.spawn(move || {
			let created = stencil_git::repos::Create::from(how)
				.run(&config)
				.map(|root| path_string(&root));
			tracing::info!(id, created = created.is_ok(), "repository creation finished");
			finds.creating.fetch_sub(1, Ordering::AcqRel);
			if !finds.gone.load(Ordering::Relaxed) {
				send_git(&tx, id, &GitReply::Created(created));
			}
		});
	if let Err(error) = made {
		client.finds.creating.fetch_sub(1, Ordering::AcqRel);
		send_git(&client.tx, id, &GitReply::Created(Err(error.to_string())));
	}
}

/// A client's avatar fetcher ([`super::git::GitRequest::Avatar`]): cached
/// under Tern's cache directory, as the engines' snapshots are; each
/// resolved picture nudges the loop ([`Note::GitAvatars`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct GitAvatars {
	/// The fetcher.
	fetcher: stencil_git::avatars::Avatars,
	/// The git session that last asked for each email (its answer goes
	/// there), at most [`MAX_GIT_AVATARS`] emails.
	asked:   HashMap<String, u64>,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl GitAvatars {
	/// Starts client `client`'s fetcher, nudging the loop through `notes`.
	fn new(client: u64, notes: Arc<Notes>) -> Self {
		let cache = stencil_sys::user::Env::current()
			.cache_dir("Tern")
			.map(|dir| dir.join("git"));
		let wake = stencil_thread::Wake::new(move || {
			notes.send(Note::GitAvatars { client });
		});
		Self { fetcher: stencil_git::avatars::Avatars::new(cache, wake), asked: HashMap::new() }
	}

	/// Asks for `email`'s avatar for git session `id`, unless the client
	/// asked for too many already.
	fn ask(&mut self, id: u64, email: String, github: Option<(String, String)>) {
		if !self.asked.contains_key(&email) && self.asked.len() >= MAX_GIT_AVATARS {
			tracing::debug!(id, "too many avatars asked for: one dropped");
			return;
		}
		self.fetcher.request(&email, github);
		self.asked.insert(email, id);
	}
}

/// An omp session's posts in flight ([`Daemon::omp_request`]).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Debug, Default)]
struct OmpPosts {
	/// Tickets in flight, each with whether it was cancelled (its answer is
	/// dropped).
	tickets: parking_lot::Mutex<HashMap<u64, bool>>,
	/// The session closed or its client went: answers go nowhere.
	gone:    AtomicBool,
}

/// Drops session engines (Files tree workers, screen sharing sessions) on
/// a thread of their own: each joins its threads, and a folder read or a
/// capture stopping must not hold up the loop (whose notes the engines'
/// wakes feed).
fn retire<T: Send + 'static>(engines: Vec<T>) {
	if engines.is_empty() {
		return;
	}
	let _ = stencil_thread::Builder::new("tern-daemon-close", stencil_thread::Qos::Background)
		.spawn(move || drop(engines));
}

/// The signals that stop `tern daemon` ([`serve_process`]): the loop polls
/// their socket ([`stencil_os::signal`]) beside its wake socket, so it
/// notices at once and writes the state off the handler.
#[cfg(unix)]
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT];

/// Empties the wake socket.
#[cfg(unix)]
fn drain(mut poke: &UnixStream) {
	let mut buf = [0; 256];
	while matches!(poke.read(&mut buf), Ok(n) if n > 0) {}
}

#[cfg(test)]
mod tests {
	use std::thread;

	use super::*;
	use crate::{
		attention::AttentionState,
		daemon::identity::{Hop, Method},
	};

	/// Connects to the daemon on `socket`, waiting for it to listen.
	fn connect(socket: &Path) -> transport::Stream {
		let deadline = Instant::now() + Duration::from_secs(10);
		loop {
			match transport::connect(socket) {
				Ok(stream) => {
					stream
						.set_read_timeout(Some(Duration::from_secs(5)))
						.expect("timeout");
					return stream;
				},
				Err(error) if Instant::now() >= deadline => panic!("no daemon: {error}"),
				Err(_) => thread::sleep(Duration::from_millis(20)),
			}
		}
	}

	#[test]
	fn only_the_restored_panes_are_marked_and_other_structures_pass_through() {
		let layout = r#"{"panes":[{"id":3,"command":"omp"},{"id":4,"command":null}],"space":1}"#;
		let marked: serde_json::Value =
			serde_json::from_str(&mark_restored(layout, &[4])).expect("JSON");
		assert_eq!(marked["panes"][0].get("restored"), None, "a pane not restored");
		assert_eq!(marked["panes"][1]["restored"], true);
		assert_eq!(marked["panes"][0]["command"], "omp", "the rest stays");
		assert_eq!(marked["space"], 1);
		for opaque in ["{\"layout\":1}", "not json"] {
			assert_eq!(mark_restored(opaque, &[4]), opaque);
		}
	}

	#[test]
	fn panes_not_brought_back_leave_the_structure_and_the_rest_stays() {
		let layout = r#"{"panes":[{"id":3},{"id":4}],"space":1}"#;
		let kept: serde_json::Value =
			serde_json::from_str(&without_panes(layout, &[3])).expect("JSON");
		assert_eq!(kept["panes"], serde_json::json!([{ "id": 4 }]));
		assert_eq!(kept["space"], 1);
		assert_eq!(without_panes(layout, &[]), layout);
		assert_eq!(without_panes("not json", &[3]), "not json");
	}

	/// Frames still charged to one test connection until read or dropped.
	pub(super) type Frames = crate::daemon::outbox::Inbox;

	/// Connection `id` joining `daemon` without a transport; its frames
	/// arrive on the receiver.
	pub(super) fn join(daemon: &mut Daemon, id: u64) -> Frames {
		let (tx, rx) = Budget::default().channel();
		daemon.note(Note::Joined(id, tx, None));
		rx
	}

	/// The application replies waiting on `rx`.
	pub(super) fn heard(rx: &Frames) -> Vec<Reply> {
		received(rx)
			.filter(|reply| !matches!(reply, Reply::PaneReceipt { .. }))
			.collect()
	}

	fn received(rx: &Frames) -> impl Iterator<Item = Reply> {
		rx.try_iter().map(|frame| {
			let bytes = frame.into_bytes();
			let mut stream = bytes.as_ref();
			let payload = wire::read_frame(&mut stream).expect("one whole frame");
			assert!(stream.is_empty(), "one frame per message");
			Reply::decode(Bytes::from(payload)).expect("decodes")
		})
	}

	#[test]
	fn metered_mirror_recovers_on_the_same_connection_after_replay_and_eviction() {
		let (_, notes) = channel().unwrap();
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		fed_pane(&mut daemon, 8, "");
		let slow = hello_at(&mut daemon, 1, wire::CREDIT_LEVEL);
		let fast = hello_at(&mut daemon, 2, wire::CREDIT_LEVEL);
		heard(&slow);
		heard(&fast);
		let epoch = daemon.epoch;
		let read = |rx: &Frames, pane| {
			let mut replies = Vec::new();
			let mut credit = 0;
			for reply in received(rx) {
				match reply {
					Reply::PaneReceipt { pane: id, bytes } if id == pane => credit += bytes,
					other => replies.push(other),
				}
			}
			(replies, credit)
		};
		for (id, rx) in [(1, &slow), (2, &fast)] {
			daemon.sync(id, 7, epoch, None);
			let (_, bytes) = read(rx, 7);
			daemon.pane_credit(id, 7, bytes);
		}
		daemon.sync(1, 8, epoch, None);
		let (_, bytes) = read(&slow, 8);
		daemon.pane_credit(1, 8, bytes);

		let mut output = Vec::from(b"\x1b]6;".as_slice());
		output.resize(48 << 10, b'x');
		output.push(b'\x07');
		for evict in [false, true] {
			let mut held = 0;
			for _ in 0..128 {
				written(&mut daemon, 7, &output);
				let (_, bytes) = read(&slow, 7);
				held += bytes;
				let (replies, bytes) = read(&fast, 7);
				assert_eq!(outputs(&replies).len(), 1, "the other viewer stays current");
				daemon.pane_credit(2, 7, bytes);
				if daemon.clients[&1].pane_paused(7) {
					break;
				}
			}
			assert!(daemon.clients[&1].pane_paused(7), "withholding credit pauses that pane");
			if evict {
				for _ in 0..32 {
					written(&mut daemon, 7, &output);
					let (_, bytes) = read(&fast, 7);
					daemon.pane_credit(2, 7, bytes);
				}
			}
			written(&mut daemon, 8, b"other pane");
			daemon.request(1, Request::Inspect { id: 9 });
			let (replies, bytes) = read(&slow, 8);
			assert!(matches!(replies.as_slice(), [Reply::Output { pane: 8, .. }, Reply::Inspect {
				id: 9,
				..
			}]));
			daemon.pane_credit(1, 8, bytes);
			daemon.pane_credit(1, 7, held);
			let (replies, bytes) = read(&slow, 7);
			assert!(
				replies
					.iter()
					.any(|r| matches!(r, Reply::Synced { pane: 7, replayed, .. } if *replayed != evict))
			);
			assert_eq!(
				replies
					.iter()
					.any(|r| matches!(r, Reply::Snapshot { pane: 7, .. })),
				evict
			);
			assert!(bytes != 0, "catch-up still spends credit");
			daemon.pane_credit(1, 7, bytes);
			written(&mut daemon, 7, b"tail");
			for (id, rx) in [(1, &slow), (2, &fast)] {
				let (replies, bytes) = read(rx, 7);
				assert_eq!(outputs(&replies).last().unwrap().1.as_ref(), b"tail");
				daemon.pane_credit(id, 7, bytes);
			}
		}
	}
	#[tokio::test]
	async fn a_stalled_window_disconnects_mid_frame_while_its_peer_keeps_receiving_output() {
		use tokio::io::{AsyncReadExt as _, duplex};

		tokio::time::timeout(Duration::from_secs(5), async {
			let (wakeup, notes) = channel().expect("channel");
			let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
			let (stream, mut stalled) = duplex(4);
			let task =
				tokio::spawn(connection(1, stream, None, Arc::clone(&daemon.notes), Budget::new(1024)));

			// No panes yet: a window before the pull protocol gets just its
			// welcome.
			let version = wire::PULL_LEVEL - 1;
			let hello = Request::Hello {
				version,
				identity: None,
				kind: ClientKind::Window,
				window: String::new(),
				fresh: false,
			};
			wire::write_frame_async(&mut stalled, &hello.frame().expect("hello"))
				.await
				.expect("connected");
			daemon.note(wakeup.rx.recv_async().await.expect("joined"));
			daemon.note(wakeup.rx.recv_async().await.expect("hello"));
			let welcome = wire::read_frame_async(&mut stalled).await.expect("welcome");
			assert!(matches!(Reply::decode(welcome.into()), Ok(Reply::Welcome { .. })));
			let healthy = hello_at(&mut daemon, 2, version);
			heard(&healthy);
			fed_pane(&mut daemon, 7, "");

			// Individually each output fits. Reading only the prefix proves
			// the first has left the queue but is still in the stalled write.
			let first = Bytes::from_static(&[b'a'; 640]);
			let second = Bytes::from_static(&[b'b'; 640]);
			written(&mut daemon, 7, &first);
			let len = stalled.read_u32_le().await.expect("frame in flight");
			assert!(len >= 640);
			written(&mut daemon, 7, &second);
			task.await.expect("overflow ends both directions");
			let gone = wakeup.rx.try_recv().expect("detach");
			assert!(matches!(gone, Note::Gone(1)));
			daemon.note(gone);
			assert!(wakeup.rx.try_recv().is_err(), "only one detach");
			let mut tail = Vec::new();
			stalled.read_to_end(&mut tail).await.expect("closed");
			assert!(tail.len() < len as usize, "closed without waiting for the reader");

			let third = Bytes::from_static(b"still attached");
			written(&mut daemon, 7, &third);
			assert_eq!(outputs(&heard(&healthy)), [(1, first), (2, second), (3, third)]);
		})
		.await
		.expect("a stalled write must not hold the connection open");
	}

	#[tokio::test]
	async fn a_half_closed_connection_still_receives_its_final_reply() {
		use tokio::io::{AsyncWriteExt as _, duplex};

		tokio::time::timeout(Duration::from_secs(5), async {
			let (wakeup, notes) = channel().expect("channel");
			let (stream, mut window) = duplex(4);
			let task = tokio::spawn(connection(1, stream, None, Arc::new(notes), Budget::default()));
			let Note::Joined(1, tx, _) = wakeup.rx.recv_async().await.expect("connection") else {
				panic!("expected join");
			};
			window.shutdown().await.expect("no more requests");
			assert!(matches!(wakeup.rx.recv_async().await, Ok(Note::Gone(1))));
			tx.send(Reply::Quit.frame().expect("quit"))
				.expect("last reply");
			drop(tx);
			let frame = wire::read_frame_async(&mut window)
				.await
				.expect("still receiving");
			assert_eq!(Reply::decode(frame.into()), Ok(Reply::Quit));
			task.await.expect("drained");
			assert!(wakeup.rx.try_recv().is_err(), "only one detach");
		})
		.await
		.expect("the final reply must drain");
	}

	/// A window closing for good says so and hangs up: what it said is read
	/// even when a reply to it fails first.
	#[tokio::test]
	async fn a_request_sent_before_a_hang_up_is_read_after_a_failed_reply() {
		use tokio::io::duplex;

		tokio::time::timeout(Duration::from_secs(5), async {
			let (wakeup, notes) = channel().expect("channel");
			let (stream, mut window) = duplex(64);
			let task = tokio::spawn(connection(1, stream, None, Arc::new(notes), Budget::default()));
			let Note::Joined(1, tx, _) = wakeup.rx.recv_async().await.expect("connection") else {
				panic!("expected join");
			};
			tx.send(Reply::Quit.frame().expect("quit"))
				.expect("a reply");
			wire::write_frame_async(&mut window, &Request::CloseWindow.frame().expect("close"))
				.await
				.expect("sent");
			drop(window);
			assert!(matches!(
				wakeup.rx.recv_async().await,
				Ok(Note::Request(1, Request::CloseWindow))
			));
			assert!(matches!(wakeup.rx.recv_async().await, Ok(Note::Gone(1))));
			task.await.expect("ended");
		})
		.await
		.expect("the connection must end");
	}

	/// A stand-in for `omp auth-gateway stdio` answering by the request's
	/// `model`: `later` after a pause (out of order), `hold` never, anything
	/// else at once; each answer echoes the model.
	#[cfg(unix)]
	const FAKE_GATEWAY: &str = r#"#!/bin/sh
[ "$1 $2" = "auth-gateway stdio" ] || { echo "Error: unexpected arguments: $*" >&2; exit 2; }
echo '{"ready":true}'
while IFS= read -r line; do
	id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
	model=$(printf '%s' "$line" | sed 's/.*"model":"\([^"]*\)".*/\1/')
	case $model in
	hold) ;;
	later) (sleep 0.4; printf '{"id":%s,"status":200,"body":{"model":"%s"}}\n' "$id" "$model") & ;;
	*) printf '{"id":%s,"status":200,"body":{"model":"%s"}}\n' "$id" "$model" ;;
	esac
done
"#;

	/// [`FAKE_GATEWAY`]'s command.
	#[cfg(unix)]
	#[expect(clippy::unnecessary_wraps, reason = "the gateway launcher's signature")]
	fn fake_gateway() -> Option<std::process::Command> {
		use std::{os::unix::fs::PermissionsExt as _, sync::LazyLock};
		static SCRIPT: LazyLock<PathBuf> = LazyLock::new(|| {
			let dir = std::env::temp_dir().join(format!("tern-omp-gateway-{}", std::process::id()));
			std::fs::create_dir_all(&dir).unwrap();
			let script = dir.join("omp");
			std::fs::write(&script, FAKE_GATEWAY).unwrap();
			std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
			script
		});
		Some(std::process::Command::new(&*SCRIPT))
	}

	/// The omp answers on `rx` within `wait`: (session, ticket, result).
	#[cfg(unix)]
	fn omp_answers(
		rx: &Frames,
		count: usize,
		wait: Duration,
	) -> Vec<(u64, u64, Result<serde_json::Value, super::super::omp::OmpFailure>)> {
		use super::super::omp::OmpReply;
		let deadline = Instant::now() + wait;
		let mut answers = Vec::new();
		while answers.len() < count {
			let Ok(frame) = rx.recv_deadline(deadline) else {
				break;
			};
			let bytes = frame.into_bytes();
			let mut stream = bytes.as_ref();
			let payload = wire::read_frame(&mut stream).expect("one whole frame");
			if let Ok(Reply::Omp { id, json }) = Reply::decode(Bytes::from(payload))
				&& let OmpReply::Posted { ticket, result } =
					serde_json::from_str(&json).expect("a reply")
			{
				answers.push((id, ticket, result));
			}
		}
		answers
	}

	/// Posts to omp session `id` of client `from` for `model`.
	#[cfg(unix)]
	fn omp_post(daemon: &mut Daemon, from: u64, id: u64, ticket: u64, model: &str) {
		let post = super::super::omp::OmpRequest::Post {
			ticket,
			path: String::from("/v1/chat/completions"),
			body: serde_json::json!({ "model": model }),
			timeout_ms: 3_000,
		};
		let json = serde_json::to_string(&post).unwrap();
		daemon.note(Note::Request(from, Request::Omp { id, json }));
	}

	#[test]
	#[cfg(unix)]
	fn omp_posts_answer_by_ticket_out_of_order_and_cancels_closes_and_caps_hold() {
		use super::super::omp::{OmpFailure, OmpRequest};

		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		daemon.omp_launcher = fake_gateway;
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		let request = |daemon: &mut Daemon, from, id, request: &OmpRequest| {
			let json = serde_json::to_string(request).unwrap();
			daemon.note(Note::Request(from, Request::Omp { id, json }));
		};
		let window = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello.clone()));
		heard(&window);

		// Sixteen at once, the even ones slow: each answered once, by
		// ticket, the quick ones first; a cancelled one never.
		for ticket in 0..16 {
			omp_post(&mut daemon, 1, 5, ticket, if ticket % 2 == 0 { "later" } else { "now" });
		}
		omp_post(&mut daemon, 1, 5, 99, "later");
		request(&mut daemon, 1, 5, &OmpRequest::Cancel { ticket: 99 });
		let answers = omp_answers(&window, 16, Duration::from_secs(10));
		assert_eq!(answers.len(), 16, "{answers:?}");
		let cancelled = omp_answers(&window, 1, Duration::from_secs(1));
		assert!(cancelled.is_empty(), "{cancelled:?}");
		let order: Vec<u64> = answers.iter().map(|&(_, ticket, _)| ticket).collect();
		let mut tickets = order.clone();
		tickets.sort_unstable();
		assert_eq!(tickets, (0..16).collect::<Vec<_>>());
		assert_ne!(order, tickets, "answered as they finish");
		for (id, ticket, result) in answers {
			assert_eq!(id, 5);
			let model = if ticket % 2 == 0 { "later" } else { "now" };
			assert_eq!(result, Ok(serde_json::json!({ "model": model })));
		}

		// Close drops what the session has in flight.
		omp_post(&mut daemon, 1, 6, 1, "later");
		request(&mut daemon, 1, 6, &OmpRequest::Close);
		assert!(omp_answers(&window, 1, Duration::from_secs(1)).is_empty());

		// So does the client going.
		let gone = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello));
		heard(&gone);
		omp_post(&mut daemon, 2, 1, 1, "later");
		daemon.note(Note::Gone(2));
		assert!(omp_answers(&gone, 1, Duration::from_secs(1)).is_empty());

		// Past 64 in flight, a post is refused at once.
		for ticket in 0..64 {
			omp_post(&mut daemon, 1, 7, ticket, "hold");
		}
		omp_post(&mut daemon, 1, 7, 64, "now");
		let refused = omp_answers(&window, 1, Duration::from_secs(1));
		assert!(matches!(&refused[..], [(7, 64, Err(OmpFailure::Refused(_)))]), "{refused:?}");
	}

	/// The hosted Carly replies waiting on `rx`.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn carly_heard(rx: &Frames) -> Vec<stencil_carly::remote::Reply> {
		use super::super::omp::OmpReply;
		heard(rx)
			.into_iter()
			.filter_map(|reply| match reply {
				Reply::Omp { json, .. } => match serde_json::from_str(&json).expect("a reply") {
					OmpReply::Agent(reply) => Some(reply),
					OmpReply::Posted { .. } => None,
				},
				_ => None,
			})
			.collect()
	}

	#[test]
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	fn hosted_carly_parks_per_actor_and_key_and_a_swept_park_starts_over() {
		use stencil_carly::remote::{Open, Reply as CarlyReply, Request as CarlyRequest};

		use super::super::{
			identity::{Hop, Identity, Method},
			omp::OmpRequest,
		};

		let dir = tempfile::tempdir().expect("a directory");
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		// Nothing here asks her anything, so omp never starts.
		daemon.carly_launcher = Arc::new(|| Err(String::from("no omp in this test")));
		daemon.carly_dirs = Some(CarlyDirs {
			workspace: dir.path().join("carly"),
			cache:     dir.path().join("cache"),
		});
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		let open = |take, seen| {
			OmpRequest::Agent(CarlyRequest::Open(Open {
				take,
				seen,
				model: String::from("@smol"),
				host: stencil_carly::prompt::Host::default(),
				tools: Vec::new(),
				heartbeat: None,
			}))
		};
		let send = |daemon: &mut Daemon, from, id, request: &OmpRequest| {
			let json = serde_json::to_string(request).unwrap();
			daemon.note(Note::Request(from, Request::Omp { id, json }));
		};
		let fresh = |rx: &Frames| {
			carly_heard(rx).into_iter().find_map(|reply| match reply {
				CarlyReply::Opened { fresh, .. } => Some(fresh),
				_ => None,
			})
		};
		let window = |daemon: &mut Daemon, id| {
			let rx = join(daemon, id);
			daemon.note(Note::Request(id, hello.clone()));
			heard(&rx);
			rx
		};

		let first = window(&mut daemon, 1);
		send(&mut daemon, 1, 1, &open(false, None));
		assert_eq!(fresh(&first), Some(true));
		// Another window of the same user and key: she is held.
		let second = window(&mut daemon, 2);
		send(&mut daemon, 2, 1, &open(false, None));
		assert!(matches!(&carly_heard(&second)[..], [CarlyReply::Elsewhere]));
		// Her holder going parks her; the same actor adopts her.
		daemon.note(Note::Gone(1));
		assert_eq!((daemon.carlys.len(), daemon.parked_carlys.len()), (0, 1));
		send(&mut daemon, 2, 1, &open(false, Some(0)));
		assert_eq!(fresh(&second), Some(false));

		// Another user gets her own.
		let other = window(&mut daemon, 3);
		daemon.clients.get_mut(&3).unwrap().identity =
			Identity { hops: vec![Hop::new("eve", Method::Local, "", "box", "eve")] };
		send(&mut daemon, 3, 1, &open(false, None));
		assert_eq!(fresh(&other), Some(true));
		assert_eq!(daemon.carlys.len(), 2);

		// Close parks her; once swept, she starts over.
		send(&mut daemon, 2, 1, &OmpRequest::Close);
		assert_eq!(daemon.parked_carlys.len(), 1);
		retire(
			daemon
				.parked_carlys
				.sweep(Instant::now() + CARLY_PARK + Duration::from_secs(1)),
		);
		send(&mut daemon, 2, 2, &open(false, Some(3)));
		assert_eq!(fresh(&second), Some(true));
	}

	/// A pid no system hands out (past every `pid_max`).
	const NO_PID: u32 = 0x3fff_fff0;

	/// A daemon for profile sessions, with its note channel's loop side.
	fn profile_daemon() -> (Wakeup, Daemon) {
		let (wakeup, notes) = channel().expect("channel");
		(wakeup, Daemon::new(Path::new("daemon.sock"), Store::new(None), notes))
	}

	/// Window `id` joined and welcomed; its frames arrive on the receiver.
	pub(super) fn welcomed(daemon: &mut Daemon, id: u64) -> Frames {
		let rx = join(daemon, id);
		daemon.note(Note::Request(id, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		}));
		heard(&rx);
		rx
	}

	/// Sends client `from`'s profile session `id` `request`.
	fn profile_send(
		daemon: &mut Daemon,
		from: u64,
		id: u64,
		request: &super::super::profile::ProfileRequest,
	) {
		let json = serde_json::to_string(request).unwrap();
		daemon.note(Note::Request(from, Request::Profile { id, json }));
	}

	/// Recording [`NO_PID`] under `key`.
	fn record_request(key: super::super::profile::Key) -> super::super::profile::ProfileRequest {
		super::super::profile::ProfileRequest::Record {
			key,
			pid: NO_PID,
			process: String::from("nothing"),
			secs: 1,
			forget: None,
		}
	}

	/// The profile replies waiting on `rx`: (session, reply).
	fn profile_replies(rx: &Frames) -> Vec<(u64, super::super::profile::ProfileReply)> {
		heard(rx)
			.into_iter()
			.filter_map(|reply| match reply {
				Reply::Profile { id, json } => {
					Some((id, serde_json::from_str(&json).expect("a reply")))
				},
				_ => None,
			})
			.collect()
	}

	/// Runs the recordings' news until `rx` hears an outcome (or 20 s
	/// pass); every profile reply it heard.
	fn profile_until_done(
		daemon: &mut Daemon,
		wakeup: &Wakeup,
		rx: &Frames,
	) -> Vec<(u64, super::super::profile::ProfileReply)> {
		use super::super::profile::ProfileReply;
		let deadline = Instant::now() + Duration::from_secs(20);
		let mut replies = profile_replies(rx);
		while !replies
			.iter()
			.any(|(_, r)| matches!(r, ProfileReply::Done(_)))
		{
			let Ok(note) = wakeup.rx.recv_deadline(deadline) else {
				break;
			};
			daemon.note(note);
			replies.extend(profile_replies(rx));
		}
		replies
	}

	#[test]
	fn a_profile_session_records_on_the_daemons_machine_under_its_key() {
		use super::super::profile::{Key, ProfileReply};
		let (wakeup, mut daemon) = profile_daemon();
		let window = welcomed(&mut daemon, 1);
		let key = Key { block: 7, since: 1_700_000_000_000 };
		profile_send(&mut daemon, 1, 3, &record_request(key));
		let replies = profile_until_done(&mut daemon, &wakeup, &window);
		let Some((3, ProfileReply::Started { path })) = replies.first() else {
			panic!("not started: {replies:?}");
		};
		let cache = stencil_sys::user::Env::current()
			.cache_dir("Tern")
			.expect("a cache folder");
		assert!(Path::new(path).starts_with(cache.join("profiles")), "{path}");
		assert!(path.contains(&format!("nothing-{NO_PID}-{}", key.since)), "{path}");
		assert!(matches!(replies.last(), Some((3, ProfileReply::Done(Err(_))))), "{replies:?}");
	}

	#[test]
	fn a_recording_outlives_the_client_that_started_it_and_a_replay_follows_it() {
		use super::super::profile::{Key, ProfileReply};
		let (wakeup, mut daemon) = profile_daemon();
		let a = welcomed(&mut daemon, 1);
		let key = Key { block: 9, since: 1_700_000_000_001 };
		profile_send(&mut daemon, 1, 1, &record_request(key));
		assert!(
			matches!(profile_replies(&a).first(), Some((1, ProfileReply::Started { .. }))),
			"started"
		);
		daemon.note(Note::Gone(1));

		let b = welcomed(&mut daemon, 2);
		profile_send(&mut daemon, 2, 5, &record_request(key));
		let replies = profile_until_done(&mut daemon, &wakeup, &b);
		assert!(
			!replies
				.iter()
				.any(|(_, r)| matches!(r, ProfileReply::Started { .. })),
			"no second recording: {replies:?}"
		);
		assert!(matches!(replies.last(), Some((5, ProfileReply::Done(Err(_))))), "{replies:?}");
		assert!(daemon.clients[&2].profiles.contains_key(&5));
	}

	#[test]
	fn watching_an_unknown_recording_answers_unknown() {
		use super::super::profile::{Key, ProfileReply, ProfileRequest};
		let (_wakeup, mut daemon) = profile_daemon();
		let window = welcomed(&mut daemon, 1);
		let key = Key { block: 1, since: 2 };
		profile_send(&mut daemon, 1, 4, &ProfileRequest::Watch { key });
		assert_eq!(profile_replies(&window), vec![(4, ProfileReply::Unknown)]);
		assert!(daemon.clients[&1].profiles.is_empty(), "no session kept");
	}

	#[test]
	fn a_client_keeps_at_most_sixteen_profile_sessions() {
		use super::super::profile::{Key, ProfileReply, ProfileRequest};
		let (_wakeup, mut daemon) = profile_daemon();
		let window = welcomed(&mut daemon, 1);
		let key = Key { block: 3, since: 1_700_000_000_002 };
		profile_send(&mut daemon, 1, 0, &record_request(key));
		for id in 1..16 {
			profile_send(&mut daemon, 1, id, &ProfileRequest::Watch { key });
		}
		assert_eq!(daemon.clients[&1].profiles.len(), 16);
		profile_replies(&window);
		profile_send(&mut daemon, 1, 16, &ProfileRequest::Watch { key });
		let replies = profile_replies(&window);
		assert!(matches!(&replies[..], [(16, ProfileReply::Refused(_))]), "{replies:?}");
		assert_eq!(daemon.clients[&1].profiles.len(), 16);
		profile_send(&mut daemon, 1, 0, &ProfileRequest::Cancel);
	}

	#[test]
	fn recordings_past_the_cap_are_refused() {
		use super::super::profile::{Key, ProfileReply};
		let (_wakeup, mut daemon) = profile_daemon();
		daemon.recordings.cap = 0;
		let window = welcomed(&mut daemon, 1);
		profile_send(&mut daemon, 1, 2, &record_request(Key { block: 4, since: 5 }));
		let replies = profile_replies(&window);
		assert!(matches!(&replies[..], [(2, ProfileReply::Refused(_))]), "{replies:?}");
		assert!(daemon.clients[&1].profiles.is_empty());
	}

	#[test]
	fn every_protocol_level_is_welcomed_and_only_the_network_service_names_a_remote_client() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |version, identity, kind| Request::Hello {
			version,
			identity,
			kind,
			window: String::new(),
			fresh: false,
		};
		// Another protocol level, newer or older, is served; the welcome
		// says the daemon's own.
		for (id, version) in [(1, wire::VERSION + 1), (4, wire::VERSION - 1)] {
			let other = join(&mut daemon, id);
			daemon.note(Note::Request(id, hello(version, None, ClientKind::Window)));
			let welcome = heard(&other);
			assert!(
				matches!(&welcome[..], [Reply::Welcome { conn, version, .. }, ..] if *conn == id && *version == wire::VERSION),
				"{welcome:?}"
			);
			assert!(daemon.clients[&id].ready);
		}
		// A local connection cannot pass for a remote one…
		let local = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(wire::VERSION, None, ClientKind::Remote)));
		let welcome = heard(&local);
		assert!(
			matches!(&welcome[..], [Reply::Welcome { conn: 2, identity, .. }, ..] if *identity == daemon.local),
			"{welcome:?}"
		);
		assert_eq!(daemon.clients[&2].kind, ClientKind::Window);
		// …while the chain the network service verified makes one remote.
		let chain = Identity::chain(
			Vec::new(),
			Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
		);
		let remote = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(wire::VERSION, Some(chain.clone()), ClientKind::Cli)));
		let welcome = heard(&remote);
		assert!(
			matches!(&welcome[..], [Reply::Welcome { identity, .. }, ..] if *identity == chain),
			"{welcome:?}"
		);
		assert_eq!(daemon.clients[&3].kind, ClientKind::Remote);
	}

	#[test]
	fn a_script_that_used_no_ids_hands_its_block_back() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |kind| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind,
			window: String::new(),
			fresh: false,
		};
		let ids = |replies: &[Reply]| match replies {
			[Reply::Welcome { ids, .. }, ..] => *ids,
			other => panic!("no welcome: {other:?}"),
		};
		// Scripts that only look (`tern ls`, polled) take no ids for good.
		for id in 1..=3 {
			let script = join(&mut daemon, id);
			daemon.note(Note::Request(id, hello(ClientKind::Cli)));
			assert_eq!(ids(&heard(&script)), 1);
			daemon.note(Note::Gone(id));
		}
		// One that spawned keeps its block, as does a window.
		let script = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello(ClientKind::Cli)));
		assert_eq!(ids(&heard(&script)), 1);
		daemon.note(Note::Request(4, Request::Layout(String::from("{}"))));
		daemon.note(Note::Gone(4));
		let window = join(&mut daemon, 5);
		daemon.note(Note::Request(5, hello(ClientKind::Window)));
		assert_eq!(ids(&heard(&window)), 1 + ID_BLOCK);
		// A script whose block is no longer the last one out keeps it.
		let script = join(&mut daemon, 6);
		daemon.note(Note::Request(6, hello(ClientKind::Cli)));
		assert_eq!(ids(&heard(&script)), 1 + 2 * ID_BLOCK);
		let later = join(&mut daemon, 7);
		daemon.note(Note::Request(7, hello(ClientKind::Window)));
		heard(&later);
		daemon.note(Note::Gone(6));
		assert_eq!(daemon.next_block, 1 + 4 * ID_BLOCK);
	}

	#[test]
	fn a_launch_mirrors_the_first_window_of_another_machine_and_not_of_its_own() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |identity, fresh| Request::Hello {
			version: wire::VERSION,
			identity,
			kind: ClientKind::Window,
			window: String::new(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		// Another machine's first window, through the network service, came
		// first and keeps its sessions under the first key.
		let chain = Identity::chain(
			Vec::new(),
			Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
		);
		let remote = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(Some(chain), false)));
		heard(&remote);
		let shared = String::from(r#"{"panes":[{"id":7}],"spaces":[1]}"#);
		daemon.note(Note::Request(1, Request::Layout(shared.clone())));
		// This machine's Tern launching after it shows those sessions…
		let launch = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(None, true)));
		assert_eq!(welcome(&heard(&launch)), (Some(String::new()), Some(shared)));
		// …and a second Tern launching here, beside that window, opens one
		// of its own.
		let second = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(None, true)));
		assert_eq!(welcome(&heard(&second)), (Some(String::from("2")), None));
	}

	#[test]
	fn each_window_key_keeps_and_relays_its_own_structure() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |window: &str| Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   window.to_owned(),
			fresh:    false,
		};
		let layout_of = |replies: &[Reply]| match replies {
			[Reply::Welcome { layout, .. }, ..] => layout.clone(),
			other => panic!("no welcome: {other:?}"),
		};
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello("")));
		let second = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello("2")));
		let mirror = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello("2")));
		heard(&first);
		heard(&second);
		heard(&mirror);
		// A structure reaches only the other windows of its key.
		let mine = String::from(r#"{"panes":[{"id":7}],"spaces":[1]}"#);
		daemon.note(Note::Request(2, Request::Layout(mine.clone())));
		assert_eq!(heard(&mirror), [Reply::Layout { json: mine.clone(), revision: 1 }]);
		assert!(heard(&first).is_empty());
		daemon.note(Note::Request(1, Request::Layout(String::from(r#"{"panes":[]}"#))));
		assert!(heard(&second).is_empty());
		// Window 2 closes: the first window's next welcome names it to
		// reopen, and window 2's own welcome is its structure.
		daemon.note(Note::Gone(2));
		daemon.note(Note::Gone(3));
		let relaunch = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello("")));
		let offered = layout_of(&heard(&relaunch)).expect("the first window's structure");
		let offered: serde_json::Value = serde_json::from_str(&offered).expect("JSON");
		assert_eq!(offered["windows"], serde_json::json!(["2"]));
		let back = join(&mut daemon, 5);
		daemon.note(Note::Request(5, hello("2")));
		assert_eq!(layout_of(&heard(&back)), Some(mine));
		// Shown again, it is no longer offered; once its blocks are all
		// closed it is forgotten.
		daemon.note(Note::Request(5, Request::Layout(String::from(r#"{"panes":[]}"#))));
		assert!(!daemon.layouts.contains_key("2"));
		let later = join(&mut daemon, 6);
		daemon.note(Note::Request(6, hello("")));
		assert_eq!(layout_of(&heard(&later)).as_deref(), Some(r#"{"panes":[]}"#));
	}

	#[test]
	fn a_script_edit_goes_in_only_over_the_structure_it_was_made_from() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |kind| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind,
			window: String::new(),
			fresh: false,
		};
		let inspect = |daemon: &mut Daemon, id: u64, rx: &Frames| {
			daemon.note(Note::Request(id, Request::Inspect { id: 1 }));
			match &heard(rx)[..] {
				[Reply::Inspect { inspect, .. }] => (inspect.revision, inspect.layout.clone()),
				other => panic!("no inspection: {other:?}"),
			}
		};
		let swap = |id, base, json: &str| Request::SwapLayout { id, base, json: json.to_owned() };
		let swapped = |rx: &Frames, id: u64| match &heard(rx)[..] {
			[Reply::LayoutSwapped { id: answered, swapped: true, revision }] if *answered == id => {
				*revision
			},
			other => panic!("swap {id} refused: {other:?}"),
		};
		let window = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(ClientKind::Window)));
		let (a, b) = (join(&mut daemon, 2), join(&mut daemon, 3));
		daemon.note(Note::Request(2, hello(ClientKind::Cli)));
		daemon.note(Note::Request(3, hello(ClientKind::Cli)));
		heard(&window);
		heard(&a);
		heard(&b);
		let base = String::from(r#"{"panes":[{"id":7}],"spaces":[1]}"#);
		daemon.note(Note::Request(1, Request::Layout(base.clone())));
		// Two scripts load the window's structure…
		let (loaded, layout) = inspect(&mut daemon, 2, &a);
		assert_eq!(layout.as_deref(), Some(base.as_str()));
		assert_ne!(loaded, 0, "a kept structure has a revision");
		assert_eq!(inspect(&mut daemon, 3, &b), (loaded, Some(base.clone())));
		// …the first one's edit goes in and reaches the window…
		let one = String::from(r#"{"panes":[{"id":7},{"id":8}],"spaces":[1]}"#);
		daemon.note(Note::Request(2, swap(2, loaded, &one)));
		let first = swapped(&a, 2);
		assert!(first > loaded);
		assert_eq!(heard(&window), [Reply::Layout { json: one.clone(), revision: first }]);
		// …and the second one's, made from the structure the first one's
		// replaced, does not: it would lose block 8.
		let two = r#"{"panes":[{"id":7},{"id":9}],"spaces":[1]}"#;
		daemon.note(Note::Request(3, swap(3, loaded, two)));
		assert_eq!(heard(&b), [Reply::LayoutSwapped {
			id:       3,
			swapped:  false,
			revision: first,
		}]);
		assert!(heard(&window).is_empty());
		assert_eq!(daemon.layouts.get("").map(String::as_str), Some(one.as_str()));
		// Made again over the first one's, it goes in with both blocks.
		assert_eq!(inspect(&mut daemon, 3, &b), (first, Some(one)));
		let both = String::from(r#"{"panes":[{"id":7},{"id":8},{"id":9}],"spaces":[1]}"#);
		daemon.note(Note::Request(3, swap(4, first, &both)));
		let second = swapped(&b, 4);
		assert!(second > first);
		assert_eq!(heard(&window), [Reply::Layout { json: both.clone(), revision: second }]);
		// A window's structure moves the revision on as well.
		daemon.note(Note::Request(1, Request::Layout(base.clone())));
		let (after, _) = inspect(&mut daemon, 2, &a);
		assert!(after > second);
		daemon.note(Note::Request(2, swap(5, second, &both)));
		assert_eq!(heard(&a), [Reply::LayoutSwapped {
			id:       5,
			swapped:  false,
			revision: after,
		}]);
		assert_eq!(daemon.layouts.get("").map(String::as_str), Some(base.as_str()));
	}

	#[test]
	fn a_window_edit_goes_in_over_its_own_last_and_not_over_one_it_has_not_heard() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |kind| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind,
			window: String::new(),
			fresh: false,
		};
		let swap = |id, base, json: &str| Request::SwapLayout { id, base, json: json.to_owned() };
		let window = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(ClientKind::Window)));
		let script = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(ClientKind::Cli)));
		heard(&window);
		heard(&script);
		// Edits a window sends one after another, each before hearing back
		// about the one before, go in: each is made over its own last.
		daemon.note(Note::Request(1, swap(1, 0, r#"{"panes":[{"id":7}],"spaces":[1]}"#)));
		daemon.note(Note::Request(1, swap(2, 0, r#"{"panes":[{"id":7},{"id":8}],"spaces":[1]}"#)));
		assert_eq!(heard(&window), [
			Reply::LayoutSwapped { id: 1, swapped: true, revision: 1 },
			Reply::LayoutSwapped { id: 2, swapped: true, revision: 2 },
		]);
		// A script's edit over the window's last reaches the window…
		let three = r#"{"panes":[{"id":7},{"id":8},{"id":9}],"spaces":[1]}"#;
		daemon.note(Note::Request(2, swap(1, 2, three)));
		assert_eq!(heard(&script), [Reply::LayoutSwapped {
			id:       1,
			swapped:  true,
			revision: 3,
		}]);
		assert_eq!(heard(&window), [Reply::Layout { json: three.to_owned(), revision: 3 }]);
		// …and the window's next edit, made before it took that structure
		// (a block's directory changed, say), would drop block 9: it does not
		// go in.
		daemon.note(Note::Request(1, swap(3, 2, r#"{"panes":[{"id":7},{"id":8}],"spaces":[2]}"#)));
		assert_eq!(heard(&window), [Reply::LayoutSwapped {
			id:       3,
			swapped:  false,
			revision: 3,
		}]);
		assert_eq!(daemon.layouts.get("").map(String::as_str), Some(three));
		// Made again over it, it does.
		let four = r#"{"panes":[{"id":7},{"id":8},{"id":9}],"spaces":[2]}"#;
		daemon.note(Note::Request(1, swap(4, 3, four)));
		assert_eq!(heard(&window), [Reply::LayoutSwapped {
			id:       4,
			swapped:  true,
			revision: 4,
		}]);
		assert_eq!(daemon.layouts.get("").map(String::as_str), Some(four));
	}

	#[test]
	fn another_machines_window_takes_the_sessions_no_window_shows() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let chain = || {
			Some(Identity::chain(
				Vec::new(),
				Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
			))
		};
		let hello = |identity, window: &str| Request::Hello {
			version: wire::VERSION,
			identity,
			kind: ClientKind::Window,
			window: window.to_owned(),
			fresh: false,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		// Window 2 left its agents running and never came back.
		let gone = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(None, "2")));
		heard(&gone);
		let kept = String::from(r#"{"panes":[{"id":7}],"spaces":[1]}"#);
		daemon.note(Note::Request(1, Request::Layout(kept.clone())));
		daemon.note(Note::Gone(1));
		// A phone's first window, which the host keeps nothing for, shows
		// them rather than an empty session of its own.
		let phone = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(chain(), "")));
		assert_eq!(welcome(&heard(&phone)), (Some(String::from("2")), Some(kept)));
		// Shown there, they are no one else's: another machine's new
		// window gets a key of its own.
		let other = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(chain(), "3")));
		assert_eq!(welcome(&heard(&other)), (Some(String::from("3")), None));
		// This machine's windows keep the key they ask for.
		daemon.note(Note::Gone(2));
		let local = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello(None, "4")));
		assert_eq!(welcome(&heard(&local)), (Some(String::from("4")), None));
		// A window whose sessions are all on a remote host keeps its
		// structure to reopen there, until it shows none.
		let shown = String::from(r#"{"panes":[],"shown":{"host":"box","space":3,"tab":5}}"#);
		daemon.note(Note::Request(4, Request::Layout(shown)));
		assert!(daemon.layouts.contains_key("4"));
		daemon.note(Note::Request(4, Request::Layout(String::from(r#"{"panes":[]}"#))));
		assert!(!daemon.layouts.contains_key("4"));
	}

	/// A phone follows every window of the host, the ones shown and the
	/// ones whose sessions run with no window open, and shows any of them by
	/// asking for its key, not only the first; a window closed for good
	/// leaves its key to the next new window.
	#[test]
	fn a_remote_window_lists_and_shows_any_window_and_a_closed_key_comes_back() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let chain = || {
			Some(Identity::chain(
				Vec::new(),
				Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
			))
		};
		let hello = |identity, window: &str, fresh| Request::Hello {
			version: wire::VERSION,
			identity,
			kind: ClientKind::Window,
			window: window.to_owned(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		let structure = |pane: u64| format!(r#"{{"panes":[{{"id":{pane}}}],"spaces":[1]}}"#);
		// This machine shows windows 1 and 2; window 3 left its programs
		// running.
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(None, "", false)));
		daemon.note(Note::Request(1, Request::Layout(structure(7))));
		let second = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(None, "2", true)));
		assert_eq!(welcome(&heard(&second)).0.as_deref(), Some("2"));
		daemon.note(Note::Request(2, Request::Layout(structure(8))));
		let third = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(None, "3", false)));
		heard(&third);
		daemon.note(Note::Request(3, Request::Layout(structure(9))));
		daemon.note(Note::Gone(3));
		heard(&first);
		// The phone, showing the first window, hears of all three.
		let phone = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello(chain(), "", false)));
		assert_eq!(welcome(&heard(&phone)), (Some(String::new()), Some(structure(7))));
		daemon.note(Note::Request(4, Request::Attention { on: true }));
		let summary = heard(&phone)
			.into_iter()
			.find_map(|reply| match reply {
				Reply::Attention(summary) => Some(summary),
				_ => None,
			})
			.expect("a summary");
		assert_eq!(summary.attached, ["", "2"]);
		assert_eq!(summary.kept, ["3"]);
		daemon.note(Note::Gone(4));
		// Asking for a window's key shows that window: one shown here (a
		// mirror of it), or one no window shows.
		for (id, key, pane) in [(5, "2", 8), (6, "3", 9)] {
			let shows = join(&mut daemon, id);
			daemon.note(Note::Request(id, hello(chain(), key, false)));
			assert_eq!(welcome(&heard(&shows)), (Some(key.to_owned()), Some(structure(pane))));
			daemon.note(Note::Gone(id));
		}
		// Window 2 closes for good: the next new window takes its key again.
		daemon.note(Note::Request(2, Request::CloseWindow));
		daemon.note(Note::Gone(2));
		let new = join(&mut daemon, 7);
		daemon.note(Note::Request(7, hello(None, "2", true)));
		assert_eq!(welcome(&heard(&new)), (Some(String::from("2")), None));
	}

	#[test]
	fn a_browser_op_of_a_closed_first_window_goes_to_another_browsing_window() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |window: &str| Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   window.to_owned(),
			fresh:    false,
		};
		let second = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello("2")));
		let third = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello("3")));
		heard(&second);
		heard(&third);
		assert_eq!(browser_window(&daemon.clients, "", None, None), None);
		daemon.note(Note::Request(1, Request::Browsers));
		daemon.note(Note::Request(2, Request::Browsers));
		// No window of the first key: the focused browsing window, else the
		// one that said hello last.
		assert_eq!(browser_window(&daemon.clients, "", Some(1), None), Some(1));
		assert_eq!(browser_window(&daemon.clients, "", None, None), Some(2));
		// A window of the asked key still wins over the focused one.
		assert_eq!(browser_window(&daemon.clients, "3", Some(1), None), Some(2));
		// A block's window keeps its ops whatever key the script says.
		assert_eq!(browser_window(&daemon.clients, "3", None, Some(1)), Some(1));
	}

	#[test]
	fn a_launch_whose_first_window_closed_for_good_takes_a_kept_window() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |window: &str, fresh| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind: ClientKind::Window,
			window: window.to_owned(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello("", true)));
		let second = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello("2", true)));
		let third = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello("3", true)));
		heard(&first);
		heard(&second);
		heard(&third);
		let kept = r#"{"panes":[{"id":7}],"spaces":[1]}"#;
		for (id, layout) in [
			(1, r#"{"panes":[{"id":6}],"spaces":[1]}"#),
			(2, kept),
			(3, r#"{"panes":[{"id":8}],"spaces":[1]}"#),
		] {
			daemon.note(Note::Request(id, Request::Layout(layout.to_owned())));
		}
		// The first window closes for good while the others stay; then Tern
		// quits, keeping theirs.
		daemon.note(Note::Request(1, Request::CloseWindow));
		for id in 1..=3 {
			daemon.note(Note::Gone(id));
		}
		// The next launch's first window shows window 2's sessions, not an
		// empty one beside them, and reopens window 3.
		let launch = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello("", true)));
		let (key, layout) = welcome(&heard(&launch));
		assert_eq!(key.as_deref(), Some("2"));
		let layout: serde_json::Value =
			serde_json::from_str(&layout.expect("window 2's structure")).expect("JSON");
		let mut expected: serde_json::Value = serde_json::from_str(kept).expect("JSON");
		expected["windows"] = serde_json::json!(["3"]);
		assert_eq!(layout, expected);
		// Window 3 reopens as itself.
		let reopened = join(&mut daemon, 5);
		daemon.note(Note::Request(5, hello("3", false)));
		assert_eq!(welcome(&heard(&reopened)).0.as_deref(), Some("3"));
		// A launch beside it, the first key's structure still gone, opens
		// afresh: nothing is left to take.
		let beside = join(&mut daemon, 6);
		daemon.note(Note::Request(6, hello("", true)));
		assert_eq!(welcome(&heard(&beside)), (Some(String::new()), None));
	}

	#[test]
	fn the_quick_terminal_keeps_its_sessions_and_no_launch_reopens_it() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |kind, window: &str, fresh| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind,
			window: window.to_owned(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(ClientKind::Window, "", true)));
		let quick = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(ClientKind::Window, QUICK_WINDOW, false)));
		let second = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(ClientKind::Window, "2", true)));
		heard(&first);
		assert_eq!(welcome(&heard(&quick)).0.as_deref(), Some(QUICK_WINDOW));
		heard(&second);
		let kept = r#"{"panes":[{"id":7}],"spaces":[1]}"#;
		let quick_layout = r#"{"panes":[{"id":9}],"spaces":[1]}"#;
		for (id, layout) in
			[(1, r#"{"panes":[{"id":6}],"spaces":[1]}"#), (2, quick_layout), (3, kept)]
		{
			daemon.note(Note::Request(id, Request::Layout(layout.to_owned())));
		}
		// The first window closes for good while the others stay; then Tern
		// quits, keeping theirs.
		daemon.note(Note::Request(1, Request::CloseWindow));
		for id in 1..=3 {
			daemon.note(Note::Gone(id));
		}
		// The tray offers window 2 to reopen, never the quick terminal.
		let tray = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello(ClientKind::Tray, "", false)));
		daemon.note(Note::Request(4, Request::Attention { on: true }));
		let summary = summaries(&tray).pop().expect("a summary");
		assert_eq!(summary.kept, vec![String::from("2")]);
		// The next launch's first window takes window 2's sessions and
		// reopens no other window: the quick terminal's wait for it.
		let launch = join(&mut daemon, 5);
		daemon.note(Note::Request(5, hello(ClientKind::Window, "", true)));
		assert_eq!(welcome(&heard(&launch)), (Some(String::from("2")), Some(kept.to_owned())));
		// With window 2 gone for good, a launch takes nothing at all.
		daemon.note(Note::Request(5, Request::CloseWindow));
		daemon.note(Note::Gone(5));
		let beside = join(&mut daemon, 6);
		daemon.note(Note::Request(6, hello(ClientKind::Window, "", true)));
		assert_eq!(welcome(&heard(&beside)), (Some(String::new()), None));
		// The quick terminal opening again gets its sessions back.
		let back = join(&mut daemon, 7);
		daemon.note(Note::Request(7, hello(ClientKind::Window, QUICK_WINDOW, false)));
		assert_eq!(
			welcome(&heard(&back)),
			(Some(String::from(QUICK_WINDOW)), Some(quick_layout.to_owned()))
		);
	}

	#[test]
	fn a_launch_beside_a_window_takes_the_sessions_a_killed_window_left() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |window: &str, fresh| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind: ClientKind::Window,
			window: window.to_owned(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		let shown = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello("", true)));
		heard(&shown);
		daemon.note(Note::Request(1, Request::Layout(String::from(r#"{"panes":[{"id":6}]}"#))));
		// Two more Terns launch beside the first window, each in a window of
		// its own, and are killed: neither closes its window.
		let left = [
			(2, "2", r#"{"panes":[{"id":7}],"spaces":[1]}"#),
			(3, "3", r#"{"panes":[{"id":8}],"spaces":[1]}"#),
		];
		for (id, key, layout) in left {
			let launch = join(&mut daemon, id);
			daemon.note(Note::Request(id, hello("", true)));
			assert_eq!(welcome(&heard(&launch)).0.as_deref(), Some(key));
			daemon.note(Note::Request(id, Request::Layout(layout.to_owned())));
		}
		daemon.note(Note::Gone(2));
		daemon.note(Note::Gone(3));
		// New Window in the first window's Tern still opens a window of its
		// own.
		let new = join(&mut daemon, 4);
		daemon.note(Note::Request(4, hello("2", true)));
		assert_eq!(welcome(&heard(&new)), (Some(String::from("4")), None));
		// Relaunched beside it, each takes a killed window's sessions, the
		// lowest key first, rather than leaving them running unseen.
		for (id, (_, key, layout)) in (5..).zip(left) {
			let relaunch = join(&mut daemon, id);
			daemon.note(Note::Request(id, hello("", true)));
			assert_eq!(welcome(&heard(&relaunch)), (Some(key.to_owned()), Some(layout.to_owned())));
		}
		// None is left: the next opens a window of its own.
		let more = join(&mut daemon, 7);
		daemon.note(Note::Request(7, hello("", true)));
		assert_eq!(welcome(&heard(&more)), (Some(String::from("5")), None));
		// A window reconnecting keeps its key, which no launch takes from it.
		daemon.note(Note::Gone(5));
		let back = join(&mut daemon, 8);
		daemon.note(Note::Request(8, hello("2", false)));
		assert_eq!(welcome(&heard(&back)).0.as_deref(), Some("2"));
		let beside = join(&mut daemon, 9);
		daemon.note(Note::Request(9, hello("", true)));
		assert_eq!(welcome(&heard(&beside)), (Some(String::from("6")), None));
		// A window closed for good ends its sessions: none are left to take.
		daemon.note(Note::Request(6, Request::CloseWindow));
		daemon.note(Note::Gone(6));
		let after = join(&mut daemon, 10);
		daemon.note(Note::Request(10, hello("", true)));
		assert_eq!(welcome(&heard(&after)), (Some(String::from("3")), None));
	}

	/// The update report: a Tern launched while another still showed the
	/// first window took a key of its own, then the other quit, leaving the
	/// first window's sessions with no window. Restarting the new Tern
	/// (`tern restart`, an update) reopens every window whose sessions run
	/// on unseen, the first window's among them, in place; a window its
	/// process reopens beside its first reopens none itself.
	#[test]
	fn a_restart_reopens_every_kept_window_whichever_key_it_showed() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		// Connection `id`, of process `pid`.
		let join_from = |daemon: &mut Daemon, id: u64, pid: u32| {
			let (tx, rx) = Budget::default().channel();
			daemon.note(Note::Joined(id, tx, Some(pid)));
			rx
		};
		let hello = |window: &str, fresh| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind: ClientKind::Window,
			window: window.to_owned(),
			fresh,
		};
		let welcome = |replies: &[Reply]| match replies {
			[Reply::Welcome { window, layout, .. }, ..] => (window.clone(), layout.clone()),
			other => panic!("no welcome: {other:?}"),
		};
		// The keys a welcome's structure names to reopen.
		let reopens = |layout: Option<String>| {
			layout
				.and_then(|layout| serde_json::from_str::<serde_json::Value>(&layout).ok())
				.and_then(|value| value.get("windows").cloned())
		};
		let main = r#"{"panes":[{"id":6}],"spaces":[1]}"#;
		// Tern (process 100) shows the first window and window 2.
		let first = join_from(&mut daemon, 1, 100);
		daemon.note(Note::Request(1, hello("", true)));
		let second = join_from(&mut daemon, 2, 100);
		daemon.note(Note::Request(2, hello("2", true)));
		heard(&first);
		heard(&second);
		daemon.note(Note::Request(1, Request::Layout(main.to_owned())));
		daemon.note(Note::Request(2, Request::Layout(String::from(r#"{"panes":[{"id":7}]}"#))));
		// A launch (process 200) while it still shows them gets a key of
		// its own and reopens nothing…
		let launch = join_from(&mut daemon, 3, 200);
		daemon.note(Note::Request(3, hello("", true)));
		let (key, layout) = welcome(&heard(&launch));
		assert_eq!(key.as_deref(), Some("3"));
		assert_eq!(reopens(layout), None);
		daemon.note(Note::Request(3, Request::Layout(String::from(r#"{"panes":[{"id":8}]}"#))));
		// …and the first Tern quits, keeping its windows' sessions.
		daemon.note(Note::Gone(1));
		daemon.note(Note::Gone(2));
		// The new Tern restarts as process 300: its first window takes
		// window 3 as it is and hears of the first window and window 2.
		daemon.note(Note::Gone(3));
		let restarted = join_from(&mut daemon, 4, 300);
		daemon.note(Note::Request(4, hello("3", false)));
		let (key, layout) = welcome(&heard(&restarted));
		assert_eq!(key.as_deref(), Some("3"));
		assert_eq!(reopens(layout), Some(serde_json::json!(["", "2"])));
		// The first window reopens beside it in place, with its sessions as
		// they were, and names nothing more to reopen.
		let reopened = join_from(&mut daemon, 5, 300);
		daemon.note(Note::Request(5, hello("", false)));
		assert_eq!(welcome(&heard(&reopened)), (Some(String::new()), Some(main.to_owned())));
		let back = join_from(&mut daemon, 6, 300);
		daemon.note(Note::Request(6, hello("2", false)));
		assert_eq!(welcome(&heard(&back)).0.as_deref(), Some("2"));
		// A launch beside them all opens a window of its own: no window's
		// sessions are left unseen.
		let beside = join_from(&mut daemon, 7, 400);
		daemon.note(Note::Request(7, hello("", true)));
		assert_eq!(welcome(&heard(&beside)), (Some(String::from("4")), None));
	}

	/// The window that started the daemon connects after its first frame,
	/// which a cold start on Windows took 13 seconds to show: the daemon
	/// waits [`FIRST_CLIENT`] for it, and [`IDLE_EXIT`] once a client came
	/// and went.
	#[test]
	fn a_daemon_waits_longer_for_its_first_client_than_after_the_last_leaves() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let start = Instant::now();
		let at = |secs| start + Duration::from_secs(secs);
		assert!(!daemon.idled_out(at(0)));
		assert!(!daemon.idled_out(at(13)), "the first window is still starting");
		assert!(!daemon.idled_out(at(59)));
		assert!(daemon.idled_out(at(60)), "nobody came");
		let _window = join(&mut daemon, 1);
		assert!(!daemon.idled_out(at(61)), "a window is attached");
		daemon.note(Note::Gone(1));
		assert!(!daemon.idled_out(at(62)));
		assert!(!daemon.idled_out(at(71)));
		assert!(daemon.idled_out(at(72)), "the window left ten seconds ago");
	}

	/// The tray is the daemon's face, not a reason for it to stay: its
	/// helper attached is neither the first client a fresh daemon waits for
	/// nor one that keeps it from idling out; a running program does, as
	/// ever.
	#[test]
	fn a_daemon_idles_out_with_only_its_tray_attached_unless_a_program_runs() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let hello = |kind| Request::Hello {
			version: wire::VERSION,
			identity: None,
			kind,
			window: String::new(),
			fresh: false,
		};
		let start = Instant::now();
		let at = |secs| start + Duration::from_secs(secs);
		let _tray = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(ClientKind::Tray)));
		assert!(!daemon.idled_out(at(0)));
		assert!(!daemon.idled_out(at(59)), "the first window may still be starting");
		assert!(daemon.idled_out(at(60)), "only the tray came");

		fed_pane(&mut daemon, 7, "");
		assert!(!daemon.idled_out(at(61)));
		assert!(!daemon.idled_out(at(600)), "a program runs");
		daemon.panes.remove(&7);

		let _window = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(ClientKind::Window)));
		assert!(!daemon.idled_out(at(601)), "a window is attached");
		daemon.note(Note::Gone(2));
		assert!(!daemon.idled_out(at(602)));
		assert!(!daemon.idled_out(at(611)));
		assert!(daemon.idled_out(at(612)), "the tray holds nothing once the window left");
	}

	#[test]
	fn a_client_keeps_at_most_eight_file_trees_until_it_closes_them_or_leaves() {
		let tmp = tempfile::tempdir().expect("tmp");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let rx = join(&mut daemon, 1);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		daemon.note(Note::Request(1, hello));
		heard(&rx);
		let root = tmp.path().to_path_buf();
		let open = |id| {
			let request = fs::Request::Open { root: root.clone(), opts: fs::Opts::default() };
			Note::Request(1, Request::Fs { id, request })
		};
		for id in 1..=9 {
			daemon.note(open(id));
		}
		assert_eq!(daemon.clients[&1].fs.len(), MAX_TREES);
		let refused = heard(&rx);
		assert!(
			matches!(&refused[..], [Reply::Fs {
				id:    9,
				event: fs::Event::Opened { error: Some(_), .. },
			}]),
			"the ninth is refused at once: {refused:?}"
		);
		// The others answer once their engines nudge the loop.
		let mut opened = std::collections::BTreeSet::new();
		let deadline = Instant::now() + Duration::from_secs(10);
		while opened.len() < MAX_TREES && Instant::now() < deadline {
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
			for reply in heard(&rx) {
				if let Reply::Fs { id, event: fs::Event::Opened { error: None, .. } } = reply {
					opened.insert(id);
				}
			}
		}
		assert_eq!(opened, (1..=8).collect(), "every tree opened");
		daemon.note(Note::Request(1, Request::Fs { id: 1, request: fs::Request::Close }));
		assert_eq!(daemon.clients[&1].fs.len(), MAX_TREES - 1, "closing ends the engine");
		daemon.note(open(9));
		assert!(daemon.clients[&1].fs.contains_key(&9), "a closed tree frees its place");
		daemon.note(Note::Gone(1));
		assert!(daemon.clients.is_empty());
	}

	#[test]
	fn a_git_result_too_large_for_a_frame_fails_under_its_ticket() {
		use stencil_git::{ops::Op, worker::Event as GitEvent};

		use super::super::git::GitReply;

		let decode = |json: &str| match serde_json::from_str::<GitReply>(json) {
			Ok(GitReply::Event { ticket, event }) => (ticket, event),
			other => panic!("{other:?}"),
		};
		let patch = |text: &str| GitReply::Event {
			ticket: 7,
			event:  GitEvent::Patch {
				scope:  stencil_git::model::Scope::Staged,
				text:   text.into(),
				agents: None,
			},
		};
		let small = git_json(1, &patch("x"), 1024).expect("sent");
		assert!(matches!(decode(&small), (7, GitEvent::Patch { .. })));
		let big = "x".repeat(4096);
		let (ticket, event) = decode(&git_json(1, &patch(&big), 1024).expect("sent"));
		assert_eq!(ticket, 7, "the failure answers the same ask");
		assert!(matches!(event, GitEvent::Failed { .. }), "{event:?}");
		// An operation's answer stays a `Done`, so its spinner stops.
		let done = GitReply::Event {
			ticket: 8,
			event:  GitEvent::Done { op: Op::StageAll, result: Err(big) },
		};
		let (ticket, event) = decode(&git_json(1, &done, 1024).expect("sent"));
		assert_eq!(ticket, 8);
		assert!(
			matches!(&event, GitEvent::Done { op: Op::StageAll, result: Err(e) } if e.len() < 100),
			"{event:?}"
		);
	}

	#[test]
	fn a_git_session_finds_and_opens_a_repository_on_the_daemons_machine() {
		use stencil_git::{GitConfig, worker::Event as GitEvent};

		use super::super::git::{GitReply, GitRequest};

		let tmp = tempfile::tempdir().expect("tmp");
		let git = |args: &[&str]| {
			let out = std::process::Command::new("git")
				.args(args)
				.current_dir(tmp.path())
				.output()
				.expect("git runs");
			assert!(out.status.success(), "git {args:?}");
		};
		git(&["init", "-q"]);
		git(&["config", "user.email", "t@example.com"]);
		git(&["config", "user.name", "T"]);
		std::fs::write(tmp.path().join("a.txt"), "a").expect("write");
		git(&["add", "a.txt"]);
		git(&["commit", "-qm", "first"]);
		git(&["commit", "-q", "--allow-empty", "-m", "second"]);
		let root = std::fs::canonicalize(tmp.path()).expect("canonical");

		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let rx = join(&mut daemon, 1);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		daemon.note(Note::Request(1, hello));
		heard(&rx);
		let send = |daemon: &mut Daemon, id, request: &GitRequest| {
			let json = serde_json::to_string(request).expect("encode");
			daemon.note(Note::Request(1, Request::Git { id, json }));
		};
		let config = GitConfig::default();
		let dir = stencil_files::proto::path_string(tmp.path());
		send(&mut daemon, 1, &GitRequest::Find { dir, config: config.clone() });
		let root_string = stencil_files::proto::path_string(&root);
		// A reopened engine keeps the history its view paged in.
		let open = GitRequest::Open { root: root_string.clone(), config, ticket: 7, limit: 1 };
		send(&mut daemon, 2, &open);
		assert_eq!(daemon.clients[&1].gits.len(), 1);

		let (mut found, mut snapshot) = (None, false);
		let deadline = Instant::now() + Duration::from_secs(20);
		while (found.is_none() || !snapshot) && Instant::now() < deadline {
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
			for reply in heard(&rx) {
				let Reply::Git { id, json } = reply else {
					continue;
				};
				match serde_json::from_str::<GitReply>(&json).expect("decode") {
					GitReply::Found(root) => found = Some((id, root)),
					GitReply::Event { ticket: 7, event: GitEvent::Snapshot(snap) } => {
						assert_eq!(id, 2);
						if !snap.provisional {
							assert_eq!(snap.commits.len(), 1, "the open reads `limit` commits");
							assert!(snap.has_more);
							snapshot = true;
						}
					},
					_ => {},
				}
			}
		}
		assert_eq!(found, Some((1, Ok(root_string))), "find answers with the root");
		assert!(snapshot, "the open ticket gets a snapshot");
		send(&mut daemon, 2, &GitRequest::Close);
		assert!(daemon.clients[&1].gits.is_empty(), "closing ends the engine");
		daemon.note(Note::Gone(1));
	}

	#[test]
	fn a_vitals_session_sends_the_machines_meters_not_its_processes() {
		use super::super::procs::{ProcsReply, ProcsRequest};

		let (mut daemon, wakeup, rx) = git_daemon();
		let send = |daemon: &mut Daemon, request: &ProcsRequest| {
			let json = serde_json::to_string(request).expect("encode");
			daemon.note(Note::Request(1, Request::Procs { id: 3, json }));
		};
		send(&mut daemon, &ProcsRequest::Vitals { on: true, every_ms: 100 });
		let mut vitals = None;
		let deadline = Instant::now() + Duration::from_secs(20);
		while vitals.is_none() && Instant::now() < deadline {
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
			for reply in heard(&rx) {
				let Reply::Procs { id: 3, json } = reply else {
					continue;
				};
				match serde_json::from_str::<ProcsReply>(&json).expect("decode") {
					ProcsReply::Vitals(sample) => vitals = Some(sample),
					other => panic!("a vitals session sent {other:?}"),
				}
			}
		}
		let vitals = vitals.expect("a vitals sample arrives");
		assert!(vitals.cores > 0 && vitals.memory_total > 0, "{vitals:?}");
		send(&mut daemon, &ProcsRequest::Close);
		assert!(daemon.clients[&1].procs.is_empty(), "closing ends the sampler");
		daemon.note(Note::Gone(1));
	}

	/// A daemon with window 1 joined, its notes' receiver and its frames.
	fn git_daemon() -> (Daemon, Wakeup, Frames) {
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let rx = join(&mut daemon, 1);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		daemon.note(Note::Request(1, hello));
		heard(&rx);
		(daemon, wakeup, rx)
	}

	/// Sends window 1's git session `id` `request`.
	fn send_git_request(daemon: &mut Daemon, id: u64, request: &super::super::git::GitRequest) {
		let json = serde_json::to_string(request).expect("encode");
		daemon.note(Note::Request(1, Request::Git { id, json }));
	}

	/// Applies the daemon's notes until a git reply `pick` takes arrives.
	fn git_reply<T>(
		daemon: &mut Daemon,
		wakeup: &Wakeup,
		rx: &Frames,
		mut pick: impl FnMut(u64, super::super::git::GitReply) -> Option<T>,
	) -> T {
		let deadline = Instant::now() + Duration::from_secs(20);
		while Instant::now() < deadline {
			for reply in heard(rx) {
				let Reply::Git { id, json } = reply else {
					continue;
				};
				if let Some(picked) = pick(id, serde_json::from_str(&json).expect("decode")) {
					return picked;
				}
			}
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
		}
		panic!("no such git reply");
	}

	#[test]
	fn a_git_session_creates_repositories_on_the_daemons_machine_two_at_a_time() {
		use stencil_git::GitConfig;

		use super::super::git::{Create, GitReply, GitRequest};

		let tmp = tempfile::tempdir().expect("tmp");
		let (mut daemon, wakeup, rx) = git_daemon();
		let dir = tmp.path().join("made");
		let init = GitRequest::Create {
			how:    Create::Init {
				dir:    stencil_files::proto::path_string(&dir),
				branch: String::from("main"),
			},
			config: GitConfig::default(),
		};

		// Two creates already running: a third is refused at once.
		daemon.clients[&1]
			.finds
			.creating
			.store(MAX_GIT_CREATES, Ordering::Relaxed);
		send_git_request(&mut daemon, 4, &init);
		let refused = git_reply(&mut daemon, &wakeup, &rx, |id, reply| match reply {
			GitReply::Created(created) => Some((id, created)),
			_ => None,
		});
		assert!(matches!(&refused, (4, Err(why)) if why.starts_with("Too many")), "{refused:?}");
		assert!(!dir.exists(), "nothing was made");

		daemon.clients[&1]
			.finds
			.creating
			.store(0, Ordering::Relaxed);
		send_git_request(&mut daemon, 5, &init);
		let created = git_reply(&mut daemon, &wakeup, &rx, |id, reply| match reply {
			GitReply::Created(created) => Some((id, created)),
			_ => None,
		});
		let root = std::fs::canonicalize(&dir).expect("made");
		assert_eq!(created, (5, Ok(stencil_files::proto::path_string(&root))));
		assert!(root.join(".git").exists(), "a repository");
		assert_eq!(daemon.clients[&1].finds.creating.load(Ordering::Relaxed), 0);
		daemon.note(Note::Gone(1));
	}

	#[test]
	fn a_git_session_reads_ai_staging_units_on_the_daemons_machine() {
		use stencil_git::{
			GitConfig,
			ai_stage::UnitKind,
			worker::{Event as GitEvent, Job},
		};

		use super::super::git::{GitReply, GitRequest};

		let tmp = tempfile::tempdir().expect("tmp");
		let git = |args: &[&str]| {
			let out = std::process::Command::new("git")
				.args(args)
				.current_dir(tmp.path())
				.output()
				.expect("git runs");
			assert!(out.status.success(), "git {args:?}");
		};
		git(&["init", "-q"]);
		git(&["config", "user.email", "t@example.com"]);
		git(&["config", "user.name", "T"]);
		std::fs::write(tmp.path().join("a.txt"), "one\ntwo\n").expect("write");
		git(&["add", "a.txt"]);
		git(&["commit", "-qm", "first"]);
		std::fs::write(tmp.path().join("a.txt"), "one\nTWO\n").expect("write");
		std::fs::write(tmp.path().join("n.txt"), "new\n").expect("write");
		let root = std::fs::canonicalize(tmp.path()).expect("canonical");

		let (mut daemon, wakeup, rx) = git_daemon();
		let root = stencil_files::proto::path_string(&root);
		let config = GitConfig::default();
		send_git_request(&mut daemon, 2, &GitRequest::Open { root, config, ticket: 1, limit: 10 });
		let job = Job::StageUnits {
			tracked:   vec![String::from("a.txt")],
			untracked: vec![String::from("n.txt")],
		};
		send_git_request(&mut daemon, 2, &GitRequest::Job { ticket: 2, job });
		let units = git_reply(&mut daemon, &wakeup, &rx, |id, reply| match reply {
			GitReply::Event { ticket: 2, event: GitEvent::StageUnits(units) } => {
				assert_eq!(id, 2);
				Some(units)
			},
			_ => None,
		})
		.expect("units");
		assert_eq!(units.paths, ["a.txt", "n.txt"]);
		let kinds: Vec<_> = units
			.units
			.iter()
			.map(|u| (u.path.as_str(), u.kind))
			.collect();
		assert_eq!(kinds, [("a.txt", UnitKind::Hunk), ("n.txt", UnitKind::NewFile)]);
		assert_eq!(units.units[1].change.as_deref(), Some("new\n"));
		daemon.note(Note::Gone(1));
	}

	#[test]
	fn a_client_keeps_at_most_four_screens_until_it_closes_them_or_leaves() {
		stencil_screen::source::force_synthetic();
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let rx = join(&mut daemon, 1);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		daemon.note(Note::Request(1, hello));
		heard(&rx);
		let ask = |id, request| Note::Request(1, Request::Screen { id, request });
		let open = |id| ask(id, screen::Request::Open(screen::Open::default()));
		// What `id` reports once its engine nudges the loop, until `done`.
		let events = |daemon: &mut Daemon, id: u64, done: &dyn Fn(&screen::Event) -> bool| {
			let mut got = Vec::new();
			let deadline = Instant::now() + Duration::from_secs(10);
			while !got.iter().any(done) {
				assert!(Instant::now() < deadline, "screen {id} reported only {got:?}");
				if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
					daemon.note(note);
				}
				got.extend(heard(&rx).into_iter().filter_map(|reply| match reply {
					Reply::Screen { id: from, event } if from == id => Some(event),
					_ => None,
				}));
			}
			got
		};

		// Nothing but an open starts a session.
		daemon.note(ask(1, screen::Request::Ack(1)));
		assert!(daemon.clients[&1].screens.is_empty(), "an ack opens nothing");
		for id in 1..=5 {
			daemon.note(open(id));
		}
		assert_eq!(daemon.clients[&1].screens.len(), MAX_SCREENS);
		let refused = heard(&rx);
		assert!(
			matches!(&refused[..], [Reply::Screen {
				id:    5,
				event: screen::Event::Failed(Failure { kind: FailureKind::Other, .. }),
			}]),
			"the fifth is refused at once: {refused:?}"
		);

		// A session answers with the host, the start and a whole frame.
		let first = events(&mut daemon, 1, &|e| matches!(e, screen::Event::Frame { .. }));
		let host = first
			.iter()
			.position(|e| matches!(e, screen::Event::Host { .. }));
		let started = first
			.iter()
			.position(|e| matches!(e, screen::Event::Started { .. }));
		let Some(screen::Event::Started { width, height, .. }) = started.map(|at| &first[at]) else {
			panic!("no start before the frame: {first:?}");
		};
		assert!(host < started, "the host comes first: {first:?}");
		let Some(screen::Event::Frame { seq: 1, tiles }) = first.last() else {
			panic!("the first frame is 1: {first:?}");
		};
		let covered: u64 = tiles
			.iter()
			.map(|t| u64::from(t.rect.width) * u64::from(t.rect.height))
			.sum();
		assert_eq!(covered, u64::from(*width) * u64::from(*height), "the first frame covers all");

		// Input reaches the host, whose pattern draws it into another frame.
		daemon.note(ask(1, screen::Request::Ack(1)));
		let (x, y) = (f32::from(u16::try_from(*width / 2).unwrap_or(1)), 2.0);
		for buttons in [stencil_screen::Button::Left.bit(), stencil_screen::Buttons::default()] {
			let mods = stencil_screen::Mods::NONE;
			daemon.note(ask(1, screen::Request::Pointer { x, y, buttons, mods }));
		}
		events(&mut daemon, 1, &|e| matches!(e, screen::Event::Frame { seq: 2.., .. }));

		// Closing ends the session and frees its place; leaving ends the rest.
		daemon.note(ask(1, screen::Request::Close));
		assert_eq!(daemon.clients[&1].screens.len(), MAX_SCREENS - 1, "closing ends it");
		daemon.note(ask(1, screen::Request::Ack(2)));
		assert!(!daemon.clients[&1].screens.contains_key(&1), "a closed session stays closed");
		daemon.note(open(5));
		assert!(daemon.clients[&1].screens.contains_key(&5), "a closed screen frees its place");
		daemon.note(Note::Gone(1));
		assert!(daemon.clients.is_empty());
	}

	#[test]
	fn a_screen_shares_the_graphical_session_a_window_on_this_machine_names() {
		let session: screen::SessionEnv =
			[("WAYLAND_DISPLAY", "wayland-1"), ("XDG_RUNTIME_DIR", "/run/user/1000")]
				.into_iter()
				.collect();
		let named = || {
			screen::Request::Open(screen::Open {
				session: Some(session.clone()),
				..screen::Open::default()
			})
		};
		// This machine's clients are in its graphical sessions; the daemon,
		// started at login before the compositor, may be in none.
		for kind in [ClientKind::Window, ClientKind::Cli] {
			assert_eq!(Daemon::screen_ask(kind, named()), named(), "{kind:?}");
		}
		// Another machine's session is not one of this machine's.
		assert_eq!(
			Daemon::screen_ask(ClientKind::Remote, named()),
			screen::Request::Open(screen::Open::default())
		);
		// A client that names none leaves the daemon's own, and nothing else
		// of a request changes.
		for kind in [ClientKind::Window, ClientKind::Remote] {
			let plain = screen::Request::Open(screen::Open { lossy: true, ..screen::Open::default() });
			assert_eq!(Daemon::screen_ask(kind, plain.clone()), plain);
			assert_eq!(Daemon::screen_ask(kind, screen::Request::Ack(3)), screen::Request::Ack(3));
		}

		// A window's open carrying its session starts the daemon's engine.
		stencil_screen::source::force_synthetic();
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let rx = join(&mut daemon, 1);
		daemon.note(Note::Request(1, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		}));
		heard(&rx);
		daemon.note(Note::Request(1, Request::Screen { id: 1, request: named() }));
		let deadline = Instant::now() + Duration::from_secs(10);
		let mut started = false;
		while !started {
			assert!(Instant::now() < deadline, "the screen never started");
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
			started = heard(&rx).iter().any(|reply| {
				matches!(reply, Reply::Screen { id: 1, event: screen::Event::Started { .. } })
			});
		}
		daemon.note(Note::Gone(1));
	}

	#[test]
	fn the_socket_is_private_and_requests_wait_for_the_hello() {
		let tmp = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(&tmp.path().join("d"));
		let path = socket.clone();
		stencil_thread::Builder::new("test-daemon", stencil_thread::Qos::User)
			.spawn(move || serve(&path))
			.expect("spawn");
		let mut early = connect(&socket);
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			let mode = |p: &Path| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
			assert_eq!(mode(socket.parent().expect("dir")), 0o700, "the directory is private");
			assert_eq!(mode(&socket), 0o600, "the socket is private");
		}
		// `tern whoami` may ask before a hello…
		wire::write_frame(&mut early, &Request::Whoami { pane: 9 }.frame().expect("frame"))
			.expect("write");
		let reply = Reply::decode(Bytes::from(wire::read_frame(&mut early).expect("an answer")))
			.expect("decodes");
		assert!(matches!(reply, Reply::Failed { pane: 9, .. }), "{reply:?}");
		// …but anything else before it drops the connection.
		let spawn = Spawn {
			pane:      1,
			cwd:       String::from("/"),
			program:   String::from("/bin/sh"),
			args:      Vec::new(),
			cols:      80,
			rows:      24,
			theme:     Some(Box::default()),
			keep_open: false,
			prompt:    None,
			plugin:    None,
			limits:    None,
		};
		wire::write_frame(&mut early, &Request::Spawn(spawn).frame().expect("frame")).expect("write");
		assert!(wire::read_frame(&mut early).is_err(), "dropped without an answer");
		let mut window = connect(&socket);
		wire::write_frame(
			&mut window,
			&Request::Hello {
				version:  wire::VERSION,
				identity: None,
				kind:     ClientKind::Window,
				window:   String::new(),
				fresh:    false,
			}
			.frame()
			.expect("frame"),
		)
		.expect("write");
		let welcome = Reply::decode(Bytes::from(wire::read_frame(&mut window).expect("welcome")))
			.expect("decodes");
		assert!(
			matches!(welcome, Reply::Welcome { panes: 0, .. }),
			"the early spawn started nothing: {welcome:?}"
		);
	}

	/// Runs `daemon`'s loop for up to 20 seconds until `done` holds for
	/// what windows `rxs` heard (each window's replies so far).
	#[cfg(unix)]
	fn run_until(
		daemon: &mut Daemon,
		wakeup: &Wakeup,
		rxs: &[&Frames],
		mut done: impl FnMut(&Daemon, &[Vec<Reply>]) -> bool,
	) -> Vec<Vec<Reply>> {
		let mut seen = vec![Vec::new(); rxs.len()];
		let deadline = Instant::now() + Duration::from_secs(20);
		while Instant::now() < deadline {
			if let Ok(note) = wakeup.rx.recv_timeout(Duration::from_millis(50)) {
				daemon.note(note);
			}
			for (seen, rx) in seen.iter_mut().zip(rxs) {
				seen.extend(heard(rx));
			}
			if done(daemon, &seen) {
				return seen;
			}
		}
		panic!("timed out; heard {seen:?}");
	}

	/// A spawn of a running pane's id (a window that took the running pane
	/// for one never started) fails and leaves its program running, still
	/// reading its input; once killed, the id starts a fresh program.
	#[cfg(unix)]
	#[test]
	fn a_spawn_never_replaces_a_running_pane() {
		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let window = join(&mut daemon, 1);
		daemon.note(Note::Request(1, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		}));
		heard(&window);
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/cat"),
			args: Vec::new(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		let pid = |daemon: &Daemon| daemon.panes.get(&pane).and_then(|p| p.term.child_pid());
		daemon.note(Note::Request(1, Request::Spawn(spawn.clone())));
		let first = pid(&daemon).expect("it runs");
		heard(&window);

		daemon.note(Note::Request(1, Request::Spawn(spawn.clone())));
		let replies = heard(&window);
		assert!(
			replies
				.iter()
				.any(|r| matches!(r, Reply::Failed { pane: p, .. } if *p == pane)),
			"{replies:?}"
		);
		assert_eq!(pid(&daemon), Some(first), "the pane is the one that ran");
		daemon.note(Note::Request(1, Request::Input { pane, bytes: Bytes::from("still\n") }));
		run_until(&mut daemon, &wakeup, &[&window], |_, seen| {
			seen[0].iter().any(|r| {
				matches!(r, Reply::Output { pane: p, bytes, .. } if *p == pane
					&& bytes.array_windows().any(|w| w == b"still"))
			})
		});

		daemon.note(Note::Request(1, Request::Kill { pane }));
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		let second = pid(&daemon).expect("a fresh program runs");
		assert_ne!(second, first);
	}

	/// The values window replies carry for `pane`, oldest first.
	#[cfg(unix)]
	fn values_of(replies: &[Reply], pane: u64) -> Vec<Arc<stencil_term::Values>> {
		replies
			.iter()
			.filter_map(|r| match r {
				Reply::PromptValues { pane: p, values } if *p == pane => Some(Arc::clone(values)),
				_ => None,
			})
			.collect()
	}

	#[cfg(unix)]
	#[test]
	fn windows_get_the_images_they_take_apart_and_older_ones_the_raw_output() {
		use sha2::{Digest as _, Sha256};
		use stencil_encoding::{
			base64::{Engine as _, STANDARD},
			hex,
		};

		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let hello = |version| Request::Hello {
			version,
			identity: None,
			kind: ClientKind::Window,
			window: String::new(),
			fresh: false,
		};
		let (new, old) = (join(&mut daemon, 1), join(&mut daemon, 2));
		let blobbed = join(&mut daemon, 3);
		daemon.note(Note::Request(1, hello(wire::VERSION)));
		daemon.note(Note::Request(2, hello(wire::BLOB_LEVEL - 1)));
		daemon.note(Note::Request(3, hello(wire::IMAGE_LEVEL - 1)));
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          false,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       false,
		}));
		heard(&new);
		heard(&old);
		heard(&blobbed);
		// A program printing its blob folder around an image it sends inline,
		// and a kitty graphics image in two chunks.
		let image = b"\x89PNG\r\n\x1a\nnot really a picture".to_vec();
		let id = hex::encode(&Sha256::digest(&image));
		let b64 = STANDARD.encode(&image);
		let blob = format!("\x1b_tsp;b;mime=image/png;{b64}\x1b\\");
		let rgb = STANDARD.encode([255, 0, 0, 0, 0, 255]);
		let (first, rest) = rgb.split_at(4);
		let kitty = format!("\x1b_Ga=T,f=24,s=2,v=1,i=9,q=2,m=1;{first}\x1b\\\x1b_Gm=0;{rest}\x1b\\");
		let pane = 5;
		let script = r#"printf 'dir=[%s] %s%s done' "$TERN_BLOB_DIR" "$1" "$2"; sleep 30"#;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", script, "sh", &blob, &kitty]
				.map(String::from)
				.to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
		let output = |replies: &[Reply]| -> Vec<u8> {
			replies
				.iter()
				.filter_map(|r| match r {
					Reply::Output { pane: p, bytes, .. } if *p == pane => Some(bytes.to_vec()),
					_ => None,
				})
				.flatten()
				.collect()
		};
		let seen = run_until(&mut daemon, &wakeup, &[&new, &old, &blobbed], |_, seen| {
			seen.iter().all(|replies| has(&output(replies), b" done"))
		});
		let (dir_env, dir) = profile::blob_dir_var();
		assert_eq!(dir_env, "TERN_BLOB_DIR");
		assert!(dir.is_empty() || Path::new(&dir).is_dir(), "the folder is made: {dir}");
		let printed = format!("dir=[{dir}] ");
		let blobs = |replies: &[Reply]| -> Vec<usize> {
			replies
				.iter()
				.enumerate()
				.filter(|(_, r)| matches!(r, Reply::Blob { .. }))
				.map(|(at, _)| at)
				.collect()
		};

		// A current window gets the images once, before the output they were
		// left out of.
		let (current, older, blob_level) = (&seen[0], &seen[1], &seen[2]);
		let [at] = blobs(current)[..] else {
			panic!("one blob: {current:?}");
		};
		let sent = Reply::Blob {
			pane,
			id: id.clone(),
			mime: String::from("image/png"),
			bytes: Bytes::from(image),
		};
		assert_eq!(current[at], sent);
		let done = current
			.iter()
			.position(|r| matches!(r, Reply::Output { bytes, .. } if has(bytes, b" done")))
			.expect("the end");
		assert!(at < done, "{current:?}");
		let text = output(current);
		assert!(has(&text, printed.as_bytes()), "{}", String::from_utf8_lossy(&text));
		assert!(!has(&text, b"tsp;b;"), "{}", String::from_utf8_lossy(&text));
		let images: Vec<(usize, &Reply)> = current
			.iter()
			.enumerate()
			.filter(|(_, r)| matches!(r, Reply::Image { .. }))
			.collect();
		let [(at, image)] = images[..] else {
			panic!("one image: {current:?}");
		};
		assert_eq!(*image, Reply::Image {
			pane,
			serial: 0,
			command: Bytes::from_static(b"a=T,f=24,s=2,v=1,i=9,q=2,m=1"),
			width: 2,
			height: 1,
			opaque: true,
			pixels: Bytes::from_static(&[255, 0, 0, 255, 0, 0, 255, 255]),
		});
		assert!(at < done, "{current:?}");
		let reference = format!("{printed}\x1b_tern;img;0\x1b\\ done");
		assert!(has(&text, reference.as_bytes()), "{}", String::from_utf8_lossy(&text));

		// A window at the blob level gets the blob alone, the kitty image in
		// its output.
		assert_eq!(blobs(blob_level).len(), 1, "{blob_level:?}");
		assert!(!blob_level.iter().any(|r| matches!(r, Reply::Image { .. })), "{blob_level:?}");
		let text = output(blob_level);
		assert!(has(&text, format!("{printed}{kitty} done").as_bytes()), "{text:?}");

		// An older window gets neither, the output as the program wrote it.
		assert!(blobs(older).is_empty(), "{older:?}");
		assert!(!older.iter().any(|r| matches!(r, Reply::Image { .. })), "{older:?}");
		let text = output(older);
		assert!(has(&text, format!("{printed}{blob}{kitty} done").as_bytes()), "{text:?}");

		// A window whose mirror lacks a blob the pane's documents name asks
		// for it: it alone gets what the pane holds, nothing for the rest.
		let unknown = "0".repeat(64);
		daemon.note(Note::Request(1, Request::Blobs { pane, ids: vec![id, unknown] }));
		let blobs_of = |rx: &Frames| -> Vec<Reply> {
			heard(rx)
				.into_iter()
				.filter(|r| matches!(r, Reply::Blob { .. }))
				.collect()
		};
		assert_eq!(blobs_of(&new), [sent]);
		assert!(blobs_of(&old).is_empty() && blobs_of(&blobbed).is_empty());
		daemon.note(Note::Request(1, Request::Blobs { pane: pane + 1, ids: Vec::new() }));
		assert!(blobs_of(&new).is_empty(), "no such pane");

		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	#[cfg(unix)]
	#[test]
	fn a_password_prompt_at_the_end_of_a_long_burst_reaches_the_windows() {
		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let window = join(&mut daemon, 1);
		daemon.note(Note::Request(1, Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		}));
		heard(&window);
		// Two queues' worth of output, then a password prompt.
		let script = "head -c 2097152 /dev/zero | tr '\\0' x; stty -echo; printf PW; read l";
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", script].map(String::from).to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		// `run_until` skips the loop's periodic poll: only the batch that
		// ended the output can have asked.
		run_until(&mut daemon, &wakeup, &[&window], |_, seen| {
			seen[0].contains(&Reply::PasswordInput { pane, on: true })
		});
		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	#[cfg(unix)]
	#[test]
	fn a_window_attaching_gets_a_quiet_programs_timers_as_they_are_now() {
		use serde_json::Value;
		use stencil_term::{Config, Screen};

		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let hello = || Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello()));
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          false,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       false,
		}));
		heard(&first);
		// A program starts a timer, then prints nothing more.
		let open = "\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"inline\"}\x1b\\";
		let frame = concat!(
			"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":1,\"ops\":[",
			"[\"add\",\"main\",\"s1\",null,{\"id\":\"main\",\"k\":\"col\"}],",
			"[\"add\",\"t\",\"main\",null,{\"id\":\"t\",\"k\":\"elapsed\",\"p\":{\"age\":0}}]",
			"]}\x1b\\",
		);
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", r#"printf '%s%s done' "$1" "$2"; sleep 30"#, "sh", open, frame]
				.map(String::from)
				.to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		run_until(&mut daemon, &wakeup, &[&first], |_, seen| {
			seen[0].iter().any(|r| {
				matches!(r, Reply::Output { pane: p, bytes, .. } if *p == pane
					&& bytes.array_windows().any(|w| w == b" done"))
			})
		});
		thread::sleep(Duration::from_millis(400));
		// A window attaching now (Tern relaunched) gets the timer 400 ms on,
		// not as it stood at the program's last output.
		let second = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello()));
		daemon.note(Note::Request(2, Request::Sync { pane, epoch: 0, have: None }));
		let bytes = heard(&second)
			.into_iter()
			.find_map(|r| match r {
				Reply::Snapshot { pane: p, screen, .. } if p == pane => Some(screen),
				_ => None,
			})
			.expect("the pane's screen");
		let screen = Screen::restore(&bytes, Config::default()).expect("restores");
		let age = screen
			.surfaces()
			.iter()
			.find(|s| s.id() == "s1")
			.and_then(|s| s.doc().get("t"))
			.and_then(|t| t.props().get("age").and_then(Value::as_f64))
			.expect("the timer's age");
		assert!(age >= 400.0, "the timer restarted at {age} ms");
		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	#[cfg(unix)]
	#[test]
	fn an_older_network_window_gets_a_large_screen_bare_first_then_whole() {
		use stencil_term::{Config, Screen};

		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let chain = Identity::chain(
			Vec::new(),
			Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
		);
		let hello = |version| Request::Hello {
			version,
			identity: Some(chain.clone()),
			kind: ClientKind::Window,
			window: String::new(),
			fresh: false,
		};
		let first = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello(wire::VERSION)));
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          false,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       false,
		}));
		heard(&first);
		// A surface holding more than a grid ever does (an omp chat).
		let open = "\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\"}\x1b\\";
		let text = "x".repeat(BARE_OVER * 2);
		let frame = format!(
			"\x1b_tsp;f;{{\"sf\":\"s1\",\"s\":1,\"ops\":[[\"add\",\"main\",\"s1\",null,{{\"id\":\"\
			 main\",\"k\":\"text\",\"p\":{{\"text\":\"{text}\"}}}}]]}}\x1b\\"
		);
		// From a file: Linux caps one argument at 128 KiB (`MAX_ARG_STRLEN`).
		let output = run.path().join("output").to_string_lossy().into_owned();
		std::fs::write(&output, format!("{open}{frame}")).expect("output");
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", r#"cat "$1"; sleep 30"#, "sh", &output]
				.map(String::from)
				.to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		run_until(&mut daemon, &wakeup, &[], |daemon, _| {
			let screen = daemon.panes[&pane].term.screen();
			screen
				.surfaces()
				.iter()
				.any(|s| s.id() == "s1" && s.doc().get("main").is_some())
		});
		let surfaced = |bytes: &Bytes| {
			let screen = Screen::restore(bytes, Config::default()).expect("restores");
			screen.surfaces().iter().any(|s| s.id() == "s1")
		};
		// What each frame is and how big, for a failure to show.
		let sizes = |frames: &[Reply]| -> Vec<(&'static str, usize)> {
			frames
				.iter()
				.map(|r| match r {
					Reply::Snapshot { screen, .. } => ("snapshot", screen.len()),
					Reply::History { bytes, .. } => ("history", bytes.len()),
					_ => ("other", 0),
				})
				.collect()
		};
		// The pane's frames, in the order they go out (one stream per pane).
		let mine = |replies: Vec<Reply>| -> Vec<Reply> {
			replies
				.into_iter()
				.filter(|r| matches!(r, Reply::Snapshot { pane: p, .. } | Reply::History { pane: p, .. } if *p == pane))
				.collect()
		};

		// An older one waits for every screen: it gets this one small first,
		// then whole, its scrollback behind both.
		let older = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello(wire::LATE_SNAPSHOTS - 1)));
		let frames = mine(heard(&older));
		let [
			Reply::Snapshot { screen: bare, .. },
			Reply::Snapshot { screen: whole, .. },
			Reply::History { .. },
		] = &frames[..]
		else {
			panic!("bare, whole, then scrollback: {:?}", sizes(&frames));
		};
		assert!(bare.len() < BARE_OVER && !surfaced(bare), "bare: {} B", bare.len());
		assert!(surfaced(whole), "the whole screen carries the surface");

		// A later one still pushed screens takes them as they come: only the
		// whole one.
		let current = join(&mut daemon, 3);
		daemon.note(Note::Request(3, hello(wire::PULL_LEVEL - 1)));
		let frames = mine(heard(&current));
		let [Reply::Snapshot { screen, .. }, Reply::History { .. }] = &frames[..] else {
			panic!("one screen, then scrollback: {:?}", sizes(&frames));
		};
		assert!(surfaced(screen));
		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	#[cfg(unix)]
	#[test]
	fn a_preset_panes_bar_is_computed_by_the_daemon_and_reaches_every_window_and_new_configs() {
		use stencil_term::{Layout, PromptConfig};

		let tmp = tempfile::tempdir().expect("tmp");
		let git = |args: &[&str]| {
			let out = std::process::Command::new("git")
				.args(args)
				.current_dir(tmp.path())
				.output()
				.expect("git runs");
			assert!(out.status.success(), "git {args:?}");
		};
		git(&["init", "-q", "-b", "trunk"]);
		let root = std::fs::canonicalize(tmp.path()).expect("canonical");

		let run = tempfile::tempdir().expect("run dir");
		let socket = run.path().join("daemon.sock");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&socket, Store::new(None), notes);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		let (spawner, mirror) = (join(&mut daemon, 1), join(&mut daemon, 2));
		daemon.note(Note::Request(1, hello.clone()));
		daemon.note(Note::Request(2, hello));
		let lean = PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() };
		daemon.note(Note::Request(1, Request::PromptConfig(lean.clone())));
		heard(&spawner);
		heard(&mirror);
		// A "shell" reporting its state at its prompt, as a preset's does.
		let state = stencil_term::ShellState {
			env: [
				(String::from("PATH"), std::env::var("PATH").unwrap_or_default()),
				(String::from("HOME"), String::from("/nonexistent-home")),
			]
			.into(),
			..Default::default()
		};
		let json = serde_json::to_string(&state).expect("state JSON");
		let prompt = format!("\x1b_npp;s;{json}\x1b\\\x1b]133;A\x07");
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: root.to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", r#"printf '%s' "$1"; sleep 30"#, "sh", &prompt]
				.map(String::from)
				.to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: Some(PromptStyle::Lean),
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		assert!(daemon.prompts.tracks(pane), "a preset's pane is computed");
		assert_eq!(daemon.panes[&pane].term.screen().prompt_config().style, PromptStyle::Lean);
		// Its shell follows its control file.
		let control = prompt::control_dir(&socket).join(pane.to_string());
		let says = || std::fs::read_to_string(&control).unwrap_or_default();
		let line = crate::session::prompt::control_line;
		assert_eq!(says(), line(&lean));

		// The branch, computed off the loop, reaches both windows and the
		// daemon's own screen, whose live bar draws from it.
		let on_trunk =
			|v: &stencil_term::Values| v.core.vcs.as_ref().is_some_and(|vcs| vcs.branch == "trunk");
		let seen = run_until(&mut daemon, &wakeup, &[&spawner, &mirror], |daemon, seen| {
			let bar_on_trunk = daemon.panes[&pane]
				.term
				.screen()
				.prompt_bars()
				.iter()
				.any(|(_, bar)| bar.live() && bar.bar.json().contains("\"trunk\""));
			bar_on_trunk
				&& seen
					.iter()
					.all(|replies| values_of(replies, pane).iter().any(|v| on_trunk(v)))
		});
		// Computed for the pane's directory.
		let computed = values_of(&seen[0], pane);
		assert!(
			computed
				.iter()
				.filter(|v| on_trunk(v))
				.all(|v| v.cwd == root.to_string_lossy()),
			"{computed:?}"
		);

		// A new layout reaches the existing pane: its screen, the engine
		// (which computes the time now) and every window.
		let layout = Layout { left: vec![String::from("dir")], right: vec![String::from("time")] };
		let mut config = lean;
		config.parts.layout = Some(layout);
		daemon.note(Note::Request(1, Request::PromptConfig(config.clone())));
		assert_eq!(*daemon.panes[&pane].term.screen().prompt_config(), config);
		let seen = run_until(&mut daemon, &wakeup, &[&spawner, &mirror], |_, seen| {
			seen.iter().all(|replies| {
				values_of(replies, pane)
					.iter()
					.any(|v| !v.core.time.is_empty())
			})
		});
		for replies in &seen {
			assert!(
				replies.contains(&Reply::PromptConfig { pane, config: config.clone() }),
				"{replies:?}"
			);
		}
		// The same config again changes nothing.
		daemon.note(Note::Request(1, Request::PromptConfig(config.clone())));
		assert!(
			!heard(&mirror)
				.iter()
				.any(|r| matches!(r, Reply::PromptConfig { .. }))
		);

		// A preview shows on the pane (any style, whatever its shell started
		// with) and every window until it ends, without becoming the config.
		for style in [PromptStyle::Rainbow, PromptStyle::Imported] {
			let preview = PromptConfig { style, ..config.clone() };
			daemon.note(Note::Request(1, Request::PromptPreview(Some(preview.clone()))));
			assert_eq!(*daemon.panes[&pane].term.screen().prompt_config(), preview);
			assert_eq!(says(), line(&preview));
			assert!(heard(&mirror).contains(&Reply::PromptConfig { pane, config: preview }));
		}
		daemon.note(Note::Request(1, Request::PromptPreview(None)));
		assert_eq!(*daemon.panes[&pane].term.screen().prompt_config(), config);
		assert_eq!(says(), line(&config));
		assert!(heard(&mirror).contains(&Reply::PromptConfig { pane, config: config.clone() }));
		// A part that widens the prompt reaches the shell's next prompt.
		let mut wide = config.clone();
		wide.parts.char =
			Some(stencil_term::prompt_bar::design::PromptChar::custom("λλ").expect("two columns"));
		daemon.note(Note::Request(1, Request::PromptPreview(Some(wide.clone()))));
		assert_eq!(says(), format!("lean\t{}\n", wide.prompt_columns()));
		daemon.note(Note::Request(1, Request::PromptPreview(None)));
		// A commit ends a preview and is what the pane restarts with.
		let rainbow = PromptConfig { style: PromptStyle::Rainbow, ..config };
		daemon.note(Note::Request(1, Request::PromptPreview(Some(rainbow.clone()))));
		daemon.note(Note::Request(1, Request::PromptConfig(rainbow.clone())));
		assert!(daemon.preview.is_none());
		assert_eq!(daemon.panes[&pane].prompt, Some(PromptStyle::Rainbow));
		assert_eq!(says(), line(&rainbow));

		// A pane that ends stops being computed, and its control file goes.
		daemon.note(Note::Request(1, Request::Kill { pane }));
		assert!(!daemon.prompts.tracks(pane));
		assert!(!control.exists());
	}

	#[test]
	fn a_network_window_leaves_the_looks_to_this_machines_window() {
		use stencil_term::PromptConfig;

		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let chain = Identity::chain(
			Vec::new(),
			Hop::new("SHA256:k", Method::SshKey, "100.64.0.2", "server", "me"),
		);
		let hello = |identity| Request::Hello {
			version: wire::VERSION,
			identity,
			kind: ClientKind::Window,
			window: String::new(),
			fresh: false,
		};
		let (_local, _phone) = (join(&mut daemon, 1), join(&mut daemon, 2));
		daemon.note(Note::Request(1, hello(None)));
		daemon.note(Note::Request(2, hello(Some(chain))));
		let lean = PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() };
		daemon.note(Note::Request(1, Request::PromptConfig(lean.clone())));
		daemon.note(Note::Request(1, Request::Scrollback { lines: 5_000 }));

		// The phone attaching says its own (the defaults): this machine's
		// window's stay.
		daemon.note(Note::Request(2, Request::PromptConfig(PromptConfig::default())));
		daemon.note(Note::Request(2, Request::PromptPreview(Some(PromptConfig::default()))));
		daemon.note(Note::Request(2, Request::Scrollback { lines: 100 }));
		assert_eq!(daemon.prompt, lean);
		assert!(daemon.preview.is_none());
		assert_eq!(daemon.scrollback, 5_000);

		// Once no window of this machine is attached, the phone's apply.
		daemon.note(Note::Gone(1));
		daemon.note(Note::Request(2, Request::PromptConfig(PromptConfig::default())));
		daemon.note(Note::Request(2, Request::Scrollback { lines: 100 }));
		assert_eq!(daemon.prompt, PromptConfig::default());
		assert_eq!(daemon.scrollback, 100);
	}

	#[cfg(unix)]
	#[test]
	fn a_pane_two_windows_show_takes_one_windows_size_and_its_surface_hears_only_that() {
		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let hello = Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		};
		let (_one, _two) = (join(&mut daemon, 1), join(&mut daemon, 2));
		daemon.note(Note::Request(1, hello.clone()));
		daemon.note(Note::Request(2, hello));
		// A program with a surface open that keeps what it reads.
		let heard_at = run.path().join("heard");
		let open = "\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"screen\"}\x1b\\";
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: [
				"-c",
				r#"stty raw -echo; printf '%s' "$1"; exec cat > "$2""#,
				"sh",
				open,
				&heard_at.to_string_lossy(),
			]
			.map(String::from)
			.to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		run_until(&mut daemon, &wakeup, &[], |daemon, _| {
			daemon.panes[&pane]
				.term
				.screen()
				.surfaces()
				.live()
				.is_some()
		});
		let resize = |daemon: &mut Daemon, from: u64, cols: u16| {
			let (rows, width, height) = (24, cols * 8, 24 * 16);
			daemon.note(Note::Request(from, Request::Resize { pane, cols, rows, width, height }));
		};
		let cols = |daemon: &Daemon| daemon.panes[&pane].term.screen().cols();

		// The first window to size the pane holds its sizes; the other's
		// wait instead of mixing in.
		resize(&mut daemon, 1, 120);
		resize(&mut daemon, 2, 60);
		assert_eq!(cols(&daemon), 120);
		// Focus (or typing) hands them over, at the size that window asked.
		daemon.note(Note::Request(2, Request::Focus));
		assert_eq!(cols(&daemon), 60);
		resize(&mut daemon, 1, 130);
		assert_eq!(cols(&daemon), 60, "the other window's size waits");
		daemon.note(Note::Request(1, Request::Focus));
		assert_eq!(cols(&daemon), 130);
		// The holder leaving hands them back.
		daemon.note(Note::Request(2, Request::Focus));
		assert_eq!(cols(&daemon), 60);
		daemon.note(Note::Gone(2));
		assert_eq!(cols(&daemon), 130);

		// The program's surface heard each width the pane took, in order.
		let deadline = Instant::now() + Duration::from_secs(10);
		let widths = loop {
			let text = std::fs::read_to_string(&heard_at).unwrap_or_default();
			let widths: Vec<u64> = text
				.split("\x1b_tsp;e;")
				.skip(1)
				.filter_map(|event| event.split("\x1b\\").next())
				.filter_map(|json| serde_json::from_str::<serde_json::Value>(json).ok())
				.filter(|event| event["ev"] == "resize")
				.filter_map(|event| event["cols"].as_u64())
				.collect();
			if widths.len() >= 5 || Instant::now() >= deadline {
				break widths;
			}
			thread::sleep(Duration::from_millis(20));
		};
		assert_eq!(widths, [120, 60, 130, 60, 130]);
		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	/// A link to no program, for panes whose output a test writes.
	struct Quiet;

	impl stencil_term::Link for Quiet {
		fn write(&mut self, _: &[u8]) {}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	/// Pane `pane` of window key `window`, 20×4, whose program's output the
	/// test writes ([`written`]).
	pub(super) fn fed_pane(daemon: &mut Daemon, pane: u64, window: &str) {
		let inbox = Inbox::new();
		let term = Terminal::remote(stencil_term::Screen::new(20, 4), Quiet, &inbox);
		daemon.panes.insert(pane, Pane {
			term,
			open: true,
			exited: None,
			identity: daemon.local.clone(),
			cwd: PathBuf::new(),
			program: String::from("test"),
			pixels: (0, 0),
			args: Vec::new(),
			keep_open: false,
			prompt: None,
			wrote_at: Instant::now(),
			window: window.to_owned(),
			handles: HandleTracker::new(),
			typed: None,
			plugin: None,
			inbox: Some(inbox),
			running: None,
			cut_off: None,
			moved_to: None,
			tmux: FollowedTmux::default(),
			password: None,
			shadow: None,
			limits: None,
			seq: 0,
			sent: Replay::default(),
			state_dirty: true,
			persisted: false,
			attention: Attention::new(),
		});
	}

	/// Pane `pane`'s program writes `bytes`, which the daemon tees.
	pub(super) fn written(daemon: &mut Daemon, pane: u64, bytes: &[u8]) {
		if let Some(inbox) = &daemon.panes[&pane].inbox {
			inbox.push(bytes);
		}
		daemon.output(pane);
	}

	/// A link handing what a pane's program is written to the receiver.
	struct Typed(flume::Sender<Vec<u8>>);

	impl stencil_term::Link for Typed {
		fn write(&mut self, bytes: &[u8]) {
			let _ = self.0.send(bytes.to_vec());
		}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	/// The feature lists of the `features` events written to a program
	/// since the last call.
	fn features_told(typed: &flume::Receiver<Vec<u8>>) -> Vec<Vec<String>> {
		let written: Vec<u8> = typed.try_iter().flatten().collect();
		String::from_utf8_lossy(&written)
			.split("\x1b_tsp;e;")
			.skip(1)
			.filter_map(|event| event.split("\x1b\\").next())
			.filter_map(|json| serde_json::from_str::<serde_json::Value>(json).ok())
			.filter(|event| event["ev"] == "features")
			.map(|event| {
				event["features"]
					.as_array()
					.into_iter()
					.flatten()
					.filter_map(|f| f.as_str().map(str::to_owned))
					.collect()
			})
			.collect()
	}

	#[test]
	fn a_window_too_old_for_the_agents_tray_takes_it_from_programs_while_attached() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		let (tx, typed) = flume::unbounded();
		let p = daemon.panes.get_mut(&7).expect("the pane");
		let inbox = p.inbox.clone().expect("its inbox");
		let config = stencil_term::Config { surfaces: true, ..stencil_term::Config::default() };
		let screen = stencil_term::Screen::with_config(80, 24, config);
		p.term = Terminal::remote(screen, Typed(tx), &inbox);
		let window = hello_at(&mut daemon, 1, wire::VERSION);
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          false,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       false,
		}));
		heard(&window);
		// omp opens its session's surface: it listens.
		written(&mut daemon, 7, b"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"inline\"}\x1b\\");
		let tray = |daemon: &Daemon| {
			daemon.panes[&7]
				.term
				.screen()
				.surface_features()
				.contains(&"tray")
		};
		assert!(tray(&daemon));
		assert!(features_told(&typed).is_empty());
		// A phone whose Tern predates the tray attaches through the network
		// service: programs show their running work themselves while it
		// does, as it would draw every tray card as a plain list.
		let phone = join(&mut daemon, 2);
		daemon.note(Note::Request(2, Request::Hello {
			version:  wire::AGENTS_TRAY_LEVEL - 1,
			identity: Some(Identity::chain(
				Vec::new(),
				Hop::new("SHA256:k", Method::Tailscale, "phone", "desk", "me"),
			)),
			kind:     ClientKind::Window,
			window:   String::new(),
			fresh:    false,
		}));
		heard(&phone);
		assert!(!tray(&daemon), "an old window is attached");
		let told = features_told(&typed);
		assert_eq!(told.len(), 1, "{told:?}");
		assert!(!told[0].iter().any(|f| f == "tray"), "{told:?}");
		assert!(told[0].iter().any(|f| f == "pace"), "only the tray goes: {told:?}");
		// The window saying its settings again changes nothing while it is.
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          true,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       false,
		}));
		assert!(!tray(&daemon));
		assert!(features_told(&typed).is_empty());
		// It leaves: the tray comes back.
		daemon.note(Note::Gone(2));
		assert!(tray(&daemon));
		let told = features_told(&typed);
		assert_eq!(told.len(), 1, "{told:?}");
		assert!(told[0].iter().any(|f| f == "tray"), "{told:?}");
		// The window turning the Agents tray off is told by the daemon.
		daemon.note(Note::Request(1, Request::Surfaces {
			enabled:       true,
			dark:          true,
			reduce_motion: false,
			lenses:        false,
			complete:      false,
			hour12:        false,
			fold_lines:    None,
			no_tray:       true,
		}));
		assert!(!tray(&daemon));
		let told = features_told(&typed);
		assert_eq!(told.len(), 1, "{told:?}");
		assert!(!told[0].iter().any(|f| f == "tray"), "{told:?}");
	}

	/// Window `id` of the first key saying hello at protocol level
	/// `version`; its welcome waits on the receiver.
	fn hello_at(daemon: &mut Daemon, id: u64, version: u32) -> Frames {
		let rx = join(daemon, id);
		daemon.note(Note::Request(id, Request::Hello {
			version,
			identity: None,
			kind: ClientKind::Window,
			window: String::new(),
			fresh: false,
		}));
		rx
	}

	/// Client `id` asks to sync pane `pane` from output `have` of run
	/// `epoch`; what it hears.
	fn synced(
		daemon: &mut Daemon,
		rx: &Frames,
		id: u64,
		pane: u64,
		epoch: u64,
		have: Option<u64>,
	) -> Vec<Reply> {
		daemon.note(Note::Request(id, Request::Sync { pane, epoch, have }));
		applied(daemon, rx, id)
	}

	/// Reads replies as a viewer that immediately applies its pane frames.
	fn applied(daemon: &mut Daemon, rx: &Frames, id: u64) -> Vec<Reply> {
		let mut replies = Vec::new();
		for reply in received(rx) {
			match reply {
				Reply::PaneReceipt { pane, bytes } => daemon.pane_credit(id, pane, bytes),
				reply => replies.push(reply),
			}
		}
		replies
	}

	/// The replies on pane `pane`'s stream among `replies`.
	fn of_pane(replies: Vec<Reply>, pane: u64) -> Vec<Reply> {
		replies
			.into_iter()
			.filter(|r| r.route() == Some(Route::Pane(pane)))
			.collect()
	}

	/// The output counts and bytes among `replies`.
	fn outputs(replies: &[Reply]) -> Vec<(u64, Bytes)> {
		replies
			.iter()
			.filter_map(|r| match r {
				Reply::Output { seq, bytes, .. } => Some((*seq, bytes.clone())),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn a_pulling_window_is_welcomed_with_the_panes_and_an_older_one_with_their_screens() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		fed_pane(&mut daemon, 8, "");
		fed_pane(&mut daemon, 9, "other");
		let new = hello_at(&mut daemon, 1, wire::VERSION);
		let replies = heard(&new);
		let [Reply::Welcome { panes: 0, .. }, Reply::Panes { epoch, panes }] = &replies[..] else {
			panic!("welcome, then the panes: {replies:?}");
		};
		assert_eq!((*epoch, &panes[..]), (daemon.epoch, &[7, 8][..]));
		let old = hello_at(&mut daemon, 2, wire::PULL_LEVEL - 1);
		let kinds: Vec<String> = heard(&old)
			.iter()
			.map(|r| match r {
				Reply::Welcome { panes, .. } => format!("welcome {panes}"),
				Reply::Snapshot { pane, .. } => format!("snapshot {pane}"),
				Reply::History { pane, .. } => format!("history {pane}"),
				Reply::PasswordInput { pane, .. } => format!("password {pane}"),
				other => format!("{other:?}"),
			})
			.collect();
		assert_eq!(kinds, [
			"welcome 2",
			"snapshot 7",
			"snapshot 8",
			"history 7",
			"history 8",
			"password 7",
			"password 8"
		]);
		// The older window hears the output, counted; the one that has not
		// synced the pane does not.
		written(&mut daemon, 7, b"hi");
		assert!(heard(&new).is_empty());
		assert_eq!(outputs(&heard(&old)), [(1, Bytes::from_static(b"hi"))]);
	}

	#[test]
	fn a_copy_in_a_pane_reaches_the_clipboard_of_the_window_showing_it() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		let window = hello_at(&mut daemon, 1, wire::VERSION);
		heard(&window);
		let epoch = daemon.epoch;
		synced(&mut daemon, &window, 1, 7, epoch, None);
		// What `tern copy`, and `pbcopy` in a pane opened from another
		// machine, writes; the window's mirror of the pane (wherever the
		// window runs) takes it from the output it is sent.
		let text = "naïve\ttext\nfrom the host";
		written(&mut daemon, 7, &crate::daemon::copy::osc52(text.as_bytes()));
		let inbox = Inbox::new();
		for (_, bytes) in outputs(&heard(&window)) {
			inbox.push(&bytes);
		}
		let mut mirror = Terminal::remote(stencil_term::Screen::new(20, 4), Quiet, &inbox);
		mirror.pump();
		let copies: Vec<_> = mirror
			.events()
			.into_iter()
			.filter_map(|event| match event {
				stencil_term::Event::ClipboardWrite { target, data } => Some((target, data)),
				_ => None,
			})
			.collect();
		let [(stencil_term::ClipboardTarget::Clipboard, data)] = &copies[..] else {
			panic!("one clipboard write: {copies:?}");
		};
		let plain = data.iter().find(|(mime, _)| mime.starts_with("text/plain"));
		assert_eq!(plain.map(|(_, bytes)| &bytes[..]), Some(text.as_bytes()));
	}

	#[test]
	fn a_pulling_window_hears_a_pane_once_synced_and_every_output_counted() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		let new = welcomed(&mut daemon, 1);
		let old = hello_at(&mut daemon, 2, wire::PULL_LEVEL - 1);
		heard(&old);
		written(&mut daemon, 7, b"one\r\n");
		assert!(heard(&new).is_empty());
		let epoch = daemon.epoch;
		let replies = synced(&mut daemon, &new, 1, 7, epoch, None);
		let [
			Reply::Snapshot { pane: 7, screen, .. },
			Reply::PasswordInput { pane: 7, on: false },
			Reply::Synced { pane: 7, seq: 1, lines: 0, replayed: false, gone: false, .. },
		] = &replies[..]
		else {
			panic!("the screen, then in sync after output 1: {replies:?}");
		};
		let screen =
			stencil_term::Screen::restore(screen, stencil_term::Config::default()).expect("restores");
		assert!(screen.scrollback_text().starts_with("one\n"), "{:?}", screen.scrollback_text());
		// An output still inside an APC string tees no bytes yet: a window
		// that pulls hears its count all the same, an older one nothing.
		written(&mut daemon, 7, b"\x1b_X");
		written(&mut daemon, 7, b"\x1b\\two");
		let seen = outputs(&heard(&new));
		assert_eq!(seen.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [2, 3]);
		assert!(seen[0].1.is_empty() && seen[1].1.ends_with(b"two"), "{seen:?}");
		let older = outputs(&heard(&old));
		assert_eq!(older.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [1, 3]);
	}

	#[test]
	fn a_window_resuming_a_pane_gets_again_only_the_output_it_missed() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let first = welcomed(&mut daemon, 1);
		synced(&mut daemon, &first, 1, 7, epoch, None);
		written(&mut daemon, 7, b"one\r\n");
		written(&mut daemon, 7, b"two\r\n");
		let have = outputs(&heard(&first)).last().map(|(seq, _)| *seq);
		assert_eq!(have, Some(2));
		daemon.note(Note::Gone(1));
		written(&mut daemon, 7, b"three\r\n");
		written(&mut daemon, 7, b"four\r\n");
		let again = welcomed(&mut daemon, 2);
		let replies = synced(&mut daemon, &again, 2, 7, epoch, have);
		let [
			Reply::Output { seq: 3, bytes: three, .. },
			Reply::Output { seq: 4, bytes: four, .. },
			Reply::Synced { pane: 7, seq: 4, lines: 0, replayed: true, gone: false, generation: 0 },
		] = &replies[..]
		else {
			panic!("outputs 3 and 4 again, then in sync: {replies:?}");
		};
		assert_eq!((&three[..], &four[..]), (&b"three\r\n"[..], &b"four\r\n"[..]));
		// Nothing missed: in sync at once.
		let replies = synced(&mut daemon, &again, 2, 7, epoch, Some(4));
		assert!(
			matches!(&replies[..], [Reply::Synced { seq: 4, replayed: true, .. }]),
			"{replies:?}"
		);
		// From then on its output comes live.
		written(&mut daemon, 7, b"five");
		assert_eq!(outputs(&heard(&again)), [(5, Bytes::from_static(b"five"))]);
	}

	#[test]
	fn a_resume_takes_the_screen_from_another_run_past_the_count_dropped_or_dearer() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let window = welcomed(&mut daemon, 1);
		written(&mut daemon, 7, b"one\r\n");
		let fresh = |replies: &[Reply]| {
			matches!(replies, [
				Reply::Snapshot { pane: 7, .. },
				Reply::PasswordInput { pane: 7, .. },
				Reply::Synced { pane: 7, replayed: false, gone: false, .. },
			])
		};
		// Another run's count, or one past the pane's.
		for (epoch, have) in [(epoch ^ 1, Some(1)), (epoch, Some(2))] {
			let replies = synced(&mut daemon, &window, 1, 7, epoch, have);
			assert!(fresh(&replies), "{replies:?}");
		}
		// Output the window missed costing more than the screen, which a 20×4
		// grid keeps small.
		let long = |n: usize| format!("{n:04} {}\r\n", "x".repeat(2000));
		for n in 0..64 {
			written(&mut daemon, 7, long(n).as_bytes());
		}
		applied(&mut daemon, &window, 1);
		let kept = daemon.panes[&7].sent.since(1).expect("all kept");
		assert!(kept.iter().map(SharedFrame::len).sum::<usize>() > CHEAP_REPLAY);
		let replies = synced(&mut daemon, &window, 1, 7, epoch, Some(1));
		assert!(fresh(&replies), "{:?}", replies.len());
		// More output than a pane keeps.
		for n in 0..600 {
			written(&mut daemon, 7, long(n).as_bytes());
		}
		applied(&mut daemon, &window, 1);
		assert!(daemon.panes[&7].sent.since(65).is_none(), "the oldest went");
		let replies = synced(&mut daemon, &window, 1, 7, epoch, Some(65));
		assert!(fresh(&replies), "{:?}", replies.len());
	}

	#[test]
	fn an_oversized_image_missed_while_unsynced_requires_a_snapshot() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let window = hello_at(&mut daemon, 1, wire::VERSION);
		heard(&window);
		written(&mut daemon, 7, b"before");
		let image = Reply::Image {
			pane:    7,
			serial:  1,
			command: Bytes::new(),
			width:   512,
			height:  512,
			opaque:  false,
			pixels:  Bytes::from(vec![0; replay::REPLAY_CAP]),
		};
		daemon.tell_pane(7, &image);
		written(&mut daemon, 7, b"after");
		assert!(of_pane(heard(&window), 7).is_empty());
		let replies = synced(&mut daemon, &window, 1, 7, epoch, Some(1));
		assert!(matches!(replies.last(), Some(Reply::Synced { seq: 2, replayed: false, .. })));
		// Too large to replay is not too large to send live.
		daemon.tell_pane(7, &image);
		assert_eq!(heard(&window), [image]);
		assert!(daemon.panes[&7].sent.since(2).is_none());
	}

	#[test]
	fn syncing_a_pane_the_window_may_not_show_finds_it_gone() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "other");
		let window = welcomed(&mut daemon, 1);
		for pane in [7, 8] {
			assert_eq!(synced(&mut daemon, &window, 1, pane, epoch, None), [Reply::Synced {
				pane,
				seq: 0,
				lines: 0,
				replayed: false,
				gone: true,
				generation: 0,
			}]);
		}
		written(&mut daemon, 7, b"hi");
		assert!(heard(&window).is_empty());
	}

	/// A structure naming a pane another window key runs takes it over, as
	/// one window of a process hands a pane to another: the taking key's
	/// windows have it listed and sync its screen, output and all; the
	/// giving key's have it listed no more, find it gone and hear none of
	/// its output; its program runs on.
	#[test]
	fn a_structure_naming_another_keys_pane_takes_it_with_its_screen() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		let hello = |window: &str| Request::Hello {
			version:  wire::VERSION,
			identity: None,
			kind:     ClientKind::Window,
			window:   window.to_owned(),
			fresh:    false,
		};
		let listed = |replies: Vec<Reply>| -> Vec<Vec<u64>> {
			replies
				.into_iter()
				.filter_map(|r| match r {
					Reply::Panes { epoch: run, panes } if run == epoch => Some(panes),
					_ => None,
				})
				.collect()
		};
		fed_pane(&mut daemon, 7, "quick");
		fed_pane(&mut daemon, 8, "main");
		let giver = join(&mut daemon, 1);
		daemon.note(Note::Request(1, hello("quick")));
		let taker = join(&mut daemon, 2);
		daemon.note(Note::Request(2, hello("main")));
		assert_eq!(listed(heard(&giver)), [vec![7]]);
		assert_eq!(listed(heard(&taker)), [vec![8]]);
		synced(&mut daemon, &giver, 1, 7, epoch, None);
		written(&mut daemon, 7, b"kept\r\n");
		assert_eq!(outputs(&heard(&giver)).len(), 1);
		// The giving window publishes itself without the pane (nothing
		// changes hands yet), then the taking one names it.
		daemon.note(Note::Request(1, Request::Layout(String::from(r#"{"panes":[]}"#))));
		assert!(heard(&taker).is_empty());
		assert!(listed(heard(&giver)).is_empty());
		let taking = String::from(r#"{"panes":[{"id":8},{"id":7}]}"#);
		daemon.note(Note::Request(2, Request::Layout(taking)));
		assert_eq!(listed(heard(&taker)), [vec![7, 8]]);
		assert_eq!(listed(heard(&giver)), [Vec::<u64>::new()]);
		let replies = synced(&mut daemon, &taker, 2, 7, epoch, None);
		let [
			Reply::Snapshot { pane: 7, screen, .. },
			Reply::PasswordInput { pane: 7, .. },
			Reply::Synced { pane: 7, seq: 1, replayed: false, gone: false, .. },
		] = &replies[..]
		else {
			panic!("the pane's screen, in sync after output 1: {replies:?}");
		};
		let screen =
			stencil_term::Screen::restore(screen, stencil_term::Config::default()).expect("restores");
		assert!(screen.scrollback_text().starts_with("kept\n"), "{:?}", screen.scrollback_text());
		assert_eq!(synced(&mut daemon, &giver, 1, 7, epoch, Some(1)), [Reply::Synced {
			pane:       7,
			seq:        0,
			lines:      0,
			replayed:   false,
			gone:       true,
			generation: 0,
		}]);
		written(&mut daemon, 7, b"on");
		assert!(heard(&giver).is_empty(), "the giving window hears it no more");
		assert_eq!(outputs(&heard(&taker)), [(2, Bytes::from_static(b"on"))]);
		assert!(daemon.panes.contains_key(&7), "its program runs on");
		// Handed back, it reaches the window that had it in sync before only
		// once that window syncs it again, from its screen.
		daemon.note(Note::Request(1, Request::Layout(String::from(r#"{"panes":[{"id":7}]}"#))));
		assert_eq!(listed(heard(&giver)), [vec![7]]);
		assert_eq!(listed(heard(&taker)), [vec![8]]);
		written(&mut daemon, 7, b"back");
		assert!(heard(&giver).is_empty(), "nothing before its screen");
		let replies = synced(&mut daemon, &giver, 1, 7, epoch, None);
		assert!(
			matches!(&replies[..], [
				Reply::Snapshot { pane: 7, .. },
				Reply::PasswordInput { pane: 7, .. },
				Reply::Synced { pane: 7, seq: 3, gone: false, .. },
			]),
			"{replies:?}"
		);
	}

	#[test]
	fn history_pages_tile_the_scrollback_from_where_the_sync_left_it() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let lines = |range: std::ops::Range<u64>| -> String {
			range.fold(String::new(), |mut text, n| {
				let _ = std::fmt::Write::write_fmt(&mut text, format_args!("line {n}\r\n"));
				text
			})
		};
		written(&mut daemon, 7, lines(0..1000).as_bytes());
		let (window, other) = (welcomed(&mut daemon, 1), welcomed(&mut daemon, 2));
		synced(&mut daemon, &other, 2, 7, epoch, None);
		let (end, mut generation) = match synced(&mut daemon, &window, 1, 7, epoch, None).last() {
			Some(&Reply::Synced { lines, generation, .. }) => (lines, generation),
			other => panic!("not in sync: {other:?}"),
		};
		assert_eq!(end, daemon.panes[&7].term.screen().lines_pushed());
		let mut mirror = stencil_term::Screen::new(20, 4);
		let (mut before, mut next, mut pages) = (end, 1000, 0);
		loop {
			let max = 1 << 10;
			daemon.note(Note::Request(1, Request::HistoryPage { pane: 7, before, max, generation }));
			let replies = heard(&window);
			let [Reply::History { pane: 7, cols: 20, bytes, top, more, generation: numbering }] =
				&replies[..]
			else {
				panic!("one page: {replies:?}");
			};
			generation = *numbering;
			mirror.restore_history(bytes).expect("restores");
			pages += 1;
			if !more {
				break;
			}
			assert!(*top < before, "a page moves up");
			before = *top;
			// Output scrolls more lines in meanwhile.
			written(&mut daemon, 7, lines(next..next + 50).as_bytes());
			next += 50;
			heard(&window);
		}
		assert!(pages > 1, "one page held it all");
		assert!(
			heard(&other)
				.iter()
				.all(|r| !matches!(r, Reply::History { .. })),
			"pages go to the window that asked"
		);
		let numbers: Vec<u64> = mirror
			.scrollback_text()
			.lines()
			.filter_map(|line| line.strip_prefix("line "))
			.map(|n| n.parse().expect("a line number"))
			.collect();
		assert_eq!(numbers, (0..end).collect::<Vec<_>>());
		// No such pane: an empty last page.
		let missing =
			Request::HistoryPage { pane: 8, before: 5, max: 1 << 10, generation: 2 };
		daemon.note(Note::Request(1, missing));
		assert_eq!(heard(&window), [Reply::History {
			pane:       8,
			cols:       0,
			bytes:      Bytes::new(),
			top:        5,
			more:       false,
			generation: 2,
		}]);
	}

	/// The `lines` and `generation` of a fresh sync ending `replies`.
	fn synced_afresh(replies: &[Reply]) -> (u64, u64) {
		match replies.last() {
			Some(&Reply::Synced { lines, generation, replayed: false, gone: false, .. }) => {
				(lines, generation)
			},
			_ => panic!("not in sync afresh: {replies:?}"),
		}
	}

	/// Client `id` asks for pane `pane`'s scrollback page before `before`
	/// in numbering `generation`; what it hears.
	fn paged(
		daemon: &mut Daemon,
		rx: &Frames,
		id: u64,
		pane: u64,
		(before, generation): (u64, u64),
	) -> Vec<Reply> {
		let page = Request::HistoryPage { pane, before, max: 1 << 10, generation };
		daemon.note(Note::Request(id, page));
		applied(daemon, rx, id)
	}

	/// Whether `replies` bring pane `pane` into sync afresh at width `cols`
	/// in place of a page.
	fn afresh(replies: &[Reply], pane: u64, cols: u16) -> bool {
		matches!(replies, [
			Reply::Snapshot { pane: p, cols: c, .. },
			Reply::PasswordInput { .. },
			Reply::Synced { pane: s, replayed: false, gone: false, .. },
		] if *p == pane && *s == pane && *c == cols)
	}

	#[test]
	fn a_rewrapped_scrollback_brings_a_paging_mirror_into_sync_afresh() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let text = (0..1000).fold(String::new(), |mut text, n| {
			let _ = std::fmt::Write::write_fmt(&mut text, format_args!("line {n} of the past\r\n"));
			text
		});
		written(&mut daemon, 7, text.as_bytes());
		let window = welcomed(&mut daemon, 1);
		let anchor = synced_afresh(&synced(&mut daemon, &window, 1, 7, epoch, None));
		let next = match &paged(&mut daemon, &window, 1, 7, anchor)[..] {
			[Reply::History { top, more: true, generation, .. }] => (*top, *generation),
			other => panic!("a page: {other:?}"),
		};
		assert_eq!(next.1, anchor.1, "appends keep the numbering");
		// The window takes the pane narrower: its lines rewrap, so the line
		// the next page ends before is another one now.
		let have = daemon.panes[&7].seq;
		daemon.resize_pane(7, (10, 4, 0, 0));
		let replies = paged(&mut daemon, &window, 1, 7, next);
		assert!(afresh(&replies, 7, 10), "{replies:?}");
		let anchor = synced_afresh(&replies);
		assert_eq!(anchor.0, daemon.panes[&7].term.screen().lines_pushed());
		assert_ne!(anchor.1, next.1, "another numbering");
		// Paging starts over from there, in the numbering it has now.
		let replies = paged(&mut daemon, &window, 1, 7, anchor);
		assert!(matches!(&replies[..], [Reply::History { cols: 10, .. }]), "{replies:?}");
		// Nor does a window coming back resume across the rewrap: its pages
		// would go on in the old numbering.
		daemon.note(Note::Gone(1));
		let again = welcomed(&mut daemon, 2);
		synced_afresh(&synced(&mut daemon, &again, 2, 7, epoch, Some(have)));
	}

	#[test]
	fn a_page_asked_in_a_numbering_gone_brings_a_new_connection_into_sync_afresh() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let epoch = daemon.epoch;
		fed_pane(&mut daemon, 7, "");
		let text = (0..1000).fold(String::new(), |mut text, n| {
			let _ = std::fmt::Write::write_fmt(&mut text, format_args!("line {n} of the past\r\n"));
			text
		});
		written(&mut daemon, 7, text.as_bytes());
		// A window paged part of the scrollback, then went away.
		let first = welcomed(&mut daemon, 1);
		let anchor = synced_afresh(&synced(&mut daemon, &first, 1, 7, epoch, None));
		let next = match &paged(&mut daemon, &first, 1, 7, anchor)[..] {
			[Reply::History { top, more: true, generation, .. }] => (*top, *generation),
			other => panic!("a page: {other:?}"),
		};
		// The scrollback rewraps (the window took the pane narrower), more
		// output comes, and the window goes before asking another page.
		daemon.resize_pane(7, (10, 4, 0, 0));
		written(&mut daemon, 7, b"more\r\n");
		let have = outputs(&heard(&first)).last().map(|(seq, _)| *seq);
		daemon.note(Note::Gone(1));
		// It comes back on a new connection, which the daemon knows nothing
		// of, and resumes by replay: nothing it missed spans the rewrap…
		let again = welcomed(&mut daemon, 2);
		let replies = synced(&mut daemon, &again, 2, 7, epoch, have);
		assert!(matches!(&replies[..], [Reply::Synced { replayed: true, .. }]), "{replies:?}");
		// …but a page it asks in the numbering it kept finds that gone.
		let replies = paged(&mut daemon, &again, 2, 7, next);
		assert!(afresh(&replies, 7, 10), "{replies:?}");
		// In the numbering of now, pages come.
		let anchor = synced_afresh(&replies);
		let replies = paged(&mut daemon, &again, 2, 7, anchor);
		assert!(matches!(&replies[..], [Reply::History { .. }]), "{replies:?}");
	}

	#[cfg(unix)]
	#[test]
	fn a_pane_a_pulling_window_starts_is_in_sync_there_and_reaches_the_others_blank() {
		let run = tempfile::tempdir().expect("run dir");
		let (wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(&run.path().join("daemon.sock"), Store::new(None), notes);
		let (spawner, other) = (welcomed(&mut daemon, 1), welcomed(&mut daemon, 2));
		let old = hello_at(&mut daemon, 3, wire::PULL_LEVEL - 1);
		heard(&old);
		let pane = 5;
		let spawn = Spawn {
			pane,
			cwd: run.path().to_string_lossy().into_owned(),
			program: String::from("/bin/sh"),
			args: ["-c", "printf hi; sleep 30"].map(String::from).to_vec(),
			cols: 80,
			rows: 24,
			theme: None,
			keep_open: false,
			prompt: None,
			plugin: None,
			limits: None,
		};
		daemon.note(Note::Request(1, Request::Spawn(spawn)));
		assert!(of_pane(heard(&spawner), pane).is_empty(), "its mirror starts blank");
		let theirs = of_pane(heard(&other), pane);
		assert!(
			matches!(&theirs[..], [Reply::Snapshot { .. }, Reply::Synced {
				seq: 0,
				replayed: false,
				gone: false,
				..
			}]),
			"{theirs:?}"
		);
		let older = of_pane(heard(&old), pane);
		assert!(matches!(&older[..], [Reply::Snapshot { .. }]), "{older:?}");
		let said_hi = |replies: &[Reply]| {
			outputs(replies)
				.iter()
				.any(|(_, bytes)| bytes.windows(2).any(|w| w == b"hi"))
		};
		let seen = run_until(&mut daemon, &wakeup, &[&spawner, &other, &old], |_, seen| {
			seen.iter().all(|replies| said_hi(replies))
		});
		for replies in &seen[..2] {
			let seqs: Vec<u64> = outputs(replies).iter().map(|(seq, _)| *seq).collect();
			assert_eq!(seqs, (1..).take(seqs.len()).collect::<Vec<u64>>());
		}
		daemon.note(Note::Request(1, Request::Kill { pane }));
	}

	/// The attention summaries among the replies waiting on `rx`.
	fn summaries(rx: &Frames) -> Vec<wire::Summary> {
		heard(rx)
			.into_iter()
			.filter_map(|reply| match reply {
				Reply::Attention(summary) => Some(summary),
				_ => None,
			})
			.collect()
	}

	/// Window `id`, welcomed, follows the panes' attention; the summary it
	/// hears at once, and when it asked.
	fn follower(daemon: &mut Daemon, id: u64) -> (Frames, wire::Summary, Instant) {
		let rx = welcomed(daemon, id);
		daemon.note(Note::Request(id, Request::Attention { on: true }));
		let at = Instant::now();
		let mut first = summaries(&rx);
		assert_eq!(first.len(), 1, "one summary as it asks");
		(rx, first.remove(0), at)
	}

	/// What follower `rx` hears once the loop turns [`attention::SUMMARY_EVERY`]
	/// after `at`, which moves there.
	fn told(daemon: &mut Daemon, rx: &Frames, at: &mut Instant) -> Vec<wire::Summary> {
		*at += attention::SUMMARY_EVERY;
		daemon.attention_due(*at);
		summaries(rx)
	}

	/// The one summary follower `rx` hears of a change ([`told`]).
	fn told_once(daemon: &mut Daemon, rx: &Frames, at: &mut Instant) -> wire::Summary {
		let mut heard = told(daemon, rx, at);
		assert_eq!(heard.len(), 1, "the changes of a stretch in one summary");
		heard.remove(0)
	}

	/// Pane `pane`'s state and message in `summary`.
	fn stands(summary: &wire::Summary, pane: u64) -> (AttentionState, &str) {
		let pane = summary
			.panes
			.iter()
			.find(|p| p.pane == pane)
			.expect("the pane");
		(pane.state, pane.message.as_str())
	}

	#[test]
	fn a_panes_status_reports_say_how_it_stands_and_what_it_waits_with() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		let (rx, first, mut at) = follower(&mut daemon, 1);
		assert_eq!(stands(&first, 7), (AttentionState::Idle, ""));
		assert_eq!((first.running, first.working, first.waiting), (1, 0, 0));

		written(&mut daemon, 7, b"\x1b]7501;state=working:app=omp\x07");
		let working = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&working, 7), (AttentionState::Working, ""));
		assert_eq!((working.working, working.waiting), (1, 0));

		let blocked = b"\x1b]7501;state=blocked:kind=permission:app=omp:msg=QWxsb3cgZWRpdD8=\x07";
		written(&mut daemon, 7, blocked);
		let waiting = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&waiting, 7), (AttentionState::Waiting, "Allow edit?"));
		assert_eq!((waiting.working, waiting.waiting), (0, 1));
		assert_eq!(waiting.panes[0].approval, None, "it shows no approval to answer");
		// It has waited since it blocked, whatever it wrote after.
		written(&mut daemon, 7, b"still here");
		at += Duration::from_secs(60);
		daemon.note(Note::Request(1, Request::Shown { panes: vec![7] }));
		let later = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&later, 7), (AttentionState::Waiting, "Allow edit?"));
		assert!(later.panes[0].state_ms >= 60_000, "{}", later.panes[0].state_ms);

		written(&mut daemon, 7, b"\x1b]7501;state=blocked:msg=QWxsb3cgcnVuPw==\x07");
		let updated = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&updated, 7), (AttentionState::Waiting, "Allow run?"));
		assert!(updated.panes[0].state_ms >= 60_000, "a message edit does not restart waiting");
		written(
			&mut daemon,
			7,
			b"\x1b]7501;state=blocked:id=build/test:title=VGVzdHM=:msg=UmV0cnk/\x07",
		);
		let child = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&child, 7), (AttentionState::Waiting, "Tests: Retry?"));
		written(&mut daemon, 7, b"\x1b]7501;state=clear:id=build\x07");
		let parent = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&parent, 7), (AttentionState::Waiting, "Allow run?"));

		written(&mut daemon, 7, b"\x1b]7501;state=done:app=omp\x07");
		let done = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&done, 7), (AttentionState::Finished, ""));
		assert_eq!((done.running, done.working, done.waiting), (1, 0, 0));
	}

	#[test]
	fn a_notification_waits_only_from_a_program_that_reports_no_status_until_it_is_typed_at() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		fed_pane(&mut daemon, 8, "");
		let (rx, _, mut at) = follower(&mut daemon, 1);
		written(&mut daemon, 8, b"\x1b]7501;state=working:app=omp\x07");
		for pane in [7, 8] {
			written(&mut daemon, pane, b"\x1b]777;notify;Claude;Needs your approval\x07");
		}
		let noticed = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&noticed, 7), (AttentionState::Waiting, "Claude: Needs your approval"));
		assert_eq!(stands(&noticed, 8), (AttentionState::Working, ""), "its reports say when");
		assert_eq!((noticed.working, noticed.waiting), (1, 1));
		// The user answers it.
		let typed = Request::Input { pane: 7, bytes: Bytes::from_static(b"y\r") };
		daemon.note(Note::Request(1, typed));
		let answered = told_once(&mut daemon, &rx, &mut at);
		assert_eq!(stands(&answered, 7), (AttentionState::Idle, ""));
		assert_eq!(answered.waiting, 0);
	}

	#[test]
	fn only_a_follower_hears_how_the_panes_stand_as_it_asks_and_after_each_change() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		fed_pane(&mut daemon, 9, "2");
		let other = welcomed(&mut daemon, 2);
		let (rx, first, mut at) = follower(&mut daemon, 1);
		let pane = |pane: u64, window: &str, shown: bool| wire::PaneSummary {
			pane,
			window: window.to_owned(),
			label: String::from("test"),
			program: String::from("test"),
			cwd: String::new(),
			state: AttentionState::Idle,
			message: String::new(),
			state_ms: 0,
			approval: None,
			shown,
		};
		let window = |conn: u64, focused: bool| wire::ClientSummary {
			conn,
			kind: ClientKind::Window,
			window: String::new(),
			focused,
			label: None,
		};
		let expected = wire::Summary {
			panes:    vec![pane(7, "", false), pane(9, "2", false)],
			running:  2,
			working:  0,
			waiting:  0,
			attached: vec![String::new()],
			kept:     Vec::new(),
			clients:  vec![window(1, false), window(2, false)],
			outdated: false,
		};
		let ageless = |mut summary: wire::Summary| {
			for pane in &mut summary.panes {
				pane.state_ms = 0;
			}
			summary
		};
		assert_eq!(ageless(first), expected);
		assert!(told(&mut daemon, &rx, &mut at).is_empty(), "nothing changed");

		// What a window shows, the window in front and a title are changes.
		daemon.note(Note::Request(2, Request::Shown { panes: vec![9, 7] }));
		daemon.note(Note::Request(2, Request::Focus));
		written(&mut daemon, 7, b"\x1b]2;build\x07");
		let heard_of = told_once(&mut daemon, &rx, &mut at);
		let changed = wire::Summary {
			panes: vec![
				wire::PaneSummary { label: String::from("build"), ..pane(7, "", true) },
				pane(9, "2", true),
			],
			clients: vec![window(1, false), window(2, true)],
			..expected
		};
		assert_eq!(ageless(heard_of), changed);

		// One that stops hears no more; the other window never heard any.
		daemon.note(Note::Request(1, Request::Attention { on: false }));
		daemon.note(Note::Gone(2));
		assert!(told(&mut daemon, &rx, &mut at).is_empty());
		assert!(summaries(&other).is_empty());
	}

	#[test]
	fn a_pane_changing_state_faster_than_summaries_go_is_told_as_it_stands_last() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		fed_pane(&mut daemon, 7, "");
		let rx = welcomed(&mut daemon, 1);
		let at = Instant::now();
		daemon.follow_attention(1, true, at);
		assert_eq!(summaries(&rx).len(), 1);
		let turn = |daemon: &mut Daemon, report: &[u8], ms: u64| {
			written(daemon, 7, report);
			daemon.attention_due(at + Duration::from_millis(ms));
		};
		turn(&mut daemon, b"\x1b]7501;state=working\x07", 10);
		turn(&mut daemon, b"\x1b]7501;state=blocked:msg=QWxsb3cgZWRpdD8=\x07", 100);
		turn(&mut daemon, b"\x1b]7501;state=working\x07", 200);
		turn(&mut daemon, b"\x1b]7501;state=done\x07", 240);
		assert!(summaries(&rx).is_empty(), "too soon after the last");
		// The loop wakes for it when the stretch ends.
		assert_eq!(daemon.attention_wait(at + Duration::from_millis(240)), Some(10));
		daemon.attention_due(at + attention::SUMMARY_EVERY);
		let last = summaries(&rx);
		assert_eq!(last.len(), 1, "one summary of the stretch");
		assert_eq!(stands(&last[0], 7), (AttentionState::Finished, ""));
		assert_eq!(daemon.attention_wait(at + attention::SUMMARY_EVERY), None);
	}
}
