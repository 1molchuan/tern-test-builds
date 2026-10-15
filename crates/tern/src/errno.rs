//! This thread's `errno`, for libc calls that tell an error from a plain
//! end only through it (the remote service's `getpwent` scan of a group's
//! members) and for signal handlers that must leave it as they found it
//! (the session daemon's stop handler).

/// This thread's `errno` location.
#[cfg(target_os = "linux")]
#[expect(clippy::unnecessary_wraps, reason = "other targets may have no location to give")]
pub fn location() -> Option<*mut libc::c_int> {
	// SAFETY: returns this thread's `errno` location.
	Some(unsafe { libc::__errno_location() })
}

/// This thread's `errno` location.
#[cfg(target_os = "android")]
#[expect(clippy::unnecessary_wraps, reason = "other targets may have no location to give")]
pub fn location() -> Option<*mut libc::c_int> {
	// SAFETY: returns this thread's `errno` location.
	Some(unsafe { libc::__errno() })
}

/// This thread's `errno` location.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
#[expect(clippy::unnecessary_wraps, reason = "other targets may have no location to give")]
pub fn location() -> Option<*mut libc::c_int> {
	// SAFETY: returns this thread's `errno` location.
	Some(unsafe { libc::__error() })
}

/// This thread's `errno` location: none where libc does not say how to
/// reach it.
#[cfg(not(any(
	target_os = "linux",
	target_os = "android",
	target_vendor = "apple",
	target_os = "freebsd"
)))]
pub const fn location() -> Option<*mut libc::c_int> {
	None
}
