//! Context menus as kit popovers, and the external-tool actions they offer.
//!
//! Menus: commit, branch, tag, stash, file, ref drop and picked diff rows.
//! Actions: copy, reveal, open in the default app, the external editor and
//! terminal. One menu is open at a time; any press outside it or Escape
//! closes it, and a click on the control that opened it closes it too.

use std::{path::Path, process::Command};

use stencil_icons::Icon;
use stencil_kit::{Menu, MenuHandle, MenuItem};
use stencil_ui::NodeId;

use super::{Kraken, dialog::Form};
use crate::{
	git::{
		model::{Head, Oid, ResetMode, Scope, short},
		ops::Op,
	},
	session::{notes::Level, repo::RowAction},
};

/// Gap between a menu and the viewport edge (px).
const EDGE: f32 = 8.0;

/// The open menu.
#[derive(Clone, Copy, Debug, Default)]
pub struct Menus {
	/// The open popover.
	open:    Option<MenuHandle>,
	/// The control the open menu was opened from ([`open_below`]).
	anchor:  Option<NodeId>,
	/// The anchor whose press just closed its menu: the click that follows
	/// must not open it again.
	toggled: Option<NodeId>,
}

impl Menus {
	/// The open menu's root.
	pub fn root(&self) -> Option<NodeId> {
		self.open.map(|m| m.root)
	}
}

/// Opens `items` with the top-left corner at viewport (`x`, `y`), shifted
/// to stay on screen; replaces any open menu. `None` without items.
pub fn open_at(
	app: &mut Kraken,
	x: f32,
	y: f32,
	items: Vec<MenuItem<Kraken>>,
) -> Option<MenuHandle> {
	close(app);
	if items.is_empty() {
		return None;
	}
	let menu = items.into_iter().fold(Menu::default(), Menu::item);
	let handle = menu
		.on_close(|app: &mut Kraken| {
			// An item may have opened the next menu (a submenu) before this
			// one closed: that one stays tracked.
			if app.menus.open.is_some_and(|m| !m.is_open(&app.ui)) {
				app.menus.open = None;
				app.menus.anchor = None;
			}
		})
		.open(&mut app.ui, x, y);
	let r = app.ui.rect(handle.root);
	let [vw, vh] = app.ui.viewport;
	let left = x.min(vw - r.w - EDGE).max(EDGE);
	let top = if y + r.h > vh - EDGE {
		(y - r.h).max(EDGE)
	} else {
		y
	};
	app.ui
		.set_style_prop(handle.root, "left", &format!("{left}px"));
	app.ui
		.set_style_prop(handle.root, "top", &format!("{top}px"));
	app.menus.open = Some(handle);
	Some(handle)
}

/// Opens `items` under `anchor`, left-aligned with it; a click on `anchor`
/// while it is open closes it instead ([`press`]).
pub fn open_below(app: &mut Kraken, anchor: NodeId, items: Vec<MenuItem<Kraken>>) {
	if app.menus.toggled.take() == Some(anchor) {
		return;
	}
	let r = app.ui.rect(anchor);
	if open_at(app, r.x, r.y + r.h + 6.0, items).is_some() {
		app.menus.anchor = Some(anchor);
	}
}

/// A press on `target` anywhere in the document: closes the open menu when
/// the press is outside it. A press on the menu's anchor also records that
/// the anchor's click toggled it off.
pub fn press(app: &mut Kraken, target: NodeId) {
	app.menus.toggled = None;
	let Some(root) = app.menus.root() else {
		return;
	};
	let within =
		|app: &Kraken, node: NodeId| target == node || app.ui.ancestors(target).any(|a| a == node);
	if !app.ui.contains(root) || within(app, root) {
		return;
	}
	let anchor = app.menus.anchor.filter(|&a| within(app, a));
	close(app);
	app.menus.toggled = anchor;
}

/// Closes the open menu.
pub fn close(app: &mut Kraken) {
	app.menus.anchor = None;
	if let Some(menu) = app.menus.open.take() {
		menu.close(&mut app.ui);
	}
}

