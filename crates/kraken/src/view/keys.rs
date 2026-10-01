//! Global shortcuts and outside-press dismissal.
//!
//! | keys | action |
//! |---|---|
//! | ⌘K | palette |
//! | ⇧⌘P, F1 | palette: commands |
//! | ⇧⌘A | palette: tabs |
//! | ⌘, | preferences |
//! | ⌘F | find in the open diff (the whole file: its code view's find bar), else search the graph |
//! | ⌘S | save the edited file |
//! | ⌘T / ⌘W / ⌘1…9 | new tab / close tab / switch tab |
//! | ⌘O / ⌘B | open repository / new branch |
//! | ⇧⌘O / ⇧⌘N | clone / create a repository |
//! | ⌘Z / ⇧⌘Z | undo / redo (outside text fields) |
//! | ⌘[ / ⌘] | back / forward through selections and opened diffs (outside text fields; also a two-finger swipe right / left) |
//! | ⌃` | terminal |
//! | ⌘Q | quit |
//! | Esc | cancel a ref drag, else close the topmost transient: menu, commit peek, bell list, diff search, editing (asks to save unsaved changes), diff, graph search, preferences, selection |
//! | J / K, ↓ / ↑ | next / previous commit (outside text fields) |
//! | Space | peek at the selected commit (also a force click on its row) / close the peek |
//! | W | select the working tree |
//! | [ | collapse the sidebar to the rail / expand it |
//! | 1…6 | sidebar: jump to branches, remotes, tags, stashes, worktrees, submodules (expanding the rail and the section) |
//! | / | filter the sidebar's refs |
//! | C | commit: the working tree's summary field |
//! | R | refresh the status |
//!
//! While a diff is open (outside text fields) these take over, as in
//! `omp git`:
//!
//! | keys | action |
//! |---|---|
//! | ⌥↓ / ⌥↑ | next / previous hunk (the whole file: change), rolling into the adjacent file; while editing, the editor moves lines instead (⌥F5 steps changes) |
//! | E | edit the working-tree file in place (File mode, editable) |
//! | ] / [ | next / previous changed file |
//! | ⌘+ / ⌘- / ⌘0 | larger / smaller / default text (also a pinch) |
//! | S / U | stage / unstage the picked lines, else the current hunk in hunk view, else the file |
//! | X | discard the picked lines, else the current hunk in hunk view (asks first) |
//! | ⌦ | discard the whole file (asks first) |
//! | W | wrap long lines |
//! | B | whitespace: exact → ignore whitespace → ignore formatting |
//! | V | one hunk at a time |
//!
//! While the file is edited, keys typed into it are the editor's
//! (`stencil_editor::keys`): the single-letter keys and ⌘Z stand aside.

use stencil_ui::{Event, EventKind, Key};

use super::{
	Kraken, dialog, diff::Zoom, inspector, menus, notes, palette, peek, prefs, refdrag, travel,
};
use crate::{
	git::{model::Scope, ops::Op},
	session::repo::{RowAction, Travel},
};

/// Installs the document-level key, press and swipe handlers.
pub fn install(app: &mut Kraken) {
	let body = app.ui.body();
	app.ui.on(body, EventKind::KeyDown, keydown);
	app.ui.on(body, EventKind::PointerDown, pointerdown);
	travel::install(app);
}

