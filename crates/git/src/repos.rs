//! Every open repository of a window, keyed by its root, with the
//! notifications, the AI provider and clone/init jobs they share.
//!
//! Views never mutate state from background results: workers, the AI thread
//! and clone/init threads only queue results and wake the window;
//! [`Repos::poll`] applies them on the UI thread and the views re-render
//! from the repositories. Every git block and Files tab showing one
//! repository shares its [`RepoSession`] (selection, open file, …).
//!
//! Nothing here runs git on the UI thread: [`Repos::open`] finds a
//! directory's worktree on a thread of its own and remembers the answer,
//! so a directory asked about again resolves at once.

use std::{
	collections::{BTreeMap, BTreeSet},
	path::{Path, PathBuf},
	sync::Arc,
	time::Instant,
};

use parking_lot::Mutex;

use crate::{
	Waker,
	ai::{Ai, AiEvent, AiReply, AiTask},
	model::{PullMode, Scope, Whitespace},
	notes::{Level, Notes},
	ops::Op,
	repo::{AiAsk, AiState, Quiet, RepoSession},
	settings::GitSettings,
};

/// The note detail shown when an AI action runs without a provider.
const AI_UNCONFIGURED: &str = "set an endpoint in Settings › Git › AI or TERN_AI_ENDPOINT";

/// One open repository.
struct Entry {
	/// Its session.
	repo:       RepoSession,
	/// Auto-fetch clock: when this repository last fetched on its own.
	auto_fetch: Instant,
}

/// A finished clone or init.
enum Created {
	/// The repository at this root.
	Ok(PathBuf),
	/// Why it failed.
	Err(String),
}

/// Where the repository holding a directory stands ([`Repos::open`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opening {
	/// Open at this root (its worktree's toplevel).
	Open(PathBuf),
	/// Its worktree is being found off the UI thread; [`Repos::poll`] opens
	/// it and reports the change.
	Finding,
	/// Not inside a git worktree, or git could not tell: why.
	Failed(String),
}

impl Opening {
	/// The root, once open.
	pub fn root(self) -> Option<PathBuf> {
		match self {
			Self::Open(root) => Some(root),
			Self::Finding | Self::Failed(_) => None,
		}
	}
}

/// What finding a directory's worktree gave: its root, or why not.
type Found = Result<PathBuf, String>;

/// What [`Repos::poll`] applied.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Polled {
	/// Something the views show changed (a repository, a note, a clone).
	pub changed: bool,
	/// Roots a clone or init just created and opened.
	pub created: Vec<PathBuf>,
}

/// The open repositories of one window.
pub struct Repos {
	/// Notifications (the host drains them into toasts).
	pub notes:    Notes,
	/// A clone or init in progress (its label).
	pub creating: Option<String>,
	/// Bumped on every change the views render.
	pub version:  u64,
	/// Open repositories by root.
	entries:      BTreeMap<PathBuf, Entry>,
	/// The AI provider.
	ai:           Ai,
	/// AI tickets in flight: (ticket, repository root).
	ai_tickets:   Vec<(u64, PathBuf)>,
	/// Finished clones and inits.
	created:      Arc<Mutex<Vec<Created>>>,
	/// What finding each directory's worktree gave ([`Self::open`]);
	/// failures are forgotten when the settings change.
	found:        BTreeMap<PathBuf, Found>,
	/// Directories whose worktree is being found.
	finding:      BTreeSet<PathBuf>,
	/// Finished finds, queued by their threads.
	finds:        Arc<Mutex<Vec<(PathBuf, Found)>>>,
	/// Wakes the window.
	waker:        Waker,
	/// Where snapshot caches live; `None` caches nothing.
	cache:        Option<PathBuf>,
	/// The settings last configured.
	settings:     GitSettings,
}

