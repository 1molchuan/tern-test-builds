//! The CSS cascade: stylesheets, selector matching, `var()` substitution,
//! inheritance and computed values.
//!
//! Output per element is a [`ComputedStyle`] in [`NodeStyle::computed`]: the
//! cascaded base style with the animation overlay ([`crate::anim`]) applied.
//! Every later stage reads only `computed`.
//!
//! Computed-value conventions (all readers rely on them):
//! - `var()` is substituted and shorthands are expanded;
//! - `inherit` / `initial` / `unset` are resolved;
//! - `em`, `vw` and `vh` lengths (also inside `calc()`) are converted to px, so
//!   inherited lengths such as `letter-spacing` inherit absolute values;
//!   percentages stay percentages and resolve at used time via
//!   [`ComputedStyle::px`] (`line-height` percentages become px; unitless
//!   `line-height` stays a number);
//! - `currentcolor` stays a keyword and resolves through
//!   [`ComputedStyle::color`] (`color: currentcolor` itself computes to the
//!   parent's color);
//! - `font-weight` is a number (`bolder`/`lighter` resolved);
//! - border and outline widths are 0 when their style is `none`/`hidden`;
//! - `display` is blockified for the root, flex/grid items and absolutely or
//!   fixed positioned boxes (`inline`/`inline-block` → `block`, `inline-flex` →
//!   `flex`, `inline-grid` → `grid`).
//!
//! Generated content: `::before`, `::after` and `::marker` boxes are real
//! child nodes ([`crate::Node::pseudo`]) whose computed style is the
//! pseudo-element's style (inheriting from the host) and whose single text
//! child holds the generated text. Text nodes share their parent's computed
//! style `Rc` (refreshed whenever the parent's computed style changes).

mod cascade;
mod matching;
mod sheet;
#[cfg(test)]
mod tests;

use std::{
	hash::{Hash, Hasher},
	rc::Rc,
};

use rustc_hash::{FxHashMap, FxHasher};
use smallvec::SmallVec;
use stencil_color::Rgba;

use self::{
	cascade::{CascadeInput, cascade},
	matching::{AncestorDeps, Bloom, element_bounds},
	sheet::{Matched, RuleIndex},
};
use crate::{
	Atom, AttrValue, Dirty, Document, ElementState, Node, NodeId, NodeKind, Tag, anim,
	css::{
		self, ContentItem, DeclValue, FontFamily, GenericFamily, Invalidation, Keyword, Length,
		LengthContext, Property, PseudoElement, Value,
	},
	text,
};

/// Per-element cascade output.
#[derive(Clone, Debug)]
pub struct NodeStyle {
	/// Effective style: base plus animation overlay. What layout and paint read.
	pub computed:       Rc<ComputedStyle>,
	/// Cascade result before animations.
	pub base:           Rc<ComputedStyle>,
	/// `::before` style when it generates a box (`content` is not `none`).
	pub before:         Option<Rc<ComputedStyle>>,
	/// `::after` style when it generates a box.
	pub after:          Option<Rc<ComputedStyle>>,
	/// `::placeholder` style (inputs).
	pub placeholder:    Option<Rc<ComputedStyle>>,
	/// `::marker` style (list items with a marker).
	pub marker:         Option<Rc<ComputedStyle>>,
	/// `::selection` style. Only its `color` and `background-color` are
	/// meaningful; `color` is the `currentcolor` keyword when the rules do not
	/// set it (keep the text's own color).
	pub selection:      Option<Rc<ComputedStyle>>,
	/// Whether `::-webkit-scrollbar { display: none }` applies.
	pub hide_scrollbar: bool,
	/// The most expensive kind of change of the last restyle that touched
	/// `computed`. `Composite` means only transform/opacity/filter-like values
	/// changed: paint must update the display list but may keep layer rasters.
	pub last_change:    Invalidation,
	/// Matching cache.
	cache:              NodeCache,
}

impl Default for NodeStyle {
	fn default() -> Self {
		let initial = initial_style();
		Self {
			computed:       Rc::clone(&initial),
			base:           initial,
			before:         None,
			after:          None,
			placeholder:    None,
			marker:         None,
			selection:      None,
			hide_scrollbar: false,
			last_change:    Invalidation::None,
			cache:          NodeCache::default(),
		}
	}
}

/// What the last selector match of an element saw.
#[derive(Clone, Debug, Default)]
struct NodeCache {
	/// The element has been styled at least once.
	styled:     bool,
	/// Matched rules (element and pseudo-elements), ascending priority.
	matched:    Vec<Matched>,
	/// Inputs of the last match.
	sig:        MatchSig,
	/// Inline declarations were present at the last cascade.
	had_inline: bool,
	/// First and last element children at the last restyle (`:first-child` /
	/// `:last-child` invalidation).
	edges:      (Option<NodeId>, Option<NodeId>),
	/// Hash of the element children and their selector features at the last
	/// restyle (`:nth-*` / `:*-of-type` invalidation).
	siblings:   u64,
}

/// The selector-relevant features of an element at its last match.
#[derive(Clone, Debug, Default, PartialEq)]
struct MatchSig {
	/// Parent node (a move re-matches the subtree).
	parent:  Option<NodeId>,
	/// Classes.
	classes: SmallVec<[Atom; 4]>,
	/// Present attributes with a hash of their value.
	attrs:   SmallVec<[(Atom, u64); 2]>,
	/// Interaction state.
	state:   ElementState,
}

impl MatchSig {
	/// Captures a node's features.
	fn capture(node: &Node) -> Self {
		Self {
			parent:  node.parent,
			classes: node.classes.clone(),
			attrs:   node
				.attrs
				.iter()
				.filter_map(|(name, value)| {
					let text = value.text()?;
					let mut hasher = FxHasher::default();
					text.hash(&mut hasher);
					Some((*name, hasher.finish()))
				})
				.collect(),
			state:   node.state,
		}
	}

