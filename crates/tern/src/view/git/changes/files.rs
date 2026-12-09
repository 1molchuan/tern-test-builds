//! Virtualized file lists for commits, ranges and the working tree.
//!
//! They serve a commit's, a range's (the git block's inspector), and the
//! working tree's unstaged and staged changes (the inspector or the Changes
//! tab, [`super`]), flat (dim directory + name) or as a folder tree
//! (single-child folder chains compacted, folders collapsible).
//!
//! A list is a uniform virtual container inside its sheet's scroller: the
//! engine mounts the row slots in (and near) the scroller's viewport, and
//! the mounted rows re-fill when the items or the marks (the open file,
//! checked paths, the keyboard cursor) change.
//!
//! Each list is one Tab stop (its host) with a keyboard cursor (`.focus`
//! row, kept in the model so it survives the virtualized refill): ↑/↓ (J/K)
//! move it, Home/End and PgUp/PgDn jump, ⏎ opens the file (a folder
//! toggles; ←/→ close/open it), Space checks an unstaged file (opens
//! elsewhere), S / U stage / unstage a working-tree row, ⌦/⌫ asks to
//! discard an unstaged one. The row buttons are pointer shortcuts for
//! these, out of the Tab order.
//!
//! Rows pick together as other lists' do ([`SelectMode`]): ⇧-click picks
//! the range from the last row clicked (the open file's at first),
//! ⌘-click (Ctrl-click) adds or removes a row, ⇧↑/⇧↓ extend, ⌘A picks
//! every row and Esc drops the picks. A picked row's actions (its buttons
//! and check, S / U / ⌦ / Space / V, its menu) act on every picked file.

use std::{borrow::Cow, collections::BTreeMap, rc::Rc};

use stencil_diff::patch::Diffstat;
use stencil_git::{
	model::{Change, DiffRequest, FileChange, Oid, Scope, WorkingFile},
	ops::Op,
	repo::{OpenMode, RepoSession},
	repos::Place,
};
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_kit::{
	Segmented, SelectMode, Selection, TreeDriver, TreeNav, TreeNavAction, TreeNavRow, TreeNodes,
	TreeSelectMode,
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Items, Key, NodeId, PointerButton, ScrollBlock, Tag,
	css::Property as P, ui,
};

use super::Panel;
use crate::view::{
	Tern,
	git::{
		self, Origin, fmt,
		fold::{Keys, Probe},
		menus::{self, FileScope},
		patch_view::{self, Zeros},
	},
	touch::{self, Haptic},
};

/// Row height (px); matches `.ki-row` in git-inspector.css.
pub const ROW: f32 = 24.0;
/// A phone's two-line file row (px): the name over its directory
/// (`.kp-row` in git-phone.css).
const PHONE_ROW: f32 = 56.0;
/// A phone's one-line tree row (px): folders, and files under them.
const PHONE_TREE_ROW: f32 = 48.0;
/// Indent per tree level (px).
const INDENT: f32 = 14.0;

/// The row stride of the file lists: the desktop's compact rows, a finger's
/// on the phone (two lines with paths, one in a tree).
pub const fn stride(app: &Tern) -> f32 {
	if !crate::view::phone::on(app) {
		ROW
	} else if app.session.settings.git.path_tree {
		PHONE_TREE_ROW
	} else {
		PHONE_ROW
	}
}

/// Which sheet lists are in: a git block's inspector (a commit, a range or
/// a working tree) or the Files pane's Changes tab (the working tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
	/// Git block `id`'s inspector.
	Block(u64),
	/// The Changes tab.
	Changes,
}

impl Sheet {
	/// The repository the sheet shows: the block's, or a linked
	/// worktree's whose working tree the block's inspector shows.
	pub(in crate::view::git) fn root(self, app: &Tern) -> Option<Place> {
		self.panel(app)?.root.clone()
	}

	/// The repository its actions concern, and the block they come from
	/// (none for a linked worktree's: the block shows another repository).
	pub(in crate::view::git) fn origin(self, app: &Tern) -> Option<Origin> {
		let root = self.root(app)?;
		match self {
			Self::Block(id) if git::root(app, id).as_ref() == Some(&root) => {
				Some(Origin { root, block: Some(id) })
			},
			Self::Block(_) | Self::Changes => Some(Origin::repo(root)),
		}
	}

	/// The repository it shows, once open.
	pub(in crate::view::git) fn repo(self, app: &Tern) -> Option<&RepoSession> {
		let root = self.root(app)?;
		app.session.repos.get(&root)
	}

	/// Its mounted parts.
	pub(in crate::view::git) fn panel(self, app: &Tern) -> Option<&Panel> {
		match self {
			Self::Block(id) => git::view(app, id).map(|v| &v.inspector.panel),
			Self::Changes => Some(&app.git.changes.panel),
		}
	}

	/// Its mounted parts, mutably.
	pub(in crate::view::git) fn panel_mut(self, app: &mut Tern) -> Option<&mut Panel> {
		match self {
			Self::Block(id) => git::view_mut(app, id).map(|v| &mut v.inspector.panel),
			Self::Changes => Some(&mut app.git.changes.panel),
		}
	}

	/// Its lists.
	fn lists(self, app: &Tern) -> Option<&Lists> {
		self.panel(app).map(|p| &p.lists)
	}

	/// Its lists, mutably.
	fn lists_mut(self, app: &mut Tern) -> Option<&mut Lists> {
		self.panel_mut(app).map(|p| &mut p.lists)
	}
}

/// A sheet's mounted lists and the folders collapsed in them.
#[derive(Default)]
pub struct Lists {
	/// The scroller the lists are in.
	pub scroll: NodeId,
	/// The lists, top to bottom.
	all:        Vec<List>,
	/// Collapsed folder keys (list prefix + folder path).
	closed:     Keys,
	/// What the lists held before the sheet last rebuilt.
	kept:       Vec<Kept>,
	/// The phone's filter: only paths containing it show (any case).
	pub filter: String,
}

impl Lists {
	/// Forgets the mounted lists (the sheet is rebuilding), keeping their
	/// cursors and picks for the lists that replace them.
	pub fn clear(&mut self) {
		self.kept = self
			.all
			.drain(..)
			.map(|l| Kept { kind: l.kind, cursor: l.cursor, picked: l.picked })
			.collect();
	}

	/// The list showing `kind`.
	fn of(&self, kind: &ListKind) -> Option<&List> {
		self.all.iter().find(|l| l.kind == *kind)
	}

	/// The list showing `kind`, mutably.
	fn of_mut(&mut self, kind: &ListKind) -> Option<&mut List> {
		self.all.iter_mut().find(|l| l.kind == *kind)
	}
}

/// What a list hands over to the list of its kind that replaces it when
/// its sheet rebuilds.
struct Kept {
	/// What it showed.
	kind:   ListKind,
	/// Its keyboard cursor's row.
	cursor: Option<usize>,
	/// Its picked rows.
	picked: Selection<String>,
}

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
	/// A branch's changes since its merge base (a review's,
	/// [`Scope::Compare`]).
	Compare {
		/// The merge base.
		base: Oid,
		/// The branch's tip.
		tip:  Oid,
	},
}