impl Repos {
	/// Starts with no repository open. `cache` is where snapshot caches
	/// live; `None` caches nothing (ephemeral, headless sessions).
	pub fn new(settings: &GitSettings, waker: Waker, cache: Option<PathBuf>) -> Self {
		Self {
			notes: Notes::default(),
			creating: None,
			version: 1,
			entries: BTreeMap::new(),
			ai: Ai::spawn(settings.ai_config(), waker.callback()),
			ai_tickets: Vec::new(),
			created: Arc::new(Mutex::new(Vec::new())),
			found: BTreeMap::new(),
			finding: BTreeSet::new(),
			finds: Arc::new(Mutex::new(Vec::new())),
			waker,
			cache,
			settings: settings.clone(),
		}
	}

	/// Wakes the window from background threads.
	pub const fn waker(&self) -> &Waker {
		&self.waker
	}

	/// The settings last configured.
	pub const fn settings(&self) -> &GitSettings {
		&self.settings
	}

	/// Applies changed settings: git configuration, the AI provider, the
	/// history depth and diff whitespace, in every repository.
	pub fn configure(&mut self, settings: &GitSettings) {
		self.settings = settings.clone();
		let config = settings.git_config();
		tracing::debug!(
			repositories = self.entries.len(),
			profile_selected = settings.profile.is_some(),
			identity_complete = settings.identity().is_some(),
			custom_git = settings.use_git_executable,
			"git settings applied"
		);
		for entry in self.entries.values_mut() {
			entry.repo.configure(config.clone());
			entry.repo.limit = entry.repo.limit.max(settings.commit_limit());
			entry.repo.set_whitespace(settings.diff_whitespace);
		}
		self.ai.configure(settings.ai_config());
		// A directory git could not read may read with another executable.
		self.found.retain(|_, found| found.is_ok());
		self.touch();
	}

	/// Marks the views dirty.
	const fn touch(&mut self) {
		self.version += 1;
	}

	/// Opens the repository holding `dir` (once; later calls reuse it)
	/// without running git on the calling thread: the first call for a
	/// directory finds its worktree on a thread of its own and says
	/// [`Opening::Finding`]; once [`Self::poll`] took the answer, the
	/// repository is open (reopened if it was closed since) or the failure
	/// is kept.
	pub fn open(&mut self, dir: &Path) -> Opening {
		if self.entries.contains_key(dir) {
			return Opening::Open(dir.to_path_buf());
		}
		match self.found.get(dir) {
			Some(Ok(root)) => {
				let root = root.clone();
				self.start(&root);
				Opening::Open(root)
			},
			Some(Err(error)) => Opening::Failed(error.clone()),
			None => {
				self.find(dir);
				Opening::Finding
			},
		}
	}

	/// The open repository holding `dir`, as [`Self::open`] found it.
	pub fn holding(&self, dir: &Path) -> Option<&RepoSession> {
		let root = match self.found.get(dir) {
			Some(Ok(root)) => root,
			_ => dir,
		};
		self.get(root)
	}

	/// Finds the worktree holding `dir` on a thread of its own (once at a
	/// time per directory); [`Self::poll`] takes the answer.
	fn find(&mut self, dir: &Path) {
		if !self.finding.insert(dir.to_path_buf()) {
			return;
		}
		tracing::debug!(dir = %dir.display(), "finding the repository");
		let (finds, wake) = (Arc::clone(&self.finds), self.waker.callback());
		let (owned, config) = (dir.to_path_buf(), self.settings.git_config());
		let spawned = std::thread::Builder::new()
			.name(String::from("git-find"))
			.spawn(move || {
				let found = crate::discover(&owned, &config).ok_or_else(|| not_repo(&owned));
				finds.lock().push((owned, found));
				wake();
			});
		if let Err(error) = spawned {
			tracing::error!(error = %error, "cannot start the repository finder");
			self.finding.remove(dir);
			self.found.insert(dir.to_path_buf(), Err(error.to_string()));
		}
	}

