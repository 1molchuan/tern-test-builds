//! Compiled selectors, right-to-left matching against the document tree, and
//! the ancestor bloom filter used while restyling.

use std::{
	cell::RefCell,
	hash::{Hash, Hasher},
	rc::Rc,
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use smallvec::SmallVec;

use crate::{
	Atom, AttrValue, Document, ElementState, Node, NodeId, Tag,
	css::{self, AttrSelector, Combinator, Compound, Nth, PseudoClass, PseudoElement, Selector},
};

/// A selector with interned names, ready for matching.
#[derive(Debug)]
pub(super) struct CompiledSelector {
	/// Compounds left to right with the combinator linking each to the
	/// previous one.
	parts:              Box<[(Combinator, CompiledCompound)]>,
	/// Pseudo-element the rule styles (`None` for the element itself).
	pub pseudo_element: Option<PseudoElement>,
	/// Packed specificity.
	pub specificity:    u32,
}

/// Bloom hashes of the features a selector's ancestor compounds require: an
/// element whose ancestors lack one cannot match, which [`Self::admits`]
/// tells from the walk's [`Bloom`] without touching the selector.
#[derive(Clone, Debug, Default)]
pub(super) struct AncestorFilter(SmallVec<[u32; 4]>);

impl AncestorFilter {
	/// The required features of the compounds of `parts` linked to the last
	/// one by ancestor steps (a `+` sibling and everything before it are not
	/// ancestors).
	fn of(parts: &[(Combinator, CompiledCompound)]) -> Self {
		let mut hashes = SmallVec::new();
		for i in (0..parts.len().saturating_sub(1)).rev() {
			if parts[i + 1].0 == Combinator::NextSibling {
				break;
			}
			parts[i].1.required_hashes(&mut hashes);
		}
		Self(hashes)
	}

	/// Whether every required feature may be on an ancestor in `bloom`, which
	/// must hold every ancestor of the element tested.
	pub(super) fn admits(&self, bloom: &Bloom) -> bool {
		self.0.iter().all(|&h| bloom.may_contain(h))
	}
}

/// A compound with interned names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CompiledCompound {
	/// Required tag.
	tag:     Option<Tag>,
	/// The type selector names a tag the document cannot contain.
	never:   bool,
	/// Required `id` attribute value.
	id:      Option<Box<str>>,
	/// Required classes.
	classes: SmallVec<[Atom; 2]>,
	/// Attribute selectors with interned names.
	attrs:   SmallVec<[(Atom, AttrSelector); 1]>,
	/// Pseudo-classes.
	pseudo:  SmallVec<[CompiledPseudo; 1]>,
}

/// A compiled pseudo-class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CompiledPseudo {
	/// `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within`.
	State(ElementState),
	/// `:first-child`.
	FirstChild,
	/// `:last-child`.
	LastChild,
	/// `:only-child`.
	OnlyChild,
	/// `:nth-child()` / `:nth-last-child()` (`last`), optionally counting only
	/// siblings matching `of`.
	NthChild {
		/// Selected positions.
		nth:  Nth,
		/// Count from the last sibling.
		last: bool,
		/// `of S` filter.
		of:   Option<Box<[CompiledCompound]>>,
	},
	/// `:nth-of-type()` / `:nth-last-of-type()` (`last`).
	NthOfType {
		/// Selected positions.
		nth:  Nth,
		/// Count from the last sibling.
		last: bool,
	},
	/// `:root`.
	Root,
	/// `:empty`.
	Empty,
	/// `:not(...)`.
	Not(Box<[Alternative]>),
	/// `:is(...)`: any of the listed selectors.
	Is(Box<[Alternative]>),
	/// `:has(...)`: any of the listed relative selectors.
	Has(Box<[Relative]>),
}

/// One selector of an `:is()` / `:not()` list, compounds left to right as in
/// [`CompiledSelector`]: the last ([`Self::own`]) is tested on the element
/// itself, the others (its context) on its ancestors and previous siblings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Alternative(Box<[(Combinator, CompiledCompound)]>);

impl Alternative {
	/// Compiles one argument selector (never empty: the parser rejects an
	/// empty argument).
	fn new(selector: &Selector) -> Self {
		Self(
			selector
				.parts
				.iter()
				.map(|(combinator, compound)| (*combinator, CompiledCompound::new(compound)))
				.collect(),
		)
	}

	/// The compound the element itself must match.
	fn own(&self) -> &CompiledCompound {
		&self.0[self.0.len() - 1].1
	}

	/// Whether no element can ever match it.
	fn never(&self) -> bool {
		self.0.iter().any(|(_, c)| c.never)
	}

	/// Every compound, its own included.
	fn compounds(&self) -> impl Iterator<Item = &CompiledCompound> {
		self.0.iter().map(|(_, c)| c)
	}

	/// Records what a change elsewhere in the tree can do through the
	/// context compounds (`:is(.on .x)`, `:not(.a + *)`), as
	/// [`CompiledSelector::new`] does for a selector's own compounds, the
	/// host element (the one testing the `:is()`) standing for the last
	/// compound. A context compound is an ancestor or a previous sibling of
	/// the host, so of the outer selector's subject too: with `subject` (the
	/// host is that subject) a feature it tests re-matches the elements
	/// matching the rest of the alternative below it, else its whole subtree.
	fn record_context(&self, subject: bool, deps: &mut AncestorDeps) {
		let parts = &self.0;
		let last = parts.len() - 1;
		for (j, (_, compound)) in parts[..last].iter().enumerate() {
			compound.record_tested(&Relaxed::default(), deps);
			compound.record_contexts(false, deps);
			let beside = parts[j + 1].0 == Combinator::NextSibling;
			compound.record_has(&Relaxed::default(), HasReach::beside(beside), deps);
			if beside {
				compound.record_sibling(deps);
			} else {
				let below = if subject {
					deps.intern(&parts[j + 1..])
				} else {
					None
				};
				compound.record_descendants(&Relaxed::default(), below.as_ref(), deps);
			}
		}
		// Context compounds testing a place among siblings are the host's
		// ancestors: a sibling change re-matches below them.
		let mut ancestor = true;
		for j in (0..last).rev() {
			if parts[j + 1].0 == Combinator::NextSibling {
				ancestor = false;
			}
			if ancestor && parts[j].1.uses_own(&|p| p.is_edge() || p.is_indexed()) {
				deps
					.sibling_prefixes
					.push((Prefix::new(&parts[..=j]), true));
			}
		}
		for j in 1..=last {
			if parts[j].0 == Combinator::NextSibling {
				if j == last && subject {
					deps.adjacent_subject = true;
				} else {
					deps.adjacent_prefixes.push(Prefix::new(&parts[..=j]));
				}
			}
		}
	}
}

/// One argument of a `:has()`, compounds left to right as in
/// [`CompiledSelector`] but with the first one's combinator linking it to the
/// anchor (the element testing the `:has()`): the last is tested on the
/// elements below the anchor, or in the subtree of a later sibling of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Relative {
	/// Compounds left to right.
	parts: Box<[(Combinator, CompiledCompound)]>,
	/// The `+` steps it starts with: the elements tested are in the subtree of
	/// the anchor's element sibling that many after it (0: below the anchor).
	span:  usize,
	/// How many levels below the anchor (or that sibling) the elements tested
	/// stand: its `>` steps. `None` for any: a descendant step, or an
	/// `:is()` / `:not()` alternative with a context, which may stand anywhere.
	depth: Option<usize>,
}

impl Relative {
	/// Compiles one `:has()` argument (never empty: the parser rejects an
	/// empty argument).
	fn new(selector: &Selector) -> Self {
		let parts: Box<[(Combinator, CompiledCompound)]> = selector
			.parts
			.iter()
			.map(|(combinator, compound)| (*combinator, CompiledCompound::new(compound)))
			.collect();
		let span = parts
			.iter()
			.take_while(|(link, _)| *link == Combinator::NextSibling)
			.count();
		let open = parts
			.iter()
			.any(|(link, c)| *link == Combinator::Descendant || c.nests_contexts());
		let depth = (!open).then(|| {
			parts
				.iter()
				.filter(|(link, _)| *link == Combinator::Child)
				.count()
		});
		Self { parts, span, depth }
	}

	/// Every compound.
	fn compounds(&self) -> impl Iterator<Item = &CompiledCompound> {
		self.parts.iter().map(|(_, c)| c)
	}

