//! The parsed model: shared vertex arrays, index runs per (primitive,
//! material), materials and statistics, plus the helpers every parser shares
//! (part merging, smooth normals) and [`Mesh::merge`] for inlined scenes.

use std::{ops::Range, sync::Arc};

use glam::{Mat3, Mat4, Vec3};
use rustc_hash::FxHashMap;
use stencil_color::Rgba8;

use crate::obj;

/// Triangles, lines and points over shared vertex arrays; what [`crate::parse`]
/// returns and the kit turns into a GPU model.
#[derive(Clone, Debug, Default)]
pub struct Mesh {
	/// Vertex positions. OBJ corners are de-indexed per distinct (v, vt, vn,
	/// smoothing) combination.
	pub positions: Vec<[f32; 3]>,
	/// One per vertex. Unit length, or `[0.0; 3]`: shade flat (face normal) —
	/// OBJ faces without `vn` outside a smoothing group (`s off`/`s 0`/none) —
	/// and for points/lines. OBJ faces without `vn` inside a smoothing group
	/// and PLY meshes without `nx/ny/nz` get smooth area-weighted normals.
	pub normals:   Vec<[f32; 3]>,
	/// One per vertex when the file has any (PLY red/green/blue[/alpha] as
	/// uchar or float, OBJ `v x y z r g b`); straight sRGB; vertices without
	/// one are opaque white.
	pub colors:    Option<Vec<Rgba8>>,
	/// One per vertex when the file has any (OBJ `vt`, PLY s/t, u/v,
	/// `texture_u`/`texture_v`); as written (origin bottom-left).
	pub uvs:       Option<Vec<[f32; 2]>>,
	/// Indices into the vertex arrays, grouped into `parts`.
	pub indices:   Vec<u32>,
	/// Runs of `indices`, merged per (primitive, material) — few draw calls
	/// even when `usemtl` alternates.
	pub parts:     Vec<Part>,
	/// Materials in first-use order (`usemtl`), defined by inline `newmtl`
	/// blocks or by [`Mesh::apply_library`].
	pub materials: Vec<Material>,
	/// OBJ `mtllib` names as written (relative paths), in order,
	/// deduplicated. A line naming several libraries is split at spaces only
	/// when every word ends in `.mtl`; otherwise the rest of the line is one
	/// name (names may contain spaces).
	pub libraries: Vec<String>,
	/// The author's camera: the first VRML `Viewpoint` (None for OBJ and
	/// PLY); the viewer's orbit starts there.
	pub viewpoint: Option<Viewpoint>,
	/// Where model space's origin sits in the file's coordinates: positions
	/// are relative to it, so far-off coordinates (georeferenced scans in
	/// doubles) keep their precision as f32. Zero unless a parser rebased.
	pub origin:    [f64; 3],
	/// Scene files VRML `Inline` nodes pull in, for the viewer to load and
	/// [`Mesh::merge`]; empty for OBJ and PLY.
	pub inlines:   Vec<Inline>,
	/// What was read and skipped.
	pub stats:     Stats,
}

/// A scene file a VRML `Inline` pulls in; the viewer loads it and
/// [`Mesh::merge`]s it under `transform`.
#[derive(Clone, Debug, PartialEq)]
pub struct Inline {
	/// Candidate URLs as written (relative to the file naming them), in
	/// preference order; remote (`http:`, `https:`) ones are not listed.
	pub urls:      Vec<String>,
	/// Model-space transform of the inlined scene.
	pub transform: Mat4,
}

/// A camera the file defines (VRML `Viewpoint`), in model space; the
/// [`crate::Orbit`] home pose reproduces it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewpoint {
	/// Where the eye is.
	pub position:  [f32; 3],
	/// Unit vector the eye looks along (the orientation applied to −Z).
	pub direction: [f32; 3],
	/// Unit up vector (the orientation applied to +Y).
	pub up:        [f32; 3],
	/// Field of view in radians across the viewport's smaller dimension.
	pub fov:       f32,
}

