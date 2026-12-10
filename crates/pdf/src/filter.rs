//! PDF stream filter decoders and predictors (ISO 32000-1 §7.4).
//!
//! Implements `FlateDecode`, `ASCIIHexDecode`, `ASCII85Decode`, `LZWDecode`,
//! `RunLengthDecode`, `CCITTFaxDecode` (Group 3 1D/2D & Group 4 2D), `Crypt`
//! pass-through, and TIFF Predictor 2 + PNG Predictors 10–15.

use std::{io::Read, sync::LazyLock};

use flate2::read::{DeflateDecoder, ZlibDecoder};

use crate::{
	error::{PdfError, Result},
	lexer::{hex_nibble, is_whitespace},
	object::{Dict, Object},
};

/// Terminal image encoding left for the image decoder after any outer stream
/// filters run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageStreamEncoding {
	/// Raw uncompressed sample bytes ready for color-space decoding.
	Raw,
	/// JPEG (`DCTDecode`) bitstream.
	Jpeg {
		/// Optional `/ColorTransform` decode parameter (`0` = none, `1` =
		/// YCbCr/YCCK).
		color_transform: Option<i64>,
	},
	/// JPEG 2000 (`JPXDecode`) bitstream.
	Jpx,
	/// JBIG2 (`JBIG2Decode`) bitstream.
	Jbig2,
}

/// Decodes a PDF stream by applying its full `/Filter` chain and
/// `/DecodeParms`.
pub fn decode_stream(
	raw: &[u8],
	dict: &Dict,
	resolve: &dyn Fn(&Object) -> Object,
) -> Result<Vec<u8>> {
	let steps = extract_filter_chain(dict, resolve);
	if steps.is_empty() {
		return Ok(raw.to_vec());
	}

	let mut buf = raw.to_vec();
	for (name, parms) in steps {
		buf = apply_single_filter(&buf, &name, parms.as_ref())?;
	}
	Ok(buf)
}

/// Decodes all filters preceding a terminal image codec (`DCTDecode`,
/// `JPXDecode`, `JBIG2Decode`), returning the resulting bytes together with
/// their [`ImageStreamEncoding`].
pub fn decode_stream_for_image(
	raw: &[u8],
	dict: &Dict,
	resolve: &dyn Fn(&Object) -> Object,
) -> Result<(Vec<u8>, ImageStreamEncoding)> {
	let steps = extract_filter_chain(dict, resolve);
	if steps.is_empty() {
		return Ok((raw.to_vec(), ImageStreamEncoding::Raw));
	}

	let mut buf = raw.to_vec();
	let last_idx = steps.len() - 1;
	for (idx, (name, parms)) in steps.into_iter().enumerate() {
		if idx == last_idx {
			match canonical_filter_name(&name) {
				"DCTDecode" => {
					let color_transform = parms.as_ref().and_then(|d| d.get_i64("ColorTransform"));
					return Ok((buf, ImageStreamEncoding::Jpeg { color_transform }));
				},
				"JPXDecode" => return Ok((buf, ImageStreamEncoding::Jpx)),
				"JBIG2Decode" => return Ok((buf, ImageStreamEncoding::Jbig2)),
				_ => {},
			}
		}
		buf = apply_single_filter(&buf, &name, parms.as_ref())?;
	}

	Ok((buf, ImageStreamEncoding::Raw))
}

/// Normalizes inline-image and PDF shorthand filter names to their canonical
/// names.
fn canonical_filter_name(name: &str) -> &str {
	match name {
		"Fl" | "FlateDecode" => "FlateDecode",
		"AHx" | "ASCIIHexDecode" => "ASCIIHexDecode",
		"A85" | "ASCII85Decode" => "ASCII85Decode",
		"LZW" | "LZWDecode" => "LZWDecode",
		"RL" | "RunLengthDecode" => "RunLengthDecode",
		"CCF" | "CCITTFaxDecode" => "CCITTFaxDecode",
		"DCT" | "DCTDecode" => "DCTDecode",
		other => other,
	}
}

/// Extracts `(filter_name, optional_decode_parms)` pairs from `/Filter`/`/F`
/// and `/DecodeParms`/`/DP`.
fn extract_filter_chain(
	dict: &Dict,
	resolve: &dyn Fn(&Object) -> Object,
) -> Vec<(String, Option<Dict>)> {
	let Some(filter_obj) = dict.get("Filter").or_else(|| dict.get("F")) else {
		return Vec::new();
	};
	let filter_resolved = resolve(filter_obj);

	let names: Vec<String> = match filter_resolved {
		Object::Name(n) => vec![n.to_string()],
		Object::Array(arr) => arr
			.iter()
			.filter_map(|item| resolve(item).as_name().map(str::to_string))
			.collect(),
		_ => return Vec::new(),
	};

	if names.is_empty() {
		return Vec::new();
	}

	let parms_resolved = dict
		.get("DecodeParms")
		.or_else(|| dict.get("DP"))
		.map(resolve);
	let mut out = Vec::with_capacity(names.len());

	for (i, name) in names.into_iter().enumerate() {
		let parm = match &parms_resolved {
			Some(Object::Dict(d)) if i == 0 => Some(d.clone()),
			Some(Object::Array(arr)) => arr.get(i).and_then(|item| resolve(item).as_dict().cloned()),
			_ => None,
		};
		out.push((name, parm));
	}

	out
}

/// Applies one PDF stream filter.
fn apply_single_filter(data: &[u8], name: &str, parms: Option<&Dict>) -> Result<Vec<u8>> {
	match canonical_filter_name(name) {
		"FlateDecode" => {
			let decoded = decode_flate(data)?;
			Ok(apply_predictor(&decoded, parms))
		},
		"ASCIIHexDecode" => Ok(decode_ascii_hex(data)),
		"ASCII85Decode" => decode_ascii85(data),
		"LZWDecode" => {
			let early_change = parms.and_then(|d| d.get_i64("EarlyChange")).unwrap_or(1) != 0;
			let decoded = decode_lzw(data, early_change)?;
			Ok(apply_predictor(&decoded, parms))
		},
		"RunLengthDecode" => Ok(decode_run_length(data)),
		"CCITTFaxDecode" => Ok(decode_ccitt_fax(data, parms)),
		"Crypt" => Ok(data.to_vec()),
		other => Err(PdfError::UnsupportedFilter(other.to_string())),
	}
}

// ─────────────────────────────────────────────────────────────────────────────
// FlateDecode
// ─────────────────────────────────────────────────────────────────────────────

