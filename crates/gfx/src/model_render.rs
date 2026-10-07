//! GPU side of [`Scene::model`](crate::Scene::model): per-model vertex,
//! index and material resources uploaded once, per-draw offscreen renders
//! (depth-tested, multisampled, resolved into an image the draw composites
//! like [`Scene::image`](crate::Scene::image)) reused while their view and
//! size hold, and the pipelines drawing them.
//!
//! Planning ([`Renderer::render_model`]) records the renders a frame needs;
//! [`Renderer::encode_models`] encodes them ahead of every planned op, so all
//! render entry points sample finished renders in the same submission.

use std::{
	hash::Hasher,
	ops::Range,
	sync::{Arc, Weak},
};

use rustc_hash::FxHasher;
use wgpu::util::DeviceExt;

use crate::{
	Gpu,
	damage::Feed,
	image::{ImageData, ImageFormat},
	model::{Model, ModelVertex, ModelView, ModelWrap, Topology},
	renderer::{Renderer, TARGET_FORMAT},
};

/// Depth attachment format of model renders.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// MSAA samples of model renders where the GPU supports them.
const SAMPLES: u32 = 4;
/// Stride of one material's uniform in a model's material buffer (every
/// adapter's uniform offset alignment divides it).
const MATERIAL_SLOT: u64 = 256;
/// Frames a model's GPU data survives without being drawn while its `Arc`
/// lives (a model scrolled away, a layer reusing its raster).
const IDLE_FRAMES: u64 = 600;
/// Frames an unused pair of render attachments is kept.
const ATTACHMENT_FRAMES: u64 = 120;
/// Frames a render survives undrawn: plans alternating between sizes (a
/// window and its snapshots) each keep theirs.
const RENDER_FRAMES: u64 = 120;
/// Most renders kept per model; the least recently drawn go first.
const MAX_RENDERS: usize = 3;

/// Per-render uniform: [`ModelView`] at a device size.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
	clip:  [f32; 16],
	view:  [f32; 16],
	base:  [f32; 4],
	size:  [f32; 2],
	point: f32,
	pad:   f32,
}

/// Per-material uniform (`Material` in `model.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
	diffuse:  [f32; 4],
	specular: [f32; 4],
	/// Straight sRGB emissive; alpha scales it.
	emissive: [f32; 4],
	/// Shininess, opacity, unlit, has diffuse.
	params:   [f32; 4],
	/// Wrap along u and v ([`wrap_code`]), vertex colors on, one-sided.
	options:  [f32; 4],
}

/// A [`ModelWrap`] as `model.wgsl` reads it.
const fn wrap_code(wrap: ModelWrap) -> f32 {
	match wrap {
		ModelWrap::Repeat => 0.0,
		ModelWrap::Clamp => 1.0,
		ModelWrap::Once => 2.0,
	}
}

/// 1.0 for true, 0.0 for false: a flag in a uniform.
const fn flag(on: bool) -> f32 {
	if on { 1.0 } else { 0.0 }
}

/// Vertex attributes of [`ModelVertex`], per vertex or per point instance.
const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
	0 => Float32x3,
	1 => Float32x3,
	2 => Float32x2,
	3 => Unorm8x4,
];

/// Model pipelines, layouts and fixed resources, built on first use.
#[derive(Debug)]
pub struct ModelPipes {
	/// MSAA samples of renders (1 where 4× is unsupported).
	samples:         u32,
	view_layout:     wgpu::BindGroupLayout,
	material_layout: wgpu::BindGroupLayout,
	/// Repeating linear sampler of diffuse maps (the shader clamps the
	/// coordinates of clamped and once-only maps).
	sampler:         wgpu::Sampler,
	/// 1×1 opaque white: the diffuse map of materials without one.
	white:           wgpu::TextureView,
	/// By [`Self::index`]: (triangles, lines, points, back-culled
	/// triangles) × translucent.
	pipelines:       [wgpu::RenderPipeline; 8],
}

/// The MSAA sample count of model renders on `gpu`: [`SAMPLES`] when both
/// attachment formats support it and the color resolves, else 1.
fn samples(gpu: &Gpu) -> u32 {
	let features = gpu.device.features();
	let flags = |format: wgpu::TextureFormat| {
		if features.contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
			gpu.adapter.get_texture_format_features(format).flags
		} else {
			format.guaranteed_format_features(features).flags
		}
	};
	let (color, depth) = (flags(TARGET_FORMAT), flags(DEPTH_FORMAT));
	if color.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
		&& color.sample_count_supported(SAMPLES)
		&& depth.sample_count_supported(SAMPLES)
	{
		SAMPLES
	} else {
		1
	}
}

