//! Git context menus, and the external-tool actions they offer.
//!
//! Menus: commit, branch, tag, stash, file, ref drop and picked diff rows,
//! each about a repository ([`Origin`]). Actions: copy, reveal, open in the
//! default app, the external editor, a shell block in the repository and a
//! remote's web page in a browser block. The menus are Tern's popovers
//! ([`crate::view::menus`]): one is open at a time, and any press outside it
//! or Escape closes it.

use std::path::{Path, PathBuf};

use stencil_git::{
	model::{DiffRequest, Head, ResetMode, Scope},
	notes::Level,
	ops::Op,
	repo::{OpenMode, RowAction},
};
use stencil_icons::Icon;
use stencil_kit::{MenuHandle, MenuItem};
use stencil_ui::NodeId;

use super::{Origin, dialog::Form};
use crate::{layout::Axis, view::Tern};

/// Opens `items` with the top-left corner at viewport (`x`, `y`), shifted
/// to stay on screen; replaces any open menu. `None` without items (the
/// open menu still closes).
pub fn open_at(app: &mut Tern, x: f32, y: f32, items: Vec<MenuItem<Tern>>) -> Option<MenuHandle> {
	if items.is_empty() {
		crate::view::menus::close(app);
		return None;
	}
	let handle = crate::view::menus::open_at(app, x, y, items);
	app.ui.add_class(handle.root, "gb-menu");
	Some(handle)
}

/// Opens `items` under `anchor`, left-aligned with it.
pub fn open_below(app: &mut Tern, anchor: NodeId, items: Vec<MenuItem<Tern>>) {
	let r = app.ui.rect(anchor);
	open_at(app, r.x, r.y + r.h + 6.0, items);
}

/// Runs `op` in `origin`'s repository and re-renders.
fn run(app: &mut Tern, origin: &Origin, op: Op) {
	super::run(app, origin, op);
	app.render();
}

/// The checked-out branch name of `origin`'s repository (`None` when
/// detached or not open).
fn current(app: &Tern, origin: &Origin) -> Option<String> {
	app.session
		.repos
		.get(&origin.root)
		.and_then(|r| r.snap.head.branch().map(str::to_owned))
}

/// Opens a git block on `origin`'s repository unless the action came from
/// one: what follows shows in a block (the inspector, the diff surface).
fn reveal(app: &mut Tern, origin: &Origin) {
	if origin.block.is_none() {
		super::reveal(app, &origin.root);
	}
}

// ------------------------------------------------------------------ commit

