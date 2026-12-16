//! WGSL to GLSL as the OpenGL backend compiles it: the dialect of the
//! context, the binding points of the pipeline's layout, each texture
//! paired with the sampler it is read through.
//!
//! Pure naga and std, with nothing of the backend or the system, so the
//! `gles` tests include this file (`#[path]`) and prove on any host that
//! every pipeline's shaders translate.

use std::borrow::Cow;

use naga::{
	Binding, Interpolation, Module, ResourceBinding, ShaderStage,
	back::glsl::{self, BindingMap, Version, WriterFlags},
	proc::{BoundsCheckPolicies, BoundsCheckPolicy},
	valid::ModuleInfo,
};

/// The GL namespace a resource is bound in: GL numbers uniform blocks,
/// storage blocks, texture units and samplers apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
	/// A uniform block (`glBindBufferRange(GL_UNIFORM_BUFFER, ...)`).
	Uniform,
	/// A shader storage block (`GL_SHADER_STORAGE_BUFFER`).
	Storage,
	/// A texture unit.
	Texture,
	/// A sampler, applied to the texture units it is read through.
	Sampler,
}

/// How many [`Class`]es there are.
pub const CLASSES: usize = 4;

impl Class {
	/// Its position among the [`CLASSES`].
	#[must_use]
	pub const fn index(self) -> usize {
		match self {
			Self::Uniform => 0,
			Self::Storage => 1,
			Self::Texture => 2,
			Self::Sampler => 3,
		}
	}
}

/// Binding points of a pipeline layout: the groups' entries numbered from 0
/// in each [`Class`], group after group, entry after entry (as wgpu's GL
/// backend numbered them).
#[derive(Clone, Debug, Default)]
pub struct Slots {
	/// The next free point of each class.
	next: [u8; CLASSES],
	map:  BindingMap,
}

impl Slots {
	/// The first point of each class the next group's entries take: what
	/// `@group(g)`'s `n`-th entry of a class adds its `n` to.
	#[must_use]
	pub const fn base(&self) -> [u8; CLASSES] {
		self.next
	}

	/// Gives `@group(group) @binding(binding)` the next point of `class`.
	pub fn add(&mut self, group: u32, binding: u32, class: Class) -> u8 {
		let slot = self.next[class.index()];
		self.next[class.index()] = slot.saturating_add(1);
		self.map.insert(ResourceBinding { group, binding }, slot);
		slot
	}

	/// The points given, for the writer.
	#[must_use]
	pub fn into_map(self) -> BindingMap {
		self.map
	}
}

/// The GLSL a context compiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dialect {
	/// OpenGL ES (`#version 3x0 es`) rather than desktop GLSL.
	pub es:              bool,
	/// GLSL ES 3.20 rather than 3.10 (`sample` interpolation is core).
	pub es32:            bool,
	/// Desktop GLSL 4.50 rather than 4.30: a GL 4.5 context. The writer
	/// translates every vector `select` to `mix(reject, accept, condition)`,
	/// which picks integer and boolean vectors only from GLSL 4.50 (and
	/// GLSL ES 3.10) on; GLSL 4.30 picks floats alone, so an integer select
	/// does not compile there.
	pub glsl450:         bool,
	/// `EXT_shader_integer_mix`: GLSL 4.30's `mix` picks integer and
	/// boolean vectors too, as GLSL 4.50's does.
	pub integer_mix:     bool,
	/// `ARB_shader_draw_parameters`: `instance_index` is
	/// `gl_BaseInstanceARB + gl_InstanceID` and draws pass their first
	/// instance. Without it the first instance is a uniform
	/// ([`Stage::first_instance`]).
	pub draw_parameters: bool,
}

impl Dialect {
	/// Desktop GLSL 4.50 or 4.30 (GL 4.3 is the first with the storage
	/// blocks the renderer reads), GLSL ES 3.20 or 3.10.
	#[must_use]
	pub const fn version(self) -> Version {
		match (self.es, self.es32, self.glsl450) {
			(false, _, true) => Version::Desktop(450),
			(false, _, false) => Version::Desktop(430),
			(true, true, _) => Version::new_gles(320),
			(true, false, _) => Version::new_gles(310),
		}
	}

	/// Whether its source enables `EXT_shader_integer_mix`: GLSL 4.30
	/// where the context offers it.
	#[must_use]
	pub const fn enables_integer_mix(self) -> bool {
		!self.es && !self.glsl450 && self.integer_mix
	}

	/// Whether `@interpolate(_, sample)` translates: per-sample shading,
	/// which multisampled pipelines need.
	#[must_use]
	pub const fn per_sample(self) -> bool {
		!self.es || self.es32
	}
}

