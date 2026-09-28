//! The decoders: each checks the header against the [`Limits`], then
//! converts the codec's native output to straight RGBA8.

use std::io::Cursor;

use stencil_color::{Rgb8, Rgba8, mul8};
use zune_jpeg::{
	JpegDecoder,
	zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

use crate::{Bitmap, Error, Format, Limits};

/// Decodes `bytes` as `format` into straight RGBA8.
///
/// Fails with [`Error::TooLarge`] when the header's size exceeds `limits`
/// (before any pixel is decoded), and with [`Error::Malformed`] for invalid
/// or empty images.
pub fn decode(format: Format, bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let bitmap = match format {
		Format::Png => png(bytes, limits),
		Format::Jpeg => jpeg(bytes, limits),
		Format::Gif => gif(bytes, limits),
		Format::Webp => webp(bytes, limits),
	}?;
	let len = u64::from(bitmap.width) * u64::from(bitmap.height);
	if bitmap.pixels.len() as u64 != len {
		return Err(malformed("decoded pixels do not match the image size"));
	}
	Ok(bitmap)
}

/// An [`Error::Malformed`] with `message`.
fn malformed(message: impl ToString) -> Error {
	Error::Malformed(message.to_string())
}

/// The header's `width × height` as `u32`s, when non-empty and within
/// `limits`.
fn admit(width: usize, height: usize, limits: Limits) -> Result<(u32, u32), Error> {
	if width == 0 || height == 0 {
		return Err(malformed("the image has no pixels"));
	}
	let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
		return Err(Error::TooLarge);
	};
	if limits.allow(width, height) {
		Ok((width, height))
	} else {
		Err(Error::TooLarge)
	}
}

/// Packed samples of `N` channels (gray, gray + alpha, RGB or RGBA) →
/// pixels, opaque unless the samples carry alpha.
fn expand<const N: usize>(samples: &[u8]) -> Vec<Rgba8> {
	let expand = |px: &[u8; N]| {
		Rgba8(match N {
			1 => [px[0], px[0], px[0], 255],
			2 => [px[0], px[0], px[0], px[1]],
			3 => [px[0], px[1], px[2], 255],
			_ => [px[0], px[1], px[2], px[3]],
		})
	};
	samples.as_chunks::<N>().0.iter().map(expand).collect()
}

/// PNG: palettes, low and 16-bit depths are normalized to 8-bit samples
/// first.
fn png(bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let mut decoder = png::Decoder::new(Cursor::new(bytes));
	decoder.set_transformations(png::Transformations::normalize_to_color8());
	let mut reader = decoder.read_info().map_err(malformed)?;
	let (width, height) = reader.info().size();
	let (width, height) = admit(width as usize, height as usize, limits)?;
	let size = reader.output_buffer_size().ok_or(Error::TooLarge)?;
	let mut buffer = vec![0; size];
	let info = reader.next_frame(&mut buffer).map_err(malformed)?;
	buffer.truncate(info.buffer_size());
	let pixels = match info.color_type {
		png::ColorType::Rgba => Rgba8::vec_from_bytes(buffer),
		png::ColorType::Rgb => expand::<3>(&buffer),
		png::ColorType::GrayscaleAlpha => expand::<2>(&buffer),
		png::ColorType::Grayscale => expand::<1>(&buffer),
		png::ColorType::Indexed => return Err(malformed("unexpanded PNG palette")),
	};
	Ok(Bitmap { width, height, pixels })
}

/// JPEG: the decoder emits the file's own color space and this converts it.
fn jpeg(bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let mut decoder = JpegDecoder::new(ZCursor::new(bytes));
	decoder.decode_headers().map_err(malformed)?;
	let (width, height) = decoder
		.dimensions()
		.ok_or_else(|| malformed("JPEG without dimensions"))?;
	let (width, height) = admit(width, height, limits)?;
	let space = decoder
		.input_colorspace()
		.ok_or_else(|| malformed("JPEG without a color space"))?;
	if !matches!(
		space,
		ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGB | ColorSpace::CMYK | ColorSpace::YCCK
	) {
		return Err(malformed(format_args!("unsupported JPEG color space {space:?}")));
	}
	decoder.set_options(DecoderOptions::default().jpeg_set_out_colorspace(space));
	let samples = decoder.decode().map_err(malformed)?;
	let pixels = match space {
		ColorSpace::Luma => expand::<1>(&samples),
		ColorSpace::RGB => expand::<3>(&samples),
		ColorSpace::YCbCr => samples
			.as_chunks::<3>()
			.0
			.iter()
			.map(|&[y, cb, cr]| ycbcr_to_rgb(y, cb, cr).opaque())
			.collect(),
		// Adobe stores inverted inks: the channels are already `255 - ink`.
		ColorSpace::CMYK => samples
			.as_chunks::<4>()
			.0
			.iter()
			.map(|&[c, m, y, k]| Rgba8::new(mul8(c, k), mul8(m, k), mul8(y, k), 255))
			.collect(),
		_ => samples
			.as_chunks::<4>()
			.0
			.iter()
			.map(|&[y, cb, cr, k]| Rgb8(ycbcr_to_rgb(y, cb, cr).0.map(|c| mul8(255 - c, k))).opaque())
			.collect(),
	};
	Ok(Bitmap { width, height, pixels })
}

