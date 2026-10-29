//! GPU side of [`Scene::model`](crate::Scene::model): per-model vertex,
//! index and material resources uploaded once, textures uploaded once per
//! image however many models share it (every texture with its mip chain),
//! per-draw offscreen renders (depth-tested, multisampled, resolved into an
//! image the draw composites like [`Scene::image`](crate::Scene::image))
//! reused while their view, state version and size hold, and the one set of
//! pipelines drawing them.
//!
//! A render carries what its [`ModelState`] gives every draw: the view
//! uniform (fog included), the lights in eye space (a fragment-stage storage
//! buffer), the node frames (an RGBA32F texture the vertex stage reads, four
//! texels per node: vertex-stage storage buffers are missing on GL backends)
//! and the backdrop's resources. Material and vertex edits go into the
//! model's buffers when a new state version renders.
//!
//! Planning ([`Canvas::render_model`]) records the renders a canvas needs;
//! [`Canvas::encode_models`] encodes them ahead of its planned ops, so every
//! canvas samples finished renders in the same submission.

use std::{
	hash::Hasher,
	ops::Range,
	sync::{Arc, Weak},
};

use bytemuck::Zeroable;
use glam::{Mat3, Mat4, Vec3};
use rustc_hash::{FxHashMap, FxHasher};
use wgpu::util::DeviceExt;

use crate::{
	Gpu,
	canvas::Canvas,
	damage::Feed,
	image::ImageData,
	model::{
		MAX_MODEL_LIGHTS, Model, ModelAlpha, ModelBackground, ModelChannel, ModelFog, ModelLight,
		ModelLightKind, ModelLighting, ModelMaterial, ModelSlot, ModelState, ModelVertex, ModelView,
		ModelWrap, Topology,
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
/// Frames a shared model texture survives with no model sampling it (its
/// image still alive), so a model rebuilt after the last one went reuses
/// the upload.
const TEXTURE_FRAMES: u64 = 120;
/// Most anisotropic filtering taps of material textures.
const ANISOTROPY: u16 = 16;
/// Nodes per row of a node texture (four texels each).
const NODE_ROW: u32 = 256;

/// Per-render uniform (`View` in `model.wgsl`): [`ModelView`] at a device
/// size, with the state's fog in its eye space.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
	clip:      [f32; 16],
	view:      [f32; 16],
	base:      [f32; 4],
	size:      [f32; 2],
	point:     f32,
	/// −1 when the view mirrors, else 1.
	mirror:    f32,
	/// Lights in the light buffer, lighting model (0 studio, 1 VRML), 1
	/// when the first light is the headlight, nodes in the node texture.
	lighting:  [f32; 4],
	/// Rows of eye space → the fog's frame (linear part).
	fog:       [[f32; 4]; 3],
	/// The fog's color; its range (0: no fog).
	fog_color: [f32; 4],
	/// Exponential fog, one-sided triangles cull in the fragment shader
	/// (a node frame mirrors), 0, 0.
	flags:     [f32; 4],
}

/// One light of a render's light buffer (`Light` in `model.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LightUniform {
	/// Rows of eye space → the light's frame (affine).
	frame:   [[f32; 4]; 3],
	/// Eye-space unit direction toward a directional light, else its
	/// eye-space position; kind (0 directional, 1 point, 2 spot).
	place:   [f32; 4],
	/// Position in its frame; radius.
	local:   [f32; 4],
	/// A spot's unit axis in its frame; its beam angle.
	axis:    [f32; 4],
	/// Color × intensity; a spot's cutoff angle.
	direct:  [f32; 4],
	/// Color × ambient intensity, 0.
	ambient: [f32; 4],
	/// Attenuation in its frame's units (constant, linear, quadratic), 0.
	falloff: [f32; 4],
}

/// The backdrop pass's uniform (`Backdrop` in `background.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BackdropUniform {
	/// Clip space → model space.
	unclip: [f32; 16],
	/// Rows of model space → the backdrop's frame.
	turn:   [[f32; 4]; 3],
	/// The way the view looks, model space; 0.
	ahead:  [f32; 4],
	/// Sky bands, ground bands, 0, 0.
	counts: [f32; 4],
	/// Per face (front, back, left, right, top, bottom): 1 with an image.
	faces:  [[f32; 4]; 2],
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
	/// Bump scale, occlusion strength, normal scale along y, ambient share.
	scales:    [f32; 4],
	/// By [`ModelSlot::index`].
	maps:      [MapUniform; 9],
	/// [`ModelMaterial::lights`].
	lights:    [u32; 4],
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
		scales:    [
			m.bump_scale,
			m.occlusion_strength.clamp(0.0, 1.0),
			m.normal_scale[1],
			m.ambient.max(0.0),
		],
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
		lights:    m.lights,
	}
}

