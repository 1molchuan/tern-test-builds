//! macOS hosting: `ScreenCaptureKit` capture, Quartz event injection.
//!
//! [`displays`] asks `ScreenCaptureKit` what it may capture and names each
//! display after its `NSScreen`; [`open`] starts an `SCStream` of one
//! ([`capture`]), a thread that follows the pointer and the display layout
//! ([`watch`]), and returns a [`Source`] that posts Quartz events at the HID
//! level ([`input`]) and reads and writes the general pasteboard
//! ([`clipboard`]).
//!
//! Both halves need the person's consent: Screen Recording for capture
//! (asked once per process, then [`FailureKind::CapturePermission`]) and
//! Accessibility for input (asked before the first injection, then
//! [`FailureKind::InputPermission`]).

mod capture;
mod clipboard;
mod input;
mod watch;

use std::{
	sync::atomic::{AtomicBool, Ordering},
	time::Duration,
};

use block2::RcBlock;
use objc2::{
	class, msg_send,
	rc::{Retained, autoreleasepool},
	runtime::AnyObject,
};
use objc2_core_graphics::{
	CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGError,
	CGGetActiveDisplayList, CGMainDisplayID, CGPreflightScreenCaptureAccess,
	CGRequestScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, ns_string};
use objc2_screen_capture_kit::{
	SCDisplay, SCShareableContent, SCStreamErrorCode, SCStreamErrorDomain,
};

use crate::{
	Display, Failure, FailureKind,
	keys::Code,
	source::{Sink, Source},
};

/// How long `ScreenCaptureKit` may take to answer before sharing gives up.
const ANSWER: Duration = Duration::from_secs(10);

/// The displays `ScreenCaptureKit` can capture, the main one first.
///
/// # Errors
///
/// [`FailureKind::CapturePermission`] without Screen Recording consent (the
/// first call of a process asks for it), [`FailureKind::Unsupported`] when
/// there is no display (no graphical session), [`FailureKind::Other`] when
/// `ScreenCaptureKit` fails otherwise.
pub fn displays() -> Result<Vec<Display>, Failure> {
	let _span = tracing::debug_span!("screen_displays").entered();
	let content = shareable()?;
	let main = CGMainDisplayID();
	let names = screen_names();
	let mut ids: Vec<CGDirectDisplayID> =
		content.displays.iter().map(|display| display.id).collect();
	// Stable: the main display first, the others in ScreenCaptureKit's order.
	ids.sort_by_key(|&id| id != main);
	let list: Vec<Display> = ids
		.iter()
		.enumerate()
		.map(|(index, &id)| {
			let geometry = Geometry::of(id);
			let name = names
				.iter()
				.find(|(number, _)| *number == id)
				.map_or_else(|| format!("Display {}", index + 1), |(_, name)| name.clone());
			#[expect(clippy::cast_possible_truncation, reason = "a display's scale is a small number")]
			let scale = geometry.scale as f32;
			Display {
				id: id.to_string(),
				name,
				width: geometry.width,
				height: geometry.height,
				scale,
				primary: id == main,
			}
		})
		.collect();
	if list.is_empty() {
		return Err(Failure::new(FailureKind::Unsupported, "This Mac has no display to share"));
	}
	Ok(list)
}

/// Starts capturing `display` into `sink`.
///
/// # Errors
///
/// As [`displays`], plus [`FailureKind::DisplayGone`] for a display this
/// Mac no longer has and [`FailureKind::Other`] when the stream cannot start.
pub fn open(display: &Display, sink: Sink) -> Result<Box<dyn Source>, Failure> {
	let _span = tracing::debug_span!("screen_open").entered();
	let id: CGDirectDisplayID = display.id.parse().map_err(|_| gone())?;
	let content = shareable()?;
	let target = content.find(id).ok_or_else(gone)?;
	let geometry = Geometry::of(id);
	let cursor = watch::cursor_supported();
	let capture = capture::Capture::start(&target, id, geometry, !cursor, sink.clone())?;
	let watch = watch::Watch::start(id, geometry, cursor, sink)?;
	Ok(Box::new(MacSource {
		input: input::Injector::new(id, geometry),
		clipboard: clipboard::Clipboard::new(),
		watch,
		capture,
	}))
}

