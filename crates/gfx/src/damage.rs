//! Content hashing and damage: what a frame draws is summarized as hashes
//! (per scene command, per layer subtree, per drawn item) so unchanged layer
//! rasters and backdrop results are reused and the persistent frame is only
//! redrawn where its pixels can differ.
//! Layer filters participate in both raster-cache keys and propagated item
//! damage: a new shadow direction or color can leave the raster extent
//! unchanged.
//! Images are named by id and content version ([`image_hash`]), so texels
//! rewritten in place damage what draws them too.

use std::hash::Hasher;

use glam::{Mat4, Vec3, Vec4};
use rustc_hash::{FxHashMap, FxHasher};
use stencil_color::Rgba;

use crate::{
	renderer::ImageEntry,
	scene::{
		BlendMode, Cmd, Dash, Filter, FragmentId, GlyphEffect, GlyphInstance, ImageId, Layer, Mask,
		Paint, Radii, Rect, Scene, Shadow, ShapeSet, Stop, Tile,
	},
};

/// Edge of a damage tile, device px.
pub const TILE: u32 = 128;
/// More damage rects than this are merged into their bounding boxes.
const MAX_RECTS: usize = 24;

/// Combines two hashes (order matters).
pub fn mix(a: u64, b: u64) -> u64 {
	let mut h = FxHasher::default();
	h.write_u64(a);
	h.write_u64(b);
	h.finish()
}

/// Feeds a value's pixel-relevant content into a hasher.
pub trait Feed {
	/// Writes `self` into `h`.
	fn feed(&self, h: &mut FxHasher);
}

impl Feed for f32 {
	fn feed(&self, h: &mut FxHasher) {
		h.write_u32(self.to_bits());
	}
}

impl Feed for u64 {
	fn feed(&self, h: &mut FxHasher) {
		h.write_u64(*self);
	}
}

impl Feed for bool {
	fn feed(&self, h: &mut FxHasher) {
		h.write_u8(u8::from(*self));
	}
}

impl<T: Feed, const N: usize> Feed for [T; N] {
	fn feed(&self, h: &mut FxHasher) {
		for v in self {
			v.feed(h);
		}
	}
}

impl<T: Feed> Feed for [T] {
	fn feed(&self, h: &mut FxHasher) {
		h.write_usize(self.len());
		for v in self {
			v.feed(h);
		}
	}
}

impl<T: Feed> Feed for Option<T> {
	fn feed(&self, h: &mut FxHasher) {
		match self {
			None => h.write_u8(0),
			Some(v) => {
				h.write_u8(1);
				v.feed(h);
			},
		}
	}
}

impl<A: Feed, B: Feed> Feed for (A, B) {
	fn feed(&self, h: &mut FxHasher) {
		self.0.feed(h);
		self.1.feed(h);
	}
}

impl Feed for Rect {
	fn feed(&self, h: &mut FxHasher) {
		[self.x, self.y, self.w, self.h].feed(h);
	}
}

impl Feed for Radii {
	fn feed(&self, h: &mut FxHasher) {
		[self.tl, self.tr, self.br, self.bl].feed(h);
	}
}

impl Feed for Rgba {
	fn feed(&self, h: &mut FxHasher) {
		self.0.feed(h);
	}
}

impl Feed for Stop {
	fn feed(&self, h: &mut FxHasher) {
		self.offset.feed(h);
		self.color.feed(h);
	}
}

impl Feed for Tile {
	fn feed(&self, h: &mut FxHasher) {
		self.origin.feed(h);
		self.size.feed(h);
		self.repeat.feed(h);
		self.spacing.feed(h);
	}
}

impl Feed for ShapeSet {
	fn feed(&self, h: &mut FxHasher) {
		self.smoothness.feed(h);
		h.write_usize(self.shapes.len());
		for shape in self.shapes.iter() {
			shape.rect.feed(h);
			shape.radii.feed(h);
			shape.exponent.feed(h);
		}
	}
}

impl Feed for GlyphEffect {
	fn feed(&self, h: &mut FxHasher) {
		self.offset.feed(h);
		self.scale.feed(h);
		self.opacity.feed(h);
		self.blur.feed(h);
	}
}

