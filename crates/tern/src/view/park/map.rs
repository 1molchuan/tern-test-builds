//! The edit map: which folders the parked panes' agents changed, and the
//! files two of them changed.
//!
//! [`map`] puts every changed file ([`Edit`]) under the checkout it is in and
//! names folders deep enough to tell the agents' work apart, as many as the
//! hand has room for. A checkout's files start as one folder; a folder
//! narrows to the directory all its files share, and the one with the most
//! changed lines splits into that directory's subfolders while the row has
//! room (the largest of them when it has room for some: the rest stay
//! together). A file two panes changed is a [`Clash`]: one path, so one
//! checkout.

use std::path::{Path, PathBuf};

use super::digest::Edit;

/// How many directories under a checkout a folder names at most.
const DEEPEST: usize = 5;

/// One pane's edits, and where it works.
#[derive(Clone, Copy, Debug)]
pub(super) struct Touch<'a> {
	/// The pane.
	pub pane:  u64,
	/// Its checkout's root; outside one, its directory.
	pub root:  &'a Path,
	/// The files it changed.
	pub edits: &'a [Edit],
}

/// A pane's share of a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Share {
	/// The pane.
	pub pane:  u64,
	/// Lines it added and removed there.
	pub lines: u32,
}

/// A folder of the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
	/// The checkout it is in.
	pub root:     PathBuf,
	/// Its path under the root, a `/` after each directory; empty: the
	/// root itself.
	pub dir:      String,
	/// Lines added in it.
	pub added:    u32,
	/// Lines removed in it.
	pub removed:  u32,
	/// How many files changed in it.
	pub files:    usize,
	/// Who changed it, most lines first.
	pub shares:   Vec<Share>,
	/// The panes that changed a file here that another pane changed too
	/// (none: no clash).
	pub clashing: Vec<u64>,
	/// How many subfolders it stands for, when the row had no room for
	/// each (0: only itself).
	pub others:   usize,
}

impl Folder {
	/// Lines changed in it.
	pub const fn lines(&self) -> u32 {
		self.added + self.removed
	}
}

/// A file two or more panes changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Clash {
	/// The checkout it is in.
	pub root:   PathBuf,
	/// Its path under the root.
	pub file:   String,
	/// The folder it is in, among the map's.
	pub folder: usize,
	/// Who changed it: the pane, lines added and removed.
	pub by:     Vec<(u64, u32, u32)>,
}

/// The folders the panes changed and the files they clash on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Map {
	/// The folders, most changed lines first.
	pub folders: Vec<Folder>,
	/// The clashes, most changed lines first.
	pub clashes: Vec<Clash>,
}

impl Map {
	/// Whether its folders are in more than one checkout: each then says
	/// which.
	pub fn mixed(&self) -> bool {
		let mut roots = self.folders.iter().map(|folder| &folder.root);
		roots
			.next()
			.is_some_and(|first| roots.any(|root| root != first))
	}
}

/// A changed file.
struct File {
	/// Its checkout, among the roots.
	root: usize,
	/// The directories it is in, under its root.
	dirs: Vec<String>,
	/// Its name.
	name: String,
	/// Who changed it: the pane, lines added and removed.
	by:   Vec<(u64, u32, u32)>,
}

impl File {
	fn lines(&self) -> u32 {
		self.by.iter().map(|&(_, a, r)| a + r).sum()
	}
}

/// Files taken as one folder.
struct Bucket {
	/// Their checkout.
	root:   usize,
	/// How many of their directories the folder names.
	depth:  usize,
	/// The files.
	files:  Vec<usize>,
	/// It splits no further: files right in its directory, or the
	/// subfolders a split had no room for.
	whole:  bool,
	/// How many subfolders it stands for ([`Folder::others`]).
	others: usize,
}

impl Bucket {
	fn lines(&self, files: &[File]) -> u32 {
		self.files.iter().map(|&f| files[f].lines()).sum()
	}

