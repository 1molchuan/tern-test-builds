//! A local terminal's program on Windows, on a `ConPTY` pseudoconsole
//! (portable-pty's): its pipes cannot be polled, so a thread blocks reading
//! its output and another writing its input for the terminal's life, and
//! one more waits for the program's exit (the pseudoconsole's output pipe
//! stays open after it). Windows has no process groups or `tcgetpgrp`: the
//! process in front is found by walking the program's process tree.

use std::{
	io::{self, Write},
	os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	ptr,
};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use stencil_thread::{Builder, Qos, Wake};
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

use super::{
	Spawn, TermError, conpty_input, conpty_output,
	reader::{self, Shared},
};

/// A program on a local pseudoconsole.
pub(super) struct Local {
	/// The pseudoconsole's controlling side (for resizing).
	master: Box<dyn MasterPty + Send>,
	/// The program.
	child:  Box<dyn Child + Send + Sync>,
	/// Input to the program, written in order by its writer thread so a
	/// program that stops reading never blocks the caller. Dropping it ends
	/// the thread.
	input:  flume::Sender<Vec<u8>>,
	/// The thread reading its output into the queue.
	reader: reader::Reader,
	/// The previous pump's allocation, exchanged for the next output.
	output: Vec<u8>,
	/// Its exit code once known.
	status: Option<i32>,
}

impl Local {
	/// Starts `spawn` on a fresh pseudoconsole, running `wake` for output and
	/// exit.
	///
	/// # Errors
	/// When the pseudoconsole, the program or a thread cannot start.
	pub(super) fn spawn(spawn: &Spawn<'_>, wake: Wake) -> Result<Self, TermError> {
		let size = PtySize {
			rows:         spawn.rows,
			cols:         spawn.cols,
			pixel_width:  0,
			pixel_height: 0,
		};
		let pair = native_pty_system().openpty(size).map_err(|e| {
			tracing::warn!(error = %e, "cannot open the pty");
			TermError::Open(e.to_string())
		})?;
		let mut command = CommandBuilder::new(spawn.program);
		// The builder starts from this process's environment.
		if !spawn.inherit {
			command.env_clear();
		}
		command.args(spawn.args);
		// `canonicalize` spells a share `\\?\UNC\…`, which wsl.exe can't
		// translate: it would start at home.
		match spawn
			.cwd
			.to_str()
			.and_then(stencil_os::path::legacy_windows)
		{
			Some(dir) => command.cwd(dir),
			None => command.cwd(spawn.cwd),
		}
		for (key, value) in spawn.env {
			command.env(key, value);
		}
		// The program inherits whether this process ignores Ctrl+C; one a
		// launcher left ignoring it (a new process group, `start /b`) would
		// make the pseudoconsole's Ctrl+C stop nothing here.
		if let Err(error) = stencil_sys::console::heed_ctrl_c() {
			tracing::warn!(%error, "cannot stop ignoring Ctrl+C");
		}
		let child = pair.slave.spawn_command(command).map_err(|e| {
			tracing::warn!(program = spawn.program, error = %e, "cannot spawn pty program");
			TermError::Spawn { program: spawn.program.to_owned(), reason: e.to_string() }
		})?;
		tracing::debug!(
			program = spawn.program,
			pid = child.process_id(),
			cols = spawn.cols,
			rows = spawn.rows,
			"pty program spawned"
		);
		drop(pair.slave);
		let io = |e: &dyn std::fmt::Display| TermError::Io(e.to_string());
		let source = pair.master.try_clone_reader().map_err(|e| io(&e))?;
		// Programs drawing in the legacy console's default colors write its
		// black background as SGR 40: the default background instead.
		let source: reader::Source = Box::new(conpty_output::BlackAsDefault::new(source));
		let writer = pair.master.take_writer().map_err(|e| io(&e))?;
		// ConPTY's input parser drops APC strings: TSP replies and events
		// travel to the program as OSC 877 instead.
		let input = start_writer(Box::new(conpty_input::TspOverOsc::new(writer)))?;
		watch_exit(child.as_ref(), wake.clone())?;
		let reader = reader::Reader::start(source, wake)?;
		Ok(Self { master: pair.master, child, input, reader, output: Vec::new(), status: None })
	}

