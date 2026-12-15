//! Conditions that depend on the target's ancestors rather than the viewport.
use std::{
	hash::{Hash, Hasher},
	num::NonZeroU32,
	rc::Rc,
};

use smallvec::SmallVec;
use stencil_hash::HashMap;

use super::{
	Styles,
	matching::{CompiledSelector, FeatureBuckets, Filing, with_attribute_text},
};
use crate::{
	Atom, Document, Node, NodeId,
	css::{
		self, Combinator, Compound, ContainerQuery, Keyword as K, Property as P, PseudoClass,
		Selector, SizeAxis, Value,
	},
};

thread_local! { static HOST_ATTRIBUTE: Atom = Atom::new("data-component"); }
pub(super) fn host_attribute() -> Atom {
	HOST_ATTRIBUTE.with(|atom| *atom)
}

/// Identifies a registered `@scope` prelude or component host boundary for
/// O(1) bitmask pruning in [`super::sheet::RuleIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ScopeId(NonZeroU32);

impl ScopeId {
	/// The registry slot, also used to compute its (possibly folded) mask bit.
	const fn index(self) -> usize {
		(self.0.get() - 1) as usize
	}
}

/// Conservative 128-bit membership mask over [`ScopeId`]s.
///
/// The first 128 live scope IDs occupy distinct bits with zero false
/// positives; additional IDs fold modulo 128 so pruning remains sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ScopeMask([u64; 2]);

impl ScopeMask {
	pub(super) const EMPTY: Self = Self([0; 2]);

	const fn bit(id: ScopeId) -> (usize, u64) {
		let idx = id.index() & 127;
		(idx >> 6, 1u64 << (idx & 63))
	}

	pub(super) const fn insert(&mut self, id: ScopeId) {
		let (word, mask) = Self::bit(id);
		self.0[word] |= mask;
	}

	pub(super) const fn contains_id(self, id: ScopeId) -> bool {
		let (word, mask) = Self::bit(id);
		(self.0[word] & mask) != 0
	}

	pub(super) const fn contains(self, required: Self) -> bool {
		(self.0[0] & required.0[0]) == required.0[0] && (self.0[1] & required.0[1]) == required.0[1]
	}
}

/// Inclusive scope membership and the nearest component boundaries. A part
/// can itself be a host, so its exporter and that exporter's parent may be
/// the second and third hosts respectively.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ActiveScopes {
	mask:  ScopeMask,
	hosts: [Option<Host>; 3],
}

#[derive(Clone, Copy, Debug)]
struct Host {
	node:  NodeId,
	hops:  u32,
	/// The exact registry ID, absent for an unregistered host.
	scope: Option<ScopeId>,
}

impl ActiveScopes {
	/// Whether the subject could be inside every required scope.
	pub(super) const fn contains(&self, required: ScopeMask) -> bool {
		self.mask.contains(required)
	}

