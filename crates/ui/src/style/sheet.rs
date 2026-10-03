//! Stylesheet registry and the rule index.

use std::rc::Rc;

use rustc_hash::FxHashMap;

use super::{
	Styles,
	matching::{Bloom, BucketKey, CompiledSelector},
};
use crate::{
	Atom, AttrValue, Document, NodeId, Tag,
	css::{self, DeclValue, Declaration, MediaQuery, Property, PseudoElement, Value},
};

/// The built-in user-agent stylesheet.
const UA_CSS: &str = include_str!("ua.css");

/// Cascade origin of a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
	/// The built-in user-agent sheet.
	UserAgent,
	/// Sheets registered with [`Document::add_sheet`].
	Author,
}

/// One style rule, compiled for matching.
#[derive(Debug)]
pub(super) struct Rule {
	/// Compiled selector list.
	pub selectors:    Box<[CompiledSelector]>,
	/// Declarations in source order.
	pub declarations: Box<[Declaration]>,
	/// Enclosing `@media` condition.
	pub media:        Option<MediaQuery>,
	/// Origin.
	pub origin:       Origin,
	/// The sheet's cascade slot ([`SheetRecord::slot`]).
	pub sheet:        u32,
	/// Source line within the sheet.
	pub line:         u32,
	/// Column tie-break.
	pub column:       u32,
	/// Whether the rule declares `content`.
	pub has_content:  bool,
}

impl Rule {
	/// The cascade sort key below specificity: the sheet's slot, then the
	/// rule's place in it.
	const fn position(&self) -> (u32, u32, u32) {
		(self.sheet, self.line, self.column)
	}
}

/// A rule that matched an element (or one of its pseudo-elements).
#[derive(Clone, Debug)]
pub(super) struct Matched {
	/// The rule.
	pub rule:        Rc<Rule>,
	/// Highest specificity among the rule's matching selectors.
	pub specificity: u32,
	/// Pseudo-element the rule styles.
	pub pseudo:      Option<PseudoElement>,
}

impl Matched {
	/// Cascade order key (ascending priority for normal declarations).
	fn key(&self) -> (Origin, u32, (u32, u32, u32)) {
		(self.rule.origin, self.specificity, self.rule.position())
	}
}

impl PartialEq for Matched {
	fn eq(&self, other: &Self) -> bool {
		Rc::ptr_eq(&self.rule, &other.rule)
			&& self.specificity == other.specificity
			&& self.pseudo == other.pseudo
	}
}

/// An index entry: a rule and which of its selectors is filed here.
#[derive(Debug)]
struct Entry {
	/// The rule.
	rule:     Rc<Rule>,
	/// Selector index within the rule.
	selector: u16,
}

/// An author sheet's registration: the rules it filed and the `@keyframes`
/// names it was the first to define, so `css` can drop or replace it.
///
/// The `Rc`s are the ones in the index, so removal finds entries by pointer.
#[derive(Debug)]
pub(super) struct SheetRecord {
	/// File name, as passed to [`Document::add_sheet`].
	pub name:      Box<str>,
	/// Cascade slot: registration order, kept by [`Document::replace_sheet`].
	pub slot:      u32,
	/// The rules it registered.
	pub rules:     Vec<Rc<Rule>>,
	/// `@keyframes` it introduced (absent before it was added).
	pub keyframes: Vec<String>,
}

/// Rules indexed by their subject compound's most selective feature.
#[derive(Debug, Default)]
pub(super) struct RuleIndex {
	/// By `#id`.
	ids:       FxHashMap<Box<str>, Vec<Entry>>,
	/// By `.class`.
	classes:   FxHashMap<Atom, Vec<Entry>>,
	/// By type selector.
	tags:      FxHashMap<Tag, Vec<Entry>>,
	/// By attribute name.
	attrs:     FxHashMap<Atom, Vec<Entry>>,
	/// Everything else.
	universal: Vec<Entry>,
}

impl RuleIndex {
	/// Files one selector of `rule`.
	fn insert(&mut self, rule: &Rc<Rule>, selector: u16) {
		let entry = Entry { rule: Rc::clone(rule), selector };
		match rule.selectors[usize::from(selector)].bucket() {
			BucketKey::Id(id) => self.ids.entry(id).or_default().push(entry),
			BucketKey::Class(class) => self.classes.entry(class).or_default().push(entry),
			BucketKey::Tag(tag) => self.tags.entry(tag).or_default().push(entry),
			BucketKey::Attr(name) => self.attrs.entry(name).or_default().push(entry),
			BucketKey::Universal => self.universal.push(entry),
		}
	}

