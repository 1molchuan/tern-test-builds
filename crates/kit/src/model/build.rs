//! [`build`]: a parsed mesh as the GPU model a [`super::ModelStage`] draws.

use std::sync::Arc;

use bevy_mikktspace::{Geometry, StdOps, TangentSpace};
use rustc_hash::FxHashMap;
use stencil_color::{Rgba, Rgba8, css};
use stencil_mesh::{
	AlphaMode, Blend, Channel, Map, MapSource, Material, Mesh, Pbr, Pixels, Primitive, Slot, Wrap,
};
use stencil_ui::gfx::{
	ImageData, ImageFormat, Model, ModelAlpha, ModelChannel, ModelMap, ModelMaterial, ModelPart,
	ModelPbr, ModelSlot, ModelVertex, ModelWrap, Topology,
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

/// Longest side and most pixels [`Texture::decode`] reads.
const DECODE_LIMITS: stencil_image::Limits =
	stencil_image::Limits { side: 32_768, pixels: 100_000_000 };

/// A decoded map image ready for [`build`].
///
/// It holds its premultiplied pixels (shared:
/// cloning is cheap, and maps naming one image share one GPU texture) and
/// the channels its image has, which [`Blend::Vrml`] composition and the
/// opacity map's default channel depend on.
#[derive(Clone, Debug)]
pub struct Texture {
	/// Premultiplied RGBA (or A8 coverage).
	pub image:      Arc<ImageData>,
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
		Self { image: Arc::new(image), components }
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
		Some(Self { image: Arc::new(image), components: pixels.components.clamp(1, 4) })
	}

	/// An image file's `bytes` decoded premultiplied, halved until neither
	/// side exceeds `max_px`. Its format is sniffed, else told by `name` (the
	/// path or URI the model gives, `tex\wood.TGA`, `data:image/x-tga;…`, or
	/// a bare MIME type `image/ktx2`) for formats without a signature.
	///
	/// # Errors
	/// The bytes are not an image this reads, or decoding fails (the
	/// message says why).
	pub fn decode(bytes: &[u8], name: &str, max_px: u32) -> Result<Self, String> {
		let _span = tracing::debug_span!("model_texture", bytes = bytes.len()).entered();
		let format = stencil_image::Format::sniff(bytes)
			.or_else(|| hint(name).and_then(|ext| stencil_image::Format::from_extension(&ext)))
			.ok_or("not an image this reads")?;
		let bitmap =
			stencil_image::decode(format, bytes, DECODE_LIMITS).map_err(|e| e.to_string())?;
		let mut bitmap = bitmap.premultiply();
		while bitmap.width.max(bitmap.height) > max_px.max(1) {
			bitmap = stencil_image::halve(&bitmap);
		}
		Ok(Self::new(ImageData {
			width:  bitmap.width,
			height: bitmap.height,
			format: ImageFormat::Rgba8Premul,
			bytes:  bytemuck::allocation::cast_vec(bitmap.pixels),
		}))
	}
}

/// The format `name` suggests, lowercase without the dot: a MIME subtype
/// (`data:image/x-tga;base64,…`, `image/ktx2`) or a file extension.
fn hint(name: &str) -> Option<String> {
	let mime = name.strip_prefix("data:").unwrap_or(name);
	if let Some(sub) = mime.strip_prefix("image/") {
		let sub = sub.split([';', ',']).next().unwrap_or(sub);
		return Some(sub.strip_prefix("x-").unwrap_or(sub).to_ascii_lowercase());
	}
	let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
	Some(file.rsplit_once('.')?.1.to_ascii_lowercase())
}

/// The decoded images of a mesh's maps, by material and slot, for
/// [`build`]. One [`Texture`] may serve any number of maps.
#[derive(Clone, Debug, Default)]
pub struct Textures {
	by_map: FxHashMap<(usize, Slot), Texture>,
}

impl Textures {
	/// Sets the image of `mesh.materials[material]`'s map in `slot`.
	pub fn insert(&mut self, material: usize, slot: Slot, texture: Texture) {
		self.by_map.insert((material, slot), texture);
	}

	/// The image of `material`'s map in `slot`, when it loaded.
	pub fn get(&self, material: usize, slot: Slot) -> Option<&Texture> {
		self.by_map.get(&(material, slot))
	}
}

/// A map's image in the model: its index in the model's textures and its
/// channel count.
#[derive(Clone, Copy, Debug)]
struct Loaded {
	texture:    u32,
	components: u8,
}

