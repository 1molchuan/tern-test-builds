//! Tern's windows in one process. The session daemon keeps each window's
//! sessions apart by its window key ([`crate::daemon`]).
//!
//! New Window (⌘N) opens one with sessions of its own, the first window reopens
//! at launch the windows whose sessions the daemon still keeps, and ⌘Q in any
//! window has every window run its quit before the app quits. A window opens
//! only once this machine's daemon took it: a daemon from before windows of
//! their own hangs up on its hello, and a toast offers to restart it.
//!
//! The first window has the empty key; the others are numbered from 2,
//! never reusing a key this process opened or the daemon reported, and the
//! daemon gives a fresh window another when one of another Tern process
//! shows its key (as it does for a launch while Tern runs: every new window
//! has sessions of its own). Quitting keeps every window's sessions in the
//! daemon for the next launch, as does closing the last window, which
//! quits the app. Closing a window while others stay open closes it for
//! good ([`close`]): its programs end and it does not come back. Only the
//! first window carries the closed-beta gate and the updater. Each window's
//! title is its session's name, so Mission Control and the Window menu tell
//! them apart.

use std::{
	cell::RefCell,
	collections::{BTreeMap, BTreeSet},
};

use stencil_kit::ToastLevel;
use stencil_platform::Host;
use stencil_window::Wake;

use super::Tern;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::daemon::client::{Attach, ConnectError};

/// The control protocol's `target` name of the windows after the first
/// (`main`): it reaches the earliest of them still open.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const TARGET: &str = "window";

/// The process's windows.
#[derive(Default)]
struct Registry {
	/// Every window key this process opened or the daemon reported, so a
	/// new window never takes one.
	keys:      BTreeSet<String>,
	/// The open windows' slots and wakes.
	open:      Vec<(u64, Wake)>,
	/// The persistent session key of each live slot.
	open_keys: BTreeMap<u64, String>,
	/// The last slot given.
	next:      u64,
	/// A quit under way.
	quitting:  Option<Quitting>,
}

/// A quit under way: the window that asked runs its quit (and the
/// update's install or relaunch) last, after every other window ran its
/// own.
struct Quitting {
	/// The window that asked (`None` once it ran its quit, or closed).
	asker:    Option<u64>,
	/// The other windows that have not run their quit yet.
	due:      Vec<u64>,
	/// The last quit ran: the app quits.
	finished: bool,
}

thread_local! {
	/// This process's windows (they all run on the main thread).
	static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

/// This window among the process's windows (a [`Tern`] field).
#[derive(Default)]
pub struct Window {
	/// ⌘N asked for a new window; [`sync`] opens it.
	new:  bool,
	/// Its entry among the open windows, once it can be woken.
	slot: Option<Slot>,
}

/// A window's entry among the open windows, gone with the window.
struct Slot(u64);

impl Drop for Slot {
	fn drop(&mut self) {
		let id = self.0;
		// The registry may already be gone as the process exits.
		let wakes = REGISTRY
			.try_with(|registry| {
				let mut r = registry.borrow_mut();
				r.open.retain(|(slot, _)| *slot != id);
				r.open_keys.remove(&id);
				let Some(q) = &mut r.quitting else {
					return Vec::new();
				};
				q.due.retain(|&slot| slot != id);
				if q.asker == Some(id) {
					q.asker = None;
				}
				if !q.due.is_empty() || q.finished {
					return Vec::new();
				}
				// It was the one left to quit: whoever is left finishes.
				r.open.iter().map(|(_, wake)| wake.clone()).collect()
			})
			.unwrap_or_default();
		for wake in wakes {
			wake();
		}
	}
}

/// What a window does about quitting as it syncs ([`quitting`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quit {
	/// Nothing.
	No,
	/// Runs its own quit; another window quits the app later.
	Own,
	/// Runs its own quit, then quits the app.
	Last,
	/// Quits the app (its own quit ran already).
	App,
}

/// Registers the window `app`, woken by `wake`, among the open windows
/// (once it can be woken): its key is taken from now on.
pub fn attach(app: &mut Tern, wake: Wake) {
	let key = app.session.window_key().to_owned();
	let id = REGISTRY.with_borrow_mut(|r| {
		r.keys.insert(key.clone());
		r.next += 1;
		r.open_keys.insert(r.next, key);
		r.open.push((r.next, wake));
		r.next
	});
	app.windows.slot = Some(Slot(id));
}

