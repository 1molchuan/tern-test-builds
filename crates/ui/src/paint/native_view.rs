//! Native view slots as the paint order sees them
//! ([`Document::native_layers`]): where each view shows, the ancestors'
//! overflow clip, the opacity it composites with, whether it takes pointer
//! input, the holes painting above it, and whether anything else painting
//! above it covers what shows of it ([`NativeLayer::occluded`]).

use stencil_math::{Corners, Mat4, Vec3};

use super::{
	convert, geometry,
	look::Look,
	order::{Item, NO_CLIP, Plan},
	plan,
};
use crate::{
	Document, NativeHole, NativeLayer, Node, NodeId, Tag,
	css::{Keyword, Property},
	gfx,
};

/// Reusable buffers of [`layers`].
#[derive(Default)]
pub struct Scratch {
	/// Slots and holes in paint order: item index, element, whether it is a
	/// hole.
	marks:   Vec<(usize, NodeId, bool)>,
	/// What `marks` were collected from: the paint order's
	/// [`Plan::items_id`] and the document's hole count of changes; `None`
	/// before the first collection.
	marked:  Option<(u64, u64)>,
	/// The slots' elements `marks` were collected for, in slot order.
	slots:   Vec<NodeId>,
	/// Visible hole boxes with the item index they paint at.
	holes:   Vec<(usize, NativeHole)>,
	/// The holes that show ([`shows`]), whose content is no occluder.
	cutting: Vec<NodeId>,
}

impl Scratch {
	/// Brings `marks` up to date with `plan`, scanning its items only when
	/// they, the holes or the slots changed since the last scan.
	fn mark(&mut self, doc: &Document, plan: &Plan) {
		let views = &doc.native_views;
		let key = (plan.items_id, views.holed);
		if self.marked == Some(key)
			&& self
				.slots
				.iter()
				.copied()
				.eq(views.slots.iter().map(|s| s.node))
		{
			return;
		}
		self.marked = Some(key);
		self.slots.clear();
		self.slots.extend(views.slots.iter().map(|s| s.node));
		self.marks.clear();
		for (at, item) in plan.items.iter().enumerate() {
			let Item::Box { node, .. } = *item else {
				continue;
			};
			if self.slots.contains(&node) {
				self.marks.push((at, node, false));
			} else if views.holes.contains(&node) {
				self.marks.push((at, node, true));
			}
		}
	}
}

/// Fills `layers` (every slot: the ones whose element is not in the paint
/// order first in slot order, then the rest in paint order, back to front)
/// and `holes` (their [`NativeLayer::holes`]).
pub fn layers(doc: &mut Document, layers: &mut Vec<NativeLayer>, holes: &mut Vec<NativeHole>) {
	layers.clear();
	holes.clear();
	if doc.native_views.slots.is_empty() {
		return;
	}
	doc.flush();
	let mut scratch = std::mem::take(&mut doc.paint.native_views);
	fill(doc, &mut scratch, layers, holes);
	doc.paint.native_views = scratch;
}

/// [`layers`] over the document's paint order.
fn fill(
	doc: &Document,
	scratch: &mut Scratch,
	layers: &mut Vec<NativeLayer>,
	holes: &mut Vec<NativeHole>,
) {
	let plan = &*plan(doc);
	scratch.mark(doc, plan);
	let Scratch { marks, holes: boxes, cutting, .. } = scratch;
	boxes.clear();
	cutting.clear();
	for &(at, node, is_hole) in &*marks {
		if !is_hole || !shows(doc, node) {
			continue;
		}
		cutting.push(node);
		if let Some((full, _)) = shown(doc, plan, at)
			&& let Some(rect) = visible(full, clip(plan, at))
		{
			let radius = radius(doc, node) * scale(plan, at);
			boxes.push((at, NativeHole { rect, radius }));
		}
	}
	for slot in &doc.native_views.slots {
		if !marks
			.iter()
			.any(|&(_, node, hole)| !hole && node == slot.node)
		{
			layers.push(hidden(slot.node));
		}
	}
	for &(at, node, is_hole) in &*marks {
		if is_hole {
			continue;
		}
		let style = &doc.node(node).style.computed;
		let showing = doc.is_attached(node) && !convert::hidden(style);
		let Some((rect, cut)) = shown(doc, plan, at)
			.filter(|_| showing)
			.and_then(|(rect, _)| {
				let cut = clip(plan, at);
				visible(rect, cut).map(|seen| (rect, (seen != rect).then_some(seen)))
			})
		else {
			layers.push(hidden(node));
			continue;
		};
		let interactive = !convert::no_pointer(style);
		let start = holes.len();
		let seen = cut.unwrap_or(rect);
		holes.extend(
			boxes
				.iter()
				.filter(|(after, hole)| *after > at && overlaps(&seen, &hole.rect))
				.map(|(_, hole)| *hole),
		);
		let start_cover = holes.len();
		occluders(doc, plan, at, node, &seen, cutting, holes);
		let n = doc.node(node);
		let (transform, zoom) = transform(plan, at);
		layers.push(NativeLayer {
			node,
			rect: Some(rect),
			size: gfx::Size::new(n.layout.width, n.layout.height),
			transform,
			zoom,
			moving: moving(doc, node),
			radius: radius(doc, node),
			clip: cut,
			alpha: alpha(doc, node),
			interactive,
			wheel: interactive || convert::wheel_only(style),
			scrollbars: !style.is(Property::ScrollbarWidth, Keyword::None),
			holes: start..start_cover,
			occluders: start_cover..holes.len(),
		});
	}
}

