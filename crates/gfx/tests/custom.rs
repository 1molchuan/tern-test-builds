//! Registered filter passes and paint kinds: shaders an app hands the
//! renderer, drawn like the built-in filters and paints.

use std::sync::Arc;

use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{
	Filter, FilterDesc, FilterKind, GlyphImage, GlyphKey, GlyphSource, Gpu, Image, Layer, Paint,
	PaintDesc, Radii, Rect, Renderer, Scene, filter_margin, register_filter, register_paint,
};
use stencil_math::Vec2;

struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

const SIZE: u32 = 32;

/// Inverts premultiplied colors: `a - rgb` is the inverse unpremultiplied
/// color, premultiplied again.
const INVERT: &str = "
fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let c = textureLoad(src, q, 0);
	return vec4f(vec3f(c.a) - c.rgb, c.a);
}
";

/// The margin a test filter's first param asks for.
fn first_param(params: &[[f32; 4]]) -> f32 {
	params.first().map_or(0.0, |p| p[0])
}

fn invert(renderer: &mut Renderer, gpu: &Gpu, label: &'static str, passes: u8) -> FilterKind {
	renderer.register_filter(gpu, FilterDesc {
		label,
		wgsl: INVERT.into(),
		margin: first_param,
		passes,
		spatial: None,
	})
}

/// Opaque and translucent fills, in a layer with `filters` when given.
fn scene(filters: Option<Vec<Filter>>) -> Scene {
	let bounds = Rect::new(0.0, 0.0, SIZE as f32, SIZE as f32);
	let mut scene = Scene::new();
	if let Some(filters) = &filters {
		let mut layer = Layer::new(bounds);
		layer.filters.clone_from(filters);
		scene.push_layer(layer);
	}
	let fills = [
		(Rect::new(2.0, 2.0, 12.0, 12.0), Rgba::new(0.8, 0.2, 0.1, 1.0)),
		(Rect::new(18.0, 2.0, 12.0, 12.0), Rgba::new(0.1, 0.6, 0.9, 0.5)),
		(Rect::new(2.0, 18.0, 28.0, 12.0), Rgba::new(1.0, 1.0, 0.0, 0.25)),
	];
	for (rect, color) in fills {
		scene.fill(rect, Radii::ZERO, &Paint::Solid(color));
	}
	if filters.is_some() {
		scene.pop_layer();
	}
	scene
}

fn render(renderer: &mut Renderer, gpu: &Gpu, scene: &Scene) -> Image {
	renderer.render_to_image(gpu, scene, &mut NoGlyphs, SIZE, SIZE, 1.0, Rgba::TRANSPARENT)
}

fn close(a: Rgba8, b: Rgba8) -> bool {
	a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= 1)
}

#[test]
fn an_inverting_filter_matches_the_cpu_reference() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let kind = invert(&mut renderer, &gpu, "test invert", 1);
	let plain = render(&mut renderer, &gpu, &scene(None));
	let custom = Filter::Custom { kind, params: Vec::new().into(), aux: None, shape: None };
	let filtered = render(&mut renderer, &gpu, &scene(Some(vec![custom])));
	let mut covered = 0;
	for y in 0..SIZE {
		for x in 0..SIZE {
			// Readbacks are straight alpha: the premultiplied inverse `a - a
			// * c` is the straight color `1 - c` at the same alpha.
			let Rgba8([r, g, b, a]) = plain.pixel(x, y);
			let want = if a == 0 {
				Rgba8::TRANSPARENT
			} else {
				Rgba8([255 - r, 255 - g, 255 - b, a])
			};
			let got = filtered.pixel(x, y);
			assert!(close(got, want), "at {x},{y}: {got:?}, want {want:?} (from {r} {g} {b} {a})");
			covered += u32::from(a > 0);
		}
	}
	assert!(covered > 0, "the scene drew nothing");
}

