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

use stencil_color::Rgba;
use stencil_hash::{ContentHasher, HashMap, hasher};
use stencil_math::{Insets, Mat4, Size, Vec2, Vec3, Vec4};

use crate::{
	Rect,
	renderer::ImageEntry,
	scene::{
		BlendMode, Cmd, Dash, Filter, FragmentId, GlyphEffect, GlyphInstance, ImageId, Layer, Mask,
		Paint, Radii, Scene, Shadow, ShapeSet, Stop, Tile,
	},
};

/// Edge of a damage tile, device px.
pub const TILE: u32 = 128;
/// More damage rects than this are merged into their bounding boxes.
const MAX_RECTS: usize = 24;
/// Share of a frame's texels, as `(numerator, denominator)`, from which its
/// damage counts as the whole frame ([`whole_if_most`]).
const MOST: (u64, u64) = (3, 4);

/// Combines two in-memory fingerprints in order. Rotate the running hash
/// before adding the next word; the odd multiply and xor-fold disperse its
/// bits without setting up a streaming hasher for every tile intersection.
#[inline]
pub const fn mix(a: u64, b: u64) -> u64 {
	let x = a
		.rotate_left(27)
		.wrapping_add(b ^ 0x9e37_79b9_7f4a_7c15)
		.wrapping_mul(0x9fb2_1c65_1e98_df25);
	x ^ (x >> 31)
}

/// Feeds a value's pixel-relevant content into a hasher.
pub trait Feed {
	/// Writes `self` into `h`.
	fn feed(&self, h: &mut ContentHasher);
}

impl Feed for f32 {
	fn feed(&self, h: &mut ContentHasher) {
		h.write_u32(self.to_bits());
	}
}

impl Feed for u64 {
	fn feed(&self, h: &mut ContentHasher) {
		h.write_u64(*self);
	}
}

impl Feed for bool {
	fn feed(&self, h: &mut ContentHasher) {
		h.write_u8(u8::from(*self));
	}
}

impl<T: Feed, const N: usize> Feed for [T; N] {
	fn feed(&self, h: &mut ContentHasher) {
		for v in self {
			v.feed(h);
		}
	}
}

impl<T: Feed> Feed for [T] {
	fn feed(&self, h: &mut ContentHasher) {
		h.write_usize(self.len());
		for v in self {
			v.feed(h);
		}
	}
}

impl<T: Feed> Feed for &T {
	fn feed(&self, h: &mut ContentHasher) {
		T::feed(self, h);
	}
}

impl<T: Feed> Feed for Option<T> {
	fn feed(&self, h: &mut ContentHasher) {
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
	fn feed(&self, h: &mut ContentHasher) {
		self.0.feed(h);
		self.1.feed(h);
	}
}

impl Feed for Rect {
	fn feed(&self, h: &mut ContentHasher) {
		[self.x, self.y, self.w, self.h].feed(h);
	}
}

impl Feed for Vec2 {
	fn feed(&self, h: &mut ContentHasher) {
		self.x.feed(h);
		self.y.feed(h);
	}
}

impl Feed for Size {
	fn feed(&self, h: &mut ContentHasher) {
		self.w.feed(h);
		self.h.feed(h);
	}
}

impl Feed for Insets {
	fn feed(&self, h: &mut ContentHasher) {
		self.top.feed(h);
		self.right.feed(h);
		self.bottom.feed(h);
		self.left.feed(h);
	}
}

impl Feed for Radii {
	fn feed(&self, h: &mut ContentHasher) {
		[self.tl, self.tr, self.br, self.bl].feed(h);
		self.exponent.feed(h);
	}
}

impl Feed for Rgba {
	fn feed(&self, h: &mut ContentHasher) {
		self.0.feed(h);
	}
}

impl Feed for Stop {
	fn feed(&self, h: &mut ContentHasher) {
		self.offset.feed(h);
		self.color.feed(h);
	}
}

impl Feed for Tile {
	fn feed(&self, h: &mut ContentHasher) {
		self.origin.feed(h);
		self.size.feed(h);
		self.repeat.feed(h);
		self.spacing.feed(h);
	}
}

impl Feed for ShapeSet {
	fn feed(&self, h: &mut ContentHasher) {
		self.smoothness.feed(h);
		self.stroke.feed(h);
		h.write_u8(self.align as u8);
		h.write_usize(self.shapes.len());
		for shape in self.shapes.iter() {
			shape.rect.feed(h);
			shape.radii.feed(h);
			shape.exponent.feed(h);
		}
	}
}

impl Feed for GlyphEffect {
	fn feed(&self, h: &mut ContentHasher) {
		self.offset.feed(h);
		self.scale.feed(h);
		self.opacity.feed(h);
		self.blur.feed(h);
	}
}

impl Feed for Paint {
	fn feed(&self, h: &mut ContentHasher) {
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
			Self::Conic(g) => {
				h.write_u8(3);
				g.center.feed(h);
				g.angle.feed(h);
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
			Self::Custom { kind, data, tile, offset } => {
				h.write_u8(7);
				h.write_u16(kind.id());
				data.feed(h);
				tile.feed(h);
				offset.feed(h);
			},
		}
	}
}

impl Feed for Shadow {
	fn feed(&self, h: &mut ContentHasher) {
		self.offset.feed(h);
		self.blur.feed(h);
		self.spread.feed(h);
		self.color.feed(h);
		self.inset.feed(h);
	}
}

impl Feed for Dash {
	fn feed(&self, h: &mut ContentHasher) {
		self.pattern.feed(h);
		self.offset.feed(h);
	}
}

impl Feed for Filter {
	fn feed(&self, h: &mut ContentHasher) {
		match self {
			Self::ColorMatrix(rows) => {
				h.write_u8(7);
				rows.feed(h);
			},
			Self::LuminanceToAlpha => h.write_u8(13),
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
			Self::Displacement { map, scale, pre_blur } => {
				h.write_u8(5);
				map.0.feed(h);
				scale.feed(h);
				pre_blur.feed(h);
			},
			Self::Custom { kind, params, aux, shape } => {
				h.write_u8(15);
				h.write_u16(kind.id());
				params.as_slice().feed(h);
				aux.map(|image| image.0).feed(h);
				shape.feed(h);
			},
		}
	}
}

impl Feed for Mask {
	fn feed(&self, h: &mut ContentHasher) {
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
			Self::Conic { center, angle, stops, repeating } => {
				h.write_u8(2);
				center.feed(h);
				angle.feed(h);
				stops.feed(h);
				repeating.feed(h);
			},
		}
	}
}

impl Feed for BlendMode {
	fn feed(&self, h: &mut ContentHasher) {
		h.write_u8(*self as u8);
	}
}

impl Feed for Mat4 {
	fn feed(&self, h: &mut ContentHasher) {
		self.to_cols_array().feed(h);
	}
}

/// Hash of `v`.
pub fn hash_of<T: Feed + ?Sized>(v: &T) -> u64 {
	let mut h = hasher();
	v.feed(&mut h);
	h.finish()
}

/// Hash naming uploaded image `id` (of `images`) at its current content: id
/// and version, which
/// [`Renderer::update_image`](crate::Renderer::update_image) bumps, so what
/// draws an image rewritten in place reads as changed and misses the layer
/// rasters cached from the old texels. An absent (removed) image hashes apart
/// from every version of a live one, so what drew it reads as changed once it
/// is gone; ids are never reused, so no later image shares an id's hashes.
pub fn image_hash(images: &HashMap<u64, ImageEntry>, id: ImageId) -> u64 {
	hash_of(&(id.0, images.get(&id.0).map(|e| e.version)))
}

