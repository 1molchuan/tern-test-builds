//! CPU-side pixel buffers: uploads ([`ImageData`]) and readbacks ([`Image`]).

use std::{fs::File, io::BufWriter, path::Path};

use stencil_color::Rgba8;

/// Pixel layout of an [`ImageData`] upload.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
	/// 4 bytes per pixel, sRGB-encoded, premultiplied alpha.
	Rgba8Premul,
	/// 1 byte of coverage per pixel (vector masks, icons).
	A8,
}

/// Pixels to upload with
/// [`Renderer::upload_image`](crate::Renderer::upload_image).
///
/// Raw texel bytes, since the layout varies with [`ImageFormat`]: producers
/// of [`ImageFormat::Rgba8Premul`] build `Vec<PremulRgba8>` and hand it over
/// with `bytemuck::cast_vec`.
#[derive(Clone, Debug)]
pub struct ImageData {
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
	/// Pixel layout of `bytes`.
	pub format: ImageFormat,
	/// Tightly packed rows, top to bottom.
	pub bytes:  Vec<u8>,
}

/// A rendered frame read back from the GPU: straight-alpha sRGB pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
	/// Width in device px.
	pub width:  u32,
	/// Height in device px.
	pub height: u32,
	/// Rows top to bottom, `width × height` pixels.
	pub pixels: Vec<Rgba8>,
}

impl Image {
	/// The pixel at `(x, y)`.
	pub fn pixel(&self, x: u32, y: u32) -> Rgba8 {
		self.pixels[(y * self.width + x) as usize]
	}

	/// Writes an sRGB-tagged 8-bit RGBA PNG.
	pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
		let file = BufWriter::new(File::create(path)?);
		stencil_image::encode_png(self.width, self.height, &self.pixels, file)
	}
}
