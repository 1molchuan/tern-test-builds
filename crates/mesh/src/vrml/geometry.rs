//! VRML97 geometry nodes in local coordinates: indexed sets resolved per
//! corner (colors, normals, texture coordinates), primitives tessellated,
//! `ElevationGrid` and `Extrusion` built per the VRML97 algorithms. The scene
//! transforms and emits them.

use std::{f32::consts::TAU, ops::Range};

use glam::{Mat3, Quat, Vec2, Vec3};
use stencil_color::Rgba8;

use super::syntax::Node;

/// Segments around a curved primitive.
const SEGMENTS: usize = 32;
/// Rings from pole to pole of a sphere.
const RINGS: usize = 16;
/// Largest grid or extrusion built (points).
const MAX_POINTS: usize = 1 << 24;
/// Opaque white: corners without a color.
pub const WHITE: Rgba8 = Rgba8::new(255, 255, 255, 255);

/// Polygons over shared points, attributes resolved per corner.
#[derive(Debug, Default)]
pub struct Polys {
	/// Points, local coordinates.
	pub points:  Vec<Vec3>,
	/// Point index per corner, faces one after another.
	pub corners: Vec<u32>,
	/// Corners per face (each at least 3).
	pub sizes:   Vec<u32>,
	/// Color per corner, when the node has colors.
	pub colors:  Option<Vec<Rgba8>>,
	/// Texture coordinates per corner, when the shape is textured.
	pub uvs:     Option<Vec<[f32; 2]>>,
	/// Given normals per corner (local); None: computed per `crease`.
	pub normals: Option<Vec<Vec3>>,
	/// `creaseAngle`: 0 flat, π or more fully smooth.
	pub crease:  f32,
	/// Faces wind counterclockwise seen from their front.
	pub ccw:     bool,
	/// Every face is convex (`convex`): fanned from its first corner; false
	/// triangulates each (concave ones ear-clipped).
	pub convex:  bool,
	/// Back faces are not drawn (`solid`, closed primitives).
	pub solid:   bool,
	/// The point each point is for smoothing (normals across an edge join
	/// when its ends are the same points here): an extrusion's closing
	/// cross-section point and spine ring are the opening ones. None: each
	/// point itself.
	pub weld:    Option<Vec<u32>>,
}

/// Polylines over shared points.
#[derive(Debug, Default)]
pub struct Strokes {
	/// Points, local coordinates.
	pub points:  Vec<Vec3>,
	/// Point index per corner, polylines one after another.
	pub corners: Vec<u32>,
	/// Corners per polyline (each at least 2).
	pub sizes:   Vec<u32>,
	/// Color per corner, when the node has colors.
	pub colors:  Option<Vec<Rgba8>>,
}

/// Points.
#[derive(Debug, Default)]
pub struct Dots {
	/// Points, local coordinates.
	pub points: Vec<Vec3>,
	/// Color per point, when the node has colors.
	pub colors: Option<Vec<Rgba8>>,
}

/// A geometry node, built.
#[derive(Debug)]
pub enum Geometry {
	/// Faces.
	Polys(Polys),
	/// Lines.
	Strokes(Strokes),
	/// Points.
	Dots(Dots),
}

impl Geometry {
	/// Whether a `Color` node colors it (which replaces the diffuse color).
	pub const fn colored(&self) -> bool {
		match self {
			Self::Polys(p) => p.colors.is_some(),
			Self::Strokes(s) => s.colors.is_some(),
			Self::Dots(d) => d.colors.is_some(),
		}
	}
}

