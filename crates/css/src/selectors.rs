//! Selector model: compound selectors joined by descendant/child/sibling
//! combinators, an optional trailing pseudo-element, and Selectors 4
//! specificity. `:not()`, `:is()` and `:where()` take complex selectors
//! (`:where(table.x th)`), `:has()` relative ones (`:has(> img, + .x, ~ .y)`);
//! `:nth-child(… of S)` takes compounds.
//!
//! Selectors of nested rules ([`nested_selector_list`]) resolve `&` against
//! the enclosing rule's selectors here, so everything downstream sees plain
//! complex selectors.

use std::sync::Arc;

use cssparser::{Parser, Token};
use parking_lot::Mutex;

use crate::{
	ParseError,
	diagnostic::{ResultAt, reject, unexpected},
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
	/// `~`: any preceding element sibling.
	SubsequentSibling,
}

impl Combinator {
	/// Whether the compound before it is tested on a sibling (`+`, `~`)
	/// rather than on an ancestor.
	#[must_use]
	pub const fn is_sibling(self) -> bool {
		matches!(self, Self::NextSibling | Self::SubsequentSibling)
	}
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
		let (actual, expected) = (actual.as_bytes(), self.value.as_bytes());
		let eq = |a: &[u8]| {
			if self.case_insensitive {
				a.eq_ignore_ascii_case(expected)
			} else {
				a == expected
			}
		};
		let n = expected.len();
		match self.op {
			AttrOp::Exists => true,
			AttrOp::Equals => eq(actual),
			AttrOp::Includes => actual
				.split(u8::is_ascii_whitespace)
				.any(|w| !w.is_empty() && eq(w)),
			AttrOp::DashMatch => {
				eq(actual) || (actual.len() > n && actual[n] == b'-' && eq(&actual[..n]))
			},
			AttrOp::Prefix => n > 0 && actual.len() >= n && eq(&actual[..n]),
			AttrOp::Suffix => n > 0 && actual.len() >= n && eq(&actual[actual.len() - n..]),
			AttrOp::Substring => n > 0 && actual.windows(n).any(eq),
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
	/// `:checked`: the element carries a `checked` attribute.
	Checked,
	/// `:disabled`: the element carries a `disabled` attribute.
	Disabled,
	/// `:-stencil-backdrop-dark`: an element sensing its backdrop
	/// (`-stencil-backdrop-sense: auto`) lies over a dark one (stencil-ui's
	/// `sense` module).
	BackdropDark,
	/// `:-stencil-backdrop-light`: an element sensing its backdrop lies over
	/// a light one; before its first reading neither this nor
	/// `:-stencil-backdrop-dark` matches (stencil-ui's `sense` module).
	BackdropLight,
	/// `:-stencil-backdrop-busy`: an element sensing its backdrop lies over
	/// a busy one, text or detail (stencil-ui's `sense` module).
	BackdropBusy,
	/// `:not(<complex-selector>#)`: none of the listed selectors.
	Not(Vec<Selector>),
	/// `:is(<complex-selector>#)`: any of the listed selectors, each matched
	/// with the element as its subject.
	Is(Vec<Selector>),
	/// `:where(<complex-selector>#)`: `:is()` that adds no specificity.
	Where(Vec<Selector>),
	/// `:has(<relative-selector>#)`: some element related to this one (its
	/// anchor) as an argument says matches it. Each argument's first
	/// combinator links it to the anchor: a descendant (none written), a
	/// child (`>`), the next sibling (`+`) or any later sibling (`~`). Never
	/// inside another `:has()`.
	Has(Vec<Selector>),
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
			Self::Not(list) | Self::Is(list) | Self::Where(list) | Self::Has(list) => {
				list.iter().any(|s| {
					s.parts.iter().any(|(combinator, c)| {
						combinator.is_sibling() || c.pseudo.iter().any(Self::is_structural)
					})
				})
			},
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
	/// `::spelling-error`: the words a text field's spell checker marks.
	SpellingError,
	/// `::highlight(name)`: the text of a custom highlight.
	Highlight(HighlightName),
}

/// A custom highlight's name, interned: equal names are one id, so
/// `::highlight()` rules and the ranges they style compare without text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HighlightName(u32);

/// Interned highlight names, by id (a document names few).
static HIGHLIGHTS: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl HighlightName {
	/// The id of highlight `name` (case-sensitive, like every custom ident).
	///
	/// # Panics
	/// When more than `u32::MAX` names were interned.
	#[must_use]
	pub fn new(name: &str) -> Self {
		let mut names = HIGHLIGHTS.lock();
		let at = names.iter().position(|n| **n == *name).unwrap_or_else(|| {
			names.push(Arc::from(name));
			names.len() - 1
		});
		Self(u32::try_from(at).expect("fewer than 2^32 highlight names"))
	}

	/// The name.
	#[must_use]
	pub fn name(self) -> Arc<str> {
		Arc::clone(&HIGHLIGHTS.lock()[self.0 as usize])
	}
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
			let (na, nb, nc) = match p {
				// The most specific argument's.
				PseudoClass::Not(args) | PseudoClass::Is(args) | PseudoClass::Has(args) => args
					.iter()
					.map(|s| unpack(s.specificity))
					.max()
					.unwrap_or((0, 0, 0)),
				PseudoClass::Where(_) => (0, 0, 0),
				PseudoClass::NthChild(_, of) | PseudoClass::NthLastChild(_, of) => add(
					(0, 1, 0),
					of.as_ref()
						.and_then(|list| list.iter().map(Self::specificity).max())
						.unwrap_or((0, 0, 0)),
				),
				_ => (0, 1, 0),
			};
			a += na;
			b += nb;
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

/// Adds two `(ids, classes, types)` specificities.
const fn add((a, b, c): (u32, u32, u32), (x, y, z): (u32, u32, u32)) -> (u32, u32, u32) {
	(a + x, b + y, c + z)
}

/// Unpacks [`pack_specificity`].
const fn unpack(packed: u32) -> (u32, u32, u32) {
	(packed >> 20, (packed >> 10) & 1023, packed & 1023)
}

/// Saturating `usize` to `u32`.
fn count(n: usize) -> u32 {
	u32::try_from(n).unwrap_or(u32::MAX)
}

/// A complex selector.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector {
	/// Compounds left to right; each carries the combinator linking it to the
	/// previous compound. The first entry's links a `:has()` argument to its
	/// anchor; anywhere else it is meaningless and is
	/// [`Combinator::Descendant`].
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
pub fn selector_list<'i>(input: &mut Parser<'i>) -> ResultAt<'i, Vec<Selector>> {
	input.parse_comma_separated(|i| {
		let draft = draft(i, Place::Plain)?;
		let specificity = pack_specificity(draft.own_specificity());
		let parts = draft
			.parts
			.into_iter()
			.map(|(c, compound, _)| (c, compound))
			.collect();
		Ok(Selector { parts, pseudo_element: draft.pseudo_element, specificity })
	})
}

