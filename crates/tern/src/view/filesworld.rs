//! World commands for the Files pane (see `world`):
//!
//! - `files show|hide|toggle|focus`: the pane.
//! - `files fixture small|git|wide|deep|denied|empty|synth <n>`: builds a
//!   deterministic tree in the temp directory and moves the focused block there
//!   (the root follows it). `small`: mixed kinds, dotfiles, a symlink, a
//!   compact chain; `git`: a repository with modified, staged, untracked,
//!   conflicted and ignored files (pinned dates); `wide`: 10 000 files in one
//!   folder; `deep`: a compact chain over two nested folders (a three-level
//!   sticky stack); `synth <n>`: an `n`-entry balanced tree (perf); `denied`: a
//!   folder without permission; `empty`: nothing.
//! - `files root <path>` / `files follow`: pin / unpin.
//! - `files expand <rel>…` / `collapse <rel>…` / `select <rel>…` / `cursor
//!   <rel>`: model operations on the shown root.
//! - `files filter "<query>"`: types into the filter (empty clears).
//! - `files touch <rel>` / `rm <rel>` / `storm <n>`: change the fixture on disk
//!   (the watcher reports it).
//! - `files hold` / `release`: answers wait (loading states) / flow again.
//! - `files poll` / `watch`: poll instead of watching (the "Not live" state) /
//!   watch again.
//! - `files width <px>`, `files reveal <rel>`.
//! - `files model <n>`: `n` synthetic rows merged into the shown root's model,
//!   every folder open (perf: no disk involved).
//! - `files wait`: settles once no listing, status, filter or operation is on
//!   its way.

use std::path::{Path, PathBuf};

use stencil_files::{model::Load, proto::Prio};
use stencil_window::{CommandError, Settle};

use super::{Tern, files};
use crate::filetree::{self, RootKey};

/// Settle after a command (ms).
const SETTLED_MS: f64 = 350.0;

/// A Files world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Files {
	/// `files show|hide|toggle|focus`.
	Pane(&'static str),
	/// `files fixture <name> [n]`.
	Fixture(String, usize),
	/// `files root <path>`.
	Root(PathBuf),
	/// `files follow`.
	Follow,
	/// `files expand|collapse|select <rel>…`, `cursor <rel>`.
	Rows(&'static str, Vec<String>),
	/// `files filter "<query>"`.
	Filter(String),
	/// `files touch|rm <rel>`.
	Change(&'static str, String),
	/// `files storm <n>`.
	Storm(usize),
	/// `files hold|release`.
	Hold(bool),
	/// `files poll|watch`.
	Watch(bool),
	/// `files width <px>`.
	Width(u16),
	/// `files reveal <rel>`.
	Reveal(String),
	/// `files wait`.
	Wait,
	/// `files model <n>`: `n` synthetic rows merged into the shown root's
	/// model, every folder open (perf: no disk involved).
	Model(usize),
}

/// Canonical DSL spelling; parses back to the same command.
impl std::fmt::Display for Files {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Pane(what) => write!(f, "files {what}"),
			Self::Fixture(name, n) if name == "synth" => write!(f, "files fixture synth {n}"),
			Self::Fixture(name, _) => write!(f, "files fixture {name}"),
			Self::Root(path) => write!(f, "files root {:?}", path.to_string_lossy()),
			Self::Follow => write!(f, "files follow"),
			Self::Rows(op, paths) => {
				write!(f, "files {op}")?;
				paths.iter().try_for_each(|p| write!(f, " {p:?}"))
			},
			Self::Filter(query) => write!(f, "files filter {query:?}"),
			Self::Change(op, rel) => write!(f, "files {op} {rel:?}"),
			Self::Storm(n) => write!(f, "files storm {n}"),
			Self::Hold(on) => write!(f, "files {}", if *on { "hold" } else { "release" }),
			Self::Watch(on) => write!(f, "files {}", if *on { "watch" } else { "poll" }),
			Self::Width(px) => write!(f, "files width {px}"),
			Self::Reveal(rel) => write!(f, "files reveal {rel:?}"),
			Self::Wait => write!(f, "files wait"),
			Self::Model(n) => write!(f, "files model {n}"),
		}
	}
}

