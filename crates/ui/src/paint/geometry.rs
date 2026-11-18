//! Box geometry shared by painting, hit testing and node rects
//! (`Document::rect_now`): local transforms (with `transform-origin`), parent
//! perspective, the box-to-parent matrix chain, projection and rounded-rect
//! containment.

use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::{
	ComputedStyle, Document, NodeId,
	css::{self, Property, Value},
	gfx, layout,
};

/// Translation matrix in the z = 0 plane.
pub fn translate(x: f32, y: f32) -> Mat4 {
	Mat4::from_translation(Vec3::new(x, y, 0.0))
}

/// A `transform-origin` / `perspective-origin` style position in px of a
/// `w`×`h` box (defaults to the center).
pub fn origin(style: &ComputedStyle, p: Property, w: f32, h: f32) -> [f32; 2] {
	match style.get(p) {
		Value::Position(pos) => {
			[pos.x.resolve(&style.length_context(w)), pos.y.resolve(&style.length_context(h))]
		},
		_ => [w * 0.5, h * 0.5],
	}
}

/// The transform properties in CSS Transforms 2 application order.
const TRANSFORM_PROPERTIES: [Property; 4] =
	[Property::Translate, Property::Rotate, Property::Scale, Property::Transform];

/// Whether any of `translate`, `rotate`, `scale` or `transform` is not
/// `none`, or an element extension transforms the box
/// ([`crate::extension::ExtensionDesc::transforms`]).
pub fn has_transform(style: &ComputedStyle) -> bool {
	has_authored_transform(style) || crate::extension::Extensions::transforming(style) != 0
}

/// Whether any of `translate`, `rotate`, `scale` or `transform` is not
/// `none`.
pub fn has_authored_transform(style: &ComputedStyle) -> bool {
	TRANSFORM_PROPERTIES
		.iter()
		.any(|&p| matches!(style.get(p), Value::Transforms(t) if !t.is_empty()))
}

/// The element's transform about its `transform-origin`, in its border-box
/// space: `T(origin) · translate · rotate · scale · transform · T(-origin)`
/// (CSS Transforms 2 §6); `None` when all four properties are `none`.
pub fn transform(style: &ComputedStyle, w: f32, h: f32) -> Option<Mat4> {
	if !has_authored_transform(style) {
		return None;
	}
	let cx = style.length_context(0.0);
	let m = TRANSFORM_PROPERTIES
		.iter()
		.fold(Mat4::IDENTITY, |m, &p| match style.get(p) {
			Value::Transforms(list) if !list.is_empty() => {
				m * Mat4::from_cols_array(&css::transform_matrix(list, &cx, w, h))
			},
			_ => m,
		});
	if m == Mat4::IDENTITY {
		return None;
	}
	let [ox, oy] = origin(style, Property::TransformOrigin, w, h);
	Some(translate(ox, oy) * m * translate(-ox, -oy))
}

/// The node's authored transform composed after the transforms of the
/// element extensions transforming it. A box an extension transforms keeps a
/// transform space even at rest, matching ordinary CSS transforms' stacking
/// and containing-block rules.
pub fn node_transform(doc: &Document, node: NodeId) -> Option<Mat4> {
	if let Some(transform) = doc.anim.value_slots.transform(node, doc.layout.pass()) {
		return transform;
	}
	let n = doc.node(node);
	let style = &n.style.computed;
	let authored = transform(style, n.layout.width, n.layout.height);
	let set = super::look::Look::of_node(n).transforms;
	if set == 0 {
		return authored;
	}
	let origin = origin(style, Property::TransformOrigin, n.layout.width, n.layout.height);
	Some(
		crate::extension::transform(doc, node, origin, set).unwrap_or(Mat4::IDENTITY)
			* authored.unwrap_or(Mat4::IDENTITY),
	)
}

/// The perspective a box applies to its transformed children, in its own
/// border-box space; `None` for `perspective: none`.
pub fn perspective(style: &ComputedStyle, w: f32, h: f32) -> Option<Mat4> {
	let d = style.px_opt(Property::Perspective, 0.0)?;
	let d = d.max(1.0);
	let [px, py] = origin(style, Property::PerspectiveOrigin, w, h);
	let mut p = Mat4::IDENTITY;
	p.z_axis.w = -1.0 / d;
	Some(translate(px, py) * p * translate(-px, -py))
}