	/// Whether no element can ever match it.
	fn never(&self) -> bool {
		self.compounds().any(|c| c.never)
	}
}

/// A feature an element matching a compound has, which the rule index files
/// its selector by.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) enum BucketKey {
	/// `:root`, with nothing more selective.
	Root,
	/// `#id`.
	Id(Box<str>),
	/// `[attr=value]` (case-sensitive).
	Value(Atom, Box<str>),
	/// `.class`.
	Class(Atom),
	/// Type selector.
	Tag(Tag),
	/// `[attr]` and the other attribute operators.
	Attr(Atom),
}

/// Where the rule index files a selector ([`CompiledSelector::filing`]).
pub(super) enum Filing {
	/// Under each key of its subject compound.
	Subject(SmallVec<[BucketKey; 2]>),
	/// A universal subject linked by `>` (`.row > *`): under each key of its
	/// parent compound, tested on that element's children.
	Parent(SmallVec<[BucketKey; 2]>),
	/// Tested on every element.
	Universal,
}

/// The state flags selectors test, in the order of
/// [`AncestorDeps::descendant_states`] and [`AncestorDeps::state_compounds`].
pub(super) const STATES: [ElementState; 5] = [
	ElementState::HOVER,
	ElementState::ACTIVE,
	ElementState::FOCUS,
	ElementState::FOCUS_VISIBLE,
	ElementState::FOCUS_WITHIN,
];

/// The index of `state` in [`STATES`].
fn state_index(state: ElementState) -> Option<usize> {
	STATES.iter().position(|&s| s == state)
}

/// What a compound requires of an element apart from pseudo-classes and
/// attribute values: a superset of the elements it matches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Relaxed {
	/// Required tag.
	tag:     Option<Tag>,
	/// Required classes.
	classes: SmallVec<[Atom; 2]>,
	/// Attributes that must be present (`id` for an id selector), whatever
	/// their value: `[data-role=…]:hover` only concerns elements with a
	/// `data-role`.
	attrs:   SmallVec<[Atom; 1]>,
}

/// A relaxed selector prefix ([`relaxed_prefix`]) with the ancestor features
/// it requires.
#[derive(Debug)]
struct Prefix {
	/// Compounds left to right, as [`CompiledSelector`]'s.
	parts:  Box<[(Combinator, CompiledCompound)]>,
	/// Quick reject on the walk's ancestor bloom.
	filter: AncestorFilter,
}

impl Prefix {
	/// The relaxed `parts`.
	fn new(parts: &[(Combinator, CompiledCompound)]) -> Self {
		let parts = relaxed_prefix(parts);
		let filter = AncestorFilter::of(&parts);
		Self { parts, filter }
	}

	/// Whether element `node`, whose ancestors `bloom` holds, matches.
	fn matches(&self, cx: &MatchCx<'_>, node: NodeId, bloom: &Bloom) -> bool {
		self.filter.admits(bloom)
			&& cx.matches_at(&self.parts, self.parts.len() - 1, node, Scope::Document)
	}
}

/// A relaxed selector prefix with whether its position-testing compound is an
/// ancestor's.
type SiblingPrefix = (Prefix, bool);

impl Relaxed {
	/// These requirements and `compound`'s (tested on the same element).
	fn with(&self, compound: &CompiledCompound) -> Self {
		let mut out = self.clone();
		out.tag = out.tag.or(compound.tag);
		for &class in &compound.classes {
			if !out.classes.contains(&class) {
				out.classes.push(class);
			}
		}
		let id = compound.id.is_some().then_some(Atom::ID);
		for name in compound.attrs.iter().map(|(name, _)| *name).chain(id) {
			if !out.attrs.contains(&name) {
				out.attrs.push(name);
			}
		}
		out
	}

	/// These requirements without `class`.
	fn without(&self, class: Atom) -> Self {
		let mut out = self.clone();
		out.classes.retain(|c| *c != class);
		out
	}

	/// These requirements without attribute `name`.
	fn without_attr(&self, name: Atom) -> Self {
		let mut out = self.clone();
		out.attrs.retain(|a| *a != name);
		out
	}

	/// Whether an element with `tag`, `classes` and the attributes `has`
	/// accepts meets them.
	fn matches(&self, tag: Option<Tag>, classes: &[Atom], has: &dyn Fn(Atom) -> bool) -> bool {
		self.tag.is_none_or(|t| Some(t) == tag)
			&& self.classes.iter().all(|c| classes.contains(c))
			&& self.attrs.iter().all(|&a| has(a))
	}
}

/// Relaxed compounds, indexed by their first class.
#[derive(Debug, Default)]
struct RelaxedSet {
	/// Compounds requiring a class, by their first one.
	by_class: FxHashMap<Atom, Vec<Relaxed>>,
	/// Compounds requiring no class.
	rest:     Vec<Relaxed>,
}

impl RelaxedSet {
	/// Adds `relaxed` (once).
	fn insert(&mut self, relaxed: Relaxed) {
		let list = match relaxed.classes.first() {
			Some(&class) => self.by_class.entry(class).or_default(),
			None => &mut self.rest,
		};
		if !list.contains(&relaxed) {
			list.push(relaxed);
		}
	}

	/// Whether an element with `tag`, `classes` and the attributes `has`
	/// accepts meets one of them.
	fn any_matches(&self, tag: Option<Tag>, classes: &[Atom], has: &dyn Fn(Atom) -> bool) -> bool {
		self.rest.iter().any(|r| r.matches(tag, classes, has))
			|| classes.iter().any(|c| {
				self
					.by_class
					.get(c)
					.is_some_and(|list| list.iter().any(|r| r.matches(tag, classes, has)))
			})
	}
}

/// The part of a selector right of one of its ancestor compounds, ending
/// with the subject compound (the host's for pseudo-elements): only the
/// descendants of an element whose features that ancestor compound tests
/// that match it may match the selector differently when those change.
/// The first combinator is the link to the ancestor compound: a `>` link
/// requires the first compound's element to be a child of the element whose
/// feature changed (the root of the active subject).
pub(super) type Subject = Rc<[(Combinator, CompiledCompound)]>;

/// A descendant invalidation entry of a feature (class, attribute or state
/// flag) that an ancestor compound tests: when the feature changes on an
/// element meeting `filter`, its descendants matching `subject` may match
/// the selector differently.
#[derive(Debug)]
struct DescendantEntry {
	/// The ancestor compound's tag and classes, the keyed class left out.
	filter:  Relaxed,
	/// The rest of the selector; `None` when its subject is universal and
	/// not tied to a keyed compound by `>` steps ([`AncestorDeps::intern`]):
	/// every descendant is re-matched.
	subject: Option<Subject>,
}

/// A feature of an element that changed.
#[derive(Clone, Copy)]
pub(super) enum Feature {
	/// A class was added or removed.
	Class(Atom),
	/// An attribute (`id` included) was set, changed or removed.
	Attr(Atom),
	/// A state flag flipped.
	State(ElementState),
	/// A `:has()` the element anchors may match differently.
	Has,
}

/// What a `:has()` that may match differently re-matches
/// ([`AncestorDeps::has_anchors`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HasReach {
	/// The anchor and, when an ancestor compound holds the `:has()`, the
	/// descendants matching the rest of the selector ([`Feature::Has`]).
	Anchor,
	/// Everything below the anchor's parent: a sibling compound holds the
	/// `:has()` (`.a:has(.x) + .b`, `:nth-child(… of :has(.x))`).
	Siblings,
}

impl HasReach {
	/// The reach of a `:has()` on a compound linked to the next one by a `+`
	/// step (`beside`) or not.
	const fn beside(beside: bool) -> Self {
		if beside { Self::Siblings } else { Self::Anchor }
	}
}

/// The elements whose `:has()` argument may match differently after a change
/// at another element.
#[derive(Debug, PartialEq)]
struct HasAnchor {
	/// The compound holding the `:has()` (with its host's requirements when
	/// nested in `:is()` / `:not()`), relaxed: anchors meet it.
	filter:     Relaxed,
	/// [`Relative::span`]: 0 when anchors are ancestors of the changed
	/// element, else they are siblings of it or of one of its ancestors, the
	/// closest this many before it.
	span:       usize,
	/// [`Relative::depth`]: how many levels above the changed element the
	/// anchor (for a `span`, the sibling it precedes) stands at most.
	depth:      Option<usize>,
	/// The argument tests positions among siblings: with a `span`, an anchor
	/// after the changed element may match differently too.
	positional: bool,
	/// What a flip re-matches.
	reach:      HasReach,
}

