//! GPU side of the SVG noise idiom ([`Turbulence`]): one pipeline drawing
//! Chrome's noise (`shaders/turbulence.wgsl`) into an SVG raster image.
//!
//! Planning ([`Canvas::render_turbulence`]) records a render for each SVG
//! raster cache miss; [`Canvas::encode_turbulence`] encodes them ahead of
//! the canvas's planned ops, so every canvas samples finished renders in the
//! same submission.

use wgpu::util::DeviceExt;

use crate::{
	Gpu,
	canvas::Canvas,
	gpu_types::TurbulenceParams,
	renderer::{Shared, TARGET_FORMAT},
	svg::{Grid, Turbulence},
};

/// The noise pipeline and the layout of its parameters, built when the first
/// noise draws ([`Shared::turbulence_pipe`]).
#[derive(Debug)]
pub struct TurbulencePipe {
	layout:   wgpu::BindGroupLayout,
	pipeline: wgpu::RenderPipeline,
}

/// A noise render [`Canvas::encode_turbulence`] draws this frame.
#[derive(Debug)]
pub struct TurbulencePass {
	/// The image it fills.
	image:   u64,
	/// Its parameters.
	bind:    wgpu::BindGroup,
	/// The texels the filter's crop covers (x, y, width, height); the rest
	/// stays transparent.
	scissor: Option<[u32; 4]>,
}

impl TurbulencePipe {
	fn new(device: &wgpu::Device) -> Self {
		let _span = tracing::debug_span!("turbulence_pipeline").entered();
		let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil turbulence"),
			entries: &[wgpu::BindGroupLayoutEntry {
				binding:    0,
				visibility: wgpu::ShaderStages::FRAGMENT,
				ty:         wgpu::BindingType::Buffer {
					ty:                 wgpu::BufferBindingType::Uniform,
					has_dynamic_offset: false,
					min_binding_size:   wgpu::BufferSize::new(size_of::<TurbulenceParams>() as u64),
				},
				count:      None,
			}],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("stencil turbulence"),
			bind_group_layouts: &[Some(&layout)],
			immediate_size:     0,
		});
		let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label:  Some("stencil turbulence"),
			source: wgpu::ShaderSource::Wgsl(crate::patch_wgsl(include_str!(
				"shaders/turbulence.wgsl"
			))),
		});
		let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
			label:          Some("stencil turbulence"),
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
					format:     TARGET_FORMAT,
					blend:      None,
					write_mask: wgpu::ColorWrites::ALL,
				})],
			}),
			multiview_mask: None,
			cache:          None,
		});
		Self { layout, pipeline }
	}
}

impl Canvas {
	/// A new image of `grid` showing `noise` at `scale` device px per user
	/// unit; its render is recorded for [`Self::encode_turbulence`].
	pub(crate) fn render_turbulence(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		noise: &Turbulence,
		scale: f32,
		grid: Grid,
	) -> u64 {
		let device = &gpu.device;
		let pipe = sh
			.turbulence_pipe
			.get_or_insert_with(|| TurbulencePipe::new(device));
		let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil turbulence"),
			contents: bytemuck::bytes_of(&noise.params(grid.origin, scale)),
			usage:    wgpu::BufferUsages::UNIFORM,
		});
		let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
			label:   Some("stencil turbulence"),
			layout:  &pipe.layout,
			entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
		});
		let image = sh.insert_render_image(device, grid.size);
		let scissor = noise.scissor(grid.origin, scale, grid.size);
		self
			.turbulence_passes
			.push(TurbulencePass { image, bind, scissor });
		image
	}

	/// Encodes this canvas's noise renders (one pass each: clear, then the
	/// noise over the crop); the first takes `stamp`. Returns how many
	/// passes it began.
	pub(crate) fn encode_turbulence(
		&self,
		sh: &Shared,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> u32 {
		let Some(pipe) = &sh.turbulence_pipe else {
			return 0;
		};
		let mut passes = 0;
		for pass in &self.turbulence_passes {
			let Some(image) = sh.images.get(&pass.image) else {
				continue;
			};
			let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
				label: Some("stencil turbulence"),
				color_attachments: &[Some(wgpu::RenderPassColorAttachment {
					view:           &image.view,
					depth_slice:    None,
					resolve_target: None,
					ops:            wgpu::Operations {
						load:  wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
						store: wgpu::StoreOp::Store,
					},
				})],
				timestamp_writes: stamp.take(),
				..Default::default()
			});
			passes += 1;
			if let Some([x, y, w, h]) = pass.scissor {
				rpass.set_pipeline(&pipe.pipeline);
				rpass.set_bind_group(0, &pass.bind, &[]);
				rpass.set_scissor_rect(x, y, w, h);
				rpass.draw(0..3, 0..1);
			}
		}
		passes
	}
}