/// The pure 2D translation of `m`, if it is one.
pub fn as_translation(m: &Mat4) -> Option<[f32; 2]> {
	(m.x_axis == Vec4::X && m.y_axis == Vec4::Y && m.z_axis == Vec4::Z && m.w_axis.w == 1.0)
		.then_some([m.w_axis.x, m.w_axis.y])
}

/// Whether `style` makes a scroll container (`overflow` other than `visible`
/// / `clip` on either axis), the box `position: sticky` sticks to.
pub(super) fn is_scroll_container(style: &ComputedStyle) -> bool {
	[Property::OverflowX, Property::OverflowY]
		.into_iter()
		.any(|p| {
			matches!(
				style.keyword(p),
				Some(css::Keyword::Hidden | css::Keyword::Auto | css::Keyword::Scroll)
			)
		})
}

/// The nearest layout ancestor whose scrollport constrains a sticky box.
/// Also used when recording the paint geometry's document dependencies.
pub(super) fn sticky_scroller(doc: &Document, node: NodeId) -> Option<NodeId> {
	let mut at = layout::layout_parent(doc, node);
	while let Some(s) = at {
		let n = doc.node(s);
		if n.layout.has_box && is_scroll_container(&n.style.computed) {
			return Some(s);
		}
		at = layout::layout_parent(doc, s);
	}
	None
}

/// The `position: sticky` offset of `node` (zero for other boxes), CSS
/// Positioned Layout 3 §3.4 as Blink computes it: the border box is shifted
/// to stay inside the nearest ancestor scroll container's scrollport inset
/// by `top` / `right` / `bottom` / `left`, but never out of its containing
/// block's content box (less the box's own margins). Without a scroll
/// container ancestor the box does not move.
pub fn sticky_offset(doc: &Document, node: NodeId) -> [f32; 2] {
	let n = doc.node(node);
	let style = &n.style.computed;
	if !style.is(Property::Position, css::Keyword::Sticky) {
		return [0.0; 2];
	}
	let Some(parent) = layout::layout_parent(doc, node) else {
		return [0.0; 2];
	};
	let Some(scroller) = sticky_scroller(doc, node) else {
		return [0.0; 2];
	};
	let sl = &doc.node(scroller).layout;
	let client = doc.client_size(scroller);
	let client = [client.w, client.h];
	// Whole px like the painted offset it is placed against, so a stuck box
	// holds still while the scroller pans by fractions of a pixel.
	let scroll = doc.node(scroller).scroll.map(snap);
	// Rects in the scroll container's padding-box content space (scrolled
	// content coordinates).
	let border = [sl.border[3], sl.border[0]];
	let at = doc.offset_in(node, scroller);
	let pos = [at[0] - border[0], at[1] - border[1]];
	let l = &n.layout;
	let size = [l.width, l.height];
	let pl = &doc.node(parent).layout;
	let parent_at = doc.offset_in(parent, scroller);
	let cb_width = pl.width - pl.border[1] - pl.border[3] - pl.padding[1] - pl.padding[3];
	let margin = |p: Property| style.px(p, cb_width);
	let cb_start = [
		parent_at[0] - border[0] + pl.border[3] + pl.padding[3] + margin(Property::MarginLeft),
		parent_at[1] - border[1] + pl.border[0] + pl.padding[0] + margin(Property::MarginTop),
	];
	let cb_end = [
		parent_at[0] - border[0] + pl.width
			- pl.border[1]
			- pl.padding[1]
			- margin(Property::MarginRight),
		parent_at[1] - border[1] + pl.height
			- pl.border[2]
			- pl.padding[2]
			- margin(Property::MarginBottom),
	];
	let insets = [(Property::Left, Property::Right), (Property::Top, Property::Bottom)];
	std::array::from_fn(|axis| {
		let (start_p, end_p) = insets[axis];
		let mut offset = 0.0_f32;
		if let Some(start) = style.px_opt(start_p, client[axis]) {
			let view_start = scroll[axis] + start;
			if pos[axis] < view_start {
				let room = (cb_end[axis] - (pos[axis] + size[axis])).max(0.0);
				offset = (view_start - pos[axis]).min(room);
			}
		}
		if let Some(end) = style.px_opt(end_p, client[axis]) {
			let view_end = scroll[axis] + client[axis] - end;
			let bottom = pos[axis] + offset + size[axis];
			if bottom > view_end {
				let room = (pos[axis] - cb_start[axis]).max(0.0);
				offset -= (bottom - view_end).min(room + offset);
			}
		}
		offset
	})
}

