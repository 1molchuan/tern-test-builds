//! Glyph atlas keys and bitmaps; rasterization itself lives in the platform
//! backend.

use stencil_color::Rgb8;

use crate::{backend, fonts::FontSystem};

/// CSS `-webkit-font-smoothing`. Chrome honors it on macOS only; the
/// portable backend ignores it like Chrome elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontSmoothing {
	/// `auto` (and `subpixel-antialiased`, the same on macOS without LCD
	/// text): the platform default, CoreGraphics font smoothing.
	#[default]
	Auto,
	/// `antialiased`: grayscale antialiasing of the undilated outline.
	Antialiased,
	/// `none`: aliased, 1-bit coverage.
	None,
}

/// How a glyph's A8 coverage is produced; part of its [`GlyphKey`], so
/// differently rasterized copies never share an atlas entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GlyphMask {
	/// Grayscale antialiasing without font smoothing.
	#[default]
	Antialiased,
	/// Aliased coverage (0 or 255).
	Aliased,
	/// CoreGraphics font smoothing reduced to A8 through Skia's mask gamma
	/// table `0..=7` (selected by the text color's luminance).
	Smoothed(u8),
}

impl GlyphMask {
	/// The mask Chrome's Skia uses for text with `smoothing` painted in the
	/// color `rgb` (Skia ignores the alpha).
	#[cfg_attr(
		not(coretext),
		expect(clippy::missing_const_for_fn, reason = "CoreText probes the system at runtime")
	)]
	pub fn new(smoothing: FontSmoothing, rgb: Rgb8) -> Self {
		backend::glyph_mask(smoothing, rgb)
	}

	/// The mask's 5 key bits (mode in bits 0–1, gamma table in bits 2–4).
	const fn bits(self) -> u64 {
		match self {
			Self::Antialiased => 0,
			Self::Aliased => 1,
			Self::Smoothed(table) => 2 | ((table as u64 & 7) << 2),
		}
	}

	/// Inverse of [`Self::bits`].
	const fn from_bits(bits: u64) -> Self {
		match bits & 3 {
			1 => Self::Aliased,
			2 => Self::Smoothed(((bits >> 2) & 7) as u8),
			_ => Self::Antialiased,
		}
	}
}

/// Atlas key of a rasterized glyph:
/// `(sized font id << 32) | (glyph id << 8) | (mask << 2) | x-subpixel bin`.
///
/// The sized font interns face, variation position, synthetic italic and
/// device pixel size; the mask is the [`GlyphMask`] (5 bits) and the bin is
/// `0..=3`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlyphKey(pub u64);

impl GlyphKey {
	/// Packs a sized font, glyph, x bin and coverage mask.
	pub const fn new(sized: u32, glyph: u16, bin: u8, mask: GlyphMask) -> Self {
		Self(((sized as u64) << 32) | ((glyph as u64) << 8) | (mask.bits() << 2) | (bin & 3) as u64)
	}

	/// Sized font id.
	pub const fn sized(self) -> u32 {
		(self.0 >> 32) as u32
	}

	/// Glyph id.
	pub const fn glyph(self) -> u16 {
		(self.0 >> 8) as u16
	}

	/// Horizontal subpixel bin; the glyph is drawn `bin / 4` device px right of
	/// the origin.
	pub const fn bin(self) -> u8 {
		(self.0 & 3) as u8
	}

	/// How the coverage is rasterized.
	pub const fn mask(self) -> GlyphMask {
		GlyphMask::from_bits(self.0 >> 2)
	}
}

/// A rasterized glyph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphBitmap {
	/// Width in device px (0 for glyphs without ink, e.g. spaces).
	pub width:  u32,
	/// Height in device px.
	pub height: u32,
	/// Left edge relative to the integer pen origin returned by
	/// [`crate::Paragraph::glyph_key`] (the bin offset is already included).
	pub left:   i32,
	/// Top edge above the baseline (positive up), in device px.
	pub top:    i32,
	/// A8 coverage, row-major, `width` bytes per row; RGBA premultiplied
	/// (`4 * width` bytes per row) when `color`.
	pub data:   Vec<u8>,
	/// Color glyph (emoji) in premultiplied RGBA.
	pub color:  bool,
}

impl FontSystem {
	/// Rasterizes the glyph identified by `key` with the platform backend;
	/// `None` when the key is unknown or rasterization fails.
	pub fn rasterize(&mut self, key: GlyphKey) -> Option<GlyphBitmap> {
		let sized = self.sized.get_mut(key.sized() as usize)?;
		let font = &self.fonts[sized.font as usize];
		backend::rasterize(
			&mut self.faces[font.face as usize],
			font,
			sized,
			key.glyph(),
			key.bin(),
			key.mask(),
		)
	}
}
