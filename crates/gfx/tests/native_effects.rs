//! Pixel regressions for retained analytic geometry and animated effects.
use std::sync::Arc;

use glam::{Mat4, Vec3};
use stencil_color::{Rgba, Rgba8};
use stencil_gfx::*;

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

#[test]
fn smooth_shape_neck_and_unbounded_shape_count_reach_gpu() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let shapes: Arc<[Shape]> = (0..10)
		.map(|i| shape(Rect::new(4.0 + i as f32 * 9.0, 16.0, 7.0, 24.0)))
		.collect();
	let make = |smoothness| {
		let mut s = Scene::new();
		s.fill_shape(&ShapeSet::new(shapes.clone(), smoothness), &Paint::Solid(Rgba::WHITE));
		s
	};
	let hard = draw(&gpu, &mut renderer, &make(0.0));
	let soft = draw(&gpu, &mut renderer, &make(12.0));
	assert!(hard.pixel(12, 28).0[3] < 10);
	assert!(soft.pixel(12, 28).0[3] > 240, "smooth union fills neck");
	assert!(hard.pixel(88, 28).0[3] > 240, "tenth shape is not truncated");
}

#[test]
fn squircle_corner_differs_from_circle_without_changing_center() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let make = |exponent| {
		let mut scene = Scene::new();
		scene.fill_shape(
			&ShapeSet::new(
				vec![Shape {
					rect: Rect::new(8.0, 8.0, 40.0, 40.0),
					radii: Radii::all(20.0),
					exponent,
				}],
				0.0,
			),
			&Paint::Solid(Rgba::WHITE),
		);
		scene
	};
	let circular = draw(&gpu, &mut renderer, &make(2.0));
	let squircle = draw(&gpu, &mut renderer, &make(4.0));
	assert_eq!(circular.pixel(12, 12).0[3], 0);
	assert!(squircle.pixel(12, 12).0[3] > 240);
	assert_eq!(circular.pixel(28, 28), squircle.pixel(28, 28));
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
		Filter::AnalyticLens(AnalyticLens {
			shape:    set,
			strength: [0.0; 3],
			band:     5.0,
			pre_blur: 0.0,
		}),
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
fn matrix_bias_uses_straight_rgba_and_preserves_step_clamping() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let rows =
		[[0.0, 0.0, 0.0, 0.0, 0.8], [0.0, 0.0, 0.0, 0.0, 0.2], [0.0; 5], [0.0, 0.0, 0.0, 0.5, 0.0]];
	let image = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::ColorMatrix(rows), Rgba::new(1.0, 0.0, 0.0, 0.5)),
	);
	let p = image.pixel(24, 24).0;
	near(p[0], 204);
	near(p[1], 51);
	near(p[3], 64);
	let mut scene = Scene::new();
	let mut layer = Layer::new(Rect::new(0.0, 0.0, 32.0, 32.0));
	layer.filters = vec![
		Filter::ColorMatrix([[2.0, 0.0, 0.0, 0.0, 0.0], [0.0; 5], [0.0; 5], [
			0.0, 0.0, 0.0, 1.0, 0.0,
		]]),
		Filter::ColorMatrix([[1.0, 0.0, 0.0, 0.0, -0.5], [0.0; 5], [0.0; 5], [
			0.0, 0.0, 0.0, 1.0, 0.0,
		]]),
	];
	scene.push_layer(layer);
	scene.fill(
		Rect::new(0.0, 0.0, 32.0, 32.0),
		Radii::ZERO,
		&Paint::Solid(Rgba::new(0.75, 0.0, 0.0, 1.0)),
	);
	scene.pop_layer();
	near(draw(&gpu, &mut renderer, &scene).pixel(16, 16).0[0], 128);
}

#[test]
fn matrix_alpha_bias_generates_and_invalidates_empty_layer_pixels() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	for alpha in [0.5, 1.0, 0.0] {
		let mut scene = Scene::new();
		let mut layer = Layer::new(Rect::new(8.0, 8.0, 16.0, 16.0));
		layer
			.filters
			.push(Filter::ColorMatrix([[0.0, 0.0, 0.0, 0.0, 1.0], [0.0; 5], [0.0; 5], [
				0.0, 0.0, 0.0, 0.0, alpha,
			]]));
		scene.push_layer(layer);
		scene.pop_layer();
		near(draw(&gpu, &mut renderer, &scene).pixel(16, 16).0[3], (alpha * 255.0) as u8);
	}
}

