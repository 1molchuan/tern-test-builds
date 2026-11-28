//! Spatial filter plane mapping through full-window effects on transformed
//! layers and backdrops. Backdrops exercise the full plane homographies;
//! layer filters run in the layer's own raster space before compositing.

use std::sync::Arc;

use stencil_color::Rgba;
use stencil_effects::gpu;
use stencil_gfx::{
	Filter, Fragment, FragmentId, Gpu, ImageId, Layer, Paint, Radii, Rect, Renderer, Scene, Shape,
	ShapeSet, Size,
};
use stencil_math::{Mat4, Vec2, Vec3};

use crate::harness::Case;

const SIZE: [u32; 2] = [2560, 1600];
const WINDOW: Rect = Rect::new(0.0, 0.0, 1280.0, 800.0);

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::scene("gfx_filter_spatial.ripple_layer", SIZE, |_, _| layer(rotated(), repeat(ripple)))
			.scale(2.0),
		Case::scene("gfx_filter_spatial.ripple_backdrop", SIZE, |_, _| {
			backdrop(perspective(), repeat(ripple))
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.ripple_horizon", SIZE, |_, _| {
			backdrop(horizon(), vec![ripple()])
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.dissolve_backdrop", SIZE, |_, _| {
			backdrop(perspective(), repeat(|| gpu::dissolve(0.4, 7)))
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.warp_layer", SIZE, |_, _| layer(rotated(), vec![warp()]))
			.scale(2.0),
		Case::scene("gfx_filter_spatial.warp_backdrop", SIZE, |_, _| {
			backdrop(perspective(), vec![warp()])
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.warp_horizon", SIZE, |_, _| {
			backdrop(horizon(), vec![warp()])
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.blur_layer", SIZE, |gpu, renderer| {
			layer(rotated(), vec![gpu::variable_blur(ramp(gpu, renderer), 3.0, None)])
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.blur_backdrop", SIZE, |gpu, renderer| {
			backdrop(perspective(), vec![gpu::variable_blur(ramp(gpu, renderer), 3.0, None)])
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.blur_crop", SIZE, |gpu, renderer| {
			crop_blur(ramp(gpu, renderer))
		})
		.scale(2.0),
		Case::scene("gfx_filter_spatial.lens_backdrop", SIZE, |_, _| backdrop_lens(rotated()))
			.scale(2.0),
		Case::scene("gfx_filter_spatial.lens_perspective", SIZE, |_, _| backdrop_lens(perspective()))
			.scale(2.0),
	]
}

/// Repeated full-window passes amortize content rasterization and compositing.
fn repeat(filter: impl Fn() -> Filter) -> Vec<Filter> {
	(0..8).map(|_| filter()).collect()
}

/// A horizontal 0..1 blur amount ramp.
fn ramp(gpu: &Gpu, renderer: &mut Renderer) -> ImageId {
	renderer.upload_image(gpu, &stencil_gfx::ImageData {
		width:  2,
		height: 1,
		format: stencil_gfx::ImageFormat::A8,
		bytes:  vec![0, 255],
	})
}

fn ripple() -> Filter {
	gpu::ripple(gpu::Ripple {
		center:    Vec2::new(640.0, 400.0),
		time:      2.0,
		amplitude: 6.0,
		frequency: 9.0,
		decay:     0.2,
		speed:     450.0,
	})
}

fn warp() -> Filter {
	gpu::snapshot_warp(0.5, Rect::new(1000.0, 650.0, 100.0, 60.0), 0.35)
}

fn rotated() -> Mat4 {
	Mat4::from_translation(Vec3::new(640.0, 400.0, 0.0))
		* Mat4::from_rotation_z(0.08)
		* Mat4::from_translation(Vec3::new(-640.0, -400.0, 0.0))
}

fn perspective() -> Mat4 {
	let project = Mat4::from_cols(
		stencil_math::Vec4::new(1.0, 0.0, 0.0, 0.00012),
		stencil_math::Vec4::Y,
		stencil_math::Vec4::Z,
		stencil_math::Vec4::W,
	);
	Mat4::from_translation(Vec3::new(640.0, 400.0, 0.0))
		* Mat4::from_rotation_y(0.25)
		* project
		* Mat4::from_translation(Vec3::new(-640.0, -400.0, 0.0))
}

