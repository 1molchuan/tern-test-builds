//! Virtualized file lists: a commit's, a range's, and the working tree's
//! unstaged and staged changes, flat (dim directory + name) or as a folder
//! tree (single-child folder chains compacted, folders collapsible).
//!
//! A list is a host of the full height inside the inspector's scroller;
//! only the rows in (and near) the scroller's viewport are mounted, in
//! chunks, re-filled when the viewport, the items or the marks (the open
//! file, checked paths) change.

use std::{collections::BTreeMap, rc::Rc};

use rustc_hash::FxHashSet;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, ui};

use super::super::{Kraken, dialog::Form, fmt, menus, menus::FileScope};
use crate::{
	git::{
		model::{Change, DiffRequest, FileChange, Oid, Scope, WorkingFile},
		ops::Op,
	},
	session::repo::OpenMode,
};

/// Row height (px); matches `.ki-row` in inspector.css.
pub const ROW: f32 = 28.0;
/// Rows mounted beyond each edge of the viewport.
const OVERSCAN: usize = 8;
/// The mounted window moves in steps of this many rows.
const CHUNK: usize = 16;
/// Indent per tree level (px).
const INDENT: f32 = 14.0;

/// What a list shows (decides clicks, menus, row actions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListKind {
	/// A commit's files.
	Commit(Oid),
	/// A range's combined files.
	Range {
		/// Oldest commit.
		oldest: Oid,
		/// Newest commit.
		newest: Oid,
	},
	/// Unstaged working-tree changes.
	Unstaged,
	/// Staged changes.
	Staged,
}

impl ListKind {
	/// The diff scope a row opens.
	fn scope(&self) -> Scope {
		match self {
			Self::Commit(id) => Scope::Commit(id.clone()),
			Self::Range { oldest, newest } => {
				Scope::Range { oldest: oldest.clone(), newest: newest.clone() }
			},
			Self::Unstaged => Scope::Unstaged,
			Self::Staged => Scope::Staged,
		}
	}

	/// The context menu's scope.
	const fn menu(&self) -> FileScope {
		match self {
			Self::Commit(_) | Self::Range { .. } => FileScope::Committed,
			Self::Unstaged => FileScope::Unstaged,
			Self::Staged => FileScope::Staged,
		}
	}

	/// Folder-key prefix (collapsed folders are remembered per list kind).
	const fn prefix(&self) -> &'static str {
		match self {
			Self::Commit(_) | Self::Range { .. } => "c:",
			Self::Unstaged => "u:",
			Self::Staged => "s:",
		}
	}

	/// Working-tree list.
	const fn wip(&self) -> bool {
		matches!(self, Self::Unstaged | Self::Staged)
	}
}

/// One file of a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	/// Path.
	pub path:     String,
	/// Rename / copy source.
	pub old_path: Option<String>,
	/// How it changed (`None`: unchanged, shown by "All files").
	pub change:   Option<Change>,
	/// Added lines.
	pub adds:     u32,
	/// Deleted lines.
	pub dels:     u32,
	/// Binary file.
	pub binary:   bool,
	/// Line stats are known (commits and ranges).
	pub stats:    bool,
}

impl Entry {
	/// A committed change.
	pub fn committed(f: &FileChange) -> Self {
		Self {
			path:     f.path.clone(),
			old_path: f.old_path.clone(),
			change:   Some(f.change),
			adds:     f.adds,
			dels:     f.dels,
			binary:   f.binary,
			stats:    true,
		}
	}

	/// A file of the commit's tree that did not change.
	pub fn unchanged(path: &str) -> Self {
		Self {
			path:     path.to_owned(),
			old_path: None,
			change:   None,
			adds:     0,
			dels:     0,
			binary:   false,
			stats:    false,
		}
	}

	/// One side of a working-tree file with that side's line counts, when
	/// git reported them (not for untracked or binary files).
	pub fn working(f: &WorkingFile, change: Change, stat: Option<(u32, u32)>) -> Self {
		Self {
			path:     f.path.clone(),
			old_path: f
				.old_path
				.clone()
				.filter(|_| matches!(change, Change::Renamed | Change::Copied)),
			change:   Some(change),
			adds:     stat.map_or(0, |(a, _)| a),
			dels:     stat.map_or(0, |(_, d)| d),
			binary:   false,
			stats:    stat.is_some(),
		}
	}
}

