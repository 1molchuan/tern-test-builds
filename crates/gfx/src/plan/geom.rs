//! Geometry, scale and texel helpers plus fragment layout queries.

use super::*;

pub(super) fn rect_contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
	(0..2).all(|a| outer[a] <= inner[a] && outer[a] + outer[a + 2] >= inner[a] + inner[a + 2])
}

pub(super) const fn r4(r: &Rect) -> [f32; 4] {
	[r.x, r.y, r.w, r.h]
}

pub(super) const fn radii4(r: &Radii) -> ([f32; 4], [f32; 4]) {
	([r.tl[0], r.tl[1], r.tr[0], r.tr[1]], [r.br[0], r.br[1], r.bl[0], r.bl[1]])
}

pub(super) fn paint_tile(tile: Option<Tile>, origin: [f32; 2]) -> [f32; 4] {
	tile.map_or([origin[0], origin[1], 0.0, 0.0], |t| {
		[origin[0] + t.origin[0], origin[1] + t.origin[1], t.size[0].max(1e-3), t.size[1].max(1e-3)]
	})
}

pub(super) fn tile_covers_plane(tile: Option<Tile>) -> bool {
	tile.is_none_or(|t| t.repeat == [true; 2] && t.spacing.iter().all(|s| *s <= 0.0))
}

pub(super) fn paint_tile_meta(tile: Option<Tile>) -> [f32; 4] {
	tile.map_or([1.0, 1.0, 0.0, 0.0], |t| {
		[flag(t.repeat[0]), flag(t.repeat[1]), t.spacing[0].max(0.0), t.spacing[1].max(0.0)]
	})
}

pub(super) const fn flag(b: bool) -> f32 {
	if b { 1.0 } else { 0.0 }
}

pub(super) fn corners(r: &Rect) -> [(f32, f32); 4] {
	[(r.x, r.y), (r.right(), r.y), (r.x, r.bottom()), (r.right(), r.bottom())]
}

/// The rounded rect covering `a ∩ b` (both clamped rounded rects in one
/// space). Each corner keeps the radius of whichever input owns that corner
/// point (the larger when both do); corners formed by one input's edge
/// crossing the other's are square. Exact when one shape nests in the other
/// (e.g. a `clip-path: inset(... round r)` inside its own border box).
pub(super) fn intersect_rounded(a: (Rect, Radii), b: (Rect, Radii)) -> (Rect, Radii) {
	const EPS: f32 = 0.01;
	let (ra, rb) = (a.0, b.0);
	let rect = ra.intersect(&rb);
	// Square corners stay square: clamping and merging radii that are all
	// `+0.0` yields `+0.0` again.
	let square = |r: &Radii| {
		[r.tl, r.tr, r.br, r.bl]
			.as_flattened()
			.iter()
			.all(|v| v.to_bits() == 0)
	};
	if rect.is_empty() || (square(&a.1) && square(&b.1)) {
		return (rect, Radii::ZERO);
	}
	let (qa, qb) = (a.1.clamped(&ra), b.1.clamped(&rb));
	let owns = |r: &Rect, x: f32, y: f32| {
		let ex = (x - r.x).abs() < EPS || (x - r.right()).abs() < EPS;
		let ey = (y - r.y).abs() < EPS || (y - r.bottom()).abs() < EPS;
		ex && ey
	};
	let corner = |x: f32, y: f32, ca: [f32; 2], cb: [f32; 2]| {
		let mut out = [0.0_f32; 2];
		for (r, c) in [(&ra, ca), (&rb, cb)] {
			if owns(r, x, y) {
				out = [out[0].max(c[0]), out[1].max(c[1])];
			}
		}
		out
	};
	let radii = Radii {
		tl: corner(rect.x, rect.y, qa.tl, qb.tl),
		tr: corner(rect.right(), rect.y, qa.tr, qb.tr),
		br: corner(rect.right(), rect.bottom(), qa.br, qb.br),
		bl: corner(rect.x, rect.bottom(), qa.bl, qb.bl),
	};
	(rect, radii.clamped(&rect))
}

/// `color` under a group opacity of `alpha`.
pub(super) fn faded(color: PremulRgba, alpha: f32) -> PremulRgba {
	PremulRgba(color.0.map(|c| c * alpha))
}

