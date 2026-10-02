//! What bytes are: text, JSON, XML, SVG, images or binary (DB4S `Data.cpp`
//! and the Edit Cell dialog's `checkDataType`).
//!
//! The grid asks [`is_binary`] (a quick look at the first 512 bytes) to
//! show `BLOB` instead of garbage; Edit Cell asks [`kind_of`] to pick its
//! mode and [`info_text`] for its status line, shows binary through
//! [`hex_dump`], and formats and validates JSON ([`json`]) and XML
//! ([`xml`]) with error positions for its squiggles.

pub mod json;
pub mod xml;

use std::fmt::{self, Write as _};

use encoding_rs::{DecoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE};

use crate::Value;

/// How much [`is_text_only`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
	/// The first 512 bytes only (the grid, on every cell).
	Quick,
	/// Everything (Edit Cell).
	Full,
}

/// The bytes [`Check::Quick`] decodes.
const QUICK_BYTES: usize = 512;

/// The byte order marks DB4S recognizes, longest first where they
/// overlap.
const BOMS: [&[u8]; 5] =
	[b"\x00\x00\xFE\xFF", b"\xFF\xFE\x00\x00", b"\xEF\xBB\xBF", b"\xFE\xFF", b"\xFF\xFE"];

/// Whether `bytes` start with a Unicode byte order mark.
pub fn starts_with_bom(bytes: &[u8]) -> bool {
	BOMS.iter().any(|bom| bytes.starts_with(bom))
}

/// `bytes` split into their byte order mark (empty without one) and the
/// rest (DB4S `removeBom`): Edit Cell edits the rest and writes the mark
/// back in front.
pub fn split_bom(bytes: &[u8]) -> (&[u8], &[u8]) {
	let len = BOMS
		.iter()
		.find(|bom| bytes.starts_with(bom))
		.map_or(0, |bom| bom.len());
	bytes.split_at(len)
}

/// Whether `bytes` are text in `encoding` (`None`: UTF-8).
///
/// DB4S's `isTextOnly`. Data starting with a byte order mark is text when the
/// mark is the encoding's own. [`Check::Quick`] on more than 512 bytes
/// only decodes the first 512 (a character cut at the end is fine) and
/// refuses NULs anywhere for UTF-8 and ISO-8859 encodings; otherwise
/// every character must be printable (no control characters but
/// whitespace, no noncharacters) and UTF-8 must be valid.
pub fn is_text_only(bytes: &[u8], encoding: Option<&'static Encoding>, check: Check) -> bool {
	let codec = encoding.unwrap_or(UTF_8);
	if starts_with_bom(bytes) {
		let detected = if bytes.starts_with(b"\xEF\xBB\xBF") {
			Some(UTF_8)
		} else if bytes.starts_with(b"\xFE\xFF") {
			Some(UTF_16BE)
		} else if bytes.starts_with(b"\xFF\xFE") && !bytes.starts_with(b"\xFF\xFE\x00\x00") {
			Some(UTF_16LE)
		} else {
			// UTF-32, which no encoding here decodes.
			None
		};
		return detected == Some(codec);
	}
	if check == Check::Quick && bytes.len() > QUICK_BYTES {
		let nul_free = codec == UTF_8
			|| codec.name().starts_with("ISO-8859")
			|| codec == encoding_rs::WINDOWS_1252;
		if nul_free && bytes.contains(&0) {
			return false;
		}
		return decodes_cleanly(codec, &bytes[..QUICK_BYTES]);
	}
	let text = match encoding {
		None => match std::str::from_utf8(bytes) {
			Ok(text) => std::borrow::Cow::Borrowed(text),
			Err(_) => return false,
		},
		Some(codec) => codec.decode_without_bom_handling(bytes).0,
	};
	text.chars().all(printable)
}

