//! Git facts for pane headers: the branch and change counts of each
//! visible pane's working directory, read off the UI thread.
//!
//! [`stencil_vcs`] finds the checkout (a filesystem walk, so a directory
//! outside any repository never runs git, and a pure Jujutsu workspace shows
//! no git part) and summarizes it (`GitRepo::summary`: one `git status`).
//! One worker thread does the reading. The session tells it which
//! directories are on screen once per poll ([`GitInfo::watch`]); one coming
//! into sight is read then (a pane that changed directory included). A
//! command finishing marks its directory to read again
//! ([`GitInfo::refresh`]), and the mark travels with the next watch, so one
//! poll's reasons for reading a directory cost one `git status`. The worker
//! also reads every watched directory each [`POLL`] (edits from an editor
//! or another window). A directory coming into sight is always sent, after
//! that only a result that differs from the last one; a send wakes the
//! window, and [`GitInfo::poll`] takes it on the UI thread.
//!
//! A browser tab reads nothing: its panes' directories are on the daemon's
//! machine, and it has no worker threads.

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
use std::{
	collections::HashMap,
	path::{Path, PathBuf},
	time::Duration,
};

#[cfg(not(target_arch = "wasm32"))]
use kanal::{ReceiveErrorTimeout, Receiver, Sender};
pub use stencil_vcs::WorktreeSummary as Summary;
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::Wake;

/// How often the worker reads the watched directories again.
pub const POLL: Duration = Duration::from_secs(10);

/// Past this many remembered directories, the ones out of sight are
/// forgotten.
const KEEP: usize = 64;

/// The root of the checkout holding `path` on this machine (the nearest
/// ancestor with a `.git` entry: a directory, or a worktree's file);
/// `None` outside one, and in a browser tab.
pub fn root_of(path: &Path) -> Option<PathBuf> {
	if cfg!(target_arch = "wasm32") {
		return None;
	}
	path
		.ancestors()
		.skip(usize::from(path.is_file()))
		.find(|dir| dir.join(".git").exists())
		.map(Path::to_path_buf)
}

/// A request to the worker: the directories on screen (those new to it are
/// read now) and which of them to read again.
#[cfg(not(target_arch = "wasm32"))]
struct Ask {
	watched: Vec<PathBuf>,
	stale:   Vec<PathBuf>,
}

/// A directory and what it shows (`None`: not in a git checkout).
#[cfg(not(target_arch = "wasm32"))]
type Found = (PathBuf, Option<Summary>);

/// What the view knows, and the line to the worker.
#[derive(Default)]
pub struct GitInfo {
	/// Requests to the worker, once it runs.
	#[cfg(not(target_arch = "wasm32"))]
	tx:      Option<Sender<Ask>>,
	/// Its results.
	#[cfg(not(target_arch = "wasm32"))]
	rx:      Option<Receiver<Found>>,
	/// The latest result per directory.
	known:   HashMap<PathBuf, Option<Summary>>,
	/// The directories on screen, as last told.
	watched: Vec<PathBuf>,
	/// Watched directories to read again, sent with the next watch.
	#[cfg(not(target_arch = "wasm32"))]
	stale:   Vec<PathBuf>,
}

impl GitInfo {
	/// Starts the worker (once); `wake` wakes the window when a result
	/// arrives.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn start(&mut self, wake: Wake) {
		if self.tx.is_some() {
			return;
		}
		let (tx, asks) = kanal::unbounded();
		let (results, rx) = kanal::unbounded();
		let spawned = std::thread::Builder::new()
			.name(String::from("tern-git"))
			.spawn(move || work(&asks, &results, &wake));
		if let Err(error) = spawned {
			tracing::error!(error = %error, "cannot start git summary worker");
			return;
		}
		if !self.watched.is_empty() {
			let _ = tx.send(Ask { watched: self.watched.clone(), stale: Vec::new() });
		}
		self.tx = Some(tx);
		self.rx = Some(rx);
	}

	/// The summary of `dir`'s checkout: `None` while unknown or outside one.
	pub fn get(&self, dir: &Path) -> Option<&Summary> {
		self.known.get(dir).and_then(Option::as_ref)
	}

	/// Whether `dir` has been read (a checkout or not).
	pub fn has_read(&self, dir: &Path) -> bool {
		self.known.contains_key(dir)
	}

	/// Names the directories on screen: a new one is read now, those
	/// [`Self::refresh`] marked since the last call too, and all of them
	/// every [`POLL`].
	pub fn watch(&mut self, mut dirs: Vec<PathBuf>) {
		dirs.sort();
		dirs.dedup();
		let moved = dirs != self.watched;
		if moved {
			self.watched = dirs;
			if self.known.len() > KEEP {
				let watched = &self.watched;
				self.known.retain(|dir, _| watched.contains(dir));
			}
		}
		#[cfg(not(target_arch = "wasm32"))]
		if moved || !self.stale.is_empty() {
			let stale = std::mem::take(&mut self.stale);
			self.send(Ask { watched: self.watched.clone(), stale });
		}
	}

	/// Marks `dir` to read again with the next [`Self::watch`]; a directory
	/// out of sight is left alone (it is read when it comes into sight).
	#[cfg(not(target_arch = "wasm32"))]
	pub fn refresh(&mut self, dir: &Path) {
		if self.watched.iter().any(|d| d == dir) && !self.stale.iter().any(|d| d == dir) {
			self.stale.push(dir.to_path_buf());
		}
	}

	/// Sends `ask` to the worker, when it runs.
	#[cfg(not(target_arch = "wasm32"))]
	fn send(&self, ask: Ask) {
		if let Some(tx) = &self.tx {
			let _ = tx.send(ask);
		}
	}

	/// Takes the worker's results; true when one changed what is known.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn poll(&mut self) -> bool {
		let Some(rx) = &self.rx else {
			return false;
		};
		let mut changed = false;
		while let Ok(Some((dir, summary))) = rx.try_recv() {
			changed |= self.known.get(&dir) != Some(&summary);
			self.known.insert(dir, summary);
		}
		changed
	}
}

