//! Source-time linking for compiled author sheets ([`validate_sheet`]).
//!
//! Built-in values use the runtime parser. Everything a sheet takes from
//! elsewhere comes through the provider manifests it links
//! ([`crate::manifest`]): the tokens it reads, typed and scoped, and the
//! extension grammar of the longhands and functions providers register at
//! run time (their native parsers depend on the UI and cannot run in the
//! compiler; the manifest states the grammar they accept).
use std::{
	cell::{Cell, RefCell},
	collections::{HashMap, HashSet},
};

use super::*;
use crate::{
	RuleCondition,
	manifest::{Providers, Source, ValueSyntax},
	selectors::PseudoClass,
};

/// The most substitutions of one declaration checked: every combination of
/// its tokens' possible values up to this many.
const MAX_VARIANTS: usize = 256;

/// What a compiled sheet links ([`validate_sheet`]).
#[derive(Debug, Default)]
pub struct Links {
	/// The providers whose tokens and extension grammar it reads.
	pub reads:    Providers,
	/// The providers whose tokens it defines: each definition of one must
	/// match the syntax its manifest declares (the sheet is that provider).
	pub provides: Providers,
}

/// Parses declaration `name: raw` as the runtime does, with the extension
/// grammar of `providers`: a registered longhand is checked against its
/// declared syntax; a registered function's call stands as a built-in value
/// of its kind. Values reading `var()` or `light-dark()` stay unresolved for
/// [`validate_sheet`] to check once substituted.
pub(super) fn linked<'i>(
	providers: &Providers,
	name: CowRcStr<'i>,
	raw: &'i str,
	important: bool,
) -> ResultAt<'i, Vec<Declaration>> {
	if contains_var(raw) {
		variable_syntax(&mut Parser::new(raw))?;
	}
	let lower = name.to_ascii_lowercase();
	// A registered longhand, or one the runtime parses and drops: what it
	// holds is checked here (its grammar, what layout implements), once
	// substituted when it reads tokens.
	if providers.property(&lower).is_some() || IGNORED_PROPERTIES.contains(&lower.as_str()) {
		let value = raw.trim();
		if !contains_var(value)
			&& !contains_light_dark(value)
			&& let Err(why) = check(providers, &lower, value)
		{
			return Err(CssError::custom(Cause::Message(why)));
		}
		// Kept as its text under its name, for `validate_sheet`.
		return Ok(vec![Declaration {
			property: Property::Custom,
			value: DeclValue::Custom { name: lower.into(), value: value.into() },
			important,
		}]);
	}
	match declarations(name.clone(), raw, important) {
		Ok(decls) => {
			if let Some(why) = unsupported_decls(&decls) {
				return Err(CssError::custom(Cause::Message(why)));
			}
			Ok(decls)
		},
		Err(err) => match with_functions(providers, raw) {
			Some(probe) => match declarations(name.clone(), &probe, important) {
				Ok(decls) => {
					if let Some(why) = unsupported_decls(&decls) {
						return Err(CssError::custom(Cause::Message(why)));
					}
					Ok(vec![Declaration {
						property: Property::from_name(&lower).unwrap_or(Property::Custom),
						value: DeclValue::Unresolved(raw.trim().into()),
						important,
					}])
				},
				Err(_) => Err(err),
			},
			None => Err(err),
		},
	}
}

/// Checks a substituted value `text` (no `var()`, no `light-dark()`) of
/// property `name`: its grammar, a registered longhand's declared syntax,
/// and what layout implements.
fn check(providers: &Providers, name: &str, text: &str) -> Result<(), String> {
	if let Some(extension) = providers.property(name) {
		let mut input = Parser::new(text);
		return if extension.syntax.matches(text)
			|| input.parse_entirely(crate::properties::css_wide).is_ok()
		{
			Ok(())
		} else {
			Err(format!(
				"`{name}: {text}` does not match `{}`, its grammar in {}",
				extension.syntax, extension.origin
			))
		};
	}
	let probe = with_functions(providers, text);
	let Ok(decls) = declarations(name.into(), probe.as_deref().unwrap_or(text), false) else {
		return Err(format!("invalid {name} value `{text}`"));
	};
	if decls
		.iter()
		.any(|d| matches!(d.value, DeclValue::Unresolved(_)))
	{
		return Err(format!("unresolvable var() or light-dark() in `{text}`"));
	}
	if let Some(why) = unsupported_decls(&decls) {
		return Err(why);
	}
	unsupported(name, text).map_or(Ok(()), Err)
}

