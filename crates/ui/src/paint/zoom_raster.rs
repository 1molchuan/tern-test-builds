//! GPU-resident SVG zoom levels. The whole-image overview is always available;
//! higher levels rasterize only tiles intersecting the viewport.

mod grid;
#[cfg(all(test, native))]
mod tests;

use std::sync::{Arc, Weak};

use stencil_color::Rgba;
use stencil_hash::HashMap;
use stencil_media::{Drawing, Look};

use self::grid::{Grid, Tile};
use super::PaintCx;
use crate::gfx::{ImageLease, Radii, Rect, Sampling, Scene};

/// Up to 49 MiB of detail tiles (256 px plus gutters, RGBA8) and a 9 MiB
/// overview.
const DETAIL_LIMIT: usize = 192;

/// A painter's GPU-resident overview and detail tiles for one SVG.
///
/// Camera changes reuse covered regions; edits and color changes replace
/// the pyramid. Export and streaming reveal use the vector drawing directly.
#[derive(Default)]
pub struct ZoomRaster(Option<Resident>);

struct Resident {
	source:       Weak<Drawing>,
	current:      Rgba,
	failures:     u64,
	grid:         Grid,
	base:         ImageLease,
	detail:       HashMap<Tile, Cached>,
	last_build:   u64,
	last_dest:    Rect,
	last_density: f32,
	shrinking:    bool,
}

struct Cached {
	image: ImageLease,
	used:  u64,
}

impl ZoomRaster {
	/// Draws `drawing` into `dest`, inside the painter's `viewport`, resolving
	/// SVG `currentColor` to `current`. Missing detail is filled one tile per
	/// paint frame, using the best resident ancestor in the meantime.
	pub fn draw(
		&mut self,
		cx: &mut PaintCx<'_>,
		drawing: &Arc<Drawing>,
		current: Rgba,
		dest: Rect,
		viewport: Rect,
	) {
		let bounds = dest.intersect(&viewport);
		let visible = cx.view.map_or(bounds, |v| v.intersect(&bounds));
		if let Some(list) = cx.list {
			list.view.set(true);
		}
		if visible.is_empty() {
			return;
		}
		let density = dest.w.max(dest.h) * cx.scale;
		let failures = cx.gpu.failures();
		let cache = if let Some(cache) = &mut self.0
			&& cache.source.as_ptr() == Arc::as_ptr(drawing)
			&& cache.current == current
			&& cache.failures == failures
			&& cx.renderer.owns_image(&cache.base)
		{
			cache
		} else {
			let Some(grid) = Grid::new(dest, cx.scale, cx.gpu.device.caps().max_texture_size) else {
				return;
			};
			let Some(base) = raster(cx, drawing, current, &grid, Tile::BASE) else {
				drawing.draw(cx.scene, dest, &Look { current, ..Look::default() });
				return;
			};
			self.0.insert(Resident {
				source: Arc::downgrade(drawing),
				current,
				failures,
				grid,
				base,
				detail: HashMap::default(),
				last_build: cx.frame,
				last_dest: dest,
				last_density: density,
				shrinking: false,
			})
		};
		if cache.last_dest != dest || density != cache.last_density {
			cache.shrinking = density < cache.last_density;
			cache.last_dest = dest;
			cache.last_density = density;
		}
		let mut level = cache.grid.level(dest, cx.scale);
		while level > 0 && cache.grid.tiles(level, dest, visible).len() > DETAIL_LIMIT {
			level -= 1;
		}
		if level == 0 {
			cx.scene.retain_image(&cache.base);
			cx.scene
				.image(dest, Radii::ZERO, cache.base.id(), 1.0, Sampling::Linear);
			return;
		}
		if cache.shrinking {
			// A pinch can jump straight over a level on its way in. When going
			// back through it, keep showing finer resident tiles over their
			// portion of the image rather than throwing that detail away.
			let finest = cache.detail.keys().map(|t| t.level).max().unwrap_or(level);
			while level < finest && cache.grid.tiles(level + 1, dest, visible).len() <= DETAIL_LIMIT {
				level += 1;
			}
		} else {
			cache.refine(cx, drawing, dest, visible, level);
		}
		cache.composite(cx, dest, bounds, visible, level);
	}
}

