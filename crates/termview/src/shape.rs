//! Vector shapes on the cell grid: the rasterizer shared by powerline
//! separators ([`crate::powerline`]), box-drawing characters
//! ([`crate::boxdraw`]) and branch drawing glyphs ([`crate::branch`]).
//!
//! Filled outlines (arrows, slants, half ellipses) are rasterized to exactly
//! their cell's device pixels and drawn as cached coverage masks: the sides
//! on the cell's edges are flush with the neighbouring backgrounds and only
//! slanted or curved edges are anti-aliased.

use stencil_ui::{PaintCx, gfx};
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

/// The cubic Bézier handle length of a quarter ellipse, per radius.
pub const K: f32 = 0.552_284_8;

/// How an outline is drawn, in cell units (0 at the left / top edge, 1 at
/// the right / bottom).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outline {
	/// A filled polygon with these corners.
	Fill(&'static [gfx::Vec2]),
	/// A polyline through these points, one light box-drawing stroke thick.
	Line(&'static [gfx::Vec2]),
	/// A half ellipse spanning the cell's height from its left (`right`) or
	/// right edge to the opposite one: filled, or its arc as a light stroke.
	Half {
		/// Bulging to the right, from the left edge.
		right: bool,
		/// Filled rather than stroked.
		solid: bool,
	},
}

/// ▶: the cell's left edge to a point in the middle of its right edge.
pub const RIGHT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 0.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 0.5 }, gfx::Vec2 { x: 0.0, y: 1.0 }];
/// ◀: [`RIGHT`] mirrored.
pub const LEFT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 1.0, y: 0.0 }, gfx::Vec2 { x: 0.0, y: 0.5 }, gfx::Vec2 { x: 1.0, y: 1.0 }];
/// ◤: the upper left half.
pub const UPPER_LEFT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 0.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 0.0 }, gfx::Vec2 { x: 0.0, y: 1.0 }];
/// ◥: the upper right half.
pub const UPPER_RIGHT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 0.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 1.0 }];
/// ◢: the lower right half.
pub const LOWER_RIGHT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 1.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 1.0 }, gfx::Vec2 { x: 0.0, y: 1.0 }];
/// ◣: the lower left half.
pub const LOWER_LEFT: &[gfx::Vec2] =
	&[gfx::Vec2 { x: 0.0, y: 0.0 }, gfx::Vec2 { x: 1.0, y: 1.0 }, gfx::Vec2 { x: 0.0, y: 1.0 }];

/// `rect` on device pixels, snapped as the grid snaps cell backgrounds, and
/// its size in device pixels; `None` when it covers no pixel.
pub fn device_box(rect: gfx::Rect, scale: f32) -> Option<(gfx::Rect, [u32; 2])> {
	let snap = |v: f32| (v * scale).round() / scale;
	let (x0, x1, y0, y1) = (snap(rect.x), snap(rect.right()), snap(rect.y), snap(rect.bottom()));
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a cell's size in device pixels"
	)]
	let px = |v: f32| (v * scale).round().max(0.0) as u32;
	let size = [px(x1 - x0), px(y1 - y0)];
	(size[0] > 0 && size[1] > 0).then(|| (gfx::Rect::new(x0, y0, x1 - x0, y1 - y0), size))
}

/// Paints `outline` over `rect` (a cell's box on the grid), tinted `paint`;
/// `key` names the outline in the shared mask cache (one key per outline).
pub fn sprite(
	cx: &mut PaintCx<'_>,
	key: u64,
	outline: Outline,
	rect: gfx::Rect,
	scale: f32,
	paint: &gfx::Paint,
) {
	cover(cx, key, rect, scale, paint, &|pix| rasterize(outline, pix));
}

/// Paints the coverage `draw` rasterizes over the device pixels of `rect` (a
/// cell's box on the grid, [`device_box`]), tinted `paint`. `key` names it
/// in the shared mask cache: everything the coverage depends on but its
/// size.
pub fn cover(
	cx: &mut PaintCx<'_>,
	key: u64,
	rect: gfx::Rect,
	scale: f32,
	paint: &gfx::Paint,
	draw: &dyn Fn(&mut PixmapMut<'_>),
) {
	let Some((rect, size)) = device_box(rect, scale) else {
		return;
	};
	if let Some(mask) = cx.vector_mask(key, size, draw) {
		cx.scene.mask(rect, mask, paint);
	}
}

/// Draws `outline` as coverage over the whole of `pix`, the cell's pixels.
pub fn rasterize(outline: Outline, pix: &mut PixmapMut<'_>) {
	#[expect(clippy::cast_precision_loss, reason = "a cell's size in device pixels")]
	let (w, h) = (pix.width() as f32, pix.height() as f32);
	// The light stroke of box drawing (see `boxdraw::Cell`).
	let t = (w / 8.0).round().max(1.0);
	let mut pb = PathBuilder::new();
	let solid = match outline {
		Outline::Fill(points) | Outline::Line(points) => {
			for (i, p) in points.iter().enumerate() {
				if i == 0 {
					pb.move_to(p.x * w, p.y * h);
				} else {
					pb.line_to(p.x * w, p.y * h);
				}
			}
			if matches!(outline, Outline::Fill(_)) {
				pb.close();
			}
			matches!(outline, Outline::Fill(_))
		},
		Outline::Half { right, solid } => {
			// A stroked arc runs half a stroke inside the cell, so its outer
			// edge is where the solid half's is.
			let inset = if solid { 0.0 } else { t * 0.5 };
			let (rx, ry) = (w - inset, h * 0.5 - inset);
			let (cx, cy) = (if right { 0.0 } else { w }, h * 0.5);
			let s = if right { 1.0 } else { -1.0 };
			pb.move_to(cx, cy - ry);
			pb.cubic_to(cx + s * K * rx, cy - ry, cx + s * rx, cy - K * ry, cx + s * rx, cy);
			pb.cubic_to(cx + s * rx, cy + K * ry, cx + s * K * rx, cy + ry, cx, cy + ry);
			if solid {
				pb.close();
			}
			solid
		},
	};
	let Some(path) = pb.finish() else {
		return;
	};
	let paint = Paint::default();
	if solid {
		pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
	} else {
		let stroke = Stroke { width: t, ..Stroke::default() };
		pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Snapped like the cells' backgrounds, so the edges meet them without a
	/// seam at any origin.
	#[test]
	fn the_sprite_box_is_snapped_like_the_backgrounds() {
		for scale in [1.0, 2.0, 1.5] {
			let snap = |v: f32| (v * scale).round() / scale;
			for x in [0.0, 3.3, 7.75, 101.6] {
				let rect = gfx::Rect::new(x, 12.4, 8.43, 23.0);
				let (b, size) = device_box(rect, scale).unwrap();
				assert_eq!((b.x, b.right()), (snap(x), snap(x + 8.43)));
				assert_eq!((b.y, b.bottom()), (snap(12.4), snap(35.4)));
				assert_eq!(size, [(b.w * scale).round() as u32, (b.h * scale).round() as u32]);
			}
		}
	}
}