/// One stage's GLSL and what binding it needs beyond the layout's points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
	/// The source, `#version` first.
	pub source:         String,
	/// The textures it samples and the sampler each is read through, as
	/// WGSL names them; textures it only loads have none.
	pub pairs:          Vec<(ResourceBinding, Option<ResourceBinding>)>,
	/// Whether its `instance_index` adds the uniform
	/// [`glsl::FIRST_INSTANCE_BINDING`], the draw's first instance.
	pub first_instance: bool,
}

/// Translates entry point `entry` of `stage` from `module` (already cut down
/// to it, overrides resolved) into `dialect`, resources at `bindings`.
///
/// What the conventions ask of every backend: clip space flipped and its
/// depth stretched to GL's -1..1 (`ADJUST_COORDINATE_SPACE`; the backend
/// winds front faces clockwise and flips at present to match), texel loads
/// outside their texture reading zero where GLSL can check (desktop's
/// `textureQueryLevels`). GLSL ES has no
/// `noperspective`: `linear` inputs interpolate with perspective there,
/// which differs only where `w` is not 1.
///
/// # Errors
/// The writer's message when the module does not translate.
pub fn translate(
	module: &Module,
	info: &ModuleInfo,
	stage: ShaderStage,
	entry: &str,
	dialect: Dialect,
	bindings: &BindingMap,
) -> Result<Stage, String> {
	let module = if dialect.es {
		without_linear(module)
	} else {
		Cow::Borrowed(module)
	};
	let mut flags = WriterFlags::ADJUST_COORDINATE_SPACE;
	flags.set(WriterFlags::DRAW_PARAMETERS, dialect.draw_parameters);
	let options = glsl::Options {
		version: dialect.version(),
		writer_flags: flags,
		binding_map: bindings.clone(),
		zero_initialize_workgroup_memory: false,
	};
	let pipeline = glsl::PipelineOptions {
		shader_stage: stage,
		entry_point:  entry.to_owned(),
		multiview:    None,
	};
	// The GLSL writer applies only the texel-load policy (array and buffer
	// indices are written as they are; the backend's robust context keeps
	// buffer reads inside their buffers). A texel load outside its texture
	// reads zero, as on every other backend (Vulkan's robust image access,
	// wgpu's GL backend): the renderer's filters read past their source's
	// edges and expect nothing there. Checking needs the image's level
	// count, which only desktop GLSL can ask for; GLSL ES leaves it to the
	// robust context.
	let policies = BoundsCheckPolicies {
		index:         BoundsCheckPolicy::Unchecked,
		buffer:        BoundsCheckPolicy::Unchecked,
		image_load:    if dialect.es {
			BoundsCheckPolicy::Unchecked
		} else {
			BoundsCheckPolicy::ReadZeroSkipWrite
		},
		binding_array: BoundsCheckPolicy::Unchecked,
	};
	let mut source = String::new();
	let reflection = glsl::Writer::new(&mut source, &module, info, &options, &pipeline, policies)
		.and_then(|mut writer| writer.write())
		.map_err(|e| format!("{stage:?} entry point `{entry}`: {e}"))?;
	if dialect.enables_integer_mix() {
		// Extensions follow the `#version` line, the writer's first.
		let at = source.find('\n').map_or(source.len(), |end| end + 1);
		source.insert_str(at, "#extension GL_EXT_shader_integer_mix : require\n");
	}
	let binding =
		|handle: naga::Handle<naga::GlobalVariable>| module.global_variables[handle].binding;
	let mut pairs: Vec<_> = reflection
		.texture_mapping
		.values()
		.filter_map(|mapping| Some((binding(mapping.texture)?, mapping.sampler.and_then(binding))))
		.collect();
	pairs.sort_unstable_by_key(|(texture, _)| (texture.group, texture.binding));
	let first_instance = stage == ShaderStage::Vertex
		&& !dialect.draw_parameters
		&& source.contains(glsl::FIRST_INSTANCE_BINDING);
	Ok(Stage { source, pairs, first_instance })
}

