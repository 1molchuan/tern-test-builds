//! Pointer cursors: named shapes through `wp_cursor_shape_v1`, else the
//! user's cursor theme (`$XCURSOR_THEME`, `$XCURSOR_SIZE`) drawn on a cursor
//! surface at the window's scale.

use std::cell::RefCell;

use wayland_client::{
	Connection,
	protocol::{wl_shm::WlShm, wl_surface::WlSurface},
};
use wayland_cursor::CursorTheme;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use super::shared::Shared;
use crate::Cursor;

/// Theme cursors' size in points when `$XCURSOR_SIZE` is unset.
const DEFAULT_SIZE: u32 = 24;

/// The cursor theme fallback's state.
pub struct Cursors {
	/// The connection themes load buffers on.
	conn:    Connection,
	/// Shared memory for theme buffers (`None`: no fallback).
	shm:     Option<WlShm>,
	/// Loaded themes by pixel size.
	themes:  RefCell<Vec<(u32, CursorTheme)>>,
	/// The surface theme cursors are drawn on.
	surface: RefCell<Option<WlSurface>>,
}

impl Cursors {
	/// Nothing loaded yet.
	pub fn new(conn: &Connection, shm: Option<WlShm>) -> Self {
		Self {
			conn: conn.clone(),
			shm,
			themes: RefCell::new(Vec::new()),
			surface: RefCell::new(None),
		}
	}

	/// Shows `cursor` over the window under the pointer.
	pub fn apply(&self, shared: &Shared, cursor: Cursor) {
		let seat = &shared.seat;
		let pointer = seat.pointer.borrow();
		let Some(pointer) = pointer.as_ref() else {
			return;
		};
		let serial = seat.enter_serial.get();
		if cursor == Cursor::Hidden {
			pointer.set_cursor(serial, None, 0, 0);
			return;
		}
		if let Some(device) = seat.shape.borrow().as_ref() {
			device.set_shape(serial, shape(cursor));
			return;
		}
		let scale = seat
			.pointer_focus
			.get()
			.and_then(|id| shared.window(id))
			.map_or(1, |win| win.scale().ceil() as u32)
			.max(1);
		let size = std::env::var("XCURSOR_SIZE")
			.ok()
			.and_then(|size| size.parse().ok())
			.unwrap_or(DEFAULT_SIZE)
			* scale;
		let Some(shm) = &self.shm else {
			return;
		};
		let mut themes = self.themes.borrow_mut();
		if !themes.iter().any(|(s, _)| *s == size) {
			let Ok(theme) = CursorTheme::load(&self.conn, shm.clone(), size) else {
				return;
			};
			themes.push((size, theme));
		}
		let Some((_, theme)) = themes.iter_mut().find(|(s, _)| *s == size) else {
			return;
		};
		let name = name(cursor);
		let found = if theme.get_cursor(name).is_some() {
			name
		} else if theme.get_cursor("default").is_some() {
			"default"
		} else {
			"left_ptr"
		};
		let Some(image) = theme.get_cursor(found).map(|c| &c[0]) else {
			return;
		};
		let (width, height) = image.dimensions();
		let (x, y) = image.hotspot();
		let mut surface = self.surface.borrow_mut();
		let surface =
			surface.get_or_insert_with(|| shared.globals.compositor.create_surface(&shared.qh, 0));
		surface.set_buffer_scale(scale as i32);
		surface.attach(Some(&**image), 0, 0);
		surface.damage_buffer(0, 0, width as i32, height as i32);
		surface.commit();
		pointer.set_cursor(serial, Some(&*surface), (x / scale) as i32, (y / scale) as i32);
	}
}

/// The cursor-shape protocol's shape for `cursor`.
const fn shape(cursor: Cursor) -> Shape {
	match cursor {
		Cursor::Arrow | Cursor::Hidden => Shape::Default,
		Cursor::ContextMenu => Shape::ContextMenu,
		Cursor::Help => Shape::Help,
		Cursor::Pointer => Shape::Pointer,
		Cursor::Progress => Shape::Progress,
		Cursor::Wait => Shape::Wait,
		Cursor::Cell => Shape::Cell,
		Cursor::Crosshair => Shape::Crosshair,
		Cursor::Text => Shape::Text,
		Cursor::VerticalText => Shape::VerticalText,
		Cursor::Alias => Shape::Alias,
		Cursor::Copy => Shape::Copy,
		Cursor::Move => Shape::Move,
		Cursor::NoDrop => Shape::NoDrop,
		Cursor::NotAllowed => Shape::NotAllowed,
		Cursor::Grab => Shape::Grab,
		Cursor::Grabbing => Shape::Grabbing,
		Cursor::AllScroll => Shape::AllScroll,
		Cursor::ColResize => Shape::ColResize,
		Cursor::RowResize => Shape::RowResize,
		Cursor::NResize => Shape::NResize,
		Cursor::EResize => Shape::EResize,
		Cursor::SResize => Shape::SResize,
		Cursor::WResize => Shape::WResize,
		Cursor::NeResize => Shape::NeResize,
		Cursor::NwResize => Shape::NwResize,
		Cursor::SeResize => Shape::SeResize,
		Cursor::SwResize => Shape::SwResize,
		Cursor::EwResize => Shape::EwResize,
		Cursor::NsResize => Shape::NsResize,
		Cursor::NeswResize => Shape::NeswResize,
		Cursor::NwseResize => Shape::NwseResize,
		Cursor::ZoomIn => Shape::ZoomIn,
		Cursor::ZoomOut => Shape::ZoomOut,
	}
}

/// The CSS name cursor themes (Adwaita, Breeze, …) file `cursor` under.
const fn name(cursor: Cursor) -> &'static str {
	match cursor {
		Cursor::Arrow | Cursor::Hidden => "default",
		Cursor::ContextMenu => "context-menu",
		Cursor::Help => "help",
		Cursor::Pointer => "pointer",
		Cursor::Progress => "progress",
		Cursor::Wait => "wait",
		Cursor::Cell => "cell",
		Cursor::Crosshair => "crosshair",
		Cursor::Text => "text",
		Cursor::VerticalText => "vertical-text",
		Cursor::Alias => "alias",
		Cursor::Copy => "copy",
		Cursor::Move => "move",
		Cursor::NoDrop => "no-drop",
		Cursor::NotAllowed => "not-allowed",
		Cursor::Grab => "grab",
		Cursor::Grabbing => "grabbing",
		Cursor::AllScroll => "all-scroll",
		Cursor::ColResize => "col-resize",
		Cursor::RowResize => "row-resize",
		Cursor::NResize => "n-resize",
		Cursor::EResize => "e-resize",
		Cursor::SResize => "s-resize",
		Cursor::WResize => "w-resize",
		Cursor::NeResize => "ne-resize",
		Cursor::NwResize => "nw-resize",
		Cursor::SeResize => "se-resize",
		Cursor::SwResize => "sw-resize",
		Cursor::EwResize => "ew-resize",
		Cursor::NsResize => "ns-resize",
		Cursor::NeswResize => "nesw-resize",
		Cursor::NwseResize => "nwse-resize",
		Cursor::ZoomIn => "zoom-in",
		Cursor::ZoomOut => "zoom-out",
	}
}
