//! VRML97 (VRML 2.0, UTF-8) scenes, and X3D ClassicVRML files using the same
//! nodes, into a [`Mesh`].
//!
//! The file parses into a node tree (`syntax`; `PROTO` instances become their
//! body's first node with the instance's field values), then the scene graph
//! is walked: `Transform` (full VRML97 composition), `Group`, `Anchor`,
//! `Billboard` and `Collision` as groups, `Switch` (the chosen child), `LOD`
//! (the first level). Each `Shape`'s geometry (`geometry`) is transformed into
//! the shared vertex arrays; normals (given, or generated per `creaseAngle`
//! in the geometry's own coordinates) go through the inverse transpose.
//! Faces of `convex FALSE` sets and extrusion caps are triangulated as
//! possibly concave, others fanned. The first `Viewpoint` met (under its
//! transforms) is [`Mesh::viewpoint`]; each `Inline` with a local url
//! becomes one of [`Mesh::inlines`] (the viewer loads them).
//!
//! Materials: a `Shape` with a `Material` becomes a lit material (diffuse,
//! specular, shininess · 128, 1 − transparency, emissive); its `Color` node
//! replaces the diffuse color (the diffuse becomes white, as VRML97 lighting
//! prescribes). Without a `Material` lighting is off: a white unlit material,
//! its colors as written. Lines and points are unlit in their emissive color
//! (or their `Color` node). `solid` faces (and the closed primitives) are
//! one-sided. Materials that look the same are shared, so shapes sharing a
//! look merge into one part; the name is the `Material`'s `DEF` name, else
//! `vrml<N>`.
//!
//! Textures: an `ImageTexture`'s urls that are not `http(s):` (as written, in
//! order), or a `PixelTexture`'s image, with `repeatS`/`repeatT` FALSE
//! clamping; the material keeps its authored diffuse and transparency and
//! the map composes per VRML97 ([`Blend::Vrml`]) once the image loads. An
//! `Appearance.textureTransform` moves every texture coordinate.
//!
//! Budgets: every node visit, shape, vertex and index counts against the
//! scene's limits (checked before geometry is built); past one the walk
//! stops, keeping what it emitted, and counts a skip. Non-finite positions,
//! normals or texture coordinates (numbers beyond `f32`, degenerate
//! transforms) skip the faces, lines or points they touch.
//!
//! Streaming (partial input): what has arrived is evaluated; indexed sets
//! keep the faces and polylines their −1 closed, other geometry, textures,
//! viewpoints and inlines appear once their `}` arrived. Stats: `faces`
//! counts source faces and the faces of tessellated primitives.

mod geometry;
mod syntax;
#[cfg(test)]
mod tests;

use std::{
	f32::consts::{FRAC_PI_4, PI},
	hash::{Hash, Hasher},
	sync::Arc,
};

use glam::{Affine2, Mat3, Mat4, Vec2, Vec3};
use rustc_hash::{FxHashMap, FxHasher};
use stencil_color::Rgba8;

use self::{
	geometry::{Dots, Geometry, Polys, Strokes, WHITE, rotation},
	syntax::Node,
};
use crate::{
	Blend, Error, Inline, Input, Map, MapSource, Material, Mesh, Pixels, Primitive, Stats,
	Viewpoint, Wrap, mesh::Groups, polygon::Triangulator,
};

/// Most vertices a scene emits (`USE` can multiply geometry).
const MAX_VERTICES: usize = 1 << 24;
/// Most indices a scene emits.
const MAX_INDICES: usize = 1 << 26;
/// Most shapes a scene instantiates (`USE` of `USE` doubles them per level).
const MAX_SHAPES: usize = 1 << 18;
/// Most nodes the scene walk visits (`USE` of `USE` of empty groups doubles
/// the work without emitting anything).
const MAX_VISITS: usize = 1 << 20;
/// Most pixels a `PixelTexture` holds.
const MAX_PIXELS: u64 = 1 << 24;
/// Faces sharing an edge beyond this many smooth only with their
/// neighbors in edge order (non-manifold input stays linear).
const MAX_EDGE_FAN: usize = 4;

