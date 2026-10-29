//! Threads in an explicit quality-of-service class.
//!
//! macOS schedules a thread by its QoS class. One started without a class
//! runs in the default class, the one compilers run in: it may sit on an
//! efficiency core and, on a busy machine, wait tens of milliseconds for a
//! core. So every thread the workspace starts names its [`Qos`]:
//!
//! - [`Builder`]: a dedicated named thread, for long-lived loops and anything
//!   that blocks (sockets, pipes, child processes, channels, the network, locks
//!   held across I/O).
//! - [`pool`]: a shared rayon pool per class, for short CPU-bound jobs
//!   (decoding, highlighting, planning, filtering). A job that blocks holds a
//!   pool thread hostage and stalls every job queued behind it; give it a
//!   [`Builder`] thread instead.
//! - [`io`]: a shared tokio runtime per class, for I/O that would otherwise
//!   park a dedicated thread per socket, pipe or child process (a child's stdio
//!   and exit, a server's connections, timers).
//! - [`mod@process`]: shared async child reaping, queued stdin and byte-line
//!   readers.
//! - [`bounded`]: a helper program's output, waited for synchronously with a
//!   deadline and a size cap (late or flooding programs are killed and reaped).
//!
//! Whatever runs there hands results to the thread that owns the state (a
//! window's UI thread) through a channel and a [`Wake`].
//!
//! `clippy.toml` bans `std::thread::spawn` and its kin, so new threads come
//! through here. Elsewhere than macOS the class is a no-op.
//!
//! # Example
//!
//! ```ignore
//! use rayon::prelude::*;
//! use stencil_thread::{Builder, Qos, pool};
//!
//! let reader = Builder::new("pty-reader", Qos::User).spawn(move || drain(pty))?;
//! pool(Qos::Background).spawn(move || index(root));
//! io(Qos::User).spawn(async move { relay(child.stdout, &tx, &wake).await });
//! let thumbs: Vec<_> = pool(Qos::User).install(|| paths.par_iter().map(decode).collect());
//! ```

use std::{
	io,
	sync::Arc,
	thread::{self, JoinHandle, Scope, ScopedJoinHandle},
};

#[cfg(not(target_arch = "wasm32"))]
pub mod bounded;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;

/// Wakes the thread that owns a worker's results, from any thread.
///
/// The worker queues what it has (a channel, shared state), then calls
/// [`Wake::wake`], and the owner drains on its own thread soon after (for a
/// window, its `Doc::refresh` on the UI thread).
///
/// Several wakes may end in one drain, so the owner takes everything queued
/// rather than one item per wake. A worker producing in bursts wakes once
/// per batch, not per item.
///
/// A field that may have nobody to wake yet is a `Wake` defaulting to
/// [`Wake::Noop`], not an `Option<Wake>`; one shared with workers before its
/// owner exists is a [`Later`].
///
/// # Example
///
/// ```ignore
/// let (tx, woken) = flume::bounded(1);
/// worker.set_wake(Wake::Channel(tx));
/// while woken.recv().is_ok() {
/// 	worker.drain();
/// }
/// ```
#[derive(Clone, Default)]
pub enum Wake {
	/// Wakes nobody: the owner polls on its own schedule (tests, one-shot
	/// tools, a worker started before its owner exists).
	#[default]
	Noop,
	/// Sends `()` on a channel the owner waits on (headless sessions, worker
	/// loops). A full bounded channel already holds a pending wake, so
	/// `flume::bounded(1)` coalesces wakes; a closed one is ignored.
	Channel(flume::Sender<()>),
	/// Calls a function: a window's event-loop proxy, or a wake composed from
	/// others (marking which source has news before waking the owner).
	Fn(Arc<dyn Fn() + Send + Sync>),
	/// Wakes whatever its [`Later`] is set to, once it is.
	Later(Later),
}

impl Wake {
	/// A wake that calls `f`.
	pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
		Self::Fn(Arc::new(f))
	}

	/// Wakes the owner.
	pub fn wake(&self) {
		match self {
			Self::Noop => {},
			Self::Channel(tx) => {
				let _ = tx.try_send(());
			},
			Self::Fn(f) => f(),
			Self::Later(later) => later.wake(),
		}
	}
}