	fn host(&self, component: ScopeId, through_part: bool) -> Option<Host> {
		let nearest = self.hosts[0]?;
		let skip = usize::from(through_part && nearest.hops == 0);
		let host = self.hosts[skip]?;
		if host.scope == Some(component) {
			return Some(host);
		}
		// Nested hosts participate in the parent's layout. Below them only
		// an exposed part is visible, and only across one boundary.
		if host.hops != 0 && !through_part {
			return None;
		}
		self.hosts[skip + 1].filter(|host| host.scope == Some(component))
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ScopeKey {
	Component(&'static str),
	Roots(Rc<[Selector]>),
}

#[derive(Debug)]
struct ScopeEntry {
	key:      ScopeKey,
	refcount: u32,
	roots:    Rc<[CompiledSelector]>,
}

/// Files a scope once, even if multiple root selectors use the same bucket.
fn push_scope(list: &mut SmallVec<[ScopeId; 2]>, id: ScopeId) {
	if !list.contains(&id) {
		list.push(id);
	}
}

/// Registry of active `@scope` preludes and component hosts in a document.
#[derive(Debug, Default)]
pub(super) struct ScopeRegistry {
	entries:      Vec<Option<ScopeEntry>>,
	free:         Vec<ScopeId>,
	by_key:       HashMap<ScopeKey, ScopeId>,
	by_component: HashMap<&'static str, ScopeId>,
	buckets:      FeatureBuckets<SmallVec<[ScopeId; 2]>>,
	universal:    SmallVec<[ScopeId; 2]>,
	active_count: usize,
}

impl ScopeRegistry {
	pub(super) const fn is_empty(&self) -> bool {
		self.active_count == 0
	}

	fn alloc(&mut self, key: ScopeKey, roots: Rc<[CompiledSelector]>) -> ScopeId {
		let id = if let Some(id) = self.free.pop() {
			self.entries[id.index()] = Some(ScopeEntry { key: key.clone(), refcount: 1, roots });
			id
		} else {
			let id = u32::try_from(self.entries.len() + 1)
				.ok()
				.and_then(NonZeroU32::new)
				.expect("fewer than 2^32 scopes");
			self
				.entries
				.push(Some(ScopeEntry { key: key.clone(), refcount: 1, roots }));
			ScopeId(id)
		};
		self.by_key.insert(key, id);
		self.active_count += 1;
		id
	}

	fn retain(&mut self, id: ScopeId) {
		self.entries[id.index()]
			.as_mut()
			.expect("live scope entry")
			.refcount += 1;
	}

	fn acquire_component(&mut self, component: &'static str) -> ScopeId {
		let key = ScopeKey::Component(component);
		if let Some(&id) = self.by_component.get(component) {
			self.retain(id);
			return id;
		}
		let id = self.alloc(key, Rc::from([]));
		self.by_component.insert(component, id);
		id
	}

	fn acquire_roots(
		&mut self,
		source: Rc<[Selector]>,
		compiled: &Rc<[CompiledSelector]>,
	) -> ScopeId {
		let key = ScopeKey::Roots(source);
		if let Some(&id) = self.by_key.get(&key) {
			self.retain(id);
			return id;
		}
		let id = self.alloc(key, Rc::clone(compiled));
		for sel in compiled.iter() {
			if sel.never_matches() {
				continue;
			}
			match sel.filing().0 {
				Filing::Subject(keys) => {
					for k in keys {
						push_scope(self.buckets.bucket(k), id);
					}
				},
				Filing::Parent(_) | Filing::Universal => push_scope(&mut self.universal, id),
			}
		}
		id
	}

	pub(super) fn release(&mut self, ids: &[ScopeId]) {
		for &id in ids {
			let Some(entry) = self.entries[id.index()].as_mut() else {
				continue;
			};
			entry.refcount -= 1;
			if entry.refcount == 0 {
				let entry = self.entries[id.index()].take().expect("checked above");
				self.by_key.remove(&entry.key);
				match entry.key {
					ScopeKey::Component(name) => {
						self.by_component.remove(name);
					},
					ScopeKey::Roots(_) => {
						self.buckets.retain(|bucket| {
							bucket.retain(|x| *x != id);
							!bucket.is_empty()
						});
						self.universal.retain(|x| *x != id);
					},
				}
				self.free.push(id);
				self.active_count -= 1;
			}
		}
	}

	/// Advance the parent's scope state to `node`. Unregistered component
	/// hosts still hide their descendants from the enclosing sheet.
	pub(super) fn extend(&self, doc: &Document, node: NodeId, n: &Node, active: &mut ActiveScopes) {
		if !self.by_component.is_empty() {
			for host in active.hosts.iter_mut().flatten() {
				host.hops += 1;
			}
			if !n.attrs.is_empty() {
				with_attribute_text(n.attr(host_attribute()), |name| {
					let Some(name) = name else { return };
					let scope = self.by_component.get(name).copied();
					active.hosts.rotate_right(1);
					active.hosts[0] = Some(Host { node, hops: 0, scope });
					if let Some(id) = scope {
						active.mask.insert(id);
					}
				});
			}
			if self.active_count == self.by_component.len() {
				return;
			}
		}
		let mut mark = |ids: &[ScopeId]| {
			for &id in ids {
				// Even a folded bit already present cannot change the mask.
				if active.mask.contains_id(id) {
					continue;
				}
				if let Some(entry) = &self.entries[id.index()]
					&& entry
						.roots
						.iter()
						.any(|s| s.matches_candidate(doc, node, false))
				{
					active.mask.insert(id);
				}
			}
		};
		self.buckets.any(n, node == doc.root(), |ids| {
			mark(ids);
			false
		});
		mark(&self.universal);
	}
}

/// Per-epoch memoized ancestor scope masks so sibling and subtree checks run
/// in O(1) without re-walking ancestors on every rule match.
#[derive(Debug, Default)]
pub(super) struct ScopeCache {
	epoch: Option<u64>,
	last:  Option<(NodeId, ActiveScopes)>,
	nodes: HashMap<NodeId, ActiveScopes>,
}

impl ScopeCache {
	/// Forgets all memoized masks and hosts after a registry change.
	pub(super) fn clear_all(&mut self) {
		self.epoch = None;
		self.last = None;
		self.nodes.clear();
	}

	/// Computes inclusive scope state, using the parent's cached state when possible.
	pub(super) fn active(
		&mut self,
		registry: &ScopeRegistry,
		doc: &Document,
		node: NodeId,
	) -> ActiveScopes {
		// Probes outside a walk must see pending mutations. Don't read or
		// publish any ancestor state until the next walk starts.
		let cache = !doc.styles.dirty;
		let epoch = doc.styles.has_epoch;
		if cache && self.epoch != Some(epoch) {
			self.clear_all();
			self.epoch = Some(epoch);
		}
		let n = &doc.nodes[node];
		let mut active = if let Some(parent) = n.parent {
			if cache && let Some(scopes) = self.cached(parent) {
				scopes
			} else {
				self.uncached_parent(registry, doc, parent, cache)
			}
		} else {
			ActiveScopes::default()
		};
		registry.extend(doc, node, n, &mut active);
		if cache && !n.children.is_empty() {
			self.nodes.insert(node, active);
			self.last = Some((node, active));
		}
		active
	}

	/// The last parent is usually reused across siblings.
	#[inline]
	fn cached(&mut self, node: NodeId) -> Option<ActiveScopes> {
		if let Some((cached, active)) = &self.last
			&& *cached == node
		{
			return Some(*active);
		}
		let active = *self.nodes.get(&node)?;
		self.last = Some((node, active));
		Some(active)
	}

	/// Fills missing ancestors from the nearest cached ancestor or the root.
	#[inline(never)]
	fn uncached_parent(
		&mut self,
		registry: &ScopeRegistry,
		doc: &Document,
		parent: NodeId,
		cache: bool,
	) -> ActiveScopes {
		let mut chain: SmallVec<[(NodeId, &Node); 16]> = SmallVec::new();
		let n = &doc.nodes[parent];
		chain.push((parent, n));
		let mut cursor = n.parent;
		let mut active = loop {
			let Some(id) = cursor else {
				break ActiveScopes::default();
			};
			if cache && let Some(&scopes) = self.nodes.get(&id) {
				break scopes;
			}
			let n = &doc.nodes[id];
			chain.push((id, n));
			cursor = n.parent;
		};
		for &(id, n) in chain.iter().rev() {
			registry.extend(doc, id, n, &mut active);
			if cache {
				self.nodes.insert(id, active);
			}
		}
		if cache {
			self.last = Some((parent, active));
		}
		active
	}
}

/// Ancestor combinators may cross a scope root. In component sheets, however,
/// `:has()` cannot see private children and sibling links stop at the host.
fn needs_context(selector: &Selector, component: bool) -> bool {
	fn compound(c: &Compound, component: bool) -> bool {
		c.pseudo.iter().any(|p| match p {
			PseudoClass::Scope | PseudoClass::Host => true,
			PseudoClass::Has(_) if component => true,
			PseudoClass::Not(list)
			| PseudoClass::Is(list)
			| PseudoClass::Where(list)
			| PseudoClass::Has(list) => list.iter().any(|s| needs_context(s, component)),
			PseudoClass::NthChild(_, Some(of)) | PseudoClass::NthLastChild(_, Some(of)) => {
				of.iter().any(|c| compound(c, component))
			},
			_ => false,
		})
	}
	selector.parts.iter().any(|(link, c)| {
		*link == Combinator::Part || (component && link.is_sibling()) || compound(c, component)
	})
}

#[derive(Debug)]
enum Condition {
	Scope { roots: Rc<[CompiledSelector]>, limits: Box<[CompiledSelector]> },
	Container(Rc<ContainerQuery>),
}

/// Both flags are unions over individual compounds and their incoming
/// links, so joining a boundary to a subject adds no further tests.
fn compile_selector(styles: &mut Styles, source: &Selector) -> CompiledSelector {
	let selector = CompiledSelector::new(source, &mut styles.deps);
	styles.uses_position = styles.uses_position || selector.uses_position();
	styles.uses_siblings = styles.uses_siblings || selector.uses_siblings();
	selector
}

fn host_boundary(styles: &mut Styles) -> CompiledSelector {
	let selector = Selector {
		parts:          vec![(Combinator::Descendant, Compound {
			attrs: vec![css::AttrSelector {
				name:             "data-component".into(),
				op:               css::AttrOp::Exists,
				value:            String::new(),
				case_insensitive: false,
			}],
			..Default::default()
		})],
		specificity:    0,
		pseudo_element: None,
	};
	CompiledSelector::new(&selector, &mut styles.deps)
}

fn boundary(styles: &mut Styles, root: &CompiledSelector, subjects: &[CompiledSelector]) {
	for subject in subjects {
		root.record_boundary(subject, &mut styles.deps);
	}
}

/// A sheet's rules share the complete condition chain, not just its root
/// mask: limits, nested scope order and container queries all affect matching.
#[derive(Debug)]
pub(super) struct Conditions {
	component: Option<ScopeId>,
	chain:     Box<[Condition]>,
	/// Necessary (but not sufficient) ancestor features.
	pub mask:  ScopeMask,
	/// One registry reference per rule using this chain.
	pub ids:   SmallVec<[ScopeId; 2]>,
}

type Group = (Vec<css::RuleCondition>, Rc<Conditions>);

/// Temporary interner for one sheet, whose rules all have the same binding.
#[derive(Default)]
pub(super) struct Groups {
	by_hash: HashMap<u64, SmallVec<[Group; 1]>>,
	host:    Option<CompiledSelector>,
}

impl Groups {
	/// Compile each chain once, but file its boundary dependencies for
	/// every rule, including those reusing an interned chain.
	pub(super) fn compile(
		&mut self,
		styles: &mut Styles,
		conditions: Vec<css::RuleCondition>,
		component: Option<&'static str>,
		source: &[Selector],
	) -> (Box<[CompiledSelector]>, Option<Rc<Conditions>>) {
		let subjects: Box<[_]> = source.iter().map(|s| compile_selector(styles, s)).collect();
		// Even a document rule without conditions can cross a host via ::part.
		if component.is_some()
			|| source
				.iter()
				.any(|s| s.parts.iter().any(|(link, _)| *link == Combinator::Part))
		{
			let host = self.host.get_or_insert_with(|| host_boundary(styles));
			boundary(styles, host, &subjects);
		}
		let group = self.intern(styles, conditions, component);
		if let Some(group) = &group {
			for condition in &group.chain {
				if let Condition::Scope { roots, limits } = condition {
					for root in roots.iter().chain(limits) {
						boundary(styles, root, &subjects);
					}
				}
			}
		}
		(subjects, group)
	}

	fn intern(
		&mut self,
		styles: &mut Styles,
		conditions: Vec<css::RuleCondition>,
		component: Option<&'static str>,
	) -> Option<Rc<Conditions>> {
		if component.is_none() && conditions.is_empty() {
			return None;
		}
		// Container bounds contain floats. Bucket by name and check the full
		// queries for equality, just as the container watches do.
		let mut hash = stencil_hash::hasher();
		for condition in &conditions {
			match condition {
				css::RuleCondition::Scope { roots, limits } => (roots, limits).hash(&mut hash),
				css::RuleCondition::Container(query) => query.name.hash(&mut hash),
			}
		}
		let bucket = self.by_hash.entry(hash.finish()).or_default();
		if let Some((_, group)) = bucket.iter().find(|(source, _)| *source == conditions) {
			for &id in &group.ids {
				styles.index.scopes.retain(id);
			}
			return Some(Rc::clone(group));
		}
		let group = Rc::new(Conditions::compile(styles, &conditions, component));
		bucket.push((conditions, Rc::clone(&group)));
		Some(group)
	}
}

impl Conditions {
	fn compile(
		styles: &mut Styles,
		conditions: &[css::RuleCondition],
		component: Option<&'static str>,
	) -> Self {
		let mut mask = ScopeMask::EMPTY;
		let mut ids = SmallVec::new();
		let component = component.map(|name| {
			let id = styles.index.scopes.acquire_component(name);
			mask.insert(id);
			ids.push(id);
			id
		});
		let chain = conditions
			.iter()
			.map(|condition| match condition {
				css::RuleCondition::Container(q) => {
					styles.uses_containers = true;
					Condition::Container(Rc::new(q.clone()))
				},
				css::RuleCondition::Scope { roots, limits } => {
					let mut compile = |s: &Selector| compile_selector(styles, s);
					let compiled: Rc<[CompiledSelector]> = roots.iter().map(&mut compile).collect();
					let limits = limits.iter().map(compile).collect();
					// The registry matches roots without a host or enclosing scope.
					// A negative contextual test could otherwise prune a valid rule.
					if !roots.is_empty() && !roots.iter().any(|s| needs_context(s, component.is_some()))
					{
						let id = styles
							.index
							.scopes
							.acquire_roots(roots.as_slice().into(), &compiled);
						mask.insert(id);
						ids.push(id);
					}
					Condition::Scope { roots: compiled, limits }
				},
			})
			.collect();
		Self { component, chain, mask, ids }
	}

	/// Whether the subject test needs the resolved scope or host.
	pub(super) fn contextual(&self, selector: &Selector) -> bool {
		needs_context(selector, self.component.is_some())
	}

	/// The implicit component scope uses already-computed host distances.
	fn initial_context<'a>(
		&self,
		through_part: bool,
		active: impl FnOnce() -> &'a ActiveScopes,
	) -> Option<Context> {
		if let Some(component) = self.component {
			let host = active().host(component, through_part)?;
			Some(Context { root: Some(host.node), host: Some(host.node), hops: host.hops })
		} else {
			Some(Context { root: None, host: None, hops: u32::MAX })
		}
	}

	/// Evaluate explicit conditions for a new candidate group.
	fn resolve(&self, doc: &Document, node: NodeId, mut ctx: Context) -> Option<Context> {
		// An explicit outer @scope can test the window or any intervening
		// ancestor, while the component still bounds the subjects it can style.
		// Nested @scopes must stay inside the preceding CSS scope.
		let host_hops = ctx.hops;
		let mut outer = doc.root();
		for condition in &self.chain {
			match condition {
				Condition::Scope { roots, limits } => {
					let (root, hops) = css::scoped_ancestor(
						node,
						outer,
						|n| doc.nodes[n].parent,
						|n| {
							(roots.is_empty() && ctx.root.unwrap_or(outer) == n)
								|| roots
									.iter()
									.any(|s| s.matches_in_scope(doc, n, ctx.root, ctx.host))
						},
						(!limits.is_empty()).then_some(|n, root| {
							limits
								.iter()
								.any(|s| s.matches_in_scope(doc, n, Some(root), ctx.host))
						}),
					)?;
					outer = root;
					ctx.root = Some(root);
					ctx.hops = hops.min(host_hops);
				},
				Condition::Container(q) => {
					let container = doc
						.inclusive_ancestors(doc.nodes[node].parent?)
						.find(|&n| eligible(doc, n, q))?;
					let mut sizes = doc.styles.container_sizes.borrow_mut();
					let watches = &mut sizes.observed.entry(container).or_default().tests;
					let result = if let Some(test) = watches
						.iter()
						.find(|test| Rc::ptr_eq(&test.query, q) || *test.query == **q)
					{
						test.matched
					} else {
						let test = QueryTest::new(doc, container, q);
						let result = test.matched;
						watches.push(test);
						result
					};
					if !result {
						return None;
					}
				},
			}
		}
		Some(ctx)
	}
}

/// Scope and proximity for a matching subject.
#[derive(Clone, Copy)]
pub(super) struct Context {
	/// The innermost scope root, defaulting to the component host.
	pub root: Option<NodeId>,
	/// The component sheet's binding for `:host`.
	pub host: Option<NodeId>,
	/// Distance to the closest applicable root.
	pub hops: u32,
}

/// Positive and negative resolutions of explicit chains for one subject.
/// The rules keep the chains alive across all candidate buckets.
#[derive(Default)]
pub(super) struct Contexts {
	resolved: SmallVec<[(*const Conditions, bool, Option<Context>); 4]>,
}

impl Contexts {
	/// Resolve each condition chain once per distinct way of crossing a host.
	pub(super) fn get<'a>(
		&mut self,
		doc: &Document,
		node: NodeId,
		conditions: &Conditions,
		through_part: bool,
		active: impl FnOnce() -> &'a ActiveScopes,
	) -> Option<Context> {
		let through_part = conditions.component.is_some() && through_part;
		// Component-only rules share the host distances already in `ActiveScopes`.
		if conditions.chain.is_empty() {
			return conditions.initial_context(through_part, active);
		}
		let key = std::ptr::from_ref(conditions);
		if let Some((_, _, result)) = self
			.resolved
			.iter()
			.find(|&&(group, part, _)| group == key && part == through_part)
		{
			return *result;
		}
		let result = conditions
			.initial_context(through_part, active)
			.and_then(|ctx| conditions.resolve(doc, node, ctx));
		self.resolved.push((key, through_part, result));
		result
	}
}

fn inline(axis: SizeAxis, vertical: bool) -> bool {
	match axis {
		SizeAxis::Inline => true,
		SizeAxis::Block => false,
		SizeAxis::Width => !vertical,
		SizeAxis::Height => vertical,
	}
}

fn eligible(doc: &Document, id: NodeId, q: &ContainerQuery) -> bool {
	let s = &doc.nodes[id].style.computed;
	if !matches!(s.keyword(P::ContainerType), Some(K::Size | K::InlineSize))
		|| matches!(
			s.keyword(P::Display),
			Some(K::None | K::Contents | K::Inline | K::TableRow | K::TableCell)
		)
		|| q.name.as_ref().is_some_and(
			|name| !matches!(s.get(P::ContainerName), Value::Idents(names) if names.contains(name)),
		) {
		return false;
	}
	s.is(P::ContainerType, K::Size)
		|| q
			.bounds
			.iter()
			.all(|&(axis, ..)| inline(axis, super::text_writing_mode(s).is_vertical()))
}

/// Cache substituted bounds once per container. Geometry changes need only
/// compare numbers, even while dragging across a variable-sized breakpoint.
#[derive(Debug)]
struct QueryTest {
	query:   Rc<ContainerQuery>,
	matched: bool,
	reads:   u64,
	/// Only deferred bounds, in comparison order. `None` never matches.
	lengths: SmallVec<[Option<f32>; 1]>,
}

impl QueryTest {
	fn new(doc: &Document, id: NodeId, query: &Rc<ContainerQuery>) -> Self {
		let mut test =
			Self { query: Rc::clone(query), matched: false, reads: 0, lengths: SmallVec::new() };
		test.resolve(&doc.nodes[id].style.computed);
		test.update(doc, id);
		test
	}

