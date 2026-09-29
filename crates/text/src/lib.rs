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
//! `portable` feature) it is pure Rust: only registered faces exist, generic
//! families resolve through [`FontSystem::alias`], fallback walks the
//! registered faces, advances come from skrifa and glyphs are skrifa outlines
//! filled by tiny-skia (always antialiased, like Chrome off macOS).
//!
//! Bidirectional reordering is not implemented: every run is shaped
//! left-to-right.

mod backend;
mod breaks;
mod fonts;
mod layout;
mod raster;
mod shape;

pub use fonts::{Error, Family, FontMetrics, FontSystem, LineHeight, TextStyle, TextTransform};
pub use layout::{
	Align, BoxAlign, GlyphRun, InlineItem, Line, Paragraph, ParagraphStyle, PlacedBox, PlacedGlyph,
	RunGlyphs, WhiteSpace, Wrap, layout,
};
pub use raster::{FontSmoothing, GlyphBitmap, GlyphKey, GlyphMask};
