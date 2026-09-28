//! System integration beyond the window (Electron's `shell`, `Notification`,
//! `app.dock`, `globalShortcut`, `powerMonitor`, `powerSaveBlocker`,
//! `screen`, `systemPreferences` and `clipboard`): the vocabulary of the
//! matching [`Host`](crate::Host) methods and events.

use std::{fmt, path::PathBuf};

use crate::{Image, Rect};

/// Why a host service did not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
	/// The platform (or this build of the app, e.g. an unbundled macOS
	/// binary for notifications) lacks the service.
	Unsupported,
	/// The system refused; its message.
	Failed(String),
}

impl fmt::Display for HostError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unsupported => f.write_str("not supported on this platform"),
			Self::Failed(message) => f.write_str(message),
		}
	}
}

impl std::error::Error for HostError {}

/// A system notification (Notification Center, Windows toasts, the web
/// Notification API). Posting one with the same [`id`](Self::id) replaces
/// it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notification {
	/// App-chosen identity: reported when clicked, used to replace or
	/// remove it.
	pub id:       String,
	/// Bold first line.
	pub title:    String,
	/// Second line (macOS).
	pub subtitle: Option<String>,
	/// Body text.
	pub body:     String,
	/// Buttons as (action id, label) (macOS, Windows).
	pub actions:  Vec<(String, String)>,
	/// Posts without a sound.
	pub silent:   bool,
}

/// The Dock or taskbar icon's progress indicator.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Progress {
	/// No indicator.
	#[default]
	None,
	/// Determinate, `0.0..=1.0`.
	Normal(f64),
	/// Busy without a known amount.
	Indeterminate,
	/// Stopped by an error, at the given fraction (red on Windows).
	Error(f64),
	/// Paused at the given fraction (yellow on Windows).
	Paused(f64),
}

/// A power or session change ([`Event::Power`](crate::Event::Power)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerEvent {
	/// The system is going to sleep.
	Suspend,
	/// The system woke up.
	Resume,
	/// The session was locked (screen lock, fast user switch away).
	Lock,
	/// The session was unlocked.
	Unlock,
}

/// What [`Host::prevent_sleep`](crate::Host::prevent_sleep) keeps awake.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeepAwake {
	/// The system (the display may still sleep).
	System,
	/// The system and the display.
	Display,
}

/// A connected display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Display {
	/// Frame in screen points (top-left origin of the primary display).
	pub frame:     Rect,
	/// Usable area without menu bar, Dock or taskbar.
	pub work_area: Rect,
	/// Device pixels per point.
	pub scale:     f64,
	/// Holds the menu bar / is the primary monitor.
	pub primary:   bool,
}

/// Clipboard contents in several flavors (Electron's `clipboard` read/write
/// of text, HTML, images and files).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipboardData {
	/// Plain text.
	pub text:  Option<String>,
	/// HTML markup (a fragment).
	pub html:  Option<String>,
	/// A bitmap.
	pub image: Option<Image>,
	/// File paths (macOS, Windows).
	pub files: Vec<PathBuf>,
}

impl ClipboardData {
	/// Whether no flavor is present.
	pub const fn is_empty(&self) -> bool {
		self.text.is_none() && self.html.is_none() && self.image.is_none() && self.files.is_empty()
	}
}