impl ListKind {
	/// The list of files whose diffs open in `scope`.
	pub fn of(scope: &Scope) -> Self {
		match scope {
			Scope::Commit(id) => Self::Commit(id.clone()),
			Scope::Range { oldest, newest } => {
				Self::Range { oldest: oldest.clone(), newest: newest.clone() }
			},
			Scope::Staged => Self::Staged,
			Scope::Unstaged => Self::Unstaged,
			Scope::Compare { base, tip } => Self::Compare { base: base.clone(), tip: tip.clone() },
		}
	}

	/// The diff scope a row opens.
	pub(super) fn scope(&self) -> Scope {
		match self {
			Self::Commit(id) => Scope::Commit(id.clone()),
			Self::Range { oldest, newest } => {
				Scope::Range { oldest: oldest.clone(), newest: newest.clone() }
			},
			Self::Unstaged => Scope::Unstaged,
			Self::Staged => Scope::Staged,
			Self::Compare { base, tip } => Scope::Compare { base: base.clone(), tip: tip.clone() },
		}
	}

	/// The context menu's scope.
	const fn menu(&self) -> FileScope {
		match self {
			Self::Commit(_) | Self::Range { .. } | Self::Compare { .. } => FileScope::Committed,
			Self::Unstaged => FileScope::Unstaged,
			Self::Staged => FileScope::Staged,
		}
	}