fn unsupported_decls(decls: &[Declaration]) -> Option<String> {
	decls.iter().find_map(|d| match &d.value {
		DeclValue::Value(value) => unsupported_value(d.property, value),
		_ => None,
	})
}

/// Why layout cannot honor a typed value the parser accepts, if it cannot.
fn unsupported_value(property: Property, value: &Value) -> Option<String> {
	use crate::Keyword as K;
	let Value::Keyword(keyword) = value else {
		return None;
	};
	match (property.physical(K::HorizontalTb, K::Ltr), *keyword) {
		(
			Property::Width | Property::Height | Property::MinWidth | Property::MinHeight,
			K::Content,
		) => Some(format!(
			"`{}: content`: layout supports `content` only for `flex-basis`",
			property.name()
		)),
		(
			Property::AlignItems
			| Property::AlignSelf
			| Property::JustifyItems
			| Property::JustifySelf,
			K::Legacy | K::SpaceBetween | K::SpaceAround | K::SpaceEvenly,
		)
		| (Property::AlignItems | Property::JustifyItems, K::Auto) => Some(format!(
			"`{}: {}`: layout does not implement this self-alignment keyword",
			property.name(),
			keyword.name()
		)),
		(
			Property::AlignContent | Property::JustifyContent,
			K::Baseline | K::SelfStart | K::SelfEnd | K::Legacy | K::Auto,
		) => Some(format!(
			"`{}: {}`: layout does not implement this content-alignment keyword",
			property.name(),
			keyword.name()
		)),
		_ => None,
	}
}

/// Why layout cannot honor a value the parser accepts, if it cannot.
fn unsupported(name: &str, text: &str) -> Option<String> {
	match name {
		// Parsed for Chrome compatibility and dropped: `display: -webkit-box`
		// always lays out as its vertical, line-clamped form.
		"-webkit-box-orient" if !text.trim().eq_ignore_ascii_case("vertical") => Some(format!(
			"`-webkit-box-orient: {text}`: layout implements `display: -webkit-box` only as its \
			 vertical (line-clamp) form"
		)),
		_ => None,
	}
}

/// `raw` with every call of a function `providers` register replaced by a
/// built-in value of its kind; `None` when it calls none.
fn with_functions(providers: &Providers, raw: &str) -> Option<String> {
	let bytes = raw.as_bytes();
	let mut out = String::new();
	let mut copied = 0;
	let mut i = 0;
	while i < bytes.len() {
		match bytes[i] {
			b'"' | b'\'' => i = skip_string(bytes, i),
			b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_comment(bytes, i),
			_ => {
				let call = providers.functions().find(|(name, _)| {
					function_at(bytes, i, name.as_bytes()) && bytes.get(i + name.len()) == Some(&b'(')
				});
				match call {
					Some((name, kind)) => {
						let close = closing_paren(bytes, i + name.len() + 1)?;
						out.push_str(&raw[copied..i]);
						out.push_str(kind.sample());
						i = close + 1;
						copied = i;
					},
					None => i += 1,
				}
			},
		}
	}
	(copied > 0).then(|| {
		out.push_str(&raw[copied..]);
		out
	})
}

pub(super) fn variable_syntax<'i>(input: &mut Parser<'i>) -> ResultAt<'i, ()> {
	while let Ok(token) = input.next_including_whitespace_and_comments().cloned() {
		match token {
			Token::Function(f) if f.eq_ignore_ascii_case("var") => {
				input.parse_nested_block(|i| {
					let n = i.expect_ident_cloned()?;
					if !n.starts_with("--") || n.len() <= 2 {
						return Err(CssError::custom(Cause::Literal(
							"var() requires a custom property name",
						)));
					}
					if !i.is_exhausted() {
						i.expect_comma()?;
						variable_syntax(i)?;
					}
					Ok(())
				})?;
			},
			Token::Function(_)
			| Token::ParenthesisBlock
			| Token::CurlyBracketBlock
			| Token::SquareBracketBlock => {
				input.parse_nested_block(variable_syntax)?;
			},
			_ => {},
		}
	}
	Ok(())
}

/// Names in a cycle among these simultaneous declarations (fallback edges
/// count too). Never synthesize cycles from mutually exclusive selector arms.
fn cyclic<'a>(definitions: &HashMap<&'a str, &'a str>) -> HashSet<&'a str> {
	let mut invalid = HashSet::new();
	for &name in definitions.keys() {
		let mut visited = HashSet::new();
		let mut stack = vec![name.to_owned()];
		while let Some(at) = stack.pop() {
			if !visited.insert(at.clone()) {
				continue;
			}
			if let Some(value) = definitions.get(at.as_str()) {
				for_each_var(value, |dep| {
					if dep == name {
						invalid.insert(name);
					}
					if definitions.contains_key(dep) {
						stack.push(dep.to_owned());
					}
				});
			}
		}
	}
	invalid
}

