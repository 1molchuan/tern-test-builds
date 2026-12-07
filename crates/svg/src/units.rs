//! SVG numeric grammars and conversions between viewport and user coordinates.

use std::{f32::consts::SQRT_2, fmt, ptr};

use stencil_css::{
	CH_EM, FilterFn, Keyword as K, Length, Position, Property as P, Value, svg::parse_presentation,
};
use stencil_math::{Affine2, Rect, Size, Vec2};
use stencil_path::Scanner;

use crate::{
	eval::{self, Style},
	tree::{Align, PreserveAspectRatio},
};

/// Metrics of the first available font, expressed as fractions of one em.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontLengthMetrics {
	/// The height of the lowercase x.
	pub x_height:          Option<f32>,
	/// The advance of U+0030 DIGIT ZERO.
	pub zero_advance:      Option<f32>,
	/// The height of capital letters.
	pub cap_height:        Option<f32>,
	/// The advance of U+6C34, the water ideograph.
	pub water_advance:     Option<f32>,
	/// The sum of ascent, descent and line gap.
	pub line_height:       Option<f32>,
	/// Whether automatic optical sizing can vary the metrics with font size.
	pub uses_optical_size: bool,
}

/// The viewport and typography used to resolve lengths in SVG user units.
#[derive(Clone, Copy)]
pub struct UnitsContext<'a> {
	/// The current SVG viewport, expressed in user units.
	pub viewport:       Size,
	/// User units in one inch.
	pub dpi:            f32,
	/// The current font size.
	pub font_size:      f32,
	/// The document root's font size.
	pub root_font_size: f32,
	/// X-height to use when no font metrics are supplied.
	pub x_height:       f32,
	/// The element's style, consulted only when a length needs it.
	pub font_style:     Option<&'a dyn Style>,
	/// The root's style, consulted only when resolving `rlh`.
	pub root_style:     Option<&'a dyn Style>,
}

impl fmt::Debug for UnitsContext<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("UnitsContext")
			.field("viewport", &self.viewport)
			.field("dpi", &self.dpi)
			.field("font_size", &self.font_size)
			.field("root_font_size", &self.root_font_size)
			.field("x_height", &self.x_height)
			.finish_non_exhaustive()
	}
}

impl PartialEq for UnitsContext<'_> {
	fn eq(&self, other: &Self) -> bool {
		let same = |a: Option<&dyn Style>, b: Option<&dyn Style>| match (a, b) {
			(Some(a), Some(b)) => ptr::eq(a, b),
			(None, None) => true,
			_ => false,
		};
		self.viewport == other.viewport
			&& self.dpi == other.dpi
			&& self.font_size == other.font_size
			&& self.root_font_size == other.root_font_size
			&& self.x_height == other.x_height
			&& same(self.font_style, other.font_style)
			&& same(self.root_style, other.root_style)
	}
}