/// A VRML version a header line names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
	/// `#VRML V1.0`: not supported.
	One,
	/// `#VRML V2.0` (VRML97).
	Two,
	/// `#X3D V3.x` or `#X3D V4.x`: X3D's ClassicVRML encoding, read as
	/// VRML97 (X3D-only nodes count as unknown).
	X3d,
}

/// The version the `#VRML` or `#X3D` header at the start of `head` names.
pub fn header(head: &[u8]) -> Option<Version> {
	let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
	if head.starts_with(b"#VRML V2.0") {
		Some(Version::Two)
	} else if head.starts_with(b"#VRML V1.0") {
		Some(Version::One)
	} else if head.starts_with(b"#X3D V3.") || head.starts_with(b"#X3D V4.") {
		Some(Version::X3d)
	} else {
		None
	}
}

/// Parses VRML97 `bytes` (a header is optional).
pub fn parse(bytes: &[u8], input: Input) -> Result<Mesh, Error> {
	if header(bytes) == Some(Version::One) {
		return Err(Error::Unsupported("VRML 1.0".to_owned()));
	}
	let parsed = syntax::parse(bytes, input);
	let mut scene =
		Scene { partial: input == Input::Partial, skipped: parsed.skipped, ..Scene::default() };
	for root in &parsed.roots {
		scene.walk(root, Mat4::IDENTITY, 0);
	}
	Ok(scene.finish())
}

/// The mesh being emitted.
#[derive(Default)]
struct Scene {
	/// The input is a growing prefix.
	partial:     bool,
	/// Positions.
	positions:   Vec<[f32; 3]>,
	/// Normals (zero: flat).
	normals:     Vec<[f32; 3]>,
	/// Colors (white where none).
	colors:      Vec<Rgba8>,
	/// Whether any vertex has a color.
	any_color:   bool,
	/// Texture coordinates (zero where none).
	uvs:         Vec<[f32; 2]>,
	/// Whether any vertex has a texture coordinate.
	any_uv:      bool,
	/// Index runs per (primitive, material).
	groups:      Groups,
	/// Indices emitted.
	indices:     usize,
	/// Materials.
	materials:   Vec<Material>,
	/// Materials by [`look_hash`] (candidates; `same_look` decides).
	looks:       FxHashMap<u64, Vec<usize>>,
	/// Decoded `PixelTexture` images by node address (`USE` shares one).
	pixels:      FxHashMap<usize, Option<Arc<Pixels>>>,
	/// Polygon triangulation scratch.
	triangulate: Triangulator,
	/// Faces emitted.
	faces:       usize,
	/// Triangles emitted.
	triangles:   usize,
	/// Segments emitted.
	lines:       usize,
	/// Points emitted.
	points:      usize,
	/// Constructs skipped.
	skipped:     usize,
	/// Shapes instantiated.
	shapes:      usize,
	/// Nodes visited.
	visits:      usize,
	/// The first `Viewpoint`.
	viewpoint:   Option<Viewpoint>,
	/// `Inline` scenes to load.
	inlines:     Vec<Inline>,
	/// A budget ran out: the walk stops.
	full:        bool,
}

impl Scene {
	/// Emits `node` and its descendants under `m`.
	fn walk(&mut self, node: &Node, m: Mat4, depth: usize) {
		if self.full {
			return;
		}
		self.visits += 1;
		if self.visits > MAX_VISITS || depth > 2 * syntax::MAX_DEPTH {
			self.full |= self.visits > MAX_VISITS;
			self.skipped += 1;
			return;
		}
		let children = |name: &[u8]| node.children(name);
		match node.kind {
			b"Transform" => {
				let m = m * transform(node);
				for child in children(b"children") {
					self.walk(child, m, depth + 1);
				}
			},
			b"Group" | b"Anchor" | b"Billboard" | b"Collision" => {
				for child in children(b"children") {
					self.walk(child, m, depth + 1);
				}
			},
			b"Switch" => {
				let which = usize::try_from(node.int(b"whichChoice", -1)).ok();
				if let Some(child) = which.and_then(|w| children(b"choice").get(w)) {
					self.walk(child, m, depth + 1);
				}
			},
			b"LOD" => {
				if let Some(child) = children(b"level").first() {
					self.walk(child, m, depth + 1);
				}
			},
			b"Shape" => self.shape(node, m),
			b"Viewpoint" => self.viewpoint(node, m),
			b"Inline" => self.inline(node, m),
			_ => {},
		}
	}