/// A run of [`Mesh::indices`] drawn with one primitive and material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
	/// How the indices are assembled.
	pub primitive: Primitive,
	/// The run in [`Mesh::indices`]; a multiple of the primitive's index
	/// count.
	pub range:     Range<u32>,
	/// Index into [`Mesh::materials`], None before any `usemtl`.
	pub material:  Option<usize>,
	/// Its vertices carry texture coordinates. False (OBJ faces without
	/// `vt`) draws the material without its map.
	pub mapped:    bool,
}

/// How a [`Part`]'s indices are assembled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
	/// Three indices per triangle.
	Triangles,
	/// Two indices per segment.
	Lines,
	/// One index per point.
	Points,
}

/// A surface description: named by OBJ `usemtl` and defined by an MTL
/// `newmtl` block, or read from a VRML `Shape`'s `Appearance`.
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
	/// The name `usemtl` and `newmtl` use.
	pub name:        String,
	/// A definition was read (MTL file or inline `newmtl`); `usemtl` alone
	/// only names it.
	pub defined:     bool,
	/// `Kd`, sRGB 0..=1.
	pub diffuse:     Option<[f32; 3]>,
	/// `Ks`, sRGB 0..=1.
	pub specular:    Option<[f32; 3]>,
	/// `Ns`, the specular exponent.
	pub shininess:   Option<f32>,
	/// `d`, or 1 − `Tr`; default 1.
	pub opacity:     f32,
	/// Light the surface gives off (MTL `Ke`, VRML `emissiveColor`), sRGB
	/// 0..=1; None when black.
	pub emissive:    Option<[f32; 3]>,
	/// Drawn in its colors as written, without lighting: MTL `illum 0`, and
	/// VRML shapes without a `Material` (lighting off per VRML97) as well as
	/// VRML lines and points. Baked lighting and flat palettes show as
	/// authored.
	pub unlit:       bool,
	/// Back faces are not drawn (VRML `solid TRUE`); false draws both sides
	/// (OBJ, PLY).
	pub one_sided:   bool,
	/// The diffuse texture (MTL `map_Kd`, PLY `TextureFile`, VRML
	/// `ImageTexture`/`PixelTexture`).
	pub diffuse_map: Option<Map>,
}

/// A material's diffuse texture: where its image comes from and how it maps
/// onto the surface. The kit's model build applies it.
#[derive(Clone, Debug, PartialEq)]
pub struct Map {
	/// Where the image comes from.
	pub source: MapSource,
	/// Texture coordinates are scaled by it, then moved by `offset`, before
	/// sampling (MTL `-s`): `uv · scale + offset`.
	pub scale:  [f32; 2],
	/// Added to the scaled texture coordinates (MTL `-o`).
	pub offset: [f32; 2],
	/// Addressing outside 0..=1 along u and v.
	pub wrap:   [Wrap; 2],
	/// How the texels combine with the diffuse and vertex colors.
	pub blend:  Blend,
}

impl Map {
	/// A map of `source`: untransformed, repeating, modulating.
	pub const fn new(source: MapSource) -> Self {
		Self {
			source,
			scale: [1.0; 2],
			offset: [0.0; 2],
			wrap: [Wrap::Repeat; 2],
			blend: Blend::Modulate,
		}
	}

	/// A map of the image file `path` names.
	pub fn file(path: String) -> Self {
		Self::new(MapSource::Files(vec![path]))
	}
}

/// Where a [`Map`]'s image comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapSource {
	/// Paths or URLs as written, relative to the file naming them (OBJ: its
	/// MTL library), in preference order: the viewer uses the first that
	/// loads. VRML `url` lists alternatives; OBJ and PLY name one.
	Files(Vec<String>),
	/// An image the file embeds (VRML `PixelTexture`).
	Pixels(Arc<Pixels>),
}

/// An image a model file embeds: straight sRGB, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
	/// Width in pixels.
	pub width:      u32,
	/// Height in pixels.
	pub height:     u32,
	/// `width × height` pixels, row by row.
	pub rgba:       Vec<Rgba8>,
	/// Channels the file stored: 1 intensity, 2 intensity and alpha, 3 RGB,
	/// 4 RGBA ([`Blend::Vrml`] depends on it).
	pub components: u8,
}

