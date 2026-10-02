//! The daemon's wire format: length-prefixed binary frames (see the
//! [module docs](super) for the conversation).
//!
//! A frame is a little-endian `u32` payload length, then the payload: a tag
//! byte naming the message and its fields in order. Integers are
//! little-endian; byte strings and UTF-8 strings are a `u32` length and the
//! bytes; an optional value is a `0`/`1` byte, then the value when present;
//! a string list is a `u32` count and the strings. The daemon's state file
//! ([`State`]) uses the same encoding and nests the reply payloads a
//! welcome sends.

use std::{
	collections::BTreeMap,
	io::{self, Read, Write},
};

use serde::{Serialize, Serializer};
use stencil_color::Rgb8;
use stencil_term::{
	CaptureFormat, Key, Mods, MouseAction, MouseButton, PromptStyle, SurfaceEnv, Theme,
};

use super::identity::{Hop, Identity, Method};
use crate::browse::Entry;

/// The protocol version a window and the daemon must share (11: the
/// scrollback cap, [`Request::Scrollback`], which an older daemon reads as
/// malformed).
pub const VERSION: u32 = 11;

/// The prefix of every [`version_refusal`].
const REFUSAL: &str = "the session daemon speaks protocol ";

/// The refusal a daemon sends a client speaking another protocol. Its text
/// is part of the protocol: every daemon since protocol 2 sends exactly
/// this, and [`refused_protocol`] reads it back.
pub fn version_refusal(daemon: u32, client: u32) -> String {
	format!("{REFUSAL}{daemon}, this window {client}")
}

/// The protocol a daemon named in a [`version_refusal`]; `None` for any
/// other refusal.
pub fn refused_protocol(reason: &str) -> Option<u32> {
	let (daemon, rest) = reason.strip_prefix(REFUSAL)?.split_once(',')?;
	rest
		.starts_with(" this window ")
		.then(|| daemon.parse().ok())
		.flatten()
}

/// The largest frame either side accepts (a snapshot of a huge scrollback
/// fits well within it).
pub const MAX_FRAME: usize = 256 << 20;

/// What a window asks the daemon (not `Eq`: [`Request::Screen`] input
/// carries coordinates as floats).
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
	/// The first message: the window's protocol version.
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
		/// A hello with a key encodes it after an explicit kind byte, so a
		/// daemon from before window keys reads it as malformed: only the
		/// first window's hello stays the version-2 layout older daemons
		/// refuse by version.
		window:   String,
	},
	/// Start a program in a new pane.
	Spawn(Spawn),
	/// Input for pane `pane`'s program.
	Input {
		/// The pane.
		pane:  u64,
		/// Bytes to write.
		bytes: Vec<u8>,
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
	/// redraw (tag 43): the clear reaches every window as
	/// [`Reply::Output`], after the output before it.
	Clear {
		/// The pane.
		pane: u64,
	},
	/// The sessions, tabs and splits as the window now has them (opaque to
	/// the daemon but for its `panes` ids, JSON): kept as the structure of
	/// the sender's window key and relayed to that key's other windows.
	Layout(String),
	/// Programs should get these colors ([`encode_theme`]).
	Theme(Vec<u8>),
	/// The window gained focus: sizes follow it from now on.
	Focus,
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
	/// setting and the window's appearance.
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
		pane: u64,
		/// The text.
		text: String,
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
	/// A message for the Files tree session `id` of this client (tag 21):
	/// the first starts the session's engine on the daemon's machine,
	/// [`stencil_files::proto::Request::Close`] ends it. Tags 22–27 stay
	/// reserved for the Files tree.
	Fs {
		/// The session (the client allocates it).
		id:      u64,
		/// What the engine is asked.
		request: stencil_files::proto::Request,
	},
	/// A file message for the daemon's file hub (tags 28–39).
	File(crate::files::wire::Request),
	/// A browser automation op for a window's browser block (tag 40; from a
	/// [`ClientKind::Cli`] client only): the daemon relays `json` to a local
	/// window as [`Reply::BrowserCall`] and its answer back as
	/// [`Reply::Browser`] carrying `id`.
	Browser {
		/// The client's id for the answer.
		id:   u64,
		/// The op (JSON, `{"op": …}`; see the daemon module docs).
		json: String,
	},
	/// A window's answer to [`Reply::BrowserCall`] `call` (tag 41).
	BrowserAnswer {
		/// The daemon's call id.
		call: u64,
		/// The answer (JSON, `{"ok": …}` or `{"error": {"kind", "message"}}`).
		json: String,
	},
	/// This window runs browser ops (tag 42, right after its hello): only
	/// windows that said so get [`Reply::BrowserCall`]s.
	Browsers,
	/// Stop the daemon as a stop signal would (tag 44): every program ends
	/// and the state stays for the next daemon to restore. Only a local
	/// window may: a window restarting an older build's daemon.
	Stop,
	/// A message for screen sharing session `id` of this client (tag 45):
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
	/// later too (tag 46; the `scrollback_lines` setting): a pane holding
	/// more drops its oldest at once.
	Scrollback {
		/// The cap.
		lines: u64,
	},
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
		if name == "all" {
			return Some(Self::ALL);
		}
		Self::NAMED
			.iter()
			.find(|(n, _)| *n == name)
			.map(|&(_, kind)| kind)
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
	/// Pane `pane`'s shell reported its directory (empty: cleared).
	CwdChanged {
		/// The pane.
		pane: u64,
		/// The directory.
		cwd:  String,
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
	pub layout:  Option<String>,
	/// Every pane.
	pub panes:   Vec<PaneInfo>,
	/// Every client that said hello.
	pub clients: Vec<ClientInfo>,
}

/// One pane in an [`Inspect`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PaneInfo {
	/// The pane.
	pub pane:      u64,
	/// The program it runs.
	pub program:   String,
	/// Its arguments.
	pub args:      Vec<String>,
	/// Its working directory: the last its shell reported, else where it
	/// started.
	pub cwd:       String,
	/// Columns.
	pub cols:      u16,
	/// Rows.
	pub rows:      u16,
	/// Pixel width of its grid (0: never reported).
	pub width:     u16,
	/// Pixel height of its grid (0: never reported).
	pub height:    u16,
	/// Its program's exit status, once it exited.
	pub exited:    Option<i32>,
	/// Who started it.
	pub identity:  Identity,
	/// It stays after its program exits ([`Request::SetKeepOpen`]).
	pub keep_open: bool,
	/// The title its program set.
	pub title:     String,
}

/// One client in an [`Inspect`] or a client [`Event`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClientInfo {
	/// Its connection id.
	pub conn:     u64,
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

/// How to start a pane's program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spawn {
	/// The pane id (the window allocates it from its id block).
	pub pane:      u64,
	/// Working directory.
	pub cwd:       String,
	/// The program; empty for the daemon user's login shell (`$SHELL` as
	/// the daemon sees it, run with the login flag).
	pub program:   String,
	/// Its arguments.
	pub args:      Vec<String>,
	/// Initial columns.
	pub cols:      u16,
	/// Initial rows.
	pub rows:      u16,
	/// The colors it starts with ([`encode_theme`]).
	pub theme:     Vec<u8>,
	/// The pane stays after its program exits ([`Request::SetKeepOpen`]).
	pub keep_open: bool,
	/// A shell whose zsh runs powerlevel10k draws its prompt as a native bar
	/// in this look (the window's Native prompt setting); `None`: p10k draws
	/// as usual.
	pub prompt:    Option<PromptStyle>,
}