	/// Whether the change from `old` to `self` touches a feature that
	/// selectors test on ancestors.
	fn affects_descendants(&self, old: &Self, deps: &AncestorDeps) -> bool {
		let class_changed =
			|a: &[Atom], b: &[Atom]| a.iter().any(|c| !b.contains(c) && deps.classes.contains(c));
		if class_changed(self.classes.as_slice(), old.classes.as_slice())
			|| class_changed(old.classes.as_slice(), self.classes.as_slice())
		{
			return true;
		}
		let attr_changed = |a: &[(Atom, u64)], b: &[(Atom, u64)]| {
			a.iter()
				.any(|entry| !b.contains(entry) && deps.attrs.contains(&entry.0))
		};
		if attr_changed(self.attrs.as_slice(), old.attrs.as_slice())
			|| attr_changed(old.attrs.as_slice(), self.attrs.as_slice())
		{
			return true;
		}
		[
			ElementState::HOVER,
			ElementState::ACTIVE,
			ElementState::FOCUS,
			ElementState::FOCUS_VISIBLE,
			ElementState::FOCUS_WITHIN,
		]
		.into_iter()
		.any(|f| deps.states.contains(f) && self.state.contains(f) != old.state.contains(f))
	}
}

/// Custom properties in scope for an element (`--name` → raw token text),
/// inherited by sharing.
pub type Vars = FxHashMap<Rc<str>, Rc<str>>;

/// Computed values of every longhand for one element or pseudo-element.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
	values:       Box<[Value]>,
	/// Custom properties in scope.
	pub vars:     Rc<Vars>,
	/// Viewport size the values were computed against (for used-value `vw`/`vh`
	/// in calc).
	pub viewport: [f32; 2],
}

impl Default for ComputedStyle {
	fn default() -> Self {
		Self::initial()
	}
}

thread_local! {
	/// Every longhand at its initial value, parsed once per thread.
	static INITIAL: Rc<ComputedStyle> = Rc::new(ComputedStyle {
		values: Property::LONGHANDS
			.iter()
			.map(|p| p.initial().unwrap_or(Value::Keyword(Keyword::Auto)))
			.collect(),
		vars: Rc::default(),
		viewport: [0.0, 0.0],
	});
}

/// The shared initial style.
fn initial_style() -> Rc<ComputedStyle> {
	INITIAL.with(Rc::clone)
}

impl ComputedStyle {
	/// Every longhand at its initial value.
	pub fn initial() -> Self {
		(*initial_style()).clone()
	}

	/// The computed value of longhand `p`. Panics on shorthands and `Custom`.
	pub fn get(&self, p: Property) -> &Value {
		&self.values[p as usize]
	}

	/// Replaces the computed value of longhand `p`.
	pub fn set(&mut self, p: Property, value: Value) {
		self.values[p as usize] = value;
	}

	/// Iterates `(property, value)` over every longhand.
	pub fn iter(&self) -> impl Iterator<Item = (Property, &Value)> {
		Property::LONGHANDS.iter().copied().zip(self.values.iter())
	}

	/// The value as a keyword, if it is one.
	pub fn keyword(&self, p: Property) -> Option<Keyword> {
		match self.get(p) {
			Value::Keyword(k) => Some(*k),
			_ => None,
		}
	}

	/// Whether the value is keyword `k`.
	pub fn is(&self, p: Property, k: Keyword) -> bool {
		self.keyword(p) == Some(k)
	}

	/// The value as a length, if it is one.
	pub fn length(&self, p: Property) -> Option<&Length> {
		match self.get(p) {
			Value::Length(l) => Some(l),
			_ => None,
		}
	}

	/// Resolves a length value to px with `percent_base` for percentages. `None`
	/// for keywords such as `auto` / `none` / `normal`. Numbers resolve as px
	/// (SVG-style unitless lengths).
	pub fn px_opt(&self, p: Property, percent_base: f32) -> Option<f32> {
		match self.get(p) {
			Value::Length(l) => Some(l.resolve(&self.length_context(percent_base))),
			Value::Number(n) => Some(*n),
			_ => None,
		}
	}

	/// [`Self::px_opt`] with `auto`-like keywords as 0.
	pub fn px(&self, p: Property, percent_base: f32) -> f32 {
		self.px_opt(p, percent_base).unwrap_or(0.0)
	}

	/// The value as a number, if it is one (`opacity`, `flex-grow`,
	/// `line-height: 1.5`).
	pub fn number(&self, p: Property) -> Option<f32> {
		match self.get(p) {
			Value::Number(n) => Some(*n),
			Value::Integer(i) => Some(*i as f32),
			Value::Percentage(pc) => Some(pc / 100.0),
			_ => None,
		}
	}

	/// A color property with `currentcolor` resolved against `color`. Non-colors
	/// give transparent.
	pub fn color(&self, p: Property) -> Rgba {
		match self.get(p) {
			Value::Color(c) => *c,
			Value::Keyword(Keyword::CurrentColor) if p != Property::Color => {
				self.color(Property::Color)
			},
			_ => Rgba::new(0.0, 0.0, 0.0, 0.0),
		}
	}

	/// The computed font size in px.
	pub fn font_size(&self) -> f32 {
		self.px_opt(Property::FontSize, 16.0).unwrap_or(16.0)
	}

	/// Length context for used-value resolution with `percent_base` for
	/// percentages.
	pub fn length_context(&self, percent_base: f32) -> LengthContext {
		let em = match self.get(Property::FontSize) {
			Value::Length(Length::Px(px)) => *px,
			_ => 16.0,
		};
		LengthContext {
			em,
			percent_base,
			viewport_width: self.viewport[0],
			viewport_height: self.viewport[1],
		}
	}

	/// Resolves a custom property's raw text (`--accent-rgb` → `"61,111,255"`).
	pub fn var(&self, name: &str) -> Option<&str> {
		self.vars.get(name).map(|v| &**v)
	}
}

/// Cache key of `::selection` styles: the matched rules and the custom
/// properties in scope.
type SelectionKey = (SmallVec<[usize; 2]>, usize);

