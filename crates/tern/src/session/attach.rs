//! The session attached to its hosts' daemons ([`crate::daemon`]): adopting
//! the structure and screens each kept, publishing changes to each, and
//! applying what they send later (scrollback, other windows' changes, a
//! link going down and coming back, a lost connection).
//!
//! The structure travels as JSON ([`Structure`]), one per host and window
//! key ([`Session::set_window_key`]: each window of a process keeps
//! sessions of its own), in that
//! daemon's own ids ([`super::hosts`]): the host's sessions, tabs with their
//! split trees, panes with their directory and agent command, and the
//! session and tab this window showed there, so the next launch (or another
//! window, on this machine or another one attached to the same host)
//! reopens there. The local structure also names the remote session the
//! window showed, if any, so a relaunch shows it again once its host
//! reconnects. The local structure keeps the window's content size, which
//! the next launch opens at.
//!
//! A pane the daemon restored after it crashed comes marked `restored`: it
//! runs a login shell now, so the window drops the agent command the
//! structure still names. An agent pane the daemon relaunched (resuming its
//! omp session) comes unmarked and keeps its command. When this machine's
//! daemon goes away the window
//! redials it (starting it again once: it restores its saved state) with a
//! backoff from [`REDIAL_FIRST`] to [`REDIAL_MOST`], and re-attaches to the
//! one that answers without a restart of the app. One that holds its socket
//! but leaves the window's hello unanswered (busy, or becoming another build
//! in place) is waited for the same way, up to [`AWAIT`], this machine's
//! panes waiting with it; only then does the window run them itself.
//!
//! Presence: the window subscribes to each host's client events and keeps
//! who else is attached there ([`Session::peers`]); tabs another client
//! changed are counted ([`Session::peer_changes`]) for the tab bar to flash.

#[cfg(not(target_arch = "wasm32"))]
use std::{cmp::Ordering, sync::Arc, thread, time::Duration};
use std::{
	collections::{HashMap, HashSet, VecDeque},
	panic::AssertUnwindSafe,
};

use bytes::Bytes;
use flume::Receiver;
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use stencil_kit::{ToastLevel, browser::Page};
#[cfg(not(target_arch = "wasm32"))]
use stencil_thread::Wake;
use stencil_webview::WebProfile;
use web_time::Instant;

#[cfg(not(target_arch = "wasm32"))]
use super::hosts::Restore;
use super::{
	DEFAULT_SPACE, Node, Pane, Park, PathBuf, Session, Space, Tab, TabColor, Toast,
	hosts::{self, HostId, HostState, LOCAL, Show, Shown, host_of, native, tagged},
	layout_sync, profile,
};
// A browser tab redials the address it came from (it cannot start a daemon).
#[cfg(target_arch = "wasm32")]
use crate::daemon::websocket::redial;
#[cfg(not(target_arch = "wasm32"))]
use crate::daemon::{
	client::{Attach, ConnectError, Programs, Restart, RestartError},
	wire,
};
use crate::{
	daemon::{
		client::{Client, EventFeed, Update, Welcome},
		wire::{ClientInfo, Event, Events, Inspect},
	},
	limits::Limits,
};

/// The smallest content size (points) the structure keeps for the window to
/// open at, and the window's own minimum (`view::window::options`). A
/// minimized window measures 0×0, and Windows applies a size set in code
/// whatever the minimum says, so a size below it that reached the saved
/// structure would open a window with nothing to see on every launch after,
/// as long as the daemon keeps the structure.
pub const MIN_WINDOW: (u32, u32) = (720, 440);

/// The first wait before redialling this machine's lost daemon.
#[cfg(not(target_arch = "wasm32"))]
const REDIAL_FIRST: Duration = Duration::from_millis(250);
/// The longest wait between two redials.
#[cfg(not(target_arch = "wasm32"))]
const REDIAL_MOST: Duration = Duration::from_secs(2);
/// How long a window waits for this machine's daemon that holds its socket
/// but leaves the hello unanswered ([`Session::wait_for_daemon`]) before it
/// runs its programs itself: one becoming another build in place on a
/// machine busy building has taken two minutes.
#[cfg(not(target_arch = "wasm32"))]
const AWAIT: Duration = Duration::from_secs(180);

/// Screens of panes out of sight a poll restores at most
/// ([`Session::restore_screens`]): a large one takes milliseconds, and the
/// window keeps drawing meanwhile. Those on screen come at once.
const RESTORES: usize = 2;
/// How long a poll goes on restoring screens of panes out of sight once it
/// restored one.
const RESTORE_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

/// At most this many windows (including the first) open without a user action.
const MAX_STARTUP_WINDOWS: usize = 8;

/// Only the launch window plans a restore, once, after the daemon assigns its
/// key.
#[derive(Default)]
enum StartupWindows {
	#[default]
	Inactive,
	/// Keys passed by the predecessor, to combine with the first welcome.
	Awaiting(Vec<String>),
	Ready(Vec<String>),
	/// The rest stay in the daemon for explicit reopening.
	Deferred,
}

impl StartupWindows {
	/// Merges both sources, ignoring the window already open. Returns true
	/// when the launch is too large and only that window should open.
	fn welcome(&mut self, own: &str, kept: Vec<String>) -> bool {
		let Self::Awaiting(previous) = self else {
			return false;
		};
		let mut next = Vec::new();
		for key in std::mem::take(previous).into_iter().chain(kept) {
			if key == own || next.contains(&key) {
				continue;
			}
			if next.len() == MAX_STARTUP_WINDOWS - 1 {
				*self = Self::Deferred;
				return true;
			}
			next.push(key);
		}
		*self = Self::Ready(next);
		false
	}

	fn take(&mut self) -> Vec<String> {
		match self {
			Self::Ready(keys) => std::mem::take(keys),
			_ => Vec::new(),
		}
	}

	/// An unattended daemon restart must not end programs in unseen windows.
	fn has_others(&self) -> bool {
		match self {
			Self::Awaiting(keys) | Self::Ready(keys) => !keys.is_empty(),
			Self::Deferred => true,
			Self::Inactive => false,
		}
	}
}

/// The window's side of its daemons beyond the structure: redialling this
/// machine's, the window's size and place, who else is attached.
#[derive(Default)]
pub(super) struct Attached {
	/// A worker redialling this machine's daemon, which went away or has
	/// not answered yet ([`Redial::awaited`]).
	redial:                Option<Redial>,
	/// The window's content size in points, as the structure keeps it.
	size:                  Option<(u32, u32)>,
	/// The window frame's top-left corner in screen points, as the
	/// structure keeps it.
	at:                    Option<(i32, i32)>,
	/// Whether the window is maximized (zoomed), as the structure keeps
	/// it.
	zoomed:                bool,
	/// The size the saved structure opens the window at, until the view
	/// applies it.
	open_size:             Option<(u32, u32)>,
	/// Where the saved structure opens the window (its frame's top-left
	/// corner), until the view applies it.
	open_at:               Option<(i32, i32)>,
	/// Whether the saved structure opens the window maximized, until the
	/// view applies it.
	open_zoomed:           bool,
	/// The smallest size the structure keeps and reopens the window at
	/// ([`Session::set_min_window`]); `None`: [`MIN_WINDOW`].
	min_size:              Option<(u32, u32)>,
	/// Who else is attached to each host.
	presence:              HashMap<HostId, Presence>,
	/// How often another client changed each tab (tagged id).
	changed:               HashMap<u64, u32>,
	/// The keys of the other windows this machine's daemon keeps sessions
	/// for that no window shows, for the view to open (the first window,
	/// as it attaches at launch).
	reopen:                StartupWindows,
	/// Scrollback pages that came, by pane (tagged id), oldest first: a poll
	/// puts one on its pane's screen once that has a terminal
	/// ([`Session::restore_history`]).
	histories:             VecDeque<(u64, Bytes)>,
	/// Panes (tagged ids) whose screen came again after a reconnect: their
	/// terminal is replaced as [`Session::restore_screens`] gets to them.
	resyncs:               HashSet<u64>,
	/// Program panes (tagged ids) [`Session::start_waiting`] left to their
	/// daemon, which runs them, until their screen comes: one the daemon
	/// says it runs no more starts as `start_waiting` would have started it
	/// ([`Session::start_gone`]).
	pub(super) deferred:   HashSet<u64>,
	/// Screens or scrollback wait for a later poll
	/// ([`Session::backlogged`]).
	pub(super) restoring:  bool,
	/// The window closed for good ([`Session::close_window`]), or left this
	/// machine's daemon quitting with the app ([`Session::leave_daemon`]):
	/// it publishes nothing more.
	closed:                bool,
	/// The window takes its key as it is at launch ([`Attach::Restore`]):
	/// a restart's replacement showing its predecessor's window
	/// ([`Session::restore_windows`]), not a launch opening afresh.
	#[cfg(not(target_arch = "wasm32"))]
	restore:               bool,
	/// The address of the remote host whose session the window last showed,
	/// as remembered for the next launch
	/// ([`crate::daemon::remote::set_last_shown`]): a
	/// phone keeps no local structure naming it.
	#[cfg(any(target_os = "ios", target_os = "android"))]
	pub(super) last_shown: String,
}

/// The screens of panes out of sight one poll restored
/// ([`Session::restore_screens`]).
#[derive(Default)]
struct Restored {
	/// How many.
	count: usize,
	/// When the poll first looked to restore one.
	since: Option<Instant>,
}

impl Restored {
	/// Whether the poll may restore one more: the first always, then up to
	/// [`RESTORES`] within [`RESTORE_BUDGET`].
	fn room(&mut self) -> bool {
		let since = *self.since.get_or_insert_with(Instant::now);
		self.count == 0 || (self.count < RESTORES && since.elapsed() < RESTORE_BUDGET)
	}

	/// The poll restored one.
	const fn one(&mut self) {
		self.count += 1;
	}
}

/// A worker redialling this machine's daemon, which went away or has not
/// answered yet ([`Redial::awaited`]), and the window's side of it.
pub(super) struct Redial {
	/// The connection it reached and the welcome, once it did.
	rx:      Receiver<(Client, Welcome)>,
	/// Set as the window closes for good meanwhile
	/// ([`Session::close_window`]): the worker then closes it at the daemon
	/// it reaches instead of handing the connection over. The worker holds
	/// it while it hands one over, so a connection it reached is either on
	/// `rx` before the window looks or closed by the worker.
	#[cfg(not(target_arch = "wasm32"))]
	closed:  Arc<Mutex<bool>>,
	/// The window waits for this daemon to open its sessions: it held its
	/// socket but left the hello unanswered ([`Session::wait_for_daemon`]).
	/// Else it went away after the window attached.
	#[cfg(not(target_arch = "wasm32"))]
	awaited: bool,
}

/// Who else is attached to one host's daemon.
#[derive(Default)]
struct Presence {
	/// Its client events (`None`: staged peers only).
	feed:     Option<EventFeed>,
	/// What the daemon held when this window came (the clients attached,
	/// where its panes are), from a worker.
	listed:   Option<Receiver<Inspect>>,
	/// The daemon asked again after its link came back, for where its
	/// panes are (moves it announced meanwhile were lost).
	relisted: Option<Receiver<Inspect>>,
	/// Connections the feed announced (came or left) before the list.
	seen:     Vec<u64>,
	/// Panes the feed told moved ([`Event::CwdChanged`]) after the latest
	/// inspection on its way was asked: the feed knows better than its
	/// answer.
	moved:    Vec<u64>,
	/// The daemon was asked again ([`Session::relist`]) since `listed`
	/// was: that first answer's directories are older than the second's.
	stale:    bool,
	/// The others attached, in the order they came.
	peers:    Vec<ClientInfo>,
	/// The connection that last changed the structure.
	editor:   Option<u64>,
	/// This window's connection there (its welcome's `conn`).
	me:       u64,
}

/// What a daemon keeps for the next window, in its own ids (scripts edit
/// it too: [`crate::daemon::script`]). What it lacks reads as empty: the
/// first window's welcome may carry only `windows` (it was closed for good
/// while others stayed open).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Structure {
	/// Sessions in switcher order.
	pub(crate) spaces:        Vec<SavedSpace>,
	/// The session shown.
	pub(crate) space:         u64,
	/// Tabs of every session, in tab order.
	pub(crate) tabs:          Vec<SavedTab>,
	/// The tab shown (id).
	pub(crate) active:        Option<u64>,
	/// Every pane.
	pub(crate) panes:         Vec<SavedPane>,
	/// The tab each session showed last (session id, tab id).
	pub(crate) recent:        Vec<(u64, u64)>,
	/// Blocks opened over a pane, each with the pane it parked until it
	/// closes (block, pane: [`Session::open_over`]): whoever closes the
	/// block (a window, `tern close`) puts that pane back in its slot.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub(crate) covers:        Vec<(u64, u64)>,
	/// The remote session the window showed (local structure only).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	shown:                    Option<Shown>,
	/// A pane every window adopting this structure shows at once (`tern
	/// focus`); windows never publish it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) reveal:        Option<u64>,
	/// The window's content size in points (local structure only): the
	/// next launch opens at it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) window:        Option<(u32, u32)>,
	/// The window frame's top-left corner in screen points (local structure
	/// only): the next launch opens there while a display shows it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) window_at:     Option<(i32, i32)>,
	/// The window was maximized (zoomed; local structure only): the next
	/// launch opens it at [`Self::window`] and [`Self::window_at`], where it
	/// restores to, then maximizes it.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) window_zoomed: bool,
	/// The keys of the other windows whose sessions the daemon keeps but no
	/// window shows (the first window's welcome only; windows never
	/// publish it): the first window opens them.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	windows:                  Vec<String>,
}

/// A saved [`Space`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedSpace {
	/// Id.
	pub(crate) id:     u64,
	/// Name.
	pub(crate) name:   String,
	/// Its website data key ([`Space::key`]; older structures have none,
	/// and get one as a window adopts them).
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) key:    String,
	/// Locked against closing ([`Space::locked`]).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) locked: bool,
	/// Folded in the vertical tab list ([`Space::folded`]).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) folded: bool,
	/// Its note (`note:<id>`; older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) note:   Option<String>,
	/// Its parked panes ([`Space::park`]; older structures have none).
	#[serde(default, skip_serializing_if = "Park::is_empty")]
	pub(crate) park:   Park,
}

/// A saved [`Tab`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedTab {
	/// Id.
	pub(crate) id:     u64,
	/// Its session.
	pub(crate) space:  u64,
	/// The name the user gave it.
	pub(crate) name:   Option<String>,
	/// Its color label.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) color:  Option<TabColor>,
	/// Its resource ceilings ([`Tab::limits`]; older structures have none).
	#[serde(default, skip_serializing_if = "Limits::is_none")]
	pub(crate) limits: Limits,
	/// The split tree.
	pub(crate) root:   Node,
	/// The focused pane.
	pub(crate) focus:  u64,
	/// Zoomed on the focused pane.
	pub(crate) zoomed: bool,
	/// Its pictures in picture.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub(crate) pips:   Vec<crate::layout::Pip>,
	/// The Files root pinned to it (a folder on its host).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) files:  Option<PathBuf>,
}

/// A saved [`Pane`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedPane {
	/// Id.
	pub(crate) id:             u64,
	/// Working directory.
	pub(crate) cwd:            PathBuf,
	/// An agent block's command.
	pub(crate) command:        Option<String>,
	/// A browser block's address (`None`: a terminal; older structures
	/// have no browser blocks).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) browser:        Option<String>,
	/// A browser block's website data store by name (`None`: the shared
	/// one, or a private one with [`SavedPane::private`]; older structures
	/// name none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) profile:        Option<String>,
	/// A browser block keeps its website data in memory only
	/// ([`WebProfile::Private`]; a field of its own so older versions still
	/// read the structure).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) private:        bool,
	/// A browser block's page zoom over the font size's (`None`: 1; older
	/// structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) zoom:           Option<f32>,
	/// How many times a browser block was sent somewhere
	/// ([`Page::sent`]): a window follows another's block only once this
	/// grows (0 for older structures, whose windows are never followed).
	#[serde(default, skip_serializing_if = "is_zero")]
	pub(crate) sent:           u64,
	/// A file block's file and view (`None`: not a file block; older
	/// structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) file:           Option<super::file::SavedFile>,
	/// A task-manager block's arrangement (`None`: not a task-manager block;
	/// older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) procs:          Option<super::ProcsBlock>,
	/// A git block's repository (`None`: not a git block; older structures
	/// have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) git:            Option<super::GitBlock>,
	/// A SQLite block's database and arrangement (`None`: not a SQLite
	/// block; older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) sqlite:         Option<super::SqliteBlock>,
	/// A notebook block's file and arrangement (`None`: not a notebook
	/// block; older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) notebook:       Option<super::NotebookBlock>,
	/// A board block's file and view (`None`: not a board block; older
	/// structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) board:          Option<super::BoardBlock>,
	/// A canvas block's canvas and camera (`None`: not a canvas block;
	/// older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) canvas:         Option<super::CanvasBlock>,
	/// A screen block's display and modes (`None`: not a screen block;
	/// older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) screen:         Option<super::ScreenBlock>,
	/// A profile block's process, file and recording (`None`: not a
	/// profile block; older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) profiler:       Option<super::ProfileBlock>,
	/// It is a Carly block (older structures have none).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) carly:          bool,
	/// It is a chooser block (older structures have none; a window from
	/// before them shows a shell there).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) chooser:        bool,
	/// The daemon restored it after a crash: it runs a login shell, not
	/// `command` (only the daemon sets it; windows publish it unset).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) restored:       bool,
	/// The note attached to it (`note:<id>`; older structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) note:           Option<String>,
	/// The plugin block it runs (`None`: not a plugin block; older
	/// structures have none).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub(crate) plugin:         Option<super::PluginPane>,
	/// Its program exiting with status 0 ends its session
	/// ([`super::Pane::end_on_success`]; older structures have none).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) end_on_success: bool,
}

/// Whether a count is zero (serde skips writing it).
#[cfg_attr(
	not(target_arch = "wasm32"),
	expect(clippy::trivially_copy_pass_by_ref, reason = "serde passes a reference")
)]
const fn is_zero(n: &u64) -> bool {
	*n == 0
}

impl SavedPane {
	/// What pane `p` keeps, saved under id `id`.
	pub(crate) fn of(p: &Pane, id: u64) -> Self {
		Self {
			id,
			cwd: p.cwd.clone(),
			command: p.command.clone(),
			browser: p.page().map(|w| w.url.clone()),
			profile: p.page().and_then(|w| match &w.profile {
				WebProfile::Named(name) => Some(name.clone()),
				WebProfile::Default | WebProfile::Private => None,
			}),
			private: p.page().is_some_and(|w| w.profile == WebProfile::Private),
			zoom: p.page().map(|w| w.zoom).filter(|&zoom| zoom != 1.0),
			sent: p.page().map_or_default(|w| w.sent),
			file: p.file().map(super::file::FileBlock::saved),
			procs: p.procs().copied(),
			git: p.git().cloned(),
			sqlite: p.sqlite().cloned(),
			notebook: p.notebook().cloned(),
			board: p.board().cloned(),
			canvas: p.canvas().cloned(),
			screen: p.screen().cloned(),
			profiler: p.profile().cloned(),
			carly: p.is_carly(),
			chooser: p.is_chooser(),
			restored: false,
			note: p.note.clone(),
			plugin: p.plugin.clone(),
			end_on_success: p.end_on_success,
		}
	}

