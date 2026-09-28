//! Native Win32 menus built from resolved [`Entry`] rows: the window's menu
//! bar, context menus and the tray menu, plus the 32-bpp bitmaps of menu and
//! tray icons.
//!
//! Every [`Item`] gets a 16-bit command id indexing the menu's own command
//! table (so the bar's `WM_COMMAND` ids and a popup's `TrackPopupMenuEx`
//! result never mix), tagged with the menu's generation: a `WM_COMMAND`
//! still queued from a replaced menu bar runs the item chosen, never one of
//! its successor. A menu holds at most 4095 items. Menus show the label, a
//! tab and the accelerator's PC label, check marks (a dot for radio items),
//! headers as disabled rows and icons as `hbmpItem` bitmaps (built at the
//! window's scale when the menu is installed). Win32 menus have no
//! secondary text or per-item hover help: [`Item::sublabel`] and
//! [`Item::tooltip`] are not shown. A share row is one item opening the
//! share sheet ([`Chosen::Share`]).

use std::{ffi::c_void, mem, ptr};

use windows_sys::Win32::{
	Foundation::{HWND, POINT},
	Graphics::Gdi::{
		BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_MENUTEXT, CreateDIBSection, DIB_RGB_COLORS,
		DeleteObject, GetSysColor, HBITMAP,
	},
	UI::WindowsAndMessaging::{
		CreateMenu, CreatePopupMenu, DestroyMenu, HMENU, InsertMenuItemW, MENUITEMINFOW, MFS_CHECKED,
		MFS_DISABLED, MFT_RADIOCHECK, MFT_SEPARATOR, MFT_STRING, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID,
		MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
	},
};

use crate::{
	Check, Image, ShareData,
	conventions::Keymap,
	menu::{Command, Entry, Item},
};

/// Low bits of a command id: the item's index plus one. The high bits hold
/// the menu's generation.
const INDEX_BITS: u32 = 12;
/// Distinct generations (the id's remaining 4 bits).
const GENERATIONS: u16 = 1 << (16 - INDEX_BITS);

/// What choosing a native menu item does.
#[derive(Clone, Debug)]
pub enum Chosen {
	/// Run an item's command.
	Command(Command),
	/// Open the share sheet for a share row's data.
	Share(ShareData),
}

/// A window's installed menu: its rows (matched against unconsumed
/// key-downs) and the menu bar built from them.
pub struct MenuBar {
	/// The resolved rows.
	pub entries: Vec<Entry>,
	/// The `HMENU` shown as the window's menu bar.
	pub native:  NativeMenu,
}

/// A built `HMENU` with its command table and the icon bitmaps it shows
/// (menus do not own `hbmpItem` bitmaps); dropping it destroys all three.
pub struct NativeMenu {
	/// The menu (a bar or a popup), with its submenus.
	handle:     HMENU,
	/// Item icons.
	bitmaps:    Vec<HBITMAP>,
	/// What choosing index `n` does, at `n - 1`.
	commands:   Vec<Chosen>,
	/// Tag in the high bits of every id (below [`GENERATIONS`]).
	generation: u16,
}

impl NativeMenu {
	/// A menu bar of `entries` (icons at `scale` px per point) whose ids
	/// carry `generation` (wrapped below [`GENERATIONS`]).
	pub fn bar(entries: &[Entry], scale: f64, generation: u16) -> Self {
		// SAFETY: plain menu creation.
		Self::build(unsafe { CreateMenu() }, entries, scale, generation % GENERATIONS)
	}

	/// A popup (context or tray) menu of `entries`.
	pub fn popup(entries: &[Entry], scale: f64) -> Self {
		// SAFETY: plain menu creation.
		Self::build(unsafe { CreatePopupMenu() }, entries, scale, 0)
	}

