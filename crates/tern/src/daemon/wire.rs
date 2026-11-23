//! The daemon's wire format: length-prefixed binary frames (see the
//! [module docs](super) for the conversation).
//!
//! A frame is a little-endian `u32` payload length, then the payload: a
//! protobuf `tern.daemon.Request` or `Reply` (`proto/daemon.proto`, the
//! schema between builds; `crate::pb` is its generated code). The enums
//! here are the API; each converts to and from its message, and
//! [`DecodeError`] tells a broken peer ([`DecodeError::Malformed`]) from a
//! newer one ([`DecodeError::Unknown`]). The daemon's state file
//! ([`State`]) is a magic and a `tern.daemon.State`.

use std::{
	collections::BTreeMap,
	io::{self, Read, Write},
	num::{NonZeroU16, NonZeroU32},
	sync::Arc,
	time::Duration,
};

use bytes::Bytes;
use prost::Message;
use serde::{Serialize, Serializer};
use stencil_color::Rgb8;
use stencil_term::{
	CaptureFormat, Key, Mods, MouseAction, MouseButton, PromptConfig, PromptStyle, SurfaceEnv,
	Theme, Values,
};

use super::{
	identity::{Hop, Identity, MAX_HOPS, Method},
	legacy,
};
use crate::{
	attention::{Approval, AttentionState},
	browse::Entry,
	limits::{Limits, Room, TabLimits},
	pb::{
		daemon as pb,
		daemon::{event, reply, request},
	},
	profile,
};

/// The protocol level.
///
/// 12: the protobuf encoding and [`Reply::Welcome`]'s `version`. 13:
/// [`Request::Upgrade`], and protobuf payloads for Files trees
/// ([`Request::Fs`], [`Reply::Fs`]), screen sharing ([`Request::Screen`],
/// [`Reply::Screen`]), screen and scrollback snapshots ([`Reply::Snapshot`],
/// [`Reply::History`], [`PaneState`]) — the Files and screen sharing ones on
/// new `oneof` numbers so that a level-12 peer ignores them instead of
/// failing on them; the remote handshake's own version
/// (`remote::proto::VERSION`) is separate. 14: plugins ([`PluginLaunch`],
/// [`Reply::Welcome`]'s `plugins`, [`Request::PluginReload`],
/// [`Request::BlockEvent`], the open relay and their replies). 15:
/// [`Request::Put`], [`Reply::Put`]. 16: [`Request::Hello`]'s `fresh`,
/// [`Reply::Welcome`]'s `window`, [`Request::CloseWindow`]. 17: git
/// sessions ([`Request::Git`], [`Reply::Git`]). 18: a window holds a
/// pane's [`Reply::History`] until that pane's [`Reply::Snapshot`] came,
/// so the network service may send it on a stream of its own. 19:
/// [`Reply::PasswordInput`]. 20: the prompt engine
/// ([`Request::PromptConfig`], [`Request::PromptPreview`],
/// [`Reply::PromptValues`], [`Reply::PromptConfig`]). 21: process
/// sessions ([`Request::Procs`], [`Reply::Procs`]). 22: canvases
/// ([`Request::Canvas`], [`Reply::Canvas`]). 23: [`Reply::Blob`], and a
/// [`Reply::Output`] without TSP `b` messages for windows at this level
/// ([`BLOB_LEVEL`]). 24: [`Reply::Image`], and a [`Reply::Output`] with a
/// reference in place of each kitty graphics upload relayed so for windows
/// at this level ([`IMAGE_LEVEL`]). 25: [`Request::Blobs`]
/// ([`BLOBS_LEVEL`]). 26: [`Request::Paste`]'s `flavors`. 27: git
/// sessions create repositories, fetch avatars and read AI staging units
/// ([`GIT_HOST_LEVEL`]). 28: profile
/// sessions ([`Request::Profile`], [`Reply::Profile`], [`PROFILE_LEVEL`]).
/// 29: omp sessions'
/// gateway posts ([`Request::Omp`], [`Reply::Omp`], [`OMP_LEVEL`]).
/// 30: notebook sessions ([`Request::Notebook`], [`Reply::Notebook`],
/// [`NOTEBOOK_LEVEL`]).
/// 31: hosted Carly (`daemon::omp::OmpRequest::Agent`, [`CARLY_LEVEL`]).
/// 32: tmux clients in panes ([`Reply::Tmux`], [`Request::TmuxWindow`],
/// [`Request::TmuxPane`], [`TMUX_LEVEL`]).
/// 33: SQLite sessions ([`Request::Sqlite`], [`Reply::Sqlite`],
/// [`SQLITE_LEVEL`]).
/// 34: relayed control lines ([`Request::Control`], [`Reply::ControlCall`],
/// [`CONTROL_LEVEL`]).
/// 35: tab resource ceilings ([`Spawn::limits`], [`PaneState::limits`],
/// [`Reply::Welcome`]'s `room`, [`LIMITS_LEVEL`]).
/// 36: git sessions read stored files for media viewers
/// (`stencil_git::worker::Job::Blob`), and a git diff's media sides carry
/// their bytes ([`GIT_BLOB_LEVEL`]).
/// 37: a network window connects at the welcome and takes each pane's
/// [`Reply::Snapshot`] as it comes ([`LATE_SNAPSHOTS`]).
/// 38: the daemon tells a pane's live surface the size it gives the program
/// (TSP `resize`), so windows send none ([`SURFACE_SIZE_LEVEL`]).
/// 39: restarts ([`Request::Restart`], [`Request::Relaunches`],
/// [`Reply::Relaunch`], [`Reply::Restart`], [`RESTART_LEVEL`]).
/// 40: built-in lenses turned off ([`Request::Lenses`]).
/// 41: the fold length of [`Request::Surfaces`] (`fold_lines`).
/// 42: windows pull pane screens and resume them ([`Request::Sync`],
/// [`Reply::Panes`], [`Reply::Synced`], [`Reply::Output`]'s `seq`), page
/// scrollback ([`Request::HistoryPage`], [`Reply::History`]'s `top` and
/// `more`) and say which panes they show ([`Request::Shown`])
/// ([`PULL_LEVEL`]).
/// 43: windows say whether shells draw native prompts
/// ([`Request::NativePrompt`]) and read and edit the machine's host
/// preferences ([`Request::HostSettings`], [`Reply::HostSettings`],
/// [`HOST_SETTINGS_LEVEL`]).
/// 44: git sessions read diff previews (`stencil_git::worker::Job::Peek`,
/// [`GIT_PEEK_LEVEL`]).
/// 45: a window told to relaunch hears when the restart failed
/// ([`Reply::RestartFailed`], [`RESTART_FAILED_LEVEL`]).
/// 46: a window on the daemon's machine names its graphical session when it
/// opens a screen (`stencil_screen::proto::Open::session`).
/// 47: the file hub searches projects
/// (`crate::files::wire::Request::Search`, [`SEARCH_LEVEL`]).
/// 48: clients follow what the panes ask of their user
/// ([`Request::Attention`], [`Reply::Attention`], [`ATTENTION_LEVEL`]).
/// 49: the tray ([`ClientKind::Tray`]) stops the daemon for its user
/// ([`Request::Shutdown`], [`Reply::Shutdown`], [`Stop`], [`Reply::Quit`])
/// and has a window show things ([`Request::Show`], [`Reply::Show`],
/// [`Reply::Shown`], [`Show`]), and a summary says an update is installed
/// ([`Summary::outdated`]) ([`TRAY_LEVEL`]).
/// 50: phones hand the host a grant to push what its panes ask to them
/// and say whether their app is in front ([`Request::PushGrant`],
/// [`Reply::PushGrant`], [`Request::PushRevoke`], [`Request::Presence`],
/// [`PUSH_LEVEL`]).
/// 51: a phone's grant asks the host to keep its Live Activity or Live
/// Update current ([`PushGrant::activity`], [`ACTIVITY_LEVEL`]).
/// 52: windows show the quick terminal ([`Show::Quick`]), and the daemon
/// keeps the quick terminal's window out of the windows it reopens and
/// keeps ([`QUICK_LEVEL`]); a structure taking another window key's pane
/// re-lists both keys' panes ([`HANDOFF_LEVEL`]).
/// 53: windows hear the widgets the daemon's plugins' host halves offer the
/// widget bar, after the welcome and whenever they change
/// ([`Reply::Widgets`]).
/// 54: windows ask for the hosts the machine saved and shares
/// ([`Request::SharedHosts`], [`Reply::SharedHosts`],
/// [`SHARED_HOSTS_LEVEL`]).
/// 55: [`Request::Put`]'s `mode`, the permission bits of a file a window
/// transfers to the daemon's host ([`TRANSFER_LEVEL`]).
/// 56: process sessions sample the machine's meters for a window's widget
/// bar ([`super::procs::ProcsRequest::Vitals`], [`VITALS_LEVEL`]).
/// 57: the daemon asked for and reported its own macOS privacy permissions
/// (`Request.Permissions`, `Reply.Permissions`), retired since: on macOS it
/// runs as Tern, which holds the window's permissions.
/// 58: a restart answers once its windows left or [`RESTART_WAIT`] passed,
/// counting apart those that did not leave, whose processes it ends
/// ([`Reply::Restart`]'s `failed`, [`RELAUNCHED_LEVEL`]).
/// 59: windows hand a click on a button of a plugin's widget card to the
/// plugin's host half ([`Request::WidgetAction`], [`WIDGET_ACTION_LEVEL`]).
/// 60: daemons answer [`Request::PaneSave`] ([`SAVE_LEVEL`]), and windows
/// draw omp's agents tray ([`AGENTS_TRAY_LEVEL`]).
/// 61: git sessions read review sources, a branch against its base or
/// commits (`stencil_git::worker::Job::Review`, [`GIT_REVIEW_LEVEL`]), and
/// working-tree files and committed changes carry their stamps.
/// 62: a script's or window's structure goes in only over the one it
/// edited ([`Request::SwapLayout`], [`Reply::LayoutSwapped`],
/// [`Inspect::revision`], [`Reply::Layout`]'s `revision`,
/// [`SWAP_LEVEL`]); daemons tell their panes'
/// programs when the surface feature `tray` comes or goes (a `features`
/// event), and leave it out while a window below [`AGENTS_TRAY_LEVEL`] is
/// attached ([`FEATURES_LEVEL`]).
/// 63: per-pane flow control ([`Request::PaneCredit`], [`CREDIT_LEVEL`]) and
/// lossless live mirror checkpoints (unfinished parser state and kitty
/// graphics in [`Reply::Snapshot`]): a pane that outruns a viewer pauses and
/// catches up in place instead of disconnecting the connection.
/// 64: a live [`Reply::Output`] carries its own parsed-byte credit.
///
/// Bumped when a message, a field or a value is added, or a peer starts
/// relying on new behavior, never a gate: peers of different levels serve
/// each other, skipping what they do not know (the compatibility notes in
/// `proto/daemon.proto`), and a window compares the daemon's to tell the
/// user it is behind.
pub const VERSION: u32 = 64;

/// First window level that consumes a receipt on its live output frame.
pub const OUTPUT_CREDIT_LEVEL: u32 = 64;

/// The first level whose windows return parsed-byte credit per pane
/// ([`Request::PaneCredit`]) and whose daemons bound in-flight pane output
/// per viewer, pausing and checkpointing only a lagging pane instead of
/// dropping the connection.
pub const CREDIT_LEVEL: u32 = 63;

/// Maximum encoded size of one split live checkpoint, including both graphics
/// buffers.
pub(super) const MAX_CHECKPOINT: usize = 1 << 30;

/// The first level whose daemons answer [`Request::SwapLayout`] and give
/// the revision of the structure they keep ([`Inspect::revision`],
/// [`Reply::Layout`]'s `revision`): a script's or window's structure edit
/// goes in only over the structure it edited, and is made again over
/// another client's that came in meanwhile. An older daemon ignores the
/// request, so a client publishes to it as before ([`Request::Layout`]),
/// the last structure in winning.
pub const SWAP_LEVEL: u32 = 62;

/// The first level whose windows draw omp's agents tray (the surface
/// feature `tray`, a `col` with role `omp.tray` in a surface's dock).
///
/// An older one draws the tray as a plain column of every card, finished
/// ones included, over the transcript, so while one is attached (a phone
/// not yet updated, say) the daemon's screens leave `tray` out of what they
/// tell programs, which then show their running work themselves.
pub const AGENTS_TRAY_LEVEL: u32 = 60;

/// The first level whose daemons tell their panes' programs themselves
/// when the surface feature `tray` comes or goes (a `features` event): from
/// the windows' Agents tray setting, and the windows attached
/// ([`AGENTS_TRAY_LEVEL`]).
///
/// A window tells an older one's programs through its mirrors of their
/// panes, and one of this level's not: its mirror, which knows only its own
/// setting, could put back the tray a window too old to draw it hides.
pub const FEATURES_LEVEL: u32 = 62;

/// The first level whose daemons answer [`Request::PaneSave`]: `tern
/// record` takes each pane's whole scrollback from them, an older one's
/// from what the window holds.
pub const SAVE_LEVEL: u32 = 60;

/// The first level whose daemons hand [`Request::WidgetAction`] to the
/// plugin's host half; an older one cannot decode it, so a window sends it
/// only to daemons from here on.
pub const WIDGET_ACTION_LEVEL: u32 = 59;

/// The first level whose process sessions sample the machine's meters
/// ([`super::procs::ProcsRequest::Vitals`]); an older daemon drops the
/// request as malformed, so a window asks only daemons from here on.
pub const VITALS_LEVEL: u32 = 56;

/// The first level whose daemons answer [`Request::SharedHosts`]; an older
/// one ignores it, so a window asks only daemons from here on.
pub const SHARED_HOSTS_LEVEL: u32 = 54;

/// The first level whose daemons give a file [`Request::Put`] writes the
/// permission bits its `mode` carries.
///
/// An older one ignores `mode` and keeps the file the user's alone (0600).
pub const TRANSFER_LEVEL: u32 = 55;

/// The first level whose windows show the quick terminal for
/// [`Show::Quick`], and whose daemons keep the quick terminal's window key
/// (`daemon::QUICK_WINDOW`) out of the windows they reopen and list as
/// kept ([`Summary::kept`]).
///
/// An older window ignores the request, and an older daemon would reopen
/// the quick terminal as a plain window.
pub const QUICK_LEVEL: u32 = 52;

/// The first level whose daemons re-list the panes of both window keys
/// ([`Reply::Panes`]) when a structure ([`Request::Layout`]) takes a pane
/// from another key.
///
/// An older one leaves the pane listed under the key it left, so a window
/// hands a pane off to another window only on daemons from here on.
pub const HANDOFF_LEVEL: u32 = 52;

/// The first level whose daemons post a host's activity for a grant that
/// asks for it ([`PushGrant::activity`]); an older one keeps the grant and
/// posts none, so a phone asks only daemons from here on.
pub const ACTIVITY_LEVEL: u32 = 51;

/// The first level whose daemons take a phone's push grant
/// ([`Request::PushGrant`], [`Request::PushRevoke`]) and heed its presence
/// ([`Request::Presence`]).
///
/// An older one ignores all three, so a phone that asked it would wait for
/// a [`Reply::PushGrant`] that never comes.
pub const PUSH_LEVEL: u32 = 50;

/// The first level whose daemons serve a tray ([`ClientKind::Tray`]).
///
/// They stop for their user ([`Request::Shutdown`]), have a window show
/// what the tray asks ([`Request::Show`]) and tell windows to quit
/// ([`Reply::Quit`]); an older one ignores the tray's hello and both
/// requests.
pub const TRAY_LEVEL: u32 = 49;

/// The first level whose daemons tell a client that asks what their panes
/// ask of their user ([`Request::Attention`], [`Reply::Attention`]).
///
/// An older one ignores the request, so its client would wait for a
/// summary that never comes.
pub const ATTENTION_LEVEL: u32 = 48;

/// The first level whose daemons' file hubs answer
/// `crate::files::wire::Request::Search`; an older one drops it as an
/// unknown request and never answers.
pub const SEARCH_LEVEL: u32 = 47;

/// The first level whose daemons read review sources for a window's git
/// sessions (`stencil_git::worker::Job::Review`); an older one drops the job
/// as a malformed request and never answers it.
pub const GIT_REVIEW_LEVEL: u32 = 61;

/// The first level whose daemons read diff previews for a window's git
/// sessions (`stencil_git::worker::Job::Peek`); an older one drops the job
/// as a malformed request and never answers it.
pub const GIT_PEEK_LEVEL: u32 = 44;

/// The first level whose daemons answer [`Request::HostSettings`]: a
/// window shows and edits a remote host's host preferences
/// ([`crate::settings::side`]) only on one of this level or later.
pub const HOST_SETTINGS_LEVEL: u32 = 43;

/// The first level whose windows pull each pane's screen.
///
/// A window of this level gets [`Reply::Panes`] after its welcome instead
/// of every screen and scrollback: it asks for each pane's screen with
/// [`Request::Sync`] (resuming a mirror it kept across a reconnect from the
/// last [`Reply::Output`] `seq` it applied), in the order it shows them and
/// a few at a time, and for scrollback a page at a time with
/// [`Request::HistoryPage`]. A pane's output reaches it only once that pane
/// is in sync ([`Reply::Synced`]).
pub const PULL_LEVEL: u32 = 42;

/// The first protocol level whose daemons hand their running programs to
/// the build replacing them ([`Request::Upgrade`]); older ones are stopped
/// and restore what they saved.
pub const HANDOFF: u32 = 13;

/// The first level whose daemons take [`Request::Put`]: send to cloud checks a
/// cloud machine's.
pub const PUT: u32 = 15;

/// The first level whose daemons run git sessions ([`Request::Git`]).
pub const GIT_LEVEL: u32 = 17;

/// The first level whose daemons create repositories, fetch avatars and
/// read AI staging units for a window's git sessions.
pub const GIT_HOST_LEVEL: u32 = 27;

/// The first level whose daemons sample their machine's processes for a
/// window ([`Request::Procs`]).
pub const PROCS_LEVEL: u32 = 21;

/// The first level whose daemons keep canvases ([`Request::Canvas`]).
pub const CANVAS_LEVEL: u32 = 22;

/// The first level whose daemons record profiles for a window
/// ([`Request::Profile`]).
pub const PROFILE_LEVEL: u32 = 28;

/// The first level whose daemons run omp sessions' gateway posts
/// ([`Request::Omp`]).
pub const OMP_LEVEL: u32 = 29;

/// The first level whose daemons run notebook kernels for a window
/// ([`Request::Notebook`]).
pub const NOTEBOOK_LEVEL: u32 = 30;

/// The first level whose daemons host Carly for a window
/// (`daemon::omp::OmpRequest::Agent` on [`Request::Omp`]).
pub const CARLY_LEVEL: u32 = 31;

/// The first level whose daemons tell a window what the tmux clients in its
/// panes show ([`Reply::Tmux`]) and switch their windows and panes
/// ([`Request::TmuxWindow`], [`Request::TmuxPane`]).
pub const TMUX_LEVEL: u32 = 32;

/// The first level whose daemons run SQLite engines for a window
/// ([`Request::Sqlite`]).
pub const SQLITE_LEVEL: u32 = 33;

/// The first level whose daemons relay control lines to windows
/// ([`Request::Control`]).
pub const CONTROL_LEVEL: u32 = 34;

/// The first level whose daemons restart Tern for a CLI
/// ([`Request::Restart`]).
pub const RESTART_LEVEL: u32 = 39;

/// The first level whose windows hear that a restart they were told of
/// failed ([`Reply::RestartFailed`]).
pub const RESTART_FAILED_LEVEL: u32 = 45;

/// The first level whose daemons answer [`Request::Restart`] once the
/// windows told left or [`RESTART_WAIT`] passed, saying how many did not
/// ([`Reply::Restart`]'s `failed`); they answer an older client at once.
pub const RELAUNCHED_LEVEL: u32 = 58;

/// How long a restarting daemon waits for the windows it told to leave
/// before it ends the processes of those still there and goes on
/// ([`Request::Restart`]).
pub const RESTART_WAIT: Duration = Duration::from_secs(10);

/// The first level whose daemons read stored files for a window's git
/// sessions.
///
/// They send a diff's media sides with their bytes
/// (`stencil_git::worker::Job::Blob`); older ones send image sides only,
/// binaries sized.
pub const GIT_BLOB_LEVEL: u32 = 36;

/// The first level whose daemons start a pane under its tab's resource
/// ceilings ([`Spawn::limits`]); an older one would start it unconfined.
pub const LIMITS_LEVEL: u32 = 35;

/// The first level whose windows take a pane's surface images as
/// [`Reply::Blob`]s and its [`Reply::Output`] without the TSP `b` messages
/// that carried them; older ones get the output raw.
pub const BLOB_LEVEL: u32 = 23;

/// The first level whose windows take kitty graphics uploads decoded.
///
/// They get the images a pane's screen decoded from direct uploads as
/// [`Reply::Image`]s and its [`Reply::Output`] (also without TSP `b`
/// messages) with a reference in place of each such upload; windows at
/// [`BLOB_LEVEL`] get the uploads in their output.
pub const IMAGE_LEVEL: u32 = 24;

/// The first level whose daemons answer [`Request::Blobs`]: a window asks
/// only those for the blobs its mirrors lack.
pub const BLOBS_LEVEL: u32 = 25;

/// The first level whose network windows connect at the [`Reply::Welcome`]
/// and take each pane's [`Reply::Snapshot`] as it comes.
///
/// An older one waits for every pane's screen within its connect deadline,
/// which megabytes of TSP surfaces (an omp chat) overrun on a slow link, so
/// a session daemon sends it each large screen twice: first without its
/// surfaces (`Screen::save_bare`), then whole, which replaces it. Its
/// scrollback rides the pane's stream, behind the whole screen, rather than
/// a stream of its own ([`Route::History`]), which could bring it before the
/// replacement and lose it.
pub const LATE_SNAPSHOTS: u32 = 37;

/// The first level whose daemons resize a pane's live surface.
///
/// The first level whose daemons tell a pane's live surface the size they
/// give its program (TSP `resize`, as the window whose sizes apply resizes
/// it or another window takes them over): windows showing the pane send no
/// `resize` of their own, so the program hears one width, not each
/// window's.
pub const SURFACE_SIZE_LEVEL: u32 = 38;

/// How many bytes one [`Request::Put`] carries at most.
pub const PUT_CHUNK: usize = 1 << 20;

/// Where windows put files from their own machine attached on the daemon's
/// host.
///
/// [`Request::Put`] writes each as `<xxh3 of its bytes>/<its name>` here (`~`:
/// the daemon user's home), for a pane or Carly; daemons remove ones older
/// than a week.
pub const ATTACHMENTS: &str = "~/.cache/tern/attachments";

/// The largest frame either side accepts (a snapshot of a huge scrollback
/// fits well within it).
pub const MAX_FRAME: usize = 256 << 20;

/// Why a payload did not decode to a message this build handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
	/// Not a message of this schema (bad protobuf, a value out of range, a
	/// required chain missing): the peer is broken; the connection ends.
	Malformed,
	/// A message kind or enum value this build does not know: a newer
	/// peer's. Ignore the frame.
	Unknown,
}

impl std::fmt::Display for DecodeError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Malformed => "malformed daemon message",
			Self::Unknown => "daemon message of a newer protocol",
		})
	}
}

impl std::error::Error for DecodeError {}

