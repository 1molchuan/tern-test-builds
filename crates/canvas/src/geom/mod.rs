//! Pure geometry per shape kind, in the shape's local space.
//!
//! Everything here is a function of one [`Shape`] record (and the
//! document's [`Look`]): the renderer, the SVG exporter, hit testing and
//! snapping all read the same [`Outline`]s, frames and routes, so what is
//! drawn is what is hit.

use glam::{DAffine2, DVec2};

use crate::model::{Bind, Color, Dash, Form, Look, Shape};

mod arrow;
pub mod flatten;
mod shape;
pub mod sketch;
#[cfg(test)]
mod tests;

pub use arrow::{arrow_label_at, control, default_bend, head_size, label_box, route};
use shape::ellipse_path;

/// The highlighter's group opacity ([`Outline::alpha`] of highlighter ink;
/// the wet stroke composites with it too).
pub const HIGHLIGHTER_ALPHA: f32 = 0.38;

/// An axis-aligned rectangle in page or local units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
	/// Left.
	pub x: f64,
	/// Top.
	pub y: f64,
	/// Width, never negative.
	pub w: f64,
	/// Height, never negative.
	pub h: f64,
}

impl Rect {
	/// A rectangle from its corner and size (a negative size flips the
	/// corner, so the result is normalized).
	#[must_use]
	pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
		Self { x: x.min(x + w), y: y.min(y + h), w: w.abs(), h: h.abs() }
	}

	/// The smallest rectangle holding every point; `None` for none.
	pub fn from_points(points: impl IntoIterator<Item = DVec2>) -> Option<Self> {
		let mut points = points.into_iter();
		let first = points.next()?;
		let (min, max) = points.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
		Some(Self { x: min.x, y: min.y, w: max.x - min.x, h: max.y - min.y })
	}

	/// Top-left corner.
	#[must_use]
	pub const fn min(&self) -> DVec2 {
		DVec2::new(self.x, self.y)
	}

	/// Bottom-right corner.
	#[must_use]
	pub fn max(&self) -> DVec2 {
		DVec2::new(self.x + self.w, self.y + self.h)
	}

	/// Center.
	#[must_use]
	pub fn center(&self) -> DVec2 {
		DVec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
	}

	/// Corners clockwise from the top-left.
	#[must_use]
	pub fn corners(&self) -> [DVec2; 4] {
		let (lo, hi) = (self.min(), self.max());
		[lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)]
	}

	/// Both rectangles' bounds.
	#[must_use]
	pub fn union(&self, other: &Self) -> Self {
		let (lo, hi) = (self.min().min(other.min()), self.max().max(other.max()));
		Self { x: lo.x, y: lo.y, w: hi.x - lo.x, h: hi.y - lo.y }
	}

	/// Whether the rectangles overlap or touch.
	#[must_use]
	pub fn intersects(&self, other: &Self) -> bool {
		self.x <= other.x + other.w
			&& other.x <= self.x + self.w
			&& self.y <= other.y + other.h
			&& other.y <= self.y + self.h
	}

	/// Whether `p` is inside or on the edge.
	#[must_use]
	pub fn contains(&self, p: DVec2) -> bool {
		p.x >= self.x && p.y >= self.y && p.x <= self.x + self.w && p.y <= self.y + self.h
	}

	/// Whether `other` lies entirely inside.
	#[must_use]
	pub fn contains_rect(&self, other: &Self) -> bool {
		self.contains(other.min()) && self.contains(other.max())
	}

	/// Grown by `d` on every side (shrunk for a negative `d`, never below
	/// zero size).
	#[must_use]
	pub fn inflate(&self, d: f64) -> Self {
		let (w, h) = ((self.w + 2.0 * d).max(0.0), (self.h + 2.0 * d).max(0.0));
		Self { x: self.center().x - w * 0.5, y: self.center().y - h * 0.5, w, h }
	}

	/// The bounds of this rectangle's corners under `m`.
	#[must_use]
	pub fn transform(&self, m: &DAffine2) -> Self {
		Self::from_points(self.corners().map(|c| m.transform_point2(c))).unwrap_or_default()
	}
}

