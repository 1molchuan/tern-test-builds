//! Compiled selectors, right-to-left matching against the document tree, and
//! the ancestor bloom filter used while restyling.

use std::hash::{Hash, Hasher};

use rustc_hash::{FxHashSet, FxHasher};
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
	/// Bloom hashes every ancestor compound requires (quick reject).
	ancestor_hashes:    SmallVec<[u32; 4]>,
}

/// A compound with interned names.
#[derive(Debug)]
struct CompiledCompound {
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
#[derive(Debug)]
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
	/// `:not(...)`.
	Not(Box<[CompiledCompound]>),
}

/// Where the rule index files a selector (by its subject compound).
#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) enum BucketKey {
	/// `#id`.
	Id(Box<str>),
	/// `.class`.
	Class(Atom),
	/// Type selector.
	Tag(Tag),
	/// `[attr]`.
	Attr(Atom),
	/// Everything else.
	Universal,
}

/// Features that selectors test on ancestors (non-subject compounds): a
/// change to one of them on an element can change what its descendants match.
#[derive(Debug, Default)]
pub(super) struct AncestorDeps {
	/// Classes tested on ancestors.
	pub classes:        FxHashSet<Atom>,
	/// Attribute names tested on ancestors (`id` included).
	pub attrs:          FxHashSet<Atom>,
	/// State flags tested on ancestors.
	pub states:         ElementState,
	/// `:first-child` / `:last-child` tested on ancestors.
	pub position:       bool,
	/// Attribute names any selector tests, on any compound (`id` included):
	/// changing another attribute of an SVG element cannot change what it
	/// matches, so [`super::attr_changed`] skips the re-match.
	pub selector_attrs: FxHashSet<Atom>,
}

/// The type selector's tag, `None` for names the document has no element for.
pub(super) fn tag_named(name: &str) -> Option<Tag> {
	Some(match name {
		"html" => Tag::Html,
		"body" => Tag::Body,
		"div" => Tag::Div,
		"span" => Tag::Span,
		"a" => Tag::A,
		"hr" => Tag::Hr,
		"blockquote" => Tag::Blockquote,
		"section" => Tag::Section,
		"header" => Tag::Header,
		"footer" => Tag::Footer,
		"nav" => Tag::Nav,
		"aside" => Tag::Aside,
		"main" => Tag::Main,
		"article" => Tag::Article,
		"figure" => Tag::Figure,
		"label" => Tag::Label,
		"button" => Tag::Button,
		"i" => Tag::I,
		"b" => Tag::B,
		"strong" => Tag::Strong,
		"em" => Tag::Em,
		"del" => Tag::Del,
		"mark" => Tag::Mark,
		"p" => Tag::P,
		"ul" => Tag::Ul,
		"ol" => Tag::Ol,
		"li" => Tag::Li,
		"h1" => Tag::H1,
		"h2" => Tag::H2,
		"h3" => Tag::H3,
		"h4" => Tag::H4,
		"pre" => Tag::Pre,
		"code" => Tag::Code,
		"kbd" => Tag::Kbd,
		"table" => Tag::Table,
		"thead" => Tag::Thead,
		"tbody" => Tag::Tbody,
		"tr" => Tag::Tr,
		"th" => Tag::Th,
		"td" => Tag::Td,
		"dl" => Tag::Dl,
		"dt" => Tag::Dt,
		"dd" => Tag::Dd,
		"input" => Tag::Input,
		"textarea" => Tag::Textarea,
		"img" => Tag::Img,
		"svg" => Tag::Svg,
		"g" => Tag::G,
		"defs" => Tag::Defs,
		"linearGradient" | "lineargradient" => Tag::LinearGradient,
		"stop" => Tag::Stop,
		"path" => Tag::Path,
		"circle" => Tag::Circle,
		"line" => Tag::Line,
		"rect" => Tag::Rect,
		"mask" => Tag::Mask,
		"text" => Tag::Text,
		_ => return None,
	})
}

impl CompiledSelector {
	/// Compiles `selector`, recording its ancestor features into `deps`.
	pub(super) fn new(selector: &Selector, deps: &mut AncestorDeps) -> Self {
		let last = selector.parts.len().saturating_sub(1);
		let mut ancestor_hashes = SmallVec::new();
		let parts = selector
			.parts
			.iter()
			.enumerate()
			.map(|(i, (combinator, compound))| {
				let compiled = CompiledCompound::new(compound);
				compiled.record_attrs(deps);
				if i < last {
					compiled.record_deps(deps);
					compiled.required_hashes(&mut ancestor_hashes);
				}
				(*combinator, compiled)
			})
			.collect();
		Self {
			parts,
			pseudo_element: selector.pseudo_element,
			specificity: selector.specificity,
			ancestor_hashes,
		}
	}