	/// A new pane `id` of host `host` showing what was saved, its program
	/// (if it runs one) not started: a browser block on its address, a
	/// file block on its file, …, else a shell or agent block in its
	/// directory. Its note, plugin block and end on success come along.
	pub(crate) fn pane(&self, host: HostId, id: u64) -> Pane {
		let cwd = self.cwd.clone();
		let mut pane = if let Some(url) = &self.browser {
			let zoom = self.zoom.unwrap_or(1.0);
			let page =
				Page { profile: self.web_profile(), zoom, sent: self.sent, ..Page::new(url.clone()) };
			Pane::browser(id, cwd, page)
		} else if let Some(file) = &self.file {
			Pane::file_block(id, super::file::FileBlock::restore(host, file))
		} else if let Some(procs) = self.procs {
			Pane::procs_block(id, cwd, procs)
		} else if let Some(git) = &self.git {
			Pane::git_block(id, git.clone())
		} else if let Some(sqlite) = &self.sqlite {
			Pane::sqlite_block(id, cwd, sqlite.clone())
		} else if let Some(notebook) = &self.notebook {
			Pane::notebook_block(id, cwd, notebook.clone())
		} else if let Some(board) = &self.board {
			Pane::board_block(id, cwd, board.clone())
		} else if let Some(screen) = &self.screen {
			Pane::screen_block(id, cwd, screen.clone())
		} else if let Some(profiler) = &self.profiler {
			Pane::profile_block(id, cwd, profiler.clone())
		} else if let Some(canvas) = &self.canvas {
			Pane::canvas_block(id, cwd, canvas.clone())
		} else if self.carly {
			Pane::carly_block(id, cwd)
		} else if self.chooser {
			Pane::chooser_block(id, cwd)
		} else {
			Pane::new(id, cwd, self.command.clone())
		};
		pane.note.clone_from(&self.note);
		pane.end_on_success = self.end_on_success;
		if self.plugin.is_some() {
			pane.plugin.clone_from(&self.plugin);
		}
		pane
	}

	/// The website data store a browser block keeps its page in.
	pub(crate) fn web_profile(&self) -> WebProfile {
		match &self.profile {
			_ if self.private => WebProfile::Private,
			Some(name) => WebProfile::Named(name.clone()),
			None => WebProfile::Default,
		}
	}
}

/// How [`Session::adopt`] treats what the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Adopt {
	/// A host attached and shows: take its recent tabs and show `Show`.
	Show(Show),
	/// A host attached in the background: take its recent tabs, keep the
	/// current session.
	Join,
	/// Another window changed the host's structure: keep the current
	/// session and tab when they still exist.
	Update,
}