/// What a window asks the daemon (not `Eq`: [`Request::Screen`] input
/// carries coordinates as floats).
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
	/// The first message: the window's protocol level.
	Hello {
		/// [`VERSION`] as the window knows it.
		version:  u32,
		/// Who is connecting, as the network service verified it; `None`
		/// from a local window (the daemon's own user).
		identity: Option<Identity>,
		/// What is connecting.
		kind:     ClientKind,
		/// The window whose structure and panes it shows or scripts (empty:
		/// the first window). Each window key has a structure of its own,
		/// and its panes' screens and output reach only that key's windows.
		window:   String,
		/// A window opening afresh (a launch, New Window), not reconnecting:
		/// when another of the daemon's machine's windows already shows
		/// `window` (or, for a numbered key, its structure waits to reopen),
		/// it gets a key of its own (a launch's first window: first the key
		/// of a window of this machine that left without closing for good),
		/// which [`Reply::Welcome`]'s `window` names; another machine's
		/// window showing it is mirrored.
		fresh:    bool,
	},
	/// Start a program in a new pane.
	Spawn(Spawn),
	/// Input for pane `pane`'s program.
	Input {
		/// The pane.
		pane:  u64,
		/// Bytes to write.
		bytes: Bytes,
	},
	/// Resize pane `pane`'s pseudoterminal.
	Resize {
		/// The pane.
		pane:   u64,
		/// Columns.
		cols:   u16,
		/// Rows.
		rows:   u16,
		/// Pixel width of the grid.
		width:  u16,
		/// Pixel height of the grid.
		height: u16,
	},
	/// End pane `pane`'s program and forget it.
	Kill {
		/// The pane.
		pane: u64,
	},
	/// Clear pane `pane`'s screen and scrollback and have its program
	/// redraw: the clear reaches every window as [`Reply::Output`], after
	/// the output before it.
	Clear {
		/// The pane.
		pane: u64,
	},
	/// Show window `@window` of the tmux session the tmux client running in
	/// pane `pane` shows, as a click on its status line would (level 32).
	TmuxWindow {
		/// The pane the tmux client runs in.
		pane:   u64,
		/// The tmux window's `@` number.
		window: u32,
	},
	/// Make the tmux pane daemon pane `pane` mirrors ([`TmuxOverlay`]) the
	/// active pane of its window, as a click into it would (level 32).
	TmuxPane {
		/// The daemon pane mirroring the tmux pane.
		pane: u64,
	},
	/// The sessions, tabs and splits as the window now has them (opaque to
	/// the daemon but for its `panes` ids, JSON): kept as the structure of
	/// the sender's window key and relayed to that key's other windows.
	Layout(String),
	/// The structure as a script or window edited it from the one it took
	/// at revision `base` ([`Inspect::revision`], [`Reply::Layout`]'s
	/// `revision`), answered by [`Reply::LayoutSwapped`] ([`SWAP_LEVEL`]):
	/// kept and relayed as a [`Request::Layout`] only while the sender's
	/// window key's structure is still at that revision, or at the one the
	/// sender's own last kept edit got, so no client writes its edit over
	/// another's it has not taken.
	SwapLayout {
		/// The client's id for the answer.
		id:   u64,
		/// The revision the edit started from.
		base: u64,
		/// The structure (JSON).
		json: String,
	},
	/// Programs should get these colors (boxed: a request is otherwise a
	/// few words).
	Theme(Box<Theme>),
	/// The window gained focus: sizes follow it from now on.
	Focus,
	/// The window closes for good, not as the app quits: unless another
	/// window shows its key, that key's programs end and its structure goes,
	/// so no launch reopens it.
	CloseWindow,
	/// List a directory on the daemon's machine; answered by
	/// [`Reply::Dir`] batches carrying the same `id`.
	ListDir {
		/// The window's id for this listing.
		id:        u64,
		/// The directory: absolute, or `~`/`~/…`/relative to the daemon
		/// user's home.
		path:      String,
		/// Its children only, or the tree below it.
		depth:     Depth,
		/// Directories only.
		dirs_only: bool,
	},
	/// Stop listing `id` (the window no longer wants it).
	CancelList {
		/// The listing.
		id: u64,
	},
	/// Who started pane `pane` (`tern whoami`); allowed before
	/// [`Request::Hello`], answered by [`Reply::Identity`].
	Whoami {
		/// The pane.
		pane: u64,
	},
	/// What the daemon's screens tell programs in the surface `hello`
	/// (the daemon's screen answers it): the "Native program surfaces"
	/// setting, the window's appearance and its system's clock.
	Surfaces {
		/// Answer `hello` and model surfaces.
		enabled:       bool,
		/// The appearance is dark.
		dark:          bool,
		/// Reduce Motion is on.
		reduce_motion: bool,
		/// Show recognized commands' output as native blocks.
		lenses:        bool,
		/// The window shows native completion: shells start with
		/// `TERN_COMPLETE=1`.
		complete:      bool,
		/// The window's system reads a 12-hour clock.
		hour12:        bool,
		/// Long command output folds past this many lines (the "Fold output
		/// longer than" setting); `None` keeps it whole: no budget, no folds.
		fold_lines:    Option<NonZeroU32>,
		/// The "Agents tray" setting is off: `hello` leaves out `tray`.
		no_tray:       bool,
	},
	/// Keep pane `pane` after its program exits (its screen and exit status
	/// stay until it is killed), or let it go as usual.
	SetKeepOpen {
		/// The pane.
		pane: u64,
		/// Keep it.
		on:   bool,
	},
	/// The structure, every pane and every client; answered by
	/// [`Reply::Inspect`].
	Inspect {
		/// The client's id for the answer.
		id: u64,
	},
	/// Pane `pane`'s program and the job in front of its terminal;
	/// answered by [`Reply::Process`].
	Process {
		/// The client's id for the answer.
		id:   u64,
		/// The pane.
		pane: u64,
	},
	/// Write `bytes` into a file on the daemon's host (level 15): offset 0
	/// starts `<path>.part` afresh, later chunks continue it at `offset`,
	/// `done` moves it to `path`; files are the daemon user's alone
	/// (0600) unless `mode` says otherwise. Answered by [`Reply::Put`].
	Put {
		/// The client's id for the answer.
		id:     u64,
		/// Absolute, or `~`/`~/…`/relative to the daemon user's home.
		path:   String,
		/// Where in the file these bytes go.
		offset: u64,
		/// The chunk.
		bytes:  Bytes,
		/// The file is complete: move it into place.
		done:   bool,
		/// The file's Unix permission bits (narrowed by the daemon's umask)
		/// from [`TRANSFER_LEVEL`], read with offset 0; `None`: 0600.
		mode:   Option<u32>,
	},
	/// Pane `pane`'s screen as the daemon has it; answered by
	/// [`Reply::Capture`].
	Capture {
		/// The client's id for the answer.
		id:         u64,
		/// The pane.
		pane:       u64,
		/// How to write it.
		format:     CaptureFormat,
		/// Its scrollback too.
		scrollback: bool,
		/// Include surface main-region text.
		surfaces:   bool,
	},
	/// A key press for pane `pane`, encoded as its program's keyboard modes
	/// ask (application cursor keys, the kitty keyboard flags).
	Key {
		/// The pane.
		pane: u64,
		/// The key ([`key_named`]).
		key:  String,
		/// The modifiers held.
		mods: Mods,
	},
	/// A pointer event for pane `pane`, reported in its program's mouse
	/// tracking mode and encoding (nothing when it does not track).
	Mouse {
		/// The pane.
		pane:   u64,
		/// What happened.
		action: MouseAction,
		/// The button pressed or released, or held during motion.
		button: Option<MouseButton>,
		/// 0-based column.
		col:    u16,
		/// 0-based row.
		row:    u16,
		/// The modifiers held.
		mods:   Mods,
	},
	/// Text pasted into pane `pane` (bracketed when its program asked).
	Paste {
		/// The pane.
		pane:    u64,
		/// The text.
		text:    String,
		/// The clipboard's other flavors (MIME type, bytes) offered beside
		/// the text to a program that reads pastes (mode 5522); without
		/// text, another program gets the `image/png` one saved on the
		/// daemon's host, by its path. An older daemon pastes the text alone.
		flavors: Vec<(String, Bytes)>,
	},
	/// The events this client wants from now on, as [`Reply::Event`]
	/// (none: stop).
	Subscribe {
		/// The kinds.
		events: Events,
	},
	/// Answer [`Reply::Waited`] once pane `pane` meets `until`.
	Wait {
		/// The client's id for the answer.
		id:    u64,
		/// The pane.
		pane:  u64,
		/// The condition.
		until: Until,
	},
	/// A message for the Files tree session `id` of this client: the first
	/// starts the session's engine on the daemon's machine,
	/// [`stencil_files::proto::Request::Close`] ends it.
	Fs {
		/// The session (the client allocates it).
		id:      u64,
		/// What the engine is asked.
		request: stencil_files::proto::Request,
	},
	/// A message for git session `id` of this client (level 17): a
	/// `daemon::git::GitRequest` as JSON.
	Git {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// A message for process session `id` of this client (level 21): a
	/// `daemon::procs::ProcsRequest` as JSON.
	Procs {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// A message for profile session `id` of this client (level 28): a
	/// `daemon::profile::ProfileRequest` as JSON.
	Profile {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// A message for omp session `id` of this client (level 29): a
	/// `daemon::omp::OmpRequest` as JSON.
	Omp {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// A message for notebook session `id` of this client (level 30): a
	/// `daemon::notebook::NotebookRequest` as JSON.
	Notebook {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// A message for SQLite session `id` of this client (level 33): a
	/// `daemon::sqlite::SqliteRequest` as JSON.
	Sqlite {
		/// The session (the client allocates it).
		id:   u64,
		/// The request (JSON).
		json: String,
	},
	/// How every pane's Tern-rendered prompt looks from now on (level 20):
	/// panes started with a native prompt style and those started later
	/// take it. Windows send it on attach and when the settings change.
	PromptConfig(PromptConfig),
	/// Every native prompt shows this config without it being the config
	/// (level 20): the user hovers a choice. `None` shows the config
	/// again; so does a [`Request::PromptConfig`].
	PromptPreview(Option<PromptConfig>),
	/// A file message for the daemon's file hub.
	File(crate::files::wire::Request),
	/// A canvas message for the daemon's canvas hub (level 22).
	Canvas(crate::canvas::wire::Request),
	/// A browser automation op for a window's browser block (from a
	/// [`ClientKind::Cli`] client only): the daemon relays `json` to a local
	/// window as [`Reply::BrowserCall`] and its answer back as
	/// [`Reply::Browser`] carrying `id`.
	Browser {
		/// The client's id for the answer.
		id:   u64,
		/// The op (JSON, `{"op": …}`; see the daemon module docs).
		json: String,
	},
	/// A window's answer to [`Reply::BrowserCall`] `call`.
	BrowserAnswer {
		/// The daemon's call id.
		call: u64,
		/// The answer (JSON, `{"ok": …}` or `{"error": {"kind", "message"}}`).
		json: String,
	},
	/// This window runs browser ops (right after its hello): only windows
	/// that said so get [`Reply::BrowserCall`]s.
	Browsers,
	/// Stop the daemon as a stop signal would: every program ends and the
	/// state stays for the next daemon to restore. Only a local window may:
	/// a window restarting an older build's daemon.
	Stop,
	/// A message for screen sharing session `id` of this client:
	/// [`Open`](stencil_screen::proto::Request::Open) starts sharing the
	/// daemon machine's display,
	/// [`Close`](stencil_screen::proto::Request::Close) ends the session;
	/// anything else for a session not open is dropped.
	Screen {
		/// The session (the client allocates it).
		id:      u64,
		/// What the host is asked.
		request: stencil_screen::proto::Request,
	},
	/// Every pane keeps at most `lines` lines of scrollback, those started
	/// later too (the `scrollback_lines` setting): a pane holding more
	/// drops its oldest at once.
	Scrollback {
		/// The cap.
		lines: u64,
	},
	/// Built-in command lenses its screens leave off (the `lenses_disabled`
	/// setting), those running now included: their commands print cells.
	Lenses {
		/// The lenses' ids (`git.log`).
		off: Vec<String>,
	},
	/// Whether shells draw native prompt bars (the window's
	/// `native_prompt` setting, a viewer preference): off, a shell's fork
	/// starts without one.
	NativePrompt(bool),
	/// This machine's host preferences ([`crate::settings::side`]),
	/// answered by [`Reply::HostSettings`]: as they are, or after applying
	/// `patch` (JSON, `settings.json`'s shape, host preferences only) and
	/// saving them. Windows only.
	HostSettings {
		/// What to change; `None` reads.
		patch: Option<String>,
	},
	/// Replace the daemon with the build at `exe` in place (Unix `exec`),
	/// handing it every running program with its screen and scrollback
	/// ([`Handoff`]): nothing ends. Only a local window may ([`HANDOFF`]).
	/// [`Reply::Error`] answers `id` when it cannot; when it did, the
	/// connection closes and the socket answers as the new build.
	Upgrade {
		/// The question's id.
		id:  u64,
		/// The executable to become.
		exe: String,
	},
	/// Reload every plugin, or only `plugin` when it is not empty (an
	/// older daemon reloads them all); [`Reply::Plugins`] answers `id` (and
	/// is broadcast with id 0).
	PluginReload {
		/// The question's id.
		id:     u64,
		/// The one plugin to reload (empty: all).
		plugin: String,
	},
	/// An event from a lens block's native surface (fire-and-forget).
	BlockEvent {
		/// The pane.
		pane:  u64,
		/// The block's surface id.
		block: u32,
		/// The event (JSON).
		event: String,
	},
	/// Open something in a window (from a CLI client): relayed to a window
	/// that sent [`Request::Opens`] as [`Reply::OpenCall`], answered by
	/// [`Reply::Open`] carrying `id`.
	Open {
		/// The client's id for the answer.
		id:      u64,
		/// The request (`open::Request` JSON).
		request: String,
	},
	/// A window's answer to [`Reply::OpenCall`] `call`.
	OpenAnswer {
		/// The daemon's call id.
		call:  u64,
		/// The answer (`open::Reply` JSON).
		reply: String,
	},
	/// This window takes relayed opens: only windows that said so get
	/// [`Reply::OpenCall`]s.
	Opens,
	/// A control-protocol command line from a [`ClientKind::Cli`] client for
	/// the window showing its window key: relayed to a local window that
	/// said [`Request::Controls`] as [`Reply::ControlCall`], answered by
	/// [`Reply::Control`] carrying `id`.
	Control {
		/// The client's id for the answer.
		id:   u64,
		/// The command line.
		line: String,
	},
	/// A window's reply line to [`Reply::ControlCall`] `call`.
	ControlAnswer {
		/// The daemon's call id.
		call:  u64,
		/// The reply line (control-protocol JSON).
		reply: String,
	},
	/// This window runs relayed control lines (right after its hello): only
	/// windows that said so get [`Reply::ControlCall`]s.
	Controls,
	/// Restart Tern on this machine as it is installed now (from a
	/// [`ClientKind::Cli`] client or the tray, [`RESTART_LEVEL`]): every
	/// local window
	/// that said [`Request::Relaunches`] hears [`Reply::Relaunch`], and
	/// [`Reply::Restart`] answers `id` once those windows left or
	/// [`RESTART_WAIT`] passed, the daemon having ended the processes of
	/// those still there (at once to a client before [`RELAUNCHED_LEVEL`]).
	/// When the daemon's executable changed on disk since it started (the
	/// answer's `kept` is `None`), the daemon then becomes that build in
	/// place, as [`Request::Upgrade`] does: the connection closes, or
	/// [`Reply::Error`] answers `id` with why it could not.
	Restart {
		/// The question's id.
		id: u64,
	},
	/// This window starts Tern again when a restart asks (right after its
	/// hello): only windows that said so get [`Reply::Relaunch`]es.
	Relaunches,
	/// Pane `pane`'s mirror names blobs `ids` in its `image` nodes but
	/// neither holds them nor finds them in the window machine's blob cache
	/// (sent while the window was away, to another pane, or before a
	/// restart): the daemon answers each it holds or finds in its own blob
	/// cache with a [`Reply::Blob`] to this window alone (level 25).
	Blobs {
		/// The pane.
		pane: u64,
		/// The blob ids (sha256, lowercase hex).
		ids:  Vec<String>,
	},
	/// Bring pane `pane`'s mirror in this window into sync ([`PULL_LEVEL`]):
	/// replay the output it missed since `have` (the last [`Reply::Output`]
	/// `seq` it applied, given only for a mirror from daemon run `epoch`)
	/// when the daemon still holds all of it and that costs less than the
	/// screen, else send a fresh [`Reply::Snapshot`]; [`Reply::Synced`]
	/// follows either way, and from then on the pane's output reaches this
	/// window.
	Sync {
		/// The pane.
		pane:  u64,
		/// The daemon run the mirror's `have` counts in ([`Reply::Panes`]).
		epoch: u64,
		/// The last output the mirror applied; `None`: it has no mirror.
		have:  Option<u64>,
	},
	/// Send pane `pane`'s scrollback lines older than absolute line
	/// `before`, the newest that fit in `max` bytes, as a [`Reply::History`]
	/// ([`PULL_LEVEL`]).
	HistoryPage {
		/// The pane.
		pane:       u64,
		/// The absolute line the page ends before ([`Reply::Synced`]'s
		/// `lines`, then each page's `top`).
		before:     u64,
		/// The page's most bytes.
		max:        u32,
		/// The scrollback numbering `before` counts in: the `generation` of
		/// the [`Reply::Synced`] or [`Reply::History`] it came from. When the
		/// daemon renumbered the lines below `before` since (a resize
		/// rewrapped them, output folded), it answers with a fresh
		/// [`Reply::Snapshot`] and [`Reply::Synced`] instead of a page.
		generation: u64,
	},
	/// The panes this window shows now, the focused one first
	/// ([`PULL_LEVEL`]): the network service sends their streams ahead of
	/// the others, and the daemon says so of each in its attention
	/// summaries ([`PaneSummary::shown`]).
	Shown {
		/// The panes.
		panes: Vec<u64>,
	},
	/// Whether this client follows what the daemon's panes ask of their
	/// user ([`ATTENTION_LEVEL`]): a [`Reply::Attention`] at once, then one
	/// after each change, the changes of a quarter second in one.
	Attention {
		/// It follows them (false: it stops).
		on: bool,
	},
	/// Stop the daemon for its user, keeping its sessions for the next one
	/// ([`TRAY_LEVEL`]; from the tray, a command line or a window on its
	/// machine). The daemon decides and answers [`Reply::Shutdown`]
	/// ([`Stop`]): while programs run it stops only when `confirmed`, and
	/// it refuses when it could not make the stop hold. Stopping, it marks
	/// its sessions held (`daemon::hold`, so that nothing but its user
	/// starts one again), answers, tells its machine's windows and the
	/// tray [`Reply::Quit`], and stops as [`Request::Stop`] does once those
	/// windows left or [`RESTART_WAIT`] passed. [`Reply::Error`] answers
	/// `id` when anyone else asks.
	Shutdown {
		/// The question's id.
		id:        u64,
		/// The programs' user said yes to a question that named them, or
		/// typed `tern daemon stop`: without it a daemon whose programs
		/// run only answers what would end ([`Stop::Confirm`]).
		confirmed: bool,
	},
	/// Have a window on the daemon's machine show `what` ([`TRAY_LEVEL`];
	/// from the tray or a command line on its machine): the daemon tells
	/// one [`Reply::Show`] and answers [`Reply::Shown`]. [`Reply::Error`]
	/// answers `id` when anyone else asks.
	Show {
		/// The question's id.
		id:   u64,
		/// What to show.
		what: Show,
	},
	/// A phone hands the host a grant to push what its panes ask of their
	/// user to it while nobody looks ([`PUSH_LEVEL`]), replacing an earlier
	/// one of the same id; answered by a [`Reply::PushGrant`]. Only a
	/// [`ClientKind::Remote`] client may say it: the network service
	/// authenticated it.
	PushGrant {
		/// The request id for the answer.
		id:    u64,
		/// The grant.
		grant: PushGrant,
	},
	/// The daemon forgets grant `grant` and pushes with it no more
	/// ([`PUSH_LEVEL`]); only a [`ClientKind::Remote`] client may say it.
	PushRevoke {
		/// The grant's id.
		grant: String,
	},
	/// A phone's app came to the front or left it ([`PUSH_LEVEL`]): one
	/// that left looks at nothing, so what the panes ask is pushed to it. A
	/// client that never says it counts as active while attached.
	Presence {
		/// Its app is in front.
		active: bool,
	},
	/// The hosts the machine saved and shares with the devices that connect
	/// to it ([`SHARED_HOSTS_LEVEL`]), answered by [`Reply::SharedHosts`].
	/// Windows only.
	SharedHosts,
	/// A click on button `act` of row `row` of plugin `plugin`'s widget
	/// `widget`'s card, for the plugin's host half
	/// ([`WIDGET_ACTION_LEVEL`], fire-and-forget). Windows only.
	WidgetAction {
		/// The plugin's id.
		plugin: String,
		/// The widget's id within the plugin.
		widget: String,
		/// The row's id.
		row:    String,
		/// The button's id.
		act:    String,
	},
	/// Pane `pane`'s screen and whole scrollback as the daemon keeps them,
	/// answered by [`Reply::PaneSaved`] ([`SAVE_LEVEL`]): what `tern
	/// record` starts from.
	PaneSave {
		/// The client's id for the answer.
		id:   u64,
		/// The pane.
		pane: u64,
	},
	/// Returns `bytes` of parsed pane-stream credit for `pane`
	/// ([`CREDIT_LEVEL`]): sent once the window's mirror parses output, so
	/// the daemon bounds unacknowledged output per pane and pauses/resyncs
	/// only a lagging pane without closing the connection.
	PaneCredit {
		/// The pane.
		pane:  u64,
		/// Bytes parsed into the mirror since the previous credit return.
		bytes: u64,
	},
}

/// A host a machine saved and shares ([`Reply::SharedHosts`]): where it is
/// and what the machine calls it. No key or secret goes with it: a device
/// connecting to it pins its key and logs in on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedHost {
	/// Its address (`user@host:port` or `user@<endpoint id>`).
	pub address: String,
	/// The display name the machine gave it, if any.
	pub name:    Option<String>,
}

/// What became of a request to stop the daemon ([`Request::Shutdown`],
/// [`Reply::Shutdown`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
	/// It stops; its machine's windows were told to quit. What it ends.
	Stopping {
		/// How many panes' programs run.
		programs: u32,
		/// How many of them are agents mid-turn.
		working:  u32,
	},
	/// Programs run and the request was not confirmed; nothing changed.
	/// Ask the user, naming these, then ask again confirmed.
	Confirm {
		/// How many panes' programs run.
		programs: u32,
		/// How many of them are agents mid-turn.
		working:  u32,
	},
	/// It will not stop, and nothing changed.
	Refused {
		/// Why, and what to do about it, in words for the user.
		reason: String,
	},
}

/// What the tray asks a window on the daemon's machine to show
/// ([`Request::Show`], [`Reply::Show`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Show {
	/// Bring Tern to the front.
	Front,
	/// Bring Tern to the front, or hide it while it is in front.
	Toggle,
	/// Bring Tern to the front on this pane, switching window, tab and
	/// session.
	Pane(u64),
	/// Open a new window.
	NewWindow,
	/// Reopen the window of this key, whose sessions the daemon keeps while
	/// no window shows them ([`Summary::kept`]); told to a window that shows
	/// it, bring that window forward.
	Window(String),
	/// Open the settings.
	Settings,
	/// Open Connect from mobile.
	Pairing,
	/// Show the quick terminal, or hide it while it has focus
	/// ([`QUICK_LEVEL`]).
	Quick,
}

/// What a phone gives a host to push notifications to it
/// ([`Request::PushGrant`]).
///
/// It says where to post, what to post with and the key only the two of
/// them hold, so the gateway and the push services carry text they cannot
/// read.
#[derive(Clone, PartialEq, Eq)]
pub struct PushGrant {
	/// The push gateway's URL (`https://…`; `http://` only for this
	/// machine's own, a test's).
	pub gateway:  String,
	/// The grant's id at the gateway (16 bytes, base64url without padding).
	pub grant:    String,
	/// Its secret there (32 bytes, base64url without padding).
	pub secret:   String,
	/// The AES-256-GCM key the phone opens the sealed text with.
	pub key:      [u8; 32],
	/// The phone's name, for logs and listings.
	pub device:   String,
	/// Push a pane that starts waiting on its user.
	pub needs:    bool,
	/// Push finished and failed turns.
	pub turns:    bool,
	/// Post what the host's agents do to the phone's live surface (an iOS
	/// Live Activity, an Android Live Update) and take its answers
	/// ([`ACTIVITY_LEVEL`]); false from a phone that knows none.
	pub activity: bool,
}

/// Without the secret and the key, which no log may hold.
impl std::fmt::Debug for PushGrant {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("PushGrant")
			.field("gateway", &self.gateway)
			.field("grant", &self.grant)
			.field("device", &self.device)
			.field("needs", &self.needs)
			.field("turns", &self.turns)
			.field("activity", &self.activity)
			.finish_non_exhaustive()
	}
}

/// A plugin block type a pane runs in place of a program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginLaunch {
	/// The block type.
	pub kind:  String,
	/// Its arguments.
	pub args:  Vec<String>,
	/// The state its `save` last returned (JSON); `None`: a fresh block.
	pub state: Option<String>,
}

/// What connects to the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
	/// A window showing panes: gets every pane's screen and output.
	Window,
	/// A script or command line: gets answers and the events it subscribed
	/// to, no screens or output.
	Cli,
	/// A client on another machine, through the network service (the daemon
	/// says so; a hello cannot claim it).
	Remote,
	/// The tray icon's helper on the daemon's machine ([`TRAY_LEVEL`]):
	/// gets answers and what it follows, no screens or output. Only its
	/// hello says so: the daemon lists it among no clients ([`Inspect`],
	/// client [`Event`]s, [`Summary::clients`]), so that a build from
	/// before the tray never reads a kind it does not know.
	Tray,
}

impl ClientKind {
	/// Whether it is a window, on the daemon's machine or another: it
	/// shows panes, so it gets their screens and output and counts where
	/// the daemon asks who looks at a window key. A script and the tray do
	/// neither.
	pub const fn is_window(self) -> bool {
		matches!(self, Self::Window | Self::Remote)
	}
}

/// When a [`Request::Wait`] is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
	/// The program exited (the answer carries its status).
	Exit,
	/// The shell shows its prompt (shell integration marks it).
	Prompt,
	/// The program wrote nothing for this many milliseconds.
	Idle(u32),
}

/// A set of [`Event`] kinds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Events(u32);

impl Events {
	/// Every kind.
	pub const ALL: Self = Self((1 << 10) - 1);
	/// The name of every kind at once.
	const ALL_NAME: &str = "all";
	/// [`Event::Bell`].
	pub const BELL: Self = Self(1 << 9);
	/// [`Event::ClientConnected`].
	pub const CLIENT_CONNECTED: Self = Self(1);
	/// [`Event::ClientLeft`].
	pub const CLIENT_LEFT: Self = Self(1 << 1);
	/// [`Event::CwdChanged`].
	pub const CWD_CHANGED: Self = Self(1 << 8);
	/// [`Event::LayoutChanged`].
	pub const LAYOUT_CHANGED: Self = Self(1 << 6);
	/// Every kind with its name, as [`Event`] serializes it.
	const NAMED: [(&str, Self); 10] = [
		("client_connected", Self::CLIENT_CONNECTED),
		("client_left", Self::CLIENT_LEFT),
		("pane_spawned", Self::PANE_SPAWNED),
		("pane_resized", Self::PANE_RESIZED),
		("pane_closed", Self::PANE_CLOSED),
		("pane_exited", Self::PANE_EXITED),
		("layout_changed", Self::LAYOUT_CHANGED),
		("title_changed", Self::TITLE_CHANGED),
		("cwd_changed", Self::CWD_CHANGED),
		("bell", Self::BELL),
	];
	/// No kind.
	pub const NONE: Self = Self(0);
	/// [`Event::PaneClosed`].
	pub const PANE_CLOSED: Self = Self(1 << 4);
	/// [`Event::PaneExited`].
	pub const PANE_EXITED: Self = Self(1 << 5);
	/// [`Event::PaneResized`].
	pub const PANE_RESIZED: Self = Self(1 << 3);
	/// [`Event::PaneSpawned`].
	pub const PANE_SPAWNED: Self = Self(1 << 2);
	/// [`Event::TitleChanged`].
	pub const TITLE_CHANGED: Self = Self(1 << 7);

	/// The kind called `name` (`pane_exited`), or every kind for `all`.
	pub fn named(name: &str) -> Option<Self> {
		if name == Self::ALL_NAME {
			return Some(Self::ALL);
		}
		Self::NAMED
			.iter()
			.find(|(n, _)| *n == name)
			.map(|&(_, kind)| kind)
	}

	/// Every name [`Self::named`] takes, `all` first (`tern events
	/// --filter` completes them).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub(crate) fn names() -> impl Iterator<Item = &'static str> {
		std::iter::once(Self::ALL_NAME).chain(Self::NAMED.iter().map(|(name, _)| *name))
	}

	/// Whether every kind of `other` is in the set.
	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}

	/// The set with the kinds of `other` added.
	#[must_use]
	pub const fn with(self, other: Self) -> Self {
		Self(self.0 | other.0)
	}

	/// Whether the set is empty.
	pub const fn is_empty(self) -> bool {
		self.0 == 0
	}
}

/// News a subscribed client hears ([`Request::Subscribe`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
	/// A client said hello.
	ClientConnected(ClientInfo),
	/// A client that had said hello disconnected.
	ClientLeft(ClientInfo),
	/// Client `by` started pane `pane`.
	PaneSpawned {
		/// The pane.
		pane: u64,
		/// The client's connection id.
		by:   u64,
	},
	/// Pane `pane`'s terminal changed size.
	PaneResized {
		/// The pane.
		pane: u64,
		/// Columns.
		cols: u16,
		/// Rows.
		rows: u16,
	},
	/// Client `by` killed pane `pane`.
	PaneClosed {
		/// The pane.
		pane: u64,
		/// The client's connection id.
		by:   u64,
	},
	/// Pane `pane`'s program exited.
	PaneExited {
		/// The pane.
		pane:   u64,
		/// Its exit status.
		status: i32,
	},
	/// Client `by` published a new structure.
	LayoutChanged {
		/// The client's connection id.
		by: u64,
	},
	/// Pane `pane`'s program set its title.
	TitleChanged {
		/// The pane.
		pane:  u64,
		/// The title.
		title: String,
	},
	/// Pane `pane`'s shell reported its directory (empty: cleared), the
	/// program of a pane running a command, whose shell reports none (an
	/// agent), moved to another, or a tmux client in front of its shell
	/// shows a tmux pane working in another (`followed`).
	CwdChanged {
		/// The pane.
		pane:     u64,
		/// The directory.
		cwd:      String,
		/// The daemon followed a tmux client in front of the shell into
		/// the directory of the tmux pane it shows, or back to the shell's
		/// own once it left: windows take it over the shell's report.
		followed: bool,
	},
	/// Pane `pane`'s program rang the bell.
	Bell {
		/// The pane.
		pane: u64,
	},
}

impl Event {
	/// Its kind, for matching a subscription.
	pub const fn kind(&self) -> Events {
		match self {
			Self::ClientConnected(_) => Events::CLIENT_CONNECTED,
			Self::ClientLeft(_) => Events::CLIENT_LEFT,
			Self::PaneSpawned { .. } => Events::PANE_SPAWNED,
			Self::PaneResized { .. } => Events::PANE_RESIZED,
			Self::PaneClosed { .. } => Events::PANE_CLOSED,
			Self::PaneExited { .. } => Events::PANE_EXITED,
			Self::LayoutChanged { .. } => Events::LAYOUT_CHANGED,
			Self::TitleChanged { .. } => Events::TITLE_CHANGED,
			Self::CwdChanged { .. } => Events::CWD_CHANGED,
			Self::Bell { .. } => Events::BELL,
		}
	}
}

/// What runs in a daemon ([`Reply::Inspect`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Inspect {
	/// The sessions, tabs and splits as a window last published them.
	#[serde(serialize_with = "raw_json")]
	pub layout:   Option<String>,
	/// Every pane.
	pub panes:    Vec<PaneInfo>,
	/// Every client that said hello.
	pub clients:  Vec<ClientInfo>,
	/// The revision of `layout`, which changes with each structure the
	/// daemon keeps for the window key: the `base` of a
	/// [`Request::SwapLayout`] editing it. 0: none kept, or a daemon before
	/// [`SWAP_LEVEL`].
	pub revision: u64,
}

/// One pane in an [`Inspect`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PaneInfo {
	/// The pane.
	pub pane:             u64,
	/// The program it runs.
	pub program:          String,
	/// Its arguments.
	pub args:             Vec<String>,
	/// Its working directory: the last its shell reported, else where it
	/// started.
	pub cwd:              String,
	/// Columns.
	pub cols:             u16,
	/// Rows.
	pub rows:             u16,
	/// Pixel width of its grid (0: never reported).
	pub width:            u16,
	/// Pixel height of its grid (0: never reported).
	pub height:           u16,
	/// Its program's exit status, once it exited.
	pub exited:           Option<i32>,
	/// Who started it.
	pub identity:         Identity,
	/// It stays after its program exits ([`Request::SetKeepOpen`]).
	pub keep_open:        bool,
	/// The title its program set.
	pub title:            String,
	/// `cwd` is where the tmux pane a tmux client in front of its shell
	/// shows works ([`Event::CwdChanged`]'s `followed`).
	pub followed:         bool,
	/// The session file the omp it runs reported (`omp_session_file`);
	/// `None` from daemons that don't say.
	pub omp_session_file: Option<String>,
	/// Milliseconds since its program last wrote output (0 from daemons that
	/// don't say).
	pub quiet_ms:         u64,
	/// Its program says it is mid-work (OSC 7501 working or blocked).
	pub working:          bool,
}

/// What a tmux client running in a pane shows ([`Reply::Tmux`]).
///
/// Its tmux server told the daemon: the session's windows for a native
/// status line, and where the visible tmux panes whose programs speak TSP
/// sit in the client. Each of those is mirrored by a daemon pane of its own,
/// which the window draws over the tmux client's grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TmuxView {
	/// The session's name.
	pub session:     String,
	/// The session's windows, in index order.
	pub windows:     Vec<TmuxWindow>,
	/// The client's width in cells.
	pub cols:        u16,
	/// The client's height in cells, the status line included: while the
	/// pane's grid has another size (a resize on its way), nothing lines up.
	pub rows:        u16,
	/// Rows tmux's status line takes (0: `status off`).
	pub status_rows: u16,
	/// The status line is at the top (`status-position top`).
	pub status_top:  bool,
	/// The visible tmux panes of the current window whose programs speak
	/// TSP.
	pub overlays:    Vec<TmuxOverlay>,
	/// Every daemon pane mirroring a TSP program's tmux pane in the session,
	/// shown or not (another window, a zoom, copy mode): a window keeps its
	/// mirror of each while it is listed, so showing it again needs no new
	/// snapshot. [`Self::overlays`] name only these.
	pub mirrors:     Vec<u64>,
}

/// A tmux window as a status line lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TmuxWindow {
	/// Its `@` number.
	pub id:     u32,
	/// Its index in the session.
	pub index:  u32,
	/// Its name.
	pub name:   String,
	/// It is the session's current window.
	pub active: bool,
	/// tmux's `window_flags` (`*` current, `-` last, `#` activity, `!`
	/// bell, `~` silence, `M` marked, `Z` zoomed).
	pub flags:  String,
}