/// Builds geometry `node` (`textured`: compute texture coordinates).
/// Returns the geometry (None: nothing to draw yet or at all) and how many
/// faces, lines or nodes were skipped. Partial: primitives, `ElevationGrid`
/// and `Extrusion` wait for their `}`.
pub fn build(node: &Node, textured: bool, partial: bool) -> (Option<Geometry>, usize) {
	let waiting = partial && !node.closed;
	match node.kind {
		b"IndexedFaceSet" => {
			let (polys, skipped) = indexed_faces(node, textured, partial);
			(Some(Geometry::Polys(polys)), skipped)
		},
		b"IndexedLineSet" => {
			let (strokes, skipped) = indexed_lines(node, partial);
			(Some(Geometry::Strokes(strokes)), skipped)
		},
		b"PointSet" => (Some(Geometry::Dots(point_set(node))), 0),
		_ if waiting => (None, 0),
		b"Box" => (Some(Geometry::Polys(cuboid(node, textured))), 0),
		b"Sphere" => (Some(Geometry::Polys(sphere(node, textured))), 0),
		b"Cylinder" => (Some(Geometry::Polys(cylinder(node, textured))), 0),
		b"Cone" => (Some(Geometry::Polys(cone(node, textured))), 0),
		b"ElevationGrid" => match elevation_grid(node, textured) {
			Some(polys) => (Some(Geometry::Polys(polys)), 0),
			None => (None, 1),
		},
		b"Extrusion" => match extrusion(node, textured) {
			Some(polys) => (Some(Geometry::Polys(polys)), 0),
			None => (None, 1),
		},
		_ => (None, 0),
	}
}

/// Corners and indices a curved primitive emits at most.
const PRIMITIVE_BUDGET: (usize, usize) = (8 * (RINGS + 2) * SEGMENTS, 12 * (RINGS + 2) * SEGMENTS);

/// At most how many vertices and indices geometry `node` emits, from its
/// field sizes, before anything is built: the scene checks its budgets
/// with it.
pub fn estimate(node: &Node) -> (usize, usize) {
	let dimension =
		|name: &[u8], default: i64| usize::try_from(node.int(name, default)).unwrap_or(0);
	let count = |name: &[u8], per: usize, default: usize| {
		if node.has(name) {
			node.nums(name).0.len() / per
		} else {
			default
		}
	};
	match node.kind {
		b"IndexedFaceSet" => {
			// A face of k corners has k − 2 triangles.
			let (mut corners, mut triangles, mut run) = (0usize, 0usize, 0usize);
			for &v in node.nums(b"coordIndex").0 {
				if v < 0.0 {
					triangles += run.saturating_sub(2);
					run = 0;
				} else {
					corners += 1;
					run += 1;
				}
			}
			triangles += run.saturating_sub(2);
			(corners, triangles.saturating_mul(3))
		},
		b"IndexedLineSet" => {
			let n = node.nums(b"coordIndex").0.len();
			(n, n.saturating_mul(2))
		},
		b"PointSet" => {
			let n = node
				.child(b"coord")
				.map_or(0, |c| c.nums(b"point").0.len() / 3);
			(n, n)
		},
		b"ElevationGrid" => {
			let quads = dimension(b"xDimension", 0)
				.saturating_sub(1)
				.saturating_mul(dimension(b"zDimension", 0).saturating_sub(1));
			(quads.saturating_mul(4), quads.saturating_mul(6))
		},
		b"Extrusion" => {
			let (nc, ns) = (count(b"crossSection", 2, 5), count(b"spine", 3, 2));
			let sides = nc.saturating_sub(1).saturating_mul(ns.saturating_sub(1));
			let caps = nc.saturating_mul(2);
			(
				sides.saturating_mul(4).saturating_add(caps),
				sides
					.saturating_mul(6)
					.saturating_add(caps.saturating_mul(3)),
			)
		},
		b"Box" | b"Sphere" | b"Cylinder" | b"Cone" => PRIMITIVE_BUDGET,
		_ => (0, 0),
	}
}

/// `nums` as 3-vectors (a trailing partial tuple dropped).
fn vec3s(nums: &[f64]) -> Vec<Vec3> {
	nums
		.as_chunks::<3>()
		.0
		.iter()
		.map(|c| Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32))
		.collect()
}

/// `nums` as 2-vectors.
fn vec2s(nums: &[f64]) -> Vec<Vec2> {
	nums
		.as_chunks::<2>()
		.0
		.iter()
		.map(|c| Vec2::new(c[0] as f32, c[1] as f32))
		.collect()
}

/// An sRGB 0..=1 color as bytes.
fn rgba(c: &[f64; 3]) -> Rgba8 {
	let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
	Rgba8::new(channel(c[0]), channel(c[1]), channel(c[2]), 255)
}

/// The colors of a `Color` node.
fn colors_of(node: Option<&Node>) -> Option<Vec<Rgba8>> {
	let node = node.filter(|n| n.is(b"Color"))?;
	Some(
		node
			.nums(b"color")
			.0
			.as_chunks::<3>()
			.0
			.iter()
			.map(rgba)
			.collect(),
	)
}

