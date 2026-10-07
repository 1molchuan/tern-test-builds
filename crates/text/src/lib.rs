//! Text stack: font matching and fallback, glyph rasterization,
//! HarfBuzz-compatible shaping, line breaking and paragraph layout.
//!
//! The pipeline mirrors Chrome on macOS: CSS font matching over registered
//! `@font-face` families, system families and the platform's cascade list;
//! shaping with harfrust on the same font bytes and variation coordinates;
//! UAX #14 line breaking with CSS `white-space` handling; and Blink line-box
//! metrics.
//!
//! Platform font access sits behind one backend. On macOS it is CoreText:
//! system families, cascade fallback, advances and glyph rasterization with
//! the setup of Skia's `SkScalerContext_Mac` for each
//! `-webkit-font-smoothing` ([`GlyphMask`]). Elsewhere (and on macOS with the
//! `portable` feature) it is pure Rust: installed families come from the
//! platform's font directories (fontconfig's and the XDG ones on Linux, the
//! system and per-user font folders on Windows, plus
//! `FontSystem::add_font_dir`), generic families resolve through
//! [`FontSystem::alias`], fallback walks the registered faces and then the
//! installed ones (per-script preferred families, then codepoint coverage),
//! advances come from skrifa, glyphs are skrifa outlines filled by tiny-skia
//! (always antialiased, like Chrome off macOS) and color glyphs (COLR, CBDT
//! and sbix bitmaps, SVG documents) paint in RGBA.
//!
//! Each grapheme cluster takes its face by its UTS #51 presentation (VS16
//! and emoji-presentation characters prefer color faces, VS15 and
//! text-default characters outline ones) on either backend.
//!
//! A private-use character (a Nerd Fonts icon) that no family of its style
//! maps draws from the built-in Symbols Nerd Font on either backend, ahead
//! of the platform's cascade: private-use codepoints mean nothing across
//! fonts, so whatever installed font the cascade finds draws unrelated
//! glyphs.
//!
//! Trace-level spans cover paragraph layout and shaping runs;
//! font registration, loading and discovery use debug-level spans.
//! Font matching diagnostics use the existing caches, never glyph-level
//! events. Raster timing belongs to the renderer's glyph batch.
//!
//! Bidirectional text follows UAX #9 ([`Direction`] gives the paragraph's
//! base direction): right-to-left runs shape right to left, lines reorder
//! visually, and hit testing, carets and selections map between logical
//! offsets and visual positions ([`Paragraph::visual_step`] moves a caret
//! visually). A left-to-right paragraph without right-to-left characters
//! takes the plain left-to-right path.

mod backend;
mod bidi;
mod breaks;
mod fonts;
mod layout;
mod raster;
mod shape;

pub use bidi::Direction;
pub use fonts::{
	Error, Face, FaceData, FaceId, Family, FontMetrics, FontSystem, LineHeight, TextStyle,
	TextTransform,
};
pub use layout::{
	Align, BoxAlign, GlyphRun, InlineItem, Line, Paragraph, ParagraphStyle, PlacedBox, PlacedGlyph,
	RunGlyphs, Shaped, WhiteSpace, Wrap, layout, layout_shaped, shape,
};
pub use raster::{FontSmoothing, GlyphBitmap, GlyphKey, GlyphMask, TextSnap};
