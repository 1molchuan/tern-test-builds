//! Windows user identities (SIDs): whom the daemon's pipe admits, whether
//! its server is the user's own, and whether a file is the user's to trust.

use std::{
	fs::File,
	io,
	os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
	ptr,
};

use windows_sys::Win32::{
	Foundation::{HANDLE, LocalFree},
	Security::{
		Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT},
		EqualSid, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID,
		TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
		WinBuiltinAdministratorsSid, WinLocalSystemSid,
	},
	System::Threading::{
		GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
	},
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

/// A user, as a process token names it: the token's `TOKEN_USER` (the SID
/// follows it in the same buffer, 8-byte aligned).
pub(in crate::daemon) struct User(Box<[u64]>);

impl User {
	/// The user this process runs as.
	///
	/// # Errors
	/// When the process token cannot be read.
	pub(in crate::daemon) fn current() -> io::Result<Self> {
		// SAFETY: the pseudo handle for this process needs no closing.
		Self::of(unsafe { GetCurrentProcess() })
	}

	/// The user process `pid` runs as.
	///
	/// # Errors
	/// When the process cannot be opened or its token read.
	pub(in crate::daemon) fn of_process(pid: u32) -> io::Result<Self> {
		// SAFETY: opens a query-only handle; checked below.
		let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
		if process.is_null() {
			return Err(io::Error::last_os_error());
		}
		// SAFETY: a fresh handle nothing else owns.
		let process = unsafe { OwnedHandle::from_raw_handle(process) };
		Self::of(process.as_raw_handle())
	}

	/// The user of the process `process` is a handle to.
	fn of(process: HANDLE) -> io::Result<Self> {
		let mut token: HANDLE = ptr::null_mut();
		// SAFETY: a process handle with query access and an out-parameter.
		if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
			return Err(io::Error::last_os_error());
		}
		// SAFETY: a fresh handle nothing else owns.
		let token = unsafe { OwnedHandle::from_raw_handle(token) };
		let mut len = 0u32;
		// SAFETY: asks for the size only: no buffer, and `len` receives it.
		unsafe {
			GetTokenInformation(token.as_raw_handle(), TokenUser, ptr::null_mut(), 0, &raw mut len)
		};
		if len == 0 {
			return Err(io::Error::last_os_error());
		}
		let mut buf = vec![0u64; (len as usize).div_ceil(8)].into_boxed_slice();
		// SAFETY: `buf` holds at least `len` bytes, aligned for TOKEN_USER.
		let ok = unsafe {
			GetTokenInformation(
				token.as_raw_handle(),
				TokenUser,
				buf.as_mut_ptr().cast(),
				len,
				&raw mut len,
			)
		};
		if ok == 0 {
			return Err(io::Error::last_os_error());
		}
		Ok(Self(buf))
	}

	/// Its SID (pointing into `self`).
	fn sid(&self) -> PSID {
		// SAFETY: the buffer starts with the TOKEN_USER the token wrote.
		unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
	}

	/// Whether `sid` names this user.
	fn is(&self, sid: PSID) -> bool {
		// SAFETY: two valid SIDs.
		unsafe { EqualSid(self.sid(), sid) != 0 }
	}

	/// Whether `other` is the same user.
	pub(in crate::daemon) fn same(&self, other: &Self) -> bool {
		self.is(other.sid())
	}

	/// Its SID as a string (`S-1-5-21-…`), for a security descriptor.
	///
	/// # Errors
	/// When it cannot be converted.
	pub(in crate::daemon) fn sid_string(&self) -> io::Result<String> {
		let mut text: *mut u16 = ptr::null_mut();
		// SAFETY: a valid SID and an out-parameter the call allocates with
		// LocalAlloc.
		if unsafe { ConvertSidToStringSidW(self.sid(), &raw mut text) } == 0 {
			return Err(io::Error::last_os_error());
		}
		let mut len = 0;
		// SAFETY: `text` is the NUL-terminated string the call allocated;
		// reading stops at its NUL.
		while unsafe { *text.add(len) } != 0 {
			len += 1;
		}
		// SAFETY: `len` UTF-16 units precede the NUL.
		let string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
		// SAFETY: allocated by the call above, freed once.
		unsafe { LocalFree(text.cast()) };
		Ok(string)
	}
}

/// Whether `file` (opened for reading, a directory too) belongs to this
/// user, or to the administrators or the system, who could write anything
/// of the user's anyway; a file another user made is not the user's to
/// trust. Its DACL is not examined: files under the user's profile inherit
/// one that admits the user, the administrators and the system only.
///
/// # Errors
/// When its owner or this process's user cannot be read.
pub(in crate::daemon) fn owned_by_me(file: &File) -> io::Result<bool> {
	let me = User::current()?;
	let mut owner: PSID = ptr::null_mut();
	let mut descriptor = ptr::null_mut();
	// SAFETY: a live file handle with read access and out-parameters; the
	// descriptor holds `owner` and is freed below.
	let error = unsafe {
		GetSecurityInfo(
			file.as_raw_handle(),
			SE_FILE_OBJECT,
			OWNER_SECURITY_INFORMATION,
			&raw mut owner,
			ptr::null_mut(),
			ptr::null_mut(),
			ptr::null_mut(),
			&raw mut descriptor,
		)
	};
	if error != 0 {
		return Err(io::Error::from_raw_os_error(error as i32));
	}
	// SAFETY: `owner` points into the live descriptor.
	let trusted = me.is(owner)
		|| unsafe {
			IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
				|| IsWellKnownSid(owner, WinLocalSystemSid) != 0
		};
	// SAFETY: allocated by GetSecurityInfo, freed once.
	unsafe { LocalFree(descriptor) };
	Ok(trusted)
}
