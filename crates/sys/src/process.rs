//! Signalling and waiting on other processes.
//!
//! [`signal`] sends a [`Signal`] to one process (`kill` on Unix,
//! `TerminateProcess` on Windows), [`signal_group`] to a process group;
//! [`alive`] tells whether a process still exists and [`exited_within`]
//! waits for one to be gone. [`new_session`] and [`in_new_session`] start a
//! session of its own for this process or for a child about to exec;
//! [`spawn_detached`] starts a child that outlives this process's session.
//! On Windows [`age`] says how long ago this process was created, and
//! [`started`] when another one was; on macOS [`bsd_info`] reads another
//! process's record and [`children`] lists its children.
//!
//! [`Signal`] exists on every target (it serializes, so a request to signal
//! a process on another machine can cross a wire); the calls exist on Unix
//! and Windows.

#[cfg(any(unix, windows))]
use std::io;
#[cfg(any(unix, windows))]
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A signal [`signal`] can send.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Signal {
	/// Ask to exit (`SIGTERM`; `TerminateProcess` on Windows).
	Terminate,
	/// Exit now (`SIGKILL`; `TerminateProcess` on Windows).
	Kill,
	/// Interrupt (`SIGINT`).
	Interrupt,
	/// Hang up (`SIGHUP`).
	Hangup,
	/// Suspend (`SIGSTOP`).
	Stop,
	/// Resume after a stop (`SIGCONT`).
	Continue,
}

#[cfg(unix)]
impl Signal {
	/// The signal's number.
	const fn number(self) -> libc::c_int {
		match self {
			Self::Terminate => libc::SIGTERM,
			Self::Kill => libc::SIGKILL,
			Self::Interrupt => libc::SIGINT,
			Self::Hangup => libc::SIGHUP,
			Self::Stop => libc::SIGSTOP,
			Self::Continue => libc::SIGCONT,
		}
	}
}

/// `pid` as a `pid_t` naming one process: neither 0 nor beyond the range,
/// where `kill` would address a process group.
#[cfg(unix)]
fn process_id(pid: u32) -> io::Result<libc::pid_t> {
	libc::pid_t::try_from(pid)
		.ok()
		.filter(|&p| p > 0)
		.ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidInput,
				stencil_i18n::tr!("process.pid_range").into_owned(),
			)
		})
}

/// `kill(target, signal)`, its failures as [`io::ErrorKind`]s.
#[cfg(unix)]
fn kill(target: libc::pid_t, signal: Signal) -> io::Result<()> {
	// SAFETY: plain syscall.
	if unsafe { libc::kill(target, signal.number()) } == 0 {
		return Ok(());
	}
	let err = io::Error::last_os_error();
	Err(match err.raw_os_error() {
		Some(libc::ESRCH) => io::Error::new(
			io::ErrorKind::NotFound,
			stencil_i18n::tr!("process.not_found").into_owned(),
		),
		Some(libc::EPERM) => io::Error::new(
			io::ErrorKind::PermissionDenied,
			stencil_i18n::tr!("process.permission").into_owned(),
		),
		_ => err,
	})
}

/// Sends `signal` to process `pid`.
///
/// # Errors
///
/// - [`io::ErrorKind::NotFound`]: no such process.
/// - [`io::ErrorKind::PermissionDenied`]: not permitted to signal it.
/// - [`io::ErrorKind::InvalidInput`]: `pid` is 0 or beyond the platform's pid
///   range (`kill` would address a process group).
/// - Any other OS error the call reports.
#[cfg(unix)]
pub fn signal(pid: u32, signal: Signal) -> io::Result<()> {
	let result = process_id(pid).and_then(|target| kill(target, signal));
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
	use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

	use windows_sys::Win32::{
		Foundation::ERROR_INVALID_PARAMETER,
		System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
	};

	if !matches!(signal, Signal::Terminate | Signal::Kill) {
		tracing::warn!(
			pid,
			signal = ?signal,
			error = "signal unsupported on Windows",
			"cannot signal the process"
		);
		return Err(io::Error::new(
			io::ErrorKind::Unsupported,
			stencil_i18n::tr!("process.windows_signal").into_owned(),
		));
	}
	// SAFETY: opens a terminate-only handle; checked below.
	let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
	if process.is_null() {
		let err = io::Error::last_os_error();
		let err = if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
			io::Error::new(
				io::ErrorKind::NotFound,
				stencil_i18n::tr!("process.not_found").into_owned(),
			)
		} else {
			err
		};
		tracing::warn!(pid, signal = ?signal, error = %err, "cannot open the process");
		return Err(err);
	}
	// SAFETY: a fresh handle nothing else owns.
	let process = unsafe { OwnedHandle::from_raw_handle(process) };
	// SAFETY: a live process handle with terminate access.
	if unsafe { TerminateProcess(process.as_raw_handle(), 1) } != 0 {
		return Ok(());
	}
	let error = io::Error::last_os_error();
	tracing::warn!(pid, signal = ?signal, error = %error, "cannot terminate the process");
	Err(error)
}

