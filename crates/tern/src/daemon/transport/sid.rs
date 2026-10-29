//! Whether the daemon runs elevated, which decides its pipe's integrity
//! label and name. Whose a process or a file is: `stencil_sys::sid`.

use std::{
	io,
	os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	ptr,
};

use windows_sys::Win32::{
	Foundation::HANDLE,
	Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
	System::Threading::{GetCurrentProcess, OpenProcessToken},
};

/// Whether this process runs elevated (Run as administrator, or an
/// administrator account UAC doesn't split): its programs then have the
/// administrator's rights, which a daemon the user's other processes
/// started never has. Asked once.
pub(in crate::daemon) fn elevated() -> bool {
	static ELEVATED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
		let mut token: HANDLE = ptr::null_mut();
		// SAFETY: the pseudo handle for this process needs no closing, and
		// an out-parameter.
		if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
			tracing::warn!(error = %io::Error::last_os_error(), "cannot open this process's token");
			return false;
		}
		// SAFETY: a fresh handle nothing else owns.
		let token = unsafe { OwnedHandle::from_raw_handle(token) };
		let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
		let mut len = 0u32;
		// SAFETY: `elevation` is the TOKEN_ELEVATION the class asks for,
		// `len` an out-parameter.
		let ok = unsafe {
			GetTokenInformation(
				token.as_raw_handle(),
				TokenElevation,
				(&raw mut elevation).cast(),
				size_of::<TOKEN_ELEVATION>() as u32,
				&raw mut len,
			)
		};
		if ok == 0 {
			tracing::warn!(error = %io::Error::last_os_error(), "cannot read whether Tern runs elevated");
			return false;
		}
		elevation.TokenIsElevated != 0
	});
	*ELEVATED
}
