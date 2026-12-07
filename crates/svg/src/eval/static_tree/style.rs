//! Selector matching and cascading computed CSS longhands for static SVG
//! documents.

use std::{array, borrow::Cow, iter, ptr, rc::Rc};

use smallvec::SmallVec;
use stencil_css::{
	AttrSelector, Calc, Combinator, Compound, CssWide, DeclValue, Declaration, FontFamily,
	GenericFamily, Keyword as K, Length, LengthContext, MediaEnv, MediaQuery, Position,
	Property as P, PseudoClass, Scheme, Selector, Value, contains_var, for_each_var,
	pack_specificity, parse_inline, parse_stylesheet, resolve_unresolved, substitute_vars,
	svg::presentation_property,
};
use stencil_hash::HashMap;
use stencil_math::{Affine2, Size};

use crate::{
	eval::{self, Style},
	options::{DEFAULT_FONT_SIZE, Options},
	tree::{ImageRendering, ShapeRendering, TextRendering},
	units::{UnitsContext, parse_presentation_value, parse_transform},
	xml::{Document, Node, RootTag, SVG_NS, XML_NS},
};

/// Tests a CSS selector against an element in the static SVG document.
fn matches_selector(node: Node<'_, '_>, selector: &Selector) -> bool {
	selector.pseudo_element.is_none() && matches_parts(node, &selector.parts, None)
}

fn matches_parts<'a, 'input>(
	node: Node<'a, 'input>,
	parts: &[(Combinator, Compound)],
	anchor: Option<Node<'a, 'input>>,
) -> bool {
	let Some(((link, compound), preceding)) = parts.split_last() else {
		return false;
	};
	if !matches_compound(node, compound) {
		return false;
	}
	if preceding.is_empty() {
		return anchor.is_none_or(|anchor| match link {
			Combinator::Descendant => node.ancestors().skip(1).any(|n| n == anchor),
			Combinator::Child => node.parent_element() == Some(anchor),
			Combinator::NextSibling => node.prev_sibling_element() == Some(anchor),
			Combinator::SubsequentSibling => {
				iter::successors(node.prev_sibling_element(), Node::prev_sibling_element)
					.any(|n| n == anchor)
			},
		});
	}
	let test = |n| matches_parts(n, preceding, anchor);
	match link {
		Combinator::Descendant => node.ancestors().skip(1).any(test),
		Combinator::Child => node.parent_element().is_some_and(test),
		Combinator::NextSibling => node.prev_sibling_element().is_some_and(test),
		Combinator::SubsequentSibling => {
			iter::successors(node.prev_sibling_element(), Node::prev_sibling_element).any(test)
		},
	}
}

fn matches_compound(node: Node<'_, '_>, compound: &Compound) -> bool {
	if !node.is_element()
		|| compound
			.tag
			.as_ref()
			.is_some_and(|tag| !node.tag_name().name().eq_ignore_ascii_case(tag))
		|| compound
			.id
			.as_deref()
			.is_some_and(|id| node.attribute("id") != Some(id))
	{
		return false;
	}
	if !compound.classes.is_empty() {
		let Some(classes) = node.attribute("class") else {
			return false;
		};
		if !compound
			.classes
			.iter()
			.all(|required| classes.split_ascii_whitespace().any(|c| c == required))
		{
			return false;
		}
	}
	compound.attrs.iter().all(|attr| matches_attr(node, attr))
		&& compound
			.pseudo
			.iter()
			.all(|pseudo| matches_pseudo(node, pseudo))
}

fn matches_attr(node: Node<'_, '_>, selector: &AttrSelector) -> bool {
	selector.matches(
		node
			.attributes()
			.find(|attr| {
				attr.namespace().is_none() && attr.name().eq_ignore_ascii_case(&selector.name)
			})
			.map(|attr| attr.value()),
	)
}

fn matches_pseudo(node: Node<'_, '_>, pseudo: &PseudoClass) -> bool {
	let same_type = |n: &Node<'_, '_>| {
		let (a, b) = (node.tag_name(), n.tag_name());
		a.namespace() == b.namespace() && a.name().eq_ignore_ascii_case(b.name())
	};
	match pseudo {
		PseudoClass::Root => node.parent().is_some_and(|n| n.is_root()),
		PseudoClass::Empty => !node
			.children()
			.any(|n| n.is_element() || n.is_text() && n.text().is_some_and(|s| !s.is_empty())),
		PseudoClass::FirstChild => node.prev_sibling_element().is_none(),
		PseudoClass::LastChild => node.next_sibling_element().is_none(),
		PseudoClass::OnlyChild => {
			node.prev_sibling_element().is_none() && node.next_sibling_element().is_none()
		},
		PseudoClass::NthChild(nth, of) | PseudoClass::NthLastChild(nth, of) => {
			let relevant = |n: &Node<'_, '_>| {
				of.as_ref()
					.is_none_or(|list| list.iter().any(|c| matches_compound(*n, c)))
			};
			if !relevant(&node) {
				return false;
			}
			let index = sibling_index(node, matches!(pseudo, PseudoClass::NthLastChild(..)), relevant);
			matches_nth(nth.a, nth.b, index)
		},
		PseudoClass::NthOfType(nth) | PseudoClass::NthLastOfType(nth) => {
			let index =
				sibling_index(node, matches!(pseudo, PseudoClass::NthLastOfType(_)), same_type);
			matches_nth(nth.a, nth.b, index)
		},
		PseudoClass::Not(args) => !args.iter().any(|s| matches_selector(node, s)),
		PseudoClass::Is(args) | PseudoClass::Where(args) => {
			args.iter().any(|s| matches_selector(node, s))
		},
		PseudoClass::Has(args) => args.iter().any(|s| {
			let Some((link, _)) = s.parts.first() else {
				return false;
			};
			let test = |n| matches_parts(n, &s.parts, Some(node));
			if link.is_sibling() {
				iter::successors(node.next_sibling_element(), Node::next_sibling_element)
					.flat_map(|n| n.descendants())
					.any(test)
			} else {
				node.descendants().skip(1).any(test)
			}
		}),
		// There is no interactive state in a static SVG document.
		_ => false,
	}
}

fn sibling_index<'a, 'input>(
	node: Node<'a, 'input>,
	reverse: bool,
	relevant: impl FnMut(&Node<'a, 'input>) -> bool,
) -> i64 {
	let next = |n: &Node<'a, 'input>| {
		if reverse {
			n.next_sibling_element()
		} else {
			n.prev_sibling_element()
		}
	};
	iter::successors(Some(node), next).filter(relevant).count() as i64
}