/// What selectors test, for invalidation: descendant invalidation sets for
/// features tested on ancestors, the features tested anywhere, and what
/// tests an element's place among its siblings.
#[derive(Debug, Default)]
pub(super) struct AncestorDeps {
	/// Descendant invalidation entries by class.
	descendant_classes:  FxHashMap<Atom, Vec<DescendantEntry>>,
	/// Descendant invalidation entries by attribute name (`id` included).
	descendant_attrs:    FxHashMap<Atom, Vec<DescendantEntry>>,
	/// Descendant invalidation entries by state flag ([`STATES`] order).
	descendant_states:   [Vec<DescendantEntry>; 5],
	/// Descendant invalidation entries of ancestor compounds holding a
	/// `:has()` ([`Feature::Has`]).
	descendant_has:      Vec<DescendantEntry>,
	/// The `:has()`s, by what a change elsewhere can flip
	/// ([`AncestorDeps::has_anchors`]).
	has_anchors:         Vec<HasAnchor>,
	/// The context compounds of `:is()` / `:not()` alternatives inside
	/// `:has()` arguments, relaxed: a change on an element meeting one may
	/// flip a `:has()` anywhere below its parent.
	has_contexts:        RelaxedSet,
	/// Interned subjects of the entries.
	subjects:            FxHashSet<Subject>,
	/// Classes any selector tests, on any compound: toggling another one
	/// cannot change what anything matches.
	classes:             FxHashSet<Atom>,
	/// Per state flag ([`STATES`] order), every compound testing it, relaxed:
	/// flipping the flag on an element meeting none changes no match.
	state_compounds:     [RelaxedSet; 5],
	/// Attribute names any selector tests, on any compound (`id` included):
	/// changing another attribute of an SVG element cannot change what it
	/// matches, so [`super::attr_changed`] skips the re-match.
	pub selector_attrs:  FxHashSet<Atom>,
	/// Selector prefixes up to a subject or ancestor compound that tests the
	/// element's position among its siblings (`:nth-*`, `:first-child`…),
	/// relaxed ([`relaxed_prefix`]) so they match a superset of the elements
	/// the prefix can match whatever the siblings; with whether the compound
	/// is an ancestor's ([`AncestorDeps::sibling_change`]).
	sibling_prefixes:    Vec<SiblingPrefix>,
	/// Some selector's subject follows a `+` step: an element whose previous
	/// sibling changed may match differently.
	adjacent_subject:    bool,
	/// Relaxed prefixes up to an ancestor compound that follows a `+` step:
	/// an element they match whose previous sibling changed re-matches its
	/// subtree.
	adjacent_prefixes:   Vec<Prefix>,
	/// Classes tested on an element's siblings: on a `+` step's previous
	/// sibling and in `:nth-child(… of S)` filters. Only these (with
	/// [`AncestorDeps::sibling_attrs`]) make a change among siblings.
	pub sibling_classes: FxHashSet<Atom>,
	/// Attribute names tested on siblings (`id` included), as
	/// [`AncestorDeps::sibling_classes`].
	pub sibling_attrs:   FxHashSet<Atom>,
	/// State flags tested on siblings (`.a:hover + .b`), as
	/// [`AncestorDeps::sibling_classes`].
	pub sibling_states:  ElementState,
}

impl AncestorDeps {
	/// Whether some selector tests `class`.
	pub(super) fn tests_class(&self, class: Atom) -> bool {
		self.classes.contains(&class)
	}

	/// Whether some selector tests `flag` on a compound whose tag and
	/// classes element `node` has.
	pub(super) fn tests_state(&self, node: &Node, flag: ElementState) -> bool {
		let has = |name: Atom| node.attr(name).and_then(AttrValue::text).is_some();
		state_index(flag).is_none_or(|i| {
			self.state_compounds[i].any_matches(node.tag(), node.classes.as_slice(), &has)
		})
	}

	/// Adds to `out` (once each) the subjects of the descendant
	/// invalidation entries of `feature` whose filter an element with `tag`
	/// and `old` or `new` classes and attributes meets (both: a class added
	/// and another removed at once). False when one has no subject: every
	/// descendant may match differently.
	pub(super) fn descendant_subjects(
		&self,
		feature: Feature,
		tag: Option<Tag>,
		old: (&[Atom], &dyn Fn(Atom) -> bool),
		new: (&[Atom], &dyn Fn(Atom) -> bool),
		root: NodeId,
		out: &mut Vec<(Subject, NodeId)>,
	) -> bool {
		let entries = match feature {
			Feature::Class(class) => self.descendant_classes.get(&class),
			Feature::Attr(name) => self.descendant_attrs.get(&name),
			Feature::State(state) => state_index(state).map(|i| &self.descendant_states[i]),
			Feature::Has => Some(&self.descendant_has),
		};
		for entry in entries.map_or_default(Vec::as_slice) {
			if !(entry.filter.matches(tag, old.0, old.1) || entry.filter.matches(tag, new.0, new.1)) {
				continue;
			}
			let Some(subject) = &entry.subject else {
				return false;
			};
			push_subject(out, subject, root);
		}
		true
	}

	/// The interned subject for selector suffix `parts` (right of an
	/// ancestor compound): its subject compound keyed
	/// ([`CompiledCompound::keyed`]), or tied to a keyed compound by `>`
	/// steps alone (`.on #list > *`: toggling `.on` re-matches the list's
	/// children, not everything below), which tests each element against a
	/// fixed number of its parents. `None` otherwise: testing a universal
	/// subject below a descendant step (`.on .list *`) would search each
	/// element's ancestors, so the whole subtree re-matches instead.
	fn intern(&mut self, parts: &[(Combinator, CompiledCompound)]) -> Option<Subject> {
		let keyed = parts.iter().rposition(|(_, compound)| compound.keyed())?;
		if parts[keyed + 1..]
			.iter()
			.any(|(link, _)| *link != Combinator::Child)
		{
			return None;
		}
		// Only `>` links to the ancestor compound are checked (against the
		// subject's root); any other link is matched as a descendant one.
		let mut parts = parts.to_vec();
		if parts[0].0 != Combinator::Child {
			parts[0].0 = Combinator::Descendant;
		}
		if let Some(interned) = self.subjects.get(parts.as_slice()) {
			return Some(Rc::clone(interned));
		}
		let interned: Subject = parts.into();
		self.subjects.insert(Rc::clone(&interned));
		Some(interned)
	}

	/// Adds a descendant invalidation entry for `feature` (once).
	fn add_descendant(&mut self, feature: Feature, filter: Relaxed, subject: Option<&Subject>) {
		let list = match feature {
			Feature::Class(class) => self.descendant_classes.entry(class).or_default(),
			Feature::Attr(name) => self.descendant_attrs.entry(name).or_default(),
			Feature::State(state) => match state_index(state) {
				Some(i) => &mut self.descendant_states[i],
				None => return,
			},
			Feature::Has => &mut self.descendant_has,
		};
		let same = |e: &DescendantEntry| {
			e.filter == filter
				&& match (&e.subject, subject) {
					(Some(a), Some(b)) => Rc::ptr_eq(a, b),
					(a, b) => a.is_none() && b.is_none(),
				}
		};
		if !list.iter().any(same) {
			list.push(DescendantEntry { filter, subject: subject.cloned() });
		}
	}

	/// Records `:has()` argument `rel` anchored at the elements meeting
	/// `filter`, a flip re-matching what `reach` says, with the context
	/// compounds of its `:is()` / `:not()` alternatives.
	fn add_has(&mut self, rel: &Relative, filter: Relaxed, reach: HasReach) {
		let anchor = HasAnchor {
			filter,
			span: rel.span,
			depth: rel.depth,
			positional: rel
				.compounds()
				.any(|c| c.uses(&|p| p.is_edge() || p.is_indexed())),
			reach,
		};
		if !self.has_anchors.contains(&anchor) {
			self.has_anchors.push(anchor);
		}
		for compound in rel.compounds() {
			compound.record_has_contexts(self);
		}
	}

