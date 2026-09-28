//! Raster image codecs shared by every crate.
//!
//! The one implementation of each decoder the apps need: PNG (every color
//! type and depth), JPEG (JFIF YCbCr, grayscale, RGB and Adobe CMYK/YCCK),
//! GIF (the first frame composed on its logical screen) and WebP (lossy or
//! lossless, still). Each produces a [`Bitmap`] of straight-alpha sRGB
//! [`Rgba8`] pixels; [`Format::sniff`] tells the formats apart by magic
//! number and [`encode_png`] writes them back out.
//!
//! [`decode`] checks the header's size against caller-chosen [`Limits`]
//! before allocating any pixels, so untrusted input (clipboard contents,
//! terminal escape codes, repository files, downloads) cannot demand
//! unbounded memory. Premultiplying, cropping and resampling stay with the
//! callers.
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

mod decode;
mod encode;

pub use decode::decode;
pub use encode::encode_png;
use stencil_color::Rgba8;

/// A decoded image: straight-alpha sRGB pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
	/// Width in px (never zero for a decoded image).
	pub width:  u32,
	/// Height in px (never zero for a decoded image).
	pub height: u32,
	/// Rows top to bottom, `width × height` pixels.
	pub pixels: Vec<Rgba8>,
}

/// The raster formats [`decode`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
	/// PNG (the default image of APNGs).
	Png,
	/// JPEG.
	Jpeg,
	/// GIF (first frame).
	Gif,
	/// WebP (lossy or lossless, still).
	Webp,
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
		} else {
			None
		}
	}

	/// The format's display name (`PNG`, `JPEG`, `GIF`, `WebP`).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Png => "PNG",
			Self::Jpeg => "JPEG",
			Self::Gif => "GIF",
			Self::Webp => "WebP",
		}
	}
}

/// The largest image [`decode`] accepts, checked against the header before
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

/// Why [`decode`] failed.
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