/// Parses a nested rule's selector list against `parents`, the enclosing
/// rule's selectors, as CSS Nesting reads it: `&` is the parent (`&.on`,
/// `.ctx &`, `& + &`), a selector without one is relative to it (`.x` is
/// `& .x`, `> .x` is `& > .x`, `~ .x` is `& ~ .x`).
///
/// Each `&` expands to every parent selector in turn (a selector with two
/// `&` under two parents yields four). Specificity follows the spec rather
/// than the expansion: each `&` counts as the most specific parent, as
/// `:is(<parents>)` would. Matching follows the expansion, which differs from
/// `:is()` only when `&` stands after a combinator for a parent of several
/// compounds (`.ctx &` under `.a .b` requires `.ctx` above `.a`).
///
/// # Errors
/// Syntax errors; a parent with a pseudo-element (`&` cannot stand for one);
/// a selector that starts with a combinator and also holds `&`.
pub fn nested_selector_list<'i>(
	input: &mut Parser<'i>,
	parents: &[Selector],
) -> ResultAt<'i, Vec<Selector>> {
	if parents.iter().any(|p| p.pseudo_element.is_some()) {
		return reject!("error.rules_cannot_nest_inside_a_pseudo_element_s");
	}
	let drafts = input.parse_comma_separated(|i| draft(i, Place::Nested))?;
	let amp = unpack(parents.iter().map(|p| p.specificity).max().unwrap_or(0));
	let mut out = Vec::new();
	for draft in drafts {
		draft.nest(parents, amp, &mut out)?;
	}
	Ok(out)
}

/// Where a selector stands, which decides what it may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
	/// A rule's selector, or an argument outside `:has()`.
	Plain,
	/// A nested rule's selector: `&` and a leading combinator.
	Nested,
	/// A `:has()` argument: a leading combinator linking it to the anchor.
	Has,
	/// An argument inside a `:has()` argument (`:has(:is(…))`).
	InHas,
}

