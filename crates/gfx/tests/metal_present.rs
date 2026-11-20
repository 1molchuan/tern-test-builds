//! A deferred Metal frame can upload, draw and present in one command buffer.
#![cfg(target_os = "macos")]

use std::ptr::NonNull;

use objc2_quartz_core::CAMetalLayer;
use stencil_color::Rgba;
use stencil_gfx::{
	GlyphImage, GlyphInstance, GlyphKey, GlyphSource, Gpu, Paint, Presented, Radii, Rect, Renderer,
	Scene, Surface, gpu::metal::committed_command_buffers,
};

/// Frames measured after setting up.
const FRAMES: u64 = 6;

struct Blocks;

impl GlyphSource for Blocks {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		Some(GlyphImage {
			width:  3,
			height: 3,
			left:   0,
			top:    3,
			data:   vec![255; 9],
			color:  false,
		})
	}
}

/// Renders and presents a moving square and, optionally, a new glyph.
fn present(
	gpu: &Gpu,
	renderer: &mut Renderer,
	surface: &mut Surface,
	x: f32,
	glyph: Option<GlyphKey>,
) -> Presented {
	let mut scene = Scene::new();
	scene.fill(Rect::new(x, 4.0, 16.0, 16.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	if let Some(key) = glyph {
		scene.glyphs(&[GlyphInstance { key, x, y: 28.0 }], &Paint::Solid(Rgba::WHITE));
	}
	renderer.render_surface(gpu, surface, &scene, &mut Blocks, 1.0, Rgba::BLACK)
}

#[test]
fn presented_frames_commit_one_command_buffer_each() {
	let gpu = Gpu::new().expect("GPU device");
	if gpu.info.backend != "Metal" {
		return;
	}
	let layer = CAMetalLayer::new();
	// SAFETY: `layer` is a live CAMetalLayer that outlives the surface, which
	// is dropped before it.
	let mut surface = unsafe { Surface::from_metal_layer(&gpu, NonNull::from(&*layer).cast()) }
		.expect("a surface on the layer");
	surface.configure(&gpu, 64, 48);
	let mut renderer = Renderer::new(&gpu);
	// The first frame sets up on this thread; the frames after it go to the
	// renderer's courier, as a window's do.
	for x in [0.0, 4.0] {
		assert_eq!(present(&gpu, &mut renderer, &mut surface, x, None), Presented::Shown);
	}
	// The second one's command buffer is committed beside this thread.
	surface.settle();
	for upload in [false, true] {
		let before = committed_command_buffers();
		for i in 0..FRAMES {
			let x = 8.0 + 4.0 * i as f32;
			let glyph = upload.then_some(GlyphKey(i + 1));
			assert_eq!(present(&gpu, &mut renderer, &mut surface, x, glyph), Presented::Shown);
		}
		surface.settle();
		assert_eq!(
			committed_command_buffers() - before,
			FRAMES,
			"one command buffer per presented frame, including glyph uploads: {upload}"
		);
	}
}