/// One list row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
	/// A folder (tree mode).
	Folder {
		/// Collapse key (list prefix + folder path).
		key:    String,
		/// Folder path (no trailing `/`).
		path:   String,
		/// Label: the folder name, or a compacted chain `a/b/c`.
		label:  String,
		/// Nesting depth.
		depth:  u16,
		/// Collapsed.
		closed: bool,
		/// Files under it.
		count:  usize,
	},
	/// A file: its entry index and depth.
	File {
		/// Index into the list's entries.
		entry: usize,
		/// Nesting depth (0 in path mode).
		depth: u16,
	},
}

/// A directory while building the tree.
#[derive(Default)]
struct Dir<'a> {
	/// Subfolders by name.
	dirs:  BTreeMap<&'a str, Self>,
	/// File entries directly inside, with their names.
	files: Vec<(&'a str, usize)>,
	/// Files under it (recursively).
	count: usize,
}

/// The rows of `entries`: in path order when flat, else a folder tree
/// (folders first, each level sorted by name, single-child folder chains
/// compacted) with the folders in `closed` (keys `prefix + path`) hiding
/// their contents.
pub fn flatten(
	entries: &[Entry],
	tree: bool,
	prefix: &str,
	closed: &FxHashSet<String>,
) -> Vec<Item> {
	if !tree {
		let mut order: Vec<usize> = (0..entries.len()).collect();
		order.sort_by(|&a, &b| entries[a].path.cmp(&entries[b].path));
		return order
			.into_iter()
			.map(|entry| Item::File { entry, depth: 0 })
			.collect();
	}
	let mut root = Dir::default();
	for (i, e) in entries.iter().enumerate() {
		let mut dir = &mut root;
		dir.count += 1;
		let mut parts = e.path.split('/').peekable();
		while let Some(part) = parts.next() {
			if parts.peek().is_none() {
				dir.files.push((part, i));
			} else {
				dir = dir.dirs.entry(part).or_default();
				dir.count += 1;
			}
		}
	}
	let mut out = Vec::with_capacity(entries.len());
	emit(&root, "", 0, prefix, closed, &mut out);
	out
}

/// Appends `dir`'s rows (see [`flatten`]); `path` is its folder path with
/// a trailing `/` (empty at the root).
fn emit(
	dir: &Dir<'_>,
	path: &str,
	depth: u16,
	prefix: &str,
	closed: &FxHashSet<String>,
	out: &mut Vec<Item>,
) {
	for (name, sub) in &dir.dirs {
		let mut label = (*name).to_owned();
		let mut sub = sub;
		while sub.files.is_empty() && sub.dirs.len() == 1 {
			let (next, deeper) = sub.dirs.iter().next().expect("one subfolder");
			label.push('/');
			label.push_str(next);
			sub = deeper;
		}
		let full = format!("{path}{label}");
		let key = format!("{prefix}{full}");
		let is_closed = closed.contains(&key);
		out.push(Item::Folder {
			key,
			path: full.clone(),
			label,
			depth,
			closed: is_closed,
			count: sub.count,
		});
		if !is_closed {
			emit(sub, &format!("{full}/"), depth + 1, prefix, closed, out);
		}
	}
	let mut files = dir.files.clone();
	files.sort_unstable();
	out.extend(
		files
			.into_iter()
			.map(|(_, entry)| Item::File { entry, depth }),
	);
}

/// `3 modified · 1 added` style counts per change kind, most common first
/// (ties in [`Change`] order); unchanged entries are not counted.
pub fn counts(entries: &[Entry]) -> Vec<(Change, usize)> {
	let order = [
		Change::Modified,
		Change::Added,
		Change::Deleted,
		Change::Renamed,
		Change::Copied,
		Change::TypeChanged,
		Change::Conflicted,
		Change::Untracked,
	];
	let mut out: Vec<(Change, usize)> = order
		.iter()
		.map(|&c| (c, entries.iter().filter(|e| e.change == Some(c)).count()))
		.filter(|&(_, n)| n > 0)
		.collect();
	out.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
	out
}

