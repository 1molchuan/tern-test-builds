//! The background worker: one `git-worker` thread that runs every read and
//! mutation for a repository in FIFO order, off the UI thread.
//!
//! The UI [`Worker::submit`]s [`Job`]s and gets a ticket back; results come
//! back as [`Event`]s tagged with their job's ticket through
//! [`Worker::drain`], and `wake` fires after each so the UI knows to drain.
//! Consecutive queued [`Job::Refresh`]es run once, and a newer diff, detail
//! or file request drops the queued older one of its kind (the UI only wants
//! the latest); a newer diff also cancels the one streaming.

use std::{
	collections::VecDeque,
	mem::Discriminant,
	path::PathBuf,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use parking_lot::{Condvar, Mutex};

use crate::{
	GitConfig, Repo, cache, diff,
	model::{
		Commit, CommitDetail, DiffDoc, DiffRequest, FileDoc, Oid, Operation, RangeDetail, Scope,
		Snapshot, Working,
	},
	ops::{self, Op, Outcome},
	read, redact, stream,
};

/// Commits a snapshot reads until the UI pages for more.
pub const DEFAULT_LIMIT: usize = 500;

/// Commits in a file's history.
const FILE_HISTORY_LIMIT: usize = 2_000;

/// Patch bytes handed to AI prompts.
const PATCH_BYTES: usize = 120_000;

/// Work for the git thread.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Job {
	/// The cached snapshot (provisional) when there is one, then a real
	/// snapshot at the current limit.
	Open,
	/// Re-read everything at `limit` commits (paging doubles it).
	Snapshot {
		/// Commits to read.
		limit: usize,
	},
	/// Status only when no ref moved, else a full snapshot.
	Refresh,
	/// One commit's detail.
	Detail {
		/// The commit.
		id:   Oid,
		/// Also list its whole tree.
		tree: bool,
	},
	/// A range of commits as one change.
	Range {
		/// Oldest selected commit.
		oldest: Oid,
		/// Newest selected commit.
		newest: Oid,
	},
	/// One file's aligned diff, streamed: [`Event::DiffStream`] progress
	/// (the sides' lines as they load), then [`Event::Diff`]. A newer
	/// queued diff cancels it (no `Diff` event then).
	Diff(DiffRequest),
	/// One file whole at its request's new side, with the versions its
	/// changes show against ([`diff::whole`]).
	File(DiffRequest),
	/// The commits that touched a file.
	FileHistory {
		/// Path.
		path: String,
	},
	/// Unified patch text for the AI prompts.
	Patch {
		/// Which trees.
		scope: Scope,
	},
	/// `HEAD`'s subject and body (amend prefill).
	HeadMessage,
	/// Repository preferences (LFS, sparse checkout, git-flow).
	RepoPrefs,
	/// A mutation, followed by a refresh.
	Op(Op),
	/// New call settings for every later job.
	Configure(GitConfig),
}

/// A result from the git thread.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
	/// A full snapshot (provisional when painted from the cache).
	Snapshot(Box<Snapshot>),
	/// Refs unchanged: fresh index and worktree status only.
	Status {
		/// Index and worktree status.
		working:   Working,
		/// The operation in progress.
		operation: Option<Operation>,
	},
	/// A commit's detail.
	Detail(Box<CommitDetail>),
	/// A range's detail.
	Range(Box<RangeDetail>),
	/// Lines of a streaming diff's sides that completed since the last
	/// update; the last one before [`Event::Diff`] is `done`.
	DiffStream(Box<stream::Update>),
	/// A file diff.
	Diff(Box<DiffDoc>),
	/// A file's content.
	File(Box<FileDoc>),
	/// A file's history.
	FileHistory {
		/// The file.
		path:    String,
		/// Newest first.
		commits: Vec<Commit>,
	},
	/// Patch text.
	Patch {
		/// Which trees.
		scope: Scope,
		/// The patch, truncated for prompts.
		text:  String,
	},
	/// `HEAD`'s message.
	HeadMessage {
		/// Subject line.
		subject: String,
		/// Body.
		body:    String,
	},
	/// Repository preferences.
	RepoPrefs(read::RepoPrefs),
	/// A mutation finished.
	Done {
		/// The mutation.
		op:     Op,
		/// Its outcome, or git's error message.
		result: Result<Outcome, String>,
	},
	/// A read failed.
	Failed {
		/// What was being read (`diff`, `snapshot`, …).
		what:  std::borrow::Cow<'static, str>,
		/// The error message.
		error: String,
	},
}