/// The model's textures, each image once.
#[derive(Default)]
struct Images {
	list:     Vec<Arc<ImageData>>,
	/// Index by image address.
	by_image: FxHashMap<usize, u32>,
	/// Embedded images built so far, by pixels address (None: unusable).
	embedded: FxHashMap<usize, Option<Loaded>>,
}

impl Images {
	/// `texture`'s image in the model.
	fn intern(&mut self, texture: &Texture) -> Loaded {
		let next = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
		let at = *self
			.by_image
			.entry(Arc::as_ptr(&texture.image) as usize)
			.or_insert_with(|| {
				self.list.push(Arc::clone(&texture.image));
				next
			});
		Loaded { texture: at, components: texture.components }
	}

	/// The image `map` embeds, built once per pixels; None for maps naming
	/// files.
	fn embedded(&mut self, map: &Map) -> Option<Loaded> {
		let MapSource::Pixels(pixels) = &map.source else {
			return None;
		};
		let key = Arc::as_ptr(pixels) as usize;
		if let Some(&loaded) = self.embedded.get(&key) {
			return loaded;
		}
		let loaded = Texture::embedded(pixels).map(|t| self.intern(&t));
		self.embedded.insert(key, loaded);
		loaded
	}
}

/// The GPU model of `mesh`. `textures` holds the decoded images of the
/// materials' maps that loaded; maps the file embeds
/// ([`MapSource::Pixels`]) need none: they are built here (once per image).
///
/// Undefined materials of a mesh with several take a color: a CSS color name
/// (`usemtl red`) gives that color, anything else the next of a fixed hue
/// cycle. A lone undefined material, and primitives outside any material,
/// take the stage's base color.
///
/// A loaded map keeps its [`stencil_mesh::Map`] options for the GPU to
/// apply per map: its transform (`R(rotation) · (uv ∘ scale) + offset`,
/// then the flip to the textures' top-left origin), texture coordinate set,
/// wrap and channel (the slot's default when unnamed: red occlusion, blue
/// metalness, green roughness, luminance height, the opacity map's alpha
/// when its image has any, else its luminance). [`Blend::Vrml`] diffuse
/// maps compose as VRML97 says: RGB(A) images replace the diffuse and the
/// vertex colors, intensity images modulate them, and images with alpha
/// replace the material's opacity. Parts without texture coordinates
/// ([`stencil_mesh::Part::mapped`] false) draw their material without its
/// maps. Normal-mapped triangles of a mesh without tangents get `MikkTSpace`
/// ones (vertices whose corners need different tangents split).
pub fn build(mesh: &Mesh, textures: &Textures) -> Model {
	let _span = tracing::trace_span!("model_build", vertices = mesh.positions.len()).entered();
	let mut vertices: Vec<ModelVertex> = (0..mesh.positions.len())
		.map(|at| ModelVertex {
			position: mesh.positions[at],
			normal:   mesh.normals.get(at).copied().unwrap_or_default(),
			uv:       attribute(mesh.uvs.as_deref(), at),
			uv1:      attribute(mesh.uvs1.as_deref(), at),
			tangent:  attribute(mesh.tangents.as_deref(), at),
			color:    mesh
				.colors
				.as_ref()
				.and_then(|colors| colors.get(at).copied())
				.unwrap_or(Rgba8::new(255, 255, 255, 255)),
		})
		.collect();
	let several = mesh.materials.len() > 1;
	let mut images = Images::default();
	let mut hues = 0;
	let mut fallbacks = Vec::with_capacity(mesh.materials.len());
	let mut materials: Vec<ModelMaterial> = Vec::with_capacity(mesh.materials.len() + 1);
	for (at, m) in mesh.materials.iter().enumerate() {
		let loaded = ModelSlot::ALL.map(|slot| {
			let map = m.map(source(slot))?;
			match textures.get(at, source(slot)) {
				Some(texture) => Some(images.intern(texture)),
				None => images.embedded(map),
			}
		});
		let fallback = (!m.defined && several).then(|| {
			named(&m.name).unwrap_or_else(|| {
				hues += 1;
				Rgba::from_u32(HUES[(hues - 1) % HUES.len()])
			})
		});
		fallbacks.push(fallback);
		materials.push(material(m, &loaded, fallback));
	}
	// Primitives outside any material share one plain material at the end.
	let plain = u32::try_from(materials.len()).unwrap_or(u32::MAX);
	materials.push(ModelMaterial {
		specular: SHEEN,
		shininess: SHININESS,
		..ModelMaterial::default()
	});
	// Materials drawn without their maps (parts lacking texture
	// coordinates), made when a part needs one.
	let mut unmapped: Vec<Option<u32>> = vec![None; mesh.materials.len()];
	let mut parts = Vec::with_capacity(mesh.parts.len());
	for part in &mesh.parts {
		let source = part.material.filter(|&m| m < mesh.materials.len());
		let gpu = match source {
			Some(m) if !part.mapped && materials[m].maps.iter().any(Option::is_some) => *unmapped[m]
				.get_or_insert_with(|| {
					materials.push(material(&mesh.materials[m], &[None; 9], fallbacks[m]));
					u32::try_from(materials.len() - 1).unwrap_or(u32::MAX)
				}),
			Some(m) => u32::try_from(m).unwrap_or(u32::MAX),
			None => plain,
		};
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
	if mesh.tangents.is_none() {
		tangents(&mut vertices, &mut indices, &parts, &materials);
	}
	Model::new(vertices, indices, parts, materials, images.list)
}

/// Vertex `at`'s value of a per-vertex attribute, zero without one.
fn attribute<T: Copy + Default>(values: Option<&[T]>, at: usize) -> T {
	values.and_then(|v| v.get(at).copied()).unwrap_or_default()
}

/// The triangles of normal-mapped parts, as `MikkTSpace` reads them.
struct Faces<'a> {
	vertices: &'a [ModelVertex],
	indices:  &'a [u32],
	/// Per face: where its indices start and the coordinate set its normal
	/// map reads.
	spans:    Vec<(usize, u8)>,
	/// Per face corner: the tangent generated (zero: none).
	out:      Vec<[f32; 4]>,
}