fn matches_nth(a: i32, b: i32, index: i64) -> bool {
	let (a, diff) = (i64::from(a), index - i64::from(b));
	if a == 0 {
		diff == 0
	} else {
		diff % a == 0 && diff / a >= 0
	}
}

struct Rule {
	selector:     Selector,
	declarations: Rc<[Declaration]>,
	media:        Option<MediaQuery>,
	tier:         u8,
}

/// The selector index for all embedded stylesheets and the optional overriding
/// author sheet.
#[derive(Default)]
pub(super) struct StyleIndex {
	rules:     Vec<Rule>,
	by_id:     HashMap<String, Vec<usize>>,
	by_class:  HashMap<String, Vec<usize>>,
	by_tag:    HashMap<String, Vec<usize>>,
	universal: Vec<usize>,
}

impl StyleIndex {
	/// Parses CSS `<style>` elements in document order, then the optional
	/// override sheet.
	pub(super) fn new(document: &Document<'_>, style_sheet: Option<&str>) -> Self {
		let mut index = Self::default();
		let bare_svg = document.root_element().tag_name().namespace().is_none();
		for node in document.descendants().filter(|n| n.has_tag_name("style")) {
			let namespace = node.tag_name().namespace();
			if !(namespace == Some(SVG_NS) || bare_svg && namespace.is_none())
				|| node
					.attribute("type")
					.is_some_and(|s| !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("text/css"))
			{
				continue;
			}
			let mut chunks = node
				.children()
				.filter(Node::is_text)
				.filter_map(|n| n.text());
			if let Some(first) = chunks.next() {
				let mut text = Cow::Borrowed(first);
				for chunk in chunks {
					text.to_mut().push_str(chunk);
				}
				index.add_sheet(&text, 1);
			}
		}
		if let Some(sheet) = style_sheet {
			index.add_sheet(sheet, 2);
		}
		index
	}

	fn add_sheet(&mut self, text: &str, tier: u8) {
		let (sheet, _) = parse_stylesheet(text, "");
		for rule in sheet.rules {
			if rule.declarations.is_empty() {
				continue;
			}
			let declarations: Rc<[_]> = rule.declarations.into();
			for selector in rule.selectors {
				let Some((_, subject)) = selector.parts.last() else {
					continue;
				};
				if selector.pseudo_element.is_some() {
					continue;
				}
				let bucket = if let Some(id) = &subject.id {
					self.by_id.entry(id.clone()).or_default()
				} else if let Some(class) = subject.classes.first() {
					self.by_class.entry(class.clone()).or_default()
				} else if let Some(tag) = &subject.tag {
					self.by_tag.entry(tag.clone()).or_default()
				} else {
					&mut self.universal
				};
				bucket.push(self.rules.len());
				self.rules.push(Rule {
					selector,
					declarations: Rc::clone(&declarations),
					media: rule.media,
					tier,
				});
			}
		}
	}

	fn for_each_match<'a>(
		&'a self,
		node: Node<'_, '_>,
		media: &MediaEnv,
		mut visit: impl FnMut(usize, &'a Rule),
	) {
		if self.rules.is_empty() {
			return;
		}
		let mut match_bucket = |bucket: &[usize]| {
			for &i in bucket {
				let rule = &self.rules[i];
				if rule.media.is_none_or(|query| query.matches(media))
					&& matches_selector(node, &rule.selector)
				{
					visit(i, rule);
				}
			}
		};
		if !self.by_id.is_empty()
			&& let Some(bucket) = node.attribute("id").and_then(|id| self.by_id.get(id))
		{
			match_bucket(bucket);
		}
		if !self.by_class.is_empty()
			&& let Some(classes) = node.attribute("class")
		{
			for class in classes.split_ascii_whitespace() {
				if let Some(bucket) = self.by_class.get(class) {
					match_bucket(bucket);
				}
			}
		}
		if !self.by_tag.is_empty() {
			let tag = node.tag_name().name();
			let key = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
				Cow::Owned(tag.to_ascii_lowercase())
			} else {
				Cow::Borrowed(tag)
			};
			if let Some(bucket) = self.by_tag.get(key.as_ref()) {
				match_bucket(bucket);
			}
		}
		match_bucket(&self.universal);
	}
}

// Only longhands used by the SVG evaluator or its hosts participate in this
// cascade.
const PROPERTIES: &[P] = &[
	P::Color,
	P::Fill,
	P::Stroke,
	P::FontSize,
	P::FontFamily,
	P::FontWeight,
	P::FontStyle,
	P::FontStretch,
	P::FontVariationSettings,
	P::StopColor,
	P::FloodColor,
	P::Transform,
	P::TransformOrigin,
	P::PaintOrder,
	P::Display,
	P::Visibility,
	P::Opacity,
	P::FillOpacity,
	P::FillRule,
	P::ClipRule,
	P::StrokeWidth,
	P::StrokeOpacity,
	P::StrokeLinecap,
	P::StrokeLinejoin,
	P::StrokeMiterlimit,
	P::StrokeDasharray,
	P::StrokeDashoffset,
	P::VectorEffect,
	P::ClipPath,
	P::MaskImage,
	P::MaskType,
	P::Filter,
	P::BackdropFilter,
	P::MarkerStart,
	P::MarkerMid,
	P::MarkerEnd,
	P::StopOpacity,
	P::FloodOpacity,
	P::LightingColor,
	P::MixBlendMode,
	P::Isolation,
	P::BackgroundColor,
	P::PointerEvents,
	P::Cursor,
	P::ShapeRendering,
	P::TextRendering,
	P::ImageRendering,
	P::ColorInterpolation,
	P::ColorInterpolationFilters,
	P::Width,
	P::Height,
	P::Rx,
	P::Ry,
	P::OverflowX,
	P::OverflowY,
	P::WhiteSpace,
	P::LetterSpacing,
	P::WordSpacing,
	P::LineHeight,
	P::FontVariant,
	P::TextDecorationLine,
	P::TextDecorationStyle,
	P::TextDecorationColor,
	P::TextAnchor,
	P::DominantBaseline,
	P::AlignmentBaseline,
	P::BaselineShift,
	P::WritingMode,
	P::Direction,
	P::UnicodeBidi,
];
const COUNT: usize = PROPERTIES.len();
const SLOTS: [u8; P::LONGHAND_CAPACITY] = {
	let mut slots = [u8::MAX; P::LONGHAND_CAPACITY];
	let mut i = 0;
	while i < COUNT {
		slots[PROPERTIES[i].index()] = i as u8;
		i += 1;
	}
	slots
};

