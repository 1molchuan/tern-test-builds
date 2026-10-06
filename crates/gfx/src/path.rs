//! Immutable curves retained until their effective device scale is known.
//! Only geometry is prepared on the CPU; winding and coverage run on the GPU.

use std::{
	hash::Hasher,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use glam::{Affine2, Vec2};
use parking_lot::Mutex;
use rustc_hash::FxHasher;
use tiny_skia::{PathSegment, Stroke};

use crate::{Rect, damage::Feed};

/// A cheap-clone immutable path, including its quadratic/cubic curves and
/// contours.
#[derive(Clone, Debug)]
pub struct Path(Arc<Inner>, bool);

#[derive(Debug)]
struct Inner {
	path:     tiny_skia::Path,
	hash:     u64,
	prepared: Mutex<Vec<Prepared>>,
	styles:   Mutex<Vec<(Arc<Stroke>, u64)>>,
}

#[derive(Debug)]
struct Prepared {
	scale:  f32,
	stroke: Option<Stroke>,
	edges:  Arc<[[f32; 4]]>,
}

impl Path {
	/// Retains path geometry without rasterizing or flattening it.
	pub fn new(path: tiny_skia::Path) -> Self {
		let mut hash = FxHasher::default();
		for segment in path.segments() {
			match segment {
				PathSegment::MoveTo(p) => {
					hash.write_u8(0);
					[p.x, p.y].feed(&mut hash);
				},
				PathSegment::LineTo(p) => {
					hash.write_u8(1);
					[p.x, p.y].feed(&mut hash);
				},
				PathSegment::QuadTo(a, b) => {
					hash.write_u8(2);
					[a.x, a.y, b.x, b.y].feed(&mut hash);
				},
				PathSegment::CubicTo(a, b, c) => {
					hash.write_u8(3);
					[a.x, a.y, b.x, b.y, c.x, c.y].feed(&mut hash);
				},
				PathSegment::Close => hash.write_u8(4),
			}
		}
		Self(
			Arc::new(Inner {
				path,
				hash: hash.finish(),
				prepared: Mutex::new(Vec::new()),
				styles: Mutex::new(Vec::new()),
			}),
			true,
		)
	}

	/// Selects smooth edge coverage (the default) or a hard winding test.
	/// Curve geometry and its preparation cache remain shared.
	pub fn with_antialias(mut self, antialias: bool) -> Self {
		self.1 = antialias;
		self
	}

	pub(crate) fn antialias(&self) -> bool {
		self.1
	}

	pub(crate) fn hash(&self) -> u64 {
		crate::damage::mix(self.0.hash, u64::from(self.1))
	}

	// tiny-skia's dash fields are private. Intern the complete style by its
	// semantic equality instead of serializing Debug or copying dash arrays.
	pub(crate) fn stroke_style(&self, stroke: &Stroke) -> (Arc<Stroke>, u64) {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		let mut styles = self.0.styles.lock();
		if let Some((style, key)) = styles.iter().find(|(s, _)| s.as_ref() == stroke) {
			return (style.clone(), *key);
		}
		let key = NEXT.fetch_add(1, Ordering::Relaxed);
		let style = Arc::new(stroke.clone());
		if styles.len() == 16 {
			styles.remove(0);
		}
		styles.push((style.clone(), key));
		(style, key)
	}

	pub(crate) fn edges(&self, scale: f32, stroke: Option<&Stroke>) -> Arc<[[f32; 4]]> {
		// Round upward to quarter octaves: zoom reuse never sacrifices the
		// requested tolerance. Bound caches on long-lived, animated paths.
		let scale = 2.0_f32.powf((scale.max(1e-6).log2() * 4.0).ceil() / 4.0);
		let mut cache = self.0.prepared.lock();
		if let Some(p) = cache
			.iter()
			.find(|p| p.scale == scale && p.stroke.as_ref() == stroke)
		{
			return p.edges.clone();
		}
		let outline;
		let dashed;
		let path = if let Some(stroke) = stroke {
			let source = if let Some(dash) = &stroke.dash {
				dashed = self.0.path.dash(dash, scale);
				let Some(dashed) = &dashed else {
					return Arc::from([]);
				};
				dashed
			} else {
				&self.0.path
			};
			outline = source.stroke(stroke, scale);
			let Some(outline) = &outline else {
				return Arc::from([]);
			};
			outline
		} else {
			&self.0.path
		};
		let edges: Arc<[[f32; 4]]> = flatten(path, 0.125 / scale).into();
		if cache.len() == 4 {
			cache.remove(0);
		}
		cache.push(Prepared { scale, stroke: stroke.cloned(), edges: edges.clone() });
		edges
	}
}

/// Conservative maximum stretch, including shear and reflection.
pub(crate) fn stretch(transform: Affine2) -> f32 {
	let m = transform.matrix2;
	let a = m.x_axis.length_squared();
	let b = m.y_axis.length_squared();
	let c = m.x_axis.dot(m.y_axis);
	((a + b + ((a - b).powi(2) + 4.0 * c * c).sqrt()) * 0.5).sqrt()
}

fn edge(out: &mut Vec<[f32; 4]>, a: Vec2, b: Vec2) {
	if a != b {
		out.push([a.x, a.y, b.x, b.y]);
	}
}

fn cubic(out: &mut Vec<[f32; 4]>, p: [Vec2; 4], tolerance: f32, depth: u32) {
	// Control polygon deviation from the chord parameterization also catches
	// collinear curves that turn back, unlike distance-to-infinite-line tests.
	let e1 = p[1] - p[0].lerp(p[3], 1.0 / 3.0);
	let e2 = p[2] - p[0].lerp(p[3], 2.0 / 3.0);
	if depth == 32 || e1.length_squared().max(e2.length_squared()) <= tolerance * tolerance {
		edge(out, p[0], p[3]);
		return;
	}
	let a = p[0].lerp(p[1], 0.5);
	let b = p[1].lerp(p[2], 0.5);
	let c = p[2].lerp(p[3], 0.5);
	let d = a.lerp(b, 0.5);
	let e = b.lerp(c, 0.5);
	let f = d.lerp(e, 0.5);
	cubic(out, [p[0], a, d, f], tolerance, depth + 1);
	cubic(out, [f, e, c, p[3]], tolerance, depth + 1);
}

fn flatten(path: &tiny_skia::Path, tolerance: f32) -> Vec<[f32; 4]> {
	let mut edges = Vec::new();
	let mut first = Vec2::ZERO;
	let mut at = Vec2::ZERO;
	let mut open = false;
	let point = |p: tiny_skia::Point| Vec2::new(p.x, p.y);
	for segment in path.segments() {
		match segment {
			PathSegment::MoveTo(p) => {
				if open {
					edge(&mut edges, at, first);
				}
				first = point(p);
				at = first;
				open = true;
			},
			PathSegment::LineTo(p) => {
				let p = point(p);
				edge(&mut edges, at, p);
				at = p;
			},
			PathSegment::QuadTo(a, b) => {
				let a = point(a);
				let b = point(b);
				cubic(&mut edges, [at, at.lerp(a, 2.0 / 3.0), b.lerp(a, 2.0 / 3.0), b], tolerance, 0);
				at = b;
			},
			PathSegment::CubicTo(a, b, c) => {
				let c = point(c);
				cubic(&mut edges, [at, point(a), point(b), c], tolerance, 0);
				at = c;
			},
			PathSegment::Close => {
				edge(&mut edges, at, first);
				at = first;
				open = false;
			},
		}
	}
	if open {
		edge(&mut edges, at, first);
	}
	edges
}

/// A tile-local edge index plus reference winding. The shader traces a finite
/// ray from the reference to the fragment, never a ray across the whole path.
#[derive(Debug, Default)]
pub(crate) struct Tiles {
	pub bounds:     Rect,
	pub size:       f32,
	pub width:      usize,
	pub height:     usize,
	pub edges:      Vec<[f64; 4]>,
	pub tile_edges: Vec<[f32; 4]>,
	pub bins:       Vec<Vec<u32>>,
	pub references: Vec<[f32; 3]>,
	rows:           Vec<Vec<usize>>,
	crossings:      Vec<(f64, i32)>,
}

/// Clip before narrowing to f32: subtracting huge unbounded endpoints in a
/// fragment loses the small cross products that determine local winding.
fn tile_edge(e: [f64; 4], origin: [f64; 2], size: f64, pad: f64) -> Option<[f32; 4]> {
	let delta = [e[2] - e[0], e[3] - e[1]];
	let mut lo = 0.0_f64;
	let mut hi = 1.0_f64;
	for axis in 0..2 {
		let min = origin[axis] - pad;
		let max = origin[axis] + size + pad;
		if delta[axis] == 0.0 {
			if e[axis] < min || e[axis] > max {
				return None;
			}
		} else {
			let a = (min - e[axis]) / delta[axis];
			let b = (max - e[axis]) / delta[axis];
			lo = lo.max(a.min(b));
			hi = hi.min(a.max(b));
			if lo > hi {
				return None;
			}
		}
	}
	Some([
		(delta[0].mul_add(lo, e[0]) - origin[0]) as f32,
		(delta[1].mul_add(lo, e[1]) - origin[1]) as f32,
		(delta[0].mul_add(hi, e[0]) - origin[0]) as f32,
		(delta[1].mul_add(hi, e[1]) - origin[1]) as f32,
	])
}

impl Tiles {
	#[cfg(test)]
	pub fn new(edges: &[[f32; 4]], transform: Affine2, visible: Rect, scale: f32) -> Option<Self> {
		let mut tiles = Self::default();
		tiles
			.prepare(edges, transform, visible, scale)
			.then_some(tiles)
	}

	/// Reuses renderer-owned scratch, including each bin's edge allocation,
	/// across differently sized paths and successive frames.
	pub fn prepare(
		&mut self,
		edges: &[[f32; 4]],
		transform: Affine2,
		visible: Rect,
		scale: f32,
	) -> bool {
		self.edges.clear();
		self.tile_edges.clear();
		self.references.clear();
		let transformed = &mut self.edges;
		let tile_edges = &mut self.tile_edges;
		let mut min = glam::DVec2::splat(f64::INFINITY);
		let mut max = glam::DVec2::splat(f64::NEG_INFINITY);
		let m = transform.to_cols_array().map(f64::from);
		let point = |x: f32, y: f32| {
			glam::DVec2::new(
				m[0] * f64::from(x) + m[2] * f64::from(y) + m[4],
				m[1] * f64::from(x) + m[3] * f64::from(y) + m[5],
			)
		};
		for e in edges {
			let a = point(e[0], e[1]);
			let b = point(e[2], e[3]);
			if !a.is_finite() || !b.is_finite() {
				return false;
			}
			min = min.min(a).min(b);
			max = max.max(a).max(b);
			transformed.push([a.x, a.y, b.x, b.y]);
		}
		if transformed.is_empty() {
			return false;
		}
		let pad = 1.0 / f64::from(scale);
		// Intersect in f64 before converting bounds as well: a far-offscreen
		// edge must not erase a viewport-sized span through cancellation.
		let left = (min.x - pad).max(f64::from(visible.x));
		let top = (min.y - pad).max(f64::from(visible.y));
		let right = (max.x + pad).min(f64::from(visible.right()));
		let bottom = (max.y + pad).min(f64::from(visible.bottom()));
		let bounds = Rect::new(left as f32, top as f32, (right - left) as f32, (bottom - top) as f32);
		if bounds.is_empty() {
			return false;
		}
		let size = 32.0 / scale;
		let width = (bounds.w / size).ceil() as usize;
		let height = (bounds.h / size).ceil() as usize;
		if self.bins.len() < width * height {
			self.bins.resize_with(width * height, Vec::new);
		}
		if self.rows.len() < height {
			self.rows.resize_with(height, Vec::new);
		}
		let bins = &mut self.bins[..width * height];
		let rows = &mut self.rows[..height];
		for bin in bins.iter_mut() {
			bin.clear();
		}
		for row in rows.iter_mut() {
			row.clear();
		}
		let size64 = f64::from(size);
		let bx = f64::from(bounds.x);
		let by = f64::from(bounds.y);
		for (i, e) in transformed.iter().enumerate() {
			let lo = e[1].min(e[3]);
			let hi = e[1].max(e[3]);
			let y0 = (((lo - pad - by) / size64).floor() as isize).max(0) as usize;
			let y1 = (((hi + pad - by) / size64).floor() as isize).min(height as isize - 1);
			if y1 < y0 as isize {
				continue;
			}
			for y in y0..=y1 as usize {
				rows[y].push(i);
				let origin_y = by + y as f64 * size64;
				let top = origin_y - pad;
				let bottom = top + size64 + 2.0 * pad;
				let (a, b) = if e[1] == e[3] {
					(e[0], e[2])
				} else {
					let t0 = ((top - e[1]) / (e[3] - e[1])).clamp(0.0, 1.0);
					let t1 = ((bottom - e[1]) / (e[3] - e[1])).clamp(0.0, 1.0);
					((e[2] - e[0]).mul_add(t0, e[0]), (e[2] - e[0]).mul_add(t1, e[0]))
				};
				let x0 = (((a.min(b) - pad - bx) / size64).floor() as isize).max(0) as usize;
				let x1 = (((a.max(b) + pad - bx) / size64).floor() as isize).min(width as isize - 1);
				if x1 >= x0 as isize {
					for x in x0..=x1 as usize {
						if let Some(edge) = tile_edge(*e, [bx + x as f64 * size64, origin_y], size64, pad)
						{
							bins[y * width + x].push(tile_edges.len() as u32);
							tile_edges.push(edge);
						}
					}
				}
			}
		}
		let references = &mut self.references;
		let crossings = &mut self.crossings;
		for (y, row) in rows.iter().enumerate() {
			let origin_y = by + y as f64 * size64;
			let mut local_y = 0.618034 * size;
			let mut ry = origin_y + f64::from(local_y);
			// References use the same tile-local f32 position as the shader.
			while row
				.iter()
				.any(|&i| transformed[i][1] == ry || transformed[i][3] == ry)
			{
				local_y = local_y.next_up();
				ry = origin_y + f64::from(local_y);
			}
			crossings.clear();
			for &i in row {
				let e = transformed[i];
				if (e[1] <= ry && ry < e[3]) || (e[3] <= ry && ry < e[1]) {
					let x = (e[2] - e[0]).mul_add((ry - e[1]) / (e[3] - e[1]), e[0]);
					crossings.push((x, if e[3] > e[1] { 1 } else { -1 }));
				}
			}
			crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
			let mut winding = 0i32;
			let mut cursor = 0;
			for x in 0..width {
				let origin_x = bx + x as f64 * size64;
				let mut local_x = 0.381966 * size;
				let mut rx = origin_x + f64::from(local_x);
				// One sweep supplies all reference windings in this row.
				while cursor < crossings.len() && crossings[cursor].0 <= rx {
					if crossings[cursor].0 == rx {
						local_x = local_x.next_up();
						rx = origin_x + f64::from(local_x);
					}
					winding -= crossings[cursor].1;
					cursor += 1;
				}
				references.push([local_x, local_y, winding as f32]);
			}
		}
		self.bounds = bounds;
		self.size = size;
		self.width = width;
		self.height = height;
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_contours_close_independently_and_curves_refine() {
		let mut b = tiny_skia::PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.quad_to(5.0, 10.0, 10.0, 0.0);
		b.move_to(20.0, 0.0);
		b.line_to(25.0, 5.0);
		b.line_to(30.0, 0.0);
		let p = Path::new(b.finish().unwrap());
		let coarse = p.edges(1.0, None);
		let fine = p.edges(64.0, None);
		assert!(fine.len() > coarse.len());
		assert!(fine.contains(&[10.0, 0.0, 0.0, 0.0]));
		assert!(fine.contains(&[30.0, 0.0, 20.0, 0.0]));
		assert!(!fine.contains(&[10.0, 0.0, 20.0, 0.0]));
	}

	#[test]
	fn tile_reference_winding_matches_full_self_intersecting_contours() {
		let mut b = tiny_skia::PathBuilder::new();
		b.move_to(-40.0, -40.0);
		b.line_to(100.0, 100.0);
		b.line_to(-40.0, 100.0);
		b.line_to(100.0, -40.0);
		b.close();
		b.push_rect(tiny_skia::Rect::from_xywh(-100.0, -100.0, 300.0, 300.0).unwrap());
		let p = Path::new(b.finish().unwrap());
		let edges = p.edges(1.0, None);
		let tiles =
			Tiles::new(&edges, Affine2::IDENTITY, Rect::new(0.0, 0.0, 96.0, 96.0), 1.0).unwrap();
		let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
		for y in 0..24 {
			for x in 0..24 {
				let p = Vec2::new(x as f32 * 4.0 + 0.3, y as f32 * 4.0 + 0.7);
				let mut expected = 0;
				let py = f64::from(p.y);
				for e in &tiles.edges {
					if (e[1] <= py && py < e[3]) || (e[3] <= py && py < e[1]) {
						let at = e[0] + (py - e[1]) / (e[3] - e[1]) * (e[2] - e[0]);
						if at > f64::from(p.x) {
							expected += if e[3] > e[1] { 1 } else { -1 };
						}
					}
				}
				let tile = (p / tiles.size).floor();
				let cell = tile.y as usize * tiles.width + tile.x as usize;
				let local = p - tile * tiles.size;
				let reference = tiles.references[cell];
				let r = Vec2::new(reference[0], reference[1]);
				let ray = local - r;
				let mut actual = reference[2] as i32;
				for &index in &tiles.bins[cell] {
					let e = tiles.tile_edges[index as usize];
					let a = Vec2::new(e[0], e[1]) - r;
					let b = Vec2::new(e[2], e[3]) - r;
					let na = cross(ray, a);
					let nb = cross(ray, b);
					if (na <= 0.0 && nb > 0.0) || (nb <= 0.0 && na > 0.0) {
						let t = cross(a, b - a) / (nb - na);
						if t > 0.0 && t <= 1.0 {
							actual += if nb > na { -1 } else { 1 };
						}
					}
				}
				assert_eq!(actual, expected, "point {p:?}");
			}
		}
	}

	#[test]
	fn reflected_shear_uses_maximum_stretch() {
		let t = Affine2::from_cols(Vec2::new(-3.0, 0.0), Vec2::new(4.0, 1.0), Vec2::ZERO);
		assert!(stretch(t) > 5.0);
	}

	#[test]
	fn stroke_dashes_and_caps_are_geometry_not_images() {
		let mut b = tiny_skia::PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.line_to(20.0, 0.0);
		let p = Path::new(b.finish().unwrap());
		let stroke = Stroke {
			width: 2.0,
			line_cap: tiny_skia::LineCap::Square,
			dash: tiny_skia::StrokeDash::new(vec![4.0, 4.0], 0.0),
			..Stroke::default()
		};
		let edges = p.edges(1.0, Some(&stroke));
		assert!(edges.iter().any(|e| e[0] < 0.0 || e[2] < 0.0));
		assert!(edges.len() >= 12);
		let mut scene = crate::Scene::new();
		scene.stroke_path(
			&p,
			&stroke,
			Affine2::IDENTITY,
			&crate::Paint::Solid(stencil_color::Rgba::new(1.0, 1.0, 1.0, 1.0)),
		);
		assert_eq!(scene.image_dependencies().count(), 0);
	}
}
