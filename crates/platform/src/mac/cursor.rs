//! [`Cursor`] → `NSCursor`. macOS 15 added the zoom, column/row divider and
//! frame-edge cursors; before it dividers and edges use the older
//! `resize*Cursor`s and the zoom and diagonal cursors fall back to the arrow.
//! AppKit has no help, busy, cell, move or all-scroll cursor: help and busy
//! show the arrow (the system shows its own busy cursor), cell the
//! crosshair, move and all-scroll the open hand.

use std::cell::OnceCell;

use objc2::{AnyThread, ClassType, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::{
	NSCursor, NSCursorFrameResizeDirections as Directions, NSCursorFrameResizePosition as Position,
	NSImage,
};
use objc2_foundation::{NSPoint, NSSize};

use crate::Cursor;

/// The `NSCursor` for `cursor`.
pub fn ns_cursor(cursor: Cursor) -> Retained<NSCursor> {
	match cursor {
		Cursor::Arrow | Cursor::Help | Cursor::Progress | Cursor::Wait => NSCursor::arrowCursor(),
		Cursor::Hidden => hidden(),
		Cursor::ContextMenu => NSCursor::contextualMenuCursor(),
		Cursor::Pointer => NSCursor::pointingHandCursor(),
		Cursor::Cell | Cursor::Crosshair => NSCursor::crosshairCursor(),
		Cursor::Text => NSCursor::IBeamCursor(),
		Cursor::VerticalText => NSCursor::IBeamCursorForVerticalLayout(),
		Cursor::Alias => NSCursor::dragLinkCursor(),
		Cursor::Copy => NSCursor::dragCopyCursor(),
		Cursor::Move | Cursor::AllScroll | Cursor::Grab => NSCursor::openHandCursor(),
		Cursor::Grabbing => NSCursor::closedHandCursor(),
		Cursor::NoDrop | Cursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
		Cursor::ColResize => {
			if has(sel!(columnResizeCursor)) {
				NSCursor::columnResizeCursor()
			} else {
				legacy(Legacy::LeftRight)
			}
		},
		Cursor::RowResize => {
			if has(sel!(rowResizeCursor)) {
				NSCursor::rowResizeCursor()
			} else {
				legacy(Legacy::UpDown)
			}
		},
		Cursor::EwResize => frame(Position::Right, Directions::All, Legacy::LeftRight),
		Cursor::NsResize => frame(Position::Bottom, Directions::All, Legacy::UpDown),
		Cursor::EResize => frame(Position::Right, Directions::Outward, Legacy::Right),
		Cursor::WResize => frame(Position::Left, Directions::Outward, Legacy::Left),
		Cursor::NResize => frame(Position::Top, Directions::Outward, Legacy::Up),
		Cursor::SResize => frame(Position::Bottom, Directions::Outward, Legacy::Down),
		Cursor::NeResize => frame(Position::TopRight, Directions::Outward, Legacy::Arrow),
		Cursor::NwResize => frame(Position::TopLeft, Directions::Outward, Legacy::Arrow),
		Cursor::SeResize => frame(Position::BottomRight, Directions::Outward, Legacy::Arrow),
		Cursor::SwResize => frame(Position::BottomLeft, Directions::Outward, Legacy::Arrow),
		Cursor::NeswResize => frame(Position::TopRight, Directions::All, Legacy::Arrow),
		Cursor::NwseResize => frame(Position::TopLeft, Directions::All, Legacy::Arrow),
		Cursor::ZoomIn => {
			if has(sel!(zoomInCursor)) {
				NSCursor::zoomInCursor()
			} else {
				NSCursor::arrowCursor()
			}
		},
		Cursor::ZoomOut => {
			if has(sel!(zoomOutCursor)) {
				NSCursor::zoomOutCursor()
			} else {
				NSCursor::arrowCursor()
			}
		},
	}
}

/// Whether `NSCursor` answers class method `sel` (macOS 15 cursors).
fn has(sel: Sel) -> bool {
	NSCursor::class().class_method(sel).is_some()
}

/// The pre-macOS 15 stand-in for a divider or edge cursor.
#[derive(Clone, Copy)]
enum Legacy {
	/// `resizeLeftRightCursor`.
	LeftRight,
	/// `resizeUpDownCursor`.
	UpDown,
	/// `resizeLeftCursor`.
	Left,
	/// `resizeRightCursor`.
	Right,
	/// `resizeUpCursor`.
	Up,
	/// `resizeDownCursor`.
	Down,
	/// No diagonal cursor: the arrow.
	Arrow,
}

/// The `resize*Cursor` for `legacy`.
#[expect(deprecated, reason = "the fallback before macOS 15's divider and frame cursors")]
fn legacy(legacy: Legacy) -> Retained<NSCursor> {
	match legacy {
		Legacy::LeftRight => NSCursor::resizeLeftRightCursor(),
		Legacy::UpDown => NSCursor::resizeUpDownCursor(),
		Legacy::Left => NSCursor::resizeLeftCursor(),
		Legacy::Right => NSCursor::resizeRightCursor(),
		Legacy::Up => NSCursor::resizeUpCursor(),
		Legacy::Down => NSCursor::resizeDownCursor(),
		Legacy::Arrow => NSCursor::arrowCursor(),
	}
}

/// The frame-resize cursor for an edge or corner (macOS 15), else `legacy`.
fn frame(position: Position, directions: Directions, fallback: Legacy) -> Retained<NSCursor> {
	if has(sel!(frameResizeCursorFromPosition:inDirections:)) {
		NSCursor::frameResizeCursorFromPosition_inDirections(position, directions)
	} else {
		legacy(fallback)
	}
}

/// A transparent cursor (CSS `none`), made once per thread.
fn hidden() -> Retained<NSCursor> {
	thread_local! {
		static HIDDEN: OnceCell<Retained<NSCursor>> = const { OnceCell::new() };
	}
	HIDDEN.with(|cell| {
		cell.get_or_init(|| {
			let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(1.0, 1.0));
			NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::ZERO)
		})
		.clone()
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn divider_and_edge_resizes_are_not_the_arrow() {
		let arrow = NSCursor::arrowCursor();
		for cursor in [
			Cursor::ColResize,
			Cursor::RowResize,
			Cursor::EwResize,
			Cursor::NsResize,
			Cursor::EResize,
			Cursor::WResize,
			Cursor::NResize,
			Cursor::SResize,
		] {
			assert!(!std::ptr::eq(&*ns_cursor(cursor), &*arrow), "{cursor:?}");
		}
	}
}
