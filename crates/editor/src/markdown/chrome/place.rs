//! Where floating chrome goes: beside an anchor (the caret, a selection, a
//! block) and always inside the visible pane.
//!
//! A panel opens on its preferred side when its natural height fits there,
//! else on the side with more room; its height is capped to that room; and
//! it slides sideways to stay inside the pane. Every popover of the editor
//! (slash palette, bubble bar, link card, source popovers, chips) places
//! itself with [`place`], so none overflows the pane or hides under its
//! edge. Their bounds are [`pane`].

use stencil_ui::{Document, NodeId, gfx::Rect, paint};

/// The pane chrome stays inside: scroller `scroller`'s viewport rect less
/// the strips its overlay scrollbars take (the reach where the pointer
/// grabs them), so no popover covers a scrollbar.
pub(in crate::markdown) fn pane(doc: &Document, scroller: NodeId) -> Rect {
	let mut r = doc.rect_now(scroller);
	let stencil_ui::gfx::Size { w: cw, h: ch } = doc.client_size(scroller);
	let stencil_ui::gfx::Size { w: sw, h: sh } = doc.scroll_size(scroller);
	if sh > ch + 0.5 {
		r.w = (r.w - paint::SCROLLBAR_REACH).max(0.0);
	}
	if sw > cw + 0.5 {
		r.h = (r.h - paint::SCROLLBAR_REACH).max(0.0);
	}
	r
}

/// The side of its anchor a panel opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::markdown) enum Side {
	/// Under the anchor.
	Below,
	/// Over the anchor.
	Above,
}

/// A panel's place (viewport px).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::markdown) struct Placement {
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
	pub(in crate::markdown) fn local(&self, parent: Rect, zoom: f32) -> [f32; 2] {
		let z = if zoom > 0.0 { zoom } else { 1.0 };
		[((self.x - parent.x) / z).round(), ((self.y - parent.y) / z).round()]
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
pub(in crate::markdown) fn place(
	anchor: Rect,
	size: [f32; 2],
	bounds: Rect,
	gap: f32,
	margin: f32,
	prefer: Side,
) -> Placement {
	let [w, h] = size;
	let (top, bottom) = (bounds.y + margin, bounds.bottom() - margin);
	let below = (bottom - (anchor.bottom() + gap)).max(0.0);
	let above = ((anchor.y - gap) - top).max(0.0);
	let side = match prefer {
		Side::Below if h <= below => Side::Below,
		Side::Above if h <= above => Side::Above,
		_ if below >= above => Side::Below,
		_ => Side::Above,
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

#[cfg(test)]
mod tests {
	use stencil_ui::gfx::Rect;

	use super::{Placement, Side, place};

	/// A 400×600 pane at (100, 50).
	const PANE: Rect = Rect::new(100.0, 50.0, 400.0, 600.0);

	/// A caret rect at (`x`, `y`).
	const fn caret(x: f32, y: f32) -> Rect {
		Rect::new(x, y, 0.0, 20.0)
	}

	#[test]
	fn opens_on_the_preferred_side_when_it_fits() {
		let p = place(caret(150.0, 100.0), [250.0, 300.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p, Placement { x: 150.0, y: 126.0, max_h: 516.0, side: Side::Below });
		let p = place(caret(150.0, 500.0), [250.0, 300.0], PANE, 6.0, 8.0, Side::Above);
		assert_eq!(p.side, Side::Above);
		assert_eq!(p.y + 300.0, 494.0, "it ends `gap` above the anchor");
	}

	#[test]
	fn flips_when_the_preferred_side_is_too_short() {
		// Near the pane's bottom: 104 px below, 436 above.
		let p = place(caret(150.0, 510.0), [250.0, 300.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.side, Side::Above);
		assert_eq!(p.y, 510.0 - 6.0 - 300.0);
		assert!(p.y >= PANE.y + 8.0);
	}

	#[test]
	fn caps_its_height_when_no_side_fits() {
		let p = place(caret(150.0, 300.0), [250.0, 1000.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.side, Side::Below, "the larger side");
		assert_eq!(p.max_h, PANE.bottom() - 8.0 - (320.0 + 6.0));
		assert!(p.y + p.max_h <= PANE.bottom() - 8.0);
	}

	#[test]
	fn shifts_to_stay_inside() {
		let p = place(caret(480.0, 100.0), [250.0, 100.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x + 250.0, PANE.right() - 8.0);
		let p = place(caret(90.0, 100.0), [250.0, 100.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x, PANE.x + 8.0);
		let p = place(caret(300.0, 100.0), [900.0, 100.0], PANE, 6.0, 8.0, Side::Below);
		assert_eq!(p.x, PANE.x + 8.0, "wider than the pane: its left edge");
	}

	#[test]
	fn local_coordinates_undo_the_zoom() {
		let p = Placement { x: 210.0, y: 330.0, max_h: 100.0, side: Side::Below };
		assert_eq!(p.local(Rect::new(10.0, 30.0, 800.0, 900.0), 2.0), [100.0, 150.0]);
	}
}
