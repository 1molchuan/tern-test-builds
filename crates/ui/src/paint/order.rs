//! Painting order: flattens the laid-out tree into a list of paint items in
//! CSS 2.1 Appendix E order, with per-item geometry (origin in the current
//! layer space, clip chain, coordinate space).
//!
//! Stacking contexts paint their root box, then child contexts with negative
//! `z-index`, then in-flow non-positioned descendants in tree order (each box
//! atomically: decorations, inline content, then its own in-flow children),
//! then positioned descendants with `z-index: auto` and contexts with
//! `z-index: 0` in tree order, then positive `z-index` contexts. Transforms
//! that are not pure translations open a new coordinate space; translations
//! fold into origins.
//!
//! Items point into a geometry arena. [`Plan::build`] records every
//! geometry computation in the order it ran, so [`Plan::replay`] can redo
//! them for new scroll offsets and layout without re-deciding the order:
//! scrolling, resizing and moving boxes changes where boxes, sticky boxes,
//! clips and transformed spaces are, not what paints in what order, as long
//! as no node reads differently to the order ([`Plan::holds`]).

use glam::Mat4;
use slotmap::SecondaryMap;

use super::{
	geometry::{self, BoxGeom},
	look::Look,
};
use crate::{Document, Node, NodeId, gfx, layout};

/// "No clip" sentinel for clip chains.
pub const NO_CLIP: u32 = u32::MAX;

/// One clip in a chain (rounded rect in its space, then the parent's clip).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
	/// Clip rect in `space` coordinates.
	pub rect:   gfx::Rect,
	/// Corner radii.
	pub radii:  gfx::Radii,
	/// Enclosing clip ([`NO_CLIP`] at the top).
	pub parent: u32,
	/// Coordinate space of `rect`.
	pub space:  u32,
}

/// A coordinate space (the viewport, or a transformed layer's local space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
	/// Local to viewport CSS px.
	pub to_viewport: Mat4,
	/// Local to the enclosing space: the transform of the layer that opens
	/// it (identity for the viewport).
	pub transform:   Mat4,
}

impl Space {
	/// The viewport (also what a new space holds until its transform is
	/// applied).
	const VIEWPORT: Self = Self { to_viewport: Mat4::IDENTITY, transform: Mat4::IDENTITY };
}

/// Where a box paints: border-box origin in `space`, active clip chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geo {
	/// Border-box top-left in `space` coordinates.
	pub origin: [f32; 2],
	/// Innermost clip.
	pub clip:   u32,
	/// Coordinate space.
	pub space:  u32,
	/// Snapping origin in `space` (the nearest transform node's local origin,
	/// possibly at a fractional translation): box edges and baselines round
	/// to whole CSS px from here.
	pub snap:   [f32; 2],
}

/// One paint step. Geometry is an index into [`Plan::geos`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
	/// Opens a layer for stacking context `node` (effects and/or a transform).
	Push {
		/// The context root.
		node:  NodeId,
		/// Outer geometry (clip applies to the composited layer).
		geo:   u32,
		/// The space the layer opens when its transform is more than a
		/// translation; the layer transform is that space's
		/// [`Space::transform`] and the node's box is at its local origin.
		space: Option<u32>,
	},
	/// Closes the innermost layer.
	Pop,
	/// A box: shadows, backgrounds, borders, custom painter and inline
	/// content.
	Box {
		/// The element.
		node: NodeId,
		/// Geometry.
		geo:  u32,
		/// How many items right after this one paint the box's in-flow
		/// descendants and scrollbars, all in its coordinate space (its
		/// positioned descendants and stacking contexts paint elsewhere):
		/// skipping them with it skips the box's subtree there. `0` for a
		/// stacking context's root.
		run:  u32,
	},
	/// Overlay scrollbar of a scroll container (above its content).
	Scrollbar {
		/// The scroll container.
		node: NodeId,
		/// Geometry of the container's own box.
		geo:  u32,
	},
}