/// What decorates rows beyond their items: the open file and the checked
/// paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Marks {
	/// Path of the open file when it belongs to this list.
	active:  Option<String>,
	/// Checked paths (unstaged list).
	checked: Vec<String>,
}

/// A mounted list.
pub struct List {
	/// What it shows.
	pub kind: ListKind,
	/// The full-height host the rows mount into.
	host:     NodeId,
	/// Its files.
	entries:  Rc<Vec<Entry>>,
	/// Its rows.
	items:    Rc<Vec<Item>>,
	/// Mounted row window.
	window:   Option<(usize, usize)>,
	/// Marks the mounted rows show.
	marks:    Marks,
}

/// Mounts a list of `entries` under `parent` and registers it with the
/// inspector (rows fill in on the next [`refill`]).
pub fn mount(app: &mut Kraken, parent: NodeId, kind: ListKind, entries: Vec<Entry>) {
	let tree = app.session.settings.path_tree;
	let items = flatten(&entries, tree, kind.prefix(), &app.inspector.closed);
	let host = ui!(&mut app.ui, parent => <div class="ki-list" class:tree={tree}/>).root;
	app.ui
		.set_style_prop(host, "height", &format!("{}px", items.len() as f32 * ROW));
	app.inspector.lists.push(List {
		kind,
		host,
		entries: Rc::new(entries),
		items: Rc::new(items),
		window: None,
		marks: Marks::default(),
	});
}

/// Re-computes every list's rows (the path/tree mode or a folder
/// changed).
fn relayout(app: &mut Kraken) {
	let tree = app.session.settings.path_tree;
	let closed = &app.inspector.closed;
	for list in &mut app.inspector.lists {
		let items = flatten(&list.entries, tree, list.kind.prefix(), closed);
		app.ui
			.set_style_prop(list.host, "height", &format!("{}px", items.len() as f32 * ROW));
		app.ui.toggle_class(list.host, "tree", tree);
		list.items = Rc::new(items);
		list.window = None;
	}
	refill(app);
}

/// Toggles a folder open or closed.
fn toggle_folder(app: &mut Kraken, key: &str) {
	if !app.inspector.closed.remove(key) {
		app.inspector.closed.insert(key.to_owned());
	}
	relayout(app);
}

/// Switches every list between paths and a tree, persisting the choice.
pub fn set_tree(app: &mut Kraken, tree: bool) {
	if app.session.settings.path_tree == tree {
		return;
	}
	app.session.settings.path_tree = tree;
	app.session.save_settings();
	app.render();
}

/// The marks `kind`'s rows show now.
fn marks(app: &Kraken, kind: &ListKind) -> Marks {
	let Some(repo) = app.session.repo() else {
		return Marks::default();
	};
	let active = repo.open.as_ref().and_then(|o| {
		let same = match (&o.request.scope, kind) {
			(Scope::Commit(a), ListKind::Commit(b)) => a == b,
			(Scope::Range { oldest, newest }, ListKind::Range { oldest: o2, newest: n2 }) => {
				oldest == o2 && newest == n2
			},
			(Scope::Staged, ListKind::Staged) | (Scope::Unstaged, ListKind::Unstaged) => true,
			_ => false,
		};
		same.then(|| o.request.path.clone())
	});
	let checked = if *kind == ListKind::Unstaged {
		repo.checked.iter().cloned().collect()
	} else {
		Vec::new()
	};
	Marks { active, checked }
}

/// Mounts the rows each list needs for the scroller's viewport (when its
/// window, items or marks changed).
pub fn refill(app: &mut Kraken) {
	if app.inspector.lists.is_empty() {
		return;
	}
	let view = app.ui.rect(app.inspector.scroll);
	for i in 0..app.inspector.lists.len() {
		let (host, len, kind) = {
			let list = &app.inspector.lists[i];
			(list.host, list.items.len(), list.kind.clone())
		};
		let r = app.ui.rect(host);
		let top = (view.y - r.y).max(0.0);
		let bottom = (view.y + view.h - r.y).max(0.0);
		let (first, last) = ((top / ROW) as usize, (bottom / ROW).ceil() as usize);
		let end = (last + OVERSCAN)
			.div_ceil(CHUNK)
			.saturating_mul(CHUNK)
			.min(len);
		let start = (first.saturating_sub(OVERSCAN) / CHUNK * CHUNK).min(end);
		let marks = marks(app, &kind);
		let list = &app.inspector.lists[i];
		if list.window == Some((start, end)) && list.marks == marks {
			continue;
		}
		let entries = Rc::clone(&list.entries);
		let items = Rc::clone(&list.items);
		app.ui.clear_children(host);
		let tree = app.session.settings.path_tree;
		for (at, item) in items.iter().enumerate().take(end).skip(start) {
			mount_row(app, host, &kind, &entries, item, at, &marks, tree);
		}
		let list = &mut app.inspector.lists[i];
		list.window = Some((start, end));
		list.marks = marks;
	}
}

