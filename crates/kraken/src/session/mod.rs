//! The app state behind every view: settings, open tabs (each a repository
//! or the welcome screen, with its terminal), notifications and the AI
//! provider.
//!
//! Views never mutate DOM from background results: workers, the terminal
//! reader and the AI thread only queue results and wake the window;
//! [`Session::poll`] applies them on the UI thread and the views re-render
//! from the session.

pub mod notes;
pub mod repo;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Instant,
};

use parking_lot::Mutex;
use stencil_term::Terminal;

use self::{
	notes::{Level, Notes},
	repo::{AiAsk, AiState, Quiet, RepoSession},
};
use crate::{
	ai::{Ai, AiEvent, AiReply, AiTask},
	git::{
		GitConfig,
		model::{PullMode, Scope},
		ops::Op,
	},
	settings::Settings,
};

/// What a [`Waker`] calls.
type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Wakes the UI thread from worker threads. Clones share one target, set
/// once the window exists (headless runs set their own).
#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<WakeTarget>>);

/// Where a [`Waker`] routes wakes.
#[derive(Default)]
struct WakeTarget {
	/// The window's wake, once set.
	f:      Option<WakeFn>,
	/// A wake arrived before [`Waker::set`] (a worker that finished during
	/// boot); `set` delivers it.
	missed: bool,
}

impl Waker {
	/// Routes wakes to `f` from now on, calling it at once when a wake
	/// arrived before.
	pub fn set(&self, f: impl Fn() + Send + Sync + 'static) {
		let f: WakeFn = Arc::new(f);
		let missed = {
			let mut target = self.0.lock();
			target.f = Some(Arc::clone(&f));
			std::mem::take(&mut target.missed)
		};
		if missed {
			f();
		}
	}

	/// Wakes the UI thread (remembered until [`Self::set`] before it).
	pub fn wake(&self) {
		let f = {
			let mut target = self.0.lock();
			target.missed |= target.f.is_none();
			target.f.clone()
		};
		if let Some(f) = f {
			f();
		}
	}

	/// A `'static` closure calling [`Self::wake`], for worker threads.
	pub fn callback(&self) -> impl Fn() + Send + Sync + 'static {
		let waker = self.clone();
		move || waker.wake()
	}
}

/// One tab: a repository or the welcome screen.
pub struct Tab {
	/// Stable id (AI tickets and view keys refer to it).
	pub id:        u64,
	/// The open repository.
	pub repo:      Option<RepoSession>,
	/// The embedded terminal, once opened.
	pub term:      Option<Terminal>,
	/// The terminal drawer is showing.
	pub term_open: bool,
	/// Auto-fetch clock: when this tab last fetched on its own.
	auto_fetch:    Instant,
}

impl Tab {
	/// The tab title: the repository name, or `New Tab`.
	pub fn title(&self) -> String {
		self
			.repo
			.as_ref()
			.map_or_else(|| String::from("New Tab"), |r| r.snap.name.clone())
	}
}

/// A finished clone or init.
enum Created {
	/// The repository at this root.
	Ok(PathBuf),
	/// Why it failed.
	Err(String),
}

/// The whole app state.
pub struct Session {
	/// Persisted preferences.
	pub settings: Settings,
	/// Open tabs (never empty).
	pub tabs:     Vec<Tab>,
	/// The active tab.
	pub active:   usize,
	/// Notifications.
	pub notes:    Notes,
	/// Wakes the window.
	pub waker:    Waker,
	/// A clone or init in progress (its label).
	pub creating: Option<String>,
	/// Bumped on every tab-level change the views render.
	pub version:  u64,
	/// The AI provider.
	ai:           Ai,
	/// AI tickets in flight: (ticket, tab id).
	ai_tickets:   Vec<(u64, u64)>,
	/// Finished clones and inits.
	created:      Arc<Mutex<Vec<Created>>>,
	/// Next tab id.
	next_tab:     u64,
	/// Nothing persists: settings are never saved, snapshots never cached
	/// (headless sessions).
	ephemeral:    bool,
}

