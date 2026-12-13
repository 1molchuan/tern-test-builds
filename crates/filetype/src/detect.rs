//! Content evidence used by block routing and preview selection. Container
//! magic establishes the envelope but generally not the payload (a ZIP may be a
//! document, model, or workbook).

use std::path::Path;

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::{FileType, mime};

/// Maximum header the shared detector inspects; hosts may have fewer bytes or
/// none yet.
pub const HEAD_BYTES: usize = 8192;

/// Window for git's NUL heuristic, applied after known file signatures.
pub const BINARY_HEAD_BYTES: usize = 8000;

/// Whether a text editor needs bytes rather than decoded text. UTF-16 BOMs
/// allow NULs; a PDF's metadata can fill the whole head without one.
pub fn sniff_binary(head: &[u8]) -> bool {
	if head.starts_with(b"\xff\xfe") || head.starts_with(b"\xfe\xff") {
		return false;
	}
	FileType::from_signature(head) == Some(FileType::Pdf)
		|| memchr::memchr(0, &head[..head.len().min(BINARY_HEAD_BYTES)]).is_some()
}

impl FileType {
	/// Identifies a file from its leading bytes, without reading a path or
	/// unwrapping a container. No signature is not evidence that a file is text.
	/// Format-specific readers still validate their inputs and can identify
	/// formats with no fixed header.
	pub fn sniff(head: &[u8]) -> Option<Self> {
		use FileType as F;
		let head = &head[..head.len().min(HEAD_BYTES)];
		if let Some(format) = Self::from_signature(head) {
			return Some(format);
		}
		if let Some(format) = Self::from_ftyp(head) {
			return Some(format);
		}
		if let Some(format) = match head {
			[b'S', b'Q', b'L', ..] if head.starts_with(b"SQLite format 3\0") => Some(F::Sqlite),
			[b'P', b'K', 3, 4, ..] => Some(zip_payload(head).unwrap_or(F::Zip)),
			[b'P', b'K', 5, 6, ..] | [b'P', b'K', 7, 8, ..] => Some(F::Zip),
			[0x1f, 0x8b, 8, ..] => Some(F::Gzip),
			[b'B', b'Z', b'h', b'1'..=b'9', ..] => Some(F::Bzip2),
			[0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Some(F::Xz),
			[0x28, 0xb5, 0x2f, 0xfd, ..] => Some(F::Zstd),
			[b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c, ..] => Some(F::SevenZ),
			[b'R', b'a', b'r', b'!', 0x1a, 7, 0, ..] | [b'R', b'a', b'r', b'!', 0x1a, 7, 1, 0, ..] => {
				Some(F::Rar)
			},
			[b'O', b'b', b'j', 1, ..] => Some(F::Avro),
			[b'P', b'A', b'R', b'1', ..] => Some(F::Parquet),
			[b'A', b'R', b'R', b'O', b'W', b'1', 0, 0, ..] => Some(F::Arrow),
			[0x93, b'N', b'U', b'M', b'P', b'Y', ..] => Some(F::Npy),
			[b'G', b'G', b'U', b'F', ..] => Some(F::Gguf),
			[0, b'a', b's', b'm', 1, 0, 0, 0, ..] => Some(F::Wasm),
			[0x7f, b'E', b'L', b'F', 1 | 2, 1 | 2, 1, ..] => Some(F::Elf),
			[b'f', b'L', b'a', b'C', ..] => Some(F::Flac),
			[b'I', b'D', b'3', 2..=4, ..] => Some(F::Mp3),
			[b'O', b'g', b'g', b'S', 0, ..] => Some(F::Ogg),
			[b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', b' ', ..] => Some(F::Avi),
			[b'F', b'O', b'R', b'M', _, _, _, _, b'A', b'I', b'F', b'F' | b'C', ..] => Some(F::Aiff),
			[b'g', b'l', b'T', b'F', 1 | 2, 0, 0, 0, ..] => Some(F::Glb),
			_ => None,
		} {
			return Some(format);
		}
		let text = head
			.strip_prefix(b"\xef\xbb\xbf")
			.unwrap_or(head)
			.trim_ascii_start();
		if text.starts_with(b"{\\rtf") {
			return Some(F::Rtf);
		}
		if text.starts_with(b"<") {
			let root = F::from_xml_root(text)?;
			// Prose or source can start with inline markup; only an SVG root or an
			// explicit XML declaration is identifying. Never auto-open active HTML
			// from this evidence.
			return (root == F::Svg || text.starts_with(b"<?xml")).then_some(root);
		}
		if text.starts_with(b"{") {
			// Borrow the cells' JSON rather than allocating the notebook's cells
			// and outputs.
			#[derive(Deserialize)]
			struct Notebook<'a> {
				nbformat: u32,
				#[serde(borrow)]
				cells:    &'a RawValue,
			}
			if let Ok(nb) = serde_json::from_slice::<Notebook<'_>>(text)
				&& nb.nbformat >= 4
				&& nb.cells.get().starts_with('[')
			{
				return Some(F::Ipynb);
			}
		}
		if matches!(text.first(), Some(b'{' | b'[')) {
			crate::profile::sniff(text)
		} else {
			None
		}
	}

	/// Identifies an ISO base media file by its major and compatible `ftyp`
	/// brands. Ignore the minor version and bytes past the box; an AVIF
	/// compatible brand beats HEIF's generic `mif1`, and a specific image brand
	/// beats the generic `isom` container.
	pub fn from_ftyp(head: &[u8]) -> Option<Self> {
		if head.get(4..8) != Some(b"ftyp") {
			return None;
		}
		let size = u32::from_be_bytes(*head.first_chunk()?) as usize;
		let end = if size == 0 {
			head.len()
		} else {
			head.len().min(size)
		};
		let brands = head.get(8..end)?.as_chunks::<4>().0;
		let major = brands.first()?;
		let mut heif = false;
		for (i, brand) in brands.iter().enumerate() {
			if i == 1 {
				continue;
			}
			match brand {
				b"crx " => return Some(Self::Raw),
				b"avif" | b"avis" => return Some(Self::Avif),
				b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs"
				| b"mif1" | b"msf1" => heif = true,
				_ => {},
			}
		}
		if heif {
			return Some(Self::Heif);
		}
		match major {
			b"M4A " | b"M4B " | b"M4P " | b"M4R " => Some(Self::M4a),
			b"qt  " => Some(Self::Mov),
			b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"M4V " | b"M4VH"
			| b"M4VP" | b"av01" | b"avc1" | b"dash" | b"f4v " => Some(Self::Mp4),
			_ if major.starts_with(b"mp4")
				|| major.starts_with(b"3gp")
				|| major.starts_with(b"3g2") =>
			{
				Some(Self::Mp4)
			},
			_ => None,
		}
	}

	/// Resolves available evidence: strong byte signature, specific declared
	/// MIME, then name. A name or MIME describing the contents of a recognized
	/// container refines its outer type.
	pub fn detect(path: &Path, declared: Option<&str>, head: &[u8]) -> Option<Self> {
		let named = Self::from_path(path);
		let declared = declared.and_then(Self::from_mime);
		let hint = match (named, declared) {
			(Some(name), Some(decl))
				if decl == Self::Binary || decl == Self::PlainText || decl.mime() == name.mime() =>
			{
				Some(name)
			},
			(name, decl) => decl.or(name),
		};
		match Self::sniff(head) {
			Some(signature) => Some(signature.refine(hint)),
			None => hint,
		}
	}

	/// Refines an envelope signature without allowing a conflicting name to
	/// override the bytes.
	pub fn refine(self, hint: Option<Self>) -> Self {
		use FileType as F;
		let Some(hint) = hint else { return self };
		let compatible = match self {
			F::Zip => matches!(
				hint,
				F::Docx
					| F::Xlsx
					| F::Xlsm
					| F::Pptx
					| F::Odt
					| F::Ods
					| F::Odp
					| F::Epub
					| F::ThreeMf
					| F::Amf
					| F::Usdz
					| F::Jar
					| F::War
					| F::Ear
					| F::Apk
					| F::Aar
					| F::Egg
					| F::Wheel
					| F::Ipa
					| F::Xpi
					| F::Vsix
					| F::NuPkg
					| F::Cbz
					| F::Crx
					| F::Kmz
					| F::Npz
					| F::PyTorch
			),
			F::Gzip => hint == F::Svgz || hint.mimes().contains(&mime::APPLICATION_GZIP),
			F::Bzip2 => hint == F::TarBz2,
			F::Xz => hint == F::TarXz,
			F::Zstd => hint == F::TarZst,
			F::Ogg => hint == F::Opus,
			F::Mp4 => matches!(hint, F::M4a | F::Aac),
			F::Pdf => hint == F::Illustrator,
			F::Xml => {
				matches!(hint, F::Collada | F::Amf | F::X3d | F::Plist | F::Sqbpro | F::Xslt | F::Xhtml)
			},
			_ => false,
		};
		if compatible { hint } else { self }
	}
}

/// Identifying evidence from the first local member only (no decompression, no
/// body search).
fn zip_payload(head: &[u8]) -> Option<FileType> {
	let len = u16::from_le_bytes(*head.get(26..)?.first_chunk()?) as usize;
	let extra = u16::from_le_bytes(*head.get(28..)?.first_chunk()?) as usize;
	let name = head.get(30..30 + len)?;
	match name {
		b"word/document.xml" => Some(FileType::Docx),
		b"ppt/presentation.xml" => Some(FileType::Pptx),
		b"xl/workbook.xml" => Some(FileType::Xlsx),
		b"mimetype" if head.get(8..10) == Some(&[0, 0]) => {
			let size = u32::from_le_bytes(*head.get(18..)?.first_chunk()?) as usize;
			let body = head.get(30 + len + extra..)?.get(..size)?;
			let kind = FileType::from_mime(std::str::from_utf8(body).ok()?)?;
			matches!(kind, FileType::Epub | FileType::Odt | FileType::Odp | FileType::Ods)
				.then_some(kind)
		},
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn nul_bytes_mean_binary_except_in_utf16() {
		assert!(sniff_binary(b"ab\0cd"));
		assert!(!sniff_binary(b"plain text\n"));
		assert!(!sniff_binary(b"\xff\xfea\0b\0"));
		assert!(!sniff_binary(b"\xfe\xff\0a\0b"));
		let mut late = vec![b'a'; BINARY_HEAD_BYTES];
		late.push(0);
		assert!(!sniff_binary(&late));
		assert!(sniff_binary(b"%PDF-1.4\n<?xpacket?>"));
	}

	#[test]
	fn byte_evidence_wins_over_names_and_declared_types() {
		assert_eq!(
			FileType::detect("song.mp3".as_ref(), Some("video/mp4"), b"SQLite format 3\0rest"),
			Some(FileType::Sqlite)
		);
		assert_eq!(
			FileType::detect("photo.png".as_ref(), None, b"<?xml version='1.0'?><svg/>"),
			Some(FileType::Svg)
		);
		assert_eq!(
			FileType::detect("sample".as_ref(), Some("IMAGE/JPEG; q=1"), b""),
			Some(FileType::Jpeg)
		);
	}

	#[test]
	fn wrappers_refine_compatible_hints_only() {
		let zip = b"PK\x03\x04";
		assert_eq!(FileType::detect("memo.DOCX".as_ref(), None, zip), Some(FileType::Docx));
		assert_eq!(FileType::detect("song.mp3".as_ref(), None, zip), Some(FileType::Zip));
		assert_eq!(
			FileType::detect("figure.svgz".as_ref(), None, b"\x1f\x8b\x08"),
			Some(FileType::Svgz)
		);
	}

	#[test]
	fn extensionless_notebook_needs_top_level_cells_and_version() {
		assert_eq!(
			FileType::sniff(br#"{"cells":[],"metadata":{},"nbformat":4}"#),
			Some(FileType::Ipynb)
		);
		assert_eq!(FileType::sniff(br#"{"metadata":{"cells":[],"nbformat":4}}"#), None);
		assert_eq!(FileType::sniff(br#"{"cells":"text","nbformat":4}"#), None);
	}
}
