//! Linux: one top-level Wayland window per tab, which the compositor tiles
//! or tabs like any other windows.
//!
//! Every window is its own [`Tern`] whose [`Session`] is attached to the
//! session daemon, so all of them share one structure (sessions, tabs,
//! panes; see `session::attach`) and each shows one tab: its tab strip is
//! hidden (`html.tab-windows`) and the window is titled after the tab.
//!
//! Whatever makes another tab current in a window (New Tab, a new session,
//! go to directory, the palette, ⌃Tab, the inbox, Mission Control) is
//! redirected after the event: the window goes back to its own tab and the
//! other tab's window is raised, or opened when none shows it. Closing a
//! window closes its tab (its programs end); its tab closing (the last pane
//! exiting, Close Tab) closes the window. Quit (⌃Q) closes every window and
//! keeps the tabs in the daemon: the next launch opens one window per tab of
//! the session it showed.
//!
//! Without the daemon a window's session is its own, so a window without
//! one keeps its tabs as on the other platforms.

use std::cell::RefCell;

use stencil_platform::{Decorations, Host, Window};

use super::Tern;
use crate::session::{Session, hosts};

/// A tab as every window names it: its host's address (empty for this
/// machine) and its id in that host's daemon. Each window's session tags
/// remote hosts' ids itself, so tagged ids differ between windows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TabKey {
	/// The host's address; empty for this machine.
	host: String,
	/// The tab's id in the host's daemon.
	id:   u64,
}

impl TabKey {
	/// The key of `session`'s tab `tab` (a tagged id).
	fn of(session: &Session, tab: u64) -> Self {
		let host = hosts::host_of(tab);
		let address = if host == hosts::LOCAL {
			String::new()
		} else {
			session
				.host(host)
				.map(|h| h.address().to_owned())
				.unwrap_or_default()
		};
		Self { host: address, id: hosts::native(tab) }
	}

	/// Where this tab sits in `session`'s tabs.
	fn find(&self, session: &Session) -> Option<usize> {
		session
			.tabs
			.iter()
			.position(|t| Self::of(session, t.id) == *self)
	}
}

/// An open tab window.
struct Entry {
	/// Its [`TabWindow::serial`].
	serial: u64,
	/// Its control-protocol name's number (`tab<n>`; the first window is
	/// `main`).
	number: usize,
	/// The tab it shows, once known.
	tab:    Option<TabKey>,
	/// The window.
	window: Window,
}

/// Control-protocol names (`target tab2`, …) of the windows opened after the
/// launch window (`main`); windows past the last share it.
const NAMES: [&str; 16] = [
	"tab2", "tab3", "tab4", "tab5", "tab6", "tab7", "tab8", "tab9", "tab10", "tab11", "tab12",
	"tab13", "tab14", "tab15", "tab16", "tab17",
];

