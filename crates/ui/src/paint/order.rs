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
//! geometry computation in the order it ran, so [`Plan::rescroll`] can redo
//! them for new scroll offsets without re-deciding the order: scrolling
//! moves boxes, sticky boxes and clips, never what paints in what order.

use glam::Mat4;
use slotmap::SecondaryMap;

use super::{
	convert,
	geometry::{self, BoxGeom},
};
use crate::{
	ComputedStyle, Document, NodeId,
	css::{Keyword, Property, Value},
	gfx, layout,
};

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
/// it from that scrolling leaves alone.
#[derive(Clone, Copy, Debug)]
struct Transform {
	/// The context's outer geometry.
	outer: u32,
	/// The element's own transform ([`geometry::transform`]).
	local: Mat4,
	/// The layout parent's perspective in its own border-box space, with the
	/// parent's geometry.
	persp: Option<(u32, Mat4)>,
}

/// One geometry computation of [`Plan::build`]. Kept in the order it ran
/// (every input before its users), so [`Plan::rescroll`] can redo them all.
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

/// Geometry index by node. The map allocates on its first insert, so an
/// empty [`Plan`] (what `mem::take` leaves behind while a reused one is out)
/// costs nothing.
#[derive(Default)]
struct NodeGeos(Option<SecondaryMap<NodeId, u32>>);

impl NodeGeos {
	/// The geometry recorded for `node`.
	fn get(&self, node: NodeId) -> Option<u32> {
		self.0.as_ref()?.get(node).copied()
	}