impl ModelPipes {
	fn new(gpu: &Gpu) -> Self {
		let _span = tracing::debug_span!("model_pipelines").entered();
		let device = &gpu.device;
		let samples = samples(gpu);
		let uniform = |binding, size: usize, visibility| wgpu::BindGroupLayoutEntry {
			binding,
			visibility,
			ty: wgpu::BindingType::Buffer {
				ty:                 wgpu::BufferBindingType::Uniform,
				has_dynamic_offset: false,
				min_binding_size:   wgpu::BufferSize::new(size as u64),
			},
			count: None,
		};
		let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil model view"),
			entries: &[uniform(0, size_of::<ViewUniform>(), wgpu::ShaderStages::VERTEX_FRAGMENT)],
		});
		let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil model material"),
			entries: &[
				uniform(0, size_of::<MaterialUniform>(), wgpu::ShaderStages::FRAGMENT),
				wgpu::BindGroupLayoutEntry {
					binding:    1,
					visibility: wgpu::ShaderStages::FRAGMENT,
					ty:         wgpu::BindingType::Texture {
						sample_type:    wgpu::TextureSampleType::Float { filterable: true },
						view_dimension: wgpu::TextureViewDimension::D2,
						multisampled:   false,
					},
					count:      None,
				},
				wgpu::BindGroupLayoutEntry {
					binding:    2,
					visibility: wgpu::ShaderStages::FRAGMENT,
					ty:         wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
					count:      None,
				},
			],
		});
		let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label:              Some("stencil model"),
			bind_group_layouts: &[Some(&view_layout), Some(&material_layout)],
			immediate_size:     0,
		});
		let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label:  Some("stencil model"),
			source: wgpu::ShaderSource::Wgsl(include_str!("shaders/model.wgsl").into()),
		});
		let pipeline = |topology: Topology, translucent: bool, culled: bool| {
			let (primitive, step_mode, vs, fs) = match topology {
				Topology::Triangles => (
					wgpu::PrimitiveTopology::TriangleList,
					wgpu::VertexStepMode::Vertex,
					"vs_mesh",
					"fs_lit",
				),
				Topology::Lines => (
					wgpu::PrimitiveTopology::LineList,
					wgpu::VertexStepMode::Vertex,
					"vs_mesh",
					"fs_unlit",
				),
				Topology::Points => (
					wgpu::PrimitiveTopology::TriangleStrip,
					wgpu::VertexStepMode::Instance,
					"vs_point",
					"fs_unlit",
				),
			};
			device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
				label:          Some("stencil model"),
				layout:         Some(&layout),
				vertex:         wgpu::VertexState {
					module:              &module,
					entry_point:         Some(vs),
					compilation_options: wgpu::PipelineCompilationOptions::default(),
					buffers:             &[Some(wgpu::VertexBufferLayout {
						array_stride: size_of::<ModelVertex>() as u64,
						step_mode,
						attributes: &ATTRIBUTES,
					})],
				},
				// Meshes wind their fronts counterclockwise; the clip matrix
				// keeps that on screen (no mirroring projection).
				primitive:      wgpu::PrimitiveState {
					topology: primitive,
					front_face: wgpu::FrontFace::Ccw,
					cull_mode: culled.then_some(wgpu::Face::Back),
					..Default::default()
				},
				depth_stencil:  Some(wgpu::DepthStencilState {
					format:              DEPTH_FORMAT,
					depth_write_enabled: Some(!translucent),
					depth_compare:       Some(wgpu::CompareFunction::Less),
					stencil:             wgpu::StencilState::default(),
					bias:                wgpu::DepthBiasState::default(),
				}),
				multisample:    wgpu::MultisampleState { count: samples, ..Default::default() },
				fragment:       Some(wgpu::FragmentState {
					module:              &module,
					entry_point:         Some(fs),
					compilation_options: wgpu::PipelineCompilationOptions::default(),
					targets:             &[Some(wgpu::ColorTargetState {
						format:     TARGET_FORMAT,
						blend:      Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
						write_mask: wgpu::ColorWrites::ALL,
					})],
				}),
				multiview_mask: None,
				cache:          None,
			})
		};
		let pipelines = [
			pipeline(Topology::Triangles, false, false),
			pipeline(Topology::Lines, false, false),
			pipeline(Topology::Points, false, false),
			pipeline(Topology::Triangles, false, true),
			pipeline(Topology::Triangles, true, false),
			pipeline(Topology::Lines, true, false),
			pipeline(Topology::Points, true, false),
			pipeline(Topology::Triangles, true, true),
		];
		let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
			label: Some("stencil model map"),
			address_mode_u: wgpu::AddressMode::Repeat,
			address_mode_v: wgpu::AddressMode::Repeat,
			mag_filter: wgpu::FilterMode::Linear,
			min_filter: wgpu::FilterMode::Linear,
			..Default::default()
		});
		let white = texture(gpu, &ImageData {
			width:  1,
			height: 1,
			format: ImageFormat::Rgba8Premul,
			bytes:  vec![255; 4],
		})
		.create_view(&wgpu::TextureViewDescriptor::default());
		Self { samples, view_layout, material_layout, sampler, white, pipelines }
	}

	/// Index into [`Self::pipelines`]; `culled` (back faces) only applies
	/// to triangles.
	const fn index(topology: Topology, translucent: bool, culled: bool) -> usize {
		let t = match topology {
			Topology::Triangles if culled => 3,
			Topology::Triangles => 0,
			Topology::Lines => 1,
			Topology::Points => 2,
		};
		if translucent { t + 4 } else { t }
	}
}

