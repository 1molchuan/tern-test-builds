//! Sending signals to processes.

use std::io;

use crate::Signal;

/// Sends `signal` to process `pid`.
///
/// # Errors
///
/// - [`io::ErrorKind::NotFound`]: no such process.
/// - [`io::ErrorKind::PermissionDenied`]: not permitted to signal it.
/// - [`io::ErrorKind::Unsupported`]: the platform has no such signal (on
///   Windows only [`Signal::Terminate`] and [`Signal::Kill`] exist, both
///   `TerminateProcess`).
/// - [`io::ErrorKind::InvalidInput`]: `pid` is 0 or beyond the platform's pid
///   range (unix; `kill` would address a process group).
/// - Any other OS error the call reports.
#[cfg(unix)]
pub fn signal(pid: u32, signal: Signal) -> io::Result<()> {
	let number = match signal {
		Signal::Terminate => libc::SIGTERM,
		Signal::Kill => libc::SIGKILL,
		Signal::Interrupt => libc::SIGINT,
		Signal::Hangup => libc::SIGHUP,
		Signal::Stop => libc::SIGSTOP,
		Signal::Continue => libc::SIGCONT,
	};
	let pid = libc::pid_t::try_from(pid)
		.ok()
		.filter(|&p| p > 0)
		.ok_or_else(|| {
			tracing::warn!(
				pid,
				signal = ?signal,
				error = "pid out of range",
				"cannot signal the process"
			);
			io::Error::new(io::ErrorKind::InvalidInput, "pid out of range")
		})?;
	// SAFETY: plain syscall.
	if unsafe { libc::kill(pid, number) } == 0 {
		return Ok(());
	}
	let err = io::Error::last_os_error();
	let result = match err.raw_os_error() {
		Some(libc::ESRCH) => Err(io::Error::new(io::ErrorKind::NotFound, "no such process")),
		Some(libc::EPERM) => Err(io::Error::new(io::ErrorKind::PermissionDenied, "not permitted")),
		_ => Err(err),
	};
	if let Err(error) = &result {
		tracing::warn!(pid, signal = ?signal, error = %error, "cannot signal the process");
	}
	result
}

/// Sends `signal` to process `pid`.
///
/// # Errors
///
/// - [`io::ErrorKind::NotFound`]: no such process.
/// - [`io::ErrorKind::PermissionDenied`]: not permitted to terminate it.
/// - [`io::ErrorKind::Unsupported`]: [`Signal::Interrupt`], [`Signal::Hangup`],
///   [`Signal::Stop`] and [`Signal::Continue`] (only [`Signal::Terminate`] and
///   [`Signal::Kill`] exist, both `TerminateProcess`).
/// - Any other OS error the calls report.
#[cfg(windows)]
pub fn signal(pid: u32, signal: Signal) -> io::Result<()> {
	use windows_sys::Win32::{
		Foundation::{CloseHandle, ERROR_INVALID_PARAMETER},
		System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
	};

	if !matches!(signal, Signal::Terminate | Signal::Kill) {
		tracing::warn!(
			pid,
			signal = ?signal,
			error = "signal unsupported on Windows",
			"cannot signal the process"
		);
		return Err(io::Error::new(io::ErrorKind::Unsupported, "signal unsupported on Windows"));
	}
	// SAFETY: plain call; the handle is closed below.
	let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
	if process.is_null() {
		let err = io::Error::last_os_error();
		let err = if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
			io::Error::new(io::ErrorKind::NotFound, "no such process")
		} else {
			err
		};
		tracing::warn!(pid, signal = ?signal, error = %err, "cannot open the process");
		return Err(err);
	}
	// SAFETY: `process` is a handle we own with PROCESS_TERMINATE access.
	let ok = unsafe { TerminateProcess(process, 1) } != 0;
	let err = (!ok).then(io::Error::last_os_error);
	// SAFETY: as above.
	unsafe { CloseHandle(process) };
	if let Some(error) = &err {
		tracing::warn!(pid, signal = ?signal, error = %error, "cannot terminate the process");
	}
	err.map_or(Ok(()), Err)
}

#[cfg(all(test, unix))]
mod tests {
	use std::process::{Command, Stdio};

	use super::*;

	#[test]
	fn reaped_pid_is_not_found() {
		let mut child = Command::new("true").stdin(Stdio::null()).spawn().unwrap();
		let pid = child.id();
		child.wait().unwrap();
		let err = signal(pid, Signal::Terminate).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::NotFound);
	}

	#[test]
	fn stop_then_kill() {
		let mut child = Command::new("sleep")
			.arg("30")
			.stdin(Stdio::null())
			.spawn()
			.unwrap();
		signal(child.id(), Signal::Stop).unwrap();
		signal(child.id(), Signal::Kill).unwrap();
		let status = child.wait().unwrap();
		assert!(!status.success());
	}
}
