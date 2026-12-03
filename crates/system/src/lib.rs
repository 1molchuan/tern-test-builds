//! A document's system integration as a `stencil-window` extension
//! (Electron's `dialog`, `shell`, `Notification`, clipboard writes, Dock /
//! taskbar and window state, recent documents, `globalShortcut`,
//! `powerSaveBlocker`, accent color and displays, `ShareMenu`, URL-scheme /
//! file-type registration, privacy permissions, a global input monitor and
//! sounds).
//!
//! The app keeps a [`System`] in each document that uses it and calls it
//! from any handler without a [`Host`](stencil_platform::Host); the
//! document implements [`HasSystem`] and lists [`service`] in its
//! `Doc::SERVICES`, and the app registers the [`Integration`] extension
//! (`#[app(extensions = [..., stencil_system::Integration])]`). After every
//! event, wake and frame the extension pushes the requests to the window's
//! host (state only when it changed). A dialog's answer runs the
//! continuation its `*_then` call gave; the other answers (notification
//! clicks, files and URLs to open, second launches, global shortcuts, power
//! and accent changes, failed calls) arrive at [`HasSystem::system_event`]
//! on every driver.
//!
//! Headless sessions record every request (the `system` command) and
//! answer them deterministically through the extension's words ([`commands`]:
//! `dialog open /a`, `dialog button 1 checked`, `notification-click ID`,
//! `global-shortcut ACCEL`, `global-input key`, `permission accessibility
//! on`, `open-files`, `receive PATH`, `power lock`, `push-token TOKEN`,
//! `live-activity-answer ID ASK ANSWER`, `share-finish SERVICE`, …);
//! registration there only flips the recorded state.
//!
//! ```ignore
//! // In a click handler:
//! let pick = OpenDialog { multiple: true, ..OpenDialog::default() };
//! notes.system.open_dialog_then(pick, |notes: &mut Notes, result| {
//! 	if let DialogResult::Open { files, .. } = result {
//! 		notes.import_files(&files);
//! 	}
//! });
//! notes.system.set_badge(Some("3"));
//!
//! impl Doc for Notes {
//! 	const SERVICES: &'static [stencil_window::Service] = &[stencil_system::service::<Self>()];
//! }
//!
//! impl HasSystem for Notes {
//! 	fn system(&mut self) -> &mut System {
//! 		&mut self.system
//! 	}
//!
//! 	fn system_event(&mut self, event: &SystemEvent) {
//! 		match event {
//! 			SystemEvent::Failed { error, .. } => self.toast(error.to_string()),
//! 			_ => {},
//! 		}
//! 	}
//! }
//!
//! // Headless: `click .import`, then `dialog open /tmp/a.md /tmp/b.md`.
//! ```

use std::any::Any;

#[cfg(native)]
pub mod commands;
mod extension;
mod i18n;
mod system;

pub use extension::Integration;
pub use stencil_platform::{
	AppPhase, Contents, DialogId, DialogResult, Display, FileFilter, GlobalInput, HapticCapability,
	HapticFeedback, HapticOutcome, KeepAwake, LiveActivity, LiveActivityEnd, MessageBox,
	MessageKind, Notification, NotificationAction, NotificationChannel, OpenDialog, Permission,
	Pick, PickSource, PowerEvent, Progress, PushKey, PushService, PushToken, SaveDialog, Sound,
};
pub use system::{Call, HapticId, System, SystemEvent};

/// A document with system integration: it keeps a [`System`] and hears what
/// the system tells it. Listed in the document's `Doc::SERVICES` through
/// [`service`].
pub trait HasSystem {
	/// The document's [`System`].
	fn system(&mut self) -> &mut System;

	/// A system event: a notification click, files or a URL to open, a
	/// second launch, a global shortcut, a power or accent color change,
	/// changed displays, or a failed [`System`] call (every driver; headless
	/// through the extension's words).
	fn system_event(&mut self, _event: &SystemEvent) {}
}

/// How the extension finds a document's [`HasSystem`] among its services
/// ([`service`]).
pub(crate) struct SystemService(pub(crate) fn(&mut dyn Any) -> Option<&mut dyn HasSystem>);

/// The service entry for a document of type `T` with system integration.
struct Cast<T>(std::marker::PhantomData<T>);

impl<T: HasSystem + 'static> Cast<T> {
	/// `T`'s entry.
	const SERVICE: stencil_window::Service = &SystemService(cast::<T>);
}

/// `doc` as a `T`'s [`HasSystem`], when it is a `T`.
fn cast<T: HasSystem + 'static>(doc: &mut dyn Any) -> Option<&mut dyn HasSystem> {
	doc.downcast_mut::<T>().map(|doc| doc as &mut dyn HasSystem)
}

/// The entry a document of type `T` lists in its `Doc::SERVICES` so the
/// [`Integration`] extension reaches its [`HasSystem`].
#[must_use]
pub const fn service<T: HasSystem + 'static>() -> stencil_window::Service {
	Cast::<T>::SERVICE
}

/// Answers `doc`'s open dialog `id` with `result` as a driver does, without
/// one (tests): runs its continuation. Nothing happens for a dialog not open.
pub fn answer_dialog<T: HasSystem + 'static>(doc: &mut T, id: DialogId, result: DialogResult) {
	if let Some(then) = doc.system().resolve(id) {
		then.run(doc, result);
	}
}