fn slot(property: P) -> Option<usize> {
	let slot = *SLOTS.get(property.index())?;
	(slot != u8::MAX).then_some(usize::from(slot))
}

/// The CSS defaults, after adding the initial values supplied by the SVG
/// loader.
#[derive(Debug)]
struct Defaults {
	css:         Rc<[Value; COUNT]>,
	font_size:   Value,
	font_family: Value,
	rendering:   [Value; 3],
}

thread_local! {
	static INITIAL: Rc<[Value; COUNT]> = Rc::new(array::from_fn(|i| match PROPERTIES[i] {
		P::TransformOrigin => Value::Position(Position { x: Length::ZERO, y: Length::ZERO }),
		// With no authored override, decorations use the text paint.
		P::TextDecorationColor => Value::Keyword(K::None),
		property => property.initial().expect("an SVG longhand has an initial value"),
	}));
}

impl Defaults {
	fn new(options: &Options<'_>) -> Self {
		Self {
			css:         INITIAL.with(Rc::clone),
			font_size:   Value::Length(Length::Px(options.font_size)),
			font_family: Value::FontFamilies(Rc::new([default_family(&options.font_family)])),
			rendering:   [
				Value::Keyword(match options.shape_rendering {
					ShapeRendering::OptimizeSpeed => K::OptimizeSpeed,
					ShapeRendering::CrispEdges => K::CrispEdges,
					ShapeRendering::GeometricPrecision => K::GeometricPrecision,
				}),
				Value::Keyword(match options.text_rendering {
					TextRendering::OptimizeSpeed => K::OptimizeSpeed,
					TextRendering::OptimizeLegibility => K::OptimizeLegibility,
					TextRendering::GeometricPrecision => K::GeometricPrecision,
				}),
				Value::Keyword(match options.image_rendering {
					ImageRendering::OptimizeQuality => K::Auto,
					ImageRendering::OptimizeSpeed => K::OptimizeSpeed,
					ImageRendering::Smooth => K::Smooth,
					ImageRendering::HighQuality => K::HighQuality,
					ImageRendering::CrispEdges => K::CrispEdges,
					ImageRendering::Pixelated => K::Pixelated,
				}),
			],
		}
	}

	fn get(&self, property: P, i: usize) -> &Value {
		match property {
			P::FontSize => &self.font_size,
			P::FontFamily => &self.font_family,
			P::ShapeRendering => &self.rendering[0],
			P::TextRendering => &self.rendering[1],
			P::ImageRendering => &self.rendering[2],
			_ => &self.css[i],
		}
	}
}

fn default_family(name: &str) -> FontFamily {
	let generic = [
		("serif", GenericFamily::Serif),
		("sans-serif", GenericFamily::SansSerif),
		("monospace", GenericFamily::Monospace),
		("cursive", GenericFamily::Cursive),
		("fantasy", GenericFamily::Fantasy),
	];
	if let Some((_, family)) = generic
		.into_iter()
		.find(|(keyword, _)| name.eq_ignore_ascii_case(keyword))
	{
		FontFamily::Generic(family)
	} else {
		FontFamily::Named(name.to_owned())
	}
}

// Keep scalar overrides inline; share lists, URLs and calculations so
// inheritance does not copy their payloads. Initial and reset values need no
// per-element entry.
#[derive(Clone, Debug)]
enum StoredValue {
	Inline(Value),
	Shared(Rc<Value>),
	Rule(Rc<[Declaration]>, usize),
}

impl StoredValue {
	fn new(value: Cow<'_, Value>, source: Option<(&Rc<[Declaration]>, usize)>) -> Self {
		let share = match value.as_ref() {
			Value::Dashes(_)
			| Value::Filters(_)
			| Value::Transforms(_)
			| Value::Url(_)
			| Value::PaintUrl(_)
			| Value::Length(Length::Calc(_))
			| Value::ClipInset(_) => true,
			Value::Position(p) => matches!(p.x, Length::Calc(_)) || matches!(p.y, Length::Calc(_)),
			_ => false,
		};
		if !share {
			return Self::Inline(value.into_owned());
		}
		if let (Cow::Borrowed(value), Some((declarations, i))) = (&value, source)
			&& let DeclValue::Value(authored) = &declarations[i].value
			&& ptr::eq(*value, authored)
		{
			return Self::Rule(Rc::clone(declarations), i);
		}
		Self::Shared(Rc::new(value.into_owned()))
	}

	fn value(&self) -> &Value {
		match self {
			Self::Inline(value) => value,
			Self::Shared(value) => value,
			Self::Rule(declarations, i) => match &declarations[*i].value {
				DeclValue::Value(value) => value,
				_ => unreachable!("only computed rule values are shared"),
			},
		}
	}
}

#[derive(Clone, Copy, Debug, Default)]
struct Slots(u128);

impl Slots {
	const fn add(&mut self, slot: usize) {
		self.0 |= 1 << slot;
	}

	fn index(self, slot: usize) -> Option<usize> {
		let bit = 1 << slot;
		(self.0 & bit != 0).then(|| (self.0 & (bit - 1)).count_ones() as usize)
	}
}

impl IntoIterator for Slots {
	type IntoIter = SlotIter;
	type Item = usize;

	fn into_iter(self) -> Self::IntoIter {
		SlotIter(self.0)
	}
}

struct SlotIter(u128);

impl Iterator for SlotIter {
	type Item = usize;

	fn next(&mut self) -> Option<usize> {
		if self.0 == 0 {
			return None;
		}
		let slot = self.0.trailing_zeros() as usize;
		self.0 &= self.0 - 1;
		Some(slot)
	}
}

#[derive(Clone, Debug, Default)]
struct Store {
	slots:  Slots,
	values: SmallVec<[StoredValue; 4]>,
}

impl Store {
	fn get(&self, slot: usize) -> Option<&StoredValue> {
		Some(&self.values[self.slots.index(slot)?])
	}

	fn push(&mut self, slot: usize, value: StoredValue) {
		debug_assert!(self.slots.0 < (1 << slot));
		self.slots.add(slot);
		self.values.push(value);
	}
}

