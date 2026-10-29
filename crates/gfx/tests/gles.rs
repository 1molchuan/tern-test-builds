//! Every pipeline's shaders translate to GLSL as wgpu's GL backend compiles
//! them: GLSL ES 3.2 (EGL, Linux without a Vulkan driver) and desktop GLSL
//! 4.30 (WGL, Windows without a Direct3D 12 or Vulkan driver; GL 4.3 is the
//! first with the storage buffers the renderer reads). GLSL pairs each
//! texture with one sampler and ES has no `noperspective`, so WGSL valid on
//! Metal, DX12 and Vulkan can still fail pipeline creation there.

use naga::{
	back::{glsl, pipeline_constants},
	front::wgsl,
	proc::BoundsCheckPolicies,
	valid::{Capabilities, ValidationFlags, Validator},
};

/// The loop caps every 2D module starts with, as the renderer declares them.
#[path = "../src/limits.rs"]
mod limits;

const SHAPES: &str = concat!(
	include_str!("../src/shaders/shape_math.wgsl"),
	"\n",
	include_str!("../src/shaders/shape_data.wgsl"),
	"\n",
);
const COMMON: &str = include_str!("../src/shaders/common.wgsl");
/// The primitive shader with its built-in paints, as the renderer builds it.
const PRIM: &str = concat!(
	include_str!("../src/shaders/prim.wgsl"),
	"\n",
	include_str!("../src/shaders/prim_paint.wgsl"),
);
/// The built-in filter shader, as the renderer builds it.
const FILTER: &str = concat!(
	include_str!("../src/shaders/filter_common.wgsl"),
	"\n",
	include_str!("../src/shaders/filter.wgsl"),
);

/// The fragment stages `renderer.rs` specializes (its `pathless` pipelines)
/// read both overrides they are given: Safari before WebKit 315653@main
/// (iPadOS 26) fails a pipeline handed a constant its stage doesn't use
/// ("Fragment library could not be created"), a black web client.
#[test]
fn specialized_fragment_stages_read_both_overrides() {
	let caps = limits::wgsl();
	let modules = [
		(
			"prim",
			format!("{caps}{SHAPES}{COMMON}\n{PRIM}"),
			&["fs_prim", "fs_text", "fs_rect", "fs_fill", "fs_shadow"][..],
		),
		(
			"composite",
			format!("{caps}{SHAPES}{COMMON}\n{}", include_str!("../src/shaders/composite.wgsl")),
			&["fs_comp_flat"][..],
		),
	];
	for (name, src, fragments) in &modules {
		let src = src.replace("SAMPLING", "center");
		let module =
			wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&src)));
		for fs in *fragments {
			let mut single = module.clone();
			single
				.entry_points
				.retain(|ep| ep.stage == naga::ShaderStage::Fragment && ep.name == *fs);
			assert_eq!(single.entry_points.len(), 1, "{name} has no fragment stage {fs}");
			naga::compact::compact(&mut single, naga::compact::KeepUnused::No);
			let read: Vec<&str> = single
				.overrides
				.iter()
				.filter_map(|(_, o)| o.name.as_deref())
				.collect();
			for constant in ["RETAINED_PATHS", "SHAPE_CLIPS"] {
				assert!(
					read.contains(&constant),
					"{name} {fs} doesn't read {constant} (reads {read:?})"
				);
			}
		}
	}
}

#[test]
fn every_entry_point_translates_to_glsl() {
	let caps = limits::wgsl();
	let modules = [
		("prim", format!("{caps}{SHAPES}{COMMON}\n{PRIM}")),
		(
			"composite",
			format!("{caps}{SHAPES}{COMMON}\n{}", include_str!("../src/shaders/composite.wgsl")),
		),
		("filter", format!("{caps}{SHAPES}{FILTER}")),
		(
			"custom filter",
			format!(
				"{}\n{}\n{}",
				include_str!("../src/shaders/filter_common.wgsl"),
				"fn filter_main(q: vec2i, pos: vec4f) -> vec4f { return textureLoad(src, q, 0); }",
				include_str!("../src/shaders/filter_custom.wgsl"),
			),
		),
		("turbulence", include_str!("../src/shaders/turbulence.wgsl").to_owned()),
	];
	let versions =
		[glsl::Version::Embedded { version: 320, is_webgl: false }, glsl::Version::Desktop(430)];
	let mut failures = Vec::new();
	for ((name, src), version) in modules
		.iter()
		.flat_map(|module| versions.map(|version| (module, version)))
	{
		let options = glsl::Options { version, ..Default::default() };
		// Both interpolations the renderer substitutes: single-sample and MSAA.
		for sampling in ["center", "sample"] {
			let src = src.replace("SAMPLING", sampling);
			let module =
				wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&src)));
			let info = Validator::new(ValidationFlags::all(), Capabilities::all())
				.validate(&module)
				.unwrap_or_else(|e| panic!("{name}: {e:?}"));
			for ep in &module.entry_points {
				// Compacted to the entry point, as wgpu's GL backend does.
				let (module, info) = pipeline_constants::process_overrides(
					&module,
					&info,
					Some((ep.stage, &ep.name)),
					&Default::default(),
				)
				.unwrap_or_else(|e| panic!("{name} {}: {e}", ep.name));
				let pipeline = glsl::PipelineOptions {
					shader_stage: ep.stage,
					entry_point:  ep.name.clone(),
					multiview:    None,
				};
				let mut out = String::new();
				let written = glsl::Writer::new(
					&mut out,
					&module,
					&info,
					&options,
					&pipeline,
					BoundsCheckPolicies::default(),
				)
				.and_then(|mut writer| writer.write().map(drop));
				if let Err(e) = written {
					failures.push(format!("{name} ({sampling}, {version:?}) {}: {e}", ep.name));
				}
			}
		}
	}
	assert!(failures.is_empty(), "{failures:#?}");
}
