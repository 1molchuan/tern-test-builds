//! Saving the daemon's state and restoring it
//! ([`state`](crate::daemon::state)).

use super::*;

/// How a saved pane starts again ([`Daemon::restart_plan`]).
pub(super) struct Restart {
	/// The program: its own, a login shell in its place, or what its OSC
	/// 7577 record resumes.
	program:                String,
	/// The program's arguments.
	args:                   Vec<String>,
	/// Where it starts.
	cwd:                    String,
	/// It runs the pane's program again, not a login shell in its place.
	pub(super) relaunched:  bool,
	/// The line its login shell is typed at its first prompt.
	pub(super) typed:       Option<String>,
	/// The one-time resume file its login shell runs at its first prompt.
	pub(super) resume_file: Option<PathBuf>,
}

/// The state file and when the state last went into it.
pub(super) struct Saves {
	/// The state file.
	pub(super) store:        Store,
	/// Panes changed (output, sizes, exits) since the last save.
	pub(super) dirty:        bool,
	/// A pane's OSC 7577 resume records changed and should be saved at once.
	pub(super) resume_dirty: bool,
	/// A structure arrived since the last save.
	pub(super) relaid:       bool,
	/// The state file may hold a structure (one was saved, restored or
	/// handed over): [`Daemon::state`] empties it once none is left.
	pub(super) stored:       bool,
	/// When the state was last saved.
	pub(super) saved_at:     Option<Instant>,
	/// When a layout or pane autosave was last sent.
	pub(super) relaid_at:    Option<Instant>,
}

impl Saves {
	/// Whether changed panes are due a save at `now`: immediately when OSC 7577
	/// resume records changed, else every [`state::SAVE_EVERY`].
	fn panes_due(&self, now: Instant) -> bool {
		self.resume_dirty
			|| (self.dirty
				&& self
					.saved_at
					.is_none_or(|at| now.duration_since(at) >= state::SAVE_EVERY))
	}

	/// Whether a new structure is due a save at `now`: at once, at most
	/// every [`state::LAYOUT_GAP`].
	fn layout_due(&self, now: Instant) -> bool {
		self.relaid
			&& self
				.relaid_at
				.is_none_or(|at| now.duration_since(at) >= state::LAYOUT_GAP)
	}

	/// The structures went into the state file at `now`, and the changed
	/// `panes` too when true: neither is due again until it changes.
	const fn saved(&mut self, now: Instant, panes: bool) {
		self.relaid_at = Some(now);
		self.relaid = false;
		if panes {
			self.saved_at = Some(now);
			self.dirty = false;
			self.resume_dirty = false;
		}
	}

	/// The state file holds a structure from now on (saved, restored or
	/// handed over).
	pub(super) const fn hold(&mut self) {
		self.stored = true;
	}

	/// Whether the state file may still hold a structure, which it no
	/// longer will once the caller saves an empty state.
	fn release(&mut self) -> bool {
		std::mem::take(&mut self.stored)
	}
}

