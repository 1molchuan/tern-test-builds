//! Image codecs shared by every crate.
//!
//! The one implementation of each image concern the apps need:
//!
//! - **Stills** ([`decode`]): PNG (every color type and depth), JPEG (JFIF
//!   YCbCr, grayscale, RGB and Adobe CMYK/YCCK), GIF (the first frame composed
//!   on its logical screen), WebP (lossy or lossless), BMP (palettes, 16- to
//!   32-bit masks, RLE), ICO (its largest image, PNG or DIB with its mask) and
//!   TIFF (the first image: strips or tiles, uncompressed, `PackBits`, LZW or
//!   Deflate; gray, palette, RGB or CMYK, with alpha). Each produces a
//!   [`Bitmap`] of straight-alpha sRGB [`Rgba8`] pixels, turned upright by the
//!   file's EXIF orientation ([`Orientation`]) the way browsers show it.
//! - **Previews** ([`thumbnail`], [`decode_reduced`]): a JPEG's embedded EXIF
//!   thumbnail, and a JPEG decoded at ½, ¼ or ⅛ size by DCT scaling, far faster
//!   than the full decode, for showing a fitted picture while the full
//!   resolution decodes. A JPEG with restart markers decodes (full or reduced)
//!   on several threads.
//! - **Animations** ([`decode_frames`]): every frame of a GIF, APNG or animated
//!   WebP, composited onto the full canvas (disposal and blending applied), so
//!   each [`Frame`] is ready to display. Stills come through as one frame, so a
//!   viewer needs one code path.
//! - **Metadata** ([`info`]): size, depth, color type, density, frame count and
//!   duration, ICC profile name, orientation and the photographic EXIF fields,
//!   read from the headers without decoding a pixel. EXIF is read by a small
//!   bounds-checked TIFF reader (`exif`), ICC names by an equally small tag
//!   reader (`icc`).
//! - **SVG** ([`svg`]): a parsed [`svg::Svg`] rasterized at any scale, whole or
//!   one pixel region of it, without reparsing on zoom.
//! - **Upload preparation** ([`Bitmap::premultiply`], [`mips`], [`halve`],
//!   [`tile`]): premultiplied alpha, a box-filtered mip pyramid and tiles no
//!   larger than a GPU texture.
//! - **Encoding** ([`encode_png`], [`encode_jpeg`], [`encode_bmp`]): RGBA8 PNG,
//!   baseline JPEG (4:2:0, the standard's tables) and uncompressed BMP (24-bit,
//!   or 32-bit with alpha) for images an app writes out.
//!
//! Every decoder checks the header's size against caller-chosen [`Limits`]
//! before allocating any pixels, so untrusted input (clipboard contents,
//! terminal escape codes, repository files, downloads) cannot demand
//! unbounded memory. Decoding is synchronous: viewers call it on a worker.
//!
//! # Example
//! ```
//! use stencil_color::Rgba8;
//! use stencil_image::{Format, Limits, decode, encode_png};
//!
//! let mut png = Vec::new();
//! encode_png(1, 1, &[Rgba8::new(255, 0, 0, 128)], &mut png).unwrap();
//! let format = Format::sniff(&png).unwrap();
//! let bitmap = decode(format, &png, Limits::NONE).unwrap();
//! assert_eq!((bitmap.width, bitmap.height), (1, 1));
//! assert_eq!(bitmap.pixels, [Rgba8::new(255, 0, 0, 128)]);
//! ```

#[cfg(target_vendor = "apple")]
mod apple;
mod bmp;
mod decode;
mod encode;
mod exif;
mod frames;
mod icc;
mod ico;
mod info;
mod jpeg;
mod mips;
mod orient;
pub mod svg;
mod tiff;
mod tile;

