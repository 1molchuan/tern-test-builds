//! CSS text serialization: `Display` for typed values, selectors, media
//! queries and declarations.
//!
//! Output is valid CSS that the crate's own parsers read back to an equal
//! value. Some values only make sense under their property
//! ([`Value::Keywords`] separators, the `translate` / `rotate` / `scale`
//! property syntax, bare numbers [`Property::coerce`] gives a unit);
//! [`Value::css`] serializes for one property and is what round-trips. Plain
//! `Display` picks the common form (comma-separated keyword lists, transform
//! functions, unitless numbers) and agrees with [`Value::css`] wherever the
//! property does not matter.
//!
//! Forms are canonical rather than as written: defaults are omitted, side
//! and keyword shorthands are compacted, and values the parser normalizes
//! (`to bottom`, `left top`, `bold`, `step-start`) print in the stored form
//! (`linear-gradient(red, blue)`, `0% 0%`, `700`, `steps(1, jump-start)`).
//! Colors print as `#rrggbb` / `#rrggbbaa` when every channel is a byte the
//! hex parser produces exactly, else as `rgb(r g b / a)` with channels picked
//! to parse back to the identical `f32`s.
//!
//! What cannot round-trip: [`TransformFn::Interpolated`] (a computed
//! mid-animation state with no CSS syntax; it prints as the pseudo-function
//! `-stencil-interpolate(<from>, <to>, <progress>)`), a never-matching
//! [`MediaQuery`] without a `prefers-contrast` or
//! `prefers-reduced-transparency` feature (the parser only produces
//! contradictions through one of those, so the reparsed query also carries
//! it), and floats outside what decimal text reaches (`NaN`, infinities other
//! than `animation-iteration-count: infinite`).

use std::fmt::{self, Display, Formatter};

use cssparser::{serialize_identifier, serialize_string};
use stencil_color::Rgba;

use crate::{
	AttrOp, AttrSelector, BackgroundExtension, BgRepeat, BgSize, ColorAnchor, ColorField, ColorStop,
	Combinator, Compound, ContentItem, CssWide, DeclValue, Declaration, FilterFn, FitMode,
	FitTarget, Follow, FontFamily, GenericFamily, GridLine, Image, InsetRect, Keyword, Length,
	LinearDirection, LinearGradient, MediaQuery, MeshGradient, MeshVertex, Nth, ParticleKind,
	Particles, PerimeterGradient, Position, Property, PseudoClass, PseudoElement, RadialGradient,
	RadialShape, RadialSize, RepeatStyle, RoundRect, Selector, Shadow, ShapeUnion,
	SnapshotTransition, StepPosition, TextEffect, TextFit, TimingFunction, TrackSize, TransformFn,
	TransitionTarget, Value,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Items joined by a separator.
struct Sep<'a, T>(&'a [T], &'static str);

impl<T: Display> Display for Sep<'_, T> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		for (i, item) in self.0.iter().enumerate() {
			if i > 0 {
				f.write_str(self.1)?;
			}
			write!(f, "{item}")?;
		}
		Ok(())
	}
}

/// An angle in degrees: `45deg`.
struct Deg(f32);

impl Display for Deg {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "{}deg", self.0)
	}
}

/// A time in seconds: `0.3s`.
struct Secs(f32);

impl Display for Secs {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "{}s", self.0)
	}
}

/// A quoted, escaped CSS string.
struct Quoted<'a>(&'a str);

impl Display for Quoted<'_> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		serialize_string(self.0, f)
	}
}

/// An escaped CSS identifier.
struct Ident<'a>(&'a str);

impl Display for Ident<'_> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		serialize_identifier(self.0, f)
	}
}

/// `url("…")`.
struct Url<'a>(&'a str);

impl Display for Url<'_> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "url({})", Quoted(self.0))
	}
}

/// One `animation-name` entry: an identifier, quoted where an identifier
/// would read as a keyword.
struct AnimationName<'a>(Option<&'a str>);

impl Display for AnimationName<'_> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self.0 {
			None => f.write_str("none"),
			Some(name)
				if name.is_empty()
					|| ["none", "inherit", "initial", "unset", "default"]
						.iter()
						.any(|k| name.eq_ignore_ascii_case(k)) =>
			{
				write!(f, "{}", Quoted(name))
			},
			Some(name) => write!(f, "{}", Ident(name)),
		}
	}
}

/// One `animation-iteration-count` entry.
struct IterationCount(f32);

impl Display for IterationCount {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		if self.0 == f32::INFINITY {
			f.write_str("infinite")
		} else {
			write!(f, "{}", self.0)
		}
	}
}

/// 1–4 box-side values (top, right, bottom, left), compacted as CSS allows.
fn write_sides<T: Display + PartialEq>(
	f: &mut Formatter<'_>,
	[t, r, b, l]: [&T; 4],
) -> fmt::Result {
	if l != r {
		write!(f, "{t} {r} {b} {l}")
	} else if b != t {
		write!(f, "{t} {r} {b}")
	} else if r != t {
		write!(f, "{t} {r}")
	} else {
		write!(f, "{t}")
	}
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

/// CSS text for a straight sRGB color: `#rrggbb` / `#rrggbbaa` when every
/// channel is exactly a byte over 255 (what the hex parser produces), else
/// `rgb(r g b / a)` whose parse yields the identical `f32` channels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CssColor(pub Rgba);

/// The byte `k` with `k / 255 == c` exactly, as `Rgba8` converts.
fn exact_byte(c: f32) -> Option<u8> {
	let k = (c * 255.0).round();
	if !(0.0..=255.0).contains(&k) {
		return None;
	}
	// In range and integral, so the cast is exact.
	let byte = k as u8;
	(f32::from(byte) / 255.0 == c).then_some(byte)
}

/// One non-hex `rgb()` channel: a number `n` with `n / 255 == c` when one
/// exists near `c * 255`, else a percentage (cssparser divides those in
/// `f64`, which lands on every `f32` exactly).
struct Channel(f32);

impl Display for Channel {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let c = self.0;
		let mut up = c * 255.0;
		let mut down = up;
		for _ in 0..4 {
			if up / 255.0 == c {
				return write!(f, "{up}");
			}
			if down / 255.0 == c {
				return write!(f, "{down}");
			}
			up = up.next_up();
			down = down.next_down();
		}
		write!(f, "{}%", f64::from(c) * 100.0)
	}
}

impl Display for CssColor {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let Rgba([r, g, b, a]) = self.0;
		if let (Some(rb), Some(gb), Some(bb), Some(ab)) =
			(exact_byte(r), exact_byte(g), exact_byte(b), exact_byte(a))
		{
			write!(f, "#{rb:02x}{gb:02x}{bb:02x}")?;
			if ab != 255 {
				write!(f, "{ab:02x}")?;
			}
			return Ok(());
		}
		write!(f, "rgb({} {} {}", Channel(r), Channel(g), Channel(b))?;
		if a != 1.0 {
			write!(f, " / {a}")?;
		}
		f.write_str(")")
	}
}

// ---------------------------------------------------------------------------
// Keywords and simple components
// ---------------------------------------------------------------------------

/// The keyword's CSS name.
impl Display for Keyword {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(self.name())
	}
}

/// `inherit` / `initial` / `unset`.
impl Display for CssWide {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Inherit => "inherit",
			Self::Initial => "initial",
			Self::Unset => "unset",
		})
	}
}

/// `x y`.
impl Display for Position {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "{} {}", self.x, self.y)
	}
}

/// `color [position]`.
impl Display for ColorStop {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "{}", CssColor(self.color))?;
		match &self.position {
			Some(p) => write!(f, " {p}"),
			None => Ok(()),
		}
	}
}

/// `repeat`, `no-repeat`, `space` or `round`.
impl Display for RepeatStyle {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Repeat => "repeat",
			Self::NoRepeat => "no-repeat",
			Self::Space => "space",
			Self::Round => "round",
		})
	}
}

/// One layer: `repeat-x`, `repeat-y`, one keyword, or `x y`.
impl Display for BgRepeat {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match (self.x, self.y) {
			(x, y) if x == y => write!(f, "{x}"),
			(RepeatStyle::Repeat, RepeatStyle::NoRepeat) => f.write_str("repeat-x"),
			(RepeatStyle::NoRepeat, RepeatStyle::Repeat) => f.write_str("repeat-y"),
			(x, y) => write!(f, "{x} {y}"),
		}
	}
}