/// Sends `signal` to process group `group`: a child spawned with
/// `process_group(0)` (or [`in_new_session`]) and whatever it started. Call
/// it only while that child is unreaped, so the id is not reused yet.
///
/// # Errors
///
/// - [`io::ErrorKind::NotFound`]: no such process group.
/// - [`io::ErrorKind::PermissionDenied`]: not permitted to signal any of it.
/// - [`io::ErrorKind::InvalidInput`]: `group` is 0 or beyond the platform's pid
///   range.
/// - Any other OS error the call reports.
#[cfg(unix)]
pub fn signal_group(group: u32, signal: Signal) -> io::Result<()> {
	kill(-process_id(group)?, signal)
}

/// Whether process `pid` exists and this process may signal it (an unreaped
/// zombie counts; another user's process, which took the pid over, does not).
#[cfg(unix)]
pub fn alive(pid: u32) -> bool {
	let Ok(pid) = process_id(pid) else {
		return false;
	};
	// SAFETY: signal 0 sends nothing; `kill` only checks that `pid` exists.
	unsafe { libc::kill(pid, 0) == 0 }
}

/// Whether process `pid` runs and this process may open it.
#[cfg(windows)]
pub fn alive(pid: u32) -> bool {
	!exited_within(pid, Duration::ZERO)
}

/// Whether process `pid` is gone within `wait` (one this process may not
/// signal counts as gone: another user's process took the pid over).
#[cfg(unix)]
pub fn exited_within(pid: u32, wait: Duration) -> bool {
	let deadline = std::time::Instant::now() + wait;
	while alive(pid) {
		if std::time::Instant::now() >= deadline {
			return false;
		}
		std::thread::sleep(Duration::from_millis(10));
	}
	true
}

/// Whether process `pid` is gone within `wait` (one that cannot be opened
/// counts as gone).
#[cfg(windows)]
pub fn exited_within(pid: u32, wait: Duration) -> bool {
	use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

	use windows_sys::Win32::{
		Foundation::WAIT_TIMEOUT,
		System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
	};
	// SAFETY: opens a wait-only handle; checked below.
	let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
	if process.is_null() {
		return true;
	}
	// SAFETY: a fresh handle nothing else owns.
	let process = unsafe { OwnedHandle::from_raw_handle(process) };
	let ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1);
	// SAFETY: a live process handle with synchronize access.
	unsafe { WaitForSingleObject(process.as_raw_handle(), ms) != WAIT_TIMEOUT }
}

/// A `FILETIME`'s count of 100 ns ticks since 1601.
#[cfg(windows)]
fn ticks(time: windows_sys::Win32::Foundation::FILETIME) -> u64 {
	(u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// When `process` (a handle with query access) was created, in ticks
/// ([`ticks`]); `None` when the system does not say.
#[cfg(windows)]
fn created(process: windows_sys::Win32::Foundation::HANDLE) -> Option<u64> {
	use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};

	let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
	let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
	// SAFETY: a process handle the caller holds open, and writable
	// out-parameters.
	let ok = unsafe {
		GetProcessTimes(process, &raw mut created, &raw mut exited, &raw mut kernel, &raw mut user)
	};
	(ok != 0).then(|| ticks(created))
}

/// How long ago this process was created: before `main`, the loader and
/// antivirus scans of its executable take their time. `None` when the
/// system does not say.
#[cfg(windows)]
pub fn age() -> Option<Duration> {
	use windows_sys::Win32::{
		Foundation::FILETIME,
		System::{SystemInformation::GetSystemTimeAsFileTime, Threading::GetCurrentProcess},
	};
	// SAFETY: returns this process's pseudo handle, which needs no closing.
	let created = created(unsafe { GetCurrentProcess() })?;
	let mut now = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
	// SAFETY: a writable out-parameter.
	unsafe { GetSystemTimeAsFileTime(&raw mut now) };
	let elapsed = ticks(now).checked_sub(created)?;
	Some(Duration::from_nanos(elapsed.saturating_mul(100)))
}

/// When process `pid` was created. `None` when it cannot be opened (gone,
/// or another user's) or the system does not say.
#[cfg(windows)]
pub fn started(pid: u32) -> Option<std::time::SystemTime> {
	use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

	use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

	// SAFETY: opens a query-only handle; checked below.
	let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
	if process.is_null() {
		return None;
	}
	// SAFETY: a fresh handle nothing else owns.
	let process = unsafe { OwnedHandle::from_raw_handle(process) };
	crate::fs::file_time(created(process.as_raw_handle())?)
}

/// Process `pid`'s BSD record (`proc_pidinfo` with `PROC_PIDTBSDINFO`): its
/// parent, state, flags, owner and start (which `exec` keeps). `None` when
/// there is no such process, it is a zombie, or it may not be read.
#[cfg(target_os = "macos")]
pub fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
	let pid = libc::c_int::try_from(pid).ok()?;
	let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
	// SAFETY: plain data, valid all zeroes.
	let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
	// SAFETY: `info` is writable for `size` bytes, what PROC_PIDTBSDINFO
	// fills.
	let written =
		unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
	(written == size).then_some(info)
}