impl Session {
	/// Starts with `settings`: opens `open` (a directory from the command
	/// line) or else the remembered tabs, or one welcome tab. An `ephemeral`
	/// session never saves its settings or caches snapshots.
	pub fn new(settings: Settings, waker: Waker, open: Option<&Path>, ephemeral: bool) -> Self {
		let ai = Ai::spawn(settings.ai_config(), waker.callback());
		let mut session = Self {
			settings,
			tabs: Vec::new(),
			active: 0,
			notes: Notes::default(),
			waker,
			creating: None,
			version: 1,
			ai,
			ai_tickets: Vec::new(),
			created: Arc::new(Mutex::new(Vec::new())),
			next_tab: 1,
			ephemeral,
		};
		let remembered = if session.settings.remember_tabs {
			session.settings.tabs.clone()
		} else {
			Vec::new()
		};
		let active = session.settings.active_tab;
		for path in &remembered {
			// A remembered repository that moved or was deleted is skipped.
			let _ = session.open(path);
		}
		session.active = active.min(session.tabs.len().saturating_sub(1));
		if let Some(dir) = open
			&& let Err(error) = session.open(dir)
		{
			session
				.notes
				.push(Level::Error, "Not a git repository", error);
		}
		if session.tabs.is_empty() {
			session.new_tab();
		}
		session
	}

	/// The active tab.
	pub fn tab(&self) -> &Tab {
		&self.tabs[self.active]
	}

	/// The active tab, mutably.
	pub fn tab_mut(&mut self) -> &mut Tab {
		&mut self.tabs[self.active]
	}

	/// The active repository.
	pub fn repo(&self) -> Option<&RepoSession> {
		self.tab().repo.as_ref()
	}

	/// The active repository, mutably.
	pub fn repo_mut(&mut self) -> Option<&mut RepoSession> {
		self.tabs[self.active].repo.as_mut()
	}

	/// Runs `f` on the active repository and the notification log.
	pub fn with_repo(&mut self, f: impl FnOnce(&mut RepoSession, &mut Notes)) {
		if let Some(repo) = self.tabs[self.active].repo.as_mut() {
			f(repo, &mut self.notes);
		}
	}

	/// The git call settings from the preferences.
	pub fn git_config(&self) -> GitConfig {
		self.settings.git_config()
	}

	/// Marks the views dirty.
	const fn touch(&mut self) {
		self.version += 1;
	}

	// ---------------------------------------------------------------- tabs

	/// Opens the repository containing `dir`: switches to its tab when
	/// already open, else loads it into the active welcome tab or a new tab.
	///
	/// # Errors
	/// `dir` is not inside a git worktree.
	pub fn open(&mut self, dir: &Path) -> Result<(), String> {
		let config = self.git_config();
		let root = crate::git::discover(dir, &config)
			.ok_or_else(|| format!("{} is not inside a git repository", dir.display()))?;
		if let Some(at) = self
			.tabs
			.iter()
			.position(|t| t.repo.as_ref().is_some_and(|r| r.root == root))
		{
			self.active = at;
			self.remember_tabs();
			self.touch();
			return Ok(());
		}
		let cache = (!self.ephemeral).then(crate::settings::cache_dir).flatten();
		let mut repo = RepoSession::open(root.clone(), config, cache, &self.waker);
		repo.limit = self.settings.commit_limit();
		repo.whitespace = self.settings.diff_whitespace;
		match self.tabs.get_mut(self.active) {
			Some(tab) if tab.repo.is_none() => tab.repo = Some(repo),
			_ => {
				let tab = self.blank_tab(Some(repo));
				self.tabs.push(tab);
				self.active = self.tabs.len() - 1;
			},
		}
		self.settings.touch_recent(&root);
		self.remember_tabs();
		self.touch();
		Ok(())
	}

	/// A new tab holding `repo`.
	fn blank_tab(&mut self, repo: Option<RepoSession>) -> Tab {
		self.next_tab += 1;
		Tab { id: self.next_tab, repo, term: None, term_open: false, auto_fetch: Instant::now() }
	}

