//! Value interpolation for transitions and animations, plus transform-list
//! matrix resolution and CSS Transforms 2 decomposition.

use stencil_color::{PremulRgba, Rgba};

use crate::{
	Property, Syntax,
	values::{
		BgSize, Calc, FilterFn, InsetRect, Length, LengthContext, Position, Shadow, TrackSize,
		TransformFn, Value, lerp,
	},
};

/// A 4×4 matrix in column-major order (the `matrix3d()` argument order).
pub type Matrix = [f32; 16];

/// The identity matrix.
pub const IDENTITY: Matrix =
	[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// Interpolates `a` → `b` at progress `t` (may overshoot for back-easing).
///
/// Returns `None` when the pair is not interpolable (discrete animation).
/// Equal values interpolate to themselves.
#[must_use]
pub fn interpolate(a: &Value, b: &Value, t: f32) -> Option<Value> {
	use Value as V;
	Some(match (a, b) {
		(V::Length(x), V::Length(y)) => V::Length(lerp_length(x, y, t)),
		(V::Number(x), V::Number(y)) => V::Number(lerp(*x, *y, t)),
		(V::Integer(x), V::Integer(y)) => V::Integer(lerp_integer(*x, *y, t)),
		(V::Percentage(x), V::Percentage(y)) => V::Percentage(lerp(*x, *y, t)),
		(V::Color(x), V::Color(y)) => V::Color(lerp_color(*x, *y, t)),
		(V::Radius(ax, ay), V::Radius(bx, by)) => {
			V::Radius(lerp_length(ax, bx, t), lerp_length(ay, by, t))
		},
		(V::Position(x), V::Position(y)) => V::Position(lerp_position(x, y, t)),
		(V::Positions(x), V::Positions(y)) if x.len() == y.len() => V::Positions(
			x.iter()
				.zip(y.iter())
				.map(|(p, q)| lerp_position(p, q, t))
				.collect(),
		),
		(V::Sizes(x), V::Sizes(y)) if x.len() == y.len() => V::Sizes(
			x.iter()
				.zip(y.iter())
				.map(|(p, q)| lerp_bg_size(p, q, t))
				.collect::<Option<_>>()?,
		),
		(V::Shadows(x), V::Shadows(y)) => V::Shadows(lerp_shadows(x, y, t)?),
		(V::Transforms(x), V::Transforms(y)) => V::Transforms(lerp_transforms(x, y, t)),
		(V::Filters(x), V::Filters(y)) => V::Filters(lerp_filters(x, y, t)?),
		(V::ClipInset(x), V::ClipInset(y)) => V::ClipInset(Box::new(InsetRect {
			top:    lerp_length(&x.top, &y.top, t),
			right:  lerp_length(&x.right, &y.right, t),
			bottom: lerp_length(&x.bottom, &y.bottom, t),
			left:   lerp_length(&x.left, &y.left, t),
			radii:  std::array::from_fn(|i| {
				let ((ah, av), (bh, bv)) = (&x.radii[i], &y.radii[i]);
				(lerp_length(ah, bh, t), lerp_length(av, bv, t))
			}),
		})),
		(V::GridTracks(x), V::GridTracks(y)) if x.len() == y.len() => V::GridTracks(
			x.iter()
				.zip(y)
				.map(|(p, q)| lerp_track(p, q, t))
				.collect::<Option<_>>()?,
		),
		(V::Dashes(x), V::Dashes(y)) if !x.is_empty() && !y.is_empty() => {
			V::Dashes(lerp_dashes(x, y, t))
		},
		(V::Native(x), V::Native(y)) => match x.interpolate(y, t) {
			Some(v) => V::Native(v),
			None => return (x == y).then(|| a.clone()),
		},
		_ => return crate::native_interpolate::value(a, b, t),
	})
}

/// The longhands whose values [`interpolate`] could blend but Chrome flips at
/// 50%, as it animates them discretely: `grid-auto-rows` and
/// `grid-auto-columns` (unlike `grid-template-rows`/`-columns`, whose track
/// lists Chrome interpolates; fixture `animation.html`).
const DISCRETE: &[Property] = &[Property::GridAutoRows, Property::GridAutoColumns];

/// [`interpolate`] for values of `property`.
///
/// A registered [`Syntax::Native`] property's own interpolation when it has
/// one, else by value kind; `None` (discrete) for the [`DISCRETE`] longhands.
/// Transitions and animations call this per animated property.
#[must_use]
pub fn interpolate_property(property: Property, a: &Value, b: &Value, t: f32) -> Option<Value> {
	if DISCRETE.contains(&property) {
		return None;
	}
	if let Some(Syntax::Native { interpolate: Some(own), .. }) = property.syntax() {
		return Some(own(a, b, t));
	}
	interpolate(a, b, t)
}

/// Rounds an interpolated integer.
fn lerp_integer(a: i32, b: i32, t: f32) -> i32 {
	lerp(a as f32, b as f32, t).round() as i32
}

/// Interpolates lengths: same unit directly, otherwise as `calc()`.
#[must_use]
pub fn lerp_length(a: &Length, b: &Length, t: f32) -> Length {
	if let (Some((ua, va)), Some((ub, vb))) = (a.split(), b.split()) {
		if ua == ub {
			return ua.make(lerp(va, vb, t));
		}
		if a.is_zero() {
			return ub.make(vb * t);
		}
		if b.is_zero() {
			return ua.make(va * (1.0 - t));
		}
	}
	Length::from_calc(Calc::Sum(
		Box::new(Calc::Product(Box::new(a.clone().into_calc()), Box::new(Calc::Number(1.0 - t)))),
		Box::new(Calc::Product(Box::new(b.clone().into_calc()), Box::new(Calc::Number(t)))),
	))
}

/// Interpolates colors in premultiplied sRGB.
#[must_use]
pub fn lerp_color(a: Rgba, b: Rgba, t: f32) -> Rgba {
	let PremulRgba([r, g, b, alpha]) = a.premultiply().lerp(b.premultiply(), t);
	PremulRgba([r, g, b, alpha.clamp(0.0, 1.0)])
		.unpremultiply()
		.clamp()
}

/// Interpolates positions component-wise.
pub fn lerp_position(a: &Position, b: &Position, t: f32) -> Position {
	Position { x: lerp_length(&a.x, &b.x, t), y: lerp_length(&a.y, &b.y, t) }
}

/// Interpolates explicit background sizes.
fn lerp_bg_size(a: &BgSize, b: &BgSize, t: f32) -> Option<BgSize> {
	match (a, b) {
		(BgSize::Explicit(aw, ah), BgSize::Explicit(bw, bh)) => {
			let axis = |p: &Option<Length>, q: &Option<Length>| match (p, q) {
				(Some(p), Some(q)) => Some(Some(lerp_length(p, q, t))),
				(None, None) => Some(None),
				_ => None,
			};
			Some(BgSize::Explicit(axis(aw, bw)?, axis(ah, bh)?))
		},
		_ => (a == b).then(|| a.clone()),
	}
}

/// Interpolates one shadow; `None` if inset flags or currentColor-ness differ.
fn lerp_shadow(a: &Shadow, b: &Shadow, t: f32) -> Option<Shadow> {
	if a.inset != b.inset {
		return None;
	}
	let color = match (a.color, b.color) {
		(Some(x), Some(y)) => Some(lerp_color(x, y, t)),
		(None, None) => None,
		_ => return None,
	};
	Some(Shadow {
		inset: a.inset,
		x: lerp_length(&a.x, &b.x, t),
		y: lerp_length(&a.y, &b.y, t),
		blur: lerp_length(&a.blur, &b.blur, t),
		spread: lerp_length(&a.spread, &b.spread, t),
		color,
	})
}

/// Interpolates shadow lists, padding the shorter with transparent zero
/// shadows.
fn lerp_shadows(a: &[Shadow], b: &[Shadow], t: f32) -> Option<Vec<Shadow>> {
	let n = a.len().max(b.len());
	(0..n)
		.map(|i| {
			let x = a
				.get(i)
				.cloned()
				.unwrap_or_else(|| Shadow::transparent(b[i].inset));
			let y = b
				.get(i)
				.cloned()
				.unwrap_or_else(|| Shadow::transparent(a[i].inset));
			lerp_shadow(&x, &y, t)
		})
		.collect()
}

/// Interpolates grid tracks (`fr` with `fr`, lengths with lengths).
fn lerp_track(a: &TrackSize, b: &TrackSize, t: f32) -> Option<TrackSize> {
	Some(match (a, b) {
		(TrackSize::Fr(x), TrackSize::Fr(y)) => TrackSize::Fr(lerp(*x, *y, t).max(0.0)),
		(TrackSize::Length(x), TrackSize::Length(y)) => TrackSize::Length(lerp_length(x, y, t)),
		(TrackSize::FitContent(x), TrackSize::FitContent(y)) => {
			TrackSize::FitContent(lerp_length(x, y, t))
		},
		(TrackSize::MinMax(a0, a1), TrackSize::MinMax(b0, b1)) => {
			TrackSize::MinMax(Box::new(lerp_track(a0, b0, t)?), Box::new(lerp_track(a1, b1, t)?))
		},
		_ => return (a == b).then(|| a.clone()),
	})
}

/// Greatest common divisor.
const fn gcd(a: usize, b: usize) -> usize {
	if b == 0 { a } else { gcd(b, a % b) }
}

/// Interpolates dash arrays after repeating both to their least common multiple
/// length.
fn lerp_dashes(a: &[Length], b: &[Length], t: f32) -> Vec<Length> {
	let n = a.len() / gcd(a.len(), b.len()) * b.len();
	(0..n)
		.map(|i| lerp_length(&a[i % a.len()], &b[i % b.len()], t))
		.collect()
}

/// The identity filter of the same kind as `f`.
const fn filter_identity(f: &FilterFn) -> Option<FilterFn> {
	Some(match f {
		FilterFn::Blur(_) => FilterFn::Blur(Length::ZERO),
		FilterFn::Brightness(_) => FilterFn::Brightness(1.0),
		FilterFn::Contrast(_) => FilterFn::Contrast(1.0),
		FilterFn::Grayscale(_) => FilterFn::Grayscale(0.0),
		FilterFn::HueRotate(_) => FilterFn::HueRotate(0.0),
		FilterFn::Invert(_) => FilterFn::Invert(0.0),
		FilterFn::Opacity(_) => FilterFn::Opacity(1.0),
		FilterFn::Saturate(_) => FilterFn::Saturate(1.0),
		FilterFn::Sepia(_) => FilterFn::Sepia(0.0),
		FilterFn::DropShadow(_) => FilterFn::DropShadow(Shadow::transparent(false)),
		FilterFn::Url(_) | FilterFn::Registered { .. } => return None,
	})
}

/// Interpolates two filter functions of the same kind.
fn lerp_filter(a: &FilterFn, b: &FilterFn, t: f32) -> Option<FilterFn> {
	use FilterFn as F;
	Some(match (a, b) {
		(F::Blur(x), F::Blur(y)) => F::Blur(lerp_length(x, y, t)),
		(F::Brightness(x), F::Brightness(y)) => F::Brightness(lerp(*x, *y, t).max(0.0)),
		(F::Contrast(x), F::Contrast(y)) => F::Contrast(lerp(*x, *y, t).max(0.0)),
		(F::Grayscale(x), F::Grayscale(y)) => F::Grayscale(lerp(*x, *y, t).clamp(0.0, 1.0)),
		(F::HueRotate(x), F::HueRotate(y)) => F::HueRotate(lerp(*x, *y, t)),
		(F::Invert(x), F::Invert(y)) => F::Invert(lerp(*x, *y, t).clamp(0.0, 1.0)),
		(F::Opacity(x), F::Opacity(y)) => F::Opacity(lerp(*x, *y, t).clamp(0.0, 1.0)),
		(F::Saturate(x), F::Saturate(y)) => F::Saturate(lerp(*x, *y, t).max(0.0)),
		(F::Sepia(x), F::Sepia(y)) => F::Sepia(lerp(*x, *y, t).clamp(0.0, 1.0)),
		(F::DropShadow(x), F::DropShadow(y)) => F::DropShadow(lerp_shadow(x, y, t)?),
		(F::Registered { id: x, args: p }, F::Registered { id: y, args: q }) if x == y => {
			F::Registered { id: *x, args: lerp_args(p, q, t)? }
		},
		_ => return (a == b).then(|| a.clone()),
	})
}

/// Interpolates a registered function's arguments pairwise by value kind;
/// `None` (discrete) when their counts differ or a pair does not
/// interpolate.
pub fn lerp_args(a: &[Value], b: &[Value], t: f32) -> Option<std::rc::Rc<[Value]>> {
	if a.len() != b.len() {
		return None;
	}
	a.iter().zip(b).map(|(a, b)| interpolate(a, b, t)).collect()
}

/// Interpolates filter lists; missing entries are the identity of the other
/// side's function.
fn lerp_filters(a: &[FilterFn], b: &[FilterFn], t: f32) -> Option<Vec<FilterFn>> {
	let n = a.len().max(b.len());
	(0..n)
		.map(|i| {
			let x = match a.get(i) {
				Some(f) => f.clone(),
				None => filter_identity(&b[i])?,
			};
			let y = match b.get(i) {
				Some(f) => f.clone(),
				None => filter_identity(&a[i])?,
			};
			lerp_filter(&x, &y, t)
		})
		.collect()
}

// ---------------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------------

/// The identity function of the same primitive as `f`.
const fn transform_identity(f: &TransformFn) -> TransformFn {
	match f {
		TransformFn::Translate(..) => {
			TransformFn::Translate(Length::ZERO, Length::ZERO, Length::ZERO)
		},
		TransformFn::Scale(..) => TransformFn::Scale(1.0, 1.0, 1.0),
		TransformFn::Rotate { x, y, z, .. } => {
			TransformFn::Rotate { x: *x, y: *y, z: *z, angle: 0.0 }
		},
		TransformFn::Skew(..) => TransformFn::Skew(0.0, 0.0),
		TransformFn::Perspective(_) => TransformFn::Perspective(None),
		TransformFn::Matrix(_) | TransformFn::Interpolated { .. } => TransformFn::Matrix(IDENTITY),
	}
}

/// Normalizes a rotation axis (zero axes become z).
fn unit_axis(x: f32, y: f32, z: f32) -> [f32; 3] {
	let len = (x * x + y * y + z * z).sqrt();
	if len <= f32::EPSILON {
		[0.0, 0.0, 1.0]
	} else {
		[x / len, y / len, z / len]
	}
}

/// Inverse perspective depth (`0` for `none`), if absolute.
fn perspective_inverse(p: Option<&Length>) -> Option<f32> {
	match p {
		None => Some(0.0),
		Some(l) => l.as_px().map(|d| if d > 0.0 { 1.0 / d } else { 0.0 }),
	}
}

/// Interpolates two primitives of the same kind; `None` if they need matrices.
fn lerp_primitive(a: &TransformFn, b: &TransformFn, t: f32) -> Option<TransformFn> {
	use TransformFn as T;
	Some(match (a, b) {
		(T::Translate(ax, ay, az), T::Translate(bx, by, bz)) => {
			T::Translate(lerp_length(ax, bx, t), lerp_length(ay, by, t), lerp_length(az, bz, t))
		},
		(T::Scale(ax, ay, az), T::Scale(bx, by, bz)) => {
			T::Scale(lerp(*ax, *bx, t), lerp(*ay, *by, t), lerp(*az, *bz, t))
		},
		(
			T::Rotate { x: ax, y: ay, z: az, angle: aa },
			T::Rotate { x: bx, y: by, z: bz, angle: ba },
		) => {
			let (ua, ub) = (unit_axis(*ax, *ay, *az), unit_axis(*bx, *by, *bz));
			let same = ua.iter().zip(ub).all(|(p, q)| (p - q).abs() < 1e-5);
			if same || aa.abs() < f32::EPSILON || ba.abs() < f32::EPSILON {
				let axis = if aa.abs() < f32::EPSILON && !same {
					ub
				} else {
					ua
				};
				T::Rotate { x: axis[0], y: axis[1], z: axis[2], angle: lerp(*aa, *ba, t) }
			} else {
				return None;
			}
		},
		(T::Skew(ax, ay), T::Skew(bx, by)) => T::Skew(lerp(*ax, *bx, t), lerp(*ay, *by, t)),
		(T::Perspective(pa), T::Perspective(pb)) => {
			let (ia, ib) = (perspective_inverse(pa.as_ref())?, perspective_inverse(pb.as_ref())?);
			let inv = lerp(ia, ib, t).max(0.0);
			T::Perspective((inv > 0.0).then(|| Length::Px(1.0 / inv)))
		},
		_ => return None,
	})
}

/// Whether every length in a transform list is absolute (resolvable without a
/// box).
fn lengths_absolute(list: &[TransformFn]) -> bool {
	list.iter().all(|f| match f {
		TransformFn::Translate(x, y, z) => {
			x.as_px().is_some() && y.as_px().is_some() && z.as_px().is_some()
		},
		TransformFn::Perspective(p) => p.as_ref().is_none_or(|l| l.as_px().is_some()),
		TransformFn::Interpolated { from, to, .. } => lengths_absolute(from) && lengths_absolute(to),
		_ => true,
	})
}

/// Interpolates transform lists per CSS Transforms 2.
///
/// Shorter lists are padded with identity functions and primitives interpolate
/// pairwise; otherwise matrices are decomposed (deferred to layout via
/// [`TransformFn::Interpolated`] when relative lengths are involved).
#[must_use]
pub fn lerp_transforms(a: &[TransformFn], b: &[TransformFn], t: f32) -> Vec<TransformFn> {
	let n = a.len().max(b.len());
	let mut pairwise = Vec::with_capacity(n);
	for i in 0..n {
		let x = a
			.get(i)
			.cloned()
			.unwrap_or_else(|| transform_identity(&b[i]));
		let y = b
			.get(i)
			.cloned()
			.unwrap_or_else(|| transform_identity(&a[i]));
		match lerp_primitive(&x, &y, t) {
			Some(f) => pairwise.push(f),
			None => break,
		}
	}
	if pairwise.len() == n {
		return pairwise;
	}
	if lengths_absolute(a) && lengths_absolute(b) {
		let cx = LengthContext::default();
		let ma = transform_matrix(a, &cx, 0.0, 0.0);
		let mb = transform_matrix(b, &cx, 0.0, 0.0);
		if let Some(m) = interpolate_matrices(&ma, &mb, t) {
			return vec![TransformFn::Matrix(m)];
		}
		return if t < 0.5 { a.to_vec() } else { b.to_vec() };
	}
	vec![TransformFn::Interpolated { from: a.to_vec(), to: b.to_vec(), progress: t }]
}

/// Multiplies column-major matrices: `a · b`.
#[must_use]
pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
	let mut out = [0.0; 16];
	for col in 0..4 {
		for row in 0..4 {
			let mut sum = 0.0;
			for k in 0..4 {
				sum += a[k * 4 + row] * b[col * 4 + k];
			}
			out[col * 4 + row] = sum;
		}
	}
	out
}

