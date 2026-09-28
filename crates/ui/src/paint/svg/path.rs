//! SVG path geometry: the `d` grammar (all commands, absolute and relative,
//! arcs converted to cubics), shape outlines, affine transforms, flattening
//! into polylines and polygon queries for hit testing.

use glam::{Affine2, Vec2};

/// One absolute path segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
	/// Starts a subpath.
	Move(Vec2),
	/// Straight line to the point.
	Line(Vec2),
	/// Quadratic Bézier (control, end).
	Quad(Vec2, Vec2),
	/// Cubic Bézier (control 1, control 2, end).
	Cubic(Vec2, Vec2, Vec2),
	/// Closes the current subpath.
	Close,
}

/// A path as absolute segments; reused across shapes to keep allocations.
#[derive(Clone, Debug, Default)]
pub struct Path {
	/// Segments in order; every subpath starts with [`Seg::Move`].
	pub segs: Vec<Seg>,
}

/// Flattened subpaths: points plus `(start, end, closed)` ranges.
#[derive(Clone, Debug, Default)]
pub struct Polylines {
	/// All points.
	pub points: Vec<[f32; 2]>,
	/// Point ranges per subpath and whether it was closed with `Z`.
	pub ranges: Vec<(usize, usize, bool)>,
}

/// Kappa for quarter-circle cubics.
const KAPPA: f32 = 0.552_284_8;

impl Path {
	/// Removes every segment.
	pub fn clear(&mut self) {
		self.segs.clear();
	}

