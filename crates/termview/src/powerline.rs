//! Powerline separators (U+E0B0–U+E0BF) painted as cell-sized sprites
//! instead of as font glyphs.
//!
//! A face draws a separator to its own ascent and descent, not to the grid's
//! row: on a row taller than that (line height 1.42) the arrow between two
//! prompt segments stops short of the row's top and bottom, leaving notches
//! of the next segment's color around its point, and its advance and side
//! bearings seldom match the cell, so it overlaps or falls short of the
//! backgrounds beside it. Each separator is rasterized to exactly its
//! cell's device pixels and drawn as a coverage mask: the sides on the
//! cell's edges are flush with the neighbouring backgrounds and only the
//! slanted or curved edges are anti-aliased. A covering cursor on one
//! draws the same sprite in its ink ([`cursor_painter`]).

use std::{cell::Cell, rc::Rc};

use stencil_ui::{PaintCx, Painter, css::Property, gfx};
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

/// Tags the separators' masks in the shared mask cache.
const KEY: u64 = u64::from_be_bytes(*b"tv-pline");
/// The cubic Bézier handle length of a quarter ellipse, per radius.
const K: f32 = 0.552_284_8;

/// How a separator is drawn, in cell units (0 at the left / top edge, 1 at
/// the right / bottom).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outline {
	/// A filled polygon with these corners.
	Fill(&'static [[f32; 2]]),
	/// A polyline through these points, one light box-drawing stroke thick.
	Line(&'static [[f32; 2]]),
	/// A half ellipse spanning the cell's height from its left (`right`) or
	/// right edge to the opposite one: filled, or its arc as a light stroke.
	Half { right: bool, solid: bool },
}

/// A powerline separator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
	code:    u32,
	outline: Outline,
}