impl Files {
	/// Parses `files …`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let usage = || {
			String::from(
				"files takes show|hide|toggle|focus|fixture|root|follow|expand|collapse|select|\
				 cursor|filter|touch|rm|storm|hold|release|poll|watch|width|reveal|model|wait",
			)
		};
		let (head, rest) = words.split_first().ok_or_else(usage)?;
		let rest: Vec<String> = rest.iter().map(|w| (*w).to_owned()).collect();
		let one = || {
			rest
				.first()
				.cloned()
				.ok_or_else(|| format!("files {head} takes a path"))
		};
		Ok(match *head {
			"show" => Self::Pane("show"),
			"hide" => Self::Pane("hide"),
			"toggle" => Self::Pane("toggle"),
			"focus" => Self::Pane("focus"),
			"fixture" => {
				let name = one()?;
				let n = rest.get(1).and_then(|n| n.parse().ok()).unwrap_or(0);
				if !matches!(
					name.as_str(),
					"small" | "git" | "wide" | "deep" | "denied" | "empty" | "synth"
				) {
					return Err(String::from(
						"files fixture takes small, git, wide, deep, denied, empty or synth <n>",
					));
				}
				Self::Fixture(name, n)
			},
			"root" => Self::Root(PathBuf::from(one()?)),
			"follow" => Self::Follow,
			"expand" => Self::Rows("expand", rest),
			"collapse" => Self::Rows("collapse", rest),
			"select" => Self::Rows("select", rest),
			"cursor" => Self::Rows("cursor", rest),
			"filter" => Self::Filter(rest.join(" ")),
			"touch" => Self::Change("touch", one()?),
			"rm" => Self::Change("rm", one()?),
			"storm" => Self::Storm(
				one()?
					.parse()
					.map_err(|_| String::from("files storm takes a count"))?,
			),
			"hold" => Self::Hold(true),
			"release" => Self::Hold(false),
			"poll" => Self::Watch(false),
			"watch" => Self::Watch(true),
			"width" => Self::Width(
				one()?
					.parse()
					.map_err(|_| String::from("files width takes px"))?,
			),
			"reveal" => Self::Reveal(one()?),
			"wait" => Self::Wait,
			"model" => Self::Model(
				one()?
					.parse()
					.map_err(|_| String::from("files model takes a row count"))?,
			),
			_ => return Err(usage()),
		})
	}

	/// Runs the command.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let fail = |text: String| CommandError::Failed(text);
		match self {
			Self::Pane(what) => {
				match *what {
					"show" => files::set_open(app, true),
					"hide" => files::set_open(app, false),
					"toggle" => {
						let open = files::is_open(app);
						files::set_open(app, !open);
					},
					_ => {
						app.render();
						files::focus(app);
					},
				}
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Fixture(name, n) => {
				let dir = fixture(name, *n).map_err(|e| fail(format!("fixture {name}: {e}")))?;
				let id = app
					.session
					.focus_id()
					.ok_or_else(|| fail(String::from("no focused block")))?;
				if let Some(pane) = app.session.pane_mut(id) {
					pane.cwd.clone_from(&dir);
				}
				if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
					term.write(
						format!("cd {}\r", crate::browse::shell_quote(&dir.to_string_lossy())).as_bytes(),
					);
				}
				files::set_open(app, true);
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Root(path) => {
				files::set_open(app, true);
				filetree::pin(
					&mut app.session,
					Some(RootKey { host: crate::session::hosts::LOCAL, path: path.clone() }),
				);
			},
			Self::Follow => filetree::pin(&mut app.session, None),
			Self::Rows(op, paths) => {
				app.render();
				rows(app, op, paths).map_err(fail)?;
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Filter(query) => {
				files::input::open_filter(app);
				let input = app.tree.input;
				app.ui.set_input_value(input, query);
				filetree::set_filter(&mut app.session, query);
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Change(op, rel) => {
				let root = app
					.session
					.files
					.root()
					.map(|r| r.key.path.clone())
					.ok_or_else(|| fail(String::from("no root")))?;
				let path = root.join(rel);
				let done = if *op == "touch" {
					if let Some(parent) = path.parent() {
						let _ = std::fs::create_dir_all(parent);
					}
					std::fs::write(&path, b"")
				} else if path.is_dir() {
					std::fs::remove_dir_all(&path)
				} else {
					std::fs::remove_file(&path)
				};
				done.map_err(|e| fail(format!("{}: {e}", path.display())))?;
				return Ok(Settle::Until { done: settled, then: 600.0 });
			},
			Self::Storm(n) => {
				let root = app
					.session
					.files
					.root()
					.map(|r| r.key.path.clone())
					.ok_or_else(|| fail(String::from("no root")))?;
				let dir = root.join("storm");
				std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
				for i in 0..*n {
					std::fs::write(dir.join(format!("f{i}")), b"").map_err(|e| fail(e.to_string()))?;
				}
				return Ok(Settle::Until { done: settled, then: 1000.0 });
			},
			Self::Hold(on) => {
				app.session.files.hold = *on;
				if !*on {
					super::files::poll(app);
				}
			},
			Self::Watch(on) => filetree::set_watching(&mut app.session, *on),
			Self::Width(px) => {
				app.session.settings.file_tree.width = *px;
			},
			Self::Reveal(rel) => {
				files::set_open(app, true);
				app.render();
				filetree::reveal(&mut app.session, rel.as_bytes().to_vec(), true);
				app.render();
				files::focus_rows(app);
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Wait => return Ok(Settle::Until { done: settled, then: SETTLED_MS }),
			Self::Model(n) => model(app, *n).map_err(fail)?,
		}
		app.render();
		Ok(Settle::Until { done: settled, then: SETTLED_MS })
	}
}

/// Whether the pane has nothing on its way (answers held count as
/// settled).
fn settled(app: &Tern) -> bool {
	app.session.files.hold || !app.session.files.busy()
}

/// Model operations by relative path.
fn rows(app: &mut Tern, op: &str, paths: &[String]) -> Result<(), String> {
	let view = filetree::view_of(&app.session.settings.file_tree);
	let mut picked = Vec::new();
	for rel in paths {
		let root = app.session.files.root_mut().ok_or("no root")?;
		let Some(node) = root.tree.resolve(rel.as_bytes()) else {
			if op != "expand" {
				return Err(format!("{rel} is not listed"));
			}
			// Not listed yet (its parent is on its way): it and the folders
			// down to it open as their listings land; the nearest listed
			// ancestor opens and lists now.
			let mut at = rel.as_bytes();
			loop {
				root.restore.insert(at.to_vec());
				at = stencil_files::status::parent(at);
				if at.is_empty() {
					break;
				}
				if let Some(n) = root.tree.resolve(at) {
					root.tree.set_open(n, true);
					if let Some(i) = root.flat.find(&root.tree, n)
						&& root.tree.load(n) == Load::Loaded
					{
						root.flat.expand(&root.tree, view, i);
						root.follow_splices();
					} else {
						app.session.files.list(n, Prio::Visible);
					}
					break;
				}
			}
			continue;
		};
		match op {
			"expand" | "collapse" => {
				let open = op == "expand";
				root.tree.set_open(node, open);
				match (open, root.flat.find(&root.tree, node)) {
					(true, Some(i)) if root.tree.load(node) == Load::Loaded => {
						root.flat.expand(&root.tree, view, i);
					},
					(false, Some(i)) => {
						root.flat.collapse(i);
					},
					(true, _) => {
						root.follow_splices();
						app.session.files.list(node, Prio::Visible);
						continue;
					},
					_ => {},
				}
				root.follow_splices();
			},
			_ => {
				let i = root
					.flat
					.find(&root.tree, node)
					.ok_or_else(|| format!("{rel} is not shown"))?;
				picked.push(i);
			},
		}
	}
	app.session.files.generation += 1;
	if !picked.is_empty() {
		let root = app.session.files.root_mut().ok_or("no root")?;
		let sel = root.shown_mut().2;
		for (k, &i) in picked.iter().enumerate() {
			if k == 0 || op == "cursor" {
				sel.select_only(i);
			} else {
				sel.toggle(i);
			}
		}
		app.render();
		files::focus_rows(app);
	}
	Ok(())
}

/// Merges `n` synthetic rows into the shown root: 100 folders of
/// `n / 100` files, every folder open.
fn model(app: &mut Tern, n: usize) -> Result<(), String> {
	use stencil_files::listing::{Flags, Kind, Listing};
	let view = filetree::view_of(&app.session.settings.file_tree);
	let root = app.session.files.root_mut().ok_or("no root")?;
	let folders = 100.min(n.max(1));
	let per = n / folders;
	let mut top = Listing::with_capacity(folders);
	for f in 0..folders {
		top.push(format!("dir{f:03}").as_bytes(), Kind::Dir, Flags(0));
	}
	top.sort();
	let at = root.tree.root();
	root.tree.merge(at, &top);
	let dirs: Vec<_> = root.tree.kids(at).to_vec();
	for (f, dir) in dirs.into_iter().enumerate() {
		let mut files = Listing::with_capacity(per);
		for i in 0..per {
			let kind = if i % 7 == 0 { "md" } else { "rs" };
			files.push(format!("file{f:03}_{i:06}.{kind}").as_bytes(), Kind::File, Flags(0));
		}
		files.sort();
		root.tree.merge(dir, &files);
		root.tree.set_open(dir, true);
	}
	root.rebuild(view);
	root.sel.clear();
	app.session.files.generation += 1;
	app.render();
	Ok(())
}

/// Builds fixture `name` (`n` entries for `synth`) in the temp directory;
/// returns its root. Each build claims its own parent, the lowest
/// `tern-files/<k>` whose lock no build holds (locks last as long as
/// their process), so builds running at once — `tern shot` running
/// themes, other processes — never share one, and a lone session's
/// paths stay the same run to run; the root keeps the name
/// `tern-files-<name>` that shots show.
fn fixture(name: &str, n: usize) -> std::io::Result<PathBuf> {
	static HELD: parking_lot::Mutex<Vec<std::fs::File>> = parking_lot::Mutex::new(Vec::new());
	let base = std::env::temp_dir().join("tern-files");
	std::fs::create_dir_all(&base)?;
	let mut k = 0_usize;
	let parent = loop {
		let lock = std::fs::File::create(base.join(format!("{k}.lock")))?;
		match lock.try_lock() {
			Ok(()) => {
				HELD.lock().push(lock);
				break base.join(k.to_string());
			},
			Err(std::fs::TryLockError::WouldBlock) => k += 1,
			Err(std::fs::TryLockError::Error(e)) => return Err(e),
		}
	};
	let dir = parent.join(format!("tern-files-{name}"));
	if dir.exists() {
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			let _ =
				std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755));
		}
		std::fs::remove_dir_all(&dir)?;
	}
	std::fs::create_dir_all(&dir)?;
	let dir = dunce::canonicalize(&dir)?;
	let write = |rel: &str, text: &str| -> std::io::Result<()> {
		let path = dir.join(rel);
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent)?;
		}
		std::fs::write(path, text)
	};
	match name {
		"small" | "denied" => {
			for rel in [
				"crates/tern/src/main.rs",
				"crates/tern/src/view/files.rs",
				"crates/tern/src/view/keys.rs",
				"crates/tern/Cargo.toml",
				"docs/guide.md",
				"docs/images/hero.png",
				"scripts/build.sh",
				"README.md",
				"Cargo.lock",
				"package.json",
				"Dockerfile",
				"justfile",
				".env",
				".gitignore",
				"notes.txt",
				"file2.txt",
				"file10.txt",
				"archive.tar.gz",
			] {
				write(rel, "")?;
			}
			#[cfg(unix)]
			std::os::unix::fs::symlink(dir.join("docs"), dir.join("docs-link"))?;
			if name == "denied" {
				write("locked/secret.txt", "")?;
				#[cfg(unix)]
				{
					use std::os::unix::fs::PermissionsExt as _;
					std::fs::set_permissions(
						dir.join("locked"),
						std::fs::Permissions::from_mode(0o000),
					)?;
				}
			}
		},
		"git" => {
			let git = |args: &[&str]| -> std::io::Result<()> {
				let out = std::process::Command::new("git")
					.current_dir(&dir)
					.args(args)
					.env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
					.env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
					.env("GIT_AUTHOR_NAME", "Tern")
					.env("GIT_AUTHOR_EMAIL", "tern@example.com")
					.env("GIT_COMMITTER_NAME", "Tern")
					.env("GIT_COMMITTER_EMAIL", "tern@example.com")
					.output()?;
				if out.status.success() {
					Ok(())
				} else {
					Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).into_owned()))
				}
			};
			git(&["init", "-q", "-b", "main"])?;
			for rel in [
				"src/lib.rs",
				"src/view/mod.rs",
				"src/view/rows.rs",
				"README.md",
				"Cargo.toml",
				"both.txt",
			] {
				write(rel, "one\n")?;
			}
			write(".gitignore", "target/\n*.log\n")?;
			git(&["add", "-A"])?;
			git(&["commit", "-q", "-m", "one"])?;
			git(&["checkout", "-q", "-b", "side"])?;
			write("both.txt", "side\n")?;
			git(&["commit", "-q", "-am", "side"])?;
			git(&["checkout", "-q", "main"])?;
			write("both.txt", "main\n")?;
			git(&["commit", "-q", "-am", "main"])?;
			let _ = git(&["merge", "-q", "side"]);
			write("src/lib.rs", "two\n")?;
			write("src/view/rows.rs", "two\n")?;
			write("src/new.rs", "new\n")?;
			git(&["add", "src/new.rs"])?;
			write("notes/todo.md", "?\n")?;
			write("target/debug/tern", "")?;
			write("build.log", "")?;
		},
		"empty" => {},
		"deep" => {
			for i in 0..40 {
				write(&format!("vendor/merman-render/src/block/block{i:02}.rs"), "")?;
			}
			for rel in [
				"mermaid_style.rs",
				"mindmap.rs",
				"model.rs",
				"packet.rs",
				"pie.rs",
				"radar.rs",
				"lib.rs",
			] {
				write(&format!("vendor/merman-render/src/{rel}"), "")?;
			}
			write("vendor/merman-render/Cargo.toml", "")?;
			write("README.md", "")?;
		},
		"wide" => {
			for i in 0..10_000 {
				write(&format!("wide/file{i:05}.rs"), "")?;
			}
			write("README.md", "")?;
		},
		_ => synth(&dir, n.max(1))?,
	}
	Ok(dir)
}