	/// Appends the segments of path data `d`. Parsing stops at the first error,
	/// keeping what came before (SVG error handling).
	pub fn parse(&mut self, d: &str) {
		let mut s = Scanner { b: d.as_bytes(), i: 0 };
		let mut cmd = 0u8;
		let mut cur = Vec2::ZERO;
		let mut start = Vec2::ZERO;
		// Reflection sources for S/T.
		let mut last_cubic: Option<Vec2> = None;
		let mut last_quad: Option<Vec2> = None;
		loop {
			s.skip_ws();
			let Some(&c) = s.b.get(s.i) else {
				break;
			};
			if c.is_ascii_alphabetic() {
				cmd = c;
				s.i += 1;
			} else if cmd == 0
				|| matches!(cmd, b'Z' | b'z')
				|| !(c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
			{
				break;
			} else if cmd == b'M' {
				cmd = b'L';
			} else if cmd == b'm' {
				cmd = b'l';
			}
			let rel = cmd.is_ascii_lowercase();
			let base = if rel { cur } else { Vec2::ZERO };
			let mut cubic_ctrl = None;
			let mut quad_ctrl = None;
			let ok = match cmd.to_ascii_uppercase() {
				b'Z' => {
					self.segs.push(Seg::Close);
					cur = start;
					true
				},
				b'M' => s.point().is_some_and(|p| {
					cur = base + p;
					start = cur;
					self.segs.push(Seg::Move(cur));
					true
				}),
				b'L' => s.point().is_some_and(|p| {
					cur = base + p;
					self.segs.push(Seg::Line(cur));
					true
				}),
				b'H' => s.number().is_some_and(|x| {
					cur.x = if rel { cur.x + x } else { x };
					self.segs.push(Seg::Line(cur));
					true
				}),
				b'V' => s.number().is_some_and(|y| {
					cur.y = if rel { cur.y + y } else { y };
					self.segs.push(Seg::Line(cur));
					true
				}),
				b'C' => match (s.point(), s.point(), s.point()) {
					(Some(a), Some(b), Some(p)) => {
						let (a, b, p) = (base + a, base + b, base + p);
						self.segs.push(Seg::Cubic(a, b, p));
						cubic_ctrl = Some(b);
						cur = p;
						true
					},
					_ => false,
				},
				b'S' => match (s.point(), s.point()) {
					(Some(b), Some(p)) => {
						let a = last_cubic.map_or(cur, |c| cur * 2.0 - c);
						let (b, p) = (base + b, base + p);
						self.segs.push(Seg::Cubic(a, b, p));
						cubic_ctrl = Some(b);
						cur = p;
						true
					},
					_ => false,
				},
				b'Q' => match (s.point(), s.point()) {
					(Some(a), Some(p)) => {
						let (a, p) = (base + a, base + p);
						self.segs.push(Seg::Quad(a, p));
						quad_ctrl = Some(a);
						cur = p;
						true
					},
					_ => false,
				},
				b'T' => s.point().is_some_and(|p| {
					let a = last_quad.map_or(cur, |c| cur * 2.0 - c);
					let p = base + p;
					self.segs.push(Seg::Quad(a, p));
					quad_ctrl = Some(a);
					cur = p;
					true
				}),
				b'A' => {
					let args = (s.number(), s.number(), s.number(), s.flag(), s.flag(), s.point());
					match args {
						(Some(rx), Some(ry), Some(rot), Some(large), Some(sweep), Some(p)) => {
							let p = base + p;
							self.arc(cur, p, rx, ry, rot, large, sweep);
							cur = p;
							true
						},
						_ => false,
					}
				},
				_ => false,
			};
			if !ok {
				break;
			}
			if !matches!(self.segs.first(), Some(Seg::Move(_))) {
				// Path data must begin with a moveto.
				self.segs.clear();
				break;
			}
			last_cubic = cubic_ctrl;
			last_quad = quad_ctrl;
		}
	}

	/// Appends an elliptical arc from `from` to `to` as cubics (SVG 1.1 F.6
	/// endpoint-to-center conversion, radii scaled up when too small).
	#[expect(clippy::too_many_arguments, reason = "the arc command's parameters")]
	pub fn arc(
		&mut self,
		from: Vec2,
		to: Vec2,
		rx: f32,
		ry: f32,
		rot_deg: f32,
		large: bool,
		sweep: bool,
	) {
		let (mut rx, mut ry) = (rx.abs(), ry.abs());
		if from == to {
			return;
		}
		if rx == 0.0 || ry == 0.0 {
			self.segs.push(Seg::Line(to));
			return;
		}
		let (sin, cos) = rot_deg.to_radians().sin_cos();
		let d = (from - to) * 0.5;
		let p = Vec2::new(cos * d.x + sin * d.y, -sin * d.x + cos * d.y);
		let lambda = (p.x * p.x) / (rx * rx) + (p.y * p.y) / (ry * ry);
		if lambda > 1.0 {
			let k = lambda.sqrt();
			rx *= k;
			ry *= k;
		}
		let num = (rx * rx * ry * ry - rx * rx * p.y * p.y - ry * ry * p.x * p.x).max(0.0);
		let den = rx * rx * p.y * p.y + ry * ry * p.x * p.x;
		let mut co = if den > 0.0 { (num / den).sqrt() } else { 0.0 };
		if large == sweep {
			co = -co;
		}
		let cp = Vec2::new(co * rx * p.y / ry, -co * ry * p.x / rx);
		let mid = (from + to) * 0.5;
		let center = Vec2::new(cos * cp.x - sin * cp.y, sin * cp.x + cos * cp.y) + mid;
		let angle = |u: Vec2, v: Vec2| {
			let a = u.angle_to(v);
			if a.is_nan() { 0.0 } else { a }
		};
		let u = Vec2::new((p.x - cp.x) / rx, (p.y - cp.y) / ry);
		let v = Vec2::new((-p.x - cp.x) / rx, (-p.y - cp.y) / ry);
		let theta = angle(Vec2::X, u);
		let mut delta = angle(u, v);
		if !sweep && delta > 0.0 {
			delta -= std::f32::consts::TAU;
		} else if sweep && delta < 0.0 {
			delta += std::f32::consts::TAU;
		}
		let n = (delta.abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0);
		let step = delta / n;
		let k = 4.0 / 3.0 * (step / 4.0).tan();
		let point = |t: f32| {
			let (s, c) = t.sin_cos();
			let e = Vec2::new(rx * c, ry * s);
			center + Vec2::new(cos * e.x - sin * e.y, sin * e.x + cos * e.y)
		};
		let deriv = |t: f32| {
			let (s, c) = t.sin_cos();
			let e = Vec2::new(-rx * s, ry * c);
			Vec2::new(cos * e.x - sin * e.y, sin * e.x + cos * e.y)
		};
		let mut t = theta;
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "n is 1..=4")]
		let count = n as u32;
		for i in 0..count {
			let t1 = t + step;
			let (p0, p1) = (point(t), if i + 1 == count { to } else { point(t1) });
			self
				.segs
				.push(Seg::Cubic(p0 + deriv(t) * k, p1 - deriv(t1) * k, p1));
			t = t1;
		}
	}

	/// Appends an ellipse (four cubics, clockwise from the right, closed).
	pub fn ellipse(&mut self, c: Vec2, rx: f32, ry: f32) {
		let (kx, ky) = (rx * KAPPA, ry * KAPPA);
		self.segs.push(Seg::Move(c + Vec2::new(rx, 0.0)));
		self.segs.push(Seg::Cubic(
			c + Vec2::new(rx, ky),
			c + Vec2::new(kx, ry),
			c + Vec2::new(0.0, ry),
		));
		self.segs.push(Seg::Cubic(
			c + Vec2::new(-kx, ry),
			c + Vec2::new(-rx, ky),
			c + Vec2::new(-rx, 0.0),
		));
		self.segs.push(Seg::Cubic(
			c + Vec2::new(-rx, -ky),
			c + Vec2::new(-kx, -ry),
			c + Vec2::new(0.0, -ry),
		));
		self.segs.push(Seg::Cubic(
			c + Vec2::new(kx, -ry),
			c + Vec2::new(rx, -ky),
			c + Vec2::new(rx, 0.0),
		));
		self.segs.push(Seg::Close);
	}

	/// Appends a rectangle with corner radii `rx`/`ry` (clockwise from the top
	/// left, closed; SVG `rect` outline order).
	pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
		if rx <= 0.0 || ry <= 0.0 {
			self.segs.push(Seg::Move(Vec2::new(x, y)));
			self.segs.push(Seg::Line(Vec2::new(x + w, y)));
			self.segs.push(Seg::Line(Vec2::new(x + w, y + h)));
			self.segs.push(Seg::Line(Vec2::new(x, y + h)));
			self.segs.push(Seg::Close);
			return;
		}
		let (kx, ky) = (rx * (1.0 - KAPPA), ry * (1.0 - KAPPA));
		let (r, b) = (x + w, y + h);
		let v = Vec2::new;
		self.segs.push(Seg::Move(v(x + rx, y)));
		self.segs.push(Seg::Line(v(r - rx, y)));
		self
			.segs
			.push(Seg::Cubic(v(r - kx, y), v(r, y + ky), v(r, y + ry)));
		self.segs.push(Seg::Line(v(r, b - ry)));
		self
			.segs
			.push(Seg::Cubic(v(r, b - ky), v(r - kx, b), v(r - rx, b)));
		self.segs.push(Seg::Line(v(x + rx, b)));
		self
			.segs
			.push(Seg::Cubic(v(x + kx, b), v(x, b - ky), v(x, b - ry)));
		self.segs.push(Seg::Line(v(x, y + ry)));
		self
			.segs
			.push(Seg::Cubic(v(x, y + ky), v(x + kx, y), v(x + rx, y)));
		self.segs.push(Seg::Close);
	}

	/// Maps every point through `m` (affine maps keep Béziers exact).
	pub fn transform(&mut self, m: &Affine2) {
		let t = |p: &mut Vec2| *p = m.transform_point2(*p);
		for seg in &mut self.segs {
			match seg {
				Seg::Move(p) | Seg::Line(p) => t(p),
				Seg::Quad(a, p) => {
					t(a);
					t(p);
				},
				Seg::Cubic(a, b, p) => {
					t(a);
					t(b);
					t(p);
				},
				Seg::Close => {},
			}
		}
	}

	/// Bounds of every point including Bézier control points (a superset of
	/// the exact bounds), `[min, max]`; `None` when empty.
	pub fn hull(&self) -> Option<[Vec2; 2]> {
		let mut out: Option<[Vec2; 2]> = None;
		let mut add = |p: Vec2| {
			out = Some(match out {
				Some([lo, hi]) => [lo.min(p), hi.max(p)],
				None => [p, p],
			});
		};
		for seg in &self.segs {
			match *seg {
				Seg::Move(p) | Seg::Line(p) => add(p),
				Seg::Quad(a, p) => {
					add(a);
					add(p);
				},
				Seg::Cubic(a, b, p) => {
					add(a);
					add(b);
					add(p);
				},
				Seg::Close => {},
			}
		}
		out
	}

	/// Exact bounds (curve extrema), `[min, max]`; `None` when empty. The
	/// geometry bounding box `objectBoundingBox` units resolve against.
	pub fn bounds(&self) -> Option<[Vec2; 2]> {
		let mut out: Option<[Vec2; 2]> = None;
		let mut add = |p: Vec2| {
			out = Some(match out {
				Some([lo, hi]) => [lo.min(p), hi.max(p)],
				None => [p, p],
			});
		};
		let mut cur = Vec2::ZERO;
		for seg in &self.segs {
			match *seg {
				Seg::Move(p) | Seg::Line(p) => {
					add(p);
					cur = p;
				},
				Seg::Quad(a, p) => {
					add(p);
					for axis in 0..2 {
						let den = cur[axis] - 2.0 * a[axis] + p[axis];
						if den.abs() > 1e-9 {
							let t = (cur[axis] - a[axis]) / den;
							if t > 0.0 && t < 1.0 {
								add(quad_at(cur, a, p, t));
							}
						}
					}
					cur = p;
				},
				Seg::Cubic(a, b, p) => {
					add(p);
					for axis in 0..2 {
						let (p0, p1, p2, p3) = (cur[axis], a[axis], b[axis], p[axis]);
						// Derivative coefficients: at² + bt + c.
						let qa = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
						let qb = 2.0 * (p0 - 2.0 * p1 + p2);
						let qc = p1 - p0;
						for t in quadratic_roots(qa, qb, qc).into_iter().flatten() {
							if t > 0.0 && t < 1.0 {
								add(cubic_at(cur, a, b, p, t));
							}
						}
					}
					cur = p;
				},
				Seg::Close => {},
			}
		}
		out
	}

	/// Flattens into polylines within `tolerance` (in the path's units),
	/// replacing `out`'s content.
	pub fn flatten(&self, tolerance: f32, out: &mut Polylines) {
		out.points.clear();
		out.ranges.clear();
		let tol = tolerance.max(1e-4);
		let mut start = 0;
		let mut cur = Vec2::ZERO;
		let mut first = Vec2::ZERO;
		let mut open = false;
		let finish = |out: &mut Polylines, start: usize, closed: bool| {
			if out.points.len() > start {
				out.ranges.push((start, out.points.len(), closed));
			}
		};
		for seg in &self.segs {
			match *seg {
				Seg::Move(p) => {
					if open {
						finish(out, start, false);
					}
					start = out.points.len();
					out.points.push(p.to_array());
					cur = p;
					first = p;
					open = true;
				},
				Seg::Line(p) => {
					out.points.push(p.to_array());
					cur = p;
				},
				Seg::Quad(a, p) => {
					let dd = (cur - 2.0 * a + p).length();
					let n = segments((0.25 * dd / tol).sqrt());
					for i in 1..=n {
						out.points.push(quad_at(cur, a, p, step(i, n)).to_array());
					}
					cur = p;
				},
				Seg::Cubic(a, b, p) => {
					let dd = (cur - 2.0 * a + b).length().max((a - 2.0 * b + p).length());
					let n = segments((0.75 * dd / tol).sqrt());
					for i in 1..=n {
						out.points
							.push(cubic_at(cur, a, b, p, step(i, n)).to_array());
					}
					cur = p;
				},
				Seg::Close => {
					if open {
						if cur != first {
							out.points.push(first.to_array());
						}
						finish(out, start, true);
					}
					// A segment after Z starts a new subpath at the start point.
					start = out.points.len();
					out.points.push(first.to_array());
					cur = first;
					open = true;
				},
			}
		}
		if open {
			finish(out, start, false);
		}
		// Drop lone points (a `Z` or `M` without drawing segments after it).
		out.ranges.retain(|&(s, e, _)| e - s > 1);
	}
}