/// Texture addressing outside 0..=1 along one axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wrap {
	/// The image tiles.
	#[default]
	Repeat,
	/// The edge texels stretch out (VRML `repeatS`/`repeatT` FALSE).
	Clamp,
	/// One copy; outside it the surface shows untextured (MTL `-clamp on`).
	Once,
}

/// How a [`Map`]'s texels combine with the material's diffuse and the
/// vertex colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Blend {
	/// Texel × diffuse × vertex color (MTL: `Kd` tints `map_Kd`).
	#[default]
	Modulate,
	/// VRML97 (Tables 4.5–4.6): an RGB(A) image replaces the diffuse and
	/// `Color` colors, an intensity image (one or two channels) modulates
	/// them, and an image with alpha replaces `transparency`. A map that
	/// cannot load leaves the material as if untextured.
	Vrml,
}

impl Material {
	/// A material only named, not defined yet.
	pub(crate) const fn named(name: String) -> Self {
		Self {
			name,
			defined: false,
			diffuse: None,
			specular: None,
			shininess: None,
			opacity: 1.0,
			emissive: None,
			unlit: false,
			one_sided: false,
			diffuse_map: None,
		}
	}

	/// Takes `def`'s properties (keeping the name) and marks it defined.
	pub(crate) fn define_from(&mut self, def: &Self) {
		self.defined = true;
		self.diffuse = def.diffuse;
		self.specular = def.specular;
		self.shininess = def.shininess;
		self.opacity = def.opacity;
		self.emissive = def.emissive;
		self.unlit = def.unlit;
		self.one_sided = def.one_sided;
		self.diffuse_map.clone_from(&def.diffuse_map);
	}

	/// Whether `other` looks the same (every property but the name): VRML
	/// shapes sharing a look share one material, so their parts merge.
	pub(crate) fn same_look(&self, other: &Self) -> bool {
		self.defined == other.defined
			&& self.diffuse == other.diffuse
			&& self.specular == other.specular
			&& self.shininess == other.shininess
			&& self.opacity == other.opacity
			&& self.emissive == other.emissive
			&& self.unlit == other.unlit
			&& self.one_sided == other.one_sided
			&& self.diffuse_map == other.diffuse_map
	}
}

/// Counts of what a parse read and skipped, for the viewer's status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
	/// Vertices in the mesh (after OBJ de-indexing).
	pub vertices:  usize,
	/// Faces read (before triangulation).
	pub faces:     usize,
	/// Triangles after fan triangulation.
	pub triangles: usize,
	/// Line segments.
	pub lines:     usize,
	/// Points.
	pub points:    usize,
	/// Statements or records skipped: malformed, unsupported, or naming
	/// missing vertices.
	pub skipped:   usize,
}

/// An axis-aligned box in model space; the orbit camera frames it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
	/// Smallest coordinates.
	pub min: [f32; 3],
	/// Largest coordinates.
	pub max: [f32; 3],
}

impl Bounds {
	/// The middle of the box: where the camera looks.
	pub fn center(&self) -> [f32; 3] {
		std::array::from_fn(|i| f32::midpoint(self.min[i], self.max[i]))
	}

	/// Half the diagonal: the radius of the sphere the camera fits.
	pub fn radius(&self) -> f32 {
		let d: [f32; 3] = std::array::from_fn(|i| self.max[i] - self.min[i]);
		(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() * 0.5
	}
}

impl Mesh {
	/// Bounds of every vertex an index uses; None when empty. The viewer
	/// frames the camera on them.
	pub fn bounds(&self) -> Option<Bounds> {
		let mut bounds: Option<Bounds> = None;
		for &i in &self.indices {
			let Some(&p) = self.positions.get(i as usize) else {
				continue;
			};
			match &mut bounds {
				Some(b) => {
					for k in 0..3 {
						b.min[k] = b.min[k].min(p[k]);
						b.max[k] = b.max[k].max(p[k]);
					}
				},
				None => bounds = Some(Bounds { min: p, max: p }),
			}
		}
		bounds
	}