	/// Whether no element can ever match (unknown type selector somewhere).
	pub(super) fn never_matches(&self) -> bool {
		self.parts.iter().any(|(_, c)| c.never)
	}

	/// The index bucket of the subject compound.
	pub(super) fn bucket(&self) -> BucketKey {
		let Some((_, subject)) = self.parts.last() else {
			return BucketKey::Universal;
		};
		if let Some(id) = &subject.id {
			BucketKey::Id(id.clone())
		} else if let Some(&class) = subject.classes.first() {
			BucketKey::Class(class)
		} else if let Some(tag) = subject.tag {
			BucketKey::Tag(tag)
		} else if let Some((name, _)) = subject.attrs.first() {
			BucketKey::Attr(*name)
		} else {
			BucketKey::Universal
		}
	}

	/// Whether the selector uses `:first-child` / `:last-child` /
	/// `:only-child` anywhere (tracked through the first/last element child).
	pub(super) fn uses_position(&self) -> bool {
		self
			.parts
			.iter()
			.any(|(_, c)| c.uses(&CompiledPseudo::is_edge))
	}

	/// Whether the selector uses an index-based structural pseudo-class
	/// (`:nth-*`, `:*-of-type`): any sibling change can affect it.
	pub(super) fn uses_siblings(&self) -> bool {
		self
			.parts
			.iter()
			.any(|(_, c)| c.uses(&CompiledPseudo::is_indexed))
	}

	/// Whether element `node` matches. `bloom`, when given, must hold every
	/// ancestor of `node`.
	pub(super) fn matches(&self, doc: &Document, node: NodeId, bloom: Option<&Bloom>) -> bool {
		if let Some(bloom) = bloom
			&& self.ancestor_hashes.iter().any(|&h| !bloom.may_contain(h))
		{
			return false;
		}
		let cx = MatchCx { doc, id_atom: Atom::new("id") };
		match self.parts.len() {
			0 => false,
			n => cx.matches_at(&self.parts, n - 1, node),
		}
	}
}

impl CompiledCompound {
	/// Interns a compound's names.
	fn new(compound: &Compound) -> Self {
		let (tag, never) = match &compound.tag {
			Some(name) => tag_named(name).map_or((None, true), |t| (Some(t), false)),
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
				.map(|a| (Atom::new(&a.name), a.clone()))
				.collect(),
			pseudo: compound.pseudo.iter().map(CompiledPseudo::new).collect(),
		}
	}

