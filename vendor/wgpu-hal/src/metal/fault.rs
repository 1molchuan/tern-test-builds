//! stencil patch: reports command buffers that fail on the GPU.
//!
//! Upstream never reads a committed command buffer's `status` or `error`, so a
//! GPU hang, a driver reset or macOS refusing the process's work (after it
//! caused too many GPU errors) left no trace. Every command buffer the queue
//! commits gets [`HANDLER`] as a completion handler, which logs a failure at
//! error level and counts it for [`command_buffer_failures`], and the hangs
//! among them for [`command_buffer_hangs`]. Watching a command buffer also
//! counts it for [`committed_command_buffers`].

use core::{
    fmt,
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};

use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_foundation::{NSError, NSUnderlyingErrorKey};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferErrorDomain, MTLCommandBufferHandler,
    MTLCommandBufferStatus,
};

/// Command buffers of this process that completed with an error, on any queue.
static FAILURES: AtomicU64 = AtomicU64::new(0);

/// Command buffers this process committed, on any queue ([`watch`]).
static COMMITTED: AtomicU64 = AtomicU64::new(0);

/// Those of [`FAILURES`] that hung the GPU or that macOS ignored for it
/// ([`command_buffer_hangs`]).
static HANGS: AtomicU64 = AtomicU64::new(0);

/// `MTLCommandBufferErrorTimeout`: the command buffer ran past the GPU
/// watchdog ("Caused GPU Hang Error").
const TIMEOUT: isize = 2;

/// `MTLCommandBufferErrorAccessRevoked`: macOS ignores the process's GPU
/// work after it caused too many errors ("Ignored (for causing prior/excessive
/// GPU errors)").
const ACCESS_REVOKED: isize = 4;

/// Failed command buffers per error code, for the log's rate limit: slot
/// `code`, with the last slot shared by every larger or negative code
/// (`MTLCommandBufferError` codes end at 12).
static BY_CODE: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

/// How many command buffers of this process hung the GPU (ran past its
/// watchdog, `MTLCommandBufferErrorTimeout`) or were ignored once macOS
/// stopped running the process's GPU work for that
/// (`MTLCommandBufferErrorAccessRevoked`). Not other failures: a command
/// buffer discarded while another process's hang was recovered, running out
/// of memory, or the device going away. A relaxed atomic load, cheap enough
/// to poll every frame.
pub fn command_buffer_hangs() -> u64 {
    HANGS.load(Ordering::Relaxed)
}

/// How many command buffers of this process failed on the GPU, for any
/// reason: the hangs [`command_buffer_hangs`] counts, iOS refusing the work
/// of an app in the background, running out of memory, the device going
/// away. None of a failed command buffer's work ran, so what it was to write
/// (texture uploads, render targets) still holds what it held before. A
/// relaxed atomic load, cheap enough to poll every frame.
pub fn command_buffer_failures() -> u64 {
    FAILURES.load(Ordering::Relaxed)
}

/// How many command buffers queues of this process committed: every one the
/// backend commits is watched right before ([`watch`]), the wait for idle's
/// excepted. A relaxed atomic load, cheap enough to poll every frame.
pub fn committed_command_buffers() -> u64 {
    COMMITTED.load(Ordering::Relaxed)
}

block2::global_block! {
    /// The completion handler of every command buffer a queue commits. A global
    /// block: adding it copies nothing, so watching a command buffer allocates
    /// no block.
    static HANDLER = |command_buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
        // SAFETY: Metal passes the completed command buffer, alive for the call.
        let command_buffer = unsafe { command_buffer.as_ref() };
        if command_buffer.status() == MTLCommandBufferStatus::Error {
            autoreleasepool(|_| report(command_buffer));
        }
    };
}

/// Adds [`HANDLER`] to `command_buffer`, which must not be committed yet and
/// is committed next, and counts it ([`committed_command_buffers`]).
pub(super) fn watch(command_buffer: &ProtocolObject<dyn MTLCommandBuffer>) {
    COMMITTED.fetch_add(1, Ordering::Relaxed);
    let handler: MTLCommandBufferHandler =
        core::ptr::from_ref::<block2::Block<_>>(&HANDLER).cast_mut();
    // SAFETY: a global block lives for the whole process, and Metal only copies
    // (a no-op for a global block) and calls it.
    unsafe { command_buffer.addCompletedHandler(handler) };
}

/// Counts the failure of `command_buffer` and logs it on the 1st, 2nd, 4th,
/// 8th, ... failure with its error code, so a process whose every submission
/// fails logs a line per doubling instead of one per frame.
fn report(command_buffer: &ProtocolObject<dyn MTLCommandBuffer>) {
    let failures = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
    let error = command_buffer.error();
    let code = error.as_ref().map_or(0, |error| error.code());
    // SAFETY: `MTLCommandBufferErrorDomain` is an immutable string Metal
    // exports.
    let metal = error
        .as_ref()
        .is_some_and(|error| &*error.domain() == unsafe { MTLCommandBufferErrorDomain });
    if metal && matches!(code, TIMEOUT | ACCESS_REVOKED) {
        HANGS.fetch_add(1, Ordering::Relaxed);
    }
    let last = BY_CODE.len() - 1;
    let slot = usize::try_from(code).map_or(last, |code| code.min(last));
    let count = BY_CODE[slot].fetch_add(1, Ordering::Relaxed) + 1;
    if !count.is_power_of_two() {
        return;
    }
    let label = command_buffer.label();
    let label: &dyn fmt::Display = match &label {
        Some(label) => &**label,
        None => &"",
    };
    log::error!(
        "Metal command buffer \"{label}\" failed: {}; failure {count} with code {code}, {failures} \
         in all",
        Described(error.as_deref()),
    );
}

/// Writes a command buffer's error as `domain code: localized description`,
/// followed by the domain and code of the error under it (IOGPU's, whose own
/// description only repeats them) when it has one.
struct Described<'a>(Option<&'a NSError>);

impl fmt::Display for Described<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(error) = self.0 else {
            return f.write_str("no error");
        };
        write!(f, "{} {}: {}", error.domain(), error.code(), error.localizedDescription())?;
        // SAFETY: `NSUnderlyingErrorKey` is an immutable string Foundation
        // exports.
        let underlying = error
            .userInfo()
            .objectForKey(unsafe { NSUnderlyingErrorKey })
            .and_then(|underlying| underlying.downcast::<NSError>().ok());
        match underlying {
            Some(underlying) => {
                write!(f, " (underlying {} {})", underlying.domain(), underlying.code())
            }
            None => Ok(()),
        }
    }
}