#[test]
fn passes_run_in_turn_and_the_margin_comes_from_the_params() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let twice = invert(&mut renderer, &gpu, "test invert twice", 2);
	assert_eq!(twice.passes(), 2);
	assert_eq!(invert(&mut renderer, &gpu, "test invert twice", 2), twice, "registered once");
	let plain = render(&mut renderer, &gpu, &scene(None));
	let custom = Filter::Custom {
		kind:   twice,
		params: vec![[3.0, 0.0, 0.0, 0.0]].into(),
		aux:    None,
		shape:  None,
	};
	assert_eq!(filter_margin(std::slice::from_ref(&custom)), 3.0);
	let filtered = render(&mut renderer, &gpu, &scene(Some(vec![custom])));
	for (x, y) in [(6, 6), (24, 6), (16, 24), (16, 16)] {
		let (got, want) = (filtered.pixel(x, y), plain.pixel(x, y));
		assert!(close(got, want), "inverted twice at {x},{y}: {got:?}, want {want:?}");
	}
}

/// Paints `left` (data rows 2) left of `split` (data row 1, x, relative
/// to the paint origin) and `right` (row 3) from it on.
const SPLIT: &str = "
fn paint_main(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	let origin = data[pr.paint].zw;
	let split = data[pr.paint + 1u].x;
	return select(data[pr.paint + 3u], data[pr.paint + 2u], p.x - origin.x < split);
}
";

#[test]
fn kinds_registered_after_a_renderer_drew_draw_at_its_next_frame() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let plain = render(&mut renderer, &gpu, &scene(None));
	let kind = register_filter(FilterDesc {
		label:   "test late invert",
		wgsl:    INVERT.into(),
		margin:  first_param,
		passes:  1,
		spatial: None,
	});
	let custom = Filter::Custom { kind, params: Vec::new().into(), aux: None, shape: None };
	let filtered = render(&mut renderer, &gpu, &scene(Some(vec![custom])));
	let Rgba8([r, g, b, a]) = plain.pixel(6, 6);
	assert!(a > 0, "the scene drew there");
	let (got, want) = (filtered.pixel(6, 6), Rgba8([255 - r, 255 - g, 255 - b, a]));
	assert!(close(got, want), "inverted: {got:?}, want {want:?}");

	let kind =
		register_paint(PaintDesc { label: "test late split", wgsl: SPLIT.into(), encode: None });
	let data: Arc<[f32]> =
		Arc::from([10.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.5, 0.5].as_slice());
	let mut scene = Scene::new();
	scene.fill(Rect::new(4.0, 4.0, 20.0, 8.0), Radii::ZERO, &Paint::Custom {
		kind,
		data,
		tile: None,
		offset: Vec2::splat(0.0),
	});
	let img = render(&mut renderer, &gpu, &scene);
	for (x, want) in [(5, Rgba8([255, 0, 0, 255])), (23, Rgba8([0, 0, 255, 128]))] {
		let got = img.pixel(x, 8);
		assert!(close(got, want), "at {x},8: {got:?}, want {want:?}");
	}
}

#[test]
fn a_registered_paint_kind_draws_its_shader_with_its_data() {
	let gpu = Gpu::new().expect("Metal device");
	let mut renderer = Renderer::new(&gpu);
	let kind = renderer.register_paint(&gpu, PaintDesc {
		label:  "test split",
		wgsl:   SPLIT.into(),
		encode: None,
	});
	// Premultiplied: red, and half-transparent blue (read back straight).
	let data: Arc<[f32]> =
		Arc::from([10.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.5, 0.5].as_slice());
	let split = Paint::Custom { kind, data, tile: None, offset: Vec2::splat(0.0) };
	let mut scene = Scene::new();
	scene.fill(Rect::new(4.0, 4.0, 20.0, 8.0), Radii::ZERO, &split);
	scene.fill(Rect::new(4.0, 16.0, 20.0, 8.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	scene.fill(Rect::new(8.0, 20.0, 20.0, 8.0), Radii::ZERO, &split);
	let img = render(&mut renderer, &gpu, &scene);
	let red = Rgba8([255, 0, 0, 255]);
	let blue = Rgba8([0, 0, 255, 128]);
	for (x, y, want) in [
		(5, 8, red),
		(13, 8, red),
		(14, 8, blue),
		(23, 8, blue),
		// Split relative to the third fill's own origin; over white here.
		(17, 22, red),
		(18, 22, Rgba8([128, 128, 255, 255])),
		(18, 26, blue),
		(6, 18, Rgba8([255; 4])),
		(2, 2, Rgba8([0; 4])),
	] {
		let got = img.pixel(x, y);
		assert!(close(got, want), "at {x},{y}: {got:?}, want {want:?}");
	}
}