	/// Drops the entries whose rule is in `rules`, and any bucket left empty.
	pub(super) fn remove_rules(&mut self, rules: &[Rc<Rule>]) {
		self.retain(|entry| !rules.iter().any(|rule| Rc::ptr_eq(rule, &entry.rule)));
	}

	/// Drops the entries `keep` rejects and any bucket left empty.
	fn retain(&mut self, mut keep: impl FnMut(&Entry) -> bool) {
		let mut removed = false;
		for entries in self
			.ids
			.values_mut()
			.chain(self.classes.values_mut())
			.chain(self.tags.values_mut())
			.chain(self.attrs.values_mut())
		{
			let before = entries.len();
			entries.retain(&mut keep);
			removed |= entries.len() != before;
		}
		self.universal.retain(&mut keep);
		if removed {
			self.ids.retain(|_, v| !v.is_empty());
			self.classes.retain(|_, v| !v.is_empty());
			self.tags.retain(|_, v| !v.is_empty());
			self.attrs.retain(|_, v| !v.is_empty());
		}
	}
}

/// Parses the UA sheet into `styles`.
pub(super) fn load_user_agent(styles: &mut Styles) {
	let (sheet, errors) = css::parse_stylesheet(UA_CSS, "ua.css");
	debug_assert!(errors.is_empty(), "UA stylesheet errors: {errors:?}");
	add_parsed(styles, "ua.css", sheet, Origin::UserAgent, None);
}

/// Registers a parsed sheet's rules and keyframes as the record `name` in
/// cascade slot `slot` (`None`: after every sheet so far).
fn add_parsed(
	styles: &mut Styles,
	name: &str,
	sheet: css::Stylesheet,
	origin: Origin,
	slot: Option<u32>,
) {
	let slot = slot.unwrap_or_else(|| {
		styles.sheet_count += 1;
		styles.sheet_count - 1
	});
	let mut record =
		SheetRecord { name: name.into(), slot, rules: Vec::new(), keyframes: Vec::new() };
	for rule in sheet.rules {
		let selectors: Box<[CompiledSelector]> = rule
			.selectors
			.iter()
			.map(|s| CompiledSelector::new(s, &mut styles.deps))
			.collect();
		for declaration in &rule.declarations {
			styles.uses_glyph_effects |= declaration.property == Property::StencilTextEffect;
			if declaration.property.is_shorthand() || declaration.property == Property::Custom {
				continue;
			}
			if matches!(declaration.value, DeclValue::Value(Value::Wide(css::CssWide::Inherit))) {
				styles.explicit_inherit[declaration.property as usize] = true;
			}
		}
		styles.uses_position |= selectors.iter().any(CompiledSelector::uses_position);
		styles.uses_siblings |= selectors.iter().any(CompiledSelector::uses_siblings);
		styles.uses_empty |= selectors.iter().any(CompiledSelector::uses_empty);
		let has_content = rule
			.declarations
			.iter()
			.any(|d| matches!(d.property, Property::Content | Property::All));
		let compiled = Rc::new(Rule {
			selectors,
			declarations: rule.declarations.into_boxed_slice(),
			media: rule.media,
			origin,
			sheet: slot,
			line: rule.line,
			column: rule.column,
			has_content,
		});
		for (i, selector) in compiled.selectors.iter().enumerate() {
			if selector.never_matches() {
				continue;
			}
			let i = u16::try_from(i).expect("fewer than 65536 selectors in a rule");
			styles.index.insert(&compiled, i);
		}
		record.rules.push(compiled);
	}
	for keyframes in sheet.keyframes {
		styles.uses_glyph_effects |= keyframes.frames.iter().any(|frame| {
			frame
				.declarations
				.iter()
				.any(|declaration| declaration.property == Property::StencilTextEffect)
		});
		if !styles.keyframes.contains_key(&keyframes.name) {
			record.keyframes.push(keyframes.name.clone());
		}
		styles.keyframes.insert(keyframes.name.clone(), keyframes);
	}
	let at = styles.sheets.partition_point(|s| s.slot < slot);
	styles.sheets.insert(at, record);
}

