//! Git facts for pane headers: the branch and change counts of each
//! visible pane's working directory, and the linked worktree it is in, read
//! off the UI thread.
//!
//! [`stencil_vcs`] finds the checkout (a filesystem walk, so a directory
//! outside any repository never runs git, and a pure Jujutsu workspace shows
//! no git part) and summarizes it (`GitRepo::summary`: one `git status` of
//! the whole checkout, which every directory in it shares). One worker
//! thread does the reading. The session tells it which directories are on
//! screen once per poll ([`GitInfo::watch`]); one coming into sight reuses a
//! recent read of its checkout, otherwise it is read then. A command
//! finishing marks its directory to read again ([`GitInfo::refresh`]), and
//! the mark travels with the next watch, so one poll's reasons for reading a
//! checkout cost one `git status`. The worker also reads every watched
//! checkout each [`POLL`] (edits from an editor or another window).
//!
//! Reads are spaced by what they cost: a checkout whose last `git status`
//! took `t` (one that timed out included) is polled again no sooner than
//! `t × POLL_SHARE` after it ended, and read for a mark no sooner than
//! `t × REST` after, so a large tree on a slow disk is not scanned back to
//! back. Recent hidden directories are retained without polling for
//! [`GRACE`]. A directory coming into sight is always sent, after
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
#[cfg(native)]
use stencil_vcs::git::GitRepo;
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

/// How often the worker reads a watched checkout again, at most.
pub const POLL: Duration = Duration::from_secs(10);

/// A checkout's polls take at most `1 / POLL_SHARE` of the time: one whose
/// last read took `t` is polled again no sooner than `t × POLL_SHARE` after
/// it ended (a `git status` timed out at 5 s, every 100 s).
#[cfg(native)]
const POLL_SHARE: u32 = 20;

/// A mark reads a checkout again no sooner than this many times its last
/// read's duration after that read ended, as the Files pane spaces its
/// status runs.
#[cfg(native)]
const REST: u32 = 4;

/// Past this many remembered directories, the ones out of sight are
/// forgotten.
const KEEP: usize = 64;

/// How long an off-screen directory's summary stays warm.
const GRACE: Duration = Duration::from_secs(30);

#[cfg(native)]
struct Cached {
	/// What it shows (`None`: outside a checkout), once `known`.
	shows:     Option<Checkout>,
	/// A read of it worked: `shows` holds its result.
	known:     bool,
	/// The root of the checkout holding it, as last found.
	root:      Option<PathBuf>,
	/// When it was last looked at.
	read_at:   Instant,
	hidden_at: Option<Instant>,
	/// A finished command asked to read it again.
	stale:     bool,
}

#[cfg(native)]
impl Cached {
	/// A directory not read yet, `stale` when a mark asks for it.
	const fn new(now: Instant, stale: bool) -> Self {
		Self { shows: None, known: false, root: None, read_at: now, hidden_at: None, stale }
	}
}

/// One checkout's last read, which its directories share.
#[cfg(native)]
struct Run {
	/// What it showed at the last read that worked; `None` before one did.
	checkout: Option<Checkout>,
	/// When the last read ended, whether or not it worked.
	ended:    Instant,
	/// How long that read took.
	took:     Duration,
}

#[cfg(native)]
impl Run {
	/// When a mark may read it again ([`REST`]).
	fn rested(&self) -> Instant {
		self.ended + self.took * REST
	}

	/// When it is read again unasked ([`POLL`], [`POLL_SHARE`]).
	fn next_poll(&self) -> Instant {
		self.ended + POLL.max(self.took * POLL_SHARE)
	}
}

/// Scheduling state, separate from I/O so transitions can be tested with
/// a deterministic clock.
#[cfg(native)]
#[derive(Default)]
struct Reads {
	watched: Vec<PathBuf>,
	last:    HashMap<PathBuf, Cached>,
	/// The checkouts of the remembered directories, by root.
	runs:    HashMap<PathBuf, Run>,
}

