//! The daemon's state on disk, so that a daemon started after it crashed can
//! offer its sessions again ([`State`] is the format).
//!
//! The file is `daemon.state` in the user's state directory ([`path`];
//! `%LOCALAPPDATA%\Tern` on Windows, whose profile ACL keeps it the user's),
//! `0600`, replaced atomically (a temporary file renamed over it). The loop
//! captures the state right after a window sends its structure and, while
//! panes write output, every [`SAVE_EVERY`]; the [`Store`]'s thread caps,
//! encodes and writes it, so the loop never waits on the disk. A daemon that
//! exits cleanly (no window and nothing running) deletes the file; one
//! told to stop (on Unix SIGTERM, SIGHUP or SIGINT, or a window's
//! [`Request::Stop`](super::wire::Request::Stop)) writes it one last time
//! and keeps it.
//!
//! A daemon that finds the file as it starts (holding the lock, so no other
//! daemon runs) starts every saved pane afresh in its last directory at its
//! last size, with the saved screen and scrollback ([`seed`]) as scrollback
//! above what the new program shows. A shell that sat at its prompt leaves
//! that prompt (and what was half typed on it) out, as the new shell prints
//! its own; a shell running a command keeps every row, the command's line
//! included. Native TSP surfaces on it stay surfaces: the screen snapshot
//! carries their last documents, and they come back closed, read-only in
//! that scrollback where their anchor rows went (not flattened to text),
//! where the new shell's prompts leave them.
//!
//! An agent pane (a login shell running `-c COMMAND`) whose omp reported its
//! session file (the OSC 1337 user variable [`OMP_SESSION_VAR`]), still on
//! disk, runs its command again resuming that session ([`relaunch`]).
//! Every other pane runs its program as a login shell (with the native
//! prompt style it had), and the structure the next window's welcome offers
//! marks it `"restored": true` (its window drops the agent command it
//! named). A shell that was running an omp gets `omp --resume FILE` typed
//! at its first prompt ([`typed_resume`]), so that omp comes back in it as
//! if typed again. The daemon's own saves replace the file from then on.

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::{
	borrow::Cow,
	io::{self, Write as _},
	path::{Path, PathBuf},
	thread::{self, JoinHandle},
	time::Duration,
};

use bytes::Bytes;
use kanal::{Receiver, Sender};
use stencil_platform::user::Env;
use stencil_term::{Config, Prompt, Screen};

use super::wire::{PaneState, State};

/// How often output is saved at most (a new structure is saved at once).
pub(super) const SAVE_EVERY: Duration = Duration::from_secs(10);
/// The least time between two saves a run of structure changes (a split
/// being dragged) causes.
pub(super) const LAYOUT_GAP: Duration = Duration::from_secs(1);
/// Most bytes of (compressed) scrollback kept per pane; older lines go. The
/// daemon snapshots no more than this ([`Screen::save_history_within`]),
/// so a save costs the same however long the scrollback.
pub(super) const PANE_HISTORY_CAP: usize = 2 << 20;
/// Most bytes in the file; past it the biggest scrollbacks lose their
/// oldest lines first.
const STATE_CAP: usize = 64 << 20;
/// The file's name in the state directory.
const FILE: &str = "daemon.state";
/// The OSC 1337 user variable omp sets to its session file's absolute path.
pub(super) const OMP_SESSION_VAR: &str = "omp_session_file";
/// What a POSIX shell's relaunched agent command gets appended: the session
/// file is the shell's first positional parameter, never spliced into the
/// command.
const POSIX_RESUME: &str = " --resume \"$1\"";
/// What a fish relaunched agent command gets appended: fish puts every
/// argument after `-c COMMAND` in `$argv`, so the file is its second.
const FISH_RESUME: &str = " --resume \"$argv[2]\"";
/// The first argument after `-c COMMAND` in a POSIX shell's (its `$0`) or
/// fish's (`$argv[1]`) relaunched agent command.
const RELAUNCHED: &str = "tern";
/// What a PowerShell relaunched agent command gets appended, before the
/// session file's escaped text and a closing `'`: PowerShell joins all after
/// `-c` into one command, so the file goes in as a single-quoted literal.
const POWERSHELL_RESUME: &str = " --resume '";
/// What a restored login shell is typed before the session file (escaped
/// for its single quotes) and a closing `'` to resume the omp it ran
/// ([`typed_resume`]).
const TYPED_RESUME: &str = "omp --resume '";

/// The shell a pane runs in ([`crate::profile::shell`]), which decides how
/// a relaunch of its `-c COMMAND` passes it the session file, and how a
/// [`typed_resume`] quotes it.
#[derive(Clone, Copy)]
enum Flavor {
	/// A POSIX shell (`zsh`, `bash`, `sh`): the file is its first positional
	/// parameter.
	Posix,
	/// fish: the file is `$argv[2]`.
	Fish,
	/// PowerShell: the file is a single-quoted literal in the command.
	PowerShell,
}