/// One layer: `cover`, `contain`, `auto`, `w`, `auto h` or `w h`.
impl Display for BgSize {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Cover => f.write_str("cover"),
			Self::Contain => f.write_str("contain"),
			Self::Explicit(None, None) => f.write_str("auto"),
			Self::Explicit(Some(w), None) => write!(f, "{w}"),
			Self::Explicit(None, Some(h)) => write!(f, "auto {h}"),
			Self::Explicit(Some(w), Some(h)) => write!(f, "{w} {h}"),
		}
	}
}

/// Writes a shadow; `drop` leaves out `inset` and the spread
/// (`drop-shadow()` takes neither).
fn write_shadow(s: &Shadow, drop: bool, f: &mut Formatter<'_>) -> fmt::Result {
	if s.inset && !drop {
		f.write_str("inset ")?;
	}
	write!(f, "{} {}", s.x, s.y)?;
	let spread = !drop && s.spread != Length::ZERO;
	if spread || s.blur != Length::ZERO {
		write!(f, " {}", s.blur)?;
	}
	if spread {
		write!(f, " {}", s.spread)?;
	}
	match s.color {
		Some(c) => write!(f, " {}", CssColor(c)),
		None => Ok(()),
	}
}

/// One `box-shadow`: `[inset] x y [blur [spread]] [color]` (no color is
/// `currentColor`).
impl Display for Shadow {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write_shadow(self, false, f)
	}
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/// `[repeating-]linear-gradient(…)`; the default `to bottom` is omitted and
/// axis-aligned angles print as `to <side>`.
impl Display for LinearGradient {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		if self.repeating {
			f.write_str("repeating-")?;
		}
		f.write_str("linear-gradient(")?;
		match self.direction {
			LinearDirection::Angle(180.0) => {},
			LinearDirection::Angle(0.0) => f.write_str("to top, ")?,
			LinearDirection::Angle(90.0) => f.write_str("to right, ")?,
			LinearDirection::Angle(270.0) => f.write_str("to left, ")?,
			LinearDirection::Angle(a) => write!(f, "{}, ", Deg(a))?,
			LinearDirection::Corner { right, bottom } => write!(
				f,
				"to {} {}, ",
				if right { "right" } else { "left" },
				if bottom { "bottom" } else { "top" }
			)?,
		}
		write!(f, "{})", Sep(&self.stops, ", "))
	}
}

/// `circle` or `ellipse`.
impl Display for RadialShape {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Circle => "circle",
			Self::Ellipse => "ellipse",
		})
	}
}

/// An extent keyword, a circle radius, or ellipse radii.
impl Display for RadialSize {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::ClosestSide => f.write_str("closest-side"),
			Self::ClosestCorner => f.write_str("closest-corner"),
			Self::FarthestSide => f.write_str("farthest-side"),
			Self::FarthestCorner => f.write_str("farthest-corner"),
			Self::Circle(r) => write!(f, "{r}"),
			Self::Ellipse(rx, ry) => write!(f, "{rx} {ry}"),
		}
	}
}

/// `[repeating-]radial-gradient(<shape> [<size>] [at <position>], …)`; the
/// default size and center are omitted.
impl Display for RadialGradient {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		if self.repeating {
			f.write_str("repeating-")?;
		}
		write!(f, "radial-gradient({}", self.shape)?;
		if self.size != RadialSize::FarthestCorner {
			write!(f, " {}", self.size)?;
		}
		if self.position != Position::center() {
			write!(f, " at {}", self.position)?;
		}
		write!(f, ", {})", Sep(&self.stops, ", "))
	}
}

/// `anchor(color, x y, radius [, ax ay, fx fy, px py])`; the motion tail is
/// omitted when it is all zero.
impl Display for ColorAnchor {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let [x, y] = &self.position;
		write!(f, "anchor({}, {x} {y}, {}", CssColor(self.color), self.radius)?;
		let still = self.amplitude == [Length::ZERO, Length::ZERO]
			&& self.frequency == [0.0; 2]
			&& self.phase == [0.0; 2];
		if !still {
			let [ax, ay] = &self.amplitude;
			let [fx, fy] = self.frequency;
			let [px, py] = self.phase;
			write!(f, ", {ax} {ay}, {fx} {fy}, {px} {py}")?;
		}
		f.write_str(")")
	}
}

/// `color-field(anchor(…), …)`.
impl Display for ColorField {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "color-field({})", Sep(&self.anchors, ", "))
	}
}

/// `vertex(color, x y)`.
impl Display for MeshVertex {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let [x, y] = &self.position;
		write!(f, "vertex({}, {x} {y})", CssColor(self.color))
	}
}

/// `mesh-gradient(vertices(…), triangles(triangle(i j k), …))`.
impl Display for MeshGradient {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "mesh-gradient(vertices({}), triangles(", Sep(&self.vertices, ", "))?;
		for (n, [i, j, k]) in self.triangles.iter().enumerate() {
			if n > 0 {
				f.write_str(", ")?;
			}
			write!(f, "triangle({i} {j} {k})")?;
		}
		f.write_str("))")
	}
}

/// `perimeter-gradient(radius, phase, stops…)`.
impl Display for PerimeterGradient {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "perimeter-gradient({}, {}, {})", self.radius, self.phase, Sep(&self.stops, ", "))
	}
}

/// `none`, `url(…)` or an image function.
impl Display for Image {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::None => f.write_str("none"),
			Self::Url(u) => write!(f, "{}", Url(u)),
			Self::Linear(g) => write!(f, "{g}"),
			Self::Radial(g) => write!(f, "{g}"),
			Self::ColorField(c) => write!(f, "{c}"),
			Self::Mesh(m) => write!(f, "{m}"),
			Self::Perimeter(p) => write!(f, "{p}"),
		}
	}
}

// ---------------------------------------------------------------------------
// Transforms, filters, easing
// ---------------------------------------------------------------------------

/// The most specific transform function that parses back to this primitive
/// (`translateX(10px)`, `scale(2)`, `rotate(45deg)`, `matrix(…)` for 2D
/// matrices). [`TransformFn::Interpolated`] has no CSS form and prints as
/// `-stencil-interpolate(<from>, <to>, <progress>)`, which does not parse.
impl Display for TransformFn {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let zero = |l: &Length| *l == Length::ZERO;
		match self {
			Self::Translate(x, y, z) if zero(z) => match (zero(x), zero(y)) {
				(false, true) => write!(f, "translateX({x})"),
				(true, false) => write!(f, "translateY({y})"),
				_ => write!(f, "translate({x}, {y})"),
			},
			Self::Translate(x, y, z) if zero(x) && zero(y) => write!(f, "translateZ({z})"),
			Self::Translate(x, y, z) => write!(f, "translate3d({x}, {y}, {z})"),
			&Self::Scale(x, y, 1.0) => match (x, y) {
				(x, y) if x == y => write!(f, "scale({x})"),
				(x, 1.0) => write!(f, "scaleX({x})"),
				(1.0, y) => write!(f, "scaleY({y})"),
				(x, y) => write!(f, "scale({x}, {y})"),
			},
			&Self::Scale(1.0, 1.0, z) => write!(f, "scaleZ({z})"),
			Self::Scale(x, y, z) => write!(f, "scale3d({x}, {y}, {z})"),
			&Self::Rotate { x, y, z, angle } => match [x, y, z] {
				[0.0, 0.0, 1.0] => write!(f, "rotate({})", Deg(angle)),
				[1.0, 0.0, 0.0] => write!(f, "rotateX({})", Deg(angle)),
				[0.0, 1.0, 0.0] => write!(f, "rotateY({})", Deg(angle)),
				_ => write!(f, "rotate3d({x}, {y}, {z}, {})", Deg(angle)),
			},
			&Self::Skew(ax, 0.0) => write!(f, "skewX({})", Deg(ax)),
			&Self::Skew(0.0, ay) => write!(f, "skewY({})", Deg(ay)),
			&Self::Skew(ax, ay) => write!(f, "skew({}, {})", Deg(ax), Deg(ay)),
			Self::Perspective(None) => f.write_str("perspective(none)"),
			Self::Perspective(Some(d)) => write!(f, "perspective({d})"),
			Self::Matrix(m) => {
				let planar = [m[2], m[3], m[6], m[7], m[8], m[9], m[11], m[14]] == [0.0; 8]
					&& m[10] == 1.0
					&& m[15] == 1.0;
				if planar {
					write!(f, "matrix({}, {}, {}, {}, {}, {})", m[0], m[1], m[4], m[5], m[12], m[13])
				} else {
					write!(f, "matrix3d({})", Sep(m, ", "))
				}
			},
			Self::Interpolated { from, to, progress } => {
				f.write_str("-stencil-interpolate(")?;
				write_list(from, " ", f)?;
				f.write_str(", ")?;
				write_list(to, " ", f)?;
				write!(f, ", {progress})")
			},
		}
	}
}

