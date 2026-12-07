//! Retained SVG compositing compared with CPU rasterization across device-scale
//! changes, and the noise idiom compared with Chrome.
use std::{io::Cursor, sync::Arc};

use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{
	GlyphImage, GlyphKey, GlyphSource, Gpu, Image, Paint, Radii, Rect, Renderer, Scene,
};
use stencil_svg::{Options, Tree};
use stencil_svg_gfx::{Look, Svg, SvgReveal, Tint, TintPaints};
use stencil_svg_raster::{RasterOptions, Target, rasterize};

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

/// The noise idiom (`feTurbulence`, then optionally `feColorMatrix`) on a
/// 48×48 canvas: each case's source and the device scales of its Chrome
/// capture (`fixtures/turbulence/NAME@Sx.png`). Captured with `Google Chrome
/// --headless --disable-gpu --force-device-scale-factor=S
/// --default-background-color=00000000 --window-size=48,48 --screenshot`
/// (Chrome 155): its software raster, as Chrome's GPU raster runs the same
/// Skia shader at half precision on some GPUs.
const NOISE: &[(&str, &str, &[Capture])] = &[
	(
		"fractal noise, stitched over the default region",
		"<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48'><filter \
		 id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' \
		 stitchTiles='stitch'/><feColorMatrix values='1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 0 \
		 1'/></filter><rect width='100%' height='100%' filter='url(#n)'/></svg>",
		&[
			(1, include_bytes!("fixtures/turbulence/fractal@1x.png")),
			(2, include_bytes!("fixtures/turbulence/fractal@2x.png")),
		],
	),
	(
		"the canvas grain",
		"<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48'><filter \
		 id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' \
		 stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 .1  0 0 0 0 .1  0 0 0 0 .14  .16 0 0 \
		 0 0'/></filter><rect width='100%' height='100%' filter='url(#n)'/></svg>",
		&[(2, include_bytes!("fixtures/turbulence/grain@2x.png"))],
	),
	(
		"turbulence stitched and cropped to an inner region",
		"<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48'><filter id='n' \
		 filterUnits='userSpaceOnUse' x='8' y='8' width='32' height='32'><feTurbulence \
		 baseFrequency='.07' numOctaves='3' seed='3' stitchTiles='stitch'/></filter><rect \
		 width='48' height='48' filter='url(#n)'/></svg>",
		&[(1, include_bytes!("fixtures/turbulence/stitched@1x.png"))],
	),
	(
		"sRGB noise into a linearRGB matrix",
		"<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48'><filter \
		 id='n'><feTurbulence type='fractalNoise' baseFrequency='.3 .15' numOctaves='3' seed='11' \
		 color-interpolation-filters='sRGB'/><feColorMatrix values='1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  \
		 0 0 0 .5 .5'/></filter><rect width='100%' height='100%' filter='url(#n)'/></svg>",
		&[(1, include_bytes!("fixtures/turbulence/srgb-noise@1x.png"))],
	),
	(
		"linearRGB noise into an sRGB saturate",
		"<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48'><filter \
		 id='n'><feTurbulence type='fractalNoise' baseFrequency='.12' numOctaves='4' \
		 seed='5'/><feColorMatrix type='saturate' values='.3' \
		 color-interpolation-filters='sRGB'/></filter><rect width='100%' height='100%' \
		 filter='url(#n)'/></svg>",
		&[(1, include_bytes!("fixtures/turbulence/srgb-matrix@1x.png"))],
	),
];