impl Session {
	/// Attaches to the user's daemon before any program starts (boot): a
	/// running daemon's saved structure and screens replace the fresh tab at
	/// once. With none running this starts one, and [`Session::set_wake`]
	/// (after the first frame) connects to it before starting programs. An
	/// older build's daemon is offered for replacement
	/// ([`Session::stale_daemon`], [`Session::replace_daemon`]).
	/// Remote hosts the last session used reconnect once the wake exists.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn attach_daemon(&mut self) {
		let _span = tracing::debug_span!("daemon_handshake").entered();
		self.restore.get_or_insert_default();
		// A launch while another window here shows this key opens a window
		// of its own, as New Window does (one another machine's window shows
		// it mirrors); a restart's replacement takes its predecessor's.
		match Client::connect_running(&self.window_key, self.boot_attach()) {
			Ok((client, welcome)) => self.attach(client, welcome),
			// An older daemon that hung up is offered for replacement, given
			// a process to replace.
			Err(ConnectError::Stale(stale)) if stale.pid.is_some() => {
				self.stale_daemon = Some(stale);
			},
			// A daemon that hung up holds the socket: one started now would
			// only wait for it.
			Err(error @ ConnectError::Stale(_)) => {
				self.no_daemon(&error.to_string());
			},
			// One that holds the socket answers later: the window waits for
			// it, as one started now would.
			Err(ConnectError::Silent) => self.wait_for_daemon(),
			Err(ConnectError::Failed(_)) => match Client::launch() {
				Ok(()) => self.daemon_starting = true,
				Err(error) => self.no_daemon(&error),
			},
		}
		// The handshake and restore (or the daemon's launch) in the launch
		// timing, apart from the rest of boot.
		stencil_window::perf::launch_mark("daemon");
	}

	/// Attaches a window that opens beside the first (New Window,
	/// [`Attach::Fresh`]: the daemon may give it another key no window
	/// takes; or one whose sessions the daemon kept, [`Attach::Restore`])
	/// to this machine's running daemon. Unlike [`Session::attach_daemon`]
	/// it never starts, replaces or does without one: the first window
	/// settled that, and this one opens only attached.
	///
	/// # Errors
	/// As [`Client::connect_running`].
	#[cfg(not(target_arch = "wasm32"))]
	pub fn join_daemon(&mut self, attach: Attach) -> Result<(), ConnectError> {
		let _span = tracing::debug_span!("daemon_handshake").entered();
		let (client, welcome) = Client::connect_running(&self.window_key, attach)?;
		self.restore.get_or_insert_default();
		self.attach(client, welcome);
		Ok(())
	}

	/// Whether this machine's side of the window has settled: past the first
	/// frame ([`Session::set_wake`]), with no move to Applications, stale
	/// daemon question or silent daemon pending, so the structure blocks
	/// open into stays.
	#[cfg(not(target_arch = "wasm32"))]
	pub const fn local_settled(&self) -> bool {
		self.wake_ready
			&& !self.daemon_deferred
			&& self.stale_daemon.is_none()
			&& !self.awaiting_daemon()
	}

	/// Whether the window waits for this machine's daemon to open its
	/// sessions ([`Session::wait_for_daemon`]); this machine's panes wait
	/// with it.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) const fn awaiting_daemon(&self) -> bool {
		matches!(self.attached.redial, Some(Redial { awaited: true, .. }))
	}

	/// Waits on a worker, up to [`AWAIT`], for this machine's daemon, which
	/// holds its socket but left this window's hello unanswered (busy, or
	/// becoming another build in place), rather than running this window's
	/// programs here: this machine's panes wait with it
	/// ([`Session::awaiting_daemon`]) and its sessions open once it answers
	/// ([`Session::poll_awaited`]). Before the window has its wake,
	/// [`Session::set_wake`] starts the wait.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn wait_for_daemon(&mut self) {
		if !self.wake_ready {
			self.daemon_silent = true;
			return;
		}
		tracing::info!(within = ?AWAIT, "session daemon silent; waiting for it");
		let (window, attach) = (self.window_key.clone(), self.boot_attach());
		self.attached.redial = Some(Redial {
			awaited: true,
			..redial_with(
				self.wake.clone(),
				move || Client::connect_running(&window, attach),
				|| relaunch(crate::daemon::held(), Client::launch),
				Some(Instant::now() + AWAIT),
			)
		});
		self.toasts.push(Toast {
			level: ToastLevel::Info,
			text:  String::from("Waiting for the session daemon"),
			sub:   String::from("It is busy · this window's sessions open once it answers"),
			pane:  None,
		});
	}

	/// Whether this machine's files belong to the window's in-process hub:
	/// [`Session::local_settled`] without a daemon attached or being
	/// redialled. Until then this machine's file blocks wait for a hub, so
	/// a daemon attaching after the first frame (one boot started, a stale
	/// one replaced, a lost one redialled) serves its own notes and unsaved
	/// buffers instead of an empty in-process hub. A window closed for good
	/// ([`Session::close_window`]), its daemon link gone with it, takes none.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn files_in_process(&self) -> bool {
		!self.attached.closed
			&& self.local_settled()
			&& self.attached.redial.is_none()
			&& self.host(LOCAL).is_none_or(|h| h.client.is_none())
	}

	/// Holds [`Session::attach_daemon`] back until [`Session::resume_daemon`]
	/// (boot, while Tern offers to move itself to Applications: a daemon
	/// started now would run from the copy that is going away and keep its
	/// disk image busy). This machine's panes wait meanwhile.
	#[cfg(target_os = "macos")]
	pub const fn defer_daemon(&mut self) {
		self.daemon_deferred = true;
	}

	/// Attaches to this machine's daemon after [`Session::defer_daemon`]:
	/// [`Session::attach_daemon`], and when the window is already up the
	/// rest of [`Session::set_wake`]'s daemon work at once (connecting to a
	/// daemon it started, reconnecting the last remote hosts, starting the
	/// waiting panes).
	#[cfg(target_os = "macos")]
	pub fn resume_daemon(&mut self) {
		if !std::mem::take(&mut self.daemon_deferred) {
			return;
		}
		self.attach_daemon();
		if !self.wake_ready {
			return;
		}
		self.finish_attach();
		if let Some(restore) = self.restore.take()
			&& self.settings.reconnect_hosts
		{
			self.restore_hosts(restore);
		}
		self.start_waiting();
	}

	/// Connects to the daemon [`Session::attach_daemon`] started, if it did.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn finish_attach(&mut self) {
		let _span = tracing::debug_span!("daemon_launched_handshake").entered();
		if !std::mem::take(&mut self.daemon_starting) {
			return;
		}
		match Client::connect_launched(&self.window_key, self.boot_attach()) {
			Ok((client, welcome)) => self.attach(client, welcome),
			Err(ConnectError::Silent) => self.wait_for_daemon(),
			Err(error) => self.no_daemon(&error.to_string()),
		}
	}

	/// Replaces the older daemon [`Session::stale_daemon`] names with this
	/// build's, attaches to it and starts the waiting panes there. Asks the
	/// socket again first: another window may have replaced it already, or
	/// it may be gone.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn replace_daemon(&mut self) {
		let _span = tracing::debug_span!("daemon_replace").entered();
		if self.stale_daemon.take().is_none() {
			return;
		}
		let (window, attach) = (self.window_key.as_str(), self.boot_attach());
		let attached = match Client::connect_running(window, attach) {
			Ok(attached) => Ok(attached),
			Err(ConnectError::Stale(stale)) => {
				Client::replace_local(&stale, window, attach).map_err(ConnectError::Failed)
			},
			Err(ConnectError::Failed(_)) => Client::launch()
				.map_err(ConnectError::Failed)
				.and_then(|()| Client::connect_launched(window, attach)),
			Err(silent @ ConnectError::Silent) => Err(silent),
		};
		match attached {
			Ok((client, welcome)) => self.attach(client, welcome),
			Err(ConnectError::Silent) => self.wait_for_daemon(),
			Err(error) => self.no_daemon(&error.to_string()),
		}
		self.start_waiting();
	}

	/// Whether this machine's attached daemon speaks an older protocol
	/// level than this window, or is another packaged build than this
	/// packaged window's: it serves the window, but runs that build's code
	/// until [`Session::restart_daemon`]. A newer daemon is never offered a
	/// restart: it would downgrade.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn daemon_outdated(&self) -> bool {
		let older = match self.daemon_version.cmp(&wire::VERSION) {
			Ordering::Less => true,
			Ordering::Equal => {
				crate::commit().is_some_and(|own| self.daemon_build.as_deref() != Some(own))
			},
			Ordering::Greater => false,
		};
		older && self.daemon_restartable()
	}

	/// Whether [`Session::restart_daemon`] may run: this window is attached
	/// to this machine's daemon and it speaks no newer protocol level than
	/// this window (restarting a newer one would downgrade it). Development
	/// builds carry no commit, so [`Session::daemon_outdated`] cannot tell
	/// two of them apart; the palette's Restart session daemon stays
	/// available for them.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn daemon_restartable(&self) -> bool {
		self.daemon_version <= wire::VERSION && self.host(LOCAL).is_some_and(|h| h.client.is_some())
	}

	/// Whether this machine's attached daemon process holds another code
	/// identity than this window, as it did when it attached
	/// ([`Client::runs_other_identity`]: one an update replaced since it
	/// started, even after it became this build in place), so macOS privacy
	/// refuses its programs Documents and other folders until a restart
	/// that stops it ([`Session::restart_daemon`], not in place). False
	/// when it may not be restarted ([`Session::daemon_restartable`]).
	#[cfg(target_os = "macos")]
	pub fn daemon_other_identity(&self) -> bool {
		self.daemon_stale_identity && self.daemon_restartable()
	}

	/// Whether restarting this machine's attached daemon
	/// ([`Session::restart_daemon`]) keeps its programs running: it upgrades
	/// in place ([`client::upgrades_in_place`](crate::daemon::client::upgrades_in_place)),
	/// and on macOS the restart does not move it under Tern's launch agent
	/// (`Client::moves_to_agent`, which asks launchd).
	#[cfg(target_os = "macos")]
	pub fn daemon_restart_keeps_programs(&self) -> bool {
		crate::daemon::client::upgrades_in_place(self.daemon_version)
			&& !self
				.host(LOCAL)
				.and_then(|h| h.client.as_ref())
				.is_some_and(Client::moves_to_agent)
	}

	/// Whether restarting this machine's attached daemon
	/// ([`Session::restart_daemon`]) keeps its programs running: it upgrades
	/// in place ([`client::upgrades_in_place`](crate::daemon::client::upgrades_in_place)).
	#[cfg(not(any(target_arch = "wasm32", target_os = "macos")))]
	pub const fn daemon_restart_keeps_programs(&self) -> bool {
		crate::daemon::client::upgrades_in_place(self.daemon_version)
	}

	/// Whether restarting this machine's attached daemon
	/// ([`Session::restart_daemon`]) loses nothing as far as it can tell:
	/// it keeps no other window's sessions and serves no other window, and
	/// each of this window's panes there has ended, rests at its shell's
	/// prompt or holds an agent between turns, whose session resumes
	/// (`rests`). False when the daemon can't say (one before
	/// [`wire::PROCS_LEVEL`], a question unanswered). Asks the daemon, so it
	/// blocks while it answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn daemon_restart_loses_nothing(&self) -> bool {
		if self.attached.reopen.has_others() || self.daemon_version < wire::PROCS_LEVEL {
			return false;
		}
		let Some(client) = self.host(LOCAL).and_then(|h| h.client.as_ref()) else {
			return false;
		};
		let Ok(inspect) = client.inspect() else {
			return false;
		};
		let conn = client.conn_id();
		let alone = inspect
			.clients
			.iter()
			.all(|c| c.conn == conn || c.kind == wire::ClientKind::Cli);
		alone
			&& inspect.panes.iter().all(|pane| {
				pane.exited.is_some() || rests(pane, client.process(pane.pane).ok().as_ref())
			})
	}

	/// Restarts this machine's attached daemon as this build's
	/// ([`Client::restart_local`]) and takes its panes' screens afresh, doing
	/// to its programs only what `programs` allows: one that upgrades in
	/// place, unless they must end ([`Programs::End`]), keeps every program
	/// running; else, where they may end, they do: agent panes resume their
	/// omp sessions, agents and editors start again and the rest come back
	/// as shells under their scrollback. Other windows reconnect by
	/// themselves. Toasts say how it went.
	///
	/// Why the daemon runs on unchanged, still attached, when it could not
	/// become this build in place and [`Programs::Keep`] allowed nothing
	/// else: the caller may offer the restart that ends its programs.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restart_daemon(&mut self, programs: Programs) -> Option<String> {
		let _span = tracing::debug_span!("daemon_restart", ?programs).entered();
		let client = self.host(LOCAL).and_then(|h| h.client.clone())?;
		let mut kept = None;
		match client.restart_local(&self.window_key, self.daemon_version, programs) {
			Ok((client, welcome, restart)) => {
				self.drop_terminals(LOCAL, "The session daemon restarted");
				self.join_host(LOCAL, client, welcome, true);
				let sub = match restart {
					Restart::HandedOver => "every program kept running",
					Restart::Restored => {
						"agents and editors started again · other panes restarted as shells"
					},
				};
				self.toasts.push(Toast {
					level: ToastLevel::Success,
					text:  String::from("Restarted the session daemon"),
					sub:   String::from(sub),
					pane:  None,
				});
			},
			Err(RestartError::Kept(why)) => {
				tracing::warn!(why = %why, "session daemon kept running its build");
				self.toasts.push(Toast {
					level: ToastLevel::Error,
					text:  String::from("The session daemon couldn't become this build in place"),
					sub:   format!("{why} · every program kept running"),
					pane:  None,
				});
				kept = Some(why);
			},
			Err(RestartError::Failed(error)) => {
				tracing::warn!(error = %error, "cannot restart session daemon");
				self.toasts.push(Toast {
					level: ToastLevel::Error,
					text:  String::from("Couldn't restart the session daemon"),
					sub:   error,
					pane:  None,
				});
			},
		}
		self.touch();
		kept
	}

	/// Keeps the older daemon [`Session::stale_daemon`] names: this window's
	/// programs run in the window.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn keep_stale_daemon(&mut self) {
		if let Some(stale) = self.stale_daemon.take() {
			self.no_daemon(&stale.reason);
		}
		self.start_waiting();
	}

	/// Says programs run in this window because the daemon is unavailable.
	#[cfg(not(target_arch = "wasm32"))]
	fn no_daemon(&mut self, error: &str) {
		tracing::warn!(error, "session daemon unavailable; running programs in window");
		self.toasts.push(Toast {
			level: ToastLevel::Info,
			text:  String::from("Ephemeral:"),
			sub:   error.to_owned(),
			pane:  None,
		});
	}

	/// Adopts an attached local daemon: ids from its block, and its saved
	/// structure (else a fresh default session).
	pub fn attach(&mut self, client: Client, welcome: Welcome) {
		self.attach_host(LOCAL, client, welcome);
	}

	/// Adopts host `host`'s attached daemon: ids from its block, the
	/// identity it reported, and its saved structure (else a fresh default
	/// session there).
	pub(super) fn attach_host(&mut self, host: HostId, client: Client, welcome: Welcome) {
		self.join_host(host, client, welcome, false);
	}

	/// [`Session::attach_host`]; `rejoin`: this machine's daemon came back
	/// after it went away (keep what the window shows, as for another
	/// window's change).
	fn join_host(&mut self, host: HostId, client: Client, welcome: Welcome, rejoin: bool) {
		if let Some(woken) = &self.woken {
			client.set_woken(woken.clone());
		} else {
			client.set_wake(self.wake.clone());
		}
		// Panes its scripts start from now on get this window's settings,
		// and every pane its scrollback cap. A browser tab is a guest of the
		// machine serving it, whose own settings its daemon has: its page's
		// would turn that machine's prompts and panes to the defaults.
		if !cfg!(target_arch = "wasm32") {
			client.surfaces(self.surface_env);
			client.scrollback(self.scrollback);
			client.lenses(self.settings.lenses_disabled.clone());
			client.native_prompt(self.native_prompt);
			client.prompt_config(self.prompt_config.clone());
			if self.prompt_preview.is_some() {
				client.prompt_preview(self.prompt_preview.clone());
			}
		}
		// Scripts on this machine send their browser ops to its desktop
		// windows: those that drive pages (macOS, Linux, Windows) run them,
		// the others answer `unsupported` (`crate::view::automation`) rather than
		// leave the daemon with no window to answer at all (`no_window`).
		if host == LOCAL
			&& cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))
		{
			client.offer_browsers();
		}
		// Only a view that consumes opens takes them away from the daemon's
		// structure-edit path; a session alone cannot answer relayed calls.
		#[cfg(not(target_arch = "wasm32"))]
		if self.open_routes {
			client.take_opens();
		}
		// What its machine saved and shares, for this window to offer
		// (automation's in-process daemons would share this machine's own).
		#[cfg(not(target_arch = "wasm32"))]
		if host != LOCAL && !self.ephemeral {
			client.shared_hosts();
		}
		#[cfg(not(target_arch = "wasm32"))]
		self.offer_controls(host, &client);
		#[cfg(not(target_arch = "wasm32"))]
		self.offer_relaunch(host, &client);
		#[cfg(not(target_arch = "wasm32"))]
		if host == LOCAL {
			self.daemon_build = welcome.build;
			self.daemon_version = welcome.version;
			#[cfg(target_os = "macos")]
			{
				self.daemon_stale_identity = crate::commit().is_some() && client.runs_other_identity();
			}
			self.daemon_attached();
		}
		// The key this machine's daemon took the window for: a fresh window
		// whose key another window shows gets one of its own. A remote host
		// may give it sessions it kept under another key, which the window
		// asks for again (reconnecting) and closes for good.
		#[cfg(not(target_arch = "wasm32"))]
		let given = if host == LOCAL {
			None
		} else {
			welcome.window.clone()
		};
		if host == LOCAL
			&& let Some(key) = welcome.window
		{
			self.window_key = key;
		}
		let reattach = rejoin || self.host(host).is_some_and(|h| h.client.is_some());
		let Some(h) = self.host_mut(host) else {
			client.detach();
			return;
		};
		h.next = h.next.max(welcome.ids);
		h.identity = Some(welcome.identity);
		h.state = HostState::Connected;
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(given) = &given {
			h.key = Some(given.clone());
		}
		let show = h.show.take();
		if let Some(old) = h.client.replace(client) {
			old.detach();
		}
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(given) = &given {
			self.picked_gone(host, given);
		}
		// Its repositories run there, through this connection, when its
		// daemon runs git sessions (sessions kept from a connection before
		// move to this one).
		self.link_git(host);
		// A remote host's own settings: what the Settings screen shows for
		// its tabs, and whether it updates itself through this window. A
		// new connection may reach another build: asked again.
		if let Some(h) = self.host_mut(host) {
			h.prefs = None;
		}
		self.ask_host_prefs(host);
		// Before the screens restore: they open the lenses its plugins claim.
		self.hear_catalog(host, welcome.plugins.as_deref());
		// Its host halves' widgets follow the welcome when it has some.
		self.set_host_widgets(host, Vec::new());
		if reattach {
			tracing::info!(host, "daemon reattached");
		} else {
			tracing::info!(host, "daemon attached");
		}
		let mut saved = welcome.layout.as_deref().and_then(|json| {
			serde_json::from_str::<Structure>(json)
				.inspect_err(|error| {
					tracing::warn!(host, error = %error, "cannot restore daemon layout");
				})
				.ok()
		});
		// The other windows to open again come with the first window's
		// structure, or alone when it kept none, beside those a restart's
		// replacement restores ([`Session::restore_windows`]).
		if host == LOCAL && !rejoin {
			let kept = saved
				.as_mut()
				.map_or_else(Vec::new, |s| std::mem::take(&mut s.windows));
			if self.attached.reopen.welcome(&self.window_key, kept) {
				self.toasts.push(Toast {
					level: ToastLevel::Info,
					text:  String::from("Only one saved window was opened"),
					sub:   String::from(
						"Your other sessions are kept. Use `tern reopen KEY` to open one.",
					),
					pane:  None,
				});
			}
		}
		// Only a native window reconnects the remote hosts it showed,
		// one whose sessions were all on a remote host (it kept none
		// here) included.
		#[cfg(not(target_arch = "wasm32"))]
		if host == LOCAL
			&& !rejoin
			&& let Some(structure) = &mut saved
		{
			let shown = structure.shown.take();
			self.restore = self.restore.take().map(|_| Restore { shown });
		}
		let saved = saved.filter(|s| !s.spaces.is_empty());
		let mode = match show {
			_ if rejoin => Adopt::Update,
			_ if host == LOCAL => Adopt::Show(Show::Saved),
			Some(show) => Adopt::Show(show),
			None if reattach => Adopt::Update,
			None => Adopt::Join,
		};
		match saved {
			Some(structure) => {
				if host == LOCAL && !rejoin {
					self.attached.open_size = structure.window;
					self.attached.open_at = structure.window_at;
					self.attached.open_zoomed = structure.window_zoomed;
				}
				self.adopt(host, structure, mode);
				let own = serde_json::to_string(&self.structure(host)).unwrap_or_default();
				if let Some(h) = self.host_mut(host) {
					h.published = welcome.layout.unwrap_or_default();
					h.sync.welcomed(h.published.clone(), own);
				}
				// The kept sessions replaced the fresh tab: what the launch
				// asked for opens among them.
				if host == LOCAL && !rejoin {
					self.fresh = None;
					for (cwd, command) in std::mem::take(&mut self.launch) {
						self.open_launch(self.space, cwd, command);
					}
				}
			},
			None => {
				if let Some(h) = self.host_mut(host) {
					h.sync.welcomed(String::new(), String::new());
				}
				self.fresh_host(host, mode);
			},
		}
		self.watch(host);
	}

	/// Gives host `host`, whose daemon kept nothing, one default session
	/// with a tab (this machine: in place of the window's fresh tab, which
	/// never started, where the launch asked for); a remote host asked to
	/// open at a project ([`Session::open_fresh_at`]) gets that session, at
	/// its folder, or with the tab sent there ([`hosts::StartTab`]).
	fn fresh_host(&mut self, host: HostId, mode: Adopt) {
		let mut launch = Vec::new();
		if host == LOCAL {
			let local = |id: &u64| host_of(*id) == LOCAL;
			self.panes.retain(|p| !local(&p.id));
			self.tabs.retain(|t| !local(&t.id));
			self.recent.retain(|s, _| !local(s));
			self.spaces.retain(|s| !local(&s.id));
			self.fresh = None;
			launch = std::mem::take(&mut self.launch);
		} else if !self.host_spaces(host).is_empty() {
			return;
		}
		let id = self.id_on(host);
		let start = self.host_mut(host).and_then(|h| h.start.take());
		let (name, home, sent) = match (host == LOCAL, start) {
			(true, _) => (String::from(DEFAULT_SPACE), self.local_home(), None),
			(false, Some(start)) => (start.name, start.cwd, start.tab),
			(false, None) => (String::from(DEFAULT_SPACE), hosts::remote_home(), None),
		};
		self.spaces.push(Space {
			id,
			name,
			key: super::webdata::space_key(),
			locked: false,
			folded: false,
			note: None,
			park: Park::default(),
		});
		let shown = self.tab().map(|t| t.id);
		let current = self.space;
		match sent {
			Some(sent) => self.open_sent(id, home, &sent),
			None if launch.is_empty() => self.open_tab(id, home),
			None => {},
		}
		for (cwd, command) in launch {
			self.open_launch(id, cwd, command);
		}
		if matches!(mode, Adopt::Show(_)) || self.space_of(current).is_none() {
			self.switch_space(id);
		} else {
			self.space = current;
			self.active = shown
				.and_then(|t| self.tabs.iter().position(|x| x.id == t))
				.unwrap_or(0);
			self.touch();
		}
	}

	/// Opens `sent` in space `space`: its splits built from its spec, each
	/// pane typed its line, its focus and color set; one pane at `home` when
	/// the spec builds nothing.
	pub(crate) fn open_sent(&mut self, space: u64, home: PathBuf, sent: &hosts::StartTab) {
		let (tab, missing) = self.build_tab(space, &sent.spec);
		if !missing.is_empty() {
			tracing::warn!(?missing, "sent tab panes missing");
		}
		let Some(tab) = tab else {
			self.open_tab(space, home);
			return;
		};
		let leaves = self
			.tabs
			.iter()
			.find(|t| t.id == tab)
			.map_or_default(|t| t.root.leaves());
		for (&pane, typed) in leaves.iter().zip(&sent.typed) {
			if let Some(line) = typed
				&& let Some(term) = self.pane_mut(pane).and_then(|p| p.term.as_mut())
			{
				// A new shell takes what is typed before its first prompt.
				term.write(format!("{line}\r").as_bytes());
			}
		}
		if let Some(&focus) = leaves.get(sent.focus)
			&& let Some(at) = self.tabs.iter().position(|t| t.id == tab)
		{
			self.tabs[at].focus = focus;
		}
		self.color_tab(tab, sent.color);
	}

	/// Makes this the window of key `key` (empty: the first window), before
	/// [`Session::attach_daemon`] or [`Session::join_daemon`]: its hosts'
	/// daemons keep its sessions apart from every other window's, and show
	/// it only its own panes.
	pub fn set_window_key(&mut self, key: String) {
		self.window_key = key;
	}

	/// The window key this window attaches as ([`Session::set_window_key`]).
	pub fn window_key(&self) -> &str {
		&self.window_key
	}

	/// Lets this launch's first window reopen its siblings after attaching.
	/// On restart it takes its predecessor's first key as-is. The other
	/// keys and the daemon's detached windows share one startup limit.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restore_windows(&mut self, mut keys: Vec<String>) {
		// The first window's key first: that window carries the account and
		// the updater.
		if let Some(at) = keys.iter().position(String::is_empty) {
			keys[..=at].rotate_right(1);
		}
		let mut keys = keys.into_iter();
		if let Some(first) = keys.next() {
			self.window_key = first;
			self.attached.restore = true;
		}
		self.attached.reopen = StartupWindows::Awaiting(keys.collect());
	}

	/// How this window takes its key as it attaches at launch: as it is for
	/// a restart's replacement ([`Session::restore_windows`]), else afresh
	/// (another window may show it).
	#[cfg(not(target_arch = "wasm32"))]
	const fn boot_attach(&self) -> Attach {
		if self.attached.restore {
			Attach::Restore
		} else {
			Attach::Fresh
		}
	}

	/// The keys of the other windows whose sessions this machine's daemon
	/// keeps but no window shows, as the first window learned them at
	/// launch, and those of the windows a restart restores
	/// ([`Session::restore_windows`]): once, for the view to open each.
	pub fn take_reopen(&mut self) -> Vec<String> {
		self.attached.reopen.take()
	}

	/// Closes this window for good, not as the app quits: each host's
	/// daemon ends its sessions there (unless another window mirrors them)
	/// and forgets them, so no launch reopens them. This machine's daemon
	/// hears it, then the window's connection there ends (its reader would
	/// hold it open until the process exits, the window still listed as
	/// attached); a remote host, which may be out of reach now, through a
	/// worker that outlives the window ([`Session::close_remote`]). While
	/// this machine's daemon is being redialled, the redial's worker says
	/// it there once it reaches one ([`Redial::closed`]). The window
	/// publishes nothing more.
	pub fn close_window(&mut self) {
		#[cfg(not(target_arch = "wasm32"))]
		let key = self.window_key.clone();
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(redial) = self.attached.redial.take() {
			// A window still waiting for its daemon showed none of the
			// sessions there: they stay.
			if !redial.awaited {
				*redial.closed.lock() = true;
			}
			// Reached before the close: the window says it itself.
			if let Ok((client, _)) = redial.rx.try_recv() {
				if !redial.awaited {
					client.close_window();
				}
				client.detach();
			}
		}
		#[cfg(target_arch = "wasm32")]
		{
			self.attached.redial = None;
		}
		for host in &mut self.hosts {
			// A window of the host the user picked to show here is another
			// window's: it stays.
			#[cfg(not(target_arch = "wasm32"))]
			if host.picked.is_some() {
				if let Some(client) = host.client.take() {
					client.detach();
				}
				continue;
			}
			#[cfg(not(target_arch = "wasm32"))]
			if let Some(spec) = host.spec.clone() {
				let key = host.key.clone().unwrap_or_else(|| key.clone());
				Self::close_remote(spec, key, host.client.take());
				continue;
			}
			if let Some(client) = host.client.take() {
				client.close_window();
				client.detach();
			}
		}
		self.attached.closed = true;
	}

	/// Leaves this machine's daemon as the window quits with the app, its
	/// sessions kept for the next launch: its structure goes there once
	/// more, then its connection ends now, after everything it sent, rather
	/// than when the process exits (its reader holds it open until then).
	/// A Tern still tearing down would otherwise go on showing its windows'
	/// keys, and a launch meanwhile would get a key of its own and leave
	/// their sessions running unseen. The daemon keeps them as for any
	/// window that left without closing for good. A connection a redial
	/// reached goes too; remote hosts' end with the process. The window
	/// publishes nothing more.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn leave_daemon(&mut self) {
		self.publish();
		if let Some(redial) = self.attached.redial.take()
			&& let Ok((client, _)) = redial.rx.try_recv()
		{
			client.detach();
		}
		if let Some(client) = self.host_mut(LOCAL).and_then(|h| h.client.take()) {
			client.detach();
		}
		self.attached.closed = true;
	}

	/// Whether this machine's programs run in its daemon.
	pub fn attached(&self) -> bool {
		self.host(LOCAL).is_some_and(|h| h.client.is_some())
	}

	/// Host `host`'s structure in its daemon's ids.
	pub(super) fn structure(&self, host: HostId) -> Structure {
		let on = |id: u64| host_of(id) == host;
		let mut recent: Vec<(u64, u64)> = self
			.recent
			.iter()
			.filter(|(s, _)| on(**s))
			.map(|(&s, &t)| (native(s), native(t)))
			.collect();
		recent.sort_unstable();
		let here = on(self.space);
		let space = if here {
			Some(self.space)
		} else {
			self
				.host(host)
				.and_then(|h| h.space)
				.or_else(|| self.host_spaces(host).first().map(|s| s.id))
		};
		let active = if here {
			self.tab().map(|t| t.id)
		} else {
			space.and_then(|s| self.recent.get(&s).copied())
		};
		let shown = (host == LOCAL && !here)
			.then(|| {
				let address = self.host(host_of(self.space))?.address().to_owned();
				Some(Shown {
					host:  address,
					space: native(self.space),
					tab:   self.tab().map(|t| native(t.id)),
				})
			})
			.flatten();
		Structure {
			spaces: self
				.spaces
				.iter()
				.filter(|s| on(s.id))
				.map(|s| SavedSpace {
					id:     native(s.id),
					name:   s.name.clone(),
					key:    s.key.clone(),
					locked: s.locked,
					folded: s.folded,
					note:   s.note.clone(),
					park:   s.park.filter_map(|id| on(id).then_some(native(id))),
				})
				.collect(),
			space: space.map_or_default(native),
			tabs: self
				.tabs
				.iter()
				.filter(|t| on(t.id))
				.map(|t| {
					let mut root = t.root.clone();
					root.map_ids(native);
					let mut pips = t.pips.clone();
					pips.extend(self.saved_glimpse(t));
					for pip in &mut pips {
						pip.map_ids(native);
					}
					SavedTab {
						id: native(t.id),
						space: native(t.space),
						name: t.name.clone(),
						color: t.color,
						limits: t.limits,
						root,
						focus: native(self.saved_focus(t)),
						zoomed: t.zoomed,
						pips,
						files: self
							.files
							.pins
							.get(&t.id)
							.filter(|k| k.host == host_of(t.id))
							.map(|k| k.path.clone()),
					}
				})
				.collect(),
			active: active.map(native),
			panes: self
				.panes
				.iter()
				.filter(|p| on(p.id) && !self.forgets(p.id))
				.map(|p| SavedPane::of(p, native(p.id)))
				.collect(),
			recent,
			covers: self
				.covers
				.iter()
				.filter(|&&(block, under)| on(block) && on(under))
				.map(|&(block, under)| (native(block), native(under)))
				.collect(),
			shown,
			reveal: None,
			window: (host == LOCAL)
				.then(|| self.attached.open_size.or(self.attached.size))
				.flatten(),
			window_at: (host == LOCAL)
				.then(|| self.attached.open_at.or(self.attached.at))
				.flatten(),
			window_zoomed: host == LOCAL && (self.attached.open_zoomed || self.attached.zoomed),
			windows: Vec::new(),
		}
	}

	/// Sends each attached host its structure when it changed since last
	/// time.
	pub fn publish(&mut self) {
		let _span = tracing::trace_span!("session_publish").entered();
		if self.attached.closed {
			return;
		}
		let ids: Vec<HostId> = self
			.hosts
			.iter()
			.filter(|h| h.client.is_some())
			.map(|h| h.id)
			.collect();
		for id in ids {
			let json = match serde_json::to_string(&self.structure(id)) {
				Ok(json) => json,
				Err(error) => {
					tracing::warn!(host = id, error = %error, "cannot publish session layout");
					continue;
				},
			};
			let Some(host) = self.host_mut(id) else {
				continue;
			};
			if json != host.published
				&& let Some(client) = &host.client
			{
				// An edit of the structure the daemon last kept for this
				// window: refused when another client's came in first,
				// which this window makes its edit again over as it takes
				// it (`Update::Layout`).
				if client.swaps_layouts() {
					let edit = client.publish_over(host.sync.revision, json.clone());
					host.sync.sent(edit, json.clone());
				} else {
					client.publish(json.clone());
				}
				host.published = json;
			}
		}
		// A tab or focus change re-orders the screens to come at once.
		let (order, shown) = self.sync_order();
		self.prioritize(&order, shown);
		#[cfg(any(target_os = "ios", target_os = "android"))]
		self.remember_shown_host();
	}

	/// This window's edits host `host`'s daemon has not kept, when it takes
	/// edits only over the structure they were made from
	/// ([`Client::swaps_layouts`]): the structure the daemon last kept for
	/// this window, and this window's now. `None` unless edits the window
	/// sent wait for their answer (a structure of another client's coming
	/// in now means the daemon refuses them) or it has edits it did not
	/// publish yet.
	fn unkept(&self, host: HostId) -> Option<(Structure, Structure)> {
		let h = self.host(host)?;
		if !h.client.as_ref().is_some_and(Client::swaps_layouts) {
			return None;
		}
		let mine = self.structure(host);
		if !h.sync.waiting() {
			let json = serde_json::to_string(&mine).ok()?;
			if json == h.published || h.sync.as_welcomed(&json) {
				return None;
			}
		}
		Some((h.sync.kept(), mine))
	}

	/// Remembers the remote host whose session the window shows, so the next
	/// launch shows it again ([`Session::restore_hosts`]).
	#[cfg(any(target_os = "ios", target_os = "android"))]
	fn remember_shown_host(&mut self) {
		if self.ephemeral {
			return;
		}
		let Some(address) = self
			.host(host_of(self.space))
			.filter(|h| h.client.is_some())
			.map(|h| h.address())
			.filter(|a| !a.is_empty() && *a != self.attached.last_shown)
			.map(str::to_owned)
		else {
			return;
		};
		if let Err(error) = crate::daemon::remote::set_last_shown(&address) {
			tracing::warn!(error = %error, "cannot remember the host shown");
		}
		self.attached.last_shown = address;
	}

	/// Replaces host `host`'s sessions, tabs and panes with `s` (in its
	/// daemon's ids). Panes this window already shows keep their terminal;
	/// new ones take the screen the daemon sent. Other hosts' stay as they
	/// are.
	fn adopt(&mut self, host: HostId, s: Structure, mode: Adopt) {
		let _span =
			tracing::trace_span!("session_restore", host, tabs = s.tabs.len(), panes = s.panes.len())
				.entered();
		tracing::debug!(host, tabs = s.tabs.len(), panes = s.panes.len(), "session layout adopted");
		let Some(daemon) = self.host(host).and_then(|h| h.client.clone()) else {
			return;
		};
		let tag = |id: u64| tagged(host, id);
		let shown = self.tab().map(|t| t.id);
		let config = profile::config(self.colors, self.scrollback, self.host_lenses(host));
		let mut old: Vec<Pane> = self
			.panes
			.extract_if(.., |p| host_of(p.id) == host)
			.collect();
		// A safe start: a pane whose restore panics is skipped, the others
		// restore (#113).
		let mut skipped = Vec::new();
		for saved in s.panes {
			let (id, label) = (saved.id, saved_label(&saved));
			// AssertUnwindSafe: the restore shares `old` alone (the client
			// and config are only read); a panic loses at most the pane it
			// took out of `old`, the one skipped, and leaves the list whole.
			let restored = crate::unwind::isolate(
				"adopt",
				tag(id),
				AssertUnwindSafe(|| restore_pane(host, saved, &mut old, &daemon, &config)),
			);
			if let Some(pane) = restored {
				self.panes.push(pane);
			} else {
				// Its program goes on in the daemon, out of this window.
				daemon.forget(id);
				skipped.push(label);
			}
		}
		for gone in old.iter().filter(|p| p.body.is_program()) {
			daemon.forget(native(gone.id));
		}
		let at = self
			.spaces
			.iter()
			.position(|x| host_of(x.id) == host)
			.unwrap_or(self.spaces.len());
		// An older structure's sessions have no website data key: each keeps
		// the one this window gave it, else gets one, published with the
		// rest.
		let mut keys: HashMap<u64, String> = self
			.spaces
			.iter()
			.filter(|x| host_of(x.id) == host && !x.key.is_empty())
			.map(|x| (x.id, x.key.clone()))
			.collect();
		// Another window or a script ending sessions: this window's plugins
		// hear of each (`session_ended`).
		let before: Vec<(u64, String)> = self
			.spaces
			.extract_if(.., |x| host_of(x.id) == host)
			.filter(|_| mode == Adopt::Update)
			.map(|x| (x.id, x.name))
			.collect();
		let at = at.min(self.spaces.len());
		let spaces: Vec<Space> = s
			.spaces
			.into_iter()
			.map(|x| Space {
				id:     tag(x.id),
				name:   x.name,
				key:    if x.key.is_empty() {
					keys
						.remove(&tag(x.id))
						.unwrap_or_else(super::webdata::space_key)
				} else {
					x.key
				},
				locked: x.locked,
				folded: x.folded,
				note:   x.note,
				park:   x.park.filter_map(|id| Some(tag(id))),
			})
			.collect();
		self.spaces.splice(at..at, spaces);
		self.tabs.retain(|t| host_of(t.id) != host);
		self.files.pins.retain(|&id, _| host_of(id) != host);
		for t in &s.tabs {
			if let Some(path) = &t.files {
				let key = crate::filetree::RootKey { host, path: path.clone() };
				self.files.pins.insert(tag(t.id), key);
			}
		}
		self.tabs.extend(s.tabs.into_iter().map(|t| {
			let mut root = t.root;
			root.map_ids(tag);
			let mut pips = t.pips;
			for pip in &mut pips {
				pip.map_ids(tag);
			}
			Tab {
				id: tag(t.id),
				space: tag(t.space),
				name: t.name,
				color: t.color,
				limits: t.limits,
				root,
				focus: tag(t.focus),
				zoomed: t.zoomed,
				pips,
				glimpse: None,
			}
		}));
		let closed = self.drop_missing_leaves(host);
		self.settle_parks(host);
		self.rescue_orphans(host, s.active.map(tag));
		self.refill_spaces(&closed);
		self.note_skipped(&skipped);
		// The covers come with the structure: a block another window or a
		// script closed gave its pane back there.
		let known: HashSet<u64> = self.panes.iter().map(|p| p.id).collect();
		self.covers.retain(|&(block, _)| host_of(block) != host);
		self.covers.extend(
			s.covers
				.into_iter()
				.map(|(block, under)| (tag(block), tag(under)))
				.filter(|(block, under)| known.contains(block) && known.contains(under)),
		);
		if mode != Adopt::Update {
			self.recent.retain(|&x, _| host_of(x) != host);
			self
				.recent
				.extend(s.recent.into_iter().map(|(x, t)| (tag(x), tag(t))));
		}
		let (space, active) = match mode {
			Adopt::Show(Show::Saved) => (tag(s.space), s.active.map(tag)),
			Adopt::Show(Show::At(space, tab)) => (tag(space), tab.map(tag)),
			Adopt::Join | Adopt::Update => (self.space, shown),
		};
		let was = self.space;
		// The session this window showed ended elsewhere: back to the one it
		// showed before, as when it ends here.
		let back = (mode == Adopt::Update && self.space_of(space).is_none())
			.then(|| self.came_from(space))
			.flatten();
		let space = if self.space_of(space).is_some() {
			space
		} else if let Some(back) = back {
			back
		} else {
			let first = (host_of(self.space) == host)
				.then(|| self.host_spaces(host).first().map(|x| x.id))
				.flatten();
			match first.or_else(|| self.spaces.first().map(|x| x.id)) {
				Some(id) => id,
				// No session left anywhere: a fresh one.
				None => self.new_space(None),
			}
		};
		self.space = space;
		match active.and_then(|id| {
			self
				.tabs
				.iter()
				.position(|t| t.id == id && t.space == space)
		}) {
			Some(index) => self.active = index,
			None => self.switch_space(space),
		}
		for (id, name) in before {
			if self.space_of(id).is_none() {
				self
					.plugin_events
					.push(crate::plugins::Event::SessionEnded { session: id, name, shown: id == was });
			}
		}
		self.touch();
	}

	/// Takes the leaves naming panes this window doesn't have (skipped as
	/// their restore failed, or named by a structure that lacks them) out of
	/// host `host`'s split trees; a tab of such leaves alone closes. Returns
	/// the tabs closed, each with its session.
	fn drop_missing_leaves(&mut self, host: HostId) -> Vec<(u64, u64)> {
		let known: std::collections::HashSet<u64> = self.panes.iter().map(|p| p.id).collect();
		let mut closed = Vec::new();
		self.tabs.retain_mut(|tab| {
			if host_of(tab.id) != host {
				return true;
			}
			let missing: Vec<u64> = tab
				.root
				.leaves()
				.into_iter()
				.filter(|id| !known.contains(id))
				.collect();
			for pane in missing {
				// `remove` keeps only the root: the tab's last leaf.
				if !tab.root.remove(pane) {
					tracing::warn!(tab = tab.id, pane, "tab of a missing pane closed");
					closed.push((tab.id, tab.space));
					return false;
				}
				tracing::warn!(tab = tab.id, pane, "missing pane taken out of its tab");
			}
			true
		});
		closed
	}

	/// Opens a fresh tab in each session whose tabs in `closed` (tab,
	/// session: [`Self::drop_missing_leaves`]) were all it had, so no
	/// session is left, or published, without a tab.
	fn refill_spaces(&mut self, closed: &[(u64, u64)]) {
		let mut spaces: Vec<u64> = closed.iter().map(|&(_, space)| space).collect();
		spaces.sort_unstable();
		spaces.dedup();
		for space in spaces {
			if self.space_of(space).is_none() || self.tabs.iter().any(|t| t.space == space) {
				continue;
			}
			let cwd = if host_of(space) == LOCAL {
				self.local_home()
			} else {
				hosts::remote_home()
			};
			tracing::warn!(space, "session of missing panes alone given a fresh tab");
			self.open_tab(space, cwd);
		}
	}

	/// Tells the user which blocks a restore skipped ([`crate::unwind`]),
	/// by `labels`.
	fn note_skipped(&mut self, labels: &[String]) {
		let text = match labels.len() {
			0 => return,
			1 => String::from("Couldn't restore a block"),
			n => format!("Couldn't restore {n} blocks"),
		};
		self.toasts.push(Toast {
			level: ToastLevel::Error,
			text,
			sub: labels.join("; "),
			pane: None,
		});
	}

	/// Leaves out pane `id`, whose view panicked as it opened
	/// ([`crate::unwind`]), as a restore skips a pane: its program goes on
	/// in its daemon, out of this window; a block opened over a pane gives
	/// that pane its slot back; a tab of it alone closes.
	pub(crate) fn skip_pane(&mut self, id: u64) {
		let Some(at) = self.panes.iter().position(|p| p.id == id) else {
			return;
		};
		let label = self.panes.remove(at).label();
		let host = host_of(id);
		if let Some(client) = self.host(host).and_then(|h| h.client.as_ref()) {
			client.forget(native(id));
		}
		self.uncover(id);
		self
			.covers
			.retain(|&(block, under)| block != id && under != id);
		let shown = self.tab().map(|t| t.id);
		let closed = self.drop_missing_leaves(host);
		for &(tab, _) in &closed {
			self
				.plugin_events
				.push(crate::plugins::Event::TabClosed { tab });
		}
		self.settle_parks(host);
		self.rescue_orphans(host, shown);
		self.refill_spaces(&closed);
		match shown.and_then(|t| self.tabs.iter().position(|x| x.id == t)) {
			Some(index) => self.active = index,
			None => self.switch_space(self.space),
		}
		self
			.plugin_events
			.push(crate::plugins::Event::PaneClosed { pane: id });
		self.note_skipped(&[label]);
		self.touch();
	}

	/// Lets pane `id` (tagged) go to another window of this process, its
	/// program running on ([`Session::release_pane`]): its daemon
	/// connection keeps no mirror of it any more, and no screen, scrollback
	/// page or start waits for it here.
	pub(super) fn let_go(&mut self, id: u64) {
		if let Some(client) = self.host(host_of(id)).and_then(|h| h.client.as_ref()) {
			client.forget(native(id));
		}
		self.attached.histories.retain(|(pane, _)| *pane != id);
		self.attached.resyncs.remove(&id);
		self.attached.deferred.remove(&id);
	}

	/// Applies what every host's daemon sent since the last call; true when
	/// anything changed.
	pub(super) fn apply_daemon(&mut self) -> bool {
		let mut changed = self.poll_redial();
		let ids: Vec<HostId> = self
			.hosts
			.iter()
			.filter(|h| h.client.is_some())
			.map(|h| h.id)
			.collect();
		let (order, shown) = self.sync_order();
		self.prioritize(&order, shown);
		self.attached.restoring = false;
		let mut restored = Restored::default();
		for id in ids {
			changed |= self.apply_host(id, &order, shown, &mut restored);
		}
		changed | self.restore_history()
	}

	/// The panes (tagged ids) in the order the window wants their screens,
	/// and how many lead it on screen: the focused pane, the rest of its
	/// tab's, the current space's parked panes (their cards show them:
	/// [`Park::newest`]), those of its other tabs (the nearest first), then
	/// the other spaces' tabs' and parked panes. The stage warms the tabs'
	/// panes up in this order too (`view::stage`).
	pub(crate) fn sync_order(&self) -> (Vec<u64>, usize) {
		fn add(order: &mut Vec<u64>, tab: &Tab) {
			for pane in std::iter::once(tab.focus).chain(tab.visible()) {
				if !order.contains(&pane) {
					order.push(pane);
				}
			}
		}
		let mut order: Vec<u64> = Vec::with_capacity(self.panes.len());
		if let Some(tab) = self.tab() {
			add(&mut order, tab);
		}
		let shown = order.len();
		order.extend(self.park().newest());
		let mut near = self.space_tabs(self.space);
		near.sort_by_key(|&i| i.abs_diff(self.active));
		for i in near {
			add(&mut order, &self.tabs[i]);
		}
		for space in self.spaces.iter().filter(|s| s.id != self.space) {
			for tab in self.tabs.iter().filter(|t| t.space == space.id) {
				add(&mut order, tab);
			}
			order.extend(space.park.newest());
		}
		(order, shown)
	}

	/// Tells each host's daemon the order of its panes `order` (tagged ids,
	/// the first `shown` on screen) ([`Client::prioritize`]).
	fn prioritize(&self, order: &[u64], shown: usize) {
		for host in &self.hosts {
			let Some(client) = &host.client else {
				continue;
			};
			let of_host = |ids: &[u64]| -> Vec<u64> {
				ids.iter()
					.filter(|&&id| host_of(id) == host.id)
					.map(|&id| native(id))
					.collect()
			};
			let shown = of_host(&order[..shown]).len();
			client.prioritize(&of_host(order), shown);
		}
	}

	/// Asks for the next older scrollback page of each pane on screen whose
	/// view was scrolled to the top of what it holds
	/// ([`Client::want_history`]), as far as the scrollback keeps lines.
	pub fn want_scrolled_history(&self) {
		let Some(tab) = self.tab() else {
			return;
		};
		for id in tab.visible() {
			let Some(screen) = self
				.pane(id)
				.and_then(|p| p.term.as_ref())
				.map(|t| t.screen())
			else {
				continue;
			};
			let held = screen.history_len();
			let top = screen.display_offset() > 0 && screen.display_offset() == held;
			if top
				&& held < self.scrollback
				&& let Some(client) = self.host(host_of(id)).and_then(|h| h.client.as_ref())
			{
				client.want_history(native(id));
			}
		}
	}

	/// Puts the oldest scrollback page whose pane has a terminal on its
	/// screen (one a poll: a page can take milliseconds); true when one
	/// was.
	fn restore_history(&mut self) -> bool {
		if self.attached.histories.is_empty() {
			return false;
		}
		// Pages of panes since closed go; those of panes whose terminal is
		// still to come keep for a later poll.
		let mut pages = std::mem::take(&mut self.attached.histories);
		pages.retain(|(id, _)| self.pane(*id).is_some() || self.mirror_host(*id).is_some());
		let ready = pages.iter().position(|(id, _)| self.has_terminal(*id));
		let page = ready.and_then(|at| pages.remove(at));
		self.attached.restoring |= pages.iter().any(|(id, _)| self.has_terminal(*id));
		self.attached.histories = pages;
		let Some((id, bytes)) = page else {
			return false;
		};
		if let Some(term) = self.term_or_mirror_mut(id)
			&& let Err(error) = term.screen_mut().restore_history(&bytes)
		{
			tracing::warn!(id, error = %error, "cannot restore pane history");
		}
		true
	}

	/// Whether pane or tmux pane mirror `id` has a terminal.
	fn has_terminal(&self, id: u64) -> bool {
		match self.pane(id) {
			Some(pane) => pane.term.is_some(),
			None => self.mirror_term(id).is_some(),
		}
	}

	/// Whether pane `id`'s daemon runs it and its screen is still to come
	/// ([`Client::screen_due`]).
	pub(super) fn screen_due(&self, id: u64) -> bool {
		self
			.host(host_of(id))
			.and_then(|h| h.client.as_ref())
			.is_some_and(|client| client.screen_due(native(id)))
	}

	/// Starts the panes of host `host` that [`Session::start_waiting`] left
	/// to `daemon` once it says it runs them no more (it listed the panes
	/// it runs without them, or found one gone as the window asked for its
	/// screen), as `start_waiting` would have; forgets those that took their
	/// screen, ended or closed meanwhile. True when one started.
	fn start_gone(&mut self, host: HostId, daemon: &Client) -> bool {
		if self.attached.deferred.is_empty() {
			return false;
		}
		let ids: Vec<u64> = self
			.attached
			.deferred
			.iter()
			.copied()
			.filter(|&id| host_of(id) == host)
			.collect();
		let mut started = false;
		for id in ids {
			let waits = self
				.pane(id)
				.is_some_and(|p| p.term.is_none() && p.body.is_program() && p.alive());
			if !waits {
				self.attached.deferred.remove(&id);
			} else if !daemon.screen_due(native(id)) {
				tracing::info!(id, "daemon runs no such pane; starting it");
				self.attached.deferred.remove(&id);
				self.start(id);
				started = true;
			}
		}
		started
	}

	/// Gives host `host`'s panes that wait for a terminal the screens that
	/// came for them (those marked lost with their host's last connection
	/// included, and those a reconnect re-sent, [`Update::Resync`]), in the
	/// order the window wants them (`order`, tagged ids:
	/// [`Session::sync_order`]): the first `shown`, on screen, all; the
	/// others a few a poll ([`RESTORES`], [`RESTORE_BUDGET`]); true when one
	/// was.
	fn restore_screens(
		&mut self,
		host: HostId,
		daemon: &Client,
		config: &stencil_term::Config,
		order: &[u64],
		shown: usize,
		restored: &mut Restored,
	) -> bool {
		// Each with its place in the order: past it, as the session lists them.
		let place = |id: u64| order.iter().position(|&p| p == id).unwrap_or(order.len());
		let mut waiting: Vec<(usize, usize)> = self
			.panes
			.iter()
			.enumerate()
			.filter(|(_, p)| {
				host_of(p.id) == host
					&& (self.attached.resyncs.contains(&p.id)
						|| (p.term.is_none() && p.body.is_program() && p.exited.is_none()))
					&& daemon.screen_waits(native(p.id))
			})
			.map(|(i, p)| (place(p.id), i))
			.collect();
		waiting.sort_unstable();
		let mut changed = false;
		for (at, i) in waiting {
			let pane = &mut self.panes[i];
			let on_screen = at < shown;
			if !on_screen && !restored.room() {
				self.attached.restoring = true;
				break;
			}
			if let Some(term) = daemon.take_terminal(native(pane.id), config.clone()) {
				pane.term = Some(term);
				pane.error = None;
				seed(pane);
				self.attached.resyncs.remove(&pane.id);
				changed = true;
				if !on_screen {
					restored.one();
				}
			}
		}
		changed
	}

	/// Applies what host `host`'s daemon sent since the last call; `order`:
	/// the panes as the window wants their screens (tagged ids), the first
	/// `shown` on screen ([`Session::sync_order`]).
	fn apply_host(
		&mut self,
		host: HostId,
		order: &[u64],
		shown: usize,
		restored: &mut Restored,
	) -> bool {
		let _span = tracing::trace_span!("daemon_updates", host).entered();
		let Some(daemon) = self.host(host).and_then(|h| h.client.clone()) else {
			return false;
		};
		let tag = |id: u64| tagged(host, id);
		let updates = daemon.updates();
		let mut changed = !updates.is_empty();
		let config = profile::config(self.colors, self.scrollback, self.host_lenses(host));
		// tmux pane mirrors whose screen arrived after the view named them.
		for mirror in self
			.panes
			.iter_mut()
			.filter(|p| host_of(p.id) == host)
			.filter_map(|p| p.tmux.as_mut())
			.flat_map(|t| &mut t.mirrors)
			.filter(|m| m.term.is_none())
		{
			if let Some(term) = daemon.take_terminal(native(mirror.id), config.clone()) {
				mirror.term = Some(term);
				changed = true;
			}
		}
		for update in updates {
			tracing::trace!(
				host,
				kind = match &update {
					Update::History { .. } => "history",
					Update::Layout { .. } => "layout",
					Update::LayoutSwapped { .. } => "layout_swapped",
					Update::Failed { .. } => "failed",
					Update::Resync { .. } => "resync",
					Update::Link(_) => "link",
					Update::Lost => "lost",
					Update::BrowserCall { .. } => "browser_call",
					Update::ControlCall { .. } => "control_call",
					Update::Relaunch => "relaunch",
					Update::RestartFailed(_) => "restart_failed",
					Update::Quit => "quit",
					Update::Show(_) => "show",
					Update::Plugins { .. } => "plugins",
					Update::HostSettings { .. } => "host_settings",
					Update::SharedHosts(_) => "shared_hosts",
					Update::LensView { .. } => "lens_view",
					Update::Effects(_) => "effects",
					Update::Widgets(_) => "widgets",
					Update::Prompt { .. } => "prompt",
					Update::OpenCall { .. } => "open_call",
					Update::Tmux { .. } => "tmux",
				},
				"daemon message received"
			);
			match update {
				Update::History { pane, bytes } => {
					self.attached.histories.push_back((tag(pane), bytes));
				},
				Update::Layout { json, revision } => {
					if let Ok(structure) =
						serde_json::from_str::<Structure>(&json).inspect_err(|error| {
							tracing::warn!(host, error = %error, "cannot decode daemon layout");
						})
						&& !structure.spaces.is_empty()
					{
						let reveal = structure.reveal;
						self.note_changed_tabs(host, &structure);
						// This window's edits the daemon has not kept (sent
						// and refused, this one having come in first, or not
						// sent yet) go again over it, and out once more.
						let unkept = self.unkept(host);
						let rebased = unkept.is_some();
						let structure = match unkept {
							Some((kept, mine)) => {
								tracing::debug!(host, revision, "window edits made again over another's");
								layout_sync::rebase(&kept, &mine, structure)
							},
							None => structure,
						};
						self.adopt(host, structure, Adopt::Update);
						if let Some(pane) = reveal {
							self.focus(tag(pane));
						}
						// What this window would publish now, not what it
						// adopted: its own session, tab and size differ from
						// the sender's, and publishing that difference back
						// would have the two clients re-adopt each other's
						// structure on every frame.
						let own = serde_json::to_string(&self.structure(host)).inspect_err(|error| {
							tracing::warn!(host, error = %error, "cannot serialize adopted layout");
						});
						if let Some(h) = self.host_mut(host) {
							match own {
								Ok(own) if !rebased => {
									h.sync.took(revision, own.clone());
									h.published = own;
								},
								// Its edits made again go out with the next
								// publish.
								_ => {
									h.sync.took(revision, json);
									h.published = String::new();
								},
							}
						}
					} else if let Some(h) = self.host_mut(host) {
						// Not taken (it has no session): this window's next
						// edit goes over it.
						h.sync.took(revision, json);
					}
				},
				Update::LayoutSwapped { id, swapped, revision } => {
					if !swapped {
						tracing::debug!(host, id, revision, "daemon kept another client's layout");
					}
					if let Some(h) = self.host_mut(host) {
						h.sync.answered(id, swapped, revision);
					}
				},
				Update::Failed { pane, error } => {
					tracing::warn!(host, id = pane, error = %error, "daemon could not start pane");
					let mut what = "shell";
					if let Some(p) = self.pane_mut(tag(pane)) {
						p.term = None;
						p.error = Some(error.clone());
						if p.plugin.is_some() {
							what = "block";
						}
					}
					self.toasts.push(Toast {
						level: ToastLevel::Error,
						text:  format!("Could not start the {what}"),
						sub:   error,
						pane:  Some(tag(pane)),
					});
				},
				Update::Resync { pane } => {
					// The link came back: the daemon re-sent the screen, and
					// the scrollback that waits went with the old one.
					self.attached.histories.retain(|(id, _)| *id != tag(pane));
					if self.mirror_host(tag(pane)).is_some() {
						let term = daemon.take_terminal(pane, config.clone());
						let mirror = self
							.panes
							.iter_mut()
							.filter_map(|p| p.tmux.as_mut())
							.find_map(|t| t.mirror_mut(tag(pane)));
						if let Some(mirror) = mirror {
							mirror.term = term;
						}
					} else if self.pane(tag(pane)).is_some() {
						self.attached.resyncs.insert(tag(pane));
					}
				},
				Update::Link(link) => {
					if self.link_changed(host, link) {
						self.relist(host);
					}
				},
				Update::Lost => self.lose_host(host),
				Update::BrowserCall { call, json, conn } => {
					self.queue_browser_call(host, &daemon, (call, conn), json);
				},
				#[cfg(not(target_arch = "wasm32"))]
				Update::ControlCall { call, line, conn } => {
					self.hear_control_call(host, &daemon, (call, conn), line);
				},
				#[cfg(target_arch = "wasm32")]
				Update::ControlCall { .. } => {},
				#[cfg(not(target_arch = "wasm32"))]
				Update::Relaunch => self.hear_relaunch(host),
				#[cfg(target_arch = "wasm32")]
				Update::Relaunch => {},
				// A restart this window would have left failed: it stays, on
				// the daemon as it was, and says so.
				Update::RestartFailed(error) => {
					if host == LOCAL {
						#[cfg(not(target_arch = "wasm32"))]
						{
							self.relaunch = false;
						}
						self.toasts.push(Toast {
							level: ToastLevel::Error,
							text:  String::from("Couldn't restart Tern"),
							sub:   error,
							pane:  None,
						});
					}
				},
				#[cfg(not(target_arch = "wasm32"))]
				Update::Quit => self.hear_quit(host),
				#[cfg(not(target_arch = "wasm32"))]
				Update::Show(what) => self.hear_show(host, what),
				#[cfg(target_arch = "wasm32")]
				Update::Quit | Update::Show(_) => {},
				Update::Plugins { catalog, plugin } => self.hear_reload(host, &catalog, &plugin),
				Update::HostSettings { settings, error } => {
					self.hear_host_prefs(host, &settings, error);
				},
				Update::SharedHosts(hosts) => self.hear_shared_hosts(host, hosts),
				Update::LensView { pane, block, view } => {
					self.hear_lens_view(tag(pane), block, view);
				},
				Update::Effects(json) => self.hear_effects(&json),
				Update::Widgets(json) => self.hear_widgets(host, &json),
				// A pane whose screen has not come yet takes it with its
				// screen.
				Update::Prompt { pane } => {
					if let Some(term) = self.pane_mut(tag(pane)).and_then(|p| p.term.as_mut())
						&& let Some(news) = daemon.take_prompt(pane)
					{
						news.apply(term.screen_mut());
					}
				},
				#[cfg(not(target_arch = "wasm32"))]
				Update::OpenCall { call, request } => {
					self.hear_open_call(host, &daemon, call, &request);
				},
				#[cfg(target_arch = "wasm32")]
				Update::OpenCall { .. } => {},
				Update::Tmux { pane, view } => {
					let view = view.map(|v| super::tmux::tagged(host, v));
					self.hear_tmux(&daemon, tag(pane), view, &config);
				},
			}
		}
		// After the updates: a lost host has no screens to give.
		if self.host(host).is_some_and(|h| h.client.is_some()) {
			changed |= self.restore_screens(host, &daemon, &config, order, shown, restored);
			changed |= self.start_gone(host, &daemon);
		}
		changed | self.hear_host(host)
	}

	/// Host `host`'s daemon went away. This machine's: its panes end here
	/// (↵ restarts one in this process) and new ones run locally. A remote
	/// host's: its panes stay, marked, until a retry reattaches them.
	fn lose_host(&mut self, host: HostId) {
		tracing::info!(host, "daemon detached");
		let Some(h) = self.host_mut(host) else {
			return;
		};
		h.client = None;
		// Asked again from the next daemon (perhaps another build).
		h.prefs = None;
		let name = h.name.clone();
		let address = h.address().to_owned();
		let local = host == LOCAL;
		if !local && !matches!(h.state, HostState::Failed(_)) {
			h.state = HostState::Failed(String::from("the connection closed"));
		}
		self.melt |= local;
		self.attached.presence.remove(&host);
		if local {
			// A browser tab always attaches as the first window.
			#[cfg(target_arch = "wasm32")]
			let redial = Some(Redial { rx: redial(self.wake.clone()) });
			// One its user stopped stays stopped.
			#[cfg(not(target_arch = "wasm32"))]
			let redial =
				(!self.daemon_stopped()).then(|| redial(self.wake.clone(), self.window_key.clone()));
			self.attached.redial = redial;
		}
		let error = if local {
			String::from("The session daemon stopped")
		} else {
			format!("Lost the connection to {name}")
		};
		self.drop_terminals(host, &error);
		// A remote host whose notices are off shows the loss only in its
		// status.
		if !local && !self.host_notices(&address) {
			self.touch();
			return;
		}
		let (text, sub) = if local {
			(
				String::from("Lost the session daemon"),
				// A browser tab has no programs of its own to restart.
				String::from(if cfg!(target_arch = "wasm32") {
					"Reconnecting…"
				} else {
					"Reconnecting… · press ↵ in a pane to restart it here"
				}),
			)
		} else {
			(
				format!("Lost {name}"),
				String::from("Its programs keep running there · retry from the host's menu"),
			)
		};
		self
			.toasts
			.push(Toast { level: ToastLevel::Error, text, sub, pane: None });
		self.touch();
	}

	/// Ends the terminals host `host`'s daemon fed, which is gone: `error`
	/// shows in their panes until a daemon sends their screens again
	/// ([`Session::adopt`] takes them for panes without one).
	fn drop_terminals(&mut self, host: HostId, error: &str) {
		// Their scrollback and fresh screens went with them.
		self
			.attached
			.histories
			.retain(|(id, _)| host_of(*id) != host);
		self.attached.resyncs.retain(|id| host_of(*id) != host);
		for pane in self.panes.iter_mut().filter(|p| host_of(p.id) == host) {
			if pane
				.term
				.as_ref()
				.is_some_and(stencil_term::Terminal::is_remote)
			{
				pane.term = None;
				pane.running = None;
				pane.error = Some(error.to_owned());
			}
			// The daemon watching its tmux client is gone with its mirrors.
			pane.tmux = None;
		}
	}

	/// Re-attaches to this machine's daemon once the redial reached one:
	/// its structure and screens (restored ones after a crash) replace what
	/// the lost daemon ran, in place; true when it did.
	fn poll_redial(&mut self) -> bool {
		let Some(redial) = &self.attached.redial else {
			return false;
		};
		#[cfg(not(target_arch = "wasm32"))]
		if redial.awaited {
			return self.poll_awaited();
		}
		let Ok((client, welcome)) = redial.rx.try_recv() else {
			return false;
		};
		self.attached.redial = None;
		self.join_host(LOCAL, client, welcome, true);
		self.toasts.push(Toast {
			level: ToastLevel::Success,
			text:  String::from("Reconnected"),
			sub:   String::from("The session daemon is back"),
			pane:  None,
		});
		self.touch();
		true
	}

	/// Opens this machine's daemon's sessions once the wait for it reached
	/// it ([`Session::wait_for_daemon`]), or runs this machine's panes in
	/// the window once the wait ran out; true when either happened.
	#[cfg(not(target_arch = "wasm32"))]
	fn poll_awaited(&mut self) -> bool {
		let Some(redial) = &self.attached.redial else {
			return false;
		};
		let reached = match redial.rx.try_recv() {
			Ok(reached) => Some(reached),
			Err(flume::TryRecvError::Disconnected) => None,
			Err(flume::TryRecvError::Empty) => return false,
		};
		self.attached.redial = None;
		match reached {
			Some((client, welcome)) => {
				tracing::info!("session daemon answered");
				self.attach(client, welcome);
				self.toasts.push(Toast {
					level: ToastLevel::Success,
					text:  String::from("The session daemon answered"),
					sub:   String::from("This window's sessions are open"),
					pane:  None,
				});
			},
			None => self
				.no_daemon(&format!("the session daemon did not answer within {} s", AWAIT.as_secs())),
		}
		self.start_waiting();
		self.touch();
		true
	}

	/// Starts following who else is attached to host `host`: its client
	/// events, and (from a worker) the clients already there; and where its
	/// panes are (from the same worker: the structure may name where they
	/// were) and their programs move to ([`Session::hear_moved`]).
	fn watch(&mut self, host: HostId) {
		let Some(client) = self.host(host).and_then(|h| h.client.clone()) else {
			return;
		};
		let feed = client.subscribe(
			Events::CLIENT_CONNECTED
				.with(Events::CLIENT_LEFT)
				.with(Events::LAYOUT_CHANGED)
				.with(Events::CWD_CHANGED),
		);
		let me = client.conn_id();
		let listed = self.inspect_later(host, client);
		self.attached.presence.insert(host, Presence {
			feed: Some(feed),
			listed,
			me,
			..Presence::default()
		});
	}

	/// Asks host `host`'s daemon (`client`) what it holds, on a worker:
	/// the answer arrives on the receiver, which closes when there is none.
	fn inspect_later(&self, host: HostId, client: Client) -> Option<Receiver<Inspect>> {
		let (tx, rx) = flume::unbounded();
		let wake = self.wake.clone();
		let spawned = stencil_thread::Builder::new("tern-presence", stencil_thread::Qos::User).spawn(
			move || {
				if let Ok(inspect) = client.inspect().inspect_err(|error| {
					tracing::warn!(host, error = %error, "cannot inspect daemon");
				}) && tx.send(inspect).is_ok()
				{
					wake.wake();
				}
			},
		);
		if let Err(error) = &spawned {
			tracing::warn!(host, error = %error, "cannot start daemon presence worker");
		}
		spawned.is_ok().then_some(rx)
	}

	/// Asks host `host`'s daemon again where its panes are: its link came
	/// back, and the moves it announced meanwhile were lost.
	fn relist(&mut self, host: HostId) {
		let Some(client) = self.host(host).and_then(|h| h.client.clone()) else {
			return;
		};
		let Some(p) = self.attached.presence.get(&host) else {
			return;
		};
		let sent = p.feed.as_ref().map_or_default(EventFeed::drain);
		self.ask_again(host, sent, |s| s.inspect_later(host, client));
	}

	/// Applies `sent`, the events host `host`'s feed held before its daemon
	/// is asked again where its panes are, then asks (`ask`). The feed
	/// delivers in the daemon's order, and what it held arrived before the
	/// question left, so the answer is newer than all of it (a move buffered
	/// before the link dropped must not outweigh where the pane went
	/// meanwhile); only what the feed tells from now on is newer than the
	/// answer.
	fn ask_again(
		&mut self,
		host: HostId,
		sent: Vec<Event>,
		ask: impl FnOnce(&Self) -> Option<Receiver<Inspect>>,
	) {
		self.hear_events(host, sent);
		let relisted = ask(self);
		if let Some(p) = self.attached.presence.get_mut(&host) {
			p.moved.clear();
			p.stale = true;
			p.relisted = relisted;
		}
	}

	/// Applies host `host`'s client events, the list of clients once it
	/// arrived, the omp sessions its panes run
	/// ([`Pane::listed_omp_session`](crate::session::Pane::listed_omp_session))
	/// and the directories its panes moved to; true when who is attached or
	/// a pane's directory changed.
	fn hear_host(&mut self, host: HostId) -> bool {
		let Some(p) = self.attached.presence.get(&host) else {
			return false;
		};
		let events = p.feed.as_ref().map_or_default(EventFeed::drain);
		let mut changed = self.hear_events(host, events);
		let Some(p) = self.attached.presence.get_mut(&host) else {
			return changed;
		};
		let listed = answer(&mut p.listed).map(|inspect| {
			let before: Vec<ClientInfo> = std::mem::take(&mut p.peers);
			p.peers = inspect
				.clients
				.into_iter()
				.filter(|c| c.conn != p.me && !p.seen.contains(&c.conn))
				.chain(before)
				.collect();
			p.seen.clear();
			changed = true;
			inspect.panes
		});
		let listed = listed.filter(|_| !p.stale);
		// A re-inspection after the link came back is the newer answer.
		let relisted = answer(&mut p.relisted).map(|inspect| inspect.panes);
		let mut dirs = relisted.or(listed).unwrap_or_default();
		let omp: Vec<(u64, Option<String>)> = dirs
			.iter_mut()
			.map(|d| (tagged(host, d.pane), d.omp_session_file.take()))
			.collect();
		// A pane the feed told moved since the question was asked is where
		// the feed said: the daemon only tells moves, in order, so its last
		// one is at least as new as the answer.
		dirs.retain(|d| !p.moved.contains(&d.pane));
		if p.listed.is_none() && p.relisted.is_none() {
			p.moved.clear();
		}
		let dirs: Vec<_> = dirs
			.into_iter()
			.map(|d| (tagged(host, d.pane), d.cwd, d.followed))
			.collect();
		for (id, file) in omp {
			if let Some(pane) = self.pane_mut(id) {
				pane.listed_omp_session = file;
			}
		}
		for (pane, cwd, followed) in dirs {
			changed |= self.hear_moved(pane, cwd, followed);
		}
		changed
	}

	/// Applies `events` from host `host`'s feed: who came and left, who
	/// last changed the structure and where panes moved (noted in
	/// [`Presence::moved`] while an inspection is on its way); true when
	/// who is attached or a pane's directory changed.
	fn hear_events(&mut self, host: HostId, events: Vec<Event>) -> bool {
		let Some(p) = self.attached.presence.get_mut(&host) else {
			return false;
		};
		let mut changed = false;
		let mut moved = Vec::new();
		let asking = p.listed.is_some() || p.relisted.is_some();
		for event in events {
			match event {
				Event::CwdChanged { pane, cwd, followed } => {
					if asking {
						p.moved.push(pane);
					}
					moved.push((tagged(host, pane), cwd, followed));
				},
				Event::ClientConnected(info) => {
					p.seen.push(info.conn);
					p.peers.push(info);
					changed = true;
				},
				Event::ClientLeft(info) => {
					p.seen.push(info.conn);
					p.peers.retain(|c| c.conn != info.conn);
					if p.editor == Some(info.conn) {
						p.editor = None;
					}
					changed = true;
				},
				Event::LayoutChanged { by } => {
					changed |= p.editor != Some(by);
					p.editor = Some(by);
				},
				_ => {},
			}
		}
		for (pane, cwd, followed) in moved {
			changed |= self.hear_moved(pane, cwd, followed);
		}
		changed
	}

	/// Pane `id`'s directory as its daemon tells it ([`Event::CwdChanged`],
	/// or an inspection's [`crate::daemon::wire::PaneInfo`] on attaching and
	/// after the link came back): how a pane whose shell reports none (an
	/// agent) follows where its program works, e.g. an omp that resumed a
	/// session in another project, and a pane running tmux where the tmux
	/// pane it shows works (`followed`: tmux keeps its shells' reports to
	/// itself). Otherwise a pane whose shell reported its own (OSC 7, read
	/// here with its host) keeps that, coming back to it from a tmux
	/// directory once the daemon says the pane is there again; true when the
	/// directory changed.
	fn hear_moved(&mut self, id: u64, cwd: String, followed: bool) -> bool {
		if cwd.is_empty() {
			return false;
		}
		let path = PathBuf::from(&cwd);
		let Some(pane) = self.pane(id) else {
			return false;
		};
		let own = pane.term.as_ref().map(stencil_term::Terminal::screen);
		let own_host = own
			.filter(|s| s.cwd() == Some(path.as_path()))
			.and_then(|s| s.cwd_host())
			.filter(|h| !hosts::names_machine_of(&self.hosts, hosts::host_of(id), h))
			.map(str::to_owned);
		let back_to_own = own.and_then(|s| s.cwd()) == Some(path.as_path());
		if pane.cwd == path || (pane.cwd_reported && !followed && !back_to_own) {
			return false;
		}
		let Some(pane) = self.pane_mut(id) else {
			return false;
		};
		tracing::debug!(id, path = %cwd, followed, "pane directory followed its program");
		pane.cwd = path;
		pane.cwd_host = own_host;
		self
			.plugin_events
			.push(crate::plugins::Event::Cwd { pane: id, path: cwd });
		true
	}

	/// Counts the tabs of host `host` that another client's structure `s`
	/// adds or changes, for the tab bar to flash.
	fn note_changed_tabs(&mut self, host: HostId, s: &Structure) {
		let mine = self.structure(host);
		for tab in &s.tabs {
			let same = mine.tabs.iter().find(|t| t.id == tab.id).is_some_and(|t| {
				t.name == tab.name
					&& t.color == tab.color
					&& t.root == tab.root
					&& t.zoomed == tab.zoomed
			});
			if !same {
				*self
					.attached
					.changed
					.entry(tagged(host, tab.id))
					.or_default() += 1;
			}
		}
	}

	/// The others attached to host `host`'s daemon (windows, scripts,
	/// remote clients), in the order they came.
	pub fn peers(&self, host: HostId) -> &[ClientInfo] {
		self
			.attached
			.presence
			.get(&host)
			.map_or_default(|p| p.peers.as_slice())
	}

	/// The peer on host `host` that last changed the structure there.
	pub fn peer_editor(&self, host: HostId) -> Option<u64> {
		self.attached.presence.get(&host).and_then(|p| p.editor)
	}

	/// How often another client changed tab `tab` while this window showed
	/// it (the tab bar flashes it at each change).
	pub fn peer_changes(&self, tab: u64) -> u32 {
		self.attached.changed.get(&tab).copied().unwrap_or(0)
	}

	/// Shows `peer` attached to host `host` (automation: goldens stage
	/// others in the session).
	pub fn stage_peer(&mut self, host: HostId, peer: ClientInfo) {
		let p = self.attached.presence.entry(host).or_default();
		p.peers.retain(|c| c.conn != peer.conn);
		p.peers.push(peer);
		self.touch();
	}

	/// Drops the peers on host `host` that came from `from` (automation);
	/// false when none did.
	pub fn drop_peer(&mut self, host: HostId, from: &str) -> bool {
		let Some(p) = self.attached.presence.get_mut(&host) else {
			return false;
		};
		let before = p.peers.len();
		p.peers
			.retain(|c| c.identity.hops.first().is_none_or(|hop| hop.from != from));
		let dropped = p.peers.len() != before;
		if dropped {
			self.touch();
		}
		dropped
	}

	/// Keeps the window's content `size` (points) and, given `at`, its
	/// frame's top-left corner (screen points) and, given `zoomed`, whether
	/// it is maximized for the structure: the next launch opens there,
	/// maximized again when it was (a maximized window gives the size and
	/// corner it restores to). True when any changed. A size below the
	/// window's smallest ([`MIN_WINDOW`] unless [`Session::set_min_window`]
	/// says otherwise) is no window's and keeps neither: a minimized window
	/// measures 0×0 (on Windows it also sits far off screen). Nothing is kept
	/// before the view applied the saved structure's
	/// ([`Session::take_open_place`]).
	pub fn set_window_place(
		&mut self,
		(width, height): (f64, f64),
		at: Option<(f64, f64)>,
		zoomed: Option<bool>,
	) -> bool {
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "whole points; the window never exceeds `u32`"
		)]
		let size = (width.max(0.0).round() as u32, height.max(0.0).round() as u32);
		#[expect(
			clippy::cast_possible_truncation,
			reason = "whole points; screens never reach `i32`'s limits"
		)]
		let at = at.map(|(x, y)| (x.round() as i32, y.round() as i32));
		let pending = self.attached.open_size.is_some()
			|| self.attached.open_at.is_some()
			|| self.attached.open_zoomed;
		if !self.fits(size) || pending {
			return false;
		}
		let at = at.or(self.attached.at);
		let zoomed = zoomed.unwrap_or(self.attached.zoomed);
		if self.attached.size == Some(size)
			&& self.attached.at == at
			&& self.attached.zoomed == zoomed
		{
			return false;
		}
		self.attached.size = Some(size);
		self.attached.at = at;
		self.attached.zoomed = zoomed;
		true
	}

	/// Where the saved structure opens the window, once: its content size
	/// (points) and its frame's top-left corner (screen points), for the view
	/// to apply before the window settles on its own. No size when the
	/// structure kept none, or one below [`MIN_WINDOW`] (an older build saved
	/// one for a window that was minimized): the window opens at its default
	/// size and keeps its own from then on. No corner when the structure kept
	/// none (an older build's): the window opens where the system puts it.
	/// Zoomed when the window was maximized: the view maximizes it there.
	pub fn take_open_place(&mut self) -> Place {
		let size = self
			.attached
			.open_size
			.take()
			.filter(|&size| self.fits(size));
		let at = self.attached.open_at.take();
		let zoomed = std::mem::take(&mut self.attached.open_zoomed);
		if size.is_some() {
			self.attached.size = size;
		}
		if at.is_some() {
			self.attached.at = at;
		}
		if zoomed {
			self.attached.zoomed = true;
		}
		Place {
			size: size.map(|(w, h)| (f64::from(w), f64::from(h))),
			at: at.map(|(x, y)| (f64::from(x), f64::from(y))),
			zoomed,
		}
	}

	/// Keeps and reopens window sizes down to `min` (points) instead of
	/// [`MIN_WINDOW`]: the quick terminal's card may be smaller than any
	/// window (`view::quick`).
	pub const fn set_min_window(&mut self, min: (u32, u32)) {
		self.attached.min_size = Some(min);
	}

	/// Whether `size` (points) can be this window's content size: at least
	/// its smallest ([`Session::set_min_window`], else [`MIN_WINDOW`]) either
	/// way.
	const fn fits(&self, (width, height): (u32, u32)) -> bool {
		let (least_w, least_h) = match self.attached.min_size {
			Some(min) => min,
			None => MIN_WINDOW,
		};
		width >= least_w && height >= least_h
	}
}

