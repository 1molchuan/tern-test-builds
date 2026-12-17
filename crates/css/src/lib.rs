//! CSS subset: parser, typed values, selectors, keyframes, custom properties
//! and interpolation for the retained UI.
//!
//! The subset is exactly what the toolkit's stylesheets use. Stylesheets
//! parse verbatim ([`parse_stylesheet`]), CSS Nesting included: nested style
//! rules (`&`, relative selectors) and nested `@media` flatten into plain
//! [`StyleRule`]s at parse time. Shorthands expand to longhands at
//! parse time unless they contain `var()` or `light-dark()`, in which case
//! they stay [`DeclValue::Unresolved`] (tagged with the shorthand property)
//! until the cascade substitutes custom properties and picks the element's
//! color scheme's branch ([`substitute_vars`], [`pick_light_dark`],
//! [`resolve_unresolved`]). Colors take CSS Color 4 syntax plus Color 5's
//! `color-mix()` and relative colors (`rgb(from var(--accent) r g b / 10%)`).
//!
//! Values, selectors, media queries and declarations print back to CSS text
//! through `Display`; [`Value::css`] serializes exactly as a given property's
//! parser reads it, so parsing its output yields an equal value.
//!
//! Stylesheet parsing emits a trace-level `parse_sheet` span with its byte
//! count. Invalid rules remain caller-reported errors, not log events.

mod diagnostic;
mod functions;
mod i18n;
mod interpolate;
mod keywords;
pub mod manifest;
mod native;
mod native_interpolate;
mod native_value;
mod parse;
/// Shared analytic spring and following solvers.
pub mod physics;
mod properties;
mod registry;
mod selectors;
mod serialize;
/// SVG presentation-attribute lookup and value parsing.
pub mod svg;
mod timing;
mod transform;
mod uncomment;
mod urls;
/// Typed property values and their component parsers.
pub mod values;

/// The CSS tokenizer-parser a [`Syntax::Native`] grammar reads.
pub use cssparser::Parser;

pub use crate::{
	diagnostic::{GrammarError, PResult, invalid},
	functions::{
		FilterFnId, FilterIdentity, ImageFnId, MAX_REGISTERED_FUNCTIONS, PaintSourceId, ParseArgs,
		filter_fn, image_fn, register_filter_fn, register_image_fn, register_paint_name,
	},
	interpolate::{
		IDENTITY, interpolate, interpolate_matrices, interpolate_property, lerp_color, lerp_length,
		lerp_transforms, transform_matrix,
	},
	keywords::Keyword,
	native_value::{Absolutize, Native, NativeValue},
	parse::{
		Links, contains_light_dark, contains_var, for_each_var, parse_expanded, parse_inline,
		parse_stylesheet, parse_stylesheet_deferred, parse_value, pick_light_dark,
		resolve_unresolved, substitute_vars, validate_sheet,
	},
	properties::{IGNORED_PROPERTIES, Invalidation, Property, translate_webkit_mask_composite},
	registry::{PropertyDesc, Syntax, register_property, registrations},
	selectors::{
		AttrOp, AttrSelector, Combinator, Compound, HighlightName, Nth, ParsedSelectorTree,
		PseudoClass, PseudoElement, RelativeSearch, Selector, SelectorArgument, SelectorCompound,
		SelectorMatcher, SelectorPseudo, SelectorScope, SelectorTree, pack_specificity,
		parse_selectors,
	},
	serialize::CssColor,
	timing::{StepPosition, TimingFunction},
	transform::Transform,
	uncomment::{uncomment, uncommented_len},
	urls::rewrite_urls,
	values::{
		AutoRepeat, BasicClipGeometry, BgRepeat, BgSize, CH_EM, Calc, ClipBox, ClipPath, ClipShape,
		ColorStop, ConicGradient, ContentItem, CssWide, FilterFn, FitMode, FitTarget, FontFamily,
		FontLengthMetrics, GenericFamily, Glass, GradientInterpolation, GridLine, Image, InsetRect,
		Length, LengthContext, Ligatures, LinearDirection, LinearGradient, PaintFallback, Position,
		RadialGradient, RadialShape, RadialSize, RepeatStyle, ScrollAxis, Scroller, Shadow,
		ShapeRadius, TextFit, Timeline, TrackList, TrackSize, TransitionTarget, Unit, Value,
	},
};

