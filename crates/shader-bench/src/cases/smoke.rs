//! Harness self-checks and templates: a scene case (rounded fills and
//! shadows) and a raw case (one clear pass). Compared against an unchanged
//! checkout they show the timing noise floor.

use stencil_color::Rgba;
use stencil_gfx::{Gpu, Paint, Radii, Rect, Scene, Shadow, wgpu};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture};

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::scene("smoke.cards", [1600, 1000], |_, _| cards()),
		Case::raw("smoke.clear", Clear::new),
	]
}

/// A grid of shadowed rounded cards.
fn cards() -> Scene {
	let mut scene = Scene::new();
	let shadow = Shadow {
		offset: [0.0, 4.0],
		blur:   12.0,
		spread: 0.0,
		color:  Rgba::new(0.0, 0.0, 0.0, 0.4),
		inset:  false,
	};
	for row in 0..12u8 {
		for col in 0..20u8 {
			let rect = Rect::new(f32::from(col) * 80.0 + 8.0, f32::from(row) * 80.0 + 8.0, 64.0, 64.0);
			let shade = f32::from(row * 20 + col) / 240.0;
			scene.shadow(rect, Radii::all(10.0), &shadow);
			scene.fill(rect, Radii::all(10.0), &Paint::Solid(Rgba::new(shade, 0.5, 1.0 - shade, 1.0)));
		}
	}
	scene
}

/// One pass clearing a 2048x2048 target.
struct Clear {
	target: wgpu::Texture,
}

impl Clear {
	fn new(gpu: &Gpu) -> Box<dyn RawFrame> {
		let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
			label:           Some("smoke clear"),
			size:            wgpu::Extent3d {
				width:                 2048,
				height:                2048,
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count:    1,
			dimension:       wgpu::TextureDimension::D2,
			format:          wgpu::TextureFormat::Rgba8Unorm,
			usage:           wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
			view_formats:    &[],
		});
		Box::new(Self { target })
	}
}

impl RawFrame for Clear {
	fn encode(&mut self, _: &Gpu, encoder: &mut wgpu::CommandEncoder, stamps: &Stamps) {
		let view = self
			.target
			.create_view(&wgpu::TextureViewDescriptor::default());
		encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label:                    Some("smoke clear"),
			color_attachments:        &[Some(wgpu::RenderPassColorAttachment {
				view:           &view,
				depth_slice:    None,
				resolve_target: None,
				ops:            wgpu::Operations {
					load:  wgpu::LoadOp::Clear(wgpu::Color { r: 0.25, g: 0.5, b: 0.75, a: 1.0 }),
					store: wgpu::StoreOp::Store,
				},
			})],
			depth_stencil_attachment: None,
			timestamp_writes:         stamps.only(),
			occlusion_query_set:      None,
			multiview_mask:           None,
		});
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}