/// Writes a function list, `none` when empty.
fn write_list<T: Display>(items: &[T], sep: &'static str, f: &mut Formatter<'_>) -> fmt::Result {
	if items.is_empty() {
		f.write_str("none")
	} else {
		write!(f, "{}", Sep(items, sep))
	}
}

/// The filter function (`blur(4px)`, `drop-shadow(1px 2px red)`, `url(…)`,
/// the native ones with their optional arguments omitted at defaults).
impl Display for FilterFn {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::AnalyticLens { band, strength: [r, g, b], pre_blur } => {
				write!(f, "analytic-lens({band}, {r} {g} {b}")?;
				if *pre_blur != Length::ZERO {
					write!(f, ", {pre_blur}")?;
				}
				f.write_str(")")
			},
			Self::Ripple { center: [x, y], amplitude, frequency, decay, speed } => {
				write!(f, "ripple({x} {y}, {amplitude}, {frequency}, {decay}, {speed})")
			},
			Self::ColorMatrix(rows) => {
				f.write_str("color-matrix(")?;
				for (i, row) in rows.iter().enumerate() {
					if i > 0 {
						f.write_str(" ")?;
					}
					write!(f, "{}", Sep(row, " "))?;
				}
				f.write_str(")")
			},
			Self::Monochrome { ink, knockout, stroke } => {
				f.write_str("monochrome(")?;
				match ink {
					Some(c) => write!(f, "{}", CssColor(*c))?,
					None => f.write_str("currentcolor")?,
				}
				if *knockout != 1.0 || *stroke != Length::ZERO {
					write!(f, " {knockout}")?;
				}
				if *stroke != Length::ZERO {
					write!(f, " {stroke}")?;
				}
				f.write_str(")")
			},
			Self::VariableBlur { sigma, mask } => write!(f, "variable-blur({sigma}, {mask})"),
			Self::SnapshotWarp { progress, target, curvature } => {
				write!(f, "snapshot-warp({progress}, {}", Sep(target, " "))?;
				if *curvature != 0.35 {
					write!(f, ", {curvature}")?;
				}
				f.write_str(")")
			},
			Self::Dissolve { progress, seed: 0 } => write!(f, "dissolve({progress})"),
			Self::Dissolve { progress, seed } => write!(f, "dissolve({progress}, {seed})"),
			Self::Blur(l) => write!(f, "blur({l})"),
			Self::Brightness(n) => write!(f, "brightness({n})"),
			Self::Contrast(n) => write!(f, "contrast({n})"),
			Self::Grayscale(n) => write!(f, "grayscale({n})"),
			Self::HueRotate(a) => write!(f, "hue-rotate({})", Deg(*a)),
			Self::Invert(n) => write!(f, "invert({n})"),
			Self::Opacity(n) => write!(f, "opacity({n})"),
			Self::Saturate(n) => write!(f, "saturate({n})"),
			Self::Sepia(n) => write!(f, "sepia({n})"),
			Self::DropShadow(s) => {
				f.write_str("drop-shadow(")?;
				write_shadow(s, true, f)?;
				f.write_str(")")
			},
			Self::Url(u) => write!(f, "{}", Url(u)),
		}
	}
}

/// `jump-start`, `jump-end`, `jump-none` or `jump-both`.
impl Display for StepPosition {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::JumpStart => "jump-start",
			Self::JumpEnd => "jump-end",
			Self::JumpNone => "jump-none",
			Self::JumpBoth => "jump-both",
		})
	}
}

/// `linear`, a named ease when the curve is one, `cubic-bezier(…)`,
/// `steps(n[, position])` or `spring(duration, bounce)`.
impl Display for TimingFunction {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match *self {
			Self::Linear => f.write_str("linear"),
			Self::EASE => f.write_str("ease"),
			Self::EASE_IN => f.write_str("ease-in"),
			Self::EASE_OUT => f.write_str("ease-out"),
			Self::EASE_IN_OUT => f.write_str("ease-in-out"),
			Self::CubicBezier(x1, y1, x2, y2) => write!(f, "cubic-bezier({x1}, {y1}, {x2}, {y2})"),
			Self::Steps(n, StepPosition::JumpEnd) => write!(f, "steps({n})"),
			Self::Steps(n, position) => write!(f, "steps({n}, {position})"),
			Self::Spring { duration, bounce } => write!(f, "spring({}, {bounce})", Secs(duration)),
		}
	}
}

// ---------------------------------------------------------------------------
// Other components
// ---------------------------------------------------------------------------

/// `inset(<sides> [round <radii>])`.
impl Display for InsetRect {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str("inset(")?;
		write_sides(f, [&self.top, &self.right, &self.bottom, &self.left])?;
		if self.radii != Self::SQUARE {
			let [(h0, v0), (h1, v1), (h2, v2), (h3, v3)] = &self.radii;
			f.write_str(" round ")?;
			write_sides(f, [h0, h1, h2, h3])?;
			if [h0, h1, h2, h3] != [v0, v1, v2, v3] {
				f.write_str(" / ")?;
				write_sides(f, [v0, v1, v2, v3])?;
			}
		}
		f.write_str(")")
	}
}

/// A length, `<n>fr`, a sizing keyword or `minmax(min, max)`.
impl Display for TrackSize {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Length(l) => write!(f, "{l}"),
			Self::Fr(n) => write!(f, "{n}fr"),
			Self::Auto => f.write_str("auto"),
			Self::MinContent => f.write_str("min-content"),
			Self::MaxContent => f.write_str("max-content"),
			Self::MinMax(min, max) => write!(f, "minmax({min}, {max})"),
		}
	}
}

/// `auto`, a line number or `span n`.
impl Display for GridLine {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Auto => f.write_str("auto"),
			Self::Line(n) => write!(f, "{n}"),
			Self::Span(n) => write!(f, "span {n}"),
		}
	}
}

/// The generic family keyword.
impl Display for GenericFamily {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Serif => "serif",
			Self::SansSerif => "sans-serif",
			Self::Monospace => "monospace",
			Self::Cursive => "cursive",
			Self::Fantasy => "fantasy",
			Self::SystemUi => "system-ui",
			Self::UiMonospace => "ui-monospace",
			Self::UiSansSerif => "ui-sans-serif",
			Self::UiSerif => "ui-serif",
			Self::UiRounded => "ui-rounded",
		})
	}
}

/// A quoted family name (so it never reads as a generic) or a generic
/// keyword.
impl Display for FontFamily {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Named(name) => write!(f, "{}", Quoted(name)),
			Self::Generic(g) => write!(f, "{g}"),
		}
	}
}

/// A quoted string or `attr(name)`.
impl Display for ContentItem {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Str(s) => write!(f, "{}", Quoted(s)),
			Self::Attr(name) => write!(f, "attr({})", Ident(name)),
		}
	}
}

/// `all`, `none`, a property name or the unknown identifier.
impl Display for TransitionTarget {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::All => f.write_str("all"),
			Self::None => f.write_str("none"),
			Self::Property(p) => f.write_str(p.name()),
			Self::Unknown(name) => write!(f, "{}", Ident(name)),
		}
	}
}

// ---------------------------------------------------------------------------
// Native extensions
// ---------------------------------------------------------------------------

/// `round-rect(x y width height / radius [/ exponent])`; the default
/// exponent 2 is omitted.
impl Display for RoundRect {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "round-rect({} / {}", Sep(&self.rect, " "), self.radius)?;
		if self.exponent != 2.0 {
			write!(f, " / {}", self.exponent)?;
		}
		f.write_str(")")
	}
}

/// `shape-union(smoothness, round-rect(…), …)`.
impl Display for ShapeUnion {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "shape-union({}, {})", self.smoothness, Sep(&self.shapes, ", "))
	}
}