/// Primitive parsers the grammars apps register ([`Syntax::Native`],
/// [`register_filter_fn`], [`register_image_fn`]) build on.
pub mod grammar {
	use stencil_color::Rgba;

	use crate::{ColorStop, Image, Length, PResult, Parser, native, values};

	macro_rules! component {
		($doc:literal, $module:ident:: $name:ident -> $value:ty) => {
			#[doc = $doc]
			pub fn $name(input: &mut Parser<'_>) -> PResult<$value> {
				$module::$name(input).map_err(|error| error.into())
			}
		};
	}

	component!("Parses a finite length or percentage.", native::length -> Length);
	component!("Parses a finite, nonnegative length or percentage.", native::nonnegative_length -> Length);
	component!("Parses an angle in degrees.", values::angle -> f32);
	component!("Parses a color other than `currentColor`.", values::color -> Rgba);
	component!("Parses a color; `None` represents `currentColor`.", values::color_or_current -> Option<Rgba>);
	component!("Parses a gradient's color stop list.", values::color_stops -> Vec<ColorStop>);
	component!("Parses an identifier and lowercases it.", values::ident_lower -> String);
	component!("Parses an image, including `none`.", values::image -> Image);
	component!("Parses an integer.", values::integer -> i32);
	component!("Parses a number.", values::number -> f32);
	component!("Parses a time in seconds.", values::time -> f32);
	component!("Parses a `url()` token.", values::url -> String);
}

/// The color scheme an element's `light-dark()` picks under: its computed
/// `color-scheme`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scheme {
	/// `light`, or `normal` (the page's default).
	#[default]
	Light,
	/// `dark`.
	Dark,
}

impl Scheme {
	/// The scheme a computed `color-scheme` value selects: `dark` when it
	/// lists `dark` without `light`, else light.
	#[must_use]
	pub fn of(color_scheme: &Value) -> Self {
		match color_scheme {
			Value::Keywords(list)
				if list.contains(&Keyword::Dark) && !list.contains(&Keyword::Light) =>
			{
				Self::Dark
			},
			_ => Self::Light,
		}
	}
}

/// A parse error with its source location.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{file}:{line}:{column}: {message}")]
pub struct ParseError {
	/// Source name (`parse_stylesheet`'s `source`, `<inline>` or `<value>`).
	pub file:    String,
	/// 1-based line.
	pub line:    u32,
	/// 1-based column.
	pub column:  u32,
	/// What went wrong, quoting the offending source.
	pub message: String,
}

impl ParseError {
	/// Wraps a cssparser error.
	pub(crate) fn from_css(
		file: &str,
		line: u32,
		column: u32,
		error: &cssparser::ParseError<diagnostic::Cause<'_>>,
	) -> Self {
		Self { file: file.to_owned(), line, column, message: error.to_string() }
	}
}

/// A parsed stylesheet: its rules' declarations parsed (`D` =
/// `Vec<Declaration>`, [`parse_stylesheet`]) or left as source text
/// ([`Deferred`], [`parse_stylesheet_deferred`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stylesheet<D = Vec<Declaration>> {
	/// Style rules in source order (rules inside `@media` carry their query).
	pub rules:      Vec<StyleRule<D>>,
	/// `@keyframes` blocks in source order.
	pub keyframes:  Vec<Keyframes>,
	/// `@font-face` blocks in source order.
	pub font_faces: Vec<FontFace>,
	/// Cascade layers the sheet declares (`@layer`), in order of first
	/// declaration: the order they cascade in, sublayers within their parent.
	pub layers:     Vec<Layer>,
}