impl UnitsContext<'_> {
	/// The cacheable scalar bases, without borrowed styles.
	pub(crate) const fn without_styles(self) -> UnitsContext<'static> {
		UnitsContext {
			viewport:       self.viewport,
			dpi:            self.dpi,
			font_size:      self.font_size,
			root_font_size: self.root_font_size,
			x_height:       self.x_height,
			font_style:     None,
			root_style:     None,
		}
	}

	/// Removes the current source while retaining the document root's style.
	pub(crate) const fn without_font_style(mut self) -> Self {
		self.font_style = None;
		self
	}

	/// Returns the `ch` basis, using the first available font if available.
	pub(crate) fn ch(&self) -> f32 {
		self.font_metric(|metrics| metrics.zero_advance, CH_EM)
	}

	fn font_metric(
		&self,
		metric: impl FnOnce(FontLengthMetrics) -> Option<f32>,
		fallback: f32,
	) -> f32 {
		self.font_style.map_or(fallback * self.font_size, |style| {
			metric(style.font_length_metrics()).unwrap_or(fallback) * style.font_size()
		})
	}

	fn line_height(style: Option<&dyn Style>, size: f32) -> f32 {
		const FALLBACK: f32 = 1.2;
		style.map_or(size * FALLBACK, |style| {
			eval::line_height(style).unwrap_or_else(|| {
				style.font_size() * style.font_length_metrics().line_height.unwrap_or(FALLBACK)
			})
		})
	}

	fn logical_viewport(&self) -> [f32; 2] {
		let vertical = self
			.font_style
			.is_some_and(|style| eval::writing_mode(style) != eval::WritingMode::HorizontalTb);
		let Size { w, h } = self.viewport;
		if vertical { [h, w] } else { [w, h] }
	}

	// Dependencies beyond the scalar bases for a host using fallback font
	// metrics. Looking up a key must never acquire a font backend.
	pub(crate) fn fallback_style_basis(&self, value: &str) -> Option<f32> {
		let value = trim_number(value);
		let suffix = value
			.as_bytes()
			.iter()
			.rev()
			.take_while(|b| b.is_ascii_alphabetic())
			.count();
		let unit = &value.as_bytes()[value.len() - suffix..];
		if unit.eq_ignore_ascii_case(b"vi") {
			Some(self.logical_viewport()[0])
		} else if unit.eq_ignore_ascii_case(b"vb") {
			Some(self.logical_viewport()[1])
		} else if unit.eq_ignore_ascii_case(b"lh") {
			self.font_style.and_then(eval::line_height)
		} else if unit.eq_ignore_ascii_case(b"rlh") {
			self.root_style.and_then(eval::line_height)
		} else {
			None
		}
	}

	/// The viewport diagonal normalized so a square's diagonal equals its width.
	pub fn diag(&self) -> f32 {
		self.viewport.w.hypot(self.viewport.h) / SQRT_2
	}

	/// Reference length used to resolve a percentage on the given axis.
	pub(crate) fn percent_base(&self, axis: Axis) -> f32 {
		match axis {
			Axis::X => self.viewport.w,
			Axis::Y => self.viewport.h,
			Axis::Other => self.diag(),
		}
	}
}

/// The reference dimension for percentage lengths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
	/// The viewport width.
	X,
	/// The viewport height.
	Y,
	/// The normalized viewport diagonal.
	Other,
}

/// Resolves an SVG length into current user units.
pub fn parse_length(s: &str, axis: Axis, ctx: &UnitsContext) -> Option<f32> {
	let (n, unit) = dimension(s)?;
	length(n, unit, axis, ctx)
}

/// Resolves bare numbers and percentages against the supplied bounding-box
/// dimension in object-bounding-box coordinates, or resolves an ordinary
/// user-space length.
pub fn parse_length_or_pct_bbox(
	s: &str,
	bbox_len: f32,
	axis: Axis,
	ctx: &UnitsContext,
	object_bbox: bool,
) -> Option<f32> {
	let (n, unit) = dimension(s)?;
	if object_bbox {
		match unit {
			"" => return finite(n * bbox_len),
			"%" => return finite(n / 100.0 * bbox_len),
			_ => {},
		}
	}
	length(n, unit, axis, ctx)
}

