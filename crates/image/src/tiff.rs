//! TIFF: the first image (`IFD0`) of a baseline file and its common
//! extensions — strips or tiles, uncompressed, `PackBits`, LZW or Deflate
//! (with horizontal differencing), bilevel, grayscale, palette, RGB and
//! CMYK samples of 1, 2, 4, 8 or 16 bits, contiguous or planar, with
//! associated or unassociated alpha. The Orientation tag is reported for
//! [`crate::decode`] to apply. JPEG-compressed, YCbCr, floating-point and
//! `BigTIFF` files are refused. Segments missing from a truncated file stay
//! black and transparent.

use stencil_color::{PremulRgba8, Rgba8, mul8};

use crate::{
	Bitmap, ColorType, Error, Format, Info, Limits, Orientation,
	decode::admit,
	exif::{Entry, Tiff},
	info::still,
	malformed,
};

/// The tags read.
mod tag {
	pub const WIDTH: u16 = 256;
	pub const HEIGHT: u16 = 257;
	pub const BITS: u16 = 258;
	pub const COMPRESSION: u16 = 259;
	pub const PHOTOMETRIC: u16 = 262;
	pub const STRIP_OFFSETS: u16 = 273;
	pub const ORIENTATION: u16 = 274;
	pub const SAMPLES: u16 = 277;
	pub const ROWS_PER_STRIP: u16 = 278;
	pub const STRIP_COUNTS: u16 = 279;
	pub const X_RESOLUTION: u16 = 282;
	pub const PLANAR: u16 = 284;
	pub const RESOLUTION_UNIT: u16 = 296;
	pub const PREDICTOR: u16 = 317;
	pub const COLOR_MAP: u16 = 320;
	pub const TILE_WIDTH: u16 = 322;
	pub const TILE_LENGTH: u16 = 323;
	pub const TILE_OFFSETS: u16 = 324;
	pub const TILE_COUNTS: u16 = 325;
	pub const EXTRA_SAMPLES: u16 = 338;
	pub const SAMPLE_FORMAT: u16 = 339;
}

/// Photometric interpretations.
const WHITE_IS_ZERO: u32 = 0;
const BLACK_IS_ZERO: u32 = 1;
const RGB: u32 = 2;
const PALETTE: u32 = 3;
const SEPARATED: u32 = 5;

/// The first image's description.
struct Image<'a> {
	/// The file.
	tiff:        Tiff<'a>,
	width:       u32,
	height:      u32,
	/// Bits per sample (the first sample's; all are alike in practice).
	bits:        u32,
	/// Samples per pixel.
	samples:     u32,
	photometric: u32,
	compression: u32,
	/// Samples stored in separate planes.
	planar:      bool,
	predictor:   u32,
	/// The extra sample after the color channels is alpha: associated
	/// (premultiplied) or not.
	alpha:       Option<bool>,
	/// The palette's entry.
	color_map:   Option<Entry>,
	orientation: Orientation,
	density:     Option<f32>,
	/// The strips' or tiles' offsets and byte counts.
	offsets:     Vec<u32>,
	counts:      Vec<u32>,
	/// A strip's or tile's width and height in px.
	segment:     (u32, u32),
}

