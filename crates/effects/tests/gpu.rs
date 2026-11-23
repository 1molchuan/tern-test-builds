//! Pixel regressions for the registered GPU effects: color fields,
//! perimeter gradients, analytic lens, ripple, variable blur, snapshot warp
//! and dissolve.
use std::sync::Arc;

use stencil_color::{Rgba, Rgba8};
use stencil_effects::gpu;
use stencil_math::{Mat4, Vec2, Vec3};
use stencil_ui::gfx::*;

struct Blocks;
impl GlyphSource for Blocks {
	fn rasterize(&mut self, _: GlyphKey) -> Option<GlyphImage> {
		Some(GlyphImage {
			width:  4,
			height: 4,
			left:   0,
			top:    4,
			data:   vec![255; 16],
			color:  false,
		})
	}
}
fn draw(gpu: &Gpu, renderer: &mut Renderer, scene: &Scene) -> Image {
	renderer.render_to_image(gpu, scene, &mut Blocks, 96, 64, 1.0, Rgba::TRANSPARENT)
}
const fn shape(rect: Rect) -> Shape {
	Shape { rect, radii: Radii::all(8.0), exponent: 2.0 }
}
fn filtered(filter: Filter, color: Rgba) -> Scene {
	let mut scene = Scene::new();
	let bounds = Rect::new(8.0, 8.0, 48.0, 40.0);
	let mut layer = Layer::new(bounds);
	layer.filters.push(filter);
	scene.push_layer(layer);
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(color));
	scene.pop_layer();
	scene
}
fn near(actual: u8, expected: u8) {
	assert!(actual.abs_diff(expected) <= 3, "{actual} != {expected}");
}
fn lens(lens: gpu::AnalyticLens) -> Filter {
	let mut out = Vec::new();
	gpu::analytic_lens(lens, &mut out);
	out.pop().expect("one lens filter")
}
const fn tiled(mut paint: Paint, tile: Tile) -> Paint {
	paint.set_tile(tile);
	paint
}

