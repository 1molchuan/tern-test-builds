//! Shaders, layouts and render pipelines: WGSL translated to MSL with the
//! slots a layout assigns, compiled by the device's Metal compiler.

use std::{collections::BTreeMap, fmt, sync::Arc};

use naga::{
	ShaderStage,
	back::msl::{self, BindSamplerTarget, BindTarget, EntryPointResources},
	proc::{BoundsCheckPolicies, BoundsCheckPolicy},
};
use objc2::{available, rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSString, ns_string};
use objc2_metal::{
	MTLBlendFactor, MTLBlendOperation, MTLCompileOptions, MTLCullMode, MTLDepthStencilState,
	MTLDevice, MTLFunction, MTLLanguageVersion, MTLLibrary, MTLPixelFormat, MTLPrimitiveType,
	MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLVertexDescriptor, MTLVertexFormat,
	MTLVertexStepFunction,
};
use parking_lot::Mutex;
use stencil_hash::HashMap;

use super::{
	Metal,
	device::{Shared, texel},
};
use crate::gpu::{
	shader::Wgsl,
	types::{
		Compare, Cull, DepthState, Entry, EntryKind, Error, Factor, LayoutDesc, PipelineDesc, Step,
		Topology, VertexFormat, VertexLayout,
	},
};

/// Buffers of a stage's argument table: bound buffers take its first
/// slots, vertex buffers its last.
pub(super) const MAX_BUFFERS: u8 = 31;
/// Textures of a stage's argument table (every Metal GPU has 31).
const MAX_TEXTURES: u8 = 31;
/// Samplers of a stage's argument table.
const MAX_SAMPLERS: u8 = 16;

/// The index of the vertex stage in per-stage arrays.
pub(super) const VERTEX: usize = 0;
/// The index of the fragment stage in per-stage arrays.
pub(super) const FRAGMENT: usize = 1;

/// The argument table slot of vertex buffer `slot`.
pub(super) const fn vertex_slot(slot: u32) -> usize {
	MAX_BUFFERS as usize - 1 - slot as usize
}

/// The argument table an entry is bound in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Table {
	Buffer,
	Texture,
	Sampler,
}

/// Where a layout entry is bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placed {
	/// The WGSL binding number.
	pub(super) binding: u32,
	pub(super) table:   Table,
	/// A uniform block bound with a per-bind offset.
	pub(super) dynamic: bool,
	/// Its slot in the vertex and the fragment stage's table, where the
	/// stage reads it.
	pub(super) at:      [Option<u8>; 2],
}

/// The slots of a layout's entries in each stage's argument tables.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Slots {
	/// Per group, its entries' slots, in their order.
	pub(super) groups:  Vec<Box<[Placed]>>,
	/// Per stage, the slot of the buffer holding the sizes of the
	/// runtime-sized arrays it reads, where it reads storage arrays.
	pub(super) sizes:   [Option<u8>; 2],
	/// Per stage, the buffer slots taken (sizes included).
	pub(super) buffers: [u8; 2],
}

impl Slots {
	/// Slots for `groups`, numbered in each stage and table from 0, group
	/// after group, then the sizes buffer.
	fn place(groups: &[&[Entry]]) -> Result<Self, String> {
		let mut next = [[0u8; 3]; 2];
		let mut storage = [false; 2];
		let mut placed = Vec::with_capacity(groups.len());
		for entries in groups {
			let mut group = Vec::with_capacity(entries.len());
			for entry in *entries {
				let (table, dynamic) = match entry.kind {
					EntryKind::Uniform { dynamic, .. } => (Table::Buffer, dynamic),
					EntryKind::Storage => (Table::Buffer, false),
					EntryKind::Texture { .. } => (Table::Texture, false),
					EntryKind::Sampler => (Table::Sampler, false),
				};
				let reads = [entry.stages.vertex(), entry.stages.fragment()];
				let mut at = [None; 2];
				for stage in [VERTEX, FRAGMENT] {
					if reads[stage] {
						at[stage] = Some(next[stage][table as usize]);
						next[stage][table as usize] += 1;
						storage[stage] |= entry.kind == EntryKind::Storage;
					}
				}
				group.push(Placed { binding: entry.binding, table, dynamic, at });
			}
			placed.push(group.into_boxed_slice());
		}
		let mut sizes = [None; 2];
		for stage in [VERTEX, FRAGMENT] {
			if storage[stage] {
				sizes[stage] = Some(next[stage][Table::Buffer as usize]);
				next[stage][Table::Buffer as usize] += 1;
			}
			let [buffers, textures, samplers] = next[stage];
			if buffers > MAX_BUFFERS || textures > MAX_TEXTURES || samplers > MAX_SAMPLERS {
				return Err(format!(
					"{buffers} buffers, {textures} textures and {samplers} samplers in a stage, past \
					 Metal's {MAX_BUFFERS}, {MAX_TEXTURES} and {MAX_SAMPLERS}"
				));
			}
		}
		Ok(Self { groups: placed, sizes, buffers: [next[VERTEX][0], next[FRAGMENT][0]] })
	}

