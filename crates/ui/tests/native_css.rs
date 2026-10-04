//! CSS-only native effects: real Document scenes, GPU pixels and retained
//! images. No Painter, lens registration or kit setup participates in these
//! cases.

use stencil_color::{Rgba, Rgba8};
use stencil_ui::{Document, NodeId, Tag, gfx};

fn document(css: &str, width: f32, height: f32) -> Document {
	let mut doc = Document::new();
	assert!(
		doc.add_sheet("native-css.css", &format!("body{{margin:0}}*{{box-sizing:border-box}}{css}"))
			.is_empty()
	);
	doc.set_viewport(width, height, 1.0);
	doc
}

fn element(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	doc.append(parent, node);
	node
}

fn frame(
	doc: &mut Document,
	gpu: &gfx::Gpu,
	renderer: &mut gfx::Renderer,
	width: u32,
	height: u32,
) -> gfx::Image {
	doc.flush();
	let scene = doc.scene(gpu, renderer).clone();
	renderer.render_to_image(gpu, &scene, &mut doc.glyph_source(), width, height, 1.0, Rgba::WHITE)
}

fn changed(a: &gfx::Image, b: &gfx::Image) -> usize {
	a.pixels
		.iter()
		.zip(&b.pixels)
		.filter(|(a, b)| a != b)
		.count()
}

#[test]
fn css_shape_masks_descendants_and_backdrop_and_class_removal_restores_box() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r#"
		.shape{position:absolute;left:8px;top:8px;width:180px;height:80px;
		 -stencil-shape:shape-union(24px,
		 round-rect(0 20px 32px 32px / 16px),round-rect(36px 20px 32px 32px / 16px),
		 round-rect(72px 20px 8px 8px / 4px),round-rect(84px 20px 8px 8px / 4px),
		 round-rect(96px 20px 8px 8px / 4px),round-rect(108px 20px 8px 8px / 4px),
		 round-rect(120px 20px 8px 8px / 4px),round-rect(132px 20px 8px 8px / 4px),
		 round-rect(144px 20px 8px 8px / 4px),round-rect(156px 20px 8px 8px / 4px));}
		.fill{position:absolute;inset:0;background:blue}
		.glass{top:108px;backdrop-filter:invert(1)}
		.plain{-stencil-shape:none}
	"#,
		200.0,
		200.0,
	);
	let body = doc.body();
	let shape = element(&mut doc, body, "shape");
	element(&mut doc, shape, "fill");
	let glass = element(&mut doc, body, "shape");
	doc.add_class(glass, "glass");
	doc.update(0.0);
	let image = frame(&mut doc, &gpu, &mut renderer, 200, 200);
	assert_eq!(image.pixel(24, 44), Rgba8([0, 0, 255, 255]));
	assert_eq!(image.pixel(42, 44), Rgba8([0, 0, 255, 255]), "smooth neck retains child content");
	assert_eq!(
		image.pixel(10, 10),
		Rgba8([255, 255, 255, 255]),
		"content outside the same shape is clipped"
	);
	assert_eq!(image.pixel(24, 144), Rgba8([0, 0, 0, 255]), "backdrop uses the analytic shape");
	assert_eq!(
		image.pixel(10, 110),
		Rgba8([255, 255, 255, 255]),
		"backdrop cannot escape the shape"
	);
	doc.add_class(shape, "plain");
	let plain = frame(&mut doc, &gpu, &mut renderer, 200, 200);
	assert_eq!(
		plain.pixel(10, 10),
		Rgba8([0, 0, 255, 255]),
		"class change updates paint order and layer mask"
	);
}