impl Flavor {
	/// The flavor of `program` (a pane's program; empty: this host's
	/// [`crate::profile::shell`]), by its file name; `None` for a shell Tern
	/// can't pass the file to (nu, xonsh, …).
	fn of(program: &str) -> Option<Self> {
		let program = if program.is_empty() {
			crate::profile::shell().0
		} else {
			program
		};
		let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
		let name = name
			.strip_suffix(".exe")
			.unwrap_or(name)
			.trim_start_matches('-');
		match name {
			"sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "yash" => Some(Self::Posix),
			"fish" => Some(Self::Fish),
			"pwsh" | "powershell" => Some(Self::PowerShell),
			_ => None,
		}
	}

	/// What a relaunched command gets appended before the file argument, in
	/// the shells that pass it as one.
	const fn resume(self) -> &'static str {
		match self {
			Self::Fish => FISH_RESUME,
			Self::Posix | Self::PowerShell => POSIX_RESUME,
		}
	}

	/// Appends `text` to `line` as the inside of one of this shell's
	/// single-quoted words.
	fn quote_into(self, text: &str, line: &mut String) {
		for c in text.chars() {
			match self {
				Self::Posix if c == '\'' => line.push_str("'\\''"),
				Self::Fish if matches!(c, '\'' | '\\') => {
					line.push('\\');
					line.push(c);
				},
				Self::PowerShell if powershell_quote(c) => {
					line.push(c);
					line.push(c);
				},
				_ => line.push(c),
			}
		}
	}
}

/// Whether PowerShell reads `c` as a single quote: `'` and the typographic
/// `‘`, `’`, `‚`, `‛`.
const fn powershell_quote(c: char) -> bool {
	matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}')
}

/// `command` as a PowerShell relaunch left it: the command it ran again and
/// the session file it resumed, when it ends in [`POWERSHELL_RESUME`] and a
/// well-formed single-quoted literal (the file, unescaped).
fn powershell_resumed(command: &str) -> Option<(&str, String)> {
	command
		.rmatch_indices(POWERSHELL_RESUME)
		.find_map(|(at, resume)| Some((&command[..at], unquote(&command[at + resume.len()..])?)))
}

/// The text of the PowerShell single-quoted literal whose opening quote
/// `literal` follows, when its closing quote ends `literal`: two quotes in
/// a row are the second one, a lone quote closes it.
fn unquote(literal: &str) -> Option<String> {
	let mut text = String::with_capacity(literal.len());
	let mut chars = literal.chars();
	loop {
		let c = chars.next()?;
		if !powershell_quote(c) {
			text.push(c);
			continue;
		}
		match chars.next() {
			None => return Some(text),
			Some(quote) if powershell_quote(quote) => text.push(quote),
			Some(_) => return None,
		}
	}
}

/// `value` when it can be an omp session file: an absolute path ending in
/// `.jsonl`, without control characters.
pub(super) fn session_file(value: &str) -> Option<&str> {
	let path = Path::new(value);
	(path.is_absolute()
		&& path.extension().is_some_and(|ext| ext == "jsonl")
		&& !value.chars().any(char::is_control))
	.then_some(value)
}

/// The arguments that run a saved agent pane's command again, resuming the
/// omp session file it reported (`file`), in its shell `program`
/// ([`relaunch_in`]); `None` in a shell of no known [`Flavor`].
pub(super) fn relaunch(program: &str, args: &[String], file: Option<&str>) -> Option<Vec<String>> {
	relaunch_in(Flavor::of(program)?, args, file)
}

