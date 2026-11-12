//! Reviews: a git block reading one side of the working tree's changes,
//! the unstaged or the staged, file after file
//! ([`GitBlock::review`](crate::session::git::GitBlock::review)).
//!
//! A click on the Branch widget (palette › Review changes, [`toggle`])
//! opens one on the focused pane's checkout as the tab's glimpse
//! (`view::glimpse`): over the blocks, which dim under it, closing on Esc or
//! a press outside it. The diff surface ([`super::diff`]) fills its left;
//! its right is a sheet with the side switch (Unstaged | Staged, with their
//! file counts) at its top, that side's files (the inspector's lists,
//! [`super::changes::files`]) and the keys. No graph, toolbar, commit
//! composer or bulk staging: a review reads, staging as it goes.
//!
//! A file shows while the side has one ([`sync`]): the first when the
//! review opens or the side switches, and when the open one leaves the
//! side (staged by S, discarded, committed elsewhere) the one that took its
//! place. Each lands the diff's line cursor on its first change.
//!
//! Keys (`keys::git`) with focus on the diff: ↓ ↑ (J K) move the line
//! cursor ([`step_line`]), on into the next or previous file past either
//! end; ⌥↓ ⌥↑ and ⌃↓ ⌃↑ the next or previous change ([`step_change`]), on
//! into the adjacent file likewise; ] [ the next or previous file
//! ([`step_file`]); S stages (U unstages) the picked lines, else the file.
//! Only the side's files are stepped through. A press on the list opens its
//! file and gives the diff the keys again.
//!
//! The open file is the repository's, which every view of it shares: a
//! review moves it only while it has focus, so one kept beside another git
//! block on the same repository leaves that block's file be until it is
//! used again, and a review that ends puts back the file the repository
//! had open before it ([`end`]), unless that moved on since.
//!
//! DOM, in the block's `.gb-inspector` (the block is `.gb.review`,
//! git.css; the sheet's rules in git-inspector.css):
//!
//! ```text
//! div.ki.gr
//!   div.ki-head    the side switch (.ki-seg.gr-side) · path / tree
//!   div.ki-scroll  counts · the side's list
//!   div.gr-keys    the keys
//! ```
//!
//! and `div.gr-empty` over the center, its card while the side is empty.

use stencil_git::{
	model::{DiffRequest, Scope},
	repo::{OpenMode, RepoSession, adjacent},
	repos::Place,
};
use stencil_kit::{Empty, Kbd, Segmented};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, ScrollBehavior, ui};

use super::{
	GitView,
	changes::{
		files::{self, Entry, ListKind, Sheet},
		wip,
	},
	diff::{self, Land, Step},
};
use crate::{
	session::Pane,
	view::{
		Tern, git, guard,
		keymap::{self, Action, GitKey},
	},
};

/// The side of the working tree a review reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Side {
	/// The changes not staged yet.
	#[default]
	Unstaged,
	/// The staged changes.
	Staged,
}

impl Side {
	/// Its diff scope.
	const fn scope(self) -> Scope {
		match self {
			Self::Unstaged => Scope::Unstaged,
			Self::Staged => Scope::Staged,
		}
	}

	/// The list its files show in.
	const fn list(self) -> ListKind {
		match self {
			Self::Unstaged => ListKind::Unstaged,
			Self::Staged => ListKind::Staged,
		}
	}

	/// The switch's value for it.
	const fn value(self) -> &'static str {
		match self {
			Self::Unstaged => "unstaged",
			Self::Staged => "staged",
		}
	}
}

/// A review's view state (its block's [`GitView::review`](super::GitView)).
#[derive(Default)]
pub struct Review {
	/// The side read; `None` until the repository was read (then the
	/// unstaged side, or the staged one when only it has changes).
	side:   Option<Side>,
	/// The open file's place in its side's list: the file that takes that
	/// place shows when it leaves.
	at:     usize,
	/// The file (path and side) last seen open: another one lands the
	/// cursor afresh.
	seen:   Option<(String, Scope)>,
	/// What the repository had open when the review first read it.
	before: Option<Before>,
	/// Mounted parts.
	n:      Nodes,
	/// What the sheet last showed.
	shown:  Option<Frame>,
}