/// One path element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum El {
	/// Start a contour.
	Move(DVec2),
	/// A straight segment.
	Line(DVec2),
	/// A quadratic Bézier: control, end.
	Quad(DVec2, DVec2),
	/// A cubic Bézier: two controls, end.
	Cubic(DVec2, DVec2, DVec2),
	/// Close the contour.
	Close,
}

/// A vector path in a shape's local units; the renderer turns it into a
/// `gfx::Path`, the SVG exporter into path data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
	/// The elements, in order.
	pub els: Vec<El>,
}

impl Path {
	/// Starts a contour at `p`.
	pub fn move_to(&mut self, p: DVec2) -> &mut Self {
		self.els.push(El::Move(p));
		self
	}

	/// A segment to `p`.
	pub fn line_to(&mut self, p: DVec2) -> &mut Self {
		self.els.push(El::Line(p));
		self
	}

	/// A quadratic to `p` through control `c`.
	pub fn quad_to(&mut self, c: DVec2, p: DVec2) -> &mut Self {
		self.els.push(El::Quad(c, p));
		self
	}

	/// A cubic to `p` through controls `c1`, `c2`.
	pub fn cubic_to(&mut self, c1: DVec2, c2: DVec2, p: DVec2) -> &mut Self {
		self.els.push(El::Cubic(c1, c2, p));
		self
	}

	/// Closes the contour.
	pub fn close(&mut self) -> &mut Self {
		self.els.push(El::Close);
		self
	}

	/// A polyline through `points`, closed when asked.
	#[must_use]
	pub fn polyline(points: &[DVec2], closed: bool) -> Self {
		let mut path = Self { els: Vec::with_capacity(points.len() + 1) };
		for (i, &p) in points.iter().enumerate() {
			path
				.els
				.push(if i == 0 { El::Move(p) } else { El::Line(p) });
		}
		if closed && !points.is_empty() {
			path.els.push(El::Close);
		}
		path
	}

	/// Whether there is nothing to draw.
	#[must_use]
	pub const fn is_empty(&self) -> bool {
		self.els.is_empty()
	}

	/// Bounds of every point and control point; `None` when empty.
	#[must_use]
	pub fn bounds(&self) -> Option<Rect> {
		Rect::from_points(self.els.iter().flat_map(|el| {
			let points: [Option<DVec2>; 3] = match *el {
				El::Move(p) | El::Line(p) => [Some(p), None, None],
				El::Quad(c, p) => [Some(c), Some(p), None],
				El::Cubic(a, b, p) => [Some(a), Some(b), Some(p)],
				El::Close => [None; 3],
			};
			points.into_iter().flatten()
		}))
	}
}

/// How a part ends its open contours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cap {
	/// Square at the end point.
	Butt,
	/// A half disc (joins are round too).
	#[default]
	Round,
}

/// How one [`Part`] is painted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
	/// Fill the path (nonzero winding).
	Fill(Color),
	/// Stroke the path.
	Stroke {
		/// Color.
		color: Color,
		/// Width in local units.
		width: f32,
		/// Dash pattern (scaled by `width`).
		dash:  Dash,
		/// Caps and joins.
		cap:   Cap,
	},
}

/// How a shape composites over what is under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Blend {
	/// Over.
	#[default]
	Normal,
	/// Multiply (highlighter ink; screen in dark themes).
	Multiply,
}

/// One painted piece of a shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
	/// The geometry, local.
	pub path:  Path,
	/// How it is painted.
	pub paint: Paint,
}

/// Everything a shape paints except its text, back to front, local.
///
/// The parts composite as one group: `alpha` and `blend` apply to the
/// group, so overlapping parts of one translucent shape do not darken
/// each other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
	/// The parts, back to front.
	pub parts: Vec<Part>,
	/// Group opacity on top of the shape's own (the highlighter's 0.38).
	pub alpha: f32,
	/// Group blend.
	pub blend: Blend,
}

/// Where a point hit a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hit {
	/// On the outline or stroke (within the tolerance).
	Edge,
	/// Inside a filled or labelled area.
	Inside,
}

/// The shape's geometric box, local, without stroke width: what selection
/// chrome, snapping and alignment use. Empty for groups (their frame is
/// their children's).
#[must_use]
pub fn frame(shape: &Shape) -> Rect {
	shape::frame(shape)
}