/// The computed SVG longhands of one XML element, including inherited values.
#[derive(Clone, Debug)]
pub(super) struct ComputedStyle {
	values:                 Store,
	defaults:               Rc<Defaults>,
	custom_props:           Rc<HashMap<String, String>>,
	viewport:               Size,
	media:                  Option<MediaEnv>,
	presentation_transform: Option<Affine2>,
	use_transform_origin:   bool,
}

impl Style for ComputedStyle {
	fn get(&self, property: P) -> &Value {
		let i = slot(property).expect("an SVG style longhand");
		self
			.values
			.get(i)
			.map_or_else(|| self.defaults.get(property, i), StoredValue::value)
	}

	fn viewport(&self) -> Size {
		self.viewport
	}
}

impl ComputedStyle {
	/// Creates the style of the synthetic parent of the document element.
	pub(super) fn root_defaults(options: &Options<'_>) -> Self {
		let mut values = Store::default();
		values.push(slot(P::Color).unwrap(), StoredValue::Inline(Value::Keyword(K::CurrentColor)));
		Self {
			values,
			defaults: Rc::new(Defaults::new(options)),
			custom_props: Rc::new(options.properties.iter().cloned().collect()),
			viewport: Size::default(),
			media: None,
			presentation_transform: None,
			use_transform_origin: false,
		}
	}

	/// Cascades a node's presentation attributes, matched rules and inline
	/// declarations.
	pub(super) fn resolve(
		index: &StyleIndex,
		node: Node<'_, '_>,
		parent: &Self,
		units: &UnitsContext,
	) -> Self {
		let media = parent.media.unwrap_or_else(|| MediaEnv {
			width: units.viewport.w,
			height: units.viewport.h,
			..MediaEnv::default()
		});
		let inline = node
			.attribute("style")
			.map_or_default(|text| parse_inline(text).0);
		let mut cascade = Cascade::<false>::default();
		cascade.presentation(node);
		index.for_each_match(node, &media, |order, rule| {
			cascade.declarations(
				Declarations::Rule(&rule.declarations),
				rule.tier,
				rule.selector.specificity,
				order,
			);
		});
		cascade.declarations(Declarations::Inline(&inline), 3, pack_specificity((0, 0, 0)), 0);
		let custom_props = if cascade.custom.is_empty() {
			Rc::clone(&parent.custom_props)
		} else {
			Rc::new(compute_custom(&cascade.custom, &parent.custom_props))
		};
		let mut selected = Selected::new(&cascade.winners, &custom_props, media.color_scheme);
		let mut units = *units;
		let initial = &parent.defaults;
		let font_size = compute_font_size(
			&mut selected,
			&mut units,
			parent.font_size(),
			initial_font_size(initial),
			node.parent_element().is_none(),
		);
		let root_origin = node.has_tag_name("svg")
			&& node
				.parent_element()
				.is_none_or(|n| n.has_tag_name("foreignObject"));
		let root_origin_value =
			Value::Position(Position { x: Length::Percent(50.0), y: Length::Percent(50.0) });
		let origin_slot = slot(P::TransformOrigin).unwrap();
		let transform_slot = slot(P::Transform).unwrap();
		let use_transform_origin = root_origin || cascade.winners[origin_slot].is_some();
		let mut presentation_transform = None;
		let mut values = Store::default();
		let mut active = Slots(cascade.active.0 | parent.values.slots.0);
		if root_origin {
			active.add(origin_slot);
		}
		for i in active {
			let property = PROPERTIES[i];
			let default = initial.get(property, i);
			let inherited = parent.values.get(i);
			let value = if property == P::FontSize {
				Some(Cow::Owned(Value::Length(Length::Px(font_size))))
			} else if i == transform_slot {
				match selected.transform(i, &units) {
					SelectedTransform::Attribute(matrix) => {
						presentation_transform = Some(matrix);
						None
					},
					SelectedTransform::Css(value) => {
						if matches!(value.as_deref(), Some(Value::Wide(CssWide::Inherit))) {
							presentation_transform = parent.presentation_transform;
						}
						value
					},
				}
			} else {
				selected.value(i, &units)
			};
			let value = value.filter(|value| valid(property, value));
			let inherit = match value.as_deref() {
				Some(Value::Wide(CssWide::Inherit)) => true,
				Some(Value::Keyword(K::CurrentColor)) if property == P::Color => true,
				Some(Value::Wide(CssWide::Unset)) | None => property.inherited(),
				_ => false,
			};
			if inherit {
				if let Some(value) = inherited {
					values.push(i, value.clone());
				}
				continue;
			}
			let value = value.filter(|value| !matches!(value.as_ref(), Value::Wide(_)));
			let value = if matches!(property, P::ShapeRendering | P::TextRendering | P::ImageRendering)
				&& matches!(value.as_deref(), Some(Value::Keyword(K::Auto)))
			{
				None
			} else {
				value
			};
			let value = value.or_else(|| {
				(i == origin_slot && root_origin).then_some(Cow::Borrowed(&root_origin_value))
			});
			if let Some(value) = value {
				let value = compute_value(property, value, parent, &units);
				if value.as_ref() != default {
					values.push(i, StoredValue::new(value, selected.rule_source(i)));
				}
			}
		}
		Self {
			values,
			defaults: Rc::clone(initial),
			custom_props,
			viewport: units.viewport,
			media: Some(media),
			presentation_transform,
			use_transform_origin,
		}
	}

	/// Returns the winning SVG transform attribute and whether it uses the
	/// CSS transform origin.
	pub(super) fn attribute_transform(&self) -> Option<(Affine2, bool)> {
		Some((self.presentation_transform?, self.use_transform_origin))
	}
}

fn initial_font_size(defaults: &Defaults) -> f32 {
	let Value::Length(Length::Px(size)) = defaults.font_size else {
		unreachable!("initial font size is in px")
	};
	size
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
	important:   bool,
	tier:        u8,
	specificity: u32,
	rule:        usize,
	declaration: usize,
}

const PRESENTATION: Rank =
	Rank { important: false, tier: 0, specificity: 0, rule: 0, declaration: 0 };

#[derive(Clone, Copy)]
struct Ranked<T> {
	rank:  Rank,
	value: T,
}

