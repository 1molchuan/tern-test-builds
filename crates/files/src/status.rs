//! A path's git state in the tree and how folders aggregate it.
//!
//! The engine turns each `git status` run into a [`StatusMap`] of paths
//! relative to the tree's root and sends only what changed since the last
//! run ([`StatusMap::diff`]); the front end applies those deltas to its own
//! copy ([`StatusMap::apply`]) and reads it when rows are created.

use rustc_hash::{FxHashMap, FxHashSet};

/// A path's git state, weakest to strongest (folders show the strongest of
/// their descendants).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Status {
	/// Unchanged, or not in a repository.
	#[default]
	Clean      = 0,
	/// Not tracked (`?`, `--t3`).
	Untracked  = 1,
	/// Changed in the index only (`+`, `--ok`).
	Staged     = 2,
	/// Changed in the working tree (`●`, `--warn`).
	Modified   = 3,
	/// Unmerged (`!`, `--bad`).
	Conflicted = 4,
}

impl Status {
	/// The status stored as `byte` (wire and persistence form).
	pub const fn from_u8(byte: u8) -> Self {
		match byte {
			1 => Self::Untracked,
			2 => Self::Staged,
			3 => Self::Modified,
			4 => Self::Conflicted,
			_ => Self::Clean,
		}
	}

	/// The glyph Tern's crumbs use for it (`●`, `+`, `?`, `!`), none when
	/// clean.
	pub const fn glyph(self) -> &'static str {
		match self {
			Self::Clean => "",
			Self::Untracked => "?",
			Self::Staged => "+",
			Self::Modified => "●",
			Self::Conflicted => "!",
		}
	}

	/// The word for it in accessible names ("modified").
	pub const fn word(self) -> &'static str {
		match self {
			Self::Clean => "",
			Self::Untracked => "untracked",
			Self::Staged => "staged",
			Self::Modified => "modified",
			Self::Conflicted => "conflicted",
		}
	}
}

/// What changed between two status runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusDelta {
	/// Paths whose own status changed (`Clean` when they no longer change).
	pub changed:    Vec<(Vec<u8>, Status)>,
	/// Untracked folders reported collapsed that appeared (`true`) or went
	/// away (`false`): everything inside reads untracked.
	pub dirs:       Vec<(Vec<u8>, bool)>,
	/// Folders whose aggregate changed (`b""` is the root).
	pub aggregates: Vec<(Vec<u8>, Status)>,
}

impl StatusDelta {
	/// Whether nothing changed.
	pub fn is_empty(&self) -> bool {
		self.changed.is_empty() && self.dirs.is_empty() && self.aggregates.is_empty()
	}
}

/// Every changed path under a root with the folders' aggregates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusMap {
	/// Each changed path's own status.
	own:       FxHashMap<Box<[u8]>, Status>,
	/// Untracked folders `git status` reported collapsed.
	untracked: FxHashSet<Box<[u8]>>,
	/// The strongest status at or below each folder that has one.
	agg:       FxHashMap<Box<[u8]>, Status>,
}

