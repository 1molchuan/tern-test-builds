//! Selector model: compound selectors joined by descendant/child/sibling
//! combinators, an optional trailing pseudo-element, and Selectors 4
//! specificity.

use cssparser::{Parser, Token};

use crate::{
	ParseError,
	values::{PResult, invalid, unexpected},
};

/// How a compound relates to the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Combinator {
	/// Whitespace: any ancestor.
	Descendant,
	/// `>`: the parent.
	Child,
	/// `+`: the immediately preceding element sibling.
	NextSibling,
}

/// Attribute selector operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttrOp {
	/// `[name]`.
	Exists,
	/// `[name=value]`.
	Equals,
	/// `[name~=value]` (whitespace-separated word).
	Includes,
	/// `[name|=value]` (exact or `value-` prefix).
	DashMatch,
	/// `[name^=value]`.
	Prefix,
	/// `[name$=value]`.
	Suffix,
	/// `[name*=value]`.
	Substring,
}

/// An attribute selector.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttrSelector {
	/// Attribute name (lowercase).
	pub name:             String,
	/// Match operator.
	pub op:               AttrOp,
	/// Operand (empty for [`AttrOp::Exists`]).
	pub value:            String,
	/// `i` flag: ASCII case-insensitive value comparison.
	pub case_insensitive: bool,
}

impl AttrSelector {
	/// Whether an attribute value (`None` when absent) satisfies this selector.
	#[must_use]
	pub fn matches(&self, actual: Option<&str>) -> bool {
		let Some(actual) = actual else { return false };
		let (actual, expected) = if self.case_insensitive {
			(actual.to_ascii_lowercase(), self.value.to_ascii_lowercase())
		} else {
			(actual.to_owned(), self.value.clone())
		};
		match self.op {
			AttrOp::Exists => true,
			AttrOp::Equals => actual == expected,
			AttrOp::Includes => actual.split_ascii_whitespace().any(|w| w == expected),
			AttrOp::DashMatch => {
				actual == expected
					|| actual
						.strip_prefix(expected.as_str())
						.is_some_and(|r| r.starts_with('-'))
			},
			AttrOp::Prefix => !expected.is_empty() && actual.starts_with(expected.as_str()),
			AttrOp::Suffix => !expected.is_empty() && actual.ends_with(expected.as_str()),
			AttrOp::Substring => !expected.is_empty() && actual.contains(expected.as_str()),
		}
	}
}

/// A supported pseudo-class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PseudoClass {
	/// `:hover`.
	Hover,
	/// `:active`.
	Active,
	/// `:focus`.
	Focus,
	/// `:focus-visible`.
	FocusVisible,
	/// `:focus-within`.
	FocusWithin,
	/// `:first-child`.
	FirstChild,
	/// `:last-child`.
	LastChild,
	/// `:only-child`.
	OnlyChild,
	/// `:nth-child(An+B [of <compound>#]?)`; the list filters which siblings
	/// count (and must match the element itself).
	NthChild(Nth, Option<Vec<Compound>>),
	/// `:nth-last-child(An+B [of <compound>#]?)`, counting from the end.
	NthLastChild(Nth, Option<Vec<Compound>>),
	/// `:nth-of-type(An+B)`; `:first-of-type` is `NthOfType(Nth::FIRST)`.
	NthOfType(Nth),
	/// `:nth-last-of-type(An+B)`; `:last-of-type` is
	/// `NthLastOfType(Nth::FIRST)`.
	NthLastOfType(Nth),
	/// `:root`.
	Root,
	/// `:empty`: no child elements or text (generated content does not count).
	Empty,
	/// `:not(<compound>#)`.
	Not(Vec<Compound>),
	/// `:is(<compound>#)`: any of the listed compounds.
	Is(Vec<Compound>),
}

impl PseudoClass {
	/// Whether matching depends on the element's siblings.
	#[must_use]
	pub fn is_structural(&self) -> bool {
		match self {
			Self::FirstChild
			| Self::LastChild
			| Self::OnlyChild
			| Self::NthChild(..)
			| Self::NthLastChild(..)
			| Self::NthOfType(_)
			| Self::NthLastOfType(_) => true,
			Self::Not(list) | Self::Is(list) => list
				.iter()
				.any(|c| c.pseudo.iter().any(Self::is_structural)),
			_ => false,
		}
	}
}