/// The commit menu for `id`.
pub fn commit(app: &mut Tern, origin: &Origin, id: &str, x: f32, y: f32) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let is_head = repo.snap.head.oid() == Some(id);
	let subject = repo
		.snap
		.commits
		.iter()
		.find(|c| c.id == id)
		.map(|c| c.subject.clone())
		.unwrap_or_default();
	let branch = current(app, origin).unwrap_or_else(|| String::from("HEAD"));
	let id = id.to_owned();
	let mut items = vec![
		item("Checkout this commit", Icon::Commit, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| run(app, &o, Op::CheckoutDetached(id.clone()))
		}),
		item("Create branch here…", Icon::Branch, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| super::dialog::open(app, &o, Form::CreateBranch { at: Some(id.clone()) })
		}),
		item("Create tag here…", Icon::Tag, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| super::dialog::open(app, &o, Form::CreateTag { at: id.clone() })
		}),
		MenuItem::separator(),
	];
	for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
		let (label, note) = match mode {
			ResetMode::Soft => ("keep all changes", "soft"),
			ResetMode::Mixed => ("keep working copy, reset index", "mixed"),
			ResetMode::Hard => ("discard all changes", "hard"),
		};
		let (o, to) = (origin.clone(), id.clone());
		let entry = MenuItem::new(format!("Reset {branch} here — {label}"))
			.lead(Icon::Rewind)
			.sub(note)
			.on_click(move |app: &mut Tern| {
				let op = Op::Reset { to: to.clone(), mode };
				if mode == ResetMode::Hard {
					super::dialog::open(app, &o, Form::Confirm {
						title: String::from("Reset hard?"),
						body: String::from(
							"Every uncommitted change in the working tree and index is discarded.",
						),
						action: String::from("Reset hard"),
						danger: true,
						op,
					});
				} else {
					run(app, &o, op);
				}
			});
		items.push(entry);
	}
	if is_head {
		let o = origin.clone();
		items.push(item("Edit commit message…", Icon::Pen, move |app| {
			let detail = app
				.session
				.repos
				.get(&o.root)
				.and_then(|r| r.detail.clone());
			let (summary, body) = detail.map_or_else(
				|| (String::new(), String::new()),
				|d| (d.subject.clone(), d.body.clone()),
			);
			super::dialog::open(app, &o, Form::EditMessage { summary, body });
		}));
	}
	items.extend([
		item("Cherry-pick commit", Icon::Cherry, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| run(app, &o, Op::CherryPick(id.clone()))
		}),
		item("Revert commit", Icon::Revert, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| run(app, &o, Op::Revert(id.clone()))
		}),
		MenuItem::separator(),
		item("Copy commit SHA", Icon::Hash, {
			let id = id.clone();
			move |app| copy(app, &id)
		}),
		item("Copy commit message", Icon::Message, {
			let o = origin.clone();
			move |app| {
				let detail = app
					.session
					.repos
					.get(&o.root)
					.and_then(|r| r.detail.clone());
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
			}
		}),
		item("Save as patch…", Icon::Download, {
			let (o, id) = (origin.clone(), id.clone());
			move |app| super::dialog::open(app, &o, Form::SavePatch { id: id.clone() })
		}),
		item("Explain with AI", Icon::Sparkle, {
			let o = origin.clone();
			move |app| {
				reveal(app, &o);
				app.session
					.repos
					.with(&o.root, |repo, _| repo.select_commit(&id, false, false));
				app.session.repos.ask_ai_commit(&o.root);
				app.render();
			}
		}),
	]);
	open_at(app, x, y, items);
}

// ---------------------------------------------------------------- branches

