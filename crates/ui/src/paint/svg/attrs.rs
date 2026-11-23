//! SVG attribute micro-syntaxes: numbers and lengths, `viewBox`,
//! `preserveAspectRatio`, `transform` lists and `url(#id)` references.

use stencil_math::{Affine2, Rect, Vec2};

use crate::{Atom, AttrValue, Node, gfx::svg_path::Scanner};

/// Declares [`Name`]: each attribute the painter reads with its text.
macro_rules! names {
	($($name:ident = $text:literal),* $(,)?) => {
		/// An attribute the SVG painter reads. The atoms of all of them are
		/// interned once per thread, so reading one hashes no name.
		#[derive(Clone, Copy, Debug, PartialEq, Eq)]
		pub enum Name {
			$(
				#[doc = concat!("`", $text, "`.")]
				$name,
			)*
		}

		impl Name {
			/// Every name's text, in declaration order.
			const TEXTS: &[&str] = &[$($text),*];
		}
	};
}

names! {
	Cx = "cx",
	Cy = "cy",
	D = "d",
	FillRule = "fill-rule",
	GradientTransform = "gradientTransform",
	GradientUnits = "gradientUnits",
	Height = "height",
	Mask = "mask",
	MaskContentUnits = "maskContentUnits",
	MaskUnits = "maskUnits",
	Offset = "offset",
	PathLength = "pathLength",
	PreserveAspectRatio = "preserveAspectRatio",
	R = "r",
	TextAnchor = "text-anchor",
	Transform = "transform",
	ViewBox = "viewBox",
	Width = "width",
	X = "x",
	X1 = "x1",
	X2 = "x2",
	Y = "y",
	Y1 = "y1",
	Y2 = "y2",
}

thread_local! {
	/// The atom of every [`Name`], by discriminant.
	static ATOMS: Box<[Atom]> = Name::TEXTS.iter().map(|&text| Atom::new(text)).collect();
}

impl Name {
	/// The interned name.
	fn atom(self) -> Atom {
		ATOMS.with(|atoms| atoms[self as usize])
	}
}

/// The attribute's value, if present.
pub fn value(n: &Node, name: Name) -> Option<&AttrValue> {
	n.attr(name.atom())
}

/// A plain number attribute (`pathLength`, `offset` without `%`).
pub fn number(n: &Node, name: Name) -> Option<f32> {
	match value(n, name)? {
		#[expect(clippy::cast_possible_truncation, reason = "attribute numbers fit f32")]
		AttrValue::Num(v) => Some(*v as f32),
		AttrValue::Str(s) => Scanner { b: s.as_bytes(), i: 0 }.number(),
		AttrValue::Bool(_) => None,
	}
}

/// A length attribute in user units: bare numbers and `px`, `%` of `basis`,
/// `em` of `font_size`.
pub fn length(n: &Node, name: Name, basis: f32, font_size: f32) -> Option<f32> {
	match value(n, name)? {
		#[expect(clippy::cast_possible_truncation, reason = "attribute numbers fit f32")]
		AttrValue::Num(v) => Some(*v as f32),
		AttrValue::Str(s) => parse_length(s, basis, font_size),
		AttrValue::Bool(_) => None,
	}
}

/// Parses one length (see [`length`]).
pub fn parse_length(s: &str, basis: f32, font_size: f32) -> Option<f32> {
	let mut sc = Scanner { b: s.trim().as_bytes(), i: 0 };
	let v = sc.number()?;
	let unit = std::str::from_utf8(&sc.b[sc.i..]).ok()?.trim();
	match unit {
		"" | "px" => Some(v),
		"%" => Some(v / 100.0 * basis),
		"em" => Some(v * font_size),
		_ => None,
	}
}

/// A number or percentage in `0..=1` (`stop` `offset`).
pub fn fraction(n: &Node, name: Name) -> Option<f32> {
	match value(n, name)? {
		#[expect(clippy::cast_possible_truncation, reason = "attribute numbers fit f32")]
		AttrValue::Num(v) => Some(*v as f32),
		AttrValue::Str(s) => parse_length(s, 1.0, 1.0),
		AttrValue::Bool(_) => None,
	}
}

