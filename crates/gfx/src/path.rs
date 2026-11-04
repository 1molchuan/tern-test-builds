//! Immutable curves retained until their effective device scale is known.
//! Only geometry is prepared on the CPU; winding and coverage run on the GPU.
//!
//! The vector vocabulary ([`PathBuilder`], [`FillRule`], [`StrokeStyle`])
//! belongs to gfx; tiny-skia only does the geometry work behind it.

use std::{
	collections::hash_map,
	hash::Hasher,
	ops::Range,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use glam::{Affine2, DVec2, Mat2, Vec2};
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHasher};
use tiny_skia::{PathSegment, Stroke};

use crate::{
	Rect,
	damage::Feed,
	limits::{MAX_BIN_EDGES, MAX_BIN_SPLITS},
};

/// Which regions of a self-overlapping path count as inside, for
/// [`crate::Scene::fill_path`] and [`crate::Scene::push_path_clip`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FillRule {
	/// Inside where the winding number is nonzero (SVG `nonzero`).
	#[default]
	NonZero = 0,
	/// Inside where an odd number of edges is crossed (SVG `evenodd`).
	EvenOdd = 1,
}

/// The shape drawn at open contour ends, for [`StrokeStyle::cap`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineCap {
	/// Ends flush with the endpoint.
	#[default]
	Butt,
	/// A half-disc beyond the endpoint.
	Round,
	/// A half-square beyond the endpoint.
	Square,
}

/// The shape drawn where segments meet, for [`StrokeStyle::join`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineJoin {
	/// A sharp corner, beveled past [`StrokeStyle::miter_limit`].
	#[default]
	Miter,
	/// A sharp corner, clipped at [`StrokeStyle::miter_limit`] (SVG
	/// `miter-clip`).
	MiterClip,
	/// A circular arc.
	Round,
	/// A straight cut across the corner.
	Bevel,
}

/// How [`crate::Scene::stroke_path`] outlines a path: caps, joins and dashes
/// in the path's local space. Scenes intern it per path, so restating an
/// equal style every frame converts and allocates nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
	/// Line width in local units; non-positive or non-finite draws nothing.
	pub width:       f32,
	/// Open contour ends.
	pub cap:         LineCap,
	/// Segment joins.
	pub join:        LineJoin,
	/// Miter length limit, in widths, before a miter join bevels.
	pub miter_limit: f32,
	/// Dash intervals (on, off, …) and the offset into them. An invalid
	/// pattern (odd count, negative interval, zero sum) strokes solid.
	pub dash:        Option<(Arc<[f32]>, f32)>,
}

impl Default for StrokeStyle {
	/// A solid one-unit line with butt caps, miter joins and a miter limit
	/// of 4.
	fn default() -> Self {
		Self {
			width:       1.0,
			cap:         LineCap::Butt,
			join:        LineJoin::Miter,
			miter_limit: 4.0,
			dash:        None,
		}
	}
}

impl StrokeStyle {
	/// The tiny-skia stroke the renderer expands; built once per interned
	/// style ([`Path::stroke_style`]).
	fn to_skia(&self) -> Stroke {
		Stroke {
			width:       self.width,
			miter_limit: self.miter_limit,
			line_cap:    match self.cap {
				LineCap::Butt => tiny_skia::LineCap::Butt,
				LineCap::Round => tiny_skia::LineCap::Round,
				LineCap::Square => tiny_skia::LineCap::Square,
			},
			line_join:   match self.join {
				LineJoin::Miter => tiny_skia::LineJoin::Miter,
				LineJoin::MiterClip => tiny_skia::LineJoin::MiterClip,
				LineJoin::Round => tiny_skia::LineJoin::Round,
				LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
			},
			dash:        self.dash.as_ref().and_then(|(intervals, offset)| {
				tiny_skia::StrokeDash::new(intervals.to_vec(), *offset)
			}),
		}
	}
}

/// Builds a [`Path`] from contours of lines and curves; every drawing that
/// hands gfx vector geometry starts here.
#[derive(Clone, Debug)]
pub struct PathBuilder(tiny_skia::PathBuilder);

impl Default for PathBuilder {
	fn default() -> Self {
		Self::new()
	}
}

impl PathBuilder {
	/// An empty builder.
	pub fn new() -> Self {
		Self(tiny_skia::PathBuilder::new())
	}

	/// An empty builder with room for `verbs` segments and `points` points,
	/// for callers that know their path's size.
	pub fn with_capacity(verbs: usize, points: usize) -> Self {
		Self(tiny_skia::PathBuilder::with_capacity(verbs, points))
	}

	/// A closed rectangle path; `None` when `rect` is inverted or not finite.
	pub fn from_rect(rect: Rect) -> Option<Path> {
		skia_rect(rect).map(|r| Path::from_skia(tiny_skia::PathBuilder::from_rect(r)))
	}

	/// A closed circle path; `None` when the radius is not positive or finite.
	pub fn from_circle(cx: f32, cy: f32, radius: f32) -> Option<Path> {
		tiny_skia::PathBuilder::from_circle(cx, cy, radius).map(Path::from_skia)
	}

	/// Starts a contour at `(x, y)`.
	pub fn move_to(&mut self, x: f32, y: f32) {
		self.0.move_to(x, y);
	}

	/// A straight segment to `(x, y)`.
	pub fn line_to(&mut self, x: f32, y: f32) {
		self.0.line_to(x, y);
	}

	/// A quadratic Bézier through control `(x1, y1)` to `(x, y)`.
	pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
		self.0.quad_to(x1, y1, x, y);
	}

	/// A cubic Bézier through controls `(x1, y1)`, `(x2, y2)` to `(x, y)`.
	pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
		self.0.cubic_to(x1, y1, x2, y2, x, y);
	}

	/// Closes the current contour back to its start.
	pub fn close(&mut self) {
		self.0.close();
	}

	/// Adds a closed rectangle contour; skips an inverted or non-finite one.
	pub fn push_rect(&mut self, rect: Rect) {
		if let Some(r) = skia_rect(rect) {
			self.0.push_rect(r);
		}
	}

	/// Adds a closed circle contour.
	pub fn push_circle(&mut self, cx: f32, cy: f32, radius: f32) {
		self.0.push_circle(cx, cy, radius);
	}

	/// The retained path; `None` when it is empty or has a non-finite point.
	pub fn finish(self) -> Option<Path> {
		self.0.finish().map(Path::from_skia)
	}
}

fn skia_rect(r: Rect) -> Option<tiny_skia::Rect> {
	tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h)
}