impl Daemon {
	/// Saves the state when due: a new structure at once (at most every
	/// [`state::LAYOUT_GAP`], serializing zero panes), and changed panes every
	/// [`state::SAVE_EVERY`] (serializing only panes marked `state_dirty`).
	pub(super) fn autosave(&mut self) {
		let now = Instant::now();
		let pane_due = self.saves.panes_due(now);
		if !pane_due && !self.saves.layout_due(now) {
			return;
		}
		if self.windows.layouts.is_empty() {
			if self.saves.release() {
				self.saves.store.save(StateUpdate::Full(State {
					next_block: self.windows.next_block,
					layouts:    BTreeMap::new(),
					theme:      self.defaults.looks.theme,
					surfaces:   self.defaults.told.then_some(self.defaults.looks.surfaces),
					panes:      Vec::new(),
				}));
				self.saves.saved(now, true);
			}
			// Nothing stored yet: clear `relaid` so the loop does not spin at
			// 50 ms, but keep `dirty` and per-pane `state_dirty` so the first
			// layout save snapshots panes spawned before it.
			self.saves.relaid = false;
			return;
		}
		self.saves.hold();
		let live_ids: Vec<u64> = self
			.panes
			.iter()
			.filter(|(_, p)| p.shadow.is_none() && p.cc.is_none())
			.map(|(&pane, _)| pane)
			.collect();
		let dirty_panes: Vec<_> = self
			.panes
			.iter_mut()
			.filter(|(_, p)| {
				p.shadow.is_none() && p.cc.is_none() && ((pane_due && p.state_dirty) || !p.persisted)
			})
			.map(|(&pane, p)| {
				p.state_dirty = false;
				p.persisted = true;
				Self::snapshot_pane(pane, p, state::PANE_HISTORY_CAP)
			})
			.collect();
		self.saves.store.save(StateUpdate::Delta(StateDelta {
			next_block: self.windows.next_block,
			layouts: self.windows.layouts.clone(),
			theme: self.defaults.looks.theme,
			surfaces: self.defaults.told.then_some(self.defaults.looks.surfaces),
			live_ids,
			dirty_panes,
		}));
		self.saves.saved(now, pane_due);
	}

	/// What the state file keeps now, for the caller to save: the
	/// structure, every pane's program and arguments, directory, sizes,
	/// screen and newest scrollback (up to [`state::PANE_HISTORY_CAP`]
	/// bytes), and the omp session file it reported (`None` until a window
	/// sent a structure: panes without one are nobody's to restore). Once
	/// the last structure is gone (windows closed for good), an empty state
	/// replaces the one saved before, which would restore them.
	pub(super) fn state(&mut self) -> Option<State> {
		if !self.windows.layouts.is_empty() {
			self.saves.hold();
			return Some(self.snapshot(state::PANE_HISTORY_CAP));
		}
		self.saves.release().then(|| State {
			next_block: self.windows.next_block,
			layouts:    BTreeMap::new(),
			theme:      self.defaults.looks.theme,
			surfaces:   self.defaults.told.then_some(self.defaults.looks.surfaces),
			panes:      Vec::new(),
		})
	}

	/// Serializes a single non-shadow pane `p` with at most `history_cap` bytes
	/// of newest scrollback.
	pub(super) fn snapshot_pane(pane: u64, p: &Pane, history_cap: usize) -> PaneState {
		let screen = p.term.screen();
		PaneState {
			screen: Bytes::from(screen.save()),
			history: Bytes::from(screen.save_history_within(history_cap)),
			..Self::pane_state(pane, p)
		}
	}

	/// What non-shadow pane `p` runs, as [`Self::snapshot_pane`] saves it
	/// but without its screen and scrollback: what a restart, or a reopen of
	/// its block once closed ([`Self::keep_closed`]), starts again.
	pub(super) fn pane_state(pane: u64, p: &Pane) -> PaneState {
		let screen = p.term.screen();
		// A chat its user did not quit is kept as though it still ran.
		let cut_off = p.cut_off.as_ref().and_then(|(_, handle)| handle.as_ref());
		let handle = p.handles.handle.as_ref().or(cut_off);
		PaneState {
			pane,
			program: p.program.clone(),
			args: p.args.clone(),
			omp_session_file: match handle {
				Some(Handle::Omp(file)) => Some(file.clone()),
				_ => None,
			},
			acp_session: match handle {
				Some(Handle::Acp(session)) => Some(session.clone()),
				_ => None,
			},
			command: p
				.running
				.as_ref()
				.map(|(line, _)| line)
				.or_else(|| p.cut_off.as_ref().map(|(line, _)| line))
				.cloned(),
			cut_off: p.cut_off.is_some(),
			resume: p.resume.clone(),
			saved_at_ms: (!p.resume.is_empty()).then(state::unix_now_ms),
			cwd: p.dir().to_string_lossy().into_owned(),
			width: p.pixels.0,
			height: p.pixels.1,
			identity: p.identity.clone(),
			cols: screen.cols(),
			rows: screen.rows(),
			exited: p.exited,
			keep_open: p.keep_open,
			prompt: p.prompt,
			screen: Bytes::new(),
			history: Bytes::new(),
			plugin: p.plugin.clone(),
			limits: p.limits,
		}
	}