/// Whether `bytes` decode without malformed sequences, a sequence cut
/// off at the end allowed.
fn decodes_cleanly(codec: &'static Encoding, bytes: &[u8]) -> bool {
	let mut decoder = codec.new_decoder_without_bom_handling();
	let Some(capacity) = decoder.max_utf8_buffer_length_without_replacement(bytes.len()) else {
		return false;
	};
	let mut out = String::with_capacity(capacity);
	let (result, _) = decoder.decode_to_string_without_replacement(bytes, &mut out, false);
	!matches!(result, DecoderResult::Malformed(..))
}

/// Qt's test for a printable character: not a noncharacter, not a control
/// character unless it is whitespace.
fn printable(c: char) -> bool {
	let u = u32::from(c);
	let noncharacter = (0xfdd0..=0xfdef).contains(&u) || u & 0xfffe == 0xfffe;
	!noncharacter && (!c.is_control() || c.is_whitespace())
}

/// Whether the grid shows a cell as binary (`BLOB`): not text by a quick
/// look in the table's encoding (DB4S `SqliteTableModel::isBinary`).
pub fn is_binary(bytes: &[u8], encoding: Option<&'static Encoding>) -> bool {
	!is_text_only(bytes, encoding, Check::Quick)
}

/// Whether a value is shown as binary: blobs (and, defensively, text)
/// whose bytes are not text; numbers and `NULL` never.
pub fn value_is_binary(value: &Value, encoding: Option<&'static Encoding>) -> bool {
	match value {
		Value::Blob(b) => is_binary(b, encoding),
		Value::Text(t) => is_binary(t.as_bytes(), encoding),
		_ => false,
	}
}

/// Whether `text` has a right-to-left character (bidirectional classes
/// R, AL, RLE, RLO, RLI): Edit Cell switches to its RTL editor for it.
pub fn contains_rtl(text: &str) -> bool {
	text.chars().any(is_rtl)
}

/// Whether `c` is a strong right-to-left character or an RTL embedding,
/// override or isolate.
fn is_rtl(c: char) -> bool {
	let u = u32::from(c);
	match u {
		0x200f | 0x202b | 0x202e | 0x2067 | 0x061c => true,
		// Hebrew: points and accents are non-spacing marks.
		0x0591..=0x05bd | 0x05bf | 0x05c1..=0x05c2 | 0x05c4..=0x05c5 | 0x05c7 => false,
		0x05be | 0x05c0 | 0x05c3 | 0x05c6 | 0x05c8..=0x05ff => true,
		// Arabic: digits, separators and marks are not strong.
		0x0600..=0x0607 | 0x0609..=0x060a | 0x060c | 0x060e..=0x061a => false,
		0x064b..=0x066c | 0x0670 | 0x06d6..=0x06e4 | 0x06e7..=0x06ed | 0x06f0..=0x06f9 => false,
		0x0608
		| 0x060b
		| 0x060d
		| 0x061b..=0x064a
		| 0x066d..=0x06d5
		| 0x06e5..=0x06e6
		| 0x06ee..=0x06ef => true,
		0x06fa..=0x06ff => true,
		// Syriac, Arabic Supplement, Thaana, NKo, Samaritan, Mandaic, Arabic Extended.
		0x0700..=0x070d | 0x0710 | 0x0712..=0x072f | 0x074d..=0x07a5 | 0x07b1 => true,
		0x07c0..=0x07ea | 0x07f4..=0x07f5 | 0x07fa | 0x0800..=0x0815 | 0x081a | 0x0824 | 0x0828 => {
			true
		},
		0x0830..=0x083e
		| 0x0840..=0x0858
		| 0x085e
		| 0x0860..=0x086a
		| 0x0870..=0x088e
		| 0x08a0..=0x08c9 => true,
		// Presentation forms: Hebrew (R), Arabic A and B (AL), minus marks
		// and neutral punctuation.
		0xfb1e | 0xfd3e..=0xfd3f | 0xfdd0..=0xfdef | 0xfdfd => false,
		0xfb1d..=0xfb4f | 0xfb50..=0xfdcf | 0xfdf0..=0xfdff | 0xfe70..=0xfefc => true,
		// Supplementary right-to-left scripts (Cypriot … Adlam, Arabic
		// mathematical symbols).
		0x10800..=0x10cff | 0x10d00..=0x10d23 | 0x10e80..=0x10eff | 0x10f00..=0x10fff => true,
		0x1e800..=0x1e8cf | 0x1e900..=0x1e943 | 0x1e94b | 0x1ec70..=0x1eeff => true,
		_ => false,
	}
}

