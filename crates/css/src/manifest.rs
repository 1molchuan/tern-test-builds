//! Provider manifests: what a stylesheet provider supplies to the sheets
//! that link it, for [`crate::validate_sheet`].
//!
//! A provider (a theme pack, an app's shell sheets, an effect crate) owns a
//! `.tokens` manifest listing the custom properties it defines and the
//! extension grammar it registers at run time. A compiled sheet links the
//! manifests it actually reads from (`sheet!(…, tokens = "styles/x.tokens")`);
//! nothing else is in scope, so a read of a token no linked provider supplies
//! is an error at build time rather than a silently initial value at run
//! time. Line grammar:
//!
//! ```text
//! # A comment line.
//! @use ../../kit/styles/theme.tokens      another manifest, relative to this one
//! --t1 <color> "Primary text."            a token its sheets define
//! --n <integer> inline                    set from Rust on the elements in scope
//! --fm-lbl <length> optional              may be absent: readers keep a fallback
//! @scope html.tn-phone                    the following tokens exist only there
//! --ph-bar-h <length>
//! @scope                                  back to the whole document
//! @property -stencil-progress <number>    a longhand registered at run time
//! @function image omp-intro               an `<image>` function registered at run time
//! @function filter monochrome             a `<filter-function>` registered at run time
//! ```
//!
//! Syntaxes are the CSS Properties and Values subset [`ValueSyntax`] reads:
//! alternatives over data types and keywords with `+`/`#` multipliers, or
//! `*` for a value only the cascade types (the provider's native grammar).

use std::{
	collections::{HashMap, HashSet},
	fmt,
	path::{Path, PathBuf},
};

use cssparser::{ParseError as CssError, Parser, Token as CssToken};

use crate::{
	diagnostic::{Cause, ResultAt},
	properties::{Property, longhand_value},
	selectors::{Compound, Selector, parse_selectors},
	values::{self, Length, Value},
};

/// A value grammar in the CSS Properties and Values syntax subset manifests
/// use (`<length> | none`, `<color>+`, `*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueSyntax {
	/// `*`: any value. Readers of it are typed by the cascade alone.
	Universal,
	/// One of these components.
	Alternatives(Vec<Component>),
}

/// One alternative of a [`ValueSyntax`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
	/// What it matches once.
	pub term:     Term,
	/// How many times.
	pub repeated: Multiplier,
}

/// How a [`Component`] repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Multiplier {
	/// Once.
	One,
	/// `+`: one or more, space-separated.
	Space,
	/// `#`: one or more, comma-separated.
	Comma,
}

/// What a [`Component`] matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
	/// A keyword, matched ASCII case-insensitively.
	Keyword(String),
	/// A data type.
	Type(DataType),
}

/// The data types manifests name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DataType {
	/// `<color>` (`currentcolor` included).
	Color,
	/// `<length>`.
	Length,
	/// `<length-percentage>`.
	LengthPercentage,
	/// `<percentage>`.
	Percentage,
	/// `<number>`.
	Number,
	/// `<integer>`.
	Integer,
	/// `<time>`.
	Time,
	/// `<angle>`.
	Angle,
	/// `<image>`: one `background-image` layer.
	Image,
	/// `<filter-value-list>`: a `filter` / `backdrop-filter` value but `none`.
	Filter,
	/// `<shadow>`: a `box-shadow` value but `none`, one or more shadows.
	Shadow,
	/// `<easing-function>`.
	Easing,
	/// `<font-family>`: a `font-family` list.
	FontFamily,
	/// `<transform-list>`.
	Transform,
	/// `<custom-ident>`.
	CustomIdent,
	/// `<dashed-ident>`.
	DashedIdent,
	/// `<string>`.
	String,
}

/// Every data type with its syntax name.
const DATA_TYPES: &[(&str, DataType)] = &[
	("color", DataType::Color),
	("length", DataType::Length),
	("length-percentage", DataType::LengthPercentage),
	("percentage", DataType::Percentage),
	("number", DataType::Number),
	("integer", DataType::Integer),
	("time", DataType::Time),
	("angle", DataType::Angle),
	("image", DataType::Image),
	("filter-value-list", DataType::Filter),
	("shadow", DataType::Shadow),
	("easing-function", DataType::Easing),
	("font-family", DataType::FontFamily),
	("transform-list", DataType::Transform),
	("custom-ident", DataType::CustomIdent),
	("dashed-ident", DataType::DashedIdent),
	("string", DataType::String),
];