/// The points of a `Coordinate` node.
fn points_of(node: Option<&Node>) -> Vec<Vec3> {
	node
		.filter(|n| n.is(b"Coordinate"))
		.map_or_else(Vec::new, |n| vec3s(n.nums(b"point").0))
}

/// A rotation from a VRML axis-angle (a zero axis: none).
pub fn rotation([x, y, z, angle]: [f32; 4]) -> Quat {
	let axis = Vec3::new(x, y, z);
	if axis.length_squared() > 0.0 {
		Quat::from_axis_angle(axis.normalize(), angle)
	} else {
		Quat::IDENTITY
	}
}

/// `v` as an index below `len`.
fn slot(v: f64, len: usize) -> Option<usize> {
	(v >= 0.0 && v.fract() == 0.0 && v < len as f64).then_some(v as usize)
}

/// The runs of `index` between −1 separators (empty ones dropped); the last
/// one without a separator only when `take_open`.
fn runs(index: &[f64], take_open: bool) -> Vec<Range<usize>> {
	let mut runs = Vec::new();
	let mut start = 0;
	for (pos, &v) in index.iter().enumerate() {
		if v < 0.0 {
			if pos > start {
				runs.push(start..pos);
			}
			start = pos + 1;
		}
	}
	if take_open && start < index.len() {
		runs.push(start..index.len());
	}
	runs
}

/// Which entry of an attribute a corner takes: per vertex, `attr_index` runs
/// parallel to the coordinate index (or the point index itself); per face,
/// `attr_index` has one entry per face (or the face ordinal).
fn pick(
	per_vertex: bool,
	attr_index: &[f64],
	pos: usize,
	face: usize,
	point: usize,
) -> Option<usize> {
	let i = match (per_vertex, attr_index.is_empty()) {
		(true, true) => return Some(point),
		(true, false) => *attr_index.get(pos)?,
		(false, true) => return Some(face),
		(false, false) => *attr_index.get(face)?,
	};
	slot(i, usize::MAX)
}

/// The VRML97 default texture mapping of an indexed face set over `points`
/// (those its faces use): the largest bounding-box extent runs along s, the
/// second along t, both scaled by the largest.
fn default_mapping(points: impl Iterator<Item = Vec3>) -> Mapping {
	let (min, max) = points
		.filter(|p| p.is_finite())
		.fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(p), hi.max(p)));
	let size = (max - min).max(Vec3::ZERO);
	let mut axes = [0, 1, 2];
	axes.sort_by(|&a, &b| size[b].total_cmp(&size[a]));
	let scale = if size[axes[0]] > 0.0 {
		1.0 / size[axes[0]]
	} else {
		0.0
	};
	Mapping { min, s: axes[0], t: axes[1], scale }
}

/// A default texture mapping ([`default_mapping`]).
struct Mapping {
	/// The bounding box's smallest corner.
	min:   Vec3,
	/// The axis along s.
	s:     usize,
	/// The axis along t.
	t:     usize,
	/// 1 / the largest extent (0 when flat).
	scale: f32,
}

impl Mapping {
	/// The texture coordinate of `p`.
	fn at(&self, p: Vec3) -> [f32; 2] {
		let (min, s, t) = (self.min, self.s, self.t);
		[(p[s] - min[s]) * self.scale, (p[t] - min[t]) * self.scale]
	}
}