#[derive(Clone, Copy)]
enum Input<'a> {
	Presentation(&'a str),
	Inline(&'a Declaration),
	Rule(&'a Rc<[Declaration]>, usize),
}

#[derive(Clone, Copy)]
enum Declarations<'a> {
	Inline(&'a [Declaration]),
	Rule(&'a Rc<[Declaration]>),
}

/// Resolves only sizing declarations present on the root start tag.
pub(super) fn root_dimensions(
	root: &RootTag<'_>,
	mut units: UnitsContext,
) -> ([Option<f32>; 2], UnitsContext) {
	let mut cascade = Cascade::<true>::default();
	for (property, name) in [(P::Width, "width"), (P::Height, "height"), (P::FontSize, "font-size")]
	{
		if let Some(value) = root.attribute(name) {
			cascade.set(property, PRESENTATION, Input::Presentation(value));
		}
	}
	let inline = root
		.attribute("style")
		.map_or_default(|text| parse_inline(text).0);
	cascade.declarations(Declarations::Inline(&inline), 3, 0, 0);
	let custom = compute_custom(&cascade.custom, &HashMap::default());
	let mut selected = Selected::new(&cascade.winners, &custom, MediaEnv::default().color_scheme);
	let size =
		compute_font_size(&mut selected, &mut units, DEFAULT_FONT_SIZE, DEFAULT_FONT_SIZE, true);
	let auto = Value::Keyword(K::Auto);
	let style = RootSizing {
		width:     selected
			.value(slot(P::Width).unwrap(), &units)
			.unwrap_or(Cow::Borrowed(&auto)),
		height:    selected
			.value(slot(P::Height).unwrap(), &units)
			.unwrap_or(Cow::Borrowed(&auto)),
		font_size: Value::Length(Length::Px(size)),
		viewport:  units.viewport,
	};
	(eval::dimensions(&style), units)
}

struct RootSizing<'a> {
	width:     Cow<'a, Value>,
	height:    Cow<'a, Value>,
	font_size: Value,
	viewport:  Size,
}

impl Style for RootSizing<'_> {
	fn get(&self, property: P) -> &Value {
		match property {
			P::Width => &self.width,
			P::Height => &self.height,
			P::FontSize => &self.font_size,
			_ => unreachable!("the intrinsic size reader only accesses sizing longhands"),
		}
	}

	fn viewport(&self) -> Size {
		self.viewport
	}
}

struct Cascade<'a, const SIZING_ONLY: bool> {
	winners: [Option<Ranked<Input<'a>>>; COUNT],
	active:  Slots,
	custom:  HashMap<&'a str, Ranked<&'a str>>,
}

impl<const SIZING_ONLY: bool> Default for Cascade<'_, SIZING_ONLY> {
	fn default() -> Self {
		Self { winners: [None; COUNT], active: Slots::default(), custom: HashMap::default() }
	}
}

impl<'a, const SIZING_ONLY: bool> Cascade<'a, SIZING_ONLY> {
	fn set(&mut self, property: P, rank: Rank, value: Input<'a>) {
		if SIZING_ONLY && !matches!(property, P::Width | P::Height | P::FontSize) {
			return;
		}
		if let Some(i) = slot(property) {
			let winner = &mut self.winners[i];
			if winner.as_ref().is_none_or(|old| rank >= old.rank) {
				*winner = Some(Ranked { rank, value });
				self.active.add(i);
			}
		}
	}

	fn presentation(&mut self, node: Node<'a, '_>) {
		let tag = node.tag_name();
		if tag.namespace().is_none_or(|ns| ns == SVG_NS)
			&& (matches!(tag.name(), "marker" | "symbol" | "pattern" | "image")
				|| (tag.name() == "svg" && node.parent_element().is_some()))
		{
			// SVG's UA stylesheet is lower priority than presentation attributes.
			self.set(P::OverflowX, PRESENTATION, Input::Presentation("hidden"));
			self.set(P::OverflowY, PRESENTATION, Input::Presentation("hidden"));
		}
		if let Some(space) = node.attribute((XML_NS, "space")).and_then(eval::xml_space) {
			self.set(P::WhiteSpace, PRESENTATION, Input::Presentation(space));
		}
		for (i, attr) in node.attributes().enumerate() {
			if attr.namespace().is_some() {
				continue;
			}
			let input = Input::Presentation(attr.value());
			let rank = Rank { declaration: i + 1, ..PRESENTATION };
			if let Some(property) = presentation_property(attr.name()) {
				self.set(property, rank, input);
			} else {
				let shorthand = match attr.name() {
					"marker" => P::Marker,
					"overflow" => P::Overflow,
					_ => continue,
				};
				for &property in shorthand.longhands() {
					self.set(property, rank, input);
				}
			}
		}
	}

	fn declarations(&mut self, source: Declarations<'a>, tier: u8, specificity: u32, rule: usize) {
		let declarations: &[Declaration] = match source {
			Declarations::Inline(decls) => decls,
			Declarations::Rule(decls) => decls,
		};
		for (declaration, decl) in declarations.iter().enumerate() {
			let rank = Rank { important: decl.important, tier, specificity, rule, declaration };
			let input = match source {
				Declarations::Inline(_) => Input::Inline(decl),
				Declarations::Rule(decls) => Input::Rule(decls, declaration),
			};
			if let DeclValue::Custom { name, value } = &decl.value {
				let winner = self.custom.entry(name).or_insert(Ranked { rank, value });
				if rank > winner.rank {
					*winner = Ranked { rank, value };
				}
			} else if decl.property == P::All {
				for &property in PROPERTIES {
					if !matches!(property, P::Direction | P::UnicodeBidi) {
						self.set(property, rank, input);
					}
				}
			} else if matches!(decl.value, DeclValue::Unresolved(_))
				&& !decl.property.longhands().is_empty()
			{
				// A shorthand that becomes invalid at computed-value time still
				// unsets its longhands.
				for &property in decl.property.longhands() {
					self.set(property, rank, input);
				}
			} else {
				self.set(decl.property, rank, input);
			}
		}
	}
}

fn compute_custom(
	local: &HashMap<&str, Ranked<&str>>,
	inherited: &HashMap<String, String>,
) -> HashMap<String, String> {
	let mut out = inherited.clone();
	let mut computed = HashMap::default();
	let mut stack = Vec::new();
	for &name in local.keys() {
		compute_var(name, local, inherited, &mut computed, &mut stack);
	}
	for (name, value) in computed {
		if let Some(value) = value {
			out.insert(name.to_owned(), value);
		} else {
			out.remove(name);
		}
	}
	out
}