/// Hash of a filter chain, the content of the displacement maps it samples
/// ([`image_hash`]) included.
pub fn filters_hash(filters: &[Filter], images: &HashMap<u64, ImageEntry>) -> u64 {
	let mut h = hasher();
	filters.feed(&mut h);
	for f in filters {
		if let Some(map) = f.image() {
			h.write_u64(image_hash(images, map));
		}
	}
	h.finish()
}

/// Where a layer's content is hashed from: the origin of its bounds (local
/// px). Hashes of what a layer draws are relative to it, so a subtree moved
/// as a whole keeps its hash and its cached raster.
pub const fn anchor(layer: &Layer) -> Vec2 {
	layer.bounds.origin()
}

/// The step geometry inside a layer is hashed in, from the layer's
/// [`anchor`]: 1/64 logical px.
///
/// The same content recorded somewhere else comes out of f32 arithmetic with
/// other last bits (a third of a px is no binary fraction), and a layer that
/// only moved must hash the same to keep its raster. The step is the
/// layout's own unit, which the UI rounds coordinates to before it snaps
/// them to pixels, so geometry that differs on purpose differs by a step or
/// more. The device grids of 1x, 2x and 4x are whole steps, half a step
/// from where rounding turns; the thirds of 3x lie a sixth of a step
/// (0.0026 px) from there, ten times the rounding error of coordinates
/// below 4096 px. Contents that hash the same differ by less than a step in
/// every coordinate: under 1/32 device px at 2x and 3/64 at 3x, a twentieth
/// of an edge pixel's coverage at most, never a moved or missing pixel.
pub const STEP: f32 = 1.0 / 64.0;

/// What, added to a distance and taken off again, leaves the distance
/// rounded to [`STEP`]: f32 values from 2^17 to 2^18 lie one step apart,
/// which holds distances under 65536 px (farther ones round to the coarser
/// spacing they reach). Two additions and no call, where `f32::round` is a
/// call on baseline x86-64, twice a glyph.
const SNAP: f32 = 1.5 * 8_388_608.0 * STEP;

/// Steps per texel a layer's raster offset is hashed in: as coarse as the
/// planner tells the phases of a raster's texel grid apart (`PHASES` in
/// plan.rs), which a layer moved by whole texels changes by rounding alone.
const PHASES: f32 = 16.0;

/// A raster offset in whole [`PHASES`] steps (one zero for both signs).
fn phase(v: f32) -> f32 {
	let steps = (v * PHASES).round();
	if steps == 0.0 { 0.0 } else { steps }
}

/// What a command's geometry is hashed from: the [`anchor`] of the layer it
/// is drawn in, in whole [`STEP`]s, or the canvas itself, exactly (where
/// something sits on its canvas decides what is damaged).
#[derive(Copy, Clone, Debug)]
struct Origin {
	at:   Vec2,
	/// [`SNAP`], or 0 to keep every distance as it is.
	snap: f32,
}

impl Origin {
	/// The canvas's own origin: distances from it are positions, kept exact.
	const CANVAS: Self = Self { at: Vec2::splat(0.0), snap: 0.0 };

	/// `layer`'s anchor.
	const fn of(layer: &Layer) -> Self {
		Self { at: anchor(layer), snap: SNAP }
	}

	/// `v`, a length or a distance from the origin, as it is hashed.
	const fn snapped(self, v: f32) -> f32 {
		if self.snap == 0.0 {
			v + 0.0
		} else {
			(v + self.snap) - self.snap
		}
	}

	/// Horizontal position `x` from the origin.
	const fn x(self, x: f32) -> f32 {
		debug_assert!(self.snap != 0.0 || self.at.x == 0.0 && self.at.y == 0.0);
		if self.snap == 0.0 {
			x + 0.0
		} else {
			self.snapped(x - self.at.x)
		}
	}

	/// Vertical position `y` from the origin.
	const fn y(self, y: f32) -> f32 {
		debug_assert!(self.snap != 0.0 || self.at.x == 0.0 && self.at.y == 0.0);
		if self.snap == 0.0 {
			y + 0.0
		} else {
			self.snapped(y - self.at.y)
		}
	}

	/// The point `p` from the origin.
	const fn point(self, p: Vec2) -> Vec2 {
		Vec2::new(self.x(p.x), self.y(p.y))
	}
}

/// `r` as it is hashed from `o`: where it lies and how large it is.
const fn rel(r: &Rect, o: Origin) -> Rect {
	Rect::new(o.x(r.x), o.y(r.y), o.snapped(r.w), o.snapped(r.h))
}

/// Hash of what `layer`'s own raster depends on besides its content (how it
/// composites — transform, opacity, blend, mask, backdrop — is excluded),
/// relative to its [`anchor`].
fn raster_params(layer: &Layer, images: &HashMap<u64, ImageEntry>, h: &mut ContentHasher) {
	let o = Origin::of(layer);
	[o.snapped(layer.bounds.w), o.snapped(layer.bounds.h)].feed(h);
	layer.clip.map(|(r, radii)| (rel(&r, o), radii)).feed(h);
	layer.shape.feed(h);
	h.write_u64(filters_hash(&layer.filters, images));
	layer.raster_scale.feed(h);
	layer.raster_offset.map(|at| at.map(phase)).feed(h);
	h.write_u8(u8::from(layer.raster_hold));
}

/// Hash of everything about `layer` that affects its composite into the
/// parent besides the raster itself and where it lands (its transform).
pub fn composite_params(layer: &Layer, images: &HashMap<u64, ImageEntry>) -> u64 {
	composite_with_opacity(layer, layer.opacity, images)
}

fn composite_with_opacity(layer: &Layer, opacity: f32, images: &HashMap<u64, ImageEntry>) -> u64 {
	let mut h = hasher();
	opacity.feed(&mut h);
	layer.blend.feed(&mut h);
	layer.mask.feed(&mut h);
	layer.shape.feed(&mut h);
	h.write_u64(filters_hash(&layer.backdrop, images));
	layer.sense.as_ref().map(|s| s.id).feed(&mut h);
	layer.vibrancy.map(crate::Vibrancy::bias).feed(&mut h);
	let o = Origin::of(layer);
	layer
		.backdrop_shape
		.map(|(r, radii)| (rel(&r, o), radii))
		.feed(&mut h);
	h.finish()
}

/// Hash of where `layer`'s content lands in its parent's content, from the
/// parent's origin `parent`: an affine transform with its translation taken
/// between the two anchors; a perspective one (not translation-invariant)
/// with both anchors.
fn placement(layer: &Layer, m: &Mat4, parent: Origin) -> u64 {
	let o = anchor(layer);
	let mut h = hasher();
	if m.x_axis.w == 0.0 && m.y_axis.w == 0.0 && m.z_axis.w == 0.0 && m.w_axis.w == 1.0 {
		let at = m.transform_point3(Vec3::new(o[0], o[1], 0.0));
		let mut moved = *m;
		moved.w_axis = Vec4::new(parent.x(at.x), parent.y(at.y), at.z, 1.0);
		moved.feed(&mut h);
	} else {
		(*m, (o, parent.at)).feed(&mut h);
	}
	h.finish()
}

/// Precomputed static hashes of appended chunks. A nonzero hash marked
/// `inside` was computed against a layer supplied by the chunk itself.
/// Other hashes hold only on the canvas; an enclosing layer changes them.
#[derive(Clone, Default)]
pub struct ChunkHashes {
	hashes: Vec<u64>,
	inside: Vec<bool>,
}

impl ChunkHashes {
	/// Capacity for an empty recording replacing a still-held one.
	pub(crate) fn reserve_like(&mut self, other: &Self) {
		self.hashes.reserve_exact(other.hashes.len());
		self.inside.reserve_exact(other.inside.len());
	}