/// Appends to `out` what of each box painting after slot `slot` (item
/// `at`) covers part of `seen`, what shows of it (a box inside another one
/// listed is left out): a box that paints something of its own
/// ([`paints`]), shows (not invisible, not faded out, not clipped away) and
/// is neither inside the slot's element (its own content, which the view
/// covers), nor inside a hole that shows (`cutting`, which the view does not
/// cover) or an element marked as decoration (which it may hide), nor
/// inside a later slot's element (whose own view stacks above it). Overlay
/// scrollbars are no cover.
fn occluders(
	doc: &Document,
	plan: &Plan,
	at: usize,
	slot: NodeId,
	seen: &gfx::Rect,
	cutting: &[NodeId],
	out: &mut Vec<NativeHole>,
) {
	let views = &doc.native_views;
	let start = out.len();
	for (i, item) in plan.items[at + 1..].iter().enumerate() {
		let Item::Box { node, .. } = *item else {
			continue;
		};
		let item_at = at + 1 + i;
		if !paints(doc.node(node)) {
			continue;
		}
		let Some(rect) = shown(doc, plan, item_at)
			.and_then(|(rect, _)| visible(rect, clip(plan, item_at)))
			.filter(|rect| rect.intersects(seen))
		else {
			continue;
		};
		let inside = |o: &NativeHole| {
			rect.x >= o.rect.x
				&& rect.y >= o.rect.y
				&& rect.x + rect.w <= o.rect.x + o.rect.w
				&& rect.y + rect.h <= o.rect.y + o.rect.h
		};
		if out[start..].iter().any(inside)
			|| doc.inclusive_ancestors(node).any(|a| {
				a == slot
					|| cutting.contains(&a)
					|| views.decor.contains(&a)
					|| views.slots.iter().any(|s| s.node == a)
			})
			|| alpha(doc, node) <= 0.0
		{
			continue;
		}
		let radius = radius(doc, node) * scale(plan, item_at);
		out.push(NativeHole { rect, radius });
	}
}

/// Whether hole `node` shows: it is not invisible (`visibility`) nor faded
/// out (its and its ancestors' opacity, running animations included). One
/// that does not cuts nothing: the pointer there stays with the view.
fn shows(doc: &Document, node: NodeId) -> bool {
	!convert::hidden(&doc.node(node).style.computed) && alpha(doc, node) > 0.0
}

/// Whether box `n` paints something of its own: a background, border or
/// box shadow, an outline, a backdrop filter, text, painted or SVG content,
/// or a list marker.
fn paints(n: &Node) -> bool {
	let look = Look::of_node(n);
	!look.hidden()
		&& (look.decorated()
			|| look.outline()
			|| n.layout.inline.is_some()
			|| !n.layout.anonymous.is_empty()
			|| n.painted.is_some()
			|| n.layout.symbol.is_some()
			|| n.tag() == Some(Tag::Svg)
			|| convert::has_filters(&n.style.computed, Property::BackdropFilter))
}

/// Element `node`'s slot, whose element does not show this frame.
const fn hidden(node: NodeId) -> NativeLayer {
	NativeLayer {
		node,
		rect: None,
		size: gfx::Size::ZERO,
		transform: None,
		zoom: 1.0,
		moving: false,
		radius: Corners::ZERO,
		clip: None,
		alpha: 1.0,
		interactive: true,
		wheel: true,
		scrollbars: true,
		holes: 0..0,
		occluders: 0..0,
	}
}

/// Item `at`'s border box in viewport CSS px (through transforms) and its
/// element, when it has a box.
fn shown(doc: &Document, plan: &Plan, at: usize) -> Option<(gfx::Rect, NodeId)> {
	let Item::Box { node, geo, .. } = plan.items[at] else {
		return None;
	};
	let geo = plan.geos[geo as usize];
	let n = doc.node(node);
	if !n.layout.has_box {
		return None;
	}
	let local = gfx::Rect::new(geo.origin[0], geo.origin[1], n.layout.width, n.layout.height);
	let to_viewport = &plan.spaces[geo.space as usize].to_viewport;
	Some((geometry::map_rect(to_viewport, &local), node))
}

