//! Shaders, layouts and pipelines: WGSL through naga's HLSL writer
//! ([`hlsl`](super::hlsl)) and FXC ([`fxc`](super::fxc)), and the fixed
//! function state of a draw.

use std::sync::Arc;

use naga::{ShaderStage, back::hlsl::Options};
use windows::{
	Win32::Graphics::{
		Direct3D::{
			D3D_PRIMITIVE_TOPOLOGY, D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
			D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
		},
		Direct3D11::{
			D3D11_BLEND, D3D11_BLEND_DESC, D3D11_BLEND_DEST_ALPHA, D3D11_BLEND_DEST_COLOR,
			D3D11_BLEND_INV_DEST_ALPHA, D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_ALPHA,
			D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_ZERO,
			D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_ALWAYS, D3D11_COMPARISON_LESS,
			D3D11_CULL_BACK, D3D11_CULL_FRONT, D3D11_CULL_MODE, D3D11_CULL_NONE,
			D3D11_DEPTH_STENCIL_DESC, D3D11_DEPTH_STENCILOP_DESC, D3D11_DEPTH_WRITE_MASK_ALL,
			D3D11_DEPTH_WRITE_MASK_ZERO, D3D11_FILL_SOLID, D3D11_INPUT_ELEMENT_DESC,
			D3D11_INPUT_PER_INSTANCE_DATA, D3D11_INPUT_PER_VERTEX_DATA, D3D11_RASTERIZER_DESC,
			D3D11_RENDER_TARGET_BLEND_DESC, D3D11_STENCIL_OP_KEEP, ID3D11BlendState,
			ID3D11ClassLinkage, ID3D11DepthStencilState, ID3D11InputLayout, ID3D11PixelShader,
			ID3D11RasterizerState, ID3D11VertexShader,
		},
		Dxgi::Common::{
			DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT,
			DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32_SINT, DXGI_FORMAT_R32G32B32_FLOAT,
			DXGI_FORMAT_R32G32B32A32_FLOAT,
		},
	},
	core::s,
};

use super::{
	Direct3D11,
	device::Shared,
	fxc,
	hlsl::{self, Class, Hlsl, Registers},
	resources::label,
};
use crate::gpu::{
	shader::Wgsl,
	types::{
		Blend, Compare, Cull, Entry, EntryKind, Error, Factor, LayoutDesc, MAX_VERTEX_BUFFERS,
		PipelineDesc, Step, Topology, VertexFormat,
	},
};

/// The vertex slot of the buffer of 0, 1, 2, … read per vertex
/// (`vertex_index`); the next slot reads it per instance
/// (`instance_index`). Both follow the renderer's own slots.
pub(super) const IOTA_SLOT: u32 = MAX_VERTEX_BUFFERS as u32;

/// A WGSL module, translated as pipelines use it. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Shader(pub(super) Arc<ShaderInner>);

/// What a [`Shader`] holds.
#[derive(Debug)]
pub(super) struct ShaderInner {
	pub label: String,
	pub wgsl:  Wgsl,
}

/// A module of `source`, parsed and validated.
pub(super) fn shader(label: &str, source: &str) -> Result<Shader, Error> {
	let wgsl = Wgsl::parse(label, source)?;
	Ok(Shader(Arc::new(ShaderInner { label: label.to_owned(), wgsl })))
}

/// The bindings of pipelines: their registers. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Layout(pub(super) Arc<LayoutInner>);

/// What a [`Layout`] holds.
#[derive(Debug)]
pub(super) struct LayoutInner {
	pub registers: Registers,
	/// naga's options for its pipelines' stages.
	pub options:   Options,
	/// Each group's entries.
	pub groups:    Vec<Vec<Entry>>,
}

/// The register file `kind` binds in.
const fn class(kind: EntryKind) -> Class {
	match kind {
		EntryKind::Uniform { .. } => Class::Constant,
		EntryKind::Storage | EntryKind::Texture { .. } => Class::Resource,
		EntryKind::Sampler => Class::Sampler,
	}
}

/// A layout of `desc`.
pub(super) fn layout(desc: &LayoutDesc<'_>) -> Result<Layout, Error> {
	let groups: Vec<Vec<Entry>> = desc.groups.iter().map(|group| group.to_vec()).collect();
	let classes: Vec<Vec<(u32, Class)>> = groups
		.iter()
		.map(|group| {
			group
				.iter()
				.map(|entry| (entry.binding, class(entry.kind)))
				.collect()
		})
		.collect();
	let registers =
		Registers::new(&classes).map_err(|e| Error::Gpu(format!("layout {}: {e}", desc.label)))?;
	let options = registers.options();
	Ok(Layout(Arc::new(LayoutInner { registers, options, groups })))
}