/// Decodes a zlib/deflate stream with fallbacks for broken headers and
/// truncated streams.
fn decode_flate(data: &[u8]) -> Result<Vec<u8>> {
	if data.is_empty() {
		return Ok(Vec::new());
	}

	// 1. Standard zlib via flate2.
	let mut zlib_out = Vec::new();
	if ZlibDecoder::new(data).read_to_end(&mut zlib_out).is_ok() {
		return Ok(zlib_out);
	}

	// 2. Retry after trimming leading whitespace (some PDFs inject stray
	//    newlines).
	let trimmed_start = data
		.iter()
		.position(|&b| !is_whitespace(b))
		.unwrap_or(data.len());
	if trimmed_start > 0 && trimmed_start < data.len() {
		let mut trimmed_out = Vec::new();
		if ZlibDecoder::new(&data[trimmed_start..])
			.read_to_end(&mut trimmed_out)
			.is_ok()
		{
			return Ok(trimmed_out);
		}
	}

	// 3. miniz_oxide zlib (tolerates some header quirks) and partial output
	//    recovery.
	let mut best_partial = zlib_out;
	match miniz_oxide::inflate::decompress_to_vec_zlib(data) {
		Ok(v) => return Ok(v),
		Err(err) if err.output.len() > best_partial.len() => best_partial = err.output,
		Err(_) => {},
	}

	// 4. Raw deflate without zlib header, or skipping a corrupt 2-byte zlib
	//    header.
	let mut raw_out = Vec::new();
	if DeflateDecoder::new(data).read_to_end(&mut raw_out).is_ok() && !raw_out.is_empty() {
		return Ok(raw_out);
	}
	if raw_out.len() > best_partial.len() {
		best_partial = raw_out;
	}

	if data.len() > 2 {
		let mut skip2_out = Vec::new();
		if DeflateDecoder::new(&data[2..])
			.read_to_end(&mut skip2_out)
			.is_ok()
			&& !skip2_out.is_empty()
		{
			return Ok(skip2_out);
		}
		if skip2_out.len() > best_partial.len() {
			best_partial = skip2_out;
		}
		match miniz_oxide::inflate::decompress_to_vec(&data[2..]) {
			Ok(v) if !v.is_empty() => return Ok(v),
			Err(err) if err.output.len() > best_partial.len() => best_partial = err.output,
			_ => {},
		}
	}

	match miniz_oxide::inflate::decompress_to_vec(data) {
		Ok(v) if !v.is_empty() => return Ok(v),
		Err(err) if err.output.len() > best_partial.len() => best_partial = err.output,
		_ => {},
	}

	// 5. Like PDF.js, keep partial decoded bytes on truncated streams instead of
	//    failing hard.
	if !best_partial.is_empty() {
		return Ok(best_partial);
	}

	Err(PdfError::StreamDecode {
		filter:  "FlateDecode".to_string(),
		message: "failed to inflate zlib/deflate payload".to_string(),
	})
}

// ─────────────────────────────────────────────────────────────────────────────
// ASCIIHexDecode
// ─────────────────────────────────────────────────────────────────────────────

/// Decodes an `ASCIIHexDecode` stream (ISO 32000-1 §7.4.2).
fn decode_ascii_hex(data: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(data.len() / 2);
	let mut high: Option<u8> = None;

	for &b in data {
		if b == b'>' {
			break;
		}
		if is_whitespace(b) {
			continue;
		}
		if let Some(nibble) = hex_nibble(b) {
			if let Some(hi) = high.take() {
				out.push((hi << 4) | nibble);
			} else {
				high = Some(nibble);
			}
		}
	}

	if let Some(hi) = high {
		out.push(hi << 4);
	}
	out
}

// ─────────────────────────────────────────────────────────────────────────────
// ASCII85Decode
// ─────────────────────────────────────────────────────────────────────────────

/// Decodes an `ASCII85Decode` stream (ISO 32000-1 §7.4.3).
fn decode_ascii85(data: &[u8]) -> Result<Vec<u8>> {
	let mut out = Vec::with_capacity((data.len() * 4) / 5);
	let mut group = [0u8; 5];
	let mut count = 0usize;
	let mut i = 0usize;

	while i < data.len() {
		let b = data[i];
		i += 1;

		if is_whitespace(b) {
			continue;
		}
		if b == b'~' {
			// Consume optional `>` and end decoding.
			break;
		}
		if b == b'z' {
			if count != 0 {
				return Err(PdfError::StreamDecode {
					filter:  "ASCII85Decode".to_string(),
					message: "`z` shorthand inside partial 5-tuple".to_string(),
				});
			}
			out.extend_from_slice(&[0, 0, 0, 0]);
			continue;
		}
		if !(b'!'..=b'u').contains(&b) {
			continue;
		}

		group[count] = b - b'!';
		count += 1;
		if count == 5 {
			let mut acc = 0u64;
			for &digit in &group {
				acc = acc * 85 + u64::from(digit);
			}
			if acc > u64::from(u32::MAX) {
				return Err(PdfError::StreamDecode {
					filter:  "ASCII85Decode".to_string(),
					message: "ASCII85 tuple overflows 32 bits".to_string(),
				});
			}
			out.extend_from_slice(&(acc as u32).to_be_bytes());
			count = 0;
		}
	}

	if count >= 2 {
		let mut acc = 0u64;
		for &digit in &group[..count] {
			acc = acc * 85 + u64::from(digit);
		}
		for _ in count..5 {
			acc = acc * 85 + 84;
		}
		let bytes = (acc.min(u64::from(u32::MAX)) as u32).to_be_bytes();
		out.extend_from_slice(&bytes[..count - 1]);
	}

	Ok(out)
}

// ─────────────────────────────────────────────────────────────────────────────
// LZWDecode
// ─────────────────────────────────────────────────────────────────────────────

/// MSB-first bit reader over a byte slice.
struct MsbBitReader<'a> {
	data:     &'a [u8],
	byte_pos: usize,
	bit_pos:  u8,
}

impl<'a> MsbBitReader<'a> {
	const fn new(data: &'a [u8]) -> Self {
		Self { data, byte_pos: 0, bit_pos: 0 }
	}

	/// Reads `n` bits (1..=16) MSB-first, returning `None` if insufficient bits
	/// remain.
	fn read_bits(&mut self, n: u8) -> Option<u16> {
		let mut val = 0u32;
		let mut remaining = n;
		while remaining > 0 {
			let byte = *self.data.get(self.byte_pos)?;
			let avail = 8 - self.bit_pos;
			let take = remaining.min(avail);
			let shift = avail - take;
			let mask = ((1u16 << take) - 1) as u8;
			let bits = (byte >> shift) & mask;
			val = (val << take) | u32::from(bits);
			self.bit_pos += take;
			if self.bit_pos == 8 {
				self.bit_pos = 0;
				self.byte_pos += 1;
			}
			remaining -= take;
		}
		Some(val as u16)
	}

	/// Reads a single bit (`0` or `1`), returning `None` at EOF.
	fn read_bit(&mut self) -> Option<u8> {
		let byte = *self.data.get(self.byte_pos)?;
		let bit = (byte >> (7 - self.bit_pos)) & 1;
		self.bit_pos += 1;
		if self.bit_pos == 8 {
			self.bit_pos = 0;
			self.byte_pos += 1;
		}
		Some(bit)
	}

	/// Advances to the next byte boundary if not already byte-aligned.
	const fn align_to_byte(&mut self) {
		if self.bit_pos != 0 {
			self.bit_pos = 0;
			self.byte_pos += 1;
		}
	}