/// A group of simultaneous declarations: a style rule's or a keyframe's.
struct Group<'s> {
	line:         u32,
	column:       u32,
	declarations: &'s [Declaration],
	conditions:   &'s [RuleCondition],
	/// The rule's selectors (none for a keyframe).
	selectors:    &'s [Selector],
	/// The roots of the innermost `@scope` around it.
	scope:        Option<&'s [Selector]>,
	/// Whether it styles exactly that scope's root (`:scope`) under no
	/// other condition: its custom properties reach every element in scope.
	scope_root:   bool,
	/// Its custom properties in a reference cycle (invalid at computed time).
	cyclic:       HashSet<&'s str>,
}

impl<'s> Group<'s> {
	fn rule(rule: &'s StyleRule) -> Self {
		let scope = rule.conditions.iter().rev().find_map(|c| match c {
			RuleCondition::Scope { roots, .. } => Some(roots.as_slice()),
			RuleCondition::Container(_) => None,
		});
		let only_scope = |s: &Selector| {
			s.pseudo_element.is_none()
				&& matches!(&s.parts[..], [(_, c)] if c.tag.is_none()
					&& c.id.is_none()
					&& c.classes.is_empty()
					&& c.attrs.is_empty()
					&& c.pseudo.as_slice() == [PseudoClass::Scope])
		};
		let scope_root = scope.is_some()
			&& rule.media.is_none()
			&& !rule.starting
			&& rule
				.conditions
				.iter()
				.all(|c| matches!(c, RuleCondition::Scope { .. }))
			&& rule.selectors.iter().all(only_scope);
		Self {
			line: rule.line,
			column: rule.column,
			declarations: &rule.declarations,
			conditions: &rule.conditions,
			selectors: &rule.selectors,
			scope,
			scope_root,
			cyclic: HashSet::new(),
		}
	}
}

/// A possible value of a token where a declaration reads it.
#[derive(Clone)]
enum Candidate {
	/// This text: a definition's or a stand-in for a typed provider's.
	Text(String),
	/// Some value only the cascade types (`*`).
	Unknown,
	/// None: the read falls back.
	Absent(Absence),
}

/// Why a token may be absent where it is read.
#[derive(Clone)]
enum Absence {
	/// Nothing defines it: neither the sheet nor a linked provider.
	Missing,
	/// A provider supplies it only inside this scope.
	OutOfScope(String),
	/// Its provider may leave it unset (`optional`), as manifest `origin`
	/// says.
	Optional(String),
	/// Its definition is `initial`: the guaranteed-invalid value.
	Initial,
}

impl Absence {
	fn explain(&self, name: &str) -> String {
		match self {
			Self::Missing => format!(
				"`{name}` is not defined by the sheet or a linked provider manifest, and has no \
				 usable fallback"
			),
			Self::OutOfScope(scope) => format!(
				"`{name}` is provided only within `{scope}`, and this rule may match outside it: give \
				 the read a fallback or scope the rule"
			),
			Self::Optional(origin) => {
				format!("`{name}` is optional ({origin}): its reads need a usable fallback")
			},
			Self::Initial => {
				format!("`{name}` is `initial` (guaranteed-invalid) and has no usable fallback")
			},
		}
	}
}

/// The sheet's definitions of each custom property (cyclic ones left out):
/// the group defining it and the value.
type Definitions<'g, 's> = HashMap<&'s str, Vec<(&'g Group<'s>, &'s str)>>;

/// Indexes `groups`' custom property definitions by name.
fn definitions<'g, 's>(groups: &'g [Group<'s>]) -> Definitions<'g, 's> {
	let mut out: Definitions<'g, 's> = HashMap::new();
	for g in groups {
		for d in g.declarations {
			if let DeclValue::Custom { name, value } = &d.value
				&& name.starts_with("--")
				&& !g.cyclic.contains(name.as_str())
			{
				out.entry(name.as_str())
					.or_default()
					.push((g, value.as_str()));
			}
		}
	}
	out
}