/// What a review's repository had open before the review: what its end
/// puts back.
#[derive(Clone, Debug)]
enum Before {
	/// No file.
	Closed,
	/// This file and its trees, in this mode.
	Open(DiffRequest, OpenMode),
}

/// A review that ended ([`ending`]), for [`end`].
pub struct Ending {
	/// Its repository.
	root:   Place,
	/// The file (path and side) it left open.
	left:   Option<(String, Scope)>,
	/// What the repository had open before it.
	before: Before,
}

/// A review's mounted parts.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `.gr`, the sheet.
	sheet: NodeId,
	/// `.gr-empty`, over the center: the empty side's card.
	empty: NodeId,
	/// `.gr-keys`.
	keys:  NodeId,
}

/// What the sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Frame {
	/// The side.
	side:   Side,
	/// Fingerprint of the working tree's status.
	status: u64,
	/// Files on each side: unstaged, staged.
	counts: (usize, usize),
	/// Files as a folder tree.
	tree:   bool,
}

impl Frame {
	/// Files on its side.
	const fn count(&self) -> usize {
		match self.side {
			Side::Unstaged => self.counts.0,
			Side::Staged => self.counts.1,
		}
	}
}

/// Whether git block `id` is a review.
pub fn is(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::git)
		.is_some_and(|g| g.review)
}

/// Opens a review of the focused pane's checkout over the tab, or closes
/// the review showing: the Branch widget's click, palette › Review changes.
///
/// Outside a checkout a toast says why, as New git block's does.
pub fn toggle(app: &mut Tern) {
	if let Some(g) = app.session.glimpse().filter(|g| is(app, g.pane)) {
		guard::close(app, guard::Target::Pane(g.pane));
		app.render();
		return;
	}
	match git::checkout(app) {
		Some(Ok(root)) => {
			app.session.review_git(root);
		},
		Some(Err(error)) => git::refuse(app, error),
		None => return,
	}
	app.render();
}

/// Mounts review `id`'s sheet into its inspector region and the empty
/// side's card over its center; the inspector's panel takes the sheet's
/// head and scroller, so its file lists work as the inspector's do.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(regions) = git::view(app, id).map(|v| v.regions) else {
		return;
	};
	let ui = &mut app.ui;
	let r = ui!(ui, regions.inspector =>
		<div class="ki gr" role="region" aria-label="Files to review">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll"/>
			<div ref=keys class="gr-keys"/>
		</div>
	);
	let empty = ui!(ui, regions.center => <div class="gr-empty"/>).root;
	if let Some(view) = git::view_mut(app, id) {
		view.inspector.panel.head = r.head;
		view.inspector.panel.lists.scroll = r.scroll;
		view.review.n = Nodes { sheet: r.root, empty, keys: r.keys };
	}
}

/// Syncs review `id` with its repository once it was read: picks the side,
/// keeps a file of it open while the review has focus ([`follow`]), and
/// rebuilds the sheet when the side's files changed.
pub fn sync(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("git_review_sync", id).entered();
	let Some(root) = git::root(app, id) else {
		return;
	};
	let Some(repo) = app.session.repos.get(&root).filter(|r| r.ready) else {
		return;
	};
	let unread = git::view(app, id).is_some_and(|v| v.review.before.is_none());
	let before = unread.then(|| {
		repo.open.as_ref().map_or(Before::Closed, |o| {
			let mut request = o.request.clone();
			if o.mode != OpenMode::History {
				request.scope = o.home.clone();
			}
			Before::Open(request, o.mode)
		})
	});
	let working = &repo.snap.working;
	let counts = (working.unstaged().count(), working.staged().count());
	let status = wip::fingerprint(working);
	let tree = app.session.settings.git.path_tree;
	let focused = app.session.focus_id() == Some(id);
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	if before.is_some() {
		view.review.before = before;
	}
	let side = *view
		.review
		.side
		.get_or_insert(if counts.0 == 0 && counts.1 > 0 {
			Side::Staged
		} else {
			Side::Unstaged
		});
	view.inspector.panel.root = Some(root);
	if focused {
		follow(app, id, side);
	}
	let next = Frame { side, status, counts, tree };
	let shown = git::view(app, id).and_then(|v| v.review.shown);
	if shown != Some(next) {
		rebuild(app, id, &next, shown.is_none_or(|s| s.side != side));
		if let Some(view) = git::view_mut(app, id) {
			view.review.shown = Some(next);
		}
	}
	files::refill(app, Sheet::Block(id));
}

