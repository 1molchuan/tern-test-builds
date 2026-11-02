//! Hit testing, node rects (`Document::rect_now`) and viewport → local mapping
//! over the same paint order and property trees the painter uses.

use glam::Vec2;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use super::{
	convert,
	geometry::{self, BoxGeom},
	look::Look,
	order::{Item, NO_CLIP, Plan},
	plan,
};
use crate::{
	Atom, Document, NodeId,
	css::{Keyword, Property},
	gfx, layout,
};

/// Maps viewport point `(x, y)` into space `space` of `plan`.
fn in_space(plan: &Plan, space: u32, x: f32, y: f32) -> Option<Vec2> {
	geometry::unproject(&plan.spaces[space as usize].to_viewport, x, y)
}

/// Whether the viewport point passes every clip of the chain starting at
/// `clip`. `known` holds the verdicts of the chains met so far for this
/// point (indexed like [`Plan::clips`]): a chain ends at the first one
/// known, and every chain walked is recorded.
fn clipped_in(plan: &Plan, clip: u32, x: f32, y: f32, known: &mut [Option<bool>]) -> bool {
	let mut path: SmallVec<[u32; 16]> = SmallVec::new();
	let mut at = clip;
	let verdict = loop {
		if at == NO_CLIP {
			break true;
		}
		if let Some(verdict) = known[at as usize] {
			break verdict;
		}
		path.push(at);
		let c = &plan.clips[at as usize];
		match in_space(plan, c.space, x, y) {
			Some(p) if geometry::contains_rounded(&c.rect, &c.radii, p.x, p.y) => {},
			_ => break false,
		}
		at = c.parent;
	};
	for at in path {
		known[at as usize] = Some(verdict);
	}
	verdict
}

/// The element a hit on span node `span` of an IFC resolves to (text →
/// parent), skipping `pointer-events: none` inline ancestors up to `holder`.
fn span_target(doc: &Document, span: NodeId, holder: NodeId) -> Option<NodeId> {
	let mut at = if doc.node(span).is_text() {
		doc.parent(span)
	} else {
		Some(span)
	};
	while let Some(el) = at {
		let style = &doc.node(el).style.computed;
		if !convert::no_pointer(style) && !convert::hidden(style) {
			return Some(el);
		}
		if el == holder {
			return None;
		}
		at = doc.parent(el);
	}
	None
}

/// Whether `node` is `inert` or inside an `inert` element: hits pass
/// through it as through `pointer-events: none` (HTML `inert`), without
/// the inherited property restyling the subtree when it is set.
fn inert(doc: &Document, node: NodeId, name: Atom) -> bool {
	doc.inclusive_ancestors(node)
		.any(|el| doc.node(el).attr(name).is_some())
}

/// What one viewport point hits ([`hits`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hits {
	/// The topmost element taking the pointer ([`Document::hit_test`]).
	pub pointer: Option<NodeId>,
	/// The topmost element taking the wheel: `pointer`, or one painted above
	/// it whose `pointer-events: -stencil-wheel` passes the rest of the
	/// pointer's input through (a passive card's content still scrolls).
	pub wheel:   Option<NodeId>,
}

impl Hits {
	/// The pointer hitting `node`, under `wheel` when a box only the wheel
	/// stops at was painted above it.
	fn at(node: NodeId, wheel: Option<NodeId>) -> Self {
		Self { pointer: Some(node), wheel: wheel.or(Some(node)) }
	}

	/// A point where the pointer and the wheel both hit `hit` (injected hit
	/// tests).
	#[cfg(test)]
	pub(crate) const fn both(hit: Option<NodeId>) -> Self {
		Self { pointer: hit, wheel: hit }
	}
}

/// Topmost element at viewport `(x, y)` ([`Document::hit_test`]).
pub(crate) fn hit_test(doc: &Document, x: f32, y: f32) -> Option<NodeId> {
	hits(doc, x, y).pointer
}

/// What viewport point `(x, y)` hits, for the pointer and for the wheel.
pub fn hits(doc: &Document, x: f32, y: f32) -> Hits {
	let _span = tracing::trace_span!("hit_test").entered();
	hit_in(doc, &plan(doc), x, y)
}