/// A cheap-clone immutable path, including its quadratic/cubic curves and
/// contours. Built with [`PathBuilder`].
#[derive(Clone, Debug)]
pub struct Path(Arc<Inner>, bool);

#[derive(Debug)]
struct Inner {
	path:     tiny_skia::Path,
	hash:     u64,
	prepared: Mutex<Vec<Prepared>>,
	styles:   Mutex<Vec<(StrokeStyle, Arc<Stroke>, u64)>>,
}

#[derive(Debug)]
struct Prepared {
	scale:  f32,
	stroke: Option<Stroke>,
	edges:  Arc<[[f32; 4]]>,
}

impl Path {
	/// Retains path geometry without rasterizing or flattening it.
	pub(crate) fn from_skia(path: tiny_skia::Path) -> Self {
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
	pub const fn with_antialias(mut self, antialias: bool) -> Self {
		self.1 = antialias;
		self
	}

	pub(crate) const fn antialias(&self) -> bool {
		self.1
	}

	pub(crate) fn hash(&self) -> u64 {
		crate::damage::mix(self.0.hash, u64::from(self.1))
	}

	// Intern the complete style by its semantic equality: an equal style
	// restated every frame reuses the converted tiny-skia stroke and its key.
	pub(crate) fn stroke_style(&self, stroke: &StrokeStyle) -> (Arc<Stroke>, u64) {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		let mut styles = self.0.styles.lock();
		if let Some(i) = styles.iter().position(|(s, ..)| s == stroke) {
			styles[i..].rotate_left(1);
			let (_, style, key) = styles.last().expect("promoted entry");
			return (style.clone(), *key);
		}
		let key = NEXT.fetch_add(1, Ordering::Relaxed);
		let style = Arc::new(stroke.to_skia());
		if styles.len() == 16 {
			styles.remove(0);
		}
		styles.push((stroke.clone(), style.clone(), key));
		(style, key)
	}

	pub(crate) fn edges(&self, scale: f32, stroke: Option<&Stroke>) -> Arc<[[f32; 4]]> {
		// Round upward to quarter octaves: zoom reuse never sacrifices the
		// requested tolerance. Bound caches on long-lived, animated paths.
		let scale = 2.0_f32.powf((scale.max(1e-6).log2() * 4.0).ceil() / 4.0);
		let find = |cache: &mut Vec<Prepared>| {
			let i = cache
				.iter()
				.position(|p| p.scale == scale && p.stroke.as_ref() == stroke)?;
			cache[i..].rotate_left(1);
			cache.last().map(|p| p.edges.clone())
		};
		let hit = find(&mut self.0.prepared.lock());
		if let Some(edges) = hit {
			return edges;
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
		let mut cache = self.0.prepared.lock();
		// Another thread may have prepared the same key meanwhile.
		if let Some(edges) = find(&mut cache) {
			return edges;
		}
		if cache.len() == 4 {
			cache.remove(0);
		}
		cache.push(Prepared { scale, stroke: stroke.cloned(), edges: edges.clone() });
		edges
	}

	/// The first `fraction` (0–1) of this path's length as a pen traces it:
	/// contour after contour, each from its start (an outline being drawn
	/// on). `None` while that is empty.
	pub(crate) fn trimmed(&self, fraction: f32) -> Option<Self> {
		let path = &self.0.path;
		let mut left = fraction.clamp(0.0, 1.0) * pieces(path).map(Piece::length).sum::<f32>();
		let mut out = tiny_skia::PathBuilder::new();
		for piece in pieces(path) {
			if left <= 0.0 {
				break;
			}
			let length = piece.length();
			if length <= left {
				piece.push(&mut out);
				left -= length;
			} else {
				piece.head(piece.at_length(left)).push(&mut out);
				break;
			}
		}
		Some(Self::from_skia(out.finish()?).with_antialias(self.1))
	}
}

/// Chords a curve is measured by ([`Piece::length`]).
const CURVE_CHORDS: u8 = 16;

/// One piece of a path's outline, from where the pen is.
#[derive(Clone, Copy, Debug)]
enum Piece {
	/// A contour starts at the point.
	Move(Vec2),
	/// Straight between the points; `true` when it closes its contour.
	Line(Vec2, Vec2, bool),
	/// Quadratic Bézier: start, control, end.
	Quad(Vec2, Vec2, Vec2),
	/// Cubic Bézier: start, two controls, end.
	Cubic(Vec2, Vec2, Vec2, Vec2),
}

/// `path`'s pieces in drawing order.
fn pieces(path: &tiny_skia::Path) -> impl Iterator<Item = Piece> + '_ {
	let point = |p: tiny_skia::Point| Vec2::new(p.x, p.y);
	let (mut start, mut at) = (Vec2::ZERO, Vec2::ZERO);
	path.segments().map(move |segment| {
		let piece = match segment {
			PathSegment::MoveTo(p) => {
				start = point(p);
				Piece::Move(start)
			},
			PathSegment::LineTo(p) => Piece::Line(at, point(p), false),
			PathSegment::QuadTo(c, p) => Piece::Quad(at, point(c), point(p)),
			PathSegment::CubicTo(c1, c2, p) => Piece::Cubic(at, point(c1), point(c2), point(p)),
			PathSegment::Close => Piece::Line(at, start, true),
		};
		at = piece.end();
		piece
	})
}

impl Piece {
	/// Where it ends.
	const fn end(self) -> Vec2 {
		match self {
			Self::Move(p) | Self::Line(_, p, _) | Self::Quad(.., p) | Self::Cubic(.., p) => p,
		}
	}

	/// Its first `t` (curve parameter, 0–1), split off by de Casteljau.
	fn head(self, t: f32) -> Self {
		match self {
			Self::Move(_) => self,
			Self::Line(a, b, _) => Self::Line(a, a.lerp(b, t), false),
			Self::Quad(a, c, b) => {
				let (ac, cb) = (a.lerp(c, t), c.lerp(b, t));
				Self::Quad(a, ac, ac.lerp(cb, t))
			},
			Self::Cubic(a, c1, c2, b) => {
				let (p, q, r) = (a.lerp(c1, t), c1.lerp(c2, t), c2.lerp(b, t));
				let (pq, qr) = (p.lerp(q, t), q.lerp(r, t));
				Self::Cubic(a, p, pq, pq.lerp(qr, t))
			},
		}
	}

	/// Its length: exact for lines, over [`CURVE_CHORDS`] chords for curves.
	fn length(self) -> f32 {
		match self {
			Self::Move(_) => 0.0,
			Self::Line(a, b, _) => a.distance(b),
			Self::Quad(..) | Self::Cubic(..) => self.chords().map(|(_, length)| length).sum(),
		}
	}