/// Keeps a file of `side` open in review `id`: the open one while it is
/// on the side (or shows its history), else the one at its place (the
/// first when the review opens or the side switches), none on an empty
/// side. A file the review sees open for the first time lands the cursor
/// on its first change, unless the step that opened it asked for another
/// landing.
fn follow(app: &mut Tern, id: u64, side: Side) {
	let Some(repo) = git::repo(app, id) else {
		return;
	};
	let files = repo.working_files(&side.scope());
	let shown = repo.open.as_ref().and_then(|o| {
		let scope = if o.mode == OpenMode::History {
			&o.home
		} else {
			&o.request.scope
		};
		files
			.iter()
			.position(|f| f.path == o.request.path)
			.filter(|_| *scope == side.scope())
	});
	let open = repo.open.is_some();
	let at = git::view(app, id).map_or(0, |v| v.review.at);
	match shown {
		Some(at) => set_at(app, id, at),
		None if files.is_empty() => {
			if open {
				git::with_repo(app, id, |repo, _| repo.close_file());
			}
		},
		None => {
			let at = at.min(files.len() - 1);
			let request = files[at].clone();
			git::with_repo(app, id, |repo, _| repo.open_file(request, OpenMode::Diff));
			set_at(app, id, at);
		},
	}
	let owner = git::repo(app, id)
		.and_then(|r| r.open.as_ref())
		.map(|o| (o.request.path.clone(), o.request.scope.clone()));
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	if view.review.seen == owner {
		return;
	}
	view.review.seen.clone_from(&owner);
	if owner.is_some() && !diff::landing(app, id) {
		diff::land(app, id, Land::Change(0));
	}
}

/// What ending review `view` puts back ([`end`]); `None` for a block that
/// is no review, or one that never read its repository.
pub fn ending(view: &GitView) -> Option<Ending> {
	let before = view.review.before.clone()?;
	Some(Ending { root: view.root.clone(), left: view.review.seen.clone(), before })
}

/// Puts back the file `e`'s repository had open before the review, when the
/// one the review left open still is (nothing else moved it since).
pub fn end(app: &mut Tern, e: Ending) {
	app.session.repos.with(&e.root, |repo, _| {
		let open = repo
			.open
			.as_ref()
			.map(|o| (o.request.path.clone(), o.request.scope.clone()));
		if open != e.left {
			return;
		}
		match e.before {
			Before::Closed if repo.open.is_some() => repo.close_file(),
			Before::Closed => {},
			Before::Open(request, mode) => repo.open_file(request, mode),
		}
	});
}

/// Remembers the open file's place `at` in review `id`'s side.
fn set_at(app: &mut Tern, id: u64, at: usize) {
	if let Some(view) = git::view_mut(app, id) {
		view.review.at = at;
	}
}

/// The side review `id` reads.
fn side(app: &Tern, id: u64) -> Side {
	git::view(app, id)
		.and_then(|v| v.review.side)
		.unwrap_or_default()
}

/// Shows `side` in review `id` (the switch): its first file, the diff
/// taking the keys.
fn set_side(app: &mut Tern, id: u64, side: Side) {
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	if view.review.side == Some(side) {
		return;
	}
	view.review.side = Some(side);
	view.review.at = 0;
	follow(app, id, side);
	diff::focus(app, id);
	app.render();
}

/// Gives review `id` the keys: its diff while a file shows, else its
/// sheet's first control (the side switch).
pub fn focus(app: &mut Tern, id: u64) {
	if git::repo(app, id).is_some_and(|r| r.open.is_some()) {
		diff::focus(app, id);
		return;
	}
	let Some(sheet) = git::view(app, id).map(|v| v.review.n.sheet) else {
		return;
	};
	if let Some(&first) = stencil_kit::focus::focusables(&mut app.ui, sheet).first() {
		stencil_kit::focus::focus(&mut app.ui, first);
	}
}