/// What the daemon tells a window (not `Eq`: [`Reply::Fs`] events carry
/// timings as floats).
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
	/// The answer to [`Request::Hello`]: ids from `ids` on are the window's
	/// to allocate; `layout` is the last structure a window of its key
	/// ([`Request::Hello`]'s `window`) sent; a [`Reply::Snapshot`] follows
	/// for each of `panes` panes (that key's), then their
	/// [`Reply::History`].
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
	},
	/// The daemon will not serve this window (another protocol version).
	Refused(String),
	/// Pane `pane`'s screen as escape sequences for a fresh `cols`×`rows`
	/// screen (`stencil_term::Screen::snapshot`).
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
		/// The escape sequences.
		screen:    Vec<u8>,
	},
	/// Pane `pane`'s scrollback (`stencil_term::Screen::history_snapshot`)
	/// at width `cols`.
	History {
		/// The pane.
		pane:  u64,
		/// Width it was laid out at.
		cols:  u16,
		/// The escape sequences.
		bytes: Vec<u8>,
	},
	/// Program output of pane `pane`.
	Output {
		/// The pane.
		pane:  u64,
		/// Raw bytes as the program wrote them.
		bytes: Vec<u8>,
	},
	/// Pane `pane`'s program exited.
	Exited {
		/// The pane.
		pane:   u64,
		/// Its exit status.
		status: i32,
	},
	/// Another window changed the structure (JSON).
	Layout(String),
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
	/// The answer to [`Request::Inspect`] `id`.
	Inspect {
		/// The request.
		id:      u64,
		/// What runs.
		inspect: Inspect,
	},
	/// The answer to [`Request::Process`] `id`.
	Process {
		/// The request.
		id:      u64,
		/// The pane's processes.
		process: ProcessInfo,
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
	/// What the Files tree session `id` ([`Request::Fs`]) reports (tag 17).
	Fs {
		/// The session.
		id:    u64,
		/// The engine's event.
		event: stencil_files::proto::Event,
	},
	/// A file message from the daemon's file hub (tags 18–29).
	File(crate::files::wire::Reply),
	/// The answer to [`Request::Browser`] `id` (tag 30).
	Browser {
		/// The request.
		id:   u64,
		/// The answer (JSON, `{"ok": …}` or `{"error": {"kind", "message"}}`).
		json: String,
	},
	/// A browser automation op for this window to run and answer with
	/// [`Request::BrowserAnswer`] carrying `call` (tag 31).
	BrowserCall {
		/// The daemon's call id.
		call: u64,
		/// The op (JSON), as the script sent it.
		json: String,
	},
	/// What screen sharing session `id` ([`Request::Screen`]) reports
	/// (tag 32).
	Screen {
		/// The session.
		id:    u64,
		/// The host's event.
		event: stencil_screen::proto::Event,
	},
}

/// The first bytes of a daemon state file ([`State::encode`]), with its
/// format version.
const STATE_MAGIC: &[u8; 4] = b"TDS7";

/// The previous format's magic: one structure (the first window's) in
/// place of one per window key.
const STATE_MAGIC_V6: &[u8; 4] = b"TDS6";

/// The format before that: the same file without the surface
/// settings, still read so a restart across the upgrade restores its panes.
const STATE_MAGIC_V5: &[u8; 4] = b"TDS5";

/// The format before that: without the panes' arguments and omp session
/// files either.
const STATE_MAGIC_V4: &[u8; 4] = b"TDS4";

/// The format before that: without the panes' prompt looks either.
const STATE_MAGIC_V2: &[u8; 4] = b"TDS2";

/// Bytes [`State::size`] allows per pane besides its strings, screen and
/// scrollback (numbers, length prefixes, a short identity chain).
const PANE_FRAMING: usize = 256;

/// What the daemon keeps on disk so that a daemon started after it crashed
/// can offer its sessions again.
///
/// The file is the magic `TDS7`, the next id block, the count of window
/// structures and each one's window key and structure, the
/// theme ([`encode_theme`]), the surface settings (optional, the
/// [`Request::Surfaces`] flags byte) and the pane count; then per pane its
/// program, directory, pixel size, identity, prompt style, arguments and
/// omp session file, followed by its screen and its scrollback as the very
/// [`Reply::Snapshot`] and
/// [`Reply::History`] payloads a welcome sends, each length-prefixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
	/// The next window's id block (past every saved id).
	pub next_block: u64,
	/// The structure the last window of each window key sent (JSON), by
	/// key (empty: the first window).
	pub layouts:    BTreeMap<String, String>,
	/// The colors programs had ([`encode_theme`]).
	pub theme:      Vec<u8>,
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
	/// a restart resumes.
	pub omp_session_file: Option<String>,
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
	pub screen:           Vec<u8>,
	/// Its scrollback at `cols` (`stencil_term::Screen::save_history`; empty:
	/// none).
	pub history:          Vec<u8>,
}

impl State {
	/// The state file's bytes.
	pub fn encode(&self) -> Vec<u8> {
		let _span = tracing::debug_span!("daemon_state_encode", count = self.panes.len()).entered();
		let mut e = Enc(Vec::with_capacity(self.size()));
		e.0.extend_from_slice(STATE_MAGIC);
		e.u64(self.next_block);
		e.u32(u32::try_from(self.layouts.len()).unwrap_or(u32::MAX));
		for (window, layout) in &self.layouts {
			e.str(window);
			e.str(layout);
		}
		e.bytes(&self.theme);
		e.opt(self.surfaces, Enc::surfaces);
		e.u32(u32::try_from(self.panes.len()).unwrap_or(u32::MAX));
		for p in &self.panes {
			e.str(&p.program);
			e.str(&p.cwd);
			e.u16(p.width);
			e.u16(p.height);
			e.identity(&p.identity);
			e.prompt(p.prompt);
			e.strs(&p.args);
			e.opt(p.omp_session_file.as_deref(), Enc::str);
			e.nested(|e| e.snapshot(p.pane, p.cols, p.rows, p.exited, p.keep_open, &p.screen));
			e.nested(|e| e.history(p.pane, p.cols, &p.history));
		}
		e.0
	}

	/// Reads a state file's bytes.
	///
	/// # Errors
	/// When they are not a state file of this format version or the four
	/// before (whose one structure becomes the first window's).
	pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
		let _span = tracing::debug_span!("daemon_state_decode", bytes = bytes.len()).entered();
		let mut d = Dec { buf: bytes, at: 0 };
		let (windows, surfaces, prompts, args) = match d.take(4)? {
			magic if magic == STATE_MAGIC => (true, true, true, true),
			magic if magic == STATE_MAGIC_V6 => (false, true, true, true),
			magic if magic == STATE_MAGIC_V5 => (false, false, true, true),
			magic if magic == STATE_MAGIC_V4 => (false, false, true, false),
			magic if magic == STATE_MAGIC_V2 => (false, false, false, false),
			_ => return Err(Malformed),
		};
		let next_block = d.u64()?;
		let layouts = if windows {
			let count = d.u32()?;
			(0..count)
				.map(|_| Ok((d.string()?, d.string()?)))
				.collect::<Result<_, _>>()?
		} else {
			BTreeMap::from([(String::new(), d.string()?)])
		};
		let theme = d.bytes()?;
		let surfaces = if surfaces {
			d.opt(Dec::surfaces)?
		} else {
			None
		};
		let count = d.u32()?;
		let panes = (0..count)
			.map(|_| {
				let program = d.string()?;
				let cwd = d.string()?;
				let width = d.u16()?;
				let height = d.u16()?;
				let identity = d.identity()?;
				let prompt = if prompts { d.prompt()? } else { None };
				let (args, omp_session_file) = if args {
					(d.strings()?, d.opt(Dec::string)?)
				} else {
					(Vec::new(), None)
				};
				let Reply::Snapshot { pane, cols, rows, exited, keep_open, screen } = d.reply()? else {
					return Err(Malformed);
				};
				let Reply::History { pane: of, bytes: history, .. } = d.reply()? else {
					return Err(Malformed);
				};
				if of != pane {
					return Err(Malformed);
				}
				Ok(PaneState {
					pane,
					program,
					args,
					omp_session_file,
					cwd,
					width,
					height,
					identity,
					cols,
					rows,
					exited,
					keep_open,
					prompt,
					screen,
					history,
				})
			})
			.collect::<Result<_, _>>()?;
		d.end()?;
		Ok(Self { next_block, layouts, theme, surfaces, panes })
	}

	/// About how many bytes [`State::encode`] writes (for caps and
	/// capacity).
	pub fn size(&self) -> usize {
		let panes: usize = self
			.panes
			.iter()
			.map(|p| {
				let args: usize = p.args.iter().map(String::len).sum();
				let file = p.omp_session_file.as_ref().map_or(0, String::len);
				PANE_FRAMING
					+ p.program.len()
					+ args + file
					+ p.cwd.len()
					+ p.screen.len()
					+ p.history.len()
			})
			.sum();
		let layouts: usize = self.layouts.iter().map(|(k, v)| k.len() + v.len()).sum();
		PANE_FRAMING + layouts + self.theme.len() + panes
	}
}

/// A stream of its own for some replies, so that they never wait behind
/// others on a network link ([`route_of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Route {
	/// A pane's snapshot, history, output, exit, failure and keep-open.
	Pane(u64),
	/// Everything a screen sharing session reports ([`Reply::Screen`]).
	Screen(u64),
}

