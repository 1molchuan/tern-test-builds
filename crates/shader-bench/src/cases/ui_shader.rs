//! packages/ui eclipse shader: the field, particle and grade draws of
//! `Stencil::render`, with the pipelines, bindings and scene uniform built as
//! packages/ui/crate/src/lib.rs does (default palette, frame 600).

use std::f32::consts::TAU;

use stencil_color::PremulRgba;
use stencil_gfx::{
	Gpu,
	gpu::{
		self, Bind, Blend, Cull, Entry, EntryKind, Factor, Format, LayoutDesc, Load, PassDesc,
		PipelineDesc, Stages, TextureDesc, Topology, Uses,
	},
};

use crate::harness::{Case, Frame, RawFrame, Stamps, read_texture, uniform_buffer};

const SHADER: &str = include_str!("../../../../packages/ui/crate/src/shader.wgsl");
const MAX_PARTICLES: f32 = 30_000.0;
const DESIGN_AREA: f32 = 1920.0 * 1080.0;
const PALETTE: [[f32; 3]; 5] = [
	[56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0],
	[192.0 / 255.0, 132.0 / 255.0, 252.0 / 255.0],
	[70.0 / 255.0, 15.0 / 255.0, 85.0 / 255.0],
	[250.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0],
	[9.0 / 255.0, 9.0 / 255.0, 11.0 / 255.0],
];

#[derive(Clone, Copy)]
struct Draws {
	field:     bool,
	particles: bool,
	grade:     bool,
}

const ALL: Draws = Draws { field: true, particles: true, grade: true };

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::raw("ui_shader.frame", |gpu| Eclipse::boxed(gpu, [2560, 1600], ALL)),
		Case::raw("ui_shader.frame_4k", |gpu| Eclipse::boxed(gpu, [3840, 2160], ALL)),
		Case::raw("ui_shader.field", |gpu| {
			Eclipse::boxed(gpu, [3840, 2160], Draws {
				field:     true,
				particles: false,
				grade:     false,
			})
		}),
		Case::raw("ui_shader.particles", |gpu| {
			Eclipse::boxed(gpu, [3840, 2160], Draws {
				field:     false,
				particles: true,
				grade:     false,
			})
		}),
		Case::raw("ui_shader.grade", |gpu| {
			Eclipse::boxed(gpu, [3840, 2160], Draws {
				field:     false,
				particles: false,
				grade:     true,
			})
		}),
	]
}

struct Eclipse {
	target:    gpu::Texture,
	bindings:  gpu::Bindings,
	field:     gpu::Pipeline,
	particle:  gpu::Pipeline,
	grade:     gpu::Pipeline,
	particles: u32,
	draws:     Draws,
}

/// Straight-alpha source over destination, as the web build blends.
const ALPHA: Blend = Blend {
	color: [Factor::SrcAlpha, Factor::OneMinusSrcAlpha],
	alpha: [Factor::One, Factor::OneMinusSrcAlpha],
};

impl Eclipse {
	fn boxed(gpu: &Gpu, size: [u32; 2], draws: Draws) -> Box<dyn RawFrame> {
		let device = &gpu.device;
		let format = Format::Bgra8;
		let target = device.texture(&TextureDesc::new(
			"ui eclipse",
			format,
			size,
			Uses::TARGET | Uses::COPY_SRC,
		));
		let (data, particles) = scene(size[0] as f32, size[1] as f32, 600.0);
		let block = std::mem::size_of_val(&data) as u64;
		let buffer = uniform_buffer(gpu, "ui eclipse scene", bytemuck::cast_slice(&data));
		let layout = device.layout(&LayoutDesc {
			label:  "ui eclipse",
			groups: &[&[Entry {
				binding: 0,
				stages:  Stages::Both,
				kind:    EntryKind::Uniform { size: block, dynamic: false },
			}]],
		});
		let bindings = device.bindings(&layout, 0, &[Bind::buffer(&buffer, 0, block)]);
		let shader = device.shader("ui eclipse", &stencil_gfx::patch_wgsl(SHADER));
		let pipeline = |vertex, fragment, topology, blend| {
			device.pipeline(&PipelineDesc {
				label: "ui eclipse",
				layout: &layout,
				shader: &shader,
				vertex,
				fragment,
				constants: &[],
				buffers: &[],
				topology,
				cull: Cull::None,
				format,
				blend,
				depth: None,
				samples: 1,
				alpha_to_coverage: false,
			})
		};
		let field = pipeline("fullscreen_vertex", "field_fragment", Topology::Triangles, None);
		let particle =
			pipeline("particle_vertex", "particle_fragment", Topology::TriangleStrip, Some(ALPHA));
		let grade = pipeline("fullscreen_vertex", "grade_fragment", Topology::Triangles, Some(ALPHA));
		Box::new(Self { target, bindings, field, particle, grade, particles, draws })
	}
}