#[cfg(native)]
impl Reads {
	/// Takes `ask`'s directories on screen and read-again marks; returns
	/// what those coming into sight showed when last read.
	fn watch(&mut self, ask: Ask, now: Instant) -> Vec<Found> {
		for (dir, entry) in &mut self.last {
			if ask.watched.contains(dir) {
				entry.hidden_at = None;
			} else {
				entry.hidden_at.get_or_insert(now);
			}
			entry.stale |= ask.stale.contains(dir);
		}
		// A mark on a directory new here: its checkout's last read may predate
		// the command.
		for dir in &ask.stale {
			if ask.watched.contains(dir) && !self.last.contains_key(dir) {
				self.last.insert(dir.clone(), Cached::new(now, true));
			}
		}
		self.prune(now);
		let cached = ask
			.watched
			.iter()
			.filter(|dir| !self.watched.contains(dir))
			.filter_map(|dir| {
				let entry = self.last.get(dir).filter(|entry| entry.known)?;
				Some((dir.clone(), entry.shows.clone()))
			})
			.collect();
		self.watched = ask.watched;
		cached
	}

	/// When watched `dir` is read next: at once before its first read, and
	/// when marked outside a checkout; marked, once its checkout rested;
	/// otherwise at its checkout's next poll ([`POLL`] after the last look
	/// outside one).
	fn due_at(&self, dir: &Path, now: Instant) -> Instant {
		let Some(entry) = self.last.get(dir) else {
			return now;
		};
		match (entry.root.as_ref().and_then(|root| self.runs.get(root)), entry.stale) {
			(Some(run), true) => run.rested(),
			(Some(run), false) => run.next_poll(),
			(None, true) => now,
			(None, false) => entry.read_at + POLL,
		}
	}

	/// When the next watched directory falls due; `None` with none watched.
	fn next_due(&self, now: Instant) -> Option<Instant> {
		self.watched.iter().map(|dir| self.due_at(dir, now)).min()
	}

	/// Whether every read a mark asked of a watched directory was done.
	fn answered(&self) -> bool {
		self
			.watched
			.iter()
			.all(|dir| self.last.get(dir).is_none_or(|entry| !entry.stale))
	}

	/// Reads the watched directories due at `now`: `locate` finds each one's
	/// checkout (its root, and what `summarize` reads), and each checkout is
	/// read once, unless its last read is fresh and none of its directories
	/// is marked. `summarize` says how long its read took. Returns the
	/// watched directories that show something new.
	fn read_due<R>(
		&mut self,
		now: Instant,
		locate: impl Fn(&Path) -> Result<Option<(PathBuf, R)>, ()>,
		mut summarize: impl FnMut(&R) -> (Result<Checkout, ()>, Duration),
		mut warm: impl FnMut(Found),
	) -> Vec<Found> {
		let due: Vec<PathBuf> = self
			.watched
			.iter()
			.filter(|dir| self.due_at(dir, now) <= now)
			.cloned()
			.collect();
		let mut found = Vec::new();
		// Each checkout to read: its root, what reads it, whether marked.
		let mut checkouts: Vec<(PathBuf, R, bool)> = Vec::new();
		for dir in due {
			let located = locate(&dir);
			let entry = self
				.last
				.entry(dir.clone())
				.or_insert_with(|| Cached::new(now, false));
			let marked = std::mem::take(&mut entry.stale);
			entry.read_at = now;
			match located {
				Ok(Some((root, repo))) => {
					// A cd can arrive with a refresh mark. Publish the last
					// shared read as soon as discovery confirms the worktree,
					// before waiting for a potentially slow status.
					if entry.root.as_ref() != Some(&root)
						&& let Some(checkout) = self.runs.get(&root).and_then(|r| r.checkout.as_ref())
					{
						entry.known = true;
						entry.shows = Some(checkout.clone());
						warm((dir, entry.shows.clone()));
					}
					entry.root = Some(root.clone());
					match checkouts.iter_mut().find(|(known, ..)| *known == root) {
						Some((.., any)) => *any |= marked,
						None => checkouts.push((root, repo, marked)),
					}
				},
				Ok(None) => {
					entry.root = None;
					if !entry.known || entry.shows.is_some() {
						entry.known = true;
						entry.shows = None;
						found.push((dir, None));
					}
				},
				// Looked for again at the next poll.
				Err(()) => {},
			}
		}
		let mut clock = now;
		for (root, repo, marked) in checkouts {
			let fresh = self
				.runs
				.get(&root)
				.is_some_and(|run| !marked && now < run.next_poll());
			if !fresh {
				let (result, took) = summarize(&repo);
				clock += took;
				// A failed read keeps the last result.
				let checkout = result
					.ok()
					.or_else(|| self.runs.get(&root).and_then(|run| run.checkout.clone()));
				self
					.runs
					.insert(root.clone(), Run { checkout, ended: clock, took });
			}
			let shows = self.runs.get(&root).and_then(|run| run.checkout.clone());
			for (dir, entry) in &mut self.last {
				if entry.root.as_ref() != Some(&root) {
					continue;
				}
				// Marks made before this read are answered by it.
				entry.stale &= fresh;
				if let Some(checkout) = &shows
					&& (!entry.known || entry.shows.as_ref() != Some(checkout))
				{
					entry.known = true;
					entry.shows = Some(checkout.clone());
					if self.watched.contains(dir) {
						found.push((dir.clone(), Some(checkout.clone())));
					}
				}
			}
		}
		self.prune(now);
		found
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
		let last = &self.last;
		self
			.runs
			.retain(|root, _| last.values().any(|entry| entry.root.as_ref() == Some(root)));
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
	revision: u64,
}

/// One published directory result. A negative result supersedes an old
/// prompt's branch just as a new checkout does.
#[derive(Clone, Copy)]
pub(crate) struct Reading<'a> {
	/// Stable until this directory's git facts change.
	pub revision: u64,
	/// Absent outside a checkout.
	pub summary:  Option<&'a Summary>,
}