	/// Returns `true` if all input bits have been consumed.
	const fn is_eof(&self) -> bool {
		self.byte_pos >= self.data.len()
	}

	/// Peeks ahead without advancing to check whether the remaining bits begin
	/// with a CCITT EOL (`>= 11` zero bits followed by a `1` bit).
	fn starts_with_eol(&self) -> bool {
		let mut byte_pos = self.byte_pos;
		let mut bit_pos = self.bit_pos;
		let mut zeros = 0usize;
		while let Some(&byte) = self.data.get(byte_pos) {
			let bit = (byte >> (7 - bit_pos)) & 1;
			bit_pos += 1;
			if bit_pos == 8 {
				bit_pos = 0;
				byte_pos += 1;
			}
			if bit == 0 {
				zeros += 1;
			} else {
				return zeros >= 11;
			}
		}
		false
	}
}

/// Decodes a PDF `LZWDecode` stream (MSB-first, 9–12 bit codes, ISO 32000-1
/// §7.4.4).
fn decode_lzw(data: &[u8], early_change: bool) -> Result<Vec<u8>> {
	const CLEAR_CODE: u16 = 256;
	const EOD_CODE: u16 = 257;
	const MAX_TABLE: usize = 4096;

	let mut reader = MsbBitReader::new(data);
	let mut table: Vec<Vec<u8>> = Vec::with_capacity(MAX_TABLE);
	let reset_table = |tbl: &mut Vec<Vec<u8>>| {
		tbl.clear();
		for b in 0u16..=255 {
			tbl.push(vec![b as u8]);
		}
		tbl.push(Vec::new()); // 256: Clear
		tbl.push(Vec::new()); // 257: EOD
	};
	reset_table(&mut table);

	let mut code_size: u8 = 9;
	let early_adj = usize::from(early_change);
	let mut prev: Option<Vec<u8>> = None;
	let mut out = Vec::new();

	while let Some(code) = reader.read_bits(code_size) {
		if code == EOD_CODE {
			break;
		}
		if code == CLEAR_CODE {
			reset_table(&mut table);
			code_size = 9;
			prev = None;
			continue;
		}

		let idx = usize::from(code);
		let entry = match idx.cmp(&table.len()) {
			std::cmp::Ordering::Less => table[idx].clone(),
			std::cmp::Ordering::Equal => {
				let Some(ref p) = prev else {
					return Err(PdfError::StreamDecode {
						filter:  "LZWDecode".to_string(),
						message: format!("invalid initial LZW code {code}"),
					});
				};
				let mut next = p.clone();
				if let Some(&first) = p.first() {
					next.push(first);
				}
				next
			},
			std::cmp::Ordering::Greater => {
				return Err(PdfError::StreamDecode {
					filter:  "LZWDecode".to_string(),
					message: format!("out-of-range LZW code {code} (table size {})", table.len()),
				});
			},
		};

		out.extend_from_slice(&entry);

		if let Some(ref p) = prev
			&& table.len() < MAX_TABLE
		{
			let mut combined = Vec::with_capacity(p.len() + 1);
			combined.extend_from_slice(p);
			if let Some(&first) = entry.first() {
				combined.push(first);
			}
			table.push(combined);

			if code_size < 12 && table.len() + early_adj >= (1usize << code_size) {
				code_size += 1;
			}
		}

		prev = Some(entry);
	}

	Ok(out)
}

// ─────────────────────────────────────────────────────────────────────────────
// RunLengthDecode
// ─────────────────────────────────────────────────────────────────────────────

/// Decodes a `RunLengthDecode` (`PackBits`) stream (ISO 32000-1 §7.4.5).
fn decode_run_length(data: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(data.len());
	let mut i = 0;

	while i < data.len() {
		let len_byte = data[i];
		i += 1;
		match len_byte.cmp(&128) {
			std::cmp::Ordering::Equal => break,
			std::cmp::Ordering::Less => {
				let count = usize::from(len_byte) + 1;
				let avail = count.min(data.len().saturating_sub(i));
				out.extend_from_slice(&data[i..i + avail]);
				i += avail;
			},
			std::cmp::Ordering::Greater => {
				if i >= data.len() {
					break;
				}
				let count = 257 - usize::from(len_byte);
				let val = data[i];
				i += 1;
				out.extend(std::iter::repeat_n(val, count));
			},
		}
	}

	out
}

// ─────────────────────────────────────────────────────────────────────────────
// Predictors (TIFF Predictor 2 & PNG Predictors 10–15)
// ─────────────────────────────────────────────────────────────────────────────

/// Applies PDF `/Predictor` post-processing to `data` (ISO 32000-1 §7.4.4.4).
fn apply_predictor(data: &[u8], parms: Option<&Dict>) -> Vec<u8> {
	let Some(parms) = parms else {
		return data.to_vec();
	};
	let predictor = parms.get_i64("Predictor").unwrap_or(1);
	if predictor <= 1 || data.is_empty() {
		return data.to_vec();
	}

	let colors = parms.get_i64("Colors").unwrap_or(1).max(1) as usize;
	let bpc = parms.get_i64("BitsPerComponent").unwrap_or(8).clamp(1, 16) as usize;
	let columns = parms.get_i64("Columns").unwrap_or(1).max(1) as usize;

	if predictor == 2 {
		return apply_tiff_predictor2(data, colors, bpc, columns);
	}
	if (10..=15).contains(&predictor) {
		return apply_png_predictor(data, colors, bpc, columns);
	}

	data.to_vec()
}

/// Applies TIFF Predictor 2 (horizontal differencing) for 1/2/4/8/16-bit
/// components.
fn apply_tiff_predictor2(data: &[u8], colors: usize, bpc: usize, columns: usize) -> Vec<u8> {
	let row_bits = columns.saturating_mul(colors).saturating_mul(bpc);
	let row_bytes = row_bits.div_ceil(8);
	if row_bytes == 0 {
		return data.to_vec();
	}

	let mut out = data.to_vec();
	match bpc {
		8 => {
			for row in out.chunks_mut(row_bytes) {
				for i in colors..row.len() {
					row[i] = row[i].wrapping_add(row[i - colors]);
				}
			}
		},
		16 => {
			let comp_stride = colors * 2;
			for row in out.chunks_mut(row_bytes) {
				let mut i = comp_stride;
				while i + 1 < row.len() {
					let prev = u16::from_be_bytes([row[i - comp_stride], row[i - comp_stride + 1]]);
					let cur = u16::from_be_bytes([row[i], row[i + 1]]);
					let sum = cur.wrapping_add(prev).to_be_bytes();
					row[i] = sum[0];
					row[i + 1] = sum[1];
					i += 2;
				}
			}
		},
		1 | 2 | 4 => {
			let mask = ((1u16 << bpc) - 1) as u8;
			let samples_per_byte = 8 / bpc;
			let total_samples = columns * colors;
			let mut samples = vec![0u8; total_samples];

			for row in out.chunks_mut(row_bytes) {
				for (s_idx, slot) in samples.iter_mut().enumerate() {
					let byte_idx = s_idx / samples_per_byte;
					if byte_idx >= row.len() {
						*slot = 0;
						continue;
					}
					let shift = 8 - bpc * ((s_idx % samples_per_byte) + 1);
					*slot = (row[byte_idx] >> shift) & mask;
				}
				for i in colors..total_samples {
					samples[i] = samples[i].wrapping_add(samples[i - colors]) & mask;
				}
				row.fill(0);
				for (s_idx, &val) in samples.iter().enumerate() {
					let byte_idx = s_idx / samples_per_byte;
					if byte_idx >= row.len() {
						break;
					}
					let shift = 8 - bpc * ((s_idx % samples_per_byte) + 1);
					row[byte_idx] |= (val & mask) << shift;
				}
			}
		},
		_ => {},
	}
	out
}

