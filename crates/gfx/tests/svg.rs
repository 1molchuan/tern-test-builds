//! Retained SVG compositing compared with resvg across device-scale changes.
use std::sync::Arc;

use stencil_color::Rgba;
use stencil_gfx::{GlyphImage, GlyphKey, GlyphSource, Gpu, Rect, Renderer, Scene, Svg};

struct NoText;
impl GlyphSource for NoText {
	fn rasterize(&mut self, _: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

const CASES: &[(&str, &str)] = &[
	(
		"paths",
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96">
<defs><linearGradient id="g" x2="1" y2="1" gradientTransform="skewX(18)"><stop stop-color="#e24b64"/><stop offset="1" stop-color="#305cf0"/></linearGradient></defs>
<path fill="url(#g)" fill-rule="evenodd" d="M6 12 C24 -8 64 4 70 34 L62 82 Q28 98 8 72 Z M22 26 L50 26 L50 58 L22 58 Z"/>
<path fill="none" stroke="#16336b" stroke-width="4" stroke-linejoin="miter" stroke-linecap="square" stroke-dasharray="9 4" d="M83 83 L89 14 L116 54 Q137 -12 153 26 C120 38 158 79 129 86"/>
</svg>"##,
	),
	(
		"masks",
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96">
<defs><mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="160" height="96"><circle cx="48" cy="45" r="35" fill="white"/><rect x="70" y="12" width="76" height="66" fill="red" opacity=".5"/></mask><clipPath id="c"><rect x="2" y="2" width="108" height="78"/><circle cx="125" cy="43" r="25"/></clipPath><radialGradient id="r" fx=".25" fy=".3" gradientTransform="skewX(12)" spreadMethod="reflect"><stop stop-color="#fff"/><stop offset="1" stop-color="#2877cf"/></radialGradient></defs>
<g opacity=".75" mask="url(#m)" clip-path="url(#c)"><rect x="-20" width="190" height="96" fill="url(#r)"/><circle cx="95" cy="50" r="25" fill="#df7733" opacity=".65"/></g>
</svg>"##,
	),
	(
		"patterns",
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96"><defs><pattern id="p" width="16" height="12" patternUnits="userSpaceOnUse" patternTransform="rotate(12)"><rect width="16" height="12" fill="#f5ead8"/><circle cx="5" cy="5" r="3" fill="#267c89"/></pattern></defs><path d="M7 13 Q80 -9 151 21 L139 86 Q65 72 11 87Z" fill="url(#p)" stroke="#774132" stroke-width="3"/></svg>"##,
	),
	(
		"effects",
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96"><defs><filter id="b" x="-.4" y="-.4" width="1.8" height="1.8"><feGaussianBlur stdDeviation="3"/></filter></defs><path fill="#275d81" d="M4 10 H46 V87 H4 Z"/><g transform="translate(69 13) rotate(8)" opacity=".7"><circle cx="28" cy="28" r="23" fill="#d85947" filter="url(#b)"/><path d="M1 58 L55 58 L30 2Z" fill="none" stroke="#275d81" stroke-width="2"/></g></svg>"##,
	),
];

fn render_svg(source: &str) -> stencil_gfx::Image {
	let tree = Arc::new(usvg::Tree::from_str(source, &usvg::Options::default()).unwrap());
	let size = tree.size();
	let svg = Svg::new(Arc::clone(&tree));
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let mut scene = Scene::new();
	svg.draw(&mut scene, Rect::new(0.0, 0.0, size.width(), size.height()), None);
	renderer.render_to_image(
		&gpu,
		&scene,
		&mut NoText,
		size.width() as u32,
		size.height() as u32,
		1.0,
		Rgba::TRANSPARENT,
	)
}

#[test]
fn transparent_mask_erases_fractional_source_edges() {
	let image = render_svg(
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50"><defs><mask id="m"><rect width="50" height="50" fill="black"/></mask></defs><rect x="10.5" y="10.5" width="20" height="20" fill="red" mask="url(#m)"/></svg>"##,
	);
	assert!(
		image.pixels.iter().all(|pixel| pixel.a() == 0),
		"transparent masks must erase antialiased source fringes"
	);
}

#[test]
fn radial_gradient_degeneracy_is_scale_invariant() {
	let image = render_svg(
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><radialGradient id="g" gradientUnits="userSpaceOnUse" cx="0" cy="0" r=".0001" gradientTransform="translate(50 50) scale(500000)"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></radialGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>"##,
	);
	assert_eq!(image.pixel(50, 50).a(), 255);
	assert!(
		image.pixel(50, 50).0[0] > 240,
		"small user units still produce a visible 50px gradient"
	);
	assert!(image.pixel(97, 50).0[2] > 230);
}

#[test]
fn equal_radial_circles_keep_padded_endpoint_colors() {
	let image = render_svg(
		r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><radialGradient id="g" cx=".5" cy=".5" r=".25" fr=".25"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></radialGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>"##,
	);
	assert_eq!(image.pixel(50, 50), stencil_color::Rgba8::new(255, 0, 0, 255));
	assert_eq!(image.pixel(95, 50), stencil_color::Rgba8::new(0, 0, 255, 255));
}

#[test]
fn retained_svg_replays_at_new_resolution_without_rebuilding() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	for &(name, source) in CASES {
		let tree = Arc::new(usvg::Tree::from_str(source, &usvg::Options::default()).unwrap());
		let svg = Svg::new(Arc::clone(&tree));
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 160.0, 96.0), None);
		for zoom in [1u32, 16] {
			let (w, h) = (160 * zoom, 96 * zoom);
			let actual =
				renderer.render_to_image(&gpu, &scene, &mut NoText, w, h, zoom as f32, Rgba::WHITE);
			let mut expected = tiny_skia::Pixmap::new(w, h).unwrap();
			expected.fill(tiny_skia::Color::WHITE);
			resvg::render(
				&tree,
				tiny_skia::Transform::from_scale(zoom as f32, zoom as f32),
				&mut expected.as_mut(),
			);
			let difference: u64 = actual
				.pixels
				.iter()
				.zip(expected.data().chunks_exact(4))
				.map(|(a, b)| {
					a.0[..3]
						.iter()
						.zip(&b[..3])
						.map(|(a, b)| u64::from(a.abs_diff(*b)))
						.sum::<u64>()
				})
				.sum();
			let mean = difference as f64 / f64::from(w * h * 3);
			let tolerance = if name == "patterns" && zoom == 1 {
				3.0
			} else {
				0.5
			};
			assert!(mean < tolerance, "{name} {zoom}x pixel mismatch: {mean}");
			let replay =
				renderer.render_to_image(&gpu, &scene, &mut NoText, w, h, zoom as f32, Rgba::WHITE);
			assert_eq!(actual, replay, "cached scene changed on replay");
		}
	}
}