/// The stream a reply payload travels on, read without decoding it; `None`
/// for control traffic.
///
/// Every pane-scoped reply (snapshot, history, output, exit, failure,
/// keep-open) starts with its tag and the pane id, and every screen reply
/// with its tag and the session id; the network service routes each
/// pane's and each screen session's frames to a stream of their own with
/// it, so a flood of output or frames never delays the rest.
pub fn route_of(payload: &[u8]) -> Option<Route> {
	let id = || Some(u64::from_le_bytes(payload.get(1..9)?.try_into().ok()?));
	match payload.first()? {
		2..=5 | 7 | 10 => id().map(Route::Pane),
		32 => id().map(Route::Screen),
		_ => None,
	}
}

/// The screen sharing session a request payload ends
/// ([`Request::Screen`] carrying
/// [`Close`](stencil_screen::proto::Request::Close)), read without decoding
/// the rest: the network service then finishes that session's stream.
pub fn screen_closed(payload: &[u8]) -> Option<u64> {
	if *payload.first()? != 45 {
		return None;
	}
	let id = u64::from_le_bytes(payload.get(1..9)?.try_into().ok()?);
	let len = usize::try_from(u32::from_le_bytes(payload.get(9..13)?.try_into().ok()?)).ok()?;
	let inner = payload.get(13..13usize.checked_add(len)?)?;
	(stencil_screen::proto::Request::decode(inner) == Ok(stencil_screen::proto::Request::Close))
		.then_some(id)
}

/// Mouse buttons by their code on the wire.
const BUTTONS: [MouseButton; 11] = [
	MouseButton::Left,
	MouseButton::Middle,
	MouseButton::Right,
	MouseButton::WheelUp,
	MouseButton::WheelDown,
	MouseButton::WheelLeft,
	MouseButton::WheelRight,
	MouseButton::Button8,
	MouseButton::Button9,
	MouseButton::Button10,
	MouseButton::Button11,
];

/// `button`'s code on the wire (its place in [`BUTTONS`]).
fn button_code(button: MouseButton) -> u8 {
	BUTTONS
		.iter()
		.position(|&b| b == button)
		.and_then(|at| u8::try_from(at).ok())
		.unwrap_or(0)
}

/// A payload that does not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

impl std::fmt::Display for Malformed {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("malformed daemon message")
	}
}

impl std::error::Error for Malformed {}

impl Request {
	/// The message as a frame payload.
	pub fn encode(&self) -> Vec<u8> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		let mut e = Enc::default();
		match self {
			Self::Hello { version, identity, kind, window } => {
				e.u8(0);
				e.u32(*version);
				e.opt(identity.as_ref(), Enc::identity);
				// The first window's hello ends here as a version-2 one did,
				// so a daemon of that version can still refuse it by version.
				match kind {
					ClientKind::Window if window.is_empty() => {},
					ClientKind::Window => e.u8(0),
					ClientKind::Cli => e.u8(1),
					ClientKind::Remote => e.u8(2),
				}
				if !window.is_empty() {
					e.str(window);
				}
			},
			Self::Spawn(s) => {
				e.u8(1);
				e.u64(s.pane);
				e.str(&s.cwd);
				e.str(&s.program);
				e.u32(u32::try_from(s.args.len()).unwrap_or(u32::MAX));
				for arg in &s.args {
					e.str(arg);
				}
				e.u16(s.cols);
				e.u16(s.rows);
				e.bytes(&s.theme);
				e.u8(u8::from(s.keep_open));
				e.prompt(s.prompt);
			},
			Self::Input { pane, bytes } => {
				e.u8(2);
				e.u64(*pane);
				e.bytes(bytes);
			},
			Self::Resize { pane, cols, rows, width, height } => {
				e.u8(3);
				e.u64(*pane);
				e.u16(*cols);
				e.u16(*rows);
				e.u16(*width);
				e.u16(*height);
			},
			Self::Kill { pane } => {
				e.u8(4);
				e.u64(*pane);
			},
			Self::Layout(json) => {
				e.u8(5);
				e.str(json);
			},
			Self::Theme(theme) => {
				e.u8(6);
				e.bytes(theme);
			},
			Self::Focus => e.u8(7),
			Self::ListDir { id, path, depth, dirs_only } => {
				e.u8(8);
				e.u64(*id);
				e.str(path);
				e.u8(match depth {
					Depth::Tree => 0,
					Depth::Children { hidden: false } => 1,
					Depth::Children { hidden: true } => 2,
				});
				e.u8(u8::from(*dirs_only));
			},
			Self::CancelList { id } => {
				e.u8(9);
				e.u64(*id);
			},
			Self::Whoami { pane } => {
				e.u8(10);
				e.u64(*pane);
			},
			&Self::Surfaces { enabled, dark, reduce_motion, lenses, complete } => {
				e.u8(11);
				e.surfaces(SurfaceEnv { enabled, dark, reduce_motion, lenses, complete });
			},
			Self::SetKeepOpen { pane, on } => {
				e.u8(12);
				e.u64(*pane);
				e.u8(u8::from(*on));
			},
			Self::Inspect { id } => {
				e.u8(13);
				e.u64(*id);
			},
			Self::Process { id, pane } => {
				e.u8(14);
				e.u64(*id);
				e.u64(*pane);
			},
			Self::Capture { id, pane, format, scrollback } => {
				e.u8(15);
				e.u64(*id);
				e.u64(*pane);
				e.u8(match format {
					CaptureFormat::Text => 0,
					CaptureFormat::Html => 1,
					CaptureFormat::Ansi => 2,
				});
				e.u8(u8::from(*scrollback));
			},
			Self::Key { pane, key, mods } => {
				e.u8(16);
				e.u64(*pane);
				e.str(key);
				e.u8(mods.bits());
			},
			Self::Mouse { pane, action, button, col, row, mods } => {
				e.u8(17);
				e.u64(*pane);
				e.u8(match action {
					MouseAction::Press => 0,
					MouseAction::Release => 1,
					MouseAction::Motion => 2,
				});
				e.opt(*button, |e, b| e.u8(button_code(b)));
				e.u16(*col);
				e.u16(*row);
				e.u8(mods.bits());
			},
			Self::Paste { pane, text } => {
				e.u8(18);
				e.u64(*pane);
				e.str(text);
			},
			Self::Subscribe { events } => {
				e.u8(19);
				e.u32(events.0);
			},
			Self::Wait { id, pane, until } => {
				e.u8(20);
				e.u64(*id);
				e.u64(*pane);
				match until {
					Until::Exit => e.u8(0),
					Until::Prompt => e.u8(1),
					Until::Idle(ms) => {
						e.u8(2);
						e.u32(*ms);
					},
				}
			},
			Self::Fs { id, request } => {
				e.u8(21);
				e.u64(*id);
				e.nested(|e| request.encode(&mut e.0));
			},
			Self::File(request) => request.encode(&mut e),
			Self::Browser { id, json } => {
				e.u8(40);
				e.u64(*id);
				e.str(json);
			},
			Self::BrowserAnswer { call, json } => {
				e.u8(41);
				e.u64(*call);
				e.str(json);
			},
			Self::Browsers => e.u8(42),
			Self::Stop => e.u8(44),
			Self::Clear { pane } => {
				e.u8(43);
				e.u64(*pane);
			},
			Self::Screen { id, request } => {
				e.u8(45);
				e.u64(*id);
				e.nested(|e| request.encode(&mut e.0));
			},
			Self::Scrollback { lines } => {
				e.u8(46);
				e.u64(*lines);
			},
		}
		e.0
	}

	/// Decodes a frame payload.
	///
	/// # Errors
	/// When the payload is truncated, has trailing bytes or an unknown tag.
	pub fn decode(payload: &[u8]) -> Result<Self, Malformed> {
		let _span = tracing::trace_span!("daemon_wire_decode", bytes = payload.len()).entered();
		let mut d = Dec { buf: payload, at: 0 };
		let message = match d.u8()? {
			// A version-1 window's hello ends after the version, a version-2
			// one after the identity; they still decode, so the daemon can
			// refuse them by version.
			0 => {
				let version = d.u32()?;
				let identity = if d.at == d.buf.len() || d.u8()? == 0 {
					None
				} else {
					Some(d.identity()?)
				};
				let kind = if d.at == d.buf.len() {
					ClientKind::Window
				} else {
					match d.u8()? {
						0 => ClientKind::Window,
						1 => ClientKind::Cli,
						2 => ClientKind::Remote,
						_ => return Err(Malformed),
					}
				};
				let window = if d.at == d.buf.len() {
					String::new()
				} else {
					d.string()?
				};
				Self::Hello { version, identity, kind, window }
			},
			1 => {
				let pane = d.u64()?;
				let cwd = d.string()?;
				let program = d.string()?;
				let count = d.u32()?;
				let args = (0..count).map(|_| d.string()).collect::<Result<_, _>>()?;
				Self::Spawn(Spawn {
					pane,
					cwd,
					program,
					args,
					cols: d.u16()?,
					rows: d.u16()?,
					theme: d.bytes()?,
					keep_open: d.u8()? != 0,
					prompt: d.prompt()?,
				})
			},
			2 => Self::Input { pane: d.u64()?, bytes: d.bytes()? },
			3 => Self::Resize {
				pane:   d.u64()?,
				cols:   d.u16()?,
				rows:   d.u16()?,
				width:  d.u16()?,
				height: d.u16()?,
			},
			4 => Self::Kill { pane: d.u64()? },
			5 => Self::Layout(d.string()?),
			6 => Self::Theme(d.bytes()?),
			7 => Self::Focus,
			8 => Self::ListDir {
				id:        d.u64()?,
				path:      d.string()?,
				depth:     match d.u8()? {
					0 => Depth::Tree,
					1 => Depth::Children { hidden: false },
					2 => Depth::Children { hidden: true },
					_ => return Err(Malformed),
				},
				dirs_only: d.u8()? != 0,
			},
			9 => Self::CancelList { id: d.u64()? },
			10 => Self::Whoami { pane: d.u64()? },
			11 => {
				let SurfaceEnv { enabled, dark, reduce_motion, lenses, complete } = d.surfaces()?;
				Self::Surfaces { enabled, dark, reduce_motion, lenses, complete }
			},
			12 => Self::SetKeepOpen { pane: d.u64()?, on: d.u8()? != 0 },
			13 => Self::Inspect { id: d.u64()? },
			14 => Self::Process { id: d.u64()?, pane: d.u64()? },
			15 => Self::Capture {
				id:         d.u64()?,
				pane:       d.u64()?,
				format:     match d.u8()? {
					0 => CaptureFormat::Text,
					1 => CaptureFormat::Html,
					2 => CaptureFormat::Ansi,
					_ => return Err(Malformed),
				},
				scrollback: d.u8()? != 0,
			},
			16 => Self::Key { pane: d.u64()?, key: d.string()?, mods: Mods::from_bits(d.u8()?) },
			17 => Self::Mouse {
				pane:   d.u64()?,
				action: match d.u8()? {
					0 => MouseAction::Press,
					1 => MouseAction::Release,
					2 => MouseAction::Motion,
					_ => return Err(Malformed),
				},
				button: if d.u8()? == 0 {
					None
				} else {
					Some(*BUTTONS.get(usize::from(d.u8()?)).ok_or(Malformed)?)
				},
				col:    d.u16()?,
				row:    d.u16()?,
				mods:   Mods::from_bits(d.u8()?),
			},
			18 => Self::Paste { pane: d.u64()?, text: d.string()? },
			19 => Self::Subscribe { events: Events(d.u32()? & Events::ALL.0) },
			20 => Self::Wait {
				id:    d.u64()?,
				pane:  d.u64()?,
				until: match d.u8()? {
					0 => Until::Exit,
					1 => Until::Prompt,
					2 => Until::Idle(d.u32()?),
					_ => return Err(Malformed),
				},
			},
			21 => Self::Fs {
				id:      d.u64()?,
				request: stencil_files::proto::Request::decode(d.blob()?).map_err(|_| Malformed)?,
			},
			tag if crate::files::wire::REQUEST_TAGS.contains(&tag) => {
				Self::File(crate::files::wire::Request::decode(tag, &mut d)?)
			},
			40 => Self::Browser { id: d.u64()?, json: d.string()? },
			41 => Self::BrowserAnswer { call: d.u64()?, json: d.string()? },
			42 => Self::Browsers,
			43 => Self::Clear { pane: d.u64()? },
			44 => Self::Stop,
			45 => Self::Screen {
				id:      d.u64()?,
				request: stencil_screen::proto::Request::decode(d.blob()?).map_err(|_| Malformed)?,
			},
			46 => Self::Scrollback { lines: d.u64()? },
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(message)
	}
}