	/// Folder-key prefix (collapsed folders are remembered per list kind).
	const fn prefix(&self) -> &'static str {
		match self {
			Self::Commit(_) | Self::Range { .. } | Self::Compare { .. } => "c:",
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
			adds:     stat.map_or_default(|(a, _)| a),
			dels:     stat.map_or_default(|(_, d)| d),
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

impl Item {
	/// The row's key among its list's picks: a file's path, a folder's
	/// with a trailing `/` (no file's ends so).
	fn key<'a>(&'a self, entries: &'a [Entry]) -> Cow<'a, str> {
		match self {
			Self::File { entry, .. } => Cow::Borrowed(&entries[*entry].path),
			Self::Folder { path, .. } => Cow::Owned(format!("{path}/")),
		}
	}

	/// The paths of the files the row stands for: a file's own, a folder's
	/// files under it.
	fn paths(&self, entries: &[Entry]) -> Vec<String> {
		match self {
			Self::File { entry, .. } => vec![entries[*entry].path.clone()],
			Self::Folder { path, .. } => under(entries, path),
		}
	}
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

/// The rows of `entries`: in path order when flat, else a folder tree.
///
/// The tree has folders first, each level sorted by name, single-child
/// folder chains compacted, and the folders in `closed` (keys
/// `prefix + path`) hiding their contents.
pub fn flatten(
	entries: &[Entry],
	tree: bool,
	prefix: &str,
	closed: &Keys,
	filter: &str,
) -> Vec<Item> {
	let filter = filter.trim().to_lowercase();
	let shows = |e: &Entry| filter.is_empty() || e.path.to_lowercase().contains(&filter);
	if !tree {
		let mut order: Vec<usize> = (0..entries.len()).filter(|&i| shows(&entries[i])).collect();
		order.sort_by(|&a, &b| entries[a].path.cmp(&entries[b].path));
		return order
			.into_iter()
			.map(|entry| Item::File { entry, depth: 0 })
			.collect();
	}
	let mut root = Dir::default();
	for (i, e) in entries.iter().enumerate().filter(|(_, e)| shows(e)) {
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
	emit(&root, "", 0, prefix, &mut closed.probe(), &mut out);
	out
}

/// Appends `dir`'s rows (see [`flatten`]); `path` is its folder path with
/// a trailing `/` (empty at the root).
fn emit(
	dir: &Dir<'_>,
	path: &str,
	depth: u16,
	prefix: &str,
	closed: &mut Probe<'_>,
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
		let is_closed = closed.is_closed(&[prefix, path, &label]);
		out.push(Item::Folder {
			key: closed.key().to_owned(),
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
	/// The keyboard cursor's row.
	cursor:  Option<usize>,
	/// Paths marked reviewed (a review's list).
	read:    Vec<String>,
	/// Comments per path (a review's list).
	notes:   Vec<(String, usize)>,
	/// The picked rows while several are ([`List::picks`]).
	picks:   Vec<usize>,
}

/// A mounted list.
pub struct List {
	/// What it shows.
	pub kind: ListKind,
	/// The virtual container the row slots mount into.
	host:     NodeId,
	/// Its files.
	entries:  Rc<Vec<Entry>>,
	/// Its rows.
	items:    Rc<Vec<Item>>,
	/// Marks the mounted rows show (`None`: they re-fill).
	marks:    Option<Marks>,
	/// The keyboard cursor's row.
	cursor:   Option<usize>,
	/// The picked rows by key ([`Item::key`]), so the picks survive folders
	/// closing and the sheet rebuilding.
	picked:   Selection<String>,
	/// The picked rows' indices, ascending, while several are (their
	/// actions then act on them all); empty otherwise.
	picks:    Vec<usize>,
}

impl List {
	/// Every row's key, in order.
	fn keys(&self) -> Vec<String> {
		self
			.items
			.iter()
			.map(|item| item.key(&self.entries).into_owned())
			.collect()
	}

	/// Re-finds the picked rows after the rows or the picks changed,
	/// dropping the picks no row shows any more (in a folder closed since,
	/// or gone).
	fn repick(&mut self) {
		self.picks.clear();
		if self.picked.len() < 2 {
			return;
		}
		let (items, entries) = (&self.items, &self.entries);
		self
			.picks
			.extend((0..items.len()).filter(|&at| self.picked.contains(&*items[at].key(entries))));
		if self.picks.len() < self.picked.len() {
			let shown: HashSet<Cow<'_, str>> = self
				.picks
				.iter()
				.map(|&at| items[at].key(entries))
				.collect();
			self.picked.retain(|key| shown.contains(key.as_str()));
		}
		if self.picks.len() < 2 {
			self.picks.clear();
		}
	}

	/// Whether row `at` is among several picked.
	fn in_picks(&self, at: usize) -> bool {
		self.picks.binary_search(&at).is_ok()
	}

	/// The files of the picked rows (a folder's: those under it), sorted.
	fn picked_paths(&self) -> Vec<String> {
		let mut paths: Vec<String> = self
			.picks
			.iter()
			.flat_map(|&at| self.items[at].paths(&self.entries))
			.collect();
		paths.sort_unstable();
		paths.dedup();
		paths
	}
}

/// Mounts a list of `entries` under `parent` and registers it with
/// `sheet` (rows mount as the engine settles its window).
pub fn mount(app: &mut Tern, sheet: Sheet, parent: NodeId, kind: ListKind, entries: Vec<Entry>) {
	let tree = app.session.settings.git.path_tree;
	let stride = stride(app);
	let Some(lists) = sheet.lists(app) else {
		return;
	};
	let items = flatten(&entries, tree, kind.prefix(), &lists.closed, &lists.filter);
	let label = match kind {
		ListKind::Unstaged => tr!("git.changes_files.unstaged_files"),
		ListKind::Staged => tr!("git.changes_files.staged_files"),
		ListKind::Commit(_) | ListKind::Range { .. } | ListKind::Compare { .. } => {
			tr!("git.changes_files.changed_files")
		},
	};
	let host = ui!(&mut app.ui, parent =>
		<div class="ki-list" class:tree={tree} tabindex="0" role="listbox" aria-label={label} aria-multiselectable="true"
			on:keydown={move |app: &mut Tern, ev| list_key(app, sheet, ev)}
			on:focus={move |app: &mut Tern, ev| list_focused(app, sheet, ev.current)}/>
	)
	.root;
	app.ui.set_state(host, TreeNav::default());
	app.ui
		.style(host)
		.var("--ki-row", stencil_ui::css::Length::Px(ROW));
	app.ui.set_uniform_items_css(host, items.len(), stride);
	app.ui.set_items(host, Items {
		mount:   Box::new(move |app: &mut Tern, at| mount_slot(app, sheet, host, at)),
		unmount: Box::new(|app: &mut Tern, _, el| app.ui.remove(el)),
	});
	if let Some(lists) = sheet.lists_mut(app) {
		let kept = lists.kept.iter().find(|k| k.kind == kind);
		let cursor = kept
			.and_then(|k| k.cursor)
			.map(|c| c.min(items.len().saturating_sub(1)))
			.filter(|_| !items.is_empty());
		let picked = kept.map_or_default(|k| k.picked.clone());
		let mut list = List {
			kind,
			host,
			entries: Rc::new(entries),
			items: Rc::new(items),
			marks: None,
			cursor,
			picked,
			picks: Vec::new(),
		};
		list.repick();
		lists.all.push(list);
		if let Some(at) = cursor {
			app.ui.pin_item(host, Some(at));
			app.ui
				.set_attr(host, "aria-activedescendant", format!("tree-{host:?}-{at}"));
		}
	}
}

/// The index of `sheet`'s list mounted at `host`.
fn list_at(app: &Tern, sheet: Sheet, host: NodeId) -> Option<usize> {
	sheet.lists(app)?.all.iter().position(|l| l.host == host)
}

/// A list took focus: its cursor starts on the open file, else the first
/// row.
fn list_focused(app: &mut Tern, sheet: Sheet, host: NodeId) {
	let Some(i) = list_at(app, sheet, host) else {
		return;
	};
	let Some(list) = sheet.lists(app).and_then(|l| l.all.get(i)) else {
		return;
	};
	if list.cursor.is_some() || list.items.is_empty() {
		return;
	}
	let at = sheet
		.repo(app)
		.and_then(|repo| active(repo, &list.kind))
		.and_then(|path| {
			list.items.iter().position(
				|item| matches!(item, Item::File { entry, .. } if list.entries[*entry].path == path),
			)
		})
		.unwrap_or(0);
	move_cursor(app, sheet, i, at);
}

/// Opens list `i`'s row `at` as a click on it does (a folder: nothing).
fn open_item(app: &mut Tern, sheet: Sheet, i: usize, at: usize) {
	let Some((e, kind)) = sheet
		.lists(app)
		.and_then(|l| l.all.get(i))
		.and_then(|list| match list.items.get(at)? {
			Item::File { entry, .. } => Some((list.entries.get(*entry)?.clone(), list.kind.clone())),
			Item::Folder { .. } => None,
		})
	else {
		return;
	};
	let request = DiffRequest {
		path:       e.path,
		old_path:   e.old_path,
		scope:      kind.scope(),
		whitespace: Default::default(),
	};
	let mode = if e.change.is_none() {
		OpenMode::File
	} else {
		OpenMode::Diff
	};
	open(app, sheet, request, mode);
}

/// A primary press on row `at` of `sheet`'s `kind` list: its cursor starts
/// there, so the list taking focus ([`list_focused`]) re-mounts no rows and
/// the press still clicks the row it started on (a click whose pressed row
/// left the document never fires).
fn press_row(app: &mut Tern, sheet: Sheet, kind: &ListKind, at: usize) {
	if let Some(list) = sheet
		.lists_mut(app)
		.and_then(|l| l.of_mut(kind))
		.filter(|l| l.cursor.is_none())
	{
		list.cursor = Some(at);
		let host = list.host;
		app.ui.pin_item(host, Some(at));
		app.ui
			.set_attr(host, "aria-activedescendant", format!("tree-{host:?}-{at}"));
	}
}

/// How a click on a row combines with its list's picks; `None` for a
/// ⌃-click, whose press asked for the menu ([`asks_menu`]).
fn click_mode(ev: &Event) -> Option<SelectMode> {
	(!ev.mods.secondary).then(|| SelectMode::of(ev.mods))
}

/// A click on row `at` of `sheet`'s `kind` list as `mode` asks: picks the
/// row alone, adds or removes it, or picks the range to it from the
/// anchor. While no row anchors the picks, ⇧ and ⌘ start them from the
/// open file's row, else the cursor's. The cursor moves there.
fn pick(app: &mut Tern, sheet: Sheet, kind: &ListKind, at: usize, mode: SelectMode) {
	let active = sheet.repo(app).and_then(|repo| active(repo, kind));
	let Some(list) = sheet.lists_mut(app).and_then(|l| l.of_mut(kind)) else {
		return;
	};
	if at >= list.items.len() {
		return;
	}
	let order = list.keys();
	if mode != SelectMode::Replace
		&& list
			.picked
			.anchor()
			.is_none_or(|anchor| !order.contains(anchor))
		&& let Some(from) = active
			.and_then(|path| order.iter().position(|k| *k == path))
			.or(list.cursor)
			.filter(|&from| from < order.len() && from != at)
	{
		list.picked.select_only(order[from].clone());
	}
	list.picked.click(order[at].clone(), &order, mode);
	list.cursor = Some(at);
	list.repick();
	let host = list.host;
	app.ui.pin_item(host, Some(at));
	app.ui
		.set_attr(host, "aria-activedescendant", format!("tree-{host:?}-{at}"));
	refill(app, sheet);
}

/// ⌘A: picks every row of list `i`.
fn pick_all(app: &mut Tern, sheet: Sheet, i: usize) {
	let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) else {
		return;
	};
	let order = list.keys();
	list.picked.select_all(&order);
	list.repick();
	refill(app, sheet);
}

/// The files an action on row `at` of `sheet`'s `kind` list acts on: every
/// picked row's when the row is among several picked, else `own` (the
/// row's, [`Item::paths`]).
fn targets(app: &Tern, sheet: Sheet, kind: &ListKind, at: usize, own: Vec<String>) -> Vec<String> {
	sheet
		.lists(app)
		.and_then(|l| l.of(kind))
		.filter(|list| list.in_picks(at))
		.map_or(own, List::picked_paths)
}

/// Checks unstaged files `paths` for Stage selected, or unchecks them when
/// every one already is.
fn toggle_checks(app: &mut Tern, sheet: Sheet, paths: &[String]) {
	if let Some(root) = sheet.root(app) {
		app.session
			.repos
			.with(&root, |repo, _| repo.toggle_checked(paths));
	}
	app.render();
}

/// Opens row `at`'s menu at press `ev`: the picked files' when the row is
/// among several picked, else (picking the row alone) `single`, the row's
/// own.
fn row_menu(
	app: &mut Tern,
	sheet: Sheet,
	kind: &ListKind,
	at: usize,
	ev: &Event,
	single: impl FnOnce(&mut Tern, &Origin),
) {
	let Some(origin) = sheet.origin(app) else {
		return;
	};
	let picked = sheet
		.lists(app)
		.and_then(|l| l.of(kind))
		.filter(|list| list.in_picks(at))
		.map(List::picked_paths);
	if let Some(paths) = picked {
		menus::files(app, &origin, paths, kind.menu(), ev.x, ev.y);
	} else {
		pick(app, sheet, kind, at, SelectMode::Replace);
		single(app, &origin);
	}
}

/// Puts list `i`'s cursor on row `at` and scrolls the sheet to show it.
fn move_cursor(app: &mut Tern, sheet: Sheet, i: usize, at: usize) {
	let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) else {
		return;
	};
	list.cursor = Some(at);
	let host = list.host;
	app.ui.pin_item(host, Some(at));
	app.ui
		.set_attr(host, "aria-activedescendant", format!("tree-{host:?}-{at}"));
	app.ui.reveal_item(host, at, ScrollBlock::Nearest);
	refill(app, sheet);
}

/// The focused list's keys (see the module docs).
fn list_key(app: &mut Tern, sheet: Sheet, ev: &mut Event) {
	if ev.target != ev.current || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let Some(i) = list_at(app, sheet, ev.current) else {
		return;
	};
	if ev.mods.primary {
		if !ev.mods.shift && matches!(ev.key, Some(Key::Char('a' | 'A'))) {
			pick_all(app, sheet, i);
			ev.prevent();
			ev.stop();
		}
		return;
	}
	let Some(list) = sheet.lists(app).and_then(|l| l.all.get(i)) else {
		return;
	};
	let len = list.items.len();
	if len == 0 {
		return;
	}
	let at = list.cursor.unwrap_or(0).min(len - 1);
	let kind = list.kind.clone();
	let item = list.items[at].clone();
	let items = list.items.clone();
	let entries = list.entries.clone();
	let picking = !list.picks.is_empty();
	let keys = list.keys();
	// What S, U, ⌦, Space and V act on.
	let paths = |app: &Tern| targets(app, sheet, &kind, at, item.paths(&entries));
	let scroll = sheet.lists(app).map_or(ev.current, |l| l.scroll);
	let stride = app.ui.zoom_of(ev.current).window(stride(app));
	// A review's V marks the file reviewed (no type-ahead).
	let review = match sheet {
		Sheet::Block(id) if git::review::is(app, id) => Some(id),
		_ => None,
	};
	let rows: Vec<_> = items
		.iter()
		.map(|item| match item {
			Item::Folder { depth, closed, label, .. } => {
				TreeNavRow { depth: usize::from(*depth), has_children: true, open: !closed, label }
			},
			Item::File { entry, depth } => TreeNavRow {
				depth:        usize::from(*depth),
				has_children: false,
				open:         false,
				label:        entries[*entry]
					.path
					.rsplit('/')
					.next()
					.unwrap_or(&entries[*entry].path),
			},
		})
		.collect();
	let key = match ev.key {
		Some(Key::Char('j')) => Some(Key::Down),
		Some(Key::Char('k')) => Some(Key::Up),
		Some(
			key @ (Key::Up
			| Key::Down
			| Key::Home
			| Key::End
			| Key::PageUp
			| Key::PageDown
			| Key::Left
			| Key::Right),
		) => Some(key),
		Some(key @ Key::Char(ch)) if ch != 's' && ch != 'u' && (review.is_none() || ch != 'v') => {
			Some(key)
		},
		_ => None,
	};
	// ⇧ with a move picks the range from the anchor (the cursor's row
	// while no picked row shows).
	let extend = ev.mods.shift && key.is_some_and(|key| !matches!(key, Key::Char(_)));
	let driver = TreeDriver {
		root: ev.current,
		scroller: scroll,
		stride,
		nodes: TreeNodes::Virtual(ev.current),
		keys: &keys,
		rows: &rows,
		mode: if extend {
			TreeSelectMode::Extend
		} else {
			TreeSelectMode::Replace
		},
	};
	let page = driver.page(&app.ui);
	let action = key
		.and_then(|key| {
			app.ui
				.state_mut::<TreeNav>(ev.current)
				.map(|nav| nav.key(key, &rows, Some(at), page, ev.time))
		})
		.unwrap_or(TreeNavAction::Ignored);
	let mut picked = sheet
		.lists_mut(app)
		.and_then(|l| l.all.get_mut(i))
		.map_or_default(|l| std::mem::take(&mut l.picked));
	picked.set_cursor(keys[at].clone());
	if extend
		&& matches!(action, TreeNavAction::Move(_))
		&& picked.anchor().is_none_or(|anchor| !keys.contains(anchor))
	{
		picked.select_only(keys[at].clone());
	}
	let action = driver.apply(&mut app.ui, &mut picked, action);
	if let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) {
		list.picked = picked;
	}
	if let TreeNavAction::Move(to) = action {
		if let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) {
			list.cursor = Some(to);
			list.repick();
		}
		refill(app, sheet);
		// A diff glimpsed from the Changes tab follows its cursor (not while
		// ⇧ picks a range).
		let glimpsing = !extend
			&& sheet == Sheet::Changes
			&& sheet
				.root(app)
				.is_some_and(|root| glimpsed(app, &root).is_some());
		if glimpsing {
			open_item(app, sheet, i, to);
		}
	} else if let TreeNavAction::Fold(_) = action {
		if let Item::Folder { key, .. } = &item {
			toggle_folder(app, sheet, key);
		}
	} else if action != TreeNavAction::Handled {
		match (&ev.key, &item) {
			(Some(Key::Escape), _) if picking => {
				if let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) {
					list.picked.select_only(keys[at].clone());
					list.repick();
				}
				refill(app, sheet);
			},
			(Some(Key::Enter), Item::Folder { key, .. })
			| (Some(Key::Space), Item::Folder { key, .. }) => toggle_folder(app, sheet, key),
			(Some(Key::Space), Item::File { .. }) if kind == ListKind::Unstaged => {
				let paths = paths(app);
				toggle_checks(app, sheet, &paths);
			},
			(Some(Key::Enter | Key::Space), Item::File { .. }) => open_item(app, sheet, i, at),
			(Some(Key::Char('v')), Item::File { .. }) if let Some(id) = review => {
				let paths = paths(app);
				git::review::toggle_read(app, id, &paths);
			},
			(Some(Key::Char('s')), _) if kind == ListKind::Unstaged => {
				let paths = paths(app);
				if let Some(origin) = sheet.origin(app) {
					git::run(app, &origin, Op::Stage(paths));
				}
				app.render();
			},
			(Some(Key::Char('u')), _) if kind == ListKind::Staged => {
				let paths = paths(app);
				if let Some(origin) = sheet.origin(app) {
					git::run(app, &origin, Op::Unstage(paths));
				}
				app.render();
			},
			(Some(Key::Delete | Key::Backspace), _) if kind == ListKind::Unstaged => {
				let paths = paths(app);
				if let Some(origin) = sheet.origin(app) {
					super::confirm_discard(app, &origin, &paths);
				}
			},
			_ => return,
		}
	}
	ev.prevent();
	ev.stop();
}

/// Re-computes every list's rows in `sheet` (a folder opened or closed,
/// the filter changed).
pub(super) fn relayout(app: &mut Tern, sheet: Sheet) {
	let tree = app.session.settings.git.path_tree;
	let stride = stride(app);
	let Tern { ui, stage, git, .. } = app;
	let lists = match sheet {
		Sheet::Block(id) => stage.git_mut(id).map(|v| &mut v.inspector.panel.lists),
		Sheet::Changes => Some(&mut git.changes.panel.lists),
	};
	let Some(lists) = lists else {
		return;
	};
	let (closed, filter) = (&lists.closed, &lists.filter);
	for list in &mut lists.all {
		let items = flatten(&list.entries, tree, list.kind.prefix(), closed, filter);
		ui.set_uniform_items_css(list.host, items.len(), stride);
		ui.toggle_class(list.host, "tree", tree);
		list.items = Rc::new(items);
		list.marks = None;
		list.repick();
	}
	refill(app, sheet);
}

/// Toggles a folder open or closed.
fn toggle_folder(app: &mut Tern, sheet: Sheet, key: &str) {
	let Some(lists) = sheet.lists_mut(app) else {
		return;
	};
	lists.closed.toggle(key);
	relayout(app, sheet);
}

/// Switches every list between paths and a tree, persisting the choice.
pub fn set_tree(app: &mut Tern, tree: bool) {
	if app.session.settings.git.path_tree == tree {
		return;
	}
	app.session.settings.git.path_tree = tree;
	app.session.save_settings();
	app.render();
}

/// The path of the file `repo` has open from its `kind` list, when one is.
fn active(repo: &RepoSession, kind: &ListKind) -> Option<String> {
	let o = repo.open.as_ref()?;
	let same = match (&o.request.scope, kind) {
		(Scope::Commit(a), ListKind::Commit(b)) => a == b,
		(Scope::Range { oldest, newest }, ListKind::Range { oldest: o2, newest: n2 }) => {
			oldest == o2 && newest == n2
		},
		(Scope::Compare { base, tip }, ListKind::Compare { base: b2, tip: t2 }) => {
			base == b2 && tip == t2
		},
		(Scope::Staged, ListKind::Staged) | (Scope::Unstaged, ListKind::Unstaged) => true,
		_ => false,
	};
	same.then(|| o.request.path.clone())
}

/// The marks `kind`'s rows in `sheet` show now, but for the list's own
/// (its cursor and picks).
fn marks(app: &Tern, sheet: Sheet, kind: &ListKind) -> Marks {
	let Some(repo) = sheet.repo(app) else {
		return Marks::default();
	};
	let active = active(repo, kind);
	let checked = if *kind == ListKind::Unstaged {
		repo.checked.iter().cloned().collect()
	} else {
		Vec::new()
	};
	let (read, notes) = match sheet {
		Sheet::Block(id) if git::review::is(app, id) => {
			(git::review::reviewed(app, id, &kind.scope()), git::review::comment_counts(app, id))
		},
		_ => (Vec::new(), Vec::new()),
	};
	Marks { active, checked, cursor: None, read, notes, picks: Vec::new() }
}

/// Re-fills the mounted rows of each list of `sheet` whose marks or items
/// changed, and keeps the row stride at the sheet's zoom.
pub fn refill(app: &mut Tern, sheet: Sheet) {
	let _span = tracing::trace_span!("git_files_fill").entered();
	let count = sheet.lists(app).map_or_default(|l| l.all.len());
	let stride = stride(app);
	for i in 0..count {
		let Some((host, len, kind)) = sheet
			.lists(app)
			.and_then(|l| l.all.get(i))
			.map(|list| (list.host, list.items.len(), list.kind.clone()))
		else {
			return;
		};
		// Rows are `stride` px at the sheet's zoom (`--tn-zoom`).
		app.ui.set_uniform_items_css(host, len, stride);
		let Some(list) = sheet.lists(app).and_then(|l| l.all.get(i)) else {
			return;
		};
		let marks =
			Marks { cursor: list.cursor, picks: list.picks.clone(), ..marks(app, sheet, &kind) };
		if list.marks.as_ref() == Some(&marks) {
			continue;
		}
		let entries = Rc::clone(&list.entries);
		let items = Rc::clone(&list.items);
		let tree = app.session.settings.git.path_tree;
		for at in app.ui.mounted_items(host) {
			let (Some(slot), Some(item)) = (app.ui.item_element(host, at), items.get(at)) else {
				continue;
			};
			app.ui.clear_children(slot);
			mount_row(app, sheet, slot, &kind, &entries, item, at, &marks, tree);
		}
		if let Some(list) = sheet.lists_mut(app).and_then(|l| l.all.get_mut(i)) {
			list.marks = Some(marks);
		}
	}
}

/// Builds the (detached) slot of row `at` of `sheet`'s list at `host`.
fn mount_slot(app: &mut Tern, sheet: Sheet, host: NodeId, at: usize) -> NodeId {
	let slot = app.ui.create(Tag::Div);
	app.ui.add_class(slot, "ki-slot");
	app.ui.set_attr(slot, "id", format!("tree-{host:?}-{at}"));
	app.ui.set_attr(slot, "role", "option");
	let Some(list) = sheet
		.lists(app)
		.and_then(|l| l.all.iter().find(|l| l.host == host))
	else {
		return slot;
	};
	let (kind, entries, items) =
		(list.kind.clone(), Rc::clone(&list.entries), Rc::clone(&list.items));
	let marks = match &list.marks {
		Some(m) => m.clone(),
		None => Marks { cursor: list.cursor, picks: list.picks.clone(), ..marks(app, sheet, &kind) },
	};
	if let Some(item) = items.get(at) {
		let tree = app.session.settings.git.path_tree;
		mount_row(app, sheet, slot, &kind, &entries, item, at, &marks, tree);
	}
	slot
}

/// Mounts row `item` (at index `at`) into its slot `host`.
fn mount_row(
	app: &mut Tern,
	sheet: Sheet,
	host: NodeId,
	kind: &ListKind,
	entries: &Rc<Vec<Entry>>,
	item: &Item,
	at: usize,
	marks: &Marks,
	tree: bool,
) {
	if crate::view::phone::on(app) {
		phone_row(app, sheet, host, kind, entries, item, at, marks, tree);
		return;
	}
	// A review stages as it reads: its rows check nothing for Stage
	// selected, they mark files reviewed instead.
	let review = matches!(sheet, Sheet::Block(id) if git::review::is(app, id));
	let checks = *kind == ListKind::Unstaged && !review;
	// A run of picked rows wears one plate: each joins the picked rows
	// beside it.
	let picked = |at: usize| marks.picks.binary_search(&at).is_ok();
	let sel = picked(at);
	let (up, down) = (sel && at > 0 && picked(at - 1), sel && picked(at + 1));
	let selected = sel || (marks.picks.is_empty() && marks.cursor == Some(at));
	app.ui
		.set_attr(host, "aria-selected", if selected { "true" } else { "false" });
	match item {
		Item::Folder { key, path, label, depth, closed, count } => {
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-folder" class:closed={*closed} class:focus={marks.cursor == Some(at)}
					class:sel={sel} class:sel-up={up} class:sel-down={down} title={path.clone()}>
					<i:chev class="fchev"/>
					<i:folder class="fic"/>
					<span class="ki-name">{label.clone()}</span>
					<span class="ki-count">{count.to_string()}</span>
					<span ref=acts class="ki-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			let (k, list) = (key.clone(), kind.clone());
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
					let Some(mode) = click_mode(ev) else {
						return;
					};
					pick(app, sheet, &list, at, mode);
					if mode == SelectMode::Replace {
						toggle_folder(app, sheet, &k);
					}
				});
			let (p, all, list) = (path.clone(), Rc::clone(entries), kind.clone());
			app.ui
				.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
					if !asks_menu(ev) {
						return;
					}
					let (x, y) = (ev.x, ev.y);
					row_menu(app, sheet, &list, at, ev, |app, origin| {
						menus::folder(app, origin, &p, under(&all, &p), list.scope(), x, y);
					});
					ev.prevent();
					ev.stop();
				});
			if kind.wip() {
				row_actions(app, sheet, r.acts, kind, at, under(entries, path), false);
			}
		},
		Item::File { entry, depth } => {
			let e = &entries[*entry];
			let (dir, name) = fmt::split_path(&e.path);
			let dir = if tree { "" } else { dir };
			let change = e.change;
			let active = marks.active.as_deref() == Some(e.path.as_str());
			let checked = marks.checked.iter().any(|p| p == &e.path);
			let read = review && marks.read.iter().any(|p| p == &e.path);
			let notes = marks
				.notes
				.iter()
				.find(|(p, _)| p == &e.path)
				.map_or(0, |&(_, n)| n);
			let title = e
				.old_path
				.as_ref()
				.map_or_else(|| e.path.clone(), |old| format!("{old} → {}", e.path));
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-file" class:on={active} class:focus={marks.cursor == Some(at)} class:dim={change.is_none()}
					class:conflict={change == Some(Change::Conflicted)} class:read={read}
					class:sel={sel} class:sel-up={up} class:sel-down={down} title={title}>
					if checks {
						<button ref=cb class="ki-cb" class:on={checked} tabindex="-1" role="checkbox" aria-checked={if checked { "true" } else { "false" }} aria-label={tr!("git.changes_files.select_file")} title={tr!("git.changes_files.select_file_space")}><i:check/></button>
					}
					<span ref=st class="ki-st"/>
					<span class="ki-path">
						if !dir.is_empty() { <span class="ki-dir">{dir.to_owned()}</span> }
						<span class="ki-name">{name.to_owned()}</span>
						if let Some(old) = &e.old_path { <span class="ki-from">{format!("← {}", fmt::split_path(old).1)}</span> }
					</span>
					if notes > 0 {
						<span class="ki-notes" title={tr!("git.changes_files.count_plural_one_comment_other_comments", count = notes)}><i:message/>{notes.to_string()}</span>
					}
					<span ref=stat class="ki-stat"/>
					if review {
						<button ref=rv class="gr-rv" class:on={read} tabindex="-1" aria-pressed={if read { "true" } else { "false" }} aria-label={tr!("git.changes_files.reviewed")} title={tr!("git.changes_files.reviewed_v")}><i:check/></button>
					}
					<span ref=acts class="ki-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			// The Files pane's hover card shows the file on disk (none for a
			// deleted one) and names it, so the row has no tooltip.
			if sheet == Sheet::Changes {
				app.ui.remove_attr(r.root, "title");
				if change != Some(Change::Deleted) {
					app.ui.set_attr(r.root, "data-path", e.path.clone());
				}
			}
			match change {
				Some(c) => {
					app.ui.add_class(r.st, c.as_str());
					app.ui.set_text(r.st, c.marker());
					app.ui.set_attr(r.st, "title", c.label());
				},
				None => app.ui.add_class(r.st, "same"),
			}
			if e.stats && change.is_some() {
				if e.binary {
					ui!(&mut app.ui, r.stat => <span class="bin">{tr!("git.changes_files.bin")}</span>);
				} else {
					patch_view::diffstat(
						&mut app.ui,
						r.stat,
						Diffstat { added: e.adds as usize, removed: e.dels as usize },
						Zeros::Omit,
					);
				}
			}
			if let (Some(rv), Sheet::Block(id)) = (r.rv, sheet) {
				let (p, list) = (e.path.clone(), kind.clone());
				app.ui
					.on(rv, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						let paths = targets(app, sheet, &list, at, vec![p.clone()]);
						git::review::toggle_read(app, id, &paths);
					});
			}
			if let Some(cb) = r.cb {
				let (p, list) = (e.path.clone(), kind.clone());
				app.ui
					.on(cb, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						let paths = targets(app, sheet, &list, at, vec![p.clone()]);
						toggle_checks(app, sheet, &paths);
					});
			}
			if kind.wip() {
				row_actions(
					app,
					sheet,
					r.acts,
					kind,
					at,
					vec![e.path.clone()],
					change == Some(Change::Conflicted),
				);
			}
			let request = DiffRequest {
				path:       e.path.clone(),
				old_path:   e.old_path.clone(),
				scope:      kind.scope(),
				whitespace: Default::default(),
			};
			let how = if change.is_none() {
				OpenMode::File
			} else {
				OpenMode::Diff
			};
			let (row, list) = (r.root, kind.clone());
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
					let Some(mode) = click_mode(ev) else {
						return;
					};
					pick(app, sheet, &list, at, mode);
					if mode != SelectMode::Replace {
						return;
					}
					// Its hover card, when one shows, grows into the glimpse.
					if let Some(file) = hover_file(app, row) {
						crate::view::files::flyout::promote(app, &file);
					}
					open(app, sheet, request.clone(), how);
				});
			let (p, list) = (e.path.clone(), kind.clone());
			app.ui
				.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
					if asks_menu(ev) {
						let (x, y) = (ev.x, ev.y);
						row_menu(app, sheet, &list, at, ev, |app, origin| {
							menus::file(app, origin, &p, list.menu(), x, y);
						});
						ev.prevent();
						ev.stop();
					} else if ev.button == PointerButton::Primary {
						press_row(app, sheet, &list, at);
					}
				});
		},
	}
}