fn length(n: f32, unit: &str, axis: Axis, ctx: &UnitsContext) -> Option<f32> {
	// Units are ASCII identifiers. Lowercase on the stack, preserving the
	// distinction between a number and a unitless percentage reference.
	let mut lower = [0; 4];
	let bytes = lower.get_mut(..unit.len())?;
	bytes.copy_from_slice(unit.as_bytes());
	bytes.make_ascii_lowercase();
	finite(match bytes as &[u8] {
		b"" | b"px" => n,
		b"pt" => n / 72.0 * ctx.dpi,
		b"pc" => n / 6.0 * ctx.dpi,
		b"mm" => n / 25.4 * ctx.dpi,
		b"q" => n / 101.6 * ctx.dpi,
		b"cm" => n / 2.54 * ctx.dpi,
		b"in" => n * ctx.dpi,
		b"em" => n * ctx.font_size,
		b"ex" => {
			let height = if ctx.font_style.is_some() {
				ctx.font_metric(|metrics| metrics.x_height, CH_EM)
			} else {
				ctx.x_height
			};
			n * height
		},
		b"ch" => n * ctx.ch(),
		b"cap" => n * ctx.font_metric(|metrics| metrics.cap_height, 1.0),
		b"ic" => n * ctx.font_metric(|metrics| metrics.water_advance, 1.0),
		b"lh" => n * UnitsContext::line_height(ctx.font_style, ctx.font_size),
		b"rem" => n * ctx.root_font_size,
		b"rlh" => n * UnitsContext::line_height(ctx.root_style, ctx.root_font_size),
		b"%" => n / 100.0 * ctx.percent_base(axis),
		b"vw" => n / 100.0 * ctx.viewport.w,
		b"vh" => n / 100.0 * ctx.viewport.h,
		b"vi" => n / 100.0 * ctx.logical_viewport()[0],
		b"vb" => n / 100.0 * ctx.logical_viewport()[1],
		b"vmin" => n / 100.0 * ctx.viewport.w.min(ctx.viewport.h),
		b"vmax" => n / 100.0 * ctx.viewport.w.max(ctx.viewport.h),
		_ => return None,
	})
}

/// Parses a single finite SVG number.
pub fn parse_number(s: &str) -> Option<f32> {
	let (n, unit) = dimension(s)?;
	unit.is_empty().then_some(n)
}

/// Parses the valid prefix of an SVG comma- or whitespace-separated number
/// list.
pub fn parse_number_list(s: &str) -> Vec<f32> {
	let mut out = Vec::new();
	let _ = scan_list(s, false, |n, _| {
		out.push(n);
		Some(())
	});
	out
}

/// Parses and resolves the valid prefix of an SVG length list.
pub fn parse_length_list(s: &str, axis: Axis, ctx: &UnitsContext) -> Vec<f32> {
	let mut out = Vec::new();
	let _ = scan_list(s, true, |n, unit| {
		out.push(length(n, unit, axis, ctx)?);
		Some(())
	});
	out
}

/// Parses a number or percentage and clamps it to the legal opacity range.
pub fn parse_opacity(s: &str) -> Option<f32> {
	let (n, unit) = dimension(s)?;
	Some(
		match unit {
			"" => n,
			"%" => n / 100.0,
			_ => return None,
		}
		.clamp(0.0, 1.0),
	)
}

/// Parses an SVG angle, expressed in degrees when no unit is specified.
pub fn parse_angle_deg(s: &str) -> Option<f32> {
	let (n, unit) = dimension(s)?;
	finite(if unit.is_empty() || unit.eq_ignore_ascii_case("deg") {
		n
	} else if unit.eq_ignore_ascii_case("rad") {
		n.to_degrees()
	} else if unit.eq_ignore_ascii_case("grad") {
		n * 0.9
	} else if unit.eq_ignore_ascii_case("turn") {
		n * 360.0
	} else {
		return None;
	})
}

