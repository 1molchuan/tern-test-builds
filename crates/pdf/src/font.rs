//! PDF font parser, character decoder, metrics provider, and vector glyph
//! outliner (ISO 32000-1 §9.6–§9.10).
//!
//! Supports `Type1`, `MMType1`, `TrueType`, `Type0` (`CIDFontType0` and
//! `CIDFontType2`), `Type3`, bare CFF (`FontFile3` `/Type1C` and
//! `/CIDFontType0C`, wrapped in a synthetic OpenType `OTTO` SFNT container for
//! `skrifa`), OpenType (`FontFile3` `/OpenType`), embedded PostScript Type 1
//! (`FontFile`), and all 14 Standard PDF fonts.
//!
//! ## Coordinate Convention for Outlines
//!
//! [`PdfFont::glyph_outline`] always returns outlines in **1-em PDF glyph
//! coordinates (y-up, `1.0` = 1 em)**:
//! - TrueType, OpenType, and synthetic-SFNT-wrapped CFF outlines from `skrifa`
//!   are divided by `units_per_em` with y-up preserved.
//! - PostScript Type 1 outlines are transformed by the font's `/FontMatrix`
//!   (typically `0.001`).
//! - Type 3 glyphs have no vector outline returned here (`None`) and are
//!   instead rendered via [`PdfFont::type3_char_proc`] and
//!   [`PdfFont::type3_resources`] scaled by [`PdfFont::font_matrix`].

use std::sync::Arc;

use parking_lot::RwLock;
use skrifa::{
	FontRef, GlyphId, GlyphId16, MetadataProvider,
	instance::{LocationRef, Size},
	outline::{DrawSettings, OutlinePen},
	raw::{
		FontData, FontRead, TableProvider,
		ps::cff::{
			charset::Charset, dict as cff_dict, encoding::Encoding as CffEncoding, index::Index,
			v1::Cff,
		},
		tables::cmap::PlatformId,
	},
};
use stencil_hash::HashMap;
use stencil_math::{Affine2, Vec2};
use stencil_path::{Path, PathBuilder};

use crate::{
	agl::glyph_name_to_unicode,
	cmap::CMap,
	encoding::FontEncoding,
	error::Result,
	object::{Dict, Object, Stream},
	ops::{FallbackFamily, FallbackFont},
	type1::Type1Font,
	xref::XRef,
};

/// A single decoded character produced by [`PdfFont::decode_string`].
#[derive(Clone, Debug)]
pub struct DecodedChar {
	/// Raw character code from the content stream.
	pub code:     u32,
	/// Decoded Unicode string (may be multi-char for ligatures, or empty if
	/// unmapped).
	pub unicode:  String,
	/// Horizontal advance width in em units (`1.0` = 1 em, i.e. PDF width /
	/// 1000).
	pub width_em: f32,
	/// Resolved glyph ID in the embedded font (`0` if unmapped, Type 1, Type 3,
	/// or non-embedded).
	pub glyph_id: u16,
	/// `true` when PDF word spacing (`Tw`) applies to this character
	/// (single-byte `0x20`).
	pub is_space: bool,
}

/// Classification of the PDF font dictionary `/Subtype`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontKind {
	Type1,
	TrueType,
	Type0,
	Type3,
}

/// Embedded font program backing vector outline extraction.
#[derive(Debug)]
enum EmbeddedFont {
	/// No embedded font program (relies on fallback font / Standard 14 metrics).
	None,
	/// TrueType, OpenType, or synthetic-SFNT-wrapped bare CFF bytes parsed by
	/// `skrifa`.
	Sfnt {
		data:            Arc<[u8]>,
		units_per_em:    f32,
		/// Whether this SFNT was synthesized around a bare CFF (`Type1C` /
		/// `CIDFontType0C`).
		is_bare_cff:     bool,
		/// Whether a bare CFF font is CID-keyed (has a ROS operator).
		cff_is_cid:      bool,
		/// Glyph name -> GID lookup built from `post` table or CFF charset.
		name_to_gid:     HashMap<Arc<str>, u16>,
		/// CFF built-in encoding: code (0..=255) -> GID (for non-CID bare CFF).
		cff_code_to_gid: Option<Box<[u16; 256]>>,
		/// CFF CID -> GID mapping (for CID-keyed bare CFF).
		cff_cid_to_gid:  HashMap<u16, u16>,
		/// Reverse GID -> Unicode char built from the SFNT Unicode cmap as a
		/// last-resort text-extraction fallback when `/ToUnicode` is absent.
		gid_to_unicode:  HashMap<u16, char>,
	},
	/// Embedded PostScript Type 1 font program (`/FontFile`).
	Type1(Arc<Type1Font>),
}

/// `/CIDToGIDMap` representation for `CIDFontType2` (and optionally
/// `CIDFontType0`).
#[derive(Debug)]
enum CidToGidMap {
	Identity,
	Table(Vec<u16>),
}

impl CidToGidMap {
	fn map(&self, cid: u32) -> u16 {
		match self {
			Self::Identity => cid.min(u32::from(u16::MAX)) as u16,
			Self::Table(tbl) => tbl.get(cid as usize).copied().unwrap_or(0),
		}
	}
}

/// Parsed width table for a PDF font.
#[derive(Debug)]
enum WidthTable {
	/// Simple font `/Widths` starting at `first_char`.
	Simple {
		first_char:    u8,
		widths:        Vec<f32>,
		missing_width: f32,
		std14:         Option<Std14Font>,
	},
	/// Type 0 / `CIDFont` `/DW` and `/W` width mappings.
	Composite {
		default_width: f32,
		singles:       HashMap<u32, f32>,
		ranges:        Vec<(u32, u32, f32)>,
	},
}

/// Identifier for the 14 Standard PDF fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Std14Font {
	Helvetica,
	HelveticaBold,
	HelveticaOblique,
	HelveticaBoldOblique,
	TimesRoman,
	TimesBold,
	TimesItalic,
	TimesBoldItalic,
	Courier,
	CourierBold,
	CourierOblique,
	CourierBoldOblique,
	Symbol,
	ZapfDingbats,
}

/// A parsed PDF font ready for string decoding, metric lookup, and cached
/// vector outlining.
#[derive(Debug)]
pub struct PdfFont {
	name:                  String,
	kind:                  FontKind,
	fallback:              FallbackFont,
	is_symbolic:           bool,
	has_explicit_encoding: bool,
	encoding:              FontEncoding,
	cmap:                  Option<CMap>,
	to_unicode:            Option<CMap>,
	utf16_encoding_hint:   bool,
	cid_to_gid:            CidToGidMap,
	widths:                WidthTable,
	font_matrix:           Affine2,
	ascent:                f32,
	descent:               f32,
	embedded:              EmbeddedFont,
	type3_char_procs:      HashMap<Arc<str>, Stream>,
	type3_resources:       Option<Dict>,
	outline_cache:         RwLock<HashMap<(u32, u16), Option<Path>>>,
}

