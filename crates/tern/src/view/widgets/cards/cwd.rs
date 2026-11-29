//! The Directory widget's card: where the focused pane is, said in full,
//! and what to do with it.
//!
//! The bar's widget names the place in a few characters (`stencil`); the
//! card gives the rest:
//!
//! - the head: the folder's icon (a worktree's, a scratch directory's) and
//!   name, what kind of project it holds (`Rust · just`, read off its marker
//!   files), the machine it is on when that isn't this one, and Copy path;
//! - the whole path as a breadcrumb (dim parents, strong leaf, as the window
//!   names places), each folder in it a click away in Files;
//! - inside a git checkout, the repository (and the linked worktree), where in
//!   it the folder is, and the branch's git part;
//! - its contents: how many folders and files, and the five changed most
//!   recently with their age, each opening on a click (a folder in Files, a
//!   file in an editor block);
//! - Show in Files and Open in Finder.
//!
//! The folder is listed off the UI thread ([`Worker`], one thread while
//! the card shows), again whenever the pane moves, a command ends or its
//! git summary changes; only this machine's folders are listed. Under
//! `widgets fixture` the listing is read in place and its ages are fixed,
//! so scenarios shoot the same pixels.
//!
//! Styles: `styles/cards/cwd.css` (`.wgc-cwd-*`).

use std::{
	path::{Path, PathBuf},
	time::Duration,
};

use jiff::{SignedDuration, Timestamp};
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, NodeId, Ui, ui};

use super::{Card, glyph_into};
use crate::{
	gitinfo::Summary,
	session::{
		file::{FileRef, Open, Where},
		hosts::{self, HostId},
	},
	view::{
		Tern,
		place::GitPart,
		widgets::{draw::Glyph, face::Cx},
	},
};

/// The Directory widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(CwdCard::default())
}

/// How many recently changed entries the card lists.
const RECENT: usize = 5;

/// How many minutes ago the fixed listing's recent entries changed
/// (`widgets fixture`).
const FIXED_AGO: [i64; RECENT] = [2, 14, 60 * 3, 60 * 26, 60 * 24 * 9];

/// Past this many entries a listing stops counting.
const MOST: u32 = 20_000;

/// How the system's file manager is named on its button.

/// The marker files that say what a folder holds, and what they say: the
/// first four found show, in this order.
const KINDS: [(&str, &str); 22] = [
	("Cargo.toml", "Rust"),
	("go.mod", "Go"),
	("Package.swift", "Swift"),
	("pyproject.toml", "Python"),
	("requirements.txt", "Python"),
	("setup.py", "Python"),
	("Gemfile", "Ruby"),
	("deno.json", "Deno"),
	("bun.lock", "Bun"),
	("bun.lockb", "Bun"),
	("package.json", "Node"),
	("build.gradle", "Gradle"),
	("build.gradle.kts", "Gradle"),
	("pom.xml", "Maven"),
	("CMakeLists.txt", "CMake"),
	("flake.nix", "Nix"),
	("Dockerfile", "Docker"),
	("compose.yaml", "Docker"),
	("docker-compose.yml", "Docker"),
	("justfile", "just"),
	("Justfile", "just"),
	("Makefile", "Make"),
];

/// The Directory card: what it showed, what it asked the worker for, and
/// its elements.
#[derive(Default)]
struct CwdCard {
	/// What [`Card::read`] took last.
	model:   Model,
	/// What the folder was listed for last.
	asked:   Option<Ask>,
	/// The newest listing.
	listing: Option<Listing>,
	/// The folder reader, once one was asked for.
	worker:  Option<Worker>,
	/// A listing asked of the worker is still out.
	waiting: bool,
	/// The elements, once mounted.
	nodes:   Option<Nodes>,
	/// What [`Card::paint`] drew last.
	painted: Option<Model>,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Model {
	/// The place's icon.
	icon:     Icon,
	/// The folder's name.
	name:     String,
	/// What it holds: `Rust · just`.
	kinds:    String,
	/// The machine it is on, when not this one.
	host:     Option<String>,
	/// Whether this machine's file manager shows it.
	local:    bool,
	/// The path's folders, root first.
	crumbs:   Vec<Crumb>,
	/// The host the paths are on.
	on:       HostId,
	/// The checkout it is in.
	repo:     Option<RepoRows>,
	/// The branch's git part.
	git:      Option<Summary>,
	/// The contents, once listed.
	contents: Option<Contents>,
}

/// A folder of the breadcrumb.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Crumb {
	/// What shows: `~`, `/`, `work`.
	name: String,
	/// Its whole path, when known.
	path: Option<PathBuf>,
}

