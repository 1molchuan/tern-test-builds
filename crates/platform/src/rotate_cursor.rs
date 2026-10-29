//! The look of [`Cursor::Rotate`](crate::Cursor::Rotate), shared by every
//! host that draws it: tldraw's curved double arrow, black in a white
//! outline with a soft shadow below and to the right, on a [`SIZE`]-point
//! square turned about its middle, the hotspot.

/// The cursor's side, points.
pub const SIZE: u32 = 32;

/// The hotspot's offset from the top-left on both axes, points (the middle,
/// which the arrow turns about).
pub const HOTSPOT: u32 = SIZE / 2;

/// The arrow at a box's top-left corner, its arc bulging up and left
/// (tldraw's `ROTATE_CORNER_SVG`, 32-unit square).
const ARROW: &str = "M22.4789 9.45728L25.9935 12.9942L22.4789 16.5283V14.1032C18.126 14.1502 \
                     14.6071 17.6737 14.5675 22.0283H17.05L13.513 25.543L9.97889 \
                     22.0283H12.5674C12.6071 16.5691 17.0214 12.1503 22.4789 12.1031L22.4789 \
                     9.45728Z";

/// The white outline around [`ARROW`] (even-odd: the ring between its outer
/// and inner edges).
const OUTLINE: &str =
	"M21.4789 7.03223L27.4035 12.9945L21.4789 18.9521V15.1868C18.4798 15.6549 16.1113 18.0273 \
	 15.649 21.0284H19.475L13.5128 26.953L7.55519 21.0284H11.6189C12.1243 15.8155 16.2679 11.6677 \
	 21.4789 11.1559L21.4789 7.03223ZM22.4789 12.1031C17.0214 12.1503 12.6071 16.5691 12.5674 \
	 22.0284H9.97889L13.513 25.543L17.05 22.0284H14.5675C14.5705 21.6896 14.5947 21.3558 14.6386 \
	 21.0284C15.1157 17.4741 17.9266 14.6592 21.4789 14.1761C21.8063 14.1316 22.1401 14.1069 \
	 22.4789 14.1032V16.5284L25.9935 12.9942L22.4789 9.45729L22.4789 12.1031Z";

/// The cursor turned `degrees` clockwise as an SVG document, [`SIZE`]
/// units square. Attributes use single quotes so a CSS `url("data:…")`
/// holds it once its one `#` is escaped.
pub fn svg(degrees: u16) -> String {
	// The shadow falls one unit right and down on screen: undo the turn the
	// filter's group applies.
	let back = -f64::from(degrees).to_radians();
	let (sin, cos) = back.sin_cos();
	let (dx, dy) = (cos - sin, sin + cos);
	let half = HOTSPOT;
	format!(
		"<svg xmlns='http://www.w3.org/2000/svg' width='{SIZE}' height='{SIZE}' viewBox='0 0 {SIZE} \
		 {SIZE}'><defs><filter id='shadow' x='-40%' y='-40%' width='180%' height='180%' \
		 color-interpolation-filters='sRGB'><feDropShadow dx='{dx:.3}' dy='{dy:.3}' \
		 stdDeviation='1.2' flood-opacity='.5'/></filter></defs><g transform='rotate({degrees} \
		 {half} {half})' filter='url(#shadow)'><path d='{ARROW}' fill='black'/><path d='{OUTLINE}' \
		 fill='white' fill-rule='evenodd'/></g></svg>"
	)
}

/// The cursor turned `degrees` clockwise at `scale` pixels per point
/// (`SIZE × scale` pixels square, rounded up); `None` if it cannot be
/// drawn.
#[cfg(not(target_arch = "wasm32"))]
pub fn image(degrees: u16, scale: f64) -> Option<crate::Image> {
	let scale = if scale.is_finite() && scale > 0.0 {
		scale
	} else {
		1.0
	};
	let bitmap = stencil_image::svg::rasterize(
		svg(degrees).as_bytes(),
		scale as f32,
		None,
		stencil_image::Limits::NONE,
	)
	.inspect_err(|err| tracing::warn!(%err, degrees, "cannot draw the rotate cursor"))
	.ok()?;
	Some(crate::Image {
		width:    bitmap.width,
		height:   bitmap.height,
		scale:    f64::from(bitmap.width) / f64::from(SIZE),
		pixels:   bitmap
			.pixels
			.into_iter()
			.map(|p| p.unpremultiply())
			.collect(),
		template: false,
	})
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
	use super::*;

	#[test]
	fn draws_a_black_arrow_in_a_white_outline_that_turns_about_the_middle() {
		// The top arm's arrowhead (unturned, at 2×), and where half a turn
		// about the middle puts it.
		let (head, turned) = ((47, 26), (63 - 47, 63 - 26));
		let alpha = |degrees, (x, y): (usize, usize)| {
			let image = image(degrees, 2.0).expect("drawn");
			assert_eq!((image.width, image.height), (64, 64));
			let black = image.pixels.iter().any(|p| p.0 == [0, 0, 0, 255]);
			let white = image.pixels.iter().any(|p| p.0 == [255, 255, 255, 255]);
			assert!(black && white, "{degrees}°: both inks");
			image.pixels[y * 64 + x].0[3]
		};
		assert_eq!(alpha(0, head), 255);
		assert!(alpha(0, turned) < 128, "nothing opposite");
		assert_eq!(alpha(180, turned), 255, "half a turn carries the arrowhead across");
		assert!(alpha(180, head) < 128);
	}
}
