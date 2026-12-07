//! CPU rasterization of resolved SVG scenes into premultiplied RGBA pixels.

#![feature(portable_simd)]

mod draw;
mod filter;
mod i18n;

#[cfg(test)]
mod tests;

use bytemuck::cast_slice_mut;
use stencil_color::{PremulRgba8, Rgb8, Rgba8};
use stencil_math::{Affine2, Size};
use stencil_svg::{Node, Pixels, Tree};
use thiserror::Error;
use tiny_skia::{IntSize, PixmapMut, Transform};
use tracing::debug_span;

use self::draw::{Renderer, affine_to_skia};

/// The whole output grid before cropping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
	/// Device pixels per CSS pixel, rounding each side up.
	Scale(f32),
	/// Stretch the document to exactly these pixel dimensions.
	Size {
		/// Width of the whole grid in pixels.
		width:  u32,
		/// Height of the whole grid in pixels.
		height: u32,
	},
}

/// A rectangular crop in the whole output grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
	/// Left edge in pixels.
	pub x:      u32,
	/// Top edge in pixels.
	pub y:      u32,
	/// Width in pixels.
	pub width:  u32,
	/// Height in pixels.
	pub height: u32,
}

/// Bounds on the region to allocate, not the whole output grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
	/// Maximum width or height in pixels.
	pub side:   u32,
	/// Maximum total pixel count.
	pub pixels: u64,
}

impl Limits {
	/// Allocation budget for an interactive display raster.
	pub const INTERACTIVE: Self = Self { side: 16_384, pixels: 16_000_000 };
	/// Allow any region the rasterizer can address.
	pub const NONE: Self = Self { side: u32::MAX, pixels: u64::MAX };
}

/// Grid, backdrop, crop, allocation limits, and inherited color for one
/// rasterization.
#[derive(Clone, Copy, Debug)]
pub struct RasterOptions {
	/// Whole output grid before cropping.
	pub target:        Target,
	/// Color behind the document, or transparent if absent.
	pub background:    Option<Rgba8>,
	/// Region to render, or the whole grid if absent.
	pub clip:          Option<Region>,
	/// Allocation limits for the rendered region.
	pub limits:        Limits,
	/// External `currentColor` for elements without a document color.
	pub current_color: Rgb8,
}

impl Default for RasterOptions {
	fn default() -> Self {
		Self {
			target:        Target::Scale(1.0),
			background:    None,
			clip:          None,
			limits:        Limits::NONE,
			current_color: Rgb8::BLACK,
		}
	}
}

/// Why a requested SVG raster could not be produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RasterError {
	/// The scale is not positive and finite or the explicit grid has a zero
	/// side.
	#[error("{}", stencil_i18n::tr!("error.invalid_svg_raster_scale"))]
	Scale,
	/// The grid or region exceeds the limits or addressable storage.
	#[error("{}", stencil_i18n::tr!("error.image_too_large"))]
	TooLarge,
}

/// Returns the whole pixel grid, or `None` if the target is invalid or too
/// large.
pub fn pixel_size(size: Size, target: Target) -> Option<[u32; 2]> {
	grid(size, target).ok()
}

fn grid(size: Size, target: Target) -> Result<[u32; 2], RasterError> {
	match target {
		Target::Size { width, height } if width != 0 && height != 0 => Ok([width, height]),
		Target::Scale(scale) if scale.is_finite() && scale > 0.0 => {
			let side = |css: f32| {
				let px = f64::from(css) * f64::from(scale);
				if px.is_finite() && px <= f64::from(u32::MAX) {
					Ok((px.ceil() as u32).max(1))
				} else {
					Err(RasterError::TooLarge)
				}
			};
			Ok([side(size.w)?, side(size.h)?])
		},
		_ => Err(RasterError::Scale),
	}
}