/// The repository rows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepoRows {
	/// The project's name.
	name:     String,
	/// The linked worktree's name.
	worktree: Option<String>,
	/// Where in it the folder is (empty at its root).
	at:       String,
}

/// What the contents section shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Contents {
	/// The folder listed.
	Listed {
		/// `3 folders · 12 files`.
		count:  String,
		/// Its tooltip, hidden entries told.
		title:  String,
		/// The entries changed most recently.
		recent: Vec<Row>,
		/// What shows with no entries to list.
		note:   Option<String>,
	},
	/// Why it isn't listed.
	Note(std::borrow::Cow<'static, str>),
}

/// A recently changed entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// Its name.
	name: String,
	/// It is a folder.
	dir:  bool,
	/// How long ago it changed: `4m`.
	age:  String,
	/// Its path.
	path: PathBuf,
}

/// What a listing was asked for: the folder, and what says it may have
/// changed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ask {
	/// The pane.
	pane:    u64,
	/// The folder.
	dir:     PathBuf,
	/// How its last command ended.
	last:    Option<(i32, Duration)>,
	/// A command runs.
	running: bool,
	/// Its git summary.
	git:     Option<Summary>,
}

/// A folder's listing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listing {
	/// The folder.
	dir:  PathBuf,
	/// What reading it found.
	read: Read,
	/// The checkout it is in.
	repo: Option<Repo>,
}

/// What reading a folder found.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Read {
	/// Its entries.
	Peek(Peek),
	/// It no longer exists.
	Missing,
	/// It may not be listed.
	Denied,
	/// Another error.
	Failed,
}

/// A listed folder's entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Peek {
	/// Folders (hidden ones not counted).
	folders: u32,
	/// Files (hidden ones not counted).
	files:   u32,
	/// Hidden entries (`.name`).
	hidden:  u32,
	/// It held more than [`MOST`] entries: the counts stopped.
	more:    bool,
	/// The [`RECENT`] entries changed last, newest first.
	recent:  Vec<Entry>,
	/// What its marker files say it holds.
	kinds:   Vec<&'static str>,
}

/// A listed entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
	/// Its name.
	name:     String,
	/// It is a folder (or a link to one).
	dir:      bool,
	/// When it changed.
	modified: Option<Timestamp>,
}

/// The git checkout a folder is in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Repo {
	/// Its root.
	root:     PathBuf,
	/// The project's name: the root's, or a linked worktree's primary
	/// checkout's.
	name:     String,
	/// The linked worktree's name.
	worktree: Option<String>,
}

/// The card's elements, mounted on the first paint.
#[derive(Clone, Copy)]
struct Nodes {
	ico:      NodeId,
	name:     NodeId,
	kinds:    NodeId,
	host:     NodeId,
	path:     NodeId,
	repo:     NodeId,
	repo_v:   NodeId,
	tree_row: NodeId,
	tree_v:   NodeId,
	at_v:     NodeId,
	git_row:  NodeId,
	git:      GitPart,
	list:     NodeId,
	count:    NodeId,
	rows:     NodeId,
	note:     NodeId,
	finder:   NodeId,
}