#[test]
fn all_procedural_backgrounds_use_css_tiles_tokens_and_keyframe_clock() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r#"
		:root{--hot:red;--cold:blue}
		.box{position:absolute;top:8px;width:80px;height:80px}
		.field{left:8px;background-image:color-field(anchor(var(--hot),25% 50%,60%,30px 0,1 0,0 0),anchor(var(--cold),75% 50%,60%));animation:clock 1s linear both}
		.mesh{left:96px;background-image:mesh-gradient(vertices(vertex(red,0 0),vertex(blue,100% 0),vertex(lime,0 100%),vertex(white,100% 100%)),triangles(triangle(0 1 2),triangle(1 3 2)));background-size:40px 40px;background-position:0 0;background-repeat:repeat}
		.perimeter{left:184px;background-image:perimeter-gradient(8px,0,red 0%,blue 50%,red 100%)}
		.phase{background-image:perimeter-gradient(8px,.5,red 0%,blue 50%,red 100%)}
		@keyframes clock{from{-stencil-time:0s}to{-stencil-time:1s}}
	"#,
		272.0,
		100.0,
	);
	let body = doc.body();
	for class in ["field", "mesh"] {
		let n = element(&mut doc, body, "box");
		doc.add_class(n, class);
	}
	let perimeter = element(&mut doc, body, "box");
	doc.add_class(perimeter, "perimeter");
	doc.update(0.0);
	doc.seek_animations(0.0);
	let first = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert!(first.pixel(20, 48).0[0] > first.pixel(20, 48).0[2], "CSS token gives red anchor");
	assert_eq!(first.pixel(100, 12), first.pixel(140, 52), "mesh repeats with CSS background-size");
	assert!(
		first.pixel(100, 12).0[0] > first.pixel(130, 12).0[0],
		"mesh vertices are not a hardcoded palette"
	);
	doc.seek_animations(500.0);
	let advanced = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert!(changed(&first, &advanced) > 100, "CSS time keyframes change field pixels");
	doc.seek_animations(0.0);
	let rewound = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert_eq!(first.pixels, rewound.pixels, "document seek exactly replays the field");
	doc.seek_animations(500.0);
	let replayed = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert_eq!(advanced.pixels, replayed.pixels, "repeated forward seek exactly replays pixels");

	doc.seek_animations(1000.0);
	let finished = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert!(changed(&replayed, &finished) > 100, "the final input step reaches its authored time");
	doc.seek_animations(0.0);
	let held = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert_eq!(
		finished.pixels, held.pixels,
		"finished effects hold; document seek moves running ones"
	);

	doc.add_class(perimeter, "phase");
	let shifted = frame(&mut doc, &gpu, &mut renderer, 272, 100);
	assert!(changed(&held, &shifted) > 100, "perimeter phase affects actual GPU paint");
}