/// Whether press `ev` asks for a row's context menu: the secondary button,
/// or ⌃-click.
fn asks_menu(ev: &Event) -> bool {
	ev.button == PointerButton::Secondary
		|| (ev.button == PointerButton::Primary && ev.mods.secondary)
}

/// The paths of `entries` under folder `path`.
fn under(entries: &[Entry], path: &str) -> Vec<String> {
	let prefix = format!("{path}/");
	entries
		.iter()
		.filter(|e| e.path.starts_with(&prefix))
		.map(|e| e.path.clone())
		.collect()
}

/// Mounts row `item` the phone's way into its slot `host`: a finger's row
/// (the name over its directory, or one line in a tree) with its trailing
/// stage or unstage button, its swipes and its long press (the file's
/// sheet).
#[expect(clippy::too_many_arguments, reason = "one row's rendering inputs")]
fn phone_row(
	app: &mut Tern,
	sheet: Sheet,
	host: NodeId,
	kind: &ListKind,
	entries: &Rc<Vec<Entry>>,
	item: &Item,
	at: usize,
	marks: &Marks,
	tree: bool,
) {
	match item {
		Item::Folder { key, path, label, depth, closed, count } => {
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-folder kp-row kp-one tp-press" class:closed={*closed} class:focus={marks.cursor == Some(at)} title={path.clone()}
					aria-expanded={if *closed { "false" } else { "true" }}>
					<i:chev class="fchev"/>
					<i:folder class="fic"/>
					<span class="ki-name">{label.clone()}</span>
					<span class="ki-count">{tr!("git.changes_files.count_plural_one_file_other_files", count = *count)}</span>
					<span ref=acts class="kp-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			let k = key.clone();
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
					toggle_folder(app, sheet, &k);
				});
			if kind.wip() {
				let paths = under(entries, path);
				stage_button(app, sheet, r.acts, kind, label, paths, false);
			}
		},
		Item::File { entry, depth } => {
			let e = &entries[*entry];
			let (dir, name) = fmt::split_path(&e.path);
			let change = e.change;
			let conflict = change == Some(Change::Conflicted);
			let active = marks.active.as_deref() == Some(e.path.as_str());
			let r = ui!(&mut app.ui, host =>
				<div class="ki-row ki-file kp-row tp-press" class:kp-one={tree} class:on={active} class:focus={marks.cursor == Some(at)}
					class:dim={change.is_none()} class:conflict={conflict}>
					<span ref=st class="ki-st"/>
					<span class="kp-txt">
						<span class="kp-l1">
							<span class="ki-name">{name.to_owned()}</span>
							if let Some(old) = &e.old_path { <span class="ki-from">{format!("← {}", fmt::split_path(old).1)}</span> }
							<span ref=stat class="ki-stat"/>
						</span>
						if !tree && !dir.is_empty() { <span class="kp-dir">{dir.to_owned()}</span> }
					</span>
					<span ref=acts class="kp-acts"/>
				</div>
			);
			indent(app, r.root, *depth, tree);
			app.ui.set_attr(r.root, "aria-label", e.path.clone());
			match change {
				Some(c) => {
					app.ui.add_class(r.st, c.as_str());
					app.ui.set_text(r.st, c.marker());
					app.ui.set_attr(r.st, "title", c.label());
				},
				None => app.ui.add_class(r.st, "same"),
			}
			if e.stats && change.is_some() {
				if e.binary {
					ui!(&mut app.ui, r.stat => <span class="bin">{tr!("git.changes_files.bin")}</span>);
				} else {
					patch_view::diffstat(
						&mut app.ui,
						r.stat,
						Diffstat { added: e.adds as usize, removed: e.dels as usize },
						Zeros::Omit,
					);
				}
			}
			if kind.wip() {
				stage_button(app, sheet, r.acts, kind, name, vec![e.path.clone()], conflict);
				super::swipe::attach(app, sheet, r.root, kind, &e.path, conflict);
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
			let row = r.root;
			app.ui
				.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
					if super::swipe::swallow(app, row) {
						return;
					}
					open(app, sheet, request.clone(), mode);
				});
			let (p, scope, list) = (e.path.clone(), kind.menu(), kind.clone());
			app.ui
				.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
					if ev.button == PointerButton::Secondary {
						// A long press: the file's sheet (a commit's files keep the
						// menu).
						ev.prevent();
						ev.stop();
						touch::haptic(app, Haptic::Medium);
						if list.wip() {
							super::sheets::file(app, sheet, &list, &p);
						} else if let Some(origin) = sheet.origin(app) {
							menus::file(app, &origin, &p, scope.clone(), ev.x, ev.y);
						}
					} else if ev.button == PointerButton::Primary {
						press_row(app, sheet, &list, at);
					}
				});
		},
	}
}