/// A cascade layer a sheet declares ([`Stylesheet::layers`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
	/// The enclosing layer's index (`None`: a top-level layer).
	pub parent: Option<usize>,
	/// Its name within the parent; `None` for an anonymous `@layer { }`,
	/// which no other block joins.
	pub name:   Option<String>,
}

impl<D> Stylesheet<D> {
	/// The index of layer `path` (`theme.dark` as `["theme", "dark"]`)
	/// inside `parent`, declaring it and its missing ancestors.
	///
	/// # Panics
	/// When `path` is empty.
	pub fn declare_layer(&mut self, parent: Option<usize>, path: &[String]) -> usize {
		let mut at = parent;
		for part in path {
			let found = self
				.layers
				.iter()
				.position(|l| l.parent == at && l.name.as_deref() == Some(part.as_str()));
			at = Some(found.unwrap_or_else(|| {
				self
					.layers
					.push(Layer { parent: at, name: Some(part.clone()) });
				self.layers.len() - 1
			}));
		}
		at.expect("a layer path has a name")
	}

	/// Declares a new anonymous layer inside `parent`, returning its index.
	pub fn anonymous_layer(&mut self, parent: Option<usize>) -> usize {
		self.layers.push(Layer { parent, name: None });
		self.layers.len() - 1
	}

	/// The last `@keyframes` with `name` (later blocks win, as in CSS).
	#[must_use]
	pub fn keyframes_named(&self, name: &str) -> Option<&Keyframes> {
		self.keyframes.iter().rev().find(|k| k.name == name)
	}
}

/// One style rule.
///
/// Nesting is flattened: a nested rule is a rule of its own on its resolved
/// selectors, after its parent, and declarations that follow a nested rule
/// are another rule on the parent's selectors at their place. A rule with no
/// declarations files nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule<D = Vec<Declaration>> {
	/// The selector list.
	pub selectors:    Vec<Selector>,
	/// Declarations in source order, shorthands expanded where possible; or
	/// where their text is ([`Deferred`]).
	pub declarations: D,
	/// Enclosing `@media` conditions, combined.
	pub media:        Option<MediaQuery>,
	/// Enclosing selector scopes and size queries, outermost first.
	pub conditions:   Vec<RuleCondition>,
	/// Included only in the before-change cascade on first presentation.
	pub starting:     bool,
	/// Enclosing cascade layer ([`Stylesheet::layers`] index; `None`:
	/// unlayered, which outranks every layer).
	pub layer:        Option<usize>,
	/// 1-based source line of the rule's start (for declarations after a
	/// nested rule, the first one's): its order within the sheet.
	pub line:         u32,
	/// Column of that start; breaks `line` ties between rules on one line.
	pub column:       u32,
}

/// A style rule's declarations left unparsed by [`parse_stylesheet_deferred`]:
/// where their text is in the sheet's source. [`Deferred::parse`] parses
/// them into what [`parse_stylesheet`] would have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deferred {
	/// Byte offset of the first declaration.
	start: usize,
	/// Byte offset just past the last declaration.
	end:   usize,
	/// 0-based line of `start`, so errors report the sheet's lines.
	line:  u32,
}

/// One declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
	/// The longhand (or, for [`DeclValue::Unresolved`], possibly a shorthand).
	pub property:  Property,
	/// The value.
	pub value:     DeclValue,
	/// `!important`.
	pub important: bool,
}

/// A declaration's value.
#[derive(Clone, Debug, PartialEq)]
pub enum DeclValue {
	/// A typed value.
	Value(Value),
	/// Raw text containing `var()`; shorthands expand after substitution.
	Unresolved(String),
	/// A custom property (`--name: raw text`).
	Custom {
		/// The property name including `--`.
		name:  String,
		/// The raw value text (trimmed).
		value: String,
	},
}