/// A render pipeline. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Pipeline(pub(super) Arc<PipelineInner>);

/// What a [`Pipeline`] holds.
#[derive(Debug)]
pub(super) struct PipelineInner {
	pub vertex:         ID3D11VertexShader,
	pub pixel:          ID3D11PixelShader,
	/// `None` when the vertex stage has no inputs.
	pub input:          Option<ID3D11InputLayout>,
	pub topology:       D3D_PRIMITIVE_TOPOLOGY,
	pub rasterizer:     ID3D11RasterizerState,
	pub blend:          ID3D11BlendState,
	pub depth:          ID3D11DepthStencilState,
	pub layout:         Layout,
	/// Bytes per element of each vertex slot.
	pub strides:        [u32; MAX_VERTEX_BUFFERS],
	/// The vertex stage reads `vertex_index`.
	pub vertex_index:   bool,
	/// The vertex stage reads `instance_index`.
	pub instance_index: bool,
}

/// Both stages of a pipeline, compiled.
struct Stages {
	/// The vertex stage's HLSL: which index inputs it reads.
	vs:      Hlsl,
	/// The vertex stage's DXBC.
	vs_code: Arc<[u8]>,
	/// The pixel stage's DXBC.
	ps_code: Arc<[u8]>,
}

/// Both stages of `desc`.
fn stages(desc: &PipelineDesc<'_, Direct3D11>) -> Result<Stages, Error> {
	let shader = &desc.shader.0;
	let options = &desc.layout.0.options;
	let fail =
		|entry: &str, e: String| Error::Gpu(format!("shader {} `{entry}`: {e}", shader.label));
	let (vertex, vertex_info) = shader.wgsl.stage(ShaderStage::Vertex, desc.vertex, &[])?;
	let (fragment, fragment_info) =
		shader
			.wgsl
			.stage(ShaderStage::Fragment, desc.fragment, desc.constants)?;
	let vs = hlsl::translate(
		&vertex,
		&vertex_info,
		ShaderStage::Vertex,
		desc.vertex,
		Some((&*fragment, desc.fragment)),
		options,
	)
	.map_err(|e| fail(desc.vertex, e))?;
	let ps = hlsl::translate(
		&fragment,
		&fragment_info,
		ShaderStage::Fragment,
		desc.fragment,
		None,
		options,
	)
	.map_err(|e| fail(desc.fragment, e))?;
	let vs_code =
		fxc::bytecode(&vs, hlsl::profile(ShaderStage::Vertex)).map_err(|e| fail(desc.vertex, e))?;
	let ps_code = fxc::bytecode(&ps, hlsl::profile(ShaderStage::Fragment))
		.map_err(|e| fail(desc.fragment, e))?;
	Ok(Stages { vs, vs_code, ps_code })
}

/// The format of a vertex attribute.
const fn vertex_format(format: VertexFormat) -> DXGI_FORMAT {
	match format {
		VertexFormat::F32 => DXGI_FORMAT_R32_FLOAT,
		VertexFormat::F32x2 => DXGI_FORMAT_R32G32_FLOAT,
		VertexFormat::F32x3 => DXGI_FORMAT_R32G32B32_FLOAT,
		VertexFormat::F32x4 => DXGI_FORMAT_R32G32B32A32_FLOAT,
		VertexFormat::Unorm8x4 => DXGI_FORMAT_R8G8B8A8_UNORM,
		VertexFormat::U32 => DXGI_FORMAT_R32_UINT,
		VertexFormat::I32x2 => DXGI_FORMAT_R32G32_SINT,
	}
}

/// The input elements of `desc`'s vertex slots, then the index inputs
/// `vs` reads from the buffer of 0, 1, 2, … ([`IOTA_SLOT`]).
fn input_elements(desc: &PipelineDesc<'_, Direct3D11>, vs: &Hlsl) -> Vec<D3D11_INPUT_ELEMENT_DESC> {
	let element = |location, format, slot, instance: bool, offset| D3D11_INPUT_ELEMENT_DESC {
		// naga's semantic for `@location(n)` vertex inputs: `LOC<n>`.
		SemanticName:         s!("LOC"),
		SemanticIndex:        location,
		Format:               format,
		InputSlot:            slot,
		AlignedByteOffset:    offset,
		InputSlotClass:       if instance {
			D3D11_INPUT_PER_INSTANCE_DATA
		} else {
			D3D11_INPUT_PER_VERTEX_DATA
		},
		InstanceDataStepRate: u32::from(instance),
	};
	let mut elements = Vec::new();
	for (slot, buffer) in desc.buffers.iter().enumerate() {
		for attribute in buffer.attributes {
			elements.push(element(
				attribute.location,
				vertex_format(attribute.format),
				slot as u32,
				buffer.step == Step::Instance,
				attribute.offset,
			));
		}
	}
	if let Some(location) = vs.vertex_index {
		elements.push(element(location, DXGI_FORMAT_R32_UINT, IOTA_SLOT, false, 0));
	}
	if let Some(location) = vs.instance_index {
		elements.push(element(location, DXGI_FORMAT_R32_UINT, IOTA_SLOT + 1, true, 0));
	}
	elements
}