/// Matrix from `node`'s border-box space to its layout parent's border-box
/// space: position, the parent's scroll offset, the node's transform and the
/// parent's perspective. Also returns the layout parent.
pub fn to_parent(doc: &Document, node: NodeId) -> (Option<NodeId>, Mat4) {
	to_parent_in(doc, node, false)
}

/// Matrix from `node`'s border-box space to its layout parent's content
/// space (the parent's border-box space before its painted scroll offset
/// shifts it): [`to_parent`] without the parent's scroll, so the matrix
/// stays put while the parent scrolls. A `position: fixed` box, which the
/// parent's scroll does not move, sits at that offset in it. Also returns
/// the layout parent.
pub fn to_parent_content(doc: &Document, node: NodeId) -> (Option<NodeId>, Mat4) {
	to_parent_in(doc, node, true)
}

/// [`to_parent`] (`content`: [`to_parent_content`]).
fn to_parent_in(doc: &Document, node: NodeId, content: bool) -> (Option<NodeId>, Mat4) {
	let n = doc.node(node);
	let l = &n.layout;
	let parent = layout::layout_parent(doc, node);
	let fixed = n.style.computed.is(Property::Position, css::Keyword::Fixed);
	let painted = parent.map_or_default(|p| doc.node(p).painted_scroll());
	let scroll = match (content, fixed) {
		(false, false) => painted,
		(true, true) => [-painted[0], -painted[1]],
		_ => [0.0; 2],
	};
	let sticky = sticky_offset(doc, node);
	let mut m = translate(l.x + sticky[0] - scroll[0], l.y + sticky[1] - scroll[1]);
	if let Some(t) = node_transform(doc, node) {
		m *= t;
		if let Some(p) = parent {
			let pl = &doc.node(p).layout;
			if let Some(persp) = perspective(&doc.node(p).style.computed, pl.width, pl.height) {
				m = persp * m;
			}
		}
	}
	(parent, m)
}

/// Matrix from `node`'s border-box space to viewport CSS px.
pub fn to_viewport(doc: &Document, node: NodeId) -> Mat4 {
	let (mut at, mut m) = to_parent(doc, node);
	while let Some(p) = at {
		let (next, pm) = to_parent(doc, p);
		m = pm * m;
		at = next;
	}
	m
}

/// Projects local point `(x, y, 0)` through `m`; `None` behind the viewer.
pub fn project(m: &Mat4, x: f32, y: f32) -> Option<Vec2> {
	let h = *m * Vec4::new(x, y, 0.0, 1.0);
	(h.w > 1e-6).then(|| Vec2::new(h.x / h.w, h.y / h.w))
}

/// The local point on the z = 0 plane that `m` maps to `(x, y)`; `None` when
/// the plane is edge-on or the point lies behind the viewer.
pub fn unproject(m: &Mat4, x: f32, y: f32) -> Option<Vec2> {
	if let Some([tx, ty]) = as_translation(m) {
		return Some(Vec2::new(x - tx, y - ty));
	}
	let r0 = m.row(0);
	let r1 = m.row(1);
	let r3 = m.row(3);
	let a = r0 - r3 * x;
	let b = r1 - r3 * y;
	let det = a.x * b.y - a.y * b.x;
	if det.abs() < 1e-12 {
		return None;
	}
	let u = (-a.w * b.y + a.y * b.w) / det;
	let v = (-a.x * b.w + a.w * b.x) / det;
	let w = r3.dot(Vec4::new(u, v, 0.0, 1.0));
	(w > 1e-6).then_some(Vec2::new(u, v))
}

/// Axis-aligned bounds of `r` mapped through `m` (corners behind the viewer
/// are dropped).
pub fn map_rect(m: &Mat4, r: &gfx::Rect) -> gfx::Rect {
	if let Some([tx, ty]) = as_translation(m) {
		return r.translate(tx, ty);
	}
	let mut out: Option<gfx::Rect> = None;
	for (x, y) in [(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())] {
		if let Some(p) = project(m, x, y) {
			let pr = gfx::Rect::new(p.x, p.y, 0.0, 0.0);
			out = Some(out.map_or(pr, |o| o.union(&pr)));
		}
	}
	out.unwrap_or_default()
}