impl Card for CwdCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = self.take(cx);
		let changed = self.painted.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn busy(&self) -> bool {
		self.waiting
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let nodes = *self.nodes.get_or_insert_with(|| mount(ui, body));
		let first = self.painted.is_none();
		let was = self.painted.take().unwrap_or_default();
		let m = &self.model;
		if first || m.icon != was.icon {
			ui.clear_children(nodes.ico);
			glyph_into(ui, nodes.ico, &Glyph::Icon(m.icon));
		}
		ui.set_text(nodes.name, &m.name);
		ui.set_text(nodes.kinds, &m.kinds);
		ui.set_attr(nodes.kinds, "hidden", m.kinds.is_empty());
		ui.set_text(nodes.host, m.host.as_deref().unwrap_or_default());
		ui.set_attr(nodes.host, "hidden", m.host.is_none());
		ui.set_attr(nodes.finder, "hidden", !m.local);
		if m.crumbs != was.crumbs || m.on != was.on {
			crumbs_into(ui, nodes.path, &m.crumbs, m.on);
		}
		ui.set_attr(nodes.repo, "hidden", m.repo.is_none());
		if let Some(repo) = &m.repo {
			ui.set_text(nodes.repo_v, &repo.name);
			ui.set_attr(nodes.tree_row, "hidden", repo.worktree.is_none());
			ui.set_text(nodes.tree_v, repo.worktree.as_deref().unwrap_or_default());
			let root = repo.at.is_empty();
			ui.set_text(
				nodes.at_v,
				&if root {
					tr!("widgets.cards_cwd.root")
				} else {
					std::borrow::Cow::Borrowed(repo.at.as_str())
				},
			);
			ui.toggle_class(nodes.at_v, "root", root);
		}
		ui.set_attr(nodes.git_row, "hidden", m.git.is_none());
		nodes.git.sync(ui, m.git.as_ref());
		ui.set_attr(nodes.list, "hidden", m.contents.is_none());
		if m.contents != was.contents
			&& let Some(contents) = &m.contents
		{
			contents_into(ui, &nodes, contents, m.on);
		}
		self.painted = Some(m.clone());
	}
}

impl CwdCard {
	/// What the card shows now: the focused pane's folder, its listing
	/// asked for when it may have changed and taken when it came.
	fn take(&mut self, cx: &Cx<'_>) -> Model {
		let s = &cx.app.session;
		// Without a folder the widget is blank and its card closed.
		let Some(pane) = s.focused().filter(|p| !p.is_carly()) else {
			return Model { icon: Icon::Folder, ..Model::default() };
		};
		let on = hosts::host_of(pane.id);
		let host = s
			.remote_host_of(pane.id)
			.map(|h| h.name.clone())
			.or_else(|| pane.dir.host.clone());
		let local = hosts::on_this_machine(on) && pane.dir.host.is_none();
		let place = s.place(pane);
		let git = s.git_of(pane.id).cloned();
		if local {
			let ask = Ask {
				pane:    pane.id,
				dir:     pane.dir.path.clone(),
				last:    pane.commands.last.as_ref().map(|l| (l.status, l.took)),
				running: pane.commands.running.is_some(),
				git:     git.clone(),
			};
			if self.asked.as_ref() != Some(&ask) {
				self.ask(cx, ask);
			}
		}
		if let Some(worker) = &self.worker {
			while let Ok(listing) = worker.done.try_recv() {
				self.listing = Some(listing);
				self.waiting = false;
			}
		}
		let listing = self
			.listing
			.as_ref()
			.filter(|l| local && l.dir == pane.dir.path);
		let name = pane
			.dir
			.path
			.file_name()
			.map_or_else(|| place.path.clone(), |n| n.to_string_lossy().into_owned());
		let kinds = match listing.map(|l| &l.read) {
			Some(Read::Peek(peek)) => peek.kinds.join(" · "),
			_ => String::new(),
		};
		let repo = listing.and_then(|l| l.repo.as_ref()).map(|repo| RepoRows {
			name:     repo.name.clone(),
			worktree: repo.worktree.clone(),
			at:       pane
				.dir
				.path
				.strip_prefix(&repo.root)
				.map_or_default(|p| p.display().to_string()),
		});
		let contents = listing.map(|l| contents(&l.read, &l.dir, cx.now));
		Model {
			icon: place.icon,
			name,
			kinds,
			host,
			local,
			crumbs: crumbs(&pane.dir.path, &place.path),
			on,
			repo,
			git,
			contents,
		}
	}

