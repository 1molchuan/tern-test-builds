//! Repeating gradients as backgrounds and masks: real Document scenes and
//! GPU pixels.

use stencil_color::Rgba;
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