impl DataType {
	/// Its syntax name, without the angle brackets.
	#[must_use]
	pub fn name(self) -> &'static str {
		DATA_TYPES
			.iter()
			.find(|(_, t)| *t == self)
			.map_or("", |(name, _)| name)
	}

	/// Whether one value of it is a list on its own, so it takes no
	/// multiplier.
	const fn is_list(self) -> bool {
		matches!(self, Self::Filter | Self::Shadow | Self::FontFamily | Self::Transform)
	}

	/// The values standing for it when a reader is checked: one per shape the
	/// reader's grammar may treat differently.
	const fn samples(self) -> &'static [&'static str] {
		match self {
			Self::Color => &["red"],
			Self::Length => &["1px"],
			Self::LengthPercentage => &["1px", "1%"],
			Self::Percentage => &["1%"],
			Self::Number => &["1.5"],
			Self::Integer => &["1"],
			Self::Time => &["1s"],
			Self::Angle => &["1deg"],
			Self::Image => &["linear-gradient(red, blue)"],
			Self::Filter => &["blur(1px)"],
			Self::Shadow => &["0 1px 2px red"],
			Self::Easing => &["ease"],
			Self::FontFamily => &["sans-serif"],
			Self::Transform => &["scale(1)"],
			Self::CustomIdent => &["x"],
			Self::DashedIdent => &["--x"],
			Self::String => &["\"x\""],
		}
	}

	/// Parses one value of it.
	fn parse<'i>(self, input: &mut Parser<'i>) -> ResultAt<'i, ()> {
		let probe = |property: Property, input: &mut Parser<'i>| -> ResultAt<'i, ()> {
			// Longhands encode `none` as an empty list or a missing image layer.
			let none = match longhand_value(property, input)? {
				Value::Wide(_) => return Err(CssError::custom(Cause::Literal("a CSS-wide keyword"))),
				Value::Filters(list) => list.is_empty(),
				Value::Shadows(list) => list.is_empty(),
				Value::Transforms(list) => list.is_empty(),
				Value::Images(list) => matches!(&*list, [values::Image::None]),
				_ => false,
			};
			if none {
				return Err(CssError::custom(Cause::Literal("`none`")));
			}
			Ok(())
		};
		match self {
			Self::Color => values::color_or_current(input).map(|_| ()),
			Self::Length => match values::length(input, false)? {
				Length::Percent(_) => Err(CssError::custom(Cause::Literal("a percentage"))),
				_ => Ok(()),
			},
			Self::LengthPercentage => values::length(input, false).map(|_| ()),
			Self::Percentage => {
				if matches!(input.next()?, CssToken::Percentage { .. }) {
					Ok(())
				} else {
					Err(CssError::custom(Cause::Literal("expected a percentage")))
				}
			},
			Self::Number => values::number(input).map(|_| ()),
			Self::Integer => values::integer(input).map(|_| ()),
			Self::Time => values::time(input).map(|_| ()),
			Self::Angle => values::angle(input).map(|_| ()),
			Self::Image => {
				let state = input.state();
				let comma = std::iter::from_fn(|| input.next().ok().cloned())
					.any(|t| matches!(t, CssToken::Comma));
				input.reset(&state);
				if comma {
					return Err(CssError::custom(Cause::Literal("more than one image")));
				}
				probe(Property::BackgroundImage, input)
			},
			Self::Filter => probe(Property::Filter, input),
			Self::Shadow => probe(Property::BoxShadow, input),
			Self::Easing => probe(Property::TransitionTimingFunction, input),
			Self::FontFamily => probe(Property::FontFamily, input),
			Self::Transform => probe(Property::Transform, input),
			Self::CustomIdent => {
				let name = input.expect_ident_cloned()?;
				let wide = ["initial", "inherit", "unset", "revert", "revert-layer", "default"];
				if name.starts_with("--") || wide.iter().any(|w| name.eq_ignore_ascii_case(w)) {
					return Err(CssError::custom(Cause::Literal("not a <custom-ident>")));
				}
				Ok(())
			},
			Self::DashedIdent => {
				let name = input.expect_ident_cloned()?;
				if name.len() > 2 && name.starts_with("--") {
					Ok(())
				} else {
					Err(CssError::custom(Cause::Literal("not a <dashed-ident>")))
				}
			},
			Self::String => input.expect_string().map(|_| ()).map_err(Into::into),
		}
	}
}