	/// Everything [`Daemon::state`] keeps, each scrollback's newest
	/// `history_cap` bytes (`usize::MAX`: whole), structure or not.
	pub(super) fn snapshot(&self, history_cap: usize) -> State {
		let _span = tracing::debug_span!("daemon_snapshot", count = self.panes.len()).entered();
		// Mirrors of tmux panes, and `tmux -CC` clients' panes, are made
		// again from tmux's output.
		let panes = self
			.panes
			.iter()
			.filter(|(_, p)| p.shadow.is_none() && p.cc.is_none())
			.map(|(&pane, p)| Self::snapshot_pane(pane, p, history_cap))
			.collect();
		State {
			next_block: self.windows.next_block,
			layouts: self.windows.layouts.clone(),
			theme: self.defaults.looks.theme,
			surfaces: self.defaults.told.then_some(self.defaults.looks.surfaces),
			panes,
		}
	}

	/// Takes over what the daemon before it saved (it crashed, was stopped
	/// or idled out): its structure for the next
	/// window, and each pane afresh in its last directory at its last size,
	/// under its saved screen and scrollback (its surfaces closed, read-only
	/// there): an agent pane whose chat session is known resuming it
	/// ([`state::relaunch`]) or else, when restartable, running its command
	/// again ([`state::rerun`]), any other its program as a login shell
	/// (with its native prompt style), which resumes the chat it was
	/// running once its prompt shows ([`state::typed_reopen`]), else runs
	/// the restartable program it was running ([`state::typed_rerun`]);
	/// an omp that understands
	/// `--restore` restores it instead ([`Handle::reopen`]), going on with
	/// what the end cut off. A plugin block starts
	/// again from the state it saved last, on a blank screen. The structure
	/// marks the login shells restored so windows drop the agent commands
	/// they named ([`mark_restored`]).
	pub(super) fn restore(&mut self, saved: State) {
		let _span = tracing::debug_span!("daemon_restore", count = saved.panes.len()).entered();
		tracing::info!(count = saved.panes.len(), "restoring daemon panes");
		if let Some(dir) = self.saves.store.resume_dir() {
			state::clean_resume_dir(&dir);
		}
		self.saves.hold();
		self.windows.skip_to(saved.next_block);
		self.defaults.looks.theme = saved.theme;
		// The restored shells get what the last window said.
		if let Some(surfaces) = saved.surfaces {
			self.defaults.looks.surfaces = surfaces;
			self.defaults.told = true;
		}
		let (mut restored, mut lost) = (Vec::new(), Vec::new());
		let mut seeded = Vec::with_capacity(saved.panes.len());
		// Each pane goes back to the window key whose structure names it.
		let owners: HashMap<u64, &str> = saved
			.layouts
			.iter()
			.flat_map(|(window, layout)| pane_ids(layout).into_iter().map(|id| (id, window.as_str())))
			.collect();
		for pane in saved.panes {
			let id = pane.pane;
			let kept = pane.clone();
			let window = owners.get(&id).copied().unwrap_or_default().to_owned();
			// A safe start (#113): a pane whose restore panics is left out,
			// the others restore. AssertUnwindSafe: a panic leaves at most
			// this pane half started, which goes below.
			let restore = std::panic::AssertUnwindSafe(|| self.restore_pane(pane, window));
			match crate::unwind::isolate("daemon restore", id, restore) {
				Some(true) => {
					restored.push(id);
					seeded.push(kept);
				},
				Some(false) => seeded.push(kept),
				None => {
					self.drop_pane(id);
					self.sync_panes();
					lost.push(id);
				},
			}
		}
		self.saves.store.seed(seeded);
		// A pane left out leaves the structure too: no window keeps a leaf
		// naming it.
		self.windows.layouts = saved
			.layouts
			.iter()
			.map(|(window, layout)| {
				(window.clone(), without_panes(&mark_restored(layout, &restored), &lost))
			})
			.collect();
		self.windows.revise_all();
		self.tell_notes();
	}