/// Where the saved structure opens the window
/// ([`Session::take_open_place`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
	/// Its content size in points.
	pub size:   Option<(f64, f64)>,
	/// Its frame's top-left corner in screen points.
	pub at:     Option<(f64, f64)>,
	/// It was maximized (zoomed): `size` and `at` are where it restores to.
	pub zoomed: bool,
}

/// Whether stopping its daemon loses nothing of pane `pane`, whose processes
/// the daemon reported as `process` (`None`: it could not say). It does
/// when the program ended, or nothing runs in front of it: a shell started
/// for its prompt (no command of its own) alone, or an agent between turns
/// whose session the next daemon resumes. An agent's turn counts only from
/// daemons that say whether it works (they report how long it was quiet).
#[cfg(not(target_arch = "wasm32"))]
fn rests(pane: &wire::PaneInfo, process: Option<&wire::ProcessInfo>) -> bool {
	use crate::program::Program;
	if pane.exited.is_some() {
		return true;
	}
	let Some(process) = process else {
		return false;
	};
	let Some(child) = &process.child else {
		return true;
	};
	let Some(front) = &process.foreground else {
		return false;
	};
	if front.pid == child.pid {
		let name = profile::shell_name(&child.name);
		let shell =
			matches!(name.as_str(), "powershell" | "cmd") || Program::named(&name) == Program::Shell;
		let command = profile::command_flag(&pane.program);
		return shell && !pane.args.iter().any(|arg| arg == command);
	}
	let agent = Program::of_process(&profile::shell_name(&front.name), &front.argv) == Program::Omp;
	agent && pane.omp_session_file.is_some() && pane.quiet_ms > 0 && !pane.working
}

