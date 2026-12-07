//! Direct solid rendering for simple orthogonal contours.

use smallvec::SmallVec;
use stencil_math::Vec2;
use stencil_path::{AxisPath, LineCap, LineJoin, Path, Seg, StrokeStyle};
use tiny_skia::{Color, PathStroker, PixmapMut, Point, Transform};

// The supersampler's signed 16-bit coordinates have two fractional bits.
const MAX_SIDE: u32 = 8191;
const NEARLY_ZERO: f32 = 1.0 / 4096.0;

#[derive(Clone, Copy)]
pub(super) struct Samples {
	pub x0:    usize,
	pub y0:    usize,
	pub x1:    usize,
	pub y1:    usize,
	pub scale: usize,
}

impl Samples {
	pub(super) fn new(a: Point, b: Point, w: u32, h: u32, aa: bool) -> Option<Self> {
		if w > MAX_SIDE
			|| h > MAX_SIDE
			|| ![a.x, a.y, b.x, b.y].into_iter().all(f32::is_finite)
			|| (b.x - a.x).abs() <= NEARLY_ZERO
			|| (b.y - a.y).abs() <= NEARLY_ZERO
		{
			return None;
		}
		let scale = if aa { 4 } else { 1 };
		let snap = |v: f32, limit: u32| {
			((v.clamp(0.0, limit as f32) * (64 * scale) as f32) as usize + 32) >> 6
		};
		Some(Self {
			x0: snap(a.x.min(b.x), w),
			y0: snap(a.y.min(b.y), h),
			x1: snap(a.x.max(b.x), w),
			y1: snap(a.y.max(b.y), h),
			scale,
		})
	}

	pub(super) fn alpha(self, x: usize, y: usize) -> u8 {
		let n = self.scale;
		let bottom = (y + 1) * n;
		let end = self.y1.min(bottom);
		let dy = end.saturating_sub(self.y0.max(y * n));
		let dx = span_count(self.x0, self.x1, x, n);
		if n == 1 {
			return if dx * dy == 0 { 0 } else { 255 };
		}
		// The fourth subsample contributes 63, not 64, for full horizontal runs.
		(16 * dx * dy - usize::from(dx == 4 && dy != 0 && end == bottom)) as u8
	}
}

fn span_count(lo: usize, hi: usize, x: usize, n: usize) -> usize {
	hi.min((x + 1) * n).saturating_sub(lo.max(x * n))
}

fn transform_ok(t: Transform) -> bool {
	t.is_finite() && t.kx == 0.0 && t.ky == 0.0 && t.sx != 0.0 && t.sy != 0.0
}

fn point(t: Transform, p: Vec2) -> Point {
	let mut p = Point::from_xy(p.x, p.y);
	t.map_point(&mut p);
	p
}

fn bounds(p: &PixmapMut<'_>, t: Transform, a: Vec2, b: Vec2, aa: bool) -> Option<Samples> {
	let (a, b) = (point(t, a), point(t, b));
	// Keep the direct scan in the stock fixed-point device range.
	if [a.x, a.y, b.x, b.y]
		.into_iter()
		.any(|v| v.abs() > i16::MAX as f32)
	{
		return None;
	}
	Samples::new(a, b, p.width(), p.height(), aa)
}

pub(super) fn fill(
	p: &mut PixmapMut<'_>,
	kind: AxisPath,
	t: Transform,
	aa: bool,
	color: Color,
) -> Option<()> {
	let AxisPath::Rect(lo, hi) = kind else {
		return None;
	};
	if !transform_ok(t) {
		return None;
	}
	let outer = bounds(p, t, lo, hi, aa)?;
	paint_samples(p, outer, None, Source::new(color));
	Some(())
}