/// A Chrome capture of a [`NOISE`] case: its device scale and PNG.
type Capture = (u32, &'static [u8]);

fn render_svg(source: &str) -> Image {
	render_with_look(source, &Look::default())
}

fn render_with_look(source: &str, look: &Look<'_>) -> Image {
	let tree = Arc::new(Tree::from_str(source, &Options::default()).unwrap());
	let svg = Svg::new(tree);
	let gpu = Gpu::new().unwrap();
	render_look(&gpu, &mut Renderer::new(&gpu), &svg, look)
}

fn render_look(gpu: &Gpu, renderer: &mut Renderer, svg: &Svg, look: &Look<'_>) -> Image {
	let size = svg.size();
	let mut scene = Scene::new();
	svg.draw(&mut scene, Rect::new(0.0, 0.0, size.w, size.h), look);
	renderer.render_to_image(
		gpu,
		&scene,
		&mut NoText,
		size.w as u32,
		size.h as u32,
		1.0,
		Rgba::TRANSPARENT,
	)
}

#[test]
fn transparent_mask_erases_fractional_source_edges() {
	let image = render_svg(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50"><defs><mask id="m"><rect width="50" height="50" fill="black"/></mask></defs><rect x="10.5" y="10.5" width="20" height="20" fill="red" mask="url(#m)"/></svg>"#,
	);
	assert!(
		image.pixels.iter().all(|pixel| pixel.a() == 0),
		"transparent masks must erase antialiased source fringes"
	);
}

#[test]
fn radial_gradient_degeneracy_is_scale_invariant() {
	let image = render_svg(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><radialGradient id="g" gradientUnits="userSpaceOnUse" cx="0" cy="0" r=".0001" gradientTransform="translate(50 50) scale(500000)"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></radialGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>"#,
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
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><radialGradient id="g" cx=".5" cy=".5" r=".25" fr=".25"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></radialGradient></defs><rect width="100" height="100" fill="url(#g)"/></svg>"#,
	);
	assert_eq!(image.pixel(50, 50), Rgba8::new(255, 0, 0, 255));
	assert_eq!(image.pixel(95, 50), Rgba8::new(0, 0, 255, 255));
}

#[test]
fn noise_matches_chrome() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	for &(name, source, captures) in NOISE {
		let svg = Svg::new(Arc::new(Tree::from_str(source, &Options::default()).unwrap()));
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 48.0, 48.0), &Look::default());
		for &(scale, png) in captures {
			let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
			let mut chrome = vec![0; reader.output_buffer_size().unwrap()];
			let capture = reader.next_frame(&mut chrome).unwrap();
			let channels = capture.color_type.samples();
			assert!(matches!(capture.color_type, png::ColorType::Rgb | png::ColorType::Rgba));
			let px = 48 * scale;
			let ours = renderer.render_to_image(
				&gpu,
				&scene,
				&mut NoText,
				px,
				px,
				scale as f32,
				Rgba::TRANSPARENT,
			);
			assert_eq!((capture.width, capture.height), (px, px), "{name}");
			let (mut sum, mut max) = (0u64, 0u8);
			for (ours, chrome) in ours
				.pixels
				.iter()
				.zip(chrome[..capture.buffer_size()].chunks_exact(channels))
			{
				let chrome =
					Rgba8::new(chrome[0], chrome[1], chrome[2], chrome.get(3).copied().unwrap_or(255))
						.premultiply()
						.0;
				for (a, b) in ours.premultiply().0.iter().zip(chrome) {
					let d = a.abs_diff(b);
					sum += u64::from(d);
					max = max.max(d);
				}
			}
			let mean = sum as f64 / f64::from(px * px * 4);
			// No channel is more than rounding off; how many round the other
			// way than Chrome depends on the GPU (NVIDIA: a mean of 0.14).
			assert!(max <= 2 && mean < 0.2, "{name} at {scale}x: mean |Δ| {mean}, max {max}");
		}
	}
}

#[test]
fn svg_filters_crop_the_output_and_blends_use_sibling_pixels() {
	let image = render_svg(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50">
		<defs>
			<filter id="blur" filterUnits="userSpaceOnUse" x="30" y="12" width="12" height="12"
			    color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="3"/></filter>
			<filter id="saturate" color-interpolation-filters="sRGB">
				<feColorMatrix type="saturate" values="0"/>
			</filter>
		</defs>
		<g style="isolation:isolate">
			<rect width="24" height="13" fill="yellow"/>
			<rect x="2" y="2" width="10" height="10" fill="cyan" style="mix-blend-mode: multiply"/>
		</g>
		<rect y="13" width="24" height="31" fill="yellow"/>
		<rect x="2" y="14" width="10" height="10" fill="blue" style="mix-blend-mode: screen"/>
		<rect x="2" y="26" width="10" height="10" fill="red" filter="url(#saturate)"/>
		<rect x="32" y="14" width="8" height="8" fill="red" filter="url(#blur)"/>
		</svg>"#,
	);
	assert_eq!(image.pixel(7, 7).0, [0, 255, 0, 255]);
	assert_eq!(image.pixel(7, 19).0, [255, 255, 255, 255]);
	let [r, g, b, a] = image.pixel(7, 31).0;
	assert_eq!([g, b, a], [r, r, 255]);
	assert!(r.abs_diff(54) <= 1);
	assert_eq!(image.pixel(29, 18).a(), 0, "blur cannot bleed past the filter region");
	assert!(image.pixel(30, 18).a() > 0, "blur reaches the crop from the source");
}

