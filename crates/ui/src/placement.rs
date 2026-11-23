//! Anchored overlay placement within rectangular bounds.

use crate::gfx::{Rect, Size, Vec2};

/// The side of its anchor a panel opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// Under the anchor.
	Below,
	/// Over the anchor.
	Above,
}

/// A panel's place (viewport px).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
	/// Left edge.
	pub x:     f32,
	/// Top edge.
	pub y:     f32,
	/// The most height it may take (its `max-height`; the panel scrolls
	/// beyond it).
	pub max_h: f32,
	/// The side it opened on.
	pub side:  Side,
}

impl Placement {
	/// Its top-left corner in the coordinates of an element whose viewport
	/// rect is `parent` and which is drawn at `zoom` (absolute positioning
	/// inside the column).
	pub fn local(&self, parent: Rect, zoom: f32) -> Vec2 {
		let z = if zoom > 0.0 { zoom } else { 1.0 };
		((Vec2::new(self.x, self.y) - parent.origin()) / z).round()
	}
}

/// Places a panel of natural `size` (`[width, height]`) `gap` px from
/// `anchor`, inside `bounds` less `margin` on every side, preferring
/// `prefer`.
///
/// The preferred side wins when the whole panel fits there; otherwise the
/// side with more room does. The panel's height is capped to the room on its
/// side, and it is shifted horizontally to stay inside (left-aligned with
/// the anchor when it can be). A panel wider than the bounds starts at their
/// left edge.
pub fn place(
	anchor: Rect,
	size: Size,
	bounds: Rect,
	gap: f32,
	margin: f32,
	prefer: Side,
) -> Placement {
	let Size { w, h } = size;
	let (top, bottom) = (bounds.y + margin, bounds.bottom() - margin);
	let below = (bottom - (anchor.bottom() + gap)).max(0.0);
	let above = ((anchor.y - gap) - top).max(0.0);
	let side = match prefer {
		Side::Below if h <= below => Side::Below,
		Side::Above if h <= above => Side::Above,
		_ if below > above => Side::Below,
		_ if above > below => Side::Above,
		_ => prefer,
	};
	let (room, y) = match side {
		Side::Below => (below, anchor.bottom() + gap),
		Side::Above => (above, anchor.y - gap - h.min(above)),
	};
	let (left, right) = (bounds.x + margin, bounds.right() - margin);
	let x = if w >= right - left {
		left
	} else {
		anchor.x.clamp(left, right - w)
	};
	Placement { x, y, max_h: room, side }
}

/// Chooses a side when neither side fits a fixed-size overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
	/// Keep the preferred side.
	Prefer,
	/// Use the opposite side.
	Flip,
}

/// Places a fixed-size overlay, flipping on overflow and clamping its full box
/// to the bounds.
pub fn place_fixed(
	anchor: Rect,
	size: Size,
	bounds: Rect,
	gap: f32,
	margin: f32,
	prefer: Side,
	overflow: Overflow,
) -> Placement {
	let below = bounds.bottom() - margin - anchor.bottom() - gap;
	let above = anchor.y - gap - bounds.y - margin;
	let (first, second) = match prefer {
		Side::Below => (below, above),
		Side::Above => (above, below),
	};
	let keep = size.h <= first || (size.h > second && overflow == Overflow::Prefer);
	let side = if keep {
		prefer
	} else {
		match prefer {
			Side::Above => Side::Below,
			Side::Below => Side::Above,
		}
	};
	let x = anchor
		.x
		.clamp(bounds.x + margin, (bounds.right() - margin - size.w).max(bounds.x + margin));
	let y = match side {
		Side::Below => anchor.bottom() + gap,
		Side::Above => anchor.y - gap - size.h,
	}
	.clamp(bounds.y + margin, (bounds.bottom() - margin - size.h).max(bounds.y + margin));
	let max_h = match side {
		Side::Above => above,
		Side::Below => below,
	}
	.max(0.0);
	Placement { x, y, max_h, side }
}

#[cfg(test)]
mod tests {
	use super::{Placement, Side, place};
	use crate::gfx::{Rect, Size, Vec2};