/// A primitive of `k` with no paint, clip or extra data.
pub(super) fn prim(k: u32) -> Prim {
	Prim { kind: k, paint: NONE, clip: NONE, extra: NONE, ..Prim::default() }
}

/// Distance from `p` to segment `ab`.
pub(super) fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
	let (abx, aby) = (b[0] - a[0], b[1] - a[1]);
	let (apx, apy) = (p[0] - a[0], p[1] - a[1]);
	let l2 = abx * abx + aby * aby;
	let t = if l2 > 0.0 {
		((apx * abx + apy * aby) / l2).clamp(0.0, 1.0)
	} else {
		0.0
	};
	let (dx, dy) = (apx - t * abx, apy - t * aby);
	(dx * dx + dy * dy).sqrt()
}

/// Stroke tiles covering `area`, each with the polyline segments (indices of
/// their first point in `pts`) within `pad` of it: a grid of [`STROKE_TILE`]
/// tiles (coarser over huge areas) whose tiles holding more than
/// [`MAX_TILE_SEGMENTS`] segments are halved while at least `min_tile`
/// remains. A tile that small still over the cap keeps the segments nearest
/// its center.
pub(super) fn stroke_tiles(
	pts: &[[f32; 2]],
	area: Rect,
	pad: f32,
	min_tile: f32,
) -> Vec<(Rect, Vec<u32>)> {
	let cap = MAX_TILE_SEGMENTS as usize;
	let mut tile = STROKE_TILE;
	for _ in 0..24 {
		if (area.w / tile).ceil() * (area.h / tile).ceil() <= 16384.0 {
			break;
		}
		tile *= 2.0;
	}
	let nx = ((area.w / tile).ceil() as usize).max(1);
	let ny = ((area.h / tile).ceil() as usize).max(1);
	let mut lists: Vec<Vec<u32>> = vec![Vec::new(); nx * ny];
	let reach = pad + tile * std::f32::consts::FRAC_1_SQRT_2;
	for (s, &[a, b]) in pts.array_windows().enumerate() {
		let sb = Rect::new(a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs())
			.outset(pad);
		let fx0 = ((sb.x - area.x) / tile).floor();
		let fx1 = ((sb.right() - area.x) / tile).floor();
		let fy0 = ((sb.y - area.y) / tile).floor();
		let fy1 = ((sb.bottom() - area.y) / tile).floor();
		if fx1 < 0.0 || fy1 < 0.0 || fx0 >= nx as f32 || fy0 >= ny as f32 {
			continue;
		}
		let (tx0, tx1) = (fx0.max(0.0) as usize, (fx1 as usize).min(nx - 1));
		let (ty0, ty1) = (fy0.max(0.0) as usize, (fy1 as usize).min(ny - 1));
		for ty in ty0..=ty1 {
			for tx in tx0..=tx1 {
				let c = [area.x + (tx as f32 + 0.5) * tile, area.y + (ty as f32 + 0.5) * tile];
				if seg_dist(c, a, b) <= reach {
					lists[ty * nx + tx].push(s as u32);
				}
			}
		}
	}
	let dist = |c: [f32; 2], s: u32| seg_dist(c, pts[s as usize], pts[s as usize + 1]);
	let mut tiles = Vec::new();
	let mut pending = Vec::new();
	for (i, list) in lists.into_iter().enumerate() {
		if list.is_empty() {
			continue;
		}
		let corner = [area.x + (i % nx) as f32 * tile, area.y + (i / nx) as f32 * tile];
		pending.push((corner, tile, list));
		while let Some((corner, size, mut list)) = pending.pop() {
			let rect = Rect::new(corner[0], corner[1], size, size).intersect(&area);
			if rect.is_empty() {
				continue;
			}
			let half = size * 0.5;
			let center = [corner[0] + half, corner[1] + half];
			if list.len() > cap && half >= min_tile {
				let reach = pad + half * std::f32::consts::FRAC_1_SQRT_2;
				for q in 0..4 {
					let x = corner[0] + (q % 2) as f32 * half;
					let y = corner[1] + (q / 2) as f32 * half;
					let c = [x + half * 0.5, y + half * 0.5];
					let part: Vec<u32> = list
						.iter()
						.copied()
						.filter(|&s| dist(c, s) <= reach)
						.collect();
					if !part.is_empty() {
						pending.push(([x, y], half, part));
					}
				}
				continue;
			}
			if list.len() > cap {
				list.sort_by(|&a, &b| dist(center, a).total_cmp(&dist(center, b)));
				list.truncate(cap);
			}
			tiles.push((rect, list));
		}
	}
	tiles
}

