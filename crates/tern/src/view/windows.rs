//! Tern's windows in one process. The session daemon keeps each window's
//! sessions apart by its window key ([`crate::daemon`]).
//!
//! New Window (⌘N) opens one with sessions of its own, the first window reopens
//! at launch the windows whose sessions the daemon still keeps, and ⌘Q in any
//! window has every window run its quit before the app quits. A window opens
//! only once this machine's daemon took it: a daemon from before windows of
//! their own hangs up on its hello, and a toast offers to restart it.
//!
//! The first window has the empty key, unless that window was closed for
//! good: then the daemon gives it the lowest kept window's instead of an
//! empty session. The others are numbered from 2,
//! never reusing a key this process opened or the daemon reported, and the
//! daemon gives a fresh window another when one of another Tern process
//! shows its key (as it does for a `tern` typed on macOS while Tern runs:
//! every new window has sessions of its own; on Windows and Linux such a
//! launch goes to the running Tern, `world::hand_over`, which on Linux opens
//! it in a window of its own, `launch`). Quitting keeps
//! every window's sessions in the daemon for the next launch, as does
//! closing the last window, which
//! quits the app. Closing a window while others stay open closes it for
//! good ([`close`]): its programs end and it does not come back. Only the
//! first window carries the Stencil account and the updater. Each window's
//! title is its session's name, so Mission Control and the Window menu tell
//! them apart.
//!
//! The global hotkey ([`Settings::global_hotkey`], Settings › Keyboard ›
//! Show and hide Tern) brings Tern to the front from any app, or hides it
//! while one of its windows has focus, as a quick terminal's does (iTerm2's
//! hotkey). The process registers it once,
//! from its first open window ([`sync_hotkey`]); the window whose settings
//! last named it decides which key it is, and the next window takes it
//! over when the first closes. Where the system refuses it (another app
//! holds the key; Linux, which has no global shortcuts) a toast says so.
//!
//! [`Settings::global_hotkey`]: crate::settings::Settings::global_hotkey

use std::{
	cell::RefCell,
	collections::{BTreeMap, BTreeSet},
};

use stencil_kit::ToastLevel;
use stencil_platform::Host;
use stencil_window::Accelerator;

use super::Tern;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::daemon::client::{Attach, ConnectError};

/// The control protocol's `target` name of the windows after the first
/// (`main`): it reaches the earliest of them still open.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const TARGET: &str = "window";

/// The process's windows.
#[derive(Default)]
struct Registry {
	/// Every window key this process opened or the daemon reported, so a
	/// new window never takes one.
	keys:      BTreeSet<String>,
	/// The open windows' slots and wakes.
	open:      Vec<(u64, stencil_thread::Wake)>,
	/// The persistent session key of each live slot.
	open_keys: BTreeMap<u64, String>,
	/// The last slot given.
	next:      u64,
	/// A quit under way.
	quitting:  Option<Quitting>,
	/// The global hotkey the process registers (from the settings a window
	/// last saw change), `None` while unset.
	hotkey:    Option<Accelerator>,
	/// The window with focus.
	focused:   Option<u64>,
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
	new:      bool,
	/// Launches handed over to this Tern that open windows of their own
	/// ([`launch`]); [`sync`] opens them.
	#[cfg(target_os = "linux")]
	launches: Vec<Launched>,
	/// Window keys the tray asked to reopen ([`tray_asked`]); [`sync`]
	/// opens them.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	reopens:  Vec<String>,
	/// Its entry among the open windows, once it can be woken.
	slot:     Option<Slot>,
	/// The `global_hotkey` setting as this window last saw it.
	seen:     Option<String>,
	/// The global hotkey this window holds for the process.
	hotkey:   Option<Accelerator>,
}