fn compute_var<'a>(
	name: &'a str,
	local: &HashMap<&'a str, Ranked<&str>>,
	inherited: &HashMap<String, String>,
	computed: &mut HashMap<&'a str, Option<String>>,
	stack: &mut Vec<&'a str>,
) {
	if computed.contains_key(name) {
		return;
	}
	let raw = local[name].value;
	if let Some(wide) = wide(raw) {
		let value = match wide {
			CssWide::Initial => None,
			CssWide::Inherit | CssWide::Unset => inherited.get(name).cloned(),
		};
		computed.insert(name, value);
		return;
	}
	if let Some(cycle) = stack.iter().position(|&n| n == name) {
		for &member in &stack[cycle..] {
			computed.insert(member, None);
		}
		return;
	}
	// Bound traversal for untrusted stylesheet input, like stencil-css's
	// nested var() substitution.
	if stack.len() >= 64 {
		computed.insert(name, None);
		return;
	}
	stack.push(name);
	for_each_var(raw, |dep| {
		if let Some((&name, _)) = local.get_key_value(dep) {
			compute_var(name, local, inherited, computed, stack);
		}
	});
	if !computed.contains_key(name) {
		let resolved = substitute_vars(raw, &|dep| match computed.get(dep) {
			Some(value) => value.as_deref(),
			None => inherited.get(dep).map(String::as_str),
		});
		computed.insert(name, resolved);
	}
	stack.pop();
}

fn wide(text: &str) -> Option<CssWide> {
	let text = text.trim();
	if text.eq_ignore_ascii_case("inherit") {
		Some(CssWide::Inherit)
	} else if text.eq_ignore_ascii_case("initial") {
		Some(CssWide::Initial)
	} else if text.eq_ignore_ascii_case("unset") {
		Some(CssWide::Unset)
	} else {
		None
	}
}

struct Selected<'a, 'cx> {
	winners:  &'cx [Option<Ranked<Input<'a>>>; COUNT],
	custom:   &'cx HashMap<String, String>,
	scheme:   Scheme,
	expanded: Vec<(&'a Declaration, Vec<(P, Value)>)>,
}

enum SelectedTransform<'a> {
	Attribute(Affine2),
	Css(Option<Cow<'a, Value>>),
}

impl<'a, 'cx> Selected<'a, 'cx> {
	const fn new(
		winners: &'cx [Option<Ranked<Input<'a>>>; COUNT],
		custom: &'cx HashMap<String, String>,
		scheme: Scheme,
	) -> Self {
		Self { winners, custom, scheme, expanded: Vec::new() }
	}

	fn presentation(&self, text: &'a str) -> Option<Cow<'a, str>> {
		if contains_var(text) {
			substitute_vars(text, &|name| self.custom.get(name).map(String::as_str)).map(Cow::Owned)
		} else {
			Some(Cow::Borrowed(text))
		}
	}

	fn value(&mut self, i: usize, units: &UnitsContext) -> Option<Cow<'a, Value>> {
		match self.winners[i]?.value {
			Input::Presentation(text) => {
				let Some(text) = self.presentation(text) else {
					return Some(Cow::Owned(Value::Wide(CssWide::Unset)));
				};
				parse_presentation_value(PROPERTIES[i], &text, units).map(Cow::Owned)
			},
			Input::Inline(decl) => Some(self.declaration(i, decl)),
			Input::Rule(decls, index) => Some(self.declaration(i, &decls[index])),
		}
	}

	fn rule_source(&self, i: usize) -> Option<(&'a Rc<[Declaration]>, usize)> {
		match self.winners[i]?.value {
			Input::Rule(declarations, index) => Some((declarations, index)),
			_ => None,
		}
	}

	fn transform(&mut self, i: usize, units: &UnitsContext) -> SelectedTransform<'a> {
		if let Some(Ranked { value: Input::Presentation(text), .. }) = self.winners[i] {
			return match self.presentation(text) {
				Some(text) if !text.trim().eq_ignore_ascii_case("none") && wide(&text).is_none() => {
					// The SVG attribute accepts unitless angles and rotate(angle,
					// cx, cy).
					SelectedTransform::Attribute(parse_transform(&text))
				},
				Some(text) => SelectedTransform::Css(
					parse_presentation_value(P::Transform, &text, units).map(Cow::Owned),
				),
				None => SelectedTransform::Css(Some(Cow::Owned(Value::Wide(CssWide::Unset)))),
			};
		}
		SelectedTransform::Css(self.value(i, units))
	}

	fn declaration(&mut self, i: usize, decl: &'a Declaration) -> Cow<'a, Value> {
		match &decl.value {
			DeclValue::Value(value) => Cow::Borrowed(value),
			DeclValue::Unresolved(raw) => {
				let at = self
					.expanded
					.iter()
					.position(|(old, _)| ptr::eq(*old, decl));
				let at = at.unwrap_or_else(|| {
					let list = resolve_unresolved(
						decl.property,
						raw,
						&|name| self.custom.get(name).cloned(),
						self.scheme,
					);
					self.expanded.push((decl, list.unwrap_or_default()));
					self.expanded.len() - 1
				});
				let list = &mut self.expanded[at].1;
				// A longhand occurs only once in an expansion. Move the selected
				// value.
				if let Some((P::All, Value::Wide(wide))) = list.first() {
					Cow::Owned(Value::Wide(*wide))
				} else if let Some(at) = list.iter().position(|(p, _)| *p == PROPERTIES[i]) {
					Cow::Owned(list.swap_remove(at).1)
				} else {
					Cow::Owned(Value::Wide(CssWide::Unset))
				}
			},
			DeclValue::Custom { .. } => unreachable!("custom properties have no longhand slot"),
		}
	}
}

const fn font_context(units: &UnitsContext) -> LengthContext {
	LengthContext {
		em:              units.font_size,
		percent_base:    units.font_size,
		viewport_width:  units.viewport.w,
		viewport_height: units.viewport.h,
	}
}