/// The possible values of token `name` where the rules `reader` reads it.
fn candidates(
	name: &str,
	reader: &Group<'_>,
	defined: &Definitions<'_, '_>,
	providers: &Providers,
) -> Vec<Candidate> {
	let definitions = || {
		defined
			.get(name)
			.into_iter()
			.flatten()
			.map(|&(g, value)| (g, value))
	};
	// A definition on the reader's own `@scope` root reaches every element
	// in it, shadowing whatever is defined outside that scope.
	let shadowed =
		reader.scope.is_some() && definitions().any(|(g, _)| g.scope_root && g.scope == reader.scope);
	let mut out = Vec::new();
	for (g, value) in definitions() {
		if shadowed && g.scope != reader.scope {
			continue;
		}
		let value = value.trim();
		let wide = |w: &str| value.eq_ignore_ascii_case(w);
		if wide("initial") {
			out.push(Candidate::Absent(Absence::Initial));
		} else if !["inherit", "unset", "revert", "revert-layer"]
			.iter()
			.any(|w| wide(w))
		{
			out.push(Candidate::Text(value.to_owned()));
		}
	}
	if !shadowed {
		for token in providers.token(name) {
			let inside = token.scope.as_ref().is_none_or(|scope| {
				(!reader.selectors.is_empty() && reader.selectors.iter().all(|s| scope.covers(s)))
					|| reader.scope.is_some_and(|roots| scope.covers_roots(roots))
			});
			if !inside {
				let scope = token
					.scope
					.as_ref()
					.map(|s| s.text.clone())
					.unwrap_or_default();
				out.push(Candidate::Absent(Absence::OutOfScope(scope)));
				continue;
			}
			match token.syntax.samples() {
				Some(samples) => out.extend(samples.into_iter().map(Candidate::Text)),
				None => out.push(Candidate::Unknown),
			}
			if token.source == Source::Optional {
				out.push(Candidate::Absent(Absence::Optional(token.origin.clone())));
			}
		}
	}
	if out.is_empty() {
		// Only inheriting definitions: whatever an ancestor has.
		let inherits = definitions().next().is_some();
		out.push(if inherits {
			Candidate::Unknown
		} else {
			Candidate::Absent(Absence::Missing)
		});
	}
	out
}

/// One substitution of a declaration's value.
struct Variant {
	/// The substituted text; `None` when a token is absent without a usable
	/// fallback.
	text:    Option<String>,
	/// Whether a value only the cascade types took part.
	unknown: bool,
	/// The tokens substituted and their values, for messages.
	picks:   Vec<(String, String)>,
	/// The last absent token and why.
	absent:  Option<(String, Absence)>,
}

/// Every substitution of `raw` (up to [`MAX_VARIANTS`]), each token taking
/// each of its possible values in turn.
fn variants(raw: &str, options: impl Fn(&str) -> Vec<Candidate>) -> Vec<Variant> {
	// Each token's values, looked up once: the ones definitions read too.
	let cache: RefCell<HashMap<String, Vec<Candidate>>> = RefCell::new(HashMap::new());
	let mut out = Vec::new();
	let mut choices: Vec<usize> = Vec::new();
	while out.len() < MAX_VARIANTS {
		let counts = RefCell::new(Vec::new());
		let unknown = Cell::new(false);
		let picks = RefCell::new(Vec::new());
		let absent = RefCell::new(None);
		let text = substitute_vars(raw, &|name: &str| {
			let at = counts.borrow().len();
			let pick = choices.get(at).copied().unwrap_or(0);
			let candidate = {
				let mut cache = cache.borrow_mut();
				let options = cache
					.entry(name.to_owned())
					.or_insert_with(|| options(name));
				counts.borrow_mut().push(options.len().max(1));
				options.get(pick).cloned()
			};
			match candidate {
				Some(Candidate::Text(text)) => {
					picks.borrow_mut().push((name.to_owned(), text.clone()));
					Some(text)
				},
				Some(Candidate::Unknown) => {
					unknown.set(true);
					Some(String::new())
				},
				Some(Candidate::Absent(why)) => {
					*absent.borrow_mut() = Some((name.to_owned(), why));
					None
				},
				None => {
					*absent.borrow_mut() = Some((name.to_owned(), Absence::Missing));
					None
				},
			}
		});
		out.push(Variant {
			text,
			unknown: unknown.get(),
			picks: picks.into_inner(),
			absent: absent.into_inner(),
		});
		// The next combination, odometer-style; later reads may differ once
		// an earlier one changes, so they restart from their first value.
		let counts = counts.into_inner();
		choices.resize(counts.len(), 0);
		loop {
			let Some(last) = choices.len().checked_sub(1) else {
				return out;
			};
			choices[last] += 1;
			if choices[last] < counts[last] {
				break;
			}
			choices.pop();
		}
	}
	out
}