	/// Room for `other`'s hashes, so appending them does not grow this one
	/// under the copy.
	pub(crate) fn reserve_append(&mut self, other: &Self) {
		self.hashes.reserve(other.hashes.len());
		self.inside.reserve(other.inside.len());
	}

	pub(crate) fn clear(&mut self) {
		self.hashes.clear();
		self.inside.clear();
	}

	pub(crate) fn invalidate(&mut self, at: usize) {
		if let Some(hash) = self.hashes.get_mut(at) {
			*hash = 0;
		}
	}

	pub(crate) fn append(&mut self, at: usize, other: &Self) {
		if !other.hashes.is_empty() {
			self.hashes.resize(at, 0);
			self.inside.resize(at, false);
			self.hashes.extend_from_slice(&other.hashes);
			self.inside.extend_from_slice(&other.inside);
		}
	}

	fn get(&self, at: usize, inside: bool) -> Option<u64> {
		let hash = *self.hashes.get(at)?;
		(hash != 0 && self.inside[at] == inside).then_some(hash)
	}
}

/// Per-command hashes of a scene. Every hash is relative to the [`anchor`]
/// of the innermost enclosing layer, in whole [`STEP`]s (top-level commands:
/// absolute and exact), so planners that need the absolute content mix in
/// that anchor.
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
	/// Per `PushLayer`: a descendant (not the layer itself) is vibrant ink
	/// ([`Layer::vibrancy`]).
	pub vibrant_below:  Vec<bool>,
	/// Some layer of the scene has a backdrop.
	pub backdrops:      bool,
	/// [`Scene::stamp`] of the scene `kept` was computed from (0: none yet).
	source:             u64,
	/// `cmd` as the last full pass over that scene left it (a copy: `cmd` is
	/// public), read for the commands the scene alone decides
	/// ([`cmd_hash`]).
	kept:               Vec<u64>,
	/// Indices of that scene's fragment references ([`Cmd::Fragment`]),
	/// ascending.
	refs:               Vec<u32>,
	/// (Push index, subtree hasher, backdrop and vibrant counts at push, local
	/// origin.)
	open:               OpenLayers,
	/// Indices of `Cmd::PushLayer` commands from the previous pass, reset on the
	/// next.
	layers:             Vec<usize>,
}

/// [`SceneHashes`]'s scratch stack of open layers;
/// `ContentHasher` has no `Debug`, so it prints its depth.
#[derive(Default)]
struct OpenLayers(Vec<(usize, ContentHasher, (usize, usize), Origin)>);

impl std::fmt::Debug for OpenLayers {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_tuple("OpenLayers").field(&self.0.len()).finish()
	}
}

impl SceneHashes {
	/// Recomputes the hashes of `scene`, whose images are `images`.
	///
	/// A scene hashed again unchanged ([`Scene::stamp`]: an image it draws
	/// was rewritten in place, a slot moved) rehashes only what reads
	/// `images`, `slots` or a render node. Its other commands keep the
	/// hashes [`cmd_hash`] gave them, which only another scene, or this one
	/// mutated (a new stamp), can change.
	pub fn compute(
		&mut self,
		scene: &Scene,
		images: &HashMap<u64, ImageEntry>,
		slots: &crate::slots::Slots,
	) {
		let n = scene.cmds.len();
		let stamp = scene.stamp();
		let same = self.source == stamp && self.kept.len() == n;
		self.source = stamp;
		if self.cmd.len() < n {
			self.cmd.resize(n, 0);
		} else {
			self.cmd.truncate(n);
		}
		if self.layer.len() < n {
			self.layer.resize(n, 0);
		} else {
			self.layer.truncate(n);
		}
		if self.end.len() != n {
			self.end.clear();
			self.end.resize(n, n);
		}
		if self.backdrop_below.len() < n {
			self.backdrop_below.resize(n, false);
		} else {
			self.backdrop_below.truncate(n);
		}
		if self.vibrant_below.len() < n {
			self.vibrant_below.resize(n, false);
		} else {
			self.vibrant_below.truncate(n);
		}
		for &at in &self.layers {
			if at < n {
				self.layer[at] = 0;
				self.end[at] = n;
				self.backdrop_below[at] = false;
				self.vibrant_below[at] = false;
			}
		}
		self.layers.clear();
		if !same {
			self.refs.clear();
			self.refs.extend(scene.fragment_commands());
		}
		// Number of backdrop (and vibrant) layers seen so far. Comparing at
		// push/pop marks descendants without walking every open ancestor.
		let mut backdrops = 0usize;
		let mut vibrant = 0usize;
		let open = &mut self.open.0;
		open.clear();
		let mut origin = Origin::CANVAS;
		for (i, (cmd, cmd_out)) in scene.cmds.iter().zip(self.cmd.iter_mut()).enumerate() {
			let own = match cmd {
				Cmd::PushLayer(layer) => {
					let layer = scene.data.layer(*layer);
					let mut h = hasher();
					raster_params(layer, images, &mut h);
					backdrops += usize::from(layer.reads_backdrop());
					vibrant += usize::from(layer.vibrancy.is_some());
					origin = Origin::of(layer);
					open.push((i, h, (backdrops, vibrant), origin));
					self.layers.push(i);
					*cmd_out = 0;
					continue;
				},
				Cmd::PopLayer => {
					let Some((at, h, before, _)) = open.pop() else {
						*cmd_out = 0;
						continue;
					};
					origin = open.last().map_or(Origin::CANVAS, |o| o.3);
					self.end[at] = i + 1;
					self.backdrop_below[at] = backdrops != before.0;
					self.vibrant_below[at] = vibrant != before.1;
					let content = h.finish();
					self.layer[at] = content;
					let Cmd::PushLayer(layer) = &scene.cmds[at] else {
						*cmd_out = 0;
						continue;
					};
					let layer = scene.data.layer(*layer);
					let (opacity, transform) = slots.values(layer);
					let parent = open.last().map_or(Origin::CANVAS, |p| p.3);
					let at = placement(layer, transform, parent);
					mix(mix(composite_with_opacity(layer, opacity, images), content), at)
				},
				// What live state decides (an image's texels, a render
				// node's version) is hashed every pass. Every other
				// command the scene alone decides, so an unchanged one
				// keeps its hash and a changed one reuses its cached
				// value or re-hashes it.
				Cmd::Image { .. } | Cmd::Mask { .. } => {
					live_hash(scene, cmd, images, origin).expect("a live command hashes live state")
				},
				#[cfg(feature = "custom-gpu")]
				Cmd::Node { .. } => {
					live_hash(scene, cmd, images, origin).expect("a live command hashes live state")
				},
				_ if same => self.kept[i],
				_ => scene
					.cached_hashes
					.get(i, !open.is_empty())
					.unwrap_or_else(|| cmd_hash(scene, cmd, origin)),
			};
			*cmd_out = own;
			if let Some((_, parent, ..)) = open.last_mut() {
				parent.write_u64(own);
			}
		}
		// Unbalanced pushes: close them like the planner does (at the end).
		while let Some((at, h, before, _)) = open.pop() {
			self.backdrop_below[at] = backdrops != before.0;
			self.vibrant_below[at] = vibrant != before.1;
			self.end[at] = n;
			self.layer[at] = h.finish();
		}
		self.backdrops = backdrops > 0;
		if !same {
			self.kept.clone_from(&self.cmd);
		}
	}