/// Vertex attributes of [`ModelVertex`], per vertex or per point instance.
const ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
	0 => Float32x3,
	1 => Float32x3,
	2 => Float32x2,
	3 => Float32x2,
	4 => Float32x4,
	5 => Unorm8x4,
	6 => Uint32,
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
	/// A render's view uniform, light buffer and node texture.
	view_layout:     wgpu::BindGroupLayout,
	material_layout: wgpu::BindGroupLayout,
	/// A render's backdrop uniform, bands and six faces.
	backdrop_layout: wgpu::BindGroupLayout,
	/// Trilinear, anisotropic samplers by `3 · address(u) + address(v)`.
	samplers:        [wgpu::Sampler; 9],
	/// 1×1 opaque white: the texture of slots without a map.
	white:           wgpu::TextureView,
	/// In [`PIPELINES`] order.
	pipelines:       Vec<wgpu::RenderPipeline>,
	/// The backdrop, drawn first over the whole render.
	backdrop:        wgpu::RenderPipeline,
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
		let storage = |binding, size: usize| wgpu::BindGroupLayoutEntry {
			binding,
			visibility: wgpu::ShaderStages::FRAGMENT,
			ty: wgpu::BindingType::Buffer {
				ty:                 wgpu::BufferBindingType::Storage { read_only: true },
				has_dynamic_offset: false,
				min_binding_size:   wgpu::BufferSize::new(size as u64),
			},
			count: None,
		};
		let texture = |binding, visibility, filterable| wgpu::BindGroupLayoutEntry {
			binding,
			visibility,
			ty: wgpu::BindingType::Texture {
				sample_type:    wgpu::TextureSampleType::Float { filterable },
				view_dimension: wgpu::TextureViewDimension::D2,
				multisampled:   false,
			},
			count: None,
		};
		let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil model view"),
			entries: &[
				uniform(0, size_of::<ViewUniform>(), wgpu::ShaderStages::VERTEX_FRAGMENT),
				storage(1, size_of::<LightUniform>()),
				texture(2, wgpu::ShaderStages::VERTEX, false),
			],
		});
		let mut backdrop_entries = vec![
			uniform(0, size_of::<BackdropUniform>(), wgpu::ShaderStages::FRAGMENT),
			storage(1, size_of::<[f32; 4]>()),
		];
		backdrop_entries
			.extend((0..6).map(|face| texture(2 + face, wgpu::ShaderStages::FRAGMENT, true)));
		backdrop_entries.push(wgpu::BindGroupLayoutEntry {
			binding:    8,
			visibility: wgpu::ShaderStages::FRAGMENT,
			ty:         wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
			count:      None,
		});
		let backdrop_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label:   Some("stencil model backdrop"),
			entries: &backdrop_entries,
		});
		let mut entries =
			vec![uniform(0, size_of::<MaterialUniform>(), wgpu::ShaderStages::FRAGMENT)];
		for slot in 0..ModelSlot::ALL.len() as u32 {
			entries.push(texture(1 + slot, wgpu::ShaderStages::FRAGMENT, true));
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
		let backdrop = backdrop_pipeline(device, &backdrop_layout, samples);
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
		Self {
			samples,
			view_layout,
			material_layout,
			backdrop_layout,
			samplers,
			white,
			pipelines,
			backdrop,
		}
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

/// The backdrop pipeline: a triangle over the whole render, no depth test
/// or write, opaque, `samples` per pixel.
fn backdrop_pipeline(
	device: &wgpu::Device,
	layout: &wgpu::BindGroupLayout,
	samples: u32,
) -> wgpu::RenderPipeline {
	let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
		label:              Some("stencil model backdrop"),
		bind_group_layouts: &[Some(layout)],
		immediate_size:     0,
	});
	let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
		label:  Some("stencil model backdrop"),
		source: wgpu::ShaderSource::Wgsl(include_str!("shaders/background.wgsl").into()),
	});
	device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
		label:          Some("stencil model backdrop"),
		layout:         Some(&layout),
		vertex:         wgpu::VertexState {
			module:              &module,
			entry_point:         Some("vs_backdrop"),
			compilation_options: wgpu::PipelineCompilationOptions::default(),
			buffers:             &[],
		},
		primitive:      wgpu::PrimitiveState::default(),
		depth_stencil:  Some(wgpu::DepthStencilState {
			format:              DEPTH_FORMAT,
			depth_write_enabled: Some(false),
			depth_compare:       Some(wgpu::CompareFunction::Always),
			stencil:             wgpu::StencilState::default(),
			bias:                wgpu::DepthBiasState::default(),
		}),
		multisample:    wgpu::MultisampleState { count: samples, ..Default::default() },
		fragment:       Some(wgpu::FragmentState {
			module:              &module,
			entry_point:         Some("fs_backdrop"),
			compilation_options: wgpu::PipelineCompilationOptions::default(),
			targets:             &[Some(wgpu::ColorTargetState {
				format:     TARGET_FORMAT,
				blend:      None,
				write_mask: wgpu::ColorWrites::ALL,
			})],
		}),
		multiview_mask: None,
		cache:          None,
	})
}

/// A model texture uploaded once per renderer for every model built from
/// the same image ([`Shared::model_textures`], keyed by the image's address
/// and whether its mips average colors).
#[derive(Debug)]
pub struct SharedTexture {
	/// The image models were built from; dead: the entry is stale.
	source: Weak<ImageData>,
	/// The upload, also held by every [`ModelGpu`] sampling it.
	view:   Arc<wgpu::TextureView>,
	/// Frames in a row no model has sampled it.
	idle:   u64,
}

impl SharedTexture {
	/// Whether to keep it another frame: its image lives and a model
	/// samples it or did within [`TEXTURE_FRAMES`]. Counts the frame.
	fn keep(&mut self) -> bool {
		if self.source.strong_count() == 0 {
			return false;
		}
		if Arc::strong_count(&self.view) > 1 {
			self.idle = 0;
		} else {
			self.idle += 1;
		}
		self.idle <= TEXTURE_FRAMES
	}
}