/// What a stacking context's transform made of it when the order was built.
#[derive(Clone, Copy, Debug)]
enum Outcome {
	/// A pure translation, folded into the origin and snapping origin of
	/// geometry `.0`.
	Folded(u32),
	/// A transform that opens space `.0`.
	Space(u32),
}

/// A stacking context's transform: the inputs [`Plan::matrix`] computes
/// it from.
#[derive(Clone, Copy, Debug)]
struct Transform {
	/// The context root.
	node:  NodeId,
	/// The context's outer geometry.
	outer: u32,
	/// The element's own transform ([`geometry::transform`]).
	local: Mat4,
	/// The layout parent's perspective in its own border-box space, with the
	/// parent and its geometry.
	persp: Option<(NodeId, u32, Mat4)>,
}

impl Transform {
	/// Recomputes `local` and `persp` from the boxes' current sizes. `false`
	/// when either is gone (an identity transform).
	fn refresh(&mut self, doc: &Document) -> bool {
		let n = doc.node(self.node);
		let Some(local) = geometry::transform(&n.style.computed, n.layout.width, n.layout.height)
		else {
			return false;
		};
		self.local = local;
		if let Some((parent, _, p)) = &mut self.persp {
			let pn = doc.node(*parent);
			let Some(persp) =
				geometry::perspective(&pn.style.computed, pn.layout.width, pn.layout.height)
			else {
				return false;
			};
			*p = persp;
		}
		true
	}
}

/// One geometry computation or order check of [`Plan::build`]. Kept in the
/// order it ran (every input before its users), so [`Plan::replay`] can
/// redo them all.
#[derive(Clone, Copy, Debug)]
enum Step {
	/// The origin of box `node` in geometry `geo`: `base`'s origin (its
	/// layout parent's, or its walk parent's before that is placed) plus the
	/// box's layout position and sticky offset (when `sticky`), less the
	/// painted scroll offset of `scroll`. The snapping origin follows walk
	/// parent `parent`.
	Place {
		node:   NodeId,
		geo:    u32,
		base:   u32,
		parent: u32,
		scroll: Option<NodeId>,
		sticky: bool,
	},
	/// The transform `transforms[transform]` of a context, into `outcome`.
	Transform { transform: u32, outcome: Outcome },
	/// Clip `clip` of box `node` at geometry `geo`: its overflow clip along
	/// `axes`, or its `clip-path` without.
	Clip { node: NodeId, clip: u32, geo: u32, axes: Option<[bool; 2]> },
	/// Geometry `geo` takes the origin and snapping origin of `from` (the same
	/// box inside its `clip-path`).
	Follow { geo: u32, from: u32 },
	/// Transformed context `node` has no transform at its size (an identity:
	/// no layer, no space); fits while that holds.
	Untransformed { node: NodeId },
	/// Scroll container `node` shows its overlay scrollbar item (`shown`) or
	/// not; fits while [`wants_scrollbar`] agrees.
	Scrollbar { node: NodeId, shown: bool },
}

/// What the order read of one walked node's own state: while every changed
/// node reads the same, the order holds and only its geometry needs redoing
/// ([`Plan::holds`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sig {
	/// The order's part of the node's look ([`Look::order`]).
	look:           Look,
	/// Whether it generates a box.
	has_box:        bool,
	/// Its layout parent ([`layout::layout_parent`]).
	parent:         Option<NodeId>,
	/// Whether `::-webkit-scrollbar { display: none }` hides its scrollbar.
	hide_scrollbar: bool,
}

impl Sig {
	/// What the order reads of `node` (`n`, whose style looks like `look`).
	fn new(doc: &Document, node: NodeId, n: &Node, look: Look) -> Self {
		Self {
			look:           look.order(),
			has_box:        n.layout.has_box,
			parent:         layout::layout_parent(doc, node),
			hide_scrollbar: n.style.hide_scrollbar,
		}
	}