/// Whether a menu is open.
pub const fn is_open(app: &Kraken) -> bool {
	app.menus.open.is_some()
}

/// Runs `op` in the active repository and re-renders.
fn run(app: &mut Kraken, op: Op) {
	app.session.run(op);
	app.render();
}

/// The checked-out branch name (`None` when detached).
fn current(app: &Kraken) -> Option<String> {
	app.session
		.repo()
		.and_then(|r| r.snap.head.branch().map(str::to_owned))
}

// ------------------------------------------------------------------ commit

/// The commit menu for `id`.
pub fn commit(app: &mut Kraken, id: &str, x: f32, y: f32) {
	let Some(repo) = app.session.repo() else {
		return;
	};
	let is_head = repo.snap.head.oid() == Some(id);
	let branch = current(app).unwrap_or_else(|| String::from("HEAD"));
	let subject = repo
		.snap
		.commits
		.iter()
		.find(|c| c.id == id)
		.map(|c| c.subject.clone())
		.unwrap_or_default();
	let id = id.to_owned();
	let mut items = vec![
		item("Checkout this commit", Icon::Commit, {
			let id = id.clone();
			move |app| run(app, Op::CheckoutDetached(id.clone()))
		}),
		item("Create branch here…", Icon::Branch, {
			let id = id.clone();
			move |app| super::dialog::open(app, Form::CreateBranch { at: Some(id.clone()) })
		}),
		item("Create tag here…", Icon::Tag, {
			let id = id.clone();
			move |app| super::dialog::open(app, Form::CreateTag { at: id.clone() })
		}),
		MenuItem::separator(),
	];
	for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
		let (label, note) = match mode {
			ResetMode::Soft => ("keep all changes", "soft"),
			ResetMode::Mixed => ("keep working copy, reset index", "mixed"),
			ResetMode::Hard => ("discard all changes", "hard"),
		};
		let to = id.clone();
		let entry = MenuItem::new(format!("Reset {branch} here — {label}"))
			.lead(Icon::Rewind)
			.sub(note)
			.on_click(move |app: &mut Kraken| {
				let op = Op::Reset { to: to.clone(), mode };
				if mode == ResetMode::Hard {
					super::dialog::open(app, Form::Confirm {
						title: String::from("Reset hard?"),
						body: String::from(
							"Every uncommitted change in the working tree and index is discarded.",
						),
						action: String::from("Reset hard"),
						danger: true,
						op,
					});
				} else {
					run(app, op);
				}
			});
		items.push(entry);
	}
	if is_head {
		items.push(item("Edit commit message…", Icon::Pen, move |app| {
			let detail = app.session.repo().and_then(|r| r.detail.clone());
			let (summary, body) = detail.map_or_else(
				|| (String::new(), String::new()),
				|d| (d.subject.clone(), d.body.clone()),
			);
			super::dialog::open(app, Form::EditMessage { summary, body });
		}));
	}
	items.extend([
		item("Cherry-pick commit", Icon::Cherry, {
			let id = id.clone();
			move |app| run(app, Op::CherryPick(id.clone()))
		}),
		item("Revert commit", Icon::Revert, {
			let id = id.clone();
			move |app| run(app, Op::Revert(id.clone()))
		}),
		MenuItem::separator(),
		item("Copy commit SHA", Icon::Hash, {
			let id = id.clone();
			move |app| copy(app, &id)
		}),
		item("Copy commit message", Icon::Message, move |app| {
			let detail = app.session.repo().and_then(|r| r.detail.clone());
			let text = detail.map_or_else(
				|| subject.clone(),
				|d| {
					if d.body.is_empty() {
						d.subject.clone()
					} else {
						format!("{}\n\n{}", d.subject, d.body)
					}
				},
			);
			copy(app, &text);
		}),
		item("Save as patch…", Icon::Download, {
			let id = id.clone();
			move |app| super::dialog::open(app, Form::SavePatch { id: id.clone() })
		}),
		item("Explain with AI", Icon::Sparkle, move |app| {
			app.session
				.with_repo(|repo, _| repo.select_commit(&id, false, false));
			app.session.ask_ai_commit();
			app.render();
		}),
	]);
	open_at(app, x, y, items);
}