impl ValueSyntax {
	/// Parses a syntax string (`<length> | none`, `<color>+`, `*`).
	///
	/// # Errors
	/// Describes the first part that is not one.
	pub fn parse(src: &str) -> Result<Self, String> {
		let src = src.trim();
		if src == "*" {
			return Ok(Self::Universal);
		}
		let mut alternatives = Vec::new();
		for part in src.split('|') {
			let part = part.trim();
			let (body, repeated) = if let Some(body) = part.strip_suffix('+') {
				(body, Multiplier::Space)
			} else if let Some(body) = part.strip_suffix('#') {
				(body, Multiplier::Comma)
			} else {
				(part, Multiplier::One)
			};
			let term = if let Some(name) = body.strip_prefix('<').and_then(|b| b.strip_suffix('>')) {
				let Some(&(_, ty)) = DATA_TYPES.iter().find(|(n, _)| *n == name) else {
					return Err(format!("unknown data type `<{name}>` in `{src}`"));
				};
				if ty.is_list() && repeated != Multiplier::One {
					return Err(format!("`<{name}>` is a list already and takes no multiplier"));
				}
				Term::Type(ty)
			} else if !body.is_empty()
				&& body
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
			{
				Term::Keyword(body.to_ascii_lowercase())
			} else {
				return Err(format!("`{part}` is neither a `<type>` nor a keyword in `{src}`"));
			};
			alternatives.push(Component { term, repeated });
		}
		Ok(Self::Alternatives(alternatives))
	}

	/// Whether `value` matches the syntax: wholly one of its alternatives.
	/// Always true for [`Self::Universal`].
	#[must_use]
	pub fn matches(&self, value: &str) -> bool {
		match self {
			Self::Universal => true,
			Self::Alternatives(alternatives) => alternatives.iter().any(|c| {
				let mut input = Parser::new(value);
				input.parse_entirely(|i| c.parse(i)).is_ok()
			}),
		}
	}

	/// Values standing for every shape the syntax admits, for checking a
	/// reader's grammar; `None` for [`Self::Universal`], which only the
	/// cascade can type.
	#[must_use]
	pub fn samples(&self) -> Option<Vec<String>> {
		match self {
			Self::Universal => None,
			Self::Alternatives(alternatives) => Some(
				alternatives
					.iter()
					.flat_map(|c| {
						let one: Vec<String> = match &c.term {
							Term::Keyword(k) => vec![k.clone()],
							Term::Type(t) => t.samples().iter().map(|&s| s.to_owned()).collect(),
						};
						// A list stands as two items: what a reader of one sees,
						// and what a reader of a single value refuses.
						let separator = match c.repeated {
							Multiplier::One => return one,
							Multiplier::Space => " ",
							Multiplier::Comma => ", ",
						};
						one.into_iter()
							.map(|s| format!("{s}{separator}{s}"))
							.collect()
					})
					.collect(),
			),
		}
	}
}

impl Component {
	/// Parses this component's value, all of `input`.
	fn parse<'i>(&self, input: &mut Parser<'i>) -> ResultAt<'i, ()> {
		let one = |input: &mut Parser<'i>| -> ResultAt<'i, ()> {
			match &self.term {
				Term::Keyword(k) => input.expect_ident_matching(k).map_err(Into::into),
				Term::Type(t) => t.parse(input),
			}
		};
		match self.repeated {
			Multiplier::One => one(input),
			Multiplier::Space => {
				one(input)?;
				while !input.is_exhausted() {
					one(input)?;
				}
				Ok(())
			},
			Multiplier::Comma => input.parse_comma_separated(|i| one(i)).map(|_| ()),
		}
	}
}

impl fmt::Display for ValueSyntax {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Universal => f.write_str("*"),
			Self::Alternatives(alternatives) => {
				for (i, c) in alternatives.iter().enumerate() {
					if i > 0 {
						f.write_str(" | ")?;
					}
					match &c.term {
						Term::Keyword(k) => f.write_str(k)?,
						Term::Type(t) => write!(f, "<{}>", t.name())?,
					}
					f.write_str(match c.repeated {
						Multiplier::One => "",
						Multiplier::Space => "+",
						Multiplier::Comma => "#",
					})?;
				}
				Ok(())
			},
		}
	}
}

/// Where a token's value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
	/// The provider's sheets define it on its scope.
	Sheet,
	/// The provider's code sets it on the elements in its scope (`inline`).
	Inline,
	/// It may be absent anywhere (`optional`): every reader keeps a fallback.
	Optional,
}

