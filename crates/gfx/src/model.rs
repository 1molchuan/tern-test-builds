//! 3D models for [`Scene::model`](crate::Scene::model): vertices, indexed
//! triangle/line/point parts and their materials, validated once so the GPU
//! never reads out of bounds, plus how a draw sees them ([`ModelView`]).

use std::{
	ops::Range,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_color::{Rgba, Rgba8};

use crate::image::ImageData;

/// Source of [`Model::id`]s, unique per process.
static NEXT_MODEL: AtomicU64 = AtomicU64::new(1);

/// One vertex of a [`Model`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelVertex {
	/// Object-space position.
	pub position: [f32; 3],
	/// Unit normal, or zero: the fragment takes its face's normal (flat
	/// shading); unlit for points and lines.
	pub normal:   [f32; 3],
	/// Texture coordinates, origin top-left.
	pub uv:       [f32; 2],
	/// Straight sRGB, multiplied into the material's diffuse (unless the
	/// material ignores vertex colors); alpha below 255 blends the part.
	pub color:    Rgba8,
}

/// The primitive a [`ModelPart`]'s indices form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topology {
	/// Every three indices are a triangle.
	Triangles,
	/// Every two indices are a 1 device px line segment.
	Lines,
	/// Every index is a camera-facing square splat.
	Points,
}

impl Topology {
	/// Indices per primitive.
	const fn arity(self) -> usize {
		match self {
			Self::Triangles => 3,
			Self::Lines => 2,
			Self::Points => 1,
		}
	}
}

/// A run of a [`Model`]'s indices drawn as one primitive with one material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelPart {
	/// What the indices form.
	pub topology: Topology,
	/// Range of the model's indices.
	pub range:    Range<u32>,
	/// Index into the model's materials.
	pub material: u32,
}

/// How a material's diffuse map is addressed outside 0..=1 along one axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModelWrap {
	/// The image tiles.
	#[default]
	Repeat,
	/// The edge texels stretch out.
	Clamp,
	/// One copy: outside 0..=1 the surface shows without the map (its
	/// texels count as opaque white).
	Once,
}

/// Surface properties of [`ModelPart`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelMaterial {
	/// Straight sRGB diffuse; None takes [`ModelView::base`].
	pub diffuse:       Option<Rgba>,
	/// Straight sRGB specular highlight color (transparent black: none).
	pub specular:      Rgba,
	/// Blinn-Phong exponent.
	pub shininess:     f32,
	/// 0..=1; below 1 the part blends over the opaque ones (no depth writes),
	/// as do parts whose texture or vertices are translucent
	/// ([`Model::translucent`]). Fragments whose alpha comes out zero are
	/// discarded, so they never hide what is behind them.
	pub opacity:       f32,
	/// Index into the model's textures: a diffuse map multiplied in.
	pub texture:       Option<u32>,
	/// Addressing of the diffuse map outside 0..=1, along u and v.
	pub wrap:          [ModelWrap; 2],
	/// Vertex colors multiply in; false ignores them (a VRML RGB texture
	/// replaces them).
	pub vertex_colors: bool,
	/// Triangles are drawn from the front only (counterclockwise on screen)
	/// and lit on that side; false draws both sides, each lit facing the eye.
	pub one_sided:     bool,
	/// Straight sRGB light the surface gives off, added after lighting in
	/// linear light (transparent black: none; alpha scales it). Lines and
	/// points ignore it: callers bake it into their diffuse.
	pub emissive:      Rgba,
	/// Triangles show their albedo (diffuse or base × vertex color × texel ×
	/// opacity) as is, without lighting or specular: baked lighting and flat
	/// palettes (VRML shapes without a material, MTL `illum 0`).
	pub unlit:         bool,
}

/// Triangles, lines and points with materials, uploaded once per renderer
/// and drawn by [`Scene::model`](crate::Scene::model).
pub struct Model {
	id:          u64,
	vertices:    Vec<ModelVertex>,
	indices:     Vec<u32>,
	parts:       Vec<ModelPart>,
	materials:   Vec<ModelMaterial>,
	textures:    Vec<ImageData>,
	/// Per kept part: it blends (see [`Model::translucent`]).
	translucent: Vec<bool>,
	bounds:      Option<[[f32; 3]; 2]>,
}

impl std::fmt::Debug for Model {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Model")
			.field("id", &self.id)
			.field("vertices", &self.vertices.len())
			.field("indices", &self.indices.len())
			.field("parts", &self.parts.len())
			.field("materials", &self.materials.len())
			.field("textures", &self.textures.len())
			.field("bounds", &self.bounds)
			.finish()
	}
}