/// A tmux pane mirrored by daemon pane [`Self::pane`]: where it sits in the
/// tmux client's grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TmuxOverlay {
	/// The daemon pane mirroring it.
	pub pane:   u64,
	/// Its first column in the client.
	pub col:    u16,
	/// Its first row in the client (the status line above counted).
	pub row:    u16,
	/// Its width in cells.
	pub cols:   u16,
	/// Its height in cells.
	pub rows:   u16,
	/// It is its window's active pane: the tmux client's keys reach its
	/// program.
	pub active: bool,
}

/// What a daemon's panes ask of their user and who looks at them
/// ([`Reply::Attention`]): what a tray icon or a phone's notifications
/// show without a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
	/// Every pane of every window key, by id (tmux mirrors aside).
	pub panes:    Vec<PaneSummary>,
	/// How many panes' programs still run.
	pub running:  u32,
	/// How many panes are [`AttentionState::Working`].
	pub working:  u32,
	/// How many panes are [`AttentionState::Waiting`].
	pub waiting:  u32,
	/// The window keys a window shows, in order (empty: the first
	/// window's).
	pub attached: Vec<String>,
	/// The window keys whose structure the daemon keeps while no window
	/// shows them, in order; never the quick terminal's
	/// (`daemon::QUICK_WINDOW`, from [`QUICK_LEVEL`]).
	pub kept:     Vec<String>,
	/// The windows attached, by connection id; scripts are not listed.
	pub clients:  Vec<ClientSummary>,
	/// The executable the daemon started from changed on disk since (an
	/// update is installed): [`Request::Restart`] has it become that build
	/// ([`TRAY_LEVEL`]).
	pub outdated: bool,
}

/// One pane in a [`Summary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneSummary {
	/// The pane.
	pub pane:     u64,
	/// The window key whose windows show it.
	pub window:   String,
	/// What to call it: the title its program set, else its program's
	/// name.
	pub label:    String,
	/// The program it runs.
	pub program:  String,
	/// Its working directory ([`PaneInfo::cwd`]).
	pub cwd:      String,
	/// What its program is doing.
	pub state:    AttentionState,
	/// What its program said of that state: its status report's `msg`
	/// (OSC 7501), or the notification it waits with; empty when it said
	/// nothing.
	pub message:  String,
	/// Milliseconds since it entered `state`.
	pub state_ms: u64,
	/// The structured approval it waits on, while it waits on one.
	pub approval: Option<Approval>,
	/// An attached window shows it now ([`Request::Shown`]; never for a
	/// window before [`PULL_LEVEL`], which does not say).
	pub shown:    bool,
}

/// One attached window in a [`Summary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientSummary {
	/// Its connection id ([`ClientInfo::conn`]).
	pub conn:    u64,
	/// What it is: [`ClientKind::Window`] on the daemon's machine,
	/// [`ClientKind::Remote`] on another.
	pub kind:    ClientKind,
	/// The window key it shows.
	pub window:  String,
	/// It is the window focused last ([`Request::Focus`]).
	pub focused: bool,
	/// Who a [`ClientKind::Remote`] one is, as the network service
	/// verified it (its identity chain spelled out); `None` for a window on
	/// the daemon's machine.
	pub label:   Option<String>,
}

/// One client in an [`Inspect`] or a client [`Event`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClientInfo {
	/// Its connection id (a new one each time it connects).
	pub conn:     u64,
	/// The window key it shows or scripts (empty: the first window), as
	/// `--window` takes it; `None` from a daemon that does not say.
	pub window:   Option<String>,
	/// Who it is.
	pub identity: Identity,
	/// What it is.
	pub kind:     ClientKind,
	/// When it said hello, in milliseconds since the Unix epoch.
	pub since:    u64,
}

/// A pane's processes ([`Reply::Process`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProcessInfo {
	/// The pane.
	pub pane:       u64,
	/// The program the pane started (`None` once it exited).
	pub child:      Option<Proc>,
	/// The terminal's foreground process group (on Windows, which has none,
	/// the process in front: the program's newest descendant).
	pub group:      Option<u32>,
	/// That group's leader: the job running in front, or the shell itself
	/// at its prompt.
	pub foreground: Option<Proc>,
}

/// One process in a [`ProcessInfo`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Proc {
	/// Its id.
	pub pid:  u32,
	/// Its name (the executable's).
	pub name: String,
	/// Its arguments, the program first (empty when unreadable).
	pub argv: Vec<String>,
	/// Its working directory, when readable.
	pub cwd:  Option<String>,
}

/// Serializes published structure JSON as JSON rather than as a string.
#[allow(clippy::ref_option, reason = "serde's `serialize_with` passes the field by reference")]
fn raw_json<S: Serializer>(json: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
	json
		.as_deref()
		.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
		.serialize(s)
}

/// The key called `name`: a character (`a`, `/`), or a key by its name,
/// any case (`Enter`, `Escape`, `Tab`, `Backspace`, `Insert`, `Delete`,
/// arrows as `Up` or `ArrowUp`, `Home`, `End`, `PageUp`, `PageDown`,
/// `Space`, `Menu`, `F1`…`F35`).
pub fn key_named(name: &str) -> Option<Key> {
	let key = match name.to_ascii_lowercase().as_str() {
		"enter" | "return" => Key::Enter,
		"escape" | "esc" => Key::Escape,
		"tab" => Key::Tab,
		"backspace" => Key::Backspace,
		"insert" => Key::Insert,
		"delete" | "del" => Key::Delete,
		"left" | "arrowleft" => Key::Left,
		"right" | "arrowright" => Key::Right,
		"up" | "arrowup" => Key::Up,
		"down" | "arrowdown" => Key::Down,
		"home" => Key::Home,
		"end" => Key::End,
		"pageup" => Key::PageUp,
		"pagedown" => Key::PageDown,
		"space" => Key::Char(' '),
		"menu" => Key::Menu,
		f if f.len() > 1
			&& let Some(n) = f.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
			&& (1..=35).contains(&n) =>
		{
			Key::F(n)
		},
		_ => {
			let mut chars = name.chars();
			let ch = chars.next()?;
			if chars.next().is_some() {
				return None;
			}
			Key::Char(ch)
		},
	};
	Some(key)
}

/// A Playwright-style combo (`Ctrl+c`, `Shift+Up`, `Meta+k`, `A`, `+`) as a key
/// and modifiers.
///
/// The key name and modifiers a [`Request::Key`] carries; an uppercase
/// letter is its lowercase key with Shift. `None` when a modifier or the key
/// is unknown.
pub fn parse_combo(combo: &str) -> Option<(String, Mods)> {
	let (head, name) = match combo.rsplit_once('+') {
		// `+` itself as the key (`Ctrl++` or `+`).
		Some((head, "")) => (head.strip_suffix('+').unwrap_or(head), "+"),
		Some((head, name)) => (head, name),
		None => ("", combo),
	};
	let mut mods = parse_mods(head)?;
	let name = match key_named(name)? {
		Key::Char(ch) if ch.is_uppercase() => {
			mods |= Mods::SHIFT;
			ch.to_lowercase().collect()
		},
		_ => name.to_owned(),
	};
	Some((name, mods))
}

/// Modifiers joined by `+` (`Ctrl+Shift`, any case; empty: none), as
/// [`parse_combo`] reads them; `None` when one is unknown.
pub fn parse_mods(names: &str) -> Option<Mods> {
	let mut mods = Mods::EMPTY;
	for part in names.split('+').filter(|p| !p.is_empty()) {
		mods |= match part.to_ascii_lowercase().as_str() {
			"meta" | "cmd" | "command" | "super" => Mods::SUPER,
			"ctrl" | "control" => Mods::CTRL,
			"alt" | "option" | "opt" => Mods::ALT,
			"shift" => Mods::SHIFT,
			"hyper" => Mods::HYPER,
			_ => return None,
		};
	}
	Some(mods)
}

/// What a [`Request::Wait`] waits for, by name: `exit`, `prompt` or
/// `idle=MS`.
pub fn until_named(word: &str) -> Option<Until> {
	match word {
		"exit" => Some(Until::Exit),
		"prompt" => Some(Until::Prompt),
		_ => word
			.strip_prefix("idle=")
			.and_then(|ms| ms.parse().ok())
			.map(Until::Idle),
	}
}

/// A pointer action by name: `press`, `release` or `move`.
pub fn mouse_action_named(name: &str) -> Option<MouseAction> {
	match name {
		"press" => Some(MouseAction::Press),
		"release" => Some(MouseAction::Release),
		"move" => Some(MouseAction::Motion),
		_ => None,
	}
}

/// A mouse button by name, any case: `left`, `middle`, `right`,
/// `wheel-up`, `wheel-down`, `wheel-left`, `wheel-right`.
pub fn mouse_button_named(name: &str) -> Option<MouseButton> {
	Some(match name.to_ascii_lowercase().as_str() {
		"left" => MouseButton::Left,
		"middle" => MouseButton::Middle,
		"right" => MouseButton::Right,
		"wheel-up" => MouseButton::WheelUp,
		"wheel-down" => MouseButton::WheelDown,
		"wheel-left" => MouseButton::WheelLeft,
		"wheel-right" => MouseButton::WheelRight,
		_ => return None,
	})
}

/// How much of a directory a [`Request::ListDir`] wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
	/// Its children, directories first (`browse::children`).
	Children {
		/// Hidden entries too.
		hidden: bool,
	},
	/// The tree below it, breadth-first, as `browse::Walk` bounds it
	/// (gitignore, `MAX_DEPTH`, `MAX_ENTRIES`, no hidden entries).
	Tree,
}

/// How to start a pane's program (not `Eq`: its theme is not).
#[derive(Clone, Debug, PartialEq)]
pub struct Spawn {
	/// The pane id (the window allocates it from its id block).
	pub pane:      u64,
	/// Working directory.
	pub cwd:       String,
	/// The program; empty for the daemon's machine's shell (its Shell
	/// setting, else `$SHELL` as the daemon sees it, run with the login
	/// flag).
	pub program:   String,
	/// Its arguments.
	pub args:      Vec<String>,
	/// Initial columns.
	pub cols:      u16,
	/// Initial rows.
	pub rows:      u16,
	/// The colors it starts with; `None`: the daemon's current colors (a
	/// restored or script-started pane). Boxed: a request is otherwise a
	/// few words.
	pub theme:     Option<Box<Theme>>,
	/// The pane stays after its program exits ([`Request::SetKeepOpen`]).
	pub keep_open: bool,
	/// A shell whose zsh runs powerlevel10k draws its prompt as a native bar
	/// in this look (the window's Native prompt setting); `None`: p10k draws
	/// as usual.
	pub prompt:    Option<PromptStyle>,
	/// A plugin block type to run instead of a program; when set,
	/// `program` and `args` are ignored.
	pub plugin:    Option<PluginLaunch>,
	/// Its tab's resource ceilings: the program runs in the tab's sandbox
	/// ([`crate::limits`]); `None`: unconfined.
	pub limits:    Option<TabLimits>,
}

/// What the daemon tells a window (not `Eq`: [`Reply::Fs`] events carry
/// timings as floats).
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
	/// The answer to [`Request::Hello`]: ids from `ids` on are the window's
	/// to allocate; `layout` is the last structure a window of its key
	/// ([`Request::Hello`]'s `window`) sent; a [`Reply::Snapshot`] follows
	/// for each of `panes` panes (that key's), then their
	/// [`Reply::History`], then their [`Reply::PasswordInput`].
	Welcome {
		/// First id of the window's block.
		ids:      u64,
		/// The saved structure (JSON) of the window's key, if any.
		layout:   Option<String>,
		/// How many snapshots follow.
		panes:    u32,
		/// Who the daemon takes the window for.
		identity: Identity,
		/// The connection's id at the daemon: the `conn` its [`ClientInfo`]
		/// and client [`Event`]s carry.
		conn:     u64,
		/// The commit the daemon's build was made from (`None`: a
		/// development build), so a window of another build can offer to
		/// restart it.
		build:    Option<String>,
		/// [`VERSION`] as the daemon knows it: a window of a higher level
		/// tells the user to restart the daemon.
		version:  u32,
		/// The plugin catalog (JSON); `None` from a daemon before level 14.
		plugins:  Option<String>,
		/// The window key the window attached as ([`Request::Hello`]'s
		/// `fresh` may give another than it asked for); `None` from a daemon
		/// before level 16.
		window:   Option<String>,
		/// The daemon's machine, the most a tab's resource ceilings can be
		/// there; `None` from a daemon before level 35.
		room:     Option<Room>,
	},
	/// Pane `pane`'s screen for a fresh `cols`×`rows` screen
	/// (`stencil_term::Screen::save`).
	Snapshot {
		/// The pane.
		pane:      u64,
		/// Columns of the screen it was taken from.
		cols:      u16,
		/// Rows.
		rows:      u16,
		/// The program's exit status, if it has exited.
		exited:    Option<i32>,
		/// The pane stays after its program exits: windows keep showing it.
		keep_open: bool,
		/// The screen (`stencil_term::Screen::restore` reads it).
		screen:    Bytes,
	},
	/// Pane `pane`'s scrollback (`stencil_term::Screen::save_history`) at
	/// width `cols`.
	History {
		/// The pane.
		pane:       u64,
		/// Width it was laid out at.
		cols:       u16,
		/// The scrollback (`stencil_term::Screen::restore_history` reads it).
		bytes:      Bytes,
		/// The absolute line of its oldest line, where the next
		/// [`Request::HistoryPage`] starts (0 from a daemon before
		/// [`PULL_LEVEL`]).
		top:        u64,
		/// Older lines remain above `top`.
		more:       bool,
		/// The scrollback numbering `top` counts in, for the next
		/// [`Request::HistoryPage`] (0 from a daemon before [`PULL_LEVEL`]).
		generation: u64,
	},
	/// Program output of pane `pane`: raw as the program wrote it for a
	/// window below level 23, without TSP `b` messages (their blobs come as
	/// [`Reply::Blob`] first) for later ones, and from level 24 with a
	/// reference where each kitty graphics upload whose image came as a
	/// [`Reply::Image`] first ended, in place of the upload.
	Output {
		/// The pane.
		pane:   u64,
		/// The output.
		bytes:  Bytes,
		/// The pane's output count after this output: one more than its
		/// previous output's, which [`Request::Sync`] resumes from (0 from a
		/// daemon before [`PULL_LEVEL`]).
		seq:    u64,
		/// Parsed-byte credit to return after this output and the assets
		/// preceding it. Zero on replay and before [`OUTPUT_CREDIT_LEVEL`].
		credit: u64,
	},
	/// A surface image pane `pane`'s screen took in, ahead of the
	/// [`Reply::Output`] it was left out of (level 23), or one a
	/// [`Request::Blobs`] asked for: the window stores it in its mirror
	/// instead of decoding it again.
	Blob {
		/// The pane.
		pane:  u64,
		/// Its sha256, lowercase hex.
		id:    String,
		/// Its MIME type.
		mime:  String,
		/// The image file.
		bytes: Bytes,
	},
	/// A kitty graphics image pane `pane`'s screen decoded from a direct
	/// upload (`stencil_term::RelayedImage`), ahead of the
	/// [`Reply::Output`] that refers to it in place of the upload (level
	/// 24): the window's mirror takes it in there instead of receiving and
	/// decoding the upload.
	Image {
		/// The pane.
		pane:    u64,
		/// The serial the reference names.
		serial:  u64,
		/// The keys of the command that started the upload.
		command: Bytes,
		/// Width in pixels.
		width:   u32,
		/// Height in pixels.
		height:  u32,
		/// Sent as RGB.
		opaque:  bool,
		/// RGBA8 pixels.
		pixels:  Bytes,
	},
	/// A piece of a large checkpoint; an empty [`Self::Snapshot`] seals it.
	CheckpointPart {
		/// Pane whose stream carries this piece.
		pane:  u64,
		/// The next bytes of the checkpoint, in order.
		bytes: Bytes,
	},
	/// Credit to return after applying the preceding pane frames.
	PaneReceipt {
		/// Pane whose stream carries this receipt.
		pane:  u64,
		/// Bytes the daemon reserved for the batch.
		bytes: u64,
	},
	/// Pane `pane`'s program exited.
	Exited {
		/// The pane.
		pane:   u64,
		/// Its exit status.
		status: i32,
	},
	/// Another client changed the structure.
	Layout {
		/// The structure (JSON).
		json:     String,
		/// Its revision ([`Inspect::revision`]): the `base` of the window's
		/// next [`Request::SwapLayout`]. 0 from a daemon before
		/// [`SWAP_LEVEL`].
		revision: u64,
	},
	/// Pane `pane`'s program could not start.
	Failed {
		/// The pane.
		pane:  u64,
		/// Why.
		error: String,
	},
	/// A batch of listing `id` ([`Request::ListDir`]).
	Dir {
		/// The listing.
		id:      u64,
		/// The absolute directory listed.
		root:    String,
		/// Entries, relative to `root`.
		entries: Vec<Entry>,
		/// The last batch.
		done:    bool,
		/// Why the listing failed (with `done`).
		error:   Option<String>,
	},
	/// The chain [`Request::Whoami`] asked for.
	Identity(Identity),
	/// Pane `pane` now stays after its program exits, or no longer does.
	KeepOpen {
		/// The pane.
		pane: u64,
		/// It stays.
		on:   bool,
	},
	/// Whether pane `pane`'s program now waits for a password
	/// (`stencil_term::Terminal::password_input` at the daemon), so windows
	/// protect the keystrokes typed into it.
	PasswordInput {
		/// The pane.
		pane: u64,
		/// It waits for one.
		on:   bool,
	},
	/// What the tmux client running in pane `pane` shows, for the window to
	/// draw over it; `None` once no tmux client runs there (level 32).
	Tmux {
		/// The pane the tmux client runs in.
		pane: u64,
		/// What it shows.
		view: Option<TmuxView>,
	},
	/// What the daemon's prompt engine computed for pane `pane`'s bar
	/// (level 20), for windows to apply to their mirror of its screen.
	PromptValues {
		/// The pane.
		pane:   u64,
		/// The values.
		values: Arc<Values>,
	},
	/// How pane `pane`'s Tern-rendered prompt looks now, after a
	/// [`Request::PromptConfig`] (level 20), for windows to apply to their
	/// mirror of its screen.
	PromptConfig {
		/// The pane.
		pane:   u64,
		/// Its config.
		config: PromptConfig,
	},
	/// The answer to [`Request::Inspect`] `id`.
	Inspect {
		/// The request.
		id:      u64,
		/// What runs.
		inspect: Inspect,
	},
	/// The answer to [`Request::SwapLayout`] `id` ([`SWAP_LEVEL`]).
	LayoutSwapped {
		/// The request.
		id:       u64,
		/// The daemon kept the structure; false: another client's came in
		/// since the revision the edit started from, and nothing changed.
		swapped:  bool,
		/// The revision of the window key's structure now.
		revision: u64,
	},
	/// The answer to [`Request::Process`] `id`.
	Process {
		/// The request.
		id:      u64,
		/// The pane's processes.
		process: ProcessInfo,
	},
	/// The answer to [`Request::Put`] `id`: the chunk is written; with
	/// `done` the file is in place.
	Put {
		/// The request.
		id: u64,
	},
	/// The answer to [`Request::Capture`] `id`.
	Capture {
		/// The request.
		id:   u64,
		/// The screen in the format asked for.
		text: String,
	},
	/// The answer to [`Request::Wait`] `id`: the condition holds.
	Waited {
		/// The request.
		id:     u64,
		/// The program's exit status, when it exited.
		status: Option<i32>,
	},
	/// Request `id` cannot be answered (no such pane, it was killed).
	Error {
		/// The request.
		id:    u64,
		/// Why.
		error: String,
	},
	/// Something a [`Request::Subscribe`] asked to hear about.
	Event(Event),
	/// What the Files tree session `id` ([`Request::Fs`]) reports.
	Fs {
		/// The session.
		id:    u64,
		/// The engine's event.
		event: stencil_files::proto::Event,
	},
	/// What git session `id` ([`Request::Git`]) reports: a
	/// `daemon::git::GitReply` as JSON.
	Git {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// What process session `id` ([`Request::Procs`]) reports: a
	/// `daemon::procs::ProcsReply` as JSON.
	Procs {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// What profile session `id` ([`Request::Profile`]) reports: a
	/// `daemon::profile::ProfileReply` as JSON.
	Profile {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// What omp session `id` ([`Request::Omp`]) reports: a
	/// `daemon::omp::OmpReply` as JSON.
	Omp {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// What notebook session `id` ([`Request::Notebook`]) reports: a
	/// `daemon::notebook::NotebookReply` as JSON.
	Notebook {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// What SQLite session `id` ([`Request::Sqlite`]) reports: a
	/// `daemon::sqlite::SqliteReply` as JSON.
	Sqlite {
		/// The session.
		id:   u64,
		/// The reply (JSON).
		json: String,
	},
	/// A file message from the daemon's file hub.
	File(crate::files::wire::Reply),
	/// A canvas message from the daemon's canvas hub (level 22).
	Canvas(crate::canvas::wire::Reply),
	/// The answer to [`Request::Browser`] `id`.
	Browser {
		/// The request.
		id:   u64,
		/// The answer (JSON, `{"ok": …}` or `{"error": {"kind", "message"}}`).
		json: String,
	},
	/// A browser automation op for this window to run and answer with
	/// [`Request::BrowserAnswer`] carrying `call`.
	BrowserCall {
		/// The daemon's call id.
		call: u64,
		/// The op (JSON), as the script sent it.
		json: String,
	},
	/// What screen sharing session `id` ([`Request::Screen`]) reports.
	Screen {
		/// The session.
		id:    u64,
		/// The host's event.
		event: stencil_screen::proto::Event,
	},
	/// The plugin catalog (JSON): the answer to [`Request::PluginReload`]
	/// `id`, or with id 0 the broadcast after any reload.
	Plugins {
		/// The request (0: the broadcast).
		id:      u64,
		/// The catalog.
		catalog: String,
		/// The one plugin reloaded (empty: all of them).
		plugin:  String,
	},
	/// A lens block's native view after a block event.
	LensView {
		/// The pane.
		pane:  u64,
		/// The block's surface id.
		block: u32,
		/// The view (JSON); `None`: none.
		view:  Option<String>,
	},
	/// Effects a plugin asks of this window (JSON list).
	Effects {
		/// The effects.
		effects: String,
	},
	/// The widgets the daemon's plugins' host halves offer the widget bar,
	/// each with what it shows now (JSON list of
	/// `stencil_plugins::widget::HostWidget`): after the welcome when there
	/// are some, then to every window whenever they change.
	Widgets {
		/// The widgets.
		widgets: String,
	},
	/// An open for this window to run and answer with
	/// [`Request::OpenAnswer`] carrying `call`.
	OpenCall {
		/// The daemon's call id.
		call:    u64,
		/// The request (`open::Request` JSON).
		request: String,
	},
	/// The answer to [`Request::Open`] `id`.
	Open {
		/// The request.
		id:    u64,
		/// The answer (`open::Reply` JSON).
		reply: String,
	},
	/// A control line for this window to run and answer with
	/// [`Request::ControlAnswer`] carrying `call`.
	ControlCall {
		/// The daemon's call id.
		call: u64,
		/// The command line.
		line: String,
	},
	/// The answer to [`Request::Control`] `id`.
	Control {
		/// The request.
		id:    u64,
		/// The reply line (control-protocol JSON).
		reply: String,
	},
	/// Tern restarts ([`Request::Restart`]): quit and start again as
	/// installed, as Restart Tern does.
	Relaunch,
	/// The answer to [`Request::Restart`] `id`.
	Restart {
		/// The request.
		id:      u64,
		/// How many windows told to start again left to do so (before
		/// [`RELAUNCHED_LEVEL`]: were told).
		windows: u32,
		/// How many windows told to start again were still there once
		/// [`RESTART_WAIT`] passed: hung, their processes ended
		/// ([`RELAUNCHED_LEVEL`]).
		failed:  u32,
		/// Why the daemon keeps running its build; `None`: it becomes the
		/// build installed now.
		kept:    Option<String>,
	},
	/// The restart a [`Reply::Relaunch`] announced failed, with why: the
	/// window stays, on the daemon running its build ([`RESTART_FAILED_LEVEL`]).
	RestartFailed {
		/// Why.
		error: String,
	},
	/// The panes of the window's key it may sync ([`PULL_LEVEL`]), right
	/// after the [`Reply::Welcome`] (whose `panes` is then 0).
	Panes {
		/// This daemon's run: a [`Request::Sync`]'s `have` counts only within
		/// one.
		epoch: u64,
		/// The panes.
		panes: Vec<u64>,
	},
	/// What the daemon's panes ask of their user and who looks at them,
	/// for a client that follows it ([`Request::Attention`]).
	Attention(Summary),
	/// The answer to [`Request::Shutdown`] `id`; when the daemon stops,
	/// said before any window is told to quit.
	Shutdown {
		/// The request.
		id:      u64,
		/// What became of it.
		outcome: Stop,
	},
	/// The daemon stops for its user ([`Request::Shutdown`]), or its tray
	/// is no longer wanted: a window quits as its Quit command does, every
	/// window of its process, and starts neither Tern nor a daemon again;
	/// the tray exits.
	Quit,
	/// Show this ([`Request::Show`]), told to one window on the daemon's
	/// machine.
	Show(Show),
	/// The answer to [`Request::Show`] `id`.
	Shown {
		/// The request.
		id:     u64,
		/// A window was told; false: none is attached on the daemon's
		/// machine.
		window: bool,
	},
	/// The answer to [`Request::PushGrant`] `id` ([`PUSH_LEVEL`]).
	PushGrant {
		/// The request.
		id:    u64,
		/// Why the daemon does not keep the grant; `None`: it does.
		error: Option<String>,
	},
	/// The answer to [`Request::SharedHosts`]: the machine's saved hosts in
	/// its order, but those it keeps to itself
	/// ([`crate::settings::Settings::private_hosts`]).
	SharedHosts(Vec<SharedHost>),
	/// The answer to [`Request::PaneSave`] `id`.
	PaneSaved {
		/// The request.
		id:        u64,
		/// The pane's grid.
		cols:      u16,
		/// Its rows.
		rows:      u16,
		/// Its program's exit status, if it exited.
		exited:    Option<i32>,
		/// It stays after its program exits.
		keep_open: bool,
		/// Its screen (`stencil_term::Screen::save`).
		screen:    Bytes,
		/// Its whole scrollback (`stencil_term::Screen::save_history`).
		history:   Bytes,
	},
	/// The answer to [`Request::HostSettings`]: the machine's host
	/// preferences after the patch, if any.
	HostSettings {
		/// The host preferences (JSON, `settings.json`'s shape).
		settings: String,
		/// Why the patch was refused or did not save; empty when it did (or
		/// there was none).
		error:    String,
	},
	/// Pane `pane` is in sync ([`PULL_LEVEL`]): its [`Reply::Snapshot`], or
	/// the output the window missed (`replayed`), came just before on its
	/// stream. Also follows the snapshot of a pane another window started.
	Synced {
		/// The pane.
		pane:       u64,
		/// Its output count now ([`Reply::Output`]'s `seq`).
		seq:        u64,
		/// The absolute line just past the newest scrollback line the
		/// snapshot leaves out, where [`Request::HistoryPage`] starts (0 when
		/// `replayed`).
		lines:      u64,
		/// The output the window missed came again in place of a snapshot.
		replayed:   bool,
		/// The daemon has no such pane.
		gone:       bool,
		/// The scrollback numbering `lines` counts in, which the
		/// [`Request::HistoryPage`]s paging from it give (0 when `replayed`:
		/// the mirror pages on as it did).
		generation: u64,
	},
}

/// The first bytes of a daemon state file a build before the log wrote
/// ([`State::decode`]).
const STATE_MAGIC: &[u8; 4] = b"TDS8";

/// The first bytes of a handoff file ([`Handoff::encode`]).
const HANDOFF_MAGIC: &[u8; 4] = b"TDH1";

/// What a daemon replacing itself in place ([`Request::Upgrade`]) leaves
/// its new image: the file is the magic `TDH1`, then a
/// `tern.daemon.Handoff`. The descriptors stay open across the `exec`.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
	/// The daemon's state, every scrollback whole.
	pub state:      State,
	/// Each pane's program, by [`PaneState::pane`].
	pub panes:      Vec<HandoffPane>,
	/// The listening socket.
	pub listener:   i32,
	/// The socket's lock file, still locked.
	pub lock:       i32,
	/// The lines of scrollback each pane keeps.
	pub scrollback: u64,
	/// The soft open-file limit programs get
	/// (`stencil_os::open_files::inherited`): the one the daemon found
	/// before it raised its own, which the `exec` keeps. `None` when none
	/// was recorded, or from a build before it.
	pub open_files: Option<u64>,
	/// The plugins' `tern.process.run` children, running or ended with no
	/// plugin VM there to hear it.
	pub children:   Vec<HandoffChild>,
}

/// A plugin's `tern.process.run` child as it crosses the `exec` of a
/// [`Handoff`]: running (its pipes, still open, and the time left before
/// its `timeout_ms`) or, with a `status`, ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffChild {
	/// The plugin that started it.
	pub plugin:      String,
	/// Its process, still the daemon's child while it runs.
	pub pid:         u32,
	/// The read end of its standard output's pipe, while it runs.
	pub stdout:      Option<i32>,
	/// The read end of its standard error's pipe, while it runs.
	pub stderr:      Option<i32>,
	/// Milliseconds left before its `timeout_ms` kills it.
	pub timeout_ms:  Option<u64>,
	/// The last bytes it wrote to standard output.
	pub stdout_tail: Bytes,
	/// The last bytes it wrote to standard error.
	pub stderr_tail: Bytes,
	/// Its exit status once it ended (`None`: it runs).
	pub status:      Option<i32>,
	/// Whether its `timeout_ms` killed it.
	pub timed_out:   bool,
}

/// A pane's program as it crosses the `exec` of a [`Handoff`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffPane {
	/// The pane.
	pub pane:   u64,
	/// The pseudoterminal's controlling side.
	pub master: i32,
	/// The program's process, still the daemon's child.
	pub pid:    u32,
	/// The window key whose windows show it.
	pub window: String,
}

impl Handoff {
	/// The handoff file's bytes.
	pub fn encode(&self) -> Vec<u8> {
		let children: usize = self
			.children
			.iter()
			.map(|c| 64 + c.plugin.len() + c.stdout_tail.len() + c.stderr_tail.len())
			.sum();
		let mut out = Vec::with_capacity(self.state.size() + 64 * self.panes.len() + children);
		out.extend_from_slice(HANDOFF_MAGIC);
		pb::Handoff {
			state:      Some(pb::State::from(&self.state)),
			panes:      self
				.panes
				.iter()
				.map(|p| pb::HandoffPane {
					pane:   p.pane,
					master: p.master,
					pid:    p.pid,
					window: p.window.clone(),
				})
				.collect(),
			listener:   self.listener,
			lock:       self.lock,
			scrollback: self.scrollback,
			open_files: self.open_files,
			children:   self
				.children
				.iter()
				.map(|c| pb::HandoffChild {
					plugin:      c.plugin.clone(),
					pid:         c.pid,
					stdout:      c.stdout,
					stderr:      c.stderr,
					timeout_ms:  c.timeout_ms,
					stdout_tail: c.stdout_tail.clone(),
					stderr_tail: c.stderr_tail.clone(),
					status:      c.status,
					timed_out:   c.timed_out,
				})
				.collect(),
		}
		.encode(&mut out)
		.expect("a Vec has room for any message");
		out
	}

	/// Reads a handoff file's bytes.
	///
	/// # Errors
	/// When they are not a handoff file.
	pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
		let Some((HANDOFF_MAGIC, rest)) = bytes.split_first_chunk::<4>() else {
			return Err(DecodeError::Malformed);
		};
		let pb = pb::Handoff::decode(rest).map_err(|_| DecodeError::Malformed)?;
		Ok(Self {
			state:      pb.state.ok_or(DecodeError::Malformed)?.try_into()?,
			panes:      pb
				.panes
				.into_iter()
				.map(|p| HandoffPane {
					pane:   p.pane,
					master: p.master,
					pid:    p.pid,
					window: p.window,
				})
				.collect(),
			listener:   pb.listener,
			lock:       pb.lock,
			scrollback: pb.scrollback,
			open_files: pb.open_files,
			children:   pb
				.children
				.into_iter()
				.map(|c| HandoffChild {
					plugin:      c.plugin,
					pid:         c.pid,
					stdout:      c.stdout,
					stderr:      c.stderr,
					timeout_ms:  c.timeout_ms,
					stdout_tail: c.stdout_tail,
					stderr_tail: c.stderr_tail,
					status:      c.status,
					timed_out:   c.timed_out,
				})
				.collect(),
		})
	}
}