/// The view of `model`'s texture `at`: the one already uploaded from the
/// same image when `textures` still holds it, else a new upload `textures`
/// remembers.
fn shared_texture(
	gpu: &Gpu,
	textures: &mut FxHashMap<(usize, bool), SharedTexture>,
	model: &Model,
	at: usize,
) -> Arc<wgpu::TextureView> {
	#[cfg_attr(
		target_arch = "wasm32",
		expect(
			clippy::arc_with_non_send_sync,
			reason = "WebGPU texture views are JS objects of the page's one thread"
		)
	)]
	let upload = || Arc::new(texture(gpu, model, at).create_view(&Default::default()));
	// An image already gone cannot be told from a new one at its address.
	let Some((source, color)) = model
		.texture_identity(at)
		.filter(|(s, _)| s.strong_count() > 0)
	else {
		return upload();
	};
	let key = (source.as_ptr().addr(), color);
	if let Some(entry) = textures.get(&key)
		&& entry.source.strong_count() > 0
		&& Weak::ptr_eq(&entry.source, source)
	{
		return Arc::clone(&entry.view);
	}
	let view = upload();
	textures.insert(key, SharedTexture {
		source: source.clone(),
		view:   Arc::clone(&view),
		idle:   0,
	});
	view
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
	pub source:    Weak<Model>,
	vertices:      wgpu::Buffer,
	indices:       wgpu::Buffer,
	/// The vertices point parts index, gathered in index order (instanced).
	points:        Option<wgpu::Buffer>,
	/// Per gathered point: the vertex it copies.
	point_sources: Vec<u32>,
	/// Opaque parts first, then translucent ones, each in model order.
	draws:         Vec<PartDraw>,
	/// Every material's uniform, [`MATERIAL_SLOT`] apart.
	material_buf:  wgpu::Buffer,
	/// Per material: its uniform, maps and samplers.
	materials:     Vec<wgpu::BindGroup>,
	/// Per model texture: its view, shared with other models of the image.
	maps:          Vec<Arc<wgpu::TextureView>>,
	/// [`ModelState::version`] whose material and vertex edits the buffers
	/// hold.
	edited:        Option<u64>,
	/// Renders at sizes and views drawn lately.
	pub renders:   Vec<ModelRender>,
	/// Last frame that drew it.
	pub used:      u64,
}

impl ModelGpu {
	fn new(
		gpu: &Gpu,
		pipes: &ModelPipes,
		textures: &mut FxHashMap<(usize, bool), SharedTexture>,
		model: &Arc<Model>,
	) -> Self {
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
			usage:    wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
		});
		let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
			label:    Some("stencil model indices"),
			contents: bytemuck::cast_slice(model.indices()),
			usage:    wgpu::BufferUsages::INDEX,
		});
		let mut point_sources: Vec<u32> = Vec::new();
		let mut draws = Vec::with_capacity(model.parts().len());
		for (at, part) in model.parts().iter().enumerate() {
			let material = &model.materials()[part.material as usize];
			let range = if part.topology == Topology::Points {
				let start = point_sources.len() as u32;
				point_sources.extend_from_slice(
					&model.indices()[part.range.start as usize..part.range.end as usize],
				);
				start..point_sources.len() as u32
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
		let points = (!point_sources.is_empty()).then(|| {
			let gathered: Vec<ModelVertex> = point_sources
				.iter()
				.map(|&i| model.vertices()[i as usize])
				.collect();
			device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
				label:    Some("stencil model points"),
				contents: bytemuck::cast_slice(&gathered),
				usage:    wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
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
			usage:    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
		});
		let maps: Vec<Arc<wgpu::TextureView>> = (0..model.textures().len())
			.map(|at| shared_texture(gpu, textures, model, at))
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
						.map_or(&pipes.white, |view| &**view);
					let sampler =
						map.map_or_default(|map| 3 * address(map.wrap[0]) + address(map.wrap[1]));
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
			point_sources,
			draws,
			material_buf,
			materials,
			maps,
			edited: None,
			renders: Vec::new(),
			used: 0,
		}
	}

	/// Writes `state`'s material and vertex edits of `model` into the
	/// buffers, unless its version's already are.
	fn edit(&mut self, queue: &wgpu::Queue, model: &Model, state: &ModelState) {
		if self.edited == Some(state.version) {
			return;
		}
		self.edited = Some(state.version);
		for (at, m) in &state.materials {
			if (*at as usize) < model.materials().len() {
				let u = material_uniform(m);
				queue.write_buffer(
					&self.material_buf,
					u64::from(*at) * MATERIAL_SLOT,
					bytemuck::bytes_of(&u),
				);
			}
		}
		let stride = size_of::<ModelVertex>() as u64;
		let count = model.vertices().len();
		for (first, vertices) in &state.vertices {
			let start = *first as usize;
			let end = start.saturating_add(vertices.len()).min(count);
			if start >= end {
				continue;
			}
			let patch = &vertices[..end - start];
			queue.write_buffer(
				&self.vertices,
				u64::from(*first) * stride,
				bytemuck::cast_slice(patch),
			);
			let Some(points) = &self.points else {
				continue;
			};
			// Runs of gathered points copying consecutive patched vertices.
			let mut at = 0;
			while at < self.point_sources.len() {
				let source = self.point_sources[at] as usize;
				if !(start..end).contains(&source) {
					at += 1;
					continue;
				}
				let run = self.point_sources[at..]
					.iter()
					.zip(source..end)
					.take_while(|&(&s, want)| s as usize == want)
					.count();
				let from = source - start;
				let bytes = bytemuck::cast_slice(&patch[from..from + run]);
				queue.write_buffer(points, at as u64 * stride, bytes);
				at += run;
			}
		}
	}
}