/// Parses a presentation value using CSS first, then legacy SVG syntax that
/// needs user units.
pub(crate) fn parse_presentation_value(
	property: P,
	raw: &str,
	units: &UnitsContext,
) -> Option<Value> {
	parse_presentation(property, raw).or_else(|| {
		let raw = trim_number(raw);
		let single_length =
			|axis| parse_length(raw, axis, units).map(|p| Value::Length(Length::Px(p)));
		match property {
			P::Width | P::Rx => single_length(Axis::X),
			P::Height | P::Ry => single_length(Axis::Y),
			P::StrokeWidth | P::StrokeDashoffset | P::LetterSpacing | P::WordSpacing => {
				single_length(Axis::Other)
			},
			P::FontSize | P::BaselineShift => {
				if let Some(percent) = raw.strip_suffix('%').and_then(parse_number) {
					Some(Value::Length(Length::Percent(percent)))
				} else {
					single_length(Axis::Other)
				}
			},
			P::StrokeDasharray => {
				let mut lengths = Vec::new();
				scan_list(raw, true, |n, unit| {
					lengths.push(Length::Px(length(n, unit, Axis::Other, units)?));
					Some(())
				})?;
				Some(Value::Dashes(lengths))
			},
			P::Opacity | P::FillOpacity | P::StrokeOpacity | P::StopOpacity | P::FloodOpacity => {
				parse_opacity(raw).map(Value::Number)
			},
			P::PointerEvents => [
				"visiblepainted",
				"visiblefill",
				"visiblestroke",
				"painted",
				"fill",
				"stroke",
				"bounding-box",
			]
			.into_iter()
			.find(|mode| raw.eq_ignore_ascii_case(mode))
			.map(Value::Ident),
			P::ClipPath | P::MaskImage | P::MarkerStart | P::MarkerMid | P::MarkerEnd => {
				parse_url_id(raw).map(|id| Value::Url(format!("#{id}")))
			},
			P::Filter => {
				parse_url_id(raw).map(|id| Value::Filters(vec![FilterFn::Url(format!("#{id}"))]))
			},
			P::ShapeRendering | P::ImageRendering if raw.eq_ignore_ascii_case("crispEdges") => {
				Some(Value::Keyword(K::CrispEdges))
			},
			P::ImageRendering if raw.eq_ignore_ascii_case("optimizeSpeed") => {
				Some(Value::Keyword(K::OptimizeSpeed))
			},
			P::ImageRendering if raw.eq_ignore_ascii_case("optimizeQuality") => {
				Some(Value::Ident("optimizequality"))
			},
			P::TransformOrigin => {
				let mut parts = raw.split_ascii_whitespace();
				let x = parse_length(parts.next()?, Axis::X, units)?;
				let y = parts
					.next()
					.map_or(Some(units.viewport.h * 0.5), |y| parse_length(y, Axis::Y, units))?;
				parts
					.next()
					.is_none()
					.then_some(Value::Position(Position { x: Length::Px(x), y: Length::Px(y) }))
			},
			_ => None,
		}
	})
}

fn finite(n: f32) -> Option<f32> {
	n.is_finite().then_some(n)
}

fn dimension(s: &str) -> Option<(f32, &str)> {
	let s = trim_number(s);
	let (value, end) = number_token(s)?;
	Some((value, &s[end..]))
}

fn trim_number(s: &str) -> &str {
	let s = s.trim_ascii();
	let bytes = s.as_bytes();
	let may_be_space = |b: &u8| !b.is_ascii() || *b == b'\x0b';
	if bytes.first().is_some_and(may_be_space) || bytes.last().is_some_and(may_be_space) {
		// Preserve the original Unicode whitespace accepted at the edges.
		s.trim()
	} else {
		s
	}
}

fn number_token(s: &str) -> Option<(f32, usize)> {
	// The caller chooses which leading whitespace is accepted. A number
	// list, for example, does not allow form feed between SVG tokens.
	if !matches!(s.as_bytes().first(), Some(b'+' | b'-' | b'.' | b'0'..=b'9')) {
		return None;
	}
	let mut scanner = Scanner { b: s.as_bytes(), i: 0 };
	let value = scanner.number()?;
	// The path scanner also consumes separators. Keep those in the suffix so
	// the caller can check units and separators under its own grammar.
	let consumed = s[..scanner.i].trim_ascii_end();
	let token = consumed
		.strip_suffix(',')
		.map_or(consumed, str::trim_ascii_end);
	Some((value, token.len()))
}

