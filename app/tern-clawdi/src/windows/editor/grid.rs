//! The paint grid: one painted node showing the selected part's cells,
//! 22 px squares 1 px apart inside a 2 px margin, and the hit test that
//! maps a pointer to a cell.

use stencil_color::Rgba;
use stencil_ui::{
	PaintCx, Painted,
	gfx::{Paint, Radii, Rect, Size, Vec2},
};

use super::model::CellLook;

/// Side of a cell in CSS px.
pub const CELL: f32 = 22.0;
/// Gap between cells.
pub const GAP: f32 = 1.0;
/// Margin around the cells.
pub const MARGIN: f32 = 2.0;
/// Opacity of cells outside the part's silhouette.
const DIMMED: f32 = 0.35;
/// Cell hairline: gray at 35 %.
const LINE: Rgba = Rgba::new(0.5, 0.5, 0.5, 0.35);

/// What the grid shows: the part's cells, row by row; the grid node's
/// content.
#[derive(Clone, Debug, PartialEq)]
pub struct GridLook {
	/// Columns.
	pub columns: i32,
	/// Rows.
	pub rows:    i32,
	/// `columns * rows` cells, top row first.
	pub cells:   Vec<CellLook>,
}

impl GridLook {
	/// The grid node's size in CSS px.
	pub fn size(&self) -> Size {
		Size::new(extent(self.columns), extent(self.rows))
	}
}

impl Painted for GridLook {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let origin = cx.content.raw();
		for (index, cell) in self.cells.iter().enumerate() {
			let index = i32::try_from(index).unwrap_or(i32::MAX);
			let (x, y) = (index % self.columns.max(1), index / self.columns.max(1));
			let rect = Rect::from_origin_size(
				origin.origin() + Vec2::new(offset(x), offset(y)),
				Size::new(CELL, CELL),
			);
			let opacity = if cell.paintable { 1.0 } else { DIMMED };
			let fill = Rgba::from(cell.color).with_alpha(cell.alpha * opacity);
			cx.scene.fill(rect, Radii::ZERO, &Paint::Solid(fill));
			// Painted cells show their true color; only empty ones get the
			// cell outline.
			if cell.alpha < 1.0 {
				cx.scene
					.ring(rect, Radii::ZERO, 1.0, &Paint::Solid(LINE.fade(opacity)));
			}
		}
	}
}

/// The left (or top) edge of cell `index`, from the node's content box.
fn offset(index: i32) -> f32 {
	MARGIN + index as f32 * (CELL + GAP)
}

/// The width (or height) of `count` cells with margins.
fn extent(count: i32) -> f32 {
	2.0 * MARGIN + count as f32 * CELL + (count - 1).max(0) as f32 * GAP
}

/// The cell under the point (`dx`, `dy`) px from the grid node's top-left
/// corner, when it is on the grid (a gap belongs to the cell before it).
pub fn cell_at(dx: f32, dy: f32, columns: i32, rows: i32) -> Option<(i32, i32)> {
	let index = |d: f32, count: i32| {
		let i = ((d - MARGIN) / (CELL + GAP)).floor();
		(i >= 0.0 && i < count as f32).then_some(i as i32)
	};
	Some((index(dx, columns)?, index(dy, rows)?))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn points_map_to_cells_and_gaps_to_the_cell_before() {
		assert_eq!(cell_at(2.0, 2.0, 22, 18), Some((0, 0)));
		assert_eq!(cell_at(24.5, 2.0, 22, 18), Some((0, 0)));
		assert_eq!(cell_at(25.0, 48.0, 22, 18), Some((1, 2)));
		assert_eq!(cell_at(1.0, 5.0, 22, 18), None);
		assert_eq!(cell_at(2.0 + 22.0 * 23.0, 5.0, 22, 18), None);
		assert_eq!(cell_at(5.0, 2.0 + 18.0 * 23.0, 22, 18), None);
	}

	#[test]
	fn the_node_fits_its_cells() {
		let look = GridLook { columns: 22, rows: 18, cells: Vec::new() };
		assert_eq!(look.size(), Size::new(4.0 + 22.0 * 22.0 + 21.0, 4.0 + 18.0 * 22.0 + 17.0));
	}
}
