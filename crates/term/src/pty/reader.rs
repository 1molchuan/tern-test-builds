//! A local terminal's output queue and the thread filling it: it drains the
//! pseudoterminal into the queue, so reading overlaps parsing.
//!
//! macOS hands the master at most 1 KiB per read however much the program
//! wrote, so a thread that woke its consumer per read would wake it per KiB,
//! and every syscall per KiB caps the stream. The master is non-blocking
//! (input that finds no room waits in `port::Port`): after `poll` reports
//! output the thread reads until the pseudoterminal runs dry, up to
//! [`BATCH`], one syscall per KiB. An interactive trickle is queued at once.
//! A stream that filled the kernel queue ([`SATURATED`]) gets
//! [`REFILL_RETRIES`] immediate reads to ride out the writer's refill gaps,
//! then waits in `poll` for the next refill ([`BRIDGE_MS`]), within
//! [`BATCH_BUDGET`] of the batch's first read: a sleeping wait takes neither
//! the CPU nor the tty's lock, which the writer needs to refill, and full
//! batches cost the consumer one turn per 64 KiB. The batch is queued with
//! one lock and the consumer woken once, and only when it has not been woken
//! for output it has yet to take.
//!
//! The queue is bounded: while it holds [`QUEUE_CAP`] bytes the thread reads
//! nothing until the consumer takes them ([`Shared::taken`]), so a program
//! that writes faster than its terminal parses (`yes`) blocks on the kernel
//! queue instead of growing memory.
//!
//! On Unix a thread reads only while output flows ([`read_loop`]): it polls
//! the pseudoterminal together with a stop pipe, so a stop ends it between
//! batches with everything it read queued, and after [`IDLE`] without output
//! it hands the pseudoterminal back to the shared poller (`poller`) and ends,
//! so a quiet terminal holds no thread. A `ConPTY` pipe cannot be polled;
//! there the thread ([`Reader`]) blocks in its reads for the terminal's life.