/// The trailing 44 px button of a phone row for `paths` (a file, or a
/// folder's files) named `name`: + stages (✓ marks a conflict resolved), −
/// unstages, with a light impact.
fn stage_button(
	app: &mut Tern,
	sheet: Sheet,
	acts: NodeId,
	kind: &ListKind,
	name: &str,
	paths: Vec<String>,
	conflict: bool,
) {
	let staged = *kind == ListKind::Staged;
	let label = if staged {
		tr!("git.changes_files.unstage_name", name = name)
	} else if conflict {
		tr!("git.changes_files.mark_name_resolved", name = name)
	} else {
		tr!("git.changes_files.stage_name", name = name)
	};
	let b = ui!(&mut app.ui, acts =>
		<button class="kp-stage tp-press tp-btn" class:un={staged} tabindex="-1" aria-label={label.clone()} title={label}
			on:click={move |app: &mut Tern, ev| {
				ev.stop();
				if let Some(origin) = sheet.origin(app) {
					let op = if staged { Op::Unstage(paths.clone()) } else { Op::Stage(paths.clone()) };
					git::run(app, &origin, op);
				}
				touch::haptic(app, Haptic::Light);
				app.render();
			}}/>
	)
	.root;
	let icon = if staged {
		Icon::Minus
	} else if conflict {
		Icon::Check
	} else {
		Icon::Plus
	};
	ui!(&mut app.ui, b => <span class="kp-sc">{icon}</span>);
}