	/// Opens the repository at worktree root `root` unless it is open.
	fn start(&mut self, root: &Path) {
		if self.entries.contains_key(root) {
			return;
		}
		let config = self.settings.git_config();
		let mut repo = RepoSession::open(root.to_path_buf(), config, self.cache.clone(), &self.waker);
		repo.limit = self.settings.commit_limit();
		repo.whitespace = self.settings.diff_whitespace;
		self
			.entries
			.insert(root.to_path_buf(), Entry { repo, auto_fetch: Instant::now() });
		tracing::info!(
			root = %root.display(),
			repositories = self.entries.len(),
			"repository opened"
		);
		self.touch();
	}

	/// The repository at `root`, when open.
	pub fn get(&self, root: &Path) -> Option<&RepoSession> {
		self.entries.get(root).map(|e| &e.repo)
	}

	/// The repository at `root`, mutably, when open.
	pub fn get_mut(&mut self, root: &Path) -> Option<&mut RepoSession> {
		self.entries.get_mut(root).map(|e| &mut e.repo)
	}

	/// The repository at `root` (if open) and the notifications, borrowed
	/// together.
	pub fn split(&mut self, root: &Path) -> (Option<&mut RepoSession>, &mut Notes) {
		(self.entries.get_mut(root).map(|e| &mut e.repo), &mut self.notes)
	}

	/// Runs `f` on the repository at `root` (when open) and the
	/// notifications.
	pub fn with(&mut self, root: &Path, f: impl FnOnce(&mut RepoSession, &mut Notes)) {
		if let (Some(repo), notes) = self.split(root) {
			f(repo, notes);
		}
	}

	/// The open repositories' roots, sorted.
	pub fn roots(&self) -> impl Iterator<Item = &Path> {
		self.entries.keys().map(PathBuf::as_path)
	}

	/// Ends every repository `keep` rejects (its worker stops), with its
	/// AI requests.
	pub fn retain(&mut self, keep: impl Fn(&Path) -> bool) {
		let before = self.entries.len();
		self.entries.retain(|root, _| {
			let kept = keep(root);
			if !kept {
				tracing::info!(root = %root.display(), "repository closed");
			}
			kept
		});
		if self.entries.len() != before {
			let entries = &self.entries;
			self
				.ai_tickets
				.retain(|(_, root)| entries.contains_key(root));
			self.touch();
		}
	}

	// -------------------------------------------------------- init & clone

	/// Creates a repository in `dir` (made if missing) on the default branch
	/// from the settings; [`Self::poll`] opens it.
	pub fn init(&mut self, dir: PathBuf) {
		let config = self.settings.git_config();
		let branch = self.settings.default_branch_name.clone();
		tracing::debug!(dir = %dir.display(), "creating a repository");
		self.creating = Some(format!("Creating {}", dir.display()));
		self.spawn_create(move || crate::ops::init(&config, &dir, &branch));
	}

	/// Clones `url` into `dest`; [`Self::poll`] opens it.
	pub fn clone_repo(&mut self, url: String, dest: PathBuf) {
		let config = self.settings.git_config();
		tracing::debug!(dest = %dest.display(), "cloning a repository");
		self.creating = Some(format!("Cloning {url}"));
		self.spawn_create(move || crate::ops::clone(&config, &url, &dest));
	}

	/// Runs a clone or init on its own thread, then finds the new worktree's
	/// root there too, queueing the result.
	fn spawn_create(
		&mut self,
		job: impl FnOnce() -> Result<PathBuf, crate::GitError> + Send + 'static,
	) {
		let (created, wake) = (Arc::clone(&self.created), self.waker.callback());
		let config = self.settings.git_config();
		std::thread::Builder::new()
			.name(String::from("git-create"))
			.spawn(move || {
				let span = tracing::debug_span!("clone_or_init").entered();
				let found = job().map_err(|error| error.to_string()).and_then(|dir| {
					crate::discover(&dir, &config).ok_or_else(|| not_repo(&dir))
				});
				let result = match found {
					Ok(root) => Created::Ok(root),
					Err(error) => {
						tracing::warn!(error = %crate::redact(&error), "clone or init failed");
						Created::Err(error)
					},
				};
				drop(span);
				created.lock().push(result);
				wake();
			})
			.map_or_else(
				|error| {
					tracing::error!(error = %error, "cannot start the clone thread");
					self.creating = None;
					self
						.notes
						.push(Level::Error, "Could not start", error.to_string());
				},
				drop,
			);
		self.touch();
	}