/// Closes the open menu, peek and bell list on a press outside them (a
/// target already removed was re-rendered by its own handler, which
/// decided); a press on a menu's anchor toggles it ([`menus::press`]).
fn pointerdown(app: &mut Kraken, ev: &mut Event) {
	if !app.ui.contains(ev.target) {
		return;
	}
	let outside = |app: &Kraken, root: Option<stencil_ui::NodeId>| {
		root.is_some_and(|r| {
			app.ui.contains(r) && ev.target != r && !app.ui.ancestors(ev.target).any(|a| a == r)
		})
	};
	menus::press(app, ev.target);
	if outside(app, peek::root(app)) {
		peek::close(app);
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
	let typing = app.ui.closest(ev.target, "input,textarea").is_some()
		|| super::editor::typing(app, ev.target);
	if key == Key::Escape && refdrag::cancel(app) {
		ev.prevent();
		return;
	}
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
		Key::Char('s') if cmd && !m.shift && super::editor::editing(app).is_some() => {
			super::editor::save(app);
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
		Key::Char('o' | 'O') if cmd && m.shift => {
			dialog::open(app, dialog::Form::Clone);
			true
		},
		Key::Char('n' | 'N') if cmd && m.shift => {
			dialog::open(app, dialog::Form::InitRepo);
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
		Key::Char('[' | ']') if cmd && !typing => {
			let way = if key == Key::Char('[') {
				Travel::Back
			} else {
				Travel::Forward
			};
			travel::go(app, way);
			true
		},
		Key::Char('=' | '+' | '-' | '0') if cmd && diff_open(app) => {
			let step = match key {
				Key::Char('-') => Zoom::Out,
				Key::Char('0') => Zoom::Reset,
				_ => Zoom::In,
			};
			super::diff::zoom(app, step);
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
		Key::Down | Key::Up if m.alt && !typing && !cmd && diff_open(app) => {
			super::diff::hunk(app, if key == Key::Down { 1 } else { -1 });
			true
		},
		_ if typing || cmd || m.alt => false,
		_ if diff_open(app) && diff_key(app, &key) => true,
		Key::Char('c') => {
			inspector::focus_composer(app);
			true
		},
		Key::Char('r') => {
			app.session.refresh();
			app.render();
			true
		},
		Key::Char('j') | Key::Down => step(app, 1),
		Key::Char('k') | Key::Up => step(app, -1),
		Key::Space | Key::Char(' ') if app.ui.closest(ev.target, "button,a").is_none() => {
			peek_selected(app)
		},
		Key::Char('w') => {
			app.session.with_repo(|repo, _| repo.select_wip());
			app.render();
			true
		},
		Key::Char('[') => {
			super::topbar::toggle_sidebar(app);
			true
		},
		Key::Char(c @ '1'..='6') => {
			super::sidebar::jump(app, super::sidebar::Kind::ALL[c as usize - '1' as usize]);
			true
		},
		Key::Char('/') => {
			super::sidebar::focus_filter(app);
			true
		},
		_ => false,
	};
	if handled {
		ev.prevent();
	}
}

/// Whether the active repository has a file open in the diff surface.
fn diff_open(app: &Kraken) -> bool {
	app.session.repo().is_some_and(|r| r.open.is_some()) && !prefs::is_open(app)
}

/// The diff surface's single-key flows; false when `key` is not one.
fn diff_key(app: &mut Kraken, key: &Key) -> bool {
	match key {
		Key::Char(']') => super::diff::step_file(app, 1),
		Key::Char('[') => super::diff::step_file(app, -1),
		Key::Char('w') => super::diff::toggle_wrap(app),
		Key::Char('b') => super::diff::cycle_whitespace(app),
		Key::Char('v') => super::diff::toggle_hunk_view(app),
		Key::Char('e') => {
			let path = app
				.session
				.repo()
				.and_then(|r| r.open.as_ref())
				.filter(|o| o.home == Scope::Unstaged && !o.edit)
				.map(|o| o.request.path.clone());
			match path {
				Some(path) if super::editor::can_edit(app, &path) => super::editor::start(app, &path),
				_ => return false,
			}
		},
		Key::Char('s' | 'u') => stage_key(app),
		Key::Char('x') => discard_key(app),
		Key::Delete | Key::Backspace => {
			let path = app
				.session
				.repo()
				.and_then(|r| r.open.as_ref())
				.filter(|o| o.request.scope == Scope::Unstaged)
				.map(|o| o.request.path.clone());
			if let Some(path) = path {
				inspector::confirm_discard(app, &[path]);
			}
		},
		_ => return false,
	}
	true
}

/// `s` / `u`: the open working-tree side's picked lines, else its current
/// hunk in hunk view, else the whole file go to the other side.
fn stage_key(app: &mut Kraken) {
	let Some(open) = app.session.repo().and_then(|r| r.open.as_ref()) else {
		return;
	};
	let staged = match open.request.scope {
		Scope::Staged => true,
		Scope::Unstaged => false,
		_ => return,
	};
	let (picked, path) = (!open.rows.is_empty(), open.request.path.clone());
	let one = app.session.settings.diff_hunk_view;
	let action = if staged {
		RowAction::Unstage
	} else {
		RowAction::Stage
	};
	app.session.with_repo(|repo, notes| {
		if picked || (one && repo.pick_hunk()) {
			repo.apply_rows(action, notes);
		} else if staged {
			repo.run(Op::Unstage(vec![path]), notes);
		} else {
			repo.run(Op::Stage(vec![path]), notes);
		}
	});
	app.render();
}

/// `x`: asks to discard the picked lines, else the current hunk in hunk
/// view (unstaged side only).
fn discard_key(app: &mut Kraken) {
	let Some(open) = app.session.repo().and_then(|r| r.open.as_ref()) else {
		return;
	};
	if open.request.scope != Scope::Unstaged {
		return;
	}
	let picked = !open.rows.is_empty();
	let one = app.session.settings.diff_hunk_view;
	let mut ready = picked;
	if !picked && one {
		app.session.with_repo(|repo, _| ready = repo.pick_hunk());
	}
	if ready {
		dialog::open(app, dialog::Form::DiscardRows);
	} else {
		app.render();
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

/// Space: opens the peek for the selected commit under its graph row, or
/// closes the open one.
fn peek_selected(app: &mut Kraken) -> bool {
	if peek::close(app) {
		return true;
	}
	let Some(repo) = app.session.repo() else {
		return false;
	};
	if repo.open.is_some() || prefs::is_open(app) {
		return false;
	}
	let Some(id) = repo.sel.commit().map(str::to_owned) else {
		return false;
	};
	let Some(row) = super::graph::row_of(app, &id) else {
		return false;
	};
	let x = app.ui.rect(row).x + 120.0;
	peek::open(app, &id, row, x)
}

/// Esc: closes the topmost transient surface.
fn escape(app: &mut Kraken) -> bool {
	if menus::is_open(app) {
		menus::close(app);
		return true;
	}
	if peek::close(app) {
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
	if repo.open.as_ref().is_some_and(|o| o.edit) {
		super::editor::done(app);
		return true;
	}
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