/// Whether `bytes` start like a TIFF (either byte order; not `BigTIFF`).
pub fn sniff(bytes: &[u8]) -> bool {
	bytes.len() >= 8 && (bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"))
}

/// Every value of a `SHORT` or `LONG` entry.
fn uints(tiff: &Tiff<'_>, entry: &Entry) -> Vec<u32> {
	let Some(range) = tiff.value(entry) else {
		return Vec::new();
	};
	match entry.kind {
		3 => range
			.step_by(2)
			.filter_map(|at| tiff.u16(at).map(u32::from))
			.collect(),
		4 => range.step_by(4).filter_map(|at| tiff.u32(at)).collect(),
		_ => Vec::new(),
	}
}

/// Reads IFD0.
fn image(bytes: &[u8]) -> Result<Image<'_>, Error> {
	let tiff =
		Tiff::new(bytes).ok_or_else(|| malformed(stencil_i18n::tr!("error.not_a_tiff_image")))?;
	let ifd = tiff
		.u32(4)
		.ok_or_else(|| malformed(stencil_i18n::tr!("error.truncated_tiff_header")))?;
	let entries = tiff.entries(ifd);
	let find = |tag: u16| entries.iter().find(|e| e.tag == tag).copied();
	let uint = |tag: u16, default: u32| find(tag).and_then(|e| tiff.uint(&e)).unwrap_or(default);
	let width = uint(tag::WIDTH, 0);
	let height = uint(tag::HEIGHT, 0);
	let samples = uint(tag::SAMPLES, 1);
	if uint(tag::SAMPLE_FORMAT, 1) != 1 {
		return Err(malformed(stencil_i18n::tr!("error.unsupported_tiff_sample_format")));
	}
	let alpha = find(tag::EXTRA_SAMPLES)
		.and_then(|e| uints(&tiff, &e).first().copied())
		.and_then(|kind| match kind {
			1 => Some(true),
			2 => Some(false),
			_ => None,
		});
	let density = find(tag::X_RESOLUTION)
		.and_then(|e| tiff.rational(&e))
		.and_then(|x| match uint(tag::RESOLUTION_UNIT, 2) {
			2 => Some(x as f32),
			3 => Some((x * 2.54) as f32),
			_ => None,
		})
		.filter(|d| *d > 0.0);
	let (offsets, counts, segment) = if let Some(tile_width) = find(tag::TILE_WIDTH) {
		let w = tiff.uint(&tile_width).unwrap_or(0);
		let h = uint(tag::TILE_LENGTH, 0);
		let offsets = find(tag::TILE_OFFSETS).map_or_default(|e| uints(&tiff, &e));
		let counts = find(tag::TILE_COUNTS).map_or_default(|e| uints(&tiff, &e));
		(offsets, counts, (w, h))
	} else {
		let rows = uint(tag::ROWS_PER_STRIP, height).clamp(1, height.max(1));
		let offsets = find(tag::STRIP_OFFSETS).map_or_default(|e| uints(&tiff, &e));
		let counts = find(tag::STRIP_COUNTS).map_or_default(|e| uints(&tiff, &e));
		(offsets, counts, (width, rows))
	};
	Ok(Image {
		width,
		height,
		// One value per sample: three or more don't fit in the entry and sit
		// at an offset, which `uint` would read as the value.
		bits: find(tag::BITS)
			.and_then(|e| uints(&tiff, &e).first().copied())
			.unwrap_or(1),
		samples,
		photometric: uint(tag::PHOTOMETRIC, BLACK_IS_ZERO),
		compression: uint(tag::COMPRESSION, 1),
		planar: uint(tag::PLANAR, 1) == 2 && samples > 1,
		predictor: uint(tag::PREDICTOR, 1),
		alpha,
		color_map: find(tag::COLOR_MAP),
		orientation: Orientation::from_exif(uint(tag::ORIENTATION, 1) as u16).unwrap_or_default(),
		density,
		offsets,
		counts,
		segment,
		tiff,
	})
}

impl Image<'_> {
	/// The color channels before any extra sample.
	fn channels(&self) -> Result<u32, Error> {
		match self.photometric {
			WHITE_IS_ZERO | BLACK_IS_ZERO | PALETTE => Ok(1),
			RGB => Ok(3),
			SEPARATED => Ok(4),
			other => Err(malformed(stencil_i18n::tr!(
				"error.unsupported_tiff_color_model",
				other = other.to_string()
			))),
		}
	}

	/// The sample index of alpha, when an extra sample is alpha.
	fn alpha_at(&self) -> Option<usize> {
		let channels = self.channels().ok()?;
		(self.alpha.is_some() && self.samples > channels).then_some(channels as usize)
	}
}

