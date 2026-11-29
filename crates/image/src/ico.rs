//! ICO (Windows icons, and CUR cursors): a directory of images, of which the
//! largest (then the deepest) is shown, whether stored as a PNG or as a DIB
//! with its AND mask ([`crate::bmp::decode_icon`]).

use crate::{Bitmap, ColorType, Error, Format, Info, Limits, bmp, info::still, malformed};

/// One directory entry: where its image sits and what it claims to be.
struct Entry<'a> {
	/// Width in px.
	width:  u32,
	/// Height in px.
	height: u32,
	/// Bits per pixel (0: unstated).
	bpp:    u16,
	/// The image: a PNG or a DIB.
	data:   &'a [u8],
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
	Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
	Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// Whether `bytes` start like an icon file: type 1 with a directory of at
/// least one entry that fits.
pub fn sniff(bytes: &[u8]) -> bool {
	let count = u16_at(bytes, 4).map_or_default(usize::from);
	bytes.starts_with(&[0, 0, 1, 0]) && count > 0 && bytes.len() >= 6 + 16 * count
}

/// The entry shown: the largest, then the deepest.
fn pick(bytes: &[u8]) -> Result<Entry<'_>, Error> {
	if !bytes.starts_with(&[0, 0]) || !matches!(u16_at(bytes, 2), Some(1 | 2)) {
		return Err(malformed(stencil_i18n::tr!("error.not_an_ico_image")));
	}
	let count = usize::from(u16_at(bytes, 4).unwrap_or(0));
	let side = |b: u8| if b == 0 { 256 } else { u32::from(b) };
	let mut best: Option<Entry<'_>> = None;
	for i in 0..count {
		let at = 6 + 16 * i;
		let Some(e) = bytes.get(at..at + 16) else {
			break;
		};
		let (Some(size), Some(offset)) = (u32_at(e, 8), u32_at(e, 12)) else {
			continue;
		};
		let start = offset as usize;
		let end = start.saturating_add(size as usize).min(bytes.len());
		let Some(data) = bytes.get(start..end).filter(|d| !d.is_empty()) else {
			continue;
		};
		let entry =
			Entry { width: side(e[0]), height: side(e[1]), bpp: u16_at(e, 6).unwrap_or(0), data };
		let better = best.as_ref().is_none_or(|b| {
			let area = |e: &Entry<'_>| u64::from(e.width) * u64::from(e.height);
			(area(&entry), entry.bpp) > (area(b), b.bpp)
		});
		if better {
			best = Some(entry);
		}
	}
	best.ok_or_else(|| malformed(stencil_i18n::tr!("error.the_icon_has_no_images")))
}