/// An `n`-entry balanced tree: folders of 32 entries, 3 levels of folders
/// then files.
fn synth(dir: &Path, n: usize) -> std::io::Result<()> {
	let per = 32;
	let mut made = 0;
	'out: for a in 0..per {
		for b in 0..per {
			let folder = dir.join(format!("d{a:02}/e{b:02}"));
			std::fs::create_dir_all(&folder)?;
			for c in 0..per * 16 {
				if made >= n {
					break 'out;
				}
				std::fs::write(folder.join(format!("f{c:04}.rs")), b"")?;
				made += 1;
			}
		}
	}
	Ok(())
}

impl Tern {
	/// The Files pane's state for `state`.
	pub fn files_state(&self) -> serde_json::Value {
		let files = &self.session.files;
		let Some(root) = files.root() else {
			return serde_json::json!({ "shown": files::shows(self), "root": null });
		};
		let (tree, flat, sel) = root.shown();
		let rel = |i: usize| {
			flat
				.get(i)
				.map(|r| String::from_utf8_lossy(&tree.rel(r.tail)).into_owned())
		};
		let (nodes, names, kids) = root.tree.bytes();
		serde_json::json!({
			"shown": files::shows(self),
			"focused": files::has_focus(self),
			"width": self.session.settings.file_tree.width,
			"root": root.key.path.display().to_string(),
			"host": root.key.host,
			"pinned": self.session.tab().is_some_and(|t| files.pins.contains_key(&t.id)),
			"repo": root.repo.as_ref().map(|p| p.display().to_string()),
			"error": root.error,
			"rows": flat.len(),
			"loaded": root.tree.len(),
			"visible": flat.rows().iter().take(200).map(|r| {
				let mut s = "  ".repeat(r.depth as usize);
				s.push_str(&String::from_utf8_lossy(&tree.rel(r.tail)));
				s
			}).collect::<Vec<_>>(),
			"cursor": sel.cursor().and_then(rel),
			"selected": sel.iter().take(64).filter_map(rel).collect::<Vec<_>>(),
			"filter": root.filter.as_ref().map(|f| serde_json::json!({
				"query": f.query, "matches": f.total, "indexed": f.indexed, "done": f.done, "ms": f.ms,
				"applyMs": self.tree.apply_ms,
			})),
			"status": { "runs": root.status.0, "lastMs": root.status.1 },
			"pending": files.busy(),
			"live": root.live,
			"pool": self.tree.pool.as_ref().map(|p| serde_json::json!({
				"visible": [p.visible().start, p.visible().end],
				"scroll": self.ui.node(self.tree.body).scroll[1],
				"deferred": p.deferred(),
			})),
			"mem": { "nodes": nodes, "names": names, "kids": kids, "status": root.tree.statuses().bytes() },
			"undo": { "depth": files.undo.len(), "redo": files.redo.len() },
			"events": files.counts.0,
			"relists": files.counts.1,
			"firstRowsMs": root.first_rows,
			"lastListMs": root.last_list,
		})
	}
}
