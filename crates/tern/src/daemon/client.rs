//! A window's side of the daemon (see the [module docs](super)), and a
//! script's.
//!
//! The connection, the handshake, pulling each pane's screen and scrollback
//! in the order the window shows them ([`Client::prioritize`], `pull`) from
//! a daemon that lets it ([`wire::PULL_LEVEL`]; older ones send every
//! screen at the handshake), a reader feeding output into the panes'
//! [`Inbox`]es, and the [`Link`] each remote [`Terminal`] writes through.
//! The same client asks the daemon questions
//! ([`Client::inspect`], [`Client::process`], [`Client::capture`],
//! [`Client::wait`]), types into panes ([`Client::key`], [`Client::mouse`],
//! [`Client::paste`]) and follows its events ([`Client::subscribe`]); a
//! script connects as [`ClientKind::Cli`] ([`Client::connect_as`]) and gets
//! no screens or output.
//!
//! One [`Client`] type serves both kinds of daemon: the user's own over its
//! Unix socket or named pipe ([`Client::connect_to`]) and one on another
//! machine through
//! `tern remote serve` ([`super::remote::connect`]), whose link reconnects
//! by itself and reports how it is doing as [`Update::Link`].

use std::{
	collections::{HashMap, HashSet, VecDeque},
	io,
	path::Path,
	sync::{
		Arc, Weak,
		atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
	},
	time::Duration,
};
#[cfg(not(target_arch = "wasm32"))]
use std::{thread, time::Instant};

use bytes::Bytes;
use flume::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use stencil_files::proto as fs;
#[cfg(target_os = "macos")]
use stencil_platform::AgentError;
use stencil_screen::{Mirror, proto as screen};
#[cfg(target_os = "macos")]
use stencil_sys::user::Env;
use stencil_term::{
	CaptureFormat, Config, Inbox, Link, Mods, MouseAction, MouseButton, PromptConfig, RelayedBlob,
	RelayedImage, Screen, Terminal,
};

#[cfg(unix)]
use super::identity::PANE_SOCKET_ENV;
#[cfg(not(target_arch = "wasm32"))]
use super::transport::{self, Stream};
pub use super::wire::Depth;
#[cfg(not(target_arch = "wasm32"))]
use super::wire::{ClientKind, DecodeError};
use super::{
	identity::Identity,
	omp::OmpFailure,
	wire::{
		self, Event, Events, Inspect, ProcessInfo, PushGrant, Reply, Request, Spawn, Summary, Until,
	},
};
use crate::{
	browse::Entry,
	limits::Room,
	view::woken::{Source, Woken},
};

mod pull;

/// How long the handshake may take before the window gives up on the
/// daemon.
#[cfg(not(target_arch = "wasm32"))]
const HANDSHAKE: Duration = Duration::from_secs(2);
/// How long a freshly started daemon gets to open its socket.
#[cfg(not(target_arch = "wasm32"))]
const STARTUP: Duration = Duration::from_secs(2);
/// How long a daemon being replaced gets to stop: after SIGTERM, and again
/// after SIGKILL, or after `TerminateProcess` ([`Client::replace`]), or
/// after [`Request::Stop`] ([`Client::restart_local`]). Longer on Windows,
/// where a daemon stopping closes each pane's pseudoconsole, which waits for
/// its console host and the programs in it to end.
#[cfg(not(target_arch = "wasm32"))]
const STOP: Duration = Duration::from_secs(if cfg!(windows) { 10 } else { 2 });
/// How long a daemon upgrading in place gets to hand everything over and
/// its new image to take it ([`Client::restart_local`]): every scrollback
/// goes through a file both ways.
#[cfg(not(target_arch = "wasm32"))]
const UPGRADE: Duration = Duration::from_secs(10);
/// How long the daemon gets to answer a question ([`Client::inspect`],
/// [`Client::process`], [`Client::capture`]).
const QUERY: Duration = Duration::from_secs(10);
/// How long a daemon may take to save a pane ([`Client::pane_save`]): its
/// whole scrollback, over a network link too.
const SAVE_WAIT: Duration = Duration::from_mins(1);

/// A pane as its daemon keeps it ([`Client::pane_save`]).
#[derive(Debug)]
pub struct SavedPane {
	/// Its grid.
	pub cols:      u16,
	/// Its rows.
	pub rows:      u16,
	/// Its program's exit status, if it exited.
	pub exited:    Option<i32>,
	/// It stays after its program exits.
	pub keep_open: bool,
	/// Its screen (`stencil_term::Screen::save`).
	pub screen:    Bytes,
	/// Its whole scrollback (`stencil_term::Screen::save_history`).
	pub history:   Bytes,
}

/// How long a restarting daemon gets to see the windows it told leave
/// ([`wire::RESTART_WAIT`] at most) and hand itself over
/// ([`Client::restart`]).
#[cfg(not(target_arch = "wasm32"))]
const RESTART: Duration = Duration::from_secs(wire::RESTART_WAIT.as_secs() + UPGRADE.as_secs());
/// How long the daemon gets to write one [`Client::put`] chunk (a slow
/// disk, a crowded relay).
const PUT_WAIT: Duration = Duration::from_secs(60);

/// Whether a daemon of protocol level `version` on this machine becomes
/// another build in place, keeping every program running
/// ([`Request::Upgrade`]; Unix only: Windows has no `exec`).
#[cfg(not(target_arch = "wasm32"))]
pub const fn upgrades_in_place(version: u32) -> bool {
	cfg!(unix) && version >= wire::HANDOFF
}

/// Reads `source` into `buf` until it is full or the source ends; how much
/// was read.
fn fill(source: &mut impl io::Read, buf: &mut [u8]) -> io::Result<usize> {
	let mut filled = 0;
	while filled < buf.len() {
		match source.read(&mut buf[filled..]) {
			Ok(0) => break,
			Ok(n) => filled += n,
			Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
			Err(error) => return Err(error),
		}
	}
	Ok(filled)
}

/// How [`Client::restart_local`] restarted the daemon.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
	/// It became this build in place: every program runs on.
	HandedOver,
	/// It stopped and this build's daemon restored what it saved: the
	/// programs started again (agent panes resuming their omp sessions,
	/// agents and editors running again, the rest as shells).
	Restored,
}

/// What [`Client::restart_local`] may do to the programs the daemon runs:
/// the consent its caller has from its user.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Programs {
	/// Keep them running: the daemon becomes this build in place, or else
	/// runs on unchanged ([`RestartError::Kept`]). What a restart whose
	/// user was told everything keeps running, or was told nothing, does.
	Keep,
	/// End them if it must: in place where it can, else the daemon stops
	/// and this build's restores what it saved. Its user was told they end,
	/// or nothing would be lost.
	MayEnd,
	/// End them: never in place, which keeps the daemon's process (macOS:
	/// renewing the code identity privacy holds against its programs).
	End,
}

/// Why [`Client::restart_local`] did not restart the daemon.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RestartError {
	/// It could not become this build in place, which was all
	/// [`Programs::Keep`] allowed: it runs on unchanged, its programs with
	/// it. Why.
	#[error("{0}")]
	Kept(String),
	/// The restart failed: why.
	#[error("{0}")]
	Failed(String),
}

/// What [`Client::restart`] (`tern restart`) did.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restarted {
	/// How many windows told to start again left to do so (from a daemon
	/// before [`wire::RELAUNCHED_LEVEL`]: were told).
	pub windows: u32,
	/// How many windows told to start again hung, their processes ended
	/// (always 0 from a daemon before [`wire::RELAUNCHED_LEVEL`]).
	pub failed:  u32,
	/// Why the daemon kept running its build; `None`: it became the build
	/// installed in place, every program running on.
	pub kept:    Option<String>,
}

/// What the handshake says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
	/// The first id of the window's block (ids from here on are its own).
	pub ids:      u64,
	/// The structure the last window of this window's key published
	/// (JSON), if any.
	pub layout:   Option<String>,
	/// Who the daemon takes this window for (`tern whoami` in its panes).
	pub identity: Identity,
	/// This connection's id at the daemon ([`Client::conn_id`]).
	pub conn:     u64,
	/// The commit the daemon's build was made from (`None`: a development
	/// build).
	pub build:    Option<String>,
	/// The daemon's protocol level ([`wire::VERSION`] of its build).
	pub version:  u32,
	/// The daemon's plugin catalog (JSON); `None` before protocol 14.
	pub plugins:  Option<String>,
	/// The window key the daemon attached this window as ([`Attach::Fresh`]
	/// may get another than it asked for);
	/// `None` before protocol 16.
	pub window:   Option<String>,
}

/// How a window takes its window key at the daemon
/// ([`Client::connect_running`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
	/// Opening afresh (a launch, New Window): when another of the daemon's
	/// machine's windows already shows the key asked for, the daemon gives
	/// this one a key of its own ([`Welcome::window`]), a launch's first
	/// window the sessions of a window of this machine that left without
	/// closing for good if there are any; another machine's window showing
	/// it is mirrored.
	Fresh,
	/// Taking the key asked for as it is: a window reconnecting, or
	/// reopening the sessions the daemon kept for it.
	Restore,
}

/// An older build's daemon holds the socket: it hung up on the hello
/// without a word (every daemon before protocol 12 reads one as malformed).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stale {
	/// Its process: the socket's peer credentials, the pipe's server on
	/// Windows; `None` where the platform does not say.
	pub pid:    Option<u32>,
	/// What happened, for the user.
	pub reason: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for Stale {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.reason)
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for Stale {}

/// Why attaching to this machine's daemon failed.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub enum ConnectError {
	/// An older build's daemon holds the socket and hung up on the hello
	/// ([`Client::replace`]).
	Stale(Stale),
	/// A daemon holds the socket but did not answer the hello in time
	/// ([`HANDSHAKE`]): it is busy, or becoming another build in place. It
	/// answers later; another daemon started now would only wait for it.
	/// One stuck becoming another build never does (`super::rescue`).
	Silent,
	/// Nothing listens there, or the handshake broke.
	Failed(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for ConnectError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Stale(stale) => f.write_str(&stale.reason),
			Self::Silent => f.write_str("the session daemon did not answer in time"),
			Self::Failed(reason) => f.write_str(reason),
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl From<io::Error> for ConnectError {
	/// Recovers the [`Stale`] [`Client::connect_as`] wraps in its error,
	/// and tells a hello nobody answered ([`ConnectError::Silent`]).
	fn from(error: io::Error) -> Self {
		let inner = error.get_ref();
		if let Some(stale) = inner.and_then(|inner| inner.downcast_ref::<Stale>()) {
			Self::Stale(stale.clone())
		} else if unanswered(&error) {
			Self::Silent
		} else {
			Self::Failed(error.to_string())
		}
	}
}

/// Whether `error` is the hello's wait running out ([`Client::handshake`]'s
/// read timeout): `WouldBlock` (`EAGAIN`) on Unix sockets, `TimedOut` on
/// Windows pipes.
#[cfg(not(target_arch = "wasm32"))]
fn unanswered(error: &io::Error) -> bool {
	matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// What the daemon's prompt engine sent for a pane ([`Update::Prompt`]):
/// the latest of each kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptNews {
	/// The values its bar shows now.
	pub values: Option<Arc<stencil_term::Values>>,
	/// How its bar looks now.
	pub config: Option<PromptConfig>,
}

impl PromptNews {
	/// Applies it to the pane's screen (its bars re-render).
	pub fn apply(self, screen: &mut Screen) {
		if let Some(config) = self.config {
			screen.set_prompt_config(config);
		}
		if let Some(values) = self.values {
			screen.set_prompt_values(values);
		}
	}
}

/// News from the daemon the session applies on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
	/// A pane's scrollback arrived ([`Screen::restore_history`]).
	History {
		/// The pane.
		pane:  u64,
		/// The scrollback snapshot.
		bytes: Bytes,
	},
	/// Another client changed the structure.
	Layout {
		/// The structure (JSON).
		json:     String,
		/// Its revision ([`wire::Reply::Layout`]): the `base` of the next
		/// [`Client::publish_over`]. 0 from a daemon before
		/// [`wire::SWAP_LEVEL`], or with a reconnected link's welcome (the
		/// daemon then knows the window holds it).
		revision: u64,
	},
	/// The daemon's answer to the window's structure `id`
	/// ([`Client::publish_over`]): whether it kept it, and the revision of
	/// the structure it keeps now.
	LayoutSwapped {
		/// The structure's id ([`Client::publish_over`]).
		id:       u64,
		/// The daemon kept it; false: another client's came in first, which
		/// the window hears before this answer.
		swapped:  bool,
		/// The revision of the structure the daemon keeps.
		revision: u64,
	},
	/// A pane's program could not start.
	Failed {
		/// The pane.
		pane:  u64,
		/// Why.
		error: String,
	},
	/// A reconnected link re-sent pane `pane`'s screen: replace its terminal
	/// with [`Client::take_terminal`] (its scrollback follows as
	/// [`Update::History`]).
	Resync {
		/// The pane.
		pane: u64,
	},
	/// A network link's state changed.
	Link(LinkState),
	/// A script's browser automation op for this window
	/// ([`wire::Reply::BrowserCall`]): answer it with
	/// [`Client::answer_browser`] under `call` while [`Client::conn_id`] is
	/// still `conn` (a reconnected link's daemon knows no such call).
	BrowserCall {
		/// The daemon's call id.
		call: u64,
		/// The op (JSON).
		json: String,
		/// The connection it came over ([`Client::conn_id`]).
		conn: u64,
	},
	/// A CLI's control line for this window ([`wire::Reply::ControlCall`]):
	/// answer it with [`Client::answer_control`] under `call` while
	/// [`Client::conn_id`] is still `conn`.
	ControlCall {
		/// The daemon's call id.
		call: u64,
		/// The command line.
		line: String,
		/// The connection it came over ([`Client::conn_id`]).
		conn: u64,
	},
	/// Tern restarts ([`wire::Reply::Relaunch`]; for a window that said it
	/// starts again when asked, [`Client::offer_relaunch`]).
	Relaunch,
	/// The restart a [`Update::Relaunch`] announced failed, with why
	/// ([`wire::Reply::RestartFailed`]): the window stays.
	RestartFailed(String),
	/// The daemon stops for its user ([`wire::Reply::Quit`]): the window
	/// quits, every window of its process, keeping its sessions, and
	/// starts neither Tern nor a daemon again.
	Quit,
	/// The tray asks this window to show something
	/// ([`wire::Reply::Show`]).
	Show(wire::Show),
	/// The daemon's machine's host preferences (JSON, `settings.json`'s
	/// shape) after a [`Client::host_settings`], with why its patch was
	/// refused (empty: it saved, or there was none).
	HostSettings {
		/// The host preferences.
		settings: String,
		/// Why the patch did not apply.
		error:    String,
	},
	/// The hosts the daemon's machine saved and shares, after a
	/// [`Client::shared_hosts`].
	SharedHosts(Vec<wire::SharedHost>),
	/// The daemon's plugin catalog (JSON) after a reload of `plugin` (empty:
	/// all of them).
	Plugins {
		/// The catalog.
		catalog: String,
		/// The one plugin reloaded (empty: all).
		plugin:  String,
	},
	/// A lens block's native view after a block event
	/// ([`Client::block_event`]).
	LensView {
		/// The pane.
		pane:  u64,
		/// The block's surface id.
		block: u32,
		/// The view (JSON); `None`: none.
		view:  Option<String>,
	},
	/// Effects a plugin asks of this window (JSON list).
	Effects(String),
	/// The widgets the daemon's plugins' host halves offer the widget bar,
	/// with what each shows now (JSON list of
	/// `stencil_plugins::widget::HostWidget`).
	Widgets(String),
	/// The daemon's prompt engine computed pane `pane`'s bar afresh, or its
	/// prompt config changed: apply [`Client::take_prompt`] to its screen.
	Prompt {
		/// The pane.
		pane: u64,
	},
	/// What the tmux client running in pane `pane` shows changed
	/// ([`wire::Reply::Tmux`]); `None`: no tmux client runs there any more.
	Tmux {
		/// The pane the tmux client runs in.
		pane: u64,
		/// What it shows.
		view: Option<wire::TmuxView>,
	},
	/// An open for this window to run ([`Client::take_opens`]): answer it
	/// with [`Client::answer_open`] under `call`.
	OpenCall {
		/// The daemon's call id.
		call:    u64,
		/// The request (`open::Request` JSON).
		request: String,
	},
	/// The connection is gone for good: the local daemon died, or a remote
	/// link gave up (after [`LinkState::Failed`]).
	Lost,
}

/// How a network link is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
	/// Connected and in sync: after [`Self::Reconnecting`] on a new
	/// connection ([`Update::Resync`] came first), after [`Self::Stalled`]
	/// on the same one (nothing was missed).
	Connected,
	/// The connection still stands but the host has not been heard for a
	/// few seconds (a network change, a dead Wi-Fi); requests queue and go
	/// out when it answers again, or the link reconnects once the
	/// connection times out or the user asks ([`Client::reconnect`]).
	Stalled,
	/// The connection dropped; trying again (requests queue meanwhile).
	Reconnecting {
		/// Attempts so far, from 1 (from 1 again once the user asks to
		/// retry).
		attempt: u32,
		/// Why the last one failed.
		error:   String,
	},
	/// It cannot come back without the user (the host key changed, access
	/// was revoked); [`Update::Lost`] follows.
	Failed(String),
}

/// How requests reach the daemon: its local socket, or a network link.
pub(super) trait Transport: Send + Sync {
	/// Sends a request; a broken connection shows up as an [`Update`].
	fn send(&self, request: &Request);
	/// Sends git `request` ([`Request::Git`]), made while the link was in
	/// git epoch `_epoch` ([`Shared::git_current`]). A link that queues
	/// requests across an outage drops the ones it has not written once
	/// the epoch moves on: their engines and finds ended with the
	/// connection, and [`Shared::reopen_gits`] asks again what still
	/// matters.
	fn send_git(&self, request: &Request, _epoch: u64) {
		self.send(request);
	}
	/// Sends sync `request` ([`Request::Sync`], [`Request::HistoryPage`],
	/// [`Request::Shown`]), made for connection `_generation`
	/// ([`Shared::pull_current`]). A link that queues requests across an
	/// outage drops the ones it has not written once the link dropped: the
	/// next connection syncs every pane afresh, and one asked twice would
	/// get its output twice.
	fn send_pull(&self, request: &Request, _generation: u64) {
		self.send(request);
	}
	/// Ends the connection; the daemon keeps every program running.
	fn close(&self);
	/// Whether a daemon answers what it sends: not a replayed recording's
	/// ([`Silent`]), whose questions fail at once.
	fn answers(&self) -> bool {
		true
	}
	/// The smoothed round-trip time to the daemon, over a network.
	fn rtt(&self) -> Option<Duration>;
	/// Has a network link that is [`LinkState::Stalled`] or
	/// [`LinkState::Reconnecting`] try a fresh connection now; nothing for a
	/// local socket.
	fn reconnect(&self) {}
	/// The app came back to the front: a network link makes sure its
	/// connection still answers, connecting afresh soon when it does not;
	/// nothing for a local socket.
	fn check(&self) {}
	/// The proxy that loads pages through a network link's host, started
	/// the first time ([`Client::page_proxy`]); `None` for a local socket,
	/// or when it cannot start.
	#[cfg(not(target_arch = "wasm32"))]
	fn page_proxy(&self) -> Option<crate::daemon::remote::PageProxy> {
		None
	}
}

/// No daemon: a replayed recording's client ([`Client::replaying`]), whose
/// requests go nowhere.
struct Silent;

impl Transport for Silent {
	fn send(&self, _: &Request) {}

	fn close(&self) {}

	fn answers(&self) -> bool {
		false
	}

	fn rtt(&self) -> Option<Duration> {
		None
	}
}

/// Maximum bytes of requests held queued behind the frame currently being
/// written before the transport drops/closes the stalled connection instead of
/// blocking the sending thread (UI thread). A single frame sent into an empty
/// queue always fits (so a paste of any size goes at once).
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::daemon) const SEND_BUDGET: usize = 64 << 20;

/// Result of attempting a non-blocking budgeted enqueue on [`BoundedQueue`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::daemon) enum PushOutcome {
	/// The frame was accepted and enqueued within the byte budget.
	Queued,
	/// Enqueueing this frame would exceed the budget while frames are already
	/// waiting; the queue has transitioned to closed so the transport can tear
	/// down or reset the connection without blocking the caller.
	Overflow {
		/// Bytes already waiting before this frame.
		waiting: usize,
	},
	/// The queue was already closed or its receiver ended.
	Closed,
}

/// Non-blocking byte-budgeted queue accounting shared by local ([`Socket`])
/// and remote (`super::remote::client::Remote`) transports.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::daemon) struct BoundedQueue {
	/// Bytes sent and not yet taken by the writer; `None` once closed.
	bytes:  Mutex<Option<usize>>,
	/// Maximum waiting bytes allowed when frames are already queued.
	budget: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl BoundedQueue {
	/// Creates an open queue enforcing `budget` queued bytes.
	pub(in crate::daemon) const fn new(budget: usize) -> Self {
		Self { bytes: Mutex::new(Some(0)), budget }
	}

	/// The configured byte budget.
	pub(in crate::daemon) const fn budget(&self) -> usize {
		self.budget
	}

	/// Attempts to reserve `len` bytes and invoke `send` under the queue lock so
	/// frames stay ordered with byte accounting. Never blocks waiting for room:
	/// if `waiting > 0 && waiting + len > budget`, closes the queue (`None`) and
	/// returns [`PushOutcome::Overflow`].
	pub(in crate::daemon) fn push(&self, len: usize, send: impl FnOnce() -> bool) -> PushOutcome {
		let mut bytes = self.bytes.lock();
		let Some(waiting) = *bytes else {
			return PushOutcome::Closed;
		};
		if waiting == 0 || waiting.saturating_add(len) <= self.budget {
			if send() {
				*bytes = Some(waiting.saturating_add(len));
				PushOutcome::Queued
			} else {
				*bytes = None;
				PushOutcome::Closed
			}
		} else {
			*bytes = None;
			PushOutcome::Overflow { waiting }
		}
	}

	/// The writer took a frame of `len` bytes from the queue.
	pub(in crate::daemon) fn took(&self, len: usize) {
		if let Some(waiting) = self.bytes.lock().as_mut() {
			*waiting = waiting.saturating_sub(len);
		}
	}

	/// Marks the queue closed; subsequent pushes drop immediately.
	pub(in crate::daemon) fn close(&self) {
		*self.bytes.lock() = None;
	}

	/// Whether the queue has been closed (ended or overflowed).
	pub(in crate::daemon) fn is_closed(&self) -> bool {
		self.bytes.lock().is_none()
	}

	/// Reopens a closed queue after draining stale frames (remote reconnect).
	pub(in crate::daemon) fn reopen(&self) {
		*self.bytes.lock() = Some(0);
	}

	/// Current waiting bytes, or `None` when closed.
	#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
	pub(in crate::daemon) fn waiting(&self) -> Option<usize> {
		*self.bytes.lock()
	}
}

/// The local daemon's socket (a named pipe on Windows), written by a thread of
/// its own in the order requests were sent ([`Socket::open`]), so sending
/// threads (the window's UI thread: every key, paste and resize) never block
/// on a stalled daemon. Exceeding [`SEND_BUDGET`] while frames wait closes the
/// connection immediately so normal link-lost / reconnect handling takes over.
#[cfg(not(target_arch = "wasm32"))]
struct Socket {
	/// Frames for the writer thread, oldest first; `None` ends the connection
	/// once the frames before it went out.
	frames: Sender<Option<Bytes>>,
	/// Non-blocking byte budget for `frames`.
	queued: Arc<BoundedQueue>,
	/// Handle cloned from the stream to shut it down immediately on overflow,
	/// waking both a writer blocked in `write_frame` and the reader thread.
	abort:  Stream,
}

#[cfg(not(target_arch = "wasm32"))]
impl Socket {
	/// Starts the thread writing what is sent to `stream`, the clone of the
	/// connection the reader thread does not read, holding at most `budget`
	/// bytes ([`SEND_BUDGET`]) behind the frame it writes.
	///
	/// # Errors
	/// When the stream cannot be cloned or the writer thread cannot start.
	fn open(mut stream: Stream, budget: usize) -> io::Result<Self> {
		let abort = stream.try_clone()?;
		let (frames, queue) = flume::unbounded::<Option<Bytes>>();
		let queued = Arc::new(BoundedQueue::new(budget));
		let writer = Arc::clone(&queued);
		stencil_thread::Builder::new("tern-daemon-writer", stencil_thread::Qos::User).spawn(
			move || {
				// Every key typed into a pane crosses this thread.
				while let Ok(frame) = queue.recv() {
					let Some(frame) = frame else {
						let _ = stream.shutdown(std::net::Shutdown::Both);
						break;
					};
					writer.took(frame.len());
					if let Err(error) = wire::write_frame(&mut stream, &frame) {
						tracing::debug!(error = %error, "daemon connection writer ended");
						break;
					}
				}
				writer.close();
			},
		)?;
		Ok(Self { frames, queued, abort })
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl Transport for Socket {
	fn send(&self, request: &Request) {
		// Encoded on the sending thread: the writer only writes.
		if let Ok(frame) = request.frame() {
			let len = frame.len();
			if let PushOutcome::Overflow { waiting } = self
				.queued
				.push(len, || self.frames.send(Some(frame)).is_ok())
			{
				tracing::warn!(
					waiting,
					frame = len,
					budget = self.queued.budget(),
					"the session daemon is not reading; closing stalled connection"
				);
				let _ = self.frames.send(None);
				let _ = self.abort.shutdown(std::net::Shutdown::Both);
			}
		}
	}

	fn close(&self) {
		// After every request sent before it: a window closing for good says
		// so ([`Client::close_window`]) before it detaches.
		let _ = self.frames.send(None);
	}

	fn rtt(&self) -> Option<Duration> {
		None
	}
}

/// A pane's screen that arrived before the session built its terminal.
struct Pending {
	/// [`Screen::save`] bytes.
	screen: Bytes,
	/// The screen's size.
	size:   (u16, u16),
	/// Where its output queues meanwhile.
	inbox:  Inbox,
}

/// What a [`Listing`] received so far.
#[derive(Debug, Default)]
struct Listed {
	/// Entries not drained yet.
	entries: Vec<Entry>,
	/// The last batch came.
	done:    bool,
	/// The absolute directory the daemon listed.
	root:    Option<String>,
	/// Why it failed.
	error:   Option<String>,
}

/// What an [`FsSession`] shares with the reader.
#[derive(Debug, Default)]
struct Tree {
	/// Events not taken yet.
	events:  Mutex<VecDeque<fs::Event>>,
	/// The last [`fs::Request::Open`] sent, sent again after a reconnect.
	open:    Mutex<Option<fs::Request>>,
	/// The last [`fs::Request::Resolve`] sent, until its
	/// [`fs::Event::Resolved`] came: sent again after a reconnect, as the
	/// engine that would have answered it is gone.
	resolve: Mutex<Option<fs::Request>>,
}

impl Tree {
	/// What a new engine for the session is asked again: the last open,
	/// and a resolution no answer came for.
	fn replay(&self) -> impl Iterator<Item = fs::Request> + use<> {
		let open = self.open.lock().clone();
		let resolve = self.resolve.lock().clone();
		open.into_iter().chain(resolve)
	}
}

/// What a [`ScreenSession`] shares with the reader.
#[derive(Debug, Default)]
struct Shown {
	/// Frames decode into it on the connection's thread.
	mirror: Mirror,
	/// Events but frames, not taken yet.
	events: Mutex<VecDeque<screen::Event>>,
	/// The last [`screen::Request::Open`] sent, its fit updated by every
	/// [`screen::Request::Fit`] since: sent again after a reconnect.
	open:   Mutex<Option<screen::Open>>,
}

/// What a [`ProcsSession`] or a [`VitalsSession`] shares with the reader.
#[derive(Debug, Default)]
struct Sampled {
	/// The newest process sample, renumbered by the session
	/// ([`Self::received`]).
	latest:   Mutex<Option<Arc<stencil_procs::Snapshot>>>,
	/// The newest vital signs, renumbered likewise.
	vitals:   Mutex<Option<stencil_procs::Vitals>>,
	/// Samples received so far: the host's numbering starts over with
	/// every connection, the session's does not.
	received: AtomicU64,
	/// Signal outcomes and failures, not taken yet.
	news:     Mutex<VecDeque<super::procs::ProcsReply>>,
	/// The last [`super::procs::ProcsRequest::Run`] or
	/// [`super::procs::ProcsRequest::Vitals`] sent: sent again after a
	/// reconnect.
	run:      Mutex<Option<super::procs::ProcsRequest>>,
}

impl Sampled {
	/// Files a reply ([`super::procs::ProcsReply`] JSON).
	fn file(&self, id: u64, json: &str) {
		use super::procs::ProcsReply;
		match serde_json::from_str::<ProcsReply>(json) {
			Ok(ProcsReply::Sample(mut snapshot)) => {
				snapshot.seq = self.received.fetch_add(1, Ordering::Relaxed) + 1;
				*self.latest.lock() = Some(Arc::new(snapshot));
			},
			Ok(ProcsReply::Vitals(mut vitals)) => {
				vitals.seq = self.received.fetch_add(1, Ordering::Relaxed) + 1;
				*self.vitals.lock() = Some(vitals);
			},
			Ok(news) => self.news.lock().push_back(news),
			Err(error) => tracing::warn!(id, %error, "malformed process reply"),
		}
	}
}

/// What a [`ProfileSession`] shares with the reader.
#[derive(Debug, Default)]
struct Followed {
	/// Replies not taken yet.
	news: Mutex<VecDeque<super::profile::ProfileReply>>,
	/// Sent again after a reconnect: the `Record` until the host answered,
	/// then a `Watch` of its key.
	last: Mutex<Option<super::profile::ProfileRequest>>,
}

impl Followed {
	/// Files a reply ([`super::profile::ProfileReply`] JSON); the first
	/// turns a `Record` to replay into a `Watch`.
	fn file(&self, id: u64, json: &str) {
		use super::profile::{ProfileReply, ProfileRequest};
		match serde_json::from_str::<ProfileReply>(json) {
			Ok(reply) => {
				let mut last = self.last.lock();
				let recorded = match last.as_ref() {
					Some(ProfileRequest::Record { key, .. }) => Some(*key),
					_ => None,
				};
				if let Some(key) = recorded {
					*last = Some(ProfileRequest::Watch { key });
				}
				// The host followed nothing: nothing to replay.
				if matches!(reply, ProfileReply::Unknown | ProfileReply::Refused(_)) {
					*last = None;
				}
				drop(last);
				self.news.lock().push_back(reply);
			},
			Err(error) => tracing::warn!(id, %error, "malformed profile reply"),
		}
	}
}

/// What an [`OmpSession`] shares with the reader.
#[derive(Debug, Default)]
struct OmpInbox {
	/// Posts sent and not answered (nor cancelled), by ticket.
	posts:   Mutex<HashSet<u64>>,
	/// Answers not taken yet.
	answers: Mutex<VecDeque<(u64, Result<serde_json::Value, OmpFailure>)>>,
	/// The hosted Carly's last
	/// [`Request::Open`](stencil_carly::remote::Request::Open) sent: sent
	/// again on the next connection.
	open:    Mutex<Option<stencil_carly::remote::Open>>,
	/// The newest hosted Carly reply number seen.
	seen:    Mutex<Option<u64>>,
	/// Hosted Carly replies not taken yet.
	agent:   Mutex<VecDeque<stencil_carly::remote::Reply>>,
}

impl OmpInbox {
	/// Files a reply ([`super::omp::OmpReply`] JSON): an answer to a post
	/// still waiting.
	fn file(&self, id: u64, json: &str) {
		use super::omp::OmpReply;
		match serde_json::from_str::<OmpReply>(json) {
			Ok(OmpReply::Posted { ticket, result }) => {
				if self.posts.lock().remove(&ticket) {
					self.answers.lock().push_back((ticket, result));
				}
			},
			Ok(OmpReply::Agent(reply)) => {
				use stencil_carly::remote::Reply;
				let mut seen = self.seen.lock();
				match &reply {
					// A replay of what arrived already.
					Reply::Events { seq, .. } if seen.is_some_and(|seen| *seq <= seen) => return,
					Reply::Events { seq, .. } => *seen = Some(*seq),
					// A new agent numbers from the start.
					Reply::Opened { fresh: true, .. } => *seen = None,
					_ => {},
				}
				drop(seen);
				self.agent.lock().push_back(reply);
			},
			Err(error) => tracing::warn!(id, %error, "malformed omp reply"),
		}
	}

	/// Fails every post in flight as [`OmpFailure::Lost`]: the link they went
	/// out on dropped, and inference is not asked again.
	fn lose(&self) {
		let mut answers = self.answers.lock();
		answers.extend(
			self
				.posts
				.lock()
				.drain()
				.map(|ticket| (ticket, Err(OmpFailure::Lost))),
		);
	}

	/// The kept hosted Carly open to send on a new connection: it leaves her
	/// with a window that took her meanwhile (`take: false`) and asks for
	/// the replies after the last one seen.
	fn reopen(&self) -> Option<super::omp::OmpRequest> {
		let mut open = self.open.lock().clone()?;
		open.take = false;
		open.seen = *self.seen.lock();
		Some(super::omp::OmpRequest::Agent(stencil_carly::remote::Request::Open(open)))
	}
}

/// What a [`NotebookSession`] shares with the reader.
#[derive(Debug, Default)]
struct NotebookTrack {
	/// The block whose kernel the session runs.
	block:     u64,
	/// The newest kernel event number applied (`None`: none of this
	/// kernel's yet).
	seq:       Mutex<Option<u64>>,
	/// Kernel requests the daemon may not have forwarded yet (sent on a
	/// link that dropped, or while it was down), in order.
	pending:   Mutex<Vec<stencil_notebook::kernel::Request>>,
	/// A kernel runs (or starts) for the session.
	live:      AtomicBool,
	/// A kernel that ran was lost: its host's Tern restarted.
	lost:      AtomicBool,
	/// `Attach` requests sent and not answered yet (`Attached`, or a
	/// `Failed` refusing one).
	attaching: AtomicUsize,
	/// Raw kernel events not taken yet.
	events:    Mutex<VecDeque<stencil_notebook::kernel::Event>>,
	/// The other replies not taken yet.
	replies:   Mutex<VecDeque<super::notebook::NotebookReply>>,
}

impl NotebookTrack {
	/// A track for block `block`.
	fn new(block: u64) -> Self {
		Self { block, ..Self::default() }
	}

	/// Files a reply ([`super::notebook::NotebookReply`] JSON); `resend`
	/// sends the requests an adopted kernel never got.
	fn file(&self, id: u64, json: &str, resend: impl Fn(&stencil_notebook::kernel::Request)) {
		use super::notebook::NotebookReply;
		let reply = match serde_json::from_str::<NotebookReply>(json) {
			Ok(reply) => reply,
			Err(error) => {
				tracing::warn!(id, %error, "malformed notebook reply");
				return;
			},
		};
		match reply {
			NotebookReply::Event { seq, event } => {
				{
					let mut last = self.seq.lock();
					// A replay of what arrived already.
					if last.is_some_and(|last| seq <= last) {
						return;
					}
					*last = Some(seq);
				}
				if let Some(request) = request_of(&event) {
					// Requests go out in order: one answered means every
					// earlier one reached the kernel.
					self
						.pending
						.lock()
						.retain(|r| id_of(r).is_none_or(|id| id > request));
				}
				if matches!(event, stencil_notebook::kernel::Event::Died { .. }) {
					self.live.store(false, Ordering::Relaxed);
				}
				self.events.lock().push_back(event);
			},
			NotebookReply::Attached { running: Some(running) } => {
				self.answered_attach();
				self.live.store(true, Ordering::Relaxed);
				let mut pending = self.pending.lock();
				pending.retain(|r| id_of(r).is_none_or(|id| id > running.seen));
				for request in pending.iter() {
					resend(request);
				}
				drop(pending);
				self
					.replies
					.lock()
					.push_back(NotebookReply::Attached { running: Some(running) });
			},
			NotebookReply::Attached { running: None } => {
				self.answered_attach();
				self.pending.lock().clear();
				*self.seq.lock() = None;
				if self.live.swap(false, Ordering::Relaxed) {
					self.lost.store(true, Ordering::Relaxed);
				}
				self
					.replies
					.lock()
					.push_back(NotebookReply::Attached { running: None });
			},
			NotebookReply::Started(result) => {
				*self.seq.lock() = None;
				if let Ok(running) = &result {
					self.live.store(true, Ordering::Relaxed);
					self
						.pending
						.lock()
						.retain(|r| id_of(r).is_none_or(|id| id > running.seen));
				} else {
					self.live.store(false, Ordering::Relaxed);
					self.pending.lock().clear();
				}
				self
					.replies
					.lock()
					.push_back(NotebookReply::Started(result));
			},
			NotebookReply::Failed(why) => {
				// While an `Attach` waits, a refusal answers it.
				self.answered_attach();
				self.replies.lock().push_back(NotebookReply::Failed(why));
			},
			reply => self.replies.lock().push_back(reply),
		}
	}

	/// Counts an `Attach` answered.
	fn answered_attach(&self) {
		let _ = self
			.attaching
			.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
	}

	/// Sends session `id` on `shared` the `Attach` that picks this
	/// session's kernel up on a new connection after the last event applied.
	fn send_attach(&self, shared: &Shared, id: u64) {
		self.attaching.fetch_add(1, Ordering::Relaxed);
		let attach = super::notebook::NotebookRequest::Attach {
			block: self.block,
			nonce: client_nonce(),
			seq:   *self.seq.lock(),
		};
		send_notebook(shared, id, &attach);
	}
}

/// The id of kernel request `request` (an input reply has none).
const fn id_of(request: &stencil_notebook::kernel::Request) -> Option<u64> {
	use stencil_notebook::kernel::Request;
	match request {
		Request::Execute { id, .. }
		| Request::Complete { id, .. }
		| Request::Inspect { id, .. }
		| Request::Variables { id } => Some(*id),
		Request::InputReply { .. } => None,
	}
}

/// The request kernel event `event` answers or belongs to.
const fn request_of(event: &stencil_notebook::kernel::Event) -> Option<u64> {
	use stencil_notebook::kernel::Event;
	match event {
		Event::Started { request, .. }
		| Event::Output { request, .. }
		| Event::Clear { request, .. }
		| Event::Input { request, .. }
		| Event::SetInput { request, .. }
		| Event::Done { request, .. }
		| Event::Completions { request, .. }
		| Event::Inspection { request, .. }
		| Event::Variables { request, .. } => Some(*request),
		Event::Ready(_) | Event::Status(_) | Event::Update { .. } | Event::Died { .. } => None,
	}
}

/// Why a SQLite op submitted while the link is down fails at once.
const SQLITE_UNREACHABLE: &str = "The host is unreachable";

/// A window file going up to the host ([`SqliteSession::upload`]).
struct SqliteUpload {
	/// What's left to read (`None` once all went).
	reader: Option<Box<dyn std::io::Read + Send>>,
	/// Bytes sent.
	sent:   u64,
	/// Bytes the host staged.
	acked:  u64,
}

impl std::fmt::Debug for SqliteUpload {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("SqliteUpload")
			.field("reading", &self.reader.is_some())
			.field("sent", &self.sent)
			.field("acked", &self.acked)
			.finish()
	}
}

impl SqliteUpload {
	/// The host staged all of it.
	const fn staged(&self) -> bool {
		self.reader.is_none() && self.acked == self.sent
	}
}

/// A file an export streams back from the host ([`SqliteSession::download`]).
#[derive(Debug, Default)]
struct SqliteDownload {
	/// The bytes so far.
	bytes: Vec<u8>,
	/// The last arrived.
	done:  bool,
	/// Why it can't finish.
	error: Option<String>,
}

/// Why a transfer stopped when its connection dropped.
const SQLITE_TRANSFER_DROPPED: &str = "The connection to the host dropped during the transfer";

/// The uploads `op` reads ([`stencil_db::sqlite::import::Source::Staged`]).
fn staged_uploads(op: &stencil_db::sqlite::ops::Op) -> Vec<u64> {
	use stencil_db::sqlite::{import::Source, ops::Op};
	let staged = |source: &Source| match source {
		Source::Staged(upload) => Some(*upload),
		Source::File(_) | Source::Text(_) => None,
	};
	match op {
		Op::CsvPreview { source, .. }
		| Op::CsvDecide { source, .. }
		| Op::CsvImport { source, .. }
		| Op::SqlImport { source, .. } => staged(source).into_iter().collect(),
		Op::CsvSimilar { sources, .. } => sources.iter().filter_map(staged).collect(),
		_ => Vec::new(),
	}
}

/// What a [`SqliteSession`] shares with the reader.
#[derive(Debug, Default)]
struct SqliteTrack {
	/// The block whose database the session holds.
	block:     u64,
	/// An engine runs for it on the host (an open was sent and not lost):
	/// a new connection resumes it.
	open:      AtomicBool,
	/// The next op's ticket.
	next:      AtomicU64,
	/// The newest event number applied (0: none).
	seq:       Mutex<u64>,
	/// Ops not done yet by ticket, to go again when the host never got
	/// them or to fail when they are lost.
	held: Mutex<
		std::collections::BTreeMap<stencil_db::sqlite::ops::Ticket, stencil_db::sqlite::ops::Op>,
	>,
	/// The connection status the last op reported (for failed ops' replies).
	status:    Mutex<stencil_db::sqlite::ops::Status>,
	/// Events not drained yet, with their tickets.
	events:    Mutex<VecDeque<(stencil_db::sqlite::ops::Ticket, stencil_db::sqlite::ops::Event)>>,
	/// The mirror of the host's statement log.
	log:       stencil_db::sqlite::conn::Log,
	/// Why the host lost its engine (and its unwritten changes), not taken
	/// yet.
	lost:      Mutex<Option<String>>,
	/// The window watches the database file ([`SqliteSession::watch`]).
	watching:  AtomicBool,
	/// The watched file changed on the host, not taken yet.
	changed:   AtomicBool,
	/// The last upload or download id given out.
	transfers: AtomicU64,
	/// Uploads by id, until the session ends.
	uploads:   Mutex<HashMap<u64, SqliteUpload>>,
	/// Downloads by id, until taken.
	downloads: Mutex<HashMap<u64, SqliteDownload>>,
	/// Held ops not sent yet, in order: the first waits for its uploads.
	deferred:  Mutex<VecDeque<stencil_db::sqlite::ops::Ticket>>,
}

impl SqliteTrack {
	/// A track for block `block`.
	fn new(block: u64) -> Self {
		Self { block, next: AtomicU64::new(1), ..Self::default() }
	}