thread_local! {
	/// This process's tab windows.
	static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
	/// Serial of the next window.
	static SERIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

/// A window's part in the policy.
#[derive(Default)]
pub struct TabWindow {
	/// Registry serial (0 until attached).
	serial:  u64,
	/// Control-protocol name's number: 1 for the launch window (`main`),
	/// from 2 for the windows it opens ([`NAMES`]).
	number:  usize,
	/// The window (live windows only: headless runs have none).
	window:  Option<Window>,
	/// The tab it shows.
	tab:     Option<TabKey>,
	/// The tab it was opened for, until its session has it.
	want:    Option<TabKey>,
	/// The launch window still has to open the other tabs' windows.
	restore: bool,
	/// The title last set.
	title:   String,
}

impl Drop for TabWindow {
	fn drop(&mut self) {
		if self.serial != 0 {
			let serial = self.serial;
			let _ = WINDOWS.try_with(|windows| windows.borrow_mut().retain(|e| e.serial != serial));
		}
	}
}

/// The window attached: registers it. The launch window (opened for no
/// particular tab) later opens the windows of its session's other tabs.
pub fn attached(app: &mut Tern, host: &mut Host) {
	let serial = SERIAL.with(|s| s.replace(s.get() + 1));
	let state = &mut app.tab_window;
	state.serial = serial;
	state.restore = state.want.is_none();
	if state.number == 0 {
		state.number = 1;
	}
	let window = host.window();
	state.window = Some(window.clone());
	let number = state.number;
	WINDOWS.with_borrow_mut(|windows| {
		windows.push(Entry { serial, number, tab: None, window });
	});
}

/// Applies the policy after an event, wake or frame (see the module docs).
pub fn sync(app: &mut Tern, host: &mut Host) {
	if app.tab_window.window.is_none() {
		return;
	}
	super::csd::sync(app, host.decorations() == Decorations::Client);
	match app.csd.action.take() {
		Some(super::csd::Action::Minimize) => host.minimize(),
		Some(super::csd::Action::Maximize) => host.titlebar_double_click(),
		Some(super::csd::Action::Close) => {
			close_requested(app);
			host.close();
			return;
		},
		None => {},
	}
	let on = app.session.attached();
	let root = app.ui.root();
	app.ui.toggle_class(root, "tab-windows", on);
	if !on {
		return;
	}
	if let Some(want) = app.tab_window.want.clone() {
		// The tab this window was opened for may reach its session after the
		// window: show it once it does.
		let Some(index) = want.find(&app.session) else {
			return;
		};
		app.tab_window.want = None;
		app.session.select_tab(index);
		app.tab_window.tab = Some(want);
		app.render();
	}
	let shown = app.session.tab().map(|t| TabKey::of(&app.session, t.id));
	let own = match app.tab_window.tab.clone() {
		Some(own) => own,
		None => {
			let Some(shown) = shown.clone() else {
				return;
			};
			app.tab_window.tab = Some(shown.clone());
			shown
		},
	};
	if shown.as_ref() != Some(&own) {
		let Some(index) = own.find(&app.session) else {
			// Its tab closed: so does the window.
			host.close();
			return;
		};
		app.session.select_tab(index);
		app.render();
		if let Some(other) = shown {
			show(app, host, other);
		}
	}
	if std::mem::take(&mut app.tab_window.restore) {
		for index in app.session.space_tabs(app.session.space) {
			let key = TabKey::of(&app.session, app.session.tabs[index].id);
			if key != own {
				show(app, host, key);
			}
		}
	}
	let serial = app.tab_window.serial;
	WINDOWS.with_borrow_mut(|windows| {
		if let Some(entry) = windows.iter_mut().find(|e| e.serial == serial) {
			entry.tab = Some(own);
		}
	});
	if let Some(tab) = app.session.tab() {
		let title = app.session.tab_title(tab);
		if title != app.tab_window.title {
			app.system.set_title(&title);
			app.tab_window.title = title;
		}
	}
}

/// The window is asked to close: its tab closes with it (unless it is the
/// app quitting, which keeps every tab).
pub fn close_requested(app: &mut Tern) {
	if app.tab_window.window.is_none() || !app.session.attached() {
		return;
	}
	let Some(index) = app
		.tab_window
		.tab
		.as_ref()
		.and_then(|t| t.find(&app.session))
	else {
		return;
	};
	app.session.close_tab(index);
	app.render();
}

/// Raises the window showing `tab`, or opens one for it.
fn show(app: &Tern, host: &mut Host, tab: TabKey) {
	let open = WINDOWS.with_borrow(|windows| {
		windows
			.iter()
			.find(|e| e.tab.as_ref() == Some(&tab) && e.window.is_open())
			.map(|e| e.window.clone())
	});
	if let Some(window) = open {
		window.show(true);
		return;
	}
	let mut session = Session::new(app.session.settings.clone(), crate::session::home_dir(), false);
	session.attach_daemon();
	let mut tern = Tern::new(session);
	tern.tab_window.want = Some(tab);
	let number = WINDOWS.with_borrow(|windows| {
		(2..)
			.find(|n| !windows.iter().any(|e| e.number == *n))
			.unwrap_or(2)
	});
	tern.tab_window.number = number;
	let name = NAMES[(number - 2).min(NAMES.len() - 1)];
	stencil_window::open(host, tern, &super::window::options(), name);
}