/// The matrix of one transform function (`width`/`height` resolve translate
/// percentages).
#[must_use]
pub fn function_matrix(f: &TransformFn, cx: &LengthContext, width: f32, height: f32) -> Matrix {
	let mut m = IDENTITY;
	match f {
		TransformFn::Translate(x, y, z) => {
			m[12] = x.resolve(&LengthContext { percent_base: width, ..*cx });
			m[13] = y.resolve(&LengthContext { percent_base: height, ..*cx });
			m[14] = z.resolve(&LengthContext { percent_base: 0.0, ..*cx });
		},
		TransformFn::Scale(x, y, z) => {
			m[0] = *x;
			m[5] = *y;
			m[10] = *z;
		},
		TransformFn::Rotate { x, y, z, angle } => {
			let [x, y, z] = unit_axis(*x, *y, *z);
			let half = angle.to_radians() / 2.0;
			let sc = half.sin() * half.cos();
			let sq = half.sin() * half.sin();
			// Row-major rotation R; stored column-major: m[col * 4 + row] =
			// R[row][col].
			m[0] = 1.0 - 2.0 * (y * y + z * z) * sq;
			m[4] = 2.0 * (x * y * sq - z * sc);
			m[8] = 2.0 * (x * z * sq + y * sc);
			m[1] = 2.0 * (x * y * sq + z * sc);
			m[5] = 1.0 - 2.0 * (x * x + z * z) * sq;
			m[9] = 2.0 * (y * z * sq - x * sc);
			m[2] = 2.0 * (x * z * sq - y * sc);
			m[6] = 2.0 * (y * z * sq + x * sc);
			m[10] = 1.0 - 2.0 * (x * x + y * y) * sq;
		},
		TransformFn::Skew(ax, ay) => {
			m[4] = ax.to_radians().tan();
			m[1] = ay.to_radians().tan();
		},
		TransformFn::Perspective(p) => {
			if let Some(l) = p {
				let d = l.resolve(cx);
				if d > 0.0 {
					m[11] = -1.0 / d;
				}
			}
		},
		TransformFn::Matrix(matrix) => m = *matrix,
		TransformFn::Interpolated { from, to, progress } => {
			let ma = transform_matrix(from, cx, width, height);
			let mb = transform_matrix(to, cx, width, height);
			m = interpolate_matrices(&ma, &mb, *progress).unwrap_or(if *progress < 0.5 {
				ma
			} else {
				mb
			});
		},
	}
	m
}

