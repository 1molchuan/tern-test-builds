//! Platform font backend: CoreText on macOS and iOS (`cfg(coretext)`, set by
//! the build script); everywhere else and on Apple targets with the
//! `portable` feature, the installed fonts of the platform's font directories
//! with skrifa outlines and color glyphs rasterized by tiny-skia.
//!
//! Both backends expose the same crate-private API: per-face and per-sized-font
//! handles, system family lookup, cascade fallback, 16.16 advances for
//! harfrust and glyph rasterization.

#[cfg(coretext)]
mod coretext;
#[cfg(not(coretext))]
mod portable;

#[cfg(coretext)]
pub use coretext::{
	Advances, FaceHandle, SizedHandle, drawable_fallback, fallback, glyph_mask,
	installed_generation, rasterize, system,
};
#[cfg(not(coretext))]
pub use portable::{
	Advances, FaceHandle, Installed, SizedHandle, fallback, glyph_mask, installed_generation,
	rasterize, system,
};

/// Largest bitmap edge rasterized, in device px.
const MAX_EDGE: f64 = 2048.0;
/// Transparent margin around the glyph bounds before cropping, in device px.
const PAD: f64 = 2.0;
/// Horizontal shear of synthetic italic (x += `SKEW` · y, y up), like Skia.
const SKEW: f32 = 0.25;
