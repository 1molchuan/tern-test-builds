//! The pet's own geometry: screen and view points in `f64`, so its motion,
//! placement and drawing math keeps the precision of the Swift original.
//!
//! The platform speaks `f32` logical px ([`stencil_platform::Point`] and
//! friends); these convert where a value crosses that API (`as f32` out,
//! exact `f64::from` in).

/// A position in points (screen or view, top-left origin, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
	/// Distance from the left edge.
	pub x: f64,
	/// Distance from the top edge.
	pub y: f64,
}

/// Width and height in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
	/// Horizontal extent.
	pub width:  f64,
	/// Vertical extent.
	pub height: f64,
}

/// An axis-aligned rectangle in points (top-left origin, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
	/// Left edge.
	pub x:      f64,
	/// Top edge.
	pub y:      f64,
	/// Width.
	pub width:  f64,
	/// Height.
	pub height: f64,
}

impl From<Point> for stencil_platform::Point {
	fn from(p: Point) -> Self {
		Self { x: p.x as f32, y: p.y as f32 }
	}
}

impl From<stencil_platform::Point> for Point {
	fn from(p: stencil_platform::Point) -> Self {
		Self { x: f64::from(p.x), y: f64::from(p.y) }
	}
}

impl From<Size> for stencil_platform::Size {
	fn from(s: Size) -> Self {
		Self { w: s.width as f32, h: s.height as f32 }
	}
}

impl From<stencil_platform::Size> for Size {
	fn from(s: stencil_platform::Size) -> Self {
		Self { width: f64::from(s.w), height: f64::from(s.h) }
	}
}

impl From<Rect> for stencil_platform::Rect {
	fn from(r: Rect) -> Self {
		Self { x: r.x as f32, y: r.y as f32, w: r.width as f32, h: r.height as f32 }
	}
}

impl From<stencil_platform::Rect> for Rect {
	fn from(r: stencil_platform::Rect) -> Self {
		Self {
			x:      f64::from(r.x),
			y:      f64::from(r.y),
			width:  f64::from(r.w),
			height: f64::from(r.h),
		}
	}
}
