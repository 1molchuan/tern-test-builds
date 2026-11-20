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
use stencil_hash::HashMap;
use tiny_skia::{PathSegment, Stroke};

use crate::{
	Rect,
	damage::Feed,
	gpu::{self, BufferDesc, BufferUses},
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
		let mut hash = stencil_hash::hasher();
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
	/// Target bounds of what the bins draw.
	#[cfg(test)]
	pub bounds:     Rect,
	/// Target corner of the grid.
	#[cfg(test)]
	pub corner:     [f32; 2],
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
	/// References of the sub-bins of the bin being split.
	anchors:        Vec<Anchor>,
	/// Candidates of two neighboring sub-bins, each once (indices into
	/// `edges`).
	near:           Vec<u32>,
	/// By index into `edges`: listed in `near` already. All false between
	/// uses.
	listed:         Vec<bool>,
}

/// A sub-bin's reference while its bin splits ([`Tiles::split`]).
#[derive(Clone, Copy, Debug)]
struct Anchor {
	/// The reference point.
	at:      DVec2,
	/// Winding change from the split bin's reference to it.
	crossed: i32,
	/// Farther from every edge than the shader's f32 test can mistake.
	clear:   bool,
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

/// The tiles of an outline's own grid that `bounds` (its target bounds
/// under translation `t`) meets: the corner of the first relative to the
/// translation, and their columns and rows. The grid starts at the corner
/// of the outline's padded local `extent`, wherever the translation puts
/// it, so the same tiles hold the same edges however the outline is moved,
/// and its bins are reused at any translation. The shader's grid corner
/// ([`grid_corner`]) is that corner as an `f32`: what it draws lies within half
/// an `f32` step of the bins, far inside the device px each bin's edges
/// reach past it.
fn lattice(extent: [f64; 4], bounds: Rect, t: DVec2, scale: f32) -> ([f64; 2], usize, usize) {
	let size = f64::from(TILE_PX / scale);
	// The first tile and the tile count between two offsets from the grid's
	// corner.
	let span = |from: f64, to: f64| {
		let first = (from / size).floor().max(0.0);
		let end = (to / size).ceil().max(first + 1.0);
		(first, (end - first) as usize)
	};
	let left = t.x + extent[0];
	let top = t.y + extent[1];
	let (x, width) = span(f64::from(bounds.x) - left, f64::from(bounds.right()) - left);
	let (y, height) = span(f64::from(bounds.y) - top, f64::from(bounds.bottom()) - top);
	([extent[0] + x * size, extent[1] + y * size], width, height)
}

/// The target corner the shader reads for a grid whose corner relative to
/// translation `t` is `origin`.
fn grid_corner(origin: [f64; 2], t: DVec2) -> [f32; 2] {
	[(t.x + origin[0]) as f32, (t.y + origin[1]) as f32]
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
		let (origin, width, height) = lattice(extent, bounds, t, scale);
		tiles.bin(origin, width, height, scale);
		tiles.bounds = bounds;
		tiles.corner = grid_corner(origin, t);
		Some(tiles)
	}

	/// Bins the edges [`Self::local`] filled last into the `width` by
	/// `height` grid with corner `origin` relative to the translation (what
	/// [`lattice`] returns for the target bounds). Reuses renderer-owned
	/// scratch, including each bin's edge allocation, across differently sized
	/// paths and successive frames. The bins are a function of the edges,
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

	/// Appends the bins in use to `out` as the data rows `path_cov` reads,
	/// and returns the row of the block its edge lists start at. Two header
	/// rows: `[0, 0, bin size, columns]`, `[rows, 0, 0, 0]` ([`head`] fills
	/// in where the grid lands and how it fills); two record rows per bin;
	/// the tile-local edges; then the edge lists, four indices per row (an
	/// unused tail is zero). A bin's records are `[edge list, count,
	/// reference.xy]`, `[winding, 0, 0, 0]`, or for a bin split into `k`x`k`
	/// sub-bins (whose records follow the grid's, and may split again),
	/// `[first sub-bin record, 0, 0, 0]`, `[0, k, 0, 0]`. Interior bins carry
	/// only a winding number, and no list holds more than [`MAX_BIN_EDGES`]
	/// edges. Rows are named by their index in `out` ([`relocate`] moves a
	/// block).
	fn encode(&self, out: &mut Vec<[f32; 4]>) -> usize {
		self.encode_at(out, 0)
	}

	/// `offset` fixes the destination row of scratch row zero at encoding
	/// time, so rows uploaded to the persistent store are never relocated.
	fn encode_at(&self, out: &mut Vec<[f32; 4]>, offset: usize) -> usize {
		let base = out.len();
		out.push([0.0, 0.0, self.size, self.width as f32]);
		out.push([self.height as f32, 0.0, 0.0, 0.0]);
		let records = out.len();
		out.resize(records + self.count * 2, [0.0; 4]);
		let edge_base = (out.len() + offset) as u32;
		out.extend_from_slice(&self.tile_edges);
		let lists = out.len() - base;
		let bins = self.bins[..self.count].iter().zip(&self.references);
		for (i, (bin, reference)) in bins.enumerate() {
			let [factor, first] = self.splits[i];
			if factor > 0 {
				out[records + 2 * i] = [(offset + records + 2 * first as usize) as f32, 0.0, 0.0, 0.0];
				out[records + 2 * i + 1] = [0.0, factor as f32, 0.0, 0.0];
				continue;
			}
			let indices = out.len() + offset;
			// Four indices per row; endpoints are clipped and tile-relative.
			for chunk in bin.chunks(4) {
				let mut row = [0.0; 4];
				for (dst, &src) in row.iter_mut().zip(chunk) {
					*dst = (edge_base + src) as f32;
				}
				out.push(row);
			}
			out[records + 2 * i] = [indices as f32, bin.len() as f32, reference[0], reference[1]];
			out[records + 2 * i + 1] = [reference[2], 0.0, 0.0, 0.0];
		}
		lists
	}

