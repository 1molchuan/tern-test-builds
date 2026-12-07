//! Native SVG compositing and filter graphs compared against CPU rasterization
//! at different device scales, and turbulence compared against Chrome.
use std::{io::Cursor, sync::Arc};

use stencil_color::{PremulRgba8, Rgba, Rgba8};
use stencil_gfx::{
	GlyphImage, GlyphKey, GlyphSource, Gpu, Image, Paint, Radii, Rect, Renderer, Scene,
};
use stencil_svg::{ImageKind, Options, Pixels, RasterImage, Tree};
use stencil_svg_gfx::{Look, Svg, SvgReveal, Tint, TintPaints};
use stencil_svg_raster::{RasterOptions, Target, rasterize};

#[path = "../../../tools/oracle/native/svg-bench.rs"]
mod oracle_bench;

const PARITY_SVG: &str = include_str!("../../../tools/oracle/native/fixtures/parity.svg");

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
fn svg_noise_in_patterns_restarts_at_each_tile() {
	let image = render_svg(
		r#"<svg width="24" height="8">
			<filter id="grain"><feTurbulence type="fractalNoise" baseFrequency=".22 .36"/></filter>
			<pattern id="tile" patternUnits="userSpaceOnUse" width="8" height="8">
				<rect width="8" height="8" filter="url(#grain)"/>
			</pattern>
			<rect width="24" height="8" fill="url(#tile)"/>
		</svg>"#,
	);
	assert!(image.pixels.iter().any(|pixel| pixel.a() > 0));
	assert!(image.pixels.windows(2).any(|pair| pair[0] != pair[1]));
	for y in 0..8 {
		for x in 0..8 {
			assert_eq!(image.pixel(x, y), image.pixel(x + 8, y));
			assert_eq!(image.pixel(x, y), image.pixel(x + 16, y));
		}
	}
}

#[test]
fn luminance_to_alpha_uses_straight_rgb_but_masks_keep_opacity() {
	let image = render_svg(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">
			<filter id="luma" color-interpolation-filters="sRGB">
				<feColorMatrix type="luminanceToAlpha"/>
			</filter>
			<mask id="mask">
				<rect x="16" width="16" height="16" fill="red" fill-opacity=".5"/>
			</mask>
			<rect width="16" height="16" fill="red" fill-opacity=".5" filter="url(#luma)"/>
			<rect x="16" width="16" height="16" fill="white" mask="url(#mask)"/>
		</svg>"#,
	);
	assert!(image.pixel(8, 8).a().abs_diff(54) <= 1);
	assert!(image.pixel(24, 8).a().abs_diff(27) <= 1);
}