/// Applies PNG row predictors (10–15: None, Sub, Up, Average, Paeth).
fn apply_png_predictor(data: &[u8], colors: usize, bpc: usize, columns: usize) -> Vec<u8> {
	let row_bytes = columns
		.saturating_mul(colors)
		.saturating_mul(bpc)
		.div_ceil(8);
	if row_bytes == 0 {
		return data.to_vec();
	}
	let bpp = colors.saturating_mul(bpc).div_ceil(8).max(1);
	let stride = row_bytes + 1;

	let mut out = Vec::with_capacity((data.len() / stride + 1) * row_bytes);
	let mut prev_row = vec![0u8; row_bytes];
	let mut cur_row = vec![0u8; row_bytes];

	let mut pos = 0;
	while pos < data.len() {
		let filter = data[pos];
		pos += 1;
		let avail = row_bytes.min(data.len() - pos);
		if avail == 0 {
			break;
		}
		let src = &data[pos..pos + avail];
		pos += avail;

		cur_row.fill(0);
		match filter {
			0 => cur_row[..avail].copy_from_slice(src),
			1 => {
				for i in 0..avail {
					let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
					cur_row[i] = src[i].wrapping_add(left);
				}
			},
			2 => {
				for i in 0..avail {
					cur_row[i] = src[i].wrapping_add(prev_row[i]);
				}
			},
			3 => {
				for i in 0..avail {
					let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
					let up = prev_row[i];
					let avg = u16::midpoint(u16::from(left), u16::from(up)) as u8;
					cur_row[i] = src[i].wrapping_add(avg);
				}
			},
			4 => {
				for i in 0..avail {
					let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
					let up = prev_row[i];
					let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
					cur_row[i] = src[i].wrapping_add(paeth_predictor(left, up, up_left));
				}
			},
			_ => cur_row[..avail].copy_from_slice(src),
		}

		out.extend_from_slice(&cur_row[..avail]);
		std::mem::swap(&mut prev_row, &mut cur_row);
	}

	out
}

/// Standard PNG Paeth predictor (RFC 2083 §6.6).
#[inline]
const fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
	let a_i = a as i32;
	let b_i = b as i32;
	let c_i = c as i32;
	let p = a_i + b_i - c_i;
	let pa = (p - a_i).abs();
	let pb = (p - b_i).abs();
	let pc = (p - c_i).abs();
	if pa <= pb && pa <= pc {
		a
	} else if pb <= pc {
		b
	} else {
		c
	}
}

// ─────────────────────────────────────────────────────────────────────────────
// CCITTFaxDecode (ITU-T T.4 Group 3 1D/2D & ITU-T T.6 Group 4 2D)
// ─────────────────────────────────────────────────────────────────────────────

/// Decoded symbol from a CCITT run-length Huffman tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaxRunSym {
	/// Run length in pixels (terminating `< 64`, make-up `>= 64`).
	Run(u16),
	/// End-of-line marker (`000000000001`).
	Eol,
}

/// Binary Huffman trie node for fast bit-by-bit CCITT decoding.
#[derive(Clone, Copy, Debug)]
struct HuffNode<T: Copy> {
	children: [u16; 2],
	value:    Option<T>,
}

/// Static binary trie for CCITT Huffman codes.
struct HuffTree<T: Copy> {
	nodes: Vec<HuffNode<T>>,
}

impl<T: Copy> HuffTree<T> {
	fn build(entries: &[(u16, u8, T)]) -> Self {
		let mut nodes = vec![HuffNode { children: [0, 0], value: None }];
		for &(code, bits, val) in entries {
			let mut cur = 0usize;
			for shift in (0..bits).rev() {
				let bit = usize::from((code >> shift) & 1);
				if nodes[cur].children[bit] == 0 {
					let next = nodes.len() as u16;
					nodes.push(HuffNode { children: [0, 0], value: None });
					nodes[cur].children[bit] = next;
				}
				cur = usize::from(nodes[cur].children[bit]);
			}
			nodes[cur].value = Some(val);
		}
		Self { nodes }
	}

	fn decode(&self, reader: &mut MsbBitReader<'_>) -> Option<T> {
		let mut cur = 0usize;
		loop {
			let bit = usize::from(reader.read_bit()?);
			let next = self.nodes[cur].children[bit];
			if next == 0 {
				return None;
			}
			cur = usize::from(next);
			if let Some(val) = self.nodes[cur].value {
				return Some(val);
			}
		}
	}
}

/// 2D coding mode symbols (ITU-T T.4 §4.2 / T.6 §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode2D {
	Pass,
	Horizontal,
	Vertical(i8),
	Eol,
}

const WHITE_TERM_CODES: [(u16, u8, u16); 64] = [
	(0b00110101, 8, 0),
	(0b000111, 6, 1),
	(0b0111, 4, 2),
	(0b1000, 4, 3),
	(0b1011, 4, 4),
	(0b1100, 4, 5),
	(0b1110, 4, 6),
	(0b1111, 4, 7),
	(0b10011, 5, 8),
	(0b10100, 5, 9),
	(0b00111, 5, 10),
	(0b01000, 5, 11),
	(0b001000, 6, 12),
	(0b000011, 6, 13),
	(0b110100, 6, 14),
	(0b110101, 6, 15),
	(0b101010, 6, 16),
	(0b101011, 6, 17),
	(0b0100111, 7, 18),
	(0b0001100, 7, 19),
	(0b0001000, 7, 20),
	(0b0010111, 7, 21),
	(0b0000011, 7, 22),
	(0b0000100, 7, 23),
	(0b0101000, 7, 24),
	(0b0101011, 7, 25),
	(0b0010011, 7, 26),
	(0b0100100, 7, 27),
	(0b0011000, 7, 28),
	(0b00000010, 8, 29),
	(0b00000011, 8, 30),
	(0b00011010, 8, 31),
	(0b00011011, 8, 32),
	(0b00010010, 8, 33),
	(0b00010011, 8, 34),
	(0b00010100, 8, 35),
	(0b00010101, 8, 36),
	(0b00010110, 8, 37),
	(0b00010111, 8, 38),
	(0b00101000, 8, 39),
	(0b00101001, 8, 40),
	(0b00101010, 8, 41),
	(0b00101011, 8, 42),
	(0b00101100, 8, 43),
	(0b00101101, 8, 44),
	(0b00000100, 8, 45),
	(0b00000101, 8, 46),
	(0b00001010, 8, 47),
	(0b00001011, 8, 48),
	(0b01010010, 8, 49),
	(0b01010011, 8, 50),
	(0b01010100, 8, 51),
	(0b01010101, 8, 52),
	(0b00100100, 8, 53),
	(0b00100101, 8, 54),
	(0b01011000, 8, 55),
	(0b01011001, 8, 56),
	(0b01011010, 8, 57),
	(0b01011011, 8, 58),
	(0b01001010, 8, 59),
	(0b01001011, 8, 60),
	(0b00110010, 8, 61),
	(0b00110011, 8, 62),
	(0b00110100, 8, 63),
];

