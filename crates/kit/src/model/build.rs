//! [`build`]: a parsed mesh as the GPU model a [`super::ModelStage`] draws.

use std::sync::Arc;

use rustc_hash::FxHashMap;
use stencil_color::{Rgba, Rgba8, css};
use stencil_mesh::{Blend, MapSource, Material, Mesh, Pixels, Primitive, Wrap};
use stencil_ui::gfx::{
	ImageData, ImageFormat, Model, ModelMaterial, ModelPart, ModelVertex, ModelWrap, Topology,
};

/// Colors of undefined materials (a `usemtl` whose library is missing or
/// never named one), in first-use order, when a model has several: mid-tones
/// that read on light and dark pages alike.
const HUES: [u32; 8] =
	[0x5b8def, 0xe8915b, 0x59b88c, 0xd46a8c, 0x9b7fe0, 0xd9b84a, 0x4fb3c4, 0xb5835a];

/// Highlight of materials that name none: a faint sheen, so shapes read.
const SHEEN: Rgba = Rgba::new(0.12, 0.12, 0.12, 1.0);

/// Blinn-Phong exponent of materials that name none.
const SHININESS: f32 = 24.0;

/// Opaque white: the diffuse a map shows its own colors over.
const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);

/// A diffuse map ready for [`build`]: its premultiplied pixels and the
/// channels its image has, which [`Blend::Vrml`] composition depends on.
#[derive(Clone, Debug)]
pub struct Texture {
	/// Premultiplied RGBA (or A8 coverage).
	pub image:      ImageData,
	/// 1 intensity, 2 intensity and alpha, 3 RGB, 4 RGBA.
	pub components: u8,
}

impl Texture {
	/// A decoded image file (premultiplied), its channels told by its
	/// pixels: intensity when every pixel is gray (r = g = b), with alpha
	/// when any is not opaque.
	pub fn new(image: ImageData) -> Self {
		let (gray, alpha) = match image.format {
			ImageFormat::Rgba8Premul => image
				.bytes
				.as_chunks::<4>()
				.0
				.iter()
				.fold((true, false), |(gray, alpha), p| {
					(gray && p[0] == p[1] && p[1] == p[2], alpha || p[3] < 255)
				}),
			// White at its coverage.
			ImageFormat::A8 => (true, image.bytes.iter().any(|&a| a < 255)),
		};
		let components = match (gray, alpha) {
			(true, false) => 1,
			(true, true) => 2,
			(false, false) => 3,
			(false, true) => 4,
		};
		Self { image, components }
	}

	/// An image the model file embeds, premultiplied; None when its pixels
	/// do not fill its size.
	pub fn embedded(pixels: &Pixels) -> Option<Self> {
		let area = pixels.width as usize * pixels.height as usize;
		if area == 0 || pixels.rgba.len() != area {
			return None;
		}
		let bytes = pixels
			.rgba
			.iter()
			.flat_map(|px| px.premultiply().0)
			.collect();
		let image = ImageData {
			width: pixels.width,
			height: pixels.height,
			format: ImageFormat::Rgba8Premul,
			bytes,
		};
		Some(Self { image, components: pixels.components.clamp(1, 4) })
	}
}

