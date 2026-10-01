//! Cache of A8 vector masks rasterized by custom painters
//! ([`super::PaintCx::vector_mask`]) and SVG shapes, with age and size
//! eviction.

use rustc_hash::FxHashMap;
use stencil_color::PremulRgba8;

use crate::gfx;

/// Builds without use after which a mask is released.
const MAX_AGE: u64 = 300;
/// Most masks kept; the least recently used go first beyond this.
const MAX_ENTRIES: usize = 2048;

/// Uploaded masks keyed by `(painter key, pixel size, color)`: A8 masks and
/// premultiplied RGBA rasters share one cache and one eviction policy.
#[derive(Default)]
pub struct MaskCache {
	entries: FxHashMap<(u64, [u32; 2], bool), (gfx::ImageId, u64)>,
	/// Per-site A8 rasters: slot → (content key, size, image, last use).
	slots:   FxHashMap<u64, (u64, [u32; 2], gfx::ImageId, u64)>,
	/// Premultiplied RGBA raster buffer, reused across misses.
	pixels:  Vec<u8>,
	/// Upload buffer (an A8 raster's alpha channel), reused across misses.
	alpha:   Vec<u8>,
}

impl MaskCache {
	/// The cached mask for `(key, size)`, or rasterizes it with `draw` into a
	/// cleared pixmap and uploads its alpha channel.
	pub fn get_or_insert(
		&mut self,
		key: u64,
		size: [u32; 2],
		frame: u64,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		self.raster(key, size, false, frame, gpu, renderer, draw)
	}

	/// Like [`Self::get_or_insert`] but keeps the full premultiplied RGBA
	/// pixmap (diagrams, pictures) instead of its alpha channel.
	pub fn get_or_insert_color(
		&mut self,
		key: u64,
		size: [u32; 2],
		frame: u64,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		self.raster(key, size, true, frame, gpu, renderer, draw)
	}

	/// The cached premultiplied RGBA raster for `(key, size)`, if any (marked
	/// used).
	pub fn get_color(&mut self, key: u64, size: [u32; 2], frame: u64) -> Option<gfx::ImageId> {
		let (id, used) = self.entries.get_mut(&(key, size, true))?;
		*used = frame;
		Some(*id)
	}

	/// Uploads a premultiplied RGBA raster drawn elsewhere as the entry for
	/// `(key, size)`; `pixels` holds `size[0] * size[1]` of them.
	pub fn insert_color(
		&mut self,
		key: u64,
		size: [u32; 2],
		pixels: Vec<PremulRgba8>,
		frame: u64,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
	) -> gfx::ImageId {
		let data = gfx::ImageData {
			width:  size[0],
			height: size[1],
			format: gfx::ImageFormat::Rgba8Premul,
			bytes:  bytemuck::cast_vec(pixels),
		};
		// Freed first, so the upload can write into its texture.
		if let Some((old, _)) = self.entries.remove(&(key, size, true)) {
			renderer.remove_image(old);
		}
		let id = renderer.upload_image(gpu, &data);
		self.entries.insert((key, size, true), (id, frame));
		id
	}

	/// An A8 mask owned by one drawing site `slot` (an SVG shape's fill or
	/// stroke): reused while `(key, size)` matches, re-rasterized with `draw`
	/// into the site's single image otherwise, so content that changes every
	/// frame never accumulates rasters.
	pub fn get_or_replace(
		&mut self,
		slot: u64,
		key: u64,
		size: [u32; 2],
		frame: u64,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		if let Some((k, s, id, used)) = self.slots.get_mut(&slot) {
			if *k == key && *s == size {
				*used = frame;
				return Some(*id);
			}
			renderer.remove_image(*id);
			self.slots.remove(&slot);
		}
		let id = self.upload(size, false, gpu, renderer, draw)?;
		self.slots.insert(slot, (key, size, id, frame));
		Some(id)
	}

	/// Shared lookup-or-rasterize for both formats.
	fn raster(
		&mut self,
		key: u64,
		size: [u32; 2],
		color: bool,
		frame: u64,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		if let Some((id, used)) = self.entries.get_mut(&(key, size, color)) {
			*used = frame;
			return Some(*id);
		}
		let id = self.upload(size, color, gpu, renderer, draw)?;
		self.entries.insert((key, size, color), (id, frame));
		Some(id)
	}

	/// Rasterizes `draw` into a cleared `size` pixmap and uploads it:
	/// premultiplied RGBA when `color`, else its alpha channel.
	fn upload(
		&mut self,
		size: [u32; 2],
		color: bool,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		let len = size[0] as usize * size[1] as usize * 4;
		self.pixels.clear();
		self.pixels.resize(len, 0);
		draw(&mut tiny_skia::PixmapMut::from_bytes(&mut self.pixels, size[0], size[1])?);
		let (format, bytes) = if color {
			(gfx::ImageFormat::Rgba8Premul, std::mem::take(&mut self.pixels))
		} else {
			let mut alpha = std::mem::take(&mut self.alpha);
			alpha.clear();
			alpha.extend(self.pixels.as_chunks::<4>().0.iter().map(|p| p[3]));
			(gfx::ImageFormat::A8, alpha)
		};
		let data = gfx::ImageData { width: size[0], height: size[1], format, bytes };
		let id = renderer.upload_image(gpu, &data);
		// The buffers come back for the next miss.
		if color {
			self.pixels = data.bytes;
		} else {
			self.alpha = data.bytes;
		}
		Some(id)
	}

	/// Releases masks unused for a while, then the least recently used beyond
	/// the size cap.
	pub fn evict(&mut self, renderer: &mut gfx::Renderer, frame: u64) {
		self.slots.retain(|_, (_, _, id, used)| {
			let keep = *used + MAX_AGE >= frame;
			if !keep {
				renderer.remove_image(*id);
			}
			keep
		});
		self.entries.retain(|_, (id, used)| {
			let keep = *used + MAX_AGE >= frame;
			if !keep {
				renderer.remove_image(*id);
			}
			keep
		});
		if self.entries.len() > MAX_ENTRIES {
			let mut ages: Vec<u64> = self.entries.values().map(|(_, used)| *used).collect();
			ages.sort_unstable();
			let cutoff = ages[self.entries.len() - MAX_ENTRIES - 1];
			self.entries.retain(|_, (id, used)| {
				let keep = *used > cutoff;
				if !keep {
					renderer.remove_image(*id);
				}
				keep
			});
		}
	}
}