/// `text-fit` in grammar order; the default `consistent` is omitted.
impl Display for TextFit {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self.mode {
			None => "none",
			Some(FitMode::Grow) => "grow",
			Some(FitMode::Shrink) => "shrink",
		})?;
		match self.target {
			FitTarget::Consistent => {},
			FitTarget::PerLine => f.write_str(" per-line")?,
			FitTarget::PerLineAll => f.write_str(" per-line-all")?,
		}
		if let Some(limit) = self.limit {
			write!(f, " {}%", limit * 100.0)?;
		}
		Ok(())
	}
}

/// The effect keyword.
impl Display for TextEffect {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::None => "none",
			Self::Reveal => "reveal",
			Self::Morph => "morph",
			Self::Numeric => "numeric",
		})
	}
}

/// The transition keyword.
impl Display for SnapshotTransition {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::None => "none",
			Self::Fade => "fade",
			Self::Blur => "blur",
			Self::WipeLeft => "wipe-left",
			Self::WipeRight => "wipe-right",
			Self::WipeUp => "wipe-up",
			Self::WipeDown => "wipe-down",
			Self::Genie => "genie",
			Self::Poof => "poof",
		})
	}
}

/// `none` or `mirror`.
impl Display for BackgroundExtension {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::None => "none",
			Self::Mirror => "mirror",
		})
	}
}

/// The distribution keyword.
impl Display for ParticleKind {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Poof => "poof",
			Self::Sparks => "sparks",
			Self::Confetti => "confetti",
		})
	}
}

/// `particles(kind, seed, count, lifetime, gravity)`.
impl Display for Particles {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"particles({}, {}, {}, {}, {})",
			self.kind,
			self.seed,
			self.count,
			Secs(self.lifetime),
			self.gravity
		)
	}
}

/// `follow(frequency damping response)`.
impl Display for Follow {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "follow({} {} {})", self.frequency, self.damping, self.response)
	}
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

impl Value {
	/// CSS text for this value as `property`'s parser reads it:
	/// `parse_value(property, &v.css(property).to_string())` yields `v` again
	/// for every value that property's parser produces. Differs from plain
	/// `Display` for keyword lists (space-separated where the property takes
	/// a set), the `translate` / `rotate` / `scale` properties and bare
	/// numbers the property gives a unit ([`Property::coerce`]).
	#[must_use]
	pub fn css(&self, property: Property) -> impl Display + '_ {
		ValueCss { value: self, property: Some(property) }
	}
}

/// A value serialized for an optional property.
struct ValueCss<'a> {
	/// The value.
	value:    &'a Value,
	/// The property whose grammar the text follows, if known.
	property: Option<Property>,
}

impl Display for ValueCss<'_> {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write_value(self.value, self.property, f)
	}
}

/// CSS text in the most common form (see [`Value::css`] for the
/// property-exact one).
impl Display for Value {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write_value(self, None, f)
	}
}

/// A bare number as `property` stores it (e.g. `10px` for `width`).
fn write_number(n: f32, property: Option<Property>, f: &mut Formatter<'_>) -> fmt::Result {
	match property.and_then(|p| p.number_value(n)) {
		Some(Value::Number(n)) => write!(f, "{n}"),
		None => write!(f, "{n}"),
		Some(Value::Integer(i)) => write!(f, "{i}"),
		Some(other) => write_value(&other, None, f),
	}
}

/// Serializes `value`, following `property`'s grammar when given.
fn write_value(value: &Value, property: Option<Property>, f: &mut Formatter<'_>) -> fmt::Result {
	use Property as P;
	match value {
		Value::CaretAnimation(None) => f.write_str("auto"),
		Value::CaretAnimation(Some(t)) => match t {
			[0.5, 0.5, 0.0] => f.write_str("blink"),
			[0.68, 0.32, 0.07] => f.write_str("breathe"),
			[0.5, 0.0, 0.0] => f.write_str("steady"),
			&[on, off, fade] => write!(f, "caret({}, {}, {})", Secs(on), Secs(off), Secs(fade)),
		},
		Value::Time(t) => write!(f, "{}", Secs(*t)),
		Value::LengthPair([a, b]) => write!(f, "{a} {b}"),
		Value::NumberPair([a, b]) => write!(f, "{a} {b}"),
		Value::Rect(r) => write!(f, "{}", Sep(r, " ")),
		Value::ShapeUnion(None) | Value::Particles(None) | Value::Follow(None) => f.write_str("none"),
		Value::ShapeUnion(Some(s)) => write!(f, "{s}"),
		Value::TextEffect(e) => write!(f, "{e}"),
		Value::TextFit(fit) => write!(f, "{fit}"),
		Value::SnapshotTransition(t) => write!(f, "{t}"),
		Value::BackgroundExtension(e) => write!(f, "{e}"),
		Value::Particles(Some(p)) => write!(f, "{p}"),
		Value::Follow(Some(p)) => write!(f, "{p}"),
		Value::Wide(w) => write!(f, "{w}"),
		Value::Keyword(k) => write!(f, "{k}"),
		Value::Length(l) => write!(f, "{l}"),
		Value::Number(n) => write_number(*n, property, f),
		Value::Integer(i) => match property {
			Some(P::ZIndex | P::Order | P::LineClamp) | None => write!(f, "{i}"),
			Some(_) => write_number(*i as f32, property, f),
		},
		Value::Percentage(p) => write!(f, "{p}%"),
		Value::Color(c) => write!(f, "{}", CssColor(*c)),
		Value::Url(u) => write!(f, "{}", Url(u)),
		Value::Position(p) => write!(f, "{p}"),
		Value::Remembered(None) => f.write_str("auto none"),
		Value::Remembered(Some(l)) => write!(f, "auto {l}"),
		Value::Radius(h, v) if h == v => write!(f, "{h}"),
		Value::Radius(h, v) => write!(f, "{h} {v}"),
		Value::Images(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Positions(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Sizes(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Repeats(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Keywords(list) => {
			let sep = match property {
				Some(
					P::TextDecorationLine
					| P::TouchAction
					| P::ColorScheme
					| P::FontVariantNumeric
					| P::ScrollSnapType
					| P::ScrollSnapAlign
					| P::OverscrollBehavior,
				) => " ",
				_ => ", ",
			};
			write!(f, "{}", Sep(list, sep))
		},
		Value::Shadows(list) => write_list(list, ", ", f),
		Value::Transforms(list) => write_transforms(list, property, f),
		Value::Filters(list) => write_list(list, " ", f),
		Value::Timings(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Times(list) => {
			for (i, t) in list.iter().enumerate() {
				if i > 0 {
					f.write_str(", ")?;
				}
				write!(f, "{}", Secs(*t))?;
			}
			Ok(())
		},
		Value::TransitionProperties(list) => write!(f, "{}", Sep(list, ", ")),
		Value::AnimationNames(list) => {
			for (i, name) in list.iter().enumerate() {
				if i > 0 {
					f.write_str(", ")?;
				}
				write!(f, "{}", AnimationName(name.as_deref()))?;
			}
			Ok(())
		},
		Value::IterationCounts(list) => {
			for (i, n) in list.iter().enumerate() {
				if i > 0 {
					f.write_str(", ")?;
				}
				write!(f, "{}", IterationCount(*n))?;
			}
			Ok(())
		},
		Value::GridTracks(list) => write_list(list, " ", f),
		Value::GridPlacement(start, GridLine::Auto) => write!(f, "{start}"),
		Value::GridPlacement(start, end) => write!(f, "{start} / {end}"),
		Value::FontFamilies(list) => write!(f, "{}", Sep(list, ", ")),
		Value::Content(list) => write!(f, "{}", Sep(list, " ")),
		Value::Dashes(list) => write_list(list, ", ", f),
		Value::ClipInset(rect) => write!(f, "{rect}"),
		Value::Idents(list) => {
			for (i, name) in list.iter().enumerate() {
				if i > 0 {
					f.write_str(", ")?;
				}
				write!(f, "{}", Ident(name))?;
			}
			Ok(())
		},
		Value::Colors(list) => {
			for (i, c) in list.iter().enumerate() {
				if i > 0 {
					f.write_str(" ")?;
				}
				write!(f, "{}", CssColor(*c))?;
			}
			Ok(())
		},
		Value::Str(s) => write!(f, "{}", Quoted(s)),
	}
}

/// A transform list, in the `translate` / `rotate` / `scale` property syntax
/// for those properties.
fn write_transforms(
	list: &[TransformFn],
	property: Option<Property>,
	f: &mut Formatter<'_>,
) -> fmt::Result {
	match (property, list) {
		(Some(Property::Translate), [TransformFn::Translate(x, y, z)]) => {
			write!(f, "{x}")?;
			if *z != Length::ZERO {
				write!(f, " {y} {z}")
			} else if *y != Length::ZERO {
				write!(f, " {y}")
			} else {
				Ok(())
			}
		},
		(Some(Property::Rotate), &[TransformFn::Rotate { x, y, z, angle }]) => match [x, y, z] {
			[0.0, 0.0, 1.0] => write!(f, "{}", Deg(angle)),
			[1.0, 0.0, 0.0] => write!(f, "x {}", Deg(angle)),
			[0.0, 1.0, 0.0] => write!(f, "y {}", Deg(angle)),
			_ => write!(f, "{x} {y} {z} {}", Deg(angle)),
		},
		(Some(Property::Scale), &[TransformFn::Scale(x, y, z)]) => {
			if z != 1.0 {
				write!(f, "{x} {y} {z}")
			} else if y != x {
				write!(f, "{x} {y}")
			} else {
				write!(f, "{x}")
			}
		},
		_ => write_list(list, " ", f),
	}
}

/// The value text: a typed value in its common form, or the raw text.
impl Display for DeclValue {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Value(v) => write!(f, "{v}"),
			Self::Unresolved(raw) => f.write_str(raw),
			Self::Custom { value, .. } => f.write_str(value),
		}
	}
}

/// `property: value [!important]`; custom properties print their `--name`.
impl Display for Declaration {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match &self.value {
			DeclValue::Custom { name, value } => write!(f, "{}: {value}", Ident(name))?,
			DeclValue::Value(v) => write!(f, "{}: {}", self.property.name(), v.css(self.property))?,
			DeclValue::Unresolved(raw) => write!(f, "{}: {raw}", self.property.name())?,
		}
		if self.important {
			f.write_str(" !important")?;
		}
		Ok(())
	}
}

// ---------------------------------------------------------------------------
// Selectors and media queries
// ---------------------------------------------------------------------------

/// The text joining two compounds: ` `, ` > ` or ` + `.
impl Display for Combinator {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Descendant => " ",
			Self::Child => " > ",
			Self::NextSibling => " + ",
		})
	}
}