	/// Asks for folder `ask.dir`'s listing: read in place under
	/// `widgets fixture`, else by the worker (started on the first ask). A
	/// listing of another folder no longer shows.
	fn ask(&mut self, cx: &Cx<'_>, ask: Ask) {
		let feeds = &cx.app.widgets.feeds;
		if self.listing.as_ref().is_some_and(|l| l.dir != ask.dir) {
			self.listing = None;
		}
		if feeds.fixed() {
			self.listing = Some(list(&ask.dir, Some(cx.now)));
		} else {
			if self.worker.is_none() {
				self.worker = Worker::start(feeds.wake().clone());
			}
			if let Some(worker) = &self.worker {
				self.waiting = worker.ask.send(ask.dir.clone()).is_ok();
			}
		}
		self.asked = Some(ask);
	}
}

/// The folder reader: one thread while the card shows (it ends once the
/// card, and with it the asking end, goes).
struct Worker {
	/// Folders to list.
	ask:  flume::Sender<PathBuf>,
	/// Their listings.
	done: flume::Receiver<Listing>,
}

impl Worker {
	/// Starts the reader, waking the window with `wake` after each listing;
	/// `None` where no thread starts.
	fn start(wake: stencil_thread::Wake) -> Option<Self> {
		let (ask, asks) = flume::unbounded::<PathBuf>();
		let (tell, done) = flume::unbounded::<Listing>();
		#[cfg(native)]
		{
			let run = move || {
				while let Ok(mut dir) = asks.recv() {
					// Only the newest ask matters.
					while let Ok(newer) = asks.try_recv() {
						dir = newer;
					}
					let listing = list(&dir, None);
					if tell.send(listing).is_err() {
						break;
					}
					wake.wake();
				}
			};
			let started =
				stencil_thread::Builder::new("tern-cwd-card", stencil_thread::Qos::User).spawn(run);
			if let Err(e) = started {
				tracing::warn!(error = %e, "the Directory card's reader didn't start");
				return None;
			}
			Some(Self { ask, done })
		}
		#[cfg(wasm)]
		{
			let _ = (wake, asks, tell);
			drop((ask, done));
			None
		}
	}
}

/// Lists folder `dir` and finds the checkout it is in. `fixed`: the time
/// fixed data stands in at, the recent entries ordered by name and dated
/// back from it so scenarios shoot the same pixels.
fn list(dir: &Path, fixed: Option<Timestamp>) -> Listing {
	Listing { dir: dir.to_path_buf(), read: peek(dir, fixed), repo: repo(dir) }
}

/// Reads folder `dir`'s entries (see [`list`]).
fn peek(dir: &Path, fixed: Option<Timestamp>) -> Read {
	let entries = match std::fs::read_dir(dir) {
		Ok(entries) => entries,
		Err(e) => {
			return match e.kind() {
				std::io::ErrorKind::NotFound => Read::Missing,
				std::io::ErrorKind::PermissionDenied => Read::Denied,
				_ => Read::Failed,
			};
		},
	};
	let mut peek = Peek::default();
	let mut shown = Vec::new();
	let mut names = Vec::new();
	for entry in entries.flatten() {
		if peek.folders + peek.files + peek.hidden >= MOST {
			peek.more = true;
			break;
		}
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') {
			peek.hidden += 1;
			continue;
		}
		let kind = entry.file_type().ok();
		// A link counts as what it points at.
		let meta = if kind.is_some_and(|k| k.is_symlink()) {
			std::fs::metadata(entry.path()).ok()
		} else {
			entry.metadata().ok()
		};
		let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
		if is_dir {
			peek.folders += 1;
		} else {
			peek.files += 1;
			names.push(name.clone());
		}
		let modified = meta
			.and_then(|m| m.modified().ok())
			.and_then(|t| Timestamp::try_from(t).ok());
		shown.push(Entry { name, dir: is_dir, modified });
	}
	peek.kinds = KINDS
		.iter()
		.filter(|(file, _)| names.iter().any(|n| n == file))
		.map(|&(_, kind)| kind)
		.fold(Vec::new(), |mut kinds, kind| {
			if !kinds.contains(&kind) && kinds.len() < 4 {
				kinds.push(kind);
			}
			kinds
		});
	// Bun's lockfile beside package.json: a Bun project, not a Node one.
	if peek.kinds.contains(&"Bun") {
		peek.kinds.retain(|k| *k != "Node");
	}
	if let Some(now) = fixed {
		shown.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
		shown.truncate(RECENT);
		for (entry, mins) in shown.iter_mut().zip(FIXED_AGO) {
			entry.modified = now.checked_sub(SignedDuration::from_mins(mins)).ok();
		}
	} else {
		shown.sort_by(|a, b| {
			b.modified
				.cmp(&a.modified)
				.then_with(|| a.name.cmp(&b.name))
		});
		shown.truncate(RECENT);
	}
	peek.recent = shown;
	Read::Peek(peek)
}