const WHITE_MAKEUP_CODES: [(u16, u8, u16); 27] = [
	(0b11011, 5, 64),
	(0b10010, 5, 128),
	(0b010111, 6, 192),
	(0b0110111, 7, 256),
	(0b00110110, 8, 320),
	(0b00110111, 8, 384),
	(0b01100100, 8, 448),
	(0b01100101, 8, 512),
	(0b01101000, 8, 576),
	(0b01100111, 8, 640),
	(0b011001100, 9, 704),
	(0b011001101, 9, 768),
	(0b011010010, 9, 832),
	(0b011010011, 9, 896),
	(0b011010100, 9, 960),
	(0b011010101, 9, 1024),
	(0b011010110, 9, 1088),
	(0b011010111, 9, 1152),
	(0b011011000, 9, 1216),
	(0b011011001, 9, 1280),
	(0b011011010, 9, 1344),
	(0b011011011, 9, 1408),
	(0b010011000, 9, 1472),
	(0b010011001, 9, 1536),
	(0b010011010, 9, 1600),
	(0b011000, 6, 1664),
	(0b010011011, 9, 1728),
];

const BLACK_TERM_CODES: [(u16, u8, u16); 64] = [
	(0b0000110111, 10, 0),
	(0b010, 3, 1),
	(0b11, 2, 2),
	(0b10, 2, 3),
	(0b011, 3, 4),
	(0b0011, 4, 5),
	(0b0010, 4, 6),
	(0b00011, 5, 7),
	(0b000101, 6, 8),
	(0b000100, 6, 9),
	(0b0000100, 7, 10),
	(0b0000101, 7, 11),
	(0b0000111, 7, 12),
	(0b00000100, 8, 13),
	(0b00000111, 8, 14),
	(0b000011000, 9, 15),
	(0b0000010111, 10, 16),
	(0b0000011000, 10, 17),
	(0b0000001000, 10, 18),
	(0b00001100111, 11, 19),
	(0b00001101000, 11, 20),
	(0b00001101100, 11, 21),
	(0b00000110111, 11, 22),
	(0b00000101000, 11, 23),
	(0b00000010111, 11, 24),
	(0b00000011000, 11, 25),
	(0b000011001010, 12, 26),
	(0b000011001011, 12, 27),
	(0b000011001100, 12, 28),
	(0b000011001101, 12, 29),
	(0b000001101000, 12, 30),
	(0b000001101001, 12, 31),
	(0b000001101010, 12, 32),
	(0b000001101011, 12, 33),
	(0b000011010010, 12, 34),
	(0b000011010011, 12, 35),
	(0b000011010100, 12, 36),
	(0b000011010101, 12, 37),
	(0b000011010110, 12, 38),
	(0b000011010111, 12, 39),
	(0b000001101100, 12, 40),
	(0b000001101101, 12, 41),
	(0b000011011010, 12, 42),
	(0b000011011011, 12, 43),
	(0b000001010100, 12, 44),
	(0b000001010101, 12, 45),
	(0b000001010110, 12, 46),
	(0b000001010111, 12, 47),
	(0b000001100100, 12, 48),
	(0b000001100101, 12, 49),
	(0b000001010010, 12, 50),
	(0b000001010011, 12, 51),
	(0b000000100100, 12, 52),
	(0b000000110111, 12, 53),
	(0b000000111000, 12, 54),
	(0b000000100111, 12, 55),
	(0b000000101000, 12, 56),
	(0b000001011000, 12, 57),
	(0b000001011001, 12, 58),
	(0b000000101011, 12, 59),
	(0b000000101100, 12, 60),
	(0b000001011010, 12, 61),
	(0b000001100110, 12, 62),
	(0b000001100111, 12, 63),
];

const BLACK_MAKEUP_CODES: [(u16, u8, u16); 27] = [
	(0b0000001111, 10, 64),
	(0b000011001000, 12, 128),
	(0b000011001001, 12, 192),
	(0b000001011011, 12, 256),
	(0b000000110011, 12, 320),
	(0b000000110100, 12, 384),
	(0b000000110101, 12, 448),
	(0b0000001101100, 13, 512),
	(0b0000001101101, 13, 576),
	(0b0000001001010, 13, 640),
	(0b0000001001011, 13, 704),
	(0b0000001001100, 13, 768),
	(0b0000001001101, 13, 832),
	(0b0000001110010, 13, 896),
	(0b0000001110011, 13, 960),
	(0b0000001110100, 13, 1024),
	(0b0000001110101, 13, 1088),
	(0b0000001110110, 13, 1152),
	(0b0000001110111, 13, 1216),
	(0b0000001010010, 13, 1280),
	(0b0000001010011, 13, 1344),
	(0b0000001010100, 13, 1408),
	(0b0000001010101, 13, 1472),
	(0b0000001011010, 13, 1536),
	(0b0000001011011, 13, 1600),
	(0b0000001100100, 13, 1664),
	(0b0000001100101, 13, 1728),
];

const COMMON_EXT_MAKEUP_CODES: [(u16, u8, u16); 13] = [
	(0b00000001000, 11, 1792),
	(0b00000001100, 11, 1856),
	(0b00000001101, 11, 1920),
	(0b000000010010, 12, 1984),
	(0b000000010011, 12, 2048),
	(0b000000010100, 12, 2112),
	(0b000000010101, 12, 2176),
	(0b000000010110, 12, 2240),
	(0b000000010111, 12, 2304),
	(0b000000011100, 12, 2368),
	(0b000000011101, 12, 2432),
	(0b000000011110, 12, 2496),
	(0b000000011111, 12, 2560),
];

static WHITE_TREE: LazyLock<HuffTree<FaxRunSym>> = LazyLock::new(|| {
	let mut entries = Vec::with_capacity(105);
	for &(c, b, r) in &WHITE_TERM_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	for &(c, b, r) in &WHITE_MAKEUP_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	for &(c, b, r) in &COMMON_EXT_MAKEUP_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	entries.push((0b000000000001, 12, FaxRunSym::Eol));
	HuffTree::build(&entries)
});

static BLACK_TREE: LazyLock<HuffTree<FaxRunSym>> = LazyLock::new(|| {
	let mut entries = Vec::with_capacity(105);
	for &(c, b, r) in &BLACK_TERM_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	for &(c, b, r) in &BLACK_MAKEUP_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	for &(c, b, r) in &COMMON_EXT_MAKEUP_CODES {
		entries.push((c, b, FaxRunSym::Run(r)));
	}
	entries.push((0b000000000001, 12, FaxRunSym::Eol));
	HuffTree::build(&entries)
});

