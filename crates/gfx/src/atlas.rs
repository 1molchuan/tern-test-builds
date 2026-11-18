//! Glyph atlases: texture-array pages (2048² by default) with shelf packing
//! and page-granular LRU eviction. Each array starts small and grows toward
//! its page count as glyphs fill it ([`Sheet::grow`]).

use rustc_hash::FxHashMap;

use crate::{
	Gpu,
	scene::{GlyphKey, GlyphSource},
};

/// Atlas page edge in texels.
const PAGE: u32 = 2048;
/// Pages in the A8 atlas.
const MONO_PAGES: u32 = 4;
/// Pages in the RGBA atlas.
const COLOR_PAGES: u32 = 2;
/// Most frames between atlas compactions that do not make room.
const MAX_BACKOFF: u64 = 512;
/// The usual prepass fits one buffer; exceptionally large batches split so
/// padding every glyph row to 256 bytes cannot make staging unbounded.
const MAX_UPLOAD_BYTES: u64 = 32 << 20;

fn upload_limit(device: &wgpu::Device) -> u64 {
	device.limits().max_buffer_size.min(MAX_UPLOAD_BYTES)
}

/// Page size and page counts of the two atlases.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AtlasGeometry {
	/// Page edge in texels.
	pub page:        u32,
	/// Pages in the A8 atlas.
	pub mono_pages:  u32,
	/// Pages in the RGBA atlas.
	pub color_pages: u32,
}

impl Default for AtlasGeometry {
	fn default() -> Self {
		Self { page: PAGE, mono_pages: MONO_PAGES, color_pages: COLOR_PAGES }
	}
}

/// Where a glyph lives in an atlas plus its bearings (device px).
#[derive(Copy, Clone, Debug)]
pub struct GlyphSlot {
	/// Array layer (page).
	pub page:  u32,
	/// Texel x.
	pub x:     u32,
	/// Texel y.
	pub y:     u32,
	/// Width in texels.
	pub w:     u32,
	/// Height in texels.
	pub h:     u32,
	/// Bitmap left minus pen x.
	pub left:  i32,
	/// Baseline to bitmap top.
	pub top:   i32,
	/// True when stored in the color atlas.
	pub color: bool,
}

#[derive(Debug, Default)]
struct Shelf {
	y: u32,
	h: u32,
	x: u32,
}

#[derive(Debug, Default)]
struct Page {
	shelves:   Vec<Shelf>,
	next_y:    u32,
	last_used: u64,
}

impl Page {
	/// Shelf-allocates `w x h` (plus a 1 texel gutter) on a `edge`² page.
	fn alloc(&mut self, w: u32, h: u32, edge: u32) -> Option<(u32, u32)> {
		let (w, h) = (w + 1, h + 1);
		let mut best: Option<usize> = None;
		for (i, s) in self.shelves.iter().enumerate() {
			let fits = s.h >= h && s.h <= h + h / 3 + 2 && s.x + w <= edge;
			if fits && best.is_none_or(|b| self.shelves[b].h > s.h) {
				best = Some(i);
			}
		}
		if let Some(i) = best {
			let s = &mut self.shelves[i];
			let x = s.x;
			s.x += w;
			return Some((x, s.y));
		}
		if self.next_y + h > edge || w > edge {
			return None;
		}
		let y = self.next_y;
		self.next_y += h;
		self.shelves.push(Shelf { y, h, x: w });
		Some((0, y))
	}
}

/// One texture array (A8 or RGBA) with its pages: as many layers as
/// `pages`, grown up to `max_pages` when every page is full.
#[derive(Debug)]
struct Sheet {
	texture:   wgpu::Texture,
	view:      wgpu::TextureView,
	format:    wgpu::TextureFormat,
	pages:     Vec<Page>,
	/// Most layers the array grows to; beyond, full pages are evicted.
	max_pages: u32,
	bpp:       u32,
	edge:      u32,
	/// Last frame in which a glyph found no room (0: none yet).
	overflow:  u64,
	/// Last frame that started with a compaction (0: none yet).
	compacted: u64,
	/// Frames from one compaction to the next while they do not make room.
	backoff:   u64,
			pending:   Vec<GlyphUpload>,
}