	/// What the order reads of `node` now.
	fn of(doc: &Document, node: NodeId) -> Self {
		let n = doc.node(node);
		Self::new(doc, node, n, Look::of_node(n))
	}
}

/// A deferred member of a stacking context's lists.
#[derive(Debug)]
enum Entry {
	/// A child stacking context, painted by [`Plan::context`].
	Context { node: NodeId, geo: u32, z: i32 },
	/// A positioned `z-index: auto` box with its in-flow descendants.
	Positioned { items: Vec<Item> },
}

/// Where in-flow items of the current walk go.
#[derive(Clone, Copy, Debug)]
enum Target {
	/// The context's own in-flow list.
	Flow,
	/// The items of `zero[index]` (a positioned box).
	Positioned(usize),
}

/// Lists of one stacking context.
#[derive(Debug, Default)]
struct Lists {
	neg:  Vec<Entry>,
	flow: Vec<Item>,
	zero: Vec<Entry>,
	pos:  Vec<Entry>,
}

/// Values by node. The map allocates on its first insert, so an empty
/// [`Plan`] (what `mem::take` leaves behind while a reused one is out) costs
/// nothing.
struct NodeMap<T>(Option<SecondaryMap<NodeId, T>>);

impl<T> Default for NodeMap<T> {
	fn default() -> Self {
		Self(None)
	}
}

impl<T: Copy> NodeMap<T> {
	/// The value recorded for `node`.
	fn get(&self, node: NodeId) -> Option<T> {
		self.0.as_ref()?.get(node).copied()
	}

	/// Records `value` for `node`.
	fn insert(&mut self, node: NodeId, value: T) {
		self
			.0
			.get_or_insert_with(SecondaryMap::new)
			.insert(node, value);
	}

	/// Forgets every node, keeping the capacity.
	fn clear(&mut self) {
		if let Some(map) = &mut self.0 {
			map.clear();
		}
	}
}

/// The flattened paint order with its geometry, clip and space arenas.
/// Reused across builds.
#[derive(Default)]
pub struct Plan {
	/// Paint items in order.
	pub items:         Vec<Item>,
	/// Geometry arena.
	pub geos:          Vec<Geo>,
	/// Clip arena.
	pub clips:         Vec<Clip>,
	/// Space arena (`0` is the viewport).
	pub spaces:        Vec<Space>,
	/// How the arenas were computed and which geometry-dependent decisions
	/// the order made, in order ([`Plan::replay`]).
	steps:             Vec<Step>,
	/// Inputs of [`Step::Transform`].
	transforms:        Vec<Transform>,
	/// Geometry descendants position against (content side of each box).
	by_node:           NodeMap<u32>,
	/// What the order read of each node it walked ([`Plan::holds`]).
	walked:            NodeMap<Sig>,
	/// Recycled lists.
	lists:             Vec<Lists>,
	/// Recycled item vectors.
	vecs:              Vec<Vec<Item>>,
	/// [`Plan::build`] runs, for tests pinning when an order is reused.
	#[cfg(test)]
	pub(crate) builds: usize,
}

/// Whether `node`, whose style looks like `look`, establishes a stacking
/// context: by its own style ([`Look::stacking`]), or as a flex or grid
/// item with an integer `z-index`.
pub fn is_stacking_context(doc: &Document, node: NodeId, look: &Look) -> bool {
	look.stacking
		|| (look.z_set
			&& doc
				.parent(node)
				.is_some_and(|p| Look::of_node(doc.node(p)).items_stack))
}

/// Children that may generate paint items: none for `svg`, whose content its
/// box paints ([`super::svg`]).
pub fn box_children(doc: &Document, node: NodeId) -> &[NodeId] {
	if doc.node(node).tag() == Some(crate::Tag::Svg) {
		&[]
	} else {
		doc.children(node)
	}
}

