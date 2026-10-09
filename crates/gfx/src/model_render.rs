//! GPU side of [`Scene::model`](crate::Scene::model): per-model vertex,
//! index, material and texture resources uploaded once (every texture with
//! its mip chain), per-draw offscreen renders (depth-tested, multisampled,
//! resolved into an image the draw composites like
//! [`Scene::image`](crate::Scene::image)) reused while their view and size
//! hold, and the one set of pipelines drawing them.
//!
//! Planning ([`Canvas::render_model`]) records the renders a canvas needs;
//! [`Canvas::encode_models`] encodes them ahead of its planned ops, so every
//! canvas samples finished renders in the same submission.

use std::{
	hash::Hasher,
	ops::Range,
	sync::{Arc, Weak},
};

use rustc_hash::FxHasher;
use wgpu::util::DeviceExt;

use crate::{
	Gpu,
	canvas::Canvas,
	damage::Feed,
	model::{
		Model, ModelAlpha, ModelChannel, ModelMaterial, ModelSlot, ModelVertex, ModelView, ModelWrap,
		Topology,
	},
	renderer::{Shared, TARGET_FORMAT},
};

/// Depth attachment format of model renders.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// MSAA samples of model renders where the GPU supports them.
const SAMPLES: u32 = 4;
/// Stride of one material's uniform in a model's material buffer (every
/// adapter's uniform offset alignment divides 256).
const MATERIAL_SLOT: u64 = (size_of::<MaterialUniform>() as u64).next_multiple_of(256);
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
/// Most anisotropic filtering taps of material textures.
const ANISOTROPY: u16 = 16;

/// Per-render uniform: [`ModelView`] at a device size.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
	clip:   [f32; 16],
	view:   [f32; 16],
	base:   [f32; 4],
	size:   [f32; 2],
	point:  f32,
	/// −1 when the view mirrors, else 1.
	mirror: f32,
}

/// One map of [`MaterialUniform`] (`MapInfo` in `model.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MapUniform {
	/// First transform row; w: uv set.
	row0:  [f32; 4],
	/// Second transform row; w: [`channel_code`].
	row1:  [f32; 4],
	/// Has a map, once-only along u, along v.
	flags: [f32; 4],
}

/// Per-material uniform (`Material` in `model.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
	diffuse:   [f32; 4],
	specular:  [f32; 4],
	/// Straight sRGB emissive; alpha scales it.
	emissive:  [f32; 4],
	/// Shininess, opacity, unlit, has diffuse.
	params:    [f32; 4],
	/// Vertex colors on, one-sided, alpha mode, mask cutoff.
	options:   [f32; 4],
	/// Metallic, roughness, ior, specular strength.
	pbr:       [f32; 4],
	/// Specular color, metallic-roughness on.
	pbr_color: [f32; 4],
	/// Clear coat, its roughness, transmission, sheen roughness.
	layers:    [f32; 4],
	/// Sheen color, normal scale along x.
	sheen:     [f32; 4],
	/// Bump scale, occlusion strength, normal scale along y.
	scales:    [f32; 4],
	/// By [`ModelSlot::index`].
	maps:      [MapUniform; 9],
}

/// A map's channel as `model.wgsl` reads it (−1: its color).
const fn channel_code(channel: Option<ModelChannel>) -> f32 {
	match channel {
		None => -1.0,
		Some(ModelChannel::R) => 0.0,
		Some(ModelChannel::G) => 1.0,
		Some(ModelChannel::B) => 2.0,
		Some(ModelChannel::A) => 3.0,
		Some(ModelChannel::Luminance) => 4.0,
	}
}

/// 1.0 for true, 0.0 for false: a flag in a uniform.
const fn flag(on: bool) -> f32 {
	if on { 1.0 } else { 0.0 }
}

