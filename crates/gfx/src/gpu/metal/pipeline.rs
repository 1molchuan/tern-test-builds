//! Shaders, layouts and render pipelines: WGSL translated to MSL with the
//! slots a layout assigns, compiled by the device's Metal compiler.

use std::{
	collections::{BTreeMap, hash_map},
	fmt,
	sync::{Arc, OnceLock},
};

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
use smallvec::SmallVec;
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Table {
	Buffer,
	Texture,
	Sampler,
}

/// Where a layout entry is bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
	/// Hash of the structural fields, computed once for shader cache lookups.
	fingerprint:        u64,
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
		let buffers = [next[VERTEX][0], next[FRAGMENT][0]];
		let fingerprint = stencil_hash::hash((&placed, sizes, buffers));
		Ok(Self { groups: placed, sizes, buffers, fingerprint })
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
	fn sized(&self, stage: usize, module: &naga::Module) -> Result<Option<SizedArrays>, Error> {
		let entries = module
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
			.collect::<Option<SmallVec<[(u8, u8); MAX_BUFFERS as usize]>>>()
			.ok_or_else(|| {
				Error::Gpu(
					stencil_i18n::tr!("error.a_runtime_sized_array_outside_the_layout").into_owned(),
				)
			})?;
		Ok(self.sizes[stage]
			.filter(|_| !entries.is_empty())
			.map(|slot| SizedArrays { slot, entries: entries.as_slice().into() }))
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
			.map_err(|error| {
				Error::Gpu(stencil_i18n::tr!("error.layout", detail = desc.label, error = error))
			})
	}
}

/// A stage's function, and the group and entry of each runtime-sized array
/// it reads, in the order of its sizes buffer.
type Compiled = (Retained<ProtocolObject<dyn MTLFunction>>, Option<SizedArrays>);
type Flight = OnceLock<Result<Compiled, Error>>;
type ConstantKey = (Box<str>, u64);

/// A borrowed specialization key. Like `Wgsl::stage`, use the last value for
/// each name. Strictly sorted inputs need no duplicate search.
#[derive(Clone, Copy)]
struct Constants<'a> {
	values: &'a [(&'a str, f64)],
	sorted: bool,
}

impl<'a> Constants<'a> {
	fn new(values: &'a [(&'a str, f64)]) -> Self {
		Self { values, sorted: values.windows(2).all(|pair| pair[0].0 < pair[1].0) }
	}

	fn effective(self) -> impl Iterator<Item = (&'a str, u64)> {
		self
			.values
			.iter()
			.enumerate()
			.filter_map(move |(i, &(name, value))| {
				(self.sorted || !self.values[i + 1..].iter().any(|&(later, _)| later == name))
					.then_some((name, value.to_bits()))
			})
	}

	fn fingerprint(self) -> u64 {
		// Only bucket selection; `matches` still compares the full names and
		// bits.
		self
			.effective()
			.fold(0, |hash, constant| hash ^ stencil_hash::hash(constant))
	}

	fn matches(self, cached: &[ConstantKey]) -> bool {
		if self.sorted {
			return self
				.effective()
				.eq(cached.iter().map(|(name, bits)| (name.as_ref(), *bits)));
		}
		self.effective().try_fold(0, |count, (name, bits)| {
			let index = cached
				.binary_search_by(|(key, _)| key.as_ref().cmp(name))
				.ok()?;
			(cached[index].1 == bits).then_some(count + 1)
		}) == Some(cached.len())
	}

	fn owned(self) -> Box<[ConstantKey]> {
		let mut values: Box<[_]> = self
			.effective()
			.map(|(name, bits)| (Box::<str>::from(name), bits))
			.collect();
		if !self.sorted {
			values.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
		}
		values
	}
}

/// Indexed by the device's registry ID, MSL version, stage and a content hash.
/// Lookups check equality inside the bucket without allocating an owned key.
type Functions = HashMap<(u64, MTLLanguageVersion, ShaderStage, u64), SmallVec<[Cached; 1]>>;

struct Cached {
	entry:     Box<str>,
	slots:     Arc<Slots>,
	constants: Box<[ConstantKey]>,
	flight:    Arc<Flight>,
}

/// A WGSL module and its compiled Metal specializations. Cloning shares them.
#[derive(Clone)]
pub struct Shader(Arc<Module>);