/// A custom property a provider supplies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
	/// The property, with its `--`.
	pub name:   String,
	/// What it holds.
	pub syntax: ValueSyntax,
	/// Where it exists: a selector list of single compounds, an element
	/// matching one or inside one (`None`: the whole document).
	pub scope:  Option<Scope>,
	/// Where its value comes from.
	pub source: Source,
	/// What it is for.
	pub doc:    String,
	/// The manifest declaring it, for messages.
	pub origin: String,
}

/// A token's `@scope`: the elements matching one of its compounds and their
/// descendants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
	/// The selector text, for messages.
	pub text:      String,
	/// One compound per selector of the list.
	pub compounds: Vec<Compound>,
}

impl Scope {
	/// Whether every element `selector` matches is inside this scope:
	/// some compound the subject must satisfy, itself or an ancestor it
	/// reaches through descendant or child combinators, has every part of one
	/// of the scope's compounds.
	#[must_use]
	pub fn covers(&self, selector: &Selector) -> bool {
		let mut inside = true;
		for (combinator, compound) in selector.parts.iter().rev() {
			if inside && self.compounds.iter().any(|scope| contains(compound, scope)) {
				return true;
			}
			// A sibling's compound says nothing about the subject's ancestors,
			// but the compounds before the sibling's do again.
			inside = !combinator.is_sibling();
		}
		false
	}

	/// Whether the scope root selector list `roots` (an `@scope` prelude)
	/// only introduces elements inside this scope.
	#[must_use]
	pub fn covers_roots(&self, roots: &[Selector]) -> bool {
		!roots.is_empty() && roots.iter().all(|r| self.covers(r))
	}
}

/// Whether `compound` requires everything `scope` does.
fn contains(compound: &Compound, scope: &Compound) -> bool {
	(scope.tag.is_none() || scope.tag == compound.tag)
		&& (scope.id.is_none() || scope.id == compound.id)
		&& scope.classes.iter().all(|c| compound.classes.contains(c))
		&& scope.attrs.iter().all(|a| compound.attrs.contains(a))
		&& scope.pseudo.iter().all(|p| compound.pseudo.contains(p))
}

/// A longhand a provider registers at run time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
	/// Its name.
	pub name:   String,
	/// Its grammar as the provider parses it.
	pub syntax: ValueSyntax,
	/// The manifest declaring it.
	pub origin: String,
}

/// What a provider's run-time function produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FunctionKind {
	/// An `<image>` (`register_image_fn`).
	Image,
	/// A `<filter-function>` (`register_filter_fn`).
	Filter,
}

impl FunctionKind {
	/// A built-in value of the same kind standing for a call in a reader.
	#[must_use]
	pub const fn sample(self) -> &'static str {
		match self {
			Self::Image => "linear-gradient(red, blue)",
			Self::Filter => "blur(1px)",
		}
	}
}

/// One manifest file, parsed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
	/// Manifests it builds on (`@use`), relative to it.
	pub uses:       Vec<String>,
	/// The tokens it lists.
	pub tokens:     Vec<Token>,
	/// The longhands it registers.
	pub properties: Vec<Extension>,
	/// The functions it registers.
	pub functions:  Vec<(String, FunctionKind)>,
}

