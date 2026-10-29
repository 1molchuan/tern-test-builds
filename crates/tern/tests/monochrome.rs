//! `monochrome()`'s filter passes on the GPU: dark parts take the ink, light
//! ones lose `knockout` of it, antialiased edges keep their weight, and a
//! stroke keeps the silhouette's edge in full ink within its square window.

use stencil_tern::view::monochrome;
use stencil_ui::{
	color::Rgba,
	gfx::{
		GlyphImage, GlyphKey, GlyphSource, Gpu, Image, Layer, Paint, Radii, Rect, Renderer, Scene,
	},
};

struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

fn near(actual: u8, expected: u8) {
	assert!(actual.abs_diff(expected) <= 3, "{actual} != {expected}");
}

const INK: Rgba = Rgba::new(0.0, 1.0, 0.0, 1.0);

/// Black, white, gray and half-transparent black bars under the filter.
fn bars(gpu: &Gpu, renderer: &mut Renderer, knockout: f32, stroke: f32) -> Image {
	let mut scene = Scene::new();
	let mut layer = Layer::new(Rect::new(0.0, 0.0, 96.0, 64.0));
	layer
		.filters
		.push(monochrome::filter(INK, knockout, stroke));
	scene.push_layer(layer);
	let fills = [
		Rgba::BLACK,
		Rgba::WHITE,
		Rgba::new(0.5, 0.5, 0.5, 1.0),
		// An antialiased edge of a dark shape.
		Rgba::new(0.0, 0.0, 0.0, 0.5),
	];
	for (i, color) in fills.into_iter().enumerate() {
		let x = 8.0 + 20.0 * i as f32;
		scene.fill(Rect::new(x, 8.0, 16.0, 48.0), Radii::ZERO, &Paint::Solid(color));
	}
	scene.pop_layer();
	renderer.render_to_image(gpu, &scene, &mut NoGlyphs, 96, 64, 1.0, Rgba::TRANSPARENT)
}

#[test]
fn inks_dark_parts_knocks_out_light_ones_and_keeps_edge_weight() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let image = bars(&gpu, &mut renderer, 1.0, 0.0);
	let dark = image.pixel(16, 32).0;
	assert_eq!((dark[0], dark[1], dark[3]), (0, 255, 255), "dark parts take the ink");
	assert_eq!(image.pixel(36, 32).0[3], 0, "white drops out");
	near(image.pixel(56, 32).0[3], 128);
	near(image.pixel(76, 32).0[3], 128);
	// A partial knockout keeps light parts' share; edges keep their weight.
	let image = bars(&gpu, &mut renderer, 0.6, 0.0);
	near(image.pixel(36, 32).0[3], 102);
	near(image.pixel(56, 32).0[3], 179);
	near(image.pixel(76, 32).0[3], 128);
	// A stroke keeps the silhouette's edge in full ink, a white shape's too.
	let image = bars(&gpu, &mut renderer, 1.0, 2.0);
	assert_eq!(image.pixel(28, 32).0[3], 255, "the white shape's left edge");
	assert_eq!(image.pixel(36, 32).0[3], 0, "its middle drops out");
	assert_eq!(image.pixel(36, 8).0[3], 255, "its top edge");
}

#[test]
fn stroke_keeps_full_ink_within_its_square_window_of_the_edge() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let mut scene = Scene::new();
	let mut layer = Layer::new(Rect::new(0.0, 0.0, 256.0, 256.0));
	layer.filters.push(monochrome::filter(INK, 1.0, 40.0));
	scene.push_layer(layer);
	// A white L from the extent's left edge, its top-right quadrant cut out
	// (a concave corner at 128, 128).
	let white = Paint::Solid(Rgba::WHITE);
	scene.fill(Rect::new(0.0, 20.0, 128.0, 216.0), Radii::ZERO, &white);
	scene.fill(Rect::new(128.0, 128.0, 108.0, 108.0), Radii::ZERO, &white);
	scene.pop_layer();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut NoGlyphs, 256, 256, 1.0, Rgba::TRANSPARENT);
	let alpha = |x, y| image.pixel(x, y).0[3];
	assert_eq!(alpha(60, 59), 255, "39 px below the top edge");
	assert_eq!(alpha(60, 60), 0, "40 px below it drops out");
	assert_eq!(alpha(39, 180), 255, "past the extent's left border counts as transparent");
	assert_eq!(alpha(40, 180), 0, "40 px from that border drops out");
	assert_eq!(alpha(98, 158), 255, "diagonal to the corner: square window, not round");
	assert_eq!(alpha(87, 169), 0, "farther along the diagonal drops out");
	assert_eq!(image.pixel(98, 158).0[1], 255, "full ink");
}
