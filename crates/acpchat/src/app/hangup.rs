//! The pane going away: on Unix SIGHUP (and SIGTERM), on Windows the
//! console's close, logoff and shutdown events. Each sets the exit code
//! [`exit_code`] reads and wakes the loop, which quits as
//! the user would: TSP closed (the terminal restored), `session/close` with
//! its bounded wait, the agent stopped (`stop_agent`).
//!
//! tern-sdk's raw mode installs SIGHUP and SIGTERM handlers that restore
//! the terminal and die of the signal, before the agent could be told, and
//! puts back the ones before it when the session closes. So
//! [`arm`] runs before connecting (ours come back on close and
//! cover the agent's stop) and after each connect (ours replace the SDK's).
//! They are real handlers, not `SIG_IGN`, so the programs the chat starts
//! get the default back at `exec`.

use std::sync::atomic::{AtomicI32, Ordering};
#[cfg(unix)]
use std::{
	io::{self, PipeReader, Read as _},
	os::fd::IntoRawFd as _,
	thread,
};
#[cfg(windows)]
use std::{
	sync::{Once, OnceLock},
	time::{Duration, Instant},
};

#[cfg(unix)]
use parking_lot::Mutex;
#[cfg(windows)]
use parking_lot::{Condvar, Mutex};
#[cfg(windows)]
use windows_sys::{
	Win32::System::Console::{
		CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
	},
	core::BOOL,
};

use super::Wake;

/// The exit code a hangup asks for; 0 while none came.
static EXIT: AtomicI32 = AtomicI32::new(0);

/// The exit code to quit with once the pane hung up.
pub(super) fn exit_code() -> Option<i32> {
	match EXIT.load(Ordering::Acquire) {
		0 => None,
		code => Some(code),
	}
}

/// The signals that quit the chat.
#[cfg(unix)]
const SIGNALS: [libc::c_int; 2] = [libc::SIGHUP, libc::SIGTERM];

/// The write end of the pipe [`on_signal`] pokes; -1 until [`arm`]
/// made it. Never closed.
#[cfg(unix)]
static POKE: AtomicI32 = AtomicI32::new(-1);

/// The pipe's read end, until [`watch`] takes it.
#[cfg(unix)]
static WATCHED: Mutex<Option<PipeReader>> = Mutex::new(None);

/// Installs the SIGHUP and SIGTERM handlers, and the first time the pipe
/// they poke.
#[cfg(unix)]
pub(super) fn arm() {
	if POKE.load(Ordering::Acquire) < 0 {
		match io::pipe() {
			Ok((reader, writer)) => {
				let fd = writer.into_raw_fd();
				// SAFETY: `fd` is the pipe's open write end, owned here
				// for good; `fcntl` only reads and sets its status flags.
				let nonblocking = unsafe {
					let flags = libc::fcntl(fd, libc::F_GETFL);
					flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
				};
				if !nonblocking {
					tracing::warn!(error = %io::Error::last_os_error(), "hangup pipe stays blocking");
				}
				*WATCHED.lock() = Some(reader);
				POKE.store(fd, Ordering::Release);
			},
			Err(error) => {
				tracing::warn!(%error, "no hangup pipe: a hangup waits for the next input");
			},
		}
	}
	for sig in SIGNALS {
		// SAFETY: a zeroed `sigaction` is a valid value to fill in, and the
		// handler only touches atomics, `errno` and `write`, all
		// async-signal-safe.
		let installed = unsafe {
			let mut action: libc::sigaction = std::mem::zeroed();
			action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
			action.sa_flags = libc::SA_RESTART;
			libc::sigemptyset(&raw mut action.sa_mask);
			libc::sigaction(sig, &raw const action, std::ptr::null_mut())
		};
		if installed != 0 {
			tracing::warn!(sig, error = %io::Error::last_os_error(), "cannot outlive a hangup");
		}
	}
}

/// Calls `wake` from a thread of its own on each signal (a handler may
/// not lock the loop's waker); the first call only.
#[cfg(unix)]
pub(super) fn watch(wake: Wake) {
	let Some(mut reader) = WATCHED.lock().take() else {
		return;
	};
	let watcher = thread::Builder::new()
		.name(String::from("acp-hangup"))
		.spawn(move || {
			let mut buf = [0u8; 16];
			loop {
				match reader.read(&mut buf) {
					Ok(0) => return,
					Ok(_) => wake(),
					Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
					Err(error) => {
						tracing::warn!(%error, "reading the hangup pipe failed");
						return;
					},
				}
			}
		});
	if let Err(error) = watcher {
		tracing::warn!(%error, "no hangup watcher: a hangup waits for the next input");
	}
}