/// The arguments that run a saved agent pane's command again in a `shell`
/// shell, resuming the omp session file it reported (`file`): `args` a
/// login shell's `[FLAGS…, "-c", COMMAND]` (or such a relaunch, whose own
/// file stands in when none was reported since) become
/// `[FLAGS…, "-c", COMMAND --resume "$1", "tern", FILE]` in a POSIX shell
/// (`"$argv[2]"` in fish),
/// `[FLAGS…, "-c", "COMMAND --resume 'FILE'"]` in PowerShell (each quote in
/// FILE doubled). `None` (restore a login shell) when `args` run no command
/// or more than it, or the file is not an existing [`session_file`].
fn relaunch_in(shell: Flavor, args: &[String], file: Option<&str>) -> Option<Vec<String>> {
	let at = args.iter().position(|a| a == "-c")?;
	let (command, resumed) = match (shell, &args[at + 1..]) {
		(Flavor::Posix | Flavor::Fish, [command]) => (command.as_str(), None),
		(Flavor::Posix | Flavor::Fish, [command, name, resumed]) if name == RELAUNCHED => {
			(command.strip_suffix(shell.resume())?, Some(Cow::Borrowed(resumed.as_str())))
		},
		(Flavor::PowerShell, [command]) => match powershell_resumed(command) {
			Some((command, resumed)) => (command, Some(Cow::Owned(resumed))),
			None => (command.as_str(), None),
		},
		_ => return None,
	};
	let file = session_file(file.or(resumed.as_deref())?)?;
	if command.trim().is_empty() || !Path::new(file).is_file() {
		return None;
	}
	let mut relaunched = args[..=at].to_vec();
	match shell {
		Flavor::Posix | Flavor::Fish => relaunched.extend([
			format!("{command}{}", shell.resume()),
			RELAUNCHED.to_owned(),
			file.to_owned(),
		]),
		Flavor::PowerShell => {
			let mut line = format!("{command}{POWERSHELL_RESUME}");
			shell.quote_into(file, &mut line);
			line.push('\'');
			relaunched.push(line);
		},
	}
	Some(relaunched)
}

/// What a restored login shell `program` (its `args` run no command) is
/// typed at its first prompt to resume the omp its saved pane was running
/// when the daemon stopped, which reported session file `file`: `omp
/// --resume 'FILE'`, quoted for the shell. `None` when `args` run a command
/// (`-c`: [`relaunch`] runs it again), the shell is of no known [`Flavor`],
/// or the file is not an existing [`session_file`].
pub(super) fn typed_resume(program: &str, args: &[String], file: Option<&str>) -> Option<String> {
	if args.iter().any(|a| a == "-c") {
		return None;
	}
	let shell = Flavor::of(program)?;
	let file = session_file(file?)?;
	if !Path::new(file).is_file() {
		return None;
	}
	let mut line = String::from(TYPED_RESUME);
	shell.quote_into(file, &mut line);
	line.push('\'');
	Some(line)
}

/// Where the daemon on `socket` keeps its state: `daemon.state` in the
/// user's state directory for the user's own daemon (the socket
/// [`super::socket_path`] names without `$TERN_DAEMON_SOCKET`), else beside
/// the socket as `<socket>.state` (tests, daemons side by side; on Windows,
/// where a pipe has no directory, `<pipe name>.state` in the state
/// directory).
pub(super) fn path(socket: &Path) -> Option<PathBuf> {
	let unset = |key: &str| {
		(key != super::SOCKET_ENV)
			.then(|| std::env::var_os(key))
			.flatten()
	};
	let own = super::socket_path_in(Env::new(&unset));
	if own.as_deref() == Some(socket) {
		return state_dir().map(|dir| dir.join(FILE));
	}
	if cfg!(windows) {
		let pipe = socket.file_name()?.to_string_lossy();
		return state_dir().map(|dir| dir.join(format!("{pipe}.state")));
	}
	let mut name = socket.as_os_str().to_owned();
	name.push(".state");
	Some(PathBuf::from(name))
}

/// The user's state directory.
///
/// The settings directory when
/// `$TERN_CONFIG_DIR` relocates it, else the platform's state directory
/// for Tern ([`Env::state_dir`]; it stays on this machine, unlike roaming
/// settings on Windows).
pub fn state_dir() -> Option<PathBuf> {
	let env = Env::current();
	if env.path(crate::settings::CONFIG_DIR_ENV).is_some() {
		return crate::settings::config_dir_in(env);
	}
	env.state_dir("Tern")
}

/// Where a window with no daemon keeps its in-process file hub's hot-exit
/// journals.
///
/// `window-buffers/` in the user's state directory, apart from
/// the daemon's `buffers/` so the two hubs never journal one file twice.
pub fn window_journals() -> Option<PathBuf> {
	state_dir().map(|dir| dir.join("window-buffers"))
}

/// The state file and the thread writing it.
pub(super) struct Store {
	/// The file (`None`: nowhere to keep it).
	path:   Option<PathBuf>,
	/// States for the thread (started with the first save); the newest wins.
	tx:     Option<Sender<State>>,
	/// The thread.
	thread: Option<JoinHandle<()>>,
}

impl Store {
	/// A store keeping its state in `path`.
	pub(super) const fn new(path: Option<PathBuf>) -> Self {
		Self { path, tx: None, thread: None }
	}

	/// Where the file hub keeps its hot-exit journals (`crate::files`):
	/// `buffers/` beside `daemon.state` in the state directory, else
	/// `<name>.buffers` beside the state file. Unlike the state file they
	/// outlive a clean exit: a quit keeps unsaved work.
	pub(super) fn journals(&self) -> Option<PathBuf> {
		let path = self.path.as_ref()?;
		Some(if path.file_name().is_some_and(|name| name == FILE) {
			path.with_file_name("buffers")
		} else {
			path.with_extension("buffers")
		})
	}