// ---------------------------------------------------------------- branches

/// The branch menu for local branch `name`, or remote-tracking
/// `remote/name` when `remote` is set.
pub fn branch(app: &mut Kraken, name: &str, remote: Option<&str>, x: f32, y: f32) {
	let current = current(app);
	let here = current.as_deref() == Some(name) && remote.is_none();
	let cur = current.unwrap_or_else(|| String::from("HEAD"));
	let full = remote.map_or_else(|| name.to_owned(), |r| format!("{r}/{name}"));
	let mut items = Vec::new();
	if !here {
		let f = full.clone();
		items.push(item("Checkout", Icon::Check, move |app| run(app, Op::Checkout(f.clone()))));
		let f = full.clone();
		items.push(
			MenuItem::new(format!("Fast-forward {cur} to {full}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Kraken| run(app, Op::FastForward(f.clone()))),
		);
		let f = full.clone();
		items.push(
			MenuItem::new(format!("Merge {full} into {cur}"))
				.lead(Icon::Merge)
				.on_click(move |app: &mut Kraken| run(app, Op::Merge(f.clone()))),
		);
		let f = full.clone();
		items.push(
			MenuItem::new(format!("Rebase {cur} onto {full}"))
				.lead(Icon::Rebase)
				.on_click(move |app: &mut Kraken| run(app, Op::Rebase(f.clone()))),
		);
		items.push(MenuItem::separator());
	}
	if remote.is_none() {
		let n = name.to_owned();
		items.push(item("Rename branch…", Icon::Pen, move |app| {
			super::dialog::open(app, Form::RenameBranch { name: n.clone() });
		}));
		if !here {
			let n = name.to_owned();
			items.push(item("Delete branch…", Icon::Trash, move |app| {
				super::dialog::open(app, Form::Confirm {
					title:  format!("Delete {n}?"),
					body:   String::from("The branch reference is removed; undo restores it."),
					action: String::from("Delete"),
					danger: true,
					op:     Op::DeleteBranch(n.clone()),
				});
			}));
		}
		let n = name.to_owned();
		items.push(item("Create branch here…", Icon::Branch, move |app| {
			let at = app
				.session
				.repo()
				.and_then(|r| {
					r.snap
						.branches
						.iter()
						.find(|b| b.remote.is_none() && b.name == n)
				})
				.map(|b| b.target.clone());
			super::dialog::open(app, Form::CreateBranch { at });
		}));
	} else if let Some(r) = remote {
		let (r, n) = (r.to_owned(), name.to_owned());
		items.push(item("Delete on remote…", Icon::Trash, move |app| {
			super::dialog::open(app, Form::Confirm {
				title:  format!("Delete {r}/{n}?"),
				body:   format!("Runs git push {r} --delete {n}."),
				action: String::from("Delete"),
				danger: true,
				op:     Op::DeleteRemoteBranch { remote: r.clone(), name: n.clone() },
			});
		}));
	}
	items.push(MenuItem::separator());
	items.push(item("Copy branch name", Icon::Copy, move |app| copy(app, &full)));
	open_at(app, x, y, items);
}

/// The tag menu.
pub fn tag(app: &mut Kraken, name: &str, x: f32, y: f32) {
	let remotes: Vec<String> = app
		.session
		.repo()
		.map(|r| r.snap.remotes.iter().map(|r| r.name.clone()).collect())
		.unwrap_or_default();
	let n = name.to_owned();
	let mut items = vec![
		item("Checkout tag", Icon::Tag, {
			let n = n.clone();
			move |app| run(app, Op::CheckoutDetached(n.clone()))
		}),
		item("Merge into current branch", Icon::Merge, {
			let n = n.clone();
			move |app| run(app, Op::Merge(n.clone()))
		}),
	];
	for remote in remotes {
		let n = n.clone();
		items.push(
			MenuItem::new(format!("Push to {remote}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Kraken| {
					run(app, Op::PushTag { remote: remote.clone(), name: n.clone() });
				}),
		);
	}
	items.extend([
		item("Delete tag…", Icon::Trash, {
			let n = n.clone();
			move |app| {
				super::dialog::open(app, Form::Confirm {
					title:  format!("Delete tag {n}?"),
					body:   String::from("Only the local tag is removed."),
					action: String::from("Delete"),
					danger: true,
					op:     Op::DeleteTag(n.clone()),
				});
			}
		}),
		MenuItem::separator(),
		item("Copy tag name", Icon::Copy, move |app| copy(app, &n)),
	]);
	open_at(app, x, y, items);
}

/// The stash menu for `stash@{index}`.
pub fn stash(app: &mut Kraken, index: usize, x: f32, y: f32) {
	let items = vec![
		item("Apply stash", Icon::Download, move |app| run(app, Op::StashApply(index))),
		item("Pop stash", Icon::Rewind, move |app| run(app, Op::StashPop(index))),
		MenuItem::separator(),
		item("Drop stash…", Icon::Trash, move |app| {
			super::dialog::open(app, Form::Confirm {
				title:  format!("Drop stash@{{{index}}}?"),
				body:   String::from("The stashed changes are deleted."),
				action: String::from("Drop"),
				danger: true,
				op:     Op::StashDrop(index),
			});
		}),
	];
	open_at(app, x, y, items);
}

// ------------------------------------------------------------------- files

/// Which list a file row belongs to (the menu differs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileScope {
	/// Unstaged working-tree changes.
	Unstaged,
	/// Staged changes.
	Staged,
	/// A committed file (in a commit or range).
	Committed,
}

/// The file menu for `path`.
pub fn file(app: &mut Kraken, path: &str, scope: FileScope, x: f32, y: f32) {
	let p = path.to_owned();
	let mut items = Vec::new();
	match scope {
		FileScope::Unstaged => {
			items.push(item("Stage file", Icon::Plus, {
				let p = p.clone();
				move |app| run(app, Op::Stage(vec![p.clone()]))
			}));
			items.push(item("Discard changes…", Icon::Revert, {
				let p = p.clone();
				move |app| {
					super::dialog::open(app, Form::Confirm {
						title:  format!("Discard changes to {}?", super::fmt::split_path(&p).1),
						body:   String::from(
							"The file returns to its staged state; untracked files are deleted.",
						),
						action: String::from("Discard"),
						danger: true,
						op:     Op::Discard(vec![p.clone()]),
					});
				}
			}));
		},
		FileScope::Staged => {
			items.push(item("Unstage file", Icon::Minus, {
				let p = p.clone();
				move |app| run(app, Op::Unstage(vec![p.clone()]))
			}));
		},
		FileScope::Committed => {},
	}
	if scope != FileScope::Committed {
		items.push(item("Stash file", Icon::Stash, {
			let p = p.clone();
			move |app| run(app, Op::StashFile(p.clone()))
		}));
		items.push(item("Ignore file", Icon::Eye, {
			let p = p.clone();
			move |app| run(app, Op::Ignore(p.clone()))
		}));
		if let Some(ext) = Path::new(&p).extension().and_then(|e| e.to_str()) {
			let pattern = format!("*.{ext}");
			items.push(
				MenuItem::new(format!("Ignore all .{ext} files"))
					.lead(Icon::Eye)
					.on_click(move |app: &mut Kraken| run(app, Op::Ignore(pattern.clone()))),
			);
		}
		items.push(MenuItem::separator());
	}
	items.push(item("File history", Icon::History, {
		let p = p.clone();
		move |app| {
			let request = crate::git::model::DiffRequest {
				path:       p.clone(),
				old_path:   None,
				scope:      Scope::Unstaged,
				whitespace: Default::default(),
			};
			app.session
				.with_repo(|repo, _| repo.open_file(request, crate::session::repo::OpenMode::History));
			app.render();
		}
	}));
	if scope != FileScope::Committed && super::editor::can_edit(app, &p) {
		items.push(MenuItem::new("Edit file").lead(Icon::Pen).on_click({
			let p = p.clone();
			move |app: &mut Kraken| super::editor::start(app, &p)
		}));
	}
	let editor = app.session.settings.external_editor.trim().to_owned();
	if !editor.is_empty() {
		let label = editor
			.split_whitespace()
			.next()
			.unwrap_or("editor")
			.to_owned();
		items.push(
			MenuItem::new(format!("Open in {label}"))
				.lead(Icon::Code)
				.on_click({
					let p = p.clone();
					move |app: &mut Kraken| external_editor(app, Some(&p))
				}),
		);
	}
	items.push(item("Open with default app", Icon::Open, {
		let p = p.clone();
		move |app| open_default(app, &p)
	}));
	let reveal = if cfg!(target_os = "macos") {
		"Show in Finder"
	} else {
		"Show in file manager"
	};
	items.push(item(reveal, Icon::Folder, {
		let p = p.clone();
		move |app| reveal_file(app, &p)
	}));
	items.push(item("Copy file path", Icon::Copy, {
		let p = p.clone();
		move |app| {
			let abs = app
				.session
				.repo()
				.map_or_else(|| p.clone(), |r| r.root.join(&p).display().to_string());
			copy(app, &abs);
		}
	}));
	if scope != FileScope::Committed {
		items.push(MenuItem::separator());
		items.push(item("Delete file…", Icon::Trash, move |app| {
			super::dialog::open(app, Form::Confirm {
				title:  format!("Delete {}?", super::fmt::split_path(&p).1),
				body:   String::from("The file is removed from disk."),
				action: String::from("Delete"),
				danger: true,
				op:     Op::DeleteFile(p.clone()),
			});
		}));
	}
	open_at(app, x, y, items);
}

// -------------------------------------------------------------------- drop

/// A dragged or targeted ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefTarget {
	/// Branch (local short or `remote/name`) or tag name.
	pub name: String,
	/// A tag.
	pub tag:  bool,
}