/// Results waiting for the UI, oldest first, with their tickets.
type Inbox = Arc<Mutex<VecDeque<(u64, Event)>>>;

/// Jobs waiting for the thread.
#[derive(Default)]
struct Pending {
	/// Queued jobs with their tickets, oldest first.
	jobs:   VecDeque<(u64, Job)>,
	/// The [`Worker`] was dropped: the thread exits.
	closed: bool,
}

impl Pending {
	/// Queues `job`, dropping queued older jobs it supersedes.
	fn push(&mut self, ticket: u64, job: Job) {
		if let Some(kind) = superseding(&job) {
			self
				.jobs
				.retain(|(_, queued)| superseding(queued) != Some(kind));
		}
		self.jobs.push_back((ticket, job));
	}

	/// The next job; a run of queued refreshes comes out as one carrying the
	/// newest ticket.
	fn pop(&mut self) -> Option<(u64, Job)> {
		let (mut ticket, job) = self.jobs.pop_front()?;
		if job == Job::Refresh {
			while let Some((next, Job::Refresh)) = self.jobs.front() {
				ticket = *next;
				self.jobs.pop_front();
			}
		}
		Some((ticket, job))
	}
}

/// The kind of a job only its newest queued instance matters for.
fn superseding(job: &Job) -> Option<Discriminant<Job>> {
	matches!(job, Job::Diff(_) | Job::Detail { .. } | Job::File(_))
		.then(|| std::mem::discriminant(job))
}

/// The job queue shared with the thread.
#[derive(Default)]
struct Queue {
	/// Pending jobs.
	pending: Mutex<Pending>,
	/// Signalled when a job is queued or the worker closes.
	ready:   Condvar,
}

/// Handle to one repository's git thread; dropping it stops the thread
/// after its current job.
pub struct Worker {
	/// Jobs for the thread.
	queue: Arc<Queue>,
	/// Events for the UI.
	inbox: Inbox,
	/// The last ticket handed out.
	next:  AtomicU64,
}

impl Worker {
	/// Spawns the thread for `repo`, its snapshots reading `limit` commits
	/// until a [`Job::Snapshot`] says otherwise ([`DEFAULT_LIMIT`] for a
	/// new view; a remote engine reopened after a reconnect keeps the
	/// history its view paged in); `wake` runs on the worker thread after
	/// each queued event.
	pub fn spawn(
		repo: Repo,
		cache_dir: Option<PathBuf>,
		limit: usize,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Self {
		let queue = Arc::new(Queue::default());
		let inbox = Inbox::default();
		let mut runner = Runner {
			repo,
			queue: Arc::clone(&queue),
			cache_dir,
			limit: limit.max(1),
			refs_sig: None,
			inbox: Arc::clone(&inbox),
			wake: Box::new(wake),
		};
		let jobs = Arc::clone(&queue);
		std::thread::Builder::new()
			.name(String::from("git-worker"))
			.spawn(move || {
				let _exit = ExitLog;
				tracing::debug!(root = %runner.repo.root.display(), "git worker started");
				while let Some((ticket, job)) = next_job(&jobs) {
					runner.run(ticket, job);
				}
			})
			.expect("spawn the git-worker thread");
		Self { queue, inbox, next: AtomicU64::new(0) }
	}

	/// Queues `job`; returns its ticket (monotonic, per worker). Events carry
	/// their job's ticket.
	pub fn submit(&self, job: Job) -> u64 {
		let ticket = self.next.fetch_add(1, Ordering::Relaxed) + 1;
		self.submit_with(ticket, job);
		ticket
	}

	/// Queues `job` under `ticket`, which its events carry: the tickets of a
	/// remote host's engine ([`Engine`]) are numbered where it is used.
	pub fn submit_with(&self, ticket: u64, job: Job) {
		self.queue.pending.lock().push(ticket, job);
		self.queue.ready.notify_one();
	}

	/// Takes every queued event, oldest first.
	pub fn drain(&self) -> Vec<(u64, Event)> {
		self.inbox.lock().drain(..).collect()
	}
}

/// Where a repository's jobs run: its [`Worker`] on this machine, or a
/// remote host's worker through that host's link
/// ([`crate::repos::Link`]).
pub trait Engine {
	/// Queues `job`; returns its ticket (monotonic, per engine). Events
	/// carry their job's ticket.
	fn submit(&self, job: Job) -> u64;

	/// Takes every event that arrived, oldest first.
	fn drain(&self) -> Vec<(u64, Event)>;
}

impl Engine for Worker {
	fn submit(&self, job: Job) -> u64 {
		Self::submit(self, job)
	}