/// Local-space bounds of the parent rect `r` under the inverse of `m`
/// (a 2D homography on the z = 0 plane); `None` when it crosses the horizon.
pub(super) fn inverse_bounds(m: &Mat4, r: &Rect) -> Option<Rect> {
	// Most layers only move or scale along the axes: two corners decide.
	if let Some((sx, sy, tx, ty)) = axis_aligned(m) {
		if (sx * sy).abs() < 1e-12 {
			return None;
		}
		let (x0, x1) = ((r.x - tx) / sx, (r.right() - tx) / sx);
		let (y0, y1) = ((r.y - ty) / sy, (r.bottom() - ty) / sy);
		return Some(Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()));
	}
	let h = Mat3::from_cols(
		Vec3::new(m.x_axis.x, m.x_axis.y, m.x_axis.w),
		Vec3::new(m.y_axis.x, m.y_axis.y, m.y_axis.w),
		Vec3::new(m.w_axis.x, m.w_axis.y, m.w_axis.w),
	);
	if h.determinant().abs() < 1e-12 {
		return None;
	}
	let inv = h.inverse();
	let mut out: Option<Rect> = None;
	for (x, y) in corners(r) {
		let p = inv * Vec3::new(x, y, 1.0);
		if p.z <= 1e-6 {
			return None;
		}
		let q = Rect::new(p.x / p.z, p.y / p.z, 0.0, 0.0);
		out = Some(out.map_or(q, |o| o.union(&q)));
	}
	out
}

/// Minified layers are box-filtered down until at most this many texels
/// cover a parent pixel.
pub(super) const MAX_DENSITY: f32 = 1.45;

/// Texels per local px at the actual effective transform scale. Explicit
/// density may request supersampling but must not blur retained vectors at
/// high zoom, unless the layer holds it ([`Layer::raster_hold`]). Only the
/// device's real texture limit reduces quality.
pub(super) fn layer_scale(
	layer: &Layer,
	transform: &Mat4,
	parent: f32,
	device: f32,
	area: &Rect,
	max: f32,
) -> f32 {
	// A turning layer's stretch is 1 give or take rounding: taken as 1, it
	// keeps one density and with it its cached raster.
	let stretch = transform_scale(transform, area);
	let stretch = if (stretch - 1.0).abs() < 1e-4 {
		1.0
	} else {
		stretch
	};
	let ideal = (parent * stretch).max(device / 64.0);
	let s = layer
		.raster_scale
		.filter(|s| s.is_finite() && *s > 0.0)
		.map_or(ideal, |s| if layer.raster_hold { s } else { s.max(ideal) });
	let fit = (max / area.w.max(1e-3)).min(max / area.h.max(1e-3));
	s.min(fit)
}

/// `m` with its translation nudged (by under half a parent texel) so the
/// layer's texel grid lands on the parent's, when the layer is axis-aligned
/// and resampled 1:1 (Chrome's raster translation for composited layers).
pub(super) fn snap_transform(m: &Mat4, origin: [f32; 2], scale: f32, parent: &Surf) -> Mat4 {
	let Some((sx, sy, tx, ty)) = axis_aligned(m) else {
		return *m;
	};
	let ratio = |k: f32| (k * parent.scale / scale - 1.0).abs() < 1e-3;
	if !ratio(sx) || !ratio(sy) {
		return *m;
	}
	let px = (origin[0] * sx + tx - parent.origin[0]) * parent.scale;
	let py = (origin[1] * sy + ty - parent.origin[1]) * parent.scale;
	let d = Vec3::new((px.round() - px) / parent.scale, (py.round() - py) / parent.scale, 0.0);
	Mat4::from_translation(d) * *m
}

/// Whether a layer's texel grid (`scale` texels per px, a texel starting at
/// local `origin`) lies on `parent`'s once the translation `shift` places it
/// there, within a step of [`PHASES`], as a cached raster is reused: its
/// raster then composites texel for texel, so its content drawn straight
/// into `parent` shows the same pixels.
pub(super) fn on_texels(origin: [f32; 2], shift: [f32; 2], scale: f32, parent: &Surf) -> bool {
	(0..2).all(|axis| {
		// Summed first: a far origin and the shift that brings it near
		// cancel without rounding.
		let texel = (origin[axis] + shift[axis] - parent.origin[axis]) * scale;
		(texel - texel.round()).abs() * PHASES <= 1.0
	})
}