/// The combined matrix of a transform list for a `width` × `height` reference
/// box (origin handling is the caller's).
#[must_use]
pub fn transform_matrix(
	list: &[TransformFn],
	cx: &LengthContext,
	width: f32,
	height: f32,
) -> Matrix {
	list
		.iter()
		.fold(IDENTITY, |acc, f| multiply(&acc, &function_matrix(f, cx, width, height)))
}

/// A decomposed 3D matrix (CSS Transforms 2 §"Decomposing a 3D matrix").
#[derive(Clone, Copy, Debug)]
struct Decomposed {
	/// Translation.
	translate:   [f64; 3],
	/// Scale.
	scale:       [f64; 3],
	/// Skew (xy, xz, yz).
	skew:        [f64; 3],
	/// Perspective.
	perspective: [f64; 4],
	/// Rotation quaternion (x, y, z, w).
	quaternion:  [f64; 4],
}

/// 3-vector length.
fn length3(v: [f64; 3]) -> f64 {
	dot3(v, v).sqrt()
}

/// 3-vector dot product.
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
	a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `a * sa + b * sb`.
fn combine(a: [f64; 3], b: [f64; 3], sa: f64, sb: f64) -> [f64; 3] {
	[a[0] * sa + b[0] * sb, a[1] * sa + b[1] * sb, a[2] * sa + b[2] * sb]
}