	/// Indices of the fragment references inside the layer pushed at `at`,
	/// those in nested layers included.
	pub(crate) fn refs_in(&self, at: usize) -> &[u32] {
		let end = self.end.get(at).copied().unwrap_or(at);
		let from = self.refs.partition_point(|&i| (i as usize) <= at);
		let to = self.refs.partition_point(|&i| (i as usize) < end);
		&self.refs[from..to.max(from)]
	}

	/// [`Self::layer`] of the layer pushed at `at` in `scene` (the scene
	/// hashed), together with what every fragment referenced inside it, in
	/// nested layers too, shows now. `shown` tells that per fragment id, by
	/// a value that changes whenever the fragment's canvas shows other
	/// pixels (its published generation; references nested in the fragment
	/// change it in turn). A recording holds the fragment recordings it was
	/// made with while its references draw the newest one of each id, so
	/// `layer` alone would still name a raster whose fragments have since
	/// drawn something else. Equal to `layer` for a layer without
	/// references.
	pub fn layer_showing(
		&self,
		scene: &Scene,
		at: usize,
		mut shown: impl FnMut(FragmentId) -> u64,
	) -> u64 {
		self
			.refs_in(at)
			.iter()
			.fold(self.layer[at], |h, &i| match scene.cmds.get(i as usize) {
				Some(Cmd::Fragment { fragment, .. }) => {
					mix(h, shown(scene.data.fragment(*fragment).id))
				},
				_ => h,
			})
	}
}

/// Hash of a glyph run's glyphs (each one's key and position as hashed from
/// `o`). Text dominates a frame's hashing, and one hasher would wait out a
/// multiply per word, so glyphs are dealt round-robin to [`LANES`]
/// independent hashers, two words per glyph.
fn glyphs_hash(run: &[GlyphInstance], o: Origin) -> u64 {
	static EMPTY_LANE: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| hasher().finish());
	let word =
		|g: &GlyphInstance| u64::from(o.x(g.x).to_bits()) | u64::from(o.y(g.y).to_bits()) << 32;
	let (chunks, rest) = run.as_chunks::<LANES>();
	let lane_hashes = if chunks.is_empty() {
		[*EMPTY_LANE; LANES]
	} else {
		let mut lanes: [_; LANES] = std::array::from_fn(|_| hasher());
		for chunk in chunks {
			for (lane, g) in lanes.iter_mut().zip(chunk) {
				lane.write_u64(g.key.0);
				lane.write_u64(word(g));
			}
		}
		lanes.map(|lane| lane.finish())
	};
	let mut h = hasher();
	h.write_usize(run.len());
	for g in rest {
		h.write_u64(g.key.0);
		h.write_u64(word(g));
	}
	for lane in lane_hashes {
		h.write_u64(lane);
	}
	h.finish()
}

/// Hashers [`glyphs_hash`] interleaves: enough to hide multiply latency.
const LANES: usize = 4;

/// Hash of a command showing what can change under an unchanged recording
/// (an image's texels, a render node's version), its geometry hashed from
/// `o`; `None` for every other command, which [`cmd_hash`] hashes.
#[inline]
fn live_hash(
	scene: &Scene,
	cmd: &Cmd,
	images: &HashMap<u64, ImageEntry>,
	o: Origin,
) -> Option<u64> {
	match cmd {
		Cmd::Image { rect, radii, image, opacity, sampling } => {
			let mut h = hasher();
			h.write_u8(8);
			rel(rect, o).feed(&mut h);
			radii.get(scene).feed(&mut h);
			h.write_u64(image_hash(images, *image));
			opacity.feed(&mut h);
			h.write_u8(*sampling as u8);
			Some(h.finish())
		},
		#[cfg(feature = "custom-gpu")]
		Cmd::Node { rect, radii, node } => {
			let mut h = hasher();
			h.write_u8(19);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			let node = scene.data.node(*node);
			h.write_usize(node.key());
			h.write_u64(node.0.version());
			Some(h.finish())
		},
		Cmd::Mask { rect, mask, paint } => {
			let mut h = hasher();
			h.write_u8(9);
			rel(rect, o).feed(&mut h);
			h.write_u64(image_hash(images, *mask));
			paint.with(scene, |p| p.feed(&mut h));
			Some(h.finish())
		},
		_ => None,
	}
}

/// Keeps hashes that depend only on the recorded commands and their origin,
/// not on live images, render nodes or slot values.
pub fn cache_scene_hashes(scene: &mut Scene) {
	let n = scene.cmds.len();
	let mut cache = std::mem::take(&mut scene.cached_hashes);
	cache.hashes.resize(n, 0);
	cache.inside.resize(n, false);
	let mut origins = smallvec::SmallVec::<[Origin; 8]>::new();
	for (i, cmd) in scene.cmds.iter().enumerate() {
		match cmd {
			Cmd::PushLayer(layer) => origins.push(Origin::of(scene.data.layer(*layer))),
			Cmd::PopLayer => {
				origins.pop();
			},
			Cmd::Image { .. } | Cmd::Mask { .. } => {},
			#[cfg(feature = "custom-gpu")]
			Cmd::Node { .. } => {},
			_ => {
				let inside = !origins.is_empty();
				if cache.get(i, inside).is_none() {
					let origin = origins.last().copied().unwrap_or(Origin::CANVAS);
					cache.hashes[i] = cmd_hash(scene, cmd, origin);
					cache.inside[i] = inside;
				}
			},
		}
	}
	scene.cached_hashes = cache;
}