pub(super) fn stroke(
	p: &mut PixmapMut<'_>,
	path: &Path,
	kind: AxisPath,
	t: Transform,
	aa: bool,
	mut color: Color,
	style: &StrokeStyle,
) -> Option<()> {
	if !transform_ok(t) || p.width() > MAX_SIDE || p.height() > MAX_SIDE {
		return None;
	}
	let width = style.width;
	let wx = (t.sx * width).abs();
	let wy = (t.sy * width).abs();
	if width == 0.0 || (aa && wx <= 1.0 && wy <= 1.0) {
		let coverage = if width == 0.0 {
			1.0
		} else {
			f32::midpoint(wx, wy)
		};
		if coverage != 1.0 {
			let alpha = (255 * (coverage * 256.0) as i32) >> 8;
			color.apply_opacity(alpha as f32 / 255.0);
		}
		return hairline(p, path, t, aa, style.cap, Source::new(color));
	}

	let radius = Vec2::splat(width * 0.5);
	let resolution = PathStroker::compute_resolution_scale(&t);
	let line_normal = |length: f32, horizontal: bool| {
		if length <= NEARLY_ZERO * (resolution * 4.0).recip() {
			return None;
		}
		let length = length * resolution;
		let mut unit = Point::from_xy(0.0, 0.0);
		let (dx, dy) = if horizontal {
			(length, 0.0)
		} else {
			(0.0, length)
		};
		unit
			.set_normalize(dx, dy)
			.then_some(if horizontal { unit.x } else { unit.y })
	};
	let (outer, inner) = match kind {
		AxisPath::Rect(lo, hi) => {
			// Only 90-degree miters which the stock stroker does not bevel.
			if !matches!(style.join, LineJoin::Miter | LineJoin::MiterClip)
				|| style.miter_limit.recip() > std::f32::consts::FRAC_1_SQRT_2
			{
				return None;
			}
			// The stock normal setter can round an axis unit vector by one ULP.
			// Such an expansion is not necessarily bounded by lo/hi ± radius.
			if line_normal(hi.x - lo.x, true)? != 1.0 || line_normal(hi.y - lo.y, false)? != 1.0 {
				return None;
			}
			let a = lo + radius;
			let b = hi - radius;
			// Self-intersecting inner contours must go through the winding scan.
			if a.x >= b.x || a.y >= b.y {
				return None;
			}
			(bounds(p, t, lo - radius, hi + radius, aa)?, Some(bounds(p, t, a, b, aa)?))
		},
		AxisPath::Line(a, b) => {
			let horizontal = a.y == b.y;
			let d = (b - a).abs();
			let unit = line_normal(if horizontal { d.x } else { d.y }, horizontal)?;
			let radius = radius * unit;
			let pad = match style.cap {
				LineCap::Butt if horizontal => Vec2::new(0.0, radius.y),
				LineCap::Butt => Vec2::new(radius.x, 0.0),
				LineCap::Square => radius,
				LineCap::Round => return None,
			};
			(bounds(p, t, a.min(b) - pad, a.max(b) + pad, aa)?, None)
		},
		AxisPath::Orthogonal => {
			return stroke_polyline(p, path, t, aa, style, Source::new(color), line_normal);
		},
	};
	paint_samples(p, outer, inner, Source::new(color));
	Some(())
}

fn stroke_polyline(
	p: &mut PixmapMut<'_>,
	path: &Path,
	transform: Transform,
	aa: bool,
	style: &StrokeStyle,
	src: Source,
	line_normal: impl Fn(f32, bool) -> Option<f32>,
) -> Option<()> {
	if !matches!(style.join, LineJoin::Miter | LineJoin::MiterClip)
		|| style.miter_limit.recip() > std::f32::consts::FRAC_1_SQRT_2
		|| style.cap == LineCap::Round
	{
		return None;
	}
	let [Seg::Move(start), segments @ ..] = path.segs() else {
		return None;
	};
	let mut prev = *start;
	let mut prev_horizontal = None;
	let mut boxes = SmallVec::<[Samples; 8]>::new();
	let radius = style.width * 0.5;
	for (i, segment) in segments.iter().enumerate() {
		let Seg::Line(to) = *segment else { return None };
		let d = (to - prev).abs();
		let horizontal = prev.y == to.y;
		let length = if horizontal { d.x } else { d.y };
		// Isolate simple, alternating right-angle joins whose inner legs do
		// not cross. The miter at each join is the overlap of its two slabs.
		if prev_horizontal == Some(horizontal)
			|| length <= style.width
			|| line_normal(length, horizontal)? != 1.0
		{
			return None;
		}
		let lo = prev.min(to);
		let hi = prev.max(to);
		let extend_start = i > 0 || style.cap == LineCap::Square;
		let extend_end = i + 1 < segments.len() || style.cap == LineCap::Square;
		let (extend_lo, extend_hi) = if if horizontal {
			prev.x < to.x
		} else {
			prev.y < to.y
		} {
			(extend_start, extend_end)
		} else {
			(extend_end, extend_start)
		};
		let a = if extend_lo { radius } else { 0.0 };
		let b = if extend_hi { radius } else { 0.0 };
		let (pad_lo, pad_hi) = if horizontal {
			(Vec2::new(a, radius), Vec2::new(b, radius))
		} else {
			(Vec2::new(radius, a), Vec2::new(radius, b))
		};
		let next = bounds(p, transform, lo - pad_lo, hi + pad_hi, aa)?;
		// Non-neighboring arms must stay separate even after quantization;
		// otherwise the winding scan can have distinct touching runs.
		if boxes.iter().take(boxes.len().saturating_sub(1)).any(|old| {
			old.x0 <= next.x1 && next.x0 <= old.x1 && old.y0 <= next.y1 && next.y0 <= old.y1
		}) {
			return None;
		}
		boxes.push(next);
		prev_horizontal = Some(horizontal);
		prev = to;
	}
	paint_sample_union(p, &boxes, if aa { 4 } else { 1 }, src);
	Some(())
}

