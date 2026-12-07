//! App-facing SVG loading with font and image support and shared CPU and GPU
//! drawing.

mod fonts;
#[cfg(test)]
mod tests;

use std::sync::{Arc, LazyLock, OnceLock};

pub use fonts::SvgFonts;
use fonts::system_typesetter;
use stencil_image::{Limits as ImageLimits, PremulBitmap};
use stencil_math::Size;
/// Controls SVG parsing and resource loading.
pub use stencil_svg::Options;
/// Controls the formatting and colors of serialized SVG.
pub use stencil_svg::WriteOptions;
/// Reads an SVG's intrinsic size without building a document.
pub use stencil_svg::probe;
use stencil_svg::{Codec, Error as ParseError, Pixels, Tree};
/// Retained GPU drawing and its appearance and reveal controls.
pub use stencil_svg_gfx::{Look, Svg as Drawing, SvgReveal, Tint, TintPaints};
/// Controls the raster grid, crop, backdrop, inherited color, and allocation
/// limits.
pub use stencil_svg_raster::{Limits, RasterOptions, Region, Target};
use stencil_svg_raster::{RasterError, rasterize};

/// Adapts the app's image decoders to the SVG tree's resource interface.
#[derive(Debug)]
struct ImageCodec;

impl Codec for ImageCodec {
	fn probe(&self, bytes: &[u8]) -> Option<[u32; 2]> {
		ImageLimits::EMBEDDED.probe(bytes)
	}

	fn decode(&self, bytes: &[u8]) -> Option<Pixels> {
		ImageLimits::EMBEDDED
			.decode_premul(bytes)
			.map(|image| Pixels { width: image.width, height: image.height, data: image.pixels })
	}
}

/// Shares the bounded codec for loading raster images embedded in SVGs.
pub fn codec() -> Arc<dyn Codec> {
	static CODEC: LazyLock<Arc<dyn Codec>> = LazyLock::new(|| Arc::new(ImageCodec));
	Arc::clone(&CODEC)
}

/// An SVG document that shares its resolved tree and lazily prepared GPU
/// drawing across clones.
#[derive(Clone, Debug)]
pub struct Svg(Arc<Document>);

#[derive(Debug)]
struct Document {
	tree:    Arc<Tree>,
	drawing: OnceLock<Arc<Drawing>>,
}

impl Svg {
	/// Loads an SVG with embedded images and uses the given host fonts (or
	/// system fonts) for text.
	///
	/// # Errors
	///
	/// Returns a parse error if the bytes do not describe a supported SVG.
	pub fn parse(bytes: &[u8], fonts: Option<&SvgFonts>) -> Result<Self, Error> {
		Self::parse_document(bytes, Options::default(), fonts)
	}

	/// Loads an SVG with the caller's options, supplying the app codec and any
	/// fonts needed by the markup when absent.
	///
	/// # Errors
	///
	/// Returns a parse error if the bytes do not describe a supported SVG.
	pub fn parse_with(bytes: &[u8], options: Options<'_>) -> Result<Self, Error> {
		Self::parse_document(bytes, options, None)
	}

	fn parse_document(
		bytes: &[u8],
		mut options: Options<'_>,
		fonts: Option<&SvgFonts>,
	) -> Result<Self, Error> {
		options.codec.get_or_insert_with(codec);
		if options.typesetter.is_none() && SvgFonts::needs_fonts(bytes) {
			options.typesetter = Some(fonts.map_or_else(system_typesetter, SvgFonts::typesetter));
		}
		let tree = Tree::from_data(bytes, &options)?;
		Ok(Self::from_tree(Arc::new(tree)))
	}

	/// Wraps an existing resolved tree for CPU and GPU drawing without parsing
	/// it again.
	pub fn from_tree(tree: Arc<Tree>) -> Self {
		Self(Arc::new(Document { tree, drawing: OnceLock::new() }))
	}

	/// Whether `self` and `other` are the same loaded document (clones of
	/// one load), for callers that skip work when a picture did not change.
	pub fn ptr_eq(&self, other: &Self) -> bool {
		Arc::ptr_eq(&self.0, &other.0)
	}

	/// The pixel grid [`Self::rasterize`] produces for `target`, without
	/// rendering; `None` when it is empty or not finite.
	pub fn pixel_size(&self, target: Target) -> Option<[u32; 2]> {
		stencil_svg_raster::pixel_size(self.size(), target)
	}

	/// Returns the resolved tree so callers can inspect the document or share it
	/// with another renderer.
	pub fn tree(&self) -> &Arc<Tree> {
		&self.0.tree
	}

	/// Returns the intrinsic viewport size in CSS pixels for laying out the
	/// document.
	pub fn size(&self) -> Size {
		self.0.tree.size()
	}

	/// Returns the retained GPU drawing, preparing it on the first request.
	pub fn drawing(&self) -> &Arc<Drawing> {
		self
			.0
			.drawing
			.get_or_init(|| Arc::new(Drawing::new(Arc::clone(&self.0.tree))))
	}

	/// Renders the document to a premultiplied bitmap for CPU export or upload.
	///
	/// # Errors
	///
	/// Returns a raster error for an invalid target or a region outside the
	/// allocation limits.
	pub fn rasterize(&self, options: &RasterOptions) -> Result<PremulBitmap, Error> {
		let Pixels { width, height, data } = rasterize(&self.0.tree, options)?;
		Ok(PremulBitmap { width, height, pixels: data })
	}

	/// Writes the resolved document as standalone SVG with the requested
	/// formatting.
	pub fn to_svg_string(&self, options: &WriteOptions) -> String {
		self.0.tree.to_svg_string(options)
	}
}

/// An SVG loading or CPU rasterization failure reported by the underlying
/// renderer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The source could not be parsed as an SVG document.
	#[error(transparent)]
	Parse(#[from] ParseError),
	/// The document could not be rasterized into the requested target.
	#[error(transparent)]
	Raster(#[from] RasterError),
}
