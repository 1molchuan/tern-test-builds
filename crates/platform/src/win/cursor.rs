//! [`Cursor::Custom`](crate::Cursor::Custom) as a Win32 cursor, drawn at
//! the window's scale.

use std::{cell::RefCell, collections::HashMap};

use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

use super::icon::cursor_from_pixels;
use crate::{CursorId, custom_cursor};

/// Custom cursor `id` turned `angle` for a window `scale` px per point,
/// drawn once per id, angle and scale and kept for the thread's life (a few
/// dozen small cursors at most). A hit reads no registry: `WM_SETCURSOR`
/// asks on every mouse move. `None` if it cannot be drawn.
pub fn custom(id: CursorId, angle: u16, scale: f64) -> Option<HICON> {
	thread_local! {
		static CUSTOM: RefCell<HashMap<(CursorId, u16, u64), HICON>> = RefCell::new(HashMap::new());
	}
	let key = (id, angle, scale.to_bits());
	CUSTOM.with(|cache| {
		if let Some(&cursor) = cache.borrow().get(&key) {
			return Some(cursor);
		}
		let look = id.image();
		let image = custom_cursor::image(&look, angle, scale)?;
		let hotspot = custom_cursor::hotspot_px(&look, image.scale);
		let cursor = cursor_from_pixels(image.width as i32, &image.pixels, hotspot)?;
		cache.borrow_mut().insert(key, cursor);
		Some(cursor)
	})
}