/// The attribute as text (numbers formatted).
pub fn text(n: &Node, name: Name) -> Option<std::borrow::Cow<'_, str>> {
	value(n, name)?.text()
}

/// `viewBox` as a rect (`min-x`, `min-y`, width, height); `None` when absent
/// or invalid (negative size).
pub fn view_box(n: &Node) -> Option<Rect> {
	let text = text(n, Name::ViewBox)?;
	let mut sc = Scanner { b: text.as_bytes(), i: 0 };
	let v = [sc.number()?, sc.number()?, sc.number()?, sc.number()?];
	(v[2] >= 0.0 && v[3] >= 0.0).then_some(Rect::new(v[0], v[1], v[2], v[3]))
}

/// `preserveAspectRatio`: alignment fractions (`None` for `none`) and
/// whether to `slice` rather than `meet`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aspect {
	/// `x`/`y` alignment as `0`, `0.5` or `1`; `None` stretches.
	pub align: Option<Vec2>,
	/// `slice` (cover) instead of `meet` (contain).
	pub slice: bool,
}

impl Aspect {
	/// Parses the attribute (default `xMidYMid meet`).
	pub fn of(n: &Node) -> Self {
		let mut out = Self { align: Some(Vec2::new(0.5, 0.5)), slice: false };
		let Some(text) = text(n, Name::PreserveAspectRatio) else {
			return out;
		};
		let mut words = text.split_ascii_whitespace();
		match words.next() {
			Some("none") => out.align = None,
			Some(a) if a.len() == 8 => {
				let axis = |s: &str| match s {
					"Min" => Some(0.0),
					"Mid" => Some(0.5),
					"Max" => Some(1.0),
					_ => None,
				};
				if let (Some(x), Some(y)) = (axis(&a[1..4]), axis(&a[5..8])) {
					out.align = Some(Vec2::new(x, y));
				}
			},
			_ => {},
		}
		out.slice = words.next() == Some("slice");
		out
	}

	/// Maps `view_box` into a `w`×`h` viewport at the origin.
	pub fn map(self, view_box: Rect, w: f32, h: f32) -> Affine2 {
		let Rect { x: vx, y: vy, w: vw, h: vh } = view_box;
		let (sx, sy) = (w / vw, h / vh);
		let Some(Vec2 { x: ax, y: ay }) = self.align else {
			return Affine2::from_scale(Vec2::new(sx, sy))
				* Affine2::from_translation(Vec2::new(-vx, -vy));
		};
		let s = if self.slice { sx.max(sy) } else { sx.min(sy) };
		let t = Vec2::new((w - vw * s) * ax, (h - vh * s) * ay);
		Affine2::from_translation(t)
			* Affine2::from_scale(Vec2::splat(s))
			* Affine2::from_translation(Vec2::new(-vx, -vy))
	}
}

/// The `transform` attribute (`matrix`, `translate`, `scale`, `rotate`,
/// `skewX`, `skewY`); identity when absent, the valid prefix on errors.
pub fn transform(n: &Node) -> Affine2 {
	transform_named(n, Name::Transform)
}

/// A transform-list attribute `name` (`transform`, `gradientTransform`).
pub fn transform_named(n: &Node, name: Name) -> Affine2 {
	text(n, name).map_or(Affine2::IDENTITY, |t| parse_transform(&t))
}