/// A [`Wake`] target set after workers were handed the wake.
///
/// A worker started before its window exists wakes [`Wake::Later`], and the
/// window sets the target once it has one. A wake before that is held, and
/// [`Later::set`] delivers it. Clones share the target.
#[derive(Clone, Default)]
pub struct Later(Arc<parking_lot::Mutex<Slot>>);

/// Where a [`Later`] stands.
enum Slot {
	/// Not set yet; `true` once something woke it meanwhile.
	Unset(bool),
	/// Set to this wake.
	Set(Wake),
}

impl Default for Slot {
	fn default() -> Self {
		Self::Unset(false)
	}
}

impl Later {
	/// Routes wakes to `target` from now on, waking it at once when a wake
	/// arrived before.
	pub fn set(&self, target: Wake) {
		let missed = matches!(
			std::mem::replace(&mut *self.0.lock(), Slot::Set(target.clone())),
			Slot::Unset(true)
		);
		if missed {
			target.wake();
		}
	}

	/// Wakes the target, or remembers the wake until [`Self::set`].
	fn wake(&self) {
		let target = match &mut *self.0.lock() {
			Slot::Unset(missed) => {
				*missed = true;
				return;
			},
			Slot::Set(target) => target.clone(),
		};
		target.wake();
	}
}

/// The scheduling class a thread runs in.
///
/// Pick by who waits: the frame, the user, a user watching its progress, or
/// nobody.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Qos {
	/// The thread drawing frames, and work a frame waits on (planning a
	/// canvas while the main thread blocks for it). macOS gives an app's main
	/// thread this class only when Launch Services starts it; started from a
	/// shell, it must ask ([`set`]).
	Interactive,
	/// Work a user is waiting on: a pseudoterminal's output, typed keys, a
	/// search, diff, file or request they started, the loops carrying any of
	/// those to a window.
	User,
	/// Work a user watches progress through but does not wait on: a
	/// download, unpacking or rebuilding an update with its progress shown.
	/// macOS throttles its disk I/O lightly and, unlike [`Qos::Background`],
	/// keeps it running on a busy machine.
	Utility,
	/// Work nobody waits on: indexing, watching for changes that are not
	/// shown at once, prefetching, update checks, telemetry, flushing logs,
	/// reaping children. macOS also throttles its disk and network I/O.
	Background,
}

#[cfg(not(target_arch = "wasm32"))]
impl Qos {
	const fn name(self) -> &'static str {
		match self {
			Self::Interactive => "interactive",
			Self::User => "user",
			Self::Utility => "utility",
			Self::Background => "background",
		}
	}
}

/// Puts the calling thread in `qos`.
///
/// For threads this crate did not start: the main thread (the macOS host
/// raises it to [`Qos::Interactive`]). [`Builder`] and [`pool`] threads set
/// their class themselves; a dedicated thread may also call it to do a
/// stretch of work in another class and then return to its own.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body sets the QoS class")
)]
pub fn set(qos: Qos) {
	#[cfg(target_os = "macos")]
	{
		use libc::qos_class_t::{
			QOS_CLASS_BACKGROUND, QOS_CLASS_USER_INITIATED, QOS_CLASS_USER_INTERACTIVE,
			QOS_CLASS_UTILITY,
		};
		let class = match qos {
			Qos::Interactive => QOS_CLASS_USER_INTERACTIVE,
			Qos::User => QOS_CLASS_USER_INITIATED,
			Qos::Utility => QOS_CLASS_UTILITY,
			Qos::Background => QOS_CLASS_BACKGROUND,
		};
		// SAFETY: sets the calling thread's own class; no pointers.
		let status = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
		if status != 0 {
			tracing::debug!(status, ?qos, "cannot set the thread's QoS class");
		}
	}
	#[cfg(not(target_os = "macos"))]
	let _ = qos;
}

/// A dedicated named thread in a [`Qos`] class; `std::thread::Builder` with
/// a mandatory name and class.
#[derive(Debug)]
pub struct Builder {
	inner: thread::Builder,
	qos:   Qos,
}