/// A display being shared: the stream, the pointer watch, and input and
/// clipboard access. Dropping it stops capture and the watch's thread before
/// it returns.
struct MacSource {
	/// Posts input events.
	input:     input::Injector,
	/// The general pasteboard.
	clipboard: clipboard::Clipboard,
	/// Follows the pointer and the display layout.
	#[expect(dead_code, reason = "only held to stop it on drop")]
	watch:     watch::Watch,
	/// The `SCStream`.
	#[expect(dead_code, reason = "only held to stop it on drop")]
	capture:   capture::Capture,
}

impl Source for MacSource {
	fn motion(&mut self, x: f32, y: f32) -> Result<(), Failure> {
		self.input.motion(x, y)
	}

	fn button(&mut self, button: crate::Button, down: bool) -> Result<(), Failure> {
		self.input.button(button, down)
	}

	fn wheel(&mut self, dx: f32, dy: f32, lines: bool) -> Result<(), Failure> {
		self.input.wheel(dx, dy, lines)
	}

	fn key(&mut self, code: Code, down: bool) -> Result<(), Failure> {
		self.input.key(code, down)
	}

	fn text(&mut self, text: &str) -> Result<(), Failure> {
		self.input.text(text)
	}

	fn clipboard(&mut self) -> Option<String> {
		self.clipboard.changed()
	}

	fn set_clipboard(&mut self, text: &str) -> Result<(), Failure> {
		self.clipboard.set(text)
	}
}

/// Where a display sits and how dense it is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry {
	/// Width in native pixels.
	width:  u32,
	/// Height in native pixels.
	height: u32,
	/// Pixels per point.
	scale:  f64,
}

impl Geometry {
	/// `display`'s current size: its bounds in points times its mode's
	/// backing scale (1 when the mode is unknown).
	fn of(display: CGDirectDisplayID) -> Self {
		let bounds = CGDisplayBounds(display);
		let mode = CGDisplayCopyDisplayMode(display);
		let points = CGDisplayMode::width(mode.as_deref());
		let pixels = CGDisplayMode::pixel_width(mode.as_deref());
		#[expect(clippy::cast_precision_loss, reason = "display sides are far below 2^52")]
		let scale = if points > 0 && pixels > 0 {
			pixels as f64 / points as f64
		} else {
			1.0
		};
		Self { width: px(bounds.size.width * scale), height: px(bounds.size.height * scale), scale }
	}
}

/// Most displays [`active_displays`] lists.
const MAX_DISPLAYS: u32 = 32;

/// The displays that are on (connected, awake, not mirrored away).
fn active_displays() -> Vec<CGDirectDisplayID> {
	let mut ids = [0; MAX_DISPLAYS as usize];
	let mut count = 0;
	// SAFETY: `ids` has room for `MAX_DISPLAYS` ids; `count` is a valid
	// place to write.
	let error = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS, ids.as_mut_ptr(), &raw mut count) };
	if error != CGError::Success {
		return Vec::new();
	}
	ids.into_iter().take(count as usize).collect()
}

/// A length in points times scale, as whole pixels.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "clamped to u32's range"
)]
fn px(length: f64) -> u32 {
	length.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// What `ScreenCaptureKit` lists: the displays (`SCDisplay`s and their ids).
struct Shareable {
	/// Each display `ScreenCaptureKit` can capture.
	displays: Vec<Shared>,
}

/// One `SCDisplay`.
struct Shared {
	/// Its `CGDirectDisplayID`.
	id:      CGDirectDisplayID,
	/// The display, for a content filter.
	display: Retained<SCDisplay>,
}

impl Shareable {
	/// The display with `id`.
	fn find(&self, id: CGDirectDisplayID) -> Option<Retained<SCDisplay>> {
		self
			.displays
			.iter()
			.find(|shared| shared.id == id)
			.map(|shared| shared.display.clone())
	}
}

/// Something a completion handler hands to the thread waiting for it.
struct Handoff<T>(T);

// SAFETY: ScreenCaptureKit's completion handlers run on its own queues and
// hand their results (immutable `SCShareableContent` snapshots, `NSError`s)
// to whatever thread asked; the receiver is their only user afterwards.
#[expect(clippy::non_send_fields_in_send_ty, reason = "see the safety comment")]
unsafe impl<T> Send for Handoff<T> {}

/// Asks `ScreenCaptureKit` what this process may capture, waiting for its
/// answer.
fn shareable() -> Result<Shareable, Failure> {
	capture_access()?;
	// Connects the process to the window server before ScreenCaptureKit
	// asks it anything (command-line processes have no `NSApplication`).
	let _ = CGMainDisplayID();
	let (tx, rx) = crossbeam_channel::bounded::<Handoff<Result<Shareable, Failure>>>(1);
	let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
		// SAFETY: the handler's arguments are valid objects or null for its
		// duration; retaining keeps them past it.
		let (content, error) = unsafe { (Retained::retain(content), Retained::retain(error)) };
		let result = match (content, error) {
			(Some(content), _) => Ok(autoreleasepool(|_| {
				// SAFETY: a plain getter.
				let displays = unsafe { content.displays() };
				let displays = displays
					.iter()
					.map(|display| {
						// SAFETY: a plain getter.
						let id = unsafe { display.displayID() };
						Shared { id, display }
					})
					.collect();
				Shareable { displays }
			})),
			(None, Some(error)) => Err(capture_failure(&error)),
			(None, None) => Err(Failure::new(FailureKind::Other, "ScreenCaptureKit listed nothing")),
		};
		let _ = tx.try_send(Handoff(result));
	});
	// SAFETY: the handler matches the method's block type and lives as long
	// as ScreenCaptureKit keeps it (it copies the block).
	unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
	match rx.recv_timeout(ANSWER) {
		Ok(Handoff(result)) => result,
		Err(_) => Err(Failure::new(FailureKind::Other, "ScreenCaptureKit did not answer")),
	}
}

