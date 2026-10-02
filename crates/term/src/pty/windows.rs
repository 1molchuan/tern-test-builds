//! ConPTY specifics: waking for the program's exit (the pseudoconsole's
//! output pipe stays open after it) and the process in front, which
//! Windows has no process groups or `tcgetpgrp` for.

use std::{
	io,
	os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	ptr, thread,
};

use portable_pty::Child;
use windows_sys::Win32::{
	Foundation::{
		DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED,
	},
	System::{
		Diagnostics::ToolHelp::{
			CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
			TH32CS_SNAPPROCESS,
		},
		Threading::{
			GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess,
			PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
		},
	},
};

/// Starts a thread that calls `wake` once `child` exits.
///
/// # Errors
/// When its process handle cannot be duplicated or the thread cannot start.
pub(super) fn watch_exit(child: &dyn Child, wake: impl Fn() + Send + 'static) -> io::Result<()> {
	let source = child
		.as_raw_handle()
		.ok_or_else(|| io::Error::other("the program has no process handle"))?;
	let mut copy: HANDLE = ptr::null_mut();
	// SAFETY: `source` is the child's live process handle (the terminal owns
	// the child); the copy goes to this process with the same access.
	let copied = unsafe {
		DuplicateHandle(
			GetCurrentProcess(),
			source,
			GetCurrentProcess(),
			&raw mut copy,
			0,
			0,
			DUPLICATE_SAME_ACCESS,
		)
	};
	if copied == 0 {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: a fresh handle nothing else owns.
	let process = unsafe { OwnedHandle::from_raw_handle(copy) };
	thread::Builder::new()
		.name("term-pty-exit".into())
		.spawn(move || {
			// SAFETY: a live process handle this thread owns.
			let result = unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
			if result == WAIT_FAILED {
				tracing::warn!(error = %io::Error::last_os_error(), "pty exit watcher failed");
			} else {
				tracing::debug!("pty exit watcher observed program exit");
			}
			wake();
		})?;
	Ok(())
}

/// The process in front of program `root`'s console: its newest
/// descendant, walking down to the child started last at each level until
/// one has no children (`root` itself at a shell's prompt); `None` when
/// `root` is gone. A parent id is only believed for a child started after
/// that parent (process ids are reused).
pub(super) fn foreground(root: u32) -> Option<u32> {
	let tree = processes()?;
	let mut front = (root, started(root)?);
	for _ in 0..tree.len() {
		let newest = tree
			.iter()
			.filter(|&&(_, parent)| parent == front.0)
			.filter_map(|&(pid, _)| Some((pid, started(pid)?)))
			.filter(|&(_, at)| at >= front.1)
			.max_by_key(|&(_, at)| at);
		match newest {
			Some(child) => front = child,
			None => break,
		}
	}
	Some(front.0)
}

/// Every process as (id, parent id), from a Toolhelp32 snapshot.
fn processes() -> Option<Vec<(u32, u32)>> {
	// SAFETY: a process snapshot of the whole system; checked below.
	let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
	if snapshot == INVALID_HANDLE_VALUE {
		return None;
	}
	// SAFETY: a fresh handle nothing else owns.
	let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
	let mut entry =
		PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
	let mut out = Vec::new();
	// SAFETY: a live snapshot and an entry whose size is set.
	let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &raw mut entry) } != 0;
	while more {
		out.push((entry.th32ProcessID, entry.th32ParentProcessID));
		// SAFETY: as above.
		more = unsafe { Process32NextW(snapshot.as_raw_handle(), &raw mut entry) } != 0;
	}
	Some(out)
}

/// When process `pid` started (100 ns ticks since 1601), if it can be
/// queried.
fn started(pid: u32) -> Option<u64> {
	// SAFETY: opens a query-only handle; checked below.
	let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
	if process.is_null() {
		return None;
	}
	// SAFETY: a fresh handle nothing else owns.
	let process = unsafe { OwnedHandle::from_raw_handle(process) };
	let (mut created, mut exited, mut kernel, mut user) =
		(FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
	// SAFETY: a live process handle and four out-parameters.
	let ok = unsafe {
		GetProcessTimes(
			process.as_raw_handle(),
			&raw mut created,
			&raw mut exited,
			&raw mut kernel,
			&raw mut user,
		)
	};
	(ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}