impl Reply {
	/// The message as a frame payload.
	pub fn encode(&self) -> Vec<u8> {
		let _span = tracing::trace_span!("daemon_wire_encode").entered();
		let mut e = Enc::default();
		match self {
			Self::Welcome { ids, layout, panes, identity, conn, build } => {
				e.u8(0);
				e.u64(*ids);
				e.opt(layout.as_deref(), |e, s| e.str(s));
				e.u32(*panes);
				e.identity(identity);
				e.u64(*conn);
				e.opt(build.as_deref(), |e, s| e.str(s));
			},
			Self::Refused(reason) => {
				e.u8(1);
				e.str(reason);
			},
			Self::Snapshot { pane, cols, rows, exited, keep_open, screen } => {
				e.snapshot(*pane, *cols, *rows, *exited, *keep_open, screen);
			},
			Self::History { pane, cols, bytes } => e.history(*pane, *cols, bytes),
			Self::Output { pane, bytes } => {
				e.u8(4);
				e.u64(*pane);
				e.bytes(bytes);
			},
			Self::Exited { pane, status } => {
				e.u8(5);
				e.u64(*pane);
				e.i32(*status);
			},
			Self::Layout(json) => {
				e.u8(6);
				e.str(json);
			},
			Self::Failed { pane, error } => {
				e.u8(7);
				e.u64(*pane);
				e.str(error);
			},
			Self::Dir { id, root, entries, done, error } => {
				e.u8(8);
				e.u64(*id);
				e.str(root);
				e.u32(u32::try_from(entries.len()).unwrap_or(u32::MAX));
				for entry in entries {
					e.str(&entry.rel);
					e.u8(u8::from(entry.dir));
				}
				e.u8(u8::from(*done));
				e.opt(error.as_deref(), |e, s| e.str(s));
			},
			Self::Identity(identity) => {
				e.u8(9);
				e.identity(identity);
			},
			Self::KeepOpen { pane, on } => {
				e.u8(10);
				e.u64(*pane);
				e.u8(u8::from(*on));
			},
			Self::Inspect { id, inspect } => {
				e.u8(11);
				e.u64(*id);
				e.opt(inspect.layout.as_deref(), |e, s| e.str(s));
				e.u32(u32::try_from(inspect.panes.len()).unwrap_or(u32::MAX));
				for p in &inspect.panes {
					e.u64(p.pane);
					e.str(&p.program);
					e.strs(&p.args);
					e.str(&p.cwd);
					e.u16(p.cols);
					e.u16(p.rows);
					e.u16(p.width);
					e.u16(p.height);
					e.opt(p.exited, Enc::i32);
					e.identity(&p.identity);
					e.u8(u8::from(p.keep_open));
					e.str(&p.title);
				}
				e.u32(u32::try_from(inspect.clients.len()).unwrap_or(u32::MAX));
				for client in &inspect.clients {
					e.client(client);
				}
			},
			Self::Process { id, process } => {
				e.u8(12);
				e.u64(*id);
				e.u64(process.pane);
				e.opt(process.child.as_ref(), Enc::proc);
				e.opt(process.group, Enc::u32);
				e.opt(process.foreground.as_ref(), Enc::proc);
			},
			Self::Capture { id, text } => {
				e.u8(13);
				e.u64(*id);
				e.str(text);
			},
			Self::Waited { id, status } => {
				e.u8(14);
				e.u64(*id);
				e.opt(*status, Enc::i32);
			},
			Self::Error { id, error } => {
				e.u8(15);
				e.u64(*id);
				e.str(error);
			},
			Self::Event(event) => {
				e.u8(16);
				match event {
					Event::ClientConnected(client) => {
						e.u8(0);
						e.client(client);
					},
					Event::ClientLeft(client) => {
						e.u8(1);
						e.client(client);
					},
					Event::PaneSpawned { pane, by } => {
						e.u8(2);
						e.u64(*pane);
						e.u64(*by);
					},
					Event::PaneResized { pane, cols, rows } => {
						e.u8(3);
						e.u64(*pane);
						e.u16(*cols);
						e.u16(*rows);
					},
					Event::PaneClosed { pane, by } => {
						e.u8(4);
						e.u64(*pane);
						e.u64(*by);
					},
					Event::PaneExited { pane, status } => {
						e.u8(5);
						e.u64(*pane);
						e.i32(*status);
					},
					Event::LayoutChanged { by } => {
						e.u8(6);
						e.u64(*by);
					},
					Event::TitleChanged { pane, title } => {
						e.u8(7);
						e.u64(*pane);
						e.str(title);
					},
					Event::CwdChanged { pane, cwd } => {
						e.u8(8);
						e.u64(*pane);
						e.str(cwd);
					},
					Event::Bell { pane } => {
						e.u8(9);
						e.u64(*pane);
					},
				}
			},
			Self::Fs { id, event } => {
				e.u8(17);
				e.u64(*id);
				e.nested(|e| event.encode(&mut e.0));
			},
			Self::File(reply) => reply.encode(&mut e),
			Self::Browser { id, json } => {
				e.u8(30);
				e.u64(*id);
				e.str(json);
			},
			Self::BrowserCall { call, json } => {
				e.u8(31);
				e.u64(*call);
				e.str(json);
			},
			Self::Screen { id, event } => {
				e.u8(32);
				e.u64(*id);
				e.nested(|e| event.encode(&mut e.0));
			},
		}
		e.0
	}

