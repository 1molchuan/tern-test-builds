//! The world tile grid and the raster zoom policy.
//!
//! Tiles are squares of [`TILE`] device px at the raster zoom. A tile's
//! layer-local space is CSS px at the raster zoom measured from the tile's
//! own corner, so what a tile draws (and so its cached raster's key) does
//! not depend on where the camera is.

use glam::DVec2;

use crate::geom::Rect;

/// A tile's edge in device px.
pub const TILE: f64 = 512.0;

/// The raster zoom may lag the camera zoom by this ratio (zooming out)
/// before tiles re-raster during a zoom gesture.
pub const HOLD_OUT: f64 = 0.85;
/// The raster zoom may lag the camera zoom by this ratio (zooming in)
/// before tiles re-raster during a zoom gesture.
pub const HOLD_IN: f64 = 1.18;
/// How long after the last zoom change the raster zoom catches up (ms),
/// when the host does not say a gesture is running.
pub const SETTLE_MS: f64 = 120.0;

/// The tile grid at one raster zoom and device scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
	/// Raster zoom: CSS px per page unit the tiles are drawn at.
	pub zoom:  f64,
	/// Device px per CSS px.
	pub scale: f64,
}

/// An inclusive range of tile columns and rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
	/// First column.
	pub x0: i64,
	/// First row.
	pub y0: i64,
	/// Last column.
	pub x1: i64,
	/// Last row.
	pub y1: i64,
}

impl Span {
	/// Columns covered.
	#[must_use]
	pub const fn cols(&self) -> usize {
		(self.x1 - self.x0 + 1) as usize
	}

	/// Rows covered.
	#[must_use]
	pub const fn rows(&self) -> usize {
		(self.y1 - self.y0 + 1) as usize
	}

	/// Tiles covered.
	#[must_use]
	pub const fn len(&self) -> usize {
		self.cols() * self.rows()
	}

	/// Whether no tile is covered (never: a span holds at least one).
	#[must_use]
	pub const fn is_empty(&self) -> bool {
		false
	}

	/// The tiles of both spans; `None` when they do not overlap.
	#[must_use]
	pub fn intersect(&self, other: &Self) -> Option<Self> {
		let s = Self {
			x0: self.x0.max(other.x0),
			y0: self.y0.max(other.y0),
			x1: self.x1.min(other.x1),
			y1: self.y1.min(other.y1),
		};
		(s.x0 <= s.x1 && s.y0 <= s.y1).then_some(s)
	}

	/// The index of tile `(x, y)` in row-major order within the span.
	#[must_use]
	pub const fn index(&self, x: i64, y: i64) -> usize {
		(y - self.y0) as usize * self.cols() + (x - self.x0) as usize
	}

	/// Every tile, row-major.
	pub fn tiles(self) -> impl Iterator<Item = (i64, i64)> {
		(self.y0..=self.y1).flat_map(move |y| (self.x0..=self.x1).map(move |x| (x, y)))
	}
}

impl Grid {
	/// A tile's edge in its layer-local units (CSS px at the raster zoom).
	#[must_use]
	pub fn local(&self) -> f64 {
		TILE / self.scale
	}

	/// A tile's edge in page units.
	#[must_use]
	pub fn page(&self) -> f64 {
		self.local() / self.zoom
	}

	/// The tiles a page area meets (touching edges count, so nothing on a
	/// tile boundary is lost).
	#[must_use]
	pub fn span(&self, area: Rect) -> Span {
		let page = self.page();
		let lo = |v: f64| (v / page).floor() as i64;
		Span { x0: lo(area.x), y0: lo(area.y), x1: lo(area.x + area.w), y1: lo(area.y + area.h) }
	}

	/// Tile `(x, y)`'s corner in raster space (page × raster zoom).
	#[must_use]
	pub fn origin(&self, x: i64, y: i64) -> DVec2 {
		DVec2::new(x as f64, y as f64) * self.local()
	}

	/// Tile `(x, y)`'s page area.
	#[must_use]
	pub fn rect(&self, x: i64, y: i64) -> Rect {
		let page = self.page();
		Rect::new(x as f64 * page, y as f64 * page, page, page)
	}
}

/// The zoom tiles are rastered at: the camera's at rest, held through a
/// zoom gesture (the layers scale the cached rasters) until the camera has
/// drifted past [`HOLD_OUT`]/[`HOLD_IN`] of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RasterZoom {
	/// The current raster zoom; `None` before the first frame.
	zoom:    Option<f64>,
	/// The camera zoom last frame.
	last:    f64,
	/// When the camera zoom last changed (document ms).
	changed: f64,
}