	fn drain(&self) -> Vec<(u64, Event)> {
		Self::drain(self)
	}
}

/// Logs the worker thread's end: a stop when its [`Worker`] was dropped, an
/// error when a panic unwinds out of a job.
struct ExitLog;

impl Drop for ExitLog {
	fn drop(&mut self) {
		if std::thread::panicking() {
			tracing::error!("git worker died from a panic; the repository stops updating");
		} else {
			tracing::debug!("git worker stopped");
		}
	}
}

/// The name of `job`'s kind, for logs (its fields hold paths and ids).
const fn kind(job: &Job) -> &'static str {
	match job {
		Job::Open => "open",
		Job::Snapshot { .. } => "snapshot",
		Job::Refresh => "refresh",
		Job::Detail { .. } => "detail",
		Job::Range { .. } => "range",
		Job::Diff(_) => "diff",
		Job::File(_) => "file",
		Job::FileHistory { .. } => "file_history",
		Job::Patch { .. } => "patch",
		Job::HeadMessage => "head_message",
		Job::RepoPrefs => "repo_prefs",
		Job::Op(_) => "op",
		Job::Configure(_) => "configure",
	}
}

impl Drop for Worker {
	fn drop(&mut self) {
		self.queue.pending.lock().closed = true;
		self.queue.ready.notify_one();
	}
}

/// Blocks for the next job; `None` once the worker is dropped.
fn next_job(queue: &Queue) -> Option<(u64, Job)> {
	let mut pending = queue.pending.lock();
	loop {
		if pending.closed {
			return None;
		}
		if let Some(next) = pending.pop() {
			return Some(next);
		}
		queue.ready.wait(&mut pending);
	}
}

/// The git thread's state.
struct Runner {
	/// The repository and call settings.
	repo:      Repo,
	/// The job queue (a newer diff cancels a streaming one).
	queue:     Arc<Queue>,
	/// Where snapshots are cached, if anywhere.
	cache_dir: Option<PathBuf>,
	/// Commits per snapshot.
	limit:     usize,
	/// The refs digest of the last real snapshot.
	refs_sig:  Option<u64>,
	/// Events for the UI.
	inbox:     Inbox,
	/// Tells the UI to drain.
	wake:      Box<dyn Fn() + Send + Sync>,
}

impl Runner {
	/// Runs one job.
	fn run(&mut self, ticket: u64, job: Job) {
		let _span = tracing::debug_span!("git_job", kind = kind(&job), ticket).entered();
		if let Job::Op(op) = &job {
			tracing::debug!(kind = ops::kind(op), ticket, "git operation");
		} else {
			tracing::debug!(kind = kind(&job), ticket, "git job");
		}
		let repo = &self.repo;
		let event = match job {
			Job::Open => {
				let cached = self
					.cache_dir
					.as_deref()
					.and_then(|dir| cache::load(dir, &repo.root));
				if let Some(cached) = cached {
					self.emit(ticket, Event::Snapshot(Box::new(cached)));
				}
				return self.snapshot(ticket);
			},
			Job::Snapshot { limit } => {
				self.limit = limit.max(1);
				return self.snapshot(ticket);
			},
			Job::Refresh => return self.refresh(ticket),
			Job::Op(op) => {
				let result = ops::execute(repo, &op).map_err(|error| error.to_string());
				self.emit(ticket, Event::Done { op, result });
				return self.refresh(ticket);
			},
			Job::Configure(config) => {
				self.repo.config = config;
				return;
			},
			Job::Detail { id, tree } => read::commit_detail(repo, &id, tree)
				.map(|detail| Event::Detail(Box::new(detail)))
				.map_err(|error| ("detail", error)),
			Job::Range { oldest, newest } => read::range_detail(repo, &oldest, &newest)
				.map(|range| Event::Range(Box::new(range)))
				.map_err(|error| ("range", error)),
			Job::Diff(request) => return self.diff(ticket, &request),
			Job::File(request) => diff::whole(repo, &request)
				.map(|doc| Event::File(Box::new(doc)))
				.map_err(|error| ("file", error)),
			Job::FileHistory { path } => read::file_history(repo, &path, FILE_HISTORY_LIMIT)
				.map(|commits| Event::FileHistory { path, commits })
				.map_err(|error| ("file history", error)),
			Job::Patch { scope } => read::patch(repo, &scope, PATCH_BYTES)
				.map(|text| Event::Patch { scope, text })
				.map_err(|error| ("patch", error)),
			Job::HeadMessage => read::head_message(repo)
				.map(|(subject, body)| Event::HeadMessage { subject, body })
				.map_err(|error| ("head message", error)),
			Job::RepoPrefs => read::repo_prefs(repo)
				.map(Event::RepoPrefs)
				.map_err(|error| ("repository preferences", error)),
		};
		let event = event.unwrap_or_else(|(what, error)| Event::Failed {
			what:  what.into(),
			error: error.to_string(),
		});
		self.emit(ticket, event);
	}