/// A window a launch handed over to this Tern opens (Linux,
/// `world::second_launch`): what that launch's own window would have shown.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
pub struct Launched {
	/// Where its first tab starts.
	pub dir:     std::path::PathBuf,
	/// The launch named `dir` for a tab (a folder argument, a typed `tern`),
	/// not only for a fresh session (`--dir`).
	pub asked:   bool,
	/// What its first tab runs (`tern -e COMMAND`).
	pub command: Option<String>,
	/// `tern FILE[:LINE[:COL]]`: the file, opened in a tab of its own.
	pub file:    Option<(std::path::PathBuf, Option<u32>, Option<u32>)>,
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
				let first = r.open.first().is_some_and(|(slot, _)| *slot == id);
				r.open.retain(|(slot, _)| *slot != id);
				r.open_keys.remove(&id);
				if r.focused == Some(id) {
					r.focused = None;
				}
				// The window after it takes the global hotkey over.
				let takeover: Vec<stencil_thread::Wake> = match (first, r.hotkey, r.open.first()) {
					(true, Some(_), Some((_, wake))) => vec![wake.clone()],
					_ => Vec::new(),
				};
				let Some(q) = &mut r.quitting else {
					return takeover;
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
			wake.wake();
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
pub fn attach(app: &mut Tern, wake: stencil_thread::Wake) {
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

/// Keeps the process's global hotkey in step with window `app`'s
/// `global_hotkey` setting: a change it sees names the key for the
/// process (a toast says why a spelling names none) and wakes the first
/// window, which registers it through its [`stencil_system::System`].
fn sync_hotkey(app: &mut Tern) {
	let spelled = app.session.settings.global_hotkey.clone();
	if app.windows.seen.as_ref() != Some(&spelled) {
		app.windows.seen = Some(spelled);
		let parsed = super::keymap::global_hotkey(&app.session.settings).map(|chord| {
			chord.and_then(|chord| {
				chord
					.to_string()
					.parse::<Accelerator>()
					.map_err(|e| e.to_string())
			})
		});
		let wanted = match parsed {
			None => None,
			Some(Ok(accelerator)) => Some(accelerator),
			Some(Err(why)) => {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "No global hotkey", &why);
				None
			},
		};
		REGISTRY.with_borrow_mut(|r| r.hotkey = wanted);
		wake_all();
	}
	let first = app.windows.slot.as_ref().is_none_or(|slot| {
		REGISTRY.with_borrow(|r| r.open.first().is_some_and(|(open, _)| *open == slot.0))
	});
	let wanted = if first {
		REGISTRY.with_borrow(|r| r.hotkey)
	} else {
		None
	};
	if app.windows.hotkey != wanted {
		if let Some(held) = app.windows.hotkey.take() {
			app.system.unregister_global_shortcut(held);
		}
		if let Some(key) = wanted {
			app.system.register_global_shortcut(key);
		}
		app.windows.hotkey = wanted;
	}
}

/// Wakes every open window, so each syncs with process-wide state that
/// changed (the global hotkey, the desktop pet).
pub fn wake_all() {
	let wakes: Vec<stencil_thread::Wake> =
		REGISTRY.with_borrow(|r| r.open.iter().map(|(_, wake)| wake.clone()).collect());
	for wake in wakes {
		wake.wake();
	}
}

/// Window `app` gained or lost focus (the global hotkey hides Tern while
/// one of its windows has it).
pub fn focus(app: &mut Tern, focused: bool) {
	let Some(id) = app.windows.slot.as_ref().map(|slot| slot.0) else {
		return;
	};
	REGISTRY.with_borrow_mut(|r| {
		if focused {
			r.focused = Some(id);
		} else if r.focused == Some(id) {
			r.focused = None;
		}
	});
}

/// Global shortcut `accelerator` was pressed: the hotkey window `app`
/// holds hides Tern while one of its windows has focus, else brings it to
/// the front. False for a shortcut it does not hold.
pub fn hotkey_pressed(app: &mut Tern, accelerator: Accelerator) -> bool {
	if app.windows.hotkey != Some(accelerator) {
		return false;
	}
	toggle(app);
	true
}

/// Hides Tern while one of its windows has focus, else brings it to the
/// front: the global hotkey, and a click on the tray icon.
fn toggle(app: &mut Tern) {
	if any_focused(app) {
		app.system.hide_app();
	} else {
		app.system.activate_app();
	}
	app.render();
}

/// The tray asked window `app` to show `what` (the session daemon picked
/// it among this machine's windows: `daemon::wire::Request::Show`).
///
/// Open Tern and a waiting pane do what a click on a notification does
/// ([`super::notices::bring_forward`]); a click on the icon what the
/// global hotkey does; the rest run their commands with Tern brought
/// forward: New Window, Settings, Connect from mobile, and a kept window
/// reopens as the first window reopens it at launch ([`sync`]).
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn tray_asked(app: &mut Tern, what: crate::daemon::wire::Show) {
	use crate::{daemon::wire::Show, session::hosts};

	match what {
		Show::Front => super::notices::bring_forward(app, None),
		Show::Pane(pane) => {
			super::notices::bring_forward(app, Some(hosts::tagged(hosts::LOCAL, pane)));
		},
		Show::Toggle => toggle(app),
		Show::NewWindow => {
			app.system.activate_app();
			super::commands::Command::NewWindow.run(app);
		},
		Show::Window(key) => {
			app.system.activate_app();
			// One of this process's windows may show it since the tray
			// listed it.
			if !is_open_key(&key) {
				if can_open(app) {
					app.windows.reopens.push(key);
				} else {
					refuse(app);
				}
			}
			app.render();
		},
		Show::Settings => {
			super::notices::bring_forward(app, None);
			super::prefs::open(app, None);
		},
		Show::Pairing => {
			super::notices::bring_forward(app, None);
			super::commands::Command::ConnectMobile.run(app);
		},
	}
}

/// Whether one of the process's windows has focus: whether Tern is the
/// active app.
///
/// Window `app`'s own focus comes from its document, which hears every focus
/// change (one before the window registers, a headless one); the others'
/// from the registry.
pub fn any_focused(app: &Tern) -> bool {
	app.ui.window_focused()
		|| (app.windows.slot.is_some() && REGISTRY.with_borrow(|r| r.focused.is_some()))
}

/// Opens `launched` in a window of its own on [`sync`] (window `app`
/// [`can_open`]).
#[cfg(target_os = "linux")]
pub fn launch(app: &mut Tern, launched: Launched) {
	app.windows.launches.push(launched);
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
/// hello), with the sign-in card closed.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn can_open(app: &Tern) -> bool {
	app.session.attached() && !app.session.daemon_outdated() && !super::account::is_shown(app)
}

/// Whether window `app` can open another: never in a browser tab or on iOS.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub const fn can_open(_: &Tern) -> bool {
	false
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
#[cfg(any(target_os = "macos", target_os = "linux", windows, test))]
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
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	{
		let mut reopen = app.session.take_reopen();
		reopen.append(&mut app.windows.reopens);
		for key in reopen {
			REGISTRY.with_borrow_mut(|r| {
				r.keys.insert(key.clone());
			});
			let dir = app.session.settings.start_folder_dir();
			if let Err(error) = open(host, key, dir, Attach::Restore) {
				failed(app, "Couldn't reopen a window", &error);
			}
		}
		#[cfg(target_os = "linux")]
		for launched in std::mem::take(&mut app.windows.launches) {
			// Taken once the window opens, as New Window's.
			let key = REGISTRY.with_borrow(|r| lowest_free(&r.keys));
			match open_launched(host, key, launched) {
				Ok(key) => REGISTRY.with_borrow_mut(|r| {
					r.keys.insert(key);
				}),
				Err(error) => failed(app, "Couldn't open a new window", &error),
			}
		}
		if std::mem::take(&mut app.windows.new) {
			// Taken once the window opens: a refused one leaves it free.
			let key = REGISTRY.with_borrow(|r| lowest_free(&r.keys));
			// Where the focused block is (on this machine), as a new tab
			// would start; else the start folder.
			let dir = app
				.session
				.focused()
				.filter(|p| p.cwd_host.is_none())
				.map(|p| p.cwd.clone())
				.filter(|dir| dir.is_dir())
				.unwrap_or_else(|| app.session.settings.start_folder_dir());
			match open(host, key, dir, Attach::Fresh) {
				Ok(key) => REGISTRY.with_borrow_mut(|r| {
					r.keys.insert(key);
				}),
				Err(error) => failed(app, "Couldn't open a new window", &error),
			}
		}
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
	let _ = host;
	sync_hotkey(app);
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
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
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
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn open(
	host: &mut Host,
	key: String,
	dir: std::path::PathBuf,
	attach: Attach,
) -> Result<String, ConnectError> {
	let session = crate::session::Session::new(crate::settings::Settings::load(), dir, false);
	show(host, session, key, attach, |_| {})
}

/// Opens a window of key `key` (or another the daemon gives it, as for
/// New Window) showing what handed-over launch `launched` asked for.
///
/// # Errors
/// As [`open`].
#[cfg(target_os = "linux")]
fn open_launched(host: &mut Host, key: String, launched: Launched) -> Result<String, ConnectError> {
	let Launched { dir, asked, command, file } = launched;
	let mut session =
		crate::session::Session::new(crate::settings::Settings::load(), dir.clone(), false);
	// As `world::boot` does for its own launch.
	if asked || command.is_some() {
		session.launch_in(dir, command);
	}
	show(host, session, key, Attach::Fresh, |app| {
		if let Some(file) = file
			&& let Err(error) = super::world::open_file(app, file)
		{
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Couldn't open what Tern was started with",
				&error,
			);
		}
	})
}

/// Attaches `session` as the window of key `key` and opens its window,
/// `ready` given the view first; returns the key it took ([`open`]).
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn show(
	host: &mut Host,
	mut session: crate::session::Session,
	key: String,
	attach: Attach,
	ready: impl FnOnce(&mut Tern),
) -> Result<String, ConnectError> {
	session.set_window_key(key);
	session.join_daemon(attach)?;
	let key = session.window_key().to_owned();
	let mut app = Tern::new(session);
	stencil_kit::set_glass(&mut app.ui);
	ready(&mut app);
	// World commands and `state` from `tern ctl` in its panes run on it.
	let _ = stencil_window::open_app(host, app, &super::window::options(), TARGET);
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
		let mut wakes: Vec<stencil_thread::Wake> = Vec::new();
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
		wake.wake();
	}
	quit
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The `global_hotkey` setting registers its key from the window (alone
	/// in its process), unregisters it when cleared, and a press of it is
	/// the window's; a bad spelling registers nothing.
	#[test]
	fn the_global_hotkey_follows_the_setting() {
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			global_hotkey: String::from("alt+space"),
			..Default::default()
		};
		let mut app = Tern::new(crate::session::Session::new(settings, std::env::temp_dir(), true));
		sync_hotkey(&mut app);
		let alt_space: Accelerator = "Alt+Space".parse().expect("accelerator");
		assert_eq!(app.windows.hotkey, Some(alt_space));
		assert!(hotkey_pressed(&mut app, alt_space));
		assert!(!hotkey_pressed(&mut app, "Alt+K".parse().expect("accelerator")));
		app.session.settings.global_hotkey.clear();
		sync_hotkey(&mut app);
		assert_eq!(app.windows.hotkey, None);
		assert!(!hotkey_pressed(&mut app, alt_space));
		app.session.settings.global_hotkey = String::from("alt");
		sync_hotkey(&mut app);
		assert_eq!(app.windows.hotkey, None, "a modifier alone is no hotkey");
	}

	#[test]
	fn a_new_window_takes_the_lowest_key_no_window_took() {
		let taken = |keys: &[&str]| keys.iter().map(|&k| k.to_owned()).collect::<BTreeSet<_>>();
		assert_eq!(lowest_free(&taken(&[""])), "2", "the first window's key is empty");
		assert_eq!(lowest_free(&taken(&["", "2", "3"])), "4");
		// A closed or reported window keeps its key: the gap below it fills.
		assert_eq!(lowest_free(&taken(&["", "3"])), "2");
	}
}