	/// Takes the first `Viewpoint` (once its `}` arrived) as the author's
	/// camera.
	fn viewpoint(&mut self, node: &Node, m: Mat4) {
		if self.viewpoint.is_some() || (self.partial && !node.closed) {
			return;
		}
		let position = m.transform_point3(Vec3::from(node.floats(b"position", [0.0, 0.0, 10.0])));
		let orientation = rotation(node.floats(b"orientation", [0.0, 0.0, 1.0, 0.0]));
		let linear = Mat3::from_mat4(m);
		let direction = (linear * (orientation * Vec3::NEG_Z)).normalize_or(Vec3::NEG_Z);
		let up = (linear * (orientation * Vec3::Y)).normalize_or(Vec3::Y);
		let fov = node.float(b"fieldOfView", FRAC_PI_4);
		let fov = if fov > 0.0 && fov < PI {
			fov
		} else {
			FRAC_PI_4
		};
		if position.is_finite() {
			self.viewpoint = Some(Viewpoint {
				position: position.to_array(),
				direction: direction.to_array(),
				up: up.to_array(),
				fov,
				ortho: None,
			});
		}
	}

	/// Lists an `Inline`'s local urls (once its `}` arrived) under `m`.
	fn inline(&mut self, node: &Node, m: Mat4) {
		if self.partial && !node.closed {
			return;
		}
		let urls: Vec<String> = node
			.strs(b"url")
			.iter()
			.filter(|url| !remote(url))
			.cloned()
			.collect();
		if !urls.is_empty() && m.is_finite() {
			self.inlines.push(Inline { urls, transform: m });
		}
	}

	/// Emits a `Shape`.
	fn shape(&mut self, node: &Node, m: Mat4) {
		let Some(geometry) = node.child(b"geometry") else {
			return;
		};
		self.shapes += 1;
		if self.shapes > MAX_SHAPES {
			self.full = true;
			self.skipped += 1;
			return;
		}
		let (vertices, indices) = geometry::estimate(geometry);
		if !self.fits(vertices, indices) {
			return;
		}
		let appearance = node.child(b"appearance").filter(|a| a.is(b"Appearance"));
		let map = appearance.and_then(|a| self.texture(a));
		let (built, skipped) = geometry::build(geometry, map.is_some(), self.partial);
		self.skipped += skipped;
		let Some(mut built) = built else { return };
		let moved = appearance
			.and_then(|a| a.child(b"textureTransform"))
			.filter(|t| t.is(b"TextureTransform"));
		if let (Some(t), Geometry::Polys(Polys { uvs: Some(uvs), .. })) = (moved, &mut built) {
			let t = texture_transform(t);
			for uv in uvs {
				*uv = t.transform_point2(Vec2::from(*uv)).to_array();
			}
		}
		let material = appearance
			.and_then(|a| a.child(b"material"))
			.filter(|m| m.is(b"Material"));
		let id = self.material(material, &built, map);
		match built {
			Geometry::Polys(polys) => self.polys(polys, m, id),
			Geometry::Strokes(strokes) => self.strokes(strokes, m, id),
			Geometry::Dots(dots) => self.dots(dots, m, id),
		}
	}