	/// The request that runs `op` under `ticket`: an [`Op::Open`]
	/// (re)starts the engine.
	///
	/// [`Op::Open`]: stencil_db::sqlite::ops::Op::Open
	fn request(
		&self,
		ticket: u64,
		op: &stencil_db::sqlite::ops::Op,
	) -> super::sqlite::SqliteRequest {
		use super::sqlite::{REMOTE_CELL_BYTES, REMOTE_PAGE_BYTES, SqliteRequest};
		if matches!(op, stencil_db::sqlite::ops::Op::Open { .. }) {
			SqliteRequest::Open {
				ticket,
				op: Box::new(op.clone()),
				caps: stencil_db::sqlite::ops::PageCaps {
					bytes:      Some(REMOTE_PAGE_BYTES),
					cell_bytes: Some(REMOTE_CELL_BYTES),
				},
				nonce: client_nonce(),
				block: self.block,
			}
		} else {
			SqliteRequest::Op { ticket, op: Box::new(op.clone()) }
		}
	}

	/// The `Resume` that adopts this session's parked engine on a new
	/// connection after the last event applied.
	fn resume(&self) -> super::sqlite::SqliteRequest {
		super::sqlite::SqliteRequest::Resume {
			nonce: client_nonce(),
			block: self.block,
			seen:  *self.seq.lock(),
		}
	}

	/// Answers every op held with its failed reply for `why`.
	fn fail_all(&self, why: &str) {
		let held = std::mem::take(&mut *self.held.lock());
		let status = self.status.lock().clone();
		let mut events = self.events.lock();
		for (ticket, op) in held {
			if matches!(op, stencil_db::sqlite::ops::Op::Open { .. }) {
				self.open.store(false, Ordering::Relaxed);
			}
			let reply = op.failed(why.to_owned(), status.clone());
			events.push_back((ticket, stencil_db::sqlite::ops::Event::Done(Box::new(reply))));
		}
		drop(events);
		self.deferred.lock().clear();
		self.uploads.lock().clear();
		self.fail_downloads(why);
	}

	/// Marks the downloads still coming failed for `why`.
	fn fail_downloads(&self, why: &str) {
		for download in self.downloads.lock().values_mut() {
			if !download.done && download.error.is_none() {
				download.error = Some(why.to_owned());
			}
		}
	}

	/// Whether `op` waits to be sent: an op before it waits, or an upload
	/// it reads isn't staged yet.
	fn defers(&self, op: &stencil_db::sqlite::ops::Op) -> bool {
		if !self.deferred.lock().is_empty() {
			return true;
		}
		let uploads = self.uploads.lock();
		staged_uploads(op)
			.iter()
			.any(|u| uploads.get(u).is_some_and(|up| !up.staged()))
	}

	/// Sends upload `upload`'s next chunks while less than
	/// [`super::sqlite::UPLOAD_IN_FLIGHT`] is unacknowledged; a file that
	/// can't be read fails the upload (and the ops waiting for it).
	fn pump(&self, upload: u64, send: &dyn Fn(&super::sqlite::SqliteRequest)) {
		use std::io::Read as _;

		use stencil_encoding::base64::{Engine as _, STANDARD};

		use super::sqlite::{SqliteRequest, TRANSFER_CHUNK, UPLOAD_IN_FLIGHT};
		let failed = {
			let mut uploads = self.uploads.lock();
			let Some(up) = uploads.get_mut(&upload) else {
				return;
			};
			let mut buf = Vec::new();
			let mut failed = None;
			while let Some(reader) = &mut up.reader
				&& up.sent - up.acked < UPLOAD_IN_FLIGHT
			{
				buf.resize(TRANSFER_CHUNK, 0);
				let mut n = 0;
				while n < buf.len() {
					match reader.read(&mut buf[n..]) {
						Ok(0) => break,
						Ok(k) => n += k,
						Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
						Err(e) => {
							failed = Some(e.to_string());
							break;
						},
					}
				}
				if failed.is_some() {
					break;
				}
				let done = n < TRANSFER_CHUNK;
				send(&SqliteRequest::Upload {
					upload,
					offset: up.sent,
					data: STANDARD.encode(&buf[..n]),
					done,
				});
				up.sent += u64::try_from(n).unwrap_or(u64::MAX);
				if done {
					up.reader = None;
				}
			}
			if failed.is_some() {
				uploads.remove(&upload);
			}
			failed
		};
		if let Some(why) = failed {
			tracing::warn!(upload, %why, "can't read a file to upload");
			self.release(send, &format!("Couldn't read the file: {why}"));
		}
	}

	/// Sends the deferred ops whose uploads are staged, in order; those
	/// naming an upload that's gone fail for `why`.
	fn release(&self, send: &dyn Fn(&super::sqlite::SqliteRequest), why: &str) {
		let mut held = self.held.lock();
		let mut deferred = self.deferred.lock();
		let uploads = self.uploads.lock();
		while let Some(&ticket) = deferred.front() {
			let Some(op) = held.get(&ticket) else {
				deferred.pop_front();
				continue;
			};
			let needs = staged_uploads(op);
			if needs
				.iter()
				.any(|u| uploads.get(u).is_some_and(|up| !up.staged()))
			{
				break;
			}
			deferred.pop_front();
			if needs.iter().all(|u| uploads.contains_key(u)) {
				send(&self.request(ticket, op));
			} else if let Some(op) = held.remove(&ticket) {
				let reply = op.failed(why.to_owned(), self.status.lock().clone());
				self
					.events
					.lock()
					.push_back((ticket, stencil_db::sqlite::ops::Event::Done(Box::new(reply))));
			}
		}
	}

	/// Files a reply ([`super::sqlite::SqliteReply`] JSON); `resend` sends
	/// the requests an adopted engine never got, in order.
	fn file(&self, id: u64, json: &str, resend: impl Fn(&super::sqlite::SqliteRequest)) {
		use stencil_db::sqlite::ops::{Event, Reply};

		use super::sqlite::SqliteReply;
		let reply = match serde_json::from_str::<SqliteReply>(json) {
			Ok(reply) => reply,
			Err(error) => {
				tracing::warn!(id, %error, "malformed sqlite reply");
				return;
			},
		};
		match reply {
			SqliteReply::Event { seq, ticket, event } => {
				{
					let mut last = self.seq.lock();
					// A replay of what arrived already.
					if seq <= *last {
						return;
					}
					*last = seq;
				}
				if let Event::Done(reply) = &event {
					self.held.lock().remove(&ticket);
					let status = match &**reply {
						Reply::Opened(Ok(opened)) => Some(&opened.status),
						Reply::Landed(landed) => Some(&landed.status),
						Reply::Paused(paused) => Some(&paused.status),
						_ => None,
					};
					if let Some(status) = status {
						status.clone_into(&mut self.status.lock());
					}
					if let Reply::Opened(opened) = &**reply {
						self.open.store(opened.is_ok(), Ordering::Relaxed);
					}
				}
				self.events.lock().push_back((ticket, event));
			},
			SqliteReply::Log(entries) => self.log.extend(entries),
			SqliteReply::Changed => self.changed.store(true, Ordering::Relaxed),
			SqliteReply::Resumed { ticket } => {
				// Transfers under way went with the old connection.
				self.uploads.lock().retain(|_, up| up.staged());
				self.fail_downloads(SQLITE_TRANSFER_DROPPED);
				{
					let held = self.held.lock();
					let deferred = self.deferred.lock();
					for (&t, op) in held.range(ticket.saturating_add(1)..) {
						if !deferred.contains(&t) {
							resend(&self.request(t, op));
						}
					}
				}
				self.release(&resend, SQLITE_TRANSFER_DROPPED);
			},
			SqliteReply::Uploaded { upload, offset } => {
				let staged = {
					let mut uploads = self.uploads.lock();
					let Some(up) = uploads.get_mut(&upload) else {
						return;
					};
					up.acked = up.acked.max(offset);
					up.staged()
				};
				if staged {
					self.release(&resend, SQLITE_TRANSFER_DROPPED);
				} else {
					self.pump(upload, &resend);
				}
			},
			SqliteReply::Chunk { transfer, offset, data, done } => {
				use stencil_encoding::base64::{Engine as _, STANDARD};
				let more = {
					let mut downloads = self.downloads.lock();
					let Some(download) = downloads.get_mut(&transfer) else {
						return;
					};
					if download.error.is_some() || download.done {
						return;
					}
					match STANDARD.decode(&data) {
						Ok(bytes) if u64::try_from(download.bytes.len()).ok() == Some(offset) => {
							download.bytes.extend_from_slice(&bytes);
							download.done = done;
						},
						Ok(_) => download.error = Some(String::from("The file arrived out of order")),
						Err(error) => download.error = Some(format!("The file arrived damaged: {error}")),
					}
					!download.done && download.error.is_none()
				};
				if more {
					resend(&super::sqlite::SqliteRequest::Credit { transfer, chunks: 1 });
				}
			},
			SqliteReply::Lost(why) => {
				self.fail_all(&why);
				self.open.store(false, Ordering::Relaxed);
				*self.seq.lock() = 0;
				*self.lost.lock() = Some(why);
			},
			SqliteReply::Failed(why) => self.fail_all(&why),
		}
	}
}

/// Why a git session's operation or find ended without an answer.
const GIT_LOST: &str = "lost the connection to the host";

/// What a git find ([`GitLink`]'s `find`) calls with the root or why not.
type GitFound = Box<dyn FnOnce(Result<std::path::PathBuf, String>) + Send>;

/// The git id avatar asks go under (the daemon answers each there).
const GIT_AVATARS_ID: u64 = 0;

/// A line's avatar asks ([`GitLink`]'s `avatar`).
#[derive(Debug, Default)]
struct AvatarAsks {
	/// Every `(email, github)` asked for (asked again after a reconnect
	/// until its email's picture arrived).
	asked:    HashSet<(String, Option<(String, String)>)>,
	/// Emails whose picture arrived.
	answered: HashSet<String>,
	/// Pictures not taken yet, by email as asked.
	arrived:  Vec<(String, stencil_git::avatars::Avatar)>,
	/// A daemon too old to fetch them was noted in the log.
	noted:    bool,
}

/// The "too old" text for host `host`, updating which lets the user `to`.
fn git_too_old(host: &str, to: &str) -> String {
	let old = crate::view::hosts::too_old(host, to);
	format!("{}. {}", old.title, old.detail)
}

/// What a [`GitSession`] shares with the reader.
#[derive(Debug)]
struct GitTrack {
	/// Events not taken yet, with their tickets.
	events: Mutex<VecDeque<(u64, stencil_git::worker::Event)>>,
	/// The worktree root on the host.
	root:   String,
	/// The host's name, for "too old" answers.
	host:   Arc<str>,
	/// Its call settings (the last `Job::Configure` since the open).
	config: Mutex<stencil_git::GitConfig>,
	/// Commits its snapshots read (the last `Job::Snapshot`'s limit): a
	/// reopened engine starts there, so history paged in stays.
	limit:  Mutex<usize>,
	/// The ticket of its `Job::Open` once submitted (re-sent after a
	/// reconnect).
	opened: Mutex<Option<u64>>,
	/// Mutations in flight by ticket.
	ops:    Mutex<HashMap<u64, stencil_git::ops::Op>>,
	/// Reads in flight by ticket (answered once their last event came),
	/// asked again after a reconnect but snapshots and refreshes (the
	/// reopen reads a snapshot).
	reads:  Mutex<std::collections::BTreeMap<u64, stencil_git::worker::Job>>,
}

impl GitTrack {
	/// The request that (re)starts its engine, once opened.
	fn open(&self) -> Option<super::git::GitRequest> {
		let ticket = (*self.opened.lock())?;
		Some(super::git::GitRequest::Open {
			root: self.root.clone(),
			config: self.config.lock().clone(),
			ticket,
			limit: *self.limit.lock(),
		})
	}

	/// Answers staging units job `ticket` with why the daemon reads none.
	fn stage_units_too_old(&self, ticket: u64) {
		let why = git_too_old(&self.host, "use AI staging there");
		let event = stencil_git::worker::Event::StageUnits(Err(why));
		self.events.lock().push_back((ticket, event));
	}

	/// Answers review source read `ticket` with why the daemon reads none
	/// (it would drop the job unanswered).
	fn review_too_old(&self, ticket: u64) {
		let error = git_too_old(&self.host, "review branches and commits there");
		let what = std::borrow::Cow::Borrowed("review");
		let event = stencil_git::worker::Event::Failed { what, error };
		self.events.lock().push_back((ticket, event));
	}

	/// Answers diff preview `ticket`: the daemon reads none (it would drop
	/// the job unanswered), so the asker shows what it knows, with no error.
	fn peek_unsupported(&self, ticket: u64) {
		let event = stencil_git::worker::Event::Peek(stencil_git::worker::Peeked::Unsupported);
		self.events.lock().push_back((ticket, event));
	}

	/// Answers stored file read `ticket` of `spec` with why the daemon reads
	/// none.
	fn blob_too_old(&self, ticket: u64, spec: String) {
		let why = git_too_old(&self.host, "show stored files there");
		let blob = stencil_git::asset::Blob::Failed(why);
		self
			.events
			.lock()
			.push_back((ticket, stencil_git::worker::Event::Blob { spec, blob }));
	}

	/// Fails every mutation in flight (their answers are lost).
	fn end_ops(&self) {
		let ops: Vec<_> = self.ops.lock().drain().collect();
		let mut events = self.events.lock();
		for (ticket, op) in ops {
			let result = Err(GIT_LOST.to_owned());
			events.push_back((ticket, stencil_git::worker::Event::Done { op, result }));
		}
	}

	/// Notes read `job` in flight under `ticket`; a newer diff, detail or
	/// file read replaces the older one (the engine drops it unanswered),
	/// and a newer refresh the older ones (the engine answers only the
	/// newest of those queued together, and the newest reads what an
	/// older one would).
	fn read(&self, ticket: u64, job: &stencil_git::worker::Job) {
		use stencil_git::worker::Job;
		let mut reads = self.reads.lock();
		match job {
			Job::Diff(_) | Job::Detail { .. } | Job::File(_) | Job::Refresh => {
				let kind = std::mem::discriminant(job);
				reads.retain(|_, queued| std::mem::discriminant(queued) != kind);
			},
			Job::Snapshot { limit } => *self.limit.lock() = (*limit).max(1),
			_ => {},
		}
		reads.insert(ticket, job.clone());
	}

	/// The reads to ask again of its reopened engine, oldest first: the
	/// reopen reads a whole snapshot at the history limit, which answers
	/// every snapshot and refresh in flight, so those are retired.
	fn replay(&self) -> Vec<(u64, stencil_git::worker::Job)> {
		use stencil_git::worker::Job;
		let mut reads = self.reads.lock();
		reads.retain(|_, job| !matches!(job, Job::Snapshot { .. } | Job::Refresh));
		reads
			.iter()
			.map(|(&ticket, job)| (ticket, job.clone()))
			.collect()
	}
}

/// A window's git sessions with one daemon, across its connections: a
/// [`GitLink::reattach`] moves it to the next one ([`Shared::git`]).
pub(super) struct GitLine {
	/// The current connection (none: the link is down for good).
	conn:    Mutex<Weak<Shared>>,
	/// Git sessions by id.
	tracks:  Mutex<HashMap<u64, Arc<GitTrack>>>,
	/// Git finds in flight by git id: the request (asked again after a
	/// reconnect) and who waits for it.
	finds:   Mutex<HashMap<u64, (super::git::GitRequest, GitFound)>>,
	/// Clones and inits in flight by git id (never asked again: one may
	/// have run).
	creates: Mutex<HashMap<u64, GitFound>>,
	/// Avatars asked for and arrived.
	avatars: Mutex<AvatarAsks>,
	/// The link is down: git requests wait for [`GitLine::reopen`] (held
	/// while sending, so none overtakes a reopen).
	down:    Mutex<bool>,
	/// How many times the link dropped: git requests carry it, so a link
	/// that queues across an outage drops the ones from before
	/// ([`Transport::send_git`]).
	epoch:   AtomicU64,
	/// The next git id (sessions, finds and creates).
	next:    AtomicU64,
}

impl std::fmt::Debug for GitLine {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GitLine")
			.field("tracks", &self.tracks.lock().len())
			.field("down", &*self.down.lock())
			.finish_non_exhaustive()
	}
}

impl GitLine {
	/// A line with no session, on no connection yet.
	fn new() -> Self {
		Self {
			conn:    Mutex::new(Weak::new()),
			tracks:  Mutex::new(HashMap::new()),
			finds:   Mutex::new(HashMap::new()),
			creates: Mutex::new(HashMap::new()),
			avatars: Mutex::new(AvatarAsks::default()),
			down:    Mutex::new(false),
			epoch:   AtomicU64::new(0),
			next:    AtomicU64::new(1),
		}
	}

	/// The next git id.
	fn id(&self) -> u64 {
		self.next.fetch_add(1, Ordering::Relaxed)
	}

	/// Whether the current connection's daemon creates repositories,
	/// fetches avatars and reads AI staging units.
	fn runs_host(&self) -> bool {
		self
			.conn
			.lock()
			.upgrade()
			.is_some_and(|s| s.runs_git_host())
	}

	/// Whether the current connection's daemon reads stored files.
	fn runs_blob(&self) -> bool {
		self
			.conn
			.lock()
			.upgrade()
			.is_some_and(|s| s.runs_git_blob())
	}

	/// Whether the current connection's daemon reads diff previews.
	fn runs_peek(&self) -> bool {
		self
			.conn
			.lock()
			.upgrade()
			.is_some_and(|s| s.runs_git_peek())
	}

	/// Whether the current connection's daemon reads review sources.
	fn runs_review(&self) -> bool {
		self
			.conn
			.lock()
			.upgrade()
			.is_some_and(|s| s.runs_git_review())
	}

	/// Sends git session `id` `request` on the current connection in the
	/// current epoch (callers hold `down`, so none is sent across
	/// [`Self::end`]).
	fn send(&self, id: u64, request: &super::git::GitRequest) {
		let Some(shared) = self.conn.lock().upgrade() else {
			return;
		};
		match serde_json::to_string(request) {
			Ok(json) => {
				let epoch = self.epoch.load(Ordering::Relaxed);
				let request = Request::Git { id, json };
				crate::record::request(shared.recording, &request);
				shared.transport.send_git(&request, epoch);
			},
			Err(error) => tracing::warn!(id, %error, "cannot encode a git request"),
		}
	}

	/// Files git session `id`'s reply ([`super::git::GitReply`] JSON).
	fn reply(&self, id: u64, json: &str) {
		use super::git::GitReply;
		match serde_json::from_str::<GitReply>(json) {
			Ok(GitReply::Found(found)) => {
				let done = self.finds.lock().remove(&id);
				if let Some((_, done)) = done {
					done(found.map(std::path::PathBuf::from));
				}
			},
			Ok(GitReply::Event { ticket, event }) => {
				use stencil_git::worker::Event;
				let track = self.tracks.lock().get(&id).cloned();
				if let Some(track) = track {
					match event {
						Event::Done { .. } => drop(track.ops.lock().remove(&ticket)),
						// More of the diff follows.
						Event::DiffStream(_) => {},
						_ => drop(track.reads.lock().remove(&ticket)),
					}
					track.events.lock().push_back((ticket, event));
				}
			},
			Ok(GitReply::Created(created)) => {
				let done = self.creates.lock().remove(&id);
				if let Some(done) = done {
					done(created.map(std::path::PathBuf::from));
				}
			},
			Ok(GitReply::Avatar { email, avatar }) => {
				let whole = u64::from(avatar.width) * u64::from(avatar.height);
				if whole != avatar.pixels.len() as u64 {
					tracing::warn!(id, "an avatar of the wrong size");
					return;
				}
				let mut avatars = self.avatars.lock();
				avatars.answered.insert(email.clone());
				avatars.arrived.push((email, avatar));
			},
			Err(error) => tracing::warn!(id, %error, "malformed git reply"),
		}
	}

	/// The connection dropped: git requests wait for the reopen, those
	/// still queued on the link are dropped (a new epoch), and every
	/// operation in flight gets a failed `Event::Done` (whether it ran is
	/// unknown; it never runs on the next connection), as does every create.
	/// Finds and reads are asked again after the reconnect.
	fn end(&self) {
		{
			let mut down = self.down.lock();
			*down = true;
			self.epoch.fetch_add(1, Ordering::Relaxed);
		}
		let tracks: Vec<_> = self.tracks.lock().values().cloned().collect();
		for track in tracks {
			track.end_ops();
		}
		let creates: Vec<_> = self.creates.lock().drain().collect();
		for (_, done) in creates {
			done(Err(GIT_LOST.to_owned()));
		}
	}

	/// The connection is gone for good: finds fail, operations too.
	fn lose(&self) {
		self.end();
		let finds: Vec<_> = self.finds.lock().drain().collect();
		for (_, (_, done)) in finds {
			done(Err(GIT_LOST.to_owned()));
		}
	}

	/// Whether a git request sent in `epoch` may still go out: the link has
	/// not dropped since.
	#[cfg(not(target_arch = "wasm32"))]
	fn current(&self, epoch: u64) -> bool {
		self.epoch.load(Ordering::Relaxed) == epoch
	}

	/// Opens every git session again on `shared`, the current connection
	/// (it reaches a daemon connection without their engines): each
	/// re-sends its open at its history limit, then the reads still
	/// unanswered but snapshots and refreshes (the open's snapshot answers
	/// them); finds in flight and avatars not received yet are asked again
	/// (staging units and stored file reads are answered "too old", diff
	/// previews unsupported, by a daemon of an older build now). Git requests
	/// queued on the link before it dropped are dropped there (an older
	/// epoch) and none is queued while it
	/// is down, so none reaches an engine before its open. A daemon that runs
	/// no git (an older build now) gets nothing: the session drops its link.
	fn reopen(&self, shared: &Shared) {
		let mut down = self.down.lock();
		if !shared.runs_git() {
			return;
		}
		let tracks: Vec<_> = self
			.tracks
			.lock()
			.iter()
			.map(|(&id, track)| (id, Arc::clone(track)))
			.collect();
		let host = shared.runs_git_host();
		let blob = shared.runs_git_blob();
		let peek = shared.runs_git_peek();
		let review = shared.runs_git_review();
		for (id, track) in tracks {
			let Some(open) = track.open() else {
				continue;
			};
			self.send(id, &open);
			for (ticket, job) in track.replay() {
				// A daemon of an older build now: it reads no staging units.
				if !host && matches!(job, stencil_git::worker::Job::StageUnits { .. }) {
					track.reads.lock().remove(&ticket);
					track.stage_units_too_old(ticket);
					continue;
				}
				// Nor stored files.
				if !blob && let stencil_git::worker::Job::Blob { spec } = job {
					track.reads.lock().remove(&ticket);
					track.blob_too_old(ticket, spec);
					continue;
				}
				// Nor diff previews.
				if !peek && matches!(job, stencil_git::worker::Job::Peek(_)) {
					track.reads.lock().remove(&ticket);
					track.peek_unsupported(ticket);
					continue;
				}
				// Nor review sources.
				if !review && matches!(job, stencil_git::worker::Job::Review(_)) {
					track.reads.lock().remove(&ticket);
					track.review_too_old(ticket);
					continue;
				}
				self.send(id, &super::git::GitRequest::Job { ticket, job });
			}
		}
		if host {
			let avatars = self.avatars.lock();
			for (email, github) in &avatars.asked {
				if !avatars.answered.contains(email) {
					let ask =
						super::git::GitRequest::Avatar { email: email.clone(), github: github.clone() };
					self.send(GIT_AVATARS_ID, &ask);
				}
			}
		}
		let finds: Vec<_> = self
			.finds
			.lock()
			.iter()
			.map(|(&id, (request, _))| (id, request.clone()))
			.collect();
		for (id, request) in finds {
			self.send(id, &request);
		}
		*down = false;
	}
}

/// A headless client's callback or the window's source-tagged wake routes.
enum WakeRoute {
	/// Signals a consumer that drains every queue.
	Plain(stencil_thread::Wake),
	/// Marks each queue's consumer before signaling the window.
	Routed(Woken),
}

/// Parsed pane bytes accumulated before sending a [`Request::PaneCredit`]
/// batch back to the daemon (256 KiB gives ~16 round trips per 4 MiB credit
/// window without per-frame chatter).
const CREDIT_RETURN_STEP: u64 = 256 << 10;

/// State shared by the client, its reader and every link.
pub(super) struct Shared {
	/// Where requests go.
	transport:     Box<dyn Transport>,
	/// Output queues by pane.
	inboxes:       Mutex<HashMap<u64, Inbox>>,
	/// Screens waiting for a terminal.
	pending:       Mutex<HashMap<u64, Pending>>,
	/// Split checkpoints awaiting the snapshot that seals them.
	checkpoint:    Mutex<HashMap<u64, (usize, Vec<Bytes>)>>,
	/// Exit statuses by pane.
	exits:         Mutex<HashMap<u64, i32>>,
	/// Updates for the session.
	updates:       Mutex<Vec<Update>>,
	/// Last size each pane asked for: cols, rows, pixel width and height.
	sizes:         Mutex<HashMap<u64, (u16, u16, u16, u16)>>,
	/// The headless callback or the window's source-tagged wake routes.
	wakes:         Mutex<Option<WakeRoute>>,
	/// The window has focus (its sizes apply).
	focused:       AtomicBool,
	/// Listings in flight by id.
	listings:      Mutex<HashMap<u64, Arc<Mutex<Listed>>>>,
	/// The next listing id.
	next_listing:  AtomicU64,
	/// Where the answers to questions in flight go, by request id.
	answers:       Mutex<HashMap<u64, Sender<Reply>>>,
	/// The next request id.
	next_query:    AtomicU64,
	/// The events subscribed to and where they go.
	feed:          Mutex<Option<(Events, Sender<Event>)>>,
	/// Where the panes' attention summaries go while they are followed
	/// ([`Client::attend`]).
	attention:     Mutex<Option<Sender<Summary>>>,
	/// Panes that stay after their program exits.
	kept:          Mutex<HashSet<u64>>,
	/// Panes whose program waits for a password.
	passwords:     Mutex<HashSet<u64>>,
	/// What the daemon's prompt engine sent for each pane since the
	/// session last took it ([`Client::take_prompt`]) or its screen came.
	prompts:       Mutex<HashMap<u64, PromptNews>>,
	/// The preview the window shows ([`Client::prompt_preview`]): panes it
	/// starts meanwhile take it ([`Client::spawn`]).
	preview:       Mutex<Option<PromptConfig>>,
	/// The prompt config the window last gave ([`Client::prompt_config`]):
	/// panes it starts take it ([`Client::spawn`]).
	prompt:        Mutex<PromptConfig>,
	/// The connection's id at the daemon, from the last welcome.
	conn:          AtomicU64,
	/// The daemon's process, as the local socket's peer said at the
	/// handshake (unset over a network link), for
	/// [`Client::moves_to_agent`].
	#[cfg(target_os = "macos")]
	daemon_pid:    std::sync::OnceLock<u32>,
	/// Files tree sessions by id.
	trees:         Mutex<HashMap<u64, Arc<Tree>>>,
	/// The next Files tree session id.
	next_tree:     AtomicU64,
	/// The window's git sessions with this daemon (a line a
	/// [`GitLink::reattach`] moved here from an earlier connection).
	git:           Mutex<Arc<GitLine>>,
	/// Screen sharing sessions by id.
	screens:       Mutex<HashMap<u64, Arc<Shown>>>,
	/// The next screen sharing session id.
	next_screen:   AtomicU64,
	/// Process sessions by id.
	procs:         Mutex<HashMap<u64, Arc<Sampled>>>,
	/// The next process session id.
	next_procs:    AtomicU64,
	/// Profile sessions by id.
	profiles:      Mutex<HashMap<u64, Arc<Followed>>>,
	/// The next profile session id.
	next_profile:  AtomicU64,
	/// omp sessions by id.
	omps:          Mutex<HashMap<u64, Arc<OmpInbox>>>,
	/// The next omp session id.
	next_omp:      AtomicU64,
	/// Notebook sessions by id.
	notebooks:     Mutex<HashMap<u64, Arc<NotebookTrack>>>,
	/// The next notebook session id.
	next_notebook: AtomicU64,
	/// SQLite sessions by id.
	sqlites:       Mutex<HashMap<u64, Arc<SqliteTrack>>>,
	/// The next SQLite session id.
	next_sqlite:   AtomicU64,
	/// The link is down: SQLite ops fail at once until
	/// [`Shared::reopen_sqlites`].
	sqlite_down:   AtomicBool,
	/// The daemon's protocol level as its last welcome said.
	level:         AtomicU32,
	/// This phone's app left the front ([`Client::presence`]): said again
	/// to each connection a reconnected link reaches, which would take it
	/// for active.
	#[cfg(not(target_arch = "wasm32"))]
	away:          AtomicBool,
	/// The daemon's machine as its last welcome said: the most a tab's
	/// resource ceilings can be there.
	room:          Mutex<Option<Room>>,
	/// Where file hub replies and link news go (`crate::files::client`).
	files:         Mutex<Option<crate::files::client::LinkSink>>,
	/// Where canvas hub replies and link news go (`crate::canvas::client`).
	canvases:      Mutex<Option<crate::canvas::client::LinkSink>>,
	/// The link said [`LinkState::Stalled`] last: its next
	/// [`LinkState::Connected`] is the same connection answering again, not
	/// one the file link must resume on.
	stalled:       AtomicBool,
	/// What panes' programs were typed while the session holds input
	/// ([`Client::hold_input`]): kept here, counted, until the link is back.
	held:          Mutex<Held>,
	/// What the window last told the daemon's screens ([`Client::surfaces`]):
	/// the screens this connection hands out follow it.
	surfaces:      Mutex<stencil_term::SurfaceEnv>,
	/// What the remote host's Tern service said it is at the link's last
	/// login ([`Client::service`]); unset over a local socket.
	service:       Mutex<Option<crate::daemon::remote::Service>>,
	/// Which pane screens and scrollback pages to pull next
	/// ([`wire::PULL_LEVEL`]).
	pull:          Mutex<pull::Pull>,
	/// The daemon said [`Reply::Quit`], or a local connection to it ended
	/// ([`Client::quit_requested`]).
	quit:          AtomicBool,
	/// Its number in a `tern record` recording ([`crate::record`]), kept
	/// across reconnects.
	recording:     u64,
}