/// Bytes [`State::size`] allows per pane besides its strings, screen and
/// scrollback (numbers, length prefixes, a short identity chain).
const PANE_FRAMING: usize = 256;

/// What the daemon keeps on disk so that a daemon started after it ended
/// can offer its sessions again.
///
/// The next id block, each window key's structure, the theme, the surface
/// settings and every pane with its screen and scrollback as a welcome
/// would send them. The state file (`daemon/state/file.rs`) appends each
/// save to a log; builds before wrote it whole, as the magic `TDS8` and
/// then a `tern.daemon.State` ([`State::decode`]).
#[derive(Clone, Debug, PartialEq)]
pub struct State {
	/// The next window's id block (past every saved id).
	pub next_block: u64,
	/// The structure the last window of each window key sent (JSON), by
	/// key (empty: the first window).
	pub layouts:    BTreeMap<String, String>,
	/// The colors programs had.
	pub theme:      Theme,
	/// What the last window said about surfaces, lenses and completion
	/// ([`Request::Surfaces`]): the restored panes' environment. `None` in
	/// files from before it was kept.
	pub surfaces:   Option<SurfaceEnv>,
	/// Every pane.
	pub panes:      Vec<PaneState>,
}

/// One pane in a [`State`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneState {
	/// The pane.
	pub pane:             u64,
	/// The program it ran (a restart runs it again: as a login shell, or
	/// relaunching the omp session it had).
	pub program:          String,
	/// The program's arguments (an agent pane's login shell `-c` command).
	pub args:             Vec<String>,
	/// The session file the omp it runs reported (`omp_session_file`), which
	/// a restart resumes: its program's, or the command its shell was
	/// running or that ended without its user quitting it (`cut_off`; older
	/// daemons kept a shell's after any end).
	pub omp_session_file: Option<String>,
	/// The omp it ran understands `--restore` (it set `omp_restore`), which
	/// a restart relaunches it with.
	pub omp_restore:      bool,
	/// The `<agent>:<session>` the `tern acp` chat it runs reported
	/// (`tern_acp_session`), which a restart resumes with `tern acp`.
	pub acp_session:      Option<String>,
	/// The command line its shell was running (`OSC 133;C`), which a
	/// restart runs again at the new shell's first prompt when it is
	/// restartable (`state::restartable`).
	pub command:          Option<String>,
	/// `command` ended without its user quitting it (`state::quit`: a
	/// shutdown's SIGTERM, a crash) and its shell sat at its prompt since: a
	/// restart brings it back, with the chat it reported, as though it still
	/// ran.
	pub cut_off:          bool,
	/// Its working directory: the last one its shell reported, else where
	/// it started.
	pub cwd:              String,
	/// Pixel width of its grid (0: never reported).
	pub width:            u16,
	/// Pixel height of its grid (0: never reported).
	pub height:           u16,
	/// Who started it.
	pub identity:         Identity,
	/// Columns.
	pub cols:             u16,
	/// Rows.
	pub rows:             u16,
	/// Its program's exit status, if it had exited.
	pub exited:           Option<i32>,
	/// It stays after its program exits.
	pub keep_open:        bool,
	/// Its native prompt style ([`Spawn::prompt`]), kept when it restarts.
	pub prompt:           Option<PromptStyle>,
	/// Its screen (`stencil_term::Screen::save`).
	pub screen:           Bytes,
	/// Its scrollback at `cols` (`stencil_term::Screen::save_history`; empty:
	/// none).
	pub history:          Bytes,
	/// The plugin block type it runs instead of a program, with its state.
	pub plugin:           Option<PluginLaunch>,
	/// Its tab's resource ceilings it was started with ([`Spawn::limits`]),
	/// kept when it restarts.
	pub limits:           Option<TabLimits>,
}

impl State {
	/// Reads a state file a build before the log wrote whole: `TDS8`, or
	/// the encoding before it (`legacy::state_v7`).
	///
	/// # Errors
	/// When they are not a state file of either format.
	pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
		let _span = tracing::debug_span!("daemon_state_decode", bytes = bytes.len()).entered();
		match bytes.split_first_chunk::<4>() {
			Some((STATE_MAGIC, rest)) => pb::State::decode(rest)
				.map_err(|_| DecodeError::Malformed)?
				.try_into(),
			Some((legacy::STATE_MAGIC_V7, _)) => legacy::state_v7(bytes),
			_ => Err(DecodeError::Malformed),
		}
	}

	/// About how many bytes the state takes encoded whole (for caps and
	/// capacity).
	pub fn size(&self) -> usize {
		let panes: usize = self
			.panes
			.iter()
			.map(|p| {
				let args: usize = p.args.iter().map(String::len).sum();
				let file = p.omp_session_file.as_ref().map_or_default(String::len);
				let acp = p.acp_session.as_ref().map_or_default(String::len);
				let command = p.command.as_ref().map_or_default(String::len);
				PANE_FRAMING
					+ p.program.len()
					+ args
					+ file
					+ acp
					+ command
					+ p.cwd.len()
					+ p.screen.len()
					+ p.history.len()
			})
			.sum();
		let layouts: usize = self.layouts.iter().map(|(k, v)| k.len() + v.len()).sum();
		PANE_FRAMING + layouts + theme_size(&self.theme) + panes
	}
}

/// About how many bytes a [`Theme`] takes on the wire: its palette and six
/// `fixed32` colors with their tags.
const fn theme_size(theme: &Theme) -> usize {
	theme.palette.len() * 3 + 6 * 5 + 4
}

/// A stream of its own for some replies, so that they never wait behind
/// others on a network link ([`Reply::route`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Route {
	/// A pane's snapshot, output, exit, failure and keep-open.
	Pane(u64),
	/// A pane's scrollback ([`Reply::History`]): bulk that may run to
	/// megabytes, so it goes behind the pane's live output rather than in
	/// front of it — for windows of [`LATE_SNAPSHOTS`] on; an older window's
	/// goes as [`Self::Pane`].
	History(u64),
	/// Everything a screen sharing session reports ([`Reply::Screen`]).
	Screen(u64),
}

/// Mouse buttons by their value on the wire ([`request::MouseButton`],
/// `MOUSE_BUTTON_NONE` left out).
const BUTTONS: [(MouseButton, request::MouseButton); 11] = [
	(MouseButton::Left, request::MouseButton::Left),
	(MouseButton::Middle, request::MouseButton::Middle),
	(MouseButton::Right, request::MouseButton::Right),
	(MouseButton::WheelUp, request::MouseButton::WheelUp),
	(MouseButton::WheelDown, request::MouseButton::WheelDown),
	(MouseButton::WheelLeft, request::MouseButton::WheelLeft),
	(MouseButton::WheelRight, request::MouseButton::WheelRight),
	(MouseButton::Button8, request::MouseButton::MouseButton8),
	(MouseButton::Button9, request::MouseButton::MouseButton9),
	(MouseButton::Button10, request::MouseButton::MouseButton10),
	(MouseButton::Button11, request::MouseButton::MouseButton11),
];

/// `button`'s value on the wire (`MOUSE_BUTTON_NONE` for none).
fn button_code(button: Option<MouseButton>) -> i32 {
	button
		.and_then(|button| BUTTONS.iter().find(|&&(b, _)| b == button))
		.map_or(request::MouseButton::None, |&(_, code)| code) as i32
}

/// The button of wire value `code`: `None` for `MOUSE_BUTTON_NONE`,
/// `Unknown` past this build's buttons.
fn button_of(code: i32) -> Result<Option<MouseButton>, DecodeError> {
	let code = request::MouseButton::try_from(code).map_err(|_| DecodeError::Unknown)?;
	Ok(BUTTONS.iter().find(|&&(_, c)| c == code).map(|&(b, _)| b))
}

/// The enum value `v` names: `Unknown` past this build's schema,
/// `Malformed` for `unspecified`, which no sender means.
fn enum_of<E: TryFrom<i32> + PartialEq>(v: i32, unspecified: E) -> Result<E, DecodeError> {
	let value = E::try_from(v).map_err(|_| DecodeError::Unknown)?;
	if value == unspecified {
		return Err(DecodeError::Malformed);
	}
	Ok(value)
}

impl From<&TmuxView> for reply::TmuxView {
	fn from(view: &TmuxView) -> Self {
		Self {
			session:     view.session.clone(),
			windows:     view
				.windows
				.iter()
				.map(|w| reply::TmuxWindow {
					id:     w.id,
					index:  w.index,
					name:   w.name.clone(),
					active: w.active,
					flags:  w.flags.clone(),
				})
				.collect(),
			cols:        u32::from(view.cols),
			rows:        u32::from(view.rows),
			status_rows: u32::from(view.status_rows),
			status_top:  view.status_top,
			overlays:    view
				.overlays
				.iter()
				.map(|o| reply::TmuxOverlay {
					pane:   o.pane,
					col:    u32::from(o.col),
					row:    u32::from(o.row),
					cols:   u32::from(o.cols),
					rows:   u32::from(o.rows),
					active: o.active,
				})
				.collect(),
			mirrors:     view.mirrors.clone(),
		}
	}
}

impl TryFrom<reply::TmuxView> for TmuxView {
	type Error = DecodeError;

	fn try_from(m: reply::TmuxView) -> Result<Self, DecodeError> {
		Ok(Self {
			session:     m.session,
			windows:     m
				.windows
				.into_iter()
				.map(|w| TmuxWindow {
					id:     w.id,
					index:  w.index,
					name:   w.name,
					active: w.active,
					flags:  w.flags,
				})
				.collect(),
			cols:        u16_of(m.cols)?,
			rows:        u16_of(m.rows)?,
			status_rows: u16_of(m.status_rows)?,
			status_top:  m.status_top,
			overlays:    m
				.overlays
				.into_iter()
				.map(|o| {
					Ok(TmuxOverlay {
						pane:   o.pane,
						col:    u16_of(o.col)?,
						row:    u16_of(o.row)?,
						cols:   u16_of(o.cols)?,
						rows:   u16_of(o.rows)?,
						active: o.active,
					})
				})
				.collect::<Result<_, DecodeError>>()?,
			mirrors:     m.mirrors,
		})
	}
}

/// A `u32` the schema carries for a domain `u16`.
fn u16_of(v: u32) -> Result<u16, DecodeError> {
	u16::try_from(v).map_err(|_| DecodeError::Malformed)
}

/// A Files tree payload's error as the frame's: a broken sender stays
/// broken, a newer one's unknown message is ignored.
const fn files_error(error: stencil_files::proto::DecodeError) -> DecodeError {
	match error {
		stencil_files::proto::DecodeError::Malformed => DecodeError::Malformed,
		stencil_files::proto::DecodeError::Unknown => DecodeError::Unknown,
	}
}

/// A screen sharing payload's error as the frame's, as [`files_error`].
const fn screen_error(error: stencil_screen::proto::DecodeError) -> DecodeError {
	match error {
		stencil_screen::proto::DecodeError::Malformed => DecodeError::Malformed,
		stencil_screen::proto::DecodeError::Unknown => DecodeError::Unknown,
	}
}

/// A `u32` the schema carries for [`Mods`] bits.
fn mods_of(v: u32) -> Result<Mods, DecodeError> {
	u8::try_from(v)
		.map(Mods::from_bits)
		.map_err(|_| DecodeError::Malformed)
}

/// `kind` on the wire.
const fn client_kind_code(kind: ClientKind) -> i32 {
	match kind {
		ClientKind::Window => pb::ClientKind::Window as i32,
		ClientKind::Cli => pb::ClientKind::Cli as i32,
		ClientKind::Remote => pb::ClientKind::Remote as i32,
		ClientKind::Tray => pb::ClientKind::Tray as i32,
	}
}

/// The client kind of wire value `v`.
fn client_kind_of(v: i32) -> Result<ClientKind, DecodeError> {
	Ok(match enum_of(v, pb::ClientKind::Unspecified)? {
		pb::ClientKind::Window => ClientKind::Window,
		pb::ClientKind::Cli => ClientKind::Cli,
		pb::ClientKind::Remote | pb::ClientKind::Unspecified => ClientKind::Remote,
		pb::ClientKind::Tray => ClientKind::Tray,
	})
}

impl From<&Show> for pb::Show {
	fn from(show: &Show) -> Self {
		use pb::show::What;
		let what = match show {
			Show::Front => What::Front(pb::show::Front {}),
			Show::Toggle => What::Toggle(pb::show::Toggle {}),
			&Show::Pane(pane) => What::Pane(pb::show::Pane { pane }),
			Show::NewWindow => What::NewWindow(pb::show::NewWindow {}),
			Show::Window(key) => What::Window(pb::show::Window { key: key.clone() }),
			Show::Settings => What::Settings(pb::show::Settings {}),
			Show::Pairing => What::Pairing(pb::show::Pairing {}),
			Show::Quick => What::Quick(pb::show::Quick {}),
		};
		Self { what: Some(what) }
	}
}

impl From<&Stop> for reply::shutdown::Outcome {
	fn from(stop: &Stop) -> Self {
		use reply::shutdown::{Confirm, Refused, Stopping};
		match stop {
			&Stop::Stopping { programs, working } => Self::Stopping(Stopping { programs, working }),
			&Stop::Confirm { programs, working } => Self::Confirm(Confirm { programs, working }),
			Stop::Refused { reason } => Self::Refused(Refused { reason: reason.clone() }),
		}
	}
}

impl From<reply::shutdown::Outcome> for Stop {
	fn from(outcome: reply::shutdown::Outcome) -> Self {
		use reply::shutdown::Outcome;
		match outcome {
			Outcome::Stopping(m) => Self::Stopping { programs: m.programs, working: m.working },
			Outcome::Confirm(m) => Self::Confirm { programs: m.programs, working: m.working },
			Outcome::Refused(m) => Self::Refused { reason: m.reason },
		}
	}
}

/// What message `show` asks to be shown: `Malformed` when it is missing,
/// `Unknown` when a newer build's.
fn show_of(show: Option<pb::Show>) -> Result<Show, DecodeError> {
	use pb::show::What;
	let what = show
		.ok_or(DecodeError::Malformed)?
		.what
		.ok_or(DecodeError::Unknown)?;
	Ok(match what {
		What::Front(_) => Show::Front,
		What::Toggle(_) => Show::Toggle,
		What::Pane(m) => Show::Pane(m.pane),
		What::NewWindow(_) => Show::NewWindow,
		What::Window(m) => Show::Window(m.key),
		What::Settings(_) => Show::Settings,
		What::Pairing(_) => Show::Pairing,
		What::Quick(_) => Show::Quick,
	})
}

/// The identity a message requires; `Malformed` when it is missing.
fn identity_of(identity: Option<pb::Identity>) -> Result<Identity, DecodeError> {
	identity.ok_or(DecodeError::Malformed)?.try_into()
}

/// A native prompt style by name, as the schema carries it.
fn prompt_code(style: PromptStyle) -> String {
	style.name().to_owned()
}

/// The prompt style called `name`; one this build does not know is the
/// default style.
fn prompt_of(name: &str) -> PromptStyle {
	PromptStyle::parse(name).unwrap_or_default()
}

/// `value` as the JSON a schema string carries.
fn json_of(value: &impl Serialize) -> String {
	serde_json::to_string(value).unwrap_or_default()
}

/// The value a schema string's JSON holds; fields it lacks are their
/// defaults, fields this build does not know are skipped.
///
/// # Errors
/// [`DecodeError::Malformed`] for a string that is not such JSON.
fn from_json<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, DecodeError> {
	serde_json::from_str(json).map_err(|_| DecodeError::Malformed)
}

/// A nested message with an encoding of its own, as bytes.
fn nested(encode: impl FnOnce(&mut Vec<u8>)) -> Bytes {
	let mut out = Vec::new();
	encode(&mut out);
	Bytes::from(out)
}

impl From<&Hop> for pb::Hop {
	fn from(hop: &Hop) -> Self {
		Self {
			principal: hop.principal.clone(),
			method:    match hop.method {
				Method::Local => pb::Method::Local,
				Method::SshKey => pb::Method::SshKey,
				Method::Tailscale => pb::Method::Tailscale,
			} as i32,
			from:      hop.from.clone(),
			host:      hop.host.clone(),
			user:      hop.user.clone(),
		}
	}
}

impl TryFrom<pb::Hop> for Hop {
	type Error = DecodeError;

	fn try_from(hop: pb::Hop) -> Result<Self, DecodeError> {
		Ok(Self {
			principal: hop.principal,
			method:    match enum_of(hop.method, pb::Method::Unspecified)? {
				pb::Method::Local => Method::Local,
				pb::Method::SshKey => Method::SshKey,
				pb::Method::Tailscale | pb::Method::Unspecified => Method::Tailscale,
			},
			from:      hop.from,
			host:      hop.host,
			user:      hop.user,
		})
	}
}

impl From<&Identity> for pb::Identity {
	fn from(identity: &Identity) -> Self {
		Self { hops: identity.hops.iter().map(pb::Hop::from).collect() }
	}
}

impl TryFrom<pb::Identity> for Identity {
	type Error = DecodeError;

	/// A chain of 0 or more than [`MAX_HOPS`] hops is malformed.
	fn try_from(identity: pb::Identity) -> Result<Self, DecodeError> {
		if identity.hops.is_empty() || identity.hops.len() > MAX_HOPS {
			return Err(DecodeError::Malformed);
		}
		let hops = identity
			.hops
			.into_iter()
			.map(Hop::try_from)
			.collect::<Result<_, _>>()?;
		Ok(Self { hops })
	}
}

/// `color` as `0xRRGGBB`.
const fn pack(color: Rgb8) -> u32 {
	let [r, g, b] = color.0;
	u32::from_be_bytes([0, r, g, b])
}

/// The color `0xRRGGBB` packs (its top byte ignored).
const fn unpack(packed: u32) -> Rgb8 {
	let [_, r, g, b] = packed.to_be_bytes();
	Rgb8([r, g, b])
}

impl From<&Theme> for pb::Theme {
	fn from(theme: &Theme) -> Self {
		Self {
			palette:              theme.palette.iter().flat_map(|c| c.0).collect(),
			foreground:           pack(theme.foreground),
			background:           pack(theme.background),
			cursor:               theme.cursor.map(pack),
			cursor_text:          theme.cursor_text.map(pack),
			selection_foreground: theme.selection_foreground.map(pack),
			selection_background: theme.selection_background.map(pack),
		}
	}
}

impl TryFrom<pb::Theme> for Theme {
	type Error = DecodeError;

	/// The carried colors over the default theme's other settings; a
	/// palette that is not 768 bytes is malformed.
	fn try_from(pb: pb::Theme) -> Result<Self, DecodeError> {
		let mut theme = Self::default();
		let (entries, rest) = pb.palette.as_chunks::<3>();
		if entries.len() != theme.palette.len() || !rest.is_empty() {
			return Err(DecodeError::Malformed);
		}
		for (slot, &rgb) in theme.palette.iter_mut().zip(entries) {
			*slot = Rgb8(rgb);
		}
		theme.foreground = unpack(pb.foreground);
		theme.background = unpack(pb.background);
		theme.cursor = pb.cursor.map(unpack);
		theme.cursor_text = pb.cursor_text.map(unpack);
		theme.selection_foreground = pb.selection_foreground.map(unpack);
		theme.selection_background = pb.selection_background.map(unpack);
		Ok(theme)
	}
}

impl From<SurfaceEnv> for pb::SurfaceEnv {
	fn from(env: SurfaceEnv) -> Self {
		let SurfaceEnv {
			enabled,
			dark,
			reduce_motion,
			hour12,
			lenses,
			complete,
			fold_lines,
			no_tray,
		} = env;
		Self {
			enabled,
			dark,
			reduce_motion,
			lenses,
			complete,
			hour12,
			// Older daemons read only this.
			whole_output: fold_lines.is_none(),
			fold_lines: fold_lines.map_or_default(NonZeroU32::get),
			no_tray,
		}
	}
}

impl From<pb::SurfaceEnv> for SurfaceEnv {
	fn from(pb: pb::SurfaceEnv) -> Self {
		let pb::SurfaceEnv {
			enabled,
			dark,
			reduce_motion,
			lenses,
			complete,
			hour12,
			whole_output,
			fold_lines,
			no_tray,
		} = pb;
		let fold_lines = if whole_output {
			None
		} else {
			// An older window sends no length: the default one.
			NonZeroU32::new(fold_lines).or(NonZeroU32::new(profile::FOLD_OUTPUT_LINES))
		};
		Self { enabled, dark, reduce_motion, hour12, lenses, complete, fold_lines, no_tray }
	}
}

impl From<&PluginLaunch> for pb::PluginLaunch {
	fn from(launch: &PluginLaunch) -> Self {
		Self { kind: launch.kind.clone(), args: launch.args.clone(), state: launch.state.clone() }
	}
}

impl From<pb::PluginLaunch> for PluginLaunch {
	fn from(pb: pb::PluginLaunch) -> Self {
		let pb::PluginLaunch { kind, args, state } = pb;
		Self { kind, args, state }
	}
}

impl From<&TabLimits> for pb::TabLimits {
	fn from(limits: &TabLimits) -> Self {
		let Limits { cpus, memory_mib } = limits.limits;
		Self {
			tab:        limits.tab,
			cpus:       cpus.map_or_default(|n| u32::from(n.get())),
			memory_mib: memory_mib.map_or_default(NonZeroU32::get),
		}
	}
}

/// Ceilings `pb` asks for; `None` when it asks for none.
///
/// # Errors
/// [`DecodeError::Malformed`] when its CPU count is past `u16`.
fn limits_of(pb: Option<pb::TabLimits>) -> Result<Option<TabLimits>, DecodeError> {
	let Some(pb) = pb else {
		return Ok(None);
	};
	let limits = Limits {
		cpus:       NonZeroU16::new(u16_of(pb.cpus)?),
		memory_mib: NonZeroU32::new(pb.memory_mib),
	};
	Ok((!limits.is_none()).then_some(TabLimits { tab: pb.tab, limits }))
}

impl From<&Spawn> for pb::Spawn {
	fn from(spawn: &Spawn) -> Self {
		Self {
			pane:      spawn.pane,
			cwd:       spawn.cwd.clone(),
			program:   spawn.program.clone(),
			args:      spawn.args.clone(),
			cols:      u32::from(spawn.cols),
			rows:      u32::from(spawn.rows),
			theme:     spawn.theme.as_deref().map(pb::Theme::from),
			keep_open: spawn.keep_open,
			prompt:    spawn.prompt.map(prompt_code),
			plugin:    spawn.plugin.as_ref().map(pb::PluginLaunch::from),
			limits:    spawn.limits.as_ref().map(pb::TabLimits::from),
		}
	}
}

impl TryFrom<pb::Spawn> for Spawn {
	type Error = DecodeError;

	fn try_from(pb: pb::Spawn) -> Result<Self, DecodeError> {
		Ok(Self {
			pane:      pb.pane,
			cwd:       pb.cwd,
			program:   pb.program,
			args:      pb.args,
			cols:      u16_of(pb.cols)?,
			rows:      u16_of(pb.rows)?,
			theme:     pb
				.theme
				.map(|theme| Theme::try_from(theme).map(Box::new))
				.transpose()?,
			keep_open: pb.keep_open,
			prompt:    pb.prompt.as_deref().map(prompt_of),
			plugin:    pb.plugin.map(PluginLaunch::from),
			limits:    limits_of(pb.limits)?,
		})
	}
}

impl From<&ClientInfo> for pb::ClientInfo {
	fn from(client: &ClientInfo) -> Self {
		Self {
			conn:     client.conn,
			identity: Some(pb::Identity::from(&client.identity)),
			kind:     client_kind_code(client.kind),
			since:    client.since,
			window:   client.window.clone(),
		}
	}
}

impl TryFrom<pb::ClientInfo> for ClientInfo {
	type Error = DecodeError;

	fn try_from(pb: pb::ClientInfo) -> Result<Self, DecodeError> {
		Ok(Self {
			conn:     pb.conn,
			identity: identity_of(pb.identity)?,
			kind:     client_kind_of(pb.kind)?,
			since:    pb.since,
			window:   pb.window,
		})
	}
}

/// `state` on the wire.
const fn attention_code(state: AttentionState) -> i32 {
	(match state {
		AttentionState::Idle => pb::AttentionState::Idle,
		AttentionState::Working => pb::AttentionState::Working,
		AttentionState::Waiting => pb::AttentionState::Waiting,
		AttentionState::Finished => pb::AttentionState::Finished,
		AttentionState::Failed => pb::AttentionState::Failed,
	}) as i32
}

/// The attention state of wire value `v`.
fn attention_of(v: i32) -> Result<AttentionState, DecodeError> {
	Ok(match enum_of(v, pb::AttentionState::Unspecified)? {
		pb::AttentionState::Unspecified | pb::AttentionState::Idle => AttentionState::Idle,
		pb::AttentionState::Working => AttentionState::Working,
		pb::AttentionState::Waiting => AttentionState::Waiting,
		pb::AttentionState::Finished => AttentionState::Finished,
		pb::AttentionState::Failed => AttentionState::Failed,
	})
}

impl From<&Approval> for pb::Approval {
	fn from(approval: &Approval) -> Self {
		Self {
			surface: approval.surface.clone(),
			node:    approval.node.clone(),
			scopes:  approval.scopes,
		}
	}
}

impl From<pb::Approval> for Approval {
	fn from(pb: pb::Approval) -> Self {
		Self { surface: pb.surface, node: pb.node, scopes: pb.scopes }
	}
}

impl From<&PaneSummary> for pb::PaneSummary {
	fn from(pane: &PaneSummary) -> Self {
		Self {
			pane:     pane.pane,
			window:   pane.window.clone(),
			label:    pane.label.clone(),
			program:  pane.program.clone(),
			cwd:      pane.cwd.clone(),
			state:    attention_code(pane.state),
			message:  pane.message.clone(),
			state_ms: pane.state_ms,
			approval: pane.approval.as_ref().map(pb::Approval::from),
			shown:    pane.shown,
		}
	}
}

impl TryFrom<pb::PaneSummary> for PaneSummary {
	type Error = DecodeError;

	fn try_from(pb: pb::PaneSummary) -> Result<Self, DecodeError> {
		Ok(Self {
			pane:     pb.pane,
			window:   pb.window,
			label:    pb.label,
			program:  pb.program,
			cwd:      pb.cwd,
			state:    attention_of(pb.state)?,
			message:  pb.message,
			state_ms: pb.state_ms,
			approval: pb.approval.map(Approval::from),
			shown:    pb.shown,
		})
	}
}

