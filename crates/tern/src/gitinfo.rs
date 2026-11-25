//! Git facts for pane headers: the branch and change counts of each
//! visible pane's working directory, and the linked worktree it is in, read
//! off the UI thread.
//!
//! [`stencil_vcs`] finds the checkout (a filesystem walk, so a directory
//! outside any repository never runs git, and a pure Jujutsu workspace shows
//! no git part) and summarizes it (`GitRepo::summary`: one `git status`).
//! One worker thread does the reading. The session tells it which
//! directories are on screen once per poll ([`GitInfo::watch`]); one coming
//! into sight reuses a recent read, otherwise it is read then. A
//! command finishing marks its directory to read again
//! ([`GitInfo::refresh`]), and the mark travels with the next watch, so one
//! poll's reasons for reading a directory cost one `git status`. The worker
//! also reads every watched directory each [`POLL`] (edits from an editor
//! or another window). Recent hidden directories are retained without polling
//! for [`GRACE`]. A directory coming into sight is always sent, after
//! that only a result that differs from the last one; a send wakes the
//! window, and [`GitInfo::poll`] takes it on the UI thread.
//!
//! A browser tab reads nothing: its panes' directories are on the daemon's
//! machine, and it has no worker threads.

#[cfg(native)]
use std::sync::{
	Arc,
	atomic::{AtomicU64, Ordering},
};
use std::{
	collections::HashMap,
	path::{Path, PathBuf},
	time::Duration,
};

#[cfg(native)]
use flume::{Receiver, RecvTimeoutError, Sender};
#[cfg(native)]
use stencil_thread::Wake;
pub use stencil_vcs::WorktreeSummary as Summary;
use web_time::Instant;

/// What a directory in a git checkout shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
	/// The branch and change counts ([`crate::view::place::GitPart`]).
	pub summary:  Summary,
	/// The linked worktree (`git worktree add`) the directory is in; `None`
	/// in a primary checkout.
	pub worktree: Option<Worktree>,
}

/// A linked worktree: what a pane's place names it after
/// ([`crate::session::place`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
	/// Its root.
	pub root:    PathBuf,
	/// The primary checkout's root (a bare repository's directory).
	pub primary: PathBuf,
}

/// `summary` as the composer bar's checkout chip
/// ([`stencil_surface::Checkout`], [`crate::session::ChatTags`]).
pub fn chip(summary: &Summary) -> stencil_surface::Checkout {
	stencil_surface::Checkout {
		branch:     summary.branch.clone(),
		commit:     summary.commit.clone(),
		upstream:   summary.upstream.clone(),
		ahead:      summary.ahead,
		behind:     summary.behind,
		staged:     summary.staged,
		modified:   summary.modified,
		untracked:  summary.untracked,
		conflicted: summary.conflicted,
	}
}

/// How often the worker reads the watched directories again.
pub const POLL: Duration = Duration::from_secs(10);

/// Past this many remembered directories, the ones out of sight are
/// forgotten.
const KEEP: usize = 64;

/// How long an off-screen directory's summary stays warm.
const GRACE: Duration = Duration::from_secs(30);

#[cfg(native)]
struct Cached {
	checkout:  Option<Checkout>,
	read_at:   Instant,
	hidden_at: Option<Instant>,
	stale:     bool,
}

/// Scheduling state, separate from I/O so transitions can be tested with
/// a deterministic clock.
#[cfg(native)]
#[derive(Default)]
struct Reads {
	watched: Vec<PathBuf>,
	last:    HashMap<PathBuf, Cached>,
}

#[cfg(native)]
impl Reads {
	fn watch(&mut self, ask: Ask, now: Instant) -> (Vec<PathBuf>, Vec<Found>) {
		for (dir, entry) in &mut self.last {
			if ask.watched.contains(dir) {
				entry.hidden_at = None;
			} else {
				entry.hidden_at.get_or_insert(now);
			}
			entry.stale |= ask.stale.contains(dir);
		}
		self.prune(now);
		let mut due = Vec::new();
		let mut cached = Vec::new();
		for dir in &ask.watched {
			let new = !self.watched.contains(dir);
			if new && let Some(entry) = self.last.get(dir) {
				cached.push((dir.clone(), entry.checkout.clone()));
			}
			match self.last.get(dir) {
				Some(entry) if !entry.stale && now < entry.read_at + POLL => {},
				_ if new || ask.stale.contains(dir) => due.push(dir.clone()),
				_ => {},
			}
		}
		self.watched = ask.watched;
		(due, cached)
	}