/// A TIFF's metadata.
pub fn info(bytes: &[u8]) -> Result<Info, Error> {
	let image = image(bytes)?;
	let alpha = image.alpha_at().is_some();
	let color = match image.photometric {
		WHITE_IS_ZERO | BLACK_IS_ZERO if alpha => ColorType::GrayAlpha,
		WHITE_IS_ZERO | BLACK_IS_ZERO => ColorType::Gray,
		PALETTE => ColorType::Indexed,
		SEPARATED => ColorType::Cmyk,
		6 => ColorType::YCbCr,
		_ if alpha => ColorType::Rgba,
		_ => ColorType::Rgb,
	};
	let depth = image.bits.min(u32::from(u8::MAX)) as u8;
	let mut info = still(Format::Tiff, image.width, image.height, depth, color);
	info.density = image.density;
	info.orientation = image.orientation;
	Ok(info)
}

/// Decodes a TIFF's first image, as stored, with the orientation to show
/// it in.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<(Bitmap, Orientation), Error> {
	let image = image(bytes)?;
	let (width, height) = admit(image.width as usize, image.height as usize, limits)?;
	let (w, h) = (width as usize, height as usize);
	let bits = image.bits as usize;
	let spp = image.samples as usize;
	let channels = image.channels()? as usize;
	if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
		return Err(malformed(stencil_i18n::tr!(
			"error.unsupported_tiff_depth",
			bits = bits.to_string()
		)));
	}
	if spp < channels || spp > 16 {
		return Err(malformed(stencil_i18n::tr!("error.unsupported_tiff_samples_per_pixel")));
	}
	if image.photometric == PALETTE && bits > 8 {
		return Err(malformed(stencil_i18n::tr!("error.unsupported_tiff_palette_depth")));
	}
	if image.offsets.is_empty() {
		return Err(malformed(stencil_i18n::tr!("error.the_tiff_has_no_strips_or_tiles")));
	}
	let (sw, sh) = (image.segment.0 as usize, image.segment.1 as usize);
	// A segment may overhang the image, but by no more than a tile.
	if sw == 0 || sh == 0 || (sw as u64) * (sh as u64) > (w as u64 * h as u64).max(1 << 22) {
		return Err(malformed(stencil_i18n::tr!("error.bad_tiff_strip_or_tile_size")));
	}
	let (planes, per) = if image.planar { (spp, 1) } else { (1, spp) };
	let row_bytes = (sw * per * bits).div_ceil(8);
	let segment_bytes = row_bytes * sh;
	let little = image.tiff.little;
	let (across, down) = (w.div_ceil(sw), h.div_ceil(sh));
	let index_samples = image.photometric == PALETTE;
	let mut samples = vec![0u8; w * h * spp];
	let mut buf = Vec::new();
	for plane in 0..planes {
		for sy in 0..down {
			for sx in 0..across {
				let index = (plane * down + sy) * across + sx;
				let Some(&offset) = image.offsets.get(index) else {
					continue;
				};
				let count = image
					.counts
					.get(index)
					.map_or(segment_bytes, |&c| c as usize);
				let start = offset as usize;
				let Some(src) = bytes.get(start..start.saturating_add(count).min(bytes.len())) else {
					continue;
				};
				decompress(image.compression, src, segment_bytes, &mut buf)?;
				undo_predictor(image.predictor, &mut buf, row_bytes, per, bits, little)?;
				let (x0, y0) = (sx * sw, sy * sh);
				for (r, row) in buf.chunks_exact(row_bytes).enumerate() {
					let y = y0 + r;
					if y >= h {
						break;
					}
					for c in 0..sw.min(w.saturating_sub(x0)) {
						let pixel = (y * w + x0 + c) * spp;
						for s in 0..per {
							let v = sample(row, c * per + s, bits, little);
							let channel = if image.planar { plane } else { s };
							samples[pixel + channel] = widen(v, bits, index_samples);
						}
					}
				}
			}
		}
	}
	let map = image.color_map.map_or_default(|e| uints(&image.tiff, &e));
	let colors = 1usize << bits.min(8);
	let alpha_at = image.alpha_at();
	let pixels = samples
		.chunks_exact(spp)
		.map(|s| {
			let [r, g, b] = match image.photometric {
				WHITE_IS_ZERO => [255 - s[0]; 3],
				BLACK_IS_ZERO => [s[0]; 3],
				RGB => [s[0], s[1], s[2]],
				PALETTE => {
					let i = usize::from(s[0]);
					let at = |k: usize| map.get(k * colors + i).map_or_default(|v| (v >> 8) as u8);
					[at(0), at(1), at(2)]
				},
				_ => {
					let k = 255 - s[3];
					[mul8(255 - s[0], k), mul8(255 - s[1], k), mul8(255 - s[2], k)]
				},
			};
			let a = alpha_at.map_or(255, |i| s[i]);
			if image.alpha == Some(true) {
				PremulRgba8([r, g, b, a]).unpremultiply()
			} else {
				Rgba8::new(r, g, b, a)
			}
		})
		.collect();
	Ok((Bitmap { width, height, pixels }, image.orientation))
}