	// ------------------------------------------------------------- git ops

	/// Runs `op` in the repository at `root`.
	pub fn run(&mut self, root: &Path, op: Op) {
		self.with(root, |repo, notes| repo.run(op, notes));
	}

	/// Fetches every remote of `root` (pruning per the settings).
	pub fn fetch(&mut self, root: &Path) {
		let prune = self.settings.auto_prune;
		self.run(root, Op::Fetch { prune });
	}

	/// Pulls `root` with `mode`, or the preferred mode.
	pub fn pull(&mut self, root: &Path, mode: Option<PullMode>) {
		let mode = mode.unwrap_or(self.settings.pull_mode);
		self.run(root, Op::Pull(mode));
	}

	/// Re-reads the repository at `root` (window focus, periodic poll).
	pub fn refresh(&mut self, root: &Path) {
		if let Some(repo) = self.get_mut(root) {
			repo.refresh();
		}
	}

	/// Fetches in every repository whose auto-fetch interval elapsed.
	pub fn auto_fetch(&mut self) {
		let minutes = u64::from(self.settings.auto_fetch_minutes);
		if minutes == 0 {
			return;
		}
		let prune = self.settings.auto_prune;
		for entry in self.entries.values_mut() {
			let repo = &mut entry.repo;
			if entry.auto_fetch.elapsed().as_secs() < minutes * 60
				|| !repo.ready
				|| repo.running.iter().any(|p| p.label.starts_with("Fetch"))
			{
				continue;
			}
			entry.auto_fetch = Instant::now();
			tracing::debug!(root = %repo.root.display(), prune, "auto-fetching");
			repo.run(Op::Fetch { prune }, &mut self.notes);
		}
	}

	/// Applies `ws` to every repository's diffs (the host persists it).
	pub fn set_whitespace(&mut self, ws: Whitespace) {
		self.settings.diff_whitespace = ws;
		for entry in self.entries.values_mut() {
			entry.repo.set_whitespace(ws);
		}
		self.touch();
	}

	// ------------------------------------------------------------------ ai

	/// Whether an AI provider is configured; notes how to configure one
	/// when not.
	fn ai_ready(&mut self) -> bool {
		let ready = self.ai.config().is_configured();
		if !ready {
			tracing::debug!("an AI action needs a provider and none is configured");
			self
				.notes
				.push(Level::Info, "AI is not configured", AI_UNCONFIGURED);
		}
		ready
	}

	/// Asks the AI about the selected commit of `root`.
	pub fn ask_ai_commit(&mut self, root: &Path) {
		if self.ai_ready()
			&& let Some(repo) = self.get_mut(root)
		{
			repo.ask_ai_commit();
		}
	}

	/// Asks the AI for a message for the staged changes of `root`.
	pub fn ask_ai_compose(&mut self, root: &Path) {
		if self.ai_ready() {
			self.with(root, |repo, notes| repo.ask_ai_compose(notes));
		}
	}

	/// Starts AI-assisted staging of `root`'s unstaged changes against
	/// `instruction` ([`crate::ai_stage`]).
	pub fn ai_stage(&mut self, root: &Path, instruction: &str) {
		if !self.ai_ready() {
			return;
		}
		let (ai, git, wake) =
			(self.ai.config().clone(), self.settings.git_config(), self.waker.callback());
		self.with(root, |repo, notes| repo.ai_stage(instruction, ai, git, wake, notes));
	}

	// ---------------------------------------------------------------- poll