/// [`MaterialUniform`] of `m`.
fn material_uniform(m: &ModelMaterial) -> MaterialUniform {
	let pbr = m.pbr.unwrap_or_default();
	let (mode, cutoff) = match m.alpha {
		ModelAlpha::Auto => (0.0, 0.0),
		ModelAlpha::Opaque => (1.0, 0.0),
		ModelAlpha::Mask(cutoff) => (2.0, cutoff),
		ModelAlpha::Blend => (3.0, 0.0),
	};
	let [sr, sg, sb] = pbr.specular_color;
	let [hr, hg, hb] = pbr.sheen_color;
	MaterialUniform {
		diffuse:   m.diffuse.unwrap_or(stencil_color::Rgba::WHITE).0,
		specular:  m.specular.0,
		emissive:  m.emissive.0,
		params:    [m.shininess, m.opacity.clamp(0.0, 1.0), flag(m.unlit), flag(m.diffuse.is_some())],
		options:   [flag(m.vertex_colors), flag(m.one_sided), mode, cutoff],
		pbr:       [pbr.metallic, pbr.roughness, pbr.ior, pbr.specular],
		pbr_color: [sr, sg, sb, flag(m.pbr.is_some())],
		layers:    [pbr.clearcoat, pbr.clearcoat_roughness, pbr.transmission, pbr.sheen_roughness],
		sheen:     [hr, hg, hb, m.normal_scale[0]],
		scales:    [m.bump_scale, m.occlusion_strength.clamp(0.0, 1.0), m.normal_scale[1], 0.0],
		maps:      ModelSlot::ALL.map(|slot| {
			let Some(map) = m.map(slot) else {
				return bytemuck::Zeroable::zeroed();
			};
			let [r0, r1] = map.transform;
			let once = |wrap: ModelWrap| flag(wrap == ModelWrap::Once);
			MapUniform {
				row0:  [r0[0], r0[1], r0[2], flag(map.uv_set > 0)],
				row1:  [r1[0], r1[1], r1[2], channel_code(m.channel(slot))],
				flags: [1.0, once(map.wrap[0]), once(map.wrap[1]), 0.0],
			}
		}),
	}
}

/// Vertex attributes of [`ModelVertex`], per vertex or per point instance.
const ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
	0 => Float32x3,
	1 => Float32x3,
	2 => Float32x2,
	3 => Float32x2,
	4 => Float32x4,
	5 => Unorm8x4,
];

/// How a part's fragments meet what is drawn before them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
	/// Opaque (and hard-cut masked) parts: depth writes, drawn first.
	Opaque,
	/// Masked parts under MSAA: depth writes, alpha to coverage.
	Coverage,
	/// Translucent parts: no depth writes, drawn last.
	Blend,
}

/// Which triangle faces a pipeline culls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cull {
	None,
	Back,
	/// Back faces of a mirroring view (counterclockwise on screen).
	Front,
}

/// Every pipeline, in [`ModelPipes::index`] order: triangles per pass and
/// cull, then lines and points opaque and blending.
const PIPELINES: [(Topology, Pass, Cull); 13] = [
	(Topology::Triangles, Pass::Opaque, Cull::None),
	(Topology::Triangles, Pass::Opaque, Cull::Back),
	(Topology::Triangles, Pass::Opaque, Cull::Front),
	(Topology::Triangles, Pass::Coverage, Cull::None),
	(Topology::Triangles, Pass::Coverage, Cull::Back),
	(Topology::Triangles, Pass::Coverage, Cull::Front),
	(Topology::Triangles, Pass::Blend, Cull::None),
	(Topology::Triangles, Pass::Blend, Cull::Back),
	(Topology::Triangles, Pass::Blend, Cull::Front),
	(Topology::Lines, Pass::Opaque, Cull::None),
	(Topology::Lines, Pass::Blend, Cull::None),
	(Topology::Points, Pass::Opaque, Cull::None),
	(Topology::Points, Pass::Blend, Cull::None),
];

/// The sampler index of a map's wrap along one axis.
const fn address(wrap: ModelWrap) -> usize {
	match wrap {
		ModelWrap::Repeat => 0,
		// Once samples clamped; the shader drops the map outside 0..=1.
		ModelWrap::Clamp | ModelWrap::Once => 1,
		ModelWrap::Mirror => 2,
	}
}