impl Feed for Paint {
	fn feed(&self, h: &mut FxHasher) {
		match self {
			Self::Solid(c) => {
				h.write_u8(0);
				c.feed(h);
			},
			Self::Linear(g) => {
				h.write_u8(1);
				g.start.feed(h);
				g.end.feed(h);
				g.stops.feed(h);
				g.repeating.feed(h);
				g.tile.feed(h);
			},
			Self::Radial(g) => {
				h.write_u8(2);
				g.center.feed(h);
				g.radius.feed(h);
				g.stops.feed(h);
				g.repeating.feed(h);
				g.tile.feed(h);
			},
			Self::SvgGradient(g) => {
				h.write_u8(6);
				g.transform.to_cols_array().feed(h);
				g.geometry.feed(h);
				g.focus.feed(h);
				g.radial.feed(h);
				h.write_u8(g.spread);
				g.stops.as_ref().feed(h);
			},
			Self::ColorField(field) => {
				h.write_u8(3);
				field.time.feed(h);
				field.tile.feed(h);
				h.write_usize(field.anchors.len());
				for a in field.anchors.iter() {
					a.position.feed(h);
					a.radius.feed(h);
					a.color.feed(h);
					a.amplitude.feed(h);
					a.frequency.feed(h);
					a.phase.feed(h);
				}
			},
			Self::Mesh(mesh) => {
				h.write_u8(4);
				mesh.tile.feed(h);
				h.write_usize(mesh.vertices.len());
				for v in mesh.vertices.iter() {
					v.position.feed(h);
					v.color.feed(h);
				}
				h.write_usize(mesh.triangles.len());
				for triangle in mesh.triangles.iter() {
					for &i in triangle {
						h.write_u32(i);
					}
				}
			},
			Self::Perimeter(p) => {
				h.write_u8(5);
				p.rect.feed(h);
				p.radii.feed(h);
				p.stops.feed(h);
				p.phase.feed(h);
				p.tile.feed(h);
			},
		}
	}
}

impl Feed for Shadow {
	fn feed(&self, h: &mut FxHasher) {
		self.offset.feed(h);
		self.blur.feed(h);
		self.spread.feed(h);
		self.color.feed(h);
		self.inset.feed(h);
	}
}

impl Feed for Dash {
	fn feed(&self, h: &mut FxHasher) {
		self.pattern.feed(h);
		self.offset.feed(h);
	}
}

impl Feed for Filter {
	fn feed(&self, h: &mut FxHasher) {
		match self {
			Self::ColorMatrix(rows) => {
				h.write_u8(7);
				rows.feed(h);
			},
			Self::LuminanceToAlpha => h.write_u8(13),
			Self::Monochrome { ink, knockout, stroke } => {
				h.write_u8(17);
				ink.feed(h);
				[*knockout, *stroke].feed(h);
			},
			Self::AnalyticLens(lens) => {
				h.write_u8(8);
				lens.shape.feed(h);
				lens.strength.feed(h);
				lens.band.feed(h);
				lens.pre_blur.feed(h);
			},
			Self::Ripple { center, time, amplitude, frequency, decay, speed } => {
				h.write_u8(9);
				center.feed(h);
				[*time, *amplitude, *frequency, *decay, *speed].feed(h);
			},
			Self::VariableBlur { mask, sigma, area } => {
				h.write_u8(10);
				mask.0.feed(h);
				sigma.feed(h);
				area.feed(h);
			},
			Self::SnapshotWarp { progress, target, curvature } => {
				h.write_u8(11);
				progress.feed(h);
				target.feed(h);
				curvature.feed(h);
			},
			Self::Dissolve { progress, seed } => {
				h.write_u8(12);
				progress.feed(h);
				h.write_u32(*seed);
			},
			Self::Blur(s) => {
				h.write_u8(0);
				s.feed(h);
			},
			Self::Saturate(s) => {
				h.write_u8(1);
				s.feed(h);
			},
			Self::Brightness(s) => {
				h.write_u8(2);
				s.feed(h);
			},
			Self::Opacity(s) => {
				h.write_u8(3);
				s.feed(h);
			},
			Self::DropShadow { offset, sigma, color } => {
				h.write_u8(4);
				offset.feed(h);
				sigma.feed(h);
				color.feed(h);
			},
			Self::Outline { radius, color } => {
				h.write_u8(14);
				radius.feed(h);
				color.feed(h);
			},
			Self::Displacement { map, scale, pre_blur } => {
				h.write_u8(5);
				map.0.feed(h);
				scale.feed(h);
				pre_blur.feed(h);
			},
			Self::Melt { progress, column, seed } => {
				h.write_u8(6);
				progress.feed(h);
				column.feed(h);
				h.write_u32(*seed);
			},
		}
	}
}

