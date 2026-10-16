//! Typed native-effect CSS extensions. Geometry is relative to the reference
//! box; clocks and lifetimes are seconds. Anchor frequencies are
//! radians/second; following frequencies are Hz.
//!
//! Background grammars:
//! - `color-field(anchor(color, x y, radius [, ax ay, fx fy, px py]), ...)`
//! - `mesh-gradient(vertices(vertex(color, x y), ...), triangles(triangle(i j
//!   k), ...))`
//! - `perimeter-gradient(radius, phase-turns, color [position], ...)`
//!
//! Shape grammar: `shape-union(smoothness, round-rect(x y width height / radius
//! [/ exponent]), ...)`. Geometry uses length-percentages (including `calc()`).
//! Mesh indices and particle seeds are exact unsigned 32-bit integers.
//! Compatible topology interpolates componentwise; changes to list lengths,
//! mesh connectivity, particle kind/count/seed or dissolve seed switch
//! discretely.

use cssparser::Parser;
use stencil_color::Rgba;

use crate::{
	ColorStop, FilterFn, Image, Length, Property, Value,
	keywords::Keyword,
	values::{self, PResult, invalid},
};

/// One analytic rounded rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct RoundRect {
	/// Local x, y, width and height.
	pub rect:     [Length; 4],
	/// Uniform corner radius.
	pub radius:   Length,
	/// Superellipse exponent, in [2, 8].
	pub exponent: f32,
}
/// Smooth union shared by fill, content clipping and refraction.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeUnion {
	/// Smooth-min blending distance.
	pub smoothness: Length,
	/// Shapes in author order; no small fixed limit.
	pub shapes:     Vec<RoundRect>,
}
/// Animated color-field anchor.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorAnchor {
	/// Straight sRGB color.
	pub color:     Rgba,
	/// Local center.
	pub position:  [Length; 2],
	/// Radial influence distance.
	pub radius:    Length,
	/// Horizontal and vertical oscillation amplitude.
	pub amplitude: [Length; 2],
	/// Horizontal and vertical frequency in radians/second.
	pub frequency: [f32; 2],
	/// Horizontal and vertical phase in radians.
	pub phase:     [f32; 2],
}
/// Normalized, compact-support radial color field.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorField {
	/// Author-ordered anchors.
	pub anchors: Vec<ColorAnchor>,
}
/// One vertex of a colored mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshVertex {
	/// Straight sRGB vertex color.
	pub color:    Rgba,
	/// Local vertex coordinates.
	pub position: [Length; 2],
}
/// Explicit triangle mesh with interpolated vertex colors.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshGradient {
	/// Vertex data.
	pub vertices:  Vec<MeshVertex>,
	/// Zero-based triangle indices in painter order.
	pub triangles: Vec<[u32; 3]>,
}
/// Color stops measured clockwise around a rounded rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct PerimeterGradient {
	/// Uniform corner radius.
	pub radius: Length,
	/// Rotation in turns.
	pub phase:  f32,
	/// Ordered CSS stops.
	pub stops:  Vec<ColorStop>,
}
/// Shaped-cluster effect selected by CSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEffect {
	/// No glyph effects.
	None,
	/// Explicit progress-driven reveal.
	Reveal,
	/// Automatic text replacement morph.
	Morph,
	/// Automatic numeric text replacement.
	Numeric,
}
/// Capture transition selected by CSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotTransition {
	/// No transition.
	None,
	/// Opacity fade.
	Fade,
	/// Blurred fade.
	Blur,
	/// Leftward wipe.
	WipeLeft,
	/// Rightward wipe.
	WipeRight,
	/// Upward wipe.
	WipeUp,
	/// Downward wipe.
	WipeDown,
	/// Curved shrink into a target.
	Genie,
	/// Seeded dissolve.
	Poof,
}
/// Background extension mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundExtension {
	/// No extension.
	None,
	/// Reflect captured scene content.
	Mirror,
}
/// Seeded particle distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleKind {
	/// Soft radial burst.
	Poof,
	/// Fast luminous sparks.
	Sparks,
	/// Tumbling colored pieces.
	Confetti,
}
/// Deterministic CSS particle emitter descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct Particles {
	/// Distribution preset.
	pub kind:     ParticleKind,
	/// Stable random seed.
	pub seed:     u32,
	/// Initial burst size.
	pub count:    u32,
	/// Lifetime in seconds.
	pub lifetime: f32,
	/// Downward acceleration in CSS px/second².
	pub gravity:  f32,
}
/// Second-order target following parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Follow {
	/// Positive natural frequency in Hz.
	pub frequency: f32,
	/// Nonnegative damping ratio.
	pub damping:   f32,
	/// Signed initial response coefficient.
	pub response:  f32,
}