/// An `An+B` microsyntax value: matches 1-based positions `A*n + B` for some
/// `n >= 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Nth {
	/// Step `A`.
	pub a: i32,
	/// Offset `B`.
	pub b: i32,
}

impl Nth {
	/// `1` (the first position).
	pub const FIRST: Self = Self { a: 0, b: 1 };

	/// Whether 1-based `index` is selected.
	#[must_use]
	pub const fn matches(self, index: i32) -> bool {
		let diff = index - self.b;
		if self.a == 0 {
			diff == 0
		} else {
			diff % self.a == 0 && diff / self.a >= 0
		}
	}
}

/// A supported pseudo-element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoElement {
	/// `::before`.
	Before,
	/// `::after`.
	After,
	/// `::placeholder`.
	Placeholder,
	/// `::selection`.
	Selection,
	/// `::marker`.
	Marker,
	/// `::-webkit-scrollbar`.
	WebkitScrollbar,
}

/// A compound selector (no combinators). All empty means `*`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Compound {
	/// Type selector (lowercase), `None` for `*` or none.
	pub tag:     Option<String>,
	/// `#id`.
	pub id:      Option<String>,
	/// `.class` list.
	pub classes: Vec<String>,
	/// Attribute selectors.
	pub attrs:   Vec<AttrSelector>,
	/// Pseudo-classes.
	pub pseudo:  Vec<PseudoClass>,
}

impl Compound {
	/// Selectors 4 specificity as `(ids, classes, types)`.
	#[must_use]
	pub fn specificity(&self) -> (u32, u32, u32) {
		let mut a = u32::from(self.id.is_some());
		let mut b = count(self.classes.len()) + count(self.attrs.len());
		let mut c = u32::from(self.tag.is_some());
		for p in &self.pseudo {
			let (args, own) = match p {
				PseudoClass::Not(args) | PseudoClass::Is(args) => (Some(args), 0),
				PseudoClass::NthChild(_, of) | PseudoClass::NthLastChild(_, of) => (of.as_ref(), 1),
				_ => (None, 1),
			};
			let (na, nb, nc) = args
				.and_then(|list| list.iter().map(Self::specificity).max())
				.unwrap_or((0, 0, 0));
			a += na;
			b += nb + own;
			c += nc;
		}
		(a, b, c)
	}

	/// Whether this compound has no constraints (`*`).
	#[must_use]
	pub const fn is_universal(&self) -> bool {
		self.tag.is_none()
			&& self.id.is_none()
			&& self.classes.is_empty()
			&& self.attrs.is_empty()
			&& self.pseudo.is_empty()
	}
}

/// Saturating `usize` to `u32`.
fn count(n: usize) -> u32 {
	u32::try_from(n).unwrap_or(u32::MAX)
}

/// A complex selector.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector {
	/// Compounds left to right; each carries the combinator linking it to the
	/// previous compound (the first entry's combinator is meaningless and is
	/// [`Combinator::Descendant`]).
	pub parts:          Vec<(Combinator, Compound)>,
	/// Pseudo-element applying to the last compound.
	pub pseudo_element: Option<PseudoElement>,
	/// Packed specificity `a << 20 | b << 10 | c` (each saturating at 1023);
	/// compare as integers.
	pub specificity:    u32,
}

impl Selector {
	/// The rightmost compound (the subject).
	#[must_use]
	pub fn subject(&self) -> &Compound {
		&self.parts[self.parts.len() - 1].1
	}
}

/// Packs `(a, b, c)` specificity into one comparable integer.
#[must_use]
pub fn pack_specificity((a, b, c): (u32, u32, u32)) -> u32 {
	(a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023)
}

/// Parses a selector list such as `button, .tool` (for `closest()`-style
/// queries).
///
/// # Errors
/// Returns the first syntax error.
pub fn parse_selectors(src: &str) -> Result<Vec<Selector>, ParseError> {
	let mut input = Parser::new(src);
	input
		.parse_entirely(selector_list)
		.map_err(|e| ParseError::from_css("<selector>", 1, 1, &e))
}