	/// Names the directory all its files share.
	fn narrowed(mut self, files: &[File]) -> Self {
		while !self.whole && self.depth < DEEPEST {
			let mut next = self.files.iter().map(|&f| files[f].dirs.get(self.depth));
			let Some(Some(first)) = next.next() else {
				break;
			};
			if !next.all(|dir| dir == Some(first)) {
				break;
			}
			self.depth += 1;
		}
		self
	}

	/// Its subfolders, most changed lines first: one for each directory
	/// under its own, and one for the files right in it. A folder that does
	/// not split is its only part.
	fn parts(&self, files: &[File]) -> Vec<Self> {
		if self.whole || self.depth >= DEEPEST {
			return Vec::new();
		}
		let mut parts: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
		for &f in &self.files {
			let dir = files[f].dirs.get(self.depth).map(String::as_str);
			match parts.iter_mut().find(|(d, _)| *d == dir) {
				Some((_, held)) => held.push(f),
				None => parts.push((dir, vec![f])),
			}
		}
		let mut parts: Vec<Self> = parts
			.into_iter()
			.map(|(dir, held)| {
				let part = Self {
					root:   self.root,
					depth:  self.depth + usize::from(dir.is_some()),
					files:  held,
					whole:  dir.is_none(),
					others: 0,
				};
				part.narrowed(files)
			})
			.collect();
		parts.sort_by_key(|part| std::cmp::Reverse(part.lines(files)));
		parts
	}
}