impl RawFrame for Eclipse {
	fn encode(&mut self, _: &Gpu, commands: &mut gpu::Commands, stamps: &Stamps) {
		let mut pass = commands.pass(&PassDesc {
			stamp: stamps.only(),
			..PassDesc::new("ui eclipse", &self.target, Load::Clear(PremulRgba([0.0, 0.0, 0.0, 1.0])))
		});
		pass.bind(0, &self.bindings, &[]);
		if self.draws.field {
			pass.pipeline(&self.field);
			pass.draw(0..3, 0..1);
		}
		if self.draws.particles {
			pass.pipeline(&self.particle);
			pass.draw(0..4, 0..self.particles);
		}
		if self.draws.grade {
			pass.pipeline(&self.grade);
			pass.draw(0..3, 0..1);
		}
	}

	fn readback(&mut self, gpu: &Gpu) -> Frame {
		read_texture(gpu, &self.target)
	}
}

/// lib.rs `write_scene`: the 36-float uniform and the live particle count.
fn scene(width: f32, height: f32, time_frames: f32) -> ([f32; 36], u32) {
	let scale = ((width * height) / DESIGN_AREA).sqrt().clamp(0.5, 2.0);
	let legacy_cx = -724.0 * scale + (width - 1920.0 * scale) * 0.4;
	let legacy_cy = 2000.0 * scale;
	let legacy_r = 2500.0 * scale;
	let legacy_top_x = legacy_cx + (legacy_r * legacy_r - legacy_cy * legacy_cy).sqrt();
	let edge_dx = width - legacy_cx;
	let legacy_right_y = if legacy_r > edge_dx {
		legacy_cy - (legacy_r * legacy_r - edge_dx * edge_dx).sqrt()
	} else {
		f32::INFINITY
	};
	let (p1x, p1y) = (legacy_top_x.min(width * 0.405), 0.0);
	let (p2x, p2y) = (width, legacy_right_y.min(height * 0.585));
	let (dx, dy) = (p2x - p1x, p2y - p1y);
	let chord = (dx * dx + dy * dy).sqrt();
	let sagitta = chord * 0.062;
	let radius = chord * chord / (8.0 * sagitta) + sagitta * 0.5;
	let center_x = f32::midpoint(p1x, p2x) - dy / chord * (radius - sagitta);
	let center_y = f32::midpoint(p1y, p2y) + dx / chord * (radius - sagitta);
	let dust_depth = 500.0 * scale;
	let (theta_min, theta_max) = visible_arc(width, height, center_x, center_y);
	let glimmer_k = TAU * 2.2 / (theta_max - theta_min);
	let particles =
		(0.10 * 0.25 * (theta_max - theta_min) * (radius - dust_depth * 0.5) * dust_depth * 0.25)
			.round()
			.min(MAX_PARTICLES);
	let head = [
		width,
		height,
		center_x,
		center_y,
		radius,
		scale,
		time_frames,
		0.0,
		theta_min,
		theta_max,
		glimmer_k,
		dust_depth,
		particles,
		0.0,
		0.0,
		0.0,
	];
	let mut data = [0.0_f32; 36];
	data[..16].copy_from_slice(&head);
	for (slot, color) in PALETTE.iter().enumerate() {
		data[16 + slot * 4..19 + slot * 4].copy_from_slice(color);
	}
	(data, particles as u32)
}

fn visible_arc(width: f32, height: f32, center_x: f32, center_y: f32) -> (f32, f32) {
	let mut theta_min = f32::INFINITY;
	let mut theta_max = f32::NEG_INFINITY;
	for step in 0..=32 {
		let ratio = step as f32 / 32.0;
		for (x, y) in [
			(width * ratio, 0.0),
			(width * ratio, height),
			(0.0, height * ratio),
			(width, height * ratio),
		] {
			let theta = (y - center_y).atan2(x - center_x);
			theta_min = theta_min.min(theta);
			theta_max = theta_max.max(theta);
		}
	}
	(theta_min - 0.04, theta_max + 0.04)
}
