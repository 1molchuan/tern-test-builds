//! The melt on the GPU: a captured frame falls in strips by exactly the
//! offsets [`melt`] computes, and replaces (not blends over) the new frame
//! where it still is.

use stencil_tern::view::melt;
use stencil_ui::{
	color::{Rgba, Rgba8},
	gfx::{
		BlendMode, Filter, GlyphImage, GlyphKey, GlyphSource, Gpu, ImageId, Layer, Paint, Radii,
		Rect, Renderer, Sampling, Scene,
	},
};

struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

const W: u32 = 96;
const H: u32 = 64;
const STRIP: f32 = 4.0;
const SEED: u32 = 3;

/// The old frame: translucent blue over the top half, opaque red below.
fn old_frame(renderer: &mut Renderer, gpu: &Gpu) -> ImageId {
	let mut scene = Scene::new();
	let half = H as f32 / 2.0;
	let blue = Rgba::new(0.0, 0.0, 1.0, 0.5);
	scene.fill(Rect::new(0.0, 0.0, W as f32, half), Radii::ZERO, &Paint::Solid(blue));
	let red = Rgba::new(1.0, 0.0, 0.0, 1.0);
	scene.fill(Rect::new(0.0, half, W as f32, half), Radii::ZERO, &Paint::Solid(red));
	renderer.render_to_texture(gpu, &scene, &mut NoGlyphs, W, H, 1.0, Rgba::TRANSPARENT)
}

/// Translucent green (the new frame) under the melting old frame.
fn melting(image: ImageId, progress: f32) -> Scene {
	let bounds = Rect::new(0.0, 0.0, W as f32, H as f32);
	let mut scene = Scene::new();
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::new(0.0, 1.0, 0.0, 0.5)));
	let params = melt::filter_params(progress, STRIP, SEED);
	let filters = vec![Filter::Custom { kind: melt::filter(), params, aux: None, shape: None }];
	let mut knockout = Layer::new(bounds);
	knockout.filters.clone_from(&filters);
	knockout.blend = BlendMode::DestinationOut;
	scene.push_layer(knockout);
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::BLACK));
	scene.pop_layer();
	let mut frame = Layer::new(bounds);
	frame.filters = filters;
	frame.blend = BlendMode::Plus;
	scene.push_layer(frame);
	scene.image(bounds, Radii::ZERO, image, 1.0, Sampling::Linear);
	scene.pop_layer();
	scene
}

#[test]
fn strips_fall_by_the_computed_offsets_and_replace_what_is_under_them() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let image = old_frame(&mut renderer, &gpu);
	let progress = 0.55;
	let img = renderer.render_to_image(
		&gpu,
		&melting(image, progress),
		&mut NoGlyphs,
		W,
		H,
		1.0,
		Rgba::TRANSPARENT,
	);
	let green = Rgba8([0, 255, 0, 128]);
	let blue = Rgba8([0, 0, 255, 128]);
	let red = Rgba8([255, 0, 0, 255]);
	let close = |a: Rgba8, b: Rgba8| a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= 2);
	let mut fallen = 0;
	for strip in 0..W / STRIP as u32 {
		let off = melt::offset(strip, progress, SEED, H as f32) as u32;
		fallen += u32::from(off > 0);
		let x = strip * STRIP as u32 + 1;
		for y in 0..H {
			let want = if y < off {
				green
			} else if y - off < H / 2 {
				blue
			} else {
				red
			};
			let got = img.pixel(x, y);
			assert!(close(got, want), "strip {strip} (offset {off}) at y {y}: {got:?}, want {want:?}");
		}
	}
	assert!(fallen > 0, "no strip moved at {progress}");
}
