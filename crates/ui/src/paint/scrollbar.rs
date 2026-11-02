//! Overlay scrollbar geometry, shared by paint (drawing the thumbs) and
//! input (hovering and dragging them).
//!
//! A scroll container shows a thumb along each axis it scrolls and
//! overflows, [`THUMB`] wide and [`THUMB_INSET`] off its padding edge,
//! clear of rounded corners and of the other axis's thumb. Thumbs show
//! after a scroll ([`SCROLLBAR_HOLD`], then fade over [`SCROLLBAR_FADE`])
//! and while the pointer is over one's [`GRAB`] band or drags it.

use super::{convert, geometry::BoxGeom, look::Look};
use crate::{
	Document, NodeId,
	css::{Keyword, Property},
	gfx,
};

/// Width of the overlay scrollbar thumb, CSS px.
pub(super) const THUMB: f32 = 6.0;
/// Gap between the thumb and the container edge.
const THUMB_INSET: f32 = 2.0;
/// How far in from its edge a scrollbar takes the pointer (hover, press),
/// CSS px: wider than the thumb so it is easy to hit.
pub const GRAB: f32 = 12.0;
/// Scrollbar stays fully visible this long after a scroll (ms).
pub(super) const SCROLLBAR_HOLD: f64 = 1000.0;
/// Then fades out over this long (ms).
pub(super) const SCROLLBAR_FADE: f64 = 300.0;

/// One axis's overlay scrollbar, in the coordinates of the box geometry it
/// was laid out from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
	/// The strip the thumb runs along (thumb-wide).
	pub track: gfx::Rect,
	/// The thumb.
	pub thumb: gfx::Rect,
	/// Where the pointer takes the bar: the track widened to [`GRAB`] from
	/// the container's edge.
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
/// corner so its outer side (`THUMB_INSET` off that edge) clears the curve.
/// `across` is the corner radius across the thumb, `along` the one along it.
fn corner_clearance(across: f32, along: f32) -> f32 {
	if across <= THUMB_INSET || along <= 0.0 {
		return 0.0;
	}
	let k = (across - THUMB_INSET) / across;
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
	let cross = THUMB + THUMB_INSET;
	let mut out = [None; 2];
	if v {
		let start = THUMB_INSET + corner_clearance(corners.tr[0], corners.tr[1]);
		let end = THUMB_INSET
			+ corner_clearance(corners.br[0], corners.br[1]).max(if hz { cross } else { 0.0 });
		let len = (pb.h - start - end).max(0.0);
		let thumb = (len * pb.h / l.scroll_height).max(24.0).min(len);
		let max = l.scroll_height - pb.h;
		let t = (n.scroll[1] / max).clamp(0.0, 1.0);
		let track = gfx::Rect::new(pb.right() - cross, pb.y + start, THUMB, len);
		out[1] = Some(Bar {
			track,
			thumb: gfx::Rect::new(track.x, track.y + t * (len - thumb), THUMB, thumb),
			grab: gfx::Rect::new(pb.right() - GRAB, track.y, GRAB, len),
			max,
		});
	}
	if hz {
		let start = THUMB_INSET + corner_clearance(corners.bl[1], corners.bl[0]);
		let end = THUMB_INSET
			+ corner_clearance(corners.br[1], corners.br[0]).max(if v { cross } else { 0.0 });
		let len = (pb.w - start - end).max(0.0);
		let thumb = (len * pb.w / l.scroll_width).max(24.0).min(len);
		let max = l.scroll_width - pb.w;
		let t = (n.scroll[0] / max).clamp(0.0, 1.0);
		let track = gfx::Rect::new(pb.x + start, pb.bottom() - cross, len, THUMB);
		out[0] = Some(Bar {
			track,
			thumb: gfx::Rect::new(track.x + t * (len - thumb), track.y, thumb, THUMB),
			grab: gfx::Rect::new(track.x, pb.bottom() - GRAB, len, GRAB),
			max,
		});
	}
	out
}

/// The scrollbars of `node` in its border-box local coordinates (see
/// [`Document::to_local`]), as input hit-tests them.
pub fn bars_local(doc: &Document, node: NodeId) -> [Option<Bar>; 2] {
	let n = doc.node(node);
	if !n.layout.has_box || n.is_text() || !Look::of_node(n).scroll.contains(&true) {
		return [None; 2];
	}
	bars(doc, node, &BoxGeom::of(doc, node, [0.0; 2], [0.0; 2]))
}