	fn prune(&mut self, now: Instant) {
		self
			.last
			.retain(|_, entry| entry.hidden_at.is_none_or(|at| now < at + GRACE));
		while self.last.len() > KEEP {
			let oldest = self
				.last
				.iter()
				.filter_map(|(dir, entry)| entry.hidden_at.map(|at| (at, dir)))
				.min()
				.map(|(_, dir)| dir.clone());
			let Some(dir) = oldest else {
				break;
			};
			self.last.remove(&dir);
		}
	}

	fn record(&mut self, dir: PathBuf, checkout: Option<Checkout>, now: Instant) -> bool {
		let changed = self
			.last
			.get(&dir)
			.is_none_or(|entry| entry.checkout != checkout);
		let hidden_at = (!self.watched.contains(&dir)).then_some(now);
		self
			.last
			.insert(dir, Cached { checkout, read_at: now, hidden_at, stale: false });
		changed
	}
}

/// The root of the checkout holding `path` on this machine (the nearest
/// ancestor with a `.git` entry: a directory, or a worktree's file);
/// `None` outside one, and in a browser tab.
///
/// The checkout is the one above the real path, as git walks: a shell's
/// `$PWD` reached through a symbolic link keeps the link, whose parents as
/// spelled may hold no `.git` or another checkout's. The root comes back as
/// spelled only when it is the same directory as the one found.
pub fn root_of(path: &Path) -> Option<PathBuf> {
	if cfg!(wasm) {
		return None;
	}
	let up = |path: &Path| {
		path
			.ancestors()
			.skip(usize::from(path.is_file()))
			.find(|dir| dir.join(".git").exists())
			.map(Path::to_path_buf)
	};
	let real = match std::fs::canonicalize(path) {
		Ok(real) if real != path => real,
		_ => return up(path),
	};
	let found = up(&real)?;
	up(path)
		.filter(|spelled| std::fs::canonicalize(spelled).is_ok_and(|spelled| spelled == found))
		.or(Some(found))
}

/// A request to the worker: the directories on screen (those new to it are
/// read now) and which of them to read again.
#[cfg(native)]
struct Ask {
	watched: Vec<PathBuf>,
	stale:   Vec<PathBuf>,
	/// Its number: asks are numbered from 1 in the order sent.
	seq:     u64,
}

/// A directory and what it shows (`None`: not in a git checkout).
#[cfg(native)]
type Found = (PathBuf, Option<Checkout>);

struct Known {
	checkout: Option<Checkout>,
	seen:     Instant,
}

/// What the view knows, and the line to the worker.
#[derive(Default)]
pub struct GitInfo {
	/// Requests to the worker, once it runs.
	#[cfg(native)]
	tx:      Option<Sender<Ask>>,
	/// Its results.
	#[cfg(native)]
	rx:      Option<Receiver<Found>>,
	/// The latest result per directory.
	known:   HashMap<PathBuf, Known>,
	/// The directories on screen, as last told.
	watched: Vec<PathBuf>,
	/// Watched directories to read again, sent with the next watch.
	#[cfg(native)]
	stale:   Vec<PathBuf>,
	/// The number of the last ask sent.
	#[cfg(native)]
	sent:    u64,
	/// The number of the last ask the worker answered (its results sent),
	/// shared with it.
	#[cfg(native)]
	done:    Arc<AtomicU64>,
}