/// Stylesheets, rule index and document-wide cascade state.
pub struct Styles {
	/// Something needs restyling (set by [`Document::mark_style`] and friends).
	pub dirty:        bool,
	/// Rules by subject feature.
	index:            RuleIndex,
	/// `@keyframes` by name (later definitions win).
	keyframes:        FxHashMap<String, css::Keyframes>,
	/// Features tested on ancestors.
	deps:             AncestorDeps,
	/// Longhands some rule sets to `inherit` explicitly.
	explicit_inherit: Box<[bool]>,
	/// Some selector uses `:first-child` / `:last-child`.
	uses_position:    bool,
	/// Some selector uses `:nth-*` / `:*-of-type`.
	uses_siblings:    bool,
	/// Sheets registered so far (UA included).
	sheet_count:      u32,
	/// The next restyle re-matches and recomputes everything.
	full:             bool,
	/// Every longhand at its initial value.
	initial:          Rc<ComputedStyle>,
	/// Ancestor bloom filter, kept to reuse its allocation.
	bloom:            Bloom,
	/// Shared `::selection` styles (with the vars they were computed from).
	selection_cache:  FxHashMap<SelectionKey, (Rc<Vars>, Rc<ComputedStyle>)>,
}

impl Default for Styles {
	fn default() -> Self {
		let mut styles = Self {
			dirty:            true,
			index:            RuleIndex::default(),
			keyframes:        FxHashMap::default(),
			deps:             AncestorDeps::default(),
			explicit_inherit: vec![false; Property::LONGHANDS.len()].into_boxed_slice(),
			uses_position:    false,
			uses_siblings:    false,
			sheet_count:      0,
			full:             true,
			initial:          initial_style(),
			bloom:            Bloom::default(),
			selection_cache:  FxHashMap::default(),
		};
		sheet::load_user_agent(&mut styles);
		styles
	}
}

impl Styles {
	/// The `@keyframes` block named `name` (the last registered one wins).
	pub fn keyframes(&self, name: &str) -> Option<&css::Keyframes> {
		self.keyframes.get(name)
	}

	/// Schedules a full re-match and recompute.
	fn invalidate_all(&mut self) {
		self.full = true;
		self.dirty = true;
		self.selection_cache.clear();
	}
}

/// How a node is reached during a restyle walk.
#[derive(Clone, Copy, Default)]
struct Pass {
	/// Everything is recomputed (sheets or environment changed).
	full:           bool,
	/// Selectors must be re-evaluated (an ancestor's tested features changed).
	rematch:        bool,
	/// The parent's inheritance-relevant values changed.
	recascade:      bool,
	/// The parent's computed style `Rc` changed (text nodes re-share it).
	parent_changed: bool,
}

/// What a restyle of one node changed.
#[derive(Clone, Copy, Default)]
struct Change {
	/// `computed` was replaced.
	changed: bool,
	/// Children must recompute inherited values.
	inherit: bool,
}

/// Re-runs the cascade for dirty nodes, starts transitions for changed values
/// and applies the animation overlay; marks layout/paint dirty according to
/// what changed.
pub(crate) fn restyle(doc: &mut Document) {
	doc.styles.dirty = false;
	let full = std::mem::take(&mut doc.styles.full);
	let mut bloom = std::mem::take(&mut doc.styles.bloom);
	bloom.ensure();
	let root = doc.root();
	let pass = Pass { full, rematch: full, recascade: full, parent_changed: full };
	visit(doc, root, pass, &mut bloom);
	doc.styles.bloom = bloom;
	// Generated-node bookkeeping during the walk may have re-set flags that the
	// walk then consumed.
	let clean = !doc.nodes[root]
		.dirty
		.intersects(Dirty::STYLE | Dirty::DESCENDANT | Dirty::ANIMATED);
	if clean && !doc.styles.full {
		doc.styles.dirty = false;
	}
}

/// Clears the flags the style stage consumes.
fn clear_style_flags(doc: &mut Document, node: NodeId) {
	let dirty = &mut doc.nodes[node].dirty;
	dirty.remove(Dirty::STYLE);
	dirty.remove(Dirty::DESCENDANT);
	dirty.remove(Dirty::ANIMATED);
	dirty.remove(Dirty::HINTS);
}

/// SVG presentation attributes and the longhands they set, as hints. Values
/// use CSS syntax, except that bare numbers are accepted for lengths.
const PRESENTATION: &[(&str, Property)] = &[
	("fill", Property::Fill),
	("fill-opacity", Property::FillOpacity),
	("stroke", Property::Stroke),
	("stroke-width", Property::StrokeWidth),
	("stroke-linecap", Property::StrokeLinecap),
	("stroke-linejoin", Property::StrokeLinejoin),
	("stroke-miterlimit", Property::StrokeMiterlimit),
	("stroke-dasharray", Property::StrokeDasharray),
	("stroke-dashoffset", Property::StrokeDashoffset),
	("stroke-opacity", Property::StrokeOpacity),
	("stop-color", Property::StopColor),
	("stop-opacity", Property::StopOpacity),
	("opacity", Property::Opacity),
	("display", Property::Display),
	("visibility", Property::Visibility),
	("color", Property::Color),
	("font-family", Property::FontFamily),
	("font-size", Property::FontSize),
	("font-weight", Property::FontWeight),
	("font-style", Property::FontStyle),
	("letter-spacing", Property::LetterSpacing),
	("filter", Property::Filter),
	("pointer-events", Property::PointerEvents),
	("cursor", Property::Cursor),
	("transform-origin", Property::TransformOrigin),
	("rx", Property::Rx),
	("ry", Property::Ry),
];

/// The longhand SVG presentation attribute `name` sets on a `tag` element
/// (`width` / `height` only on `svg`), if any.
fn presentation_property(tag: Tag, name: Atom) -> Option<Property> {
	if !(tag == Tag::Svg || tag.is_svg_content()) {
		return None;
	}
	if tag == Tag::Svg {
		if name.is("width") {
			return Some(Property::Width);
		}
		if name.is("height") {
			return Some(Property::Height);
		}
	}
	PRESENTATION
		.iter()
		.find(|(attr, _)| name.is(attr))
		.map(|&(_, p)| p)
}

