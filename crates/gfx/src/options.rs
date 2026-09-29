//! [`RenderOptions`]: the user-facing rendering settings, applied by
//! [`Renderer::set_options`](crate::Renderer::set_options) (edges, MSAA)
//! and [`Surface::set_options`](crate::Surface::set_options) (presentation).

/// How a [`Renderer`](crate::Renderer) rasterizes and a
/// [`Surface`](crate::Surface) presents.
///
/// Edges are anti-aliased analytically: every shape's coverage comes from
/// its signed distance, a one-device-px ramp across the edge. MSAA adds
/// hardware samples on top: shapes are shaded per sample (with a ramp
/// narrowed to the sample spacing), which resolves thin strokes, small
/// radii and dash ends more exactly; glyphs and images are read once per
/// pixel either way.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RenderOptions {
	/// Anti-aliased shape edges; off draws hard edges (smoothed only by
	/// MSAA's samples, when on). Glyph masks keep their own smoothing.
	pub antialias:     bool,
	/// MSAA samples per pixel: 1 (off), 2, 4 or 8, lowered to the largest
	/// count the GPU supports ([`crate::Renderer::samples`]).
	pub msaa:          u32,
	/// Presents on the display's refresh (no tearing); off presents at once,
	/// where the surface offers that.
	pub vsync:         bool,
	/// Frames the swapchain may queue ahead of the display (1–3): fewer
	/// shortens input-to-photon latency, more smooths heavy frames.
	pub frame_latency: u32,
}

impl Default for RenderOptions {
	fn default() -> Self {
		Self { antialias: true, msaa: 1, vsync: true, frame_latency: 2 }
	}
}