/// One offscreen render of a model: an image in `Shared::images`, and what
/// its state gave the draw.
#[derive(Debug)]
pub struct ModelRender {
	/// Device px.
	size:       [u32; 2],
	/// [`render_key`] of what it holds.
	key:        u64,
	/// Id in `Shared::images`.
	pub image:  u64,
	uniform:    wgpu::Buffer,
	/// Lights in eye space, room for `light_room`.
	lights:     wgpu::Buffer,
	light_room: usize,
	/// Node frames, four texels per node, [`NODE_ROW`] nodes a row.
	nodes:      wgpu::Texture,
	/// The uniform, lights and nodes.
	bind:       wgpu::BindGroup,
	/// The backdrop's resources when the state has one.
	backdrop:   Option<Backdrop>,
	/// Its view mirrors: one-sided parts cull the other face.
	mirrored:   bool,
	/// A node frame mirrors: one-sided triangles cull in the fragment
	/// shader, per vertex.
	self_cull:  bool,
	/// Node texels and backdrop bands as last written (reused).
	scratch:    Vec<[f32; 4]>,
	/// Last frame that drew it.
	pub used:   u64,
}

/// A render's backdrop: its uniform, bands and faces.
#[derive(Debug)]
struct Backdrop {
	uniform: wgpu::Buffer,
	/// Sky bands then ground bands: color, angle.
	bands:   wgpu::Buffer,
	/// Bands `bands` holds.
	room:    usize,
	/// The faces `bind` binds.
	faces:   [Option<u32>; 6],
	bind:    wgpu::BindGroup,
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

/// Identity of what a render shows: its view, scale and state version.
fn render_key(view: &ModelView, scale: f32, version: u64) -> u64 {
	let mut h = FxHasher::default();
	view.clip.to_cols_array().feed(&mut h);
	view.view.to_cols_array().feed(&mut h);
	view.base.feed(&mut h);
	view.point_size.feed(&mut h);
	scale.feed(&mut h);
	h.write_u64(version);
	h.finish()
}

/// Whether `view` mirrors (swaps the screen winding of front faces).
fn mirrors(view: &ModelView) -> bool {
	glam::Mat3::from_mat4(view.view).determinant() < 0.0
}

/// Rows of the affine part of `m`.
fn rows(m: Mat4) -> [[f32; 4]; 3] {
	let t = m.transpose();
	[t.x_axis.to_array(), t.y_axis.to_array(), t.z_axis.to_array()]
}

/// Whether every value of `values` is finite.
fn finite(values: &[f32]) -> bool {
	values.iter().all(|v| v.is_finite())
}

/// The headlight: white, intensity 1, no ambient light, shining along the
/// view (toward eye-space +z).
const HEADLIGHT: LightUniform = LightUniform {
	frame:   [[0.0; 4]; 3],
	place:   [0.0, 0.0, 1.0, 0.0],
	local:   [0.0; 4],
	axis:    [0.0; 4],
	direct:  [1.0, 1.0, 1.0, 0.0],
	ambient: [0.0; 4],
	falloff: [0.0; 4],
};

/// Whether `lighting` puts the headlight first in the light buffer, and
/// the lights after it: those within [`MAX_MODEL_LIGHTS`].
fn light_list(lighting: &ModelLighting) -> (bool, &[ModelLight]) {
	match lighting {
		ModelLighting::Studio => (false, &[]),
		ModelLighting::Vrml { lights, headlight } => {
			let room = MAX_MODEL_LIGHTS - usize::from(*headlight);
			(*headlight, &lights[..lights.len().min(room)])
		},
	}
}

/// `light` in the eye space of `view`; None when a value is not finite or
/// its direction has no length.
fn light_uniform(light: &ModelLight, view: Mat4) -> Option<LightUniform> {
	let to_eye = view * light.frame;
	let from_eye = rows(to_eye.inverse());
	let [r, g, b] = light.color.map(|c| c * light.intensity.max(0.0));
	let [ar, ag, ab] = light.color.map(|c| c * light.ambient.max(0.0));
	let u = match light.kind {
		ModelLightKind::Directional { direction } => {
			let along = (Mat3::from_mat4(to_eye) * Vec3::from(direction)).try_normalize()?;
			LightUniform {
				place: (-along).extend(0.0).to_array(),
				direct: [r, g, b, 0.0],
				ambient: [ar, ag, ab, 0.0],
				..LightUniform::zeroed()
			}
		},
		ModelLightKind::Point { position, radius, attenuation: [a0, a1, a2] } => LightUniform {
			frame:   from_eye,
			place:   to_eye
				.transform_point3(Vec3::from(position))
				.extend(1.0)
				.to_array(),
			local:   Vec3::from(position).extend(radius).to_array(),
			axis:    [0.0; 4],
			direct:  [r, g, b, 0.0],
			ambient: [ar, ag, ab, 0.0],
			falloff: [a0, a1, a2, 0.0],
		},
		ModelLightKind::Spot {
			position,
			radius,
			attenuation: [a0, a1, a2],
			direction,
			beam,
			cutoff,
		} => LightUniform {
			frame:   from_eye,
			place:   to_eye
				.transform_point3(Vec3::from(position))
				.extend(2.0)
				.to_array(),
			local:   Vec3::from(position).extend(radius).to_array(),
			axis:    Vec3::from(direction)
				.try_normalize()?
				.extend(beam)
				.to_array(),
			direct:  [r, g, b, cutoff],
			ambient: [ar, ag, ab, 0.0],
			falloff: [a0, a1, a2, 0.0],
		},
	};
	finite(bytemuck::cast_slice(std::slice::from_ref(&u))).then_some(u)
}

/// Eye space → `fog`'s frame (rows of the linear part), its color and
/// range, and whether it is exponential; None without fog.
fn fog_uniform(fog: &ModelFog, view: Mat4) -> Option<([[f32; 4]; 3], [f32; 4], bool)> {
	let rows = rows(Mat4::from_mat3(Mat3::from_mat4((view * fog.frame).inverse())));
	let color = Vec3::from(fog.color).extend(fog.range).to_array();
	(fog.range > 0.0 && finite(rows.as_flattened()) && finite(&color)).then_some((
		rows,
		color,
		fog.exponential,
	))
}

/// The view uniform of a render of `view` under `state` at `size` device px
/// (`scale` per CSS px), `lights` in its light buffer (the headlight first
/// when `headlight`), `nodes` in its node texture.
fn view_uniform(
	view: &ModelView,
	state: &ModelState,
	[w, h]: [u32; 2],
	scale: f32,
	[lights, headlight, nodes, self_cull]: [usize; 4],
) -> ViewUniform {
	let vrml = matches!(state.lighting, ModelLighting::Vrml { .. });
	let (fog, fog_color, exponential) = state
		.fog
		.as_ref()
		.and_then(|f| fog_uniform(f, view.view))
		.unwrap_or_default();
	ViewUniform {
		clip: view.clip.to_cols_array(),
		view: view.view.to_cols_array(),
		base: view.base.0,
		size: [w as f32, h as f32],
		point: (view.point_size * scale).max(0.0),
		mirror: if mirrors(view) { -1.0 } else { 1.0 },
		lighting: [lights as f32, flag(vrml), headlight as f32, nodes as f32],
		fog,
		fog_color,
		flags: [flag(exponential), self_cull as f32, 0.0, 0.0],
	}
}

/// A node texture of `[width, height]` texels.
fn node_texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
	device.create_texture(&wgpu::TextureDescriptor {
		label:           Some("stencil model nodes"),
		size:            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
		mip_level_count: 1,
		sample_count:    1,
		dimension:       wgpu::TextureDimension::D2,
		format:          wgpu::TextureFormat::Rgba32Float,
		usage:           wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
		view_formats:    &[],
	})
}