/// An atlas placement and its original bitmap. Staging copies rows from
/// the rasterizer's allocation straight into the mapped upload buffer.
#[derive(Debug)]
struct GlyphUpload {
	key:    GlyphKey,
	at:     wgpu::Origin3d,
	w:      u32,
	h:      u32,
	stride: u32,
	data:   Vec<u8>,
}

impl GlyphUpload {
	fn layout(&self, bpp: u32) -> (u32, u64) {
		let pitch = (self.w * bpp).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
		(pitch, u64::from(pitch) * u64::from(self.h))
	}

	fn extent(&self) -> wgpu::Extent3d {
		wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 }
	}

	fn target<'a>(&self, texture: &'a wgpu::Texture) -> wgpu::TexelCopyTextureInfo<'a> {
		wgpu::TexelCopyTextureInfo {
			texture,
			mip_level: 0,
			origin: self.at,
			aspect: wgpu::TextureAspect::All,
		}
	}

	fn write(&self, queue: &wgpu::Queue, texture: &wgpu::Texture) {
		queue.write_texture(
			self.target(texture),
			&self.data,
			wgpu::TexelCopyBufferLayout {
				offset: 0,
				bytes_per_row: Some(self.stride),
				rows_per_image: Some(self.h),
			},
			self.extent(),
		);
	}
}

/// Records pending writes from one or both sheets without an intermediate
/// CPU buffer. Returns the number of staging buffers, or `None` if one
/// could not be mapped (the caller leaves the bitmaps pending for fallback).
fn stage_pending(
	device: &wgpu::Device,
	encoder: &mut wgpu::CommandEncoder,
	sheets: [Option<&Sheet>; 2],
) -> Option<u32> {
	let limit = upload_limit(device);
	let mut next = [0; 2];
	let mut batches = 0;
	loop {
		let mut bytes = 0;
		let parts = [0, 1].map(|i| {
			let sheet = sheets[i]?;
			let start = next[i];
			while let Some(upload) = sheet.pending.get(next[i]) {
				let size = upload.layout(sheet.bpp).1;
				if bytes + size > limit {
					break;
				}
				bytes += size;
				next[i] += 1;
			}
			Some((sheet, &sheet.pending[start..next[i]]))
		});
		if bytes == 0 {
			return Some(batches);
		}
		let buffer = device.create_buffer(&wgpu::BufferDescriptor {
			label: Some("stencil glyph uploads"),
			size: bytes,
			usage: wgpu::BufferUsages::COPY_SRC,
			mapped_at_creation: true,
		});
		let mut mapped = buffer.slice(..).get_mapped_range_mut().ok()?;
		let mut offset = 0;
		for (sheet, uploads) in parts.into_iter().flatten() {
			for upload in uploads {
				let (pitch, size) = upload.layout(sheet.bpp);
				let row = (upload.w * sheet.bpp) as usize;
				let from = upload.stride as usize;
				let to = pitch as usize;
				let at = offset as usize;
				if row == from && from == to {
					mapped
						.slice(at..at + size as usize)
						.copy_from_slice(&upload.data[..size as usize]);
				} else {
					for y in 0..upload.h as usize {
						mapped
							.slice(at + y * to..at + y * to + row)
							.copy_from_slice(&upload.data[y * from..y * from + row]);
					}
				}
				encoder.copy_buffer_to_texture(
					wgpu::TexelCopyBufferInfo {
						buffer: &buffer,
						layout: wgpu::TexelCopyBufferLayout {
							offset,
							bytes_per_row: Some(pitch),
							rows_per_image: Some(upload.h),
						},
					},
					upload.target(&sheet.texture),
					upload.extent(),
				);
				offset += size;
			}
		}
		drop(mapped);
		buffer.unmap();
		batches += 1;
	}
}

/// A `layers`-layer `edge`² array texture of `format` and its array view.
fn array_texture(
	device: &wgpu::Device,
	format: wgpu::TextureFormat,
	edge: u32,
	layers: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
	let texture = device.create_texture(&wgpu::TextureDescriptor {
		label: Some("glyph atlas"),
		size: wgpu::Extent3d {
			width:                 edge,
			height:                edge,
			depth_or_array_layers: layers,
		},
		mip_level_count: 1,
		sample_count: 1,
		dimension: wgpu::TextureDimension::D2,
		format,
		usage: wgpu::TextureUsages::TEXTURE_BINDING
			| wgpu::TextureUsages::COPY_DST
			| wgpu::TextureUsages::COPY_SRC,
		view_formats: &[],
	});
	let view = texture.create_view(&wgpu::TextureViewDescriptor {
		dimension: Some(wgpu::TextureViewDimension::D2Array),
		..Default::default()
	});
	(texture, view)
}

