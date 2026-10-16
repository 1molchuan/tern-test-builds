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
//! let thumbs: Vec<_> = pool(Qos::User).install(|| paths.par_iter().map(decode).collect());
//! ```

use std::{
	io,
	thread::{self, JoinHandle, Scope, ScopedJoinHandle},
};

/// The scheduling class a thread runs in.
///
/// Pick by who waits: the frame, the user, or nobody.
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
			Self::Background => "background",
		}
	}
}

/// Puts the calling thread in `qos`.
///
/// For threads this crate did not start: the main thread (the macOS host
/// raises it to [`Qos::Interactive`]). [`Builder`] and [`pool`] threads set
/// their class themselves.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body sets the QoS class")
)]
pub fn set(qos: Qos) {
	#[cfg(target_os = "macos")]
	{
		use libc::qos_class_t::{
			QOS_CLASS_BACKGROUND, QOS_CLASS_USER_INITIATED, QOS_CLASS_USER_INTERACTIVE,
		};
		let class = match qos {
			Qos::Interactive => QOS_CLASS_USER_INTERACTIVE,
			Qos::User => QOS_CLASS_USER_INITIATED,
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
	static BACKGROUND: LazyLock<rayon::ThreadPool> = LazyLock::new(|| start(Qos::Background));
	match qos {
		Qos::Interactive => &INTERACTIVE,
		Qos::User => &USER,
		Qos::Background => &BACKGROUND,
	}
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