pub use decode::decode;
pub use encode::{encode_bmp, encode_jpeg, encode_png};
pub use frames::{Blend, Dispose, Frame, Frames, decode_frames};
pub use info::{ColorType, Info, info};
pub use jpeg::{Reduced, decode_reduced, thumbnail};
pub use mips::{halve, halve_premul, mips};
pub use orient::{Orientation, orient};
use stencil_color::{PremulRgba8, Rgba8};
pub use tile::{Tile, tile};

/// A raster image: rows of pixels of type `P`, straight-alpha [`Rgba8`] by
/// default ([`PremulBitmap`] for premultiplied pixels ready to upload).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap<P = Rgba8> {
	/// Width in px (never zero for a decoded image).
	pub width:  u32,
	/// Height in px (never zero for a decoded image).
	pub height: u32,
	/// Rows top to bottom, `width × height` pixels.
	pub pixels: Vec<P>,
}

/// A bitmap of premultiplied pixels: what [`mips`], [`svg::Svg::rasterize`]
/// and GPU uploads work in.
pub type PremulBitmap = Bitmap<PremulRgba8>;

impl<P: Copy> Bitmap<P> {
	/// The pixel at `(x, y)`.
	///
	/// # Panics
	/// When `(x, y)` lies outside the bitmap.
	pub fn pixel(&self, x: u32, y: u32) -> P {
		assert!(x < self.width && y < self.height, "pixel ({x}, {y}) outside the bitmap");
		self.pixels[y as usize * self.width as usize + x as usize]
	}

	/// A copy of the pixels inside `rect`, clamped to the bitmap (empty when
	/// `rect` misses it).
	pub fn crop(&self, rect: PixelRect) -> Self {
		let rect = rect.intersect(PixelRect::new(0, 0, self.width, self.height));
		let (x, w) = (rect.x as usize, rect.width as usize);
		let mut pixels = Vec::with_capacity(w * rect.height as usize);
		for row in self
			.pixels
			.chunks_exact(self.width as usize)
			.skip(rect.y as usize)
			.take(rect.height as usize)
		{
			pixels.extend_from_slice(&row[x..x + w]);
		}
		Self { width: rect.width, height: rect.height, pixels }
	}
}

impl Bitmap<Rgba8> {
	/// The bitmap with its color channels multiplied by alpha, converted in
	/// place (no allocation).
	pub fn premultiply(self) -> PremulBitmap {
		let mut pixels: Vec<PremulRgba8> = bytemuck::allocation::cast_vec(self.pixels);
		for px in &mut pixels {
			*px = Rgba8(px.0).premultiply();
		}
		Bitmap { width: self.width, height: self.height, pixels }
	}
}

/// A rectangle of whole pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelRect {
	/// Left edge, in px.
	pub x:      u32,
	/// Top edge, in px.
	pub y:      u32,
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
}

impl PixelRect {
	/// The rectangle at `(x, y)` of `width × height` px.
	pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
		Self { x, y, width, height }
	}

	/// Whether the rectangle covers no pixel.
	pub const fn is_empty(self) -> bool {
		self.width == 0 || self.height == 0
	}

	/// The pixels both rectangles cover (empty, at the origin, when they are
	/// disjoint).
	pub fn intersect(self, other: Self) -> Self {
		let x0 = self.x.max(other.x);
		let y0 = self.y.max(other.y);
		let x1 = self
			.x
			.saturating_add(self.width)
			.min(other.x.saturating_add(other.width));
		let y1 = self
			.y
			.saturating_add(self.height)
			.min(other.y.saturating_add(other.height));
		if x1 <= x0 || y1 <= y0 {
			Self::default()
		} else {
			Self::new(x0, y0, x1 - x0, y1 - y0)
		}
	}
}

/// The raster formats [`decode`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
	/// PNG, including APNG animations.
	Png,
	/// JPEG.
	Jpeg,
	/// GIF, still or animated.
	Gif,
	/// WebP: lossy or lossless, still or animated.
	Webp,
	/// BMP (Windows bitmap).
	Bmp,
	/// ICO (Windows icon): its largest image.
	Ico,
	/// TIFF: its first image.
	Tiff,
}