/// Validates a compiled stylesheet against what it `links`.
///
/// Every `var()` read is resolved to its possible values: the sheet's own
/// definitions (a definition on the reader's `@scope` root shadows the rest),
/// then the tokens its provider manifests declare, typed by their syntax and
/// present only within their scope. Each combination must parse as the
/// reading property, in both color schemes, and be laid out as written. A
/// token that may be absent needs a usable fallback; one only the cascade
/// types (`*`) is not checked further.
#[must_use]
pub fn validate_sheet(src: &str, file: &str, links: &Links) -> Vec<ParseError> {
	link_sheet(src, file, links).err().unwrap_or_default()
}

/// The validated tree for the stylesheet compiler. Extension longhands are
/// still named, not numbered: only the target process owns their registry.
///
/// # Errors
/// Returns all diagnostics from [`validate_sheet`] in source order.
pub fn link_sheet(src: &str, file: &str, links: &Links) -> Result<Stylesheet, Vec<ParseError>> {
	if let Err((pos, message)) = balanced(src) {
		let before = &src[..pos];
		return Err(vec![ParseError {
			file:    file.into(),
			line:    1 + before.bytes().filter(|&b| b == b'\n').count() as u32,
			column:  1
				+ before
					.rsplit('\n')
					.next()
					.unwrap_or_default()
					.chars()
					.count() as u32,
			message: message.into(),
		}]);
	}
	let providers = &links.reads;
	let (sheet, mut errors) = parse_sheet::<CssList<Declaration>>(src, file, Some(providers));
	let mut groups: Vec<Group<'_>> = sheet.rules.iter().map(Group::rule).collect();
	groups.extend(sheet.keyframes.iter().flat_map(|k| {
		k.frames.iter().map(|f| Group {
			line:         1,
			column:       1,
			declarations: &f.declarations,
			conditions:   &[],
			selectors:    &[],
			scope:        None,
			scope_root:   false,
			cyclic:       HashSet::new(),
		})
	}));
	// A cyclic definition is not a provider, even for an inheriting rule
	// elsewhere. An independent non-cyclic definition can still supply it.
	for g in &mut groups {
		let definitions: HashMap<_, _> = g
			.declarations
			.iter()
			.filter_map(|d| match &d.value {
				DeclValue::Custom { name, value } if name.starts_with("--") => {
					Some((name.as_str(), value.as_str()))
				},
				_ => None,
			})
			.collect();
		g.cyclic = cyclic(&definitions);
	}
	let defined = definitions(&groups);
	let mut report = |g: &Group<'_>, message: String| {
		errors.push(ParseError { file: file.into(), line: g.line, column: g.column, message });
	};
	for g in &groups {
		let thresholds = g
			.conditions
			.iter()
			.flat_map(|condition| match condition {
				RuleCondition::Container(query) => query.bounds.as_slice(),
				RuleCondition::Scope { .. } => &[],
			})
			.filter_map(|(_, _, bound)| match bound {
				crate::SizeThreshold::Deferred(raw) => Some((None, raw.as_str(), None)),
				crate::SizeThreshold::Px(_) => None,
			});
		let declarations = g.declarations.iter().filter_map(|d| {
			// The property read, its value, and the syntax a definition of a
			// token this sheet provides must match.
			let (property, raw, provided): (&str, &str, Option<&ValueSyntax>) = match &d.value {
				DeclValue::Unresolved(raw) => (d.property.name(), raw.as_str(), None),
				DeclValue::Custom { name, value } if name.starts_with("--") => {
					// Invalid at computed time: its readers fall back.
					if g.cyclic.contains(name.as_str()) {
						return None;
					}
					let provided = links
						.provides
						.token(name)
						.iter()
						.map(|t| &t.syntax)
						.find(|s| **s != ValueSyntax::Universal);
					(name.as_str(), value.as_str(), provided)
				},
				// A registered longhand's value, under its name.
				DeclValue::Custom { name, value } => (name.as_str(), value.as_str(), None),
				DeclValue::Value(_) => return None,
			};
			Some((Some(property), raw, provided))
		});
		for (name, raw, provided) in thresholds.chain(declarations) {
			let property = name.unwrap_or("@container");
			let custom = property.starts_with("--");
			if custom && provided.is_none() && !contains_var(raw) {
				continue;
			}
			for variant in variants(raw, |name| candidates(name, g, &defined, providers)) {
				let Some(value) = variant.text else {
					let (name, why) = variant
						.absent
						.unwrap_or_else(|| (String::new(), Absence::Missing));
					report(g, format!("`{property}: {raw}`: {}", why.explain(&name)));
					break;
				};
				if variant.unknown || (custom && provided.is_none()) {
					continue;
				}
				let picks: String = variant
					.picks
					.iter()
					.map(|(n, v)| format!(" {n} = `{v}`"))
					.collect::<Vec<_>>()
					.join(",");
				let from = if picks.is_empty() {
					String::new()
				} else {
					format!(" (with{picks})")
				};
				let mut failed = None;
				for scheme in [Scheme::Light, Scheme::Dark] {
					let picked = pick_light_dark(&value, scheme);
					let result = if contains_light_dark(&picked) {
						Err(format!("unresolvable light-dark() in `{picked}`"))
					} else if name.is_none() {
						resolved_container_px(&picked).map(|_| ()).ok_or_else(|| {
							format!("`@container` requires an absolute length, got `{picked}`")
						})
					} else if let Some(syntax) = provided {
						if syntax.matches(&picked) {
							Ok(())
						} else {
							Err(format!(
								"`{property}: {picked}` does not match `{syntax}`, the syntax its \
								 provider manifest declares"
							))
						}
					} else {
						check(providers, property, &picked)
					};
					if let Err(why) = result {
						failed = Some(why);
						break;
					}
					if !contains_light_dark(&value) {
						break;
					}
				}
				if let Some(why) = failed {
					report(g, format!("{why}{from}"));
					break;
				}
			}
		}
	}
	if errors.is_empty() {
		Ok(sheet)
	} else {
		errors.sort_by_key(|e| (e.line, e.column));
		Err(errors)
	}
}

