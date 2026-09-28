//! Plain-text clipboard (`CF_UNICODETEXT`). Windows text uses CRLF line
//! breaks; the app sees `\n` like on macOS.

use std::{ptr, slice, thread, time::Duration};

use windows_sys::Win32::{
	Foundation::{GlobalFree, HANDLE, HWND},
	System::{
		DataExchange::{
			CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
		},
		Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
		Ole::CF_UNICODETEXT,
	},
};

/// Attempts to open the clipboard, which another process may hold briefly.
const OPEN_ATTEMPTS: u32 = 5;

/// The open clipboard; closes it when dropped.
struct Open;

impl Open {
	/// Opens the clipboard for `owner`, retrying while another process holds
	/// it.
	fn new(owner: HWND) -> Option<Self> {
		for attempt in 0..OPEN_ATTEMPTS {
			// SAFETY: `owner` is the calling thread's window.
			if unsafe { OpenClipboard(owner) } != 0 {
				return Some(Self);
			}
			if attempt + 1 < OPEN_ATTEMPTS {
				thread::sleep(Duration::from_millis(2));
			}
		}
		None
	}
}

impl Drop for Open {
	fn drop(&mut self) {
		// SAFETY: this thread opened the clipboard in `Open::new`.
		unsafe { CloseClipboard() };
	}
}

/// The clipboard's text with CRLF normalized to `\n`, or `None` when it
/// holds no text or cannot be opened.
pub fn text(owner: HWND) -> Option<String> {
	let _open = Open::new(owner)?;
	// SAFETY: the clipboard is open; the handle stays owned by it.
	let data = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
	if data.is_null() {
		return None;
	}
	// SAFETY: `CF_UNICODETEXT` data is a global memory handle.
	let locked = unsafe { GlobalLock(data) }.cast::<u16>();
	if locked.is_null() {
		return None;
	}
	// SAFETY: the handle is valid while the clipboard is open.
	let units = unsafe { GlobalSize(data) } / 2;
	// SAFETY: the locked block holds `units` UTF-16 code units.
	let wide = unsafe { slice::from_raw_parts(locked, units) };
	let len = wide.iter().position(|&unit| unit == 0).unwrap_or(units);
	let text = String::from_utf16_lossy(&wide[..len]).replace("\r\n", "\n");
	// SAFETY: balances the `GlobalLock` above.
	unsafe { GlobalUnlock(data) };
	Some(text)
}

/// Replaces the clipboard's contents with `text` (`\n` written as CRLF).
/// Does nothing when the clipboard cannot be opened.
pub fn set_text(owner: HWND, text: &str) {
	let wide: Vec<u16> = text
		.replace("\r\n", "\n")
		.replace('\n', "\r\n")
		.encode_utf16()
		.chain([0])
		.collect();
	let Some(_open) = Open::new(owner) else {
		return;
	};
	// SAFETY: plain allocation; checked for null below.
	let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) };
	if memory.is_null() {
		return;
	}
	// SAFETY: `memory` is a fresh movable block of `wide.len()` code units.
	let locked = unsafe { GlobalLock(memory) }.cast::<u16>();
	if locked.is_null() {
		// SAFETY: `memory` was never handed to the clipboard.
		unsafe { GlobalFree(memory) };
		return;
	}
	// SAFETY: the block holds `wide.len()` code units and does not overlap
	// `wide`.
	unsafe { ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len()) };
	// SAFETY: balances the `GlobalLock` above; the clipboard is open.
	let stored = unsafe {
		GlobalUnlock(memory);
		EmptyClipboard();
		SetClipboardData(u32::from(CF_UNICODETEXT), memory as HANDLE)
	};
	if stored.is_null() {
		// SAFETY: the clipboard did not take ownership of `memory`.
		unsafe { GlobalFree(memory) };
	}
}