	/// The resources of `stage` as naga's MSL writer binds them.
	fn resources(&self, stage: usize) -> EntryPointResources {
		let mut resources = BTreeMap::new();
		for (group, entries) in self.groups.iter().enumerate() {
			for placed in &**entries {
				let Some(slot) = placed.at[stage] else {
					continue;
				};
				let mut target = BindTarget::default();
				match placed.table {
					Table::Buffer => target.buffer = Some(slot),
					Table::Texture => target.texture = Some(slot),
					Table::Sampler => target.sampler = Some(BindSamplerTarget::Resource(slot)),
				}
				let binding = naga::ResourceBinding { group: group as u32, binding: placed.binding };
				resources.insert(binding, target);
			}
		}
		EntryPointResources { resources, immediates_buffer: None, sizes_buffer: self.sizes[stage] }
	}

	/// The group and entry index of each runtime-sized array `module`
	/// reads, in the order of its sizes buffer (its global variables').
	fn sized(&self, module: &naga::Module) -> Result<Box<[(u8, u8)]>, Error> {
		module
			.global_variables
			.iter()
			.filter(|(_, var)| {
				module.types[var.ty]
					.inner
					.needs_host_buffer_byte_size(&module.types)
			})
			.map(|(_, var)| {
				let binding = var.binding.as_ref()?;
				let group = self.groups.get(binding.group as usize)?;
				let entry = group
					.iter()
					.position(|placed| placed.binding == binding.binding)?;
				Some((binding.group as u8, entry as u8))
			})
			.collect::<Option<_>>()
			.ok_or_else(|| Error::Gpu("a runtime-sized array outside the layout".to_owned()))
	}
}

/// A binding layout. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Layout(Arc<Slots>);

impl Layout {
	/// The layout of `desc`.
	pub(super) fn new(desc: &LayoutDesc<'_>) -> Result<Self, Error> {
		Slots::place(desc.groups)
			.map(|slots| Self(Arc::new(slots)))
			.map_err(|error| Error::Gpu(format!("layout {}: {error}", desc.label)))
	}
}

/// A stage's function, and the group and entry of each runtime-sized array
/// it reads, in the order of its sizes buffer.
type Compiled = (Retained<ProtocolObject<dyn MTLFunction>>, Box<[(u8, u8)]>);

/// A WGSL module and the Metal functions compiled from it so far, by their
/// MSL source. Cloning shares it.
#[derive(Clone)]
pub struct Shader(Arc<Module>);

struct Module {
	label:     Box<str>,
	wgsl:      Wgsl,
	functions: Mutex<HashMap<String, Retained<ProtocolObject<dyn MTLFunction>>>>,
}

impl fmt::Debug for Shader {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_tuple("Shader").field(&self.0.label).finish()
	}
}

impl Shader {
	/// A module from WGSL source, parsed and validated now and translated
	/// per pipeline.
	pub(super) fn new(label: &str, wgsl: &str) -> Result<Self, Error> {
		let wgsl = Wgsl::parse(label, wgsl)?;
		Ok(Self(Arc::new(Module { label: label.into(), wgsl, functions: Mutex::default() })))
	}