#[test]
fn transformed_shared_shape_clips_content_and_backdrop() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let bounds = Rect::new(0.0, 0.0, 24.0, 24.0);
	let set = ShapeSet::new(vec![shape(bounds)], 0.0);
	let mut scene = Scene::new();
	scene.fill(
		Rect::new(0.0, 0.0, 96.0, 64.0),
		Radii::ZERO,
		&Paint::Solid(Rgba::new(1.0, 0.0, 0.0, 1.0)),
	);
	let mut layer = Layer::new(bounds);
	layer.transform = Mat4::from_translation(Vec3::new(24.0, 16.0, 0.0))
		* Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
	layer.shape = Some(set.clone());
	layer.backdrop = vec![
		lens(gpu::AnalyticLens { shape: set, strength: Vec3::ZERO, band: 5.0, pre_blur: 0.0 }),
		Filter::Brightness(0.25),
	];
	scene.push_layer(layer);
	scene.fill(Rect::new(0.0, 10.0, 24.0, 4.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	scene.pop_layer();
	let image = draw(&gpu, &mut renderer, &scene);
	assert_eq!(image.pixel(24, 16), Rgba8([255, 0, 0, 255]));
	near(image.pixel(48, 22).0[0], 64);
	assert_eq!(image.pixel(48, 28), Rgba8([255; 4]));
}

#[test]
fn procedural_paints_animate_field_and_perimeter() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let make = |time| {
		let mut scene = Scene::new();
		scene.fill(
			Rect::new(0.0, 0.0, 64.0, 64.0),
			Radii::ZERO,
			&gpu::color_field(&gpu::ColorField {
				time,
				anchors: Arc::from([gpu::ColorAnchor {
					position:  Vec2::new(24.0, 24.0),
					radius:    12.0,
					color:     Rgba::WHITE,
					amplitude: Vec2::new(18.0, 0.0),
					frequency: Vec2::new(1.0, 0.0),
					phase:     Vec2::ZERO,
				}]),
			}),
		);
		scene
	};
	let first = draw(&gpu, &mut renderer, &make(0.0));
	let moved = draw(&gpu, &mut renderer, &make(std::f32::consts::FRAC_PI_2));
	assert!(first.pixel(24, 24).0[3] > 240 && moved.pixel(24, 24).0[3] == 0);
	let perimeter = |phase| {
		let mut scene = Scene::new();
		let rect = Rect::new(0.0, 0.0, 40.0, 40.0);
		scene.ring(
			rect,
			Radii::all(6.0),
			4.0,
			&gpu::perimeter(&gpu::Perimeter {
				rect,
				radii: Radii::all(6.0),
				phase,
				stops: vec![
					Stop { offset: 0.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
					Stop { offset: 0.5, color: Rgba::new(0.0, 0.0, 1.0, 1.0) },
					Stop { offset: 1.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
				],
			}),
		);
		scene
	};
	assert_ne!(
		draw(&gpu, &mut renderer, &perimeter(0.0)).pixel(20, 1),
		draw(&gpu, &mut renderer, &perimeter(0.5)).pixel(20, 1)
	);
}

#[test]
fn procedural_tiles_repeat_in_rectangles_and_glyph_ink() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let tile = Tile {
		origin:  Vec2::new(4.0, 0.0),
		size:    Size::new(16.0, 16.0),
		repeat:  [true; 2],
		spacing: Vec2::splat(0.0),
	};
	let paints = [
		tiled(
			gpu::color_field(&gpu::ColorField {
				time:    0.0,
				anchors: Arc::from([gpu::ColorAnchor {
					position:  Vec2::new(4.0, 4.0),
					radius:    5.0,
					color:     Rgba::WHITE,
					amplitude: Vec2::ZERO,
					frequency: Vec2::ZERO,
					phase:     Vec2::ZERO,
				}]),
			}),
			tile,
		),
		tiled(
			gpu::perimeter(&gpu::Perimeter {
				rect:  Rect::new(0.0, 0.0, 16.0, 16.0),
				radii: Radii::all(2.0),
				phase: 0.0,
				stops: vec![
					Stop { offset: 0.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
					Stop { offset: 0.5, color: Rgba::new(0.0, 0.0, 1.0, 1.0) },
					Stop { offset: 1.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
				],
			}),
			tile,
		),
	];
	for paint in paints {
		let mut scene = Scene::new();
		scene.fill(Rect::new(-8.0, 0.0, 80.0, 48.0), Radii::ZERO, &paint);
		let image = draw(&gpu, &mut renderer, &scene);
		assert_eq!(image.pixel(1, 5), image.pixel(17, 5), "tile repeats after negative origin");
		assert_ne!(image.pixel(1, 5), image.pixel(9, 5), "tile contains varying paint");
		scene.clear();
		scene.glyphs(
			&[GlyphInstance { key: GlyphKey(1), x: 8.0, y: 8.0 }, GlyphInstance {
				key: GlyphKey(1),
				x:   24.0,
				y:   8.0,
			}],
			&paint,
		);
		let image = draw(&gpu, &mut renderer, &scene);
		assert!(image.pixel(9, 5).0[3] > 0);
		assert_eq!(image.pixel(9, 5), image.pixel(25, 5), "glyph coverage preserves paint tiling");
	}
}

#[test]
fn single_stop_perimeter_tiles_keep_no_repeat_boundaries_and_space_gaps() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let tile = Tile {
		origin:  Vec2::new(4.0, 4.0),
		size:    Size::new(8.0, 8.0),
		repeat:  [true, false],
		spacing: Vec2::new(4.0, 0.0),
	};
	let paint = tiled(
		gpu::perimeter(&gpu::Perimeter {
			rect:  Rect::new(0.0, 0.0, 8.0, 8.0),
			radii: Radii::ZERO,
			stops: vec![Stop { offset: 0.0, color: Rgba::WHITE }],
			phase: 0.0,
		}),
		tile,
	);
	let mut scene = Scene::new();
	scene.fill(Rect::new(0.0, 0.0, 64.0, 48.0), Radii::ZERO, &paint);
	let image = draw(&gpu, &mut renderer, &scene);
	assert_eq!(image.pixel(6, 6).0[3], 255);
	assert_eq!(image.pixel(13, 6).0[3], 0, "space gap");
	assert_eq!(image.pixel(18, 6).0[3], 255, "next repeated tile");
	assert_eq!(image.pixel(6, 2).0[3], 0, "before nonrepeated y tile");
	assert_eq!(image.pixel(6, 14).0[3], 0, "after nonrepeated y tile");
}

#[test]
fn variable_blur_samples_mask_and_invalidates_on_mask_update() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let mask = renderer.upload_image(&gpu, &ImageData {
		width:  2,
		height: 1,
		format: ImageFormat::A8,
		bytes:  vec![0, 255],
	});
	let mut scene = Scene::new();
	let mut layer = Layer::new(Rect::new(0.0, 0.0, 64.0, 48.0));
	layer.filters.push(gpu::variable_blur(mask, 4.0, None));
	scene.push_layer(layer);
	for x in [8.0, 48.0] {
		scene.fill(Rect::new(x, 20.0, 8.0, 8.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	}
	scene.pop_layer();
	let before = draw(&gpu, &mut renderer, &scene);
	assert_eq!(before.pixel(10, 18).0[3], 0);
	assert!(before.pixel(50, 18).0[3] > 5);
	renderer.update_image(&gpu, mask, ImageRegion { x: 0, y: 0, width: 2, height: 1 }, &[0, 0], 2);
	let after = draw(&gpu, &mut renderer, &scene);
	assert_eq!(after.pixel(50, 18).0[3], 0);
	assert_eq!(after.pixel(50, 22).0[3], 255);
}

#[test]
fn variable_blur_uses_rgba_alpha_not_luminance() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let rgba = renderer.upload_image(&gpu, &ImageData {
		width:  1,
		height: 1,
		format: ImageFormat::Rgba8Premul,
		bytes:  vec![0, 0, 0, 255],
	});
	let a8 = renderer.upload_image(&gpu, &ImageData {
		width:  1,
		height: 1,
		format: ImageFormat::A8,
		bytes:  vec![255],
	});
	let make = |mask| {
		let mut scene = Scene::new();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 48.0, 48.0));
		layer.filters.push(gpu::variable_blur(mask, 3.0, None));
		scene.push_layer(layer);
		scene.fill(Rect::new(20.0, 20.0, 8.0, 8.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
		scene.pop_layer();
		scene
	};
	let black_opaque_mask = draw(&gpu, &mut renderer, &make(rgba));
	let coverage_mask = draw(&gpu, &mut renderer, &make(a8));
	assert_eq!(black_opaque_mask, coverage_mask);
	assert!(coverage_mask.pixel(18, 24).0[3] > 0);
}

#[test]
fn analytic_lens_zero_strength_and_ripple_prefront_preserve_partial_alpha() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let color = Rgba::new(0.8, 0.2, 0.1, 0.5);
	let zero = lens(gpu::AnalyticLens {
		shape:    ShapeSet::new(vec![shape(Rect::new(8.0, 8.0, 48.0, 40.0))], 0.0),
		strength: Vec3::ZERO,
		band:     8.0,
		pre_blur: 0.0,
	});
	let ripple = gpu::ripple(gpu::Ripple {
		center:    Vec2::new(32.0, 32.0),
		time:      0.0,
		amplitude: 8.0,
		frequency: 16.0,
		decay:     3.0,
		speed:     100.0,
	});
	for filter in [zero, ripple] {
		let p = draw(&gpu, &mut renderer, &filtered(filter, color))
			.pixel(32, 32)
			.0;
		near(p[0], 204);
		near(p[1], 51);
		near(p[3], 128);
	}
}

#[test]
fn nonzero_lens_and_ripple_move_pixels_and_damage_cached_layers() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let bounds = Rect::new(8.0, 8.0, 64.0, 48.0);
	let make = |filter: Option<Filter>| {
		let mut scene = Scene::new();
		let mut layer = Layer::new(bounds);
		layer.filters.extend(filter);
		scene.push_layer(layer);
		for x in 0..16 {
			scene.fill(
				Rect::new(8.0 + x as f32 * 4.0, 8.0, 2.0, 48.0),
				Radii::ZERO,
				&Paint::Solid(Rgba::WHITE),
			);
		}
		scene.pop_layer();
		scene
	};
	let baseline = draw(&gpu, &mut renderer, &make(None));
	for filter in [
		lens(gpu::AnalyticLens {
			shape:    ShapeSet::new(vec![shape(bounds)], 0.0),
			strength: Vec3::new(4.0, 7.0, 10.0),
			band:     16.0,
			pre_blur: 0.0,
		}),
		gpu::ripple(gpu::Ripple {
			center:    Vec2::new(40.0, 32.0),
			time:      0.4,
			amplitude: 6.0,
			frequency: 18.0,
			decay:     0.5,
			speed:     150.0,
		}),
	] {
		let scene = make(Some(filter));
		let actual = draw(&gpu, &mut renderer, &scene);
		assert_ne!(actual, baseline);
		let mut fresh = Renderer::new(&gpu);
		assert_eq!(
			actual,
			draw(&gpu, &mut fresh, &scene),
			"cached damage agrees with complete redraw"
		);
		assert_eq!(actual, draw(&gpu, &mut renderer, &scene), "stable frame can reuse raster");
	}
}