/// The worker: reads what is asked for, and the watched directories every
/// [`POLL`], sending what changed; stops when the view goes.
#[cfg(not(target_arch = "wasm32"))]
fn work(asks: &Receiver<Ask>, results: &Sender<Found>, wake: &Wake) {
	let mut watched: Vec<PathBuf> = Vec::new();
	let mut last: HashMap<PathBuf, Option<Summary>> = HashMap::new();
	let mut next = Instant::now() + POLL;
	loop {
		let mut due: Vec<PathBuf> = Vec::new();
		let first = match asks.recv_timeout(next.saturating_duration_since(Instant::now())) {
			Ok(ask) => Some(ask),
			Err(ReceiveErrorTimeout::Timeout) => None,
			Err(ReceiveErrorTimeout::Closed | ReceiveErrorTimeout::SendClosed) => return,
		};
		if first.is_none() {
			due.clone_from(&watched);
			next = Instant::now() + POLL;
		}
		// Whatever queued up meanwhile joins this round.
		let mut queued: Vec<Ask> = first.into_iter().collect();
		while let Ok(Some(ask)) = asks.try_recv() {
			queued.push(ask);
		}
		for Ask { watched: dirs, stale } in queued {
			// What comes into sight is read and sent afresh; what leaves it
			// is forgotten.
			let fresh: Vec<PathBuf> = dirs
				.iter()
				.filter(|d| !watched.contains(*d))
				.cloned()
				.collect();
			last.retain(|dir, _| dirs.contains(dir) && !fresh.contains(dir));
			due.extend(fresh);
			due.extend(stale.into_iter().filter(|d| dirs.contains(d)));
			watched = dirs;
		}
		due.sort();
		due.dedup();
		let mut sent = false;
		for dir in due {
			// A failed read (git missing, timed out) keeps the last result.
			let Ok(summary) = read(&dir) else {
				continue;
			};
			if last.get(&dir) == Some(&summary) {
				continue;
			}
			last.insert(dir.clone(), summary.clone());
			if results.send((dir, summary)).is_err() {
				return;
			}
			sent = true;
		}
		if sent {
			wake();
		}
	}
}

/// What `dir` shows: `Ok(None)` outside a git checkout, `Err` (already
/// logged) when the read failed.
#[cfg(not(target_arch = "wasm32"))]
fn read(dir: &Path) -> Result<Option<Summary>, ()> {
	let _span = tracing::debug_span!("git_summary", path = %dir.display()).entered();
	match stencil_vcs::detect(dir) {
		Ok(Some(stencil_vcs::Repo::Git(repo))) => repo
			.summary()
			.inspect_err(|error| {
				tracing::debug!(path = %dir.display(), error = %error, "cannot read git summary");
			})
			.map(Some)
			.map_err(drop),
		Ok(_) => Ok(None),
		Err(error) => {
			tracing::debug!(path = %dir.display(), error = %error, "cannot detect repository");
			Err(())
		},
	}
}

#[cfg(test)]
mod tests {
	use std::{process::Command, sync::Arc};

	use super::*;

	#[test]
	fn watched_directories_are_read_and_a_plain_one_has_no_git_part() {
		let repo = tempfile::tempdir().expect("a directory");
		let plain = tempfile::tempdir().expect("a directory");
		let init = Command::new("git")
			.current_dir(repo.path())
			.args(["init", "-q", "-b", "main"])
			.status()
			.expect("git runs");
		assert!(init.success());
		std::fs::write(repo.path().join("new.txt"), "x").expect("a file");
		let mut info = GitInfo::default();
		info.start(Arc::new(|| {}));
		info.watch(vec![repo.path().to_path_buf(), plain.path().to_path_buf()]);
		let deadline = Instant::now() + Duration::from_secs(10);
		while !(info.has_read(repo.path()) && info.has_read(plain.path())) {
			assert!(Instant::now() < deadline, "the worker never answered");
			std::thread::sleep(Duration::from_millis(10));
			info.poll();
		}
		let s = info.get(repo.path()).expect("a checkout");
		assert_eq!((s.branch.as_deref(), s.untracked), (Some("main"), 1));
		assert!(info.get(plain.path()).is_none());
	}
}
