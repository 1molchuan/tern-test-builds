//! One pane's program as the daemon runs it ([`Pane`]).

use super::*;

/// How long keys typed into a pane wait for the command its shell is typed
/// ([`Typed`]): a shell that shows no marked prompt by then gets them.
pub(super) const HOLD_TYPING: Duration = Duration::from_secs(10);

/// What a pane's shell is typed at its first prompt ([`Pane::typed`]) and
/// the keys typed into the pane before that command starts, which go to it
/// once it runs instead of reaching the shell's prompt before the line.
pub(super) struct Typed {
	/// The line, until it is typed.
	pub(super) line:  Option<String>,
	/// When the pane began waiting for it.
	pub(super) since: Instant,
	/// The keys typed meanwhile.
	pub(super) held:  Vec<u8>,
}

impl Typed {
	/// Waiting to type `line`.
	pub(super) fn new(line: String) -> Self {
		Self { line: Some(line), since: Instant::now(), held: Vec::new() }
	}
}

/// One pane's program.
pub(super) struct Pane {
	/// The program and its authoritative screen.
	pub(super) term:        Terminal,
	/// Its pseudoterminal is still open: its program runs, or its output
	/// has not ended yet ([`Terminal::output_closed`]).
	pub(super) open:        bool,
	/// Its exit status once it ended.
	pub(super) exited:      Option<i32>,
	/// Who started it (`tern whoami`).
	pub(super) identity:    Identity,
	/// Where it started.
	pub(super) cwd:         PathBuf,
	/// The program started (a login shell resolved to its path).
	pub(super) program:     String,
	/// The pixel size of its grid, as the window last said (0: unknown).
	pub(super) pixels:      (u16, u16),
	/// The program's arguments.
	pub(super) args:        Vec<String>,
	/// It stays after its program exits, until killed.
	pub(super) keep_open:   bool,
	/// When its program last wrote (or started).
	pub(super) wrote_at:    Instant,
	/// The window key whose windows show it.
	pub(super) window:      String,
	/// Chat session handle tracked from OSC 1337 user variables across OSC 133
	/// command boundaries (`shell_events`).
	pub(super) handles:     HandleTracker,
	/// Accepted OSC 7577 program resume records for this pane, newest last.
	pub(super) resume:      Vec<ResumeRecord>,
	/// One-time `TERN_RESUME_FILE` created for this restored pane, removed on
	/// pane drop if the shell did not consume it.
	pub(super) resume_file: Option<PathBuf>,
	/// What its shell is typed at its first prompt to open a chat session
	/// ([`state::typed_reopen`]) or run a program again
	/// ([`state::typed_rerun`]): a restored shell's, the chat or program it
	/// ran, or a fork's, the chat it forks; `None` once the command it
	/// typed (or one the shell ran first) starts. Keys typed into the pane
	/// meanwhile wait for that command ([`Pane::input`]).
	pub(super) typed:       Option<Typed>,
	/// The plugin block it runs in place of a program, with the state the
	/// block saved last.
	pub(super) plugin:      Option<PluginLaunch>,
	/// Where a plugin block's output goes (its terminal reads it).
	pub(super) inbox:       Option<Inbox>,
	/// The shell command it runs and when that began (hooks hear how long
	/// it took).
	pub(super) running:     Option<(String, Instant)>,
	/// The shell command that ended without its user quitting it
	/// ([`state::quit`]: a shutdown's SIGTERM, a crash), with the chat it
	/// reported; `None` once another starts. Saves keep both as though it
	/// still ran, so a restore brings it back.
	pub(super) cut_off:     Option<(String, Option<Handle>)>,
	/// Where its program works, as the system last said
	/// ([`Daemon::follow_dir`]; `None` until read): a pane running a
	/// command, whose shell reports no directory, follows its program
	/// (an agent resuming a session elsewhere moves there).
	pub(super) moved_to:    Option<PathBuf>,
	/// The tmux client in front of its shell ([`Daemon::follow_tmux`]).
	pub(super) tmux:        FollowedTmux,
	/// Whether its windows were last told its program waits for a password
	/// ([`Reply::PasswordInput`]); `None` until they were told at all.
	pub(super) password:    Option<bool>,
	/// The tmux pane it mirrors ([`watch`]): no user's pane, so no
	/// structure, state file, plugin or event names it, and only windows
	/// at [`wire::TMUX_LEVEL`] get it.
	pub(super) shadow:      Option<watch::Shadow>,
	/// Its tab's resource ceilings, whose sandbox its program runs in
	/// ([`Spawn::limits`]).
	pub(super) limits:      Option<TabLimits>,
	/// Its outputs teed so far ([`Reply::Output`]'s `seq`).
	pub(super) seq:         u64,
	/// What windows that pull their screens got of it, for one resuming
	/// ([`Daemon::sync`]).
	pub(super) sent:        Replay,
	/// What its program asks of its user, for the clients following it
	/// ([`Request::Attention`]).
	pub(super) attention:   Attention,
	/// Whether any field serialized into [`PaneState`] changed since this pane
	/// was last snapshotted for incremental autosave.
	pub(super) state_dirty: bool,
	/// Whether this pane has been sent to [`Store`] at least once.
	pub(super) persisted:   bool,
	/// The native prompt was turned off while its shell's editor did not
	/// read keys: it leaves for its own prompt once it does
	/// ([`Self::leave_bridge`]).
	pub(super) leaving:     bool,
}