	fn resolve(&mut self, style: &super::ComputedStyle) {
		self.lengths.clear();
		let reads = std::cell::Cell::new(0);
		let lookup = |name: &str| {
			reads.set(reads.get() | super::vars::bit(name));
			style.var(name)
		};
		for (_, _, bound) in &self.query.bounds {
			if matches!(bound, css::SizeThreshold::Deferred(_)) {
				self.lengths.push(bound.resolve(&lookup, style.scheme()));
			}
		}
		self.reads = reads.get();
	}

	fn update(&mut self, doc: &Document, id: NodeId) -> bool {
		let matched = self.evaluate(doc, id);
		std::mem::replace(&mut self.matched, matched) != matched
	}

	fn evaluate(&self, doc: &Document, id: NodeId) -> bool {
		if !doc.layout_ready(id) {
			return false;
		}
		let size = doc.content_size(id);
		let style = &doc.nodes[id].style.computed;
		let vertical = super::text_writing_mode(style).is_vertical();
		let mut lengths = self.lengths.iter();
		self.query.bounds.iter().all(|(axis, comparison, bound)| {
			let limit = match bound {
				css::SizeThreshold::Px(px) => *px,
				css::SizeThreshold::Deferred(_) => match lengths.next() {
					Some(Some(px)) => *px,
					_ => return false,
				},
			};
			let value = if inline(*axis, vertical) != vertical {
				size.w
			} else {
				size.h
			};
			comparison.matches(value, limit * style.zoom())
		})
	}
}

/// Only containers observed by matching rule candidates, and only the
/// breakpoints those candidates tested. An ordinary layout needs no scan.
#[derive(Debug, Default)]
pub(super) struct Containers {
	observed: HashMap<NodeId, Watch>,
	changed:  Vec<NodeId>,
}
#[derive(Debug, Default)]
struct Watch {
	tests:  Vec<QueryTest>,
	queued: bool,
}

impl Containers {
	pub(super) fn clear(&mut self) {
		self.observed.clear();
		self.changed.clear();
	}

