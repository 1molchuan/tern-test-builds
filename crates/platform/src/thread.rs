//! Scheduling hints for the calling thread.

/// Puts the calling thread in the user-interactive quality-of-service class
/// on macOS; nothing elsewhere.
///
/// For the thread running the event loop and drawing frames (the macOS
/// [`run`](crate::run) calls it). macOS gives this class to an app's main
/// thread only when Launch Services starts it; started from a shell
/// (`tern`, `cargo run`), it stays in the default class, the one compilers
/// run in, and on a busy machine waits tens of milliseconds for a core in
/// the middle of frames.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body sets the QoS class")
)]
pub fn user_interactive() {
	#[cfg(target_os = "macos")]
	set_class(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
}

/// Puts the calling thread in the user-initiated quality-of-service class
/// on macOS; nothing elsewhere.
///
/// For threads a user waits on while a program streams output: a
/// pseudoterminal's reader, the loop parsing what it read, the threads
/// carrying it to windows. A thread without a class may sit on an
/// efficiency core and wake late for every refill of a pseudoterminal's
/// kernel queue, which caps how fast a program's output drains.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body sets the QoS class")
)]
pub fn user_initiated() {
	#[cfg(target_os = "macos")]
	set_class(libc::qos_class_t::QOS_CLASS_USER_INITIATED);
}

/// Requests `class` for the calling thread.
#[cfg(target_os = "macos")]
fn set_class(class: libc::qos_class_t) {
	// SAFETY: sets the calling thread's own class; no pointers.
	let status = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
	if status != 0 {
		tracing::debug!(status, "cannot raise the thread's QoS class");
	}
}