/// A sampled texture of `image` (premultiplied RGBA; A8 coverage becomes
/// white at that coverage), cropped to the device's size limit.
fn texture(gpu: &Gpu, image: &ImageData) -> wgpu::Texture {
	let max = gpu.device.limits().max_texture_dimension_2d;
	let (w, h) = (image.width.clamp(1, max), image.height.clamp(1, max));
	let rgba: Vec<u8> = match image.format {
		ImageFormat::Rgba8Premul => image.bytes.clone(),
		ImageFormat::A8 => image.bytes.iter().flat_map(|&a| [a; 4]).collect(),
	};
	let src_row = image.width as usize * 4;
	let row = w as usize * 4;
	let mut bytes = vec![0; row * h as usize];
	for (y, dst) in bytes.chunks_exact_mut(row).enumerate() {
		let from = (y * src_row).min(rgba.len());
		let src = &rgba[from..(from + row).min(rgba.len())];
		dst[..src.len()].copy_from_slice(src);
	}
	gpu.device.create_texture_with_data(
		&gpu.queue,
		&wgpu::TextureDescriptor {
			label:           Some("stencil model map"),
			size:            wgpu::Extent3d {
				width:                 w,
				height:                h,
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count:    1,
			dimension:       wgpu::TextureDimension::D2,
			format:          TARGET_FORMAT,
			usage:           wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
			view_formats:    &[],
		},
		wgpu::util::TextureDataOrder::LayerMajor,
		&bytes,
	)
}

/// One part of an uploaded model, ready to draw.
#[derive(Debug)]
struct PartDraw {
	topology:    Topology,
	/// Index range (triangles, lines) or instance range into the gathered
	/// point vertices (points).
	range:       Range<u32>,
	/// Index into [`ModelGpu::materials`].
	material:    usize,
	translucent: bool,
	/// Back faces are culled (a one-sided material's triangles).
	culled:      bool,
}

/// A model's GPU data in one renderer, cached by [`Model::id`].
#[derive(Debug)]
pub struct ModelGpu {
	pub source:  Weak<Model>,
	vertices:    wgpu::Buffer,
	indices:     wgpu::Buffer,
	/// The vertices point parts index, gathered in index order (instanced).
	points:      Option<wgpu::Buffer>,
	/// Opaque parts first, then translucent ones, each in model order.
	draws:       Vec<PartDraw>,
	/// Per material: its uniform, diffuse map and sampler.
	materials:   Vec<wgpu::BindGroup>,
	/// Renders at sizes and views drawn lately.
	pub renders: Vec<ModelRender>,
	/// Last frame that drew it.
	pub used:    u64,
}

impl ModelGpu {
	fn new(gpu: &Gpu, pipes: &ModelPipes, model: &Arc<Model>) -> Self {
		let _span = tracing::debug_span!(
			"upload_model",
			vertices = model.vertices().len(),
			indices = model.indices().len()
		)
		.entered();
		let device = &gpu.device;
		let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil model vertices"),
			contents: bytemuck::cast_slice(model.vertices()),
			usage:    wgpu::BufferUsages::VERTEX,
		});
		let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil model indices"),
			contents: bytemuck::cast_slice(model.indices()),
			usage:    wgpu::BufferUsages::INDEX,
		});
		let mut gathered: Vec<ModelVertex> = Vec::new();
		let mut draws = Vec::with_capacity(model.parts().len());
		for (at, part) in model.parts().iter().enumerate() {
			let material = &model.materials()[part.material as usize];
			let range = if part.topology == Topology::Points {
				let start = gathered.len() as u32;
				gathered.extend(
					model.indices()[part.range.start as usize..part.range.end as usize]
						.iter()
						.map(|&i| model.vertices()[i as usize]),
				);
				start..gathered.len() as u32
			} else {
				part.range.clone()
			};
			draws.push(PartDraw {
				topology: part.topology,
				range,
				material: part.material as usize,
				translucent: model.translucent(at),
				culled: material.one_sided,
			});
		}
		draws.sort_by_key(|d| d.translucent);
		let points = (!gathered.is_empty()).then(|| {
			device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
				label:    Some("stencil model points"),
				contents: bytemuck::cast_slice(&gathered),
				usage:    wgpu::BufferUsages::VERTEX,
			})
		});
		let mut uniforms = vec![0u8; model.materials().len() * MATERIAL_SLOT as usize];
		for (m, slot) in model
			.materials()
			.iter()
			.zip(uniforms.as_chunks_mut::<{ MATERIAL_SLOT as usize }>().0)
		{
			let u = MaterialUniform {
				diffuse:  m.diffuse.unwrap_or(stencil_color::Rgba::WHITE).0,
				specular: m.specular.0,
				emissive: m.emissive.0,
				params:   [
					m.shininess,
					m.opacity.clamp(0.0, 1.0),
					flag(m.unlit),
					flag(m.diffuse.is_some()),
				],
				options:  [
					wrap_code(m.wrap[0]),
					wrap_code(m.wrap[1]),
					flag(m.vertex_colors),
					flag(m.one_sided),
				],
			};
			slot[..size_of::<MaterialUniform>()].copy_from_slice(bytemuck::bytes_of(&u));
		}
		let material_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil model materials"),
			contents: &uniforms,
			usage:    wgpu::BufferUsages::UNIFORM,
		});
		let maps: Vec<wgpu::TextureView> = model
			.textures()
			.iter()
			.map(|t| texture(gpu, t).create_view(&wgpu::TextureViewDescriptor::default()))
			.collect();
		let materials = model
			.materials()
			.iter()
			.enumerate()
			.map(|(i, m)| {
				let map = m
					.texture
					.and_then(|t| maps.get(t as usize))
					.unwrap_or(&pipes.white);
				device.create_bind_group(&wgpu::BindGroupDescriptor {
					label:   Some("stencil model material"),
					layout:  &pipes.material_layout,
					entries: &[
						wgpu::BindGroupEntry {
							binding:  0,
							resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
								buffer: &material_buf,
								offset: i as u64 * MATERIAL_SLOT,
								size:   wgpu::BufferSize::new(size_of::<MaterialUniform>() as u64),
							}),
						},
						wgpu::BindGroupEntry {
							binding:  1,
							resource: wgpu::BindingResource::TextureView(map),
						},
						wgpu::BindGroupEntry {
							binding:  2,
							resource: wgpu::BindingResource::Sampler(&pipes.sampler),
						},
					],
				})
			})
			.collect();
		Self {
			source: Arc::downgrade(model),
			vertices,
			indices,
			points,
			draws,
			materials,
			renders: Vec::new(),
			used: 0,
		}
	}
}