/// The menu for dropping ref `source` on ref `target`: merge (into the
/// checked-out target), rebase, fast-forward.
pub fn drop_ref(app: &mut Kraken, source: &RefTarget, target: &RefTarget, x: f32, y: f32) {
	let Some(repo) = app.session.repo() else {
		return;
	};
	let head = match &repo.snap.head {
		Head::Branch { name, .. } => Some(name.clone()),
		Head::Detached { .. } => None,
	};
	let target_local = !target.tag
		&& repo
			.snap
			.branches
			.iter()
			.any(|b| b.remote.is_none() && b.name == target.name);
	let source_local = !source.tag
		&& repo
			.snap
			.branches
			.iter()
			.any(|b| b.remote.is_none() && b.name == source.name);
	let (s, t) = (source.name.clone(), target.name.clone());
	let mut items = Vec::new();
	if head.as_deref() == Some(t.as_str()) {
		let s = s.clone();
		items.push(
			MenuItem::new(format!("Merge {s} into {t}"))
				.lead(Icon::Merge)
				.on_click(move |app: &mut Kraken| run(app, Op::Merge(s.clone()))),
		);
	}
	if source_local {
		let (s, t) = (s.clone(), t.clone());
		items.push(
			MenuItem::new(format!("Rebase {s} onto {t}"))
				.lead(Icon::Rebase)
				.on_click(move |app: &mut Kraken| {
					run(app, Op::RebaseOnto { source: s.clone(), target: t.clone() });
				}),
		);
	}
	if target_local {
		items.push(
			MenuItem::new(format!("Fast-forward {t} to {s}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Kraken| {
					run(app, Op::FastForwardTo { source: s.clone(), target: t.clone() });
				}),
		);
	}
	if items.is_empty() {
		app.session.notes.push(
			Level::Info,
			"Nothing to do",
			format!("{} → {}", source.name, target.name),
		);
		app.render();
		return;
	}
	open_at(app, x, y, items);
}