impl Faces<'_> {
	fn vertex(&self, face: usize, corner: usize) -> &ModelVertex {
		let (start, _) = self.spans[face];
		&self.vertices[self.indices[start + corner] as usize]
	}
}

impl Geometry<StdOps> for Faces<'_> {
	fn num_faces(&self) -> usize {
		self.spans.len()
	}

	fn num_vertices_of_face(&self, _face: usize) -> usize {
		3
	}

	fn position(&self, face: usize, vert: usize) -> [f32; 3] {
		self.vertex(face, vert).position
	}

	fn normal(&self, face: usize, vert: usize) -> [f32; 3] {
		let n = self.vertex(face, vert).normal;
		if n != [0.0; 3] {
			return n;
		}
		// Flat shading: the face's own normal, as the shader takes it.
		let [a, b, c] = [0, 1, 2].map(|k| self.vertex(face, k).position);
		let (e, f) = ([0, 1, 2].map(|i| b[i] - a[i]), [0, 1, 2].map(|i| c[i] - a[i]));
		let n = [e[1] * f[2] - e[2] * f[1], e[2] * f[0] - e[0] * f[2], e[0] * f[1] - e[1] * f[0]];
		let length = n.iter().map(|v| v * v).sum::<f32>().sqrt();
		if length > 0.0 && length.is_finite() {
			n.map(|v| v / length)
		} else {
			[0.0; 3]
		}
	}

	fn tex_coord(&self, face: usize, vert: usize) -> [f32; 2] {
		let v = self.vertex(face, vert);
		if self.spans[face].1 > 0 { v.uv1 } else { v.uv }
	}

	fn set_tangent(&mut self, tangent: Option<TangentSpace>, face: usize, vert: usize) {
		if let Some(slot) = self.out.get_mut(face * 3 + vert) {
			*slot = tangent.map_or([0.0; 4], |t| t.tangent_encoded());
		}
	}
}