	/// Decodes a frame payload.
	///
	/// # Errors
	/// When the payload is truncated, has trailing bytes or an unknown tag.
	pub fn decode(payload: &[u8]) -> Result<Self, Malformed> {
		let _span = tracing::trace_span!("daemon_wire_decode", bytes = payload.len()).entered();
		let mut d = Dec { buf: payload, at: 0 };
		let message = match d.u8()? {
			0 => Self::Welcome {
				ids:      d.u64()?,
				layout:   if d.u8()? == 0 {
					None
				} else {
					Some(d.string()?)
				},
				panes:    d.u32()?,
				identity: d.identity()?,
				conn:     d.u64()?,
				build:    if d.u8()? == 0 {
					None
				} else {
					Some(d.string()?)
				},
			},
			1 => Self::Refused(d.string()?),
			2 => Self::Snapshot {
				pane:      d.u64()?,
				cols:      d.u16()?,
				rows:      d.u16()?,
				exited:    d.opt(Dec::i32)?,
				keep_open: d.u8()? != 0,
				screen:    d.bytes()?,
			},
			3 => Self::History { pane: d.u64()?, cols: d.u16()?, bytes: d.bytes()? },
			4 => Self::Output { pane: d.u64()?, bytes: d.bytes()? },
			5 => Self::Exited { pane: d.u64()?, status: d.i32()? },
			6 => Self::Layout(d.string()?),
			7 => Self::Failed { pane: d.u64()?, error: d.string()? },
			8 => {
				let id = d.u64()?;
				let root = d.string()?;
				let count = d.u32()?;
				let entries = (0..count)
					.map(|_| Ok(Entry { rel: d.string()?, dir: d.u8()? != 0 }))
					.collect::<Result<_, Malformed>>()?;
				Self::Dir {
					id,
					root,
					entries,
					done: d.u8()? != 0,
					error: if d.u8()? == 0 {
						None
					} else {
						Some(d.string()?)
					},
				}
			},
			9 => Self::Identity(d.identity()?),
			10 => Self::KeepOpen { pane: d.u64()?, on: d.u8()? != 0 },
			11 => {
				let id = d.u64()?;
				let layout = d.opt(Dec::string)?;
				let count = d.u32()?;
				let panes = (0..count)
					.map(|_| {
						Ok(PaneInfo {
							pane:      d.u64()?,
							program:   d.string()?,
							args:      d.strings()?,
							cwd:       d.string()?,
							cols:      d.u16()?,
							rows:      d.u16()?,
							width:     d.u16()?,
							height:    d.u16()?,
							exited:    d.opt(Dec::i32)?,
							identity:  d.identity()?,
							keep_open: d.u8()? != 0,
							title:     d.string()?,
						})
					})
					.collect::<Result<_, Malformed>>()?;
				let count = d.u32()?;
				let clients = (0..count).map(|_| d.client()).collect::<Result<_, _>>()?;
				Self::Inspect { id, inspect: Inspect { layout, panes, clients } }
			},
			12 => Self::Process {
				id:      d.u64()?,
				process: ProcessInfo {
					pane:       d.u64()?,
					child:      d.opt(Dec::proc)?,
					group:      d.opt(Dec::u32)?,
					foreground: d.opt(Dec::proc)?,
				},
			},
			13 => Self::Capture { id: d.u64()?, text: d.string()? },
			14 => Self::Waited { id: d.u64()?, status: d.opt(Dec::i32)? },
			15 => Self::Error { id: d.u64()?, error: d.string()? },
			16 => Self::Event(match d.u8()? {
				0 => Event::ClientConnected(d.client()?),
				1 => Event::ClientLeft(d.client()?),
				2 => Event::PaneSpawned { pane: d.u64()?, by: d.u64()? },
				3 => Event::PaneResized { pane: d.u64()?, cols: d.u16()?, rows: d.u16()? },
				4 => Event::PaneClosed { pane: d.u64()?, by: d.u64()? },
				5 => Event::PaneExited { pane: d.u64()?, status: d.i32()? },
				6 => Event::LayoutChanged { by: d.u64()? },
				7 => Event::TitleChanged { pane: d.u64()?, title: d.string()? },
				8 => Event::CwdChanged { pane: d.u64()?, cwd: d.string()? },
				9 => Event::Bell { pane: d.u64()? },
				_ => return Err(Malformed),
			}),
			17 => Self::Fs {
				id:    d.u64()?,
				event: stencil_files::proto::Event::decode(d.blob()?).map_err(|_| Malformed)?,
			},
			tag if crate::files::wire::REPLY_TAGS.contains(&tag) => {
				Self::File(crate::files::wire::Reply::decode(tag, &mut d)?)
			},
			30 => Self::Browser { id: d.u64()?, json: d.string()? },
			31 => Self::BrowserCall { call: d.u64()?, json: d.string()? },
			32 => Self::Screen {
				id:    d.u64()?,
				event: stencil_screen::proto::Event::decode(d.blob()?).map_err(|_| Malformed)?,
			},
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(message)
	}
}

/// The colors programs see (answers to color queries, color-scheme
/// reports) as bytes: the 256-color palette, foreground, background, then
/// the optional cursor, cursor text and selection colors.
pub fn encode_theme(theme: &Theme) -> Vec<u8> {
	let mut e = Enc::default();
	let rgb = |e: &mut Enc, c: Rgb8| e.0.extend_from_slice(&c.0);
	for &c in &theme.palette {
		rgb(&mut e, c);
	}
	rgb(&mut e, theme.foreground);
	rgb(&mut e, theme.background);
	for c in
		[theme.cursor, theme.cursor_text, theme.selection_foreground, theme.selection_background]
	{
		e.opt(c, rgb);
	}
	e.0
}

/// The colors [`encode_theme`] wrote, over the default theme's other
/// settings; `None` when the bytes are not a theme.
pub fn decode_theme(bytes: &[u8]) -> Option<Theme> {
	let mut d = Dec { buf: bytes, at: 0 };
	let rgb = |d: &mut Dec<'_>| d.array::<3>().ok().map(Rgb8);
	let mut theme = Theme::default();
	for c in &mut theme.palette {
		*c = rgb(&mut d)?;
	}
	theme.foreground = rgb(&mut d)?;
	theme.background = rgb(&mut d)?;
	let opt = |d: &mut Dec<'_>| match d.u8().ok()? {
		0 => Some(None),
		_ => rgb(d).map(Some),
	};
	theme.cursor = opt(&mut d)?;
	theme.cursor_text = opt(&mut d)?;
	theme.selection_foreground = opt(&mut d)?;
	theme.selection_background = opt(&mut d)?;
	d.end().ok()?;
	Some(theme)
}

/// Writes one frame.
///
/// # Errors
/// When the stream fails.
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
	let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("frame too large"))?;
	let mut frame = Vec::with_capacity(payload.len() + 4);
	frame.extend_from_slice(&len.to_le_bytes());
	frame.extend_from_slice(payload);
	w.write_all(&frame)?;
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
	let mut payload = vec![0; len];
	r.read_exact(&mut payload)?;
	Ok(payload)
}

/// A payload being written (the file messages, `crate::files::wire`, write
/// through it too).
#[derive(Default)]
pub(crate) struct Enc(pub(crate) Vec<u8>);

impl Enc {
	/// One byte.
	pub(crate) fn u8(&mut self, v: u8) {
		self.0.push(v);
	}

	/// A little-endian `u16`.
	fn u16(&mut self, v: u16) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	/// A little-endian `u32`.
	pub(crate) fn u32(&mut self, v: u32) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	/// A little-endian `i32`.
	fn i32(&mut self, v: i32) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	/// A little-endian `u64`.
	pub(crate) fn u64(&mut self, v: u64) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	/// A length-prefixed byte string.
	pub(crate) fn bytes(&mut self, v: &[u8]) {
		self.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
		self.0.extend_from_slice(v);
	}