	/// Splits `crowded` into the coarsest grid of 2x2, 4x4 or 8x8 sub-bins
	/// holding at most [`MAX_BIN_EDGES`] edges each, appended after the bins
	/// in use. Each sub-bin's reference winding is the parent's plus the
	/// crossings on the way from the parent's reference: counted from the
	/// reference of the sub-bin before or above it across the candidates of
	/// the two (all a segment inside them can cross) when both references
	/// lie clear of every edge, else across every edge of the parent. Either
	/// way it is the winding at the reference. An 8x8 sub-bin still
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
		let corner_of =
			|j: usize| [origin[0] + (j % factor) as f64 * sub, origin[1] + (j / factor) as f64 * sub];
		if self.listed.len() < self.edges.len() {
			self.listed.resize(self.edges.len(), false);
		}
		// References first, while every sub-bin's candidates are whole.
		self.anchors.clear();
		for j in 0..factor * factor {
			let corner = corner_of(j);
			let at = |local: Vec2| {
				DVec2::new(corner[0] + f64::from(local.x), corner[1] + f64::from(local.y))
			};
			// Keep the reference off every edge, where the shader's f32 test
			// could put it on the other side. Only the sub-bin's candidates
			// come that near: every other edge stays `pad` away from it.
			let mut local = Vec2::new(0.381966 * size, 0.618034 * size);
			let mut clear = false;
			for _ in 0..16 {
				clear = self.parts[j]
					.iter()
					.all(|&i| seg_dist(at(local), self.edges[i as usize]) > sub * 1e-4);
				if clear {
					break;
				}
				local.x += 0.01 * size;
			}
			let to = at(local);
			let mut link = None;
			if clear {
				if j % factor > 0 && self.anchors[j - 1].clear {
					link = Some(j - 1);
				} else if j >= factor && self.anchors[j - factor].clear {
					link = Some(j - factor);
				}
			}
			let crossed = match link {
				Some(k) => {
					self.near.clear();
					self.near.extend_from_slice(&self.parts[k]);
					for &i in &self.parts[k] {
						self.listed[i as usize] = true;
					}
					let listed = &self.listed;
					self.near.extend(
						self.parts[j]
							.iter()
							.copied()
							.filter(|&i| !listed[i as usize]),
					);
					for &i in &self.parts[k] {
						self.listed[i as usize] = false;
					}
					let neighbor = self.anchors[k];
					neighbor.crossed + trace(&self.edges, &self.near, neighbor.at, to)
				},
				None => trace(&self.edges, &self.parent, from, to),
			};
			self.anchors.push(Anchor { at: to, crossed, clear });
			self.references[first + j] = [local.x, local.y, winding + crossed as f32];
		}
		for j in 0..factor * factor {
			let corner = corner_of(j);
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
				let reference = self.anchors[j].at;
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
		let rel = p - Vec2::from(self.corner);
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

/// Path placements a canvas keeps rows for at most.
const CACHED_GRIDS: usize = 4096;
/// Bytes of cached rows past which no new placement is cached.
const CACHED_BYTES: usize = 8 << 20;
/// Plans a placement stays cached unused while the cache is within
/// [`KEEP_GRIDS`] and [`KEEP_BYTES`]: an animation cycling through a few
/// transforms (a breathing pet) finds its rows again; past them only the
/// latest plans' that fit stay ([`TileCache::horizon`]).
const KEEP_PLANS: u64 = 256;
/// Placements (and outlines) past which those drawn longest ago go.
const KEEP_GRIDS: usize = 3072;
/// Bytes of cached rows past which those drawn longest ago go.
const KEEP_BYTES: usize = 2 << 20;
const _: () = assert!(KEEP_GRIDS < CACHED_GRIDS && KEEP_BYTES < CACHED_BYTES);
/// Plans between two sweeps for what [`KEEP_PLANS`] plans left unused,
/// while the cache is within [`KEEP_GRIDS`] and [`KEEP_BYTES`].
const SWEEP_PLANS: u64 = 16;
/// Evicted row buffers kept for their allocations.
const SPARE_GRIDS: usize = 32;
/// Largest evicted row buffer kept for its allocation.
const SPARE_BYTES: usize = 64 << 10;
/// Strokes a canvas tells apart at a time ([`TileCache::stroke_token`]).
const STROKES: usize = 64;
/// Data rows an `f32` names exactly: a block ending within them holds its
/// row indices as the integers they are.
const EXACT_ROWS: usize = 1 << 24;

/// Moves the row indices of a block [`Tiles::encode`] wrote (`bins` bins,
/// edge lists from row `lists`) from a block starting at data row `from` to
/// one starting at `to`. The indices must be exact (the block ends within
/// [`EXACT_ROWS`] at `from`): each becomes what `encode` casts at `to`.
fn relocate(rows: &mut [[f32; 4]], bins: usize, lists: usize, from: usize, to: usize) {
	let moved = |index: f32| (index as usize - from + to) as f32;
	let (records, _) = rows[2..2 + 2 * bins].as_chunks_mut::<2>();
	for [record, _] in records {
		record[0] = moved(record[0]);
	}
	// A list row's unused tail is zero; no row index of a block is.
	for index in rows[lists..].as_flattened_mut() {
		if *index != 0.0 {
			*index = moved(*index);
		}
	}
}

/// Completes the header rows of a block [`Tiles::encode`] wrote: the grid's
/// target `corner` and how its winding fills.
fn head(rows: &mut [[f32; 4]], corner: [f32; 2], rule: FillRule, antialias: bool) {
	let flag = |on: bool| f32::from(u8::from(on));
	rows[0][0] = corner[0];
	rows[0][1] = corner[1];
	rows[1][1] = flag(rule == FillRule::EvenOdd);
	rows[1][2] = flag(antialias);
}

/// Rows of the paths a canvas drew lately (see [`TileCache::begin`]): a
/// path drawn again costs two lookups and one copy of its rows. An outline
/// is known by its path's curves (compared, so an equal path built again
/// is the same outline), its stroke (by value), the linear part of the
/// transform and the scale: all its flattened edges and their bounds depend
/// on. A placement adds which tiles of the outline's own grid are drawn
/// ([`lattice`]): their corner relative to the translation and their
/// columns and rows, all a fresh [`Tiles::bin`] depends on besides, so
/// reused rows are exactly the ones it would encode; nothing else can
/// invalidate an entry. The grid moves with the translation, so a path
/// drawn again anywhere (the same icon down a list, a shape moved by a
/// fraction of a px every frame) is the same placement while the support
/// rect shows the same tiles of it; a path scrolled across the rect's edge
/// prepares again once per tile that comes into view. Entries unused for
/// [`KEEP_PLANS`] plans
/// go, and past [`KEEP_GRIDS`] or [`KEEP_BYTES`] those drawn longest ago
/// ([`TileCache::horizon`]); placements past [`CACHED_GRIDS`] or
/// [`CACHED_BYTES`] are binned straight into the data, uncached.
#[derive(Debug, Default)]
pub struct TileCache {
	/// Scratch preparing the paths that miss.
	tiles:   Tiles,
	/// Strokes drawn lately ([`Self::stroke_token`]).
	strokes: Vec<Stroked>,
	/// The outlines drawn, by what they depend on.
	shapes:  HashMap<Shape, Outline>,
	/// Rows of the placements drawn.
	cached:  HashMap<Placed, Cached>,
	/// Evicted row buffers kept for their allocations.
	spare:   Vec<Vec<[f32; 4]>>,
	/// Bytes the cached placements hold.
	bytes:   usize,
	/// Plans begun.
	frame:   u64,
	/// Stroke tokens and outline ids handed out, each once.
	issued:  u64,
}

/// A stroke drawn lately and the token its outlines are keyed by.
#[derive(Debug)]
struct Stroked {
	stroke: Stroke,
	token:  u64,
	/// Plan that last drew with it.
	used:   u64,
}

/// What an outline's flattened edges and their bounds depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Shape {
	/// Hash of the path's curves; the outline holds the path, which every
	/// hit compares.
	curves: u64,
	/// Token of the stroke ([`TileCache::stroke_token`]), 0 for a fill.
	stroke: u64,
	/// Bits of the transform's linear part.
	linear: [u32; 4],
	/// Bits of the device scale.
	scale:  u32,
}

/// A path filled or stroked under one linear part at one scale.
#[derive(Debug)]
struct Outline {
	/// Names it in [`Placed`].
	id:     u64,
	/// The path whose curves these are (the last one drawn, of equal ones).
	path:   Path,
	/// Its flattened edges ([`Path::edges`]).
	edges:  Arc<[[f32; 4]]>,
	/// Bounds of the edges under the linear part padded by a device px,
	/// relative to the translation, `[left, top, right, bottom]`; `None`
	/// when there are none or some are not finite.
	padded: Option<[f64; 4]>,
	/// Plan that last drew it.
	used:   u64,
}

impl Outline {
	/// Flattens `path` (stroked with `stroke`) for `transform`'s linear part
	/// at `scale`, leaving the edges under that part in `tiles`; `None`
	/// when the linear part is not finite and invertible.
	fn new(
		tiles: &mut Tiles,
		issued: &mut u64,
		path: &Path,
		stroke: Option<&Stroke>,
		transform: Affine2,
		scale: f32,
	) -> Option<Self> {
		let stretch = stretch(transform);
		if !stretch.is_finite()
			|| stretch <= 0.0
			|| !transform.is_finite()
			|| transform.matrix2.determinant() == 0.0
		{
			return None;
		}
		let edges = path.edges(scale * stretch, stroke);
		let padded = tiles.local(&edges, transform.matrix2, scale);
		*issued += 1;
		Some(Self { id: *issued, path: path.clone(), edges, padded, used: 0 })
	}
}

/// Where an outline's grid lands relative to the translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Placed {
	/// The outline's id.
	outline: u64,
	/// Bits of the grid corner relative to the translation.
	origin:  [u64; 2],
	width:   usize,
	height:  usize,
}

