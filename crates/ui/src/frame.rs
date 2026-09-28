//! The per-frame pipeline and the renderer bridge.

use web_time::Instant;

use crate::{Document, NodeId, anim, gfx, input, layout, paint, style, text};

/// Wall time [`Document::flush`] spent on style and layout, accumulated until
/// a driver takes it with [`std::mem::take`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlushTimes {
	/// Restyle (cascade, transitions) in ms.
	pub style_ms:  f64,
	/// Layout in ms.
	pub layout_ms: f64,
}

/// Milliseconds since `start`.
fn ms_since(start: Instant) -> f64 {
	start.elapsed().as_secs_f64() * 1000.0
}

impl Document {
	/// Sets the viewport (CSS px) and device scale; re-evaluates `@media` and
	/// viewport units.
	pub fn set_viewport(&mut self, width: f32, height: f32, scale: f32) {
		if self.viewport != [width, height] || self.scale != scale {
			self.viewport = [width, height];
			self.scale = scale;
			style::environment_changed(self);
			let root = self.root();
			self.mark_layout(root);
		}
	}

	/// Sets `prefers-reduced-motion`.
	pub fn set_reduced_motion(&mut self, on: bool) {
		if self.reduced_motion != on {
			self.reduced_motion = on;
			style::environment_changed(self);
		}
	}

	/// Advances the document to `now_ms` and brings style and layout up to date.
	/// Returns whether another frame is needed (animations running, or the
	/// last paint asked for one: settling layer rasters, scrollbar fades,
	/// [`paint::PaintCx::request_frame`]).
	pub fn update(&mut self, now_ms: f64) -> bool {
		self.now = now_ms;
		anim::tick(self);
		let blinking = input::tick(self);
		self.flush();
		// After the flush: a class change since the last frame starts its
		// transitions and animations during this restyle.
		!self.anim.running().is_empty() || blinking || self.paint.animating
	}

	/// Brings style and layout up to date without advancing time (forced
	/// layout, like reading `offsetHeight` in the DOM).
	pub fn flush(&mut self) {
		if self.styles.dirty {
			let start = Instant::now();
			style::restyle(self);
			self.flush_times.style_ms += ms_since(start);
		}
		if self.layout.dirty {
			let start = Instant::now();
			layout::layout(self);
			self.flush_times.layout_ms += ms_since(start);
		}
	}

	/// Uploads pending images, brings the display list up to date and returns
	/// it. Painting may rasterize and upload vector masks and SVG background
	/// images on first use, hence the renderer.
	pub fn scene(&mut self, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) -> &gfx::Scene {
		self.prepare_images(renderer, gpu);
		paint::build(self, gpu, renderer);
		&self.paint.scene
	}

	/// Uploads newly registered images and releases removed ones.
	pub fn prepare_images(&mut self, renderer: &mut gfx::Renderer, gpu: &gfx::Gpu) {
		self.images.retain(|_, entry| {
			if entry.size == [0, 0] {
				if let Some(id) = entry.uploaded.take() {
					renderer.remove_image(id);
				}
				return false;
			}
			if let Some(data) = entry.pending.take() {
				entry.uploaded = Some(renderer.upload_image(gpu, &data));
			}
			true
		});
	}

	/// [`Self::scene`] together with a glyph source over the document's fonts,
	/// borrowed side by side for [`gfx::Renderer::render`] /
	/// [`gfx::Renderer::render_to_image`].
	pub fn frame(
		&mut self,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
	) -> (&gfx::Scene, GlyphSource<'_>) {
		self.scene(gpu, renderer);
		(&self.paint.scene, GlyphSource { fonts: &mut self.fonts })
	}

	/// A glyph source over the document's fonts for [`gfx::Renderer::render`].
	pub const fn glyph_source(&mut self) -> GlyphSource<'_> {
		GlyphSource { fonts: &mut self.fonts }
	}

	/// The node's border box in viewport CSS px after transforms
	/// (`getBoundingClientRect`).
	pub fn rect(&mut self, node: NodeId) -> gfx::Rect {
		self.flush();
		paint::client_rect(self, node)
	}
}

/// Rasterizes glyphs for the renderer from a document's [`text::FontSystem`].
pub struct GlyphSource<'a> {
	fonts: &'a mut text::FontSystem,
}

impl gfx::GlyphSource for GlyphSource<'_> {
	fn rasterize(&mut self, key: gfx::GlyphKey) -> Option<gfx::GlyphImage> {
		let bitmap = self.fonts.rasterize(text::GlyphKey(key.0))?;
		Some(gfx::GlyphImage {
			width:  bitmap.width,
			height: bitmap.height,
			left:   bitmap.left,
			top:    bitmap.top,
			data:   bitmap.data,
			color:  bitmap.color,
		})
	}
}
