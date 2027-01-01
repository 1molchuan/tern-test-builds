//! The changes sheet's rows: the changed files by where they changed, as
//! paths or as a folder tree whose folders with a single folder in them
//! share a row (`deep/nested`).

use std::collections::BTreeMap;

use stencil_git::{
	model::{Change, Oid, Scope, Snapshot, WorkingFile},
	repo::RepoSession,
};
use stencil_hash::HashSet;

/// Where a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
	/// The worktree against the index.
	Unstaged,
	/// The index against `HEAD`.
	Staged,
	/// A commit: the one picked, or the last while the working tree is clean.
	Commit,
}

impl Area {
	/// Its name in node keys and act names.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Unstaged => "unstaged",
			Self::Staged => "staged",
			Self::Commit => "commit",
		}
	}

	/// The trees its diffs compare; `commit` is the one shown.
	pub fn scope(self, commit: &Oid) -> Scope {
		match self {
			Self::Unstaged => Scope::Unstaged,
			Self::Staged => Scope::Staged,
			Self::Commit => Scope::Commit(commit.clone()),
		}
	}
}

/// A changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
	/// Where it changed.
	pub area:     Area,
	/// Its path in the repository.
	pub path:     String,
	/// Where it was before a rename or copy.
	pub old_path: Option<String>,
	/// How it changed.
	pub change:   Change,
	/// Its added and removed lines, where known.
	pub stat:     Option<(u32, u32)>,
}

/// What a row stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
	/// A section's head.
	Head(Area),
	/// A folder of a section.
	Folder(Area, String),
	/// A file.
	File(Area, String),
}

impl Row {
	/// The section it is in.
	pub const fn area(&self) -> Area {
		match self {
			Self::Head(area) | Self::Folder(area, _) | Self::File(area, _) => *area,
		}
	}

	/// Its node key: paths hold characters keys can't.
	pub fn key(&self) -> String {
		let (kind, path) = match self {
			Self::Head(_) => ("head", ""),
			Self::Folder(_, path) => ("folder", path.as_str()),
			Self::File(_, path) => ("file", path.as_str()),
		};
		let name = format!("{kind}\0{}\0{path}", self.area().id());
		format!("{:x}", stencil_hash::stable_hash(name.as_bytes()))
	}
}

/// A row as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
	/// What it stands for.
	pub row:    Row,
	/// Its text: a folder's name, or a file's name in a tree and its path in
	/// a list of paths.
	pub label:  String,
	/// How many folders it is in.
	pub depth:  usize,
	/// Its files are folded away (heads and folders).
	pub folded: bool,
	/// The file, in [`Lists::files`].
	pub file:   Option<usize>,
}

/// The changed files and the rows showing them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lists {
	/// Every changed file, by section, each by path.
	pub files: Vec<File>,
	/// The rows, top to bottom, folded ones left out.
	pub rows:  Vec<Shown>,
	/// The files in the order the rows have them with nothing folded, for
	/// stepping from one to the next.
	order:     Vec<Row>,
}

impl Lists {
	/// What the working tree of `repo` has changed, or what `commit` did, as a
	/// `tree` or as paths, without what `folded` holds.
	pub fn of(repo: &RepoSession, commit: Option<&Oid>, tree: bool, folded: &HashSet<Row>) -> Self {
		Self::with(files(repo, commit), tree, folded)
	}

	/// The rows of `files`.
	fn with(files: Vec<File>, tree: bool, folded: &HashSet<Row>) -> Self {
		let areas: &[Area] = if files.iter().any(|file| file.area == Area::Commit) {
			&[Area::Commit]
		} else {
			&[Area::Unstaged, Area::Staged]
		};
		let mut rows = Vec::new();
		let mut order = Vec::new();
		for &area in areas {
			let mut open = Vec::new();
			section(&files, area, tree, &HashSet::default(), &mut open);
			order.extend(
				open
					.into_iter()
					.filter(|shown| shown.file.is_some())
					.map(|shown| shown.row),
			);
			let head = Row::Head(area);
			let shut = folded.contains(&head);
			if area != Area::Commit {
				rows.push(Shown {
					row:    head,
					label:  String::new(),
					depth:  0,
					folded: shut,
					file:   None,
				});
			}
			if !shut {
				section(&files, area, tree, folded, &mut rows);
			}
		}
		Self { files, rows, order }
	}

	/// Where `row` is shown.
	pub fn position(&self, row: &Row) -> Option<usize> {
		self.rows.iter().position(|shown| shown.row == *row)
	}