fn paint_sample_union(p: &mut PixmapMut<'_>, boxes: &[Samples], n: usize, src: Source) {
	let Some(top) = boxes.iter().map(|b| b.y0 / n).min() else {
		return;
	};
	let bottom = boxes.iter().map(|b| b.y1.div_ceil(n)).max().unwrap_or(top);
	let w = p.width() as usize;
	let data = p.data_mut();
	let mut intervals = SmallVec::<[(usize, usize); 8]>::new();
	let mut runs = SmallVec::<[(usize, usize, bool); 32]>::new();
	let mut edges = SmallVec::<[usize; 32]>::new();
	for y in top..bottom {
		runs.clear();
		edges.clear();
		for sub in 0..n {
			let ys = y * n + sub;
			intervals.clear();
			intervals.extend(
				boxes
					.iter()
					.filter(|b| b.y0 <= ys && ys < b.y1 && b.x0 < b.x1)
					.map(|b| (b.x0, b.x1)),
			);
			intervals.sort_unstable();
			let mut merged: Option<(usize, usize)> = None;
			for &(a, b) in &intervals {
				if let Some((lo, hi)) = merged {
					if a <= hi {
						merged = Some((lo, hi.max(b)));
						continue;
					}
					runs.push((lo, hi, sub + 1 == n));
				}
				merged = Some((a, b));
			}
			if let Some((a, b)) = merged {
				runs.push((a, b, sub + 1 == n));
			}
		}
		for &(a, b, _) in &runs {
			edges.extend([a / n, a.div_ceil(n), b / n, b.div_ceil(n)]);
		}
		edges.sort_unstable();
		edges.dedup();
		let row = &mut data[y * w * 4..(y + 1) * w * 4];
		for edge in edges.windows(2) {
			let (x, end) = (edge[0], edge[1]);
			let mut alpha = 0;
			for &(a, b, last_sub) in &runs {
				let count = span_count(a, b, x, n);
				alpha += if n == 1 {
					255 * count
				} else {
					16 * count - usize::from(count == 4 && last_sub)
				};
			}
			src.row(&mut row[x * 4..end * 4], alpha as u8);
		}
	}
}