	/// A length-prefixed UTF-8 string.
	pub(crate) fn str(&mut self, v: &str) {
		self.bytes(v.as_bytes());
	}

	/// An identity chain: the hop count, then each hop's principal, method,
	/// origin, host and user.
	fn identity(&mut self, identity: &Identity) {
		self.u32(u32::try_from(identity.hops.len()).unwrap_or(u32::MAX));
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

	/// A string list: the count, then each string.
	fn strs(&mut self, v: &[String]) {
		self.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
		for s in v {
			self.str(s);
		}
	}

	/// A [`ClientInfo`]: its connection id, identity, kind and start.
	fn client(&mut self, client: &ClientInfo) {
		self.u64(client.conn);
		self.identity(&client.identity);
		self.u8(match client.kind {
			ClientKind::Window => 0,
			ClientKind::Cli => 1,
			ClientKind::Remote => 2,
		});
		self.u64(client.since);
	}

	/// A [`Proc`]: its id, name, arguments and directory.
	fn proc(&mut self, proc: &Proc) {
		self.u32(proc.pid);
		self.str(&proc.name);
		self.strs(&proc.argv);
		self.opt(proc.cwd.as_deref(), Self::str);
	}

	/// A [`Reply::Snapshot`] payload.
	fn snapshot(
		&mut self,
		pane: u64,
		cols: u16,
		rows: u16,
		exited: Option<i32>,
		keep_open: bool,
		screen: &[u8],
	) {
		self.u8(2);
		self.u64(pane);
		self.u16(cols);
		self.u16(rows);
		self.opt(exited, Self::i32);
		self.u8(u8::from(keep_open));
		self.bytes(screen);
	}

	/// A [`Reply::History`] payload.
	fn history(&mut self, pane: u64, cols: u16, bytes: &[u8]) {
		self.u8(3);
		self.u64(pane);
		self.u16(cols);
		self.bytes(bytes);
	}

	/// What `put` writes, length-prefixed.
	fn nested(&mut self, put: impl FnOnce(&mut Self)) {
		let at = self.0.len();
		self.u32(0);
		put(self);
		let len = u32::try_from(self.0.len() - at - 4).unwrap_or(u32::MAX);
		self.0[at..at + 4].copy_from_slice(&len.to_le_bytes());
	}

	/// A presence byte, then the value.
	pub(crate) fn opt<T>(&mut self, v: Option<T>, put: impl FnOnce(&mut Self, T)) {
		match v {
			Some(v) => {
				self.u8(1);
				put(self, v);
			},
			None => self.u8(0),
		}
	}

	/// A native prompt style, by [`PromptStyle::name`].
	fn prompt(&mut self, style: Option<PromptStyle>) {
		self.opt(style, |e, style| e.str(style.name()));
	}

	/// A [`SurfaceEnv`] as one byte of flags.
	fn surfaces(&mut self, env: SurfaceEnv) {
		let SurfaceEnv { enabled, dark, reduce_motion, lenses, complete } = env;
		self.u8(
			u8::from(enabled)
				| u8::from(dark) << 1
				| u8::from(reduce_motion) << 2
				| u8::from(lenses) << 3
				| u8::from(complete) << 4,
		);
	}
}

/// A payload being read (the file messages, `crate::files::wire`, read
/// through it too).
pub(crate) struct Dec<'a> {
	/// The payload.
	buf: &'a [u8],
	/// Read position.
	at:  usize,
}