/// `IndexedFaceSet`.
fn indexed_faces(node: &Node, textured: bool, partial: bool) -> (Polys, usize) {
	let points = points_of(node.child(b"coord"));
	let (index, closed) = node.nums(b"coordIndex");
	let colors = colors_of(node.child(b"color"));
	let color_per_vertex = node.flag(b"colorPerVertex", true);
	let color_index = node.nums(b"colorIndex").0;
	let normals = node
		.child(b"normal")
		.filter(|n| n.is(b"Normal"))
		.map(|n| vec3s(n.nums(b"vector").0));
	let normal_per_vertex = node.flag(b"normalPerVertex", true);
	let normal_index = node.nums(b"normalIndex").0;
	let tex = node
		.child(b"texCoord")
		.filter(|n| n.is(b"TextureCoordinate"))
		.map(|n| vec2s(n.nums(b"point").0));
	let tex_index = node.nums(b"texCoordIndex").0;
	let mut polys = Polys {
		colors: colors.is_some().then(Vec::new),
		normals: normals.is_some().then(Vec::new),
		uvs: textured.then(Vec::new),
		crease: node.float(b"creaseAngle", 0.0),
		ccw: node.flag(b"ccw", true),
		convex: node.flag(b"convex", true),
		solid: node.flag(b"solid", true),
		..Polys::default()
	};
	// Faces naming at least three existing points, with their ordinals.
	let all = runs(index, closed || !partial);
	let count = all.len();
	let faces: Vec<(usize, Range<usize>)> = all
		.into_iter()
		.enumerate()
		.filter(|(_, run)| {
			let ids = &index[run.clone()];
			ids.len() >= 3 && ids.iter().all(|&v| slot(v, points.len()).is_some())
		})
		.collect();
	let skipped = count - faces.len();
	let mapping = (textured && tex.is_none()).then(|| {
		let used = faces.iter().flat_map(|(_, run)| run.clone());
		default_mapping(used.map(|pos| points[index[pos] as usize]))
	});
	for (face, run) in faces {
		for pos in run.clone() {
			let point = index[pos] as usize;
			polys.corners.push(point as u32);
			if let (Some(out), Some(colors)) = (&mut polys.colors, &colors) {
				let at = pick(color_per_vertex, color_index, pos, face, point);
				out.push(at.and_then(|i| colors.get(i)).copied().unwrap_or(WHITE));
			}
			if let (Some(out), Some(normals)) = (&mut polys.normals, &normals) {
				let at = pick(normal_per_vertex, normal_index, pos, face, point);
				out.push(
					at.and_then(|i| normals.get(i))
						.copied()
						.unwrap_or(Vec3::ZERO),
				);
			}
			if let Some(out) = &mut polys.uvs {
				let uv = match &tex {
					Some(tex) => pick(true, tex_index, pos, face, point)
						.and_then(|i| tex.get(i))
						.map_or([0.0; 2], |v| v.to_array()),
					None => mapping.as_ref().map_or([0.0; 2], |m| m.at(points[point])),
				};
				out.push(uv);
			}
		}
		polys.sizes.push(run.len() as u32);
	}
	polys.points = points;
	(polys, skipped)
}

/// `IndexedLineSet`.
fn indexed_lines(node: &Node, partial: bool) -> (Strokes, usize) {
	let points = points_of(node.child(b"coord"));
	let (index, closed) = node.nums(b"coordIndex");
	let colors = colors_of(node.child(b"color"));
	let per_vertex = node.flag(b"colorPerVertex", true);
	let color_index = node.nums(b"colorIndex").0;
	let mut strokes = Strokes { colors: colors.is_some().then(Vec::new), ..Strokes::default() };
	let mut skipped = 0;
	for (line, run) in runs(index, closed || !partial).into_iter().enumerate() {
		let ids = &index[run.clone()];
		if ids.len() < 2 || ids.iter().any(|&v| slot(v, points.len()).is_none()) {
			skipped += 1;
			continue;
		}
		for pos in run.clone() {
			let point = index[pos] as usize;
			strokes.corners.push(point as u32);
			if let (Some(out), Some(colors)) = (&mut strokes.colors, &colors) {
				let at = pick(per_vertex, color_index, pos, line, point);
				out.push(at.and_then(|i| colors.get(i)).copied().unwrap_or(WHITE));
			}
		}
		strokes.sizes.push(run.len() as u32);
	}
	strokes.points = points;
	(strokes, skipped)
}

/// `PointSet`.
fn point_set(node: &Node) -> Dots {
	let points = points_of(node.child(b"coord"));
	let colors = colors_of(node.child(b"color")).map(|c| {
		(0..points.len())
			.map(|i| c.get(i).copied().unwrap_or(WHITE))
			.collect()
	});
	Dots { points, colors }
}

/// A primitive being tessellated: points carry their normal and texture
/// coordinate, which every corner on them takes.
struct Solid {
	/// The faces.
	polys:   Polys,
	/// Normal per point.
	normals: Vec<Vec3>,
	/// Texture coordinate per point.
	uvs:     Vec<[f32; 2]>,
}

