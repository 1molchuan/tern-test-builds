//! The daemon's state on disk, so that a daemon started after it crashed can
//! offer its sessions again ([`State`] is the format).
//!
//! The file is `daemon.state` in the user's state directory ([`path`];
//! `%LOCALAPPDATA%\Tern` on Windows, whose profile ACL keeps it the user's),
//! `0600`, replaced atomically (a temporary file renamed over it). The loop
//! captures the state right after a window sends its structure and, while
//! panes write output, every [`SAVE_EVERY`]; the [`Store`]'s thread caps,
//! encodes and writes it, so the loop never waits on the disk. A daemon that
//! exits cleanly (no window and nothing running) deletes the file.
//!
//! A daemon that finds the file as it starts (holding the lock, so no other
//! daemon runs) starts every saved pane afresh: its program as a login shell
//! (with the native prompt style it had) in its last directory at its last
//! size, with the saved screen and scrollback ([`seed`]) as scrollback
//! above the new prompt. Native TSP surfaces on it stay surfaces: the screen
//! snapshot carries their last documents, and they come back closed,
//! read-only in that scrollback where their anchor rows went (not flattened
//! to text). The saved structure is what the next window's welcome offers,
//! with each restored pane marked `"restored": true` (its window drops the
//! agent command it named: the pane runs a login shell now), and the
//! daemon's own saves replace the file from then on.

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::{
	io::{self, Write as _},
	path::{Path, PathBuf},
	sync::mpsc::{self, Receiver, Sender},
	thread::{self, JoinHandle},
	time::Duration,
};

use stencil_platform::user::Env;
use stencil_term::{Config, Screen};

use super::wire::{PaneState, State};

/// How often output is saved at most (a new structure is saved at once).
pub(super) const SAVE_EVERY: Duration = Duration::from_secs(10);
/// The least time between two saves a run of structure changes (a split
/// being dragged) causes.
pub(super) const LAYOUT_GAP: Duration = Duration::from_secs(1);
/// Most bytes of (compressed) scrollback kept per pane; older lines go.
const PANE_HISTORY_CAP: usize = 2 << 20;
/// Most bytes in the file; past it the biggest scrollbacks lose their
/// oldest lines first.
const STATE_CAP: usize = 64 << 20;
/// The file's name in the state directory.
const FILE: &str = "daemon.state";

/// Where the daemon on `socket` keeps its state: `daemon.state` in the
/// user's state directory for the user's own daemon (the socket
/// [`super::socket_path`] names without `$TERN_DAEMON_SOCKET`), else beside
/// the socket as `<socket>.state` (tests, daemons side by side; on Windows,
/// where a pipe has no directory, `<pipe name>.state` in the state
/// directory).
pub(super) fn path(socket: &Path) -> Option<PathBuf> {
	let unset = |key: &str| (key != super::SOCKET_ENV).then(|| std::env::var_os(key)).flatten();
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

/// The user's state directory: the settings directory when
/// `$TERN_CONFIG_DIR` relocates it, else the platform's state directory
/// for Tern ([`Env::state_dir`]; it stays on this machine, unlike roaming
/// settings on Windows).
fn state_dir() -> Option<PathBuf> {
	let env = Env::current();
	if env.path(crate::settings::CONFIG_DIR_ENV).is_some() {
		return crate::settings::config_dir_in(env);
	}
	env.state_dir("Tern")
}

/// Where a window with no daemon keeps its in-process file hub's hot-exit
/// journals: `window-buffers/` in the user's state directory, apart from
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

	/// The state a daemon before this one left, if it is readable.
	pub(super) fn load(&self) -> Option<State> {
		let bytes = std::fs::read(self.path.as_ref()?).ok()?;
		State::decode(&bytes).ok()
	}

	/// Hands `state` to the writing thread.
	pub(super) fn save(&mut self, state: State) {
		let Some(path) = &self.path else {
			return;
		};
		if self.tx.is_none() {
			let (tx, rx) = mpsc::channel();
			let path = path.clone();
			let Ok(thread) = thread::Builder::new()
				.name("tern-daemon-state".into())
				.spawn(move || write_all(&path, &rx))
			else {
				return;
			};
			self.tx = Some(tx);
			self.thread = Some(thread);
		}
		if let Some(tx) = &self.tx {
			let _ = tx.send(state);
		}
	}

	/// Waits for the last write; after a clean exit (`clean`) the file goes,
	/// as nothing is left to restore.
	pub(super) fn close(&mut self, clean: bool) {
		self.tx = None;
		if let Some(thread) = self.thread.take() {
			let _ = thread.join();
		}
		if clean && let Some(path) = &self.path {
			let _ = std::fs::remove_file(path);
		}
	}
}

/// The writing thread: caps and writes each state that arrives, skipping
/// to the newest when several queued up.
fn write_all(path: &Path, rx: &Receiver<State>) {
	while let Ok(mut state) = rx.recv() {
		while let Ok(newer) = rx.try_recv() {
			state = newer;
		}
		fit(&mut state, PANE_HISTORY_CAP, STATE_CAP);
		let _ = write(path, &state.encode());
	}
}

/// Replaces `path` with `bytes` atomically, readable by this user only (on
/// Windows through the ACL the file inherits from the user's profile).
///
/// # Errors
/// When the directory or the file cannot be written.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
fn trim(history: &mut Vec<u8>, cols: u16, cap: usize) {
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
			*history = bytes;
			return;
		}
		size = bytes.len();
	}
	history.clear();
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
}

/// Pane `saved`'s scrollback with its screen below it, as one scrollback
/// snapshot for a fresh screen to take ([`Screen::restore_history`]): the
/// main grid, down to its last line that is not blank, scrolled up under
/// the saved scrollback; with its inline surfaces, closed. `None` when the
/// screen does not read.
pub(super) fn seed(saved: &PaneState, config: Config) -> Option<Seed> {
	let mut screen = Screen::restore(&saved.screen, config).ok()?;
	if !saved.history.is_empty() {
		let _ = screen.restore_history(&saved.history);
	}
	// Back on the main grid with the margins reset, each line feed on the
	// last row scrolls the top line into the scrollback.
	screen.feed(b"\x1b[?1049l\x1b[r");
	let rows = screen.rows();
	let used = (0..rows)
		.rev()
		.find(|&row| !screen.runs(row).is_empty())
		.map_or(0, |row| usize::from(row) + 1);
	screen.feed(format!("\x1b[{rows};1H").as_bytes());
	screen.feed(&b"\n".repeat(used));
	Some(Seed {
		surfaces: screen.history_surfaces(),
		history:  screen.save_history(),
		title:    screen.title().to_owned(),
	})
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
		PaneState {
			pane:      id,
			program:   String::from("/bin/sh"),
			cwd:       String::from("/"),
			width:     0,
			height:    0,
			identity:  Identity::local(),
			cols:      80,
			rows:      5,
			exited:    None,
			keep_open: false,
			prompt:    None,
			screen:    screen.save(),
			history:   screen.save_history(),
		}
	}

	/// The non-blank lines of pane `p`'s scrollback.
	fn lines(p: &PaneState) -> Vec<String> {
		let screen = kept(&p.history, p.cols, usize::MAX).expect("a scrollback snapshot");
		screen
			.scrollback_text()
			.lines()
			.filter(|l| !l.trim().is_empty())
			.map(str::to_owned)
			.collect()
	}

	#[test]
	fn scrollback_past_the_caps_loses_its_oldest_lines_first() {
		let mut state = State {
			next_block: 1,
			layout:     String::from("{}"),
			theme:      Vec::new(),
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