/// What the daemon knows of a tmux client in front of a pane's shell,
/// which keeps the directories its own shells report (OSC 7) to itself.
#[derive(Debug, Default)]
pub(super) struct FollowedTmux {
	/// Where the tmux pane it shows works, as its server last said; `None`
	/// while no tmux client is in front, or before its server answered.
	pub(super) dir:    Option<PathBuf>,
	/// A question to its server is on its way ([`Note::Tmux`]).
	pub(super) asking: bool,
}

impl Pane {
	/// Has the shell leave the native prompt for its own
	/// ([`stencil_term::Screen::bridge_leave_frame`]): now while its editor
	/// reads keys, else once it does (a command runs, startup files load or
	/// the next prompt is on its way), [`Self::leaving`] until then.
	pub(super) fn leave_bridge(&mut self) {
		let screen = self.term.screen();
		self.leaving = !screen.bridge_ready();
		if !self.leaving {
			let frame = screen.bridge_leave_frame();
			self.term.write(&frame);
		}
	}

	/// A Return goes to the program: a shell running the native prompt
	/// resolves the line it submits with the agents settings as saved now
	/// ([`crate::settings::saved_command_options`]), changed since it
	/// started or not.
	pub(super) fn submitting(&mut self) {
		if self.term.screen().bridge_active() {
			self
				.term
				.screen_mut()
				.set_command_options(crate::settings::saved_command_options());
		}
	}

	/// Writes the keys a window typed to its program, holding them while
	/// its shell is yet to run the line it is typed ([`Typed`]), at most
	/// [`HOLD_TYPING`]: past that the line is given up and the keys held
	/// go first.
	pub(super) fn input(&mut self, bytes: &[u8]) {
		if bytes.iter().any(|b| matches!(b, b'\r' | b'\n')) {
			self.submitting();
		}
		if let Some(typed) = &mut self.typed {
			if typed.since.elapsed() < HOLD_TYPING {
				typed.held.extend_from_slice(bytes);
				return;
			}
			if let Some(typed) = self.typed.take()
				&& !typed.held.is_empty()
			{
				self.term.write(&typed.held);
			}
		}
		self.term.write(bytes);
	}
}

impl Pane {
	/// Its directory: where the tmux pane a tmux client in front of its
	/// shell shows works ([`Pane::tmux`]), else as its shell last reported
	/// it (OSC 7), else where its program works ([`Pane::moved_to`]), else
	/// where it started.
	pub(super) fn dir(&self) -> &Path {
		self
			.tmux
			.dir
			.as_deref()
			.or_else(|| self.term.screen().cwd())
			.or(self.moved_to.as_deref())
			.unwrap_or(self.cwd.as_path())
	}