impl Feed for Mask {
	fn feed(&self, h: &mut FxHasher) {
		match self {
			Self::Linear { start, end, stops, repeating } => {
				h.write_u8(0);
				start.feed(h);
				end.feed(h);
				stops.feed(h);
				repeating.feed(h);
			},
			Self::Radial { center, radius, stops, repeating } => {
				h.write_u8(1);
				center.feed(h);
				radius.feed(h);
				stops.feed(h);
				repeating.feed(h);
			},
		}
	}
}

impl Feed for BlendMode {
	fn feed(&self, h: &mut FxHasher) {
		h.write_u8(*self as u8);
	}
}

impl Feed for Mat4 {
	fn feed(&self, h: &mut FxHasher) {
		self.to_cols_array().feed(h);
	}
}

/// Hash of `v`.
pub fn hash_of<T: Feed + ?Sized>(v: &T) -> u64 {
	let mut h = FxHasher::default();
	v.feed(&mut h);
	h.finish()
}

/// Hash naming uploaded image `id` (of `images`) at its current content: id
/// and version, which
/// [`Renderer::update_image`](crate::Renderer::update_image) bumps, so what
/// draws an image rewritten in place reads as changed and misses the layer
/// rasters cached from the old texels. A removed image hashes at version 0.
pub fn image_hash(images: &FxHashMap<u64, ImageEntry>, id: ImageId) -> u64 {
	mix(id.0, images.get(&id.0).map_or(0, |e| e.version))
}

/// Hash of a filter chain, the content of the displacement maps it samples
/// ([`image_hash`]) included.
pub fn filters_hash(filters: &[Filter], images: &FxHashMap<u64, ImageEntry>) -> u64 {
	let mut h = FxHasher::default();
	filters.feed(&mut h);
	for f in filters {
		if let Filter::Displacement { map, .. } | Filter::VariableBlur { mask: map, .. } = f {
			h.write_u64(image_hash(images, *map));
		}
	}
	h.finish()
}

/// Where a layer's content is hashed from: the origin of its bounds (local
/// px). Hashes of what a layer draws are relative to it, so a subtree moved
/// as a whole keeps its hash and its cached raster.
pub const fn anchor(layer: &Layer) -> [f32; 2] {
	[layer.bounds.x, layer.bounds.y]
}

/// `r` relative to origin `o`.
fn rel(r: &Rect, o: [f32; 2]) -> Rect {
	Rect::new(r.x - o[0], r.y - o[1], r.w, r.h)
}

/// Hash of what `layer`'s own raster depends on besides its content (how it
/// composites — transform, opacity, blend, mask, backdrop — is excluded),
/// relative to its [`anchor`].
fn raster_params(layer: &Layer, images: &FxHashMap<u64, ImageEntry>, h: &mut FxHasher) {
	let o = anchor(layer);
	[layer.bounds.w, layer.bounds.h].feed(h);
	layer.clip.map(|(r, radii)| (rel(&r, o), radii)).feed(h);
	layer.shape.feed(h);
	h.write_u64(filters_hash(&layer.filters, images));
	layer.raster_scale.feed(h);
	layer.raster_offset.feed(h);
	h.write_u8(u8::from(layer.raster_hold));
}

/// Hash of everything about `layer` that affects its composite into the
/// parent besides the raster itself and where it lands (its transform).
pub fn composite_params(layer: &Layer, images: &FxHashMap<u64, ImageEntry>) -> u64 {
	let mut h = FxHasher::default();
	layer.opacity.feed(&mut h);
	layer.blend.feed(&mut h);
	layer.mask.feed(&mut h);
	layer.shape.feed(&mut h);
	h.write_u64(filters_hash(&layer.backdrop, images));
	let o = anchor(layer);
	layer
		.backdrop_shape
		.map(|(r, radii)| (rel(&r, o), radii))
		.feed(&mut h);
	h.finish()
}

