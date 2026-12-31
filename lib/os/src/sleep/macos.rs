use std::{io, ptr};

use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFString;
use objc2_foundation::{NSString, ns_string};

/// `IOPMAssertionID`.
type AssertionId = u32;

const ASSERTION_LEVEL_ON: u32 = 255;
const IO_RETURN_SUCCESS: i32 = 0;
/// `kIOPMUserActiveLocal`: someone in front of the machine, for whom its
/// displays turn on.
const USER_ACTIVE_LOCAL: u32 = 0;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
	fn IOPMAssertionCreateWithName(
		kind: *const CFString,
		level: u32,
		name: *const CFString,
		id: *mut AssertionId,
	) -> i32;
	/// Declares activity of a `user` (an `IOPMUserActiveType`), which turns the
	/// displays on; `id` holds an earlier declaration to renew, or 0.
	fn IOPMAssertionDeclareUserActivity(
		name: *const CFString,
		user: u32,
		id: *mut AssertionId,
	) -> i32;
	fn IOPMAssertionRelease(id: AssertionId) -> i32;
}

/// Which idle power transition to inhibit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssertionKind {
	/// Prevent automatic system sleep, not display sleep.
	System,
	/// Prevent automatic display sleep.
	Display,
}

pub(super) struct Inhibitor(AssertionId);

impl Drop for Inhibitor {
	fn drop(&mut self) {
		// SAFETY: this guard uniquely owns a successfully created process
		// assertion.
		unsafe { IOPMAssertionRelease(self.0) };
	}
}

pub(super) fn inhibit(reason: &str) -> io::Result<Inhibitor> {
	autoreleasepool(|_| acquire(AssertionKind::System, &NSString::from_str(reason)))
}

pub(super) fn acquire(kind: AssertionKind, reason: &NSString) -> io::Result<Inhibitor> {
	let kind = match kind {
		AssertionKind::System => ns_string!("PreventUserIdleSystemSleep"),
		AssertionKind::Display => ns_string!("PreventUserIdleDisplaySleep"),
	};
	let mut id = 0;
	// SAFETY: NSString is toll-free bridged to CFString; both strings outlive
	// the call and `id` is a valid out-pointer.
	let status = unsafe {
		IOPMAssertionCreateWithName(
			ptr::from_ref(kind).cast(),
			ASSERTION_LEVEL_ON,
			ptr::from_ref(reason).cast(),
			&mut id,
		)
	};
	if status != IO_RETURN_SUCCESS {
		return Err(io::Error::other(format!("IOPMAssertionCreateWithName failed ({status:#010x})")));
	}
	Ok(Inhibitor(id))
}

pub(super) fn wake_displays(reason: &NSString) -> io::Result<()> {
	let mut id = 0;
	// SAFETY: NSString is toll-free bridged to CFString and outlives the call;
	// `id` is a valid place to read and write, 0 for a new declaration.
	let status = unsafe {
		IOPMAssertionDeclareUserActivity(ptr::from_ref(reason).cast(), USER_ACTIVE_LOCAL, &mut id)
	};
	// IOKit drops the declaration itself once the display idle time passed.
	if status != IO_RETURN_SUCCESS {
		return Err(io::Error::other(format!(
			"IOPMAssertionDeclareUserActivity failed ({status:#010x})"
		)));
	}
	Ok(())
}