	/// Pushes onto `out` (once each) the elements whose `:has()` may match
	/// differently after a change at element `node` (its features changed, it
	/// was inserted or is about to leave), with what each flip re-matches.
	pub(super) fn has_anchors(
		&self,
		doc: &Document,
		node: NodeId,
		out: &mut SmallVec<[(NodeId, HasReach); 4]>,
	) {
		if self.has_anchors.is_empty() {
			return;
		}
		let nodes = &doc.nodes;
		let meets = |filter: &Relaxed, id: NodeId| {
			let n = &nodes[id];
			let has = |name: Atom| n.attr(name).and_then(AttrValue::text).is_some();
			filter.matches(n.tag(), n.classes.as_slice(), &has)
		};
		let mut push = |id: NodeId, reach: HasReach| {
			if !out.contains(&(id, reach)) {
				out.push((id, reach));
			}
		};
		// Such a context may stand anywhere above or before the elements it
		// lets match, so their anchors may be anywhere below its parent (and
		// above it: every `:has()` with one has no depth).
		let n = &nodes[node];
		let has = |name: Atom| n.attr(name).and_then(AttrValue::text).is_some();
		if self
			.has_contexts
			.any_matches(n.tag(), n.classes.as_slice(), &has)
		{
			push(node, HasReach::Siblings);
		}
		let element = |c: &&NodeId| is_element_sibling(&nodes[**c]);
		let mut level = 0;
		let mut at = Some(node);
		while let Some(x) = at {
			let mut deeper = false;
			for anchor in &self.has_anchors {
				if anchor.depth.is_some_and(|d| level > d) {
					continue;
				}
				deeper = true;
				if anchor.span == 0 {
					if level > 0 && meets(&anchor.filter, x) {
						push(x, anchor.reach);
					}
					continue;
				}
				let Some(parent) = nodes[x].parent else {
					continue;
				};
				let siblings = &nodes[parent].children;
				let Some(i) = siblings.iter().position(|&c| c == x) else {
					continue;
				};
				// The siblings `x` is within `span` `+` steps of; with positions
				// tested, every one: `x` coming or going shifts those after it.
				let (before, after) = if anchor.positional {
					(usize::MAX, usize::MAX)
				} else {
					(anchor.span, 0)
				};
				let earlier = siblings[..i].iter().rev().filter(element).take(before);
				let later = siblings[i + 1..].iter().filter(element).take(after);
				for &sibling in earlier.chain(later) {
					if meets(&anchor.filter, sibling) {
						push(sibling, anchor.reach);
					}
				}
			}
			if !deeper {
				break;
			}
			level += 1;
			at = nodes[x].parent;
		}
	}

	/// What a change among `node`'s siblings can change: whether `node`
	/// itself may match differently (a selector tests the subject's
	/// position, or follows a `+` step while `adjacent`: `node`'s previous
	/// sibling changed) and whether its descendants may (the same, tested on
	/// an ancestor), each on a compound that, pseudo-classes aside, matches
	/// `node`. `bloom` holds `node`'s ancestors.
	pub(super) fn sibling_change(
		&self,
		doc: &Document,
		node: NodeId,
		adjacent: bool,
		bloom: &Bloom,
	) -> (bool, bool) {
		let cx = MatchCx { doc };
		let mut own = adjacent && self.adjacent_subject;
		let mut below = adjacent
			&& self
				.adjacent_prefixes
				.iter()
				.any(|prefix| prefix.matches(&cx, node, bloom));
		for (prefix, ancestor) in &self.sibling_prefixes {
			let seen = if *ancestor { below } else { own };
			if seen || !prefix.matches(&cx, node, bloom) {
				continue;
			}
			if *ancestor {
				below = true;
			} else {
				own = true;
			}
			if own && below {
				break;
			}
		}
		(own, below)
	}
}

/// `parts` (a selector prefix) relaxed for
/// [`AncestorDeps::sibling_prefixes`]: each compound [`CompiledCompound::relaxed`],
/// and each compound tested on a previous sibling (`X + Y`) dropped, `Y`
/// taking `X`'s link to what came before (siblings share their ancestors).
/// So `.log > * + *` becomes `.log > *`.
fn relaxed_prefix(
	parts: &[(Combinator, CompiledCompound)],
) -> Box<[(Combinator, CompiledCompound)]> {
	let mut out: Vec<(Combinator, CompiledCompound)> = Vec::with_capacity(parts.len());
	for (combinator, compound) in parts {
		let compiled = compound.clone().relaxed();
		let link = if *combinator == Combinator::NextSibling {
			out.pop().map_or(*combinator, |(link, _)| link)
		} else {
			*combinator
		};
		out.push((link, compiled));
	}
	out.into_boxed_slice()
}

impl CompiledSelector {
	/// Compiles `selector`, recording its ancestor features into `deps`.
	pub(super) fn new(selector: &Selector, deps: &mut AncestorDeps) -> Self {
		let last = selector.parts.len().saturating_sub(1);
		let parts: Box<[(Combinator, CompiledCompound)]> = selector
			.parts
			.iter()
			.map(|(combinator, compound)| {
				let compiled = CompiledCompound::new(compound);
				compiled.record_attrs(deps);
				compiled.record_tested(&Relaxed::default(), deps);
				(*combinator, compiled)
			})
			.collect();
		// Descendant invalidation sets: every compound linked to its successor
		// by a child or descendant step is an ancestor of the subject (the
		// successor being the subject, an ancestor of it or a sibling of one).
		// Compounds before a `+` are siblings: the sibling signatures cover
		// them.
		if last > 0 && !parts.iter().any(|(_, c)| c.never) {
			for i in 0..last {
				if selector.parts[i + 1].0 != Combinator::NextSibling {
					let subject = deps.intern(&parts[i + 1..]);
					parts[i]
						.1
						.record_descendants(&Relaxed::default(), subject.as_ref(), deps);
				}
			}
		}
		for (i, (combinator, compound)) in parts.iter().enumerate() {
			if *combinator == Combinator::NextSibling && i > 0 {
				parts[i - 1].1.record_sibling(deps);
			}
			compound.record_of_filters(deps);
			if !compound.never {
				compound.record_contexts(i == last, deps);
				let beside = i < last && parts[i + 1].0 == Combinator::NextSibling;
				compound.record_has(&Relaxed::default(), HasReach::beside(beside), deps);
			}
		}
		// Compounds whose element's match depends on its siblings: the
		// subject and the ancestor ones (a compound before a `+` only
		// decides its successor's match, recorded as that one's).
		let mut ancestor = true;
		for i in (0..=last).rev() {
			if i < last && selector.parts[i + 1].0 == Combinator::NextSibling {
				ancestor = false;
			}
			if i < last && !ancestor {
				continue;
			}
			// Contexts inside its `:is()`s are `record_contexts`'.
			if parts[i].1.uses_own(&|p| p.is_edge() || p.is_indexed()) {
				deps
					.sibling_prefixes
					.push((Prefix::new(&parts[..=i]), i < last));
			}
			if i > 0 && selector.parts[i].0 == Combinator::NextSibling {
				if i == last {
					deps.adjacent_subject = true;
				} else {
					deps.adjacent_prefixes.push(Prefix::new(&parts[..=i]));
				}
			}
		}
		Self { parts, pseudo_element: selector.pseudo_element, specificity: selector.specificity }
	}

	/// Whether no element can ever match (unknown type selector somewhere).
	pub(super) fn never_matches(&self) -> bool {
		self.parts.iter().any(|(_, c)| c.never)
	}

	/// Where the rule index files the selector so that an element tests only
	/// the selectors it may match: by its subject compound's keys (one of
	/// which every element it matches has; a subject keyed only through
	/// `:is()`, as `:is(h1, h2)`, by each alternative's), else, when the
	/// subject is universal and a child (`.row > *`), by its parent's.
	pub(super) fn filing(&self) -> Filing {
		let mut keys = SmallVec::new();
		match &*self.parts {
			[.., (_, subject)] if subject.buckets(&mut keys) => Filing::Subject(keys),
			[.., (_, parent), (Combinator::Child, _)] if parent.buckets(&mut keys) => {
				Filing::Parent(keys)
			},
			_ => Filing::Universal,
		}
	}

	/// The bloom hashes the selector's ancestor compounds require.
	pub(super) fn ancestor_filter(&self) -> AncestorFilter {
		AncestorFilter::of(&self.parts)
	}

