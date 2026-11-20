//! The on-disk snapshot cache: the newest [`CACHED_COMMITS`] commits of the
//! last real [`Snapshot`] of each repository, painted (provisionally) while
//! the first real read runs.
//!
//! One JSON file per repository at
//! `<dir>/snapshots-v1/<FNV-1a of the root path>.json`, written atomically
//! (temporary file, then rename).

use std::{
	fs, io,
	path::{Path, PathBuf},
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_hash::Fnv64;

use crate::{graph, model::Snapshot};

/// Commits kept per cached snapshot.
pub const CACHED_COMMITS: usize = 500;

/// The cached snapshot of the repository at `root`, marked
/// [`Snapshot::provisional`]; `None` when there is none or it is unreadable.
pub fn load(dir: &Path, root: &Path) -> Option<Snapshot> {
	let _span = tracing::debug_span!("cache_load").entered();
	let bytes = fs::read(file(dir, root)).ok()?;
	let mut snapshot: Snapshot = serde_json::from_slice(&bytes)
		.inspect_err(|error| {
			tracing::warn!(root = %root.display(), error = %error, "unreadable snapshot cache");
		})
		.ok()?;
	if snapshot.path != root {
		return None;
	}
	snapshot.provisional = true;
	Some(snapshot)
}

/// Caches `snapshot`, cut to its newest [`CACHED_COMMITS`] commits (lanes
/// recomputed, `has_more` set when anything was cut).
pub fn store(dir: &Path, snapshot: &Snapshot) -> io::Result<()> {
	let _span = tracing::debug_span!("cache_store").entered();
	let path = file(dir, &snapshot.path);
	if let Some(parent) = path.parent() {
		fs::create_dir_all(parent)?;
	}
	let json = serde_json::to_vec(&trimmed(snapshot)).map_err(io::Error::other)?;
	static NEXT: AtomicU64 = AtomicU64::new(0);
	let tmp = path.with_extension(format!(
		"{}.{}.tmp",
		std::process::id(),
		NEXT.fetch_add(1, Ordering::Relaxed)
	));
	let written = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, &path));
	if written.is_err() {
		let _ = fs::remove_file(&tmp);
	}
	written
}

/// The cache file of the repository at `root`.
fn file(dir: &Path, root: &Path) -> PathBuf {
	let mut hash = Fnv64::new();
	hash.write(root.as_os_str().as_encoded_bytes());
	dir.join("snapshots-v1")
		.join(format!("{:016x}.json", hash.finish()))
}

/// `snapshot` with at most [`CACHED_COMMITS`] commits, cloning only what is
/// kept.
fn trimmed(snapshot: &Snapshot) -> Snapshot {
	let cut = snapshot.commits.len() > CACHED_COMMITS;
	let commits = snapshot.commits[..snapshot.commits.len().min(CACHED_COMMITS)].to_vec();
	let layout = if cut {
		graph::layout(&commits, snapshot.head.oid())
	} else {
		snapshot.layout.clone()
	};
	Snapshot {
		path: snapshot.path.clone(),
		name: snapshot.name.clone(),
		head: snapshot.head.clone(),
		branches: snapshot.branches.clone(),
		remotes: snapshot.remotes.clone(),
		tags: snapshot.tags.clone(),
		stashes: snapshot.stashes.clone(),
		worktrees: snapshot.worktrees.clone(),
		submodules: snapshot.submodules.clone(),
		commits,
		layout,
		working: snapshot.working.clone(),
		has_more: snapshot.has_more || cut,
		limit: if cut { CACHED_COMMITS } else { snapshot.limit },
		refs_sig: snapshot.refs_sig,
		operation: snapshot.operation.clone(),
		provisional: false,
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::{Commit, Head};

	/// A temp directory removed on drop.
	struct TempDir(PathBuf);

	impl TempDir {
		/// A fresh directory named after `tag`.
		fn new(tag: &str) -> Self {
			let dir = std::env::temp_dir().join(format!("git-git-cache-{tag}-{}", std::process::id()));
			let _ = fs::remove_dir_all(&dir);
			Self(dir)
		}
	}

	impl Drop for TempDir {
		fn drop(&mut self) {
			let _ = fs::remove_dir_all(&self.0);
		}
	}

	/// A linear history of `n` commits, newest first.
	fn history(n: usize) -> Vec<Commit> {
		(0..n)
			.map(|i| Commit {
				id:      format!("{:040x}", n - i),
				subject: format!("commit {i}"),
				summary: String::new(),
				author:  "A".into(),
				email:   "a@example.com".into(),
				time:    (n - i) as i64,
				parents: if i + 1 < n {
					vec![format!("{:040x}", n - i - 1)]
				} else {
					Vec::new()
				},
				refs:    Vec::new(),
				local:   false,
			})
			.collect()
	}

	/// A snapshot of `n` linear commits at `root`.
	fn snapshot(root: &str, n: usize) -> Snapshot {
		let commits = history(n);
		let head = Head::Branch { name: "main".into(), oid: Some(commits[0].id.clone()) };
		Snapshot {
			path: PathBuf::from(root),
			name: "repo".into(),
			layout: graph::layout(&commits, head.oid()),
			head,
			commits,
			limit: n,
			refs_sig: 42,
			..Snapshot::default()
		}
	}

	#[test]
	fn round_trip_cuts_to_the_newest_commits_and_is_provisional() {
		let dir = TempDir::new("cut");
		let full = snapshot("/work/some repo ü", 600);
		store(&dir.0, &full).unwrap();

		let loaded = load(&dir.0, &full.path).unwrap();
		assert!(loaded.provisional && loaded.has_more);
		assert_eq!(loaded.commits.len(), CACHED_COMMITS);
		assert_eq!(loaded.commits[..], full.commits[..CACHED_COMMITS]);
		assert_eq!(loaded.layout.rows.len(), CACHED_COMMITS);
		assert_eq!(loaded.layout.rows[..], full.layout.rows[..CACHED_COMMITS]);
		assert_eq!((loaded.limit, loaded.refs_sig), (CACHED_COMMITS, 42));
		assert_eq!(loaded.head, full.head);

		assert!(load(&dir.0, Path::new("/work/other")).is_none());
	}

	#[test]
	fn small_snapshots_round_trip_unchanged() {
		let dir = TempDir::new("small");
		let small = snapshot("/work/small", 3);
		store(&dir.0, &small).unwrap();
		store(&dir.0, &small).unwrap();
		let loaded = load(&dir.0, &small.path).unwrap();
		assert_eq!(Snapshot { provisional: false, ..loaded }, small);

		let entries: Vec<_> = fs::read_dir(dir.0.join("snapshots-v1")).unwrap().collect();
		assert_eq!(entries.len(), 1, "no temporary files left behind");
	}

	#[test]
	fn corrupt_cache_is_ignored() {
		let dir = TempDir::new("corrupt");
		let root = Path::new("/work/corrupt");
		let path = file(&dir.0, root);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(&path, b"{ not json").unwrap();
		assert!(load(&dir.0, root).is_none());
	}
}