#[test]
fn css_lens_ripple_matrix_and_warp_have_identity_and_visible_nonidentity_pixels() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r#"
		.box{position:absolute;left:16px;top:16px;width:112px;height:80px;border-radius:18px;background:repeating-linear-gradient(90deg,red 0 4px,blue 4px 8px)}
		.lens{filter:analytic-lens(16px,8px 6px 4px)}
		.ripple{filter:ripple(50% 50%,8px,24,1,180);-stencil-time:.3s}
		.zero{filter:analytic-lens(16px,0 0 0) ripple(50% 50%,8px,24,1,180);-stencil-time:0s}
		.matrix{background:#4080c0;filter:color-matrix(0 0 1 0 0 0 1 0 0 0 1 0 0 0 0 0 0 0 1 0)}
		.warp{background:red;filter:snapshot-warp(.5,144px 0 32px 40px,-.4)}
		.gone{filter:dissolve(1,9)}
		@media(prefers-reduced-transparency:reduce){.lens{filter:none;background:#202020}}
		@media(prefers-contrast:more){.lens{outline:2px solid black}}
	"#,
		272.0,
		120.0,
	);
	let body = doc.body();
	let node = element(&mut doc, body, "box");
	doc.update(0.0);
	let plain = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	doc.add_class(node, "zero");
	let zero = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert_eq!(plain.pixels, zero.pixels, "native identity filters leave static pixels unchanged");
	doc.remove_class(node, "zero");
	doc.add_class(node, "lens");
	let lens = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert!(changed(&plain, &lens) > 100, "analytic border-radius lens needs no map registration");
	doc.set_reduced_transparency(true);
	doc.set_increased_contrast(true);
	let opaque = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert_eq!(
		opaque.pixel(60, 50),
		Rgba8([32, 32, 32, 255]),
		"preference CSS provides opaque material"
	);
	doc.set_reduced_transparency(false);
	doc.set_increased_contrast(false);
	doc.remove_class(node, "lens");
	doc.add_class(node, "ripple");
	let ripple = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert!(changed(&plain, &ripple) > 100, "CSS normalized center and seconds drive ripple");
	doc.remove_class(node, "ripple");
	doc.add_class(node, "matrix");
	let matrix = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert_eq!(matrix.pixel(60, 50), Rgba8([192, 128, 64, 255]));
	doc.remove_class(node, "matrix");
	doc.add_class(node, "warp");
	let warp = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert!(
		(130..230).any(|x| warp.pixel(x, 40).0[1] < 100),
		"external warp target is not cropped to source box"
	);
	doc.remove_class(node, "warp");
	doc.add_class(node, "gone");
	let gone = frame(&mut doc, &gpu, &mut renderer, 272, 120);
	assert_eq!(gone.pixel(60, 50), Rgba8([255, 255, 255, 255]));
}

#[test]
fn procedural_background_space_round_and_text_no_repeat_keep_css_clipping() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r#"
		.tile{position:absolute;left:8px;width:100px;height:40px;
		 background-image:mesh-gradient(vertices(vertex(red,0 0),vertex(red,100% 0),vertex(red,0 100%),vertex(red,100% 100%)),triangles(triangle(0 1 2),triangle(1 3 2)));
		 background-size:30px 40px}
		.space{top:8px;background-repeat:space no-repeat}
		.round{top:56px;background-repeat:round no-repeat}
		.text{top:104px;width:150px;height:48px;font:40px/48px Geist;color:transparent;
		 background-clip:text;background-repeat:no-repeat;background-size:24px 48px}
	"#,
		180.0,
		164.0,
	);
	let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
	doc.fonts
		.add_face("Geist", &fonts.join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	let body = doc.body();
	for class in ["space", "round"] {
		let n = element(&mut doc, body, "tile");
		doc.add_class(n, class);
	}
	let text = element(&mut doc, body, "tile");
	doc.add_class(text, "text");
	doc.append_text(text, "HHHH");
	doc.update(0.0);
	let image = frame(&mut doc, &gpu, &mut renderer, 180, 164);
	assert_eq!(image.pixel(20, 24), Rgba8([255, 0, 0, 255]));
	assert_eq!(
		image.pixel(40, 24),
		Rgba8([255, 255, 255, 255]),
		"space creates an actual transparent gap"
	);
	assert_eq!(
		image.pixel(40, 72),
		Rgba8([255, 0, 0, 255]),
		"round resizes tiles instead of inserting a gap"
	);
	assert!(
		(104..152).any(|y| (8..32).any(|x| image.pixel(x, y).0[1] < 128)),
		"procedural paint reaches shaped glyphs"
	);
	assert!(
		(104..152).all(|y| (33..158).all(|x| image.pixel(x, y) == Rgba8([255, 255, 255, 255]))),
		"no-repeat never repeats procedural glyph paint beyond its image tile"
	);
}

#[test]
fn variable_blur_masks_are_spatial_and_survive_class_change_and_source_removal() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r#"
		.box{position:absolute;left:16px;top:16px;width:128px;height:96px;background:repeating-linear-gradient(90deg,black 0 4px,white 4px 8px)}
		.gradient{filter:variable-blur(6px,linear-gradient(90deg,transparent 0 40%,black 60% 100%))}
		.url{filter:variable-blur(6px,url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16'%3E%3Crect width='16' height='16' fill='black'/%3E%3C/svg%3E"))}
		.luminance{mask-mode:luminance}
	"#,
		160.0,
		128.0,
	);
	let body = doc.body();
	let node = element(&mut doc, body, "box");
	doc.update(0.0);
	let plain = frame(&mut doc, &gpu, &mut renderer, 160, 128);
	doc.add_class(node, "gradient");
	let gradient = frame(&mut doc, &gpu, &mut renderer, 160, 128);
	assert_eq!(
		gradient.pixel(34, 60),
		plain.pixel(34, 60),
		"zero mask coverage preserves sharp source"
	);
	let blurred = gradient.pixel(122, 60).0[0];
	assert!((70..190).contains(&blurred), "opaque mask computes local Gaussian, got {blurred}");
	let retained = doc.scene(&gpu, &mut renderer).clone();
	doc.remove_class(node, "gradient");
	doc.add_class(node, "url");
	let alpha = frame(&mut doc, &gpu, &mut renderer, 160, 128);
	assert!(alpha.pixel(34, 60).0[0] > 70, "URL image alpha actually feeds a GPU blur mask");
	doc.add_class(node, "luminance");
	let luminance = frame(&mut doc, &gpu, &mut renderer, 160, 128);
	assert_eq!(
		luminance.pixel(34, 60),
		plain.pixel(34, 60),
		"opaque black has alpha one but luminance zero"
	);
	doc.remove(node);
	let _ = frame(&mut doc, &gpu, &mut renderer, 160, 128);
	let replay = renderer.render_to_image(
		&gpu,
		&retained,
		&mut doc.glyph_source(),
		160,
		128,
		1.0,
		Rgba::WHITE,
	);
	assert_eq!(gradient.pixels, replay.pixels, "scene lease outlives removed CSS mask/node");
}