/// The inverse horizon crosses the backdrop's rectangular raster outside its
/// projected shape, exercising the nonpositive homogeneous-divisor path.
fn horizon() -> Mat4 {
	let project = Mat4::from_cols(
		stencil_math::Vec4::X,
		stencil_math::Vec4::new(0.0, 1.0, 0.0, 0.0018),
		stencil_math::Vec4::Z,
		stencil_math::Vec4::W,
	);
	Mat4::from_translation(Vec3::new(640.0, 400.0, 0.0))
		* Mat4::from_rotation_z(0.6)
		* project
		* Mat4::from_translation(Vec3::new(-640.0, -400.0, 0.0))
}

/// Colorful stripes and cards so subpixel sample changes are visible.
fn content(scene: &mut Scene) {
	for i in 0..64u16 {
		let t = f32::from(i) / 64.0;
		scene.fill(
			Rect::new(f32::from(i) * 20.0, 0.0, 20.0, 800.0),
			Radii::ZERO,
			&Paint::Solid(Rgba::new(t, 1.0 - t, 0.5, 1.0)),
		);
	}
	for row in 0..16u16 {
		for col in 0..26u16 {
			scene.fill(
				Rect::new(f32::from(col) * 49.0 + 5.0, f32::from(row) * 50.0 + 5.0, 35.0, 35.0),
				Radii::all(6.0),
				&Paint::Solid(Rgba::new(0.1, 0.2, 0.9, 0.7)),
			);
		}
	}
}

fn layer(transform: Mat4, filters: Vec<Filter>) -> Scene {
	let mut scene = Scene::new();
	let mut layer = Layer::new(WINDOW);
	layer.transform = transform;
	layer.filters = filters;
	scene.push_layer(layer);
	content(&mut scene);
	scene.pop_layer();
	scene
}

fn backdrop(transform: Mat4, filters: Vec<Filter>) -> Scene {
	let mut scene = Scene::new();
	content(&mut scene);
	let mut layer = Layer::new(WINDOW);
	layer.transform = transform;
	layer.shape =
		Some(ShapeSet::new(vec![Shape { rect: WINDOW, radii: Radii::ZERO, exponent: 2.0 }], 0.0));
	layer.backdrop = filters;
	scene.push_layer(layer);
	scene.pop_layer();
	scene
}

/// The first blur pass reads a band directly from a larger fragment canvas.
fn crop_blur(mask: ImageId) -> Scene {
	let mut fragment_scene = Scene::new();
	content(&mut fragment_scene);
	let fragment = Arc::new(Fragment {
		id:      FragmentId::next(),
		version: 1,
		size:    Size::new(1280.0, 800.0),
		origin:  Vec2::ZERO,
		scene:   fragment_scene,
	});
	let mut scene = Scene::new();
	let mut layer = Layer::new(WINDOW);
	layer.transform = rotated();
	layer
		.filters
		.push(gpu::variable_blur(mask, 3.0, Some(Rect::new(100.0, 300.0, 1080.0, 400.0))));
	scene.push_layer(layer);
	scene.fragment(WINDOW, &fragment);
	scene.pop_layer();
	scene
}

fn backdrop_lens(transform: Mat4) -> Scene {
	let mut scene = Scene::new();
	content(&mut scene);
	let bounds = Rect::new(40.0, 40.0, 1200.0, 720.0);
	let set =
		ShapeSet::new(vec![Shape { rect: bounds, radii: Radii::all(40.0), exponent: 2.0 }], 0.0);
	let mut lens = Vec::new();
	for _ in 0..4 {
		gpu::analytic_lens(
			gpu::AnalyticLens {
				shape:    set.clone(),
				strength: Vec3::new(10.0, 12.0, 14.0),
				band:     150.0,
				pre_blur: 0.0,
			},
			&mut lens,
		);
	}
	let mut layer = Layer::new(bounds);
	layer.transform = transform;
	layer.shape = Some(set);
	layer.backdrop = lens;
	scene.push_layer(layer);
	scene.pop_layer();
	scene
}