/// A cached placement's rows ([`Tiles::encode`]; [`head`] completes a copy).
#[derive(Debug)]
struct Cached {
	/// Plan that last drew it.
	used:  u64,
	/// Data row the block's row indices take it to start at; it ends within
	/// [`EXACT_ROWS`] there.
	at:    usize,
	/// Its bins.
	bins:  usize,
	/// Row of the block its edge lists start at.
	lists: usize,
	rows:  Vec<[f32; 4]>,
}

impl Cached {
	/// Bytes it holds allocated, its map entry included.
	const fn bytes(&self) -> usize {
		size_of::<[f32; 4]>() * self.rows.capacity() + size_of::<(Placed, Self)>()
	}
}

impl TileCache {
	/// Starts a plan: forgets the outlines and placements not drawn in the
	/// last [`KEEP_PLANS`] plans (looked for every [`SWEEP_PLANS`] plans),
	/// or past the budget those drawn longest ago ([`Self::horizon`]).
	pub fn begin(&mut self) {
		self.frame += 1;
		let frame = self.frame;
		let over = self.cached.len() > KEEP_GRIDS
			|| self.shapes.len() > KEEP_GRIDS
			|| self.bytes > KEEP_BYTES;
		if !over && !frame.is_multiple_of(SWEEP_PLANS) {
			return;
		}
		let horizon = if over { self.horizon() } else { KEEP_PLANS };
		for (_, cached) in self.cached.extract_if(|_, c| frame - c.used > horizon) {
			self.bytes -= cached.bytes();
			if self.spare.len() < SPARE_GRIDS && cached.bytes() <= SPARE_BYTES {
				self.spare.push(cached.rows);
			}
		}
		self.shapes.retain(|_, s| frame - s.used <= horizon);
	}

	/// How many plans back entries stay once the cache is past its budget:
	/// as far as the placements and outlines drawn since fit three quarters
	/// of [`KEEP_GRIDS`] and [`KEEP_BYTES`] (so the next plans' fit too), at
	/// least the last two plans.
	fn horizon(&self) -> u64 {
		// By plans since last drawn: placements, their bytes, outlines.
		let mut drawn = [[0_usize; 3]; KEEP_PLANS as usize + 1];
		let since = |used: u64| (self.frame - used).min(KEEP_PLANS) as usize;
		for cached in self.cached.values() {
			let plan = &mut drawn[since(cached.used)];
			plan[0] += 1;
			plan[1] += cached.bytes();
		}
		for outline in self.shapes.values() {
			drawn[since(outline.used)][2] += 1;
		}
		let budget = [KEEP_GRIDS / 4 * 3, KEEP_BYTES / 4 * 3, KEEP_GRIDS / 4 * 3];
		let mut kept = [0_usize; 3];
		for (age, plan) in drawn.iter().enumerate() {
			for (sum, n) in kept.iter_mut().zip(plan) {
				*sum += n;
			}
			if age > 2 && kept.iter().zip(&budget).any(|(sum, most)| sum > most) {
				return age as u64 - 1;
			}
		}
		KEEP_PLANS
	}

	/// The token of `stroke` (0 for a fill), by value: an equal stroke
	/// restated by another path or recording names the same outlines. Past
	/// [`STROKES`] the one drawn with longest ago gives way; no token is
	/// handed out twice, so none outlives its stroke.
	fn stroke_token(&mut self, stroke: Option<&Stroke>) -> u64 {
		let Some(stroke) = stroke else {
			return 0;
		};
		let frame = self.frame;
		if let Some(known) = self
			.strokes
			.iter_mut()
			.find(|known| known.stroke == *stroke)
		{
			known.used = frame;
			return known.token;
		}
		self.issued += 1;
		let fresh = Stroked { stroke: stroke.clone(), token: self.issued, used: frame };
		if self.strokes.len() < STROKES {
			self.strokes.push(fresh);
		} else if let Some(oldest) = self.strokes.iter_mut().min_by_key(|known| known.used) {
			*oldest = fresh;
		}
		self.issued
	}

