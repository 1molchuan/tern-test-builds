//! SVG `feTurbulence` noise (`gfx/src/shaders/turbulence.wgsl`): the real
//! shader with the pipeline `turbulence_render.rs` builds (crate-private, so
//! rebuilt here), filling a full-window target with Skia-style lattice tables.

use stencil_gfx::{Gpu, wgpu};
use wgpu::util::DeviceExt;

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture};

const FRACTAL: u32 = 1;
const STITCH: u32 = 2;
const LINEAR: u32 = 4;
const MATRIX: u32 = 8;
const MATRIX_LINEAR: u32 = 16;

const SIZE: [u32; 2] = [2560, 1600];

/// Matches `TurbulenceParams` (gpu_types.rs).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
	offset:    [f32; 2],
	scale:     f32,
	octaves:   u32,
	freq:      [f32; 2],
	stitch:    [f32; 2],
	flags:     u32,
	pad:       [u32; 3],
	matrix:    [f32; 16],
	bias:      [f32; 4],
	selector:  [u32; 64],
	gradients: [u32; 1024],
}

/// This module's cases.
pub fn cases() -> Vec<Case> {
	let case = |name: &str, octaves: u32, flags: u32, freq: f32, stitch: bool| {
		Case::raw(&format!("gfx_turbulence.{name}"), move |gpu| {
			Noise::new(gpu, octaves, flags, freq, stitch)
		})
	};
	vec![
		// The page grain idiom: fractalNoise, high frequency, stitched,
		// linearRGB noise through a linearRGB color matrix (SVG defaults).
		case("grain4_stitch", 4, FRACTAL | LINEAR | MATRIX | MATRIX_LINEAR, 0.8, true),
		case("fractal1", 1, FRACTAL, 0.01, false),
		case("fractal4", 4, FRACTAL, 0.02, false),
		case("fractal9_linear", 9, FRACTAL | LINEAR, 0.65, false),
		case("turb3", 3, 0, 0.015, false),
		case("turb8_stitch", 8, STITCH, 0.03, true),
		case("fractal6_linear_matrix", 6, FRACTAL | LINEAR | MATRIX, 0.05, false),
		case("turb2_matrix_linear", 2, MATRIX | MATRIX_LINEAR, 0.008, false),
	]
}

/// Deterministic xorshift.
struct Rng(u32);

impl Rng {
	fn next(&mut self) -> u32 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		self.0
	}
}

fn params(octaves: u32, flags: u32, freq: f32, stitch: bool) -> Params {
	let mut rng = Rng(0x1234_5678);
	let mut perm: Vec<u8> = (0..=255).collect();
	for i in (1..256).rev() {
		perm.swap(i, rng.next() as usize % (i + 1));
	}
	let mut selector = [0u32; 64];
	for (k, &p) in perm.iter().enumerate() {
		selector[k / 4] |= u32::from(p) << ((k % 4) * 8);
	}
	let mut gradients = [0u32; 1024];
	for g in &mut gradients {
		*g = rng.next();
	}
	let matrix = [0.3, 0.6, 0.1, 0.0, 0.2, 0.5, 0.3, 0.0, 0.1, 0.2, 0.7, 0.0, 0.0, 0.0, 0.0, 1.0];
	let stitch_size = if stitch { [37.0, 23.0] } else { [0.0, 0.0] };
	Params {
		offset: [13.0, 7.0],
		scale: 2.0,
		octaves,
		freq: [freq, freq * 1.3],
		stitch: stitch_size,
		flags: flags | if stitch { STITCH } else { 0 },
		pad: [0; 3],
		matrix,
		bias: [0.05, 0.0, -0.02, 0.0],
		selector,
		gradients,
	}
}

struct Noise {
	target:   wgpu::Texture,
	view:     wgpu::TextureView,
	pipeline: wgpu::RenderPipeline,
	bind:     wgpu::BindGroup,
}

impl Noise {
	fn new(gpu: &Gpu, octaves: u32, flags: u32, freq: f32, stitch: bool) -> Box<dyn RawFrame> {
		let device = &gpu.device;
		let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("turbulence"),
			entries: &[wgpu::BindGroupLayoutEntry {
				binding:    0,
				visibility: wgpu::ShaderStages::FRAGMENT,
				ty:         wgpu::BindingType::Buffer {
					ty:                 wgpu::BufferBindingType::Uniform,
					has_dynamic_offset: false,
					min_binding_size:   wgpu::BufferSize::new(size_of::<Params>() as u64),
				},
				count:      None,
			}],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("turbulence"),
			bind_group_layouts: &[Some(&layout)],
			immediate_size:     0,
		});
		let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label:  Some("turbulence"),
			source: wgpu::ShaderSource::Wgsl(stencil_gfx::patch_wgsl(include_str!(
				"../../../gfx/src/shaders/turbulence.wgsl"
			))),
		});
		let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
			label:          Some("turbulence"),
			layout:         Some(&pipeline_layout),
			vertex:         wgpu::VertexState {
				module:              &module,
				entry_point:         Some("vs_turbulence"),
				compilation_options: wgpu::PipelineCompilationOptions::default(),
				buffers:             &[],
			},
			primitive:      wgpu::PrimitiveState::default(),
			depth_stencil:  None,
			multisample:    wgpu::MultisampleState::default(),
			fragment:       Some(wgpu::FragmentState {
				module:              &module,
				entry_point:         Some("fs_turbulence"),
				compilation_options: wgpu::PipelineCompilationOptions::default(),
				targets:             &[Some(wgpu::ColorTargetState {
					format:     wgpu::TextureFormat::Rgba8Unorm,
					blend:      None,
					write_mask: wgpu::ColorWrites::ALL,
				})],
			}),
			multiview_mask: None,
			cache:          None,
		});
		let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("turbulence"),
			contents: bytemuck::bytes_of(&params(octaves, flags, freq, stitch)),
			usage:    wgpu::BufferUsages::UNIFORM,
		});
		let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
			label:   Some("turbulence"),
			layout:  &layout,
			entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
		});
		let target = device.create_texture(&wgpu::TextureDescriptor {
			label:           Some("turbulence"),
			size:            wgpu::Extent3d {
				width:                 SIZE[0],
				height:                SIZE[1],
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count:    1,
			dimension:       wgpu::TextureDimension::D2,
			format:          wgpu::TextureFormat::Rgba8Unorm,
			usage:           wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
			view_formats:    &[],
		});
		let view = target.create_view(&wgpu::TextureViewDescriptor::default());
		Box::new(Self { target, view, pipeline, bind })
	}
}

impl RawFrame for Noise {
	fn encode(&mut self, _gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, stamps: &Stamps) {
		let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
			label:                    Some("turbulence"),
			color_attachments:        &[Some(wgpu::RenderPassColorAttachment {
				view:           &self.view,
				depth_slice:    None,
				resolve_target: None,
				ops:            wgpu::Operations {
					load:  wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
					store: wgpu::StoreOp::Store,
				},
			})],
			depth_stencil_attachment: None,
			timestamp_writes:         stamps.only(),
			occlusion_query_set:      None,
			multiview_mask:           None,
		});
		pass.set_pipeline(&self.pipeline);
		pass.set_bind_group(0, &self.bind, &[]);
		pass.draw(0..3, 0..1);
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}