#[test]
fn svg_filter_graphs_match_the_explicit_rasterizer() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	// Integral paint and crop edges isolate per-primitive math from path AA.
	// Use different source channels and fractional alpha so these comparisons
	// also catch straight/premultiplied and source/backdrop mistakes.
	let cases = [
		(
			"flood",
			"<feFlood x='3' y='4' width='11' height='9' flood-color='#735acd' flood-opacity='.6'/>",
			1,
			0.1,
		),
		(
			"linear matrix",
			"<feColorMatrix type='matrix' values='.2 .3 0 0 .1  .7 0 0 0 .05  0 .4 .4 0 .2  0 0 0 .8 \
			 0'/>",
			5,
			0.6,
		),
		(
			"transfer functions",
			"<feComponentTransfer><feFuncR type='table' tableValues='.15 .85 .4'/><feFuncG \
			 type='discrete' tableValues='.3 .8'/><feFuncB type='gamma' amplitude='.8' exponent='2' \
			 offset='.1'/><feFuncA type='linear' slope='.9' intercept='.04'/></feComponentTransfer>",
			5,
			0.6,
		),
		("fractional offset", "<feOffset dx='3.5' dy='1.25'/>", 4, 0.6),
		("anisotropic blur", "<feGaussianBlur stdDeviation='1.4 2.3'/>", 35, 3.5),
		(
			"anisotropic shadow",
			"<feDropShadow dx='3' dy='2' stdDeviation='1.4 2.3' flood-color='#2032be' \
			 flood-opacity='.8'/>",
			35,
			3.5,
		),
		(
			"linear blend",
			"<feFlood x='11' y='8' width='14' height='8' flood-color='#4378bc' flood-opacity='.55' \
			 result='back'/><feBlend in='SourceGraphic' in2='back' mode='soft-light'/>",
			6,
			0.8,
		),
		(
			"arithmetic composite",
			"<feFlood x='11' y='8' width='14' height='8' flood-color='#4378bc' flood-opacity='.55' \
			 result='back'/><feComposite in='SourceGraphic' in2='back' operator='arithmetic' k1='.3' \
			 k2='.8' k3='-.2' k4='.05'/>",
			5,
			0.8,
		),
		(
			"named merge and alpha",
			"<feFlood x='14' y='1' width='10' height='18' flood-color='#4378bc' \
			 result='paint'/><feOffset in='SourceAlpha' dx='4' result='coverage'/><feComposite \
			 in='paint' in2='coverage' operator='in' result='ink'/><feOffset in='SourceGraphic' \
			 dx='-3'/><feMerge><feMergeNode/><feMergeNode in='ink'/></feMerge>",
			5,
			0.8,
		),
		(
			"tile",
			"<feFlood flood-color='#7f369a' x='6' y='3' width='2' height='3' \
			 result='paint'/><feOffset in='paint' x='6' y='3' width='4' height='4' dx='1'/><feTile/>",
			3,
			0.5,
		),
		(
			"embedded SVG fitted before clipping",
			"<feImage href=\"data:image/svg+xml,%3Csvg%20width='4'%20height='2'%3E%3Crect%20width='4'\
			 %20height='2'%20fill='tomato'/%3E%3C/svg%3E\" x='20' y='6' width='12' height='12'/>",
			2,
			0.3,
		),
		(
			"raster image",
			"<feImage href='filter-texture' x='6' y='6' width='12' height='8' \
			 preserveAspectRatio='none' image-rendering='pixelated'/>",
			2,
			0.3,
		),
		(
			"retained nested filtered content",
			"<feImage href='#drawing' x='9' y='6' width='12' height='12' result='art'/><feOffset \
			 in='art' dx='1' dy='1'/>",
			3,
			0.4,
		),
	];
	let mut options = Options::default();
	options.image_href_resolver.resolve_string = Box::new(|href, _| {
		(href == "filter-texture").then(|| {
			ImageKind::Raster(Arc::new(RasterImage::from_pixels(Pixels {
				width:  2,
				height: 1,
				data:   vec![PremulRgba8([230, 120, 10, 255]), PremulRgba8([16, 40, 120, 128])],
			})))
		})
	});
	for (name, primitives, max_delta, mean_delta) in cases {
		let source = format!(
			r##"<svg xmlns="http://www.w3.org/2000/svg" width="28" height="22">
				<defs>
					<filter id="ink" filterUnits="userSpaceOnUse" x="0" y="0" width="8" height="8">
						<feFlood flood-color="#ea8024" result="under"/>
						<feComposite in="under" in2="SourceAlpha" operator="in"/>
					</filter>
					<g id="drawing" filter="url(#ink)"><rect x="1" y="1" width="5" height="6"/></g>
					<filter id="graph" filterUnits="userSpaceOnUse" x="2" y="1" width="24" height="20">
						{primitives}
					</filter>
				</defs>
				<g filter="url(#graph)">
					<rect x="5" y="5" width="12" height="9" fill="#d53e84" opacity=".8"/>
					<rect x="13" y="10" width="9" height="7" fill="#40c387" opacity=".72"/>
				</g>
			</svg>"##,
		);
		let tree = Arc::new(Tree::from_str(&source, &options).unwrap());
		let retained = Svg::new(tree.clone());
		let mut scene = Scene::new();
		retained.draw(&mut scene, Rect::new(0.0, 0.0, 28.0, 22.0), &Look::default());
		for scale in [1, 2] {
			let expected = rasterize(&tree, &RasterOptions {
				target: Target::Scale(scale as f32),
				..RasterOptions::default()
			})
			.unwrap();
			let actual = renderer.render_to_image(
				&gpu,
				&scene,
				&mut NoText,
				28 * scale,
				22 * scale,
				scale as f32,
				Rgba::TRANSPARENT,
			);
			assert!(expected.data.iter().any(|pixel| pixel.0[3] > 0), "{name}: empty reference");
			let (mut sum, mut max) = (0u64, 0u8);
			for (a, b) in actual.pixels.iter().zip(&expected.data) {
				for (a, b) in a.premultiply().0.into_iter().zip(b.0) {
					let delta = a.abs_diff(b);
					sum += u64::from(delta);
					max = max.max(delta);
				}
			}
			let mean = sum as f64 / (4 * expected.data.len()) as f64;
			assert!(max <= max_delta && mean <= mean_delta, "{name} {scale}×: mean {mean}, max {max}");
		}
	}
}