impl std::fmt::Debug for Shared {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Shared").finish_non_exhaustive()
	}
}

impl Shared {
	/// State for a connection whose requests go through `transport`.
	pub(super) fn new(transport: impl Transport + 'static) -> Self {
		Self {
			recording: crate::record::client_number(),
			transport: Box::new(transport),
			inboxes: Mutex::new(HashMap::new()),
			pending: Mutex::new(HashMap::new()),
			checkpoint: Mutex::new(HashMap::new()),
			exits: Mutex::new(HashMap::new()),
			updates: Mutex::new(Vec::new()),
			sizes: Mutex::new(HashMap::new()),
			wakes: Mutex::new(None),
			focused: AtomicBool::new(true),
			listings: Mutex::new(HashMap::new()),
			next_listing: AtomicU64::new(1),
			answers: Mutex::new(HashMap::new()),
			next_query: AtomicU64::new(1),
			feed: Mutex::new(None),
			attention: Mutex::new(None),
			kept: Mutex::new(HashSet::new()),
			passwords: Mutex::new(HashSet::new()),
			prompts: Mutex::new(HashMap::new()),
			prompt: Mutex::new(PromptConfig::default()),
			preview: Mutex::new(None),
			conn: AtomicU64::new(0),
			#[cfg(target_os = "macos")]
			daemon_pid: std::sync::OnceLock::new(),
			trees: Mutex::new(HashMap::new()),
			next_tree: AtomicU64::new(1),
			git: Mutex::new(Arc::new(GitLine::new())),
			screens: Mutex::new(HashMap::new()),
			next_screen: AtomicU64::new(1),
			procs: Mutex::new(HashMap::new()),
			next_procs: AtomicU64::new(1),
			profiles: Mutex::new(HashMap::new()),
			next_profile: AtomicU64::new(1),
			omps: Mutex::new(HashMap::new()),
			next_omp: AtomicU64::new(1),
			notebooks: Mutex::new(HashMap::new()),
			next_notebook: AtomicU64::new(1),
			sqlites: Mutex::new(HashMap::new()),
			next_sqlite: AtomicU64::new(1),
			sqlite_down: AtomicBool::new(false),
			level: AtomicU32::new(0),
			#[cfg(not(target_arch = "wasm32"))]
			away: AtomicBool::new(false),
			room: Mutex::new(None),
			files: Mutex::new(None),
			canvases: Mutex::new(None),
			stalled: AtomicBool::new(false),
			held: Mutex::new(Held::default()),
			surfaces: Mutex::new(stencil_term::SurfaceEnv::default()),
			service: Mutex::new(None),
			pull: Mutex::new(pull::Pull::default()),
			quit: AtomicBool::new(false),
		}
	}

	/// Notes what the remote host's service said it is at a login (each
	/// reconnect may reach another build).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn serviced(&self, service: crate::daemon::remote::Service) {
		*self.service.lock() = Some(service);
		self.mark(Source::All);
	}

	/// Notes the connection id, the daemon's protocol level and its
	/// machine's room a welcome gave (a reconnected link gets a new id, and
	/// may reach another build).
	pub(super) fn welcomed(&self, conn: u64, version: u32, room: Option<Room>) {
		self.conn.store(conn, Ordering::Relaxed);
		self.level.store(version, Ordering::Relaxed);
		*self.room.lock() = room;
		self.schedule(|pull, out| pull.welcomed(version, out));
		self.mark(Source::All);
	}

	/// Sends a request.
	fn send(&self, request: &Request) {
		crate::record::request(self.recording, request);
		self.transport.send(request);
	}

	/// Creates a pane [`Inbox`] that returns [`Request::PaneCredit`] batches
	/// once output bytes are actually parsed into the mirror's screen.
	fn pane_inbox(self: &Arc<Self>, pane: u64) -> Inbox {
		if self.level.load(Ordering::Relaxed) < wire::CREDIT_LEVEL {
			return Inbox::new();
		}
		let shared = Arc::downgrade(self);
		let generation = self.pull.lock().generation();
		let pending = AtomicU64::new(0);
		Inbox::with_on_consumed(move |bytes, drained| {
			let total = pending.fetch_add(bytes, Ordering::Relaxed) + bytes;
			if (drained || total >= CREDIT_RETURN_STEP)
				&& total != 0
				&& let Some(shared) = shared.upgrade()
			{
				let bytes = pending.swap(0, Ordering::Relaxed);
				if bytes > 0 && shared.pull.lock().generation() == generation {
					let request = Request::PaneCredit { pane, bytes };
					shared.transport.send_pull(&request, generation);
				}
			}
		})
	}

	/// Runs `step` on the sync scheduler, then sends what it asked for (the
	/// scheduler is not held meanwhile).
	fn schedule(&self, step: impl FnOnce(&mut pull::Pull, &mut Vec<Request>)) {
		let mut out = Vec::new();
		let generation = {
			let mut pull = self.pull.lock();
			step(&mut pull, &mut out);
			pull.generation()
		};
		for request in &out {
			crate::record::request(self.recording, request);
			self.transport.send_pull(request, generation);
		}
	}

	/// Whether a sync request made for connection `generation` may still go
	/// out: the link has not dropped since.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn pull_current(&self, generation: u64) -> bool {
		self.pull.lock().generation() == generation
	}

	/// Marks queued news without signaling the window.
	fn mark(&self, source: Source) {
		if let Some(WakeRoute::Routed(woken)) = self.wakes.lock().as_ref() {
			woken.mark(source);
		}
	}

	/// Signals queued news whose consumers were already marked.
	pub(super) fn wake(&self) {
		match self.wakes.lock().as_ref() {
			Some(WakeRoute::Plain(wake)) => wake.wake(),
			Some(WakeRoute::Routed(woken)) => woken.wake(),
			None => {},
		}
	}

	/// Queues an update for the session (the file link hears when the
	/// connection is back or gone for good).
	pub(super) fn push(&self, update: Update) {
		let (source, extra) = match &update {
			Update::History { .. }
			| Update::Layout { .. }
			| Update::LayoutSwapped { .. }
			| Update::Failed { .. }
			| Update::Resync { .. }
			| Update::BrowserCall { .. }
			| Update::ControlCall { .. }
			| Update::Relaunch
			| Update::RestartFailed(_)
			| Update::Quit
			| Update::Show(_)
			| Update::Plugins { .. }
			| Update::HostSettings { .. }
			| Update::SharedHosts(_)
			| Update::LensView { .. }
			| Update::Effects(_)
			| Update::Widgets(_)
			| Update::Prompt { .. }
			| Update::Tmux { .. } => (Source::Session, None),
			Update::OpenCall { .. } => (Source::Session, Some(Source::Open)),
			_ => (Source::All, None),
		};
		match update {
			Update::Link(LinkState::Stalled) => self.stalled.store(true, Ordering::Relaxed),
			Update::Link(LinkState::Reconnecting { .. }) => {
				self.stalled.store(false, Ordering::Relaxed);
			},
			Update::Link(LinkState::Connected) if !self.stalled.swap(false, Ordering::Relaxed) => {
				self.file(crate::files::client::Inbound::Up);
				self.canvas(crate::canvas::client::Inbound::Up);
			},
			Update::Lost => {
				self.file(crate::files::client::Inbound::Lost);
				self.canvas(crate::canvas::client::Inbound::Lost);
			},
			_ => {},
		}
		self.updates.lock().push(update);
		self.mark(source);
		if let Some(source) = extra {
			self.mark(source);
		}
	}

	/// Hands `inbound` to the file link, if one listens.
	fn file(&self, inbound: crate::files::client::Inbound) {
		let sink = self.files.lock().clone();
		if let Some(sink) = sink {
			sink(inbound);
		}
	}

	/// Hands `inbound` to the canvas link, if one listens.
	fn canvas(&self, inbound: crate::canvas::client::Inbound) {
		let sink = self.canvases.lock().clone();
		if let Some(sink) = sink {
			sink(inbound);
		}
	}

	/// Files a snapshot (from the handshake, a pane another window started,
	/// or a reconnect re-sending a pane the window already shows, which
	/// becomes an [`Update::Resync`]).
	fn snapshot(
		self: &Arc<Self>,
		pane: u64,
		(cols, rows): (u16, u16),
		exited: Option<i32>,
		keep_open: bool,
		screen: Bytes,
	) {
		let inbox = self.pane_inbox(pane);
		let known = self.inboxes.lock().insert(pane, inbox.clone()).is_some();
		// The screen carries what the engine sent before it.
		self.prompts.lock().remove(&pane);
		if let Some(status) = exited {
			self.exits.lock().insert(pane, status);
		}
		mark(&self.kept, pane, keep_open);
		self.pull.lock().snapshot(pane);
		let waiting = self
			.pending
			.lock()
			.insert(pane, Pending { screen, size: (cols, rows), inbox })
			.is_some();
		if known && !waiting {
			self.push(Update::Resync { pane });
		}
	}

	/// Applies one message from the daemon.
	pub(super) fn apply(self: &Arc<Self>, reply: Reply) {
		crate::record::reply(self.recording, &reply);
		let _span = tracing::trace_span!(
			"daemon_reply",
			kind = ?std::mem::discriminant(&reply)
		)
		.entered();
		let source = match &reply {
			Reply::Output { .. }
			| Reply::PaneReceipt { .. }
			| Reply::CheckpointPart { .. }
			| Reply::Blob { .. }
			| Reply::Image { .. }
			| Reply::Snapshot { .. }
			| Reply::History { .. }
			| Reply::Exited { .. }
			| Reply::Layout { .. }
			| Reply::LayoutSwapped { .. }
			| Reply::Failed { .. }
			| Reply::KeepOpen { .. }
			| Reply::PasswordInput { .. }
			| Reply::Tmux { .. }
			| Reply::PromptValues { .. }
			| Reply::PromptConfig { .. }
			| Reply::Plugins { id: 0, .. }
			| Reply::BrowserCall { .. }
			| Reply::ControlCall { .. }
			| Reply::Relaunch
			| Reply::RestartFailed { .. }
			| Reply::Quit
			| Reply::Show(_)
			| Reply::LensView { .. }
			| Reply::Effects { .. }
			| Reply::Widgets { .. }
			| Reply::OpenCall { .. }
			| Reply::Panes { .. }
			| Reply::Synced { .. } => Source::Session,
			Reply::Dir { .. } => Source::Browse,
			Reply::Fs { .. } => Source::FileTree,
			Reply::Git { .. } => Source::Git,
			Reply::Procs { .. } => Source::Procs,
			Reply::Profile { .. } => Source::Profiles,
			Reply::Omp { .. } => Source::Carly,
			Reply::Notebook { .. } => Source::Notebooks,
			Reply::Sqlite { .. } => Source::Sqlite,
			Reply::Screen { .. } => Source::Screen,
			Reply::File(_) => Source::Files,
			Reply::Canvas(_) => Source::Canvases,
			Reply::Open { .. } => Source::Open,
			_ => Source::All,
		};
		match reply {
			Reply::Output { pane, bytes, seq } => {
				// A daemon before the pull level counts nothing.
				if seq != 0 {
					self.pull.lock().output(pane, seq);
				}
				let inbox = self.inboxes.lock().get(&pane).cloned();
				if let Some(inbox) = inbox {
					inbox.push_bytes(bytes);
					// Its terminal's job wakes the window once it parsed it.
					if inbox.parses_in_background() {
						return;
					}
				}
			},
			Reply::PaneReceipt { pane, bytes } => {
				let inbox = self.inboxes.lock().get(&pane).cloned();
				if let Some(inbox) = inbox {
					inbox.push_credit(bytes);
				} else {
					// The pane closed before its receipt arrived.
					self.schedule(|_, out| out.push(Request::PaneCredit { pane, bytes }));
				}
			},
			Reply::Blob { pane, id, mime, bytes } => {
				let inbox = self.inboxes.lock().get(&pane).cloned();
				if let Some(inbox) = inbox {
					inbox.push_blob(RelayedBlob { id, mime, bytes: Arc::from(&*bytes) });
				}
			},
			Reply::Image { pane, serial, command, width, height, opaque, pixels } => {
				let inbox = self.inboxes.lock().get(&pane).cloned();
				if let Some(inbox) = inbox {
					inbox.push_image(RelayedImage {
						serial,
						command: Vec::from(command),
						width,
						height,
						opaque,
						// The frame's pixels: at most one copy, out of the frame
						// the reply was decoded from.
						pixels: Arc::new(Vec::from(pixels)),
					});
				}
			},
			Reply::CheckpointPart { pane, bytes } => {
				let mut checkpoints = self.checkpoint.lock();
				// At most one split checkpoint can spend bulk credit on a
				// connection. A partial transfer never replaces the mirror.
				if checkpoints.is_empty() || checkpoints.contains_key(&pane) {
					let (size, parts) = checkpoints.entry(pane).or_default();
					if bytes.len() <= wire::MAX_CHECKPOINT.saturating_sub(*size) {
						*size += bytes.len();
						parts.push(bytes);
					} else {
						*size = wire::MAX_CHECKPOINT;
						parts.clear();
						tracing::warn!(pane, "oversized terminal checkpoint");
					}
				}
			},
			Reply::Snapshot { pane, cols, rows, exited, keep_open, mut screen } => {
				if let Some((size, parts)) = self.checkpoint.lock().remove(&pane)
					&& screen.is_empty()
				{
					if parts.is_empty() {
						return;
					}
					let mut joined = Vec::with_capacity(size);
					for part in parts {
						joined.extend_from_slice(&part);
					}
					screen = Bytes::from(joined);
				}
				self.snapshot(pane, (cols, rows), exited, keep_open, screen);
			},
			Reply::History { pane, bytes, top, more, generation, .. } => {
				self.push(Update::History { pane, bytes });
				self.schedule(|pull, out| pull.paged(pane, (top, generation), more, out));
			},
			Reply::Exited { pane, status } => {
				self.exits.lock().insert(pane, status);
			},
			Reply::Layout { json, revision } => self.push(Update::Layout { json, revision }),
			Reply::Failed { pane, error } => self.push(Update::Failed { pane, error }),
			Reply::Dir { id, root, entries, done, error } => {
				let Some(listing) = self.listings.lock().get(&id).cloned() else {
					self.mark(source);
					return;
				};
				let mut listed = listing.lock();
				listed.entries.extend(entries);
				listed.root = Some(root);
				listed.done = done;
				listed.error = error;
				drop(listed);
				if done {
					self.listings.lock().remove(&id);
				}
			},
			Reply::KeepOpen { pane, on } => mark(&self.kept, pane, on),
			Reply::PasswordInput { pane, on } => mark(&self.passwords, pane, on),
			Reply::Tmux { pane, view } => self.push(Update::Tmux { pane, view }),
			Reply::PromptValues { pane, values } => {
				self.prompts.lock().entry(pane).or_default().values = Some(values);
				self.push(Update::Prompt { pane });
			},
			Reply::PromptConfig { pane, config } => {
				self.prompts.lock().entry(pane).or_default().config = Some(config);
				self.push(Update::Prompt { pane });
			},
			Reply::Plugins { id: 0, catalog, plugin } => {
				self.push(Update::Plugins { catalog, plugin });
			},
			Reply::HostSettings { settings, error } => {
				self.push(Update::HostSettings { settings, error });
			},
			Reply::SharedHosts(hosts) => self.push(Update::SharedHosts(hosts)),
			// A script waits for its answer (`Client::swap_layout`); a
			// window hears it among its updates (`Client::publish_over`).
			Reply::LayoutSwapped { id, swapped, revision } => {
				let waiting = self.answers.lock().remove(&id);
				match waiting {
					Some(answer) => {
						let _ = answer.send(Reply::LayoutSwapped { id, swapped, revision });
					},
					None => self.push(Update::LayoutSwapped { id, swapped, revision }),
				}
			},
			Reply::Inspect { id, .. }
			| Reply::Process { id, .. }
			| Reply::Put { id, .. }
			| Reply::Capture { id, .. }
			| Reply::PaneSaved { id, .. }
			| Reply::Waited { id, .. }
			| Reply::Error { id, .. }
			| Reply::Browser { id, .. }
			| Reply::Control { id, .. }
			| Reply::Shutdown { id, .. }
			| Reply::Shown { id, .. }
			| Reply::PushGrant { id, .. }
			| Reply::Plugins { id, .. } => {
				let answer = self.answers.lock().remove(&id);
				if let Some(answer) = answer {
					let _ = answer.send(reply);
				}
			},
			// Syncs of panes the window holds no mirror of wait for its
			// first order ([`Client::prioritize`]): this comes before it
			// adopted the layout the welcome carried.
			Reply::Panes { epoch, panes } => {
				self.schedule(|pull, out| pull.listed(epoch, panes, out));
			},
			Reply::Synced { pane, seq, lines, replayed, gone, generation } => {
				self.schedule(|pull, out| {
					pull.synced(pane, (seq, lines, generation), replayed, gone, out);
				});
			},
			// A restart answers at once, then (as [`Reply::Error`]) when the
			// daemon could not hand itself over: [`Client::restart`] forgets it.
			Reply::Restart { id, .. } => {
				if let Some(answer) = self.answers.lock().get(&id) {
					let _ = answer.send(reply);
				}
			},
			// A relayed open answers more than once: its [`RelayedOpen`]
			// forgets the call.
			Reply::Open { id, .. } => {
				let mut answers = self.answers.lock();
				if answers.get(&id).is_some_and(|a| a.send(reply).is_err()) {
					answers.remove(&id);
				}
				// Generic open answers may also have non-window consumers.
				self.mark(Source::All);
			},
			Reply::Attention(summary) => {
				let mut feed = self.attention.lock();
				let gone = feed.as_ref().is_some_and(|tx| tx.send(summary).is_err());
				// Nobody reads the feed any more: stop the daemon sending it.
				if gone {
					*feed = None;
					drop(feed);
					self.send(&Request::Attention { on: false });
				} else {
					// A window's picker lists the host's windows from it.
					self.mark(Source::Picker);
				}
			},
			Reply::Event(event) => {
				let mut feed = self.feed.lock();
				let gone = feed.as_ref().is_some_and(|(_, tx)| tx.send(event).is_err());
				// Nobody reads the feed any more: stop the daemon sending it.
				if gone {
					*feed = None;
					drop(feed);
					self.send(&Request::Subscribe { events: Events::NONE });
				}
			},
			Reply::Fs { id, event } => {
				if let Some(tree) = self.trees.lock().get(&id) {
					if matches!(event, fs::Event::Resolved { .. }) {
						*tree.resolve.lock() = None;
					}
					tree.events.lock().push_back(event);
				}
			},
			Reply::Git { id, json } => self.git_reply(id, &json),
			Reply::Procs { id, json } => {
				let sampled = self.procs.lock().get(&id).cloned();
				if let Some(sampled) = sampled {
					sampled.file(id, &json);
				}
			},
			Reply::Profile { id, json } => {
				let followed = self.profiles.lock().get(&id).cloned();
				if let Some(followed) = followed {
					followed.file(id, &json);
				}
			},
			Reply::Omp { id, json } => {
				let inbox = self.omps.lock().get(&id).cloned();
				if let Some(inbox) = inbox {
					inbox.file(id, &json);
				}
			},
			Reply::Notebook { id, json } => {
				let track = self.notebooks.lock().get(&id).cloned();
				if let Some(track) = track {
					track.file(id, &json, |request| {
						send_notebook(
							self,
							id,
							&super::notebook::NotebookRequest::Kernel(request.clone()),
						);
					});
				}
			},
			Reply::Sqlite { id, json } => {
				let track = self.sqlites.lock().get(&id).cloned();
				if let Some(track) = track {
					track.file(id, &json, |request| send_sqlite(self, id, request));
				}
			},
			Reply::Screen { id, event } => {
				let shown = self.screens.lock().get(&id).cloned();
				if let Some(shown) = shown
					&& let Some(event) = shown.mirror.apply(event)
				{
					shown.events.lock().push_back(event);
				}
			},
			Reply::File(reply) => self.file(crate::files::client::Inbound::Reply(reply)),
			Reply::Canvas(reply) => self.canvas(crate::canvas::client::Inbound::Reply(reply)),
			Reply::BrowserCall { call, json } => {
				let conn = self.conn.load(Ordering::Relaxed);
				self.push(Update::BrowserCall { call, json, conn });
			},
			Reply::ControlCall { call, line } => {
				let conn = self.conn.load(Ordering::Relaxed);
				self.push(Update::ControlCall { call, line, conn });
			},
			Reply::Relaunch => self.push(Update::Relaunch),
			Reply::RestartFailed { error } => self.push(Update::RestartFailed(error)),
			// A tray reading its summaries hears through their feed ending,
			// as when the connection does.
			Reply::Quit => {
				self.quit.store(true, Ordering::Relaxed);
				*self.attention.lock() = None;
				self.push(Update::Quit);
			},
			Reply::Show(what) => self.push(Update::Show(what)),
			Reply::LensView { pane, block, view } => self.push(Update::LensView { pane, block, view }),
			Reply::Effects { effects } => self.push(Update::Effects(effects)),
			Reply::Widgets { widgets } => self.push(Update::Widgets(widgets)),
			Reply::OpenCall { call, request } => self.push(Update::OpenCall { call, request }),
			Reply::Welcome { .. } | Reply::Identity(_) => {},
		}
		self.mark(source);
	}

	/// Ends every listing and question in flight with `error` (the
	/// connection dropped; the daemon forgot them), and forgets which panes
	/// waited for a password: that comes again with the next welcome.
	pub(super) fn end_pending(&self, error: &str) {
		self.checkpoint.lock().clear();
		self.passwords.lock().clear();
		self.pull.lock().lost();
		for (_, listing) in self.listings.lock().drain() {
			let mut listed = listing.lock();
			listed.done = true;
			listed.error = Some(error.to_owned());
		}
		// Dropping the senders wakes the askers.
		self.answers.lock().clear();
		self.sqlite_down.store(true, Ordering::Relaxed);
		// Edits queue until the link is back.
		self.file(crate::files::client::Inbound::Down);
		self.canvas(crate::canvas::client::Inbound::Down);
		self.end_gits();
		self.mark(Source::All);
	}

	/// The window's git sessions on this connection.
	fn git_line(&self) -> Arc<GitLine> {
		Arc::clone(&self.git.lock())
	}

	/// Files git session `id`'s reply ([`super::git::GitReply`] JSON).
	fn git_reply(&self, id: u64, json: &str) {
		self.git_line().reply(id, json);
	}

	/// The connection dropped ([`GitLine::end`]).
	fn end_gits(&self) {
		self.git_line().end();
	}

	/// Whether a git request sent in `epoch` may still go out: the link has
	/// not dropped since.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn git_current(&self, epoch: u64) -> bool {
		self.git_line().current(epoch)
	}

	/// Whether the daemon runs git sessions.
	pub(super) fn runs_git(&self) -> bool {
		self.level.load(Ordering::Relaxed) >= super::wire::GIT_LEVEL
	}

	/// Whether the daemon creates repositories, fetches avatars and reads
	/// AI staging units for git sessions.
	pub(super) fn runs_git_host(&self) -> bool {
		self.level.load(Ordering::Relaxed) >= super::wire::GIT_HOST_LEVEL
	}

	/// Whether the daemon reads stored files for git sessions' media
	/// viewers.
	pub(super) fn runs_git_blob(&self) -> bool {
		self.level.load(Ordering::Relaxed) >= super::wire::GIT_BLOB_LEVEL
	}

	/// Whether the daemon reads diff previews for git sessions.
	pub(super) fn runs_git_peek(&self) -> bool {
		self.level.load(Ordering::Relaxed) >= super::wire::GIT_PEEK_LEVEL
	}

	/// Whether the daemon reads review sources (a branch against its base,
	/// commits) for git sessions.
	pub(super) fn runs_git_review(&self) -> bool {
		self.level.load(Ordering::Relaxed) >= super::wire::GIT_REVIEW_LEVEL
	}

	/// Opens every git session again on this connection, a reconnected
	/// link ([`GitLine::reopen`]).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_gits(&self) {
		self.git_line().reopen(self);
		self.mark(Source::All);
	}

	/// Ends the event feed (the connection is gone): git finds fail, but a
	/// browser tab's wait for the redial's [`GitLink::reattach`], which
	/// always follows.
	pub(super) fn end_feed(&self) {
		*self.feed.lock() = None;
		*self.attention.lock() = None;
		let line = self.git_line();
		if cfg!(target_arch = "wasm32") {
			line.end();
		} else {
			line.lose();
		}
		self.mark(Source::All);
	}

	/// Subscribes again to the events subscribed to before (a reconnected
	/// link reaches a daemon connection that knows no subscription).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn resubscribe(&self) {
		let events = self.feed.lock().as_ref().map(|(events, _)| *events);
		if let Some(events) = events {
			self.send(&Request::Subscribe { events });
		}
		if self.attention.lock().is_some() {
			self.send(&Request::Attention { on: true });
		}
		let pushes = self.level.load(Ordering::Relaxed) >= wire::PUSH_LEVEL;
		if pushes && self.away.load(Ordering::Relaxed) {
			self.send(&Request::Presence { active: false });
		}
		self.mark(Source::All);
	}

	/// Opens every Files tree session again (a reconnected link reaches a
	/// daemon connection without their engines): each re-sends its last
	/// [`fs::Request::Open`], answered by [`fs::Event::Opened`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_trees(&self) {
		let replays: Vec<(u64, fs::Request)> = self
			.trees
			.lock()
			.iter()
			.flat_map(|(&id, tree)| tree.replay().map(move |request| (id, request)))
			.collect();
		for (id, request) in replays {
			self.send(&Request::Fs { id, request });
		}
		self.mark(Source::All);
	}

	/// Opens every screen sharing session again (a reconnected link reaches
	/// a daemon connection without them): each re-sends its last
	/// [`screen::Request::Open`] with the fit it last asked for, answered by
	/// [`screen::Event::Host`], [`screen::Event::Started`] and a full frame.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_screens(&self) {
		let opens: Vec<(u64, screen::Open)> = self
			.screens
			.lock()
			.iter()
			.filter_map(|(&id, shown)| Some((id, shown.open.lock().clone()?)))
			.collect();
		for (id, open) in opens {
			self.send(&Request::Screen { id, request: screen::Request::Open(open) });
		}
		self.mark(Source::All);
	}

	/// Starts every process session's sampler again (a reconnected link
	/// reaches a daemon connection without them): each re-sends its last
	/// [`super::procs::ProcsRequest::Run`] or
	/// [`super::procs::ProcsRequest::Vitals`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_procs(&self) {
		let runs: Vec<(u64, super::procs::ProcsRequest)> = self
			.procs
			.lock()
			.iter()
			.filter_map(|(&id, sampled)| Some((id, sampled.run.lock().clone()?)))
			.collect();
		for (id, run) in runs {
			send_procs(self, id, &run);
		}
		self.mark(Source::All);
	}

	/// Follows every profile session's recording again (a reconnected link
	/// reaches a daemon connection without them; the host's recordings go
	/// on): each re-sends its last `Record` or `Watch`.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_profiles(&self) {
		let lasts: Vec<(u64, super::profile::ProfileRequest)> = self
			.profiles
			.lock()
			.iter()
			.filter_map(|(&id, followed)| Some((id, followed.last.lock().clone()?)))
			.collect();
		for (id, last) in lasts {
			send_profile(self, id, &last);
		}
		self.mark(Source::All);
	}

	/// Fails every omp session's posts in flight as [`OmpFailure::Lost`] (a
	/// reconnected link reaches a daemon connection without them; inference
	/// is not asked again), and opens each hosted Carly again: the old
	/// connection's end parked her, so this adopts her and brings what was
	/// missed.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_omps(&self) {
		let inboxes: Vec<(u64, Arc<OmpInbox>)> = self
			.omps
			.lock()
			.iter()
			.map(|(&id, inbox)| (id, Arc::clone(inbox)))
			.collect();
		for (id, inbox) in inboxes {
			inbox.lose();
			if let Some(open) = inbox.reopen() {
				send_omp(self, id, &open);
			}
		}
		self.mark(Source::All);
	}

	/// Picks every notebook session's kernel up again (a reconnected link
	/// reaches a daemon connection whose old end parked them): each sends
	/// `Attach` after the last event applied; the queued requests the
	/// daemon never forwarded go again once it answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_notebooks(&self) {
		let tracks: Vec<(u64, Arc<NotebookTrack>)> = self
			.notebooks
			.lock()
			.iter()
			.map(|(&id, track)| (id, Arc::clone(track)))
			.collect();
		for (id, track) in tracks {
			// What the dropped link carried is never answered.
			track.attaching.store(0, Ordering::Relaxed);
			if track.live.load(Ordering::Relaxed) {
				track.send_attach(self, id);
			}
		}
		self.mark(Source::All);
	}

	/// Resumes every open SQLite session's engine (a reconnected link
	/// reaches a daemon connection whose old end parked them): each sends
	/// `Resume` after the last event applied; the ops the engine never got
	/// go again once it answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_sqlites(&self) {
		self.sqlite_down.store(false, Ordering::Relaxed);
		let tracks: Vec<(u64, Arc<SqliteTrack>)> = self
			.sqlites
			.lock()
			.iter()
			.filter(|(_, track)| track.open.load(Ordering::Relaxed))
			.map(|(&id, track)| (id, Arc::clone(track)))
			.collect();
		for (id, track) in tracks {
			send_sqlite(self, id, &track.resume());
		}
		self.mark(Source::All);
	}

	/// Tells the daemon this window is focused and resends its sizes, which
	/// then apply (on focus, and after a reconnect).
	pub(super) fn claim_sizes(&self) {
		self.send(&Request::Focus);
		let sizes: Vec<_> = self.sizes.lock().iter().map(|(&p, &s)| (p, s)).collect();
		for (pane, (cols, rows, width, height)) in sizes {
			self.send(&Request::Resize { pane, cols, rows, width, height });
		}
	}

	/// Whether the window has focus.
	pub(super) fn focused(&self) -> bool {
		self.focused.load(Ordering::Relaxed)
	}
}

/// A window's connection to a daemon; clones share it.
#[derive(Clone)]
pub struct Client {
	/// State shared with the reader and the links.
	shared: Arc<Shared>,
}

impl std::fmt::Debug for Client {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Client").finish_non_exhaustive()
	}
}

impl Client {
	/// A client over `shared` (the network link builds its own).
	pub(super) const fn from_shared(shared: Arc<Shared>) -> Self {
		Self { shared }
	}

	/// The window's client nonce, keying state the daemon parks for it:
	/// one random value per process (per tab session in a browser).
	pub fn nonce(&self) -> u128 {
		client_nonce()
	}

