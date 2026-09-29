//! Screenshots: the document as it shows, rendered offscreen and framed on a
//! background ([`Ui::screenshot`](crate::Ui::screenshot)).
//!
//! Like a screen transition's capture ([`crate::effect`]), the request is
//! honoured at the next paint ([`Document::scene`]): the finished display
//! list renders into a texture at the viewport's device size, a second
//! scene lays that texture over an opaque backing (the canvas color: glass
//! has no desktop to show offscreen) with rounded corners, a shadow and the
//! padding's background, and the renderer reads it back. The app's callback
//! gets the pixels in the next
//! [`run_callbacks`](crate::callbacks::run_callbacks), so drivers need
//! nothing new. Native only: the readback blocks on the GPU, which the
//! browser cannot do.

use crate::{Document, color::Rgba, gfx};

/// How a screenshot frames the document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
	/// Fills the padding.
	pub background: Rgba,
	/// Space around the document (CSS px).
	pub padding:    f32,
	/// The document's corner radius (CSS px).
	pub radius:     f32,
	/// Cast by the document onto the background.
	pub shadow:     Option<gfx::Shadow>,
}

/// A document's screenshot bookkeeping.
#[derive(Debug, Default)]
pub struct ScreenshotState {
	/// Requested; taken at the next paint.
	pending: Option<Framing>,
	/// Taken, waiting for the callbacks.
	taken:   Option<gfx::Image>,
}

impl Document {
	/// Asks the next paint for a screenshot framed by `framing` (a later
	/// request before that paint replaces it);
	/// [`Ui::screenshot`](crate::Ui::screenshot) also hands it to the app.
	pub const fn request_screenshot(&mut self, framing: Framing) {
		self.screenshot.pending = Some(framing);
	}

	/// Whether the next paint captures the frame: for a screen transition
	/// ([`Self::effect_capture_pending`]) or a screenshot. Drivers that do
	/// not paint every frame (headless ones) paint then.
	pub const fn capture_pending(&self) -> bool {
		self.effect_capture_pending() || self.screenshot.pending.is_some()
	}

	/// The screenshot the last paint took, once.
	pub(crate) const fn take_screenshot(&mut self) -> Option<gfx::Image> {
		self.screenshot.taken.take()
	}
}

/// Honours a pending request with the freshly built scene.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn end_scene(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) {
	let Some(framing) = doc.screenshot.pending.take() else {
		return;
	};
	let ([w, h], scale) = (doc.viewport, doc.scale);
	let px = |v: f32| (v * scale).round() as u32;
	let canvas = crate::paint::canvas_color(doc);
	let mut glyphs = crate::frame::GlyphSource { fonts: &mut doc.fonts };
	let page =
		renderer.render_to_texture(gpu, &doc.paint.scene, &mut glyphs, px(w), px(h), scale, canvas);
	let pad = framing.padding.max(0.0);
	let (fw, fh) = (w + 2.0 * pad, h + 2.0 * pad);
	let bounds = gfx::Rect::new(pad, pad, w, h);
	let radii = gfx::Radii::all(framing.radius);
	let mut scene = gfx::Scene::new();
	let backdrop = gfx::Rect::new(0.0, 0.0, fw, fh);
	scene.fill(backdrop, gfx::Radii::ZERO, &gfx::Paint::Solid(framing.background));
	if let Some(shadow) = &framing.shadow {
		scene.shadow(bounds, radii, shadow);
	}
	scene.fill(bounds, radii, &gfx::Paint::Solid(canvas.with_alpha(1.0)));
	scene.image(bounds, radii, page, 1.0, gfx::Sampling::Linear);
	let image =
		renderer.render_to_image(gpu, &scene, &mut glyphs, px(fw), px(fh), scale, framing.background);
	renderer.remove_image(page);
	doc.screenshot.taken = Some(image);
}

/// The browser cannot read the GPU back: requests are dropped.
#[cfg(target_arch = "wasm32")]
pub(crate) fn end_scene(doc: &mut Document, _gpu: &gfx::Gpu, _renderer: &mut gfx::Renderer) {
	doc.screenshot.pending = None;
}