#[test]
fn invalid_filter_reference_disables_the_whole_list() {
	let image = render_svg(
		r##"<svg width="20" height="12">
			<defs>
				<rect id="not-a-filter" width="1" height="1"/>
				<filter id="cycle" href="#cycle"/>
			</defs>
			<rect x="0" width="5" height="12" fill="red" filter="opacity(.1) url(#missing)"/>
			<rect x="5" width="5" height="12" fill="red" filter="url(#not-a-filter) opacity(.1)"/>
			<rect x="10" width="5" height="12" fill="red" filter="opacity(.1) url(#cycle)"/>
			<rect x="15" width="5" height="12" fill="red" filter="opacity(.5) opacity(.5)"/>
		</svg>"##,
	);
	for x in [2, 7] {
		assert_eq!(image.pixel(x, 6), Rgba8::new(255, 0, 0, 255));
	}
	// An `href` cycle ends the template chain; the filter stays valid, and
	// one without primitives draws nothing.
	assert_eq!(image.pixel(12, 6).a(), 0, "an empty filter behind a cycle");
	assert!(image.pixel(17, 6).a().abs_diff(64) <= 1, "a valid list still runs in order");
}

#[test]
fn parent_filter_reads_retained_child_input_outside_the_viewport() {
	let image = render_svg(
		r#"<svg width="40" height="40">
			<filter id="child" filterUnits="userSpaceOnUse" x="-8" y="8" width="8" height="16">
				<feFlood flood-color="red" x="-7" y="10" width="6" height="12"/>
			</filter>
			<filter id="parent" filterUnits="userSpaceOnUse" x="-20" y="0" width="40" height="32">
				<feOffset dx="12"/>
			</filter>
			<g filter="url(#parent)"><rect x="-7" y="10" width="6" height="12" filter="url(#child)"/></g>
		</svg>"#,
	);
	assert_eq!(image.pixel(6, 16), Rgba8::new(255, 0, 0, 255));
	assert_eq!(image.pixel(4, 16).a(), 0);
	assert_eq!(image.pixel(11, 16).a(), 0);
}

#[test]
fn a_large_filter_region_keeps_a_small_visible_output_at_device_scale() {
	let image = render_svg(
		r#"<svg width="28" height="22">
			<filter id="huge" filterUnits="userSpaceOnUse" x="-10000" y="-10000" width="100000" height="100000">
				<feFlood x="4" y="5" width="8" height="9" flood-color="red"/>
			</filter>
			<rect width="28" height="22" filter="url(#huge)"/>
		</svg>"#,
	);
	assert_eq!(image.pixel(4, 5), Rgba8::new(255, 0, 0, 255));
	assert_eq!(image.pixel(3, 5).a(), 0);
	assert_eq!(image.pixel(12, 12).a(), 0);
}

