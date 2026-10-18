//! The transient chrome the editor shows over the document: selection,
//! handles, guides, the stroke being drawn, previews and readouts.
//!
//! The editor fills an [`Overlay`] each frame; the renderer draws it above the
//! shapes. Page coordinates unless a field says otherwise.

use std::sync::Arc;

use glam::{DAffine2, DVec2};

use crate::{
	geom::{Path, Rect},
	model::{Color, Id, Pen, Shape},
};

/// What to draw over the document this frame.
#[derive(Clone, Debug, Default)]
pub struct Overlay {
	/// The selection's box and handles.
	pub selection: Option<Selection>,
	/// Shapes outlined as selected (each one's own frame, under the box).
	pub selected:  Vec<Id>,
	/// The shape under the pointer, outlined.
	pub hover:     Option<Id>,
	/// The shapes arrow ends would attach to, highlighted.
	pub targets:   Vec<Id>,
	/// A marquee being dragged.
	pub marquee:   Option<Rect>,
	/// A lasso being drawn (closed for display).
	pub lasso:     Vec<DVec2>,
	/// Snap guides.
	pub guides:    Vec<Guide>,
	/// The stroke being drawn.
	pub wet:       Option<Wet>,
	/// How far the stroke being drawn is faded, `0..=1`: a held stroke
	/// fades under the ghost of the figure it is about to become.
	pub wet_fade:  f32,
	/// Shapes not to draw from the document (the one being edited as text,
	/// those under a live gesture drawn from `previews`).
	pub hidden:    Vec<Id>,
	/// Shapes drawn faded (the eraser's victims, at 0.3).
	pub faded:     Vec<Id>,
	/// Shapes drawn that are not (yet) in the document: a recognition ghost,
	/// a polygon or curve draft, a shape being created.
	pub previews:  Vec<Preview>,
	/// Shapes drawn in the world at the paint depth of a document shape
	/// they stand in for (the pieces the partial eraser leaves of a hidden
	/// stroke), so what lies above it stays above.
	pub inplace:   Vec<InPlace>,
	/// The pointer's tool preview: the eraser's circle, or the nib a
	/// hovering pen or mouse would draw with.
	pub tip:       Option<Tip>,
	/// A hovering pen's shadow on the paper, under the tip.
	pub shadow:    Option<Shadow>,
	/// A shape is painted under the hovering pointer's landing point: its
	/// dot draws in the paper's color so it reads on ink of its own color.
	pub inked:     bool,
	/// A hold-to-snap progress arc at a page point, `0..=1`.
	pub progress:  Option<(DVec2, f32)>,
	/// A readout pill (size while resizing, angle while rotating).
	pub pill:      Option<Pill>,
	/// The laser pointer's fading trail and dot.
	pub laser:     Laser,
}

/// The laser pointer: never part of the document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Laser {
	/// Every trail's points, oldest first, trails one after another.
	pub points: Vec<LaserPoint>,
	/// Where each trail ends in `points` (exclusive), in order.
	pub runs:   Vec<usize>,
	/// The pointer's dot, view px (it stays under a still pointer as the
	/// camera moves; `None` while the pointer is elsewhere).
	pub dot:    Option<DVec2>,
}

/// One point of a laser trail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaserPoint {
	/// Where, page.
	pub at:   DVec2,
	/// How much of it is left, `0..=1`: opacity and width as it fades.
	pub fade: f32,
}

/// The selection box: four page corners (clockwise from the box's own
/// top-left, so rotated selections stay rotated) and which handles show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
	/// Corners, page.
	pub corners: [DVec2; 4],
	/// Show the eight resize handles.
	pub resize:  bool,
	/// Show the rotate handle.
	pub rotate:  bool,
	/// Arrow/line ends with their handles, page (two, or none).
	pub ends:    Option<[DVec2; 2]>,
	/// A curve or elbow arrow's bend handle, page.
	pub bend:    Option<DVec2>,
}

/// A snap guide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Guide {
	/// An alignment line from one page point to another.
	Line(DVec2, DVec2),
	/// An equal-gap marker: a short segment between two page points with
	/// end ticks.
	Gap(DVec2, DVec2),
}

/// A live pressure stroke: baked chunks that no longer change (shared, so
/// the renderer keeps their paths) and a tail that changes every sample.
#[derive(Clone, Debug)]
pub struct Wet {
	/// Local → page.
	pub transform: DAffine2,
	/// Color.
	pub color:     Color,
	/// Instrument (the highlighter composites the whole stroke as one
	/// translucent group, so chunk seams never darken).
	pub pen:       Pen,
	/// Finished outline chunks, local.
	pub chunks:    Vec<Arc<Path>>,
	/// The changing end, local.
	pub tail:      Path,
}