/// Opens `request` of the sheet's repository in a git block's diff
/// surface. In a block on it, its own (closed instead when it already
/// shows it). From the Changes tab or a linked worktree's sheet in another
/// repository's block: the tab's git block on that repository, else the
/// one glimpsed over the tab ([`glimpsed`]), else a new one glimpsed there,
/// which shows the diff alone; the working tree selected, so no commit's
/// inspector stays beside it.
fn open(app: &mut Tern, sheet: Sheet, request: DiffRequest, mode: OpenMode) {
	let Some(root) = sheet.root(app) else {
		return;
	};
	let own = matches!(sheet, Sheet::Block(id) if git::root(app, id).as_ref() == Some(&root));
	if !own {
		if git::block_for(app, &root)
			.or_else(|| glimpsed(app, &root))
			.is_none()
		{
			// Presses on the sheet show another file in the glimpse.
			let from = match sheet {
				Sheet::Changes => Some(app.tree.root),
				Sheet::Block(id) => app.stage.pane_root(id),
			};
			if let Some(from) = from {
				crate::view::glimpse::set_invoker(app, from);
			}
			app.session
				.new_git(root.clone(), crate::view::file::Where::Glimpse);
		}
		app.session.repos.with(&root, |repo, _| repo.select_wip());
	}
	// The file already open in this block: a second click closes it, back
	// to the commit list (a review keeps its diff).
	let shown = own
		&& !matches!(sheet, Sheet::Block(id) if git::review::is(app, id))
		&& app
			.session
			.repos
			.get(&root)
			.and_then(|r| r.open.as_ref())
			.is_some_and(|o| o.request.path == request.path && o.request.scope == request.scope);
	if shown {
		app.session.repos.with(&root, |repo, _| repo.close_file());
		app.render();
		return;
	}
	app.session
		.repos
		.with(&root, |repo, _| repo.open_file(request, mode));
	// A review's keys read the diff.
	if let Sheet::Block(id) = sheet
		&& git::review::is(app, id)
	{
		git::diff::focus(app, id);
	}
	app.render();
}