fn paint_samples(p: &mut PixmapMut<'_>, outer: Samples, inner: Option<Samples>, src: Source) {
	if outer.x0 == outer.x1 || outer.y0 == outer.y1 || src.rgba[3] == 0 {
		return;
	}
	let n = outer.scale;
	let w = p.width() as usize;
	let top = outer.y0 / n;
	let bottom = outer.y1.div_ceil(n);
	let left = outer.x0 / n;
	let right = outer.x1.div_ceil(n);
	// Alpha is constant between each x edge's floor and ceiling. Accumulate
	// coverage once per span, and send full interior stretches in one operation.
	let mut xs = [left, outer.x0.div_ceil(n), outer.x1 / n, right, right, right, right, right];
	if let Some(hole) = inner {
		xs[4..].copy_from_slice(&[
			hole.x0 / n,
			hole.x0.div_ceil(n),
			hole.x1 / n,
			hole.x1.div_ceil(n),
		]);
	}
	xs.sort_unstable();
	let data = p.data_mut();
	for y in top..bottom {
		let row = &mut data[y * w * 4..(y + 1) * w * 4];
		let hole =
			inner.filter(|h| h.x0 != h.x1 && h.y0 != h.y1 && h.y0 < (y + 1) * n && h.y1 > y * n);
		for edge in xs.windows(2) {
			let (x, end) = (edge[0], edge[1]);
			if x == end {
				continue;
			}
			let alpha = if let Some(h) = hole {
				let bottom = (y + 1) * n;
				let end = h.y1.min(bottom);
				let dy = end - h.y0.max(y * n);
				let outside_y = outer.y1.min(bottom) - outer.y0.max(y * n) - dy;
				let outer_x = span_count(outer.x0, outer.x1, x, n);
				let left_x = span_count(outer.x0, h.x0, x, n);
				let right_x = span_count(h.x1, outer.x1, x, n);
				let count = outer_x * outside_y + (left_x + right_x) * dy;
				if n == 1 {
					(255 * count) as u8
				} else {
					// On the last subrow only an individual run of four samples
					// receives the full-width correction, not two partial runs.
					let full_last = if end == bottom {
						left_x == 4 || right_x == 4
					} else {
						outer.y1 >= bottom && outer_x == 4
					};
					(16 * count - usize::from(full_last)) as u8
				}
			} else {
				outer.alpha(x, y)
			};
			src.row(&mut row[x * 4..end * 4], alpha);
		}
	}
}

#[derive(Clone, Copy)]
struct Source {
	rgba:   [u8; 4],
	opaque: bool,
}

impl Source {
	fn new(color: Color) -> Self {
		let c = color.premultiply().to_color_u8();
		Self { rgba: [c.red(), c.green(), c.blue(), c.alpha()], opaque: color.alpha() == 1.0 }
	}

	fn row(self, dst: &mut [u8], coverage: u8) {
		if coverage == 0 {
			return;
		}
		let pixels = dst.as_chunks_mut::<4>().0;
		if coverage == 255 && self.rgba[3] == 255 {
			pixels.fill(self.rgba);
			return;
		}
		let alpha = u16::from(coverage);
		if self.opaque {
			// The opaque shader is strength-reduced to Source and uses lerp.
			let src = self.rgba.map(|s| u16::from(s) * alpha);
			let inv = 255 - alpha;
			for d in pixels {
				for (d, s) in d.iter_mut().zip(src) {
					*d = div255(u16::from(*d) * inv + s) as u8;
				}
			}
		} else {
			let src = self.rgba.map(|s| div255(u16::from(s) * alpha));
			let inv = 255 - src[3];
			for d in pixels {
				for (d, s) in d.iter_mut().zip(src) {
					*d = (s + div255(u16::from(*d) * inv)) as u8;
				}
			}
		}
	}
}

#[inline]
const fn div255(v: u16) -> u16 {
	(v + 255) >> 8
}

fn hairline(
	p: &mut PixmapMut<'_>,
	path: &Path,
	transform: Transform,
	aa: bool,
	cap: LineCap,
	src: Source,
) -> Option<()> {
	let [Seg::Move(start), segments @ ..] = path.segs() else {
		return None;
	};
	let first = point(transform, *start);
	let mut close_to = first;
	let mut prev = first;
	let cap_out = match cap {
		LineCap::Butt => 0.0,
		LineCap::Round => std::f32::consts::PI / 8.0,
		LineCap::Square => 0.5,
	};
	let mut spans = SmallVec::<[HairSpan; 24]>::new();
	for (i, segment) in segments.iter().enumerate() {
		let mut from = prev;
		let mut to = match *segment {
			Seg::Line(to) => point(transform, to),
			Seg::Close => close_to,
			_ => return None,
		};
		prev = to;
		if cap_out != 0.0 && matches!(segment, Seg::Line(_)) {
			// This is the stock extend_pts protocol, including the updated
			// starting point seen by the second cap of a single segment.
			if i == 0 {
				from = extend_cap(from, to, cap_out, 1.0);
				close_to = from;
			}
			if matches!(segments.get(i + 1), None | Some(Seg::Close)) {
				to = extend_cap(to, from, cap_out, -1.0);
			}
		} else if cap_out != 0.0 && i == 0 {
			return None;
		}
		hair_segment(&mut spans, from, to, p.width(), p.height(), aa)?;
	}
	paint_hair_spans(p, &spans, src);
	Some(())
}