	/// Whether its program, still running, waits for a password.
	pub(super) fn password_input(&self) -> bool {
		self.open && self.exited.is_none() && self.term.password_input()
	}

	/// Whether it follows where its program works ([`Pane::moved_to`]): it
	/// runs a command (`-c`: an agent), which still runs, and no shell
	/// reported a directory (OSC 7), which would say better.
	pub(super) fn follows_dir(&self) -> bool {
		self.plugin.is_none()
			&& self.exited.is_none()
			&& self.args.iter().any(|a| a == "-c")
			&& self.term.screen().cwd().is_none()
	}

	/// Resizes its pseudoterminal to `cols`×`rows` over a `width`×`height`
	/// pixel grid (0: unknown); true when its columns or rows changed.
	pub(super) fn resize(&mut self, cols: u16, rows: u16, width: u16, height: u16) -> bool {
		let before = (self.term.screen().cols(), self.term.screen().rows());
		if width > 0 && height > 0 {
			let cell = CellSize::new(
				u32::from(width) / u32::from(cols.max(1)),
				u32::from(height) / u32::from(rows.max(1)),
			);
			self.term.resize_pixels(cols, rows, cell);
		} else {
			self.term.resize(cols, rows);
		}
		self.pixels = (width, height);
		before != (self.term.screen().cols(), self.term.screen().rows())
	}

	/// What [`Request::Inspect`] tells about it.
	pub(super) fn info(&self, pane: u64) -> PaneInfo {
		let screen = self.term.screen();
		PaneInfo {
			pane,
			program: self.program.clone(),
			args: self.args.clone(),
			cwd: self.dir().to_string_lossy().into_owned(),
			cols: screen.cols(),
			rows: screen.rows(),
			width: self.pixels.0,
			height: self.pixels.1,
			exited: self.exited,
			identity: self.identity.clone(),
			keep_open: self.keep_open,
			title: screen.title().to_owned(),
			followed: self.tmux.dir.is_some(),
			omp_session_file: match &self.handles.handle {
				Some(Handle::Omp(file)) => Some(file.clone()),
				_ => None,
			},
			quiet_ms: u64::try_from(self.wrote_at.elapsed().as_millis()).unwrap_or(u64::MAX),
			working: screen
				.status()
				.current()
				.is_some_and(|record| record.state.under_way()),
		}
	}

	/// Whether it meets `until`, `since` being when the wait began: `None`
	/// while it does not yet, the error when it never will.
	pub(super) fn meets(
		&self,
		until: Until,
		since: Instant,
	) -> Option<Result<Option<i32>, &'static str>> {
		match until {
			Until::Exit => self.exited.map(|status| Ok(Some(status))),
			Until::Prompt if self.term.screen().at_shell_prompt() => Some(Ok(None)),
			Until::Prompt => self
				.exited
				.map(|_| Err("the program exited without a prompt")),
			Until::Idle(ms) => {
				let quiet = self.wrote_at.max(since).elapsed();
				(self.exited.is_some() || quiet >= Duration::from_millis(u64::from(ms)))
					.then_some(Ok(None))
			},
		}
	}
}

impl Daemon {
	/// Takes pane `pane` out of the daemon: the one exit path every removal
	/// site uses, so no window keeps a size, sync or credit for it and its
	/// prompts close. Marking the state dirty, events and syncing panes stay
	/// with the caller.
	pub(super) fn drop_pane(&mut self, pane: u64) -> Option<Pane> {
		// Its recording ends with it, its windows told while it is still here.
		self.cast_ended(pane);
		let dropped = self.panes.remove(&pane);
		if let Some(path) = dropped.as_ref().and_then(|p| p.resume_file.as_deref()) {
			let _ = std::fs::remove_file(path);
		}
		for client in self.clients.values_mut() {
			client.view.forget(pane);
		}
		self.windows.checkouts.remove(&pane);
		self.prompts.close(pane);
		dropped
	}
}