/// [`hits`] over paint order `plan`.
pub(super) fn hit_in(doc: &Document, plan: &Plan, x: f32, y: f32) -> Hits {
	let name = Atom::new("inert");
	// The topmost box only the wheel stops at, above the pointer's.
	let mut wheel = None;
	// Boxes share few spaces and clip chains, mostly in runs: the point in
	// the last space met and the verdict of every chain met are kept, and a
	// box outside its clips is passed over without reading its node.
	let mut clips: Vec<Option<bool>> = vec![None; plan.clips.len()];
	let mut space: Option<(u32, Option<Vec2>)> = None;
	for item in plan.items.iter().rev() {
		let Item::Box { node, geo, .. } = *item else {
			continue;
		};
		let geo = plan.geos[geo as usize];
		let p = match space {
			Some((at, p)) if at == geo.space => p,
			_ => {
				let p = in_space(plan, geo.space, x, y);
				space = Some((geo.space, p));
				p
			},
		};
		let Some(p) = p else {
			continue;
		};
		if !clipped_in(plan, geo.clip, x, y, &mut clips) {
			continue;
		}
		let n = doc.node(node);
		let svg = n.tag() == Some(crate::Tag::Svg) && !convert::hidden(&n.style.computed);
		// Only `svg` shapes and inline content hit outside the border box:
		// any other box missing the point is passed over before its radii
		// are resolved.
		if !svg && n.layout.inline.is_none() {
			let l = &n.layout;
			let border = geometry::snap_rect(
				gfx::Rect::new(geo.origin[0], geo.origin[1], l.width, l.height),
				geo.snap,
			);
			if p.x < border.x || p.y < border.y || p.x >= border.right() || p.y >= border.bottom() {
				continue;
			}
		}
		let g = BoxGeom::of(doc, node, geo.origin, geo.snap);
		if svg {
			let axes = convert::overflow_clip(&n.style.computed);
			let inside = !(axes[0] || axes[1]) || {
				let c = g.content_box();
				p.x >= c.x && p.y >= c.y && p.x < c.right() && p.y < c.bottom()
			};
			if inside
				&& let Some(shape) = super::svg::hit(doc, node, &g, p)
				&& !inert(doc, shape, name)
			{
				return Hits::at(shape, wheel);
			}
		}
		if !geometry::contains_rounded(&g.border, &g.radii, p.x, p.y) && n.layout.inline.is_none() {
			continue;
		}
		let scroll = n.painted_scroll();
		let (bx, by) = (geo.origin[0] - scroll[0], geo.origin[1] - scroll[1]);
		let hit_span = if n.layout.inline.is_some() || !n.layout.anonymous.is_empty() {
			super::text::hit_span(doc, node, bx, by, [p.x, p.y])
		} else {
			None
		};
		if let Some(span) = hit_span
			&& let Some(t) = span_target(doc, span, node)
			&& t != node
			&& !inert(doc, t, name)
		{
			return Hits::at(t, wheel);
		}
		if !geometry::contains_rounded(&g.border, &g.radii, p.x, p.y) {
			continue;
		}
		let style = &n.style.computed;
		if convert::hidden(style) {
			continue;
		}
		let pointer = !convert::no_pointer(style);
		if !pointer && (wheel.is_some() || !convert::wheel_only(style)) {
			continue;
		}
		if inert(doc, node, name) {
			continue;
		}
		if pointer {
			return Hits::at(node, wheel);
		}
		wheel = Some(node);
	}
	Hits { pointer: None, wheel }
}

/// Whether viewport point `pos` may show any of the changes `moved`: to the
/// subtree of a node whose box moved or restyled (`(node, false)`), or to
/// the descendants of one whose content scrolled or children changed
/// (`(node, true)`). Descendants paint inside the overflow clip of every
/// ancestor box that clips (the paint order clips each box by its DOM
/// ancestors' clips), so a change can show only inside the border box of
/// the nearest such box clipping both axes, or anywhere without one; never
/// outside the document. That box moving or changing is a change of its
/// own (of it or an ancestor), which covers where it was and is.
///
/// `seen` is scratch: chains that meet a visited node end there, since the
/// verdict for the rest of that chain is in already (no change shows where
/// it leads).
pub fn shows_moves(
	doc: &Document,
	moved: &[(NodeId, bool)],
	[x, y]: [f32; 2],
	seen: &mut FxHashSet<NodeId>,
) -> bool {
	seen.clear();
	let root = doc.root();
	moved.iter().any(|&(node, inside)| {
		if !doc.contains(node) {
			// Removed: its parent's children changed when it left.
			return false;
		}
		let mut top = node;
		let mut at = if inside { Some(node) } else { doc.parent(node) };
		while let Some(a) = at {
			if !seen.insert(a) {
				return false;
			}
			let n = doc.node(a);
			if n.layout.has_box && Look::of_node(n).clip == [true, true] {
				let m = geometry::to_viewport(doc, a);
				let local = gfx::Rect::new(-1.0, -1.0, n.layout.width + 2.0, n.layout.height + 2.0);
				let r = geometry::map_rect(&m, &local);
				let finite = [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite());
				return !finite || (x >= r.x && y >= r.y && x <= r.right() && y <= r.bottom());
			}
			top = a;
			at = doc.parent(a);
		}
		// No clip above: anywhere in the document, unless detached.
		top == root
	})
}