/// `module` with its `linear` inputs and outputs `perspective`: GLSL ES
/// has no `noperspective`. Borrowed when it has none.
fn without_linear(module: &Module) -> Cow<'_, Module> {
	let linear = |binding: &Option<Binding>| {
		matches!(binding, Some(Binding::Location { interpolation: Some(Interpolation::Linear), .. }))
	};
	let in_types = module.types.iter().any(|(_, ty)| match &ty.inner {
		naga::TypeInner::Struct { members, .. } => members.iter().any(|m| linear(&m.binding)),
		_ => false,
	});
	let in_entries = module.entry_points.iter().any(|ep| {
		ep.function.arguments.iter().any(|a| linear(&a.binding))
			|| ep
				.function
				.result
				.as_ref()
				.is_some_and(|r| linear(&r.binding))
	});
	if !in_types && !in_entries {
		return Cow::Borrowed(module);
	}
	let mut owned = module.clone();
	let perspective = |binding: &mut Option<Binding>| {
		if let Some(Binding::Location { interpolation, .. }) = binding
			&& *interpolation == Some(Interpolation::Linear)
		{
			*interpolation = Some(Interpolation::Perspective);
		}
	};
	// Struct members cannot be reached mutably through the arena's
	// iterator; rebuilding the arena keeps every handle, as WGSL names
	// every struct and so no two become equal.
	let mut types = naga::UniqueArena::new();
	for (_, ty) in owned.types.iter() {
		let mut ty = ty.clone();
		if let naga::TypeInner::Struct { members, .. } = &mut ty.inner {
			for member in members {
				perspective(&mut member.binding);
			}
		}
		types.insert(ty, naga::Span::UNDEFINED);
	}
	if types.len() != owned.types.len() {
		return Cow::Borrowed(module);
	}
	owned.types = types;
	for ep in &mut owned.entry_points {
		for argument in &mut ep.function.arguments {
			perspective(&mut argument.binding);
		}
		if let Some(result) = &mut ep.function.result {
			perspective(&mut result.binding);
		}
	}
	Cow::Owned(owned)
}

#[cfg(test)]
mod tests {
	use naga::{
		ShaderStage,
		back::pipeline_constants,
		front::wgsl,
		valid::{Capabilities, ValidationFlags, Validator},
	};

	use super::{Class, Dialect, Slots, translate};

	const SOURCE: &str = "
		struct Out {
			@builtin(position) position: vec4f,
			@location(0) @interpolate(linear) uv: vec2f,
		}
		@group(0) @binding(0) var<uniform> scale: vec4f;
		@group(0) @binding(1) var lin: sampler;
		@group(1) @binding(0) var tex: texture_2d<f32>;
		@vertex fn vs(@builtin(instance_index) i: u32) -> Out {
			return Out(vec4f(f32(i)) * scale, vec2f(0.5));
		}
		@fragment fn fs(input: Out) -> @location(0) vec4f {
			return textureSample(tex, lin, input.uv) * scale;
		}
	";

	/// The GLSL of `entry` in `dialect`, with what it pairs.
	fn glsl(stage: ShaderStage, entry: &str, dialect: Dialect) -> super::Stage {
		let module = wgsl::parse_str(SOURCE).unwrap();
		let info = Validator::new(ValidationFlags::all(), Capabilities::default())
			.validate(&module)
			.unwrap();
		let (module, info) = pipeline_constants::process_overrides(
			&module,
			&info,
			Some((stage, entry)),
			&Default::default(),
		)
		.unwrap();
		let mut slots = Slots::default();
		slots.add(0, 0, Class::Uniform);
		slots.add(0, 1, Class::Sampler);
		slots.add(1, 0, Class::Texture);
		translate(&module, &info, stage, entry, dialect, &slots.into_map()).unwrap()
	}

	#[test]
	fn textures_pair_with_their_samplers_at_the_layouts_points() {
		let es = Dialect {
			es:              true,
			es32:            true,
			glsl450:         false,
			integer_mix:     false,
			draw_parameters: false,
		};
		let fragment = glsl(ShaderStage::Fragment, "fs", es);
		let rb = |group, binding| naga::ResourceBinding { group, binding };
		assert_eq!(fragment.pairs, [(rb(1, 0), Some(rb(0, 1)))]);
		assert!(fragment.source.starts_with("#version 320 es"));
		assert!(fragment.source.contains("binding = 0"));
		// GLSL ES has no `noperspective`.
		assert!(!fragment.source.contains("noperspective"));
		let desktop = Dialect {
			es:              false,
			es32:            false,
			glsl450:         false,
			integer_mix:     false,
			draw_parameters: false,
		};
		assert!(
			glsl(ShaderStage::Fragment, "fs", desktop)
				.source
				.contains("noperspective")
		);
	}

	#[test]
	fn the_first_instance_is_a_uniform_without_draw_parameters() {
		let plain = Dialect {
			es:              true,
			es32:            false,
			glsl450:         false,
			integer_mix:     false,
			draw_parameters: false,
		};
		assert!(glsl(ShaderStage::Vertex, "vs", plain).first_instance);
		let drawn = Dialect {
			es:              false,
			es32:            false,
			glsl450:         false,
			integer_mix:     false,
			draw_parameters: true,
		};
		let vertex = glsl(ShaderStage::Vertex, "vs", drawn);
		assert!(!vertex.first_instance);
		assert!(vertex.source.contains("gl_BaseInstance"));
	}
}
