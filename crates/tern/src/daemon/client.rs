//! A window's side of the daemon (see the [module docs](super)), and a
//! script's.
//!
//! The connection, the handshake that yields every pane's screen, a reader
//! feeding output into the panes' [`Inbox`]es, and the [`Link`] each remote
//! [`Terminal`] writes through. The same client asks the daemon questions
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
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
	},
	time::Duration,
};
#[cfg(not(target_arch = "wasm32"))]
use std::{path::Path, thread, time::Instant};

use bytes::Bytes;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use stencil_files::proto as fs;
#[cfg(target_os = "macos")]
use stencil_platform::{AgentError, user::Env};
use stencil_screen::{Mirror, proto as screen};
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
	wire::{self, Event, Events, Inspect, ProcessInfo, Reply, Request, Spawn, Until},
};
use crate::browse::Entry;

/// How long the handshake may take before the window gives up on the
/// daemon.
#[cfg(not(target_arch = "wasm32"))]
const HANDSHAKE: Duration = Duration::from_secs(2);
/// How long a freshly started daemon gets to open its socket.
#[cfg(not(target_arch = "wasm32"))]
const STARTUP: Duration = Duration::from_secs(2);
/// How long a daemon being replaced gets to stop: after SIGTERM, and again
/// after SIGKILL, or after `TerminateProcess` ([`Client::replace`]), or
/// after [`Request::Stop`] ([`Client::restart_local`]).
#[cfg(not(target_arch = "wasm32"))]
const STOP: Duration = Duration::from_secs(2);
/// How long a daemon upgrading in place gets to hand everything over and
/// its new image to take it ([`Client::restart_local`]): every scrollback
/// goes through a file both ways.
#[cfg(not(target_arch = "wasm32"))]
const UPGRADE: Duration = Duration::from_secs(10);
/// How long the daemon gets to answer a question ([`Client::inspect`],
/// [`Client::process`], [`Client::capture`]).
const QUERY: Duration = Duration::from_secs(10);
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
	/// programs started again (agent panes resuming their omp sessions).
	Restored,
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
	/// this one a key of its own ([`Welcome::window`]); another machine's
	/// window showing it is mirrored.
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
	/// Nothing answered, or the handshake broke.
	Failed(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for ConnectError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Stale(stale) => f.write_str(&stale.reason),
			Self::Failed(reason) => f.write_str(reason),
		}
	}
}