/// The GPU model of `mesh`. `textures[i]` is the decoded diffuse map of
/// `mesh.materials[i]`, when it loaded; maps the file embeds
/// ([`MapSource::Pixels`]) need none: they are built here (once per image).
///
/// Undefined materials of a mesh with several take a color: a CSS color name
/// (`usemtl red`) gives that color, anything else the next of a fixed hue
/// cycle. A lone undefined material, and primitives outside any material,
/// take the stage's base color.
///
/// A loaded map applies its [`stencil_mesh::Map`] options: texture
/// coordinates become `uv · scale + offset` (before the flip to a top-left
/// origin; vertices shared by parts mapping differently are duplicated), its
/// wrap, and its blend: [`Blend::Vrml`] RGB(A) images replace the diffuse and
/// the vertex colors, intensity images modulate them, and images with alpha
/// replace the material's opacity. Parts without texture coordinates
/// ([`stencil_mesh::Part::mapped`] false) draw their material without its
/// map, as do materials whose map did not load.
pub fn build(mesh: &Mesh, mut textures: Vec<Option<Texture>>) -> Model {
	let _span = tracing::trace_span!("model_build", vertices = mesh.positions.len()).entered();
	let mut vertices: Vec<ModelVertex> = (0..mesh.positions.len())
		.map(|at| ModelVertex {
			position: mesh.positions[at],
			normal:   mesh.normals.get(at).copied().unwrap_or_default(),
			uv:       uv(mesh, at as u32),
			color:    mesh
				.colors
				.as_ref()
				.and_then(|colors| colors.get(at).copied())
				.unwrap_or(Rgba8::new(255, 255, 255, 255)),
		})
		.collect();
	let several = mesh.materials.len() > 1;
	let mut maps = Vec::new();
	let mut embedded: Vec<(Arc<Pixels>, Option<Slot>)> = Vec::new();
	let mut hues = 0;
	let mut fallbacks = Vec::with_capacity(mesh.materials.len());
	let mut materials: Vec<ModelMaterial> = Vec::with_capacity(mesh.materials.len() + 1);
	for (at, m) in mesh.materials.iter().enumerate() {
		let texture = match textures.get_mut(at).and_then(Option::take) {
			Some(texture) => Some(push(&mut maps, texture)),
			None => match m.diffuse_map.as_ref().map(|map| &map.source) {
				Some(MapSource::Pixels(pixels)) => {
					if let Some((_, shared)) = embedded.iter().find(|(p, _)| Arc::ptr_eq(p, pixels)) {
						*shared
					} else {
						let texture = Texture::embedded(pixels).map(|t| push(&mut maps, t));
						embedded.push((Arc::clone(pixels), texture));
						texture
					}
				},
				_ => None,
			},
		};
		let fallback = (!m.defined && several).then(|| {
			named(&m.name).unwrap_or_else(|| {
				hues += 1;
				Rgba::from_u32(HUES[(hues - 1) % HUES.len()])
			})
		});
		fallbacks.push(fallback);
		materials.push(material(m, texture, fallback));
	}
	// Primitives outside any material share one plain material at the end.
	let plain = u32::try_from(materials.len()).unwrap_or(u32::MAX);
	materials.push(ModelMaterial {
		diffuse:       None,
		specular:      SHEEN,
		shininess:     SHININESS,
		opacity:       1.0,
		texture:       None,
		wrap:          [ModelWrap::Repeat; 2],
		vertex_colors: true,
		one_sided:     false,
		emissive:      Rgba::TRANSPARENT,
		unlit:         false,
	});
	// Materials drawn without their map (parts lacking texture
	// coordinates), made when a part needs one.
	let mut unmapped: Vec<Option<u32>> = vec![None; mesh.materials.len()];
	let mut parts = Vec::with_capacity(mesh.parts.len());
	// Per part: the texture coordinate transform its vertices need, when it
	// samples a map.
	let mut transforms = Vec::with_capacity(mesh.parts.len());
	for part in &mesh.parts {
		let source = part.material.filter(|&m| m < mesh.materials.len());
		let gpu = match source {
			Some(m) if !part.mapped && materials[m].texture.is_some() => *unmapped[m]
				.get_or_insert_with(|| {
					materials.push(material(&mesh.materials[m], None, fallbacks[m]));
					u32::try_from(materials.len() - 1).unwrap_or(u32::MAX)
				}),
			Some(m) => u32::try_from(m).unwrap_or(u32::MAX),
			None => plain,
		};
		let samples = materials
			.get(gpu as usize)
			.is_some_and(|m| m.texture.is_some());
		transforms.push(
			source
				.filter(|_| samples)
				.and_then(|m| mesh.materials[m].diffuse_map.as_ref())
				.map(|map| [map.scale[0], map.scale[1], map.offset[0], map.offset[1]]),
		);
		parts.push(ModelPart {
			topology: match part.primitive {
				Primitive::Triangles => Topology::Triangles,
				Primitive::Lines => Topology::Lines,
				Primitive::Points => Topology::Points,
			},
			range:    part.range.clone(),
			material: gpu,
		});
	}
	let mut indices = mesh.indices.clone();
	map_coordinates(mesh, &mut vertices, &mut indices, &parts, &transforms);
	for v in &mut vertices {
		// Files put the texture origin bottom-left; textures start at the top.
		v.uv[1] = 1.0 - v.uv[1];
	}
	Model::new(vertices, indices, parts, materials, maps)
}