	/// The curve parameter `length` along it (by [`Self::length`]'s
	/// measure), for a `length` short of its whole.
	fn at_length(self, length: f32) -> f32 {
		if let Self::Line(a, b, _) = self {
			return (length / a.distance(b)).clamp(0.0, 1.0);
		}
		let step = 1.0 / f32::from(CURVE_CHORDS);
		let mut walked = 0.0;
		for (t, chord) in self.chords() {
			if walked + chord >= length {
				return t - step + step * (length - walked) / chord.max(f32::EPSILON);
			}
			walked += chord;
		}
		1.0
	}

	/// A curve's chords: the parameter each ends at, and its length.
	fn chords(self) -> impl Iterator<Item = (f32, f32)> {
		let mut from = self.head(0.0).end();
		(1..=CURVE_CHORDS).map(move |i| {
			let t = f32::from(i) / f32::from(CURVE_CHORDS);
			let to = self.head(t).end();
			let chord = from.distance(to);
			from = to;
			(t, chord)
		})
	}

	/// Appends it to `out`.
	fn push(self, out: &mut tiny_skia::PathBuilder) {
		match self {
			Self::Move(p) => out.move_to(p.x, p.y),
			Self::Line(_, _, true) => out.close(),
			Self::Line(_, b, false) => out.line_to(b.x, b.y),
			Self::Quad(_, c, b) => out.quad_to(c.x, c.y, b.x, b.y),
			Self::Cubic(_, c1, c2, b) => out.cubic_to(c1.x, c1.y, c2.x, c2.y, b.x, b.y),
		}
	}
}

/// Conservative maximum stretch, including shear and reflection.
pub fn stretch(transform: Affine2) -> f32 {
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
/// A grid bin holding more than [`MAX_BIN_EDGES`] edges is split into a finer
/// grid of sub-bins, and a sub-bin still over the cap again, up to
/// [`MAX_BIN_SPLITS`] levels (see [`Tiles::split`]), so no bin's list exceeds
/// the cap. Bins are built relative to the transform's translation, so that
/// a moved path can reuse them (see [`TileCache`]).
#[derive(Debug, Default)]
pub struct Tiles {
	/// Target bounds of the bins.
	#[cfg(test)]
	pub bounds:     Rect,
	pub size:       f32,
	pub width:      usize,
	pub height:     usize,
	/// Bins in use: the `width * height` grid row by row, then the sub-bins
	/// of each split bin, row by row.
	pub count:      usize,
	/// Edges under the transform's linear part: relative to its translation.
	pub edges:      Vec<[f64; 4]>,
	pub tile_edges: Vec<[f32; 4]>,
	/// Indices into `tile_edges` by bin; lists past `count` are scratch kept
	/// for their allocations.
	pub bins:       Vec<Vec<u32>>,
	/// Bin-local reference point and its winding, by bin.
	pub references: Vec<[f32; 3]>,
	/// Subdivision factor (0: not split) and first sub-bin, by bin.
	pub splits:     Vec<[u32; 2]>,
	/// Index into `edges` of each tile edge's source.
	sources:        Vec<u32>,
	rows:           Vec<Vec<usize>>,
	crossings:      Vec<(f64, i32)>,
	/// Candidate sub-bin lists (indices into `edges`) of the bin being split.
	parts:          Vec<Vec<u32>>,
	/// Indices into `edges` of the bin being split.
	parent:         Vec<u32>,
	/// Bins over the cap waiting to split, last first.
	crowded:        Vec<Crowded>,
	/// Indices into `edges` of the `crowded` bins, each one's range after
	/// those of the bins queued before it.
	crowded_edges:  Vec<u32>,
}

/// A bin over [`MAX_BIN_EDGES`] waiting for [`Tiles::split`].
#[derive(Debug)]
struct Crowded {
	/// Index of its record.
	bin:    usize,
	/// Top-left corner.
	origin: [f64; 2],
	/// Side length.
	size:   f32,
	/// Splits above it, 0 for a grid bin.
	depth:  u32,
	/// Its range of `crowded_edges`.
	edges:  Range<usize>,
}

/// Distance from `p` to the segment `e`.
fn seg_dist(p: DVec2, e: [f64; 4]) -> f64 {
	let a = DVec2::new(e[0], e[1]);
	let ab = DVec2::new(e[2], e[3]) - a;
	let t = ((p - a).dot(ab) / ab.length_squared().max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
	(p - (a + t * ab)).length()
}

/// Winding change from `from` to `to` across `list` (indices into `edges`),
/// by the half-open rules of the shader's `edge_crossing`: chained segments
/// count every crossing once.
fn trace(edges: &[[f64; 4]], list: &[u32], from: DVec2, to: DVec2) -> i32 {
	let ray = to - from;
	let mut winding = 0;
	for &i in list {
		let e = edges[i as usize];
		let a = DVec2::new(e[0], e[1]) - from;
		let b = DVec2::new(e[2], e[3]) - from;
		let na = ray.perp_dot(a);
		let nb = ray.perp_dot(b);
		if (na <= 0.0 && nb > 0.0) || (nb <= 0.0 && na > 0.0) {
			let t = a.perp_dot(b - a) / (nb - na);
			if t > 0.0 && t <= 1.0 {
				winding += if nb > na { -1 } else { 1 };
			}
		}
	}
	winding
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

/// Side of a grid bin in device px.
const TILE_PX: f32 = 32.0;

/// Where bins with padded local `extent` land under translation `t`: on the
/// target, clipped to `visible` (empty: nothing visible). Intersects in f64
/// before narrowing: a far-offscreen edge must not erase a viewport-sized
/// span through cancellation.
fn place(extent: [f64; 4], t: DVec2, visible: Rect) -> Rect {
	let left = (t.x + extent[0]).max(f64::from(visible.x));
	let top = (t.y + extent[1]).max(f64::from(visible.y));
	let right = (t.x + extent[2]).min(f64::from(visible.right()));
	let bottom = (t.y + extent[3]).min(f64::from(visible.bottom()));
	Rect::new(left as f32, top as f32, (right - left) as f32, (bottom - top) as f32)
}

/// The corner of the grid covering `bounds` (the shader's `f32` corner)
/// relative to translation `t`, and its columns and rows.
fn grid(bounds: Rect, t: DVec2, scale: f32) -> ([f64; 2], usize, usize) {
	let size = TILE_PX / scale;
	(
		[f64::from(bounds.x) - t.x, f64::from(bounds.y) - t.y],
		(bounds.w / size).ceil() as usize,
		(bounds.h / size).ceil() as usize,
	)
}

impl Tiles {
	#[cfg(test)]
	pub fn new(edges: &[[f32; 4]], transform: Affine2, visible: Rect, scale: f32) -> Option<Self> {
		let mut tiles = Self::default();
		let extent = tiles.local(edges, transform.matrix2, scale)?;
		let t = transform.translation.as_dvec2();
		let bounds = place(extent, t, visible);
		if bounds.is_empty() {
			return None;
		}
		let (origin, width, height) = grid(bounds, t, scale);
		tiles.bin(origin, width, height, scale);
		tiles.bounds = bounds;
		Some(tiles)
	}

	/// Bins the edges [`Self::local`] filled last into the `width` by
	/// `height` grid with corner `origin` relative to the translation (what
	/// `grid` returns for the target bounds). Reuses renderer-owned scratch,
	/// including each bin's edge allocation, across differently sized paths
	/// and successive frames. The bins are a function of the edges,
	/// `origin`, `width`, `height` and `scale`, never of the translation
	/// itself.
	fn bin(&mut self, origin: [f64; 2], width: usize, height: usize, scale: f32) {
		self.tile_edges.clear();
		self.sources.clear();
		self.references.clear();
		let transformed = &self.edges;
		let tile_edges = &mut self.tile_edges;
		let sources = &mut self.sources;
		let pad = 1.0 / f64::from(scale);
		let size = TILE_PX / scale;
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
		let [bx, by] = origin;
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
							sources.push(i as u32);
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
		self.size = size;
		self.width = width;
		self.height = height;
		self.count = width * height;
		self.splits.clear();
		self.splits.resize(self.count, [0, 0]);
		self.crowded.clear();
		self.crowded_edges.clear();
		for i in 0..width * height {
			if self.bins[i].len() > MAX_BIN_EDGES as usize {
				let start = self.crowded_edges.len();
				let sources = &self.sources;
				self
					.crowded_edges
					.extend(self.bins[i].iter().map(|&t| sources[t as usize]));
				self.bins[i].clear();
				self.crowded.push(Crowded {
					bin:    i,
					origin: [bx + (i % width) as f64 * size64, by + (i / width) as f64 * size64],
					size:   self.size,
					depth:  0,
					edges:  start..self.crowded_edges.len(),
				});
			}
		}
		while let Some(crowded) = self.crowded.pop() {
			self.split(crowded, pad);
		}
	}

	/// Fills `edges` with `source` under `linear` and returns their bounds
	/// padded by a device px, `[left, top, right, bottom]`; `None` when there
	/// are none or some are not finite.
	fn local(&mut self, source: &[[f32; 4]], linear: Mat2, scale: f32) -> Option<[f64; 4]> {
		self.edges.clear();
		let mut min = DVec2::splat(f64::INFINITY);
		let mut max = DVec2::splat(f64::NEG_INFINITY);
		let m = linear.to_cols_array().map(f64::from);
		let point = |x: f32, y: f32| {
			DVec2::new(
				m[0] * f64::from(x) + m[2] * f64::from(y),
				m[1] * f64::from(x) + m[3] * f64::from(y),
			)
		};
		for e in source {
			let a = point(e[0], e[1]);
			let b = point(e[2], e[3]);
			if !a.is_finite() || !b.is_finite() {
				return None;
			}
			min = min.min(a).min(b);
			max = max.max(a).max(b);
			self.edges.push([a.x, a.y, b.x, b.y]);
		}
		if self.edges.is_empty() {
			return None;
		}
		let pad = 1.0 / f64::from(scale);
		Some([min.x - pad, min.y - pad, max.x + pad, max.y + pad])
	}

	/// Copies the bins in use into `grid`, keeping its allocations.
	fn store(&self, grid: &mut Grid) {
		grid.size = self.size;
		grid.width = self.width;
		grid.height = self.height;
		grid.tile_edges.clone_from(&self.tile_edges);
		grid.lists.clear();
		grid.ends.clear();
		for bin in &self.bins[..self.count] {
			grid.lists.extend_from_slice(bin);
			grid.ends.push(grid.lists.len() as u32);
		}
		grid.references.clone_from(&self.references);
		grid.splits.clone_from(&self.splits);
	}

	/// Splits `crowded` into the coarsest grid of 2x2, 4x4 or 8x8 sub-bins
	/// holding at most [`MAX_BIN_EDGES`] edges each, appended after the bins
	/// in use. Each sub-bin's reference winding is the parent's plus the
	/// crossings on the way from the parent's reference. An 8x8 sub-bin still
	/// over the cap is queued to split in turn; past [`MAX_BIN_SPLITS`]
	/// levels it keeps the [`MAX_BIN_EDGES`] edges nearest its reference
	/// point.
	fn split(&mut self, crowded: Crowded, pad: f64) {
		let cap = MAX_BIN_EDGES as usize;
		let Crowded { bin, origin, size: parent_size, depth, edges } = crowded;
		// The last queued range is the tail: every bin queued after this one
		// has split and released its range.
		self.parent.clear();
		self
			.parent
			.extend_from_slice(&self.crowded_edges[edges.clone()]);
		self.crowded_edges.truncate(edges.start);
		if self.parts.len() < 64 {
			self.parts.resize_with(64, Vec::new);
		}
		let mut factor = 1;
		let mut size = parent_size;
		while factor < 8 {
			factor *= 2;
			size *= 0.5;
			let sub = f64::from(size);
			let cell = |v: f64| ((v / sub).floor().max(0.0) as usize).min(factor - 1);
			let parts = &mut self.parts[..factor * factor];
			for part in parts.iter_mut() {
				part.clear();
			}
			for &i in &self.parent {
				let e = self.edges[i as usize];
				let x0 = cell(e[0].min(e[2]) - pad - origin[0]);
				let x1 = cell(e[0].max(e[2]) + pad - origin[0]);
				let y0 = cell(e[1].min(e[3]) - pad - origin[1]);
				let y1 = cell(e[1].max(e[3]) + pad - origin[1]);
				for y in y0..=y1 {
					for x in x0..=x1 {
						let corner = [origin[0] + x as f64 * sub, origin[1] + y as f64 * sub];
						if tile_edge(e, corner, sub, pad).is_some() {
							parts[y * factor + x].push(i);
						}
					}
				}
			}
			if parts.iter().all(|part| part.len() <= cap) {
				break;
			}
		}
		let first = self.count;
		self.count += factor * factor;
		if self.bins.len() < self.count {
			self.bins.resize_with(self.count, Vec::new);
		}
		self.references.resize(self.count, [0.0; 3]);
		self.splits.resize(self.count, [0, 0]);
		self.splits[bin] = [factor as u32, first as u32];
		let [rx, ry, winding] = self.references[bin];
		let from = DVec2::new(origin[0] + f64::from(rx), origin[1] + f64::from(ry));
		let sub = f64::from(size);
		for j in 0..factor * factor {
			let corner =
				[origin[0] + (j % factor) as f64 * sub, origin[1] + (j / factor) as f64 * sub];
			let at = |local: Vec2| {
				DVec2::new(corner[0] + f64::from(local.x), corner[1] + f64::from(local.y))
			};
			// Keep the reference off every edge, where the shader's f32 test
			// could put it on the other side.
			let mut local = Vec2::new(0.381966 * size, 0.618034 * size);
			for _ in 0..16 {
				if self
					.parent
					.iter()
					.all(|&i| seg_dist(at(local), self.edges[i as usize]) > sub * 1e-4)
				{
					break;
				}
				local.x += 0.01 * size;
			}
			let crossed = trace(&self.edges, &self.parent, from, at(local));
			self.references[first + j] = [local.x, local.y, winding + crossed as f32];
			let list = &mut self.bins[first + j];
			list.clear();
			let part = &mut self.parts[j];
			if part.len() > cap {
				if depth + 1 < MAX_BIN_SPLITS {
					let start = self.crowded_edges.len();
					self.crowded_edges.extend_from_slice(part);
					self.crowded.push(Crowded {
						bin: first + j,
						origin: corner,
						size,
						depth: depth + 1,
						edges: start..self.crowded_edges.len(),
					});
					continue;
				}
				// Only edges near the reference cross its rays to the
				// sub-bin's samples.
				let reference = at(local);
				let edges = &self.edges;
				let near = |i: &u32| seg_dist(reference, edges[*i as usize]);
				part.select_nth_unstable_by(cap, |a, b| near(a).total_cmp(&near(b)));
				part.truncate(cap);
			}
			for &i in part.iter() {
				if let Some(edge) = tile_edge(self.edges[i as usize], corner, sub, pad) {
					list.push(self.tile_edges.len() as u32);
					self.tile_edges.push(edge);
					self.sources.push(i);
				}
			}
		}
	}

	/// The bin holding `p` and `p` relative to that bin's corner, found as
	/// `path_cov` finds them.
	#[cfg(test)]
	fn leaf(&self, p: Vec2) -> (usize, Vec2) {
		let rel = p - Vec2::new(self.bounds.x, self.bounds.y);
		let cell = (rel / self.size).floor();
		let mut bin = cell.y as usize * self.width + cell.x as usize;
		let mut local = rel - cell * self.size;
		let mut size = self.size;
		loop {
			let [factor, first] = self.splits[bin];
			if factor == 0 {
				return (bin, local);
			}
			size /= factor as f32;
			let sub = (local / size)
				.floor()
				.clamp(Vec2::ZERO, Vec2::splat(factor as f32 - 1.0));
			bin = first as usize + sub.y as usize * factor as usize + sub.x as usize;
			local -= sub * size;
		}
	}
}

/// Path placements a canvas keeps bins for at most.
const CACHED_GRIDS: usize = 1024;
/// Bytes of cached bins past which no new placement is cached.
const CACHED_BYTES: usize = 8 << 20;
/// Plans a placement stays cached unused while the cache is within
/// [`KEEP_GRIDS`] and [`KEEP_BYTES`]: an animation cycling through a few transforms (a breathing pet)
/// finds its bins again; past them only the last two plans' stay.
const KEEP_PLANS: u64 = 256;
/// Placements (and path extents) past which only the last two plans' stay.
const KEEP_GRIDS: usize = 768;
/// Bytes of cached bins past which only the last two plans' stay.
const KEEP_BYTES: usize = 2 << 20;
const _: () = assert!(KEEP_GRIDS < CACHED_GRIDS && KEEP_BYTES < CACHED_BYTES);
/// Evicted grids kept for their allocations.
const SPARE_GRIDS: usize = 32;
/// Largest evicted grid kept for its allocations.
const SPARE_BYTES: usize = 64 << 10;

/// One path's bins as [`Tiles`] built them, relative to the translation of
/// the transform they were built under.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Grid {
	pub size:       f32,
	pub width:      usize,
	pub height:     usize,
	pub tile_edges: Vec<[f32; 4]>,
	/// Indices into `tile_edges` of every bin, one bin after another.
	lists:          Vec<u32>,
	/// End of each bin's indices in `lists`.
	ends:           Vec<u32>,
	/// Bin-local reference point and its winding, by bin.
	pub references: Vec<[f32; 3]>,
	/// Subdivision factor (0: not split) and first sub-bin, by bin.
	pub splits:     Vec<[u32; 2]>,
}

impl Grid {
	/// Bins: the `width * height` grid row by row, then the sub-bins.
	pub const fn count(&self) -> usize {
		self.ends.len()
	}

	/// Indices into `tile_edges`, by bin.
	pub fn bins(&self) -> impl Iterator<Item = &[u32]> {
		let lists = &self.lists;
		let mut start = 0;
		self.ends.iter().map(move |&end| {
			let list = &lists[start..end as usize];
			start = end as usize;
			list
		})
	}

	/// Bytes its arrays hold allocated.
	const fn bytes(&self) -> usize {
		size_of::<[f32; 4]>() * self.tile_edges.capacity()
			+ size_of::<u32>() * (self.lists.capacity() + self.ends.capacity())
			+ size_of::<[f32; 3]>() * self.references.capacity()
			+ size_of::<[u32; 2]>() * self.splits.capacity()
	}
}

/// Bins of the paths a canvas drew lately (see [`TileCache::begin`]), by
/// flattened edges (their allocation, kept alive with the entry), the linear
/// part of the transform, the scale and where the grid lands relative to the
/// translation: its corner and its columns and rows (see `grid`), all a
/// fresh [`Tiles::bin`] depends on, so reused bins are exactly the ones it
/// would build. A path drawn again, moved by scrolling say, lands the same
/// whenever the translation is a multiple of the `f32` spacing at the grid
/// corner (any half-px aligned translation, or any within the corner's
/// power-of-two range), barring rounding ties, and the support rect clips no
/// side differently; other draws prepare again. Each placement keeps bins of
/// its own, so a path drawn at several places in one plan (an icon down a
/// list) reuses every one of them in the next plan. Entries unused for
/// [`KEEP_PLANS`] plans go, or for two once the cache passes [`KEEP_GRIDS`] or
/// [`KEEP_BYTES`]; placements past [`CACHED_GRIDS`] or [`CACHED_BYTES`]
/// are binned into scratch, uncached.
#[derive(Debug, Default)]
pub struct TileCache {
	/// Scratch preparing the paths that miss.
	tiles:   Tiles,
	/// Local bounds of the paths drawn, by what they depend on.
	extents: FxHashMap<Key, Extent>,
	/// Bins of the placements drawn.
	cached:  FxHashMap<Placed, Cached>,
	/// Bins of a path prepared while the cache is full.
	scratch: Grid,
	/// Evicted grids kept for their allocations.
	spare:   Vec<Grid>,
	/// Bytes the cached grids hold.
	bytes:   usize,
	/// Plans begun.
	frame:   u64,
}

/// What a path's bins depend on besides where its grid lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
	/// Address of the flattened edges.
	edges:  usize,
	/// Bits of the transform's linear part.
	linear: [u32; 4],
	/// Bits of the device scale.
	scale:  u32,
}

/// A drawn path's local bounds.
#[derive(Debug)]
struct Extent {
	/// Keeps the edges whose address is the key's, so it is not reused
	/// while any entry names it (its placements are never drawn later).
	_edges: Arc<[[f32; 4]]>,
	/// Bounds of the edges under the linear part padded by a device px,
	/// relative to the translation, `[left, top, right, bottom]`; `None`
	/// when there are none or some are not finite.
	padded: Option<[f64; 4]>,
	/// Plan that last drew it.
	used:   u64,
}

/// Where a path's grid lands relative to the translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Placed {
	path:   Key,
	/// Bits of the grid corner relative to the translation.
	origin: [u64; 2],
	width:  usize,
	height: usize,
}

/// A cached placement's bins.
#[derive(Debug)]
struct Cached {
	/// Plan that last drew it.
	used: u64,
	grid: Grid,
}

impl TileCache {
	/// Starts a plan: forgets the paths and placements not drawn in the
	/// last [`KEEP_PLANS`] plans, or the last two once past the budget.
	pub fn begin(&mut self) {
		self.frame += 1;
		let frame = self.frame;
		let within = self.cached.len() <= KEEP_GRIDS
			&& self.extents.len() <= KEEP_GRIDS
			&& self.bytes <= KEEP_BYTES;
		let horizon = if within { KEEP_PLANS } else { 2 };
		for (_, cached) in self.cached.extract_if(|_, c| frame - c.used > horizon) {
			self.bytes -= cached.grid.bytes();
			if self.spare.len() < SPARE_GRIDS && cached.grid.bytes() <= SPARE_BYTES {
				self.spare.push(cached.grid);
			}
		}
		self.extents.retain(|_, e| frame - e.used <= horizon);
	}