/// The active tab's glimpse when it is a git block on `root` other than a
/// review: where [`open`] shows the diffs of a sheet on `root` that has no
/// git block in the tab.
fn glimpsed(app: &Tern, root: &Place) -> Option<u64> {
	let id = app.session.glimpse()?.pane;
	(git::root(app, id).as_ref() == Some(root) && !git::review::is(app, id)).then_some(id)
}

/// The working-tree file Changes tab row element `row` (`.ki-file`) shows,
/// for the Files pane's hover card; `None` for other rows and deleted
/// files.
pub fn hover_file(app: &Tern, row: NodeId) -> Option<crate::session::file::FileRef> {
	let rel = app.ui.attr(row, "data-path")?.text()?.into_owned();
	let root = Sheet::Changes.root(app)?;
	let path = stencil_files::proto::join(&root.root, rel.as_bytes());
	Some(crate::session::file::FileRef { host: root.host, path })
}

/// Indents a tree row by `depth`.
fn indent(app: &mut Tern, row: NodeId, depth: u16, tree: bool) {
	if tree {
		app.ui
			.style(row)
			.set(P::PaddingLeft, 10.0 + f32::from(depth) * INDENT);
	}
}

/// The hover actions of working-tree row `at` (a file or folder) for its
/// `paths`, or every picked file's while it is among several picked
/// ([`targets`]): Stage + discard (unstaged; "Mark resolved" for
/// conflicts) or Unstage.
fn row_actions(
	app: &mut Tern,
	sheet: Sheet,
	acts: NodeId,
	kind: &ListKind,
	at: usize,
	paths: Vec<String>,
	conflict: bool,
) {
	let ui = &mut app.ui;
	if *kind == ListKind::Staged {
		let list = kind.clone();
		ui!(ui, acts =>
			<button class="ki-act" tabindex="-1" title={tr!("git.changes_files.unstage_u")} on:click={move |app: &mut Tern, ev| {
				ev.stop();
				let paths = targets(app, sheet, &list, at, paths.clone());
				if let Some(origin) = sheet.origin(app) {
					git::run(app, &origin, Op::Unstage(paths));
				}
				app.render();
			}}><i:minus/>{tr!("git.changes_files.unstage")}</button>
		);
		return;
	}
	let (discard, list) = (paths.clone(), kind.clone());
	ui!(ui, acts =>
		<button class="ki-act icon" tabindex="-1" title={tr!("git.changes_files.discard_changes")} aria-label={tr!("git.changes_files.discard_changes_2")} on:click={move |app: &mut Tern, ev| {
			ev.stop();
			let paths = targets(app, sheet, &list, at, discard.clone());
			if let Some(origin) = sheet.origin(app) {
				super::confirm_discard(app, &origin, &paths);
			}
		}}><i:revert/></button>
	);
	let label = if conflict {
		tr!("git.changes_files.resolve")
	} else {
		tr!("git.changes_files.stage")
	};
	let title = if conflict {
		tr!("git.changes_files.mark_resolved_stage_s")
	} else {
		tr!("git.changes_files.stage_s")
	};
	let list = kind.clone();
	ui!(ui, acts =>
		<button class="ki-act" tabindex="-1" title={title} on:click={move |app: &mut Tern, ev| {
			ev.stop();
			let paths = targets(app, sheet, &list, at, paths.clone());
			if let Some(origin) = sheet.origin(app) {
				git::run(app, &origin, Op::Stage(paths));
			}
			app.render();
		}}><i:plus/>{label}</button>
	);
}