/// A shape drawn from the overlay.
#[derive(Clone, Debug)]
pub struct Preview {
	/// The shape, positioned as if it were on the page.
	pub shape: Shape,
	/// Opacity multiplier (ghosts are faint).
	pub alpha: f32,
}

/// A shape drawn where a document shape sits in paint order.
#[derive(Clone, Debug)]
pub struct InPlace {
	/// The document shape whose paint depth it takes.
	pub of:    Id,
	/// The shape, positioned as if it were on the page (its own id).
	pub shape: Shape,
}

/// Where and how big the pointer's tool would mark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tip {
	/// Center, page.
	pub at:     DVec2,
	/// Radius, page.
	pub radius: f64,
	/// What it previews.
	pub kind:   TipKind,
}

/// What a [`Tip`] previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipKind {
	/// The eraser's circle.
	Eraser,
	/// A round pen nib in its ink color.
	Nib(Color),
	/// The highlighter's chisel in its color.
	Marker(Color),
}

/// A hovering pen's shadow on the paper, cast as if lit from straight
/// above: its silhouette lies from the nib along the way it leans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
	/// Where the nib would land, page.
	pub at:   DVec2,
	/// The lean ([`lean`]): view-space direction from the nib to the
	/// barrel, length the sine of the tilt from upright.
	pub lean: DVec2,
	/// Whose silhouette it is.
	pub tool: Instrument,
}

/// The instrument a [`Shadow`] is the silhouette of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instrument {
	/// A pen: a slim barrel with a pointed tip.
	Pen,
	/// The highlighter: a wide marker with a chisel tip.
	Marker,
	/// A pen's eraser end: a blunt barrel.
	Eraser,
	/// Anything else (laser, lasso): a plain pencil.
	Pencil,
}

/// The steepest tilt read, degrees: ±90 (flat) has no tangent.
const MAX_TILT: f32 = 89.5;

/// How a pen tilted `[tiltX, tiltY]` degrees leans, as a view-space vector
/// from the nib toward its top.
///
/// DOM convention: positive tiltX leans its top toward +x, tiltY toward
/// +y; 0, 0 is upright. The vector is zero upright, its
/// length the sine of the angle from upright (`1` flat). Inverts
/// `tan tiltX = cos azimuth / tan altitude`,
/// `tan tiltY = sin azimuth / tan altitude`.
#[must_use]
pub fn lean(tilt: [f32; 2]) -> DVec2 {
	let [x, y] = tilt.map(|t| f64::from(t.clamp(-MAX_TILT, MAX_TILT)).to_radians().tan());
	// (tan tiltX, tan tiltY) = cot altitude · (cos, sin) azimuth: its
	// length is the tangent of the tilt from upright, so its sine is
	// length / √(1 + length²).
	let t = DVec2::new(x, y);
	if !t.is_finite() {
		return DVec2::ZERO;
	}
	t / (1.0 + t.length_squared()).sqrt()
}

/// A small readout next to a gesture.
#[derive(Clone, Debug, PartialEq)]
pub struct Pill {
	/// Text, as `"240 × 120"` or `"45°"`.
	pub text: String,
	/// Where, in view px (the pill's center).
	pub at:   DVec2,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lean_points_where_the_pen_tops_and_grows_with_the_tilt() {
		assert_eq!(lean([0.0, 0.0]), DVec2::ZERO, "upright casts no lean");
		assert_eq!(lean([f32::NAN, 0.0]), DVec2::ZERO);
		let right_down = lean([40.0, 30.0]);
		assert!(right_down.x > 0.0 && right_down.y > 0.0, "{right_down}");
		let left = lean([-55.0, 10.0]);
		assert!(left.x < 0.0 && left.y > 0.0 && left.x.abs() > left.y.abs(), "{left}");
		// One axis alone: the lean's length is the tilt's sine.
		assert!((lean([0.0, 60.0]) - DVec2::new(0.0, 60f64.to_radians().sin())).length() < 1e-6);
		let mut last = 0.0;
		for t in (5..=90).step_by(5) {
			let len = lean([t as f32, t as f32 * 0.5]).length();
			assert!(len > last && len <= 1.0, "{t}°: {len}");
			last = len;
		}
		assert!(lean([90.0, 0.0]).x > 0.999, "flat is a full lean");
	}
}
