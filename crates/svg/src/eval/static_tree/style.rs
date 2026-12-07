//! Selector matching and cascading computed CSS longhands for static SVG
//! documents.

use std::{
	array,
	borrow::Cow,
	cell::{OnceCell, RefCell},
	iter,
	mem::ManuallyDrop,
	ptr,
	rc::Rc,
	sync::Arc,
};

use smallvec::SmallVec;
use stencil_css::{
	AttrSelector, Calc, Combinator, Compound, CssWide, DeclValue, Declaration, FilterFn, FontFamily,
	GenericFamily, Keyword as K, Length, LengthContext, MediaEnv, MediaQuery, Position,
	Property as P, PseudoClass, Scheme, Selector, TransformFn, Value, contains_var, for_each_var,
	parse_inline, parse_stylesheet, resolve_unresolved, substitute_vars, svg::presentation_property,
};
use stencil_hash::HashMap;
use stencil_math::{Affine2, Size};

use crate::{
	Typesetter,
	eval::{self, Style, walk::style_units},
	options::{DEFAULT_FONT_SIZE, Options},
	tree::{ImageRendering, ShapeRendering, TextRendering},
	units::{FontLengthMetrics, UnitsContext, parse_presentation_value, parse_transform},
	xml::{Node, RootTag, SVG_NS, XML_NS},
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
	#[cfg(test)]
	fn new(document: &crate::xml::Document<'_>, style_sheet: Option<&str>) -> Self {
		let mut index = Self::default();
		let bare_svg = document.root_element().tag_name().namespace().is_none();
		for node in document.descendants().filter(|n| n.has_tag_name("style")) {
			index.add_element(node, bare_svg);
		}
		index.add_override(style_sheet);
		index
	}

	/// Adds the contents of a `<style>` element in document order.
	pub(super) fn add_element(&mut self, node: Node<'_, '_>, bare_svg: bool) {
		let namespace = node.tag_name().namespace();
		if !(namespace == Some(SVG_NS) || bare_svg && namespace.is_none())
			|| node.attribute("type").is_some_and(|s| {
				let s = s.trim();
				!s.is_empty() && !s.eq_ignore_ascii_case("text/css")
			}) {
			return;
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
			self.add_sheet(&text, 1);
		}
	}

	/// Adds the optional author stylesheet after the embedded stylesheets.
	pub(super) fn add_override(&mut self, sheet: Option<&str>) {
		if let Some(sheet) = sheet {
			self.add_sheet(sheet, 2);
		}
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
	P::FontOpticalSizing,
	P::WritingMode,
	P::LineHeight,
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
	P::FontVariant,
	P::TextDecorationLine,
	P::TextDecorationStyle,
	P::TextDecorationColor,
	P::TextAnchor,
	P::DominantBaseline,
	P::AlignmentBaseline,
	P::BaselineShift,
	P::Direction,
	P::UnicodeBidi,
];
const COUNT: usize = PROPERTIES.len();
const INHERITED: u128 = {
	let mut mask = 0;
	let mut i = 0;
	while i < COUNT {
		if PROPERTIES[i].builtin_inherited() {
			mask |= 1 << i;
		}
		i += 1;
	}
	mask
};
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
	// CSS Value uses Rc for list payloads, so these are shared across documents
	// on each parsing thread, not synchronized across threads.
	static INITIAL: Rc<[Value; COUNT]> = Rc::new(array::from_fn(|i| match PROPERTIES[i] {
		P::TransformOrigin => Value::Position(Position { x: Length::ZERO, y: Length::ZERO }),
		// With no authored override, decorations use the text paint.
		P::TextDecorationColor => Value::Keyword(K::None),
		property => property.initial().expect("an SVG longhand has an initial value"),
	}));
	static DEFAULTS: Rc<Defaults> = Rc::new(Defaults::new(&Options::default()));
	static ROOT_INHERITED: Rc<Store> = {
		let mut store = Store::default();
		store.push(
			slot(P::Color).unwrap(),
			StoredValue::Scalar(ManuallyDrop::new(Value::Keyword(K::CurrentColor))),
		);
		Rc::new(store)
	};
	static EMPTY_CUSTOM: Rc<HashMap<String, String>> = Rc::default();
}