/// Presentational hints of an SVG element: its valid presentation attributes
/// as author-level declarations (empty for other elements).
fn presentational_hints(n: &Node) -> SmallVec<[css::Declaration; 4]> {
	let mut out = SmallVec::new();
	let Some(tag) = n.tag() else {
		return out;
	};
	if !(tag == Tag::Svg || tag.is_svg_content()) {
		return out;
	}
	for (name, value) in &n.attrs {
		let Some(property) = presentation_property(tag, *name) else {
			continue;
		};
		let Some(text) = value.text() else {
			continue;
		};
		let text = text.trim();
		let parsed = css::parse_value(property, text).ok().or_else(|| {
			// Presentation attributes accept unitless lengths (`font-size="21"`).
			text
				.parse::<f32>()
				.is_ok()
				.then(|| css::parse_value(property, &format!("{text}px")).ok())
				.flatten()
		});
		if let Some(value) = parsed {
			out.push(css::Declaration { property, value: DeclValue::Value(value), important: false });
		}
	}
	out
}

/// Invalidation for a changed attribute `name` of `node`
/// ([`Document::set_attr`] / [`Document::remove_attr`]). Attributes of SVG
/// elements that no selector tests skip the re-match: presentation
/// attributes re-run the cascade with the cached matches, geometry
/// attributes (`d`, `cx`, `x1`, `offset`, …) only repaint.
pub(crate) fn attr_changed(doc: &mut Document, node: NodeId, name: Atom) {
	let Some(tag) = doc.nodes[node].tag() else {
		return;
	};
	let svg = tag == Tag::Svg || tag.is_svg_content();
	if tag.is_text_field() && name.is("placeholder") {
		// The placeholder is laid out as the field's text.
		doc.mark_layout(node);
	}
	if doc.spell_checker().is_some()
		&& (name.is("spellcheck")
			|| (tag.is_text_field()
				&& ["type", "readonly", "disabled"]
					.iter()
					.any(|attr| name.is(attr))))
	{
		// Which fields are spell-checked may have changed (`spellcheck`
		// inherits).
		doc.recheck_spelling();
	}
	if !svg || doc.styles.deps.selector_attrs.contains(&name) {
		doc.mark_style(node);
	} else if presentation_property(tag, name).is_some() {
		doc.mark_hints(node);
	} else {
		doc.mark_paint(node);
	}
}

/// The child list of element `parent` changed by a removal: `:first-child` /
/// `:last-child` and list-item ordinals of the remaining children may change.
/// (Insertions mark the inserted node, which already reaches the parent.)
pub(crate) fn children_changed(doc: &mut Document, parent: NodeId) {
	let n = &doc.nodes[parent];
	if n.is_text() || n.pseudo.is_some() {
		return;
	}
	let lists = n.children.iter().any(|&c| {
		doc.nodes[c]
			.style
			.computed
			.is(Property::Display, Keyword::ListItem)
	});
	if doc.styles.uses_position || doc.styles.uses_siblings || lists {
		doc.mark_style(parent);
	}
}

/// Restyles `node` and, where needed, its subtree.
fn visit(doc: &mut Document, node: NodeId, pass: Pass, bloom: &mut Bloom) {
	let n = &doc.nodes[node];
	let flags = n.dirty;
	if n.is_text() {
		if pass.parent_changed || pass.full || flags.contains(Dirty::STYLE) || !n.style.cache.styled {
			sync_text(doc, node);
		}
		clear_style_flags(doc, node);
		return;
	}
	let styled = n.style.cache.styled;
	let style_dirty = flags.contains(Dirty::STYLE) || !styled;
	let animated = flags.contains(Dirty::ANIMATED);
	let hints_dirty = flags.contains(Dirty::HINTS);
	if !(pass.rematch
		|| pass.recascade
		|| style_dirty
		|| animated
		|| hints_dirty
		|| flags.contains(Dirty::DESCENDANT))
	{
		return;
	}
	if n.pseudo.is_some() {
		visit_generated(doc, node, pass, animated, bloom);
		return;
	}

	let parent = n.parent;
	let mut rematch_children = pass.rematch;
	let mut need_cascade = pass.recascade || !styled || hints_dirty;
	if pass.rematch || style_dirty {
		let matched = sheet::match_rules(doc, node, bloom);
		let n = &doc.nodes[node];
		let sig = MatchSig::capture(n);
		let cache = &n.style.cache;
		let moved = cache.sig.parent != sig.parent;
		if !styled || moved || sig.affects_descendants(&cache.sig, &doc.styles.deps) {
			rematch_children = true;
		}
		// A moved element inherits from a new parent.
		need_cascade |= moved;
		let has_inline = !n.inline_style.is_empty();
		// SVG elements may have presentational hints from changed attributes.
		let hinted = n.tag().is_some_and(|t| t == Tag::Svg || t.is_svg_content());
		if cache.matched != matched || has_inline || cache.had_inline || hinted {
			need_cascade = true;
		}
		let cache = &mut doc.nodes[node].style.cache;
		cache.matched = matched;
		cache.sig = sig;
		cache.had_inline = has_inline;
	}

	let mut base_changed = false;
	if need_cascade {
		let root = doc.root();
		let n = &doc.nodes[node];
		let parent_style = parent.map(|p| Rc::clone(&doc.nodes[p].style.computed));
		let blockify = node == root || parent_style.as_deref().is_some_and(is_flex_or_grid);
		let hints = presentational_hints(n);
		let new = cascade(&CascadeInput {
			matched: &n.style.cache.matched,
			pseudo: None,
			inline: &n.inline_style,
			hints: &hints,
			parent: parent_style.as_deref(),
			initial: &doc.styles.initial,
			viewport: doc.viewport,
			blockify,
			old_vars: styled.then_some(&n.style.base.vars),
		});
		if !styled || *n.style.base != new {
			base_changed = true;
			let new = Rc::new(new);
			let old = styled.then(|| Rc::clone(&n.style.base));
			anim::style_changed(doc, node, old.as_deref(), &new);
			doc.nodes[node].style.base = new;
		}
	}
	let change = finalize(doc, node, base_changed, animated, !styled);
	doc.nodes[node].style.cache.styled = true;

	if need_cascade || change.inherit || style_dirty || pass.rematch {
		update_pseudo_styles(doc, node);
		sync_generated(doc, node);
	}

	// `:first-child` / `:last-child` invalidation.
	let mut edge_changed: SmallVec<[NodeId; 4]> = SmallVec::new();
	if doc.styles.uses_position {
		let edges = element_bounds(doc, node);
		let old = std::mem::replace(&mut doc.nodes[node].style.cache.edges, edges);
		if old != edges {
			edge_changed.extend([old.0, old.1, edges.0, edges.1].into_iter().flatten());
		}
	}
	// `:nth-*` / `:*-of-type` invalidation: any change to the element children
	// (order, tags, classes, attributes) re-matches all of them.
	let siblings_changed = doc.styles.uses_siblings && {
		let sig = sibling_signature(doc, node);
		std::mem::replace(&mut doc.nodes[node].style.cache.siblings, sig) != sig
	};

	bloom.push(&doc.nodes[node]);
	let children: SmallVec<[NodeId; 16]> = doc.nodes[node].children.iter().copied().collect();
	let mut ordinal = 0;
	for child in children {
		if !doc.nodes.contains_key(child) {
			continue;
		}
		let child_pass = Pass {
			full:           pass.full,
			rematch:        pass.full
				|| rematch_children
				|| siblings_changed
				|| edge_changed.contains(&child),
			recascade:      pass.full || change.inherit,
			parent_changed: pass.full || change.changed,
		};
		visit(doc, child, child_pass, bloom);
		let c = &doc.nodes[child];
		if c.pseudo.is_none()
			&& !c.is_text()
			&& c.style.computed.is(Property::Display, Keyword::ListItem)
		{
			ordinal += 1;
			renumber_marker(doc, child, ordinal);
		}
	}
	bloom.pop(&doc.nodes[node]);
	clear_style_flags(doc, node);
}