/// What the inspection on its way on `rx` answered, if it has; `rx` is
/// done (`None`) once it answered or its worker gave up.
fn answer(rx: &mut Option<Receiver<Inspect>>) -> Option<Inspect> {
	let answered = rx.as_ref()?.try_recv();
	match answered {
		Err(flume::TryRecvError::Empty) => None,
		Ok(inspect) => {
			*rx = None;
			Some(inspect)
		},
		Err(flume::TryRecvError::Disconnected) => {
			*rx = None;
			None
		},
	}
}

/// Pane `saved` of host `host` as this window shows it after an adopt:
/// the pane it showed already (taken out of `old`) brought up to date,
/// else a new one from what was saved, with the screen `daemon` sent for
/// its program (`config` its settings).
fn restore_pane(
	host: HostId,
	saved: SavedPane,
	old: &mut Vec<Pane>,
	daemon: &Client,
	config: &stencil_term::Config,
) -> Pane {
	let id = tagged(host, saved.id);
	let found = old.iter().position(|p| p.id == id);
	let profile = saved.web_profile();
	let mut pane = match found {
		None => saved.pane(host, id),
		Some(at) => {
			let mut pane = old.swap_remove(at);
			// Another window sent its browser block elsewhere (an
			// address, another website data store): this one follows.
			// Where that window's page went on its own (redirects, form
			// posts, links clicked in it) stays that window's: each
			// window's web view keeps its own cookies, and loading the
			// other's address here would fight it (a consent page one
			// window keeps landing on, a POST endpoint fetched again).
			if let (Some(web), Some(url)) = (pane.page_mut(), saved.browser) {
				if saved.sent > web.sent {
					*web = Page { profile, sent: saved.sent, ..Page::new(url) };
				}
				// Or pinched its page.
				web.zoom = saved.zoom.unwrap_or(1.0);
			}
			// Another window's file block now shows another file.
			if let (Some(block), Some(file)) = (pane.file_mut(), saved.file) {
				block.follow(host, &file);
			}
			// Another window sorted it differently.
			if let (Some(block), Some(procs)) = (pane.procs_mut(), saved.procs) {
				*block = procs;
			}
			// Another window's git block went to another repository.
			if let (Some(block), Some(git)) = (pane.git_mut(), saved.git) {
				*block = git;
			}
			// Another window switched areas or reopened it; how this
			// window started it stays.
			if let (Some(block), Some(sqlite)) = (pane.sqlite_mut(), saved.sqlite) {
				let start = block.start;
				*block = sqlite;
				block.start = start;
			}
			// Another window saved it under another name or chose
			// another interpreter or sheet.
			if let (Some(block), Some(notebook)) = (pane.notebook_mut(), saved.notebook) {
				*block = notebook;
			}
			// Another window switched its view, hid done cards or
			// pointed it at another file.
			if let (Some(block), Some(board)) = (pane.board_mut(), saved.board) {
				*block = board;
			}
			// Another window chose another display or mode.
			if let (Some(block), Some(screen)) = (pane.screen_mut(), saved.screen) {
				*block = screen;
			}
			// Another window finished recording, recorded again or
			// inverted it.
			if let (Some(block), Some(profiler)) = (pane.profile_mut(), saved.profiler) {
				*block = profiler;
			}
			// Another window looked elsewhere: where this one's view
			// looks stays its own until it moves.
			if let (Some(block), Some(canvas)) = (pane.canvas_mut(), saved.canvas) {
				block.canvas = canvas.canvas;
			}
			pane
		},
	};
	if saved.restored {
		// Restored after the daemon crashed: a login shell runs
		// there now, and ↵ after it exits restarts that.
		pane.command = None;
	}
	pane.note = saved.note;
	pane.end_on_success = saved.end_on_success;
	if saved.plugin.is_some() {
		pane.plugin = saved.plugin;
	}
	if pane.term.is_none() && pane.body.is_program() {
		// New here, or back after its host was lost.
		pane.term = daemon.take_terminal(saved.id, config.clone());
		if pane.term.is_some() {
			pane.error = None;
		}
		seed(&mut pane);
	}
	pane
}