	/// Whether it has no primitive; the viewer shows an empty state instead.
	pub const fn is_empty(&self) -> bool {
		self.indices.is_empty()
	}

	/// Defines this mesh's materials from MTL `text` (one of `libraries`):
	/// names it uses get the library's properties and `defined = true`; the
	/// first definition of a name wins across libraries (and over none of the
	/// inline `newmtl` blocks, which were applied first). The viewer calls it
	/// once per library it could read.
	pub fn apply_library(&mut self, text: &str) {
		let defs = obj::read_library(text.as_bytes());
		self.apply_definitions(&defs);
	}

	/// Defines the not yet defined materials `defs` name (the first
	/// definition of a name wins).
	pub(crate) fn apply_definitions(&mut self, defs: &[Material]) {
		if defs.is_empty() {
			return;
		}
		let mut by_name: FxHashMap<&str, &Material> = FxHashMap::default();
		for def in defs {
			by_name.entry(def.name.as_str()).or_insert(def);
		}
		for material in self.materials.iter_mut().filter(|m| !m.defined) {
			if let Some(def) = by_name.get(material.name.as_str()) {
				material.define_from(def);
			}
		}
	}

	/// Appends `other` (a scene an [`Inline`] of this one pulled in) under
	/// `transform`: positions and normals transformed (normals by the
	/// inverse transpose, mirrored triangles rewound), indices, parts and
	/// materials renumbered, stats summed. `base` is the folder of `other`'s
	/// file relative to this one's (empty: the same folder); `other`'s
	/// relative map paths, libraries and inline URLs are rebased onto it,
	/// and its inlines' transforms composed with `transform`. This mesh's
	/// viewpoint stays (VRML binds the world file's first `Viewpoint`).
	pub fn merge(&mut self, other: &Self, transform: Mat4, base: &str) {
		let first = u32::try_from(self.positions.len()).unwrap_or(u32::MAX);
		let shift = std::array::from_fn::<f32, 3, _>(|k| (other.origin[k] - self.origin[k]) as f32);
		self.positions.extend(other.positions.iter().map(|p| {
			let local = Vec3::new(p[0] + shift[0], p[1] + shift[1], p[2] + shift[2]);
			transform.transform_point3(local).to_array()
		}));
		let linear = Mat3::from_mat4(transform);
		let to_world = if linear.determinant() == 0.0 {
			Mat3::ZERO
		} else {
			linear.inverse().transpose()
		};
		self.normals.extend(
			other
				.normals
				.iter()
				.map(|&n| (to_world * Vec3::from(n)).normalize_or_zero().to_array()),
		);
		let (old, added) = (first as usize, other.positions.len());
		merge_attribute(&mut self.colors, other.colors.as_deref(), old, added, Rgba8([255; 4]));
		merge_attribute(&mut self.uvs, other.uvs.as_deref(), old, added, [0.0; 2]);
		let mirrored = linear.determinant() < 0.0;
		let start = u32::try_from(self.indices.len()).unwrap_or(u32::MAX);
		for part in &other.parts {
			let run = &other.indices[part.range.start as usize..part.range.end as usize];
			if mirrored && part.primitive == Primitive::Triangles {
				for tri in run.as_chunks::<3>().0 {
					self
						.indices
						.extend([tri[0], tri[2], tri[1]].map(|i| first + i));
				}
			} else {
				self.indices.extend(run.iter().map(|&i| first + i));
			}
		}
		let materials = self.materials.len();
		self.parts.extend(other.parts.iter().map(|part| Part {
			range: start + part.range.start..start + part.range.end,
			material: part.material.map(|m| materials + m),
			..part.clone()
		}));
		self.materials.extend(other.materials.iter().map(|m| {
			let mut m = m.clone();
			if let Some(Map { source: MapSource::Files(paths), .. }) = &mut m.diffuse_map {
				for path in paths {
					*path = rebase(base, path);
				}
			}
			m
		}));
		for library in &other.libraries {
			let library = rebase(base, library);
			if !self.libraries.contains(&library) {
				self.libraries.push(library);
			}
		}
		self
			.inlines
			.extend(other.inlines.iter().map(|inline| Inline {
				urls:      inline.urls.iter().map(|url| rebase(base, url)).collect(),
				transform: transform * inline.transform,
			}));
		let (s, o) = (&mut self.stats, other.stats);
		s.vertices += o.vertices;
		s.faces += o.faces;
		s.triangles += o.triangles;
		s.lines += o.lines;
		s.points += o.points;
		s.skipped += o.skipped;
	}
}

/// Appends `added` values of a per-vertex attribute after `old` vertices:
/// `other`'s when it has them, else `fill`; materializes `ours` (with
/// `fill`) when only `other` has the attribute.
fn merge_attribute<T: Copy>(
	ours: &mut Option<Vec<T>>,
	other: Option<&[T]>,
	old: usize,
	added: usize,
	fill: T,
) {
	match (ours.as_mut(), other) {
		(Some(ours), Some(other)) => ours.extend_from_slice(other),
		(Some(ours), None) => ours.resize(old + added, fill),
		(None, Some(other)) => {
			let mut all = vec![fill; old];
			all.extend_from_slice(other);
			*ours = Some(all);
		},
		(None, None) => {},
	}
}

/// `path` (relative to a file in folder `base`) relative to the folder
/// `base` is relative to; absolute paths and URLs with a scheme stay.
fn rebase(base: &str, path: &str) -> String {
	let base = base.trim_end_matches(['/', '\\']);
	let bytes = path.as_bytes();
	let absolute = bytes.first().is_some_and(|&b| b == b'/' || b == b'\\')
		|| bytes.get(1) == Some(&b':')
		|| path.split_once(':').is_some_and(|(scheme, _)| {
			scheme.len() > 1 && scheme.bytes().all(|b| b.is_ascii_alphabetic())
		});
	if base.is_empty() || absolute {
		path.to_owned()
	} else {
		format!("{base}/{path}")
	}
}

/// Index runs collected per (primitive, material) while parsing, concatenated
/// in first-appearance order by [`Groups::finish`].
#[derive(Default)]
pub struct Groups {
	/// Groups in first-appearance order.
	runs:  Vec<Group>,
	/// The group the last push went to: alternation is rare, so most pushes
	/// skip the lookup.
	last:  Option<usize>,
	/// Group position by key.
	index: FxHashMap<Key, usize>,
}

/// What a [`Group`] collects: a part's primitive, material and whether its
/// vertices carry texture coordinates.
type Key = (Primitive, Option<usize>, bool);

/// One (primitive, material) run being collected.
struct Group {
	/// Its primitive, material and mapping.
	key:     Key,
	/// The indices.
	indices: Vec<u32>,
}

impl Groups {
	/// The index list for (`primitive`, `material`) with texture
	/// coordinates, created on first use.
	pub fn target(&mut self, primitive: Primitive, material: Option<usize>) -> &mut Vec<u32> {
		self.group((primitive, material, true))
	}

