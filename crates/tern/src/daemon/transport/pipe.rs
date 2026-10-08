//! Named pipes, the daemon's transport on Windows ([`super`]).
//!
//! Handles are opened for overlapped IO: on a synchronous pipe handle a
//! read blocks every other operation on it, so a connection's reader
//! thread would stall its writer thread. Each [`Pipe`] clone has its own
//! completion event (one operation at a time per clone, as `&mut self`
//! ensures), and the clones share a shutdown event that ends every pending
//! and later operation at once, before the handle closes (which is what
//! the other end sees as the connection ending).

use std::{
	ffi::OsStr,
	io,
	os::windows::{
		ffi::OsStrExt as _,
		io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	},
	path::Path,
	ptr,
	sync::Arc,
	time::{Duration, Instant},
};

use parking_lot::{Mutex, RwLock};
use windows_sys::{
	Win32::{
		Foundation::{
			ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
			ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
			LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
		},
		Security::{
			Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
			PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
		},
		Storage::FileSystem::{
			CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
			PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
		},
		System::{
			IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
			Pipes::{
				ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
				PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
				WaitNamedPipeW,
			},
			Threading::{
				CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
			},
		},
	},
	core::BOOL,
};

use super::sid::User;

/// Each direction's buffer in the pipe.
const BUFFER: u32 = 64 << 10;
/// How long a client waits while every instance of the pipe is busy (the
/// server makes the next one as it accepts).
const BUSY_WAIT: Duration = Duration::from_secs(2);

/// A manual-reset Win32 event, closed when dropped.
struct Event(OwnedHandle);

impl Event {
	/// A new event, not signaled.
	fn new() -> io::Result<Self> {
		// SAFETY: default security and no name; the result is checked.
		let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
		if handle.is_null() {
			return Err(io::Error::last_os_error());
		}
		// SAFETY: a fresh handle nothing else owns.
		Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
	}

	/// Its handle.
	fn raw(&self) -> HANDLE {
		self.0.as_raw_handle()
	}

	/// Signals it.
	fn set(&self) {
		// SAFETY: a live event handle.
		unsafe { SetEvent(self.raw()) };
	}

	/// Whether it is signaled.
	fn is_set(&self) -> bool {
		// SAFETY: a live event handle, polled without waiting.
		unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
	}
}

/// What the clones of a [`Pipe`] share.
struct Shared {
	/// The pipe; `None` once shut down. Operations hold a read lock
	/// throughout, so the handle closes only after the last one ended.
	handle:        RwLock<Option<OwnedHandle>>,
	/// Signaled by [`Pipe::shutdown`]: pending and later operations end.
	closed:        Event,
	/// How long a read may wait (`None`: forever).
	read_timeout:  Mutex<Option<Duration>>,
	/// How long a write may wait (`None`: forever).
	write_timeout: Mutex<Option<Duration>>,
}

/// One end of a connection over a named pipe, with `UnixStream`'s calls;
/// clones share it.
pub(in crate::daemon) struct Pipe {
	/// The connection.
	shared: Arc<Shared>,
	/// This clone's completion event.
	event:  Event,
}

impl Pipe {
	/// A connection over `handle`, opened for overlapped IO.
	fn from_handle(handle: OwnedHandle) -> io::Result<Self> {
		Ok(Self {
			shared: Arc::new(Shared {
				handle:        RwLock::new(Some(handle)),
				closed:        Event::new()?,
				read_timeout:  Mutex::new(None),
				write_timeout: Mutex::new(None),
			}),
			event:  Event::new()?,
		})
	}