impl Solid {
	/// An empty primitive.
	fn new(textured: bool) -> Self {
		let polys = Polys {
			normals: Some(Vec::new()),
			uvs: textured.then(Vec::new),
			ccw: true,
			convex: true,
			solid: true,
			..Polys::default()
		};
		Self { polys, normals: Vec::new(), uvs: Vec::new() }
	}

	/// Adds a point.
	fn point(&mut self, p: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
		self.polys.points.push(p);
		self.normals.push(normal);
		self.uvs.push(uv);
		self.polys.points.len() as u32 - 1
	}

	/// Adds a face over points `ids`.
	fn face(&mut self, ids: &[u32]) {
		for &id in ids {
			self.polys.corners.push(id);
			if let Some(normals) = &mut self.polys.normals {
				normals.push(self.normals[id as usize]);
			}
			if let Some(uvs) = &mut self.polys.uvs {
				uvs.push(self.uvs[id as usize]);
			}
		}
		self.polys.sizes.push(ids.len() as u32);
	}

	/// A surface of revolution around Y through `rings` (radius, y, t,
	/// profile normal (outward, up)), bottom to top. The seam is at −Z and s
	/// runs counterclockwise seen from above (VRML97 texture mapping).
	fn lathe(&mut self, rings: &[(f32, f32, f32, Vec2)]) {
		let base = self.polys.points.len() as u32;
		for &(r, y, t, n) in rings {
			for i in 0..=SEGMENTS {
				let (sin, cos) = (TAU * i as f32 / SEGMENTS as f32).sin_cos();
				let normal = Vec3::new(-n.x * sin, n.y, -n.x * cos).normalize_or_zero();
				self.point(Vec3::new(-r * sin, y, -r * cos), normal, [i as f32 / SEGMENTS as f32, t]);
			}
		}
		let width = SEGMENTS as u32 + 1;
		for k in 0..rings.len().saturating_sub(1) {
			for i in 0..SEGMENTS as u32 {
				let a = base + k as u32 * width + i;
				let d = a + width;
				let (b, c) = (a + 1, d + 1);
				if rings[k].0 == 0.0 {
					self.face(&[a, c, d]);
				} else if rings[k + 1].0 == 0.0 {
					self.face(&[a, b, c]);
				} else {
					self.face(&[a, b, c, d]);
				}
			}
		}
	}

	/// A cap of radius `r` at height `y`, facing up or down; textured as seen
	/// from outside with −Z (top) or +Z (bottom) up.
	fn disc(&mut self, r: f32, y: f32, up: bool) {
		if r <= 0.0 {
			return;
		}
		let normal = if up { Vec3::Y } else { Vec3::NEG_Y };
		let mut ids: Vec<u32> = (0..SEGMENTS)
			.map(|i| {
				let (sin, cos) = (TAU * i as f32 / SEGMENTS as f32).sin_cos();
				let (x, z) = (-r * sin, -r * cos);
				let t = if up {
					0.5 - z / (2.0 * r)
				} else {
					0.5 + z / (2.0 * r)
				};
				self.point(Vec3::new(x, y, z), normal, [0.5 + x / (2.0 * r), t])
			})
			.collect();
		if !up {
			ids.reverse();
		}
		self.face(&ids);
	}
}

/// `Box`.
fn cuboid(node: &Node, textured: bool) -> Polys {
	let half = Vec3::from(node.floats(b"size", [2.0; 3])) * 0.5;
	let mut solid = Solid::new(textured);
	// (outward normal, texture right, texture up), each seen from outside.
	let sides = [
		(Vec3::Z, Vec3::X, Vec3::Y),
		(Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
		(Vec3::NEG_X, Vec3::Z, Vec3::Y),
		(Vec3::X, Vec3::NEG_Z, Vec3::Y),
		(Vec3::Y, Vec3::X, Vec3::NEG_Z),
		(Vec3::NEG_Y, Vec3::X, Vec3::Z),
	];
	for (n, u, v) in sides {
		let ids = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(su, sv)| {
			solid.point((n + u * su + v * sv) * half, n, [
				f32::midpoint(su, 1.0),
				f32::midpoint(sv, 1.0),
			])
		});
		solid.face(&ids);
	}
	solid.polys
}

