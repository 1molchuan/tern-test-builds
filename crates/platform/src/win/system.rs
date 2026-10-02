//! System state: sleep, wake, lock and unlock (`WM_POWERBROADCAST`,
//! `WM_WTSSESSION_CHANGE`) as [`Event::Power`], the accent color
//! (`HKCU\Software\Microsoft\Windows\DWM\AccentColor`, else
//! `DwmGetColorizationColor`) and its changes, the displays
//! (`EnumDisplayMonitors`) and their changes, the idle time, the cursor
//! position and keeping the system awake (`SetThreadExecutionState`).
//!
//! Screen points are a monitor's virtual-screen pixels divided by its
//! scale (its effective DPI / 96), with the primary monitor's top-left at
//! the origin: every point of a display lies in its frame, but displays of
//! different scales may leave gaps or overlap in point space.

use std::{
	cell::{Cell, RefCell},
	mem, ptr,
};

use stencil_color::{Rgb8, Rgba};
use windows_sys::{
	Win32::{
		Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
		Graphics::{
			Dwm::DwmGetColorizationColor,
			Gdi::{
				EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
				MONITORINFO, MonitorFromPoint,
			},
		},
		System::{
			Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
			RemoteDesktop::{
				NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
				WTSUnRegisterSessionNotification,
			},
			SystemInformation::GetTickCount,
		},
		UI::{
			HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
			Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
			WindowsAndMessaging::{
				GetCursorPos, MONITORINFOF_PRIMARY, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
				WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
			},
		},
	},
	core::{BOOL, w},
};

use super::{
	menu::rgb,
	window::{Shared, user_dword},
};
use crate::{Display, Event, KeepAwake, Point, PowerEvent, Rect};

/// Points per inch at scale 1.
const BASE_DPI: f64 = 96.0;

/// The system state last reported to the app, to report changes only.
pub struct SystemState {
	/// The accent color.
	accent:   Cell<Option<Rgba>>,
	/// The displays.
	displays: RefCell<Vec<Display>>,
}

impl SystemState {
	/// The current accent color and displays.
	pub fn new() -> Self {
		Self { accent: Cell::new(accent_color()), displays: RefCell::new(displays()) }
	}

	/// Reads the accent color: the new one when it changed.
	fn accent_changed(&self) -> Option<Rgba> {
		let accent = accent_color()?;
		(self.accent.replace(Some(accent)) != Some(accent)).then_some(accent)
	}

	/// Enumerates the displays: whether any was added, removed, moved,
	/// resized or rescaled.
	fn displays_changed(&self) -> bool {
		let current = displays();
		if *self.displays.borrow() == current {
			return false;
		}
		tracing::debug!(count = current.len(), "display changed");
		self.displays.replace(current);
		true
	}
}

/// Asks for the session's lock and unlock notifications to `hwnd`.
pub fn attach(hwnd: HWND) {
	// SAFETY: registers this thread's window; fails harmlessly (no lock
	// events) when the session service is unavailable.
	if unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } == 0 {
		tracing::warn!("cannot register for session notifications");
	}
}

/// Stops the session notifications of the destroyed window.
pub fn detach(hwnd: HWND) {
	// SAFETY: unregisters this window; harmless when it never was.
	unsafe { WTSUnRegisterSessionNotification(hwnd) };
}

impl Shared {
	/// `WM_POWERBROADCAST`: sleep and automatic wake as [`Event::Power`].
	pub(super) fn power_broadcast(&self, wparam: WPARAM) {
		let event = match wparam as u32 {
			PBT_APMSUSPEND => PowerEvent::Suspend,
			PBT_APMRESUMEAUTOMATIC => PowerEvent::Resume,
			_ => return,
		};
		self.dispatch(Event::Power(event));
	}

	/// `WM_WTSSESSION_CHANGE`: the session locked or unlocked, as
	/// [`Event::Power`].
	pub(super) fn session_changed(&self, wparam: WPARAM) {
		let event = match wparam as u32 {
			WTS_SESSION_LOCK => PowerEvent::Lock,
			WTS_SESSION_UNLOCK => PowerEvent::Unlock,
			_ => return,
		};
		self.dispatch(Event::Power(event));
	}

	/// Reports a changed accent color ([`Event::AccentColor`]).
	pub(super) fn accent_changed(&self) {
		if let Some(accent) = self.system.accent_changed() {
			self.dispatch(Event::AccentColor(accent));
		}
	}