	/// Connects to the pipe `path` names (`\\.\pipe\…`), waiting a moment
	/// while every instance is busy.
	///
	/// # Errors
	/// When there is no such pipe (`NotFound`) or it cannot be opened.
	pub(in crate::daemon) fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
		Self::open(path.as_ref(), 0)
	}

	/// Connects to the daemon's pipe `path` if its server runs as this
	/// user, which may only identify this client (not act as it).
	///
	/// # Errors
	/// As [`Pipe::connect`]; `PermissionDenied` when another user serves
	/// the pipe.
	pub(super) fn connect_own(path: &Path) -> io::Result<Self> {
		let pipe = Self::open(path, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)?;
		if !User::of_process(pipe.server_pid()?)?.same(&User::current()?) {
			return Err(io::Error::new(
				io::ErrorKind::PermissionDenied,
				format!("{}: served by another user's process", path.display()),
			));
		}
		Ok(pipe)
	}

	/// The process serving the pipe (on the client side, the daemon).
	///
	/// # Errors
	/// When the connection is closed or the system call fails.
	pub(super) fn server_pid(&self) -> io::Result<u32> {
		let guard = self.shared.handle.read();
		let handle = guard.as_ref().ok_or_else(closed)?;
		let mut server = 0;
		// SAFETY: a live pipe handle and an out-parameter.
		if unsafe { GetNamedPipeServerProcessId(handle.as_raw_handle(), &raw mut server) } == 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(server)
	}

	/// Opens the client end of `path` with the extra `flags`.
	fn open(path: &Path, flags: u32) -> io::Result<Self> {
		let name = wide(path.as_os_str());
		let deadline = Instant::now() + BUSY_WAIT;
		loop {
			// SAFETY: a NUL-terminated name; no security attributes and no
			// template.
			let handle = unsafe {
				CreateFileW(
					name.as_ptr(),
					GENERIC_READ | GENERIC_WRITE,
					0,
					ptr::null(),
					OPEN_EXISTING,
					FILE_FLAG_OVERLAPPED | flags,
					ptr::null_mut(),
				)
			};
			if handle != INVALID_HANDLE_VALUE {
				// SAFETY: a fresh handle nothing else owns.
				return Self::from_handle(unsafe { OwnedHandle::from_raw_handle(handle) });
			}
			let error = io::Error::last_os_error();
			let left = deadline.saturating_duration_since(Instant::now());
			if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) || left.is_zero() {
				return Err(error);
			}
			// Every instance is taken: wait for the server's next one.
			// SAFETY: a NUL-terminated name.
			unsafe { WaitNamedPipeW(name.as_ptr(), millis(Some(left))) };
		}
	}

	/// Another handle on the same connection.
	///
	/// # Errors
	/// When its event cannot be made.
	pub(in crate::daemon) fn try_clone(&self) -> io::Result<Self> {
		Ok(Self { shared: Arc::clone(&self.shared), event: Event::new()? })
	}

	/// How long reads on every clone may wait (`None`: forever).
	///
	/// # Errors
	/// A zero duration, as for sockets.
	pub(in crate::daemon) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
		*self.shared.read_timeout.lock() = nonzero(timeout)?;
		Ok(())
	}

	/// How long writes on every clone may wait (`None`: forever).
	///
	/// # Errors
	/// A zero duration, as for sockets.
	pub(in crate::daemon) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
		*self.shared.write_timeout.lock() = nonzero(timeout)?;
		Ok(())
	}

	/// Ends the connection for every clone: pending and later operations
	/// fail, then the handle closes and the other end sees the pipe
	/// broken. A pipe has no half-close, so `how` does not matter.
	///
	/// # Errors
	/// Never; the signature is `UnixStream`'s.
	#[expect(clippy::unnecessary_wraps, reason = "`UnixStream::shutdown`'s signature")]
	pub(in crate::daemon) fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
		self.shared.closed.set();
		drop(self.shared.handle.write().take());
		Ok(())
	}

	/// Runs one overlapped operation `begin` starts on the pipe to its end,
	/// giving up after `timeout` or at shutdown; the bytes it moved.
	#[expect(
		clippy::needless_pass_by_ref_mut,
		reason = "one operation at a time on this clone's event: two would share its `OVERLAPPED`"
	)]
	fn run(
		&mut self,
		timeout: Option<Duration>,
		begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> BOOL,
	) -> io::Result<usize> {
		let guard = self.shared.handle.read();
		let handle = guard.as_ref().ok_or_else(closed)?.as_raw_handle();
		let mut overlapped = OVERLAPPED { hEvent: self.event.raw(), ..Default::default() };
		started(begin(handle, &raw mut overlapped))?;
		let moved = finish(handle, &raw const overlapped, &self.event, &self.shared.closed, timeout)?;
		Ok(moved as usize)
	}
}

