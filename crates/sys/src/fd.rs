//! Flags of open Unix file descriptors: whether `exec` closes them, and
//! whether reads and writes on them wait.
//!
//! [`set_on_exec`] sets or clears `FD_CLOEXEC`, keeping a descriptor to this
//! process or handing it to a program it runs; [`set_nonblocking`] sets
//! `O_NONBLOCK` for descriptors a poll loop waits on.

use std::{
	io,
	os::fd::{AsFd, AsRawFd as _},
};

/// What `exec` does with a descriptor ([`set_on_exec`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnExec {
	/// Closes it (`FD_CLOEXEC`): a descriptor this process keeps to itself.
	Close,
	/// Leaves it open for the program run to inherit.
	Inherit,
}

/// Sets what `exec` does with `fd`.
///
/// # Errors
/// When the descriptor's flags cannot be read or set.
pub fn set_on_exec(fd: impl AsFd, on_exec: OnExec) -> io::Result<()> {
	let fd = fd.as_fd().as_raw_fd();
	// SAFETY: `fd` is borrowed, so open for the call; F_GETFD takes no
	// argument.
	let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
	if flags < 0 {
		return Err(io::Error::last_os_error());
	}
	let flags = match on_exec {
		OnExec::Close => flags | libc::FD_CLOEXEC,
		OnExec::Inherit => flags & !libc::FD_CLOEXEC,
	};
	// SAFETY: as above; F_SETFD takes the new descriptor flags.
	if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}

/// Makes reads and writes on `fd` return [`io::ErrorKind::WouldBlock`]
/// instead of waiting (`O_NONBLOCK`).
///
/// # Errors
/// When the descriptor's status flags cannot be read or set.
pub fn set_nonblocking(fd: impl AsFd) -> io::Result<()> {
	let fd = fd.as_fd().as_raw_fd();
	// SAFETY: `fd` is borrowed, so open for the call; F_GETFL takes no
	// argument.
	let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
	// SAFETY: as above; F_SETFL takes the new status flags.
	if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}