/// What pane `saved` is, for the note that its restore was skipped: its
/// kind with its address, file, repository or directory.
fn saved_label(saved: &SavedPane) -> String {
	if let Some(url) = &saved.browser {
		return format!("Browser block {url}");
	}
	if let Some(file) = &saved.file {
		return format!("File block {}", file.path);
	}
	if let Some(git) = &saved.git {
		return format!("Git block {}", git.root.display());
	}
	let kind = if saved.plugin.is_some() {
		"Plugin block"
	} else if saved.procs.is_some() {
		"Task manager block"
	} else if saved.sqlite.is_some() {
		"SQLite block"
	} else if saved.notebook.is_some() {
		"Notebook block"
	} else if saved.board.is_some() {
		"Board block"
	} else if saved.canvas.is_some() {
		"Canvas block"
	} else if saved.screen.is_some() {
		"Screen block"
	} else if saved.profiler.is_some() {
		"Profile block"
	} else if saved.carly {
		"Carly block"
	} else if saved.chooser {
		"Block chooser"
	} else if saved.command.is_some() {
		"Agent block"
	} else {
		"Shell block"
	};
	format!("{kind} in {}", saved.cwd.display())
}

/// Seeds pane `pane`'s caption, directory and progress from the screen it
/// took from its daemon: a restored screen keeps its program's last title and
/// the progress and status it reported, which omp sends only as a turn starts
/// or ends, so an agent this window attaches to mid-turn reads as it said.
/// A plugin block's screen keeps its surfaces with program surfaces off: it
/// draws nothing else.
fn seed(pane: &mut Pane) {
	if pane.plugin.is_some()
		&& let Some(term) = pane.term.as_mut()
	{
		term.screen_mut().set_block_surfaces(true);
	}
	if let Some(screen) = pane.term.as_ref().map(stencil_term::Terminal::screen) {
		screen.title().clone_into(&mut pane.title);
		if let Some(cwd) = screen.cwd() {
			pane.cwd = cwd.to_path_buf();
		}
		pane.progress = screen.progress();
		pane.reports |= pane.progress.is_some() || !screen.status().is_empty();
	}
}

/// Redials this machine's daemon on a worker, from [`REDIAL_FIRST`] apart
/// doubling to [`REDIAL_MOST`], until one answers; after the first miss it
/// starts one (which restores the state the lost one saved). The client
/// (window key `window`, taken as it is) and welcome arrive on the
/// receiver, with `wake`.
#[cfg(not(target_arch = "wasm32"))]
fn redial(wake: Wake, window: String) -> Redial {
	redial_with(
		wake,
		move || Client::connect_running(&window, Attach::Restore),
		|| relaunch(crate::daemon::held(), Client::launch),
		None,
	)
}

/// Starts this machine's daemon again with `launch` after a redial missed
/// it, unless its sessions are `held` ([`crate::daemon::held`]): its user
/// stopped them, and only opening Tern brings them back.
#[cfg(not(target_arch = "wasm32"))]
fn relaunch(held: bool, launch: impl FnOnce() -> Result<(), String>) {
	if held {
		tracing::info!("sessions are held: not relaunching the session daemon");
		return;
	}
	if let Err(error) = launch() {
		tracing::warn!(error = %error, "cannot relaunch session daemon");
	}
}