/// Model pipelines, layouts and fixed resources, built on first use.
#[derive(Debug)]
pub struct ModelPipes {
	/// MSAA samples of renders (1 where 4× is unsupported).
	samples:         u32,
	view_layout:     wgpu::BindGroupLayout,
	material_layout: wgpu::BindGroupLayout,
	/// Trilinear, anisotropic samplers by `3 · address(u) + address(v)`.
	samplers:        [wgpu::Sampler; 9],
	/// 1×1 opaque white: the texture of slots without a map.
	white:           wgpu::TextureView,
	/// In [`PIPELINES`] order.
	pipelines:       Vec<wgpu::RenderPipeline>,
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
		let mut entries =
			vec![uniform(0, size_of::<MaterialUniform>(), wgpu::ShaderStages::FRAGMENT)];
		for slot in 0..ModelSlot::ALL.len() as u32 {
			entries.push(wgpu::BindGroupLayoutEntry {
				binding:    1 + slot,
				visibility: wgpu::ShaderStages::FRAGMENT,
				ty:         wgpu::BindingType::Texture {
					sample_type:    wgpu::TextureSampleType::Float { filterable: true },
					view_dimension: wgpu::TextureViewDimension::D2,
					multisampled:   false,
				},
				count:      None,
			});
		}
		for slot in 0..ModelSlot::ALL.len() as u32 {
			entries.push(wgpu::BindGroupLayoutEntry {
				binding:    10 + slot,
				visibility: wgpu::ShaderStages::FRAGMENT,
				ty:         wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
				count:      None,
			});
		}
		let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil model material"),
			entries: &entries,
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
		let pipeline = |&(topology, pass, cull): &(Topology, Pass, Cull)| {
			let coverage = pass == Pass::Coverage && samples > 1;
			let (primitive, step_mode, vs, fs) = match topology {
				Topology::Triangles => (
					wgpu::PrimitiveTopology::TriangleList,
					wgpu::VertexStepMode::Vertex,
					"vs_mesh",
					if coverage {
						"fs_lit_coverage"
					} else {
						"fs_lit"
					},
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
				// keeps that on screen unless the view mirrors (then the
				// pipelines culling front faces draw one-sided parts).
				primitive:      wgpu::PrimitiveState {
					topology: primitive,
					front_face: wgpu::FrontFace::Ccw,
					cull_mode: match cull {
						Cull::None => None,
						Cull::Back => Some(wgpu::Face::Back),
						Cull::Front => Some(wgpu::Face::Front),
					},
					..Default::default()
				},
				depth_stencil:  Some(wgpu::DepthStencilState {
					format:              DEPTH_FORMAT,
					depth_write_enabled: Some(pass != Pass::Blend),
					depth_compare:       Some(wgpu::CompareFunction::Less),
					stencil:             wgpu::StencilState::default(),
					bias:                wgpu::DepthBiasState::default(),
				}),
				multisample:    wgpu::MultisampleState {
					count: samples,
					alpha_to_coverage_enabled: coverage,
					..Default::default()
				},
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
		let pipelines = PIPELINES.iter().map(pipeline).collect();
		let samplers = std::array::from_fn(|at| {
			let mode = |address: usize| match address {
				0 => wgpu::AddressMode::Repeat,
				1 => wgpu::AddressMode::ClampToEdge,
				_ => wgpu::AddressMode::MirrorRepeat,
			};
			device.create_sampler(&wgpu::SamplerDescriptor {
				label: Some("stencil model map"),
				address_mode_u: mode(at / 3),
				address_mode_v: mode(at % 3),
				mag_filter: wgpu::FilterMode::Linear,
				min_filter: wgpu::FilterMode::Linear,
				mipmap_filter: wgpu::MipmapFilterMode::Linear,
				anisotropy_clamp: ANISOTROPY,
				..Default::default()
			})
		});
		let white = device
			.create_texture_with_data(
				&gpu.queue,
				&wgpu::TextureDescriptor {
					label:           Some("stencil model white"),
					size:            wgpu::Extent3d {
						width:                 1,
						height:                1,
						depth_or_array_layers: 1,
					},
					mip_level_count: 1,
					sample_count:    1,
					dimension:       wgpu::TextureDimension::D2,
					format:          TARGET_FORMAT,
					usage:           wgpu::TextureUsages::TEXTURE_BINDING
						| wgpu::TextureUsages::COPY_DST,
					view_formats:    &[],
				},
				wgpu::util::TextureDataOrder::LayerMajor,
				&[255; 4],
			)
			.create_view(&wgpu::TextureViewDescriptor::default());
		Self { samples, view_layout, material_layout, samplers, white, pipelines }
	}

	/// Index into [`Self::pipelines`] (and [`PIPELINES`]); passes and culls
	/// other than opaque and blending without culling apply to triangles
	/// only.
	const fn index(topology: Topology, pass: Pass, cull: Cull) -> usize {
		let blend = matches!(pass, Pass::Blend) as usize;
		match topology {
			Topology::Triangles => {
				let pass = match pass {
					Pass::Opaque => 0,
					Pass::Coverage => 1,
					Pass::Blend => 2,
				};
				let cull = match cull {
					Cull::None => 0,
					Cull::Back => 1,
					Cull::Front => 2,
				};
				pass * 3 + cull
			},
			Topology::Lines => 9 + blend,
			Topology::Points => 11 + blend,
		}
	}
}

/// A sampled texture of the model's texture `at` with its mip chain, from
/// the first level within the device's size limit.
fn texture(gpu: &Gpu, model: &Model, at: usize) -> wgpu::Texture {
	let max = gpu.device.limits().max_texture_dimension_2d;
	let levels: Vec<([u32; 2], &[u8])> = model
		.levels(at)
		.skip_while(|([w, h], _)| *w > max || *h > max)
		.collect();
	let [width, height] = levels.first().map_or([1, 1], |l| l.0);
	let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
		label:           Some("stencil model map"),
		size:            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
		mip_level_count: (levels.len() as u32).max(1),
		sample_count:    1,
		dimension:       wgpu::TextureDimension::D2,
		format:          TARGET_FORMAT,
		usage:           wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
		view_formats:    &[],
	});
	for (level, &([w, h], bytes)) in levels.iter().enumerate() {
		gpu.queue.write_texture(
			wgpu::TexelCopyTextureInfo {
				texture:   &texture,
				mip_level: level as u32,
				origin:    wgpu::Origin3d::ZERO,
				aspect:    wgpu::TextureAspect::All,
			},
			bytes,
			wgpu::TexelCopyBufferLayout {
				offset:         0,
				bytes_per_row:  Some(w * 4),
				rows_per_image: Some(h),
			},
			wgpu::Extent3d {
				width:                 w,
				height:                h,
				depth_or_array_layers: 1,
			},
		);
	}
	texture
}

