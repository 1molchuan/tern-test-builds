//! Overlay scrollbar geometry, shared by paint (drawing the thumbs) and
//! input (hovering and dragging them).
//!
//! A scroll container shows a thumb along each axis it scrolls and
//! overflows, [`ScrollbarPolicy::thumb`] wide and [`ScrollbarPolicy::inset`]
//! off its padding edge, clear of rounded corners and of the other axis's
//! thumb. Thumbs show after a scroll ([`ScrollbarPolicy::hold_ms`], then fade
//! over [`ScrollbarPolicy::fade_ms`]) and while the pointer is over one's
//! [`ScrollbarPolicy::grab`] band or drags it. The sizes and times are the
//! document's [`ScrollbarPolicy`] (its host config's).

use super::{convert, geometry::BoxGeom, look::Look};
use crate::{
	Document, NodeId, ScrollbarPolicy,
	css::{Keyword, Property},
	gfx,
};

/// One axis's overlay scrollbar, in the coordinates of the box geometry it
/// was laid out from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
	/// The strip the thumb runs along (thumb-wide).
	pub track: gfx::Rect,
	/// The thumb.
	pub thumb: gfx::Rect,
	/// Where the pointer takes the bar: the track widened to
	/// [`ScrollbarPolicy::grab`] from the container's edge.
	pub grab:  gfx::Rect,
	/// The scroll range the thumb's travel maps onto, CSS px.
	pub max:   f32,
}

impl Bar {
	/// The scroll offset that puts the thumb's start `start` CSS px along the
	/// track (clamped to the range).
	pub fn offset_at(&self, axis: usize, start: f32) -> f32 {
		let (len, thumb) = if axis == 0 {
			(self.track.w, self.thumb.w)
		} else {
			(self.track.h, self.thumb.h)
		};
		let travel = len - thumb;
		if travel <= 0.0 {
			return 0.0;
		}
		(start / travel).clamp(0.0, 1.0) * self.max
	}
}

/// How far a scrollbar thumb running along an edge must stay from a rounded
/// corner so its outer side (`inset` off that edge) clears the curve.
/// `across` is the corner radius across the thumb, `along` the one along it.
fn corner_clearance(inset: f32, across: f32, along: f32) -> f32 {
	if across <= inset || along <= 0.0 {
		return 0.0;
	}
	let k = (across - inset) / across;
	along * (1.0 - (1.0 - k * k).sqrt())
}

/// The scrollbars (`[horizontal, vertical]`) of scroll container `node`
/// laid out over `g`: one per axis it scrolls (`overflow: auto | scroll`)
/// and overflows. Neither when its scrollbars are
/// hidden (`scrollbar-width: none`, `::-webkit-scrollbar { display: none }`).
pub(super) fn bars(doc: &Document, node: NodeId, g: &BoxGeom) -> [Option<Bar>; 2] {
	let n = doc.node(node);
	let style = &*n.style.computed;
	if n.style.hide_scrollbar || style.is(Property::ScrollbarWidth, Keyword::None) {
		return [None; 2];
	}
	let pb = g.padding_box();
	let l = &n.layout;
	let [sx, sy] = convert::overflow_scroll(style);
	let corners = g.padding_radii();
	let v = sy && l.scroll_height > pb.h + 0.5;
	let hz = sx && l.scroll_width > pb.w + 0.5;
	let ScrollbarPolicy { thumb: width, inset, grab, .. } = doc.host.scrollbars;
	let cross = width + inset;
	let mut out = [None; 2];
	if v {
		let start = inset + corner_clearance(inset, corners.tr[0], corners.tr[1]);
		let other = if hz { cross } else { 0.0 };
		let end = inset + corner_clearance(inset, corners.br[0], corners.br[1]).max(other);
		let len = (pb.h - start - end).max(0.0);
		let thumb = (len * pb.h / l.scroll_height).max(24.0).min(len);
		let max = l.scroll_height - pb.h;
		let t = (n.scroll[1] / max).clamp(0.0, 1.0);
		let track = gfx::Rect::new(pb.right() - cross, pb.y + start, width, len);
		out[1] = Some(Bar {
			track,
			thumb: gfx::Rect::from_origin_size(
				track.origin() + gfx::Vec2::Y * (t * (len - thumb)),
				gfx::Size::new(width, thumb),
			),
			grab: gfx::Rect::new(pb.right() - grab, track.y, grab, len),
			max,
		});
	}
	if hz {
		let start = inset + corner_clearance(inset, corners.bl[1], corners.bl[0]);
		let other = if v { cross } else { 0.0 };
		let end = inset + corner_clearance(inset, corners.br[1], corners.br[0]).max(other);
		let len = (pb.w - start - end).max(0.0);
		let thumb = (len * pb.w / l.scroll_width).max(24.0).min(len);
		let max = l.scroll_width - pb.w;
		let t = (n.scroll[0] / max).clamp(0.0, 1.0);
		let track = gfx::Rect::new(pb.x + start, pb.bottom() - cross, len, width);
		out[0] = Some(Bar {
			track,
			thumb: gfx::Rect::from_origin_size(
				track.origin() + gfx::Vec2::X * (t * (len - thumb)),
				gfx::Size::new(thumb, width),
			),
			grab: gfx::Rect::new(track.x, pb.bottom() - grab, len, grab),
			max,
		});
	}
	out
}

/// The scrollbars of `node` in its border-box local coordinates (see
/// [`Document::to_local`]), as input hit-tests them.
pub fn bars_local(doc: &Document, node: NodeId) -> [Option<Bar>; 2] {
	let n = doc.node(node);
	if !n.layout.has_box || n.is_text() || !Look::of_node(n).scrolls() {
		return [None; 2];
	}
	bars(doc, node, &BoxGeom::of(doc, node, gfx::Vec2::ZERO, gfx::Vec2::ZERO, doc.scale))
}