fn extend_cap(point: Point, other: Point, cap_out: f32, zero_direction: f32) -> Point {
	let mut tangent = point - other;
	if tangent.x == 0.0 && tangent.y == 0.0 {
		tangent.x = zero_direction;
	} else {
		tangent.normalize();
	}
	Point::from_xy(point.x + tangent.x * cap_out, point.y + tangent.y * cap_out)
}

#[derive(Clone, Copy)]
struct HairSpan {
	x0:       usize,
	x1:       usize,
	y0:       usize,
	y1:       usize,
	coverage: u8,
}

fn hair_segment(
	spans: &mut SmallVec<[HairSpan; 24]>,
	from: Point,
	to: Point,
	w: u32,
	h: u32,
	aa: bool,
) -> Option<()> {
	let horizontal = from.y == to.y;
	if !horizontal && from.x != to.x {
		return None;
	}
	let (a, b, axis, length, cross) = if horizontal {
		(from.x, to.x, from.y, w, h)
	} else {
		(from.y, to.y, from.x, h, w)
	};
	if !(a.is_finite() && b.is_finite() && axis.is_finite()) {
		return None;
	}
	if a == b {
		return Some(());
	}
	// The scalar and integral stock clippers have additional boundary rules.
	// An inset minor coordinate keeps both coverage samples in the device.
	if length < 3
		|| cross < 3
		|| a.min(b) < 0.0
		|| a.max(b) > length as f32
		|| axis < 1.0
		|| axis > cross as f32 - 1.0
	{
		return None;
	}
	let mut span = |from: i32, to: i32, axis: i32, coverage| {
		if coverage == 0 || from == to {
			return;
		}
		let (from, to, axis) = (from as usize, to as usize, axis as usize);
		spans.push(if horizontal {
			HairSpan { x0: from, x1: to, y0: axis, y1: axis + 1, coverage }
		} else {
			HairSpan { x0: axis, x1: axis + 1, y0: from, y1: to, coverage }
		});
	};
	let dot6 = |v: f32| (v * 64.0) as i32;
	let (a, b, axis) = (dot6(a), dot6(b), dot6(axis));
	if aa {
		// Subdividing an odd minor coordinate can turn a long axis line into
		// sloped pieces. Keep those pieces in the stock general slope walker.
		if (b - a).abs() > 511 * 64 && axis & 1 != 0 {
			return None;
		}
		anti_hairline(a, b, axis, &mut span);
	} else {
		span((a.min(b) + 32) >> 6, (a.max(b) + 32) >> 6, axis >> 6, 255);
	}
	Some(())
}

fn paint_hair_spans(p: &mut PixmapMut<'_>, spans: &[HairSpan], src: Source) {
	let w = p.width() as usize;
	let data = p.data_mut();
	let mut bands = SmallVec::<[usize; 48]>::new();
	for span in spans {
		bands.extend([span.y0, span.y1]);
	}
	bands.sort_unstable();
	bands.dedup();

	let mut band_spans = SmallVec::<[&HairSpan; 16]>::new();
	let mut edges = SmallVec::<[usize; 32]>::new();
	let mut ops = SmallVec::<[u8; 8]>::new();
	for band in bands.windows(2) {
		let (y0, y1) = (band[0], band[1]);
		band_spans.clear();
		edges.clear();
		for span in spans.iter().filter(|s| s.y0 <= y0 && y0 < s.y1) {
			band_spans.push(span);
			edges.extend([span.x0, span.x1]);
		}
		edges.sort_unstable();
		edges.dedup();
		for edge in edges.windows(2) {
			let (x0, x1) = (edge[0], edge[1]);
			ops.clear();
			ops.extend(
				band_spans
					.iter()
					.filter(|s| s.x0 <= x0 && x0 < s.x1)
					.map(|s| s.coverage),
			);
			match ops.as_slice() {
				[] => {},
				[coverage] => {
					for y in y0..y1 {
						src.row(&mut data[(y * w + x0) * 4..(y * w + x1) * 4], *coverage);
					}
				},
				coverages => {
					// Overlapping runs are one destination write. Feed their
					// transfers in stock order through a register so each
					// coverage and blend retains its own integer rounding.
					for y in y0..y1 {
						let row = &mut data[(y * w + x0) * 4..(y * w + x1) * 4];
						for pixel in row.as_chunks_mut::<4>().0 {
							let mut value = *pixel;
							for &coverage in coverages {
								src.row(&mut value, coverage);
							}
							*pixel = value;
						}
					}
				},
			}
		}
	}
}