/// An image container format recognized in cell data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
	/// PNG.
	Png,
	/// JPEG.
	Jpeg,
	/// GIF.
	Gif,
	/// WebP.
	Webp,
	/// Windows bitmap.
	Bmp,
	/// Windows icon.
	Ico,
	/// TIFF.
	Tiff,
}

impl ImageFormat {
	/// The format's name as Edit Cell shows it (`PNG`, `JPEG`…).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Png => "PNG",
			Self::Jpeg => "JPEG",
			Self::Gif => "GIF",
			Self::Webp => "WEBP",
			Self::Bmp => "BMP",
			Self::Ico => "ICO",
			Self::Tiff => "TIFF",
		}
	}

	/// The usual file extension, for exporting the cell.
	pub const fn extension(self) -> &'static str {
		match self {
			Self::Png => "png",
			Self::Jpeg => "jpg",
			Self::Gif => "gif",
			Self::Webp => "webp",
			Self::Bmp => "bmp",
			Self::Ico => "ico",
			Self::Tiff => "tiff",
		}
	}

	/// The decoder that can show it (`None`: recognized, but only its
	/// size is known; no preview).
	pub const fn raster(self) -> Option<stencil_image::Format> {
		match self {
			Self::Png => Some(stencil_image::Format::Png),
			Self::Jpeg => Some(stencil_image::Format::Jpeg),
			Self::Gif => Some(stencil_image::Format::Gif),
			Self::Webp => Some(stencil_image::Format::Webp),
			Self::Bmp | Self::Ico | Self::Tiff => None,
		}
	}
}

/// A recognized raster image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Image {
	/// Its format.
	pub format: ImageFormat,
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
}

/// What a cell holds, in Edit Cell's terms (DB4S `checkDataType`); picks
/// the editor mode and the status line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
	/// `NULL`.
	Null,
	/// Text (or a number).
	Text,
	/// Text with right-to-left characters.
	RtlText,
	/// Valid JSON other than a bare number.
	Json,
	/// Text starting with an XML declaration.
	Xml,
	/// An SVG image, with its intrinsic size in px.
	Svg {
		/// Width in px.
		width:  f32,
		/// Height in px.
		height: f32,
	},
	/// A raster image.
	Image(Image),
	/// Anything else.
	Binary,
}

/// What `value` holds ([`kind`] of its bytes; `NULL` is [`Kind::Null`]).
pub fn kind_of(value: &Value) -> Kind {
	if value.is_null() {
		Kind::Null
	} else {
		kind(&value.bytes())
	}
}

/// What non-`NULL` bytes are, tested in DB4S's order: image (SVG
/// included), then text: XML when it starts with `<?xml`, JSON when it
/// parses and is not a bare number, right-to-left text, text; else
/// binary.
pub fn kind(bytes: &[u8]) -> Kind {
	if let Some(image) = image(bytes) {
		return Kind::Image(image);
	}
	if let Some([width, height]) = svg_size(bytes) {
		return Kind::Svg { width, height };
	}
	if !is_text_only(bytes, None, Check::Full) {
		return Kind::Binary;
	}
	if bytes.starts_with(b"<?xml") {
		return Kind::Xml;
	}
	if json::is_document(bytes) {
		return Kind::Json;
	}
	// Text-only data with a BOM is UTF-8 here (`is_text_only` refuses others).
	let text = std::str::from_utf8(split_bom(bytes).1).unwrap_or_default();
	if contains_rtl(text) {
		Kind::RtlText
	} else {
		Kind::Text
	}
}