/// Gives the triangles of parts whose material has a normal map `MikkTSpace`
/// tangents (of the coordinate set the map reads), splitting a vertex (and
/// repointing `indices`) when its corners need different ones.
fn tangents(
	vertices: &mut Vec<ModelVertex>,
	indices: &mut [u32],
	parts: &[ModelPart],
	materials: &[ModelMaterial],
) {
	let mut faces = Vec::new();
	for part in parts.iter().filter(|p| p.topology == Topology::Triangles) {
		let Some(map) = materials
			.get(part.material as usize)
			.and_then(|m| m.map(ModelSlot::Normal))
		else {
			continue;
		};
		let (start, end) = (part.range.start as usize, part.range.end as usize);
		let Some(run) = indices.get(start..end) else {
			continue;
		};
		for (k, tri) in run.as_chunks::<3>().0.iter().enumerate() {
			if tri.iter().all(|&i| (i as usize) < vertices.len()) {
				faces.push((start + 3 * k, map.uv_set));
			}
		}
	}
	if faces.is_empty() {
		return;
	}
	let _span = tracing::debug_span!("model_tangents", faces = faces.len()).entered();
	let mut geometry = Faces {
		vertices: &vertices[..],
		indices:  &indices[..],
		out:      vec![[0.0; 4]; faces.len() * 3],
		spans:    faces,
	};
	if let Err(e) = bevy_mikktspace::generate_tangents::<_, StdOps>(&mut geometry) {
		tracing::debug!(error = %e, "tangent generation failed");
		return;
	}
	let Faces { spans: faces, out, .. } = geometry;
	let mut assigned = vec![false; vertices.len()];
	let mut copies: FxHashMap<(u32, [u32; 4]), u32> = FxHashMap::default();
	for (face, &(start, _)) in faces.iter().enumerate() {
		for corner in 0..3 {
			let tangent = out[face * 3 + corner];
			let at = indices[start + corner];
			let v = at as usize;
			if !assigned[v] {
				assigned[v] = true;
				vertices[v].tangent = tangent;
			} else if vertices[v].tangent != tangent {
				let Ok(next) = u32::try_from(vertices.len()) else {
					continue;
				};
				indices[start + corner] = *copies
					.entry((at, tangent.map(f32::to_bits)))
					.or_insert_with(|| {
						let mut copy = vertices[v];
						copy.tangent = tangent;
						vertices.push(copy);
						next
					});
			}
		}
	}
}

/// The mesh slot gfx `slot` reads: the shared slots line up one to one.
const fn source(slot: ModelSlot) -> Slot {
	match slot {
		ModelSlot::Diffuse => Slot::Diffuse,
		ModelSlot::Normal => Slot::Normal,
		ModelSlot::Bump => Slot::Bump,
		ModelSlot::Emissive => Slot::Emissive,
		ModelSlot::Occlusion => Slot::Occlusion,
		ModelSlot::Metallic => Slot::Metallic,
		ModelSlot::Roughness => Slot::Roughness,
		ModelSlot::Specular => Slot::Specular,
		ModelSlot::Opacity => Slot::Opacity,
	}
}

/// The GPU material of `m`; `loaded` its maps' images by slot (in
/// [`ModelSlot::ALL`] order), `fallback` its color when the file never
/// defined it.
fn material(m: &Material, loaded: &[Option<Loaded>; 9], fallback: Option<Rgba>) -> ModelMaterial {
	let diffuse_map = loaded[0].and(m.diffuse_map.as_ref());
	let vrml = diffuse_map.is_some_and(|map| map.blend == Blend::Vrml);
	let components = loaded[0].map_or(0, |l| l.components);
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
			.or_else(|| loaded[0].map(|_| WHITE))
	};
	let specular = match m.specular {
		Some([r, g, b]) => Rgba::new(r, g, b, 1.0),
		None if m.defined => Rgba::TRANSPARENT,
		None => SHEEN,
	};
	let mut maps = [None; 9];
	for (slot, out) in ModelSlot::ALL.into_iter().zip(&mut maps) {
		if let (Some(map), Some(l)) = (m.map(source(slot)), loaded[slot.index()]) {
			*out = Some(model_map(map, l.texture, channel(slot, map, l.components)));
		}
	}
	// An emission map without a color glows white.
	let emissive = m
		.emissive
		.or_else(|| maps[ModelSlot::Emissive.index()].map(|_| [1.0; 3]));
	ModelMaterial {
		diffuse,
		specular,
		shininess: m.shininess.unwrap_or(SHININESS).max(1.0),
		opacity: if alpha {
			1.0
		} else {
			m.opacity.clamp(0.0, 1.0)
		},
		vertex_colors: !replaces,
		one_sided: m.one_sided,
		emissive: emissive.map_or(Rgba::TRANSPARENT, |[r, g, b]| Rgba::new(r, g, b, 1.0)),
		unlit: m.unlit,
		alpha: match m.alpha_mode {
			AlphaMode::Auto => ModelAlpha::Auto,
			AlphaMode::Opaque => ModelAlpha::Opaque,
			AlphaMode::Mask(cutoff) => ModelAlpha::Mask(cutoff),
			AlphaMode::Blend => ModelAlpha::Blend,
		},
		pbr: m.pbr.as_ref().map(pbr),
		maps,
		normal_scale: m.normal_scale,
		bump_scale: m.bump_scale,
		occlusion_strength: m.occlusion_strength,
	}
}