#[test]
fn procedural_paints_interpolate_mesh_and_animate_field_and_perimeter() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let mut scene = Scene::new();
	scene.fill(
		Rect::new(0.0, 0.0, 40.0, 40.0),
		Radii::ZERO,
		&Paint::Mesh(Mesh {
			vertices:  Arc::from([
				MeshVertex { position: [0.0, 0.0], color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
				MeshVertex { position: [40.0, 0.0], color: Rgba::new(0.0, 1.0, 0.0, 1.0) },
				MeshVertex { position: [0.0, 40.0], color: Rgba::new(0.0, 0.0, 1.0, 1.0) },
			]),
			triangles: Arc::from([[0, 1, 2]]),
			tile:      None,
		}),
	);
	let image = draw(&gpu, &mut renderer, &scene);
	let p = image.pixel(10, 10).0;
	assert!(p[0] > p[1] && p[1] > 50 && p[2] > 50);
	assert_eq!(image.pixel(35, 35).0[3], 0);
	let make = |time| {
		let mut scene = Scene::new();
		scene.fill(
			Rect::new(0.0, 0.0, 64.0, 64.0),
			Radii::ZERO,
			&Paint::ColorField(ColorField {
				time,
				tile: None,
				anchors: Arc::from([ColorAnchor {
					position:  [24.0, 24.0],
					radius:    12.0,
					color:     Rgba::WHITE,
					amplitude: [18.0, 0.0],
					frequency: [1.0, 0.0],
					phase:     [0.0; 2],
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
			&Paint::Perimeter(Perimeter {
				rect,
				radii: Radii::all(6.0),
				phase,
				tile: None,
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
	let tile = Some(Tile {
		origin:  [4.0, 0.0],
		size:    [16.0, 16.0],
		repeat:  [true; 2],
		spacing: [0.0; 2],
	});
	let paints = [
		Paint::ColorField(ColorField {
			time: 0.0,
			tile,
			anchors: Arc::from([ColorAnchor {
				position:  [4.0, 4.0],
				radius:    5.0,
				color:     Rgba::WHITE,
				amplitude: [0.0; 2],
				frequency: [0.0; 2],
				phase:     [0.0; 2],
			}]),
		}),
		Paint::Mesh(Mesh {
			tile,
			vertices: Arc::from([
				MeshVertex { position: [0.0, 0.0], color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
				MeshVertex { position: [16.0, 0.0], color: Rgba::new(0.0, 1.0, 0.0, 1.0) },
				MeshVertex { position: [0.0, 16.0], color: Rgba::new(0.0, 0.0, 1.0, 1.0) },
			]),
			triangles: Arc::from([[0, 1, 2]]),
		}),
		Paint::Perimeter(Perimeter {
			rect: Rect::new(0.0, 0.0, 16.0, 16.0),
			radii: Radii::all(2.0),
			phase: 0.0,
			tile,
			stops: vec![
				Stop { offset: 0.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
				Stop { offset: 0.5, color: Rgba::new(0.0, 0.0, 1.0, 1.0) },
				Stop { offset: 1.0, color: Rgba::new(1.0, 0.0, 0.0, 1.0) },
			],
		}),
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
fn single_stop_tiles_keep_no_repeat_boundaries_and_space_gaps() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let tile = Some(Tile {
		origin:  [4.0, 4.0],
		size:    [8.0, 8.0],
		repeat:  [true, false],
		spacing: [4.0, 0.0],
	});
	for paint in [
		Paint::Linear(LinearGradient {
			start: [0.0; 2],
			end: [8.0, 0.0],
			stops: vec![Stop { offset: 0.0, color: Rgba::WHITE }],
			repeating: false,
			tile,
		}),
		Paint::Perimeter(Perimeter {
			rect: Rect::new(0.0, 0.0, 8.0, 8.0),
			radii: Radii::ZERO,
			stops: vec![Stop { offset: 0.0, color: Rgba::WHITE }],
			phase: 0.0,
			tile,
		}),
	] {
		let mut scene = Scene::new();
		scene.fill(Rect::new(0.0, 0.0, 64.0, 48.0), Radii::ZERO, &paint);
		let image = draw(&gpu, &mut renderer, &scene);
		assert_eq!(image.pixel(6, 6).0[3], 255);
		assert_eq!(image.pixel(13, 6).0[3], 0, "space gap");
		assert_eq!(image.pixel(18, 6).0[3], 255, "next repeated tile");
		assert_eq!(image.pixel(6, 2).0[3], 0, "before nonrepeated y tile");
		assert_eq!(image.pixel(6, 14).0[3], 0, "after nonrepeated y tile");
	}
}

#[test]
fn glyph_effects_move_ink_and_blur_without_affecting_missing_entries() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let make = |blur| {
		let mut scene = Scene::new();
		scene.glyphs_effects(
			&[GlyphInstance { key: GlyphKey(1), x: 8.0, y: 16.0 }, GlyphInstance {
				key: GlyphKey(2),
				x:   40.0,
				y:   16.0,
			}],
			&[GlyphEffect { offset: [8.0, 0.0], scale: [2.0, 1.0], opacity: 0.5, blur }],
			&Paint::Solid(Rgba::WHITE),
		);
		scene
	};
	let sharp = draw(&gpu, &mut renderer, &make(0.0));
	assert_eq!(sharp.pixel(9, 13).0[3], 0);
	near(sharp.pixel(16, 13).0[3], 128);
	assert_eq!(sharp.pixel(41, 13).0[3], 255);
	let blurred = draw(&gpu, &mut renderer, &make(2.0));
	assert!(blurred.pixel(12, 13).0[3] > 0);
	assert_eq!(blurred.pixel(41, 13).0[3], 255);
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
	layer
		.filters
		.push(Filter::VariableBlur { mask, sigma: 4.0, area: None });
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
		layer
			.filters
			.push(Filter::VariableBlur { mask, sigma: 3.0, area: None });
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
	let lens = Filter::AnalyticLens(AnalyticLens {
		shape:    ShapeSet::new(vec![shape(Rect::new(8.0, 8.0, 48.0, 40.0))], 0.0),
		strength: [0.0; 3],
		band:     8.0,
		pre_blur: 0.0,
	});
	let ripple = Filter::Ripple {
		center:    [32.0, 32.0],
		time:      0.0,
		amplitude: 8.0,
		frequency: 16.0,
		decay:     3.0,
		speed:     100.0,
	};
	for filter in [lens, ripple] {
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
		Filter::AnalyticLens(AnalyticLens {
			shape:    ShapeSet::new(vec![shape(bounds)], 0.0),
			strength: [4.0, 7.0, 10.0],
			band:     16.0,
			pre_blur: 0.0,
		}),
		Filter::Ripple {
			center:    [40.0, 32.0],
			time:      0.4,
			amplitude: 6.0,
			frequency: 18.0,
			decay:     0.5,
			speed:     150.0,
		},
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
	let initial = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::SnapshotWarp { progress: 0.0, target, curvature: 0.35 }, Rgba::WHITE),
	);
	assert_eq!(initial.pixel(20, 20).0[3], 255);
	let middle = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::SnapshotWarp { progress: 0.75, target, curvature: 0.35 }, Rgba::WHITE),
	);
	let straight = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::SnapshotWarp { progress: 0.75, target, curvature: 0.0 }, Rgba::WHITE),
	);
	assert_ne!(middle, straight, "author-selected curvature changes pixels");
	assert!(
		(56..84).any(|x| (8..48).any(|y| middle.pixel(x, y).0[3] > 128)),
		"warped output extends beyond original source bounds"
	);
	for filter in
		[Filter::SnapshotWarp { progress: 1.0, target, curvature: 0.35 }, Filter::Dissolve {
			progress: 1.0,
			seed:     1,
		}] {
		let image = draw(&gpu, &mut renderer, &filtered(filter, Rgba::WHITE));
		assert!((0..96).all(|x| (0..64).all(|y| image.pixel(x, y).0[3] == 0)));
	}
	let intact = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::Dissolve { progress: 0.0, seed: 1 }, Rgba::WHITE),
	);
	assert_eq!(intact.pixel(20, 20).0[3], 255);
	let a = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::Dissolve { progress: 0.5, seed: 7 }, Rgba::WHITE),
	);
	let b = draw(
		&gpu,
		&mut renderer,
		&filtered(Filter::Dissolve { progress: 0.5, seed: 7 }, Rgba::WHITE),
	);
	assert_eq!(a, b);
	let gone = (8..56).filter(|&x| a.pixel(x, 20).0[3] == 0).count();
	assert!(gone > 0 && gone < 48);
}

#[test]
fn destination_in_masks_empty_pixels_and_preserves_parent_clip() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let bounds = Rect::new(8.0, 8.0, 64.0, 48.0);
	let ink = Rect::new(16.0, 16.0, 16.0, 16.0);
	let make = |opacity, ink_alpha| {
		let mut scene = Scene::new();
		scene.fill(Rect::new(0.0, 0.0, 96.0, 64.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
		scene.push_clip(Rect::new(8.0, 8.0, 48.0, 48.0), Radii::ZERO);
		let mut mask = Layer::new(bounds);
		mask.blend = BlendMode::DestinationIn;
		mask.opacity = opacity;
		mask.clip = Some((ink, Radii::ZERO));
		scene.push_layer(mask);
		if ink_alpha > 0.0 {
			scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, ink_alpha)));
		}
		scene.pop_layer();
		scene.pop_clip();
		scene
	};
	let initial = draw(&gpu, &mut renderer, &make(0.5, 0.5));
	near(initial.pixel(24, 24).0[3], 64);
	assert_eq!(initial.pixel(40, 24).0[3], 0, "transparent mask pixels erase the parent");
	assert_eq!(initial.pixel(60, 24).0[3], 255, "parent clip is neutral outside its bounds");
	assert_eq!(initial.pixel(4, 24).0[3], 255, "mask bounds do not erase outside the group");
	for scene in [make(1.0, 0.0), make(0.0, 1.0)] {
		let actual = draw(&gpu, &mut renderer, &scene);
		assert_eq!(actual.pixel(24, 24).0[3], 0, "empty and zero-opacity masks still erase");
		let mut fresh = Renderer::new(&gpu);
		assert_eq!(actual, draw(&gpu, &mut fresh, &scene), "full mask bounds participate in damage");
	}
}

