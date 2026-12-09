use stencil_media::Svg;

use super::*;
use crate::{Document, NodeId, Painted, Tag, gfx};

struct Figure {
	cache: ZoomRaster,
	svg:   Svg,
	pose:  Rect,
	ink:   Rgba,
}

impl Painted for Figure {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		self
			.cache
			.draw(cx, self.svg.drawing(), self.ink, self.pose, cx.content);
	}
}

fn frame(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer, now: f64) -> u32 {
	doc.update(now);
	doc.scene(gpu, renderer);
	let (scene, fonts) = doc.last_frame();
	renderer.render_offscreen(gpu, scene, fonts, 128, 32, 1.0, Rgba::TRANSPARENT);
	renderer.frame_timings().side_renders
}

fn pose(doc: &mut Document, node: NodeId, x: f32, zoom: f32) {
	doc.update_painted::<Figure, _>(node, |f| {
		f.pose = Rect::new(x, 0.0, zoom * 256.0, zoom * 32.0);
	})
	.unwrap();
}

#[test]
fn zoom_reuses_rasters_and_translucent_detail_meets_without_seams() {
	let gpu = gfx::Gpu::new().expect("GPU");
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = Document::new();
	assert!(
		doc.add_sheet("test.css", "body{margin:0}div{width:128px;height:32px;overflow:hidden}")
			.is_empty()
	);
	let node = doc.create(Tag::Div);
	doc.append(doc.body(), node);
	let svg = Svg::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 32"><rect width="256" height="32" fill="currentColor" opacity=".5"/><rect x="176" width="4" height="32" fill="blue"/></svg>"#, None).unwrap();
	let red = Rgba::new(1.0, 0.0, 0.0, 1.0);
	doc.set_painted(node, Figure {
		cache: ZoomRaster::default(),
		svg,
		pose: Rect::new(0.0, 0.0, 256.0, 32.0),
		ink: red,
	});
	doc.set_viewport(128.0, 32.0, 1.0);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 0.0), 1, "whole-image overview");
	pose(&mut doc, node, -10.0, 1.5);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 16.0), 0, "scale the overview");
	pose(&mut doc, node, -282.5, 2.0);
	assert_eq!(
		frame(&mut doc, &gpu, &mut renderer, 32.0),
		1,
		"one visible tile, not the entire level"
	);
	assert_eq!(
		frame(&mut doc, &gpu, &mut renderer, 48.0),
		1,
		"refines its other visible tile without input"
	);
	pose(&mut doc, node, -283.5, 2.0);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 64.0), 0, "warm pan");
	let (scene, fonts) = doc.last_frame();
	let image = renderer.render_to_image(&gpu, scene, fonts, 128, 32, 1.0, Rgba::TRANSPARENT);
	let sample = image.pixel(96, 16);
	assert!(sample.0[0] > 245 && (125..=130).contains(&sample.a()), "{sample:?}");
	for x in 97..105 {
		assert_eq!(image.pixel(x, 16), sample, "fractional tile join at 100.5px");
	}
	assert_eq!(image.pixel(72, 16).0[2], 255, "source UVs survive cropping");
	// The pixel read above was itself a side render. Drain that count before
	// measuring zoom-out.
	frame(&mut doc, &gpu, &mut renderer, 80.0);
	pose(&mut doc, node, -20.0, 1.75);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 96.0), 0, "zoom-out never requests vector work");
	pose(&mut doc, node, 2.0, 0.5);
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 112.0), 0, "whole-image coverage on zoom-out");
	doc.update_painted::<Figure, _>(node, |f| f.ink = Rgba::new(0.0, 1.0, 0.0, 1.0))
		.unwrap();
	assert_eq!(frame(&mut doc, &gpu, &mut renderer, 128.0), 1, "new theme discards stale tiles");
	let (scene, fonts) = doc.last_frame();
	let image = renderer.render_to_image(&gpu, scene, fonts, 128, 32, 1.0, Rgba::TRANSPARENT);
	assert!(image.pixel(10, 4).0[1] > 245);
}