/// ↓ / ↑: moves review `id`'s line cursor a line; past either end of the
/// rows, on to the next file's first row or the previous one's last (in
/// hunk view: the adjacent change's).
pub fn step_line(app: &mut Tern, id: u64, delta: isize) {
	match diff::move_cursor(app, id, delta) {
		Step::Moved => app.render(),
		Step::Waiting => {},
		Step::Off => {
			let edge = if delta > 0 { Land::Top } else { Land::Bottom };
			if app.session.settings.git.diff_hunk_view {
				change(app, id, delta, Some(edge));
			} else {
				go_file(app, id, delta.signum(), edge);
				app.render();
			}
		},
	}
}

/// ⌃↓ / ⌃↑ (⌥↓ / ⌥↑, the header's arrows): review `id`'s next or previous
/// change after (before) the line cursor, on into the adjacent file's
/// first (last) at either end.
pub fn step_change(app: &mut Tern, id: u64, delta: isize) {
	change(app, id, delta, None);
}

/// `]` / `[`: review `id`'s next or previous file on its side, the cursor
/// on its first change.
pub fn step_file(app: &mut Tern, id: u64, delta: isize) {
	go_file(app, id, delta, Land::Change(0));
	app.render();
}

/// Steps review `id` to the change `delta` (its sign) from the line
/// cursor's (else the current hunk), landing the cursor at `edge` (`None`:
/// the change's first line); past either end, the adjacent file's last or
/// first change. Nothing while the open diff loads.
fn change(app: &mut Tern, id: u64, delta: isize, edge: Option<Land>) {
	let Some(open) = git::repo(app, id).and_then(|r| r.open.as_ref()) else {
		return;
	};
	let doc = open.doc.as_ref().filter(|d| d.request == open.request);
	let (hunks, current) = (doc.map(|d| d.hunks.len()), open.hunk);
	if hunks.is_none() && !diff::decided(app, id) {
		return;
	}
	let from = match diff::cursor_hunk(app, id) {
		Some(Some(h)) => h.cast_signed(),
		Some(None) => -1,
		None => current.cast_signed(),
	};
	let to = from + delta.signum();
	if to < 0 {
		go_file(app, id, -1, edge.unwrap_or(Land::LastChange));
	} else if to.cast_unsigned() >= hunks.unwrap_or(0) {
		go_file(app, id, 1, edge.unwrap_or(Land::Change(0)));
	} else {
		let hunk = to.cast_unsigned();
		git::with_repo(app, id, |repo, _| {
			if let Some(open) = &mut repo.open {
				open.hunk = hunk;
			}
		});
		diff::land(app, id, edge.unwrap_or(Land::Change(hunk)));
	}
	app.render();
}

/// Opens the file `delta` away on review `id`'s side (from nowhere, the
/// first), its cursor landing at `land`; false past either end.
fn go_file(app: &mut Tern, id: u64, delta: isize, land: Land) -> bool {
	let side = side(app, id);
	let Some(repo) = git::repo(app, id) else {
		return false;
	};
	let files = repo.working_files(&side.scope());
	let at = repo.open.as_ref().and_then(|o| {
		files
			.iter()
			.position(|f| f.path == o.request.path && f.scope == o.request.scope)
	});
	let Some(next) = adjacent(at, files.len(), delta) else {
		return false;
	};
	let request = files[next].clone();
	let last = matches!(land, Land::Bottom | Land::LastChange);
	git::with_repo(app, id, |repo, _| {
		repo.open_file(request, OpenMode::Diff);
		if let Some(open) = &mut repo.open {
			open.land_last = last;
		}
	});
	set_at(app, id, next);
	diff::land(app, id, land);
	true
}