impl PdfFont {
	/// Parses a PDF font dictionary (resolving `/FontDescriptor`,
	/// `/DescendantFonts`, `/Encoding`, `/ToUnicode`, `/CharProcs`, and embedded
	/// font streams via `xref`).
	pub fn parse(dict: &Dict, xref: &XRef) -> Result<Arc<Self>> {
		let subtype = dict.get_name("Subtype").unwrap_or("Type1");
		let kind = match subtype {
			"TrueType" => FontKind::TrueType,
			"Type0" => FontKind::Type0,
			"Type3" => FontKind::Type3,
			_ => FontKind::Type1,
		};

		let base_font = dict
			.get("BaseFont")
			.and_then(|o| xref.resolve(o).ok())
			.and_then(|o| o.as_name().map(str::to_owned))
			.or_else(|| {
				dict
					.get("Name")
					.and_then(|o| xref.resolve(o).ok())
					.and_then(|o| o.as_name().map(str::to_owned))
			})
			.unwrap_or_default();

		// Parse optional /ToUnicode CMap stream.
		let to_unicode = dict.get("ToUnicode").and_then(|obj| {
			let obj_ref = obj.as_ref();
			let resolved = xref.resolve(obj).ok()?;
			let stream = resolved.as_stream()?;
			let bytes = xref.resolve_stream_bytes(stream, obj_ref).ok()?;
			Some(CMap::parse(&bytes))
		});

		// For Type 0 fonts, resolve the descendant CIDFont dictionary.
		let descendant_dict = if kind == FontKind::Type0 {
			dict
				.get("DescendantFonts")
				.and_then(|o| xref.resolve_array(o).ok().flatten())
				.and_then(|arr| arr.into_iter().next())
				.and_then(|first| xref.resolve_dict(&first).ok().flatten())
		} else {
			None
		};

		// Resolve /FontDescriptor from descendant CIDFont (for Type0) or the font
		// dict itself.
		let descriptor = descendant_dict
			.as_ref()
			.and_then(|d| d.get("FontDescriptor"))
			.or_else(|| dict.get("FontDescriptor"))
			.and_then(|o| xref.resolve_dict(o).ok().flatten());

		let flags = descriptor
			.as_ref()
			.and_then(|d| d.get_i64("Flags"))
			.unwrap_or(0) as u32;
		let italic_angle = descriptor
			.as_ref()
			.and_then(|d| d.get_f32("ItalicAngle"))
			.unwrap_or(0.0);
		let font_weight = descriptor
			.as_ref()
			.and_then(|d| d.get_f32("FontWeight"))
			.unwrap_or(400.0);

		let std14 = match_std14(&base_font);
		let is_symbolic =
			(flags & 4 != 0) || matches!(std14, Some(Std14Font::Symbol | Std14Font::ZapfDingbats));

		let fallback = classify_fallback(&base_font, flags, italic_angle, font_weight);

		// Parse /Encoding (simple fonts vs Type0 CMap).
		let mut cmap = None;
		let mut utf16_encoding_hint = false;
		let mut has_explicit_encoding = false;
		let encoding = if kind == FontKind::Type0 {
			if let Some(enc_obj) = dict.get("Encoding") {
				let obj_ref = enc_obj.as_ref();
				if let Ok(resolved) = xref.resolve(enc_obj) {
					if let Some(name) = resolved.as_name() {
						if name.contains("UTF16") || name.contains("UCS2") {
							utf16_encoding_hint = true;
						}
						cmap = Some(if name.ends_with("-V") || name == "Identity-V" {
							CMap::identity_v()
						} else {
							CMap::identity_h()
						});
					} else if let Some(stream) = resolved.as_stream()
						&& let Ok(bytes) = xref.resolve_stream_bytes(stream, obj_ref)
					{
						cmap = Some(CMap::parse(&bytes));
					}
				}
			}
			if cmap.is_none() {
				cmap = Some(CMap::identity_h());
			}
			FontEncoding::Standard
		} else if let Some(enc_obj) = dict.get("Encoding") {
			has_explicit_encoding = true;
			FontEncoding::from_obj(enc_obj, xref)
		} else {
			match std14 {
				Some(Std14Font::Symbol) => FontEncoding::Symbol,
				Some(Std14Font::ZapfDingbats) => FontEncoding::ZapfDingbats,
				_ if kind == FontKind::TrueType && !is_symbolic => FontEncoding::WinAnsi,
				_ => FontEncoding::Standard,
			}
		};

		// Parse /CIDToGIDMap for Type 0 descendant CIDFonts.
		let cid_to_gid = descendant_dict
			.as_ref()
			.and_then(|d| d.get("CIDToGIDMap"))
			.and_then(|obj| {
				let obj_ref = obj.as_ref();
				let resolved = xref.resolve(obj).ok()?;
				if resolved.as_name() == Some("Identity") {
					return Some(CidToGidMap::Identity);
				}
				let stream = resolved.as_stream()?;
				let bytes = xref.resolve_stream_bytes(stream, obj_ref).ok()?;
				let table: Vec<u16> = bytes
					.as_chunks::<2>()
					.0
					.iter()
					.map(|c| u16::from_be_bytes([c[0], c[1]]))
					.collect();
				Some(CidToGidMap::Table(table))
			})
			.unwrap_or(CidToGidMap::Identity);

		// Parse embedded font stream (/FontFile, /FontFile2, /FontFile3).
		let embedded = if let Some(desc) = descriptor.as_ref() {
			load_embedded_font(desc, xref)
		} else {
			EmbeddedFont::None
		};

		// Parse /FontMatrix (Type 3 uses its own matrix; Type 1 uses embedded
		// matrix if present).
		let default_matrix = Affine2::from_cols_array(&[0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
		let font_matrix = if kind == FontKind::Type3 {
			dict
				.get("FontMatrix")
				.and_then(|o| xref.resolve(o).ok())
				.and_then(|o| crate::object::object_to_matrix(&o))
				.unwrap_or(default_matrix)
		} else if let EmbeddedFont::Type1(ref t1) = embedded {
			t1.font_matrix()
		} else {
			default_matrix
		};

		// Parse width tables.
		let missing_width = descriptor
			.as_ref()
			.and_then(|d| d.get_f32("MissingWidth"))
			.unwrap_or(0.0);

		let widths = if kind == FontKind::Type0 {
			parse_cid_widths(descendant_dict.as_ref(), xref)
		} else {
			let first_char = dict
				.get("FirstChar")
				.and_then(|o| xref.resolve(o).ok())
				.and_then(|o| o.as_i64())
				.unwrap_or(0)
				.clamp(0, 255) as u8;
			let w_vec = dict
				.get("Widths")
				.and_then(|o| xref.resolve_array(o).ok().flatten())
				.map_or_default(|arr| {
					arr.iter()
						.map(|o| {
							xref
								.resolve(o)
								.ok()
								.and_then(|r| r.as_f32())
								.unwrap_or(missing_width)
						})
						.collect()
				});
			WidthTable::Simple { first_char, widths: w_vec, missing_width, std14 }
		};

		// Compute ascent & descent in em units.
		let (ascent, descent) = compute_vertical_metrics(descriptor.as_ref(), &embedded, std14);

		// Parse Type 3 /CharProcs and /Resources.
		let mut type3_char_procs = HashMap::default();
		let mut type3_resources = None;
		if kind == FontKind::Type3 {
			if let Some(cp_obj) = dict.get("CharProcs")
				&& let Ok(Some(cp_dict)) = xref.resolve_dict(cp_obj)
			{
				for (glyph_name, proc_obj) in cp_dict.iter() {
					let obj_ref = proc_obj.as_ref();
					if let Ok(resolved) = xref.resolve(proc_obj)
						&& let Some(stream) = resolved.as_stream()
					{
						// Store decoded stream bytes so interpreter can execute
						// directly.
						let decoded = xref
							.resolve_stream_bytes(stream, obj_ref)
							.unwrap_or_else(|_| stream.raw_bytes().to_vec());
						type3_char_procs.insert(
							Arc::from(glyph_name),
							Stream::from_bytes(stream.dict.clone(), decoded),
						);
					}
				}
			}
			if let Some(res_obj) = dict.get("Resources") {
				type3_resources = xref.resolve_dict(res_obj).ok().flatten();
			}
		}

		Ok(Arc::new(Self {
			name: base_font,
			kind,
			fallback,
			is_symbolic,
			has_explicit_encoding,
			encoding,
			cmap,
			to_unicode,
			utf16_encoding_hint,
			cid_to_gid,
			widths,
			font_matrix,
			ascent,
			descent,
			embedded,
			type3_char_procs,
			type3_resources,
			outline_cache: RwLock::new(HashMap::default()),
		}))
	}

	/// Returns the font's `/BaseFont` (or `/Name`) string.
	pub fn name(&self) -> &str {
		&self.name
	}

	/// Returns the classified fallback family/style used when no embedded
	/// outline is available.
	pub const fn fallback(&self) -> FallbackFont {
		self.fallback
	}

	/// Returns `true` if this font uses vertical writing mode (`/WMode 1`).
	pub fn is_vertical(&self) -> bool {
		self.cmap.as_ref().is_some_and(CMap::is_vertical)
	}

	/// Returns `true` if this is a PDF Type 3 font whose glyphs are drawn via
	/// content-stream procedures.
	pub fn is_type3(&self) -> bool {
		self.kind == FontKind::Type3
	}

	/// Returns the font matrix mapping glyph space to 1-em text space (typically
	/// `0.001` scale).
	pub const fn font_matrix(&self) -> Affine2 {
		self.font_matrix
	}

	/// Returns the font's typographic ascent in em units (positive, typically
	/// `~0.75..0.90`).
	pub const fn ascent(&self) -> f32 {
		self.ascent
	}

	/// Returns the font's typographic descent in em units (negative, typically
	/// `~-0.25`).
	pub const fn descent(&self) -> f32 {
		self.descent
	}

	/// Decodes a raw PDF content-stream string into positioned character codes,
	/// Unicode text, em-space advance widths, and resolved embedded glyph IDs.
	pub fn decode_string(&self, bytes: &[u8]) -> Vec<DecodedChar> {
		if self.kind == FontKind::Type0 {
			self.decode_type0_string(bytes)
		} else {
			self.decode_simple_string(bytes)
		}
	}

	/// Extracts (and caches) the vector outline for `(code, glyph_id)` in **1-em
	/// PDF glyph space (y-up, `1.0` = 1 em)**.
	///
	/// Returns `None` for non-embedded fonts, Type 3 fonts, or empty/whitespace
	/// glyphs.
	pub fn glyph_outline(&self, code: u32, glyph_id: u16) -> Option<Path> {
		if matches!(self.embedded, EmbeddedFont::None) || self.kind == FontKind::Type3 {
			return None;
		}
		if let Some(cached) = self.outline_cache.read().get(&(code, glyph_id)) {
			return cached.clone();
		}
		let outline = self.extract_outline_uncached(code, glyph_id);
		self
			.outline_cache
			.write()
			.insert((code, glyph_id), outline.clone());
		outline
	}

	/// Returns the decoded character procedure stream for `code` in a Type 3
	/// font.
	pub fn type3_char_proc(&self, code: u32) -> Option<&Stream> {
		if self.kind != FontKind::Type3 || code > 255 {
			return None;
		}
		let name = self.encoding.glyph_name(code as u8)?;
		self.type3_char_procs.get(name)
	}

	/// Returns the optional `/Resources` dictionary attached to a Type 3 font.
	pub const fn type3_resources(&self) -> Option<&Dict> {
		self.type3_resources.as_ref()
	}

	/// Decodes a string for simple fonts (`Type1`, `TrueType`, `Type3`).
	fn decode_simple_string(&self, bytes: &[u8]) -> Vec<DecodedChar> {
		let mut out = Vec::with_capacity(bytes.len());
		for &b in bytes {
			let code = u32::from(b);
			let glyph_name = self.simple_glyph_name(b);
			let glyph_id = self.resolve_simple_gid(b, glyph_name);
			let unicode = self.simple_to_unicode(b, glyph_name, glyph_id);
			let width_em = self.simple_width_em(b, glyph_name, glyph_id);
			out.push(DecodedChar { code, unicode, width_em, glyph_id, is_space: b == 0x20 });
		}
		out
	}

	/// Decodes a string for composite `Type0` fonts.
	fn decode_type0_string(&self, bytes: &[u8]) -> Vec<DecodedChar> {
		let codes = if let Some(ref cmap) = self.cmap {
			cmap.decode_codes(bytes)
		} else {
			bytes.iter().map(|&b| (u32::from(b), 1)).collect()
		};

		let mut out = Vec::with_capacity(codes.len());
		for (code, byte_len) in codes {
			let cid = self
				.cmap
				.as_ref()
				.and_then(|c| c.lookup_cid(code))
				.unwrap_or(code);
			let glyph_id = self.resolve_cid_gid(cid);
			let unicode = self.type0_to_unicode(code, glyph_id);
			let width_em = self.cid_width_em(cid, glyph_id);
			out.push(DecodedChar {
				code,
				unicode,
				width_em,
				glyph_id,
				is_space: code == 0x20 && byte_len == 1,
			});
		}
		out
	}

	/// Resolves the PostScript glyph name for a simple-font byte `code`.
	fn simple_glyph_name(&self, code: u8) -> Option<&str> {
		if self.has_explicit_encoding
			&& let Some(name) = self.encoding.glyph_name(code)
		{
			return Some(name);
		}
		if let EmbeddedFont::Type1(ref t1) = self.embedded
			&& let Some(name) = t1.glyph_name_for_code(code)
		{
			return Some(name);
		}
		self.encoding.glyph_name(code)
	}

	/// Maps a simple-font byte `code` to Unicode.
	fn simple_to_unicode(&self, code: u8, glyph_name: Option<&str>, glyph_id: u16) -> String {
		if let Some(ref tu) = self.to_unicode
			&& let Some(s) = tu.lookup_unicode(u32::from(code))
		{
			return s.to_owned();
		}
		if self.has_explicit_encoding
			&& let Some(s) = self.encoding.to_unicode(code)
		{
			return s;
		}
		if let Some(name) = glyph_name
			&& let Some(s) = glyph_name_to_unicode(name)
		{
			return s;
		}
		if !self.has_explicit_encoding
			&& let Some(s) = self.encoding.to_unicode(code)
		{
			return s;
		}
		if let EmbeddedFont::Sfnt { ref gid_to_unicode, .. } = self.embedded
			&& glyph_id != 0
			&& let Some(&ch) = gid_to_unicode.get(&glyph_id)
		{
			return ch.to_string();
		}
		if (0x20..=0x7e).contains(&code) {
			(code as char).to_string()
		} else {
			String::new()
		}
	}

	/// Maps a composite `Type0` character code to Unicode.
	fn type0_to_unicode(&self, code: u32, glyph_id: u16) -> String {
		if let Some(ref tu) = self.to_unicode
			&& let Some(s) = tu.lookup_unicode(code)
		{
			return s.to_owned();
		}
		if self.utf16_encoding_hint
			&& let Some(ch) = char::from_u32(code)
		{
			return ch.to_string();
		}
		if let EmbeddedFont::Sfnt { ref gid_to_unicode, .. } = self.embedded
			&& glyph_id != 0
			&& let Some(&ch) = gid_to_unicode.get(&glyph_id)
		{
			return ch.to_string();
		}
		String::new()
	}

	/// Resolves a simple-font byte `code` to a glyph ID in an embedded SFNT/CFF
	/// font per ISO 32000-1 §9.6.6.4.
	fn resolve_simple_gid(&self, code: u8, glyph_name: Option<&str>) -> u16 {
		let EmbeddedFont::Sfnt {
			ref data, is_bare_cff, ref name_to_gid, ref cff_code_to_gid, ..
		} = self.embedded
		else {
			return 0;
		};

		// Bare CFF (Type1C): prefer glyph name lookup (respecting PDF /Encoding &
		// /Differences), then built-in CFF encoding.
		if is_bare_cff {
			if self.has_explicit_encoding
				&& let Some(name) = glyph_name
				&& let Some(&gid) = name_to_gid.get(name)
			{
				return gid;
			}
			if let Some(table) = cff_code_to_gid {
				let gid = table[code as usize];
				if gid != 0 {
					return gid;
				}
			}
			if let Some(name) = glyph_name
				&& let Some(&gid) = name_to_gid.get(name)
			{
				return gid;
			}
			return 0;
		}

		// TrueType / OpenType SFNT: follow ISO 32000-1 §9.6.6.4 cmap resolution
		// order.
		let Ok(font) = FontRef::new(data) else {
			return 0;
		};

		let lookup_unicode_cmap = |ch: char| -> Option<u16> {
			let cmap = font.cmap().ok()?;
			for rec in cmap.encoding_records() {
				let is_unicode = (rec.platform_id() == PlatformId::Windows
					&& (rec.encoding_id() == 1 || rec.encoding_id() == 10))
					|| rec.platform_id() == PlatformId::Unicode;
				if is_unicode
					&& let Ok(sub) = rec.subtable(cmap.offset_data())
					&& let Some(gid) = sub.map_codepoint(ch)
				{
					let id = gid.to_u32();
					if id != 0 && u16::try_from(id).is_ok() {
						return Some(id as u16);
					}
				}
			}
			None
		};

		let lookup_symbol_cmap = |c: u8| -> Option<u16> {
			let cmap = font.cmap().ok()?;
			for rec in cmap.encoding_records() {
				if rec.platform_id() == PlatformId::Windows
					&& rec.encoding_id() == 0
					&& let Ok(sub) = rec.subtable(cmap.offset_data())
				{
					// ISO 32000-1 §9.6.6.4: try 0xF000|c, 0x0000|c, 0xF100|c,
					// 0xF200|c.
					for prefix in [0xf000u32, 0x0000u32, 0xf100u32, 0xf200u32] {
						if let Some(gid) = sub.map_codepoint(prefix | u32::from(c)) {
							let id = gid.to_u32();
							if id != 0 && u16::try_from(id).is_ok() {
								return Some(id as u16);
							}
						}
					}
				}
			}
			None
		};

		let lookup_mac_roman_cmap = |mac_code: u8| -> Option<u16> {
			let cmap = font.cmap().ok()?;
			for rec in cmap.encoding_records() {
				if rec.platform_id() == PlatformId::Macintosh
					&& rec.encoding_id() == 0
					&& let Ok(sub) = rec.subtable(cmap.offset_data())
					&& let Some(gid) = sub.map_codepoint(u32::from(mac_code))
				{
					let id = gid.to_u32();
					if id != 0 && u16::try_from(id).is_ok() {
						return Some(id as u16);
					}
				}
			}
			None
		};

		if self.is_symbolic && !self.has_explicit_encoding {
			if let Some(gid) = lookup_symbol_cmap(code) {
				return gid;
			}
			if let Some(gid) = lookup_mac_roman_cmap(code) {
				return gid;
			}
		}

		// Non-symbolic (or explicit encoding): glyph name -> Unicode -> Windows
		// Unicode cmap.
		if let Some(name) = glyph_name {
			if let Some(uni) = glyph_name_to_unicode(name)
				&& let Some(ch) = uni.chars().next()
			{
				if let Some(gid) = lookup_unicode_cmap(ch) {
					return gid;
				}
				// Common PDF quirk: nbspace (U+00A0) maps to space (U+0020) when
				// missing.
				if ch == '\u{00A0}'
					&& let Some(gid) = lookup_unicode_cmap(' ')
				{
					return gid;
				}
			}
			// Try Mac Roman cmap via glyph name reverse lookup.
			if let Some(mac_code) = glyph_name_to_mac_roman(name)
				&& let Some(gid) = lookup_mac_roman_cmap(mac_code)
			{
				return gid;
			}
			// Try `post` table glyph name lookup.
			if let Some(&gid) = name_to_gid.get(name) {
				return gid;
			}
		}

		// Fallbacks for symbolic/subset TrueType fonts with missing /Flags or
		// /Encoding.
		if let Some(gid) = lookup_symbol_cmap(code) {
			return gid;
		}
		if let Some(gid) = lookup_mac_roman_cmap(code) {
			return gid;
		}
		if let Some(ref tu) = self.to_unicode
			&& let Some(s) = tu.lookup_unicode(u32::from(code))
			&& let Some(ch) = s.chars().next()
			&& let Some(gid) = lookup_unicode_cmap(ch)
		{
			return gid;
		}
		if let Some(gid) = font.charmap().map(u32::from(code)) {
			let id = gid.to_u32();
			if u16::try_from(id).is_ok() {
				return id as u16;
			}
		}
		0
	}

	/// Resolves a CID to a glyph ID for Type 0 composite fonts.
	fn resolve_cid_gid(&self, cid: u32) -> u16 {
		match (&self.cid_to_gid, &self.embedded) {
			(CidToGidMap::Table(_), _) => self.cid_to_gid.map(cid),
			(CidToGidMap::Identity, EmbeddedFont::Sfnt { cff_is_cid: true, cff_cid_to_gid, .. }) => {
				if u16::try_from(cid).is_ok()
					&& let Some(&gid) = cff_cid_to_gid.get(&(cid as u16))
				{
					return gid;
				}
				cid.min(u32::from(u16::MAX)) as u16
			},
			_ => self.cid_to_gid.map(cid),
		}
	}

	/// Computes horizontal advance width in em units for a simple-font
	/// character.
	fn simple_width_em(&self, code: u8, glyph_name: Option<&str>, glyph_id: u16) -> f32 {
		let WidthTable::Simple { first_char, ref widths, missing_width, std14 } = self.widths else {
			return 0.5;
		};

		let raw_w = if code >= first_char && usize::from(code - first_char) < widths.len() {
			Some(widths[usize::from(code - first_char)])
		} else if let Some(s14) = std14 {
			Some(std14_glyph_width(s14, glyph_name, code))
		} else if let Some(hmtx_em) = self.embedded_advance_em(glyph_id) {
			return hmtx_em;
		} else if missing_width > 0.0 {
			Some(missing_width)
		} else {
			None
		};

		let Some(w) = raw_w else {
			return if self.fallback.family == FallbackFamily::Mono {
				0.6
			} else {
				0.5
			};
		};

		if self.kind == FontKind::Type3 {
			self.font_matrix.transform_vector2(Vec2::new(w, 0.0)).x
		} else {
			w / 1000.0
		}
	}

	/// Computes horizontal advance width in em units for a composite `CIDFont`
	/// character.
	fn cid_width_em(&self, cid: u32, glyph_id: u16) -> f32 {
		let WidthTable::Composite { default_width, ref singles, ref ranges } = self.widths else {
			return 1.0;
		};
		if let Some(&w) = singles.get(&cid) {
			return w / 1000.0;
		}
		for &(lo, hi, w) in ranges {
			if cid >= lo && cid <= hi {
				return w / 1000.0;
			}
		}
		if default_width > 0.0 {
			return default_width / 1000.0;
		}
		self.embedded_advance_em(glyph_id).unwrap_or(1.0)
	}

	/// Reads the unscaled advance width from an embedded SFNT font (ignoring
	/// synthetic CFF `hmtx`).
	fn embedded_advance_em(&self, glyph_id: u16) -> Option<f32> {
		let EmbeddedFont::Sfnt { ref data, units_per_em, is_bare_cff: false, .. } = self.embedded
		else {
			return None;
		};
		if glyph_id == 0 || units_per_em <= 0.0 {
			return None;
		}
		let font = FontRef::new(data).ok()?;
		let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::default());
		let adv = metrics.advance_width(GlyphId::from(glyph_id))?;
		Some(adv / units_per_em)
	}

	/// Extracts an uncached glyph outline in **1-em PDF glyph space (y-up, `1.0`
	/// = 1 em)**.
	fn extract_outline_uncached(&self, code: u32, glyph_id: u16) -> Option<Path> {
		match &self.embedded {
			EmbeddedFont::None => None,
			EmbeddedFont::Sfnt { data, units_per_em, .. } => {
				if glyph_id == 0 || *units_per_em <= 0.0 {
					return None;
				}
				let font = FontRef::new(data).ok()?;
				let outline = font.outline_glyphs().get(GlyphId::from(glyph_id))?;
				let inv_upem = 1.0 / *units_per_em;
				let mut pen = EmOutlinePen { builder: PathBuilder::default(), scale: inv_upem };
				outline
					.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut pen)
					.ok()?;
				pen.builder.finish()
			},
			EmbeddedFont::Type1(t1) => {
				let raw = if code <= 255 {
					let b = code as u8;
					self
						.simple_glyph_name(b)
						.and_then(|name| t1.glyph_outline(name))
						.or_else(|| t1.glyph_outline_by_code(b))
				} else {
					None
				}?;
				let fm = t1.font_matrix();
				raw.transformed(&fm)
			},
		}
	}
}