impl Sheet {
	/// An array of `layers` pages that grows up to `max_pages`.
	fn new(
		device: &wgpu::Device,
		format: wgpu::TextureFormat,
		edge: u32,
		layers: u32,
		max_pages: u32,
		bpp: u32,
	) -> Self {
		let (texture, view) = array_texture(device, format, edge, layers);
		let pages = (0..layers).map(|_| Page::default()).collect();
		Self {
			texture,
			view,
			format,
			pages,
			max_pages,
			bpp,
			edge,
			overflow: 0,
			compacted: 0,
			backoff: 1,
			pending: Vec::new(),
		}
	}

	fn flush_pending(&mut self, queue: &wgpu::Queue) {
		for upload in self.pending.drain(..) {
			upload.write(queue, &self.texture);
		}
	}

	/// Doubles the layers (at most `max_pages`) into a new texture holding
	/// the old one's pages, copied on the GPU. Its own submission runs after
	/// the uploads queued so far (they reach the old texture first, then the
	/// copy) and before the frame's work, which samples the new texture
	/// once a canvas rebinds it ([`Atlas::textures`]). Returns whether it
	/// grew.
	fn grow(&mut self, gpu: &Gpu) -> bool {
		let old = self.pages.len() as u32;
		let layers = (old * 2).min(self.max_pages);
		if layers <= old {
			return false;
		}
		tracing::debug!(from = old, to = layers, format = ?self.format, "growing the glyph atlas");
		let (texture, view) = array_texture(&gpu.device, self.format, self.edge, layers);
		let label = Some("glyph atlas growth");
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor { label });
		if stage_pending(&gpu.device, &mut encoder, [Some(self), None]).is_some() {
			self.pending.clear();
		} else {
			self.flush_pending(&gpu.queue);
		}
		encoder.copy_texture_to_texture(
			self.texture.as_image_copy(),
			texture.as_image_copy(),
			wgpu::Extent3d {
				width:                 self.edge,
				height:                self.edge,
				depth_or_array_layers: old,
			},
		);
		gpu.queue.submit([encoder.finish()]);
		self.texture = texture;
		self.view = view;
		self.pages.resize_with(layers as usize, Page::default);
		true
	}

	/// Starts `frame`. Right after a frame in which a glyph found no room,
	/// empties every page, so this frame packs the glyphs it draws instead of
	/// finding them pinned again: eviction takes whole pages, and once a
	/// frame's glyphs are scattered over every page (each page holding some
	/// that a later frame drew there) no page can go, however little of it
	/// is in use. A compaction whose own frame still runs out of room (its
	/// glyphs do not fit even packed) doubles the wait before the next.
	/// Returns whether the pages were emptied.
	fn begin_frame(&mut self, frame: u64) -> bool {
		let overflowed = self.overflow != 0 && self.overflow + 1 == frame;
		if self.compacted != 0 && self.compacted + 1 == frame {
			self.backoff = if overflowed {
				(self.backoff * 2).min(MAX_BACKOFF)
			} else {
				1
			};
		}
		if !overflowed || frame < self.compacted + self.backoff {
			return false;
		}
		for page in &mut self.pages {
			*page = Page::default();
		}
		self.compacted = frame;
		true
	}

	/// Allocates `w x h`, growing the array when full ([`Self::grow`]) and,
	/// once it cannot, evicting the least recently used page not touched in
	/// `frame`. Returns the slot and the evicted page, if any.
	fn alloc(
		&mut self,
		gpu: &Gpu,
		w: u32,
		h: u32,
		frame: u64,
	) -> Option<(u32, u32, u32, Option<u32>)> {
		let mut from = 0;
		loop {
			for (i, p) in self.pages.iter_mut().enumerate().skip(from) {
				if let Some((x, y)) = p.alloc(w, h, self.edge) {
					p.last_used = frame;
					return Some((i as u32, x, y, None));
				}
			}
			// Only the new pages can take it.
			from = self.pages.len();
			if !self.grow(gpu) {
				break;
			}
		}
		let (victim, _) = self
			.pages
			.iter()
			.enumerate()
			.filter(|(_, p)| p.last_used < frame)
			.min_by_key(|(_, p)| p.last_used)?;
		let page = &mut self.pages[victim];
		*page = Page { last_used: frame, ..Page::default() };
		let (x, y) = page.alloc(w, h, self.edge)?;
		Some((victim as u32, x, y, Some(victim as u32)))
	}
}

