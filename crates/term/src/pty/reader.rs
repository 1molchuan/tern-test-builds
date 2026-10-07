//! A local terminal's reader thread: it drains the pseudoterminal into the
//! terminal's queue, so reading overlaps parsing.
//!
//! macOS hands the master at most 1 KiB per read however much the program
//! wrote, so a thread that woke its consumer per read would wake it per KiB,
//! and every syscall per KiB caps the stream. The master is non-blocking
//! (writes wait for room in `pty::Waiting`): after `poll` reports output the
//! thread reads until the pseudoterminal runs dry, up to [`BATCH`], one
//! syscall per KiB. An interactive trickle is queued at once. A stream that
//! filled the kernel queue ([`SATURATED`]) gets [`REFILL_RETRIES`]
//! immediate reads to ride out the writer's refill gaps, then waits in
//! `poll` for the next refill ([`BRIDGE_MS`]), within [`BATCH_BUDGET`] of
//! the batch's first read: a sleeping wait takes neither the CPU nor the
//! tty's lock, which the writer needs to refill, and full batches cost the
//! consumer one turn per 64 KiB. The batch is queued with one lock and the
//! consumer woken once, and only when it has not been woken for output it
//! has yet to take.
//!
//! The queue is bounded: while it holds [`QUEUE_CAP`] bytes the thread reads
//! nothing until the consumer takes them ([`Reader::taken`]), so a program
//! that writes faster than its terminal parses (`yes`) blocks on the kernel
//! queue instead of growing memory.
//!
//! On Unix the thread polls the pseudoterminal together with a stop pipe, so
//! [`Reader::stop`] ends it between batches with everything it read queued:
//! what the program writes afterwards stays in the kernel queue for whoever
//! reads next ([`Reader::resume`], or another image after `exec`). A
//! `ConPTY` pipe cannot be polled; there the thread blocks in its reads.

#[cfg(windows)]
use std::io::Read;
#[cfg(unix)]
use std::{
	fs::File,
	io::{PipeReader, PipeWriter, Read as _},
	os::fd::{AsRawFd as _, BorrowedFd, RawFd},
};
use std::{
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread::{self, JoinHandle},
};

use parking_lot::{Condvar, Mutex};

/// Most bytes gathered into one batch.
pub(super) const BATCH: usize = 64 * 1024;
/// Bytes gathered that mark the program as streaming: a full kernel queue
/// on macOS, so the writer is waiting for room.
#[cfg(unix)]
const SATURATED: usize = 1024;
/// Immediate reads a streaming batch gets each time the pseudoterminal
/// runs dry, before it waits in `poll`: the writer refills the kernel queue
/// within microseconds, and a failed read is cheaper than a sleep and a
/// wakeup, which on a busy machine may come late enough to stall the
/// writer. Measured with a window drawing the stream: 64 drains `cat`
/// steadiest (median 222 MB/s, worst 210), against 8 (135, worst 58), 16
/// and 32.
#[cfg(unix)]
const REFILL_RETRIES: usize = 64;
/// The longest a streaming batch waits in `poll` for one refill before it
/// is queued: the writer paused.
#[cfg(unix)]
const BRIDGE_MS: libc::c_int = 1;
/// The longest a streaming batch gathers: well under a frame, so batching
/// never shows.
#[cfg(unix)]
const BATCH_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);
/// The most a terminal's queue holds before its reader stops reading.
///
/// 1 MiB is 16 batches. A consumer parsing faster than the program writes
/// never reaches it, and one that takes the queue once per frame still
/// passes over 100 MB/s at 120 Hz, about what the parser does; beyond that
/// the program is held back by the kernel queue, and a runaway program
/// costs each terminal at most this plus one batch. A consumer here may be
/// a UI or daemon loop busy elsewhere for a few milliseconds.
pub(super) const QUEUE_CAP: usize = 1 << 20;

/// Where the thread reads from: a duplicate of the master on Unix, the
/// `ConPTY` output pipe on Windows.
#[cfg(unix)]
pub(super) type Source = File;
/// Where the thread reads from: a duplicate of the master on Unix, the
/// `ConPTY` output pipe on Windows.
#[cfg(windows)]
pub(super) type Source = Box<dyn Read + Send>;