/// CSS's runtime recovery at EOF is useful for live edits, not for shipping
/// a truncated source. Strings, comments and escaped delimiters are inert.
fn balanced(s: &str) -> Result<(), (usize, &'static str)> {
	let bytes = s.as_bytes();
	let mut stack = Vec::new();
	let mut i = 0;
	while i < bytes.len() {
		match bytes[i] {
			b'\'' | b'"' => {
				let start = i;
				let quote = bytes[i];
				i += 1;
				loop {
					match bytes.get(i) {
						None | Some(b'\n' | b'\r') => return Err((start, "unterminated CSS string")),
						Some(b'\\') => i += 2,
						Some(&c) if c == quote => {
							i += 1;
							break;
						},
						_ => i += 1,
					}
				}
				continue;
			},
			b'/' if bytes.get(i + 1) == Some(&b'*') => {
				let Some(end) = s[i + 2..].find("*/") else {
					return Err((i, "unterminated CSS comment"));
				};
				i += end + 4;
				continue;
			},
			b'\\' => i += 1,
			b'(' => stack.push((b')', i)),
			b'[' => stack.push((b']', i)),
			b'{' => stack.push((b'}', i)),
			c @ (b')' | b']' | b'}') if stack.pop().map(|(expected, _)| expected) != Some(c) => {
				return Err((i, "unmatched CSS delimiter"));
			},
			_ => {},
		}
		i += 1;
	}
	stack
		.last()
		.map_or(Ok(()), |&(_, at)| Err((at, "unclosed CSS block")))
}

#[cfg(test)]
mod tests {
	use super::{Links, validate_sheet};
	use crate::manifest::{Manifest, Providers};

	/// Links `manifest` (no `@use`) as what a sheet reads.
	fn reading(manifest: &str) -> Links {
		let mut reads = Providers::new();
		reads
			.add(Manifest::parse(manifest, "test.tokens").expect("a valid manifest"))
			.expect("consistent providers");
		Links { reads, provides: Providers::new() }
	}

	fn errors(src: &str, links: &Links) -> Vec<String> {
		validate_sheet(src, "test.css", links)
			.into_iter()
			.map(|e| e.message)
			.collect()
	}

	#[test]
	fn sheet_link_checks_grammar_and_token_fallbacks() {
		let none = Links::default();
		for src in [
			".x {color:red",
			".x{colour:red}",
			".x{width:var(wrong,2px)}",
			".x{--rec:var(--rec)} .y{width:var(--rec)}",
			".x{width:tomato}",
			".x{width:var(--missing-width,red)}",
			".x{width:light-dark(2px,red)}",
			".x{width:var(--not-provided)}",
			".x{--a:var(--b);--b:var(--a); width:var(--a)}",
		] {
			assert!(!errors(src, &none).is_empty(), "{src}");
		}
		let remote = reading("--remote-size <length>");
		assert_eq!(
			errors(
				".x{--my-a:var(--my-b);--my-b:var(--my-a);width:var(--my-a,var(--remote-size));color:\
				 var(--absent,red)}",
				&remote
			),
			Vec::<String>::new()
		);
	}