/// The sprite of powerline separator `c` (U+E0B0–U+E0BF: the solid and thin
/// arrows, half circles and slants), or `None` for any other character.
pub const fn shape(c: char) -> Option<Shape> {
	const RIGHT: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 0.5], [0.0, 1.0]];
	const LEFT: &[[f32; 2]] = &[[1.0, 0.0], [0.0, 0.5], [1.0, 1.0]];
	const BACKSLASH: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 1.0]];
	const SLASH: &[[f32; 2]] = &[[1.0, 0.0], [0.0, 1.0]];
	let outline = match c {
		'\u{e0b0}' => Outline::Fill(RIGHT),
		'\u{e0b1}' => Outline::Line(RIGHT),
		'\u{e0b2}' => Outline::Fill(LEFT),
		'\u{e0b3}' => Outline::Line(LEFT),
		'\u{e0b4}' => Outline::Half { right: true, solid: true },
		'\u{e0b5}' => Outline::Half { right: true, solid: false },
		'\u{e0b6}' => Outline::Half { right: false, solid: true },
		'\u{e0b7}' => Outline::Half { right: false, solid: false },
		// ◣ ◢ ◤ ◥ and the slashes between them.
		'\u{e0b8}' => Outline::Fill(&[[0.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
		'\u{e0ba}' => Outline::Fill(&[[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
		'\u{e0bc}' => Outline::Fill(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
		'\u{e0be}' => Outline::Fill(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]),
		'\u{e0b9}' | '\u{e0bf}' => Outline::Line(BACKSLASH),
		'\u{e0bb}' | '\u{e0bd}' => Outline::Line(SLASH),
		_ => return None,
	};
	Some(Shape { code: c as u32, outline })
}

/// `rect` on device pixels, snapped as the grid snaps cell backgrounds, and
/// its size in device pixels; `None` when it covers no pixel.
fn device_box(rect: gfx::Rect, scale: f32) -> Option<(gfx::Rect, [u32; 2])> {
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

/// Paints separator `shape` over `rect` (the character's box on the grid),
/// tinted `paint`.
pub fn draw(cx: &mut PaintCx<'_>, shape: Shape, rect: gfx::Rect, scale: f32, paint: &gfx::Paint) {
	let Some((rect, size)) = device_box(rect, scale) else {
		return;
	};
	let draw = |pix: &mut PixmapMut<'_>| rasterize(shape.outline, pix);
	if let Some(mask) = cx.vector_mask(KEY ^ u64::from(shape.code), size, &draw) {
		cx.scene.mask(rect, mask, paint);
	}
}

/// The sprite of a cell reading `text` when it is one separator alone (no
/// combining marks), as the cursor's cell text is; else `None`.
pub fn alone(text: &str) -> Option<Shape> {
	let mut chars = text.chars();
	match (chars.next(), chars.next()) {
		(Some(c), None) => shape(c),
		_ => None,
	}
}

/// The painter of a covering cursor's element: the separator `sprite`
/// holds (the one under the cursor, [`alone`]) over the element's content
/// box, as the cells draw it but in the cursor's ink (the element's
/// `color`), where the element's text would draw the font's glyph.
pub fn cursor_painter(sprite: Rc<Cell<Option<Shape>>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let Some(shape) = sprite.get() else {
			return;
		};
		let ink = gfx::Paint::Solid(cx.style.color(Property::Color));
		let (rect, scale) = (cx.content, cx.scale);
		draw(cx, shape, rect, scale, &ink);
	})
}

/// Draws `outline` as coverage over the whole of `pix`, the cell's pixels.
fn rasterize(outline: Outline, pix: &mut PixmapMut<'_>) {
	#[expect(clippy::cast_precision_loss, reason = "a cell's size in device pixels")]
	let (w, h) = (pix.width() as f32, pix.height() as f32);
	// The light stroke of box drawing (see `boxdraw::Cell`).
	let t = (w / 8.0).round().max(1.0);
	let mut pb = PathBuilder::new();
	let solid = match outline {
		Outline::Fill(points) | Outline::Line(points) => {
			for (i, &[x, y]) in points.iter().enumerate() {
				if i == 0 {
					pb.move_to(x * w, y * h);
				} else {
					pb.line_to(x * w, y * h);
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
	use tiny_skia::Pixmap;

	use super::*;

	/// The coverage of `c`'s sprite on a `w`×`h` px cell, one row per `Vec`.
	fn coverage(c: char, w: u32, h: u32) -> Vec<Vec<u8>> {
		let mut pix = Pixmap::new(w, h).unwrap();
		rasterize(shape(c).unwrap().outline, &mut pix.as_mut());
		pix.pixels()
			.chunks(w as usize)
			.map(|row| row.iter().map(|p| p.alpha()).collect())
			.collect()
	}

	/// The bug: the font's arrow spans its face's ascent and descent, short
	/// of a 1.42 line-height row, and its own advance. The sprite fills the
	/// row: its base covers the whole cell edge and its point reaches the
	/// opposite one, on odd and even cells alike.
	#[test]
	fn a_solid_arrow_spans_its_whole_cell() {
		for (w, h) in [(9, 26), (8, 23), (17, 51)] {
			let right = coverage('\u{e0b0}', w, h);
			let left = coverage('\u{e0b2}', w, h);
			let last = w as usize - 1;
			// The slants leave the corner pixels partly covered.
			for y in 2..h as usize - 2 {
				assert_eq!(right[y][0], 255, "▶ base at row {y} of {w}×{h}");
				assert_eq!(left[y][last], 255, "◀ base at row {y} of {w}×{h}");
			}
			assert!(right[0][0] > 0 && right[h as usize - 1][0] > 0, "▶ corners of {w}×{h}");
			let mid = h as usize / 2;
			assert!(right[mid][last] > 0, "▶ point of {w}×{h}");
			assert!(left[mid][0] > 0, "◀ point of {w}×{h}");
			// Nothing above or below the slants: the far corners are empty.
			assert_eq!(right[0][last], 0, "▶ top right of {w}×{h}");
			assert_eq!(right[h as usize - 1][last], 0, "▶ bottom right of {w}×{h}");
			// ◀ is ▶ mirrored: as much ink on every row, give or take the
			// rasterizer's rounding.
			let ink = |row: &Vec<u8>| row.iter().map(|&a| u32::from(a)).sum::<u32>();
			for (y, (a, b)) in right.iter().zip(&left).enumerate() {
				assert!(ink(a).abs_diff(ink(b)) <= 64, "◀ mirrors ▶ at row {y} of {w}×{h}");
			}
		}
	}

	/// The half circles and the corner triangles also fill to the cell's
	/// edges, so the segment they close is flush with the row.
	#[test]
	fn half_circles_and_triangles_reach_the_cell_edges() {
		let (w, h) = (9, 26);
		let last = w as usize - 1;
		let disc = coverage('\u{e0b4}', w, h);
		assert!((2..h as usize - 2).all(|y| disc[y][0] == 255), "◗ base");
		assert!(disc[h as usize / 2][last] > 240, "◗ reaches the right edge");
		let lower_left = coverage('\u{e0b8}', w, h);
		assert_eq!(lower_left[h as usize - 1][..last], vec![255; last], "◣ bottom");
		assert!((3..h as usize).all(|y| lower_left[y][0] == 255), "◣ left side");
		assert_eq!(lower_left[0][last], 0, "◣ top right");
		let upper_right = coverage('\u{e0be}', w, h);
		assert_eq!(upper_right[0][1..], vec![255; last], "◥ top");
		assert_eq!(upper_right[h as usize - 1][0], 0, "◥ bottom left");
	}

	/// A thin separator is a light stroke: inked along its path, hollow
	/// beside it.
	#[test]
	fn thin_separators_are_strokes() {
		let (w, h) = (16, 40);
		let thin = coverage('\u{e0b1}', w, h);
		assert_eq!(thin[h as usize / 2][0], 0, "› is hollow at its base");
		assert!(thin[h as usize / 2][w as usize - 1] > 0, "› reaches its point");
		let arc = coverage('\u{e0b5}', w, h);
		assert_eq!(arc[h as usize / 2][0], 0, "◗ outline is hollow");
		assert!(arc[h as usize / 2][w as usize - 1] > 0, "◗ outline reaches the edge");
	}

	/// The sprite lands on the same device pixels as the cell's background:
	/// snapped alike, so the two meet without a seam at any origin.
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

	#[test]
	fn the_table_covers_the_separators() {
		for cp in 0xe0b0..=0xe0bf {
			assert!(shape(char::from_u32(cp).unwrap()).is_some(), "U+{cp:04X} unhandled");
		}
		assert!(shape('\u{e0c0}').is_none());
		assert!(shape('A').is_none());
	}
}