/// An enclosing stylesheet condition that depends on the matched element.
#[derive(Clone, Debug, PartialEq)]
pub enum RuleCondition {
	/// The nearest matching ancestor (inclusive), excluding limit subtrees.
	Scope {
		/// Selector list introducing a scope, empty for an implicit root.
		roots:  Vec<Selector>,
		/// Selector list excluding subtrees within that scope.
		limits: Vec<Selector>,
	},
	/// A size query against the nearest eligible ancestor with the given name.
	Container(ContainerQuery),
}

/// Resolves one `@scope` boundary in a host tree. `outer` is the enclosing
/// root; walking never crosses it. Limits are matched with the chosen root
/// as `:scope`, and exclude their entire subtree. The distance orders rules
/// at equal origin, layer and specificity.
pub fn scoped_ancestor<E: Copy + Eq>(
	subject: E,
	outer: E,
	parent: impl Fn(E) -> Option<E>,
	introduces: impl Fn(E) -> bool,
	limit: Option<impl Fn(E, E) -> bool>,
) -> Option<(E, u32)> {
	let mut candidate = subject;
	let mut hops = 0u32;
	loop {
		if introduces(candidate) {
			let mut excluded = false;
			if let Some(excludes) = &limit {
				let mut n = subject;
				while n != candidate {
					if excludes(n, candidate) {
						excluded = true;
						break;
					}
					n = parent(n)?;
				}
			}
			if !excluded {
				return Some((candidate, hops));
			}
			// A limit containing :scope may exclude the subject from this
			// instance without excluding it from a farther matching root.
		}
		if candidate == outer {
			return None;
		}
		candidate = parent(candidate)?;
		hops = hops.saturating_add(1);
	}
}

/// A conjunction of size bounds in CSS pixels. Logical axes
/// follow the query container's writing mode.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerQuery {
	/// The optional case-sensitive container name.
	pub name:   Option<String>,
	/// Feature comparisons in prelude order, in local CSS pixels.
	pub bounds: Vec<(SizeAxis, SizeComparison, SizeThreshold)>,
}

/// A size query reads custom properties on the selected container, not on
/// the descendant the rule styles.
#[derive(Clone, Debug, PartialEq)]
pub enum SizeThreshold {
	/// An absolute length folded at parse time.
	Px(f32),
	/// A length expression requiring `var()` substitution.
	Deferred(String),
}

/// Relates the container's local CSS size to a threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeComparison {
	/// `<`
	Less,
	/// `<=`
	AtMost,
	/// `=`
	Equal,
	/// `>=`
	AtLeast,
	/// `>`
	Greater,
}

impl SizeComparison {
	/// Tests the used size against a threshold in the same units.
	#[must_use]
	pub fn matches(self, size: f32, threshold: f32) -> bool {
		match self {
			Self::Less => size < threshold,
			Self::AtMost => size <= threshold,
			Self::Equal => size == threshold,
			Self::AtLeast => size >= threshold,
			Self::Greater => size > threshold,
		}
	}

	fn reversed(self) -> Self {
		match self {
			Self::Less => Self::Greater,
			Self::AtMost => Self::AtLeast,
			Self::Equal => Self::Equal,
			Self::AtLeast => Self::AtMost,
			Self::Greater => Self::Less,
		}
	}
}

/// Axis read by a size container feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeAxis {
	/// Physical width.
	Width,
	/// Physical height.
	Height,
	/// Size along the text flow.
	Inline,
	/// Size perpendicular to the text flow.
	Block,
}

/// A supported `@media` condition (all present features must match).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaQuery {
	/// `(max-width: N px)`.
	pub max_width:            Option<f32>,
	/// `(max-height: N px)`.
	pub max_height:           Option<f32>,
	/// `(prefers-reduced-motion: reduce)`.
	pub reduced_motion:       bool,
	/// `prefers-reduced-transparency`: `reduce` is true, `no-preference` false;
	/// requires `reduce-transparency`.
	#[cfg(feature = "reduce-transparency")]
	pub reduced_transparency: Option<bool>,
	/// `prefers-contrast`: `more` is true, `no-preference` false.
	pub increased_contrast:   Option<bool>,
	/// `prefers-color-scheme`: `light` or `dark`.
	pub color_scheme:         Option<Scheme>,
	/// Contradictory features (including nested conditions) never match.
	pub never_matches:        bool,
}