/// A light buffer with room for `room` lights.
fn light_buffer(device: &wgpu::Device, room: usize) -> wgpu::Buffer {
	device.create_buffer(&wgpu::BufferDescriptor {
		label:              Some("stencil model lights"),
		size:               (room * size_of::<LightUniform>()) as u64,
		usage:              wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
		mapped_at_creation: false,
	})
}

/// The bind group of a render's uniform, lights and nodes.
fn view_bind(
	device: &wgpu::Device,
	pipes: &ModelPipes,
	uniform: &wgpu::Buffer,
	lights: &wgpu::Buffer,
	nodes: &wgpu::Texture,
) -> wgpu::BindGroup {
	device.create_bind_group(&wgpu::BindGroupDescriptor {
		label:   Some("stencil model view"),
		layout:  &pipes.view_layout,
		entries: &[
			wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
			wgpu::BindGroupEntry { binding: 1, resource: lights.as_entire_binding() },
			wgpu::BindGroupEntry {
				binding:  2,
				resource: wgpu::BindingResource::TextureView(&nodes.create_view(&Default::default())),
			},
		],
	})
}

/// Most bands uploaded per range (sky or ground); bands past it are
/// dropped. The shader searches them in logarithmic time, so this only
/// bounds the buffer.
const MAX_BANDS: usize = 1024;

/// Appends `background`'s bands to `out`, sky (from the zenith) then
/// ground (from the nadir): color and angle, angles kept non-decreasing
/// within their range. Within a run of equal angles only the first and last
/// band can ever color a pixel (the shader takes the first band at or past
/// the angle and the one before it), so the ones between are dropped; at
/// most [`MAX_BANDS`] remain per range. Returns how many of each.
fn bands(background: &ModelBackground, out: &mut Vec<[f32; 4]>) -> [usize; 2] {
	let mut push = |colors: &[[f32; 3]], angles: &[f32], most: f32| {
		let start = out.len();
		let mut last = 0.0_f32;
		for (i, &[r, g, b]) in colors.iter().take(angles.len() + 1).enumerate() {
			let angle = i.checked_sub(1).map_or_default(|a| angles[a]);
			last = if angle.is_finite() {
				angle.clamp(last, most)
			} else {
				last
			};
			let len = out.len() - start;
			// The previous two share this angle: the middle one is
			// unreachable, the new one replaces it as the run's last.
			if len >= 2 && out[out.len() - 2][3] == last && out[out.len() - 1][3] == last {
				*out.last_mut().expect("two bands") = [r, g, b, last];
				continue;
			}
			if len == MAX_BANDS {
				break;
			}
			out.push([r, g, b, last]);
		}
		out.len() - start
	};
	let sky = push(&background.sky_colors, &background.sky_angles, std::f32::consts::PI);
	let ground =
		push(&background.ground_colors, &background.ground_angles, std::f32::consts::FRAC_PI_2);
	[sky, ground]
}

impl ModelRender {
	/// An empty render of `size` into image `image`; [`Self::update`] fills
	/// it.
	fn new(device: &wgpu::Device, pipes: &ModelPipes, size: [u32; 2], image: u64) -> Self {
		let uniform = device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("stencil model view"),
			size:               size_of::<ViewUniform>() as u64,
			usage:              wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		let lights = light_buffer(device, 1);
		let nodes = node_texture(device, [4, 1]);
		let bind = view_bind(device, pipes, &uniform, &lights, &nodes);
		Self {
			size,
			key: 0,
			image,
			uniform,
			lights,
			light_room: 1,
			nodes,
			bind,
			backdrop: None,
			mirrored: false,
			self_cull: false,
			scratch: Vec::new(),
			used: 0,
		}
	}

