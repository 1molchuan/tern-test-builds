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
	/// The shape an arrow end would attach to, highlighted.
	pub target:    Option<Id>,
	/// A marquee being dragged.
	pub marquee:   Option<Rect>,
	/// A lasso being drawn (closed for display).
	pub lasso:     Vec<DVec2>,
	/// Snap guides.
	pub guides:    Vec<Guide>,
	/// The stroke being drawn.
	pub wet:       Option<Wet>,
	/// Shapes not to draw from the document (the one being edited as text,
	/// those under a live gesture drawn from `previews`).
	pub hidden:    Vec<Id>,
	/// Shapes drawn faded (the eraser's victims, at 0.3).
	pub faded:     Vec<Id>,
	/// Shapes drawn that are not (yet) in the document: a recognition ghost,
	/// a polygon or curve draft, a shape being created.
	pub previews:  Vec<Preview>,
	/// The eraser's circle (page center, page radius).
	pub eraser:    Option<(DVec2, f64)>,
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

/// A small readout next to a gesture.
#[derive(Clone, Debug, PartialEq)]
pub struct Pill {
	/// Text, as `"240 × 120"` or `"45°"`.
	pub text: String,
	/// Where, in view px (the pill's center).
	pub at:   DVec2,
}