/// What the terminal wakes its consumer with.
pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// What a terminal and its reader thread share.
struct Shared {
	/// The terminal's output queue (`Terminal::inbox`).
	queue:     Arc<Mutex<Vec<u8>>>,
	/// Signaled when the consumer takes the queue, or the thread must stop.
	taken:     Condvar,
	/// The thread must stop (set under the queue's lock).
	stopping:  AtomicBool,
	/// The consumer was woken for output it has not taken yet.
	woken:     AtomicBool,
	/// The thread holds bytes of a batch it has yet to queue (cleared under
	/// the queue's lock as it queues them, so a consumer that sees it set
	/// under that lock is sure to be woken for them).
	gathering: AtomicBool,
	/// The pseudoterminal reached its end: the thread is done for good.
	closed:    AtomicBool,
}

impl Shared {
	/// Waits while the queue is full; false when the thread must stop.
	fn room(&self) -> bool {
		let mut queue = self.queue.lock();
		while queue.len() >= QUEUE_CAP && !self.stopping.load(Ordering::Relaxed) {
			self.taken.wait(&mut queue);
		}
		!self.stopping.load(Ordering::Relaxed)
	}

	/// Queues a batch, waking the consumer unless it is still to take
	/// output it was woken for; `gathered` when the thread read it, which
	/// ends the batch it was [gathering](Shared::gathering).
	fn push(&self, batch: &[u8], gathered: bool, wake: &dyn Fn()) {
		let _span = tracing::trace_span!("pty_read", bytes = batch.len()).entered();
		{
			let mut queue = self.queue.lock();
			queue.extend_from_slice(batch);
			if gathered {
				self.gathering.store(false, Ordering::Relaxed);
			}
		}
		if !self.woken.swap(true, Ordering::AcqRel) {
			wake();
		}
	}

	/// The pseudoterminal ended: says so and wakes the consumer, which
	/// learns it from [`Reader::closed`].
	fn close(&self, wake: &dyn Fn()) {
		self.closed.store(true, Ordering::Release);
		wake();
	}
}

/// A terminal's reader thread (see the [module docs](self)).
pub(super) struct Reader {
	/// What it shares with the thread.
	shared: Arc<Shared>,
	/// Wakes the consumer.
	wake:   Wake,
	/// The running thread, which hands its source back when it ends.
	thread: Option<JoinHandle<Source>>,
	/// The source while no thread runs ([`Reader::stop`]).
	#[cfg(unix)]
	idle:   Option<Source>,
	/// The stop pipe's write end: closing it ends the thread's poll.
	#[cfg(unix)]
	stop:   Option<PipeWriter>,
}

impl Reader {
	/// Starts reading `source` into `queue`, running `wake` when output
	/// arrives or the pseudoterminal closes.
	pub(super) fn start(
		source: Source,
		queue: Arc<Mutex<Vec<u8>>>,
		wake: Wake,
	) -> std::io::Result<Self> {
		let shared = Arc::new(Shared {
			queue,
			taken: Condvar::new(),
			stopping: AtomicBool::new(false),
			woken: AtomicBool::new(false),
			gathering: AtomicBool::new(false),
			closed: AtomicBool::new(false),
		});
		let mut reader = Self {
			shared,
			wake,
			thread: None,
			#[cfg(unix)]
			idle: None,
			#[cfg(unix)]
			stop: None,
		};
		reader.spawn(source)?;
		Ok(reader)
	}

	/// Starts the thread on `source`.
	fn spawn(&mut self, source: Source) -> std::io::Result<()> {
		let shared = Arc::clone(&self.shared);
		let wake = Arc::clone(&self.wake);
		#[cfg(unix)]
		let (stopped, stop) = std::io::pipe()?;
		let thread = thread::Builder::new()
			.name("term-pty-reader".into())
			.spawn(move || {
				let mut source = source;
				stencil_platform::thread::user_initiated();
				tracing::debug!("pty reader started");
				#[cfg(unix)]
				read_loop(&mut source, &stopped, &shared, &*wake);
				#[cfg(windows)]
				read_loop(&mut source, &shared, &*wake);
				source
			})
			.inspect_err(|e| tracing::warn!(error = %e, "cannot start pty reader"))?;
		self.thread = Some(thread);
		#[cfg(unix)]
		{
			self.stop = Some(stop);
		}
		Ok(())
	}