	/// Reports changed displays ([`Event::DisplaysChanged`]).
	pub(super) fn displays_changed(&self) {
		if self.system.displays_changed() {
			self.dispatch(Event::DisplaysChanged);
		}
	}
}

/// Seconds since the last keyboard or mouse input in the session.
pub fn idle_seconds() -> Option<f64> {
	let mut info = LASTINPUTINFO { cbSize: mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
	// SAFETY: `info` is sized and writable.
	if unsafe { GetLastInputInfo(&mut info) } == 0 {
		return None;
	}
	// SAFETY: plain query; both counts wrap every 49.7 days alike.
	let now = unsafe { GetTickCount() };
	Some(f64::from(now.wrapping_sub(info.dwTime)) / 1000.0)
}

/// The accent color (Settings → Personalization → Colors) as opaque sRGB:
/// DWM's `AccentColor` (`0xAABBGGRR`), else the colorization color
/// (`0xAARRGGBB`).
pub fn accent_color() -> Option<Rgba> {
	if let Some(color) = user_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor")) {
		// `0xAABBGGRR` is a `COLORREF` layout with alpha on top.
		return Some(rgb(color).into());
	}
	let mut color = 0u32;
	let mut opaque: BOOL = 0;
	// SAFETY: both pointers are writable.
	let status = unsafe { DwmGetColorizationColor(&mut color, &mut opaque) };
	// `Rgb8::from_u32` reads the low `0xRRGGBB` and ignores the alpha byte.
	if status < 0 {
		tracing::debug!(status, "cannot read the colorization color");
	}
	(status >= 0).then(|| Rgb8::from_u32(color).into())
}

/// The connected displays in screen points.
pub fn displays() -> Vec<Display> {
	/// Appends the display of `monitor` to the `Vec<Display>` at `data`.
	unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
		// SAFETY: `data` is the vector `displays` passed, borrowed for the
		// enumeration.
		let found = unsafe { &mut *(data as *mut Vec<Display>) };
		found.extend(display(monitor));
		1
	}
	let mut found: Vec<Display> = Vec::new();
	// SAFETY: enumerates every monitor synchronously; `found` outlives the
	// call.
	unsafe {
		EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(each), (&raw mut found) as LPARAM)
	};
	found
}

/// The pointer's position in screen points.
pub fn cursor_position() -> Option<Point> {
	let mut cursor = POINT { x: 0, y: 0 };
	// SAFETY: `cursor` is writable.
	if unsafe { GetCursorPos(&mut cursor) } == 0 {
		return None;
	}
	// SAFETY: plain query; the nearest monitor always exists.
	let scale = monitor_scale(unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) });
	Some(Point { x: f64::from(cursor.x) / scale, y: f64::from(cursor.y) / scale })
}

/// Keeps the system (and the display) awake while `keep` is set, for as long
/// as the window's thread runs; `None` lets it sleep again.
pub fn prevent_sleep(keep: Option<KeepAwake>) {
	let flags = match keep {
		None => ES_CONTINUOUS,
		Some(KeepAwake::System) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
		Some(KeepAwake::Display) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
	};
	// SAFETY: sets this thread's execution state.
	unsafe { SetThreadExecutionState(flags) };
}

/// `monitor` as a [`Display`].
fn display(monitor: HMONITOR) -> Option<Display> {
	// SAFETY: `MONITORINFO` is plain data; all-zero is valid.
	let mut info: MONITORINFO = unsafe { mem::zeroed() };
	info.cbSize = mem::size_of::<MONITORINFO>() as u32;
	// SAFETY: `info` is sized and writable.
	if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
		return None;
	}
	let scale = monitor_scale(monitor);
	Some(Display {
		frame: points(info.rcMonitor, scale),
		work_area: points(info.rcWork, scale),
		scale,
		primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
	})
}

/// Device pixels per point of `monitor` (its effective DPI / 96).
fn monitor_scale(monitor: HMONITOR) -> f64 {
	let (mut x, mut y) = (0u32, 0u32);
	// SAFETY: both pointers are writable.
	let status = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
	if status < 0 || x == 0 {
		1.0
	} else {
		f64::from(x) / BASE_DPI
	}
}

/// A virtual-screen pixel rect in points at `scale`.
fn points(rect: RECT, scale: f64) -> Rect {
	Rect {
		x:      f64::from(rect.left) / scale,
		y:      f64::from(rect.top) / scale,
		width:  f64::from(rect.right - rect.left) / scale,
		height: f64::from(rect.bottom - rect.top) / scale,
	}
}