impl Model {
	/// A model of `parts` over `vertices`; `textures` are
	/// [`Rgba8Premul`](crate::ImageFormat::Rgba8Premul) [`ImageData`].
	/// Parts whose ranges or materials are out of bounds are dropped;
	/// primitives naming vertices past `vertices` are dropped (never read out
	/// of bounds on the GPU), as are trailing indices of an incomplete
	/// primitive; materials naming missing textures take none. Which parts
	/// blend ([`Self::translucent`]) is decided here, each texture's alpha
	/// scanned once.
	pub fn new(
		vertices: Vec<ModelVertex>,
		indices: Vec<u32>,
		parts: Vec<ModelPart>,
		mut materials: Vec<ModelMaterial>,
		textures: Vec<ImageData>,
	) -> Self {
		for m in &mut materials {
			if m.texture.is_some_and(|t| t as usize >= textures.len()) {
				m.texture = None;
			}
		}
		let translucent_maps: Vec<bool> = textures.iter().map(translucent_texels).collect();
		let mut kept = Vec::with_capacity(indices.len());
		let mut kept_parts = Vec::with_capacity(parts.len());
		let mut translucent = Vec::with_capacity(parts.len());
		let mut lo = [f32::INFINITY; 3];
		let mut hi = [f32::NEG_INFINITY; 3];
		for part in parts {
			let (start, end) = (part.range.start as usize, part.range.end as usize);
			if start > end || end > indices.len() || part.material as usize >= materials.len() {
				continue;
			}
			let material = &materials[part.material as usize];
			let mut blends = material.opacity < 1.0
				|| material
					.texture
					.is_some_and(|t| translucent_maps[t as usize]);
			let first = kept.len();
			for prim in indices[start..end].chunks_exact(part.topology.arity()) {
				if prim.iter().any(|&i| i as usize >= vertices.len()) {
					continue;
				}
				kept.extend_from_slice(prim);
				for &i in prim {
					blends |= material.vertex_colors && vertices[i as usize].color.0[3] < 255;
					for (axis, &v) in vertices[i as usize].position.iter().enumerate() {
						if v.is_finite() {
							lo[axis] = lo[axis].min(v);
							hi[axis] = hi[axis].max(v);
						}
					}
				}
			}
			let (Ok(first), Ok(last)) = (u32::try_from(first), u32::try_from(kept.len())) else {
				kept.truncate(first);
				break;
			};
			if last > first {
				kept_parts.push(ModelPart {
					topology: part.topology,
					range:    first..last,
					material: part.material,
				});
				translucent.push(blends);
			}
		}
		let bounds = (lo[0] <= hi[0] && lo[1] <= hi[1] && lo[2] <= hi[2]).then_some([lo, hi]);
		Self {
			id: NEXT_MODEL.fetch_add(1, Ordering::Relaxed),
			vertices,
			indices: kept,
			parts: kept_parts,
			materials,
			textures,
			translucent,
			bounds,
		}
	}

	/// Whether part `part` (of [`Self::parts`]) blends over the opaque ones
	/// without writing depth: its material's opacity is below 1, its texture
	/// has texels that are not opaque, or vertices it draws (with vertex
	/// colors on) have alpha below 255. False past the parts.
	pub fn translucent(&self, part: usize) -> bool {
		self.translucent.get(part).copied().unwrap_or(false)
	}

	/// Process-unique identity: renderers cache GPU data and renders by it.
	pub const fn id(&self) -> u64 {
		self.id
	}

	/// Whether it has no primitive to draw.
	pub const fn is_empty(&self) -> bool {
		self.parts.is_empty()
	}

	/// The vertices the parts index.
	pub fn vertices(&self) -> &[ModelVertex] {
		&self.vertices
	}

	/// The validated indices, every part's range inside them.
	pub fn indices(&self) -> &[u32] {
		&self.indices
	}

	/// The validated parts, in drawing order.
	pub fn parts(&self) -> &[ModelPart] {
		&self.parts
	}

	/// The materials parts name.
	pub fn materials(&self) -> &[ModelMaterial] {
		&self.materials
	}

	/// The diffuse maps materials name.
	pub fn textures(&self) -> &[ImageData] {
		&self.textures
	}

	/// `[min, max]` over the (finite) positions the parts' indices reference;
	/// None when empty. Cameras frame the model from it.
	pub const fn bounds(&self) -> Option<[[f32; 3]; 2]> {
		self.bounds
	}
}

/// Whether `image` has a texel that is not fully opaque.
fn translucent_texels(image: &ImageData) -> bool {
	match image.format {
		crate::ImageFormat::Rgba8Premul => image.bytes.as_chunks::<4>().0.iter().any(|p| p[3] < 255),
		crate::ImageFormat::A8 => image.bytes.iter().any(|&a| a < 255),
	}
}

