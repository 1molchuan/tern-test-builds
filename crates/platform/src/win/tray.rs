//! The window's notification-area (tray) icon: `Shell_NotifyIconW` with
//! `NOTIFYICON_VERSION_4` callbacks ([`WM_TRAY`]), an icon from the
//! [`Tray`]'s [`Image`](crate::Image) (template images white on a dark
//! taskbar, black on a light one) or the window class's (the app's) icon,
//! and the tooltip.
//! The notification area shows no text next to icons: [`Tray::title`] is not
//! shown.

use std::{mem, ptr};

use stencil_color::{PremulRgba, Rgb8, Rgba8};
use windows_sys::{
	Win32::{
		Foundation::HWND,
		Graphics::Gdi::{CreateBitmap, DeleteObject},
		UI::{
			Shell::{
				NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
				NIM_SETVERSION, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
				Shell_NotifyIconW,
			},
			WindowsAndMessaging::{
				CreateIconIndirect, DestroyIcon, GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW,
				GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
			},
		},
	},
	core::w,
};

use super::{
	menu::{dib, resample},
	window::{WM_TRAY, personalize},
};
use crate::{Menu, Tray};

/// The icon's id among this window's notification icons (there is one).
const ID: u32 = 1;

/// A shown tray icon; dropping it removes the icon.
pub struct TrayIcon {
	/// The window receiving [`WM_TRAY`].
	hwnd:  HWND,
	/// What it shows.
	tray:  Tray,
	/// The icon handle: created from `tray.icon` (owned) or the class icon.
	icon:  HICON,
	/// `icon` was created here and must be destroyed.
	owned: bool,
	/// The taskbar was light when a template icon was tinted.
	light: bool,
}

impl TrayIcon {
	/// Adds `tray` to the notification area for `hwnd`.
	pub fn new(hwnd: HWND, tray: &Tray) -> Self {
		let mut icon = Self {
			hwnd,
			tray: tray.clone(),
			icon: ptr::null_mut(),
			owned: false,
			light: light_taskbar(),
		};
		icon.load_icon();
		icon.add();
		icon
	}

	/// Shows `tray` instead (the icon is rebuilt only when its image changed).
	pub fn set(&mut self, tray: &Tray) {
		let rebuild = self.tray.icon != tray.icon;
		self.tray = tray.clone();
		if rebuild {
			self.load_icon();
		}
		self.update();
	}

	/// Adds the icon (again: the taskbar was recreated after Explorer
	/// restarted) and asks for version-4 callbacks.
	pub fn add(&self) {
		if self.notify(NIM_ADD) {
			if !self.notify(NIM_SETVERSION) {
				tracing::debug!("cannot set the tray icon version");
			}
		} else {
			tracing::warn!("cannot add the tray icon");
		}
	}

	/// Re-tints a template icon when the taskbar theme flipped.
	pub fn theme_changed(&mut self) {
		let light = light_taskbar();
		if self.light == light {
			return;
		}
		self.light = light;
		if self.tray.icon.as_ref().is_some_and(|image| image.template) {
			self.load_icon();
			self.update();
		}
	}

	/// The icon's menu.
	pub const fn menu(&self) -> Option<&Menu> {
		self.tray.menu.as_ref()
	}

	/// Pushes the current icon and tooltip (adding the icon if it is gone).
	fn update(&self) {
		if !self.notify(NIM_MODIFY) {
			self.add();
		}
	}

	/// Replaces the icon handle with one built from `tray.icon`, or the
	/// window class's small icon (the app's icon, see
	/// [`icon`](super::icon)), else its large one.
	fn load_icon(&mut self) {
		self.release_icon();
		if let Some(icon) = self
			.tray
			.icon
			.as_ref()
			.and_then(|image| icon(image, self.light))
		{
			self.icon = icon;
			self.owned = true;
		} else {
			// SAFETY: plain class queries; class icons are shared, not owned.
			self.icon = unsafe {
				match GetClassLongPtrW(self.hwnd, GCLP_HICONSM) {
					0 => GetClassLongPtrW(self.hwnd, GCLP_HICON),
					small => small,
				}
			} as HICON;
			self.owned = false;
		}
	}

	/// Destroys an owned icon handle.
	fn release_icon(&mut self) {
		if self.owned && !self.icon.is_null() {
			// SAFETY: the icon was created by `CreateIconIndirect` here.
			unsafe { DestroyIcon(self.icon) };
		}
		self.icon = ptr::null_mut();
		self.owned = false;
	}