/// Whether box `n`, whose style looks like `look`, may show an overlay
/// scrollbar: it scrolls along an axis and its scrollbars are not hidden.
const fn scrollable(n: &Node, look: &Look) -> bool {
	!n.style.hide_scrollbar && !look.no_scrollbar && (look.scroll[0] || look.scroll[1])
}

/// Whether the overlay scrollbar item of scrollable box `n` is needed: it
/// overflows along an axis it scrolls.
fn wants_scrollbar(n: &Node, look: &Look) -> bool {
	let [sx, sy] = look.scroll;
	let l = &n.layout;
	let cw = l.width - l.border[1] - l.border[3];
	let ch = l.height - l.border[0] - l.border[2];
	(sy && l.scroll_height > ch + 0.5) || (sx && l.scroll_width > cw + 0.5)
}

impl Plan {
	/// Rebuilds the paint order for `doc`.
	pub fn build(&mut self, doc: &Document) {
		#[cfg(test)]
		{
			self.builds += 1;
		}
		self.items.clear();
		self.geos.clear();
		self.clips.clear();
		self.spaces.clear();
		self.steps.clear();
		self.transforms.clear();
		self.by_node.clear();
		self.walked.clear();
		self.spaces.push(Space::VIEWPORT);
		// The viewport's origin, the root's base.
		let viewport =
			self.geo(Geo { origin: [0.0; 2], clip: NO_CLIP, space: 0, snap: [0.0; 2] });
		let root = doc.root();
		let n = doc.node(root);
		let look = Look::of_node(n);
		self.walked.insert(root, Sig::new(doc, root, n, look));
		if look.none {
			return;
		}
		let geo = self.place(doc, root, &look, viewport, NO_CLIP);
		self.context(doc, root, geo);
	}

	/// Whether `self` and `other` paint alike: the same items over the same
	/// geometry, clips and spaces.
	#[cfg(test)]
	pub(crate) fn same(&self, other: &Self) -> bool {
		self.items == other.items
			&& self.geos == other.geos
			&& self.clips == other.clips
			&& self.spaces == other.spaces
	}

	/// Whether the order still holds for `doc` when every node whose own
	/// state may have changed since it was built is among `changed` and the
	/// DOM is unchanged: each changed node the order walked still reads the
	/// same ([`Sig`]). Nodes it did not walk (inside `display: none` or `svg`
	/// content) cannot change it while the walked ancestor that cut them off
	/// reads the same.
	pub fn holds(&self, doc: &Document, changed: impl IntoIterator<Item = NodeId>) -> bool {
		changed.into_iter().all(|node| {
			self
				.walked
				.get(node)
				.is_none_or(|sig| sig == Sig::of(doc, node))
		})
	}

	/// Brings the geometry of the order up to date with `doc`'s layout and
	/// scroll offsets (overscroll included) by redoing the computations of
	/// the last [`Plan::build`]: the plan a rebuild would make while the
	/// order [holds](Plan::holds). `false` when a decision the order made
	/// from geometry no longer does (a transform turned into or out of a
	/// pure translation or an identity, a scrollbar came or went); the plan
	/// then needs a rebuild.
	pub fn replay(&mut self, doc: &Document) -> bool {
		let steps = std::mem::take(&mut self.steps);
		let fits = steps.iter().all(|&step| self.run(doc, step));
		self.steps = steps;
		fits
	}