impl RasterZoom {
	/// The raster zoom for a frame at document time `now` whose camera is
	/// at `zoom`; `moving` while the host animates the camera or a zoom
	/// gesture runs. The second value is when to repaint so the held zoom
	/// settles (`None`: settled).
	pub fn update(&mut self, zoom: f64, moving: bool, now: f64) -> (f64, Option<f64>) {
		if zoom != self.last {
			self.last = zoom;
			self.changed = now;
		}
		let recent = now - self.changed < SETTLE_MS;
		let held = moving || recent;
		let rz = next(self.zoom, zoom, held);
		self.zoom = Some(rz);
		let settle = (rz != zoom && !moving).then_some(self.changed + SETTLE_MS);
		(rz, settle)
	}
}

/// The raster zoom after `current` for camera zoom `zoom`, `held` while the
/// zoom is changing.
#[must_use]
pub fn next(current: Option<f64>, zoom: f64, held: bool) -> f64 {
	match current {
		Some(rz) if held => {
			let ratio = zoom / rz;
			if (HOLD_OUT..=HOLD_IN).contains(&ratio) {
				rz
			} else {
				zoom
			}
		},
		_ => zoom,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn spans_cover_touching_tiles() {
		let grid = Grid { zoom: 2.0, scale: 2.0 };
		// 512 device px = 256 CSS px = 128 page units.
		assert!((grid.page() - 128.0).abs() < 1e-12);
		let s = grid.span(Rect::new(0.0, 0.0, 128.0, 10.0));
		assert_eq!(s, Span { x0: 0, y0: 0, x1: 1, y1: 0 }, "the right edge touches tile 1");
		let s = grid.span(Rect::new(-1.0, -129.0, 2.0, 1.0));
		assert_eq!((s.x0, s.y0, s.x1, s.y1), (-1, -2, 0, -1));
		assert_eq!(grid.rect(-1, -2), Rect::new(-128.0, -256.0, 128.0, 128.0));
		assert_eq!(grid.origin(3, -1), DVec2::new(768.0, -256.0));
	}

	#[test]
	fn far_from_the_origin_tiles_stay_exact() {
		let grid = Grid { zoom: 16.0, scale: 2.0 };
		let far = 1.0e7;
		let s = grid.span(Rect::new(far, far, 1.0, 1.0));
		let tile = grid.rect(s.x0, s.y0);
		assert!(tile.contains(DVec2::new(far, far)));
		// The tile-local position of a page point is small and exact.
		let local = DVec2::splat(far) * grid.zoom - grid.origin(s.x0, s.y0);
		assert!(local.x >= 0.0 && local.x < grid.local());
	}

	#[test]
	fn span_indexing_and_intersection() {
		let a = Span { x0: -2, y0: 1, x1: 1, y1: 3 };
		assert_eq!((a.cols(), a.rows(), a.len()), (4, 3, 12));
		assert_eq!(a.index(-2, 1), 0);
		assert_eq!(a.index(1, 3), 11);
		assert_eq!(a.tiles().count(), 12);
		let b = Span { x0: 0, y0: 3, x1: 5, y1: 9 };
		assert_eq!(a.intersect(&b), Some(Span { x0: 0, y0: 3, x1: 1, y1: 3 }));
		assert_eq!(a.intersect(&Span { x0: 2, y0: 0, x1: 4, y1: 0 }), None);
	}

	#[test]
	fn raster_zoom_holds_within_the_band_and_settles() {
		assert_eq!(next(None, 1.3, true), 1.3);
		assert_eq!(next(Some(1.0), 1.15, true), 1.0);
		assert_eq!(next(Some(1.0), 0.86, true), 1.0);
		assert_eq!(next(Some(1.0), 1.2, true), 1.2, "past the band it re-rasters");
		assert_eq!(next(Some(1.0), 0.8, true), 0.8);
		assert_eq!(next(Some(1.0), 1.1, false), 1.1, "at rest it follows");

		let mut rz = RasterZoom::default();
		assert_eq!(rz.update(1.0, false, 0.0), (1.0, None));
		// A wheel tick without a gesture: held, with a settle time.
		assert_eq!(rz.update(1.1, false, 10.0), (1.0, Some(10.0 + SETTLE_MS)));
		assert_eq!(rz.update(1.1, false, 50.0), (1.0, Some(10.0 + SETTLE_MS)));
		assert_eq!(rz.update(1.1, false, 10.0 + SETTLE_MS), (1.1, None));
		// During a gesture there is no settle until the host stops moving.
		assert_eq!(rz.update(1.2, true, 400.0), (1.1, None));
		assert_eq!(rz.update(1.2, true, 900.0), (1.1, None));
		assert_eq!(rz.update(1.2, false, 901.0), (1.2, None));
	}
}