/// Item `at`'s box-to-viewport mapping: its matrix (column-major) when it
/// is more than a translation and a uniform scale, else the scale (1 for
/// a plain translation).
fn transform(plan: &Plan, at: usize) -> (Option<Mat4>, f32) {
	let Item::Box { geo, .. } = plan.items[at] else {
		return (None, 1.0);
	};
	let geo = plan.geos[geo as usize];
	let m = plan.spaces[geo.space as usize].to_viewport
		* Mat4::from_translation(Vec3::new(geo.origin[0], geo.origin[1], 0.0));
	match uniform_scale(&m) {
		Some(zoom) => (None, zoom),
		None => (Some(m), 1.0),
	}
}

/// The scale of `m` when it only scales x and y alike (by more than 0) and
/// translates in the plane; `None` for anything else (rotation, skew,
/// perspective, uneven scale).
fn uniform_scale(m: &Mat4) -> Option<f32> {
	const EPS: f32 = 1e-5;
	let s = m.x_axis.x;
	let zero = |v: f32| v.abs() <= EPS;
	let plane = zero(m.x_axis.y)
		&& zero(m.x_axis.w)
		&& zero(m.y_axis.x)
		&& zero(m.y_axis.w)
		&& zero(m.z_axis.x)
		&& zero(m.z_axis.y)
		&& zero(m.z_axis.w)
		&& zero(m.x_axis.z)
		&& zero(m.y_axis.z)
		&& (m.w_axis.w - 1.0).abs() <= EPS;
	(plane && s > EPS && (m.y_axis.y - s).abs() <= EPS * s.max(1.0)).then_some(s)
}

/// The horizontal scale item `at`'s space draws at (1 unscaled): how its
/// radii show in the viewport.
fn scale(plan: &Plan, at: usize) -> f32 {
	let Item::Box { geo, .. } = plan.items[at] else {
		return 1.0;
	};
	plan.spaces[plan.geos[geo as usize].space as usize]
		.to_viewport
		.x_axis
		.truncate()
		.length()
}

/// The intersection of the clips item `at` paints inside (ancestors'
/// overflow), in viewport CSS px; `None` when nothing clips it.
fn clip(plan: &Plan, at: usize) -> Option<gfx::Rect> {
	let (Item::Box { geo, .. } | Item::Push { geo, .. } | Item::Over { geo, .. }) = plan.items[at]
	else {
		return None;
	};
	let mut out: Option<gfx::Rect> = None;
	let mut at = plan.geos[geo as usize].clip;
	while at != NO_CLIP {
		let clip = &plan.clips[at as usize];
		let to_viewport = &plan.spaces[clip.space as usize].to_viewport;
		// Native child surfaces currently accept rectangular clipping only.
		// Do not leak their pixels through unsupported path coverage.
		let Some((rect, _)) = clip.shape.rounded() else {
			return Some(gfx::Rect::ZERO);
		};
		let rect = geometry::map_rect(to_viewport, &rect);
		out = Some(out.map_or(rect, |o| o.intersect(&rect)));
		at = clip.parent;
	}
	out
}

/// What of `rect` shows inside `clip` (all of it without one); `None`
/// when nothing does.
fn visible(rect: gfx::Rect, clip: Option<gfx::Rect>) -> Option<gfx::Rect> {
	let seen = clip.map_or(rect, |c| rect.intersect(&c));
	(seen.w > 0.0 && seen.h > 0.0).then_some(seen)
}

/// Whether `a` and `b` overlap.
fn overlaps(a: &gfx::Rect, b: &gfx::Rect) -> bool {
	a.intersects(b)
}

/// `node`'s corner radii (top-left, top-right, bottom-right, bottom-left)
/// in its own box, CSS order (top, right, bottom, left): the smaller of
/// each corner's two radii. Native layers round circularly: superellipse
/// corners take the round radii through their 45° points.
fn radius(doc: &Document, node: NodeId) -> Corners {
	let n = doc.node(node);
	let radii =
		convert::radii(&n.style.computed, n.layout.width, n.layout.height).round_equivalent();
	if radii.is_zero() {
		return Corners::ZERO;
	}
	Corners::from_array([radii.tl, radii.tr, radii.br, radii.bl].map(|v| v.x.min(v.y)))
}

/// The opacity `node` composites with: its own and every ancestor's
/// (running animations included).
fn alpha(doc: &Document, node: NodeId) -> f32 {
	let mut alpha = 1.0;
	let mut at = Some(node);
	while let Some(id) = at {
		let n = doc.node(id);
		alpha *= convert::opacity(&n.style.computed);
		at = n.parent;
	}
	alpha
}

/// Whether a running animation or transition on `node` or one of its
/// ancestors overrides a property that moves or scales it (`transform`,
/// `translate`, `rotate`, `scale` or `zoom`). A paused or merely filling
/// effect is not moving ([`NodeAnim::running_source`]).
fn moving(doc: &Document, node: NodeId) -> bool {
	const MOVES: [Property; 5] =
		[Property::Transform, Property::Translate, Property::Rotate, Property::Scale, Property::Zoom];
	doc.inclusive_ancestors(node).any(|id| {
		MOVES
			.iter()
			.any(|&p| doc.node(id).anim.running_source(p).is_some())
	})
}
