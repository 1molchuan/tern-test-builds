//! ZIP archives (PKWARE APPNOTE 6.3), read-only.
//!
//! The central directory with
//! its ZIP64 extensions, stored and deflated entries checked against their
//! CRC-32. USDZ packages are ZIP archives, and so are the Word documents
//! the file viewer reads (`stencil-editor`'s `.docx` reader).
//!
//! The central directory is the authority: entries written with a data
//! descriptor (sizes after the data) read the same as any other, archive
//! comments and bytes prepended to the archive (self-extractors) are
//! skipped.

use std::borrow::Cow;

use miniz_oxide::inflate::{
	TINFLStatus,
	core::{DecompressorOxide, decompress, inflate_flags},
};

use crate::{Error, MAX_INFLATED, gzip::crc32, resolve};

/// Signature of a local file header.
const LOCAL: u32 = 0x0403_4b50;
/// Signature of a central directory file header.
const CENTRAL: u32 = 0x0201_4b50;
/// Signature of the end of central directory record.
const END: u32 = 0x0605_4b50;
/// Signature of the ZIP64 end of central directory record.
const END64: u32 = 0x0606_4b50;
/// Signature of the ZIP64 end of central directory locator.
const LOCATOR64: u32 = 0x0706_4b50;

/// Fixed length of the end of central directory record.
const END_LEN: usize = 22;
/// Fixed length of the ZIP64 end of central directory record.
const END64_LEN: usize = 56;
/// Length of the ZIP64 end of central directory locator.
const LOCATOR64_LEN: usize = 20;
/// Fixed length of a central directory file header.
const CENTRAL_LEN: usize = 46;
/// Fixed length of a local file header.
const LOCAL_LEN: usize = 30;
/// Longest archive comment (its length is 16 bits).
const MAX_COMMENT: usize = 0xffff;

/// General purpose flag: the entry is encrypted.
const ENCRYPTED: u16 = 1;
/// General purpose flag: name and comment are UTF-8 (else code page 437).
const UTF8: u16 = 1 << 11;
/// Compression method: stored as is.
const STORED: u16 = 0;
/// Compression method: deflate.
const DEFLATED: u16 = 8;
/// Extra field: ZIP64 extended information.
const ZIP64_EXTRA: u16 = 0x0001;
/// Extra field: Info-ZIP Unicode path.
const UNICODE_PATH: u16 = 0x7075;
/// A 32-bit size or offset field whose value is in the ZIP64 extra field.
const MASK32: u32 = 0xffff_ffff;
/// Deflate's best compression ratio: a declared size beyond it is a lie.
const MAX_RATIO: u64 = 1032;

/// Code page 437 characters for bytes 0x80..=0xff: names of entries without
/// the UTF-8 flag that are not valid UTF-8 are in it (DOS-era tools).
const CP437_HIGH: &str = concat!(
	"ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»",
	"░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀",
	"αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
);

/// A ZIP archive's files, listed from its central directory.
pub struct Archive<'a> {
	/// The whole archive.
	bytes:   &'a [u8],
	/// Its files in central directory order (directories left out).
	entries: Vec<Entry>,
}

/// A file in an [`Archive`].
#[derive(Clone, Debug)]
pub struct Entry {
	/// Its path in the archive, [`resolve`]d (`/` separators, no `./`).
	pub name:   String,
	/// General purpose bit flags.
	flags:      u16,
	/// Compression method.
	method:     u16,
	/// CRC-32 of the uncompressed bytes.
	crc:        u32,
	/// Bytes stored in the archive.
	compressed: u64,
	/// Bytes once uncompressed.
	size:       u64,
	/// Offset of its local file header in the archive's bytes.
	offset:     u64,
}

impl Entry {
	/// Its size once uncompressed, as the central directory says
	/// ([`Archive::read`] checks it).
	pub const fn size(&self) -> u64 {
		self.size
	}
}

