//! The shell on a pseudoterminal: spawning, the reader thread, input and
//! resizing.
//!
//! state mouse reporting needs. Output is read on a background thread into a
//! queue; the UI calls [`Terminal::pump`] (after its `wake`) to parse it on its
//! own thread and draw the screen.

#[cfg(all(test, unix))]
mod tests;

use std::{
	io::{Read, Write},
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::{CellSize, Config, Event, KeyEvent, MouseButton, MouseEvent, Screen, shell, terminfo};

/// How long a synchronized update may keep the screen from being drawn before
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(2);

/// Why a terminal could not start.
#[derive(Debug, thiserror::Error)]
pub enum TermError {
	/// Opening the pseudoterminal failed.
	#[error("could not open a pseudoterminal: {0}")]
	Open(String),
	/// Starting the program failed.
	#[error("could not start {program}: {reason}")]
	Spawn {
		/// The program that was started.
		program: String,
		/// What went wrong.
		reason:  String,
	},
	/// Taking the pseudoterminal's reader or writer failed.
	#[error("pseudoterminal I/O: {0}")]
	Io(String),
	/// The reader thread could not be started.
	#[error("could not start the reader thread: {0}")]
	Thread(#[from] std::io::Error),
}

/// Whether and how shell integration is offered to the program being spawned.
///
/// The scripts themselves live in the crate's `shell` module; this only
/// selects what the child's environment asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShellIntegration {
	/// Install the scripts and point the supported shells at them, with
	/// kitty's default flag set (`enabled`).
	#[default]
	Enabled,
	/// Do not inject anything; the child gets
	/// `KITTY_SHELL_INTEGRATION=disabled`.
	Disabled,
	/// Install the scripts and set `KITTY_SHELL_INTEGRATION` to these flags
	/// (`enabled`, `no-cursor`, `no-title`, `no-cwd`, `no-prompt-mark`).
	Flags(String),
}

impl ShellIntegration {
	/// The `KITTY_SHELL_INTEGRATION` value this choice exports.
	fn flags(&self) -> &str {
		match self {
			Self::Enabled => "enabled",
			Self::Disabled => "disabled",
			Self::Flags(flags) => flags,
		}
	}
}

/// Everything [`Terminal::spawn_with`] needs to start a program.
///
/// [`Terminal::spawn`] and [`Terminal::spawn_command`] are the shortcuts for
/// the shell and for an arbitrary program with default settings.
#[derive(Clone, Debug)]
pub struct SpawnOptions<'a> {
	/// The program to run; resolved through `PATH` when it is not absolute.
	pub program:           &'a str,
	/// The program's arguments, without the program itself.
	pub args:              &'a [&'a str],
	/// The working directory.
	pub cwd:               &'a Path,
	/// The initial grid width in cells.
	pub cols:              u16,
	/// The initial grid height in cells.
	pub rows:              u16,
	/// Screen settings: scrollback, theme, clipboard policy, word characters.
	pub config:            Config,
	/// Whether and how to inject shell integration.
	pub shell_integration: ShellIntegration,
}

/// A program on a pseudoterminal, parsed into a [`Screen`].
///
/// Output is read on a background thread into a queue; the UI calls
/// [`Terminal::pump`] (after `wake`) to parse it on its own thread. Dropping
/// the terminal kills the program.
pub struct Terminal {
	/// The pseudoterminal's controlling side (for resizing).
	master:          Box<dyn MasterPty + Send>,
	/// Input to the program.
	writer:          Box<dyn Write + Send>,
	/// The program.
	child:           Box<dyn Child + Send + Sync>,
	/// Output read but not yet parsed.
	inbox:           Arc<Mutex<Vec<u8>>>,
	/// The screen model.
	screen:          Screen,
	/// The program's exit code once known.
	status:          Option<i32>,
	/// The cell the pointer was last in, so mouse motion is only reported when
	/// the cell changes (except in the SGR-pixel encoding).
	last_mouse_cell: Option<(u16, u16)>,
	/// The button currently held, filled into a motion that carries none.
	held_button:     Option<MouseButton>,
	/// The last focus state reported by the embedder; focus events are only
	/// sent on a real transition.
	focus:           Option<bool>,
	/// When the current synchronized-update block began, for [`SYNC_TIMEOUT`].
	sync_started:    Option<Instant>,
}

