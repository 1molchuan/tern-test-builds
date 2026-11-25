//! CSS-only native effects through `stencil_effects::Effects`: real
//! Document scenes, GPU pixels and retained images. No `Painted` or kit setup
//! participates in these cases.

use stencil_color::{Rgba, Rgba8};
use stencil_ui::{Document, NodeId, Tag, gfx};

fn document(css: &str, width: f32, height: f32) -> Document {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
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
	renderer.render_to_image(gpu, &scene, &mut doc.fonts, width, height, 1.0, Rgba::WHITE)
}

fn changed(a: &gfx::Image, b: &gfx::Image) -> usize {
	a.pixels
		.iter()
		.zip(&b.pixels)
		.filter(|(a, b)| a != b)
		.count()
}

#[test]
fn css_bridge_follows_and_releases_a_partner_in_another_fragment() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r"
		.dock, .sheet { position:absolute; background:black; border-radius:10px }
		.dock { left:20px; top:60px; width:100px; height:24px;
			-stencil-bridge:bridge(--menu top 10px 12px) }
		.sheet { left:44px; top:20px; width:52px; height:32px;
			-stencil-bridge-name:--menu }
		.sheet.raised { top:8px }
		.shell { position:absolute; inset:0 }
	",
		140.0,
		100.0,
	);
	let body = doc.body();
	let shell = element(&mut doc, body, "shell");
	let sheet = element(&mut doc, shell, "sheet");
	doc.set_retention(shell, stencil_ui::Retention::FRAGMENT);
	let chrome = element(&mut doc, body, "shell");
	doc.set_retention(chrome, stencil_ui::Retention::FRAGMENT);
	element(&mut doc, chrome, "dock");
	let black = Rgba8([0, 0, 0, 255]);
	let white = Rgba8([255, 255, 255, 255]);
	let joined = frame(&mut doc, &gpu, &mut renderer, 140, 100);
	assert_eq!(joined.pixel(55, 55), black, "the open gap becomes ink");
	assert_eq!(joined.pixel(39, 51), white, "the shoulder does not swell");
	doc.add_class(sheet, "raised");
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 140, 100).pixel(55, 55), white);
	doc.remove_class(sheet, "raised");
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 140, 100).pixel(55, 55), black);
	doc.remove(shell);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 140, 100).pixel(55, 55), white);
}

#[test]
fn css_lens_ripple_matrix_and_warp_have_identity_and_visible_nonidentity_pixels() {
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = document(
		r"
		.box{position:absolute;left:16px;top:16px;width:112px;height:80px;border-radius:18px;background:repeating-linear-gradient(90deg,red 0 4px,blue 4px 8px)}
		.lens{filter:analytic-lens(16px,8px 6px 4px)}
		.ripple{filter:ripple(50% 50%,8px,24,1,180);-stencil-time:.3s}
		.zero{filter:analytic-lens(16px,0 0 0) ripple(50% 50%,8px,24,1,180);-stencil-time:0s}
		.matrix{background:#4080c0;filter:color-matrix(0 0 1 0 0 0 1 0 0 0 1 0 0 0 0 0 0 0 1 0)}
		.warp{background:red;filter:snapshot-warp(.5,144px 0 32px 40px,-.4)}
		.gone{filter:dissolve(1,9)}
		@media(prefers-reduced-transparency:reduce){.lens{filter:none;background:#202020}}
		@media(prefers-contrast:more){.lens{outline:2px solid black}}
	",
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
	#[cfg(feature = "reduce-transparency")]
	{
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
	}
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
		r"
		.tile{position:absolute;left:8px;width:100px;height:40px;
		 background-image:mesh-gradient(vertices(vertex(red,0 0),vertex(red,100% 0),vertex(red,0 100%),vertex(red,100% 100%)),triangles(triangle(0 1 2),triangle(1 3 2)));
		 background-size:30px 40px}
		.space{top:8px;background-repeat:space no-repeat}
		.round{top:56px;background-repeat:round no-repeat}
		.text{top:104px;width:150px;height:48px;font:40px/48px Geist;color:transparent;
		 background-clip:text;background-repeat:no-repeat;background-size:24px 48px}
	",
		180.0,
		164.0,
	);
	let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fixtures");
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
		.box{position:absolute;left:8px;top:8px;width:64px;height:32px;background:repeating-linear-gradient(90deg,black 0 4px,white 4px 8px)}
		.gradient{filter:variable-blur(6px,linear-gradient(90deg,transparent 0 40%,black 60% 100%))}
		.url{filter:variable-blur(6px,url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16'%3E%3Crect width='16' height='16' fill='black'/%3E%3C/svg%3E"))}
		.luminance{mask-mode:luminance}
	"#,
		80.0,
		48.0,
	);
	let body = doc.body();
	let node = element(&mut doc, body, "box");
	doc.update(0.0);
	let plain = frame(&mut doc, &gpu, &mut renderer, 80, 48);
	doc.add_class(node, "gradient");
	let gradient = frame(&mut doc, &gpu, &mut renderer, 80, 48);
	assert_eq!(
		gradient.pixel(18, 24),
		plain.pixel(18, 24),
		"zero mask coverage preserves sharp source"
	);
	let blurred = gradient.pixel(50, 24).0[0];
	assert!((70..190).contains(&blurred), "opaque mask computes local Gaussian, got {blurred}");
	let retained = doc.scene(&gpu, &mut renderer).clone();
	doc.remove_class(node, "gradient");
	doc.add_class(node, "url");
	let alpha = frame(&mut doc, &gpu, &mut renderer, 80, 48);
	assert!(alpha.pixel(18, 24).0[0] > 70, "URL image alpha actually feeds a GPU blur mask");
	doc.add_class(node, "luminance");
	let luminance = frame(&mut doc, &gpu, &mut renderer, 80, 48);
	assert_eq!(
		luminance.pixel(18, 24),
		plain.pixel(18, 24),
		"opaque black has alpha one but luminance zero"
	);
	doc.remove(node);
	doc.flush();
	doc.scene(&gpu, &mut renderer);
	let replay = renderer.render_to_image(&gpu, &retained, &mut doc.fonts, 80, 48, 1.0, Rgba::WHITE);
	assert_eq!(gradient.pixels, replay.pixels, "scene lease outlives removed CSS mask/node");
}
