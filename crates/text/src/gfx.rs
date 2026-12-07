//! The `stencil-gfx` renderer's glyph source over a [`FontSystem`]
//! (feature `gfx`).

use stencil_gfx::{GlyphImage, GlyphKey as AtlasKey};

use crate::{FontSystem, GlyphBitmap, GlyphKey};

/// Rasterizes the glyphs a renderer's atlas misses (`&mut fonts` is the
/// `&mut dyn GlyphSource` of `Renderer::draw` and `render_to_image`): one
/// dynamic call per atlas miss.
impl stencil_gfx::GlyphSource for FontSystem {
	fn rasterize(&mut self, key: AtlasKey) -> Option<GlyphImage> {
		let key = GlyphKey(key.0);
		Self::rasterize(self, key).map(|bitmap| glyph_image(key, bitmap))
	}

	#[cfg(coretext)]
	fn supports_parallel_rasterization(&self) -> bool {
		true
	}

	#[cfg(coretext)]
	fn rasterize_batch(&mut self, jobs: &mut [(AtlasKey, Option<GlyphImage>)]) {
		self.rasterize_batch_coretext(jobs);
	}
}

/// Maps an internal [`GlyphBitmap`] to the renderer-facing [`GlyphImage`].
fn glyph_image(key: GlyphKey, mut bitmap: GlyphBitmap) -> GlyphImage {
	if bitmap.color && key.wants_alpha_only() {
		let len = bitmap.data.len() / 4;
		for i in 0..len {
			bitmap.data[i] = bitmap.data[4 * i + 3];
		}
		bitmap.data.truncate(len);
		bitmap.color = false;
	}
	GlyphImage {
		width:  bitmap.width,
		height: bitmap.height,
		left:   bitmap.left,
		top:    bitmap.top,
		data:   bitmap.data,
		color:  bitmap.color,
	}
}

#[cfg(coretext)]
impl FontSystem {
	/// Rasterizes a batch of CoreText atlas misses on the caller, with idle
	/// pool threads helping on other chunks.
	///
	/// Font/sized setup deliberately stays on the caller: it mutates
	/// `self.faces` and `self.sized`, which rasterization then borrows
	/// immutably.
	fn rasterize_batch_coretext(&mut self, jobs: &mut [(AtlasKey, Option<GlyphImage>)]) {
		use stencil_thread::{Qos, pool};

		use crate::backend;

		let setup = tracing::trace_span!("glyph_raster_setup").entered();
		for (key, _) in jobs.iter_mut() {
			let Some(sized) = self.sized.get_mut(GlyphKey(key.0).sized() as usize) else {
				continue;
			};
			let font = &self.fonts[sized.font as usize];
			let _ = backend::prepare_raster(&mut self.faces[font.face as usize], font, sized);
		}
		drop(setup);

		let fonts = &*self;
		let draw = |key: GlyphKey| {
			let sized = fonts.sized.get(key.sized() as usize)?;
			let font = &fonts.fonts[sized.font as usize];
			backend::rasterize_prepared(
				&fonts.faces[font.face as usize],
				font,
				sized,
				key.glyph(),
				key.bin(),
				key.mask(),
			)
			.map(|bitmap| glyph_image(key, bitmap))
		};

		let pool = pool(Qos::Interactive);
		let chunk = jobs.len().div_ceil(pool.current_num_threads() * 2).max(16);
		stencil_thread::fan_out(Qos::Interactive, jobs.chunks_mut(chunk), |jobs| {
			let _span = tracing::trace_span!("glyph_raster_chunk", glyphs = jobs.len()).entered();
			for (key, image) in jobs {
				*image = draw(GlyphKey(key.0));
			}
		});
	}
}