#[test]
fn snapshot_warp_reaches_external_target_and_dissolve_endpoints() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let target = Rect::new(72.0, 28.0, 8.0, 8.0);
	let initial =
		draw(&gpu, &mut renderer, &filtered(gpu::snapshot_warp(0.0, target, 0.35), Rgba::WHITE));
	assert_eq!(initial.pixel(20, 20).0[3], 255);
	let middle =
		draw(&gpu, &mut renderer, &filtered(gpu::snapshot_warp(0.75, target, 0.35), Rgba::WHITE));
	let straight =
		draw(&gpu, &mut renderer, &filtered(gpu::snapshot_warp(0.75, target, 0.0), Rgba::WHITE));
	assert_ne!(middle, straight, "author-selected curvature changes pixels");
	assert!(
		(56..84).any(|x| (8..48).any(|y| middle.pixel(x, y).0[3] > 128)),
		"warped output extends beyond original source bounds"
	);
	for filter in [gpu::snapshot_warp(1.0, target, 0.35), gpu::dissolve(1.0, 1)] {
		let image = draw(&gpu, &mut renderer, &filtered(filter, Rgba::WHITE));
		assert!((0..96).all(|x| (0..64).all(|y| image.pixel(x, y).0[3] == 0)));
	}
	let intact = draw(&gpu, &mut renderer, &filtered(gpu::dissolve(0.0, 1), Rgba::WHITE));
	assert_eq!(intact.pixel(20, 20).0[3], 255);
	let a = draw(&gpu, &mut renderer, &filtered(gpu::dissolve(0.5, 7), Rgba::WHITE));
	let b = draw(&gpu, &mut renderer, &filtered(gpu::dissolve(0.5, 7), Rgba::WHITE));
	assert_eq!(a, b);
	let gone = (8..56).filter(|&x| a.pixel(x, 20).0[3] == 0).count();
	assert!(gone > 0 && gone < 48);
}