/// The operator (empty for [`AttrOp::Exists`]).
impl Display for AttrOp {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Exists => "",
			Self::Equals => "=",
			Self::Includes => "~=",
			Self::DashMatch => "|=",
			Self::Prefix => "^=",
			Self::Suffix => "$=",
			Self::Substring => "*=",
		})
	}
}

/// `[name]` or `[name op "value"[ i]]`.
impl Display for AttrSelector {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "[{}", Ident(&self.name))?;
		if self.op != AttrOp::Exists {
			write!(f, "{}{}", self.op, Quoted(&self.value))?;
			if self.case_insensitive {
				f.write_str(" i")?;
			}
		}
		f.write_str("]")
	}
}

/// `An+B`: `3`, `2n+1`, `-n+3`, `n`.
impl Display for Nth {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self.a {
			0 => return write!(f, "{}", self.b),
			1 => f.write_str("n")?,
			-1 => f.write_str("-n")?,
			a => write!(f, "{a}n")?,
		}
		match self.b {
			0 => Ok(()),
			b if b > 0 => write!(f, "+{b}"),
			b => write!(f, "{b}"),
		}
	}
}

/// `::name`.
impl Display for PseudoElement {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Before => "::before",
			Self::After => "::after",
			Self::Placeholder => "::placeholder",
			Self::Selection => "::selection",
			Self::Marker => "::marker",
			Self::WebkitScrollbar => "::-webkit-scrollbar",
		})
	}
}

/// `:name` or `:name(args)`.
impl Display for PseudoClass {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		/// `:name(An+B[ of compounds])`.
		fn nth(
			f: &mut Formatter<'_>,
			name: &str,
			nth: Nth,
			of: Option<&Vec<Compound>>,
		) -> fmt::Result {
			write!(f, ":{name}({nth}")?;
			if let Some(list) = of {
				write!(f, " of {}", Sep(list, ", "))?;
			}
			f.write_str(")")
		}
		match self {
			Self::Hover => f.write_str(":hover"),
			Self::Active => f.write_str(":active"),
			Self::Focus => f.write_str(":focus"),
			Self::FocusVisible => f.write_str(":focus-visible"),
			Self::FocusWithin => f.write_str(":focus-within"),
			Self::FirstChild => f.write_str(":first-child"),
			Self::LastChild => f.write_str(":last-child"),
			Self::OnlyChild => f.write_str(":only-child"),
			Self::NthChild(n, of) => nth(f, "nth-child", *n, of.as_ref()),
			Self::NthLastChild(n, of) => nth(f, "nth-last-child", *n, of.as_ref()),
			Self::NthOfType(Nth::FIRST) => f.write_str(":first-of-type"),
			Self::NthOfType(n) => nth(f, "nth-of-type", *n, None),
			Self::NthLastOfType(Nth::FIRST) => f.write_str(":last-of-type"),
			Self::NthLastOfType(n) => nth(f, "nth-last-of-type", *n, None),
			Self::Root => f.write_str(":root"),
			Self::Empty => f.write_str(":empty"),
			Self::Checked => f.write_str(":checked"),
			Self::Disabled => f.write_str(":disabled"),
			Self::Not(list) => write!(f, ":not({})", Sep(list, ", ")),
			Self::Is(list) => write!(f, ":is({})", Sep(list, ", ")),
			Self::Where(list) => write!(f, ":where({})", Sep(list, ", ")),
		}
	}
}

/// `tag#id.class[attr]:pseudo`, or `*` when unconstrained.
impl Display for Compound {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		if self.is_universal() {
			return f.write_str("*");
		}
		if let Some(tag) = &self.tag {
			write!(f, "{}", Ident(tag))?;
		}
		if let Some(id) = &self.id {
			write!(f, "#{}", Ident(id))?;
		}
		for class in &self.classes {
			write!(f, ".{}", Ident(class))?;
		}
		for attr in &self.attrs {
			write!(f, "{attr}")?;
		}
		for pseudo in &self.pseudo {
			write!(f, "{pseudo}")?;
		}
		Ok(())
	}
}

/// Compounds joined by their combinators, then the pseudo-element
/// (`a > b.c + d::before`; a bare pseudo-element drops the `*`).
impl Display for Selector {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let last = self.parts.len().saturating_sub(1);
		for (i, (combinator, compound)) in self.parts.iter().enumerate() {
			if i > 0 {
				write!(f, "{combinator}")?;
			}
			if !(i == last && self.pseudo_element.is_some() && compound.is_universal()) {
				write!(f, "{compound}")?;
			}
		}
		match self.pseudo_element {
			Some(pe) => write!(f, "{pe}"),
			None => Ok(()),
		}
	}
}

