//! The custom frame of [`Chrome::Client`](crate::Chrome::Client) windows and
//! the DWM backdrop of windows with a [`Material`].
//!
//! The custom frame follows Windows Terminal's (`NonClientIslandWindow`):
//! `WM_NCCALCSIZE` lets default processing lay out the standard frame, then
//! gives the caption and top border to the client area ([`calc_size`]). The
//! side and bottom borders stay non-client, so they resize the window and
//! DWM keeps drawing the window's shadow (and its rounded corners on Windows
//! 11); the top edge resizes from a band of the border's thickness inside
//! the client area ([`hit_test`]). The frame is not extended into the client
//! area (`DwmExtendFrameIntoClientArea` margins stay 0): an extended frame
//! has DWM draw the system caption beneath translucent content, and an empty
//! caption is what makes DWM place the Snap Layouts flyout from
//! `WM_NCHITTEST`'s `HTMAXBUTTON`.
//!
//! The backdrop is `DWMWA_SYSTEMBACKDROP_TYPE` (Windows 11 22H2 and later),
//! drawn behind the whole window. It shows through the pixels a composition
//! swapchain leaves transparent in a window without a redirection surface
//! (`WS_EX_NOREDIRECTIONBITMAP`); `DWMWA_USE_IMMERSIVE_DARK_MODE` tints it
//! dark or light. Earlier versions refuse the attribute: the desktop shows
//! through sharp.

use std::{ffi::c_void, mem};

use windows_sys::Win32::{
	Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
	Graphics::{
		Dwm::{
			DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
			DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
			DwmSetWindowAttribute,
		},
		Gdi::ScreenToClient,
	},
	UI::{
		HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
		Shell::{
			ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE,
			ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
		},
		WindowsAndMessaging::{
			DefWindowProcW, GetClientRect, HTCLIENT, HTMAXBUTTON, HTTOP, HTTOPLEFT, HTTOPRIGHT,
			IsZoomed, NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SM_CYSIZEFRAME,
			SYSTEM_METRICS_INDEX, WM_NCCALCSIZE, WM_NCHITTEST,
		},
	},
};

use super::{input, window::monitor_rect};
use crate::{Backdrop, Material};

/// How far a maximized window stays off an edge holding an auto-hide
/// taskbar, so the pointer can still reach the edge and reveal it (Windows
/// Terminal's value).
const AUTOHIDE_GAP: i32 = 2;

/// The thickness of the resize border along one axis (`SM_CXSIZEFRAME` or
/// `SM_CYSIZEFRAME` plus the padded border) at `dpi`: how far a maximized
/// window overhangs its monitor, and the top resize band.
fn resize_border(dpi: u32, axis: SYSTEM_METRICS_INDEX) -> i32 {
	// SAFETY: plain system metric queries.
	unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) + GetSystemMetricsForDpi(axis, dpi) }
}

/// `WM_NCCALCSIZE` with a non-zero `wParam` for a custom-frame window:
/// default processing's client rect with the original top edge restored
/// (no caption, no top border). A maximized window's frame overhangs the
/// monitor by the border's thickness, so its top edge moves down by that
/// much, and it keeps [`AUTOHIDE_GAP`] off each edge of its monitor holding
/// an auto-hide taskbar. Returns what the message returns.
///
/// # Safety
///
/// `wparam` and `lparam` must be those of a `WM_NCCALCSIZE` sent to `hwnd`
/// with a non-zero `wparam` (`lparam` points to its `NCCALCSIZE_PARAMS`).
pub unsafe fn calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
	let params = lparam as *mut NCCALCSIZE_PARAMS;
	// SAFETY: the caller passes the message's writable parameters.
	let top = unsafe { (*params).rgrc[0].top };
	// SAFETY: default processing of the same message lays out the standard
	// frame in place.
	let result = unsafe { DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam) };
	if result != 0 {
		return result;
	}
	// SAFETY: as above; nothing else refers to the parameters meanwhile.
	let client = unsafe { &mut (*params).rgrc[0] };
	client.top = top;
	// SAFETY: plain queries of this window.
	let (zoomed, dpi) = unsafe { (IsZoomed(hwnd) != 0, GetDpiForWindow(hwnd)) };
	if zoomed {
		client.top += resize_border(dpi, SM_CYSIZEFRAME);
		let gap =
			autohide_edges(monitor_rect(hwnd, false)).map(|bar| if bar { AUTOHIDE_GAP } else { 0 });
		client.left += gap[0];
		client.top += gap[1];
		client.right -= gap[2];
		client.bottom -= gap[3];
	}
	0
}

