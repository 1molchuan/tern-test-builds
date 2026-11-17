//! Cases for model.wgsl: grids of smooth UV spheres filling a 2560x1600
//! viewport through `ModelNode::draw`, one case per material family.

use std::sync::Arc;

use glam::{
	Vec3,
	camera::rh::{proj::directx::perspective, view::look_at_mat4},
};
use stencil_color::{Rgba, Rgba8};
use stencil_gfx::{ImageData, ImageFormat, Radii, Rect, Scene};
use stencil_model::{
	Model, ModelMap, ModelMaterial, ModelNode, ModelPart, ModelPbr, ModelSlot, ModelVertex,
	ModelView, Topology,
};

use crate::harness::Case;

const SIZE: [u32; 2] = [2560, 1600];

/// A UV sphere of `rings` x `segs` quads at `c`, radius `r`, appended.
fn sphere(v: &mut Vec<ModelVertex>, ix: &mut Vec<u32>, c: Vec3, r: f32, rings: u32, segs: u32) {
	let start = v.len() as u32;
	for i in 0..=rings {
		let th = std::f32::consts::PI * i as f32 / rings as f32;
		for j in 0..=segs {
			let ph = std::f32::consts::TAU * j as f32 / segs as f32;
			let n = Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
			v.push(ModelVertex {
				position: (c + n * r).to_array(),
				normal: n.to_array(),
				uv: [j as f32 / segs as f32 * 4.0, i as f32 / rings as f32 * 2.0],
				color: Rgba8::new(230, 200, 180, 255),
				..Default::default()
			});
		}
	}
	let w = segs + 1;
	for i in 0..rings {
		for j in 0..segs {
			let a = start + i * w + j;
			ix.extend_from_slice(&[a, a + w, a + 1, a + 1, a + w, a + w + 1]);
		}
	}
}

/// 8x5 spheres, sphere k taking material k % materials.len().
fn grid(materials: Vec<ModelMaterial>, textures: Vec<ImageData>) -> Arc<Model> {
	let (mut v, mut ix, mut parts) = (Vec::new(), Vec::new(), Vec::new());
	let n = materials.len() as u32;
	for y in 0..5 {
		for x in 0..8 {
			let k = y * 8 + x;
			let start = ix.len() as u32;
			let c = Vec3::new(x as f32 * 1.0 - 3.5, y as f32 * 1.0 - 2.0, 0.0);
			sphere(&mut v, &mut ix, c, 0.62, 48, 96);
			parts.push(ModelPart {
				topology: Topology::Triangles,
				range:    start..ix.len() as u32,
				material: k % n,
			});
		}
	}
	Arc::new(Model::new(v, ix, parts, materials, textures.into_iter().map(Arc::new).collect()))
}

fn view() -> ModelView {
	let view = look_at_mat4(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::Y);
	let proj = perspective(0.9, 1.6, 0.1, 50.0);
	ModelView { clip: proj * view, view, base: Rgba::new(0.5, 0.5, 0.5, 1.0), point_size: 1.0 }
}

fn scene(model: &Arc<Model>) -> Scene {
	let mut scene = Scene::new();
	ModelNode::new().draw(
		&mut scene,
		Rect::new(0.0, 0.0, SIZE[0] as f32, SIZE[1] as f32),
		Radii::ZERO,
		model,
		&view(),
		&Arc::default(),
	);
	scene
}

fn mat(r: f32, g: f32, b: f32, shininess: f32) -> ModelMaterial {
	ModelMaterial {
		diffuse: Some(Rgba::new(r, g, b, 1.0)),
		specular: Rgba::new(0.6, 0.6, 0.6, 1.0),
		shininess,
		opacity: 1.0,
		..ModelMaterial::default()
	}
}

fn image(f: impl Fn(u32, u32) -> [u8; 4]) -> ImageData {
	let n = 256;
	let mut bytes = Vec::with_capacity((n * n * 4) as usize);
	for y in 0..n {
		for x in 0..n {
			bytes.extend_from_slice(&f(x, y));
		}
	}
	ImageData { width: n, height: n, format: ImageFormat::Rgba8Premul, bytes }
}

fn textures() -> Vec<ImageData> {
	vec![
		image(|x, y| {
			if (x / 32 + y / 32) % 2 == 0 {
				[220, 180, 90, 255]
			} else {
				[60, 90, 160, 255]
			}
		}),
		image(|x, y| {
			let sx = ((x as f32 * 0.2).sin() * 60.0 + 128.0) as u8;
			let sy = ((y as f32 * 0.15).cos() * 60.0 + 128.0) as u8;
			[sx, sy, 230, 255]
		}),
		image(|x, y| [((x ^ y) & 255) as u8, (x & 255) as u8, (y & 255) as u8, 255]),
	]
}

fn mapped(mut m: ModelMaterial, slots: &[(ModelSlot, u32)]) -> ModelMaterial {
	for &(s, t) in slots {
		*m.map_mut(s) = Some(ModelMap::new(t));
	}
	m
}

fn pbr(m: ModelMaterial, metallic: f32, roughness: f32, clearcoat: f32) -> ModelMaterial {
	ModelMaterial {
		pbr: Some(ModelPbr {
			metallic,
			roughness,
			clearcoat,
			clearcoat_roughness: 0.1,
			..ModelPbr::default()
		}),
		..m
	}
}

pub fn cases() -> Vec<Case> {
	vec![Case::scene("model_model.phong", SIZE, |_, _| {
		scene(&grid(
			vec![mat(0.8, 0.3, 0.2, 32.0), mat(0.2, 0.6, 0.9, 8.0), mat(0.9, 0.9, 0.9, 64.0), {
				let mut m = mat(0.3, 0.8, 0.3, 16.0);
				m.vertex_colors = true;
				m
			}],
			Vec::new(),
		))
	})]
}