	/// Fills `handle` with `entries`.
	fn build(handle: HMENU, entries: &[Entry], scale: f64, generation: u16) -> Self {
		let mut menu = Self { handle, bitmaps: Vec::new(), commands: Vec::new(), generation };
		if !handle.is_null() {
			menu.fill(handle, entries, scale);
		}
		menu
	}

	/// The menu handle.
	pub const fn handle(&self) -> HMENU {
		self.handle
	}

	/// What item id `id` (a `WM_COMMAND` low word or a `TPM_RETURNCMD`
	/// result) does.
	pub fn command(&self, id: usize) -> Option<&Chosen> {
		if id >> INDEX_BITS != usize::from(self.generation) {
			return None;
		}
		let index = id & ((1 << INDEX_BITS) - 1);
		self.commands.get(index.checked_sub(1)?)
	}

	/// Shows the menu as a popup at `screen` (px) aligned by `align`
	/// (`TPM_*` alignment flags) and returns what the chosen item does after
	/// it closes. Runs a modal loop.
	pub fn track(&self, owner: HWND, screen: POINT, align: u32) -> Option<Chosen> {
		// SAFETY: `handle` is a live popup menu owned by `self`; `owner` is
		// this thread's window. With `TPM_RETURNCMD` the chosen id is returned
		// instead of posted.
		let chosen = unsafe {
			TrackPopupMenuEx(
				self.handle,
				TPM_RETURNCMD | TPM_RIGHTBUTTON | align,
				screen.x,
				screen.y,
				owner,
				ptr::null(),
			)
		};
		self.command(usize::try_from(chosen).ok()?).cloned()
	}

	/// Appends `entries` to `menu`, creating submenus.
	fn fill(&mut self, menu: HMENU, entries: &[Entry], scale: f64) {
		let mut position = 0;
		for entry in entries {
			// SAFETY: `MENUITEMINFOW` is plain data; all-zero is valid.
			let mut info: MENUITEMINFOW = unsafe { mem::zeroed() };
			info.cbSize = mem::size_of::<MENUITEMINFOW>() as u32;
			let mut text: Vec<u16> = Vec::new();
			match entry {
				Entry::Separator => {
					info.fMask = MIIM_FTYPE;
					info.fType = MFT_SEPARATOR;
				},
				Entry::Header(label) => {
					text = wide(label);
					info.fMask = MIIM_STRING | MIIM_STATE;
					info.fState = MFS_DISABLED;
				},
				Entry::Share(share) => {
					let Some(id) = self.push(Chosen::Share(share.data.clone())) else {
						continue;
					};
					text = wide(&share.label);
					info.fMask = MIIM_ID | MIIM_STRING | MIIM_FTYPE;
					info.wID = id;
					info.fType = MFT_STRING;
				},
				Entry::Item(item) => {
					let Some(id) = self.push(Chosen::Command(item.command.clone())) else {
						continue;
					};
					text = wide(&item_text(item));
					info.fMask = MIIM_ID | MIIM_STRING | MIIM_STATE | MIIM_FTYPE;
					info.wID = id;
					info.fType = if matches!(item.check, Some(Check::Radio(_))) {
						MFT_RADIOCHECK
					} else {
						MFT_STRING
					};
					if !item.enabled {
						info.fState |= MFS_DISABLED;
					}
					if item.check.is_some_and(Check::is_on) {
						info.fState |= MFS_CHECKED;
					}
					let bitmap = item.icon.as_ref().and_then(|icon| menu_bitmap(icon, scale));
					if let Some(bitmap) = bitmap {
						self.bitmaps.push(bitmap);
						info.fMask |= MIIM_BITMAP;
						info.hbmpItem = bitmap;
					}
				},
				Entry::Branch(branch) => {
					// SAFETY: plain menu creation; it is owned by `menu` once
					// inserted (and destroyed with it).
					let sub = unsafe { CreatePopupMenu() };
					if sub.is_null() {
						continue;
					}
					self.fill(sub, &branch.entries, scale);
					text = wide(&branch.label);
					info.fMask = MIIM_SUBMENU | MIIM_STRING | MIIM_STATE;
					info.hSubMenu = sub;
					if !branch.enabled {
						info.fState = MFS_DISABLED;
					}
				},
			}
			if !text.is_empty() {
				info.dwTypeData = text.as_mut_ptr();
			}
			// SAFETY: `info` is sized and its text buffer outlives the call
			// (the menu copies it).
			let inserted = unsafe { InsertMenuItemW(menu, position, 1, &info) } != 0;
			if inserted {
				position += 1;
			} else if !info.hSubMenu.is_null() {
				// SAFETY: the submenu was not adopted by `menu`.
				unsafe { DestroyMenu(info.hSubMenu) };
			}
		}
	}