fn scan_list(
	mut s: &str,
	units: bool,
	mut accept: impl FnMut(f32, &str) -> Option<()>,
) -> Option<()> {
	s = s.trim_start_matches(svg_space);
	while !s.is_empty() {
		let (n, end) = number_token(s)?;
		s = &s[end..];
		let unit_end = if units && s.starts_with('%') {
			1
		} else {
			s.bytes().take_while(u8::is_ascii_alphabetic).count()
		};
		if !units && unit_end != 0 {
			return None;
		}
		let unit = &s[..unit_end];
		s = &s[unit_end..];
		let trimmed = s.trim_start_matches(svg_space);
		if trimmed.len() == s.len()
			&& !matches!(s.as_bytes().first(), None | Some(b',' | b'+' | b'-' | b'.'))
		{
			return None;
		}
		accept(n, unit)?;
		s = trimmed;
		if let Some(rest) = s.strip_prefix(',') {
			s = rest.trim_start_matches(svg_space);
			if s.is_empty() {
				return None;
			}
		}
	}
	Some(())
}

const fn svg_space(c: char) -> bool {
	matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn numbers<const N: usize>(s: &str) -> Option<([f32; N], usize)> {
	let mut out = [0.0; N];
	let mut len = 0;
	scan_list(s, false, |n, _| {
		*out.get_mut(len)? = n;
		len += 1;
		Some(())
	})?;
	Some((out, len))
}

/// Composes SVG attribute transforms in written order, stopping at the first
/// error.
pub fn parse_transform(mut s: &str) -> Affine2 {
	let mut out = Affine2::IDENTITY;
	s = s.trim_start_matches(svg_space);
	while let Some(open) = s.find('(') {
		let name = s[..open].trim_end_matches(svg_space);
		let Some((args, rest)) = s[open + 1..].split_once(')') else {
			break;
		};
		let Some(next) = transform(name, args) else {
			break;
		};
		let combined = out * next;
		if !combined.is_finite() {
			break;
		}
		out = combined;
		s = rest.trim_start_matches(svg_space);
		if let Some(rest) = s.strip_prefix(',') {
			s = rest.trim_start_matches(svg_space);
		}
	}
	out
}

fn transform(name: &str, args: &str) -> Option<Affine2> {
	let ([a, b, c, d, e, f], count) = numbers::<6>(args)?;
	Some(match (name, count) {
		("matrix", 6) => Affine2::from_cols_array(&[a, b, c, d, e, f]),
		("translate", 1 | 2) => Affine2::from_translation(Vec2::new(a, b)),
		("scale", 1) => Affine2::from_scale(Vec2::splat(a)),
		("scale", 2) => Affine2::from_scale(Vec2::new(a, b)),
		("rotate", 1) => Affine2::from_angle(a.to_radians()),
		("rotate", 3) => around(Affine2::from_angle(a.to_radians()), Vec2::new(b, c)),
		("skewX", 1) => Affine2::from_cols_array(&[1.0, 0.0, a.to_radians().tan(), 1.0, 0.0, 0.0]),
		("skewY", 1) => Affine2::from_cols_array(&[1.0, a.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
		_ => return None,
	})
}

/// Applies the local transform relative to a different origin.
pub(crate) fn around(mut transform: Affine2, origin: Vec2) -> Affine2 {
	transform.translation += origin - transform.matrix2 * origin;
	transform
}

/// Parses a view box with four numbers and nonnegative dimensions.
pub fn parse_view_box(s: &str) -> Option<Rect> {
	let ([x, y, w, h], 4) = numbers::<4>(s)? else {
		return None;
	};
	(w >= 0.0 && h >= 0.0).then(|| Rect::new(x, y, w, h))
}

/// Parses `preserveAspectRatio`, using `xMidYMid meet` for an invalid value.
pub fn parse_preserve_aspect_ratio(s: &str) -> PreserveAspectRatio {
	let mut tokens = s.split_ascii_whitespace();
	let mut name = tokens.next();
	let defer = name == Some("defer");
	if defer {
		name = tokens.next();
	}
	let align = match name {
		Some("none") => Align::None,
		Some("xMinYMin") => Align::XMinYMin,
		Some("xMidYMin") => Align::XMidYMin,
		Some("xMaxYMin") => Align::XMaxYMin,
		Some("xMinYMid") => Align::XMinYMid,
		Some("xMidYMid") => Align::XMidYMid,
		Some("xMaxYMid") => Align::XMaxYMid,
		Some("xMinYMax") => Align::XMinYMax,
		Some("xMidYMax") => Align::XMidYMax,
		Some("xMaxYMax") => Align::XMaxYMax,
		_ => return PreserveAspectRatio::default(),
	};
	let slice = match tokens.next() {
		None | Some("meet") => false,
		Some("slice") => align != Align::None,
		_ => return PreserveAspectRatio::default(),
	};
	if tokens.next().is_some() {
		return PreserveAspectRatio::default();
	}
	PreserveAspectRatio { defer, align, slice }
}

/// Maps a source view box into a viewport at the origin. An empty source or
/// destination has no drawable area and maps to the origin.
pub fn view_box_to_transform(view_box: Rect, aspect: PreserveAspectRatio, target: Size) -> Affine2 {
	if view_box.w <= 0.0 || view_box.h <= 0.0 || target.w <= 0.0 || target.h <= 0.0 {
		return Affine2::ZERO;
	}
	let scale = Vec2::new(target.w / view_box.w, target.h / view_box.h);
	let (scale, offset) = if aspect.align == Align::None {
		(scale, Vec2::ZERO)
	} else {
		let uniform = if aspect.slice {
			scale.max_element()
		} else {
			scale.min_element()
		};
		let scale = Vec2::splat(uniform);
		let x = match aspect.align {
			Align::XMidYMin | Align::XMidYMid | Align::XMidYMax => 0.5,
			Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.0,
			_ => 0.0,
		};
		let y = match aspect.align {
			Align::XMinYMid | Align::XMidYMid | Align::XMaxYMid => 0.5,
			Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.0,
			_ => 0.0,
		};
		let offset = (Vec2::new(target.w, target.h) - Vec2::new(view_box.w, view_box.h) * scale)
			* Vec2::new(x, y);
		(scale, offset)
	};
	let mut out = Affine2::from_scale(scale);
	out.translation = offset - Vec2::new(view_box.x, view_box.y) * scale;
	if out.is_finite() { out } else { Affine2::ZERO }
}

/// Extracts an in-document fragment from `url(#id)` or a quoted equivalent.
pub fn parse_url_id(s: &str) -> Option<&str> {
	let s = s.trim();
	if !s.get(..4)?.eq_ignore_ascii_case("url(") {
		return None;
	}
	let inner = s[4..].strip_suffix(')')?.trim();
	if let Some(quote @ ('\'' | '"')) = inner.chars().next() {
		let id = inner[1..].strip_suffix(quote)?;
		return (!id.contains(quote)).then(|| parse_href_id(id)).flatten();
	}
	if inner.contains(['\'', '"', '(', ')']) {
		return None;
	}
	parse_href_id(inner)
}

/// Extracts a nonempty in-document fragment from an SVG `href`.
pub fn parse_href_id(s: &str) -> Option<&str> {
	let id = s.trim().strip_prefix('#')?;
	(!id.is_empty() && !id.bytes().any(|b| b.is_ascii_whitespace())).then_some(id)
}

#[cfg(test)]
mod tests {
	use super::*;

	const CTX: UnitsContext<'static> = UnitsContext {
		viewport:       Size::new(200.0, 100.0),
		dpi:            120.0,
		font_size:      16.0,
		root_font_size: 10.0,
		x_height:       7.0,
		font_style:     None,
		root_style:     None,
	};

	#[test]
	fn lengths_use_the_actual_unit_and_reference_dimension() {
		for (text, axis, expected) in [
			("-1.5e+1px", Axis::Other, -15.0),
			("2.54cm", Axis::Other, 120.0),
			("2em", Axis::X, 32.0),
			("2ex", Axis::X, 14.0),
			("2ch", Axis::Y, 16.0),
			("2cap", Axis::Y, 32.0),
			("2ic", Axis::Y, 32.0),
			("2lh", Axis::X, 38.4),
			("2rem", Axis::X, 20.0),
			("2rlh", Axis::X, 24.0),
			("50%", Axis::X, 100.0),
			("50%", Axis::Y, 50.0),
			("50%", Axis::Other, 50.0 * 2.5_f32.sqrt()),
			("5vw", Axis::Y, 10.0),
			("5vh", Axis::X, 5.0),
			("5vi", Axis::Y, 10.0),
			("5vb", Axis::X, 5.0),
		] {
			assert!((parse_length(text, axis, &CTX).unwrap() - expected).abs() < 0.001, "{text}");
		}
		assert_eq!(parse_length_or_pct_bbox(".5", 80.0, Axis::X, &CTX, true), Some(40.0));
		assert_eq!(parse_length_or_pct_bbox("50%", 80.0, Axis::X, &CTX, false), Some(100.0));
		assert_eq!(parse_length_list("1em, -2e0ex 5%", Axis::X, &CTX), [16.0, -14.0, 10.0]);
		assert_eq!(parse_number_list("1,-2e-2 +3.5 .4"), [1.0, -0.02, 3.5, 0.4]);
		assert_eq!(parse_number("1e309"), None);
		assert_eq!(parse_opacity("140%"), Some(1.0));
		assert_eq!(parse_angle_deg(".25turn"), Some(90.0));
	}

	#[test]
	fn single_numbers_do_not_consume_list_separators() {
		assert_eq!(parse_number("\u{2003} +1.e2 \t"), Some(100.0));
		assert_eq!(parse_number("1,"), None);
		assert_eq!(parse_length("1,px", Axis::X, &CTX), None);
		assert_eq!(parse_length("1 px", Axis::X, &CTX), None);
		assert_eq!(parse_number_list("1,\x0c2"), [1.0]);
	}

	#[test]
	fn transform_keeps_the_prefix_and_rotates_about_the_given_center() {
		let t = parse_transform("translate(10 20) scale(2) rotate(90, 1, 2) broken(0) scale(99)");
		let p = t.transform_point2(Vec2::new(2.0, 2.0));
		assert!((p - Vec2::new(12.0, 26.0)).length() < 0.0001);
		let t = parse_transform("skewX(45), skewY(45)");
		assert!((t.transform_point2(Vec2::new(1.0, 0.0)) - Vec2::new(2.0, 1.0)).length() < 0.0001);
	}

	#[test]
	fn view_box_alignment_handles_translation_letterboxing_and_crop() {
		let view_box = parse_view_box("10 20 100 50").unwrap();
		assert!(parse_view_box("10 20 -100 50").is_none());
		assert!(parse_view_box("10 20 100 50,").is_none());
		let target = Size::new(100.0, 100.0);
		for (aspect, expected) in [
			("xMidYMax meet", Vec2::new(0.0, 50.0)),
			("xMaxYMid slice", Vec2::new(-100.0, 0.0)),
			("none", Vec2::ZERO),
		] {
			let t = view_box_to_transform(view_box, parse_preserve_aspect_ratio(aspect), target);
			assert_eq!(t.transform_point2(Vec2::new(10.0, 20.0)), expected);
		}
		assert_eq!(
			view_box_to_transform(view_box, PreserveAspectRatio::default(), Size::ZERO),
			Affine2::ZERO
		);
	}

	#[test]
	fn local_references_reject_empty_and_external_urls() {
		assert_eq!(parse_url_id(" URL(  '#paint'  ) "), Some("paint"));
		assert_eq!(parse_url_id("url(#)"), None);
		assert_eq!(parse_url_id("url(other.svg#paint)"), None);
		assert_eq!(parse_href_id(" #shape "), Some("shape"));
	}
}