impl Manifest {
	/// Parses manifest `src`, named `origin` in messages.
	///
	/// # Errors
	/// `origin:line: what` for the first malformed line.
	pub fn parse(src: &str, origin: &str) -> Result<Self, String> {
		let mut manifest = Self::default();
		let mut scope = None;
		let mut seen = HashSet::new();
		for (n, line) in src.lines().enumerate() {
			let at = |what: String| format!("{origin}:{}: {what}", n + 1);
			let line = line.trim();
			if line.is_empty() || line.starts_with('#') {
				continue;
			}
			let (head, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
			let rest = rest.trim();
			match head {
				"@use" if !rest.is_empty() => manifest.uses.push(rest.to_owned()),
				"@scope" if rest.is_empty() => scope = None,
				"@scope" => {
					let selectors = parse_selectors(rest).map_err(|e| at(e.message))?;
					let compounds = selectors
						.iter()
						.map(|s| match (&s.parts[..], &s.pseudo_element) {
							([(_, compound)], None) => Ok(compound.clone()),
							_ => Err(at(format!("`@scope {rest}`: a scope is a list of compounds"))),
						})
						.collect::<Result<_, _>>()?;
					scope = Some(Scope { text: rest.to_owned(), compounds });
				},
				"@property" => {
					let (name, syntax) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
					if name.starts_with("--") || name.is_empty() {
						return Err(at(format!("`@property {name}` names no longhand")));
					}
					let syntax = ValueSyntax::parse(syntax).map_err(at)?;
					manifest.properties.push(Extension {
						name: name.to_ascii_lowercase(),
						syntax,
						origin: origin.to_owned(),
					});
				},
				"@function" => {
					let kind = match rest.split_once(char::is_whitespace) {
						Some(("image", name)) => (name.trim(), FunctionKind::Image),
						Some(("filter", name)) => (name.trim(), FunctionKind::Filter),
						_ => {
							return Err(at(format!("`@function {rest}`: expected `image|filter <name>`")));
						},
					};
					manifest
						.functions
						.push((kind.0.to_ascii_lowercase(), kind.1));
				},
				name if name.starts_with("--") && name.len() > 2 => {
					let (rest, doc) = match rest.split_once('"') {
						Some((rest, doc)) => (rest.trim(), doc.trim_end_matches('"')),
						None => (rest, ""),
					};
					let (syntax, source) = match rest.rsplit_once(char::is_whitespace) {
						Some((syntax, "inline")) => (syntax, Source::Inline),
						Some((syntax, "optional")) => (syntax, Source::Optional),
						_ => (rest, Source::Sheet),
					};
					if !seen.insert((name.to_owned(), scope.as_ref().map(|s: &Scope| s.text.clone()))) {
						return Err(at(format!("`{name}` is listed twice in one scope")));
					}
					manifest.tokens.push(Token {
						name: name.to_owned(),
						syntax: ValueSyntax::parse(syntax).map_err(at)?,
						scope: scope.clone(),
						source,
						doc: doc.to_owned(),
						origin: origin.to_owned(),
					});
				},
				_ => return Err(at(format!("unexpected `{line}`"))),
			}
		}
		Ok(manifest)
	}
}

/// The manifests a sheet links, merged: what it may read and use.
#[derive(Clone, Debug, Default)]
pub struct Providers {
	/// Tokens by name; several when providers disagree (each is possible).
	tokens:     HashMap<String, Vec<Token>>,
	/// Registered longhands by name.
	properties: HashMap<String, Extension>,
	/// Registered functions by name.
	functions:  HashMap<String, FunctionKind>,
	/// The manifest files read, in load order.
	files:      Vec<PathBuf>,
}

impl Providers {
	/// No provider: only a sheet's own custom properties are in scope.
	#[must_use]
	pub fn new() -> Self {
		Self::default()
	}

	/// Loads manifest `path` and every manifest it `@use`s.
	///
	/// # Errors
	/// A file that cannot be read or parsed, or two manifests registering
	/// one extension name differently.
	pub fn load(path: &Path) -> Result<Self, String> {
		let mut providers = Self::new();
		providers.load_file(path)?;
		Ok(providers)
	}

	fn load_file(&mut self, path: &Path) -> Result<(), String> {
		let path = path
			.canonicalize()
			.map_err(|e| format!("{}: {e}", path.display()))?;
		if self.files.contains(&path) {
			return Ok(());
		}
		self.files.push(path.clone());
		let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
		let manifest = Manifest::parse(&src, &path.display().to_string())?;
		let dir = path.parent().unwrap_or(Path::new("."));
		for used in &manifest.uses {
			self.load_file(&dir.join(used))?;
		}
		self.add(manifest)
	}

	/// Adds a parsed manifest (its `@use`s are the caller's to add).
	///
	/// # Errors
	/// An extension name another manifest registers differently.
	pub fn add(&mut self, manifest: Manifest) -> Result<(), String> {
		for token in manifest.tokens {
			let same = self.tokens.entry(token.name.clone()).or_default();
			if !same.contains(&token) {
				same.push(token);
			}
		}
		for property in manifest.properties {
			match self.properties.get(&property.name) {
				Some(known) if known.syntax != property.syntax => {
					return Err(format!(
						"{}: `{}` is registered as `{}` by {}",
						property.origin, property.name, known.syntax, known.origin
					));
				},
				_ => {
					self.properties.insert(property.name.clone(), property);
				},
			}
		}
		for (name, kind) in manifest.functions {
			if self
				.functions
				.insert(name.clone(), kind)
				.is_some_and(|k| k != kind)
			{
				return Err(format!("`{name}()` is registered as an image and a filter"));
			}
		}
		Ok(())
	}

