//! A pseudoterminal and program this process did not start through
//! portable-pty but holds all the same ([`super::Terminal::adopt`]): a
//! session daemon that replaced its own image with `exec` keeps every
//! pseudoterminal's controlling side open and every program its child.

use std::{
	fs::File,
	io,
	os::{
		fd::{AsRawFd, OwnedFd, RawFd},
		unix::process::ExitStatusExt,
	},
	path::PathBuf,
};

use portable_pty::{ChildKiller, ExitStatus, MasterPty, PtySize};

/// The controlling side of an adopted pseudoterminal.
pub(super) struct Master(OwnedFd);

impl Master {
	/// Takes `fd`, closing it on `exec` again (it was left open to cross
	/// one).
	///
	/// # Errors
	/// When `fd` is not an open descriptor.
	pub(super) fn new(fd: OwnedFd) -> io::Result<Self> {
		// SAFETY: `fd` is an open descriptor this value owns; F_SETFD only
		// sets its close-on-exec flag.
		if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(Self(fd))
	}

	/// A duplicate of the descriptor (closed on `exec`).
	fn duplicate(&self) -> io::Result<File> {
		Ok(File::from(self.0.try_clone()?))
	}
}

impl MasterPty for Master {
	fn resize(&self, size: PtySize) -> anyhow::Result<()> {
		let size = libc::winsize {
			ws_row:    size.rows,
			ws_col:    size.cols,
			ws_xpixel: size.pixel_width,
			ws_ypixel: size.pixel_height,
		};
		// SAFETY: TIOCSWINSZ reads the `winsize` the pointer names, which
		// outlives the call; the descriptor is open while `self` is.
		if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ, &raw const size) } != 0 {
			return Err(io::Error::last_os_error().into());
		}
		Ok(())
	}

	fn get_size(&self) -> anyhow::Result<PtySize> {
		let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
		// SAFETY: TIOCGWINSZ fills the `winsize` the pointer names, which
		// outlives the call; the descriptor is open while `self` is.
		if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCGWINSZ, &raw mut size) } != 0 {
			return Err(io::Error::last_os_error().into());
		}
		Ok(PtySize {
			rows:         size.ws_row,
			cols:         size.ws_col,
			pixel_width:  size.ws_xpixel,
			pixel_height: size.ws_ypixel,
		})
	}

	fn try_clone_reader(&self) -> anyhow::Result<Box<dyn io::Read + Send>> {
		Ok(Box::new(self.duplicate()?))
	}

	fn take_writer(&self) -> anyhow::Result<Box<dyn io::Write + Send>> {
		Ok(Box::new(self.duplicate()?))
	}

	fn process_group_leader(&self) -> Option<libc::pid_t> {
		// SAFETY: the descriptor is open while `self` is; tcgetpgrp only
		// reads its foreground process group.
		let group = unsafe { libc::tcgetpgrp(self.0.as_raw_fd()) };
		(group > 0).then_some(group)
	}

	fn as_raw_fd(&self) -> Option<RawFd> {
		Some(self.0.as_raw_fd())
	}

	fn tty_name(&self) -> Option<PathBuf> {
		None
	}
}

/// An adopted program: this process's child, by pid.
#[derive(Clone, Copy, Debug)]
pub(super) struct Child(pub(super) libc::pid_t);

impl Child {
	/// Waits for the child (`flags` as `waitpid` takes them); its status
	/// once it exited.
	fn wait_with(self, flags: libc::c_int) -> io::Result<Option<ExitStatus>> {
		let mut status = 0;
		// SAFETY: waits on this process's own child; `status` outlives the
		// call.
		match unsafe { libc::waitpid(self.0, &raw mut status, flags) } {
			0 => Ok(None),
			pid if pid < 0 => Err(io::Error::last_os_error()),
			_ => Ok(Some(std::process::ExitStatus::from_raw(status).into())),
		}
	}
}

impl ChildKiller for Child {
	fn kill(&mut self) -> io::Result<()> {
		// SAFETY: signals this process's own child, unreaped so its pid is
		// its.
		if unsafe { libc::kill(self.0, libc::SIGHUP) } != 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(())
	}

	fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
		Box::new(*self)
	}
}

impl portable_pty::Child for Child {
	fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
		self.wait_with(libc::WNOHANG)
	}

	fn wait(&mut self) -> io::Result<ExitStatus> {
		loop {
			match self.wait_with(0) {
				Ok(Some(status)) => return Ok(status),
				Ok(None) => {},
				Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
				Err(error) => return Err(error),
			}
		}
	}

	fn process_id(&self) -> Option<u32> {
		u32::try_from(self.0).ok()
	}
}
