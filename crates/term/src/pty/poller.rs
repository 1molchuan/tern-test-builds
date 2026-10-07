//! The one thread that watches every quiet pseudoterminal of the process
//! (Unix): a terminal whose reader thread parked ([`reader::IDLE`]) waits
//! here for output, which starts it a reader thread again
//! ([`Port::output_ready`]), and input a program had no room for waits here
//! for room ([`Port::flush`]). Ten thousand idle terminals cost this one
//! thread rather than ten thousand.
//!
//! It uses `poll`, which every Unix supports on a pseudoterminal's master;
//! the watched set is rebuilt for each wait, which costs a pass over it per
//! wakeup, and wakeups come only from terminals turning active.
//!
//! [`reader::IDLE`]: super::reader::IDLE

use std::{
	io::{PipeReader, PipeWriter, Read as _, Write as _},
	os::fd::AsRawFd as _,
	sync::{Arc, OnceLock},
	thread,
};

use parking_lot::Mutex;

use super::port::Port;

/// The process's poller, once started.
static POLLER: OnceLock<Poller> = OnceLock::new();

/// Serializes starting the poller, which may fail (and be tried again).
static START: Mutex<()> = Mutex::new(());

/// The pseudoterminals the poller thread watches, and how to wake it when
/// they change.
pub(super) struct Poller {
	/// What is watched, by port.
	watched: Mutex<Vec<Watch>>,
	/// The wake pipe's write end (non-blocking): a byte makes the thread
	/// read `watched` again.
	wake:    PipeWriter,
}

/// One port the poller watches, and for what.
struct Watch {
	/// The port.
	port:   Arc<Port>,
	/// For output: its reader thread parked.
	output: bool,
	/// For room: input waits.
	room:   bool,
}

/// The process's poller, started by the first call.
///
/// # Errors
/// When the wake pipe or the thread cannot be created; a later call tries
/// again.
pub(super) fn get() -> std::io::Result<&'static Poller> {
	if let Some(poller) = POLLER.get() {
		return Ok(poller);
	}
	let _start = START.lock();
	if let Some(poller) = POLLER.get() {
		return Ok(poller);
	}
	let (woken, wake) = std::io::pipe()?;
	super::reader::set_nonblocking(woken.as_raw_fd())?;
	super::reader::set_nonblocking(wake.as_raw_fd())?;
	thread::Builder::new()
		.name("term-pty-poller".into())
		.spawn(move || run(POLLER.wait(), &woken))?;
	Ok(POLLER.get_or_init(|| Poller { watched: Mutex::new(Vec::new()), wake }))
}

impl Poller {
	/// Watches `port` for output: its reader thread parked.
	pub(super) fn watch_output(&self, port: &Arc<Port>) {
		self.update(port, |watch| watch.output = true);
	}

	/// Stops watching `port` for output.
	pub(super) fn unwatch_output(&self, port: &Arc<Port>) {
		self.update(port, |watch| watch.output = false);
	}

	/// Watches `port` for room for the input it holds.
	pub(super) fn watch_room(&self, port: &Arc<Port>) {
		self.update(port, |watch| watch.room = true);
	}

	/// Stops watching `port` for room.
	pub(super) fn unwatch_room(&self, port: &Arc<Port>) {
		self.update(port, |watch| watch.room = false);
	}

	/// Changes what `port` is watched for with `change`, forgetting it once
	/// it is watched for nothing, and wakes the thread to watch accordingly.
	fn update(&self, port: &Arc<Port>, change: impl FnOnce(&mut Watch)) {
		{
			let mut watched = self.watched.lock();
			let at = watched
				.iter()
				.position(|w| Arc::ptr_eq(&w.port, port))
				.unwrap_or_else(|| {
					watched.push(Watch { port: Arc::clone(port), output: false, room: false });
					watched.len() - 1
				});
			change(&mut watched[at]);
			if !watched[at].output && !watched[at].room {
				watched.swap_remove(at);
			}
		}
		// A full pipe already holds a wakeup.
		let _ = (&self.wake).write(&[1]);
	}
}

/// The poller thread: waits for what [`Poller::watched`] names and hands
/// each port that became ready to it.
fn run(poller: &Poller, woken: &PipeReader) {
	stencil_platform::thread::user_initiated();
	tracing::debug!("pty poller started");
	let mut fds: Vec<libc::pollfd> = Vec::new();
	let mut ports: Vec<(Arc<Port>, bool, bool)> = Vec::new();
	loop {
		fds.clear();
		ports.clear();
		fds.push(super::reader::pollfd(woken.as_raw_fd()));
		for watch in poller.watched.lock().iter() {
			let mut events = 0;
			if watch.output {
				events |= libc::POLLIN;
			}
			if watch.room {
				events |= libc::POLLOUT;
			}
			fds.push(libc::pollfd { fd: watch.port.fd(), events, revents: 0 });
			ports.push((Arc::clone(&watch.port), watch.output, watch.room));
		}
		let count = libc::nfds_t::try_from(fds.len()).unwrap_or(libc::nfds_t::MAX);
		// SAFETY: `fds` holds `count` valid pollfd structs and outlives the
		// call; each descriptor stays open while `ports` holds its port.
		if unsafe { libc::poll(fds.as_mut_ptr(), count, -1) } < 0 {
			let error = std::io::Error::last_os_error();
			if error.kind() != std::io::ErrorKind::Interrupted {
				tracing::error!(error = %error, "pty poller cannot poll");
				thread::sleep(std::time::Duration::from_millis(100));
			}
			continue;
		}
		if fds[0].revents != 0 {
			let mut drain = [0; 64];
			while matches!((&*woken).read(&mut drain), Ok(n) if n > 0) {}
		}
		for (fd, (port, output, room)) in fds[1..].iter().zip(&ports) {
			if *output && fd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
				port.output_ready(poller);
			}
			if *room && fd.revents & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0 {
				port.flush(poller);
			}
		}
	}
}