/// Whether `(x, y)` lies inside the rounded rect.
pub fn contains_rounded(r: &gfx::Rect, radii: &gfx::Radii, x: f32, y: f32) -> bool {
	if x < r.x || y < r.y || x >= r.right() || y >= r.bottom() {
		return false;
	}
	let inside = |cx: f32, cy: f32, [rx, ry]: [f32; 2]| {
		let dx = (x - cx) / rx;
		let dy = (y - cy) / ry;
		dx * dx + dy * dy <= 1.0
	};
	let [tlx, tly] = radii.tl;
	let [trx, try_] = radii.tr;
	let [brx, bry] = radii.br;
	let [blx, bly] = radii.bl;
	if tlx > 0.0 && tly > 0.0 && x < r.x + tlx && y < r.y + tly {
		return inside(r.x + tlx, r.y + tly, radii.tl);
	}
	if trx > 0.0 && try_ > 0.0 && x > r.right() - trx && y < r.y + try_ {
		return inside(r.right() - trx, r.y + try_, radii.tr);
	}
	if brx > 0.0 && bry > 0.0 && x > r.right() - brx && y > r.bottom() - bry {
		return inside(r.right() - brx, r.bottom() - bry, radii.br);
	}
	if blx > 0.0 && bly > 0.0 && x < r.x + blx && y > r.bottom() - bly {
		return inside(r.x + blx, r.bottom() - bly, radii.bl);
	}
	true
}

/// Rounds a coordinate to whole CSS px, half up. The value is first
/// quantized to Blink's `LayoutUnit` (1/64 px) so an f32 sum that lands a
/// hair under `.5` (775.4999…) rounds like the exact layout value.
pub fn snap(v: f32) -> f32 {
	((v * 64.0).round() / 64.0 + 0.5).floor()
}

/// Rounds `v` to whole CSS px measured from `origin`: Blink snaps in the local
/// space of the nearest transform node, whose origin may itself sit at a
/// fractional (unrounded) translation.
pub fn snap_from(v: f32, origin: f32) -> f32 {
	snap(v - origin) + origin
}

/// Pixel-snaps a box like Blink's `ToPixelSnappedRect`: each edge rounds to
/// whole CSS px (half up) from the snapping origin `at` (see [`snap_from`]),
/// before the device scale applies.
pub fn snap_rect(r: gfx::Rect, at: [f32; 2]) -> gfx::Rect {
	let (x, y) = (snap_from(r.x, at[0]), snap_from(r.y, at[1]));
	let (r, b) = (snap_from(r.x + r.w, at[0]), snap_from(r.y + r.h, at[1]));
	gfx::Rect::new(x, y, (r - x).max(0.0), (b - y).max(0.0))
}

/// Box edges of a laid-out element at `origin`.
#[derive(Clone, Copy, Debug)]
pub struct BoxGeom {
	/// Border box.
	pub border:  gfx::Rect,
	/// Border-box radii.
	pub radii:   gfx::Radii,
	/// Border widths `[t, r, b, l]`.
	pub widths:  [f32; 4],
	/// Padding `[t, r, b, l]`.
	pub padding: [f32; 4],
}

impl BoxGeom {
	/// The geometry of `node` with its border box at `origin`, pixel-snapped
	/// to whole CSS px from snapping origin `at` like Blink paints boxes.
	pub fn of(doc: &Document, node: NodeId, origin: [f32; 2], at: [f32; 2]) -> Self {
		let n = doc.node(node);
		let l = &n.layout;
		let border = snap_rect(gfx::Rect::new(origin[0], origin[1], l.width, l.height), at);
		let radii = super::look::radii(n, border.w, border.h);
		Self { border, radii, widths: l.border, padding: l.padding }
	}

	/// Rect inset by per-side amounts.
	fn inset(r: gfx::Rect, [t, rr, b, l]: [f32; 4]) -> gfx::Rect {
		gfx::Rect::new(r.x + l, r.y + t, (r.w - l - rr).max(0.0), (r.h - t - b).max(0.0))
	}

	/// Padding box.
	pub fn padding_box(&self) -> gfx::Rect {
		Self::inset(self.border, self.widths)
	}

	/// Content box.
	pub fn content_box(&self) -> gfx::Rect {
		Self::inset(self.padding_box(), self.padding)
	}

	/// Padding-box radii.
	pub fn padding_radii(&self) -> gfx::Radii {
		self.radii.inset(self.widths)
	}

	/// Content-box radii.
	pub fn content_radii(&self) -> gfx::Radii {
		let [t, r, b, l] = self.widths;
		let [pt, pr, pb, pl] = self.padding;
		self.radii.inset([t + pt, r + pr, b + pb, l + pl])
	}