/// The map of `touches`, in at most `most` folders.
pub(super) fn map(touches: &[Touch<'_>], most: usize) -> Map {
	let (roots, files) = gather(touches);
	if files.is_empty() || most == 0 {
		return Map::default();
	}
	let mut buckets: Vec<Bucket> = (0..roots.len())
		.map(|root| {
			let held = (0..files.len())
				.filter(|&f| files[f].root == root)
				.collect();
			Bucket { root, depth: 0, files: held, whole: false, others: 0 }.narrowed(&files)
		})
		.collect();
	// The folder with the most changed lines splits while there is room for
	// two of its parts.
	loop {
		let room = (most + 1).saturating_sub(buckets.len());
		let split = buckets
			.iter()
			.enumerate()
			.map(|(at, bucket)| (at, bucket.lines(&files), bucket.parts(&files)))
			.filter(|(_, _, parts)| parts.len() > 1 && room > 1)
			.max_by_key(|&(at, lines, _)| (lines, std::cmp::Reverse(at)));
		let Some((at, _, mut parts)) = split else {
			break;
		};
		if parts.len() > room {
			// The largest get a folder each; the rest stay together.
			let rest = parts.split_off(room - 1);
			let held = rest.iter().flat_map(|part| part.files.iter().copied());
			parts.push(Bucket {
				root:   buckets[at].root,
				depth:  buckets[at].depth,
				files:  held.collect(),
				whole:  true,
				others: rest.len(),
			});
		}
		buckets.splice(at..=at, parts);
	}
	buckets.sort_by_key(|bucket| std::cmp::Reverse(bucket.lines(&files)));
	let folders = buckets
		.iter()
		.map(|bucket| folder(bucket, &roots, &files))
		.collect();
	let mut clashes: Vec<(u32, Clash)> = files
		.iter()
		.enumerate()
		.filter(|(_, file)| file.by.len() > 1)
		.map(|(f, file)| {
			let mut path = file.dirs.join("/");
			if !path.is_empty() {
				path.push('/');
			}
			path.push_str(&file.name);
			let folder = buckets
				.iter()
				.position(|bucket| bucket.files.contains(&f))
				.unwrap_or_default();
			let root = roots[file.root].clone();
			(file.lines(), Clash { root, file: path, folder, by: file.by.clone() })
		})
		.collect();
	clashes.sort_by_key(|&(lines, _)| std::cmp::Reverse(lines));
	Map { folders, clashes: clashes.into_iter().map(|(_, clash)| clash).collect() }
}

/// Every file of `touches` once, with who changed it, under the deepest
/// root that holds it (a file outside every root: under its own directory).
fn gather(touches: &[Touch<'_>]) -> (Vec<PathBuf>, Vec<File>) {
	let mut roots: Vec<PathBuf> = Vec::new();
	let mut paths: Vec<&Path> = Vec::new();
	let mut files: Vec<File> = Vec::new();
	for touch in touches {
		for edit in touch.edits {
			let path = edit.path.as_path();
			let known = paths.iter().position(|&known| known == path);
			let at = known.unwrap_or_else(|| {
				let root = touches
					.iter()
					.map(|t| t.root)
					.filter(|root| path.starts_with(root))
					.max_by_key(|root| root.as_os_str().len())
					.or_else(|| path.parent())
					.unwrap_or(path);
				let mut names: Vec<String> = path
					.strip_prefix(root)
					.unwrap_or(path)
					.components()
					.map(|part| part.as_os_str().to_string_lossy().into_owned())
					.collect();
				let name = names.pop().unwrap_or_default();
				let root = roots.iter().position(|r| r == root).unwrap_or_else(|| {
					roots.push(root.to_path_buf());
					roots.len() - 1
				});
				paths.push(path);
				files.push(File { root, dirs: names, name, by: Vec::new() });
				files.len() - 1
			});
			let by = &mut files[at].by;
			match by.iter_mut().find(|(pane, ..)| *pane == touch.pane) {
				Some((_, added, removed)) => {
					*added += edit.added;
					*removed += edit.removed;
				},
				None => by.push((touch.pane, edit.added, edit.removed)),
			}
		}
	}
	(roots, files)
}

/// `bucket` as a folder.
fn folder(bucket: &Bucket, roots: &[PathBuf], files: &[File]) -> Folder {
	let mut dir = String::new();
	if let Some(&first) = bucket.files.first() {
		for name in files[first].dirs.iter().take(bucket.depth) {
			dir.push_str(name);
			dir.push('/');
		}
	}
	let mut shares: Vec<Share> = Vec::new();
	let mut clashing: Vec<u64> = Vec::new();
	let (mut added, mut removed) = (0, 0);
	for &f in &bucket.files {
		let shared = files[f].by.len() > 1;
		for &(pane, a, r) in &files[f].by {
			if shared && !clashing.contains(&pane) {
				clashing.push(pane);
			}
			added += a;
			removed += r;
			match shares.iter_mut().find(|share| share.pane == pane) {
				Some(share) => share.lines += a + r,
				None => shares.push(Share { pane, lines: a + r }),
			}
		}
	}
	shares.sort_by_key(|share| (std::cmp::Reverse(share.lines), share.pane));
	Folder {
		root: roots[bucket.root].clone(),
		dir,
		added,
		removed,
		files: bucket.files.len(),
		shares,
		clashing,
		others: bucket.others,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn edit(path: &str, added: u32, removed: u32) -> Edit {
		Edit { path: PathBuf::from(path), added, removed }
	}

	/// The folders of `map` as `dir: lines`, in its order.
	fn dirs(map: &Map) -> Vec<(&str, u32)> {
		map.folders
			.iter()
			.map(|f| (f.dir.as_str(), f.lines()))
			.collect()
	}

	#[test]
	fn a_checkouts_files_split_into_the_folders_they_are_in() {
		let edits = [
			edit("/repo/session/store.rs", 80, 20),
			edit("/repo/session/log.rs", 10, 0),
			edit("/repo/config/a.rs", 5, 5),
			edit("/repo/main.rs", 1, 0),
		];
		let touch = Touch { pane: 1, root: Path::new("/repo"), edits: &edits };
		let map = map(&[touch], 6);
		assert_eq!(dirs(&map), [("session/", 110), ("config/", 10), ("", 1)]);
		assert_eq!(map.folders[0].files, 2);
		assert_eq!(map.folders[0].root, Path::new("/repo"));
		assert!(map.clashes.is_empty());
	}

	#[test]
	fn a_folder_names_the_directory_its_files_share_then_splits_deeper() {
		let edits = [
			edit("/repo/crates/tern/src/view/a.rs", 40, 0),
			edit("/repo/crates/tern/src/view/b.rs", 20, 0),
			edit("/repo/crates/tern/styles/park.css", 30, 0),
			edit("/repo/crates/ui/src/lib.rs", 5, 0),
		];
		let touch = Touch { pane: 1, root: Path::new("/repo"), edits: &edits };
		// One folder: what they all share.
		assert_eq!(dirs(&map(&[touch], 1)), [("crates/", 95)]);
		// Room for two: the crates.
		assert_eq!(dirs(&map(&[touch], 2)), [("crates/tern/", 90), ("crates/ui/src/", 5)]);
		// Room for more: the larger crate's folders too.
		assert_eq!(dirs(&map(&[touch], 6)), [
			("crates/tern/src/view/", 60),
			("crates/tern/styles/", 30),
			("crates/ui/src/", 5)
		]);
	}

	#[test]
	fn a_split_with_room_for_some_keeps_the_rest_together() {
		let edits = [
			edit("/repo/a/x.rs", 50, 0),
			edit("/repo/b/x.rs", 30, 0),
			edit("/repo/c/x.rs", 20, 0),
			edit("/repo/d/x.rs", 10, 0),
		];
		let touch = Touch { pane: 1, root: Path::new("/repo"), edits: &edits };
		let map = map(&[touch], 3);
		assert_eq!(dirs(&map), [("a/", 50), ("b/", 30), ("", 30)]);
		assert_eq!(map.folders[2].others, 2, "c/ and d/ stay together under the root");
		assert_eq!(map.folders[2].files, 2);
	}

	#[test]
	fn a_file_two_panes_changed_is_a_clash() {
		let (one, two) =
			([edit("/repo/session/store.rs", 84, 31), edit("/repo/session/log.rs", 4, 0)], [
				edit("/repo/session/store.rs", 6, 0),
				edit("/repo/docs/a.md", 9, 2),
			]);
		let root = Path::new("/repo");
		let touches = [Touch { pane: 7, root, edits: &one }, Touch { pane: 9, root, edits: &two }];
		let map = map(&touches, 6);
		assert_eq!(dirs(&map), [("session/", 125), ("docs/", 11)]);
		let session = &map.folders[0];
		assert_eq!(session.clashing, [7, 9]);
		assert_eq!(session.files, 2, "the shared file counts once");
		assert_eq!(session.shares, [Share { pane: 7, lines: 119 }, Share { pane: 9, lines: 6 }]);
		assert!(map.folders[1].clashing.is_empty(), "a folder one pane changed");
		assert_eq!(map.clashes, [Clash {
			root:   PathBuf::from("/repo"),
			file:   String::from("session/store.rs"),
			folder: 0,
			by:     vec![(7, 84, 31), (9, 6, 0)],
		}]);
	}

	#[test]
	fn each_checkout_keeps_its_own_folders() {
		let (one, two) = ([edit("/a/src/x.rs", 9, 0)], [edit("/b/src/x.rs", 3, 0)]);
		let touches = [Touch { pane: 1, root: Path::new("/a"), edits: &one }, Touch {
			pane:  2,
			root:  Path::new("/b"),
			edits: &two,
		}];
		let map = map(&touches, 6);
		let roots: Vec<&Path> = map.folders.iter().map(|f| f.root.as_path()).collect();
		assert_eq!(roots, [Path::new("/a"), Path::new("/b")]);
		assert!(map.mixed());
		assert!(map.clashes.is_empty(), "the same path in two checkouts is two files");
		// A file outside its pane's checkout stands under its own directory.
		let far = [edit("/etc/hosts", 1, 0)];
		let map = super::map(&[Touch { pane: 1, root: Path::new("/a"), edits: &far }], 6);
		assert_eq!(
			(map.folders[0].root.as_path(), map.folders[0].dir.as_str()),
			(Path::new("/etc"), "")
		);
	}
}