	/// Connects window key `window` to the user's daemon
	/// ([`super::socket_path`]) if one runs, taking the key as `attach`
	/// says. A daemon stuck in its upgrade is rescued (`super::rescue`)
	/// and this attaches to the one started in its place.
	///
	/// # Errors
	/// [`ConnectError::Stale`] when an older build's daemon hangs up on
	/// the hello (one from before protocol 12 reads it as malformed);
	/// [`ConnectError::Silent`] when one leaves it unanswered;
	/// [`ConnectError::Failed`] when none answers or the handshake breaks.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_running(window: &str, attach: Attach) -> Result<(Self, Welcome), ConnectError> {
		let path = super::socket_path()
			.ok_or_else(|| ConnectError::Failed("no directory for the daemon's socket".into()))?;
		match Self::connect_window(&path, window, attach).map_err(ConnectError::from) {
			#[cfg(unix)]
			Err(ConnectError::Silent) if super::rescue::rescue(&path) => {
				Self::connect_launched(window, attach)
			},
			attached => attached,
		}
	}

	/// Connects a window of key `window` to the daemon on `socket`, taking
	/// the key as `attach` says.
	///
	/// A daemon becoming another build in place (`tern restart` after an
	/// install, an upgrade) drops the connections its old image took but
	/// had not welcomed, as an older build's daemon hangs up on a hello
	/// ([`Stale`]). The windows a restart relaunches attach just then, so a
	/// hang-up is asked again until [`UPGRADE`] passed, each time waiting
	/// for the new image to answer: only a daemon that keeps hanging up is
	/// an older one.
	///
	/// # Errors
	/// As [`Client::connect_as`].
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_window(
		socket: &Path,
		window: &str,
		attach: Attach,
	) -> io::Result<(Self, Welcome)> {
		let _span =
			tracing::debug_span!("daemon_connect", path = %socket.display(), ?attach).entered();
		let deadline = Instant::now() + UPGRADE;
		let mut wait = HANDSHAKE;
		loop {
			let stream = transport::connect(socket)?;
			match Self::handshake(stream, ClientKind::Window, window, attach, wait) {
				Err(error)
					if error.get_ref().is_some_and(|e| e.is::<Stale>()) && Instant::now() < deadline =>
				{
					tracing::debug!(error = %error, "session daemon hung up on the hello; asking again");
					thread::sleep(Duration::from_millis(50));
					wait = deadline
						.saturating_duration_since(Instant::now())
						.max(HANDSHAKE);
				},
				attached => return attached,
			}
		}
	}

	/// Starts the user's daemon so that it outlives this window
	/// ([`start_daemon`]); connect with [`Client::connect_launched`].
	///
	/// # Errors
	/// When the executable or the socket's directory is unknown, or the
	/// process cannot start.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn launch() -> Result<(), String> {
		let path = super::socket_path().ok_or("no directory for the daemon's socket")?;
		let exe = std::env::current_exe().map_err(|e| e.to_string())?;
		start_daemon(&exe, &path).map_err(|e| format!("could not start the daemon: {e}"))
	}

	/// Connects window key `window` to a daemon [`Client::launch`] started,
	/// giving it a moment to open its socket, taking the key as `attach`
	/// says: two launches that each started one while none ran share it,
	/// and a fresh one ([`Attach::Fresh`]) gets a key of its own when the
	/// other shows `window` already.
	///
	/// # Errors
	/// As [`Client::await_daemon`], and when the socket's directory is
	/// unknown.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_launched(window: &str, attach: Attach) -> Result<(Self, Welcome), ConnectError> {
		let path = super::socket_path()
			.ok_or_else(|| ConnectError::Failed("no directory for the daemon's socket".into()))?;
		Self::await_daemon(&path, window, STARTUP, attach)
	}

	/// Stops the stale daemon `stale` names and starts `exe`'s daemon on
	/// `socket` in its place ([`start_daemon`]), then attaches as a window of
	/// key `window`, taking it as `attach` says. The old daemon's programs
	/// end; the new one restores what it saved: agent panes resume their omp
	/// sessions, agents and editors start again, the rest come back as
	/// shells under their scrollback. On
	/// Unix the old daemon saves once more
	/// as SIGTERM stops it; on Windows `TerminateProcess` leaves its last
	/// periodic save.
	///
	/// # Errors
	/// When `stale` has no pid, it still accepts connections after being
	/// stopped (SIGTERM, then SIGKILL, or `TerminateProcess`, each given
	/// [`STOP`]), the new daemon cannot start, or it never answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn replace(
		exe: &Path,
		socket: &Path,
		stale: &Stale,
		window: &str,
		attach: Attach,
	) -> Result<(Self, Welcome), String> {
		let pid = stale
			.pid
			.ok_or("the old session daemon's process is unknown")?;
		stop(pid, socket)?;
		Self::succeed(exe, socket, window, attach)
	}

	/// Restarts this machine's daemon, the one this client is attached to
	/// (its protocol level `version`, from the welcome), as this build's,
	/// and attaches to it as a window of key `window`.
	///
	/// Unless `programs` is [`Programs::End`], a daemon that
	/// [`upgrades_in_place`] becomes this executable ([`Request::Upgrade`])
	/// and keeps every program running ([`Restart::HandedOver`]), unless the
	/// restart moves it under Tern's launch agent (macOS:
	/// `Client::moves_to_agent`). Where it cannot, or that fails,
	/// [`Programs::Keep`] leaves it running unchanged, this client still
	/// attached ([`RestartError::Kept`]); otherwise it is asked to stop
	/// ([`Request::Stop`]: its programs end and it saves its state), and
	/// once its socket closed this executable's daemon starts
	/// ([`start_daemon`]: the launch agent's where it can) and restores what
	/// it saved ([`Restart::Restored`]). The window keeps its key
	/// ([`Attach::Restore`]).
	///
	/// # Errors
	/// [`RestartError::Kept`] as above; [`RestartError::Failed`] when the
	/// executable or the socket's directory is unknown, the old daemon
	/// still accepts connections after [`STOP`], the new daemon cannot
	/// start, or it never answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restart_local(
		&self,
		window: &str,
		version: u32,
		programs: Programs,
	) -> Result<(Self, Welcome, Restart), RestartError> {
		let Some(path) = super::socket_path() else {
			return Err(RestartError::Failed(String::from("no directory for the daemon's socket")));
		};
		let how = self.restart_unattached(version, programs)?;
		let within = match how {
			Restart::HandedOver => UPGRADE,
			Restart::Restored => STARTUP,
		};
		let (client, welcome) = Self::await_daemon(&path, window, within, Attach::Restore)
			.map_err(|e| RestartError::Failed(e.to_string()))?;
		Ok((client, welcome, how))
	}

	/// [`Client::restart_local`] without attaching to the daemon that
	/// comes: what the tray does, which the new daemon replaces with a
	/// helper of its own. Done once the daemon handed itself over
	/// ([`Restart::HandedOver`]: this connection closed), or stopped and
	/// this executable's started in its place ([`Restart::Restored`]).
	///
	/// # Errors
	/// [`RestartError::Kept`]: it could not become this build in place,
	/// all [`Programs::Keep`] allowed, and runs on unchanged.
	/// [`RestartError::Failed`]: the daemon stops for its user (it told this
	/// client to quit: a successor would undo that stop), the executable or
	/// the socket's directory is unknown, the old daemon still accepts
	/// connections after [`STOP`], or the new daemon cannot start.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restart_unattached(
		&self,
		version: u32,
		programs: Programs,
	) -> Result<Restart, RestartError> {
		let stopped = || RestartError::Failed(String::from("the sessions were stopped"));
		if self.quit_requested() {
			return Err(stopped());
		}
		let exe = std::env::current_exe().map_err(|e| RestartError::Failed(e.to_string()))?;
		if programs != Programs::End {
			let why = match self.in_place(&exe, version) {
				Ok(()) => return Ok(Restart::HandedOver),
				Err(why) => why,
			};
			if programs == Programs::Keep {
				return Err(RestartError::Kept(why));
			}
		}
		let Some(path) = super::socket_path() else {
			return Err(RestartError::Failed(String::from("no directory for the daemon's socket")));
		};
		// It refuses to become another build while it stops for its user:
		// nor is one started in its place.
		if self.quit_requested() || super::held_on(&path) {
			return Err(stopped());
		}
		#[cfg(unix)]
		outlive_pane(&path);
		self.shared.send(&Request::Stop);
		if !gone_within(&path, STOP) {
			return Err(RestartError::Failed(String::from("the session daemon did not stop")));
		}
		start_daemon(&exe, &path)
			.map_err(|e| RestartError::Failed(format!("could not start the daemon: {e}")))?;
		Ok(Restart::Restored)
	}

	/// Has the daemon (protocol level `version`) become `exe`'s build in
	/// place for [`Client::restart_unattached`], where it can: done, or why
	/// not (it [`upgrades_in_place`] not, moves under Tern's launch agent,
	/// or [`Client::upgrade`] failed), in its user's words.
	#[cfg(not(target_arch = "wasm32"))]
	fn in_place(&self, exe: &Path, version: u32) -> Result<(), String> {
		#[cfg(target_os = "macos")]
		if self.moves_to_agent() {
			tracing::info!("moving the session daemon under its launch agent");
			return Err(String::from("it moves under Tern's launch agent, which starts it afresh"));
		}
		if !upgrades_in_place(version) {
			return Err(String::from(if cfg!(unix) {
				"it runs a Tern too old to hand itself over"
			} else {
				"on Windows a running daemon cannot hand itself over"
			}));
		}
		self.upgrade(exe).map_err(|error| {
			tracing::warn!(error = %error, "session daemon did not upgrade in place");
			error.to_string()
		})
	}

	/// Whether [`Client::restart_local`] moves this client's daemon, on this
	/// machine's socket, under Tern's launch agent: a Tern spawned it
	/// itself (an older build, or the agent was off then), and now the agent
	/// serves that socket as this executable ([`agent_serves`]) and may run.
	/// An upgrade in place would keep that process, which makes the app
	/// that started it, and the programs it started, stay "Running in
	/// Background" in the Dock after the app quits; it stops instead, and
	/// the agent's daemon restores what it saved. False when the daemon's
	/// process is unknown.
	///
	/// Blocks briefly: it asks launchd ([`stencil_platform::agent_process`]).
	#[cfg(target_os = "macos")]
	pub fn moves_to_agent(&self) -> bool {
		let Some(&pid) = self.shared.daemon_pid.get() else {
			return false;
		};
		let (Some(socket), Ok(exe)) = (super::socket_path(), std::env::current_exe()) else {
			return false;
		};
		agent_serves(&exe, &socket)
			&& stencil_platform::agent_process(&super::AGENT).is_ok_and(|running| running != Some(pid))
	}

	/// Whether this client's daemon process holds another code identity than
	/// this executable's daemon program ([`daemon_program`]), which macOS
	/// privacy (TCC) holds against every program it starts (Documents and
	/// other folders refuse them): it runs another executable file (one an
	/// update set aside, another copy of Tern), or it started before that
	/// one was installed (becoming this build in place keeps the launch-time
	/// identity). Only stopping it and starting this build's daemon gives it
	/// this one. False when the daemon's process or this executable is
	/// unknown.
	#[cfg(target_os = "macos")]
	pub fn runs_other_identity(&self) -> bool {
		let Some(&pid) = self.shared.daemon_pid.get() else {
			return false;
		};
		std::env::current_exe()
			.is_ok_and(|exe| super::process::runs_other_identity(pid, &daemon_program(&exe)))
	}

	/// Has the daemon become `exe`'s daemon program ([`daemon_program`]) in
	/// place ([`Request::Upgrade`]; this client must be a window on its
	/// machine): done once it closes this connection without answering.
	///
	/// # Errors
	/// When it answers why it cannot, or does not close within [`UPGRADE`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(in crate::daemon) fn upgrade(&self, exe: &Path) -> io::Result<()> {
		let exe = daemon_program(exe).to_string_lossy().into_owned();
		match self.ask(|id| Request::Upgrade { id, exe }, Some(UPGRADE)) {
			Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => Ok(()),
			Err(error) => Err(error),
			Ok(_) => Err(io::Error::other("the session daemon answered the upgrade")),
		}
	}

	/// Starts `exe`'s daemon on `socket`, whose old daemon is gone, and
	/// attaches to it as a window of key `window`, taking it as `attach`
	/// says.
	///
	/// # Errors
	/// When the daemon cannot start or never answers.
	#[cfg(not(target_arch = "wasm32"))]
	fn succeed(
		exe: &Path,
		socket: &Path,
		window: &str,
		attach: Attach,
	) -> Result<(Self, Welcome), String> {
		start_daemon(exe, socket).map_err(|e| format!("could not start the daemon: {e}"))?;
		Self::await_daemon(socket, window, STARTUP, attach).map_err(|e| e.to_string())
	}

	/// [`Client::replace`] with this executable and this machine's socket
	/// ([`super::socket_path`]), as [`Client::launch`] resolves them.
	///
	/// # Errors
	/// As [`Client::replace`], and when the executable or the socket's
	/// directory is unknown.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn replace_local(
		stale: &Stale,
		window: &str,
		attach: Attach,
	) -> Result<(Self, Welcome), String> {
		let path = super::socket_path().ok_or("no directory for the daemon's socket")?;
		let exe = std::env::current_exe().map_err(|e| e.to_string())?;
		Self::replace(&exe, &path, stale, window, attach)
	}

	/// Connects window key `window` to a daemon just started on `socket`,
	/// giving it `within` to answer, taking the key as `attach` says.
	///
	/// # Errors
	/// When it never answers: no socket (the daemon never started), a
	/// hello it left unanswered ([`ConnectError::Silent`]) or the last
	/// attempt's error.
	#[cfg(not(target_arch = "wasm32"))]
	fn await_daemon(
		socket: &Path,
		window: &str,
		within: Duration,
		attach: Attach,
	) -> Result<(Self, Welcome), ConnectError> {
		let deadline = Instant::now() + within;
		loop {
			match Self::connect_window(socket, window, attach) {
				Ok(attached) => return Ok(attached),
				Err(error) if Instant::now() >= deadline => {
					return Err(match error.kind() {
						io::ErrorKind::NotFound => {
							ConnectError::Failed("the session daemon did not start".into())
						},
						_ if unanswered(&error) => ConnectError::Silent,
						_ => ConnectError::Failed(format!("the session daemon did not answer: {error}")),
					});
				},
				Err(_) => thread::sleep(Duration::from_millis(5)),
			}
		}
	}

	/// Connects the first window (window key empty) to the daemon on
	/// `socket` and shakes hands: the welcome and every pane's screen
	/// arrive before this returns; scrollback and output follow on the
	/// reader thread.
	///
	/// # Errors
	/// When nothing listens there, the daemon refuses this window or the
	/// handshake breaks.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_to(socket: &Path) -> io::Result<(Self, Welcome)> {
		Self::connect_as(socket, ClientKind::Window, "")
	}

	/// Connects to the daemon on `socket` as its tray
	/// ([`ClientKind::Tray`]): it gets answers and the summaries it follows
	/// ([`Client::attend`]), no screens or output, and is listed among no
	/// clients. Never starts a daemon.
	///
	/// # Errors
	/// As [`Client::connect_as`]; a daemon before [`wire::TRAY_LEVEL`]
	/// never answers a tray's hello, so the handshake times out.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_tray(socket: &Path) -> Result<(Self, Welcome), ConnectError> {
		Self::connect_as(socket, ClientKind::Tray, "").map_err(ConnectError::from)
	}

	/// Connects to the daemon on `socket` as `kind` for window key `window`
	/// (empty: the first window): a window as [`Client::connect_to`] does,
	/// a script ([`ClientKind::Cli`]) without screens or output, for
	/// questions, input and events about that window's structure.
	///
	/// # Errors
	/// When nothing listens there (or, on Windows, another user serves the
	/// pipe), an older daemon hangs up ([`Stale`]) or the handshake breaks.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_as(socket: &Path, kind: ClientKind, window: &str) -> io::Result<(Self, Welcome)> {
		let _span = tracing::debug_span!(
			"daemon_connect",
			path = %socket.display(),
			kind = ?kind
		)
		.entered();
		Self::over(transport::connect(socket)?, kind, window)
	}

	/// [`Client::connect_as`] over `stream`, already connected to the
	/// daemon (the network service's login helper checks whose daemon it is
	/// first).
	///
	/// # Errors
	/// As [`Client::connect_as`], once connected.
	#[cfg(not(target_arch = "wasm32"))]
	pub(in crate::daemon) fn over(
		stream: Stream,
		kind: ClientKind,
		window: &str,
	) -> io::Result<(Self, Welcome)> {
		Self::handshake(stream, kind, window, Attach::Restore, HANDSHAKE)
	}

	/// [`Client::over`], taking the key as `attach` says and giving the
	/// daemon `wait` to welcome it.
	#[cfg(not(target_arch = "wasm32"))]
	fn handshake(
		mut stream: Stream,
		kind: ClientKind,
		window: &str,
		attach: Attach,
		wait: Duration,
	) -> io::Result<(Self, Welcome)> {
		// Asked now: macOS no longer says once a refusing daemon hangs up.
		let peer = transport::peer_pid(&stream).ok();
		stream.set_read_timeout(Some(wait))?;
		wire::write_frame(
			&mut stream,
			&Request::Hello {
				version: wire::VERSION,
				identity: None,
				kind,
				window: window.to_owned(),
				fresh: attach == Attach::Fresh,
			}
			.frame()?,
		)?;
		let malformed = |e: DecodeError| io::Error::new(io::ErrorKind::InvalidData, e);
		let first = match wire::read_frame(&mut stream) {
			Ok(first) => first,
			// A daemon from before protocol 12 reads a protobuf hello as
			// malformed and hangs up without a word.
			Err(error)
				if matches!(
					error.kind(),
					io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
				) =>
			{
				return Err(io::Error::new(error.kind(), Stale {
					pid:    peer,
					reason: "the session daemon hung up on the hello: it is an older Tern's".into(),
				}));
			},
			Err(error) => return Err(error),
		};
		let first = Reply::decode(Bytes::from(first)).map_err(malformed)?;
		let Reply::Welcome {
			ids,
			layout,
			panes,
			identity,
			conn,
			build,
			version,
			plugins,
			window,
			room,
		} = first
		else {
			return Err(io::Error::new(io::ErrorKind::InvalidData, "the daemon did not say hello"));
		};
		let shared = Arc::new(Shared::new(Socket::open(stream.try_clone()?, SEND_BUDGET)?));
		shared.welcomed(conn, version, room);
		#[cfg(target_os = "macos")]
		if let Some(pid) = peer {
			let _ = shared.daemon_pid.set(pid);
		}
		tracing::debug!(id = conn, kind = ?kind, "daemon connection welcomed");
		for _ in 0..panes {
			let reply =
				Reply::decode(Bytes::from(wire::read_frame(&mut stream)?)).map_err(malformed)?;
			shared.apply(reply);
		}
		stream.set_read_timeout(None)?;
		let reader = Arc::clone(&shared);
		stencil_thread::Builder::new("tern-daemon-client", stencil_thread::Qos::User).spawn(
			move || {
				// Every pane's output crosses this thread on its way to the
				// window.
				loop {
					match wire::read_frame(&mut stream).map(|p| Reply::decode(Bytes::from(p))) {
						Ok(Ok(reply)) => reader.apply(reply),
						Ok(Err(DecodeError::Unknown)) => {
							tracing::debug!("reply of a newer protocol ignored");
							reader.mark(Source::All);
						},
						Ok(Err(error @ DecodeError::Malformed)) => {
							tracing::warn!(error = %error, "malformed daemon reply");
							reader.mark(Source::All);
						},
						Err(error) => {
							tracing::debug!(error = %error, "daemon connection closed");
							reader.quit.store(true, Ordering::Relaxed);
							reader.end_pending("the session daemon stopped");
							reader.end_feed();
							reader.push(Update::Lost);
							reader.wake();
							return;
						},
					}
					reader.wake();
				}
			},
		)?;
		let welcome = Welcome { ids, layout, identity, conn, build, version, plugins, window };
		Ok((Self { shared }, welcome))
	}

	/// This connection's id at the daemon: the `conn` of its entry in
	/// [`Client::inspect`] and of client [`Event`]s about it (after a
	/// network link reconnects, the new connection's).
	pub fn conn_id(&self) -> u64 {
		self.shared.conn.load(Ordering::Relaxed)
	}

	/// The number its messages carry in a `tern record` recording
	/// ([`crate::record`]).
	pub fn recording_number(&self) -> u64 {
		self.shared.recording
	}

	/// The daemon's protocol level, as its last welcome said.
	pub fn level(&self) -> u32 {
		self.shared.level.load(Ordering::Relaxed)
	}

	/// A client of no daemon, of protocol level `level`, whose replies are
	/// what [`Client::replay`] gives it: a `tern record` recording played
	/// back (`session-replay`). What it sends goes nowhere.
	pub fn replaying(level: u32) -> Self {
		let shared = Arc::new(Shared::new(Silent));
		shared.welcomed(1, level, None);
		Self { shared }
	}

	/// Takes `reply` as though the daemon sent it ([`Client::replaying`]).
	pub fn replay(&self, reply: Reply) {
		self.shared.apply(reply);
		self.shared.wake();
	}

	/// Pane `pane`'s screen and whole scrollback as the daemon keeps them
	/// ([`Request::PaneSave`], a daemon from [`wire::SAVE_LEVEL`] on).
	///
	/// # Errors
	/// When there is no such pane, the daemon does not answer within
	/// [`SAVE_WAIT`] or the connection drops.
	pub fn pane_save(&self, pane: u64) -> io::Result<SavedPane> {
		match self.ask(|id| Request::PaneSave { id, pane }, Some(SAVE_WAIT))? {
			Reply::PaneSaved { cols, rows, exited, keep_open, screen, history, .. } => {
				Ok(SavedPane { cols, rows, exited, keep_open, screen, history })
			},
			_ => Err(unexpected()),
		}
	}

	/// Routes wakes to a consumer that drains every queue.
	pub fn set_wake(&self, wake: stencil_thread::Wake) {
		*self.shared.wakes.lock() = Some(WakeRoute::Plain(wake));
		self.shared.wake();
	}

	/// Routes daemon news to the window's source-tagged consumers.
	pub(crate) fn set_woken(&self, woken: Woken) {
		*self.shared.wakes.lock() = Some(WakeRoute::Routed(woken));
		self.shared.mark(Source::All);
		self.shared.wake();
	}

	/// Starts `spawn`'s program in the daemon; its terminal draws at once
	/// (blank until output arrives), with the screen settings the window
	/// last gave ([`Client::surfaces`]).
	pub fn spawn(&self, spawn: Spawn, config: Config) -> Terminal {
		let inbox = self.shared.pane_inbox(spawn.pane);
		self.shared.inboxes.lock().insert(spawn.pane, inbox.clone());
		let mut screen = Screen::with_config(spawn.cols, spawn.rows, config);
		screen.set_surface_env(*self.shared.surfaces.lock());
		// A plugin block draws only surfaces, with program surfaces off too.
		screen.set_block_surfaces(spawn.plugin.is_some());
		// The daemon's screen takes the config shown now; its values follow.
		if spawn.prompt.is_some() {
			let shown = self.shared.preview.lock().clone();
			screen.set_prompt_config(shown.unwrap_or_else(|| self.shared.prompt.lock().clone()));
		}
		let pane = spawn.pane;
		self.shared.pull.lock().spawned(pane);
		self.shared.send(&Request::Spawn(spawn));
		Terminal::remote(
			screen,
			Box::new(PaneLink { pane, shared: Arc::clone(&self.shared) }),
			&inbox,
		)
	}

	/// Pane `pane`'s terminal, from the screen the daemon sent (at the
	/// handshake, when another window started it, or after a reconnect);
	/// `None` until it came. A snapshot carries no screen settings: the
	/// screen gets the ones the window last gave ([`Client::surfaces`]), as
	/// a pane this window started has them.
	pub fn take_terminal(&self, pane: u64, config: Config) -> Option<Terminal> {
		let Pending { screen, size, inbox } = self.shared.pending.lock().remove(&pane)?;
		let mut screen = Screen::restore(&screen, config.clone())
			.unwrap_or_else(|_| Screen::with_config(size.0, size.1, config));
		screen.set_surface_env(*self.shared.surfaces.lock());
		if let Some(news) = self.take_prompt(pane) {
			news.apply(&mut screen);
		}
		Some(Terminal::remote(
			screen,
			Box::new(PaneLink { pane, shared: Arc::clone(&self.shared) }),
			&inbox,
		))
	}

	/// The panes in the order the window wants their screens, the first
	/// `shown` on screen now (the focused one first): a daemon of the pull
	/// level ([`wire::PULL_LEVEL`]) sends their screens in this order, and
	/// the network service sends the shown ones' output ahead of the rest.
	/// Such a daemon's screens of panes the window holds no mirror of wait
	/// for the first call (an empty order takes them in its order); those
	/// it holds (it started them, or had them in sync) sync again after a
	/// reconnect regardless. Cheap when nothing changed.
	pub fn prioritize(&self, order: &[u64], shown: usize) {
		self
			.shared
			.schedule(|pull, out| pull.prioritize(order, shown, out));
	}

	/// The view scrolled to the top of pane `pane`'s scrollback: its next
	/// older page comes as an [`Update::History`], if the daemon has one
	/// (pull level).
	pub fn want_history(&self, pane: u64) {
		self.shared.schedule(|pull, out| pull.want(pane, out));
	}

	/// Whether pane `pane`'s mirror is current: its screen came on this
	/// connection (from a daemon of the pull level, it was synced) and no
	/// reconnect left it behind since.
	pub fn in_sync(&self, pane: u64) -> bool {
		self.shared.pull.lock().in_sync(pane)
	}

	/// Whether pane `pane`'s screen came and waits for
	/// [`Client::take_terminal`].
	pub fn screen_waits(&self, pane: u64) -> bool {
		self.shared.pending.lock().contains_key(&pane)
	}

	/// Whether the daemon runs pane `pane` and its screen is still to come
	/// or waits for [`Client::take_terminal`]: the window must not start
	/// that pane, whose program runs there (a `Request::Spawn` of its id
	/// would end it). A daemon of the pull level ([`wire::PULL_LEVEL`])
	/// sends a screen only once the window asks, and until it listed the
	/// panes it runs every pane counts.
	pub fn screen_due(&self, pane: u64) -> bool {
		self.screen_waits(pane) || self.shared.pull.lock().runs(pane)
	}

	/// Takes `reply` as if the daemon sent it (window tests).
	#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
	pub(crate) fn hear(&self, reply: Reply) {
		self.shared.apply(reply);
	}

	/// Closes this window for good, not as the app quits: unless another
	/// window shows its key, the daemon ends that key's programs and forgets
	/// its structure, so no launch reopens it.
	pub fn close_window(&self) {
		self.shared.send(&Request::CloseWindow);
	}

	/// Ends pane `pane`'s program.
	pub fn kill(&self, pane: u64) {
		self.forget(pane);
		self.shared.send(&Request::Kill { pane });
	}

	/// Forgets pane `pane` without ending it (another window closed it).
	pub fn forget(&self, pane: u64) {
		self.shared.inboxes.lock().remove(&pane);
		self.shared.pull.lock().forget(pane);
		self.shared.pending.lock().remove(&pane);
		self.shared.checkpoint.lock().remove(&pane);
		self.shared.sizes.lock().remove(&pane);
		self.shared.kept.lock().remove(&pane);
		self.shared.passwords.lock().remove(&pane);
		self.shared.prompts.lock().remove(&pane);
	}

	/// What the daemon's prompt engine sent for pane `pane` since the last
	/// call ([`Update::Prompt`]) or since its screen came; `None` when
	/// nothing did.
	pub fn take_prompt(&self, pane: u64) -> Option<PromptNews> {
		self.shared.prompts.lock().remove(&pane)
	}

	/// Gives every native prompt of the daemon `config`, and those started
	/// from now on, ending any preview ([`Client::prompt_preview`]).
	pub fn prompt_config(&self, config: PromptConfig) {
		self.shared.prompt.lock().clone_from(&config);
		*self.shared.preview.lock() = None;
		self.shared.send(&Request::PromptConfig(config));
	}

	/// Shows every native prompt of the daemon (and those started
	/// meanwhile) as `preview` says, without it being the config
	/// ([`Client::prompt_config`]); `None` ends the preview.
	pub fn prompt_preview(&self, preview: Option<PromptConfig>) {
		self.shared.preview.lock().clone_from(&preview);
		self.shared.send(&Request::PromptPreview(preview));
	}

	/// Starts `spawn`'s program in the daemon without a terminal here (a
	/// script's pane: windows show it, [`Client::capture`] reads it); a
	/// failure arrives as [`Update::Failed`].
	pub fn start(&self, spawn: Spawn) {
		self.shared.send(&Request::Spawn(spawn));
	}

	/// Writes `bytes` to pane `pane`'s program as they are.
	pub fn input(&self, pane: u64, bytes: &[u8]) {
		self
			.shared
			.send(&Request::Input { pane, bytes: Bytes::copy_from_slice(bytes) });
	}

	/// Resizes pane `pane` to `cols`×`rows` over a `width`×`height` pixel
	/// grid (0: unknown); the daemon ignores it while another client's
	/// sizes apply (it has focus).
	pub fn resize(&self, pane: u64, cols: u16, rows: u16, width: u16, height: u16) {
		self
			.shared
			.send(&Request::Resize { pane, cols, rows, width, height });
	}

	/// Keeps pane `pane` after its program exits (its screen and status stay
	/// until it is killed), or lets it go as usual.
	pub fn set_keep_open(&self, pane: u64, on: bool) {
		self.shared.send(&Request::SetKeepOpen { pane, on });
	}

	/// Shows window `@window` of the tmux session the tmux client in pane
	/// `pane` shows (a click on its native status line); a daemon before
	/// [`wire::TMUX_LEVEL`] never told the window about it.
	pub fn tmux_window(&self, pane: u64, window: u32) {
		if self.shared.level.load(Ordering::Relaxed) >= wire::TMUX_LEVEL {
			self.shared.send(&Request::TmuxWindow { pane, window });
		}
	}

	/// Makes the tmux pane daemon pane `pane` mirrors the active pane of its
	/// window (a click into its overlay), so typing reaches its program.
	pub fn tmux_pane(&self, pane: u64) {
		if self.shared.level.load(Ordering::Relaxed) >= wire::TMUX_LEVEL {
			self.shared.send(&Request::TmuxPane { pane });
		}
	}

	/// Whether pane `pane` stays after its program exits: a window keeps
	/// showing it rather than closing it.
	pub fn keeps_open(&self, pane: u64) -> bool {
		self.shared.kept.lock().contains(&pane)
	}

	/// Presses the key `combo` names in pane `pane` (`Up`, `Ctrl+c`, `A`;
	/// see [`wire::parse_combo`]), encoded in its program's keyboard modes.
	///
	/// # Errors
	/// When `combo` names no key.
	pub fn key(&self, pane: u64, combo: &str) -> Result<(), String> {
		let (key, mods) = wire::parse_combo(combo).ok_or_else(|| format!("unknown key `{combo}`"))?;
		self.shared.send(&Request::Key { pane, key, mods });
		Ok(())
	}

	/// A pointer event in pane `pane` at cell `col`,`row`, reported when
	/// its program tracks the mouse.
	pub fn mouse(
		&self,
		pane: u64,
		action: MouseAction,
		button: Option<MouseButton>,
		col: u16,
		row: u16,
		mods: Mods,
	) {
		self
			.shared
			.send(&Request::Mouse { pane, action, button, col, row, mods });
	}

	/// Pastes `text` into pane `pane` (bracketed when its program asked).
	pub fn paste(&self, pane: u64, text: &str) {
		self
			.shared
			.send(&Request::Paste { pane, text: text.to_owned(), flavors: Vec::new() });
	}

	/// What runs in the daemon: the structure, every pane and every client.
	///
	/// # Errors
	/// When the daemon does not answer in time or the connection drops.
	pub fn inspect(&self) -> io::Result<Inspect> {
		match self.ask(|id| Request::Inspect { id }, Some(QUERY))? {
			Reply::Inspect { inspect, .. } => Ok(inspect),
			_ => Err(unexpected()),
		}
	}

	/// Pane `pane`'s program and the job in front of its terminal.
	///
	/// # Errors
	/// When there is no such pane, the daemon does not answer in time or the
	/// connection drops.
	pub fn process(&self, pane: u64) -> io::Result<ProcessInfo> {
		match self.ask(|id| Request::Process { id, pane }, Some(QUERY))? {
			Reply::Process { process, .. } => Ok(process),
			_ => Err(unexpected()),
		}
	}

	/// Writes `bytes` at `offset` of `path` on the daemon's host (offset 0
	/// starts the file afresh; `done` puts it in place, of Unix permission
	/// bits `mode` from [`wire::TRANSFER_LEVEL`], else as the user's alone,
	/// mode 0600). `path` is absolute, or `~`/`~/…`/relative to the daemon
	/// user's home. Daemons before [`wire::PUT`] do not answer.
	///
	/// # Errors
	/// When the daemon cannot write it (a chunk out of order, no such
	/// directory), does not answer in time or the connection drops.
	pub fn put(
		&self,
		path: &str,
		offset: u64,
		bytes: Bytes,
		done: bool,
		mode: Option<u32>,
	) -> io::Result<()> {
		let path = path.to_owned();
		let put = |id| Request::Put { id, path, offset, bytes, done, mode };
		match self.ask(put, Some(PUT_WAIT))? {
			Reply::Put { .. } => Ok(()),
			_ => Err(unexpected()),
		}
	}

	/// Copies `source` to `path` on the daemon's host in [`wire::PUT_CHUNK`]
	/// pieces ([`Client::put`]; `mode`: the file's permission bits, `None`
	/// the user's alone), telling `progress` the bytes sent so far after
	/// each; an empty source still makes the file. Returns the bytes sent.
	///
	/// # Errors
	/// When `source` cannot be read or a put fails.
	pub fn upload(
		&self,
		path: &str,
		mode: Option<u32>,
		source: &mut impl io::Read,
		progress: &mut dyn FnMut(u64),
	) -> io::Result<u64> {
		let mut sent = 0u64;
		let mut chunk = vec![0; wire::PUT_CHUNK];
		let mut filled = fill(source, &mut chunk)?;
		loop {
			// The source's end is known before the chunk goes, so the last
			// chunk says `done` and an empty source still makes the file.
			let bytes = Bytes::copy_from_slice(&chunk[..filled]);
			let next = if filled == wire::PUT_CHUNK {
				fill(source, &mut chunk)?
			} else {
				0
			};
			let done = next == 0;
			self.put(path, sent, bytes, done, mode)?;
			sent += filled as u64;
			progress(sent);
			if done {
				return Ok(sent);
			}
			filled = next;
		}
	}

	/// Pane `pane`'s screen as `format`, with the extras selected by `what`.
	///
	/// # Errors
	/// When there is no such pane, the daemon does not answer in time or the
	/// connection drops.
	pub fn capture(
		&self,
		pane: u64,
		format: CaptureFormat,
		what: stencil_term::Capture,
	) -> io::Result<String> {
		match self.ask(
			|id| Request::Capture {
				id,
				pane,
				format,
				scrollback: what.scrollback,
				surfaces: what.surfaces,
			},
			Some(QUERY),
		)? {
			Reply::Capture { text, .. } => Ok(text),
			_ => Err(unexpected()),
		}
	}

	/// Waits until pane `pane` meets `until`, at most `timeout` (`None`: as
	/// long as it takes); the program's exit status for [`Until::Exit`].
	///
	/// # Errors
	/// When there is no such pane, it is killed or can no longer meet the
	/// condition, the time runs out or the connection drops.
	pub fn wait(
		&self,
		pane: u64,
		until: Until,
		timeout: Option<Duration>,
	) -> io::Result<Option<i32>> {
		// The daemon answers a wait once the condition is met, so running
		// out of time is the condition still unmet, not a silent daemon.
		match self.ask_within(|id| Request::Wait { id, pane, until }, timeout)? {
			Some(Reply::Waited { status, .. }) => Ok(status),
			Some(_) => Err(unexpected()),
			None => Err(wait_timed_out(pane, until, timeout.unwrap_or_default())),
		}
	}

	/// Runs the browser automation op `json` (see the
	/// [module docs](super#browser-automation)) in a window, waiting at most
	/// `timeout` (`None`: as long as it takes); the answer's JSON, `{"ok": …}`
	/// or `{"error": …}`.
	///
	/// # Errors
	/// When the time runs out or the connection drops.
	pub fn browser(&self, json: &str, timeout: Option<Duration>) -> io::Result<String> {
		match self.ask(|id| Request::Browser { id, json: json.to_owned() }, timeout)? {
			Reply::Browser { json, .. } => Ok(json),
			_ => Err(unexpected()),
		}
	}

	/// Answers the browser op the daemon relayed as call `call`
	/// ([`Update::BrowserCall`]) with `json`.
	pub fn answer_browser(&self, call: u64, json: String) {
		self.shared.send(&Request::BrowserAnswer { call, json });
	}

	/// Tells the daemon this window runs browser ops ([`Request::Browsers`]):
	/// only then does it get [`Update::BrowserCall`]s.
	pub fn offer_browsers(&self) {
		self.shared.send(&Request::Browsers);
	}

	/// Runs the control-protocol command line `line` in the window showing
	/// this client's window key (see the [module docs](super#control-relay)),
	/// as long as it takes; the window's reply line. `tern ctl` calls it.
	///
	/// # Errors
	/// When the daemon refuses it or the connection drops.
	pub fn control(&self, line: &str) -> io::Result<String> {
		match self.ask(|id| Request::Control { id, line: line.to_owned() }, None)? {
			Reply::Control { reply, .. } => Ok(reply),
			_ => Err(unexpected()),
		}
	}

	/// Answers the control line the daemon relayed as call `call`
	/// ([`Update::ControlCall`]) with the reply line `reply`.
	pub fn answer_control(&self, call: u64, reply: String) {
		self.shared.send(&Request::ControlAnswer { call, reply });
	}

	/// Tells the daemon this window runs relayed control lines
	/// ([`Request::Controls`]): only then does it get
	/// [`Update::ControlCall`]s.
	pub fn take_controls(&self) {
		self.shared.send(&Request::Controls);
	}

	/// Tells the daemon this window starts Tern again when a restart asks
	/// ([`Request::Relaunches`]): only then does it get
	/// [`Update::Relaunch`].
	pub fn offer_relaunch(&self) {
		self.shared.send(&Request::Relaunches);
	}

	/// Restarts Tern on this machine as it is installed now
	/// ([`Request::Restart`], `tern restart`): the daemon's windows start
	/// again (those that hang are ended), and the daemon becomes the build
	/// installed where it started from when that changed. Returns once the
	/// daemon answered, after the windows left or [`wire::RESTART_WAIT`]
	/// passed, and, when it hands itself over, once it did (this connection
	/// then closed).
	///
	/// # Errors
	/// When the daemon refuses, cannot hand itself over (saying why), does
	/// not answer or hand over in time, or the connection drops before it
	/// answered.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restart(&self) -> io::Result<Restarted> {
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = flume::unbounded();
		self.shared.answers.lock().insert(id, tx);
		self.shared.send(&Request::Restart { id });
		let outcome = match rx.recv_timeout(wire::RESTART_WAIT + QUERY) {
			Ok(Reply::Restart { windows, failed, kept: Some(why), .. }) => {
				Ok(Restarted { windows, failed, kept: Some(why) })
			},
			// The handover closes the connection; one that failed says why.
			Ok(Reply::Restart { windows, failed, kept: None, .. }) => match rx.recv_timeout(RESTART) {
				Err(RecvTimeoutError::Disconnected) => Ok(Restarted { windows, failed, kept: None }),
				Ok(Reply::Error { error, .. }) => Err(io::Error::other(error)),
				Ok(_) => Err(unexpected()),
				Err(RecvTimeoutError::Timeout) => {
					Err(io::Error::new(io::ErrorKind::TimedOut, "the session daemon did not restart"))
				},
			},
			Ok(Reply::Error { error, .. }) => Err(io::Error::other(error)),
			Ok(_) => Err(unexpected()),
			Err(RecvTimeoutError::Timeout) => {
				Err(io::Error::new(io::ErrorKind::TimedOut, "the session daemon did not answer"))
			},
			Err(RecvTimeoutError::Disconnected) => {
				Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the session daemon went away"))
			},
		};
		self.shared.answers.lock().remove(&id);
		outcome
	}

	/// Asks the daemon to stop for its user, keeping its sessions
	/// ([`Request::Shutdown`]); `confirmed`: the user said yes to a
	/// question that named the programs it ends. What the daemon made of
	/// it ([`wire::Stop`]): it stops (this connection then hears
	/// [`Reply::Quit`] and ends), wants the user asked first, or will not
	/// and says why.
	///
	/// # Errors
	/// When the daemon is older than [`wire::TRAY_LEVEL`], this client is
	/// on another machine, the daemon does not answer, or the connection
	/// drops first.
	pub fn shutdown(&self, confirmed: bool) -> Result<wire::Stop, String> {
		self.serves_tray()?;
		match self.ask(|id| Request::Shutdown { id, confirmed }, Some(QUERY)) {
			Ok(Reply::Shutdown { outcome, .. }) => Ok(outcome),
			Ok(_) => Err(unexpected().to_string()),
			Err(error) => Err(error.to_string()),
		}
	}

	/// Waits for the daemon serving `socket`, which said it stops
	/// ([`Client::shutdown`]), to be gone (`tern daemon stop`): first for
	/// this connection to end, which it does once the windows the daemon
	/// told to quit left or [`wire::RESTART_WAIT`] passed, then for its
	/// socket and lock ([`gone_within`]).
	///
	/// # Errors
	/// When the daemon is still there after that wait and [`STOP`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(in crate::daemon) fn await_stop(&self, socket: &Path) -> Result<(), String> {
		let deadline = Instant::now() + wire::RESTART_WAIT + STOP;
		while !self.quit_requested() && Instant::now() < deadline {
			thread::sleep(Duration::from_millis(10));
		}
		if gone_within(socket, STOP) {
			Ok(())
		} else {
			Err(String::from("the session daemon did not stop"))
		}
	}

	/// Asks the daemon to have a window on its machine show `what`
	/// ([`Request::Show`]): the focused one, else the first, or for a pane
	/// one that holds it. `Ok(false)` when no window is attached there.
	///
	/// # Errors
	/// When the daemon is older than [`wire::TRAY_LEVEL`], refuses (only
	/// its tray and command lines on its machine may ask), does not answer,
	/// or the connection drops first.
	pub fn show(&self, what: wire::Show) -> Result<bool, String> {
		self.serves_tray()?;
		match self.ask(|id| Request::Show { id, what }, Some(QUERY)) {
			Ok(Reply::Shown { window, .. }) => Ok(window),
			Ok(_) => Err(unexpected().to_string()),
			Err(error) => Err(error.to_string()),
		}
	}

	/// Stops the daemon as a stop signal would ([`Request::Stop`]: its
	/// programs end, its state stays for the next one) and waits up to
	/// `within` for it to let go of `socket`, the one it serves. Whether it
	/// did. A daemon heeds only a local window's.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn stop(&self, socket: &Path, within: Duration) -> bool {
		self.shared.send(&Request::Stop);
		gone_within(socket, within)
	}

	/// Whether the daemon told this client to quit ([`Reply::Quit`]) or a
	/// local connection to it ended: a tray exits on either. The wake
	/// ([`Client::set_wake`]) fires as it turns true, and a summary feed
	/// ([`Client::attend`]) ends.
	pub fn quit_requested(&self) -> bool {
		self.shared.quit.load(Ordering::Relaxed)
	}

	/// Whether the daemon is of [`wire::TRAY_LEVEL`]: an older one would
	/// never answer a tray's questions.
	fn serves_tray(&self) -> Result<(), String> {
		if self.shared.level.load(Ordering::Relaxed) < wire::TRAY_LEVEL {
			return Err(String::from(
				"the session daemon is an older Tern's: restart it (Restart session daemon) first",
			));
		}
		Ok(())
	}

	/// Sends pane `pane`'s lens block `block` the event `event` (JSON) from
	/// its native surface; the new view arrives as [`Update::LensView`].
	pub fn block_event(&self, pane: u64, block: u32, event: String) {
		self
			.shared
			.send(&Request::BlockEvent { pane, block, event });
	}

	/// Whether the daemon (as its last welcome said) hands a click on a
	/// widget card's button to its plugins ([`wire::WIDGET_ACTION_LEVEL`]).
	pub fn runs_widget_actions(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::WIDGET_ACTION_LEVEL
	}

	/// Hands `action`, a click on a button of plugin `plugin`'s widget card,
	/// to the plugin's host half ([`Request::WidgetAction`]); nothing to a
	/// daemon that predates it ([`Self::runs_widget_actions`]).
	pub fn widget_action(&self, plugin: &str, action: stencil_plugins::widget::WidgetAction) {
		if !self.runs_widget_actions() {
			return;
		}
		self.shared.send(&Request::WidgetAction {
			plugin: plugin.to_owned(),
			widget: action.widget,
			row:    action.row,
			act:    action.act,
		});
	}

	/// Asks the daemon to reload every plugin ([`Request::PluginReload`]);
	/// the new catalog arrives as [`Update::Plugins`].
	pub fn reload_plugins(&self) {
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		self
			.shared
			.send(&Request::PluginReload { id, plugin: String::new() });
	}

	/// Asks the daemon to reload plugin `plugin`, or every plugin when it is
	/// empty ([`Request::PluginReload`]), and waits at most `timeout` for
	/// the new catalog (JSON).
	///
	/// # Errors
	/// When the time runs out or the connection drops.
	pub fn reload_plugins_and_wait(&self, plugin: &str, timeout: Duration) -> io::Result<String> {
		let plugin = plugin.to_owned();
		match self.ask(|id| Request::PluginReload { id, plugin }, Some(timeout))? {
			Reply::Plugins { catalog, .. } => Ok(catalog),
			_ => Err(unexpected()),
		}
	}

	/// Tells the daemon this window takes relayed opens ([`Request::Opens`]):
	/// only then does it get [`Update::OpenCall`]s.
	pub fn take_opens(&self) {
		self.shared.send(&Request::Opens);
	}

	/// Answers the open the daemon relayed as call `call`
	/// ([`Update::OpenCall`]) with `reply` (`open::Reply` JSON).
	pub fn answer_open(&self, call: u64, reply: String) {
		self.shared.send(&Request::OpenAnswer { call, reply });
	}

	/// Has the daemon relay the open `request` (`open::Request` JSON) to a
	/// window that takes opens ([`Request::Open`]); its answers arrive on
	/// the returned [`RelayedOpen`].
	pub fn relay_open(&self, request: String) -> RelayedOpen {
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = flume::unbounded();
		self.shared.answers.lock().insert(id, tx);
		self.shared.send(&Request::Open { id, request });
		RelayedOpen { id, rx, shared: Arc::clone(&self.shared) }
	}

	/// Whether `other` is this very connection (clones share it).
	pub fn same(&self, other: &Self) -> bool {
		Arc::ptr_eq(&self.shared, &other.shared)
	}

	/// Subscribes to `events` (replacing an earlier subscription); they
	/// arrive on the feed, which ends the subscription when dropped.
	pub fn subscribe(&self, events: Events) -> EventFeed {
		let (tx, rx) = flume::unbounded();
		*self.shared.feed.lock() = Some((events, tx));
		self.shared.send(&Request::Subscribe { events });
		EventFeed(rx)
	}

	/// Follows what the daemon's panes ask of their user
	/// ([`Request::Attention`]): how they stand now, then each change,
	/// arrive on the feed (replacing an earlier one), which ends the
	/// subscription when dropped. `None` (nothing sent) from a daemon older
	/// than [`wire::ATTENTION_LEVEL`], which would never answer.
	pub fn attend(&self) -> Option<AttentionFeed> {
		if self.shared.level.load(Ordering::Relaxed) < wire::ATTENTION_LEVEL {
			return None;
		}
		let (tx, rx) = flume::unbounded();
		*self.shared.attention.lock() = Some(tx);
		self.shared.send(&Request::Attention { on: true });
		Some(AttentionFeed(rx))
	}

	/// Whether the daemon (as its last welcome said) takes a phone's push
	/// grant and heeds its presence ([`Client::push_grant`],
	/// [`Client::presence`]).
	pub fn pushes(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::PUSH_LEVEL
	}

	/// Whether the daemon (as its last welcome said) posts its host's
	/// activity for a grant that asks for it ([`wire::PushGrant::activity`]):
	/// an older one would keep the grant and never post.
	pub fn activities(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::ACTIVITY_LEVEL
	}

	/// Whether the daemon (as its last welcome said) lists a pane to the
	/// windows of the key whose structure takes it from another key, and
	/// no more to the other's ([`wire::HANDOFF_LEVEL`]): only then may a
	/// window of this process hand a pane to another
	/// (`session::Session::release_pane`), whose screen would never come
	/// from an older one.
	pub fn hands_off(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::HANDOFF_LEVEL
	}

	/// Hands the host `grant` ([`Request::PushGrant`]), with which its
	/// daemon pushes what its panes ask of their user to this phone while
	/// nobody looks, replacing an earlier grant of the same id. Waits for
	/// the daemon's answer (ten seconds at most), so never call it on a UI
	/// thread.
	///
	/// # Errors
	/// Why the host does not keep it: its daemon is older than
	/// [`wire::PUSH_LEVEL`] (nothing is sent), refuses the grant (this
	/// connection is not a remote one, the grant is malformed, the host
	/// cannot store it), does not answer in time, or the connection drops.
	pub fn push_grant(&self, grant: PushGrant) -> Result<(), String> {
		if !self.pushes() {
			return Err(String::from("this host's Tern is too old to send notifications"));
		}
		match self.ask(|id| Request::PushGrant { id, grant }, Some(QUERY)) {
			Ok(Reply::PushGrant { error: None, .. }) => Ok(()),
			Ok(Reply::PushGrant { error: Some(error), .. }) => Err(error),
			Ok(_) => Err(unexpected().to_string()),
			Err(error) => Err(error.to_string()),
		}
	}

	/// Tells the host to forget grant `grant` (its id at the gateway) and
	/// push with it no more ([`Request::PushRevoke`]). Nothing is sent to a
	/// daemon older than [`wire::PUSH_LEVEL`], which holds none.
	pub fn push_revoke(&self, grant: &str) {
		if self.pushes() {
			self
				.shared
				.send(&Request::PushRevoke { grant: grant.to_owned() });
		}
	}

	/// Tells the host whether this phone's app is in front
	/// ([`Request::Presence`]): one that left looks at nothing, so the host
	/// pushes what its panes ask instead of waiting for it to answer.
	/// A link that reconnects says it again by itself. Nothing is sent to a
	/// daemon older than [`wire::PUSH_LEVEL`].
	pub fn presence(&self, active: bool) {
		#[cfg(not(target_arch = "wasm32"))]
		self.shared.away.store(!active, Ordering::Relaxed);
		if self.pushes() {
			self.shared.send(&Request::Presence { active });
		}
	}

	/// Asks the daemon the question `request` builds for a fresh id and
	/// waits at most `timeout` for its answer.
	///
	/// # Errors
	/// When the daemon answers with an error, the time runs out or the
	/// connection drops.
	fn ask(
		&self,
		request: impl FnOnce(u64) -> Request,
		timeout: Option<Duration>,
	) -> io::Result<Reply> {
		self.ask_within(request, timeout)?.ok_or_else(|| {
			tracing::warn!("daemon request timed out");
			io::Error::new(io::ErrorKind::TimedOut, "the session daemon did not answer")
		})
	}

	/// [`Self::ask`], `None` when the time runs out.
	///
	/// # Errors
	/// When the daemon answers with an error or the connection drops.
	fn ask_within(
		&self,
		request: impl FnOnce(u64) -> Request,
		timeout: Option<Duration>,
	) -> io::Result<Option<Reply>> {
		let _span = tracing::debug_span!("daemon_round_trip").entered();
		if !self.shared.transport.answers() {
			return Err(io::Error::new(
				io::ErrorKind::Unsupported,
				"a replayed recording answers nothing",
			));
		}
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = flume::unbounded();
		self.shared.answers.lock().insert(id, tx);
		self.shared.send(&request(id));
		let answer = match timeout {
			Some(timeout) => rx.recv_timeout(timeout),
			None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
		};
		self.shared.answers.lock().remove(&id);
		match answer {
			Ok(Reply::Error { error, .. }) => Err(io::Error::other(error)),
			Ok(reply) => Ok(Some(reply)),
			Err(RecvTimeoutError::Timeout) => Ok(None),
			Err(_) => {
				Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the session daemon went away"))
			},
		}
	}

	/// Publishes the structure (JSON) for the daemon to keep and relay.
	pub fn publish(&self, json: String) {
		self.shared.send(&Request::Layout(json));
	}

	/// Whether the daemon (as its last welcome said) takes a structure only
	/// over the one it was edited from ([`Client::swap_layout`],
	/// [`wire::SWAP_LEVEL`]); a replayed recording, which answers nothing,
	/// never does.
	pub fn swaps_layouts(&self) -> bool {
		self.shared.transport.answers()
			&& self.shared.level.load(Ordering::Relaxed) >= wire::SWAP_LEVEL
	}

	/// Publishes structure `json`, edited from the one the daemon had at
	/// revision `base` ([`Inspect::revision`]), as [`Client::publish`]
	/// does, only while the daemon still has that one
	/// ([`Request::SwapLayout`]): its revision now, `None` when another
	/// client's came in since and nothing changed.
	///
	/// # Errors
	/// When the daemon does not answer in time or the connection drops.
	pub fn swap_layout(&self, base: u64, json: String) -> io::Result<Option<u64>> {
		match self.ask(|id| Request::SwapLayout { id, base, json }, Some(QUERY))? {
			Reply::LayoutSwapped { swapped: true, revision, .. } => Ok(Some(revision)),
			Reply::LayoutSwapped { swapped: false, .. } => Ok(None),
			_ => Err(unexpected()),
		}
	}

	/// A window's [`Client::swap_layout`] that does not wait: publishes
	/// structure `json`, edited from the one of revision `base`, and
	/// returns its id; the answer comes among the updates
	/// ([`Update::LayoutSwapped`]).
	pub fn publish_over(&self, base: u64, json: String) -> u64 {
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		self.shared.send(&Request::SwapLayout { id, base, json });
		id
	}

	/// Gives every program these colors.
	pub fn theme(&self, theme: stencil_term::Theme) {
		self.shared.send(&Request::Theme(Box::new(theme)));
	}

	/// Tells the daemon's screens what to answer a surface `hello` with,
	/// and whether to divert commands into lens blocks; the screens this
	/// connection hands out from now on ([`Client::spawn`],
	/// [`Client::take_terminal`]) follow the same settings.
	pub fn surfaces(&self, env: stencil_term::SurfaceEnv) {
		*self.shared.surfaces.lock() = env;
		let stencil_term::SurfaceEnv {
			enabled,
			dark,
			reduce_motion,
			hour12,
			lenses,
			complete,
			fold_lines,
			no_tray,
		} = env;
		self.shared.send(&Request::Surfaces {
			enabled,
			dark,
			reduce_motion,
			lenses,
			complete,
			hour12,
			fold_lines,
			no_tray,
		});
	}

	/// Has every pane of the daemon leave the built-in lenses `off` names
	/// off, its running ones included.
	pub fn lenses(&self, off: Vec<String>) {
		self.shared.send(&Request::Lenses { off });
	}

	/// Says whether shells draw native prompt bars (the window's setting):
	/// off, the daemon forks a shell without its prompt.
	pub fn native_prompt(&self, on: bool) {
		self.shared.send(&Request::NativePrompt(on));
	}

	/// Asks for the daemon's machine's host preferences
	/// ([`crate::settings::side`]), after applying `patch` (JSON,
	/// `settings.json`'s shape) when given; they arrive as
	/// [`Update::HostSettings`]. False (nothing sent) when the daemon is
	/// older than [`wire::HOST_SETTINGS_LEVEL`].
	pub fn host_settings(&self, patch: Option<String>) -> bool {
		let runs = self.shared.level.load(Ordering::Relaxed) >= wire::HOST_SETTINGS_LEVEL;
		if runs {
			self.shared.send(&Request::HostSettings { patch });
		}
		runs
	}

	/// Asks for the hosts the daemon's machine saved and shares; they
	/// arrive as [`Update::SharedHosts`]. False (nothing sent) when the
	/// daemon is older than [`wire::SHARED_HOSTS_LEVEL`].
	pub fn shared_hosts(&self) -> bool {
		let runs = self.shared.level.load(Ordering::Relaxed) >= wire::SHARED_HOSTS_LEVEL;
		if runs {
			self.shared.send(&Request::SharedHosts);
		}
		runs
	}

	/// Has every pane of the daemon keep at most `lines` lines of
	/// scrollback, those started later too.
	pub fn scrollback(&self, lines: usize) {
		let lines = u64::try_from(lines).unwrap_or(u64::MAX);
		self.shared.send(&Request::Scrollback { lines });
	}

	/// The window gained or lost focus; gaining it makes its sizes apply.
	pub fn focus(&self, focused: bool) {
		let was = self.shared.focused.swap(focused, Ordering::Relaxed);
		if focused && !was {
			self.shared.claim_sizes();
		}
	}

	/// The user typed or pressed in this focused window: its sizes apply
	/// again, which the daemon gives the programs from the sizes it last
	/// sent (another window, or a phone, may have taken them while this
	/// one kept its focus). Nothing for a window without focus, whose next
	/// [`Self::focus`] claims them.
	pub fn acted(&self) {
		if self.shared.focused() {
			self.shared.send(&Request::Focus);
		}
	}

	/// Takes what arrived for the UI thread.
	pub fn updates(&self) -> Vec<Update> {
		std::mem::take(&mut *self.shared.updates.lock())
	}

	/// What the remote host's Tern service said it is when the link last
	/// logged in (a service too old to say reads as
	/// [`Service::default`](crate::daemon::remote::Service)); `None` for a
	/// daemon on this machine.
	pub fn service(&self) -> Option<crate::daemon::remote::Service> {
		self.shared.service.lock().clone()
	}

	/// The proxy on this machine through which pages load from this
	/// client's remote host (started the first time; it lives as long as
	/// the link, through reconnects): `None` for a daemon on this machine,
	/// or while the host's service does not forward connections for this
	/// login (its access policy, or a Tern before forwarding).
	#[cfg(not(target_arch = "wasm32"))]
	pub fn page_proxy(&self) -> Option<crate::daemon::remote::PageProxy> {
		if !self.service().is_some_and(|service| service.forward) {
			return None;
		}
		self.shared.transport.page_proxy()
	}

	/// The smoothed round-trip time to a daemon on another machine (for
	/// predictive echo); `None` for the local one.
	pub fn rtt(&self) -> Option<Duration> {
		self.shared.transport.rtt()
	}

	/// Has a network link that is [`LinkState::Stalled`] or
	/// [`LinkState::Reconnecting`] connect afresh now: a stalled connection
	/// is dropped, and a reconnect's wait between attempts ends, its count
	/// starting over. Nothing for a connected link or a local daemon.
	pub fn reconnect(&self) {
		self.shared.transport.reconnect();
	}

	/// Holds what is typed into this connection's panes (`on`) while its
	/// link is lost, instead of queueing it unseen: [`Self::held_keys`]
	/// counts it and [`Self::drop_held`] forgets it. Holding no longer, the
	/// link is back: what was held goes out in the order it was typed.
	pub fn hold_input(&self, on: bool) {
		let out = {
			let mut held = self.shared.held.lock();
			held.on = on;
			if on {
				return;
			}
			std::mem::take(&mut held.panes)
		};
		for (pane, bytes, _) in out {
			self
				.shared
				.send(&Request::Input { pane, bytes: Bytes::from(bytes) });
		}
	}

	/// How many keys (writes) are held for pane `pane`'s program.
	pub fn held_keys(&self, pane: u64) -> u32 {
		self
			.shared
			.held
			.lock()
			.panes
			.iter()
			.find(|(p, ..)| *p == pane)
			.map_or(0, |(.., keys)| *keys)
	}

	/// Forgets what was held for pane `pane`'s program: it never goes out.
	pub fn drop_held(&self, pane: u64) {
		self.shared.held.lock().panes.retain(|(p, ..)| *p != pane);
	}

	/// Has a network link whose app just came back to the front (an
	/// iPhone's or iPad's, which slept meanwhile, its clocks with it) make
	/// sure its connection still answers: one the host hung up on reconnects
	/// within seconds instead of after its idle timeout, and a reconnect's
	/// wait between attempts ends. Nothing for a local daemon.
	pub fn check_link(&self) {
		self.shared.transport.check();
	}

	/// Starts listing `path` on the daemon's machine (`~` is its user's
	/// home): its children or the tree below it, directories only with
	/// `dirs_only`. Batches arrive in the background and wake the window;
	/// dropping the [`Listing`] cancels it.
	pub fn list_dir(&self, path: &str, depth: Depth, dirs_only: bool) -> Listing {
		let id = self.shared.next_listing.fetch_add(1, Ordering::Relaxed);
		let listed = Arc::new(Mutex::new(Listed::default()));
		self.shared.listings.lock().insert(id, Arc::clone(&listed));
		self
			.shared
			.send(&Request::ListDir { id, path: path.to_owned(), depth, dirs_only });
		Listing { id, listed, shared: Arc::clone(&self.shared) }
	}

	/// A Files tree session on the daemon's machine: its engine starts with
	/// the first request, its events arrive in the background and wake the
	/// window; dropping it ends the engine.
	pub fn fs_session(&self) -> FsSession {
		let id = self.shared.next_tree.fetch_add(1, Ordering::Relaxed);
		let tree = Arc::new(Tree::default());
		self.shared.trees.lock().insert(id, Arc::clone(&tree));
		FsSession { id, tree, shared: Arc::clone(&self.shared) }
	}

	/// The daemon's machine, host `host` (its name, for "too old" answers),
	/// as a git host: its finds and repository engines run there (a daemon
	/// of level [`super::wire::GIT_LEVEL`] or later), and its omp answers AI
	/// help ([`GitLink::gateway`]).
	pub fn git_link(&self, host: &str) -> GitLink {
		let line = self.shared.git_line();
		*line.conn.lock() = Arc::downgrade(&self.shared);
		let omp = self
			.runs_omp()
			.then(|| Arc::new(Mutex::new(self.omp_session())));
		GitLink { line, host: Arc::from(host), omp }
	}

	/// A screen sharing session with the daemon's machine: it shares
	/// nothing until [`ScreenSession::send`] sends
	/// [`screen::Request::Open`]; frames decode into its
	/// [`ScreenSession::mirror`] in the background and every reply wakes the
	/// window; dropping it ends the session.
	pub fn screen_session(&self) -> ScreenSession {
		let id = self.shared.next_screen.fetch_add(1, Ordering::Relaxed);
		let shown = Arc::new(Shown::default());
		self.shared.screens.lock().insert(id, Arc::clone(&shown));
		ScreenSession { id, shown, shared: Arc::clone(&self.shared) }
	}

	/// The daemon's machine's processes, sampled there: nothing is sampled
	/// until [`ProcsSession::run`] says so; dropping it ends the session.
	pub fn procs_session(&self) -> ProcsSession {
		ProcsSession { link: ProcsLink::open(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) samples its machine's
	/// processes for a window ([`Client::procs_session`]).
	pub fn runs_procs(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::PROCS_LEVEL
	}

	/// The daemon's machine's vital signs, sampled there for the widget
	/// bar's meters: nothing is sampled until [`VitalsSession::run`] says
	/// so; dropping it ends the session.
	pub fn vitals_session(&self) -> VitalsSession {
		VitalsSession { link: ProcsLink::open(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) samples its machine's
	/// vital signs for a window ([`Client::vitals_session`]).
	pub fn runs_vitals(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::VITALS_LEVEL
	}

	/// Whether the daemon (as its last welcome said) writes files a window
	/// sends ([`Client::put`], [`Client::upload`]).
	pub fn takes_put(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::PUT
	}

	/// A session following one of the daemon's profile recordings: it
	/// starts one ([`ProfileSession::record`]) or follows another window's
	/// ([`ProfileSession::watch`]); dropping it stops following.
	pub fn profile_session(&self) -> ProfileSession {
		let id = self.shared.next_profile.fetch_add(1, Ordering::Relaxed);
		let followed = Arc::new(Followed::default());
		self
			.shared
			.profiles
			.lock()
			.insert(id, Arc::clone(&followed));
		ProfileSession { id, followed, shared: Arc::clone(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) records profiles for a
	/// window ([`Client::profile_session`]).
	pub fn runs_profiles(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::PROFILE_LEVEL
	}

	/// Whether the daemon (as its last welcome said) runs omp sessions'
	/// gateway posts ([`Client::omp_session`]).
	pub fn runs_omp(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::OMP_LEVEL
	}

	/// Whether the daemon (as its last welcome said) hosts Carly for a
	/// window ([`OmpSession::agent`]).
	pub fn runs_carly(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::CARLY_LEVEL
	}

	/// Whether the daemon (as its last welcome said) runs notebook kernels
	/// for a window ([`Client::notebook_session`]).
	pub fn runs_notebooks(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::NOTEBOOK_LEVEL
	}

	/// Makes the daemon look as old as `level` says (tests of what a window
	/// shows for an older host).
	#[cfg(test)]
	pub(crate) fn pretend_level(&self, level: u32) {
		self.shared.level.store(level, Ordering::Relaxed);
	}

	/// A session for block `block`'s kernel on the daemon's machine: nothing
	/// runs there until it starts one or attaches to a parked one; replies
	/// wake the window; dropping it sends `Close`.
	pub fn notebook_session(&self, block: u64) -> NotebookSession {
		let id = self.shared.next_notebook.fetch_add(1, Ordering::Relaxed);
		let track = Arc::new(NotebookTrack::new(block));
		self.shared.notebooks.lock().insert(id, Arc::clone(&track));
		NotebookSession { link: Mutex::new((id, Arc::clone(&self.shared))), track }
	}

	/// Whether the daemon (as its last welcome said) runs SQLite sessions
	/// ([`Client::sqlite_session`]).
	pub fn runs_sqlite(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::SQLITE_LEVEL
	}

	/// Whether the daemon starts panes under their tab's resource ceilings
	/// ([`wire::LIMITS_LEVEL`]): an older one would start them unconfined.
	pub fn runs_limits(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::LIMITS_LEVEL
	}

	/// The daemon's machine as its welcome said: the most a tab's resource
	/// ceilings can be there; `None` from a daemon before
	/// [`wire::LIMITS_LEVEL`].
	pub fn room(&self) -> Option<Room> {
		*self.shared.room.lock()
	}

	/// A session for block `block`'s database on the daemon's machine:
	/// nothing runs there until its [`Op::Open`]; replies wake the window;
	/// dropping it sends `Close`.
	///
	/// [`Op::Open`]: stencil_db::sqlite::ops::Op::Open
	pub fn sqlite_session(&self, block: u64) -> SqliteSession {
		let id = self.shared.next_sqlite.fetch_add(1, Ordering::Relaxed);
		let track = Arc::new(SqliteTrack::new(block));
		self.shared.sqlites.lock().insert(id, Arc::clone(&track));
		SqliteSession { link: Mutex::new((id, Arc::clone(&self.shared))), track }
	}

	/// A session for the daemon machine's omp: nothing runs there until a
	/// post or a hosted Carly's open; answers wake the window; dropping it
	/// sends `Close`.
	pub fn omp_session(&self) -> OmpSession {
		let id = self.shared.next_omp.fetch_add(1, Ordering::Relaxed);
		let inbox = Arc::new(OmpInbox::default());
		self.shared.omps.lock().insert(id, Arc::clone(&inbox));
		OmpSession { id, inbox, shared: Arc::clone(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) runs git sessions
	/// ([`Client::git_link`]).
	pub fn runs_git(&self) -> bool {
		self.shared.runs_git()
	}

	/// Whether the daemon (as its last welcome said) creates repositories,
	/// fetches avatars and reads AI staging units for git sessions.
	pub fn runs_git_host(&self) -> bool {
		self.shared.runs_git_host()
	}

	/// Routes the daemon's file hub replies, and news of the link dropping,
	/// coming back or going for good, to `sink` (`None`: nobody listens).
	pub fn set_files(&self, sink: Option<crate::files::client::LinkSink>) {
		*self.shared.files.lock() = sink;
	}

	/// Sends the daemon's file hub `request`.
	pub fn file(&self, request: crate::files::wire::Request) {
		self.shared.send(&Request::File(request));
	}

	/// Whether the daemon's file hub (as its last welcome said) searches
	/// projects ([`wire::SEARCH_LEVEL`]).
	pub fn runs_search(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::SEARCH_LEVEL
	}

	/// Whether the daemon (as its last welcome said) keeps canvases
	/// ([`Client::canvas`]).
	pub fn runs_canvases(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::CANVAS_LEVEL
	}

	/// Routes the daemon's canvas hub replies, and news of the link
	/// dropping, coming back or going for good, to `sink` (`None`: nobody
	/// listens).
	pub fn set_canvases(&self, sink: Option<crate::canvas::client::LinkSink>) {
		*self.shared.canvases.lock() = sink;
	}

	/// Sends the daemon's canvas hub `request`.
	pub fn canvas(&self, request: crate::canvas::wire::Request) {
		self.shared.send(&Request::Canvas(request));
	}

	/// Disconnects; the daemon keeps every program running (a window's
	/// connections also end as its process exits). Over this machine's
	/// socket, dropping every clone does not disconnect: its reader thread
	/// holds the connection open.
	pub fn detach(self) {
		self.shared.transport.close();
	}
}

/// A wait for block `pane` to meet `until` that ran out of `after`
/// ([`io::ErrorKind::TimedOut`]): the condition still unmet, which the
/// daemon only answers once it is met.
pub fn wait_timed_out(pane: u64, until: Until, after: Duration) -> io::Error {
	let what = match until {
		Until::Exit => String::from("exit"),
		Until::Prompt => String::from("show its prompt"),
		Until::Idle(ms) => format!("go {ms} ms without output"),
	};
	io::Error::new(
		io::ErrorKind::TimedOut,
		format!("timed out after {after:?} waiting for block {pane} to {what}"),
	)
}

/// An answer of another kind than the question's.
fn unexpected() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, "the session daemon answered another question")
}

/// The answers to a [`Client::relay_open`], as the window sends them;
/// dropping it stops listening.
pub struct RelayedOpen {
	/// The request's id.
	id:     u64,
	/// Where its answers arrive.
	rx:     Receiver<Reply>,
	/// The connection, to forget the call on drop.
	shared: Arc<Shared>,
}

impl RelayedOpen {
	/// The next answer (`open::Reply` JSON, or `{"unrouted":true}` when no
	/// window takes opens), waiting as long as it takes; `None` once the
	/// connection is gone or the daemon refused the request.
	pub fn recv(&self) -> Option<String> {
		match self.rx.recv().ok()? {
			Reply::Open { reply, .. } => Some(reply),
			Reply::Error { error, .. } => {
				tracing::warn!(error = %error, "the daemon refused a relayed open");
				None
			},
			_ => None,
		}
	}
}

impl Drop for RelayedOpen {
	fn drop(&mut self) {
		self.shared.answers.lock().remove(&self.id);
	}
}

/// The events a [`Client::subscribe`] asked for, as they arrive; dropping
/// it ends the subscription.
#[derive(Debug)]
pub struct EventFeed(Receiver<Event>);

impl EventFeed {
	/// The next event, waiting at most `timeout`; `None` when none came in
	/// time or the connection is gone.
	pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
		self.0.recv_timeout(timeout).ok()
	}

	/// The next event, waiting as long as it takes; `None` once the
	/// connection is gone.
	pub fn recv(&self) -> Option<Event> {
		self.0.recv().ok()
	}

	/// The next event without blocking the caller's runtime thread.
	pub async fn recv_async(&self) -> Option<Event> {
		self.0.recv_async().await.ok()
	}

	/// The events that arrived, without waiting.
	pub fn drain(&self) -> Vec<Event> {
		let mut events = Vec::new();
		while let Ok(event) = self.0.try_recv() {
			events.push(event);
		}
		events
	}
}

/// What the daemon's panes ask of their user, as a [`Client::attend`]
/// follows it: the daemon's summaries as they arrive; dropping it ends the
/// subscription.
#[derive(Debug)]
pub struct AttentionFeed(Receiver<Summary>);

impl AttentionFeed {
	/// The next summary, waiting at most `timeout`; `None` when none came
	/// in time or the connection is gone.
	pub fn recv_timeout(&self, timeout: Duration) -> Option<Summary> {
		self.0.recv_timeout(timeout).ok()
	}

	/// The next summary, waiting as long as it takes; `None` once the
	/// connection is gone.
	pub fn recv(&self) -> Option<Summary> {
		self.0.recv().ok()
	}

	/// The next summary without blocking the caller's runtime thread.
	pub async fn recv_async(&self) -> Option<Summary> {
		self.0.recv_async().await.ok()
	}

	/// The newest summary that arrived, without waiting: each says how
	/// every pane stands, so the ones before it are spent.
	pub fn latest(&self) -> Option<Summary> {
		self.0.try_iter().last()
	}
}

/// A directory listing in progress ([`Client::list_dir`]); dropping it
/// before it is done cancels it.
#[derive(Debug)]
pub struct Listing {
	/// Its id on the connection.
	id:     u64,
	/// What arrived.
	listed: Arc<Mutex<Listed>>,
	/// The connection, to cancel.
	shared: Arc<Shared>,
}

impl Listing {
	/// Takes the entries that arrived since the last call, and whether the
	/// listing is complete (as `browse::Walk::drain`).
	pub fn drain(&self) -> (Vec<Entry>, bool) {
		let mut listed = self.listed.lock();
		(std::mem::take(&mut listed.entries), listed.done)
	}

	/// The absolute directory listed, once the daemon answered.
	pub fn root(&self) -> Option<String> {
		self.listed.lock().root.clone()
	}

	/// Why the listing failed (not a directory, unreadable, the connection
	/// dropped).
	pub fn error(&self) -> Option<String> {
		self.listed.lock().error.clone()
	}
}

impl Drop for Listing {
	fn drop(&mut self) {
		if self.listed.lock().done {
			return;
		}
		if self.shared.listings.lock().remove(&self.id).is_some() {
			self.shared.send(&Request::CancelList { id: self.id });
		}
	}
}

/// A Files tree session on the daemon's machine ([`Client::fs_session`]).
///
/// [`fs::Request`]s go to its engine there, [`fs::Event`]s come back. A
/// network link that reconnects re-sends the last [`fs::Request::Open`], so
/// [`fs::Event::Opened`] arrives again; once the connection is gone for good
/// requests go nowhere and nothing arrives ([`FsSession::reattach`] moves
/// the session to the next connection). Dropping it ends the engine.
#[derive(Debug)]
pub struct FsSession {
	/// Its id on the connection.
	id:     u64,
	/// Its events and last open.
	tree:   Arc<Tree>,
	/// The connection.
	shared: Arc<Shared>,
}

impl FsSession {
	/// Sends `request` to the engine.
	pub fn send(&self, request: fs::Request) {
		match request {
			fs::Request::Open { .. } => *self.tree.open.lock() = Some(request.clone()),
			fs::Request::Resolve { .. } => *self.tree.resolve.lock() = Some(request.clone()),
			fs::Request::Close => *self.tree.open.lock() = None,
			_ => {},
		}
		self.shared.send(&Request::Fs { id: self.id, request });
	}

	/// The next event that arrived, if any.
	pub fn try_recv(&self) -> Option<fs::Event> {
		self.tree.events.lock().pop_front()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last
	/// [`fs::Request::Open`] goes out again, so [`fs::Event::Opened`]
	/// arrives as after the first, and so does a [`fs::Request::Resolve`]
	/// still unanswered. Whether it moved.
	pub fn reattach(&mut self, client: &Client) -> bool {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return false;
		}
		self.shared.trees.lock().remove(&self.id);
		self.id = client.shared.next_tree.fetch_add(1, Ordering::Relaxed);
		self.shared = Arc::clone(&client.shared);
		self
			.shared
			.trees
			.lock()
			.insert(self.id, Arc::clone(&self.tree));
		for request in self.tree.replay() {
			self.shared.send(&Request::Fs { id: self.id, request });
		}
		true
	}
}

/// A daemon's machine as a git host ([`Client::git_link`]).
#[derive(Clone, Debug)]
pub struct GitLink {
	/// The window's git sessions with the daemon.
	line: Arc<GitLine>,
	/// The host's name, for "too old" answers.
	host: Arc<str>,
	/// The daemon's omp, AI help's gateway (none below
	/// [`wire::OMP_LEVEL`]).
	omp:  Option<Arc<Mutex<OmpSession>>>,
}

impl GitLink {
	/// Moves every git session (and the AI gateway's omp session) to
	/// `client`, a new connection to the same daemon: opens, unanswered
	/// reads, finds and avatar asks go out again; creates and operations in
	/// flight fail (one may have run). Whether it moved: not when the
	/// daemon reached runs no git now, or its omp sessions changed (another
	/// build), when a new link replaces it.
	pub fn reattach(&self, client: &Client) -> bool {
		if !client.runs_git() || self.omp.is_some() != client.runs_omp() {
			return false;
		}
		let shared = &client.shared;
		if Arc::ptr_eq(&self.line, &shared.git_line()) {
			return true;
		}
		tracing::debug!(host = %self.host, "git sessions move to the new connection");
		self.line.end();
		let before = std::mem::replace(&mut *self.line.conn.lock(), Arc::downgrade(shared));
		// The connection it leaves keeps a line of its own: its late news
		// reach nothing.
		if let Some(before) = before.upgrade()
			&& !Arc::ptr_eq(&before, shared)
		{
			*before.git.lock() = Arc::new(GitLine::new());
		}
		*shared.git.lock() = Arc::clone(&self.line);
		self.line.reopen(shared);
		if let Some(omp) = &self.omp {
			omp.lock().reattach(client);
		}
		true
	}

	/// Host's omp as an AI gateway; `Err` when its daemon is too old to run
	/// omp sessions.
	pub fn gateway(&self) -> Result<Box<dyn stencil_git::ai::Gateway>, String> {
		let Some(session) = &self.omp else {
			return Err(git_too_old(&self.host, "use AI help there"));
		};
		Ok(Box::new(OmpGateway { session: Arc::clone(session), host: Arc::clone(&self.host) }))
	}
}

impl stencil_git::repos::Link for GitLink {
	fn find(&self, dir: &Path, config: &stencil_git::GitConfig, done: GitFound) {
		let id = self.line.id();
		let dir = stencil_files::proto::path_string(dir);
		let request = super::git::GitRequest::Find { dir, config: config.clone() };
		let down = self.line.down.lock();
		self.line.finds.lock().insert(id, (request.clone(), done));
		// While the link is down the reopen asks.
		if !*down {
			self.line.send(id, &request);
		}
	}

	fn open(
		&self,
		root: &Path,
		config: stencil_git::GitConfig,
	) -> Box<dyn stencil_git::worker::Engine> {
		let id = self.line.id();
		let track = Arc::new(GitTrack {
			events: Mutex::new(VecDeque::new()),
			root:   stencil_files::proto::path_string(root),
			host:   Arc::clone(&self.host),
			config: Mutex::new(config),
			limit:  Mutex::new(stencil_git::worker::DEFAULT_LIMIT),
			opened: Mutex::new(None),
			ops:    Mutex::new(HashMap::new()),
			reads:  Mutex::new(std::collections::BTreeMap::new()),
		});
		self.line.tracks.lock().insert(id, Arc::clone(&track));
		Box::new(GitSession { id, track, next: AtomicU64::new(0), line: Arc::clone(&self.line) })
	}

	/// Below [`super::wire::GIT_HOST_LEVEL`] answers "too old" without
	/// sending; a create in flight when the link drops fails (it may have
	/// run), it is never asked again.
	fn create(
		&self,
		how: stencil_git::repos::Create,
		config: &stencil_git::GitConfig,
		done: GitFound,
	) {
		let down = self.line.down.lock();
		if *down {
			drop(down);
			done(Err(GIT_LOST.to_owned()));
			return;
		}
		if !self.line.runs_host() {
			drop(down);
			done(Err(git_too_old(&self.host, "create repositories there")));
			return;
		}
		let id = self.line.id();
		self.line.creates.lock().insert(id, done);
		let request = super::git::GitRequest::Create { how: how.into(), config: config.clone() };
		self.line.send(id, &request);
	}

	/// Below [`super::wire::GIT_HOST_LEVEL`] asks nothing (the discs keep
	/// their initials); each `(email, github)` is asked once, again after a
	/// reconnect until its picture arrived.
	fn avatar(&self, email: &str, github: Option<(String, String)>) {
		if email.trim().is_empty() {
			return;
		}
		let down = self.line.down.lock();
		let mut avatars = self.line.avatars.lock();
		// While the link is down the reopen asks, if the daemon fetches.
		if !*down && !self.line.runs_host() {
			if !std::mem::replace(&mut avatars.noted, true) {
				tracing::info!(host = %self.host, "the host's Tern is too old to fetch avatars");
			}
			return;
		}
		if !avatars.asked.insert((email.to_owned(), github.clone())) {
			return;
		}
		if !*down {
			let request = super::git::GitRequest::Avatar { email: email.to_owned(), github };
			self.line.send(GIT_AVATARS_ID, &request);
		}
	}

	fn avatars(&self) -> Vec<(String, stencil_git::avatars::Avatar)> {
		std::mem::take(&mut self.line.avatars.lock().arrived)
	}
}

/// A daemon's omp as AI help's gateway ([`GitLink::gateway`]).
struct OmpGateway {
	/// The omp session (moved by [`GitLink::reattach`]).
	session: Arc<Mutex<OmpSession>>,
	/// The host's name, for "not found" answers.
	host:    Arc<str>,
}

impl stencil_git::ai::Gateway for OmpGateway {
	fn post(&self, ticket: u64, path: &str, body: &serde_json::Value, timeout: Duration) {
		self.session.lock().post(ticket, path, body, timeout);
	}

	fn cancel(&self, ticket: u64) {
		self.session.lock().cancel(ticket);
	}

	fn drain(&self) -> Vec<(u64, Result<serde_json::Value, String>)> {
		let answers = self.session.lock().drain();
		answers
			.into_iter()
			.map(|(ticket, answer)| {
				let answer = answer.map_err(|failure| match failure {
					OmpFailure::Missing => format!(
						"omp not found on {}: AI help runs through omp there, install it from omp.sh",
						self.host
					),
					failure => failure.to_string(),
				});
				(ticket, answer)
			})
			.collect()
	}
}

/// A repository's engine on a daemon's machine ([`GitLink`]'s `open`).
///
/// Its `Job::Open` starts the engine there; later jobs go to it under
/// tickets numbered here. A reconnect re-sends the open; a dropped
/// connection fails every mutation in flight (`Event::Done` with an error).
/// Dropping it ends the engine.
#[derive(Debug)]
pub struct GitSession {
	/// Its id on the line.
	id:    u64,
	/// Its events, open and mutations in flight.
	track: Arc<GitTrack>,
	/// The last ticket handed out.
	next:  AtomicU64,
	/// The window's git sessions with the daemon.
	line:  Arc<GitLine>,
}

impl stencil_git::worker::Engine for GitSession {
	fn submit(&self, job: stencil_git::worker::Job) -> u64 {
		use stencil_git::worker::Job;

		use super::git::GitRequest;

		let ticket = self.next.fetch_add(1, Ordering::Relaxed) + 1;
		// Held while sending: no request overtakes a reopen.
		let down = self.line.down.lock();
		let request = match job {
			Job::Open => {
				*self.track.opened.lock() = Some(ticket);
				match self.track.open() {
					Some(open) => open,
					None => return ticket,
				}
			},
			job => {
				match &job {
					// A daemon of an older build reads no staging units (the
					// reopen asks one reached meanwhile).
					Job::StageUnits { .. } if !*down && !self.line.runs_host() => {
						self.track.stage_units_too_old(ticket);
						return ticket;
					},
					// Nor stored files.
					Job::Blob { spec } if !*down && !self.line.runs_blob() => {
						self.track.blob_too_old(ticket, spec.clone());
						return ticket;
					},
					// Nor diff previews.
					Job::Peek(_) if !*down && !self.line.runs_peek() => {
						self.track.peek_unsupported(ticket);
						return ticket;
					},
					// Nor review sources.
					Job::Review(_) if !*down && !self.line.runs_review() => {
						self.track.review_too_old(ticket);
						return ticket;
					},
					// Its answer could never come while the link is down.
					Job::Op(op) if *down => {
						let (op, result) = (op.clone(), Err(GIT_LOST.to_owned()));
						let done = stencil_git::worker::Event::Done { op, result };
						self.track.events.lock().push_back((ticket, done));
						return ticket;
					},
					Job::Op(op) => {
						self.track.ops.lock().insert(ticket, op.clone());
					},
					Job::Configure(config) => *self.track.config.lock() = config.clone(),
					read => self.track.read(ticket, read),
				}
				GitRequest::Job { ticket, job }
			},
		};
		// The reopen sends the open, the configuration and the reads.
		if !*down {
			self.line.send(self.id, &request);
		}
		ticket
	}

	fn drain(&self) -> Vec<(u64, stencil_git::worker::Event)> {
		self.track.events.lock().drain(..).collect()
	}
}

impl Drop for GitSession {
	fn drop(&mut self) {
		let down = self.line.down.lock();
		self.line.tracks.lock().remove(&self.id);
		// While the link is down its engine is gone already, and the
		// reopen no longer knows it.
		if !*down {
			self.line.send(self.id, &super::git::GitRequest::Close);
		}
	}
}

impl Drop for FsSession {
	fn drop(&mut self) {
		self.shared.trees.lock().remove(&self.id);
		self
			.shared
			.send(&Request::Fs { id: self.id, request: fs::Request::Close });
	}
}

/// A screen sharing session with the daemon's machine
/// ([`Client::screen_session`]).
///
/// [`screen::Request`]s go to the host, [`screen::Event::Frame`]s decode
/// into the [`ScreenSession::mirror`] on the connection's thread and every
/// other event waits for [`ScreenSession::try_recv`]. The daemon hosts at
/// most four sessions per connection (another open fails with
/// [`screen::Event::Failed`]). A network link that reconnects re-sends the
/// last [`screen::Request::Open`] (with the last fit asked since), so the
/// host answers as after the first; once the connection is gone for good
/// requests go nowhere and nothing arrives ([`ScreenSession::reattach`]
/// moves the session to the next connection). Dropping it ends the session
/// on the host, which releases every key and button it holds.
#[derive(Debug)]
pub struct ScreenSession {
	/// Its id on the connection.
	id:     u64,
	/// Its mirror, events and last open.
	shown:  Arc<Shown>,
	/// The connection.
	shared: Arc<Shared>,
}

impl ScreenSession {
	/// Sends `request` to the host (an [`screen::Request::Open`], and a
	/// [`screen::Request::Fit`] after it, are remembered for reconnects).
	pub fn send(&self, request: screen::Request) {
		match &request {
			screen::Request::Open(open) => *self.shown.open.lock() = Some(open.clone()),
			screen::Request::Fit(fit) => {
				if let Some(open) = self.shown.open.lock().as_mut() {
					open.fit = *fit;
				}
			},
			screen::Request::Close => *self.shown.open.lock() = None,
			_ => {},
		}
		self.shared.send(&Request::Screen { id: self.id, request });
	}

	/// The host's screen as the frames received so far drew it.
	pub fn mirror(&self) -> &Mirror {
		&self.shown.mirror
	}

	/// The next event but frames that arrived, if any (frames go to the
	/// [`ScreenSession::mirror`]; [`screen::Event::Started`] comes here too).
	pub fn try_recv(&self) -> Option<screen::Event> {
		self.shown.events.lock().pop_front()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last
	/// [`screen::Request::Open`] goes out again (fitted as last asked), so
	/// the host answers as after the first.
	pub fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		self.shared.screens.lock().remove(&self.id);
		self.id = client.shared.next_screen.fetch_add(1, Ordering::Relaxed);
		self.shared = Arc::clone(&client.shared);
		self
			.shared
			.screens
			.lock()
			.insert(self.id, Arc::clone(&self.shown));
		let open = self.shown.open.lock().clone();
		if let Some(open) = open {
			self
				.shared
				.send(&Request::Screen { id: self.id, request: screen::Request::Open(open) });
		}
	}
}

impl Drop for ScreenSession {
	fn drop(&mut self) {
		self.shared.screens.lock().remove(&self.id);
		self
			.shared
			.send(&Request::Screen { id: self.id, request: screen::Request::Close });
	}
}

/// Sends process session `id` `request` ([`Request::Procs`]).
fn send_procs(shared: &Shared, id: u64, request: &super::procs::ProcsRequest) {
	match serde_json::to_string(request) {
		Ok(json) => shared.send(&Request::Procs { id, json }),
		Err(error) => tracing::warn!(id, %error, "cannot encode a process request"),
	}
}

/// The daemon's machine's processes ([`Client::procs_session`]).
///
/// The host samples them while [`ProcsSession::run`] says so and every sample
/// arrives in the background ([`ProcsSession::latest`], numbered by the
/// session so a reconnect never goes back), waking the window; signals go
/// to processes there ([`ProcsSession::signal`], their outcome in
/// [`ProcsSession::take_news`]).
///
/// A network link that reconnects re-sends the last run, so the host
/// samples again; [`ProcsSession::reattach`] moves the session to the next
/// connection. Dropping it stops the host's sampler.
#[derive(Debug)]
pub struct ProcsSession {
	/// The session on the connection.
	link: ProcsLink,
}

impl ProcsSession {
	/// Samples every `every` while `on`, else pauses (the newest sample
	/// stays); the first that is `on` samples at once.
	pub fn run(&self, on: bool, every: Duration) {
		let every_ms = u64::try_from(every.as_millis()).unwrap_or(u64::MAX);
		self
			.link
			.run(super::procs::ProcsRequest::Run { on, every_ms });
	}

	/// Samples at once (also while paused).
	pub fn refresh(&self) {
		self.link.send(&super::procs::ProcsRequest::Refresh);
	}

	/// Sends `signal` to each of `targets` (id, name) on the host; how it
	/// went comes as a [`super::procs::ProcsReply::Signaled`].
	pub fn signal(&self, signal: stencil_sys::process::Signal, targets: Vec<(u32, String)>) {
		self
			.link
			.send(&super::procs::ProcsRequest::Signal { signal, targets });
	}

	/// The newest sample.
	pub fn latest(&self) -> Option<Arc<stencil_procs::Snapshot>> {
		self.link.sampled.latest.lock().clone()
	}

	/// Signal outcomes and failures that arrived since the last call.
	pub fn take_news(&self) -> Vec<super::procs::ProcsReply> {
		self.link.sampled.news.lock().drain(..).collect()
	}

	/// Whether [`Self::take_news`] has anything.
	pub fn has_news(&self) -> bool {
		!self.link.sampled.news.lock().is_empty()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last run
	/// goes out again.
	pub fn reattach(&mut self, client: &Client) {
		self.link.reattach(client);
	}
}

/// The daemon's machine's vital signs: what the widget bar's meters show
/// for a remote host ([`Client::vitals_session`]).
///
/// The host samples them while [`VitalsSession::run`] says so and every
/// sample arrives in the background ([`VitalsSession::latest`], numbered by
/// the session so a reconnect never goes back), waking the window as a
/// process session's do. A network link that reconnects re-sends the last
/// run; [`VitalsSession::reattach`] moves the session to the next
/// connection. Dropping it stops the host's sampler.
#[derive(Debug)]
pub struct VitalsSession {
	/// The session on the connection.
	link: ProcsLink,
}

impl VitalsSession {
	/// Samples every `every` while `on`, else pauses (the newest sample
	/// stays); the first that is `on` samples at once.
	pub fn run(&self, on: bool, every: Duration) {
		let every_ms = u64::try_from(every.as_millis()).unwrap_or(u64::MAX);
		self
			.link
			.run(super::procs::ProcsRequest::Vitals { on, every_ms });
	}

	/// The newest sample.
	pub fn latest(&self) -> Option<stencil_procs::Vitals> {
		self.link.sampled.vitals.lock().clone()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last run
	/// goes out again.
	pub fn reattach(&mut self, client: &Client) {
		self.link.reattach(client);
	}
}

/// A process session's place on its connection, shared by
/// [`ProcsSession`] and [`VitalsSession`]: its id there, what arrived for
/// it, and the connection. Dropping it ends the session.
#[derive(Debug)]
struct ProcsLink {
	/// Its id on the connection.
	id:      u64,
	/// What arrived for it.
	sampled: Arc<Sampled>,
	/// The connection.
	shared:  Arc<Shared>,
}

impl ProcsLink {
	/// A new session on connection `shared`.
	fn open(shared: &Arc<Shared>) -> Self {
		let id = shared.next_procs.fetch_add(1, Ordering::Relaxed);
		let sampled = Arc::new(Sampled::default());
		shared.procs.lock().insert(id, Arc::clone(&sampled));
		Self { id, sampled, shared: Arc::clone(shared) }
	}

	/// Sends `request`.
	fn send(&self, request: &super::procs::ProcsRequest) {
		send_procs(&self.shared, self.id, request);
	}

	/// Sends `run` (a `Run` or `Vitals`) unless it was the last one sent,
	/// keeping it to send again after a reconnect.
	fn run(&self, run: super::procs::ProcsRequest) {
		let mut last = self.sampled.run.lock();
		if last.as_ref() == Some(&run) {
			return;
		}
		self.send(&run);
		*last = Some(run);
	}

	/// Moves the session to `client`'s connection, sending the last run
	/// there.
	fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		self.shared.procs.lock().remove(&self.id);
		self.id = client.shared.next_procs.fetch_add(1, Ordering::Relaxed);
		self.shared = Arc::clone(&client.shared);
		self
			.shared
			.procs
			.lock()
			.insert(self.id, Arc::clone(&self.sampled));
		let run = self.sampled.run.lock().clone();
		if let Some(run) = run {
			self.send(&run);
		}
	}
}

impl Drop for ProcsLink {
	fn drop(&mut self) {
		self.shared.procs.lock().remove(&self.id);
		self.send(&super::procs::ProcsRequest::Close);
	}
}

/// Sends profile session `id` `request` ([`Request::Profile`]).
fn send_profile(shared: &Shared, id: u64, request: &super::profile::ProfileRequest) {
	match serde_json::to_string(request) {
		Ok(json) => shared.send(&Request::Profile { id, json }),
		Err(error) => tracing::warn!(id, %error, "cannot encode a profile request"),
	}
}

/// A profile recording on the daemon's machine ([`Client::profile_session`]).
///
/// The recording belongs to the host, under its key: it goes on when the
/// session drops, the link drops or the window closes. Its replies arrive
/// in the background ([`ProfileSession::take_news`]). A network link that
/// reconnects re-sends the last `Record` (until the host answered) or
/// `Watch`; [`ProfileSession::reattach`] moves the session to the next
/// connection.
#[derive(Debug)]
pub struct ProfileSession {
	/// Its id on the connection.
	id:       u64,
	/// What arrived for it.
	followed: Arc<Followed>,
	/// The connection.
	shared:   Arc<Shared>,
}

impl ProfileSession {
	/// Records `pid` (`process`) for up to `secs` under `key`; the host
	/// removes `forget`, the block's previous file, when it recorded it.
	pub fn record(
		&self,
		key: super::profile::Key,
		pid: u32,
		process: String,
		secs: u32,
		forget: Option<String>,
	) {
		let record = super::profile::ProfileRequest::Record { key, pid, process, secs, forget };
		send_profile(&self.shared, self.id, &record);
		*self.followed.last.lock() = Some(record);
	}

	/// Follows the recording under `key`.
	pub fn watch(&self, key: super::profile::Key) {
		let watch = super::profile::ProfileRequest::Watch { key };
		send_profile(&self.shared, self.id, &watch);
		*self.followed.last.lock() = Some(watch);
	}

	/// Ends the recording's sampling now; what was sampled is kept.
	pub fn stop(&self) {
		send_profile(&self.shared, self.id, &super::profile::ProfileRequest::Stop);
	}

	/// Drops the recording and its file.
	pub fn cancel(&self) {
		send_profile(&self.shared, self.id, &super::profile::ProfileRequest::Cancel);
		*self.followed.last.lock() = None;
	}

	/// What the host reported since the last call.
	pub fn take_news(&self) -> Vec<super::profile::ProfileReply> {
		self.followed.news.lock().drain(..).collect()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last
	/// `Record` or `Watch` goes out again.
	pub fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		self.shared.profiles.lock().remove(&self.id);
		self.id = client.shared.next_profile.fetch_add(1, Ordering::Relaxed);
		self.shared = Arc::clone(&client.shared);
		self
			.shared
			.profiles
			.lock()
			.insert(self.id, Arc::clone(&self.followed));
		let last = self.followed.last.lock().clone();
		if let Some(last) = last {
			send_profile(&self.shared, self.id, &last);
		}
	}
}

impl Drop for ProfileSession {
	fn drop(&mut self) {
		self.shared.profiles.lock().remove(&self.id);
		send_profile(&self.shared, self.id, &super::profile::ProfileRequest::Close);
	}
}

/// Sends notebook session `id` `request` ([`Request::Notebook`]); nothing
/// goes to a daemon below [`wire::NOTEBOOK_LEVEL`].
fn send_notebook(shared: &Shared, id: u64, request: &super::notebook::NotebookRequest) {
	if shared.level.load(Ordering::Relaxed) < wire::NOTEBOOK_LEVEL {
		return;
	}
	match serde_json::to_string(request) {
		Ok(json) => shared.send(&Request::Notebook { id, json }),
		Err(error) => tracing::warn!(id, %error, "cannot encode a notebook request"),
	}
}

/// A notebook block's kernel session with a daemon
/// ([`Client::notebook_session`]).
pub struct NotebookSession {
	/// Its id on the connection, and the connection.
	link:  Mutex<(u64, Arc<Shared>)>,
	/// What arrived for it.
	track: Arc<NotebookTrack>,
}

impl NotebookSession {
	/// Sends `request`; a kernel request is kept until the daemon is known
	/// to have forwarded it, to go again after a reconnect.
	pub fn send(&self, request: &super::notebook::NotebookRequest) {
		use super::notebook::NotebookRequest;
		match request {
			NotebookRequest::Kernel(kernel) if id_of(kernel).is_some() => {
				self.track.pending.lock().push(kernel.clone());
			},
			NotebookRequest::Start { .. } => self.track.live.store(true, Ordering::Relaxed),
			NotebookRequest::Attach { .. } => {
				self.track.attaching.fetch_add(1, Ordering::Relaxed);
			},
			NotebookRequest::Shutdown | NotebookRequest::Close => {
				self.track.live.store(false, Ordering::Relaxed);
				self.track.pending.lock().clear();
			},
			_ => {},
		}
		let (id, shared) = &*self.link.lock();
		send_notebook(shared, *id, request);
	}

	/// The replies other than kernel events that arrived since the last
	/// call, oldest first.
	pub fn take(&self) -> Vec<super::notebook::NotebookReply> {
		self.track.replies.lock().drain(..).collect()
	}

	/// The raw kernel events that arrived since the last call, in order.
	pub fn take_events(&self) -> Vec<stencil_notebook::kernel::Event> {
		self.track.events.lock().drain(..).collect()
	}

	/// Whether a kernel that ran was lost since the last call (its host's
	/// Tern restarted: an `Attach` found nothing).
	pub fn take_lost(&self) -> bool {
		self.track.lost.swap(false, Ordering::Relaxed)
	}

	/// Whether an `Attach` it sent waits for its answer: a `Start` sent now
	/// would be read as lost by that answer, and a kernel parked on the host
	/// may come back with it instead.
	pub fn attaching(&self) -> bool {
		self.track.attaching.load(Ordering::Relaxed) > 0
	}

	/// Wakes the window (an answer the driver made up waits).
	fn wake(&self) {
		let link = self.link.lock();
		link.1.mark(Source::Notebooks);
		link.1.wake();
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): a kernel it ran
	/// is attached again after the last event applied (S4 parking).
	pub fn reattach(&self, client: &Client) {
		let mut link = self.link.lock();
		if Arc::ptr_eq(&link.1, &client.shared) {
			return;
		}
		link.1.notebooks.lock().remove(&link.0);
		let id = client.shared.next_notebook.fetch_add(1, Ordering::Relaxed);
		*link = (id, Arc::clone(&client.shared));
		link.1.notebooks.lock().insert(id, Arc::clone(&self.track));
		// The old connection's answers never come.
		self.track.attaching.store(0, Ordering::Relaxed);
		if self.track.live.load(Ordering::Relaxed) {
			self.track.send_attach(&link.1, id);
		}
	}
}

impl Drop for NotebookSession {
	fn drop(&mut self) {
		let (id, shared) = &*self.link.lock();
		shared.notebooks.lock().remove(id);
		send_notebook(shared, *id, &super::notebook::NotebookRequest::Close);
	}
}

/// Sends SQLite session `id` `request` ([`Request::Sqlite`]); nothing goes
/// to a daemon below [`wire::SQLITE_LEVEL`].
fn send_sqlite(shared: &Shared, id: u64, request: &super::sqlite::SqliteRequest) {
	if shared.level.load(Ordering::Relaxed) < wire::SQLITE_LEVEL {
		return;
	}
	match serde_json::to_string(request) {
		Ok(json) => shared.send(&Request::Sqlite { id, json }),
		Err(error) => tracing::warn!(id, %error, "cannot encode a sqlite request"),
	}
}

/// A SQLite block's engine on a daemon's machine
/// ([`Client::sqlite_session`]), driven like an in-process one.
pub struct SqliteSession {
	/// Its id on the connection, and the connection.
	link:  Mutex<(u64, Arc<Shared>)>,
	/// What arrived for it.
	track: Arc<SqliteTrack>,
}

impl SqliteSession {
	/// Why the host lost the engine with its unwritten changes since the
	/// last call (its ops failed; the block opens again).
	pub fn take_lost(&self) -> Option<String> {
		self.track.lost.lock().take()
	}

	/// Watches the open database's file on the host (`on`), or stops: a
	/// change shows in [`Self::take_changed`]. Kept across reopens.
	pub fn watch(&self, on: bool) {
		if self.track.watching.swap(on, Ordering::Relaxed) != on {
			self.send(&super::sqlite::SqliteRequest::Watch { on });
		}
	}

	/// Whether the watched file changed on the host since the last call.
	pub fn take_changed(&self) -> bool {
		self.track.changed.swap(false, Ordering::Relaxed)
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): an open engine
	/// is resumed after the last event applied (parking).
	pub fn reattach(&self, client: &Client) {
		let mut link = self.link.lock();
		if Arc::ptr_eq(&link.1, &client.shared) {
			return;
		}
		link.1.sqlites.lock().remove(&link.0);
		let id = client.shared.next_sqlite.fetch_add(1, Ordering::Relaxed);
		*link = (id, Arc::clone(&client.shared));
		link.1.sqlites.lock().insert(id, Arc::clone(&self.track));
		if self.track.open.load(Ordering::Relaxed) {
			send_sqlite(&link.1, id, &self.track.resume());
		}
	}

	/// Sends `request` on the current connection.
	fn send(&self, request: &super::sqlite::SqliteRequest) {
		let (id, shared) = &*self.link.lock();
		send_sqlite(shared, *id, request);
	}

	/// Starts uploading a window file read from `reader` to the host:
	/// [`stencil_db::sqlite::import::Source::Staged`] with the id returned reads
	/// it there (ops naming it go once it's staged). It stays staged until
	/// the session ends.
	pub fn upload(&self, reader: Box<dyn std::io::Read + Send>) -> u64 {
		let upload = self.track.transfers.fetch_add(1, Ordering::Relaxed) + 1;
		self.track.uploads.lock().insert(upload, SqliteUpload {
			reader: Some(reader),
			sent:   0,
			acked:  0,
		});
		self
			.track
			.pump(upload, &|request: &super::sqlite::SqliteRequest| self.send(request));
		upload
	}

	/// A transfer for [`stencil_db::sqlite::ops::Dest::Window`]: the file the
	/// op exports streams back, taken with [`Self::take_download`] once the
	/// op is done.
	pub fn download(&self) -> u64 {
		let transfer = self.track.transfers.fetch_add(1, Ordering::Relaxed) + 1;
		self
			.track
			.downloads
			.lock()
			.insert(transfer, SqliteDownload::default());
		transfer
	}

	/// Download `transfer`'s bytes (forgetting it), or why they didn't all
	/// arrive.
	///
	/// # Errors
	/// When the file didn't all arrive (the export failed, the connection
	/// dropped).
	pub fn take_download(&self, transfer: u64) -> Result<Vec<u8>, String> {
		let taken = self.track.downloads.lock().remove(&transfer);
		match taken {
			Some(SqliteDownload { bytes, done: true, error: None }) => Ok(bytes),
			Some(SqliteDownload { error: Some(why), .. }) => Err(why),
			_ => Err(String::from("The file didn't arrive from the host")),
		}
	}
}

impl stencil_db::sqlite::ops::Engine for SqliteSession {
	fn submit(&self, op: stencil_db::sqlite::ops::Op) -> stencil_db::sqlite::ops::Ticket {
		let ticket = self.track.next.fetch_add(1, Ordering::Relaxed);
		let (id, shared) = &*self.link.lock();
		if shared.sqlite_down.load(Ordering::Relaxed) {
			let status = self.track.status.lock().clone();
			let reply = op.failed(SQLITE_UNREACHABLE.to_owned(), status);
			self
				.track
				.events
				.lock()
				.push_back((ticket, stencil_db::sqlite::ops::Event::Done(Box::new(reply))));
			shared.mark(Source::Sqlite);
			shared.wake();
			return ticket;
		}
		if matches!(op, stencil_db::sqlite::ops::Op::Open { .. }) {
			self.track.open.store(true, Ordering::Relaxed);
			// The new engine starts a log of its own.
			for source in [
				stencil_db::sqlite::conn::Source::User,
				stencil_db::sqlite::conn::Source::App,
				stencil_db::sqlite::conn::Source::Error,
			] {
				self.track.log.clear(source);
			}
		}
		// Held while sending, so a resend after `Resumed` keeps the order.
		let mut held = self.track.held.lock();
		let op = held.entry(ticket).or_insert(op);
		if !matches!(op, stencil_db::sqlite::ops::Op::Open { .. }) && self.track.defers(op) {
			// It goes once the uploads it reads are staged.
			self.track.deferred.lock().push_back(ticket);
			return ticket;
		}
		send_sqlite(shared, *id, &self.track.request(ticket, op));
		// A new engine on the host watches as the old one did.
		if matches!(op, stencil_db::sqlite::ops::Op::Open { .. })
			&& self.track.watching.load(Ordering::Relaxed)
		{
			send_sqlite(shared, *id, &super::sqlite::SqliteRequest::Watch { on: true });
		}
		ticket
	}

	fn drain(&self) -> Vec<(stencil_db::sqlite::ops::Ticket, stencil_db::sqlite::ops::Event)> {
		self.track.events.lock().drain(..).collect()
	}

	fn interrupt(&self) {
		self.send(&super::sqlite::SqliteRequest::Interrupt);
	}

	fn cancel(&self, ticket: stencil_db::sqlite::ops::Ticket) {
		self.send(&super::sqlite::SqliteRequest::Cancel { ticket });
	}

	fn stale(&self, model: u32, generation: u64) {
		self.send(&super::sqlite::SqliteRequest::Stale { model, generation });
	}

	fn log(&self) -> &stencil_db::sqlite::conn::Log {
		&self.track.log
	}

	fn chunk(&self, preferred: usize) -> usize {
		preferred.min(super::sqlite::REMOTE_CHUNK)
	}

	fn busy(&self) -> bool {
		!self.track.held.lock().is_empty()
	}
}

impl Drop for SqliteSession {
	fn drop(&mut self) {
		let (id, shared) = &*self.link.lock();
		shared.sqlites.lock().remove(id);
		send_sqlite(shared, *id, &super::sqlite::SqliteRequest::Close);
	}
}

/// A kernel a daemon runs, driven like this machine's: requests numbered
/// and tracked by a [`Driver`](stencil_notebook::kernel::Driver), sent
/// through its [`NotebookSession`].
pub struct HostKernel {
	/// The request bookkeeping.
	driver:  stencil_notebook::kernel::Driver,
	/// The session.
	session: Arc<NotebookSession>,
	/// The host's name, for when its kernel is lost.
	host:    String,
}

impl HostKernel {
	/// Drives the kernel `running` describes (just started or adopted) on
	/// host `host` through `session`.
	pub fn new(
		running: &super::notebook::Running,
		session: Arc<NotebookSession>,
		host: &str,
	) -> Self {
		let driver = stencil_notebook::kernel::Driver::adopt(
			running.seen,
			running.outstanding.clone(),
			running.info.clone(),
		);
		Self { driver, session, host: host.to_owned() }
	}

	/// Sends kernel request `request`, or wakes the window for the
	/// driver's own answer when there is none (the kernel is dead).
	fn send(&self, request: Option<stencil_notebook::kernel::Request>) {
		match request {
			Some(request) => self
				.session
				.send(&super::notebook::NotebookRequest::Kernel(request)),
			None => self.session.wake(),
		}
	}
}

impl stencil_notebook::kernel::Engine for HostKernel {
	fn execute(&mut self, code: &str, options: stencil_notebook::kernel::Execute) -> u64 {
		let (id, request) = self.driver.execute(code, options);
		self.send(request);
		id
	}

	fn complete(&mut self, code: &str, cursor: usize) -> u64 {
		let (id, request) = self.driver.complete(code, cursor);
		self.send(request);
		id
	}

	fn inspect(&mut self, code: &str, cursor: usize, detail: u8) -> u64 {
		let (id, request) = self.driver.inspect(code, cursor, detail);
		self.send(request);
		id
	}

	fn variables(&mut self) -> u64 {
		let (id, request) = self.driver.variables();
		self.send(request);
		id
	}

	fn reply_input(&mut self, value: &str) {
		let request = stencil_notebook::kernel::Request::InputReply { value: value.to_owned() };
		self.send(Some(request));
	}

	fn interrupt(&mut self) {
		if self.driver.status() != stencil_notebook::kernel::Status::Dead {
			self
				.session
				.send(&super::notebook::NotebookRequest::Interrupt);
		}
	}

	fn events(&mut self) -> Vec<stencil_notebook::kernel::Event> {
		let mut raw = self.session.take_events();
		if self.session.take_lost() {
			raw.push(stencil_notebook::kernel::Event::Died {
				code:    None,
				message: format!("The kernel on {} was lost (its Tern restarted)", self.host),
			});
		}
		self.driver.take(raw)
	}

	fn status(&self) -> stencil_notebook::kernel::Status {
		self.driver.status()
	}

	fn info(&self) -> Option<&stencil_notebook::kernel::Info> {
		self.driver.info()
	}

	fn pid(&self) -> Option<u32> {
		let live = self.driver.status() != stencil_notebook::kernel::Status::Dead;
		self.driver.info().filter(|_| live).map(|info| info.pid)
	}

	fn shutdown(self: Box<Self>) {
		self
			.session
			.send(&super::notebook::NotebookRequest::Shutdown);
	}
}

/// The window's client nonce ([`Client::nonce`]).
fn client_nonce() -> u128 {
	#[cfg(target_arch = "wasm32")]
	{
		super::websocket::nonce()
	}
	#[cfg(not(target_arch = "wasm32"))]
	{
		static NONCE: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| {
			let mut bytes = [0u8; 16];
			if let Err(error) = getrandom::fill(&mut bytes) {
				tracing::warn!(%error, "no randomness for the client nonce");
			}
			u128::from_le_bytes(bytes)
		});
		*NONCE
	}
}

/// Sends omp session `id` `request` ([`Request::Omp`]).
fn send_omp(shared: &Shared, id: u64, request: &super::omp::OmpRequest) {
	match serde_json::to_string(request) {
		Ok(json) => shared.send(&Request::Omp { id, json }),
		Err(error) => tracing::warn!(id, %error, "cannot encode an omp request"),
	}
}

/// The daemon machine's omp ([`Client::omp_session`]).
///
/// Posts go to the host's shared `omp auth-gateway stdio`
/// ([`OmpSession::post`]), any number in flight, and their answers arrive
/// in the background, waking the window ([`OmpSession::drain`]). A link that
/// drops fails the posts in flight as [`OmpFailure::Lost`] (inference is
/// not asked again): at a remote reconnect, or when
/// [`OmpSession::reattach`] moves the session to the next connection.
/// Dropping it drops the host's answers still in flight.
#[derive(Debug)]
pub struct OmpSession {
	/// Its id on the connection.
	id:     u64,
	/// What arrived for it.
	inbox:  Arc<OmpInbox>,
	/// The connection.
	shared: Arc<Shared>,
}

impl OmpSession {
	/// POSTs `body` to `path` (`/v1/chat/completions`) of the host's omp
	/// gateway; [`Self::drain`] gives the answer under `ticket`.
	pub fn post(&self, ticket: u64, path: &str, body: &serde_json::Value, timeout: Duration) {
		self.inbox.posts.lock().insert(ticket);
		let request = super::omp::OmpRequest::Post {
			ticket,
			path: path.to_owned(),
			body: body.clone(),
			timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
		};
		send_omp(&self.shared, self.id, &request);
	}

	/// Drops `ticket`'s answer (omp still finishes it on the host).
	pub fn cancel(&self, ticket: u64) {
		if self.inbox.posts.lock().remove(&ticket) {
			send_omp(&self.shared, self.id, &super::omp::OmpRequest::Cancel { ticket });
		}
	}

	/// The answers that arrived since the last call, by ticket.
	pub fn drain(&self) -> Vec<(u64, Result<serde_json::Value, OmpFailure>)> {
		self.inbox.answers.lock().drain(..).collect()
	}

	/// Sends the hosted Carly `request`; an
	/// [`Open`](stencil_carly::remote::Request::Open) is kept, to be sent
	/// again on the next connection.
	pub fn agent(&self, request: stencil_carly::remote::Request) {
		if let stencil_carly::remote::Request::Open(open) = &request {
			*self.inbox.open.lock() = Some(open.clone());
		}
		send_omp(&self.shared, self.id, &super::omp::OmpRequest::Agent(request));
	}

	/// What the hosted Carly said since the last call, oldest first.
	pub fn take_agent(&self) -> Vec<stencil_carly::remote::Reply> {
		self.inbox.agent.lock().drain(..).collect()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): posts in flight
	/// fail as [`OmpFailure::Lost`], and the hosted Carly's kept open goes
	/// out again with `take: false` and the last reply seen.
	pub fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		self.shared.omps.lock().remove(&self.id);
		self.inbox.lose();
		self.id = client.shared.next_omp.fetch_add(1, Ordering::Relaxed);
		self.shared = Arc::clone(&client.shared);
		self
			.shared
			.omps
			.lock()
			.insert(self.id, Arc::clone(&self.inbox));
		if let Some(open) = self.inbox.reopen() {
			send_omp(&self.shared, self.id, &open);
		}
	}
}

impl Drop for OmpSession {
	fn drop(&mut self) {
		self.shared.omps.lock().remove(&self.id);
		send_omp(&self.shared, self.id, &super::omp::OmpRequest::Close);
	}
}

/// Whether the daemon on `socket` was gone within `wait`: its socket
/// stopped accepting connections and its lock is free
/// ([`transport::released`]). A daemon may stop answering before it has
/// saved its state; one started before it lets go of the lock finds the
/// socket taken and exits.
#[cfg(not(target_arch = "wasm32"))]
fn gone_within(socket: &Path, wait: Duration) -> bool {
	let deadline = Instant::now() + wait;
	while Instant::now() < deadline {
		if transport::connect(socket).is_err() && transport::released(socket) {
			return true;
		}
		thread::sleep(Duration::from_millis(10));
	}
	false
}

/// Stops the daemon `pid` serving `socket`: SIGTERM, then SIGKILL, each
/// given [`STOP`] to be gone ([`gone_within`]). The socket and its lock,
/// not the pid, tell: a killed daemon whose parent lives on stays a zombie.
///
/// # Errors
/// When `pid` is out of range, signaling it fails, or the socket still
/// accepts connections after both signals.
#[cfg(unix)]
fn stop(pid: u32, socket: &Path) -> Result<(), String> {
	use stencil_sys::process::{Signal, signal};

	outlive_pane(socket);
	for sent in [Signal::Terminate, Signal::Kill] {
		if let Err(error) = signal(pid, sent)
			&& error.kind() != io::ErrorKind::NotFound
		{
			return Err(format!("could not stop the old session daemon (pid {pid}): {error}"));
		}
		if gone_within(socket, STOP) {
			return Ok(());
		}
	}
	Err(format!("the old session daemon (pid {pid}) did not stop"))
}

/// Keeps this process running through its pane's hang-up when it was
/// started from a shell in a pane of the daemon on `socket` (its
/// `TERN_PANE_SOCKET` names that socket), which it is about to stop: the
/// shell passes SIGHUP on to its jobs as the daemon ends it, and the
/// signal's default action would end this window with them. SIGHUP is
/// caught and left unread ([`stencil_os::signal`]) rather than set to
/// `SIG_IGN`, which every program this process starts from then on would
/// inherit.
#[cfg(unix)]
pub(super) fn outlive_pane(socket: &Path) {
	if std::env::var_os(PANE_SOCKET_ENV).is_none_or(|own| Path::new(&own) != socket) {
		return;
	}
	if let Err(error) = stencil_os::signal::catch(&[libc::SIGHUP]) {
		tracing::warn!(%error, "cannot outlive the pane's hang-up");
	}
}

/// Stops the daemon `pid` serving `socket` with `TerminateProcess` (an
/// older build knows no gentler way), giving the pipe [`STOP`] to go. Its
/// panes' consoles close with it, ending their programs.
///
/// # Errors
/// When the pipe still accepts connections after [`STOP`] (the process
/// could not be opened or terminated, or did not exit).
#[cfg(windows)]
fn stop(pid: u32, socket: &Path) -> Result<(), String> {
	use stencil_sys::process::{Signal, signal};

	// A failure (the daemon may be exiting already) shows in whether the
	// pipe goes.
	let failed = signal(pid, Signal::Kill).err();
	if gone_within(socket, STOP) {
		return Ok(());
	}
	Err(match failed {
		Some(error) => format!("could not stop the old session daemon (pid {pid}): {error}"),
		None => format!("the old session daemon (pid {pid}) did not stop"),
	})
}

/// Starts `exe`'s `tern daemon` on `socket` so that it outlives this
/// process.
///
/// On macOS launchd starts it as Tern's launch agent ([`super::AGENT`])
/// when `exe` is this process's executable, Tern runs from its bundle and
/// the agent serves `socket` ([`agent_serves`]): no window is then its
/// parent, and macOS keeps an app that quit while a process it started runs
/// on in the Dock as "Running in Background". Else, or when the agent does
/// not start (the user turned Tern's background items off), this process
/// spawns it ([`spawn_daemon`]).
///
/// # Errors
/// When the process cannot start.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn start_daemon(exe: &Path, socket: &Path) -> io::Result<()> {
	#[cfg(target_os = "macos")]
	if agent_serves(exe, socket) {
		match stencil_platform::start_agent(&super::AGENT) {
			Ok(()) => return Ok(()),
			Err(error @ AgentError::Unavailable) => {
				tracing::debug!(error = %error, "no daemon launch agent; spawning the daemon");
			},
			Err(error) => {
				tracing::warn!(error = %error, "daemon launch agent did not start; spawning the daemon");
			},
		}
	}
	spawn_daemon(exe, socket)
}

/// Spawns `exe`'s daemon program ([`daemon_program`]) on `socket` as a
/// child of this process, detached: no stdio, on Unix its own process
/// group, on Windows no console, on macOS responsible for itself
/// (`stencil_os::responsibility`) as the launch agent is: its programs
/// keep Tern's privacy permissions after this process (a window, the menu
/// bar helper, `tern daemon --login`) exits. [`start_daemon`] when the
/// launch agent does not; a rescue from a stuck daemon (`super::rescue`)
/// always, as launchd takes the stuck process for the agent's running job.
///
/// # Errors
/// When the process cannot start.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn spawn_daemon(exe: &Path, socket: &Path) -> io::Result<()> {
	let mut command = std::process::Command::new(daemon_program(exe));
	command
		.arg("daemon")
		.arg("--socket")
		.arg(socket)
		.stdin(std::process::Stdio::null())
		.stdout(std::process::Stdio::null())
		.stderr(std::process::Stdio::null());
	#[cfg(unix)]
	{
		use std::os::unix::process::CommandExt as _;
		command.process_group(0);
		// SAFETY: `restore` is async-signal-safe. The daemon's shells get
		// the user's open-file limit, not the one this process raised to.
		unsafe { command.pre_exec(stencil_os::open_files::restore) };
	}
	#[cfg(target_os = "macos")]
	stencil_os::responsibility::disclaim(&mut command)?;
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;

		use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};
		// No new process group: it would start the daemon ignoring Ctrl+C,
		// which each pane spawn has to undo for its program
		// (`stencil_sys::console::heed_ctrl_c`).
		command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
	}
	let mut child = command.spawn().inspect_err(|error| {
		tracing::error!(error = %error, "cannot spawn daemon process");
	})?;
	let pid = child.id();
	tracing::debug!(program = "tern", pid, "daemon process spawned");
	// Waited for, so one that exits (refusing to start, or later) leaves
	// no zombie behind under a long-lived parent (`tern remote serve`).
	let reaper = stencil_thread::Builder::new("tern-daemon-reap", stencil_thread::Qos::Background)
		.spawn(move || match child.wait() {
			Ok(status) => tracing::debug!(program = "tern", pid, status = %status, "daemon exited"),
			Err(error) => tracing::warn!(pid, error = %error, "cannot wait for the daemon"),
		});
	if let Err(error) = reaper {
		tracing::warn!(pid, error = %error, "cannot start the daemon's reaper");
	}
	Ok(())
}