	/// Registers `chosen`; its id, or `None` once the indices run out.
	fn push(&mut self, chosen: Chosen) -> Option<u32> {
		let index = u32::try_from(self.commands.len() + 1)
			.ok()
			.filter(|&index| index < 1 << INDEX_BITS)?;
		self.commands.push(chosen);
		Some((u32::from(self.generation) << INDEX_BITS) | index)
	}
}

impl Drop for NativeMenu {
	fn drop(&mut self) {
		// SAFETY: the menu and bitmaps are owned by `self`; destroying a menu
		// destroys its submenus. A menu still attached to a window must have
		// been detached (`SetMenu(hwnd, null)`) first.
		unsafe {
			if !self.handle.is_null() {
				DestroyMenu(self.handle);
			}
			for &bitmap in &self.bitmaps {
				DeleteObject(bitmap);
			}
		}
	}
}

/// A row's text: the label, then a tab and the accelerator right-aligned.
fn item_text(item: &Item) -> String {
	match item.accelerator {
		Some(accelerator) => format!("{}\t{}", item.label, accelerator.label(Keymap::Pc)),
		None => item.label.clone(),
	}
}

/// NUL-terminated UTF-16.
pub fn wide(text: &str) -> Vec<u16> {
	text.encode_utf16().chain([0]).collect()
}

/// The `[r, g, b]` of a `COLORREF` (`0x00BBGGRR`).
pub const fn rgb(color: u32) -> [u8; 3] {
	[(color & 0xff) as u8, ((color >> 8) & 0xff) as u8, ((color >> 16) & 0xff) as u8]
}

/// A menu item bitmap of `image` at its point size times `scale`: 32-bpp
/// premultiplied top-down BGRA (what menus alpha-blend), template images
/// tinted with the menu text color.
fn menu_bitmap(image: &Image, scale: f64) -> Option<HBITMAP> {
	// SAFETY: plain system color query.
	let tint = rgb(unsafe { GetSysColor(COLOR_MENUTEXT) });
	let points = |px: u32| f64::from(px) / image.scale.max(f64::MIN_POSITIVE);
	let size = |px: u32| ((points(px) * scale).round() as i32).clamp(1, 256);
	let (width, height) = (size(image.width), size(image.height));
	let pixels = bgra(image, width, height, (0, 0, width, height), tint, true)?;
	dib(width, height, &pixels)
}

/// A 32-bpp top-down DIB section holding `pixels` (BGRA rows).
pub fn dib(width: i32, height: i32, pixels: &[u8]) -> Option<HBITMAP> {
	// SAFETY: `BITMAPINFO` is plain data; all-zero is valid.
	let mut info: BITMAPINFO = unsafe { mem::zeroed() };
	info.bmiHeader = BITMAPINFOHEADER {
		biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
		biWidth: width,
		biHeight: -height,
		biPlanes: 1,
		biBitCount: 32,
		biCompression: BI_RGB,
		..info.bmiHeader
	};
	let mut bits: *mut c_void = ptr::null_mut();
	// SAFETY: `info` describes a 32-bpp top-down bitmap; the section's memory
	// is returned in `bits`.
	let bitmap = unsafe {
		CreateDIBSection(ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0)
	};
	if bitmap.is_null() || bits.is_null() {
		return None;
	}
	// SAFETY: the section holds `width * height * 4` bytes (32-bpp rows need
	// no padding), which is `pixels.len()`.
	unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len()) };
	Some(bitmap)
}