	/// [`Groups::target`] for primitives without texture coordinates (OBJ
	/// faces without `vt`): their part draws without the material's map.
	pub fn target_unmapped(
		&mut self,
		primitive: Primitive,
		material: Option<usize>,
	) -> &mut Vec<u32> {
		self.group((primitive, material, false))
	}

	/// The index list of `key`, created on first use.
	fn group(&mut self, key: Key) -> &mut Vec<u32> {
		let found = match self.last {
			Some(i) if self.runs[i].key == key => i,
			_ => {
				let next = self.runs.len();
				let at = *self.index.entry(key).or_insert(next);
				if at == next {
					self.runs.push(Group { key, indices: Vec::new() });
				}
				at
			},
		};
		self.last = Some(found);
		&mut self.runs[found].indices
	}

	/// Every triangle index list, for normal smoothing before the merge.
	pub fn triangles(&self) -> impl Iterator<Item = &[u32]> {
		self
			.runs
			.iter()
			.filter(|g| g.key.0 == Primitive::Triangles)
			.map(|g| g.indices.as_slice())
	}

	/// Drops every index for which `keep` is false along with the rest of its
	/// primitive (a whole triangle or segment); returns how many primitives
	/// went.
	pub fn retain(&mut self, keep: impl Fn(u32) -> bool) -> usize {
		let mut dropped = 0;
		for group in &mut self.runs {
			let n = match group.key.0 {
				Primitive::Triangles => 3,
				Primitive::Lines => 2,
				Primitive::Points => 1,
			};
			let mut write = 0;
			for read in (0..group.indices.len() / n).map(|k| k * n) {
				if group.indices[read..read + n].iter().all(|&i| keep(i)) {
					group.indices.copy_within(read..read + n, write);
					write += n;
				} else {
					dropped += 1;
				}
			}
			group.indices.truncate(write);
		}
		dropped
	}