// The 0.12.0 major-axis subdivision and cap modulation. Preserve subdivision
// order: an odd midpoint can affect both neighboring spans, even on an axis.
fn anti_hairline(a: i32, b: i32, axis: i32, span: &mut impl FnMut(i32, i32, i32, u8)) {
	if (b - a).abs() > 511 * 64 {
		let mid = (a >> 1) + (b >> 1);
		anti_hairline(a, mid, axis, span);
		anti_hairline(mid, b, axis, span);
		return;
	}
	let (a, b) = (a.min(b), a.max(b));
	if a == b {
		return;
	}
	let start = a >> 6;
	let stop = (b + 63) >> 6;
	let center = axis + 32;
	let lower = center >> 6;
	let weight = ((center << 2) & 255) as u8;
	let mut emit = |from, to, scale: i32| {
		span(from, to, lower, ((i32::from(weight) * scale) >> 6) as u8);
		span(from, to, lower - 1, ((i32::from(255 - weight) * scale) >> 6) as u8);
	};
	if stop - start == 1 {
		emit(start, stop, b - a);
	} else {
		let tail = b & 63;
		let middle_end = stop - i32::from(tail != 0);
		emit(start, start + 1, 64 - (a & 63));
		if middle_end > start + 1 {
			emit(start + 1, middle_end, 64);
		}
		if tail != 0 {
			emit(stop - 1, stop, tail);
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_path::PathBuilder;
	use tiny_skia::{Paint, Pixmap};

	use super::*;

	#[test]
	fn fixed_point_strokes_match_stock_at_intersections_and_caps() {
		let shapes = [
			("M4.25 4.5H20.25V20.5H4.25Z", LineCap::Butt),
			("M5.25 6.5H13.25V14.5H21.25", LineCap::Square),
			("M5.25 6.5V14.5H13.25V22.5", LineCap::Butt),
		];
		let transforms = [
			Transform::from_row(1.25, 0.0, 0.0, 0.875, 0.375, 0.25),
			Transform::from_row(-1.25, 0.0, 0.0, 0.875, 35.375, 0.25),
		];
		for (d, cap) in shapes {
			let mut path = PathBuilder::default();
			path.parse(d);
			let path = path.finish().unwrap();
			let geometry = path.axis_path().unwrap();
			let outline = path.skia_outline().unwrap();
			for transform in transforms {
				for (width, aa) in
					[(0.0, false), (0.53, true), (0.8, true), (2.125, true), (2.125, false)]
				{
					for color in
						[Color::from_rgba8(47, 201, 88, 123), Color::from_rgba8(47, 201, 88, 255)]
					{
						let style = StrokeStyle { width, cap, ..StrokeStyle::default() };
						let mut actual = Pixmap::new(44, 32).unwrap();
						actual.fill(Color::from_rgba8(152, 62, 231, 173));
						let mut reference = actual.clone();
						let mut paint = Paint { anti_alias: aa, ..Paint::default() };
						paint.set_color(color);
						reference.stroke_path(&outline, &paint, &style.skia_stroke(), transform, None);
						// Require the optimized renderer to run: fallback would make
						// this comparison pass without exercising the geometry.
						stroke(&mut actual.as_mut(), &path, geometry, transform, aa, color, &style)
							.expect("fixture must use the direct rasterizer");
						assert_eq!(
							actual.data(),
							reference.data(),
							"{d}, {cap:?}, {transform:?}, {width}, aa={aa}, {color:?}"
						);
					}
				}
			}
		}
	}
}