	/// Sends `message` about this icon; whether it succeeded.
	fn notify(&self, message: NOTIFY_ICON_MESSAGE) -> bool {
		// SAFETY: `NOTIFYICONDATAW` is plain data; all-zero is valid.
		let mut data: NOTIFYICONDATAW = unsafe { mem::zeroed() };
		data.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
		data.hWnd = self.hwnd;
		data.uID = ID;
		data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
		data.uCallbackMessage = WM_TRAY;
		data.hIcon = self.icon;
		data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
		let tip = self.tray.tooltip.as_deref().unwrap_or_default();
		let len = tip_len(tip, data.szTip.len() - 1);
		for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16().take(len)) {
			*slot = unit;
		}
		// SAFETY: `data` is sized and names this window's icon.
		unsafe { Shell_NotifyIconW(message, &data) != 0 }
	}
}

impl Drop for TrayIcon {
	fn drop(&mut self) {
		self.notify(NIM_DELETE);
		self.release_icon();
	}
}

/// UTF-16 units of `text` that fit in `max` without splitting a surrogate
/// pair.
fn tip_len(text: &str, max: usize) -> usize {
	let mut len = 0;
	for ch in text.chars() {
		if len + ch.len_utf16() > max {
			break;
		}
		len += ch.len_utf16();
	}
	len
}

/// Whether the taskbar uses the light theme
/// (`HKCU\…\Themes\Personalize\SystemUsesLightTheme` is 1; dark before
/// Windows 10 1903, which lacks the value).
fn light_taskbar() -> bool {
	personalize(w!("SystemUsesLightTheme")) == Some(1)
}

/// A small icon (`SM_CXSMICON` square) of `image`, fitted and centered;
/// template images white on a dark taskbar, black on a light one.
fn icon(image: &crate::Image, light: bool) -> Option<HICON> {
	// SAFETY: plain system metric query.
	let side = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(1);
	let fit = f64::from(side) / f64::from(image.width.max(image.height).max(1));
	let width = ((f64::from(image.width) * fit).round() as i32).clamp(1, side);
	let height = ((f64::from(image.height) * fit).round() as i32).clamp(1, side);
	let rect = ((side - width) / 2, (side - height) / 2, width, height);
	let tint = if light { Rgb8::BLACK } else { Rgb8::WHITE };
	let straight = |color: PremulRgba| color.unpremultiply().to_rgba8();
	let pixels = resample(image, side, side, rect, tint, straight)?;
	icon_from_pixels(side, &pixels)
}

/// A `side`-square icon of straight-alpha `pixels` (top-down rows): the
/// alpha channel is its mask.
pub fn icon_from_pixels(side: i32, pixels: &[Rgba8]) -> Option<HICON> {
	from_pixels(side, pixels, None)
}

/// A `side`-square cursor (an `HCURSOR`) of straight-alpha `pixels`
/// (top-down rows) with its hotspot `hotspot` px right of and below the
/// top-left: the alpha channel is its mask.
pub fn cursor_from_pixels(side: i32, pixels: &[Rgba8], hotspot: u32) -> Option<HICON> {
	from_pixels(side, pixels, Some(hotspot))
}

/// [`icon_from_pixels`], or with a `hotspot` [`cursor_from_pixels`].
fn from_pixels(side: i32, pixels: &[Rgba8], hotspot: Option<u32>) -> Option<HICON> {
	let color = dib(side, side, pixels)?;
	// A monochrome mask of zeros: the color bitmap's alpha decides.
	let stride = (side as usize).div_ceil(16) * 2;
	let zeros = vec![0u8; stride * side as usize];
	// SAFETY: `zeros` holds `side` word-aligned 1-bpp rows.
	let mask = unsafe { CreateBitmap(side, side, 1, 1, zeros.as_ptr().cast()) };
	let info = ICONINFO {
		fIcon:    i32::from(hotspot.is_none()),
		xHotspot: hotspot.unwrap_or(0),
		yHotspot: hotspot.unwrap_or(0),
		hbmMask:  mask,
		hbmColor: color,
	};
	// SAFETY: `info` names live bitmaps, which the icon copies; both are
	// deleted afterwards.
	let icon = unsafe {
		let icon = CreateIconIndirect(&info);
		DeleteObject(color);
		if !mask.is_null() {
			DeleteObject(mask);
		}
		icon
	};
	(!icon.is_null()).then_some(icon)
}