	/// The map of an `Appearance`'s texture: an `ImageTexture` with a local
	/// url, or a `PixelTexture` with an image.
	fn texture(&mut self, appearance: &Node) -> Option<Map> {
		let texture = appearance.child(b"texture")?;
		let source = match texture.kind {
			b"ImageTexture" => {
				let urls: Vec<String> = texture
					.strs(b"url")
					.iter()
					.filter(|url| !remote(url))
					.cloned()
					.collect();
				if urls.is_empty() {
					return None;
				}
				MapSource::Files(urls)
			},
			b"PixelTexture" => MapSource::Pixels(self.pixel_texture(texture)?),
			_ => return None,
		};
		let wrap = |repeat: bool| if repeat { Wrap::Repeat } else { Wrap::Clamp };
		Some(Map {
			wrap: [wrap(texture.flag(b"repeatS", true)), wrap(texture.flag(b"repeatT", true))],
			blend: Blend::Vrml,
			..Map::new(source)
		})
	}

	/// The image of `PixelTexture` `node` (decoded once per node; a
	/// malformed one is counted once); None when it has none (yet).
	fn pixel_texture(&mut self, node: &Node) -> Option<Arc<Pixels>> {
		let key = std::ptr::from_ref(node) as usize;
		if let Some(cached) = self.pixels.get(&key) {
			return cached.clone();
		}
		let image = if self.partial && !node.closed {
			None
		} else if let Ok(image) = pixels(node.nums(b"image").0) {
			image.map(Arc::new)
		} else {
			self.skipped += 1;
			None
		};
		self.pixels.insert(key, image.clone());
		image
	}

	/// The material of a shape with `Material` `node` (None: lighting off)
	/// drawing `geometry` with `map`, shared with an equal one.
	fn material(&mut self, node: Option<&Node>, geometry: &Geometry, map: Option<Map>) -> usize {
		let colored = geometry.colored();
		let surface = matches!(geometry, Geometry::Polys(_));
		let mut look = Material::named(String::new());
		look.defined = true;
		look.one_sided = matches!(geometry, Geometry::Polys(p) if p.solid);
		let unit = |c: [f32; 3]| c.map(|v| v.clamp(0.0, 1.0));
		match node {
			None => {
				look.unlit = true;
				look.diffuse = Some([1.0; 3]);
			},
			Some(mat) => {
				let emissive = unit(mat.floats(b"emissiveColor", [0.0; 3]));
				look.emissive = (emissive != [0.0; 3]).then_some(emissive);
				look.opacity = (1.0 - mat.float(b"transparency", 0.0)).clamp(0.0, 1.0);
				if surface {
					let diffuse = unit(mat.floats(b"diffuseColor", [0.8; 3]));
					look.diffuse = Some(if colored { [1.0; 3] } else { diffuse });
					look.specular = Some(unit(mat.floats(b"specularColor", [0.0; 3])));
					look.shininess = Some(mat.float(b"shininess", 0.2).clamp(0.0, 1.0) * 128.0);
				} else {
					look.unlit = true;
					look.diffuse = Some(if colored { [1.0; 3] } else { emissive });
				}
			},
		}
		if surface {
			look.diffuse_map = map;
		}
		let hash = look_hash(&look);
		if let Some(ids) = self.looks.get(&hash)
			&& let Some(&id) = ids.iter().find(|&&id| self.materials[id].same_look(&look))
		{
			return id;
		}
		look.name = match node.and_then(|m| m.def) {
			Some(def) => String::from_utf8_lossy(def).into_owned(),
			None => format!("vrml{}", self.materials.len()),
		};
		let id = self.materials.len();
		self.materials.push(look);
		self.looks.entry(hash).or_default().push(id);
		id
	}

	/// Whether `vertices` more vertices and `indices` more indices fit the
	/// budget (counting a skip and stopping the walk when not).
	const fn fits(&mut self, vertices: usize, indices: usize) -> bool {
		let fits = self.positions.len().saturating_add(vertices) <= MAX_VERTICES
			&& self.indices.saturating_add(indices) <= MAX_INDICES;
		if !fits {
			self.full = true;
			self.skipped += 1;
		}
		fits
	}

	/// Adds a vertex.
	fn vertex(&mut self, p: Vec3, n: Vec3, color: Option<Rgba8>, uv: Option<[f32; 2]>) -> u32 {
		let id = self.positions.len() as u32;
		self.positions.push(p.to_array());
		self.normals.push(n.to_array());
		self.colors.push(color.unwrap_or(WHITE));
		self.any_color |= color.is_some();
		self.uvs.push(uv.unwrap_or_default());
		self.any_uv |= uv.is_some();
		id
	}

