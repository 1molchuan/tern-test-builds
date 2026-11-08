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
//! - `zoom` computes to the effective zoom (the declared factors multiplied
//!   from the root down; `1` for SVG content, whose user units the outer `svg`
//!   maps): px lengths an element declares are multiplied by it, the lengths it
//!   inherits are rescaled from its parent's zoom, and `em` reads the zoomed
//!   font size, so every reader sees final px; layout zooms natural sizes;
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
//! style `Rc` (refreshed whenever the parent's computed style changes);
//! elements whose cascade inputs are identical (same matched rules and
//! parent style, no inline style) may share one base style `Rc`.
//! Generated text commits bypass extensions' text replacement
//! ([`crate::ElementExtension::replace_text`]): the cascade already owns style
//! resolution, and layout shapes the updated text afterward.
//!
//! Inspection: [`Document::cascade`] replays one element's cascade as the
//! engine runs it (matched rules in priority order with their sheet, line,
//! specificity and `@media`, each declaration applied or overridden, and the
//! ancestors' inherited declarations) for devtools' Styles pane.

mod cascade;
mod groups;
mod inline;
mod matching;
mod resolve;
mod sheet;
#[cfg(test)]
mod tests;
#[cfg(feature = "inspect")]
mod trace;

use std::{
	borrow::Cow,
	cell::RefCell,
	hash::{Hash, Hasher},
	rc::{Rc, Weak},
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use smallvec::SmallVec;
use stencil_color::Rgba;

#[cfg(feature = "inspect")]
pub use self::trace::{
	Cascade, DeclStatus, InheritedTrace, TracedBlock, TracedDeclaration, TracedRule,
};
use self::{
	cascade::{CascadeInput, WORDS, cascade},
	groups::Values,
	matching::{
		AncestorDeps, Bloom, Feature, HasReach, STATES, Subject, element_bounds, matches_any,
		push_subject,
	},
	sheet::{Matched, Rule, RuleIndex, SheetRecord},
};
pub(crate) use self::{
	cascade::{undeclared_style, zoom_lengths},
	groups::group_mask,
};
pub use self::{
	inline::{InlineStyle, Style, VarValue},
	sheet::{Reload, SCOPE_ATTR, Sheet, SheetInfo, SheetOrigin},
};
use crate::{
	Atom, AttrValue, Dirty, Document, ElementState, Node, NodeId, NodeKind, Nodes, Tag, anim,
	css::{
		self, ContentItem, CssWide, DeclValue, FontFamily, GenericFamily, Invalidation, Keyword,
		Length, LengthContext, Property, PseudoElement, Scheme, Value,
	},
	gfx,
	retention::Styling,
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
	/// `::spelling-error` style (text fields its rules match). Only its
	/// `text-decoration-color` is meaningful, the spelling marks' color
	/// (the default red when the rules do not set it).
	pub spelling_error: Option<Rc<ComputedStyle>>,
	/// `::highlight(name)` styles of a text field, by name (the names its
	/// rules match), for its atoms of that highlight. Only `color` and
	/// `background-color` are meaningful; `color` is the `currentcolor`
	/// keyword when the rules do not set it (keep the text's own color).
	pub highlights:     Box<[(css::HighlightName, Rc<ComputedStyle>)]>,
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
			spelling_error: None,
			highlights:     Box::default(),
			hide_scrollbar: false,
			last_change:    Invalidation::None,
			cache:          NodeCache::default(),
		}
	}
}

/// Cached inputs of an element's style walk.
#[derive(Clone, Debug, Default)]
struct NodeCache {
	/// The element has been styled at least once.
	styled:            bool,
	/// Opt-in boundary: descendants may retain their last-resolved styles
	/// while this element is `display: none`.
	defer_hidden:      bool,
	/// A hidden pass omitted the descendants.
	deferred:          bool,
	/// An omitted pass recomputed everything (sheets or environment).
	deferred_full:     bool,
	/// An omitted pass re-matched every descendant (a feature a universal
	/// subject's ancestor compound tests changed, a move).
	deferred_rematch:  bool,
	/// What the omitted passes changed in the element's computed style, which
	/// the children last resolved under the style before: the reveal
	/// recascades only what that reaches, as one change.
	deferred_change:   Change,
	/// Descendant invalidation subjects active when a hidden pass omitted
	/// the descendants (a hover or focus change on the boundary or above):
	/// on resolution they re-match only the descendants they reach, not the
	/// whole subtree ([`defer_children`]).
	deferred_subjects: Vec<(Subject, NodeId)>,
	/// Sparse descendant dirty paths remain to be consumed on resolution.
	deferred_dirty:    bool,
	/// Display under which the children were last resolved, before hiding.
	deferred_display:  Option<Keyword>,
	/// CSS effects parked (or never started) while hidden resume on reveal,
	/// without restyling clean siblings ([`deferred_animation`]).
	resume_animation:  bool,
	/// Moved out of a deferred subtree: its old parent may have unpublished
	/// inheritance and selector changes.
	deferred_move:     bool,
	/// An ancestor's [`Document::retime_subtree`] delay changed: the
	/// element's CSS animations are retimed ([`retime_below`]).
	retime:            bool,
	/// Matched rules (element and pseudo-elements), ascending priority.
	matched:           Vec<Matched>,
	/// Inputs of the last match.
	sig:               MatchSig,
	/// Inline declarations were present at the last cascade.
	had_inline:        bool,
	/// The element's custom properties are not simply its parent's (it
	/// declares some): what changed in them is not what changed in the
	/// parent's ([`VarMask::between`]).
	own_vars:          bool,
	/// First and last element children at the last restyle (`:first-child` /
	/// `:last-child` invalidation).
	edges:             (Option<NodeId>, Option<NodeId>),
	/// Hash of the element children and their selector features at the last
	/// restyle (`:nth-*` / `:*-of-type` invalidation).
	siblings:          u64,
	/// An element child was marked for restyle since `siblings` was hashed
	/// ([`child_marked`]): inserted, or a tested class or attribute changed.
	children_marked:   bool,
	/// Hash of the previous element sibling and its sibling-tested features
	/// when its siblings last changed (`+` invalidation; 0 for none).
	prev:              u64,
	/// A `:has()` the element anchors may match differently
	/// ([`mark_has_anchors`]): the element re-matches, and so do the
	/// descendants its `:has()` decides for ([`Feature::Has`]).
	has_changed:       bool,
	/// A `:has()` one of its children anchors, tested on a sibling
	/// (`.a:has(.x) + .b`), may match differently: every descendant
	/// re-matches.
	rematch_below:     bool,
	/// Properties in the last animation overlay. With an unchanged base,
	/// only these and the current overlay can change computed values.
	overlay:           Longhands,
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
			state:   node.element_state,
		}
	}

	/// Pushes onto `out` the subjects of the descendant invalidation sets
	/// of every feature that changed from `old` to `self`
	/// on an element with `tag`: the descendants that may match differently
	/// are those matching one. False when every descendant may.
	fn descendant_subjects(
		&self,
		old: &Self,
		tag: Option<Tag>,
		deps: &AncestorDeps,
		root: NodeId,
		out: &mut Vec<(Subject, NodeId)>,
	) -> bool {
		let (old_classes, new_classes) = (old.classes.as_slice(), self.classes.as_slice());
		let (old_attrs, new_attrs) = (old.attrs.as_slice(), self.attrs.as_slice());
		let had = |name: Atom| old_attrs.iter().any(|(a, _)| *a == name);
		let has = |name: Atom| new_attrs.iter().any(|(a, _)| *a == name);
		let mut collect = |feature| {
			deps.descendant_subjects(feature, tag, (old_classes, &had), (new_classes, &has), root, out)
		};
		for class in new_classes.iter().chain(old_classes) {
			if (!old_classes.contains(class) || !new_classes.contains(class))
				&& !collect(Feature::Class(*class))
			{
				return false;
			}
		}
		for entry in new_attrs.iter().chain(old_attrs) {
			if (!old_attrs.contains(entry) || !new_attrs.contains(entry))
				&& !collect(Feature::Attr(entry.0))
			{
				return false;
			}
		}
		STATES
			.into_iter()
			.filter(|&f| self.state.contains(f) != old.state.contains(f))
			.all(|f| collect(Feature::State(f)))
	}

	/// Pushes onto `out` the subjects of the descendant invalidation sets of
	/// a `:has()` an element with these features and `tag` anchors
	/// ([`Feature::Has`]). False when every descendant may match differently.
	fn has_subjects(
		&self,
		tag: Option<Tag>,
		deps: &AncestorDeps,
		root: NodeId,
		out: &mut Vec<(Subject, NodeId)>,
	) -> bool {
		let classes = self.classes.as_slice();
		let has = |name: Atom| self.attrs.iter().any(|(a, _)| *a == name);
		deps.descendant_subjects(Feature::Has, tag, (classes, &has), (classes, &has), root, out)
	}
}

/// Custom properties in scope for an element (`--name` → raw token text),
/// inherited by sharing.
pub type Vars = FxHashMap<Rc<str>, Rc<str>>;

/// Computed values of every longhand for one element or pseudo-element.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
	/// In groups shared with the parent's, the undeclared style's and
	/// earlier versions of this style ([`groups`]).
	values:             Values,
	/// Custom properties in scope.
	pub vars:           Rc<Vars>,
	/// Some value read the viewport (`vw`/`vh`, resolved to px like every
	/// computed length): a resize re-cascades the element
	/// ([`viewport_changed`]).
	pub reads_viewport: bool,
}

impl Default for ComputedStyle {
	fn default() -> Self {
		Self::initial()
	}
}

thread_local! {
	/// Every longhand at its initial value, parsed once per thread and again
	/// when longhands register ([`initial_style`]).
	static INITIAL: RefCell<Rc<ComputedStyle>> = RefCell::new(initial_now());
}

/// Every longhand registered so far at its initial value.
fn initial_now() -> Rc<ComputedStyle> {
	Rc::new(ComputedStyle {
		values:         Values::from_fn(groups::initial_value),
		vars:           Rc::default(),
		reads_viewport: false,
	})
}

/// The shared initial style, rebuilt first when longhands registered since
/// it was built; otherwise one atomic load.
fn initial_style() -> Rc<ComputedStyle> {
	INITIAL.with_borrow_mut(|initial| {
		if !initial.values.covers_registered() {
			*initial = initial_now();
		}
		Rc::clone(initial)
	})
}

impl ComputedStyle {
	/// Every longhand at its initial value.
	pub fn initial() -> Self {
		(*initial_style()).clone()
	}

	/// Calls `f` with every longhand whose value differs between `self` and
	/// `other`, skipping the groups they share.
	pub(crate) fn for_each_difference(&self, other: &Self, f: impl FnMut(Property)) {
		self.values.for_each_difference(&other.values, f);
	}

	/// The computed value of longhand `p`. Panics on shorthands and `Custom`.
	pub fn get(&self, p: Property) -> &Value {
		self.values.get(p)
	}

	/// Replaces the computed value of longhand `p`.
	pub fn set(&mut self, p: Property, value: Value) {
		self.values.set(p, value);
	}

	/// This style with the inherited longhands in `changed` taken from
	/// `parent`'s: what an element declaring none of them computes after
	/// its parent's changed ([`adopts`]); `None` when it has them already.
	fn adopting(&self, parent: &Self, changed: &Longhands) -> Option<Self> {
		let mut out: Option<Self> = None;
		for_each_longhand(changed, |p| {
			if p.inherited() && self.get(p) != parent.get(p) {
				out.get_or_insert_with(|| self.clone())
					.set(p, parent.get(p).clone());
			}
		});
		out
	}

	/// Whether a value group in `groups` ([`group_mask`]) is not shared with
	/// `base`'s: some longhand in it may differ.
	pub(crate) fn departs(&self, base: &Self, groups: u64) -> bool {
		self.values.departs(&base.values, groups)
	}

	/// Iterates `(property, value)` over every longhand.
	pub fn iter(&self) -> impl Iterator<Item = (Property, &Value)> {
		Property::all_longhands().iter().map(|&p| (p, self.get(p)))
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

	/// The color scheme the element's `light-dark()` colors took (its
	/// computed `color-scheme`).
	pub fn scheme(&self) -> Scheme {
		Scheme::of(self.get(Property::ColorScheme))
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
			// Most computed lengths are px already: no context to build.
			Value::Length(Length::Px(px)) => Some(*px),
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

	/// The effective zoom: the product of every `zoom` from the root down.
	/// Computed lengths are already multiplied by it; layout multiplies
	/// natural sizes (images, inline `svg`, text fields) by it.
	pub fn zoom(&self) -> f32 {
		self.number(Property::Zoom).unwrap_or(1.0)
	}

	/// Length context for used-value resolution with `percent_base` for
	/// percentages. It carries no viewport: computed values hold no `vw`/`vh`
	/// (the cascade and the animation overlay resolve them).
	pub fn length_context(&self, percent_base: f32) -> LengthContext {
		LengthContext { em: self.em(), percent_base, ..LengthContext::default() }
	}

	/// The px `em` of lengths in this style: its font size, 16 while that is
	/// not px yet.
	fn em(&self) -> f32 {
		match self.get(Property::FontSize) {
			Value::Length(Length::Px(px)) => *px,
			_ => 16.0,
		}
	}

	/// A custom property's text with `var()` substituted (`--side` →
	/// `"244px"`); `light-dark()` stays as written, see [`Self::var_value`].
	pub fn var(&self, name: &str) -> Option<&str> {
		self.vars.get(name).map(|v| &**v)
	}

	/// A custom property's value as a declaration using it sees it:
	/// `light-dark()` picked under this element's color scheme.
	pub fn var_value(&self, name: &str) -> Option<Cow<'_, str>> {
		Some(css::pick_light_dark(self.var(name)?, self.scheme()))
	}

	/// A custom property's value parsed as a color (`--accent` → its
	/// `Rgba`); `None` when unset or not a color. Painters reading a token
	/// every frame keep a [`VarColor`] instead.
	pub fn var_color(&self, name: &str) -> Option<Rgba> {
		match css::parse_value(Property::Color, self.var_value(name)?.trim()).ok()? {
			Value::Color(c) => Some(c),
			_ => None,
		}
	}
}

/// A custom property a painter reads as a color each frame: re-parsed only
/// when the property's text or the element's color scheme changes, so steady
/// frames allocate nothing.
#[derive(Clone, Debug, Default)]
pub struct VarColor {
	/// The property's text as last parsed.
	text:   Option<Box<str>>,
	/// The scheme it was parsed under.
	scheme: Scheme,
	/// The parsed color; `None` while unset or not a color.
	color:  Option<Rgba>,
}

impl VarColor {
	/// Brings the color up to date with `style`'s property `name`; true when
	/// it changed.
	pub fn sync(&mut self, style: &ComputedStyle, name: &str) -> bool {
		let now = style.var(name);
		let scheme = style.scheme();
		if self.text.as_deref() == now && self.scheme == scheme {
			return false;
		}
		self.text = now.map(Box::from);
		self.scheme = scheme;
		self.color = style.var_color(name);
		true
	}