/// The git checkout folder `dir` is in: the nearest folder holding a
/// `.git` (a linked worktree's `.git` file names its primary checkout).
fn repo(dir: &Path) -> Option<Repo> {
	let name_of = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
	dir.ancestors().find_map(|root| {
		let git = root.join(".git");
		let meta = std::fs::symlink_metadata(&git).ok()?;
		let own = name_of(root).unwrap_or_else(|| root.display().to_string());
		if meta.is_dir() {
			return Some(Repo { root: root.to_path_buf(), name: own, worktree: None });
		}
		// `gitdir: /…/stencil/.git/worktrees/fix` (a submodule's points
		// into `modules/`: it is a checkout of its own).
		let text = std::fs::read_to_string(&git).ok()?;
		let gitdir = text.trim().strip_prefix("gitdir:")?.trim();
		let primary = gitdir
			.split_once("/worktrees/")
			.map(|(primary, _)| Path::new(primary.strip_suffix("/.git").unwrap_or(primary)));
		Some(match primary.and_then(name_of) {
			Some(project) => Repo {
				root:     root.to_path_buf(),
				name:     project.strip_suffix(".git").unwrap_or(&project).to_owned(),
				worktree: Some(own),
			},
			None => Repo { root: root.to_path_buf(), name: own, worktree: None },
		})
	})
}

/// The contents section's model for a listing of `dir` read as `read`.
fn contents(read: &Read, dir: &Path, now: Timestamp) -> Contents {
	let peek = match read {
		Read::Peek(peek) => peek,
		Read::Missing => {
			return Contents::Note(tr!("widgets.cards_cwd.this_folder_no_longer_exists"));
		},
		Read::Denied => {
			return Contents::Note(tr!("widgets.cards_cwd.tern_may_not_list_this_folder"));
		},
		Read::Failed => return Contents::Note(tr!("widgets.cards_cwd.this_folder_couldn_t_be_read")),
	};
	let count = if peek.more {
		tr!("widgets.cards_cwd.items", MOST = stencil_i18n::Arg::display(&MOST))
	} else {
		[(peek.folders, true), (peek.files, false)]
			.into_iter()
			.filter(|&(n, ..)| n > 0)
			.map(|(count, folder)| {
				if folder {
					tr!("widgets.cards_cwd.count_plural_one_folder_other_folders", count = count,)
				} else {
					tr!("widgets.cards_cwd.count_plural_one_file_other_files", count = count,)
				}
			})
			.collect::<Vec<_>>()
			.join(" · ")
	};
	let title = match peek.hidden {
		0 => count.clone(),
		1 => tr!("widgets.cards_cwd.and_1_hidden_item", count = stencil_i18n::Arg::display(&count)),
		n => tr!(
			"widgets.cards_cwd.and_hidden_items",
			count = stencil_i18n::Arg::display(&count),
			n = stencil_i18n::Arg::display(&n),
		),
	};
	let note = match (peek.recent.is_empty(), peek.hidden) {
		(false, _) => None,
		(true, 0) => Some(tr!("widgets.cards_cwd.empty_folder").into_owned()),
		(true, 1) => Some(tr!("widgets.cards_cwd.only_1_hidden_item").into_owned()),
		(true, n) => {
			Some(tr!("widgets.cards_cwd.only_hidden_items", n = stencil_i18n::Arg::display(&n)))
		},
	};
	let recent = peek
		.recent
		.iter()
		.map(|e| Row {
			name: e.name.clone(),
			dir:  e.dir,
			age:  e.modified.map_or_default(|t| age(now, t)),
			path: dir.join(&e.name),
		})
		.collect();
	Contents::Listed { count, title, recent, note }
}