	/// Emits faces under `m`; faces with a non-finite position, normal or
	/// texture coordinate, or (triangulated) without area, are skipped.
	fn polys(&mut self, mut p: Polys, m: Mat4, material: usize) {
		let bound: usize = p.sizes.iter().map(|&s| s as usize - 2).sum();
		if p.sizes.is_empty() || !self.fits(p.corners.len(), bound * 3) {
			return;
		}
		let linear = Mat3::from_mat4(m);
		let mirrored = linear.determinant() < 0.0;
		if !p.ccw ^ mirrored {
			let mut start = 0;
			for &size in &p.sizes {
				let run = start..start + size as usize;
				p.corners[run.clone()].reverse();
				if let Some(c) = &mut p.colors {
					c[run.clone()].reverse();
				}
				if let Some(c) = &mut p.uvs {
					c[run.clone()].reverse();
				}
				if let Some(c) = &mut p.normals {
					c[run.clone()].reverse();
				}
				start = run.end;
			}
		}
		let world: Vec<Vec3> = p.points.iter().map(|&q| m.transform_point3(q)).collect();
		let to_world = normal_matrix(linear);
		let normals: Vec<Vec3> = match &p.normals {
			Some(given) => given
				.iter()
				.map(|&n| {
					if n.is_finite() {
						(to_world * n).normalize_or_zero()
					} else {
						Vec3::NAN
					}
				})
				.collect(),
			None if p.crease > 0.0 => {
				// Stored windings face the front in world space; mirrored, they
				// face the back locally.
				let front = if mirrored { -1.0 } else { 1.0 };
				crease_normals(&p.points, p.weld.as_deref(), &p.corners, &p.sizes, p.crease)
					.into_iter()
					.map(|n| (to_world * (n * front)).normalize_or_zero())
					.collect()
			},
			None => vec![Vec3::ZERO; p.corners.len()],
		};
		let mut seen: FxHashMap<[u32; 7], u32> = FxHashMap::default();
		let mut ids = Vec::new();
		let mut flat: Vec<[f32; 3]> = Vec::new();
		let mut tris: Vec<u32> = Vec::new();
		let (mut faces, mut triangles) = (0, 0);
		let mut start = 0;
		for &size in &p.sizes {
			let run = start..start + size as usize;
			start = run.end;
			let finite = run.clone().all(|k| {
				world[p.corners[k] as usize].is_finite()
					&& normals[k].is_finite()
					&& p
						.uvs
						.as_ref()
						.is_none_or(|uvs| uvs[k].iter().all(|c| c.is_finite()))
			});
			if !finite {
				self.skipped += 1;
				continue;
			}
			tris.clear();
			let count = if p.convex {
				for i in 1..size - 1 {
					tris.extend([0, i, i + 1]);
				}
				size as usize - 2
			} else {
				flat.clear();
				flat.extend(run.clone().map(|k| world[p.corners[k] as usize].to_array()));
				self.triangulate.run(&flat, &mut tris)
			};
			if count == 0 {
				self.skipped += 1;
				continue;
			}
			ids.clear();
			for k in run {
				let point = p.corners[k];
				let color = p.colors.as_ref().map(|c| c[k]);
				let uv = p.uvs.as_ref().map(|c| c[k]);
				let n = normals[k];
				let [u, v] = uv.unwrap_or_default().map(f32::to_bits);
				let key = [
					point,
					color.map_or(0, |c| u32::from_ne_bytes(c.0)),
					u,
					v,
					n.x.to_bits(),
					n.y.to_bits(),
					n.z.to_bits(),
				];
				let id = if let Some(&id) = seen.get(&key) {
					id
				} else {
					let id = self.vertex(world[point as usize], n, color, uv);
					seen.insert(key, id);
					id
				};
				ids.push(id);
			}
			self
				.groups
				.target(Primitive::Triangles, Some(material))
				.extend(tris.iter().map(|&c| ids[c as usize]));
			faces += 1;
			triangles += count;
		}
		self.faces += faces;
		self.triangles += triangles;
		self.indices += triangles * 3;
	}