impl Defaults {
	fn shared(options: &Options<'_>) -> Rc<Self> {
		DEFAULTS.with(|standard| {
			let Value::FontFamilies(families) = &standard.font_family else {
				unreachable!("default font is a family list")
			};
			if options.font_size == DEFAULT_FONT_SIZE
				&& matches!(
					families.as_ref(),
					[FontFamily::Named(name)] if *name == options.font_family
				)
				&& options.shape_rendering == ShapeRendering::GeometricPrecision
				&& options.text_rendering == TextRendering::OptimizeLegibility
				&& options.image_rendering == ImageRendering::OptimizeQuality
			{
				Rc::clone(standard)
			} else {
				Rc::new(Self::new(options))
			}
		})
	}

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
	// Style::get lends a Value even for these payloads, none of which own
	// memory. Do not run Value's destructor on them.
	Scalar(ManuallyDrop<Value>),
	Inline(Value),
	Shared(Rc<Value>),
	Rule(Rc<[Declaration]>, usize),
}

impl StoredValue {
	fn new(
		value: Cow<'_, Value>,
		source: Option<(&Rc<[Declaration]>, usize)>,
		inherited: bool,
	) -> Self {
		if matches!(
			value.as_ref(),
			Value::Keyword(_)
				| Value::Number(_)
				| Value::Color(_)
				| Value::Ident(_)
				| Value::Length(Length::Px(_) | Length::Percent(_))
		) {
			return Self::Scalar(ManuallyDrop::new(value.into_owned()));
		}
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
		if inherited {
			Self::Shared(Rc::new(value.into_owned()))
		} else {
			Self::Inline(value.into_owned())
		}
	}