/// `Sphere`.
fn sphere(node: &Node, textured: bool) -> Polys {
	let radius = node.float(b"radius", 1.0);
	let mut solid = Solid::new(textured);
	let rings: Vec<(f32, f32, f32, Vec2)> = (0..=RINGS)
		.map(|k| {
			let phi = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * k as f32 / RINGS as f32;
			let (sin, cos) = phi.sin_cos();
			let cos = if k == 0 || k == RINGS { 0.0 } else { cos };
			(radius * cos, radius * sin, k as f32 / RINGS as f32, Vec2::new(cos, sin))
		})
		.collect();
	solid.lathe(&rings);
	solid.polys
}

/// `Cylinder`.
fn cylinder(node: &Node, textured: bool) -> Polys {
	let r = node.float(b"radius", 1.0);
	let h = node.float(b"height", 2.0) * 0.5;
	let mut solid = Solid::new(textured);
	if node.flag(b"side", true) {
		solid.lathe(&[(r, -h, 0.0, Vec2::X), (r, h, 1.0, Vec2::X)]);
	}
	if node.flag(b"top", true) {
		solid.disc(r, h, true);
	}
	if node.flag(b"bottom", true) {
		solid.disc(r, -h, false);
	}
	solid.polys
}

/// `Cone`.
fn cone(node: &Node, textured: bool) -> Polys {
	let r = node.float(b"bottomRadius", 1.0);
	let height = node.float(b"height", 2.0);
	let h = height * 0.5;
	let mut solid = Solid::new(textured);
	if node.flag(b"side", true) {
		let n = Vec2::new(height, r);
		solid.lathe(&[(r, -h, 0.0, n), (0.0, h, 1.0, n)]);
	}
	if node.flag(b"bottom", true) {
		solid.disc(r, -h, false);
	}
	solid.polys
}

/// `ElevationGrid`: heights over an x/z grid, None when malformed.
fn elevation_grid(node: &Node, textured: bool) -> Option<Polys> {
	let xd = usize::try_from(node.int(b"xDimension", 0)).ok()?;
	let zd = usize::try_from(node.int(b"zDimension", 0)).ok()?;
	let heights = node.nums(b"height").0;
	if xd < 2 || zd < 2 || xd.checked_mul(zd)? > MAX_POINTS || heights.len() < xd * zd {
		return None;
	}
	let (xs, zs) = (node.float(b"xSpacing", 1.0), node.float(b"zSpacing", 1.0));
	let colors = colors_of(node.child(b"color"));
	let color_per_vertex = node.flag(b"colorPerVertex", true);
	let normals = node
		.child(b"normal")
		.filter(|n| n.is(b"Normal"))
		.map(|n| vec3s(n.nums(b"vector").0));
	let normal_per_vertex = node.flag(b"normalPerVertex", true);
	let tex = node
		.child(b"texCoord")
		.filter(|n| n.is(b"TextureCoordinate"))
		.map(|n| vec2s(n.nums(b"point").0));
	let mut polys = Polys {
		points: (0..zd)
			.flat_map(|z| (0..xd).map(move |x| (x, z)))
			.map(|(x, z)| Vec3::new(x as f32 * xs, heights[x + z * xd] as f32, z as f32 * zs))
			.collect(),
		colors: colors.is_some().then(Vec::new),
		normals: normals.is_some().then(Vec::new),
		uvs: textured.then(Vec::new),
		crease: node.float(b"creaseAngle", 0.0),
		ccw: node.flag(b"ccw", true),
		convex: true,
		solid: node.flag(b"solid", true),
		..Polys::default()
	};
	for z in 0..zd - 1 {
		for x in 0..xd - 1 {
			let quad = x + z * (xd - 1);
			let a = x + z * xd;
			for point in [a, a + xd, a + xd + 1, a + 1] {
				polys.corners.push(point as u32);
				if let (Some(out), Some(colors)) = (&mut polys.colors, &colors) {
					let at = if color_per_vertex { point } else { quad };
					out.push(colors.get(at).copied().unwrap_or(WHITE));
				}
				if let (Some(out), Some(normals)) = (&mut polys.normals, &normals) {
					let at = if normal_per_vertex { point } else { quad };
					out.push(normals.get(at).copied().unwrap_or(Vec3::ZERO));
				}
				if let Some(out) = &mut polys.uvs {
					let (px, pz) = (point % xd, point / xd);
					let uv = match &tex {
						Some(tex) => tex.get(point).map_or([0.0; 2], |v| v.to_array()),
						None => [px as f32 / (xd - 1) as f32, pz as f32 / (zd - 1) as f32],
					};
					out.push(uv);
				}
			}
			polys.sizes.push(4);
		}
	}
	Some(polys)
}