	/// Computes what `step` produces from the document and the results of the
	/// steps before it. `false` when the result no longer fits the order.
	fn run(&mut self, doc: &Document, step: Step) -> bool {
		match step {
			Step::Place { node, geo, base, parent, scroll, sticky } => {
				let l = &doc.node(node).layout;
				let base = self.geos[base as usize].origin;
				let scroll = scroll.map_or([0.0; 2], |p| doc.node(p).painted_scroll());
				let sticky = if sticky {
					geometry::sticky_offset(doc, node)
				} else {
					[0.0; 2]
				};
				let snap = self.geos[parent as usize].snap;
				let g = &mut self.geos[geo as usize];
				g.origin =
					[base[0] + l.x + sticky[0] - scroll[0], base[1] + l.y + sticky[1] - scroll[1]];
				g.snap = snap;
				true
			},
			Step::Transform { transform, outcome } => {
				let t = &mut self.transforms[transform as usize];
				if !t.refresh(doc) {
					return false;
				}
				let t = *t;
				let m = self.matrix(&t);
				self.apply(outcome, t.outer, m)
			},
			Step::Clip { node, clip, geo, axes } => {
				let Some((rect, radii)) = clip_shape(doc, node, self.geos[geo as usize], axes) else {
					return false;
				};
				let c = &mut self.clips[clip as usize];
				c.rect = rect;
				c.radii = radii;
				true
			},
			Step::Follow { geo, from } => {
				let from = self.geos[from as usize];
				let g = &mut self.geos[geo as usize];
				g.origin = from.origin;
				g.snap = from.snap;
				true
			},
			Step::Untransformed { node } => {
				let n = doc.node(node);
				geometry::transform(&n.style.computed, n.layout.width, n.layout.height).is_none()
			},
			Step::Scrollbar { node, shown } => {
				let n = doc.node(node);
				wants_scrollbar(n, &Look::of_node(n)) == shown
			},
		}
	}

	/// Records infallible `step` and runs it.
	fn record(&mut self, doc: &Document, step: Step) {
		self.steps.push(step);
		let fits = self.run(doc, step);
		debug_assert!(fits, "{step:?} fits the order it is recorded for");
	}

	/// Adds a geometry to the arena and returns its id.
	fn geo(&mut self, geo: Geo) -> u32 {
		self.geos.push(geo);
		(self.geos.len() - 1) as u32
	}

	/// Adds a clip to the arena and returns its id.
	fn clip(&mut self, rect: gfx::Rect, radii: gfx::Radii, parent: u32, space: u32) -> u32 {
		self.clips.push(Clip { rect, radii, parent, space });
		(self.clips.len() - 1) as u32
	}

	/// The clip chain for the children of `node` (looking like `look`) at
	/// geometry `geo`: its own chain plus its overflow clip.
	fn child_clip(&mut self, doc: &Document, node: NodeId, look: &Look, geo: u32) -> u32 {
		let g = self.geos[geo as usize];
		let axes = look.clip;
		if !axes[0] && !axes[1] {
			return g.clip;
		}
		let clip = self.clip(gfx::Rect::default(), gfx::Radii::ZERO, g.clip, g.space);
		self.record(doc, Step::Clip { node, clip, geo, axes: Some(axes) });
		clip
	}

	/// The geometry of box `node` (looking like `look`), walked from the box
	/// with geometry `parent` inside clip chain `clip`: its origin from its
	/// layout parent's geometry (when placed yet; `parent`'s otherwise).
	fn place(&mut self, doc: &Document, node: NodeId, look: &Look, parent: u32, clip: u32) -> u32 {
		let placed = layout::layout_parent(doc, node).and_then(|p| Some((p, self.by_node.get(p)?)));
		let (base, scroll) = match placed {
			Some((p, g)) => (g, (!look.fixed).then_some(p)),
			None => (parent, None),
		};
		let sticky = look.sticky;
		let space = self.geos[parent as usize].space;
		let geo = self.geo(Geo { origin: [0.0; 2], clip, space, snap: [0.0; 2] });
		self.record(doc, Step::Place { node, geo, base, parent, scroll, sticky });
		geo
	}