	/// Emits polylines under `m`; polylines through a non-finite position
	/// are skipped.
	fn strokes(&mut self, s: Strokes, m: Mat4, material: usize) {
		let segments: usize = s.sizes.iter().map(|&n| n as usize - 1).sum();
		if s.sizes.is_empty() || !self.fits(s.corners.len(), segments * 2) {
			return;
		}
		let world: Vec<Vec3> = s.points.iter().map(|&q| m.transform_point3(q)).collect();
		let mut seen: FxHashMap<[u32; 2], u32> = FxHashMap::default();
		let mut ids = Vec::new();
		let mut emitted = 0;
		let mut start = 0;
		for &size in &s.sizes {
			let run = start..start + size as usize;
			start = run.end;
			if !run
				.clone()
				.all(|k| world[s.corners[k] as usize].is_finite())
			{
				self.skipped += 1;
				continue;
			}
			ids.clear();
			for k in run {
				let point = s.corners[k];
				let color = s.colors.as_ref().map(|c| c[k]);
				let key = [point, color.map_or(0, |c| u32::from_ne_bytes(c.0))];
				let id = if let Some(&id) = seen.get(&key) {
					id
				} else {
					let id = self.vertex(world[point as usize], Vec3::ZERO, color, None);
					seen.insert(key, id);
					id
				};
				ids.push(id);
			}
			let target = self.groups.target(Primitive::Lines, Some(material));
			for pair in ids.windows(2) {
				target.extend_from_slice(pair);
			}
			emitted += size as usize - 1;
		}
		self.lines += emitted;
		self.indices += emitted * 2;
	}

	/// Emits points under `m`; non-finite ones are skipped.
	fn dots(&mut self, d: Dots, m: Mat4, material: usize) {
		let n = d.points.len();
		if n == 0 || !self.fits(n, n) {
			return;
		}
		let mut ids = Vec::with_capacity(n);
		for (i, &p) in d.points.iter().enumerate() {
			let p = m.transform_point3(p);
			if !p.is_finite() {
				self.skipped += 1;
				continue;
			}
			let color = d.colors.as_ref().map(|c| c[i]);
			ids.push(self.vertex(p, Vec3::ZERO, color, None));
		}
		self.points += ids.len();
		self.indices += ids.len();
		self
			.groups
			.target(Primitive::Points, Some(material))
			.extend_from_slice(&ids);
	}

	/// The mesh.
	fn finish(self) -> Mesh {
		let (indices, parts) = self.groups.finish();
		let stats = Stats {
			vertices:  self.positions.len(),
			faces:     self.faces,
			triangles: self.triangles,
			lines:     self.lines,
			points:    self.points,
			skipped:   self.skipped,
		};
		Mesh {
			positions: self.positions,
			normals: self.normals,
			colors: self.any_color.then_some(self.colors),
			uvs: self.any_uv.then_some(self.uvs),
			indices,
			parts,
			materials: self.materials,
			viewpoint: self.viewpoint,
			inlines: self.inlines,
			stats,
			..Mesh::default()
		}
	}
}

/// A hash of every property `Material::same_look` compares (an embedded
/// image by its size only; `same_look` tells equal hashes apart).
fn look_hash(m: &Material) -> u64 {
	// −0 and 0 look the same.
	let bits = |v: f32| (v + 0.0).to_bits();
	let mut h = FxHasher::default();
	m.defined.hash(&mut h);
	m.diffuse.map(|c| c.map(bits)).hash(&mut h);
	m.specular.map(|c| c.map(bits)).hash(&mut h);
	m.shininess.map(bits).hash(&mut h);
	bits(m.opacity).hash(&mut h);
	m.emissive.map(|c| c.map(bits)).hash(&mut h);
	m.unlit.hash(&mut h);
	m.one_sided.hash(&mut h);
	if let Some(map) = &m.diffuse_map {
		match &map.source {
			MapSource::Files(paths) => paths.hash(&mut h),
			MapSource::Pixels(image) => (image.width, image.height, image.components).hash(&mut h),
			MapSource::Encoded { name, .. } => name.hash(&mut h),
		}
		map.scale.map(bits).hash(&mut h);
		map.offset.map(bits).hash(&mut h);
		map.wrap.hash(&mut h);
		map.blend.hash(&mut h);
	}
	h.finish()
}