struct Module {
	label:     Box<str>,
	wgsl:      Wgsl,
	functions: Mutex<Functions>,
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
		raw: &ProtocolObject<dyn MTLDevice>,
		version: MTLLanguageVersion,
		stage: ShaderStage,
		entry: &str,
		constants: &[(&str, f64)],
		slots: &Arc<Slots>,
	) -> Result<Compiled, Error> {
		let constants = Constants::new(constants);
		let fingerprint = stencil_hash::hash((entry, slots.fingerprint, constants.fingerprint()));
		let key = (raw.registryID(), version, stage, fingerprint);
		let flight = {
			let mut functions = self.0.functions.lock();
			let bucket = functions.entry(key).or_default();
			if let Some(cached) = bucket.iter().find(|cached| {
				cached.entry.as_ref() == entry
					&& (Arc::ptr_eq(&cached.slots, slots) || cached.slots.as_ref() == slots.as_ref())
					&& constants.matches(&cached.constants)
			}) {
				if let Some(Ok(compiled)) = cached.flight.get() {
					return Ok(compiled.clone());
				}
				Arc::clone(&cached.flight)
			} else {
				let flight = Arc::new(Flight::new());
				bucket.push(Cached {
					entry:     entry.into(),
					slots:     Arc::clone(slots),
					constants: constants.owned(),
					flight:    Arc::clone(&flight),
				});
				flight
			}
		};
		flight
			.get_or_init(|| {
				let result = self.compile(raw, version, stage, entry, constants.values, slots);
				if result.is_err() {
					// Waiters see this attempt's diagnostic, but later calls may
					// retry.
					if let hash_map::Entry::Occupied(mut bucket) = self.0.functions.lock().entry(key) {
						bucket
							.get_mut()
							.retain(|cached| !Arc::ptr_eq(&cached.flight, &flight));
						if bucket.get().is_empty() {
							bucket.remove();
						}
					}
				}
				result
			})
			.clone()
	}

	/// Prepare and compile a cache miss outside the cache lock.
	fn compile(
		&self,
		raw: &ProtocolObject<dyn MTLDevice>,
		version: MTLLanguageVersion,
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
		let options = options(version, entry, slots.resources(index));
		let pipeline_options = msl::PipelineOptions {
			entry_point: Some((stage, entry.to_owned())),
			..msl::PipelineOptions::default()
		};
		let (source, translated) = msl::write_string(&module, &info, &options, &pipeline_options)
			.map_err(|error| {
				Error::Gpu(stencil_i18n::tr!(
					"error.shader_to_msl",
					label = label.as_ref(),
					entry = entry,
					error = error.to_string(),
				))
			})?;
		let name = translated
			.entry_point_names
			.into_iter()
			.next()
			.and_then(Result::ok)
			.ok_or_else(|| {
				Error::Gpu(stencil_i18n::tr!(
					"error.shader_was_not_written",
					label = label.as_ref(),
					entry = entry
				))
			})?;
		let sized = slots.sized(index, &module)?;
		let compile = MTLCompileOptions::new();
		compile.setLanguageVersion(version);
		if available!(macos = 11.0, ios = 13.0) {
			compile.setPreserveInvariance(true);
		}
		let library = raw
			.newLibraryWithSource_options_error(&NSString::from_str(&source), Some(&compile))
			.map_err(|error| {
				tracing::debug!(shader = %label, entry, %source, "MSL Metal rejected");
				Error::Gpu(stencil_i18n::tr!(
					"error.shader_2",
					label = label.to_string(),
					entry = entry.to_string(),
					detail_3 = error.localizedDescription().to_string()
				))
			})?;
		let function = library
			.newFunctionWithName(&NSString::from_str(&name))
			.ok_or_else(|| {
				Error::Gpu(stencil_i18n::tr!(
					"error.shader_no_function",
					label = label.to_string(),
					name = name.clone()
				))
			})?;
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
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SizedArrays {
	/// The buffer argument that holds the byte lengths.
	pub(super) slot:    u8,
	/// Each array's group and entry index, in shader order.
	pub(super) entries: Arc<[(u8, u8)]>,
}

impl SizedArrays {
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
		Factor::OneMinusSrc => MTLBlendFactor::OneMinusSourceColor,
		Factor::OneMinusDstAlpha => MTLBlendFactor::OneMinusDestinationAlpha,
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
					VertexFormat::F32 => MTLVertexFormat::Float,
					VertexFormat::F32x2 => MTLVertexFormat::Float2,
					VertexFormat::F32x3 => MTLVertexFormat::Float3,
					VertexFormat::F32x4 => MTLVertexFormat::Float4,
					VertexFormat::Unorm8x4 => MTLVertexFormat::UChar4Normalized,
					VertexFormat::U32 => MTLVertexFormat::UInt,
					VertexFormat::I32x2 => MTLVertexFormat::Int2,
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
		let fail = |error: String| {
			Error::Gpu(stencil_i18n::tr!(
				"error.pipeline",
				detail = desc.label.to_string(),
				error = error
			))
		};
		if usize::from(slots.buffers[VERTEX]) + desc.buffers.len() > usize::from(MAX_BUFFERS) {
			return Err(fail("its bindings and vertex buffers pass 31 buffers".to_owned()));
		}
		let (vertex, vertex_sized) = desc.shader.function(
			&shared.raw,
			shared.msl,
			ShaderStage::Vertex,
			desc.vertex,
			&[],
			slots,
		)?;
		let (fragment, fragment_sized) = desc.shader.function(
			&shared.raw,
			shared.msl,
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
		let sized = [vertex_sized, fragment_sized];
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
	use std::sync::{Arc, Barrier};

	use naga::ShaderStage;
	use objc2::rc::{Retained, autoreleasepool};
	use objc2_metal::{MTLCreateSystemDefaultDevice, MTLLanguageVersion};
	use stencil_thread::{Builder, Qos};

	use super::{
		Constants, FRAGMENT, MAX_BUFFERS, Placed, Shader, Slots, Table, VERTEX, newest_msl,
		vertex_slot,
	};
	use crate::gpu::{
		shader::Wgsl,
		types::{Entry, EntryKind, Error, Stages},
	};

	const fn entry(binding: u32, stages: Stages, kind: EntryKind) -> Entry {
		Entry { binding, stages, kind }
	}

	const UNIFORM: EntryKind = EntryKind::Uniform { size: 16, dynamic: true };
	const TEXTURE: EntryKind = EntryKind::Texture { array: false, filterable: true };

	#[test]
	fn specialization_keys_use_last_values_and_exact_bits() {
		let canonical = Constants::new(&[("a", -0.0), ("b", 1.0)]);
		let repeated = Constants::new(&[("a", 0.0), ("b", 1.0), ("a", -0.0)]);
		let owned = canonical.owned();
		assert_eq!(canonical.fingerprint(), repeated.fingerprint());
		assert!(repeated.matches(&owned));
		assert!(canonical.matches(&repeated.owned()));

		assert!(!Constants::new(&[("a", 0.0), ("b", 1.0)]).matches(&owned));
		assert!(!Constants::new(&[("b", 1.0), ("b", 1.0)]).matches(&owned));
		assert!(!Constants::new(&[("a", -0.0), ("b", 1.0), ("c", 1.0)]).matches(&owned));
	}

	#[test]
	fn simultaneous_specializations_share_the_metal_function_and_sizes() {
		autoreleasepool(|_| {
			let raw = MTLCreateSystemDefaultDevice().expect("a Metal device");
			let version = newest_msl(&raw);
			let shader = Shader::new(
				"test",
				"
				override BIAS: f32 = 0.0;
				override GAIN: f32 = 1.0;
				@group(0) @binding(4) var<storage, read> values: array<vec4f>;
				@fragment fn fs() -> @location(0) vec4f {
					return values[0u] * GAIN + vec4f(BIAS);
				}
				",
			)
			.unwrap();
			let entries = [entry(4, Stages::Fragment, EntryKind::Storage)];
			let slots = Arc::new(Slots::place(&[&entries]).unwrap());
			let equivalent_slots = Arc::new(Slots::place(&[&entries]).unwrap());

			for _ in 0..2 {
				let failed =
					shader.function(&raw, version, ShaderStage::Fragment, "missing", &[], &slots);
				assert_eq!(
					failed.err(),
					Some(Error::Gpu("shader has no Fragment entry point `missing`".to_owned()))
				);
				assert!(shader.0.functions.lock().is_empty());
			}

			let ready = Barrier::new(2);
			let (first, concurrent) = std::thread::scope(|scope| {
				let worker = Builder::new("metal-cache-test", Qos::User)
					.spawn_scoped(scope, || {
						autoreleasepool(|_| {
							ready.wait();
							shader.function(
								&raw,
								version,
								ShaderStage::Fragment,
								"fs",
								&[("GAIN", 1.0), ("BIAS", 0.0), ("GAIN", 2.0)],
								&equivalent_slots,
							)
						})
					})
					.unwrap();
				ready.wait();
				let first = shader.function(
					&raw,
					version,
					ShaderStage::Fragment,
					"fs",
					&[("BIAS", 0.0), ("GAIN", 2.0)],
					&slots,
				);
				(first.unwrap(), worker.join().unwrap().unwrap())
			});
			assert_eq!(Retained::as_ptr(&first.0), Retained::as_ptr(&concurrent.0));
			let sized = first.1.unwrap();
			assert_eq!(sized.slot, 1);
			assert_eq!(&*sized.entries, &[(0, 0)]);
			assert!(Arc::ptr_eq(&sized.entries, &concurrent.1.unwrap().entries));

			if version > MTLLanguageVersion::Version2_1 {
				let older = shader
					.function(
						&raw,
						MTLLanguageVersion::Version2_1,
						ShaderStage::Fragment,
						"fs",
						&[("BIAS", 0.0), ("GAIN", 2.0)],
						&slots,
					)
					.unwrap();
				assert!(!Arc::ptr_eq(&sized.entries, &older.1.unwrap().entries));
			}
		});
	}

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
		let sized = slots.sized(FRAGMENT, &module).unwrap().unwrap();
		assert_eq!(&*sized.entries, &[(0, 1), (1, 0)]);
		let resources = slots.resources(FRAGMENT);
		assert_eq!(resources.sizes_buffer, Some(3));
		let late = naga::ResourceBinding { group: 0, binding: 4 };
		assert_eq!(resources.resources[&late].buffer, Some(1));
	}
}