	/// Appends to `data` the rows `path_cov` reads for `path`, stroked with
	/// `stroke` or filled by `rule`, under `transform` at `scale` texels per
	/// px, exactly as a fresh [`Tiles::bin`] gives them ([`Tiles::encode`],
	/// [`head`]), and returns the target bounds of its bins and its first
	/// row. `None`, with nothing appended, when nothing shows within
	/// `visible` or the transform is not finite and invertible. A draw
	/// landing like an earlier one copies that one's rows.
	pub fn append(
		&mut self,
		path: &Path,
		rule: FillRule,
		stroke: Option<&Stroke>,
		transform: Affine2,
		visible: Rect,
		scale: f32,
		data: &mut Vec<[f32; 4]>,
	) -> Option<(Rect, u32)> {
		if !transform.translation.is_finite() {
			return None;
		}
		let frame = self.frame;
		let key = Shape {
			curves: path.0.hash,
			stroke: self.stroke_token(stroke),
			linear: transform.matrix2.to_cols_array().map(f32::to_bits),
			scale:  scale.to_bits(),
		};
		// Whether `tiles.edges` holds this outline's edges under `linear`.
		let mut local = false;
		let outline = match self.shapes.entry(key) {
			hash_map::Entry::Occupied(slot) => {
				let known = slot.into_mut();
				if !Arc::ptr_eq(&known.path.0, &path.0) {
					if known.path.0.path == path.0.path {
						// Equal curves built again: its next draws compare by
						// address.
						known.path = path.clone();
					} else {
						// Another path under the same hash takes the slot.
						*known = Outline::new(
							&mut self.tiles,
							&mut self.issued,
							path,
							stroke,
							transform,
							scale,
						)?;
						local = true;
					}
				}
				known.used = frame;
				known
			},
			hash_map::Entry::Vacant(slot) => {
				let fresh =
					Outline::new(&mut self.tiles, &mut self.issued, path, stroke, transform, scale)?;
				local = true;
				let known = slot.insert(fresh);
				known.used = frame;
				known
			},
		};
		let extent = outline.padded?;
		let t = transform.translation.as_dvec2();
		let bounds = place(extent, t, visible);
		if bounds.is_empty() {
			return None;
		}
		let (origin, width, height) = lattice(extent, bounds, t, scale);
		let placed = Placed { outline: outline.id, origin: origin.map(f64::to_bits), width, height };
		let base = data.len();
		let full = self.cached.len() >= CACHED_GRIDS || self.bytes >= CACHED_BYTES;
		match self.cached.entry(placed) {
			hash_map::Entry::Occupied(slot) => {
				let cached = slot.into_mut();
				cached.used = frame;
				// The indices move with the block: in the cache while they
				// stay exact there (the next plan likely draws it at the same
				// row again), else in the copy.
				if cached.at != base && base + cached.rows.len() <= EXACT_ROWS {
					relocate(&mut cached.rows, cached.bins, cached.lists, cached.at, base);
					cached.at = base;
				}
				data.extend_from_slice(&cached.rows);
				if cached.at != base {
					relocate(&mut data[base..], cached.bins, cached.lists, cached.at, base);
				}
			},
			hash_map::Entry::Vacant(slot) => {
				if !local {
					// Some: the same edges gave `extent` before.
					self.tiles.local(&outline.edges, transform.matrix2, scale);
				}
				self.tiles.bin(origin, width, height, scale);
				let lists = self.tiles.encode(data);
				if !full && data.len() <= EXACT_ROWS {
					let mut rows = self.spare.pop().unwrap_or_default();
					rows.clear();
					rows.extend_from_slice(&data[base..]);
					let cached = Cached { used: frame, at: base, bins: self.tiles.count, lists, rows };
					self.bytes += cached.bytes();
					slot.insert(cached);
				}
			},
		}
		head(&mut data[base..], grid_corner(origin, t), rule, path.antialias());
		Some((bounds, base as u32))
	}
}

/// Persistent GPU rows are bounded independently of frame-data buffers.
const STORE_BYTES: u64 = 4 << 20;
const STORE_GRID_BINS: usize = 64;
const STORE_BLOCK_ROWS: usize = 2048;
const STORE_CURVES: usize = 1024;
const STORE_SHAPES: usize = 8192;

/// Storage arrays the fragment stage of a primitive pipeline reads with the
/// store bound: the primitives, the composites, the frame's data rows and
/// the store's rows.
const STORE_FRAGMENT_ARRAYS: u32 = 4;

#[derive(Debug)]
pub(crate) struct PathStore {
	/// The rows, on a device that binds them ([`Self::supported`]): one
	/// unused row where the GPU had no room for them, so the primitive
	/// pipelines' bindings stay whole. Without rows every path is encoded
	/// with the frame that draws it.
	buffer: Option<gpu::Buffer>,
	/// `buffer` holds rows.
	keeps:  bool,
	epoch:  u64,
	/// Next free row. Row zero is reserved to distinguish inline headers.
	next:   usize,
	full:   bool,
	cache:  TileCache,
	shapes: HashMap<Shape, (Path, Option<Stored>)>,
	rows:   Vec<[f32; 4]>,
}

impl PathStore {
	/// Whether `device` binds the store's rows: its fragment stages read
	/// them beside the three per-frame arrays. Where they read only those
	/// (some OpenGL ES 3.1 devices), the primitive pipelines' first group
	/// ends before the rows, their shaders read every path from the frame's
	/// data (`path_inline.wgsl`), and no store keeps any.
	pub(crate) fn supported(device: &gpu::Device) -> bool {
		device.caps().fragment_storage >= STORE_FRAGMENT_ARRAYS
	}

	pub(crate) fn new(device: &gpu::Device) -> Self {
		let (buffer, keeps) = if Self::supported(device) {
			let (buffer, keeps) = Self::allocate(device);
			(Some(buffer), keeps)
		} else {
			(None, false)
		};
		Self {
			buffer,
			keeps,
			epoch: 0,
			next: 1,
			full: false,
			cache: TileCache::default(),
			shapes: HashMap::default(),
			rows: Vec::new(),
		}
	}