/// Notes the signal (exit code 128 plus it) and pokes the pipe, leaving
/// `errno` as it found it.
#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
	let at = errno();
	// SAFETY: `at`, when not null, is this thread's `errno`.
	let saved = (!at.is_null()).then(|| unsafe { *at });
	let _ = EXIT.compare_exchange(0, 128 + sig, Ordering::AcqRel, Ordering::Acquire);
	let fd = POKE.load(Ordering::Acquire);
	if fd >= 0 {
		// SAFETY: `write` is async-signal-safe; one byte from a valid
		// buffer to the pipe's write end, which stays open (a full pipe
		// is poked already).
		unsafe { libc::write(fd, [1u8].as_ptr().cast(), 1) };
	}
	if let Some(saved) = saved {
		// SAFETY: as above.
		unsafe { *at = saved };
	}
}

/// This thread's `errno`.
#[cfg(target_os = "linux")]
fn errno() -> *mut libc::c_int {
	// SAFETY: returns this thread's `errno` location.
	unsafe { libc::__errno_location() }
}

/// This thread's `errno`.
#[cfg(target_os = "android")]
fn errno() -> *mut libc::c_int {
	// SAFETY: returns this thread's `errno` location.
	unsafe { libc::__errno() }
}

/// This thread's `errno`.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
fn errno() -> *mut libc::c_int {
	// SAFETY: returns this thread's `errno` location.
	unsafe { libc::__error() }
}

/// This thread's `errno`: null where libc does not say how to reach it.
#[cfg(all(
	unix,
	not(any(
		target_os = "linux",
		target_os = "android",
		target_vendor = "apple",
		target_os = "freebsd"
	))
))]
const fn errno() -> *mut libc::c_int {
	std::ptr::null_mut()
}

/// How long the console's events hold the process for the quit: Windows
/// ends it once the handler returns, and anyway after about 5 s.
#[cfg(windows)]
const QUIT_WAIT: Duration = super::CLOSE_WAIT
	.saturating_add(stencil_acp::rpc::GRACE)
	.saturating_add(Duration::from_secs(1));

/// The exit code of a closed console.
#[cfg(windows)]
const CLOSED: i32 = 1;

/// Wakes the loop.
#[cfg(windows)]
static WAKE: OnceLock<Wake> = OnceLock::new();

/// Whether the chat is over, the agent stopped.
#[cfg(windows)]
static FINISHED: Mutex<bool> = Mutex::new(false);

/// Signaled once [`FINISHED`] is set.
#[cfg(windows)]
static ENDED: Condvar = Condvar::new();

/// Installs the console event handler, once.
#[cfg(windows)]
pub(super) fn arm() {
	static ONCE: Once = Once::new();
	ONCE.call_once(|| {
		// SAFETY: adds a handler that stays valid for the process's life.
		if unsafe { SetConsoleCtrlHandler(Some(on_event), 1) } == 0 {
			tracing::warn!(error = %std::io::Error::last_os_error(), "cannot outlive the console closing");
		}
	});
}

/// What the handler wakes the loop with; the first call only.
#[cfg(windows)]
pub(super) fn watch(wake: Wake) {
	let _ = WAKE.set(wake);
}

/// The chat is over: a waiting handler may let Windows end the process.
#[cfg(windows)]
pub(super) fn finished() {
	*FINISHED.lock() = true;
	ENDED.notify_all();
}

/// The console closing, logoff or shutdown (on a thread of its own):
/// notes it, wakes the loop and holds the process until the chat is over
/// or [`QUIT_WAIT`] passed. Other events go to the next handler.
#[cfg(windows)]
unsafe extern "system" fn on_event(kind: u32) -> BOOL {
	if !matches!(kind, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
		return 0;
	}
	let _ = EXIT.compare_exchange(0, CLOSED, Ordering::AcqRel, Ordering::Acquire);
	if let Some(wake) = WAKE.get() {
		wake();
	}
	let deadline = Instant::now() + QUIT_WAIT;
	let mut finished = FINISHED.lock();
	while !*finished && !ENDED.wait_until(&mut finished, deadline).timed_out() {}
	1
}
