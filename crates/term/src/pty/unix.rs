//! A local terminal's program on Unix: started on a pseudoterminal of its
//! own ([`spawn`]) or adopted from the image before an `exec`, its output
//! and input crossing a [`Port`], reaped by pid and hung up on when the
//! terminal drops.

use std::{
	collections::BTreeMap,
	ffi::{OsStr, OsString},
	fs::File,
	os::fd::{AsRawFd as _, OwnedFd, RawFd},
	sync::Arc,
};

use parking_lot::Mutex;

use super::{
	Spawn, TermError,
	port::Port,
	reader::{self, Shared, Wake},
	spawn,
};

/// A program on a local pseudoterminal.
pub(super) struct Local {
	/// The pseudoterminal's master and what crosses it.
	port:   Arc<Port>,
	/// The program, this process's child.
	pid:    libc::pid_t,
	/// Its exit code once reaped.
	status: Option<i32>,
}

impl Local {
	/// Starts `spawn` on a fresh pseudoterminal, its output queued to
	/// `queue` with `wake` run for each batch and at the end.
	///
	/// # Errors
	/// When the pseudoterminal or the program cannot start, or nothing can
	/// read its output.
	pub(super) fn spawn(
		spawn: &Spawn<'_>,
		queue: Arc<Mutex<Vec<u8>>>,
		wake: Wake,
	) -> Result<Self, TermError> {
		let env = environment(spawn.env, spawn.inherit);
		let started = spawn::start(&spawn::Command {
			program: spawn.program,
			args:    spawn.args,
			cwd:     spawn.cwd,
			env:     &env,
			cols:    spawn.cols,
			rows:    spawn.rows,
		})
		.inspect_err(
			|e| tracing::warn!(program = spawn.program, error = %e, "cannot spawn pty program"),
		)?;
		enable_iutf8(started.master.as_raw_fd());
		tracing::debug!(
			program = spawn.program,
			pid = started.pid,
			cols = spawn.cols,
			rows = spawn.rows,
			"pty program spawned"
		);
		Self::on(started.master, started.pid, None, queue, wake)
	}

	/// The program `pid` (this process's child, reaped already when its
	/// exit `status` is known) on the pseudoterminal whose master is
	/// `master`, left open across the `exec` that started this image;
	/// closed on `exec` again.
	///
	/// # Errors
	/// When `master` is not an open descriptor, `pid` is out of range, or
	/// nothing can read the output.
	pub(super) fn adopt(
		master: OwnedFd,
		pid: u32,
		status: Option<i32>,
		queue: Arc<Mutex<Vec<u8>>>,
		wake: Wake,
	) -> Result<Self, TermError> {
		let io = |e: std::io::Error| TermError::Io(e.to_string());
		let pid = libc::pid_t::try_from(pid).map_err(|e| TermError::Io(e.to_string()))?;
		// SAFETY: `master` is an open descriptor this value owns; F_SETFD
		// only sets its close-on-exec flag.
		if unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
			return Err(io(std::io::Error::last_os_error()));
		}
		let local = Self::on(File::from(master), pid, status, queue, wake)?;
		tracing::debug!(pid, "pty program adopted");
		Ok(local)
	}

	/// Reads `master` (made non-blocking) for program `pid`.
	fn on(
		master: File,
		pid: libc::pid_t,
		status: Option<i32>,
		queue: Arc<Mutex<Vec<u8>>>,
		wake: Wake,
	) -> Result<Self, TermError> {
		reader::set_nonblocking(master.as_raw_fd()).map_err(|e| TermError::Io(e.to_string()))?;
		let local = Self { port: Port::new(master, Shared::new(queue, wake)), pid, status };
		local.port.read()?;
		Ok(local)
	}

	/// The master's descriptor.
	pub(super) fn fd(&self) -> RawFd {
		self.port.fd()
	}

	/// The output queue.
	pub(super) fn out(&self) -> &Shared {
		self.port.out()
	}

	/// Stops reading, with everything read queued (see [`Port::stop`]).
	pub(super) fn stop_reading(&self) {
		self.port.stop();
	}

	/// Reads again after [`Local::stop_reading`].
	///
	/// # Errors
	/// When the poller cannot start.
	pub(super) fn resume_reading(&self) -> std::io::Result<()> {
		self.port.read()
	}

	/// Writes `bytes` to the program (see [`Port::send`]).
	pub(super) fn send(&self, bytes: &[u8]) {
		self.port.send(bytes);
	}

	/// Resizes the pseudoterminal to `cols`×`rows` cells covering
	/// `width`×`height` pixels.
	pub(super) fn resize(&self, cols: u16, rows: u16, width: u16, height: u16) {
		let size =
			libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: width, ws_ypixel: height };
		// SAFETY: TIOCSWINSZ reads the `winsize` the pointer names, which
		// outlives the call; the master is open while the port is.
		if unsafe { libc::ioctl(self.fd(), libc::TIOCSWINSZ, &raw const size) } != 0 {
			let error = std::io::Error::last_os_error();
			tracing::warn!(error = %error, cols, rows, "cannot resize the pty");
		}
	}

	/// The program's exit code once it exited (a signal counts as 1), reaping
	/// it.
	pub(super) fn try_wait(&mut self) -> Option<i32> {
		if self.status.is_none() {
			let mut status = 0;
			// SAFETY: waits on this process's own child without blocking;
			// `status` outlives the call.
			match unsafe { libc::waitpid(self.pid, &raw mut status, libc::WNOHANG) } {
				0 => {},
				-1 => {
					let error = std::io::Error::last_os_error();
					tracing::debug!(pid = self.pid, error = %error, "cannot query pty program exit");
				},
				_ => {
					let code = if libc::WIFEXITED(status) {
						libc::WEXITSTATUS(status)
					} else {
						1
					};
					tracing::debug!(pid = self.pid, status = code, "pty program exited");
					self.status = Some(code);
				},
			}
		}
		self.status
	}

	/// The program's process id.
	pub(super) fn pid(&self) -> Option<u32> {
		u32::try_from(self.pid).ok()
	}

	/// The pseudoterminal's foreground process group (`tcgetpgrp`); `None`
	/// once it closed.
	pub(super) fn foreground(&self) -> Option<i32> {
		// SAFETY: the master is open while the port is; `tcgetpgrp` only
		// reads its foreground group.
		let group = unsafe { libc::tcgetpgrp(self.fd()) };
		(group > 0).then_some(group)
	}

	/// The pseudoterminal's line discipline settings; `None` when they
	/// cannot be read.
	pub(super) fn termios(&self) -> Option<libc::termios> {
		let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
		// SAFETY: the master is open while the port is; `attrs` is a valid
		// pointer to a `termios` the call fills in.
		if unsafe { libc::tcgetattr(self.fd(), attrs.as_mut_ptr()) } != 0 {
			return None;
		}
		// SAFETY: `tcgetattr` returned 0, so it initialized `attrs`.
		Some(unsafe { attrs.assume_init() })
	}
}