/// The Path / Tree segmented toggle (`compact`: icons only).
pub fn mount_mode(app: &mut Tern, parent: NodeId, compact: bool) {
	let tree = app.session.settings.git.path_tree;
	let seg = Segmented::default()
		.icon_option("path", Icon::List, tr!("git.changes_files.paths"))
		.icon_option("tree", Icon::Tree, tr!("git.changes_files.folder_tree"))
		.value(if tree { "tree" } else { "path" })
		.on_change(|app: &mut Tern, value| set_tree(app, value == "tree"))
		.mount(&mut app.ui, parent);
	app.ui.add_class(seg.root, "ki-seg");
	app.ui.toggle_class(seg.root, "compact", compact);
	app.ui
		.set_attr(seg.root, "aria-label", tr!("git.changes_files.file_list_layout"));
	if !compact {
		let buttons = app.ui.children(seg.root).to_vec();
		app.ui
			.append_text(buttons[1], &tr!("git.changes_files.path"));
		app.ui
			.append_text(buttons[2], &tr!("git.changes_files.tree"));
	}
}

/// A working-tree list whose counts each show their kind of change alone
/// in it ([`RepoSession::toggle_only`]).
pub struct Pick {
	/// The repository.
	pub root:  Place,
	/// The list: [`Scope::Unstaged`] or [`Scope::Staged`].
	pub scope: Scope,
	/// The kind it shows alone now.
	pub only:  Option<Change>,
}

/// Mounts the colored `3 modified · 1 added` counts (and line totals when
/// known) into `parent`; with `pick` and more than one kind, each count
/// is a toggle showing its kind alone in that list.
pub fn mount_counts(app: &mut Tern, parent: NodeId, entries: &[Entry], pick: Option<&Pick>) {
	let ui = &mut app.ui;
	let counts = counts(entries);
	if counts.is_empty() {
		ui!(ui, parent => <span class="ki-none">{tr!("git.changes_files.no_changes")}</span>);
	}
	let pick = pick.filter(|_| counts.len() > 1);
	for (i, &(change, n)) in counts.iter().enumerate() {
		if i > 0 {
			ui!(ui, parent => <span class="sep">"·"</span>);
		}
		let label = change.label();
		let (count, kind) = (n.to_string(), format!(" {label}"));
		let root = match pick {
			Some(p) => {
				let on = p.only == Some(change);
				let title = if on {
					tr!("git.changes_files.show_all_files").into_owned()
				} else {
					tr!("git.changes_files.show_only_label_files", label = &label)
				};
				let (root, scope) = (p.root.clone(), p.scope.clone());
				ui!(ui, parent =>
					<button class="ki-kind" class:on={on} aria-pressed={if on { "true" } else { "false" }} title={title}
						on:click={move |app: &mut Tern, _| {
							app.session.repos.with(&root, |repo, _| repo.toggle_only(&scope, change));
							touch::haptic(app, Haptic::Selection);
							app.render();
						}}><b>{count}</b>{kind}</button>
				)
				.root
			},
			None => ui!(ui, parent => <span class="ki-kind"><b>{count}</b>{kind}</span>).root,
		};
		ui.add_class(root, change.as_str());
	}
	let changed = entries.iter().filter(|e| e.change.is_some());
	let stat = changed.fold(Diffstat::default(), |mut stat, e| {
		stat.added += e.adds as usize;
		stat.removed += e.dels as usize;
		stat
	});
	if entries.iter().any(|e| e.stats) && (stat.added > 0 || stat.removed > 0) {
		let lines = ui!(ui, parent => <span class="ki-lines"/>).root;
		patch_view::diffstat(ui, lines, stat, Zeros::Show);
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
		let items = flatten(&entries, false, "c:", &Keys::default(), "");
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
			entry("crates/tern/src/view/inspector.rs"),
			entry("crates/tern/src/view/graph.rs"),
			entry("crates/tern/styles/inspector.css"),
			entry("Cargo.toml"),
			entry("docs/guide/intro.md"),
		];
		let items = flatten(&entries, true, "c:", &Keys::default(), "");
		assert_eq!(labels(&items, &entries), [
			"crates/tern/ (3)",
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
		let closed = Keys::from_iter([String::from("u:a/b")]);
		let items = flatten(&entries, true, "u:", &closed, "");
		assert_eq!(labels(&items, &entries), ["a/ (3)", "  b/ (2) +", "  x.rs", "c.rs"]);
		// Another list's prefix does not collapse it.
		let items = flatten(&entries, true, "s:", &closed, "");
		assert_eq!(items.len(), 6);
	}

	#[test]
	fn the_filter_keeps_matching_paths_in_either_layout() {
		let entries =
			vec![entry("crates/acpchat/src/a.rs"), entry("crates/app/b.rs"), entry("Cargo.toml")];
		let flat = flatten(&entries, false, "u:", &Keys::default(), " ACP ");
		assert_eq!(labels(&flat, &entries), ["a.rs"]);
		let tree = flatten(&entries, true, "u:", &Keys::default(), "acp");
		assert_eq!(labels(&tree, &entries), ["crates/acpchat/src/ (1)", "  a.rs"]);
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