/// Glyph cache over the A8 and RGBA atlases, filled lazily from a
/// [`GlyphSource`].
#[derive(Debug)]
pub struct Atlas {
	mono:     Sheet,
	color:    Sheet,
	glyphs:   FxHashMap<u64, Option<GlyphSlot>>,
	/// Bumped whenever placed glyphs move or vanish (page eviction, clear):
	/// slots read under one epoch stay valid while it lasts.
	epoch:    u64,
	/// Bumped whenever a sheet grows into a new texture: bind groups made
	/// under an earlier count sample the old textures.
	textures: u64,
	/// Glyphs that found no room (every page in use this frame) so far.
	unplaced: u64,
	/// Only needed to recover when the caller never encoded a prepass.
	queue:    Option<wgpu::Queue>,
	#[cfg(test)]
	lookups:  usize,
}

/// A glyph key as the frame's prepass left it ([`Atlas::lookup`]).
#[derive(Copy, Clone, Debug)]
pub enum Lookup {
	/// Placed in this slot.
	Placed(GlyphSlot),
	/// No ink: nothing to draw.
	Inkless,
	/// Found no room (or was never looked up).
	Absent,
}

/// Pages per atlas a [`PageSet`] can name.
const SET_PAGES: u32 = 32;

/// A set of atlas pages (A8 pages in the low half, RGBA in the high half),
/// for marking the pages of glyph slots read in an earlier frame as used.
pub type PageSet = u64;

impl GlyphSlot {
	/// This slot's page as a [`PageSet`], `None` beyond what one can name.
	pub const fn page_set(&self) -> Option<PageSet> {
		if self.page >= SET_PAGES {
			return None;
		}
		Some(1 << (self.page + if self.color { SET_PAGES } else { 0 }))
	}
}

impl Atlas {
	/// Creates both texture arrays with `geo`'s page size, each with its
	/// first `min_layers` pages; they grow to `geo`'s counts on demand.
	/// (OpenGL takes a one-layer array for a plain 2D texture, so it needs
	/// a `min_layers` of 2.)
	pub fn new(device: &wgpu::Device, geo: AtlasGeometry, min_layers: u32) -> Self {
		let edge = geo.page.clamp(16, device.limits().max_texture_dimension_2d);
		let max = |n: u32| n.clamp(1, device.limits().max_texture_array_layers);
		let sheet = |format, pages: u32, bpp| {
			let max_pages = max(pages);
			Sheet::new(device, format, edge, min_layers.clamp(1, max_pages), max_pages, bpp)
		};
		Self {
			mono:     sheet(wgpu::TextureFormat::R8Unorm, geo.mono_pages, 1),
			color:    sheet(wgpu::TextureFormat::Rgba8Unorm, geo.color_pages, 4),
			glyphs:   FxHashMap::default(),
			epoch:    0,
			textures: 0,
			unplaced: 0,
			queue: None,
			#[cfg(test)]
			lookups: 0,
		}
	}

	/// Texel bytes of both texture arrays.
	pub fn bytes(&self) -> u64 {
		[&self.mono, &self.color]
			.iter()
			.map(|s| u64::from(s.edge).pow(2) * s.pages.len() as u64 * u64::from(s.bpp))
			.sum()
	}

	/// Forgets every glyph (a new key space, e.g. a new font system).
	pub fn clear(&mut self) {
		tracing::debug!(glyphs = self.glyphs.len(), "clearing the glyph atlas");
		self.glyphs.clear();
		self.epoch += 1;
		for sheet in [&mut self.mono, &mut self.color] {
			sheet.pending.clear();
			for page in &mut sheet.pages {
				*page = Page::default();
			}
		}
	}

	/// The current epoch: slots read under an earlier one may be stale.
	pub const fn epoch(&self) -> u64 {
		self.epoch
	}

	/// Counts the sheets' texture replacements: a bind group of the views
	/// made under another count is stale.
	pub const fn textures(&self) -> u64 {
		self.textures
	}