/// One offscreen render of a model: an image in `Renderer::images`.
#[derive(Debug)]
pub struct ModelRender {
	/// Device px.
	size:      [u32; 2],
	/// [`view_key`] of what it holds.
	key:       u64,
	/// Id in `Renderer::images`.
	pub image: u64,
	uniform:   wgpu::Buffer,
	bind:      wgpu::BindGroup,
	/// Last frame that drew it.
	pub used:  u64,
}

/// A render [`Renderer::encode_models`] draws this frame.
#[derive(Clone, Copy, Debug)]
pub struct ModelPass {
	model: u64,
	image: u64,
}

/// Multisampled color and depth attachments of renders of one size.
#[derive(Debug)]
pub struct ModelTarget {
	size:  [u32; 2],
	/// None without MSAA: renders draw into their image directly.
	color: Option<wgpu::TextureView>,
	depth: wgpu::TextureView,
	used:  u64,
}

/// Identity of what a render shows: every input of its uniform.
fn view_key(view: &ModelView, scale: f32) -> u64 {
	let mut h = FxHasher::default();
	view.clip.to_cols_array().feed(&mut h);
	view.view.to_cols_array().feed(&mut h);
	view.base.feed(&mut h);
	view.point_size.feed(&mut h);
	scale.feed(&mut h);
	h.finish()
}