impl Place {
	/// Whether a combinator may lead the selector.
	const fn leads(self) -> bool {
		matches!(self, Self::Nested | Self::Has)
	}

	/// Whether `:has()` may stand in it: anywhere but within a `:has()`.
	const fn allows_has(self) -> bool {
		matches!(self, Self::Plain | Self::Nested)
	}

	/// Where the arguments of a functional pseudo-class in it (`:is()`,
	/// `of S`) stand.
	const fn argument(self) -> Self {
		if self.allows_has() {
			Self::Plain
		} else {
			Self::InHas
		}
	}
}

/// A complex selector as written, before `&` is resolved: compounds with the
/// combinator before each and whether it holds `&`, a leading combinator
/// (`> .x` in a nested rule) and the trailing pseudo-element.
struct Draft {
	/// Combinator before the first compound (relative nested selectors).
	leading:        Option<Combinator>,
	/// Compounds left to right as in [`Selector::parts`], each flagged when
	/// it holds `&`.
	parts:          Vec<(Combinator, Compound, bool)>,
	/// Pseudo-element applying to the last compound.
	pseudo_element: Option<PseudoElement>,
}

impl Draft {
	/// Specificity of what is written, `&` counting for nothing.
	fn own_specificity(&self) -> (u32, u32, u32) {
		let own = self
			.parts
			.iter()
			.fold((0, 0, 0), |sum, (_, compound, _)| add(sum, compound.specificity()));
		add(own, (0, 0, u32::from(self.pseudo_element.is_some())))
	}

	/// Pushes this selector resolved against `parents` (`amp`: what one `&`
	/// counts) onto `out`.
	fn nest<'i>(
		self,
		parents: &[Selector],
		amp: (u32, u32, u32),
		out: &mut Vec<Selector>,
	) -> ResultAt<'i, ()> {
		let amps = count(self.parts.iter().filter(|(_, _, has_amp)| *has_amp).count());
		if amps > 0 && self.leading.is_some() {
			return reject!("error.a_nested_selector_starting_with_a_combinator_cannot");
		}
		let mut specificity = self.own_specificity();
		for _ in 0..amps.max(1) {
			specificity = add(specificity, amp);
		}
		let specificity = pack_specificity(specificity);
		let mut partial: Vec<Vec<(Combinator, Compound)>> = if amps == 0 {
			// No `&`: the selector is relative to the parent.
			parents.iter().map(|p| p.parts.clone()).collect()
		} else {
			vec![Vec::new()]
		};
		for (i, (combinator, compound, has_amp)) in self.parts.into_iter().enumerate() {
			let combinator = match self.leading {
				Some(leading) if i == 0 => leading,
				_ => combinator,
			};
			if !has_amp {
				for parts in &mut partial {
					parts.push((combinator, compound.clone()));
				}
				continue;
			}
			let mut next = Vec::with_capacity(partial.len() * parents.len());
			for parts in &partial {
				for parent in parents {
					if let Some(spliced) = splice(parts, combinator, &parent.parts, &compound) {
						next.push(spliced);
					}
				}
			}
			partial = next;
		}
		out.extend(partial.into_iter().map(|parts| Selector {
			parts,
			pseudo_element: self.pseudo_element,
			specificity,
		}));
		Ok(())
	}
}

/// `parts` followed by a parent selector standing for `&`: the parent's
/// first compound takes `combinator`, its subject also gets `extra` (what is
/// written next to `&`). `None` when the subject and `extra` exclude each
/// other (two different types or ids): that expansion never matches.
fn splice(
	parts: &[(Combinator, Compound)],
	combinator: Combinator,
	parent: &[(Combinator, Compound)],
	extra: &Compound,
) -> Option<Vec<(Combinator, Compound)>> {
	let mut out = Vec::with_capacity(parts.len() + parent.len());
	out.extend_from_slice(parts);
	for (i, (c, compound)) in parent.iter().enumerate() {
		let c = if i == 0 { combinator } else { *c };
		if i + 1 < parent.len() {
			out.push((c, compound.clone()));
			continue;
		}
		let mut subject = compound.clone();
		for (mine, theirs) in [(&mut subject.tag, &extra.tag), (&mut subject.id, &extra.id)] {
			match (&*mine, theirs) {
				(Some(a), Some(b)) if a != b => return None,
				(None, Some(b)) => *mine = Some(b.clone()),
				_ => {},
			}
		}
		subject.classes.extend(extra.classes.iter().cloned());
		subject.attrs.extend(extra.attrs.iter().cloned());
		subject.pseudo.extend(extra.pseudo.iter().cloned());
		out.push((c, subject));
	}
	Some(out)
}