	/// The file `row` stands for.
	pub fn file(&self, row: &Row) -> Option<&File> {
		let Row::File(area, path) = row else {
			return None;
		};
		self
			.files
			.iter()
			.find(|file| file.area == *area && file.path == *path)
	}

	/// The files `row` stands for: a file, a folder's, or a section's.
	pub fn under(&self, row: &Row) -> Vec<&File> {
		let within = |file: &&File| match row {
			Row::Head(area) => file.area == *area,
			Row::File(area, path) => file.area == *area && file.path == *path,
			Row::Folder(area, folder) => {
				file.area == *area
					&& file
						.path
						.strip_prefix(folder.as_str())
						.is_some_and(|rest| rest.starts_with('/'))
			},
		};
		self.files.iter().filter(within).collect()
	}

	/// How many files changed in `area`.
	pub fn count(&self, area: Area) -> usize {
		self.files.iter().filter(|file| file.area == area).count()
	}

	/// The file after (`forward`) or before the one of `row`, folded or not.
	pub fn next_file(&self, row: &Row, forward: bool) -> Option<Row> {
		let at = self.order.iter().position(|other| other == row);
		let next = match (at, forward) {
			(Some(at), true) => at + 1,
			(Some(at), false) => at.checked_sub(1)?,
			(None, _) => 0,
		};
		self.order.get(next).cloned()
	}

	/// The row to go to from `gone`, which was shown at `at` and is no more:
	/// the file now there or after it in the section, else the last before,
	/// else the first file, else the first row.
	pub fn near(&self, gone: &Row, at: usize) -> Option<Row> {
		let own = |shown: &&Shown| shown.file.is_some() && shown.row.area() == gone.area();
		let at = at.min(self.rows.len());
		self.rows[at..]
			.iter()
			.find(own)
			.or_else(|| self.rows[..at].iter().rfind(own))
			.or_else(|| self.rows.iter().find(|shown| shown.file.is_some()))
			.or_else(|| self.rows.first())
			.map(|shown| shown.row.clone())
	}
}

/// Where the commits `HEAD` holds are in the graph of `snap`, newest first.
/// The graph has every branch's.
pub fn history(snap: &Snapshot) -> Vec<usize> {
	let mut wanted: HashSet<&str> = snap.head.oid().into_iter().collect();
	// Children come before their parents.
	let held = snap.commits.iter().enumerate().filter(|(_, commit)| {
		let held = wanted.remove(commit.id.as_str());
		if held {
			wanted.extend(commit.parents.iter().map(String::as_str));
		}
		held
	});
	held.map(|(at, _)| at).collect()
}

/// The files the working tree of `repo` has changed, or `commit` did.
fn files(repo: &RepoSession, commit: Option<&Oid>) -> Vec<File> {
	let working = &repo.snap.working;
	if let Some(commit) = commit {
		let detail = repo.detail.as_ref().filter(|detail| detail.id == *commit);
		return detail.map_or_default(|detail| {
			let mut files: Vec<File> = detail
				.files
				.iter()
				.map(|file| File {
					area:     Area::Commit,
					path:     file.path.clone(),
					old_path: file.old_path.clone(),
					change:   file.change,
					stat:     (!file.binary).then_some((file.adds, file.dels)),
				})
				.collect();
			files.sort_by(|a, b| a.path.cmp(&b.path));
			files
		});
	}
	let of = |area: Area| {
		working.files.iter().filter_map(move |file: &WorkingFile| {
			let (change, stat) = match area {
				Area::Unstaged => (file.unstaged?, file.unstaged_stat),
				// A conflict is one thing to resolve, listed once.
				_ => (file.staged.filter(|change| *change != Change::Conflicted)?, file.staged_stat),
			};
			let old_path = file.old_path.clone().filter(|_| area == Area::Staged);
			Some(File { area, path: file.path.clone(), old_path, change, stat })
		})
	};
	of(Area::Unstaged).chain(of(Area::Staged)).collect()
}

/// A folder while the tree is built.
#[derive(Default)]
struct Folder<'a> {
	folders: BTreeMap<&'a str, Self>,
	/// Its files: the name and the place in [`Lists::files`].
	files:   Vec<(&'a str, usize)>,
}