/// The children of process `pid` (`proc_listpids` with `PROC_PPID_ONLY`),
/// listed into `room`: as many as fit there.
#[cfg(target_os = "macos")]
pub fn children(pid: u32, room: &mut [libc::pid_t]) -> impl Iterator<Item = u32> + '_ {
	/// `PROC_PPID_ONLY` (`sys/proc_info.h`), which libc does not name.
	const PPID_ONLY: u32 = 6;
	let size = libc::c_int::try_from(size_of_val(room)).unwrap_or(libc::c_int::MAX);
	// SAFETY: `room` is valid for writes of `size` bytes.
	let written = unsafe { libc::proc_listpids(PPID_ONLY, pid, room.as_mut_ptr().cast(), size) };
	let count = usize::try_from(written).unwrap_or(0) / size_of::<libc::pid_t>();
	room[..count.min(room.len())]
		.iter()
		.filter_map(|&child| u32::try_from(child).ok())
		.filter(|&child| child > 0)
}

/// Makes this process the leader of a new session and of a new process group
/// in it, without a controlling terminal (`setsid`). Async-signal-safe, so a
/// `pre_exec` hook may call it between fork and exec.
///
/// # Errors
///
/// The OS error of `setsid`: `EPERM` when this process already leads a
/// process group.
#[cfg(unix)]
pub fn new_session() -> io::Result<()> {
	// SAFETY: plain syscall.
	if unsafe { libc::setsid() } < 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}

/// Has `command`'s child start a session of its own before it execs
/// ([`new_session`]): it leaves this process's controlling terminal, and its
/// pid names a process group [`signal_group`] reaches.
#[cfg(unix)]
pub fn in_new_session(command: &mut std::process::Command) -> &mut std::process::Command {
	use std::os::unix::process::CommandExt as _;

	// SAFETY: `new_session` is async-signal-safe and touches no memory of
	// this process, so it may run between fork and exec.
	unsafe { command.pre_exec(new_session) }
}

/// Starts `command` so that it outlives this process and the login it runs
/// in.
///
/// On Unix it starts a session of its own ([`in_new_session`]); on Windows
/// it has no console and leaves this process's job where the job lets it go
/// (`CREATE_BREAKAWAY_FROM_JOB`: an `ssh` session's job, which Windows
/// OpenSSH closes with the session, ending everything still in it).
///
/// # Errors
///
/// The process could not be started.
#[cfg(unix)]
pub fn spawn_detached(command: &mut std::process::Command) -> io::Result<std::process::Child> {
	in_new_session(command).spawn()
}

/// Starts `command` so that it outlives this process and the login it runs
/// in.
///
/// On Unix it starts a session of its own; on Windows it has no console and
/// leaves this process's job where the job lets it go
/// (`CREATE_BREAKAWAY_FROM_JOB`: an `ssh` session's job, which Windows
/// OpenSSH closes with the session, ending everything still in it). This
/// process's own standard handles stop being inheritable first, so the child
/// holds none of them (an `ssh` session's pipes) but those `command` hands
/// it.
///
/// # Errors
///
/// The process could not be started.
#[cfg(windows)]
pub fn spawn_detached(command: &mut std::process::Command) -> io::Result<std::process::Child> {
	use std::os::windows::process::CommandExt as _;

	use windows_sys::Win32::{
		Foundation::ERROR_ACCESS_DENIED,
		System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, DETACHED_PROCESS},
	};
	keep_std_handles();
	// No new process group: its programs would start ignoring Ctrl+C.
	let flags = DETACHED_PROCESS | CREATE_NO_WINDOW;
	command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
	match command.spawn() {
		// A job that forbids breaking away refuses the flag itself.
		Err(error) if error.raw_os_error() == i32::try_from(ERROR_ACCESS_DENIED).ok() => {
			command.creation_flags(flags);
			command.spawn()
		},
		spawned => spawned,
	}
}

/// Makes this process's standard handles ones its children do not inherit
/// unasked: a child handed them (`Stdio::inherit`) gets copies of its own,
/// but every child would otherwise inherit them besides its own standard
/// handles, and a detached one would hold `ssh`'s pipes open after this
/// process exits, so the session waiting for their end never ends.
#[cfg(windows)]
fn keep_std_handles() {
	use windows_sys::Win32::{
		Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation},
		System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
	};
	for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
		// SAFETY: reads this process's handle table.
		let handle = unsafe { GetStdHandle(which) };
		if handle.is_null() || handle == INVALID_HANDLE_VALUE {
			continue;
		}
		// SAFETY: a handle this process holds; only its inherit flag changes.
		// A failure (a pseudo console handle) leaves it as it was.
		unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
	}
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