fn compute_font_size(
	selected: &mut Selected<'_, '_>,
	units: &mut UnitsContext,
	inherited: f32,
	initial: f32,
	root: bool,
) -> f32 {
	units.font_size = inherited;
	let value = selected.value(slot(P::FontSize).unwrap(), units);
	let size = match value.as_deref() {
		Some(Value::Length(l)) => l.resolve(&font_context(units)),
		Some(Value::Wide(CssWide::Initial) | Value::Keyword(K::Medium)) => initial,
		Some(Value::Keyword(K::XxSmall)) => initial * 0.6,
		Some(Value::Keyword(K::XSmall)) => initial * 0.75,
		Some(Value::Keyword(K::Small)) => initial * 0.889,
		Some(Value::Keyword(K::Large)) => initial * 1.2,
		Some(Value::Keyword(K::XLarge)) => initial * 1.5,
		Some(Value::Keyword(K::XxLarge)) => initial * 2.0,
		Some(Value::Keyword(K::XxxLarge)) => initial * 3.0,
		Some(Value::Keyword(K::Smaller)) => inherited / 1.2,
		Some(Value::Keyword(K::Larger)) => inherited * 1.2,
		_ => inherited,
	};
	let size = if size.is_finite() && size >= 0.0 {
		size
	} else {
		inherited
	};
	units.font_size = size;
	if inherited > 0.0 {
		units.x_height *= size / inherited;
	}
	if root {
		units.root_font_size = size;
	}
	size
}

fn valid(property: P, value: &Value) -> bool {
	fn nonnegative(length: &Length) -> bool {
		length.split().is_none_or(|(_, n)| n >= 0.0)
	}

	match (property, value) {
		(P::StrokeMiterlimit, Value::Number(n)) => *n >= 1.0,
		(P::Width | P::Height | P::Rx | P::Ry | P::StrokeWidth, Value::Length(l)) => nonnegative(l),
		(P::StrokeDasharray, Value::Dashes(list)) => list.iter().all(nonnegative),
		_ => true,
	}
}

fn compute_value<'a>(
	property: P,
	mut value: Cow<'a, Value>,
	parent: &ComputedStyle,
	units: &UnitsContext,
) -> Cow<'a, Value> {
	if property == P::FontWeight && matches!(value.as_ref(), Value::Keyword(K::Bolder | K::Lighter))
	{
		let Value::Number(weight) = *parent.get(P::FontWeight) else {
			unreachable!("font weights are computed numbers")
		};
		let weight = if matches!(value.as_ref(), Value::Keyword(K::Bolder)) {
			if weight < 350.0 {
				400.0
			} else if weight < 550.0 {
				700.0
			} else if weight < 900.0 {
				900.0
			} else {
				weight
			}
		} else if weight < 100.0 {
			weight
		} else if weight < 550.0 {
			100.0
		} else if weight < 750.0 {
			400.0
		} else {
			700.0
		};
		return Cow::Owned(Value::Number(weight));
	}
	// Computed lengths fix font and viewport units before inheritance;
	// percentages remain available to the evaluator with their property's
	// used-value basis.
	let needs_context = |l: &Length| !matches!(l, Length::Px(_) | Length::Percent(_));
	let normalize = match value.as_ref() {
		Value::Length(l) => needs_context(l),
		Value::Dashes(list) => list.iter().any(needs_context),
		Value::Position(p) => needs_context(&p.x) || needs_context(&p.y),
		_ => false,
	};
	if normalize {
		let cx = font_context(units);
		match value.to_mut() {
			Value::Length(l) => absolute_length(l, &cx),
			Value::Dashes(list) => list.iter_mut().for_each(|l| absolute_length(l, &cx)),
			Value::Position(p) => {
				absolute_length(&mut p.x, &cx);
				absolute_length(&mut p.y, &cx);
			},
			_ => unreachable!("only values with length components need normalization"),
		}
	}
	value
}

fn absolute_length(length: &mut Length, cx: &LengthContext) {
	match length {
		Length::Px(_) | Length::Percent(_) => {},
		Length::Calc(calc) => absolute_calc(calc, cx),
		_ => *length = Length::Px(length.resolve(cx)),
	}
}

