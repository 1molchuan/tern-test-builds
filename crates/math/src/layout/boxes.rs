//! Boxes: width, height and depth plus the painted items inside, positioned
//! in the box's own coordinates (x right, y down, baseline at `y = 0`).

use stencil_color::Rgba8;

use crate::font::font;

/// An axis-aligned rectangle; `y` is the top edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
	pub x:      f32,
	pub y:      f32,
	pub width:  f32,
	pub height: f32,
}

/// Something painted.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Item {
	/// A glyph with its origin at (`x`, `y`), drawn `scale` em tall.
	Glyph { glyph: u16, x: f32, y: f32, scale: f32, color: Option<Rgba8> },
	/// A filled rule.
	Rule { rect: Rect, color: Option<Rgba8> },
	/// A box background, painted beneath everything else.
	Background { rect: Rect, color: Rgba8 },
	/// A stroked box frame; `rect` is the stroke's center line.
	Frame { rect: Rect, stroke: f32, color: Option<Rgba8> },
	/// A stroked straight line from `from` to `to` (`(x, y)` pairs).
	Line { from: (f32, f32), to: (f32, f32), stroke: f32, color: Option<Rgba8> },
}

impl Item {
	fn translate(&mut self, dx: f32, dy: f32) {
		match self {
			Self::Glyph { x, y, .. } => {
				*x += dx;
				*y += dy;
			},
			Self::Rule { rect, .. } | Self::Background { rect, .. } | Self::Frame { rect, .. } => {
				rect.x += dx;
				rect.y += dy;
			},
			Self::Line { from, to, .. } => {
				for point in [from, to] {
					point.0 += dx;
					point.1 += dy;
				}
			},
		}
	}
}

/// A laid-out box.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct MathBox {
	pub width:  f32,
	/// Extent above the baseline.
	pub height: f32,
	/// Extent below the baseline.
	pub depth:  f32,
	pub items:  Vec<Item>,
}

impl MathBox {
	/// Empty horizontal space.
	pub fn kern(width: f32) -> Self {
		Self { width, ..Self::default() }
	}

	/// One glyph at `scale` em: its advance and its exact ink height and
	/// depth.
	pub fn glyph(glyph: u16, scale: f32, color: Option<Rgba8>) -> Self {
		let font = font();
		let bounds = font.bounds(glyph);
		Self {
			width:  font.advance(glyph) * scale,
			height: bounds.y_max * scale,
			depth:  -bounds.y_min * scale,
			items:  vec![Item::Glyph { glyph, x: 0.0, y: 0.0, scale, color }],
		}
	}

	/// A filled rule `width` wide from `height` above to `depth` below the
	/// baseline.
	pub fn rule(width: f32, height: f32, depth: f32, color: Option<Rgba8>) -> Self {
		Self {
			width,
			height,
			depth,
			items: vec![Item::Rule {
				rect: Rect { x: 0.0, y: -height, width, height: height + depth },
				color,
			}],
		}
	}

	/// Paints `child` with its origin at (`x`, `y`); extents stay as they
	/// are.
	pub fn place(&mut self, child: Self, x: f32, y: f32) {
		self.items.extend(child.items.into_iter().map(|mut item| {
			item.translate(x, y);
			item
		}));
	}

	/// Places `child` with its origin at (`x`, `y`) and grows the extents to
	/// cover its box (the width only to the right).
	pub fn include(&mut self, child: Self, x: f32, y: f32) {
		self.width = self.width.max(x + child.width);
		self.height = self.height.max(child.height - y);
		self.depth = self.depth.max(child.depth + y);
		self.place(child, x, y);
	}

	/// Appends `child` on the baseline after the current width.
	pub fn append(&mut self, child: Self) {
		let x = self.width;
		self.width += child.width;
		self.height = self.height.max(child.height);
		self.depth = self.depth.max(child.depth);
		self.place(child, x, 0.0);
	}

	/// Moves the content down by `dy` (up for negative), keeping the
	/// baseline.
	pub fn shift_down(&mut self, dy: f32) {
		for item in &mut self.items {
			item.translate(0.0, dy);
		}
		self.height -= dy;
		self.depth += dy;
	}

	/// The leftmost and rightmost ink of the painted items; `None` when
	/// nothing is painted.
	pub fn ink_x(&self) -> Option<(f32, f32)> {
		let font = font();
		self
			.items
			.iter()
			.map(|item| match *item {
				Item::Glyph { glyph, x, scale, .. } => {
					let bounds = font.bounds(glyph);
					(x + bounds.x_min * scale, x + bounds.x_max * scale)
				},
				Item::Rule { rect, .. } | Item::Background { rect, .. } => {
					(rect.x, rect.x + rect.width)
				},
				Item::Frame { rect, stroke, .. } => {
					(rect.x - stroke / 2.0, rect.x + rect.width + stroke / 2.0)
				},
				Item::Line { from, to, stroke, .. } => {
					(from.0.min(to.0) - stroke / 2.0, from.0.max(to.0) + stroke / 2.0)
				},
			})
			.reduce(|(l0, r0), (l1, r1)| (l0.min(l1), r0.max(r1)))
	}

	/// Shifts the box vertically so it is centered on the math axis at
	/// `axis` above the baseline.
	pub fn center_on(&mut self, axis: f32) {
		self.shift_down((self.height - self.depth) / 2.0 - axis);
	}
}