/// Hash of one command's content, its geometry hashed from `o`, for the
/// commands the scene alone decides. It is given nothing else to read, so
/// [`SceneHashes::compute`] keeps its result while the scene is unchanged.
/// Layers and what [`live_hash`] hashes are the caller's.
fn cmd_hash(scene: &Scene, cmd: &Cmd, o: Origin) -> u64 {
	let mut h = hasher();
	match cmd {
		Cmd::PushLayer(_) | Cmd::PopLayer | Cmd::Image { .. } | Cmd::Mask { .. } => {},
		#[cfg(feature = "custom-gpu")]
		Cmd::Node { .. } => {},
		Cmd::PushClip(rect, radii) => {
			h.write_u8(1);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
		},
		Cmd::PopClip => h.write_u8(2),
		Cmd::FillPath { path, rule, paint } => {
			let (path, transform) = scene.data.path(*path);
			h.write_u8(13);
			h.write_u64(path.hash());
			h.write_u8(*rule as u8);
			transform.matrix2.to_cols_array().feed(&mut h);
			o.point(transform.translation).feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::StrokePath { path, stroke, paint } => {
			let (path, transform) = scene.data.path(*path);
			let (_, stroke_key) = scene.data.stroke(*stroke);
			h.write_u8(14);
			h.write_u64(path.hash());
			h.write_u64(*stroke_key);
			transform.matrix2.to_cols_array().feed(&mut h);
			o.point(transform.translation).feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::PushPathClip { path, rule } => {
			let (path, transform) = scene.data.path(*path);
			h.write_u8(15);
			h.write_u64(path.hash());
			h.write_u8(*rule as u8);
			transform.matrix2.to_cols_array().feed(&mut h);
			o.point(transform.translation).feed(&mut h);
		},
		Cmd::FillShape { shape, paint } => {
			h.write_u8(11);
			scene.data.shape(*shape).feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::GlyphsEffects { range, effects, paint } => {
			h.write_u8(12);
			h.write_u64(glyphs_hash(&scene.glyphs[range.range()], o));
			scene.glyph_effects[effects.range()].feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::Fill { rect, radii, paint } => {
			h.write_u8(3);
			rel(rect, o).feed(&mut h);
			radii.get(scene).feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::Border { rect, radii, style } => {
			let (widths, colors, styles) = scene.data.border(*style);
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
			radii.get(scene).feed(&mut h);
			width.feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::Shadow { rect, radii, shadow } => {
			h.write_u8(6);
			rel(rect, o).feed(&mut h);
			radii.feed(&mut h);
			scene.data.shadow(*shadow).feed(&mut h);
		},
		Cmd::Glyphs { range, paint } => {
			h.write_u8(7);
			h.write_u64(glyphs_hash(&scene.glyphs[range.range()], o));
			paint.with(scene, |p| p.feed(&mut h));
		},
		Cmd::SvgRaster { source, transform } => {
			h.write_u8(16);
			h.write_u64(scene.data.svg(*source).id());
			transform.matrix2.to_cols_array().feed(&mut h);
			o.point(transform.translation).feed(&mut h);
		},
		Cmd::Stroke { points, width, paint, dash, round_caps } => {
			h.write_u8(10);
			let pts = &scene.points[points.range()];
			h.write_usize(pts.len());
			for p in pts {
				o.point(*p).feed(&mut h);
			}
			width.feed(&mut h);
			paint.with(scene, |p| p.feed(&mut h));
			dash.map(|d| scene.data.dash(d).as_ref()).feed(&mut h);
			round_caps.feed(&mut h);
		},
		// A leaf: the version stands for the recording, which is never walked.
		Cmd::Fragment { rect, fragment } => {
			h.write_u8(18);
			rel(rect, o).feed(&mut h);
			let fragment = scene.data.fragment(*fragment);
			h.write_u64(fragment.id.get());
			h.write_u64(fragment.version);
			fragment.size.feed(&mut h);
		},
	}
	h.finish()
}

/// Per-tile hashes of a surface's drawn items: tile `t` hashes, in drawing
/// order, every item whose bounds touch it.
pub fn tile_hashes(
	items: &[(Rect, u64)],
	origin: Vec2,
	scale: f32,
	[w, h]: [u32; 2],
	seed: u64,
	out: &mut Vec<u64>,
) {
	let nx = w.div_ceil(TILE) as usize;
	let ny = h.div_ceil(TILE) as usize;
	if nx == 0 || ny == 0 {
		out.clear();
		return;
	}
	let len = nx * ny;
	if out.len() == len {
		out.fill(seed);
	} else {
		out.clear();
		out.reserve_exact(len);
		out.resize(len, seed);
	}
	let t = TILE as f32;
	// Last tile index of each axis: an item's clamped bounds need no
	// per-item float conversion of the surface's size.
	let (last_x, last_y) = ((nx - 1) as f32, (ny - 1) as f32);
	for (r, hash) in items {
		let x0 = ((r.x - origin[0]) * scale / t).floor().max(0.0);
		let y0 = ((r.y - origin[1]) * scale / t).floor().max(0.0);
		let x1 = ((r.right() - origin[0]) * scale / t).floor();
		let y1 = ((r.bottom() - origin[1]) * scale / t).floor();
		// Empty (or non-finite) bounds, or entirely past the last tile:
		// the item touches no tile.
		if !(x1 >= x0 && y1 >= y0 && x0 <= last_x && y0 <= last_y) {
			continue;
		}
		let (x0, y0) = (x0 as usize, y0 as usize);
		let x1 = (x1.min(last_x) as usize).max(x0);
		let y1 = (y1.min(last_y) as usize).max(y0);
		let row = y0 * nx;
		if y0 == y1 {
			// One row: the item's tiles are contiguous.
			for tile in &mut out[row + x0..=row + x1] {
				*tile = mix(*tile, *hash);
			}
			continue;
		}
		// Every row covers the same window; slicing it out of the row
		// leaves the mixing loop without bounds checks.
		for line in out[row..(y1 + 1) * nx].chunks_exact_mut(nx) {
			for tile in &mut line[x0..=x1] {
				*tile = mix(*tile, *hash);
			}
		}
	}
}

/// Working memory of [`damaged_tiles`], retained across rows and plans.
#[derive(Debug, Default)]
pub struct DamageScratch {
	open: Vec<[u32; 4]>,
	next: Vec<[u32; 4]>,
}

/// Device-px rects `[x, y, w, h]` covering the tiles whose hashes differ
/// (all of them when `prev` does not match in size), clamped to `[w, h]`.
pub fn damaged_tiles(
	prev: &[u64],
	cur: &[u64],
	[w, h]: [u32; 2],
	out: &mut Vec<[u32; 4]>,
	scratch: &mut DamageScratch,
) {
	let nx = w.div_ceil(TILE) as usize;
	if prev.len() != cur.len() {
		out.push([0, 0, w, h]);
		return;
	}
	let DamageScratch { open, next } = scratch;
	open.clear();
	next.clear();
	// Extend runs with equal columns from the preceding row; both `open` and
	// this row's runs are strictly ascending in `x`.
	for (ty, row) in cur.chunks(nx.max(1)).enumerate() {
		let y = ty as u32 * TILE;
		let mut tx = 0;
		let mut open_idx = 0;
		while tx < row.len() {
			if row[tx] == prev[ty * nx + tx] {
				tx += 1;
				continue;
			}
			let start = tx;
			while tx < row.len() && row[tx] != prev[ty * nx + tx] {
				tx += 1;
			}
			let x = start as u32 * TILE;
			let rw = (tx - start) as u32 * TILE;
			while open_idx < open.len() && open[open_idx][0] < x {
				out.push(open[open_idx]);
				open_idx += 1;
			}
			if let Some(&r) = open.get(open_idx)
				&& r[0] == x
				&& r[2] == rw
				&& r[1] + r[3] == y
			{
				next.push([r[0], r[1], r[2], r[3] + TILE]);
				open_idx += 1;
			} else {
				next.push([x, y, rw, TILE]);
			}
		}
		out.extend_from_slice(&open[open_idx..]);
		open.clear();
		std::mem::swap(open, next);
	}
	out.append(open);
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
	if rects.len() <= 1 {
		return;
	}
	// Merging `i < j` into `rects[i]` preserves `rects[i][0]`, and `remove(j)`
	// keeps all remaining elements sorted by `x`.
	rects.sort_unstable_by_key(|r| (r[0], r[1]));
	loop {
		let mut merged = false;
		let mut i = 0;
		while i < rects.len() {
			let mut j = i + 1;
			while j < rects.len() && rects[j][0] <= rects[i][0] + rects[i][2] {
				let u = union(&rects[i], &rects[j]);
				let cheap = area(&u) <= (area(&rects[i]) + area(&rects[j])) * 5 / 4;
				if overlap(&rects[i], &rects[j]) || (touch(&rects[i], &rects[j]) && cheap) {
					rects[i] = u;
					rects.remove(j);
					merged = true;
				} else {
					j += 1;
				}
			}
			i += 1;
		}
		if merged {
			continue;
		}
		if rects.len() <= MAX_RECTS {
			break;
		}
		// Merge the pair whose union adds the least area. For sorted `x`,
		// `rects[j][0] > ri` guarantees `extra >= (rects[j][0] - ri) * h_i`.
		let mut best = (0, 1, u64::MAX);
		'best: for i in 0..rects.len() {
			let ri = rects[i][0] + rects[i][2];
			let hi = u64::from(rects[i][3]);
			for j in i + 1..rects.len() {
				if rects[j][0] > ri && u64::from(rects[j][0] - ri) * hi >= best.2 {
					break;
				}
				let u = union(&rects[i], &rects[j]);
				let extra = area(&u).saturating_sub(area(&rects[i]) + area(&rects[j]));
				if extra < best.2 {
					best = (i, j, extra);
					if extra == 0 {
						break 'best;
					}
				}
			}
		}
		rects[best.0] = union(&rects[best.0], &rects[best.1]);
		rects.remove(best.1);
	}
}

/// Makes the damage of a `[w, h]` frame all of it when `rects` (pairwise
/// disjoint: [`normalize`]) cover at least [`MOST`] of it.
///
/// A frame redrawn in part starts from its old pixels, which a tile-based
/// GPU reads back in full before it draws, and its damage is cleared by a
/// draw; redrawn whole it starts from a clear that costs nothing there. From
/// that share on, drawing the little that would have been kept is the
/// cheaper of the two on any GPU.
pub fn whole_if_most(rects: &mut Vec<[u32; 4]>, [w, h]: [u32; 2]) {
	let damaged: u64 = rects
		.iter()
		.map(|r| u64::from(r[2]) * u64::from(r[3]))
		.sum();
	if damaged > 0 && damaged * MOST.1 >= u64::from(w) * u64::from(h) * MOST.0 {
		rects.clear();
		rects.push([0, 0, w, h]);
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
		damaged_tiles(
			&prev,
			&cur,
			[4 * TILE, 3 * TILE - 10],
			&mut rects,
			&mut DamageScratch::default(),
		);
		normalize(&mut rects);
		rects.sort_unstable();
		assert_eq!(rects, vec![[TILE, 0, 2 * TILE, 2 * TILE], [3 * TILE, 2 * TILE, TILE, TILE - 10]]);
	}
	#[test]
	fn damaged_tiles_merges_vertical_runs_across_interleaved_rows() {
		// 6x5 grid with multiple disjoint runs per row:
		// row 0: [0..1], [2..4], [5..6]
		// row 1: [0..1], [2..4], [5..6] (all three extend vertically)
		// row 2: [0..2], [4..6]         (left widens at x=0; middle ends; right
		// shifts) row 3: [0..2], [4..6]         (both extend vertically)
		// row 4:         [4..6]         (left ends; right extends and clamps in
		// y)
		let (nx, ny) = (6, 5);
		let prev = vec![0_u64; nx * ny];
		let mut cur = prev.clone();
		let mark = |cur: &mut [u64], ty: usize, cols: &[usize]| {
			for &tx in cols {
				cur[ty * nx + tx] = 1;
			}
		};
		mark(&mut cur, 0, &[0, 2, 3, 5]);
		mark(&mut cur, 1, &[0, 2, 3, 5]);
		mark(&mut cur, 2, &[0, 1, 4, 5]);
		mark(&mut cur, 3, &[0, 1, 4, 5]);
		mark(&mut cur, 4, &[4, 5]);
		let mut rects = Vec::new();
		damaged_tiles(
			&prev,
			&cur,
			[nx as u32 * TILE - 12, ny as u32 * TILE - 20],
			&mut rects,
			&mut DamageScratch::default(),
		);
		rects.sort_unstable();
		assert_eq!(rects, vec![
			[0, 0, TILE, 2 * TILE],
			[0, 2 * TILE, 2 * TILE, 2 * TILE],
			[2 * TILE, 0, 2 * TILE, 2 * TILE],
			[4 * TILE, 2 * TILE, 2 * TILE - 12, 3 * TILE - 20],
			[5 * TILE, 0, TILE - 12, 2 * TILE],
		],);
	}

	#[test]
	fn normalize_checkerboard_and_scattered_rects_are_disjoint_bounded_and_covering() {
		let mut orig = Vec::new();
		// 20x24 checkerboard: 240 diagonal-touching tiles.
		for ty in 0..20_u32 {
			for tx in 0..24_u32 {
				if (tx + ty).is_multiple_of(2) {
					orig.push([tx * 16, ty * 16, 16, 16]);
				}
			}
		}
		// Plus scattered overlapping rects across the grid.
		for k in 0..25_u32 {
			orig.push([k * 13, (k * 7) % 280, 22, 19]);
		}
		assert!(orig.len() > 240);
		let mut rects = orig.clone();
		normalize(&mut rects);
		assert!(rects.len() <= MAX_RECTS, "count {} exceeds {MAX_RECTS}", rects.len());
		let overlap = |a: &[u32; 4], b: &[u32; 4]| {
			a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
		};
		for i in 0..rects.len() {
			for j in i + 1..rects.len() {
				assert!(!overlap(&rects[i], &rects[j]), "overlap: {:?} vs {:?}", rects[i], rects[j]);
			}
		}
		// Since output rects are pairwise disjoint, every original rect's area
		// must equal the sum of its intersections with the output rects.
		for o in &orig {
			let ox1 = o[0] + o[2];
			let oy1 = o[1] + o[3];
			let covered: u64 = rects
				.iter()
				.map(|r| {
					let x0 = o[0].max(r[0]);
					let y0 = o[1].max(r[1]);
					let x1 = ox1.min(r[0] + r[2]);
					let y1 = oy1.min(r[1] + r[3]);
					u64::from(x1.saturating_sub(x0)) * u64::from(y1.saturating_sub(y0))
				})
				.sum();
			assert_eq!(covered, u64::from(o[2]) * u64::from(o[3]), "uncovered rect {o:?}");
		}
	}

	#[test]
	fn damage_of_most_of_a_frame_is_the_whole_frame() {
		let frame = [4 * TILE, 4 * TILE];
		let whole = vec![[0, 0, 4 * TILE, 4 * TILE]];
		// Three of four rows: exactly the share.
		let mut rects = vec![[0, TILE, 4 * TILE, 3 * TILE]];
		whole_if_most(&mut rects, frame);
		assert_eq!(rects, whole, "three quarters");
		// Disjoint rects add up: a row short of it, then a tile more.
		let mut rects = vec![[0, 0, 4 * TILE, 2 * TILE], [0, 3 * TILE, 3 * TILE, TILE]];
		let kept = rects.clone();
		whole_if_most(&mut rects, frame);
		assert_eq!(rects, kept, "eleven tiles of sixteen stay a partial redraw");
		rects.push([3 * TILE, 3 * TILE, TILE, TILE]);
		whole_if_most(&mut rects, frame);
		assert_eq!(rects, whole, "twelve tiles of sixteen");
		// No damage is no redraw, whatever the frame.
		let mut none = Vec::new();
		whole_if_most(&mut none, frame);
		whole_if_most(&mut none, [0, 0]);
		assert!(none.is_empty());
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
		hashes.compute(&scene, &HashMap::default(), &crate::slots::Slots::default());
		for (at, end, backdrop) in
			[(1, 9, true), (2, 6, true), (3, 5, false), (6, 8, false), (9, 11, true), (10, 11, false)]
		{
			assert_eq!(hashes.end[at], end, "layer {at}");
			assert_eq!(hashes.backdrop_below[at], backdrop, "layer {at}");
		}
		hashes.compute(&Scene::new(), &HashMap::default(), &crate::slots::Slots::default());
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
			h.compute(&s, &HashMap::default(), &crate::slots::Slots::default());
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
			h.compute(&s, &HashMap::default(), &crate::slots::Slots::default());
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
	fn slot_values_change_the_composite_hash_not_the_raster_hash() {
		use crate::{SlotId, SlotValue, slots::Slots};
		let id = SlotId::next();
		let mut s = Scene::new();
		let mut l = Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0));
		l.slot = Some(id);
		s.push_layer(l);
		s.fill(Rect::new(0.0, 0.0, 5.0, 5.0), Radii::ZERO, &Paint::Solid(Rgba::BLACK));
		s.pop_layer();
		let hashes = |slots: &Slots| {
			let mut h = SceneHashes::default();
			h.compute(&s, &HashMap::default(), slots);
			(h.layer[0], h.cmd[2])
		};
		let mut slots = Slots::default();
		slots.set(id, SlotValue { opacity: Some(0.5), transform: None });
		let (a, a_item) = hashes(&slots);
		slots.set(id, SlotValue { opacity: Some(0.25), transform: None });
		let (b, b_item) = hashes(&slots);
		assert_eq!(a, b, "a slot only affects the composite");
		assert_ne!(a_item, b_item, "but the parent's item sees it");
		slots.set(id, SlotValue {
			opacity:   None,
			transform: Some(stencil_math::Mat4::from_translation(stencil_math::Vec3::new(
				5.0, 0.0, 0.0,
			))),
		});
		let (c, c_item) = hashes(&slots);
		assert_eq!(a, c);
		assert_ne!(b_item, c_item, "and its transform");
		slots.remove(id);
		let (_, d_item) = hashes(&slots);
		assert_ne!(c_item, d_item, "a removed slot composites the layer's own values");
	}

	/// What a second pass over an unchanged scene keeps is what a first pass
	/// computes, and a changed scene is not taken for an unchanged one.
	#[test]
	fn a_scene_hashed_again_matches_a_first_computation() {
		use crate::{
			SlotId, SlotValue,
			scene::{GlyphKey, Sampling},
			slots::Slots,
		};
		let all = |hashes: &SceneHashes| {
			(
				hashes.cmd.clone(),
				hashes.layer.clone(),
				hashes.end.clone(),
				hashes.backdrop_below.clone(),
			)
		};
		let first = |scene: &Scene, slots: &Slots| {
			let mut hashes = SceneHashes::default();
			hashes.compute(scene, &HashMap::default(), slots);
			all(&hashes)
		};
		let id = SlotId::next();
		let paint = Paint::Solid(Rgba::BLACK);
		let at = Rect::new(4.0, 6.0, 10.0, 10.0);
		let run = [GlyphInstance { key: GlyphKey(1), x: 5.0, y: 9.0 }];
		let mut scene = Scene::new();
		scene.fill(at, Radii::ZERO, &paint);
		let mut layer = Layer::new(at);
		layer.slot = Some(id);
		scene.push_layer(layer);
		scene.image(at, Radii::ZERO, ImageId(1), 1.0, Sampling::Linear);
		scene.fill(at, Radii::all(2.0), &paint);
		scene.pop_layer();
		scene.glyphs(&run, &paint);
		let mut slots = Slots::default();
		let mut hashes = SceneHashes::default();
		hashes.compute(&scene, &HashMap::default(), &slots);
		slots.set(id, SlotValue { opacity: Some(0.5), transform: None });
		hashes.compute(&scene, &HashMap::default(), &slots);
		assert_eq!(all(&hashes), first(&scene, &slots), "unchanged, under a new slot value");
		scene.extend_glyphs(&run, &paint);
		hashes.compute(&scene, &HashMap::default(), &slots);
		assert_eq!(all(&hashes), first(&scene, &slots), "a run joined in place: as many commands");
		scene.clear();
		for x in (0..6_u8).map(f32::from) {
			scene.fill(Rect::new(x, 0.0, 3.0, 3.0), Radii::ZERO, &paint);
		}
		hashes.compute(&scene, &HashMap::default(), &slots);
		assert_eq!(all(&hashes), first(&scene, &slots), "cleared, refilled with as many commands");
	}

	#[test]
	fn appended_hashes_preserve_layer_origins_and_glyph_range_edits() {
		use crate::scene::GlyphKey;

		let paint = Paint::Solid(Rgba::BLACK);
		let rect = Rect::new(4.25, 6.5, 20.0, 12.0);
		let glyph = GlyphInstance { key: GlyphKey(1), x: 11.0, y: 14.0 };
		let mut chunk = Scene::new();
		chunk.fill(rect, Radii::ZERO, &paint);
		chunk.push_layer(Layer::new(rect));
		chunk.fill(rect, Radii::ZERO, &paint);
		chunk.pop_layer();
		chunk.glyphs(&[glyph], &paint);
		let mut cached = chunk.clone();
		cached.cache_hashes();
		assert!(cached.cached_hashes.get(0, false).is_some());
		assert!(cached.cached_hashes.get(2, true).is_some());

		for under_layer in [false, true] {
			let joined = |mut source: Scene| {
				let mut scene = Scene::new();
				if under_layer {
					scene.push_layer(Layer::new(Rect::new(1.0, 2.0, 50.0, 40.0)));
				}
				scene.glyphs(&[glyph], &paint);
				scene.append(&mut source);
				scene.extend_glyphs(&[glyph], &paint);
				if under_layer {
					scene.pop_layer();
				}
				hashes_of(&scene)
			};
			let reused = joined(cached.clone());
			let direct = joined(chunk.clone());
			assert_eq!(reused.cmd, direct.cmd);
			assert_eq!(reused.layer, direct.layer);
		}
	}

	#[test]
	fn mixed_payloads_keep_their_hashes_after_cached_and_moving_appends() {
		let draw = |direct: &mut Scene, other: &mut Scene, k: f32| {
			let rect = Rect::new(k, k, 12.0, 8.0);
			let radii = Radii { tl: Vec2::new(k, 2.0), ..Radii::ZERO };
			let paint = Paint::Linear(crate::LinearGradient {
				start:     Vec2::ZERO,
				end:       Vec2::splat(k),
				tile:      None,
				repeating: false,
				stops:     vec![Stop { offset: k, color: Rgba::WHITE }],
			});
			// Stroke keys are interned per path. Both recordings use the same
			// input.
			let path = crate::PathBuilder::from_rect(rect).unwrap();
			let m = stencil_math::Affine2::IDENTITY;
			let style = crate::StrokeStyle { width: k, ..Default::default() };
			for s in [direct, other] {
				s.push_path_clip(&path, crate::FillRule::EvenOdd, m);
				s.stroke_path(&path, &style, m, &paint);
				s.fill(rect, radii, &paint);
				s.border(rect, radii, Insets::splat(k), [Rgba::WHITE; 4], [crate::LineStyle::Solid; 4]);
				s.shadow(rect, radii, &Shadow {
					offset: Vec2::ZERO,
					blur:   k,
					spread: k,
					color:  Rgba::BLACK,
					inset:  false,
				});
				s.stroke(
					&[Vec2::ZERO, Vec2::splat(k)],
					k,
					&paint,
					Some(Dash { pattern: vec![k, k], offset: k }),
					true,
				);
				s.pop_clip();
			}
		};
		let mut direct = Scene::new();
		let mut joined = Scene::new();
		let mut chunk = Scene::new();
		draw(&mut direct, &mut joined, 1.0);
		draw(&mut direct, &mut chunk, 2.0);
		joined.append_cached(&chunk);
		chunk.clear();
		draw(&mut direct, &mut chunk, 3.0);
		joined.append(&mut chunk);
		assert_eq!(hashes_of(&joined).cmd, hashes_of(&direct).cmd);
	}

	/// The hashes of `scene`, which draws no uploaded image and names no
	/// slot with a value.
	fn hashes_of(scene: &Scene) -> SceneHashes {
		let mut hashes = SceneHashes::default();
		hashes.compute(scene, &HashMap::default(), &crate::slots::Slots::default());
		hashes
	}

	/// Tag of the coordinates of [`layered`] that no test moves.
	const FIXED: usize = usize::MAX;

	/// A layer at `at` holding one of each kind of geometry hashed from an
	/// anchor, and a nested layer, on the thirds of a px a 3x device grid
	/// has. Every coordinate is a sum and every size a difference of edges,
	/// as a painter leaves them. The left edge tagged `which` (the fill's
	/// right edge for 6) lies `by` px further right.
	fn layered(at: Vec2, which: Option<usize>, by: f32) -> Scene {
		use crate::scene::{GlyphKey, Sampling};
		let x = |thirds: u16, tag: usize| {
			let moved = if Some(tag) == which { by } else { 0.0 };
			at[0] + (f32::from(thirds) / 3.0 + moved)
		};
		let y = |thirds: u16| at[1] + f32::from(thirds) / 3.0;
		let rect = |l: f32, t: f32, r: f32, b: f32| Rect::new(l, t, r - l, b - t);
		let paint = Paint::Solid(Rgba::BLACK);
		let mut scene = Scene::new();
		let mut layer = Layer::new(rect(at[0], at[1], x(270, FIXED), y(120)));
		layer.clip = Some((rect(x(1, 0), y(1), x(200, FIXED), y(100)), Radii::ZERO));
		scene.push_layer(layer);
		scene.fill(rect(x(4, 1), y(5), x(40, 6), y(20)), Radii::all(2.0), &paint);
		scene.push_clip(rect(x(2, 2), y(2), x(80, FIXED), y(50)), Radii::ZERO);
		let run = [GlyphInstance { key: GlyphKey(7), x: x(10, 3), y: y(31) }, GlyphInstance {
			key: GlyphKey(8),
			x:   x(35, FIXED),
			y:   y(31),
		}];
		scene.glyphs(&run, &paint);
		scene.stroke(
			&[Vec2::new(x(7, 4), y(8)), Vec2::new(x(50, FIXED), y(44))],
			1.0,
			&paint,
			None,
			false,
		);
		let image = rect(x(61, FIXED), y(7), x(91, FIXED), y(37));
		scene.image(image, Radii::ZERO, ImageId(1), 1.0, Sampling::Linear);
		scene.pop_clip();
		scene.push_layer(Layer::new(rect(x(100, 5), y(10), x(160, FIXED), y(40))));
		scene.fill(rect(x(101, FIXED), y(11), x(130, FIXED), y(30)), Radii::ZERO, &paint);
		scene.pop_layer();
		scene.pop_layer();
		scene
	}

	#[test]
	fn a_layer_moved_off_the_binary_grid_keeps_its_content_hashes() {
		let home = hashes_of(&layered(Vec2::splat(0.0), None, 0.0));
		for at in [[1234.3, 987.1], [57.7, 2000.9], [-311.3, 0.1]] {
			let moved = hashes_of(&layered(Vec2::from(at), None, 0.0));
			assert_eq!(moved.layer[0], home.layer[0], "{at:?}: the layer's content");
			assert_eq!(moved.layer[7], home.layer[7], "{at:?}: the nested layer's content");
			assert_eq!(moved.cmd[1..10], home.cmd[1..10], "{at:?}: every command inside");
			assert_ne!(moved.cmd[10], home.cmd[10], "{at:?}: where the layer lies on its canvas");
		}
	}

	#[test]
	fn a_change_past_the_step_changes_the_hash_and_one_within_it_does_not() {
		let content = |which: Option<usize>, by: f32| {
			let hashes = hashes_of(&layered(Vec2::new(1234.3, 987.1), which, by));
			(hashes.layer[0], hashes.cmd[1..10].to_vec())
		};
		let base = content(None, 0.0);
		for which in 0..7 {
			let far = content(Some(which), 2.0 * STEP);
			assert_ne!(far.0, base.0, "geometry {which} moved by two steps");
			let near = content(Some(which), STEP / 16.0);
			assert_eq!(near, base, "geometry {which} moved by a sixteenth of a step");
		}
	}

	#[test]
	fn positions_on_the_canvas_are_hashed_exactly() {
		use crate::scene::GlyphKey;
		let paint = Paint::Solid(Rgba::BLACK);
		// A fill, a glyph run and a layer with a fill, all starting at `x`.
		let top = |x: f32| {
			let mut scene = Scene::new();
			scene.fill(Rect::new(x, 3.0, 5.0, 5.0), Radii::ZERO, &paint);
			scene.glyphs(&[GlyphInstance { key: GlyphKey(1), x, y: 9.0 }], &paint);
			scene.push_layer(Layer::new(Rect::new(x, 20.0, 8.0, 8.0)));
			scene.fill(Rect::new(x + 1.0, 21.0, 5.0, 5.0), Radii::ZERO, &paint);
			scene.pop_layer();
			let hashes = hashes_of(&scene);
			(hashes.cmd[0], hashes.cmd[1], hashes.layer[2], hashes.cmd[4])
		};
		let (fill, run, content, placed) = top(100.0);
		let (fill_hair, run_hair, content_hair, placed_hair) = top(100.0 + STEP / 16.0);
		assert_ne!(fill, fill_hair, "a top-level fill a hair further");
		assert_ne!(run, run_hair, "a top-level glyph run a hair further");
		assert_ne!(placed, placed_hair, "a top-level layer a hair further");
		assert_eq!(content, content_hair, "whose content moved with it");
	}

	#[test]
	fn a_layer_hash_follows_what_the_fragments_inside_it_show() {
		use std::sync::Arc;

		use crate::scene::Fragment;
		let fragment = || {
			let (id, scene) = (FragmentId::next(), Scene::new());
			Arc::new(Fragment { id, version: 1, size: Size::new(8.0, 8.0), origin: Vec2::ZERO, scene })
		};
		let (inside, nested, outside) = (fragment(), fragment(), fragment());
		let at = Rect::new(0.0, 0.0, 8.0, 8.0);
		let mut scene = Scene::new();
		scene.push_layer(Layer::new(at)); // 0
		scene.fragment(at, &inside);
		scene.push_layer(Layer::new(at)); // 2
		scene.fragment(at, &nested);
		scene.pop_layer();
		scene.pop_layer();
		scene.fragment(at, &outside);
		scene.push_layer(Layer::new(at)); // 7: no reference inside.
		scene.fill(at, Radii::ZERO, &Paint::Solid(Rgba::BLACK));
		scene.pop_layer();
		let mut hashes = hashes_of(&scene);
		// The hashes of layers 0, 2 and 7 when `newer` shows something new.
		let showing = |hashes: &SceneHashes, newer: Option<FragmentId>| {
			[0, 2, 7].map(|at| hashes.layer_showing(&scene, at, |id| u64::from(Some(id) == newer)))
		};
		let rest = showing(&hashes, None);
		assert_eq!(rest[2], hashes.layer[7], "without a reference inside: the layer hash");
		let direct = showing(&hashes, Some(inside.id));
		assert_ne!(direct[0], rest[0], "a reference directly inside");
		assert_eq!(direct[1..], rest[1..], "is outside the nested layer");
		let deep = showing(&hashes, Some(nested.id));
		assert_ne!(deep[0], rest[0], "a reference in a nested layer changes the outer one");
		assert_ne!(deep[1], rest[1], "and the nested one");
		assert_eq!(deep[2], rest[2]);
		assert_eq!(showing(&hashes, Some(outside.id)), rest, "a reference outside every layer");
		hashes.compute(&scene, &HashMap::default(), &crate::slots::Slots::default());
		assert_eq!(showing(&hashes, Some(nested.id)), deep, "hashed again unchanged");
		// Its reference lies where the first scene had none.
		let mut other = Scene::new();
		other.push_layer(Layer::new(at));
		other.fill(at, Radii::ZERO, &Paint::Solid(Rgba::BLACK));
		other.fragment(at, &inside);
		other.pop_layer();
		hashes.compute(&other, &HashMap::default(), &crate::slots::Slots::default());
		assert_ne!(
			hashes.layer_showing(&other, 0, |_| 1),
			hashes.layer_showing(&other, 0, |_| 2),
			"another scene's references replace the last one's"
		);
	}
}
