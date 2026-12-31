//! `IOKit` power assertions: what keeps the system or its displays awake
//! ([`PowerAssertion`]), and turning sleeping displays on ([`wake_displays`]).
//! Neither needs a window or a run loop, so a daemon can use both.

use std::{ffi::c_void, ptr};

use objc2_foundation::{NSProcessInfo, NSString};

use crate::KeepAwake;

/// `IOPMAssertionID`.
type AssertionId = u32;

/// `kIOPMAssertionLevelOn`.
const ASSERTION_LEVEL_ON: u32 = 255;
/// `kIOReturnSuccess`.
const IO_RETURN_SUCCESS: i32 = 0;
/// `kIOPMUserActiveLocal`: someone in front of the machine, for whom its
/// displays turn on.
const USER_ACTIVE_LOCAL: u32 = 0;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
	/// Creates a power assertion of `kind` (a `CFString` assertion type)
	/// named `name` (a `CFString` shown by `pmset -g assertions`).
	fn IOPMAssertionCreateWithName(
		kind: *const c_void,
		level: u32,
		name: *const c_void,
		id: *mut AssertionId,
	) -> i32;
	/// Declares activity of a `user` (an `IOPMUserActiveType`) named `name`
	/// (a `CFString`), which turns the displays on; `id` holds an earlier
	/// declaration to renew, or 0.
	fn IOPMAssertionDeclareUserActivity(name: *const c_void, user: u32, id: *mut AssertionId)
	-> i32;
	/// Releases a power assertion.
	fn IOPMAssertionRelease(id: AssertionId) -> i32;
}

/// A power assertion named after the process, held until dropped.
#[derive(Debug)]
pub struct PowerAssertion(AssertionId);

impl PowerAssertion {
	/// Keeps awake what `keep` says: a `PreventUserIdleSystemSleep` or
	/// `PreventUserIdleDisplaySleep` assertion. `None` if `IOKit` refused.
	///
	/// It keeps a display on, but turns none on: see [`wake_displays`].
	#[must_use]
	pub fn new(keep: KeepAwake) -> Option<Self> {
		let kind = NSString::from_str(match keep {
			KeepAwake::System => "PreventUserIdleSystemSleep",
			KeepAwake::Display => "PreventUserIdleDisplaySleep",
		});
		let name = NSProcessInfo::processInfo().processName();
		let mut id = 0;
		// SAFETY: `NSString` is toll-free bridged to `CFString`; both strings
		// outlive the call and `id` is a valid out-pointer.
		let status = unsafe {
			IOPMAssertionCreateWithName(
				ptr::from_ref::<NSString>(&kind).cast(),
				ASSERTION_LEVEL_ON,
				ptr::from_ref::<NSString>(&name).cast(),
				&raw mut id,
			)
		};
		if status != IO_RETURN_SUCCESS {
			tracing::warn!(status, "cannot create the power assertion");
			return None;
		}
		Some(Self(id))
	}
}

impl Drop for PowerAssertion {
	fn drop(&mut self) {
		// SAFETY: the id came from `IOKit` and is released once, here.
		unsafe { IOPMAssertionRelease(self.0) };
	}
}

/// Turns the machine's displays on as a key press would, and restarts their
/// idle time. Returns at once: the displays take a moment to come up.
pub fn wake_displays() {
	let name = NSProcessInfo::processInfo().processName();
	let mut id = 0;
	// SAFETY: `NSString` is toll-free bridged to `CFString` and outlives the
	// call; `id` is a valid place to read and write, 0 for a new declaration.
	let status = unsafe {
		IOPMAssertionDeclareUserActivity(
			ptr::from_ref::<NSString>(&name).cast(),
			USER_ACTIVE_LOCAL,
			&raw mut id,
		)
	};
	// `IOKit` drops the declaration itself once the display idle time passed.
	if status != IO_RETURN_SUCCESS {
		tracing::warn!(status, "cannot turn the displays on");
	}
}