impl Builder {
	/// A thread named `name` (shown by debuggers, profilers and traces)
	/// running in `qos`.
	pub fn new(name: impl Into<String>, qos: Qos) -> Self {
		Self { inner: thread::Builder::new().name(name.into()), qos }
	}

	/// Gives the thread a stack of `bytes` instead of the platform default.
	pub fn stack_size(self, bytes: usize) -> Self {
		Self { inner: self.inner.stack_size(bytes), ..self }
	}

	/// Starts the thread running `f`.
	///
	/// # Errors
	///
	/// The OS refused to create the thread (out of memory or thread slots).
	#[expect(clippy::disallowed_methods, reason = "the one place dedicated threads start")]
	pub fn spawn<F, T>(self, f: F) -> io::Result<JoinHandle<T>>
	where
		F: FnOnce() -> T + Send + 'static,
		T: Send + 'static,
	{
		let qos = self.qos;
		self.inner.spawn(move || {
			set(qos);
			f()
		})
	}

	/// Starts the thread running `f` inside `scope`, so it may borrow from
	/// the caller (see [`std::thread::scope`]).
	///
	/// # Errors
	///
	/// The OS refused to create the thread (out of memory or thread slots).
	#[expect(clippy::disallowed_methods, reason = "the one place dedicated threads start")]
	pub fn spawn_scoped<'scope, 'env, F, T>(
		self,
		scope: &'scope Scope<'scope, 'env>,
		f: F,
	) -> io::Result<ScopedJoinHandle<'scope, T>>
	where
		F: FnOnce() -> T + Send + 'scope,
		T: Send + 'scope,
	{
		let qos = self.qos;
		self.inner.spawn_scoped(scope, move || {
			set(qos);
			f()
		})
	}
}

/// The shared pool of `qos`, started on first use with a thread per core
/// (`RAYON_NUM_THREADS` overrides), threads named `stencil-<class>-N`.
///
/// For short CPU-bound jobs: `pool(q).spawn(job)` runs one in the
/// background, `pool(q).scope(..)` / `pool(q).join(..)` fork and wait, and
/// `pool(q).install(..)` runs rayon's parallel iterators on this pool instead
/// of rayon's global one. A job that panics is logged and the pool carries
/// on; the scope, join or install waiting on it re-raises the panic.
///
/// # Panics
///
/// The OS refused to start the pool's first thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn pool(qos: Qos) -> &'static rayon::ThreadPool {
	use std::sync::LazyLock;

	static INTERACTIVE: LazyLock<rayon::ThreadPool> = LazyLock::new(|| start(Qos::Interactive));
	static USER: LazyLock<rayon::ThreadPool> = LazyLock::new(|| start(Qos::User));
	static UTILITY: LazyLock<rayon::ThreadPool> = LazyLock::new(|| start(Qos::Utility));
	static BACKGROUND: LazyLock<rayon::ThreadPool> = LazyLock::new(|| start(Qos::Background));
	match qos {
		Qos::Interactive => &INTERACTIVE,
		Qos::User => &USER,
		Qos::Utility => &UTILITY,
		Qos::Background => &BACKGROUND,
	}
}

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
/// [`pool`]. Results reach their owner through a channel and a [`Wake`].
///
/// # Panics
///
/// The OS refused to start the runtime or its driving thread.
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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

/// Builds the pool [`pool`] returns for `qos`.
#[cfg(not(target_arch = "wasm32"))]
fn start(qos: Qos) -> rayon::ThreadPool {
	#[expect(clippy::disallowed_methods, reason = "the one place pools start")]
	let builder = rayon::ThreadPoolBuilder::new();
	builder
		.thread_name(move |i| format!("stencil-{}-{i}", qos.name()))
		.start_handler(move |_| set(qos))
		.panic_handler(move |payload| {
			let message = payload
				.downcast_ref::<&str>()
				.copied()
				.or_else(|| payload.downcast_ref::<String>().map(String::as_str))
				.unwrap_or("non-string payload");
			tracing::error!(pool = qos.name(), message, "pool job panicked");
		})
		.build()
		.unwrap_or_else(|e| panic!("cannot start the {} pool: {e}", qos.name()))
}