	fn value(&self) -> &Value {
		match self {
			Self::Scalar(value) => value,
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

#[derive(Debug, Default)]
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

const FONT_METRIC_PROPERTIES: [P; 6] = [
	P::FontFamily,
	P::FontStyle,
	P::FontWeight,
	P::FontStretch,
	P::FontVariationSettings,
	P::FontOpticalSizing,
];

type FontMetricKey = [Value; FONT_METRIC_PROPERTIES.len()];

struct FontMetricsCache {
	typesetter: Arc<dyn Typesetter>,
	faces:      RefCell<Vec<(FontMetricKey, f32, FontLengthMetrics)>>,
}

impl FontMetricsCache {
	fn get(&self, style: &ComputedStyle) -> FontLengthMetrics {
		let key = FONT_METRIC_PROPERTIES.map(|property| style.get(property));
		let size = style.font_size();
		let mut faces = self.faces.borrow_mut();
		if let Some((_, _, metrics)) = faces.iter().find(|(cached, cached_size, metrics)| {
			(!metrics.uses_optical_size || *cached_size == size)
				&& key.iter().zip(cached).all(|(&a, b)| a == b)
		}) {
			return *metrics;
		}
		let mut font = eval::font(style);
		let Value::FontFamilies(fallback) = &style.defaults.font_family else {
			unreachable!("default font is a family list")
		};
		if !matches!(key[0], Value::FontFamilies(families) if families.contains(&fallback[0])) {
			let fallback = eval::style::font_family(&fallback[0]);
			if !font.families.contains(&fallback) {
				font.families.push(fallback);
			}
		}
		let metrics = self.typesetter.length_metrics(&font, size);
		faces.push((key.map(Value::clone), size, metrics));
		metrics
	}
}

/// SVG computed longhands; children share the inherited set until they change
/// it.
pub(super) struct ComputedStyle {
	inherited:              Rc<Store>,
	local:                  Store,
	defaults:               Rc<Defaults>,
	custom_props:           Rc<HashMap<String, String>>,
	viewport:               Size,
	media:                  Option<MediaEnv>,
	presentation_transform: Option<Affine2>,
	use_transform_origin:   bool,
	font_cache:             Option<Rc<FontMetricsCache>>,
	font_metrics:           OnceCell<FontLengthMetrics>,
}

impl Style for ComputedStyle {
	fn font_length_metrics(&self) -> FontLengthMetrics {
		self
			.font_cache
			.as_ref()
			.map_or_else(FontLengthMetrics::default, |cache| {
				*self.font_metrics.get_or_init(|| cache.get(self))
			})
	}

	fn get(&self, property: P) -> &Value {
		let i = slot(property).expect("an SVG style longhand");
		self
			.overrides(i)
			.map_or_else(|| self.defaults.get(property, i), StoredValue::value)
	}

	fn viewport(&self) -> Size {
		self.viewport
	}
}

impl ComputedStyle {
	fn overrides(&self, i: usize) -> Option<&StoredValue> {
		let store = if INHERITED & (1 << i) != 0 {
			&*self.inherited
		} else {
			&self.local
		};
		store.get(i)
	}

	/// Creates the style of the synthetic parent of the document element.
	pub(super) fn root_defaults(options: &Options<'_>) -> Self {
		Self {
			inherited:              ROOT_INHERITED.with(Rc::clone),
			local:                  Store::default(),
			defaults:               Defaults::shared(options),
			custom_props:           if options.properties.is_empty() {
				EMPTY_CUSTOM.with(Rc::clone)
			} else {
				Rc::new(options.properties.iter().cloned().collect())
			},
			viewport:               Size::default(),
			media:                  None,
			presentation_transform: None,
			use_transform_origin:   false,
			font_cache:             options.typesetter.as_ref().map(|typesetter| {
				Rc::new(FontMetricsCache {
					typesetter: Arc::clone(typesetter),
					faces:      RefCell::default(),
				})
			}),
			font_metrics:           OnceCell::new(),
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
		// Declared first: the cascade borrows the parsed declarations until it
		// drops.
		let inline;
		let mut cascade = Cascade::<false>::default();
		inline = cascade
			.presentation(node)
			.map_or_else(Vec::new, |text| parse_inline(text).0);
		index.for_each_match(node, &media, |order, rule| {
			cascade.declarations(
				Declarations::Rule(&rule.declarations),
				rule.tier,
				rule.selector.specificity,
				order,
			);
		});
		cascade.declarations(Declarations::Inline(&inline), 3, 0, 0);
		let custom_props = if cascade.custom.is_empty() {
			Rc::clone(&parent.custom_props)
		} else {
			Rc::new(compute_custom(&cascade.custom, &parent.custom_props))
		};
		let root_origin = node.has_tag_name("svg")
			&& node
				.parent_element()
				.is_none_or(|n| n.has_tag_name("foreignObject"));
		let origin_slot = slot(P::TransformOrigin).unwrap();
		let transform_slot = slot(P::Transform).unwrap();
		let changes_inheritance = cascade.active.0 & INHERITED != 0;
		let mut style = Self {
			inherited: if changes_inheritance {
				Rc::new(Store::default())
			} else {
				Rc::clone(&parent.inherited)
			},
			local: Store::default(),
			defaults: Rc::clone(&parent.defaults),
			custom_props,
			viewport: units.viewport,
			media: Some(media),
			presentation_transform: None,
			use_transform_origin: root_origin || cascade.get(origin_slot).is_some(),
			font_cache: parent.font_cache.clone(),
			font_metrics: OnceCell::new(),
		};
		if cascade.active.0 == 0 && !root_origin {
			return style;
		}

		let mut selected = Selected::new(&cascade, &style.custom_props, media.color_scheme);
		let initial = &parent.defaults;
		let root = node.parent_element().is_none();
		let mut parent_units = style_units(*units, parent);
		if root {
			parent_units.root_style = Some(parent);
		}
		let font_size = compute_font_size(&mut selected, &parent_units, initial_font_size(initial));
		let units = UnitsContext {
			font_size,
			root_font_size: if root {
				font_size
			} else {
				units.root_font_size
			},
			x_height: font_size * 0.5,
			..*units
		};
		let root_origin_value =
			Value::Position(Position { x: Length::Percent(50.0), y: Length::Percent(50.0) });
		let mut active = cascade.active;
		if changes_inheritance {
			active.0 |= parent.inherited.slots.0;
		}
		if root_origin {
			active.add(origin_slot);
		}
		let mut presentation_transform = None;
		for i in active {
			let property = PROPERTIES[i];
			let inherited_property = INHERITED & (1 << i) != 0;
			let units = UnitsContext {
				font_style: Some(&style),
				root_style: if root { Some(&style) } else { units.root_style },
				..units
			};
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
				Some(Value::Wide(CssWide::Unset)) | None => inherited_property,
				_ => false,
			};
			let stored = if inherit {
				parent.overrides(i).cloned()
			} else {
				let value = value.filter(|value| {
					!(matches!(value.as_ref(), Value::Wide(_))
						|| matches!(property, P::ShapeRendering | P::TextRendering | P::ImageRendering)
							&& matches!(value.as_ref(), Value::Keyword(K::Auto)))
				});
				let value = value.or_else(|| {
					(i == origin_slot && root_origin).then_some(Cow::Borrowed(&root_origin_value))
				});
				value.and_then(|value| {
					let value = compute_value(property, value, parent, &units);
					(value.as_ref() != initial.get(property, i))
						.then(|| StoredValue::new(value, selected.rule_source(i), inherited_property))
				})
			};
			if let Some(value) = stored {
				let values = if inherited_property {
					Rc::get_mut(&mut style.inherited).expect("a new inherited set")
				} else {
					&mut style.local
				};
				values.push(i, value);
			}
		}
		style.presentation_transform = presentation_transform;
		style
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
	Presentation(&'a str, Option<P>),
	Keyword(K),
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
	mut units: UnitsContext<'static>,
) -> ([Option<f32>; 2], UnitsContext<'static>) {
	// Declared first: the cascade borrows the parsed declarations until it
	// drops.
	let declarations;
	let mut cascade = Cascade::<true>::default();
	let mut inline = None;
	for attr in root.attributes() {
		if attr.namespace().is_none() {
			let property = match attr.name() {
				"width" => P::Width,
				"height" => P::Height,
				"font-size" => P::FontSize,
				"writing-mode" => P::WritingMode,
				"style" => {
					inline = Some(attr.value());
					continue;
				},
				_ => continue,
			};
			cascade.set(property, PRESENTATION, Input::Presentation(attr.value(), None));
		}
	}
	declarations = inline.map_or_else(Vec::new, |text| parse_inline(text).0);
	cascade.declarations(Declarations::Inline(&declarations), 3, 0, 0);
	let custom = compute_custom(&cascade.custom, &HashMap::default());
	let mut selected = Selected::new(&cascade, &custom, MediaEnv::default().color_scheme);
	let size = compute_font_size(&mut selected, &units, DEFAULT_FONT_SIZE);
	units.font_size = size;
	units.root_font_size = size;
	units.x_height = size * 0.5;
	let auto = Value::Keyword(K::Auto);
	let normal = Value::Keyword(K::Normal);
	let style = RootSizing {
		width:        Cow::Borrowed(&auto),
		height:       Cow::Borrowed(&auto),
		font_size:    Value::Length(Length::Px(size)),
		writing_mode: selected
			.value(slot(P::WritingMode).unwrap(), &units)
			.unwrap_or(Cow::Borrowed(&normal)),
		line_height:  selected
			.value(slot(P::LineHeight).unwrap(), &units)
			.unwrap_or(Cow::Borrowed(&normal)),
		viewport:     units.viewport,
	};
	let sizing_units = UnitsContext { font_style: Some(&style), root_style: Some(&style), ..units };
	let width = selected
		.value(slot(P::Width).unwrap(), &sizing_units)
		.unwrap_or(Cow::Borrowed(&auto));
	let height = selected
		.value(slot(P::Height).unwrap(), &sizing_units)
		.unwrap_or(Cow::Borrowed(&auto));
	let style = RootSizing { width, height, ..style };
	(eval::dimensions(&style), units)
}

struct RootSizing<'a> {
	width:        Cow<'a, Value>,
	height:       Cow<'a, Value>,
	font_size:    Value,
	writing_mode: Cow<'a, Value>,
	line_height:  Cow<'a, Value>,
	viewport:     Size,
}

impl Style for RootSizing<'_> {
	fn get(&self, property: P) -> &Value {
		match property {
			P::Width => &self.width,
			P::Height => &self.height,
			P::FontSize => &self.font_size,
			P::WritingMode => &self.writing_mode,
			P::LineHeight => &self.line_height,
			_ => unreachable!("the intrinsic size reader only accesses sizing longhands"),
		}
	}

	fn viewport(&self) -> Size {
		self.viewport
	}
}

struct Cascade<'a, const SIZING_ONLY: bool> {
	winners: SmallVec<[Ranked<Input<'a>>; 6]>,
	indices: [u8; COUNT],
	active:  Slots,
	custom:  HashMap<&'a str, Ranked<&'a str>>,
}

impl<const SIZING_ONLY: bool> Default for Cascade<'_, SIZING_ONLY> {
	fn default() -> Self {
		Self {
			winners: SmallVec::new(),
			indices: [u8::MAX; COUNT],
			active:  Slots::default(),
			custom:  HashMap::default(),
		}
	}
}

impl<'a, const SIZING_ONLY: bool> Cascade<'a, SIZING_ONLY> {
	fn get(&self, i: usize) -> Option<Ranked<Input<'a>>> {
		self.winners.get(usize::from(self.indices[i])).copied()
	}

	fn set(&mut self, property: P, rank: Rank, value: Input<'a>) {
		if SIZING_ONLY
			&& !matches!(property, P::Width | P::Height | P::FontSize | P::WritingMode | P::LineHeight)
		{
			return;
		}
		if let Some(i) = slot(property) {
			if let Some(winner) = self.winners.get_mut(usize::from(self.indices[i])) {
				if rank >= winner.rank {
					*winner = Ranked { rank, value };
				}
			} else {
				self.indices[i] = self.winners.len() as u8;
				self.winners.push(Ranked { rank, value });
				self.active.add(i);
			}
		}
	}

	fn presentation(&mut self, node: Node<'a, '_>) -> Option<&'a str> {
		let tag = node.tag_name();
		if tag.namespace().is_none_or(|ns| ns == SVG_NS)
			&& (matches!(tag.name(), "marker" | "symbol" | "pattern" | "image")
				|| (tag.name() == "svg" && node.parent_element().is_some()))
		{
			// SVG's UA stylesheet is lower priority than presentation attributes.
			self.set(P::OverflowX, PRESENTATION, Input::Keyword(K::Hidden));
			self.set(P::OverflowY, PRESENTATION, Input::Keyword(K::Hidden));
		}
		let mut inline = None;
		for (i, attr) in node.attributes().enumerate() {
			match attr.namespace() {
				None => {},
				Some(XML_NS) if attr.name() == "space" => {
					let hint = match eval::xml_space(attr.value()) {
						Some("normal") => K::Normal,
						Some("pre") => K::Pre,
						_ => continue,
					};
					self.set(P::WhiteSpace, PRESENTATION, Input::Keyword(hint));
					continue;
				},
				Some(_) => continue,
			}
			let name = attr.name();
			let rank = Rank { declaration: i + 1, ..PRESENTATION };
			match name {
				"style" => inline = Some(attr.value()),
				// Unlike the CSS property, line-height is not a presentation
				// attribute.
				"line-height" => {},
				"marker" | "overflow" => {
					let shorthand = if name == "marker" {
						P::Marker
					} else {
						P::Overflow
					};
					let input = Input::Presentation(attr.value(), Some(shorthand));
					for &property in shorthand.longhands() {
						self.set(property, rank, input);
					}
				},
				_ => {
					if let Some(property) = presentation_property(name) {
						self.set(property, rank, Input::Presentation(attr.value(), None));
					}
				},
			}
		}
		inline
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
	winners:   &'cx [Ranked<Input<'a>>],
	indices:   &'cx [u8; COUNT],
	custom:    &'cx HashMap<String, String>,
	scheme:    Scheme,
	expanded:  Vec<(&'a Declaration, Vec<(P, Value)>)>,
	shorthand: SmallVec<[(P, Option<Value>); 2]>,
}

enum SelectedTransform<'a> {
	Attribute(Affine2),
	Css(Option<Cow<'a, Value>>),
}

impl<'a, 'cx> Selected<'a, 'cx> {
	fn new<const SIZING_ONLY: bool>(
		cascade: &'cx Cascade<'a, SIZING_ONLY>,
		custom: &'cx HashMap<String, String>,
		scheme: Scheme,
	) -> Self {
		Self {
			winners: &cascade.winners,
			indices: &cascade.indices,
			custom,
			scheme,
			expanded: Vec::new(),
			shorthand: SmallVec::new(),
		}
	}