/// Vertex `at`'s texture coordinates as the file wrote them.
fn uv(mesh: &Mesh, at: u32) -> [f32; 2] {
	mesh
		.uvs
		.as_ref()
		.and_then(|uvs| uvs.get(at as usize).copied())
		.unwrap_or_default()
}

/// Identity `[scale u, scale v, offset u, offset v]`.
const IDENTITY: [f32; 4] = [1.0, 1.0, 0.0, 0.0];

/// Applies each part's map transform (`transforms`, parallel to `parts`:
/// `uv · scale + offset`) to the texture coordinates of the vertices it
/// draws, duplicating a vertex (and repointing `indices`) when parts with
/// different transforms share it. Parts without one (no map sampled) take
/// whatever their vertices hold. Nothing happens when every transform is
/// the identity.
fn map_coordinates(
	mesh: &Mesh,
	vertices: &mut Vec<ModelVertex>,
	indices: &mut [u32],
	parts: &[ModelPart],
	transforms: &[Option<[f32; 4]>],
) {
	if transforms.iter().flatten().all(|&t| t == IDENTITY) {
		return;
	}
	// Distinct transforms, compared bitwise (NaN stays one transform).
	let mut keys: Vec<[u32; 4]> = Vec::new();
	let mut owner = vec![u32::MAX; vertices.len()];
	let mut copies: FxHashMap<(u32, u32), u32> = FxHashMap::default();
	for (part, transform) in parts.iter().zip(transforms) {
		let Some(t) = *transform else {
			continue;
		};
		let bits = t.map(f32::to_bits);
		let key = keys.iter().position(|k| *k == bits).unwrap_or_else(|| {
			keys.push(bits);
			keys.len() - 1
		}) as u32;
		let apply = |at: u32| {
			let [u, v] = uv(mesh, at);
			[u * t[0] + t[2], v * t[1] + t[3]]
		};
		let (start, end) = (part.range.start as usize, part.range.end as usize);
		let Some(run) = indices.get_mut(start..end) else {
			continue;
		};
		for index in run {
			let at = *index;
			let Some(claim) = owner.get_mut(at as usize) else {
				continue;
			};
			if *claim == u32::MAX {
				*claim = key;
				vertices[at as usize].uv = apply(at);
			} else if *claim != key {
				let Ok(next) = u32::try_from(vertices.len()) else {
					continue;
				};
				*index = *copies.entry((at, key)).or_insert_with(|| {
					let mut copy = vertices[at as usize];
					copy.uv = apply(at);
					vertices.push(copy);
					next
				});
			}
		}
	}
}

/// A texture in the model: its index in the model's textures and its image's
/// channel count (what [`Blend::Vrml`] composition depends on).
type Slot = (u32, u8);

/// Adds `texture` to `maps`: its slot.
fn push(maps: &mut Vec<ImageData>, texture: Texture) -> Slot {
	maps.push(texture.image);
	(u32::try_from(maps.len() - 1).unwrap_or(u32::MAX), texture.components)
}

/// The GPU material of `m`; `texture` its loaded diffuse map (index into
/// the model's textures and its channel count), `fallback` its color when
/// the file never defined it.
fn material(m: &Material, texture: Option<Slot>, fallback: Option<Rgba>) -> ModelMaterial {
	let map = m.diffuse_map.as_ref().filter(|_| texture.is_some());
	let vrml = map.is_some_and(|map| map.blend == Blend::Vrml);
	let components = texture.map_or(0, |(_, c)| c);
	// VRML97 Table 4.5: an RGB(A) image replaces the diffuse and the colors.
	let replaces = vrml && components >= 3;
	// Table 4.6: an image with alpha replaces the transparency.
	let alpha = vrml && components.is_multiple_of(2);
	let diffuse = if replaces {
		Some(WHITE)
	} else {
		m.diffuse
			.map(|[r, g, b]| Rgba::new(r, g, b, 1.0))
			.or(fallback)
			// A map shows its own colors unless `Kd` tints it.
			.or_else(|| texture.map(|_| WHITE))
	};
	let specular = match m.specular {
		Some([r, g, b]) => Rgba::new(r, g, b, 1.0),
		None if m.defined => Rgba::TRANSPARENT,
		None => SHEEN,
	};
	ModelMaterial {
		diffuse,
		specular,
		shininess: m.shininess.unwrap_or(SHININESS).max(1.0),
		opacity: if alpha {
			1.0
		} else {
			m.opacity.clamp(0.0, 1.0)
		},
		texture: texture.map(|(at, _)| at),
		wrap: map.map_or([ModelWrap::Repeat; 2], |map| map.wrap.map(wrap)),
		vertex_colors: !replaces,
		one_sided: m.one_sided,
		emissive: m
			.emissive
			.map_or(Rgba::TRANSPARENT, |[r, g, b]| Rgba::new(r, g, b, 1.0)),
		unlit: m.unlit,
	}
}