/// The GPU's metallic-roughness parameters of `p`.
const fn pbr(p: &Pbr) -> ModelPbr {
	ModelPbr {
		metallic:            p.metallic,
		roughness:           p.roughness,
		ior:                 p.ior,
		specular:            p.specular,
		specular_color:      p.specular_color,
		clearcoat:           p.clearcoat,
		clearcoat_roughness: p.clearcoat_roughness,
		transmission:        p.transmission,
		sheen_color:         p.sheen_color,
		sheen_roughness:     p.sheen_roughness,
	}
}

/// `map` over model texture `texture`: its transform from the file's
/// bottom-left coordinates, flipped to the texture's top-left origin.
fn model_map(map: &Map, texture: u32, channel: Option<ModelChannel>) -> ModelMap {
	let (sin, cos) = map.rotation.sin_cos();
	let [sx, sy] = map.scale;
	let [ox, oy] = map.offset;
	ModelMap {
		texture,
		transform: [[cos * sx, -sin * sy, ox], [-sin * sx, -cos * sy, 1.0 - oy]],
		uv_set: map.uv_set.min(1),
		wrap: map.wrap.map(wrap),
		channel,
	}
}

/// The channel `slot`'s `map` reads of an image of `components` channels:
/// the one named, else the slot's default (None: the color).
fn channel(slot: ModelSlot, map: &Map, components: u8) -> Option<ModelChannel> {
	let named = map.channel.map(|c| match c {
		Channel::R => ModelChannel::R,
		Channel::G => ModelChannel::G,
		Channel::B => ModelChannel::B,
		Channel::A => ModelChannel::A,
		Channel::Luminance => ModelChannel::Luminance,
	});
	let default = match slot {
		ModelSlot::Normal => return None,
		ModelSlot::Diffuse | ModelSlot::Emissive | ModelSlot::Specular => return named,
		ModelSlot::Bump => ModelChannel::Luminance,
		ModelSlot::Occlusion => ModelChannel::R,
		ModelSlot::Metallic => ModelChannel::B,
		ModelSlot::Roughness => ModelChannel::G,
		ModelSlot::Opacity if components.is_multiple_of(2) => ModelChannel::A,
		ModelSlot::Opacity => ModelChannel::Luminance,
	};
	Some(named.unwrap_or(default))
}

