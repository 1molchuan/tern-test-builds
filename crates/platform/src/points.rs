//! The host's own geometry: view points in the `f64` the OS APIs speak (top-
//! left origin). The public API speaks [`stencil_geom`]'s `f32` logical px;
//! these convert at that boundary (`as f32` out, exact `f64::from` in).

use stencil_geom::{Point, Rect, Size};

/// Width and height in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size64 {
	/// Horizontal extent in points.
	pub width:  f64,
	/// Vertical extent in points.
	pub height: f64,
}

/// A position in view points, origin at the top-left corner of the view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point64 {
	/// Distance from the left edge.
	pub x: f64,
	/// Distance from the top edge.
	pub y: f64,
}

/// An axis-aligned rectangle in view points (top-left origin).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect64 {
	/// Left edge.
	pub x:      f64,
	/// Top edge.
	pub y:      f64,
	/// Width.
	pub width:  f64,
	/// Height.
	pub height: f64,
}

impl Rect64 {
	/// Whether `p` lies within (left and top edges in, right and bottom out).
	pub fn contains(self, p: Point64) -> bool {
		(self.x..self.x + self.width).contains(&p.x) && (self.y..self.y + self.height).contains(&p.y)
	}

	/// The middle.
	pub fn center(self) -> Point64 {
		Point64 { x: self.x + self.width / 2.0, y: self.y + self.height / 2.0 }
	}
}

impl From<Size64> for Size {
	fn from(s: Size64) -> Self {
		Self { w: s.width as f32, h: s.height as f32 }
	}
}

impl From<Size> for Size64 {
	fn from(s: Size) -> Self {
		Self { width: f64::from(s.w), height: f64::from(s.h) }
	}
}

impl From<Point64> for Point {
	fn from(p: Point64) -> Self {
		Self { x: p.x as f32, y: p.y as f32 }
	}
}

impl From<Point> for Point64 {
	fn from(p: Point) -> Self {
		Self { x: f64::from(p.x), y: f64::from(p.y) }
	}
}

impl From<Rect64> for Rect {
	fn from(r: Rect64) -> Self {
		Self { x: r.x as f32, y: r.y as f32, w: r.width as f32, h: r.height as f32 }
	}
}

impl From<Rect> for Rect64 {
	fn from(r: Rect) -> Self {
		Self {
			x:      f64::from(r.x),
			y:      f64::from(r.y),
			width:  f64::from(r.w),
			height: f64::from(r.h),
		}
	}
}