#[cfg(windows)]
use std::io::Read;
use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};
#[cfg(windows)]
use std::thread;
#[cfg(unix)]
use std::{
	fs::File,
	io::{PipeReader, Read as _},
	os::fd::{AsRawFd as _, RawFd},
	time::{Duration, Instant},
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
const BATCH_BUDGET: Duration = Duration::from_millis(3);
/// How long a reader thread waits for more output before it parks the
/// pseudoterminal with the poller and ends: a program that prints every few
/// seconds costs one thread start per burst, a quiet one no thread at all.
#[cfg(unix)]
pub(super) const IDLE: Duration = Duration::from_secs(2);
/// The most a terminal's queue holds before its reader stops reading.
///
/// 1 MiB is 16 batches. A consumer parsing faster than the program writes
/// never reaches it, and one that takes the queue once per frame still
/// passes over 100 MB/s at 120 Hz, about what the parser does; beyond that
/// the program is held back by the kernel queue, and a runaway program
/// costs each terminal at most this plus one batch. A consumer here may be
/// a UI or daemon loop busy elsewhere for a few milliseconds.
pub(super) const QUEUE_CAP: usize = 1 << 20;

/// What the terminal wakes its consumer with.
pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// A terminal's output queue as the thread filling it and the consumer
/// taking it share it.
pub(super) struct Shared {
	/// The terminal's output queue (`Terminal::inbox`).
	queue:     Arc<Mutex<Vec<u8>>>,
	/// Wakes the consumer.
	wake:      Wake,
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
	/// The pseudoterminal reached its end: nothing more will be read.
	closed:    AtomicBool,
}

impl Shared {
	/// A queue filling `queue` and running `wake` for its consumer.
	pub(super) fn new(queue: Arc<Mutex<Vec<u8>>>, wake: Wake) -> Self {
		Self {
			queue,
			wake,
			taken: Condvar::new(),
			stopping: AtomicBool::new(false),
			woken: AtomicBool::new(false),
			gathering: AtomicBool::new(false),
			closed: AtomicBool::new(false),
		}
	}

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
	fn push(&self, batch: &[u8], gathered: bool) {
		let _span = tracing::trace_span!("pty_read", bytes = batch.len()).entered();
		{
			let mut queue = self.queue.lock();
			queue.extend_from_slice(batch);
			if gathered {
				self.gathering.store(false, Ordering::Relaxed);
			}
		}
		if !self.woken.swap(true, Ordering::AcqRel) {
			(self.wake)();
		}
	}

	/// The pseudoterminal ended: says so and wakes the consumer, which
	/// learns it from [`Shared::closed`].
	pub(super) fn close(&self) {
		self.closed.store(true, Ordering::Release);
		(self.wake)();
	}

	/// Tells the thread to stop: at once while it waits for room, after the
	/// batch it is gathering otherwise.
	pub(super) fn halt(&self) {
		{
			let _queue = self.queue.lock();
			self.stopping.store(true, Ordering::Relaxed);
		}
		self.taken.notify_all();
	}

	/// Lets a thread read again after [`Shared::halt`].
	#[cfg(unix)]
	pub(super) fn go(&self) {
		self.stopping.store(false, Ordering::Relaxed);
	}

	/// Whether a thread must stop.
	#[cfg(unix)]
	pub(super) fn stopping(&self) -> bool {
		self.stopping.load(Ordering::Relaxed)
	}

	/// The consumer takes the queue (`queue` is its locked contents): the
	/// next batch wakes it again, and a thread waiting for room goes on.
	pub(super) fn taken(&self, queue: &mut Vec<u8>) -> Vec<u8> {
		self.woken.store(false, Ordering::Release);
		let bytes = std::mem::take(queue);
		if bytes.len() >= QUEUE_CAP {
			self.taken.notify_one();
		}
		bytes
	}

	/// Whether more output is on its way to the consumer, whose locked
	/// queue is `queue`: it holds some, or the thread holds bytes of a
	/// batch it is still gathering, which it queues with a wake.
	pub(super) fn pending(&self, queue: &[u8]) -> bool {
		!queue.is_empty() || self.gathering.load(Ordering::Relaxed)
	}

	/// Queues `bytes` as if the program had written them, waking the
	/// consumer: what the terminal itself shows in the program's place (a
	/// question it asks for `kitten ssh`) reaches the screen and its mirrors
	/// in order with the program's output.
	#[cfg(unix)]
	pub(super) fn inject(&self, bytes: &[u8]) {
		self.push(bytes, false);
	}

	/// The pseudoterminal reached its end (every process holding its
	/// other side closed it): nothing more will be read. Never on Windows,
	/// where the pseudoconsole stays open until the terminal drops.
	pub(super) fn closed(&self) -> bool {
		self.closed.load(Ordering::Acquire)
	}
}

/// Where the Windows thread reads from: the `ConPTY` output pipe.
#[cfg(windows)]
pub(super) type Source = Box<dyn Read + Send>;

/// A `ConPTY` terminal's reader thread (see the [module docs](self)).
#[cfg(windows)]
pub(super) struct Reader {
	/// What it shares with the thread.
	shared: Arc<Shared>,
}

#[cfg(windows)]
impl Reader {
	/// Starts reading `source` into `queue`, running `wake` when output
	/// arrives or the pipe closes.
	pub(super) fn start(
		source: Source,
		queue: Arc<Mutex<Vec<u8>>>,
		wake: Wake,
	) -> std::io::Result<Self> {
		let shared = Arc::new(Shared::new(queue, wake));
		let thread_shared = Arc::clone(&shared);
		thread::Builder::new()
			.name("term-pty-reader".into())
			.spawn(move || {
				let mut source = source;
				stencil_platform::thread::user_initiated();
				tracing::debug!("pty reader started");
				read_pipe(&mut source, &thread_shared);
			})
			.inspect_err(|e| tracing::warn!(error = %e, "cannot start pty reader"))?;
		Ok(Self { shared })
	}

	/// The queue the thread fills.
	pub(super) fn shared(&self) -> &Shared {
		&self.shared
	}
}

#[cfg(windows)]
impl Drop for Reader {
	/// Ends the thread without waiting for it (the terminal is gone, its
	/// output with it).
	fn drop(&mut self) {
		self.shared.halt();
	}
}

/// A Unix reader thread (see the [module docs](self)): waits for room in
/// the queue and for output (or the stop pipe), gathers a batch and queues
/// it, until the pseudoterminal closes, it is told to stop, or [`IDLE`]
/// passes without output and `park` hands the pseudoterminal on (true; false
/// when it must read on, or stop).
#[cfg(unix)]
pub(super) fn read_loop(
	source: &File,
	stopped: &PipeReader,
	shared: &Shared,
	mut park: impl FnMut() -> bool,
) {
	stencil_platform::thread::user_initiated();
	tracing::debug!("pty reader started");
	let mut buf = vec![0; BATCH];
	let fd = source.as_raw_fd();
	let stop = stopped.as_raw_fd();
	let mut last = Instant::now();
	loop {
		if !shared.room() {
			break;
		}
		let left = IDLE.saturating_sub(last.elapsed());
		// Rounded up, so a wait never ends just short of `IDLE`.
		let timeout =
			libc::c_int::try_from(left.as_micros().div_ceil(1000)).unwrap_or(libc::c_int::MAX);
		let mut fds = [pollfd(fd), pollfd(stop)];
		// SAFETY: `fds` is a valid array of two pollfd structs that
		// outlives the call.
		let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
		if ready < 0 {
			let error = std::io::Error::last_os_error();
			if error.kind() == std::io::ErrorKind::Interrupted {
				continue;
			}
			tracing::warn!(error = %error, "pty reader cannot poll");
			shared.close();
			break;
		}
		if fds[1].revents != 0 {
			break;
		}
		if ready == 0 {
			if last.elapsed() >= IDLE {
				if park() {
					tracing::trace!("pty reader parked");
					return;
				}
				// Reads on (or finds it must stop): another full wait first.
				last = Instant::now();
			}
			continue;
		}
		let (n, ended) = gather(source, &mut buf, &shared.gathering);
		if n > 0 {
			shared.push(&buf[..n], true);
			last = Instant::now();
		}
		if ended {
			shared.close();
			break;
		}
	}
	tracing::debug!("pty reader stopped");
}

/// Reads one batch into `buf` from the non-blocking `source` until it runs
/// dry (see the [module docs](self)), setting `gathering` once it holds
/// bytes. Returns the bytes read and whether the pseudoterminal ended.
#[cfg(unix)]
fn gather(mut source: &File, buf: &mut [u8], gathering: &AtomicBool) -> (usize, bool) {
	let started = Instant::now();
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

/// Makes `fd` non-blocking: a pseudoterminal's master, for the reader's
/// reads and the input written to it, which waits in the poller instead.
///
/// # Errors
/// When the descriptor's flags cannot be read or set.
#[cfg(unix)]
pub(super) fn set_nonblocking(fd: RawFd) -> std::io::Result<()> {
	// SAFETY: `fd` is open for the call; F_GETFL takes no argument.
	let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
	// SAFETY: as above; F_SETFL takes the new flags.
	if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
		return Err(std::io::Error::last_os_error());
	}
	Ok(())
}

/// A poll entry waiting for input on `fd`.
#[cfg(unix)]
pub(super) const fn pollfd(fd: RawFd) -> libc::pollfd {
	libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

/// The Windows thread: waits for room in the queue, reads and queues what
/// the pipe has, until it closes or the terminal drops.
#[cfg(windows)]
fn read_pipe(source: &mut Source, shared: &Shared) {
	let mut buf = vec![0; BATCH];
	while shared.room() {
		match source.read(&mut buf) {
			Ok(0) => {
				tracing::debug!("pty reader reached end of output");
				shared.close();
				break;
			},
			Ok(n) => shared.push(&buf[..n], true),
			Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
			Err(e) => {
				tracing::warn!(error = %e, "pty reader exited after a read failure");
				shared.close();
				break;
			},
		}
	}
	tracing::debug!("pty reader stopped");
}
