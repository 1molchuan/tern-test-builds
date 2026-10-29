//! The sticker outline on the GPU: a layer's alpha dilated by a whole
//! number of device px with a square kernel, in the outline color, under
//! the content, past the layer's bounds.

use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{
	Filter, GlyphImage, GlyphKey, GlyphSource, Gpu, Image, Layer, Paint, Radii, Rect, Renderer,
	Scene, filter_margin,
};

struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

const SIZE: u32 = 32;
const GREEN: Rgba = Rgba::new(0.0, 1.0, 0.0, 1.0);
const CLEAR: Rgba8 = Rgba8([0, 0, 0, 0]);

/// `fill` over `square` in a layer bounded by the square with an outline
/// of `radius` in `color`.
fn outlined(square: Rect, fill: Rgba, radius: f32, color: Rgba) -> Scene {
	let mut scene = Scene::new();
	let mut layer = Layer::new(square);
	layer.filters = vec![Filter::Outline { radius, color }];
	scene.push_layer(layer);
	scene.fill(square, Radii::ZERO, &Paint::Solid(fill));
	scene.pop_layer();
	scene
}

fn render(renderer: &mut Renderer, gpu: &Gpu, scene: &Scene, scale: f32) -> Image {
	let side = (SIZE as f32 * scale) as u32;
	renderer.render_to_image(gpu, scene, &mut NoGlyphs, side, side, scale, Rgba::TRANSPARENT)
}

/// The device px of `img` covered (alpha > 0) along row `y`, as a range.
fn covered_columns(img: &Image, y: u32) -> std::ops::Range<u32> {
	let xs: Vec<u32> = (0..img.width)
		.filter(|&x| img.pixel(x, y).0[3] > 0)
		.collect();
	xs.first().copied().unwrap_or(0)..xs.last().map_or_default(|x| x + 1)
}

#[test]
fn dilates_by_the_radius_with_a_square_kernel_under_the_content() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let red = Rgba::new(1.0, 0.0, 0.0, 1.0);
	let scene = outlined(Rect::new(10.0, 10.0, 6.0, 6.0), red, 2.0, GREEN);
	let img = render(&mut renderer, &gpu, &scene, 1.0);
	assert_eq!(img.pixel(12, 12), Rgba8([255, 0, 0, 255]), "the content stays on top");
	for (x, y) in [(8, 12), (17, 12), (12, 8), (12, 17), (8, 8), (17, 17)] {
		assert_eq!(img.pixel(x, y), Rgba8([0, 255, 0, 255]), "outline at {x},{y}");
	}
	for (x, y) in [(7, 12), (18, 12), (12, 7), (12, 18), (7, 7)] {
		assert_eq!(img.pixel(x, y), CLEAR, "past the radius at {x},{y}");
	}
	assert_eq!(covered_columns(&img, 12), 8..18, "past the layer's bounds by the radius");
}

#[test]
fn radius_rounds_to_whole_device_px() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	// 1.5 logical px at 2x: exactly 3 device px of solid color, no ramp.
	let scene = outlined(Rect::new(5.0, 5.0, 4.0, 4.0), GREEN, 1.5, Rgba::WHITE);
	let img = render(&mut renderer, &gpu, &scene, 2.0);
	assert_eq!(covered_columns(&img, 12), 7..21);
	for x in 7..10 {
		assert_eq!(img.pixel(x, 12), Rgba8([255, 255, 255, 255]), "crisp outline at {x}");
	}
	// Under half a device px there is nothing to draw.
	let thin = outlined(Rect::new(5.0, 5.0, 4.0, 4.0), GREEN, 0.2, Rgba::WHITE);
	assert_eq!(covered_columns(&render(&mut renderer, &gpu, &thin, 1.0), 6), 5..9);
}

#[test]
fn translucent_content_shows_the_outline_through_it() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let half_red = Rgba::new(1.0, 0.0, 0.0, 0.5);
	let scene = outlined(Rect::new(10.0, 10.0, 6.0, 6.0), half_red, 1.0, GREEN);
	let img = render(&mut renderer, &gpu, &scene, 1.0);
	// The outline takes the dilated alpha: half green under half red,
	// premultiplied (0.5, 0.25, 0, 0.75).
	let Rgba8([r, g, b, a]) = img.pixel(12, 12);
	assert!(
		r.abs_diff(170) <= 2 && g.abs_diff(85) <= 2 && b == 0 && a.abs_diff(191) <= 2,
		"source over outline, got {r} {g} {b} {a}"
	);
	let edge = img.pixel(9, 12).0[3];
	assert!(edge.abs_diff(128) <= 1, "the outline alone is half opaque, got {edge}");
}

#[test]
fn changing_the_outline_redraws_the_cached_layer() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let red = Rgba::new(1.0, 0.0, 0.0, 1.0);
	let square = Rect::new(10.0, 10.0, 6.0, 6.0);
	let blue = Rgba::new(0.0, 0.0, 1.0, 1.0);
	for (radius, color) in [(2.0, GREEN), (2.0, GREEN), (2.0, blue), (3.0, blue), (2.0, GREEN)] {
		let scene = outlined(square, red, radius, color);
		let expected = render(&mut Renderer::new(&gpu), &gpu, &scene, 1.0);
		let actual = render(&mut renderer, &gpu, &scene, 1.0);
		for y in 0..SIZE {
			for x in 0..SIZE {
				assert_eq!(
					actual.pixel(x, y),
					expected.pixel(x, y),
					"radius {radius} {color:?} at {x},{y}"
				);
			}
		}
	}
}

#[test]
fn outline_grows_the_filter_margin_by_its_radius() {
	let margin = filter_margin(&[Filter::Outline { radius: 3.0, color: GREEN }]);
	assert!((3.0..=3.5).contains(&margin), "{margin}");
	assert_eq!(filter_margin(&[Filter::Outline { radius: -1.0, color: GREEN }]), 0.5);
}
