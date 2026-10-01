//! Every pipeline's shaders translate to GLSL ES 3.2, as wgpu's GL backend
//! (Linux without a Vulkan driver) compiles them: GLSL pairs each texture
//! with one sampler and has no `noperspective`, so WGSL valid on Metal,
//! DX12 and Vulkan can still fail pipeline creation there.

use naga::{
	back::glsl,
	front::wgsl,
	proc::BoundsCheckPolicies,
	valid::{Capabilities, ValidationFlags, Validator},
};

const COMMON: &str = include_str!("../src/shaders/common.wgsl");

#[test]
fn every_entry_point_translates_to_glsl_es() {
	let modules = [
		("prim", format!("{COMMON}\n{}", include_str!("../src/shaders/prim.wgsl"))),
		("composite", format!("{COMMON}\n{}", include_str!("../src/shaders/composite.wgsl"))),
		("filter", include_str!("../src/shaders/filter.wgsl").to_owned()),
	];
	let options = glsl::Options {
		version: glsl::Version::Embedded { version: 320, is_webgl: false },
		..Default::default()
	};
	let mut failures = Vec::new();
	for (name, src) in modules {
		// Both interpolations the renderer substitutes: single-sample and MSAA.
		for sampling in ["center", "sample"] {
			let src = src.replace("SAMPLING", sampling);
			let module =
				wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&src)));
			let info = Validator::new(ValidationFlags::all(), Capabilities::all())
				.validate(&module)
				.unwrap_or_else(|e| panic!("{name}: {e:?}"));
			for ep in &module.entry_points {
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
					failures.push(format!("{name} ({sampling}) {}: {e}", ep.name));
				}
			}
		}
	}
	assert!(failures.is_empty(), "{failures:#?}");
}