/// `skrifa::outline::OutlinePen` adapter scaling unscaled font units into 1-em
/// PDF y-up space.
struct EmOutlinePen {
	builder: PathBuilder,
	scale:   f32,
}

impl OutlinePen for EmOutlinePen {
	fn move_to(&mut self, x: f32, y: f32) {
		self
			.builder
			.move_to(Vec2::new(x * self.scale, y * self.scale));
	}

	fn line_to(&mut self, x: f32, y: f32) {
		self
			.builder
			.line_to(Vec2::new(x * self.scale, y * self.scale));
	}

	fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
		self.builder.quad_to(
			Vec2::new(cx * self.scale, cy * self.scale),
			Vec2::new(x * self.scale, y * self.scale),
		);
	}

	fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
		self.builder.cubic_to(
			Vec2::new(ax * self.scale, ay * self.scale),
			Vec2::new(bx * self.scale, by * self.scale),
			Vec2::new(x * self.scale, y * self.scale),
		);
	}

	fn close(&mut self) {
		self.builder.close();
	}
}

/// Loads an embedded font program from `/FontDescriptor`'s `/FontFile`,
/// `/FontFile2`, or `/FontFile3`.
fn load_embedded_font(descriptor: &Dict, xref: &XRef) -> EmbeddedFont {
	// 1. TrueType (/FontFile2).
	if let Some(obj) = descriptor.get("FontFile2")
		&& let Some(bytes) = resolve_stream_obj(obj, xref)
		&& let Some(sfnt) = build_sfnt_embedded(bytes, false)
	{
		return sfnt;
	}

	// 2. CFF or OpenType (/FontFile3).
	if let Some(obj) = descriptor.get("FontFile3") {
		let obj_ref = obj.as_ref();
		if let Ok(resolved) = xref.resolve(obj)
			&& let Some(stream) = resolved.as_stream()
			&& let Ok(bytes) = xref.resolve_stream_bytes(stream, obj_ref)
		{
			let sub = stream.dict.get_name("Subtype").unwrap_or("");
			let looks_sfnt = bytes.len() >= 12
				&& (bytes.starts_with(b"OTTO")
					|| bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
					|| bytes.starts_with(b"true")
					|| bytes.starts_with(b"ttcf"));

			if sub == "OpenType" || looks_sfnt {
				if let Some(sfnt) = build_sfnt_embedded(bytes, false) {
					return sfnt;
				}
			} else if let Some(sfnt) = build_sfnt_embedded(bytes, true) {
				return sfnt;
			}
		}
	}

	// 3. Type 1 (/FontFile).
	if let Some(obj) = descriptor.get("FontFile")
		&& let Some(bytes) = resolve_stream_obj(obj, xref)
		&& let Some(t1) = Type1Font::parse(&bytes)
	{
		return EmbeddedFont::Type1(Arc::new(t1));
	}

	EmbeddedFont::None
}