/// `image` resampled (area-weighted on premultiplied color) into the
/// `(x, y, width, height)` rect of a transparent `canvas_width` ×
/// `canvas_height` BGRA canvas; template images take the color `tint`.
/// Premultiplied when `premultiply` (menu bitmaps), straight alpha
/// otherwise (icons). `None` when `image` has no pixels or too few bytes.
pub fn bgra(
	image: &Image,
	canvas_width: i32,
	canvas_height: i32,
	(left, top, width, height): (i32, i32, i32, i32),
	tint: [u8; 3],
	premultiply: bool,
) -> Option<Vec<u8>> {
	let (src_w, src_h) = (image.width as usize, image.height as usize);
	if src_w == 0 || src_h == 0 || image.rgba.len() < src_w * src_h * 4 {
		return None;
	}
	let canvas_w = usize::try_from(canvas_width).ok()?;
	let canvas_h = usize::try_from(canvas_height).ok()?;
	let mut out = vec![0u8; canvas_w * canvas_h * 4];
	let sx = src_w as f64 / f64::from(width.max(1));
	let sy = src_h as f64 / f64::from(height.max(1));
	for y in 0..height {
		let Ok(row) = usize::try_from(top + y) else {
			continue;
		};
		if row >= canvas_h {
			break;
		}
		let (y0, y1) = (f64::from(y) * sy, f64::from(y + 1) * sy);
		for x in 0..width {
			let Ok(col) = usize::try_from(left + x) else {
				continue;
			};
			if col >= canvas_w {
				break;
			}
			let (x0, x1) = (f64::from(x) * sx, f64::from(x + 1) * sx);
			let [r, g, b, a] = average(image, tint, (x0, x1), (y0, y1));
			let at = (row * canvas_w + col) * 4;
			let (r, g, b) = if premultiply || a <= 0.0 {
				(r, g, b)
			} else {
				(r / a, g / a, b / a)
			};
			let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
			out[at..at + 4].copy_from_slice(&[byte(b), byte(g), byte(r), byte(a)]);
		}
	}
	Some(out)
}

/// The coverage-weighted premultiplied `[r, g, b, a]` (0–1) of the source
/// pixels under `[x0, x1) × [y0, y1)`.
fn average(image: &Image, tint: [u8; 3], (x0, x1): (f64, f64), (y0, y1): (f64, f64)) -> [f64; 4] {
	let width = image.width as usize;
	let last_x = (width - 1) as f64;
	let last_y = f64::from(image.height - 1);
	let mut sum = [0.0; 4];
	let mut total = 0.0;
	let mut y = y0.floor().min(last_y);
	while y < y1 && y <= last_y {
		let wy = (y + 1.0).min(y1) - y.max(y0);
		let mut x = x0.floor().min(last_x);
		while x < x1 && x <= last_x {
			let weight = wy * ((x + 1.0).min(x1) - x.max(x0));
			let at = (y as usize * width + x as usize) * 4;
			let px = &image.rgba[at..at + 4];
			let alpha = f64::from(px[3]) / 255.0;
			let color = if image.template {
				tint
			} else {
				[px[0], px[1], px[2]]
			};
			for (channel, &value) in sum.iter_mut().zip(&color) {
				*channel += weight * alpha * f64::from(value) / 255.0;
			}
			sum[3] += weight * alpha;
			total += weight;
			x += 1.0;
		}
		y += 1.0;
	}
	if total > 0.0 {
		sum.map(|channel| channel / total)
	} else {
		sum
	}
}