	/// A buffer for the rows and whether it holds any: one row, never read,
	/// when the GPU has no room for all of them.
	fn allocate(device: &gpu::Device) -> (gpu::Buffer, bool) {
		let buffer = |size| {
			let desc =
				BufferDesc { label: "stencil persistent path rows", size, uses: BufferUses::STORAGE };
			device.buffer(&desc, None)
		};
		let rows = buffer(STORE_BYTES);
		if rows.is_void() {
			(buffer(size_of::<[f32; 4]>() as u64), false)
		} else {
			(rows, true)
		}
	}

	/// The rows, for the last entry of the primitive pipelines' first group;
	/// `None` on a device whose group has no such entry
	/// ([`Self::supported`]).
	pub(crate) fn binding(&self) -> Option<gpu::Bind<'_>> {
		self
			.buffer
			.as_ref()
			.map(|buffer| gpu::Bind::buffer(buffer, 0, buffer.size()))
	}

	/// Whether paths can be kept: the device binds the rows and the GPU had
	/// room for them. Without it every path is encoded with the frame that
	/// draws it.
	const fn keeps(&self) -> bool {
		self.keeps
	}

	/// An emitted header lives exactly as long as its frame data bind.
	/// Replay either keeps that bind or rejects another store generation.
	pub(crate) const fn epoch(&self) -> u64 {
		self.epoch
	}

	/// Start a fresh store only between frames. An old command buffer or
	/// retained plan can still read its former buffer: no row is overwritten.
	pub(crate) fn begin_frame(&mut self, device: &gpu::Device) {
		if std::mem::take(&mut self.full) {
			// Without room for a new store the old rows stay, and what does
			// not fit them is encoded with its frame until a later one finds
			// room.
			let (buffer, keeps) = Self::allocate(device);
			if keeps || !self.keeps {
				self.buffer = Some(buffer);
				self.keeps = keeps;
				self.shapes.clear();
				self.next = 1;
				self.epoch = self.epoch.wrapping_add(1);
			}
		}
		self.cache.begin();
	}

	fn keep(
		&mut self,
		device: &gpu::Device,
		path: &Path,
		stroke: Option<&Stroke>,
		transform: Affine2,
		scale: f32,
	) -> Option<Stored> {
		if !self.keeps() || path.0.path.verbs().len() > STORE_CURVES {
			return None;
		}
		let key = Shape {
			curves: path.hash(),
			stroke: self.cache.stroke_token(stroke),
			linear: transform.matrix2.to_cols_array().map(f32::to_bits),
			scale:  scale.to_bits(),
		};
		if let Some((known, store)) = self.shapes.get(&key)
			&& (Arc::ptr_eq(&known.0, &path.0) || known.0.path == path.0.path)
		{
			return *store;
		}
		if self.full {
			return None;
		}
		if self.shapes.len() >= STORE_SHAPES {
			// Too many names even when most of them were rejected.
			self.full = true;
			return None;
		}
		let tiles = &mut self.cache.tiles;
		// A store that keeps has its rows' buffer.
		let buffer = self.buffer.as_ref()?;
		let mut build = || {
			let transform = Affine2 { translation: Vec2::ZERO, ..transform };
			let stretch = stretch(transform);
			if !(scale.is_finite() && scale > 0.0 && stretch.is_finite() && stretch > 0.0)
				|| !transform.is_finite()
				|| transform.matrix2.determinant() == 0.0
			{
				return None;
			}
			let edges = path.edges(scale * stretch, stroke);
			let extent = tiles.local(&edges, transform.matrix2, scale)?;
			let step = TILE_PX / scale;
			if !(step.is_finite() && step > 0.0) {
				return None;
			}
			let size = f64::from(step);
			let width = ((extent[2] - extent[0]) / size).ceil().max(1.0) as usize;
			let height = ((extent[3] - extent[1]) / size).ceil().max(1.0) as usize;
			if width.saturating_mul(height) > STORE_GRID_BINS {
				return None;
			}
			tiles.bin([extent[0], extent[1]], width, height, scale);
			if tiles.count * 2 + tiles.tile_edges.len() + 2 > STORE_BLOCK_ROWS {
				return None;
			}
			self.rows.clear();
			tiles.encode_at(&mut self.rows, self.next);
			if self.rows.len() > STORE_BLOCK_ROWS {
				return None;
			}
			let end = self.next + self.rows.len();
			if end * size_of::<[f32; 4]>() > STORE_BYTES as usize {
				self.full = true;
				return None;
			}
			let at = self.next;
			self.next = end;
			device.write_buffer(
				buffer,
				(at * size_of::<[f32; 4]>()) as u64,
				bytemuck::cast_slice(&self.rows),
			);
			Some(Stored { extent, step, width, height, at })
		};
		let store = build();
		if !self.full {
			self.shapes.insert(key, (path.clone(), store));
		}
		store
	}
}

#[derive(Clone, Copy, Debug)]
struct Stored {
	extent: [f64; 4],
	step:   f32,
	width:  usize,
	height: usize,
	at:     usize,
}

impl Stored {
	fn append(
		self,
		path: &Path,
		rule: FillRule,
		transform: Affine2,
		visible: Rect,
		scale: f32,
		data: &mut Vec<[f32; 4]>,
	) -> Option<(Rect, u32)> {
		if !transform.translation.is_finite() {
			return None;
		}
		let t = transform.translation.as_dvec2();
		let bounds = place(self.extent, t, visible);
		if bounds.is_empty() {
			return None;
		}
		let (origin, width, height) = lattice(self.extent, bounds, t, scale);
		// Rebased cropped grids can round their reference points differently.
		// Keep the original inline path unless the old encoder uses this
		// exact grid, including the origin it sends the shader.
		if origin != [self.extent[0], self.extent[1]] || width != self.width || height != self.height
		{
			return None;
		}
		let base = data.len();
		data.push([0.0, 0.0, self.step, width as f32]);
		data.push([height as f32, 0.0, 0.0, self.at as f32]);
		head(&mut data[base..], grid_corner(origin, t), rule, path.antialias());
		Some((bounds, base as u32))
	}
}

/// A command's path/style addresses are pinned by the prepared scene. They
/// only identify a memo entry; the renderer-wide cache uses curve and
/// stroke equality to share between different recordings.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct MemoKey {
	path:   usize,
	stroke: Option<usize>,
	linear: [u32; 4],
	scale:  u32,
}