/// Parses a transform list.
pub fn parse_transform(s: &str) -> Affine2 {
	let mut m = Affine2::IDENTITY;
	let mut sc = Scanner { b: s.as_bytes(), i: 0 };
	loop {
		sc.skip_sep();
		let start = sc.i;
		while sc.b.get(sc.i).is_some_and(u8::is_ascii_alphabetic) {
			sc.i += 1;
		}
		let name = &sc.b[start..sc.i];
		if name.is_empty() {
			return m;
		}
		sc.skip_ws();
		if sc.b.get(sc.i) != Some(&b'(') {
			return m;
		}
		sc.i += 1;
		let mut args = [0.0f32; 6];
		let mut count = 0;
		while count < 6
			&& let Some(v) = sc.number()
		{
			args[count] = v;
			count += 1;
		}
		sc.skip_ws();
		if sc.b.get(sc.i) != Some(&b')') {
			return m;
		}
		sc.i += 1;
		let a = args;
		let t = match (name, count) {
			(b"matrix", 6) => Affine2::from_cols_array(&a),
			(b"translate", 1) => Affine2::from_translation(Vec2::new(a[0], 0.0)),
			(b"translate", 2) => Affine2::from_translation(Vec2::new(a[0], a[1])),
			(b"scale", 1) => Affine2::from_scale(Vec2::splat(a[0])),
			(b"scale", 2) => Affine2::from_scale(Vec2::new(a[0], a[1])),
			(b"rotate", 1) => Affine2::from_angle(a[0].to_radians()),
			(b"rotate", 3) => {
				let c = Vec2::new(a[1], a[2]);
				Affine2::from_translation(c)
					* Affine2::from_angle(a[0].to_radians())
					* Affine2::from_translation(-c)
			},
			(b"skewX", 1) => {
				Affine2::from_cols_array(&[1.0, 0.0, a[0].to_radians().tan(), 1.0, 0.0, 0.0])
			},
			(b"skewY", 1) => {
				Affine2::from_cols_array(&[1.0, a[0].to_radians().tan(), 0.0, 1.0, 0.0, 0.0])
			},
			_ => return m,
		};
		m *= t;
	}
}

/// The id in a `url(#id)` reference (quotes allowed).
pub fn url_id(s: &str) -> Option<&str> {
	let s = s.trim();
	let inner = s.strip_circumfix("url(", ')')?.trim();
	let inner = inner.trim_matches(|c| c == '"' || c == '\'');
	inner.strip_prefix('#')
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn transform_lists_compose_left_to_right() {
		let m = parse_transform("translate(10,20) rotate(90) scale(2 3)");
		let p = m.transform_point2(Vec2::new(1.0, 1.0));
		// scale → (2,3); rotate 90° → (-3,2); translate → (7,22).
		assert!((p - Vec2::new(7.0, 22.0)).length() < 1e-4, "{p}");
		let m = parse_transform("rotate(-2.5)");
		assert!((m.matrix2.x_axis.y - (-2.5f32).to_radians().sin()).abs() < 1e-6);
		// An invalid item stops the list.
		let m = parse_transform("translate(5) foo(1) scale(3)");
		assert_eq!(m.transform_point2(Vec2::ZERO), Vec2::new(5.0, 0.0));
	}

	#[test]
	fn aspect_ratio_meet_and_slice() {
		let meet = Aspect { align: Some(Vec2::new(0.5, 0.5)), slice: false };
		let m = meet.map(Rect::new(0.0, 0.0, 100.0, 50.0), 200.0, 200.0);
		assert_eq!(m.transform_point2(Vec2::new(0.0, 0.0)), Vec2::new(0.0, 50.0));
		assert_eq!(m.transform_point2(Vec2::new(100.0, 50.0)), Vec2::new(200.0, 150.0));
		let slice = Aspect { align: Some(Vec2::new(0.0, 0.0)), slice: true };
		let m = slice.map(Rect::new(10.0, 0.0, 100.0, 50.0), 200.0, 200.0);
		assert_eq!(m.transform_point2(Vec2::new(10.0, 0.0)), Vec2::ZERO);
		assert_eq!(m.transform_point2(Vec2::new(20.0, 0.0)), Vec2::new(40.0, 0.0));
	}

	#[test]
	fn lengths_and_urls() {
		assert_eq!(parse_length("50%", 300.0, 16.0), Some(150.0));
		assert_eq!(parse_length(" 2em", 0.0, 10.0), Some(20.0));
		assert_eq!(parse_length("3px", 0.0, 0.0), Some(3.0));
		assert_eq!(parse_length("3pt", 0.0, 0.0), None);
		assert_eq!(url_id("url(#tg-c1)"), Some("tg-c1"));
		assert_eq!(url_id("url( \"#a\" )"), Some("a"));
		assert_eq!(url_id("#a"), None);
	}
}
