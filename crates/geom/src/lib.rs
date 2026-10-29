//! The geometry vocabulary Stencil's host, renderer and document share,
//! defined once: a [`Point`], a [`Size`] and an axis-aligned [`Rect`] in
//! logical (CSS) px, top-left origin, y down. Plain `f32` data; a host whose
//! OS speaks `f64` points converts at its boundary.

/// A position in logical px.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Point {
	/// Distance from the left edge.
	pub x: f32,
	/// Distance from the top edge.
	pub y: f32,
}

impl Point {
	/// The origin.
	pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

	/// Point at `(x, y)`.
	pub const fn new(x: f32, y: f32) -> Self {
		Self { x, y }
	}
}

/// A width and height in logical px.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Size {
	/// Horizontal extent.
	pub w: f32,
	/// Vertical extent.
	pub h: f32,
}

impl Size {
	/// No extent.
	pub const ZERO: Self = Self { w: 0.0, h: 0.0 };

	/// Size of `w` by `h`.
	pub const fn new(w: f32, h: f32) -> Self {
		Self { w, h }
	}

	/// True when the size covers no area.
	pub fn is_empty(&self) -> bool {
		self.w <= 0.0 || self.h <= 0.0
	}
}

/// Axis-aligned rectangle in logical px.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Rect {
	/// Left edge.
	pub x: f32,
	/// Top edge.
	pub y: f32,
	/// Width.
	pub w: f32,
	/// Height.
	pub h: f32,
}

impl Rect {
	/// Rectangle from origin and size.
	pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
		Self { x, y, w, h }
	}

	/// Top-left corner.
	pub const fn origin(&self) -> Point {
		Point { x: self.x, y: self.y }
	}

	/// Width and height.
	pub const fn size(&self) -> Size {
		Size { w: self.w, h: self.h }
	}

	/// Right edge.
	pub fn right(&self) -> f32 {
		self.x + self.w
	}

	/// Bottom edge.
	pub fn bottom(&self) -> f32 {
		self.y + self.h
	}

	/// True when the rectangle covers no area.
	pub fn is_empty(&self) -> bool {
		self.w <= 0.0 || self.h <= 0.0
	}

	/// Overlap of two rectangles (empty with zero size when disjoint).
	pub fn intersect(&self, o: &Self) -> Self {
		let x = self.x.max(o.x);
		let y = self.y.max(o.y);
		let r = self.right().min(o.right());
		let b = self.bottom().min(o.bottom());
		Self { x, y, w: (r - x).max(0.0), h: (b - y).max(0.0) }
	}

	/// Smallest rectangle containing both.
	pub fn union(&self, o: &Self) -> Self {
		let x = self.x.min(o.x);
		let y = self.y.min(o.y);
		Self { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
	}

	/// Rectangle grown by `d` on every side (shrunk when negative).
	pub fn outset(&self, d: f32) -> Self {
		Self { x: self.x - d, y: self.y - d, w: self.w + 2.0 * d, h: self.h + 2.0 * d }
	}

	/// Rectangle moved by `(dx, dy)`.
	pub fn translate(&self, dx: f32, dy: f32) -> Self {
		Self { x: self.x + dx, y: self.y + dy, ..*self }
	}

	/// True when the rectangles overlap with positive area.
	pub fn intersects(&self, o: &Self) -> bool {
		self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
	}
}