fn resolve_stream_obj(obj: &Object, xref: &XRef) -> Option<Vec<u8>> {
	let obj_ref = obj.as_ref();
	let resolved = xref.resolve(obj).ok()?;
	let stream = resolved.as_stream()?;
	xref.resolve_stream_bytes(stream, obj_ref).ok()
}

/// Builds an [`EmbeddedFont::Sfnt`] from TrueType/OpenType bytes or bare CFF
/// bytes.
fn build_sfnt_embedded(raw_bytes: Vec<u8>, is_bare_cff: bool) -> Option<EmbeddedFont> {
	let mut cff_is_cid = false;
	let mut name_to_gid: HashMap<Arc<str>, u16> = HashMap::default();
	let mut cff_code_to_gid: Option<Box<[u16; 256]>> = None;
	let mut cff_cid_to_gid: HashMap<u16, u16> = HashMap::default();
	let mut gid_to_unicode: HashMap<u16, char> = HashMap::default();

	let sfnt_bytes: Arc<[u8]> = if is_bare_cff {
		let info = inspect_bare_cff(&raw_bytes);
		cff_is_cid = info.is_cid;
		name_to_gid = info.name_to_gid;
		cff_code_to_gid = info.code_to_gid;
		cff_cid_to_gid = info.cid_to_gid;
		Arc::from(wrap_cff_in_sfnt(&raw_bytes, info.num_glyphs))
	} else {
		Arc::from(raw_bytes)
	};

	let font = FontRef::new(&sfnt_bytes).ok()?;
	let units_per_em = font
		.head()
		.ok()
		.map_or(1000.0, |h| f32::from(h.units_per_em()));

	if !is_bare_cff {
		// Extract `post` table glyph names for non-CFF TrueType/OpenType fonts.
		if let Ok(post) = font.post() {
			let num_glyphs = font.maxp().map_or(0, |m| m.num_glyphs());
			for gid in 0..num_glyphs {
				if let Some(name) = post.glyph_name(GlyphId16::new(gid))
					&& !name.is_empty()
				{
					name_to_gid.entry(Arc::from(name)).or_insert(gid);
				}
			}
		}

		// Also inspect an embedded OpenType `CFF ` table if present and `post`
		// had no names.
		if name_to_gid.is_empty()
			&& let Ok(cff) = font.cff()
		{
			let info = inspect_bare_cff(cff.offset_data().as_bytes());
			cff_is_cid = info.is_cid;
			name_to_gid = info.name_to_gid;
			cff_code_to_gid = info.code_to_gid;
			cff_cid_to_gid = info.cid_to_gid;
		}

		// Build reverse GID -> Unicode lookup from the font's Unicode cmap.
		for (cp, gid) in font.charmap().mappings() {
			let g = gid.to_u32();
			if g != 0
				&& u16::try_from(g).is_ok()
				&& let Some(ch) = char::from_u32(cp)
			{
				gid_to_unicode.entry(g as u16).or_insert(ch);
			}
		}
	}

	Some(EmbeddedFont::Sfnt {
		data: sfnt_bytes,
		units_per_em: if units_per_em > 0.0 {
			units_per_em
		} else {
			1000.0
		},
		is_bare_cff,
		cff_is_cid,
		name_to_gid,
		cff_code_to_gid,
		cff_cid_to_gid,
		gid_to_unicode,
	})
}

/// Extracted metadata from a bare CFF v1 table.
struct CffInfo {
	num_glyphs:  u16,
	is_cid:      bool,
	name_to_gid: HashMap<Arc<str>, u16>,
	code_to_gid: Option<Box<[u16; 256]>>,
	cid_to_gid:  HashMap<u16, u16>,
}

