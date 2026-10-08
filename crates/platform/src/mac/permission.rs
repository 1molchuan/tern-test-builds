//! Privacy permissions ([`crate::permission`]): Accessibility through
//! `HIServices` (`AXIsProcessTrusted`), Input Monitoring through Quartz
//! (`CGPreflightListenEventAccess`), and their prompts.

use std::ptr;

use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{CGPreflightListenEventAccess, CGRequestListenEventAccess};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use crate::Permission;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
	/// Whether this process is a trusted Accessibility client.
	fn AXIsProcessTrusted() -> u8;
	/// Whether this process is a trusted Accessibility client; with
	/// `kAXTrustedCheckOptionPrompt` true, asks the user when it is not.
	fn AXIsProcessTrustedWithOptions(options: *const AnyObject) -> u8;
	/// The options key that makes [`AXIsProcessTrustedWithOptions`] prompt.
	static kAXTrustedCheckOptionPrompt: &'static NSString;
}

/// Whether the app holds `permission`.
pub fn granted(permission: Permission) -> bool {
	match permission {
		// SAFETY: a plain query without arguments.
		Permission::Accessibility => unsafe { AXIsProcessTrusted() != 0 },
		Permission::InputMonitoring => CGPreflightListenEventAccess(),
	}
}

/// Shows the system's prompt for `permission` unless the app holds it.
pub fn request(permission: Permission) {
	if granted(permission) {
		return;
	}
	tracing::info!(permission = permission.name(), "asking for a privacy permission");
	match permission {
		Permission::Accessibility => {
			// SAFETY: an immutable HIServices constant (a `CFString`, toll-free
			// bridged with `NSString`).
			let key = unsafe { kAXTrustedCheckOptionPrompt };
			let options: Retained<NSDictionary<NSString, NSNumber>> =
				NSDictionary::from_slices(&[key], &[&*NSNumber::new_bool(true)]);
			// SAFETY: `options` is a valid dictionary (toll-free bridged with
			// `CFDictionary`) for the call's duration.
			unsafe { AXIsProcessTrustedWithOptions(ptr::from_ref(&*options).cast()) };
		},
		Permission::InputMonitoring => {
			CGRequestListenEventAccess();
		},
	}
}