/// Appends the rows of `area`'s files, without what `folded` holds.
fn section(files: &[File], area: Area, tree: bool, folded: &HashSet<Row>, out: &mut Vec<Shown>) {
	let own = files
		.iter()
		.enumerate()
		.filter(|(_, file)| file.area == area);
	if !tree {
		out.extend(own.map(|(at, file)| Shown {
			row:    Row::File(area, file.path.clone()),
			label:  file.path.clone(),
			depth:  0,
			folded: false,
			file:   Some(at),
		}));
		return;
	}
	let mut root = Folder::default();
	for (at, file) in own {
		let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
		let mut into = &mut root;
		for part in folder.split('/').filter(|part| !part.is_empty()) {
			into = into.folders.entry(part).or_default();
		}
		into.files.push((name, at));
	}
	walk(&root, "", 0, &mut |row, label, depth, file| {
		let row = match file {
			Some(at) => Row::File(area, files[at].path.clone()),
			None => Row::Folder(area, row.to_owned()),
		};
		let shut = folded.contains(&row);
		out.push(Shown { row, label: label.to_owned(), depth, folded: shut, file });
		!shut
	});
}

/// What [`walk`] calls: a path, what to show of it, its depth and a file's
/// place; whether to go into a folder.
type Visit<'a> = dyn FnMut(&str, &str, usize, Option<usize>) -> bool + 'a;

/// Visits the folders of `folder` (at `prefix`), then its files.
fn walk(folder: &Folder<'_>, prefix: &str, depth: usize, visit: &mut Visit<'_>) {
	for (name, child) in &folder.folders {
		let (mut child, mut label) = (child, (*name).to_owned());
		while child.files.is_empty()
			&& child.folders.len() == 1
			&& let Some((name, only)) = child.folders.first_key_value()
		{
			label = format!("{label}/{name}");
			child = only;
		}
		let path = format!("{prefix}{label}");
		if visit(&path, &label, depth, None) {
			walk(child, &format!("{path}/"), depth + 1, visit);
		}
	}
	for (name, at) in &folder.files {
		visit("", name, depth, Some(*at));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn file(area: Area, path: &str) -> File {
		File { area, path: path.to_owned(), old_path: None, change: Change::Modified, stat: None }
	}

	fn labels(lists: &Lists) -> Vec<(usize, &str)> {
		lists
			.rows
			.iter()
			.map(|shown| (shown.depth, shown.label.as_str()))
			.collect()
	}

	#[test]
	fn a_tree_joins_lone_folders_and_folds_them() {
		let files = vec![
			file(Area::Unstaged, "app/view/deep/a.rs"),
			file(Area::Unstaged, "app/view/deep/b.rs"),
			file(Area::Unstaged, "app/main.rs"),
			file(Area::Unstaged, "README.md"),
			file(Area::Staged, "app/main.rs"),
		];
		let lists = Lists::with(files.clone(), true, &HashSet::default());
		assert_eq!(labels(&lists), [
			(0, ""),
			(0, "app"),
			(1, "view/deep"),
			(2, "a.rs"),
			(2, "b.rs"),
			(1, "main.rs"),
			(0, "README.md"),
			(0, ""),
			(0, "app"),
			(1, "main.rs"),
		]);
		let deep = Row::Folder(Area::Unstaged, "app/view/deep".to_owned());
		assert_eq!(lists.under(&deep).len(), 2);
		let folded = Lists::with(files, true, &HashSet::from_iter([deep]));
		assert_eq!(folded.rows.len(), lists.rows.len() - 2);
		// Stepping goes through folded files all the same.
		let main = Row::File(Area::Unstaged, "app/main.rs".to_owned());
		let b = Row::File(Area::Unstaged, "app/view/deep/b.rs".to_owned());
		assert_eq!(folded.next_file(&main, false), Some(b));
	}

	#[test]
	fn a_file_that_left_its_section_gives_way_to_the_next_there() {
		let paths = |names: &[&str]| {
			let files = names
				.iter()
				.map(|name| file(Area::Unstaged, name))
				.chain([file(Area::Staged, "z")])
				.collect();
			Lists::with(files, false, &HashSet::default())
		};
		let row = |area, name: &str| Some(Row::File(area, name.to_owned()));
		let before = paths(&["a", "b", "c"]);
		let near = |gone: &str, now: &[&str]| {
			let gone = Row::File(Area::Unstaged, gone.to_owned());
			let at = before.position(&gone).expect("shown before");
			paths(now).near(&gone, at)
		};
		assert_eq!(near("b", &["a", "c"]), row(Area::Unstaged, "c"));
		assert_eq!(near("c", &["a", "b"]), row(Area::Unstaged, "b"));
		assert_eq!(near("a", &[]), row(Area::Staged, "z"));
	}
}
