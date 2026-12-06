//! Backdrop sensing: what a sensing layer's statistics say of what lies
//! under it, and that an unchanged backdrop is not sensed again.

use std::sync::Arc;

use parking_lot::Mutex;
use stencil_color::Rgba;
use stencil_gfx::{
	BackdropStats, Filter, Fragment, FragmentId, Gpu, Layer, Paint, Radii, Rect, Renderer, Scene,
	Sense, SenseSink, Sensed,
};

/// A sink collecting what it hears.
fn sink() -> (SenseSink, Arc<Mutex<Vec<Sensed>>>) {
	let got = Arc::new(Mutex::new(Vec::new()));
	let into = Arc::clone(&got);
	(SenseSink::new(move |s| into.lock().push(s)), got)
}

/// `backdrop` drawn, then a sensing layer over `at` (with a backdrop blur
/// when `blur`), rendered; what the layer's sink heard once every request
/// landed.
fn sense(
	renderer: &mut Renderer,
	gpu: &Gpu,
	backdrop: &dyn Fn(&mut Scene),
	blur: bool,
) -> Vec<Sensed> {
	let (sink, got) = sink();
	let mut scene = Scene::new();
	backdrop(&mut scene);
	let at = Rect::new(8.0, 8.0, 48.0, 48.0);
	let mut layer = Layer::new(at);
	layer.sense = Some(Sense { id: 7, sink: sink.clone() });
	if blur {
		layer.backdrop = vec![Filter::Blur(6.0)];
		layer.backdrop_shape = Some((at, Radii::all(8.0)));
	}
	scene.push_layer(layer);
	scene.fill(at, Radii::all(8.0), &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 0.1)));
	scene.pop_layer();
	let _ = renderer.render_to_image(gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, Rgba::BLACK);
	let start = std::time::Instant::now();
	while sink.pending() > 0 {
		assert!(start.elapsed().as_secs() < 10, "the readback never landed");
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	got.lock().clone()
}

struct NoGlyphs;

impl stencil_gfx::GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _: stencil_gfx::GlyphKey) -> Option<stencil_gfx::GlyphImage> {
		None
	}
}

fn stats(heard: &[Sensed]) -> BackdropStats {
	assert_eq!(heard.len(), 1, "one request, one delivery: {heard:?}");
	assert_eq!(heard[0].id, 7);
	heard[0].stats.expect("an opaque backdrop tells")
}

#[test]
fn a_flat_backdrop_is_calm_and_tells_its_color() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let orange = Rgba::new(1.0, 0.5, 0.0, 1.0);
	let s = stats(&sense(
		&mut renderer,
		&gpu,
		&|scene| scene.fill(Rect::new(0.0, 0.0, 64.0, 64.0), Radii::ZERO, &Paint::Solid(orange)),
		false,
	));
	assert!(s.color[0] >= 254 && s.color[1].abs_diff(128) <= 1 && s.color[2] <= 1, "{s:?}");
	// Rec. 709 luminance of (1, 0.214, 0) in linear light.
	assert!((s.luminance - 0.366).abs() < 0.01, "{s:?}");
	assert!(s.spread < 0.01, "{s:?}");
}

#[test]
fn stripes_are_busy_and_halfway_bright() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let stripes = |scene: &mut Scene| {
		scene.fill(Rect::new(0.0, 0.0, 64.0, 64.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
		for y in (0..64).step_by(4) {
			let row = Rect::new(0.0, y as f32, 64.0, 2.0);
			scene.fill(row, Radii::ZERO, &Paint::Solid(Rgba::BLACK));
		}
	};
	// Under a backdrop filter the statistics are of what it reads, before
	// it blurs.
	for blur in [false, true] {
		let s = stats(&sense(&mut Renderer::new(&gpu), &gpu, &stripes, blur));
		assert!((s.luminance - 0.5).abs() < 0.05, "blur {blur}: {s:?}");
		assert!(s.spread > 0.45, "blur {blur}: {s:?}");
	}
	// Planned again unchanged, the backdrop is not sensed again.
	let first = sense(&mut renderer, &gpu, &stripes, false);
	assert_eq!(first.len(), 1);
	assert!(sense(&mut renderer, &gpu, &stripes, false).is_empty(), "an unchanged backdrop");
}

/// A scene builder handed the closure that places the sensing chip.
type Build<'a> = dyn Fn(&mut Scene, &dyn Fn(&mut Scene)) + 'a;

/// Renders in a window cleared to `clear` the scene `build` makes around a
/// sensing chip it places with the closure it is handed; what the chip's
/// sink heard.
fn sense_in(gpu: &Gpu, clear: Rgba, build: &Build<'_>) -> Vec<Sensed> {
	let (sink, got) = sink();
	let mut scene = Scene::new();
	let at = Rect::new(8.0, 8.0, 48.0, 20.0);
	let chip = |scene: &mut Scene| {
		let mut layer = Layer::new(at);
		layer.sense = Some(Sense { id: 7, sink: sink.clone() });
		scene.push_layer(layer);
		scene.fill(at, Radii::all(10.0), &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 0.1)));
		scene.pop_layer();
	};
	build(&mut scene, &chip);
	let _ = Renderer::new(gpu).render_to_image(gpu, &scene, &mut NoGlyphs, 64, 64, 1.0, clear);
	let start = std::time::Instant::now();
	while sink.pending() > 0 {
		assert!(start.elapsed().as_secs() < 10, "the readback never landed");
		std::thread::sleep(std::time::Duration::from_millis(1));
	}
	got.lock().clone()
}