impl MemoKey {
	fn new(path: &Path, stroke: Option<&Stroke>, t: Affine2, scale: f32) -> Self {
		Self {
			path:   Arc::as_ptr(&path.0).addr(),
			stroke: stroke.map(|stroke| std::ptr::from_ref(stroke).addr()),
			linear: t.matrix2.to_cols_array().map(f32::to_bits),
			scale:  scale.to_bits(),
		}
	}
}

/// A path seen at a surface scale not predictable from the canvas view.
/// The first draw is inline; the next prepass can populate its exact scale.
#[derive(Debug)]
struct Request {
	path:      Path,
	stroke:    Option<Stroke>,
	transform: Affine2,
	scale:     f32,
}

#[derive(Debug, Default)]
pub(crate) struct PathMemo {
	recording: Option<(u64, u32, u64)>,
	shapes:    HashMap<MemoKey, Option<Stored>>,
	pending:   HashMap<MemoKey, Request>,
}

impl PathMemo {
	pub(crate) fn prepare(
		&mut self,
		store: &mut PathStore,
		device: &gpu::Device,
		scene: &crate::Scene,
		scale: f32,
	) {
		use crate::scene::Cmd;

		if !store.keeps() {
			return;
		}
		let key = (scene.stamp(), scale.to_bits(), store.epoch());
		if self.recording != Some(key) {
			self.shapes.clear();
			if self.recording.is_none_or(|(stamp, ..)| stamp != key.0) {
				self.pending.clear();
			}
			self.recording = Some(key);
			for cmd in scene.path_commands() {
				if self.shapes.len() >= STORE_SHAPES {
					break;
				}
				let (path, stroke, transform) = match cmd {
					Cmd::FillPath { path, transform, .. }
					| Cmd::PushPathClip { path, transform, .. } => (path, None, *transform),
					Cmd::StrokePath { path, stroke, transform, .. } => {
						(path, Some(stroke.as_ref()), *transform)
					},
					_ => unreachable!("only path commands are indexed"),
				};
				self
					.shapes
					.entry(MemoKey::new(path, stroke, transform, scale))
					.or_insert_with(|| store.keep(device, path, stroke, transform, scale));
			}
		}
		for (key, request) in self.pending.drain() {
			self.shapes.entry(key).or_insert_with(|| {
				store.keep(
					device,
					&request.path,
					request.stroke.as_ref(),
					request.transform,
					request.scale,
				)
			});
		}
	}

	pub(crate) fn append(
		&mut self,
		path: &Path,
		rule: FillRule,
		stroke: Option<&Stroke>,
		transform: Affine2,
		visible: Rect,
		scale: f32,
		data: &mut Vec<[f32; 4]>,
	) -> Option<(Rect, u32)> {
		self.recording?;
		let key = MemoKey::new(path, stroke, transform, scale);
		match self.shapes.get(&key) {
			Some(stored) => {
				stored.and_then(|stored| stored.append(path, rule, transform, visible, scale, data))
			},
			None => {
				if self.pending.len() < STORE_SHAPES {
					self.pending.entry(key).or_insert_with(|| Request {
						path: path.clone(),
						stroke: stroke.cloned(),
						transform,
						scale,
					});
				}
				None
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stored_path_rows_match_inline_rows_without_relocation() {
		let mut builder = PathBuilder::new();
		builder.push_circle(12.0, 14.0, 10.0);
		let path = builder.finish().unwrap();
		let visible = Rect::new(0.0, 0.0, 96.0, 96.0);
		let transform = Affine2::from_translation(Vec2::splat(4.0));
		let edges = path.edges(2.0, None);
		let tiles = Tiles::new(&edges, transform, visible, 2.0).unwrap();
		let mut scratch = Vec::new();
		const OFFSET: usize = 41;
		tiles.encode_at(&mut scratch, OFFSET);
		let mut inline = vec![[0.0; 4]; OFFSET];
		tiles.encode(&mut inline);
		assert_eq!(scratch, inline[OFFSET..], "same bin and edge indices at the same rows");
	}

	#[test]
	fn renderer_path_store_shares_shapes_and_emits_only_two_draw_rows() {
		let gpu = crate::Gpu::new().unwrap();
		let mut store = PathStore::new(&gpu.device);
		if !store.keeps() {
			return;
		}
		let circle = || {
			let mut builder = PathBuilder::new();
			builder.push_circle(12.0, 14.0, 10.0);
			builder.finish().unwrap()
		};
		let path = circle();
		let first = store
			.keep(&gpu.device, &path, None, Affine2::IDENTITY, 2.0)
			.unwrap();
		let used = store.next;
		let move_by = Affine2::from_translation(Vec2::splat(4.0));
		let second = store
			.keep(&gpu.device, &circle(), None, move_by, 2.0)
			.unwrap();
		assert_eq!((first.at, store.next), (second.at, used), "no upload on the second canvas");
		let visible = Rect::new(0.0, 0.0, 96.0, 96.0);
		let mut data = Vec::new();
		let placement = second
			.append(&path, FillRule::EvenOdd, move_by, visible, 2.0, &mut data)
			.unwrap();
		assert_eq!((placement.1, data.len()), (0, 2));
		assert_eq!(data[1], [second.height as f32, 1.0, 1.0, first.at as f32]);
		data.clear();
		assert!(
			second
				.append(
					&path,
					FillRule::EvenOdd,
					move_by,
					Rect::new(25.0, 25.0, 3.0, 3.0),
					2.0,
					&mut data,
				)
				.is_none(),
			"cropped grids retain the exact inline binning"
		);
		assert!(data.is_empty());

		store.full = true;
		store.begin_frame(&gpu.device);
		assert_eq!((store.epoch(), store.next), (1, 1), "rotation starts a distinct generation");
	}

	struct NoGlyphs;

	impl crate::GlyphSource for NoGlyphs {
		fn rasterize(&mut self, _: crate::GlyphKey) -> Option<crate::GlyphImage> {
			None
		}
	}

	/// Paths of every kind a store keeps: one shape filled at three places,
	/// an even-odd ring, a dashed stroke under a shear, fills under a path
	/// clip, and a ring running past the right edge, whose grid is cropped
	/// (encoded with the frame on every device).
	fn path_scene() -> crate::Scene {
		let solid = |r, g, b| crate::Paint::Solid(stencil_color::Rgba::new(r, g, b, 1.0));
		let to = |x, y| Affine2::from_translation(Vec2::new(x, y));
		let mut scene = crate::Scene::new();
		let mut blob = PathBuilder::new();
		blob.move_to(0.0, 8.0);
		blob.cubic_to(2.0, -4.0, 14.0, -4.0, 16.0, 8.0);
		blob.quad_to(8.0, 20.0, 0.0, 8.0);
		blob.close();
		let blob = blob.finish().unwrap();
		for (i, x) in [4.0, 27.5, 51.25].into_iter().enumerate() {
			let paint = solid(0.9, 0.3, 0.2);
			scene.fill_path(&blob, FillRule::NonZero, to(x, 3.0 + i as f32 * 0.5), &paint);
		}
		let mut ring = PathBuilder::new();
		ring.push_circle(12.0, 12.0, 11.0);
		ring.push_circle(12.0, 12.0, 6.0);
		let ring = ring.finish().unwrap();
		scene.fill_path(&ring, FillRule::EvenOdd, to(76.0, 2.0), &solid(0.2, 0.7, 0.9));
		let mut wave = PathBuilder::new();
		wave.move_to(0.0, 0.0);
		wave.cubic_to(10.0, -12.0, 20.0, 12.0, 30.0, 0.0);
		let wave = wave.finish().unwrap();
		let stroke = StrokeStyle {
			width: 3.0,
			cap: LineCap::Round,
			dash: Some((Arc::from([5.0, 3.0]), 1.0)),
			..StrokeStyle::default()
		};
		let sheared =
			Affine2::from_cols(Vec2::new(1.0, 0.2), Vec2::new(-0.3, 1.0), Vec2::new(10.0, 40.0));
		scene.stroke_path(&wave, &stroke, sheared, &solid(1.0, 1.0, 1.0));
		scene.push_path_clip(&ring, FillRule::NonZero, to(50.0, 30.0));
		let band = Rect::new(50.0, 30.0, 24.0, 12.0);
		scene.fill(band, crate::Radii::ZERO, &solid(0.4, 0.9, 0.3));
		scene.fill_path(&blob, FillRule::NonZero, to(54.0, 38.0), &solid(0.9, 0.9, 0.1));
		scene.pop_clip();
		scene.fill_path(&ring, FillRule::EvenOdd, to(98.0, 60.0), &solid(0.8, 0.4, 0.9));
		scene
	}

	/// A device whose fragment stages read three storage arrays has no
	/// binding for the store's rows: its main group ends before them, its
	/// shaders read every path from the frame's data, and it draws
	/// [`path_scene`] as a device that keeps the paths does.
	#[test]
	fn a_device_without_the_stores_binding_draws_paths_the_same() {
		const WIDTH: u32 = 160;
		let draw = |gpu: &crate::Gpu| {
			let mut renderer = crate::Renderer::new(gpu);
			let clear = stencil_color::Rgba::BLACK;
			let scene = path_scene();
			let image = renderer.render_to_image(gpu, &scene, &mut NoGlyphs, WIDTH, 120, 1.5, clear);
			let rows = renderer.scratch[0].canvas.data.len();
			let store = &renderer.sh.path_store;
			(image, rows, store.binding().is_some(), store.keeps(), store.next - 1)
		};
		let (kept, kept_rows, _, keeps, stored) = draw(&crate::Gpu::new().unwrap());
		let (inline, inline_rows, binds, inline_keeps, inline_stored) =
			draw(&crate::Gpu::without_path_store().unwrap());
		assert!(!binds && !inline_keeps && inline_stored == 0, "no store without its binding");
		// A device that itself offers three arrays draws inline both times.
		if keeps {
			assert!(stored > 0, "the device with the binding kept the scene's paths");
			assert!(
				kept_rows < inline_rows,
				"a kept path takes two rows of its frame: {kept_rows} rows, {inline_rows} inline"
			);
		}
		let lit = inline.pixels.iter().filter(|p| p.0[..3] != [0; 3]).count();
		assert!(lit > 1000, "the paths are drawn without the store: {lit} px");
		for (i, (p, q)) in kept.pixels.iter().zip(&inline.pixels).enumerate() {
			let off = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y)).max();
			let (x, y) = (i % WIDTH as usize, i / WIDTH as usize);
			assert!(off <= Some(1), "pixel {x} {y}: {p:?} vs {q:?}");
		}
	}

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

	const VISIBLE: Rect = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 1000.0 };

