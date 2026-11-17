//! packages/ui eclipse shader: the field, particle and grade draws of
//! `Stencil::render`, with the pipelines, bindings and scene uniform built as
//! packages/ui/crate/src/lib.rs does (default palette, frame 600).

use std::f32::consts::TAU;

use stencil_gfx::{Gpu, wgpu};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture};

const SHADER: &str = include_str!("../../../../packages/ui/crate/src/shader.wgsl");
const MAX_PARTICLES: f32 = 30_000.0;
const DESIGN_AREA: f32 = 1920.0 * 1080.0;
const PALETTE: [[f32; 3]; 5] = [
	[56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0],
	[192.0 / 255.0, 132.0 / 255.0, 252.0 / 255.0],
	[70.0 / 255.0, 15.0 / 255.0, 85.0 / 255.0],
	[250.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0],
	[9.0 / 255.0, 9.0 / 255.0, 11.0 / 255.0],
];

#[derive(Clone, Copy)]
struct Draws {
	field:     bool,
	particles: bool,
	grade:     bool,
}

const ALL: Draws = Draws { field: true, particles: true, grade: true };

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::raw("ui_shader.frame", |gpu| Eclipse::new(gpu, [2560, 1600], ALL)),
		Case::raw("ui_shader.frame_4k", |gpu| Eclipse::new(gpu, [3840, 2160], ALL)),
		Case::raw("ui_shader.field", |gpu| {
			Eclipse::new(gpu, [3840, 2160], Draws {
				field:     true,
				particles: false,
				grade:     false,
			})
		}),
		Case::raw("ui_shader.particles", |gpu| {
			Eclipse::new(gpu, [3840, 2160], Draws {
				field:     false,
				particles: true,
				grade:     false,
			})
		}),
		Case::raw("ui_shader.grade", |gpu| {
			Eclipse::new(gpu, [3840, 2160], Draws {
				field:     false,
				particles: false,
				grade:     true,
			})
		}),
	]
}

struct Eclipse {
	target:     wgpu::Texture,
	bind_group: wgpu::BindGroup,
	field:      wgpu::RenderPipeline,
	particle:   wgpu::RenderPipeline,
	grade:      wgpu::RenderPipeline,
	particles:  u32,
	draws:      Draws,
}

impl Eclipse {
	fn new(gpu: &Gpu, [width, height]: [u32; 2], draws: Draws) -> Box<dyn RawFrame> {
		let device = &gpu.device;
		let format = wgpu::TextureFormat::Bgra8Unorm;
		let target = device.create_texture(&wgpu::TextureDescriptor {
			label: Some("ui eclipse"),
			size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
			mip_level_count: 1,
			sample_count: 1,
			dimension: wgpu::TextureDimension::D2,
			format,
			usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
			view_formats: &[],
		});
		let (data, particles) = scene(width as f32, height as f32, 600.0);
		let buffer = device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("ui eclipse scene"),
			size:               std::mem::size_of_val(&data) as u64,
			usage:              wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		gpu.queue
			.write_buffer(&buffer, 0, bytemuck::cast_slice(&data));
		let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("ui eclipse scene"),
			entries: &[wgpu::BindGroupLayoutEntry {
				binding:    0,
				visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
				ty:         wgpu::BindingType::Buffer {
					ty:                 wgpu::BufferBindingType::Uniform,
					has_dynamic_offset: false,
					min_binding_size:   None,
				},
				count:      None,
			}],
		});
		let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
			label:   Some("ui eclipse scene"),
			layout:  &layout,
			entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("ui eclipse"),
			bind_group_layouts: &[Some(&layout)],
			immediate_size:     0,
		});
		let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label:  Some("ui eclipse"),
			source: wgpu::ShaderSource::Wgsl(stencil_gfx::patch_wgsl(SHADER)),
		});
		let pipeline = |vertex: &str, fragment: &str, topology, blend| {
			device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
				label:          Some("ui eclipse"),
				layout:         Some(&pipeline_layout),
				vertex:         wgpu::VertexState {
					module:              &shader,
					entry_point:         Some(vertex),
					compilation_options: Default::default(),
					buffers:             &[],
				},
				fragment:       Some(wgpu::FragmentState {
					module:              &shader,
					entry_point:         Some(fragment),
					compilation_options: Default::default(),
					targets:             &[Some(wgpu::ColorTargetState {
						format,
						blend,
						write_mask: wgpu::ColorWrites::ALL,
					})],
				}),
				primitive:      wgpu::PrimitiveState { topology, ..Default::default() },
				depth_stencil:  None,
				multisample:    wgpu::MultisampleState::default(),
				multiview_mask: None,
				cache:          None,
			})
		};
		let field = pipeline(
			"fullscreen_vertex",
			"field_fragment",
			wgpu::PrimitiveTopology::TriangleList,
			None,
		);
		let particle = pipeline(
			"particle_vertex",
			"particle_fragment",
			wgpu::PrimitiveTopology::TriangleStrip,
			Some(wgpu::BlendState::ALPHA_BLENDING),
		);
		let grade = pipeline(
			"fullscreen_vertex",
			"grade_fragment",
			wgpu::PrimitiveTopology::TriangleList,
			Some(wgpu::BlendState::ALPHA_BLENDING),
		);
		Box::new(Self { target, bind_group, field, particle, grade, particles, draws })
	}
}