/// The program `exe`'s `tern daemon` runs: Tern.app's own executable, as
/// Tern's launch agent does ([`super::AGENT`]), when `exe` is the executable
/// of its helper app `Tern Tray` (the menu bar icon restarting the daemon,
/// [`stencil_platform::app_program`]), else `exe`. A daemon run from the
/// helper would give its programs the helper's privacy permissions.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn daemon_program(exe: &Path) -> std::path::PathBuf {
	let tern = <crate::view::Tern as stencil_window::App>::identity();
	stencil_platform::app_program(&tern, exe)
}

/// Whether Tern's launch agent is `exe`'s daemon on `socket`: it runs this
/// process's bundle's executable ([`daemon_program`]) in launchd's
/// environment, which sets none
/// of the variables that move the socket ([`super::SOCKET_ENV`],
/// `TERN_CONFIG_DIR`, `XDG_RUNTIME_DIR`), so it serves the user's default
/// socket.
#[cfg(target_os = "macos")]
fn agent_serves(exe: &Path, socket: &Path) -> bool {
	let home = std::env::var_os("HOME");
	let launchd = move |key: &str| if key == "HOME" { home.clone() } else { None };
	std::env::current_exe().is_ok_and(|own| own == exe)
		&& super::socket_path_in(Env::new(&launchd)).as_deref() == Some(socket)
}