	/// The function of `entry` for `stage` with `constants`, its resources
	/// at the slots of `slots`, and the runtime-sized arrays it reads.
	fn function(
		&self,
		shared: &Shared,
		stage: ShaderStage,
		entry: &str,
		constants: &[(&str, f64)],
		slots: &Slots,
	) -> Result<Compiled, Error> {
		let label = &self.0.label;
		let (module, info) = self.0.wgsl.stage(stage, entry, constants)?;
		let index = if stage == ShaderStage::Vertex {
			VERTEX
		} else {
			FRAGMENT
		};
		let options = options(shared.msl, entry, slots.resources(index));
		let pipeline_options = msl::PipelineOptions {
			entry_point: Some((stage, entry.to_owned())),
			..msl::PipelineOptions::default()
		};
		let (source, translated) = msl::write_string(&module, &info, &options, &pipeline_options)
			.map_err(|error| Error::Gpu(format!("shader {label}: `{entry}` to MSL: {error}")))?;
		let name = translated
			.entry_point_names
			.into_iter()
			.next()
			.and_then(Result::ok)
			.ok_or_else(|| Error::Gpu(format!("shader {label}: `{entry}` was not written")))?;
		let sized = slots.sized(&module)?;
		if let Some(function) = self.0.functions.lock().get(&source) {
			return Ok((Retained::clone(function), sized));
		}
		// Compiled outside the lock: pipelines build in parallel.
		let compile = MTLCompileOptions::new();
		compile.setLanguageVersion(shared.msl);
		if available!(macos = 11.0, ios = 13.0) {
			compile.setPreserveInvariance(true);
		}
		let library = shared
			.raw
			.newLibraryWithSource_options_error(&NSString::from_str(&source), Some(&compile))
			.map_err(|error| {
				tracing::debug!(shader = %label, entry, %source, "MSL Metal rejected");
				Error::Gpu(format!("shader {label}: `{entry}`: {}", error.localizedDescription()))
			})?;
		let function = library
			.newFunctionWithName(&NSString::from_str(&name))
			.ok_or_else(|| Error::Gpu(format!("shader {label}: no function `{name}`")))?;
		self
			.0
			.functions
			.lock()
			.insert(source, Retained::clone(&function));
		Ok((function, sized))
	}
}

/// The MSL writer's options for `entry` with `resources`, as wgpu-hal set
/// them: out-of-range indices read the last element (`Restrict`), loops
/// are bounded, integer division is checked.
fn options(
	version: MTLLanguageVersion,
	entry: &str,
	resources: EntryPointResources,
) -> msl::Options {
	let restrict = BoundsCheckPolicy::Restrict;
	msl::Options {
		lang_version: ((version.0 >> 16) as u8, (version.0 & 0xffff) as u8),
		per_entry_point_map: BTreeMap::from([(entry.to_owned(), resources)]),
		inline_samplers: Vec::new(),
		spirv_cross_compatibility: false,
		fake_missing_bindings: false,
		bounds_check_policies: BoundsCheckPolicies {
			index:         restrict,
			buffer:        restrict,
			image_load:    restrict,
			binding_array: BoundsCheckPolicy::Unchecked,
		},
		zero_initialize_workgroup_memory: true,
		force_loop_bounding: true,
		task_dispatch_limits: None,
		mesh_shader_primitive_indices_clamp: true,
		emit_int_div_checks: true,
		ray_query_initialization_tracking: true,
	}
}

/// The newest MSL version `raw`'s compiler accepts, found by compiling an
/// empty kernel with each from the OS's newest down: patched Macs pair a
/// new macOS with an older GPU driver whose compiler rejects the OS's
/// newest ("invalid value 'metal3.2'"), which failed every pipeline. The OS's
/// newest when none compiles, so pipelines report the compiler's own error.
pub(super) fn newest_msl(raw: &ProtocolObject<dyn MTLDevice>) -> MTLLanguageVersion {
	use MTLLanguageVersion as V;
	let ceiling = if available!(macos = 26.0, ios = 26.0) {
		V::Version4_0
	} else if available!(macos = 15.0, ios = 18.0) {
		V::Version3_2
	} else if available!(macos = 14.0, ios = 17.0) {
		V::Version3_1
	} else if available!(macos = 13.0, ios = 16.0) {
		V::Version3_0
	} else if available!(macos = 12.0, ios = 15.0) {
		V::Version2_4
	} else if available!(macos = 11.0, ios = 14.0) {
		V::Version2_3
	} else if available!(macos = 10.15, ios = 13.0) {
		V::Version2_2
	} else {
		V::Version2_1
	};
	let newest_first = [
		V::Version4_0,
		V::Version3_2,
		V::Version3_1,
		V::Version3_0,
		V::Version2_4,
		V::Version2_3,
		V::Version2_2,
		V::Version2_1,
	];
	let options = MTLCompileOptions::new();
	let probe = ns_string!("kernel void probe() {}");
	let accepted = newest_first
		.into_iter()
		.filter(|&version| version <= ceiling)
		.find(|&version| {
			options.setLanguageVersion(version);
			raw.newLibraryWithSource_options_error(probe, Some(&options))
				.is_ok()
		});
	let Some(version) = accepted else {
		return ceiling;
	};
	if version != ceiling {
		tracing::warn!(
			device = %raw.name(),
			rejected = ?(ceiling.0 >> 16, ceiling.0 & 0xffff),
			using = ?(version.0 >> 16, version.0 & 0xffff),
			"the Metal compiler rejects the system's newest MSL"
		);
	}
	version
}