/// Which edges of `monitor` (left, top, right, bottom) hold an auto-hide
/// taskbar.
fn autohide_edges(monitor: RECT) -> [bool; 4] {
	let mut state = APPBARDATA { cbSize: mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
	// SAFETY: `state` is sized; the message only reads `cbSize`.
	let flags = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut state) };
	if flags & ABS_AUTOHIDE as usize == 0 {
		return [false; 4];
	}
	[ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM].map(|edge| {
		let mut bar = APPBARDATA {
			cbSize: mem::size_of::<APPBARDATA>() as u32,
			uEdge: edge,
			rc: monitor,
			..Default::default()
		};
		// SAFETY: `bar` is sized and names an edge and monitor; the answer is
		// the auto-hide bar's window, or null.
		unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 }
	})
}

/// `WM_NCHITTEST` for a custom-frame window at the screen point packed in
/// `lparam`: default processing's answer outside the client area (the side
/// and bottom borders); inside it `HTTOP`, `HTTOPLEFT` or `HTTOPRIGHT` in a
/// band of the border's thickness along the top edge (not while maximized),
/// `HTMAXBUTTON` over `maximize` (client px), else `HTCLIENT`.
pub fn hit_test(hwnd: HWND, lparam: LPARAM, maximize: Option<RECT>) -> LRESULT {
	// SAFETY: default hit testing of this window at the same point.
	let hit = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, 0, lparam) };
	if hit != HTCLIENT as LRESULT {
		return hit;
	}
	let (x, y) = input::lparam_point(lparam);
	let mut point = POINT { x, y };
	let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
	// SAFETY: plain queries and conversions of this window.
	let (zoomed, dpi) = unsafe {
		ScreenToClient(hwnd, &mut point);
		GetClientRect(hwnd, &mut client);
		(IsZoomed(hwnd) != 0, GetDpiForWindow(hwnd))
	};
	if !zoomed && point.y < resize_border(dpi, SM_CYSIZEFRAME) {
		let corner = resize_border(dpi, SM_CXSIZEFRAME);
		let edge = if point.x < corner {
			HTTOPLEFT
		} else if point.x >= client.right - corner {
			HTTOPRIGHT
		} else {
			HTTOP
		};
		return edge as LRESULT;
	}
	let on_maximize = maximize.is_some_and(|rect| {
		point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
	});
	if on_maximize {
		HTMAXBUTTON as LRESULT
	} else {
		HTCLIENT as LRESULT
	}
}

/// The system backdrop for `backdrop` in a window of `material`: Mica
/// (`DWMSBT_MAINWINDOW`) for [`Material::Sidebar`], Acrylic
/// (`DWMSBT_TRANSIENTWINDOW`) for [`Material::Hud`] and for any blur (DWM
/// takes no radius), none for `Backdrop::Blur(0)`.
pub const fn backdrop_type(material: Material, backdrop: Backdrop) -> DWM_SYSTEMBACKDROP_TYPE {
	match backdrop {
		Backdrop::Material => match material {
			Material::Sidebar => DWMSBT_MAINWINDOW,
			Material::Hud => DWMSBT_TRANSIENTWINDOW,
		},
		Backdrop::Blur(0) => DWMSBT_NONE,
		Backdrop::Blur(_) => DWMSBT_TRANSIENTWINDOW,
	}
}

/// Has DWM draw `backdrop` behind `hwnd` (Windows 11 22H2 and later;
/// ignored before).
pub fn set_backdrop(hwnd: HWND, backdrop: DWM_SYSTEMBACKDROP_TYPE) {
	set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop);
}

/// Asks for rounded corners (Windows 11; ignored before), which Windows 11
/// may otherwise skip for a window whose frame the app lays out.
pub fn round_corners(hwnd: HWND) {
	set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
}

/// Sets the DWM attribute `attribute` of `hwnd` to the `i32` `value`; a
/// system without the attribute leaves the window as it was.
fn set_attribute(hwnd: HWND, attribute: i32, value: &i32) {
	// SAFETY: both attributes take one 32-bit enum value, whose size is
	// passed.
	unsafe {
		DwmSetWindowAttribute(
			hwnd,
			attribute as u32,
			(value as *const i32).cast::<c_void>(),
			mem::size_of::<i32>() as u32,
		)
	};
}