	/// Writes what drawing `model` (its textures `maps`) through `view`
	/// under `state` at `scale` takes, growing buffers that are too small;
	/// `key` is what it then holds.
	fn update(
		&mut self,
		gpu: &Gpu,
		pipes: &ModelPipes,
		maps: &[Arc<wgpu::TextureView>],
		model: &Model,
		view: &ModelView,
		state: &ModelState,
		scale: f32,
		key: u64,
	) {
		let device = &gpu.device;
		self.key = key;
		self.mirrored = mirrors(view);
		let nodes = if state.nodes.is_empty() {
			model.nodes()
		} else {
			&state.nodes
		};
		let shown = |node: &Option<Mat4>| node.filter(|m| m.is_finite());
		self.self_cull = nodes
			.iter()
			.filter_map(shown)
			.any(|m| Mat3::from_mat4(m).determinant() < 0.0);
		let count = u32::try_from(nodes.len().max(1)).unwrap_or(u32::MAX);
		let extent = [count.min(NODE_ROW) * 4, count.div_ceil(NODE_ROW)];
		self.scratch.clear();
		for node in nodes {
			match shown(node) {
				Some(m) => self.scratch.extend([
					m.x_axis.truncate().extend(0.0).to_array(),
					m.y_axis.truncate().extend(0.0).to_array(),
					m.z_axis.truncate().extend(0.0).to_array(),
					m.w_axis.truncate().extend(1.0).to_array(),
				]),
				None => self.scratch.extend([[0.0; 4]; 4]),
			}
		}
		self
			.scratch
			.resize((extent[0] * extent[1]) as usize, [0.0; 4]);
		let resized = [self.nodes.width(), self.nodes.height()] != extent;
		if resized {
			self.nodes = node_texture(device, extent);
		}
		gpu.queue.write_texture(
			self.nodes.as_image_copy(),
			bytemuck::cast_slice(&self.scratch),
			wgpu::TexelCopyBufferLayout {
				offset:         0,
				bytes_per_row:  Some(extent[0] * 16),
				rows_per_image: Some(extent[1]),
			},
			self.nodes.size(),
		);
		let (headlight, lights) = light_list(&state.lighting);
		let count = usize::from(headlight) + lights.len();
		let grown = count > self.light_room;
		if grown {
			self.light_room = count.next_power_of_two();
			self.lights = light_buffer(device, self.light_room);
		}
		let stride = size_of::<LightUniform>();
		if let Some(size) = wgpu::BufferSize::new((count * stride) as u64)
			&& let Some(mut out) = gpu.queue.write_buffer_with(&self.lights, 0, size)
		{
			let eye = lights
				.iter()
				.map(|l| light_uniform(l, view.view).unwrap_or_else(LightUniform::zeroed));
			let all = headlight.then_some(HEADLIGHT).into_iter().chain(eye);
			for (at, light) in all.enumerate() {
				out.slice(at * stride..(at + 1) * stride)
					.copy_from_slice(bytemuck::bytes_of(&light));
			}
		}
		if resized || grown {
			self.bind = view_bind(device, pipes, &self.uniform, &self.lights, &self.nodes);
		}
		let counts = [count, usize::from(headlight), nodes.len(), usize::from(self.self_cull)];
		let uniform = view_uniform(view, state, self.size, scale, counts);
		gpu.queue
			.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
		self.update_backdrop(gpu, pipes, maps, model, view, state.background.as_ref());
	}

	/// Writes (or drops) the backdrop's resources for `background`.
	fn update_backdrop(
		&mut self,
		gpu: &Gpu,
		pipes: &ModelPipes,
		maps: &[Arc<wgpu::TextureView>],
		model: &Model,
		view: &ModelView,
		background: Option<&ModelBackground>,
	) {
		let Some(background) = background else {
			self.backdrop = None;
			return;
		};
		let device = &gpu.device;
		self.scratch.clear();
		let [sky, ground] = bands(background, &mut self.scratch);
		if self.scratch.is_empty() {
			self.scratch.push([0.0; 4]);
		}
		let faces = background
			.faces
			.map(|f| f.filter(|&t| (t as usize) < model.textures().len()));
		let has = |i: usize| flag(faces[i].is_some());
		let turn = background.rotation;
		let uniform = BackdropUniform {
			unclip: view.clip.inverse().to_cols_array(),
			turn:   [
				turn.x_axis.extend(0.0).to_array(),
				turn.y_axis.extend(0.0).to_array(),
				turn.z_axis.extend(0.0).to_array(),
			],
			ahead:  (Mat3::from_mat4(view.view).inverse() * Vec3::NEG_Z)
				.extend(0.0)
				.to_array(),
			counts: [sky as f32, ground as f32, 0.0, 0.0],
			faces:  [[has(0), has(1), has(2), has(3)], [has(4), has(5), 0.0, 0.0]],
		};
		let fits = self
			.backdrop
			.as_ref()
			.is_some_and(|b| b.faces == faces && b.room >= self.scratch.len());
		if !fits {
			let room = self.scratch.len().next_power_of_two();
			let uniform = device.create_buffer(&wgpu::BufferDescriptor {
				label:              Some("stencil model backdrop"),
				size:               size_of::<BackdropUniform>() as u64,
				usage:              wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
				mapped_at_creation: false,
			});
			let bands = device.create_buffer(&wgpu::BufferDescriptor {
				label:              Some("stencil model backdrop bands"),
				size:               (room * size_of::<[f32; 4]>()) as u64,
				usage:              wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
				mapped_at_creation: false,
			});
			let mut entries = vec![
				wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
				wgpu::BindGroupEntry { binding: 1, resource: bands.as_entire_binding() },
			];
			for (at, face) in faces.iter().enumerate() {
				let view = face.map_or(&pipes.white, |t| &*maps[t as usize]);
				entries.push(wgpu::BindGroupEntry {
					binding:  2 + at as u32,
					resource: wgpu::BindingResource::TextureView(view),
				});
			}
			// Clamped at the cube's edges.
			let clamped = &pipes.samplers[3 * address(ModelWrap::Clamp) + address(ModelWrap::Clamp)];
			entries.push(wgpu::BindGroupEntry {
				binding:  8,
				resource: wgpu::BindingResource::Sampler(clamped),
			});
			let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
				label:   Some("stencil model backdrop"),
				layout:  &pipes.backdrop_layout,
				entries: &entries,
			});
			self.backdrop = Some(Backdrop { uniform, bands, room, faces, bind });
		}
		if let Some(backdrop) = &self.backdrop {
			gpu.queue
				.write_buffer(&backdrop.uniform, 0, bytemuck::bytes_of(&uniform));
			gpu.queue
				.write_buffer(&backdrop.bands, 0, bytemuck::cast_slice(&self.scratch));
		}
	}
}