impl Polylines {
	/// The points of subpath `range`.
	pub fn points(&self, range: (usize, usize, bool)) -> &[[f32; 2]] {
		&self.points[range.0..range.1]
	}

	/// Total length of every subpath.
	pub fn length(&self) -> f32 {
		self
			.ranges
			.iter()
			.map(|&r| {
				self
					.points(r)
					.windows(2)
					.map(|w| Vec2::from(w[0]).distance(Vec2::from(w[1])))
					.sum::<f32>()
			})
			.sum()
	}

	/// Whether `p` is inside the filled area (subpaths implicitly closed) with
	/// the nonzero or even-odd rule.
	pub fn contains(&self, p: Vec2, even_odd: bool) -> bool {
		let mut winding = 0i32;
		for &r in &self.ranges {
			let pts = self.points(r);
			let n = pts.len();
			for i in 0..n {
				let a = Vec2::from(pts[i]);
				let b = Vec2::from(pts[(i + 1) % n]);
				if (a.y <= p.y) != (b.y <= p.y) {
					let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
					if x > p.x {
						winding += if b.y > a.y { 1 } else { -1 };
					}
				}
			}
		}
		if even_odd {
			winding % 2 != 0
		} else {
			winding != 0
		}
	}

	/// Distance from `p` to the nearest point of any subpath's outline.
	pub fn distance(&self, p: Vec2) -> f32 {
		let mut best = f32::INFINITY;
		for &r in &self.ranges {
			let pts = self.points(r);
			if let [only] = pts {
				best = best.min(Vec2::from(*only).distance(p));
			}
			for w in pts.windows(2) {
				let (a, b) = (Vec2::from(w[0]), Vec2::from(w[1]));
				let ab = b - a;
				let len2 = ab.length_squared();
				let t = if len2 > 0.0 {
					((p - a).dot(ab) / len2).clamp(0.0, 1.0)
				} else {
					0.0
				};
				best = best.min((a + ab * t).distance(p));
			}
		}
		best
	}
}

