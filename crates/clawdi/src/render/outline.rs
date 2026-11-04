//! The sticker outline: a layer's alpha dilated by a radius (a square
//! morphological max, two separable passes) and filled with a color,
//! composited under the content (source over outline).
//!
//! The radius rounds to
//! whole device px, so pixel-art edges stay crisp at any scale; under one
//! device px the filter leaves the layer as it is. Grows the filter bounds
//! by the radius. A filter pass Clawdi registers (`outline.wgsl`).

use std::sync::LazyLock;

use stencil_color::Rgba;
use stencil_ui::gfx;

/// The outline's filter pass, registered on first use (every renderer
/// builds it at its next frame).
pub fn filter() -> gfx::FilterKind {
	static KIND: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
		gfx::register_filter(gfx::FilterDesc {
			label: "clawdi outline",
			wgsl: include_str!("outline.wgsl").into(),
			margin,
			passes: 2,
			spatial: None,
		})
	});
	*KIND
}

/// An outline `radius` logical px wide in `color`.
pub fn outline(radius: f32, color: Rgba) -> gfx::Filter {
	gfx::Filter::Custom {
		kind:   filter(),
		params: [[radius, 0.0, 0.0, 0.0], color.clamp().premultiply().0]
			.into_iter()
			.collect(),
		aux:    None,
		shape:  None,
	}
}

/// The radius, and half a px more for its rounding to whole device px.
fn margin(params: &[[f32; 4]]) -> f32 {
	params.first().map_or(0.0, |p| p[0].max(0.0) + 0.5)
}
