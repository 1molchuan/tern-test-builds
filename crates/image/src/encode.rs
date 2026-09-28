//! PNG encoding.

use std::io::{self, Write};

use stencil_color::Rgba8;

/// Writes `width × height` straight-alpha `pixels` (rows top to bottom) to
/// `out` as an sRGB-tagged 8-bit RGBA PNG.
///
/// Fails when `out` fails or `pixels` has the wrong length.
pub fn encode_png(width: u32, height: u32, pixels: &[Rgba8], out: impl Write) -> io::Result<()> {
	let mut encoder = png::Encoder::new(out, width, height);
	encoder.set_color(png::ColorType::Rgba);
	encoder.set_depth(png::BitDepth::Eight);
	encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
	let mut writer = encoder.write_header()?;
	writer.write_image_data(bytemuck::cast_slice(pixels))?;
	writer.finish()?;
	Ok(())
}