	/// Where a daemon upgrading in place leaves the image after it its
	/// handoff ([`wire::Handoff`](super::wire::Handoff)): `<state
	/// file>.handoff`.
	pub(super) fn handoff(&self) -> Option<PathBuf> {
		let mut name = self.path.as_ref()?.as_os_str().to_owned();
		name.push(".handoff");
		Some(PathBuf::from(name))
	}

	/// The state a daemon before this one left, if it is readable.
	pub(super) fn load(&self) -> Option<State> {
		let path = self.path.as_ref()?;
		let _span = tracing::debug_span!("daemon_state_load", path = %path.display()).entered();
		let bytes = match std::fs::read(path) {
			Ok(bytes) => bytes,
			Err(error) => {
				if error.kind() != io::ErrorKind::NotFound {
					tracing::warn!(path = %path.display(), error = %error, "cannot read daemon state");
				}
				return None;
			},
		};
		match State::decode(&bytes) {
			Ok(state) => {
				tracing::info!(bytes = bytes.len(), count = state.panes.len(), "daemon state loaded");
				Some(state)
			},
			Err(error) => {
				tracing::warn!(path = %path.display(), error = %error, "cannot decode daemon state");
				None
			},
		}
	}

	/// Hands `state` to the writing thread.
	pub(super) fn save(&mut self, state: State) {
		let Some(path) = &self.path else {
			return;
		};
		if self.tx.is_none() {
			let (tx, rx) = kanal::unbounded();
			let path = path.clone();
			let thread = match thread::Builder::new()
				.name("tern-daemon-state".into())
				.spawn(move || write_all(&path, &rx))
			{
				Ok(thread) => thread,
				Err(error) => {
					tracing::error!(error = %error, "cannot start daemon state writer");
					return;
				},
			};
			self.tx = Some(tx);
			self.thread = Some(thread);
		}
		if let Some(tx) = &self.tx
			&& tx.send(state).is_err()
		{
			tracing::error!("daemon state writer stopped");
		}
	}

	/// Waits for the last write; after a clean exit (`clean`) the file goes,
	/// as nothing is left to restore.
	pub(super) fn close(&mut self, clean: bool) {
		self.tx = None;
		if let Some(thread) = self.thread.take()
			&& thread.join().is_err()
		{
			tracing::error!("daemon state writer panicked");
		}
		if clean
			&& let Some(path) = &self.path
			&& let Err(error) = std::fs::remove_file(path)
			&& error.kind() != io::ErrorKind::NotFound
		{
			tracing::warn!(path = %path.display(), error = %error, "cannot remove daemon state");
		}
	}
}

/// The writing thread: caps and writes each state that arrives, skipping
/// to the newest when several queued up.
fn write_all(path: &Path, rx: &Receiver<State>) {
	while let Ok(mut state) = rx.recv() {
		while let Ok(Some(newer)) = rx.try_recv() {
			state = newer;
		}
		let _span = tracing::debug_span!("daemon_state_save", count = state.panes.len()).entered();
		fit(&mut state, PANE_HISTORY_CAP, STATE_CAP);
		let bytes = state.encode();
		match write(path, &bytes) {
			Ok(()) => tracing::debug!(bytes = bytes.len(), "daemon state saved"),
			Err(error) => {
				tracing::error!(path = %path.display(), error = %error, "cannot save daemon state");
			},
		}
	}
}

/// Replaces `path` with `bytes` atomically, readable by this user only (on
/// Windows through the ACL the file inherits from the user's profile).
///
/// # Errors
/// When the directory or the file cannot be written.
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
	if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
		let mut dirs = std::fs::DirBuilder::new();
		dirs.recursive(true);
		#[cfg(unix)]
		dirs.mode(0o700);
		dirs.create(dir)?;
	}
	let mut name = path.as_os_str().to_owned();
	name.push(".tmp");
	let tmp = PathBuf::from(name);
	// A dead writer's leftover may have other permissions.
	let _ = std::fs::remove_file(&tmp);
	let mut options = std::fs::OpenOptions::new();
	options.write(true).create_new(true);
	#[cfg(unix)]
	options.mode(0o600);
	let mut file = options.open(&tmp)?;
	file.write_all(bytes)?;
	file.sync_data()?;
	std::fs::rename(&tmp, path)
}