	/// Opens a welcome tab and switches to it.
	pub fn new_tab(&mut self) {
		let tab = self.blank_tab(None);
		self.tabs.push(tab);
		self.active = self.tabs.len() - 1;
		self.remember_tabs();
		self.touch();
	}

	/// Switches to tab `index`.
	pub fn select_tab(&mut self, index: usize) {
		if index < self.tabs.len() && index != self.active {
			self.active = index;
			self.remember_tabs();
			self.touch();
		}
	}

	/// Moves tab `from` to index `to` (the dock's drag), keeping the same
	/// tab active.
	pub fn move_tab(&mut self, from: usize, to: usize) {
		if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
			return;
		}
		let active = self.tabs[self.active].id;
		let tab = self.tabs.remove(from);
		self.tabs.insert(to, tab);
		self.active = self.tabs.iter().position(|t| t.id == active).unwrap_or(0);
		self.remember_tabs();
		self.touch();
	}

	/// Closes tab `index` (its worker and terminal end); closing the last
	/// tab leaves a welcome tab.
	pub fn close_tab(&mut self, index: usize) {
		if index >= self.tabs.len() {
			return;
		}
		self.tabs.remove(index);
		if self.tabs.is_empty() {
			let tab = self.blank_tab(None);
			self.tabs.push(tab);
		}
		if self.active > index || self.active >= self.tabs.len() {
			self.active = self.active.saturating_sub(1);
		}
		self.remember_tabs();
		self.touch();
	}

	/// Persists the open tabs when "remember tabs" is on.
	fn remember_tabs(&mut self) {
		self.settings.tabs = self
			.tabs
			.iter()
			.filter_map(|t| t.repo.as_ref().map(|r| r.root.clone()))
			.collect();
		let active_root = self.repo().map(|r| r.root.clone());
		self.settings.active_tab = active_root
			.and_then(|root| self.settings.tabs.iter().position(|p| *p == root))
			.unwrap_or(0);
		self.save_quietly();
	}

	/// Saves the settings (unless ephemeral), noting a failure.
	fn save_quietly(&mut self) {
		if self.ephemeral {
			return;
		}
		if let Err(error) = self.settings.save() {
			self
				.notes
				.push(Level::Error, "Could not save preferences", error.to_string());
		}
	}

	/// Saves changed preferences and pushes them to every worker and the AI
	/// provider.
	pub fn save_settings(&mut self) {
		self.save_quietly();
		let config = self.git_config();
		for tab in &self.tabs {
			if let Some(repo) = &tab.repo {
				repo.configure(config.clone());
			}
		}
		self.ai.configure(self.settings.ai_config());
		self.touch();
	}

	// -------------------------------------------------------- init & clone

	/// Creates a repository in `dir` (made if missing) and opens it.
	pub fn init(&mut self, dir: PathBuf) {
		let config = self.git_config();
		let branch = self.settings.default_branch_name.clone();
		self.creating = Some(format!("Creating {}", dir.display()));
		self.spawn_create(move || crate::git::ops::init(&config, &dir, &branch));
	}

	/// Clones `url` into `dest` and opens it.
	pub fn clone_repo(&mut self, url: String, dest: PathBuf) {
		let config = self.git_config();
		self.creating = Some(format!("Cloning {url}"));
		self.spawn_create(move || crate::git::ops::clone(&config, &url, &dest));
	}

	/// Runs a clone or init on its own thread, queueing the result.
	fn spawn_create(
		&mut self,
		job: impl FnOnce() -> Result<PathBuf, crate::git::GitError> + Send + 'static,
	) {
		let (created, wake) = (Arc::clone(&self.created), self.waker.callback());
		std::thread::Builder::new()
			.name(String::from("kraken-create"))
			.spawn(move || {
				let result = match job() {
					Ok(root) => Created::Ok(root),
					Err(error) => Created::Err(error.to_string()),
				};
				created.lock().push(result);
				wake();
			})
			.map_or_else(
				|error| {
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

	/// Runs `op` in the active repository.
	pub fn run(&mut self, op: Op) {
		self.with_repo(|repo, notes| repo.run(op, notes));
	}

	/// Fetches every remote (pruning per preferences).
	pub fn fetch(&mut self) {
		let prune = self.settings.auto_prune;
		self.run(Op::Fetch { prune });
	}

	/// Pulls with `mode`, or the preferred mode.
	pub fn pull(&mut self, mode: Option<PullMode>) {
		let mode = mode.unwrap_or(self.settings.pull_mode);
		self.run(Op::Pull(mode));
	}

	/// Remembers `mode` as the pull button's default and pulls with it.
	pub fn set_pull_mode(&mut self, mode: PullMode) {
		self.settings.pull_mode = mode;
		self.save_quietly();
		self.pull(Some(mode));
	}

	/// Fetches in every repository whose auto-fetch interval elapsed.
	pub fn auto_fetch(&mut self) {
		let minutes = u64::from(self.settings.auto_fetch_minutes);
		if minutes == 0 {
			return;
		}
		let prune = self.settings.auto_prune;
		for tab in &mut self.tabs {
			let Some(repo) = &mut tab.repo else {
				continue;
			};
			if tab.auto_fetch.elapsed().as_secs() < minutes * 60
				|| !repo.ready
				|| repo.running.iter().any(|p| p.label.starts_with("Fetch"))
			{
				continue;
			}
			tab.auto_fetch = Instant::now();
			repo.run(Op::Fetch { prune }, &mut self.notes);
		}
	}

	/// Re-reads the active repository (window focus, periodic poll).
	pub fn refresh(&mut self) {
		if let Some(repo) = self.repo_mut() {
			repo.refresh();
		}
	}

	// ------------------------------------------------------------ terminal

	/// Shows or hides the terminal drawer, starting the shell in the
	/// repository root (or the home directory) the first time.
	pub fn toggle_terminal(&mut self) {
		let open = !self.tab().term_open;
		self.set_terminal(open);
	}

	/// Shows or hides the terminal drawer.
	pub fn set_terminal(&mut self, open: bool) {
		let cwd = self
			.repo()
			.map(|r| r.root.clone())
			.or_else(stencil_platform::user::home)
			.unwrap_or_else(|| PathBuf::from("/"));
		let wake = self.waker.callback();
		let tab = &mut self.tabs[self.active];
		tab.term_open = open;
		if open && tab.term.is_none() {
			match Terminal::spawn(&cwd, 100, 16, wake) {
				Ok(term) => tab.term = Some(term),
				Err(error) => {
					tab.term_open = false;
					self
						.notes
						.push(Level::Error, "Could not start the terminal", error.to_string());
				},
			}
		}
		self.touch();
	}

	/// Ends the active tab's shell and starts a fresh one in the drawer.
	pub fn restart_terminal(&mut self) {
		self.tabs[self.active].term = None;
		self.set_terminal(true);
	}

	// ------------------------------------------------------------------ ai

	/// Asks the AI about the active repository's selected commit.
	pub fn ask_ai_commit(&mut self) {
		if !self.ai.config().is_configured() {
			self.notes.push(
				Level::Info,
				"AI is not configured",
				"set an endpoint in Preferences › AI or KRAKEN_AI_ENDPOINT",
			);
			return;
		}
		if let Some(repo) = self.repo_mut() {
			repo.ask_ai_commit();
		}
	}

	/// Asks the AI for a message for the staged changes.
	pub fn ask_ai_compose(&mut self) {
		if !self.ai.config().is_configured() {
			self.notes.push(
				Level::Info,
				"AI is not configured",
				"set an endpoint in Preferences › AI or KRAKEN_AI_ENDPOINT",
			);
			return;
		}
		if let Some(repo) = self.tabs[self.active].repo.as_mut() {
			repo.ask_ai_compose(&mut self.notes);
		}
	}

	/// Starts AI-assisted staging of the active repository's unstaged
	/// changes against `instruction` ([`crate::ai_stage`]).
	pub fn ai_stage(&mut self, instruction: &str) {
		if !self.ai.config().is_configured() {
			self.notes.push(
				Level::Info,
				"AI is not configured",
				"set an endpoint in Preferences › AI or KRAKEN_AI_ENDPOINT",
			);
			return;
		}
		let (ai, git, wake) = (self.ai.config().clone(), self.git_config(), self.waker.callback());
		if let Some(repo) = self.tabs[self.active].repo.as_mut() {
			repo.ai_stage(instruction, ai, git, wake, &mut self.notes);
		}
	}

	/// Cycles diff whitespace handling (exact → ignore whitespace → ignore
	/// formatting), persisted and applied to every open repository.
	pub fn cycle_whitespace(&mut self) {
		let next = self.settings.diff_whitespace.next();
		self.settings.diff_whitespace = next;
		for repo in self.tabs.iter_mut().filter_map(|t| t.repo.as_mut()) {
			repo.set_whitespace(next);
		}
		self.save_settings();
	}

	// ---------------------------------------------------------------- poll

	/// When the first held synchronized update among the tabs' terminals
	/// times out; None when none holds one.
	pub fn sync_deadline(&self) -> Option<std::time::Instant> {
		self
			.tabs
			.iter()
			.filter_map(|t| t.term.as_ref()?.sync_deadline())
			.min()
	}

	/// Applies every queued background result; returns whether anything
	/// the views show changed.
	pub fn poll(&mut self) -> bool {
		let quiet = Quiet {
			success: !self.settings.notify_operation_success,
			failure: !self.settings.notify_operation_failure,
			fetch:   !self.settings.notify_fetch_results,
		};
		let notes_before = self.notes.list.len();
		let mut changed = false;
		for tab in &mut self.tabs {
			if let Some(repo) = &mut tab.repo {
				let version = repo.version;
				repo.poll_ai_stage(&mut self.notes);
				for (scope, patch) in repo.poll(&mut self.notes, quiet) {
					let task = ai_task(repo, &scope, patch);
					if let Some(task) = task {
						let ticket = self.ai.submit(task);
						self.ai_tickets.push((ticket, tab.id));
					}
				}
				changed |= repo.version != version;
			}
			if let Some(term) = &mut tab.term {
				changed |= term.pump();
				if let Some(status) = term.exit_status() {
					tab.term = None;
					tab.term_open = false;
					self.notes.push(
						Level::Info,
						"Terminal closed",
						format!("shell exited with {status}"),
					);
					changed = true;
				}
			}
		}
		for (ticket, event) in self.ai.drain() {
			let Some(at) = self.ai_tickets.iter().position(|(t, _)| *t == ticket) else {
				continue;
			};
			let (_, tab_id) = self.ai_tickets.remove(at);
			let state = match event {
				AiEvent::Unconfigured => AiState::Failed(String::from("AI is not configured")),
				AiEvent::Failed(error) => AiState::Failed(error),
				AiEvent::Reply(AiReply::Explanation(text)) => AiState::Text(text),
				AiEvent::Reply(AiReply::Message { summary, body }) => {
					AiState::Message { summary, body }
				},
			};
			if let Some(repo) = self
				.tabs
				.iter_mut()
				.find(|t| t.id == tab_id)
				.and_then(|t| t.repo.as_mut())
			{
				repo.ai_result(state);
				changed = true;
			}
		}
		let created: Vec<Created> = std::mem::take(&mut *self.created.lock());
		for result in created {
			self.creating = None;
			match result {
				Created::Ok(root) => {
					if let Err(error) = self.open(&root) {
						self
							.notes
							.push(Level::Error, "Could not open the repository", error);
					}
				},
				Created::Err(error) => {
					self
						.notes
						.push(Level::Error, "Could not create the repository", error);
				},
			}
			changed = true;
		}
		if changed {
			self.touch();
		}
		changed || self.notes.list.len() != notes_before
	}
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