/// Parses finite seconds, optionally strictly positive.
pub fn time(input: &mut Parser<'_>, positive: bool) -> PResult<f32> {
	let value = values::time(input)?;
	if !value.is_finite() || value < 0.0 || (positive && value == 0.0) {
		return invalid("time must be finite and nonnegative (positive where required)");
	}
	Ok(value)
}
fn nonnegative(input: &mut Parser<'_>) -> PResult<f32> {
	let value = values::number(input)?;
	if value < 0.0 {
		return invalid("number must be nonnegative");
	}
	Ok(value)
}
fn unsigned(input: &mut Parser<'_>) -> PResult<u32> {
	// Read the integer token, rather than a rounded f32, preserving every seed
	// bit.
	input.skip_whitespace();
	let start = input.position();
	let token = input.next()?.clone();
	if matches!(token, cssparser::Token::Number { .. })
		&& let Ok(value) = input.slice_from(start).trim().parse::<u32>()
	{
		return Ok(value);
	}
	invalid("expected an unsigned 32-bit integer")
}
fn finite_calc(calc: &crate::Calc) -> bool {
	use crate::Calc as C;
	match calc {
		C::Leaf(l) => finite_length(l),
		C::Number(n) => n.is_finite(),
		C::Sum(a, b) | C::Difference(a, b) | C::Product(a, b) => finite_calc(a) && finite_calc(b),
		C::Quotient(a, b) => {
			finite_calc(a) && finite_calc(b) && !matches!(b.as_ref(), C::Number(n) if *n == 0.0)
		},
		C::Min(v) | C::Max(v) => !v.is_empty() && v.iter().all(finite_calc),
	}
}
fn finite_length(length: &Length) -> bool {
	match length {
		Length::Calc(c) => finite_calc(c),
		_ => length.split().is_some_and(|(_, v)| v.is_finite()),
	}
}
/// Whether a calculation has length dimensionality; invalid products and sums
/// fail.
fn calc_dimension(calc: &crate::Calc) -> Option<bool> {
	use crate::Calc as C;
	match calc {
		C::Leaf(_) => Some(true),
		C::Number(_) => Some(false),
		C::Sum(a, b) | C::Difference(a, b) => {
			let a = calc_dimension(a)?;
			let b = calc_dimension(b)?;
			(a == b).then_some(a)
		},
		C::Product(a, b) => {
			let a = calc_dimension(a)?;
			let b = calc_dimension(b)?;
			(!(a && b)).then_some(a || b)
		},
		C::Quotient(a, b) => {
			let a = calc_dimension(a)?;
			let b = calc_dimension(b)?;
			(!b).then_some(a)
		},
		C::Min(items) | C::Max(items) => {
			let first = calc_dimension(items.first()?)?;
			items
				.iter()
				.all(|c| calc_dimension(c) == Some(first))
				.then_some(first)
		},
	}
}
fn length(input: &mut Parser<'_>) -> PResult<Length> {
	let state = input.state();
	let token = input.next()?.clone();
	let length = if let cssparser::Token::Function(name) = token {
		let name = name.to_ascii_lowercase();
		if !matches!(name.as_str(), "calc" | "min" | "max" | "clamp") {
			return invalid("expected a length calculation");
		}
		let calc = input.parse_nested_block(|i| values::math_fn(&name, i))?;
		if calc_dimension(&calc) != Some(true) || !finite_calc(&calc) {
			return invalid("invalid dimensions or nonfinite length calculation");
		}
		Length::from_calc(calc)
	} else {
		input.reset(&state);
		values::length(input, false)?
	};
	if !finite_length(&length) {
		return invalid("length must be finite");
	}
	Ok(length)
}
fn positive_length(input: &mut Parser<'_>, strict: bool) -> PResult<Length> {
	let length = length(input)?;
	if length
		.split()
		.is_some_and(|(_, n)| n < 0.0 || (strict && n == 0.0))
	{
		return invalid("length must be nonnegative (positive where required)");
	}
	Ok(length)
}
fn pair(input: &mut Parser<'_>) -> PResult<[Length; 2]> {
	Ok([length(input)?, length(input)?])
}
fn numbers(input: &mut Parser<'_>) -> PResult<[f32; 2]> {
	Ok([values::number(input)?, values::number(input)?])
}
fn rect(input: &mut Parser<'_>) -> PResult<[Length; 4]> {
	Ok([
		length(input)?,
		length(input)?,
		positive_length(input, false)?,
		positive_length(input, false)?,
	])
}
fn none(input: &mut Parser<'_>) -> bool {
	input.try_parse(|i| i.expect_ident_matching("none")).is_ok()
}
fn shape(input: &mut Parser<'_>) -> PResult<ShapeUnion> {
	input.expect_function_matching("shape-union")?;
	input.parse_nested_block(|i| {
		let smoothness = positive_length(i, false)?;
		i.expect_comma()?;
		let shapes = i.parse_comma_separated(|i| {
			i.expect_function_matching("round-rect")?;
			i.parse_nested_block(|i| {
				let rect = rect(i)?;
				i.expect_delim('/')?;
				let radius = positive_length(i, false)?;
				let exponent = if i.try_parse(|i| i.expect_delim('/')).is_ok() {
					values::number(i)?
				} else {
					2.0
				};
				if !(2.0..=8.0).contains(&exponent) {
					return invalid("round-rect exponent must be in [2, 8]");
				}
				Ok(RoundRect { rect, radius, exponent })
			})
		})?;
		if shapes.is_empty() {
			return invalid("shape-union needs a shape");
		}
		Ok(ShapeUnion { smoothness, shapes })
	})
}
/// Parses native extension longhands.
pub fn property(property: Property, input: &mut Parser<'_>) -> PResult<Value> {
	use Property as P;
	Ok(match property {
		P::StencilCaretAnimation => {
			Value::CaretAnimation(if let Ok(name) = input.try_parse(values::ident_lower) {
				match name.as_str() {
					"auto" => None,
					"blink" => Some([0.5, 0.5, 0.0]),
					"breathe" => Some([0.68, 0.32, 0.07]),
					"steady" => Some([0.5, 0.0, 0.0]),
					_ => return invalid("unknown caret animation"),
				}
			} else {
				input.expect_function_matching("caret")?;
				Some(input.parse_nested_block(|i| {
					let on = time(i, true)?;
					i.expect_comma()?;
					let off = time(i, false)?;
					i.expect_comma()?;
					Ok([on, off, time(i, false)?])
				})?)
			})
		},
		P::StencilShape => Value::ShapeUnion(if none(input) {
			None
		} else {
			Some(shape(input)?)
		}),
		P::StencilProgress => Value::Number(values::number(input)?),
		P::StencilTime => {
			let t = values::time(input)?;
			if !t.is_finite() {
				return invalid("time must be finite");
			}
			Value::Time(t)
		},
		P::StencilTextStagger => Value::Number(nonnegative(input)?),
		P::StencilTextOffset | P::StencilFollowTarget => Value::LengthPair(pair(input)?),
		P::StencilTextScale => Value::NumberPair(numbers(input)?),
		P::StencilTextBlur => Value::Length(positive_length(input, false)?),
		P::StencilTextDuration | P::StencilSnapshotDuration => Value::Time(time(input, false)?),
		P::StencilSnapshotTarget => Value::Rect(rect(input)?),
		P::StencilTextEffect => Value::TextEffect(match values::ident_lower(input)?.as_str() {
			"none" => TextEffect::None,
			"reveal" => TextEffect::Reveal,
			"morph" => TextEffect::Morph,
			"numeric" => TextEffect::Numeric,
			_ => return invalid("unknown text effect"),
		}),
		P::StencilSnapshotTransition => {
			Value::SnapshotTransition(match values::ident_lower(input)?.as_str() {
				"none" => SnapshotTransition::None,
				"fade" => SnapshotTransition::Fade,
				"blur" => SnapshotTransition::Blur,
				"wipe-left" => SnapshotTransition::WipeLeft,
				"wipe-right" => SnapshotTransition::WipeRight,
				"wipe-up" => SnapshotTransition::WipeUp,
				"wipe-down" => SnapshotTransition::WipeDown,
				"genie" => SnapshotTransition::Genie,
				"poof" => SnapshotTransition::Poof,
				_ => return invalid("unknown snapshot transition"),
			})
		},
		P::StencilBackgroundExtension => {
			Value::BackgroundExtension(match values::ident_lower(input)?.as_str() {
				"none" => BackgroundExtension::None,
				"mirror" => BackgroundExtension::Mirror,
				_ => return invalid("unknown background extension"),
			})
		},
		P::StencilParticles => Value::Particles(if none(input) {
			None
		} else {
			input.expect_function_matching("particles")?;
			Some(input.parse_nested_block(|i| {
				let kind = match values::ident_lower(i)?.as_str() {
					"poof" => ParticleKind::Poof,
					"sparks" => ParticleKind::Sparks,
					"confetti" => ParticleKind::Confetti,
					_ => return invalid("unknown particle distribution"),
				};
				i.expect_comma()?;
				let seed = unsigned(i)?;
				i.expect_comma()?;
				let count = unsigned(i)?;
				let lifetime = if i.try_parse(|i| i.expect_comma()).is_ok() {
					time(i, true)?
				} else {
					1.0
				};
				let gravity = if i.try_parse(|i| i.expect_comma()).is_ok() {
					values::number(i)?
				} else {
					120.0
				};
				Ok(Particles { kind, seed, count, lifetime, gravity })
			})?)
		}),
		P::StencilFollow => Value::Follow(if none(input) {
			None
		} else {
			input.expect_function_matching("follow")?;
			Some(input.parse_nested_block(|i| {
				let frequency = nonnegative(i)?;
				if frequency == 0.0 {
					return invalid("follow frequency must be positive");
				}
				Ok(Follow { frequency, damping: nonnegative(i)?, response: values::number(i)? })
			})?)
		}),
		P::StencilSquash => {
			let n = values::number(input)?;
			if !(0.0..=0.15).contains(&n) {
				return invalid("squash must be in [0, 0.15]");
			}
			Value::Number(n)
		},
		P::StencilDescendantAnimationDelay => {
			if none(input) {
				Value::Keyword(Keyword::None)
			} else {
				let t = values::time(input)?;
				if !t.is_finite() {
					return invalid("time must be finite");
				}
				Value::Time(t)
			}
		},
		_ => return invalid("not a native effect property"),
	})
}
/// Parses native filter function bodies.
pub fn filter(name: &str, i: &mut Parser<'_>) -> PResult<FilterFn> {
	Ok(match name {
		"analytic-lens" => {
			let band = positive_length(i, true)?;
			i.expect_comma()?;
			let strength = [length(i)?, length(i)?, length(i)?];
			let pre_blur = if i.try_parse(|i| i.expect_comma()).is_ok() {
				positive_length(i, false)?
			} else {
				Length::ZERO
			};
			FilterFn::AnalyticLens { band, strength, pre_blur }
		},
		"ripple" => {
			let center = pair(i)?;
			i.expect_comma()?;
			let amplitude = length(i)?;
			i.expect_comma()?;
			let frequency = nonnegative(i)?;
			i.expect_comma()?;
			let decay = nonnegative(i)?;
			i.expect_comma()?;
			let speed = nonnegative(i)?;
			FilterFn::Ripple { center, amplitude, frequency, decay, speed }
		},
		"monochrome" => {
			// Absent, the ink is currentColor, as `currentColor` itself is.
			let ink = i.try_parse(values::color_or_current).ok().flatten();
			let knockout = i.try_parse(nonnegative).unwrap_or(1.0);
			if knockout > 1.0 {
				return invalid("monochrome knockout must be in [0, 1]");
			}
			let stroke = if i.is_exhausted() {
				Length::ZERO
			} else {
				positive_length(i, false)?
			};
			FilterFn::Monochrome { ink, knockout, stroke }
		},
		"color-matrix" => {
			let mut rows = [[0.0; 5]; 4];
			for row in &mut rows {
				for entry in row {
					*entry = values::number(i)?;
				}
			}
			FilterFn::ColorMatrix(rows)
		},
		"variable-blur" => {
			let sigma = positive_length(i, false)?;
			i.expect_comma()?;
			let mask = values::image(i)?;
			if matches!(mask, Image::None) {
				return invalid("variable-blur requires a gradient or URL mask");
			}
			FilterFn::VariableBlur { sigma, mask: Box::new(mask) }
		},
		"snapshot-warp" => {
			let progress = values::number(i)?;
			i.expect_comma()?;
			let target = rect(i)?;
			let curvature = if i.try_parse(|i| i.expect_comma()).is_ok() {
				values::number(i)?
			} else {
				0.35
			};
			FilterFn::SnapshotWarp { progress, target, curvature }
		},
		"dissolve" => {
			let progress = values::number(i)?;
			let seed = if i.try_parse(|i| i.expect_comma()).is_ok() {
				unsigned(i)?
			} else {
				0
			};
			FilterFn::Dissolve { progress, seed }
		},
		_ => return invalid(format!("unsupported filter function `{name}()`")),
	})
}
/// Parses native image function bodies.
pub fn image(name: &str, i: &mut Parser<'_>) -> PResult<Image> {
	Ok(match name {
		"color-field" => {
			let anchors = i.parse_comma_separated(|i| {
				i.expect_function_matching("anchor")?;
				i.parse_nested_block(|i| {
					let color = values::color(i)?;
					i.expect_comma()?;
					let position = pair(i)?;
					i.expect_comma()?;
					let radius = positive_length(i, true)?;
					let (amplitude, frequency, phase) = if i.try_parse(|i| i.expect_comma()).is_ok() {
						let amplitude = pair(i)?;
						i.expect_comma()?;
						let frequency = numbers(i)?;
						i.expect_comma()?;
						(amplitude, frequency, numbers(i)?)
					} else {
						([Length::ZERO, Length::ZERO], [0.0; 2], [0.0; 2])
					};
					Ok(ColorAnchor { color, position, radius, amplitude, frequency, phase })
				})
			})?;
			if anchors.is_empty() {
				return invalid("color-field needs an anchor");
			}
			Image::ColorField(ColorField { anchors })
		},
		"mesh-gradient" => {
			i.expect_function_matching("vertices")?;
			let vertices = i.parse_nested_block(|i| {
				i.parse_comma_separated(|i| {
					i.expect_function_matching("vertex")?;
					i.parse_nested_block(|i| {
						let color = values::color(i)?;
						i.expect_comma()?;
						Ok(MeshVertex { color, position: pair(i)? })
					})
				})
			})?;
			i.expect_comma()?;
			i.expect_function_matching("triangles")?;
			let triangles = i.parse_nested_block(|i| {
				i.parse_comma_separated(|i| {
					i.expect_function_matching("triangle")?;
					i.parse_nested_block(|i| Ok([unsigned(i)?, unsigned(i)?, unsigned(i)?]))
				})
			})?;
			if vertices.len() < 3
				|| triangles.is_empty()
				|| triangles.iter().any(|t| {
					t.iter().any(|&n| n as usize >= vertices.len())
						|| t[0] == t[1]
						|| t[1] == t[2]
						|| t[0] == t[2]
				}) {
				return invalid("mesh needs >=3 vertices and valid, distinct triangle indices");
			}
			Image::Mesh(MeshGradient { vertices, triangles })
		},
		"perimeter-gradient" => {
			let radius = positive_length(i, false)?;
			i.expect_comma()?;
			let phase = values::number(i)?;
			i.expect_comma()?;
			let stops = values::color_stops(i)?;
			if stops
				.iter()
				.filter_map(|stop| stop.position.as_ref())
				.any(|p| !finite_length(p))
			{
				return invalid("perimeter stop positions must be finite");
			}
			Image::Perimeter(PerimeterGradient { radius, phase, stops })
		},
		_ => return invalid("unknown native image function"),
	})
}