/// How long ago `then` was at `now`, in a few characters: `now`,
/// `4m`, `3h`, `2d`, `5w`, `3mo`, `2y`.
fn age(now: Timestamp, then: Timestamp) -> String {
	let secs = now.as_second().saturating_sub(then.as_second()).max(0);
	let mins = secs / 60;
	let (hours, days) = (mins / 60, mins / 1440);
	if mins < 1 {
		String::from("now")
	} else if hours < 1 {
		tr!("widgets.cards_cwd.m", mins = stencil_i18n::Arg::display(&mins))
	} else if days < 1 {
		tr!("widgets.cards_cwd.h", hours = stencil_i18n::Arg::display(&hours))
	} else if days < 14 {
		tr!("widgets.cards_cwd.d", days = stencil_i18n::Arg::display(&days))
	} else if days < 60 {
		tr!("widgets.cards_cwd.w", value = stencil_i18n::Arg::display(&(days / 7)))
	} else if days < 365 {
		tr!("widgets.cards_cwd.mo", value = stencil_i18n::Arg::display(&(days / 30)))
	} else {
		tr!("widgets.cards_cwd.y", value = stencil_i18n::Arg::display(&(days / 365)))
	}
}

/// The breadcrumb of folder `dir`, which the window spells `shown` (`~`-
/// abbreviated): its folders root first, each with its whole path.
fn crumbs(dir: &Path, shown: &str) -> Vec<Crumb> {
	let mut names: Vec<&str> = shown.split('/').collect();
	if shown.starts_with('/') {
		names[0] = "/";
	}
	names.retain(|n| !n.is_empty());
	let ancestors: Vec<&Path> = dir.ancestors().collect();
	let n = names.len();
	names
		.into_iter()
		.enumerate()
		.map(|(i, name)| Crumb {
			name: name.to_owned(),
			path: ancestors.get(n - 1 - i).map(|p| (*p).to_path_buf()),
		})
		.collect()
}