/// Hash of `parent`'s element children in order with the features structural
/// selectors (and their `of S` filters) test.
fn sibling_signature(doc: &Document, parent: NodeId) -> u64 {
	let mut hasher = FxHasher::default();
	for &c in &doc.nodes[parent].children {
		let n = &doc.nodes[c];
		if n.pseudo.is_some() || n.is_text() {
			continue;
		}
		c.hash(&mut hasher);
		n.tag().hash(&mut hasher);
		n.classes.hash(&mut hasher);
		for (name, value) in &n.attrs {
			name.hash(&mut hasher);
			value.text().hash(&mut hasher);
		}
	}
	hasher.finish()
}

/// Restyles a generated `::before` / `::after` / `::marker` node from its
/// host's pseudo-element style.
fn visit_generated(
	doc: &mut Document,
	node: NodeId,
	pass: Pass,
	animated: bool,
	bloom: &mut Bloom,
) {
	let n = &doc.nodes[node];
	let styled = n.style.cache.styled;
	let source = n.parent.and_then(|host| {
		let host = &doc.nodes[host].style;
		match n.pseudo {
			Some(PseudoElement::Before) => host.before.clone(),
			Some(PseudoElement::After) => host.after.clone(),
			Some(PseudoElement::Marker) => host.marker.clone(),
			_ => None,
		}
	});
	let Some(new) = source else {
		clear_style_flags(doc, node);
		return;
	};
	let base_changed = !styled || !Rc::ptr_eq(&new, &n.style.base);
	if base_changed {
		let old = styled.then(|| Rc::clone(&n.style.base));
		anim::style_changed(doc, node, old.as_deref(), &new);
		doc.nodes[node].style.base = new;
	}
	let change = finalize(doc, node, base_changed, animated, !styled);
	doc.nodes[node].style.cache.styled = true;
	let children: SmallVec<[NodeId; 2]> = doc.nodes[node].children.iter().copied().collect();
	for child in children {
		let child_pass = Pass {
			full:           pass.full,
			rematch:        false,
			recascade:      change.inherit || pass.full,
			parent_changed: change.changed || pass.full,
		};
		visit(doc, child, child_pass, bloom);
	}
	clear_style_flags(doc, node);
}

/// Points a text node's style at its parent's computed style.
fn sync_text(doc: &mut Document, node: NodeId) {
	let Some(parent) = doc.nodes[node].parent else {
		return;
	};
	let style = Rc::clone(&doc.nodes[parent].style.computed);
	let n = &mut doc.nodes[node];
	n.style.base = Rc::clone(&style);
	n.style.computed = style;
	n.style.cache.styled = true;
}

/// Applies the animation overlay onto the base style, stores the result and
/// marks layout/paint according to what changed.
fn finalize(
	doc: &mut Document,
	node: NodeId,
	base_changed: bool,
	animated: bool,
	first: bool,
) -> Change {
	if !(base_changed || animated || first) {
		return Change::default();
	}
	let n = &doc.nodes[node];
	let base = Rc::clone(&n.style.base);
	// Only overlay properties can differ from the base: skip the copy when
	// none does.
	let overlaid = n
		.anim
		.overlay()
		.iter()
		.any(|(property, value)| base.get(*property) != value);
	let computed = if overlaid {
		let mut effective = (*base).clone();
		anim::apply_overlay(doc, node, &mut effective);
		Rc::new(effective)
	} else {
		base
	};
	let old = Rc::clone(&doc.nodes[node].style.computed);
	if !first && Rc::ptr_eq(&old, &computed) {
		return Change::default();
	}
	let (invalidation, inherit) = if first {
		(Invalidation::Layout, true)
	} else {
		diff(&old, &computed, &doc.styles.explicit_inherit)
	};
	match invalidation {
		// SVG content has no CSS box: layout-affecting values only repaint.
		Invalidation::Layout if !doc.is_svg_content(node) => doc.mark_layout(node),
		Invalidation::Layout | Invalidation::Paint | Invalidation::Composite => doc.mark_paint(node),
		Invalidation::None => {},
	}
	let style = &mut doc.nodes[node].style;
	style.last_change = invalidation;
	style.computed = computed;
	Change { changed: true, inherit }
}