/// Sample `i` of a row of `bits`-bit samples (16-bit ones in the file's
/// byte order); 0 past the row's end.
fn sample(row: &[u8], i: usize, bits: usize, little: bool) -> u16 {
	match bits {
		8 => row.get(i).map_or_default(|&b| u16::from(b)),
		16 => row
			.get(i * 2..)
			.and_then(<[u8]>::first_chunk)
			.map_or_default(|&b| {
				if little {
					u16::from_le_bytes(b)
				} else {
					u16::from_be_bytes(b)
				}
			}),
		_ => {
			let bit = i * bits;
			row.get(bit / 8).map_or_default(|&byte| {
				u16::from((byte >> (8 - bits - bit % 8)) & ((1u16 << bits) - 1) as u8)
			})
		},
	}
}

/// A `bits`-bit sample as 8 bits (palette indices stay indices).
fn widen(v: u16, bits: usize, index: bool) -> u8 {
	match bits {
		_ if index => v as u8,
		16 => (v >> 8) as u8,
		8 => v as u8,
		_ => (u32::from(v) * 255 / ((1 << bits) - 1)) as u8,
	}
}

/// Decompresses one strip or tile into `out`, exactly `expected` bytes
/// (missing ones zero).
fn decompress(
	compression: u32,
	src: &[u8],
	expected: usize,
	out: &mut Vec<u8>,
) -> Result<(), Error> {
	out.clear();
	match compression {
		1 => out.extend_from_slice(&src[..src.len().min(expected)]),
		32773 => packbits(src, expected, out),
		5 => lzw(src, expected, out)?,
		8 | 32946 => {
			*out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(src, expected).map_err(
				|e| {
					malformed(stencil_i18n::tr!(
						"error.bad_tiff_deflate_data",
						detail = format!("{:?}", e.status)
					))
				},
			)?;
		},
		other => {
			return Err(malformed(stencil_i18n::tr!(
				"error.unsupported_tiff_compression",
				other = other.to_string()
			)));
		},
	}
	out.resize(expected, 0);
	Ok(())
}

/// Undoes horizontal differencing (predictor 2) row by row.
fn undo_predictor(
	predictor: u32,
	buf: &mut [u8],
	row_bytes: usize,
	per: usize,
	bits: usize,
	little: bool,
) -> Result<(), Error> {
	match (predictor, bits) {
		(1, _) => {},
		(2, 8) => {
			for row in buf.chunks_exact_mut(row_bytes) {
				for i in per..row.len() {
					row[i] = row[i].wrapping_add(row[i - per]);
				}
			}
		},
		(2, 16) => {
			let get = |pair: [u8; 2]| {
				if little {
					u16::from_le_bytes(pair)
				} else {
					u16::from_be_bytes(pair)
				}
			};
			for row in buf.chunks_exact_mut(row_bytes) {
				let (pairs, _) = row.as_chunks_mut::<2>();
				for i in per..pairs.len() {
					let v = get(pairs[i]).wrapping_add(get(pairs[i - per]));
					pairs[i] = if little {
						v.to_le_bytes()
					} else {
						v.to_be_bytes()
					};
				}
			}
		},
		_ => {
			return Err(malformed(stencil_i18n::tr!(
				"error.unsupported_tiff_predictor",
				predictor = predictor.to_string()
			)));
		},
	}
	Ok(())
}