	/// The consumer takes the queue (`queue` is its locked contents): the
	/// next batch wakes it again, and a thread waiting for room goes on.
	pub(super) fn taken(&self, queue: &mut Vec<u8>) -> Vec<u8> {
		self.shared.woken.store(false, Ordering::Release);
		let bytes = std::mem::take(queue);
		if bytes.len() >= QUEUE_CAP {
			self.shared.taken.notify_one();
		}
		bytes
	}

	/// Whether more output is on its way to the consumer, whose locked
	/// queue is `queue`: it holds some, or the thread holds bytes of a
	/// batch it is still gathering, which it queues with a wake.
	pub(super) fn pending(&self, queue: &[u8]) -> bool {
		!queue.is_empty() || self.shared.gathering.load(Ordering::Relaxed)
	}

	/// Queues `bytes` as if the program had written them, waking the
	/// consumer: what the terminal itself shows in the program's place (a
	/// question it asks for `kitten ssh`) reaches the screen and its mirrors
	/// in order with the program's output.
	#[cfg(unix)]
	pub(super) fn inject(&self, bytes: &[u8]) {
		self.shared.push(bytes, false, &*self.wake);
	}

	/// The pseudoterminal reached its end (every process holding its
	/// other side closed it): nothing more will be read. Never on Windows,
	/// where the pseudoconsole stays open until the terminal drops.
	pub(super) fn closed(&self) -> bool {
		self.shared.closed.load(Ordering::Acquire)
	}

	/// Tells the thread to stop: at once while it waits, after the batch
	/// it is gathering otherwise.
	fn signal_stop(&mut self) {
		{
			let _queue = self.shared.queue.lock();
			self.shared.stopping.store(true, Ordering::Relaxed);
		}
		self.shared.taken.notify_all();
		#[cfg(unix)]
		drop(self.stop.take());
	}

	/// Stops the thread and waits for it: everything it read is queued,
	/// and what the program writes from now on stays in the
	/// pseudoterminal until [`Reader::resume`].
	#[cfg(unix)]
	pub(super) fn stop(&mut self) {
		let Some(thread) = self.thread.take() else {
			return;
		};
		self.signal_stop();
		if let Ok(source) = thread.join() {
			self.idle = Some(source);
		} else {
			tracing::warn!("pty reader panicked");
		}
	}

	/// Starts reading again after [`Reader::stop`]; nothing to do while
	/// the thread runs or once the pseudoterminal closed.
	///
	/// # Errors
	/// When the stop pipe or the thread cannot start: nothing reads the
	/// pseudoterminal any more.
	#[cfg(unix)]
	pub(super) fn resume(&mut self) -> std::io::Result<()> {
		if self.closed() {
			return Ok(());
		}
		let Some(source) = self.idle.take() else {
			return Ok(());
		};
		self.shared.stopping.store(false, Ordering::Relaxed);
		self.spawn(source)
	}
}

impl Drop for Reader {
	/// Ends the thread without waiting for it (the terminal is gone, its
	/// output with it).
	fn drop(&mut self) {
		self.signal_stop();
	}
}

/// Duplicates the master `fd` for a thread to own (closed on `exec`), so it
/// stays valid however long the thread outlives the terminal.
///
/// # Errors
/// When the descriptor cannot be duplicated.
#[cfg(unix)]
pub(super) fn duplicate(fd: RawFd) -> std::io::Result<File> {
	// SAFETY: `fd` is the terminal's open master, which outlives this call.
	let fd = unsafe { BorrowedFd::borrow_raw(fd) };
	Ok(File::from(fd.try_clone_to_owned()?))
}

/// Makes the master behind `file` non-blocking, for the reader's reads and
/// (it is one open file) the writer's writes, which `pty::Waiting` holds
/// until there is room.
///
/// # Errors
/// When the descriptor's flags cannot be read or set.
#[cfg(unix)]
pub(super) fn set_nonblocking(file: &File) -> std::io::Result<()> {
	let fd = file.as_raw_fd();
	// SAFETY: `fd` is open for the call; F_GETFL takes no argument.
	let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
	// SAFETY: as above; F_SETFL takes the new flags.
	if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
		return Err(std::io::Error::last_os_error());
	}
	Ok(())
}

