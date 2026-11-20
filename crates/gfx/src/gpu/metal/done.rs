//! Committing a command buffer ([`commit`]) and what its completion
//! settles ([`Done`]): failures, the buffers it held, its timestamps.

use std::{
	fmt,
	ptr::NonNull,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use block2::RcBlock;
use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_foundation::{NSError, NSUnderlyingErrorKey};
use objc2_metal::{MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus};
use parking_lot::Mutex;

use super::{Obj, device::Shared, stopwatch::Stamped, upload::Staged};

/// Command buffers this process committed, on any device.
static COMMITTED: AtomicU64 = AtomicU64::new(0);

/// How many Metal command buffers this process committed so far, on every
/// device.
///
/// A window frame's cost in command buffers (including its present and
/// uploads) is the difference over the frame. A relaxed atomic load,
/// cheap enough to poll every frame.
pub fn committed_command_buffers() -> u64 {
	COMMITTED.load(Ordering::Relaxed)
}

/// What a committed command buffer settles once it completed.
#[derive(Default)]
pub(super) struct Done {
	/// Stream buffers it bound, so their rings cannot reuse them.
	pub(super) held:   Vec<Arc<Obj<ProtocolObject<dyn MTLBuffer>>>>,
	/// Staging chunks it reads, so the upload belt cannot reuse them.
	pub(super) staged: Staged,
	/// Timestamps its passes write.
	pub(super) stamps: Vec<Stamped>,
}

impl Done {
	/// Keeps a stream slab out of its ring through completion and returns its
	/// index so deferred binds can refer to it without another retain.
	pub(super) fn hold(&mut self, slab: Arc<Obj<ProtocolObject<dyn MTLBuffer>>>) -> usize {
		self
			.held
			.iter()
			.position(|known| Arc::ptr_eq(known, &slab))
			.unwrap_or_else(|| {
				let index = self.held.len();
				self.held.push(slab);
				index
			})
	}
}

/// Commits `buffer`, settling `done` when it completed: counts and raises
/// its failure, answers its timestamps and lets go of what it held.
pub(super) fn commit(
	shared: &Arc<Shared>,
	buffer: &ProtocolObject<dyn MTLCommandBuffer>,
	done: Done,
) {
	for stamp in &done.stamps {
		stamp.submitted();
	}
	// Called once; the lock only lets the handler take what it settles.
	let flight = Arc::clone(&shared.flight);
	let pending = Mutex::new(Some((Arc::clone(shared), done)));
	let handler = RcBlock::new(move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
		let Some((shared, done)) = pending.lock().take() else {
			return;
		};
		// SAFETY: Metal passes the completed command buffer, alive for the
		// call.
		let buffer = unsafe { buffer.as_ref() };
		let ran = buffer.status() != MTLCommandBufferStatus::Error;
		if !ran {
			autoreleasepool(|_| shared.failed(buffer));
		}
		for stamp in done.stamps {
			stamp.ran(ran);
		}
		drop(done.held);
		drop(done.staged);
		shared.release_command_buffer();
		drop(shared);
		flight.leave();
	});
	// SAFETY: the buffer is not committed yet, and Metal copies the block
	// (retaining it) and calls it once, with the buffer.
	unsafe { buffer.addCompletedHandler(RcBlock::as_ptr(&handler)) };
	shared.flight.enter();
	COMMITTED.fetch_add(1, Ordering::Relaxed);
	buffer.commit();
}

/// A command buffer's error as `domain code: description`, followed by the
/// domain and code of the error under it (IOGPU's, whose own description
/// only repeats them) when it has one.
pub(super) struct Described<'a>(pub(super) Option<&'a NSError>);

impl fmt::Display for Described<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Some(error) = self.0 else {
			return f.write_str("no error");
		};
		write!(f, "{} {}: {}", error.domain(), error.code(), error.localizedDescription())?;
		// SAFETY: `NSUnderlyingErrorKey` is an immutable string Foundation
		// exports.
		let key = unsafe { NSUnderlyingErrorKey };
		let underlying = error
			.userInfo()
			.objectForKey(key)
			.and_then(|underlying| underlying.downcast::<NSError>().ok());
		match underlying {
			Some(underlying) => {
				write!(f, " (underlying {} {})", underlying.domain(), underlying.code())
			},
			None => Ok(()),
		}
	}
}