	/// The layer transform (local to its outer space) of context transform
	/// `t` at the current geometry.
	fn matrix(&self, t: &Transform) -> Mat4 {
		// The parent's perspective, in this box's outer space.
		let persp = t.persp.map_or(Mat4::IDENTITY, |(_, parent, p)| {
			let [x, y] = self.geos[parent as usize].origin;
			let to = geometry::translate(x, y);
			to * p * to.inverse()
		});
		// Blink rounds a transformed element's paint offset to whole CSS px
		// in the parent's snapping space and drops the subpixel remainder;
		// the transform itself (including a fractional translation) applies
		// unrounded, and descendants snap from the element's local origin.
		let outer = self.geos[t.outer as usize];
		let snapped = [
			geometry::snap_from(outer.origin[0], outer.snap[0]),
			geometry::snap_from(outer.origin[1], outer.snap[1]),
		];
		persp * geometry::translate(snapped[0], snapped[1]) * t.local
	}

	/// Stores layer transform `m` of the context with outer geometry `outer`
	/// into `outcome`. `false` when `m` no longer fits it.
	fn apply(&mut self, outcome: Outcome, outer: u32, m: Mat4) -> bool {
		match (outcome, geometry::as_translation(&m)) {
			(Outcome::Folded(geo), Some(t)) => {
				let g = &mut self.geos[geo as usize];
				g.origin = t;
				g.snap = t;
			},
			(Outcome::Space(space), None) => {
				let outer = self.geos[outer as usize].space;
				let to_viewport = self.spaces[outer as usize].to_viewport * m;
				self.spaces[space as usize] = Space { to_viewport, transform: m };
			},
			_ => return false,
		}
		true
	}

	/// Emits stacking context `node` whose untransformed geometry is `outer`.
	fn context(&mut self, doc: &Document, node: NodeId, outer: u32) {
		let n = doc.node(node);
		let look = Look::of_node(n);
		let style = &*n.style.computed;
		let (w, h) = (n.layout.width, n.layout.height);
		let mut geo = outer;
		let mut space = None;
		let local = if look.transform {
			let local = geometry::transform(style, w, h);
			if local.is_none() {
				self.steps.push(Step::Untransformed { node });
			}
			local
		} else {
			None
		};
		if let Some(local) = local {
			let persp = layout::layout_parent(doc, node).and_then(|parent| {
				let pg = self.by_node.get(parent)?;
				let pn = doc.node(parent);
				geometry::perspective(&pn.style.computed, pn.layout.width, pn.layout.height)
					.map(|p| (parent, pg, p))
			});
			let t = Transform { node, outer, local, persp };
			let m = self.matrix(&t);
			let outcome = if geometry::as_translation(&m).is_some() {
				geo = self.geo(self.geos[outer as usize]);
				Outcome::Folded(geo)
			} else {
				self.spaces.push(Space::VIEWPORT);
				let s = (self.spaces.len() - 1) as u32;
				space = Some(s);
				Outcome::Space(s)
			};
			self.transforms.push(t);
			let transform = (self.transforms.len() - 1) as u32;
			self.steps.push(Step::Transform { transform, outcome });
			self.apply(outcome, outer, m);
		}
		let layered = space.is_some() || look.layer;
		if layered {
			self.items.push(Item::Push { node, geo, space });
		}
		if let Some(space) = space {
			let clip = self.geos[geo as usize].clip;
			geo = self.geo(Geo { origin: [0.0, 0.0], clip, space, snap: [0.0, 0.0] });
		}
		let g = self.geos[geo as usize];
		if look.clip_inset
			&& let Some((rect, radii)) = clip_shape(doc, node, g, None)
		{
			let clip = self.clip(rect, radii, g.clip, g.space);
			self.steps.push(Step::Clip { node, clip, geo, axes: None });
			let inner = self.geo(Geo { clip, ..g });
			self.steps.push(Step::Follow { geo: inner, from: geo });
			geo = inner;
		}
		self.by_node.insert(node, geo);
		self.items.push(Item::Box { node, geo, run: 0 });

		let mut lists = self.lists.pop().unwrap_or_default();
		let clip = self.child_clip(doc, node, &look, geo);
		for &c in box_children(doc, node) {
			self.collect(doc, c, geo, clip, &mut lists, Target::Flow);
		}
		lists.neg.sort_by_key(|e| match e {
			Entry::Context { z, .. } => *z,
			Entry::Positioned { .. } => 0,
		});
		lists.pos.sort_by_key(|e| match e {
			Entry::Context { z, .. } => *z,
			Entry::Positioned { .. } => 0,
		});
		self.emit(doc, &mut lists.neg);
		self.items.append(&mut lists.flow);
		self.emit(doc, &mut lists.zero);
		self.emit(doc, &mut lists.pos);
		self.lists.push(lists);
		if self.scrollbar(node, n, &look) {
			self.items.push(Item::Scrollbar { node, geo });
		}
		if layered {
			self.items.push(Item::Pop);
		}
	}