impl io::Read for Pipe {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		let timeout = *self.shared.read_timeout.lock();
		let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
		let read = self.run(timeout, |handle, overlapped| {
			// SAFETY: `buf` has room for `len` bytes and outlives the
			// operation, which `run` waits for.
			unsafe { ReadFile(handle, buf.as_mut_ptr(), len, ptr::null_mut(), overlapped) }
		});
		match read {
			// The other end closed: the end of the stream.
			Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
			read => read,
		}
	}
}

impl io::Write for Pipe {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		let timeout = *self.shared.write_timeout.lock();
		let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
		self.run(timeout, |handle, overlapped| {
			// SAFETY: `buf` holds `len` bytes and outlives the operation,
			// which `run` waits for.
			unsafe { WriteFile(handle, buf.as_ptr(), len, ptr::null_mut(), overlapped) }
		})
	}

	fn flush(&mut self) -> io::Result<()> {
		Ok(())
	}
}

/// Stops a [`Server`] when dropped: its pending and later accepts end.
pub(super) struct Stop(Arc<Event>);

impl Drop for Stop {
	fn drop(&mut self) {
		self.0.set();
	}
}

/// The daemon's end of the pipe: one instance waiting for the next client
/// at a time, the next made as soon as one connects.
pub(super) struct Server {
	/// The pipe's name, NUL-terminated.
	name:     Vec<u16>,
	/// Who may connect.
	security: Security,
	/// The instance waiting for the next client.
	next:     Option<OwnedHandle>,
	/// Completes a waiting connect.
	event:    Event,
	/// Set when the daemon gives the pipe up.
	stop:     Arc<Event>,
}

impl Server {
	/// Creates the pipe `path` names for this user alone; `None` when
	/// another daemon serves it already.
	///
	/// # Errors
	/// When the user's SID, the descriptor or the instance cannot be made.
	pub(super) fn bind(path: &Path) -> io::Result<Option<(Stop, Self)>> {
		let security = Security::for_user(&User::current()?)?;
		let name = wide(path.as_os_str());
		let first = match instance(&name, &security, true) {
			Ok(first) => first,
			// The name exists (FILE_FLAG_FIRST_PIPE_INSTANCE): another
			// daemon holds it.
			Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => return Ok(None),
			Err(error) => return Err(error),
		};
		let stop = Arc::new(Event::new()?);
		let server =
			Self { name, security, next: Some(first), event: Event::new()?, stop: Arc::clone(&stop) };
		Ok(Some((Stop(stop), server)))
	}

	/// The next client once it connects; `None` once stopped.
	pub(super) fn accept(&mut self) -> Option<io::Result<Pipe>> {
		if self.stop.is_set() {
			return None;
		}
		let waiting = match self.next.take() {
			Some(waiting) => waiting,
			None => match instance(&self.name, &self.security, false) {
				Ok(waiting) => waiting,
				Err(error) => return Some(Err(error)),
			},
		};
		let handle = waiting.as_raw_handle();
		let mut overlapped = OVERLAPPED { hEvent: self.event.raw(), ..Default::default() };
		// SAFETY: a live instance; `overlapped` outlives the operation,
		// which `finish` waits for.
		if unsafe { ConnectNamedPipe(handle, &raw mut overlapped) } == 0 {
			let error = io::Error::last_os_error();
			match error.raw_os_error() {
				// A client came between creating the instance and now.
				Some(code) if code == ERROR_PIPE_CONNECTED as i32 => {},
				Some(code) if code == ERROR_IO_PENDING as i32 => {
					let pending = &raw const overlapped;
					if let Err(error) = finish(handle, pending, &self.event, &self.stop, None) {
						return (!self.stop.is_set()).then_some(Err(error));
					}
				},
				_ => return Some(Err(error)),
			}
		}
		// The next client finds an instance waiting while this one is
		// served (a failure is retried at the next accept).
		self.next = instance(&self.name, &self.security, false).ok();
		Some(Pipe::from_handle(waiting))
	}
}