/// What the view knows, and the line to the worker.
#[derive(Default)]
pub struct GitInfo {
	/// Requests to the worker, once it runs.
	#[cfg(native)]
	tx:       Option<Sender<Ask>>,
	/// Its results.
	#[cfg(native)]
	rx:       Option<Receiver<Found>>,
	/// The latest result per directory.
	known:    HashMap<PathBuf, Known>,
	/// Identifies changed results, including after a directory was evicted.
	#[cfg(native)]
	revision: u64,
	/// The directories on screen, as last told.
	watched:  Vec<PathBuf>,
	/// Watched directories to read again, sent with the next watch.
	#[cfg(native)]
	stale:    Vec<PathBuf>,
	/// The number of the last ask sent.
	#[cfg(native)]
	sent:     u64,
	/// The number of the last ask the worker answered (its results sent),
	/// shared with it.
	#[cfg(native)]
	done:     Arc<AtomicU64>,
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

	/// The same live summary the pane header uses, including its revision
	/// so the prompt needn't reformat unchanged segments every frame.
	pub(crate) fn reading(&self, dir: &Path) -> Option<Reading<'_>> {
		let entry = self.known.get(dir)?;
		Some(Reading {
			revision: entry.revision,
			summary:  entry.checkout.as_ref().map(|c| &c.summary),
		})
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

	/// Names the directories on screen: recent summaries of their checkouts
	/// are reused; new and expired directories are read now, and
	/// [`Self::refresh`]-marked ones once their checkout's last read rested.
	/// Only those on screen are polled ([`POLL`], less often when slow).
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
			if let Some(entry) = self.known.get_mut(&dir)
				&& entry.checkout == checkout
			{
				entry.seen = Instant::now();
				continue;
			}
			changed = true;
			self.revision += 1;
			self
				.known
				.insert(dir, Known { checkout, seen: Instant::now(), revision: self.revision });
		}
		changed
	}
}

/// The worker: reads what is asked for, and the watched checkouts as they
/// fall due ([`Reads::read_due`]), sending what changed; stops when the
/// view goes.
#[cfg(native)]
fn work(asks: &Receiver<Ask>, results: &Sender<Found>, wake: &Wake, done: &AtomicU64) {
	let mut reads = Reads::default();
	let mut asked = 0;
	loop {
		let first = match reads.next_due(Instant::now()) {
			Some(at) => match asks.recv_timeout(at.saturating_duration_since(Instant::now())) {
				Ok(ask) => Some(ask),
				Err(RecvTimeoutError::Timeout) => None,
				Err(RecvTimeoutError::Disconnected) => return,
			},
			None => match asks.recv() {
				Ok(ask) => Some(ask),
				Err(_) => return,
			},
		};
		let mut found = Vec::new();
		// Whatever queued up meanwhile joins this round.
		for ask in first.into_iter().chain(asks.try_iter()) {
			asked = ask.seq;
			found.extend(reads.watch(ask, Instant::now()));
		}
		found.extend(reads.read_due(
			Instant::now(),
			locate,
			|repo: &Arc<GitRepo>| summarize(repo),
			|warm| {
				if results.send(warm).is_ok() {
					wake.wake();
				}
			},
		));
		let sent = !found.is_empty();
		for found in found {
			if results.send(found).is_err() {
				return;
			}
		}
		// After the results: a reader seeing the number finds them queued.
		// A mark waiting for its checkout to rest holds it back.
		if reads.answered() {
			done.store(asked, Ordering::Release);
		}
		if sent {
			wake.wake();
		}
	}
}