	/// The color, or `fallback` while the property is unset or not a color.
	pub fn get(&self, fallback: Rgba) -> Rgba {
		self.color.unwrap_or(fallback)
	}

	/// The color, if the property is set to one.
	pub const fn color(&self) -> Option<Rgba> {
		self.color
	}
}

/// Cache key of `::selection` styles: the matched rules and the custom
/// properties in scope.
type SelectionKey = (SmallVec<[usize; 2]>, usize);

/// Smallest `::selection` cache size that sweeps entries whose vars went.
const SELECTION_PRUNE_MIN: usize = 64;

/// Stylesheets, rule index and document-wide cascade state.
pub struct Styles {
	/// Something needs restyling (set by [`Document::mark_style`] and friends).
	pub dirty: bool,
	/// Rules by subject feature.
	index: RuleIndex,
	/// `@keyframes` by name (later definitions win).
	keyframes: FxHashMap<String, css::Keyframes>,
	/// Sheets in cascade order (the user-agent sheet first), each with the
	/// rules and keyframes it filed so it can be dropped.
	sheets: Vec<SheetRecord>,
	/// What selectors test, for invalidation.
	deps: AncestorDeps,
	/// Longhands some rule sets to `inherit` explicitly.
	explicit_inherit: Box<[bool]>,
	/// Some selector uses `:first-child` / `:last-child`.
	uses_position: bool,
	/// Some selector uses `:nth-*` / `:*-of-type`.
	uses_siblings: bool,
	/// Some selector uses `:empty`.
	uses_empty: bool,
	/// The element extensions owning a longhand some rule, keyframe or
	/// inline style declares ([`crate::extension::owning`]), by
	/// [`crate::ExtensionId::bit`]. Like selector dependency flags,
	/// conservatively retained after removal.
	pub(crate) declared: u64,
	/// Cascade slots handed out so far (UA included).
	sheet_count: u32,
	/// The next restyle re-matches and recomputes everything.
	full: bool,
	/// Every longhand at its initial value.
	initial: Rc<ComputedStyle>,
	/// Restyle walk state, kept to reuse its allocations.
	walk: Walk,
	/// Opted-in boundaries, so ordinary eager documents do no hidden-effect
	/// bookkeeping. Freed nodes leave it ([`freed`]).
	hidden_roots: FxHashSet<NodeId>,
	/// The `hidden_roots` that hid ([`hides`]) at the last restyle.
	hiding: FxHashSet<NodeId>,
	/// `hidden_roots` whose [`hides`] may have changed since the last
	/// restyle (repeats allowed): the only ones it re-checks.
	hiding_dirty: Vec<NodeId>,
	/// The boundaries that joined or left `hiding` since
	/// [`hiding_changed`] last took them (repeats allowed).
	hiding_moved: Vec<NodeId>,
	/// Boundaries [`update_hiding`] re-checked, for tests.
	#[cfg(test)]
	hiding_examined: usize,
	/// Demand resolution publishes existing inputs, not a new DOM mutation.
	pub(crate) demand_resolution: bool,
	/// Shared `::selection` styles, with a weak handle on the vars they were
	/// computed from ([`Styles::cache_selection`]).
	selection_cache: FxHashMap<SelectionKey, (Weak<Vars>, Rc<ComputedStyle>)>,
	/// `selection_cache` size at which the next insert drops dead entries.
	selection_prune: usize,
	/// Elements whose styles read the viewport ([`note_viewport`]), so a
	/// resize visits them instead of the document ([`viewport_changed`]).
	/// Freed nodes leave it; one whose styles stopped reading goes at the
	/// next resize.
	viewport_readers: FxHashSet<NodeId>,
}

impl Default for Styles {
	fn default() -> Self {
		let mut styles = Self {
			dirty: true,
			index: RuleIndex::default(),
			keyframes: FxHashMap::default(),
			sheets: Vec::new(),
			deps: AncestorDeps::default(),
			explicit_inherit: vec![false; Property::LONGHAND_CAPACITY].into_boxed_slice(),
			uses_position: false,
			uses_siblings: false,
			uses_empty: false,
			declared: 0,
			sheet_count: 0,
			full: true,
			initial: initial_style(),
			walk: Walk::default(),
			hidden_roots: FxHashSet::default(),
			hiding: FxHashSet::default(),
			hiding_dirty: Vec::new(),
			hiding_moved: Vec::new(),
			#[cfg(test)]
			hiding_examined: 0,
			demand_resolution: false,
			selection_cache: FxHashMap::default(),
			selection_prune: SELECTION_PRUNE_MIN,
			viewport_readers: FxHashSet::default(),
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

	/// How many `@keyframes` names are registered (devtools' Memory panel).
	pub fn keyframes_len(&self) -> usize {
		self.keyframes.len()
	}

	/// Whether some selector tests class `class`: toggling another one
	/// restyles nothing.
	pub(crate) fn tests_class(&self, class: Atom) -> bool {
		self.deps.tests_class(class)
	}

	/// Whether some selector uses `:empty`: an element's content filling or
	/// emptying restyles it.
	pub(crate) const fn tests_empty(&self) -> bool {
		self.uses_empty
	}

	/// The element extensions owning a longhand some rule, keyframe or
	/// inline style declares, by [`crate::ExtensionId::bit`]: only they are
	/// asked to replace text ([`crate::ElementExtension::replace_text`]).
	pub(crate) const fn declared_extensions(&self) -> u64 {
		self.declared
	}

	/// Records the extensions an inline style declares longhands of at
	/// authoring time, before the next restyle.
	pub(crate) fn declare_inline(&mut self, inline: &InlineStyle) {
		for declaration in inline.rest() {
			self.declared |= crate::extension::owning(declaration.property);
		}
	}

	/// Whether some selector tests state `flag` on a compound that, apart
	/// from pseudo-classes, ids and attributes, `node` matches: flipping it
	/// elsewhere restyles nothing.
	pub(crate) fn tests_state(&self, node: &Node, flag: ElementState) -> bool {
		self.deps.tests_state(node, flag)
	}

	/// Schedules a full re-match and recompute.
	fn invalidate_all(&mut self) {
		self.full = true;
		self.dirty = true;
		self.selection_cache.clear();
	}

	/// Caches the `::selection` style computed under `vars`. The entry holds
	/// them weakly: their allocation stays reserved, so the address in `key`
	/// cannot come back as other vars, yet the map itself goes with its last
	/// element. Entries whose vars went are dropped whenever the cache has
	/// doubled since the last sweep.
	fn cache_selection(&mut self, key: SelectionKey, vars: &Rc<Vars>, style: Rc<ComputedStyle>) {
		if self.selection_cache.len() >= self.selection_prune {
			self
				.selection_cache
				.retain(|_, (vars, _)| vars.strong_count() > 0);
			self.selection_prune = (2 * self.selection_cache.len()).max(SELECTION_PRUNE_MIN);
		}
		self
			.selection_cache
			.insert(key, (Rc::downgrade(vars), style));
	}

	/// Drops every sheet named `name`, its rules from the index and the
	/// `@keyframes` it introduced; returns how many sheets went.
	///
	/// Accumulated flags (`explicit_inherit`, `uses_position`, `deps`) are
	/// left set: a restyle does extra work, never the wrong work.
	fn remove_sheets(&mut self, name: &str) -> usize {
		let removed: Vec<SheetRecord> = self.sheets.extract_if(.., |s| &*s.name == name).collect();
		self.forget(&removed);
		removed.len()
	}

	/// Drops the sheet at `at` in cascade order, as
	/// [`Styles::remove_sheets`] drops sheets by name.
	fn remove_sheet_at(&mut self, at: usize) -> SheetRecord {
		let removed = self.sheets.remove(at);
		self.forget(std::slice::from_ref(&removed));
		removed
	}

	/// Drops the rules of `removed` sheets from the index and the
	/// `@keyframes` they introduced.
	fn forget(&mut self, removed: &[SheetRecord]) {
		if removed.is_empty() {
			return;
		}
		let rules: Vec<Rc<Rule>> = removed
			.iter()
			.flat_map(|s| s.rules.iter().cloned())
			.collect();
		for keyframes in removed.iter().flat_map(|s| &s.keyframes) {
			self.keyframes.remove(keyframes);
		}
		self.index.remove_rules(&rules);
		if removed.iter().any(|s| !s.layers.is_empty()) {
			sheet::order_layers(self);
		}
	}
}

/// How a node is reached during a restyle walk.
#[derive(Clone, Copy, Debug, Default)]
struct Pass {
	/// Everything is recomputed (sheets or environment changed).
	full:           bool,
	/// Selectors must be re-evaluated (an ancestor's tested features changed).
	rematch:        bool,
	/// The node's siblings changed (`:nth-*`, `:first-child`…, `+`): what
	/// selectors testing its place reach is re-matched
	/// ([`matching::AncestorDeps::sibling_change`]).
	resibling:      bool,
	/// The node's previous element sibling, as the walk passed it.
	prev:           Option<NodeId>,
	/// The parent's inheritance-relevant values changed.
	recascade:      bool,
	/// With `recascade`, the parent's changed longhands when a child whose
	/// own declarations do not read them keeps its style ([`keeps_style`]).
	prune:          Option<Longhands>,
	/// The parent's custom properties that changed: a child keeping its
	/// values takes the new ones ([`revar`]).
	vars:           VarMask,
	/// The parent's computed style `Rc` changed (text nodes re-share it).
	parent_changed: bool,
	/// Descendants are resolving after being hidden, with no before-change
	/// style for CSS transitions.
	fresh:          bool,
	/// An explicit read needs current styles even below hidden boundaries.
	force:          bool,
}

/// Custom property names as a 64-bit hash filter: the variables a restyle
/// changed, so descendants whose declarations read none of them keep their
/// values. A false positive only recascades an element needlessly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct VarMask(u64);

impl VarMask {
	/// The filter bit of `name`.
	fn bit(name: &str) -> u64 {
		let mut hasher = FxHasher::default();
		name.hash(&mut hasher);
		1 << (hasher.finish() % 64)
	}

	/// Whether no variable changed.
	const fn is_empty(self) -> bool {
		self.0 == 0
	}

	/// The names whose values differ between `old` and `new` (empty when
	/// they are the same map).
	fn between(old: &Rc<Vars>, new: &Rc<Vars>) -> Self {
		if Rc::ptr_eq(old, new) {
			return Self::default();
		}
		let mut mask = 0;
		for (name, value) in old.iter() {
			if new.get(name) != Some(value) {
				mask |= Self::bit(name);
			}
		}
		for name in new.keys().filter(|name| !old.contains_key(*name)) {
			mask |= Self::bit(name);
		}
		Self(mask)
	}

	/// Whether declared value `raw` may read one of the variables.
	fn read_by(self, raw: &str) -> bool {
		let mut hit = false;
		css::for_each_var(raw, |name| hit |= self.0 & Self::bit(name) != 0);
		hit
	}
}

/// A set of longhands (bit `i` is `Property::from_index(i)`).
type Longhands = [u64; WORDS];

/// Whether longhand `p` is in `set`.
const fn has_longhand(set: &Longhands, p: Property) -> bool {
	let i = p.index();
	set[i / 64] & (1 << (i % 64)) != 0
}

/// Calls `f` with every longhand in `set`.
fn for_each_longhand(set: &Longhands, mut f: impl FnMut(Property)) {
	for (word, &bits) in set.iter().enumerate() {
		let mut rest = bits;
		while rest != 0 {
			f(Property::from_index(word * 64 + rest.trailing_zeros() as usize));
			rest &= rest - 1;
		}
	}
}

/// Inherited longhands whose computed value, undeclared, is the parent's,
/// and that no other value's computation reads: a parent's change of these
/// alone reaches children declaring none of them as a copy ([`adopts`]).
/// They are the ones toggled at runtime on whole subtrees (a disabled
/// panel, a passive card, a grab cursor).
const INDEPENDENT: [Property; 3] =
	[Property::Cursor, Property::PointerEvents, Property::Visibility];

/// What a restyle of one node changed.
#[derive(Clone, Copy, Debug, Default)]
struct Change {
	/// `computed` was replaced.
	changed: bool,
	/// Its custom properties that changed ([`Pass::vars`] of the children).
	vars:    VarMask,
	/// Children must recompute inherited values.
	inherit: bool,
	/// With `inherit`, the changed longhands when children may keep their
	/// style ([`Pass::prune`]).
	prune:   Option<Longhands>,
}

impl Change {
	/// This change followed by `later`, as children that saw neither take
	/// them: everything either changed.
	fn then(self, later: Self) -> Self {
		if !self.changed {
			return later;
		}
		if !later.changed {
			return self;
		}
		Self {
			changed: true,
			vars:    VarMask(self.vars.0 | later.vars.0),
			inherit: self.inherit || later.inherit,
			prune:   self
				.prune
				.zip(later.prune)
				.map(|(a, b)| std::array::from_fn(|i| a[i] | b[i])),
		}
	}
}

/// Whether a change of the longhands in `set` reaches the children: one is
/// inherited, explicitly inherited somewhere, or `display` ([`diff`]).
fn reaches_children(doc: &Document, set: &Longhands) -> bool {
	let mut reaches = false;
	for_each_longhand(set, |p| {
		reaches |= p.inherited() || doc.styles.explicit_inherit[p.index()] || p == Property::Display;
	});
	reaches
}

/// Restyle walk state.
#[derive(Debug, Default)]
struct Walk {
	/// Counting bloom filter of the ancestors of the element being visited.
	bloom:    Bloom,
	/// Subjects of the descendant invalidation sets of the visited element's
	/// ancestors whose tested features changed: a descendant matching one
	/// re-matches.
	subjects: Vec<(Subject, NodeId)>,
	/// The hidden boundary requested by an explicit style read.
	resolve:  Option<NodeId>,
	/// An element stopped being `display: none`.
	revealed: bool,
	/// Styled elements that became `display: none`.
	hid:      Vec<NodeId>,
	/// The elements whose children the walk is in, outermost first: the
	/// walk's own stack ([`visit`]), kept for its allocation.
	frames:   Vec<Frame>,
	/// The latest cascade results, for elements whose cascade inputs equal
	/// theirs ([`Walk::shared_style`]); kept across walks, so an element
	/// added later (a streamed row and its tokens) takes the style an
	/// identical earlier one computed.
	shared:   Vec<Shared>,
	/// The entry of `shared` the next result replaces once it is full.
	oldest:   usize,
	/// Reused buffer of [`sheet::match_rules`].
	matched:  Vec<Matched>,
}

/// How many cascade results a walk keeps for sharing: enough for the
/// distinct token kinds of a code line or the row kinds of a list.
const SHARED: usize = 8;

/// A cascade result kept for elements with the same inputs ([`Walk::shared`]).
#[derive(Debug)]
struct Shared {
	/// The matched rules of the element that computed it.
	matched:  Vec<Matched>,
	/// Its parent's computed style, held so a pointer match is that style.
	parent:   Rc<ComputedStyle>,
	/// The base style it stored.
	style:    Rc<ComputedStyle>,
	/// Its box was blockified.
	blockify: bool,
	/// It was its first style: the cascade had no previous custom properties.
	first:    bool,
	/// The viewport it was computed in (`vw` / `vh`).
	viewport: gfx::Size,
}

impl Walk {
	/// A base style a cascade gave an earlier element that equals what the
	/// cascade would compute for element `node` (no inline style,
	/// presentational hints or animation, as the element giving it had none)
	/// under `parent` with `blockify`.
	///
	/// The cascade is a pure function of its input ([`CascadeInput`]): the
	/// matched rules (compared by rule identity, the entry holding them), the
	/// parent's computed style (the same `Rc`, held by the entry),
	/// `blockify`, the viewport, and the initial style, which never changes.
	/// The previous custom properties only decide which equal `vars` map is
	/// returned: a styled element takes the style only when it holds that
	/// very map (the cascade would keep it), a first style when the giver's
	/// was a first style too or the map is the parent's (the one both
	/// cascades return then).
	fn shared_style(
		&self,
		doc: &Document,
		node: NodeId,
		parent: &Rc<ComputedStyle>,
		blockify: bool,
	) -> Option<Rc<ComputedStyle>> {
		let n = &doc.nodes[node];
		let styled = n.style.cache.styled;
		self
			.shared
			.iter()
			.find(|s| {
				let vars = || {
					if styled {
						Rc::ptr_eq(&n.style.base.vars, &s.style.vars)
					} else {
						s.first || Rc::ptr_eq(&s.style.vars, &parent.vars)
					}
				};
				Rc::ptr_eq(&s.parent, parent)
					&& s.blockify == blockify
					&& s.viewport == doc.viewport
					&& vars()
					&& s.matched == n.style.cache.matched
			})
			.map(|s| Rc::clone(&s.style))
	}

	/// Keeps the cascade result `style` of an element with `matched` rules
	/// under `parent` for later elements, replacing the oldest when full
	/// (reusing its rule list's allocation).
	fn keep_shared(
		&mut self,
		matched: &[Matched],
		parent: Rc<ComputedStyle>,
		style: Rc<ComputedStyle>,
		blockify: bool,
		first: bool,
		viewport: gfx::Size,
	) {
		if self.shared.len() < SHARED {
			let matched = matched.to_vec();
			self
				.shared
				.push(Shared { matched, parent, style, blockify, first, viewport });
			return;
		}
		let entry = &mut self.shared[self.oldest];
		entry.matched.clear();
		entry.matched.extend_from_slice(matched);
		entry.parent = parent;
		entry.style = style;
		entry.blockify = blockify;
		entry.first = first;
		entry.viewport = viewport;
		self.oldest = (self.oldest + 1) % SHARED;
	}

	/// Drops the kept cascade results (their rules were replaced).
	fn forget_shared(&mut self) {
		self.shared.clear();
		self.oldest = 0;
	}
}

/// A cascade result: another element's with the same inputs, or computed
/// here.
#[expect(
	clippy::large_enum_variant,
	reason = "lives for one element's restyle; boxing would add an allocation to every cascade"
)]
enum Cascaded {
	/// Taken from [`Walk::shared_style`].
	Shared(Rc<ComputedStyle>),
	/// Computed by [`cascade`].
	Own(ComputedStyle),
}

impl Cascaded {
	/// The style as an `Rc`, allocating only one computed here.
	fn into_rc(self) -> Rc<ComputedStyle> {
		match self {
			Self::Shared(style) => style,
			Self::Own(style) => Rc::new(style),
		}
	}
}

impl std::ops::Deref for Cascaded {
	type Target = ComputedStyle;