/// The raster image `bytes` hold, when their header reads as one.
pub fn image(bytes: &[u8]) -> Option<Image> {
	if stencil_image::Format::sniff(bytes).is_some() {
		let info = stencil_image::info(bytes).ok()?;
		let format = match info.format {
			stencil_image::Format::Png => ImageFormat::Png,
			stencil_image::Format::Jpeg => ImageFormat::Jpeg,
			stencil_image::Format::Gif => ImageFormat::Gif,
			stencil_image::Format::Webp => ImageFormat::Webp,
		};
		return Some(Image { format, width: info.width, height: info.height });
	}
	bmp(bytes).or_else(|| ico(bytes)).or_else(|| tiff(bytes))
}

fn u16_le(bytes: &[u8], at: usize) -> Option<u16> {
	Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_le(bytes: &[u8], at: usize) -> Option<u32> {
	Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// A Windows bitmap's size from its DIB header.
fn bmp(bytes: &[u8]) -> Option<Image> {
	if !bytes.starts_with(b"BM") {
		return None;
	}
	let (width, height) = if u32_le(bytes, 14)? == 12 {
		(u32::from(u16_le(bytes, 18)?), u32::from(u16_le(bytes, 20)?))
	} else {
		let w = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
		let h = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
		(u32::try_from(w).ok()?, h.unsigned_abs())
	};
	(width > 0 && height > 0).then_some(Image { format: ImageFormat::Bmp, width, height })
}

/// A Windows icon's first image size.
fn ico(bytes: &[u8]) -> Option<Image> {
	if !bytes.starts_with(&[0, 0, 1, 0]) {
		return None;
	}
	let count = usize::from(u16_le(bytes, 4)?);
	if count == 0 || bytes.len() < 6 + 16 * count {
		return None;
	}
	let side = |b: u8| if b == 0 { 256 } else { u32::from(b) };
	Some(Image { format: ImageFormat::Ico, width: side(bytes[6]), height: side(bytes[7]) })
}

/// A TIFF's size from its first image directory.
fn tiff(bytes: &[u8]) -> Option<Image> {
	let little = if bytes.starts_with(b"II*\0") {
		true
	} else if bytes.starts_with(b"MM\0*") {
		false
	} else {
		return None;
	};
	let u16_at = |at: usize| -> Option<u16> {
		let b: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
		Some(if little {
			u16::from_le_bytes(b)
		} else {
			u16::from_be_bytes(b)
		})
	};
	let u32_at = |at: usize| -> Option<u32> {
		let b: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
		Some(if little {
			u32::from_le_bytes(b)
		} else {
			u32::from_be_bytes(b)
		})
	};
	let ifd = usize::try_from(u32_at(4)?).ok()?;
	let entries = usize::from(u16_at(ifd)?);
	let (mut width, mut height) = (0, 0);
	for i in 0..entries {
		let entry = ifd + 2 + i * 12;
		let tag = u16_at(entry)?;
		let value = match u16_at(entry + 2)? {
			// SHORT
			3 => u32::from(u16_at(entry + 8)?),
			// LONG
			4 => u32_at(entry + 8)?,
			_ => continue,
		};
		match tag {
			256 => width = value,
			257 => height = value,
			_ => {},
		}
	}
	(width > 0 && height > 0).then_some(Image { format: ImageFormat::Tiff, width, height })
}

/// The intrinsic size of the SVG (or gzip-compressed SVGZ) `bytes` hold.
pub fn svg_size(bytes: &[u8]) -> Option<[f32; 2]> {
	let gzip = bytes.starts_with(&[0x1f, 0x8b]);
	let head = &bytes[..bytes.len().min(4096)];
	if !gzip && !head.windows(4).any(|w| w == b"<svg") {
		return None;
	}
	stencil_image::svg::Svg::parse(bytes)
		.ok()
		.map(|svg| svg.size())
}

/// A byte count as people read it: `512.00 B`, `1.50 KiB` (DB4S
/// `humanReadableSize`).
pub fn human_size(bytes: u64) -> String {
	const UNITS: [&str; 8] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB", "ZiB"];
	let mut size = bytes as f64;
	for unit in UNITS {
		if size < 1024.0 {
			return format!("{size:.2} {unit}");
		}
		size /= 1024.0;
	}
	format!("{size:.2} YiB")
}

/// `n thing` or `n things`.
fn plural(n: usize, thing: &str) -> String {
	if n == 1 {
		format!("1 {thing}")
	} else {
		format!("{n} {thing}s")
	}
}

/// The size part of Edit Cell's status line: characters for text, bytes
/// for binary, pixels and bytes for images.
pub fn size_text(kind: Kind, bytes: &[u8]) -> String {
	match kind {
		Kind::Null => String::from("0 bytes"),
		Kind::Text | Kind::RtlText | Kind::Xml | Kind::Json => {
			plural(String::from_utf8_lossy(bytes).chars().count(), "character")
		},
		Kind::Svg { width, height } => {
			format!(
				"{}x{} pixel(s), {}",
				width.round(),
				height.round(),
				human_size(bytes.len() as u64)
			)
		},
		Kind::Image(image) => {
			format!("{}x{} pixel(s), {}", image.width, image.height, human_size(bytes.len() as u64))
		},
		Kind::Binary => plural(bytes.len(), "byte"),
	}
}

/// Edit Cell's status line for `bytes` of `kind` (DB4S
/// `updateCellInfoAndMode`): `Type: Text / Numeric; Size: 5 characters`.
pub fn info_text(kind: Kind, bytes: &[u8]) -> String {
	let ty = match kind {
		Kind::Null => String::from("NULL"),
		Kind::Text | Kind::RtlText | Kind::Xml => String::from("Text / Numeric"),
		Kind::Json => String::from("Valid JSON"),
		Kind::Svg { .. } => String::from("SVG Image"),
		Kind::Image(image) => format!("{} Image", image.format.label()),
		Kind::Binary => String::from("Binary"),
	};
	format!("Type: {ty}; Size: {}", size_text(kind, bytes))
}

/// `bytes` as a hex dump, 16 per line: address, hex bytes and ASCII with
/// `.` for the rest (`QHexEdit`'s `toReadableString`, what Edit Cell's "Copy
/// Hex and ASCII" copies). The address is at least 4 hex digits.
pub fn hex_dump(bytes: &[u8]) -> String {
	let width = address_width(bytes.len());
	let mut out = String::with_capacity(bytes.len().div_ceil(16) * (width + 70));
	for (line, chunk) in bytes.chunks(16).enumerate() {
		let mut hex = String::with_capacity(48);
		let mut ascii = String::with_capacity(17);
		for &b in chunk {
			write!(hex, " {b:02x}").ok();
			ascii.push(if (0x20..=0x7e).contains(&b) {
				char::from(b)
			} else {
				'.'
			});
		}
		writeln!(out, "{:0width$x} {hex:<48}  {ascii:<17}", line * 16).ok();
	}
	out
}

/// `QHexEdit`'s address width for data of `len` bytes.
fn address_width(len: usize) -> usize {
	let mut size = len as u64;
	let mut n = 1;
	if size > 0x1_0000_0000 {
		n += 8;
		size /= 0x1_0000_0000;
	}
	if size > 0x1_0000 {
		n += 4;
		size /= 0x1_0000;
	}
	if size > 0x100 {
		n += 2;
		size /= 0x100;
	}
	if size > 0x10 {
		n += 1;
	}
	n.max(4)
}

/// Why JSON or XML did not parse, and where: Edit Cell underlines the
/// spot and shows the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
	/// What is wrong.
	pub message: String,
	/// Byte offset of the error in the text.
	pub offset:  usize,
	/// 1-based line.
	pub line:    usize,
	/// 1-based column in characters.
	pub column:  usize,
}

impl Invalid {
	/// An error at byte `offset` of `text`.
	pub(crate) fn at(text: &str, offset: usize, message: impl Into<String>) -> Self {
		let mut offset = offset.min(text.len());
		while !text.is_char_boundary(offset) {
			offset -= 1;
		}
		let before = &text[..offset];
		let line_start = before.rfind('\n').map_or(0, |i| i + 1);
		Self {
			message: message.into(),
			offset,
			line: before.matches('\n').count() + 1,
			column: before[line_start..].chars().count() + 1,
		}
	}
}

impl fmt::Display for Invalid {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "line {}, column {}: {}", self.line, self.column, self.message)
	}
}