/// A `PixelTexture` image that is not a valid `SFImage`.
struct Malformed;

/// The `SFImage` `nums` (width, height, components, then width × height
/// pixels from the bottom row up, each packing its components high byte
/// first) as straight RGBA rows from the top; None for an empty image.
fn pixels(nums: &[f64]) -> Result<Option<Pixels>, Malformed> {
	if nums.is_empty() {
		return Ok(None);
	}
	let int = |v: f64| {
		(v >= 0.0 && v.fract() == 0.0 && v <= f64::from(u32::MAX))
			.then_some(v as u64)
			.ok_or(Malformed)
	};
	let [w, h, c] = *nums.first_chunk::<3>().ok_or(Malformed)?;
	let (w, h, components) = (int(w)?, int(h)?, int(c)?);
	if w == 0 || h == 0 {
		return Ok(None);
	}
	if !(1..=4).contains(&components) {
		return Err(Malformed);
	}
	let count = w
		.checked_mul(h)
		.filter(|&n| n <= MAX_PIXELS)
		.ok_or(Malformed)?;
	let data = &nums[3..];
	if data.len() as u64 != count {
		return Err(Malformed);
	}
	let limit = 1u64 << (8 * components);
	let (w, h) = (w as usize, h as usize);
	let mut rgba = Vec::with_capacity(w * h);
	for row in data.chunks_exact(w).rev() {
		for &v in row {
			let v = int(v)?;
			if v >= limit {
				return Err(Malformed);
			}
			let byte = |shift: u32| (v >> shift) as u8;
			rgba.push(match components {
				1 => Rgba8::new(byte(0), byte(0), byte(0), 255),
				2 => Rgba8::new(byte(8), byte(8), byte(8), byte(0)),
				3 => Rgba8::new(byte(16), byte(8), byte(0), 255),
				_ => Rgba8::new(byte(24), byte(16), byte(8), byte(0)),
			});
		}
	}
	Ok(Some(Pixels { width: w as u32, height: h as u32, rgba, components: components as u8 }))
}

/// A `TextureTransform`'s 2D matrix (VRML97 §6.49): −C · S · R · C · T.
fn texture_transform(node: &Node) -> Affine2 {
	let c = Vec2::from(node.floats(b"center", [0.0; 2]));
	let s = Vec2::from(node.floats(b"scale", [1.0; 2]));
	let r = node.float(b"rotation", 0.0);
	let t = Vec2::from(node.floats(b"translation", [0.0; 2]));
	Affine2::from_translation(-c)
		* Affine2::from_scale(s)
		* Affine2::from_angle(r)
		* Affine2::from_translation(c + t)
}

/// Whether a url names a remote resource (not loaded).
fn remote(url: &str) -> bool {
	let url = url.trim_start().as_bytes();
	let starts = |scheme: &[u8]| {
		url.get(..scheme.len())
			.is_some_and(|p| p.eq_ignore_ascii_case(scheme))
	};
	starts(b"http:") || starts(b"https:")
}

/// A `Transform`'s matrix: T · C · R · SR · S · −SR · −C.
fn transform(node: &Node) -> Mat4 {
	let t = Vec3::from(node.floats(b"translation", [0.0; 3]));
	let c = Vec3::from(node.floats(b"center", [0.0; 3]));
	let s = Vec3::from(node.floats(b"scale", [1.0; 3]));
	let r = rotation(node.floats(b"rotation", [0.0, 0.0, 1.0, 0.0]));
	let sr = rotation(node.floats(b"scaleOrientation", [0.0, 0.0, 1.0, 0.0]));
	Mat4::from_translation(t + c)
		* Mat4::from_quat(r * sr)
		* Mat4::from_scale(s)
		* Mat4::from_quat(sr.inverse())
		* Mat4::from_translation(-c)
}