/// JFIF (full-range BT.601) YCbCr → RGB.
fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> Rgb8 {
	let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
	Rgb8([
		to_u8(1.402f32.mul_add(cr, y)),
		to_u8(0.714_136f32.mul_add(-cr, 0.344_136f32.mul_add(-cb, y))),
		to_u8(1.772f32.mul_add(cb, y)),
	])
}

/// A channel value rounded and clamped to `0..=255`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255")]
const fn to_u8(value: f32) -> u8 {
	value.round().clamp(0.0, 255.0) as u8
}

/// GIF: the first frame composed on the logical screen (transparent
/// elsewhere).
fn gif(bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let mut options = gif::DecodeOptions::new();
	options.set_color_output(gif::ColorOutput::RGBA);
	let mut decoder = options.read_info(Cursor::new(bytes)).map_err(malformed)?;
	let (screen_w, screen_h) = (usize::from(decoder.width()), usize::from(decoder.height()));
	let (width, height) = admit(screen_w, screen_h, limits)?;
	let frame = decoder
		.read_next_frame()
		.map_err(malformed)?
		.ok_or_else(|| malformed("GIF without frames"))?;
	let mut pixels = vec![Rgba8::TRANSPARENT; screen_w * screen_h];
	let (left, top, frame_w) =
		(usize::from(frame.left), usize::from(frame.top), usize::from(frame.width));
	let frame_pixels = bytemuck::try_cast_slice::<u8, Rgba8>(&frame.buffer).map_err(malformed)?;
	// Columns of the frame on the screen (none when it starts past the edge).
	let take = frame_w.min(screen_w.saturating_sub(left));
	if take > 0 {
		for (screen_y, row) in (top..screen_h).zip(frame_pixels.chunks_exact(frame_w)) {
			let at = screen_y * screen_w + left;
			pixels[at..at + take].copy_from_slice(&row[..take]);
		}
	}
	Ok(Bitmap { width, height, pixels })
}