	fn deref(&self) -> &ComputedStyle {
		match self {
			Self::Shared(style) => style.as_ref(),
			Self::Own(style) => style,
		}
	}
}

/// Re-runs the cascade for dirty nodes, starts transitions for changed values
/// and applies the animation overlay; marks layout/paint dirty according to
/// what changed.
pub(crate) fn restyle(doc: &mut Document) {
	restyle_for(doc, None);
}

fn restyle_for(doc: &mut Document, resolve: Option<NodeId>) {
	let previous_demand = std::mem::replace(&mut doc.styles.demand_resolution, resolve.is_some());
	// Longhands registered since the last restyle: styles computed from now
	// on start from groups that hold them ([`groups`]).
	let initial = initial_style();
	if !Rc::ptr_eq(&initial, &doc.styles.initial) {
		doc.styles.initial = initial;
		doc.extensions.refresh_undeclared();
	}
	doc.styles.dirty = false;
	let full = std::mem::take(&mut doc.styles.full);
	let mut walk = std::mem::take(&mut doc.styles.walk);
	if full {
		// New sheets: the kept results' rules are gone; let them go.
		walk.forget_shared();
	}
	walk.bloom.ensure();
	walk.subjects.clear();
	walk.resolve = resolve;
	let root = doc.root();
	let pass = Pass {
		full,
		rematch: full,
		resibling: false,
		prev: None,
		recascade: full,
		prune: None,
		vars: VarMask::default(),
		parent_changed: full,
		fresh: false,
		force: false,
	};
	visit(doc, root, pass, &mut walk);
	// The walk prunes the clean subtree of an element that stopped or started
	// rendering, so the CSS effects there stop, or the CSS animations
	// configured while hidden start, now: a pass samples the changed ones.
	let hid = !walk.hid.is_empty() && anim::stop_hidden(doc, &walk.hid);
	walk.hid.clear();
	let revealed = std::mem::take(&mut walk.revealed) && anim::start_revealed(doc);
	if hid || revealed {
		visit(doc, root, Pass::default(), &mut walk);
		walk.revealed = false;
		walk.hid.clear();
	}
	doc.styles.walk = walk;
	update_hiding(doc);
	// Nothing parks while every opted-in boundary shows.
	if !doc.styles.hiding.is_empty() {
		anim::hide_deferred(doc);
	}
	// Generated-node bookkeeping during the walk may have re-set flags that the
	// walk then consumed.
	let clean = !doc.nodes[root]
		.dirty
		.intersects(Dirty::STYLE | Dirty::DESCENDANT | Dirty::ANIMATED);
	if clean && !doc.styles.full {
		doc.styles.dirty = false;
	}
	doc.styles.demand_resolution = previous_demand;
}

impl Document {
	/// Sets when `node`'s hidden descendants resolve
	/// ([`crate::Document::set_retention`]).
	pub(crate) fn set_styling(&mut self, node: NodeId, styling: Styling) {
		let on = styling == Styling::Deferred;
		let cache = &mut self.nodes[node].style.cache;
		if cache.defer_hidden != on {
			cache.defer_hidden = on;
			if on || may_skip(&self.nodes[node]) {
				add_root(&mut self.styles, node);
			} else {
				drop_root(&mut self.styles, node);
			}
			self.mark_style(node);
		}
	}

	/// Resolves live computed styles in `node`'s subtree, including omitted
	/// hidden ancestors, without forcing layout or advancing animation time.
	/// Normally a flush already resolved these values; this is only needed
	/// for explicit reads below a deferred boundary ([`Styling::Deferred`]).
	pub fn resolve_styles(&mut self, node: NodeId) {
		if self.styles.dirty {
			restyle(self);
		}
		if self.styles.hidden_roots.is_empty() {
			return;
		}
		let root = match deferred_ancestor(self, node) {
			Some(root) => root,
			// Nothing above omitted `node`'s inputs, and the restyle above left
			// its subtree current: a forced pass would find nothing to replay.
			None
				if !self.styles.dirty
					&& self.styles.hiding_dirty.is_empty()
					&& !replays_below(self, node) =>
			{
				return;
			},
			None => node,
		};
		request_resolution(self, root);
		restyle_for(self, Some(root));
	}

