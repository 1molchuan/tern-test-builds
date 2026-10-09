//! Component interpolation for native effect payloads; topology changes are
//! discrete.
use crate::{
	ColorAnchor, ColorField, ColorStop, FilterFn, Follow, Image, MeshGradient, MeshVertex,
	Particles, PerimeterGradient, RoundRect, ShapeUnion, Value,
	interpolate::{lerp_color, lerp_length},
	values::lerp,
};

fn lengths<const N: usize>(
	a: &[crate::Length; N],
	b: &[crate::Length; N],
	t: f32,
) -> [crate::Length; N] {
	std::array::from_fn(|i| lerp_length(&a[i], &b[i], t))
}
fn numbers<const N: usize>(a: &[f32; N], b: &[f32; N], t: f32) -> [f32; N] {
	std::array::from_fn(|i| lerp(a[i], b[i], t))
}
/// Interpolates native longhand payloads.
pub fn value(a: &Value, b: &Value, t: f32) -> Option<Value> {
	use Value as V;
	Some(match (a, b) {
		(V::CaretAnimation(Some(a)), V::CaretAnimation(Some(b))) => {
			V::CaretAnimation(Some(numbers(a, b, t)))
		},
		(V::Time(a), V::Time(b)) => V::Time(lerp(*a, *b, t)),
		(V::LengthPair(a), V::LengthPair(b)) => V::LengthPair(lengths(a, b, t)),
		(V::NumberPair(a), V::NumberPair(b)) => V::NumberPair(numbers(a, b, t)),
		(V::Rect(a), V::Rect(b)) => V::Rect(lengths(a, b, t)),
		(V::ShapeUnion(Some(a)), V::ShapeUnion(Some(b))) if a.shapes.len() == b.shapes.len() => {
			V::ShapeUnion(Some(ShapeUnion {
				smoothness: lerp_length(&a.smoothness, &b.smoothness, t),
				shapes:     a
					.shapes
					.iter()
					.zip(&b.shapes)
					.map(|(a, b)| RoundRect {
						rect:     lengths(&a.rect, &b.rect, t),
						radius:   lerp_length(&a.radius, &b.radius, t),
						exponent: lerp(a.exponent, b.exponent, t),
					})
					.collect(),
			}))
		},
		(V::Follow(Some(a)), V::Follow(Some(b))) => V::Follow(Some(Follow {
			frequency: lerp(a.frequency, b.frequency, t),
			damping:   lerp(a.damping, b.damping, t),
			response:  lerp(a.response, b.response, t),
		})),
		(V::Particles(Some(a)), V::Particles(Some(b)))
			if a.kind == b.kind && a.seed == b.seed && a.count == b.count =>
		{
			V::Particles(Some(Particles {
				kind:     a.kind,
				seed:     a.seed,
				count:    a.count,
				lifetime: lerp(a.lifetime, b.lifetime, t),
				gravity:  lerp(a.gravity, b.gravity, t),
			}))
		},
		(V::Images(a), V::Images(b)) if a.len() == b.len() => V::Images(
			a.iter()
				.zip(b.iter())
				.map(|(a, b)| image(a, b, t))
				.collect::<Option<_>>()?,
		),
		_ => return (a == b).then(|| a.clone()),
	})
}
fn stops(a: &[ColorStop], b: &[ColorStop], t: f32) -> Option<Vec<ColorStop>> {
	if a.len() != b.len() {
		return None;
	}
	a.iter()
		.zip(b)
		.map(|(a, b)| {
			Some(ColorStop {
				color:    lerp_color(a.color, b.color, t),
				position: match (&a.position, &b.position) {
					(Some(a), Some(b)) => Some(lerp_length(a, b, t)),
					(None, None) => None,
					_ => return None,
				},
			})
		})
		.collect()
}
/// Interpolates compatible image topology, including variable-blur gradient
/// masks.
pub fn image(a: &Image, b: &Image, t: f32) -> Option<Image> {
	Some(match (a, b) {
		(Image::ColorField(a), Image::ColorField(b)) if a.anchors.len() == b.anchors.len() => {
			Image::ColorField(ColorField {
				anchors: a
					.anchors
					.iter()
					.zip(&b.anchors)
					.map(|(a, b)| ColorAnchor {
						color:     lerp_color(a.color, b.color, t),
						position:  lengths(&a.position, &b.position, t),
						radius:    lerp_length(&a.radius, &b.radius, t),
						amplitude: lengths(&a.amplitude, &b.amplitude, t),
						frequency: numbers(&a.frequency, &b.frequency, t),
						phase:     numbers(&a.phase, &b.phase, t),
					})
					.collect(),
			})
		},
		(Image::Mesh(a), Image::Mesh(b))
			if a.vertices.len() == b.vertices.len() && a.triangles == b.triangles =>
		{
			Image::Mesh(MeshGradient {
				vertices:  a
					.vertices
					.iter()
					.zip(&b.vertices)
					.map(|(a, b)| MeshVertex {
						color:    lerp_color(a.color, b.color, t),
						position: lengths(&a.position, &b.position, t),
					})
					.collect(),
				triangles: a.triangles.clone(),
			})
		},
		(Image::Perimeter(a), Image::Perimeter(b)) => Image::Perimeter(PerimeterGradient {
			radius: lerp_length(&a.radius, &b.radius, t),
			phase:  lerp(a.phase, b.phase, t),
			stops:  stops(&a.stops, &b.stops, t)?,
		}),
		(Image::Linear(a), Image::Linear(b)) if a.repeating == b.repeating => {
			Image::Linear(crate::LinearGradient {
				direction: match (a.direction, b.direction) {
					(crate::LinearDirection::Angle(a), crate::LinearDirection::Angle(b)) => {
						crate::LinearDirection::Angle(lerp(a, b, t))
					},
					(a, b) if a == b => a,
					_ => return None,
				},
				stops:     stops(&a.stops, &b.stops, t)?,
				repeating: a.repeating,
			})
		},
		(Image::Radial(a), Image::Radial(b)) if a.repeating == b.repeating && a.shape == b.shape => {
			Image::Radial(crate::RadialGradient {
				shape:     a.shape,
				repeating: a.repeating,
				stops:     stops(&a.stops, &b.stops, t)?,
				position:  crate::Position {
					x: lerp_length(&a.position.x, &b.position.x, t),
					y: lerp_length(&a.position.y, &b.position.y, t),
				},
				size:      match (&a.size, &b.size) {
					(crate::RadialSize::Circle(a), crate::RadialSize::Circle(b)) => {
						crate::RadialSize::Circle(lerp_length(a, b, t))
					},
					(crate::RadialSize::Ellipse(ax, ay), crate::RadialSize::Ellipse(bx, by)) => {
						crate::RadialSize::Ellipse(lerp_length(ax, bx, t), lerp_length(ay, by, t))
					},
					(a, b) if a == b => a.clone(),
					_ => return None,
				},
			})
		},
		_ => return (a == b).then(|| a.clone()),
	})
}
/// Interpolates every numeric and length component without reordering filters.
pub fn filter(a: &FilterFn, b: &FilterFn, t: f32) -> Option<FilterFn> {
	use FilterFn as F;
	Some(match (a, b) {
		(
			F::AnalyticLens { band: a, strength: sa, pre_blur: pa },
			F::AnalyticLens { band: b, strength: sb, pre_blur: pb },
		) => F::AnalyticLens {
			band:     lerp_length(a, b, t),
			strength: lengths(sa, sb, t),
			pre_blur: lerp_length(pa, pb, t),
		},
		(
			F::Ripple { center: ca, amplitude: aa, frequency: fa, decay: da, speed: sa },
			F::Ripple { center: cb, amplitude: ab, frequency: fb, decay: db, speed: sb },
		) => F::Ripple {
			center:    lengths(ca, cb, t),
			amplitude: lerp_length(aa, ab, t),
			frequency: lerp(*fa, *fb, t),
			decay:     lerp(*da, *db, t),
			speed:     lerp(*sa, *sb, t),
		},
		(F::ColorMatrix(a), F::ColorMatrix(b)) => {
			F::ColorMatrix(std::array::from_fn(|i| numbers(&a[i], &b[i], t)))
		},
		(
			F::Monochrome { ink: a, knockout: ka, stroke: sa },
			F::Monochrome { ink: b, knockout: kb, stroke: sb },
		) if a.is_some() == b.is_some() => F::Monochrome {
			ink:      (*a)
				.zip(*b)
				.map(|(a, b)| crate::interpolate::lerp_color(a, b, t)),
			knockout: lerp(*ka, *kb, t),
			stroke:   lerp_length(sa, sb, t),
		},
		(F::VariableBlur { sigma: a, mask: ma }, F::VariableBlur { sigma: b, mask: mb }) => {
			F::VariableBlur { sigma: lerp_length(a, b, t), mask: Box::new(image(ma, mb, t)?) }
		},
		(
			F::SnapshotWarp { progress: a, target: ta, curvature: ca },
			F::SnapshotWarp { progress: b, target: tb, curvature: cb },
		) => F::SnapshotWarp {
			progress:  lerp(*a, *b, t),
			target:    lengths(ta, tb, t),
			curvature: lerp(*ca, *cb, t),
		},
		(F::Dissolve { progress: a, seed: sa }, F::Dissolve { progress: b, seed: sb })
			if sa == sb =>
		{
			F::Dissolve { progress: lerp(*a, *b, t), seed: *sa }
		},
		_ => return (a == b).then(|| a.clone()),
	})
}