/// Parses a comma-separated selector list.
pub fn selector_list(input: &mut Parser<'_>) -> PResult<Vec<Selector>> {
	input.parse_comma_separated(complex)
}

/// Parses one complex selector.
fn complex(input: &mut Parser<'_>) -> PResult<Selector> {
	input.skip_whitespace();
	let mut parts = Vec::new();
	let mut combinator = Combinator::Descendant;
	let mut pseudo_element = None;
	loop {
		let (compound, pe) = compound(input)?;
		parts.push((combinator, compound));
		if pe.is_some() {
			pseudo_element = pe;
			input.skip_whitespace();
			if !input.is_exhausted() {
				return invalid("a pseudo-element must end the selector");
			}
			break;
		}
		let mut saw_whitespace = false;
		let mut next = None;
		loop {
			let state = input.state();
			let token = input.next_including_whitespace().ok().cloned();
			match token {
				Some(Token::WhiteSpace(_)) => saw_whitespace = true,
				Some(Token::Delim('>')) => {
					next = Some(Combinator::Child);
					input.skip_whitespace();
					break;
				},
				Some(Token::Delim('+')) => {
					next = Some(Combinator::NextSibling);
					input.skip_whitespace();
					break;
				},
				None => {
					input.reset(&state);
					break;
				},
				Some(_) => {
					input.reset(&state);
					if saw_whitespace {
						next = Some(Combinator::Descendant);
					}
					break;
				},
			}
		}
		match next {
			Some(c) => combinator = c,
			None if input.is_exhausted() => break,
			None => {
				let token = input.next()?.clone();
				return unexpected(&token);
			},
		}
	}
	let (mut a, mut b, mut c) = (0, 0, 0);
	for (_, part) in &parts {
		let (pa, pb, pc) = part.specificity();
		a += pa;
		b += pb;
		c += pc;
	}
	if pseudo_element.is_some() {
		c += 1;
	}
	Ok(Selector { parts, pseudo_element, specificity: pack_specificity((a, b, c)) })
}

/// Maps a pseudo-element name.
fn pseudo_element_named(name: &str) -> Option<PseudoElement> {
	Some(match name {
		"before" => PseudoElement::Before,
		"after" => PseudoElement::After,
		"placeholder" => PseudoElement::Placeholder,
		"selection" => PseudoElement::Selection,
		"marker" => PseudoElement::Marker,
		"-webkit-scrollbar" => PseudoElement::WebkitScrollbar,
		_ => return None,
	})
}