/// One part of an uploaded model, ready to draw.
#[derive(Debug)]
struct PartDraw {
	topology: Topology,
	/// Index range (triangles, lines) or instance range into the gathered
	/// point vertices (points).
	range:    Range<u32>,
	/// Index into [`ModelGpu::materials`].
	material: usize,
	pass:     Pass,
	/// Back faces are culled (a one-sided material's triangles).
	culled:   bool,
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
	/// Per material: its uniform, maps and samplers.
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
			indices = model.indices().len(),
			textures = model.textures().len()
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
			let masked = matches!(material.alpha, ModelAlpha::Mask(_));
			let pass = if model.translucent(at) {
				Pass::Blend
			} else if masked && part.topology == Topology::Triangles && pipes.samples > 1 {
				Pass::Coverage
			} else {
				Pass::Opaque
			};
			draws.push(PartDraw {
				topology: part.topology,
				range,
				material: part.material as usize,
				pass,
				culled: material.one_sided,
			});
		}
		draws.sort_by_key(|d| d.pass == Pass::Blend);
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
			let u = material_uniform(m);
			slot[..size_of::<MaterialUniform>()].copy_from_slice(bytemuck::bytes_of(&u));
		}
		let material_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil model materials"),
			contents: &uniforms,
			usage:    wgpu::BufferUsages::UNIFORM,
		});
		let maps: Vec<wgpu::TextureView> = (0..model.textures().len())
			.map(|at| texture(gpu, model, at).create_view(&wgpu::TextureViewDescriptor::default()))
			.collect();
		let materials = model
			.materials()
			.iter()
			.enumerate()
			.map(|(i, m)| {
				let mut entries = Vec::with_capacity(1 + 2 * ModelSlot::ALL.len());
				entries.push(wgpu::BindGroupEntry {
					binding:  0,
					resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
						buffer: &material_buf,
						offset: i as u64 * MATERIAL_SLOT,
						size:   wgpu::BufferSize::new(size_of::<MaterialUniform>() as u64),
					}),
				});
				for (at, slot) in ModelSlot::ALL.into_iter().enumerate() {
					let map = m.map(slot);
					let view = map
						.and_then(|map| maps.get(map.texture as usize))
						.unwrap_or(&pipes.white);
					let sampler = map.map_or(0, |map| 3 * address(map.wrap[0]) + address(map.wrap[1]));
					entries.push(wgpu::BindGroupEntry {
						binding:  1 + at as u32,
						resource: wgpu::BindingResource::TextureView(view),
					});
					entries.push(wgpu::BindGroupEntry {
						binding:  10 + at as u32,
						resource: wgpu::BindingResource::Sampler(&pipes.samplers[sampler]),
					});
				}
				device.create_bind_group(&wgpu::BindGroupDescriptor {
					label:   Some("stencil model material"),
					layout:  &pipes.material_layout,
					entries: &entries,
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

/// One offscreen render of a model: an image in `Shared::images`.
#[derive(Debug)]
pub struct ModelRender {
	/// Device px.
	size:      [u32; 2],
	/// [`view_key`] of what it holds.
	key:       u64,
	/// Id in `Shared::images`.
	pub image: u64,
	uniform:   wgpu::Buffer,
	bind:      wgpu::BindGroup,
	/// Its view mirrors: one-sided parts cull the other face.
	mirrored:  bool,
	/// Last frame that drew it.
	pub used:  u64,
}

/// A render [`Canvas::encode_models`] draws this frame.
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

/// Whether `view` mirrors (swaps the screen winding of front faces).
fn mirrors(view: &ModelView) -> bool {
	glam::Mat3::from_mat4(view.view).determinant() < 0.0
}

fn view_uniform(view: &ModelView, size: [u32; 2], scale: f32) -> ViewUniform {
	ViewUniform {
		clip:   view.clip.to_cols_array(),
		view:   view.view.to_cols_array(),
		base:   view.base.0,
		size:   [size[0] as f32, size[1] as f32],
		point:  (view.point_size * scale).max(0.0),
		mirror: if mirrors(view) { -1.0 } else { 1.0 },
	}
}

impl Canvas {
	/// The image showing `model` through `view` at `size` device px (`scale`
	/// device px per CSS px): the last render when nothing changed, else a
	/// render recorded for [`Self::encode_models`] into a render of that
	/// size not drawn this frame (its version bumped) or a new one. None for
	/// an empty model.
	pub(crate) fn render_model(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		model: &Arc<Model>,
		view: &ModelView,
		size: [u32; 2],
		scale: f32,
	) -> Option<u64> {
		if model.is_empty() || size[0] == 0 || size[1] == 0 {
			return None;
		}
		let frame = sh.frame;
		let pipes = sh.model_pipes.get_or_insert_with(|| ModelPipes::new(gpu));
		let data = sh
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
		let mirrored = mirrors(view);
		let reusable = data
			.renders
			.iter_mut()
			.find(|r| r.size == size && r.used < frame);
		let image = if let Some(render) = reusable {
			gpu.queue
				.write_buffer(&render.uniform, 0, bytemuck::bytes_of(&uniform));
			render.key = key;
			render.used = frame;
			render.mirrored = mirrored;
			let image = render.image;
			if let Some(entry) = sh.images.get_mut(&image) {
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
			let image = sh.insert_render_image(&gpu.device, size);
			self.timings.created += 1;
			if let Some(data) = sh.models.get_mut(&model.id()) {
				data.renders.push(ModelRender {
					size,
					key,
					image,
					uniform: buffer,
					bind,
					mirrored,
					used: frame,
				});
			}
			image
		};
		self.ensure_model_target(sh, &gpu.device, size);
		self
			.model_passes
			.push(ModelPass { model: model.id(), image });
		Some(image)
	}

	/// Marks (creating when missing) the attachments of `size` renders used.
	fn ensure_model_target(&mut self, sh: &mut Shared, device: &wgpu::Device, size: [u32; 2]) {
		let frame = sh.frame;
		if let Some(t) = sh.model_targets.iter_mut().find(|t| t.size == size) {
			t.used = frame;
			return;
		}
		let Some(samples) = sh.model_pipes.as_ref().map(|p| p.samples) else {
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
		sh.model_targets.push(ModelTarget {
			size,
			color: (samples > 1).then(|| attachment(TARGET_FORMAT, "stencil model msaa")),
			depth: attachment(DEPTH_FORMAT, "stencil model depth"),
			used: frame,
		});
	}

	/// Encodes this canvas's model renders (one pass each: clear, opaque
	/// parts, translucent parts, resolve); the first takes `stamp`. Returns
	/// how many passes it began.
	pub(crate) fn encode_models(
		&self,
		sh: &Shared,
		encoder: &mut wgpu::CommandEncoder,
		stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
	) -> u32 {
		let Some(pipes) = &sh.model_pipes else {
			return 0;
		};
		let mut passes = 0;
		for pass in &self.model_passes {
			let Some(data) = sh.models.get(&pass.model) else {
				continue;
			};
			let Some(render) = data.renders.iter().find(|r| r.image == pass.image) else {
				continue;
			};
			let Some(image) = sh.images.get(&pass.image) else {
				continue;
			};
			let Some(target) = sh.model_targets.iter().find(|t| t.size == render.size) else {
				continue;
			};
			encode_render(encoder, pipes, data, render, &image.view, target, stamp);
			passes += 1;
		}
		passes
	}
}

impl Shared {
	/// Releases models whose `Arc` died or that went undrawn for
	/// [`IDLE_FRAMES`], renders undrawn for [`RENDER_FRAMES`] or beyond a
	/// model's [`MAX_RENDERS`] most recently drawn, and idle attachments.
	/// Runs at the start of every frame.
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
	}

	/// Drops every model's GPU data and renders.
	pub(crate) fn drop_models(&mut self) {
		for (_, data) in self.models.drain() {
			for render in data.renders {
				self.images.remove(&render.image);
			}
		}
		self.model_targets.clear();
	}
}

/// Encodes `render` of model `data` into its image `image` with the
/// attachments `target` (clear, opaque parts, translucent parts, resolve);
/// the pass takes `stamp`.
fn encode_render(
	encoder: &mut wgpu::CommandEncoder,
	pipes: &ModelPipes,
	data: &ModelGpu,
	render: &ModelRender,
	image: &wgpu::TextureView,
	target: &ModelTarget,
	stamp: &mut Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
	let (view, resolve_target, store) = match &target.color {
		Some(color) => (color, Some(image), wgpu::StoreOp::Discard),
		None => (image, None, wgpu::StoreOp::Store),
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
	rpass.set_bind_group(0, &render.bind, &[]);
	rpass.set_index_buffer(data.indices.slice(..), wgpu::IndexFormat::Uint32);
	let mut mesh_bound = false;
	let culled = if render.mirrored {
		Cull::Front
	} else {
		Cull::Back
	};
	for d in &data.draws {
		let cull = if d.culled && d.topology == Topology::Triangles {
			culled
		} else {
			Cull::None
		};
		let pipeline = ModelPipes::index(d.topology, d.pass, cull);
		rpass.set_pipeline(&pipes.pipelines[pipeline]);
		rpass.set_bind_group(1, &data.materials[d.material], &[]);
		if d.topology == Topology::Points {
			let Some(points) = &data.points else {
				continue;
			};
			// Bound at the part's first point: no first-instance offsets,
			// which not every backend honors.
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

#[cfg(test)]
mod tests {
	use stencil_color::{Rgba, Rgba8};

	use super::*;
	use crate::{
		GlyphImage, GlyphKey, GlyphSource, ModelMaterial, ModelPart, Radii, Rect, Renderer, Scene,
	};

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
			vec![ModelMaterial { shininess: 8.0, ..ModelMaterial::default() }],
			Vec::new(),
		))
	}

	#[test]
	fn pipeline_indices_follow_the_pipeline_list() {
		for (at, &(topology, pass, cull)) in PIPELINES.iter().enumerate() {
			assert_eq!(ModelPipes::index(topology, pass, cull), at, "{topology:?} {pass:?} {cull:?}");
		}
		assert_eq!(ModelPipes::index(Topology::Lines, Pass::Coverage, Cull::Back), 9);
		assert!(
			MATERIAL_SLOT.is_multiple_of(256) && MATERIAL_SLOT >= size_of::<MaterialUniform>() as u64
		);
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
			renderer.plan_frame(&gpu, scene, &mut NoGlyphs, 32, 32, scale, Rgba::TRANSPARENT, None);
		};
		scene.model(rect, Radii::ZERO, &model, &view(0.0));
		plan(&mut renderer, &scene, 1.0);
		let images: Vec<u64> = renderer.sh.images.keys().copied().collect();
		assert_eq!(images.len(), 1);
		assert_eq!(renderer.root.model_passes.len(), 1);
		plan(&mut renderer, &scene, 1.0);
		assert!(renderer.root.model_passes.is_empty(), "unchanged: reused");
		let version = renderer.sh.images[&images[0]].version;
		scene.clear();
		scene.model(rect, Radii::ZERO, &model, &view(1.0));
		plan(&mut renderer, &scene, 1.0);
		assert_eq!(renderer.sh.images.keys().copied().collect::<Vec<_>>(), images, "drawn in place");
		assert_eq!(renderer.sh.images[&images[0]].version, version + 1);
		plan(&mut renderer, &scene, 2.0);
		assert_eq!(renderer.sh.images.len(), 2, "a new size renders anew");
		plan(&mut renderer, &scene, 1.0);
		assert!(renderer.root.model_passes.is_empty(), "the other size kept its render");
		for _ in 0..=RENDER_FRAMES {
			plan(&mut renderer, &scene, 2.0);
		}
		assert_eq!(renderer.sh.images.len(), 1, "a size undrawn for long is released");
		for scale in [1.0, 1.5, 3.0, 4.0] {
			plan(&mut renderer, &scene, scale);
		}
		plan(&mut renderer, &scene, 4.0);
		assert_eq!(renderer.sh.images.len(), MAX_RENDERS, "the least recently drawn go first");
		let newest = renderer.sh.images.keys().max().copied();
		plan(&mut renderer, &scene, 2.0);
		assert_eq!(renderer.root.model_passes.len(), 1, "the oldest (scale 2) was the one let go");
		assert!(renderer.sh.images.keys().max() > newest.as_ref());
		scene.clear();
		drop(model);
		plan(&mut renderer, &scene, 2.0);
		assert!(renderer.sh.models.is_empty());
		assert!(renderer.sh.images.is_empty(), "a dead model releases its renders");
	}
}