/// Input held while a link is lost ([`Client::hold_input`]).
#[derive(Debug, Default)]
struct Held {
	/// Holding.
	on:    bool,
	/// Each pane typed into meanwhile, in the order it first was: the bytes
	/// and how many writes (keys, pastes) made them.
	panes: Vec<(u64, Vec<u8>, u32)>,
}

impl Held {
	/// Keeps `bytes` written to pane `pane`.
	fn keep(&mut self, pane: u64, bytes: &[u8]) {
		match self.panes.iter_mut().find(|(p, ..)| *p == pane) {
			Some((_, kept, keys)) => {
				kept.extend_from_slice(bytes);
				*keys += 1;
			},
			None => self.panes.push((pane, bytes.to_vec(), 1)),
		}
	}
}

/// A remote pane's link: input and sizes go to the daemon, the exit status
/// comes from it.
struct PaneLink {
	/// The pane.
	pane:   u64,
	/// The connection.
	shared: Arc<Shared>,
}

impl Link for PaneLink {
	fn write(&mut self, bytes: &[u8]) {
		{
			let mut held = self.shared.held.lock();
			if held.on {
				held.keep(self.pane, bytes);
				return;
			}
		}
		self
			.shared
			.send(&Request::Input { pane: self.pane, bytes: Bytes::copy_from_slice(bytes) });
	}