impl Resident {
	fn refine(
		&mut self,
		cx: &mut PaintCx<'_>,
		source: &Drawing,
		dest: Rect,
		visible: Rect,
		level: u8,
	) {
		let mut next = None;
		let mut missing = 0;
		let mut distance = f32::INFINITY;
		for tile in self.grid.tiles(level, dest, visible) {
			if let Some(cached) = self.detail.get_mut(&tile) {
				cached.used = cx.frame;
			} else {
				missing += 1;
				let d = self
					.grid
					.placement(tile, dest)
					.center()
					.distance_squared(visible.center());
				if next.is_none() || d < distance {
					next = Some(tile);
					distance = d;
				}
			}
		}
		let Some(tile) = next else { return };
		if self.last_build != cx.frame {
			self.last_build = cx.frame;
			if self.detail.len() == DETAIL_LIMIT {
				let victim = self
					.detail
					.iter()
					.min_by_key(|(_, entry)| entry.used)
					.map(|(&key, _)| key);
				if let Some(key) = victim {
					self.detail.remove(&key);
				}
			}
			let Some(image) = raster(cx, source, self.current, &self.grid, tile) else {
				return;
			};
			self.detail.insert(tile, Cached { image, used: cx.frame });
			missing -= 1;
		}
		if missing > 0 {
			cx.request_frame();
		}
	}

	fn composite(
		&mut self,
		cx: &mut PaintCx<'_>,
		dest: Rect,
		bounds: Rect,
		visible: Rect,
		level: u8,
	) {
		// Retained scenes can scroll into view without repainting. Cover the
		// rest of the painter's viewport with the overview, not a blank area.
		if bounds != visible {
			let x = bounds.x;
			let w = bounds.w;
			for strip in [
				Rect::new(x, bounds.y, w, visible.y - bounds.y),
				Rect::new(x, visible.bottom(), w, bounds.bottom() - visible.bottom()),
				Rect::new(x, visible.y, visible.x - x, visible.h),
				Rect::new(visible.right(), visible.y, bounds.right() - visible.right(), visible.h),
			] {
				if !strip.is_empty() {
					patch(cx.scene, strip, dest, &self.base);
				}
			}
		}
		for tile in self.grid.tiles(level, dest, visible) {
			let area = self.grid.placement(tile, dest).intersect(&visible);
			let mut key = tile;
			let image = loop {
				if key == Tile::BASE {
					break &self.base;
				}
				if let Some(cached) = self.detail.get_mut(&key) {
					cached.used = cx.frame;
					break &cached.image;
				}
				key = key.parent().expect("detail tile has a parent");
			};
			patch(cx.scene, area, self.grid.texture_rect(key, dest), image);
		}
	}
}

/// The source is premultiplied and may be translucent. Select exactly one
/// resolution per sample; drawing detail over the overview would double alpha.
fn patch(scene: &mut Scene, area: Rect, texture: Rect, image: &ImageLease) {
	let uv = Rect::new(
		(area.x - texture.x) / texture.w,
		(area.y - texture.y) / texture.h,
		area.w / texture.w,
		area.h / texture.h,
	);
	scene.retain_image(image);
	scene.image_patch(area, image.id(), uv, Sampling::Linear);
}

fn raster(
	cx: &mut PaintCx<'_>,
	drawing: &Drawing,
	current: Rgba,
	grid: &Grid,
	tile: Tile,
) -> Option<ImageLease> {
	let ([w, h], rect) = grid.raster(tile);
	let mut scene = Scene::new();
	drawing.draw(&mut scene, rect, &Look { current, ..Look::default() });
	let id = cx
		.renderer
		.render_to_texture(cx.gpu, &scene, cx.fonts, w, h, 1.0, Rgba::TRANSPARENT);
	cx.renderer.image_version(id)?;
	Some(cx.renderer.retire_image_on_drop(id))
}
