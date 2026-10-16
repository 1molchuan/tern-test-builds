//! Web view slots as the paint order sees them ([`Document::web_layers`]):
//! where each page shows, the ancestors' overflow clip, the opacity it
//! composites with, whether it takes pointer input, and the `data-web-hole`
//! elements painting above it.

use glam::{Mat4, Vec3};

use super::{
	convert, geometry,
	order::{Item, NO_CLIP, Plan},
	plan,
};
use crate::{
	Atom, Document, NodeId, WebHole, WebLayer, WebSlot,
	css::{Keyword, Property},
	gfx,
};

/// Reusable buffers of [`layers`].
#[derive(Default)]
pub struct Scratch {
	/// Slots and holes in paint order: item index, element, whether it is a
	/// hole.
	marks:  Vec<(usize, NodeId, bool)>,
	/// What `marks` were collected from: the paint order's
	/// [`Plan::items_id`] and the document's structure generation (every
	/// attribute edit bumps it); `None` before the first collection.
	marked: Option<(u64, u64)>,
	/// The slots' elements `marks` were collected for, in slot order.
	slots:  Vec<NodeId>,
	/// Every element whose [`HOLE`] attribute was set or removed since the
	/// last collection, and those holding it then: the only ones that may
	/// hold it (attributes change only through `set_attr` / `remove_attr`).
	holed:  Vec<NodeId>,
	/// Visible hole boxes with the item index they paint at.
	holes:  Vec<(usize, WebHole)>,
}

impl Scratch {
	/// Brings `marks` up to date with `plan`, scanning its items only when
	/// they, an attribute or the slots changed since the last scan.
	fn mark(&mut self, doc: &Document, plan: &Plan) {
		let key = (plan.items_id, doc.structure_generation());
		if self.marked == Some(key)
			&& self
				.slots
				.iter()
				.copied()
				.eq(doc.web.iter().map(|s| s.node))
		{
			return;
		}
		self.marked = Some(key);
		self.slots.clear();
		self.slots.extend(doc.web.iter().map(|s| s.node));
		let hole = Atom::new(HOLE);
		self
			.holed
			.retain(|&node| doc.contains(node) && doc.node(node).attr(hole).is_some());
		self.marks.clear();
		for (at, item) in plan.items.iter().enumerate() {
			let Item::Box { node, .. } = *item else {
				continue;
			};
			if self.slots.contains(&node) {
				self.marks.push((at, node, false));
			} else if self.holed.contains(&node) {
				self.marks.push((at, node, true));
			}
		}
	}
}

impl super::PaintState {
	/// Notes that element `node`'s [`HOLE`] attribute was set or removed, for
	/// [`layers`] to look for it among the boxes.
	pub(crate) fn web_hole_changed(&mut self, node: NodeId) {
		if !self.web.holed.contains(&node) {
			self.web.holed.push(node);
		}
	}
}

/// The attribute marking an element as a hole in the web views it paints
/// above.
pub(crate) const HOLE: &str = "data-web-hole";
/// The attribute keeping the wheel with a page that takes no pointer input.
const WHEEL: &str = "data-web-wheel";

/// Fills `layers` (every web view slot: the ones that do not show first in
/// slot order, then the shown ones in paint order, back to front) and
/// `holes` (their [`WebLayer::holes`]).
pub fn layers(doc: &mut Document, layers: &mut Vec<WebLayer>, holes: &mut Vec<WebHole>) {
	layers.clear();
	holes.clear();
	if doc.web.is_empty() {
		return;
	}
	doc.flush();
	let mut scratch = std::mem::take(&mut doc.paint.web);
	fill(doc, &mut scratch, layers, holes);
	doc.paint.web = scratch;
}