/// Hash of where `layer`'s content lands in its parent's content, relative
/// to the parent's anchor `parent`: an affine transform with its
/// translation taken between the two anchors; a perspective one (not
/// translation-invariant) with both anchors.
fn placement(layer: &Layer, parent: [f32; 2]) -> u64 {
	let m = layer.transform;
	let o = anchor(layer);
	let mut h = FxHasher::default();
	if m.x_axis.w == 0.0 && m.y_axis.w == 0.0 && m.z_axis.w == 0.0 && m.w_axis.w == 1.0 {
		let at = m.transform_point3(Vec3::new(o[0], o[1], 0.0));
		let mut moved = m;
		moved.w_axis = Vec4::new(at.x - parent[0], at.y - parent[1], at.z, 1.0);
		moved.feed(&mut h);
	} else {
		(m, (o, parent)).feed(&mut h);
	}
	h.finish()
}

/// Per-command hashes of a scene. Every hash is relative to the [`anchor`]
/// of the innermost enclosing layer (top-level commands: absolute), so
/// planners that need the absolute content mix in that anchor.
#[derive(Debug, Default)]
pub struct SceneHashes {
	/// Per command: the command's own content (drawing commands and clips).
	pub cmd:            Vec<u64>,
	/// Per `PushLayer` command: its subtree's raster content (raster
	/// parameters plus every command inside, nested layers included),
	/// independent of where the layer lies.
	pub layer:          Vec<u64>,
	/// Per `PushLayer`: cursor immediately after its matching pop, or EOF.
	pub end:            Vec<usize>,
	/// Per `PushLayer`: a descendant (not the layer itself) has a backdrop.
	pub backdrop_below: Vec<bool>,
	/// Content hash of every recording the scene's canvas plans inline
	/// ([`crate::inline`]), by fragment: a reference to one hashes as its
	/// commands, not its version. Set by the inline prepass before
	/// [`Self::compute`], which only reads it.
	pub inlined:        FxHashMap<FragmentId, u64>,
}

impl SceneHashes {
	/// Order-independent hash of [`Self::inlined`] (0 when nothing is
	/// inlined): what the command hashes read besides the scene and images.
	pub fn inlined_key(&self) -> u64 {
		self
			.inlined
			.iter()
			.fold(0, |k, (id, content)| k.wrapping_add(mix(id.get(), *content)))
	}

	/// Recomputes the hashes of `scene`, whose images are `images`.
	pub fn compute(&mut self, scene: &Scene, images: &FxHashMap<u64, ImageEntry>) {
		let n = scene.cmds.len();
		self.cmd.clear();
		self.cmd.resize(n, 0);
		self.layer.clear();
		self.layer.resize(n, 0);
		self.end.clear();
		self.end.resize(n, n);
		self.backdrop_below.clear();
		self.backdrop_below.resize(n, false);
		// Number of backdrop layers seen so far. Comparing at push/pop
		// marks descendants without walking every open ancestor.
		let mut backdrops = 0usize;
		// Open layers: (push index, subtree hasher, backdrop count at push,
		// anchor).
		let mut open: Vec<(usize, FxHasher, usize, [f32; 2])> = Vec::new();
		let mut top = FxHasher::default();
		for (i, cmd) in scene.cmds.iter().enumerate() {
			let origin = open.last().map_or([0.0; 2], |o| o.3);
			let own = match cmd {
				Cmd::PushLayer(layer) => {
					let mut h = FxHasher::default();
					raster_params(layer, images, &mut h);
					backdrops += usize::from(!layer.backdrop.is_empty());
					open.push((i, h, backdrops, anchor(layer)));
					continue;
				},
				Cmd::PopLayer => {
					let Some((at, h, before, _)) = open.pop() else {
						continue;
					};
					self.end[at] = i + 1;
					self.backdrop_below[at] = backdrops != before;
					let content = h.finish();
					self.layer[at] = content;
					let Cmd::PushLayer(layer) = &scene.cmds[at] else {
						continue;
					};
					let parent = open.last().map_or([0.0; 2], |p| p.3);
					let at = placement(layer, parent);
					mix(mix(composite_params(layer, images), content), at)
				},
				_ => cmd_hash(scene, cmd, images, &self.inlined, origin),
			};
			self.cmd[i] = own;
			let h = open.last_mut().map_or(&mut top, |o| &mut o.1);
			h.write_u64(own);
		}
		// Unbalanced pushes: close them like the planner does (at the end).
		while let Some((at, h, before, _)) = open.pop() {
			self.backdrop_below[at] = backdrops != before;
			self.layer[at] = h.finish();
		}
	}
}