	/// Records `geo` for `node`.
	fn insert(&mut self, node: NodeId, geo: u32) {
		self
			.0
			.get_or_insert_with(SecondaryMap::new)
			.insert(node, geo);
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
	/// How the arenas were computed, in order ([`Plan::rescroll`]).
	steps:             Vec<Step>,
	/// Inputs of [`Step::Transform`].
	transforms:        Vec<Transform>,
	/// Geometry descendants position against (content side of each box).
	by_node:           NodeGeos,
	/// Recycled lists.
	lists:             Vec<Lists>,
	/// Recycled item vectors.
	vecs:              Vec<Vec<Item>>,
	/// [`Plan::build`] runs, for tests pinning when an order is reused.
	#[cfg(test)]
	pub(crate) builds: usize,
}

/// Whether `style` establishes a stacking context.
pub fn is_stacking_context(doc: &Document, node: NodeId, style: &ComputedStyle) -> bool {
	let position = style.keyword(Property::Position);
	let z = matches!(style.get(Property::ZIndex), Value::Integer(_));
	let positioned = !matches!(position, Some(Keyword::Static) | None);
	let flex_item = z
		&& doc.parent(node).is_some_and(|p| {
			matches!(
				doc.node(p).style.computed.keyword(Property::Display),
				Some(Keyword::Flex | Keyword::InlineFlex | Keyword::Grid | Keyword::InlineGrid)
			)
		});
	(positioned && z)
		|| flex_item
		|| matches!(position, Some(Keyword::Fixed | Keyword::Sticky))
		|| convert::opacity(style) < 1.0
		|| geometry::has_transform(style)
		|| !convert::filter_list(style, Property::Filter).is_empty()
		|| !convert::filter_list(style, Property::BackdropFilter).is_empty()
		|| has_mask(style)
		|| style
			.keyword(Property::MixBlendMode)
			.is_some_and(|k| k != Keyword::Normal)
		|| style.is(Property::Isolation, Keyword::Isolate)
		|| convert::will_change(style, &[
			"transform",
			"translate",
			"rotate",
			"scale",
			"opacity",
			"filter",
		]) || !style.is(Property::ClipPath, Keyword::None)
		|| style.px_opt(Property::Perspective, 0.0).is_some()
}

/// Whether any `mask-image` layer is set.
pub fn has_mask(style: &ComputedStyle) -> bool {
	matches!(style.get(Property::MaskImage), Value::Images(list) if list.iter().any(|i| *i != crate::css::Image::None))
}

/// Whether `style` needs an offscreen layer for effects (transforms are
/// decided separately).
pub fn needs_effect_layer(style: &ComputedStyle) -> bool {
	convert::opacity(style) < 1.0
		|| convert::has_filters(style, Property::Filter)
		|| convert::has_filters(style, Property::BackdropFilter)
		|| (has_mask(style) && !super::background::is_ring_mask(style))
		|| convert::blend(style) != gfx::BlendMode::Normal
		|| convert::will_change(style, &["transform", "translate", "rotate", "scale", "opacity"])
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

/// `z-index` as an integer (`auto` is 0).
fn z_index(style: &ComputedStyle) -> i32 {
	match style.get(Property::ZIndex) {
		Value::Integer(z) => *z,
		_ => 0,
	}
}

/// Whether the box is positioned.
fn positioned(style: &ComputedStyle) -> bool {
	!matches!(style.keyword(Property::Position), Some(Keyword::Static) | None)
}

/// Whether the overlay scrollbar item is needed (scrollable overflow and
/// scrollbars not hidden).
fn wants_scrollbar(doc: &Document, node: NodeId) -> bool {
	let n = doc.node(node);
	let style = &n.style.computed;
	if n.style.hide_scrollbar || style.is(Property::ScrollbarWidth, Keyword::None) {
		return false;
	}
	let [sx, sy] = convert::overflow_scroll(style);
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
		self.spaces.push(Space::VIEWPORT);
		let root = doc.root();
		let n = doc.node(root);
		if convert::display_none(&n.style.computed) {
			return;
		}
		let geo = self.geo(Geo {
			origin: [n.layout.x, n.layout.y],
			clip:   NO_CLIP,
			space:  0,
			snap:   [0.0; 2],
		});
		self.context(doc, root, geo);
	}

	/// Brings the geometry of the order up to date with `doc`'s scroll
	/// offsets (overscroll included) by redoing the computations of the last
	/// [`Plan::build`]: the plan a rebuild would make when nothing else
	/// changed since. `false` when the order no longer holds (a transform
	/// turned into or out of a pure translation); the plan then needs a
	/// rebuild.
	pub fn rescroll(&mut self, doc: &Document) -> bool {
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
				let t = self.transforms[transform as usize];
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

	/// The clip chain for the children of `node` at geometry `geo`: its own
	/// chain plus its overflow clip.
	fn child_clip(&mut self, doc: &Document, node: NodeId, geo: u32) -> u32 {
		let g = self.geos[geo as usize];
		let axes = convert::overflow_clip(&doc.node(node).style.computed);
		if !axes[0] && !axes[1] {
			return g.clip;
		}
		let clip = self.clip(gfx::Rect::default(), gfx::Radii::ZERO, g.clip, g.space);
		self.record(doc, Step::Clip { node, clip, geo, axes: Some(axes) });
		clip
	}

	/// The geometry of box `node`, walked from the box with geometry `parent`
	/// inside clip chain `clip`: its origin from its layout parent's geometry
	/// (when placed yet; `parent`'s otherwise).
	fn place(&mut self, doc: &Document, node: NodeId, parent: u32, clip: u32) -> u32 {
		let style = &doc.node(node).style.computed;
		let placed = layout::layout_parent(doc, node).and_then(|p| Some((p, self.by_node.get(p)?)));
		let (base, scroll) = match placed {
			Some((p, g)) => (g, (!style.is(Property::Position, Keyword::Fixed)).then_some(p)),
			None => (parent, None),
		};
		let sticky = style.is(Property::Position, Keyword::Sticky);
		let space = self.geos[parent as usize].space;
		let geo = self.geo(Geo { origin: [0.0; 2], clip, space, snap: [0.0; 2] });
		self.record(doc, Step::Place { node, geo, base, parent, scroll, sticky });
		geo
	}

	/// The layer transform (local to its outer space) of context transform
	/// `t` at the current geometry.
	fn matrix(&self, t: &Transform) -> Mat4 {
		// The parent's perspective, in this box's outer space.
		let persp = t.persp.map_or(Mat4::IDENTITY, |(parent, p)| {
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
		let style = &*n.style.computed;
		let (w, h) = (n.layout.width, n.layout.height);
		let mut geo = outer;
		let mut space = None;
		if let Some(local) = geometry::transform(style, w, h) {
			let persp = layout::layout_parent(doc, node).and_then(|parent| {
				let pg = self.by_node.get(parent)?;
				let pl = &doc.node(parent).layout;
				geometry::perspective(&doc.node(parent).style.computed, pl.width, pl.height)
					.map(|p| (pg, p))
			});
			let t = Transform { outer, local, persp };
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
		let layered = space.is_some() || needs_effect_layer(style);
		if layered {
			self.items.push(Item::Push { node, geo, space });
		}
		if let Some(space) = space {
			let clip = self.geos[geo as usize].clip;
			geo = self.geo(Geo { origin: [0.0, 0.0], clip, space, snap: [0.0, 0.0] });
		}
		let g = self.geos[geo as usize];
		if let Some((rect, radii)) = clip_shape(doc, node, g, None) {
			let clip = self.clip(rect, radii, g.clip, g.space);
			self.steps.push(Step::Clip { node, clip, geo, axes: None });
			let inner = self.geo(Geo { clip, ..g });
			self.steps.push(Step::Follow { geo: inner, from: geo });
			geo = inner;
		}
		self.by_node.insert(node, geo);
		self.items.push(Item::Box { node, geo });

		let mut lists = self.lists.pop().unwrap_or_default();
		let clip = self.child_clip(doc, node, geo);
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
		if wants_scrollbar(doc, node) {
			self.items.push(Item::Scrollbar { node, geo });
		}
		if layered {
			self.items.push(Item::Pop);
		}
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

	/// Pushes an in-flow item to `target`.
	fn push(lists: &mut Lists, target: Target, item: Item) {
		match target {
			Target::Flow => lists.flow.push(item),
			Target::Positioned(i) => {
				if let Entry::Positioned { items } = &mut lists.zero[i] {
					items.push(item);
				}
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
		let style = &*n.style.computed;
		if convert::display_none(style) {
			return;
		}
		if !n.layout.has_box {
			for &c in doc.children(node) {
				self.collect(doc, c, parent, clip, lists, target);
			}
			return;
		}
		let geo = self.place(doc, node, parent, clip);
		if is_stacking_context(doc, node, style) {
			let z = z_index(style);
			let entry = Entry::Context { node, geo, z };
			match z {
				..0 => lists.neg.push(entry),
				0 => lists.zero.push(entry),
				_ => lists.pos.push(entry),
			}
			return;
		}
		self.by_node.insert(node, geo);
		let target = if positioned(style) {
			let mut items = self.vecs.pop().unwrap_or_default();
			items.clear();
			lists.zero.push(Entry::Positioned { items });
			Target::Positioned(lists.zero.len() - 1)
		} else {
			target
		};
		Self::push(lists, target, Item::Box { node, geo });
		let clip = self.child_clip(doc, node, geo);
		for &c in box_children(doc, node) {
			self.collect(doc, c, geo, clip, lists, target);
		}
		if wants_scrollbar(doc, node) {
			Self::push(lists, target, Item::Scrollbar { node, geo });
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