	pub(super) fn forget(&mut self, id: NodeId) {
		self.observed.remove(&id);
	}
}

impl Document {
	/// A variable-only change need not run layout. Refresh the observed
	/// bounds before the cascade descends, including previously missing vars.
	pub(super) fn container_variables_changed(
		&self,
		id: NodeId,
		vars: super::VarMask,
		scheme_changed: bool,
	) -> bool {
		let mut sizes = self.styles.container_sizes.borrow_mut();
		let Some(watch) = sizes.observed.get_mut(&id) else {
			return false;
		};
		let mut flipped = false;
		for test in &mut watch.tests {
			if vars.overlaps(test.reads) || (scheme_changed && !test.lengths.is_empty()) {
				test.resolve(&self.nodes[id].style.computed);
				flipped |= test.update(self, id);
			}
		}
		flipped
	}

	/// Published geometry or eligibility may have changed. No tree traversal
	/// and no allocation for unobserved elements.
	pub(crate) fn container_geometry_changed(&mut self, id: NodeId) {
		let containers = self.styles.container_sizes.get_mut();
		if !containers.observed.is_empty()
			&& let Some(watch) = containers.observed.get_mut(&id)
			&& !watch.queued
		{
			watch.queued = true;
			containers.changed.push(id);
		}
	}

	/// After layout, schedule a descendant re-match for observed breakpoints
	/// whose truth changed. The query never observes the subject's own size.
	pub(crate) fn invalidate_container_sizes(&mut self) -> bool {
		let queue = &mut self.styles.container_sizes.get_mut().changed;
		if queue.is_empty() {
			return false;
		}
		let mut changed = std::mem::take(queue);
		let mut dirty = false;
		while let Some(id) = changed.pop() {
			let mut flipped = false;
			{
				let mut sizes = self.styles.container_sizes.borrow_mut();
				let Some(watch) = sizes.observed.get_mut(&id) else {
					continue;
				};
				watch.queued = false;
				watch.tests.retain_mut(|test| {
					if !eligible(self, id, &test.query) {
						return false;
					}
					flipped |= test.update(self, id);
					true
				});
				if watch.tests.is_empty() {
					sizes.observed.remove(&id);
				}
			}
			if flipped {
				self.nodes[id].style.cache.rematch_below = true;
				self.mark_own_style(id);
				dirty = true;
			}
		}
		self.styles.container_sizes.get_mut().changed = changed;
		dirty
	}
}