/// The factor of `factor` for the color channels, or for alpha, which
/// Direct3D reads `*_ALPHA` factors for.
const fn factor(factor: Factor, alpha: bool) -> D3D11_BLEND {
	match factor {
		Factor::Zero => D3D11_BLEND_ZERO,
		Factor::One => D3D11_BLEND_ONE,
		Factor::SrcAlpha => D3D11_BLEND_SRC_ALPHA,
		Factor::OneMinusSrcAlpha => D3D11_BLEND_INV_SRC_ALPHA,
		Factor::Dst if alpha => D3D11_BLEND_DEST_ALPHA,
		Factor::Dst => D3D11_BLEND_DEST_COLOR,
		Factor::OneMinusDst if alpha => D3D11_BLEND_INV_DEST_ALPHA,
		Factor::OneMinusDst => D3D11_BLEND_INV_DEST_COLOR,
	}
}

/// The blend state of `blend` (`None`: replace) for the one color target.
fn blend_desc(blend: Option<Blend>, alpha_to_coverage: bool) -> D3D11_BLEND_DESC {
	let mut desc = D3D11_BLEND_DESC {
		AlphaToCoverageEnable:  alpha_to_coverage.into(),
		IndependentBlendEnable: false.into(),
		RenderTarget:           [D3D11_RENDER_TARGET_BLEND_DESC::default(); 8],
	};
	let enable = blend.is_some();
	let blend = blend.unwrap_or(Blend::both([Factor::One, Factor::Zero]));
	desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
		BlendEnable:           enable.into(),
		SrcBlend:              factor(blend.color[0], false),
		DestBlend:             factor(blend.color[1], false),
		BlendOp:               D3D11_BLEND_OP_ADD,
		SrcBlendAlpha:         factor(blend.alpha[0], true),
		DestBlendAlpha:        factor(blend.alpha[1], true),
		BlendOpAlpha:          D3D11_BLEND_OP_ADD,
		RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
	};
	desc
}

/// The culling of `cull`.
const fn cull_mode(cull: Cull) -> D3D11_CULL_MODE {
	match cull {
		Cull::None => D3D11_CULL_NONE,
		Cull::Front => D3D11_CULL_FRONT,
		Cull::Back => D3D11_CULL_BACK,
	}
}

/// The topology of `topology`.
const fn topology(topology: Topology) -> D3D_PRIMITIVE_TOPOLOGY {
	match topology {
		Topology::Triangles => D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
		Topology::TriangleStrip => D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
		Topology::Lines => D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
	}
}

/// The fixed-function states of `desc`: rasterizer (counterclockwise front
/// faces, scissored, depth clipped), blend and depth.
fn states(
	shared: &Shared,
	desc: &PipelineDesc<'_, Direct3D11>,
) -> Result<(ID3D11RasterizerState, ID3D11BlendState, ID3D11DepthStencilState), Error> {
	let what = format!("pipeline {}", desc.label);
	let rasterizer_desc = D3D11_RASTERIZER_DESC {
		FillMode:              D3D11_FILL_SOLID,
		CullMode:              cull_mode(desc.cull),
		FrontCounterClockwise: true.into(),
		DepthBias:             0,
		DepthBiasClamp:        0.0,
		SlopeScaledDepthBias:  0.0,
		DepthClipEnable:       true.into(),
		ScissorEnable:         true.into(),
		MultisampleEnable:     (desc.samples > 1).into(),
		AntialiasedLineEnable: false.into(),
	};
	let keep = D3D11_DEPTH_STENCILOP_DESC {
		StencilFailOp:      D3D11_STENCIL_OP_KEEP,
		StencilDepthFailOp: D3D11_STENCIL_OP_KEEP,
		StencilPassOp:      D3D11_STENCIL_OP_KEEP,
		StencilFunc:        D3D11_COMPARISON_ALWAYS,
	};
	let depth_desc = D3D11_DEPTH_STENCIL_DESC {
		DepthEnable:      desc.depth.is_some().into(),
		DepthWriteMask:   if desc.depth.is_some_and(|depth| depth.write) {
			D3D11_DEPTH_WRITE_MASK_ALL
		} else {
			D3D11_DEPTH_WRITE_MASK_ZERO
		},
		DepthFunc:        match desc.depth {
			Some(depth) if depth.compare == Compare::Less => D3D11_COMPARISON_LESS,
			_ => D3D11_COMPARISON_ALWAYS,
		},
		StencilEnable:    false.into(),
		StencilReadMask:  0xff,
		StencilWriteMask: 0xff,
		FrontFace:        keep,
		BackFace:         keep,
	};
	let blend_desc = blend_desc(desc.blend, desc.alpha_to_coverage);
	let (mut rasterizer, mut blend, mut depth) = (None, None, None);
	// SAFETY: complete descriptions and valid out slots; the runtime hands
	// out one object per distinct description.
	let made = unsafe {
		shared
			.device
			.CreateRasterizerState(&rasterizer_desc, Some(&mut rasterizer))
			.and_then(|()| {
				shared
					.device
					.CreateBlendState(&blend_desc, Some(&mut blend))
			})
			.and_then(|()| {
				shared
					.device
					.CreateDepthStencilState(&depth_desc, Some(&mut depth))
			})
	};
	made.map_err(|e| shared.error(&what, &e))?;
	match (rasterizer, blend, depth) {
		(Some(rasterizer), Some(blend), Some(depth)) => Ok((rasterizer, blend, depth)),
		_ => Err(Error::Gpu(format!("{what}: the driver made no state"))),
	}
}