	/// The bounds and rows a fresh binning of `edges` under `transform`
	/// appends to data holding `base` rows.
	fn fresh(
		edges: &[[f32; 4]],
		transform: Affine2,
		scale: f32,
		base: usize,
	) -> (Rect, Vec<[f32; 4]>) {
		let tiles = Tiles::new(edges, transform, VISIBLE, scale).unwrap();
		let mut data = vec![[0.0; 4]; base];
		tiles.encode(&mut data);
		head(&mut data[base..], tiles.corner, FillRule::NonZero, true);
		(tiles.bounds, data.split_off(base))
	}

	/// The bounds and rows `cache` appends for `path`, stroked or filled,
	/// to data holding `base` rows.
	fn drawn(
		cache: &mut TileCache,
		path: &Path,
		stroke: Option<&Stroke>,
		transform: Affine2,
		scale: f32,
		base: usize,
	) -> (Rect, Vec<[f32; 4]>) {
		let mut data = vec![[0.0; 4]; base];
		let (bounds, at) = cache
			.append(path, FillRule::NonZero, stroke, transform, VISIBLE, scale, &mut data)
			.unwrap();
		assert_eq!(at as usize, base);
		(bounds, data.split_off(base))
	}

	#[test]
	fn moved_paths_reuse_rows_identical_to_fresh_ones() {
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
		let mut cache = TileCache::default();
		cache.begin();
		drawn(&mut cache, &p, None, at(300.25, 380.5), scale, 0);
		cache.tiles.edges.clear();
		// Moved by fractions of a px, and drawn after other rows: its indices
		// move.
		let moved = at(303.77, 368.13);
		assert_eq!(drawn(&mut cache, &p, None, moved, scale, 37), fresh(&edges, moved, scale, 37));
		assert!(cache.tiles.edges.is_empty(), "the moved path is not prepared again");
		// Across the left edge of what is visible only the tiles in view are
		// binned: another placement, kept while those are the ones in view.
		let cut = at(10.3, 380.5);
		assert_eq!(drawn(&mut cache, &p, None, cut, scale, 0), fresh(&edges, cut, scale, 0));
		assert_eq!(cache.cached.len(), 2);
		cache.tiles.edges.clear();
		let nudged = at(10.05, 380.9);
		assert_eq!(drawn(&mut cache, &p, None, nudged, scale, 0), fresh(&edges, nudged, scale, 0));
		assert!(cache.tiles.edges.is_empty(), "nor while the same tiles show");
	}