/// Mounts row `item` (at index `at`) into `host`.
fn mount_row(
	app: &mut Kraken,
	host: NodeId,
	kind: &ListKind,
	entries: &Rc<Vec<Entry>>,
	item: &Item,
	at: usize,
	marks: &Marks,
	tree: bool,
) {
	let top = format!("top:{}px", at as f32 * ROW);
	match item {
		Item::Folder { key, path, label, depth, closed, count } => {
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-folder" class:closed={*closed} style={top} title={path.clone()}>
					<i:chev class="fchev"/>
					<i:folder class="fic"/>
					<span class="ki-name">{label.clone()}</span>
					<span class="ki-count">{count.to_string()}</span>
					<span ref=acts class="ki-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			let k = key.clone();
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Kraken, _| toggle_folder(app, &k));
			if kind.wip() {
				let prefix = format!("{path}/");
				let under: Vec<String> = entries
					.iter()
					.filter(|e| e.path.starts_with(&prefix))
					.map(|e| e.path.clone())
					.collect();
				row_actions(app, r.acts, kind, &under, false);
			}
		},
		Item::File { entry, depth } => {
			let e = &entries[*entry];
			let (dir, name) = fmt::split_path(&e.path);
			let dir = if tree { "" } else { dir };
			let change = e.change;
			let active = marks.active.as_deref() == Some(e.path.as_str());
			let checked = marks.checked.iter().any(|p| p == &e.path);
			let title = e
				.old_path
				.as_ref()
				.map_or_else(|| e.path.clone(), |old| format!("{old} → {}", e.path));
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-file" class:on={active} class:dim={change.is_none()}
					class:conflict={change == Some(Change::Conflicted)} style={top} title={title}>
					if *kind == ListKind::Unstaged {
						<button ref=cb class="ki-cb" class:on={checked} aria-label="Select file" title="Select file"><i:check/></button>
					}
					<span ref=st class="ki-st"/>
					<span class="ki-path">
						if !dir.is_empty() { <span class="ki-dir">{dir.to_owned()}</span> }
						<span class="ki-name">{name.to_owned()}</span>
						if let Some(old) = &e.old_path { <span class="ki-from">{format!("← {}", fmt::split_path(old).1)}</span> }
					</span>
					<span ref=stat class="ki-stat"/>
					<span ref=acts class="ki-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			match change {
				Some(c) => {
					app.ui.add_class(r.st, c.as_str());
					app.ui.set_text(r.st, c.marker());
					app.ui.set_attr(r.st, "title", c.as_str());
				},
				None => app.ui.add_class(r.st, "same"),
			}
			if e.stats && change.is_some() {
				if e.binary {
					ui!(&mut app.ui, r.stat => <span class="bin">"bin"</span>);
				} else {
					if e.adds > 0 {
						ui!(&mut app.ui, r.stat => <span class="a">{format!("+{}", e.adds)}</span>);
					}
					if e.dels > 0 {
						ui!(&mut app.ui, r.stat => <span class="d">{format!("−{}", e.dels)}</span>);
					}
				}
			}
			if let Some(cb) = r.cb {
				let p = e.path.clone();
				app.ui
					.on(cb, EventKind::Click, move |app: &mut Kraken, ev: &mut Event| {
						ev.stop();
						app.session.with_repo(|repo, _| repo.toggle_checked(&p));
						app.render();
					});
			}
			if kind.wip() {
				row_actions(
					app,
					r.acts,
					kind,
					std::slice::from_ref(&e.path),
					change == Some(Change::Conflicted),
				);
			}
			let request = DiffRequest {
				path:       e.path.clone(),
				old_path:   e.old_path.clone(),
				scope:      kind.scope(),
				whitespace: Default::default(),
			};
			let mode = if change.is_none() {
				OpenMode::File
			} else {
				OpenMode::Diff
			};
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Kraken, _| {
					super::super::prefs::close(app);
					app.session
						.with_repo(|repo, _| repo.open_file(request.clone(), mode));
					app.render();
				});
			let (p, scope) = (e.path.clone(), kind.menu());
			app.ui
				.on(r.root, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
					if ev.button == PointerButton::Secondary
						|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
					{
						menus::file(app, &p, scope.clone(), ev.x, ev.y);
						ev.prevent();
						ev.stop();
					}
				});
		},
	}
}

