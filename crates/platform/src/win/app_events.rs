//! App-level events. A second launch's command line
//! ([`single_instance`](crate::single_instance)) wakes the window with
//! [`WM_SECOND_INSTANCE`] and arrives as [`Event::SecondInstance`].
//!
//! Windows has no other source of [`Event::OpenFiles`] or
//! [`Event::OpenUrl`]: files opened through a file association and URLs of a
//! registered scheme start the app with them on the command line — the
//! first launch reads its own arguments, later ones reach the primary
//! instance as [`Event::SecondInstance`].

use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::PostMessageW};

use super::window::{Shared, WM_SECOND_INSTANCE};
use crate::{Event, instance};

/// Has forwarded launches (including any that arrived before the window
/// existed) post [`WM_SECOND_INSTANCE`] to `hwnd`.
pub fn attach(hwnd: HWND) {
	// Window handles are process-global; the address travels as an integer.
	let hwnd = hwnd as isize;
	instance::set_waker(Box::new(move || {
		// SAFETY: posting to a window handle is thread-safe; after the window
		// is gone the call fails harmlessly.
		unsafe { PostMessageW(hwnd as HWND, WM_SECOND_INSTANCE, 0, 0) };
	}));
}

impl Shared {
	/// [`WM_SECOND_INSTANCE`]: delivers each forwarded launch as
	/// [`Event::SecondInstance`].
	pub(super) fn second_instance(&self) {
		for launch in instance::take() {
			self.dispatch(Event::SecondInstance { args: launch.args, cwd: launch.cwd });
		}
	}
}