	/// [`Self::resolve_styles`] only when a pending change may reach `node`
	/// or one of its ancestors ([`may_restyle`]): what a text update reads
	/// from them is current afterwards, and a pending change elsewhere stays
	/// batched.
	pub fn resolve_pending_styles(&mut self, node: NodeId) {
		if self.styles.dirty && may_restyle(self, node) {
			self.resolve_styles(node);
		}
	}
}

/// Whether a forced resolution of `node`'s subtree would replay anything
/// there: a node in it omitted its descendants, hides them now, moved out
/// of a deferred subtree or parked its animations for a reveal.
fn replays_below(doc: &Document, node: NodeId) -> bool {
	let mut stack: SmallVec<[NodeId; 32]> = SmallVec::new();
	stack.push(node);
	while let Some(id) = stack.pop() {
		let n = &doc.nodes[id];
		let cache = &n.style.cache;
		let pending = cache.deferred || cache.deferred_move || cache.resume_animation;
		if pending || hides(&doc.nodes, id) {
			return true;
		}
		stack.extend_from_slice(&n.children);
	}
	false
}

/// The outermost deferred ancestor of `node`, including itself.
fn deferred_ancestor(doc: &Document, node: NodeId) -> Option<NodeId> {
	let mut at = Some(node);
	let mut deferred = None;
	while let Some(id) = at {
		let n = &doc.nodes[id];
		if n.style.cache.deferred {
			deferred = Some(id);
		}
		at = n.parent;
	}
	deferred
}

/// Resolves pending hidden inputs before an API samples a node's base style.
/// Unlike `resolve_styles`, this leaves ordinary eager callers unchanged.
pub(crate) fn resolve_deferred(doc: &mut Document, node: NodeId) {
	if doc.styles.hidden_roots.is_empty() {
		return;
	}
	let Some(root) = deferred_ancestor(doc, node) else {
		return;
	};
	request_resolution(doc, root);
	restyle_for(doc, Some(root));
}

/// Routes a demand read through the normal ancestor walk without reporting
/// a DOM change or needlessly re-matching the boundary itself.
fn request_resolution(doc: &mut Document, node: NodeId) {
	let mut at = Some(node);
	while let Some(id) = at {
		doc.nodes[id].dirty.insert(Dirty::DESCENDANT);
		at = doc.nodes[id].parent;
	}
	doc.styles.dirty = true;
}

/// Whether `node` is a boundary that hides its subtree now: opted in
/// ([`Styling::Deferred`]) and `display: none`, or skipping its
/// contents ([`crate::visibility`]).
pub(crate) fn hides(nodes: &Nodes, node: NodeId) -> bool {
	let n = &nodes[node];
	(n.style.cache.defer_hidden && n.style.computed.is(Property::Display, Keyword::None))
		|| crate::visibility::skips(n)
}

/// Whether `node`'s `content-visibility` may skip its contents (`auto` or
/// `hidden`): a hidden boundary of its own.
fn may_skip(node: &Node) -> bool {
	matches!(
		node.style.computed.keyword(Property::ContentVisibility),
		Some(Keyword::Auto | Keyword::Hidden)
	)
}

/// Registers `node` as a hidden boundary while its `content-visibility` may
/// skip its contents (`on`).
pub(crate) fn content_visibility_changed(doc: &mut Document, node: NodeId, on: bool) {
	if on {
		add_root(&mut doc.styles, node);
	} else if doc.nodes[node].style.cache.defer_hidden {
		hiding_touched(doc, node);
	} else {
		drop_root(&mut doc.styles, node);
	}
}

/// Registers `node` as a hidden boundary; the next restyle checks whether it
/// hides.
fn add_root(styles: &mut Styles, node: NodeId) {
	styles.hidden_roots.insert(node);
	styles.hiding_dirty.push(node);
}

/// Unregisters `node` as a hidden boundary, which then hides nothing.
fn drop_root(styles: &mut Styles, node: NodeId) {
	if styles.hidden_roots.remove(&node) && styles.hiding.remove(&node) {
		styles.hiding_moved.push(node);
	}
}

/// Drops a freed node from the hidden boundaries.
pub(crate) fn freed(styles: &mut Styles, node: NodeId) {
	if !styles.hidden_roots.is_empty() {
		drop_root(styles, node);
	}
	styles.viewport_readers.remove(&node);
}

/// Files `node` under [`Styles::viewport_readers`] when one of its styles
/// reads the viewport.
fn note_viewport(doc: &mut Document, node: NodeId) {
	let n = &doc.nodes[node];
	let s = &n.style;
	if !n.is_text()
		&& n.pseudo.is_none()
		&& (s.base.reads_viewport || s.computed.reads_viewport || pseudo_reads_viewport(s))
	{
		doc.styles.viewport_readers.insert(node);
	}
}

/// Notes that an input of [`hides`] changed for `node` (its skipped state):
/// the next restyle re-checks it if it is a hidden boundary.
pub(crate) fn hiding_touched(doc: &mut Document, node: NodeId) {
	let styles = &mut doc.styles;
	if styles.hidden_roots.contains(&node) {
		styles.hiding_dirty.push(node);
	}
}

/// [`hiding_touched`] when `node`'s computed style goes from `old` to `new`
/// and that changes what [`hides`] reads (`display: none`,
/// `content-visibility: hidden`).
fn restyled_boundary(doc: &mut Document, node: NodeId, old: &ComputedStyle, new: &ComputedStyle) {
	if doc.styles.hidden_roots.is_empty() {
		return;
	}
	let reads = |s: &ComputedStyle| {
		(s.is(Property::Display, Keyword::None), s.is(Property::ContentVisibility, Keyword::Hidden))
	};
	if reads(old) != reads(new) {
		hiding_touched(doc, node);
	}
}

/// Re-checks [`hides`] for the boundaries whose inputs changed since the
/// last restyle, not for every boundary, keeping `hiding` current.
fn update_hiding(doc: &mut Document) {
	let nodes = &doc.nodes;
	let styles = &mut doc.styles;
	for id in styles.hiding_dirty.drain(..) {
		#[cfg(test)]
		{
			styles.hiding_examined += 1;
		}
		let now = styles.hidden_roots.contains(&id) && nodes.contains_key(id) && hides(nodes, id);
		let moved = if now {
			styles.hiding.insert(id)
		} else {
			styles.hiding.remove(&id)
		};
		if moved {
			styles.hiding_moved.push(id);
		}
	}
}

/// Resolves the contents a skipped element deferred now that it is
/// relevant: the next restyle replays them like a revealed hidden boundary.
pub(crate) fn reveal_skipped(doc: &mut Document, node: NodeId) {
	request_resolution(doc, node);
}

/// Moves into `out` the boundaries that started or stopped hiding
/// ([`hides`]) since the last call: the answers of [`hidden_boundary_memo`]
/// hold across passes but for those boundaries' subtrees (and moved ones).
pub(crate) fn hiding_changed(doc: &mut Document, out: &mut Vec<NodeId>) {
	out.append(&mut doc.styles.hiding_moved);
}

/// Whether the pending restyle may change the computed style of `node` or an
/// ancestor (all a text replacement reads,
/// [`Document::resolve_pending_styles`]): one of them is marked (classes,
/// attributes, state, inline style, animated or viewport-read values), had its
/// child list or a sibling-tested feature of a child change ([`child_marked`];
/// removals mark the parent), or defers hidden descendants; or everything
/// restyles. Elsewhere a pending change reaches none of them.
pub(crate) fn may_restyle(doc: &Document, node: NodeId) -> bool {
	doc.styles.full
		|| doc.inclusive_ancestors(node).any(|id| {
			let n = &doc.nodes[id];
			let cache = &n.style.cache;
			n.dirty
				.intersects(Dirty::STYLE | Dirty::CASCADE | Dirty::ANIMATED)
				|| cache.children_marked
				|| cache.deferred
				|| cache.deferred_move
		})
}

/// Whether an opted-in hidden ancestor excludes `node` from rendering.
pub(crate) fn hidden_boundary(nodes: &Nodes, node: NodeId) -> bool {
	let mut at = nodes[node].parent;
	while let Some(id) = at {
		if hides(nodes, id) {
			return true;
		}
		at = nodes[id].parent;
	}
	false
}

/// [`hidden_boundary`] for many nodes in one pass: `memo` keeps, for every
/// node walked, whether it or an ancestor hides, so an ancestor the nodes
/// share is walked once per pass instead of once per node below it. The
/// answers hold while no node moves and no boundary shows or hides; `path`
/// is scratch.
pub(crate) fn hidden_boundary_memo(
	nodes: &Nodes,
	node: NodeId,
	memo: &mut FxHashMap<NodeId, bool>,
	path: &mut Vec<NodeId>,
) -> bool {
	path.clear();
	let mut at = nodes[node].parent;
	let hidden = loop {
		let Some(id) = at else {
			break false;
		};
		if let Some(&known) = memo.get(&id) {
			break known;
		}
		path.push(id);
		if hides(nodes, id) {
			break true;
		}
		at = nodes[id].parent;
	};
	memo.extend(path.drain(..).map(|id| (id, hidden)));
	hidden
}

/// Whether [`deferred_animation`] parked `node`'s CSS effects for the reveal
/// and no pass has resolved it since.
pub(crate) fn awaits_reveal(nodes: &Nodes, node: NodeId) -> bool {
	nodes[node].style.cache.resume_animation
}

/// Carries invalidation out of a hidden boundary before the old parent is
/// unlinked. Reparenting cannot discard its unpublished inherited values.
pub(crate) fn moving(doc: &mut Document, node: NodeId) {
	if !doc.styles.hidden_roots.is_empty() && deferred_ancestor(doc, node).is_some() {
		doc.nodes[node].style.cache.deferred_move = true;
	}
}

/// Invalidation that would be lost by omitting a boundary's children.
#[derive(Clone, Copy)]
struct DeferredPlan {
	/// Everything below recomputes ([`Pass::full`]).
	full:    bool,
	/// Every descendant re-matches.
	rematch: bool,
	/// What the boundary's restyle changed.
	change:  Change,
	/// A descendant is dirty.
	dirty:   bool,
	/// The boundary's display before this pass.
	display: Option<Keyword>,
}

/// Records sparse animation work beneath an omitted boundary, without
/// scheduling a visible ancestor pass: on reveal the node's CSS effects
/// resume where the timeline is, and the ones never started start.
pub(crate) fn deferred_animation(doc: &mut Document, node: NodeId) {
	doc.nodes[node].style.cache.resume_animation = true;
	doc.nodes[node].dirty.insert(Dirty::ANIMATED);
	let mut at = doc.nodes[node].parent;
	while let Some(id) = at {
		if hides(&doc.nodes, id) {
			doc.nodes[id].style.cache.deferred_dirty = true;
			break;
		}
		let n = &mut doc.nodes[id];
		n.dirty.insert(Dirty::DESCENDANT);
		at = n.parent;
	}
}

/// Marks the elements below `node` that have CSS animations to be retimed
/// ([`anim::retime`]) after `node`'s [`Document::retime_subtree`] delay
/// changed: what an `animation-delay` rule on `node *` would restyle every
/// descendant for, only these update, when the walk reaches them (the next
/// pass, or on the reveal of a hidden boundary on the way, as any dirty
/// path).
pub(crate) fn retime_below(doc: &mut Document, node: NodeId) {
	let mut stack = doc.nodes[node].children.clone();
	let mut marked = false;
	while let Some(id) = stack.pop() {
		let n = &mut doc.nodes[id];
		// The rule it stands for matches elements, not pseudo-elements.
		if n.pseudo.is_some() || n.is_text() {
			continue;
		}
		stack.extend_from_slice(&n.children);
		if !anim::has_css_animations(&n.anim) {
			continue;
		}
		n.style.cache.retime = true;
		n.dirty.insert(Dirty::ANIMATED);
		marked = true;
		let mut at = n.parent;
		while let Some(p) = at.filter(|&p| p != node) {
			let n = &mut doc.nodes[p];
			n.dirty.insert(Dirty::DESCENDANT);
			at = n.parent;
		}
	}
	if !marked {
		return;
	}
	let mut at = Some(node);
	while let Some(id) = at {
		let n = &mut doc.nodes[id];
		if n.dirty.contains(Dirty::DESCENDANT) {
			break;
		}
		n.dirty.insert(Dirty::DESCENDANT);
		at = n.parent;
	}
	doc.styles.dirty = true;
}

/// Omits hidden children without discarding sparse dirty paths or promoting
/// the boundary's own changes (a hide/show, inherited values) into a full
/// subtree cascade: the reveal recascades what their union reaches. Active
/// descendant invalidation subjects (a hidden pane losing `:hover`) are kept
/// for the reveal, which re-matches only what they reach.
fn defer_children(
	doc: &mut Document,
	node: NodeId,
	force: bool,
	subjects: usize,
	plan: DeferredPlan,
	walk: &mut Walk,
) -> bool {
	if force || !hides(&doc.nodes, node) {
		return false;
	}
	let n = &doc.nodes[node];
	let has_children = !n.children.is_empty();
	let cache = &mut doc.nodes[node].style.cache;
	if !cache.deferred {
		cache.deferred_display = plan.display;
	}
	cache.deferred = has_children;
	cache.deferred_full |= plan.full;
	cache.deferred_rematch |= plan.rematch;
	cache.deferred_change = cache.deferred_change.then(plan.change);
	cache.deferred_dirty |= plan.dirty;
	if cache.deferred_full || cache.deferred_rematch {
		// The replay re-matches everything the subjects reach.
		cache.deferred_subjects.clear();
	} else if has_children {
		for (subject, root) in &walk.subjects {
			push_subject(&mut cache.deferred_subjects, subject, *root);
		}
	}
	walk.subjects.truncate(subjects);
	clear_style_flags(doc, node);
	true
}

/// Clears the flags the style stage consumes.
fn clear_style_flags(doc: &mut Document, node: NodeId) {
	let n = &mut doc.nodes[node];
	n.dirty
		.remove(Dirty::STYLE | Dirty::DESCENDANT | Dirty::ANIMATED | Dirty::CASCADE);
	n.style.cache.deferred_move = false;
	n.style.cache.resume_animation = false;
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
	let tested = doc.styles.deps.selector_attrs.contains(&name);
	if !tested && (name.is("title") || name.text().starts_with("aria-")) {
		// Only the tooltip and the accessibility tree read it (ARIA: only
		// the accessibility tree), both from the document as it is.
		doc.changed(node);
	} else if !svg || tested {
		doc.mark_style(node);
	} else if presentation_property(tag, name).is_some() {
		doc.mark_cascade(node);
	} else {
		doc.mark_paint(node);
	}
}

/// Marks the elements whose `:has()` a change at element `node` may flip
/// (its features changed, it was inserted, or it is about to leave) for
/// re-matching, with what their `:has()` decides for
/// ([`matching::AncestorDeps::has_anchors`]).
pub(crate) fn mark_has_anchors(doc: &mut Document, node: NodeId) {
	let n = &doc.nodes[node];
	if n.is_text() || n.pseudo.is_some() {
		return;
	}
	let mut anchors = SmallVec::new();
	doc.styles.deps.has_anchors(doc, node, &mut anchors);
	for (anchor, reach) in anchors {
		let target = match reach {
			HasReach::Anchor => anchor,
			HasReach::Siblings => doc.nodes[anchor].parent.unwrap_or(anchor),
		};
		let cache = &mut doc.nodes[target].style.cache;
		match reach {
			HasReach::Anchor => cache.has_changed = true,
			HasReach::Siblings => cache.rematch_below = true,
		}
		doc.mark_own_style(target);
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

/// Whether element `node` matches `:empty`: no children but generated ones
/// and zero-length text.
pub(crate) fn is_empty(doc: &Document, node: NodeId) -> bool {
	doc.nodes[node]
		.children
		.iter()
		.all(|&c| !has_content(doc, c))
}

/// Whether child `node` makes its parent non-`:empty` (an element that is
/// not generated, non-empty text).
pub(crate) fn has_content(doc: &Document, node: NodeId) -> bool {
	let n = &doc.nodes[node];
	match &n.kind {
		NodeKind::Text(text) => !text.is_empty(),
		NodeKind::Element(_) => n.pseudo.is_none(),
	}
}

/// Restyles `root` and, where needed, its subtree, depth first. The walk
/// keeps its own stack of [`Frame`]s instead of recursing, so a DOM of any
/// depth restyles in constant native stack.
fn visit(doc: &mut Document, root: NodeId, pass: Pass, walk: &mut Walk) {
	let mut frames = std::mem::take(&mut walk.frames);
	frames.extend(enter(doc, root, pass, walk));
	while let Some(frame) = frames.last_mut() {
		if let Some((child, pass)) = frame.next_child(doc) {
			if !untouched(doc, child, &pass, walk) {
				frames.extend(enter(doc, child, pass, walk));
			}
		} else if let Some(frame) = frames.pop() {
			frame.leave(doc, walk);
		}
	}
	walk.frames = frames;
}

/// Whether entering `node` with `pass` would do nothing: the pass carries no
/// change to it, no walk state reaches it, and it has no flag or pending
/// hidden-boundary work. The clean children of an element on a dirty path
/// are skipped without running [`enter`].
fn untouched(doc: &Document, node: NodeId, pass: &Pass, walk: &Walk) -> bool {
	if pass.force
		|| pass.full
		|| pass.rematch
		|| pass.resibling
		|| pass.recascade
		|| !walk.subjects.is_empty()
		|| walk.resolve == Some(node)
	{
		return false;
	}
	let n = &doc.nodes[node];
	let cache = &n.style.cache;
	// Text re-shares a replaced parent style; elements read only `recascade`.
	!(pass.parent_changed && n.is_text())
		&& cache.styled
		&& !(cache.deferred || cache.deferred_move || cache.resume_animation)
		&& !n
			.dirty
			.intersects(Dirty::STYLE | Dirty::DESCENDANT | Dirty::ANIMATED | Dirty::CASCADE)
}

/// Restyles `node`; returns the frame entering its children when the walk
/// goes on below it.
fn enter(doc: &mut Document, node: NodeId, mut pass: Pass, walk: &mut Walk) -> Option<Frame> {
	let n = &doc.nodes[node];
	pass.force |= walk.resolve == Some(node);
	if n.style.cache.deferred_move {
		pass.full = true;
		pass.rematch = true;
		pass.recascade = true;
		pass.prune = None;
		pass.parent_changed = true;
		pass.fresh = true;
	}
	let flags = n.dirty;
	let resume_animation = n.style.cache.resume_animation;
	if resume_animation {
		pass.fresh = true;
	}
	if n.is_text() {
		if pass.force
			|| pass.parent_changed
			|| pass.full
			|| flags.contains(Dirty::STYLE)
			|| !n.style.cache.styled
		{
			sync_text(doc, node);
		}
		clear_style_flags(doc, node);
		return None;
	}
	let styled = n.style.cache.styled;
	let style_dirty = flags.contains(Dirty::STYLE) || !styled;
	let animated = flags.contains(Dirty::ANIMATED);
	let cascade_dirty = flags.contains(Dirty::CASCADE);
	// A sibling change re-matches only what selectors testing an element's
	// place can reach: the node when one tests the subject's, its subtree
	// when one tests an ancestor's. Toggling a class on one child does not
	// re-match every sibling and its whole subtree.
	let (resibling, resibling_below) = if pass.resibling && n.pseudo.is_none() {
		// `+` selectors see only the previous sibling: whether it changed.
		let prev = pass.prev.map_or_default(|p| {
			let mut hasher = FxHasher::default();
			hash_sibling(doc, p, &mut hasher);
			hasher.finish() | 1
		});
		let adjacent = std::mem::replace(&mut doc.nodes[node].style.cache.prev, prev) != prev;
		doc.styles
			.deps
			.sibling_change(doc, node, adjacent, &walk.bloom)
	} else {
		(false, false)
	};
	// Its CSS animations are retimed for an ancestor's changed
	// [`Document::retime_subtree`] delay ([`retime_below`]).
	let retime = std::mem::take(&mut doc.nodes[node].style.cache.retime);
	// A `:has()` here or on a child may match differently
	// ([`mark_has_anchors`]); both come with `Dirty::STYLE`.
	let has_changed = std::mem::take(&mut doc.nodes[node].style.cache.has_changed);
	let rematch_below = std::mem::take(&mut doc.nodes[node].style.cache.rematch_below);
	let n = &doc.nodes[node];
	// Below an element whose features an ancestor compound tests, what
	// matches one of those selectors' subjects re-matches.
	let subject = !pass.rematch
		&& !walk.subjects.is_empty()
		&& n.pseudo.is_none()
		&& matches_any(doc, node, &walk.subjects);
	// Only the parent's computed values changed: no selector match to redo.
	let clean = styled
		&& n.pseudo.is_none()
		&& !(pass.rematch
			|| resibling
			|| resibling_below
			|| subject
			|| animated
			|| cascade_dirty
			|| flags.contains(Dirty::STYLE));
	// A change of the parent's inherited values leaves alone a child whose
	// own declarations do not read the changed ones.
	let keep = pass.recascade
		&& clean
		&& pass
			.prune
			.is_some_and(|changed| keeps_style(doc, node, &changed));
	// A child declaring none of the changed ones, all independent, takes
	// them over as they are ([`adopts`]).
	let adopt = pass.recascade
		&& clean
		&& !keep
		&& pass.vars.is_empty()
		&& pass
			.prune
			.is_some_and(|changed| adopts(doc, node, &changed));
	let recascade = pass.recascade && !keep && !adopt;
	// A kept style still takes the parent's changed custom properties.
	let revar = keep && !pass.vars.is_empty();
	if !(pass.force
		|| pass.rematch
		|| resibling
		|| resibling_below
		|| subject
		|| recascade
		|| adopt
		|| revar
		|| style_dirty
		|| animated
		|| cascade_dirty
		|| flags.contains(Dirty::DESCENDANT)
		|| (n.style.cache.deferred && (pass.force || !hides(&doc.nodes, node))))
	{
		// Nothing here or below is dirty; only active subjects reach below.
		if !walk.subjects.is_empty() && n.pseudo.is_none() {
			let subjects = walk.subjects.len();
			let deferred = DeferredPlan {
				full:    false,
				rematch: false,
				change:  Change::default(),
				dirty:   flags.contains(Dirty::DESCENDANT),
				display: n.style.computed.keyword(Property::Display),
			};
			if !defer_children(doc, node, pass.force, subjects, deferred, walk) {
				return Some(Frame::element(doc, node, ChildPlan::default(), subjects, walk));
			}
		}
		return None;
	}
	if n.pseudo.is_some() {
		return enter_generated(doc, node, pass, animated);
	}

	let display_before = n.style.computed.keyword(Property::Display);
	let parent = n.parent;
	let mut rematch_children = pass.rematch || resibling_below || rematch_below;
	let rematch = pass.rematch || resibling || subject;
	let mut need_cascade = recascade || !styled || cascade_dirty;
	let subjects = walk.subjects.len();
	let mut moved = false;
	let mut rules_changed = false;
	if rematch || style_dirty {
		let mut matched = std::mem::take(&mut walk.matched);
		sheet::match_rules(doc, node, &walk.bloom, &mut matched);
		let n = &doc.nodes[node];
		let sig = MatchSig::capture(n);
		let cache = &n.style.cache;
		moved = cache.sig.parent != sig.parent;
		// A changed feature (or `:has()`) that an ancestor compound tests
		// re-matches the descendants matching those selectors' subjects; a new
		// or moved element (or a universal subject not tied to a keyed compound
		// by `>` steps) re-matches its whole subtree.
		let deps = &doc.styles.deps;
		if !rematch_children
			&& (!styled
				|| moved
				|| (sig != cache.sig
					&& !sig.descendant_subjects(&cache.sig, n.tag(), deps, node, &mut walk.subjects))
				|| (has_changed && !sig.has_subjects(n.tag(), deps, node, &mut walk.subjects)))
		{
			rematch_children = true;
		}
		// A moved element inherits from a new parent.
		need_cascade |= moved;
		let has_inline = n.inline.as_ref().is_some_and(|i| !i.is_empty());
		// SVG elements may have presentational hints from changed attributes.
		let hinted = n.tag().is_some_and(|t| t == Tag::Svg || t.is_svg_content());
		rules_changed = cache.matched != matched;
		if rules_changed || has_inline || cache.had_inline || hinted {
			need_cascade = true;
		}
		let cache = &mut doc.nodes[node].style.cache;
		if rules_changed {
			cache.matched.clone_from(&matched);
		}
		cache.sig = sig;
		cache.had_inline = has_inline;
		matched.clear();
		walk.matched = matched;
	}

	if rematch || style_dirty || need_cascade {
		doc.flush_times.restyled += 1;
		#[cfg(feature = "inspect")]
		if let Some(trace) = &mut doc.work_trace {
			trace.restyled.push(node);
		}
	}
	let mut base_changed = false;
	// What changed in the element's custom properties.
	let mut vars = VarMask::default();
	if revar && !need_cascade {
		match self::revar(doc, node, pass.vars) {
			Revar::Same => {},
			Revar::Cascade => need_cascade = true,
			Revar::Swapped(new, changed) => {
				base_changed = true;
				vars = changed;
				let new = Rc::new(*new);
				let old = Rc::clone(&doc.nodes[node].style.base);
				anim::style_changed(doc, node, Some(&old), &new);
				doc.nodes[node].style.base = new;
			},
		}
		if need_cascade {
			doc.flush_times.restyled += 1;
			#[cfg(feature = "inspect")]
			if let Some(trace) = &mut doc.work_trace {
				trace.restyled.push(node);
			}
		}
	}
	if adopt && let (Some(changed), Some(parent)) = (pass.prune, parent) {
		let old = Rc::clone(&doc.nodes[node].style.base);
		if let Some(new) = old.adopting(&doc.nodes[parent].style.computed, &changed) {
			base_changed = true;
			let new = Rc::new(new);
			anim::style_changed(doc, node, Some(&old), &new);
			doc.nodes[node].style.base = new;
		}
	}
	if need_cascade {
		let root = doc.root();
		let n = &doc.nodes[node];
		let parent_style = parent.map(|p| Rc::clone(&doc.nodes[p].style.computed));
		let blockify = node == root || parent_style.as_deref().is_some_and(is_flex_or_grid);
		let has_inline = n.inline.as_ref().is_some_and(|i| !i.is_empty());
		let hinted = n.tag().is_some_and(|t| t == Tag::Svg || t.is_svg_content());
		// Without inline style, presentational hints (SVG) or an animation,
		// the element's cascade reads only what an earlier element's may have
		// read: identical siblings (code tokens, list rows) take one style.
		let shares = !has_inline && !hinted && !animated && n.anim.overlay().is_empty();
		let shared = parent_style
			.as_ref()
			.filter(|_| shares)
			.and_then(|p| walk.shared_style(doc, node, p, blockify));
		let reused = shared.is_some();
		let new = if let Some(style) = shared {
			Cascaded::Shared(style)
		} else {
			let hints = presentational_hints(n);
			Cascaded::Own(cascade(&CascadeInput {
				matched: &n.style.cache.matched,
				pseudo: None,
				inline: n.inline.as_deref(),
				hints: &hints,
				parent: parent_style.as_deref(),
				initial: &doc.styles.initial,
				viewport: doc.viewport,
				blockify,
				svg_content: n.tag().is_some_and(Tag::is_svg_content),
				old_vars: styled.then_some(&n.style.base.vars),
			}))
		};
		let own_vars = parent_style
			.as_deref()
			.is_none_or(|p| !Rc::ptr_eq(&new.vars, &p.vars));
		let cache = &n.style.cache;
		if styled && !Rc::ptr_eq(&n.style.base.vars, &new.vars) {
			// Unless the element declares variables (now or before), its are
			// the parent's, which changed as `pass.vars` says.
			vars = if cache.own_vars || own_vars || pass.vars.is_empty() {
				VarMask::between(&n.style.base.vars, &new.vars)
			} else {
				pass.vars
			};
		}
		if !styled || *n.style.base != *new {
			base_changed = true;
			let new = new.into_rc();
			let old = (styled && !pass.fresh).then(|| Rc::clone(&n.style.base));
			anim::style_changed(doc, node, old.as_deref(), &new);
			doc.nodes[node].style.base = new;
		} else if pass.fresh {
			// An initially hidden node may keep the same base on reveal, but
			// still needs to start its CSS animations at reveal time.
			let base = Rc::clone(&n.style.base);
			anim::style_changed(doc, node, None, &base);
		}
		let cache = &mut doc.nodes[node].style.cache;
		cache.own_vars = own_vars;
		cache.had_inline = has_inline;
		if shares
			&& !reused
			&& let Some(parent) = parent_style
		{
			let n = &doc.nodes[node];
			let (style, viewport) = (Rc::clone(&n.style.base), doc.viewport);
			walk.keep_shared(&n.style.cache.matched, parent, style, blockify, !styled, viewport);
		}
	} else if resume_animation {
		let base = Rc::clone(&doc.nodes[node].style.base);
		anim::style_changed(doc, node, None, &base);
	}
	// Unless the CSS animations were just updated against the base style, an
	// ancestor's changed [`Document::retime_subtree`] delay, or a move under
	// another, retimes them.
	let synced = base_changed || (need_cascade && pass.fresh) || (!need_cascade && resume_animation);
	let retimed = !synced
		&& styled
		&& (retime || (moved && anim::retimes_after_move(&doc.nodes, &doc.anim, node)));
	if retimed {
		anim::retime(doc, node);
	}
	let animated = animated || retimed;
	let mut change = finalize(doc, node, base_changed, animated || pass.fresh, !styled, vars);
	doc.nodes[node].style.cache.styled = true;
	let none = doc.nodes[node]
		.style
		.computed
		.is(Property::Display, Keyword::None);
	walk.revealed |= display_before == Some(Keyword::None) && !none;
	if styled && none && display_before != Some(Keyword::None) {
		walk.hid.push(node);
	}

	// Pseudo-element styles read the element's matched rules (a re-match
	// that finds the same ones leaves them), the sheets' initial style, and,
	// as their parent, its computed style the way its children's cascades
	// do: a change of no inherited, explicitly inherited or custom property
	// and not of `display` (`change.inherit` false) leaves them as they are,
	// unless one reads the viewport (a resize re-cascades the element).
	// Generated text also reads the element's attributes (`attr()`; a change
	// marks it).
	// Generated children exist only for the pseudo-elements styled at the
	// last synchronization: a host with none before or after has nothing to
	// synchronize (no child list to search).
	let generated = |s: &NodeStyle| s.before.is_some() || s.after.is_some() || s.marker.is_some();
	let pseudo = !styled
		|| pass.full
		|| rules_changed
		|| change.inherit
		|| (need_cascade && pseudo_reads_viewport(&doc.nodes[node].style));
	let had = generated(&doc.nodes[node].style);
	if pseudo {
		update_pseudo_styles(doc, node);
	}
	note_viewport(doc, node);
	if (pseudo || style_dirty) && (had || generated(&doc.nodes[node].style)) {
		sync_generated(doc, node);
	}

	let deferred = DeferredPlan {
		full: pass.full,
		rematch: rematch_children,
		change,
		// Retimed animations below ([`retime_below`]) mark it too.
		dirty: doc.nodes[node].dirty.contains(Dirty::DESCENDANT),
		display: display_before,
	};
	if defer_children(doc, node, pass.force, subjects, deferred, walk) {
		return None;
	}
	let display = doc.nodes[node].style.computed.keyword(Property::Display);
	let cache = &mut doc.nodes[node].style.cache;
	let replay = std::mem::take(&mut cache.deferred);
	let replay_full = std::mem::take(&mut cache.deferred_full);
	let replay_rematch = std::mem::take(&mut cache.deferred_rematch);
	let replay_change = std::mem::take(&mut cache.deferred_change);
	let replay_dirty = std::mem::take(&mut cache.deferred_dirty);
	let replay_subjects = std::mem::take(&mut cache.deferred_subjects);
	let previous_display = cache.deferred_display.take();
	if replay && !replay_full {
		// The children last resolved under the style before the first omitted
		// change: they take everything changed since as one change.
		change = replay_change.then(change);
		if let Some(prune) = &mut change.prune {
			// `none` was never published below this boundary: only a display
			// other than the one they resolved under reaches them (a demand
			// read while hidden publishes blockification under `none`).
			let i = Property::Display.index();
			if previous_display == display {
				prune[i / 64] &= !(1 << (i % 64));
			} else {
				prune[i / 64] |= 1 << (i % 64);
			}
			change.inherit = !change.vars.is_empty() || reaches_children(doc, prune);
		} else if previous_display != display {
			change.changed = true;
			change.inherit = true;
		}
	}
	if replay_dirty {
		doc.nodes[node].dirty.insert(Dirty::DESCENDANT);
	}
	// Left with this element by `visit_children`, as its own subjects are.
	for (subject, root) in &replay_subjects {
		push_subject(&mut walk.subjects, subject, *root);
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
	let marked = std::mem::take(&mut doc.nodes[node].style.cache.children_marked);
	let siblings_changed = doc.styles.uses_siblings && (style_dirty || replay || marked) && {
		let sig = sibling_signature(doc, node);
		std::mem::replace(&mut doc.nodes[node].style.cache.siblings, sig) != sig
	};
	let plan = ChildPlan {
		full: pass.full || replay_full,
		rematch: rematch_children || replay_rematch,
		siblings_changed,
		edge_changed,
		change,
		fresh: pass.fresh || replay,
		force: pass.force,
	};
	Some(Frame::element(doc, node, plan, subjects, walk))
}

/// How the walk enters an element's children.
#[derive(Debug, Default)]
struct ChildPlan {
	/// Everything is recomputed.
	full:             bool,
	/// Every descendant re-matches.
	rematch:          bool,
	/// The element children changed (`:nth-*`, `+`).
	siblings_changed: bool,
	/// Children whose `:first-child` / `:last-child` state may have changed.
	edge_changed:     SmallVec<[NodeId; 4]>,
	/// What the element's restyle changed.
	change:           Change,
	/// No before-change style for descendants catching up after hiding.
	fresh:            bool,
	/// An explicit read includes hidden descendants.
	force:            bool,
}

impl ChildPlan {
	/// How the walk reaches `child`, after element sibling `prev`.
	fn pass(&self, child: NodeId, prev: Option<NodeId>) -> Pass {
		Pass {
			full: self.full,
			rematch: self.full || self.rematch,
			resibling: self.siblings_changed || self.edge_changed.contains(&child),
			prev,
			recascade: self.full || self.change.inherit,
			prune: if self.full { None } else { self.change.prune },
			vars: self.change.vars,
			parent_changed: self.full || self.change.changed,
			fresh: self.fresh,
			force: self.force,
		}
	}
}

/// A node whose children the walk is in ([`visit`]).
#[derive(Debug)]
struct Frame {
	node: NodeId,
	/// Its child count: visiting a child can change that child's generated
	/// children, but never this sibling list (the host's generated children
	/// were synchronized when it was entered).
	len:  usize,
	/// The index of the child the walk enters next.
	next: usize,
	kind: FrameKind,
}

/// What a [`Frame`] enters its node's children with.
#[derive(Debug)]
enum FrameKind {
	/// An element's children, entered as `plan` says.
	Element {
		plan:     ChildPlan,
		/// The descendant invalidation subjects there were before the
		/// element pushed its own.
		subjects: usize,
		/// The last element child visited (`+` selectors).
		prev:     Option<NodeId>,
		/// The list items visited (`::marker` ordinals).
		ordinal:  usize,
	},
	/// A generated node's children, all entered with `pass`.
	Generated { pass: Pass },
}

impl Frame {
	/// Enters element `node`'s children as `plan` says, adding its features
	/// to the bloom filter.
	fn element(
		doc: &Document,
		node: NodeId,
		plan: ChildPlan,
		subjects: usize,
		walk: &mut Walk,
	) -> Self {
		let n = &doc.nodes[node];
		walk.bloom.push(n);
		let kind = FrameKind::Element { plan, subjects, prev: None, ordinal: 0 };
		Self { node, len: n.children.len(), next: 0, kind }
	}

	/// Finishes the child visited last (its subtree is done) and returns the
	/// next one with how the walk reaches it, if any.
	fn next_child(&mut self, doc: &mut Document) -> Option<(NodeId, Pass)> {
		if self.next > 0
			&& let FrameKind::Element { prev, ordinal, .. } = &mut self.kind
		{
			let child = doc.nodes[self.node].children[self.next - 1];
			let c = &doc.nodes[child];
			if c.pseudo.is_none() && !c.is_text() {
				*prev = Some(child);
				if c.style.computed.is(Property::Display, Keyword::ListItem) {
					*ordinal += 1;
					renumber_marker(doc, child, *ordinal);
				}
			}
		}
		if self.next == self.len {
			return None;
		}
		let child = doc.nodes[self.node].children[self.next];
		self.next += 1;
		let pass = match &self.kind {
			FrameKind::Element { plan, prev, .. } => plan.pass(child, *prev),
			FrameKind::Generated { pass } => *pass,
		};
		Some((child, pass))
	}

	/// Leaves the node, clearing its style flags. An element also drops its
	/// features from the bloom filter and the descendant invalidation
	/// subjects it pushed.
	fn leave(self, doc: &mut Document, walk: &mut Walk) {
		if let FrameKind::Element { subjects, .. } = self.kind {
			walk.bloom.pop(&doc.nodes[self.node]);
			walk.subjects.truncate(subjects);
		}
		clear_style_flags(doc, self.node);
	}
}

/// Records that element `node`, just marked for restyle
/// ([`Document::mark_style`]), may have changed its parent's
/// [`sibling_signature`]: insertions and tested class and attribute changes
/// mark the child, removals the parent itself ([`children_changed`]), so a
/// parent with neither keeps its signature without hashing its children.
pub(crate) fn child_marked(nodes: &mut Nodes, node: NodeId) {
	let n = &nodes[node];
	if n.pseudo.is_none()
		&& !n.is_text()
		&& let Some(parent) = n.parent
	{
		nodes[parent].style.cache.children_marked = true;
	}
}

/// Hash of `parent`'s element children in order with the features structural
/// selectors test on siblings: identity and tag (`:nth-*`, `:*-of-type`),
/// and only the classes, attributes and state flags a `+` step's sibling or
/// an `of S` filter tests ([`matching::AncestorDeps::sibling_classes`]), so
/// a class no such selector names (a pane shown or hidden) changes nothing.
fn sibling_signature(doc: &Document, parent: NodeId) -> u64 {
	let mut hasher = FxHasher::default();
	for &c in &doc.nodes[parent].children {
		let n = &doc.nodes[c];
		if n.pseudo.is_some() || n.is_text() {
			continue;
		}
		hash_sibling(doc, c, &mut hasher);
	}
	hasher.finish()
}

/// Hashes element `c` as selectors testing it as a sibling see it: its
/// identity and tag and the classes, attributes and state flags they test.
fn hash_sibling(doc: &Document, c: NodeId, hasher: &mut FxHasher) {
	let deps = &doc.styles.deps;
	let n = &doc.nodes[c];
	c.hash(hasher);
	n.tag().hash(hasher);
	n.element_state
		.intersection(deps.sibling_states)
		.hash(hasher);
	for class in n
		.classes
		.iter()
		.filter(|k| deps.sibling_classes.contains(k))
	{
		class.hash(hasher);
	}
	for (name, value) in n
		.attrs
		.iter()
		.filter(|(name, _)| deps.sibling_attrs.contains(name))
	{
		name.hash(hasher);
		value.text().hash(hasher);
	}
}

/// Restyles a generated `::before` / `::after` / `::marker` node from its
/// host's pseudo-element style; returns the frame entering its children.
fn enter_generated(doc: &mut Document, node: NodeId, pass: Pass, animated: bool) -> Option<Frame> {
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
		return None;
	};
	let base_changed = !styled || !Rc::ptr_eq(&new, &n.style.base);
	let vars = if styled {
		VarMask::between(&n.style.base.vars, &new.vars)
	} else {
		VarMask::default()
	};
	if base_changed {
		let old = (styled && !pass.fresh).then(|| Rc::clone(&n.style.base));
		anim::style_changed(doc, node, old.as_deref(), &new);
		doc.nodes[node].style.base = new;
	} else if pass.fresh {
		anim::style_changed(doc, node, None, &new);
	}
	let change = finalize(doc, node, base_changed, animated || pass.fresh, !styled, vars);
	doc.nodes[node].style.cache.styled = true;
	let pass = Pass {
		full:           pass.full,
		rematch:        false,
		resibling:      false,
		prev:           None,
		recascade:      change.inherit || pass.full,
		prune:          None,
		vars:           VarMask::default(),
		parent_changed: change.changed || pass.full,
		fresh:          pass.fresh,
		force:          pass.force,
	};
	let len = doc.nodes[node].children.len();
	Some(Frame { node, len, next: 0, kind: FrameKind::Generated { pass } })
}

/// Applies `node`'s animation overlay onto its base without a restyle (value
/// slots, [`crate::anim`]); text children keep sharing the element's style.
/// Returns the previous computed style. Touches no dirty flags.
pub(crate) fn slot_restyle(doc: &mut Document, node: NodeId) -> Rc<ComputedStyle> {
	let n = &doc.nodes[node];
	let mut effective = (*n.style.base).clone();
	cascade::apply_overlay(&mut effective, n.anim.overlay(), doc.viewport);
	let new = Rc::new(effective);
	let old = std::mem::replace(&mut doc.nodes[node].style.computed, Rc::clone(&new));
	for i in 0..doc.nodes[node].children.len() {
		let c = doc.nodes[node].children[i];
		let t = &mut doc.nodes[c];
		if t.is_text() && Rc::ptr_eq(&t.style.computed, &old) {
			t.style.base = Rc::clone(&new);
			t.style.computed = Rc::clone(&new);
		}
	}
	note_viewport(doc, node);
	old
}

/// Points a text node's style at its parent's computed style.
fn sync_text(doc: &mut Document, node: NodeId) {
	let Some(parent) = doc.nodes[node].parent else {
		return;
	};
	let style = Rc::clone(&doc.nodes[parent].style.computed);
	if !doc.styles.hidden_roots.is_empty() {
		let old = Rc::clone(&doc.nodes[node].style.computed);
		restyled_boundary(doc, node, &old, &style);
	}
	let n = &mut doc.nodes[node];
	n.style.base = Rc::clone(&style);
	n.style.computed = style;
	n.style.cache.styled = true;
}

/// Applies the animation overlay onto the base style, stores the result and
/// marks layout/paint according to what changed; `vars` are the custom
/// properties that changed with the base style.
fn finalize(
	doc: &mut Document,
	node: NodeId,
	base_changed: bool,
	animated: bool,
	first: bool,
	vars: VarMask,
) -> Change {
	if !(base_changed || animated || first) {
		return Change::default();
	}
	let n = &doc.nodes[node];
	let base = Rc::clone(&n.style.base);
	let mut overlay: Longhands = [0; WORDS];
	for (property, _) in n.anim.overlay() {
		let i = property.index();
		overlay[i / 64] |= 1 << (i % 64);
	}
	let candidates: Longhands = std::array::from_fn(|i| overlay[i] | n.style.cache.overlay[i]);
	// Only overlay properties can differ from the base: skip the copy when
	// none does.
	let overlaid = n
		.anim
		.overlay()
		.iter()
		.any(|(property, value)| base.get(*property) != value);
	let computed = if overlaid {
		let mut effective = (*base).clone();
		cascade::apply_overlay(&mut effective, n.anim.overlay(), doc.viewport);
		Rc::new(effective)
	} else {
		base
	};
	let old = Rc::clone(&doc.nodes[node].style.computed);
	doc.nodes[node].style.cache.overlay = overlay;
	if !first && Rc::ptr_eq(&old, &computed) {
		return Change::default();
	}
	let (invalidation, inherit, prune) = if first {
		(Invalidation::Layout, true, None)
	} else {
		diff(
			&old,
			&computed,
			&doc.styles.explicit_inherit,
			vars,
			(!base_changed).then_some(&candidates),
		)
	};
	match invalidation {
		// SVG content has no CSS box: layout-affecting values only repaint.
		Invalidation::Layout if !doc.is_svg_content(node) => doc.relayout(node),
		Invalidation::Layout | Invalidation::Paint => doc.mark_repaint(node),
		Invalidation::Composite => doc.recomposite(node),
		Invalidation::None => {},
	}
	// A `cursor` change invalidates nothing else, but a still pointer over
	// the node must pick it up (a view toggling its cursor on a modifier).
	// A change of only values no hit test reads (a color shimmer, a
	// background sweep, a fade that keeps its stacking context) leaves
	// the target under a still pointer as it was.
	let hit_moved = invalidation != Invalidation::None
		&& !(vars.is_empty()
			&& prune.as_ref().is_some_and(|changed| {
				hit_neutral(changed, || crate::paint::filters::reorders(&doc.nodes[node], &computed))
			}));
	if hit_moved || old.keyword(Property::Cursor) != computed.keyword(Property::Cursor) {
		doc.input.moved(node);
	}
	if invalidation != Invalidation::None {
		// The accessibility tree reads a few longhands; geometry (transforms,
		// boxes) only moves bounds, and relayout records the boxes it moves.
		if crate::a11y::reads_style(&old, &computed) {
			doc.changed(node);
		} else if matches!(invalidation, Invalidation::Layout | Invalidation::Composite) {
			doc.moved(node);
		} else if !vars.is_empty()
			|| !prune.as_ref().is_some_and(registered_paint_only)
			|| crate::paint::filters::reorders(&doc.nodes[node], &computed)
		{
			// Registered paint-only longhands do not alter shaped text,
			// resolved text paint, layout or accessibility. Preserve the
			// inline bake cache unless one changes what the paint order
			// reads, which it rebuilds only at a new generation.
			doc.bump();
		}
	}
	crate::extension::style_changed(doc, node, &computed);
	let skippable = |s: &ComputedStyle| {
		s.keyword(Property::ContentVisibility)
			.filter(|&k| k != Keyword::Visible)
	};
	let (was, is) = (if first { None } else { skippable(&old) }, skippable(&computed));
	if was != is && doc.nodes[node].pseudo.is_none() {
		crate::visibility::styled(doc, node, was, is);
	}
	restyled_boundary(doc, node, &old, &computed);
	let style = &mut doc.nodes[node].style;
	style.last_change = invalidation;
	style.computed = computed;
	Change { changed: true, vars, inherit, prune }
}

/// Whether `property` is a registered longhand that only repaints
/// ([`Invalidation::Paint`]): extensions read it while painting, never for
/// shaped text, resolved text paint, layout, hit tests or accessibility.
fn registered_paint(property: Property) -> bool {
	property.is_registered() && property.invalidation() == Invalidation::Paint
}

/// Whether every longhand in `changed` is one no hit test
/// ([`crate::Document::hit_test`]) reads, directly or through the paint order
/// and box geometry it walks: colors, background positions and sizes,
/// registered paint-only longhands, and `opacity` unless `reorders()` (a value
/// crossing 1 makes or ends a stacking context, which the walk follows).
fn hit_neutral(changed: &Longhands, reorders: impl FnOnce() -> bool) -> bool {
	let mut only = true;
	let mut opacity = false;
	for_each_longhand(changed, |property| {
		if property == Property::Opacity {
			opacity = true;
			return;
		}
		only &= registered_paint(property)
			|| matches!(
				property,
				Property::Color
					| Property::BackgroundColor
					| Property::BackgroundPosition
					| Property::BackgroundSize
					| Property::BorderTopColor
					| Property::BorderRightColor
					| Property::BorderBottomColor
					| Property::BorderLeftColor
					| Property::OutlineColor
					| Property::TextDecorationColor
					| Property::CaretColor
			);
	});
	only && !(opacity && reorders())
}

/// Whether every longhand in `changed` is a registered paint-only one.
fn registered_paint_only(changed: &Longhands) -> bool {
	let mut only = true;
	for_each_longhand(changed, |property| only &= registered_paint(property));
	only
}

/// Whether `node` animates only registered paint-only longhands: they change
/// neither paragraph geometry nor resolved text paint. Includes the last
/// overlay so an animation finishing is safe too.
pub(crate) fn paint_only_animation(doc: &Document, node: NodeId) -> bool {
	let n = doc.node(node);
	let mut any = false;
	let mut only = true;
	for &(property, _) in n.anim.overlay() {
		any = true;
		only &= registered_paint(property);
	}
	for_each_longhand(&n.style.cache.overlay, |property| {
		any = true;
		only &= registered_paint(property);
	});
	any && only
}

/// The most expensive invalidation among changed longhands; whether
/// children must recompute (inherited values, `display`, explicitly inherited
/// values or the custom properties `vars` changed); and the changed
/// longhands, unless `font-size` or `font-weight` changed: children's
/// cascades read those beyond inheriting them (`em`, `bolder`), so no child
/// may keep its style ([`keeps_style`]). A child keeping its style under
/// changed custom properties takes the new ones ([`revar`]). A `display`
/// change (blockification) spares the children that declare only displays
/// blockification keeps. When only the animation overlay changed,
/// `candidates` includes its previous and current properties: values outside
/// that union still come from the unchanged base.
fn diff(
	old: &ComputedStyle,
	new: &ComputedStyle,
	explicit_inherit: &[bool],
	vars: VarMask,
	candidates: Option<&Longhands>,
) -> (Invalidation, bool, Option<Longhands>) {
	let mut invalidation = Invalidation::None;
	let mut inherit = false;
	let mut changed: Longhands = [0; WORDS];
	old.values.for_each_difference(&new.values, |p| {
		if candidates.is_none_or(|set| has_longhand(set, p)) {
			let i = p.index();
			invalidation = invalidation.max(p.invalidation());
			inherit |= p.inherited() || explicit_inherit[i] || p == Property::Display;
			changed[i / 64] |= 1 << (i % 64);
		}
	});
	let prunable = ![Property::FontSize, Property::FontWeight]
		.into_iter()
		.any(|p| has_longhand(&changed, p));
	if !vars.is_empty() {
		inherit = true;
		// Painters read custom properties (`PaintCx::style.var`).
		invalidation = invalidation.max(Invalidation::Paint);
	}
	(invalidation, inherit, prunable.then_some(changed))
}

/// Whether styled element `node`, its selector matches current, takes its
/// parent's change in the `changed` longhands over as is
/// ([`ComputedStyle::adopting`]) instead of running the cascade: every
/// changed inherited longhand is [`INDEPENDENT`], `display` (which
/// blockifies children) did not change, and the element's own declarations
/// (element rules, inline style, presentational hints) set none of the
/// changed longhands, not even through a shorthand, `all`, `inherit` or a
/// `var()`: a changed longhand it does not declare only reaches it by
/// inheritance.
fn adopts(doc: &Document, node: NodeId, changed: &Longhands) -> bool {
	let mut independent = true;
	for_each_longhand(changed, |p| {
		independent &= p != Property::Display && (!p.inherited() || INDEPENDENT.contains(&p));
	});
	if !independent {
		return false;
	}
	let n = &doc.nodes[node];
	let inline = n.inline.as_deref();
	if inline.is_some_and(|i| i.slotted().any(|p| has_longhand(changed, p))) {
		return false;
	}
	let hints = presentational_hints(n);
	let declarations = n
		.style
		.cache
		.matched
		.iter()
		.filter(|m| m.pseudo.is_none())
		.flat_map(|m| m.rule.declarations.iter())
		.chain(inline.map_or_default(InlineStyle::rest))
		.chain(&hints);
	for d in declarations {
		let p = d.property;
		match &d.value {
			DeclValue::Custom { .. } => {},
			_ if p == Property::All => return false,
			_ => {
				let longhands = if p.is_shorthand() {
					p.longhands()
				} else {
					std::slice::from_ref(&p)
				};
				if longhands.iter().any(|&l| has_longhand(changed, l)) {
					return false;
				}
			},
		}
	}
	true
}

/// Whether styled element `node`, its selector matches current, computes the
/// same style again after its parent's computed style changed in the
/// `changed` longhands only (`font-size` and `font-weight` unchanged; changed
/// custom properties are [`revar`]'s to check).
///
/// Its own declarations (element rules, inline style, presentational hints)
/// must set every changed inherited longhand, and all of their declarations
/// of changed longhands must not read the parent: no `inherit`, no `unset`
/// of an inherited longhand, no `color: currentcolor`, no `all`, and no
/// `var()` that substitutes to one of those or fails (`unset`). Then
/// whichever declaration wins the cascade computes independently of the
/// parent (`em` reads the element's own, unchanged font size; `var()` its
/// own custom properties). The parent's `display` changing
/// (whether its children are blockified flex or grid items) spares an
/// element that declares `display`, only values blockification keeps
/// (`block`, `flex`, `grid`, `none`, …).
fn keeps_style(doc: &Document, node: NodeId, changed: &Longhands) -> bool {
	let n = &doc.nodes[node];
	// Any `light-dark()`, declared or reached through `var()`, follows the
	// inherited scheme.
	if has_longhand(changed, Property::ColorScheme) {
		return false;
	}
	let hints = presentational_hints(n);
	let vars = &n.style.base.vars;
	let mut declared: Longhands = [0; WORDS];
	// Records the declared value of changed longhand `p` (`None`: invalid at
	// computed-value time, so `unset`); false when it reads the parent's.
	let mut record = |p: Property, value: Option<&Value>| match value {
		_ if p == Property::Display
			&& !matches!(value, Some(&Value::Keyword(k)) if cascade::blockified(k) == k) =>
		{
			false
		},
		Some(Value::Wide(CssWide::Inherit)) => false,
		None | Some(Value::Wide(CssWide::Unset)) if p.inherited() => false,
		// A declared zoom multiplies the parent's.
		_ if p == Property::Zoom => false,
		Some(Value::Keyword(Keyword::CurrentColor)) if p == Property::Color => false,
		_ => {
			declared[p.index() / 64] |= 1 << (p.index() % 64);
			true
		},
	};
	let inline = n.inline.as_deref();
	if let Some(inline) = inline {
		for p in inline.slotted().filter(|&p| has_longhand(changed, p)) {
			if !record(p, inline.value(p).as_ref()) {
				return false;
			}
		}
	}
	let declarations = n
		.style
		.cache
		.matched
		.iter()
		.filter(|m| m.pseudo.is_none())
		.flat_map(|m| m.rule.declarations.iter())
		.chain(inline.map_or_default(InlineStyle::rest))
		.chain(&hints);
	for d in declarations {
		let p = d.property;
		match &d.value {
			DeclValue::Custom { .. } => {},
			_ if p == Property::All => return false,
			DeclValue::Unresolved(raw) => {
				let longhands = if p.is_shorthand() {
					p.longhands()
				} else {
					std::slice::from_ref(&p)
				};
				if !longhands.iter().any(|&l| has_longhand(changed, l)) {
					continue;
				}
				let resolved = resolve::resolve(p, raw, vars, n.style.base.scheme());
				for &l in longhands.iter().filter(|&&l| has_longhand(changed, l)) {
					let value = resolved
						.iter()
						.flat_map(|list| list.iter())
						.find(|(q, _)| *q == l)
						.map(|(_, v)| v);
					if !record(l, value) {
						return false;
					}
				}
			},
			DeclValue::Value(_) if p.is_shorthand() || !has_longhand(changed, p) => {},
			DeclValue::Value(value) => {
				if !record(p, Some(value)) {
					return false;
				}
			},
		}
	}
	// Every changed inherited longhand is declared, and `display` if it
	// changed (undeclared, its initial `inline` is blockified).
	changed
		.iter()
		.zip(&declared)
		.enumerate()
		.all(|(word, (&c, &d))| {
			let mut missing = c & !d;
			while missing != 0 {
				let bit = missing.trailing_zeros() as usize;
				let p = Property::from_index(word * 64 + bit);
				if p.inherited() || p == Property::Display {
					return false;
				}
				missing &= missing - 1;
			}
			true
		})
}

/// Whether children of a box with this style are flex or grid items.
fn is_flex_or_grid(style: &ComputedStyle) -> bool {
	matches!(
		style.keyword(Property::Display),
		Some(Keyword::Flex | Keyword::InlineFlex | Keyword::Grid | Keyword::InlineGrid)
	)
}

/// Outcome of [`revar`].
enum Revar {
	/// The element's custom properties did not change.
	Same,
	/// Its kept values with its new custom properties, and which changed.
	Swapped(Box<ComputedStyle>, VarMask),
	/// One of its declarations reads a changed variable: a cascade is due.
	Cascade,
}

/// Element `node`'s kept values (its parent's change spared them,
/// [`keeps_style`]) under the parent's changed custom properties `parent`:
/// recomputes only its own variables, then checks that none of its
/// declarations (pseudo-elements' included) reads a changed one.
fn revar(doc: &Document, node: NodeId, parent: VarMask) -> Revar {
	let n = &doc.nodes[node];
	let base = &n.style.base;
	let hints = presentational_hints(n);
	let input = CascadeInput {
		matched:     &n.style.cache.matched,
		pseudo:      None,
		inline:      n.inline.as_deref(),
		hints:       &hints,
		parent:      n.parent.map(|p| &*doc.nodes[p].style.computed),
		initial:     &doc.styles.initial,
		viewport:    doc.viewport,
		blockify:    false,
		svg_content: n.tag().is_some_and(Tag::is_svg_content),
		old_vars:    Some(&base.vars),
	};
	let vars = cascade::custom_vars(&input);
	if Rc::ptr_eq(&vars, &base.vars) {
		return Revar::Same;
	}
	let changed = if n.style.cache.own_vars {
		VarMask::between(&base.vars, &vars)
	} else {
		parent
	};
	let reads = n
		.style
		.cache
		.matched
		.iter()
		.flat_map(|m| m.rule.declarations.iter())
		.chain(n.inline.as_deref().map_or_default(InlineStyle::rest))
		.chain(&hints)
		.any(|d| matches!(&d.value, DeclValue::Unresolved(raw) if changed.read_by(raw)));
	if reads {
		return Revar::Cascade;
	}
	let style =
		ComputedStyle { values: base.values.clone(), vars, reads_viewport: base.reads_viewport };
	Revar::Swapped(Box::new(style), changed)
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
			inline: None,
			hints: &[],
			parent: Some(parent),
			initial: &styles.initial,
			viewport: doc.viewport,
			blockify,
			svg_content: false,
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
	let field = n.tag().is_some_and(Tag::is_text_field);
	let placeholder = (field
		&& rules_for(matched, PseudoElement::Placeholder)
			.next()
			.is_some())
	.then(|| run(PseudoElement::Placeholder, &host, false));
	// Highlight pseudo-elements paint only in text fields: their spelling
	// marks and atoms. Each keeps the host's text color, mark color or
	// background unless its rules set one.
	let declares = |kind: PseudoElement, properties: &[Property]| {
		rules_for(matched, kind)
			.flat_map(|m| m.rule.declarations.iter())
			.any(|d| properties.contains(&d.property))
	};
	let spelling_error = (field
		&& rules_for(matched, PseudoElement::SpellingError)
			.next()
			.is_some())
	.then(|| {
		let kind = PseudoElement::SpellingError;
		let mut style = run(kind, &host, false);
		if !declares(kind, &[Property::TextDecorationColor, Property::TextDecoration]) {
			let red = Value::Color(crate::input::spelling::MARK_COLOR);
			style.set(Property::TextDecorationColor, red);
		}
		style
	});
	let mut highlights: SmallVec<[(css::HighlightName, ComputedStyle); 1]> = SmallVec::new();
	if field {
		for m in matched {
			if let Some(kind @ PseudoElement::Highlight(name)) = m.pseudo
				&& !highlights.iter().any(|(h, _)| *h == name)
			{
				let mut style = run(kind, &host, false);
				if !declares(kind, &[Property::Color]) {
					style.set(Property::Color, Value::Keyword(Keyword::CurrentColor));
				}
				highlights.push((name, style));
			}
		}
	}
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
				.map(|m| Rc::as_ptr(&m.rule).addr())
				.collect(),
			Rc::as_ptr(&host.vars).addr(),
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
			// Only the colors are read: without the host's vars the style
			// does not keep them alive, and hosts whose vars differ only in
			// names the rules do not read (mostly a host and its parent)
			// share it.
			style.vars = Rc::clone(&styles.initial.vars);
			let style = n
				.parent
				.and_then(|p| doc.nodes[p].style.selection.clone())
				.filter(|s| **s == style)
				.unwrap_or_else(|| Rc::new(style));
			fresh_selection = Some((key, Rc::clone(&style)));
			Some(style)
		})
	};
	// Ends the borrow of the node's matched rules before the node is mutated.
	drop(selection_rules);
	if let Some((key, style)) = fresh_selection {
		doc.styles.cache_selection(key, &host.vars, style);
	}
	let style = &mut doc.nodes[node].style;
	style.before = keep_equal(style.before.as_ref(), before);
	style.after = keep_equal(style.after.as_ref(), after);
	style.marker = keep_equal(style.marker.as_ref(), marker);
	style.placeholder = keep_equal(style.placeholder.as_ref(), placeholder);
	style.selection = selection;
	let spelling_error = keep_equal(style.spelling_error.as_ref(), spelling_error);
	let mut highlights_changed = match (&style.spelling_error, &spelling_error) {
		(Some(old), Some(new)) => !Rc::ptr_eq(old, new),
		(old, new) => old.is_some() != new.is_some(),
	};
	style.spelling_error = spelling_error;
	let same_highlights = style.highlights.len() == highlights.len()
		&& style
			.highlights
			.iter()
			.zip(&highlights)
			.all(|((a, old), (b, new))| a == b && **old == *new);
	if !same_highlights {
		style.highlights = highlights
			.into_iter()
			.map(|(name, computed)| (name, Rc::new(computed)))
			.collect();
		highlights_changed = true;
	}
	let scrollbar_changed = style.hide_scrollbar != hide_scrollbar;
	style.hide_scrollbar = hide_scrollbar;
	if scrollbar_changed || highlights_changed {
		// A pseudo-only selector change can leave the host's computed style
		// identical, but changes its paint-order scrollbar decision or the
		// colors its spelling marks and atoms paint in.
		doc.mark_repaint(node);
	}
}