	/// What the linked providers say about `name` (empty: none supplies it).
	#[must_use]
	pub fn token(&self, name: &str) -> &[Token] {
		self.tokens.get(name).map_or(&[], Vec::as_slice)
	}

	/// Every token, in no particular order.
	pub fn tokens(&self) -> impl Iterator<Item = &Token> {
		self.tokens.values().flatten()
	}

	/// The registered longhand `name` (lowercase).
	#[must_use]
	pub fn property(&self, name: &str) -> Option<&Extension> {
		self.properties.get(name)
	}

	/// The registered functions with their kinds.
	pub fn functions(&self) -> impl Iterator<Item = (&str, FunctionKind)> {
		self.functions.iter().map(|(n, &k)| (n.as_str(), k))
	}

	/// The manifest files [`Self::load`] read (to rebuild when one changes).
	#[must_use]
	pub fn files(&self) -> &[PathBuf] {
		&self.files
	}
}

#[cfg(test)]
mod tests {
	use super::{Manifest, Providers, Source, ValueSyntax};

	#[test]
	fn syntaxes_match_their_values_and_reject_the_rest() {
		let syntax = |s| ValueSyntax::parse(s).unwrap();
		assert!(syntax("<length> | none").matches("calc(2px + 1em)"));
		assert!(syntax("<length> | none").matches("none"));
		assert!(!syntax("<length> | none").matches("10%"));
		assert!(syntax("<length-percentage>+").matches("1px 50% 0"));
		assert!(syntax("<color>#").matches("red, #fff"));
		assert!(!syntax("<integer>").matches("1.5"));
		assert!(syntax("<filter-value-list>").matches("blur(2px) saturate(1.5)"));
		assert!(!syntax("<filter-value-list>").matches("none"));
		assert!(!syntax("<image>").matches("linear-gradient(red, blue), none"));
		assert!(syntax("*").matches("anything at all"));
		assert_eq!(syntax("*").samples(), None);
		assert_eq!(syntax("<length-percentage> | auto").samples().unwrap(), ["1px", "1%", "auto"]);
		for bad in ["<lenght>", "<shadow>#", "a b", ""] {
			assert!(ValueSyntax::parse(bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn a_manifest_lists_scoped_sourced_tokens_and_extension_grammar() {
		let m = Manifest::parse(
			"# comment\n--t1 <color> \"Primary text.\"\n--n <integer> inline\n@scope html.tn-phone, \
			 .sheet\n--bar <length> optional\n@scope\n--after <time>\n@property -x-progress \
			 <number>\n@function image glow\n",
			"m.tokens",
		)
		.unwrap();
		let [t1, n, bar, after] = &m.tokens[..] else {
			panic!("{:?}", m.tokens)
		};
		assert_eq!(
			(t1.doc.as_str(), t1.source, t1.scope.is_none()),
			("Primary text.", Source::Sheet, true)
		);
		assert_eq!(n.source, Source::Inline);
		let scope = bar.scope.as_ref().unwrap();
		assert_eq!((scope.compounds.len(), bar.source), (2, Source::Optional));
		assert!(after.scope.is_none());
		assert_eq!(m.properties[0].name, "-x-progress");
		for bad in
			["--x", "@scope .a .b\n--x <color>", "--x <color>\n--x <length>", "@function color x"]
		{
			assert!(Manifest::parse(bad, "bad.tokens").is_err(), "{bad}");
		}
	}

	#[test]
	fn providers_load_through_use_and_reject_conflicting_grammar() {
		let dir = std::env::temp_dir().join(format!("stencil-manifest-{}", std::process::id()));
		std::fs::create_dir_all(dir.join("theme")).unwrap();
		std::fs::write(dir.join("theme/theme.tokens"), "--t1 <color>\n@property -x-p <number>\n")
			.unwrap();
		std::fs::write(dir.join("app.tokens"), "@use theme/theme.tokens\n--gap <length>\n").unwrap();
		std::fs::write(dir.join("clash.tokens"), "@use app.tokens\n@property -x-p <length>\n")
			.unwrap();
		let app = Providers::load(&dir.join("app.tokens")).unwrap();
		assert_eq!(app.files().len(), 2);
		assert_eq!(app.token("--t1").len(), 1);
		assert!(app.property("-x-p").is_some());
		assert!(Providers::load(&dir.join("clash.tokens")).is_err());
		assert!(Providers::load(&dir.join("missing.tokens")).is_err());
		std::fs::remove_dir_all(dir).unwrap();
	}
}