/// [`layers`] over the document's paint order.
fn fill(
	doc: &Document,
	scratch: &mut Scratch,
	layers: &mut Vec<WebLayer>,
	holes: &mut Vec<WebHole>,
) {
	let plan = &*plan(doc);
	scratch.mark(doc, plan);
	let Scratch { marks, holes: boxes, .. } = scratch;
	let wheel = Atom::new(WHEEL);
	boxes.clear();
	for &(at, node, is_hole) in &*marks {
		if is_hole
			&& let Some((full, _)) = shown(doc, plan, at)
			&& let Some(rect) = visible(full, clip(plan, at))
		{
			let radius = radius(doc, node).map(|r| r * scale(plan, at));
			boxes.push((at, WebHole { rect: xywh(rect), radius }));
		}
	}
	for slot in &doc.web {
		if !marks
			.iter()
			.any(|&(_, node, hole)| !hole && node == slot.node)
		{
			layers.push(hidden(slot));
		}
	}
	for &(at, node, is_hole) in &*marks {
		if is_hole {
			continue;
		}
		let Some(slot) = doc.web.iter().find(|s| s.node == node) else {
			continue;
		};
		let page_zoom = slot.page_zoom;
		let placed = !slot.hidden && doc.is_attached(node);
		let frozen = slot.frozen;
		let style = &doc.node(node).style.computed;
		let showing = placed && !convert::hidden(style);
		let Some((rect, cut)) = shown(doc, plan, at)
			.filter(|_| showing)
			.and_then(|(rect, _)| {
				let cut = clip(plan, at);
				visible(rect, cut).map(|seen| (rect, (seen != rect).then_some(seen)))
			})
		else {
			layers.push(hidden(slot));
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
		let n = doc.node(node);
		let (transform, zoom) = transform(plan, at);
		layers.push(WebLayer {
			node,
			rect: Some(xywh(rect)),
			size: [n.layout.width, n.layout.height],
			transform,
			zoom,
			page_zoom,
			radius: radius(doc, node),
			clip: cut.map(xywh),
			alpha: alpha(doc, node),
			interactive,
			wheel: interactive || doc.node(node).attr(wheel).is_some(),
			scrollbars: !style.is(Property::ScrollbarWidth, Keyword::None),
			isolated: slot.isolated,
			frozen,
			offstage: false,
			holes: start..holes.len(),
		});
	}
}

/// Slot `slot`, which does not show this frame: hidden, or live out of
/// sight at its [`WebSlot::offstage`] size (invisible, taking no input).
const fn hidden(slot: &WebSlot) -> WebLayer {
	let (size, offstage) = match slot.offstage {
		Some(size) => (size, true),
		None => ([0.0; 2], false),
	};
	WebLayer {
		node: slot.node,
		rect: None,
		size,
		transform: None,
		zoom: 1.0,
		page_zoom: slot.page_zoom,
		radius: [0.0; 4],
		clip: None,
		alpha: if offstage { 0.0 } else { 1.0 },
		interactive: !offstage,
		wheel: !offstage,
		scrollbars: true,
		isolated: slot.isolated,
		frozen: false,
		offstage,
		holes: 0..0,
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
fn transform(plan: &Plan, at: usize) -> (Option<[f32; 16]>, f32) {
	let Item::Box { geo, .. } = plan.items[at] else {
		return (None, 1.0);
	};
	let geo = plan.geos[geo as usize];
	let m = plan.spaces[geo.space as usize].to_viewport
		* Mat4::from_translation(Vec3::new(geo.origin[0], geo.origin[1], 0.0));
	match uniform_scale(&m) {
		Some(zoom) => (None, zoom),
		None => (Some(m.to_cols_array()), 1.0),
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
	let (Item::Box { geo, .. } | Item::Push { geo, .. } | Item::Scrollbar { geo, .. }) =
		plan.items[at]
	else {
		return None;
	};
	let mut out: Option<gfx::Rect> = None;
	let mut at = plan.geos[geo as usize].clip;
	while at != NO_CLIP {
		let clip = &plan.clips[at as usize];
		let to_viewport = &plan.spaces[clip.space as usize].to_viewport;
		let rect = geometry::map_rect(to_viewport, &clip.rect);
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

/// Whether `a` and `[x, y, w, h]` overlap.
fn overlaps(a: &gfx::Rect, [x, y, w, h]: &[f32; 4]) -> bool {
	a.intersects(&gfx::Rect::new(*x, *y, *w, *h))
}

/// `node`'s corner radii (top-left, top-right, bottom-right, bottom-left)
/// in its own box: the smaller of each corner's two radii.
fn radius(doc: &Document, node: NodeId) -> [f32; 4] {
	let n = doc.node(node);
	let radii = convert::radii(&n.style.computed, n.layout.width, n.layout.height);
	if radii.is_zero() {
		return [0.0; 4];
	}
	[radii.tl, radii.tr, radii.br, radii.bl].map(|[rx, ry]| rx.min(ry))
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

/// `rect` as `[x, y, w, h]`.
const fn xywh(rect: gfx::Rect) -> [f32; 4] {
	[rect.x, rect.y, rect.w, rect.h]
}