/// Rebuilds review `id`'s sheet for `f`: the switch, the side's counts and
/// files, the keys and the empty side's card; `moved` (another side)
/// scrolls the list to the top.
fn rebuild(app: &mut Tern, id: u64, f: &Frame, moved: bool) {
	let _span = tracing::trace_span!("git_review_rebuild", id).entered();
	let Some(view) = git::view(app, id) else {
		return;
	};
	let (n, head, scroll) =
		(view.review.n, view.inspector.panel.head, view.inspector.panel.lists.scroll);
	let kept = if moved {
		None
	} else {
		git::keep(&mut app.ui, n.sheet)
	};
	if let Some(view) = git::view_mut(app, id) {
		view.inspector.panel.clear();
	}
	let ui = &mut app.ui;
	ui.clear_children(head);
	ui.clear_children(scroll);
	if moved {
		ui.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	let seg = Segmented::default()
		.option(Side::Unstaged.value(), "Unstaged")
		.option(Side::Staged.value(), "Staged")
		.value(f.side.value())
		.on_change(move |app: &mut Tern, value| {
			let side = if value == Side::Staged.value() {
				Side::Staged
			} else {
				Side::Unstaged
			};
			set_side(app, id, side);
		})
		.mount(ui, head);
	ui.add_class(seg.root, "ki-seg");
	ui.add_class(seg.root, "gr-side");
	ui.set_attr(seg.root, "aria-label", "Side");
	let buttons = ui.children(seg.root).to_vec();
	for (&button, (label, count)) in buttons[1..]
		.iter()
		.zip([("Unstaged", f.counts.0), ("Staged", f.counts.1)])
	{
		ui!(ui, button => <span class="gr-n">{count.to_string()}</span>);
		ui.set_attr(
			button,
			"aria-label",
			format!("{label}, {}", git::fmt::count(count, "file", "files")),
		);
	}
	ui!(ui, head => <span class="grow"/>);
	files::mount_mode(app, head, true);
	let entries = git::repo(app, id).map_or_default(|r| entries(r, f.side));
	if !entries.is_empty() {
		let counts = ui!(&mut app.ui, scroll =>
			<section class="ki-sec gr-sum"><div ref=counts class="ki-counts"/></section>
		)
		.counts;
		files::mount_counts(app, counts, &entries);
		files::mount(app, Sheet::Block(id), scroll, f.side.list(), entries);
	}
	hints(app, n.keys, f.side);
	empty(app, n.empty, f);
	git::refocus(&mut app.ui, n.sheet, kept);
}

/// The files on `side` of `repo`'s working tree, as its list shows them.
fn entries(repo: &RepoSession, side: Side) -> Vec<Entry> {
	repo
		.snap
		.working
		.files
		.iter()
		.filter_map(|w| match side {
			Side::Unstaged => w.unstaged.map(|c| Entry::working(w, c, w.unstaged_stat)),
			Side::Staged => w.staged.map(|c| Entry::working(w, c, w.staged_stat)),
		})
		.collect()
}

/// Fills `keys` with the review's keys as the keymap binds them, each
/// beside its reverse: the line, change and file keys (two of each), and
/// the stage key of `side`.
fn hints(app: &mut Tern, keys: NodeId, side: Side) {
	let map = keymap::current();
	let chords = |key: GitKey, most: usize| -> Vec<String> {
		let action = Action::Git(key);
		map.keys(&action)
			.take(most)
			.map(|keys| keymap::label(&keymap::caps(keys)))
			.collect()
	};
	let stage = match side {
		Side::Unstaged => "Stage",
		Side::Staged => "Unstage",
	};
	let rows = [
		("Line", chords(GitKey::NextLine, 2), chords(GitKey::PrevLine, 2)),
		("Change", chords(GitKey::NextHunk, 2), chords(GitKey::PrevHunk, 2)),
		("File", chords(GitKey::NextFile, 2), chords(GitKey::PrevFile, 2)),
		(stage, chords(GitKey::Stage, 1), Vec::new()),
	];
	let ui = &mut app.ui;
	ui.clear_children(keys);
	for (what, ahead, back) in rows {
		if ahead.is_empty() {
			continue;
		}
		let caps = ui!(ui, keys => <span class="gr-caps"/>).root;
		ui!(ui, keys => <span class="gr-what">{what}</span>);
		for (i, ahead) in ahead.into_iter().enumerate() {
			if i > 0 {
				ui!(ui, caps => <span class="gr-or">"/"</span>);
			}
			ui!(ui, caps => <Kbd key={ahead}/>);
			if let Some(back) = back.get(i) {
				ui!(ui, caps => <Kbd key={back.clone()}/>);
			}
		}
	}
}

/// Fills `host` (`.gr-empty`) with the card of `f`'s side while it has no
/// file, and shows it.
fn empty(app: &mut Tern, host: NodeId, f: &Frame) {
	let ui = &mut app.ui;
	ui.clear_children(host);
	let none = f.count() == 0;
	ui.toggle_class(host, "on", none);
	if !none {
		return;
	}
	let (title, body) = match f.side {
		Side::Unstaged if f.counts.1 > 0 => (
			"No unstaged changes",
			format!("{} staged.", git::fmt::count(f.counts.1, "file is", "files are")),
		),
		Side::Unstaged => ("No unstaged changes", String::from("The working tree is clean.")),
		Side::Staged => ("Nothing staged", String::from("Files you stage show here.")),
	};
	Empty::default()
		.icon(Icon::Check)
		.title(title)
		.body(body)
		.skin(stencil_kit::EmptySkin {
			root: "ki-empty",
			icon: "ring",
			title: "t",
			body: "s",
			..Default::default()
		})
		.mount(ui, host);
}

#[cfg(test)]
mod tests {
	use std::{
		path::Path,
		process::Command,
		time::{Duration, Instant},
	};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// Runs `git args` in `dir`.
	fn git(dir: &Path, args: &[&str]) {
		let out = Command::new("git")
			.args(args)
			.current_dir(dir)
			.output()
			.expect("git runs");
		assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
	}

	/// A checkout in `dir` with `a.txt`, `b.txt` and `c.txt` committed and
	/// edited since, and a window reviewing it: the review's id.
	fn reviewing(dir: &Path) -> (Tern, u64) {
		git(dir, &["init", "-q", "-b", "main"]);
		git(dir, &["config", "user.name", "Test"]);
		git(dir, &["config", "user.email", "test@example.com"]);
		git(dir, &["config", "commit.gpgsign", "false"]);
		for name in ["a.txt", "b.txt", "c.txt"] {
			std::fs::write(dir.join(name), "one\n").expect("write");
		}
		git(dir, &["add", "-A"]);
		git(dir, &["commit", "-q", "-m", "first"]);
		for name in ["a.txt", "b.txt", "c.txt"] {
			std::fs::write(dir.join(name), "two\n").expect("write");
		}
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, dir.to_path_buf(), true));
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1440.0, 900.0, 1.0);
		toggle(&mut app);
		let id = app.session.glimpse().expect("the review glimpses").pane;
		assert!(is(&app, id));
		(app, id)
	}

	/// Polls background results until `done` holds.
	fn settle(app: &mut Tern, done: impl Fn(&Tern) -> bool) {
		let start = Instant::now();
		while !done(app) {
			assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for the worker");
			std::thread::sleep(Duration::from_millis(10));
			app.poll();
			app.render();
		}
	}

	/// The file and side review `id` shows.
	fn shown(app: &Tern, id: u64) -> Option<(String, Scope)> {
		let open = git::repo(app, id)?.open.as_ref()?;
		Some((open.request.path.clone(), open.request.scope.clone()))
	}

	#[test]
	fn a_file_that_leaves_the_side_hands_its_place_to_the_next() {
		let dir = tempfile::tempdir().expect("a directory");
		let (mut app, id) = reviewing(dir.path());
		let unstaged = |path: &str| Some((path.to_owned(), Scope::Unstaged));
		settle(&mut app, |app| shown(app, id) == unstaged("a.txt"));
		step_file(&mut app, id, 1);
		assert_eq!(shown(&app, id), unstaged("b.txt"));

		// Staged elsewhere, b leaves the unstaged side: c takes its place.
		git(dir.path(), &["add", "b.txt"]);
		let root = git::root(&app, id).expect("a repository");
		app.session.repos.refresh(&root);
		settle(&mut app, |app| shown(app, id) == unstaged("c.txt"));

		// Only the side is stepped through: past c is no file, though b is
		// staged.
		step_file(&mut app, id, 1);
		assert_eq!(shown(&app, id), unstaged("c.txt"));
		step_file(&mut app, id, -1);
		assert_eq!(shown(&app, id), unstaged("a.txt"));
	}
}