	fn input(&self, i: usize) -> Option<Input<'a>> {
		self
			.winners
			.get(usize::from(self.indices[i]))
			.map(|winner| winner.value)
	}

	fn parse_attribute(&self, text: &'a str, property: P, units: &UnitsContext) -> Option<Value> {
		let Some(text) = self.presentation(text) else {
			return Some(Value::Wide(CssWide::Unset));
		};
		parse_presentation_value(property, &text, units)
	}

	fn presentation(&self, text: &'a str) -> Option<Cow<'a, str>> {
		if contains_var(text) {
			substitute_vars(text, &|name| self.custom.get(name).map(String::as_str)).map(Cow::Owned)
		} else {
			Some(Cow::Borrowed(text))
		}
	}

	fn value(&mut self, i: usize, units: &UnitsContext) -> Option<Cow<'a, Value>> {
		match self.input(i)? {
			Input::Presentation(text, None) => self
				.parse_attribute(text, PROPERTIES[i], units)
				.map(Cow::Owned),
			Input::Presentation(text, Some(shorthand)) => {
				// Each expanded longhand uses the same SVG attribute grammar.
				if let Some((_, value)) = self.shorthand.iter().find(|(p, _)| *p == shorthand) {
					return value.clone().map(Cow::Owned);
				}
				let value = self.parse_attribute(text, PROPERTIES[i], units);
				self.shorthand.push((shorthand, value.clone()));
				value.map(Cow::Owned)
			},
			Input::Keyword(keyword) => Some(Cow::Owned(Value::Keyword(keyword))),
			Input::Inline(decl) => Some(self.declaration(i, decl)),
			Input::Rule(decls, index) => Some(self.declaration(i, &decls[index])),
		}
	}