/// The thread on Unix: waits for room in the queue and for output (or the
/// stop pipe), gathers a batch and queues it, until the pseudoterminal
/// closes or it is told to stop.
#[cfg(unix)]
fn read_loop(source: &mut File, stopped: &PipeReader, shared: &Shared, wake: &dyn Fn()) {
	let mut buf = vec![0; BATCH];
	let fd = source.as_raw_fd();
	let stop = stopped.as_raw_fd();
	loop {
		if !shared.room() {
			break;
		}
		let mut fds = [pollfd(fd), pollfd(stop)];
		// SAFETY: `fds` is a valid array of two pollfd structs that
		// outlives the call.
		if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
			let error = std::io::Error::last_os_error();
			if error.kind() == std::io::ErrorKind::Interrupted {
				continue;
			}
			tracing::warn!(error = %error, "pty reader cannot poll");
			shared.close(wake);
			break;
		}
		if fds[1].revents != 0 {
			break;
		}
		let (n, ended) = gather(source, &mut buf, &shared.gathering);
		if n > 0 {
			shared.push(&buf[..n], true, wake);
		}
		if ended {
			shared.close(wake);
			break;
		}
	}
	tracing::debug!("pty reader stopped");
}

/// Reads one batch into `buf` from the non-blocking `source` until it runs
/// dry (see the [module docs](self)), setting `gathering` once it holds
/// bytes. Returns the bytes read and whether the pseudoterminal ended.
#[cfg(unix)]
fn gather(source: &mut File, buf: &mut [u8], gathering: &AtomicBool) -> (usize, bool) {
	let started = std::time::Instant::now();
	let mut gathered = 0;
	let mut retries = 0;
	loop {
		match source.read(&mut buf[gathered..]) {
			Ok(0) => {
				tracing::debug!("pty reader reached end of output");
				return (gathered, true);
			},
			Ok(n) => {
				if gathered == 0 {
					gathering.store(true, Ordering::Relaxed);
				}
				gathered += n;
				retries = 0;
				if gathered == buf.len() {
					return (gathered, false);
				}
			},
			Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
				if gathered < SATURATED {
					return (gathered, false);
				}
				if retries < REFILL_RETRIES {
					retries += 1;
					continue;
				}
				if started.elapsed() >= BATCH_BUDGET {
					return (gathered, false);
				}
				let mut entry = pollfd(source.as_raw_fd());
				// SAFETY: `entry` is one valid pollfd that outlives the call.
				if unsafe { libc::poll(&raw mut entry, 1, BRIDGE_MS) } <= 0 {
					return (gathered, false);
				}
				retries = 0;
			},
			Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
			Err(e) => {
				// macOS reports a closed pseudoterminal as EIO.
				if e.raw_os_error() == Some(libc::EIO) {
					tracing::debug!(error = %e, "pty reader reached end of output");
				} else {
					tracing::warn!(error = %e, "pty reader exited after a read failure");
				}
				return (gathered, true);
			},
		}
	}
}

/// A poll entry waiting for input on `fd`.
#[cfg(unix)]
const fn pollfd(fd: RawFd) -> libc::pollfd {
	libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

/// The thread on Windows: waits for room in the queue, reads and queues
/// what the pipe has, until it closes or the terminal drops.
#[cfg(windows)]
fn read_loop(source: &mut Source, shared: &Shared, wake: &dyn Fn()) {
	let mut buf = vec![0; BATCH];
	while shared.room() {
		match source.read(&mut buf) {
			Ok(0) => {
				tracing::debug!("pty reader reached end of output");
				shared.close(wake);
				break;
			},
			Ok(n) => shared.push(&buf[..n], true, wake),
			Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
			Err(e) => {
				tracing::warn!(error = %e, "pty reader exited after a read failure");
				shared.close(wake);
				break;
			},
		}
	}
	tracing::debug!("pty reader stopped");
}