#[cfg(not(target_arch = "wasm32"))]
impl From<io::Error> for ConnectError {
	/// Recovers the [`Stale`] [`Client::connect_as`] wraps in its error.
	fn from(error: io::Error) -> Self {
		let inner = error.get_ref();
		if let Some(stale) = inner.and_then(|inner| inner.downcast_ref::<Stale>()) {
			Self::Stale(stale.clone())
		} else {
			Self::Failed(error.to_string())
		}
	}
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
	/// Another window changed the structure (JSON).
	Layout(String),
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
	/// The daemon's plugin catalog (JSON) after a reload.
	Plugins(String),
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
	/// The daemon's prompt engine computed pane `pane`'s bar afresh, or its
	/// prompt config changed: apply [`Client::take_prompt`] to its screen.
	Prompt {
		/// The pane.
		pane: u64,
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
	/// connection times out.
	Stalled,
	/// The connection dropped; trying again (requests queue meanwhile).
	Reconnecting {
		/// Attempts so far, from 1.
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn send_git(&self, request: &Request, _epoch: u64) {
		self.send(request);
	}
	/// Ends the connection; the daemon keeps every program running.
	fn close(&self);
	/// The smoothed round-trip time to the daemon, over a network.
	fn rtt(&self) -> Option<Duration>;
}

/// The local daemon's socket (a named pipe on Windows).
#[cfg(not(target_arch = "wasm32"))]
struct Socket(Mutex<Stream>);

#[cfg(not(target_arch = "wasm32"))]
impl Transport for Socket {
	fn send(&self, request: &Request) {
		// Built before taking the lock: the writer waits only for the write.
		if let Ok(frame) = request.frame() {
			let _ = wire::write_frame(&mut *self.0.lock(), &frame);
		}
	}

	fn close(&self) {
		let _ = self.0.lock().shutdown(std::net::Shutdown::Both);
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

/// What a [`ProcsSession`] shares with the reader.
#[derive(Debug, Default)]
struct Sampled {
	/// The newest sample, renumbered by the session ([`Self::received`]).
	latest:   Mutex<Option<Arc<stencil_procs::Snapshot>>>,
	/// Samples received so far: the host's numbering starts over with
	/// every connection, the session's does not.
	received: AtomicU64,
	/// Signal outcomes and failures, not taken yet.
	news:     Mutex<VecDeque<super::procs::ProcsReply>>,
	/// The last [`super::procs::ProcsRequest::Run`] sent: sent again after
	/// a reconnect.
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
			Ok(news) => self.news.lock().push_back(news),
			Err(error) => tracing::warn!(id, %error, "malformed process reply"),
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
			Err(error) => tracing::warn!(id, %error, "malformed omp reply"),
		}
	}

	/// Fails every post in flight as [`OmpFailure::Lost`]: the link they went
	/// out on dropped, and inference is not asked again.
	fn lose(&self) {
		let lost: Vec<u64> = self.posts.lock().drain().collect();
		self.answers.lock().extend(
			lost
				.into_iter()
				.map(|ticket| (ticket, Err(OmpFailure::Lost))),
		);
	}
}

/// Why a git session's operation or find ended without an answer.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
const GIT_LOST: &str = "lost the connection to the host";

/// What a git find ([`GitLink`]'s `find`) calls with the root or why not.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
type GitFound = Box<dyn FnOnce(Result<std::path::PathBuf, String>) + Send>;

/// What a [`GitSession`] shares with the reader.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
#[derive(Debug)]
struct GitTrack {
	/// Events not taken yet, with their tickets.
	events: Mutex<VecDeque<(u64, stencil_git::worker::Event)>>,
	/// The worktree root on the host.
	root:   String,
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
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

/// State shared by the client, its reader and every link.
pub(super) struct Shared {
	/// Where requests go.
	transport:    Box<dyn Transport>,
	/// Output queues by pane.
	inboxes:      Mutex<HashMap<u64, Inbox>>,
	/// Screens waiting for a terminal.
	pending:      Mutex<HashMap<u64, Pending>>,
	/// Exit statuses by pane.
	exits:        Mutex<HashMap<u64, i32>>,
	/// Updates for the session.
	updates:      Mutex<Vec<Update>>,
	/// Last size each pane asked for: cols, rows, pixel width and height.
	sizes:        Mutex<HashMap<u64, (u16, u16, u16, u16)>>,
	/// Wakes the window.
	wake:         Mutex<Option<stencil_window::Wake>>,
	/// The window has focus (its sizes apply).
	focused:      AtomicBool,
	/// Listings in flight by id.
	listings:     Mutex<HashMap<u64, Arc<Mutex<Listed>>>>,
	/// The next listing id.
	next_listing: AtomicU64,
	/// Where the answers to questions in flight go, by request id.
	answers:      Mutex<HashMap<u64, Sender<Reply>>>,
	/// The next request id.
	next_query:   AtomicU64,
	/// The events subscribed to and where they go.
	feed:         Mutex<Option<(Events, Sender<Event>)>>,
	/// Panes that stay after their program exits.
	kept:         Mutex<HashSet<u64>>,
	/// Panes whose program waits for a password.
	passwords:    Mutex<HashSet<u64>>,
	/// What the daemon's prompt engine sent for each pane since the
	/// session last took it ([`Client::take_prompt`]) or its screen came.
	prompts:      Mutex<HashMap<u64, PromptNews>>,
	/// The preview the window shows ([`Client::prompt_preview`]): panes it
	/// starts meanwhile take it ([`Client::spawn`]).
	preview:      Mutex<Option<PromptConfig>>,
	/// The prompt config the window last gave ([`Client::prompt_config`]):
	/// panes it starts take it ([`Client::spawn`]).
	prompt:       Mutex<PromptConfig>,
	/// The connection's id at the daemon, from the last welcome.
	conn:         AtomicU64,
	/// The daemon's process, as the local socket's peer said at the
	/// handshake (unset over a network link), for
	/// [`Client::moves_to_agent`].
	#[cfg(target_os = "macos")]
	daemon_pid:   std::sync::OnceLock<u32>,
	/// Files tree sessions by id.
	trees:        Mutex<HashMap<u64, Arc<Tree>>>,
	/// The next Files tree session id.
	next_tree:    AtomicU64,
	/// Git sessions by id.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	gits:         Mutex<HashMap<u64, Arc<GitTrack>>>,
	/// Git finds in flight by git id: the request (asked again after a
	/// reconnect) and who waits for it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	finds:        Mutex<HashMap<u64, (super::git::GitRequest, GitFound)>>,
	/// The link is down: git requests wait for [`Shared::reopen_gits`]
	/// (held while sending, so none overtakes a reopen).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	git_down:     Mutex<bool>,
	/// How many times the link dropped: git requests carry it, so a link
	/// that queues across an outage drops the ones from before
	/// ([`Transport::send_git`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	git_epoch:    AtomicU64,
	/// The daemon's protocol level as its last welcome said.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	git_level:    std::sync::atomic::AtomicU32,
	/// The next git id (sessions and finds).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	next_git:     AtomicU64,
	/// Screen sharing sessions by id.
	screens:      Mutex<HashMap<u64, Arc<Shown>>>,
	/// The next screen sharing session id.
	next_screen:  AtomicU64,
	/// Process sessions by id.
	procs:        Mutex<HashMap<u64, Arc<Sampled>>>,
	/// The next process session id.
	next_procs:   AtomicU64,
	/// omp sessions by id.
	omps:         Mutex<HashMap<u64, Arc<OmpInbox>>>,
	/// The next omp session id.
	next_omp:     AtomicU64,
	/// The daemon's protocol level as its last welcome said.
	level:        AtomicU32,
	/// Where file hub replies and link news go (`crate::files::client`).
	files:        Mutex<Option<crate::files::client::LinkSink>>,
	/// Where canvas hub replies and link news go (`crate::canvas::client`).
	canvases:     Mutex<Option<crate::canvas::client::LinkSink>>,
	/// The link said [`LinkState::Stalled`] last: its next
	/// [`LinkState::Connected`] is the same connection answering again, not
	/// one the file link must resume on.
	stalled:      AtomicBool,
	/// What the window last told the daemon's screens ([`Client::surfaces`]):
	/// the screens this connection hands out follow it.
	surfaces:     Mutex<stencil_term::SurfaceEnv>,
	/// What the remote host's Tern service said it is at the link's last
	/// login ([`Client::service`]); unset over a local socket.
	service:      Mutex<Option<crate::daemon::remote::Service>>,
}

impl std::fmt::Debug for Shared {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Shared").finish_non_exhaustive()
	}
}

impl Shared {
	/// State for a connection whose requests go through `transport`.
	pub(super) fn new(transport: Box<dyn Transport>) -> Self {
		Self {
			transport,
			inboxes: Mutex::new(HashMap::new()),
			pending: Mutex::new(HashMap::new()),
			exits: Mutex::new(HashMap::new()),
			updates: Mutex::new(Vec::new()),
			sizes: Mutex::new(HashMap::new()),
			wake: Mutex::new(None),
			focused: AtomicBool::new(true),
			listings: Mutex::new(HashMap::new()),
			next_listing: AtomicU64::new(1),
			answers: Mutex::new(HashMap::new()),
			next_query: AtomicU64::new(1),
			feed: Mutex::new(None),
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
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			gits: Mutex::new(HashMap::new()),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			finds: Mutex::new(HashMap::new()),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			git_down: Mutex::new(false),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			git_epoch: AtomicU64::new(0),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			git_level: std::sync::atomic::AtomicU32::new(0),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			next_git: AtomicU64::new(1),
			screens: Mutex::new(HashMap::new()),
			next_screen: AtomicU64::new(1),
			procs: Mutex::new(HashMap::new()),
			next_procs: AtomicU64::new(1),
			omps: Mutex::new(HashMap::new()),
			next_omp: AtomicU64::new(1),
			level: AtomicU32::new(0),
			files: Mutex::new(None),
			canvases: Mutex::new(None),
			stalled: AtomicBool::new(false),
			surfaces: Mutex::new(stencil_term::SurfaceEnv::default()),
			service: Mutex::new(None),
		}
	}

	/// Notes what the remote host's service said it is at a login (each
	/// reconnect may reach another build).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn serviced(&self, service: crate::daemon::remote::Service) {
		*self.service.lock() = Some(service);
	}

	/// Notes the connection id and the daemon's protocol level a welcome
	/// gave (a reconnected link gets a new id, and may reach another build).
	pub(super) fn welcomed(&self, conn: u64, version: u32) {
		self.conn.store(conn, Ordering::Relaxed);
		self.level.store(version, Ordering::Relaxed);
	}

	/// Sends a request.
	fn send(&self, request: &Request) {
		self.transport.send(request);
	}

	/// Wakes the window, if it said how.
	pub(super) fn wake(&self) {
		if let Some(wake) = self.wake.lock().as_ref() {
			wake();
		}
	}

	/// Queues an update for the session (the file link hears when the
	/// connection is back or gone for good).
	pub(super) fn push(&self, update: Update) {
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
		&self,
		pane: u64,
		(cols, rows): (u16, u16),
		exited: Option<i32>,
		keep_open: bool,
		screen: Bytes,
	) {
		let inbox = Inbox::new();
		let known = self.inboxes.lock().insert(pane, inbox.clone()).is_some();
		// The screen carries what the engine sent before it.
		self.prompts.lock().remove(&pane);
		if let Some(status) = exited {
			self.exits.lock().insert(pane, status);
		}
		mark(&self.kept, pane, keep_open);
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
	pub(super) fn apply(&self, reply: Reply) {
		let _span = tracing::trace_span!(
			"daemon_reply",
			kind = ?std::mem::discriminant(&reply)
		)
		.entered();
		match reply {
			Reply::Output { pane, bytes } => {
				if let Some(inbox) = self.inboxes.lock().get(&pane) {
					inbox.push(&bytes);
				}
			},
			Reply::Blob { pane, id, mime, bytes } => {
				if let Some(inbox) = self.inboxes.lock().get(&pane) {
					inbox.push_blob(RelayedBlob { id, mime, bytes: Arc::from(&*bytes) });
				}
			},
			Reply::Image { pane, serial, command, width, height, opaque, pixels } => {
				if let Some(inbox) = self.inboxes.lock().get(&pane) {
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
			Reply::Snapshot { pane, cols, rows, exited, keep_open, screen } => {
				self.snapshot(pane, (cols, rows), exited, keep_open, screen);
			},
			Reply::History { pane, bytes, .. } => self.push(Update::History { pane, bytes }),
			Reply::Exited { pane, status } => {
				self.exits.lock().insert(pane, status);
			},
			Reply::Layout(json) => self.push(Update::Layout(json)),
			Reply::Failed { pane, error } => self.push(Update::Failed { pane, error }),
			Reply::Dir { id, root, entries, done, error } => {
				let Some(listing) = self.listings.lock().get(&id).cloned() else {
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
			Reply::PromptValues { pane, values } => {
				self.prompts.lock().entry(pane).or_default().values = Some(values);
				self.push(Update::Prompt { pane });
			},
			Reply::PromptConfig { pane, config } => {
				self.prompts.lock().entry(pane).or_default().config = Some(config);
				self.push(Update::Prompt { pane });
			},
			Reply::Plugins { id: 0, catalog } => self.push(Update::Plugins(catalog)),
			Reply::Inspect { id, .. }
			| Reply::Process { id, .. }
			| Reply::Put { id, .. }
			| Reply::Capture { id, .. }
			| Reply::Waited { id, .. }
			| Reply::Error { id, .. }
			| Reply::Browser { id, .. }
			| Reply::Plugins { id, .. } => {
				let answer = self.answers.lock().remove(&id);
				if let Some(answer) = answer {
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
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Reply::Git { id, json } => self.git_reply(id, &json),
			#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
			Reply::Git { .. } => {},
			Reply::Procs { id, json } => {
				let sampled = self.procs.lock().get(&id).cloned();
				if let Some(sampled) = sampled {
					sampled.file(id, &json);
				}
			},
			Reply::Omp { id, json } => {
				let inbox = self.omps.lock().get(&id).cloned();
				if let Some(inbox) = inbox {
					inbox.file(id, &json);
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
			Reply::LensView { pane, block, view } => self.push(Update::LensView { pane, block, view }),
			Reply::Effects { effects } => self.push(Update::Effects(effects)),
			Reply::OpenCall { call, request } => self.push(Update::OpenCall { call, request }),
			Reply::Welcome { .. } | Reply::Identity(_) => {},
		}
	}

	/// Ends every listing and question in flight with `error` (the
	/// connection dropped; the daemon forgot them), and forgets which panes
	/// waited for a password: that comes again with the next welcome.
	pub(super) fn end_pending(&self, error: &str) {
		self.passwords.lock().clear();
		for (_, listing) in self.listings.lock().drain() {
			let mut listed = listing.lock();
			listed.done = true;
			listed.error = Some(error.to_owned());
		}
		// Dropping the senders wakes the askers.
		self.answers.lock().clear();
		// Edits queue until the link is back.
		self.file(crate::files::client::Inbound::Down);
		self.canvas(crate::canvas::client::Inbound::Down);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		self.end_gits();
	}

	/// Files git session `id`'s reply ([`super::git::GitReply`] JSON).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn git_reply(&self, id: u64, json: &str) {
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
				let track = self.gits.lock().get(&id).cloned();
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
			Err(error) => tracing::warn!(id, %error, "malformed git reply"),
		}
	}

	/// The connection dropped: git requests wait for the reopen, those
	/// still queued on the link are dropped (a new epoch), and every
	/// operation in flight gets a failed `Event::Done` (whether it ran is
	/// unknown; it never runs on the next connection). Finds and reads are
	/// asked again after the reconnect.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn end_gits(&self) {
		{
			let mut down = self.git_down.lock();
			*down = true;
			self.git_epoch.fetch_add(1, Ordering::Relaxed);
		}
		let tracks: Vec<_> = self.gits.lock().values().cloned().collect();
		for track in tracks {
			track.end_ops();
		}
	}

	/// The connection is gone for good: finds fail, operations too.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn lose_gits(&self) {
		self.end_gits();
		let finds: Vec<_> = self.finds.lock().drain().collect();
		for (_, (_, done)) in finds {
			done(Err(GIT_LOST.to_owned()));
		}
	}

	/// Sends git session `id` `request` in the current epoch (callers hold
	/// `git_down`, so none is sent across [`Shared::end_gits`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn send_git(&self, id: u64, request: &super::git::GitRequest) {
		match serde_json::to_string(request) {
			Ok(json) => {
				let epoch = self.git_epoch.load(Ordering::Relaxed);
				self.transport.send_git(&Request::Git { id, json }, epoch);
			},
			Err(error) => tracing::warn!(id, %error, "cannot encode a git request"),
		}
	}

	/// Whether a git request sent in `epoch` may still go out: the link has
	/// not dropped since.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub(super) fn git_current(&self, epoch: u64) -> bool {
		self.git_epoch.load(Ordering::Relaxed) == epoch
	}

	/// Notes the daemon's protocol level from its (re)welcome: below
	/// [`super::wire::GIT_LEVEL`] it runs no git.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub(super) fn git_level(&self, version: u32) {
		self.git_level.store(version, Ordering::Relaxed);
	}

	/// Whether the daemon runs git sessions.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub(super) fn runs_git(&self) -> bool {
		self.git_level.load(Ordering::Relaxed) >= super::wire::GIT_LEVEL
	}

	/// Opens every git session again (a reconnected link reaches a daemon
	/// connection without their engines): each re-sends its open at its
	/// history limit, then the reads still unanswered but snapshots and
	/// refreshes (the open's snapshot answers them); finds in flight are
	/// asked again. Git requests queued on the link before it dropped are
	/// dropped there (an older epoch) and none is queued while it is down,
	/// so none reaches an engine before its open. A daemon that runs no
	/// git (an older build now) gets nothing: the session drops its link.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub(super) fn reopen_gits(&self) {
		let mut down = self.git_down.lock();
		if !self.runs_git() {
			return;
		}
		let tracks: Vec<_> = self
			.gits
			.lock()
			.iter()
			.map(|(&id, track)| (id, Arc::clone(track)))
			.collect();
		for (id, track) in tracks {
			let Some(open) = track.open() else {
				continue;
			};
			self.send_git(id, &open);
			for (ticket, job) in track.replay() {
				self.send_git(id, &super::git::GitRequest::Job { ticket, job });
			}
		}
		let finds: Vec<_> = self
			.finds
			.lock()
			.iter()
			.map(|(&id, (request, _))| (id, request.clone()))
			.collect();
		for (id, request) in finds {
			self.send_git(id, &request);
		}
		*down = false;
	}

	/// Ends the event feed (the connection is gone for good).
	pub(super) fn end_feed(&self) {
		*self.feed.lock() = None;
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		self.lose_gits();
	}

	/// Subscribes again to the events subscribed to before (a reconnected
	/// link reaches a daemon connection that knows no subscription).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn resubscribe(&self) {
		let events = self.feed.lock().as_ref().map(|(events, _)| *events);
		if let Some(events) = events {
			self.send(&Request::Subscribe { events });
		}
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
	}