impl GitInfo {
	/// Starts the worker (once); `wake` wakes the window when a result
	/// arrives.
	#[cfg(native)]
	pub fn start(&mut self, wake: Wake) {
		if self.tx.is_some() {
			return;
		}
		let (tx, asks) = flume::unbounded();
		let (results, rx) = flume::unbounded();
		let done = Arc::clone(&self.done);
		let spawned = stencil_thread::Builder::new("tern-git", stencil_thread::Qos::User)
			.spawn(move || work(&asks, &results, &wake, &done));
		if let Err(error) = spawned {
			tracing::error!(error = %error, "cannot start git summary worker");
			return;
		}
		self.tx = Some(tx);
		self.rx = Some(rx);
		if !self.watched.is_empty() {
			self.send(Vec::new());
		}
	}

	/// What `dir`'s checkout shows: `None` while unknown or outside one.
	pub fn get(&self, dir: &Path) -> Option<&Checkout> {
		self
			.known
			.get(dir)
			.and_then(|entry| entry.checkout.as_ref())
	}

	/// Whether `dir` has been read (a checkout or not).
	pub fn has_read(&self, dir: &Path) -> bool {
		self.known.contains_key(dir)
	}

	/// Whether `dir` has been read and every read asked since (a
	/// [`Self::refresh`] mark included) came back and was taken
	/// ([`Self::poll`]): what `dir` shows is what its checkout holds now.
	pub fn settled(&self, dir: &Path) -> bool {
		#[cfg(native)]
		let pending = !self.stale.is_empty()
			|| self.done.load(Ordering::Acquire) < self.sent
			|| self.rx.as_ref().is_some_and(|rx| !rx.is_empty());
		#[cfg(wasm)]
		let pending = false;
		self.has_read(dir) && !pending
	}

	/// Names the directories on screen: recent summaries are reused; new,
	/// expired or [`Self::refresh`]-marked directories are read now. Only
	/// those on screen are read every [`POLL`].
	pub fn watch(&mut self, mut dirs: Vec<PathBuf>) {
		dirs.sort();
		dirs.dedup();
		let moved = dirs != self.watched;
		self.prune_known(&dirs);
		if moved {
			self.watched = dirs;
		}
		#[cfg(native)]
		if moved || !self.stale.is_empty() {
			let stale = std::mem::take(&mut self.stale);
			self.send(stale);
		}
	}

	/// Bounds both the UI cache and worker cache: closed panes leave no
	/// indefinitely remembered summaries.
	fn prune_known(&mut self, dirs: &[PathBuf]) {
		if self.known.is_empty() {
			return;
		}
		let now = Instant::now();
		self.known.retain(|dir, entry| {
			if self.watched.contains(dir) {
				entry.seen = now;
				true
			} else if now >= entry.seen + GRACE {
				false
			} else {
				if dirs.contains(dir) {
					entry.seen = now;
				}
				true
			}
		});
		while self.known.len() > KEEP {
			let oldest = self
				.known
				.iter()
				.filter(|(dir, _)| !dirs.contains(dir))
				.min_by_key(|(_, entry)| entry.seen)
				.map(|(dir, _)| dir.clone());
			let Some(dir) = oldest else {
				break;
			};
			self.known.remove(&dir);
		}
	}

	/// Marks `dir` to read again with the next [`Self::watch`]. Hidden
	/// directories remember the invalidation but are read only on return.
	#[cfg(native)]
	pub fn refresh(&mut self, dir: &Path) {
		if !self.stale.iter().any(|d| d == dir) {
			self.stale.push(dir.to_path_buf());
		}
	}

	/// Asks the worker, when it runs, for the watched directories and to
	/// read `stale` again.
	#[cfg(native)]
	fn send(&mut self, stale: Vec<PathBuf>) {
		if let Some(tx) = &self.tx {
			self.sent += 1;
			let _ = tx.send(Ask { watched: self.watched.clone(), stale, seq: self.sent });
		}
	}

	/// Takes the worker's results; true when one changed what is known.
	#[cfg(native)]
	pub fn poll(&mut self) -> bool {
		let Some(rx) = &self.rx else {
			return false;
		};
		let mut changed = false;
		while let Ok((dir, checkout)) = rx.try_recv() {
			crate::record::git(&dir, &checkout);
			changed |= self.known.get(&dir).map(|entry| &entry.checkout) != Some(&checkout);
			self
				.known
				.insert(dir, Known { checkout, seen: Instant::now() });
		}
		changed
	}
}

