//! The model shaders translate to GLSL as wgpu's GL backend compiles them:
//! GLSL ES 3.2 (EGL, Linux without a Vulkan driver) and desktop GLSL 4.30
//! (WGL, Windows without a Direct3D 12 or Vulkan driver), as gfx's own
//! shaders do (`stencil-gfx`'s `gles` test).

use naga::{
	back::{glsl, pipeline_constants},
	front::wgsl,
	proc::BoundsCheckPolicies,
	valid::{Capabilities, ValidationFlags, Validator},
};

#[test]
fn every_entry_point_translates_to_glsl() {
	let modules = [
		("model", include_str!("../src/shaders/model.wgsl")),
		("background", include_str!("../src/shaders/background.wgsl")),
	];
	let versions =
		[glsl::Version::Embedded { version: 320, is_webgl: false }, glsl::Version::Desktop(430)];
	let mut failures = Vec::new();
	for ((name, src), version) in modules
		.iter()
		.flat_map(|module| versions.map(|version| (module, version)))
	{
		let options = glsl::Options { version, ..Default::default() };
		let module =
			wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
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
				failures.push(format!("{name} ({version:?}) {}: {e}", ep.name));
			}
		}
	}
	assert!(failures.is_empty(), "{failures:#?}");
}