	fn resize(&mut self, cols: u16, rows: u16, width: u16, height: u16) {
		self
			.shared
			.sizes
			.lock()
			.insert(self.pane, (cols, rows, width, height));
		if self.shared.focused() {
			self
				.shared
				.send(&Request::Resize { pane: self.pane, cols, rows, width, height });
		}
	}

	fn paste(&mut self, text: &str, flavors: Vec<(String, Vec<u8>)>) {
		let flavors = flavors
			.into_iter()
			.map(|(mime, data)| (mime, Bytes::from(data)))
			.collect();
		self
			.shared
			.send(&Request::Paste { pane: self.pane, text: text.to_owned(), flavors });
	}

	fn exit_status(&mut self) -> Option<i32> {
		self.shared.exits.lock().get(&self.pane).copied()
	}

	fn clear(&mut self) {
		self.shared.send(&Request::Clear { pane: self.pane });
	}

	fn password_input(&self) -> bool {
		self.shared.passwords.lock().contains(&self.pane)
	}

	/// Asks the daemon, which answers with [`Reply::Blob`]s; an older one
	/// would ignore the request, so it is not sent.
	fn want_blobs(&mut self, ids: Vec<String>) {
		if self.shared.level.load(Ordering::Relaxed) >= wire::BLOBS_LEVEL {
			tracing::debug!(pane = self.pane, ids = ids.len(), "asking the daemon for blobs");
			self.shared.send(&Request::Blobs { pane: self.pane, ids });
		}
	}

	/// A daemon at [`wire::SURFACE_SIZE_LEVEL`] tells the program's surfaces
	/// the size it gives the program, whichever window's that is.
	fn sizes_surfaces(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::SURFACE_SIZE_LEVEL
	}
}

/// Puts `pane` in `set` when `on`, else takes it out.
fn mark(set: &Mutex<HashSet<u64>>, pane: u64, on: bool) {
	let mut set = set.lock();
	if on {
		set.insert(pane);
	} else {
		set.remove(&pane);
	}
}

/// Keeps what a client would send (tests).
#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
struct Recorder(Arc<Mutex<Vec<Request>>>);

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
impl Transport for Recorder {
	fn send(&self, request: &Request) {
		self.0.lock().push(request.clone());
	}

	fn close(&self) {}

	fn rtt(&self) -> Option<Duration> {
		None
	}
}