	/// Whether the selector uses `:first-child` / `:last-child` /
	/// `:only-child` anywhere (tracked through the first/last element child).
	pub(super) fn uses_position(&self) -> bool {
		self
			.parts
			.iter()
			.any(|(_, c)| c.uses(&CompiledPseudo::is_edge))
	}

	/// Whether the selector uses `:empty` anywhere (inside `:is()` /
	/// `:not()` / `:has()` too): content filling or emptying an element can
	/// affect it.
	pub(super) fn uses_empty(&self) -> bool {
		let empty = |p: &CompiledPseudo| matches!(p, CompiledPseudo::Empty);
		let anywhere = |p: &CompiledPseudo| match p {
			CompiledPseudo::Has(list) => list
				.iter()
				.flat_map(Relative::compounds)
				.any(|c| c.uses(&empty)),
			other => empty(other),
		};
		self.parts.iter().any(|(_, c)| c.uses(&anywhere))
	}

	/// Whether the selector uses an index-based structural pseudo-class
	/// (`:nth-*`, `:*-of-type`) or a sibling combinator (`+`): any sibling
	/// change can affect it.
	pub(super) fn uses_siblings(&self) -> bool {
		self.parts.iter().any(|(combinator, c)| {
			*combinator == Combinator::NextSibling
				|| c.uses(&CompiledPseudo::is_indexed)
				|| c.links_siblings()
		})
	}

	/// Whether element `node` matches.
	pub(super) fn matches(&self, doc: &Document, node: NodeId) -> bool {
		let cx = MatchCx { doc };
		match self.parts.len() {
			0 => false,
			n => cx.matches_at(&self.parts, n - 1, node, Scope::Document),
		}
	}
}

impl CompiledCompound {
	/// Interns a compound's names.
	fn new(compound: &Compound) -> Self {
		let (tag, never) = match &compound.tag {
			Some(name) => Tag::from_name(name).map_or((None, true), |t| (Some(t), false)),
			None => (None, false),
		};
		Self {
			tag,
			never,
			id: compound.id.as_deref().map(Box::from),
			classes: compound.classes.iter().map(|c| Atom::new(c)).collect(),
			attrs: compound
				.attrs
				.iter()
				.cloned()
				.chain(compound.pseudo.iter().filter_map(presence_attr))
				.map(|a| (Atom::new(&a.name), a))
				.collect(),
			pseudo: compound
				.pseudo
				.iter()
				.filter_map(CompiledPseudo::new)
				.collect(),
		}
	}

	/// The compound without the pseudo-classes that test more than an
	/// element's own tag, id, classes and attributes, keeping its `:is()` /
	/// `:where()` lists with each alternative's own compound relaxed alike
	/// (its context dropped): it matches a superset of the compound's
	/// elements, and `:where(tr.x:last-child)` still only matches `tr.x` rows
	/// rather than every element.
	fn relaxed(self) -> Self {
		let pseudo = self
			.pseudo
			.into_iter()
			.filter_map(|p| match p {
				CompiledPseudo::Is(list) => Some(CompiledPseudo::Is(
					list
						.iter()
						.map(|alt| {
							Alternative(Box::new([(Combinator::Descendant, alt.own().clone().relaxed())]))
						})
						.collect(),
				)),
				_ => None,
			})
			.collect();
		Self { pseudo, ..self }
	}

	/// Whether one of this compound's `:is()` / `:not()` alternatives (nested
	/// ones included) has a `+` step.
	fn links_siblings(&self) -> bool {
		self.pseudo.iter().any(|p| match p {
			CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => list.iter().any(|alt| {
				alt.0
					.iter()
					.skip(1)
					.any(|(link, _)| *link == Combinator::NextSibling)
					|| alt.compounds().any(Self::links_siblings)
			}),
			_ => false,
		})
	}

	/// Records the context compounds of this compound's `:is()` / `:not()`
	/// alternatives (nested ones included): [`Alternative::record_context`],
	/// `subject` telling whether this compound is its selector's subject.
	fn record_contexts(&self, subject: bool, deps: &mut AncestorDeps) {
		for pseudo in &self.pseudo {
			if let CompiledPseudo::Not(list) | CompiledPseudo::Is(list) = pseudo {
				for alt in list.iter().filter(|alt| !alt.never()) {
					alt.record_context(subject, deps);
					alt.own().record_contexts(subject, deps);
				}
			}
		}
	}