impl std::fmt::Debug for Terminal {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Terminal")
			.field("screen", &self.screen)
			.field("status", &self.status)
			.finish_non_exhaustive()
	}
}

impl Terminal {
	/// Spawns the user's login shell in `cwd` at `cols`×`rows`
	/// (`$SHELL -l`, else `/bin/zsh` or `/bin/sh`; `%COMSPEC%` or `cmd.exe` on
	/// Windows), like kitty's default child. `wake` runs on the reader thread
	/// when output arrives or the program exits.
	///
	/// # Errors
	/// When the pseudoterminal, the shell or the reader thread cannot start.
	pub fn spawn(
		cwd: &Path,
		cols: u16,
		rows: u16,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Result<Self, TermError> {
		let (program, args) = shell();
		Self::spawn_with(
			SpawnOptions {
				program: &program,
				args: &args,
				cwd,
				cols,
				rows,
				config: Config::default(),
				shell_integration: ShellIntegration::Enabled,
			},
			wake,
		)
	}

	/// Spawns `program` with `args` like [`Terminal::spawn`] does the shell.
	///
	/// # Errors
	/// When the pseudoterminal, the program or the reader thread cannot start.
	pub fn spawn_command(
		program: &str,
		args: &[&str],
		cwd: &Path,
		cols: u16,
		rows: u16,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Result<Self, TermError> {
		Self::spawn_with(
			SpawnOptions {
				program,
				args,
				cwd,
				cols,
				rows,
				config: Config::default(),
				shell_integration: ShellIntegration::Enabled,
			},
			wake,
		)
	}

	/// Spawns a program with full control over its settings, the environment
	/// and shell integration.
	///
	/// The child gets kitty's environment: `TERM=xterm-kitty` with `TERMINFO`
	/// pointing at the generated entry, `COLORTERM=truecolor`, a fresh
	/// `KITTY_WINDOW_ID`, this process's `KITTY_PID`, `PWD` for the working
	/// directory, and `LANG` when nothing else selects a locale. Supported
	/// shells (`zsh`, `bash`, `fish`) are pointed at the integration scripts
	/// according to `shell_integration`.
	///
	/// # Errors
	/// When the pseudoterminal, the program or the reader thread cannot start.
	pub fn spawn_with(
		options: SpawnOptions<'_>,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Result<Self, TermError> {
		let SpawnOptions { program, args, cwd, cols, rows, config, shell_integration } = options;
		let (cols, rows) = (cols.max(1), rows.max(1));
		let pair = native_pty_system()
			.openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
			.map_err(|e| TermError::Open(e.to_string()))?;

		let mut args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
		let mut env = child_env(cwd, &shell_integration);
		if let Some(dir) = shell_dir() {
			shell::inject(program, &mut args, &mut env, dir);
		}
		let mut command = CommandBuilder::new(program);
		command.args(&args);
		command.cwd(cwd);
		for (key, value) in &env {
			command.env(key, value);
		}

		let child = pair
			.slave
			.spawn_command(command)
			.map_err(|e| TermError::Spawn { program: program.to_owned(), reason: e.to_string() })?;
		drop(pair.slave);
		let reader = pair
			.master
			.try_clone_reader()
			.map_err(|e| TermError::Io(e.to_string()))?;
		let writer = pair
			.master
			.take_writer()
			.map_err(|e| TermError::Io(e.to_string()))?;
		let inbox = Arc::new(Mutex::new(Vec::new()));
		let queue = Arc::clone(&inbox);
		thread::Builder::new()
			.name("kraken-pty-reader".into())
			.spawn(move || read_loop(reader, &queue, &wake))?;
		Ok(Self {
			master: pair.master,
			writer,
			child,
			inbox,
			screen: Screen::with_config(cols, rows, config),
			status: None,
			last_mouse_cell: None,
			held_button: None,
			focus: None,
			sync_started: None,
		})
	}

	/// Parses queued output into the screen and writes the screen's answers
	/// back to the program; true when the UI has something new to draw.
	///
	/// While the program holds a synchronized update (kitty mode 2026) nothing
	/// is drawn: the function returns false until the block ends or
	/// timer does) and true is returned. Call it on every wake; the timeout is
	/// checked on each call.
	pub fn pump(&mut self) -> bool {
		let bytes = std::mem::take(&mut *self.inbox.lock());
		let mut changed = !bytes.is_empty();
		if changed {
			self.screen.feed(&bytes);
		}
		self.flush_replies();
		if self.screen.synchronized() {
			let now = Instant::now();
			match self.sync_started {
				Some(start) if now.duration_since(start) >= SYNC_TIMEOUT => {
					self.screen.clear_synchronized();
					self.sync_started = None;
					changed = true;
				},
				Some(_) => return false,
				None => {
					self.sync_started = Some(now);
					return false;
				},
			}
		} else {
			self.sync_started = None;
		}
		changed
	}

	/// Writes raw input and returns the viewport to the live screen. Writes to
	/// an exited program are dropped.
	pub fn write(&mut self, bytes: &[u8]) {
		self.screen.scroll_display(i32::MIN);
		self.send(bytes);
	}

	/// Pastes `text` into the program from the clipboard, bracketed when the
	/// program enabled mode 2004 and announced as a paste event when it
	/// enabled mode 5522 (see [`Terminal::paste_with`]).
	pub fn paste(&mut self, text: &str) {
		self.paste_with(text, crate::ClipboardTarget::Clipboard);
	}

	/// Pastes `text` from `target`, like [`Terminal::paste`] for the clipboard.
	///
	/// With mode 5522 ("paste events") on, the text is *not* sent: the program
	/// is told which MIME types are available and can read the data itself with
	/// an OSC 5522 request, authorised by a fresh one-time password. Without
	/// the mode, the text goes to the program directly — bracketed with
	/// `ESC [ 200 ~` … `ESC [ 201 ~` when it enabled mode 2004.
	pub fn paste_with(&mut self, text: &str, target: crate::ClipboardTarget) {
		if self.screen.paste_events() {
			// The terminal only hands the program text, so `text/plain` is the
			// one type it can offer. Anything richer belongs to the embedder's
			// clipboard integration.
			let mime_types = ["text/plain".to_owned()];
			let password = one_time_password();
			for packet in self.screen.paste_event(target, &mime_types, &password) {
				self.send(&packet);
			}
			return;
		}
		let bytes = crate::encode_paste(text, self.screen.bracketed_paste());
		self.write(&bytes);
	}

	/// Encodes `event` with the program's current keyboard flags and
	/// application-cursor mode and writes it; false when the event sends
	/// nothing.
	///
	/// With mode 19997 (`HANDLE_TERMIOS_SIGNALS`) set, a one-byte key that the
	/// pseudoterminal's line discipline would turn into a signal (`^C`, `^\`,
	/// `^Z`) signals the foreground process group instead of being written, as
	/// kitty does.
	#[must_use]
	pub fn key(&mut self, event: &KeyEvent<'_>) -> bool {
		let bytes = crate::encode_key(event, self.screen.key_flags(), self.screen.app_cursor());
		if bytes.is_empty() {
			return false;
		}
		if bytes.len() == 1 && self.screen.termios_signals() && self.signal_for_key(bytes[0]) {
			return true;
		}
		self.write(&bytes);
		true
	}

	/// Reports `event` to the program if its mouse modes ask for it, and says
	/// whether the program consumed it.
	///
	/// `false` means the program is not tracking this event — tracking is off,
	/// the event kind is not requested, the pointer is still in the same cell
	/// during motion, or the encoding cannot express the coordinate — so the
	/// embedder may use it for its own selection.
	pub fn mouse(&mut self, event: &MouseEvent) -> bool {
		let tracking = self.screen.mouse_tracking();
		let encoding = self.screen.mouse_encoding();
		let changed = self.last_mouse_cell != Some((event.col, event.row));
		self.last_mouse_cell = Some((event.col, event.row));
		self.update_held_button(event);
		if tracking == crate::mouse::MouseTracking::Off {
			return false;
		}
		let mut event = *event;
		if event.action == crate::MouseAction::Motion && event.button.is_none() {
			event.button = self.held_button;
		}
		if event.action == crate::MouseAction::Motion
			&& encoding != crate::mouse::MouseEncoding::SgrPixel
			&& !changed
		{
			return false;
		}
		match crate::mouse::encode_mouse(&event, tracking, encoding) {
			Some(bytes) => {
				self.write(&bytes);
				true
			},
			None => false,
		}
	}

	/// Reports that the pointer left the text area at pixel position `x`,`y`.
	///
	/// Only the SGR-pixel encoding (mode 1016) has a leave report; this writes
	/// nothing in any other encoding. Returns whether a report was written.
	#[must_use]
	pub fn mouse_leave(&mut self, mods: crate::Mods, x: u32, y: u32) -> bool {
		match crate::mouse::encode_mouse_leave(mods, x, y, self.screen.mouse_encoding()) {
			Some(bytes) => {
				self.write(&bytes);
				true
			},
			None => false,
		}
	}

	/// Reports a focus transition to the program, when it asked for them
	/// (mode 1004). Only a real change of state sends anything; returns whether
	/// a report was written.
	#[must_use]
	pub fn focus(&mut self, focused: bool) -> bool {
		if self.focus == Some(focused) {
			return false;
		}
		self.focus = Some(focused);
		if !self.screen.focus_events() {
			return false;
		}
		self.write(crate::mouse::encode_focus(focused));
		true
	}

	/// Reports the window's visibility to the program when it asked for
	/// visibility reports (mode 2033); a repeat of the current state sends
	/// nothing.
	pub fn set_visible(&mut self, visible: bool) {
		self.screen.set_visibility(visible);
		self.flush_replies();
	}

	/// Takes the events the program raised for the embedder (bell, …), oldest
	/// first.
	pub fn events(&mut self) -> Vec<Event> {
		self.screen.take_events()
	}

	/// Runs one embedder answer to a program request — clipboard data,
	/// permission, notification activation — and flushes the screen's answers
	/// to the program immediately.
	pub fn respond(&mut self, f: impl FnOnce(&mut Screen)) {
		f(&mut self.screen);
		self.flush_replies();
	}

	/// Resizes the pseudoterminal (the program gets `SIGWINCH`) and the
	/// screen. The pixel size reported to the pty keeps the last cell size set
	/// with [`Terminal::resize_pixels`].
	pub fn resize(&mut self, cols: u16, rows: u16) {
		let (cols, rows) = (cols.max(1), rows.max(1));
		if (cols, rows) == (self.screen.cols(), self.screen.rows()) {
			return;
		}
		self.apply_resize(cols, rows);
	}

	/// Resizes the screen to `cols`×`rows` cells of `cell` pixels, telling the
	/// pseudoterminal both the cell count and the pixel size, as kitty's
	/// window does.
	pub fn resize_pixels(&mut self, cols: u16, rows: u16, cell: CellSize) {
		let (cols, rows) = (cols.max(1), rows.max(1));
		let cell_changed = self.screen.cell_size() != cell;
		self.screen.set_cell_size(cell);
		if !cell_changed && (cols, rows) == (self.screen.cols(), self.screen.rows()) {
			return;
		}
		self.apply_resize(cols, rows);
	}

	/// The screen model.
	#[must_use]
	pub const fn screen(&self) -> &Screen {
		&self.screen
	}

	/// The screen model, for selection changes.
	pub const fn screen_mut(&mut self) -> &mut Screen {
		&mut self.screen
	}

	/// Scrolls the viewport `delta` lines back into history (negative:
	/// towards the live screen), clamped; 0 offset is the live screen.
	pub fn scroll(&mut self, delta: i32) {
		self.screen.scroll_display(delta);
	}

	/// The program's exit code once it has exited.
	pub fn exit_status(&mut self) -> Option<i32> {
		if self.status.is_none()
			&& let Ok(Some(status)) = self.child.try_wait()
		{
			self.status = Some(status.exit_code() as i32);
		}
		self.status
	}

	/// The title the program set (OSC 0/2).
	#[must_use]
	pub fn title(&self) -> &str {
		self.screen.title()
	}

	/// Resizes the pseudoterminal and the screen and tells the program in-band
	/// when it asked for that (mode 2048).
	fn apply_resize(&mut self, cols: u16, rows: u16) {
		let cell = self.screen.cell_size();
		let pixels = (
			u16::try_from(u64::from(cell.width) * u64::from(cols)).unwrap_or(u16::MAX),
			u16::try_from(u64::from(cell.height) * u64::from(rows)).unwrap_or(u16::MAX),
		);
		// A failed resize leaves the program at the old size; the screen
		// still follows the view so nothing is drawn out of bounds.
		let _ =
			self
				.master
				.resize(PtySize { rows, cols, pixel_width: pixels.0, pixel_height: pixels.1 });
		self.screen.resize(cols, rows);
		self.respond(Screen::send_inband_resize);
	}

	/// Updates the held button from a press or release.
	const fn update_held_button(&mut self, event: &MouseEvent) {
		match event.action {
			crate::MouseAction::Press => {
				if let Some(button) = event.button
					&& !matches!(
						button,
						MouseButton::WheelUp
							| MouseButton::WheelDown
							| MouseButton::WheelLeft
							| MouseButton::WheelRight
					) {
					self.held_button = Some(button);
				}
			},
			crate::MouseAction::Release => self.held_button = None,
			crate::MouseAction::Motion => (),
		}
	}

	/// Signals the foreground process group when `byte` is the pseudoterminal's
	/// interrupt, quit or suspend character and the line discipline would
	/// handle signals; returns whether it did.
	#[cfg(unix)]
	fn signal_for_key(&self, byte: u8) -> bool {
		let Some(fd) = self.master.as_raw_fd() else {
			return false;
		};
		let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
		// SAFETY: `fd` is the master pseudoterminal this terminal owns and
		// stays open for the terminal's lifetime; `attrs` is a valid pointer
		// to a `termios` the call fills in.
		if unsafe { libc::tcgetattr(fd, attrs.as_mut_ptr()) } != 0 {
			return false;
		}
		// SAFETY: `tcgetattr` returned 0, so it initialised `attrs`.
		let attrs = unsafe { attrs.assume_init() };
		if attrs.c_lflag & libc::ISIG == 0 {
			return false;
		}
		let signal = if byte == attrs.c_cc[libc::VINTR] {
			libc::SIGINT
		} else if byte == attrs.c_cc[libc::VSUSP] {
			libc::SIGTSTP
		} else if byte == attrs.c_cc[libc::VQUIT] {
			libc::SIGQUIT
		} else {
			return false;
		};
		// SAFETY: `tcgetpgrp` only reads the terminal's foreground group.
		let group = unsafe { libc::tcgetpgrp(fd) };
		if group <= 0 {
			return false;
		}
		// SAFETY: `group` is a process group id from the terminal; the call
		// only sends `signal` to it.
		(unsafe { libc::killpg(group, signal) }) == 0
	}

	/// Without a pseudoterminal there are no termios signals to send.
	#[cfg(not(unix))]
	fn signal_for_key(&self, _byte: u8) -> bool {
		false
	}

	/// Writes any answers the screen queued (queries, reports) to the program.
	fn flush_replies(&mut self) {
		let replies = self.screen.take_replies();
		if !replies.is_empty() {
			self.send(&replies);
		}
	}

	/// Writes `bytes` to the program. Failure means it has gone away, which
	/// [`Terminal::exit_status`] reports, so the bytes are dropped.
	fn send(&mut self, bytes: &[u8]) {
		let _ = self
			.writer
			.write_all(bytes)
			.and_then(|()| self.writer.flush());
	}
}

impl Drop for Terminal {
	fn drop(&mut self) {
		if self.exit_status().is_none() {
			let _ = self.child.kill();
		}
	}
}

/// The environment a child is started with: the parent's environment (the
/// UTF-8 part of it; the rest is inherited from the process itself) with
/// kitty's own additions.
///
/// kitty's set is the terminal name and its generated terminfo entry, a
/// true-color hint, this window's unique id, the terminal process's pid (kitty
/// sets it for remote control; this crate has none, so it is informational
/// only), the working directory for shells that report it, a UTF-8 locale when
/// the environment names none, and the shell-integration setting. Passing the
/// inherited variables through matters: `shell::inject` reads `HOME`, `ZDOTDIR`
/// and `XDG_DATA_DIRS` to decide how to reach each shell.
fn child_env(cwd: &Path, shell_integration: &ShellIntegration) -> Vec<(String, String)> {
	let mut env: Vec<(String, String)> = std::env::vars_os()
		.filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
		.collect();
	set_env(&mut env, "TERM", terminfo::term_name());
	set_env(&mut env, "COLORTERM", "truecolor");
	set_env(&mut env, "KITTY_WINDOW_ID", &next_window_id().to_string());
	set_env(&mut env, "KITTY_PID", &std::process::id().to_string());
	set_env(&mut env, "KITTY_SHELL_INTEGRATION", shell_integration.flags());
	if cwd.is_dir() {
		set_env(&mut env, "PWD", &cwd.to_string_lossy());
	}
	if let Some(dir) = terminfo_dir() {
		set_env(&mut env, "TERMINFO", &dir.to_string_lossy());
	}
	if cfg!(unix)
		&& ["LANG", "LC_ALL", "LC_CTYPE"]
			.iter()
			.all(|k| std::env::var_os(k).is_none())
	{
		set_env(&mut env, "LANG", "en_US.UTF-8");
	}
	env
}

/// Sets `key` in `env`, replacing an earlier entry with the same key: the last
/// writer wins, as in a process's environment.
fn set_env(env: &mut Vec<(String, String)>, key: &str, value: &str) {
	if let Some(entry) = env.iter_mut().find(|(existing, _)| existing == key) {
		value.clone_into(&mut entry.1);
	} else {
		env.push((key.to_owned(), value.to_owned()));
	}
}

/// The reader thread: appends output to `queue` and wakes the UI until the
/// pseudoterminal closes.
fn read_loop(mut reader: Box<dyn Read + Send>, queue: &Mutex<Vec<u8>>, wake: &dyn Fn()) {
	let mut buf = vec![0; 64 * 1024];
	loop {
		match reader.read(&mut buf) {
			Ok(0) => break,
			Ok(n) => {
				queue.lock().extend_from_slice(&buf[..n]);
				wake();
			},
			Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
			Err(_) => break,
		}
	}
	wake();
}

/// The shell to run and its arguments.
fn shell() -> (String, Vec<&'static str>) {
	if cfg!(windows) {
		let program = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned());
		return (program, Vec::new());
	}
	let program = std::env::var("SHELL")
		.ok()
		.filter(|s| !s.is_empty() && Path::new(s).exists())
		.or_else(|| {
			["/bin/zsh", "/bin/sh"]
				.into_iter()
				.find(|p| Path::new(p).exists())
				.map(Into::into)
		})
		.unwrap_or_else(|| "/bin/sh".to_owned());
	(program, vec!["-l"])
}

/// The next window id, unique within the process; kitty's ids start at one.
fn next_window_id() -> u64 {
	static NEXT: AtomicU64 = AtomicU64::new(1);
	NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The per-user cache directory kitty's data would go under
/// (`$XDG_CACHE_HOME`, `~/Library/Caches` on macOS, `~/.cache` otherwise).
fn cache_dir() -> Option<PathBuf> {
	if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|dir| !dir.is_empty()) {
		return Some(PathBuf::from(dir));
	}
	let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
	if cfg!(target_os = "macos") {
		Some(PathBuf::from(home).join("Library").join("Caches"))
	} else {
		Some(PathBuf::from(home).join(".cache"))
	}
}

/// The directory the compiled terminfo entry was installed into, created and
/// filled on first use; `None` when it could not be written, in which case the
/// child runs without `TERMINFO`.
fn terminfo_dir() -> Option<&'static Path> {
	static DIR: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
		let dir = cache_dir()?.join("stencil-term").join("terminfo");
		terminfo::install(&dir).ok()?;
		Some(dir)
	});
	DIR.as_deref()
}

/// The directory the shell-integration scripts were installed into, created
/// and filled on first use; `None` when they could not be written.
fn shell_dir() -> Option<&'static Path> {
	static DIR: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
		let dir = cache_dir()?.join("stencil-term").join("shell-integration");
		shell::install(&dir).ok()?;
		Some(dir)
	});
	DIR.as_deref()
}

/// A fresh one-time password for a paste event, as the OSC 5522 protocol
/// requires (kitty uses a UUID). 64 bits of hashed, per-process-seeded
/// entropy are enough for a grant that is also tied to the window.
fn one_time_password() -> String {
	use std::hash::{BuildHasher, Hasher};

	static COUNTER: AtomicU64 = AtomicU64::new(0);
	let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
	hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
	hasher.write_u32(std::process::id());
	hasher.write_u128(
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map_or(0, |since| since.as_nanos()),
	);
	format!("{:016x}", hasher.finish())
}