/// Mounts the card's elements into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Nodes {
	ui.add_class(body, "wgc-cwd");
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico wgc-cwd-tile" aria-hidden="true"/>
			<div class="wgc-name">
				<span ref=name class="wgc-title"/>
				<span ref=kinds class="wgc-sub"/>
			</div>
			<span ref=host class="wgc-cwd-host"/>
			<div class="wgc-tools">
				<button class="wgc-act wgc-cwd-copy" title={tr!("widgets.cards_cwd.copy_path")} aria-label={tr!("widgets.cards_cwd.copy_path")}
					on:click={|app: &mut Tern, ev| copy_path(app, ev)}><i:copy class="wgc-ic-copy"/><i:check class="wgc-ic-done"/></button>
			</div>
		</div>
	);
	let path =
		ui!(ui, body => <nav class="wgc-cwd-path" aria-label={tr!("widgets.cards_cwd.path")}/>).root;
	let repo = ui!(ui, body =>
		<div class="wgc-sec wgc-cwd-repo">
			<div class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_cwd.repository")}</span><span ref=repo_v class="wgc-v"/></div>
			<div ref=tree_row class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_cwd.worktree")}</span><span ref=tree_v class="wgc-v"/></div>
			<div class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_cwd.path_in_repository")}</span><span ref=at_v class="wgc-v"/></div>
			<div ref=git_row class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_cwd.branch")}</span><span ref=git class="tn-git"/></div>
		</div>
	);
	let git = GitPart::mount(ui, repo.git);
	let list = ui!(ui, body =>
		<div class="wgc-sec wgc-cwd-list">
			<div class="wgc-sh"><span>{tr!("widgets.cards_cwd.contents")}</span><span ref=count class="wgc-cwd-count"/></div>
			<div ref=rows class="wgc-cwd-rows"/>
			<div ref=note class="wgc-cwd-note"/>
		</div>
	);
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span class="wgc-hint"/>
			<button class="wgc-btn" title={tr!("widgets.cards_cwd.show_this_folder_in_the_files_pane")}
				on:click={|app: &mut Tern, _| show_in_files(app)}><i:files/><span>{tr!("widgets.cards_cwd.show_in_files")}</span></button>
			<button ref=finder class="wgc-btn"
				on:click={|app: &mut Tern, _| open_outside(app)}><i:folder-go/><span>{stencil_platform::in_file_manager_label(&tr!("widgets.cards_cwd.open"))}</span></button>
		</div>
	);
	Nodes {
		ico: head.ico,
		name: head.name,
		kinds: head.kinds,
		host: head.host,
		path,
		repo: repo.root,
		repo_v: repo.repo_v,
		tree_row: repo.tree_row,
		tree_v: repo.tree_v,
		at_v: repo.at_v,
		git_row: repo.git_row,
		git,
		list: list.root,
		count: list.count,
		rows: list.rows,
		note: list.note,
		finder: foot.finder,
	}
}

/// Fills breadcrumb `host` with `crumbs` (on host `on`): dim parents, a
/// strong leaf, each one with a path showing it in Files on a click.
fn crumbs_into(ui: &mut Ui<Tern>, host: NodeId, crumbs: &[Crumb], on: HostId) {
	ui.clear_children(host);
	let last = crumbs.len().saturating_sub(1);
	for (i, crumb) in crumbs.iter().enumerate() {
		if i > 0 && crumbs[i - 1].name != "/" {
			ui!(ui, host => <span class="wgc-cwd-sep" aria-hidden="true">"/"</span>);
		}
		let seg = match crumb.path.clone() {
			Some(path) => {
				let title = tr!(
					"widgets.cards_cwd.show_in_files_2",
					value = stencil_i18n::Arg::display(&crumb.name),
				);
				ui!(ui, host =>
					<button class="wgc-cwd-seg" title={title}
						on:click={move |app: &mut Tern, _| show_dir(app, on, &path)}>{crumb.name.clone()}</button>
				)
				.root
			},
			None => ui!(ui, host => <span class="wgc-cwd-seg">{crumb.name.clone()}</span>).root,
		};
		ui.toggle_class(seg, "leaf", i == last);
	}
}

/// Fills the contents section with `contents` (on host `on`).
fn contents_into(ui: &mut Ui<Tern>, nodes: &Nodes, contents: &Contents, on: HostId) {
	ui.clear_children(nodes.rows);
	let (count, title, note) = match contents {
		Contents::Listed { count, title, recent, note } => {
			for row in recent {
				row_into(ui, nodes.rows, row, on);
			}
			(count.as_str(), title.as_str(), note.as_deref())
		},
		Contents::Note(note) => ("", "", Some(note.as_ref())),
	};
	ui.set_text(nodes.count, count);
	ui.set_attr(nodes.count, "title", title.to_owned());
	ui.set_text(nodes.note, note.unwrap_or_default());
	ui.set_attr(nodes.note, "hidden", note.is_none());
	ui.set_attr(nodes.rows, "hidden", note.is_some());
}