	/// Records the `:has()`s of this compound and of its `:is()` / `:not()`
	/// alternatives' own compounds (with `outer`, a nested compound's host's
	/// requirements) as anchored at the element it matches, a flip
	/// re-matching what `reach` says. Those of its `of S` filters anchor at
	/// siblings: a flip re-matches everything below the parent.
	fn record_has(&self, outer: &Relaxed, reach: HasReach, deps: &mut AncestorDeps) {
		if self.never {
			return;
		}
		let relaxed = outer.with(self);
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::Has(list) => {
					for rel in list.iter().filter(|rel| !rel.never()) {
						deps.add_has(rel, relaxed.clone(), reach);
					}
				},
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.for_each(|alt| alt.own().record_has(&relaxed, reach, deps));
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list
						.iter()
						.for_each(|c| c.record_has(&Relaxed::default(), HasReach::Siblings, deps));
				},
				_ => {},
			}
		}
	}

	/// Records, for a compound of a `:has()` argument, the context compounds
	/// of its `:is()` / `:not()` alternatives (nested ones and those in `of S`
	/// filters included) as [`AncestorDeps::has_contexts`], with what they
	/// test.
	fn record_has_contexts(&self, deps: &mut AncestorDeps) {
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					for alt in list.iter().filter(|alt| !alt.never()) {
						let last = alt.0.len() - 1;
						for (_, context) in &alt.0[..last] {
							deps.has_contexts.insert(Relaxed::default().with(context));
							context.record_tested(&Relaxed::default(), deps);
						}
						alt.compounds().for_each(|c| c.record_has_contexts(deps));
					}
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list.iter().for_each(|c| c.record_has_contexts(deps));
				},
				_ => {},
			}
		}
	}

	/// Whether one of its `:is()` / `:not()` alternatives (nested ones and
	/// those in `of S` filters included) has a context compound.
	fn nests_contexts(&self) -> bool {
		self.pseudo.iter().any(|p| match p {
			CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => list
				.iter()
				.any(|alt| alt.0.len() > 1 || alt.compounds().any(Self::nests_contexts)),
			CompiledPseudo::NthChild { of: Some(list), .. } => list.iter().any(Self::nests_contexts),
			_ => false,
		})
	}

	/// Whether the compound only matches elements carrying a tag, id, class
	/// or attribute it names: itself, or every alternative of one of its
	/// `:is()` lists (`.on>:is(.head,.body)`). A compound that is not keyed
	/// (`*`, `:not(.x)`, `:hover`) may match any element: unless `>` steps
	/// tie it to a keyed compound, a change it depends on re-matches a whole
	/// subtree rather than testing it ([`AncestorDeps::intern`]).
	fn keyed(&self) -> bool {
		self.never
			|| self.tag.is_some()
			|| self.id.is_some()
			|| !self.classes.is_empty()
			|| !self.attrs.is_empty()
			|| self.pseudo.iter().any(|p| match p {
				CompiledPseudo::Is(list) => list.iter().all(|alt| alt.own().keyed()),
				_ => false,
			})
	}

	/// Pushes onto `out` (once each) the index buckets of the elements this
	/// compound matches: its most selective key, `:root`'s, or else the
	/// buckets of every alternative of an `:is()` they all have (one that can
	/// match nothing has none). False, leaving `out` as it was, when it may
	/// match any element.
	fn buckets(&self, out: &mut SmallVec<[BucketKey; 2]>) -> bool {
		let value = self
			.attrs
			.iter()
			.find(|(_, a)| a.op == css::AttrOp::Equals && !a.case_insensitive);
		let key = if let Some(id) = &self.id {
			BucketKey::Id(id.clone())
		} else if let Some((name, a)) = value {
			BucketKey::Value(*name, a.value.as_str().into())
		} else if let Some(&class) = self.classes.first() {
			BucketKey::Class(class)
		} else if let Some(tag) = self.tag {
			BucketKey::Tag(tag)
		} else if let Some((name, _)) = self.attrs.first() {
			BucketKey::Attr(*name)
		} else if self.pseudo.contains(&CompiledPseudo::Root) {
			BucketKey::Root
		} else {
			return self.pseudo.iter().any(|p| {
				let CompiledPseudo::Is(list) = p else {
					return false;
				};
				let start = out.len();
				let keyed = list
					.iter()
					.filter(|alt| !alt.never())
					.all(|alt| alt.own().buckets(out));
				if !keyed || out.len() == start {
					out.truncate(start);
					return false;
				}
				true
			});
		};
		if !out.contains(&key) {
			out.push(key);
		}
		true
	}

	/// Adds every attribute name this compound (or a nested compound) tests to
	/// [`AncestorDeps::selector_attrs`].
	fn record_attrs(&self, deps: &mut AncestorDeps) {
		deps
			.selector_attrs
			.extend(self.attrs.iter().map(|(name, _)| *name));
		if self.id.is_some() {
			deps.selector_attrs.insert(Atom::ID);
		}
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.flat_map(Alternative::compounds)
						.for_each(|c| c.record_attrs(deps));
				},
				CompiledPseudo::Has(list) => {
					list
						.iter()
						.flat_map(Relative::compounds)
						.for_each(|c| c.record_attrs(deps));
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list.iter().for_each(|c| c.record_attrs(deps));
				},
				_ => {},
			}
		}
	}

	/// Adds the classes this compound (or a nested compound) tests to
	/// [`AncestorDeps::classes`] and, for each state flag it tests, its
	/// requirements with `outer`'s (a nested compound's host) to
	/// [`AncestorDeps::state_compounds`]. `:nth-child(… of S)` filters test
	/// siblings: without the host's requirements.
	fn record_tested(&self, outer: &Relaxed, deps: &mut AncestorDeps) {
		if self.never {
			return;
		}
		let relaxed = outer.with(self);
		deps.classes.extend(self.classes.iter().copied());
		// An element matching this compound meets one alternative of its first
		// `:is()` too: the state is tested only on elements meeting one.
		let alternatives = self.pseudo.iter().find_map(|p| match p {
			CompiledPseudo::Is(list) => Some(list),
			_ => None,
		});
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::State(state) => {
					let Some(i) = state_index(*state) else {
						continue;
					};
					match alternatives {
						Some(list) => {
							for alt in list.iter().filter(|alt| !alt.never()) {
								deps.state_compounds[i].insert(relaxed.with(alt.own()));
							}
						},
						None => deps.state_compounds[i].insert(relaxed.clone()),
					}
				},
				// The context compounds are recorded by `record_contexts`.
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.for_each(|alt| alt.own().record_tested(&relaxed, deps));
				},
				// Tested on other elements; the contexts of their `:is()`s are
				// recorded by `record_has_contexts`.
				CompiledPseudo::Has(list) => {
					list
						.iter()
						.flat_map(Relative::compounds)
						.for_each(|c| c.record_tested(&Relaxed::default(), deps));
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list
						.iter()
						.for_each(|c| c.record_tested(&Relaxed::default(), deps));
				},
				_ => {},
			}
		}
	}

	/// Records the descendant invalidation entries of this ancestor compound
	/// (or a nested compound, with its host's requirements `outer`): one per
	/// class, attribute and state flag it tests, filtered by its tag and
	/// classes, invalidating `subject`.
	fn record_descendants(
		&self,
		outer: &Relaxed,
		subject: Option<&Subject>,
		deps: &mut AncestorDeps,
	) {
		let relaxed = outer.with(self);
		for &class in &self.classes {
			deps.add_descendant(Feature::Class(class), relaxed.without(class), subject);
		}
		for (name, _) in &self.attrs {
			deps.add_descendant(Feature::Attr(*name), relaxed.without_attr(*name), subject);
		}
		if self.id.is_some() {
			deps.add_descendant(Feature::Attr(Atom::ID), relaxed.without_attr(Atom::ID), subject);
		}
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::State(state) => {
					deps.add_descendant(Feature::State(*state), relaxed.clone(), subject);
				},
				CompiledPseudo::Has(_) => deps.add_descendant(Feature::Has, relaxed.clone(), subject),
				// The context compounds are recorded by `record_contexts`.
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.for_each(|alt| alt.own().record_descendants(&relaxed, subject, deps));
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list
						.iter()
						.for_each(|c| c.record_descendants(&relaxed, subject, deps));
				},
				_ => {},
			}
		}
	}

	/// Adds the classes and attributes this compound (tested on a sibling)
	/// and its nested compounds test to [`AncestorDeps::sibling_classes`] /
	/// [`AncestorDeps::sibling_attrs`].
	fn record_sibling(&self, deps: &mut AncestorDeps) {
		deps.sibling_classes.extend(self.classes.iter().copied());
		deps
			.sibling_attrs
			.extend(self.attrs.iter().map(|(name, _)| *name));
		if self.id.is_some() {
			deps.sibling_attrs.insert(Atom::ID);
		}
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::State(state) => deps.sibling_states.set(*state, true),
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.flat_map(Alternative::compounds)
						.for_each(|c| c.record_sibling(deps));
				},
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list.iter().for_each(|c| c.record_sibling(deps));
				},
				_ => {},
			}
		}
	}

	/// Records the `:nth-child(… of S)` filters in this compound (nested
	/// ones included) as tested on siblings.
	fn record_of_filters(&self, deps: &mut AncestorDeps) {
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::NthChild { of: Some(list), .. } => {
					list.iter().for_each(|c| c.record_sibling(deps));
				},
				CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
					list
						.iter()
						.flat_map(Alternative::compounds)
						.for_each(|c| c.record_of_filters(deps));
				},
				_ => {},
			}
		}
	}

	/// Bloom hashes of features an element must have to match.
	fn required_hashes(&self, out: &mut SmallVec<[u32; 4]>) {
		if let Some(tag) = self.tag {
			out.push(feature_hash(0, tag));
		}
		if let Some(id) = &self.id {
			out.push(feature_hash(1, &**id));
		}
		out.extend(self.classes.iter().map(|&c| feature_hash(2, c)));
		out.extend(self.attrs.iter().map(|(name, _)| feature_hash(3, *name)));
	}

	/// Whether a pseudo-class tested on the compound's own element (inside
	/// `:not()` / `:is()` too, but not on their context compounds) satisfies
	/// `f`.
	fn uses_own(&self, f: &dyn Fn(&CompiledPseudo) -> bool) -> bool {
		self.pseudo.iter().any(|p| match p {
			CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => {
				list.iter().any(|alt| alt.own().uses_own(f))
			},
			other => f(other),
		})
	}

	/// Whether any pseudo-class (inside `:not()` / `:is()`, their context
	/// compounds included) satisfies `f`.
	fn uses(&self, f: &dyn Fn(&CompiledPseudo) -> bool) -> bool {
		self.pseudo.iter().any(|p| match p {
			CompiledPseudo::Not(list) | CompiledPseudo::Is(list) => list
				.iter()
				.flat_map(Alternative::compounds)
				.any(|c| c.uses(f)),
			other => f(other),
		})
	}
}

/// The `[name]` test a pseudo-class that is an attribute's presence
/// (`:checked`, `:disabled`) stands for, so it matches, indexes and
/// invalidates as that attribute selector does.
fn presence_attr(pseudo: &PseudoClass) -> Option<AttrSelector> {
	let name = match pseudo {
		PseudoClass::Checked => "checked",
		PseudoClass::Disabled => "disabled",
		_ => return None,
	};
	Some(AttrSelector {
		name:             name.into(),
		op:               css::AttrOp::Exists,
		value:            String::new(),
		case_insensitive: false,
	})
}