	#[test]
	fn a_path_drawn_at_several_places_is_one_placement() {
		let mut b = PathBuilder::new();
		b.move_to(0.3, 0.3);
		b.line_to(12.7, 0.3);
		b.line_to(6.1, 13.9);
		b.close();
		let p = b.finish().unwrap();
		let at = |x: f32, y: f32| Affine2::from_translation(Vec2::new(x, y));
		let edges = p.edges(1.0, None);
		// Grid corners whose f32 rounding differs.
		let places = [at(100.3, 40.7), at(613.1, 811.9)];
		let mut cache = TileCache::default();
		cache.begin();
		for &place in &places {
			drawn(&mut cache, &p, None, place, 1.0, 0);
		}
		assert_eq!(cache.cached.len(), 1);
		cache.begin();
		cache.tiles.edges.clear();
		for &place in &places {
			assert_eq!(drawn(&mut cache, &p, None, place, 1.0, 0), fresh(&edges, place, 1.0, 0));
		}
		assert!(cache.tiles.edges.is_empty(), "neither draw is prepared again");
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
	fn an_equal_path_built_again_reuses_the_rows() {
		let build = || {
			let mut b = triangle(0.3);
			b.push_circle(20.0, 20.0, 9.0);
			b.finish().unwrap()
		};
		let place = Affine2::from_translation(Vec2::new(100.3, 40.7));
		let mut cache = TileCache::default();
		cache.begin();
		drawn(&mut cache, &build(), None, place, 1.0, 0);
		cache.begin();
		cache.tiles.edges.clear();
		let again = build();
		let edges = again.edges(1.0, None);
		assert_eq!(drawn(&mut cache, &again, None, place, 1.0, 5), fresh(&edges, place, 1.0, 5));
		assert!(cache.tiles.edges.is_empty(), "the rebuilt path is not prepared again");
		// Other curves are another outline.
		let other = triangle(0.4).finish().unwrap();
		let edges = other.edges(1.0, None);
		assert_eq!(drawn(&mut cache, &other, None, place, 1.0, 0), fresh(&edges, place, 1.0, 0));
	}

	#[test]
	fn stroke_scale_and_linear_part_each_tell_outlines_apart() {
		let p = triangle(0.3).finish().unwrap();
		let at = Vec2::new(100.3, 40.7);
		let place = Affine2::from_translation(at);
		let mut cache = TileCache::default();
		cache.begin();
		drawn(&mut cache, &p, None, place, 1.0, 0);
		let wide = StrokeStyle { width: 3.0, ..StrokeStyle::default() }.to_skia();
		let edges = p.edges(1.0, Some(&wide));
		assert_eq!(
			drawn(&mut cache, &p, Some(&wide), place, 1.0, 0),
			fresh(&edges, place, 1.0, 0),
			"stroked"
		);
		let thin = StrokeStyle { width: 1.5, ..StrokeStyle::default() }.to_skia();
		let edges = p.edges(1.0, Some(&thin));
		assert_eq!(
			drawn(&mut cache, &p, Some(&thin), place, 1.0, 0),
			fresh(&edges, place, 1.0, 0),
			"another stroke"
		);
		let edges = p.edges(2.0, None);
		assert_eq!(
			drawn(&mut cache, &p, None, place, 2.0, 0),
			fresh(&edges, place, 2.0, 0),
			"another scale"
		);
		let turned = Affine2::from_angle_translation(0.4, at);
		let edges = p.edges(stretch(turned), None);
		assert_eq!(
			drawn(&mut cache, &p, None, turned, 1.0, 0),
			fresh(&edges, turned, 1.0, 0),
			"another linear part"
		);
		// Each is found again as drawn first.
		cache.begin();
		cache.tiles.edges.clear();
		let edges = p.edges(1.0, Some(&wide));
		assert_eq!(drawn(&mut cache, &p, Some(&wide), place, 1.0, 9), fresh(&edges, place, 1.0, 9));
		let edges = p.edges(1.0, None);
		assert_eq!(drawn(&mut cache, &p, None, place, 1.0, 9), fresh(&edges, place, 1.0, 9));
		assert!(cache.tiles.edges.is_empty(), "neither is prepared again");
	}

	#[test]
	fn a_placement_unused_for_many_plans_is_kept_within_the_budget() {
		let p = triangle(0.3).finish().unwrap();
		let other = triangle(2.0).finish().unwrap();
		let at = |x: f32, y: f32| Affine2::from_translation(Vec2::new(x, y));
		let edges = p.edges(1.0, None);
		let place = at(100.3, 40.7);
		let mut cache = TileCache::default();
		cache.begin();
		drawn(&mut cache, &p, None, place, 1.0, 0);
		for _ in 0..100 {
			cache.begin();
			drawn(&mut cache, &other, None, at(7.0, 9.0), 1.0, 0);
		}
		cache.begin();
		cache.tiles.edges.clear();
		assert_eq!(drawn(&mut cache, &p, None, place, 1.0, 0), fresh(&edges, place, 1.0, 0));
		assert!(cache.tiles.edges.is_empty(), "the placement is not prepared again");
	}

	#[test]
	fn past_the_budget_the_placements_drawn_longest_ago_go_first() {
		let old = triangle(0.3).finish().unwrap();
		let recent = triangle(0.6).finish().unwrap();
		let many = triangle(1.0).finish().unwrap();
		let place = Affine2::from_translation(Vec2::new(100.3, 40.7));
		// Five plans pass the budget; the last three fit what is kept of it.
		let each = KEEP_GRIDS / 4 - 10;
		let mut cache = TileCache::default();
		for plan in 0..5 {
			cache.begin();
			if plan == 1 {
				drawn(&mut cache, &old, None, place, 1.0, 0);
			}
			if plan == 2 {
				drawn(&mut cache, &recent, None, place, 1.0, 0);
			}
			for i in 0..each {
				let angle = (plan * each + i) as f32 * 1e-3;
				let turn = Affine2::from_angle_translation(angle, Vec2::new(500.0, 500.0));
				drawn(&mut cache, &many, None, turn, 1.0, 0);
			}
		}
		assert!(cache.cached.len() > KEEP_GRIDS);
		cache.begin();
		cache.tiles.edges.clear();
		drawn(&mut cache, &recent, None, place, 1.0, 0);
		assert!(cache.tiles.edges.is_empty(), "drawn three plans ago: kept");
		drawn(&mut cache, &old, None, place, 1.0, 0);
		assert!(!cache.tiles.edges.is_empty(), "drawn four plans ago: prepared again");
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