static MODE_2D_TREE: LazyLock<HuffTree<Mode2D>> = LazyLock::new(|| {
	HuffTree::build(&[
		(0b0001, 4, Mode2D::Pass),
		(0b001, 3, Mode2D::Horizontal),
		(0b1, 1, Mode2D::Vertical(0)),
		(0b011, 3, Mode2D::Vertical(1)),
		(0b000011, 6, Mode2D::Vertical(2)),
		(0b0000011, 7, Mode2D::Vertical(3)),
		(0b010, 3, Mode2D::Vertical(-1)),
		(0b000010, 6, Mode2D::Vertical(-2)),
		(0b0000010, 7, Mode2D::Vertical(-3)),
		(0b000000000001, 12, Mode2D::Eol),
	])
});

enum FaxRunResult {
	Run(usize),
	Eol,
	Eof,
}

/// Decodes a single white (`color == 0`) or black (`color == 1`) run length.
fn read_fax_run(reader: &mut MsbBitReader<'_>, color: u8) -> FaxRunResult {
	let tree = if color == 0 {
		&*WHITE_TREE
	} else {
		&*BLACK_TREE
	};
	let mut total = 0usize;
	loop {
		let Some(sym) = tree.decode(reader) else {
			return FaxRunResult::Eof;
		};
		match sym {
			FaxRunSym::Eol => {
				return if total == 0 {
					FaxRunResult::Eol
				} else {
					FaxRunResult::Run(total)
				};
			},
			FaxRunSym::Run(r) => {
				total += usize::from(r);
				if r < 64 {
					return FaxRunResult::Run(total);
				}
			},
		}
	}
}

/// Appends a changing element at `pos`, maintaining strictly increasing
/// transitions.
#[inline]
fn push_change(changes: &mut Vec<usize>, pos: usize) {
	if changes.last() == Some(&pos) {
		changes.pop();
	} else {
		changes.push(pos);
	}
}

/// Finds `(b1, b2)` on `ref_changes` relative to `a0` and current `color` (`0`
/// = white, `1` = black).
fn find_b1_b2(ref_changes: &[usize], a0: isize, color: u8, columns: usize) -> (usize, usize) {
	let target_parity = usize::from(color);
	for (idx, &pos) in ref_changes.iter().enumerate() {
		if (pos as isize) > a0 && (idx & 1) == target_parity {
			let b2 = ref_changes.get(idx + 1).copied().unwrap_or(columns);
			return (pos, b2);
		}
	}
	(columns, columns)
}

/// Consumes an optional Group 3 EOL (`>= 11` zero bits followed by a `1` bit).
/// Returns `Ok(true)` if an EOL was consumed, `Ok(false)` at EOF.
fn skip_g3_eol(reader: &mut MsbBitReader<'_>) -> bool {
	let mut zeros = 0usize;
	while let Some(bit) = reader.read_bit() {
		if bit == 0 {
			zeros += 1;
		} else if zeros >= 11 {
			return true;
		} else {
			zeros = 0;
		}
	}
	false
}

enum FaxLineResult {
	Line { changes: Vec<usize>, hit_eol: bool },
	Eol,
	Eof,
}

/// Decodes a single 1D line into color-change positions.
fn decode_1d_line(reader: &mut MsbBitReader<'_>, columns: usize) -> FaxLineResult {
	if reader.starts_with_eol() {
		let _ = skip_g3_eol(reader);
		return FaxLineResult::Eol;
	}

	let mut changes = Vec::new();
	let mut x = 0usize;
	let mut color = 0u8; // Always starts white.
	let mut hit_eol = false;

	while x < columns {
		let run = match read_fax_run(reader, color) {
			FaxRunResult::Run(r) => r,
			FaxRunResult::Eol => {
				if x == 0 {
					return FaxLineResult::Eol;
				}
				hit_eol = true;
				break;
			},
			FaxRunResult::Eof => return FaxLineResult::Eof,
		};
		x = (x + run).min(columns);
		if x < columns {
			push_change(&mut changes, x);
		} else if color == 1 {
			push_change(&mut changes, columns);
		}
		color ^= 1;
	}

	FaxLineResult::Line { changes, hit_eol }
}

/// Decodes a single 2D line using `ref_changes`.
fn decode_2d_line(
	reader: &mut MsbBitReader<'_>,
	ref_changes: &[usize],
	columns: usize,
) -> FaxLineResult {
	if reader.starts_with_eol() {
		let _ = skip_g3_eol(reader);
		return FaxLineResult::Eol;
	}

	let mut changes = Vec::new();
	let mut a0: isize = -1;
	let mut color = 0u8; // Virtual white pixel at -1.
	let mut hit_eol = false;

	while a0 < columns as isize {
		let Some(mode) = MODE_2D_TREE.decode(reader) else {
			return FaxLineResult::Eof;
		};
		match mode {
			Mode2D::Eol => {
				if a0 < 0 {
					return FaxLineResult::Eol;
				}
				hit_eol = true;
				break;
			},
			Mode2D::Pass => {
				let (_, b2) = find_b1_b2(ref_changes, a0, color, columns);
				a0 = b2 as isize;
				if b2 >= columns {
					break;
				}
			},
			Mode2D::Horizontal => {
				let start = if a0 < 0 { 0 } else { a0 as usize };
				let FaxRunResult::Run(run1) = read_fax_run(reader, color) else {
					return FaxLineResult::Eof;
				};
				let FaxRunResult::Run(run2) = read_fax_run(reader, color ^ 1) else {
					return FaxLineResult::Eof;
				};
				let a1 = (start + run1).min(columns);
				if a1 < columns || color == 1 {
					push_change(&mut changes, a1);
				}
				let a2 = (a1 + run2).min(columns);
				if a1 < columns && (a2 < columns || color == 0) {
					push_change(&mut changes, a2);
				}
				a0 = a2 as isize;
			},
			Mode2D::Vertical(delta) => {
				let (b1, _) = find_b1_b2(ref_changes, a0, color, columns);
				let a1 = (b1 as isize + isize::from(delta)).clamp(0, columns as isize) as usize;
				if a1 < columns || color == 1 {
					push_change(&mut changes, a1);
				}
				a0 = a1 as isize;
				color ^= 1;
			},
		}
	}

	// Ensure trailing changes never exceed `columns`.
	while changes.last().is_some_and(|&c| c > columns) {
		changes.pop();
	}
	FaxLineResult::Line { changes, hit_eol }
}