/// Whether one of an element's pseudo-element styles reads the viewport
/// (`vw` / `vh`): a resize re-cascades the element for it
/// ([`viewport_changed`]).
fn pseudo_reads_viewport(s: &NodeStyle) -> bool {
	[&s.before, &s.after, &s.marker, &s.placeholder, &s.selection, &s.spelling_error]
		.into_iter()
		.flatten()
		.any(|p| p.reads_viewport)
		|| s.highlights.iter().any(|(_, p)| p.reads_viewport)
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
		(Some(child), false) => doc.commit_text(child, text),
		(None, false) => {
			let child = doc.create_text(text);
			doc.nodes[child].parent = Some(id);
			doc.nodes[id].children.push(child);
			crate::extension::linked(doc, child, id);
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
	let mut families = match style.get(Property::FontFamily) {
		Value::FontFamilies(list) => text_families(list),
		_ => Vec::new(),
	};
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
		unsynthesized: 0,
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

/// The text families of `src`, a CSS `font-family` list such as a custom
/// property holds, mapped as [`text_style`] maps the computed
/// `font-family`; empty when it does not parse.
pub fn font_families(src: &str) -> Vec<text::Family> {
	match css::parse_value(Property::FontFamily, src) {
		Ok(Value::FontFamilies(list)) => text_families(&list),
		_ => Vec::new(),
	}
}

/// The text families of a `font-family` list, duplicates dropped.
fn text_families(list: &[FontFamily]) -> Vec<text::Family> {
	let mut families: Vec<text::Family> = Vec::new();
	for family in list {
		let mapped = match family {
			FontFamily::Named(name) => named_family(name),
			FontFamily::Generic(generic) => generic_family(*generic),
		};
		if !families.contains(&mapped) {
			families.push(mapped);
		}
	}
	families
}

/// The computed `-stencil-font-thicken` strength when set, else the computed
/// `-webkit-font-smoothing` (`subpixel-antialiased` is `auto` on macOS,
/// which has no LCD text).
pub fn font_smoothing(style: &ComputedStyle) -> text::FontSmoothing {
	if let Value::Integer(strength) = style.get(Property::StencilFontThicken)
		&& let Ok(strength) = u8::try_from(*strength)
	{
		return text::FontSmoothing::Thicken(strength);
	}
	match style.keyword(Property::WebkitFontSmoothing) {
		Some(Keyword::Antialiased) => text::FontSmoothing::Antialiased,
		Some(Keyword::None) => text::FontSmoothing::None,
		_ => text::FontSmoothing::Auto,
	}
}

/// The computed `-stencil-text-snap`: where painters put glyph pens.
pub fn text_snap(style: &ComputedStyle) -> text::TextSnap {
	match style.keyword(Property::StencilTextSnap) {
		Some(Keyword::Pixel) => text::TextSnap::Pixel,
		_ => text::TextSnap::None,
	}
}

/// Maps a named family, folding macOS system aliases onto the system fonts.
/// Installed families such as "SF Mono" or "Menlo" stay named: Chrome walks
/// them as ordinary families, so a glyph missing from `ui-monospace` (SF Mono,
/// e.g. U+21B5) comes from Menlo rather than the system cascade.
fn named_family(name: &str) -> text::Family {
	const SYSTEM: [&str; 7] = [
		"-apple-system",
		"blinkmacsystemfont",
		"system-ui",
		"sf pro text",
		"sf pro display",
		"sf pro",
		"sans-serif",
	];
	let is = |alias: &str| name.eq_ignore_ascii_case(alias);
	if SYSTEM.into_iter().any(is) {
		text::Family::SystemUi
	} else if is("ui-monospace") {
		text::Family::Monospace
	} else if is("cursive") {
		text::Family::Cursive
	} else {
		text::Family::Named(name.to_owned())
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
/// `text-overflow`, `line-clamp`, `text-align`, `tab-size` and `text-fit`.
/// `ellipsis` mirrors `text-overflow: ellipsis`; layout applies it only
/// where it is effective (overflow clipped, no wrapping).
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
	let align = text_align(style, false);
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
		line_clamp: match style.get(Property::LineClamp) {
			Value::Integer(n) => u32::try_from(*n).ok(),
			_ => None,
		},
		align,
		tab_size,
		direction: text::Direction::Ltr,
		fit: text_fit(style),
	}
}

/// The computed `text-fit` as the text layout takes it (`None` for `none`).
fn text_fit(style: &ComputedStyle) -> Option<text::Fit> {
	let Value::TextFit(fit) = style.get(Property::TextFit) else {
		return None;
	};
	let (mode, target, limit) = fit.scale()?;
	Some(text::Fit {
		mode: match mode {
			css::FitMode::Grow => text::FitMode::Grow,
			css::FitMode::Shrink => text::FitMode::Shrink,
		},
		lines: match target {
			css::FitTarget::Consistent => text::FitLines::Consistent,
			css::FitTarget::PerLine => text::FitLines::PerLine,
			css::FitTarget::PerLineAll => text::FitLines::PerLineAll,
		},
		limit,
	})
}

/// Physical `text-align` of `style` in a paragraph whose base direction is
/// right to left when `rtl`: `start` (the initial value) and `end` follow
/// the direction.
pub fn text_align(style: &ComputedStyle, rtl: bool) -> text::Align {
	match style.keyword(Property::TextAlign) {
		Some(Keyword::Center) => text::Align::Center,
		Some(Keyword::Right) => text::Align::Right,
		Some(Keyword::Left) => text::Align::Left,
		Some(Keyword::End) if rtl => text::Align::Left,
		Some(Keyword::End) => text::Align::Right,
		_ if rtl => text::Align::Right,
		_ => text::Align::Left,
	}
}

/// Base direction of node `node`'s text: the `dir` attribute (`ltr`, `rtl`,
/// `auto`) of it or its nearest ancestor element with one (HTML
/// directionality), left to right without.
pub fn direction(doc: &Document, node: NodeId) -> text::Direction {
	let name = Atom::new("dir");
	let mut at = Some(node);
	while let Some(id) = at {
		let n = &doc.nodes[id];
		if let Some(value) = n.attr(name).and_then(AttrValue::text) {
			if value.eq_ignore_ascii_case("rtl") {
				return text::Direction::Rtl;
			}
			if value.eq_ignore_ascii_case("auto") {
				return text::Direction::Auto;
			}
			if value.eq_ignore_ascii_case("ltr") {
				return text::Direction::Ltr;
			}
		}
		at = n.parent;
	}
	text::Direction::Ltr
}

/// `para` laid out in direction `direction` (from [`direction`]) with
/// `style`'s `text-align` mapped by the direction `text` resolves to; a
/// left-to-right `direction` leaves it as [`paragraph_style`] made it.
pub fn set_direction(
	para: &mut text::ParagraphStyle,
	style: &ComputedStyle,
	direction: text::Direction,
	text: &str,
) {
	if direction == text::Direction::Ltr {
		return;
	}
	para.direction = direction;
	para.align = text_align(style, direction.resolves_rtl(text));
}

/// An accessibility preference changed: re-evaluate `@media`.
pub(crate) fn environment_changed(doc: &mut Document) {
	doc.styles.invalidate_all();
	let root = doc.root();
	doc.mark_style(root);
}

/// The viewport resized from `old`: elements a rule whose `@media` condition
/// flipped matches re-match, elements whose values read the viewport
/// ([`ComputedStyle::reads_viewport`]) re-cascade, and those whose animation
/// overlay alone read it re-apply it. A window resize restyles those
/// elements (and whatever their changes reach) instead of the document.
pub(crate) fn viewport_changed(doc: &mut Document, old: gfx::Size) {
	let now = doc.media_env();
	let before = css::MediaEnv { width: old.w, height: old.h, ..now };
	let flipped: Vec<Rc<sheet::Rule>> = doc
		.styles
		.sheets
		.iter()
		.flat_map(|s| &s.rules)
		.filter(|r| {
			r.media
				.as_ref()
				.is_some_and(|m| m.matches(&before) != m.matches(&now))
		})
		.cloned()
		.collect();
	// `::selection` styles are shared across hosts, keyed by their rules and
	// the host's vars: a flip that changes either misses the cache, so only
	// entries whose values read the viewport can go stale. Their hosts
	// re-cascade below and refill them.
	doc.styles
		.selection_cache
		.retain(|_, (_, style)| !style.reads_viewport);
	if flipped.is_empty() {
		let mut readers = std::mem::take(&mut doc.styles.viewport_readers);
		readers.retain(|&node| {
			let Some(n) = doc.nodes.get(node) else {
				return false;
			};
			let s = &n.style;
			let recascade = s.base.reads_viewport || pseudo_reads_viewport(s);
			let animated = s.computed.reads_viewport;
			if recascade {
				doc.mark_cascade(node);
			} else if animated {
				doc.mark_animated(node);
			}
			recascade || animated
		});
		doc.styles.viewport_readers = readers;
		return;
	}
	let mut stack = vec![doc.root()];
	while let Some(node) = stack.pop() {
		let n = &doc.nodes[node];
		stack.extend(n.children.iter().copied());
		// Generated nodes follow their host's pseudo-element styles; text
		// shares its parent's.
		if n.is_text() || n.pseudo.is_some() {
			continue;
		}
		// A selector's subject is the host for pseudo-element rules.
		let flips = flipped
			.iter()
			.any(|r| r.selectors.iter().any(|s| s.matches(doc, node)));
		if flips {
			doc.mark_style(node);
			continue;
		}
		let n = &doc.nodes[node];
		let s = &n.style;
		let recascade = s.base.reads_viewport || pseudo_reads_viewport(s);
		if recascade {
			doc.mark_cascade(node);
		} else if s.computed.reads_viewport {
			doc.mark_animated(node);
		}
	}
}