#[test]
fn scene_image_revisions_track_only_sampled_resources() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let image = ImageData { width: 1, height: 1, format: ImageFormat::A8, bytes: vec![255] };
	let sampled = renderer.upload_image(&gpu, &image);
	let unrelated = renderer.upload_image(&gpu, &image);
	let mut scene = Scene::new();
	let mut layer = Layer::new(Rect::new(0.0, 0.0, 16.0, 16.0));
	layer.filters.push(gpu::variable_blur(sampled, 2.0, None));
	scene.push_layer(layer);
	scene.fill(Rect::new(4.0, 4.0, 8.0, 8.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	scene.pop_layer();
	let versions = |renderer: &Renderer| {
		scene
			.image_dependencies()
			.map(|id| (id, renderer.image_version(id)))
			.collect::<Vec<_>>()
	};
	let before = versions(&renderer);
	let region = ImageRegion { x: 0, y: 0, width: 1, height: 1 };
	renderer.update_image(&gpu, unrelated, region, &[0], 1);
	assert_eq!(before, versions(&renderer), "unrelated upload does not invalidate capture");
	renderer.update_image(&gpu, sampled, region, &[0], 1);
	assert_ne!(before, versions(&renderer), "sampled mask update invalidates capture");
	renderer.remove_image(sampled);
	assert_eq!(renderer.image_version(sampled), None);
}