impl Canvas {
	/// The image showing `model` through `view` under `state` at `size`
	/// device px (`scale` device px per CSS px): the last render when
	/// nothing changed, else a render recorded for [`Self::encode_models`]
	/// into a render of that size not drawn this frame (its version bumped)
	/// or a new one, the state's material and vertex edits written into the
	/// model's buffers. None for an empty model without a backdrop.
	pub(crate) fn render_model(
		&mut self,
		sh: &mut Shared,
		gpu: &Gpu,
		model: &Arc<Model>,
		view: &ModelView,
		state: &ModelState,
		size: [u32; 2],
		scale: f32,
	) -> Option<u64> {
		if (model.is_empty() && state.background.is_none()) || size[0] == 0 || size[1] == 0 {
			return None;
		}
		let frame = sh.frame;
		let pipes = sh.model_pipes.get_or_insert_with(|| ModelPipes::new(gpu));
		let data = sh
			.models
			.entry(model.id())
			.or_insert_with(|| ModelGpu::new(gpu, pipes, &mut sh.model_textures, model));
		data.used = frame;
		let key = render_key(view, scale, state.version);
		if let Some(render) = data
			.renders
			.iter_mut()
			.find(|r| r.size == size && r.key == key)
		{
			render.used = frame;
			return Some(render.image);
		}
		data.edit(&gpu.queue, model, state);
		let reusable = data
			.renders
			.iter()
			.position(|r| r.size == size && r.used < frame);
		let image = match reusable {
			Some(at) => {
				let image = data.renders[at].image;
				if let Some(entry) = sh.images.get_mut(&image) {
					entry.version += 1;
				}
				image
			},
			None => sh.insert_render_image(&gpu.device, size),
		};
		let (Some(pipes), Some(data)) = (sh.model_pipes.as_ref(), sh.models.get_mut(&model.id()))
		else {
			return None;
		};
		let at = reusable.unwrap_or_else(|| {
			self.timings.created += 1;
			data
				.renders
				.push(ModelRender::new(&gpu.device, pipes, size, image));
			data.renders.len() - 1
		});
		let render = &mut data.renders[at];
		render.used = frame;
		render.update(gpu, pipes, &data.maps, model, view, state, scale, key);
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

	/// Encodes this canvas's model renders (one pass each: clear, backdrop,
	/// opaque parts, translucent parts, resolve); the first takes `stamp`.
	/// Returns how many passes it began.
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
	/// model's [`MAX_RENDERS`] most recently drawn, textures no model holds
	/// and idle attachments. Runs at the start of every frame.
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
		self.model_textures.retain(|_, t| t.keep());
		self
			.model_targets
			.retain(|t| frame.saturating_sub(t.used) < ATTACHMENT_FRAMES);
	}

	/// Drops every model's GPU data, textures and renders.
	pub(crate) fn drop_models(&mut self) {
		for (_, data) in self.models.drain() {
			for render in data.renders {
				self.images.remove(&render.image);
			}
		}
		self.model_textures.clear();
		self.model_targets.clear();
	}
}