/// What `@media` features match against: the viewport and the user's
/// appearance and accessibility preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaEnv {
	/// Viewport width in CSS px.
	pub width:                f32,
	/// Viewport height in CSS px.
	pub height:               f32,
	/// `prefers-reduced-motion: reduce`.
	pub reduced_motion:       bool,
	/// `prefers-reduced-transparency: reduce`; requires `reduce-transparency`.
	#[cfg(feature = "reduce-transparency")]
	pub reduced_transparency: bool,
	/// `prefers-contrast: more`.
	pub increased_contrast:   bool,
	/// `prefers-color-scheme`.
	pub color_scheme:         Scheme,
}

impl MediaQuery {
	/// Whether the query matches `env`.
	#[must_use]
	pub fn matches(&self, env: &MediaEnv) -> bool {
		#[cfg(feature = "reduce-transparency")]
		let transparency_matches = self
			.reduced_transparency
			.is_none_or(|v| v == env.reduced_transparency);
		#[cfg(not(feature = "reduce-transparency"))]
		let transparency_matches = true;
		!self.never_matches
			&& self.max_width.is_none_or(|w| env.width <= w)
			&& self.max_height.is_none_or(|h| env.height <= h)
			&& (!self.reduced_motion || env.reduced_motion)
			&& transparency_matches
			&& self
				.increased_contrast
				.is_none_or(|v| v == env.increased_contrast)
			&& self.color_scheme.is_none_or(|s| s == env.color_scheme)
	}

	/// Both conditions at once (an `@media` nested in another).
	#[must_use]
	pub fn and(self, other: Self) -> Self {
		let min = |a: Option<f32>, b: Option<f32>| match (a, b) {
			(Some(a), Some(b)) => Some(a.min(b)),
			(a, b) => a.or(b),
		};
		#[cfg(feature = "reduce-transparency")]
		let transparency_conflicts = matches!((self.reduced_transparency, other.reduced_transparency), (Some(a), Some(b)) if a != b);
		#[cfg(not(feature = "reduce-transparency"))]
		let transparency_conflicts = false;
		Self {
			max_width: min(self.max_width, other.max_width),
			max_height: min(self.max_height, other.max_height),
			reduced_motion: self.reduced_motion || other.reduced_motion,
			#[cfg(feature = "reduce-transparency")]
			reduced_transparency: self.reduced_transparency.or(other.reduced_transparency),
			increased_contrast: self.increased_contrast.or(other.increased_contrast),
			color_scheme: self.color_scheme.or(other.color_scheme),
			never_matches: self.never_matches
				|| other.never_matches
				|| transparency_conflicts
				|| matches!((self.increased_contrast, other.increased_contrast), (Some(a), Some(b)) if a != b)
				|| matches!((self.color_scheme, other.color_scheme), (Some(a), Some(b)) if a != b),
		}
	}
}

/// A `@keyframes` block.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframes {
	/// Animation name.
	pub name:   String,
	/// Keyframe rules in source order.
	pub frames: Vec<Keyframe>,
}

/// One keyframe rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
	/// Offsets in `0..=1` (`from` = 0, `to` = 1, `70%,100%` = two offsets).
	pub offsets:      Vec<f32>,
	/// Declarations (may include `animation-timing-function`).
	pub declarations: Vec<Declaration>,
}

/// A `@font-face` block.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
	/// `font-family`.
	pub family: String,
	/// The first `url()` in `src`.
	pub src:    String,
	/// `font-weight` range (single weights are `(w, w)`; default 400).
	pub weight: (f32, f32),
}