impl CompiledPseudo {
	/// Compiles one pseudo-class; `None` for the ones [`presence_attr`]
	/// turns into attribute tests.
	fn new(pseudo: &PseudoClass) -> Option<Self> {
		Some(match pseudo {
			PseudoClass::Hover => Self::State(ElementState::HOVER),
			PseudoClass::Active => Self::State(ElementState::ACTIVE),
			PseudoClass::Focus => Self::State(ElementState::FOCUS),
			PseudoClass::FocusVisible => Self::State(ElementState::FOCUS_VISIBLE),
			PseudoClass::FocusWithin => Self::State(ElementState::FOCUS_WITHIN),
			PseudoClass::FirstChild => Self::FirstChild,
			PseudoClass::LastChild => Self::LastChild,
			PseudoClass::OnlyChild => Self::OnlyChild,
			PseudoClass::NthChild(nth, of) | PseudoClass::NthLastChild(nth, of) => Self::NthChild {
				nth:  *nth,
				last: matches!(pseudo, PseudoClass::NthLastChild(..)),
				of:   of
					.as_ref()
					.map(|list| list.iter().map(CompiledCompound::new).collect()),
			},
			PseudoClass::NthOfType(nth) => Self::NthOfType { nth: *nth, last: false },
			PseudoClass::NthLastOfType(nth) => Self::NthOfType { nth: *nth, last: true },
			PseudoClass::Root => Self::Root,
			PseudoClass::Empty => Self::Empty,
			PseudoClass::Not(list) => Self::Not(list.iter().map(Alternative::new).collect()),
			// Specificity is the selector's, settled at parse; matching is
			// `:is()`'s.
			PseudoClass::Is(list) | PseudoClass::Where(list) => {
				Self::Is(list.iter().map(Alternative::new).collect())
			},
			PseudoClass::Has(list) => Self::Has(list.iter().map(Relative::new).collect()),
			PseudoClass::Checked | PseudoClass::Disabled => return None,
		})
	}
}

impl CompiledPseudo {
	/// Tracked through the first/last element child.
	const fn is_edge(&self) -> bool {
		matches!(self, Self::FirstChild | Self::LastChild | Self::OnlyChild)
	}

	/// Depends on the element's index among its siblings.
	const fn is_indexed(&self) -> bool {
		matches!(self, Self::NthChild { .. } | Self::NthOfType { .. })
	}
}

/// Matching context.
struct MatchCx<'a> {
	/// The document.
	doc: &'a Document,
}

/// What bounds a right-to-left match ([`MatchCx::matches_at`]) besides the
/// document.
#[derive(Clone, Copy)]
enum Scope {
	/// Nothing.
	Document,
	/// An active subject's root ([`matches_any`]): the first compound's `>`
	/// link requires a child of it.
	Subject(NodeId),
	/// A `:has()` argument's ([`Relative`]): the first compound's link must
	/// reach `anchor`, and no step reaches `stop`, the anchor or, for an
	/// argument starting with `+`, its parent.
	Has {
		/// The element testing the `:has()`.
		anchor: NodeId,
		/// The element bounding the ones the argument tests.
		stop:   NodeId,
	},
}

impl MatchCx<'_> {
	/// Whether `parts[..=i]` match with `parts[i]` on `node` within `scope`.
	fn matches_at(
		&self,
		parts: &[(Combinator, CompiledCompound)],
		i: usize,
		node: NodeId,
		scope: Scope,
	) -> bool {
		if !self.compound_matches(&parts[i].1, node) {
			return false;
		}
		let mut at = self.doc.nodes[node].parent;
		if i == 0 {
			return match (scope, parts[0].0) {
				(Scope::Subject(root), Combinator::Child) => at == Some(root),
				(Scope::Has { anchor, .. }, Combinator::Child) => at == Some(anchor),
				(Scope::Has { anchor, .. }, Combinator::NextSibling) => {
					prev_element_sibling(self.doc, node) == Some(anchor)
				},
				_ => true,
			};
		}
		let stop = match scope {
			Scope::Has { stop, .. } => Some(stop),
			Scope::Document | Scope::Subject(_) => None,
		};
		match parts[i].0 {
			Combinator::Child => {
				at.is_some_and(|p| Some(p) != stop && self.matches_at(parts, i - 1, p, scope))
			},
			Combinator::NextSibling => prev_element_sibling(self.doc, node)
				.is_some_and(|s| self.matches_at(parts, i - 1, s, scope)),
			Combinator::Descendant => {
				while let Some(p) = at
					&& Some(p) != stop
				{
					if self.matches_at(parts, i - 1, p, scope) {
						return true;
					}
					at = self.doc.nodes[p].parent;
				}
				false
			},
		}
	}

	/// Whether an element related to `anchor` as `rel` says matches it: one
	/// of those at `rel`'s depth below the anchor, or below its sibling `rel`
	/// spans.
	fn has(&self, rel: &Relative, anchor: NodeId) -> bool {
		let nodes = &self.doc.nodes;
		let (top, stop) = if rel.span == 0 {
			(anchor, anchor)
		} else {
			let Some(parent) = nodes[anchor].parent else {
				return false;
			};
			let siblings = &nodes[parent].children;
			let Some(at) = siblings.iter().position(|&c| c == anchor) else {
				return false;
			};
			let Some(&top) = siblings[at + 1..]
				.iter()
				.filter(|&&c| is_element_sibling(&nodes[c]))
				.nth(rel.span - 1)
			else {
				return false;
			};
			(top, parent)
		};
		let scope = Scope::Has { anchor, stop };
		let last = rel.parts.len() - 1;
		let mut stack: SmallVec<[(NodeId, usize); 16]> = SmallVec::new();
		stack.push((top, 0));
		while let Some((id, depth)) = stack.pop() {
			// Below the anchor, not the anchor itself.
			let tested = (rel.span > 0 || depth > 0) && rel.depth.is_none_or(|d| d == depth);
			if tested && self.matches_at(&rel.parts, last, id, scope) {
				return true;
			}
			if rel.depth.is_none_or(|d| depth < d) {
				stack.extend(
					nodes[id]
						.children
						.iter()
						.filter(|&&c| is_element_sibling(&nodes[c]))
						.map(|&c| (c, depth + 1)),
				);
			}
		}
		false
	}

	/// 1-based position of element `id` among its element siblings accepted
	/// by `counts` (from the end when `last`); a parentless element is 1.
	fn index(&self, id: NodeId, last: bool, counts: impl Fn(NodeId) -> bool) -> i32 {
		let Some(parent) = self.doc.nodes[id].parent else {
			return 1;
		};
		let children = &self.doc.nodes[parent].children;
		let accepted =
			|c: &&NodeId| **c == id || (is_element_sibling(&self.doc.nodes[**c]) && counts(**c));
		let before = |iter: &mut dyn Iterator<Item = &NodeId>| {
			iter.filter(accepted).take_while(|&&c| c != id).count()
		};
		let n = if last {
			before(&mut children.iter().rev())
		} else {
			before(&mut children.iter())
		};
		i32::try_from(n + 1).unwrap_or(i32::MAX)
	}

	/// Whether element `id` is the subject of `alt`.
	fn alternative_matches(&self, alt: &Alternative, id: NodeId) -> bool {
		self.matches_at(&alt.0, alt.0.len() - 1, id, Scope::Document)
	}

	/// Whether one compound matches element `id`.
	fn compound_matches(&self, compound: &CompiledCompound, id: NodeId) -> bool {
		let node = &self.doc.nodes[id];
		let Some(tag) = node.tag() else { return false };
		if compound.never || compound.tag.is_some_and(|t| t != tag) {
			return false;
		}
		if let Some(want) = &compound.id {
			let actual = node.attr(Atom::ID).and_then(AttrValue::text);
			if actual.as_deref() != Some(&**want) {
				return false;
			}
		}
		if !compound.classes.iter().all(|&c| node.has_class(c)) {
			return false;
		}
		if !compound
			.attrs
			.iter()
			.all(|(name, sel)| sel.matches(node.attr(*name).and_then(AttrValue::text).as_deref()))
		{
			return false;
		}
		compound.pseudo.iter().all(|pseudo| match pseudo {
			CompiledPseudo::State(state) => node.element_state.contains(*state),
			CompiledPseudo::FirstChild => is_first_child(self.doc, id),
			CompiledPseudo::LastChild => is_last_child(self.doc, id),
			CompiledPseudo::OnlyChild => is_first_child(self.doc, id) && is_last_child(self.doc, id),
			CompiledPseudo::NthChild { nth, last, of } => {
				let counts = |s: NodeId| {
					of.as_ref()
						.is_none_or(|list| list.iter().any(|c| self.compound_matches(c, s)))
				};
				counts(id) && nth.matches(self.index(id, *last, counts))
			},
			CompiledPseudo::NthOfType { nth, last } => {
				let same = |s: NodeId| self.doc.nodes[s].tag() == Some(tag);
				nth.matches(self.index(id, *last, same))
			},
			CompiledPseudo::Root => id == self.doc.root(),
			CompiledPseudo::Empty => super::is_empty(self.doc, id),
			CompiledPseudo::Not(list) => !list.iter().any(|alt| self.alternative_matches(alt, id)),
			CompiledPseudo::Is(list) => list.iter().any(|alt| self.alternative_matches(alt, id)),
			CompiledPseudo::Has(list) => list.iter().any(|rel| self.has(rel, id)),
		})
	}
}