/// The GPU addressing of a map's wrap.
const fn wrap(wrap: Wrap) -> ModelWrap {
	match wrap {
		Wrap::Repeat => ModelWrap::Repeat,
		Wrap::Clamp => ModelWrap::Clamp,
		Wrap::Once => ModelWrap::Once,
	}
}

/// The color a material named like a CSS color (`red`, `steelblue`) has.
fn named(name: &str) -> Option<Rgba> {
	css::named(name.trim()).map(Rgba::from).or_else(|| {
		// `Red_Paint`, `red.001`: the leading word.
		let word = name.split(|c: char| !c.is_ascii_alphabetic()).next()?;
		css::named(word).map(Rgba::from)
	})
}

#[cfg(test)]
mod tests {
	use std::ops::Range;

	use stencil_color::Rgb8;
	use stencil_mesh::{Format, Input, Map, Part, parse};

	use super::*;

	/// The diffuse colors of the parts of `model`, by first index.
	fn diffuse(model: &Model) -> Vec<(Range<u32>, Option<Rgba>)> {
		model
			.parts()
			.iter()
			.map(|p| (p.range.clone(), model.materials()[p.material as usize].diffuse))
			.collect()
	}

	/// A premultiplied one-texel texture of `rgba`.
	fn texel(rgba: [u8; 4]) -> Texture {
		Texture::new(ImageData {
			width:  1,
			height: 1,
			format: ImageFormat::Rgba8Premul,
			bytes:  rgba.to_vec(),
		})
	}

	/// The GPU material part `at` of `model` draws with.
	fn part_material(model: &Model, at: usize) -> &ModelMaterial {
		&model.materials()[model.parts()[at].material as usize]
	}

	#[test]
	fn undefined_materials_take_their_css_name_or_a_hue_and_a_lone_one_the_base() {
		let obj = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl red\nf 1 2 3\nusemtl Hull_Mat\nf 3 2 1\n";
		let mesh = parse(Format::Obj, obj, Input::Complete).expect("parses");
		let colors = diffuse(&build(&mesh, Vec::new()));
		assert_eq!(colors[0].1, Some(Rgba::from(Rgb8::new(255, 0, 0))));
		assert_eq!(colors[1].1, Some(Rgba::from_u32(HUES[0])));

		let lone = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl hull\nf 1 2 3\n";
		let mesh = parse(Format::Obj, lone, Input::Complete).expect("parses");
		assert_eq!(diffuse(&build(&mesh, Vec::new()))[0].1, None);
	}

	#[test]
	fn defined_materials_keep_their_color_and_a_map_shows_untinted() {
		let obj = b"newmtl paint\nKd 0.2 0.4 0.6\nnewmtl decal\nmap_Kd decal.png\n\
			v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
			usemtl paint\nf 1/1 2/2 3/3\nusemtl decal\nf 3/3 2/2 1/1\n";
		let mesh = parse(Format::Obj, obj, Input::Complete).expect("parses");
		let model = build(&mesh, vec![None, Some(texel([255; 4]))]);
		let colors = diffuse(&model);
		assert_eq!(colors[0].1, Some(Rgba::new(0.2, 0.4, 0.6, 1.0)));
		assert_eq!(colors[1].1, Some(Rgba::new(1.0, 1.0, 1.0, 1.0)));
		assert_eq!(part_material(&model, 1).texture, Some(0));
		// The file's bottom-left texture origin flips to the top.
		let v = model
			.vertices()
			.iter()
			.find(|v| v.position == [0.0, 1.0, 0.0])
			.expect("vertex");
		assert_eq!(v.uv, [0.0, 0.0]);
	}