#[test]
fn retained_graph_bindings_resolve_each_recordings_current_color() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let source = r#"<svg width="24" height="18">
		<filter id="f"><feFlood flood-color="currentColor"/><feComposite in2="SourceAlpha" operator="in"/></filter>
		<rect x="2" y="2" width="20" height="14" filter="url(#f)"/>
	</svg>"#;
	let tree = Arc::new(Tree::from_str(source, &Options::default()).unwrap());
	let svg = Svg::new(tree);
	let draw = |current| {
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 24.0, 18.0), &Look { current, ..Look::default() });
		scene
	};
	let red = draw(Rgba::new(1.0, 0.0, 0.0, 1.0));
	let blue = draw(Rgba::new(0.0, 0.0, 1.0, 1.0));
	for (scene, expected) in [(blue, Rgba8::new(0, 0, 255, 255)), (red, Rgba8::new(255, 0, 0, 255))]
	{
		let image =
			renderer.render_to_image(&gpu, &scene, &mut NoText, 24, 18, 1.0, Rgba::TRANSPARENT);
		assert_eq!(image.pixel(10, 9), expected);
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
fn spatial_filter_graph_matches_cpu_at_its_edges_and_interior() {
	let gpu = Gpu::new().expect("GPU");
	let mut renderer = Renderer::new(&gpu);
	let cases = [
		("dilate", r#"<feMorphology operator="dilate" radius="1.5 .75"/>"#),
		("erode", r#"<feMorphology operator="erode" radius="1 2"/>"#),
		(
			"convolve none",
			r#"<feConvolveMatrix order="2 3" targetX="0" targetY="2"
			kernelMatrix="4 0 -1 2 0 1" kernelUnitLength="1.5 2" edgeMode="none"
			divisor="5" bias=".04"/>"#,
		),
		(
			"convolve duplicate",
			r#"<feConvolveMatrix order="3 2" targetX="2" targetY="0"
			kernelMatrix="0 5 1 -2 0 1" kernelUnitLength="1.5 .75" edgeMode="duplicate"
			preserveAlpha="true" bias=".025"/>"#,
		),
		(
			"convolve wrap",
			r#"<feConvolveMatrix order="2 3" targetX="1" targetY="0"
			kernelMatrix="3 0 0 1 1 0" kernelUnitLength="2 1.25" edgeMode="wrap"/>"#,
		),
		(
			"convolve mirror",
			r#"<feConvolveMatrix order="3 2" targetX="0" targetY="1"
			kernelMatrix="2 1 0 0 1 0" kernelUnitLength="1.25 1.5" edgeMode="mirror"/>"#,
		),
		(
			"distant diffuse",
			r##"<feDiffuseLighting surfaceScale="3" diffuseConstant=".8"
			lighting-color="#abc9ed"><feDistantLight azimuth="128" elevation="43"/></feDiffuseLighting>"##,
		),
		(
			"point diffuse",
			r##"<feDiffuseLighting surfaceScale="2.5" diffuseConstant=".8"
			lighting-color="#ba8975"><fePointLight x="7" y="5" z="11"/></feDiffuseLighting>"##,
		),
		(
			"spot diffuse",
			r##"<feDiffuseLighting surfaceScale="3" diffuseConstant=".9"
			lighting-color="#96b9df"><feSpotLight x="7" y="5" z="10" pointsAtX="11"
			pointsAtY="9" specularExponent="3" limitingConeAngle="45"/></feDiffuseLighting>"##,
		),
		(
			"distant specular",
			r##"<feSpecularLighting surfaceScale="2" specularConstant=".75"
			specularExponent="7" lighting-color="#ec906f"><feDistantLight azimuth="26"
			elevation="50"/></feSpecularLighting>"##,
		),
		(
			"point specular",
			r##"<feSpecularLighting surfaceScale="3" specularConstant=".8"
			specularExponent="5" lighting-color="#72acce" color-interpolation-filters="linearRGB">
			<fePointLight x="7" y="5" z="15"/></feSpecularLighting>"##,
		),
		(
			"spot specular",
			r##"<feSpecularLighting surfaceScale="2.5" specularConstant=".75"
			specularExponent="8" lighting-color="#edca7d"><feSpotLight x="13" y="8" z="9"
			pointsAtX="8" pointsAtY="7" specularExponent="2" limitingConeAngle="50"/>
			</feSpecularLighting>"##,
		),
	];
	for (name, primitive) in cases {
		let source = format!(
			r##"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="18">
				<filter id="f" filterUnits="userSpaceOnUse" x="2" y="2" width="18" height="14"
					color-interpolation-filters="sRGB">{primitive}</filter>
				<g filter="url(#f)">
					<rect x="2" y="2" width="18" height="14" fill="#204060" fill-opacity=".25"/>
					<rect x="2" y="2" width="6" height="7" fill="#e25135" fill-opacity=".75"/>
					<rect x="13" y="5" width="7" height="11" fill="#41814c" fill-opacity=".5"/>
					<rect x="6" y="9" width="7" height="7" fill="#5988da"/>
				</g>
			</svg>"##,
		);
		let tree = Arc::new(Tree::from_str(&source, &Options::default()).unwrap());
		let svg = Svg::new(Arc::clone(&tree));
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 22.0, 18.0), &Look::default());
		for zoom in [1, 2] {
			let (w, h) = (22 * zoom, 18 * zoom);
			let actual = renderer.render_to_image(
				&gpu,
				&scene,
				&mut NoText,
				w,
				h,
				zoom as f32,
				Rgba::TRANSPARENT,
			);
			let expected = rasterize(&tree, &RasterOptions {
				target: Target::Scale(zoom as f32),
				..RasterOptions::default()
			})
			.unwrap();
			// Compare coverage and visible color; straight RGB at tiny alpha
			// can change dramatically from just one premultiplied byte.
			let premul = |[r, g, b, a]: [u8; 4]| {
				let mul = |c| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
				[mul(r), mul(g), mul(b), a]
			};
			assert_eq!(actual.pixels.len(), expected.data.len());
			for (i, (actual, expected)) in actual.pixels.iter().zip(&expected.data).enumerate() {
				let (actual, expected) = (premul(actual.0), expected.0);
				assert!(
					actual
						.into_iter()
						.zip(expected)
						.all(|(a, b)| a.abs_diff(b) <= 5),
					"{name} {zoom}x at ({}, {}): GPU {actual:?}, CPU {expected:?}",
					i % w as usize,
					i / w as usize,
				);
			}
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
fn static_svg_oracle_matches_rasterized_pixels() {
	let tree = Tree::from_str(PARITY_SVG, &Options::default()).unwrap();
	let raster = rasterize(&tree, &RasterOptions::default()).unwrap();
	let (w, h) = (raster.width, raster.height);
	let expected: Vec<_> = raster
		.data
		.into_iter()
		.map(|pixel| pixel.unpremultiply())
		.collect();
	let actual = render_svg(PARITY_SVG);
	assert_eq!((actual.width, actual.height), (w, h));
	if let Some(i) = actual
		.pixels
		.iter()
		.zip(&expected)
		.position(|(a, b)| a != b)
	{
		panic!(
			"static GPU/CPU SVG differs at ({}, {}): {:?} vs {:?}",
			i % w as usize,
			i / w as usize,
			actual.pixels[i],
			expected[i]
		);
	}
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