/// The IFC holder of an inline element or text node.
fn holder(doc: &Document, node: NodeId) -> Option<NodeId> {
	let mut at = layout::layout_parent(doc, node);
	while let Some(h) = at {
		if doc.node(h).layout.has_box {
			return Some(h);
		}
		at = layout::layout_parent(doc, h);
	}
	None
}

/// Border box of `node` in viewport px through transforms and scrolling.
pub fn client_rect(doc: &Document, node: NodeId) -> gfx::Rect {
	if !doc.contains(node) || !doc.is_attached(node) {
		return gfx::Rect::default();
	}
	let n = doc.node(node);
	if n.layout.has_box {
		let m = geometry::to_viewport(doc, node);
		return geometry::map_rect(&m, &gfx::Rect::new(0.0, 0.0, n.layout.width, n.layout.height));
	}
	if n.tag().is_some_and(crate::Tag::is_svg_content) {
		return super::svg::client_rect(doc, node);
	}
	let Some(h) = holder(doc, node) else {
		return gfx::Rect::default();
	};
	let hn = doc.node(h);
	let m = geometry::to_viewport(doc, h);
	let mut out: Option<gfx::Rect> = None;
	for inline in hn.layout.inline.iter().chain(&hn.layout.anonymous) {
		for r in inline.span_rects(node) {
			let scroll = hn.painted_scroll();
			let r = convert::rect4(r).translate(-scroll[0], -scroll[1]);
			let r = geometry::map_rect(&m, &r);
			out = Some(out.map_or(r, |o| o.union(&r)));
		}
	}
	out.unwrap_or_default()
}

/// Viewport point → `node`'s border-box local px (inverting ancestor
/// transforms, perspective and scroll offsets). `None` when the mapping is
/// degenerate ([`Document::to_local`]).
pub(crate) fn to_local(doc: &Document, node: NodeId, x: f32, y: f32) -> Option<[f32; 2]> {
	if !doc.contains(node) {
		return None;
	}
	let target = if doc.node(node).layout.has_box {
		node
	} else {
		holder(doc, node)?
	};
	let p = geometry::unproject(&geometry::to_viewport(doc, target), x, y)?;
	Some([p.x, p.y])
}

impl Document {
	/// Topmost element at viewport point `(x, y)` (`elementFromPoint`), for
	/// hosts and widgets routing pointers themselves; reads the last layout.
	pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
		hit_test(self, x, y)
	}

	/// Viewport point `(x, y)` in `node`'s border-box local px (inverting
	/// ancestor transforms, perspective and scroll offsets), for widgets
	/// mapping pointers into their own space; `None` when degenerate.
	pub fn to_local(&self, node: NodeId, x: f32, y: f32) -> Option<[f32; 2]> {
		to_local(self, node, x, y)
	}

	/// Whether viewport point `(x, y)` is in a window drag region (CSS
	/// `app-region` / `-webkit-app-region`), for frameless window drivers.
	/// Brings layout up to date, hit-tests the point and walks the target and
	/// its ancestors: the nearest element with `app-region: drag` or `no-drag`
	/// decides; none (or no hit) is not a drag region.
	pub fn drag_region_at(&mut self, x: f32, y: f32) -> bool {
		self.flush();
		let Some(target) = hit_test(self, x, y) else {
			return false;
		};
		self
			.inclusive_ancestors(target)
			.find_map(|node| match self.node(node).style.computed.keyword(Property::AppRegion) {
				Some(Keyword::Drag) => Some(true),
				Some(Keyword::NoDrag) => Some(false),
				_ => None,
			})
			.unwrap_or(false)
	}
}

#[cfg(test)]
mod tests {
	use super::{Plan, client_rect, hit_in, hit_test};
	use crate::{
		Document, NodeId, Tag,
		css::{Keyword as K, Property as P, TransformFn},
	};