/// A render pipeline and the draw state that comes with it. Cloning
/// shares it.
#[derive(Clone)]
pub struct Pipeline(Arc<Piped>);

/// The slot and the ordered group/entry indices of the runtime-sized arrays
/// read by one stage.
#[derive(PartialEq, Eq)]
pub(super) struct SizedArrays {
	/// The buffer argument that holds the byte lengths.
	pub(super) slot:    u8,
	/// Each array's group and entry index, in shader order.
	pub(super) entries: Box<[(u8, u8)]>,
}

impl SizedArrays {
	fn at(slot: Option<u8>, entries: Box<[(u8, u8)]>) -> Option<Self> {
		let slot = slot?;
		(!entries.is_empty()).then_some(Self { slot, entries })
	}

	/// The groups whose bindings supply the sizes bytes.
	pub(super) fn groups(stages: &[Option<Self>; 2]) -> u8 {
		stages
			.iter()
			.flatten()
			.flat_map(|arrays| arrays.entries.iter())
			.fold(0, |groups, &(group, _)| groups | (1 << group))
	}
}

/// What a pipeline sets on the encoder.
pub(super) struct Piped {
	pub(super) state:        Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
	pub(super) slots:        Arc<Slots>,
	pub(super) primitive:    MTLPrimitiveType,
	pub(super) cull:         MTLCullMode,
	pub(super) depth:        Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
	/// Where each stage reads its runtime-sized array lengths, if any.
	pub(super) sized:        [Option<SizedArrays>; 2],
	/// A bit per group referenced by either stage's sizes buffer.
	pub(super) sized_groups: u8,
}

impl fmt::Debug for Pipeline {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Pipeline")
			.field("primitive", &self.0.primitive)
			.field("slots", &self.0.slots)
			.finish_non_exhaustive()
	}
}

/// The index of `depth`'s state in [`Shared::depth_states`].
pub(super) const fn depth_index(depth: DepthState) -> usize {
	(matches!(depth.compare, Compare::Always) as usize) * 2 + depth.write as usize
}

const fn factor(factor: Factor) -> MTLBlendFactor {
	match factor {
		Factor::Zero => MTLBlendFactor::Zero,
		Factor::One => MTLBlendFactor::One,
		Factor::SrcAlpha => MTLBlendFactor::SourceAlpha,
		Factor::OneMinusSrcAlpha => MTLBlendFactor::OneMinusSourceAlpha,
		Factor::Dst => MTLBlendFactor::DestinationColor,
		Factor::OneMinusDst => MTLBlendFactor::OneMinusDestinationColor,
	}
}