/// The menu for picked diff rows: stage / unstage / discard, copy.
pub fn rows(app: &mut Kraken, x: f32, y: f32) {
	let Some(open) = app.session.repo().and_then(|r| r.open.as_ref()) else {
		return;
	};
	let n = open.rows.len();
	let lines = super::fmt::count(n, "line", "lines");
	let mut items = Vec::new();
	match open.request.scope {
		Scope::Unstaged => {
			items.push(apply_item(format!("Stage {lines}"), Icon::Plus, RowAction::Stage));
			items.push(apply_item(format!("Discard {lines}…"), Icon::Revert, RowAction::Discard));
		},
		Scope::Staged => {
			items.push(apply_item(format!("Unstage {lines}"), Icon::Minus, RowAction::Unstage));
		},
		_ => {},
	}
	items.push(item("Copy lines", Icon::Copy, |app| {
		let text = super::diff::picked_text(app);
		copy(app, &text);
	}));
	open_at(app, x, y, items);
}

/// A menu item applying `action` to the picked rows (discard confirms).
fn apply_item(label: String, icon: Icon, action: RowAction) -> MenuItem<Kraken> {
	MenuItem::new(label)
		.lead(icon)
		.on_click(move |app: &mut Kraken| {
			if action == RowAction::Discard {
				super::dialog::open(app, Form::DiscardRows);
				return;
			}
			app.session
				.with_repo(|repo, notes| repo.apply_rows(action, notes));
			app.render();
		})
}

