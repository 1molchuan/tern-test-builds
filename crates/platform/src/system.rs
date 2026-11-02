//! System integration beyond the window (Electron's `shell`, `Notification`,
//! `app.dock`, `globalShortcut`, `powerMonitor`, `powerSaveBlocker`,
//! `screen`, `systemPreferences` and `clipboard`): the vocabulary of the
//! matching [`Host`](crate::Host) methods and events.
//!
//! Accessibility preferences are queried at window attach and observed on
//! change: macOS uses `NSWorkspace` and iOS uses `UIKit` for all four signals;
//! browsers use matchMedia for motion, transparency and contrast (no standard
//! Differentiate Without Color signal). Windows uses client-area animation,
//! High Contrast and Transparency Effects settings, but exposes no separate
//! Differentiate Without Color signal here. Linux uses the settings portal's
//! contrast and GNOME animation switch asynchronously; transparency and
//! Differentiate Without Color remain unavailable, not inferred from theme.
//! Missing signals read false, meaning no observed preference, not support.

use std::fmt;

use crate::{Clipboard, ClipboardData, Host, Rect};

/// Why a host service did not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
	/// The platform (or this build of the app, e.g. an unbundled macOS
	/// binary for notifications) lacks the service.
	Unsupported,
	/// The system refused; its message.
	Failed(String),
	/// A secret store is locked and was not unlocked (its prompt dismissed,
	/// never shown or left unanswered), or it denied access; its message. A
	/// read failing so found the item: it exists, unlike after
	/// [`Self::Failed`].
	Locked(String),
}

impl fmt::Display for HostError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unsupported => f.write_str("not supported on this platform"),
			Self::Failed(message) | Self::Locked(message) => f.write_str(message),
		}
	}
}

impl std::error::Error for HostError {}

/// Semantic haptic patterns supported by AppKit's public feedback manager.
/// These are not sounds or private sensory-effect assets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HapticFeedback {
	/// A dragged or adjusted value reached an alignment point.
	Alignment,
	/// A discrete level or threshold changed.
	LevelChange,
	/// A general tactile acknowledgement.
	Generic,
}

impl HapticFeedback {
	/// Stable name used by system request logs.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Alignment => "alignment",
			Self::LevelChange => "level-change",
			Self::Generic => "generic",
		}
	}
}

/// What the feedback backend can truthfully report without playing anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HapticCapability {
	/// There is no haptic backend for these patterns.
	Unsupported,
	/// AppKit accepts requests, but exposes no public hardware-capability or
	/// delivery query. A request may be silent on non-haptic hardware or when
	/// the user disables trackpad feedback. This is not verified support.
	Unverified,
	/// A document not attached to a host; headless scenarios supply replies.
	#[default]
	Simulated,
}

impl HapticCapability {
	/// Stable name used by system inspection.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Unsupported => "unsupported",
			Self::Unverified => "unverified",
			Self::Simulated => "simulated",
		}
	}
}

/// The strongest acknowledgement AppKit's public API can provide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HapticOutcome {
	/// Submitted to the system, not proof that hardware produced feedback.
	Submitted,
}

impl crate::Host {
	/// Reports backend capability without triggering haptics. AppKit cannot
	/// detect unavailable hardware through its public feedback API; other
	/// backends explicitly report unsupported, never simulated success.
	pub const fn haptic_capability(&self) -> HapticCapability {
		#[cfg(target_os = "macos")]
		{
			HapticCapability::Unverified
		}
		#[cfg(not(target_os = "macos"))]
		{
			HapticCapability::Unsupported
		}
	}

	/// Requests a public semantic haptic. AppKit honors the user's trackpad
	/// feedback settings; this does not mutate preferences or play a sound.
	///
	/// # Errors
	/// [`HostError::Unsupported`] on backends without these patterns.
	/// AppKit exposes neither a hardware-availability query nor a delivery
	/// result: its acknowledgement means submitted, not physically delivered.
	#[cfg_attr(
		not(target_os = "macos"),
		expect(
			clippy::missing_const_for_fn,
			reason = "the macOS body calls AppKit; one signature for every host"
		)
	)]
	pub fn haptic(&mut self, feedback: HapticFeedback) -> Result<HapticOutcome, HostError> {
		#[cfg(target_os = "macos")]
		{
			use objc2_app_kit::{
				NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
				NSHapticFeedbackPerformer,
			};
			let pattern = match feedback {
				HapticFeedback::Alignment => NSHapticFeedbackPattern::Alignment,
				HapticFeedback::LevelChange => NSHapticFeedbackPattern::LevelChange,
				HapticFeedback::Generic => NSHapticFeedbackPattern::Generic,
			};
			NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
				pattern,
				NSHapticFeedbackPerformanceTime::Default,
			);
			Ok(HapticOutcome::Submitted)
		}
		#[cfg(not(target_os = "macos"))]
		{
			let _ = feedback;
			Err(HostError::Unsupported)
		}
	}
}

/// A system notification (Notification Center, Windows toasts, the web
/// Notification API). Posting one with the same [`id`](Self::id) replaces
/// it.
#[cfg(feature = "notifications")]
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

/// The host's clipboard: [`Host::clipboard_text`], [`Host::clipboard`],
/// [`Host::clipboard_types`] and [`Host::clipboard_flavors`].
impl Clipboard for Host {
	fn text(&self) -> Option<String> {
		self.clipboard_text()
	}

	fn data(&self) -> ClipboardData {
		self.clipboard()
	}

	fn types(&self) -> Vec<String> {
		self.clipboard_types()
	}

	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		self.clipboard_flavors(types)
	}
}