impl<'a> Archive<'a> {
	/// Reads the central directory of the ZIP archive `bytes`.
	///
	/// Errors with [`Error::Malformed`] when there is no end of central
	/// directory record or the directory does not lie within `bytes`.
	pub fn open(bytes: &'a [u8]) -> Result<Self, Error> {
		let end = find_end(bytes)
			.ok_or_else(|| malformed(stencil_i18n::tr!("error.it_is_not_a_zip_archive")))?;
		let (size, offset, directory_end) = match zip64_end(bytes, end) {
			Some(record) => (
				u64_at(bytes, record + 40).ok_or_else(early)?,
				u64_at(bytes, record + 48).ok_or_else(early)?,
				record,
			),
			None => (
				u64::from(u32_at(bytes, end + 12).ok_or_else(early)?),
				u64::from(u32_at(bytes, end + 16).ok_or_else(early)?),
				end,
			),
		};
		let size = usize::try_from(size).map_err(|_| early())?;
		let start = directory_end.checked_sub(size).ok_or_else(early)?;
		// Bytes before the archive (a self-extractor stub) shift every offset;
		// the directory ends right before the end record either way.
		let shift = match usize::try_from(offset) {
			Ok(at) if at == start => 0,
			_ if u32_at(bytes, start) == Some(CENTRAL) || size == 0 => {
				u64::try_from(start).map_or_default(|s| s.saturating_sub(offset))
			},
			_ => {
				return Err(malformed(stencil_i18n::tr!("error.its_zip_central_directory_is_missing")));
			},
		};
		let directory = &bytes[start..directory_end];
		let mut entries = Vec::with_capacity(directory.len() / CENTRAL_LEN);
		let mut at = 0;
		while at < directory.len() {
			let (entry, len) = central(&directory[at..], shift)?;
			at += len;
			if let Some(entry) = entry {
				entries.push(entry);
			}
		}
		Ok(Self { bytes, entries })
	}

	/// Its files in central directory order.
	pub fn entries(&self) -> &[Entry] {
		&self.entries
	}

	/// The first file stored: the one whose data comes first in the archive
	/// (USDZ's default layer).
	pub fn first(&self) -> Option<&Entry> {
		self.entries.iter().min_by_key(|entry| entry.offset)
	}

	/// The file at `path` (as [`resolve`] normalizes it); a name differing
	/// only in ASCII case when no name matches exactly (packages assembled
	/// on case-insensitive file systems).
	pub fn find(&self, path: &str) -> Option<&Entry> {
		let path = resolve("", path);
		self
			.entries
			.iter()
			.find(|entry| entry.name == path)
			.or_else(|| {
				self
					.entries
					.iter()
					.find(|entry| entry.name.eq_ignore_ascii_case(&path))
			})
	}

	/// The bytes of `entry`, borrowed when stored, inflated when deflated.
	///
	/// Errors with [`Error::Malformed`] when its data does not lie within
	/// the archive, does not inflate to its size or fails its CRC check, and
	/// [`Error::Unsupported`] for encrypted entries and compression methods
	/// other than stored and deflate.
	pub fn read(&self, entry: &Entry) -> Result<Cow<'a, [u8]>, Error> {
		let name = &entry.name;
		if entry.flags & ENCRYPTED != 0 {
			return Err(Error::Unsupported(stencil_i18n::tr!(
				"error.the_encrypted_package_entry",
				name = name.as_str()
			)));
		}
		let at = usize::try_from(entry.offset).map_err(|_| early())?;
		if u32_at(self.bytes, at) != Some(LOCAL) {
			return Err(malformed(stencil_i18n::tr!(
				"error.the_zip_entry_has_no_local_header",
				name = name.as_str()
			)));
		}
		let name_len = u16_at(self.bytes, at + 26).ok_or_else(early)?;
		let extra_len = u16_at(self.bytes, at + 28).ok_or_else(early)?;
		let data = at + LOCAL_LEN + usize::from(name_len) + usize::from(extra_len);
		let len = usize::try_from(entry.compressed).map_err(|_| early())?;
		let data = data
			.checked_add(len)
			.and_then(|end| self.bytes.get(data..end))
			.ok_or_else(early)?;
		let bytes = match entry.method {
			STORED if entry.compressed == entry.size => Cow::Borrowed(data),
			STORED => {
				return Err(malformed(stencil_i18n::tr!(
					"error.the_stored_zip_entry_has_two_sizes",
					name = name.as_str()
				)));
			},
			DEFLATED => Cow::Owned(inflate(data, entry)?),
			method => {
				return Err(Error::Unsupported(stencil_i18n::tr!(
					"error.zip_compression_method",
					method = method.to_string()
				)));
			},
		};
		if crc32(&bytes) != entry.crc {
			return Err(malformed(stencil_i18n::tr!(
				"error.the_zip_entry_fails_its_crc_check",
				name = name.as_str()
			)));
		}
		Ok(bytes)
	}
}