impl From<&ClientSummary> for pb::ClientSummary {
	fn from(client: &ClientSummary) -> Self {
		Self {
			conn:    client.conn,
			kind:    client_kind_code(client.kind),
			window:  client.window.clone(),
			focused: client.focused,
			label:   client.label.clone(),
		}
	}
}

impl TryFrom<pb::ClientSummary> for ClientSummary {
	type Error = DecodeError;

	fn try_from(pb: pb::ClientSummary) -> Result<Self, DecodeError> {
		Ok(Self {
			conn:    pb.conn,
			kind:    client_kind_of(pb.kind)?,
			window:  pb.window,
			focused: pb.focused,
			label:   pb.label,
		})
	}
}

impl From<&Summary> for reply::Attention {
	fn from(summary: &Summary) -> Self {
		Self {
			panes:    summary.panes.iter().map(pb::PaneSummary::from).collect(),
			running:  summary.running,
			working:  summary.working,
			waiting:  summary.waiting,
			attached: summary.attached.clone(),
			kept:     summary.kept.clone(),
			clients:  summary
				.clients
				.iter()
				.map(pb::ClientSummary::from)
				.collect(),
			outdated: summary.outdated,
		}
	}
}

impl TryFrom<reply::Attention> for Summary {
	type Error = DecodeError;

	fn try_from(pb: reply::Attention) -> Result<Self, DecodeError> {
		Ok(Self {
			panes:    pb
				.panes
				.into_iter()
				.map(PaneSummary::try_from)
				.collect::<Result<_, _>>()?,
			running:  pb.running,
			working:  pb.working,
			waiting:  pb.waiting,
			attached: pb.attached,
			kept:     pb.kept,
			clients:  pb
				.clients
				.into_iter()
				.map(ClientSummary::try_from)
				.collect::<Result<_, _>>()?,
			outdated: pb.outdated,
		})
	}
}

impl From<&PushGrant> for pb::PushGrant {
	fn from(grant: &PushGrant) -> Self {
		Self {
			gateway:  grant.gateway.clone(),
			grant:    grant.grant.clone(),
			secret:   grant.secret.clone(),
			key:      Bytes::copy_from_slice(&grant.key),
			device:   grant.device.clone(),
			needs:    grant.needs,
			turns:    grant.turns,
			activity: grant.activity,
		}
	}
}

impl TryFrom<pb::PushGrant> for PushGrant {
	type Error = DecodeError;

	fn try_from(pb: pb::PushGrant) -> Result<Self, DecodeError> {
		Ok(Self {
			gateway:  pb.gateway,
			grant:    pb.grant,
			secret:   pb.secret,
			key:      <[u8; 32]>::try_from(&pb.key[..]).map_err(|_| DecodeError::Malformed)?,
			device:   pb.device,
			needs:    pb.needs,
			turns:    pb.turns,
			activity: pb.activity,
		})
	}
}

impl From<&PaneInfo> for pb::PaneInfo {
	fn from(pane: &PaneInfo) -> Self {
		Self {
			pane:             pane.pane,
			program:          pane.program.clone(),
			args:             pane.args.clone(),
			cwd:              pane.cwd.clone(),
			cols:             u32::from(pane.cols),
			rows:             u32::from(pane.rows),
			width:            u32::from(pane.width),
			height:           u32::from(pane.height),
			exited:           pane.exited,
			identity:         Some(pb::Identity::from(&pane.identity)),
			keep_open:        pane.keep_open,
			title:            pane.title.clone(),
			followed:         pane.followed,
			omp_session_file: pane.omp_session_file.clone(),
			quiet_ms:         pane.quiet_ms,
			working:          pane.working,
		}
	}
}

impl TryFrom<pb::PaneInfo> for PaneInfo {
	type Error = DecodeError;

	fn try_from(pb: pb::PaneInfo) -> Result<Self, DecodeError> {
		Ok(Self {
			pane:             pb.pane,
			program:          pb.program,
			args:             pb.args,
			cwd:              pb.cwd,
			cols:             u16_of(pb.cols)?,
			rows:             u16_of(pb.rows)?,
			width:            u16_of(pb.width)?,
			height:           u16_of(pb.height)?,
			exited:           pb.exited,
			identity:         identity_of(pb.identity)?,
			keep_open:        pb.keep_open,
			title:            pb.title,
			followed:         pb.followed,
			omp_session_file: pb.omp_session_file,
			quiet_ms:         pb.quiet_ms,
			working:          pb.working,
		})
	}
}

impl From<&Proc> for pb::Proc {
	fn from(proc: &Proc) -> Self {
		Self {
			pid:  proc.pid,
			name: proc.name.clone(),
			argv: proc.argv.clone(),
			cwd:  proc.cwd.clone(),
		}
	}
}

impl From<pb::Proc> for Proc {
	fn from(pb: pb::Proc) -> Self {
		Self { pid: pb.pid, name: pb.name, argv: pb.argv, cwd: pb.cwd }
	}
}

impl From<(u64, &ProcessInfo)> for reply::Process {
	fn from((id, process): (u64, &ProcessInfo)) -> Self {
		Self {
			id,
			pane: process.pane,
			child: process.child.as_ref().map(pb::Proc::from),
			group: process.group,
			foreground: process.foreground.as_ref().map(pb::Proc::from),
		}
	}
}

impl From<reply::Process> for (u64, ProcessInfo) {
	fn from(pb: reply::Process) -> Self {
		(pb.id, ProcessInfo {
			pane:       pb.pane,
			child:      pb.child.map(Proc::from),
			group:      pb.group,
			foreground: pb.foreground.map(Proc::from),
		})
	}
}

impl From<(u64, &Inspect)> for reply::Inspect {
	fn from((id, inspect): (u64, &Inspect)) -> Self {
		Self {
			id,
			layout: inspect.layout.clone(),
			panes: inspect.panes.iter().map(pb::PaneInfo::from).collect(),
			clients: inspect.clients.iter().map(pb::ClientInfo::from).collect(),
			revision: inspect.revision,
		}
	}
}

impl TryFrom<reply::Inspect> for (u64, Inspect) {
	type Error = DecodeError;

	fn try_from(pb: reply::Inspect) -> Result<Self, DecodeError> {
		Ok((pb.id, Inspect {
			layout:   pb.layout,
			panes:    pb
				.panes
				.into_iter()
				.map(PaneInfo::try_from)
				.collect::<Result<_, _>>()?,
			clients:  pb
				.clients
				.into_iter()
				.map(ClientInfo::try_from)
				.collect::<Result<_, _>>()?,
			revision: pb.revision,
		}))
	}
}

impl From<&Entry> for reply::Entry {
	fn from(entry: &Entry) -> Self {
		Self { rel: entry.rel.clone(), dir: entry.dir }
	}
}

impl From<reply::Entry> for Entry {
	fn from(pb: reply::Entry) -> Self {
		Self { rel: pb.rel, dir: pb.dir }
	}
}

impl From<&Event> for pb::Event {
	fn from(event: &Event) -> Self {
		use event::Kind;
		let kind = match event {
			Event::ClientConnected(client) => Kind::ClientConnected(event::ClientConnected {
				client: Some(pb::ClientInfo::from(client)),
			}),
			Event::ClientLeft(client) => {
				Kind::ClientLeft(event::ClientLeft { client: Some(pb::ClientInfo::from(client)) })
			},
			&Event::PaneSpawned { pane, by } => Kind::PaneSpawned(event::PaneSpawned { pane, by }),
			&Event::PaneResized { pane, cols, rows } => Kind::PaneResized(event::PaneResized {
				pane,
				cols: u32::from(cols),
				rows: u32::from(rows),
			}),
			&Event::PaneClosed { pane, by } => Kind::PaneClosed(event::PaneClosed { pane, by }),
			&Event::PaneExited { pane, status } => {
				Kind::PaneExited(event::PaneExited { pane, status })
			},
			&Event::LayoutChanged { by } => Kind::LayoutChanged(event::LayoutChanged { by }),
			Event::TitleChanged { pane, title } => {
				Kind::TitleChanged(event::TitleChanged { pane: *pane, title: title.clone() })
			},
			Event::CwdChanged { pane, cwd, followed } => Kind::CwdChanged(event::CwdChanged {
				pane:     *pane,
				cwd:      cwd.clone(),
				followed: *followed,
			}),
			&Event::Bell { pane } => Kind::Bell(event::Bell { pane }),
		};
		Self { kind: Some(kind) }
	}
}

impl TryFrom<pb::Event> for Event {
	type Error = DecodeError;

	fn try_from(pb: pb::Event) -> Result<Self, DecodeError> {
		use event::Kind;
		let client =
			|client: Option<pb::ClientInfo>| client.ok_or(DecodeError::Malformed)?.try_into();
		Ok(match pb.kind.ok_or(DecodeError::Unknown)? {
			Kind::ClientConnected(e) => Self::ClientConnected(client(e.client)?),
			Kind::ClientLeft(e) => Self::ClientLeft(client(e.client)?),
			Kind::PaneSpawned(e) => Self::PaneSpawned { pane: e.pane, by: e.by },
			Kind::PaneResized(e) => {
				Self::PaneResized { pane: e.pane, cols: u16_of(e.cols)?, rows: u16_of(e.rows)? }
			},
			Kind::PaneClosed(e) => Self::PaneClosed { pane: e.pane, by: e.by },
			Kind::PaneExited(e) => Self::PaneExited { pane: e.pane, status: e.status },
			Kind::LayoutChanged(e) => Self::LayoutChanged { by: e.by },
			Kind::TitleChanged(e) => Self::TitleChanged { pane: e.pane, title: e.title },
			Kind::CwdChanged(e) => {
				Self::CwdChanged { pane: e.pane, cwd: e.cwd, followed: e.followed }
			},
			Kind::Bell(e) => Self::Bell { pane: e.pane },
		})
	}
}

impl From<&Request> for pb::Request {
	fn from(request: &Request) -> Self {
		use request::Kind;
		let kind = match request {
			Request::Hello { version, identity, kind, window, fresh } => Kind::Hello(request::Hello {
				version:  *version,
				identity: identity.as_ref().map(pb::Identity::from),
				kind:     client_kind_code(*kind),
				window:   window.clone(),
				fresh:    *fresh,
			}),
			Request::Spawn(spawn) => Kind::Spawn(pb::Spawn::from(spawn)),
			Request::Input { pane, bytes } => {
				Kind::Input(request::Input { pane: *pane, bytes: bytes.clone() })
			},
			&Request::Resize { pane, cols, rows, width, height } => Kind::Resize(request::Resize {
				pane,
				cols: u32::from(cols),
				rows: u32::from(rows),
				width: u32::from(width),
				height: u32::from(height),
			}),
			&Request::Kill { pane } => Kind::Kill(request::Kill { pane }),
			&Request::Clear { pane } => Kind::Clear(request::Clear { pane }),
			&Request::TmuxWindow { pane, window } => {
				Kind::TmuxWindow(request::TmuxWindow { pane, window })
			},
			&Request::TmuxPane { pane } => Kind::TmuxPane(request::TmuxPane { pane }),
			Request::Layout(json) => Kind::Layout(request::Layout { json: json.clone() }),
			Request::SwapLayout { id, base, json } => {
				Kind::SwapLayout(request::SwapLayout { id: *id, base: *base, json: json.clone() })
			},
			Request::Theme(theme) => Kind::Theme(pb::Theme::from(&**theme)),
			Request::Focus => Kind::Focus(request::Focus {}),
			Request::CloseWindow => Kind::CloseWindow(request::CloseWindow {}),
			Request::ListDir { id, path, depth, dirs_only } => {
				let (depth, hidden) = match *depth {
					Depth::Tree => (request::Depth::Tree, false),
					Depth::Children { hidden } => (request::Depth::Children, hidden),
				};
				Kind::ListDir(request::ListDir {
					id: *id,
					path: path.clone(),
					depth: depth as i32,
					hidden,
					dirs_only: *dirs_only,
				})
			},
			&Request::CancelList { id } => Kind::CancelList(request::CancelList { id }),
			&Request::Whoami { pane } => Kind::Whoami(request::Whoami { pane }),
			&Request::Surfaces {
				enabled,
				dark,
				reduce_motion,
				lenses,
				complete,
				hour12,
				fold_lines,
				no_tray,
			} => Kind::Surfaces(
				SurfaceEnv {
					enabled,
					dark,
					reduce_motion,
					hour12,
					lenses,
					complete,
					fold_lines,
					no_tray,
				}
				.into(),
			),
			&Request::SetKeepOpen { pane, on } => Kind::SetKeepOpen(request::SetKeepOpen { pane, on }),
			&Request::Inspect { id } => Kind::Inspect(request::Inspect { id }),
			&Request::Process { id, pane } => Kind::Process(request::Process { id, pane }),
			Request::Put { id, path, offset, bytes, done, mode } => Kind::Put(request::Put {
				id:     *id,
				path:   path.clone(),
				offset: *offset,
				bytes:  bytes.clone(),
				done:   *done,
				mode:   *mode,
			}),
			&Request::Capture { id, pane, format, scrollback, surfaces } => {
				Kind::Capture(request::Capture {
					id,
					pane,
					format: match format {
						CaptureFormat::Text => request::CaptureFormat::Text,
						CaptureFormat::Html => request::CaptureFormat::Html,
						CaptureFormat::Ansi => request::CaptureFormat::Ansi,
					} as i32,
					scrollback,
					surfaces,
				})
			},
			Request::Key { pane, key, mods } => {
				Kind::Key(request::Key { pane: *pane, key: key.clone(), mods: u32::from(mods.bits()) })
			},
			&Request::Mouse { pane, action, button, col, row, mods } => Kind::Mouse(request::Mouse {
				pane,
				action: match action {
					MouseAction::Press => request::MouseAction::Press,
					MouseAction::Release => request::MouseAction::Release,
					MouseAction::Motion => request::MouseAction::Motion,
				} as i32,
				button: button_code(button),
				col: u32::from(col),
				row: u32::from(row),
				mods: u32::from(mods.bits()),
			}),
			Request::Paste { pane, text, flavors } => Kind::Paste(request::Paste {
				pane:    *pane,
				text:    text.clone(),
				flavors: flavors
					.iter()
					.map(|(mime, data)| request::Flavor { mime: mime.clone(), data: data.clone() })
					.collect(),
			}),
			Request::Subscribe { events } => Kind::Subscribe(request::Subscribe { events: events.0 }),
			&Request::Wait { id, pane, until } => {
				let (until, idle_ms) = match until {
					Until::Exit => (request::Until::Exit, 0),
					Until::Prompt => (request::Until::Prompt, 0),
					Until::Idle(ms) => (request::Until::Idle, ms),
				};
				Kind::Wait(request::Wait { id, pane, until: until as i32, idle_ms })
			},
			Request::Fs { id, request } => {
				Kind::Fs(request::Fs { id: *id, request: nested(|out| request.encode(out)) })
			},
			Request::Git { id, json } => {
				Kind::Git(request::Git { id: *id, request: json.clone() })
			},
			Request::Procs { id, json } => {
				Kind::Procs(request::Procs { id: *id, request: json.clone() })
			},
			Request::Profile { id, json } => {
				Kind::Profile(request::Profile { id: *id, request: json.clone() })
			},
			Request::Omp { id, json } => {
				Kind::Omp(request::Omp { id: *id, request: json.clone() })
			},
			Request::Notebook { id, json } => {
				Kind::Notebook(request::Notebook { id: *id, request: json.clone() })
			},
			Request::Sqlite { id, json } => {
				Kind::Sqlite(request::Sqlite { id: *id, request: json.clone() })
			},
			Request::PromptConfig(config) => {
				Kind::PromptConfig(request::PromptConfig { json: json_of(config) })
			},
			Request::PromptPreview(preview) => {
				Kind::PromptPreview(request::PromptPreview { json: preview.as_ref().map(json_of) })
			},
			Request::File(request) => Kind::File(crate::pb::files::Request::from(request)),
			Request::Canvas(request) => Kind::Canvas(crate::pb::canvas::Request::from(request)),
			Request::Browser { id, json } => {
				Kind::Browser(request::Browser { id: *id, json: json.clone() })
			},
			Request::BrowserAnswer { call, json } => {
				Kind::BrowserAnswer(request::BrowserAnswer { call: *call, json: json.clone() })
			},
			Request::Browsers => Kind::Browsers(request::Browsers {}),
			Request::Stop => Kind::Stop(request::Stop {}),
			Request::Screen { id, request } => Kind::Screen(request::Screen {
				id:      *id,
				request: nested(|out| request.encode(out)),
			}),
			&Request::Scrollback { lines } => Kind::Scrollback(request::Scrollback { lines }),
			Request::Lenses { off } => Kind::Lenses(request::Lenses { off: off.clone() }),
			&Request::NativePrompt(on) => Kind::NativePrompt(request::NativePrompt { on }),
			Request::HostSettings { patch } => {
				Kind::HostSettings(request::HostSettings { patch: patch.clone() })
			},
			Request::Upgrade { id, exe } => {
				Kind::Upgrade(request::Upgrade { id: *id, exe: exe.clone() })
			},
			Request::PluginReload { id, plugin } => {
				Kind::PluginReload(request::PluginReload { id: *id, plugin: plugin.clone() })
			},
			Request::BlockEvent { pane, block, event } => Kind::BlockEvent(request::BlockEvent {
				pane:  *pane,
				block: *block,
				event: event.clone(),
			}),
			Request::Open { id, request } => {
				Kind::Open(request::Open { id: *id, request: request.clone() })
			},
			Request::OpenAnswer { call, reply } => {
				Kind::OpenAnswer(request::OpenAnswer { call: *call, reply: reply.clone() })
			},
			Request::Opens => Kind::Opens(request::Opens {}),
			Request::Control { id, line } => {
				Kind::Control(request::Control { id: *id, line: line.clone() })
			},
			Request::ControlAnswer { call, reply } => {
				Kind::ControlAnswer(request::ControlAnswer { call: *call, reply: reply.clone() })
			},
			Request::Controls => Kind::Controls(request::Controls {}),
			Request::Restart { id } => Kind::Restart(request::Restart { id: *id }),
			Request::Relaunches => Kind::Relaunches(request::Relaunches {}),
			Request::Blobs { pane, ids } => {
				Kind::Blobs(request::Blobs { pane: *pane, ids: ids.clone() })
			},
			&Request::Sync { pane, epoch, have } => Kind::Sync(request::Sync { pane, epoch, have }),
			&Request::HistoryPage { pane, before, max, generation } => {
				Kind::HistoryPage(request::HistoryPage { pane, before, max, generation })
			},
			Request::Shown { panes } => Kind::Shown(request::Shown { panes: panes.clone() }),
			&Request::Attention { on } => Kind::Attention(request::Attention { on }),
			&Request::Shutdown { id, confirmed } => {
				Kind::Shutdown(request::Shutdown { id, confirmed })
			},
			Request::Show { id, what } => {
				Kind::Show(request::Show { id: *id, what: Some(pb::Show::from(what)) })
			},
			Request::PushGrant { id, grant } => Kind::PushGrant(request::PushGrant {
				id:    *id,
				grant: Some(pb::PushGrant::from(grant)),
			}),
			Request::PushRevoke { grant } => {
				Kind::PushRevoke(request::PushRevoke { grant: grant.clone() })
			},
			&Request::Presence { active } => Kind::Presence(request::Presence { active }),
			Request::SharedHosts => Kind::SharedHosts(request::SharedHosts {}),
			Request::WidgetAction { plugin, widget, row, act } => {
				Kind::WidgetAction(request::WidgetAction {
					plugin: plugin.clone(),
					widget: widget.clone(),
					row:    row.clone(),
					act:    act.clone(),
				})
			},
			&Request::PaneSave { id, pane } => Kind::PaneSave(request::PaneSave { id, pane }),
			&Request::PaneCredit { pane, bytes } => {
				Kind::PaneCredit(request::PaneCredit { pane, bytes })
			},
		};
		Self { kind: Some(kind) }
	}
}

impl TryFrom<pb::Request> for Request {
	type Error = DecodeError;

	fn try_from(pb: pb::Request) -> Result<Self, DecodeError> {
		use request::Kind;
		Ok(match pb.kind.ok_or(DecodeError::Unknown)? {
			Kind::Hello(m) => Self::Hello {
				version:  m.version,
				identity: m.identity.map(Identity::try_from).transpose()?,
				kind:     client_kind_of(m.kind)?,
				window:   m.window,
				fresh:    m.fresh,
			},
			Kind::Spawn(m) => Self::Spawn(m.try_into()?),
			Kind::Input(m) => Self::Input { pane: m.pane, bytes: m.bytes },
			Kind::Resize(m) => Self::Resize {
				pane:   m.pane,
				cols:   u16_of(m.cols)?,
				rows:   u16_of(m.rows)?,
				width:  u16_of(m.width)?,
				height: u16_of(m.height)?,
			},
			Kind::Kill(m) => Self::Kill { pane: m.pane },
			Kind::Clear(m) => Self::Clear { pane: m.pane },
			Kind::TmuxWindow(m) => Self::TmuxWindow { pane: m.pane, window: m.window },
			Kind::TmuxPane(m) => Self::TmuxPane { pane: m.pane },
			Kind::Layout(m) => Self::Layout(m.json),
			Kind::SwapLayout(m) => Self::SwapLayout { id: m.id, base: m.base, json: m.json },
			Kind::Theme(m) => Self::Theme(Box::new(m.try_into()?)),
			Kind::Focus(_) => Self::Focus,
			Kind::CloseWindow(_) => Self::CloseWindow,
			Kind::ListDir(m) => Self::ListDir {
				id:        m.id,
				path:      m.path,
				depth:     match enum_of(m.depth, request::Depth::Unspecified)? {
					request::Depth::Tree => Depth::Tree,
					request::Depth::Children | request::Depth::Unspecified => {
						Depth::Children { hidden: m.hidden }
					},
				},
				dirs_only: m.dirs_only,
			},
			Kind::CancelList(m) => Self::CancelList { id: m.id },
			Kind::Whoami(m) => Self::Whoami { pane: m.pane },
			Kind::Surfaces(m) => {
				let SurfaceEnv {
					enabled,
					dark,
					reduce_motion,
					hour12,
					lenses,
					complete,
					fold_lines,
					no_tray,
				} = m.into();
				Self::Surfaces {
					enabled,
					dark,
					reduce_motion,
					lenses,
					complete,
					hour12,
					fold_lines,
					no_tray,
				}
			},
			Kind::SetKeepOpen(m) => Self::SetKeepOpen { pane: m.pane, on: m.on },
			Kind::Inspect(m) => Self::Inspect { id: m.id },
			Kind::Process(m) => Self::Process { id: m.id, pane: m.pane },
			Kind::Put(m) => Self::Put {
				id:     m.id,
				path:   m.path,
				offset: m.offset,
				bytes:  m.bytes,
				done:   m.done,
				mode:   m.mode,
			},
			Kind::Capture(m) => Self::Capture {
				id:         m.id,
				pane:       m.pane,
				format:     match enum_of(m.format, request::CaptureFormat::Unspecified)? {
					request::CaptureFormat::Text => CaptureFormat::Text,
					request::CaptureFormat::Html => CaptureFormat::Html,
					request::CaptureFormat::Ansi | request::CaptureFormat::Unspecified => {
						CaptureFormat::Ansi
					},
				},
				scrollback: m.scrollback,
				surfaces:   m.surfaces,
			},
			Kind::Key(m) => Self::Key { pane: m.pane, key: m.key, mods: mods_of(m.mods)? },
			Kind::Mouse(m) => Self::Mouse {
				pane:   m.pane,
				action: match enum_of(m.action, request::MouseAction::Unspecified)? {
					request::MouseAction::Press => MouseAction::Press,
					request::MouseAction::Release => MouseAction::Release,
					request::MouseAction::Motion | request::MouseAction::Unspecified => {
						MouseAction::Motion
					},
				},
				button: button_of(m.button)?,
				col:    u16_of(m.col)?,
				row:    u16_of(m.row)?,
				mods:   mods_of(m.mods)?,
			},
			Kind::Paste(m) => Self::Paste {
				pane:    m.pane,
				text:    m.text,
				flavors: m.flavors.into_iter().map(|f| (f.mime, f.data)).collect(),
			},
			Kind::Subscribe(m) => Self::Subscribe { events: Events(m.events & Events::ALL.0) },
			Kind::Wait(m) => Self::Wait {
				id:    m.id,
				pane:  m.pane,
				until: match enum_of(m.until, request::Until::Unspecified)? {
					request::Until::Exit => Until::Exit,
					request::Until::Prompt => Until::Prompt,
					request::Until::Idle | request::Until::Unspecified => Until::Idle(m.idle_ms),
				},
			},
			Kind::Fs(m) => Self::Fs {
				id:      m.id,
				request: stencil_files::proto::Request::decode(&m.request).map_err(files_error)?,
			},
			Kind::Git(m) => Self::Git { id: m.id, json: m.request },
			Kind::Procs(m) => Self::Procs { id: m.id, json: m.request },
			Kind::Profile(m) => Self::Profile { id: m.id, json: m.request },
			Kind::Omp(m) => Self::Omp { id: m.id, json: m.request },
			Kind::Notebook(m) => Self::Notebook { id: m.id, json: m.request },
			Kind::Sqlite(m) => Self::Sqlite { id: m.id, json: m.request },
			Kind::PromptConfig(m) => Self::PromptConfig(from_json(&m.json)?),
			Kind::PromptPreview(m) => Self::PromptPreview(match m.json {
				Some(json) => Some(from_json(&json)?),
				None => None,
			}),
			Kind::File(m) => Self::File(m.try_into()?),
			Kind::Canvas(m) => Self::Canvas(m.try_into()?),
			Kind::Browser(m) => Self::Browser { id: m.id, json: m.json },
			Kind::BrowserAnswer(m) => Self::BrowserAnswer { call: m.call, json: m.json },
			Kind::Browsers(_) => Self::Browsers,
			Kind::Stop(_) => Self::Stop,
			Kind::Screen(m) => Self::Screen {
				id:      m.id,
				request: stencil_screen::proto::Request::decode(&m.request).map_err(screen_error)?,
			},
			Kind::Scrollback(m) => Self::Scrollback { lines: m.lines },
			Kind::Lenses(m) => Self::Lenses { off: m.off },
			Kind::NativePrompt(m) => Self::NativePrompt(m.on),
			Kind::HostSettings(m) => Self::HostSettings { patch: m.patch },
			Kind::Upgrade(m) => Self::Upgrade { id: m.id, exe: m.exe },
			Kind::PluginReload(m) => Self::PluginReload { id: m.id, plugin: m.plugin },
			Kind::BlockEvent(m) => Self::BlockEvent { pane: m.pane, block: m.block, event: m.event },
			Kind::Open(m) => Self::Open { id: m.id, request: m.request },
			Kind::OpenAnswer(m) => Self::OpenAnswer { call: m.call, reply: m.reply },
			Kind::Opens(_) => Self::Opens,
			Kind::Control(m) => Self::Control { id: m.id, line: m.line },
			Kind::ControlAnswer(m) => Self::ControlAnswer { call: m.call, reply: m.reply },
			Kind::Controls(_) => Self::Controls,
			Kind::Restart(m) => Self::Restart { id: m.id },
			Kind::Relaunches(_) => Self::Relaunches,
			Kind::Blobs(m) => Self::Blobs { pane: m.pane, ids: m.ids },
			Kind::Sync(m) => Self::Sync { pane: m.pane, epoch: m.epoch, have: m.have },
			Kind::HistoryPage(m) => Self::HistoryPage {
				pane:       m.pane,
				before:     m.before,
				max:        m.max,
				generation: m.generation,
			},
			Kind::Shown(m) => Self::Shown { panes: m.panes },
			Kind::Attention(m) => Self::Attention { on: m.on },
			Kind::Shutdown(m) => Self::Shutdown { id: m.id, confirmed: m.confirmed },
			Kind::Show(m) => Self::Show { id: m.id, what: show_of(m.what)? },
			Kind::PushGrant(m) => Self::PushGrant {
				id:    m.id,
				grant: m.grant.ok_or(DecodeError::Malformed)?.try_into()?,
			},
			Kind::PushRevoke(m) => Self::PushRevoke { grant: m.grant },
			Kind::Presence(m) => Self::Presence { active: m.active },
			Kind::SharedHosts(_) => Self::SharedHosts,
			Kind::WidgetAction(m) => {
				Self::WidgetAction { plugin: m.plugin, widget: m.widget, row: m.row, act: m.act }
			},
			Kind::PaneSave(m) => Self::PaneSave { id: m.id, pane: m.pane },
			Kind::PaneCredit(m) => Self::PaneCredit { pane: m.pane, bytes: m.bytes },
		})
	}
}

impl Request {
	/// The message as a frame payload.
	pub fn encode(&self) -> Vec<u8> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		pb::Request::from(self).encode_to_vec()
	}

	/// The message as a whole frame (length prefix and payload), built once.
	///
	/// # Errors
	/// When the payload passes `u32::MAX` bytes.
	pub fn frame(&self) -> io::Result<Bytes> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		encode_frame(&pb::Request::from(self))
	}

	/// Decodes a frame payload; its byte strings are slices of `payload`,
	/// not copies.
	///
	/// # Errors
	/// [`DecodeError::Malformed`] for bytes that are not a request,
	/// [`DecodeError::Unknown`] for a request kind or value this build does
	/// not know.
	pub fn decode(payload: Bytes) -> Result<Self, DecodeError> {
		let _span = tracing::trace_span!("daemon_wire_decode", bytes = payload.len()).entered();
		pb::Request::decode(payload)
			.map_err(|_| DecodeError::Malformed)?
			.try_into()
	}

	/// The screen sharing session this request ends ([`Request::Screen`]
	/// carrying [`Close`](stencil_screen::proto::Request::Close)): the
	/// network service then finishes that session's stream.
	pub const fn closes_screen(&self) -> Option<u64> {
		match self {
			Self::Screen { id, request: stencil_screen::proto::Request::Close } => Some(*id),
			_ => None,
		}
	}
}