	/// Two triangles sharing an edge (vertices 1 and 2) in materials `a`
	/// and `b`, with texture coordinates `(x, y)` per vertex.
	fn shared_edge(a: Map, b: Map) -> Mesh {
		let map = |name: &str, map: Map| Material { diffuse_map: Some(map), ..plain(name) };
		Mesh {
			positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]],
			normals: vec![[0.0, 0.0, 1.0]; 4],
			uvs: Some(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]),
			indices: vec![0, 1, 2, 2, 1, 3],
			parts: vec![part(0..3, Some(0), true), part(3..6, Some(1), true)],
			materials: vec![map("a", a), map("b", b)],
			..Mesh::default()
		}
	}

	/// A defined white material named `name`, without a map.
	fn plain(name: &str) -> Material {
		let obj =
			format!("newmtl {name}\nKd 1 1 1\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl {name}\nf 1 2 3\n");
		let mesh = parse(Format::Obj, obj.as_bytes(), Input::Complete).expect("parses");
		mesh.materials[0].clone()
	}

	fn part(range: Range<u32>, material: Option<usize>, mapped: bool) -> Part {
		Part { primitive: Primitive::Triangles, range, material, mapped }
	}

	/// The flipped texture coordinates of each corner of `model`'s part
	/// `at`.
	fn corners(model: &Model, at: usize) -> Vec<[f32; 2]> {
		let range = model.parts()[at].range.clone();
		model.indices()[range.start as usize..range.end as usize]
			.iter()
			.map(|&i| model.vertices()[i as usize].uv)
			.collect()
	}

	#[test]
	fn map_scale_and_offset_move_coordinates_and_split_shared_vertices() {
		let file = |path: &str| Map::file(path.to_owned());
		let scaled = Map { scale: [2.0, 3.0], offset: [0.25, -0.5], ..file("a.png") };
		let mesh = shared_edge(scaled, file("b.png"));
		let model = build(&mesh, vec![Some(texel([255; 4])), Some(texel([255; 4]))]);
		// uv · scale + offset, then v flipped: (0, 0) → (0.25, −0.5) → (0.25,
		// 1.5).
		assert_eq!(corners(&model, 0), [[0.25, 1.5], [2.25, 1.5], [0.25, -1.5]]);
		// The other part keeps the coordinates as written on its own copies of
		// the shared edge.
		assert_eq!(corners(&model, 1), [[0.0, 0.0], [1.0, 1.0], [1.0, 0.0]]);
		assert_eq!(model.vertices().len(), 6, "the two shared vertices split");
		// Same transform on both: nothing splits.
		let same = Map { scale: [2.0, 2.0], ..file("a.png") };
		let mesh = shared_edge(same.clone(), same);
		let model = build(&mesh, vec![Some(texel([255; 4])), Some(texel([255; 4]))]);
		assert_eq!(model.vertices().len(), 4);
		assert_eq!(corners(&model, 1)[2], [2.0, -1.0]);
		// A map that did not load samples nothing: no transform, no split.
		let mesh = shared_edge(Map { scale: [2.0, 2.0], ..file("a.png") }, file("b.png"));
		let model = build(&mesh, vec![None, Some(texel([255; 4]))]);
		assert_eq!(model.vertices().len(), 4);
		assert_eq!(corners(&model, 0)[1], [1.0, 1.0]);
	}

	#[test]
	fn parts_without_texture_coordinates_draw_their_material_without_its_map() {
		let obj = b"newmtl decal\nKd 0.5 0.5 0.5\nmap_Kd decal.png\n\
			v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
			usemtl decal\nf 1/1 2/2 3/3\nf 3 2 1\n";
		let mesh = parse(Format::Obj, obj, Input::Complete).expect("parses");
		assert_eq!(mesh.parts.len(), 2, "mapped and unmapped faces part ways");
		let model = build(&mesh, vec![Some(texel([255; 4]))]);
		let mapped = mesh
			.parts
			.iter()
			.position(|p| p.mapped)
			.expect("mapped part");
		let (with, without) = (part_material(&model, mapped), part_material(&model, 1 - mapped));
		assert_eq!(with.texture, Some(0));
		assert_eq!(without.texture, None);
		assert_eq!(without.diffuse, with.diffuse, "the rest of the material stays");
	}

	/// A VRML-blended map's material over vertex colors, with diffuse
	/// 0.2 0.4 0.6 and opacity 0.5, given `texture`.
	fn vrml(texture: Option<Texture>) -> ModelMaterial {
		let mut m = plain("look");
		m.diffuse = Some([0.2, 0.4, 0.6]);
		m.opacity = 0.5;
		m.diffuse_map = Some(Map { blend: Blend::Vrml, ..Map::file("t.png".to_owned()) });
		let mesh = Mesh {
			positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
			normals: vec![[0.0, 0.0, 1.0]; 3],
			colors: Some(vec![Rgba8::new(255, 0, 0, 255); 3]),
			uvs: Some(vec![[0.0; 2]; 3]),
			indices: vec![0, 1, 2],
			parts: vec![part(0..3, Some(0), true)],
			materials: vec![m],
			..Mesh::default()
		};
		part_material(&build(&mesh, vec![texture]), 0).clone()
	}

	#[test]
	fn vrml_maps_replace_or_modulate_colors_and_alpha_by_their_channels() {
		let authored = Some(Rgba::new(0.2, 0.4, 0.6, 1.0));
		let rgb = vrml(Some(texel([200, 100, 50, 255])));
		assert_eq!((rgb.diffuse, rgb.vertex_colors, rgb.opacity), (Some(WHITE), false, 0.5));
		let rgba = vrml(Some(texel([100, 50, 25, 128])));
		assert_eq!((rgba.diffuse, rgba.vertex_colors, rgba.opacity), (Some(WHITE), false, 1.0));
		let gray = vrml(Some(texel([90, 90, 90, 255])));
		assert_eq!((gray.diffuse, gray.vertex_colors, gray.opacity), (authored, true, 0.5));
		let gray_alpha = vrml(Some(texel([60, 60, 60, 128])));
		assert_eq!(
			(gray_alpha.diffuse, gray_alpha.vertex_colors, gray_alpha.opacity),
			(authored, true, 1.0)
		);
		let missing = vrml(None);
		assert_eq!(
			(missing.diffuse, missing.vertex_colors, missing.opacity, missing.texture),
			(authored, true, 0.5, None)
		);
	}

	#[test]
	fn embedded_images_become_textures_once_without_any_request() {
		let pixels = Arc::new(Pixels {
			width:      2,
			height:     1,
			rgba:       vec![Rgba8::new(255, 0, 0, 255), Rgba8::new(0, 0, 255, 128)],
			components: 4,
		});
		let mut a = plain("a");
		let source = MapSource::Pixels(Arc::clone(&pixels));
		a.diffuse_map = Some(Map { wrap: [Wrap::Clamp, Wrap::Once], ..Map::new(source) });
		let mut b = plain("b");
		b.diffuse_map = Some(Map::new(MapSource::Pixels(pixels)));
		let mut mesh = shared_edge(Map::file(String::new()), Map::file(String::new()));
		mesh.materials = vec![a, b];
		let model = build(&mesh, Vec::new());
		assert_eq!(model.textures().len(), 1, "one image, shared");
		assert_eq!(model.textures()[0].bytes, [255, 0, 0, 255, 0, 0, 128, 128]);
		assert_eq!(part_material(&model, 0).texture, Some(0));
		assert_eq!(part_material(&model, 0).wrap, [ModelWrap::Clamp, ModelWrap::Once]);
		assert_eq!(part_material(&model, 1).texture, Some(0));
	}

	#[test]
	fn decoded_images_tell_their_channels() {
		assert_eq!(texel([80, 80, 80, 255]).components, 1);
		assert_eq!(texel([40, 40, 40, 128]).components, 2);
		assert_eq!(texel([80, 81, 80, 255]).components, 3);
		assert_eq!(texel([40, 20, 10, 128]).components, 4);
	}
}
