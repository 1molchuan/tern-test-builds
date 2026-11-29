//! Export of a canvas: shapes as a standalone SVG or a PNG, and the whole
//! document as a portable file. All of it runs on the CPU.
//!
//! - [`svg`]: the shapes (a selection with its descendants, else everything)
//!   cropped to their page bounds plus [`Options::padding`], drawn from the
//!   same [`crate::geom::outline`]s, [`crate::text`] layouts and
//!   [`crate::theme`] colors the renderer draws, text as the outlines of its
//!   glyphs in the faces the canvas laid it out in.
//! - [`png`]: that SVG rasterized with `resvg` ("Export PNG" and the image
//!   flavor of copied shapes).
//! - [`file`] and [`open`]: the portable single-file canvas.
//!
//! # The portable file
//!
//! A canvas lives in its host's store, not in a file; exporting writes a
//! `.stx` ([`EXTENSION`]) file holding everything, pictures included:
//!
//! ```json
//! {"stencil": 3, "snapshot": <model::Snapshot JSON, asset bytes in base64>}
//! ```
//!
//! `.stx` is what the earlier engines wrote (format 2, see
//! [`crate::model::stx`]), so old and new files share one extension and
//! [`open`] reads both. Not `.canvas`: Obsidian's JSON Canvas files use it,
//! and a file manager or Obsidian vault would claim ours.

mod file;
mod png;
mod svg;
#[cfg(test)]
mod tests;

use stencil_text::FontSystem;

pub use self::file::{EXTENSION, FORMAT, file, open};
use crate::{
	doc::Doc,
	geom::DRect,
	model::{CodecError, Id, stx::StxError},
};

/// [`Options::padding`]'s default, page units.
pub const PADDING: f64 = 32.0;
/// The PNG scale (pixels per page unit) exports use unless asked otherwise.
pub const SCALE: f32 = 2.0;
/// The largest PNG side, in pixels: a larger export is scaled down to fit.
pub const MAX_PNG_SIDE: u32 = 16_384;

/// How an export frames the shapes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
	/// Room around the shapes' bounds, page units (ignored with a `frame`).
	pub padding:    f64,
	/// Whether to paint the page color under the shapes (else the background
	/// is transparent).
	pub background: bool,
	/// The page area to show instead of the shapes' bounds: what reaches
	/// outside it is cut off, and an area with no shapes still exports (its
	/// page color). Without `ids`, only the shapes meeting it are written.
	pub frame:      Option<DRect>,
}

impl Default for Options {
	fn default() -> Self {
		Self { padding: PADDING, background: true, frame: None }
	}
}

/// Why an export or an import failed.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
	/// The selection, or the document, paints nothing.
	#[error("{}", stencil_i18n::tr!("error.empty"))]
	Empty,
	/// The written SVG, or a text block's while outlining its glyphs, did not
	/// parse (a bug in the SVG writer).
	#[error("{}", stencil_i18n::tr!("error.svg", error = _0.to_string()))]
	Svg(#[from] usvg::Error),
	/// The raster could not be allocated.
	#[error("{}", stencil_i18n::tr!("error.raster", width = *width, height = *height))]
	Raster {
		/// Width asked for.
		width:  u32,
		/// Height asked for.
		height: u32,
	},
	/// PNG encoding failed.
	#[error("{}", stencil_i18n::tr!("error.encode", error = _0.to_string()))]
	Encode(#[from] std::io::Error),
	/// A format 3 file whose snapshot does not decode.
	#[error(transparent)]
	Codec(#[from] CodecError),
	/// An older canvas file that does not import.
	#[error(transparent)]
	Import(#[from] StxError),
	/// A canvas file from a newer Stencil.
	#[error("{}", stencil_i18n::tr!("error.export_version", version = *_0, format = FORMAT))]
	Version(u64),
}

/// The shapes `ids` and their descendants (every shape when `None`) as a
/// standalone SVG document in the light or `dark` theme.
///
/// The view box is the shapes' page bounds grown by
/// [`Options::padding`], one SVG unit per page unit. Text is laid out with
/// `fonts` exactly as the canvas lays it out ([`crate::text`]: the same
/// wrapping and label fitting), so `fonts` must hold the faces the canvas
/// draws with (Geist, Ioskeley Mono, Excalifont, registered by the host as
/// `stencil-kit` does). Its glyphs are written as paths in those faces and
/// any fallback faces its characters needed, so every viewer shows it as
/// the canvas does, whatever fonts it has; each block's group carries the
/// text as its `<title>`, which keeps it accessible and searchable.
///
/// # Errors
/// [`ExportError::Empty`] when the shapes paint nothing (an empty
/// selection or document) and no [`Options::frame`] is given
/// ([`ExportError::Svg`] would be a bug in the SVG writer).
pub fn svg(
	doc: &Doc,
	ids: Option<&[Id]>,
	dark: bool,
	options: &Options,
	fonts: &mut FontSystem,
) -> Result<String, ExportError> {
	let _span = tracing::debug_span!("export_svg", ids = ids.map_or_default(<[Id]>::len)).entered();
	Ok(svg::write(doc, ids, dark, options, fonts)?.svg)
}

/// [`svg`] rasterized at `scale` pixels per page unit ([`SCALE`] is the
/// usual one; anything not positive and finite uses it), as PNG bytes.
///
/// The scale shrinks so that neither side exceeds [`MAX_PNG_SIDE`]. Text
/// draws as [`svg`] outlines it, so the raster matches the canvas whatever
/// fonts the system has.
///
/// # Errors
/// [`ExportError::Empty`] when the shapes paint nothing and no
/// [`Options::frame`] is given,
/// [`ExportError::Raster`] when the pixels cannot be allocated,
/// [`ExportError::Encode`] when encoding fails ([`ExportError::Svg`] would be
/// a bug in the SVG writer).
pub fn png(
	doc: &Doc,
	ids: Option<&[Id]>,
	dark: bool,
	options: &Options,
	fonts: &mut FontSystem,
	scale: f32,
) -> Result<Vec<u8>, ExportError> {
	let _span = tracing::debug_span!("export_png", scale).entered();
	let written = svg::write(doc, ids, dark, options, fonts)?;
	png::encode(&written, scale)
}

/// [`png`]'s raster before it is encoded: straight-alpha pixels, for a host
/// that picks the encoding itself (a JPEG for a photo).
///
/// # Errors
/// As [`png`], but for encoding.
pub fn raster(
	doc: &Doc,
	ids: Option<&[Id]>,
	dark: bool,
	options: &Options,
	fonts: &mut FontSystem,
	scale: f32,
) -> Result<stencil_image::Bitmap, ExportError> {
	let _span = tracing::debug_span!("export_raster", scale).entered();
	let written = svg::write(doc, ids, dark, options, fonts)?;
	png::rasterize(&written, scale)
}