	/// Whether box `node` (`n`, looking like `look`) shows an overlay
	/// scrollbar item, recording the decision for [`Plan::replay`] when it
	/// depends on its overflow.
	fn scrollbar(&mut self, node: NodeId, n: &Node, look: &Look) -> bool {
		if !scrollable(n, look) {
			return false;
		}
		let shown = wants_scrollbar(n, look);
		self.steps.push(Step::Scrollbar { node, shown });
		shown
	}

	/// Emits and drains deferred entries.
	fn emit(&mut self, doc: &Document, entries: &mut Vec<Entry>) {
		for entry in entries.drain(..) {
			match entry {
				Entry::Context { node, geo, .. } => self.context(doc, node, geo),
				Entry::Positioned { mut items } => {
					self.items.append(&mut items);
					self.vecs.push(items);
				},
			}
		}
	}

	/// The in-flow items of `target`.
	fn target(lists: &mut Lists, target: Target) -> &mut Vec<Item> {
		match target {
			Target::Flow => &mut lists.flow,
			Target::Positioned(i) => match &mut lists.zero[i] {
				Entry::Positioned { items } => items,
				Entry::Context { .. } => unreachable!("a positioned target names a positioned entry"),
			},
		}
	}

	/// Walks `node` (a descendant of the current stacking context) from the
	/// box with geometry `parent`, inside that box's child clip `clip`.
	fn collect(
		&mut self,
		doc: &Document,
		node: NodeId,
		parent: u32,
		clip: u32,
		lists: &mut Lists,
		target: Target,
	) {
		let n = doc.node(node);
		if n.is_text() {
			return;
		}
		let look = Look::of_node(n);
		self.walked.insert(node, Sig::new(doc, node, n, look));
		if look.none {
			return;
		}
		if !n.layout.has_box {
			for &c in doc.children(node) {
				self.collect(doc, c, parent, clip, lists, target);
			}
			return;
		}
		let geo = self.place(doc, node, &look, parent, clip);
		if is_stacking_context(doc, node, &look) {
			let z = look.z;
			let entry = Entry::Context { node, geo, z };
			match z {
				..0 => lists.neg.push(entry),
				0 => lists.zero.push(entry),
				_ => lists.pos.push(entry),
			}
			return;
		}
		self.by_node.insert(node, geo);
		let target = if look.positioned {
			let mut items = self.vecs.pop().unwrap_or_default();
			items.clear();
			lists.zero.push(Entry::Positioned { items });
			Target::Positioned(lists.zero.len() - 1)
		} else {
			target
		};
		let at = Self::target(lists, target).len();
		Self::target(lists, target).push(Item::Box { node, geo, run: 0 });
		let clip = self.child_clip(doc, node, &look, geo);
		for &c in box_children(doc, node) {
			self.collect(doc, c, geo, clip, lists, target);
		}
		let items = Self::target(lists, target);
		if self.scrollbar(node, n, &look) {
			items.push(Item::Scrollbar { node, geo });
		}
		let len = items.len();
		if let Item::Box { run, .. } = &mut items[at] {
			*run = (len - at - 1) as u32;
		}
	}
}