impl std::error::Error for Invalid {}

#[cfg(test)]
mod tests {
	use super::{
		Check, ImageFormat, Kind, contains_rtl, hex_dump, human_size, info_text, is_binary,
		is_text_only, kind, kind_of, split_bom,
	};
	use crate::Value;

	#[test]
	fn text_and_binary_are_told_apart() {
		assert!(is_text_only(b"hello\tworld\r\n", None, Check::Full));
		assert!(is_text_only(b"", None, Check::Quick));
		assert!(is_text_only("héllo ✓".as_bytes(), None, Check::Full));
		assert!(!is_text_only(b"a\0b", None, Check::Full));
		assert!(!is_text_only(b"\x01\x02", None, Check::Quick));
		assert!(!is_text_only(&[0xff, 0xfe, 0x41], None, Check::Full));
		assert!(!is_text_only("\u{FFFF}".as_bytes(), None, Check::Full));
	}

	#[test]
	fn quick_check_reads_512_bytes_but_refuses_any_nul() {
		let mut long = vec![b'a'; 600];
		long[599] = 0x01;
		// The control character lies past the quick window.
		assert!(is_text_only(&long, None, Check::Quick));
		assert!(!is_text_only(&long, None, Check::Full));
		long[599] = 0;
		assert!(!is_text_only(&long, None, Check::Quick));
		// A multibyte character cut at byte 512 is not an error.
		let mut cut = vec![b'a'; 511];
		cut.extend("é".repeat(10).as_bytes());
		assert!(is_text_only(&cut, None, Check::Quick));
		let mut bad = vec![b'a'; 100];
		bad.push(0xff);
		bad.extend(vec![b'a'; 500]);
		assert!(is_binary(&bad, None));
	}