impl Document {
	/// Registers a stylesheet after every sheet so far. Author rules cascade
	/// by specificity, then by sheet in registration order, then by place in
	/// their sheet, so a later sheet's rule beats an earlier one's of equal
	/// specificity. `@font-face` rules are ignored (register fonts directly);
	/// `@keyframes` become available to animations. Returns the parse errors
	/// (invalid rules and declarations are dropped, the rest applies).
	pub fn add_sheet(&mut self, name: &str, src: &str) -> Vec<css::ParseError> {
		let (sheet, errors) = css::parse_stylesheet(src, name);
		add_parsed(&mut self.styles, name, sheet, Origin::Author, None);
		self.style_dirty();
		errors
	}

	/// Replaces every author sheet named `name` (a built-in or an earlier
	/// call) with one parsed from `src`, as the control protocol's `css`
	/// command does. The new sheet takes the first replaced one's place in
	/// the cascade (a restyled built-in keeps its order); a new `name` is
	/// added last, as [`Document::add_sheet`] does. Returns the parse errors.
	pub fn replace_sheet(&mut self, name: &str, src: &str) -> Vec<css::ParseError> {
		let slot = self
			.styles
			.sheets
			.iter()
			.find(|s| &*s.name == name)
			.map(|s| s.slot);
		self.styles.remove_sheets(name);
		let (sheet, errors) = css::parse_stylesheet(src, name);
		add_parsed(&mut self.styles, name, sheet, Origin::Author, slot);
		self.style_dirty();
		errors
	}

	/// Drops every author sheet named `name`, returning how many were there.
	/// The user-agent sheet (`ua.css`) counts too.
	pub fn remove_sheet(&mut self, name: &str) -> usize {
		let removed = self.styles.remove_sheets(name);
		if removed > 0 {
			self.style_dirty();
		}
		removed
	}

	/// The registered sheets in cascade order (the user-agent sheet first):
	/// each name and how many rules it filed.
	pub fn sheets(&self) -> Vec<(&str, usize)> {
		self
			.styles
			.sheets
			.iter()
			.map(|s| (&*s.name, s.rules.len()))
			.collect()
	}

	/// Schedules a full re-match and recompute after the sheets changed.
	fn style_dirty(&mut self) {
		self.styles.invalidate_all();
		let root = self.root();
		self.mark_style(root);
	}
}

/// Collects the rules matching element `node` (and its pseudo-elements),
/// deduplicated per rule and sorted in ascending cascade priority.
pub(super) fn match_rules(doc: &Document, node: NodeId, bloom: &Bloom) -> Vec<Matched> {
	let styles = &doc.styles;
	let n = &doc.nodes[node];
	let Some(tag) = n.tag() else {
		return Vec::new();
	};
	let mut out: Vec<Matched> = Vec::new();
	let mut consider = |entries: &[Entry]| {
		for entry in entries {
			let rule = &entry.rule;
			if let Some(media) = &rule.media
				&& !media.matches(
					doc.viewport[0],
					doc.viewport[1],
					doc.reduced_motion,
					doc.reduced_transparency,
					doc.increased_contrast,
				) {
				continue;
			}
			let selector = &rule.selectors[usize::from(entry.selector)];
			if !selector.matches(doc, node, Some(bloom)) {
				continue;
			}
			let pseudo = selector.pseudo_element;
			if let Some(existing) = out
				.iter_mut()
				.find(|m| Rc::ptr_eq(&m.rule, rule) && m.pseudo == pseudo)
			{
				existing.specificity = existing.specificity.max(selector.specificity);
			} else {
				out.push(Matched { rule: Rc::clone(rule), specificity: selector.specificity, pseudo });
			}
		}
	};
	let index = &styles.index;
	if !index.ids.is_empty()
		&& let Some(id) = n.attr(Atom::ID).and_then(AttrValue::text)
		&& let Some(entries) = index.ids.get(&*id)
	{
		consider(entries);
	}
	for class in &n.classes {
		if let Some(entries) = index.classes.get(class) {
			consider(entries);
		}
	}
	if let Some(entries) = index.tags.get(&tag) {
		consider(entries);
	}
	for (name, value) in &n.attrs {
		if *value != AttrValue::Bool(false)
			&& let Some(entries) = index.attrs.get(name)
		{
			consider(entries);
		}
	}
	consider(&index.universal);
	out.sort_by_key(Matched::key);
	out
}
