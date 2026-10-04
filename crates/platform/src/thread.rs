//! Scheduling hints for the calling thread.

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
	{
		// SAFETY: sets the calling thread's own class; no pointers.
		let status = unsafe {
			libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0)
		};
		if status != 0 {
			tracing::debug!(status, "cannot raise the thread's QoS class");
		}
	}
}