/// Caps `state`'s scrollback: each pane's at `pane_cap` bytes, then, while
/// the whole state is over `total_cap`, the biggest loses its oldest lines.
fn fit(state: &mut State, pane_cap: usize, total_cap: usize) {
	for pane in &mut state.panes {
		trim(&mut pane.history, pane.cols, pane_cap);
	}
	loop {
		let excess = state.size().saturating_sub(total_cap);
		if excess == 0 {
			return;
		}
		let Some(biggest) = state
			.panes
			.iter_mut()
			.filter(|p| !p.history.is_empty())
			.max_by_key(|p| p.history.len())
		else {
			return;
		};
		// Shed the excess from it, but no more than half at a time, so the
		// next biggest shares a large cut.
		let len = biggest.history.len();
		trim(&mut biggest.history, biggest.cols, len.saturating_sub(excess).max(len / 2));
	}
}

/// Keeps the newest lines of the scrollback snapshot `history` (at width
/// `cols`) that fit in `cap` bytes; none when not one line does or the
/// snapshot does not read.
fn trim(history: &mut Bytes, cols: u16, cap: usize) {
	if history.len() <= cap {
		return;
	}
	let mut lines = kept(history, cols, usize::MAX).map_or(0, |s| s.history_len());
	let mut size = history.len();
	loop {
		// Lines in proportion to the bytes allowed, a tenth under, so a pass
		// or two settles it.
		lines = lines.saturating_mul(cap) / size * 9 / 10;
		if lines == 0 {
			break;
		}
		let Some(screen) = kept(history, cols, lines) else {
			break;
		};
		let bytes = screen.save_history();
		if bytes.len() <= cap {
			*history = Bytes::from(bytes);
			return;
		}
		size = bytes.len();
	}
	*history = Bytes::new();
}

/// A one-row screen holding the newest `lines` lines of the scrollback
/// snapshot `history`.
fn kept(history: &[u8], cols: u16, lines: usize) -> Option<Screen> {
	let config = Config { scrollback_lines: lines, ..Config::default() };
	let mut screen = Screen::with_config(cols, 1, config);
	screen.restore_history(history).ok()?;
	Some(screen)
}

/// What a restored pane's fresh screen takes from its saved one.
pub(super) struct Seed {
	/// The inline surfaces, closed ([`Screen::history_surfaces`]), for
	/// [`Screen::seed_surfaces`] before the history.
	pub surfaces: (u32, Vec<u8>),
	/// The scrollback with the screen below it, for
	/// [`Screen::restore_history`].
	pub history:  Vec<u8>,
	/// The title its program last set (the pane's caption until the new
	/// shell sets one).
	pub title:    String,
	/// Its shell was running a command (`OSC 133;C` without its end), not
	/// waiting at a prompt: an omp it reported was still that command.
	pub running:  bool,
}

/// Pane `saved`'s scrollback with its screen below it, as one scrollback
/// snapshot for a fresh screen to take ([`Screen::restore_history`]): the
/// main grid, down to its last line with text or a surface's anchor (the
/// row an omp transcript hangs on has no text of its own), above the prompt
/// its shell sat at if it did ([`prompt_start`]), scrolled up under the
/// saved scrollback; with its inline surfaces, closed. `None` when the
/// screen does not read.
pub(super) fn seed(saved: &PaneState, config: Config) -> Option<Seed> {
	let mut screen = Screen::restore(&saved.screen, config).ok()?;
	if !saved.history.is_empty() {
		let _ = screen.restore_history(&saved.history);
	}
	let running = screen.command_running();
	let prompt = prompt_start(&screen);
	// Back on the main grid with the margins reset, each line feed on the
	// last row scrolls the top line into the scrollback.
	screen.feed(b"\x1b[?1049l\x1b[r");
	let rows = screen.rows();
	let anchored: Vec<u16> = screen
		.anchors()
		.into_iter()
		.filter_map(|(row, _)| u16::try_from(row).ok())
		.collect();
	let used = (0..prompt.unwrap_or(rows))
		.rev()
		.find(|&row| anchored.contains(&row) || !screen.runs(row).is_empty())
		.map_or(0, |row| usize::from(row) + 1);
	screen.feed(format!("\x1b[{rows};1H").as_bytes());
	screen.feed(&b"\n".repeat(used));
	Some(Seed {
		surfaces: screen.history_surfaces(),
		history: screen.save_history(),
		title: screen.title().to_owned(),
		running,
	})
}

/// Whether `screen`'s shell waits at its prompt ([`prompt_start`]).
pub(super) fn at_prompt(screen: &Screen) -> bool {
	prompt_start(screen).is_some()
}