/// [`redial`] through `dial`, starting the daemon with `launch` after the
/// first miss that no daemon held the socket for (one that left the hello
/// unanswered will answer: another would only wait for it), giving up once
/// `until` passed: the receiver then closes. A window closed for good
/// meanwhile ([`Redial::closed`]) says so at the daemon reached and leaves
/// it, and the worker ends.
#[cfg(not(target_arch = "wasm32"))]
fn redial_with(
	wake: Wake,
	mut dial: impl FnMut() -> Result<(Client, Welcome), ConnectError> + Send + 'static,
	launch: impl FnOnce() + Send + 'static,
	until: Option<Instant>,
) -> Redial {
	let (tx, rx) = flume::unbounded();
	let closed = Arc::new(Mutex::new(false));
	let closing = Arc::clone(&closed);
	let spawned = stencil_thread::Builder::new("tern-daemon-redial", stencil_thread::Qos::User)
		.spawn(move || {
			let mut delay = REDIAL_FIRST;
			let mut launch = Some(launch);
			loop {
				thread::sleep(delay);
				let span = tracing::debug_span!("daemon_redial_handshake").entered();
				let result = dial();
				drop(span);
				match result {
					Ok((client, welcome)) => {
						let window_closed = closing.lock();
						if *window_closed {
							tracing::info!("window closed for good while its daemon was away");
							client.close_window();
							client.detach();
							return;
						}
						match tx.send((client, welcome)) {
							Ok(()) => {
								drop(window_closed);
								wake.wake();
							},
							// The window is gone (it quit, keeping its
							// sessions).
							Err(flume::SendError((client, _))) => client.detach(),
						}
						return;
					},
					Err(ConnectError::Silent) => {},
					Err(_) => {
						if let Some(launch) = launch.take() {
							launch();
						}
					},
				}
				if until.is_some_and(|until| Instant::now() >= until) {
					tracing::warn!("session daemon did not answer; no longer waiting for it");
					drop(tx);
					wake.wake();
					return;
				}
				tracing::debug!(elapsed = ?delay, "daemon reconnect retry scheduled");
				delay = (delay * 2).min(REDIAL_MOST);
			}
		});
	if let Err(error) = spawned {
		tracing::warn!(error = %error, "cannot start daemon reconnect worker");
	}
	Redial { rx, closed, awaited: false }
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A remote host whose connection drops says so unless its notices are
	/// off (that host's, or every host's); its status says it either way.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn a_lost_host_says_so_only_with_its_notices_on() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let lost = |s: &mut Session, address: &str| {
			let host = s.stage_host(address).expect("a host");
			s.toasts.clear();
			s.lose_host(host);
			assert!(matches!(s.host(host).expect("the host").state, HostState::Failed(_)));
			!s.toasts.is_empty()
		};
		assert!(lost(&mut s, "me@one"), "notices are on");
		s.set_host_quiet("me@two", true);
		assert!(!lost(&mut s, "me@two"), "this host's notices are quiet");
		s.settings.host_notices = false;
		assert!(!lost(&mut s, "me@three"), "every host's notices are off");
	}

	#[test]
	fn browser_blocks_round_trip_and_older_structures_read_as_terminals() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let shell = s.focus_id().expect("the first tab has a pane");
		let web = s.new_browser("https://example.com/", crate::session::file::Where::Beside);
		assert!(s.set_page_zoom(web, 1.5), "a pinch zoomed the page");
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let kinds: Vec<(u64, Option<&str>, Option<f32>)> = back
			.panes
			.iter()
			.map(|p| (p.id, p.browser.as_deref(), p.zoom))
			.collect();
		assert_eq!(kinds, [
			(native(shell), None, None),
			(native(web), Some("https://example.com/"), Some(1.5))
		]);
		// A terminal pane writes no browser field, so structures without
		// browser blocks read the same everywhere.
		let old = r#"{"id":1,"cwd":"/tmp","command":null}"#;
		let pane: SavedPane = serde_json::from_str(old).expect("an older pane parses");
		assert_eq!(pane.browser, None);
		assert!(
			!json
				.contains(&format!(r#""id":{},"cwd":"/tmp","command":null,"browser""#, native(shell)))
		);
	}

	#[test]
	fn browser_stores_and_session_keys_round_trip_and_older_structures_read_shared() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let private = s.new_browser("https://a.example/", crate::session::file::Where::Beside);
		let named = s.new_browser("https://b.example/", crate::session::file::Where::Beside);
		let shared = s.new_browser("https://c.example/", crate::session::file::Where::Beside);
		assert!(s.set_page_profile(private, WebProfile::Private));
		assert!(s.set_page_profile(named, WebProfile::Named(String::from("Work"))));
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let profile = |id: u64| {
			back
				.panes
				.iter()
				.find(|p| p.id == native(id))
				.map(SavedPane::web_profile)
		};
		assert_eq!(profile(private), Some(WebProfile::Private));
		assert_eq!(profile(named), Some(WebProfile::Named(String::from("Work"))));
		assert_eq!(profile(shared), Some(WebProfile::Default));
		// Only a private block writes `private`; a shared one writes neither.
		assert_eq!(json.matches(r#""private":true"#).count(), 1);
		assert!(!json.contains(r#""private":false"#));
		let key = &s.current_space().key;
		assert_eq!(back.spaces[0].key, *key, "the session's key travels");
		// Older structures name no store and have no session keys.
		let old: SavedPane =
			serde_json::from_str(r#"{"id":1,"cwd":"/tmp","command":null,"browser":"https://x/"}"#)
				.expect("an older pane parses");
		assert_eq!(old.web_profile(), WebProfile::Default);
		let old: SavedSpace =
			serde_json::from_str(r#"{"id":1,"name":"work"}"#).expect("an older session parses");
		assert!(old.key.is_empty());
	}

	/// A session attached as window `2` to a daemon of its own on a socket
	/// in `dir`, its panes starting `/bin/sh`.
	fn attached(dir: &std::path::Path) -> Session {
		use std::time::{Duration, Instant};

		use crate::daemon::wire::ClientKind;

		let socket = crate::daemon::private_socket(dir);
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let deadline = Instant::now() + Duration::from_secs(5);
		let (client, welcome) = loop {
			match Client::connect_as(&socket, ClientKind::Window, "2") {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			..crate::settings::Settings::default()
		};
		let mut s = Session::new(settings, dir.to_path_buf(), true);
		s.set_window_key(String::from("2"));
		s.attach(client, welcome);
		s
	}

	/// Two windows showing one browser block each run its page with their
	/// own cookies: one follows where the other sent the block, never where
	/// the other's page went on its own (Google's consent page bounced both
	/// back and forth for good).
	#[test]
	fn a_mirrored_browser_block_follows_sends_not_where_the_other_page_went() {
		let dir = tempfile::tempdir().expect("tmp");
		let mut s = attached(dir.path());
		let search = "https://www.google.com/search?q=tern";
		let web = s.new_browser(search, crate::session::file::Where::Beside);
		let page = |s: &Session| {
			s.pane(web)
				.and_then(Pane::page)
				.cloned()
				.expect("the block")
		};
		let relay = |s: &Session, url: &str, sent: u64, private: bool| {
			let mut relayed = s.structure(LOCAL);
			for pane in relayed.panes.iter_mut().filter(|p| p.id == native(web)) {
				pane.browser = Some(url.to_owned());
				pane.sent = sent;
				pane.private = private;
			}
			relayed
		};
		// The other window, without the consent cookie, landed on the
		// consent page and then on the endpoint its Accept posted to.
		let sent = page(&s).sent;
		for url in ["https://consent.google.com/ml?continue=x", "https://consent.google.com/save"] {
			s.adopt(LOCAL, relay(&s, url, sent, false), Adopt::Update);
			assert_eq!(page(&s).url, search, "{url} stays the other window's");
		}
		// It was sent to another address in another store: this one follows.
		s.adopt(LOCAL, relay(&s, "https://example.com/", sent + 1, true), Adopt::Update);
		let followed = page(&s);
		assert_eq!(
			(followed.url.as_str(), &followed.profile, followed.sent),
			("https://example.com/", &WebProfile::Private, sent + 1)
		);
		// A window that had not seen that send yet publishes its older page.
		s.adopt(LOCAL, relay(&s, search, sent, false), Adopt::Update);
		assert_eq!(page(&s), followed, "an older send never wins");
	}

	#[test]
	fn adopting_keeps_session_keys_and_keys_older_sessions() {
		let dir = tempfile::tempdir().expect("tmp");
		let mut s = attached(dir.path());
		let key = s.current_space().key.clone();
		assert_eq!(key.len(), 32);
		// Another window runs a Tern that keeps no session keys.
		let mut relayed = s.structure(LOCAL);
		for space in &mut relayed.spaces {
			space.key.clear();
		}
		s.adopt(LOCAL, relayed.clone(), Adopt::Update);
		assert_eq!(s.current_space().key, key, "a session keeps the key it had");
		// A session first seen without a key gets one, published with it.
		for space in &mut s.spaces {
			space.key.clear();
		}
		s.adopt(LOCAL, relayed, Adopt::Update);
		let fresh = s.current_space().key.clone();
		assert!(fresh.len() == 32 && fresh != key);
		let published = s.structure(LOCAL);
		assert!(published.spaces.iter().all(|x| !x.key.is_empty()));
	}

	/// A safe start (#113): a saved structure one of whose panes panics as
	/// it restores brings the others back; the bad one leaves its split, a
	/// tab of it alone closes, and a toast names it.
	#[test]
	fn a_pane_whose_restore_panics_is_skipped_and_the_others_restore() {
		use crate::session::file::Where;

		let dir = tempfile::tempdir().expect("tmp");
		let mut s = attached(dir.path());
		let shell = s.focus_id().expect("the first tab has a pane");
		let web = s.new_browser("https://a.example/", Where::Beside);
		let bad = s.new_browser("https://bad.example/", Where::Beside);
		let lone = s.new_browser("https://lone.example/", Where::Tab);
		let saved = s.structure(LOCAL);
		let local_tabs = |s: &Session| s.tabs.iter().filter(|t| host_of(t.id) == LOCAL).count();
		assert_eq!(local_tabs(&s), 2);
		let toasted = |s: &Session, sub: &str| {
			s.toasts
				.iter()
				.any(|t| t.text == "Couldn't restore a block" && t.sub == sub)
		};

		crate::unwind::trip("adopt", bad);
		s.adopt(LOCAL, saved.clone(), Adopt::Show(Show::Saved));
		assert!(s.pane(bad).is_none(), "the pane that panicked is skipped");
		for id in [shell, web, lone] {
			assert!(s.pane(id).is_some(), "pane {id} restores");
		}
		let at = s.tab_of(shell).expect("the split's tab restores");
		let tab = &s.tabs[at];
		assert_eq!(tab.root.leaves(), [shell, web], "the bad leaf leaves the split");
		assert!(tab.holds(tab.focus), "focus moves off the skipped pane");
		assert_eq!(local_tabs(&s), 2);
		assert!(toasted(&s, "Browser block https://bad.example/"));

		// A tab whose only pane panics closes; the pane skipped before is
		// back, its restore no longer failing.
		crate::unwind::trip("adopt", lone);
		s.adopt(LOCAL, saved, Adopt::Show(Show::Saved));
		assert!(s.pane(lone).is_none());
		assert!(s.pane(bad).is_some());
		assert_eq!(s.tab_of(lone), None);
		assert_eq!(local_tabs(&s), 1, "the lone pane's tab closes");
		assert!(s.tab().is_some(), "a tab still shows");
		assert!(toasted(&s, "Browser block https://lone.example/"));
	}

	/// A session whose every pane panics as it restores keeps a fresh tab:
	/// none is left, or published, without a tab.
	#[test]
	fn a_session_whose_only_pane_fails_to_restore_keeps_a_fresh_tab() {
		let dir = tempfile::tempdir().expect("tmp");
		let mut s = attached(dir.path());
		let space = s.new_space(Some(String::from("solo")));
		let only = s.focus_id().expect("its first tab has a pane");
		let saved = s.structure(LOCAL);

		crate::unwind::trip("adopt", only);
		s.adopt(LOCAL, saved, Adopt::Show(Show::Saved));
		assert!(s.pane(only).is_none(), "the pane that panicked is skipped");
		assert!(s.space_of(space).is_some(), "the session stays");
		let tabs: Vec<&Tab> = s.tabs.iter().filter(|t| t.space == space).collect();
		assert_eq!(tabs.len(), 1, "a fresh tab in place of the closed one");
		assert!(!tabs[0].root.leaves().contains(&only));
		assert!(s.pane(tabs[0].focus).is_some(), "its pane exists");
		let published = s.structure(LOCAL);
		for x in &published.spaces {
			assert!(
				published.tabs.iter().any(|t| t.space == x.id),
				"session {} is published with a tab",
				x.name
			);
		}
	}

	#[test]
	fn a_shells_own_directory_gives_way_only_to_a_followed_tmux_one() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s.focus_id().expect("the first tab has a pane");
		s.pane_mut(id).expect("the pane").cwd_reported = true;
		assert!(!s.hear_moved(id, String::from("/srv"), false), "the shell's report stands");
		assert!(s.hear_moved(id, String::from("/home/me/repo"), true), "tmux's pane is followed");
		assert_eq!(s.pane(id).expect("the pane").cwd, PathBuf::from("/home/me/repo"));
		assert!(!s.hear_moved(id, String::from("/home/me/repo"), true), "unchanged");
	}

	#[test]
	fn stopping_the_daemon_spares_only_resting_panes() {
		use crate::daemon::{
			identity::Identity,
			wire::{PaneInfo, Proc, ProcessInfo},
		};

		let pane = |program: &str, args: &[&str]| PaneInfo {
			pane:             1,
			program:          String::from(program),
			args:             args.iter().map(|a| (*a).to_owned()).collect(),
			cwd:              String::from("/tmp"),
			cols:             80,
			rows:             24,
			width:            0,
			height:           0,
			exited:           None,
			identity:         Identity::local(),
			keep_open:        false,
			title:            String::new(),
			followed:         false,
			omp_session_file: None,
			quiet_ms:         0,
			working:          false,
		};
		let proc = |pid: u32, name: &str| Proc {
			pid,
			name: String::from(name),
			argv: vec![String::from(name)],
			cwd: None,
		};
		let running = |child: &str, front: Option<(u32, &str)>| ProcessInfo {
			pane:       1,
			child:      Some(proc(10, child)),
			group:      front.map(|(pid, _)| pid),
			foreground: front.map(|(pid, name)| proc(pid, name)),
		};
		let zsh = pane("/bin/zsh", &["-l"]);
		let at_prompt = running("zsh", Some((10, "zsh")));
		assert!(rests(&zsh, Some(&at_prompt)), "a shell at its prompt");
		assert!(!rests(&zsh, Some(&running("zsh", Some((11, "cargo"))))), "a command in front");
		assert!(!rests(&zsh, None), "the daemon could not say");
		assert!(!rests(&zsh, Some(&running("zsh", None))), "no foreground known");
		let ended =
			ProcessInfo { pane: 1, child: None, group: None, foreground: None };
		assert!(rests(&zsh, Some(&ended)), "its program ended");
		let pwsh = pane(r"C:\Program Files\PowerShell\7\pwsh.exe", &["-NoLogo"]);
		assert!(rests(&pwsh, Some(&running("pwsh.exe", Some((10, "pwsh.exe"))))));
		let powershell = pane("powershell.exe", &["-NoLogo"]);
		let prompt = running("powershell.exe", Some((10, "powershell.exe")));
		assert!(rests(&powershell, Some(&prompt)));
		// `tern -e htop`: the shell became htop, or runs a command of its own.
		let command = pane("/bin/zsh", &["-l", "-c", "htop"]);
		assert!(!rests(&command, Some(&running("htop", Some((10, "htop"))))));
		assert!(!rests(&command, Some(&at_prompt)));
		// omp between turns resumes; mid-turn, or from a daemon that can't
		// tell, it would be cut off.
		let omp_front = running("zsh", Some((11, "omp")));
		let omp = PaneInfo {
			omp_session_file: Some(String::from("/s.jsonl")),
			quiet_ms: 4000,
			..zsh.clone()
		};
		assert!(rests(&omp, Some(&omp_front)));
		assert!(!rests(&PaneInfo { working: true, ..omp.clone() }, Some(&omp_front)));
		assert!(!rests(&PaneInfo { quiet_ms: 0, ..omp.clone() }, Some(&omp_front)));
		assert!(!rests(&PaneInfo { omp_session_file: None, ..omp }, Some(&omp_front)));
		let exited = PaneInfo { exited: Some(0), ..zsh };
		assert!(rests(&exited, None), "an ended pane loses nothing");
	}

	/// A move the feed held when the link dropped is older than the
	/// inspection asked once it came back, which says where the pane went
	/// meanwhile; a move the feed tells after the question is newer than the
	/// answer; and the first inspection, answering late, is older than both.
	#[test]
	fn a_move_buffered_before_an_outage_gives_way_to_the_inspection_after_it() {
		use crate::daemon::{identity::Identity, wire::PaneInfo};

		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s.focus_id().expect("the first tab has a pane");
		let (host, pane) = (hosts::host_of(id), hosts::native(id));
		let (first, listed) = flume::unbounded();
		s.attached
			.presence
			.insert(host, Presence { listed: Some(listed), ..Presence::default() });
		let moved = |cwd: &str| Event::CwdChanged { pane, cwd: String::from(cwd), followed: false };
		let inspect = |cwd: &str| Inspect {
			layout:   None,
			panes:    vec![PaneInfo {
				pane,
				program: String::from("/bin/sh"),
				args: Vec::new(),
				cwd: String::from(cwd),
				cols: 80,
				rows: 24,
				width: 0,
				height: 0,
				exited: None,
				identity: Identity::local(),
				keep_open: false,
				title: String::new(),
				followed: false,
				omp_session_file: None,
				quiet_ms: 0,
				working: false,
			}],
			clients:  Vec::new(),
			revision: 0,
		};
		let cwd = |s: &Session| s.pane(id).expect("the pane").cwd.clone();

		// Moved to /a before the outage, unread; to /b during it.
		let (second, relisted) = flume::unbounded();
		s.ask_again(host, vec![moved("/a")], |_| Some(relisted));
		assert_eq!(cwd(&s), PathBuf::from("/a"));
		second.send(inspect("/b")).expect("send");
		assert!(s.hear_host(host));
		assert_eq!(cwd(&s), PathBuf::from("/b"), "the inspection after the outage stands");

		// Asked again, then moved to /c: the feed's move beats the answer.
		let (third, relisted) = flume::unbounded();
		s.ask_again(host, Vec::new(), |_| Some(relisted));
		assert!(s.hear_events(host, vec![moved("/c")]));
		third.send(inspect("/b")).expect("send");
		s.hear_host(host);
		assert_eq!(cwd(&s), PathBuf::from("/c"), "the move after the question stands");

		// The first inspection, answering only now, is the oldest of all.
		first.send(inspect("/old")).expect("send");
		s.hear_host(host);
		assert_eq!(cwd(&s), PathBuf::from("/c"), "the first answer is stale");
	}

	#[test]
	fn plugin_blocks_round_trip_through_the_structure() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let shell = s.focus_id().expect("a pane");
		s.split(crate::layout::Axis::Row);
		let block = s.focus_id().expect("the split");
		let plugin = super::super::PluginPane {
			kind:  String::from("hello.counter"),
			args:  vec![String::from("3")],
			title: String::from("Counter"),
			icon:  String::from("puzzle"),
		};
		s.pane_mut(block).expect("the block").plugin = Some(plugin.clone());
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved = |id: u64| {
			back
				.panes
				.iter()
				.find(|p| p.id == native(id))
				.expect("saved")
		};
		assert_eq!(saved(block).plugin.as_ref(), Some(&plugin));
		assert_eq!(saved(shell).plugin, None);
		// Only plugin blocks write the field, so older readers see the rest
		// unchanged and older structures read as terminals.
		assert_eq!(json.matches(r#""plugin":"#).count(), 1);
		let old = r#"{"id":1,"cwd":"/tmp","command":null}"#;
		let pane: SavedPane = serde_json::from_str(old).expect("an older pane parses");
		assert_eq!(pane.plugin, None);
	}

	#[test]
	fn notebook_blocks_round_trip_through_the_structure() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s
			.new_notebook(
				super::super::file::FileRef::local("/work/a.ipynb"),
				super::super::file::Where::Default,
			)
			.expect("opens");
		s.set_notebook_python(id, Some(PathBuf::from("/work/.venv/bin/python")));
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved = back
			.panes
			.iter()
			.find(|p| p.id == native(id))
			.expect("the block is saved");
		assert_eq!(saved.notebook.as_ref(), s.pane(id).and_then(Pane::notebook));
		assert!(
			back
				.panes
				.iter()
				.filter(|p| p.id != native(id))
				.all(|p| p.notebook.is_none())
		);
	}

	#[test]
	fn board_blocks_round_trip_through_the_structure() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s
			.new_board(LOCAL, PathBuf::from("/work/TODO.md"), super::super::file::Where::Default)
			.expect("a block");
		s.set_board_view(id, super::super::board::View::List);
		s.set_board_hide_done(id, true);
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved = back
			.panes
			.iter()
			.find(|p| p.id == native(id))
			.expect("the block is saved");
		assert_eq!(saved.board.as_ref(), s.pane(id).and_then(Pane::board));
		assert!(
			back
				.panes
				.iter()
				.filter(|p| p.id != native(id))
				.all(|p| p.board.is_none())
		);
	}

	#[test]
	fn canvas_blocks_round_trip_through_the_structure_and_name_their_canvas() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let id = s
			.new_canvas(super::super::file::Where::Beside)
			.expect("this machine is attached");
		s.set_canvas_camera(id, super::super::canvas::Camera { x: -40.0, y: 12.5, zoom: 0.5 });
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved = back
			.panes
			.iter()
			.find(|p| p.id == native(id))
			.expect("the block is saved");
		let block = s.pane(id).and_then(Pane::canvas).expect("a canvas block");
		assert_eq!(saved.canvas.as_ref(), Some(block));
		assert!(
			back
				.panes
				.iter()
				.filter(|p| p.id != native(id))
				.all(|p| p.canvas.is_none())
		);
		// The host's orphan sweep keeps what the structure names.
		let canvas_id = crate::canvas::canvas_id(&block.canvas).expect("a canvas name");
		assert_eq!(crate::canvas::canvas_ids_in(&json), [canvas_id]);
	}

	#[test]
	fn a_minimized_window_keeps_its_last_place_and_a_saved_one_opens_once() {
		let new = || Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let kept = |s: &Session| {
			let structure = s.structure(LOCAL);
			(structure.window, structure.window_at)
		};
		// A minimized window measures 0×0 (on Windows it also sits far off
		// screen); neither may reach the structure the daemon keeps for every
		// later launch.
		let mut s = new();
		assert!(!s.set_window_place((0.0, 0.0), Some((-32000.0, -32000.0)), Some(false)));
		assert!(!s.set_window_place((1280.0, 100.0), None, None));
		assert_eq!(kept(&s), (None, None));
		assert!(s.set_window_place((1280.0, 800.0), Some((1920.4, -120.6)), Some(false)));
		assert_eq!(kept(&s), (Some((1280, 800)), Some((1920, -121))));
		// Minimized as it quits: where it was before stays.
		assert!(!s.set_window_place((0.0, 0.0), Some((-32000.0, -32000.0)), Some(false)));
		// A size change alone keeps the corner last read.
		assert!(s.set_window_place((1100.0, 700.0), None, None));
		assert_eq!(kept(&s), (Some((1100, 700)), Some((1920, -121))));

		// A structure an older build saved with such a size: the window opens
		// at its default size and keeps its own from then on.
		let mut s = new();
		s.attached.open_size = Some((0, 0));
		assert_eq!(s.take_open_place(), Place::default());
		assert!(s.set_window_place((1100.0, 700.0), None, None));
		assert_eq!(kept(&s), (Some((1100, 700)), None));

		// Until the view applies the saved place, the window's own (where it
		// opened by default) does not replace it.
		let mut s = new();
		s.attached.open_size = Some((900, 600));
		s.attached.open_at = Some((2000, 40));
		assert!(!s.set_window_place((1280.0, 800.0), Some((320.0, 120.0)), Some(false)));
		assert_eq!(kept(&s), (Some((900, 600)), Some((2000, 40))));
		let saved =
			Place { size: Some((900.0, 600.0)), at: Some((2000.0, 40.0)), zoomed: false };
		assert_eq!(s.take_open_place(), saved);
		assert_eq!(s.take_open_place(), Place::default(), "once");
		assert_eq!(kept(&s), (Some((900, 600)), Some((2000, 40))));
	}

	#[test]
	fn a_maximized_window_reopens_maximized_where_it_restores_to() {
		let new = || Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let saved = |s: &Session| {
			let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
			let back: Structure = serde_json::from_str(&json).expect("structure parses");
			(json, back)
		};
		let mut s = new();
		assert!(s.set_window_place((1100.0, 700.0), Some((200.0, 80.0)), Some(false)));
		// A structure that never kept the flag (an older build's) opens the
		// window as it was: not maximized.
		let (json, back) = saved(&s);
		assert!(!json.contains("window_zoomed"), "{json}");
		assert!(!back.window_zoomed);

		// Quit maximized: the place it restores to and the flag.
		assert!(s.set_window_place((1100.0, 700.0), Some((200.0, 80.0)), Some(true)));
		assert!(!s.set_window_place((1100.0, 700.0), Some((200.0, 80.0)), Some(true)));
		// The size each turn reads leaves the flag alone.
		assert!(!s.set_window_place((1100.0, 700.0), None, None));
		let (_, back) = saved(&s);
		assert_eq!(
			(back.window, back.window_at, back.window_zoomed),
			(Some((1100, 700)), Some((200, 80)), true)
		);

		// The next launch: the window opens there, maximized, once.
		let mut s = new();
		s.attached.open_size = back.window;
		s.attached.open_at = back.window_at;
		s.attached.open_zoomed = back.window_zoomed;
		assert!(saved(&s).1.window_zoomed, "kept until the view applies it");
		assert!(!s.set_window_place((1280.0, 800.0), Some((0.0, 0.0)), Some(false)));
		let place =
			Place { size: Some((1100.0, 700.0)), at: Some((200.0, 80.0)), zoomed: true };
		assert_eq!(s.take_open_place(), place);
		assert_eq!(s.take_open_place(), Place::default(), "once");
		assert!(saved(&s).1.window_zoomed);
		// Restored before it quits: the flag goes.
		assert!(s.set_window_place((1100.0, 700.0), Some((200.0, 80.0)), Some(false)));
		assert!(!saved(&s).1.window_zoomed);
	}

	#[test]
	fn session_and_block_notes_round_trip_and_are_named() {
		let new = || Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let shown = |s: &Session, id: u64| s.pane(id).and_then(Pane::file).map(|b| b.file.clone());
		let mut s = new();
		let shell = s.focus_id().expect("a shell pane");
		let block = s.pane_note().expect("attached");
		assert_eq!(s.pane_note(), None, "a note has no note of its own");
		s.focus(shell);
		let first = s.session_note().expect("attached");
		let session = shown(&s, first).expect("a note block");
		// Another tab reaches the same note; asking again in a tab showing
		// it focuses that block.
		s.new_tab();
		let other = s.session_note().expect("attached");
		assert_ne!(other, first);
		assert_eq!(shown(&s, other).as_ref(), Some(&session));
		assert_eq!(s.session_note(), Some(other));

		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let mut ids = crate::files::hub::note_ids_in(&json);
		ids.sort();
		ids.dedup();
		let mut want: Vec<String> = [&session, &shown(&s, block).expect("note")]
			.iter()
			.map(|f| {
				crate::files::wire::note_id(f.path.to_str().unwrap())
					.unwrap()
					.to_owned()
			})
			.collect();
		want.sort();
		assert_eq!(ids, want, "reconcile keeps both notes");

		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let space = back
			.spaces
			.iter()
			.find(|x| x.id == native(s.space))
			.and_then(|x| x.note.as_deref());
		assert_eq!(space, session.path.to_str());
		let pane = back
			.panes
			.iter()
			.find(|p| p.id == native(shell))
			.and_then(|p| p.note.clone());
		assert!(pane.is_some());
		assert_eq!(pane, s.pane(shell).and_then(|p| p.note.clone()));
		let old = r#"{"id":1,"name":"work"}"#;
		let saved: SavedSpace = serde_json::from_str(old).expect("an older session parses");
		assert_eq!(saved.note, None);
	}

	#[test]
	fn tab_colors_round_trip_and_older_tabs_read_uncolored() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		s.color_tab(s.tabs[0].id, Some(TabColor::Teal));
		s.new_tab();
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let colors: Vec<Option<TabColor>> = back.tabs.iter().map(|t| t.color).collect();
		assert_eq!(colors, [Some(TabColor::Teal), None]);
		let old = r#"{"id":1,"space":1,"name":null,"root":{"Leaf":1},"focus":1,"zoomed":false}"#;
		let tab: SavedTab = serde_json::from_str(old).expect("an older tab parses");
		assert_eq!(tab.color, None);
	}

	/// A tab's resource ceilings outlive the window in its structure (the
	/// daemon's scripts split under them); an unlimited tab writes none, and
	/// older tabs read unlimited.
	#[test]
	fn tab_limits_round_trip_and_older_tabs_read_unlimited() {
		use std::num::NonZeroU32;

		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let limits = Limits { cpus: None, memory_mib: NonZeroU32::new(2048) };
		s.limit_tab(s.tabs[0].id, limits);
		s.new_tab();
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		assert_eq!(json.matches(r#""limits""#).count(), 1, "{json}");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved: Vec<Limits> = back.tabs.iter().map(|t| t.limits).collect();
		assert_eq!(saved, [limits, Limits::NONE]);
		let old = r#"{"id":1,"space":1,"name":null,"root":{"Leaf":1},"focus":1,"zoomed":false}"#;
		let tab: SavedTab = serde_json::from_str(old).expect("an older tab parses");
		assert!(tab.limits.is_none());
	}

	#[test]
	fn session_locks_round_trip_and_older_sessions_read_unlocked() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let first = s.space;
		s.set_locked(first, true);
		s.new_space(Some(String::from("open")));
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let locks: Vec<bool> = back.spaces.iter().map(|x| x.locked).collect();
		assert_eq!(locks, [true, false]);
		let old: SavedSpace =
			serde_json::from_str(r#"{"id":1,"name":"work"}"#).expect("an older session parses");
		assert!(!old.locked);
	}

	#[test]
	fn session_folds_round_trip_and_older_sessions_read_unfolded() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let first = s.space;
		s.new_space(Some(String::from("open")));
		s.set_folded(first, true);
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let folds: Vec<bool> = back.spaces.iter().map(|x| x.folded).collect();
		assert_eq!(folds, [true, false]);
		let old: SavedSpace =
			serde_json::from_str(r#"{"id":1,"name":"work"}"#).expect("an older session parses");
		assert!(!old.folded);
	}

	/// Parked panes keep both stacks, in order, through the structure a
	/// window adopts, and are no orphans to rescue; older sessions read with
	/// an empty deck, and an empty deck writes nothing.
	#[test]
	fn parked_panes_round_trip_in_both_stacks() {
		use crate::{layout::Axis, session::Alert};

		let dir = tempfile::tempdir().expect("tmp");
		let mut s = attached(dir.path());
		let mut panes = vec![s.focus_id().expect("a pane")];
		for _ in 0..3 {
			s.split(Axis::Row);
			panes.push(s.focus_id().expect("a split"));
		}
		let empty = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		assert!(!empty.contains(r#""park""#), "an empty deck writes nothing");
		for &pane in &panes[..3] {
			assert!(s.park_pane(pane));
		}
		s.record(panes[1], Alert::Waiting, String::from("Allow edit?"));
		let park = s.park().clone();
		assert_eq!(park.quiet, [panes[0], panes[2]]);
		assert_eq!(park.calling, [panes[1]]);
		let json = serde_json::to_string(&s.structure(LOCAL)).expect("structure serializes");
		let back: Structure = serde_json::from_str(&json).expect("structure parses");
		let saved = back
			.spaces
			.iter()
			.find(|x| x.id == native(s.space))
			.map(|x| x.park.clone());
		assert_eq!(saved, Some(park.filter_map(|id| Some(native(id)))));
		// Adopted as another window's change, over a deck that lost them.
		for space in &mut s.spaces {
			space.park = Park::default();
		}
		s.adopt(LOCAL, back, Adopt::Update);
		assert_eq!(s.park(), &park);
		assert!(s.tabs.iter().all(|t| t.pips.is_empty()), "parked panes are no orphans");
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![panes[3]]));
		let old: SavedSpace =
			serde_json::from_str(r#"{"id":1,"name":"work"}"#).expect("an older session parses");
		assert!(old.park.is_empty());
	}

	/// A window closed for good leaves this machine's daemon at once, so the
	/// other windows' presence (and `tern inspect`) stop listing it.
	#[test]
	fn a_window_closed_for_good_leaves_its_daemon() {
		use std::time::{Duration, Instant};

		use crate::daemon::wire::ClientKind;

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let deadline = Instant::now() + Duration::from_secs(5);
		let connect = |kind, key: &str| loop {
			match Client::connect_as(&socket, kind, key) {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		let (client, welcome) = connect(ClientKind::Window, "2");
		let conn = client.conn_id();
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			..crate::settings::Settings::default()
		};
		let mut s = Session::new(settings, dir.path().to_path_buf(), true);
		s.set_window_key(String::from("2"));
		s.attach(client, welcome);
		let (script, _) = connect(ClientKind::Cli, "");
		let attached = || {
			let inspect = script.inspect().expect("inspect");
			inspect.clients.iter().any(|c| c.conn == conn)
		};
		assert!(attached());
		s.close_window();
		let deadline = Instant::now() + Duration::from_secs(5);
		while attached() {
			assert!(Instant::now() < deadline, "the closed window is still attached");
			thread::sleep(Duration::from_millis(10));
		}
	}

	/// The update report: a window quitting with the app leaves this
	/// machine's daemon at once, keeping its sessions, so a launch while
	/// that Tern tears down (its process not gone yet) takes the first
	/// window's key and sessions instead of a key of its own.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn a_quitting_window_leaves_its_daemon_and_a_launch_takes_its_sessions() {
		use std::time::{Duration, Instant};

		use crate::daemon::wire::ClientKind;

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let deadline = Instant::now() + Duration::from_secs(5);
		let (client, welcome) = loop {
			match Client::connect_window(&socket, "", Attach::Fresh) {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		assert_eq!(welcome.window.as_deref(), Some(""));
		let conn = client.conn_id();
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			..crate::settings::Settings::default()
		};
		let mut s = Session::new(settings, dir.path().to_path_buf(), true);
		s.attach(client, welcome);
		let (script, _) = Client::connect_as(&socket, ClientKind::Cli, "").expect("a script");
		let attached = || {
			let inspect = script.inspect().expect("inspect");
			inspect.clients.iter().any(|c| c.conn == conn)
		};
		// While it shows the first key, a launch gets a key of its own.
		let (beside, welcome) =
			Client::connect_window(&socket, "", Attach::Fresh).expect("a launch beside it");
		assert_eq!(welcome.window.as_deref(), Some("2"));
		beside.close_window();
		beside.detach();
		// It quits: gone from the daemon while its process lives on.
		s.leave_daemon();
		assert!(!s.attached());
		let deadline = Instant::now() + Duration::from_secs(5);
		while attached() {
			assert!(Instant::now() < deadline, "the quitting window is still attached");
			thread::sleep(Duration::from_millis(10));
		}
		// The next launch takes the first key, and with it what it kept.
		let (_launch, welcome) =
			Client::connect_window(&socket, "", Attach::Fresh).expect("the next launch");
		assert_eq!(welcome.window.as_deref(), Some(""));
	}

	/// A window closed for good while this machine's daemon is being
	/// redialled (between its loss and the redial's answer) is closed there
	/// once the redial reaches it, so no launch reopens its sessions; the
	/// other window stays.
	#[test]
	fn a_window_closed_while_its_daemon_is_redialled_is_closed_there() {
		use std::time::{Duration, Instant};

		use crate::daemon::wire::ClientKind;

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let connect = |kind, key: &str| {
			let deadline = Instant::now() + Duration::from_secs(5);
			loop {
				match Client::connect_as(&socket, kind, key) {
					Ok(attached) => break attached,
					Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
				}
				thread::sleep(Duration::from_millis(5));
			}
		};
		let eventually = |what: &str, done: &dyn Fn() -> bool| {
			let deadline = Instant::now() + Duration::from_secs(5);
			while !done() {
				assert!(Instant::now() < deadline, "{what}");
				thread::sleep(Duration::from_millis(10));
			}
		};
		let (other, _) = connect(ClientKind::Window, "");
		let (client, welcome) = connect(ClientKind::Window, "2");
		let lost_conn = client.conn_id();
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			..crate::settings::Settings::default()
		};
		let mut s = Session::new(settings, dir.path().to_path_buf(), true);
		s.set_window_key(String::from("2"));
		s.attach(client, welcome);
		s.publish();
		let (script, _) = connect(ClientKind::Cli, "");
		let attached = |conn: u64| {
			let inspect = script.inspect().expect("inspect");
			inspect.clients.iter().any(|c| c.conn == conn)
		};
		// What the daemon keeps for window 2: a launch would reopen it.
		let kept = || {
			let (probe, welcome) = connect(ClientKind::Cli, "2");
			probe.detach();
			welcome.layout.is_some()
		};
		eventually("window 2's structure kept", &kept);
		// The daemon went away: the window redials it.
		let lost = s
			.host_mut(LOCAL)
			.and_then(|h| h.client.take())
			.expect("attached");
		lost.detach();
		eventually("the lost connection gone", &|| !attached(lost_conn));
		let dial = socket.clone();
		s.attached.redial = Some(redial_with(
			Wake::Noop,
			move || Client::connect_window(&dial, "2", Attach::Restore).map_err(ConnectError::from),
			|| {},
			None,
		));
		s.close_window();
		eventually("window 2 closed for good", &|| !kept());
		assert!(attached(other.conn_id()), "the other window stays");
	}

	/// A window waiting for a silent daemon runs nothing of its own
	/// meanwhile and opens the daemon's sessions once it answers; a wait
	/// that runs out runs the window's programs here.
	#[test]
	fn a_window_waits_for_a_silent_daemon_before_running_programs_itself() {
		use std::{
			sync::atomic::{AtomicBool, Ordering},
			time::{Duration, Instant},
		};

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let new = || {
			let settings = crate::settings::Settings {
				shell: String::from("/bin/sh"),
				..crate::settings::Settings::default()
			};
			Session::new(settings, dir.path().to_path_buf(), true)
		};
		type Dial = Box<dyn FnMut() -> Result<(Client, Welcome), ConnectError> + Send>;
		let waiting = |s: &mut Session, dial: Dial, until: Option<Instant>| {
			s.attached.redial =
				Some(Redial { awaited: true, ..redial_with(Wake::Noop, dial, || {}, until) });
			s.set_wake(Wake::Noop);
		};
		let settle = |s: &mut Session| {
			let deadline = Instant::now() + Duration::from_secs(10);
			while !s.poll_redial() {
				assert!(Instant::now() < deadline, "the wait never ended");
				thread::sleep(Duration::from_millis(10));
			}
		};
		let started = |s: &Session| {
			s.panes
				.iter()
				.filter(|p| p.body.is_program())
				.all(|p| p.term.is_some())
		};

		let silent = Arc::new(AtomicBool::new(true));
		let mut s = new();
		let (quiet, dial) = (Arc::clone(&silent), socket.clone());
		waiting(
			&mut s,
			Box::new(move || {
				if quiet.load(Ordering::Relaxed) {
					return Err(ConnectError::Silent);
				}
				Client::connect_window(&dial, "", Attach::Fresh).map_err(ConnectError::from)
			}),
			None,
		);
		assert!(!s.panes.iter().any(|p| p.term.is_some()), "nothing runs in the window");
		assert!(!s.local_settled());
		silent.store(false, Ordering::Relaxed);
		settle(&mut s);
		assert!(s.host(LOCAL).is_some_and(|h| h.client.is_some()), "the daemon attached");
		assert!(s.local_settled());
		assert!(started(&s), "its panes run at the daemon");

		let mut s = new();
		waiting(&mut s, Box::new(|| Err(ConnectError::Silent)), Some(Instant::now()));
		settle(&mut s);
		assert!(s.host(LOCAL).is_none_or(|h| h.client.is_none()));
		assert!(started(&s), "the window runs them itself");
	}

	#[test]
	fn startup_windows_share_one_limit_across_restart_and_daemon_state() {
		let previous = || (2..=5).map(|n| n.to_string()).collect();
		let kept = |end| {
			(4..=end)
				.map(|n| n.to_string())
				.chain([String::new()])
				.collect()
		};

		let mut normal = StartupWindows::Awaiting(previous());
		assert!(!normal.welcome("", kept(8)));
		assert_eq!(normal.take(), ["2", "3", "4", "5", "6", "7", "8"]);

		let mut large = StartupWindows::Awaiting(previous());
		assert!(large.welcome("", kept(9)));
		assert!(large.take().is_empty(), "only the launch window should open");
		assert!(large.has_others(), "the unseen sessions must survive a daemon upgrade");

		for mut window in [normal, large, StartupWindows::Inactive] {
			window.welcome("2", vec![String::new()]);
			assert!(window.take().is_empty(), "no second wave on attach or reconnect");
		}
	}

	/// A restart's replacement shows the windows that quit, the first
	/// window's first, taking each key as it is: while the Tern that quit
	/// still shows it at the daemon (its leaving not seen yet), the
	/// replacement gets that window's sessions, where a launch would get a
	/// window of its own.
	#[test]
	fn a_restart_takes_the_windows_that_quit_even_before_they_left() {
		use std::time::{Duration, Instant};

		use crate::daemon::wire::ClientKind;

		let new = || Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let launch = new();
		assert_eq!(launch.boot_attach(), Attach::Fresh, "a launch opens afresh");
		let mut s = new();
		s.restore_windows(vec![String::from("2"), String::new(), String::from("4")]);
		assert_eq!(s.window_key(), "", "the first window's key first");
		assert_eq!(s.boot_attach(), Attach::Restore);
		assert!(s.take_reopen().is_empty(), "wait for the daemon before opening siblings");

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let served = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&served))
			.expect("daemon thread");
		let deadline = Instant::now() + Duration::from_secs(5);
		let (quitting, welcome) = loop {
			match Client::connect_window(&socket, "2", Attach::Fresh) {
				Ok(attached) => break attached,
				Err(error) => assert!(Instant::now() < deadline, "no daemon: {error}"),
			}
			thread::sleep(Duration::from_millis(5));
		};
		let id = welcome.ids + 1;
		quitting.publish(format!(r#"{{"panes":[{{"id":{id}}}]}}"#));
		let kept = || {
			let (probe, welcome) = Client::connect_as(&socket, ClientKind::Cli, "2").expect("probe");
			probe.detach();
			welcome.layout.is_some()
		};
		while !kept() {
			assert!(Instant::now() < deadline, "window 2's structure kept");
			thread::sleep(Duration::from_millis(10));
		}
		let (client, welcome) =
			Client::connect_window(&socket, s.window_key(), s.boot_attach()).expect("main attaches");
		s.attach(client, welcome);
		assert_eq!(s.take_reopen(), ["2", "4"]);
		assert!(s.take_reopen().is_empty(), "the restore is consumed once");
		// The Tern that quit still shows window 2.
		let (_, fresh) =
			Client::connect_window(&socket, "2", launch.boot_attach()).expect("a launch attaches");
		assert_ne!(fresh.window.as_deref(), Some("2"), "a launch opens a window of its own");
		let mut s = new();
		s.restore_windows(vec![String::from("2")]);
		let (client, welcome) =
			Client::connect_window(&socket, s.window_key(), s.boot_attach()).expect("attaches");
		assert_eq!(welcome.window.as_deref(), Some("2"));
		assert!(welcome.layout.is_some(), "with the sessions it kept");
		s.attach(client, welcome);
		assert_eq!(s.window_key(), "2");
		drop(quitting);
	}

	#[test]
	fn a_redial_starts_the_daemon_again_unless_its_user_stopped_it() {
		let launched = std::cell::Cell::new(0);
		let launch = || {
			launched.set(launched.get() + 1);
			Ok(())
		};
		relaunch(true, launch);
		assert_eq!(launched.get(), 0, "held: only opening Tern starts it");
		relaunch(false, launch);
		assert_eq!(launched.get(), 1);
	}

	#[test]
	fn a_launch_takes_the_fresh_tab_and_survives_the_daemon_replacing_it() {
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/home"), true);
		let shown = |s: &Session| -> Vec<(PathBuf, Option<String>)> {
			let panes = s.tabs.iter().filter_map(|t| s.pane(t.focus));
			panes.map(|p| (p.cwd.clone(), p.command.clone())).collect()
		};
		s.launch_in(PathBuf::from("/a"), None);
		assert_eq!(shown(&s), [(PathBuf::from("/a"), None)], "the fresh tab moved, no second tab");
		s.launch_in(PathBuf::from("/b"), Some(String::from("htop")));
		let both = [(PathBuf::from("/a"), None), (PathBuf::from("/b"), Some(String::from("htop")))];
		assert_eq!(shown(&s), both, "a later one opens beside it");
		// A daemon that kept nothing replaces the fresh tab: the launch's
		// tabs, not one at home.
		s.fresh_host(LOCAL, Adopt::Show(Show::Saved));
		assert_eq!(shown(&s), both);
		// Launched, a folder opens a tab of its own.
		s.launch_in(PathBuf::from("/c"), None);
		assert_eq!(shown(&s).len(), 3);
	}

	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	#[test]
	fn a_sent_tab_opens_with_its_splits_sizes_focus_name_and_color() {
		use crate::{
			cloud::tab::Layout,
			layout::{Axis, Split},
		};
		let split = |id, axis, ratio, a, b| {
			Node::Split(Split { id, axis, ratio, a: Box::new(a), b: Box::new(b) })
		};
		let sent = split(
			1,
			Axis::Row,
			0.3,
			split(2, Axis::Column, 0.6, Node::Leaf(11), Node::Leaf(12)),
			Node::Leaf(13),
		);
		let (layout, _) = Layout::of(&sent);
		let spec = layout.spec(Some(String::from("work")), &mut |n| super::super::Launch {
			cwd: Some(PathBuf::from(format!("/m/{n}"))),
			..super::super::Launch::default()
		});
		let mut s = Session::new(crate::settings::Settings::default(), PathBuf::from("/tmp"), true);
		let before = s.tabs.len();
		s.open_sent(s.space, PathBuf::from("/tmp"), &hosts::StartTab {
			spec,
			typed: vec![None, None, None],
			focus: 1,
			color: Some(TabColor::Teal),
		});
		assert_eq!(s.tabs.len(), before + 1);
		let tab = s.tabs.last().expect("the sent tab").clone();
		let (opened, leaves) = Layout::of(&tab.root);
		assert_eq!(opened, layout, "the same splits and sizes, leaves in the same order");
		let cwds: Vec<PathBuf> = leaves
			.iter()
			.map(|&id| s.pane(id).expect("a pane").cwd.clone())
			.collect();
		assert_eq!(cwds, [PathBuf::from("/m/0"), PathBuf::from("/m/1"), PathBuf::from("/m/2")]);
		assert_eq!(tab.focus, leaves[1]);
		assert_eq!(tab.name.as_deref(), Some("work"));
		assert_eq!(tab.color, Some(TabColor::Teal));
	}
}