/// WebP: the still image (or an animation's first frame).
fn webp(bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(malformed)?;
	let (width, height) = decoder.dimensions();
	let (width, height) = admit(width as usize, height as usize, limits)?;
	let size = decoder.output_buffer_size().ok_or(Error::TooLarge)?;
	let mut buffer = vec![0; size];
	decoder.read_image(&mut buffer).map_err(malformed)?;
	let pixels = if decoder.has_alpha() {
		Rgba8::vec_from_bytes(buffer)
	} else {
		expand::<3>(&buffer)
	};
	Ok(Bitmap { width, height, pixels })
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::encode_png;

	/// A 16×16 JPEG filled with rgb(200, 40, 40) (PIL, quality 90).
	const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xdb\x00C\x00\x03\x02\x02\x03\x02\x02\x03\x03\x03\x03\x04\x03\x03\x04\x05\x08\x05\x05\x04\x04\x05\x0a\x07\x07\x06\x08\x0c\x0a\x0c\x0c\x0b\x0a\x0b\x0b\x0d\x0e\x12\x10\x0d\x0e\x11\x0e\x0b\x0b\x10\x16\x10\x11\x13\x14\x15\x15\x15\x0c\x0f\x17\x18\x16\x14\x18\x12\x14\x15\x14\xff\xdb\x00C\x01\x03\x04\x04\x05\x04\x05\x09\x05\x05\x09\x14\x0d\x0b\x0d\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\xff\xc0\x00\x11\x08\x00\x10\x00\x10\x03\x01\x22\x00\x02\x11\x01\x03\x11\x01\xff\xc4\x00\x15\x00\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\xff\xc4\x00\x14\x10\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xff\xc4\x00\x15\x01\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\x08\xff\xc4\x00\x14\x11\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00?\x00\x8a\x007Z\xaf\xff\xd9";

	/// A PNG of `color` samples at 8 bits.
	fn png_of(width: u32, height: u32, color: png::ColorType, samples: &[u8]) -> Vec<u8> {
		let mut out = Vec::new();
		let mut encoder = png::Encoder::new(&mut out, width, height);
		encoder.set_color(color);
		encoder.set_depth(png::BitDepth::Eight);
		let mut writer = encoder.write_header().unwrap();
		writer.write_image_data(samples).unwrap();
		writer.finish().unwrap();
		out
	}

	#[test]
	fn png_color_types_expand_to_rgba() {
		let pixels = |bytes: &[u8]| decode(Format::Png, bytes, Limits::NONE).unwrap().pixels;
		let gray = png_of(2, 1, png::ColorType::Grayscale, &[9, 200]);
		assert_eq!(pixels(&gray), [Rgba8([9, 9, 9, 255]), Rgba8([200, 200, 200, 255])]);
		let gray_alpha = png_of(1, 1, png::ColorType::GrayscaleAlpha, &[7, 70]);
		assert_eq!(pixels(&gray_alpha), [Rgba8([7, 7, 7, 70])]);
		let rgb = png_of(1, 1, png::ColorType::Rgb, &[1, 2, 3]);
		assert_eq!(pixels(&rgb), [Rgba8([1, 2, 3, 255])]);
		let straight_pixels = [Rgba8([1, 2, 3, 0]), Rgba8([4, 5, 6, 128])];
		let mut straight = Vec::new();
		encode_png(2, 1, &straight_pixels, &mut straight).unwrap();
		assert_eq!(pixels(&straight), straight_pixels, "alpha is not premultiplied");
		assert!(matches!(
			decode(Format::Png, b"\x89PNG\r\n\x1a\n\0junk", Limits::NONE),
			Err(Error::Malformed(_))
		));
	}

	#[test]
	fn jpeg_ycbcr_converts_to_opaque_rgb() {
		let bitmap = decode(Format::Jpeg, JPEG, Limits::NONE).unwrap();
		assert_eq!((bitmap.width, bitmap.height), (16, 16));
		for &Rgba8([r, g, b, a]) in &bitmap.pixels {
			assert_eq!(a, 255);
			assert!(r.abs_diff(200) <= 4 && g.abs_diff(40) <= 4 && b.abs_diff(40) <= 4, "{r} {g} {b}");
		}
		assert!(decode(Format::Jpeg, &JPEG[..40], Limits::NONE).is_err());
	}

	#[test]
	fn limits_reject_before_decoding() {
		let png = png_of(4, 2, png::ColorType::Grayscale, &[0; 8]);
		assert!(decode(Format::Png, &png, Limits { side: 4, pixels: 8 }).is_ok());
		assert_eq!(
			decode(Format::Png, &png, Limits { side: 3, ..Limits::NONE }),
			Err(Error::TooLarge)
		);
		assert_eq!(
			decode(Format::Png, &png, Limits { pixels: 7, ..Limits::NONE }),
			Err(Error::TooLarge)
		);
		// The JPEG header is checked before its entropy-coded data.
		assert_eq!(
			decode(Format::Jpeg, JPEG, Limits { side: 15, ..Limits::NONE }),
			Err(Error::TooLarge)
		);
	}

	#[test]
	fn gif_first_frame_lands_on_the_logical_screen() {
		// A 3×2 screen with a 1×1 opaque frame at (2, 1): the rest stays
		// transparent.
		let mut gif = Vec::new();
		{
			let mut encoder = gif::Encoder::new(&mut gif, 3, 2, &[]).unwrap();
			let mut frame = gif::Frame::from_rgba(1, 1, &mut [10, 20, 30, 255]);
			(frame.left, frame.top) = (2, 1);
			encoder.write_frame(&frame).unwrap();
		}
		assert_eq!(Format::sniff(&gif), Some(Format::Gif));
		let bitmap = decode(Format::Gif, &gif, Limits::NONE).unwrap();
		assert_eq!((bitmap.width, bitmap.height), (3, 2));
		let mut expected = vec![Rgba8::TRANSPARENT; 3 * 2];
		expected[5] = Rgba8([10, 20, 30, 255]);
		assert_eq!(bitmap.pixels, expected);
	}

	#[test]
	fn sniffing_needs_the_full_magic() {
		assert_eq!(Format::sniff(JPEG), Some(Format::Jpeg));
		assert_eq!(Format::sniff(b"\xff\xd8"), None);
		assert_eq!(Format::sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(Format::Webp));
		assert_eq!(Format::sniff(b"RIFF\0\0\0\0WAVE"), None);
		assert_eq!(Format::sniff(b"GIF88a"), None);
	}
}