	/// Starts saved pane `pane` again in window key `window`
	/// ([`Self::restore`]); true when it runs a login shell in place of its
	/// program (the structure marks it restored).
	pub(super) fn restore_pane(&mut self, pane: PaneState, window: String) -> bool {
		if pane.plugin.is_some() {
			self.restore_block(pane, window);
			return false;
		}
		let seed = state::seed(
			&pane,
			profile::config(
				self.defaults.looks.theme,
				self.defaults.looks.scrollback,
				self.mirror_lenses(),
			),
		);
		let running = pane.cut_off || seed.as_ref().is_some_and(|s| s.running);
		let restart = self.restart_plan(&pane, running);
		let relaunched = restart.relaunched;
		// Its program, arguments and folder are the restart's.
		let spawn = Spawn {
			pane:      pane.pane,
			cwd:       String::new(),
			program:   String::new(),
			args:      Vec::new(),
			cols:      pane.cols,
			rows:      pane.rows,
			theme:     None,
			keep_open: pane.keep_open,
			// The native prompt is the window's to give (a viewer
			// preference): a restored shell starts again with the one it had.
			prompt:    pane.prompt,
			plugin:    None,
			limits:    pane.limits,
			reopens:   None,
		};
		if let Err(error) = self.start_restart(spawn, restart, pane.identity, window) {
			tracing::warn!(id = pane.pane, error = %error, "cannot restore daemon pane");
			return false;
		}
		if !pane.resume.is_empty() {
			// Persist consumption immediately so a failed resume or startup
			// crash is never retried on the next restart.
			self.saves.resume_dirty = true;
		}
		if let Some(p) = self.panes.get_mut(&pane.pane) {
			p.resize(pane.cols, pane.rows, pane.width, pane.height);
			if let Some(seed) = seed {
				let screen = p.term.screen_mut();
				screen.seed_surfaces(seed.surfaces.0, &seed.surfaces.1);
				if let Err(error) = screen.restore_history(&seed.history) {
					tracing::warn!(id = pane.pane, error = %error, "cannot restore pane history");
				}
				// The caption windows seed the pane's title from.
				let title: String = seed.title.chars().filter(|c| !c.is_control()).collect();
				if !title.is_empty() {
					screen.feed(format!("\x1b]2;{title}\x07").as_bytes());
				}
			}
		}
		!relaunched
	}