/// Inspects a bare CFF v1 byte slice to extract glyph count, CID status,
/// charset, and encoding.
fn inspect_bare_cff(cff_bytes: &[u8]) -> CffInfo {
	let mut info = CffInfo {
		num_glyphs:  1,
		is_cid:      false,
		name_to_gid: HashMap::default(),
		code_to_gid: None,
		cid_to_gid:  HashMap::default(),
	};

	let Ok(cff) = Cff::read(FontData::new(cff_bytes)) else {
		return info;
	};
	let Ok(top_dict) = cff.top_dicts().get(0) else {
		return info;
	};

	let offset_data = cff.offset_data();
	let mut charset_offset: usize = 0;
	let mut encoding_offset: usize = 0;
	let mut num_glyphs: u32 = 1;

	for entry in cff_dict::entries(top_dict, None) {
		match entry {
			Ok(cff_dict::Entry::CharstringsOffset(off)) => {
				if let Some(slice) = cff_bytes.get(off..)
					&& let Ok(idx) = Index::new(slice, false)
				{
					num_glyphs = idx.count().max(1);
				}
			},
			Ok(cff_dict::Entry::Charset(off)) => {
				charset_offset = off;
			},
			Ok(cff_dict::Entry::Encoding(off)) => {
				encoding_offset = off;
			},
			Ok(cff_dict::Entry::Ros { .. }) => {
				info.is_cid = true;
			},
			_ => {},
		}
	}

	info.num_glyphs = num_glyphs.min(u32::from(u16::MAX)) as u16;

	if let Ok(charset) = Charset::new(offset_data, charset_offset, num_glyphs) {
		if info.is_cid {
			// In CID-keyed CFF fonts, charset maps GID -> CID (stored in the Sid
			// field).
			for (gid, sid) in charset.iter() {
				let g = gid.to_u32();
				if u16::try_from(g).is_ok() {
					info.cid_to_gid.insert(sid.to_u16(), g as u16);
				}
			}
		} else {
			for (gid, sid) in charset.iter() {
				let g = gid.to_u32();
				if u16::try_from(g).is_ok()
					&& let Some(bytes) = cff.string(sid)
					&& let Ok(name) = std::str::from_utf8(bytes)
				{
					info.name_to_gid.insert(Arc::from(name), g as u16);
				}
			}
			if let Ok(enc) = CffEncoding::new(cff_bytes, encoding_offset) {
				let mut table = Box::new([0u16; 256]);
				for code in 0..=255u8 {
					if let Some(gid) = enc.map(&charset, code) {
						let g = gid.to_u32();
						if u16::try_from(g).is_ok() {
							table[code as usize] = g as u16;
						}
					}
				}
				info.code_to_gid = Some(table);
			}
		}
	}

	// Ensure `.notdef` (GID 0) is always mapped for CID 0.
	if info.is_cid {
		info.cid_to_gid.entry(0).or_insert(0);
	}

	info
}

/// Wraps a bare CFF (`Type1C` / `CIDFontType0C`) table in a minimal valid
/// OpenType `OTTO` SFNT container (`CFF `, `head`, `hhea`, `hmtx`, `maxp`) so
/// `skrifa::FontRef` can parse and outline its charstrings natively.
pub(crate) fn wrap_cff_in_sfnt(cff_bytes: &[u8], num_glyphs: u16) -> Vec<u8> {
	let num_glyphs = num_glyphs.max(1);

	// 1. `head` table (54 bytes).
	let mut head = vec![0u8; 54];
	head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // version 1.0
	head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // fontRevision 1.0
	head[12..16].copy_from_slice(&0x5f0f_3cf5u32.to_be_bytes()); // magicNumber
	head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm = 1000
	head[36..38].copy_from_slice(&(-1000i16).to_be_bytes()); // xMin
	head[38..40].copy_from_slice(&(-1000i16).to_be_bytes()); // yMin
	head[40..42].copy_from_slice(&2000i16.to_be_bytes()); // xMax
	head[42..44].copy_from_slice(&2000i16.to_be_bytes()); // yMax
	head[46..48].copy_from_slice(&8u16.to_be_bytes()); // lowestRecPPEM
	head[48..50].copy_from_slice(&2i16.to_be_bytes()); // fontDirectionHint

	// 2. `hhea` table (36 bytes).
	let mut hhea = vec![0u8; 36];
	hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // version 1.0
	hhea[4..6].copy_from_slice(&800i16.to_be_bytes()); // ascender
	hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes()); // descender
	hhea[10..12].copy_from_slice(&1000u16.to_be_bytes()); // advanceWidthMax
	hhea[34..36].copy_from_slice(&1u16.to_be_bytes()); // numberOfHMetrics = 1

	// 3. `hmtx` table: 1 longHorMetric (4 bytes) + (num_glyphs - 1) i16
	//    leftSideBearings.
	let hmtx_len = 4 + 2 * usize::from(num_glyphs.saturating_sub(1));
	let mut hmtx = vec![0u8; hmtx_len];
	hmtx[0..2].copy_from_slice(&1000u16.to_be_bytes()); // default advance = 1000

	// 4. `maxp` table (version 0.5 for CFF, 6 bytes).
	let mut maxp = vec![0u8; 6];
	maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes()); // version 0.5
	maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());

	// Tables MUST be sorted by 4-byte tag in ascending ASCII order:
	// "CFF ", "head", "hhea", "hmtx", "maxp".
	let tables: [(&[u8; 4], &[u8]); 5] = [
		(b"CFF ", cff_bytes),
		(b"head", &head),
		(b"hhea", &hhea),
		(b"hmtx", &hmtx),
		(b"maxp", &maxp),
	];

	let num_tables = tables.len() as u16;
	let header_size = 12 + usize::from(num_tables) * 16;
	let mut total_size = header_size;
	for &(_, data) in &tables {
		total_size += (data.len() + 3) & !3;
	}

	let mut out = Vec::with_capacity(total_size);
	// Offset table (12 bytes): sfntVersion = "OTTO".
	out.extend_from_slice(b"OTTO");
	out.extend_from_slice(&num_tables.to_be_bytes());
	// For 5 tables: largest power of 2 <= 5 is 4 -> searchRange = 64,
	// entrySelector = 2, rangeShift = 16.
	let max_pow2 = num_tables.next_power_of_two() >> usize::from(!num_tables.is_power_of_two());
	let search_range = max_pow2 * 16;
	let entry_selector = max_pow2.trailing_zeros() as u16;
	let range_shift = num_tables * 16 - search_range;
	out.extend_from_slice(&search_range.to_be_bytes());
	out.extend_from_slice(&entry_selector.to_be_bytes());
	out.extend_from_slice(&range_shift.to_be_bytes());

	// Table directory records (16 bytes each).
	let mut offset = header_size as u32;
	let mut head_offset = 0usize;
	for &(tag, data) in &tables {
		let checksum = sfnt_checksum(data);
		if tag == b"head" {
			head_offset = offset as usize;
		}
		out.extend_from_slice(tag);
		out.extend_from_slice(&checksum.to_be_bytes());
		out.extend_from_slice(&offset.to_be_bytes());
		out.extend_from_slice(&(data.len() as u32).to_be_bytes());
		offset += ((data.len() + 3) & !3) as u32;
	}

	// Table payloads (4-byte aligned).
	for &(_, data) in &tables {
		out.extend_from_slice(data);
		let pad = (4 - (data.len() % 4)) % 4;
		out.extend(std::iter::repeat_n(0u8, pad));
	}

	// Patch `head.checkSumAdjustment = 0xB1B0AFBA - whole_font_checksum`.
	let whole_sum = sfnt_checksum(&out);
	let adj = 0xb1b0_afbau32.wrapping_sub(whole_sum);
	if head_offset + 12 <= out.len() {
		out[head_offset + 8..head_offset + 12].copy_from_slice(&adj.to_be_bytes());
	}

	out
}

/// Computes an OpenType big-endian 32-bit word sum over `data` (zero-padded to
/// 4 bytes).
fn sfnt_checksum(data: &[u8]) -> u32 {
	let mut sum = 0u32;
	let (chunks, rem) = data.as_chunks::<4>();
	for c in chunks {
		sum = sum.wrapping_add(u32::from_be_bytes(*c));
	}
	if !rem.is_empty() {
		let mut last = [0u8; 4];
		last[..rem.len()].copy_from_slice(rem);
		sum = sum.wrapping_add(u32::from_be_bytes(last));
	}
	sum
}