/// Indents a tree row by `depth`.
fn indent(app: &mut Kraken, row: NodeId, depth: u16, tree: bool) {
	if tree {
		app.ui.set_style_prop(
			row,
			"padding-left",
			&format!("{}px", 10.0 + f32::from(depth) * INDENT),
		);
	}
}

/// The hover actions of a working-tree row (or folder) for `paths`:
/// Stage + discard (unstaged; "Mark resolved" for conflicts) or Unstage.
fn row_actions(app: &mut Kraken, acts: NodeId, kind: &ListKind, paths: &[String], conflict: bool) {
	let ui = &mut app.ui;
	let paths = paths.to_vec();
	if *kind == ListKind::Staged {
		let p = paths;
		ui!(ui, acts =>
			<button class="ki-act" title="Unstage" on:click={move |app: &mut Kraken, ev| {
				ev.stop();
				app.session.run(Op::Unstage(p.clone()));
				app.render();
			}}><i:minus/>"Unstage"</button>
		);
		return;
	}
	let discard = paths.clone();
	ui!(ui, acts =>
		<button class="ki-act icon" title="Discard changes…" aria-label="Discard changes" on:click={move |app: &mut Kraken, ev| {
			ev.stop();
			confirm_discard(app, &discard);
		}}><i:revert/></button>
	);
	let label = if conflict { "Resolve" } else { "Stage" };
	let title = if conflict {
		"Mark resolved (stage)"
	} else {
		"Stage"
	};
	ui!(ui, acts =>
		<button class="ki-act" title={title} on:click={move |app: &mut Kraken, ev| {
			ev.stop();
			app.session.run(Op::Stage(paths.clone()));
			app.render();
		}}><i:plus/>{label}</button>
	);
}

/// Asks before discarding the unstaged changes of `paths`.
pub fn confirm_discard(app: &mut Kraken, paths: &[String]) {
	let title = match paths {
		[one] => format!("Discard changes to {}?", fmt::split_path(one).1),
		_ => format!("Discard changes to {}?", fmt::count(paths.len(), "file", "files")),
	};
	super::super::dialog::open(app, Form::Confirm {
		title,
		body: String::from(
			"The files return to their staged state; untracked files are deleted. This cannot be \
			 undone.",
		),
		action: String::from("Discard"),
		danger: true,
		op: Op::Discard(paths.to_vec()),
	});
}

/// The Path / Tree segmented toggle (`compact`: icons only).
pub fn mount_mode(app: &mut Kraken, parent: NodeId, compact: bool) {
	let tree = app.session.settings.path_tree;
	ui!(&mut app.ui, parent =>
		<div class="ki-seg" class:compact={compact} role="group" aria-label="File list layout">
			<button class:on={!tree} title="Paths" aria-label="Paths" on:click={|app: &mut Kraken, _| set_tree(app, false)}>
				<i:list/>if !compact { "Path" }
			</button>
			<button class:on={tree} title="Folder tree" aria-label="Folder tree" on:click={|app: &mut Kraken, _| set_tree(app, true)}>
				<i:tree/>if !compact { "Tree" }
			</button>
		</div>
	);
}