/// How a [`Scene::model`](crate::Scene::model) draw sees its model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelView {
	/// Object → clip space (wgpu: z in 0..=1), for the draw's rect aspect.
	pub clip:       glam::Mat4,
	/// Object → eye space (rigid, uniform scale): lighting is in eye space,
	/// camera at the origin looking down −Z.
	pub view:       glam::Mat4,
	/// Color of parts whose material has no diffuse (straight sRGB).
	pub base:       Rgba,
	/// Width of point splats, CSS px.
	pub point_size: f32,
}

#[cfg(test)]
mod tests {
	use super::*;

	fn vertex(position: [f32; 3]) -> ModelVertex {
		ModelVertex { position, color: Rgba8::new(255, 255, 255, 255), ..Default::default() }
	}

	fn material() -> ModelMaterial {
		ModelMaterial {
			diffuse:       None,
			specular:      Rgba::TRANSPARENT,
			shininess:     16.0,
			opacity:       1.0,
			texture:       Some(3),
			wrap:          [ModelWrap::Repeat; 2],
			vertex_colors: true,
			one_sided:     false,
			emissive:      Rgba::TRANSPARENT,
			unlit:         false,
		}
	}

	#[test]
	fn invalid_parts_and_primitives_are_dropped_and_bounds_cover_the_rest() {
		let vertices = vec![
			vertex([0.0, 0.0, 0.0]),
			vertex([1.0, 0.0, 0.0]),
			vertex([0.0, 2.0, -1.0]),
			// Never referenced by a kept primitive: outside the bounds.
			vertex([50.0, 50.0, 50.0]),
		];
		let indices = vec![0, 1, 2, 0, 1, 9, 3, 0, 1, 2, 0];
		let parts = vec![
			// Second triangle names vertex 9: dropped; trailing index too.
			ModelPart { topology: Topology::Triangles, range: 0..7, material: 0 },
			// Material out of bounds.
			ModelPart { topology: Topology::Lines, range: 7..9, material: 1 },
			// Range out of bounds.
			ModelPart { topology: Topology::Points, range: 9..12, material: 0 },
			ModelPart { topology: Topology::Points, range: 9..11, material: 0 },
			// Every primitive dropped: the part goes too.
			ModelPart { topology: Topology::Lines, range: 4..6, material: 0 },
		];
		let model = Model::new(vertices, indices, parts, vec![material()], Vec::new());
		assert_eq!(model.indices(), &[0, 1, 2, 2, 0]);
		assert_eq!(model.parts(), &[
			ModelPart { topology: Topology::Triangles, range: 0..3, material: 0 },
			ModelPart { topology: Topology::Points, range: 3..5, material: 0 },
		]);
		assert_eq!(model.materials()[0].texture, None, "missing texture dropped");
		assert_eq!(model.bounds(), Some([[0.0, 0.0, -1.0], [1.0, 2.0, 0.0]]));
		assert!(!model.is_empty());
	}

	#[test]
	fn parts_blend_for_opacity_translucent_texels_or_vertex_alpha() {
		let mut faint = vertex([0.0, 0.0, 0.0]);
		faint.color = Rgba8::new(255, 255, 255, 128);
		let vertices =
			vec![vertex([0.0; 3]), vertex([1.0, 0.0, 0.0]), vertex([0.0, 1.0, 0.0]), faint];
		let texture = |alpha: u8| ImageData {
			width:  2,
			height: 1,
			format: crate::ImageFormat::Rgba8Premul,
			bytes:  vec![255, 255, 255, 255, alpha, alpha, alpha, alpha],
		};
		let with = |texture: Option<u32>, opacity: f32, vertex_colors: bool| ModelMaterial {
			texture,
			opacity,
			vertex_colors,
			..material()
		};
		let materials = vec![
			with(None, 1.0, true),
			with(None, 0.5, true),
			with(Some(0), 1.0, true),
			with(Some(1), 1.0, true),
			// Ignoring vertex colors ignores their alpha too.
			with(None, 1.0, false),
		];
		let tri = |material| ModelPart { topology: Topology::Triangles, range: 0..3, material };
		let parts = vec![
			tri(0),
			tri(1),
			tri(2),
			tri(3),
			ModelPart { topology: Topology::Points, range: 3..4, material: 0 },
			ModelPart { topology: Topology::Points, range: 3..4, material: 4 },
		];
		let model =
			Model::new(vertices, vec![0, 1, 2, 3], parts, materials, vec![texture(255), texture(0)]);
		let blends: Vec<bool> = (0..model.parts().len())
			.map(|p| model.translucent(p))
			.collect();
		assert_eq!(blends, [false, true, false, true, true, false]);
		assert!(!model.translucent(99));
	}

	#[test]
	fn empty_models_have_no_bounds_and_distinct_ids() {
		let a = Model::new(Vec::new(), vec![0, 1, 2], Vec::new(), Vec::new(), Vec::new());
		let b = Model::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
		assert!(a.is_empty());
		assert_eq!(a.bounds(), None);
		assert_ne!(a.id(), b.id());
	}
}
