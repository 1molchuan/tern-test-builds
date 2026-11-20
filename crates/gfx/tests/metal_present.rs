//! A window frame on Metal goes out in one command buffer, which also presents
//! its drawable.
#![cfg(target_os = "macos")]

use std::ptr::NonNull;

use objc2_quartz_core::CAMetalLayer;
use parking_lot::Mutex;
use stencil_color::Rgba;
use stencil_gfx::{
	GlyphImage, GlyphInstance, GlyphKey, GlyphSource, Gpu, Paint, Presented, Radii, Rect, Renderer,
	Scene, Surface, gpu::metal::committed_command_buffers,
};

/// Frames measured after setting up.
const FRAMES: u64 = 6;

/// The command buffer counter is process-wide, even across devices.
static MEASURE: Mutex<()> = Mutex::new(());

/// No glyphs: the frames draw none.
struct NoGlyphs;

impl GlyphSource for NoGlyphs {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		None
	}
}

/// A small glyph for each new key; every rasterization requires an upload.
#[derive(Default)]
struct Blocks {
	rasterized: u64,
}

impl GlyphSource for Blocks {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		self.rasterized += 1;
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

/// Renders and presents a frame whose square sits at `x`.
fn present(gpu: &Gpu, renderer: &mut Renderer, surface: &mut Surface, x: f32) -> Presented {
	let mut scene = Scene::new();
	scene.fill(Rect::new(x, 4.0, 16.0, 16.0), Radii::ZERO, &Paint::Solid(Rgba::WHITE));
	renderer.render_surface(gpu, surface, &scene, &mut NoGlyphs, 1.0, Rgba::BLACK)
}

/// A warmed surface and renderer, ready to measure without setup work.
fn measure(test: impl FnOnce(&Gpu, &mut Renderer, &mut Surface)) {
	let _exclusive = MEASURE.lock();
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
		assert_eq!(present(&gpu, &mut renderer, &mut surface, x), Presented::Shown);
	}
	// The second one's command buffer is committed beside this thread.
	surface.settle();
	test(&gpu, &mut renderer, &mut surface);
}

#[test]
fn presented_frames_commit_one_command_buffer_each() {
	measure(|gpu, renderer, surface| {
		let before = committed_command_buffers();
		for i in 0..FRAMES {
			let x = 8.0 + 4.0 * i as f32;
			assert_eq!(present(gpu, renderer, surface, x), Presented::Shown);
		}
		surface.settle();
		assert_eq!(
			committed_command_buffers() - before,
			FRAMES,
			"one command buffer per presented frame, its present included"
		);
	});
}

#[test]
fn presented_frames_with_new_glyphs_commit_one_command_buffer_each() {
	measure(|gpu, renderer, surface| {
		let mut glyphs = Blocks::default();
		let before = committed_command_buffers();
		for i in 0..FRAMES {
			let mut scene = Scene::new();
			let glyph = GlyphInstance { key: GlyphKey(i), x: 8.0 + 4.0 * i as f32, y: 14.0 };
			scene.glyphs(&[glyph], &Paint::Solid(Rgba::WHITE));
			assert_eq!(
				renderer.render_surface(gpu, surface, &scene, &mut glyphs, 1.0, Rgba::BLACK),
				Presented::Shown
			);
		}
		surface.settle();
		gpu.wait_idle();
		assert_eq!(gpu.failures(), 0);
		assert_eq!(glyphs.rasterized, FRAMES, "a new glyph was rasterized for each frame");
		assert_eq!(committed_command_buffers() - before, FRAMES, "glyph blits share the frame");
	});
}