/// A pipeline of `desc`, compiled before it returns.
pub(super) fn pipeline(
	shared: &Shared,
	desc: &PipelineDesc<'_, Direct3D11>,
) -> Result<Pipeline, Error> {
	shared.live()?;
	let what = format!("pipeline {}", desc.label);
	let Stages { vs, vs_code, ps_code } = stages(desc)?;
	let (mut vertex, mut pixel, mut input) = (None, None, None);
	// SAFETY: FXC's bytecode for the vertex and pixel stages; no class
	// linkage.
	let made = unsafe {
		shared
			.device
			.CreateVertexShader(&vs_code, None::<&ID3D11ClassLinkage>, Some(&mut vertex))
			.and_then(|()| {
				shared
					.device
					.CreatePixelShader(&ps_code, None::<&ID3D11ClassLinkage>, Some(&mut pixel))
			})
	};
	made.map_err(|e| shared.error(&what, &e))?;
	let (Some(vertex), Some(pixel)) = (vertex, pixel) else {
		return Err(Error::Gpu(format!("{what}: the driver made no shader")));
	};
	let elements = input_elements(desc, &vs);
	let input = if elements.is_empty() {
		None
	} else {
		// SAFETY: the elements' semantic names are static strings; the
		// bytecode is the vertex stage's, whose signature they match.
		let result = unsafe {
			shared
				.device
				.CreateInputLayout(&elements, &vs_code, Some(&mut input))
		};
		Some(shared.made(&what, result, input)?)
	};
	let (rasterizer, blend, depth) = states(shared, desc)?;
	label(&vertex, desc.label);
	label(&pixel, desc.label);
	let mut strides = [0; MAX_VERTEX_BUFFERS];
	for (stride, buffer) in strides.iter_mut().zip(desc.buffers) {
		*stride = buffer.stride;
	}
	Ok(Pipeline(Arc::new(PipelineInner {
		vertex,
		pixel,
		input,
		topology: topology(desc.topology),
		rasterizer,
		blend,
		depth,
		layout: desc.layout.clone(),
		strides,
		vertex_index: vs.vertex_index.is_some(),
		instance_index: vs.instance_index.is_some(),
	})))
}

#[cfg(test)]
mod tests {
	use super::{blend_desc, factor};
	use crate::gpu::types::{Blend, Factor};

	#[test]
	fn destination_factors_read_alpha_for_the_alpha_channel() {
		assert_eq!(factor(Factor::Dst, false).0, 9); // D3D11_BLEND_DEST_COLOR
		assert_eq!(factor(Factor::Dst, true).0, 7); // D3D11_BLEND_DEST_ALPHA
		assert_eq!(factor(Factor::OneMinusDst, true).0, 8); // D3D11_BLEND_INV_DEST_ALPHA
		let over = blend_desc(Some(Blend::OVER), false).RenderTarget[0];
		assert_eq!((over.SrcBlend.0, over.DestBlend.0), (2, 6)); // ONE, INV_SRC_ALPHA
		// No blending replaces: one times the source, zero times the target.
		let replace = blend_desc(None, false).RenderTarget[0];
		assert_eq!((replace.SrcBlend.0, replace.DestBlend.0), (2, 1));
	}
}