	fn rule_source(&self, i: usize) -> Option<(&'a Rc<[Declaration]>, usize)> {
		match self.input(i)? {
			Input::Rule(declarations, index) => Some((declarations, index)),
			_ => None,
		}
	}

	fn transform(&mut self, i: usize, units: &UnitsContext) -> SelectedTransform<'a> {
		if let Some(Input::Presentation(text, _)) = self.input(i) {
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
	units: &UnitsContext<'_>,
	initial: f32,
) -> f32 {
	let inherited = units.font_size;
	let value = selected.value(slot(P::FontSize).unwrap(), units);
	let size = match value.as_deref() {
		Some(Value::Length(l @ Length::Calc(_))) if has_ch(l) => {
			let mut l = l.clone();
			resolve_ch(&mut l, units);
			l.resolve(&font_context(units))
		},
		Some(Value::Length(Length::Ch(n))) => *n * units.ch(),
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
	if size.is_finite() && size >= 0.0 {
		size
	} else {
		inherited
	}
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
	if property == P::LineHeight
		&& let Value::Length(l) = value.as_ref()
		&& !matches!(l, Length::Px(_))
	{
		let mut l = l.clone();
		absolute_length(&mut l, units);
		return Cow::Owned(Value::Length(Length::Px(l.resolve(&font_context(units)))));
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
		match value.to_mut() {
			Value::Length(l) => absolute_length(l, units),
			Value::Dashes(list) => list.iter_mut().for_each(|l| absolute_length(l, units)),
			Value::Position(p) => {
				absolute_length(&mut p.x, units);
				absolute_length(&mut p.y, units);
			},
			_ => unreachable!("only values with length components need normalization"),
		}
	} else if has_component_ch(&value) {
		let mut resolve = |l: &mut Length| resolve_ch(l, units);
		match value.to_mut() {
			Value::Transforms(list) => list.iter_mut().for_each(|t| transform_ch(t, &mut resolve)),
			Value::Filters(list) => {
				for filter in list {
					match filter {
						FilterFn::Blur(l) => resolve(l),
						FilterFn::DropShadow(shadow) => {
							resolve(&mut shadow.x);
							resolve(&mut shadow.y);
							resolve(&mut shadow.blur);
						},
						_ => {},
					}
				}
			},
			Value::ClipInset(inset) => {
				resolve(&mut inset.top);
				resolve(&mut inset.right);
				resolve(&mut inset.bottom);
				resolve(&mut inset.left);
				for (x, y) in &mut inset.radii {
					resolve(x);
					resolve(y);
				}
			},
			_ => unreachable!("only values with ch components need normalization"),
		}
	}
	value
}

fn has_ch(length: &Length) -> bool {
	fn calc_has_ch(calc: &Calc) -> bool {
		match calc {
			Calc::Leaf(l) => has_ch(l),
			Calc::Sum(a, b) | Calc::Difference(a, b) | Calc::Product(a, b) | Calc::Quotient(a, b) => {
				calc_has_ch(a) || calc_has_ch(b)
			},
			Calc::Min(items) | Calc::Max(items) => items.iter().any(calc_has_ch),
			Calc::Number(_) => false,
		}
	}
	match length {
		Length::Ch(_) => true,
		Length::Calc(calc) => calc_has_ch(calc),
		_ => false,
	}
}

fn has_component_ch(value: &Value) -> bool {
	fn transform_has_ch(transform: &TransformFn) -> bool {
		match transform {
			TransformFn::Translate(x, y, z) => has_ch(x) || has_ch(y) || has_ch(z),
			TransformFn::Perspective(Some(l)) => has_ch(l),
			TransformFn::Interpolated { from, to, .. } => from.iter().chain(to).any(transform_has_ch),
			_ => false,
		}
	}
	match value {
		Value::Transforms(list) => list.iter().any(transform_has_ch),
		Value::Filters(list) => list.iter().any(|filter| match filter {
			FilterFn::Blur(l) => has_ch(l),
			FilterFn::DropShadow(shadow) => {
				has_ch(&shadow.x) || has_ch(&shadow.y) || has_ch(&shadow.blur)
			},
			_ => false,
		}),
		Value::ClipInset(inset) => {
			[&inset.top, &inset.right, &inset.bottom, &inset.left]
				.into_iter()
				.any(has_ch)
				|| inset.radii.iter().any(|(x, y)| has_ch(x) || has_ch(y))
		},
		_ => false,
	}
}

fn transform_ch(transform: &mut TransformFn, resolve: &mut impl FnMut(&mut Length)) {
	match transform {
		TransformFn::Translate(x, y, z) => {
			resolve(x);
			resolve(y);
			resolve(z);
		},
		TransformFn::Perspective(Some(l)) => resolve(l),
		TransformFn::Interpolated { from, to, .. } => {
			from
				.iter_mut()
				.chain(to)
				.for_each(|f| transform_ch(f, resolve));
		},
		_ => {},
	}
}

fn resolve_ch(length: &mut Length, units: &UnitsContext<'_>) {
	match length {
		Length::Ch(n) => *length = Length::Px(*n * units.ch()),
		Length::Calc(calc) => map_calc(calc, &mut |l| resolve_ch(l, units)),
		_ => {},
	}
}

fn absolute_length(length: &mut Length, units: &UnitsContext<'_>) {
	match length {
		Length::Px(_) | Length::Percent(_) => {},
		Length::Calc(calc) => map_calc(calc, &mut |l| absolute_length(l, units)),
		Length::Ch(n) => *length = Length::Px(*n * units.ch()),
		_ => *length = Length::Px(length.resolve(&font_context(units))),
	}
}

fn map_calc(calc: &mut Calc, resolve: &mut impl FnMut(&mut Length)) {
	match calc {
		Calc::Leaf(l) => resolve(l),
		Calc::Sum(a, b) | Calc::Difference(a, b) | Calc::Product(a, b) | Calc::Quotient(a, b) => {
			map_calc(a, resolve);
			map_calc(b, resolve);
		},
		Calc::Min(items) | Calc::Max(items) => {
			for item in items {
				map_calc(item, resolve);
			}
		},
		Calc::Number(_) => {},
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgb8;
	use stencil_css::{pack_specificity, parse_selectors};
	use stencil_math::Vec2;

	use super::*;
	use crate::xml::Document;

	const UNITS: UnitsContext<'static> = UnitsContext {
		viewport:       Size::new(200.0, 100.0),
		dpi:            96.0,
		font_size:      12.0,
		root_font_size: 12.0,
		x_height:       6.0,
		font_style:     None,
		root_style:     None,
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
	fn presentation_winners_and_nested_variables_keep_author_precedence() {
		let doc = Document::parse(
			r#"
			<svg style="--extent: 3px">
				<style>rect { fill: blue; stroke: green !important }</style>
				<rect id="mixed" fill="red" stroke="red" stroke-width="calc(2 * VaR(--extent))"
					style="fill: lime; stroke: black"/>
				<rect id="sheet" fill="red" stroke="red" style="stroke: black !important"/>
			</svg>
		"#,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		let mixed = resolve(&doc, &index, "mixed");
		assert_eq!(eval::paint(&mixed, P::Fill), solid(Rgb8::new(0, 255, 0)));
		assert_eq!(eval::paint(&mixed, P::Stroke), solid(Rgb8::new(0, 128, 0)));
		assert_eq!(eval::stroke_width(&mixed), 6.0);
		let sheet = resolve(&doc, &index, "sheet");
		assert_eq!(eval::paint(&sheet, P::Fill), solid(Rgb8::new(0, 0, 255)));
		assert_eq!(eval::paint(&sheet, P::Stroke), solid(Rgb8::new(0, 0, 0)));
	}

	#[test]
	fn declaration_free_elements_inherit_only_inherited_longhands() {
		let doc = Document::parse(
			r#"
			<svg fill="red" opacity=".25">
				<g id="pass" fill-rulx="evenodd">
					<path id="leaf" opacity="inherit" />
				</g>
			</svg>
		"#,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		let pass = resolve(&doc, &index, "pass");
		assert_eq!(eval::paint(&pass, P::Fill), solid(Rgb8::new(255, 0, 0)));
		assert_eq!(eval::opacity(&pass, P::Opacity), 1.0);
		assert_eq!(pass.get(P::FillRule), &Value::Keyword(K::Nonzero));
		let leaf = resolve(&doc, &index, "leaf");
		assert_eq!(eval::paint(&leaf, P::Fill), solid(Rgb8::new(255, 0, 0)));
		assert_eq!(eval::opacity(&leaf, P::Opacity), 1.0);
	}

	#[test]
	fn css_wide_presentation_values_inherit_or_reset_according_to_the_longhand() {
		let doc = Document::parse(
			r#"
			<svg fill="red" opacity=".25">
				<path id="inherit" fill="InHeRiT" opacity="inherit"/>
				<path id="initial" fill="initial" opacity="initial"/>
				<path id="unset" fill="unset" opacity="unset"/>
			</svg>
		"#,
		)
		.unwrap();
		let index = StyleIndex::new(&doc, None);
		for (id, fill, opacity) in [
			("inherit", Rgb8::new(255, 0, 0), 0.25),
			("initial", Rgb8::new(0, 0, 0), 1.0),
			("unset", Rgb8::new(255, 0, 0), 1.0),
		] {
			let style = resolve(&doc, &index, id);
			assert_eq!(eval::paint(&style, P::Fill), solid(fill));
			assert_eq!(eval::opacity(&style, P::Opacity), opacity);
		}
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