	/// Reads and queues a full snapshot, then caches it.
	fn snapshot(&mut self, ticket: u64) {
		let snapshot = match read::snapshot(&self.repo, self.limit) {
			Ok(snapshot) => snapshot,
			Err(error) => {
				let error = error.to_string();
				return self.emit(ticket, Event::Failed { what: "snapshot".into(), error });
			},
		};
		self.refs_sig = Some(snapshot.refs_sig);
		let Some(dir) = self.cache_dir.clone() else {
			return self.emit(ticket, Event::Snapshot(Box::new(snapshot)));
		};
		self.emit(ticket, Event::Snapshot(Box::new(snapshot.clone())));
		// Best effort: a failed cache write only costs the next launch its
		// instant paint.
		if let Err(error) = cache::store(&dir, &snapshot) {
			tracing::warn!(dir = %dir.display(), error = %error, "cannot write the snapshot cache");
		}
	}

	/// Status alone when no ref moved since the last snapshot, else a new
	/// snapshot.
	fn refresh(&mut self, ticket: u64) {
		match read::refs_signature(&self.repo) {
			Ok(sig) if self.refs_sig == Some(sig) => {
				let event = match read::status(&self.repo) {
					Ok((working, operation)) => Event::Status { working, operation },
					Err(error) => Event::Failed { what: "status".into(), error: error.to_string() },
				};
				self.emit(ticket, event);
			},
			Ok(_) => self.snapshot(ticket),
			Err(error) => {
				self.emit(ticket, Event::Failed { what: "refresh".into(), error: error.to_string() });
			},
		}
	}

	/// Streams a diff: progress events, then the doc (nothing once a newer
	/// diff is queued or the worker closed).
	fn diff(&self, ticket: u64, request: &DiffRequest) {
		let queue = &self.queue;
		let superseded = || {
			let pending = queue.pending.lock();
			pending.closed
				|| pending
					.jobs
					.iter()
					.any(|(_, job)| matches!(job, Job::Diff(_)))
		};
		let mut progress = |update| self.emit(ticket, Event::DiffStream(Box::new(update)));
		let event = match stream::diff(&self.repo, request, &superseded, &mut progress) {
			Ok(Some(doc)) => Event::Diff(Box::new(doc)),
			Ok(None) => return,
			Err(error) => Event::Failed { what: "diff".into(), error: error.to_string() },
		};
		self.emit(ticket, event);
	}

	/// Queues `event` for the UI and wakes it.
	fn emit(&self, ticket: u64, event: Event) {
		match &event {
			Event::Failed { what, error } => {
				tracing::warn!(what = %what, ticket, error = %redact(error), "git read failed");
			},
			Event::Done { op, result: Err(error) } => {
				tracing::warn!(
					kind = ops::kind(op),
					ticket,
					error = %redact(error),
					"git operation failed"
				);
			},
			_ => {},
		}
		self.inbox.lock().push_back((ticket, event));
		(self.wake)();
	}
}

#[cfg(test)]
mod tests {
	use std::{
		sync::atomic::AtomicUsize,
		time::{Duration, Instant},
	};

	use super::*;
	use crate::ops::tests::TempRepo;

	/// Drains `worker` until `done` accepts the events so far (10 s cap).
	fn drain_until(worker: &Worker, done: impl Fn(&[(u64, Event)]) -> bool) -> Vec<(u64, Event)> {
		let deadline = Instant::now() + Duration::from_secs(10);
		let mut events = Vec::new();
		while !done(&events) {
			assert!(Instant::now() < deadline, "timed out; got {events:?}");
			events.extend(worker.drain());
			std::thread::sleep(Duration::from_millis(5));
		}
		events
	}