/// Parses one complex selector standing at `place`.
fn draft<'i>(input: &mut Parser<'i>, place: Place) -> ResultAt<'i, Draft> {
	input.skip_whitespace();
	let leading = if place.leads() {
		input
			.try_parse(|i| {
				let token = i.next()?.clone();
				match token {
					Token::Delim('>') => Ok(Combinator::Child),
					Token::Delim('+') => Ok(Combinator::NextSibling),
					Token::Delim('~') => Ok(Combinator::SubsequentSibling),
					t => unexpected(t),
				}
			})
			.ok()
	} else {
		None
	};
	input.skip_whitespace();
	let mut parts = Vec::new();
	let mut combinator = Combinator::Descendant;
	let mut pseudo_element = None;
	loop {
		let mut amp = false;
		let (compound, pe) = compound(input, place, &mut amp)?;
		parts.push((combinator, compound, amp));
		if pe.is_some() {
			pseudo_element = pe;
			input.skip_whitespace();
			if !input.is_exhausted() {
				return reject!("error.a_pseudo_element_must_end_the_selector");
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
				Some(Token::Delim('~')) => {
					next = Some(Combinator::SubsequentSibling);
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
				return unexpected(token);
			},
		}
	}
	Ok(Draft { leading, parts, pseudo_element })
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
		"spelling-error" => PseudoElement::SpellingError,
		_ => return None,
	})
}

/// Parses a compound selector standing at `place` and an optional trailing
/// pseudo-element; sets `amp` when `&` stands in it (only a nested rule's
/// selector may hold one).
fn compound<'i>(
	input: &mut Parser<'i>,
	place: Place,
	amp: &mut bool,
) -> ResultAt<'i, (Compound, Option<PseudoElement>)> {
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
			Token::Delim('&') if place == Place::Nested => *amp = true,
			Token::Delim('&') => {
				return reject!("error.nesting_selector_outside_nested_rule");
			},
			Token::IDHash(id) => out.id = Some(id.to_string()),
			Token::Delim('.') => {
				let class = input.next_including_whitespace()?.clone();
				match class {
					Token::Ident(c) => out.classes.push(c.to_string()),
					t => return unexpected(t),
				}
			},
			Token::SquareBracketBlock => out.attrs.push(input.parse_nested_block(attribute)?),
			Token::Colon => {
				let next = input.next_including_whitespace()?.clone();
				match next {
					Token::Colon => {
						let pe = match input.next()?.clone() {
							Token::Ident(name) => {
								let name = name.to_ascii_lowercase();
								match pseudo_element_named(&name) {
									Some(pe) => pe,
									None => {
										return reject!("error.unsupported_pseudo_element", name = name);
									},
								}
							},
							Token::Function(name) if name.eq_ignore_ascii_case("highlight") => {
								let name = input.parse_nested_block(|i| {
									let name = i.expect_ident()?.to_string();
									i.expect_exhausted()?;
									Ok(name)
								})?;
								PseudoElement::Highlight(HighlightName::new(&name))
							},
							t => return unexpected(t),
						};
						pseudo_element = Some(pe);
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
							"only-of-type" => PseudoClass::Is(vec![Selector {
								parts:          vec![(Combinator::Descendant, Compound {
									pseudo: vec![
										PseudoClass::NthOfType(Nth::FIRST),
										PseudoClass::NthLastOfType(Nth::FIRST),
									],
									..Compound::default()
								})],
								pseudo_element: None,
								// Despite the two predicates, this is one pseudo-class.
								specificity:    pack_specificity((0, 1, 0)),
							}]),
							"root" => PseudoClass::Root,
							"empty" => PseudoClass::Empty,
							"checked" => PseudoClass::Checked,
							"disabled" => PseudoClass::Disabled,
							"-stencil-backdrop-dark" => PseudoClass::BackdropDark,
							"-stencil-backdrop-light" => PseudoClass::BackdropLight,
							"-stencil-backdrop-busy" => PseudoClass::BackdropBusy,
							_ => {
								return reject!("error.unsupported_pseudo_class", lower = lower);
							},
						});
					},
					Token::Function(name) => {
						let lower = name.to_ascii_lowercase();
						let inner = place.argument();
						let pseudo = match lower.as_str() {
							"not" => PseudoClass::Not(input.parse_nested_block(|i| arguments(i, inner))?),
							"is" => PseudoClass::Is(input.parse_nested_block(|i| arguments(i, inner))?),
							"where" => {
								PseudoClass::Where(input.parse_nested_block(|i| arguments(i, inner))?)
							},
							"has" if place.allows_has() => {
								PseudoClass::Has(input.parse_nested_block(|i| arguments(i, Place::Has))?)
							},
							"has" => {
								return reject!("error.has_cannot_stand_inside_a_has_argument");
							},
							_ => input.parse_nested_block(|i| structural(lower, i, inner))?,
						};
						out.pseudo.push(pseudo);
					},
					t => return unexpected(t),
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
		return unexpected(token);
	}
	Ok((out, pseudo_element))
}