/// The worker: reads what is asked for, and the watched directories every
/// [`POLL`], sending what changed; stops when the view goes.
#[cfg(native)]
fn work(asks: &Receiver<Ask>, results: &Sender<Found>, wake: &Wake, done: &AtomicU64) {
	let mut reads = Reads::default();
	let mut next = Instant::now() + POLL;
	loop {
		let mut due: Vec<PathBuf> = Vec::new();
		let first = match asks.recv_timeout(next.saturating_duration_since(Instant::now())) {
			Ok(ask) => Some(ask),
			Err(RecvTimeoutError::Timeout) => None,
			Err(RecvTimeoutError::Disconnected) => return,
		};
		if first.is_none() {
			due.clone_from(&reads.watched);
			next = Instant::now() + POLL;
		}
		// Whatever queued up meanwhile joins this round.
		let mut queued: Vec<Ask> = first.into_iter().collect();
		while let Ok(ask) = asks.try_recv() {
			queued.push(ask);
		}
		let mut sent = false;
		let mut answers = None;
		for ask in queued {
			answers = Some(ask.seq);
			let (fresh, cached) = reads.watch(ask, Instant::now());
			due.extend(fresh);
			for found in cached {
				if results.send(found).is_err() {
					return;
				}
				sent = true;
			}
		}
		reads.prune(Instant::now());
		due.retain(|dir| reads.watched.contains(dir));
		due.sort();
		due.dedup();
		for dir in due {
			// A failed read (git missing, timed out) keeps the last result.
			let Ok(checkout) = read(&dir) else {
				continue;
			};
			if !reads.record(dir.clone(), checkout.clone(), Instant::now()) {
				continue;
			}
			if results.send((dir, checkout)).is_err() {
				return;
			}
			sent = true;
		}
		reads.prune(Instant::now());
		// After the results: a reader seeing the number finds them queued.
		if let Some(seq) = answers {
			done.store(seq, Ordering::Release);
		}
		if sent {
			wake.wake();
		}
	}
}

/// What `dir` shows: `Ok(None)` outside a git checkout, `Err` (already
/// logged) when the read failed.
#[cfg(native)]
fn read(dir: &Path) -> Result<Option<Checkout>, ()> {
	let _span = tracing::debug_span!("git_summary", path = %dir.display()).entered();
	match stencil_vcs::detect(dir) {
		Ok(Some(stencil_vcs::Repo::Git(repo))) => {
			let summary = repo.summary().map_err(|error| {
				tracing::debug!(path = %dir.display(), error = %error, "cannot read git summary");
			})?;
			let info = repo.info();
			let worktree = info.primary_root().map(|primary| Worktree {
				root:    info.repo_root.clone(),
				primary: primary.to_owned(),
			});
			Ok(Some(Checkout { summary, worktree }))
		},
		Ok(_) => Ok(None),
		Err(error) => {
			tracing::debug!(path = %dir.display(), error = %error, "cannot detect repository");
			Err(())
		},
	}
}

#[cfg(all(test, native))]
mod tests {
	use std::process::Command;

	use super::*;

	#[test]
	fn rapid_switch_reuses_summaries_but_stale_and_expired_reads_refresh() {
		let now = Instant::now();
		let a = PathBuf::from("/a");
		let b = PathBuf::from("/b");
		let mut reads = Reads::default();
		let ask = |dir: &PathBuf| Ask { watched: vec![dir.clone()], stale: Vec::new(), seq: 0 };
		assert_eq!(reads.watch(ask(&a), now).0, vec![a.clone()]);
		reads.record(a.clone(), None, now);
		reads.watch(ask(&b), now + Duration::from_secs(1));
		let (due, cached) = reads.watch(ask(&a), now + Duration::from_secs(2));
		assert!(due.is_empty());
		assert_eq!(cached, vec![(a.clone(), None)]);
		reads.watch(ask(&b), now + Duration::from_secs(3));
		reads.watch(
			Ask { watched: vec![b.clone()], stale: vec![a.clone()], seq: 0 },
			now + Duration::from_secs(3),
		);
		assert_eq!(reads.watch(ask(&a), now + Duration::from_secs(4)).0, vec![a.clone()]);
		reads.record(a.clone(), None, now + Duration::from_secs(4));
		reads.watch(ask(&b), now + Duration::from_secs(5));
		assert_eq!(reads.watch(ask(&a), now + POLL + Duration::from_secs(4)).0, vec![a.clone()]);
		reads.watch(ask(&b), now + POLL + Duration::from_secs(5));
		reads.prune(now + POLL + Duration::from_secs(5) + GRACE);
		assert!(!reads.last.contains_key(&a));
		assert_eq!(reads.watched, vec![b]);
	}