/// Whether an entry's image is a PNG.
fn is_png(data: &[u8]) -> bool {
	data.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// An icon's metadata: its shown entry's.
pub fn info(bytes: &[u8]) -> Result<Info, Error> {
	let entry = pick(bytes)?;
	if is_png(entry.data) {
		return Ok(Info { format: Format::Ico, ..crate::info::read(Format::Png, entry.data)? });
	}
	let dib = bmp::dib(entry.data, true)?;
	let (depth, color) = match dib.bpp {
		1 | 2 | 4 | 8 => (dib.bpp as u8, ColorType::Indexed),
		_ => (8, ColorType::Rgba),
	};
	Ok(still(Format::Ico, dib.width, dib.height, depth, color))
}

/// Decodes an icon's shown entry.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<Bitmap, Error> {
	let entry = pick(bytes)?;
	tracing::trace!(width = entry.width, height = entry.height, bpp = entry.bpp, "icon entry");
	if is_png(entry.data) {
		crate::decode(Format::Png, entry.data, limits)
	} else {
		bmp::decode_icon(entry.data, limits)
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use crate::{Format, Limits, decode, encode_png, info};

	/// An icon file of `images` (directory width byte, height byte, bpp,
	/// image bytes).
	fn ico(images: &[(u8, u8, u16, Vec<u8>)]) -> Vec<u8> {
		let mut out = vec![0, 0, 1, 0];
		out.extend_from_slice(&(images.len() as u16).to_le_bytes());
		let mut offset = 6 + 16 * images.len();
		for (w, h, bpp, data) in images {
			out.extend_from_slice(&[*w, *h, 0, 0]);
			out.extend_from_slice(&1u16.to_le_bytes());
			out.extend_from_slice(&bpp.to_le_bytes());
			out.extend_from_slice(&(data.len() as u32).to_le_bytes());
			out.extend_from_slice(&(offset as u32).to_le_bytes());
			offset += data.len();
		}
		for (.., data) in images {
			out.extend_from_slice(data);
		}
		out
	}

	/// A 2×2 DIB of `bpp` 24 or 32 (pixel rows bottom-up, BGR(A)) with an
	/// AND mask whose rows are `mask` (bottom-up, one byte each).
	fn dib(bpp: u16, rows: &[&[u8]; 2], mask: [u8; 2]) -> Vec<u8> {
		let mut out = Vec::new();
		out.extend_from_slice(&40u32.to_le_bytes());
		out.extend_from_slice(&2i32.to_le_bytes());
		out.extend_from_slice(&4i32.to_le_bytes());
		out.extend_from_slice(&1u16.to_le_bytes());
		out.extend_from_slice(&bpp.to_le_bytes());
		out.extend_from_slice(&[0; 24]);
		for row in rows {
			out.extend_from_slice(row);
		}
		for m in mask {
			out.extend_from_slice(&[m, 0, 0, 0]);
		}
		out
	}

	#[test]
	fn the_largest_entry_shows_with_its_mask() {
		let red = [0, 0, 255];
		let blue = [255, 0, 0];
		// 24-bit rows pad to 8 bytes.
		let bottom: Vec<u8> = [red, blue].concat().into_iter().chain([0, 0]).collect();
		let top: Vec<u8> = [blue, red].concat().into_iter().chain([0, 0]).collect();
		let big = dib(24, &[&bottom[..], &top[..]], [0b0100_0000, 0]);
		let mut small_png = Vec::new();
		encode_png(1, 1, &[Rgba8::new(9, 9, 9, 255)], &mut small_png).unwrap();
		let file = ico(&[(1, 1, 32, small_png), (2, 2, 24, big)]);
		assert_eq!(Format::sniff(&file), Some(Format::Ico));
		let meta = info(&file).unwrap();
		assert_eq!((meta.format, meta.width, meta.height), (Format::Ico, 2, 2));
		let bitmap = decode(Format::Ico, &file, Limits::NONE).unwrap();
		let (r, b) = (Rgba8::new(255, 0, 0, 255), Rgba8::new(0, 0, 255, 255));
		// The bottom row's second pixel is masked out.
		assert_eq!(bitmap.pixels, [b, r, r, Rgba8::TRANSPARENT]);
	}

	#[test]
	fn alpha_wins_over_the_mask_and_pngs_embed() {
		let px = |a: u8| [10, 20, 30, a];
		let rows = [px(255), px(0)].concat();
		let file = ico(&[(2, 2, 32, dib(32, &[&rows[..], &rows[..]], [0xff, 0xff]))]);
		let bitmap = decode(Format::Ico, &file, Limits::NONE).unwrap();
		let (on, off) = (Rgba8::new(30, 20, 10, 255), Rgba8::new(30, 20, 10, 0));
		assert_eq!(bitmap.pixels, [on, off, on, off], "alpha, not the all-set mask");

		let mut png = Vec::new();
		encode_png(3, 1, &[Rgba8::new(1, 2, 3, 4); 3], &mut png).unwrap();
		let file = ico(&[(3, 1, 32, png)]);
		let bitmap = decode(Format::Ico, &file, Limits::NONE).unwrap();
		assert_eq!((bitmap.width, bitmap.height), (3, 1));
		assert_eq!(info(&file).unwrap().format, Format::Ico);
	}

	#[test]
	fn broken_directories_fail_without_panicking() {
		let blank = [0u8; 8];
		let file = ico(&[(2, 2, 24, dib(24, &[&blank[..], &blank[..]], [0, 0]))]);
		for cut in 0..file.len() {
			let _ = decode(Format::Ico, &file[..cut], Limits::NONE);
		}
		assert!(decode(Format::Ico, &[0, 0, 1, 0, 0, 0], Limits::NONE).is_err());
	}
}