	/// Starts every process session's sampler again (a reconnected link
	/// reaches a daemon connection without them): each re-sends its last
	/// [`super::procs::ProcsRequest::Run`].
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
	}

	/// Fails every omp session's posts in flight as [`OmpFailure::Lost`] (a
	/// reconnected link reaches a daemon connection without them; inference
	/// is not asked again).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn reopen_omps(&self) {
		let inboxes: Vec<Arc<OmpInbox>> = self.omps.lock().values().cloned().collect();
		for inbox in inboxes {
			inbox.lose();
		}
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

	/// Connects window key `window` to the user's daemon
	/// ([`super::socket_path`]) if one runs, taking the key as `attach`
	/// says.
	///
	/// # Errors
	/// [`ConnectError::Stale`] when an older build's daemon hangs up on
	/// the hello (one from before protocol 12 reads it as malformed);
	/// [`ConnectError::Failed`] when none answers or the handshake breaks.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_running(window: &str, attach: Attach) -> Result<(Self, Welcome), ConnectError> {
		let path = super::socket_path()
			.ok_or_else(|| ConnectError::Failed("no directory for the daemon's socket".into()))?;
		Self::connect_window(&path, window, attach).map_err(ConnectError::from)
	}

	/// Connects a window of key `window` to the daemon on `socket`, taking
	/// the key as `attach` says.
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
		Self::handshake(transport::connect(socket)?, ClientKind::Window, window, attach)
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
	/// When it never answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn connect_launched(window: &str, attach: Attach) -> Result<(Self, Welcome), String> {
		let path = super::socket_path().ok_or("no directory for the daemon's socket")?;
		Self::await_daemon(&path, window, STARTUP, attach)
	}

	/// Stops the stale daemon `stale` names and starts `exe`'s daemon on
	/// `socket` in its place ([`start_daemon`]), then attaches as a window of
	/// key `window`, taking it as `attach` says. The old daemon's programs
	/// end; the new one restores what it saved: agent panes resume their omp
	/// sessions, the rest come back as shells under their scrollback. On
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
	/// A daemon that [`upgrades_in_place`] becomes this executable
	/// ([`Request::Upgrade`]) and keeps every program running
	/// ([`Restart::HandedOver`]), unless the restart moves it under Tern's
	/// launch agent (macOS: `Client::moves_to_agent`). Else, or when that
	/// fails, it is asked to stop ([`Request::Stop`]: its programs end and
	/// it saves its state), and once its socket closed this executable's
	/// daemon starts ([`start_daemon`]: the launch agent's where it can)
	/// and restores what it saved ([`Restart::Restored`]). The window keeps
	/// its key ([`Attach::Restore`]).
	///
	/// # Errors
	/// When the executable or the socket's directory is unknown, the old
	/// daemon still accepts connections after [`STOP`], the new daemon
	/// cannot start, or it never answers.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn restart_local(
		&self,
		window: &str,
		version: u32,
	) -> Result<(Self, Welcome, Restart), String> {
		let path = super::socket_path().ok_or("no directory for the daemon's socket")?;
		let exe = std::env::current_exe().map_err(|e| e.to_string())?;
		#[cfg(target_os = "macos")]
		let to_agent = self.moves_to_agent();
		#[cfg(not(target_os = "macos"))]
		let to_agent = false;
		if to_agent {
			tracing::info!("moving the session daemon under its launch agent");
		} else if upgrades_in_place(version) {
			match self.upgrade(&exe) {
				Ok(()) => {
					let (client, welcome) = Self::await_daemon(&path, window, UPGRADE, Attach::Restore)?;
					return Ok((client, welcome, Restart::HandedOver));
				},
				Err(error) => tracing::warn!(error = %error, "session daemon did not upgrade in place"),
			}
		}
		#[cfg(unix)]
		outlive_pane(&path);
		self.shared.send(&Request::Stop);
		if !gone_within(&path, STOP) {
			return Err(String::from("the session daemon did not stop"));
		}
		let (client, welcome) = Self::succeed(&exe, &path, window, Attach::Restore)?;
		Ok((client, welcome, Restart::Restored))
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

	/// Has the daemon become `exe` in place ([`Request::Upgrade`]; this
	/// client must be a window on its machine): done once it closes this
	/// connection without answering.
	///
	/// # Errors
	/// When it answers why it cannot, or does not close within [`UPGRADE`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(in crate::daemon) fn upgrade(&self, exe: &Path) -> io::Result<()> {
		let exe = exe.to_string_lossy().into_owned();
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
		Self::await_daemon(socket, window, STARTUP, attach)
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
	/// When it never answers.
	#[cfg(not(target_arch = "wasm32"))]
	fn await_daemon(
		socket: &Path,
		window: &str,
		within: Duration,
		attach: Attach,
	) -> Result<(Self, Welcome), String> {
		let deadline = Instant::now() + within;
		loop {
			match Self::connect_window(socket, window, attach) {
				Ok(attached) => return Ok(attached),
				Err(error) if Instant::now() >= deadline => return Err(error.to_string()),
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
		Self::handshake(stream, kind, window, Attach::Restore)
	}

	/// [`Client::over`], taking the key as `attach` says.
	#[cfg(not(target_arch = "wasm32"))]
	fn handshake(
		mut stream: Stream,
		kind: ClientKind,
		window: &str,
		attach: Attach,
	) -> io::Result<(Self, Welcome)> {
		// Asked now: macOS no longer says once a refusing daemon hangs up.
		let peer = transport::peer_pid(&stream).ok();
		stream.set_read_timeout(Some(HANDSHAKE))?;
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
		let Reply::Welcome { ids, layout, panes, identity, conn, build, version, plugins, window } =
			first
		else {
			return Err(io::Error::new(io::ErrorKind::InvalidData, "the daemon did not say hello"));
		};
		let shared = Arc::new(Shared::new(Box::new(Socket(Mutex::new(stream.try_clone()?)))));
		shared.welcomed(conn, version);
		#[cfg(target_os = "macos")]
		if let Some(pid) = peer {
			let _ = shared.daemon_pid.set(pid);
		}
		#[cfg(not(target_os = "ios"))]
		shared.git_level(version);
		tracing::debug!(id = conn, kind = ?kind, "daemon connection welcomed");
		for _ in 0..panes {
			let reply =
				Reply::decode(Bytes::from(wire::read_frame(&mut stream)?)).map_err(malformed)?;
			shared.apply(reply);
		}
		stream.set_read_timeout(None)?;
		let reader = Arc::clone(&shared);
		thread::Builder::new()
			.name("tern-daemon-client".into())
			.spawn(move || {
				// Every pane's output crosses this thread on its way to the
				// window.
				stencil_platform::thread::user_initiated();
				loop {
					match wire::read_frame(&mut stream).map(|p| Reply::decode(Bytes::from(p))) {
						Ok(Ok(reply)) => reader.apply(reply),
						Ok(Err(DecodeError::Unknown)) => {
							tracing::debug!("reply of a newer protocol ignored");
						},
						Ok(Err(error @ DecodeError::Malformed)) => {
							tracing::warn!(error = %error, "malformed daemon reply");
						},
						Err(error) => {
							tracing::debug!(error = %error, "daemon connection closed");
							reader.end_pending("the session daemon stopped");
							reader.end_feed();
							reader.push(Update::Lost);
							reader.wake();
							return;
						},
					}
					reader.wake();
				}
			})?;
		let welcome = Welcome { ids, layout, identity, conn, build, version, plugins, window };
		Ok((Self { shared }, welcome))
	}

	/// This connection's id at the daemon: the `conn` of its entry in
	/// [`Client::inspect`] and of client [`Event`]s about it (after a
	/// network link reconnects, the new connection's).
	pub fn conn_id(&self) -> u64 {
		self.shared.conn.load(Ordering::Relaxed)
	}

	/// Routes output wakes to the window.
	pub fn set_wake(&self, wake: stencil_window::Wake) {
		*self.shared.wake.lock() = Some(wake);
		self.shared.wake();
	}

	/// Starts `spawn`'s program in the daemon; its terminal draws at once
	/// (blank until output arrives), with the screen settings the window
	/// last gave ([`Client::surfaces`]).
	pub fn spawn(&self, spawn: Spawn, config: Config) -> Terminal {
		let inbox = Inbox::new();
		self.shared.inboxes.lock().insert(spawn.pane, inbox.clone());
		let mut screen = Screen::with_config(spawn.cols, spawn.rows, config);
		screen.set_surface_env(*self.shared.surfaces.lock());
		// The daemon's screen takes the config shown now; its values follow.
		if spawn.prompt.is_some() {
			let shown = self.shared.preview.lock().clone();
			screen.set_prompt_config(shown.unwrap_or_else(|| self.shared.prompt.lock().clone()));
		}
		let pane = spawn.pane;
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
		self.shared.pending.lock().remove(&pane);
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
	/// starts the file afresh; `done` puts it in place as the user's alone,
	/// mode 0600). `path` is absolute, or `~`/`~/…`/relative to the daemon
	/// user's home. Daemons before [`wire::PUT`] do not answer.
	///
	/// # Errors
	/// When the daemon cannot write it (a chunk out of order, no such
	/// directory), does not answer in time or the connection drops.
	pub fn put(&self, path: &str, offset: u64, bytes: Bytes, done: bool) -> io::Result<()> {
		let path = path.to_owned();
		match self.ask(|id| Request::Put { id, path, offset, bytes, done }, Some(PUT_WAIT))? {
			Reply::Put { .. } => Ok(()),
			_ => Err(unexpected()),
		}
	}

	/// Copies `source` to `path` on the daemon's host in [`wire::PUT_CHUNK`]
	/// pieces ([`Client::put`]), telling `progress` the bytes sent so far
	/// after each; an empty source still makes the file. Returns the bytes
	/// sent.
	///
	/// # Errors
	/// When `source` cannot be read or a put fails.
	pub fn upload(
		&self,
		path: &str,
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
			self.put(path, sent, bytes, done)?;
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
		match self.ask(|id| Request::Wait { id, pane, until }, timeout)? {
			Reply::Waited { status, .. } => Ok(status),
			_ => Err(unexpected()),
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

	/// Sends pane `pane`'s lens block `block` the event `event` (JSON) from
	/// its native surface; the new view arrives as [`Update::LensView`].
	pub fn block_event(&self, pane: u64, block: u32, event: String) {
		self
			.shared
			.send(&Request::BlockEvent { pane, block, event });
	}

	/// Asks the daemon to reload every plugin ([`Request::PluginReload`]);
	/// the new catalog arrives as [`Update::Plugins`].
	pub fn reload_plugins(&self) {
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		self.shared.send(&Request::PluginReload { id });
	}

	/// Asks the daemon to reload every plugin ([`Request::PluginReload`])
	/// and waits at most `timeout` for the new catalog (JSON).
	///
	/// # Errors
	/// When the time runs out or the connection drops.
	pub fn reload_plugins_and_wait(&self, timeout: Duration) -> io::Result<String> {
		match self.ask(|id| Request::PluginReload { id }, Some(timeout))? {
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
		let (tx, rx) = crossbeam_channel::unbounded();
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
		let (tx, rx) = crossbeam_channel::unbounded();
		*self.shared.feed.lock() = Some((events, tx));
		self.shared.send(&Request::Subscribe { events });
		EventFeed(rx)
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
		let _span = tracing::debug_span!("daemon_round_trip").entered();
		let id = self.shared.next_query.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = crossbeam_channel::unbounded();
		self.shared.answers.lock().insert(id, tx);
		self.shared.send(&request(id));
		let answer = match timeout {
			Some(timeout) => rx.recv_timeout(timeout),
			None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
		};
		self.shared.answers.lock().remove(&id);
		match answer {
			Ok(Reply::Error { error, .. }) => Err(io::Error::other(error)),
			Ok(reply) => Ok(reply),
			Err(RecvTimeoutError::Timeout) => {
				tracing::warn!("daemon request timed out");
				Err(io::Error::new(io::ErrorKind::TimedOut, "the session daemon did not answer"))
			},
			Err(_) => {
				Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the session daemon went away"))
			},
		}
	}

	/// Publishes the structure (JSON) for the daemon to keep and relay.
	pub fn publish(&self, json: String) {
		self.shared.send(&Request::Layout(json));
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
		let stencil_term::SurfaceEnv { enabled, dark, reduce_motion, hour12, lenses, complete } = env;
		self.shared.send(&Request::Surfaces {
			enabled,
			dark,
			reduce_motion,
			lenses,
			complete,
			hour12,
		});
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

	/// The smoothed round-trip time to a daemon on another machine (for
	/// predictive echo); `None` for the local one.
	pub fn rtt(&self) -> Option<Duration> {
		self.shared.transport.rtt()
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

	/// The daemon's machine as a git host: its finds and repository engines
	/// run there (a daemon of level [`super::wire::GIT_LEVEL`] or later).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn git_link(&self) -> GitLink {
		GitLink { shared: Arc::clone(&self.shared) }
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
		let id = self.shared.next_procs.fetch_add(1, Ordering::Relaxed);
		let sampled = Arc::new(Sampled::default());
		self.shared.procs.lock().insert(id, Arc::clone(&sampled));
		ProcsSession { id, sampled, shared: Arc::clone(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) samples its machine's
	/// processes for a window ([`Client::procs_session`]).
	pub fn runs_procs(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::PROCS_LEVEL
	}

	/// Whether the daemon (as its last welcome said) runs omp sessions'
	/// gateway posts ([`Client::omp_session`]).
	pub fn runs_omp(&self) -> bool {
		self.shared.level.load(Ordering::Relaxed) >= wire::OMP_LEVEL
	}

	/// A session for the daemon machine's omp: nothing runs there until a
	/// post; answers wake the window; dropping it sends `Close`.
	pub fn omp_session(&self) -> OmpSession {
		let id = self.shared.next_omp.fetch_add(1, Ordering::Relaxed);
		let inbox = Arc::new(OmpInbox::default());
		self.shared.omps.lock().insert(id, Arc::clone(&inbox));
		OmpSession { id, inbox, shared: Arc::clone(&self.shared) }
	}

	/// Whether the daemon (as its last welcome said) runs git sessions
	/// ([`Client::git_link`]).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn runs_git(&self) -> bool {
		self.shared.runs_git()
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

	/// The events that arrived, without waiting.
	pub fn drain(&self) -> Vec<Event> {
		let mut events = Vec::new();
		while let Ok(event) = self.0.try_recv() {
			events.push(event);
		}
		events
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
#[derive(Clone, Debug)]
pub struct GitLink {
	/// The connection.
	shared: Arc<Shared>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl stencil_git::repos::Link for GitLink {
	fn find(&self, dir: &Path, config: &stencil_git::GitConfig, done: GitFound) {
		let id = self.shared.next_git.fetch_add(1, Ordering::Relaxed);
		let dir = stencil_files::proto::path_string(dir);
		let request = super::git::GitRequest::Find { dir, config: config.clone() };
		let down = self.shared.git_down.lock();
		self.shared.finds.lock().insert(id, (request.clone(), done));
		// While the link is down the reopen asks.
		if !*down {
			self.shared.send_git(id, &request);
		}
	}

	fn open(
		&self,
		root: &Path,
		config: stencil_git::GitConfig,
	) -> Box<dyn stencil_git::worker::Engine> {
		let id = self.shared.next_git.fetch_add(1, Ordering::Relaxed);
		let track = Arc::new(GitTrack {
			events: Mutex::new(VecDeque::new()),
			root:   stencil_files::proto::path_string(root),
			config: Mutex::new(config),
			limit:  Mutex::new(stencil_git::worker::DEFAULT_LIMIT),
			opened: Mutex::new(None),
			ops:    Mutex::new(HashMap::new()),
			reads:  Mutex::new(std::collections::BTreeMap::new()),
		});
		self.shared.gits.lock().insert(id, Arc::clone(&track));
		Box::new(GitSession { id, track, next: AtomicU64::new(0), shared: Arc::clone(&self.shared) })
	}
}

/// A repository's engine on a daemon's machine ([`GitLink`]'s `open`).
///
/// Its `Job::Open` starts the engine there; later jobs go to it under
/// tickets numbered here. A reconnect re-sends the open; a dropped
/// connection fails every mutation in flight (`Event::Done` with an error).
/// Dropping it ends the engine.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
#[derive(Debug)]
pub struct GitSession {
	/// Its id on the connection.
	id:     u64,
	/// Its events, open and mutations in flight.
	track:  Arc<GitTrack>,
	/// The last ticket handed out.
	next:   AtomicU64,
	/// The connection.
	shared: Arc<Shared>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl stencil_git::worker::Engine for GitSession {
	fn submit(&self, job: stencil_git::worker::Job) -> u64 {
		use stencil_git::worker::Job;

		use super::git::GitRequest;

		let ticket = self.next.fetch_add(1, Ordering::Relaxed) + 1;
		// Held while sending: no request overtakes a reopen.
		let down = self.shared.git_down.lock();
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
			self.shared.send_git(self.id, &request);
		}
		ticket
	}

	fn drain(&self) -> Vec<(u64, stencil_git::worker::Event)> {
		self.track.events.lock().drain(..).collect()
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl Drop for GitSession {
	fn drop(&mut self) {
		let down = self.shared.git_down.lock();
		self.shared.gits.lock().remove(&self.id);
		// While the link is down its engine is gone already, and the
		// reopen no longer knows it.
		if !*down {
			self
				.shared
				.send_git(self.id, &super::git::GitRequest::Close);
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
	/// Its id on the connection.
	id:      u64,
	/// What arrived for it.
	sampled: Arc<Sampled>,
	/// The connection.
	shared:  Arc<Shared>,
}

impl ProcsSession {
	/// Samples every `every` while `on`, else pauses (the newest sample
	/// stays); the first that is `on` samples at once.
	pub fn run(&self, on: bool, every: Duration) {
		let every_ms = u64::try_from(every.as_millis()).unwrap_or(u64::MAX);
		let run = super::procs::ProcsRequest::Run { on, every_ms };
		let mut last = self.sampled.run.lock();
		if last.as_ref() == Some(&run) {
			return;
		}
		send_procs(&self.shared, self.id, &run);
		*last = Some(run);
	}

	/// Samples at once (also while paused).
	pub fn refresh(&self) {
		send_procs(&self.shared, self.id, &super::procs::ProcsRequest::Refresh);
	}

	/// Sends `signal` to each of `targets` (id, name) on the host; how it
	/// went comes as a [`super::procs::ProcsReply::Signaled`].
	pub fn signal(&self, signal: stencil_procs::Signal, targets: Vec<(u32, String)>) {
		send_procs(&self.shared, self.id, &super::procs::ProcsRequest::Signal { signal, targets });
	}

	/// The newest sample.
	pub fn latest(&self) -> Option<Arc<stencil_procs::Snapshot>> {
		self.sampled.latest.lock().clone()
	}

	/// Signal outcomes and failures that arrived since the last call.
	pub fn take_news(&self) -> Vec<super::procs::ProcsReply> {
		self.sampled.news.lock().drain(..).collect()
	}

	/// Whether [`Self::take_news`] has anything.
	pub fn has_news(&self) -> bool {
		!self.sampled.news.lock().is_empty()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last run
	/// goes out again.
	pub fn reattach(&mut self, client: &Client) {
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
			send_procs(&self.shared, self.id, &run);
		}
	}
}

impl Drop for ProcsSession {
	fn drop(&mut self) {
		self.shared.procs.lock().remove(&self.id);
		send_procs(&self.shared, self.id, &super::procs::ProcsRequest::Close);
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

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): posts in flight
	/// fail as [`OmpFailure::Lost`].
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
	let target = libc::pid_t::try_from(pid).map_err(|e| e.to_string())?;
	outlive_pane(socket);
	for signal in [libc::SIGTERM, libc::SIGKILL] {
		// SAFETY: kill has no memory preconditions.
		if unsafe { libc::kill(target, signal) } != 0 {
			let error = io::Error::last_os_error();
			if error.raw_os_error() != Some(libc::ESRCH) {
				return Err(format!("could not stop the old session daemon (pid {pid}): {error}"));
			}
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
/// signal's default action would end this window with them. SIGHUP gets a
/// handler that does nothing rather than `SIG_IGN`, which every program
/// this process starts from then on would inherit.
#[cfg(unix)]
fn outlive_pane(socket: &Path) {
	const extern "C" fn hung_up(_: libc::c_int) {}

	if std::env::var_os(PANE_SOCKET_ENV).is_none_or(|own| Path::new(&own) != socket) {
		return;
	}
	// SAFETY: a zeroed `sigaction` is a valid value to fill in, and the
	// handler does nothing.
	let installed = unsafe {
		let mut action: libc::sigaction = std::mem::zeroed();
		action.sa_sigaction = hung_up as extern "C" fn(libc::c_int) as libc::sighandler_t;
		action.sa_flags = libc::SA_RESTART;
		libc::sigemptyset(&raw mut action.sa_mask);
		libc::sigaction(libc::SIGHUP, &raw const action, std::ptr::null_mut())
	};
	if installed != 0 {
		tracing::warn!(error = %io::Error::last_os_error(), "cannot outlive the pane's hang-up");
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
	use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

	use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

	// SAFETY: opens a terminate-only handle; checked below.
	let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
	// A failure (the daemon may be exiting already) shows in whether the
	// pipe goes.
	let failed = if process.is_null() {
		Some(io::Error::last_os_error())
	} else {
		// SAFETY: a fresh handle nothing else owns.
		let process = unsafe { OwnedHandle::from_raw_handle(process) };
		// SAFETY: a live process handle with terminate access.
		(unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0).then(io::Error::last_os_error)
	};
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
/// spawns it detached: its own process group, no stdio, on Windows no
/// console either.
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
	let mut command = std::process::Command::new(exe);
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
		unsafe { command.pre_exec(stencil_platform::open_files::restore) };
	}
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;

		use windows_sys::Win32::System::Threading::{
			CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
		};
		command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
	}
	command
		.spawn()
		.map(|child| {
			tracing::debug!(program = "tern", pid = child.id(), "daemon process spawned");
		})
		.inspect_err(|error| {
			tracing::error!(error = %error, "cannot spawn daemon process");
		})
}

/// Whether Tern's launch agent is `exe`'s daemon on `socket`: it runs this
/// process's bundle's executable in launchd's environment, which sets none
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

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
mod tests {
	use stencil_git::{
		GitConfig,
		ops::Op,
		repos::Link as _,
		worker::{Event, Job},
	};

	use super::*;

	/// Two launches that each found no daemon and started one open windows
	/// of their own once it listens, not one window twice.
	#[test]
	fn launches_racing_the_daemons_start_open_windows_of_their_own() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = super::super::private_socket(dir.path());
		let launches = [(); 2].map(|()| {
			let socket = socket.clone();
			thread::spawn(move || {
				Client::await_daemon(&socket, "", Duration::from_secs(10), Attach::Fresh)
			})
		});
		thread::spawn(move || super::super::serve(&socket));
		let attached: Vec<(Client, Welcome)> = launches
			.into_iter()
			.map(|launch| launch.join().expect("launch").expect("attached"))
			.collect();
		let mut keys: Vec<Option<&str>> = attached.iter().map(|(_, w)| w.window.as_deref()).collect();
		keys.sort_unstable();
		assert_eq!(keys, [Some(""), Some("2")]);
	}

	/// Keeps what is sent.
	struct Recorder(Arc<Mutex<Vec<Request>>>);

	impl Transport for Recorder {
		fn send(&self, request: &Request) {
			self.0.lock().push(request.clone());
		}

		fn close(&self) {}

		fn rtt(&self) -> Option<Duration> {
			None
		}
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
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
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
		let next = Client::from_shared(Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&moved))))));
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

	/// A mirror takes what the daemon's prompt engine sends: a pane whose
	/// screen came takes it when the session applies the update, one whose
	/// screen is still on its way with that screen — but not what came
	/// before the screen, which carries it already. The config a window
	/// gives goes to the daemon and to the panes it starts.
	#[test]
	fn mirrors_take_the_daemons_prompt_values_and_config_in_order_with_their_screens() {
		use stencil_term::{Layout, PromptStyle, Values};

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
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
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
		shared.git_level(super::super::wire::GIT_LEVEL);
		let link = GitLink { shared: Arc::clone(&shared) };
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
		let id = *shared.gits.lock().keys().next().expect("a session");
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
		assert!(shared.gits.lock().is_empty());
	}

	/// Refreshes the engine coalesces leave no ticket behind, and a
	/// reconnect reopens the engine at the history its view paged in (an
	/// answered `Job::Snapshot`'s limit), asking again neither snapshots
	/// nor refreshes (the reopen reads a snapshot).
	#[test]
	fn a_reconnect_keeps_the_paged_history_and_reads_one_snapshot() {
		use super::super::git::{GitReply, GitRequest};

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
		shared.git_level(super::super::wire::GIT_LEVEL);
		let link = GitLink { shared: Arc::clone(&shared) };
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		let open = engine.submit(Job::Open);
		let id = *shared.gits.lock().keys().next().expect("a session");
		let track = Arc::clone(&shared.gits.lock()[&id]);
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
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
		shared.git_level(super::super::wire::GIT_LEVEL);
		let link = GitLink { shared: Arc::clone(&shared) };
		let engine = link.open(Path::new("/srv/x"), GitConfig::default());
		engine.submit(Job::Open);
		shared.end_pending("gone");
		sent.lock().clear();
		shared.git_level(super::super::wire::GIT_LEVEL - 1);
		shared.reopen_gits();
		assert!(!shared.runs_git());
		assert!(git_sent(&sent).is_empty());
	}

	/// A link that reconnects asks a Files engine again for what its new
	/// engine there never heard: its root, and a project resolution whose
	/// answer was lost with the old one (the pane waited for it and followed
	/// nothing on that host). An answered resolution is not asked again.
	#[test]
	fn a_reconnect_asks_a_files_engine_again_for_its_root_and_an_unanswered_resolution() {
		use std::path::PathBuf;

		let sent = Arc::new(Mutex::new(Vec::new()));
		let shared = Arc::new(Shared::new(Box::new(Recorder(Arc::clone(&sent)))));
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
}