/// An identity step at the density of the surface being filtered. It still
/// establishes a backdrop root even when it needs no filter pass.
pub(super) fn identity_filter(filter: &Filter, scale: f32) -> bool {
	match *filter {
		Filter::Saturate(v) | Filter::Brightness(v) | Filter::Opacity(v) => v == 1.0,
		Filter::Blur(s) => s * scale < 0.2,
		_ => false,
	}
}

/// How much a raster seen at `density` texels per parent pixel is halved
/// before compositing: a power of two bringing it to at most [`MAX_DENSITY`].
pub(super) fn minify_factor(density: f32) -> f32 {
	let mut f = 1.0_f32;
	while density.is_finite() && density / f > MAX_DENSITY && f < 65536.0 {
		f *= 2.0;
	}
	f
}

/// Texel rect `[x0, y0, w, h]` covering `area` on the grid with edges at
/// local `(n - offset) / scale`, at most `max` texels wide and high.
pub(super) fn texel_rect(area: &Rect, scale: f32, offset: [f32; 2], max: f32) -> [i64; 4] {
	let x0 = (area.x * scale + offset[0]).floor();
	let y0 = (area.y * scale + offset[1]).floor();
	let x1 = (area.right() * scale + offset[0]).ceil().min(x0 + max);
	let y1 = (area.bottom() * scale + offset[1]).ceil().min(y0 + max);
	[x0 as i64, y0 as i64, ((x1 - x0) as i64).max(1), ((y1 - y0) as i64).max(1)]
}

/// Coordinate span a layer surface plans in: its raster's origin is moved
/// back by whole multiples of this ([`rebase`]).
pub(super) const REBASE: f32 = 4096.0;

/// The whole multiples of [`REBASE`] toward zero of a layer raster's local
/// `origin`, which its surface plans relative to. The GPU then sees
/// coordinates within [`REBASE`] px of the raster however far down its
/// layer's space it lies: f32 keeps 1/32 px there at 2¹⁹ px, too coarse for
/// coverage, pixel centers and atlas lookups. Zero for rasters near their
/// space's origin, which plan as recorded.
pub(super) fn rebase(origin: [f32; 2]) -> [f32; 2] {
	origin.map(|v| {
		let base = (v / REBASE).trunc() * REBASE;
		if base.is_finite() { base } else { 0.0 }
	})
}

/// Texels a cached raster extends past what is visible (per side).
pub(super) const CACHE_MARGIN: i64 = 256;
/// Cached raster edges snap to multiples of this many texels.
pub(super) const CACHE_ALIGN: i64 = 128;

/// `need` grown by [`CACHE_MARGIN`] on grid-aligned edges, within `full`
/// (the layer's whole content) and at most `max` texels per side.
pub(super) fn expand(need: [i64; 4], full: [i64; 4], max: f32) -> [i64; 4] {
	let max = max as i64;
	let axis = |n0: i64, nw: i64, f0: i64, fw: i64| {
		let lo = ((n0 - CACHE_MARGIN).div_euclid(CACHE_ALIGN) * CACHE_ALIGN)
			.max(f0)
			.min(n0);
		let hi = ((n0 + nw + CACHE_MARGIN + CACHE_ALIGN - 1).div_euclid(CACHE_ALIGN) * CACHE_ALIGN)
			.min(f0 + fw)
			.max(n0 + nw);
		if hi - lo > max {
			(n0, nw)
		} else {
			(lo, hi - lo)
		}
	};
	let (x, w) = axis(need[0], need[2], full[0], full[2]);
	let (y, h) = axis(need[1], need[3], full[1], full[3]);
	[x, y, w, h]
}

/// A fragment layer's blurred band as `Canvas::band_raster` left it.
pub(super) struct BandRaster {
	/// The filtered pixels.
	pub(super) tex:   Tex,
	/// The canvas-local rect they hold (the band and the blur's reach).
	pub(super) read:  Rect,
	/// Its cache entry.
	pub(super) key:   u64,
	/// What it shows: the canvas tiles it was filtered from (hashed).
	pub(super) shows: u64,
}