/// The most expensive invalidation among changed longhands, and whether
/// children must recompute (inherited values, `display`, explicitly inherited
/// values, custom properties or the viewport changed).
fn diff(
	old: &ComputedStyle,
	new: &ComputedStyle,
	explicit_inherit: &[bool],
) -> (Invalidation, bool) {
	let mut invalidation = Invalidation::None;
	let mut inherit = false;
	for (i, (a, b)) in old.values.iter().zip(new.values.iter()).enumerate() {
		if a != b {
			let p = Property::LONGHANDS[i];
			invalidation = invalidation.max(p.invalidation());
			inherit |= p.inherited() || explicit_inherit[i] || p == Property::Display;
		}
	}
	if !Rc::ptr_eq(&old.vars, &new.vars) && *old.vars != *new.vars {
		inherit = true;
		// Painters read custom properties (`PaintCx::style.var`).
		invalidation = invalidation.max(Invalidation::Paint);
	}
	if old.viewport != new.viewport {
		inherit = true;
	}
	(invalidation, inherit)
}

/// Whether children of a box with this style are flex or grid items.
fn is_flex_or_grid(style: &ComputedStyle) -> bool {
	matches!(
		style.keyword(Property::Display),
		Some(Keyword::Flex | Keyword::InlineFlex | Keyword::Grid | Keyword::InlineGrid)
	)
}

/// Whether a `::before`/`::after` style generates a box.
fn generates_box(style: &ComputedStyle) -> bool {
	matches!(style.get(Property::Content), Value::Content(_))
		&& !style.is(Property::Display, Keyword::None)
}

/// Keeps `old` when it equals `new` (stable `Rc`s avoid needless restyles of
/// generated nodes).
fn keep_equal(
	old: Option<&Rc<ComputedStyle>>,
	new: Option<ComputedStyle>,
) -> Option<Rc<ComputedStyle>> {
	let new = new?;
	match old {
		Some(old) if **old == new => Some(Rc::clone(old)),
		_ => Some(Rc::new(new)),
	}
}

/// Recomputes the pseudo-element styles of element `node` from its matched
/// rules and its (final) computed style.
fn update_pseudo_styles(doc: &mut Document, node: NodeId) {
	let n = &doc.nodes[node];
	let host = Rc::clone(&n.style.computed);
	let matched = n.style.cache.matched.as_slice();
	let styles = &doc.styles;
	let run = |kind: PseudoElement, parent: &ComputedStyle, blockify: bool| {
		cascade(&CascadeInput {
			matched,
			pseudo: Some(kind),
			inline: &[],
			hints: &[],
			parent: Some(parent),
			initial: &styles.initial,
			viewport: doc.viewport,
			blockify,
			old_vars: None,
		})
	};
	let rendered = !host.is(Property::Display, Keyword::None);
	let replaced = n
		.tag()
		.is_some_and(|t| t.is_text_field() || matches!(t, Tag::Img | Tag::Svg) || t.is_svg_content());
	let host_flex = is_flex_or_grid(&host);
	let content_box = |kind: PseudoElement| {
		(rendered && !replaced && rules_for(matched, kind).any(|m| m.rule.has_content))
			.then(|| run(kind, &host, host_flex))
			.filter(generates_box)
	};
	let before = content_box(PseudoElement::Before);
	let after = content_box(PseudoElement::After);
	let marker = (rendered
		&& host.is(Property::Display, Keyword::ListItem)
		&& !host.is(Property::ListStyleType, Keyword::None))
	.then(|| run(PseudoElement::Marker, &host, false));
	let placeholder = (n.tag().is_some_and(Tag::is_text_field)
		&& rules_for(matched, PseudoElement::Placeholder)
			.next()
			.is_some())
	.then(|| run(PseudoElement::Placeholder, &host, false));
	let hide_scrollbar = rules_for(matched, PseudoElement::WebkitScrollbar)
		.flat_map(|m| m.rule.declarations.iter())
		.filter(|d| d.property == Property::Display)
		.last()
		.is_some_and(|d| d.value == DeclValue::Value(Value::Keyword(Keyword::None)));
	let selection_rules: SmallVec<[&Matched; 2]> =
		rules_for(matched, PseudoElement::Selection).collect();
	let mut fresh_selection = None;
	let selection = if selection_rules.is_empty() {
		None
	} else {
		let key: SelectionKey = (
			selection_rules
				.iter()
				.map(|m| Rc::as_ptr(&m.rule) as usize)
				.collect(),
			Rc::as_ptr(&host.vars) as usize,
		);
		let cached = styles
			.selection_cache
			.get(&key)
			.map(|(_, style)| Rc::clone(style));
		cached.or_else(|| {
			let mut parent = (*styles.initial).clone();
			parent.vars = Rc::clone(&host.vars);
			let mut style = run(PseudoElement::Selection, &parent, false);
			let sets_color = selection_rules
				.iter()
				.flat_map(|m| m.rule.declarations.iter())
				.any(|d| d.property == Property::Color);
			if !sets_color {
				style.set(Property::Color, Value::Keyword(Keyword::CurrentColor));
			}
			let style = Rc::new(style);
			fresh_selection = Some((key, Rc::clone(&style)));
			Some(style)
		})
	};
	// Ends the borrow of the node's matched rules before the node is mutated.
	drop(selection_rules);
	if let Some((key, style)) = fresh_selection {
		// The cache holds the vars `Rc` so its address cannot be reused by
		// different vars while the entry lives.
		doc.styles
			.selection_cache
			.insert(key, (Rc::clone(&host.vars), style));
	}
	let style = &mut doc.nodes[node].style;
	style.before = keep_equal(style.before.as_ref(), before);
	style.after = keep_equal(style.after.as_ref(), after);
	style.marker = keep_equal(style.marker.as_ref(), marker);
	style.placeholder = keep_equal(style.placeholder.as_ref(), placeholder);
	style.selection = selection;
	style.hide_scrollbar = hide_scrollbar;
}

