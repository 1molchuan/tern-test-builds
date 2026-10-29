//! [`Cursor::Rotate`](crate::Cursor::Rotate) as a Win32 cursor, drawn at
//! the window's scale.

use std::{cell::RefCell, collections::HashMap};

use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

use super::tray::cursor_from_pixels;
use crate::rotate_cursor;

/// The rotate cursor turned `degrees` for a window `scale` px per point,
/// drawn once per angle and pixel size and kept for the thread's life (a
/// few dozen small cursors at most). `None` if it cannot be drawn.
pub fn rotate(degrees: u16, scale: f64) -> Option<HICON> {
	thread_local! {
		static ROTATE: RefCell<HashMap<(u16, u32), HICON>> = RefCell::new(HashMap::new());
	}
	let side = (f64::from(rotate_cursor::SIZE) * scale).ceil() as u32;
	ROTATE.with(|cache| {
		if let Some(&cursor) = cache.borrow().get(&(degrees, side)) {
			return Some(cursor);
		}
		let image = rotate_cursor::image(degrees, scale)?;
		let hotspot = (f64::from(rotate_cursor::HOTSPOT) * image.scale).round() as u32;
		let cursor = cursor_from_pixels(image.width as i32, &image.pixels, hotspot)?;
		cache.borrow_mut().insert((degrees, side), cursor);
		Some(cursor)
	})
}