/// The git checkout holding `dir`: its root and repository; `Ok(None)`
/// outside one (a pure Jujutsu workspace included), `Err` (already logged)
/// when it could not be looked for.
#[cfg(native)]
fn locate(dir: &Path) -> Result<Option<(PathBuf, Arc<GitRepo>)>, ()> {
	match stencil_vcs::detect(dir) {
		Ok(Some(stencil_vcs::Repo::Git(repo))) => Ok(Some((repo.root().to_path_buf(), repo))),
		Ok(_) => Ok(None),
		Err(error) => {
			tracing::debug!(path = %dir.display(), error = %error, "cannot detect repository");
			Err(())
		},
	}
}

/// What `repo` shows (one `git status`), `Err` (already logged) when the
/// read failed or timed out; and how long reading took.
#[cfg(native)]
fn summarize(repo: &GitRepo) -> (Result<Checkout, ()>, Duration) {
	let root = repo.root();
	let _span = tracing::debug_span!("git_summary", path = %root.display()).entered();
	let started = Instant::now();
	let summary = repo.summary();
	let took = started.elapsed();
	let checkout = summary
		.map(|summary| {
			let info = repo.info();
			let worktree = info.primary_root().map(|primary| Worktree {
				root:    info.repo_root.clone(),
				primary: primary.to_owned(),
			});
			Checkout { summary, worktree }
		})
		.map_err(|error| {
			tracing::debug!(path = %root.display(), error = %error, "cannot read git summary");
		});
	(checkout, took)
}

#[cfg(all(test, native))]
mod tests {
	use std::process::Command;

	use super::*;

	fn checkout() -> Checkout {
		Checkout { summary: Summary::default(), worktree: None }
	}

	/// Each directory its own checkout.
	fn own(dir: &Path) -> PathBuf {
		dir.to_path_buf()
	}

	/// A round of [`Reads::read_due`] at `at`, `root` naming each
	/// directory's checkout and every read answering `read`; the checkouts
	/// read.
	fn round(
		reads: &mut Reads,
		at: Instant,
		root: fn(&Path) -> PathBuf,
		read: &(Result<Checkout, ()>, Duration),
	) -> Vec<PathBuf> {
		let mut summarized = Vec::new();
		reads.read_due(
			at,
			|dir| Ok(Some((root(dir), root(dir)))),
			|checkout: &PathBuf| {
				summarized.push(checkout.clone());
				read.clone()
			},
			|_| {},
		);
		summarized
	}

	#[test]
	fn rapid_switch_reuses_summaries_but_stale_and_expired_reads_refresh() {
		let now = Instant::now();
		let at = |secs| now + Duration::from_secs(secs);
		let a = PathBuf::from("/a");
		let b = PathBuf::from("/b");
		let mut reads = Reads::default();
		let ask = |dir: &PathBuf, stale: &[PathBuf]| Ask {
			watched: vec![dir.clone()],
			stale:   stale.to_vec(),
			seq:     0,
		};
		let quick = (Ok(checkout()), Duration::ZERO);
		reads.watch(ask(&a, &[]), now);
		assert_eq!(round(&mut reads, now, own, &quick), vec![a.clone()]);
		reads.watch(ask(&b, &[]), at(1));
		assert_eq!(round(&mut reads, at(1), own, &quick), vec![b.clone()]);
		assert_eq!(reads.watch(ask(&a, &[]), at(2)), vec![(a.clone(), Some(checkout()))]);
		assert!(round(&mut reads, at(2), own, &quick).is_empty());
		reads.watch(ask(&b, std::slice::from_ref(&a)), at(3));
		assert!(round(&mut reads, at(3), own, &quick).is_empty(), "a hidden mark waits");
		reads.watch(ask(&a, &[]), at(4));
		assert_eq!(round(&mut reads, at(4), own, &quick), vec![a.clone()]);
		reads.watch(ask(&b, &[]), at(5));
		assert!(round(&mut reads, at(5), own, &quick).is_empty());
		reads.watch(ask(&a, &[]), at(4) + POLL);
		assert_eq!(round(&mut reads, at(4) + POLL, own, &quick), vec![a.clone()]);
		reads.watch(ask(&b, &[]), at(5) + POLL);
		reads.prune(at(5) + POLL + GRACE);
		assert!(!reads.last.contains_key(&a));
		assert_eq!(reads.watched, vec![b]);
	}