/// Everything the shape may paint, local: the frame grown by stroke widths,
/// arrowheads, ink width and arrow labels. Used for culling and the spatial
/// index, so it may be loose but never too small.
#[must_use]
pub fn bounds(shape: &Shape) -> Rect {
	shape::bounds(shape)
}

/// The shape's painted parts in `look`.
#[must_use]
pub fn outline(shape: &Shape, look: Look) -> Outline {
	shape::outline(shape, look)
}

/// Whether local point `p` hits the shape, with `tolerance` in local units
/// around strokes; `None` for a miss.
///
/// Strokes hit within `tolerance` plus half their width ([`Hit::Edge`]);
/// ink within `size/2 + tolerance` of its centerline; lines and arrows along
/// their route and heads (a filled head's inside counts as edge). The inside
/// hits ([`Hit::Inside`]) only where the old engines counted it: filled or
/// labelled geos and polygons, filled closed curves, text, images and arrow
/// label chips. Hollow unlabelled shapes hit on their edge only.
#[must_use]
pub fn hit(shape: &Shape, p: DVec2, tolerance: f64) -> Option<Hit> {
	shape::hit(shape, p, tolerance)
}

/// Whether the shape's geometry touches or lies inside the closed local
/// polygon `area` (a marquee's corners or a lasso).
///
/// Brush selection asks this: bounding boxes alone do not count. An area
/// wholly inside a shape
/// touches it only where [`hit`] would report [`Hit::Inside`] there.
#[must_use]
pub fn touches(shape: &Shape, area: &[DVec2]) -> bool {
	shape::touches(shape, area)
}

/// Whether the closed local polygon `area` (a lasso) holds most of the
/// shape's geometry, by length: what a lasso captures, so a loop that
/// merely crosses a shape leaves it out.
#[must_use]
pub fn enclosed(shape: &Shape, area: &[DVec2]) -> bool {
	shape::enclosed(shape, area)
}

/// Whether the local segment `a`–`b` passes within `radius` of the shape's
/// painted geometry (the eraser).
#[must_use]
pub fn crossed(shape: &Shape, a: DVec2, b: DVec2, radius: f64) -> bool {
	shape::crossed(shape, a, b, radius)
}

/// The local box a shape's label or text lays out in (inside its padding);
/// `None` for kinds without text.
#[must_use]
pub fn text_box(shape: &Shape) -> Option<Rect> {
	shape::text_box(shape)
}

/// A [`Form`]'s painted geometry in its `w`×`h` box, flattened: its outline
/// (open for the open forms), then a cylinder's rim.
#[must_use]
pub fn form_contours(form: Form, w: f64, h: f64) -> Vec<flatten::Polyline> {
	shape::form_contours(form, w, h)
}

/// The `w`×`h` box with corners rounded by `radius`, flattened (a
/// [`Form::Pill`] rounds by half its shorter side).
#[must_use]
pub fn rounded_contours(w: f64, h: f64, radius: f64) -> Vec<flatten::Polyline> {
	flatten::flatten(&shape::rounded_path(w, h, radius), 0.1)
}

/// Whether arrows may attach to the shape.
#[must_use]
pub const fn can_bind(shape: &Shape) -> bool {
	shape::can_bind(shape)
}

/// The attachment an arrow end dropped at local point `p` on `target`
/// takes: near the center an imprecise one (aimed at the outline), else
/// pinned where it landed. `zoom` keeps the center zone screen-sized.
#[must_use]
pub fn bind_at(target: &Shape, p: DVec2, zoom: f64) -> (DVec2, bool) {
	shape::bind_at(target, p, zoom)
}

/// Where a bound arrow end sits on `target`, local to the target.
///
/// The anchor itself when precise, else `gap` past where the line from the
/// anchor toward `toward` (target-local) leaves the target's outline (at
/// most half the way to `toward`).
#[must_use]
pub fn bind_point(target: &Shape, bind: &Bind, toward: DVec2, gap: f64) -> DVec2 {
	shape::bind_point(target, bind, toward, gap)
}

/// The gap an arrow `width` wide keeps between its imprecisely bound end
/// and `target`'s outline: a little air beyond half of both strokes, so a
/// head never sits on the shape's border.
#[must_use]
pub fn bind_gap(target: &Shape, width: f32) -> f64 {
	shape::bind_gap(target, width)
}