/// Where a layer's raster lies when planned under a surface whose visible
/// rect is `visible` at `parent` texels per logical px ([`layer_geom`]).
pub(super) struct LayerGeom {
	pub(super) opacity:        f32,
	pub(super) destination_in: bool,
	/// Filter margin, local px.
	pub(super) margin:         f32,
	/// Union of the layer's filters' output targets (local px,
	/// [`crate::Spatial::target`]).
	pub(super) filter_target:  Option<Rect>,
	/// Texels per local px.
	pub(super) scale:          f32,
	/// Producer-chosen raster translation, wrapped into one texel.
	pub(super) offset:         Option<[f32; 2]>,
	/// Texel rect of what the parent can see.
	pub(super) need:           [i64; 4],
	/// Texel rect of the layer's whole content.
	pub(super) full:           [i64; 4],
}

impl LayerGeom {
	/// Phase of the texel grid: texel edges sit at local `(n - f) / scale`.
	pub(super) fn phase(&self) -> [f32; 2] {
		self.offset.unwrap_or([0.0; 2])
	}

	/// Local px of the top-left of texel rect `r`.
	pub(super) fn origin_of(&self, r: [i64; 4]) -> [f32; 2] {
		let [fx, fy] = self.phase();
		[(r[0] as f32 - fx) / self.scale, (r[1] as f32 - fy) / self.scale]
	}
}

/// The raster geometry of `layer` under a surface whose visible rect is
/// `visible` at `parent` texels per logical px, `to_parent` mapping the
/// layer's px into the surface's (`device` the frame's device scale, `max`
/// the texture size limit); `None` when the layer cannot show: transparent
/// (unless it erases its destination) or entirely outside `visible`.
pub(super) fn layer_geom(
	layer: &Layer,
	to_parent: &Mat4,
	visible: &Rect,
	parent: f32,
	device: f32,
	max: f32,
) -> Option<LayerGeom> {
	layer_geometry(layer, to_parent, (layer.opacity, &layer.transform), visible, parent, device, max)
}

pub(super) fn layer_geometry(
	layer: &Layer,
	to_parent: &Mat4,
	(opacity, transform): (f32, &Mat4),
	visible: &Rect,
	parent: f32,
	device: f32,
	max: f32,
) -> Option<LayerGeom> {
	let opacity = if opacity.is_finite() {
		opacity.clamp(0.0, 1.0)
	} else {
		0.0
	};
	let destination_in = layer.blend == BlendMode::DestinationIn;
	let mut full = layer.bounds;
	// A mask's transparent area still erases its destination. Its own
	// content clips must not shrink the area the composite acts upon.
	if !destination_in {
		if let Some((r, _)) = &layer.clip {
			full = full.intersect(r);
		}
		if let Some(shape) = &layer.shape {
			full = full.intersect(&shape.bounds());
		}
	}
	let margin = filter_margin(&layer.filters);
	let mut content = full;
	let filter_target = layer
		.filters
		.iter()
		.filter_map(|filter| match filter {
			Filter::Custom { kind, params, .. } => kind.target(params),
			_ => None,
		})
		.reduce(|a, b| a.union(&b));
	if filter_target.is_none()
		&& let Some(v) = inverse_bounds(to_parent, visible)
	{
		content = content.intersect(&v.outset(margin));
	}
	if content.is_empty() || (opacity <= 0.0 && !destination_in) {
		return None;
	}
	let area = filter_target
		.map_or(content, |target| content.union(&target))
		.outset(margin);
	let full_area = filter_target
		.map_or(full, |target| full.union(&target))
		.outset(margin);
	let scale = layer_scale(layer, transform, parent, device, &area, max);
	let offset = layer
		.raster_offset
		.filter(|o| o[0].is_finite() && o[1].is_finite())
		.map(|o| [o[0].rem_euclid(1.0), o[1].rem_euclid(1.0)]);
	let phase = offset.unwrap_or([0.0; 2]);
	Some(LayerGeom {
		opacity,
		destination_in,
		margin,
		filter_target,
		scale,
		offset,
		need: texel_rect(&area, scale, phase, max),
		full: texel_rect(&full_area, scale, phase, max),
	})
}