/// Whether a persistent owner window is currently attached.
pub fn is_open_key(key: &str) -> bool {
	REGISTRY.with_borrow(|r| r.open_keys.values().any(|open| open == key))
}

/// The window keys of the process's open windows, in the order they opened
/// (a restart's replacement shows them: [`crate::update::relaunch`]).
pub fn open_keys() -> Vec<String> {
	REGISTRY.with_borrow(|r| r.open_keys.values().cloned().collect())
}

/// Whether closing window `app` now ends its sessions: another of the
/// process's windows stays open and no quit is under way. Closing the last
/// window quits the app, which keeps them for the next launch.
pub fn close_ends_sessions(app: &Tern) -> bool {
	let Some(id) = app.windows.slot.as_ref().map(|slot| slot.0) else {
		return false;
	};
	REGISTRY.with_borrow(|r| r.quitting.is_none() && r.open.iter().any(|(slot, _)| *slot != id))
}

/// Window `app` closes now, running its side of quitting first.
///
/// Closed notes within their Undo go, unsaved text and queued settings
/// saves are written, as for ⌘Q. It closes for good
/// ([`Session::close_window`]: its sessions end and no launch reopens it)
/// when [`close_ends_sessions`], else keeping them. The last open window
/// quits the app with it, so it also installs a downloaded build.
///
/// [`Session::close_window`]: crate::session::Session::close_window
pub fn close(app: &mut Tern) {
	let ends = close_ends_sessions(app);
	let last = alone(app);
	super::window::quit(app, last);
	if ends {
		app.session.close_window();
	}
}

/// Whether window `app` is the process's only open window (one that can't
/// be woken is on its own).
fn alone(app: &Tern) -> bool {
	let Some(id) = app.windows.slot.as_ref().map(|slot| slot.0) else {
		return true;
	};
	REGISTRY.with_borrow(|r| r.open.iter().all(|(slot, _)| *slot == id))
}

/// Whether window `app` can open another.
///
/// On the desktop, attached to this machine's daemon of this build (it keeps
/// the windows' sessions apart; an older build's may not read the new window's
/// hello), past the gate.
pub fn can_open(app: &Tern) -> bool {
	#[cfg(any(target_os = "macos", target_os = "linux"))]
	{
		app.session.attached() && !app.session.daemon_outdated() && !super::gate::is_shown(app)
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux")))]
	{
		let _ = app;
		false
	}
}

/// New Window (⌘N): [`sync`] opens it, or a toast says why it can't.
pub fn request(app: &mut Tern) {
	if can_open(app) {
		app.windows.new = true;
	} else {
		refuse(app);
	}
}

/// Says why window `app` can't open another ([`can_open`]).
fn refuse(app: &mut Tern) {
	#[cfg(not(target_arch = "wasm32"))]
	if super::daemon::outdated(app) {
		super::daemon::refuse_window(app);
		return;
	}
	let why = if app.session.attached() {
		"This machine's session daemon runs another build: restart it first"
	} else {
		"A window's sessions need this machine's session daemon"
	};
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Couldn't open a new window", why);
}

/// The lowest window key from 2 up that `taken` lacks.
fn lowest_free(taken: &BTreeSet<String>) -> String {
	let mut n = 2u64;
	loop {
		let key = n.to_string();
		if !taken.contains(&key) {
			return key;
		}
		n += 1;
	}
}

/// Opens what window `app` queued: the windows the daemon keeps sessions for
/// that no window shows (the first window, once it attached at launch), then
/// the one ⌘N asked for.
///
/// Titles the window after its session.
pub fn sync(app: &mut Tern, host: &mut Host) {
	#[cfg(any(target_os = "macos", target_os = "linux"))]
	{
		for key in app.session.take_reopen() {
			REGISTRY.with_borrow_mut(|r| {
				r.keys.insert(key.clone());
			});
			if let Err(error) = open(host, key, crate::session::home_dir(), Attach::Restore) {
				failed(app, "Couldn't reopen a window", &error);
			}
		}
		if std::mem::take(&mut app.windows.new) {
			// Taken once the window opens: a refused one leaves it free.
			let key = REGISTRY.with_borrow(|r| lowest_free(&r.keys));
			// Where the focused block is (on this machine), as a new tab
			// would start.
			let dir = app
				.session
				.focused()
				.filter(|p| p.cwd_host.is_none())
				.map(|p| p.cwd.clone())
				.filter(|dir| dir.is_dir())
				.unwrap_or_else(crate::session::home_dir);
			match open(host, key, dir, Attach::Fresh) {
				Ok(key) => REGISTRY.with_borrow_mut(|r| {
					r.keys.insert(key);
				}),
				Err(error) => failed(app, "Couldn't open a new window", &error),
			}
		}
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux")))]
	let _ = host;
	let session = &app.session;
	let titled = app
		.plugins
		.formatters()
		.window
		.then(|| {
			app.plugins
				.window_title(&crate::plugins::WinInput::of(session))
		})
		.flatten();
	if let Some(title) = titled {
		app.system.set_title(&title);
		return;
	}
	let name = session
		.spaces
		.iter()
		.find(|s| s.id == session.space)
		.map_or("Tern", |s| s.name.as_str());
	app.system.set_title(name);
}

/// Says in window `app` that a window couldn't open (`title`) and why.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn failed(app: &mut Tern, title: &str, error: &ConnectError) {
	tracing::warn!(error = %error, "cannot open window");
	let why = error.to_string();
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, title, &why);
}