/// Packs color-change column indices into a 1-bit-per-pixel output row.
fn pack_fax_row(changes: &[usize], columns: usize, black_is_1: bool, out: &mut Vec<u8>) {
	let row_bytes = columns.div_ceil(8);
	let start_len = out.len();
	let white_fill = if black_is_1 { 0x00u8 } else { 0xffu8 };
	out.resize(start_len + row_bytes, white_fill);
	let row = &mut out[start_len..];

	let mut idx = 0;
	while idx < changes.len() {
		let black_start = changes[idx].min(columns);
		let black_end = changes
			.get(idx + 1)
			.copied()
			.unwrap_or(columns)
			.min(columns);
		for x in black_start..black_end {
			let byte = &mut row[x >> 3];
			let bit_mask = 0x80u8 >> (x & 7);
			if black_is_1 {
				*byte |= bit_mask;
			} else {
				*byte &= !bit_mask;
			}
		}
		idx += 2;
	}
}

/// Decodes a `CCITTFaxDecode` stream (ISO 32000-1 §7.4.6).
fn decode_ccitt_fax(data: &[u8], parms: Option<&Dict>) -> Vec<u8> {
	let k = parms.and_then(|d| d.get_i64("K")).unwrap_or(0);
	let end_of_line = parms.and_then(|d| d.get_bool("EndOfLine")).unwrap_or(false);
	let byte_align = parms
		.and_then(|d| d.get_bool("EncodedByteAlign"))
		.unwrap_or(false);
	let columns = parms
		.and_then(|d| d.get_i64("Columns"))
		.unwrap_or(1728)
		.max(1) as usize;
	let rows = parms.and_then(|d| d.get_i64("Rows")).unwrap_or(0).max(0) as usize;
	let black_is_1 = parms.and_then(|d| d.get_bool("BlackIs1")).unwrap_or(false);

	let row_bytes = columns.div_ceil(8);
	let max_rows = if rows > 0 { rows } else { 100_000 };
	let mut out = Vec::with_capacity(if rows > 0 {
		rows * row_bytes
	} else {
		data.len() * 4
	});
	let mut reader = MsbBitReader::new(data);
	let mut ref_changes: Vec<usize> = Vec::new();
	let mut decoded_rows = 0usize;

	if k < 0 {
		// Group 4 (pure 2D, ITU-T T.6).
		while decoded_rows < max_rows && !reader.is_eof() {
			if byte_align && decoded_rows > 0 {
				reader.align_to_byte();
			}
			let FaxLineResult::Line { changes, .. } =
				decode_2d_line(&mut reader, &ref_changes, columns)
			else {
				break;
			};
			pack_fax_row(&changes, columns, black_is_1, &mut out);
			ref_changes = changes;
			decoded_rows += 1;
		}
	} else {
		// Group 3: K == 0 (pure 1D) or K > 0 (mixed 1D/2D).
		// Per ITU-T T.4 §4.2, Group 3 2D (`K > 0`) precedes each scan line with
		// an EOL (`000000000001`, possibly zero-filled) plus a 1-bit tag
		// (`1` = 1D, `0` = 2D) even when `/EndOfLine` is omitted/false.
		let g3_uses_eol = end_of_line || (k > 0 && reader.starts_with_eol());
		let mut prev_hit_eol = false;

		while decoded_rows < max_rows && !reader.is_eof() {
			let is_1d = if g3_uses_eol {
				if !prev_hit_eol && !skip_g3_eol(&mut reader) {
					break;
				}
				if k > 0 {
					let Some(tag) = reader.read_bit() else {
						break;
					};
					tag == 1
				} else {
					true
				}
			} else {
				if byte_align && decoded_rows > 0 {
					reader.align_to_byte();
				}
				if k > 0 {
					if prev_hit_eol {
						let Some(tag) = reader.read_bit() else {
							break;
						};
						tag == 1
					} else if reader.starts_with_eol() {
						let _ = skip_g3_eol(&mut reader);
						let Some(tag) = reader.read_bit() else {
							break;
						};
						tag == 1
					} else {
						decoded_rows == 0 || reader.read_bit() == Some(1)
					}
				} else {
					true
				}
			};

			let line = if is_1d {
				decode_1d_line(&mut reader, columns)
			} else {
				decode_2d_line(&mut reader, &ref_changes, columns)
			};

			let FaxLineResult::Line { changes, hit_eol } = line else {
				break;
			};
			prev_hit_eol = hit_eol;
			pack_fax_row(&changes, columns, black_is_1, &mut out);
			ref_changes = changes;
			decoded_rows += 1;
		}
	}

	// If `/Rows` was explicitly specified, pad any remaining rows with white.
	if rows > 0 && decoded_rows < rows {
		let white_fill = if black_is_1 { 0x00u8 } else { 0xffu8 };
		out.resize(rows * row_bytes, white_fill);
	}

	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn identity_resolve(obj: &Object) -> Object {
		obj.clone()
	}

	#[test]
	fn flate_decode_and_png_predictor() {
		// Build a 2x3 grayscale image with PNG Up (2) and Sub (1) predictors.
		let row0 = [10u8, 20, 30];
		let row1 = [15u8, 25, 40];
		// Encoded: row0 with Sub (filter 1): [1, 10, 10, 10]
		//          row1 with Up  (filter 2): [2, 5, 5, 10]
		let encoded = [1u8, 10, 10, 10, 2, 5, 5, 10];
		let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&encoded, 6);

		let mut parms = Dict::new();
		parms.insert("Predictor", Object::Int(12));
		parms.insert("Columns", Object::Int(3));
		parms.insert("Colors", Object::Int(1));
		parms.insert("BitsPerComponent", Object::Int(8));

		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("FlateDecode".into()));
		dict.insert("DecodeParms", Object::Dict(parms));

		let decoded = decode_stream(&compressed, &dict, &identity_resolve).unwrap();
		let mut expected = Vec::new();
		expected.extend_from_slice(&row0);
		expected.extend_from_slice(&row1);
		assert_eq!(decoded, expected);
	}

	#[test]
	fn ascii_hex_and_ascii85_chain() {
		// "Man " encodes in ASCII85 as "9jqo^" and "0000" as "z".
		let a85 = b"9jqo^ z ~>";
		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("A85".into()));
		assert_eq!(decode_stream(a85, &dict, &identity_resolve).unwrap(), b"Man \0\0\0\0");

		let mut hex_dict = Dict::new();
		hex_dict.insert("Filter", Object::Name("AHx".into()));
		assert_eq!(decode_stream(b"48 69 21>", &hex_dict, &identity_resolve).unwrap(), b"Hi!");
	}

	#[test]
	fn run_length_decode_basic() {
		// Literal 3 bytes "ABC" (2), repeat 'Z' 4 times (257 - 4 = 253), EOD
		// (128).
		let encoded = [2u8, b'A', b'B', b'C', 253, b'Z', 128];
		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("RL".into()));
		assert_eq!(decode_stream(&encoded, &dict, &identity_resolve).unwrap(), b"ABCZZZZ");
	}

	#[test]
	fn lzw_decode_basic() {
		// Encode [256 (Clear), 65 ('A'), 66 ('B'), 258 ("AB"), 257 (EOD)] as
		// 9-bit MSB codes.
		let codes: [u16; 5] = [256, 65, 66, 258, 257];
		let mut bits = 0u64;
		let mut nbits = 0u8;
		let mut encoded = Vec::new();
		for code in codes {
			bits = (bits << 9) | u64::from(code);
			nbits += 9;
			while nbits >= 8 {
				nbits -= 8;
				encoded.push(((bits >> nbits) & 0xff) as u8);
			}
		}
		if nbits > 0 {
			encoded.push(((bits << (8 - nbits)) & 0xff) as u8);
		}

		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("LZWDecode".into()));
		assert_eq!(decode_stream(&encoded, &dict, &identity_resolve).unwrap(), b"ABAB");
	}

	#[test]
	fn ccitt_group4_single_row_and_huffman_tree_integrity() {
		// Touch both lazy trees to verify they build cleanly.
		assert!(!WHITE_TREE.nodes.is_empty());
		assert!(!BLACK_TREE.nodes.is_empty());

		// Group 4 row of 8 pixels: 3 white, 2 black, 3 white -> H(3 white, 2
		// black) + V(0) to col 8. H = 001 (3b), white 3 = 1000 (4b), black 2 = 11
		// (2b), V(0) = 1 (1b), EOFB = 000000000001 x2
		let mut bits = 0u64;
		let mut nbits = 0u8;
		let mut push = |val: u16, len: u8, buf: &mut Vec<u8>| {
			bits = (bits << len) | u64::from(val);
			nbits += len;
			while nbits >= 8 {
				nbits -= 8;
				buf.push(((bits >> nbits) & 0xff) as u8);
			}
		};
		let mut stream = Vec::new();
		push(0b001, 3, &mut stream); // Horizontal
		push(0b1000, 4, &mut stream); // 3 white
		push(0b11, 2, &mut stream); // 2 black
		push(0b1, 1, &mut stream); // V(0) -> col 8
		push(0b000000000001, 12, &mut stream); // EOL
		push(0b000000000001, 12, &mut stream); // EOL (EOFB)
		if nbits > 0 {
			stream.push(((bits << (8 - nbits)) & 0xff) as u8);
		}

		let mut parms = Dict::new();
		parms.insert("K", Object::Int(-1));
		parms.insert("Columns", Object::Int(8));
		parms.insert("Rows", Object::Int(1));
		parms.insert("BlackIs1", Object::Bool(true));

		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("CCITTFaxDecode".into()));
		dict.insert("DecodeParms", Object::Dict(parms));

		let decoded = decode_stream(&stream, &dict, &identity_resolve).unwrap();
		// 3 white (0), 2 black (1), 3 white (0) -> 0b00011000 = 0x18.
		assert_eq!(decoded, vec![0b0001_1000]);
	}

	#[test]
	fn ccitt_group3_2d_mixed_rows_and_end_of_block_false() {
		let mut bits = 0u64;
		let mut nbits = 0u8;
		let mut stream = Vec::new();
		let mut push = |val: u16, len: u8, buf: &mut Vec<u8>| {
			bits = (bits << len) | u64::from(val);
			nbits += len;
			while nbits >= 8 {
				nbits -= 8;
				buf.push(((bits >> nbits) & 0xff) as u8);
			}
		};

		// Row 0 (1D): EOL + tag(1) + 2 white (0111) + 4 black (011) + 2 white
		// (0111) => 0b0011_1100
		push(0b0000_0000_0001, 12, &mut stream);
		push(1, 1, &mut stream);
		push(0b0111, 4, &mut stream); // 2 white
		push(0b011, 3, &mut stream); // 4 black
		push(0b0111, 4, &mut stream); // 2 white

		// Row 1 (2D): pad with extra zero fill bits, EOL + tag(0) + V(0) + VR(1)
		// + V(0) => 2 white, 5 black, 1 white = 0b0011_1110
		push(0, 4, &mut stream); // fill zeros (also tests byte-align fill handling)
		push(0b0000_0000_0001, 12, &mut stream);
		push(0, 1, &mut stream);
		push(0b1, 1, &mut stream); // V(0) -> col 2
		push(0b011, 3, &mut stream); // VR(1) -> col 7
		push(0b1, 1, &mut stream); // V(0) -> col 8

		// Row 2 (2D): EOL + tag(0) + VL(1) + V(0) + V(0)
		// => 1 white, 6 black, 1 white = 0b0111_1110
		push(0b0000_0000_0001, 12, &mut stream);
		push(0, 1, &mut stream);
		push(0b010, 3, &mut stream); // VL(1) -> col 1
		push(0b1, 1, &mut stream); // V(0) -> col 7
		push(0b1, 1, &mut stream); // V(0) -> col 8

		if nbits > 0 {
			stream.push(((bits << (8 - nbits)) & 0xff) as u8);
		}

		// Test with K=1, EndOfBlock=false, EndOfLine omitted (defaults to false).
		let mut parms = Dict::new();
		parms.insert("K", Object::Int(1));
		parms.insert("Columns", Object::Int(8));
		parms.insert("Rows", Object::Int(3));
		parms.insert("EndOfBlock", Object::Bool(false));
		parms.insert("BlackIs1", Object::Bool(true));

		let mut dict = Dict::new();
		dict.insert("Filter", Object::Name("CCITTFaxDecode".into()));
		dict.insert("DecodeParms", Object::Dict(parms));

		let decoded = decode_stream(&stream, &dict, &identity_resolve).unwrap();
		assert_eq!(decoded, vec![0b0011_1100, 0b0011_1110, 0b0111_1110]);

		// Also verify with EncodedByteAlign=true and Rows=0 (auto-detect row
		// count).
		let mut parms_align = Dict::new();
		parms_align.insert("K", Object::Int(1));
		parms_align.insert("Columns", Object::Int(8));
		parms_align.insert("EncodedByteAlign", Object::Bool(true));
		parms_align.insert("EndOfBlock", Object::Bool(false));
		parms_align.insert("BlackIs1", Object::Bool(true));
		let mut dict_align = Dict::new();
		dict_align.insert("Filter", Object::Name("CCITTFaxDecode".into()));
		dict_align.insert("DecodeParms", Object::Dict(parms_align));
		assert_eq!(decode_stream(&stream, &dict_align, &identity_resolve).unwrap(), vec![
			0b0011_1100,
			0b0011_1110,
			0b0111_1110
		]);
	}

	#[test]
	fn decode_stream_for_image_stops_at_terminal_jpeg() {
		let fake_jpeg = b"\xFF\xD8\xFF\xE0JPEG";
		let compressed = miniz_oxide::deflate::compress_to_vec_zlib(fake_jpeg, 6);

		let mut dct_parms = Dict::new();
		dct_parms.insert("ColorTransform", Object::Int(0));

		let mut dict = Dict::new();
		dict.insert(
			"Filter",
			Object::Array(vec![Object::Name("FlateDecode".into()), Object::Name("DCTDecode".into())]),
		);
		dict.insert("DecodeParms", Object::Array(vec![Object::Null, Object::Dict(dct_parms)]));

		let (bytes, enc) = decode_stream_for_image(&compressed, &dict, &identity_resolve).unwrap();
		assert_eq!(bytes, fake_jpeg);
		assert_eq!(enc, ImageStreamEncoding::Jpeg { color_transform: Some(0) });
	}
}