	/// How many lookups so far found no room for their glyph.
	pub const fn unplaced(&self) -> u64 {
		self.unplaced
	}

	/// Whether some glyph found no room in `frame` or its upload was skipped.
	pub const fn overflowed(&self, frame: u64) -> bool {
		frame != 0
			&& (self.mono.overflow == frame
				|| self.color.overflow == frame
				|| self.has_pending_uploads())
	}

	pub(crate) const fn has_pending_uploads(&self) -> bool {
		!self.mono.pending.is_empty() || !self.color.pending.is_empty()
	}

	/// Starts `frame`: compacts each atlas that ran out of room in the frame
	/// before ([`Sheet::begin_frame`]), forgetting its glyphs (a new epoch).
	pub fn begin_frame(&mut self, frame: u64) {
		if self.has_pending_uploads() && let Some(queue) = &self.queue {
			tracing::warn!("glyph uploads were not encoded; flushing last frame's bitmaps");
			self.mono.flush_pending(queue);
			self.color.flush_pending(queue);
		}
		for color in [false, true] {
			let sheet = if color {
				&mut self.color
			} else {
				&mut self.mono
			};
			if sheet.begin_frame(frame) {
				tracing::debug!(color, "compacting the glyph atlas: the last frame ran out of room");
				self
					.glyphs
					.retain(|_, slot| slot.is_none_or(|slot| slot.color != color));
				self.epoch += 1;
			}
		}
	}

	/// Marks `pages` used in `frame` (not evictable until the next frame),
	/// as [`Self::get`] does for the pages of the slots it returns.
	pub fn touch(&mut self, pages: PageSet, frame: u64) {
		let mut rest = pages;
		while rest != 0 {
			let bit = rest.trailing_zeros();
			rest &= rest - 1;
			let (sheet, page) = if bit >= SET_PAGES {
				(&mut self.color, bit - SET_PAGES)
			} else {
				(&mut self.mono, bit)
			};
			if let Some(p) = sheet.pages.get_mut(page as usize) {
				p.last_used = frame;
			}
		}
	}

	/// The A8 array view (binding 4).
	pub const fn mono_view(&self) -> &wgpu::TextureView {
		&self.mono.view
	}

	/// The RGBA array view (binding 5).
	pub const fn color_view(&self) -> &wgpu::TextureView {
		&self.color.view
	}

	/// Encodes the serial prepass's atlas copies in submission order before
	/// any draw that samples them. Call after every canvas has prepared
	/// and before planning any canvas: pending slots are not yet readable.
	/// Returns how many staging buffers were needed.
	pub(crate) fn encode_uploads(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
	) -> u32 {
		if !self.has_pending_uploads() {
			return 0;
		}
		let Some(batches) = stage_pending(device, encoder, [Some(&self.mono), Some(&self.color)])
		else {
			return 0;
		};
		self.mono.pending.clear();
		self.color.pending.clear();
		batches
	}

	#[cfg(test)]
	pub(crate) const fn lookups(&self) -> usize {
		self.lookups
	}

	/// What [`Self::get`] did with `key`, read-only (planning after the
	/// frame's glyph prepass).
	pub fn lookup(&self, key: GlyphKey) -> Lookup {
		match self.glyphs.get(&key.0) {
			Some(Some(slot)) => {
				let sheet = if slot.color { &self.color } else { &self.mono };
				if sheet.pending.iter().any(|upload| upload.key == key) {
					Lookup::Absent
				} else {
					Lookup::Placed(*slot)
				}
			},
			Some(None) => Lookup::Inkless,
			None => Lookup::Absent,
		}
	}