/// Parses the comma-separated complex selectors of `:not()`, `:is()` and
/// `:where()` (`place` [`Place::Plain`] or [`Place::InHas`]) or the relative
/// ones of `:has()` ([`Place::Has`]; the first combinator, a descendant step
/// unless written, links each to the anchor). No `&`, no pseudo-element.
fn arguments<'i>(input: &mut Parser<'i>, place: Place) -> ResultAt<'i, Vec<Selector>> {
	input.parse_comma_separated(|i| {
		let draft = draft(i, place)?;
		if draft.pseudo_element.is_some() {
			return reject!("error.pseudo_elements_are_not_allowed_in_a_selector");
		}
		let specificity = pack_specificity(draft.own_specificity());
		let mut parts: Vec<_> = draft
			.parts
			.into_iter()
			.map(|(combinator, compound, _)| (combinator, compound))
			.collect();
		if let Some(link) = draft.leading {
			parts[0].0 = link;
		}
		Ok(Selector { parts, pseudo_element: None, specificity })
	})
}

/// Parses a comma-separated compound list (`of S` arguments) standing at
/// `place`.
fn compound_list<'i>(input: &mut Parser<'i>, place: Place) -> ResultAt<'i, Vec<Compound>> {
	input.parse_comma_separated(|i| {
		i.skip_whitespace();
		let (c, pe) = compound(i, place, &mut false)?;
		if pe.is_some() {
			return reject!("error.pseudo_elements_are_not_allowed_in_a_selector");
		}
		i.skip_whitespace();
		Ok(c)
	})
}

/// Parses the arguments of `:nth-child()` and friends, an `of S` list
/// standing at `place`. Any other name is reported as unsupported before its
/// arguments are read, which another grammar (`:host(.a)`) would fail as an
/// unexpected token.
fn structural<'i>(name: String, input: &mut Parser<'i>, place: Place) -> ResultAt<'i, PseudoClass> {
	let nth = |i: &mut Parser<'i>| -> ResultAt<'i, Nth> {
		let (a, b) = cssparser::parse_nth(i)?;
		Ok(Nth { a, b })
	};
	let of = |i: &mut Parser<'i>| -> ResultAt<'i, Option<Vec<Compound>>> {
		if i.try_parse(|i| i.expect_ident_matching("of")).is_ok() {
			return compound_list(i, place).map(Some);
		}
		Ok(None)
	};
	Ok(match name.as_str() {
		"nth-child" => {
			let n = nth(input)?;
			PseudoClass::NthChild(n, of(input)?)
		},
		"nth-last-child" => {
			let n = nth(input)?;
			PseudoClass::NthLastChild(n, of(input)?)
		},
		"nth-of-type" => PseudoClass::NthOfType(nth(input)?),
		"nth-last-of-type" => PseudoClass::NthLastOfType(nth(input)?),
		_ => return reject!("error.unsupported_pseudo_class_2", name = name),
	})
}

/// Parses the inside of `[...]`.
fn attribute<'i>(input: &mut Parser<'i>) -> ResultAt<'i, AttrSelector> {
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
		t => return unexpected(t),
	};
	let value = input.expect_ident_or_string()?.to_string();
	let case_insensitive = input.try_parse(|i| i.expect_ident_matching("i")).is_ok();
	if !case_insensitive {
		let _ = input.try_parse(|i| i.expect_ident_matching("s"));
	}
	Ok(AttrSelector { name, op, value, case_insensitive })
}
