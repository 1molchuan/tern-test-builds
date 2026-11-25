//! The PNG export: the SVG rasterized with `resvg` (its text already
//! outlined, so it needs no fonts).

use stencil_color::PremulRgba8;
use stencil_image::Bitmap;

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
	let tree = usvg::Tree::from_str(&written.svg, &usvg::Options::default())?;
	let mut pixmap =
		tiny_skia::Pixmap::new(width, height).ok_or(ExportError::Raster { width, height })?;
	// The tree is in view box units from its origin; the pixel size rounds
	// up, so stretch it to fill whole pixels.
	let size = tree.size();
	let transform = tiny_skia::Transform::from_scale(
		width as f32 / size.width().max(f32::EPSILON),
		height as f32 / size.height().max(f32::EPSILON),
	);
	resvg::render(&tree, transform, &mut pixmap.as_mut());
	let pixels = PremulRgba8::vec_from_bytes(pixmap.take())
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
