//! CPU-side pixel buffers: uploads ([`ImageData`]) and readbacks ([`Image`]).

use std::{fs::File, io::BufWriter, path::Path};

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

/// A rendered frame read back from the GPU: straight-alpha sRGB RGBA8.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
	/// Width in device px.
	pub width:  u32,
	/// Height in device px.
	pub height: u32,
	/// Tightly packed RGBA rows, straight alpha.
	pub rgba:   Vec<u8>,
}

impl Image {
	/// The `[r, g, b, a]` pixel at `(x, y)`.
	pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
		let i = ((y * self.width + x) * 4) as usize;
		[self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
	}

	/// Writes an sRGB-tagged 8-bit RGBA PNG.
	pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
		let file = BufWriter::new(File::create(path)?);
		let mut encoder = png::Encoder::new(file, self.width, self.height);
		encoder.set_color(png::ColorType::Rgba);
		encoder.set_depth(png::BitDepth::Eight);
		encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
		let mut writer = encoder.write_header()?;
		writer.write_image_data(&self.rgba)?;
		writer.finish()?;
		Ok(())
	}
}