/// Encodes `render` of model `data` into its image `image` with the
/// attachments `target` (clear, backdrop, opaque parts, translucent parts,
/// resolve); the pass takes `stamp`.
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
	if let Some(backdrop) = &render.backdrop {
		rpass.set_pipeline(&pipes.backdrop);
		rpass.set_bind_group(0, &backdrop.bind, &[]);
		rpass.draw(0..3, 0..1);
	}
	// A backdrop-only render binds no (empty) geometry.
	if data.draws.is_empty() {
		return;
	}
	rpass.set_bind_group(0, &render.bind, &[]);
	rpass.set_index_buffer(data.indices.slice(..), wgpu::IndexFormat::Uint32);
	let mut mesh_bound = false;
	// Mirroring node frames swap fronts per vertex: the fragment shader
	// culls then.
	let culled = if render.self_cull {
		Cull::None
	} else if render.mirrored {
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
	fn models_built_from_one_image_share_its_upload_until_the_last_goes() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let image = Arc::new(ImageData {
			width:  1,
			height: 1,
			format: crate::ImageFormat::Rgba8Premul,
			bytes:  vec![255; 4],
		});
		// A rebuilt model: the same image, a new model.
		let build = || {
			let v = |x, y| ModelVertex { position: [x, y, 0.0], ..Default::default() };
			let mut m = ModelMaterial::default();
			*m.map_mut(ModelSlot::Diffuse) = Some(crate::ModelMap::new(0));
			Arc::new(Model::new(
				vec![v(-0.5, -0.5), v(0.5, -0.5), v(0.0, 0.5)],
				vec![0, 1, 2],
				vec![ModelPart { topology: Topology::Triangles, range: 0..3, material: 0 }],
				vec![m],
				vec![Arc::clone(&image)],
			))
		};
		let (first, second) = (build(), build());
		let rect = Rect::new(0.0, 0.0, 16.0, 16.0);
		let studio = Arc::default();
		let plan = |renderer: &mut Renderer, models: &[&Arc<Model>]| {
			let mut scene = Scene::new();
			for model in models {
				scene.model(rect, Radii::ZERO, model, &view(0.0), &studio);
			}
			renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 16, 16, 1.0, Rgba::TRANSPARENT, None);
		};
		plan(&mut renderer, &[&first, &second]);
		let maps: Vec<&Arc<wgpu::TextureView>> =
			renderer.sh.models.values().map(|m| &m.maps[0]).collect();
		assert_eq!(maps.len(), 2);
		assert!(Arc::ptr_eq(maps[0], maps[1]), "one upload for both");
		assert_eq!(renderer.sh.model_textures.len(), 1);
		drop(first);
		plan(&mut renderer, &[&second]);
		assert_eq!(renderer.sh.model_textures.len(), 1, "kept while a model uses it");
		drop(second);
		plan(&mut renderer, &[]);
		assert!(renderer.sh.models.is_empty());
		assert_eq!(renderer.sh.model_textures.len(), 1, "kept a while for a rebuild");
		for _ in 0..TEXTURE_FRAMES {
			plan(&mut renderer, &[]);
		}
		assert!(renderer.sh.model_textures.is_empty(), "released once idle for long");
		let third = build();
		plan(&mut renderer, &[&third]);
		assert_eq!(renderer.sh.model_textures.len(), 1);
		drop(third);
		drop(image);
		plan(&mut renderer, &[]);
		assert!(renderer.sh.model_textures.is_empty(), "released with its image");
	}

	#[test]
	fn bands_drop_unreachable_equal_angles_and_cap_each_range() {
		let c = |v: f32| [v; 3];
		let background = ModelBackground {
			sky_colors: (0..6).map(|i| c(i as f32)).collect(),
			sky_angles: vec![0.5, 0.5, 0.5, 0.5, 1.0],
			ground_colors: (0..3 * MAX_BANDS).map(|i| c(i as f32)).collect(),
			ground_angles: vec![0.25; 3 * MAX_BANDS],
			..ModelBackground::default()
		};
		let mut out = Vec::new();
		let [sky, ground] = bands(&background, &mut out);
		// The run at 0.5 keeps its first (1) and last (4).
		let sky_bands: Vec<[f32; 4]> = out[..sky].to_vec();
		assert_eq!(sky_bands, [[0.0, 0.0, 0.0, 0.0], c4(1.0, 0.5), c4(4.0, 0.5), c4(5.0, 1.0)]);
		assert_eq!(ground, 3, "the nadir band then the run's first and last");
		assert_eq!(out[sky + 1][0], 1.0);
		assert_eq!(out[sky + 2][0], (3 * MAX_BANDS - 1) as f32);
		let rising = ModelBackground {
			sky_colors: (0..3 * MAX_BANDS).map(|i| c(i as f32)).collect(),
			sky_angles: (1..3 * MAX_BANDS).map(|i| i as f32 * 1e-4).collect(),
			..ModelBackground::default()
		};
		out.clear();
		assert_eq!(bands(&rising, &mut out), [MAX_BANDS, 0], "at most the cap uploads");
	}

	/// A band of gray `v` at `angle`.
	fn c4(v: f32, angle: f32) -> [f32; 4] {
		[v, v, v, angle]
	}

	#[test]
	fn a_replaced_model_reuses_its_predecessors_uploads() {
		let gpu = Gpu::new().unwrap();
		let mut renderer = Renderer::new(&gpu);
		let image = Arc::new(ImageData {
			width:  1,
			height: 1,
			format: crate::ImageFormat::Rgba8Premul,
			bytes:  vec![255; 4],
		});
		let build = || {
			let v = |x, y| ModelVertex { position: [x, y, 0.0], ..Default::default() };
			let mut m = ModelMaterial::default();
			*m.map_mut(ModelSlot::Diffuse) = Some(crate::ModelMap::new(0));
			Arc::new(Model::new(
				vec![v(-0.5, -0.5), v(0.5, -0.5), v(0.0, 0.5)],
				vec![0, 1, 2],
				vec![ModelPart { topology: Topology::Triangles, range: 0..3, material: 0 }],
				vec![m],
				vec![Arc::clone(&image)],
			))
		};
		let rect = Rect::new(0.0, 0.0, 16.0, 16.0);
		let studio = Arc::default();
		let plan = |renderer: &mut Renderer, model: &Arc<Model>| {
			let mut scene = Scene::new();
			scene.model(rect, Radii::ZERO, model, &view(0.0), &studio);
			renderer.plan_frame(&gpu, &scene, &mut NoGlyphs, 16, 16, 1.0, Rgba::TRANSPARENT, None);
		};
		let old = build();
		plan(&mut renderer, &old);
		let upload = Arc::clone(&renderer.sh.models.values().next().expect("a model").maps[0]);
		// The old model is gone before its replacement first plans.
		drop(old);
		let new = build();
		plan(&mut renderer, &new);
		assert_eq!(renderer.sh.models.len(), 1);
		let reused = &renderer.sh.models.values().next().expect("a model").maps[0];
		assert!(Arc::ptr_eq(&upload, reused), "the replacement samples the same upload");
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
		let studio = Arc::default();
		scene.model(rect, Radii::ZERO, &model, &view(0.0), &studio);
		plan(&mut renderer, &scene, 1.0);
		let images: Vec<u64> = renderer.sh.images.keys().copied().collect();
		assert_eq!(images.len(), 1);
		assert_eq!(renderer.root.model_passes.len(), 1);
		plan(&mut renderer, &scene, 1.0);
		assert!(renderer.root.model_passes.is_empty(), "unchanged: reused");
		let version = renderer.sh.images[&images[0]].version;
		scene.clear();
		scene.model(rect, Radii::ZERO, &model, &view(1.0), &studio);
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