/// Where the end of central directory record starts: the last signature
/// within the trailing comment's reach whose comment fits in `bytes`.
fn find_end(bytes: &[u8]) -> Option<usize> {
	let last = bytes.len().checked_sub(END_LEN)?;
	let first = last.saturating_sub(MAX_COMMENT);
	(first..=last).rev().find(|&at| {
		u32_at(bytes, at) == Some(END)
			&& u16_at(bytes, at + 20).is_some_and(|len| at + END_LEN + usize::from(len) <= bytes.len())
	})
}

/// Where the ZIP64 end of central directory record starts, when a locator
/// precedes the end record at `end`: where the locator says, or right
/// before the locator when prepended bytes shifted it.
fn zip64_end(bytes: &[u8], end: usize) -> Option<usize> {
	let locator = end.checked_sub(LOCATOR64_LEN)?;
	if u32_at(bytes, locator) != Some(LOCATOR64) {
		return None;
	}
	let stated = u64_at(bytes, locator + 8).and_then(|at| usize::try_from(at).ok());
	let adjacent = locator.checked_sub(END64_LEN);
	[stated, adjacent].into_iter().flatten().find(|&at| {
		u32_at(bytes, at) == Some(END64)
			&& at
				.checked_add(END64_LEN)
				.is_some_and(|record_end| record_end <= locator)
	})
}

/// The central directory file header at the start of `record`: the entry
/// (None for a directory) and the header's length. `shift` is added to the
/// local header offset.
fn central(record: &[u8], shift: u64) -> Result<(Option<Entry>, usize), Error> {
	if u32_at(record, 0) != Some(CENTRAL) {
		return Err(malformed(stencil_i18n::tr!("error.its_zip_central_directory_is_corrupt")));
	}
	let fixed = record.get(..CENTRAL_LEN).ok_or_else(early)?;
	let field16 = |at: usize| u16::from_le_bytes([fixed[at], fixed[at + 1]]);
	let field32 =
		|at: usize| u32::from_le_bytes([fixed[at], fixed[at + 1], fixed[at + 2], fixed[at + 3]]);
	let flags = field16(8);
	let (compressed, size, offset) = (field32(20), field32(24), field32(42));
	let name_len = usize::from(field16(28));
	let extra_len = usize::from(field16(30));
	let comment_len = usize::from(field16(32));
	let len = CENTRAL_LEN + name_len + extra_len + comment_len;
	let raw_name = record
		.get(CENTRAL_LEN..CENTRAL_LEN + name_len)
		.ok_or_else(early)?;
	let extra = record
		.get(CENTRAL_LEN + name_len..CENTRAL_LEN + name_len + extra_len)
		.ok_or_else(early)?;
	let mut entry = Entry {
		name: String::new(),
		flags,
		method: field16(10),
		crc: field32(16),
		compressed: u64::from(compressed),
		size: u64::from(size),
		offset: u64::from(offset),
	};
	let mut unicode = None;
	let mut fields = extra;
	while let (Some(id), Some(data_len)) = (u16_at(fields, 0), u16_at(fields, 2)) {
		let Some(data) = fields.get(4..4 + usize::from(data_len)) else {
			break;
		};
		match id {
			ZIP64_EXTRA => {
				// Only the fields whose 32-bit value is saturated are present, in
				// this order.
				let mut values = data
					.as_chunks::<8>()
					.0
					.iter()
					.map(|b| u64::from_le_bytes(*b));
				let mut take = |field: &mut u64, short: u32| {
					if short == MASK32 {
						let Some(value) = values.next() else {
							return Err(early());
						};
						*field = value;
					}
					Ok(())
				};
				take(&mut entry.size, size)?;
				take(&mut entry.compressed, compressed)?;
				take(&mut entry.offset, offset)?;
			},
			UNICODE_PATH => {
				let checked = u32_at(data, 1).is_some_and(|crc| crc == crc32(raw_name));
				if data.first() == Some(&1) && checked {
					unicode = std::str::from_utf8(&data[5..]).ok();
				}
			},
			_ => {},
		}
		fields = &fields[4 + usize::from(data_len)..];
	}
	let name = match (unicode, std::str::from_utf8(raw_name)) {
		(Some(name), _) => Cow::Borrowed(name),
		(None, Ok(name)) => Cow::Borrowed(name),
		(None, Err(_)) if flags & UTF8 != 0 => String::from_utf8_lossy(raw_name),
		(None, Err(_)) => Cow::Owned(cp437(raw_name)),
	};
	if name.ends_with('/') || name.ends_with('\\') {
		return Ok((None, len));
	}
	entry.name = resolve("", &name);
	entry.offset = entry.offset.checked_add(shift).ok_or_else(early)?;
	Ok((Some(entry), len))
}