/// A client of a daemon at protocol `level` on a machine with `room`, which
/// records what it would send instead (window tests).
#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
pub(crate) fn recording(level: u32, room: Option<Room>) -> (Client, Arc<Mutex<Vec<Request>>>) {
	let sent = Arc::new(Mutex::new(Vec::new()));
	let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
	shared.welcomed(0, level, room);
	(Client::from_shared(shared), sent)
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
mod tests {
	use stencil_git::{
		GitConfig,
		ops::Op,
		repos::Link as _,
		worker::{Event, Job},
	};

	use super::*;

	/// Requests within the byte budget arrive in the order sent, and `close`
	/// finishes the connection cleanly after them.
	#[cfg(unix)]
	#[test]
	fn the_socket_writes_in_order_without_holding_up_senders() {
		let (ours, mut daemons) = std::os::unix::net::UnixStream::pair().expect("pair");
		let socket = Socket::open(ours, 64 << 10).expect("writer");
		let input = |pane, len| Request::Input { pane, bytes: Bytes::from(vec![b'x'; len]) };
		socket.send(&input(1, 512));
		socket.send(&input(2, 512));
		socket.send(&input(3, 512));
		for expected in 1..=3 {
			let frame = wire::read_frame(&mut daemons).expect("a frame");
			match Request::decode(Bytes::from(frame)).expect("a request") {
				Request::Input { pane, .. } => assert_eq!(pane, expected),
				other => panic!("unexpected request {other:?}"),
			}
		}
		socket.close();
		let end = wire::read_frame(&mut daemons).expect_err("the connection ends");
		assert_eq!(end.kind(), io::ErrorKind::UnexpectedEof);
	}

	/// `BoundedQueue` admits a single oversized frame when empty, tracks
	/// waiting bytes, and rejects overflow immediately without blocking.
	#[test]
	fn bounded_queue_rejects_overflow_without_blocking() {
		let queue = BoundedQueue::new(1024);
		let mut sent = 0usize;
		// Empty queue accepts even a single oversized frame (large paste).
		assert_eq!(
			queue.push(4096, || {
				sent += 1;
				true
			}),
			PushOutcome::Queued
		);
		assert_eq!(queue.waiting(), Some(4096));
		queue.took(4096);
		assert_eq!(queue.waiting(), Some(0));

		// Within budget succeeds and accounts for queued bytes.
		assert_eq!(
			queue.push(600, || {
				sent += 1;
				true
			}),
			PushOutcome::Queued
		);
		assert_eq!(queue.waiting(), Some(600));
		assert_eq!(
			queue.push(400, || {
				sent += 1;
				true
			}),
			PushOutcome::Queued
		);
		assert_eq!(queue.waiting(), Some(1000));

		// Exceeding budget while frames wait immediately closes without blocking.
		assert_eq!(
			queue.push(100, || {
				sent += 1;
				true
			}),
			PushOutcome::Overflow { waiting: 1000 }
		);
		assert!(queue.is_closed());
		assert_eq!(sent, 3);

		// Subsequent pushes return `Closed` immediately and do not invoke `send`.
		assert_eq!(
			queue.push(1, || {
				sent += 1;
				true
			}),
			PushOutcome::Closed
		);
		assert_eq!(sent, 3);

		// Reopening (for remote reconnect) restores empty open state.
		queue.reopen();
		assert_eq!(queue.waiting(), Some(0));
		assert_eq!(
			queue.push(10, || {
				sent += 1;
				true
			}),
			PushOutcome::Queued
		);
		assert_eq!(sent, 4);
	}

	/// When the daemon stops reading and the send queue exceeds its budget,
	/// `Socket::send` returns immediately (never blocking on a condvar) and
	/// closes the stalled connection.
	#[cfg(unix)]
	#[test]
	fn socket_overflow_returns_immediately_and_closes_connection() {
		let (ours, _daemons) = std::os::unix::net::UnixStream::pair().expect("pair");
		let socket = Socket::open(ours, 1024).expect("writer");
		let input = |pane, len| Request::Input { pane, bytes: Bytes::from(vec![b'x'; len]) };
		// Frame 1 stalls the writer thread in the kernel socket buffer.
		socket.send(&input(1, 8 << 20));
		// Wait briefly for the writer thread to pop frame 1 and block in write.
		let deadline = Instant::now() + Duration::from_secs(2);
		while socket.queued.waiting() != Some(0) && Instant::now() < deadline {
			std::thread::sleep(Duration::from_millis(2));
		}
		// Frame 2 queues within the 1024-byte budget while writer is stalled.
		socket.send(&input(2, 600));
		assert!(!socket.queued.is_closed());
		// Frame 3 overflows the budget: must return immediately and close queue.
		let start = Instant::now();
		socket.send(&input(3, 600));
		assert!(start.elapsed() < Duration::from_millis(500), "send must not block");
		assert!(socket.queued.is_closed(), "overflow transitions queue to closed");
	}

	/// Classified replies accumulate consumer bits; the batch signal adds none.
	#[test]
	fn daemon_batches_wake_only_their_consumers() {
		let (client, _) = recording(wire::SQLITE_LEVEL, None);
		let signals = Arc::new(AtomicUsize::new(0));
		let counted = Arc::clone(&signals);
		let woken = Woken::new(
			stencil_thread::Wake::new(move || {
				counted.fetch_add(1, Ordering::Relaxed);
			}),
			None,
		);
		client.set_woken(woken.clone());
		assert!(woken.take().has(Source::All));
		let replies = [
			(Reply::Output { pane: 1, bytes: Bytes::new(), seq: 1 }, Source::Session),
			(Reply::Sqlite { id: 0, json: String::new() }, Source::Sqlite),
			(Reply::Notebook { id: 0, json: String::new() }, Source::Notebooks),
			(Reply::Omp { id: 0, json: String::new() }, Source::Carly),
			(Reply::Procs { id: 0, json: String::new() }, Source::Procs),
			(Reply::Profile { id: 0, json: String::new() }, Source::Profiles),
			(
				Reply::Dir {
					id:      0,
					root:    String::new(),
					entries: Vec::new(),
					done:    true,
					error:   None,
				},
				Source::Browse,
			),
		];
		for (index, (reply, expected)) in replies.into_iter().enumerate() {
			client.shared.apply(reply);
			assert_eq!(signals.load(Ordering::Relaxed), index + 1);
			client.shared.wake();
			assert_eq!(signals.load(Ordering::Relaxed), index + 2);
			let sources = woken.take();
			for source in [
				Source::All,
				Source::Session,
				Source::Sqlite,
				Source::Notebooks,
				Source::Carly,
				Source::Procs,
				Source::Profiles,
				Source::Browse,
				Source::FileTree,
				Source::Git,
				Source::Screen,
				Source::Files,
				Source::Canvases,
				Source::Open,
			] {
				assert_eq!(sources.has(source), source as u8 == expected as u8);
			}
		}
		client
			.shared
			.apply(Reply::Output { pane: 1, bytes: Bytes::new(), seq: 1 });
		client
			.shared
			.apply(Reply::Sqlite { id: 0, json: String::new() });
		client.shared.wake();
		let sources = woken.take();
		assert!(sources.has(Source::Session));
		assert!(sources.has(Source::Sqlite));
		assert!(!sources.has(Source::All));
		assert!(!sources.has(Source::Browse));
	}

	/// Wiring drains queued news, while lifecycle and unknown replies reconcile
	/// all queues.
	#[test]
	fn lifecycle_and_unclassified_replies_wake_all_consumers() {
		let (client, _) = recording(wire::SQLITE_LEVEL, None);
		let signals = Arc::new(AtomicUsize::new(0));
		let counted = Arc::clone(&signals);
		client.set_wake(stencil_thread::Wake::new(move || {
			counted.fetch_add(1, Ordering::Relaxed);
		}));
		client
			.shared
			.push(Update::Layout { json: String::new(), revision: 0 });
		client.shared.wake();
		assert_eq!(signals.load(Ordering::Relaxed), 2);

		let woken = Woken::new(stencil_thread::Wake::Noop, None);
		woken.take();
		woken.mark(Source::Sqlite);
		client.set_woken(woken.clone());
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client
			.shared
			.apply(Reply::Error { id: 0, error: String::new() });
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client.shared.push(Update::Link(LinkState::Connected));
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client.shared.push(Update::Lost);
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client.shared.end_pending("lost");
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client.shared.end_feed();
		assert!(woken.take().has(Source::All));
		woken.mark(Source::Sqlite);
		client.shared.reopen_sqlites();
		assert!(woken.take().has(Source::All));
	}

	/// Open dispatch reaches both consumers, and synthetic engine answers stay
	/// narrow.
	#[test]
	fn open_and_synthetic_engine_wakes_reach_their_consumers() {
		use stencil_db::sqlite::ops::Engine as _;

		let (client, _) = sqlite_client();
		let woken = Woken::new(stencil_thread::Wake::Noop, None);
		client.set_woken(woken.clone());
		woken.take();
		client
			.shared
			.apply(Reply::OpenCall { call: 1, request: String::new() });
		let sources = woken.take();
		assert!(sources.has(Source::Session));
		assert!(sources.has(Source::Open));
		assert!(!sources.has(Source::All));
		assert!(!sources.has(Source::Sqlite));
		client
			.shared
			.apply(Reply::Open { id: 0, reply: String::new() });
		assert!(woken.take().has(Source::All));

		client.notebook_session(1).wake();
		let sources = woken.take();
		assert!(sources.has(Source::Notebooks));
		assert!(!sources.has(Source::All));
		assert!(!sources.has(Source::Session));
		client.shared.sqlite_down.store(true, Ordering::Relaxed);
		client.sqlite_session(2).submit(sqlite_open());
		let sources = woken.take();
		assert!(sources.has(Source::Sqlite));
		assert!(!sources.has(Source::All));
		assert!(!sources.has(Source::Session));
	}

	/// Two launches that each found no daemon and started one open windows
	/// of their own once it listens, not one window twice.
	#[test]
	fn launches_racing_the_daemons_start_open_windows_of_their_own() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = super::super::private_socket(dir.path());
		let launches = [(); 2].map(|()| {
			let socket = socket.clone();
			stencil_thread::Builder::new("test-launch", stencil_thread::Qos::User)
				.spawn(move || {
					Client::await_daemon(&socket, "", Duration::from_secs(10), Attach::Fresh)
				})
				.expect("spawn")
		});
		stencil_thread::Builder::new("test-daemon", stencil_thread::Qos::User)
			.spawn(move || super::super::serve(&socket))
			.expect("spawn");
		let attached: Vec<(Client, Welcome)> = launches
			.into_iter()
			.map(|launch| launch.join().expect("launch").expect("attached"))
			.collect();
		let mut keys: Vec<Option<&str>> = attached.iter().map(|(_, w)| w.window.as_deref()).collect();
		keys.sort_unstable();
		assert_eq!(keys, [Some(""), Some("2")]);
	}

	/// A window that `tern restart` relaunched says hello while the daemon
	/// becomes the installed build in place: the old image drops it
	/// unwelcomed, the new one answers past a handshake's wait. The window
	/// attaches instead of taking the daemon for an older build's.
	#[cfg(unix)]
	#[test]
	fn a_window_attaches_through_a_daemon_handing_itself_over() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = super::super::private_socket(dir.path());
		let listener = std::os::unix::net::UnixListener::bind(&socket).expect("listens");
		let daemon = stencil_thread::Builder::new("test-hand-over", stencil_thread::Qos::User)
			.spawn(move || {
				let (mut old, _) = listener.accept().expect("the old image accepts");
				wire::read_frame(&mut old).expect("the hello");
				drop(old);
				thread::sleep(HANDSHAKE + Duration::from_millis(500));
				let (mut new, _) = listener.accept().expect("the new image accepts");
				wire::read_frame(&mut new).expect("the hello again");
				let welcome = Reply::Welcome {
					ids:      1 << 20,
					layout:   None,
					panes:    0,
					identity: Identity::local(),
					conn:     7,
					build:    None,
					version:  wire::VERSION,
					plugins:  None,
					window:   Some(String::new()),
					room:     None,
				};
				wire::write_frame(&mut new, &welcome.frame().expect("encodes")).expect("welcomes");
				new
			})
			.expect("spawn");
		let (_client, welcome) =
			Client::connect_window(&socket, "", Attach::Restore).expect("the window attaches");
		assert_eq!(welcome.conn, 7);
		drop(daemon.join());
	}

	/// A daemon that holds the socket but takes no connection (it is
	/// becoming another build in place) is silent, not missing: the window
	/// waits for it instead of starting another or running its programs
	/// itself.
	#[cfg(unix)]
	#[test]
	fn a_hello_nobody_takes_is_silent() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = super::super::private_socket(dir.path());
		let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("listens");
		let error = Client::connect_window(&socket, "", Attach::Fresh)
			.map(drop)
			.expect_err("nobody answers");
		assert!(matches!(ConnectError::from(error), ConnectError::Silent));
	}

	/// Why [`Refusing`] cannot become another build in place.
	#[cfg(unix)]
	const NO_HANDOFF: &str = "cannot write the handoff file";

	/// A daemon that answers an upgrade in place with why it cannot
	/// ([`NO_HANDOFF`]) and keeps every request it gets.
	#[cfg(unix)]
	struct Refusing {
		/// What it got.
		sent:   Arc<Mutex<Vec<Request>>>,
		/// The client's side it answers.
		shared: Weak<Shared>,
	}

	#[cfg(unix)]
	impl Transport for Refusing {
		fn send(&self, request: &Request) {
			self.sent.lock().push(request.clone());
			if let (Request::Upgrade { id, .. }, Some(shared)) = (request, self.shared.upgrade()) {
				shared.apply(Reply::Error { id: *id, error: String::from(NO_HANDOFF) });
			}
		}

		fn close(&self) {}

		fn rtt(&self) -> Option<Duration> {
			None
		}
	}

	/// A restart that may only keep the daemon's programs running leaves a
	/// daemon that cannot become this build in place running unchanged,
	/// saying why: it is never asked to stop.
	#[cfg(unix)]
	#[test]
	fn a_restart_keeping_programs_never_stops_a_daemon_that_cannot_hand_over() {
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new_cyclic(|this| {
			Shared::new(Refusing { sent: Arc::clone(&sent), shared: this.clone() })
		});
		shared.welcomed(0, wire::VERSION, None);
		let client = Client::from_shared(shared);

		let refused = client.restart_unattached(wire::HANDOFF, Programs::Keep);
		assert_eq!(refused, Err(RestartError::Kept(String::from(NO_HANDOFF))));
		let requests = std::mem::take(&mut *sent.lock());
		assert!(matches!(requests.as_slice(), [Request::Upgrade { .. }]), "{requests:?}");

		let too_old = client.restart_unattached(wire::HANDOFF - 1, Programs::Keep);
		assert!(matches!(too_old, Err(RestartError::Kept(_))), "{too_old:?}");
		let requests = std::mem::take(&mut *sent.lock());
		assert!(requests.is_empty(), "nothing asked of a daemon too old: {requests:?}");
	}

	/// An omp session's answers come by ticket; a cancelled post's and
	/// unknown ones are dropped; moving to a new connection fails the posts
	/// in flight as lost, and only new posts are answered there.
	#[test]
	fn omp_posts_answer_by_ticket_and_a_reattach_fails_those_in_flight_as_lost() {
		use crate::daemon::omp::{OmpReply, OmpRequest};

		let posted = |ticket, result| Reply::Omp {
			id:   1,
			json: serde_json::to_string(&OmpReply::Posted { ticket, result }).unwrap(),
		};
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		let client = Client::from_shared(Arc::clone(&shared));
		let mut session = client.omp_session();
		let body = serde_json::json!({ "model": "@smol" });
		for ticket in 1..=4 {
			session.post(ticket, "/v1/chat/completions", &body, Duration::from_secs(60));
		}
		let Some(Request::Omp { id: 1, json }) = sent.lock().first().cloned() else {
			panic!("no post sent: {:?}", sent.lock());
		};
		assert_eq!(serde_json::from_str::<OmpRequest>(&json).unwrap(), OmpRequest::Post {
			ticket:     1,
			path:       String::from("/v1/chat/completions"),
			body:       body.clone(),
			timeout_ms: 60_000,
		});
		session.cancel(3);
		shared.apply(posted(2, Ok(serde_json::json!("two"))));
		shared.apply(posted(3, Ok(serde_json::json!("cancelled"))));
		shared.apply(posted(9, Ok(serde_json::json!("never posted"))));
		assert_eq!(session.drain(), [(2, Ok(serde_json::json!("two")))]);

		// A redial: tickets 1 and 4 were in flight on the old connection.
		let moved = Arc::new(Mutex::new(Vec::new()));
		let next = Client::from_shared(Arc::new(Shared::new(Recorder(Arc::clone(&moved)))));
		session.reattach(&next);
		let mut lost = session.drain();
		lost.sort_by_key(|(ticket, _)| *ticket);
		assert_eq!(lost, [(1, Err(OmpFailure::Lost)), (4, Err(OmpFailure::Lost))]);
		assert!(moved.lock().is_empty(), "nothing is asked again");
		// A late answer on the old connection reaches nobody.
		shared.apply(posted(1, Ok(serde_json::json!("late"))));
		session.post(5, "/v1/chat/completions", &body, Duration::from_secs(60));
		next.shared.apply(posted(5, Ok(serde_json::json!("five"))));
		assert_eq!(session.drain(), [(5, Ok(serde_json::json!("five")))]);
		// Dropping it closes it on the host.
		drop(session);
		let Some(Request::Omp { id: 1, json }) = moved.lock().last().cloned() else {
			panic!("no close sent");
		};
		assert_eq!(serde_json::from_str::<OmpRequest>(&json).unwrap(), OmpRequest::Close);
	}

	/// Only a daemon at [`wire::CARLY_LEVEL`] hosts Carly.
	#[test]
	fn runs_carly_only_from_its_level() {
		let shared = Arc::new(Shared::new(Recorder(Arc::default())));
		let client = Client::from_shared(Arc::clone(&shared));
		shared.level.store(wire::CARLY_LEVEL - 1, Ordering::Relaxed);
		assert!(client.runs_omp());
		assert!(!client.runs_carly());
		shared.level.store(wire::CARLY_LEVEL, Ordering::Relaxed);
		assert!(client.runs_carly());
	}

	/// The notebook requests `sent` holds, by session.
	fn notebook_sent(
		sent: &Mutex<Vec<Request>>,
	) -> Vec<(u64, crate::daemon::notebook::NotebookRequest)> {
		sent
			.lock()
			.iter()
			.filter_map(|request| match request {
				Request::Notebook { id, json } => Some((*id, serde_json::from_str(json).unwrap())),
				_ => None,
			})
			.collect()
	}

	/// A notebook session's reconnect attaches again after the last event
	/// applied, a replay of one applied is dropped, and once the daemon says
	/// which requests its kernel saw, the queued ones above that go again,
	/// in order.
	#[test]
	fn a_reconnect_attaches_after_the_last_event_and_sends_the_unseen_requests() {
		use stencil_notebook::kernel::{Event, Execute, Kind, Request as KernelRequest};

		use crate::daemon::notebook::{NotebookReply, NotebookRequest, Running};

		let reply = |reply: &NotebookReply| Reply::Notebook {
			id:   1,
			json: serde_json::to_string(reply).unwrap(),
		};
		let execute =
			|id| KernelRequest::Execute { id, code: format!("x = {id}"), options: Execute::default() };
		let running = |seen, seq| Running {
			python: String::from("/usr/bin/python3"),
			info: None,
			seen,
			outstanding: vec![(seen, Kind::Execute)],
			seq,
		};
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.level.store(wire::NOTEBOOK_LEVEL, Ordering::Relaxed);
		let client = Client::from_shared(Arc::clone(&shared));
		assert!(client.runs_notebooks());
		let session = client.notebook_session(7);
		session.send(&NotebookRequest::Start {
			block:         7,
			nonce:         client.nonce(),
			python:        None,
			dir:           String::from("/srv"),
			figure_format: stencil_notebook::kernel::FigureFormat::Png,
		});
		shared.apply(reply(&NotebookReply::Started(Ok(running(0, 0)))));
		for id in 1..=3 {
			session.send(&NotebookRequest::Kernel(execute(id)));
		}
		let done = |request| Event::Done {
			request,
			status: stencil_notebook::kernel::Done::Ok,
			count: Some(1),
		};
		shared.apply(reply(&NotebookReply::Event { seq: 1, event: done(1) }));
		shared.apply(reply(&NotebookReply::Event { seq: 1, event: done(1) }));
		assert_eq!(session.take_events(), [done(1)]);
		assert!(matches!(&session.take()[..], [NotebookReply::Started(Ok(_))]));

		// The link drops; one more request is made meanwhile.
		session.send(&NotebookRequest::Kernel(execute(4)));
		let moved = Arc::new(Mutex::new(Vec::new()));
		let next = Client::from_shared(Arc::new(Shared::new(Recorder(Arc::clone(&moved)))));
		next
			.shared
			.level
			.store(wire::NOTEBOOK_LEVEL, Ordering::Relaxed);
		session.reattach(&next);
		assert_eq!(notebook_sent(&moved), [(1, NotebookRequest::Attach {
			block: 7,
			nonce: client.nonce(),
			seq:   Some(1),
		})]);
		// The parked kernel had forwarded request 2: 3 and 4 go again.
		next.shared.apply(Reply::Notebook {
			id:   1,
			json: serde_json::to_string(&NotebookReply::Attached { running: Some(running(2, 3)) })
				.unwrap(),
		});
		let again: Vec<NotebookRequest> = notebook_sent(&moved)
			.into_iter()
			.skip(1)
			.map(|(_, r)| r)
			.collect();
		assert_eq!(again, [NotebookRequest::Kernel(execute(3)), NotebookRequest::Kernel(execute(4))]);

		// The host's Tern restarted: the next attach finds nothing, and the
		// kernel is reported lost once.
		next.shared.reopen_notebooks();
		next.shared.apply(Reply::Notebook {
			id:   1,
			json: serde_json::to_string(&NotebookReply::Attached { running: None }).unwrap(),
		});
		assert!(session.take_lost());
		assert!(!session.take_lost());
		drop(session);
		assert_eq!(
			notebook_sent(&moved).last().map(|(_, r)| r.clone()),
			Some(NotebookRequest::Close)
		);
	}

	/// Below [`wire::NOTEBOOK_LEVEL`] a daemon runs no kernels and hears
	/// nothing of a notebook session.
	#[test]
	fn below_the_notebook_level_nothing_is_sent() {
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared
			.level
			.store(wire::NOTEBOOK_LEVEL - 1, Ordering::Relaxed);
		let client = Client::from_shared(Arc::clone(&shared));
		assert!(!client.runs_notebooks());
		let session = client.notebook_session(7);
		session.send(&crate::daemon::notebook::NotebookRequest::Attach {
			block: 7,
			nonce: client.nonce(),
			seq:   None,
		});
		drop(session);
		assert!(notebook_sent(&sent).is_empty());
	}

	/// The SQLite session requests among `sent`, with their session ids.
	fn sqlite_sent(
		sent: &Arc<Mutex<Vec<Request>>>,
	) -> Vec<(u64, crate::daemon::sqlite::SqliteRequest)> {
		sent
			.lock()
			.iter()
			.filter_map(|request| match request {
				Request::Sqlite { id, json } => Some((*id, serde_json::from_str(json).unwrap())),
				_ => None,
			})
			.collect()
	}

	/// A SQLite reply for session 1.
	fn sqlite_reply(reply: &crate::daemon::sqlite::SqliteReply) -> Reply {
		Reply::Sqlite { id: 1, json: serde_json::to_string(reply).unwrap() }
	}

	/// A client at the SQLite level recording what it sends.
	fn sqlite_client() -> (Client, Arc<Mutex<Vec<Request>>>) {
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.level.store(wire::SQLITE_LEVEL, Ordering::Relaxed);
		(Client::from_shared(shared), sent)
	}

	/// An open of `/srv/a.db`.
	fn sqlite_open() -> stencil_db::sqlite::ops::Op {
		stencil_db::sqlite::ops::Op::Open {
			target:  stencil_db::sqlite::conn::Target::file("/srv/a.db"),
			options: stencil_db::sqlite::conn::OpenOptions::default(),
			quotes:  stencil_db::sqlite::ident::Quotes::default(),
			project: None,
		}
	}

	/// After an open, a reattach resumes the engine after the last event
	/// applied, and `Resumed` sends the ops after the last one it got again,
	/// in order.
	#[test]
	fn a_sqlite_reattach_resumes_after_the_last_event_and_resends_the_unseen_ops() {
		use stencil_db::sqlite::ops::{Engine, Event, Landed, Op, Reply as OpReply, Status};

		use crate::daemon::sqlite::{SqliteReply, SqliteRequest};

		let (client, sent) = sqlite_client();
		assert!(client.runs_sqlite());
		let session = client.sqlite_session(7);
		let open = session.submit(sqlite_open());
		assert!(
			matches!(&sqlite_sent(&sent)[..], [(1, SqliteRequest::Open { ticket, block: 7, caps, .. })]
			if *ticket == open && caps.bytes == Some(crate::daemon::sqlite::REMOTE_PAGE_BYTES))
		);
		let write = session.submit(Op::Write);
		let undo = session.submit(Op::Undo);
		let landed = OpReply::Landed(Landed {
			result: Ok(String::new()),
			status: Status { dirty: true, ..Status::default() },
			schema: None,
		});
		client.shared.apply(sqlite_reply(&SqliteReply::Event {
			seq:    1,
			ticket: write,
			event:  Event::Done(Box::new(landed)),
		}));
		assert!(session.busy());

		let (next, moved) = sqlite_client();
		session.reattach(&next);
		assert!(
			matches!(&sqlite_sent(&moved)[..], [(1, SqliteRequest::Resume { nonce, block: 7, seen: 1 })]
			if *nonce == client.nonce())
		);
		// The parked engine got the write but not the undo: it goes again.
		next
			.shared
			.apply(sqlite_reply(&SqliteReply::Resumed { ticket: write }));
		let again = sqlite_sent(&moved);
		assert!(matches!(&again[1..], [(1, SqliteRequest::Op { ticket, op })]
			if *ticket == undo && matches!(**op, Op::Undo)));
		drop(session);
		assert!(matches!(sqlite_sent(&moved).last(), Some((1, SqliteRequest::Close))));
	}

	/// A lost engine fails its outstanding ops with the reason, reported
	/// once; so does a dropped link for ops submitted while it is down.
	#[test]
	fn a_lost_sqlite_engine_fails_its_outstanding_ops() {
		use stencil_db::sqlite::ops::{Engine, Event, Op, Reply as OpReply};

		use crate::daemon::sqlite::SqliteReply;

		let (client, _sent) = sqlite_client();
		let session = client.sqlite_session(7);
		session.submit(sqlite_open());
		let write = session.submit(Op::Write);
		client
			.shared
			.apply(sqlite_reply(&SqliteReply::Lost(String::from("expired"))));
		let drained = session.drain();
		assert_eq!(drained.len(), 2);
		assert!(matches!(&drained[1], (ticket, Event::Done(reply))
			if *ticket == write && matches!(&**reply, OpReply::Landed(l) if l.result.as_ref().err().map(String::as_str) == Some("expired"))));
		assert!(!session.busy());
		assert_eq!(session.take_lost().as_deref(), Some("expired"));
		assert_eq!(session.take_lost(), None);

		client.shared.end_pending("the connection dropped");
		let undo = session.submit(Op::Undo);
		assert!(matches!(&session.drain()[..], [(ticket, Event::Done(reply))]
			if *ticket == undo && matches!(&**reply, OpReply::Landed(l) if l.result.as_ref().err().map(String::as_str) == Some(SQLITE_UNREACHABLE))));
	}

	/// Events reach `drain` under their tickets once (a replay is dropped),
	/// and log entries reach the mirror.
	#[test]
	fn sqlite_events_drain_by_ticket_and_the_log_is_mirrored() {
		use stencil_db::sqlite::{
			conn::{Entry, Source},
			ops::{Engine, Event, Op},
		};

		use crate::daemon::sqlite::SqliteReply;

		let (client, _sent) = sqlite_client();
		let session = client.sqlite_session(7);
		session.submit(sqlite_open());
		let count = session.submit(Op::Write);
		let progress = || Event::Progress { done: 1, total: Some(2) };
		for _ in 0..2 {
			client.shared.apply(sqlite_reply(&SqliteReply::Event {
				seq:    1,
				ticket: count,
				event:  progress(),
			}));
		}
		client
			.shared
			.apply(sqlite_reply(&SqliteReply::Log(vec![Entry {
				source: Source::App,
				sql:    String::from("SELECT 1;"),
			}])));
		assert!(matches!(
			&session.drain()[..],
			[(ticket, Event::Progress { done: 1, total: Some(2) })] if *ticket == count
		));
		let logged = session.log().entries(Source::App);
		assert_eq!(logged.len(), 1);
		assert_eq!(logged[0].sql, "SELECT 1;");
		assert_eq!(session.chunk(5000), crate::daemon::sqlite::REMOTE_CHUNK);
	}

	/// Below [`wire::SQLITE_LEVEL`] a daemon runs no SQLite sessions and
	/// hears nothing of one.
	#[test]
	fn below_the_sqlite_level_nothing_is_sent() {
		use stencil_db::sqlite::ops::Engine;

		let (client, sent) = sqlite_client();
		client
			.shared
			.level
			.store(wire::SQLITE_LEVEL - 1, Ordering::Relaxed);
		assert!(!client.runs_sqlite());
		let session = client.sqlite_session(7);
		session.submit(sqlite_open());
		drop(session);
		assert!(sqlite_sent(&sent).is_empty());
	}

	/// A hosted Carly's replies are taken in order, a replay of one seen is
	/// dropped, and a reattach opens her again without taking her, after
	/// the last reply seen.
	#[test]
	fn a_reattach_opens_the_hosted_carly_again_after_what_was_seen() {
		use stencil_carly::remote::{Open, Reply as CarlyReply, Request as CarlyRequest, State};

		use crate::daemon::omp::{OmpReply, OmpRequest};

		let reply = |reply| Reply::Omp {
			id:   1,
			json: serde_json::to_string(&OmpReply::Agent(reply)).unwrap(),
		};
		let events = |seq| CarlyReply::Events { seq, events: Vec::new(), state: State::default() };
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		let client = Client::from_shared(Arc::clone(&shared));
		let mut session = client.omp_session();
		let open = Open {
			take:      true,
			seen:      None,
			model:     String::from("@smol"),
			host:      stencil_carly::prompt::Host::default(),
			tools:     Vec::new(),
			heartbeat: None,
		};
		session.agent(CarlyRequest::Open(open.clone()));
		shared.apply(reply(events(1)));
		shared.apply(reply(events(2)));
		shared.apply(reply(events(2)));
		assert_eq!(session.take_agent(), [events(1), events(2)]);

		let moved = Arc::new(Mutex::new(Vec::new()));
		let next = Client::from_shared(Arc::new(Shared::new(Recorder(Arc::clone(&moved)))));
		session.reattach(&next);
		let Some(Request::Omp { json, .. }) = moved.lock().first().cloned() else {
			panic!("no open sent again");
		};
		let again = Open { take: false, seen: Some(2), ..open };
		assert_eq!(
			serde_json::from_str::<OmpRequest>(&json).unwrap(),
			OmpRequest::Agent(CarlyRequest::Open(again))
		);
	}

	/// A mirror takes what the daemon's prompt engine sends: a pane whose
	/// screen came takes it when the session applies the update, one whose
	/// screen is still on its way with that screen — but not what came
	/// before the screen, which carries it already. The config a window
	/// gives goes to the daemon and to the panes it starts.
	#[test]
	fn mirrors_take_the_daemons_prompt_values_and_config_in_order_with_their_screens() {
		use stencil_term::{Layout, PromptStyle, Values};

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		let client = Client::from_shared(Arc::clone(&shared));
		let mut config = PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() };
		config.parts.layout = Some(Layout { left: vec![String::from("vcs")], right: vec![] });
		client.prompt_config(config.clone());
		assert_eq!(sent.lock().last(), Some(&Request::PromptConfig(config.clone())));
		let values = |cwd: &str| Arc::new(Values { cwd: cwd.to_owned(), ..Values::default() });

		// A pane this window starts takes the config at once.
		let spawn = Spawn {
			pane:      3,
			cwd:       String::from("/"),
			program:   String::new(),
			args:      Vec::new(),
			cols:      20,
			rows:      4,
			theme:     None,
			keep_open: false,
			prompt:    Some(PromptStyle::Lean),
			plugin:    None,
			limits:    None,
		};
		// While a preview shows, a new pane takes it; a commit ends it.
		let rainbow = PromptConfig { style: PromptStyle::Rainbow, ..config.clone() };
		client.prompt_preview(Some(rainbow.clone()));
		assert_eq!(sent.lock().last(), Some(&Request::PromptPreview(Some(rainbow.clone()))));
		let previewed = client.spawn(Spawn { pane: 9, ..spawn.clone() }, Config::default());
		assert_eq!(*previewed.screen().prompt_config(), rainbow);
		client.prompt_config(config.clone());
		let mut term = client.spawn(spawn, Config::default());
		assert_eq!(*term.screen().prompt_config(), config);
		shared.apply(Reply::PromptValues { pane: 3, values: values("/a") });
		assert_eq!(shared.updates.lock().last(), Some(&Update::Prompt { pane: 3 }));
		let news = client.take_prompt(3).expect("news");
		assert_eq!(news.values, Some(values("/a")));
		news.apply(term.screen_mut());
		assert_eq!(client.take_prompt(3), None, "taken");

		// Another pane: what came before its screen is dropped, what came
		// after reaches it with the screen.
		shared.apply(Reply::PromptValues { pane: 4, values: values("/old") });
		let screen = stencil_term::Screen::new(20, 4);
		shared.apply(Reply::Snapshot {
			pane:      4,
			cols:      20,
			rows:      4,
			exited:    None,
			keep_open: false,
			screen:    Bytes::from(screen.save()),
		});
		assert_eq!(client.take_prompt(4), None, "the screen carries it");
		let other = PromptConfig { style: PromptStyle::Lean, ..PromptConfig::default() };
		shared.apply(Reply::PromptConfig { pane: 4, config: other.clone() });
		let term = client.take_terminal(4, Config::default()).expect("screen");
		assert_eq!(*term.screen().prompt_config(), other);
		assert_eq!(client.take_prompt(4), None, "taken with the screen");
	}

	/// The git requests sent, decoded.
	fn git_sent(sent: &Mutex<Vec<Request>>) -> Vec<super::super::git::GitRequest> {
		sent
			.lock()
			.iter()
			.filter_map(|r| match r {
				Request::Git { json, .. } => serde_json::from_str(json).ok(),
				_ => None,
			})
			.collect()
	}

	/// A dropped link fails the operations in flight and any asked while
	/// it is down (their answers could never come), sends nothing until the
	/// reconnect, then reopens each engine before anything else reaches it
	/// and asks again the reads and finds that were unanswered; only a link
	/// gone for good fails finds.
	#[test]
	fn a_reconnect_reopens_git_engines_before_their_reads_and_finds() {
		use super::super::git::GitRequest;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_LEVEL, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let found = Arc::new(Mutex::new(None));
		let into = Arc::clone(&found);
		let done = Box::new(move |root| *into.lock() = Some(root));
		link.find(Path::new("/srv/x"), &GitConfig::default(), done);
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		let open = engine.submit(Job::Open);
		let op = engine.submit(Job::Op(Op::StageAll));
		let detail = engine.submit(Job::RepoPrefs);
		assert!(open < op && op < detail);
		assert_eq!(git_sent(&sent).len(), 4, "find, open, op, read");
		sent.lock().clear();

		shared.end_pending("gone");
		assert_eq!(*found.lock(), None, "a find waits for the reconnect");
		let lost = |op| Event::Done { op, result: Err(String::from(GIT_LOST)) };
		assert_eq!(engine.drain(), vec![(op, lost(Op::StageAll))]);
		// Asked while down: an operation fails at once, a read waits.
		let late_op = engine.submit(Job::Op(Op::StageAll));
		let late_read = engine.submit(Job::HeadMessage);
		assert_eq!(engine.drain(), vec![(late_op, lost(Op::StageAll))]);
		assert!(git_sent(&sent).is_empty(), "nothing goes out while the link is down");

		shared.reopen_gits();
		let again = git_sent(&sent);
		assert!(matches!(again[0], GitRequest::Open { ticket, .. } if ticket == open), "{again:?}");
		let jobs: Vec<u64> = again
			.iter()
			.filter_map(|r| match r {
				GitRequest::Job { ticket, .. } => Some(*ticket),
				_ => None,
			})
			.collect();
		assert_eq!(jobs, vec![detail, late_read], "unanswered reads, after the open");
		assert!(matches!(again.last(), Some(GitRequest::Find { .. })), "{again:?}");

		// An answered read is not asked again.
		let prefs = Event::Failed { what: "repository preferences".into(), error: String::new() };
		let reply = super::super::git::GitReply::Event { ticket: detail, event: prefs };
		let id = *shared
			.git_line()
			.tracks
			.lock()
			.keys()
			.next()
			.expect("a session");
		shared.git_reply(id, &serde_json::to_string(&reply).expect("json"));
		sent.lock().clear();
		shared.end_pending("gone");
		shared.reopen_gits();
		let tickets: Vec<u64> = git_sent(&sent)
			.iter()
			.filter_map(|r| match r {
				GitRequest::Job { ticket, .. } => Some(*ticket),
				_ => None,
			})
			.collect();
		assert_eq!(tickets, vec![late_read]);

		shared.end_feed();
		assert_eq!(*found.lock(), Some(Err(String::from(GIT_LOST))), "gone for good");
		drop(engine);
		assert!(shared.git_line().tracks.lock().is_empty());
	}

	/// Refreshes the engine coalesces leave no ticket behind, and a
	/// reconnect reopens the engine at the history its view paged in (an
	/// answered `Job::Snapshot`'s limit), asking again neither snapshots
	/// nor refreshes (the reopen reads a snapshot).
	#[test]
	fn a_reconnect_keeps_the_paged_history_and_reads_one_snapshot() {
		use super::super::git::{GitReply, GitRequest};

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_LEVEL, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		let open = engine.submit(Job::Open);
		let id = *shared
			.git_line()
			.tracks
			.lock()
			.keys()
			.next()
			.expect("a session");
		let track = Arc::clone(&shared.git_line().tracks.lock()[&id]);
		assert!(matches!(
			track.open(),
			Some(GitRequest::Open { limit: stencil_git::worker::DEFAULT_LIMIT, .. })
		));

		let paged = engine.submit(Job::Snapshot { limit: 800 });
		let answer = Event::Failed { what: "snapshot".into(), error: String::new() };
		let reply = GitReply::Event { ticket: paged, event: answer };
		shared.git_reply(id, &serde_json::to_string(&reply).expect("json"));
		let refreshes: Vec<u64> = (0..3).map(|_| engine.submit(Job::Refresh)).collect();
		let pending: Vec<u64> = track.reads.lock().keys().copied().collect();
		assert_eq!(pending, refreshes[2..], "only the newest refresh waits");

		sent.lock().clear();
		shared.end_pending("gone");
		shared.reopen_gits();
		let again = git_sent(&sent);
		assert_eq!(again.len(), 1, "{again:?}");
		assert!(
			matches!(again[0], GitRequest::Open { ticket, limit: 800, .. } if ticket == open),
			"{again:?}"
		);
		assert!(track.reads.lock().is_empty());
	}

	/// A daemon reached again that runs no git (an older build) gets no
	/// git requests.
	#[test]
	fn a_reconnect_to_a_daemon_without_git_sends_it_none() {
		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_LEVEL, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		engine.submit(Job::Open);
		shared.end_pending("gone");
		sent.lock().clear();
		shared.welcomed(0, super::super::wire::GIT_LEVEL - 1, None);
		shared.reopen_gits();
		assert!(!shared.runs_git());
		assert!(git_sent(&sent).is_empty());
	}

	/// Below [`super::super::wire::GIT_HOST_LEVEL`] a create, a staging
	/// units read and an avatar ask are answered here ("too old", or the
	/// initials) without sending anything.
	#[test]
	fn a_daemon_too_old_to_host_git_gets_no_create_staging_or_avatar_asks() {
		use stencil_git::repos::Create;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_HOST_LEVEL - 1, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let created = Arc::new(Mutex::new(None));
		let into = Arc::clone(&created);
		let how = Create::Init { dir: "/srv/new".into(), branch: String::from("main") };
		link.create(how, &GitConfig::default(), Box::new(move |root| *into.lock() = Some(root)));
		let why = created
			.lock()
			.take()
			.expect("answered at once")
			.expect_err("too old");
		assert!(why.starts_with("box runs an older Tern"), "{why}");
		assert!(why.ends_with("to create repositories there."), "{why}");

		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		engine.submit(Job::Open);
		sent.lock().clear();
		let units = engine.submit(Job::StageUnits { tracked: Vec::new(), untracked: Vec::new() });
		let drained = engine.drain();
		assert!(
			matches!(&drained[..], [(t, Event::StageUnits(Err(why)))]
				if *t == units && why.ends_with("to use AI staging there.")),
			"{drained:?}"
		);
		link.avatar("a@example.com", None);
		assert!(link.avatars().is_empty());
		assert!(git_sent(&sent).is_empty(), "nothing goes out");
	}

	/// Below [`super::super::wire::GIT_BLOB_LEVEL`] a stored file read is
	/// answered here ("too old") without sending anything; from it on it
	/// goes out.
	#[test]
	fn a_daemon_too_old_to_read_blobs_gets_no_blob_reads() {
		use stencil_git::asset::Blob;

		use super::super::git::GitRequest;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_BLOB_LEVEL - 1, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		engine.submit(Job::Open);
		sent.lock().clear();
		let spec = String::from("HEAD:m.glb");
		let read = engine.submit(Job::Blob { spec: spec.clone() });
		let drained = engine.drain();
		assert!(
			matches!(&drained[..], [(t, Event::Blob { spec: s, blob: Blob::Failed(why) })]
				if *t == read && *s == spec && why.ends_with("to show stored files there.")),
			"{drained:?}"
		);
		assert!(git_sent(&sent).is_empty(), "nothing goes out");

		shared.welcomed(0, super::super::wire::GIT_BLOB_LEVEL, None);
		let read = engine.submit(Job::Blob { spec: spec.clone() });
		assert!(
			git_sent(&sent).iter().any(|r| matches!(
				r,
				GitRequest::Job { ticket, job: Job::Blob { spec: s } } if *ticket == read && *s == spec
			)),
			"{:?}",
			git_sent(&sent)
		);
	}

	/// Below [`super::super::wire::GIT_PEEK_LEVEL`] a diff preview (which
	/// such a daemon drops unanswered) is answered here as unsupported, with
	/// no error and nothing sent; from it on it goes out.
	#[test]
	fn a_daemon_too_old_to_read_previews_gets_none_and_the_preview_falls_back() {
		use stencil_git::{
			model::{DiffRequest, Scope},
			worker::Peeked,
		};

		use super::super::git::GitRequest;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_PEEK_LEVEL - 1, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		engine.submit(Job::Open);
		sent.lock().clear();
		let request = DiffRequest {
			path:       String::from("a.rs"),
			old_path:   None,
			scope:      Scope::Unstaged,
			whitespace: Default::default(),
		};
		let peek = engine.submit(Job::Peek(request.clone()));
		let drained = engine.drain();
		assert!(
			matches!(&drained[..], [(t, Event::Peek(Peeked::Unsupported))] if *t == peek),
			"{drained:?}"
		);
		assert!(git_sent(&sent).is_empty(), "nothing goes out");

		shared.welcomed(0, super::super::wire::GIT_PEEK_LEVEL, None);
		let peek = engine.submit(Job::Peek(request.clone()));
		assert!(
			git_sent(&sent).iter().any(|r| matches!(
				r,
				GitRequest::Job { ticket, job: Job::Peek(asked) } if *ticket == peek && *asked == request
			)),
			"{:?}",
			git_sent(&sent)
		);
		assert!(engine.drain().is_empty(), "the daemon answers it");
	}

	/// Avatar asks go out once each, are asked again after a reconnect
	/// until their picture arrived, and a create in flight fails when the
	/// link drops (it is never asked again).
	#[test]
	fn a_reconnect_asks_again_for_avatars_not_received_and_fails_creates() {
		use stencil_git::repos::Create;

		use super::super::git::{GitReply, GitRequest};

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		shared.welcomed(0, super::super::wire::GIT_HOST_LEVEL, None);
		let link = Client::from_shared(Arc::clone(&shared)).git_link("box");
		link.avatar("a@example.com", None);
		link.avatar("a@example.com", None);
		link.avatar("b@example.com", Some((String::from("o"), String::from("r"))));
		let asks = |sent: &Mutex<Vec<Request>>| -> Vec<String> {
			let mut emails: Vec<String> = git_sent(sent)
				.into_iter()
				.filter_map(|r| match r {
					GitRequest::Avatar { email, .. } => Some(email),
					_ => None,
				})
				.collect();
			emails.sort();
			emails
		};
		assert_eq!(asks(&sent), ["a@example.com", "b@example.com"], "each asked once");
		let created = Arc::new(Mutex::new(None));
		let into = Arc::clone(&created);
		let how = Create::Init { dir: "/srv/new".into(), branch: String::new() };
		link.create(how, &GitConfig::default(), Box::new(move |root| *into.lock() = Some(root)));
		assert!(
			git_sent(&sent)
				.iter()
				.any(|r| matches!(r, GitRequest::Create { .. }))
		);

		let avatar = stencil_git::avatars::Avatar {
			width:  1,
			height: 1,
			pixels: vec![stencil_color::PremulRgba8([0, 0, 0, 255])],
		};
		let reply = GitReply::Avatar { email: String::from("a@example.com"), avatar };
		shared.git_reply(GIT_AVATARS_ID, &serde_json::to_string(&reply).expect("json"));
		assert_eq!(link.avatars().len(), 1);

		sent.lock().clear();
		shared.end_pending("gone");
		assert_eq!(*created.lock(), Some(Err(String::from(GIT_LOST))), "a create fails");
		shared.reopen_gits();
		assert_eq!(asks(&sent), ["b@example.com"], "only the one not received");
		assert!(
			!git_sent(&sent)
				.iter()
				.any(|r| matches!(r, GitRequest::Create { .. }))
		);
	}

	/// A git link reattached to a second connection (a browser tab's
	/// redial) re-sends the open and the unanswered reads there, fails the
	/// operations in flight, and the new connection's replies reach the same
	/// session; the old connection's no longer do.
	#[test]
	fn a_reattached_git_link_reopens_its_sessions_on_the_new_connection() {
		use super::super::git::{GitReply, GitRequest};

		let old_sent = Arc::new(Mutex::new(Vec::new()));
		let old = Arc::new(Shared::new(Recorder(Arc::clone(&old_sent))));
		old.welcomed(0, super::super::wire::GIT_HOST_LEVEL, None);
		let link = Client::from_shared(Arc::clone(&old)).git_link("box");
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		let open = engine.submit(Job::Open);
		let op = engine.submit(Job::Op(Op::StageAll));
		let read = engine.submit(Job::HeadMessage);
		old.end_feed();
		let lost = Event::Done { op: Op::StageAll, result: Err(String::from(GIT_LOST)) };
		assert_eq!(engine.drain(), vec![(op, lost)]);

		let sent = Arc::new(Mutex::new(Vec::new()));
		let new = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		new.welcomed(0, super::super::wire::GIT_HOST_LEVEL, None);
		assert!(link.reattach(&Client::from_shared(Arc::clone(&new))));
		let again = git_sent(&sent);
		assert!(matches!(again[0], GitRequest::Open { ticket, .. } if ticket == open), "{again:?}");
		assert!(
			matches!(&again[1..], [GitRequest::Job { ticket, .. }] if *ticket == read),
			"{again:?}"
		);
		assert!(
			link.reattach(&Client::from_shared(Arc::clone(&new))),
			"already there: nothing moves"
		);
		assert_eq!(git_sent(&sent).len(), 2);

		let id = *new
			.git_line()
			.tracks
			.lock()
			.keys()
			.next()
			.expect("a session");
		let message = || Event::HeadMessage { subject: String::from("s"), body: String::new() };
		let reply = GitReply::Event { ticket: read, event: message() };
		let json = serde_json::to_string(&reply).expect("json");
		old.git_reply(id, &json);
		assert!(engine.drain().is_empty(), "the old connection reaches nothing");
		new.git_reply(id, &json);
		assert_eq!(engine.drain(), vec![(read, message())]);
		let next = engine.submit(Job::RepoPrefs);
		let asked = |sent: &Mutex<Vec<Request>>| {
			git_sent(sent)
				.iter()
				.any(|r| matches!(r, GitRequest::Job { ticket, .. } if *ticket == next))
		};
		assert!(asked(&sent));
		assert!(!asked(&old_sent));
	}

	/// A link that reconnects asks a Files engine again for what its new
	/// engine there never heard: its root, and a project resolution whose
	/// answer was lost with the old one (the pane waited for it and followed
	/// nothing on that host). An answered resolution is not asked again.
	#[test]
	fn a_reconnect_asks_a_files_engine_again_for_its_root_and_an_unanswered_resolution() {
		use std::path::PathBuf;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Recorder(Arc::clone(&sent))));
		let tree = Client::from_shared(Arc::clone(&shared)).fs_session();
		let sent_fs = || -> Vec<fs::Request> {
			let mut sent = sent.lock();
			let taken = sent
				.iter()
				.filter_map(|r| match r {
					Request::Fs { request, .. } => Some(request.clone()),
					_ => None,
				})
				.collect();
			sent.clear();
			taken
		};
		let open = fs::Request::Open { root: PathBuf::from("/h"), opts: fs::Opts::default() };
		let resolve = fs::Request::Resolve { dir: PathBuf::from("/h/src") };
		tree.send(open.clone());
		tree.send(resolve.clone());
		sent_fs();

		shared.reopen_trees();
		assert_eq!(sent_fs(), [open.clone(), resolve]);
		let resolved =
			fs::Event::Resolved { dir: PathBuf::from("/h/src"), root: PathBuf::from("/h") };
		shared.apply(Reply::Fs { id: tree.id, event: resolved });
		shared.reopen_trees();
		assert_eq!(sent_fs(), [open], "the answered resolution stays answered");
	}

	/// Takes what a recording client sent since the last call.
	fn drain(sent: &Mutex<Vec<Request>>) -> Vec<Request> {
		std::mem::take(&mut *sent.lock())
	}

	/// Nothing sent.
	const fn none() -> Vec<Request> {
		Vec::new()
	}

	const fn sync(pane: u64, epoch: u64, have: Option<u64>) -> Request {
		Request::Sync { pane, epoch, have }
	}

	const fn synced(pane: u64, seq: u64, lines: u64) -> Reply {
		Reply::Synced { pane, seq, lines, replayed: false, gone: false, generation: 0 }
	}

	const fn page(pane: u64, before: u64) -> Request {
		Request::HistoryPage { pane, before, max: pull::PAGE, generation: 0 }
	}

	const fn history(pane: u64, top: u64, more: bool) -> Reply {
		Reply::History { pane, cols: 80, bytes: Bytes::new(), top, more, generation: 0 }
	}

	/// The window's screens come in its order, two in flight: nothing
	/// before it said its order, then each `Synced` lets the next one go.
	#[test]
	fn panes_sync_in_the_windows_order_two_at_a_time() {
		let (client, sent) = recording(wire::PULL_LEVEL, None);
		client
			.shared
			.apply(Reply::Panes { epoch: 7, panes: vec![1, 2, 3, 4] });
		assert_eq!(drain(&sent), none(), "the screens wait for the window's order");
		client.prioritize(&[3, 1], 1);
		assert_eq!(drain(&sent), [
			Request::Shown { panes: vec![3] },
			sync(3, 7, None),
			sync(1, 7, None),
		]);
		client.prioritize(&[3, 1], 1);
		assert_eq!(drain(&sent), none(), "the same order again asks nothing");
		assert!(!client.in_sync(3));
		client.shared.apply(synced(3, 0, 0));
		assert!(client.in_sync(3));
		assert_eq!(drain(&sent), [sync(2, 7, None)], "the rest in the daemon's order");
		// The user turns to pane 4: it is next, ahead of the daemon's order.
		client.prioritize(&[4, 3, 1], 1);
		assert_eq!(drain(&sent), [Request::Shown { panes: vec![4] }]);
		client.shared.apply(synced(1, 0, 0));
		assert_eq!(drain(&sent), [sync(4, 7, None)]);
		client.shared.apply(Reply::Synced {
			pane:       2,
			seq:        0,
			lines:      0,
			replayed:   false,
			gone:       true,
			generation: 0,
		});
		client.shared.apply(synced(4, 0, 0));
		assert_eq!(drain(&sent), none());
		assert!(!client.in_sync(2), "a pane the daemon no longer has is dropped");
	}

	/// `Shown` goes when the panes on screen change, again after each
	/// welcome, and never to a daemon that pushes its screens, which gets
	/// no `Sync` either.
	#[test]
	fn shown_goes_on_change_and_only_to_daemons_that_pull() {
		let (client, sent) = recording(wire::PULL_LEVEL, None);
		client.prioritize(&[1, 2, 3], 2);
		assert_eq!(drain(&sent), [Request::Shown { panes: vec![1, 2] }]);
		client.prioritize(&[1, 2, 4, 3], 2);
		assert_eq!(drain(&sent), none(), "only the order of panes out of sight changed");
		client.prioritize(&[2, 1, 4, 3], 2);
		assert_eq!(drain(&sent), [Request::Shown { panes: vec![2, 1] }], "focus moved");
		client.shared.end_pending("the connection dropped");
		client.shared.welcomed(2, wire::PULL_LEVEL, None);
		assert_eq!(drain(&sent), [Request::Shown { panes: vec![2, 1] }]);

		let (client, sent) = recording(wire::PULL_LEVEL - 1, None);
		client.prioritize(&[1, 2], 1);
		client
			.shared
			.apply(Reply::Panes { epoch: 7, panes: vec![1, 2] });
		client.want_history(1);
		assert_eq!(drain(&sent), none());
		// Its screens make its panes current.
		assert!(!client.in_sync(1));
		client.shared.apply(Reply::Snapshot {
			pane:      1,
			cols:      20,
			rows:      4,
			exited:    None,
			keep_open: false,
			screen:    Bytes::new(),
		});
		assert!(client.in_sync(1));
		// A reconnect to a daemon that pulls asks it.
		client.shared.end_pending("the connection dropped");
		assert!(!client.in_sync(1));
		client.shared.welcomed(2, wire::PULL_LEVEL, None);
		assert_eq!(drain(&sent), [Request::Shown { panes: vec![1] }]);
	}

	/// After a reconnect every pane is synced again, resuming from the last
	/// output its mirror applied only within the same daemon run; a pane
	/// the window started itself resumes from its start. The replay flows
	/// into the mirror's inbox without a resync.
	#[test]
	fn a_reconnect_resumes_mirrors_within_the_same_daemon_run() {
		let (client, sent) = recording(wire::PULL_LEVEL, None);
		client.prioritize(&[], 0);
		client
			.shared
			.apply(Reply::Panes { epoch: 7, panes: vec![1, 2] });
		assert_eq!(drain(&sent), [sync(1, 7, None), sync(2, 7, None)]);
		client.shared.apply(Reply::Snapshot {
			pane:      1,
			cols:      20,
			rows:      4,
			exited:    None,
			keep_open: false,
			screen:    Bytes::new(),
		});
		client.shared.apply(synced(1, 4, 0));
		let output = |seq| Reply::Output { pane: 1, bytes: Bytes::from_static(b"x"), seq };
		client.shared.apply(output(5));
		client.shared.apply(output(6));
		client.shared.pull.lock().spawned(3);
		assert!(client.in_sync(3), "a pane the window started is current at once");
		let _term = client
			.take_terminal(1, Config::default())
			.expect("pane 1's screen");
		drain(&sent);
		let _ = client.updates();

		client.shared.end_pending("the connection dropped");
		assert!(!client.in_sync(1) && !client.in_sync(3));
		client.prioritize(&[2, 1], 1);
		assert_eq!(drain(&sent), none(), "nothing goes before the next welcome");
		client.shared.welcomed(2, wire::PULL_LEVEL, None);
		client
			.shared
			.apply(Reply::Panes { epoch: 7, panes: vec![1, 2, 3] });
		assert_eq!(drain(&sent), [
			Request::Shown { panes: vec![2] },
			sync(2, 7, None),
			sync(1, 7, Some(6)),
		]);
		// The output pane 1 missed, then its `Synced`.
		client.shared.apply(output(7));
		client.shared.apply(Reply::Synced {
			pane:       1,
			seq:        7,
			lines:      0,
			replayed:   true,
			gone:       false,
			generation: 0,
		});
		assert!(client.in_sync(1));
		assert_eq!(drain(&sent), [sync(3, 7, Some(0))]);
		assert!(
			!client
				.updates()
				.iter()
				.any(|u| matches!(u, Update::Resync { .. })),
			"the replay fed the mirror the window shows"
		);

		// Another daemon run: nothing to resume from.
		client.shared.end_pending("the connection dropped");
		client.shared.welcomed(3, wire::PULL_LEVEL, None);
		drain(&sent);
		client
			.shared
			.apply(Reply::Panes { epoch: 8, panes: vec![1, 2, 3] });
		assert_eq!(drain(&sent), [sync(2, 8, None), sync(1, 8, None)]);
		// Its fresh screen of a pane the window shows replaces the mirror.
		client.shared.apply(Reply::Snapshot {
			pane:      1,
			cols:      20,
			rows:      4,
			exited:    None,
			keep_open: false,
			screen:    Bytes::new(),
		});
		assert!(
			client
				.updates()
				.iter()
				.any(|u| matches!(u, Update::Resync { pane: 1 }))
		);
	}

	/// Scrollback comes a page at a time: a shown pane's first page right
	/// after its screen, the others' once every screen came, older pages
	/// only as the view scrolls up, until none remain.
	#[test]
	fn scrollback_pages_come_as_the_window_needs_them() {
		let (client, sent) = recording(wire::PULL_LEVEL, None);
		client.prioritize(&[1, 2, 3], 1);
		client
			.shared
			.apply(Reply::Panes { epoch: 7, panes: vec![1, 2, 3] });
		assert_eq!(drain(&sent), [
			Request::Shown { panes: vec![1] },
			sync(1, 7, None),
			sync(2, 7, None),
		]);
		client.shared.apply(synced(2, 0, 500));
		assert_eq!(drain(&sent), [sync(3, 7, None)], "pane 2 is out of sight: its page waits");
		client.shared.apply(synced(1, 0, 1000));
		assert_eq!(drain(&sent), [page(1, 1000)], "the shown pane's first page at once");
		client.shared.apply(synced(3, 0, 0));
		assert_eq!(drain(&sent), none(), "one page at a time");
		client.shared.apply(history(1, 900, true));
		assert!(
			client
				.updates()
				.iter()
				.any(|u| matches!(u, Update::History { pane: 1, .. }))
		);
		assert_eq!(drain(&sent), [page(2, 500)], "every screen came: the others' first pages");
		client.shared.apply(history(2, 0, false));
		assert_eq!(drain(&sent), none(), "pane 3 has no scrollback, pane 1's older pages wait");
		client.want_history(1);
		client.want_history(1);
		assert_eq!(drain(&sent), [page(1, 900)], "from where the last page started");
		client.shared.apply(history(1, 800, false));
		client.want_history(1);
		client.want_history(2);
		assert_eq!(drain(&sent), none(), "nothing older remains");
	}

	#[test]
	fn a_daemon_before_pushes_is_asked_nothing_and_a_reconnected_link_says_again_it_is_away() {
		let grant = PushGrant {
			gateway:  String::from("https://push.stencil.so"),
			grant:    String::from("EBESExQVFhcYGRobHB0eHw"),
			secret:   String::from("ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8"),
			key:      [7; 32],
			device:   String::from("phone"),
			needs:    true,
			turns:    false,
			activity: true,
		};
		let (old, sent) = recording(wire::PUSH_LEVEL - 1, None);
		drain(&sent);
		assert!(!old.pushes());
		assert!(old.push_grant(grant).is_err(), "at once: nothing would answer");
		old.push_revoke("EBESExQVFhcYGRobHB0eHw");
		old.presence(false);
		old.shared.resubscribe();
		assert_eq!(drain(&sent), none());

		let (client, sent) = recording(wire::PUSH_LEVEL, None);
		drain(&sent);
		assert!(client.pushes());
		client.push_revoke("EBESExQVFhcYGRobHB0eHw");
		client.shared.resubscribe();
		client.presence(false);
		client.shared.resubscribe();
		client.presence(true);
		client.shared.resubscribe();
		assert_eq!(drain(&sent), [
			Request::PushRevoke { grant: String::from("EBESExQVFhcYGRobHB0eHw") },
			Request::Presence { active: false },
			Request::Presence { active: false },
			Request::Presence { active: true },
		]);
	}
}