	/// [`hit_test`] at `(x, y)`, checked against a paint order built afresh.
	fn hit(doc: &Document, x: f32, y: f32) -> Option<NodeId> {
		let mut fresh = Plan::default();
		fresh.build(doc);
		let hit = hit_test(doc, x, y);
		assert_eq!(hit, hit_in(doc, &fresh, x, y).pointer, "hit at ({x}, {y}) went stale");
		hit
	}

	#[test]
	fn hits_follow_changes_between_frames() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.box{position:absolute;left:0;top:0;width:100px;height:100px}
			.s{position:absolute;left:200px;top:0;width:100px;height:100px;overflow:auto}
			.s div{height:100px}
			.w{position:absolute;left:0;top:200px}
			img{display:block}
			.w div{width:100px;height:100px}",
		);
		let body = doc.body();
		let [a, b] = [(); 2].map(|()| {
			let n = doc.create(Tag::Div);
			doc.add_class(n, "box");
			doc.append(body, n);
			n
		});
		let s = doc.create(Tag::Div);
		doc.add_class(s, "s");
		doc.append(body, s);
		let [first, second] = [(); 2].map(|()| {
			let n = doc.create(Tag::Div);
			doc.append(s, n);
			n
		});
		let w = doc.create(Tag::Div);
		doc.add_class(w, "w");
		doc.append(body, w);
		let img = doc.create(Tag::Img);
		doc.append(w, img);
		let below = doc.create(Tag::Div);
		doc.append(w, below);
		doc.update(0.0);
		assert_eq!(hit(&doc, 50.0, 50.0), Some(b));
		assert_eq!(hit(&doc, 250.0, 50.0), Some(first));
		assert_eq!(hit(&doc, 150.0, 250.0), Some(img));

		// A layout-only change moves the next box.
		doc.set_intrinsic(img, Some([100.0, 100.0]));
		hit(&doc, 50.0, 320.0);
		doc.flush();
		assert_eq!(hit(&doc, 50.0, 320.0), Some(below));

		// Scrolling needs no flush.
		doc.set_scroll(s, 0.0, 100.0);
		assert_eq!(hit(&doc, 250.0, 50.0), Some(second));

		// Style changes: before and after the flush that applies them.
		doc.style(a).set(P::ZIndex, 1);
		hit(&doc, 50.0, 50.0);
		doc.flush();
		assert_eq!(hit(&doc, 50.0, 50.0), Some(a));
		doc.style(a)
			.set(P::Transform, TransformFn::translate_x(300.0));
		hit(&doc, 50.0, 50.0);
		doc.flush();
		assert_eq!(hit(&doc, 50.0, 50.0), Some(b));
		assert_eq!(hit(&doc, 350.0, 50.0), Some(a));
		doc.style(b).set(P::Display, K::None);
		doc.flush();
		assert_ne!(hit(&doc, 50.0, 50.0), Some(b));

		// DOM changes, a removal included (a stale order names freed nodes).
		let c = doc.create(Tag::Div);
		doc.add_class(c, "box");
		doc.append(body, c);
		hit(&doc, 50.0, 50.0);
		doc.flush();
		assert_eq!(hit(&doc, 50.0, 50.0), Some(c));
		doc.remove(c);
		hit(&doc, 50.0, 50.0);
		doc.flush();
		assert_ne!(hit(&doc, 50.0, 50.0), Some(c));
		doc.remove(second);
		doc.flush();
		hit(&doc, 250.0, 50.0);
	}

	/// Asserts the cached paint order equals one built afresh.
	fn up_to_date(doc: &Document) {
		let cached = doc.paint.order.plan.borrow();
		let mut fresh = Plan::default();
		fresh.build(doc);
		assert!(cached.same(&fresh), "the cached paint order differs from a fresh one");
	}

	/// Paint orders built and patched for `doc`'s cache so far.
	fn builds(doc: &Document) -> [usize; 2] {
		let plan = doc.paint.order.plan.borrow();
		[plan.builds, plan.patches]
	}

	#[test]
	fn scrolling_updates_the_order_without_rebuilding_it() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.s{position:absolute;left:0;top:0;width:200px;height:200px;overflow:auto}
			.head{position:sticky;top:0;height:20px}
			.moved{width:50px;height:50px;transform:translateX(10px)}
			.stage{perspective:500px}
			.turned{width:50px;height:50px;transform:rotate(10deg);clip-path:inset(5px round 4px)}
			.inner{height:60px;overflow:hidden}
			.tall{height:1000px}
			.pinned{position:fixed;right:0;bottom:0;width:10px;height:10px}",
		);
		let div = |doc: &mut Document, parent: NodeId, class: &str| {
			let n = doc.create(Tag::Div);
			doc.add_class(n, class);
			doc.append(parent, n);
			n
		};
		let body = doc.body();
		let s = div(&mut doc, body, "s");
		let head = div(&mut doc, s, "head");
		let moved = div(&mut doc, s, "moved");
		let stage = div(&mut doc, s, "stage");
		let turned = div(&mut doc, stage, "turned");
		let inner = div(&mut doc, s, "inner");
		let deep = div(&mut doc, inner, "tall");
		div(&mut doc, s, "tall");
		div(&mut doc, s, "pinned");
		doc.update(0.0);
		assert_eq!(hit(&doc, 30.0, 60.0), Some(moved));
		let built = builds(&doc);

		doc.set_scroll(s, 0.0, 30.5);
		doc.set_scroll(inner, 0.0, 7.25);
		assert_eq!(hit(&doc, 5.0, 5.0), Some(head), "the sticky header stays");
		assert_eq!(hit(&doc, 30.0, 60.0), Some(turned));
		assert_eq!(hit(&doc, 100.0, 100.0), Some(deep));
		up_to_date(&doc);
		assert_eq!(builds(&doc), built, "scrolling reuses the order");

		doc.style(moved)
			.set(P::Transform, TransformFn::rotate(45.0));
		doc.flush();
		hit(&doc, 30.0, 30.0);
		up_to_date(&doc);
		assert_eq!(builds(&doc), [built[0], built[1] + 1], "other changes patch it");
	}

	/// Hits on the text of inline elements deep in a long scrolled paragraph,
	/// glyphs overflowing short line boxes included, find the elements.
	#[test]
	fn hits_find_inline_spans_of_long_scrolled_paragraphs() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0;font:14px/18px sans-serif}
			.s{position:absolute;left:0;top:0;width:200px;height:100px;overflow:auto}
			.m{white-space:nowrap;font-size:30px;line-height:4px}",
		);
		let body = doc.body();
		let s = doc.create(Tag::Div);
		doc.add_class(s, "s");
		doc.append(body, s);
		let mut marks = Vec::new();
		for i in 0..200 {
			doc.append_text(s, &format!("Words of sentence {i} that wrap. "));
			if i % 20 == 7 {
				let m = doc.create(Tag::Span);
				doc.add_class(m, "m");
				doc.append_text(m, &format!("m{i}"));
				doc.append(s, m);
				marks.push(m);
			}
		}
		doc.update(0.0);
		for &m in &marks {
			doc.set_scroll(s, 0.0, 0.0);
			let top = client_rect(&doc, m).y;
			doc.set_scroll(s, 0.0, top - 40.0);
			let r = client_rect(&doc, m);
			assert!(r.y > 0.0 && r.bottom() < 100.0, "{m:?} scrolled into view: {r:?}");
			assert_eq!(hit(&doc, r.x + r.w * 0.5, r.y + r.h * 0.5), Some(m));
		}
	}

	#[test]
	fn nearest_app_region_decides() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.bar{height:40px;display:flex;-webkit-app-region:drag}
			.close{width:10px;height:10px;app-region:no-drag}
			.close span{display:block;width:4px;height:4px}
			.label{width:30px;height:10px}
			.body{height:40px}",
		);
		let body = doc.body();
		let bar = doc.create(Tag::Div);
		doc.add_class(bar, "bar");
		doc.append(body, bar);
		let close = doc.create(Tag::Button);
		doc.add_class(close, "close");
		doc.append(bar, close);
		let inner = doc.create(Tag::Span);
		doc.append(close, inner);
		let label = doc.create(Tag::Div);
		doc.add_class(label, "label");
		doc.append(bar, label);
		let main = doc.create(Tag::Div);
		doc.add_class(main, "body");
		doc.append(body, main);
		doc.update(0.0);
		// The bar and a descendant without app-region drag.
		assert!(doc.drag_region_at(30.0, 20.0));
		assert!(doc.drag_region_at(25.0, 5.0));
		// `no-drag` on the button wins for it and its descendants.
		assert!(!doc.drag_region_at(5.0, 5.0));
		assert!(!doc.drag_region_at(1.0, 1.0));
		// Outside any region, and outside the document.
		assert!(!doc.drag_region_at(30.0, 60.0));
		assert!(!doc.drag_region_at(30.0, 500.0));
		// A nearer `no-drag` on the label wins over the bar.
		doc.style(label).set(P::AppRegion, K::NoDrag);
		assert!(!doc.drag_region_at(25.0, 5.0));
	}
}