/// Opens a window of key `key` whose first tab starts in `dir`, attached
/// to this machine's daemon: the sessions it keeps for that key, else a
/// fresh one; [`Attach::Fresh`] (New Window): the daemon gives it another
/// key when a window of another Tern process shows `key`. Returns the key
/// it took.
///
/// # Errors
/// As [`Session::join_daemon`](crate::session::Session::join_daemon): no
/// window opens.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open(
	host: &mut Host,
	key: String,
	dir: std::path::PathBuf,
	attach: Attach,
) -> Result<String, ConnectError> {
	let mut session = crate::session::Session::new(crate::settings::Settings::load(), dir, false);
	session.set_window_key(key);
	session.join_daemon(attach)?;
	let key = session.window_key().to_owned();
	let mut app = Tern::new(session);
	stencil_kit::set_glass(&mut app.ui);
	let _ = stencil_window::open(host, app, &super::window::options(), TARGET);
	Ok(key)
}

/// What window `app` does about quitting now; `asked`: ⌘Q (or a restart)
/// asked here, which begins it: every other window is woken to run its
/// quit, and this one runs its own last.
pub fn quitting(app: &Tern, asked: bool) -> Quit {
	let Some(id) = app.windows.slot.as_ref().map(|slot| slot.0) else {
		// A window that can't be woken is on its own.
		return if asked { Quit::Last } else { Quit::No };
	};
	let (quit, wakes) = REGISTRY.with_borrow_mut(|r| {
		let mut wakes: Vec<Wake> = Vec::new();
		if asked && r.quitting.is_none() {
			let others = r.open.iter().filter(|(slot, _)| *slot != id);
			wakes.extend(others.clone().map(|(_, wake)| wake.clone()));
			let due = others.map(|(slot, _)| *slot).collect();
			r.quitting = Some(Quitting { asker: Some(id), due, finished: false });
		}
		let Registry { open, quitting, .. } = r;
		let Some(q) = quitting else {
			return (Quit::No, wakes);
		};
		if q.finished {
			return (Quit::App, wakes);
		}
		if let Some(at) = q.due.iter().position(|&slot| slot == id) {
			q.due.remove(at);
			if q.due.is_empty() {
				if let Some(asker) = q.asker {
					// The window that asked finishes.
					wakes.extend(
						open
							.iter()
							.filter(|(slot, _)| *slot == asker)
							.map(|(_, wake)| wake.clone()),
					);
				} else {
					q.finished = true;
					return (Quit::Last, wakes);
				}
			}
			return (Quit::Own, wakes);
		}
		if q.due.is_empty() && q.asker.is_none_or(|asker| asker == id) {
			q.asker = None;
			q.finished = true;
			return (Quit::Last, wakes);
		}
		(Quit::No, wakes)
	});
	for wake in wakes {
		wake();
	}
	quit
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_new_window_takes_the_lowest_key_no_window_took() {
		let taken = |keys: &[&str]| keys.iter().map(|&k| k.to_owned()).collect::<BTreeSet<_>>();
		assert_eq!(lowest_free(&taken(&[""])), "2", "the first window's key is empty");
		assert_eq!(lowest_free(&taken(&["", "2", "3"])), "4");
		// A closed or reported window keeps its key: the gap below it fills.
		assert_eq!(lowest_free(&taken(&["", "3"])), "2");
	}
}