/// The clip of box `node` at geometry `geo`: its overflow clip along `axes`,
/// or without axes its `clip-path` (`None` when it has none).
fn clip_shape(
	doc: &Document,
	node: NodeId,
	geo: Geo,
	axes: Option<[bool; 2]>,
) -> Option<(gfx::Rect, gfx::Radii)> {
	match axes {
		Some(axes) => Some(BoxGeom::of(doc, node, geo.origin, geo.snap).overflow_clip(axes)),
		None => {
			let n = doc.node(node);
			geometry::clip_path(&n.style.computed, geo.origin, n.layout.width, n.layout.height)
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Tag;

	/// Nodes of `Box` items in paint order.
	fn boxes(plan: &Plan) -> Vec<NodeId> {
		plan
			.items
			.iter()
			.filter_map(|i| match i {
				Item::Box { node, .. } => Some(*node),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn perspective_stage_paints_atomically_between_positioned_siblings() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.cluster{position:absolute;width:400px;height:300px}
			.rails{position:absolute;inset:0;width:100%;height:100%;opacity:.5}
			.stage{position:absolute;inset:0}
			.sheet{position:absolute;left:50px;top:50px;width:100px;height:100px;transform:rotateY(10deg);\
			 background:#fff}
			.threads{position:absolute;inset:0;z-index:300}",
			0,
		);
		let body = doc.body();
		let cluster = doc.create(Tag::Div);
		doc.add_class(cluster, "cluster");
		doc.append(body, cluster);
		let rails = doc.create(Tag::Div);
		doc.add_class(rails, "rails");
		let stage = doc.create(Tag::Div);
		doc.add_class(stage, "stage");
		doc.set_style_prop(stage, "perspective", "1150px");
		let threads = doc.create(Tag::Div);
		doc.add_class(threads, "threads");
		for n in [rails, stage, threads] {
			doc.append(cluster, n);
		}
		let mut sheets = Vec::new();
		for z in [160, 100, 130] {
			let s = doc.create(Tag::Section);
			doc.add_class(s, "sheet");
			doc.set_style_prop(s, "z-index", &z.to_string());
			doc.append(stage, s);
			sheets.push(s);
		}
		doc.update(0.0);
		let mut plan = Plan::default();
		plan.build(&doc);
		let order = boxes(&plan);
		let at = |n: NodeId| order.iter().position(|&o| o == n).unwrap();
		assert!(at(rails) < at(stage), "rails before stage");
		assert!(
			at(stage) < at(sheets[1])
				&& at(sheets[1]) < at(sheets[2])
				&& at(sheets[2]) < at(sheets[0])
		);
		assert!(at(sheets[0]) < at(threads), "sheets stay inside the stage context");
	}

	#[test]
	fn isolation_paints_negative_z_children_between_background_and_content() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.shell{position:relative;width:100px;height:100px;background:#123}
			.shell.iso{isolation:isolate}
			.shell::after{content:'';position:absolute;inset:-4px;z-index:-1;background:#456}
			.content{height:20px;background:#789}",
			0,
		);
		let body = doc.body();
		let shell = doc.create(Tag::Div);
		doc.add_class(shell, "shell");
		doc.append(body, shell);
		let content = doc.create(Tag::Div);
		doc.add_class(content, "content");
		doc.append(shell, content);
		doc.update(0.0);
		let after = *doc.node(shell).children.last().unwrap();
		assert!(doc.node(after).pseudo.is_some(), "::after is generated");
		let order = |doc: &Document| {
			let mut plan = Plan::default();
			plan.build(doc);
			let order = boxes(&plan);
			let at = |n: NodeId| order.iter().position(|&o| o == n).unwrap();
			(at(shell), at(after), at(content))
		};
		// Without a stacking context the ::after escapes below the shell.
		let (shell_at, after_at, _) = order(&doc);
		assert!(after_at < shell_at);
		doc.add_class(shell, "iso");
		doc.update(1.0);
		let (shell_at, after_at, content_at) = order(&doc);
		assert!(shell_at < after_at && after_at < content_at, "{shell_at} {after_at} {content_at}");
	}
}