impl RawFrame for Eclipse {
	fn encode(&mut self, _: &Gpu, encoder: &mut wgpu::CommandEncoder, stamps: &Stamps) {
		let view = self
			.target
			.create_view(&wgpu::TextureViewDescriptor::default());
		let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label:                    Some("ui eclipse"),
			color_attachments:        &[Some(wgpu::RenderPassColorAttachment {
				view:           &view,
				depth_slice:    None,
				resolve_target: None,
				ops:            wgpu::Operations {
					load:  wgpu::LoadOp::Clear(wgpu::Color::BLACK),
					store: wgpu::StoreOp::Store,
				},
			})],
			depth_stencil_attachment: None,
			timestamp_writes:         stamps.only(),
			occlusion_query_set:      None,
			multiview_mask:           None,
		});
		pass.set_bind_group(0, &self.bind_group, &[]);
		if self.draws.field {
			pass.set_pipeline(&self.field);
			pass.draw(0..3, 0..1);
		}
		if self.draws.particles {
			pass.set_pipeline(&self.particle);
			pass.draw(0..4, 0..self.particles);
		}
		if self.draws.grade {
			pass.set_pipeline(&self.grade);
			pass.draw(0..3, 0..1);
		}
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}

/// lib.rs `write_scene`: the 36-float uniform and the live particle count.
fn scene(width: f32, height: f32, time_frames: f32) -> ([f32; 36], u32) {
	let scale = ((width * height) / DESIGN_AREA).sqrt().clamp(0.5, 2.0);
	let legacy_cx = -724.0 * scale + (width - 1920.0 * scale) * 0.4;
	let legacy_cy = 2000.0 * scale;
	let legacy_r = 2500.0 * scale;
	let legacy_top_x = legacy_cx + (legacy_r * legacy_r - legacy_cy * legacy_cy).sqrt();
	let edge_dx = width - legacy_cx;
	let legacy_right_y = if legacy_r > edge_dx {
		legacy_cy - (legacy_r * legacy_r - edge_dx * edge_dx).sqrt()
	} else {
		f32::INFINITY
	};
	let (p1x, p1y) = (legacy_top_x.min(width * 0.405), 0.0);
	let (p2x, p2y) = (width, legacy_right_y.min(height * 0.585));
	let (dx, dy) = (p2x - p1x, p2y - p1y);
	let chord = (dx * dx + dy * dy).sqrt();
	let sagitta = chord * 0.062;
	let radius = chord * chord / (8.0 * sagitta) + sagitta * 0.5;
	let center_x = (p1x + p2x) * 0.5 - dy / chord * (radius - sagitta);
	let center_y = (p1y + p2y) * 0.5 + dx / chord * (radius - sagitta);
	let dust_depth = 500.0 * scale;
	let (theta_min, theta_max) = visible_arc(width, height, center_x, center_y);
	let glimmer_k = TAU * 2.2 / (theta_max - theta_min);
	let particles =
		(0.10 * 0.25 * (theta_max - theta_min) * (radius - dust_depth * 0.5) * dust_depth * 0.25)
			.round()
			.min(MAX_PARTICLES);
	let head = [
		width,
		height,
		center_x,
		center_y,
		radius,
		scale,
		time_frames,
		0.0,
		theta_min,
		theta_max,
		glimmer_k,
		dust_depth,
		particles,
		0.0,
		0.0,
		0.0,
	];
	let mut data = [0.0_f32; 36];
	data[..16].copy_from_slice(&head);
	for (slot, color) in PALETTE.iter().enumerate() {
		data[16 + slot * 4..19 + slot * 4].copy_from_slice(color);
	}
	(data, particles as u32)
}

fn visible_arc(width: f32, height: f32, center_x: f32, center_y: f32) -> (f32, f32) {
	let mut theta_min = f32::INFINITY;
	let mut theta_max = f32::NEG_INFINITY;
	for step in 0..=32 {
		let ratio = step as f32 / 32.0;
		for (x, y) in [
			(width * ratio, 0.0),
			(width * ratio, height),
			(0.0, height * ratio),
			(width, height * ratio),
		] {
			let theta = (y - center_y).atan2(x - center_x);
			theta_min = theta_min.min(theta);
			theta_max = theta_max.max(theta);
		}
	}
	(theta_min - 0.04, theta_max + 0.04)
}