/// A white panel's few blue "glyphs" under the chip: the content of a
/// terminal or list, drawn without a background of its own.
fn glyphs(scene: &mut Scene) {
	let blue = Rgba::new(0.27, 0.39, 0.55, 1.0);
	for (x, y) in [(10.0, 12.0), (30.0, 12.0), (14.0, 20.0)] {
		scene.fill(Rect::new(x, y, 12.0, 3.0), Radii::ZERO, &Paint::Solid(blue));
	}
}

/// A light reading: what `:-stencil-backdrop-light` needs, never dark.
fn assert_light(heard: &[Sensed], case: &str) {
	let s = stats(heard);
	assert!(s.luminance > 0.5, "{case}: {s:?}");
	assert!(s.color.iter().all(|&c| c > 180), "{case}: {s:?}");
}

/// Glyphs on a white window are light whether the chip sits beside them or
/// inside a backdrop root that holds them over transparency (an isolating
/// layer, a retained fragment): the window behind fills what the root
/// leaves transparent, not the glyphs alone.
#[test]
fn glyphs_on_a_white_window_read_light_through_a_backdrop_root() {
	let gpu = Gpu::new().unwrap();
	let window = Rect::new(0.0, 0.0, 64.0, 64.0);
	assert_light(
		&sense_in(&gpu, Rgba::WHITE, &|scene, chip| {
			glyphs(scene);
			chip(scene);
		}),
		"beside",
	);
	assert_light(
		&sense_in(&gpu, Rgba::WHITE, &|scene, chip| {
			let mut layer = Layer::new(window);
			layer.opacity = 0.99;
			scene.push_layer(layer);
			glyphs(scene);
			chip(scene);
			scene.pop_layer();
		}),
		"isolating layer",
	);
	assert_light(
		&sense_in(&gpu, Rgba::WHITE, &|scene, chip| {
			let mut inner = Scene::new();
			glyphs(&mut inner);
			chip(&mut inner);
			let fragment = Arc::new(Fragment {
				id:      FragmentId::next(),
				version: 1,
				size:    window.size(),
				origin:  stencil_math::Vec2::ZERO,
				scene:   inner,
			});
			scene.fragment(window, &fragment);
		}),
		"fragment",
	);
}

/// A window drawing its own rounded corners clears the frame transparent
/// and fills its viewport white itself: a retained fragment's glyphs still
/// read light over that fill, not over the transparent clear.
#[test]
fn glyphs_in_a_fragment_read_light_on_a_window_filling_its_own_ground() {
	let gpu = Gpu::new().unwrap();
	let window = Rect::new(0.0, 0.0, 64.0, 64.0);
	assert_light(
		&sense_in(&gpu, Rgba::TRANSPARENT, &|scene, chip| {
			scene.fill(window, Radii::all(8.0), &Paint::Solid(Rgba::WHITE));
			scene.set_ground(Rgba::WHITE);
			scene.push_clip(window, Radii::all(8.0));
			let mut inner = Scene::new();
			glyphs(&mut inner);
			chip(&mut inner);
			let fragment = Arc::new(Fragment {
				id:      FragmentId::next(),
				version: 1,
				size:    window.size(),
				origin:  stencil_math::Vec2::ZERO,
				scene:   inner,
			});
			scene.fragment(window, &fragment);
			scene.pop_clip();
		}),
		"rounded window",
	);
}

#[test]
fn probe_glass_tone() {
	let gpu = Gpu::new().unwrap();
	let m = [
		[0.57858, -0.12588, -0.01271, 0.0, 0.56],
		[-0.03742, 0.49012, -0.01271, 0.0, 0.56],
		[-0.03742, -0.12588, 0.60329, 0.0, 0.56],
		[0.0, 0.0, 0.0, 1.0, 0.0],
	];
	for scale in [1.0_f32, 3.0] {
		for filters in
			[vec![Filter::Blur(10.0), Filter::ColorMatrix(m)], vec![Filter::ColorMatrix(m)], vec![
				Filter::Blur(10.0),
			]] {
			let mut scene = Scene::new();
			scene.fill(Rect::new(0.0, 0.0, 400.0, 200.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
			let at = Rect::new(38.0, 100.0, 314.0, 56.0);
			let mut layer = Layer::new(at);
			layer.backdrop = filters.clone();
			layer.backdrop_shape = Some((at, Radii::all(28.0)));
			scene.push_layer(layer);
			scene.fill(at, Radii::all(28.0), &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 0.22)));
			scene.pop_layer();
			let w = (400.0 * scale) as u32;
			let h = (200.0 * scale) as u32;
			let img = Renderer::new(&gpu).render_to_image(
				&gpu,
				&scene,
				&mut NoGlyphs,
				w,
				h,
				scale,
				Rgba::WHITE,
			);
			let px = img.pixels[((128.0 * scale) as u32 * w + (195.0 * scale) as u32) as usize];
			eprintln!("scale {scale} {} filters: {px:?}", filters.len());
		}
	}
}