/// Structural inputs to the window graph: reference visibility and whether
/// its final pass may draw fragments over the root. Command positions and the
/// total length capture ordinary paint between or after references.
pub(crate) fn fragment_layout(scene: &Scene) -> u64 {
	let mut h = stencil_hash::hasher();
	if scene.structure_to_last_fragment().is_empty() {
		return h.finish();
	}
	h.write_usize(scene.cmds.len());
	for &at in scene.structure() {
		h.write_u32(at);
		match &scene.cmds[at as usize] {
			Cmd::Fragment { rect, .. } => {
				h.write_u8(0);
				rect.feed(&mut h);
			},
			Cmd::PushLayer(layer) => {
				h.write_u8(1);
				layer.bounds.feed(&mut h);
				layer.transform.feed(&mut h);
				layer.opacity.feed(&mut h);
				layer.clip.as_ref().map(|(rect, _)| *rect).feed(&mut h);
				layer.shape.as_ref().map(ShapeSet::bounds).feed(&mut h);
				layer.blend.feed(&mut h);
				layer.raster_scale.feed(&mut h);
				layer.raster_offset.feed(&mut h);
				layer.raster_hold.feed(&mut h);
				layer.filters.as_slice().feed(&mut h);
				layer.backdrop.is_empty().feed(&mut h);
				layer.slot.hash(&mut h);
			},
			Cmd::PopLayer => h.write_u8(2),
			Cmd::PushClip(rect, radii) => {
				h.write_u8(3);
				rect.feed(&mut h);
				radii.is_zero().feed(&mut h);
			},
			Cmd::PushPathClip { .. } => h.write_u8(4),
			Cmd::PopClip => h.write_u8(5),
			_ => unreachable!("the scene's structure only indexes structural commands"),
		}
	}
	h.finish()
}

/// Slots that can change a reference's visibility or raster geometry.
/// Slots in scenes without references or after the last one cannot.
pub(crate) fn fragment_slots(scene: &Scene) -> impl Iterator<Item = SlotId> + '_ {
	scene
		.structure_to_last_fragment()
		.iter()
		.filter_map(|&at| match &scene.cmds[at as usize] {
			Cmd::PushLayer(layer) => layer.slot,
			_ => None,
		})
}

/// Calls `f` with every fragment reference of `scene` that can show, the
/// device scale it draws at and the visible rect around it (its clips'
/// bounds) in the fragment's local px, unclipped to the fragment (what its
/// canvas's window must hold), walking layers like planning does: the top
/// level is `bounds` (logical px) at `base` texels per logical px, layers
/// take their raster densities ([`layer_scale`]),
/// transparent layers and those outside what their parent shows are
/// skipped, and a reference counts when its rect meets the visible rect
/// around it. Layer surfaces are taken at their cached extent (a superset
/// of what planning sees), so every reference planning composites is
/// reported, with every part of it planning can composite. `device` is the
/// frame's device scale, `max` the texture size limit.
///
/// The scene of a fragment met by an earlier walk on this thread is walked
/// once per set of these parameters and slot values ([`Analysed`]); asked
/// again, its references are reported from what that walk found.
pub fn fragment_refs(
	scene: &Scene,
	bounds: Rect,
	base: f32,
	device: f32,
	max: f32,
	slots: &Slots,
	f: &mut dyn FnMut(&Arc<Fragment>, f32, Rect),
) {
	// Nothing past the last reference can report one, and only the layers
	// and clips around a reference decide what shows of it.
	let structure = scene.structure_to_last_fragment();
	if structure.is_empty() {
		return;
	}
	let at = ptr::from_ref(scene).addr();
	let params = [bounds.x, bounds.y, bounds.w, bounds.h, base, device, max].map(f32::to_bits);
	let (known, found) = ANALYSED.with_borrow(|analysed| analysed.recall(at, &params, slots));
	if let Some(refs) = found {
		for seen in refs.iter() {
			if let Cmd::Fragment { fragment, .. } = &scene.cmds[seen.cmd as usize] {
				f(fragment, seen.scale, seen.visible);
			}
		}
		return;
	}
	let mut walked = known.then(Walked::default);
	walk_refs(&scene.cmds, structure, bounds, base, device, max, slots, walked.as_mut(), f);
	if let Some(walked) = walked {
		ANALYSED.with_borrow_mut(|analysed| analysed.keep(at, params, walked));
	}
}