	#[test]
	fn byte_order_marks_must_match_the_encoding() {
		assert!(is_text_only(b"\xEF\xBB\xBFabc", None, Check::Full));
		assert!(!is_text_only(b"\xFF\xFEa\0", None, Check::Full));
		assert!(is_text_only(b"\xFF\xFEa\0", Some(encoding_rs::UTF_16LE), Check::Full));
		assert!(!is_text_only(b"\xFF\xFE\0\0a\0\0\0", Some(encoding_rs::UTF_16LE), Check::Full));
		assert_eq!(split_bom(b"\xEF\xBB\xBFx"), (&b"\xEF\xBB\xBF"[..], &b"x"[..]));
		assert_eq!(split_bom(b"x"), (&b""[..], &b"x"[..]));
	}

	#[test]
	fn legacy_encodings_decode_before_checking() {
		let latin1 = b"caf\xe9";
		assert!(!is_text_only(latin1, None, Check::Full));
		assert!(is_text_only(latin1, Some(encoding_rs::WINDOWS_1252), Check::Full));
	}

	#[test]
	fn kinds_follow_db4s_order() {
		assert_eq!(kind_of(&Value::Null), Kind::Null);
		assert_eq!(kind_of(&Value::Text(String::new())), Kind::Text);
		assert_eq!(kind_of(&Value::Integer(5)), Kind::Text);
		assert_eq!(kind(b"42"), Kind::Text);
		assert_eq!(kind(b"plain"), Kind::Text);
		assert_eq!(kind(br#"{"a": [1, true]}"#), Kind::Json);
		assert_eq!(kind(b"\"quoted\""), Kind::Json);
		assert_eq!(kind(b"null"), Kind::Json);
		assert_eq!(kind(b"{bad"), Kind::Text);
		assert_eq!(kind(b"<?xml version=\"1.0\"?><a/>"), Kind::Xml);
		assert_eq!(kind(b"<a>not declared</a>"), Kind::Text);
		assert_eq!(kind("שלום".as_bytes()), Kind::RtlText);
		assert_eq!(kind("مرحبا".as_bytes()), Kind::RtlText);
		assert_eq!(kind(b"a\0b"), Kind::Binary);
		assert_eq!(kind(b"\xEF\xBB\xBF{}"), Kind::Json);
	}

	#[test]
	fn rtl_needs_a_strong_character() {
		assert!(contains_rtl("abc \u{200F}"));
		assert!(contains_rtl("x \u{202E} y"));
		assert!(!contains_rtl("\u{0661}\u{0662}"));
		assert!(!contains_rtl("plain"));
	}

	#[test]
	fn svg_and_images_are_recognized() {
		let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="5" height="5"/></svg>"#;
		assert_eq!(kind(svg), Kind::Svg { width: 20.0, height: 10.0 });
		assert_eq!(kind(b"<svg broken"), Kind::Text);
		let svg_xml = [&b"<?xml version=\"1.0\"?>\n"[..], svg].concat();
		assert!(matches!(kind(&svg_xml), Kind::Svg { .. }));
		let mut png = Vec::new();
		let pixels = vec![Default::default(); 6];
		stencil_image::encode_png(3, 2, &pixels, &mut png).unwrap();
		let Kind::Image(image) = kind(&png) else {
			panic!("not an image")
		};
		assert_eq!((image.format, image.width, image.height), (ImageFormat::Png, 3, 2));
		assert_eq!(
			info_text(Kind::Image(image), &png),
			format!("Type: PNG Image; Size: 3x2 pixel(s), {}", human_size(png.len() as u64))
		);
		let mut bmp = vec![0; 54];
		bmp[..2].copy_from_slice(b"BM");
		bmp[14] = 40;
		bmp[18] = 7;
		bmp[22..26].copy_from_slice(&(-4i32).to_le_bytes());
		let Kind::Image(image) = kind(&bmp) else {
			panic!("not a bitmap")
		};
		assert_eq!((image.format, image.width, image.height), (ImageFormat::Bmp, 7, 4));
		assert_eq!(kind(b"\x89PNG\r\n\x1a\nbroken"), Kind::Binary);
	}

	#[test]
	fn info_lines_read_like_edit_cell() {
		assert_eq!(info_text(Kind::Null, b""), "Type: NULL; Size: 0 bytes");
		assert_eq!(
			info_text(Kind::Text, "héllo".as_bytes()),
			"Type: Text / Numeric; Size: 5 characters"
		);
		assert_eq!(info_text(Kind::Json, b"1"), "Type: Valid JSON; Size: 1 character");
		assert_eq!(info_text(Kind::Binary, b"\0\0"), "Type: Binary; Size: 2 bytes");
		assert_eq!(human_size(512), "512.00 B");
		assert_eq!(human_size(1536), "1.50 KiB");
	}

	#[test]
	fn hex_dump_matches_qhexedit() {
		let dump = hex_dump(b"Hello, world!\x00\x01\x7fXY");
		let lines: Vec<&str> = dump.lines().collect();
		assert_eq!(lines.len(), 2);
		assert_eq!(
			lines[0],
			"0000  48 65 6c 6c 6f 2c 20 77 6f 72 6c 64 21 00 01 7f  Hello, world!... "
		);
		assert_eq!(lines[1], format!("0010  58 59{}  XY{}", " ".repeat(42), " ".repeat(15)));
		assert_eq!(hex_dump(b""), "");
	}
}