	/// A 400×600 pane at (100, 50).
	const PANE: Rect = Rect::new(100.0, 50.0, 400.0, 600.0);

	/// A caret rect at (`x`, `y`).
	const fn caret(x: f32, y: f32) -> Rect {
		Rect::new(x, y, 0.0, 20.0)
	}

	#[test]
	fn opens_on_the_preferred_side_when_it_fits() {
		let p = place(caret(150.0, 100.0), Size::new(250.0, 300.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p, Placement { x: 150.0, y: 126.0, max_h: 516.0, side: Side::Below });
		let p = place(caret(150.0, 500.0), Size::new(250.0, 300.0), PANE, 6.0, 8.0, Side::Above);
		assert_eq!(p.side, Side::Above);
		assert_eq!(p.y + 300.0, 494.0, "it ends `gap` above the anchor");
	}

	#[test]
	fn flips_when_the_preferred_side_is_too_short() {
		// Near the pane's bottom: 104 px below, 436 above.
		let p = place(caret(150.0, 510.0), Size::new(250.0, 300.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.side, Side::Above);
		assert_eq!(p.y, 510.0 - 6.0 - 300.0);
		assert!(p.y >= PANE.y + 8.0);
	}

	#[test]
	fn caps_its_height_when_no_side_fits() {
		let p = place(caret(150.0, 300.0), Size::new(250.0, 1000.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.side, Side::Below, "the larger side");
		assert_eq!(p.max_h, PANE.bottom() - 8.0 - (320.0 + 6.0));
		assert!(p.y + p.max_h <= PANE.bottom() - 8.0);
	}

	#[test]
	fn shifts_to_stay_inside() {
		let p = place(caret(480.0, 100.0), Size::new(250.0, 100.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x + 250.0, PANE.right() - 8.0);
		let p = place(caret(90.0, 100.0), Size::new(250.0, 100.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x, PANE.x + 8.0);
		let p = place(caret(300.0, 100.0), Size::new(900.0, 100.0), PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x, PANE.x + 8.0, "wider than the pane: its left edge");
	}

	#[test]
	fn local_coordinates_undo_the_zoom() {
		let p = Placement { x: 210.0, y: 330.0, max_h: 100.0, side: Side::Below };
		assert_eq!(p.local(Rect::new(10.0, 30.0, 800.0, 900.0), 2.0), Vec2::new(100.0, 150.0));
	}

	#[test]
	fn surface_layer_placement() {
		let bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
		let at = place(
			Rect::new(40.0, 20.0, 100.0, 17.0),
			Size::new(200.0, 120.0),
			bounds,
			4.0,
			8.0,
			Side::Below,
		);
		assert_eq!(at, Placement { x: 40.0, y: 41.0, max_h: 551.0, side: Side::Below });
		let at = place(
			Rect::new(40.0, 570.0, 2.0, 17.0),
			Size::new(200.0, 120.0),
			bounds,
			4.0,
			8.0,
			Side::Below,
		);
		assert_eq!((at.side, at.y), (Side::Above, 446.0));
		let at = place(
			Rect::new(40.0, 10.0, 100.0, 17.0),
			Size::new(200.0, 120.0),
			bounds,
			4.0,
			8.0,
			Side::Above,
		);
		assert_eq!((at.side, at.y), (Side::Below, 31.0));
		let at = place(
			Rect::new(0.0, 150.0, 10.0, 10.0),
			Size::new(100.0, 400.0),
			Rect::new(0.0, 0.0, 300.0, 300.0),
			4.0,
			8.0,
			Side::Above,
		);
		assert_eq!((at.side, at.max_h, at.y), (Side::Above, 138.0, 8.0));
		let at = place(
			Rect::new(750.0, 20.0, 10.0, 17.0),
			Size::new(200.0, 50.0),
			bounds,
			4.0,
			8.0,
			Side::Below,
		);
		assert_eq!(at.x, 592.0);
		let at = place(
			Rect::new(-30.0, 20.0, 10.0, 17.0),
			Size::new(200.0, 50.0),
			bounds,
			4.0,
			8.0,
			Side::Below,
		);
		assert_eq!(at.x, 8.0);
	}
}