	#[test]
	fn a_slow_checkout_is_read_once_for_all_its_panes_and_spaced_by_its_cost() {
		// Three panes in one checkout whose `git status` times out at 5 s,
		// as a large tree on a slow disk does.
		let now = Instant::now();
		let secs = Duration::from_secs;
		let tmp = PathBuf::from("/tmp");
		let panes = vec![tmp.clone(), tmp.join("a"), tmp.join("b")];
		let in_tmp = |_: &Path| PathBuf::from("/tmp");
		let timeout = (Err(()), secs(5));
		let mut reads = Reads::default();
		reads.watch(Ask { watched: panes.clone(), stale: Vec::new(), seq: 1 }, now);
		assert_eq!(round(&mut reads, now, in_tmp, &timeout), vec![tmp.clone()]);
		let ended = now + secs(5);
		assert_eq!(reads.next_due(ended), Some(ended + secs(100)), "polled 5 % of the time");
		assert!(round(&mut reads, ended + POLL, in_tmp, &timeout).is_empty());
		// A command finishing in one pane reads it once the checkout rested.
		reads.watch(Ask { watched: panes.clone(), stale: vec![panes[1].clone()], seq: 2 }, ended);
		assert!(round(&mut reads, ended + secs(1), in_tmp, &timeout).is_empty());
		assert!(!reads.answered(), "the mark is still owed");
		assert_eq!(reads.next_due(ended + secs(1)), Some(ended + secs(20)));
		assert_eq!(round(&mut reads, ended + secs(20), in_tmp, &timeout), vec![tmp]);
		assert!(reads.answered());
	}

	#[test]
	fn a_pane_moving_in_a_checkout_reuses_its_read_unless_a_command_marked_it() {
		let now = Instant::now();
		let later = now + Duration::from_secs(1);
		let repo = PathBuf::from("/r");
		let (sub, deeper) = (repo.join("sub"), repo.join("sub/x"));
		let in_repo = |_: &Path| PathBuf::from("/r");
		let quick = (Ok(checkout()), Duration::ZERO);
		let mut reads = Reads::default();
		let ask = |pane: &PathBuf, stale: Vec<PathBuf>| Ask {
			watched: vec![repo.clone(), pane.clone()],
			stale,
			seq: 0,
		};
		reads.watch(Ask { watched: vec![repo.clone()], stale: Vec::new(), seq: 0 }, now);
		assert_eq!(round(&mut reads, now, in_repo, &quick), vec![repo.clone()]);
		assert!(reads.watch(ask(&sub, Vec::new()), later).is_empty());
		assert!(round(&mut reads, later, in_repo, &quick).is_empty(), "`cd sub` runs no git");
		// `cd x && git commit`: the new directory is marked before its first
		// read.
		reads.watch(ask(&deeper, vec![deeper.clone()]), later);
		let (tx, rx) = flume::unbounded();
		let mut updated = checkout();
		updated.summary.staged = 2;
		let changed = reads.read_due(
			later,
			|dir| Ok(Some((in_repo(dir), ()))),
			|()| {
				assert_eq!(rx.try_recv().unwrap(), (deeper.clone(), Some(checkout())));
				(Ok(updated.clone()), Duration::from_secs(2))
			},
			|warm| tx.send(warm).unwrap(),
		);
		assert!(changed.contains(&(deeper, Some(updated))));
	}

	#[test]
	fn closed_panes_leave_no_indefinite_ui_summary_cache() {
		let a = PathBuf::from("/a");
		let b = PathBuf::from("/b");
		let mut info = GitInfo::default();
		info.known.insert(a.clone(), Known {
			checkout: None,
			seen:     Instant::now().checked_sub(GRACE).unwrap(),
			revision: 1,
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
			reads.watch(Ask { watched: vec![dir], stale: Vec::new(), seq: 0 }, at);
			round(&mut reads, at, own, &(Ok(checkout()), Duration::ZERO));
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