/// Hash of a glyph run's glyphs (each one's key and position relative to
/// `o`). Text dominates a frame's hashing, and one hasher would wait out a
/// multiply per word, so glyphs are dealt round-robin to [`LANES`]
/// independent hashers, two words per glyph.
fn glyphs_hash(run: &[GlyphInstance], o: [f32; 2]) -> u64 {
	let word = |g: &GlyphInstance| {
		u64::from((g.x - o[0]).to_bits()) | u64::from((g.y - o[1]).to_bits()) << 32
	};
	let mut lanes: [FxHasher; LANES] = Default::default();
	let (chunks, rest) = run.as_chunks::<LANES>();
	for chunk in chunks {
		for (lane, g) in lanes.iter_mut().zip(chunk) {
			lane.write_u64(g.key.0);
			lane.write_u64(word(g));
		}
	}
	let mut h = FxHasher::default();
	h.write_usize(run.len());
	for g in rest {
		h.write_u64(g.key.0);
		h.write_u64(word(g));
	}
	for lane in &lanes {
		h.write_u64(lane.finish());
	}
	h.finish()
}

/// Hashers [`glyphs_hash`] interleaves: enough to hide multiply latency.
const LANES: usize = 4;

/// Hash of one non-layer command's content, its geometry relative to `o`.
fn cmd_hash(
	scene: &Scene,
	cmd: &Cmd,
	images: &FxHashMap<u64, ImageEntry>,
	inlined: &FxHashMap<FragmentId, u64>,
	o: [f32; 2],
) -> u64 {
	let mut h = FxHasher::default();
	match cmd {
		Cmd::PushLayer(_) | Cmd::PopLayer => {},
		Cmd::PushClip(rect, radii) => {
			h.write_u8(1);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
		},
		Cmd::PopClip => h.write_u8(2),
		Cmd::FillPath { path, rule, transform, paint } => {
			h.write_u8(13);
			h.write_u64(path.hash());
			h.write_u8(*rule as u8);
			transform.matrix2.to_cols_array().feed(&mut h);
			[transform.translation.x - o[0], transform.translation.y - o[1]].feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::StrokePath { path, stroke_key, transform, paint, .. } => {
			h.write_u8(14);
			h.write_u64(path.hash());
			h.write_u64(*stroke_key);
			transform.matrix2.to_cols_array().feed(&mut h);
			[transform.translation.x - o[0], transform.translation.y - o[1]].feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::PushPathClip { path, rule, transform } => {
			h.write_u8(15);
			h.write_u64(path.hash());
			h.write_u8(*rule as u8);
			transform.matrix2.to_cols_array().feed(&mut h);
			[transform.translation.x - o[0], transform.translation.y - o[1]].feed(&mut h);
		},
		Cmd::FillShape { shape, paint } => {
			h.write_u8(11);
			shape.feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::GlyphsEffects { range, effects, paint } => {
			h.write_u8(12);
			h.write_u64(glyphs_hash(&scene.glyphs[range.clone()], o));
			scene.glyph_effects[effects.clone()].feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::Fill { rect, radii, paint } => {
			h.write_u8(3);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::Border { rect, radii, widths, colors, styles } => {
			h.write_u8(4);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			widths.feed(&mut h);
			colors.feed(&mut h);
			for s in styles {
				h.write_u8(*s as u8);
			}
		},
		Cmd::Ring { rect, radii, width, paint } => {
			h.write_u8(5);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			width.feed(&mut h);
			paint.feed(&mut h);
		},
		Cmd::Shadow { rect, radii, shadow } => {
			h.write_u8(6);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			shadow.feed(&mut h);
		},
		Cmd::Glyphs { range, paint } => {
			h.write_u8(7);
			h.write_u64(glyphs_hash(&scene.glyphs[range.clone()], o));
			paint.feed(&mut h);
		},
		Cmd::SvgRaster { source, transform } => {
			h.write_u8(16);
			h.write_u64(source.id());
			transform.matrix2.to_cols_array().feed(&mut h);
			[transform.translation.x - o[0], transform.translation.y - o[1]].feed(&mut h);
		},
		Cmd::Image { rect, radii, image, opacity, sampling } => {
			h.write_u8(8);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			h.write_u64(image_hash(images, *image));
			opacity.feed(&mut h);
			h.write_u8(*sampling as u8);
		},
		Cmd::Model { rect, radii, model, view } => {
			h.write_u8(17);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			h.write_u64(model.id());
			view.clip.to_cols_array().feed(&mut h);
			view.view.to_cols_array().feed(&mut h);
			view.base.feed(&mut h);
			view.point_size.feed(&mut h);
		},
		Cmd::Mask { rect, mask, paint } => {
			h.write_u8(9);
			rel(rect, o).feed(&mut h);
			h.write_u64(image_hash(images, *mask));
			paint.feed(&mut h);
		},
		Cmd::Stroke { points, width, paint, dash, round_caps } => {
			h.write_u8(10);
			let pts = &scene.points[points.clone()];
			h.write_usize(pts.len());
			for p in pts {
				[p[0] - o[0], p[1] - o[1]].feed(&mut h);
			}
			width.feed(&mut h);
			paint.feed(&mut h);
			dash.feed(&mut h);
			round_caps.feed(&mut h);
		},
		// A leaf: the version stands for the recording, which is never walked,
		// unless it is planned inline, whose commands then hash it.
		Cmd::Fragment { rect, fragment } => {
			h.write_u8(18);
			rel(rect, o).feed(&mut h);
			h.write_u64(fragment.id.get());
			match inlined.get(&fragment.id) {
				Some(content) => {
					h.write_u8(1);
					h.write_u64(*content);
				},
				None => h.write_u64(fragment.version),
			}
			fragment.size.feed(&mut h);
		},
	}
	h.finish()
}

/// Per-tile hashes of a surface's drawn items: tile `t` hashes, in drawing
/// order, every item whose bounds touch it.
pub fn tile_hashes(
	items: &[(Rect, u64)],
	origin: [f32; 2],
	scale: f32,
	[w, h]: [u32; 2],
	seed: u64,
	out: &mut Vec<u64>,
) {
	let nx = w.div_ceil(TILE) as usize;
	let ny = h.div_ceil(TILE) as usize;
	out.clear();
	out.resize(nx * ny, seed);
	let t = TILE as f32;
	for (r, hash) in items {
		let x0 = ((r.x - origin[0]) * scale / t).floor().max(0.0);
		let y0 = ((r.y - origin[1]) * scale / t).floor().max(0.0);
		let x1 = ((r.right() - origin[0]) * scale / t).floor();
		let y1 = ((r.bottom() - origin[1]) * scale / t).floor();
		if !(x1 >= x0 && y1 >= y0) || x0 >= nx as f32 || y0 >= ny as f32 {
			continue;
		}
		let (x0, y0) = (x0 as usize, y0 as usize);
		let x1 = (x1 as usize).min(nx - 1);
		let y1 = (y1 as usize).min(ny - 1);
		for ty in y0..=y1 {
			for tile in &mut out[ty * nx + x0..=ty * nx + x1] {
				*tile = mix(*tile, *hash);
			}
		}
	}
}

/// Device-px rects `[x, y, w, h]` covering the tiles whose hashes differ
/// (all of them when `prev` does not match in size), clamped to `[w, h]`.
pub fn damaged_tiles(prev: &[u64], cur: &[u64], [w, h]: [u32; 2], out: &mut Vec<[u32; 4]>) {
	let nx = w.div_ceil(TILE) as usize;
	if prev.len() != cur.len() {
		out.push([0, 0, w, h]);
		return;
	}
	// Row runs of damaged tiles, then runs with equal columns stacked.
	let mut open: Vec<[u32; 4]> = Vec::new();
	for (ty, row) in cur.chunks(nx.max(1)).enumerate() {
		let mut runs: Vec<(usize, usize)> = Vec::new();
		let mut tx = 0;
		while tx < row.len() {
			if row[tx] == prev[ty * nx + tx] {
				tx += 1;
				continue;
			}
			let start = tx;
			while tx < row.len() && row[tx] != prev[ty * nx + tx] {
				tx += 1;
			}
			runs.push((start, tx));
		}
		let y = ty as u32 * TILE;
		let mut next: Vec<[u32; 4]> = Vec::new();
		for (a, b) in runs {
			let x = a as u32 * TILE;
			let rw = (b - a) as u32 * TILE;
			if let Some(i) = open
				.iter()
				.position(|r| r[0] == x && r[2] == rw && r[1] + r[3] == y)
			{
				let mut r = open.swap_remove(i);
				r[3] += TILE;
				next.push(r);
			} else {
				next.push([x, y, rw, TILE]);
			}
		}
		out.append(&mut open);
		open = next;
	}
	out.append(&mut open);
	for r in out.iter_mut() {
		r[2] = r[2].min(w.saturating_sub(r[0]));
		r[3] = r[3].min(h.saturating_sub(r[1]));
	}
	out.retain(|r| r[2] > 0 && r[3] > 0);
}

/// Merges rects until they are pairwise disjoint (scissored redraw would blend
/// overlaps twice), joining touching ones when that wastes little area, and
/// bounds the count so the redraw stays cheap to encode.
pub fn normalize(rects: &mut Vec<[u32; 4]>) {
	let touch = |a: &[u32; 4], b: &[u32; 4]| {
		a[0] <= b[0] + b[2] && b[0] <= a[0] + a[2] && a[1] <= b[1] + b[3] && b[1] <= a[1] + a[3]
	};
	let overlap = |a: &[u32; 4], b: &[u32; 4]| {
		a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
	};
	let union = |a: &[u32; 4], b: &[u32; 4]| {
		let x = a[0].min(b[0]);
		let y = a[1].min(b[1]);
		let r = (a[0] + a[2]).max(b[0] + b[2]);
		let bt = (a[1] + a[3]).max(b[1] + b[3]);
		[x, y, r - x, bt - y]
	};
	let area = |r: &[u32; 4]| u64::from(r[2]) * u64::from(r[3]);
	loop {
		let mut merged = false;
		'outer: for i in 0..rects.len() {
			for j in i + 1..rects.len() {
				let u = union(&rects[i], &rects[j]);
				let cheap = area(&u) <= (area(&rects[i]) + area(&rects[j])) * 5 / 4;
				if overlap(&rects[i], &rects[j]) || (touch(&rects[i], &rects[j]) && cheap) {
					rects[i] = u;
					rects.swap_remove(j);
					merged = true;
					break 'outer;
				}
			}
		}
		if merged {
			continue;
		}
		if rects.len() <= MAX_RECTS {
			break;
		}
		// Merge the pair whose union adds the least area.
		let mut best = (0, 1, u64::MAX);
		for i in 0..rects.len() {
			for j in i + 1..rects.len() {
				let u = union(&rects[i], &rects[j]);
				let extra = area(&u).saturating_sub(area(&rects[i]) + area(&rects[j]));
				if extra < best.2 {
					best = (i, j, extra);
				}
			}
		}
		rects[best.0] = union(&rects[best.0], &rects[best.1]);
		rects.swap_remove(best.1);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn changed_tiles_become_merged_rects() {
		let prev = vec![0_u64; 4 * 3];
		let mut cur = prev.clone();
		for t in [1, 2, 5, 6] {
			cur[t] = 1;
		}
		cur[11] = 7;
		let mut rects = Vec::new();
		damaged_tiles(&prev, &cur, [4 * TILE, 3 * TILE - 10], &mut rects);
		normalize(&mut rects);
		rects.sort_unstable();
		assert_eq!(rects, vec![[TILE, 0, 2 * TILE, 2 * TILE], [3 * TILE, 2 * TILE, TILE, TILE - 10]]);
	}

	#[test]
	fn layer_index_tracks_nested_backdrops_and_unclosed_layers() {
		let plain = Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0));
		let mut glass = plain.clone();
		glass.backdrop.push(Filter::Blur(2.0));
		let mut scene = Scene::new();
		scene.pop_layer(); // An unmatched pop does not open a subtree.
		scene.push_layer(plain.clone()); // 1: contains glass at 3.
		scene.push_layer(plain.clone()); // 2: contains glass at 3.
		scene.push_layer(glass.clone()); // 3: own backdrop is not a descendant.
		scene.pop_layer(); // 4
		scene.pop_layer(); // 5
		scene.push_layer(plain.clone()); // 6: sibling glass must not leak in.
		scene.pop_layer(); // 7
		scene.pop_layer(); // 8
		scene.push_layer(plain); // 9: unclosed ancestors still see descendants.
		scene.push_layer(glass); // 10
		let mut hashes = SceneHashes::default();
		hashes.compute(&scene, &FxHashMap::default());
		for (at, end, backdrop) in
			[(1, 9, true), (2, 6, true), (3, 5, false), (6, 8, false), (9, 11, true), (10, 11, false)]
		{
			assert_eq!(hashes.end[at], end, "layer {at}");
			assert_eq!(hashes.backdrop_below[at], backdrop, "layer {at}");
		}
		hashes.compute(&Scene::new(), &FxHashMap::default());
		assert!(hashes.end.is_empty());
		assert!(hashes.backdrop_below.is_empty());
	}

	#[test]
	fn glyph_run_hash_sees_every_glyph() {
		use crate::scene::GlyphKey;
		let paint = Paint::Solid(Rgba::BLACK);
		// The hashes of a run (its command, its layer's content) drawn in a
		// layer at `at`.
		let hash = |glyphs: &[GlyphInstance], at: f32| {
			let mut s = Scene::new();
			s.push_layer(Layer::new(Rect::new(at, at, 100.0, 20.0)));
			let moved: Vec<GlyphInstance> = glyphs
				.iter()
				.map(|g| GlyphInstance { x: g.x + at, y: g.y + at, ..*g })
				.collect();
			s.glyphs(&moved, &paint);
			s.pop_layer();
			let mut h = SceneHashes::default();
			h.compute(&s, &FxHashMap::default());
			(h.cmd[1], h.layer[0])
		};
		// Lengths around the lane count: full chunks, remainders, both.
		for len in 1..=2 * LANES + 1 {
			let run: Vec<GlyphInstance> = (0..len)
				.map(|i| GlyphInstance { key: GlyphKey(i as u64 + 1), x: i as f32 * 8.0, y: 15.0 })
				.collect();
			let base = hash(&run, 0.0);
			assert_eq!(hash(&run, 40.0), base, "len {len}: a moved layer keeps its content hash");
			assert_ne!(hash(&run[..len - 1], 0.0).0, base.0, "len {len}: dropped last glyph");
			for i in 0..len {
				let mut key = run.clone();
				key[i].key = GlyphKey(99);
				let mut x = run.clone();
				x[i].x += 1.0;
				let mut y = run.clone();
				y[i].y += 1.0;
				for (what, changed) in [("key", key), ("x", x), ("y", y)] {
					let (cmd, layer) = hash(&changed, 0.0);
					assert_ne!(cmd, base.0, "len {len}: {what} of glyph {i}");
					assert_ne!(layer, base.1, "len {len}: {what} of glyph {i} in the layer");
				}
			}
		}
	}

	#[test]
	fn layer_hash_ignores_composite_params_but_sees_content() {
		let build = |x: f32, opacity: f32| {
			let mut s = Scene::new();
			let mut l = Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0));
			l.opacity = opacity;
			s.push_layer(l);
			s.fill(Rect::new(x, 0.0, 5.0, 5.0), Radii::ZERO, &Paint::Solid(Rgba::BLACK));
			s.pop_layer();
			let mut h = SceneHashes::default();
			h.compute(&s, &FxHashMap::default());
			(h.layer[0], h.cmd[2])
		};
		let (a, a_item) = build(0.0, 1.0);
		let (b, b_item) = build(0.0, 0.5);
		let (c, _) = build(1.0, 1.0);
		assert_eq!(a, b, "opacity only affects the composite");
		assert_ne!(a_item, b_item, "but the parent's item sees it");
		assert_ne!(a, c, "content changes the raster hash");
	}

	#[test]
	fn outline_hash_sees_radius_and_color() {
		let hash = |radius: f32, color: Rgba| {
			filters_hash(&[Filter::Outline { radius, color }], &FxHashMap::default())
		};
		let base = hash(2.0, Rgba::WHITE);
		assert_eq!(hash(2.0, Rgba::WHITE), base);
		assert_ne!(hash(3.0, Rgba::WHITE), base, "radius");
		assert_ne!(hash(2.0, Rgba::BLACK), base, "color");
		let shadow = Filter::DropShadow { offset: [0.0; 2], sigma: 2.0, color: Rgba::WHITE };
		assert_ne!(filters_hash(&[shadow], &FxHashMap::default()), base, "another filter");
	}
}