/// A labeled item with a leading icon.
fn item(label: &str, icon: Icon, f: impl Fn(&mut Kraken) + 'static) -> MenuItem<Kraken> {
	MenuItem::new(label).lead(icon).on_click(f)
}

// ------------------------------------------------------------ externals

/// Copies `text` to the clipboard and says so.
pub fn copy(app: &mut Kraken, text: &str) {
	app.ui.input.copied = Some(text.to_owned());
	let shown: String = text.chars().take(48).collect();
	app.session.notes.push(Level::Success, "Copied", shown);
	app.render();
}

/// The absolute path of repository-relative `path` (the repository root
/// when `None`).
fn absolute(app: &Kraken, path: Option<&str>) -> Option<std::path::PathBuf> {
	let root = app.session.repo()?.root.clone();
	Some(path.map_or_else(|| root.clone(), |p| root.join(p)))
}

/// Runs a user-configured command line (`code --wait`) with `arg`.
fn spawn_line(app: &mut Kraken, line: &str, arg: &Path, what: &str) {
	let mut parts = line.split_whitespace();
	let Some(program) = parts.next() else {
		app.session.notes.push(
			Level::Info,
			format!("No {what} configured"),
			"set one in Preferences › External tools",
		);
		app.render();
		return;
	};
	let mut command = Command::new(program);
	command.args(parts).arg(arg);
	if let Err(error) = command.spawn() {
		app.session
			.notes
			.push(Level::Error, format!("Could not open the {what}"), error.to_string());
		app.render();
	}
}

/// Opens `path` (or the repository) in the external editor.
pub fn external_editor(app: &mut Kraken, path: Option<&str>) {
	let Some(target) = absolute(app, path) else {
		return;
	};
	let line = app.session.settings.external_editor.clone();
	spawn_line(app, &line, &target, "editor");
}

/// Opens the repository in the external terminal.
pub fn external_terminal(app: &mut Kraken) {
	let Some(target) = absolute(app, None) else {
		return;
	};
	let line = app.session.settings.external_terminal.clone();
	spawn_line(app, &line, &target, "terminal");
}

/// Opens `path` with the system's default application (a failure becomes an
/// error note).
pub fn open_default(app: &mut Kraken, path: &str) {
	if let Some(target) = absolute(app, Some(path)) {
		app.system.open_path(target);
	}
}

/// Shows `path` in Finder / Explorer (a failure becomes an error note).
pub fn reveal_file(app: &mut Kraken, path: &str) {
	if let Some(target) = absolute(app, Some(path)) {
		app.system.reveal_path(target);
	}
}

/// The short label of commit `id` for menus.
pub fn short_id(id: &Oid) -> &str {
	short(id)
}