impl From<&Reply> for pb::Reply {
	fn from(reply: &Reply) -> Self {
		use reply::Kind;
		let kind = match reply {
			Reply::Welcome {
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
			} => Kind::Welcome(reply::Welcome {
				ids:        *ids,
				layout:     layout.clone(),
				panes:      *panes,
				identity:   Some(pb::Identity::from(identity)),
				conn:       *conn,
				build:      build.clone(),
				version:    *version,
				plugins:    plugins.clone(),
				window:     window.clone(),
				cpus:       room.map(|r| u32::from(r.cpus)),
				memory_mib: room.map(|r| r.memory_mib),
			}),
			Reply::Snapshot { pane, cols, rows, exited, keep_open, screen } => {
				Kind::Snapshot(reply::Snapshot {
					pane:      *pane,
					cols:      u32::from(*cols),
					rows:      u32::from(*rows),
					exited:    *exited,
					keep_open: *keep_open,
					screen:    screen.clone(),
				})
			},
			Reply::History { pane, cols, bytes, top, more, generation } => {
				Kind::History(reply::History {
					pane:       *pane,
					cols:       u32::from(*cols),
					bytes:      bytes.clone(),
					top:        *top,
					more:       *more,
					generation: *generation,
				})
			},
			Reply::Output { pane, bytes, seq, credit } => Kind::Output(reply::Output {
				pane: *pane,
				bytes: bytes.clone(),
				seq: *seq,
				credit: *credit,
				..Default::default()
			}),
			Reply::Blob { pane, id, mime, bytes } => Kind::Blob(reply::Blob {
				pane:  *pane,
				id:    id.clone(),
				mime:  mime.clone(),
				bytes: bytes.clone(),
			}),
			Reply::Image { pane, serial, command, width, height, opaque, pixels } => {
				Kind::Image(reply::Image {
					pane:    *pane,
					serial:  *serial,
					command: command.clone(),
					width:   *width,
					height:  *height,
					opaque:  *opaque,
					pixels:  pixels.clone(),
				})
			},
			&Reply::PaneReceipt { pane, bytes } => {
				Kind::Output(reply::Output { pane, receipt: bytes, ..Default::default() })
			},
			Reply::CheckpointPart { pane, bytes } => Kind::Output(reply::Output {
				pane: *pane,
				bytes: bytes.clone(),
				checkpoint_part: true,
				..Default::default()
			}),
			&Reply::Exited { pane, status } => Kind::Exited(reply::Exited { pane, status }),
			Reply::Layout { json, revision } => {
				Kind::Layout(reply::Layout { json: json.clone(), revision: *revision })
			},
			Reply::Failed { pane, error } => {
				Kind::Failed(reply::Failed { pane: *pane, error: error.clone() })
			},
			Reply::Dir { id, root, entries, done, error } => Kind::Dir(reply::Dir {
				id:      *id,
				root:    root.clone(),
				entries: entries.iter().map(reply::Entry::from).collect(),
				done:    *done,
				error:   error.clone(),
			}),
			Reply::Identity(identity) => Kind::Identity(pb::Identity::from(identity)),
			&Reply::KeepOpen { pane, on } => Kind::KeepOpen(reply::KeepOpen { pane, on }),
			&Reply::PasswordInput { pane, on } => {
				Kind::PasswordInput(reply::PasswordInput { pane, on })
			},
			Reply::Tmux { pane, view } => {
				Kind::Tmux(reply::Tmux { pane: *pane, view: view.as_ref().map(reply::TmuxView::from) })
			},
			Reply::PromptValues { pane, values } => {
				Kind::PromptValues(reply::PromptValues { pane: *pane, values: json_of(&**values) })
			},
			Reply::PromptConfig { pane, config } => {
				Kind::PromptConfig(reply::PromptConfig { pane: *pane, json: json_of(config) })
			},
			Reply::Inspect { id, inspect } => Kind::Inspect(reply::Inspect::from((*id, inspect))),
			&Reply::LayoutSwapped { id, swapped, revision } => {
				Kind::LayoutSwapped(reply::LayoutSwapped { id, swapped, revision })
			},
			Reply::Process { id, process } => Kind::Process(reply::Process::from((*id, process))),
			&Reply::Put { id } => Kind::Put(reply::Put { id }),
			Reply::Capture { id, text } => {
				Kind::Capture(reply::Capture { id: *id, text: text.clone() })
			},
			&Reply::Waited { id, status } => Kind::Waited(reply::Waited { id, status }),
			Reply::Error { id, error } => {
				Kind::Error(reply::Error { id: *id, error: error.clone() })
			},
			Reply::Event(event) => Kind::Event(pb::Event::from(event)),
			Reply::Fs { id, event } => {
				Kind::Fs(reply::Fs { id: *id, event: nested(|out| event.encode(out)) })
			},
			Reply::Git { id, json } => Kind::Git(reply::Git { id: *id, reply: json.clone() }),
			Reply::Procs { id, json } => Kind::Procs(reply::Procs { id: *id, reply: json.clone() }),
			Reply::Profile { id, json } => {
				Kind::Profile(reply::Profile { id: *id, reply: json.clone() })
			},
			Reply::Omp { id, json } => Kind::Omp(reply::Omp { id: *id, reply: json.clone() }),
			Reply::Notebook { id, json } => {
				Kind::Notebook(reply::Notebook { id: *id, reply: json.clone() })
			},
			Reply::Sqlite { id, json } => {
				Kind::Sqlite(reply::Sqlite { id: *id, reply: json.clone() })
			},
			Reply::File(reply) => Kind::File(crate::pb::files::Reply::from(reply)),
			Reply::Canvas(reply) => Kind::Canvas(crate::pb::canvas::Reply::from(reply)),
			Reply::Browser { id, json } => {
				Kind::Browser(reply::Browser { id: *id, json: json.clone() })
			},
			Reply::BrowserCall { call, json } => {
				Kind::BrowserCall(reply::BrowserCall { call: *call, json: json.clone() })
			},
			Reply::Screen { id, event } => {
				Kind::Screen(reply::Screen { id: *id, event: nested(|out| event.encode(out)) })
			},
			Reply::Plugins { id, catalog, plugin } => Kind::Plugins(reply::Plugins {
				id:      *id,
				catalog: catalog.clone(),
				plugin:  plugin.clone(),
			}),
			Reply::LensView { pane, block, view } => {
				Kind::LensView(reply::LensView { pane: *pane, block: *block, view: view.clone() })
			},
			Reply::Effects { effects } => Kind::Effects(reply::Effects { effects: effects.clone() }),
			Reply::Widgets { widgets } => Kind::Widgets(reply::Widgets { widgets: widgets.clone() }),
			Reply::OpenCall { call, request } => {
				Kind::OpenCall(reply::OpenCall { call: *call, request: request.clone() })
			},
			Reply::Open { id, reply } => Kind::Open(reply::Open { id: *id, reply: reply.clone() }),
			Reply::ControlCall { call, line } => {
				Kind::ControlCall(reply::ControlCall { call: *call, line: line.clone() })
			},
			Reply::Control { id, reply } => {
				Kind::Control(reply::Control { id: *id, reply: reply.clone() })
			},
			Reply::Relaunch => Kind::Relaunch(reply::Relaunch {}),
			Reply::RestartFailed { error } => {
				Kind::RestartFailed(reply::RestartFailed { error: error.clone() })
			},
			Reply::Restart { id, windows, failed, kept } => Kind::Restart(reply::Restart {
				id:      *id,
				windows: *windows,
				failed:  *failed,
				kept:    kept.clone(),
			}),
			Reply::Panes { epoch, panes } => {
				Kind::Panes(reply::Panes { epoch: *epoch, panes: panes.clone() })
			},
			Reply::HostSettings { settings, error } => Kind::HostSettings(reply::HostSettings {
				settings: settings.clone(),
				error:    error.clone(),
			}),
			Reply::Attention(summary) => Kind::Attention(reply::Attention::from(summary)),
			Reply::Shutdown { id, outcome } => {
				Kind::Shutdown(reply::Shutdown { id: *id, outcome: Some(outcome.into()) })
			},
			Reply::Quit => Kind::Quit(reply::Quit {}),
			Reply::Show(what) => Kind::Show(reply::Show { what: Some(pb::Show::from(what)) }),
			&Reply::Shown { id, window } => Kind::Shown(reply::Shown { id, window }),
			Reply::PushGrant { id, error } => {
				Kind::PushGrant(reply::PushGrant { id: *id, error: error.clone() })
			},
			Reply::SharedHosts(hosts) => Kind::SharedHosts(reply::SharedHosts {
				hosts: hosts
					.iter()
					.map(|h| reply::shared_hosts::Host {
						address: h.address.clone(),
						name:    h.name.clone(),
					})
					.collect(),
			}),
			&Reply::Synced { pane, seq, lines, replayed, gone, generation } => {
				Kind::Synced(reply::Synced { pane, seq, lines, replayed, gone, generation })
			},
			Reply::PaneSaved { id, cols, rows, exited, keep_open, screen, history } => {
				Kind::PaneSaved(reply::PaneSaved {
					id:        *id,
					cols:      u32::from(*cols),
					rows:      u32::from(*rows),
					exited:    *exited,
					keep_open: *keep_open,
					screen:    screen.clone(),
					history:   history.clone(),
				})
			},
		};
		Self { kind: Some(kind) }
	}
}

impl TryFrom<pb::Reply> for Reply {
	type Error = DecodeError;

	fn try_from(pb: pb::Reply) -> Result<Self, DecodeError> {
		use reply::Kind;
		Ok(match pb.kind.ok_or(DecodeError::Unknown)? {
			Kind::Welcome(m) => Self::Welcome {
				ids:      m.ids,
				layout:   m.layout,
				panes:    m.panes,
				identity: identity_of(m.identity)?,
				conn:     m.conn,
				build:    m.build,
				version:  m.version,
				plugins:  m.plugins,
				window:   m.window,
				room:     match (m.cpus, m.memory_mib) {
					(Some(cpus), Some(memory_mib)) => Some(Room { cpus: u16_of(cpus)?, memory_mib }),
					_ => None,
				},
			},
			Kind::Snapshot(m) => Self::Snapshot {
				pane:      m.pane,
				cols:      u16_of(m.cols)?,
				rows:      u16_of(m.rows)?,
				exited:    m.exited,
				keep_open: m.keep_open,
				screen:    m.screen,
			},
			Kind::History(m) => Self::History {
				pane:       m.pane,
				cols:       u16_of(m.cols)?,
				bytes:      m.bytes,
				top:        m.top,
				more:       m.more,
				generation: m.generation,
			},
			Kind::Output(m) if m.checkpoint_part => {
				Self::CheckpointPart { pane: m.pane, bytes: m.bytes }
			},
			Kind::Output(m) if m.receipt != 0 => Self::PaneReceipt { pane: m.pane, bytes: m.receipt },
			Kind::Output(m) => {
				Self::Output { pane: m.pane, bytes: m.bytes, seq: m.seq, credit: m.credit }
			},
			Kind::Blob(m) => Self::Blob { pane: m.pane, id: m.id, mime: m.mime, bytes: m.bytes },
			Kind::Image(m) => Self::Image {
				pane:    m.pane,
				serial:  m.serial,
				command: m.command,
				width:   m.width,
				height:  m.height,
				opaque:  m.opaque,
				pixels:  m.pixels,
			},
			Kind::Exited(m) => Self::Exited { pane: m.pane, status: m.status },
			Kind::Layout(m) => Self::Layout { json: m.json, revision: m.revision },
			Kind::Failed(m) => Self::Failed { pane: m.pane, error: m.error },
			Kind::Dir(m) => Self::Dir {
				id:      m.id,
				root:    m.root,
				entries: m.entries.into_iter().map(Entry::from).collect(),
				done:    m.done,
				error:   m.error,
			},
			Kind::Identity(m) => Self::Identity(m.try_into()?),
			Kind::KeepOpen(m) => Self::KeepOpen { pane: m.pane, on: m.on },
			Kind::PasswordInput(m) => Self::PasswordInput { pane: m.pane, on: m.on },
			Kind::Tmux(m) => {
				Self::Tmux { pane: m.pane, view: m.view.map(TmuxView::try_from).transpose()? }
			},
			Kind::PromptValues(m) => {
				Self::PromptValues { pane: m.pane, values: Arc::new(from_json(&m.values)?) }
			},
			Kind::PromptConfig(m) => {
				Self::PromptConfig { pane: m.pane, config: from_json(&m.json)? }
			},
			Kind::Inspect(m) => {
				let (id, inspect) = m.try_into()?;
				Self::Inspect { id, inspect }
			},
			Kind::LayoutSwapped(m) => {
				Self::LayoutSwapped { id: m.id, swapped: m.swapped, revision: m.revision }
			},
			Kind::Process(m) => {
				let (id, process) = m.into();
				Self::Process { id, process }
			},
			Kind::Put(m) => Self::Put { id: m.id },
			Kind::Capture(m) => Self::Capture { id: m.id, text: m.text },
			Kind::Waited(m) => Self::Waited { id: m.id, status: m.status },
			Kind::Error(m) => Self::Error { id: m.id, error: m.error },
			Kind::Event(m) => Self::Event(m.try_into()?),
			Kind::Fs(m) => Self::Fs {
				id:    m.id,
				event: stencil_files::proto::Event::decode(&m.event).map_err(files_error)?,
			},
			Kind::Git(m) => Self::Git { id: m.id, json: m.reply },
			Kind::Procs(m) => Self::Procs { id: m.id, json: m.reply },
			Kind::Profile(m) => Self::Profile { id: m.id, json: m.reply },
			Kind::Omp(m) => Self::Omp { id: m.id, json: m.reply },
			Kind::Notebook(m) => Self::Notebook { id: m.id, json: m.reply },
			Kind::Sqlite(m) => Self::Sqlite { id: m.id, json: m.reply },
			Kind::File(m) => Self::File(m.try_into()?),
			Kind::Canvas(m) => Self::Canvas(m.try_into()?),
			Kind::Browser(m) => Self::Browser { id: m.id, json: m.json },
			Kind::BrowserCall(m) => Self::BrowserCall { call: m.call, json: m.json },
			Kind::Screen(m) => Self::Screen {
				id:    m.id,
				event: stencil_screen::proto::Event::decode(&m.event).map_err(screen_error)?,
			},
			Kind::Plugins(m) => Self::Plugins { id: m.id, catalog: m.catalog, plugin: m.plugin },
			Kind::LensView(m) => Self::LensView { pane: m.pane, block: m.block, view: m.view },
			Kind::Effects(m) => Self::Effects { effects: m.effects },
			Kind::Widgets(m) => Self::Widgets { widgets: m.widgets },
			Kind::OpenCall(m) => Self::OpenCall { call: m.call, request: m.request },
			Kind::Open(m) => Self::Open { id: m.id, reply: m.reply },
			Kind::ControlCall(m) => Self::ControlCall { call: m.call, line: m.line },
			Kind::Control(m) => Self::Control { id: m.id, reply: m.reply },
			Kind::Relaunch(_) => Self::Relaunch,
			Kind::RestartFailed(m) => Self::RestartFailed { error: m.error },
			Kind::Restart(m) => {
				Self::Restart { id: m.id, windows: m.windows, failed: m.failed, kept: m.kept }
			},
			Kind::Panes(m) => Self::Panes { epoch: m.epoch, panes: m.panes },
			Kind::HostSettings(m) => Self::HostSettings { settings: m.settings, error: m.error },
			Kind::Attention(m) => Self::Attention(m.try_into()?),
			// An outcome this build does not know is a newer daemon's.
			Kind::Shutdown(m) => {
				Self::Shutdown { id: m.id, outcome: m.outcome.ok_or(DecodeError::Unknown)?.into() }
			},
			Kind::Quit(_) => Self::Quit,
			Kind::Show(m) => Self::Show(show_of(m.what)?),
			Kind::Shown(m) => Self::Shown { id: m.id, window: m.window },
			Kind::PushGrant(m) => Self::PushGrant { id: m.id, error: m.error },
			Kind::SharedHosts(m) => Self::SharedHosts(
				m.hosts
					.into_iter()
					.map(|h| SharedHost { address: h.address, name: h.name })
					.collect(),
			),
			Kind::Synced(m) => Self::Synced {
				pane:       m.pane,
				seq:        m.seq,
				lines:      m.lines,
				replayed:   m.replayed,
				gone:       m.gone,
				generation: m.generation,
			},
			Kind::PaneSaved(m) => Self::PaneSaved {
				id:        m.id,
				cols:      u16_of(m.cols)?,
				rows:      u16_of(m.rows)?,
				exited:    m.exited,
				keep_open: m.keep_open,
				screen:    m.screen,
				history:   m.history,
			},
		})
	}
}

impl Reply {
	/// A live output with a receipt, sharing the plain replay frame's payload.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn with_output_credit(&self, credit: u64) -> Option<Self> {
		let Self::Output { pane, bytes, seq, .. } = self else {
			return None;
		};
		Some(Self::Output { pane: *pane, bytes: bytes.clone(), seq: *seq, credit })
	}

	/// The message as a frame payload.
	pub fn encode(&self) -> Vec<u8> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		pb::Reply::from(self).encode_to_vec()
	}

	/// The message as a whole frame (length prefix and payload), built once
	/// and shared by every window it goes to.
	///
	/// # Errors
	/// When the payload passes `u32::MAX` bytes.
	pub fn frame(&self) -> io::Result<Bytes> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		encode_frame(&pb::Reply::from(self))
	}

	/// A pane broadcast or replay entry. Check the exact size before
	/// allocating; a disconnected viewer's replay may not admit this frame.
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn shared_frame(
		&self,
		limit: usize,
	) -> io::Result<Option<super::outbox::SharedFrame>> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		let mut msg = pb::Reply::from(self);
		// Put the payload last (protobuf fields may arrive in any order).
		// Plain replay and live credited output then share the allocation.
		match msg.kind.as_mut() {
			Some(reply::Kind::Output(output)) if !output.bytes.is_empty() => {
				let bytes = std::mem::take(&mut output.bytes);
				frame_with_tail(4, output, 2, bytes, limit)
			},
			Some(reply::Kind::Image(image)) if !image.pixels.is_empty() => {
				let pixels = std::mem::take(&mut image.pixels);
				frame_with_tail(37, image, 7, pixels, limit)
			},
			Some(reply::Kind::Blob(blob)) if !blob.bytes.is_empty() => {
				let bytes = std::mem::take(&mut blob.bytes);
				frame_with_tail(36, blob, 4, bytes, limit)
			},
			_ => {
				let len = msg.encoded_len();
				if len.checked_add(4).is_none_or(|size| size > limit) {
					return Ok(None);
				}
				Ok(Some(encode_sized_frame(&msg, len)?.into()))
			},
		}
	}

	/// Decodes a frame payload; its byte strings are slices of `payload`,
	/// not copies.
	///
	/// # Errors
	/// [`DecodeError::Malformed`] for bytes that are not a reply,
	/// [`DecodeError::Unknown`] for a reply kind or value this build does
	/// not know.
	pub fn decode(payload: Bytes) -> Result<Self, DecodeError> {
		let _span = tracing::trace_span!("daemon_wire_decode", bytes = payload.len()).entered();
		pb::Reply::decode(payload)
			.map_err(|_| DecodeError::Malformed)?
			.try_into()
	}

	/// The stream the reply travels on over a network link; `None` for
	/// control traffic.
	///
	/// The network service routes each pane's replies (snapshot, blobs,
	/// images, output, exit, failure, keep-open, password input, prompt
	/// values and config, lens views), each pane's scrollback
	/// and each screen session's to a stream of their own, so a flood of
	/// output, frames or scrollback never delays the rest.
	pub const fn route(&self) -> Option<Route> {
		match self {
			Self::History { pane, .. } => Some(Route::History(*pane)),
			Self::Snapshot { pane, .. }
			| Self::Blob { pane, .. }
			| Self::Image { pane, .. }
			| Self::Output { pane, .. }
			| Self::PaneReceipt { pane, .. }
			| Self::CheckpointPart { pane, .. }
			| Self::Exited { pane, .. }
			| Self::Failed { pane, .. }
			| Self::KeepOpen { pane, .. }
			| Self::PasswordInput { pane, .. }
			| Self::Tmux { pane, .. }
			| Self::PromptValues { pane, .. }
			| Self::PromptConfig { pane, .. }
			| Self::LensView { pane, .. }
			| Self::Synced { pane, .. } => Some(Route::Pane(*pane)),
			Self::Screen { id, .. } => Some(Route::Screen(*id)),
			_ => None,
		}
	}
}

impl From<&PaneState> for pb::PaneState {
	fn from(pane: &PaneState) -> Self {
		Self {
			pane:             pane.pane,
			program:          pane.program.clone(),
			args:             pane.args.clone(),
			omp_session_file: pane.omp_session_file.clone(),
			omp_restore:      pane.omp_restore,
			acp_session:      pane.acp_session.clone(),
			command:          pane.command.clone(),
			cut_off:          pane.cut_off,
			cwd:              pane.cwd.clone(),
			width:            u32::from(pane.width),
			height:           u32::from(pane.height),
			identity:         Some(pb::Identity::from(&pane.identity)),
			cols:             u32::from(pane.cols),
			rows:             u32::from(pane.rows),
			exited:           pane.exited,
			keep_open:        pane.keep_open,
			prompt:           pane.prompt.map(prompt_code),
			screen:           pane.screen.clone(),
			history:          pane.history.clone(),
			plugin:           pane.plugin.as_ref().map(pb::PluginLaunch::from),
			limits:           pane.limits.as_ref().map(pb::TabLimits::from),
		}
	}
}

impl TryFrom<pb::PaneState> for PaneState {
	type Error = DecodeError;

	fn try_from(pb: pb::PaneState) -> Result<Self, DecodeError> {
		Ok(Self {
			pane:             pb.pane,
			program:          pb.program,
			args:             pb.args,
			omp_session_file: pb.omp_session_file,
			omp_restore:      pb.omp_restore,
			acp_session:      pb.acp_session,
			command:          pb.command,
			cut_off:          pb.cut_off,
			cwd:              pb.cwd,
			width:            u16_of(pb.width)?,
			height:           u16_of(pb.height)?,
			identity:         identity_of(pb.identity)?,
			cols:             u16_of(pb.cols)?,
			rows:             u16_of(pb.rows)?,
			exited:           pb.exited,
			keep_open:        pb.keep_open,
			prompt:           pb.prompt.as_deref().map(prompt_of),
			screen:           pb.screen,
			history:          pb.history,
			plugin:           pb.plugin.map(PluginLaunch::from),
			limits:           limits_of(pb.limits)?,
		})
	}
}

impl From<&State> for pb::State {
	fn from(state: &State) -> Self {
		Self {
			next_block: state.next_block,
			layouts:    state.layouts.clone(),
			theme:      Some(pb::Theme::from(&state.theme)),
			surfaces:   state.surfaces.map(pb::SurfaceEnv::from),
			panes:      state.panes.iter().map(pb::PaneState::from).collect(),
		}
	}
}

impl TryFrom<pb::State> for State {
	type Error = DecodeError;

	fn try_from(pb: pb::State) -> Result<Self, DecodeError> {
		Ok(Self {
			next_block: pb.next_block,
			layouts:    pb.layouts,
			theme:      pb
				.theme
				.map_or_else(|| Ok(Theme::default()), Theme::try_from)?,
			surfaces:   pb.surfaces.map(SurfaceEnv::from),
			panes:      pb
				.panes
				.into_iter()
				.map(PaneState::try_from)
				.collect::<Result<_, _>>()?,
		})
	}
}

/// The 4-byte little-endian length prefix for a `len`-byte payload.
fn frame_prefix(len: usize) -> io::Result<[u8; 4]> {
	let len = u32::try_from(len).map_err(|_| io::Error::other("frame too large"))?;
	Ok(len.to_le_bytes())
}

/// `msg` (a daemon `pb::Reply` or `pb::Request`) as a whole frame in one
/// exactly sized allocation: the prefix, then the protobuf encoded in place.
///
/// # Errors
/// When the payload passes `u32::MAX` bytes.
pub fn encode_frame(msg: &impl Message) -> io::Result<Bytes> {
	encode_sized_frame(msg, msg.encoded_len())
}

/// Encodes with a previously measured size.
fn encode_sized_frame(msg: &impl Message, len: usize) -> io::Result<Bytes> {
	let prefix = frame_prefix(len)?;
	let mut frame = Vec::with_capacity(len + 4);
	frame.extend_from_slice(&prefix);
	msg.encode_raw(&mut frame);
	Ok(Bytes::from(frame))
}

/// The generated `metadata` message has its final bytes field taken out.
/// Encode its envelope and that field's key/length only; the socket writer
/// appends `tail` itself, without copying it into a protobuf buffer.
#[cfg(not(target_arch = "wasm32"))]
fn frame_with_tail(
	kind: u32,
	metadata: &impl Message,
	field: u32,
	tail: Bytes,
	limit: usize,
) -> io::Result<Option<super::outbox::SharedFrame>> {
	use prost::encoding::{
		WireType::LengthDelimited, encode_key, encode_varint, encoded_len_varint, key_len,
	};

	let inner = metadata.encoded_len() + prost::encoding::bytes::encoded_len(field, &tail);
	let len = key_len(kind) + encoded_len_varint(inner as u64) + inner;
	let Some(size) = len.checked_add(4).filter(|&size| size <= limit) else {
		return Ok(None);
	};
	let prefix = frame_prefix(len)?;
	let mut head = Vec::with_capacity(size - tail.len());
	head.extend_from_slice(&prefix);
	encode_key(kind, LengthDelimited, &mut head);
	encode_varint(inner as u64, &mut head);
	metadata.encode_raw(&mut head);
	encode_key(field, LengthDelimited, &mut head);
	encode_varint(tail.len() as u64, &mut head);
	Ok(Some(super::outbox::SharedFrame::split(Bytes::from(head), tail)))
}

/// An already encoded `payload` (a JSON script's) as a whole frame.
///
/// # Errors
/// When the payload passes `u32::MAX` bytes.
pub fn frame(payload: &[u8]) -> io::Result<Bytes> {
	let mut frame = Vec::with_capacity(payload.len() + 4);
	frame.extend_from_slice(&frame_prefix(payload.len())?);
	frame.extend_from_slice(payload);
	Ok(Bytes::from(frame))
}

/// Writes one prebuilt frame ([`Reply::frame`], [`Request::frame`],
/// [`frame`]) and flushes.
///
/// # Errors
/// When the stream fails.
pub fn write_frame(w: &mut impl Write, frame: &[u8]) -> io::Result<()> {
	w.write_all(frame)?;
	w.flush()
}

/// Reads one frame's payload.
///
/// # Errors
/// When the stream fails or ends, or the frame is larger than [`MAX_FRAME`].
pub fn read_frame(r: &mut impl Read) -> io::Result<Vec<u8>> {
	let mut len = [0; 4];
	r.read_exact(&mut len)?;
	let len = usize::try_from(u32::from_le_bytes(len)).unwrap_or(usize::MAX);
	if len > MAX_FRAME {
		return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
	}
	// Read into spare capacity: no zeroing pass over a large payload.
	let mut payload = Vec::with_capacity(len);
	r.take(len as u64).read_to_end(&mut payload)?;
	if payload.len() < len {
		return Err(io::ErrorKind::UnexpectedEof.into());
	}
	Ok(payload)
}

/// Writes and flushes one prebuilt frame without blocking the IO driver.
///
/// # Errors
/// When the stream fails.
#[cfg(not(target_arch = "wasm32"))]
pub async fn write_frame_async(
	w: &mut (impl tokio::io::AsyncWrite + Unpin),
	frame: &[u8],
) -> io::Result<()> {
	use tokio::io::AsyncWriteExt as _;

	w.write_all(frame).await?;
	w.flush().await
}