/// Stretches the document over its whole-pixel grid and renders the clipped
/// region, or `0 × 0` if it misses the grid.
///
/// # Errors
///
/// Returns an error if the target is invalid or the region cannot be allocated
/// within the limits.
pub fn rasterize(tree: &Tree, options: &RasterOptions) -> Result<Pixels, RasterError> {
	let size = tree.size();
	let [grid_width, grid_height] = grid(size, options.target)?;
	let Region { x, y, width, height } =
		options
			.clip
			.map_or(Region { x: 0, y: 0, width: grid_width, height: grid_height }, |clip| Region {
				width: clip.width.min(grid_width.saturating_sub(clip.x)),
				height: clip.height.min(grid_height.saturating_sub(clip.y)),
				..clip
			});
	if width == 0 || height == 0 {
		return Ok(Pixels { width: 0, height: 0, data: Vec::new() });
	}
	let _span = debug_span!("svg_rasterize", width, height).entered();
	let count = u64::from(width) * u64::from(height);
	if width > options.limits.side || height > options.limits.side || count > options.limits.pixels {
		return Err(RasterError::TooLarge);
	}
	// The backend uses a signed byte stride; check it before allocating.
	if width > i32::MAX as u32 / 4 || IntSize::from_wh(width, height).is_none() {
		return Err(RasterError::TooLarge);
	}
	let count = usize::try_from(count).map_err(|_| RasterError::TooLarge)?;
	let mut data = Vec::new();
	data
		.try_reserve_exact(count)
		.map_err(|_| RasterError::TooLarge)?;
	data.resize(
		count,
		options
			.background
			.unwrap_or(Rgba8::TRANSPARENT)
			.premultiply(),
	);
	let mut pixmap = PixmapMut::from_bytes(cast_slice_mut(&mut data), width, height)
		.ok_or(RasterError::TooLarge)?;
	let transform = Transform::from_row(
		grid_width as f32 / size.w,
		0.0,
		0.0,
		grid_height as f32 / size.h,
		-(x as f32),
		-(y as f32),
	);
	Renderer::new(options.current_color).tree(tree, transform, &mut pixmap);
	Ok(Pixels { width, height, data })
}

/// A caller-owned, tightly packed canvas used as a backdrop and updated in
/// place.
pub struct Canvas<'a> {
	/// Row width in pixels.
	pub width:  u32,
	/// Number of rows to draw into.
	pub height: u32,
	/// Premultiplied pixels in row-major order.
	pub pixels: &'a mut [PremulRgba8],
}

impl Canvas<'_> {
	fn pixmap(&mut self) -> Option<PixmapMut<'_>> {
		let len = usize::try_from(u64::from(self.width) * u64::from(self.height)).ok()?;
		let bytes = cast_slice_mut(self.pixels.get_mut(..len)?);
		PixmapMut::from_bytes(bytes, self.width, self.height)
	}
}

/// The coordinate space used to place a node on a canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
	/// The node's parent coordinates, applying its own local transform.
	Parent,
	/// Document coordinates using ancestor transforms but not ancestor effects.
	Document,
}

/// Draws the whole tree with a document-to-pixel transform onto the existing
/// backdrop.
pub fn draw(tree: &Tree, transform: Affine2, current_color: Rgb8, canvas: &mut Canvas<'_>) {
	if let Some(mut pixmap) = canvas.pixmap() {
		Renderer::new(current_color).tree(tree, affine_to_skia(transform), &mut pixmap);
	}
}

/// Draws one node with a transform from the selected space onto the existing
/// backdrop.
pub fn draw_node(
	node: &Node,
	space: Space,
	transform: Affine2,
	current_color: Rgb8,
	canvas: &mut Canvas<'_>,
) {
	if let Some(mut pixmap) = canvas.pixmap() {
		let renderer = Renderer::new(current_color);
		let transform = affine_to_skia(transform);
		match space {
			Space::Parent => renderer.parent_node(node, transform, &mut pixmap),
			Space::Document => renderer.document_node(node, transform, &mut pixmap),
		}
	}
}