	/// Looks up (rasterizing and staging on a miss) the slot for `key`.
	/// `None` for inkless glyphs or when every page is in use this frame.
	pub fn get(
		&mut self,
		gpu: &Gpu,
		source: &mut dyn GlyphSource,
		key: GlyphKey,
		frame: u64,
	) -> Option<GlyphSlot> {
		#[cfg(test)]
		{
			self.lookups += 1;
		}
		if let Some(entry) = self.glyphs.get(&key.0) {
			let slot = (*entry)?;
			let sheet = if slot.color {
				&mut self.color
			} else {
				&mut self.mono
			};
			sheet.pages[slot.page as usize].last_used = frame;
			return Some(slot);
		}
		let Some(img) = source.rasterize(key) else {
			self.glyphs.insert(key.0, None);
			return None;
		};
		if img.width == 0 || img.height == 0 {
			self.glyphs.insert(key.0, None);
			return None;
		}
		let color = img.color;
		let sheet = if color {
			&mut self.color
		} else {
			&mut self.mono
		};
		let (w, h) = (img.width.min(sheet.edge - 1), img.height.min(sheet.edge - 1));
		let stride = img.width.checked_mul(sheet.bpp);
		let bytes = stride.and_then(|s| (s as usize).checked_mul(img.height as usize));
		let Some(stride) = stride.filter(|_| bytes.is_some_and(|n| img.data.len() >= n)) else {
			self.glyphs.insert(key.0, None);
			return None;
		};
		if w == 0 || h == 0 {
			self.glyphs.insert(key.0, None);
			return None;
		}
		let layers = sheet.pages.len();
		let placed = sheet.alloc(gpu, w, h, frame);
		if sheet.pages.len() != layers {
			self.textures += 1;
		}
		let Some((page, x, y, evicted)) = placed else {
			sheet.overflow = frame;
			if self.unplaced == 0 {
				tracing::warn!(
					width = w,
					height = h,
					color,
					"no room in the glyph atlas: every page is in use"
				);
			}
			self.unplaced += 1;
			return None;
		};
		let upload = GlyphUpload {
			key,
			at: wgpu::Origin3d { x, y, z: page },
			w,
			h,
			stride,
			data: img.data,
		};
		if upload.layout(sheet.bpp).1 <= upload_limit(&gpu.device) {
			self.queue.get_or_insert_with(|| gpu.queue.clone());
			sheet.pending.push(upload);
		} else {
			// A single oversize bitmap should not dictate the staging size.
			upload.write(&gpu.queue, &sheet.texture);
		}
		if let Some(p) = evicted {
			tracing::debug!(page = p, color, "evicting a glyph atlas page");
			self
				.glyphs
				.retain(|_, s| s.is_none_or(|s| s.color != color || s.page != p));
			self.epoch += 1;
		}
		let slot = GlyphSlot { page, x, y, w, h, left: img.left, top: img.top, color };
		self.glyphs.insert(key.0, Some(slot));
		Some(slot)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::GlyphImage;

	struct Bitmaps;

	impl GlyphSource for Bitmaps {
		fn rasterize(&mut self, key: GlyphKey) -> Option<GlyphImage> {
			let color = key.0 == 2;
			Some(GlyphImage {
				width: 3,
				height: 2,
				color,
				data: vec![255; if color { 24 } else { 6 }],
				..Default::default()
			})
		}
	}

	#[test]
	fn atlas_batches_mask_and_color_misses_and_recovers_skipped_uploads() {
		let gpu = Gpu::new().unwrap();
		let geo = AtlasGeometry { page: 16, mono_pages: 2, color_pages: 2 };
		let mut atlas = Atlas::new(&gpu.device, geo, 2);
		atlas.begin_frame(1);
		for key in [GlyphKey(1), GlyphKey(2)] {
			assert!(atlas.get(&gpu, &mut Bitmaps, key, 1).is_some());
			assert!(matches!(atlas.lookup(key), Lookup::Absent), "a pending slot cannot be drawn");
		}
		let mut encoder = gpu.device.create_command_encoder(&Default::default());
		assert_eq!(atlas.encode_uploads(&gpu.device, &mut encoder), 1, "both sheets in one buffer");
		assert_eq!(atlas.encode_uploads(&gpu.device, &mut encoder), 0, "a warm frame makes no buffer");
		gpu.queue.submit([encoder.finish()]);
		assert!(matches!(atlas.lookup(GlyphKey(1)), Lookup::Placed(s) if !s.color));
		assert!(matches!(atlas.lookup(GlyphKey(2)), Lookup::Placed(s) if s.color));

		atlas.begin_frame(2);
		let late = GlyphKey(3);
		assert!(atlas.get(&gpu, &mut Bitmaps, late, 2).is_some());
		assert!(atlas.overflowed(2), "a skipped upload asks for another frame");
		atlas.begin_frame(3);
		assert!(matches!(atlas.lookup(late), Lookup::Placed(_)), "the fallback flushes the bitmap");
		assert!(!atlas.overflowed(3));
	}
}