/// The GPU addressing of a map's wrap.
const fn wrap(wrap: Wrap) -> ModelWrap {
	match wrap {
		Wrap::Repeat => ModelWrap::Repeat,
		Wrap::Clamp => ModelWrap::Clamp,
		Wrap::Once => ModelWrap::Once,
		Wrap::Mirror => ModelWrap::Mirror,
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
	use stencil_mesh::{Files, Format, Input, Part, parse};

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

	/// `textures` for material 0's diffuse map, then material 1's.
	fn diffuse_maps(textures: impl IntoIterator<Item = Option<Texture>>) -> Textures {
		let mut out = Textures::default();
		for (at, texture) in textures.into_iter().enumerate() {
			if let Some(texture) = texture {
				out.insert(at, Slot::Diffuse, texture);
			}
		}
		out
	}

	fn obj(source: &[u8]) -> Mesh {
		parse(Format::Obj, source, Input::Complete, &Files::default()).expect("parses")
	}

	/// The GPU material part `at` of `model` draws with.
	fn part_material(model: &Model, at: usize) -> &ModelMaterial {
		&model.materials()[model.parts()[at].material as usize]
	}

	/// The texture of the diffuse map of part `at`'s material.
	fn diffuse_texture(model: &Model, at: usize) -> Option<u32> {
		part_material(model, at)
			.map(ModelSlot::Diffuse)
			.map(|m| m.texture)
	}

	#[test]
	fn undefined_materials_take_their_css_name_or_a_hue_and_a_lone_one_the_base() {
		let mesh = obj(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl red\nf 1 2 3\nusemtl Hull_Mat\nf 3 2 1\n");
		let colors = diffuse(&build(&mesh, &Textures::default()));
		assert_eq!(colors[0].1, Some(Rgba::from(Rgb8::new(255, 0, 0))));
		assert_eq!(colors[1].1, Some(Rgba::from_u32(HUES[0])));

		let mesh = obj(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl hull\nf 1 2 3\n");
		assert_eq!(diffuse(&build(&mesh, &Textures::default()))[0].1, None);
	}

	#[test]
	fn defined_materials_keep_their_color_and_a_map_shows_untinted() {
		let mesh = obj(
			b"newmtl paint\nKd 0.2 0.4 0.6\nnewmtl decal\nmap_Kd decal.png\n\
			v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
			usemtl paint\nf 1/1 2/2 3/3\nusemtl decal\nf 3/3 2/2 1/1\n",
		);
		let model = build(&mesh, &diffuse_maps([None, Some(texel([255; 4]))]));
		let colors = diffuse(&model);
		assert_eq!(colors[0].1, Some(Rgba::new(0.2, 0.4, 0.6, 1.0)));
		assert_eq!(colors[1].1, Some(Rgba::new(1.0, 1.0, 1.0, 1.0)));
		assert_eq!(diffuse_texture(&model, 1), Some(0));
		// Coordinates stay as the file has them; the map's transform flips
		// them to the texture's top-left origin.
		let v = model
			.vertices()
			.iter()
			.find(|v| v.position == [0.0, 1.0, 0.0])
			.expect("vertex");
		assert_eq!(v.uv, [0.0, 1.0]);
		let map = part_material(&model, 1)
			.map(ModelSlot::Diffuse)
			.expect("map");
		assert_eq!(map.transform, [[1.0, 0.0, 0.0], [0.0, -1.0, 1.0]]);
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
		let source =
			format!("newmtl {name}\nKd 1 1 1\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl {name}\nf 1 2 3\n");
		obj(source.as_bytes()).materials[0].clone()
	}

	fn part(range: Range<u32>, material: Option<usize>, mapped: bool) -> Part {
		Part { primitive: Primitive::Triangles, range, material, mapped }
	}

	#[test]
	fn map_transforms_rotate_scale_and_offset_per_map_without_splitting_vertices() {
		let file = |path: &str| Map::file(path.to_owned());
		let turned = Map {
			scale: [2.0, 3.0],
			rotation: std::f32::consts::FRAC_PI_2,
			offset: [0.25, -0.5],
			uv_set: 1,
			..file("a.png")
		};
		let mesh = shared_edge(turned, file("b.png"));
		let model = build(&mesh, &diffuse_maps([Some(texel([255; 4])), Some(texel([255; 4]))]));
		let map = part_material(&model, 0)
			.map(ModelSlot::Diffuse)
			.expect("map");
		// u' = −3v + 0.25, v' = 2u − 0.5, then v' flipped: 1 − v'.
		let [[a, b, c], [d, e, f]] = map.transform;
		let close = |x: f32, y: f32| (x - y).abs() < 1e-6;
		assert!(close(a, 0.0) && close(b, -3.0) && close(c, 0.25), "{:?}", map.transform);
		assert!(close(d, -2.0) && close(e, 0.0) && close(f, 1.5), "{:?}", map.transform);
		assert_eq!(map.uv_set, 1);
		let other = part_material(&model, 1)
			.map(ModelSlot::Diffuse)
			.expect("map");
		assert_eq!(other.transform, [[1.0, 0.0, 0.0], [0.0, -1.0, 1.0]]);
		assert_eq!(other.uv_set, 0);
		assert_eq!(model.vertices().len(), 4, "transforms apply on the GPU: nothing splits");
		assert_eq!(model.textures().len(), 2);
	}

	#[test]
	fn textures_route_to_their_slots_sharing_one_image_with_slot_default_channels() {
		let mut m = plain("pbr");
		let file = |path: &str| Some(Map::file(path.to_owned()));
		m.pbr = Some(Pbr { metallic: 0.5, roughness: 0.25, ..Pbr::default() });
		(m.metallic_map, m.roughness_map) = (file("mr.png"), file("mr.png"));
		(m.normal_map, m.occlusion_map) = (file("n.png"), file("ao.png"));
		m.opacity_map = Some(Map { channel: Some(Channel::G), ..Map::file("o.png".to_owned()) });
		m.emissive_map = file("glow.png");
		m.bump_map = file("missing.png");
		let mut gray = plain("gray");
		gray.opacity_map = file("gray.png");
		let mut mesh = shared_edge(Map::file(String::new()), Map::file(String::new()));
		mesh.materials = vec![m, gray];
		let shared = texel([10, 20, 30, 255]);
		let mut textures = Textures::default();
		textures.insert(0, Slot::Metallic, shared.clone());
		textures.insert(0, Slot::Roughness, shared.clone());
		textures.insert(0, Slot::Normal, texel([128, 128, 255, 255]));
		textures.insert(0, Slot::Occlusion, shared);
		textures.insert(0, Slot::Opacity, texel([255; 4]));
		textures.insert(0, Slot::Emissive, texel([255, 0, 0, 255]));
		textures.insert(1, Slot::Opacity, texel([90, 90, 90, 255]));
		let model = build(&mesh, &textures);
		assert_eq!(model.textures().len(), 5, "one image per texture, however many maps");
		let gpu = part_material(&model, 0);
		let read = |slot| gpu.map(slot).map(|m| (m.texture, m.channel));
		let mr = read(ModelSlot::Metallic).expect("metallic").0;
		assert_eq!(read(ModelSlot::Metallic), Some((mr, Some(ModelChannel::B))));
		assert_eq!(read(ModelSlot::Roughness), Some((mr, Some(ModelChannel::G))));
		assert_eq!(read(ModelSlot::Occlusion), Some((mr, Some(ModelChannel::R))));
		assert_eq!(read(ModelSlot::Normal).map(|r| r.1), Some(None));
		assert_eq!(read(ModelSlot::Opacity).map(|r| r.1), Some(Some(ModelChannel::G)));
		assert_eq!(read(ModelSlot::Emissive).map(|r| r.1), Some(None));
		assert_eq!(read(ModelSlot::Bump), None, "a map that did not load is left out");
		assert_eq!(read(ModelSlot::Diffuse), None);
		assert_eq!(gpu.emissive, Rgba::WHITE, "an emission map without a color glows white");
		assert_eq!(gpu.pbr.map(|p| (p.metallic, p.roughness)), Some((0.5, 0.25)));
		// An opacity image without alpha reads its luminance.
		let opacity = part_material(&model, 1).map(ModelSlot::Opacity);
		assert_eq!(opacity.and_then(|m| m.channel), Some(ModelChannel::Luminance));
	}

	#[test]
	fn alpha_modes_and_material_scalars_carry_over() {
		let mut m = plain("cut");
		m.alpha_mode = AlphaMode::Mask(0.4);
		(m.normal_scale, m.bump_scale, m.occlusion_strength) = ([0.5, -2.0], 0.01, 0.75);
		m.emissive = Some([2.0, 0.5, 0.0]);
		let mut mesh = shared_edge(Map::file(String::new()), Map::file(String::new()));
		mesh.materials = vec![m, plain("b")];
		let model = build(&mesh, &Textures::default());
		let gpu = part_material(&model, 0);
		assert_eq!(gpu.alpha, ModelAlpha::Mask(0.4));
		let scalars = (gpu.normal_scale, gpu.bump_scale, gpu.occlusion_strength);
		assert_eq!(scalars, ([0.5, -2.0], 0.01, 0.75));
		assert_eq!(gpu.emissive, Rgba::new(2.0, 0.5, 0.0, 1.0), "HDR emission kept");
		assert_eq!(gpu.pbr, None);
	}

	#[test]
	fn parts_without_texture_coordinates_draw_their_material_without_its_maps() {
		let mesh = obj(
			b"newmtl decal\nKd 0.5 0.5 0.5\nmap_Kd decal.png\n\
			v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
			usemtl decal\nf 1/1 2/2 3/3\nf 3 2 1\n",
		);
		assert_eq!(mesh.parts.len(), 2, "mapped and unmapped faces part ways");
		let model = build(&mesh, &diffuse_maps([Some(texel([255; 4]))]));
		let mapped = mesh
			.parts
			.iter()
			.position(|p| p.mapped)
			.expect("mapped part");
		assert_eq!(diffuse_texture(&model, mapped), Some(0));
		assert_eq!(diffuse_texture(&model, 1 - mapped), None);
		let (with, without) = (part_material(&model, mapped), part_material(&model, 1 - mapped));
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
		part_material(&build(&mesh, &diffuse_maps([texture])), 0).clone()
	}

	#[test]
	fn vrml_maps_replace_or_modulate_colors_and_alpha_by_their_channels() {
		let authored = Some(Rgba::new(0.2, 0.4, 0.6, 1.0));
		let look = |m: ModelMaterial| (m.diffuse, m.vertex_colors, m.opacity);
		assert_eq!(look(vrml(Some(texel([200, 100, 50, 255])))), (Some(WHITE), false, 0.5));
		assert_eq!(look(vrml(Some(texel([100, 50, 25, 128])))), (Some(WHITE), false, 1.0));
		assert_eq!(look(vrml(Some(texel([90, 90, 90, 255])))), (authored, true, 0.5));
		assert_eq!(look(vrml(Some(texel([60, 60, 60, 128])))), (authored, true, 1.0));
		let missing = vrml(None);
		assert_eq!(look(missing.clone()), (authored, true, 0.5));
		assert_eq!(missing.map(ModelSlot::Diffuse), None);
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
		b.diffuse_map = Some(Map::new(MapSource::Pixels(Arc::clone(&pixels))));
		b.opacity_map = Some(Map::new(MapSource::Pixels(pixels)));
		let mut mesh = shared_edge(Map::file(String::new()), Map::file(String::new()));
		mesh.materials = vec![a, b];
		let model = build(&mesh, &Textures::default());
		assert_eq!(model.textures().len(), 1, "one image, shared");
		assert_eq!(model.textures()[0].bytes, [255, 0, 0, 255, 0, 0, 128, 128]);
		let map = part_material(&model, 0).map(ModelSlot::Diffuse);
		assert_eq!(map.map(|m| (m.texture, m.wrap)), Some((0, [ModelWrap::Clamp, ModelWrap::Once])));
		assert_eq!(diffuse_texture(&model, 1), Some(0));
		let opacity = part_material(&model, 1).map(ModelSlot::Opacity);
		assert_eq!(opacity.map(|m| (m.texture, m.channel)), Some((0, Some(ModelChannel::A))));
	}

	#[test]
	fn decoded_images_tell_their_channels() {
		assert_eq!(texel([80, 80, 80, 255]).components, 1);
		assert_eq!(texel([40, 40, 40, 128]).components, 2);
		assert_eq!(texel([80, 81, 80, 255]).components, 3);
		assert_eq!(texel([40, 20, 10, 128]).components, 4);
	}

	#[test]
	fn names_hint_formats_without_a_signature() {
		assert_eq!(hint("tex\\wood.TGA").as_deref(), Some("tga"));
		assert_eq!(hint("data:image/x-tga;base64,AAAA").as_deref(), Some("tga"));
		assert_eq!(hint("image/ktx2").as_deref(), Some("ktx2"));
		assert_eq!(hint("maps.d/noext"), None);
		assert!(Texture::decode(b"not an image", "x.bin", 64).is_err());
	}

	/// A 2×1 strip of quads mirrored about its middle edge (u runs 0 → 1 →
	/// 0 along x, v along y), normal-mapped.
	fn mirrored_strip(tangents: Option<Vec<[f32; 4]>>) -> Mesh {
		let mut m = plain("bumpy");
		m.normal_map = Some(Map::file("n.png".to_owned()));
		Mesh {
			positions: vec![
				[0.0, 0.0, 0.0],
				[1.0, 0.0, 0.0],
				[2.0, 0.0, 0.0],
				[0.0, 1.0, 0.0],
				[1.0, 1.0, 0.0],
				[2.0, 1.0, 0.0],
			],
			normals: vec![[0.0, 0.0, 1.0]; 6],
			uvs: Some(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.0, 1.0]]),
			tangents,
			indices: vec![0, 1, 4, 0, 4, 3, 1, 2, 5, 1, 5, 4],
			parts: vec![part(0..12, Some(0), true)],
			materials: vec![m],
			..Mesh::default()
		}
	}

	#[test]
	fn mirrored_coordinates_get_mikktspace_tangents_of_both_handednesses() {
		let mut textures = Textures::default();
		textures.insert(0, Slot::Normal, texel([128, 128, 255, 255]));
		let model = build(&mirrored_strip(None), &textures);
		assert_eq!(model.vertices().len(), 8, "the seam's two vertices split");
		let range = model.parts()[0].range.clone();
		let corners: Vec<[f32; 4]> = model.indices()[range.start as usize..range.end as usize]
			.iter()
			.map(|&i| model.vertices()[i as usize].tangent)
			.collect();
		let near =
			|t: [f32; 4], want: [f32; 4]| t.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4);
		for (k, &t) in corners.iter().enumerate() {
			let want = if k < 6 {
				[1.0, 0.0, 0.0, 1.0]
			} else {
				[-1.0, 0.0, 0.0, -1.0]
			};
			assert!(near(t, want), "corner {k}: {t:?}, want {want:?}");
		}
		// Without a normal map nothing is generated.
		let model = build(&mirrored_strip(None), &Textures::default());
		assert!(model.vertices().iter().all(|v| v.tangent == [0.0; 4]));
		// Tangents the file has are kept.
		let given = vec![[0.0, 1.0, 0.0, 1.0]; 6];
		let model = build(&mirrored_strip(Some(given)), &textures);
		assert_eq!(model.vertices().len(), 6);
		assert!(
			model
				.vertices()
				.iter()
				.all(|v| v.tangent == [0.0, 1.0, 0.0, 1.0])
		);
	}
}