/// Fractions of the cumulative length along `points` (by index when it has
/// no length).
fn arc_fractions<T: Copy>(points: &[T], distance: impl Fn(T, T) -> f32) -> Vec<f32> {
	let mut acc = vec![0.0f32];
	for w in points.windows(2) {
		let last = acc[acc.len() - 1];
		acc.push(last + distance(w[0], w[1]));
	}
	let total = acc[acc.len() - 1];
	let n = (points.len().max(2) - 1) as f32;
	acc.iter()
		.enumerate()
		.map(|(i, &d)| if total > 0.0 { d / total } else { i as f32 / n })
		.collect()
}

/// The spine-aligned cross-section planes of an extrusion (VRML97): columns
/// X, Y (along the spine), Z (the spine's bend normal).
fn spine_frames(spine: &[Vec3], closed: bool) -> Vec<Mat3> {
	let n = spine.len();
	let mut y: Vec<Vec3> = (0..n)
		.map(|i| {
			let d = if closed && (i == 0 || i == n - 1) {
				spine[1] - spine[n - 2]
			} else if i == 0 {
				spine[1] - spine[0]
			} else if i == n - 1 {
				spine[n - 1] - spine[n - 2]
			} else {
				spine[i + 1] - spine[i - 1]
			};
			d.normalize_or_zero()
		})
		.collect();
	let mut z: Vec<Vec3> = (0..n)
		.map(|i| {
			let v = if i == 0 || i == n - 1 {
				if closed && n > 2 {
					(spine[1] - spine[0]).cross(spine[n - 2] - spine[0])
				} else {
					Vec3::ZERO
				}
			} else {
				(spine[i + 1] - spine[i]).cross(spine[i - 1] - spine[i])
			};
			v.normalize_or_zero()
		})
		.collect();
	if z.iter().all(|v| *v == Vec3::ZERO) {
		// A collinear spine: the Y = 0 plane turned from +Y to the spine.
		let dir = spine
			.windows(2)
			.map(|w| (w[1] - w[0]).normalize_or_zero())
			.find(|d| *d != Vec3::ZERO)
			.unwrap_or(Vec3::Y);
		return vec![Mat3::from_quat(Quat::from_rotation_arc(Vec3::Y, dir)); n];
	}
	fill_gaps(&mut z);
	fill_gaps(&mut y);
	for i in 1..n {
		if z[i].dot(z[i - 1]) < 0.0 {
			z[i] = -z[i];
		}
	}
	y.iter()
		.zip(&z)
		.map(|(&y, &z)| {
			let y = if y == Vec3::ZERO { Vec3::Y } else { y };
			let x = y.cross(z).normalize_or(y.any_orthonormal_vector());
			Mat3::from_cols(x, y, x.cross(y))
		})
		.collect()
}

/// Zero vectors take the previous non-zero one (leading ones the next).
fn fill_gaps(v: &mut [Vec3]) {
	for i in 1..v.len() {
		if v[i] == Vec3::ZERO {
			v[i] = v[i - 1];
		}
	}
	for i in (0..v.len().saturating_sub(1)).rev() {
		if v[i] == Vec3::ZERO {
			v[i] = v[i + 1];
		}
	}
}