fn view_uniform(view: &ModelView, size: [u32; 2], scale: f32) -> ViewUniform {
	ViewUniform {
		clip:  view.clip.to_cols_array(),
		view:  view.view.to_cols_array(),
		base:  view.base.0,
		size:  [size[0] as f32, size[1] as f32],
		point: (view.point_size * scale).max(0.0),
		pad:   0.0,
	}
}

impl Renderer {
	/// The image showing `model` through `view` at `size` device px (`scale`
	/// device px per CSS px): the last render when nothing changed, else a
	/// render recorded for [`Self::encode_models`] into a render of that
	/// size not drawn this frame (its version bumped) or a new one. None for
	/// an empty model.
	pub(crate) fn render_model(
		&mut self,
		gpu: &Gpu,
		model: &Arc<Model>,
		view: &ModelView,
		size: [u32; 2],
		scale: f32,
	) -> Option<u64> {
		if model.is_empty() || size[0] == 0 || size[1] == 0 {
			return None;
		}
		let frame = self.frame;
		let pipes = self.model_pipes.get_or_insert_with(|| ModelPipes::new(gpu));
		let data = self
			.models
			.entry(model.id())
			.or_insert_with(|| ModelGpu::new(gpu, pipes, model));
		data.used = frame;
		let key = view_key(view, scale);
		if let Some(render) = data
			.renders
			.iter_mut()
			.find(|r| r.size == size && r.key == key)
		{
			render.used = frame;
			return Some(render.image);
		}
		let uniform = view_uniform(view, size, scale);
		let reusable = data
			.renders
			.iter_mut()
			.find(|r| r.size == size && r.used < frame);
		let image = if let Some(render) = reusable {
			gpu.queue
				.write_buffer(&render.uniform, 0, bytemuck::bytes_of(&uniform));
			render.key = key;
			render.used = frame;
			let image = render.image;
			if let Some(entry) = self.images.get_mut(&image) {
				entry.version += 1;
			}
			image
		} else {
			let buffer = gpu
				.device
				.create_buffer_init(&wgpu::util::BufferInitDescriptor {
					label:    Some("stencil model view"),
					contents: bytemuck::bytes_of(&uniform),
					usage:    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
				});
			let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
				label:   Some("stencil model view"),
				layout:  &pipes.view_layout,
				entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
			});
			let image = self.insert_render_image(&gpu.device, size);
			self.timings.created += 1;
			if let Some(data) = self.models.get_mut(&model.id()) {
				data
					.renders
					.push(ModelRender { size, key, image, uniform: buffer, bind, used: frame });
			}
			image
		};
		self.ensure_model_target(&gpu.device, size);
		self
			.model_passes
			.push(ModelPass { model: model.id(), image });
		Some(image)
	}

	/// Marks (creating when missing) the attachments of `size` renders used.
	fn ensure_model_target(&mut self, device: &wgpu::Device, size: [u32; 2]) {
		let frame = self.frame;
		if let Some(t) = self.model_targets.iter_mut().find(|t| t.size == size) {
			t.used = frame;
			return;
		}
		let Some(samples) = self.model_pipes.as_ref().map(|p| p.samples) else {
			return;
		};
		let attachment = |format, label| {
			device
				.create_texture(&wgpu::TextureDescriptor {
					label: Some(label),
					size: wgpu::Extent3d {
						width:                 size[0],
						height:                size[1],
						depth_or_array_layers: 1,
					},
					mip_level_count: 1,
					sample_count: samples,
					dimension: wgpu::TextureDimension::D2,
					format,
					usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
					view_formats: &[],
				})
				.create_view(&wgpu::TextureViewDescriptor::default())
		};
		self.timings.created += 1;
		self.model_targets.push(ModelTarget {
			size,
			color: (samples > 1).then(|| attachment(TARGET_FORMAT, "stencil model msaa")),
			depth: attachment(DEPTH_FORMAT, "stencil model depth"),
			used: frame,
		});
	}

	/// Releases models whose `Arc` died or that went undrawn for
	/// [`IDLE_FRAMES`], renders undrawn for [`RENDER_FRAMES`] or beyond a
	/// model's [`MAX_RENDERS`] most recently drawn, and idle attachments;
	/// forgets the last frame's passes. Runs at the start of planning.
	pub(crate) fn retire_models(&mut self) {
		let frame = self.frame;
		let images = &mut self.images;
		self.models.retain(|_, data| {
			let alive =
				data.source.strong_count() > 0 && frame.saturating_sub(data.used) < IDLE_FRAMES;
			data
				.renders
				.sort_unstable_by_key(|r| std::cmp::Reverse(r.used));
			let mut kept = 0;
			data.renders.retain(|r| {
				let keep = alive && kept < MAX_RENDERS && frame.saturating_sub(r.used) < RENDER_FRAMES;
				if keep {
					kept += 1;
				} else {
					images.remove(&r.image);
				}
				keep
			});
			alive
		});
		self
			.model_targets
			.retain(|t| frame.saturating_sub(t.used) < ATTACHMENT_FRAMES);
		self.model_passes.clear();
	}

	/// Drops every model's GPU data and renders.
	pub(crate) fn drop_models(&mut self) {
		for (_, data) in self.models.drain() {
			for render in data.renders {
				self.images.remove(&render.image);
			}
		}
		self.model_targets.clear();
		self.model_passes.clear();
	}

	/// Encodes this frame's model renders (one pass each: clear, opaque
	/// parts, translucent parts, resolve); the first takes `stamp`. Returns
	/// how many passes it began.
	pub(crate) fn encode_models<'s>(
		&'s self,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'s>>,
	) -> u32 {
		let Some(pipes) = &self.model_pipes else {
			return 0;
		};
		let mut passes = 0;
		for pass in &self.model_passes {
			let Some(data) = self.models.get(&pass.model) else {
				continue;
			};
			let Some(render) = data.renders.iter().find(|r| r.image == pass.image) else {
				continue;
			};
			let Some(image) = self.images.get(&pass.image) else {
				continue;
			};
			let Some(target) = self.model_targets.iter().find(|t| t.size == render.size) else {
				continue;
			};
			let (view, resolve_target, store) = match &target.color {
				Some(color) => (color, Some(&image.view), wgpu::StoreOp::Discard),
				None => (&image.view, None, wgpu::StoreOp::Store),
			};
			let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
				label: Some("stencil model"),
				color_attachments: &[Some(wgpu::RenderPassColorAttachment {
					view,
					depth_slice: None,
					resolve_target,
					ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store },
				})],
				depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
					view:        &target.depth,
					depth_ops:   Some(wgpu::Operations {
						load:  wgpu::LoadOp::Clear(1.0),
						store: wgpu::StoreOp::Discard,
					}),
					stencil_ops: None,
				}),
				timestamp_writes: stamp.take(),
				..Default::default()
			});
			passes += 1;
			rpass.set_bind_group(0, &render.bind, &[]);
			rpass.set_index_buffer(data.indices.slice(..), wgpu::IndexFormat::Uint32);
			let mut mesh_bound = false;
			for d in &data.draws {
				let pipeline = ModelPipes::index(d.topology, d.translucent, d.culled);
				rpass.set_pipeline(&pipes.pipelines[pipeline]);
				rpass.set_bind_group(1, &data.materials[d.material], &[]);
				if d.topology == Topology::Points {
					let Some(points) = &data.points else {
						continue;
					};
					// Bound at the part's first point: no first-instance
					// offsets, which not every backend honors.
					let stride = size_of::<ModelVertex>() as u64;
					let bytes = u64::from(d.range.start) * stride..u64::from(d.range.end) * stride;
					rpass.set_vertex_buffer(0, points.slice(bytes));
					mesh_bound = false;
					rpass.draw(0..4, 0..d.range.end - d.range.start);
				} else {
					if !mesh_bound {
						rpass.set_vertex_buffer(0, data.vertices.slice(..));
						mesh_bound = true;
					}
					rpass.draw_indexed(d.range.clone(), 0, 0..1);
				}
			}
		}
		passes
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::{Rgba, Rgba8};

	use super::*;
	use crate::{GlyphImage, GlyphKey, GlyphSource, ModelMaterial, ModelPart, Radii, Rect, Scene};

	struct NoGlyphs;

	impl GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _: GlyphKey) -> Option<GlyphImage> {
			None
		}
	}

	fn triangle() -> Arc<Model> {
		let v = |x, y| ModelVertex {
			position: [x, y, 0.0],
			color: Rgba8::new(255, 255, 255, 255),
			..Default::default()
		};
		Arc::new(Model::new(
			vec![v(-0.5, -0.5), v(0.5, -0.5), v(0.0, 0.5)],
			vec![0, 1, 2],
			vec![ModelPart { topology: Topology::Triangles, range: 0..3, material: 0 }],
			vec![ModelMaterial {
				diffuse:       None,
				specular:      Rgba::TRANSPARENT,
				shininess:     8.0,
				opacity:       1.0,
				texture:       None,
				wrap:          [crate::ModelWrap::Repeat; 2],
				vertex_colors: true,
				one_sided:     false,
				emissive:      Rgba::TRANSPARENT,
				unlit:         false,
			}],
			Vec::new(),
		))
	}

	fn view(spin: f32) -> ModelView {
		let m = glam::Mat4::from_rotation_z(spin);
		ModelView { clip: m, view: m, base: Rgba::WHITE, point_size: 1.0 }
	}

	#[test]
	fn renders_follow_views_and_sizes_and_retire_with_their_model() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let model = triangle();
		let mut scene = Scene::new();
		let rect = Rect::new(0.0, 0.0, 16.0, 16.0);
		let plan = |renderer: &mut Renderer, scene: &Scene, scale: f32| {
			renderer.plan_frame(&gpu, scene, &mut NoGlyphs, 32, 32, scale, Rgba::TRANSPARENT);
		};
		scene.model(rect, Radii::ZERO, &model, &view(0.0));
		plan(&mut renderer, &scene, 1.0);
		let images: Vec<u64> = renderer.images.keys().copied().collect();
		assert_eq!(images.len(), 1);
		assert_eq!(renderer.model_passes.len(), 1);
		plan(&mut renderer, &scene, 1.0);
		assert!(renderer.model_passes.is_empty(), "unchanged: reused");
		let version = renderer.images[&images[0]].version;
		scene.clear();
		scene.model(rect, Radii::ZERO, &model, &view(1.0));
		plan(&mut renderer, &scene, 1.0);
		assert_eq!(renderer.images.keys().copied().collect::<Vec<_>>(), images, "drawn in place");
		assert_eq!(renderer.images[&images[0]].version, version + 1);
		plan(&mut renderer, &scene, 2.0);
		assert_eq!(renderer.images.len(), 2, "a new size renders anew");
		plan(&mut renderer, &scene, 1.0);
		assert!(renderer.model_passes.is_empty(), "the other size kept its render");
		for _ in 0..=RENDER_FRAMES {
			plan(&mut renderer, &scene, 2.0);
		}
		assert_eq!(renderer.images.len(), 1, "a size undrawn for long is released");
		for scale in [1.0, 1.5, 3.0, 4.0] {
			plan(&mut renderer, &scene, scale);
		}
		plan(&mut renderer, &scene, 4.0);
		assert_eq!(renderer.images.len(), MAX_RENDERS, "the least recently drawn go first");
		let newest = renderer.images.keys().max().copied();
		plan(&mut renderer, &scene, 2.0);
		assert_eq!(renderer.model_passes.len(), 1, "the oldest (scale 2) was the one let go");
		assert!(renderer.images.keys().max() > newest.as_ref());
		scene.clear();
		drop(model);
		plan(&mut renderer, &scene, 2.0);
		assert!(renderer.models.is_empty());
		assert!(renderer.images.is_empty(), "a dead model releases its renders");
	}
}