impl Format {
	/// The format `bytes` start with, by magic number.
	pub fn sniff(bytes: &[u8]) -> Option<Self> {
		if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
			Some(Self::Png)
		} else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
			Some(Self::Jpeg)
		} else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
			Some(Self::Gif)
		} else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
			Some(Self::Webp)
		} else if bmp::sniff(bytes) {
			Some(Self::Bmp)
		} else if ico::sniff(bytes) {
			Some(Self::Ico)
		} else if tiff::sniff(bytes) {
			Some(Self::Tiff)
		} else {
			None
		}
	}

	/// The format's media type (`image/png`, …; ICO is `image/x-icon`).
	pub const fn mime(self) -> &'static str {
		match self {
			Self::Png => "image/png",
			Self::Jpeg => "image/jpeg",
			Self::Gif => "image/gif",
			Self::Webp => "image/webp",
			Self::Bmp => "image/bmp",
			Self::Ico => "image/x-icon",
			Self::Tiff => "image/tiff",
		}
	}

	/// The format's display name (`PNG`, `JPEG`, `GIF`, `WebP`, `BMP`, `ICO`,
	/// `TIFF`).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Png => "PNG",
			Self::Jpeg => "JPEG",
			Self::Gif => "GIF",
			Self::Webp => "WebP",
			Self::Bmp => "BMP",
			Self::Ico => "ICO",
			Self::Tiff => "TIFF",
		}
	}
}

/// The largest image a decoder accepts, checked against the header before
/// any pixel is allocated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limits {
	/// The longest allowed width or height, in px.
	pub side:   u32,
	/// The most pixels (`width × height`) allowed.
	pub pixels: u64,
}

impl Limits {
	/// No limit beyond what the decoders can address.
	pub const NONE: Self = Self { side: u32::MAX, pixels: u64::MAX };

	/// Whether a `width × height` image is within these limits.
	pub const fn allow(self, width: u32, height: u32) -> bool {
		width <= self.side && height <= self.side && (width as u64) * (height as u64) <= self.pixels
	}
}

/// Why decoding or rasterizing failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
	/// The data is not a valid image of the format (the codec's message), or
	/// uses a feature the codec does not support.
	#[error("{0}")]
	Malformed(String),
	/// The image exceeds the caller's [`Limits`] or the address space.
	#[error("image too large")]
	TooLarge,
}

/// An [`Error::Malformed`] with `message`.
pub(crate) fn malformed(message: impl ToString) -> Error {
	Error::Malformed(message.to_string())
}

/// A frame delay as browsers play it: delays of 10 ms or less (ads asking
/// to flash as fast as possible) become 100 ms, as in Chromium and Firefox.
pub(crate) const fn playable_delay(ms: u32) -> u32 {
	if ms <= 10 { 100 } else { ms }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crop_clamps_to_the_bitmap() {
		let bitmap =
			Bitmap { width: 3, height: 2, pixels: (0..6u8).map(|i| Rgba8([i, 0, 0, 255])).collect() };
		let crop = bitmap.crop(PixelRect::new(1, 1, 5, 5));
		assert_eq!((crop.width, crop.height), (2, 1));
		assert_eq!(crop.pixels, [Rgba8([4, 0, 0, 255]), Rgba8([5, 0, 0, 255])]);
		assert!(bitmap.crop(PixelRect::new(3, 0, 1, 1)).pixels.is_empty());
	}

	#[test]
	fn premultiply_keeps_the_size_and_scales_color() {
		let bitmap = Bitmap {
			width:  2,
			height: 1,
			pixels: vec![Rgba8([200, 100, 0, 128]), Rgba8([9, 9, 9, 0])],
		};
		let premul = bitmap.premultiply();
		assert_eq!(premul.pixels, [PremulRgba8([100, 50, 0, 128]), PremulRgba8([0, 0, 0, 0])]);
	}
}