/// `PackBits` runs.
fn packbits(src: &[u8], expected: usize, out: &mut Vec<u8>) {
	let mut i = 0;
	while i < src.len() && out.len() < expected {
		let n = src[i] as i8;
		i += 1;
		if n >= 0 {
			let end = (i + n as usize + 1).min(src.len());
			out.extend_from_slice(&src[i..end]);
			i = end;
		} else if n != -128 {
			let Some(&b) = src.get(i) else {
				break;
			};
			i += 1;
			out.extend(std::iter::repeat_n(b, (1 - isize::from(n)) as usize));
		}
	}
}

/// TIFF's LZW: codes of 9 to 12 bits, most significant bit first, widened
/// one code early; Clear (256) restarts the table, 257 ends.
fn lzw(src: &[u8], expected: usize, out: &mut Vec<u8>) -> Result<(), Error> {
	const CLEAR: usize = 256;
	const END: usize = 257;
	const SIZE: usize = 4096;
	if src.starts_with(&[0, 1]) {
		return Err(malformed(stencil_i18n::tr!("error.unsupported_old_style_tiff_lzw")));
	}
	let mut prefix = vec![0u16; SIZE];
	let mut suffix = vec![0u8; SIZE];
	let mut first = vec![0u8; SIZE];
	let mut length = vec![0u16; SIZE];
	for i in 0..256 {
		(suffix[i], first[i], length[i]) = (i as u8, i as u8, 1);
	}
	let (mut next, mut width) = (258usize, 9u32);
	let mut prev: Option<usize> = None;
	let (mut acc, mut held, mut i) = (0u32, 0u32, 0usize);
	while out.len() < expected {
		while held < width {
			let Some(&b) = src.get(i) else {
				return Ok(());
			};
			i += 1;
			acc = (acc << 8) | u32::from(b);
			held += 8;
		}
		held -= width;
		let code = ((acc >> held) & ((1 << width) - 1)) as usize;
		acc &= (1 << held) - 1;
		match code {
			CLEAR => (next, width, prev) = (258, 9, None),
			END => break,
			_ => {
				let known = code < 256 || (code > END && code < next);
				match prev {
					Some(p) => {
						if !known && code != next {
							return Err(malformed(stencil_i18n::tr!("error.bad_tiff_lzw_code")));
						}
						if next < SIZE {
							let f = if known { first[code] } else { first[p] };
							prefix[next] = p as u16;
							suffix[next] = f;
							first[next] = first[p];
							length[next] = length[p] + 1;
							next += 1;
						}
					},
					None if !known => {
						return Err(malformed(stencil_i18n::tr!("error.bad_tiff_lzw_code")));
					},
					None => {},
				}
				let len = usize::from(length[code]);
				let start = out.len();
				out.resize(start + len, 0);
				let mut c = code;
				for slot in out[start..].iter_mut().rev() {
					*slot = suffix[c];
					c = usize::from(prefix[c]);
				}
				prev = Some(code);
				if next + 1 >= 1 << width && width < 12 {
					width += 1;
				}
			},
		}
	}
	out.truncate(expected);
	Ok(())
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::tag;
	use crate::{Format, Limits, decode, exif::tests::tiff, info};

	type Field = (u16, u16, u32, Vec<u8>);

	fn short(little: bool, v: u16) -> Vec<u8> {
		crate::exif::tests::short(little, v)
	}

	fn long(little: bool, v: u32) -> Vec<u8> {
		(if little {
			v.to_le_bytes()
		} else {
			v.to_be_bytes()
		})
		.to_vec()
	}

	fn shorts(little: bool, vs: &[u16]) -> Vec<u8> {
		vs.iter().flat_map(|&v| short(little, v)).collect()
	}

	/// A TIFF of `fields` whose one strip (or tile, with `tiles`) holds
	/// `data`, placed after the IFD.
	fn file(little: bool, fields: &[Field], tiles: bool, data: &[u8]) -> Vec<u8> {
		let (offsets, counts) = if tiles {
			(tag::TILE_OFFSETS, tag::TILE_COUNTS)
		} else {
			(tag::STRIP_OFFSETS, tag::STRIP_COUNTS)
		};
		// The offset is an inline LONG: the block's length doesn't depend on it.
		let build = |at: u32| {
			let mut all = fields.to_vec();
			all.push((offsets, 4, 1, long(little, at)));
			all.push((counts, 4, 1, long(little, data.len() as u32)));
			tiff(little, &all, &[])
		};
		let at = build(0).len() as u32;
		let mut out = build(at);
		out.extend_from_slice(data);
		out
	}

	/// The fields of a `width × height` image of `bits` per sample
	/// (`samples` of them), color model `photometric`, `compression`.
	fn fields(
		little: bool,
		(width, height): (u16, u16),
		bits: u16,
		samples: u16,
		photometric: u16,
		compression: u16,
	) -> Vec<Field> {
		vec![
			(tag::WIDTH, 3, 1, short(little, width)),
			(tag::HEIGHT, 3, 1, short(little, height)),
			(tag::BITS, 3, u32::from(samples), shorts(little, &vec![bits; usize::from(samples)])),
			(tag::COMPRESSION, 3, 1, short(little, compression)),
			(tag::PHOTOMETRIC, 3, 1, short(little, photometric)),
			(tag::SAMPLES, 3, 1, short(little, samples)),
		]
	}

	fn pixels(bytes: &[u8]) -> Vec<Rgba8> {
		assert_eq!(Format::sniff(bytes), Some(Format::Tiff));
		decode(Format::Tiff, bytes, Limits::NONE).unwrap().pixels
	}

	const RED: Rgba8 = Rgba8::new(255, 0, 0, 255);
	const BLUE: Rgba8 = Rgba8::new(0, 0, 255, 255);
	const WHITE: Rgba8 = Rgba8::new(255, 255, 255, 255);
	const BLACK: Rgba8 = Rgba8::new(0, 0, 0, 255);

	/// 9-bit LZW codes, most significant bit first.
	fn lzw_codes(codes: &[u16]) -> Vec<u8> {
		let (mut out, mut acc, mut held) = (Vec::new(), 0u32, 0);
		for &c in codes {
			acc = (acc << 9) | u32::from(c);
			held += 9;
			while held >= 8 {
				held -= 8;
				out.push((acc >> held) as u8);
			}
		}
		if held > 0 {
			out.push((acc << (8 - held)) as u8);
		}
		out
	}

	#[test]
	fn rgb_in_both_byte_orders() {
		for little in [true, false] {
			let rgb = fields(little, (2, 1), 8, 3, 2, 1);
			let rgb = file(little, &rgb, false, &[255, 0, 0, 0, 0, 255]);
			assert_eq!(pixels(&rgb), [RED, BLUE], "little: {little}");
			let meta = info(&rgb).unwrap();
			assert_eq!((meta.format, meta.width, meta.height), (Format::Tiff, 2, 1));
			assert_eq!((meta.depth, meta.color), (8, crate::ColorType::Rgb));
		}
	}

	#[test]
	fn bilevel_and_sixteen_bit_gray() {
		// WhiteIsZero: set bits are black.
		let bilevel = file(true, &fields(true, (3, 1), 1, 1, 0, 1), false, &[0b0100_0000]);
		assert_eq!(pixels(&bilevel), [WHITE, BLACK, WHITE]);
		// 16-bit BlackIsZero keeps the high byte.
		let gray = fields(false, (2, 1), 16, 1, 1, 1);
		let gray = file(false, &gray, false, &[0xff, 0x00, 0x80, 0xff]);
		assert_eq!(pixels(&gray), [WHITE, Rgba8::new(128, 128, 128, 255)]);
	}

	#[test]
	fn packbits_with_associated_alpha() {
		let mut f = fields(true, (3, 1), 8, 4, 2, 32773);
		f.push((tag::EXTRA_SAMPLES, 3, 1, short(true, 1)));
		// A literal premultiplied red at half alpha, then a run of eight zeros.
		let data = [3, 128, 0, 0, 128, 0xf9, 0];
		assert_eq!(pixels(&file(true, &f, false, &data)), [
			Rgba8::new(255, 0, 0, 128),
			Rgba8::TRANSPARENT,
			Rgba8::TRANSPARENT,
		]);
		assert_eq!(info(&file(true, &f, false, &data)).unwrap().color, crate::ColorType::Rgba);
	}

	#[test]
	fn lzw_with_differencing() {
		// Gray 3×1, differenced [10, 5, 5]: codes Clear, 10, 5, 5, End.
		let mut f = fields(true, (3, 1), 8, 1, 1, 5);
		f.push((tag::PREDICTOR, 3, 1, short(true, 2)));
		let data = lzw_codes(&[256, 10, 5, 5, 257]);
		let gray = |v| Rgba8::new(v, v, v, 255);
		assert_eq!(pixels(&file(true, &f, false, &data)), [gray(10), gray(15), gray(20)]);
		// A code naming the entry being made (KwKwK): "a", then "aa".
		let f = fields(true, (3, 1), 8, 1, 1, 5);
		let data = lzw_codes(&[256, 97, 258, 257]);
		assert_eq!(pixels(&file(true, &f, false, &data)), [gray(97); 3]);
	}

	#[test]
	fn deflate_palettes_and_tiles() {
		// A palette: index 1 is red.
		let mut map = vec![0u16; 3 * 256];
		map[1] = 0xffff;
		map[512 + 2] = 0xffff;
		let mut f = fields(true, (3, 1), 8, 1, 3, 8);
		f.push((tag::COLOR_MAP, 3, map.len() as u32, shorts(true, &map)));
		let data = miniz_oxide::deflate::compress_to_vec_zlib(&[1, 2, 0], 6);
		assert_eq!(pixels(&file(true, &f, false, &data)), [RED, BLUE, BLACK]);
		// One 16×16 tile over a 2×2 gray image.
		let mut f = fields(true, (2, 2), 8, 1, 1, 1);
		f.push((tag::TILE_WIDTH, 3, 1, short(true, 16)));
		f.push((tag::TILE_LENGTH, 3, 1, short(true, 16)));
		let mut tile = vec![0u8; 256];
		tile[..2].copy_from_slice(&[1, 2]);
		tile[16..18].copy_from_slice(&[3, 4]);
		let gray = |v| Rgba8::new(v, v, v, 255);
		assert_eq!(pixels(&file(true, &f, true, &tile)), [gray(1), gray(2), gray(3), gray(4)]);
	}

	#[test]
	fn orientation_turns_the_image() {
		let mut f = fields(true, (2, 1), 8, 3, 2, 1);
		f.push((tag::ORIENTATION, 3, 1, short(true, 6)));
		let turned = file(true, &f, false, &[255, 0, 0, 0, 0, 255]);
		let meta = info(&turned).unwrap();
		assert_eq!((meta.width, meta.height), (1, 2));
		let bitmap = decode(Format::Tiff, &turned, Limits::NONE).unwrap();
		assert_eq!((bitmap.width, bitmap.height), (1, 2));
	}

	#[test]
	fn broken_files_fail_without_panicking() {
		let bad = lzw_codes(&[256, 1, 2, 3, 300]);
		let bad = file(true, &fields(true, (2, 1), 8, 3, 2, 5), false, &bad);
		assert!(decode(Format::Tiff, &bad, Limits::NONE).is_err(), "a code past the table");
		for cut in 0..bad.len() {
			let _ = decode(Format::Tiff, &bad[..cut], Limits::NONE);
			let _ = info(&bad[..cut]);
		}
		let jpeg = file_with_compression(7);
		assert!(decode(Format::Tiff, &jpeg, Limits::NONE).is_err());
	}

	fn file_with_compression(compression: u16) -> Vec<u8> {
		file(true, &fields(true, (1, 1), 8, 1, 1, compression), false, &[0])
	}
}