/// Whether `node` counts as an element sibling (generated and text nodes do
/// not).
const fn is_element_sibling(node: &Node) -> bool {
	node.pseudo.is_none() && !node.is_text()
}

/// The element sibling immediately before `id`, ignoring text and generated
/// nodes.
fn prev_element_sibling(doc: &Document, id: NodeId) -> Option<NodeId> {
	let parent = doc.nodes[id].parent?;
	let children = &doc.nodes[parent].children;
	let at = children.iter().position(|c| *c == id)?;
	children[..at]
		.iter()
		.rev()
		.find(|c| is_element_sibling(&doc.nodes[**c]))
		.copied()
}

/// The first and last element children of `parent` (ignoring generated
/// nodes).
pub(super) fn element_bounds(doc: &Document, parent: NodeId) -> (Option<NodeId>, Option<NodeId>) {
	let children = &doc.nodes[parent].children;
	let pick = |c: &&NodeId| is_element_sibling(&doc.nodes[**c]);
	(children.iter().find(pick).copied(), children.iter().rev().find(pick).copied())
}

/// Adds active subject `subject` rooted at `root` to `out`, once.
pub(super) fn push_subject(out: &mut Vec<(Subject, NodeId)>, subject: &Subject, root: NodeId) {
	if !out
		.iter()
		.any(|(s, r)| *r == root && Rc::ptr_eq(s, subject))
	{
		out.push((Rc::clone(subject), root));
	}
}

/// Whether element `node` matches one of `subjects` (the active ones of
/// descendant invalidation sets).
pub(super) fn matches_any(doc: &Document, node: NodeId, subjects: &[(Subject, NodeId)]) -> bool {
	let cx = MatchCx { doc };
	subjects
		.iter()
		.any(|(parts, root)| cx.matches_at(parts, parts.len() - 1, node, Scope::Subject(*root)))
}

/// `:first-child` (a parentless element matches).
fn is_first_child(doc: &Document, id: NodeId) -> bool {
	doc.nodes[id]
		.parent
		.is_none_or(|p| element_bounds(doc, p).0 == Some(id))
}

/// `:last-child` (a parentless element matches).
fn is_last_child(doc: &Document, id: NodeId) -> bool {
	doc.nodes[id]
		.parent
		.is_none_or(|p| element_bounds(doc, p).1 == Some(id))
}

/// Hashes one bloom feature (`kind` separates tags, ids, classes and
/// attributes).
fn feature_hash(kind: u8, value: impl Hash) -> u32 {
	let mut hasher = FxHasher::default();
	kind.hash(&mut hasher);
	value.hash(&mut hasher);
	let h = hasher.finish();
	#[expect(clippy::cast_possible_truncation, reason = "folding a 64-bit hash to 32 bits")]
	let folded = (h ^ (h >> 32)) as u32;
	folded
}

/// Calls `f` with the bloom hash of every feature of element `node`.
fn element_features(node: &Node, mut f: impl FnMut(u32)) {
	if let Some(tag) = node.tag() {
		f(feature_hash(0, tag));
	}
	for (name, value) in &node.attrs {
		if *value == AttrValue::Bool(false) {
			continue;
		}
		if *name == Atom::ID
			&& let Some(text) = value.text()
		{
			f(feature_hash(1, &*text));
		}
		f(feature_hash(3, *name));
	}
	for &class in &node.classes {
		f(feature_hash(2, class));
	}
}

/// Number of counters in the ancestor bloom filter (a power of two).
const BLOOM_SLOTS: usize = 4096;
/// Mask selecting a counter slot from hash bits.
const BLOOM_MASK: u32 = 4095;

/// Counting bloom filter over the features of the ancestors of the element
/// being matched.
#[derive(Debug, Default)]
pub(super) struct Bloom {
	/// Counters, two per feature (empty until [`Bloom::ensure`]).
	counts: Vec<u16>,
}

impl Bloom {
	/// Allocates the counters (once) and clears them.
	pub(super) fn ensure(&mut self) {
		if self.counts.len() == BLOOM_SLOTS {
			self.counts.fill(0);
		} else {
			self.counts = vec![0; BLOOM_SLOTS];
		}
	}

	/// The two counter slots of a hash.
	const fn slots(hash: u32) -> [usize; 2] {
		[(hash & BLOOM_MASK) as usize, ((hash >> 12) & BLOOM_MASK) as usize]
	}

	/// Whether a feature may be present.
	fn may_contain(&self, hash: u32) -> bool {
		Self::slots(hash).iter().all(|&s| self.counts[s] > 0)
	}

	/// Adds an element's features (entering its subtree).
	pub(super) fn push(&mut self, node: &Node) {
		let counts = &mut self.counts;
		element_features(node, |h| {
			for s in Self::slots(h) {
				counts[s] = counts[s].saturating_add(1);
			}
		});
	}

	/// Removes an element's features (leaving its subtree). Must mirror a
	/// [`Bloom::push`] of the same, unchanged node.
	pub(super) fn pop(&mut self, node: &Node) {
		let counts = &mut self.counts;
		element_features(node, |h| {
			for s in Self::slots(h) {
				counts[s] = counts[s].saturating_sub(1);
			}
		});
	}
}

impl Document {
	/// Whether element `node` matches the selector list (DOM
	/// `Element.matches`). Invalid lists and pseudo-element selectors match
	/// nothing.
	pub fn matches(&self, node: NodeId, selectors: &str) -> bool {
		let Ok(compiled) = compiled_list(selectors) else {
			return false;
		};
		self.nodes[node].tag().is_some() && compiled.iter().any(|s| s.matches(self, node))
	}

	/// Every element matching the selector list, in document order (DOM
	/// `querySelectorAll` on the document). Pseudo-element boxes never match.
	///
	/// # Errors
	/// The selector list does not parse.
	pub fn query_all(&self, selectors: &str) -> Result<Vec<NodeId>, css::ParseError> {
		let compiled = compiled_list(selectors)?;
		let mut found = Vec::new();
		let mut stack = vec![self.root()];
		while let Some(node) = stack.pop() {
			let n = &self.nodes[node];
			if n.tag().is_none() || n.pseudo.is_some() {
				continue;
			}
			if compiled.iter().any(|s| s.matches(self, node)) {
				found.push(node);
			}
			stack.extend(n.children.iter().rev().copied());
		}
		Ok(found)
	}

	/// The nearest inclusive ancestor element of `node` matching the selector
	/// list (DOM `Element.closest`); none once `node` is removed.
	pub fn closest(&self, node: NodeId, selectors: &str) -> Option<NodeId> {
		let compiled = compiled_list(selectors).ok()?;
		self
			.inclusive_ancestors(node)
			.find(|&n| self.nodes[n].tag().is_some() && compiled.iter().any(|s| s.matches(self, n)))
	}
}

/// A compiled ad-hoc selector list, or the error its source failed to parse
/// with.
type Compiled = Result<Rc<[CompiledSelector]>, css::ParseError>;

/// Ad-hoc selector lists kept before the memo is cleared.
const MEMO_CAP: usize = 256;

thread_local! {
	/// Compiled ad-hoc selector lists by source text. Per thread because atoms
	/// are interned per thread.
	static MEMO: RefCell<FxHashMap<Box<str>, Compiled>> = RefCell::new(FxHashMap::default());
}

/// The compiled list for `selectors`, parsing it only on first use.
fn compiled_list(selectors: &str) -> Compiled {
	MEMO.with_borrow_mut(|memo| {
		if let Some(hit) = memo.get(selectors) {
			return hit.clone();
		}
		if memo.len() >= MEMO_CAP {
			memo.clear();
		}
		let compiled = css::parse_selectors(selectors).map(|list| compile_list(&list).into());
		memo.insert(selectors.into(), compiled.clone());
		compiled
	})
}

/// Compiles an ad-hoc selector list (element selectors only).
fn compile_list(list: &[Selector]) -> Vec<CompiledSelector> {
	let mut deps = AncestorDeps::default();
	list
		.iter()
		.filter(|s| s.pseudo_element.is_none())
		.map(|s| CompiledSelector::new(s, &mut deps))
		.collect()
}