	/// The concatenated indices and their parts (empty groups dropped).
	pub fn finish(self) -> (Vec<u32>, Vec<Part>) {
		let mut groups: Vec<Group> = self
			.runs
			.into_iter()
			.filter(|g| !g.indices.is_empty())
			.collect();
		if groups.len() == 1 {
			let group = groups.pop().unwrap_or_else(|| unreachable!());
			let (primitive, material, mapped) = group.key;
			let part = Part { primitive, range: 0..group.indices.len() as u32, material, mapped };
			return (group.indices, vec![part]);
		}
		let total = groups.iter().map(|g| g.indices.len()).sum();
		let mut indices = Vec::with_capacity(total);
		let mut parts = Vec::with_capacity(groups.len());
		for group in groups {
			let start = indices.len() as u32;
			indices.extend_from_slice(&group.indices);
			let (primitive, material, mapped) = group.key;
			parts.push(Part { primitive, range: start..indices.len() as u32, material, mapped });
		}
		(indices, parts)
	}
}

/// Adds each triangle's area-weighted normal (the unnormalized cross product)
/// into `acc[slot(corner)]` for every corner that has a slot.
pub fn accumulate_normals<'a>(
	positions: &[[f32; 3]],
	triangles: impl Iterator<Item = &'a [u32]>,
	acc: &mut [[f32; 3]],
	slot: impl Fn(u32) -> Option<u32>,
) {
	for list in triangles {
		for tri in list.as_chunks::<3>().0 {
			let slots = tri.map(&slot);
			if slots.iter().all(Option::is_none) {
				continue;
			}
			let [a, b, c] = tri.map(|i| positions[i as usize]);
			let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
			let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
			let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
			for s in slots.into_iter().flatten() {
				let t = &mut acc[s as usize];
				t[0] += n[0];
				t[1] += n[1];
				t[2] += n[2];
			}
		}
	}
}

