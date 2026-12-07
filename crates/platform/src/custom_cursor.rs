//! How hosts draw a [`Cursor::Custom`](crate::Cursor::Custom): its
//! registered [`CursorImage`]'s SVG in a document turned about the hotspot,
//! with the drop shadow the image asks for, which stays below and right of
//! the drawing on screen however it turns.

use std::fmt::Write as _;

use stencil_input::CursorImage;
#[cfg(native)]
use stencil_svg::{Options, Tree};
#[cfg(native)]
use stencil_svg_raster::{RasterOptions, Target, rasterize};

/// `image` turned `angle` degrees clockwise about its hotspot as an SVG
/// document, [`CursorImage::size`] units square. Attributes use single
/// quotes so a CSS `url("data:…")` holds it once its `#` and `%` are
/// escaped.
pub fn svg(image: &CursorImage, angle: u16) -> String {
	let size = image.size;
	let (hx, hy) = (image.hotspot.x, image.hotspot.y);
	let mut svg = String::with_capacity(image.svg.len() + 512);
	let _ = write!(
		svg,
		"<svg xmlns='http://www.w3.org/2000/svg' width='{size}' height='{size}' viewBox='0 0 {size} \
		 {size}'>"
	);
	if image.shadow {
		// The shadow falls one unit right and down on screen: undo the turn
		// the filter's group applies.
		let back = -f64::from(angle).to_radians();
		let (sin, cos) = back.sin_cos();
		let (dx, dy) = (cos - sin, sin + cos);
		let _ = write!(
			svg,
			"<defs><filter id='shadow' x='-40%' y='-40%' width='180%' height='180%' \
			 color-interpolation-filters='sRGB'><feDropShadow dx='{dx:.3}' dy='{dy:.3}' \
			 stdDeviation='1.2' flood-opacity='.5'/></filter></defs>"
		);
	}
	let _ = write!(svg, "<g transform='rotate({angle} {hx} {hy})'");
	if image.shadow {
		svg.push_str(" filter='url(#shadow)'");
	}
	let _ = write!(svg, ">{}</g></svg>", image.svg);
	svg
}

/// `image` turned `angle` degrees clockwise at `scale` pixels per point
/// (`size × scale` pixels square, rounded up); `None` if it cannot be
/// drawn.
#[cfg(native)]
pub fn image(image: &CursorImage, angle: u16, scale: f64) -> Option<crate::Image> {
	let scale = if scale.is_finite() && scale > 0.0 {
		scale
	} else {
		1.0
	};
	let tree = Tree::from_data(svg(image, angle).as_bytes(), &Options::default())
		.inspect_err(|err| tracing::warn!(%err, angle, "cannot parse a custom cursor"))
		.ok()?;
	let bitmap = rasterize(&tree, &RasterOptions {
		target: Target::Scale(scale as f32),
		..RasterOptions::default()
	})
	.inspect_err(|err| tracing::warn!(%err, angle, "cannot draw a custom cursor"))
	.ok()?;
	Some(crate::Image {
		width:    bitmap.width,
		height:   bitmap.height,
		scale:    f64::from(bitmap.width) / f64::from(image.size),
		pixels:   bitmap.data.into_iter().map(|p| p.unpremultiply()).collect(),
		template: false,
	})
}

/// The hotspot of `image` drawn at `pixel_scale` pixels per point, whole
/// pixels from the top-left.
#[cfg(any(windows, target_os = "linux"))]
pub fn hotspot_px(image: &CursorImage, pixel_scale: f64) -> (u32, u32) {
	let px = |v: f32| (f64::from(v) * pixel_scale).round().max(0.0) as u32;
	(px(image.hotspot.x), px(image.hotspot.y))
}

#[cfg(all(test, native))]
mod tests {
	use stencil_math::Vec2;

	use super::*;

	#[test]
	fn turns_about_the_hotspot() {
		// A black square at the top-right corner of a 32-point cursor.
		let look = CursorImage {
			svg:      "<rect x='22' y='2' width='8' height='8' fill='black'/>",
			hotspot:  Vec2::new(16.0, 16.0),
			size:     32,
			shadow:   true,
			fallback: crate::Cursor::Grab,
		};
		let alpha = |angle, (x, y): (usize, usize)| {
			let drawn = image(&look, angle, 2.0).expect("drawn");
			assert_eq!((drawn.width, drawn.height), (64, 64));
			drawn.pixels[y * 64 + x].0
		};
		let (corner, opposite) = ((52, 12), (63 - 52, 63 - 12));
		assert_eq!(alpha(0, corner), [0, 0, 0, 255]);
		assert_eq!(alpha(0, opposite)[3], 0, "nothing opposite");
		assert_eq!(alpha(180, opposite), [0, 0, 0, 255], "half a turn carries it across");
		assert_eq!(alpha(180, corner)[3], 0);
	}
}