/// Set once this process asked for Screen Recording consent.
static CAPTURE_ASKED: AtomicBool = AtomicBool::new(false);

/// Whether this process may capture the screen; asks the person the first
/// time it may not.
fn capture_access() -> Result<(), Failure> {
	if CGPreflightScreenCaptureAccess() {
		return Ok(());
	}
	if !CAPTURE_ASKED.swap(true, Ordering::Relaxed) && CGRequestScreenCaptureAccess() {
		return Ok(());
	}
	Err(capture_denied())
}

/// The failure of a process without Screen Recording consent.
fn capture_denied() -> Failure {
	Failure::new(
		FailureKind::CapturePermission,
		"This Mac does not allow Tern to record its screen. Open System Settings › Privacy & \
		 Security › Screen & System Audio Recording, allow Tern, then try again.",
	)
}

/// The failure of a display this Mac no longer has.
fn gone() -> Failure {
	Failure::new(FailureKind::DisplayGone, "The display is no longer connected")
}

/// What a `ScreenCaptureKit` `error` means for sharing.
fn capture_failure(error: &NSError) -> Failure {
	// SAFETY: an immutable ScreenCaptureKit constant.
	let ours = &*error.domain() == unsafe { SCStreamErrorDomain };
	let code = SCStreamErrorCode(error.code());
	if (ours && code == SCStreamErrorCode::UserDeclined) || !CGPreflightScreenCaptureAccess() {
		capture_denied()
	} else if ours
		&& matches!(code, SCStreamErrorCode::NoCaptureSource | SCStreamErrorCode::SystemStoppedStream)
	{
		Failure::new(FailureKind::DisplayGone, "The display stopped (disconnected, asleep or locked)")
	} else if ours && code == SCStreamErrorCode::UserStopped {
		Failure::new(FailureKind::Other, "Sharing was stopped on the host")
	} else {
		Failure::new(FailureKind::Other, error.localizedDescription().to_string())
	}
}

/// Each `NSScreen`'s display id and localized name.
///
/// `NSScreen`'s typed API is main-thread only, but the daemon lists
/// displays from a session's thread and never runs `NSApplication`: these
/// read-only class and property queries go through the runtime instead.
fn screen_names() -> Vec<(CGDirectDisplayID, String)> {
	autoreleasepool(|_| {
		// SAFETY: `+[NSScreen screens]` returns an array of `NSScreen`s.
		let screens: Retained<NSArray<AnyObject>> = unsafe { msg_send![class!(NSScreen), screens] };
		screens
			.iter()
			.filter_map(|screen| {
				// SAFETY: `deviceDescription` returns a dictionary keyed by
				// strings; `localizedName` a string.
				let (description, name): (
					Retained<NSDictionary<NSString, AnyObject>>,
					Retained<NSString>,
				) = unsafe {
					(msg_send![&screen, deviceDescription], msg_send![&screen, localizedName])
				};
				let number = description.objectForKey(ns_string!("NSScreenNumber"))?;
				let number = number.downcast::<NSNumber>().ok()?;
				Some((number.unsignedIntValue(), name.to_string()))
			})
			.collect()
	})
}
