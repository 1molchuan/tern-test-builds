//! Sleeping to a deadline that the system keeps.

use std::time::Instant;

/// Sleeps until `deadline`, for threads that present something at a set time
/// (a video's next frame). Never returns early.
///
/// Other waits with a timeout (a channel's `recv_timeout`) end late:
///
/// - On Windows by up to 16 ms, the period of its ordinary timer: as long as a
///   frame at 60 fps. `thread::sleep` asks for a finer one.
/// - On macOS by up to 128 ms, `thread::sleep` too, once the keyboard and
///   pointer have been idle for a while: whoever watches a video, or works on
///   the machine from another one. The system then batches wakeups. Neither the
///   thread's class nor an `NSActivity` lifts that; the timer has to ask.
///
/// Late wakeups save power, so a thread no one watches must not sleep here.
pub fn sleep_until(deadline: Instant) {
	loop {
		let left = deadline.saturating_duration_since(Instant::now());
		if left.is_zero() {
			return;
		}
		#[cfg(target_vendor = "apple")]
		if critical::sleep(left).is_ok() {
			continue;
		}
		std::thread::sleep(left);
	}
}

#[cfg(target_vendor = "apple")]
mod critical {
	use std::{
		io,
		os::fd::{AsRawFd, FromRawFd, OwnedFd},
		ptr,
		time::Duration,
	};

	thread_local! {
		/// The thread's queue for its one timer; `None` when out of descriptors.
		static QUEUE: Option<OwnedFd> = queue();
	}

	fn queue() -> Option<OwnedFd> {
		// SAFETY: no arguments; the result is checked below.
		let fd = unsafe { libc::kqueue() };
		// SAFETY: a descriptor just opened, which nothing else owns.
		(fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
	}

	/// Waits for a one-shot `NOTE_CRITICAL` timer, which is never batched. A
	/// signal may end the wait early.
	pub fn sleep(left: Duration) -> io::Result<()> {
		QUEUE.with(|queue| {
			let queue = queue.as_ref().ok_or(io::ErrorKind::Unsupported)?;
			let timer = libc::kevent {
				ident:  1,
				filter: libc::EVFILT_TIMER,
				flags:  libc::EV_ADD | libc::EV_ONESHOT,
				fflags: libc::NOTE_NSECONDS | libc::NOTE_CRITICAL,
				data:   isize::try_from(left.as_nanos()).unwrap_or(isize::MAX),
				udata:  ptr::null_mut(),
			};
			let mut fired = timer;
			// SAFETY: one change to read and room for one event, both alive for
			// the call; a null timeout waits for the timer.
			let count = unsafe {
				libc::kevent(queue.as_raw_fd(), &raw const timer, 1, &raw mut fired, 1, ptr::null())
			};
			if count >= 0 {
				return if fired.flags & libc::EV_ERROR == 0 {
					Ok(())
				} else {
					Err(io::Error::from_raw_os_error(fired.data as i32))
				};
			}
			let error = io::Error::last_os_error();
			if error.kind() == io::ErrorKind::Interrupted {
				Ok(())
			} else {
				Err(error)
			}
		})
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;

	#[test]
	fn wakes_at_the_deadline() {
		let mut late: Vec<Duration> = (0..15)
			.map(|_| {
				let deadline = Instant::now() + Duration::from_millis(16);
				sleep_until(deadline);
				Instant::now()
					.checked_duration_since(deadline)
					.expect("woke before the deadline")
			})
			.collect();
		late.sort();
		// The median, so that one wait for a busy core says nothing.
		assert!(late[7] < Duration::from_millis(12), "woke late: {late:?}");
	}
}