#[test]
fn svg_blends_do_not_read_the_scene_backdrop() {
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let rect = Rect::new(0.0, 0.0, 24.0, 24.0);
	let background = Paint::Solid(Rgba::new(1.0, 0.0, 1.0, 1.0));
	let tints =
		[Paint::Solid(Rgba::new(1.0, 1.0, 0.0, 1.0)), Paint::Solid(Rgba::new(0.0, 1.0, 1.0, 1.0))];
	let cases = [
		(
			"screen",
			"blue",
			[255, 255, 128, 255],
			&[(false, [128, 0, 255, 255]), (true, [128, 128, 255, 255])][..],
		),
		("multiply", "cyan", [128, 255, 0, 255], &[(false, [128, 128, 255, 255])][..]),
	];
	for (mode, fill, overlap, passes) in cases {
		let source = format!(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24">
				<rect width="10" height="24" fill="yellow"/>
				<g transform="translate(5 2)">
					<rect width="12" height="7" fill="{fill}" fill-opacity=".5" style="mix-blend-mode:{mode}"/>
				</g>
				<rect x="20" y="2" width="3" height="4" fill="white"/>
			</svg>"#,
		);
		let svg = Svg::new(Arc::new(Tree::from_str(&source, &Options::default()).unwrap()));
		for &(revealed, uncovered) in passes {
			let mut scene = Scene::new();
			scene.fill(rect, Radii::ZERO, &background);
			if revealed {
				let tint = Tint { paints: TintPaints::PerShape(&tints), strokes_only: false };
				let look = Look { tint: Some(tint), ..Look::default() };
				svg.draw_revealed(&mut scene, rect, &look, SvgReveal { drawn: 2, progress: 0.0 });
			} else {
				svg.draw(&mut scene, rect, &Look::default());
			}
			let image =
				renderer.render_to_image(&gpu, &scene, &mut NoText, 24, 24, 1.0, Rgba::TRANSPARENT);
			let pixel = |x, y, expected: [u8; 4]| {
				let actual = image.pixel(x, y).0;
				assert!(
					actual
						.into_iter()
						.zip(expected)
						.all(|(a, b)| a.abs_diff(b) <= 1),
					"{mode} ({x}, {y}), revealed {revealed}: {actual:?} != {expected:?}",
				);
			};
			// Yellow is the backdrop in the overlap; magenta shows only through
			// the source's remaining transparency where the SVG backdrop is empty.
			pixel(7, 5, overlap);
			pixel(13, 5, uncovered);
			pixel(19, 10, [255, 0, 255, 255]);
			pixel(
				21,
				4,
				if revealed {
					[255, 0, 255, 255]
				} else {
					[255, 255, 255, 255]
				},
			);
		}
	}
}

#[test]
fn retained_svg_replays_at_new_resolution_without_rebuilding() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	for &(name, source) in CASES {
		let tree = Arc::new(Tree::from_str(source, &Options::default()).unwrap());
		let svg = Svg::new(Arc::clone(&tree));
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 160.0, 96.0), &Look::default());
		// Keep the higher zoom for the tight comparison of resampled tiles.
		let enlarged = if name == "patterns" { 16 } else { 4 };
		for zoom in [1u32, enlarged] {
			let (w, h) = (160 * zoom, 96 * zoom);
			let actual =
				renderer.render_to_image(&gpu, &scene, &mut NoText, w, h, zoom as f32, Rgba::WHITE);
			let expected = rasterize(&tree, &RasterOptions {
				target: Target::Scale(zoom as f32),
				background: Some(Rgba8::new(255, 255, 255, 255)),
				..RasterOptions::default()
			})
			.unwrap();
			let difference: u64 = actual
				.pixels
				.iter()
				.zip(&expected.data)
				.map(|(a, b)| {
					a.0[..3]
						.iter()
						.zip(&b.0[..3])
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

#[test]
fn current_color_uses_the_host_color_and_preserves_fill_opacity() {
	let image = render_with_look(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="12"><rect width="20" height="12" fill="currentColor" fill-opacity="0.5"/></svg>"#,
		&Look { current: Rgba::new(0.0, 1.0, 0.0, 1.0), ..Look::default() },
	);
	let [r, g, b, a] = image.pixel(10, 6).0;
	assert_eq!([r, g, b], [0, 255, 0]);
	assert!(a.abs_diff(128) <= 1);
}

#[test]
fn stroke_width_override_expands_coverage_in_an_isolated_group() {
	let source = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="16"><g opacity=".8"><rect x="5" y="7" width="10" height="2" fill="red" stroke="black" stroke-width="1"/></g></svg>"#;
	let svg = Svg::new(Arc::new(Tree::from_str(source, &Options::default()).unwrap()));
	let gpu = Gpu::new().unwrap();
	let mut renderer = Renderer::new(&gpu);
	let authored = render_look(&gpu, &mut renderer, &svg, &Look::default());
	let look = Look { stroke_width: Some(8.0), ..Look::default() };
	let overridden = render_look(&gpu, &mut renderer, &svg, &look);
	assert_eq!(authored.pixel(10, 4).a(), 0);
	assert_eq!(overridden.pixel(10, 4), Rgba8::new(0, 0, 0, 204));
	assert_eq!(overridden.pixel(10, 2).a(), 0);
	assert_eq!(render_look(&gpu, &mut renderer, &svg, &Look::default()), authored);
}

#[test]
fn default_look_matches_untinted_svg_pixels() {
	let source = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="12"><path fill="red" d="M0 0H10V12H0Z"/><path fill="blue" d="M10 0H20V12H10Z"/></svg>"#;
	let tree = Tree::from_str(source, &Options::default()).unwrap();
	let expected = rasterize(&tree, &RasterOptions::default())
		.unwrap()
		.into_straight();
	assert_eq!(render_svg(source).pixels, expected);
}
