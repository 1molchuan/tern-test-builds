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
//!
//! Kept apart from `stencil-thread` so the UI toolkit's threads do not pull in
//! tokio.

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
/// The OS refused to start the runtime or its driving thread.
pub fn io(qos: Qos) -> &'static tokio::runtime::Handle {
	use std::sync::LazyLock;

	static INTERACTIVE: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive(Qos::Interactive));
	static USER: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive(Qos::User));
	static UTILITY: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive(Qos::Utility));
	static BACKGROUND: LazyLock<tokio::runtime::Handle> = LazyLock::new(|| drive(Qos::Background));
	match qos {
		Qos::Interactive => &INTERACTIVE,
		Qos::User => &USER,
		Qos::Utility => &UTILITY,
		Qos::Background => &BACKGROUND,
	}
}

/// Builds the runtime [`io`] returns for `qos` and starts the thread that
/// drives it for the life of the process.
fn drive(qos: Qos) -> tokio::runtime::Handle {
	let name = format!("stencil-io-{}", qos.name());
	let runtime = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.thread_name(format!("{name}-blocking"))
		.on_thread_start(move || set(qos))
		.build()
		.unwrap_or_else(|e| panic!("cannot start the {} I/O runtime: {e}", qos.name()));
	let handle = runtime.handle().clone();
	Builder::new(name, qos)
		.spawn(move || runtime.block_on(std::future::pending::<()>()))
		.unwrap_or_else(|e| panic!("cannot start the {} I/O thread: {e}", qos.name()));
	handle
}