/// `n` scaled to unit length, or zero (flat shading) when it has none.
pub fn unit(n: [f32; 3]) -> [f32; 3] {
	let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
	if len > 0.0 && len.is_finite() {
		[n[0] / len, n[1] / len, n[2] / len]
	} else {
		[0.0; 3]
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn groups_merge_in_first_appearance_order() {
		let mut groups = Groups::default();
		groups
			.target(Primitive::Triangles, Some(0))
			.extend([0, 1, 2]);
		groups
			.target(Primitive::Triangles, Some(1))
			.extend([3, 4, 5]);
		groups.target(Primitive::Lines, Some(1)).extend([0, 1]);
		groups
			.target(Primitive::Triangles, Some(0))
			.extend([6, 7, 8]);
		let (indices, parts) = groups.finish();
		assert_eq!(indices, [0, 1, 2, 6, 7, 8, 3, 4, 5, 0, 1]);
		assert_eq!(parts.len(), 3);
		assert_eq!(parts[0].range, 0..6);
		assert_eq!(parts[1].range, 6..9);
		assert_eq!(parts[2], Part {
			primitive: Primitive::Lines,
			range:     9..11,
			material:  Some(1),
			mapped:    true,
		});
	}

	#[test]
	fn unmapped_primitives_get_their_own_part() {
		let mut groups = Groups::default();
		groups
			.target(Primitive::Triangles, Some(0))
			.extend([0, 1, 2]);
		groups
			.target_unmapped(Primitive::Triangles, Some(0))
			.extend([3, 4, 5]);
		groups
			.target(Primitive::Triangles, Some(0))
			.extend([6, 7, 8]);
		let (indices, parts) = groups.finish();
		assert_eq!(indices, [0, 1, 2, 6, 7, 8, 3, 4, 5]);
		assert_eq!(parts.iter().map(|p| p.mapped).collect::<Vec<_>>(), [true, false]);
	}

	#[test]
	fn merge_transforms_renumbers_and_rebases() {
		let mut world = Mesh {
			positions: vec![[0.0; 3]; 3],
			normals: vec![[0.0, 0.0, 1.0]; 3],
			indices: vec![0, 1, 2],
			parts: vec![Part {
				primitive: Primitive::Triangles,
				range:     0..3,
				material:  Some(0),
				mapped:    true,
			}],
			materials: vec![Material::named("a".into())],
			stats: Stats { vertices: 3, triangles: 1, ..Stats::default() },
			..Mesh::default()
		};
		let mut paint = Material::named("b".into());
		paint.diffuse_map = Some(Map::file("tex/b.png".into()));
		let inlined = Mesh {
			positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
			normals: vec![[0.0, 0.0, 1.0]; 3],
			uvs: Some(vec![[0.5; 2]; 3]),
			indices: vec![0, 1, 2],
			parts: vec![Part {
				primitive: Primitive::Triangles,
				range:     0..3,
				material:  Some(0),
				mapped:    true,
			}],
			materials: vec![paint],
			inlines: vec![Inline {
				urls:      vec!["deeper.wrl".into(), "/abs.wrl".into()],
				transform: Mat4::IDENTITY,
			}],
			stats: Stats { vertices: 3, triangles: 1, ..Stats::default() },
			..Mesh::default()
		};
		// Mirrored in x and moved up by 10.
		let m = Mat4::from_translation(Vec3::new(0.0, 10.0, 0.0))
			* Mat4::from_scale(Vec3::new(-2.0, 1.0, 1.0));
		world.merge(&inlined, m, "parts/");
		assert_eq!(world.positions[3..], [[0.0, 10.0, 0.0], [-2.0, 10.0, 0.0], [0.0, 11.0, 0.0]]);
		assert_eq!(world.indices, [0, 1, 2, 3, 5, 4], "mirrored triangles rewind");
		assert_eq!(world.normals[3], [0.0, 0.0, 1.0]);
		assert_eq!(world.uvs.as_ref().map(Vec::len), Some(6), "uvs fill in for the world");
		assert_eq!(world.parts[1].range, 3..6);
		assert_eq!(world.parts[1].material, Some(1));
		let Some(Map { source: MapSource::Files(paths), .. }) = &world.materials[1].diffuse_map
		else {
			panic!("the inlined map stays");
		};
		assert_eq!(paths, &["parts/tex/b.png"]);
		assert_eq!(world.inlines[0].urls, ["parts/deeper.wrl", "/abs.wrl"]);
		assert_eq!(world.inlines[0].transform, m);
		assert_eq!(world.stats.triangles, 2);
		assert_eq!(world.stats.vertices, 6);
	}

	#[test]
	fn bounds_cover_only_indexed_vertices() {
		let mesh = Mesh {
			positions: vec![[0.0, 0.0, 0.0], [2.0, 2.0, 2.0], [100.0, 0.0, 0.0]],
			indices: vec![0, 1],
			..Mesh::default()
		};
		let b = mesh.bounds().expect("indexed vertices");
		assert_eq!(b, Bounds { min: [0.0; 3], max: [2.0; 3] });
		assert_eq!(b.center(), [1.0; 3]);
		assert!((b.radius() - 3f32.sqrt()).abs() < 1e-6);
		assert_eq!(Mesh::default().bounds(), None);
	}
}