/// Creates, updates or removes the generated child nodes of `host` to match
/// its pseudo-element styles.
fn sync_generated(doc: &mut Document, host: NodeId) {
	let style = &doc.nodes[host].style;
	let wanted = [
		(PseudoElement::Marker, style.marker.clone()),
		(PseudoElement::Before, style.before.clone()),
		(PseudoElement::After, style.after.clone()),
	];
	for (kind, style) in wanted {
		let existing = find_generated(doc, host, kind);
		let Some(style) = style else {
			if let Some(id) = existing {
				doc.remove(id);
			}
			continue;
		};
		let id = match existing {
			Some(id) => {
				if !Rc::ptr_eq(&doc.nodes[id].style.base, &style) {
					doc.mark_style(id);
				}
				id
			},
			None => create_generated(doc, host, kind),
		};
		// Marker text depends on the ordinal, which the parent's walk sets
		// ([`renumber_marker`]).
		if kind != PseudoElement::Marker {
			let text = content_text(&style, &doc.nodes[host]);
			set_generated_text(doc, id, &text);
		}
	}
}

/// The matched rules styling pseudo-element `kind`.
fn rules_for(matched: &[Matched], kind: PseudoElement) -> impl Iterator<Item = &Matched> {
	matched.iter().filter(move |m| m.pseudo == Some(kind))
}

/// The generated child of `host` for `kind`, if any.
fn find_generated(doc: &Document, host: NodeId, kind: PseudoElement) -> Option<NodeId> {
	doc.nodes[host]
		.children
		.iter()
		.copied()
		.find(|&c| doc.nodes[c].pseudo == Some(kind))
}

/// Creates and inserts a generated node: `::marker` first, `::before` after
/// the marker, `::after` last.
fn create_generated(doc: &mut Document, host: NodeId, kind: PseudoElement) -> NodeId {
	let id = doc.create(Tag::Span);
	doc.nodes[id].pseudo = Some(kind);
	let children = &doc.nodes[host].children;
	let before = match kind {
		PseudoElement::Marker => children.first().copied(),
		PseudoElement::Before => children
			.iter()
			.copied()
			.find(|&c| doc.nodes[c].pseudo != Some(PseudoElement::Marker)),
		_ => None,
	};
	doc.insert_before(host, id, before);
	id
}

/// Sets the single text child of a generated node (none for empty text).
///
/// May run after the walk already passed `id` (marker renumbering), so a new
/// text node is attached and styled directly instead of being marked dirty.
fn set_generated_text(doc: &mut Document, id: NodeId, text: &str) {
	let text_child = doc.nodes[id].children.first().copied();
	match (text_child, text.is_empty()) {
		(Some(child), true) => doc.remove(child),
		(Some(child), false) => doc.set_text(child, text),
		(None, false) => {
			let child = doc.create_text(text);
			doc.nodes[child].parent = Some(id);
			doc.nodes[id].children.push(child);
			sync_text(doc, child);
			clear_style_flags(doc, child);
			doc.mark_layout(id);
		},
		(None, true) => {},
	}
}

/// The generated text of a `content` value (`attr()` reads the host).
fn content_text(style: &ComputedStyle, host: &Node) -> String {
	let Value::Content(items) = style.get(Property::Content) else {
		return String::new();
	};
	let mut out = String::new();
	for item in items {
		match item {
			ContentItem::Str(s) => out.push_str(s),
			ContentItem::Attr(name) => {
				if let Some(text) = host.attr(Atom::new(name)).and_then(AttrValue::text) {
					out.push_str(&text);
				}
			},
		}
	}
	out
}

/// Marker text for a list item's `list-style-type`.
fn marker_text(host: &ComputedStyle, ordinal: usize) -> String {
	match host.get(Property::ListStyleType) {
		Value::Keyword(Keyword::Disc) => "\u{2022} ".to_owned(),
		Value::Keyword(Keyword::Circle) => "\u{25e6} ".to_owned(),
		Value::Keyword(Keyword::Square) => "\u{25aa} ".to_owned(),
		Value::Keyword(Keyword::Decimal) => format!("{ordinal}. "),
		Value::Str(s) => s.clone(),
		_ => String::new(),
	}
}

/// Sets a list item's marker text for its `list-style-type` and ordinal
/// (1-based among the sibling list items). Called by the parent's walk after
/// the item was visited.
fn renumber_marker(doc: &mut Document, item: NodeId, ordinal: usize) {
	let Some(marker) = find_generated(doc, item, PseudoElement::Marker) else {
		return;
	};
	let text = marker_text(&doc.nodes[item].style.computed, ordinal);
	let current = doc.nodes[marker]
		.children
		.first()
		.and_then(|&c| match &doc.nodes[c].kind {
			NodeKind::Text(t) => Some(t.as_str()),
			NodeKind::Element(_) => None,
		})
		.unwrap_or("");
	if current != text {
		set_generated_text(doc, marker, &text);
	}
}