/// Parses `/DW` and `/W` width entries from a `CIDFont` dictionary (ISO 32000-1
/// §9.7.4.3).
fn parse_cid_widths(cid_dict: Option<&Dict>, xref: &XRef) -> WidthTable {
	let Some(dict) = cid_dict else {
		return WidthTable::Composite {
			default_width: 1000.0,
			singles:       HashMap::default(),
			ranges:        Vec::new(),
		};
	};

	let default_width = dict
		.get("DW")
		.and_then(|o| xref.resolve(o).ok())
		.and_then(|o| o.as_f32())
		.unwrap_or(1000.0);

	let mut singles: HashMap<u32, f32> = HashMap::default();
	let mut ranges: Vec<(u32, u32, f32)> = Vec::new();

	if let Some(w_obj) = dict.get("W")
		&& let Ok(Some(arr)) = xref.resolve_array(w_obj)
	{
		let mut i = 0;
		while i + 1 < arr.len() {
			let Some(c_first) = xref.resolve(&arr[i]).ok().and_then(|o| o.as_i64()) else {
				i += 1;
				continue;
			};
			if c_first < 0 {
				i += 1;
				continue;
			}
			let c_first = c_first as u32;
			let Ok(second) = xref.resolve(&arr[i + 1]) else {
				i += 2;
				continue;
			};
			if let Some(sub_arr) = second.as_array() {
				// Form 1: `c [ w1 w2 ... wn ]`.
				for (off, item) in sub_arr.iter().enumerate() {
					if let Some(w) = xref.resolve(item).ok().and_then(|o| o.as_f32()) {
						singles.insert(c_first + off as u32, w);
					}
				}
				i += 2;
			} else if let Some(c_last) = second.as_i64()
				&& i + 2 < arr.len()
			{
				// Form 2: `c_first c_last w`.
				if let Some(w) = xref.resolve(&arr[i + 2]).ok().and_then(|o| o.as_f32())
					&& c_last >= i64::from(c_first)
				{
					ranges.push((c_first, c_last as u32, w));
				}
				i += 3;
			} else {
				i += 2;
			}
		}
	}

	WidthTable::Composite { default_width, singles, ranges }
}

/// Computes `(ascent, descent)` in em units from `/FontDescriptor`, embedded
/// SFNT metrics, Standard 14 tables, or defaults.
fn compute_vertical_metrics(
	descriptor: Option<&Dict>,
	embedded: &EmbeddedFont,
	std14: Option<Std14Font>,
) -> (f32, f32) {
	if let Some(desc) = descriptor {
		let asc = desc.get_f32("Ascent");
		let dsc = desc.get_f32("Descent");
		if let (Some(a), Some(d)) = (asc, dsc)
			&& a > 0.0
		{
			let a_em = (a / 1000.0).clamp(0.4, 1.5);
			let d_em = if d > 0.0 { -(d / 1000.0) } else { d / 1000.0 }.clamp(-0.8, 0.0);
			return (a_em, d_em);
		}
	}

	if let EmbeddedFont::Sfnt { data, units_per_em, is_bare_cff: false, .. } = embedded
		&& *units_per_em > 0.0
		&& let Ok(font) = FontRef::new(data)
		&& let Ok(hhea) = font.hhea()
	{
		let a = f32::from(hhea.ascender().to_i16()) / *units_per_em;
		let d = f32::from(hhea.descender().to_i16()) / *units_per_em;
		if a > 0.1 {
			return (a.clamp(0.4, 1.5), d.min(0.0).clamp(-0.8, 0.0));
		}
	}

	match std14 {
		Some(
			Std14Font::Helvetica
			| Std14Font::HelveticaBold
			| Std14Font::HelveticaOblique
			| Std14Font::HelveticaBoldOblique,
		) => (0.718, -0.207),
		Some(
			Std14Font::TimesRoman
			| Std14Font::TimesBold
			| Std14Font::TimesItalic
			| Std14Font::TimesBoldItalic,
		) => (0.683, -0.217),
		Some(
			Std14Font::Courier
			| Std14Font::CourierBold
			| Std14Font::CourierOblique
			| Std14Font::CourierBoldOblique,
		) => (0.629, -0.157),
		_ => (0.85, -0.20),
	}
}

/// Strips a 6-uppercase-letter PDF subset prefix (`ABCDEF+FontName` ->
/// `FontName`).
fn strip_subset_prefix(name: &str) -> &str {
	if name.len() > 7
		&& name.as_bytes()[6] == b'+'
		&& name.as_bytes()[..6].iter().all(u8::is_ascii_uppercase)
	{
		&name[7..]
	} else {
		name
	}
}

/// Classifies a font's [`FallbackFont`] from its `/BaseFont` name and
/// `/FontDescriptor` flags.
fn classify_fallback(
	base_font: &str,
	flags: u32,
	italic_angle: f32,
	font_weight: f32,
) -> FallbackFont {
	let clean = strip_subset_prefix(base_font);
	let lower = clean.to_ascii_lowercase();

	let family = if lower.contains("zapfdingbats") || lower.contains("dingbat") {
		FallbackFamily::Dingbats
	} else if lower == "symbol" || lower.starts_with("symbol-") || lower.contains("symbolmt") {
		FallbackFamily::Symbol
	} else if (flags & 1 != 0)
		|| lower.contains("courier")
		|| lower.contains("mono")
		|| lower.contains("consolas")
		|| lower.contains("menlo")
		|| lower.contains("monaco")
		|| lower.contains("inconsolata")
		|| lower.contains("cmtt")
		|| lower.contains("typewriter")
	{
		FallbackFamily::Mono
	} else if (flags & 2 != 0)
		|| lower.contains("times")
		|| lower.contains("serif")
		|| lower.contains("georgia")
		|| lower.contains("garamond")
		|| lower.contains("palatino")
		|| lower.contains("cambria")
		|| lower.contains("baskerville")
		|| lower.contains("minion")
		|| lower.contains("cmr")
		|| lower.contains("cmbx")
		|| lower.contains("cmti")
		|| lower.contains("cmmi")
	{
		FallbackFamily::Serif
	} else {
		FallbackFamily::Sans
	};

	let bold = (flags & (1 << 18) != 0)
		|| font_weight >= 600.0
		|| lower.contains("bold")
		|| lower.contains("black")
		|| lower.contains("heavy")
		|| lower.contains("demi")
		|| lower.contains("semibold")
		|| lower.contains("cmbx");

	let italic = (flags & (1 << 6) != 0)
		|| italic_angle < -1.0
		|| lower.contains("italic")
		|| lower.contains("oblique")
		|| lower.contains("slant")
		|| lower.contains("cmti")
		|| lower.contains("cmmi")
		|| lower.contains("cmsl");

	FallbackFont { family, bold, italic }
}

/// Matches a PDF `/BaseFont` name (or common Windows/PS alias) to one of the 14
/// Standard PDF fonts.
fn match_std14(base_font: &str) -> Option<Std14Font> {
	let clean = strip_subset_prefix(base_font);
	match clean {
		"Helvetica" | "Arial" | "ArialMT" | "NimbusSanL-Regu" => Some(Std14Font::Helvetica),
		"Helvetica-Bold" | "Arial-BoldMT" | "Arial,Bold" | "Arial-Bold" | "NimbusSanL-Bold" => {
			Some(Std14Font::HelveticaBold)
		},
		"Helvetica-Oblique"
		| "Arial-ItalicMT"
		| "Arial,Italic"
		| "Arial-Italic"
		| "NimbusSanL-ReguItal" => Some(Std14Font::HelveticaOblique),
		"Helvetica-BoldOblique"
		| "Arial-BoldItalicMT"
		| "Arial,BoldItalic"
		| "Arial-BoldItalic"
		| "NimbusSanL-BoldItal" => Some(Std14Font::HelveticaBoldOblique),
		"Times-Roman" | "TimesNewRoman" | "TimesNewRomanPSMT" | "TimesNewRomanMT"
		| "NimbusRomNo9L-Regu" => Some(Std14Font::TimesRoman),
		"Times-Bold"
		| "TimesNewRoman,Bold"
		| "TimesNewRomanPS-BoldMT"
		| "TimesNewRoman-Bold"
		| "NimbusRomNo9L-Medi" => Some(Std14Font::TimesBold),
		"Times-Italic"
		| "TimesNewRoman,Italic"
		| "TimesNewRomanPS-ItalicMT"
		| "TimesNewRoman-Italic"
		| "NimbusRomNo9L-ReguItal" => Some(Std14Font::TimesItalic),
		"Times-BoldItalic"
		| "TimesNewRoman,BoldItalic"
		| "TimesNewRomanPS-BoldItalicMT"
		| "TimesNewRoman-BoldItalic"
		| "NimbusRomNo9L-MediItal" => Some(Std14Font::TimesBoldItalic),
		"Courier" | "CourierNew" | "CourierNewPSMT" | "NimbusMonL-Regu" => Some(Std14Font::Courier),
		"Courier-Bold" | "CourierNew,Bold" | "CourierNewPS-BoldMT" | "NimbusMonL-Bold" => {
			Some(Std14Font::CourierBold)
		},
		"Courier-Oblique" | "CourierNew,Italic" | "CourierNewPS-ItalicMT" | "NimbusMonL-ReguObli" => {
			Some(Std14Font::CourierOblique)
		},
		"Courier-BoldOblique"
		| "CourierNew,BoldItalic"
		| "CourierNewPS-BoldItalicMT"
		| "NimbusMonL-BoldObli" => Some(Std14Font::CourierBoldOblique),
		"Symbol" | "SymbolMT" => Some(Std14Font::Symbol),
		"ZapfDingbats" => Some(Std14Font::ZapfDingbats),
		_ => None,
	}
}

/// Reverse lookup from PostScript glyph name to `MacRomanEncoding` byte code
/// (for TrueType Macintosh `1/0` cmap lookup per ISO 32000-1 §9.6.6.4).
fn glyph_name_to_mac_roman(name: &str) -> Option<u8> {
	(0x20..=0xffu8).find(|&code| FontEncoding::MacRoman.glyph_name(code) == Some(name))
}