impl Drop for Local {
	/// Stops reading and hangs up on a program still running.
	fn drop(&mut self) {
		self.port.close();
		if self.status.is_none() {
			let mut status = 0;
			// SAFETY: as in `try_wait`.
			if unsafe { libc::waitpid(self.pid, &raw mut status, libc::WNOHANG) } == 0 {
				hang_up(self.pid);
			}
		}
	}
}

/// The program's whole environment: this process's when `inherit`, with
/// `vars` set over it (the last of a name wins), and the password
/// database's shell (else `/bin/sh`) as `SHELL` when nothing names one.
fn environment(vars: &[(String, String)], inherit: bool) -> Vec<(OsString, OsString)> {
	let mut env: BTreeMap<OsString, OsString> = if inherit {
		std::env::vars_os().collect()
	} else {
		BTreeMap::new()
	};
	for (key, value) in vars {
		env.insert(key.into(), value.into());
	}
	if !env.contains_key(OsStr::new("SHELL")) {
		let shell = stencil_platform::user::shell().unwrap_or_else(|| "/bin/sh".into());
		env.insert("SHELL".into(), shell.into_os_string());
	}
	env.into_iter().collect()
}

/// Turns on IUTF8 before the program starts so canonical-mode line
/// editing erases whole UTF-8 characters, not single bytes. The master and
/// slave share one termios, so setting it through the master works on
/// macOS and Linux alike.
fn enable_iutf8(fd: RawFd) {
	let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
	// SAFETY: `fd` is the freshly opened master pseudoterminal, open for the
	// call; `attrs` is a valid pointer to a `termios` it fills in.
	if unsafe { libc::tcgetattr(fd, attrs.as_mut_ptr()) } != 0 {
		tracing::warn!(error = %std::io::Error::last_os_error(), "cannot read pty termios");
		return;
	}
	// SAFETY: `tcgetattr` returned 0, so it initialized `attrs`.
	let mut attrs = unsafe { attrs.assume_init() };
	attrs.c_iflag |= libc::IUTF8;
	// SAFETY: `fd` is open and `attrs` is an initialized `termios`.
	if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw const attrs) } != 0 {
		tracing::warn!(error = %std::io::Error::last_os_error(), "cannot set IUTF8 on the pty");
	}
}

/// Hangs up on a dropped terminal's program `pid` (SIGHUP, SIGKILL when it
/// still runs 200 ms later), reaping it, with the wait on a detached thread
/// so the caller (the UI's thread) does not sleep through the grace period.
fn hang_up(pid: libc::pid_t) {
	/// Whether `pid` ended and is reaped now (or is gone already).
	fn reaped(pid: libc::pid_t) -> bool {
		let mut status = 0;
		// SAFETY: waits on this process's own child without blocking.
		(unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) }) != 0
	}
	// SAFETY: signals this process's own child, unreaped so its pid is its.
	unsafe { libc::kill(pid, libc::SIGHUP) };
	let reaper = std::thread::Builder::new()
		.name(String::from("stencil-term-reap"))
		.spawn(move || {
			for _ in 0..4 {
				if reaped(pid) {
					return;
				}
				std::thread::sleep(std::time::Duration::from_millis(50));
			}
			if !reaped(pid) {
				let mut status = 0;
				// SAFETY: as above; the blocking wait reaps it once killed.
				unsafe {
					libc::kill(pid, libc::SIGKILL);
					libc::waitpid(pid, &raw mut status, 0);
				}
			}
		});
	if let Err(e) = reaper {
		tracing::warn!(error = %e, pid, "cannot start pty reaper");
		// SAFETY: as above.
		unsafe { libc::kill(pid, libc::SIGKILL) };
	}
}