/// The branch menu for local branch `name`, or remote-tracking
/// `remote/name` when `remote` is set.
pub fn branch(app: &mut Tern, origin: &Origin, name: &str, remote: Option<&str>, x: f32, y: f32) {
	let current = current(app, origin);
	let here = current.as_deref() == Some(name) && remote.is_none();
	let cur = current.unwrap_or_else(|| String::from("HEAD"));
	let full = remote.map_or_else(|| name.to_owned(), |r| format!("{r}/{name}"));
	let mut items = Vec::new();
	if !here {
		let (o, f) = (origin.clone(), full.clone());
		items.push(item("Checkout", Icon::Check, move |app| run(app, &o, Op::Checkout(f.clone()))));
		let (o, f) = (origin.clone(), full.clone());
		items.push(
			MenuItem::new(format!("Fast-forward {cur} to {full}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Tern| run(app, &o, Op::FastForward(f.clone()))),
		);
		let (o, f) = (origin.clone(), full.clone());
		items.push(
			MenuItem::new(format!("Merge {full} into {cur}"))
				.lead(Icon::Merge)
				.on_click(move |app: &mut Tern| run(app, &o, Op::Merge(f.clone()))),
		);
		let (o, f) = (origin.clone(), full.clone());
		items.push(
			MenuItem::new(format!("Rebase {cur} onto {full}"))
				.lead(Icon::Rebase)
				.on_click(move |app: &mut Tern| run(app, &o, Op::Rebase(f.clone()))),
		);
		items.push(MenuItem::separator());
	}
	if remote.is_none() {
		let (o, n) = (origin.clone(), name.to_owned());
		items.push(item("Rename branch…", Icon::Pen, move |app| {
			super::dialog::open(app, &o, Form::RenameBranch { name: n.clone() });
		}));
		if !here {
			let (o, n) = (origin.clone(), name.to_owned());
			items.push(item("Delete branch…", Icon::Trash, move |app| {
				super::dialog::open(app, &o, Form::Confirm {
					title:  format!("Delete {n}?"),
					body:   String::from("The branch reference is removed; undo restores it."),
					action: String::from("Delete"),
					danger: true,
					op:     Op::DeleteBranch(n.clone()),
				});
			}));
		}
		let (o, n) = (origin.clone(), name.to_owned());
		items.push(item("Create branch here…", Icon::Branch, move |app| {
			let at = app
				.session
				.repos
				.get(&o.root)
				.and_then(|r| {
					r.snap
						.branches
						.iter()
						.find(|b| b.remote.is_none() && b.name == n)
				})
				.map(|b| b.target.clone());
			super::dialog::open(app, &o, Form::CreateBranch { at });
		}));
	} else if let Some(r) = remote {
		let (o, r, n) = (origin.clone(), r.to_owned(), name.to_owned());
		items.push(item("Delete on remote…", Icon::Trash, move |app| {
			super::dialog::open(app, &o, Form::Confirm {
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
pub fn tag(app: &mut Tern, origin: &Origin, name: &str, x: f32, y: f32) {
	let remotes: Vec<String> = app
		.session
		.repos
		.get(&origin.root)
		.map(|r| r.snap.remotes.iter().map(|r| r.name.clone()).collect())
		.unwrap_or_default();
	let n = name.to_owned();
	let mut items = vec![
		item("Checkout tag", Icon::Tag, {
			let (o, n) = (origin.clone(), n.clone());
			move |app| run(app, &o, Op::CheckoutDetached(n.clone()))
		}),
		item("Merge into current branch", Icon::Merge, {
			let (o, n) = (origin.clone(), n.clone());
			move |app| run(app, &o, Op::Merge(n.clone()))
		}),
	];
	for remote in remotes {
		let (o, n) = (origin.clone(), n.clone());
		items.push(
			MenuItem::new(format!("Push to {remote}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Tern| {
					run(app, &o, Op::PushTag { remote: remote.clone(), name: n.clone() });
				}),
		);
	}
	items.extend([
		item("Delete tag…", Icon::Trash, {
			let (o, n) = (origin.clone(), n.clone());
			move |app| {
				super::dialog::open(app, &o, Form::Confirm {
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
pub fn stash(app: &mut Tern, origin: &Origin, index: usize, x: f32, y: f32) {
	let items = vec![
		item("Apply stash", Icon::Download, {
			let o = origin.clone();
			move |app| run(app, &o, Op::StashApply(index))
		}),
		item("Pop stash", Icon::Rewind, {
			let o = origin.clone();
			move |app| run(app, &o, Op::StashPop(index))
		}),
		MenuItem::separator(),
		item("Drop stash…", Icon::Trash, {
			let o = origin.clone();
			move |app| {
				super::dialog::open(app, &o, Form::Confirm {
					title:  format!("Drop stash@{{{index}}}?"),
					body:   String::from("The stashed changes are deleted."),
					action: String::from("Drop"),
					danger: true,
					op:     Op::StashDrop(index),
				});
			}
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
pub fn file(app: &mut Tern, origin: &Origin, path: &str, scope: FileScope, x: f32, y: f32) {
	let p = path.to_owned();
	let mut items = Vec::new();
	match scope {
		FileScope::Unstaged => {
			items.push(item("Stage file", Icon::Plus, {
				let (o, p) = (origin.clone(), p.clone());
				move |app| run(app, &o, Op::Stage(vec![p.clone()]))
			}));
			items.push(item("Discard changes…", Icon::Revert, {
				let (o, p) = (origin.clone(), p.clone());
				move |app| {
					super::dialog::open(app, &o, Form::Confirm {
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
				let (o, p) = (origin.clone(), p.clone());
				move |app| run(app, &o, Op::Unstage(vec![p.clone()]))
			}));
		},
		FileScope::Committed => {},
	}
	if scope != FileScope::Committed {
		items.push(item("Stash file", Icon::Stash, {
			let (o, p) = (origin.clone(), p.clone());
			move |app| run(app, &o, Op::StashFile(p.clone()))
		}));
		items.push(item("Ignore file", Icon::Eye, {
			let (o, p) = (origin.clone(), p.clone());
			move |app| run(app, &o, Op::Ignore(p.clone()))
		}));
		if let Some(ext) = Path::new(&p).extension().and_then(|e| e.to_str()) {
			let (o, pattern) = (origin.clone(), format!("*.{ext}"));
			items.push(
				MenuItem::new(format!("Ignore all .{ext} files"))
					.lead(Icon::Eye)
					.on_click(move |app: &mut Tern| run(app, &o, Op::Ignore(pattern.clone()))),
			);
		}
		items.push(MenuItem::separator());
	}
	items.push(item("File history", Icon::History, {
		let (o, p) = (origin.clone(), p.clone());
		move |app| {
			let request = DiffRequest {
				path:       p.clone(),
				old_path:   None,
				scope:      Scope::Unstaged,
				whitespace: Default::default(),
			};
			reveal(app, &o);
			app.session
				.repos
				.with(&o.root, |repo, _| repo.open_file(request, OpenMode::History));
			app.render();
		}
	}));
	if scope != FileScope::Committed && super::editor::can_edit(app, origin, &p) {
		let (o, p) = (origin.clone(), p.clone());
		items.push(
			MenuItem::new("Edit file")
				.lead(Icon::Pen)
				.on_click(move |app: &mut Tern| super::editor::start(app, &o, &p)),
		);
	}
	let editor = app.session.settings.git.external_editor.trim().to_owned();
	if !editor.is_empty() {
		let label = editor
			.split_whitespace()
			.next()
			.unwrap_or("editor")
			.to_owned();
		let (o, p) = (origin.clone(), p.clone());
		items.push(
			MenuItem::new(format!("Open in {label}"))
				.lead(Icon::Code)
				.on_click(move |app: &mut Tern| external_editor(app, &o, Some(&p))),
		);
	}
	items.push(item("Open with default app", Icon::Open, {
		let (o, p) = (origin.clone(), p.clone());
		move |app| open_default(app, &o, &p)
	}));
	let reveal_label = if cfg!(target_os = "macos") {
		"Show in Finder"
	} else {
		"Show in file manager"
	};
	items.push(item(reveal_label, Icon::Folder, {
		let (o, p) = (origin.clone(), p.clone());
		move |app| reveal_file(app, &o, &p)
	}));
	items.push(item("Copy file path", Icon::Copy, {
		let abs = absolute(origin, Some(&p)).display().to_string();
		move |app| copy(app, &abs)
	}));
	if scope != FileScope::Committed {
		let o = origin.clone();
		items.push(MenuItem::separator());
		items.push(item("Delete file…", Icon::Trash, move |app| {
			super::dialog::open(app, &o, Form::Confirm {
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
pub fn drop_ref(
	app: &mut Tern,
	origin: &Origin,
	source: &RefTarget,
	target: &RefTarget,
	x: f32,
	y: f32,
) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let head = match &repo.snap.head {
		Head::Branch { name, .. } => Some(name.clone()),
		Head::Detached { .. } => None,
	};
	let local = |r: &RefTarget| {
		!r.tag
			&& repo
				.snap
				.branches
				.iter()
				.any(|b| b.remote.is_none() && b.name == r.name)
	};
	let (target_local, source_local) = (local(target), local(source));
	let (s, t) = (source.name.clone(), target.name.clone());
	let mut items = Vec::new();
	if head.as_deref() == Some(t.as_str()) {
		let (o, s) = (origin.clone(), s.clone());
		items.push(
			MenuItem::new(format!("Merge {s} into {t}"))
				.lead(Icon::Merge)
				.on_click(move |app: &mut Tern| run(app, &o, Op::Merge(s.clone()))),
		);
	}
	if source_local {
		let (o, s, t) = (origin.clone(), s.clone(), t.clone());
		items.push(
			MenuItem::new(format!("Rebase {s} onto {t}"))
				.lead(Icon::Rebase)
				.on_click(move |app: &mut Tern| {
					run(app, &o, Op::RebaseOnto { source: s.clone(), target: t.clone() });
				}),
		);
	}
	if target_local {
		let o = origin.clone();
		items.push(
			MenuItem::new(format!("Fast-forward {t} to {s}"))
				.lead(Icon::Push)
				.on_click(move |app: &mut Tern| {
					run(app, &o, Op::FastForwardTo { source: s.clone(), target: t.clone() });
				}),
		);
	}
	if items.is_empty() {
		app.session.repos.notes.push(
			Level::Info,
			"Nothing to do",
			format!("{} → {}", source.name, target.name),
		);
		app.render();
		return;
	}
	open_at(app, x, y, items);
}

/// The menu for the rows picked in git block `id`'s diff: stage / unstage
/// / discard, copy.
pub fn rows(app: &mut Tern, id: u64, x: f32, y: f32) {
	let Some(open) = super::repo(app, id).and_then(|r| r.open.as_ref()) else {
		return;
	};
	let lines = super::fmt::count(open.rows.len(), "line", "lines");
	let mut items = Vec::new();
	match open.request.scope {
		Scope::Unstaged => {
			items.push(apply_item(id, format!("Stage {lines}"), Icon::Plus, RowAction::Stage));
			items.push(apply_item(id, format!("Discard {lines}…"), Icon::Revert, RowAction::Discard));
		},
		Scope::Staged => {
			items.push(apply_item(id, format!("Unstage {lines}"), Icon::Minus, RowAction::Unstage));
		},
		_ => {},
	}
	items.push(item("Copy lines", Icon::Copy, move |app| {
		let text = super::diff::picked_text(app, id);
		copy(app, &text);
	}));
	open_at(app, x, y, items);
}

/// A menu item applying `action` to the rows picked in git block `id`'s
/// diff (discard confirms).
fn apply_item(id: u64, label: String, icon: Icon, action: RowAction) -> MenuItem<Tern> {
	MenuItem::new(label)
		.lead(icon)
		.on_click(move |app: &mut Tern| {
			if action == RowAction::Discard {
				if let Some(origin) = Origin::block(app, id) {
					super::dialog::open(app, &origin, Form::DiscardRows);
				}
				return;
			}
			super::with_repo(app, id, |repo, notes| repo.apply_rows(action, notes));
			app.render();
		})
}

/// A labeled item with a leading icon.
fn item(label: &str, icon: Icon, f: impl Fn(&mut Tern) + 'static) -> MenuItem<Tern> {
	MenuItem::new(label).lead(icon).on_click(f)
}

// ------------------------------------------------------------ externals

/// Copies `text` to the clipboard and says so.
pub fn copy(app: &mut Tern, text: &str) {
	app.ui.input.copied = Some(text.to_owned());
	let shown: String = text.chars().take(48).collect();
	app.session
		.repos
		.notes
		.push(Level::Success, "Copied", shown);
	app.render();
}

/// The absolute path of repository-relative `path` in `origin`'s
/// repository (the repository root when `None`).
fn absolute(origin: &Origin, path: Option<&str>) -> PathBuf {
	path.map_or_else(|| origin.root.clone(), |p| origin.root.join(p))
}

/// Runs a user-configured command line (`code --wait`) with `arg`.
fn spawn_line(app: &mut Tern, line: &str, arg: &Path, what: &str) {
	let mut parts = line.split_whitespace();
	let Some(program) = parts.next() else {
		app.session.repos.notes.push(
			Level::Info,
			format!("No {what} configured"),
			"set one in Preferences › Git",
		);
		app.render();
		return;
	};
	let mut command = std::process::Command::new(program);
	command.args(parts).arg(arg);
	match command.spawn() {
		Ok(child) => {
			tracing::debug!(program, pid = child.id(), kind = what, "started an external tool");
		},
		Err(error) => {
			tracing::warn!(program, kind = what, error = %error, "cannot start an external tool");
			app.session.repos.notes.push(
				Level::Error,
				format!("Could not open the {what}"),
				error.to_string(),
			);
			app.render();
		},
	}
}

/// Opens `path` (or the repository) of `origin`'s repository in the
/// external editor.
pub fn external_editor(app: &mut Tern, origin: &Origin, path: Option<&str>) {
	let target = absolute(origin, path);
	let line = app.session.settings.git.external_editor.clone();
	spawn_line(app, &line, &target, "editor");
}

/// Opens a shell block in `origin`'s repository beside the focused pane
/// (Open terminal here).
pub fn external_terminal(app: &mut Tern, origin: &Origin) {
	app.session.split_in(Axis::Row, origin.root.clone());
	app.render();
}

/// Opens `path` of `origin`'s repository with the system's default
/// application.
pub fn open_default(app: &mut Tern, origin: &Origin, path: &str) {
	app.system.open_path(absolute(origin, Some(path)));
}

/// Shows `path` of `origin`'s repository in Finder / Explorer.
pub fn reveal_file(app: &mut Tern, origin: &Origin, path: &str) {
	app.system.reveal_path(absolute(origin, Some(path)));
}

/// Opens remote `name`'s web page in a browser block (nothing without
/// one).
pub fn open_remote(app: &mut Tern, origin: &Origin, name: &str) {
	let page = app.session.repos.get(&origin.root).and_then(|r| {
		r.snap
			.remotes
			.iter()
			.find(|x| x.name == name)
			.and_then(|x| remote_page(&x.url))
	});
	if let Some(page) = page {
		crate::view::browser::open(app, &page);
	}
}

/// The web page of a git remote at `url`: `https://host/path` (`http://`
/// kept) without `.git`, for `http(s)://`, `ssh://`, `git://` and scp-like
/// (`git@host:path`) remotes; `None` for local paths and other schemes.
pub fn remote_page(url: &str) -> Option<String> {
	let url = url.trim();
	let (scheme, host, path) = match url.split_once("://") {
		Some((scheme @ ("https" | "http"), rest)) => {
			let (authority, path) = rest.split_once('/')?;
			let host = authority
				.rsplit_once('@')
				.map_or(authority, |(_, host)| host);
			(scheme, host, path)
		},
		Some(("ssh" | "git" | "git+ssh" | "ssh+git", rest)) => {
			let (authority, path) = rest.split_once('/')?;
			let host = authority
				.rsplit_once('@')
				.map_or(authority, |(_, host)| host);
			// The SSH port is no web server's.
			("https", host.split(':').next()?, path)
		},
		Some(_) => return None,
		None => {
			let (authority, path) = url.split_once(':')?;
			let remote = (authority.contains('.') || authority.contains('@'))
				&& !authority.contains(['/', '\\']);
			if !remote {
				return None;
			}
			(
				"https",
				authority
					.rsplit_once('@')
					.map_or(authority, |(_, host)| host),
				path,
			)
		},
	};
	let path = path.trim_matches('/');
	let path = path.strip_suffix(".git").unwrap_or(path);
	(!host.is_empty() && !path.is_empty()).then(|| format!("{scheme}://{host}/{path}"))
}

#[cfg(test)]
mod tests {
	use super::remote_page;

	#[test]
	fn remotes_map_to_their_web_pages() {
		let page = remote_page;
		assert_eq!(
			page("git@github.com:can1357/stencil.git").as_deref(),
			Some("https://github.com/can1357/stencil")
		);
		assert_eq!(
			page("https://github.com/can1357/stencil.git").as_deref(),
			Some("https://github.com/can1357/stencil")
		);
		assert_eq!(
			page("ssh://git@gitlab.example.com:2222/team/app.git").as_deref(),
			Some("https://gitlab.example.com/team/app")
		);
		assert_eq!(
			page("http://localhost:3000/me/repo").as_deref(),
			Some("http://localhost:3000/me/repo")
		);
		assert_eq!(page("/srv/git/repo.git"), None);
		assert_eq!(page("../other"), None);
		assert_eq!(page("C:\\repos\\x"), None);
		assert_eq!(page("file:///srv/repo"), None);
	}
}