/// The `@media` prelude: features joined by `and`, `all` when there are
/// none. A never-matching query adds the opposite of its `prefers-contrast`
/// (else `prefers-reduced-transparency`) feature; without either it prints
/// `(prefers-contrast: more) and (prefers-contrast: no-preference)`, which
/// never matches but parses back with `prefers-contrast: more` set.
impl Display for MediaQuery {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let mut first = true;
		let mut feature = |f: &mut Formatter<'_>, args: fmt::Arguments<'_>| -> fmt::Result {
			if !first {
				f.write_str(" and ")?;
			}
			first = false;
			f.write_fmt(args)
		};
		let transparency = |reduce: bool| if reduce { "reduce" } else { "no-preference" };
		let contrast = |more: bool| if more { "more" } else { "no-preference" };
		if let Some(w) = self.max_width {
			feature(f, format_args!("(max-width: {w}px)"))?;
		}
		if let Some(h) = self.max_height {
			feature(f, format_args!("(max-height: {h}px)"))?;
		}
		if self.reduced_motion {
			feature(f, format_args!("(prefers-reduced-motion: reduce)"))?;
		}
		if let Some(t) = self.reduced_transparency {
			feature(f, format_args!("(prefers-reduced-transparency: {})", transparency(t)))?;
		}
		if let Some(c) = self.increased_contrast {
			feature(f, format_args!("(prefers-contrast: {})", contrast(c)))?;
		}
		if self.never_matches {
			match (self.increased_contrast, self.reduced_transparency) {
				(Some(c), _) => feature(f, format_args!("(prefers-contrast: {})", contrast(!c))),
				(None, Some(t)) => {
					feature(f, format_args!("(prefers-reduced-transparency: {})", transparency(!t)))
				},
				(None, None) => feature(
					f,
					format_args!("(prefers-contrast: more) and (prefers-contrast: no-preference)"),
				),
			}?;
		}
		if first {
			f.write_str("all")?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{parse_inline, parse_selectors, parse_stylesheet, parse_value};

	/// Parses `text`, serializes for `property`, reparses and compares; also
	/// checks plain `Display` agrees where the property cannot matter.
	#[track_caller]
	fn round_trip(property: Property, text: &str) -> String {
		let v1 = parse_value(property, text).unwrap_or_else(|e| panic!("{text}: {e}"));
		let out = v1.css(property).to_string();
		let v2 = parse_value(property, &out)
			.unwrap_or_else(|e| panic!("{}: {text} -> {out}: {e}", property.name()));
		assert_eq!(v1, v2, "{}: {text} -> {out}", property.name());
		let property_free = !matches!(
			v1,
			Value::Keywords(_) | Value::Transforms(_) | Value::Number(_) | Value::Integer(_)
		);
		if property_free {
			assert_eq!(v1.to_string(), out, "{}: {text}", property.name());
		}
		out
	}

	/// Round-trips every text for one property.
	#[track_caller]
	fn all(property: Property, texts: &[&str]) {
		for text in texts {
			round_trip(property, text);
		}
	}

	#[test]
	fn initial_values_round_trip() {
		for &p in Property::LONGHANDS {
			if let Some(css) = p.initial_css()
				&& parse_value(p, css).is_ok()
			{
				round_trip(p, css);
			}
		}
	}

	#[test]
	fn wide_keywords_and_keywords() {
		for p in [Property::Color, Property::Width, Property::Display] {
			all(p, &["inherit", "initial", "unset"]);
		}
		all(Property::Display, &["block", "inline-flex", "-webkit-box", "none"]);
		all(Property::Cursor, &["not-allowed", "nwse-resize"]);
		assert_eq!(Value::Wide(CssWide::Unset).to_string(), "unset");
		assert_eq!(Value::Keyword(Keyword::FlexStart).to_string(), "flex-start");
	}

	#[test]
	fn lengths_and_calc() {
		all(Property::Width, &[
			"10px",
			"50%",
			"12.5%",
			"33.3333%",
			"2em",
			"4ch",
			"10vw",
			"5vh",
			"-0.75px",
			"0",
			"auto",
			"min-content",
			"calc(100% - 20px)",
			"calc((1em + 2px) * 3)",
			"calc(80ch - 1em)",
			"calc(100% - (10px + 2em))",
			"calc(100% - (10px - 2em))",
			"calc(2em * (3 / 4px))",
			"calc(10px + 2em * 3 - 5%)",
			"min(10px, 5%)",
			"max(1em, 10px, 2vw)",
			"clamp(10px, 5vw, 40px)",
			"calc(min(10px, 5%) + 1em)",
		]);
		all(Property::Top, &["auto", "-10px"]);
		all(Property::MaxWidth, &["none", "100vw"]);
		all(Property::BorderTopWidth, &["thin", "medium", "thick", "2px"]);
		all(Property::StrokeWidth, &["2", "1.5px"]);
		all(Property::VerticalAlign, &["middle", "-2px"]);
		all(Property::RowGap, &["normal", "1em"]);
		all(Property::Perspective, &["none", "800px"]);
		all(Property::FontSize, &["13px", "1.25em", "calc(1em + 1vw)"]);
	}

	#[test]
	fn numbers_integers_and_coercion() {
		all(Property::Opacity, &["0.5", "50%", "1", "0"]);
		all(Property::FlexGrow, &["2", "0.25"]);
		all(Property::LineHeight, &["1.5", "normal", "20px", "1.2em"]);
		all(Property::FontWeight, &["bold", "normal", "350", "bolder", "lighter"]);
		all(Property::ZIndex, &["-3", "auto", "10"]);
		all(Property::Order, &["2"]);
		all(Property::LineClamp, &["3", "none"]);
		all(Property::TextFit, &[
			"none",
			"grow",
			"shrink",
			"grow per-line",
			"shrink per-line-all",
			"grow 300%",
			"shrink per-line 50%",
		]);
		assert_eq!(
			parse_value(Property::TextFit, "grow consistent")
				.expect("parses")
				.to_string(),
			"grow"
		);
		assert!(parse_value(Property::TextFit, "per-line grow").is_err(), "order is fixed");
		assert!(parse_value(Property::TextFit, "shrink -5%").is_err());
		all(Property::Zoom, &["normal", "150%", "0.5"]);
		all(Property::TabSize, &["4", "20px"]);
		all(Property::StencilProgress, &["0.25", "-1"]);
		all(Property::StencilSquash, &["0.1"]);
		all(Property::StencilTextStagger, &["0.04"]);
		assert_eq!(Value::Number(10.0).css(Property::Width).to_string(), "10px");
		assert_eq!(
			Value::Integer(4)
				.css(Property::BorderTopLeftRadius)
				.to_string(),
			"4px"
		);
		assert_eq!(Value::Integer(4).css(Property::ZIndex).to_string(), "4");
		assert_eq!(
			Value::Number(2.0)
				.css(Property::StrokeDasharray)
				.to_string(),
			"2px"
		);
		assert_eq!(Value::Percentage(12.5).to_string(), "12.5%");
	}

	#[test]
	fn colors() {
		all(Property::Color, &[
			"#ff0000",
			"#abc",
			"#12345680",
			"red",
			"rebeccapurple",
			"transparent",
			"currentColor",
			"rgb(10 20 30 / 0.5)",
			"rgba(10, 20, 30, 0.3)",
			"rgb(12.5 100.25 3)",
			"rgb(10% 33.3% 66.7%)",
			"hsl(120 50% 50%)",
			"hsl(200deg 30% 40% / 0.7)",
			"hsla(10, 80%, 33%, 0.25)",
			"oklch(0.7 0.1 200)",
			"oklch(0.5 0.2 30 / 40%)",
			"oklab(0.5 0.1 -0.1)",
			"color-mix(in oklch, red 30%, blue)",
			"color-mix(in srgb, #fff, #000 25%)",
			"rgb(from #336699 r g b / 50%)",
			"hsl(from red calc(h + 30) s l)",
		]);
		all(Property::CaretColor, &["auto", "#00ff00"]);
		assert_eq!(CssColor(Rgba::new(1.0, 0.0, 0.0, 1.0)).to_string(), "#ff0000");
		assert_eq!(CssColor(Rgba::new(0.0, 0.0, 0.0, 0.5)).to_string(), "rgb(0 0 0 / 0.5)");
		assert_eq!(CssColor(Rgba::TRANSPARENT).to_string(), "#00000000");
		// Every f32 channel parses back bit-identically.
		for c in [0.1_f32, 0.333_333_34, 0.999_999_9, 1e-7, 0.5, 0.123_456_79] {
			let text = format!("color: {}", CssColor(Rgba::new(c, 1.0 - c, c / 3.0, 1.0)));
			let (decls, errors) = parse_inline(&text);
			assert!(errors.is_empty(), "{text}: {errors:?}");
			assert_eq!(
				decls[0].value,
				DeclValue::Value(Value::Color(Rgba::new(c, 1.0 - c, c / 3.0, 1.0))),
				"{text}"
			);
		}
	}

	#[test]
	fn positions_and_radii() {
		all(Property::TransformOrigin, &["left top", "center", "10px 20px", "right 30%", "bottom"]);
		all(Property::PerspectiveOrigin, &["25% 75%"]);
		all(Property::BackgroundPosition, &[
			"left top, right 10px bottom 20px, center, 10px 30%",
			"calc(100% - 4px) 0",
		]);
		all(Property::MaskPosition, &["center"]);
		all(Property::BorderTopLeftRadius, &["10px", "10px 20%", "50%"]);
	}

	#[test]
	fn images_and_layers() {
		all(Property::BackgroundImage, &[
			"none",
			"url(a.png)",
			"url(\"data:image/png;base64,AAA=\")",
			"url('quote\"d.png')",
			"linear-gradient(red, blue)",
			"linear-gradient(45deg, red 10%, blue 20% 40%, #0f0)",
			"linear-gradient(to right bottom, red, blue)",
			"linear-gradient(to left top, red, blue)",
			"linear-gradient(to left, red, blue)",
			"linear-gradient(to top, red, blue)",
			"linear-gradient(to right, red, blue)",
			"linear-gradient(0.25turn, red, blue)",
			"repeating-linear-gradient(to top, rgb(0 0 0 / 0.5) 0px, transparent 10px)",
			"radial-gradient(red, blue)",
			"radial-gradient(circle, red, blue)",
			"radial-gradient(20px, red, blue)",
			"radial-gradient(circle 20px at 10px 20px, red, blue)",
			"radial-gradient(ellipse 10px 20% at left top, red, blue)",
			"radial-gradient(closest-side, red, blue)",
			"radial-gradient(circle closest-corner at 10% 10%, red, blue)",
			"repeating-radial-gradient(farthest-side at 30% 40%, red, blue 10px)",
			"linear-gradient(red, blue), url(x.svg), none",
			"color-field(anchor(red, 10px 20px, 30px), anchor(#00f, 50% 50%, 40px, 5px 6px, 1 2, 0.5 \
			 0.25))",
			"mesh-gradient(vertices(vertex(red, 0px 0px), vertex(blue, 100% 0px), vertex(green, 0px \
			 100%)), triangles(triangle(0 1 2)))",
			"perimeter-gradient(12px, 0.25, red, blue 50%, red)",
		]);
		all(Property::MaskImage, &["linear-gradient(black, transparent)"]);
		all(Property::ListStyleImage, &["url(x.png)", "none", "linear-gradient(red, blue)"]);
		all(Property::BackgroundSize, &[
			"cover, contain, auto, 10px, auto 20px, 10px 50%",
			"auto auto",
		]);
		all(Property::MaskSize, &["contain"]);
		all(Property::BackgroundRepeat, &[
			"repeat-x, repeat-y, no-repeat, space round, repeat",
			"repeat no-repeat",
		]);
		all(Property::MaskRepeat, &["no-repeat"]);
	}

	#[test]
	fn keyword_lists() {
		all(Property::BackgroundClip, &["border-box, text", "padding-box"]);
		all(Property::BackgroundOrigin, &["content-box, border-box"]);
		all(Property::MaskClip, &["no-clip"]);
		all(Property::MaskComposite, &["add, exclude"]);
		all(Property::MaskMode, &["alpha, luminance"]);
		all(Property::AnimationDirection, &["normal, alternate-reverse"]);
		all(Property::AnimationFillMode, &["both, forwards"]);
		all(Property::AnimationPlayState, &["paused, running"]);
		all(Property::TextDecorationLine, &["underline line-through", "none", "overline"]);
		all(Property::TouchAction, &["pan-x pan-y", "manipulation", "pinch-zoom"]);
		all(Property::ColorScheme, &["light dark", "normal", "dark"]);
		all(Property::FontVariantNumeric, &["tabular-nums slashed-zero", "normal"]);
		all(Property::ScrollSnapType, &["x mandatory", "both", "none"]);
		all(Property::ScrollSnapAlign, &["start center", "end"]);
		all(Property::OverscrollBehavior, &["contain none", "auto"]);
	}

	#[test]
	fn shadows() {
		all(Property::BoxShadow, &[
			"none",
			"0 1px 2px red",
			"inset 0 0 0 1px rgb(0 0 0 / 0.1), 0 10px 20px -5px #0008",
			"1px 2px",
			"2px 3px 4px currentcolor",
			"1em 2px 0 3px blue",
			"red 1px 1px inset",
		]);
	}

	#[test]
	fn transforms() {
		all(Property::Transform, &[
			"none",
			"translateX(10px) translateY(20%) translateZ(5px) translate(1px, 2px) translate3d(1px, \
			 2px, 3px) translate(10px) translate(0, 0) translate3d(0, 0, 0em)",
			"scale(2) scale(1, 2) scaleX(3) scaleY(0.5) scaleZ(2) scale3d(1, 2, 3) scale(50%) \
			 scale(2, 3)",
			"rotate(45deg) rotateX(1rad) rotateY(10grad) rotateZ(0.25turn) rotate3d(1, 1, 0, 30deg) \
			 rotate(0)",
			"skew(10deg) skew(10deg, 20deg) skewX(5deg) skewY(6deg) skew(0)",
			"perspective(100px) perspective(none)",
			"matrix(1, 2, 3, 4, 5, 6) matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 10, 20, 30, 1)",
			"matrix3d(1, 0, 0, 0.001, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
			"translate(calc(100% - 10px), 0)",
		]);
		all(Property::Translate, &["none", "10px", "10px 20%", "10px 20px 30px", "0 0 1em"]);
		all(Property::Rotate, &["none", "45deg", "x 30deg", "y 10deg", "1 2 3 10deg", "z 1turn"]);
		all(Property::Scale, &["none", "2", "1 2", "1 2 3", "50%", "2 2 1"]);
		let interpolated = Value::Transforms(vec![TransformFn::Interpolated {
			from:     vec![TransformFn::translate_x(Length::Percent(50.0))],
			to:       Vec::new(),
			progress: 0.5,
		}]);
		assert_eq!(interpolated.to_string(), "-stencil-interpolate(translateX(50%), none, 0.5)");
	}

	#[test]
	fn filters() {
		all(Property::Filter, &[
			"none",
			"blur(4px) brightness(1.2) contrast(50%) grayscale(1) hue-rotate(90deg) invert(0.5) \
			 opacity(0.3) saturate(2) sepia(1)",
			"drop-shadow(1px 2px 3px red) drop-shadow(0 0 blue) drop-shadow(1px 1px)",
			"url(#f) blur()",
			"brightness() hue-rotate()",
		]);
		all(Property::BackdropFilter, &[
			"analytic-lens(10px, 1px 2px -3px)",
			"analytic-lens(10px, 1px 2px 3px, 2px)",
			"ripple(50% 50%, 4px, 10, 2, 300)",
			"color-matrix(1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 0)",
			"variable-blur(10px, linear-gradient(black, transparent))",
			"variable-blur(4px, url(mask.png))",
			"snapshot-warp(0.5, 10px 20px 30px 40px)",
			"snapshot-warp(0.5, 10px 20px 30px 40px, -0.2)",
			"dissolve(0.3)",
			"dissolve(0.3, 42)",
			"blur(2px) analytic-lens(1px, 0 0 0)",
		]);
	}

	#[test]
	fn timing_and_animation_lists() {
		all(Property::TransitionTimingFunction, &[
			"linear, ease, ease-in, ease-out, ease-in-out, step-start, step-end",
			"cubic-bezier(0.1, -0.5, 0.9, 1.5), cubic-bezier(0.25, 0.1, 0.25, 1)",
			"steps(4), steps(3, jump-none), steps(2, start), steps(5, jump-both), steps(2, end)",
			"spring(0.5s, 0.2), spring(300ms, -0.3)",
		]);
		all(Property::AnimationTimingFunction, &["ease"]);
		all(Property::TransitionDuration, &["0.3s, 150ms, 0s, calc(2 * 30ms)"]);
		all(Property::AnimationDelay, &["-1s", "2.5s"]);
		all(Property::TransitionProperty, &[
			"all",
			"none",
			"opacity, transform, -webkit-mask-image, foo-bar",
			"background-color",
		]);
		all(Property::AnimationName, &[
			"none",
			"fade, slide-in",
			"\"none\"",
			"'my anim'",
			"\"\"",
			"Fade2",
		]);
		all(Property::AnimationIterationCount, &["infinite, 2, 0.5", "1"]);
	}

	#[test]
	fn grid() {
		all(Property::GridTemplateColumns, &[
			"none",
			"1fr 2fr auto",
			"repeat(3, 1fr)",
			"minmax(100px, 1fr) 20% min-content max-content",
			"minmax(auto, max-content) 0.5fr",
		]);
		all(Property::GridColumn, &["1 / 3", "span 2", "auto", "-1", "2 / span 3", "auto / -1"]);
		all(Property::GridRow, &["span 1 / auto"]);
	}

	#[test]
	fn text_values() {
		all(Property::FontFamily, &[
			"\"Geist\", -apple-system, BlinkMacSystemFont, Segoe UI, sans-serif, ui-monospace, \
			 \"serif\"",
			"Menlo",
			"'It\\'s'",
			"serif, cursive, fantasy, monospace, ui-sans-serif, ui-serif, ui-rounded, system-ui",
		]);
		all(Property::Content, &[
			"\"a\" attr(data-x) \"b \\\"q\\\" \\\\\"",
			"none",
			"normal",
			"\"\"",
			"\"\\2014 \"",
		]);
		all(Property::ListStyleType, &["\"-\"", "disc", "\"\\\"\"", "none"]);
		all(Property::WillChange, &["transform, opacity", "auto"]);
		all(Property::ScrollbarColor, &["red blue", "#0008 rgb(1 2 3 / 0.5)", "auto"]);
		all(Property::Fill, &["url(#grad)", "none", "red", "currentcolor"]);
		all(Property::Stroke, &["url(\"a b.svg#x\")"]);
	}

	#[test]
	fn dashes_and_clip() {
		all(Property::StrokeDasharray, &["4 2", "4px, 2px, 1em", "none", "50%"]);
		all(Property::ClipPath, &[
			"none",
			"inset(10px)",
			"inset(1px 2px)",
			"inset(1px 2px 3px)",
			"inset(1px 2px 3px 4px round 5px)",
			"inset(0 round 1px 2px 3px 4px / 5px 6px)",
			"inset(5% round 50%)",
		]);
	}

	#[test]
	fn native_values() {
		all(Property::StencilCaretAnimation, &[
			"auto",
			"blink",
			"breathe",
			"steady",
			"caret(0.4s, 0.2s, 0.1s)",
			"caret(400ms, 0s, 0s)",
		]);
		all(Property::StencilTime, &["1.5s", "-2s"]);
		all(Property::StencilTextDuration, &["200ms"]);
		all(Property::StencilSnapshotDuration, &["0s"]);
		all(Property::StencilTextOffset, &["10px 20%"]);
		all(Property::StencilFollowTarget, &["calc(100% - 4px) 0"]);
		all(Property::StencilTextScale, &["1 1.5"]);
		all(Property::StencilTextBlur, &["2px"]);
		all(Property::StencilSnapshotTarget, &["1px 2px 30px 40px"]);
		all(Property::StencilShape, &[
			"none",
			"shape-union(4px, round-rect(0px 0px 100px 50px / 8px), round-rect(10% 10% 20px 20px / \
			 4px / 4))",
			"shape-union(0px, round-rect(calc(100% - 10px) 0px 10px 10px / 2px))",
		]);
		all(Property::StencilTextEffect, &["none", "reveal", "morph", "numeric"]);
		all(Property::StencilSnapshotTransition, &[
			"none",
			"fade",
			"blur",
			"wipe-left",
			"wipe-right",
			"wipe-up",
			"wipe-down",
			"genie",
			"poof",
		]);
		all(Property::StencilBackgroundExtension, &["none", "mirror"]);
		all(Property::StencilParticles, &[
			"none",
			"particles(confetti, 4294967295, 30)",
			"particles(sparks, 1, 2, 0.5s, -10)",
			"particles(poof, 0, 1, 2s, 0)",
		]);
		all(Property::StencilFollow, &["none", "follow(2 0.5 -1)", "follow(0.1 0 0)"]);
		all(Property::StencilTextSnap, &["pixel"]);
		all(Property::StencilFontThicken, &["none", "0", "120", "255"]);
	}

	#[test]
	fn selectors() {
		for text in [
			"a",
			"*",
			"div.a.b#x",
			"a > b",
			"a + b",
			"a b",
			"a  >  b+c   d",
			"[data-x]",
			"[data-x=\"y\"]",
			"[a~=b]",
			"[a|=en i]",
			"[a^='x y']",
			"[a$=z s]",
			"[a*=\"q\\\"\"]",
			":hover",
			"a:focus-visible:active:focus:focus-within",
			":first-child:last-child:only-child",
			":nth-child(2n+1)",
			":nth-child(odd)",
			":nth-child(even of .a, .b)",
			":nth-last-child(-n+3)",
			":nth-child(n)",
			":nth-child(-2n-1)",
			":nth-child(n-2)",
			":nth-child(-3)",
			":nth-of-type(3)",
			":first-of-type",
			":last-of-type",
			":nth-last-of-type(2n-1)",
			":root",
			":empty",
			":checked",
			":disabled",
			":not(.a, #b)",
			":is(a, .b:hover)",
			":where(*, [x])",
			".a::before",
			"::after",
			"a:after",
			"input::placeholder",
			"::selection",
			"li::marker",
			"div::-webkit-scrollbar",
			".\\31 23",
			"#\\33 x",
			".a\\.b",
			"ul > li:not(:last-child) + li.x[y]",
		] {
			let s1 = parse_selectors(text).unwrap_or_else(|e| panic!("{text}: {e}"));
			let out = Sep(&s1, ", ").to_string();
			let s2 = parse_selectors(&out).unwrap_or_else(|e| panic!("{text} -> {out}: {e}"));
			assert_eq!(s1, s2, "{text} -> {out}");
		}
		let list = parse_selectors("a>b , c+d").map(|s| Sep(&s, ", ").to_string());
		assert_eq!(list.as_deref(), Ok("a > b, c + d"));
	}

	#[test]
	fn declarations() {
		let text = "color: red; margin: 1px 2px !important; --x: 1px  2px; --Empty-ish: {a}; \
		            padding: var(--p) 2px; background: var(--bg) !important; width: 10px; \
		            transition: opacity 0.2s ease-out 1s; translate: 1px 2px; text-decoration: \
		            underline overline wavy red; --y: x !important; border-radius: 1px 2px / 3px";
		let (d1, errors) = parse_inline(text);
		assert!(errors.is_empty(), "{errors:?}");
		let out = Sep(&d1, "; ").to_string();
		let (d2, errors) = parse_inline(&out);
		assert!(errors.is_empty(), "{out}: {errors:?}");
		assert_eq!(d1, d2, "{out}");
		assert!(out.contains("margin-top: 1px !important"), "{out}");
		assert!(out.contains("--x: 1px  2px;"), "{out}");
		assert!(out.contains("padding: var(--p) 2px;"), "{out}");
		assert!(out.contains("translate: 1px 2px;"), "{out}");
	}

	/// The first rule's media query in `sheet`.
	fn media_of(sheet: &str) -> MediaQuery {
		let (parsed, errors) = parse_stylesheet(sheet, "test.css");
		assert!(errors.is_empty(), "{sheet}: {errors:?}");
		parsed.rules[0]
			.media
			.unwrap_or_else(|| panic!("{sheet}: no media"))
	}

	#[test]
	fn media_queries() {
		for prelude in [
			"(max-width: 600px) and (prefers-reduced-motion: reduce)",
			"screen and (max-height: 400.5px)",
			"all",
			"(prefers-reduced-transparency: reduce)",
			"(prefers-reduced-transparency: no-preference)",
			"(prefers-contrast: more)",
			"(prefers-contrast: no-preference) and (max-width: 10px)",
			"(prefers-contrast: more) and (prefers-contrast: no-preference)",
			"(prefers-reduced-transparency: no-preference) and (prefers-reduced-transparency: reduce)",
		] {
			let q1 = media_of(&format!("@media {prelude} {{ a {{ color: red }} }}"));
			let out = q1.to_string();
			let q2 = media_of(&format!("@media {out} {{ a {{ color: red }} }}"));
			assert_eq!(q1, q2, "{prelude} -> {out}");
		}
		let nested = media_of(
			"a { @media (prefers-contrast: more) { @media (prefers-contrast: no-preference) { color: \
			 red } } }",
		);
		assert!(nested.never_matches);
		let out = nested.to_string();
		assert_eq!(media_of(&format!("@media {out} {{ a {{ color: red }} }}")), nested, "{out}");
		// No contrast or transparency feature to contradict: still never matches.
		let bare = MediaQuery { never_matches: true, ..MediaQuery::default() };
		let reparsed = media_of(&format!("@media {bare} {{ a {{ color: red }} }}"));
		assert!(reparsed.never_matches);
		assert_eq!(MediaQuery::default().to_string(), "all");
	}
}
