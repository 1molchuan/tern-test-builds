//! UI-free screen sharing: a host shares one of its displays, a viewer shows
//! it and sends input back.
//!
//! The host runs a [`Server`] per viewer. It opens a [`source::Source`] (the
//! platform's capture stream plus input injection into the desktop), keeps
//! the frame it last sent and answers [`proto::Request`]s with
//! [`proto::Event`]s: the host's displays, then frames of the tiles that
//! changed (scaled down to fit the viewer, lossless, or JPEG for
//! photographic tiles when the viewer allows it), the pointer's shape and
//! position, and clipboard text. Frames flow under credit: the viewer
//! acknowledges each frame it showed ([`proto::Request::Ack`]) and the server
//! keeps at most [`proto::WINDOW`] unacknowledged, merging what changes
//! meanwhile, so a slow link gets fewer, newer frames instead of a queue.
//!
//! The viewer keeps a [`Mirror`]: frames decode into it on whatever thread
//! receives them, and the front end takes only the regions that changed.
//!
//! Input speaks the shared display's own pixels and USB HID key codes
//! ([`keys::Code`]). Each event carries the [`Mods`] the viewer holds; the
//! server presses and releases modifier keys to match, and releases every
//! key and button it holds when the viewer lets go
//! ([`proto::Request::Release`]) or leaves.
//!
//! Hosts: macOS (`ScreenCaptureKit`, Quartz events), Windows (DXGI desktop
//! duplication, `SendInput`), Linux on X11 (`MIT-SHM`, `XDamage`, `XFixes`,
//! `XTEST`) and on Wayland (the desktop portal's `ScreenCast` and
//! `RemoteDesktop` over `PipeWire`). [`SUPPORTED`] says whether this target
//! can host at all; with `STENCIL_SCREEN_SOURCE=synthetic` in the host's
//! environment every session shares a deterministic test pattern instead
//! (goldens, tests).
//!
//! ```no_run
//! # #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
//! # {
//! use std::sync::Arc;
//!
//! use stencil_screen::{Mirror, Server, proto};
//!
//! // Host: one engine per viewer; `wake` says events wait.
//! let server = Server::start(Arc::new(|| {})).expect("thread");
//! server.send(proto::Request::Open(proto::Open::default()));
//! // Viewer: frames go through the mirror, the rest to the front end.
//! let mirror = Mirror::new();
//! while let Some(event) = server.try_recv() {
//! 	if let Some(event) = mirror.apply(event) {
//! 		println!("{event:?}");
//! 	}
//! }
//! # }
//! ```

use std::{fmt, sync::Arc};

pub mod keys;
mod mirror;
mod pb;
pub mod proto;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod scale;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod server;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod source;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod stream;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod synthetic;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(windows, test))]
mod win;

pub use mirror::{Mirror, Region};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use server::Server;

/// Whether this target can host a screen ([`Server`] and [`source`] exist).
/// Every target can view one ([`Mirror`]).
pub const SUPPORTED: bool =
	cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")));

/// Wakes the side that drains a [`Server`]'s events.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// A rectangle of pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
	/// Left edge.
	pub x:      u32,
	/// Top edge.
	pub y:      u32,
	/// Width.
	pub width:  u32,
	/// Height.
	pub height: u32,
}

/// The host's operating system: which chords copy and paste there, how its
/// keys are labelled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Os {
	/// macOS (⌘ copies and pastes).
	#[default]
	Mac,
	/// Windows (Ctrl).
	Windows,
	/// Linux (Ctrl).
	Linux,
}

/// One display a host can share.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
	/// Stable id on its host: the `CGDirectDisplayID` on macOS, the output's
	/// device name on Windows (`\\.\DISPLAY1`), the `RandR` output name on X11
	/// (`DP-1`), `portal` on Wayland (the host picks in the portal's dialog).
	pub id:      String,
	/// What people call it ("Built-in Retina Display", "DELL U2720Q").
	pub name:    String,
	/// Width in pixels as captured.
	pub width:   u32,
	/// Height in pixels as captured.
	pub height:  u32,
	/// Pixels per point (2 on a Retina display).
	pub scale:   f32,
	/// The host's main display (the one a session without a choice shares).
	pub primary: bool,
}

/// Modifier keys held, as a viewer reports them with each input event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods(pub u8);

impl Mods {
	/// Option / Alt.
	pub const ALT: Self = Self(4);
	/// Control.
	pub const CONTROL: Self = Self(2);
	/// Command / Windows / Super.
	pub const META: Self = Self(8);
	/// No modifier.
	pub const NONE: Self = Self(0);
	/// Shift.
	pub const SHIFT: Self = Self(1);

	/// Whether every modifier of `other` is held.
	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}
}

impl std::ops::BitOr for Mods {
	type Output = Self;

	fn bitor(self, rhs: Self) -> Self {
		Self(self.0 | rhs.0)
	}
}

/// A pointer button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
	/// The primary (left) button.
	Left,
	/// The middle button (wheel click).
	Middle,
	/// The secondary (right) button.
	Right,
	/// The back side button.
	Back,
	/// The forward side button.
	Forward,
}

impl Button {
	/// Every button, in [`Buttons`] bit order.
	pub const ALL: [Self; 5] = [Self::Left, Self::Middle, Self::Right, Self::Back, Self::Forward];

	/// Its bit in [`Buttons`].
	pub const fn bit(self) -> Buttons {
		Buttons(1 << self as u8)
	}
}

/// Pointer buttons held, as a mask of [`Button::bit`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Buttons(pub u8);

impl Buttons {
	/// Whether `button` is held.
	pub const fn has(self, button: Button) -> bool {
		self.0 & button.bit().0 != 0
	}
}

/// Why sharing (or input) failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FailureKind {
	/// The host's privacy settings refuse screen capture (macOS Screen
	/// Recording, a declined portal dialog).
	CapturePermission,
	/// The host refuses injected input (macOS Accessibility, a portal session
	/// without pointer and keyboard access).
	InputPermission,
	/// This host cannot share a screen (no graphical session, a compositor
	/// without the portal, a build without the platform's libraries).
	Unsupported,
	/// The display went away (unplugged, the session locked or ended).
	DisplayGone,
	/// Anything else.
	Other,
}

/// A failure with what the host said about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
	/// What failed.
	pub kind:    FailureKind,
	/// The host's explanation, for people.
	pub message: String,
}

impl Failure {
	/// A failure of `kind`.
	pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
		Self { kind, message: message.into() }
	}
}

impl fmt::Display for Failure {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.message)
	}
}

impl std::error::Error for Failure {}