/// Subdivision count for a flattening estimate.
const fn segments(estimate: f32) -> u32 {
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 1..=256"
	)]
	let n = estimate.ceil().clamp(1.0, 256.0) as u32;
	n
}

/// Parameter of step `i` of `n`.
fn step(i: u32, n: u32) -> f32 {
	#[expect(clippy::cast_precision_loss, reason = "n <= 256")]
	let t = i as f32 / n as f32;
	t
}

/// Point on a quadratic Bézier.
fn quad_at(p0: Vec2, a: Vec2, p: Vec2, t: f32) -> Vec2 {
	let u = 1.0 - t;
	p0 * (u * u) + a * (2.0 * u * t) + p * (t * t)
}

/// Point on a cubic Bézier.
fn cubic_at(p0: Vec2, a: Vec2, b: Vec2, p: Vec2, t: f32) -> Vec2 {
	let u = 1.0 - t;
	p0 * (u * u * u) + a * (3.0 * u * u * t) + b * (3.0 * u * t * t) + p * (t * t * t)
}

/// Real roots of `a t² + b t + c`.
fn quadratic_roots(a: f32, b: f32, c: f32) -> [Option<f32>; 2] {
	if a.abs() < 1e-9 {
		return [(b.abs() > 1e-9).then(|| -c / b), None];
	}
	let disc = b * b - 4.0 * a * c;
	if disc < 0.0 {
		return [None, None];
	}
	let sq = disc.sqrt();
	[Some((-b + sq) / (2.0 * a)), Some((-b - sq) / (2.0 * a))]
}