	/// The box and radii for a `*-clip` / `*-origin` keyword.
	pub fn area(&self, k: css::Keyword) -> (gfx::Rect, gfx::Radii) {
		match k {
			css::Keyword::PaddingBox => (self.padding_box(), self.padding_radii()),
			css::Keyword::ContentBox => (self.content_box(), self.content_radii()),
			_ => (self.border, self.radii),
		}
	}

	/// The overflow clip rect: the padding box, unbounded along axes that do
	/// not clip (reaching `FAR` past the box on both sides, wherever the box
	/// sits: content a million px down a long scrollback still shows).
	pub fn overflow_clip(&self, axes: [bool; 2]) -> (gfx::Rect, gfx::Radii) {
		const FAR: f32 = 1.0e6;
		let pb = self.padding_box();
		let mut r = pb;
		if !axes[0] {
			r.x = pb.x - FAR;
			r.w = pb.w + 2.0 * FAR;
		}
		if !axes[1] {
			r.y = pb.y - FAR;
			r.h = pb.h + 2.0 * FAR;
		}
		let radii = if axes[0] && axes[1] {
			self.padding_radii()
		} else {
			gfx::Radii::ZERO
		};
		(r, radii)
	}
}

/// `clip-path: inset(... [round ...])` of a `w`×`h` box at `origin`: the
/// inset rect and its corner radii. Like Blink's `BasicShapeInset`, radius
/// percentages resolve against the reference box and the radii are then
/// constrained to the inset rect.
pub fn clip_path(
	style: &ComputedStyle,
	origin: [f32; 2],
	w: f32,
	h: f32,
) -> Option<(gfx::Rect, gfx::Radii)> {
	let Value::ClipInset(inset) = style.get(Property::ClipPath) else {
		return None;
	};
	let cw = style.length_context(w);
	let ch = style.length_context(h);
	let t = inset.top.resolve(&ch);
	let r = inset.right.resolve(&cw);
	let b = inset.bottom.resolve(&ch);
	let l = inset.left.resolve(&cw);
	let rect =
		gfx::Rect::new(origin[0] + l, origin[1] + t, (w - l - r).max(0.0), (h - t - b).max(0.0));
	let corner = |i: usize| {
		let (rx, ry) = &inset.radii[i];
		[rx.resolve(&cw), ry.resolve(&ch)]
	};
	let radii = gfx::Radii { tl: corner(0), tr: corner(1), br: corner(2), bl: corner(3) };
	let radii = if radii.is_zero() {
		gfx::Radii::ZERO
	} else {
		radii.clamped(&rect)
	};
	Some((rect, radii))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn unproject_inverts_perspective_projection() {
		let mut p = Mat4::IDENTITY;
		p.z_axis.w = -1.0 / 500.0;
		let m = translate(100.0, 50.0) * p * Mat4::from_rotation_y(0.6) * translate(-40.0, -30.0);
		let q = project(&m, 13.0, 27.0).unwrap();
		let back = unproject(&m, q.x, q.y).unwrap();
		assert!((back.x - 13.0).abs() < 1e-3 && (back.y - 27.0).abs() < 1e-3, "{back:?}");
	}

	#[test]
	fn individual_transforms_compose_before_transform_about_the_origin() {
		let mut style = ComputedStyle::initial();
		assert!(transform(&style, 100.0, 50.0).is_none() && !has_transform(&style));
		let set = |style: &mut ComputedStyle, p: Property, v: &str| {
			style.set(p, css::parse_value(p, v).unwrap());
		};
		set(&mut style, Property::Scale, "2");
		assert!(has_transform(&style));
		// Scale about the default 50% 50% origin: the center stays put.
		let m = transform(&style, 100.0, 50.0).unwrap();
		assert_eq!(project(&m, 50.0, 25.0), Some(Vec2::new(50.0, 25.0)));
		assert_eq!(project(&m, 0.0, 0.0), Some(Vec2::new(-50.0, -25.0)));

		// translate · rotate · scale · transform: translate is not scaled,
		// `transform` is.
		set(&mut style, Property::Translate, "10px");
		set(&mut style, Property::Transform, "translateX(5px)");
		set(&mut style, Property::TransformOrigin, "0 0");
		let m = transform(&style, 100.0, 50.0).unwrap();
		assert_eq!(project(&m, 0.0, 0.0), Some(Vec2::new(20.0, 0.0)));
		set(&mut style, Property::Rotate, "90deg");
		let m = transform(&style, 100.0, 50.0).unwrap();
		let p = project(&m, 1.0, 0.0).unwrap();
		assert!((p - Vec2::new(10.0, 12.0)).length() < 1e-4, "{p:?}");
	}

	#[test]
	fn clip_path_inset_round_resolves_and_constrains_radii() {
		let mut style = ComputedStyle::initial();
		let clip = |s: &str| css::parse_value(Property::ClipPath, s).unwrap();
		style.set(Property::ClipPath, clip("inset(0px 12px round 29px)"));
		let (rect, radii) = clip_path(&style, [10.0, 20.0], 300.0, 58.0).unwrap();
		assert_eq!(rect, gfx::Rect::new(22.0, 20.0, 276.0, 58.0));
		assert_eq!(radii, gfx::Radii::all(29.0));

		// Radius percentages use the reference box; overlapping radii scale down
		// to fit the inset rect.
		style.set(Property::ClipPath, clip("inset(0 0 50% 0 round 50%)"));
		let (rect, radii) = clip_path(&style, [0.0, 0.0], 100.0, 40.0).unwrap();
		assert_eq!(rect, gfx::Rect::new(0.0, 0.0, 100.0, 20.0));
		assert_eq!(radii.tl, [50.0 * 0.5, 20.0 * 0.5]);

		style.set(Property::ClipPath, clip("inset(4px)"));
		assert_eq!(clip_path(&style, [0.0, 0.0], 50.0, 50.0).unwrap().1, gfx::Radii::ZERO);
	}

	#[test]
	fn boxes_snap_edges_to_whole_css_px_half_up() {
		let r = snap_rect(gfx::Rect::new(1267.25, 604.5, 10.5, 20.0), [0.0, 0.0]);
		assert_eq!(r, gfx::Rect::new(1267.0, 605.0, 11.0, 20.0));
		// An f32 sum a hair under a LayoutUnit half still rounds up.
		assert_eq!(snap(775.499_9), 776.0);
		// Under a translate(0.3px, 0.6px) the edges keep the fractional origin.
		let r = snap_rect(gfx::Rect::new(10.55, 20.6, 5.0, 5.0), [0.3, 0.6]);
		assert!((r.x - 10.3).abs() < 1e-4 && (r.y - 20.6).abs() < 1e-4, "{r:?}");
	}

	#[test]
	fn rounded_containment_excludes_corners() {
		let r = gfx::Rect::new(0.0, 0.0, 100.0, 100.0);
		let radii = gfx::Radii::all(50.0);
		assert!(contains_rounded(&r, &radii, 50.0, 50.0));
		assert!(!contains_rounded(&r, &radii, 3.0, 3.0));
		assert!(contains_rounded(&r, &gfx::Radii::ZERO, 3.0, 3.0));
	}

	#[test]
	fn sticky_sticks_within_scrollport_and_containing_block() {
		let mut doc = Document::new();
		let _ = doc.add_sheet(
			"t.css",
			"body{margin:0}
			.sc{height:100px;overflow:auto;border-top:3px solid}
			.sec{height:150px;padding-top:4px}
			.head{position:sticky;top:10px;height:20px}
			.tail{height:300px}",
		);
		let body = doc.body();
		let sc = doc.create(crate::Tag::Div);
		doc.add_class(sc, "sc");
		doc.append(body, sc);
		let sec = doc.create(crate::Tag::Section);
		doc.add_class(sec, "sec");
		doc.append(sc, sec);
		let head = doc.create(crate::Tag::Div);
		doc.add_class(head, "head");
		doc.append(sec, head);
		let tail = doc.create(crate::Tag::Div);
		doc.add_class(tail, "tail");
		doc.append(sc, tail);
		doc.update(0.0);
		// Not scrolled: the normal position (4px) is above the 10px inset line.
		assert_eq!(sticky_offset(&doc, head), [0.0, 6.0]);
		assert_eq!(doc.rect(head).y, 3.0 + 10.0);
		doc.set_scroll(sc, 0.0, 50.0);
		assert_eq!(sticky_offset(&doc, head), [0.0, 56.0]);
		assert_eq!(doc.rect(head).y, 3.0 + 10.0, "stays 10px below the scrollport top");
		// The section's content box ends at 154; the head (20px) stops at 134.
		doc.set_scroll(sc, 0.0, 140.0);
		assert_eq!(sticky_offset(&doc, head), [0.0, 130.0]);
		assert_eq!(doc.rect(head).y, 3.0 + 134.0 - 140.0);
		// Other boxes do not move.
		assert_eq!(sticky_offset(&doc, sec), [0.0, 0.0]);
	}
}