/// The vertex descriptor of `buffers`: slot `n` at the argument table's
/// slot `vertex_slot(n)` ([`vertex_slot`]).
fn vertex_descriptor(buffers: &[VertexLayout<'_>]) -> Retained<MTLVertexDescriptor> {
	let desc = MTLVertexDescriptor::new();
	let (layouts, attributes) = (desc.layouts(), desc.attributes());
	for (slot, buffer) in buffers.iter().enumerate() {
		let index = vertex_slot(slot as u32);
		// SAFETY: `index` is below 31, the table's size; strides and offsets
		// are the pipeline's, which the front keeps within the vertex.
		unsafe {
			let layout = layouts.objectAtIndexedSubscript(index);
			layout.setStride(buffer.stride as usize);
			layout.setStepFunction(match buffer.step {
				Step::Vertex => MTLVertexStepFunction::PerVertex,
				Step::Instance => MTLVertexStepFunction::PerInstance,
			});
			layout.setStepRate(1);
			for attribute in buffer.attributes {
				let raw = attributes.objectAtIndexedSubscript(attribute.location as usize);
				raw.setFormat(match attribute.format {
					VertexFormat::F32x2 => MTLVertexFormat::Float2,
					VertexFormat::F32x3 => MTLVertexFormat::Float3,
					VertexFormat::F32x4 => MTLVertexFormat::Float4,
					VertexFormat::Unorm8x4 => MTLVertexFormat::UChar4Normalized,
					VertexFormat::U32 => MTLVertexFormat::UInt,
				});
				raw.setOffset(attribute.offset as usize);
				raw.setBufferIndex(index);
			}
		}
	}
	desc
}

impl Pipeline {
	/// The pipeline `desc` describes, compiled now.
	pub(super) fn new(shared: &Shared, desc: &PipelineDesc<'_, Metal>) -> Result<Self, Error> {
		let slots = &desc.layout.0;
		let fail = |error: String| Error::Gpu(format!("pipeline {}: {error}", desc.label));
		if usize::from(slots.buffers[VERTEX]) + desc.buffers.len() > usize::from(MAX_BUFFERS) {
			return Err(fail("its bindings and vertex buffers pass 31 buffers".to_owned()));
		}
		let (vertex, vertex_sized) =
			desc
				.shader
				.function(shared, ShaderStage::Vertex, desc.vertex, &[], slots)?;
		let (fragment, fragment_sized) = desc.shader.function(
			shared,
			ShaderStage::Fragment,
			desc.fragment,
			desc.constants,
			slots,
		)?;
		let raw = MTLRenderPipelineDescriptor::new();
		raw.setVertexFunction(Some(&vertex));
		raw.setFragmentFunction(Some(&fragment));
		if !desc.buffers.is_empty() {
			raw.setVertexDescriptor(Some(&vertex_descriptor(desc.buffers)));
		}
		// SAFETY: attachment 0 exists on every device.
		let color = unsafe { raw.colorAttachments().objectAtIndexedSubscript(0) };
		color.setPixelFormat(texel(desc.format));
		if let Some(blend) = desc.blend {
			color.setBlendingEnabled(true);
			color.setSourceRGBBlendFactor(factor(blend.color[0]));
			color.setDestinationRGBBlendFactor(factor(blend.color[1]));
			color.setRgbBlendOperation(MTLBlendOperation::Add);
			color.setSourceAlphaBlendFactor(factor(blend.alpha[0]));
			color.setDestinationAlphaBlendFactor(factor(blend.alpha[1]));
			color.setAlphaBlendOperation(MTLBlendOperation::Add);
		}
		raw.setRasterSampleCount(desc.samples as usize);
		raw.setAlphaToCoverageEnabled(desc.alpha_to_coverage);
		if desc.depth.is_some() {
			raw.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
		}
		if let Some(label) = super::label(desc.label) {
			raw.setLabel(Some(&label));
		}
		let state = match &shared.archive {
			Some(archive) => archive.build(&shared.raw, &raw),
			None => shared.raw.newRenderPipelineStateWithDescriptor_error(&raw),
		}
		.map_err(|error| fail(error.localizedDescription().to_string()))?;
		let sized = [
			SizedArrays::at(slots.sizes[VERTEX], vertex_sized),
			SizedArrays::at(slots.sizes[FRAGMENT], fragment_sized),
		];
		Ok(Self(Arc::new(Piped {
			state,
			slots: Arc::clone(slots),
			primitive: match desc.topology {
				Topology::Triangles => MTLPrimitiveType::Triangle,
				Topology::TriangleStrip => MTLPrimitiveType::TriangleStrip,
				Topology::Lines => MTLPrimitiveType::Line,
			},
			cull: match desc.cull {
				Cull::None => MTLCullMode::None,
				Cull::Front => MTLCullMode::Front,
				Cull::Back => MTLCullMode::Back,
			},
			depth: desc
				.depth
				.map(|depth| Retained::clone(&shared.depth_states[depth_index(depth)])),
			sized_groups: SizedArrays::groups(&sized),
			sized,
		})))
	}

	/// What it sets on the encoder.
	pub(super) fn piped(&self) -> &Piped {
		&self.0
	}

	/// Whether `other` is the same pipeline.
	pub(super) fn same(&self, other: &Self) -> bool {
		Arc::ptr_eq(&self.0, &other.0)
	}
}

#[cfg(test)]
mod tests {
	use naga::ShaderStage;

	use super::{FRAGMENT, MAX_BUFFERS, Placed, Slots, Table, VERTEX, vertex_slot};
	use crate::gpu::{
		shader::Wgsl,
		types::{Entry, EntryKind, Stages},
	};

	const fn entry(binding: u32, stages: Stages, kind: EntryKind) -> Entry {
		Entry { binding, stages, kind }
	}

	const UNIFORM: EntryKind = EntryKind::Uniform { size: 16, dynamic: true };
	const TEXTURE: EntryKind = EntryKind::Texture { array: false, filterable: true };

	#[test]
	fn each_stage_numbers_its_own_tables_group_after_group() {
		let main = [
			entry(0, Stages::Both, UNIFORM),
			entry(1, Stages::Vertex, EntryKind::Storage),
			entry(2, Stages::Fragment, EntryKind::Storage),
		];
		let texture =
			[entry(0, Stages::Fragment, TEXTURE), entry(1, Stages::Fragment, EntryKind::Sampler)];
		let slots = Slots::place(&[&main, &texture, &[entry(3, Stages::Both, TEXTURE)]]).unwrap();
		let at = |group: usize, entry: usize| slots.groups[group][entry].at;
		assert_eq!(at(0, 0), [Some(0), Some(0)]);
		assert_eq!(at(0, 1), [Some(1), None]);
		assert_eq!(at(0, 2), [None, Some(1)]);
		assert_eq!(at(1, 0), [None, Some(0)]);
		assert_eq!(at(1, 1), [None, Some(0)]);
		assert_eq!(at(2, 0), [Some(0), Some(1)]);
		assert_eq!(slots.groups[0][0], Placed {
			binding: 0,
			table:   Table::Buffer,
			dynamic: true,
			at:      [Some(0), Some(0)],
		});
		// The sizes buffer follows each stage's own buffers.
		assert_eq!(slots.sizes, [Some(2), Some(2)]);
		assert_eq!(slots.buffers, [3, 3]);
	}

	#[test]
	fn a_stage_without_storage_arrays_has_no_sizes_buffer() {
		let slots = Slots::place(&[&[
			entry(0, Stages::Both, UNIFORM),
			entry(1, Stages::Fragment, EntryKind::Storage),
		]])
		.unwrap();
		assert_eq!(slots.sizes, [None, Some(2)]);
		assert_eq!(slots.buffers[VERTEX], 1);
	}

	#[test]
	fn vertex_buffers_take_the_last_slots_and_tables_have_limits() {
		assert_eq!(vertex_slot(0), 30);
		assert_eq!(vertex_slot(7), 23);
		let many: Vec<Entry> = (0..u32::from(MAX_BUFFERS))
			.map(|n| entry(n, Stages::Vertex, UNIFORM))
			.collect();
		assert!(Slots::place(&[&many]).is_ok(), "31 buffers fit");
		let mut storage = many;
		storage[0].kind = EntryKind::Storage;
		assert!(Slots::place(&[&storage]).is_err(), "with the sizes buffer they do not");
	}

	#[test]
	fn sizes_follow_the_modules_runtime_arrays_in_declaration_order() {
		let wgsl = Wgsl::parse(
			"test",
			"
			struct Fixed { a: vec4f }
			@group(0) @binding(4) var<storage, read> late: array<u32>;
			@group(0) @binding(1) var<uniform> fixed: Fixed;
			@group(1) @binding(0) var<storage, read> early: array<vec4f>;
			@fragment fn fs() -> @location(0) vec4f {
				return early[0] + vec4f(f32(late[0])) + fixed.a;
			}
			",
		)
		.unwrap();
		let slots = Slots::place(&[
			&[
				entry(1, Stages::Fragment, EntryKind::Uniform { size: 16, dynamic: false }),
				entry(4, Stages::Fragment, EntryKind::Storage),
			],
			&[entry(0, Stages::Fragment, EntryKind::Storage)],
		])
		.unwrap();
		let (module, _) = wgsl.stage(ShaderStage::Fragment, "fs", &[]).unwrap();
		assert_eq!(&*slots.sized(&module).unwrap(), &[(0, 1), (1, 0)]);
		let resources = slots.resources(FRAGMENT);
		assert_eq!(resources.sizes_buffer, Some(3));
		let late = naga::ResourceBinding { group: 0, binding: 4 };
		assert_eq!(resources.resources[&late].buffer, Some(1));
	}
}