/// Parses a compound selector and an optional trailing pseudo-element.
fn compound(input: &mut Parser<'_>) -> PResult<(Compound, Option<PseudoElement>)> {
	let mut out = Compound::default();
	let mut any = false;
	let mut pseudo_element = None;
	loop {
		let state = input.state();
		let Ok(token) = input.next_including_whitespace().cloned() else {
			break;
		};
		match token {
			Token::Ident(name) if !any => out.tag = Some(name.to_ascii_lowercase()),
			Token::Delim('*') if !any => {},
			Token::IDHash(id) => out.id = Some(id.to_string()),
			Token::Delim('.') => {
				let class = input.next_including_whitespace()?.clone();
				match class {
					Token::Ident(c) => out.classes.push(c.to_string()),
					t => return unexpected(&t),
				}
			},
			Token::SquareBracketBlock => out.attrs.push(input.parse_nested_block(attribute)?),
			Token::Colon => {
				let next = input.next_including_whitespace()?.clone();
				match next {
					Token::Colon => {
						let name = input.expect_ident()?.to_ascii_lowercase();
						match pseudo_element_named(&name) {
							Some(pe) => pseudo_element = Some(pe),
							None => return invalid(format!("unsupported pseudo-element `::{name}`")),
						}
						any = true;
						break;
					},
					Token::Ident(name) => {
						let lower = name.to_ascii_lowercase();
						if matches!(lower.as_str(), "before" | "after") {
							pseudo_element = pseudo_element_named(&lower);
							any = true;
							break;
						}
						out.pseudo.push(match lower.as_str() {
							"hover" => PseudoClass::Hover,
							"active" => PseudoClass::Active,
							"focus" => PseudoClass::Focus,
							"focus-visible" => PseudoClass::FocusVisible,
							"focus-within" => PseudoClass::FocusWithin,
							"first-child" => PseudoClass::FirstChild,
							"last-child" => PseudoClass::LastChild,
							"only-child" => PseudoClass::OnlyChild,
							"first-of-type" => PseudoClass::NthOfType(Nth::FIRST),
							"last-of-type" => PseudoClass::NthLastOfType(Nth::FIRST),
							"root" => PseudoClass::Root,
							"empty" => PseudoClass::Empty,
							_ => return invalid(format!("unsupported pseudo-class `:{lower}`")),
						});
					},
					Token::Function(name) if name.eq_ignore_ascii_case("not") => {
						let args = input.parse_nested_block(compound_list)?;
						out.pseudo.push(PseudoClass::Not(args));
					},
					Token::Function(name) if name.eq_ignore_ascii_case("is") => {
						let args = input.parse_nested_block(compound_list)?;
						out.pseudo.push(PseudoClass::Is(args));
					},
					Token::Function(name) => {
						let lower = name.to_ascii_lowercase();
						let pseudo = input.parse_nested_block(|i| structural(&lower, i))?;
						out.pseudo.push(pseudo);
					},
					t => return unexpected(&t),
				}
			},
			_ => {
				input.reset(&state);
				break;
			},
		}
		any = true;
	}
	if !any {
		let token = input.next()?.clone();
		return unexpected(&token);
	}
	Ok((out, pseudo_element))
}

/// Parses a comma-separated compound list (`:not()` and `of S` arguments).
fn compound_list(input: &mut Parser<'_>) -> PResult<Vec<Compound>> {
	input.parse_comma_separated(|i| {
		i.skip_whitespace();
		let (c, pe) = compound(i)?;
		if pe.is_some() {
			return invalid("pseudo-elements are not allowed in a selector argument");
		}
		i.skip_whitespace();
		Ok(c)
	})
}

/// Parses the arguments of `:nth-child()` and friends.
fn structural(name: &str, input: &mut Parser<'_>) -> PResult<PseudoClass> {
	let (a, b) = cssparser::parse_nth(input)?;
	let nth = Nth { a, b };
	let of = |i: &mut Parser<'_>| -> PResult<Option<Vec<Compound>>> {
		if i.try_parse(|i| i.expect_ident_matching("of")).is_ok() {
			return compound_list(i).map(Some);
		}
		Ok(None)
	};
	Ok(match name {
		"nth-child" => PseudoClass::NthChild(nth, of(input)?),
		"nth-last-child" => PseudoClass::NthLastChild(nth, of(input)?),
		"nth-of-type" => PseudoClass::NthOfType(nth),
		"nth-last-of-type" => PseudoClass::NthLastOfType(nth),
		_ => return invalid(format!("unsupported pseudo-class `:{name}()`")),
	})
}

/// Parses the inside of `[...]`.
fn attribute(input: &mut Parser<'_>) -> PResult<AttrSelector> {
	let name = input.expect_ident()?.to_ascii_lowercase();
	if input.is_exhausted() {
		return Ok(AttrSelector {
			name,
			op: AttrOp::Exists,
			value: String::new(),
			case_insensitive: false,
		});
	}
	let token = input.next()?.clone();
	let op = match token {
		Token::Delim('=') => AttrOp::Equals,
		Token::IncludeMatch => AttrOp::Includes,
		Token::DashMatch => AttrOp::DashMatch,
		Token::PrefixMatch => AttrOp::Prefix,
		Token::SuffixMatch => AttrOp::Suffix,
		Token::SubstringMatch => AttrOp::Substring,
		t => return unexpected(&t),
	};
	let value = input.expect_ident_or_string()?.to_string();
	let case_insensitive = input.try_parse(|i| i.expect_ident_matching("i")).is_ok();
	if !case_insensitive {
		let _ = input.try_parse(|i| i.expect_ident_matching("s"));
	}
	Ok(AttrSelector { name, op, value, case_insensitive })
}