/// Scales a 3-vector to unit length (zero stays zero).
fn normalize3(v: [f64; 3]) -> [f64; 3] {
	let len = length3(v);
	if len > 0.0 {
		[v[0] / len, v[1] / len, v[2] / len]
	} else {
		v
	}
}

/// 3-vector cross product.
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
	[a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Inverse of a column-major 4×4 matrix.
fn invert4(m: &[f64; 16]) -> Option<[f64; 16]> {
	let mut inv = [0.0; 16];
	inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
		+ m[9] * m[7] * m[14]
		+ m[13] * m[6] * m[11]
		- m[13] * m[7] * m[10];
	inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
		- m[8] * m[7] * m[14]
		- m[12] * m[6] * m[11]
		+ m[12] * m[7] * m[10];
	inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
		+ m[8] * m[7] * m[13]
		+ m[12] * m[5] * m[11]
		- m[12] * m[7] * m[9];
	inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
		- m[8] * m[6] * m[13]
		- m[12] * m[5] * m[10]
		+ m[12] * m[6] * m[9];
	inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
		- m[9] * m[3] * m[14]
		- m[13] * m[2] * m[11]
		+ m[13] * m[3] * m[10];
	inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
		+ m[8] * m[3] * m[14]
		+ m[12] * m[2] * m[11]
		- m[12] * m[3] * m[10];
	inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
		- m[8] * m[3] * m[13]
		- m[12] * m[1] * m[11]
		+ m[12] * m[3] * m[9];
	inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
		+ m[8] * m[2] * m[13]
		+ m[12] * m[1] * m[10]
		- m[12] * m[2] * m[9];
	inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
		+ m[5] * m[3] * m[14]
		+ m[13] * m[2] * m[7]
		- m[13] * m[3] * m[6];
	inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
		- m[4] * m[3] * m[14]
		- m[12] * m[2] * m[7]
		+ m[12] * m[3] * m[6];
	inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
		+ m[4] * m[3] * m[13]
		+ m[12] * m[1] * m[7]
		- m[12] * m[3] * m[5];
	inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
		- m[4] * m[2] * m[13]
		- m[12] * m[1] * m[6]
		+ m[12] * m[2] * m[5];
	inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
		- m[5] * m[3] * m[10]
		- m[9] * m[2] * m[7]
		+ m[9] * m[3] * m[6];
	inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
		+ m[4] * m[3] * m[10]
		+ m[8] * m[2] * m[7]
		- m[8] * m[3] * m[6];
	inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
		- m[4] * m[3] * m[9]
		- m[8] * m[1] * m[7]
		+ m[8] * m[3] * m[5];
	inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
		+ m[4] * m[2] * m[9]
		+ m[8] * m[1] * m[6]
		- m[8] * m[2] * m[5];
	let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
	if det.abs() < 1e-12 {
		return None;
	}
	for v in &mut inv {
		*v /= det;
	}
	Some(inv)
}

/// Decomposes a matrix; `None` if singular.
fn decompose(matrix: &Matrix) -> Option<Decomposed> {
	let mut m = [0.0_f64; 16];
	for (d, s) in m.iter_mut().zip(matrix) {
		*d = f64::from(*s);
	}
	if m[15].abs() < 1e-12 {
		return None;
	}
	let w = m[15];
	for v in &mut m {
		*v /= w;
	}
	let mut pm = m;
	pm[3] = 0.0;
	pm[7] = 0.0;
	pm[11] = 0.0;
	pm[15] = 1.0;
	let inverse = invert4(&pm)?;
	let perspective = if m[3].abs() > 1e-12 || m[7].abs() > 1e-12 || m[11].abs() > 1e-12 {
		let rhs = [m[3], m[7], m[11], m[15]];
		// perspective = transpose(inverse) · rhs; transpose of column-major is
		// row access.
		let mut p = [0.0; 4];
		for (i, slot) in p.iter_mut().enumerate() {
			*slot = (0..4).map(|k| inverse[i * 4 + k] * rhs[k]).sum();
		}
		p
	} else {
		[0.0, 0.0, 0.0, 1.0]
	};
	let translate = [m[12], m[13], m[14]];
	let mut row = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
	let mut scale = [0.0; 3];
	let mut skew = [0.0; 3];
	scale[0] = length3(row[0]);
	row[0] = normalize3(row[0]);
	skew[0] = dot3(row[0], row[1]);
	row[1] = combine(row[1], row[0], 1.0, -skew[0]);
	scale[1] = length3(row[1]);
	row[1] = normalize3(row[1]);
	if scale[1].abs() > 0.0 {
		skew[0] /= scale[1];
	}
	skew[1] = dot3(row[0], row[2]);
	row[2] = combine(row[2], row[0], 1.0, -skew[1]);
	skew[2] = dot3(row[1], row[2]);
	row[2] = combine(row[2], row[1], 1.0, -skew[2]);
	scale[2] = length3(row[2]);
	row[2] = normalize3(row[2]);
	if scale[2].abs() > 0.0 {
		skew[1] /= scale[2];
		skew[2] /= scale[2];
	}
	if dot3(row[0], cross3(row[1], row[2])) < 0.0 {
		for i in 0..3 {
			scale[i] = -scale[i];
			row[i] = [-row[i][0], -row[i][1], -row[i][2]];
		}
	}
	let mut q = [
		0.5 * (1.0 + row[0][0] - row[1][1] - row[2][2]).max(0.0).sqrt(),
		0.5 * (1.0 - row[0][0] + row[1][1] - row[2][2]).max(0.0).sqrt(),
		0.5 * (1.0 - row[0][0] - row[1][1] + row[2][2]).max(0.0).sqrt(),
		0.5 * (1.0 + row[0][0] + row[1][1] + row[2][2]).max(0.0).sqrt(),
	];
	if row[2][1] > row[1][2] {
		q[0] = -q[0];
	}
	if row[0][2] > row[2][0] {
		q[1] = -q[1];
	}
	if row[1][0] > row[0][1] {
		q[2] = -q[2];
	}
	Some(Decomposed { translate, scale, skew, perspective, quaternion: q })
}

/// Linear interpolation in f64.
fn lerp64(a: f64, b: f64, t: f64) -> f64 {
	a + (b - a) * t
}

/// Spherical linear interpolation of unit quaternions.
fn slerp(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
	let product = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]).clamp(-1.0, 1.0);
	if (product - 1.0).abs() < 1e-9 {
		return a;
	}
	let denom = (1.0 - product * product).sqrt();
	let theta = product.acos();
	let w = (t * theta).sin() / denom;
	let s1 = (t * theta).cos() - product * w;
	let s2 = w;
	[a[0] * s1 + b[0] * s2, a[1] * s1 + b[1] * s2, a[2] * s1 + b[2] * s2, a[3] * s1 + b[3] * s2]
}