	/// How saved pane `pane` starts again: as its OSC 7577 record says
	/// ([`state::plan_resume`]); else an agent pane resuming the chat it
	/// reported ([`state::relaunch`]) or, its program still running, its
	/// restartable command again ([`state::rerun`]); else a login shell,
	/// typed at its first prompt the chat or restartable command it was
	/// `running` ([`state::typed_reopen`], [`state::typed_rerun`]). The
	/// plugins' `reopen` filters hear of the chat as pane `pane.pane`'s.
	pub(super) fn restart_plan(&self, pane: &PaneState, running: bool) -> Restart {
		let resume_plan = (!stencil_sys::user::is_elevated())
			.then(stencil_sys::user::current_id)
			.flatten()
			.and_then(|user| state::plan_resume(pane, &user, self.reopen_hooked()));
		match resume_plan {
			Some(
				state::ResumePlan::Direct { program, args, cwd }
				| state::ResumePlan::ShellExec { program, args, cwd },
			) => Restart { program, args, cwd, relaunched: true, typed: None, resume_file: None },
			Some(state::ResumePlan::ShellFile { argv, cwd }) => {
				let dir = self
					.saves
					.store
					.resume_dir()
					.or_else(|| state::state_dir().map(|d| d.join("resume")));
				Restart {
					program: pane.program.clone(),
					args: profile::login_args(&pane.program),
					cwd,
					relaunched: false,
					typed: None,
					resume_file: dir.and_then(|d| state::write_resume_file(&d, pane.pane, &argv)),
				}
			},
			Some(state::ResumePlan::Blocked) => Restart {
				program:     pane.program.clone(),
				args:        profile::login_args(&pane.program),
				cwd:         pane.cwd.clone(),
				relaunched:  false,
				typed:       None,
				resume_file: None,
			},
			None => {
				let handle = pane
					.acp_session
					.clone()
					.map(Handle::Acp)
					.or_else(|| pane.omp_session_file.clone().map(Handle::Omp));
				let handle = handle.as_ref();
				let reopen = Reopen::Resume;
				let filter = |opening: Opening<'_>| {
					let line = pane.command.as_deref();
					self.filter_reopen(pane.pane, &pane.cwd, &pane.program, line, opening)
				};
				let relaunch = state::relaunch(&pane.program, &pane.args, handle, reopen, filter)
					.or_else(|| {
						pane
							.exited
							.is_none()
							.then(|| state::rerun(&pane.program, &pane.args))
							.flatten()
					});
				let typed = running
					.then(|| {
						state::typed_reopen(&pane.program, &pane.args, handle, reopen, filter)
							.or_else(|| state::typed_rerun(&pane.args, pane.command.as_deref()))
					})
					.flatten();
				Restart {
					program: pane.program.clone(),
					relaunched: relaunch.is_some(),
					args: relaunch.unwrap_or_else(|| profile::login_args(&pane.program)),
					cwd: pane.cwd.clone(),
					typed,
					resume_file: None,
				}
			},
		}
	}

	/// Starts `spawn`'s pane (its size, looks and limits) for `identity` in
	/// window key `window` as `restart` says: its program, arguments and
	/// folder in place of `spawn`'s, its line typed and its resume file run
	/// at the first prompt.
	///
	/// # Errors
	/// As [`Self::start`]; the resume file is removed then.
	pub(super) fn start_restart(
		&mut self,
		spawn: Spawn,
		restart: Restart,
		identity: Identity,
		window: String,
	) -> Result<(), String> {
		let Restart { program, args, cwd, typed, resume_file, .. } = restart;
		let spawn = Spawn { program, args, cwd, ..spawn };
		if let Err(error) = self.start_with(&spawn, identity, window, resume_file.as_deref()) {
			if let Some(path) = resume_file {
				let _ = std::fs::remove_file(path);
			}
			return Err(error);
		}
		if let Some(p) = self.panes.get_mut(&spawn.pane) {
			p.resume_file = resume_file;
			if let Some(line) = typed {
				p.type_line(line);
			}
		}
		Ok(())
	}

	/// Starts saved plugin block pane `pane` again in window key `window`:
	/// its block with the state it saved last, at its last size, on a blank
	/// screen.
	pub(super) fn restore_block(&mut self, pane: PaneState, window: String) {
		let spawn = Spawn {
			pane:      pane.pane,
			cwd:       pane.cwd,
			program:   String::new(),
			args:      Vec::new(),
			cols:      pane.cols,
			rows:      pane.rows,
			theme:     None,
			keep_open: pane.keep_open,
			prompt:    None,
			plugin:    pane.plugin,
			limits:    None,
			reopens:   None,
		};
		if let Err(error) = self.start(&spawn, pane.identity, window) {
			tracing::warn!(id = spawn.pane, error = %error, "cannot restore plugin block");
			return;
		}
		if let Some(p) = self.panes.get_mut(&spawn.pane) {
			p.resize(pane.cols, pane.rows, pane.width, pane.height);
		}
	}
}
