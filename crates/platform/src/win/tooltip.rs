//! Native tooltip: one common-controls tooltip tool covering the client
//! area, its text swapped as the app's hovered `title` changes.

use std::{mem, ptr};

use windows_sys::Win32::{
	Foundation::{HINSTANCE, HWND, RECT},
	UI::{
		Controls::{
			ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TOOLTIPS_CLASSW,
			TTF_SUBCLASS, TTM_ACTIVATE, TTM_ADDTOOLW, TTM_NEWTOOLRECTW, TTM_POP, TTM_SETMAXTIPWIDTH,
			TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
		},
		WindowsAndMessaging::{
			CW_USEDEFAULT, CreateWindowExW, DestroyWindow, GetClientRect, SendMessageW, WS_EX_TOPMOST,
			WS_POPUP,
		},
	},
};

/// Tool id of the client-area tool.
const TOOL: usize = 1;
/// Widest tooltip before wrapping, in points.
const MAX_WIDTH: f64 = 400.0;

/// The tooltip control of the window.
pub struct Tooltip {
	/// The tooltip window.
	hwnd:  HWND,
	/// The window the tool covers.
	owner: HWND,
	/// Text currently shown (`None`: deactivated).
	text:  Option<String>,
}

impl Tooltip {
	/// Creates the (inactive) tooltip for `owner`'s client area; `None` when
	/// the control cannot be created.
	pub fn new(owner: HWND, instance: HINSTANCE) -> Option<Self> {
		let classes = INITCOMMONCONTROLSEX {
			dwSize: mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
			dwICC:  ICC_BAR_CLASSES,
		};
		// SAFETY: `classes` is sized; registering classes twice is harmless.
		unsafe { InitCommonControlsEx(&classes) };
		// SAFETY: a popup owned by `owner` on this thread; checked below.
		let hwnd = unsafe {
			CreateWindowExW(
				WS_EX_TOPMOST,
				TOOLTIPS_CLASSW,
				ptr::null(),
				WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
				CW_USEDEFAULT,
				CW_USEDEFAULT,
				CW_USEDEFAULT,
				CW_USEDEFAULT,
				owner,
				ptr::null_mut(),
				instance,
				ptr::null(),
			)
		};
		if hwnd.is_null() {
			return None;
		}
		let tooltip = Self { hwnd, owner, text: None };
		let mut info = tooltip.info();
		info.uFlags = TTF_SUBCLASS;
		let mut empty = [0u16];
		info.lpszText = empty.as_mut_ptr();
		// SAFETY: `info` is a valid tool description; the control copies it.
		let added = unsafe { SendMessageW(hwnd, TTM_ADDTOOLW, 0, (&raw const info) as isize) } != 0;
		if !added {
			// SAFETY: the control was created above and is not referenced.
			unsafe { DestroyWindow(hwnd) };
			return None;
		}
		// SAFETY: plain messages to the control.
		unsafe { SendMessageW(hwnd, TTM_ACTIVATE, 0, 0) };
		Some(tooltip)
	}

	/// Shows `text` after the usual hover delay, or hides the tooltip
	/// (`None`). Unchanged text keeps the control's hover timer running.
	pub fn set(&mut self, text: Option<&str>, scale: f64) {
		if self.text.as_deref() == text {
			return;
		}
		self.text = text.map(str::to_owned);
		// SAFETY: plain message to the control.
		unsafe { SendMessageW(self.hwnd, TTM_POP, 0, 0) };
		let Some(text) = text else {
			// SAFETY: plain message to the control.
			unsafe { SendMessageW(self.hwnd, TTM_ACTIVATE, 0, 0) };
			return;
		};
		let mut wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
		let mut info = self.info();
		info.lpszText = wide.as_mut_ptr();
		let width = (MAX_WIDTH * scale).round() as isize;
		// SAFETY: `info` names the tool added in `new`; the control copies the
		// NUL-terminated text.
		unsafe {
			SendMessageW(self.hwnd, TTM_SETMAXTIPWIDTH, 0, width);
			SendMessageW(self.hwnd, TTM_UPDATETIPTEXTW, 0, (&raw const info) as isize);
			SendMessageW(self.hwnd, TTM_ACTIVATE, 1, 0);
		}
	}

	/// Keeps the tool covering the whole client area after a resize.
	pub fn resize(&self) {
		let info = self.info();
		// SAFETY: `info` names the tool added in `new`.
		unsafe { SendMessageW(self.hwnd, TTM_NEWTOOLRECTW, 0, (&raw const info) as isize) };
	}

	/// The tool description: id, owner and the owner's client rect. `cbSize`
	/// omits `lpReserved` so common controls 5 (no visual-styles manifest)
	/// accepts it as well as version 6.
	fn info(&self) -> TTTOOLINFOW {
		// SAFETY: `TTTOOLINFOW` is plain data; all-zero is valid.
		let mut info: TTTOOLINFOW = unsafe { mem::zeroed() };
		info.cbSize = (mem::size_of::<TTTOOLINFOW>() - mem::size_of::<usize>()) as u32;
		info.hwnd = self.owner;
		info.uId = TOOL;
		let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
		// SAFETY: `owner` is a live window of this thread.
		unsafe { GetClientRect(self.owner, &mut rect) };
		info.rect = rect;
		info
	}
}
