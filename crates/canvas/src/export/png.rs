//! The PNG export: the SVG rasterized with its text already outlined, so
//! it needs no fonts.

use stencil_color::PremulRgba8;
use stencil_image::Bitmap;
use stencil_media::{RasterOptions, Svg, Target};

use super::{ExportError, MAX_PNG_SIDE, SCALE, svg::Written};

/// Rasterizes `written` at `scale` px per page unit (shrunk so neither side
/// exceeds [`MAX_PNG_SIDE`]) and encodes it as PNG.
pub(super) fn encode(written: &Written, scale: f32) -> Result<Vec<u8>, ExportError> {
	let bitmap = rasterize(written, scale)?;
	let mut out = Vec::new();
	stencil_image::encode_png(bitmap.width, bitmap.height, &bitmap.pixels, &mut out)?;
	tracing::debug!(
		width = bitmap.width,
		height = bitmap.height,
		bytes = out.len(),
		"canvas png exported"
	);
	Ok(out)
}

/// Rasterizes `written` at `scale` px per page unit (shrunk so neither side
/// exceeds [`MAX_PNG_SIDE`]) into straight-alpha pixels.
pub(super) fn rasterize(written: &Written, scale: f32) -> Result<Bitmap, ExportError> {
	let (width, height) = size(written.view.w, written.view.h, scale);
	let bitmap = Svg::parse(written.svg.as_bytes(), None)?
		.rasterize(&RasterOptions { target: Target::Size { width, height }, ..Default::default() })
		.map_err(|_| ExportError::Raster { width, height })?;
	let pixels = bitmap
		.pixels
		.into_iter()
		.map(PremulRgba8::unpremultiply)
		.collect();
	Ok(Bitmap { width, height, pixels })
}

/// The pixel size of a `w`×`h` page-unit view at `scale` px per unit,
/// the scale shrunk so neither side exceeds [`MAX_PNG_SIDE`], at least one
/// pixel each way. A scale that is not positive and finite is [`SCALE`].
pub(super) fn size(w: f64, h: f64, scale: f32) -> (u32, u32) {
	let scale = if scale.is_finite() && scale > 0.0 {
		scale
	} else {
		SCALE
	};
	let max = f64::from(MAX_PNG_SIDE);
	let long = w.max(h).max(f64::EPSILON);
	let scale = f64::from(scale).min(max / long);
	let side = |v: f64| (v * scale).ceil().clamp(1.0, max) as u32;
	(side(w), side(h))
}