	#[test]
	fn container_bounds_link_tokens_and_require_length_arithmetic() {
		let css = "@container pane (calc(var(--cell) * 2 + 1px) <= width < var(--max, 90px)) {
			.leaf { opacity: .5 }
		}";
		assert!(errors(css, &reading("--cell <length> inline")).is_empty());
		assert!(!errors(css, &Links::default()).is_empty());
		assert!(!errors(css, &reading("--cell <number>")).is_empty());
	}

	#[test]
	fn a_token_no_linked_provider_supplies_needs_a_fallback() {
		let theme = reading("--t1 <color>");
		assert!(errors(".x{color:var(--t1)}", &theme).is_empty());
		// The workspace defining `--t2` somewhere is no provider: only the
		// manifests the sheet links are.
		let missing = errors(".x{color:var(--t2)}", &theme);
		assert!(missing.iter().any(|m| m.contains("`--t2` is not defined")), "{missing:?}");
		assert!(errors(".x{color:var(--t2, var(--t1))}", &theme).is_empty());
		// An optional hook is read with a fallback, which must parse too.
		let hook = reading("--fm-lbl <length> optional");
		assert!(errors(".x{width:var(--fm-lbl, 120px)}", &hook).is_empty());
		assert!(!errors(".x{width:var(--fm-lbl)}", &hook).is_empty());
		assert!(!errors(".x{width:var(--fm-lbl, red)}", &hook).is_empty());
	}

	#[test]
	fn substituted_values_parse_as_the_reading_property() {
		let theme = reading(
			"--t1 <color>\n--gap <length>\n--pad <length-percentage>\n--n <integer>\n--edge <length> \
			 | none",
		);
		assert!(
			errors(
				".x{color:var(--t1);margin:var(--gap) 0;grid-template-columns:repeat(var(--n),1fr)}",
				&theme
			)
			.is_empty()
		);
		// A color where a length goes, and a percentage where none may.
		let bad = errors(".x{width:var(--t1)}", &theme);
		assert!(bad.iter().any(|m| m.contains("invalid width value `red`")), "{bad:?}");
		assert!(!errors(".x{border-top-width:var(--pad)}", &theme).is_empty());
		// Every alternative of an ambiguous token must fit.
		assert!(!errors(".x{width:var(--edge)}", &theme).is_empty());
		assert!(errors(".x{width:var(--edge, 0px)}", &theme).len() == 1);
		// A sheet's own definitions are its exact values, each possible one.
		assert!(errors(".a{--w:4px} .b{--w:50%} .c{width:var(--w)}", &theme).is_empty());
		assert!(!errors(".a{--w:4px} .b{--w:red} .c{width:var(--w)}", &theme).is_empty());
		// Through `light-dark()`, in both schemes.
		assert!(!errors(".x{--w:light-dark(4px,red)} .y{width:var(--w)}", &theme).is_empty());
	}

	#[test]
	fn a_scope_root_definition_shadows_the_provider_inside_its_scope() {
		let theme = reading("--size <color>");
		let src = "@scope (.card) { :scope { --size: 4px } .title { width: var(--size) } }";
		assert!(errors(src, &theme).is_empty(), "{:?}", errors(src, &theme));
		// Outside the scope the provider's color is still possible.
		let outside = format!("{src} .other {{ width: var(--size) }}");
		assert!(!errors(&outside, &theme).is_empty());
		// Under a media query the root definition is conditional: no shadow.
		let conditional = "@scope (.card) { @media (min-width: 1px) { :scope { --size: 4px } } .t { \
		                   width: var(--size) } }";
		assert!(!errors(conditional, &theme).is_empty());
	}

	#[test]
	fn a_scoped_provider_supplies_its_tokens_only_inside_its_scope() {
		let phone = reading("@scope html.tn-phone\n--bar-h <length>");
		assert!(errors("html.tn-phone .bar{height:var(--bar-h)}", &phone).is_empty());
		assert!(
			errors("@scope (html.tn-phone) { .bar { height: var(--bar-h) } }", &phone).is_empty()
		);
		let outside = errors(".bar{height:var(--bar-h)}", &phone);
		assert!(
			outside
				.iter()
				.any(|m| m.contains("provided only within `html.tn-phone`")),
			"{outside:?}"
		);
		// A sibling is not an ancestor; the elements before it reach again.
		assert!(!errors("html.tn-phone + .bar{height:var(--bar-h)}", &phone).is_empty());
		assert!(errors("html.tn-phone .a + .bar{height:var(--bar-h)}", &phone).is_empty());
		assert!(errors(".bar{height:var(--bar-h, 40px)}", &phone).is_empty());
	}

	#[test]
	fn tokens_inside_nested_layers_are_definitions_like_any_other() {
		let none = Links::default();
		let src = "@layer base, app; @layer app { @layer chrome { .x { --pad: 6px } } } @layer base \
		           { .y { padding: var(--pad) } }";
		assert!(errors(src, &none).is_empty(), "{:?}", errors(src, &none));
		let bad = "@layer app { @layer chrome { .x { --pad: red } } } .y { padding: var(--pad) }";
		assert!(!errors(bad, &none).is_empty());
	}

	#[test]
	fn values_layout_does_not_implement_are_rejected() {
		let none = Links::default();
		assert!(errors(".x{display:-webkit-box;-webkit-box-orient:vertical}", &none).is_empty());
		assert!(
			errors(
				".x{display:grid;grid-template-columns:repeat(auto-fill,minmax(100px,1fr));\
				 grid-template-rows:repeat(auto-fit,80px);flex-basis:content;justify-content:safe \
				 center}",
				&none
			)
			.is_empty()
		);
		let horizontal = errors(".x{-webkit-box-orient:horizontal}", &none);
		assert!(horizontal.iter().any(|m| m.contains("vertical")), "{horizontal:?}");
		let orient = reading("--orient horizontal | vertical");
		assert!(!errors(".x{-webkit-box-orient:var(--orient)}", &orient).is_empty());
		for bad in [
			".x{width:content}",
			".x{inline-size:content}",
			".x{min-width:content}",
			".x{align-items:legacy}",
			".x{align-items:space-between}",
			".x{justify-items:auto}",
			".x{place-items:legacy}",
			".x{align-content:baseline}",
			".x{justify-content:self-start}",
			".x{place-content:auto}",
			".x{--k:content;width:var(--k)}",
			".x{--k:legacy;align-items:var(--k)}",
			r".x{width:v\61 r(--missing)}",
		] {
			assert!(!errors(bad, &none).is_empty(), "{bad}");
		}
	}

	#[test]
	fn extension_grammar_links_through_its_provider() {
		let effects = reading(
			"@property -stencil-progress <number>\n@property -stencil-shape *\n@function image \
			 glow-field\n@function filter monochrome\n--p <number>",
		);
		let none = Links::default();
		for src in [
			".x{-stencil-progress:0.5}",
			".x{-stencil-shape:shape-union(12px, round-rect(0 0 1px 1px))}",
			".x{background:glow-field(1), linear-gradient(red, blue)}",
			".x{filter:monochrome(var(--t, red)) blur(2px)}",
			".x{-stencil-progress:var(--p)}",
		] {
			assert!(errors(src, &effects).is_empty(), "{src}: {:?}", errors(src, &effects));
			// Without the provider the names are unknown.
			assert!(!errors(src, &none).is_empty(), "{src}");
		}
		assert!(errors(".x{-stencil-progress:inherit}", &effects).is_empty());
		// The declared grammar holds, also once substituted.
		assert!(!errors(".x{-stencil-progress:red}", &effects).is_empty());
		assert!(!errors(".x{--q:red} .y{-stencil-progress:var(--q)}", &effects).is_empty());
		// A function stands for its kind: an image is no color.
		assert!(!errors(".x{color:glow-field(1)}", &effects).is_empty());
	}

	#[test]
	fn a_provider_sheet_defines_its_tokens_with_their_declared_syntax() {
		let mut provides = Providers::new();
		provides
			.add(Manifest::parse("--t1 <color>\n--r <length>", "theme.tokens").unwrap())
			.unwrap();
		let links = Links { reads: Providers::new(), provides };
		assert!(errors(":root{--t1:light-dark(#111,#eee);--r:6px;--other:red}", &links).is_empty());
		let wrong = errors(":root{--t1:6px}", &links);
		assert!(wrong.iter().any(|m| m.contains("does not match `<color>`")), "{wrong:?}");
		assert!(!errors(":root{--r:light-dark(4px,red)}", &links).is_empty());
		assert!(!errors(":root{--a:red;--r:var(--a)}", &links).is_empty());
	}
}
