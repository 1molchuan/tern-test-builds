//! The `stencil-gfx` renderer's glyph source over a [`FontSystem`]
//! (feature `gfx`).

use crate::{FontSystem, GlyphKey};

/// Rasterizes the glyphs a renderer's atlas misses (`&mut fonts` is the
/// `&mut dyn GlyphSource` of `Renderer::draw` and `render_to_image`): one
/// dynamic call per atlas miss.
impl stencil_gfx::GlyphSource for FontSystem {
	fn rasterize(&mut self, key: stencil_gfx::GlyphKey) -> Option<stencil_gfx::GlyphImage> {
		let bitmap = Self::rasterize(self, GlyphKey(key.0))?;
		Some(stencil_gfx::GlyphImage {
			width:  bitmap.width,
			height: bitmap.height,
			left:   bitmap.left,
			top:    bitmap.top,
			data:   bitmap.data,
			color:  bitmap.color,
		})
	}
}