/// `bytes` decoded as code page 437.
fn cp437(bytes: &[u8]) -> String {
	bytes
		.iter()
		.map(|&b| match b {
			0..0x80 => char::from(b),
			_ => CP437_HIGH
				.chars()
				.nth(usize::from(b - 0x80))
				.unwrap_or('\u{fffd}'),
		})
		.collect()
}

/// The deflated `data` of `entry` inflated to its declared size.
fn inflate(data: &[u8], entry: &Entry) -> Result<Vec<u8>, Error> {
	let name = &entry.name;
	let limit = (data.len() as u64)
		.saturating_mul(MAX_RATIO)
		.saturating_add(64);
	if entry.size > limit {
		return Err(malformed(stencil_i18n::tr!(
			"error.the_zip_entry_claims_an_impossible_size",
			name = name.as_str()
		)));
	}
	let size = usize::try_from(entry.size)
		.ok()
		.filter(|&size| size <= MAX_INFLATED)
		.ok_or_else(|| {
			malformed(stencil_i18n::tr!(
				"error.the_zip_entry_inflates_past_1_gib",
				name = name.as_str()
			))
		})?;
	let mut out = vec![0; size];
	let mut state = Box::<DecompressorOxide>::default();
	let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
	let (status, _, wrote) = decompress(&mut state, data, &mut out, 0, flags);
	match status {
		TINFLStatus::Done if wrote == size => Ok(out),
		TINFLStatus::Done | TINFLStatus::HasMoreOutput => Err(malformed(stencil_i18n::tr!(
			"error.the_zip_entry_does_not_inflate_to_its",
			name = name.as_str()
		))),
		_ => {
			Err(malformed(stencil_i18n::tr!("error.the_zip_entry_is_corrupt", name = name.as_str())))
		},
	}
}

/// [`Error::Malformed`] for `why`.
fn malformed(why: impl Into<String>) -> Error {
	Error::Malformed(why.into())
}

/// [`Error::Malformed`]: the archive ends before a structure it announces.
fn early() -> Error {
	malformed(stencil_i18n::tr!("error.the_zip_archive_ends_early"))
}

/// The little-endian `u16` at `at`.
fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
	Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// The little-endian `u32` at `at`.
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
	Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// The little-endian `u64` at `at`.
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
	Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

#[cfg(test)]
pub(crate) mod tests;