fn absolute_calc(calc: &mut Calc, cx: &LengthContext) {
	match calc {
		Calc::Leaf(l) => absolute_length(l, cx),
		Calc::Sum(a, b) | Calc::Difference(a, b) | Calc::Product(a, b) | Calc::Quotient(a, b) => {
			absolute_calc(a, cx);
			absolute_calc(b, cx);
		},
		Calc::Min(items) | Calc::Max(items) => {
			for item in items {
				absolute_calc(item, cx);
			}
		},
		Calc::Number(_) => {},
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgb8;
	use stencil_css::parse_selectors;
	use stencil_math::Vec2;

	use super::*;

	const UNITS: UnitsContext = UnitsContext {
		viewport:       Size::new(200.0, 100.0),
		dpi:            96.0,
		font_size:      12.0,
		root_font_size: 12.0,
		x_height:       6.0,
	};

	fn find<'a, 'input>(doc: &'a Document<'input>, id: &str) -> Node<'a, 'input> {
		doc.descendants()
			.find(|n| n.attribute("id") == Some(id))
			.unwrap()
	}

	fn resolve(doc: &Document<'_>, index: &StyleIndex, id: &str) -> ComputedStyle {
		let mut units = UNITS;
		let mut style = ComputedStyle::root_defaults(&Options::default());
		let chain: Vec<_> = find(doc, id)
			.ancestors()
			.take_while(Node::is_element)
			.collect();
		for node in chain.into_iter().rev() {
			style = ComputedStyle::resolve(index, node, &style, &units);
			if node.parent_element().is_none() {
				units.root_font_size = style.font_size();
			}
			units.font_size = style.font_size();
			units.x_height = style.font_size() * 0.5;
		}
		style
	}

	fn solid(color: Rgb8) -> eval::PaintSpec<'static> {
		eval::PaintSpec::Color(eval::StyleColor::Concrete(color.into()))
	}

	#[test]
	fn selectors_match_combinators_and_structural_pseudo_classes() {
		let doc = Document::parse(
			r#"
			<svg id="svg"><g id="g" class="group main">
				<RECT id="a" class="first edge" data-role="AbC-x"/>
				<!-- textual siblings do not count for :nth-child -->
				<circle id="b"/><rect id="c"> </rect><line id="d"><path id="leaf"/></line>
			</g></svg>
		"#,
		)
		.unwrap();
		for (id, css, expected) in [
			("svg", "svg:root", true),
			("g", "g:only-child", true),
			("a", "svg > g.main rect.first.edge[data-role|=abc i]:first-child", true),
			("a", "[data-role]:not([data-role^=abc s]):empty", true),
			("a", "rect:first-of-type", true),
			("a", "rect:only-of-type", false),
			("b", "rect + :is(circle, path):only-of-type", true),
			("b", "g > :nth-last-child(2n+1)", true),
			("c", "rect.first ~ rect:nth-child(2 of rect):last-of-type", true),
			("c", ":empty", false),
			("d", "g > :last-child:has(> path)", true),
			("leaf", "svg .group :where(line) > path:only-child", true),
			("leaf", "g > path", false),
			("leaf", "path::before", false),
		] {
			let selectors = parse_selectors(css).unwrap();
			assert_eq!(matches_selector(find(&doc, id), &selectors[0]), expected, "{id} {css}");
		}
		let only = parse_selectors(":only-of-type").unwrap();
		assert_eq!(only[0].specificity, pack_specificity((0, 1, 0)));
	}

	#[test]
	fn author_tiers_and_important_properties_cascade_independently() {
		let doc = Document::parse(
			r##"
			<svg>
				<style type="text/plain">rect { fill: cyan !important; }</style>
				<style><![CDATA[
					#a { stroke-width: 7; stroke: orange !important; }
					rect { fill: blue; }
					.special { opacity: .5 !important; }
					#b { fill: yellow; }
				]]></style>
				<style type="TEXT/CSS">.special { fill: black; } #b { fill: purple; }</style>
				<rect id="a" class="special" fill="red" stroke="black" stroke-width="1"
					style="fill: lime; opacity: .8;"/>
				<rect id="b" class="special" fill="red" stroke-width="1" style="stroke: #f0f !important"/>
				<path id="presentation" fill="#123"/>
			</svg>
		"##,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, Some("rect { stroke-width: 2.5; stroke: green; }"));
		let a = resolve(&doc, &index, "a");
		assert_eq!(eval::paint(&a, P::Fill), solid(Rgb8::new(0, 255, 0)));
		assert_eq!(eval::paint(&a, P::Stroke), solid(Rgb8::new(255, 165, 0)));
		assert_eq!(eval::stroke_width(&a), 2.5);
		assert_eq!(eval::opacity(&a, P::Opacity), 0.5);
		let b = resolve(&doc, &index, "b");
		assert_eq!(eval::paint(&b, P::Fill), solid(Rgb8::new(128, 0, 128)));
		assert_eq!(eval::paint(&b, P::Stroke), solid(Rgb8::new(255, 0, 255)));
		assert_eq!(
			eval::paint(&resolve(&doc, &index, "presentation"), P::Fill),
			solid(Rgb8::new(17, 34, 51))
		);
	}

	#[test]
	fn custom_values_compute_before_inheritance_and_paint_uses_local_color() {
		let doc = Document::parse(
			r##"
			<svg color="#123456" fill="currentColor"
				style="--ink: #789; --inherited-ink: var(--ink); --a: var(--b); --b: var(--a); opacity: .4;">
				<style>.child {color: var(--inherited-ink); stroke: url(#missing) currentColor; }</style>
				<g id="child" class="child" style="--ink: magenta; stop-color: var(--a, currentColor);"/>
				<g id="invalid" style="fill: var(--missing);" fill="red" />
			</svg>
		"##,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		let child = resolve(&doc, &index, "child");
		let ink = Rgb8::new(119, 136, 153);
		let ink_color = eval::StyleColor::Concrete(ink.into());
		assert_eq!(child.current_color(), ink_color);
		assert_eq!(eval::paint(&child, P::Fill), solid(ink));
		assert_eq!(eval::paint(&child, P::Stroke), eval::PaintSpec::Url("missing", Some(ink_color)));
		assert_eq!(eval::stop_color(&child).0, ink_color);
		assert_eq!(eval::opacity(&child, P::Opacity), 1.0);
		assert!(!child.custom_props.contains_key("--a"));
		// A winning declaration with an invalid variable unsets the
		// property; it does not expose a lower presentation declaration.
		assert_eq!(
			eval::paint(&resolve(&doc, &index, "invalid"), P::Fill),
			solid(Rgb8::new(18, 52, 86))
		);
	}

	#[test]
	fn font_size_is_resolved_before_other_lengths_on_the_same_element() {
		let doc = Document::parse(
			r#"
			<svg font-size="20">
				<style>.relative { font-size: 150%; stroke-width: .5em; letter-spacing: .1em; }</style>
				<g class="relative" id="percent">
					<rect id="relative" font-size="2em" rx="2rem" ry="1ex" stroke-width="1em"/>
					<rect id="smaller" style="font-size: smaller; stroke-width: 1em"/>
					<rect id="medium" style="font-size: medium; stroke-width: 1em"/>
				</g>
			</svg>
		"#,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		let percent = resolve(&doc, &index, "percent");
		assert_eq!(percent.get(P::FontSize), &Value::Length(Length::Px(30.0)));
		assert_eq!(eval::stroke_width(&percent), 15.0);
		assert_eq!(eval::spacing(&percent, P::LetterSpacing), 3.0);
		let relative = resolve(&doc, &index, "relative");
		assert_eq!(relative.font_size(), 60.0);
		assert_eq!(eval::stroke_width(&relative), 60.0);
		assert_eq!(eval::radii(&relative), [Some(40.0), Some(30.0)]);
		assert!((eval::stroke_width(&resolve(&doc, &index, "smaller")) - 25.0).abs() < 0.0001);
		assert_eq!(eval::stroke_width(&resolve(&doc, &index, "medium")), 12.0);
	}

	#[test]
	fn css_transform_replaces_presentation_transform_and_applies_origin() {
		let doc = Document::parse(
			r#"
			<svg><style>#css { transform: scale(2); transform-origin: 50% 25%; }</style>
				<g id="css" transform="translate(40 30)"/>
				<g id="attribute" transform="rotate(90 1 2)"/>
				<g id="none" transform="scale(2)" style="transform: none"/>
			</svg>
		"#,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		let css = resolve(&doc, &index, "css");
		assert_eq!(eval::transform_origin(&css), Vec2::new(100.0, 25.0));
		let transform = |style: &ComputedStyle| eval::transform(style, style.attribute_transform());
		assert_eq!(transform(&css).unwrap().transform_point2(Vec2::ZERO), Vec2::new(-100.0, -25.0));
		let attribute = transform(&resolve(&doc, &index, "attribute")).unwrap();
		let point = attribute.transform_point2(Vec2::new(2.0, 2.0));
		assert!((point - Vec2::new(1.0, 3.0)).length() < 0.0001);
		assert!(transform(&resolve(&doc, &index, "none")).is_none());
	}
}