/// Column-major 4×4 product in f64.
fn multiply64(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
	let mut out = [0.0; 16];
	for col in 0..4 {
		for row in 0..4 {
			out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
		}
	}
	out
}

/// Recomposes a decomposed matrix.
fn recompose(d: &Decomposed) -> Matrix {
	let mut m = [0.0_f64; 16];
	m[0] = 1.0;
	m[5] = 1.0;
	m[10] = 1.0;
	m[15] = 1.0;
	for i in 0..4 {
		m[i * 4 + 3] = d.perspective[i];
	}
	for i in 0..3 {
		for j in 0..4 {
			m[12 + j] += d.translate[i] * m[i * 4 + j];
		}
	}
	let [x, y, z, w] = d.quaternion;
	let mut rotation = [0.0_f64; 16];
	// Row-major R stored column-major (m[col * 4 + row] = R[row][col]).
	rotation[0] = 1.0 - 2.0 * (y * y + z * z);
	rotation[4] = 2.0 * (x * y - z * w);
	rotation[8] = 2.0 * (x * z + y * w);
	rotation[1] = 2.0 * (x * y + z * w);
	rotation[5] = 1.0 - 2.0 * (x * x + z * z);
	rotation[9] = 2.0 * (y * z - x * w);
	rotation[2] = 2.0 * (x * z - y * w);
	rotation[6] = 2.0 * (y * z + x * w);
	rotation[10] = 1.0 - 2.0 * (x * x + y * y);
	rotation[15] = 1.0;
	m = multiply64(&m, &rotation);
	let identity = {
		let mut id = [0.0_f64; 16];
		id[0] = 1.0;
		id[5] = 1.0;
		id[10] = 1.0;
		id[15] = 1.0;
		id
	};
	if d.skew[2].abs() > 0.0 {
		let mut tmp = identity;
		tmp[2 * 4 + 1] = d.skew[2];
		m = multiply64(&m, &tmp);
	}
	if d.skew[1].abs() > 0.0 {
		let mut tmp = identity;
		tmp[2 * 4] = d.skew[1];
		m = multiply64(&m, &tmp);
	}
	if d.skew[0].abs() > 0.0 {
		let mut tmp = identity;
		tmp[4] = d.skew[0];
		m = multiply64(&m, &tmp);
	}
	for i in 0..3 {
		for j in 0..4 {
			m[i * 4 + j] *= d.scale[i];
		}
	}
	let mut out = [0.0_f32; 16];
	for (o, v) in out.iter_mut().zip(m) {
		*o = v as f32;
	}
	out
}

/// Interpolates two matrices by decomposition; `None` if either is singular.
#[must_use]
pub fn interpolate_matrices(a: &Matrix, b: &Matrix, t: f32) -> Option<Matrix> {
	let da = decompose(a)?;
	let db = decompose(b)?;
	let t = f64::from(t);
	let mut out = da;
	for i in 0..3 {
		out.translate[i] = lerp64(da.translate[i], db.translate[i], t);
		out.scale[i] = lerp64(da.scale[i], db.scale[i], t);
		out.skew[i] = lerp64(da.skew[i], db.skew[i], t);
	}
	for i in 0..4 {
		out.perspective[i] = lerp64(da.perspective[i], db.perspective[i], t);
	}
	out.quaternion = slerp(da.quaternion, db.quaternion, t);
	Some(recompose(&out))
}