/// Mounts the coloured `3 modified · 1 added` counts (and line totals when
/// known) into `parent`.
pub fn mount_counts(app: &mut Kraken, parent: NodeId, entries: &[Entry]) {
	let ui = &mut app.ui;
	let counts = counts(entries);
	if counts.is_empty() {
		ui!(ui, parent => <span class="ki-none">"No changes"</span>);
	}
	for (i, (change, n)) in counts.iter().enumerate() {
		if i > 0 {
			ui!(ui, parent => <span class="sep">"·"</span>);
		}
		let r = ui!(ui, parent => <span class="ki-kind"><b>{n.to_string()}</b>{format!(" {}", change.as_str())}</span>);
		ui.add_class(r.root, change.as_str());
	}
	let changed = entries.iter().filter(|e| e.change.is_some());
	let (adds, dels) =
		changed.fold((0u64, 0u64), |(a, d), e| (a + u64::from(e.adds), d + u64::from(e.dels)));
	if entries.iter().any(|e| e.stats) && (adds > 0 || dels > 0) {
		ui!(ui, parent =>
			<span class="ki-lines"><span class="a">{format!("+{adds}")}</span><span class="d">{format!("−{dels}")}</span></span>
		);
	}
}

/// Every entry's path (hover actions and bulk buttons).
pub fn paths(entries: &[Entry]) -> Vec<String> {
	entries.iter().map(|e| e.path.clone()).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn entry(path: &str) -> Entry {
		Entry::unchanged(path)
	}

	fn labels(items: &[Item], entries: &[Entry]) -> Vec<String> {
		items
			.iter()
			.map(|item| match item {
				Item::Folder { label, depth, closed, count, .. } => {
					format!(
						"{}{label}/ ({count}){}",
						"  ".repeat(usize::from(*depth)),
						if *closed { " +" } else { "" }
					)
				},
				Item::File { entry, depth } => {
					format!(
						"{}{}",
						"  ".repeat(usize::from(*depth)),
						fmt::split_path(&entries[*entry].path).1
					)
				},
			})
			.collect()
	}

	#[test]
	fn flat_mode_sorts_by_path() {
		let entries = vec![entry("src/b.rs"), entry("README.md"), entry("src/a.rs")];
		let items = flatten(&entries, false, "c:", &FxHashSet::default());
		let order: Vec<&str> = items
			.iter()
			.map(|i| match i {
				Item::File { entry, depth: 0 } => entries[*entry].path.as_str(),
				_ => panic!("flat mode has only top-level files"),
			})
			.collect();
		assert_eq!(order, ["README.md", "src/a.rs", "src/b.rs"]);
	}

	#[test]
	fn tree_puts_folders_first_and_compacts_single_child_chains() {
		let entries = vec![
			entry("crates/kraken/src/view/inspector.rs"),
			entry("crates/kraken/src/view/graph.rs"),
			entry("crates/kraken/styles/inspector.css"),
			entry("Cargo.toml"),
			entry("docs/guide/intro.md"),
		];
		let items = flatten(&entries, true, "c:", &FxHashSet::default());
		assert_eq!(labels(&items, &entries), [
			"crates/kraken/ (3)",
			"  src/view/ (2)",
			"    graph.rs",
			"    inspector.rs",
			"  styles/ (1)",
			"    inspector.css",
			"docs/guide/ (1)",
			"  intro.md",
			"Cargo.toml",
		]);
	}

	#[test]
	fn closed_folders_hide_their_contents_by_prefixed_key() {
		let entries = vec![entry("a/x.rs"), entry("a/b/y.rs"), entry("a/b/z.rs"), entry("c.rs")];
		let closed: FxHashSet<String> = std::iter::once(String::from("u:a/b")).collect();
		let items = flatten(&entries, true, "u:", &closed);
		assert_eq!(labels(&items, &entries), ["a/ (3)", "  b/ (2) +", "  x.rs", "c.rs"]);
		// Another list's prefix does not collapse it.
		let items = flatten(&entries, true, "s:", &closed);
		assert_eq!(items.len(), 6);
	}

	#[test]
	fn counts_order_by_frequency_and_skip_unchanged() {
		let mut entries = vec![entry("same.rs")];
		for (path, change) in [
			("a", Change::Added),
			("b", Change::Modified),
			("c", Change::Modified),
			("d", Change::Deleted),
			("e", Change::Modified),
		] {
			let mut e = entry(path);
			e.change = Some(change);
			entries.push(e);
		}
		assert_eq!(counts(&entries), [
			(Change::Modified, 3),
			(Change::Added, 1),
			(Change::Deleted, 1)
		]);
	}
}