/// The matrix normals transform by: the inverse transpose of `linear` (itself
/// when singular).
fn normal_matrix(linear: Mat3) -> Mat3 {
	let det = linear.determinant();
	if det.is_finite() && det.abs() > f32::MIN_POSITIVE {
		linear.inverse().transpose()
	} else {
		linear
	}
}

/// Normals per corner for faces without given ones, in the points' own
/// coordinates: faces sharing an edge (its ends the same points after
/// `weld`) whose normals differ by at most `crease` (any from π) smooth
/// together, transitively around each point; each corner averages
/// (area-weighted) the faces it smooths with. Faces meeting only at a point
/// stay apart. Linear in the corners (after a sort of the edges).
fn crease_normals(
	points: &[Vec3],
	weld: Option<&[u32]>,
	corners: &[u32],
	sizes: &[u32],
	crease: f32,
) -> Vec<Vec3> {
	let canon = |k: usize| weld.map_or(corners[k], |w| w[corners[k] as usize]);
	let mut area = Vec::with_capacity(sizes.len());
	let mut face_of = Vec::with_capacity(corners.len());
	// (edge key, corner, the next corner around its face).
	let mut edges: Vec<(u64, u32, u32)> = Vec::with_capacity(corners.len());
	let mut start = 0;
	for (f, &size) in sizes.iter().enumerate() {
		let end = start + size as usize;
		let c = &corners[start..end];
		let a = points[c[0] as usize];
		let n = c[1..]
			.windows(2)
			.map(|w| (points[w[0] as usize] - a).cross(points[w[1] as usize] - a))
			.sum::<Vec3>();
		area.push(n);
		face_of.extend(std::iter::repeat_n(f as u32, c.len()));
		for k in start..end {
			let next = if k + 1 == end { start } else { k + 1 };
			let (p, q) = (canon(k), canon(next));
			if p != q {
				let key = (u64::from(p.min(q)) << 32) | u64::from(p.max(q));
				edges.push((key, k as u32, next as u32));
			}
		}
		start = end;
	}
	edges.sort_unstable();
	let dir: Vec<Vec3> = area.iter().map(|n| n.normalize_or_zero()).collect();
	let all = crease >= PI;
	let cos = crease.cos();
	let mut parent: Vec<u32> = (0..corners.len() as u32).collect();
	let mut join = |a: u32, b: u32| {
		let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
		if ra != rb {
			parent[ra.max(rb) as usize] = ra.min(rb);
		}
	};
	for group in edges.chunk_by(|a, b| a.0 == b.0) {
		let mut pair = |x: &(u64, u32, u32), y: &(u64, u32, u32)| {
			let (fx, fy) = (face_of[x.1 as usize] as usize, face_of[y.1 as usize] as usize);
			if fx == fy || !(all || dir[fx].dot(dir[fy]) >= cos) {
				return;
			}
			if canon(x.1 as usize) == canon(y.1 as usize) {
				join(x.1, y.1);
				join(x.2, y.2);
			} else {
				join(x.1, y.2);
				join(x.2, y.1);
			}
		};
		if group.len() <= MAX_EDGE_FAN {
			for (i, x) in group.iter().enumerate() {
				for y in &group[i + 1..] {
					pair(x, y);
				}
			}
		} else {
			for w in group.windows(2) {
				pair(&w[0], &w[1]);
			}
		}
	}
	let mut sum = vec![Vec3::ZERO; corners.len()];
	for k in 0..corners.len() {
		let r = root(&mut parent, k as u32);
		sum[r as usize] += area[face_of[k] as usize];
	}
	(0..corners.len())
		.map(|k| sum[root(&mut parent, k as u32) as usize].normalize_or_zero())
		.collect()
}

/// The representative of `x`'s set (halving the path on the way).
const fn root(parent: &mut [u32], mut x: u32) -> u32 {
	while parent[x as usize] != x {
		let up = parent[parent[x as usize] as usize];
		parent[x as usize] = up;
		x = up;
	}
	x
}