	#[test]
	fn open_then_op_reports_snapshot_done_and_status() {
		let t = TempRepo::with_commit();
		t.write("b.txt", "b\n");
		let wakes = Arc::new(AtomicUsize::new(0));
		let counter = Arc::clone(&wakes);
		let worker = Worker::spawn(t.repo.clone(), None, DEFAULT_LIMIT, move || {
			counter.fetch_add(1, Ordering::SeqCst);
		});
		let open = worker.submit(Job::Open);
		let stage = worker.submit(Job::Op(Op::Stage(vec![String::from("b.txt")])));
		assert!(stage > open);

		// Done, then the refresh's event, both under the op's ticket.
		let events = drain_until(&worker, |events| {
			events
				.iter()
				.any(|(t, e)| *t == stage && !matches!(e, Event::Done { .. }))
		});
		let snapshot = events.iter().find_map(|(ticket, event)| match event {
			Event::Snapshot(snapshot) if *ticket == open => Some(snapshot),
			_ => None,
		});
		assert!(snapshot.is_some_and(|s| !s.provisional && s.commits.len() == 1));
		let done = events.iter().find_map(|(ticket, event)| match event {
			Event::Done { op, result } if *ticket == stage => Some((op, result)),
			_ => None,
		});
		let (op, result) = done.expect("Done for the op");
		assert_eq!(*op, Op::Stage(vec![String::from("b.txt")]));
		assert!(result.is_ok(), "{result:?}");
		// The refresh after the op sees b.txt staged without re-reading history.
		let status = events.iter().rev().find_map(|(ticket, event)| match event {
			Event::Status { working, .. } if *ticket == stage => Some(working),
			_ => None,
		});
		assert!(status.is_some_and(|w| w.staged().any(|f| f.path == "b.txt")));
		assert!(wakes.load(Ordering::SeqCst) >= events.len());
	}

	#[test]
	fn failed_op_and_read_are_reported() {
		let t = TempRepo::with_commit();
		let worker = Worker::spawn(t.repo.clone(), None, DEFAULT_LIMIT, || {});
		let op = worker.submit(Job::Op(Op::DeleteBranches(vec![String::from("main")])));
		let detail = worker.submit(Job::Detail { id: String::from("0000000"), tree: false });
		let events = drain_until(&worker, |events| events.iter().any(|(t, _)| *t == detail));
		assert!(
			events
				.iter()
				.any(|(t, e)| *t == op && matches!(e, Event::Done { result: Err(_), .. }))
		);
		assert!(
			events.iter().any(
				|(t, e)| *t == detail && matches!(e, Event::Failed { what, .. } if what == "detail")
			)
		);
	}

	#[test]
	fn open_paints_the_cache_first() {
		let t = TempRepo::with_commit();
		let cache_dir = t.dir.join("cache");
		let first = Worker::spawn(t.repo.clone(), Some(cache_dir.clone()), DEFAULT_LIMIT, || {});
		let open = first.submit(Job::Open);
		// The cache is written after the snapshot event; a later job's event
		// proves the store finished.
		let after = first.submit(Job::HeadMessage);
		let events = drain_until(&first, |events| events.iter().any(|(t, _)| *t == after));
		assert!(
			matches!(events.first(), Some((t, Event::Snapshot(s))) if *t == open && !s.provisional)
		);
		drop(first);

		let second = Worker::spawn(t.repo.clone(), Some(cache_dir), DEFAULT_LIMIT, || {});
		second.submit(Job::Open);
		let events = drain_until(&second, |events| {
			events
				.iter()
				.filter(|(_, e)| matches!(e, Event::Snapshot(_)))
				.count()
				== 2
		});
		let flags: Vec<bool> = events
			.iter()
			.filter_map(|(_, e)| match e {
				Event::Snapshot(s) => Some(s.provisional),
				_ => None,
			})
			.collect();
		assert_eq!(flags, [true, false]);
	}

	#[test]
	fn refreshes_coalesce_and_newer_reads_supersede() {
		let diff = |path: &str| {
			Job::Diff(DiffRequest {
				path:       path.to_owned(),
				old_path:   None,
				scope:      Scope::Unstaged,
				whitespace: Default::default(),
			})
		};
		let mut pending = Pending::default();
		pending.push(1, Job::Refresh);
		pending.push(2, Job::Refresh);
		pending.push(3, diff("a"));
		pending.push(4, Job::Detail { id: String::from("x"), tree: false });
		pending.push(5, Job::Refresh);
		pending.push(6, diff("b"));
		pending.push(7, Job::Refresh);

		assert_eq!(pending.pop(), Some((2, Job::Refresh)));
		assert_eq!(pending.pop(), Some((4, Job::Detail { id: String::from("x"), tree: false })));
		// Refresh 5 no longer neighbors 7 once diff 6 sits between them.
		assert_eq!(pending.pop(), Some((5, Job::Refresh)));
		assert_eq!(pending.pop(), Some((6, diff("b"))));
		assert_eq!(pending.pop(), Some((7, Job::Refresh)));
		assert_eq!(pending.pop(), None);
	}
}
