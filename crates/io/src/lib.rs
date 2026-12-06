//! Async I/O in an explicit quality-of-service class, on top of
//! `stencil-thread`'s [`Qos`]:
//!
//! - [`io`]: a shared tokio runtime per class, for I/O that would otherwise
//!   park a dedicated thread per socket, pipe or child process (a child's stdio
//!   and exit, a server's connections, timers).
//! - [`mod@process`]: shared async child reaping, queued stdin and byte-line
//!   readers.
//! - [`bounded`]: a helper program's output, waited for synchronously with a
//!   deadline and a size cap (late or flooding programs are killed and reaped).
//! - [`unblock`]: blocking work awaited from a task, failing rather than
//!   panicking when the OS refuses its thread.
//!
//! Kept apart from `stencil-thread` so the UI toolkit's threads do not pull in
//! tokio.

use std::{io, sync::Arc, time::Duration};

use stencil_thread::{Builder, Qos, set};

pub mod bounded;
pub mod process;

/// The shared async I/O runtime of `qos`, started on first use.
///
/// One thread named `stencil-io-<class>` drives a tokio current-thread
/// runtime, and `spawn_blocking` work runs on tokio's blocking threads in
/// the same class.
///
/// For I/O that would otherwise park a dedicated [`Builder`] thread per
/// socket, pipe or child: `io(q).spawn(async { .. })` runs a task, and
/// `tokio::process::Command::spawn`, `tokio::net` and `tokio::time` need the
/// runtime's context (inside a task, or under `io(q).enter()`). Every task
/// shares the driving thread, so a task never blocks it: blocking calls
/// (files, sync libraries, locks held across I/O) go to
/// `tokio::task::spawn_blocking` or a [`Builder`] thread, CPU work to
/// [`stencil_thread::pool`]. Results reach their owner through a channel and a
/// [`stencil_thread::Wake`].
///
/// # Panics
///
/// The OS refused to start the runtime (its I/O driver). While it refuses
/// the driving thread, the first caller waits and asks again.
pub fn io(qos: Qos) -> &'static tokio::runtime::Handle {
	use std::sync::LazyLock;

	static INTERACTIVE: LazyLock<tokio::runtime::Handle> =
		LazyLock::new(|| drive("io", Qos::Interactive));
	static USER: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive("io", Qos::User));
	static UTILITY: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive("io", Qos::Utility));
	static BACKGROUND: LazyLock<tokio::runtime::Handle> =
		LazyLock::new(|| drive("io", Qos::Background));
	match qos {
		Qos::Interactive => &INTERACTIVE,
		Qos::User => &USER,
		Qos::Utility => &UTILITY,
		Qos::Background => &BACKGROUND,
	}
}

/// Runs an I/O future directly on the synchronous caller's thread. Only I/O
/// notifications and timers need a reactor thread; the future can borrow its
/// inputs, and no task or result channel is needed.
///
/// Use a private, shared reactor: a caller on *any* public runtime can block
/// its driver, and that must not stall this or another caller's deadlines.
/// Do not spawn tasks on the reactor from `operation`.
pub fn block_on<F: Future>(operation: F) -> F::Output {
	use std::sync::LazyLock;

	static REACTOR: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive("sync-io", Qos::User));
	let _entered = REACTOR.enter();
	// A nested caller's Tokio task budget isn't replenished by pollster.
	pollster::block_on(tokio::task::unconstrained(operation))
}

/// Runs blocking `work` on a new [`Builder`] thread named `name` in `qos`
/// and awaits what it returns.
///
/// For blocking work a task needs where a refused thread must fail only that
/// work: `tokio::task::spawn_blocking` panics when the OS refuses a thread
/// (out of memory or thread slots) and no blocking thread is idle. Each call
/// starts a thread, so keep it to work that is rare next to its cost (a name
/// lookup, loading keys). Dropping the future leaves the work running.
///
/// # Errors
///
/// The OS refused the thread, or `work` panicked.
pub async fn unblock<T: Send + 'static>(
	name: &str,
	qos: Qos,
	work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
	let (sender, receiver) = flume::bounded(1);
	Builder::new(name, qos).spawn(move || {
		// The caller stopped waiting when the receiver is gone.
		let _ = sender.send(work());
	})?;
	receiver
		.recv_async()
		.await
		.map_err(|_| io::Error::other(format!("{name} ended without an answer")))
}

/// Builds the runtime [`io`] returns for `qos` and starts the thread that
/// drives it for the life of the process, asking again (after a pause that
/// doubles up to a second) while the OS refuses that thread: nothing on the
/// runtime runs without it.
fn drive(service: &str, qos: Qos) -> tokio::runtime::Handle {
	let name = format!("stencil-{service}-{}", qos.name());
	let runtime = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.thread_name(format!("{name}-blocking"))
		.on_thread_start(move || set(qos))
		.build()
		.unwrap_or_else(|e| panic!("cannot start the {} I/O runtime: {e}", qos.name()));
	let handle = runtime.handle().clone();
	// Shared so that a refused thread's closure hands the runtime back.
	let runtime = Arc::new(runtime);
	const FIRST_PAUSE: Duration = Duration::from_millis(10);
	let mut pause = FIRST_PAUSE;
	loop {
		let driven = Arc::clone(&runtime);
		match Builder::new(name.as_str(), qos)
			.spawn(move || driven.block_on(std::future::pending::<()>()))
		{
			Ok(_) => return handle,
			Err(error) => {
				if pause == FIRST_PAUSE {
					tracing::error!(thread = name.as_str(), %error, "the OS refused an I/O thread; asking again");
				}
				std::thread::sleep(pause);
				pause = (pause * 2).min(Duration::from_secs(1));
			},
		}
	}
}