	#[test]
	fn closed_panes_leave_no_indefinite_ui_summary_cache() {
		let a = PathBuf::from("/a");
		let b = PathBuf::from("/b");
		let mut info = GitInfo::default();
		info.known.insert(a.clone(), Known {
			checkout: None,
			seen:     Instant::now().checked_sub(GRACE).unwrap(),
		});
		info.watch(vec![b]);
		assert!(!info.has_read(&a));
	}

	#[test]
	fn hidden_summary_cache_is_bounded() {
		let now = Instant::now();
		let mut reads = Reads::default();
		for i in 0..KEEP + 2 {
			let dir = PathBuf::from(format!("/{i}"));
			let at = now + Duration::from_millis(i as u64);
			reads.watch(Ask { watched: vec![dir.clone()], stale: Vec::new(), seq: 0 }, at);
			reads.record(dir, None, at);
			reads.prune(at);
		}
		assert_eq!(reads.last.len(), KEEP);
		assert!(!reads.last.contains_key(Path::new("/0")));
	}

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
		info.start(Wake::Noop);
		info.watch(vec![repo.path().to_path_buf(), plain.path().to_path_buf()]);
		let deadline = Instant::now() + Duration::from_secs(10);
		while !(info.has_read(repo.path()) && info.has_read(plain.path())) {
			assert!(Instant::now() < deadline, "the worker never answered");
			std::thread::sleep(Duration::from_millis(10));
			info.poll();
		}
		let c = info.get(repo.path()).expect("a checkout");
		assert_eq!((c.summary.branch.as_deref(), c.summary.untracked), (Some("main"), 1));
		assert!(info.get(plain.path()).is_none());
	}

	#[cfg(unix)]
	#[test]
	fn a_symlink_into_a_checkouts_subdirectory_finds_the_checkout() {
		let home = tempfile::tempdir().expect("a directory");
		let repo = home.path().join("monorepo");
		std::fs::create_dir_all(repo.join("projects/app")).expect("directories");
		std::fs::create_dir(repo.join(".git")).expect("a .git");
		let link = home.path().join("app");
		std::os::unix::fs::symlink(repo.join("projects/app"), &link).expect("a link");
		let real = std::fs::canonicalize(&repo).expect("its real path");
		assert_eq!(root_of(&link), Some(real));
		assert_eq!(root_of(&repo.join("projects")), Some(repo), "spelled as given when it is there");
		assert_eq!(root_of(home.path()), None);
	}

	#[cfg(unix)]
	#[test]
	fn a_symlink_into_another_checkout_finds_the_one_it_leads_into() {
		let home = tempfile::tempdir().expect("a directory");
		let a = home.path().join("repos/A");
		let b = home.path().join("repos/B");
		std::fs::create_dir_all(a.join(".git")).expect("checkout A");
		std::fs::create_dir_all(b.join(".git")).expect("checkout B");
		std::fs::create_dir(b.join("subdir")).expect("a subdirectory of B");
		let link = a.join("link");
		std::os::unix::fs::symlink(b.join("subdir"), &link).expect("a link from A into B");
		let real_b = std::fs::canonicalize(&b).expect("B's real path");
		assert_eq!(root_of(&link), Some(real_b), "the pane works in B, not A");
		assert_eq!(root_of(&a), Some(a));
	}
}