	/// The target bounds and bins of `edges` under `transform`, as
	/// [`Tiles::bin`] builds them; `None` when nothing shows. Reuses the
	/// bins of an earlier draw landing the same.
	pub fn prepare(
		&mut self,
		edges: &Arc<[[f32; 4]]>,
		transform: Affine2,
		visible: Rect,
		scale: f32,
	) -> Option<(Rect, &Grid)> {
		// Empty edges (a fresh allocation per call) bin to nothing.
		if edges.is_empty() {
			return None;
		}
		let path = Key {
			edges:  Arc::as_ptr(edges).cast::<()>().addr(),
			linear: transform.matrix2.to_cols_array().map(f32::to_bits),
			scale:  scale.to_bits(),
		};
		let frame = self.frame;
		// Whether `tiles.edges` holds this path's edges under `linear`.
		let mut local = false;
		let extent = match self.extents.entry(path) {
			hash_map::Entry::Occupied(slot) => {
				let known = slot.into_mut();
				known.used = frame;
				known.padded
			},
			hash_map::Entry::Vacant(slot) => {
				local = true;
				let padded = self.tiles.local(edges, transform.matrix2, scale);
				slot
					.insert(Extent { _edges: edges.clone(), padded, used: frame })
					.padded
			},
		}?;
		let t = transform.translation.as_dvec2();
		let bounds = place(extent, t, visible);
		if bounds.is_empty() {
			return None;
		}
		let (origin, width, height) = grid(bounds, t, scale);
		let placed = Placed { path, origin: origin.map(f64::to_bits), width, height };
		let full = self.cached.len() >= CACHED_GRIDS || self.bytes >= CACHED_BYTES;
		match self.cached.entry(placed) {
			hash_map::Entry::Occupied(slot) => {
				let cached = slot.into_mut();
				cached.used = frame;
				Some((bounds, &cached.grid))
			},
			hash_map::Entry::Vacant(slot) => {
				if !local {
					// Some: the same edges gave `extent` before.
					self.tiles.local(edges, transform.matrix2, scale);
				}
				self.tiles.bin(origin, width, height, scale);
				let out = if full {
					&mut self.scratch
				} else {
					let grid = self.spare.pop().unwrap_or_default();
					&mut slot.insert(Cached { used: frame, grid }).grid
				};
				self.tiles.store(out);
				if !full {
					self.bytes += out.bytes();
				}
				Some((bounds, &*out))
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_contours_close_independently_and_curves_refine() {
		let mut b = PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.quad_to(5.0, 10.0, 10.0, 0.0);
		b.move_to(20.0, 0.0);
		b.line_to(25.0, 5.0);
		b.line_to(30.0, 0.0);
		let p = b.finish().unwrap();
		let coarse = p.edges(1.0, None);
		let fine = p.edges(64.0, None);
		assert!(fine.len() > coarse.len());
		assert!(fine.contains(&[10.0, 0.0, 0.0, 0.0]));
		assert!(fine.contains(&[30.0, 0.0, 20.0, 0.0]));
		assert!(!fine.contains(&[10.0, 0.0, 20.0, 0.0]));
	}

	/// Winding at `p` from a horizontal ray to the right across every edge.
	fn exact_winding(tiles: &Tiles, p: Vec2) -> i32 {
		let mut winding = 0;
		let py = f64::from(p.y);
		for e in &tiles.edges {
			if (e[1] <= py && py < e[3]) || (e[3] <= py && py < e[1]) {
				let at = e[0] + (py - e[1]) / (e[3] - e[1]) * (e[2] - e[0]);
				if at > f64::from(p.x) {
					winding += if e[3] > e[1] { 1 } else { -1 };
				}
			}
		}
		winding
	}

	/// Winding at `p` as `path_cov` finds it: its bin's reference winding
	/// plus the crossings of the bin's edges from the reference to `p`.
	fn bin_winding(tiles: &Tiles, p: Vec2) -> i32 {
		let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
		let (cell, local) = tiles.leaf(p);
		let reference = tiles.references[cell];
		let r = Vec2::new(reference[0], reference[1]);
		let ray = local - r;
		let mut winding = reference[2] as i32;
		for &index in &tiles.bins[cell] {
			let e = tiles.tile_edges[index as usize];
			let a = Vec2::new(e[0], e[1]) - r;
			let b = Vec2::new(e[2], e[3]) - r;
			let na = cross(ray, a);
			let nb = cross(ray, b);
			if (na <= 0.0 && nb > 0.0) || (nb <= 0.0 && na > 0.0) {
				let t = cross(a, b - a) / (nb - na);
				if t > 0.0 && t <= 1.0 {
					winding += if nb > na { -1 } else { 1 };
				}
			}
		}
		winding
	}

	#[test]
	fn tile_reference_winding_matches_full_self_intersecting_contours() {
		let mut b = PathBuilder::new();
		b.move_to(-40.0, -40.0);
		b.line_to(100.0, 100.0);
		b.line_to(-40.0, 100.0);
		b.line_to(100.0, -40.0);
		b.close();
		b.push_rect(Rect::new(-100.0, -100.0, 300.0, 300.0));
		let p = b.finish().unwrap();
		let edges = p.edges(1.0, None);
		let tiles =
			Tiles::new(&edges, Affine2::IDENTITY, Rect::new(0.0, 0.0, 96.0, 96.0), 1.0).unwrap();
		for y in 0..24 {
			for x in 0..24 {
				let p = Vec2::new(x as f32 * 4.0 + 0.3, y as f32 * 4.0 + 0.7);
				assert_eq!(bin_winding(&tiles, p), exact_winding(&tiles, p), "point {p:?}");
			}
		}
	}

	#[test]
	fn crowded_bins_split_within_the_edge_cap_and_keep_their_winding() {
		// 200 wedges meeting at (64, 64): 400 edges through one point.
		let mut b = PathBuilder::new();
		let wedges = 200;
		for i in 0..wedges {
			let angle = |k: f32| (i as f32 + k) * std::f32::consts::TAU / wedges as f32;
			b.move_to(64.0, 64.0);
			b.line_to(64.0 + 60.0 * angle(0.0).cos(), 64.0 + 60.0 * angle(0.0).sin());
			b.line_to(64.0 + 60.0 * angle(0.5).cos(), 64.0 + 60.0 * angle(0.5).sin());
			b.close();
		}
		let p = b.finish().unwrap();
		let edges = p.edges(1.0, None);
		let tiles =
			Tiles::new(&edges, Affine2::IDENTITY, Rect::new(0.0, 0.0, 128.0, 128.0), 1.0).unwrap();
		let fullest = tiles.bins[..tiles.count]
			.iter()
			.map(Vec::len)
			.max()
			.unwrap();
		assert!(fullest <= MAX_BIN_EDGES as usize, "{fullest} edges in one bin");
		assert!(tiles.splits.iter().any(|s| s[0] == 8), "the center bins split to 4 px");
		let mut checked = 0;
		for y in 0..128 {
			for x in 0..128 {
				let p = Vec2::new(x as f32 + 0.3, y as f32 + 0.7);
				// Within a few px of the center, sub-bins over the cap drop
				// their farthest edges; past the bounds, the shader draws
				// nothing.
				let b = tiles.bounds;
				if p.distance(Vec2::splat(64.0)) < 10.0
					|| p.x < b.x
					|| p.y < b.y
					|| p.x >= b.right()
					|| p.y >= b.bottom()
				{
					continue;
				}
				assert_eq!(bin_winding(&tiles, p), exact_winding(&tiles, p), "point {p:?}");
				checked += 1;
			}
		}
		assert!(checked > 14000, "{checked} points");
	}

	#[test]
	fn crowded_sub_bins_split_again_and_keep_their_winding() {
		// Text a few px tall: a 0.4 px square every px, 144 edges within
		// reach of each 4 px sub-bin, few enough for a 1/2 px one.
		let mut b = PathBuilder::new();
		for y in 0..32 {
			for x in 0..32 {
				b.push_rect(Rect::new(32.3 + x as f32, 32.3 + y as f32, 0.4, 0.4));
			}
		}
		let p = b.finish().unwrap();
		let edges = p.edges(1.0, None);
		let tiles =
			Tiles::new(&edges, Affine2::IDENTITY, Rect::new(0.0, 0.0, 128.0, 128.0), 1.0).unwrap();
		let leaves = (0..tiles.count).filter(|&i| tiles.splits[i][0] == 0);
		let fullest = leaves.map(|i| tiles.bins[i].len()).max().unwrap();
		assert!(fullest <= MAX_BIN_EDGES as usize, "{fullest} edges in one bin");
		for y in 0..66 {
			for x in 0..66 {
				let p = Vec2::new(31.56 + x as f32 * 0.5, 31.61 + y as f32 * 0.5);
				assert_eq!(bin_winding(&tiles, p), exact_winding(&tiles, p), "point {p:?}");
			}
		}
	}

	#[test]
	fn moved_paths_reuse_bins_identical_to_fresh_ones() {
		let mut b = PathBuilder::new();
		b.move_to(-30.0, -30.0);
		b.line_to(60.0, 70.0);
		b.line_to(-30.0, 70.0);
		b.line_to(60.0, -30.0);
		b.close();
		b.push_circle(15.0, 20.0, 25.0);
		let p = b.finish().unwrap();
		let linear = Mat2::from_scale_angle(Vec2::new(1.5, 0.75), 0.3);
		let at = |x: f32, y: f32| Affine2::from_mat2_translation(linear, Vec2::new(x, y));
		let scale = 2.0;
		let edges = p.edges(scale * stretch(at(0.0, 0.0)), None);
		let visible = Rect::new(0.0, 0.0, 1000.0, 1000.0);
		let mut cache = TileCache::default();
		cache.begin();
		assert!(
			cache
				.prepare(&edges, at(300.25, 380.5), visible, scale)
				.is_some()
		);
		cache.tiles.edges.clear();
		// Moved by (7, -25) device px; the grid corners keep their
		// power-of-two ranges.
		let moved = at(303.75, 368.0);
		let (bounds, grid) = cache.prepare(&edges, moved, visible, scale).unwrap();
		let fresh = Tiles::new(&edges, moved, visible, scale).unwrap();
		let mut expected = Grid::default();
		fresh.store(&mut expected);
		assert_eq!(bounds, fresh.bounds);
		assert_eq!(*grid, expected);
		assert!(cache.tiles.edges.is_empty(), "the moved path is not prepared again");
	}

	#[test]
	fn a_path_drawn_at_several_places_reuses_the_bins_of_each() {
		let mut b = PathBuilder::new();
		b.move_to(0.3, 0.3);
		b.line_to(12.7, 0.3);
		b.line_to(6.1, 13.9);
		b.close();
		let p = b.finish().unwrap();
		let at = |x: f32, y: f32| Affine2::from_translation(Vec2::new(x, y));
		let edges = p.edges(1.0, None);
		let visible = Rect::new(0.0, 0.0, 1000.0, 1000.0);
		// Grid corners whose f32 rounding differs: two placements.
		let places = [at(100.3, 40.7), at(613.1, 811.9)];
		let mut cache = TileCache::default();
		cache.begin();
		for &place in &places {
			assert!(cache.prepare(&edges, place, visible, 1.0).is_some());
		}
		assert_eq!(cache.cached.len(), 2);
		cache.begin();
		cache.tiles.edges.clear();
		for &place in &places {
			let (bounds, grid) = cache.prepare(&edges, place, visible, 1.0).unwrap();
			let fresh = Tiles::new(&edges, place, visible, 1.0).unwrap();
			let mut expected = Grid::default();
			fresh.store(&mut expected);
			assert_eq!(bounds, fresh.bounds);
			assert_eq!(*grid, expected);
		}
		assert!(cache.tiles.edges.is_empty(), "neither placement is prepared again");
	}

	fn triangle(x: f32) -> PathBuilder {
		let mut b = PathBuilder::new();
		b.move_to(x, 0.3);
		b.line_to(x + 12.4, 0.3);
		b.line_to(x + 5.8, 13.9);
		b.close();
		b
	}

	#[test]
	fn a_placement_unused_for_many_plans_is_kept_within_the_budget() {
		let p = triangle(0.3).finish().unwrap();
		let other = triangle(2.0).finish().unwrap();
		let at = |x: f32, y: f32| Affine2::from_translation(Vec2::new(x, y));
		let edges = p.edges(1.0, None);
		let other_edges = other.edges(1.0, None);
		let visible = Rect::new(0.0, 0.0, 1000.0, 1000.0);
		let place = at(100.3, 40.7);
		let mut cache = TileCache::default();
		cache.begin();
		assert!(cache.prepare(&edges, place, visible, 1.0).is_some());
		for _ in 0..100 {
			cache.begin();
			assert!(
				cache
					.prepare(&other_edges, at(7.0, 9.0), visible, 1.0)
					.is_some()
			);
		}
		cache.begin();
		cache.tiles.edges.clear();
		let (bounds, grid) = cache.prepare(&edges, place, visible, 1.0).unwrap();
		let fresh = Tiles::new(&edges, place, visible, 1.0).unwrap();
		let mut expected = Grid::default();
		fresh.store(&mut expected);
		assert_eq!(bounds, fresh.bounds);
		assert_eq!(*grid, expected);
		assert!(cache.tiles.edges.is_empty(), "the placement is not prepared again");
	}

	#[test]
	fn past_the_budget_only_the_last_two_plans_are_kept() {
		let p = triangle(0.3).finish().unwrap();
		let many = triangle(1.0).finish().unwrap();
		let edges = p.edges(1.0, None);
		let many_edges = many.edges(1.0, None);
		let visible = Rect::new(0.0, 0.0, 1000.0, 1000.0);
		let place = Affine2::from_translation(Vec2::new(100.3, 40.7));
		let mut cache = TileCache::default();
		cache.begin();
		assert!(cache.prepare(&edges, place, visible, 1.0).is_some());
		cache.begin();
		for i in 0..=KEEP_GRIDS {
			let turn = Affine2::from_angle_translation(i as f32 * 1e-3, Vec2::new(500.0, 500.0));
			assert!(cache.prepare(&many_edges, turn, visible, 1.0).is_some());
		}
		cache.begin();
		cache.begin();
		cache.tiles.edges.clear();
		assert!(cache.prepare(&edges, place, visible, 1.0).is_some());
		assert!(!cache.tiles.edges.is_empty(), "prepared again");
	}

	#[test]
	fn reflected_shear_uses_maximum_stretch() {
		let t = Affine2::from_cols(Vec2::new(-3.0, 0.0), Vec2::new(4.0, 1.0), Vec2::ZERO);
		assert!(stretch(t) > 5.0);
	}

	#[test]
	fn stroke_dashes_and_caps_are_geometry_not_images() {
		let mut b = PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.line_to(20.0, 0.0);
		let p = b.finish().unwrap();
		let stroke = StrokeStyle {
			width: 2.0,
			cap: LineCap::Square,
			dash: Some((Arc::from([4.0, 4.0]), 0.0)),
			..StrokeStyle::default()
		};
		let edges = p.edges(1.0, Some(&stroke.to_skia()));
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

	#[test]
	fn a_trimmed_path_traces_contours_in_order_from_their_starts() {
		let mut b = PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.line_to(10.0, 0.0);
		b.move_to(0.0, 5.0);
		b.line_to(10.0, 5.0);
		// A closed 10-unit square: 60 units in all.
		b.move_to(20.0, 0.0);
		b.line_to(30.0, 0.0);
		b.line_to(30.0, 10.0);
		b.line_to(20.0, 10.0);
		b.close();
		let p = b.finish().unwrap();
		let last = |fraction: f32| pieces(&p.trimmed(fraction).unwrap().0.path).last().unwrap();
		assert!(p.trimmed(0.0).is_none());
		assert!(
			matches!(last(0.25), Piece::Line(_, end, false) if end == Vec2::new(5.0, 5.0)),
			"the first contour whole, half the second"
		);
		assert!(
			matches!(last(0.9), Piece::Line(_, end, false) if end.distance(Vec2::new(20.0, 6.0)) < 1e-4),
			"partway along the closing side"
		);
		assert!(matches!(last(1.0), Piece::Line(_, _, true)), "closed once whole");

		// A straight cubic: half its length is its middle.
		let mut b = PathBuilder::new();
		b.move_to(0.0, 0.0);
		b.cubic_to(2.0, 0.0, 9.0, 0.0, 10.0, 0.0);
		let p = b.finish().unwrap();
		let end = pieces(&p.trimmed(0.5).unwrap().0.path)
			.last()
			.unwrap()
			.end();
		assert!(end.distance(Vec2::new(5.0, 0.0)) < 0.1, "{end}");
	}
}