impl StatusMap {
	/// Builds the map from `(path, status, is an untracked folder)` entries,
	/// paths relative to the root, `/`-separated.
	pub fn build<'a>(entries: impl IntoIterator<Item = (&'a [u8], Status, bool)>) -> Self {
		let mut map = Self::default();
		for (path, status, dir) in entries {
			if status == Status::Clean {
				continue;
			}
			if dir {
				map.untracked.insert(path.into());
				raise(&mut map.agg, path, status);
			}
			let own = map.own.entry(path.into()).or_default();
			*own = (*own).max(status);
			let mut at = path;
			loop {
				at = parent(at);
				raise(&mut map.agg, at, status);
				if at.is_empty() {
					break;
				}
			}
		}
		map
	}

	/// Whether no path has a status.
	pub fn is_empty(&self) -> bool {
		self.own.is_empty()
	}

	/// `rel`'s own status; inside an untracked folder, untracked.
	pub fn own(&self, rel: &[u8]) -> Status {
		if let Some(&status) = self.own.get(rel) {
			return status;
		}
		if self.untracked.is_empty() {
			return Status::Clean;
		}
		let mut at = rel;
		while !at.is_empty() {
			at = parent(at);
			if self.untracked.contains(at) {
				return Status::Untracked;
			}
		}
		Status::Clean
	}

	/// The strongest status at or below folder `rel` (`b""` is the root).
	pub fn aggregate(&self, rel: &[u8]) -> Status {
		self.agg.get(rel).copied().unwrap_or_else(|| {
			// Inside an untracked folder every folder reads untracked.
			if self.own(rel) == Status::Untracked {
				Status::Untracked
			} else {
				Status::Clean
			}
		})
	}

	/// What changed from `self` to `new`.
	pub fn diff(&self, new: &Self) -> StatusDelta {
		let mut delta = StatusDelta::default();
		for (path, &status) in &new.own {
			if self.own.get(path) != Some(&status) {
				delta.changed.push((path.to_vec(), status));
			}
		}
		for path in self.own.keys() {
			if !new.own.contains_key(path) {
				delta.changed.push((path.to_vec(), Status::Clean));
			}
		}
		for path in new.untracked.difference(&self.untracked) {
			delta.dirs.push((path.to_vec(), true));
		}
		for path in self.untracked.difference(&new.untracked) {
			delta.dirs.push((path.to_vec(), false));
		}
		for (path, &status) in &new.agg {
			if self.agg.get(path) != Some(&status) {
				delta.aggregates.push((path.to_vec(), status));
			}
		}
		for path in self.agg.keys() {
			if !new.agg.contains_key(path) {
				delta.aggregates.push((path.to_vec(), Status::Clean));
			}
		}
		delta
	}

	/// Applies a delta [`diff`](Self::diff) produced.
	pub fn apply(&mut self, delta: &StatusDelta) {
		for (path, status) in &delta.changed {
			if *status == Status::Clean {
				self.own.remove(path.as_slice());
			} else {
				self.own.insert(path.as_slice().into(), *status);
			}
		}
		for (path, on) in &delta.dirs {
			if *on {
				self.untracked.insert(path.as_slice().into());
			} else {
				self.untracked.remove(path.as_slice());
			}
		}
		for (path, status) in &delta.aggregates {
			if *status == Status::Clean {
				self.agg.remove(path.as_slice());
			} else {
				self.agg.insert(path.as_slice().into(), *status);
			}
		}
	}

	/// Heap bytes held (for `state.files.mem`).
	pub fn bytes(&self) -> usize {
		let keys = |m: &FxHashMap<Box<[u8]>, Status>| m.keys().map(|k| k.len() + 24).sum::<usize>();
		keys(&self.own) + keys(&self.agg) + self.untracked.iter().map(|k| k.len() + 16).sum::<usize>()
	}
}

/// Raises `map[at]` to at least `status`.
fn raise(map: &mut FxHashMap<Box<[u8]>, Status>, at: &[u8], status: Status) {
	match map.get_mut(at) {
		Some(old) => *old = (*old).max(status),
		None => {
			map.insert(at.into(), status);
		},
	}
}

/// `rel`'s parent (`b""` for a top-level path).
pub fn parent(rel: &[u8]) -> &[u8] {
	rel.iter()
		.rposition(|&c| c == b'/')
		.map_or(&[], |at| &rel[..at])
}

#[cfg(test)]
mod tests {
	use super::*;

	fn map(entries: &[(&str, Status, bool)]) -> StatusMap {
		StatusMap::build(entries.iter().map(|(p, s, d)| (p.as_bytes(), *s, *d)))
	}

	#[test]
	fn folders_take_the_strongest_descendant_and_untracked_folders_cover_their_contents() {
		let m = map(&[
			("a/b/x.rs", Status::Modified, false),
			("a/y.rs", Status::Staged, false),
			("a/c/z.rs", Status::Conflicted, false),
			("new", Status::Untracked, true),
		]);
		assert_eq!(m.aggregate(b"a/b"), Status::Modified);
		assert_eq!(m.aggregate(b"a"), Status::Conflicted);
		assert_eq!(m.aggregate(b""), Status::Conflicted);
		assert_eq!(m.aggregate(b"a/d"), Status::Clean);
		assert_eq!(m.own(b"new/deep/file.txt"), Status::Untracked);
		assert_eq!(m.aggregate(b"new/deep"), Status::Untracked);
		assert_eq!(m.aggregate(b"new"), Status::Untracked);
		assert_eq!(m.own(b"a/b"), Status::Clean);
	}

	#[test]
	fn applying_a_diff_reaches_the_new_map() {
		let old = map(&[
			("a/b/x.rs", Status::Modified, false),
			("gone.rs", Status::Staged, false),
			("tmp", Status::Untracked, true),
		]);
		let new = map(&[
			("a/b/x.rs", Status::Staged, false),
			("a/q.rs", Status::Conflicted, false),
			("keep", Status::Untracked, true),
		]);
		let delta = old.diff(&new);
		let mut patched = old.clone();
		patched.apply(&delta);
		assert_eq!(patched, new);
		assert!(new.diff(&new).is_empty());
	}
}