/// Returns the Adobe AFM glyph width (in 1/1000 em) for a Standard 14 font.
fn std14_glyph_width(font: Std14Font, glyph_name: Option<&str>, code: u8) -> f32 {
	match font {
		Std14Font::Courier
		| Std14Font::CourierBold
		| Std14Font::CourierOblique
		| Std14Font::CourierBoldOblique => 600.0,
		Std14Font::Symbol => symbol_width(glyph_name, code),
		Std14Font::ZapfDingbats => zapf_dingbats_width(code),
		Std14Font::Helvetica | Std14Font::HelveticaOblique => {
			helvetica_regular_width(glyph_name, code)
		},
		Std14Font::HelveticaBold | Std14Font::HelveticaBoldOblique => {
			helvetica_bold_width(glyph_name, code)
		},
		Std14Font::TimesRoman => times_roman_width(glyph_name, code),
		Std14Font::TimesBold => times_bold_width(glyph_name, code),
		Std14Font::TimesItalic => times_italic_width(glyph_name, code),
		Std14Font::TimesBoldItalic => times_bold_italic_width(glyph_name, code),
	}
}

/// Helvetica / Helvetica-Oblique AFM widths (1/1000 em) for ASCII + key Latin
/// glyphs.
fn helvetica_regular_width(glyph_name: Option<&str>, code: u8) -> f32 {
	// ASCII 0x20..=0x7E exact AFM table for Helvetica.
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // 20..2F
		556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // 30..3F
		1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // 40..4F
		667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // 50..5F
		333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // 60..6F
		556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,      // 70..7E
	];
	if let Some(name) = glyph_name {
		match name {
			"endash" | "Euro" | "sterling" | "yen" | "cent" | "currency" | "section" | "paragraph"
			| "dagger" | "daggerdbl" | "florin" | "guillemotleft" | "guillemotright"
			| "guilsinglleft" | "guilsinglright" => return 556.0,
			"emdash" | "perthousand" | "ellipsis" | "trademark" | "OE" | "AE" => return 1000.0,
			"bullet" => return 350.0,
			"quoteleft" | "quoteright" | "quotesinglbase" => return 222.0,
			"quotedblleft" | "quotedblright" | "quotedblbase" => return 333.0,
			"fi" | "fl" => return 500.0,
			"oe" | "ae" => return 889.0,
			"germandbls" => return 611.0,
			"copyright" | "registered" => return 737.0,
			"minus" | "multiply" | "divide" | "plusminus" => return 584.0,
			_ => {},
		}
		if let Some(w) = ascii_width_by_name(name, &ASCII) {
			return w;
		}
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		556.0
	}
}

/// Helvetica-Bold / Helvetica-BoldOblique AFM widths (1/1000 em).
fn helvetica_bold_width(glyph_name: Option<&str>, code: u8) -> f32 {
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, // 20..2F
		556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, // 30..3F
		975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, // 40..4F
		667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556, // 50..5F
		333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, // 60..6F
		611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,      // 70..7E
	];
	if let Some(name) = glyph_name {
		match name {
			"endash" | "Euro" | "sterling" | "yen" | "cent" | "section" | "dagger" | "daggerdbl" => {
				return 556.0;
			},
			"emdash" | "perthousand" | "ellipsis" | "trademark" | "OE" | "AE" => return 1000.0,
			"bullet" => return 350.0,
			"quoteleft" | "quoteright" | "quotesinglbase" => return 278.0,
			"quotedblleft" | "quotedblright" | "quotedblbase" => return 500.0,
			"fi" | "fl" => return 611.0,
			"oe" | "ae" => return 944.0,
			"copyright" | "registered" => return 737.0,
			_ => {},
		}
		if let Some(w) = ascii_width_by_name(name, &ASCII) {
			return w;
		}
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		556.0
	}
}

/// Times-Roman AFM widths (1/1000 em).
fn times_roman_width(glyph_name: Option<&str>, code: u8) -> f32 {
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		250, 333, 408, 500, 500, 833, 778, 180, 333, 333, 500, 564, 250, 333, 250, 278, // 20..2F
		500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 278, 278, 564, 564, 564, 444, // 30..3F
		921, 722, 667, 667, 722, 611, 556, 722, 722, 333, 389, 722, 611, 889, 722, 722, // 40..4F
		556, 722, 667, 556, 611, 722, 722, 944, 722, 722, 611, 333, 278, 333, 469, 500, // 50..5F
		333, 444, 500, 444, 500, 444, 333, 500, 500, 278, 278, 500, 278, 778, 500, 500, // 60..6F
		500, 500, 333, 389, 278, 500, 500, 722, 500, 500, 444, 480, 200, 480, 541,      // 70..7E
	];
	if let Some(name) = glyph_name {
		match name {
			"endash" | "Euro" | "sterling" | "yen" | "section" | "dagger" | "daggerdbl" => {
				return 500.0;
			},
			"emdash" | "perthousand" | "ellipsis" => return 1000.0,
			"trademark" => return 980.0,
			"bullet" => return 350.0,
			"quoteleft" | "quoteright" | "quotesinglbase" => return 333.0,
			"quotedblleft" | "quotedblright" | "quotedblbase" => return 444.0,
			"fi" | "fl" => return 556.0,
			"OE" | "AE" => return 889.0,
			"oe" => return 722.0,
			"ae" => return 667.0,
			"copyright" | "registered" => return 760.0,
			_ => {},
		}
		if let Some(w) = ascii_width_by_name(name, &ASCII) {
			return w;
		}
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		500.0
	}
}

/// Times-Bold AFM widths (1/1000 em).
fn times_bold_width(glyph_name: Option<&str>, code: u8) -> f32 {
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		250, 333, 555, 500, 500, 1000, 833, 278, 333, 333, 500, 570, 250, 333, 250, 278, // 20..2F
		500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 570, 570, 570, 500,  // 30..3F
		930, 722, 667, 722, 722, 667, 611, 778, 778, 389, 500, 778, 667, 944, 722, 778,  // 40..4F
		611, 778, 722, 556, 667, 722, 722, 1000, 722, 722, 667, 333, 278, 333, 581, 500, // 50..5F
		333, 500, 556, 444, 556, 444, 333, 500, 556, 278, 333, 556, 278, 833, 556, 500,  // 60..6F
		556, 556, 444, 389, 333, 556, 500, 722, 500, 500, 444, 394, 220, 394, 520,       // 70..7E
	];
	if let Some(name) = glyph_name
		&& let Some(w) = ascii_width_by_name(name, &ASCII)
	{
		return w;
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		500.0
	}
}

/// Times-Italic AFM widths (1/1000 em).
fn times_italic_width(glyph_name: Option<&str>, code: u8) -> f32 {
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		250, 333, 420, 500, 500, 833, 778, 214, 333, 333, 500, 675, 250, 333, 250, 278, // 20..2F
		500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 675, 675, 675, 500, // 30..3F
		920, 611, 611, 667, 722, 611, 611, 722, 722, 333, 444, 667, 556, 833, 667, 722, // 40..4F
		611, 722, 611, 500, 556, 722, 611, 833, 611, 556, 556, 389, 278, 389, 422, 500, // 50..5F
		333, 500, 500, 444, 500, 444, 278, 500, 500, 278, 278, 444, 278, 722, 500, 500, // 60..6F
		500, 500, 389, 389, 278, 500, 444, 667, 444, 444, 389, 400, 275, 400, 541,      // 70..7E
	];
	if let Some(name) = glyph_name
		&& let Some(w) = ascii_width_by_name(name, &ASCII)
	{
		return w;
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		500.0
	}
}

/// Times-BoldItalic AFM widths (1/1000 em).
fn times_bold_italic_width(glyph_name: Option<&str>, code: u8) -> f32 {
	#[rustfmt::skip]
	const ASCII: [u16; 95] = [
		250, 389, 555, 500, 500, 833, 778, 278, 333, 333, 500, 570, 250, 333, 250, 278, // 20..2F
		500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 333, 333, 570, 570, 570, 500, // 30..3F
		832, 667, 667, 667, 722, 667, 667, 722, 778, 389, 500, 667, 611, 889, 722, 722, // 40..4F
		611, 722, 667, 556, 611, 722, 667, 889, 667, 611, 611, 333, 278, 333, 570, 500, // 50..5F
		333, 500, 500, 444, 500, 444, 333, 500, 556, 278, 278, 500, 278, 778, 556, 500, // 60..6F
		500, 500, 389, 389, 278, 556, 444, 667, 500, 444, 389, 348, 220, 348, 570,      // 70..7E
	];
	if let Some(name) = glyph_name
		&& let Some(w) = ascii_width_by_name(name, &ASCII)
	{
		return w;
	}
	if (0x20..=0x7e).contains(&code) {
		f32::from(ASCII[(code - 0x20) as usize])
	} else {
		500.0
	}
}

/// Symbol AFM widths (1/1000 em) for key glyphs.
fn symbol_width(glyph_name: Option<&str>, code: u8) -> f32 {
	if let Some(name) = glyph_name {
		match name {
			"space" => return 250.0,
			"alpha" => return 631.0,
			"beta" | "delta" | "epsilon" | "zeta" | "theta" | "lambda" | "xi" | "pi" | "rho"
			| "sigma" | "upsilon" | "chi" => return 549.0,
			"gamma" | "tau" => return 439.0,
			"eta" | "mu" | "nu" | "omicron" | "phi" => return 576.0,
			"iota" => return 329.0,
			"omega" | "psi" => return 686.0,
			"Alpha" | "Delta" | "Lambda" | "Pi" | "Omega" => return 768.0,
			"Beta" | "Gamma" | "Epsilon" | "Zeta" | "Eta" | "Kappa" | "Nu" | "Rho" | "Sigma"
			| "Tau" | "Upsilon" | "Xi" => return 667.0,
			"Iota" => return 333.0,
			"Mu" => return 889.0,
			"Theta" | "Omicron" | "Phi" | "Psi" | "Chi" => return 741.0,
			"plus" | "minus" | "equal" | "multiply" | "divide" | "plusminus" | "lessequal"
			| "greaterequal" | "notequal" | "equivalence" | "approxequal" => return 549.0,
			"infinity" | "element" | "notelement" | "intersection" | "union" | "propersubset"
			| "propersuperset" | "reflexsubset" | "reflexsuperset" => return 713.0,
			"summation" => return 713.0,
			"product" => return 823.0,
			"integral" => return 274.0,
			"bullet" => return 460.0,
			"arrowleft" | "arrowright" | "arrowboth" | "arrowdblleft" | "arrowdblright"
			| "arrowdblboth" => return 987.0,
			"arrowup" | "arrowdown" | "arrowdblup" | "arrowdbldown" => return 603.0,
			_ => {},
		}
	}
	if code == 0x20 { 250.0 } else { 549.0 }
}