/// Reads one frame's payload without blocking the IO driver.
///
/// # Errors
/// When the stream fails or ends, or the frame is larger than [`MAX_FRAME`].
#[cfg(not(target_arch = "wasm32"))]
pub async fn read_frame_async(r: &mut (impl tokio::io::AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
	use tokio::io::AsyncReadExt as _;

	let mut len = [0; 4];
	r.read_exact(&mut len).await?;
	let len = usize::try_from(u32::from_le_bytes(len)).unwrap_or(usize::MAX);
	if len > MAX_FRAME {
		return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
	}
	let mut payload = Vec::with_capacity(len);
	r.take(len as u64).read_to_end(&mut payload).await?;
	if payload.len() < len {
		return Err(io::ErrorKind::UnexpectedEof.into());
	}
	Ok(payload)
}

#[cfg(test)]
mod tests {
	use stencil_term::Layout;

	use super::*;
	/// The daemon's frames and remoting's (`stencil_net::frame`) are two
	/// copies by design (this one also serves wasm); their bytes agree.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn daemon_and_remoting_frames_share_their_length_prefix() {
		for len in [0, 1, 65_536, u32::MAX as usize] {
			assert_eq!(
				frame_prefix(len).expect("fits"),
				stencil_net::frame::prefix(len).expect("fits"),
				"{len}"
			);
		}
		#[cfg(target_pointer_width = "64")]
		assert!(frame_prefix(u32::MAX as usize + 1).is_err());
	}

	#[cfg(not(target_arch = "wasm32"))]
	#[tokio::test]
	async fn asynchronous_frames_match_the_synchronous_format() {
		let payload = b"\0binary payload\n";
		let encoded = frame(payload).expect("frame");
		let (mut writer, mut reader) = tokio::io::duplex(1);
		let (written, read) =
			tokio::join!(write_frame_async(&mut writer, &encoded), read_frame_async(&mut reader),);
		written.expect("write");
		assert_eq!(read.expect("read"), payload);
		assert_eq!(read_frame(&mut encoded.as_ref()).expect("sync read"), payload);
	}

	#[cfg(not(target_arch = "wasm32"))]
	#[tokio::test]
	async fn asynchronous_frames_reject_oversized_and_truncated_payloads() {
		let oversized = u32::try_from(MAX_FRAME + 1).expect("length").to_le_bytes();
		assert_eq!(
			read_frame_async(&mut oversized.as_slice())
				.await
				.expect_err("too large")
				.kind(),
			io::ErrorKind::InvalidData,
		);
		let truncated = b"\x03\0\0\0ab";
		assert_eq!(
			read_frame_async(&mut truncated.as_slice())
				.await
				.expect_err("truncated")
				.kind(),
			io::ErrorKind::UnexpectedEof,
		);
	}

	/// A chain of two hops, as the network service builds one.
	fn chain() -> Identity {
		Identity::chain(
			vec![Hop::new("me", Method::Local, "", "laptop", "me")],
			Hop::new("me@github", Method::Tailscale, "100.64.0.2", "server", "root"),
		)
	}

	/// A theme with every optional color set or cleared.
	fn theme() -> Theme {
		let mut theme = Theme::default();
		theme.palette[3] = Rgb8([1, 2, 3]);
		theme.palette[255] = Rgb8([255, 254, 253]);
		theme.background = Rgb8([9, 9, 9]);
		theme.foreground = Rgb8([0xff, 0, 0x80]);
		theme.cursor = Some(Rgb8([4, 5, 6]));
		theme.cursor_text = None;
		theme.selection_foreground = None;
		theme.selection_background = Some(Rgb8([0, 0, 0]));
		theme
	}

	#[test]
	fn every_message_round_trips_through_a_frame() {
		let chain = chain();
		let hello = |identity, kind, window: &str| Request::Hello {
			version: VERSION,
			identity,
			kind,
			window: window.to_owned(),
			fresh: false,
		};
		let requests = vec![
			hello(None, ClientKind::Window, ""),
			hello(None, ClientKind::Window, "2"),
			Request::Hello {
				version:  VERSION,
				identity: None,
				kind:     ClientKind::Window,
				window:   String::new(),
				fresh:    true,
			},
			hello(Some(chain.clone()), ClientKind::Cli, ""),
			hello(Some(chain.clone()), ClientKind::Cli, "3"),
			hello(None, ClientKind::Remote, ""),
			hello(None, ClientKind::Remote, "ü"),
			Request::Spawn(Spawn {
				pane:      7,
				cwd:       String::from("/tmp/ü"),
				program:   String::from("/bin/zsh"),
				args:      vec![String::from("-l"), String::from("-c"), String::from("claude")],
				cols:      80,
				rows:      24,
				theme:     Some(Box::new(theme())),
				keep_open: true,
				prompt:    None,
				plugin:    None,
				limits:    Some(TabLimits {
					tab:    5,
					limits: Limits { cpus: NonZeroU16::new(3), memory_mib: NonZeroU32::new(4096) },
				}),
			}),
			Request::Spawn(Spawn {
				pane:      8,
				cwd:       String::from("~"),
				program:   String::new(),
				args:      Vec::new(),
				cols:      80,
				rows:      24,
				theme:     None,
				keep_open: false,
				prompt:    Some(PromptStyle::Imported),
				plugin:    Some(PluginLaunch {
					kind:  String::from("weather.forecast"),
					args:  vec![String::from("Oslo ü")],
					state: Some(String::from("{\"n\":1}")),
				}),
				limits:    Some(TabLimits {
					tab:    6,
					limits: Limits { cpus: None, memory_mib: NonZeroU32::new(512) },
				}),
			}),
			Request::Spawn(Spawn {
				pane:      9,
				cwd:       String::from("~"),
				program:   String::new(),
				args:      Vec::new(),
				cols:      80,
				rows:      24,
				theme:     Some(Box::default()),
				keep_open: false,
				prompt:    Some(PromptStyle::Starship),
				plugin:    Some(PluginLaunch::default()),
				limits:    None,
			}),
			Request::Input { pane: 7, bytes: Bytes::from_static(b"ls\r\x1b[A") },
			Request::Resize { pane: 7, cols: 120, rows: 40, width: 960, height: 640 },
			Request::Kill { pane: 7 },
			Request::Clear { pane: 7 },
			Request::Scrollback { lines: 200_000 },
			Request::Lenses { off: vec![String::from("git.log"), String::from("files.ls")] },
			Request::Lenses { off: Vec::new() },
			Request::NativePrompt(false),
			Request::NativePrompt(true),
			Request::HostSettings { patch: None },
			Request::HostSettings { patch: Some(String::new()) },
			Request::HostSettings { patch: Some(String::from("{\"shell\":\"fish\"}")) },
			Request::Layout(String::from("{\"spaces\":[]}")),
			Request::SwapLayout { id: 3, base: 0, json: String::from("{\"spaces\":[]}") },
			Request::SwapLayout { id: u64::MAX, base: u64::MAX, json: String::from("{}") },
			Request::Theme(Box::new(theme())),
			Request::Theme(Box::default()),
			Request::Focus,
			Request::CloseWindow,
			Request::Stop,
			Request::Upgrade {
				id:  4,
				exe: String::from("/Applications/Tern.app/Contents/MacOS/tern"),
			},
			Request::ListDir {
				id:        3,
				path:      String::from("~/src"),
				depth:     Depth::Tree,
				dirs_only: true,
			},
			Request::ListDir {
				id:        4,
				path:      String::from("/"),
				depth:     Depth::Children { hidden: true },
				dirs_only: false,
			},
			Request::ListDir {
				id:        5,
				path:      String::from("/"),
				depth:     Depth::Children { hidden: false },
				dirs_only: false,
			},
			Request::CancelList { id: 3 },
			Request::Whoami { pane: 7 },
			Request::Surfaces {
				enabled:       true,
				dark:          false,
				reduce_motion: true,
				lenses:        false,
				complete:      true,
				hour12:        false,
				fold_lines:    None,
				no_tray:       true,
			},
			Request::Surfaces {
				enabled:       false,
				dark:          true,
				reduce_motion: false,
				lenses:        true,
				complete:      false,
				hour12:        true,
				fold_lines:    NonZeroU32::new(5_000),
				no_tray:       false,
			},
			Request::SetKeepOpen { pane: 7, on: true },
			Request::SetKeepOpen { pane: 7, on: false },
			Request::Inspect { id: 1 },
			Request::Process { id: 2, pane: 7 },
			Request::Put {
				id:     9,
				path:   "~/cloud.bundle".into(),
				offset: 0,
				bytes:  Bytes::from_static(b"PACK"),
				done:   false,
				mode:   None,
			},
			Request::Put {
				id:     10,
				path:   "/tmp/x".into(),
				offset: 4,
				bytes:  Bytes::new(),
				done:   true,
				mode:   Some(0o755),
			},
			Request::Capture {
				id:         3,
				pane:       7,
				format:     CaptureFormat::Text,
				scrollback: false,
				surfaces:   false,
			},
			Request::Capture {
				id:         4,
				pane:       7,
				format:     CaptureFormat::Html,
				scrollback: true,
				surfaces:   true,
			},
			Request::Capture {
				id:         5,
				pane:       7,
				format:     CaptureFormat::Ansi,
				scrollback: false,
				surfaces:   true,
			},
			Request::Key { pane: 7, key: String::from("Up"), mods: Mods::CTRL | Mods::SHIFT },
			Request::Key { pane: 7, key: String::from("ü"), mods: Mods::EMPTY },
			Request::Mouse {
				pane:   7,
				action: MouseAction::Press,
				button: Some(MouseButton::Button11),
				col:    3,
				row:    500,
				mods:   Mods::ALT,
			},
			Request::Mouse {
				pane:   7,
				action: MouseAction::Motion,
				button: None,
				col:    0,
				row:    0,
				mods:   Mods::EMPTY,
			},
			Request::Mouse {
				pane:   7,
				action: MouseAction::Release,
				button: Some(MouseButton::Left),
				col:    1,
				row:    2,
				mods:   Mods::EMPTY,
			},
			Request::Paste { pane: 7, text: String::from("a\nb ü"), flavors: Vec::new() },
			Request::Paste {
				pane:    7,
				text:    String::new(),
				flavors: vec![(String::from("image/png"), Bytes::from_static(b"\x89PNG"))],
			},
			Request::Subscribe { events: Events::ALL },
			Request::Subscribe { events: Events::PANE_EXITED.with(Events::BELL) },
			Request::Subscribe { events: Events::NONE },
			Request::Wait { id: 6, pane: 7, until: Until::Exit },
			Request::Wait { id: 7, pane: 7, until: Until::Prompt },
			Request::Wait { id: 8, pane: 7, until: Until::Idle(250) },
			Request::Browser { id: u64::MAX, json: String::from("{\"op\":\"state\",\"ü\":1}") },
			Request::BrowserAnswer { call: 3, json: String::from("{\"ok\":{}}") },
			Request::Browsers,
			Request::PluginReload { id: 5, plugin: String::new() },
			Request::PluginReload { id: 6, plugin: String::from("hello") },
			Request::BlockEvent {
				pane:  7,
				block: u32::MAX,
				event: String::from("{\"click\":\"ü\"}"),
			},
			Request::Open { id: 6, request: String::from("{\"target\":\"https://x\"}") },
			Request::OpenAnswer { call: 2, reply: String::from("{\"opened\":true}") },
			Request::Opens,
			Request::Control { id: 4, line: String::from("tree ü") },
			Request::ControlAnswer { call: 5, reply: String::from("{\"ok\":true}") },
			Request::Controls,
			Request::Restart { id: 3 },
			Request::Relaunches,
			Request::Blobs { pane: 7, ids: vec![String::from("ab12"), String::new()] },
			Request::Blobs { pane: 7, ids: Vec::new() },
			Request::TmuxWindow { pane: 7, window: 3 },
			Request::TmuxPane { pane: 9 },
			Request::Attention { on: true },
			Request::Attention { on: false },
			Request::Shutdown { id: 6, confirmed: false },
			Request::Shutdown { id: 6, confirmed: true },
			Request::Show { id: 7, what: Show::Front },
			Request::Show { id: 8, what: Show::Toggle },
			Request::Show { id: 9, what: Show::Pane(u64::MAX) },
			Request::Show { id: 10, what: Show::NewWindow },
			Request::Show { id: 11, what: Show::Window(String::new()) },
			Request::Show { id: 12, what: Show::Window(String::from("ü2")) },
			Request::Show { id: 13, what: Show::Settings },
			Request::Show { id: 14, what: Show::Pairing },
			Request::Show { id: 15, what: Show::Quick },
			hello(None, ClientKind::Tray, ""),
			Request::PushGrant {
				id:    u64::MAX,
				grant: PushGrant {
					gateway:  String::from("https://push.stencil.so"),
					grant:    String::from("EBESExQVFhcYGRobHB0eHw"),
					secret:   String::from("ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8"),
					key:      std::array::from_fn(|i| u8::try_from(255 - i).expect("a byte")),
					device:   String::from("Zoë’s iPhone"),
					needs:    true,
					turns:    false,
					activity: true,
				},
			},
			Request::PushRevoke { grant: String::from("EBESExQVFhcYGRobHB0eHw") },
			Request::Presence { active: true },
			Request::Presence { active: false },
			Request::SharedHosts,
			Request::WidgetAction {
				plugin: String::from("dev"),
				widget: String::from("servers"),
				row:    String::from("web ü"),
				act:    String::from("stop"),
			},
			Request::PaneSave { id: 4, pane: u64::MAX },
			Request::PaneCredit { pane: 4, bytes: 1 << 20 },
		];
		for message in requests {
			let mut stream = Vec::new();
			write_frame(&mut stream, &message.frame().expect("frame")).expect("write");
			let payload = read_frame(&mut stream.as_slice()).expect("read");
			assert_eq!(message.closes_screen(), None);
			assert_eq!(Request::decode(Bytes::from(payload)), Ok(message));
		}
		let replies = [
			Reply::Welcome {
				ids:      1 << 32,
				layout:   Some(String::from("{}")),
				panes:    3,
				identity: chain.clone(),
				conn:     u64::MAX,
				build:    Some(String::from("abcdef0123")),
				version:  VERSION,
				plugins:  Some(String::from("{\"blocks\":[]}")),
				window:   Some(String::from("2")),
				room:     Some(Room { cpus: 16, memory_mib: 131_072 }),
			},
			Reply::Welcome {
				ids:      1,
				layout:   None,
				panes:    0,
				identity: Identity::local(),
				conn:     1,
				build:    None,
				version:  0,
				plugins:  None,
				window:   None,
				room:     None,
			},
			Reply::Snapshot {
				pane:      2,
				cols:      80,
				rows:      24,
				exited:    Some(-1),
				keep_open: true,
				screen:    Bytes::from_static(b"\x1b[1;1Hx"),
			},
			Reply::Snapshot {
				pane:      2,
				cols:      80,
				rows:      24,
				exited:    None,
				keep_open: false,
				screen:    Bytes::new(),
			},
			Reply::History {
				pane:       2,
				cols:       80,
				bytes:      Bytes::from_static(b"old\r\n"),
				top:        1 << 40,
				more:       true,
				generation: 3,
			},
			Reply::Output {
				pane:   2,
				bytes:  Bytes::from(vec![0, 255, 27]),
				seq:    u64::MAX,
				credit: 1024,
			},
			Reply::Panes { epoch: 1 << 50, panes: vec![2, 9] },
			Reply::HostSettings {
				settings: String::from("{\"shell\":\"fish\"}"),
				error:    String::new(),
			},
			Reply::HostSettings {
				settings: String::from("{}"),
				error:    String::from("`font_size` is not a host preference"),
			},
			Reply::PushGrant { id: 9, error: None },
			Reply::PushGrant { id: 9, error: Some(String::from("only a paired phone may")) },
			Reply::PaneSaved {
				id:        4,
				cols:      80,
				rows:      24,
				exited:    Some(-1),
				keep_open: true,
				screen:    Bytes::from_static(b"\x0a\x00"),
				history:   Bytes::new(),
			},
			Reply::SharedHosts(Vec::new()),
			Reply::SharedHosts(vec![
				SharedHost { address: String::from("me@devbox:8376"), name: None },
				SharedHost {
					address: String::from("root@ci.lan:9000"),
					name:    Some(String::from("Build box")),
				},
			]),
			Reply::Attention(Summary::default()),
			Reply::Attention(Summary {
				panes:    vec![
					PaneSummary {
						pane:     2,
						window:   String::new(),
						label:    String::from("omp"),
						program:  String::from("/bin/zsh"),
						cwd:      String::from("/home/a/ü"),
						state:    AttentionState::Waiting,
						message:  String::from("Allow edit?"),
						state_ms: 1 << 40,
						approval: Some(Approval {
							surface: String::from("main"),
							node:    String::from("tool-7"),
							scopes:  true,
						}),
						shown:    true,
					},
					PaneSummary {
						pane:     9,
						window:   String::from("2"),
						label:    String::new(),
						program:  String::new(),
						cwd:      String::new(),
						state:    AttentionState::Idle,
						message:  String::new(),
						state_ms: 0,
						approval: None,
						shown:    false,
					},
					PaneSummary {
						pane:     10,
						window:   String::from("2"),
						label:    String::from("build"),
						program:  String::from("make"),
						cwd:      String::from("/src"),
						state:    AttentionState::Failed,
						message:  String::new(),
						state_ms: 12,
						approval: Some(Approval {
							surface: String::new(),
							node:    String::new(),
							scopes:  false,
						}),
						shown:    false,
					},
				],
				running:  3,
				working:  1,
				waiting:  u32::MAX,
				attached: vec![String::new(), String::from("2")],
				kept:     vec![String::from("3")],
				clients:  vec![
					ClientSummary {
						conn:    1,
						kind:    ClientKind::Window,
						window:  String::new(),
						focused: true,
						label:   None,
					},
					ClientSummary {
						conn:    u64::MAX,
						kind:    ClientKind::Remote,
						window:  String::from("2"),
						focused: false,
						label:   Some(String::from("alice@github via tailscale from laptop")),
					},
				],
				outdated: true,
			}),
			Reply::Attention(Summary {
				panes: [AttentionState::Working, AttentionState::Finished]
					.into_iter()
					.map(|state| PaneSummary {
						pane: 1,
						window: String::new(),
						label: String::new(),
						program: String::new(),
						cwd: String::new(),
						state,
						message: String::new(),
						state_ms: 0,
						approval: None,
						shown: false,
					})
					.collect(),
				..Summary::default()
			}),
			Reply::Synced {
				pane:       2,
				seq:        7,
				lines:      1 << 33,
				replayed:   false,
				gone:       false,
				generation: 1 << 45,
			},
			Reply::Synced {
				pane:       9,
				seq:        0,
				lines:      0,
				replayed:   true,
				gone:       true,
				generation: 0,
			},
			Reply::Blob {
				pane:  2,
				id:    String::from("ab").repeat(32),
				mime:  String::from("image/png"),
				bytes: Bytes::from(vec![0x89, b'P', b'N', b'G', 0, 255]),
			},
			Reply::Image {
				pane:    2,
				serial:  u64::MAX,
				command: Bytes::from_static(b"a=T,f=24,s=2,v=1,i=7,m=1"),
				width:   2,
				height:  1,
				opaque:  true,
				pixels:  Bytes::from(vec![255, 0, 0, 255, 0, 0, 255, 255]),
			},
			Reply::Image {
				pane:    2,
				serial:  0,
				command: Bytes::new(),
				width:   0,
				height:  0,
				opaque:  false,
				pixels:  Bytes::new(),
			},
			Reply::Exited { pane: 2, status: 130 },
			Reply::Layout { json: String::from("{}"), revision: 0 },
			Reply::Layout { json: String::from("{\"spaces\":[]}"), revision: 7 },
			Reply::Failed { pane: 2, error: String::from("no such file") },
			Reply::Dir {
				id:      3,
				root:    String::from("/home/me/src"),
				entries: vec![Entry { rel: String::from("a/b"), dir: true }, Entry {
					rel: String::from("ü.txt"),
					dir: false,
				}],
				done:    false,
				error:   None,
			},
			Reply::Dir {
				id:      4,
				root:    String::from("/nope"),
				entries: Vec::new(),
				done:    true,
				error:   Some(String::from("not a directory")),
			},
			Reply::Identity(chain.clone()),
			Reply::KeepOpen { pane: 2, on: true },
			Reply::PasswordInput { pane: 2, on: true },
			Reply::PasswordInput { pane: 2, on: false },
			Reply::Tmux { pane: 2, view: None },
			Reply::Tmux {
				pane: 2,
				view: Some(TmuxView {
					session:     String::from("main"),
					windows:     vec![TmuxWindow {
						id:     4,
						index:  1,
						name:   String::from("omp"),
						active: true,
						flags:  String::from("*Z"),
					}],
					cols:        120,
					rows:        40,
					status_rows: 1,
					status_top:  false,
					overlays:    vec![TmuxOverlay {
						pane:   9,
						col:    61,
						row:    0,
						cols:   59,
						rows:   39,
						active: true,
					}],
					mirrors:     vec![9, 12],
				}),
			},
			Reply::Inspect {
				id:      1,
				inspect: Inspect {
					layout:   Some(String::from("{\"spaces\":[]}")),
					panes:    vec![PaneInfo {
						pane:             2,
						program:          String::from("/bin/zsh"),
						args:             vec![String::from("-l")],
						cwd:              String::from("/tmp/ü"),
						cols:             80,
						rows:             24,
						width:            640,
						height:           480,
						exited:           Some(3),
						identity:         chain.clone(),
						keep_open:        true,
						title:            String::from("vim ü"),
						followed:         true,
						omp_session_file: Some(String::from("/tmp/s ü.jsonl")),
						quiet_ms:         1_500,
						working:          true,
					}],
					clients:  vec![
						ClientInfo {
							conn:     1,
							identity: Identity::local(),
							kind:     ClientKind::Window,
							since:    1_700_000_000_000,
							window:   Some(String::new()),
						},
						ClientInfo {
							conn:     2,
							identity: chain.clone(),
							kind:     ClientKind::Remote,
							since:    0,
							window:   Some(String::from("2")),
						},
					],
					revision: 41,
				},
			},
			Reply::Inspect {
				id:      2,
				inspect: Inspect { layout: None, panes: vec![], clients: vec![], revision: 0 },
			},
			Reply::LayoutSwapped { id: 3, swapped: true, revision: 42 },
			Reply::LayoutSwapped { id: 4, swapped: false, revision: u64::MAX },
			Reply::Put { id: 9 },
			Reply::Process {
				id:      3,
				process: ProcessInfo {
					pane:       2,
					child:      Some(Proc {
						pid:  100,
						name: String::from("zsh"),
						argv: vec![String::from("-zsh")],
						cwd:  Some(String::from("/home/me")),
					}),
					group:      Some(200),
					foreground: Some(Proc {
						pid:  200,
						name: String::from("sleep"),
						argv: vec![String::from("sleep"), String::from("30")],
						cwd:  None,
					}),
				},
			},
			Reply::Process {
				id:      4,
				process: ProcessInfo {
					pane:       2,
					child:      None,
					group:      None,
					foreground: None,
				},
			},
			Reply::Capture { id: 5, text: String::from("<pre>ü</pre>\n") },
			Reply::Waited { id: 6, status: Some(-9) },
			Reply::Waited { id: 7, status: None },
			Reply::Error { id: 8, error: String::from("no such pane") },
			Reply::Event(Event::ClientConnected(ClientInfo {
				conn:     3,
				identity: chain.clone(),
				kind:     ClientKind::Cli,
				since:    9,
				window:   Some(String::from("2")),
			})),
			Reply::Event(Event::ClientLeft(ClientInfo {
				conn:     3,
				identity: chain,
				kind:     ClientKind::Cli,
				since:    9,
				window:   None,
			})),
			Reply::Event(Event::PaneSpawned { pane: 2, by: 3 }),
			Reply::Event(Event::PaneResized { pane: 2, cols: 100, rows: 30 }),
			Reply::Event(Event::PaneClosed { pane: 2, by: 3 }),
			Reply::Event(Event::PaneExited { pane: 2, status: 1 }),
			Reply::Event(Event::LayoutChanged { by: 3 }),
			Reply::Event(Event::TitleChanged { pane: 2, title: String::from("ü") }),
			Reply::Event(Event::CwdChanged { pane: 2, cwd: String::new(), followed: false }),
			Reply::Event(Event::CwdChanged {
				pane:     2,
				cwd:      String::from("/srv"),
				followed: true,
			}),
			Reply::Event(Event::Bell { pane: 2 }),
			Reply::Browser { id: 9, json: String::from("{\"ok\":{}}") },
			Reply::BrowserCall { call: 1, json: String::new() },
			Reply::Plugins {
				id:      0,
				catalog: String::from("{\"blocks\":[\"ü\"]}"),
				plugin:  String::new(),
			},
			Reply::Plugins { id: 4, catalog: String::new(), plugin: String::from("hello") },
			Reply::LensView { pane: 2, block: 3, view: Some(String::from("{\"kind\":\"text\"}")) },
			Reply::LensView { pane: 2, block: 0, view: None },
			Reply::Effects { effects: String::from("[{\"copy\":\"ü\"}]") },
			Reply::Widgets { widgets: String::from("[{\"plugin\":\"ü\"}]") },
			Reply::OpenCall { call: 7, request: String::from("{\"target\":\"a\"}") },
			Reply::Open { id: 6, reply: String::from("{\"unrouted\":true}") },
			Reply::ControlCall { call: 8, line: String::from("click #ü") },
			Reply::Control { id: 4, reply: String::from("{\"ok\":false,\"error\":\"x\"}") },
			Reply::Relaunch,
			Reply::Restart { id: 5, windows: 2, failed: 1, kept: None },
			Reply::Restart { id: 5, windows: 0, failed: 0, kept: Some(String::from("ü")) },
			Reply::RestartFailed { error: String::from("cannot start ü") },
			Reply::Shutdown { id: 6, outcome: Stop::Stopping { programs: 4, working: 2 } },
			Reply::Shutdown { id: 6, outcome: Stop::Stopping { programs: 0, working: 0 } },
			Reply::Shutdown { id: 6, outcome: Stop::Confirm { programs: u32::MAX, working: 1 } },
			Reply::Shutdown { id: 6, outcome: Stop::Refused { reason: String::from("ü") } },
			Reply::Quit,
			Reply::Show(Show::Front),
			Reply::Show(Show::Toggle),
			Reply::Show(Show::Pane(7)),
			Reply::Show(Show::NewWindow),
			Reply::Show(Show::Window(String::from("ü2"))),
			Reply::Show(Show::Settings),
			Reply::Show(Show::Pairing),
			Reply::Show(Show::Quick),
			Reply::Shown { id: 7, window: true },
			Reply::Shown { id: 8, window: false },
			Reply::Attention(Summary { outdated: true, ..Summary::default() }),
		];
		for message in replies {
			let route = match &message {
				Reply::History { pane, .. } => Some(Route::History(*pane)),
				Reply::Snapshot { pane, .. }
				| Reply::Blob { pane, .. }
				| Reply::Image { pane, .. }
				| Reply::Output { pane, .. }
				| Reply::Exited { pane, .. }
				| Reply::Failed { pane, .. }
				| Reply::KeepOpen { pane, .. }
				| Reply::PasswordInput { pane, .. }
				| Reply::Tmux { pane, .. }
				| Reply::LensView { pane, .. }
				| Reply::Synced { pane, .. } => Some(Route::Pane(*pane)),
				_ => None,
			};
			assert_eq!(message.route(), route, "routing {message:?}");
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
		}
	}

	#[test]
	fn a_hello_written_by_hand_as_raw_protobuf_decodes() {
		// A script (omp) writes its hello without this crate: field 1 (the
		// hello message) holding version 12 (field 1) and kind CLI (field 3).
		let hello = Bytes::from_static(&[0x0a, 0x04, 0x08, 0x0c, 0x18, 0x02]);
		assert_eq!(
			Request::decode(hello),
			Ok(Request::Hello {
				version:  12,
				identity: None,
				kind:     ClientKind::Cli,
				window:   String::new(),
				fresh:    false,
			})
		);
	}

	#[test]
	fn files_tree_messages_round_trip_with_their_session_and_are_not_pane_scoped() {
		use std::path::PathBuf;

		use stencil_files::{
			listing::{Flags, Kind, Listing},
			ops::{Op, Outcome, UndoRecord},
			proto::{self as fs, Change, Opts, Prio},
		};
		let requests = [
			fs::Request::Open {
				root: PathBuf::from("/srv/ü"),
				opts: Opts { hidden: false, search_ignored: true },
			},
			fs::Request::List { dir: b"src/a b".to_vec(), prio: Prio::Prefetch },
			fs::Request::Filter { generation: 7, query: String::from("mod rs") },
			fs::Request::Op {
				id:     3,
				change: Change::Run(Op::Rename {
					from: PathBuf::from("/a/x"),
					to:   PathBuf::from("/a/y"),
				}),
			},
			fs::Request::Shown(false),
			fs::Request::Close,
		];
		for (id, request) in (u64::MAX - 10..).zip(requests) {
			let message = Request::Fs { id, request };
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
		}
		let mut listing = Listing::with_capacity(2);
		listing.push(b"src", Kind::Dir, Flags::default());
		listing.push(b".env", Kind::File, Flags(Flags::HIDDEN | Flags::IGNORED));
		let events = [
			fs::Event::Opened {
				root:  PathBuf::from("/home/me"),
				repo:  Some(PathBuf::from("/home/me")),
				error: None,
			},
			fs::Event::Opened {
				root:  PathBuf::from("/x"),
				repo:  None,
				error: Some(String::from("gone")),
			},
			fs::Event::Listed { dir: Vec::new(), listing: listing.clone() },
			fs::Event::Delta {
				dir:     b"src".to_vec(),
				added:   listing,
				removed: vec![(b"old".to_vec(), true)],
			},
			fs::Event::OpDone {
				id:      3,
				outcome: Outcome {
					record:  Some(UndoRecord::Renamed {
						from: PathBuf::from("/a/x"),
						to:   PathBuf::from("/a/y"),
					}),
					done:    vec![PathBuf::from("/a/y")],
					errors:  Vec::new(),
					touched: vec![PathBuf::from("/a")],
				},
			},
			fs::Event::Live(false),
		];
		for (id, event) in (1..).zip(events) {
			let message = Reply::Fs { id, event };
			assert_eq!(message.route(), None, "control traffic: {message:?}");
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
		}
		// An inner message that doesn't decode spoils the frame.
		let spoiled = pb::Reply {
			kind: Some(reply::Kind::Fs(reply::Fs { id: 1, event: Bytes::from_static(&[0xff]) })),
		};
		assert_eq!(Reply::decode(spoiled.encode_to_vec().into()), Err(DecodeError::Malformed));
	}

	#[test]
	fn git_and_process_messages_round_trip_as_control_traffic() {
		let jsons = [String::new(), String::from("{\"Close\":null,\"ü\":1}")];
		for (id, json) in [0, u64::MAX].into_iter().zip(jsons) {
			let message = Request::Git { id, json: json.clone() };
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
			let message = Request::Procs { id, json: json.clone() };
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
			let message = Reply::Git { id, json: json.clone() };
			assert_eq!(message.route(), None);
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
			let message = Request::Profile { id, json: json.clone() };
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
			let message = Reply::Profile { id, json: json.clone() };
			assert_eq!(message.route(), None);
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
			let message = Reply::Procs { id, json };
			assert_eq!(message.route(), None);
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
		}
	}

	#[test]
	fn omp_messages_round_trip_as_control_traffic() {
		use crate::daemon::omp::{OmpFailure, OmpReply, OmpRequest};
		let requests = [
			OmpRequest::Post {
				ticket:     7,
				path:       String::from("/v1/chat/completions"),
				body:       serde_json::json!({ "model": "@smol", "messages": [] }),
				timeout_ms: 60_000,
			},
			OmpRequest::Cancel { ticket: 7 },
			OmpRequest::Agent(stencil_carly::remote::Request::History),
			OmpRequest::Close,
		];
		for (id, request) in (0..).zip(requests) {
			let json = serde_json::to_string(&request).unwrap();
			assert_eq!(serde_json::from_str::<OmpRequest>(&json).unwrap(), request);
			let message = Request::Omp { id, json };
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
		}
		let results = [
			Ok(serde_json::json!({ "choices": [] })),
			Err(OmpFailure::Missing),
			Err(OmpFailure::Start(String::from("denied"))),
			Err(OmpFailure::Exited(String::from("killed"))),
			Err(OmpFailure::Timeout { ms: 5 }),
			Err(OmpFailure::Status { status: 429, message: String::from("slow down") }),
			Err(OmpFailure::Lost),
			Err(OmpFailure::Refused(String::from("too many"))),
		];
		for (ticket, result) in (0..).zip(results) {
			let reply = OmpReply::Posted { ticket, result };
			let json = serde_json::to_string(&reply).unwrap();
			assert_eq!(serde_json::from_str::<OmpReply>(&json).unwrap(), reply);
			let message = Reply::Omp { id: u64::MAX, json };
			assert_eq!(message.route(), None);
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
		}
	}

	#[test]
	fn notebook_messages_round_trip_as_control_traffic() {
		use crate::daemon::notebook::{NotebookReply, NotebookRequest};
		let request = NotebookRequest::Attach { block: 3, nonce: 9, seq: Some(4) };
		let json = serde_json::to_string(&request).unwrap();
		let message = Request::Notebook { id: 2, json };
		assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
		let json = serde_json::to_string(&NotebookReply::Attached { running: None }).unwrap();
		let message = Reply::Notebook { id: u64::MAX, json };
		assert_eq!(message.route(), None);
		assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
	}

	#[test]
	fn sqlite_messages_round_trip_as_control_traffic() {
		use crate::daemon::sqlite::{SqliteReply, SqliteRequest};
		let request = SqliteRequest::Resume { nonce: 9, block: 3, seen: 4 };
		let json = serde_json::to_string(&request).unwrap();
		let message = Request::Sqlite { id: 2, json };
		assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
		let json = serde_json::to_string(&SqliteReply::Resumed { ticket: 5 }).unwrap();
		let message = Reply::Sqlite { id: u64::MAX, json };
		assert_eq!(message.route(), None);
		assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
	}

	#[test]
	fn screen_messages_round_trip_with_their_session_on_a_stream_of_their_own() {
		use stencil_screen::{
			Buttons, Display, Failure, FailureKind, Mods as ScreenMods, Os, Rect,
			keys::Code,
			proto::{self as screen, Cursor, Open, Tile, TileData},
		};
		let requests = [
			screen::Request::Open(Open {
				display: Some(String::from("DP-1")),
				fit:     Some([800, 600]),
				lossy:   true,
				session: Some(std::iter::once(("WAYLAND_DISPLAY", "wayland-1")).collect()),
			}),
			screen::Request::Open(Open::default()),
			screen::Request::Fit(None),
			screen::Request::Ack(u64::MAX),
			screen::Request::Pointer {
				x:       1.5,
				y:       -2.0,
				buttons: Buttons(5),
				mods:    ScreenMods::SHIFT,
			},
			screen::Request::Wheel {
				x:     3.0,
				y:     4.0,
				dx:    0.0,
				dy:    -1.0,
				lines: true,
				mods:  ScreenMods::NONE,
			},
			screen::Request::Key { code: Code::LEFT_META, down: true, mods: ScreenMods::META },
			screen::Request::Text(String::from("ü")),
			screen::Request::Clipboard(String::new()),
			screen::Request::Release,
			screen::Request::Close,
		];
		for (id, request) in (u64::MAX - 20..).zip(requests) {
			let closes = request == screen::Request::Close;
			let message = Request::Screen { id, request };
			assert_eq!(message.closes_screen(), closes.then_some(id), "{message:?}");
			assert_eq!(Request::decode(Bytes::from(message.encode())), Ok(message));
		}
		let display = Display {
			id:      String::from("1"),
			name:    String::from("Built-in"),
			width:   3024,
			height:  1964,
			scale:   2.0,
			primary: true,
		};
		let events = [
			screen::Event::Host {
				os:       Os::Linux,
				displays: vec![display.clone(), Display::default()],
			},
			screen::Event::Started { display, width: 1512, height: 982 },
			screen::Event::Frame {
				seq:   1,
				tiles: vec![
					Tile {
						rect: Rect { x: 0, y: 0, width: 64, height: 64 },
						data: TileData::Solid(Rgb8([1, 2, 3])),
					},
					Tile {
						rect: Rect { x: 64, y: 0, width: 2, height: 1 },
						data: TileData::Lz4(vec![0, 1, 2]),
					},
					Tile {
						rect: Rect { x: 0, y: 64, width: 8, height: 8 },
						data: TileData::Jpeg(vec![0xff, 0xd8]),
					},
				],
			},
			screen::Event::Cursor(Some(Cursor {
				width:   1,
				height:  1,
				hotspot: [0, 0],
				rgba:    vec![0, 0, 0, 255],
			})),
			screen::Event::Cursor(None),
			screen::Event::CursorAt { x: 10.25, y: 0.0 },
			screen::Event::Clipboard(String::from("ü")),
			screen::Event::Input(Some(Failure::new(FailureKind::InputPermission, "Accessibility"))),
			screen::Event::Input(None),
			screen::Event::Failed(Failure::new(FailureKind::Other, "Too many screens open")),
		];
		for (id, event) in (1..).zip(events) {
			let message = Reply::Screen { id, event };
			assert_eq!(message.route(), Some(Route::Screen(id)), "{message:?}");
			assert_eq!(Reply::decode(Bytes::from(message.encode())), Ok(message));
		}
		// An inner message that doesn't decode spoils the frame.
		let mut inner = Vec::new();
		screen::Event::Cursor(None).encode(&mut inner);
		inner.push(0);
		let spoiled = pb::Reply {
			kind: Some(reply::Kind::Screen(reply::Screen { id: 1, event: Bytes::from(inner) })),
		};
		assert_eq!(Reply::decode(spoiled.encode_to_vec().into()), Err(DecodeError::Malformed));
	}

	#[test]
	fn unknown_kinds_and_values_are_a_newer_peers_and_garbage_is_malformed() {
		let none = pb::Request { kind: None };
		assert_eq!(Request::decode(none.encode_to_vec().into()), Err(DecodeError::Unknown));
		assert_eq!(
			Reply::decode(pb::Reply { kind: None }.encode_to_vec().into()),
			Err(DecodeError::Unknown)
		);
		let newer = pb::Request {
			kind: Some(request::Kind::Hello(request::Hello {
				version:  VERSION + 1,
				identity: None,
				kind:     99,
				window:   String::new(),
				fresh:    false,
			})),
		};
		assert_eq!(Request::decode(newer.encode_to_vec().into()), Err(DecodeError::Unknown));
		// Unspecified where a value is required: the sender is broken.
		let unspecified = pb::Request {
			kind: Some(request::Kind::Capture(request::Capture {
				id:         1,
				pane:       2,
				format:     0,
				scrollback: false,
				surfaces:   false,
			})),
		};
		assert_eq!(Request::decode(unspecified.encode_to_vec().into()), Err(DecodeError::Malformed));
		// A size past `u16`.
		let wide = pb::Request {
			kind: Some(request::Kind::Resize(request::Resize {
				pane:   1,
				cols:   1 << 16,
				rows:   24,
				width:  0,
				height: 0,
			})),
		};
		assert_eq!(Request::decode(wide.encode_to_vec().into()), Err(DecodeError::Malformed));
		// Not protobuf at all.
		assert_eq!(
			Request::decode(Bytes::from_static(&[0xff, 0xff, 0xff, 0xff])),
			Err(DecodeError::Malformed)
		);
		assert_eq!(
			Reply::decode(Bytes::from_static(&[0xff, 0xff, 0xff, 0xff])),
			Err(DecodeError::Malformed)
		);
		let huge = u32::try_from(MAX_FRAME + 1).expect("fits").to_le_bytes();
		assert!(read_frame(&mut huge.as_slice()).is_err());
	}

	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn shared_image_frames_match_prost_and_their_limit_includes_both_prefixes() {
		let bytes = Bytes::from(vec![0xaa; 1 << 15]);
		for size in [0, 1, 127, 128, bytes.len()] {
			let body = bytes.slice(..size);
			for reply in [
				Reply::Image {
					pane:    7,
					serial:  u64::MAX,
					command: Bytes::from_static(b"a=T,f=32"),
					width:   256,
					height:  32,
					opaque:  true,
					pixels:  body.clone(),
				},
				Reply::Blob {
					pane:  7,
					id:    String::from("blob"),
					mime:  String::from("image/png"),
					bytes: body,
				},
			] {
				let expected = reply.frame().unwrap();
				let len = expected.len();
				assert!(reply.shared_frame(len - 1).unwrap().is_none());
				let frame = reply.shared_frame(len).unwrap().unwrap();
				assert_eq!(frame.len(), len);
				assert_eq!(frame.into_bytes(), expected);
			}
		}
	}

	#[test]
	fn a_built_frame_is_its_length_then_the_payload_and_reads_back_whole() {
		// Larger than one socket read, as an image upload's output batch is.
		let reply = Reply::Output {
			pane:   3,
			bytes:  Bytes::from(vec![0x5a; 3 << 20]),
			seq:    1,
			credit: 0,
		};
		let frame = reply.frame().expect("frame");
		let payload = reply.encode();
		assert_eq!(frame.len(), payload.len() + 4, "one exactly sized allocation");
		assert_eq!(frame[..4], u32::try_from(payload.len()).expect("fits").to_le_bytes());
		assert_eq!(frame[4..], payload[..]);
		let mut stream = frame.as_ref();
		let read = read_frame(&mut stream).expect("read");
		assert!(stream.is_empty(), "exactly one frame consumed");
		assert_eq!(Reply::decode(Bytes::from(read)), Ok(reply));
		// A frame cut short is an error, not a short payload.
		assert_eq!(
			read_frame(&mut &frame[..frame.len() - 1])
				.map(|_| ())
				.map_err(|e| e.kind()),
			Err(io::ErrorKind::UnexpectedEof)
		);
	}

	#[test]
	fn empty_missing_or_oversized_identity_chains_are_malformed() {
		let empty = pb::Reply { kind: Some(reply::Kind::Identity(pb::Identity { hops: vec![] })) };
		assert_eq!(Reply::decode(empty.encode_to_vec().into()), Err(DecodeError::Malformed));
		let long = Identity { hops: vec![Identity::local().hops[0].clone(); MAX_HOPS + 1] };
		assert_eq!(Reply::decode(Reply::Identity(long).encode().into()), Err(DecodeError::Malformed));
		let missing = pb::Reply {
			kind: Some(reply::Kind::Welcome(reply::Welcome {
				ids:        1,
				layout:     None,
				panes:      0,
				identity:   None,
				conn:       1,
				build:      None,
				version:    VERSION,
				plugins:    None,
				window:     None,
				cpus:       None,
				memory_mib: None,
			})),
		};
		assert_eq!(Reply::decode(missing.encode_to_vec().into()), Err(DecodeError::Malformed));
	}

	#[test]
	fn a_push_grant_without_its_grant_or_with_a_key_of_another_size_is_malformed() {
		let said = |grant: Option<pb::PushGrant>| {
			let kind = request::Kind::PushGrant(request::PushGrant { id: 1, grant });
			Request::decode(pb::Request { kind: Some(kind) }.encode_to_vec().into())
		};
		let keyed =
			|len: usize| pb::PushGrant { key: Bytes::from(vec![7; len]), ..pb::PushGrant::default() };
		assert_eq!(said(None), Err(DecodeError::Malformed));
		assert_eq!(said(Some(keyed(31))), Err(DecodeError::Malformed));
		assert_eq!(said(Some(keyed(33))), Err(DecodeError::Malformed));
		assert!(
			matches!(said(Some(keyed(32))), Ok(Request::PushGrant { grant, .. }) if grant.key == [7; 32])
		);
	}

	#[test]
	fn a_grant_from_a_phone_before_activities_asks_for_none() {
		let asked = pb::PushGrant {
			key: Bytes::from(vec![7; 32]),
			needs: true,
			activity: true,
			..pb::PushGrant::default()
		};
		let newer = asked.encode_to_vec();
		// Field 8, a varint: what a phone before level 51 never writes.
		let older = newer
			.strip_suffix(&[0x40, 1])
			.expect("the activity field comes last");
		let read = |bytes: &[u8]| {
			PushGrant::try_from(pb::PushGrant::decode(bytes).expect("a grant")).expect("well-formed")
		};
		assert!(read(&newer).activity && read(&newer).needs);
		assert!(!read(older).activity && read(older).needs);
	}

	#[test]
	fn themes_round_trip_and_a_spawn_without_one_takes_the_daemons() {
		let theme = theme();
		let back = Theme::try_from(pb::Theme::from(&theme)).expect("decodes");
		assert_eq!(back, theme);
		assert_eq!(Theme::try_from(pb::Theme::from(&Theme::default())), Ok(Theme::default()));
		let short = pb::Theme { palette: Bytes::from_static(b"short"), ..pb::Theme::from(&theme) };
		assert_eq!(Theme::try_from(short), Err(DecodeError::Malformed));
		let spawn = pb::Spawn { pane: 1, theme: None, ..Default::default() };
		assert_eq!(Spawn::try_from(spawn).map(|s| s.theme), Ok(None));
	}

	#[test]
	fn prompt_messages_round_trip_and_ride_their_panes_stream() {
		let layout = Layout { left: vec![String::from("dir"), String::from("vcs")], right: vec![] };
		let mut config = PromptConfig { style: PromptStyle::Rainbow, ..PromptConfig::default() };
		config.parts.layout = Some(layout);
		config.parts.collapse = false;
		config.parts.char =
			Some(stencil_term::prompt_bar::design::PromptChar::custom("λ").expect("a glyph"));
		let ended = Request::PromptPreview(None);
		assert_eq!(Request::decode(Bytes::from(ended.encode())), Ok(ended));
		for config in [config, PromptConfig::default()] {
			let request = Request::PromptConfig(config.clone());
			assert_eq!(Request::decode(Bytes::from(request.encode())), Ok(request));
			let preview = Request::PromptPreview(Some(config.clone()));
			assert_eq!(Request::decode(Bytes::from(preview.encode())), Ok(preview));
			let reply = Reply::PromptConfig { pane: 4, config };
			assert_eq!(reply.route(), Some(Route::Pane(4)));
			assert_eq!(Reply::decode(Bytes::from(reply.encode())), Ok(reply));
		}
		let mut values = Values { cwd: String::from("/srv/ü"), ..Values::default() };
		values.extra.insert(String::from("kubecontext"), vec![
			stencil_term::prompt_bar::model::Generic {
				content: String::from("prod"),
				..Default::default()
			},
		]);
		for values in [values, Values::default()] {
			let reply = Reply::PromptValues { pane: 7, values: Arc::new(values) };
			assert_eq!(reply.route(), Some(Route::Pane(7)));
			assert_eq!(Reply::decode(Bytes::from(reply.encode())), Ok(reply));
		}
	}

	#[test]
	fn a_newer_peers_prompt_config_reads_as_the_presets_where_unknown_and_broken_json_is_malformed()
	{
		// A style, a part's value and a field this build does not know; and
		// nothing said of collapsing: past bars do.
		let newer = pb::Request {
			kind: Some(request::Kind::PromptConfig(request::PromptConfig {
				json: String::from(
					r#"{"style":"future","parts":{"layout":{"left":["dir"]},"frame":"hexagon","glow":1}}"#,
				),
			})),
		};
		let Ok(Request::PromptConfig(config)) = Request::decode(newer.encode_to_vec().into()) else {
			panic!("decodes");
		};
		assert_eq!(config.style, PromptStyle::Tern, "an unknown preset is tern");
		let layout = Layout { left: vec![String::from("dir")], right: vec![] };
		assert_eq!(config.parts.layout, Some(layout));
		assert_eq!(config.parts.frame, None, "an unknown part value is the preset's");
		assert!(config.parts.collapse);
		let broken = pb::Reply {
			kind: Some(reply::Kind::PromptValues(reply::PromptValues {
				pane:   1,
				values: String::from("{not json"),
			})),
		};
		assert_eq!(Reply::decode(broken.encode_to_vec().into()), Err(DecodeError::Malformed));
	}

	#[test]
	fn an_unknown_prompt_style_is_the_default_one() {
		let spawn = pb::Spawn { prompt: Some(String::from("nope")), ..Default::default() };
		assert_eq!(Spawn::try_from(spawn).map(|s| s.prompt), Ok(Some(PromptStyle::default())));
		let spawn = pb::Spawn { prompt: None, ..Default::default() };
		assert_eq!(Spawn::try_from(spawn).map(|s| s.prompt), Ok(None));
	}

	/// A saved pane with every field set.
	fn pane(pane: u64, keep_open: bool, prompt: Option<PromptStyle>) -> PaneState {
		PaneState {
			pane,
			program: String::from("/bin/zsh"),
			args: vec![String::from("-l"), String::from("-c"), String::from("omp")],
			omp_session_file: (pane == 2).then(|| String::from("/tmp/a b.jsonl")),
			omp_restore: pane == 2,
			acp_session: (pane == 3).then(|| String::from("claude:abc")),
			command: (pane == 1).then(|| String::from("claude --model opus")),
			cut_off: pane == 1,
			cwd: String::from("/tmp"),
			width: 640,
			height: 480,
			identity: chain(),
			cols: 80,
			rows: 24,
			exited: (pane == 3).then_some(0),
			keep_open,
			prompt,
			screen: Bytes::from_static(b"\x1b[Hx"),
			history: if pane == 1 {
				Bytes::from_static(b"old\r\n")
			} else {
				Bytes::new()
			},
			plugin: (pane == 2).then(|| PluginLaunch {
				kind:  String::from("notes.pad"),
				args:  vec![String::from("a")],
				state: Some(String::from("{\"text\":\"ü\"}")),
			}),
			limits: (pane == 1).then_some(TabLimits {
				tab:    4,
				limits: Limits { cpus: NonZeroU16::new(2), memory_mib: None },
			}),
		}
	}

	/// A state with two window structures and three panes.
	fn state() -> State {
		State {
			next_block: 3 << 32,
			layouts:    BTreeMap::from([
				(String::new(), String::from("{\"spaces\":[1]}")),
				(String::from("2"), String::from("{\"spaces\":[2]}")),
			]),
			theme:      theme(),
			surfaces:   Some(SurfaceEnv {
				lenses: true,
				dark: true,
				// What a state file of the previous encoding reads as.
				fold_lines: NonZeroU32::new(profile::FOLD_OUTPUT_LINES),
				..SurfaceEnv::default()
			}),
			panes:      vec![
				pane(1, true, None),
				pane(2, false, Some(PromptStyle::Imported)),
				pane(3, false, Some(PromptStyle::Starship)),
			],
		}
	}

	/// `state` as a build before the log wrote its state file.
	fn tds8(state: &State) -> Vec<u8> {
		[&STATE_MAGIC[..], &pb::State::from(state).encode_to_vec()].concat()
	}

	#[test]
	fn a_state_file_a_build_before_the_log_wrote_reads() {
		let state = state();
		let bytes = tds8(&state);
		assert!(bytes.len() <= state.size() + 64, "{} within {}", bytes.len(), state.size());
		assert_eq!(State::decode(&bytes), Ok(state));
		let bare = State {
			next_block: 1,
			layouts:    BTreeMap::new(),
			theme:      Theme::default(),
			surfaces:   None,
			panes:      Vec::new(),
		};
		assert_eq!(State::decode(&tds8(&bare)), Ok(bare));
		assert_eq!(State::decode(b"TDS6\0\0\0\0"), Err(DecodeError::Malformed));
		assert_eq!(State::decode(b"TDS8\xff\xff"), Err(DecodeError::Malformed));
		assert_eq!(State::decode(b""), Err(DecodeError::Malformed));
	}

	#[test]
	fn a_handoff_file_round_trips() {
		let handoff = Handoff {
			state:      state(),
			panes:      vec![
				HandoffPane { pane: 1, master: 9, pid: 4242, window: String::new() },
				HandoffPane { pane: 2, master: 12, pid: 4243, window: String::from("2") },
			],
			listener:   5,
			lock:       4,
			scrollback: 200_000,
			open_files: Some(256),
			children:   vec![
				HandoffChild {
					plugin:      String::from("sup"),
					pid:         4250,
					stdout:      Some(14),
					stderr:      Some(15),
					timeout_ms:  Some(1500),
					stdout_tail: Bytes::from_static(b"so far\n"),
					stderr_tail: Bytes::new(),
					status:      None,
					timed_out:   false,
				},
				HandoffChild {
					plugin:      String::from("sup"),
					pid:         4251,
					stdout:      None,
					stderr:      None,
					timeout_ms:  None,
					stdout_tail: Bytes::from_static(b"done\n"),
					stderr_tail: Bytes::from_static(b"warn\n"),
					status:      Some(-1),
					timed_out:   true,
				},
			],
		};
		let bytes = handoff.encode();
		assert_eq!(&bytes[..4], b"TDH1");
		assert_eq!(Handoff::decode(&bytes), Ok(handoff));
		// A state file is no handoff.
		assert_eq!(Handoff::decode(&tds8(&state())), Err(DecodeError::Malformed));
		assert_eq!(Handoff::decode(b"TDH1\xff\xff"), Err(DecodeError::Malformed));
	}

	/// The hand-rolled encoding the pre-protobuf daemon wrote its state
	/// file in: little-endian integers, length-prefixed strings, presence
	/// bytes.
	struct V7(Vec<u8>);

	impl V7 {
		fn u8(&mut self, v: u8) {
			self.0.push(v);
		}

		fn u16(&mut self, v: u16) {
			self.0.extend_from_slice(&v.to_le_bytes());
		}

		fn u32(&mut self, v: u32) {
			self.0.extend_from_slice(&v.to_le_bytes());
		}

		fn u64(&mut self, v: u64) {
			self.0.extend_from_slice(&v.to_le_bytes());
		}

		fn bytes(&mut self, v: &[u8]) {
			self.u32(u32::try_from(v.len()).expect("short"));
			self.0.extend_from_slice(v);
		}

		fn str(&mut self, v: &str) {
			self.bytes(v.as_bytes());
		}

		fn opt<T>(&mut self, v: Option<T>, put: impl FnOnce(&mut Self, T)) {
			match v {
				Some(v) => {
					self.u8(1);
					put(self, v);
				},
				None => self.u8(0),
			}
		}

		fn rgb(&mut self, c: Rgb8) {
			self.0.extend_from_slice(&c.0);
		}

		fn theme(&mut self, theme: &Theme) {
			let mut t = Self(Vec::new());
			for &c in &theme.palette {
				t.rgb(c);
			}
			t.rgb(theme.foreground);
			t.rgb(theme.background);
			for c in [
				theme.cursor,
				theme.cursor_text,
				theme.selection_foreground,
				theme.selection_background,
			] {
				t.opt(c, Self::rgb);
			}
			self.bytes(&t.0);
		}

		fn identity(&mut self, identity: &Identity) {
			self.u32(u32::try_from(identity.hops.len()).expect("short"));
			for hop in &identity.hops {
				self.str(&hop.principal);
				self.u8(match hop.method {
					Method::Local => 0,
					Method::SshKey => 1,
					Method::Tailscale => 2,
				});
				self.str(&hop.from);
				self.str(&hop.host);
				self.str(&hop.user);
			}
		}

		fn nested(&mut self, put: impl FnOnce(&mut Self)) {
			let mut inner = Self(Vec::new());
			put(&mut inner);
			self.bytes(&inner.0);
		}

		fn state(state: &State) -> Vec<u8> {
			let mut e = Self(b"TDS7".to_vec());
			e.u64(state.next_block);
			e.u32(u32::try_from(state.layouts.len()).expect("short"));
			for (window, layout) in &state.layouts {
				e.str(window);
				e.str(layout);
			}
			e.theme(&state.theme);
			e.opt(state.surfaces, |e, s| {
				e.u8(
					u8::from(s.enabled)
						| u8::from(s.dark) << 1
						| u8::from(s.reduce_motion) << 2
						| u8::from(s.lenses) << 3
						| u8::from(s.complete) << 4,
				);
			});
			e.u32(u32::try_from(state.panes.len()).expect("short"));
			for p in &state.panes {
				e.str(&p.program);
				e.str(&p.cwd);
				e.u16(p.width);
				e.u16(p.height);
				e.identity(&p.identity);
				e.opt(p.prompt, |e, style| e.str(style.name()));
				e.u32(u32::try_from(p.args.len()).expect("short"));
				for arg in &p.args {
					e.str(arg);
				}
				e.opt(p.omp_session_file.as_deref(), Self::str);
				e.nested(|e| {
					e.u8(2);
					e.u64(p.pane);
					e.u16(p.cols);
					e.u16(p.rows);
					e.opt(p.exited, |e, status| e.0.extend_from_slice(&status.to_le_bytes()));
					e.u8(u8::from(p.keep_open));
					e.bytes(&p.screen);
				});
				e.nested(|e| {
					e.u8(3);
					e.u64(p.pane);
					e.u16(p.cols);
					e.bytes(&p.history);
				});
			}
			e.0
		}
	}

	#[test]
	fn a_state_file_of_the_previous_encoding_still_reads() {
		// That encoding predates plugin panes, ACP chats, tab limits,
		// `--restore` and the commands shells ran or that were cut off.
		let mut state = state();
		for pane in &mut state.panes {
			pane.plugin = None;
			pane.acp_session = None;
			pane.command = None;
			pane.cut_off = false;
			pane.limits = None;
			pane.omp_restore = false;
		}
		let v7 = V7::state(&state);
		assert_eq!(State::decode(&v7), Ok(state.clone()));
		// Without surfaces, with an empty theme (what a daemon that never
		// heard a theme wrote): the defaults.
		let bare = State { theme: Theme::default(), surfaces: None, ..state.clone() };
		let mut v7 = V7::state(&bare);
		let theme_at = 4
			+ 8
			+ 4
			+ bare
				.layouts
				.iter()
				.map(|(k, v)| 8 + k.len() + v.len())
				.sum::<usize>();
		let theme_len = 3 * 256 + 6 + 4 * 4;
		v7.splice(theme_at..theme_at + 4 + theme_len, 0u32.to_le_bytes());
		assert_eq!(State::decode(&v7), Ok(bare));
		// Truncated or trailing bytes are malformed, as they were.
		let v7 = V7::state(&state);
		assert_eq!(State::decode(&v7[..v7.len() - 1]), Err(DecodeError::Malformed));
		let mut longer = v7;
		longer.push(0);
		assert_eq!(State::decode(&longer), Err(DecodeError::Malformed));
	}

	#[test]
	fn combos_name_the_key_and_its_modifiers() {
		let combo = |s: &str| parse_combo(s).map(|(key, mods)| (key, mods.bits()));
		assert_eq!(combo("Up"), Some((String::from("Up"), 0)));
		assert_eq!(combo("ctrl+c"), Some((String::from("c"), Mods::CTRL.bits())));
		assert_eq!(combo("A"), Some((String::from("a"), Mods::SHIFT.bits())));
		let both = (Mods::SUPER | Mods::SHIFT).bits();
		assert_eq!(combo("Meta+Shift+F12"), Some((String::from("F12"), both)));
		assert_eq!(combo("Ctrl++"), Some((String::from("+"), Mods::CTRL.bits())));
		assert_eq!(combo("Hyperdrive+x"), None);
		assert_eq!(combo("Nope"), None);
		assert_eq!(key_named("ArrowUp"), Some(Key::Up));
		assert_eq!(key_named("f35"), Some(Key::F(35)));
		assert_eq!(key_named("f36"), None);
		assert_eq!(Events::named("pane_exited"), Some(Events::PANE_EXITED));
		assert!(Events::named("all").is_some_and(|all| all.contains(Events::BELL)));
	}

	#[test]
	fn inspect_json_embeds_the_structure_as_json() {
		let inspect = Inspect {
			layout:   Some(String::from("{\"spaces\":[1]}")),
			panes:    Vec::new(),
			clients:  Vec::new(),
			revision: 1,
		};
		let json = serde_json::to_value(&inspect).expect("serializes");
		assert_eq!(json["layout"]["spaces"][0], 1);
		let event =
			serde_json::to_value(Event::PaneExited { pane: 4, status: 2 }).expect("serializes");
		assert_eq!(event, serde_json::json!({"event": "pane_exited", "pane": 4, "status": 2}));
	}
}
