//! Global shortcuts and outside-press dismissal.
//!
//! | keys | action |
//! |---|---|
//! | ⌘K | palette |
//! | ⇧⌘P, F1 | palette: commands |
//! | ⇧⌘A | palette: tabs |
//! | ⌘, | preferences |
//! | ⌘F | find in the open diff, else search the graph |
//! | ⌘T / ⌘W / ⌘1…9 | new tab / close tab / switch tab |
//! | ⌘O / ⌘B | open repository / new branch |
//! | ⌘Z / ⇧⌘Z | undo / redo (outside text fields) |
//! | ⌃` | terminal |
//! | ⌘Q | quit |
//! | Esc | close the topmost transient: menu, bell list, diff search, diff, graph search, preferences, selection |
//! | J / K, ↓ / ↑ | next / previous commit (outside text fields) |
//! | W | select the working tree |
//! | [ | toggle the sidebar |
//! | / | search the graph |

use stencil_ui::{Event, EventKind, Key};

use super::{Kraken, dialog, menus, notes, palette, prefs};

/// Installs the document-level key and press handlers.
pub fn install(app: &mut Kraken) {
	let body = app.ui.body();
	app.ui.on(body, EventKind::KeyDown, keydown);
	app.ui.on(body, EventKind::PointerDown, pointerdown);
}

/// Closes the open menu and bell list on a press outside them.
fn pointerdown(app: &mut Kraken, ev: &mut Event) {
	let outside = |app: &Kraken, root: Option<stencil_ui::NodeId>| {
		root.is_some_and(|r| app.ui.contains(r) && ev.target != r && !app.ui.ancestors(ev.target).any(|a| a == r))
	};
	if outside(app, app.menus.root()) {
		menus::close(app);
	}
	if outside(app, notes::open_root(app)) {
		notes::close(app);
	}
}

/// The document keydown listener.
fn keydown(app: &mut Kraken, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	let m = ev.mods;
	let cmd = m.meta || m.ctrl;
	let typing = app.ui.closest(ev.target, "input,textarea").is_some();
	if palette::is_open(app) || dialog::is_open(app) {
		return;
	}
	let handled = match key {
		Key::Char('k') if cmd => {
			palette::open(app, palette::Scope::All);
			true
		},
		Key::Char('p' | 'P') if cmd && m.shift => {
			palette::open(app, palette::Scope::Commands);
			true
		},
		Key::Other(code) if code == F1 => {
			palette::open(app, palette::Scope::Commands);
			true
		},
		Key::Char('a' | 'A') if cmd && m.shift => {
			palette::open(app, palette::Scope::Tabs);
			true
		},
		Key::Char(',') if cmd => {
			prefs::open(app, None);
			true
		},
		Key::Char('f') if cmd => {
			find(app);
			true
		},
		Key::Char('t') if cmd => {
			app.session.new_tab();
			app.render();
			true
		},
		Key::Char('w') if cmd => {
			let active = app.session.active;
			app.session.close_tab(active);
			app.render();
			true
		},
		Key::Char(c @ '1'..='9') if cmd => {
			app.session.select_tab(c as usize - '1' as usize);
			app.render();
			true
		},
		Key::Char('o') if cmd => {
			dialog::open(app, dialog::Form::OpenRepo);
			true
		},
		Key::Char('b') if cmd => {
			super::topbar::new_branch(app);
			true
		},
		Key::Char('z' | 'Z') if cmd && !typing => {
			if m.shift {
				super::topbar::redo(app);
			} else {
				super::topbar::undo(app);
			}
			true
		},
		Key::Char('`') if m.ctrl => {
			app.session.toggle_terminal();
			app.render();
			true
		},
		Key::Char('q') if cmd => {
			app.request_quit();
			true
		},
		Key::Escape => escape(app),
		_ if typing || cmd || m.alt => false,
		Key::Char('j') | Key::Down => step(app, 1),
		Key::Char('k') | Key::Up => step(app, -1),
		Key::Char('w') => {
			app.session.with_repo(|repo, _| repo.select_wip());
			app.render();
			true
		},
		Key::Char('[') => {
			super::topbar::toggle_sidebar(app);
			true
		},
		Key::Char('/') => {
			find(app);
			true
		},
		_ => false,
	};
	if handled {
		ev.prevent();
	}
}

/// The macOS F1 key code (`kVK_F1`).
const F1: u16 = 0x7a;

/// ⌘F: find in the open diff, else search the graph.
fn find(app: &mut Kraken) {
	let diff_open = app.session.repo().is_some_and(|r| r.open.is_some());
	if diff_open {
		super::diff::open_search(app);
	} else if app.session.repo().is_some() {
		app.session.with_repo(|repo, _| repo.open_search());
		app.render();
		super::graph::focus_search(app);
	}
}

/// Moves the commit selection when the graph has focus of attention (no
/// diff open).
fn step(app: &mut Kraken, delta: isize) -> bool {
	let Some(repo) = app.session.repo() else {
		return false;
	};
	if repo.open.is_some() || prefs::is_open(app) {
		return false;
	}
	app.session.with_repo(|repo, _| repo.step(delta));
	app.render();
	true
}

/// Esc: closes the topmost transient surface.
fn escape(app: &mut Kraken) -> bool {
	if menus::is_open(app) {
		menus::close(app);
		return true;
	}
	if notes::close(app) {
		return true;
	}
	if prefs::is_open(app) {
		prefs::close(app);
		return true;
	}
	let Some(repo) = app.session.repo() else {
		return false;
	};
	let (open, diff_search, search, sel) = (
		repo.open.is_some(),
		repo.open.as_ref().is_some_and(|o| o.search.is_some()),
		repo.search.is_some(),
		repo.sel != crate::session::repo::Selection::None,
	);
	app.session.with_repo(|repo, _| {
		if diff_search {
			repo.set_diff_search(None);
		} else if open {
			repo.close_file();
		} else if search {
			repo.close_search();
		} else if sel {
			repo.clear_selection();
		}
	});
	app.render();
	diff_search || open || search || sel
}