#[test]
fn luminance_mask_preserves_translucent_coverage_and_group_opacity() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let bounds = Rect::new(8.0, 8.0, 64.0, 48.0);
	let mut scene = Scene::new();
	let mut group = Layer::new(bounds);
	group.opacity = 0.5;
	scene.push_layer(group);
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	let mut mask = Layer::new(bounds);
	mask.blend = BlendMode::DestinationIn;
	mask.filters.push(Filter::LuminanceToAlpha);
	scene.push_layer(mask);
	scene.fill(
		Rect::new(16.0, 16.0, 16.0, 16.0),
		Radii::ZERO,
		&Paint::Solid(Rgba::new(1.0, 0.0, 0.0, 0.5)),
	);
	scene.pop_layer();
	scene.pop_layer();
	let image = draw(&gpu, &mut renderer, &scene);
	near(image.pixel(24, 24).0[3], 14);
	assert_eq!(image.pixel(40, 24).0[3], 0);
}

#[test]
fn monochrome_inks_dark_parts_knocks_out_light_ones_and_keeps_edge_weight() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let ink = Rgba::new(0.0, 1.0, 0.0, 1.0);
	let mut make = |knockout, stroke| {
		let mut scene = Scene::new();
		let mut layer = Layer::new(Rect::new(0.0, 0.0, 96.0, 64.0));
		layer
			.filters
			.push(Filter::Monochrome { ink, knockout, stroke });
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
		draw(&gpu, &mut renderer, &scene)
	};
	let image = make(1.0, 0.0);
	let dark = image.pixel(16, 32).0;
	assert_eq!((dark[0], dark[1], dark[3]), (0, 255, 255), "dark parts take the ink");
	assert_eq!(image.pixel(36, 32).0[3], 0, "white drops out");
	near(image.pixel(56, 32).0[3], 128);
	near(image.pixel(76, 32).0[3], 128);
	// A partial knockout keeps light parts' share; edges keep their weight.
	let image = make(0.6, 0.0);
	near(image.pixel(36, 32).0[3], 102);
	near(image.pixel(56, 32).0[3], 179);
	near(image.pixel(76, 32).0[3], 128);
	// A stroke keeps the silhouette's edge in full ink, a white shape's too.
	let image = make(1.0, 2.0);
	assert_eq!(image.pixel(28, 32).0[3], 255, "the white shape's left edge");
	assert_eq!(image.pixel(36, 32).0[3], 0, "its middle drops out");
	assert_eq!(image.pixel(36, 8).0[3], 255, "its top edge");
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
	layer
		.filters
		.push(Filter::VariableBlur { mask: sampled, sigma: 2.0, area: None });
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

#[test]
fn scene_image_lease_survives_external_drop_then_retires() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let id = renderer.upload_image(&gpu, &ImageData {
		width:  1,
		height: 1,
		format: ImageFormat::Rgba8Premul,
		bytes:  vec![255; 4],
	});
	let lease = renderer.retire_image_on_drop(id);
	let mut scene = Scene::new();
	scene.retain_image(&lease);
	scene.image(Rect::new(0.0, 0.0, 16.0, 16.0), Radii::ZERO, id, 1.0, Sampling::Linear);
	drop(lease);
	assert_eq!(draw(&gpu, &mut renderer, &scene).pixel(8, 8).0[3], 255);
	scene.clear();
	scene.image(Rect::new(0.0, 0.0, 16.0, 16.0), Radii::ZERO, id, 1.0, Sampling::Linear);
	assert_eq!(draw(&gpu, &mut renderer, &scene).pixel(8, 8).0[3], 0);
}