/// The row the prompt starts on (its `OSC 133;A` mark: a native prompt's
/// bar sits on it) when `screen`'s shell waits at it on the main grid: the
/// nearest mark at or above the cursor (a prompt's later lines have none,
/// or a continuation mark) is that start, not a command's output (`OSC
/// 133;C`). `None` without one in the grid, and while a command runs: its
/// output may have covered the row its `OSC 133;C` marked (an inline
/// surface's anchor), leaving its prompt's mark the nearest.
fn prompt_start(screen: &Screen) -> Option<u16> {
	if screen.alt_screen() || screen.command_running() {
		return None;
	}
	let (cursor, _) = screen.cursor_cell()?;
	(0..=cursor)
		.rev()
		.find_map(|row| match screen.prompt_mark(row) {
			Prompt::Start => Some(Some(row)),
			Prompt::Output => Some(None),
			Prompt::None | Prompt::Secondary => None,
		})
		.flatten()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::daemon::identity::Identity;

	/// Pane `id` with `lines` numbered lines of scrollback at 80 columns.
	fn pane(id: u64, lines: usize) -> PaneState {
		let config = Config { scrollback_lines: lines + 10, ..Config::default() };
		let mut screen = Screen::with_config(80, 5, config);
		for n in 0..lines {
			// Varied text, so the pages do not deflate to nothing.
			let noise = n.wrapping_mul(2_654_435_761) % 1_000_003;
			screen.feed(format!("pane {id} line {n} {noise:x}\r\n").as_bytes());
		}
		saved(id, &screen)
	}

	/// Pane `id` as the daemon saves it with `screen`.
	fn saved(id: u64, screen: &Screen) -> PaneState {
		PaneState {
			pane:             id,
			program:          String::from("/bin/sh"),
			args:             Vec::new(),
			omp_session_file: None,
			cwd:              String::from("/"),
			width:            0,
			height:           0,
			identity:         Identity::local(),
			cols:             screen.cols(),
			rows:             screen.rows(),
			exited:           None,
			keep_open:        false,
			prompt:           None,
			screen:           Bytes::from(screen.save()),
			history:          Bytes::from(screen.save_history()),
			plugin:           None,
		}
	}

	/// The non-blank lines of the scrollback snapshot `history` at `cols`.
	fn text(history: &[u8], cols: u16) -> Vec<String> {
		let screen = kept(history, cols, usize::MAX).expect("a scrollback snapshot");
		screen
			.scrollback_text()
			.lines()
			.filter(|l| !l.trim().is_empty())
			.map(|l| l.trim_end().to_owned())
			.collect()
	}

	/// The non-blank lines of pane `p`'s scrollback.
	fn lines(p: &PaneState) -> Vec<String> {
		text(&p.history, p.cols)
	}

	#[test]
	fn a_restored_shell_leaves_out_the_prompt_it_sat_at() {
		let mut screen = Screen::with_config(40, 8, Config::default());
		screen.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07echo hi\r\n\x1b]133;C\x07hi\r\n\x1b]133;D;0\x07");
		// A two-line prompt, half an `echo x` typed on it.
		screen.feed("\x1b]133;A\x07~/src\r\n❯ \x1b]133;B\x07ech".as_bytes());
		let seeded = |screen: &Screen| {
			let seed = seed(&saved(1, screen), Config::default()).expect("seeds");
			text(&seed.history, 40)
		};
		assert_eq!(seeded(&screen), ["$ echo hi", "hi"]);
		// While a command runs, the screen stays whole.
		screen.feed(b"o x\r\n\x1b]133;C\x07x\r\n");
		assert_eq!(seeded(&screen), ["$ echo hi", "hi", "~/src", "❯ echo x", "x"]);
	}

	#[test]
	fn a_running_omp_keeps_its_command_line_and_its_transcript() {
		let config = || Config { surfaces: true, ..Config::default() };
		let mut screen = Screen::with_config(40, 8, config());
		screen.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a\r\n\x1b]133;D;0\x07");
		// omp's transcript is an inline surface on the row its `133;C` marked.
		screen.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07omp\r\n\x1b]133;C\x07");
		screen.feed(b"\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"inline\"}\x1b\\");
		screen.feed(
			b"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":1,\"ops\":[[\"add\",\"t\",\"s1\",null,{\"id\":\"t\",\"k\":\"text\",\"p\":{\"text\":\"hi\"}}]]}\x1b\\",
		);
		assert_eq!(screen.anchors().len(), 1, "omp's surface is anchored");
		let seed = seed(&saved(1, &screen), config()).expect("seeds");
		assert_eq!(text(&seed.history, 40), ["$ ls", "a", "$ omp"]);
		// The restored pane shows the transcript, closed, in its scrollback,
		// past the new shell's prompt, and so does a window it reaches
		// through a snapshot.
		let mut restored = Screen::with_config(40, 8, config());
		restored.seed_surfaces(seed.surfaces.0, &seed.surfaces.1);
		restored.restore_history(&seed.history).expect("restores");
		restored.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
		let mut window = Screen::restore(&restored.save(), config()).expect("restores");
		window
			.restore_history(&restored.save_history())
			.expect("restores");
		window.feed(b"\r\n\x1b]133;A\x07$ \x1b]133;B\x07");
		for screen in [&restored, &window] {
			let anchors = screen.anchors();
			assert_eq!(anchors.len(), 1, "{anchors:?}");
			assert!(anchors[0].0 < 0, "in the scrollback: {anchors:?}");
		}
	}

	#[cfg(unix)]
	#[test]
	fn a_relaunch_resumes_an_existing_session_file_passed_as_one_argument() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = dir.path().join("it's a \"session\" $HOME `x`.jsonl");
		std::fs::write(&file, b"{}\n").expect("writes");
		let file = file.to_str().expect("UTF-8");
		let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let agent = own(&["-l", "-c", "printf '%s\\n'"]);
		let relaunch = |args: &[String], file| relaunch("/bin/sh", args, file);
		let args = relaunch(&agent, Some(file)).expect("relaunches");
		let run = |args: &[String]| {
			let out = std::process::Command::new("/bin/sh")
				.args(&args[1..])
				.output()
				.expect("runs");
			String::from_utf8(out.stdout).expect("UTF-8")
		};
		assert_eq!(run(&args), format!("--resume\n{file}\n"));
		// Relaunched again, it resumes the file omp reported since, else its own.
		let other = dir.path().join("next.jsonl");
		std::fs::write(&other, b"{}\n").expect("writes");
		let other = other.to_str().expect("UTF-8");
		assert_eq!(relaunch(&args, Some(other)), relaunch(&agent, Some(other)));
		assert_eq!(relaunch(&args, None), Some(args.clone()));
		// Else the pane restores as a login shell.
		let missing = dir.path().join("gone.jsonl");
		for file in [
			missing.to_str().expect("UTF-8"),
			"relative/session.jsonl",
			"/tmp/session.json",
			"/tmp/a\nb.jsonl",
		] {
			assert_eq!(relaunch(&agent, Some(file)), None, "{file:?}");
		}
		assert_eq!(relaunch(&agent, None), None);
		assert_eq!(relaunch(&own(&["-l"]), Some(other)), None, "a shell runs no command");
		assert_eq!(relaunch(&own(&["-l", "-c", "omp", "x"]), Some(other)), None);
	}

	#[cfg(unix)]
	#[test]
	fn a_fish_relaunch_passes_the_file_in_argv_and_other_shells_restore_a_login_shell() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = dir.path().join("it's a \"session\" $HOME (x).jsonl");
		std::fs::write(&file, b"{}\n").expect("writes");
		let file = file.to_str().expect("UTF-8");
		let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let agent = own(&["-l", "-c", "printf '%s\\n'"]);
		let args = relaunch("/usr/bin/fish", &agent, Some(file)).expect("relaunches");
		assert_eq!(args, own(&["-l", "-c", "printf '%s\\n' --resume \"$argv[2]\"", "tern", file]));
		assert_eq!(relaunch("fish", &args, None), Some(args.clone()));
		// Where fish is installed, it prints the file whole.
		if let Ok(out) = std::process::Command::new("fish").args(&args[1..]).output() {
			assert_eq!(String::from_utf8(out.stdout).expect("UTF-8"), format!("--resume\n{file}\n"));
		}
		for shell in ["/usr/bin/nu", "xonsh", "elvish"] {
			assert_eq!(relaunch(shell, &agent, Some(file)), None, "{shell}");
		}
		assert!(relaunch("/bin/bash", &agent, Some(file)).is_some());
	}

	#[test]
	fn a_powershell_relaunch_resumes_an_existing_session_file_as_one_quoted_literal() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = dir.path().join("it's ‘a’ $HOME `x` --resume 'y'.jsonl");
		std::fs::write(&file, b"{}\n").expect("writes");
		let file = file.to_str().expect("UTF-8");
		let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let relaunch = |args: &[String], file| relaunch_in(Flavor::PowerShell, args, file);
		let agent = own(&["-NoLogo", "-c", "omp"]);
		let args = relaunch(&agent, Some(file)).expect("relaunches");
		let quoted = file
			.replace('\'', "''")
			.replace('‘', "‘‘")
			.replace('’', "’’");
		assert_eq!(args, own(&["-NoLogo", "-c", &format!("omp --resume '{quoted}'")]));
		// Relaunched again, it resumes the file omp reported since, else its own.
		let other = dir.path().join("next.jsonl");
		std::fs::write(&other, b"{}\n").expect("writes");
		let other = other.to_str().expect("UTF-8");
		assert_eq!(relaunch(&args, Some(other)), relaunch(&agent, Some(other)));
		assert_eq!(relaunch(&args, None), Some(args.clone()));
		// A `--resume` of the command's own, or one not ending in a whole
		// quoted literal, stays part of the command.
		for command in ["omp --resume 'a.jsonl' --model x", "omp --resume 'a'b.jsonl'"] {
			let expected = own(&["-NoLogo", "-c", &format!("{command} --resume '{other}'")]);
			let args = own(&["-NoLogo", "-c", command]);
			assert_eq!(relaunch(&args, Some(other)), Some(expected), "{command:?}");
		}
		// Else the pane restores as a login shell.
		let missing = dir.path().join("gone.jsonl");
		let missing = missing.to_str().expect("UTF-8");
		assert_eq!(relaunch(&agent, Some(missing)), None);
		let gone = own(&["-NoLogo", "-c", &format!("omp --resume '{missing}'")]);
		assert_eq!(relaunch(&gone, None), None);
		assert_eq!(relaunch(&agent, None), None);
		assert_eq!(relaunch(&own(&["-NoLogo"]), Some(other)), None, "a shell runs no command");
		assert_eq!(relaunch(&own(&["-NoLogo", "-c", " "]), Some(other)), None);
		assert_eq!(relaunch(&own(&["-NoLogo", "-c", "omp", "x"]), Some(other)), None);
	}

	#[cfg(unix)]
	#[test]
	fn a_typed_resume_reaches_omp_as_one_argument_in_each_shell() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = dir.path().join("it's a \"session\" $HOME `x` \\n.jsonl");
		std::fs::write(&file, b"{}\n").expect("writes");
		let file = file.to_str().expect("UTF-8");
		let login = [String::from("-l")];
		// `omp` stands in as a function printing its arguments.
		let shells = [
			("/bin/sh", "omp() { printf '%s\\n' \"$@\"; }; "),
			("fish", "function omp; printf '%s\\n' $argv; end; "),
		];
		for (shell, omp) in shells {
			let line = typed_resume(shell, &login, Some(file)).expect("typed");
			// Where the shell is installed, omp gets the file whole.
			if let Ok(out) = std::process::Command::new(shell)
				.args(["-c", &format!("{omp}{line}")])
				.output()
			{
				let out = String::from_utf8(out.stdout).expect("UTF-8");
				assert_eq!(out, format!("--resume\n{file}\n"), "{shell}: {line}");
			}
		}
		let quoted = file.replace('\'', "''");
		assert_eq!(
			typed_resume("pwsh", &[String::from("-NoLogo")], Some(file)),
			Some(format!("omp --resume '{quoted}'"))
		);
		// An agent pane relaunches its command instead; nothing is typed
		// without a session file to resume, or in a shell Tern can't quote
		// for.
		let agent = [String::from("-l"), String::from("-c"), String::from("omp")];
		assert_eq!(typed_resume("/bin/sh", &agent, Some(file)), None);
		let missing = dir.path().join("gone.jsonl");
		assert_eq!(typed_resume("/bin/sh", &login, missing.to_str()), None);
		assert_eq!(typed_resume("/bin/sh", &login, None), None);
		assert_eq!(typed_resume("/usr/bin/nu", &login, Some(file)), None);
	}

	#[test]
	fn scrollback_past_the_caps_loses_its_oldest_lines_first() {
		let mut state = State {
			next_block: 1,
			layouts:    [(String::new(), String::from("{}"))].into(),
			theme:      stencil_term::Theme::default(),
			surfaces:   None,
			panes:      vec![pane(1, 20_000), pane(2, 50)],
		};
		let all = lines(&state.panes[0]);
		let small = state.panes[1].history.clone();
		// Each pane's own cap: the big scrollback keeps its newest lines.
		let pane_cap = state.panes[0].history.len() / 2;
		fit(&mut state, pane_cap, usize::MAX);
		let newest = lines(&state.panes[0]);
		assert!(state.panes[0].history.len() <= pane_cap, "within the pane cap");
		assert!(
			newest.len() < all.len() && !newest.is_empty(),
			"{} of {} lines",
			newest.len(),
			all.len()
		);
		assert!(all.ends_with(&newest), "the newest lines stay, in order");
		assert_eq!(state.panes[1].history, small, "a small scrollback is untouched");
		// The whole file's cap: the biggest scrollback gives first.
		let total = state.size() - state.panes[0].history.len() / 2;
		fit(&mut state, usize::MAX, total);
		assert!(state.size() <= total, "within the file cap");
		assert_eq!(state.panes[1].history, small, "the small one still untouched");
		let left = lines(&state.panes[0]);
		assert!(!left.is_empty() && newest.ends_with(&left), "still the newest lines");
		// A cap not one line fits in empties the scrollback.
		fit(&mut state, 1, usize::MAX);
		assert!(state.panes.iter().all(|p| p.history.is_empty()));
	}
}