#[test]
fn repeating_radial_gradient_repeats_its_rings_out_to_the_box_edge() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		".box{position:absolute;left:0;top:0;width:120px;height:120px;background:\
		 repeating-radial-gradient(circle,red 0 4px,transparent 4px 9px)}",
		120.0,
		120.0,
	);
	let body = doc.body();
	element(&mut doc, body, "box");
	doc.update(0.0);
	let image = frame(&mut doc, &gpu, &mut renderer, 120, 120);
	let red = |x: u32, y: u32| {
		let [r, g, b, _] = image.pixel(x, y).0;
		r > 240 && g < 16 && b < 16
	};
	let white = |x: u32, y: u32| image.pixel(x, y).0.iter().all(|&c| c > 240);
	// Pixel centers sit 1.5 px (red band) or 6.5 px (gap) past a 9 px period
	// boundary measured from the box center (60, 60).
	assert!(red(61, 60), "first cycle: red core");
	assert!(white(66, 60), "first cycle: transparent gap");
	assert!(red(70, 60), "second ring repeats the red band");
	assert!(white(75, 60), "second ring repeats the gap");
	assert!(red(60, 88), "fourth ring repeats vertically");
	assert!(red(31, 60), "rings repeat on the near side too");
}

#[test]
fn repeating_gradient_mask_images_repeat_their_cycle() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r"
		.stripes{position:absolute;left:0;top:0;width:120px;height:40px;background:blue;
		 mask-image:repeating-linear-gradient(90deg,black 0 4px,transparent 4px 10px)}
		.rings{position:absolute;left:0;top:40px;width:120px;height:120px;background:red;
		 mask-image:repeating-radial-gradient(circle,black 0 4px,transparent 4px 9px)}
	",
		120.0,
		160.0,
	);
	let body = doc.body();
	element(&mut doc, body, "stripes");
	element(&mut doc, body, "rings");
	doc.update(0.0);
	let image = frame(&mut doc, &gpu, &mut renderer, 120, 160);
	let shown = |x: u32, y: u32, channel: usize| {
		let px = image.pixel(x, y).0;
		px[channel] > 240 && (0..3).filter(|&c| c != channel).all(|c| px[c] < 16)
	};
	let white = |x: u32, y: u32| image.pixel(x, y).0.iter().all(|&c| c > 240);
	// Stripes: pixel centers 1.5 px (opaque) or 6.5 px (masked out) into a
	// 10 px period.
	assert!(shown(1, 20, 2), "first stripe shows the box");
	assert!(white(6, 20), "first gap masks the box out");
	assert!(shown(11, 20, 2), "second stripe repeats the opaque band");
	assert!(white(16, 20), "second gap repeats");
	assert!(shown(51, 20, 2), "sixth stripe still repeats");
	// Rings: 9 px period measured from the box center (60, 100).
	assert!(shown(61, 100, 0), "first ring shows the box");
	assert!(white(66, 100), "first gap masks the box out");
	assert!(shown(70, 100, 0), "second ring repeats the opaque band");
	assert!(white(75, 100), "second ring repeats the gap");
	assert!(shown(60, 128, 0), "fourth ring repeats vertically");
}