impl Dec<'_> {
	/// A reader at the start of `buf`.
	pub(crate) const fn new(buf: &[u8]) -> Dec<'_> {
		Dec { buf, at: 0 }
	}

	/// The next `n` bytes.
	pub(crate) fn take(&mut self, n: usize) -> Result<&[u8], Malformed> {
		let end = self
			.at
			.checked_add(n)
			.filter(|&e| e <= self.buf.len())
			.ok_or(Malformed)?;
		let out = &self.buf[self.at..end];
		self.at = end;
		Ok(out)
	}

	/// The next `N` bytes as an array.
	fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
		self.take(N)?.try_into().map_err(|_| Malformed)
	}

	/// One byte.
	pub(crate) fn u8(&mut self) -> Result<u8, Malformed> {
		Ok(self.array::<1>()?[0])
	}

	/// A little-endian `u16`.
	fn u16(&mut self) -> Result<u16, Malformed> {
		Ok(u16::from_le_bytes(self.array()?))
	}

	/// A little-endian `u32`.
	pub(crate) fn u32(&mut self) -> Result<u32, Malformed> {
		Ok(u32::from_le_bytes(self.array()?))
	}

	/// A little-endian `i32`.
	fn i32(&mut self) -> Result<i32, Malformed> {
		Ok(i32::from_le_bytes(self.array()?))
	}

	/// A little-endian `u64`.
	pub(crate) fn u64(&mut self) -> Result<u64, Malformed> {
		Ok(u64::from_le_bytes(self.array()?))
	}

	/// A length-prefixed byte string.
	pub(crate) fn bytes(&mut self) -> Result<Vec<u8>, Malformed> {
		let len = usize::try_from(self.u32()?).map_err(|_| Malformed)?;
		Ok(self.take(len)?.to_vec())
	}

	/// A length-prefixed UTF-8 string.
	pub(crate) fn string(&mut self) -> Result<String, Malformed> {
		String::from_utf8(self.bytes()?).map_err(|_| Malformed)
	}

	/// A string list ([`Enc::strs`]).
	fn strings(&mut self) -> Result<Vec<String>, Malformed> {
		let count = self.u32()?;
		(0..count).map(|_| self.string()).collect()
	}

	/// A presence byte, then the value `get` reads when present.
	pub(crate) fn opt<T>(
		&mut self,
		get: impl FnOnce(&mut Self) -> Result<T, Malformed>,
	) -> Result<Option<T>, Malformed> {
		match self.u8()? {
			0 => Ok(None),
			_ => get(self).map(Some),
		}
	}

	/// A native prompt style ([`Enc::prompt`]).
	fn prompt(&mut self) -> Result<Option<PromptStyle>, Malformed> {
		self.opt(|d| PromptStyle::parse(&d.string()?).ok_or(Malformed))
	}

	/// A [`SurfaceEnv`] ([`Enc::surfaces`]).
	fn surfaces(&mut self) -> Result<SurfaceEnv, Malformed> {
		let bits = self.u8()?;
		Ok(SurfaceEnv {
			enabled:       bits & 1 != 0,
			dark:          bits & 2 != 0,
			reduce_motion: bits & 4 != 0,
			lenses:        bits & 8 != 0,
			complete:      bits & 16 != 0,
		})
	}

	/// A [`ClientInfo`] ([`Enc::client`]).
	fn client(&mut self) -> Result<ClientInfo, Malformed> {
		Ok(ClientInfo {
			conn:     self.u64()?,
			identity: self.identity()?,
			kind:     match self.u8()? {
				0 => ClientKind::Window,
				1 => ClientKind::Cli,
				2 => ClientKind::Remote,
				_ => return Err(Malformed),
			},
			since:    self.u64()?,
		})
	}

	/// A [`Proc`] ([`Enc::proc`]).
	fn proc(&mut self) -> Result<Proc, Malformed> {
		Ok(Proc {
			pid:  self.u32()?,
			name: self.string()?,
			argv: self.strings()?,
			cwd:  self.opt(Self::string)?,
		})
	}

	/// An identity chain ([`Enc::identity`]); an empty chain is malformed.
	fn identity(&mut self) -> Result<Identity, Malformed> {
		let count = self.u32()?;
		if count == 0 || count as usize > super::identity::MAX_HOPS {
			return Err(Malformed);
		}
		let hops = (0..count)
			.map(|_| {
				let principal = self.string()?;
				let method = match self.u8()? {
					0 => Method::Local,
					1 => Method::SshKey,
					2 => Method::Tailscale,
					_ => return Err(Malformed),
				};
				Ok(Hop {
					principal,
					method,
					from: self.string()?,
					host: self.string()?,
					user: self.string()?,
				})
			})
			.collect::<Result<_, _>>()?;
		Ok(Identity { hops })
	}

	/// A length-prefixed [`Reply`] payload ([`Enc::nested`]).
	fn reply(&mut self) -> Result<Reply, Malformed> {
		Reply::decode(self.blob()?)
	}

	/// A length-prefixed payload's bytes ([`Enc::nested`]).
	fn blob(&mut self) -> Result<&[u8], Malformed> {
		let len = usize::try_from(self.u32()?).map_err(|_| Malformed)?;
		self.take(len)
	}

	/// Fails on trailing bytes.
	const fn end(&self) -> Result<(), Malformed> {
		if self.at == self.buf.len() {
			Ok(())
		} else {
			Err(Malformed)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn wire_refusal_names_the_daemons_protocol() {
		// The literal text daemons since protocol 2 send.
		assert_eq!(refused_protocol("the session daemon speaks protocol 2, this window 6"), Some(2));
		assert_eq!(refused_protocol(&version_refusal(5, 6)), Some(5));
		assert_eq!(refused_protocol("\\\\.\\pipe\\tern: served by another user's process"), None);
		assert_eq!(refused_protocol("the session daemon speaks protocol x, this window 6"), None);
	}

	#[test]
	fn every_message_round_trips_through_a_frame() {
		let chain = Identity::chain(
			vec![Hop::new("me", Method::Local, "", "laptop", "me")],
			Hop::new("me@github", Method::Tailscale, "100.64.0.2", "server", "root"),
		);
		let hello = |identity, kind, window: &str| Request::Hello {
			version: VERSION,
			identity,
			kind,
			window: window.to_owned(),
		};
		let requests = [
			hello(None, ClientKind::Window, ""),
			hello(None, ClientKind::Window, "2"),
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
				theme:     encode_theme(&Theme::default()),
				keep_open: true,
				prompt:    None,
			}),
			Request::Spawn(Spawn {
				pane:      8,
				cwd:       String::from("~"),
				program:   String::new(),
				args:      Vec::new(),
				cols:      80,
				rows:      24,
				theme:     Vec::new(),
				keep_open: false,
				prompt:    Some(PromptStyle::Imported),
			}),
			Request::Spawn(Spawn {
				pane:      9,
				cwd:       String::from("~"),
				program:   String::new(),
				args:      Vec::new(),
				cols:      80,
				rows:      24,
				theme:     Vec::new(),
				keep_open: false,
				prompt:    Some(PromptStyle::Starship),
			}),
			Request::Input { pane: 7, bytes: b"ls\r\x1b[A".to_vec() },
			Request::Resize { pane: 7, cols: 120, rows: 40, width: 960, height: 640 },
			Request::Kill { pane: 7 },
			Request::Clear { pane: 7 },
			Request::Scrollback { lines: 200_000 },
			Request::Layout(String::from("{\"spaces\":[]}")),
			Request::Theme(Vec::new()),
			Request::Focus,
			Request::Stop,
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
			Request::CancelList { id: 3 },
			Request::Whoami { pane: 7 },
			Request::Surfaces {
				enabled:       true,
				dark:          false,
				reduce_motion: true,
				lenses:        false,
				complete:      true,
			},
			Request::Surfaces {
				enabled:       false,
				dark:          true,
				reduce_motion: false,
				lenses:        true,
				complete:      false,
			},
			Request::SetKeepOpen { pane: 7, on: true },
			Request::SetKeepOpen { pane: 7, on: false },
			Request::Inspect { id: 1 },
			Request::Process { id: 2, pane: 7 },
			Request::Capture {
				id:         3,
				pane:       7,
				format:     CaptureFormat::Text,
				scrollback: false,
			},
			Request::Capture {
				id:         4,
				pane:       7,
				format:     CaptureFormat::Html,
				scrollback: true,
			},
			Request::Capture {
				id:         5,
				pane:       7,
				format:     CaptureFormat::Ansi,
				scrollback: false,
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
			Request::Paste { pane: 7, text: String::from("a\nb ü") },
			Request::Subscribe { events: Events::ALL },
			Request::Subscribe { events: Events::PANE_EXITED.with(Events::BELL) },
			Request::Subscribe { events: Events::NONE },
			Request::Wait { id: 6, pane: 7, until: Until::Exit },
			Request::Wait { id: 7, pane: 7, until: Until::Prompt },
			Request::Wait { id: 8, pane: 7, until: Until::Idle(250) },
		];
		for message in requests {
			let mut stream = Vec::new();
			write_frame(&mut stream, &message.encode()).expect("write");
			let payload = read_frame(&mut stream.as_slice()).expect("read");
			assert_eq!(Request::decode(&payload), Ok(message));
		}
		let replies = [
			Reply::Welcome {
				ids:      1 << 32,
				layout:   Some(String::from("{}")),
				panes:    3,
				identity: chain.clone(),
				conn:     u64::MAX,
				build:    Some(String::from("abcdef0123")),
			},
			Reply::Welcome {
				ids:      1,
				layout:   None,
				panes:    0,
				identity: Identity::local(),
				conn:     1,
				build:    None,
			},
			Reply::Refused(String::from("version 2")),
			Reply::Snapshot {
				pane:      2,
				cols:      80,
				rows:      24,
				exited:    Some(-1),
				keep_open: true,
				screen:    b"\x1b[1;1Hx".to_vec(),
			},
			Reply::Snapshot {
				pane:      2,
				cols:      80,
				rows:      24,
				exited:    None,
				keep_open: false,
				screen:    Vec::new(),
			},
			Reply::History { pane: 2, cols: 80, bytes: b"old\r\n".to_vec() },
			Reply::Output { pane: 2, bytes: vec![0, 255, 27] },
			Reply::Exited { pane: 2, status: 130 },
			Reply::Layout(String::from("{}")),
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
			Reply::Inspect {
				id:      1,
				inspect: Inspect {
					layout:  Some(String::from("{\"spaces\":[]}")),
					panes:   vec![PaneInfo {
						pane:      2,
						program:   String::from("/bin/zsh"),
						args:      vec![String::from("-l")],
						cwd:       String::from("/tmp/ü"),
						cols:      80,
						rows:      24,
						width:     640,
						height:    480,
						exited:    Some(3),
						identity:  chain.clone(),
						keep_open: true,
						title:     String::from("vim ü"),
					}],
					clients: vec![
						ClientInfo {
							conn:     1,
							identity: Identity::local(),
							kind:     ClientKind::Window,
							since:    1_700_000_000_000,
						},
						ClientInfo {
							conn:     2,
							identity: chain.clone(),
							kind:     ClientKind::Remote,
							since:    0,
						},
					],
				},
			},
			Reply::Inspect {
				id:      2,
				inspect: Inspect { layout: None, panes: vec![], clients: vec![] },
			},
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
			})),
			Reply::Event(Event::ClientLeft(ClientInfo {
				conn:     3,
				identity: chain,
				kind:     ClientKind::Cli,
				since:    9,
			})),
			Reply::Event(Event::PaneSpawned { pane: 2, by: 3 }),
			Reply::Event(Event::PaneResized { pane: 2, cols: 100, rows: 30 }),
			Reply::Event(Event::PaneClosed { pane: 2, by: 3 }),
			Reply::Event(Event::PaneExited { pane: 2, status: 1 }),
			Reply::Event(Event::LayoutChanged { by: 3 }),
			Reply::Event(Event::TitleChanged { pane: 2, title: String::from("ü") }),
			Reply::Event(Event::CwdChanged { pane: 2, cwd: String::new() }),
			Reply::Event(Event::Bell { pane: 2 }),
		];
		for message in replies {
			let payload = message.encode();
			let pane = match &message {
				Reply::Snapshot { pane, .. }
				| Reply::History { pane, .. }
				| Reply::Output { pane, .. }
				| Reply::Exited { pane, .. }
				| Reply::Failed { pane, .. }
				| Reply::KeepOpen { pane, .. } => Some(*pane),
				_ => None,
			};
			assert_eq!(route_of(&payload), pane.map(Route::Pane), "routing {message:?}");
			assert_eq!(Reply::decode(&payload), Ok(message));
		}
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
			assert_eq!(Request::decode(&message.encode()), Ok(message));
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
			let payload = message.encode();
			assert_eq!(route_of(&payload), None, "control traffic: {message:?}");
			assert_eq!(Reply::decode(&payload), Ok(message));
		}
		// An inner message that doesn't decode spoils the frame.
		let mut payload = Reply::Fs { id: 1, event: fs::Event::Live(true) }.encode();
		let at = payload.len() - 2;
		payload[at] = 0xff;
		assert_eq!(Reply::decode(&payload), Err(Malformed));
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
			let payload = message.encode();
			assert_eq!(payload[0], 45);
			assert_eq!(payload[1..9], id.to_le_bytes());
			assert_eq!(screen_closed(&payload), closes.then_some(id), "{message:?}");
			assert_eq!(Request::decode(&payload), Ok(message));
		}
		assert_eq!(screen_closed(&Request::Stop.encode()), None);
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
			let payload = message.encode();
			assert_eq!(payload[0], 32);
			assert_eq!(route_of(&payload), Some(Route::Screen(id)), "{message:?}");
			assert_eq!(Reply::decode(&payload), Ok(message));
		}
		// An inner message that doesn't decode spoils the frame.
		let mut payload = Reply::Screen { id: 1, event: screen::Event::Cursor(None) }.encode();
		payload.push(0);
		let inner = u32::try_from(payload.len() - 13).expect("small");
		payload[9..13].copy_from_slice(&inner.to_le_bytes());
		assert_eq!(Reply::decode(&payload), Err(Malformed));
	}

	#[test]
	fn browser_messages_round_trip_in_the_layout_scripts_write_by_hand() {
		// A script (omp) writes its hello and ops without this crate: pin the
		// exact bytes of both, and that the relay frames are not pane-scoped.
		let mut hello = vec![0];
		hello.extend_from_slice(&11u32.to_le_bytes());
		hello.extend_from_slice(&[0, 1]);
		let cli = ClientKind::Cli;
		assert_eq!(
			Request::Hello {
				version:  VERSION,
				identity: None,
				kind:     cli,
				window:   String::new(),
			}
			.encode(),
			hello
		);
		let json = String::from("{\"op\":\"state\",\"block\":7,\"ü\":1}");
		let mut browser = vec![40];
		browser.extend_from_slice(&u64::MAX.to_le_bytes());
		browser.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
		browser.extend_from_slice(json.as_bytes());
		let request = Request::Browser { id: u64::MAX, json: json.clone() };
		assert_eq!(request.encode(), browser);
		assert_eq!(Request::decode(&browser), Ok(request));
		let answer = Request::BrowserAnswer { call: 3, json: String::from("{\"ok\":{}}") };
		assert_eq!(answer.encode()[0], 41);
		assert_eq!(Request::decode(&answer.encode()), Ok(answer));
		assert_eq!(Request::Browsers.encode(), [42]);
		assert_eq!(Request::decode(&[42]), Ok(Request::Browsers));
		for (tag, reply) in [
			(30, Reply::Browser { id: 9, json: json.clone() }),
			(31, Reply::BrowserCall { call: 1, json: String::new() }),
		] {
			let payload = reply.encode();
			assert_eq!(payload[0], tag);
			assert_eq!(route_of(&payload), None, "control traffic: {reply:?}");
			assert_eq!(Reply::decode(&payload), Ok(reply));
		}
	}

	#[test]
	fn older_hellos_decode_so_they_can_be_refused() {
		let mut v1 = vec![0];
		v1.extend_from_slice(&1u32.to_le_bytes());
		let window = ClientKind::Window;
		let first = String::new;
		assert_eq!(
			Request::decode(&v1),
			Ok(Request::Hello { version: 1, identity: None, kind: window, window: first() })
		);
		// Version 2 added the identity, not the kind.
		let mut v2 = vec![0];
		v2.extend_from_slice(&2u32.to_le_bytes());
		v2.push(0);
		assert_eq!(
			Request::decode(&v2),
			Ok(Request::Hello { version: 2, identity: None, kind: window, window: first() })
		);
		// And the first window's hello is laid out as version 2's, so an
		// older daemon decodes it and refuses it rather than dropping it.
		let mut v3 = vec![0];
		v3.extend_from_slice(&VERSION.to_le_bytes());
		v3.push(0);
		assert_eq!(
			Request::Hello { version: VERSION, identity: None, kind: window, window: first() }
				.encode(),
			v3
		);
	}

	#[test]
	fn a_state_file_from_before_window_keys_gives_its_structure_to_the_first_window() {
		let state = State {
			next_block: 1 << 32,
			layouts:    BTreeMap::from([
				(String::new(), String::from("{\"spaces\":[1]}")),
				(String::from("2"), String::from("{\"spaces\":[2]}")),
			]),
			theme:      Vec::new(),
			surfaces:   None,
			panes:      Vec::new(),
		};
		assert_eq!(State::decode(&state.encode()), Ok(state.clone()));
		// The same file as `TDS6` wrote it: one structure where the window
		// structures are.
		let mut v6 = STATE_MAGIC_V6.to_vec();
		v6.extend_from_slice(&state.next_block.to_le_bytes());
		let layout = "{\"spaces\":[1]}";
		v6.extend_from_slice(&u32::try_from(layout.len()).unwrap().to_le_bytes());
		v6.extend_from_slice(layout.as_bytes());
		let current = state.encode();
		// Theme, surfaces and the pane count, as both versions write them.
		let windows: usize = state
			.layouts
			.iter()
			.map(|(k, v)| 8 + k.len() + v.len())
			.sum();
		let at = STATE_MAGIC.len() + 8 + 4 + windows;
		v6.extend_from_slice(&current[at..]);
		let old = State::decode(&v6).expect("a TDS6 file reads");
		assert_eq!(
			old.layouts,
			BTreeMap::from([(String::new(), String::from(layout))]),
			"its one structure is the first window's"
		);
	}

	#[test]
	fn a_state_file_keeps_each_panes_keep_open_flag_prompt_style_arguments_and_session_file() {
		let pane = |pane, keep_open, prompt| PaneState {
			pane,
			program: String::from("/bin/zsh"),
			args: vec![String::from("-l"), String::from("-c"), String::from("omp")],
			omp_session_file: (pane == 2).then(|| String::from("/tmp/a b.jsonl")),
			cwd: String::from("/tmp"),
			width: 640,
			height: 480,
			identity: Identity::local(),
			cols: 80,
			rows: 24,
			exited: Some(0),
			keep_open,
			prompt,
			screen: b"\x1b[Hx".to_vec(),
			history: Vec::new(),
		};
		let state = State {
			next_block: 3 << 32,
			layouts:    BTreeMap::from([(String::new(), String::from("{}"))]),
			theme:      Vec::new(),
			surfaces:   Some(SurfaceEnv { lenses: true, dark: true, ..SurfaceEnv::default() }),
			panes:      vec![
				pane(1, true, None),
				pane(2, false, Some(PromptStyle::Imported)),
				pane(3, false, Some(PromptStyle::Starship)),
			],
		};
		assert_eq!(State::decode(&state.encode()), Ok(state));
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
			layout:  Some(String::from("{\"spaces\":[1]}")),
			panes:   Vec::new(),
			clients: Vec::new(),
		};
		let json = serde_json::to_value(&inspect).expect("serializes");
		assert_eq!(json["layout"]["spaces"][0], 1);
		let event =
			serde_json::to_value(Event::PaneExited { pane: 4, status: 2 }).expect("serializes");
		assert_eq!(event, serde_json::json!({"event": "pane_exited", "pane": 4, "status": 2}));
	}

	#[test]
	fn empty_or_oversized_identity_chains_are_malformed() {
		let mut empty = Reply::Identity(Identity::local()).encode();
		empty.truncate(1);
		empty.extend_from_slice(&0u32.to_le_bytes());
		assert_eq!(Reply::decode(&empty), Err(Malformed));
		let long = Identity {
			hops: vec![Identity::local().hops[0].clone(); crate::daemon::identity::MAX_HOPS + 1],
		};
		assert_eq!(Reply::decode(&Reply::Identity(long).encode()), Err(Malformed));
	}

	#[test]
	fn themes_round_trip() {
		let mut theme = Theme::default();
		theme.palette[3] = Rgb8([1, 2, 3]);
		theme.background = Rgb8([9, 9, 9]);
		theme.cursor = Some(Rgb8([4, 5, 6]));
		theme.selection_background = None;
		let back = decode_theme(&encode_theme(&theme)).expect("decodes");
		assert_eq!(
			(back.palette, back.background, back.cursor),
			(theme.palette, theme.background, theme.cursor)
		);
		assert_eq!(back.selection_background, None);
		assert!(decode_theme(b"short").is_none());
	}

	#[test]
	fn truncated_trailing_and_unknown_payloads_are_rejected() {
		let payload = Request::Input { pane: 1, bytes: b"abc".to_vec() }.encode();
		assert_eq!(Request::decode(&payload[..payload.len() - 1]), Err(Malformed));
		let mut longer = payload;
		longer.push(0);
		assert_eq!(Request::decode(&longer), Err(Malformed));
		assert_eq!(Reply::decode(&[99]), Err(Malformed));
		let huge = u32::try_from(MAX_FRAME + 1).expect("fits").to_le_bytes();
		assert!(read_frame(&mut huge.as_slice()).is_err());
	}
}