/// The text style for runs styled by `style` (font family list, size, weight,
/// italic, letter-spacing, tabular nums, line-height, text-transform).
pub fn text_style(style: &ComputedStyle) -> text::TextStyle {
	let mut families: Vec<text::Family> = Vec::new();
	if let Value::FontFamilies(list) = style.get(Property::FontFamily) {
		for family in list {
			let mapped = match family {
				FontFamily::Named(name) => named_family(name),
				FontFamily::Generic(generic) => generic_family(*generic),
			};
			if !families.contains(&mapped) {
				families.push(mapped);
			}
		}
	}
	if families.is_empty() {
		families.push(text::Family::SystemUi);
	}
	let line_height = match style.get(Property::LineHeight) {
		Value::Number(n) => text::LineHeight::Number(*n),
		Value::Length(l) => text::LineHeight::Px(l.resolve(&style.length_context(style.font_size()))),
		_ => text::LineHeight::Normal,
	};
	let tabular_nums = match style.get(Property::FontVariantNumeric) {
		Value::Keywords(list) => list.contains(&Keyword::TabularNums),
		Value::Keyword(k) => *k == Keyword::TabularNums,
		_ => false,
	};
	text::TextStyle {
		families,
		size: style.font_size(),
		weight: style.number(Property::FontWeight).unwrap_or(400.0),
		italic: matches!(
			style.keyword(Property::FontStyle),
			Some(Keyword::Italic | Keyword::Oblique)
		),
		letter_spacing: style.px_opt(Property::LetterSpacing, 0.0).unwrap_or(0.0),
		tabular_nums,
		line_height,
		transform: match style.keyword(Property::TextTransform) {
			Some(Keyword::Uppercase) => text::TextTransform::Uppercase,
			Some(Keyword::Lowercase) => text::TextTransform::Lowercase,
			Some(Keyword::Capitalize) => text::TextTransform::Capitalize,
			_ => text::TextTransform::None,
		},
	}
}

/// The computed `-webkit-font-smoothing` (`subpixel-antialiased` is `auto`
/// on macOS, which has no LCD text).
pub fn font_smoothing(style: &ComputedStyle) -> text::FontSmoothing {
	match style.keyword(Property::WebkitFontSmoothing) {
		Some(Keyword::Antialiased) => text::FontSmoothing::Antialiased,
		Some(Keyword::None) => text::FontSmoothing::None,
		_ => text::FontSmoothing::Auto,
	}
}

/// Maps a named family, folding macOS system aliases onto the system fonts.
/// Installed families such as "SF Mono" or "Menlo" stay named: Chrome walks
/// them as ordinary families, so a glyph missing from `ui-monospace` (SF Mono,
/// e.g. U+21B5) comes from Menlo rather than the system cascade.
fn named_family(name: &str) -> text::Family {
	match name.to_ascii_lowercase().as_str() {
		"-apple-system" | "blinkmacsystemfont" | "system-ui" | "sf pro text" | "sf pro display"
		| "sf pro" | "sans-serif" => text::Family::SystemUi,
		"ui-monospace" => text::Family::Monospace,
		"cursive" => text::Family::Cursive,
		_ => text::Family::Named(name.to_owned()),
	}
}

/// Maps a generic family.
fn generic_family(generic: GenericFamily) -> text::Family {
	match generic {
		GenericFamily::SansSerif | GenericFamily::SystemUi | GenericFamily::UiSansSerif => {
			text::Family::SystemUi
		},
		GenericFamily::UiMonospace => text::Family::Monospace,
		// Chrome's default fixed-width family on macOS (Menlo), resolved by the
		// text crate.
		GenericFamily::Monospace => text::Family::Named("monospace".to_owned()),
		GenericFamily::Cursive => text::Family::Cursive,
		GenericFamily::Serif | GenericFamily::UiSerif => text::Family::Named("serif".to_owned()),
		GenericFamily::Fantasy => text::Family::Named("fantasy".to_owned()),
		GenericFamily::UiRounded => text::Family::Named("ui-rounded".to_owned()),
	}
}

/// Paragraph settings of a block container.
///
/// Reads `white-space`, `text-wrap`, `overflow-wrap`/`word-break`,
/// `text-overflow`, `text-align` and `tab-size`. `ellipsis` mirrors
/// `text-overflow: ellipsis`; layout applies it only where it is effective
/// (overflow clipped, no wrapping).
pub fn paragraph_style(style: &ComputedStyle) -> text::ParagraphStyle {
	let text_wrap = style.keyword(Property::TextWrap);
	let white_space = match style.keyword(Property::WhiteSpace) {
		Some(Keyword::Nowrap) => text::WhiteSpace::NoWrap,
		Some(Keyword::Pre) => text::WhiteSpace::Pre,
		Some(Keyword::PreWrap | Keyword::BreakSpaces) => text::WhiteSpace::PreWrap,
		_ if text_wrap == Some(Keyword::Nowrap) => text::WhiteSpace::NoWrap,
		_ => text::WhiteSpace::Normal,
	};
	let break_anywhere =
		matches!(style.keyword(Property::OverflowWrap), Some(Keyword::BreakWord | Keyword::Anywhere))
			|| matches!(
				style.keyword(Property::WordBreak),
				Some(Keyword::BreakWord | Keyword::BreakAll)
			);
	let align = match style.keyword(Property::TextAlign) {
		Some(Keyword::Center) => text::Align::Center,
		Some(Keyword::Right | Keyword::End) => text::Align::Right,
		_ => text::Align::Left,
	};
	let tab_size = match style.get(Property::TabSize) {
		Value::Number(n) => *n,
		// A length tab size in multiples of an approximate space advance.
		Value::Length(l) => {
			let size = style.font_size();
			l.resolve(&style.length_context(size)) / (size * 0.25).max(1.0)
		},
		_ => 8.0,
	};
	text::ParagraphStyle {
		white_space,
		wrap: if text_wrap == Some(Keyword::Balance) {
			text::Wrap::Balance
		} else {
			text::Wrap::Normal
		},
		break_anywhere,
		ellipsis: style.is(Property::TextOverflow, Keyword::Ellipsis),
		align,
		tab_size,
	}
}

/// Viewport or reduced-motion preference changed: re-evaluate `@media` and
/// `vw`/`vh`.
pub(crate) fn environment_changed(doc: &mut Document) {
	doc.styles.invalidate_all();
	let root = doc.root();
	doc.mark_style(root);
}