/// `ZapfDingbats` AFM widths (1/1000 em).
const fn zapf_dingbats_width(code: u8) -> f32 {
	match code {
		0x20 => 278.0,
		0x21..=0x25 => 974.0,
		0x33..=0x38 => 790.0,
		0x40..=0x5f => 792.0,
		0x6c => 761.0,
		0x70..=0x78 => 760.0,
		0xa1..=0xbf => 788.0,
		0xc0..=0xfe => 890.0,
		_ => 760.0,
	}
}

/// Looks up an ASCII glyph name's width in a 95-entry `0x20..=0x7E` AFM table.
fn ascii_width_by_name(name: &str, ascii: &[u16; 95]) -> Option<f32> {
	if name.len() == 1 {
		let b = name.as_bytes()[0];
		if (0x20..=0x7e).contains(&b) {
			return Some(f32::from(ascii[(b - 0x20) as usize]));
		}
	}
	let code = match name {
		"space" | "nbspace" => b' ',
		"exclam" => b'!',
		"quotedbl" => b'"',
		"numbersign" => b'#',
		"dollar" => b'$',
		"percent" => b'%',
		"ampersand" => b'&',
		"quotesingle" => b'\'',
		"parenleft" => b'(',
		"parenright" => b')',
		"asterisk" => b'*',
		"plus" => b'+',
		"comma" => b',',
		"hyphen" => b'-',
		"period" => b'.',
		"slash" => b'/',
		"zero" => b'0',
		"one" => b'1',
		"two" => b'2',
		"three" => b'3',
		"four" => b'4',
		"five" => b'5',
		"six" => b'6',
		"seven" => b'7',
		"eight" => b'8',
		"nine" => b'9',
		"colon" => b':',
		"semicolon" => b';',
		"less" => b'<',
		"equal" => b'=',
		"greater" => b'>',
		"question" => b'?',
		"at" => b'@',
		"bracketleft" => b'[',
		"backslash" => b'\\',
		"bracketright" => b']',
		"asciicircum" => b'^',
		"underscore" => b'_',
		"grave" => b'`',
		"braceleft" => b'{',
		"bar" => b'|',
		"braceright" => b'}',
		"asciitilde" => b'~',
		_ => return None,
	};
	Some(f32::from(ascii[(code - 0x20) as usize]))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Builds a minimal valid bare CFF v1 font containing `.notdef` (GID 0) and
	/// glyph `A` (GID 1) with a 200x400 rectangle charstring.
	fn build_minimal_cff() -> Vec<u8> {
		fn make_index(items: &[&[u8]]) -> Vec<u8> {
			let mut v = Vec::new();
			v.extend_from_slice(&(items.len() as u16).to_be_bytes());
			if items.is_empty() {
				return v;
			}
			v.push(1); // offSize = 1
			let mut off = 1u8;
			v.push(off);
			for item in items {
				off += item.len() as u8;
				v.push(off);
			}
			for item in items {
				v.extend_from_slice(item);
			}
			v
		}

		fn encode_int_2byte(n: i32) -> [u8; 3] {
			[28, ((n >> 8) & 0xff) as u8, (n & 0xff) as u8]
		}

		// Type 2 CharStrings:
		// GID 0 (.notdef): endchar (14)
		let cs0: &[u8] = &[14];
		// GID 1 ('A'): 0 0 rmoveto (21), 200 hlineto (6), 400 vlineto (7), -200
		// hlineto (6), endchar (14)
		let mut cs1 = Vec::new();
		cs1.push(139); // 0
		cs1.push(139); // 0
		cs1.push(21); // rmoveto
		cs1.extend_from_slice(&encode_int_2byte(200));
		cs1.push(6); // hlineto
		cs1.extend_from_slice(&encode_int_2byte(400));
		cs1.push(7); // vlineto
		cs1.extend_from_slice(&encode_int_2byte(-200));
		cs1.push(6); // hlineto
		cs1.push(14); // endchar

		let header = [1u8, 0, 4, 1];
		let name_idx = make_index(&[b"MiniCFF"]);
		let string_idx = make_index(&[]);
		let global_subrs = make_index(&[]);

		// Charset format 0: [format=0, SID_for_GID1=34 ('A' in CFF Standard
		// Strings)].
		let charset: &[u8] = &[0, 0, 34];
		let charstrings_idx = make_index(&[cs0, &cs1]);
		let private_dict: &[u8] = &[];

		// Top DICT with fixed-size 5-byte integer offsets (op 29 + 4 bytes BE) so
		// offsets are exact: charset_off op(15), charstrings_off op(17),
		// private_size private_off op(18).
		let top_dict_len = 6 + 6 + 11;
		let top_dict_idx_len = 2 + 1 + 2 + top_dict_len;

		let charset_off =
			header.len() + name_idx.len() + top_dict_idx_len + string_idx.len() + global_subrs.len();
		let charstrings_off = charset_off + charset.len();
		let private_off = charstrings_off + charstrings_idx.len();

		let mut top_dict = Vec::with_capacity(top_dict_len);
		top_dict.push(29);
		top_dict.extend_from_slice(&(charset_off as i32).to_be_bytes());
		top_dict.push(15); // charset
		top_dict.push(29);
		top_dict.extend_from_slice(&(charstrings_off as i32).to_be_bytes());
		top_dict.push(17); // CharStrings
		top_dict.push(29);
		top_dict.extend_from_slice(&(private_dict.len() as i32).to_be_bytes());
		top_dict.push(29);
		top_dict.extend_from_slice(&(private_off as i32).to_be_bytes());
		top_dict.push(18); // Private

		let top_dict_idx = make_index(&[&top_dict]);
		assert_eq!(top_dict_idx.len(), top_dict_idx_len);

		let mut cff = Vec::new();
		cff.extend_from_slice(&header);
		cff.extend_from_slice(&name_idx);
		cff.extend_from_slice(&top_dict_idx);
		cff.extend_from_slice(&string_idx);
		cff.extend_from_slice(&global_subrs);
		cff.extend_from_slice(charset);
		cff.extend_from_slice(&charstrings_idx);
		cff.extend_from_slice(private_dict);
		cff
	}

	#[test]
	fn wrap_bare_cff_in_sfnt_and_outline_via_skrifa() {
		let cff = build_minimal_cff();
		let info = inspect_bare_cff(&cff);
		assert_eq!(info.num_glyphs, 2);
		assert!(!info.is_cid);
		assert_eq!(info.name_to_gid.get("A").copied(), Some(1));

		let sfnt = wrap_cff_in_sfnt(&cff, info.num_glyphs);
		assert_eq!(&sfnt[0..4], b"OTTO");
		// Whole SFNT checksum must equal 0xB1B0AFBA when head.checkSumAdjustment
		// is patched.
		assert_eq!(sfnt_checksum(&sfnt), 0xb1b0_afba);

		let font = FontRef::new(&sfnt).expect("skrifa should parse synthetic SFNT");
		let outline = font
			.outline_glyphs()
			.get(GlyphId::from(1u16))
			.expect("GID 1 outline should exist");
		let mut pen = EmOutlinePen { builder: PathBuilder::default(), scale: 0.001 };
		outline
			.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut pen)
			.expect("CFF outline draw should succeed");
		let path = pen.builder.finish().expect("should emit non-empty path");
		let bounds = path.bounds();
		assert!((bounds.w - 0.2).abs() < 1e-3);
		assert!((bounds.h - 0.4).abs() < 1e-3);
	}

	#[test]
	fn std14_metrics_and_fallback_classification() {
		assert_eq!(match_std14("ABCDEF+Helvetica-Bold"), Some(Std14Font::HelveticaBold));
		assert_eq!(match_std14("TimesNewRomanPSMT"), Some(Std14Font::TimesRoman));
		assert_eq!(match_std14("CourierNewPS-ItalicMT"), Some(Std14Font::CourierOblique));

		// Helvetica 'A' = 667, Courier 'i' = 600, Times-Roman 'W' = 944.
		assert_eq!(std14_glyph_width(Std14Font::Helvetica, Some("A"), b'A'), 667.0);
		assert_eq!(std14_glyph_width(Std14Font::Courier, Some("i"), b'i'), 600.0);
		assert_eq!(std14_glyph_width(Std14Font::TimesRoman, Some("W"), b'W'), 944.0);

		let fb = classify_fallback("XYZABC+TimesNewRomanPS-BoldItalicMT", 0, 0.0, 400.0);
		assert_eq!(fb.family, FallbackFamily::Serif);
		assert!(fb.bold);
		assert!(fb.italic);

		let mono = classify_fallback("Menlo-Regular", 1, 0.0, 400.0);
		assert_eq!(mono.family, FallbackFamily::Mono);
		assert!(!mono.bold);
		assert!(!mono.italic);
	}
}
