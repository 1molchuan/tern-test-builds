//! The shell on a pseudoterminal: spawning, the reader thread, input and
//! resizing.

use std::{
	io::{Read, Write},
	path::Path,
	sync::Arc,
	thread,
};

use parking_lot::Mutex;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::{
	keys::{KeyCode, Mods, encode_key, encode_paste},
	screen::Screen,
};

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

/// A program on a pseudoterminal, parsed into a [`Screen`].
///
/// Output is read on a background thread into a queue; the UI calls
/// [`Terminal::pump`] (after `wake`) to parse it on its own thread. Dropping
/// the terminal kills the program.
pub struct Terminal {
	/// The pseudoterminal's controlling side (for resizing).
	master: Box<dyn MasterPty + Send>,
	/// Input to the program.
	writer: Box<dyn Write + Send>,
	/// The program.
	child:  Box<dyn Child + Send + Sync>,
	/// Output read but not yet parsed.
	inbox:  Arc<Mutex<Vec<u8>>>,
	/// The screen model.
	screen: Screen,
	/// The program's exit code once known.
	status: Option<i32>,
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
	/// Windows) with `TERM=xterm-256color` and `COLORTERM=truecolor`. `wake`
	/// runs on the reader thread when output arrives or the program exits.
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
		Self::spawn_command(&program, &args, cwd, cols, rows, wake)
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
		let (cols, rows) = (cols.max(1), rows.max(1));
		let pair = native_pty_system()
			.openpty(pty_size(cols, rows))
			.map_err(|e| TermError::Open(e.to_string()))?;
		let mut command = CommandBuilder::new(program);
		command.args(args);
		command.cwd(cwd);
		command.env("TERM", "xterm-256color");
		command.env("COLORTERM", "truecolor");
		if cfg!(unix)
			&& ["LANG", "LC_ALL", "LC_CTYPE"]
				.iter()
				.all(|k| std::env::var_os(k).is_none())
		{
			command.env("LANG", "en_US.UTF-8");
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
			screen: Screen::new(cols, rows),
			status: None,
		})
	}

	/// Parses queued output into the screen and answers terminal queries;
	/// true when anything was parsed.
	pub fn pump(&mut self) -> bool {
		let bytes = std::mem::take(&mut *self.inbox.lock());
		if bytes.is_empty() {
			return false;
		}
		self.screen.feed(&bytes);
		let replies = self.screen.take_replies();
		if !replies.is_empty() {
			self.send(&replies);
		}
		true
	}

	/// Writes raw input and returns the viewport to the live screen. Writes to
	/// an exited program are dropped.
	pub fn write(&mut self, bytes: &[u8]) {
		self.screen.scroll_display(i32::MIN);
		self.send(bytes);
	}

	/// Encodes a key press (honouring application cursor mode) and writes it;
	/// false when the key has no encoding.
	pub fn key(&mut self, key: KeyCode, mods: Mods) -> bool {
		let Some(bytes) = encode_key(key, mods, self.screen.app_cursor()) else {
			return false;
		};
		self.write(&bytes);
		true
	}

	/// Pastes `text`, bracketed when the program enabled mode 2004.
	pub fn paste(&mut self, text: &str) {
		let bytes = encode_paste(text, self.screen.bracketed_paste());
		self.write(&bytes);
	}

	/// Resizes the pseudoterminal (the program gets `SIGWINCH`) and the
	/// screen.
	pub fn resize(&mut self, cols: u16, rows: u16) {
		let (cols, rows) = (cols.max(1), rows.max(1));
		if (cols, rows) == (self.screen.cols(), self.screen.rows()) {
			return;
		}
		// A failed resize leaves the program at the old size; the screen
		// still follows the view so nothing is drawn out of bounds.
		let _ = self.master.resize(pty_size(cols, rows));
		self.screen.resize(cols, rows);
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

/// A pseudoterminal size without pixel dimensions.
const fn pty_size(cols: u16, rows: u16) -> PtySize {
	PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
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

#[cfg(all(test, unix))]
mod tests {
	use std::time::{Duration, Instant};

	use super::*;

	/// Pumps `term` until its screen contains `needle` or `timeout` passes.
	fn wait_for(term: &mut Terminal, needle: &str, timeout: Duration) -> bool {
		let deadline = Instant::now() + timeout;
		while Instant::now() < deadline {
			term.pump();
			let rows = term.screen().rows();
			let text: String = (0..rows)
				.flat_map(|row| term.screen().runs(row))
				.map(|run| run.text)
				.collect();
			if text.contains(needle) {
				return true;
			}
			thread::sleep(Duration::from_millis(20));
		}
		false
	}

	#[test]
	fn program_output_reaches_the_screen_and_exit_is_reported() {
		let dir = std::env::temp_dir();
		let mut term =
			Terminal::spawn_command("/bin/sh", &["-c", "printf 'hello\\n'"], &dir, 40, 5, || {})
				.unwrap();
		assert!(wait_for(&mut term, "hello", Duration::from_secs(10)));
		let deadline = Instant::now() + Duration::from_secs(10);
		while term.exit_status().is_none() && Instant::now() < deadline {
			thread::sleep(Duration::from_millis(20));
		}
		assert_eq!(term.exit_status(), Some(0));
	}

	#[test]
	fn written_input_runs_in_the_shell() {
		let dir = std::env::temp_dir();
		let mut term = Terminal::spawn_command("/bin/sh", &[], &dir, 60, 10, || {}).unwrap();
		term.write(b"echo kraken-$((40 + 2))\n");
		assert!(wait_for(&mut term, "kraken-42", Duration::from_secs(10)));
		term.resize(30, 4);
		assert_eq!((term.screen().cols(), term.screen().rows()), (30, 4));
	}
}
