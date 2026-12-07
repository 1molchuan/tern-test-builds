use std::{
	fmt,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_color::PremulRgba8;

use crate::{Rect, Sampling, Turbulence, Vec2};

/// An immutable pixel source evaluated only for the region and density that are
/// drawn.
pub trait DeferredRaster: fmt::Debug + Send + Sync {
	/// Returns a process-unique source ID for renderer-local cache entries.
	fn id(&self) -> u64;
	/// Returns the source's full extent in user units.
	fn bounds(&self) -> Rect;
	/// Renders the clipped region in premultiplied RGBA at `scale` device pixels
	/// per user unit.
	fn rasterize(&self, scale: f32, clip: Rect) -> Option<DeferredPixels>;
	/// Supplies original texels when the source is itself an image rather
	/// than a raster effect. The pixels are immutable for this source ID.
	fn image(&self) -> Option<DeferredImage<'_>> {
		None
	}
	/// Supplies a noise shader in place of CPU rasterization, when applicable.
	fn turbulence(&self) -> Option<&Turbulence> {
		None
	}
}

/// A deferred image's isolated original pixels, before any resizing.
pub struct DeferredImage<'a> {
	/// Original dimensions in texels.
	pub size:     [u32; 2],
	/// Rows of premultiplied RGBA pixels.
	pub pixels:   &'a [PremulRgba8],
	/// How the original pixels should be sampled.
	pub sampling: Sampling,
}

/// One deferred raster tile, ready for upload and positioned in user units.
#[derive(Debug)]
pub struct DeferredPixels {
	/// Width in texels.
	pub width:     u32,
	/// Height in texels.
	pub height:    u32,
	/// Premultiplied RGBA8 bytes in tightly packed row order.
	pub rgba:      Vec<u8>,
	/// The area these pixels cover in source-local user units.
	pub placement: Rect,
}

impl DeferredPixels {
	/// Takes ownership of premultiplied pixels without copying them for upload.
	pub fn from_premul(width: u32, height: u32, pixels: Vec<PremulRgba8>, placement: Rect) -> Self {
		Self { width, height, rgba: bytemuck::allocation::cast_vec(pixels), placement }
	}
}

/// Allocates a process-unique ID for a retained deferred source.
pub fn deferred_id() -> u64 {
	static NEXT: AtomicU64 = AtomicU64::new(1);
	NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A device pixel grid and its placement in user units.
#[derive(Clone, Copy, Debug)]
pub struct DeferredGrid {
	/// Device pixels from the source origin to the top-left texel corner.
	pub origin:    Vec2,
	/// Width and height in texels.
	pub size:      [u32; 2],
	/// The same area in source-local user units.
	pub placement: Rect,
}

/// Rounds the intersection of `bounds` and `clip` out to complete texels at
/// `scale`.
pub fn deferred_grid(bounds: Rect, scale: f32, clip: Rect) -> Option<DeferredGrid> {
	if !scale.is_finite() || scale <= 0.0 {
		return None;
	}
	let visible = bounds.intersect(&clip);
	if visible.is_empty() {
		return None;
	}
	let x = (visible.x * scale).floor();
	let y = (visible.y * scale).floor();
	let w = (visible.right() * scale).ceil() - x;
	let h = (visible.bottom() * scale).ceil() - y;
	if !w.is_finite()
		|| !h.is_finite()
		|| w < 1.0
		|| h < 1.0
		|| w >= u32::MAX as f32
		|| h >= u32::MAX as f32
	{
		return None;
	}
	Some(DeferredGrid {
		origin:    Vec2::new(x, y),
		size:      [w as u32, h as u32],
		placement: Rect::new(x / scale, y / scale, w / scale, h / scale),
	})
}
