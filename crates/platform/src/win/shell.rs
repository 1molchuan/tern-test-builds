//! Shell services (Electron's `shell`): opening URLs and files with their
//! default apps (`ShellExecuteW`), revealing files in Explorer
//! (`SHOpenFolderAndSelectItems`), moving them to the Recycle Bin
//! (`IFileOperation`) and the default beep.

use std::{
	io,
	os::windows::ffi::OsStrExt,
	path::{self, Path},
	ptr,
};

use windows::{
	Win32::{
		Foundation::HWND as WinHwnd,
		System::Com::{CLSCTX_ALL, CoCreateInstance},
		UI::Shell::{
			FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
			FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, ILCreateFromPathW, ILFree,
			IShellItem, SHCreateItemFromParsingName, SHOpenFolderAndSelectItems,
		},
	},
	core::PCWSTR as WinPcwstr,
};
use windows_sys::{
	Win32::{
		Foundation::HWND,
		System::Diagnostics::Debug::MessageBeep,
		UI::{
			Shell::{
				SE_ERR_ASSOCINCOMPLETE, SE_ERR_DDEBUSY, SE_ERR_DDEFAIL, SE_ERR_DDETIMEOUT,
				SE_ERR_DLLNOTFOUND, SE_ERR_NOASSOC, SE_ERR_SHARE, ShellExecuteW,
			},
			WindowsAndMessaging::{MB_OK, SW_SHOWNORMAL},
		},
	},
	core::w,
};

use super::menu::wide;
use crate::HostError;

/// Opens `url` with the app registered for its scheme. Only strings with a
/// URL scheme are opened: anything else (a path, a program name) is
/// refused rather than executed.
pub fn open_url(owner: HWND, url: &str) -> Result<(), HostError> {
	if !has_scheme(url) {
		return Err(HostError::Failed(format!("not a URL: {url}")));
	}
	execute(owner, &wide(url))
}

/// Opens `path` with its default app (a folder in Explorer; a program is
/// run).
pub fn open_path(owner: HWND, path: &Path) -> Result<(), HostError> {
	execute(owner, &wide_path(path))
}

/// `ShellExecuteW`'s `open` verb on `file` (NUL-terminated).
fn execute(owner: HWND, file: &[u16]) -> Result<(), HostError> {
	// SAFETY: every string is NUL-terminated and outlives the call; COM is
	// initialized on this thread for shell extensions.
	let code = unsafe {
		ShellExecuteW(owner, w!("open"), file.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL)
	} as isize;
	if code > 32 {
		Ok(())
	} else {
		Err(HostError::Failed(execute_error(code)))
	}
}

/// The message for a failed `ShellExecuteW`'s result (at most 32).
fn execute_error(code: isize) -> String {
	let code = u32::try_from(code).unwrap_or(0);
	match code {
		SE_ERR_NOASSOC => "no app is associated with this file or URL".to_owned(),
		SE_ERR_ASSOCINCOMPLETE => "the file association is incomplete".to_owned(),
		SE_ERR_SHARE => "the file is in use (sharing violation)".to_owned(),
		SE_ERR_DDETIMEOUT | SE_ERR_DDEFAIL | SE_ERR_DDEBUSY => {
			"the app did not respond to the open request".to_owned()
		},
		SE_ERR_DLLNOTFOUND => "a library the app needs was not found".to_owned(),
		0 => "out of memory or resources".to_owned(),
		// The rest are Win32 error codes (`SE_ERR_FNF`, `SE_ERR_PNF`,
		// `SE_ERR_ACCESSDENIED`, `SE_ERR_OOM`, bad format, …).
		_ => io::Error::from_raw_os_error(code as i32).to_string(),
	}
}

/// Whether `text` starts with a URL scheme (`https:`, `mailto:`, …): a
/// letter, then letters, digits, `+`, `-` or `.`, then `:`. One-letter
/// schemes are drive letters (`C:\`), not URLs.
fn has_scheme(text: &str) -> bool {
	text.split_once(':').is_some_and(|(scheme, _)| {
		scheme.len() > 1
			&& scheme.starts_with(|c: char| c.is_ascii_alphabetic())
			&& scheme
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
	})
}

/// Opens Explorer on `path`'s folder with `path` selected.
pub fn reveal(path: &Path) -> Result<(), HostError> {
	let absolute = wide_path(&path::absolute(path).map_err(|error| failed(&error))?);
	// SAFETY: `absolute` is NUL-terminated; the list is freed below.
	let item = unsafe { ILCreateFromPathW(WinPcwstr(absolute.as_ptr())) };
	if item.is_null() {
		return Err(HostError::Failed(format!("{} not found", path.display())));
	}
	// SAFETY: with no children the item itself is selected in its folder;
	// COM is initialized on this thread; `item` is freed exactly once.
	let shown = unsafe {
		let shown = SHOpenFolderAndSelectItems(item, None, 0);
		ILFree(Some(item));
		shown
	};
	shown.map_err(|error| HostError::Failed(error.message()))
}

/// Moves `path` to the Recycle Bin without confirmation or progress UI.
/// Items the Recycle Bin cannot hold (on network drives, or too large)
/// would be deleted permanently: the shell asks first
/// (`FOF_WANTNUKEWARNING`), and declining fails with "cancelled".
pub fn trash(owner: HWND, path: &Path) -> Result<(), HostError> {
	let absolute = wide_path(&path::absolute(path).map_err(|error| failed(&error))?);
	// SAFETY: COM is initialized on this thread (OLE, `drag::init`);
	// `absolute` is NUL-terminated and outlives the call.
	let result = unsafe {
		SHCreateItemFromParsingName::<_, _, IShellItem>(WinPcwstr(absolute.as_ptr()), None)
			.and_then(|item| {
				let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
				operation.SetOperationFlags(
					FOF_ALLOWUNDO
						| FOFX_RECYCLEONDELETE
						| FOF_NOCONFIRMATION
						| FOF_SILENT
						| FOF_NOERRORUI
						| FOF_WANTNUKEWARNING,
				)?;
				operation.SetOwnerWindow(WinHwnd(owner))?;
				operation.DeleteItem(&item, None)?;
				operation.PerformOperations()?;
				operation.GetAnyOperationsAborted()
			})
	};
	match result {
		Ok(aborted) if aborted.as_bool() => Err(HostError::Failed("cancelled".to_owned())),
		Ok(_) => Ok(()),
		Err(error) => Err(HostError::Failed(error.message())),
	}
}

/// Plays the default beep.
pub fn beep() {
	// SAFETY: plays a system sound asynchronously.
	unsafe { MessageBeep(MB_OK) };
}

/// A system error as a [`HostError`].
fn failed(error: &io::Error) -> HostError {
	HostError::Failed(error.to_string())
}

/// `path` as NUL-terminated UTF-16.
pub fn wide_path(path: &Path) -> Vec<u16> {
	path.as_os_str().encode_wide().chain([0]).collect()
}