/// A security descriptor, freed when dropped.
struct Security(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is memory this owns and nothing mutates.
unsafe impl Send for Security {}

impl Security {
	/// A protected DACL with one entry: everything for `user`; nobody else
	/// (no administrators, no system) may open the pipe.
	fn for_user(user: &User) -> io::Result<Self> {
		let sddl = wide(OsStr::new(&format!("D:P(A;;GA;;;{})", user.sid_string()?)));
		let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
		// SAFETY: a NUL-terminated SDDL string and an out-parameter the call
		// allocates with LocalAlloc.
		let ok = unsafe {
			ConvertStringSecurityDescriptorToSecurityDescriptorW(
				sddl.as_ptr(),
				SDDL_REVISION_1,
				&raw mut descriptor,
				ptr::null_mut(),
			)
		};
		if ok == 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(Self(descriptor))
	}
}

impl Drop for Security {
	fn drop(&mut self) {
		// SAFETY: allocated by the conversion above, freed once.
		unsafe { LocalFree(self.0) };
	}
}

/// A new instance of the pipe `name` that only `security`'s user may open
/// and no other machine may reach; with `first`, failing when the pipe
/// exists already.
fn instance(name: &[u16], security: &Security, first: bool) -> io::Result<OwnedHandle> {
	let attributes = SECURITY_ATTRIBUTES {
		nLength:              size_of::<SECURITY_ATTRIBUTES>() as u32,
		lpSecurityDescriptor: security.0,
		bInheritHandle:       0,
	};
	let open = PIPE_ACCESS_DUPLEX
		| FILE_FLAG_OVERLAPPED
		| if first {
			FILE_FLAG_FIRST_PIPE_INSTANCE
		} else {
			0
		};
	// SAFETY: a NUL-terminated name and attributes that outlive the call.
	let handle = unsafe {
		CreateNamedPipeW(
			name.as_ptr(),
			open,
			PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
			PIPE_UNLIMITED_INSTANCES,
			BUFFER,
			BUFFER,
			0,
			&raw const attributes,
		)
	};
	if handle == INVALID_HANDLE_VALUE {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: a fresh handle nothing else owns.
	Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Whether an overlapped call that returned `ok` started: done at once or
/// pending.
fn started(ok: BOOL) -> io::Result<()> {
	if ok != 0 {
		return Ok(());
	}
	let error = io::Error::last_os_error();
	if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
		Ok(())
	} else {
		Err(error)
	}
}

/// Waits for the started operation `overlapped` on `handle` (which signals
/// `event`) to end; cancels it when `stop` is signaled or `timeout`
/// passes first, still waiting for it to end so `overlapped` outlives it.
/// The bytes it moved. The system writes `overlapped` while the operation
/// runs, so it is only ever reached through this pointer meanwhile.
fn finish(
	handle: HANDLE,
	overlapped: *const OVERLAPPED,
	event: &Event,
	stop: &Event,
	timeout: Option<Duration>,
) -> io::Result<u32> {
	let waits = [event.raw(), stop.raw()];
	// SAFETY: two live event handles.
	let woke = unsafe { WaitForMultipleObjects(2, waits.as_ptr(), 0, millis(timeout)) };
	if woke != WAIT_OBJECT_0 {
		// SAFETY: cancels this operation only; harmless when it just ended.
		unsafe { CancelIoEx(handle, overlapped) };
	}
	let mut moved = 0;
	// SAFETY: waits (`bWait`) until the operation ended, completed or
	// canceled.
	if unsafe { GetOverlappedResult(handle, overlapped, &raw mut moved, 1) } != 0 {
		return Ok(moved);
	}
	let error = io::Error::last_os_error();
	Err(match woke {
		WAIT_OBJECT_0 => error,
		WAIT_TIMEOUT => io::Error::from(io::ErrorKind::TimedOut),
		_ => closed(),
	})
}

/// The error of an operation on a pipe that was shut down.
fn closed() -> io::Error {
	io::Error::new(io::ErrorKind::BrokenPipe, "the connection was shut down")
}

/// `timeout` in milliseconds for a wait: [`INFINITE`] for none, at least 1.
fn millis(timeout: Option<Duration>) -> u32 {
	timeout.map_or(INFINITE, |t| u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1).max(1))
}

/// `timeout`, refusing zero as sockets do.
fn nonzero(timeout: Option<Duration>) -> io::Result<Option<Duration>> {
	match timeout {
		Some(t) if t.is_zero() => {
			Err(io::Error::new(io::ErrorKind::InvalidInput, "a zero timeout is not allowed"))
		},
		t => Ok(t),
	}
}

/// `text` as a NUL-terminated UTF-16 string.
fn wide(text: &OsStr) -> Vec<u16> {
	text.encode_wide().chain(Some(0)).collect()
}