	/// The output queue.
	pub(super) fn out(&self) -> &Shared {
		self.reader.shared()
	}

	/// Takes the output for this pump; the caller empties it after parsing.
	pub(super) fn take_output(&mut self) -> &mut Vec<u8> {
		self.reader.shared().take(&mut self.output);
		&mut self.output
	}

	/// Writes `bytes` to the program through its writer thread.
	pub(super) fn send(&self, bytes: &[u8]) {
		let _ = self.input.send(bytes.to_vec());
	}

	/// Resizes the pseudoconsole to `cols`×`rows` cells covering
	/// `width`×`height` pixels.
	pub(super) fn resize(&self, cols: u16, rows: u16, width: u16, height: u16) {
		let size = PtySize { rows, cols, pixel_width: width, pixel_height: height };
		if let Err(e) = self.master.resize(size) {
			tracing::warn!(error = %e, cols, rows, "cannot resize the pty");
		}
	}

	/// The program's exit code once it exited.
	pub(super) fn try_wait(&mut self) -> Option<i32> {
		if self.status.is_none() {
			match self.child.try_wait() {
				Ok(Some(status)) => {
					tracing::debug!(
						pid = self.child.process_id(),
						status = status.exit_code(),
						"pty program exited"
					);
					self.status = Some(status.exit_code() as i32);
				},
				Ok(None) => {},
				Err(e) => tracing::debug!(error = %e, "cannot query pty program exit"),
			}
		}
		self.status
	}

	/// The program's process id.
	pub(super) fn pid(&self) -> Option<u32> {
		self.child.process_id()
	}

	/// The process in front of the program's console ([`foreground`]).
	pub(super) fn foreground(&self) -> Option<i32> {
		foreground(self.child.process_id()?).and_then(|pid| i32::try_from(pid).ok())
	}
}

impl Drop for Local {
	/// Ends a program still running.
	fn drop(&mut self) {
		if self.try_wait().is_none() {
			let _ = self.child.kill();
		}
	}
}

/// Starts the thread writing a program's input to `writer`
/// ([`write_loop`]); the sender queues it.
fn start_writer(writer: Box<dyn Write + Send>) -> Result<flume::Sender<Vec<u8>>, TermError> {
	let (input, queued) = flume::unbounded();
	Builder::new("stencil-pty-writer", Qos::User)
		.spawn(move || write_loop(writer, &queued))
		.map_err(|e| {
			tracing::warn!(error = %e, "cannot start pty writer");
			TermError::Io(e.to_string())
		})?;
	Ok(input)
}

/// Writes each queued input to `writer` in order until the terminal drops
/// its sender or a write fails (the program is gone; the bytes are
/// dropped).
fn write_loop(mut writer: Box<dyn Write + Send>, queued: &flume::Receiver<Vec<u8>>) {
	tracing::debug!("pty writer started");
	while let Ok(bytes) = queued.recv() {
		let _span = tracing::trace_span!("pty_write", bytes = bytes.len()).entered();
		if let Err(e) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
			if matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) {
				tracing::debug!(error = %e, "pty input closed");
			} else {
				tracing::warn!(error = %e, "pty writer exited after a write failure");
			}
			return;
		}
	}
	tracing::debug!("pty writer stopped");
}

/// Starts a thread that calls `wake` once `child` exits.
///
/// # Errors
/// When its process handle cannot be duplicated or the thread cannot start.
pub(super) fn watch_exit(child: &dyn Child, wake: Wake) -> io::Result<()> {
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
	Builder::new("term-pty-exit", Qos::User).spawn(move || {
		// SAFETY: a live process handle this thread owns.
		let result = unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
		if result == WAIT_FAILED {
			tracing::warn!(error = %io::Error::last_os_error(), "pty exit watcher failed");
		} else {
			tracing::debug!("pty exit watcher observed program exit");
		}
		wake.wake();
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