/// Adds a recently changed entry's row to `host`: a click opens a folder
/// in Files, a file in an editor block.
fn row_into(ui: &mut Ui<Tern>, host: NodeId, row: &Row, on: HostId) {
	let path = row.path.clone();
	let dir = row.dir;
	let open = move |app: &mut Tern, _: &mut Event| {
		if dir {
			show_dir(app, on, &path);
		} else {
			super::close(app);
			crate::view::file::open(
				app,
				Open::new(FileRef { host: on, path: path.clone() }, Where::Default),
			);
		}
	};
	let title = if dir {
		tr!("widgets.cards_cwd.show_in_files_2", value = stencil_i18n::Arg::display(&row.name))
	} else {
		tr!("widgets.cards_cwd.open_2", value = stencil_i18n::Arg::display(&row.name))
	};
	let r = ui!(ui, host =>
		<button class="wgc-cwd-ent" title={title} on:click={open}>
			<span ref=ico class="wgc-cwd-ei" aria-hidden="true"/>
			<span class="wgc-cwd-en">{row.name.clone()}</span>
			<span class="wgc-cwd-age">{row.age.clone()}</span>
		</button>
	);
	let icon = if dir { Icon::Folder } else { Icon::File };
	glyph_into(ui, r.ico, &Glyph::Icon(icon));
	ui.toggle_class(r.root, "dir", dir);
}

/// The focused pane's folder and its host, when it has one.
fn focused_dir(app: &Tern) -> Option<(HostId, PathBuf)> {
	app.session
		.focused()
		.filter(|p| !p.is_carly())
		.map(|p| (hosts::host_of(p.id), p.dir.path.clone()))
}

/// Copy path: the focused pane's folder on the clipboard, the button
/// showing a check for a moment.
fn copy_path(app: &mut Tern, ev: &Event) {
	let Some((_, dir)) = focused_dir(app) else {
		return;
	};
	app.ui.copy(dir.to_string_lossy().into_owned());
	let button = ev.current;
	app.ui.add_class(button, "done");
	app.ui.after(1200.0, move |app: &mut Tern| {
		if app.ui.contains(button) {
			app.ui.remove_class(button, "done");
		}
	});
}

/// Show in Files: the Files pane shows the focused pane's folder.
fn show_in_files(app: &mut Tern) {
	if let Some((on, dir)) = focused_dir(app) {
		show_dir(app, on, &dir);
	}
}

/// Shows folder `dir` on host `on` in the Files pane, the card going.
fn show_dir(app: &mut Tern, on: HostId, dir: &Path) {
	super::close(app);
	crate::view::files::open_dir(app, &FileRef { host: on, path: dir.to_path_buf() });
}

/// Open in Finder: the system's file manager opens the focused pane's
/// folder (this machine's only).
fn open_outside(app: &mut Tern) {
	match focused_dir(app) {
		Some((on, dir)) if hosts::on_this_machine(on) => {
			super::close(app);
			app.system.open_path(dir);
		},
		_ => app.system.beep(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crumbs_carry_each_folders_whole_path() {
		let home = crumbs(Path::new("/Users/me/work/stencil"), "~/work/stencil");
		let names: Vec<&str> = home.iter().map(|c| c.name.as_str()).collect();
		assert_eq!(names, ["~", "work", "stencil"]);
		assert_eq!(home[0].path.as_deref(), Some(Path::new("/Users/me")));
		assert_eq!(home[2].path.as_deref(), Some(Path::new("/Users/me/work/stencil")));
		let root = crumbs(Path::new("/etc/ssh"), "/etc/ssh");
		let names: Vec<&str> = root.iter().map(|c| c.name.as_str()).collect();
		assert_eq!(names, ["/", "etc", "ssh"]);
		assert_eq!(root[0].path.as_deref(), Some(Path::new("/")));
	}

	#[test]
	fn ages_read_in_a_few_characters() {
		let now = Timestamp::from_second(10_000_000).unwrap();
		let ago = |s: i64| age(now, Timestamp::from_second(10_000_000 - s).unwrap());
		assert_eq!(
			[ago(20), ago(4 * 60), ago(3 * 3600), ago(2 * 86_400), ago(20 * 86_400), ago(90 * 86_400)],
			["now", "4m", "3h", "2d", "2w", "3mo"]
		);
	}
}