	/// Adds every attribute name this compound (or a nested compound) tests to
	/// [`AncestorDeps::selector_attrs`].
	fn record_attrs(&self, deps: &mut AncestorDeps) {
		deps
			.selector_attrs
			.extend(self.attrs.iter().map(|(name, _)| *name));
		if self.id.is_some() {
			deps.selector_attrs.insert(Atom::new("id"));
		}
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::Not(list) | CompiledPseudo::NthChild { of: Some(list), .. } => {
					list.iter().for_each(|c| c.record_attrs(deps));
				},
				_ => {},
			}
		}
	}

	/// Adds the features this (ancestor) compound tests to `deps`.
	fn record_deps(&self, deps: &mut AncestorDeps) {
		deps.classes.extend(self.classes.iter().copied());
		deps.attrs.extend(self.attrs.iter().map(|(name, _)| *name));
		if self.id.is_some() {
			deps.attrs.insert(Atom::new("id"));
		}
		for pseudo in &self.pseudo {
			match pseudo {
				CompiledPseudo::State(state) => deps.states.set(*state, true),
				CompiledPseudo::FirstChild
				| CompiledPseudo::LastChild
				| CompiledPseudo::OnlyChild
				| CompiledPseudo::NthChild { .. }
				| CompiledPseudo::NthOfType { .. } => deps.position = true,
				CompiledPseudo::Root => {},
				CompiledPseudo::Not(list) => list.iter().for_each(|c| c.record_deps(deps)),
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

	/// Whether any pseudo-class (inside `:not()` too) satisfies `f`.
	fn uses(&self, f: &dyn Fn(&CompiledPseudo) -> bool) -> bool {
		self.pseudo.iter().any(|p| match p {
			CompiledPseudo::Not(list) => list.iter().any(|c| c.uses(f)),
			other => f(other),
		})
	}
}

impl CompiledPseudo {
	/// Compiles one pseudo-class.
	fn new(pseudo: &PseudoClass) -> Self {
		match pseudo {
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
			PseudoClass::Not(list) => Self::Not(list.iter().map(CompiledCompound::new).collect()),
		}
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
	doc:     &'a Document,
	/// The `id` attribute name.
	id_atom: Atom,
}

impl MatchCx<'_> {
	/// Whether `parts[..=i]` match with `parts[i]` on `node`.
	fn matches_at(&self, parts: &[(Combinator, CompiledCompound)], i: usize, node: NodeId) -> bool {
		if !self.compound_matches(&parts[i].1, node) {
			return false;
		}
		if i == 0 {
			return true;
		}
		let mut at = self.doc.nodes[node].parent;
		match parts[i].0 {
			Combinator::Child => at.is_some_and(|p| self.matches_at(parts, i - 1, p)),
			Combinator::Descendant => {
				while let Some(p) = at {
					if self.matches_at(parts, i - 1, p) {
						return true;
					}
					at = self.doc.nodes[p].parent;
				}
				false
			},
		}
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

	/// Whether one compound matches element `id`.
	fn compound_matches(&self, compound: &CompiledCompound, id: NodeId) -> bool {
		let node = &self.doc.nodes[id];
		let Some(tag) = node.tag() else { return false };
		if compound.never || compound.tag.is_some_and(|t| t != tag) {
			return false;
		}
		if let Some(want) = &compound.id {
			let actual = node.attr(self.id_atom).and_then(AttrValue::text);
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
			CompiledPseudo::State(state) => node.state.contains(*state),
			CompiledPseudo::FirstChild => is_first_child(self.doc, id),
			CompiledPseudo::LastChild => is_last_child(self.doc, id),
			CompiledPseudo::OnlyChild => is_first_child(self.doc, id) && is_last_child(self.doc, id),
			CompiledPseudo::NthChild { nth, last, of } => {
				let counts = |s: NodeId| match of {
					Some(list) => list.iter().any(|c| self.compound_matches(c, s)),
					None => true,
				};
				counts(id) && nth.matches(self.index(id, *last, counts))
			},
			CompiledPseudo::NthOfType { nth, last } => {
				let same = |s: NodeId| self.doc.nodes[s].tag() == Some(tag);
				nth.matches(self.index(id, *last, same))
			},
			CompiledPseudo::Root => id == self.doc.root(),
			CompiledPseudo::Not(list) => !list.iter().any(|c| self.compound_matches(c, id)),
		})
	}
}

/// Whether `node` counts as an element sibling (generated and text nodes do
/// not).
const fn is_element_sibling(node: &Node) -> bool {
	node.pseudo.is_none() && !node.is_text()
}

/// The first and last element children of `parent` (ignoring generated
/// nodes).
pub(super) fn element_bounds(doc: &Document, parent: NodeId) -> (Option<NodeId>, Option<NodeId>) {
	let children = &doc.nodes[parent].children;
	let pick = |c: &&NodeId| is_element_sibling(&doc.nodes[**c]);
	(children.iter().find(pick).copied(), children.iter().rev().find(pick).copied())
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
fn element_features(node: &Node, id_atom: Atom, mut f: impl FnMut(u32)) {
	if let Some(tag) = node.tag() {
		f(feature_hash(0, tag));
	}
	for (name, value) in &node.attrs {
		if *value == AttrValue::Bool(false) {
			continue;
		}
		if *name == id_atom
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
		element_features(node, Atom::new("id"), |h| {
			for s in Self::slots(h) {
				counts[s] = counts[s].saturating_add(1);
			}
		});
	}

	/// Removes an element's features (leaving its subtree). Must mirror a
	/// [`Bloom::push`] of the same, unchanged node.
	pub(super) fn pop(&mut self, node: &Node) {
		let counts = &mut self.counts;
		element_features(node, Atom::new("id"), |h| {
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
		let Ok(list) = css::parse_selectors(selectors) else {
			return false;
		};
		let compiled = compile_list(&list);
		self.nodes[node].tag().is_some() && compiled.iter().any(|s| s.matches(self, node, None))
	}

	/// Every element matching the selector list, in document order (DOM
	/// `querySelectorAll` on the document). Pseudo-element boxes never match.
	///
	/// # Errors
	/// The selector list does not parse.
	pub fn query_all(&self, selectors: &str) -> Result<Vec<NodeId>, css::ParseError> {
		let compiled = compile_list(&css::parse_selectors(selectors)?);
		let mut found = Vec::new();
		let mut stack = vec![self.root()];
		while let Some(node) = stack.pop() {
			let n = &self.nodes[node];
			if n.tag().is_none() || n.pseudo.is_some() {
				continue;
			}
			if compiled.iter().any(|s| s.matches(self, node, None)) {
				found.push(node);
			}
			stack.extend(n.children.iter().rev().copied());
		}
		Ok(found)
	}

	/// The nearest inclusive ancestor element of `node` matching the selector
	/// list (DOM `Element.closest`).
	pub fn closest(&self, node: NodeId, selectors: &str) -> Option<NodeId> {
		let list = css::parse_selectors(selectors).ok()?;
		let compiled = compile_list(&list);
		std::iter::successors(Some(node), |&n| self.nodes[n].parent).find(|&n| {
			self.nodes[n].tag().is_some() && compiled.iter().any(|s| s.matches(self, n, None))
		})
	}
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