	/// Applies every queued background result: worker events, AI replies,
	/// found worktrees and finished clones/inits (both opened here).
	pub fn poll(&mut self) -> Polled {
		let _span = tracing::trace_span!("repos_poll", repositories = self.entries.len()).entered();
		let quiet = Quiet {
			success: !self.settings.notify_operation_success,
			failure: !self.settings.notify_operation_failure,
			fetch:   !self.settings.notify_fetch_results,
		};
		let notes_before = self.notes.pending();
		let mut polled = Polled::default();
		for (root, entry) in &mut self.entries {
			let repo = &mut entry.repo;
			let version = repo.version;
			repo.poll_ai_stage(&mut self.notes);
			for (scope, patch) in repo.poll(&mut self.notes, quiet) {
				if let Some(task) = ai_task(repo, &scope, patch) {
					let ticket = self.ai.submit(task);
					self.ai_tickets.push((ticket, root.clone()));
				}
			}
			polled.changed |= repo.version != version;
		}
		for (ticket, event) in self.ai.drain() {
			let Some(at) = self.ai_tickets.iter().position(|(t, _)| *t == ticket) else {
				continue;
			};
			let (_, root) = self.ai_tickets.remove(at);
			let state = match event {
				AiEvent::Unconfigured => AiState::Failed(String::from("AI is not configured")),
				AiEvent::Failed(error) => AiState::Failed(error),
				AiEvent::Reply(AiReply::Explanation(text)) => AiState::Text(text),
				AiEvent::Reply(AiReply::Message { summary, body }) => {
					AiState::Message { summary, body }
				},
			};
			if let Some(repo) = self.get_mut(&root) {
				repo.ai_result(state);
				polled.changed = true;
			}
		}
		let finds: Vec<(PathBuf, Found)> = std::mem::take(&mut *self.finds.lock());
		for (dir, found) in finds {
			self.finding.remove(&dir);
			match &found {
				Ok(root) => self.start(root),
				Err(error) => {
					tracing::debug!(dir = %dir.display(), error = %error, "no repository here");
				},
			}
			self.found.insert(dir, found);
			polled.changed = true;
		}
		let created: Vec<Created> = std::mem::take(&mut *self.created.lock());
		for result in created {
			self.creating = None;
			match result {
				Created::Ok(root) => {
					self.start(&root);
					self.found.insert(root.clone(), Ok(root.clone()));
					polled.created.push(root);
				},
				Created::Err(error) => {
					self
						.notes
						.push(Level::Error, "Could not create the repository", error);
				},
			}
			polled.changed = true;
		}
		if polled.changed {
			self.touch();
		}
		polled.changed |= self.notes.pending() != notes_before;
		polled
	}
}

/// Why `dir` has no repository.
fn not_repo(dir: &Path) -> String {
	format!("{} is not inside a git repository", dir.display())
}

/// The AI request for a patch the repository asked for: the selected
/// commit's message plus its patch, or the staged patch.
fn ai_task(repo: &RepoSession, scope: &Scope, patch: String) -> Option<AiTask> {
	let ai = repo.ai.as_ref()?;
	let message = |id: &str| {
		repo.detail.as_ref().filter(|d| d.id == id).map_or_else(
			|| {
				let subject = repo
					.snap
					.commits
					.iter()
					.find(|c| c.id == id)
					.map(|c| c.subject.clone());
				(subject.unwrap_or_default(), String::new())
			},
			|d| (d.subject.clone(), d.body.clone()),
		)
	};
	match (ai.task, scope) {
		(AiAsk::Explain, Scope::Commit(id)) => {
			let (subject, body) = message(id);
			Some(AiTask::Explain { subject, body, patch })
		},
		(AiAsk::Recompose, Scope::Commit(id)) => {
			let (subject, body) = message(id);
			Some(AiTask::Recompose { subject, body, patch })
		},
		(AiAsk::Compose, Scope::Staged) => Some(AiTask::Compose { patch }),
		_ => None,
	}
}