/// `Extrusion`: the cross-section swept along the spine, scaled and
/// oriented per spine point, with caps (also on a closed spine, VRML97
/// §6.18.5; triangulated as possibly concave); None when malformed. A
/// closed cross-section's last point and a closed spine's last ring weld to
/// the first ones for smoothing, keeping their own texture coordinates.
fn extrusion(node: &Node, textured: bool) -> Option<Polys> {
	let cross = if node.has(b"crossSection") {
		vec2s(node.nums(b"crossSection").0)
	} else {
		[[1.0, 1.0], [1.0, -1.0], [-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]]
			.map(Vec2::from)
			.to_vec()
	};
	let spine = if node.has(b"spine") {
		vec3s(node.nums(b"spine").0)
	} else {
		vec![Vec3::ZERO, Vec3::Y]
	};
	let (nc, ns) = (cross.len(), spine.len());
	if nc < 2 || ns < 2 || nc.checked_mul(ns)? > MAX_POINTS {
		return None;
	}
	let scales = vec2s(node.nums(b"scale").0);
	let orientations: Vec<Quat> = node
		.nums(b"orientation")
		.0
		.as_chunks::<4>()
		.0
		.iter()
		.map(|c| rotation(c.map(|v| v as f32)))
		.collect();
	let scale = |i: usize| {
		scales
			.get(i)
			.or_else(|| scales.last())
			.copied()
			.unwrap_or(Vec2::ONE)
	};
	let orient = |i: usize| {
		orientations
			.get(i)
			.or_else(|| orientations.last())
			.copied()
			.unwrap_or(Quat::IDENTITY)
	};
	let closed_spine = spine[0].distance(spine[ns - 1]) <= 1e-6 * (1.0 + spine[0].length());
	let closed_cross = cross[0].distance(cross[nc - 1]) <= 1e-6 * (1.0 + cross[0].length());
	let frames = spine_frames(&spine, closed_spine);
	let mut polys = Polys {
		points: Vec::with_capacity(nc * ns),
		uvs: textured.then(Vec::new),
		crease: node.float(b"creaseAngle", 0.0),
		ccw: node.flag(b"ccw", true),
		convex: false,
		solid: node.flag(b"solid", true),
		..Polys::default()
	};
	for (i, &s) in spine.iter().enumerate() {
		let (k, o, frame) = (scale(i), orient(i), frames[i]);
		for c in &cross {
			polys
				.points
				.push(s + frame * (o * Vec3::new(c.x * k.x, 0.0, c.y * k.y)));
		}
	}
	if closed_cross || closed_spine {
		let points = &polys.points;
		let same =
			|a: usize, b: usize| points[a].distance(points[b]) <= 1e-5 * (1.0 + points[a].length());
		let mut weld: Vec<u32> = (0..points.len() as u32).collect();
		if closed_cross {
			for i in 0..ns {
				let (first, last) = (i * nc, i * nc + nc - 1);
				if same(first, last) {
					weld[last] = first as u32;
				}
			}
		}
		if closed_spine {
			let last = (ns - 1) * nc;
			for j in 0..nc {
				if same(j, last + j) {
					weld[last + j] = weld[j];
				}
			}
		}
		polys.weld = Some(weld);
	}
	let u = arc_fractions(&cross, |a, b| a.distance(b));
	let v = arc_fractions(&spine, |a, b| a.distance(b));
	let face = |polys: &mut Polys, corners: &[(usize, [f32; 2])]| {
		for &(p, uv) in corners {
			polys.corners.push(p as u32);
			if let Some(uvs) = &mut polys.uvs {
				uvs.push(uv);
			}
		}
		polys.sizes.push(corners.len() as u32);
	};
	for i in 0..ns - 1 {
		for j in 0..nc - 1 {
			let id = |i: usize, j: usize| (i * nc + j, [u[j], v[i]]);
			face(&mut polys, &[id(i, j), id(i, j + 1), id(i + 1, j + 1), id(i + 1, j)]);
		}
	}
	let ring = if closed_cross { nc - 1 } else { nc };
	if ring >= 3 {
		let (min, max) = cross[..ring]
			.iter()
			.fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), &c| {
				(lo.min(c), hi.max(c))
			});
		let size = (max - min).max_element();
		let cap_uv = |c: Vec2| {
			if size > 0.0 {
				((c - min) / size).to_array()
			} else {
				[0.0; 2]
			}
		};
		if node.flag(b"beginCap", true) {
			let corners: Vec<_> = (0..ring).rev().map(|j| (j, cap_uv(cross[j]))).collect();
			face(&mut polys, &corners);
		}
		if node.flag(b"endCap", true) {
			let corners: Vec<_> = (0..ring)
				.map(|j| ((ns - 1) * nc + j, cap_uv(cross[j])))
				.collect();
			face(&mut polys, &corners);
		}
	}
	Some(polys)
}