/// Numbers, flags and separators of SVG micro-syntaxes (path data, lists).
pub struct Scanner<'a> {
	/// Input bytes.
	pub b: &'a [u8],
	/// Read position.
	pub i: usize,
}

impl Scanner<'_> {
	/// Skips white space.
	pub fn skip_ws(&mut self) {
		while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
			self.i += 1;
		}
	}

	/// Skips white space and at most one comma.
	pub fn skip_sep(&mut self) {
		self.skip_ws();
		if self.b.get(self.i) == Some(&b',') {
			self.i += 1;
			self.skip_ws();
		}
	}

	/// One number (`-1.5e3`, `.5`, `+2`), then a separator.
	pub fn number(&mut self) -> Option<f32> {
		self.skip_ws();
		let start = self.i;
		let b = self.b;
		let mut i = self.i;
		if matches!(b.get(i), Some(b'-' | b'+')) {
			i += 1;
		}
		let digits = |i: &mut usize| {
			let s = *i;
			while b.get(*i).is_some_and(u8::is_ascii_digit) {
				*i += 1;
			}
			*i > s
		};
		let int = digits(&mut i);
		let frac = b.get(i) == Some(&b'.') && {
			i += 1;
			digits(&mut i)
		};
		if !int && !frac {
			return None;
		}
		if matches!(b.get(i), Some(b'e' | b'E')) {
			let mut j = i + 1;
			if matches!(b.get(j), Some(b'-' | b'+')) {
				j += 1;
			}
			if digits(&mut j) {
				i = j;
			}
		}
		let v = std::str::from_utf8(&b[start..i])
			.ok()?
			.parse::<f32>()
			.ok()?;
		self.i = i;
		self.skip_sep();
		v.is_finite().then_some(v)
	}

	/// An `x y` pair.
	fn point(&mut self) -> Option<Vec2> {
		Some(Vec2::new(self.number()?, self.number()?))
	}

	/// An arc flag (`0`/`1`, may be followed directly by the next number).
	fn flag(&mut self) -> Option<bool> {
		self.skip_ws();
		let v = match self.b.get(self.i)? {
			b'0' => false,
			b'1' => true,
			_ => return None,
		};
		self.i += 1;
		self.skip_sep();
		Some(v)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(d: &str) -> Vec<Seg> {
		let mut p = Path::default();
		p.parse(d);
		p.segs
	}

	#[test]
	fn relative_commands_and_implicit_lineto() {
		let v = Vec2::new;
		assert_eq!(parse("m10 20 5 5h-3v2z l1-1"), vec![
			Seg::Move(v(10.0, 20.0)),
			Seg::Line(v(15.0, 25.0)),
			Seg::Line(v(12.0, 25.0)),
			Seg::Line(v(12.0, 27.0)),
			Seg::Close,
			Seg::Line(v(11.0, 19.0)),
		]);
	}

	#[test]
	fn smooth_curves_reflect_previous_control() {
		let v = Vec2::new;
		let segs = parse("M0 0C0 10 10 10 10 0S20-10 20 0Q25 5 30 0T40 0");
		assert_eq!(segs[2], Seg::Cubic(v(10.0, -10.0), v(20.0, -10.0), v(20.0, 0.0)));
		assert_eq!(segs[4], Seg::Quad(v(35.0, -5.0), v(40.0, 0.0)));
	}

	#[test]
	fn compact_numbers_and_arc_flags() {
		let segs = parse("M.5.5L-1e1-2a5 5 0 1010 0");
		assert_eq!(segs[0], Seg::Move(Vec2::new(0.5, 0.5)));
		assert_eq!(segs[1], Seg::Line(Vec2::new(-10.0, -2.0)));
		let Some(Seg::Cubic(.., end)) = segs.last() else {
			panic!("arc becomes cubics: {segs:?}");
		};
		assert!(end.x.abs() < 1e-4 && (end.y + 2.0).abs() < 1e-4, "{end}");
		// A half circle of radius 5 over a chord of 10; sweep 0 runs through
		// decreasing angles, i.e. below the chord in y-down coordinates.
		let mut p = Path::default();
		p.parse("M-10-2a5 5 0 1010 0");
		let [lo, hi] = p.bounds().unwrap();
		assert!((lo.y + 2.0).abs() < 0.01 && (hi.y - 3.0).abs() < 0.01, "{lo} {hi}");
		assert!((lo.x + 10.0).abs() < 0.01 && hi.x.abs() < 0.01, "{lo} {hi}");
	}

	#[test]
	fn errors_keep_the_valid_prefix() {
		assert_eq!(parse("M1 1 L2 2 L3"), vec![
			Seg::Move(Vec2::new(1.0, 1.0)),
			Seg::Line(Vec2::new(2.0, 2.0))
		]);
		assert!(parse("L1 1").is_empty());
	}

	#[test]
	fn flattened_length_and_containment() {
		let mut p = Path::default();
		p.ellipse(Vec2::new(0.0, 0.0), 10.0, 10.0);
		let mut out = Polylines::default();
		p.flatten(0.01, &mut out);
		assert!((out.length() - std::f32::consts::TAU * 10.0).abs() < 0.05, "{}", out.length());
		assert!(out.contains(Vec2::new(3.0, 3.0), false));
		assert!(!out.contains(Vec2::new(9.0, 9.0), false));
		assert!((out.distance(Vec2::new(0.0, 12.0)) - 2.0).abs() < 0.01);
	}
}
