//! Per-part paintable silhouettes: the editor grid size of each part and
//! which of its cells may hold a spot.

use std::sync::LazyLock;

use stencil_math::Vec2;
use stencil_path::Path;

use crate::{
	pattern::PatternPart,
	render::path::{parse_path, winding_contains},
};

/// One part's editor grid and outline.
#[derive(Clone, Debug)]
pub struct PartSilhouette {
	/// Grid columns.
	pub cells_x: i32,
	/// Grid rows.
	pub cells_y: i32,
	/// Horizontal offset from rendered to local outline coordinates.
	pub tx:      f32,
	/// Vertical offset from rendered to local outline coordinates.
	pub ty:      f32,
	path:        Path,
}

/// Sample points inside a cell (fractions of the cell).
const SAMPLE_OFFSETS: [Vec2; 9] = [
	Vec2::new(0.5, 0.5),
	Vec2::new(0.12, 0.12),
	Vec2::new(0.88, 0.12),
	Vec2::new(0.12, 0.88),
	Vec2::new(0.88, 0.88),
	Vec2::new(0.5, 0.12),
	Vec2::new(0.88, 0.5),
	Vec2::new(0.5, 0.88),
	Vec2::new(0.12, 0.5),
];

static TABLE: LazyLock<[PartSilhouette; 9]> = LazyLock::new(|| {
	let make = |cells_x, cells_y, tx, ty, d: &str| PartSilhouette {
		cells_x,
		cells_y,
		tx,
		ty,
		path: parse_path(d)
			.ok()
			.flatten()
			.expect("silhouette path data is valid"),
	};
	[
		make(
			22,
			18,
			0.0,
			-1.0,
			"M4 3H2V5H1V7H0V12H1V16H3V17H4V18H6V19H16V18H18V17H19V16H20V15H21V12H22V8H21V5H20V4H19V3H17V2H15V1H7V2H4V3Z",
		),
		make(22, 15, 0.0, 0.0, "M15 0V1H18V2H20V3H21V6H22V11H21V14H19V15H3V14H1V11H0V6H1V3H2V2H4V1H7V0H15Z"),
		make(13, 10, 0.0, 0.0, "M0 8V7H6V6H8V5H9V4H8V1H9V0H11V1H12V2H13V7H12V8H11V9H9V10H4V9H1V8H0Z"),
		make(8, 11, -6.0, -25.0, "M6 29V26H7V25H10V26H11V28H12V31H13V32H14V35H13V36H9V35H8V31H7V29H6Z"),
		make(
			8,
			11,
			-15.0,
			-25.0,
			"M23 29V26H22V25H19V26H18V28H17V31H16V32H15V35H16V36H20V35H21V31H22V29H23Z",
		),
		make(8, 8, -10.0, -134.0, "M10 138V134H18V138H17V140H16V142H12V140H11V138H10Z"),
		make(8, 8, -22.0, -134.0, "M22 138V134H30V138H29V140H28V142H24V140H23V138H22Z"),
		make(6, 8, 0.0, 0.0, "M0 7V4H1V2H2V1H3V0H4V2H5V3H6V7H5V8H1V7H0Z"),
		make(5, 8, 0.0, 0.0, "M1 3H0V7H1V8H4V7H5V2H4V1H3V0H2V1H1V3Z"),
	]
});

/// The silhouette of `part`.
pub fn silhouette(part: PatternPart) -> &'static PartSilhouette {
	let index = PatternPart::ALL
		.iter()
		.position(|p| *p == part)
		.expect("every part is listed");
	&TABLE[index]
}

/// The editor grid size of `part`, `(columns, rows)`.
pub fn dimensions(part: PatternPart) -> (i32, i32) {
	let s = silhouette(part);
	(s.cells_x, s.cells_y)
}

/// Whether cell `(x, y)` of `part` is paintable: any of nine sample points
/// in the cell falls inside the outline, either as rendered or shifted by
/// the part's local offset.
pub fn contains(part: PatternPart, x: i32, y: i32) -> bool {
	let s = silhouette(part);
	let (fx, fy) = (x as f32, y as f32);
	SAMPLE_OFFSETS.iter().any(|o| {
		let px = fx + o.x;
		let py = fy + o.y;
		winding_contains(&s.path, px, py) || winding_contains(&s.path, px - s.tx, py - s.ty)
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn grid_dimensions_and_paintable_cells() {
		assert_eq!(dimensions(PatternPart::Head), (22, 18));
		assert_eq!(dimensions(PatternPart::LegRl), (8, 8));
		assert_eq!(dimensions(PatternPart::EarR), (5, 8));
		// The head's middle is paintable; its top-left corner lies outside the
		// dome.
		assert!(contains(PatternPart::Head, 10, 8));
		assert!(!contains(PatternPart::Head, 0, 0));
		// Legs are drawn at rig coordinates: local cells reach the outline
		// through the part's offset.
		assert!(contains(PatternPart::LegFl, 3, 5));
		assert!(!contains(PatternPart::LegFl, 7, 0));
		// Off-grid cells never are.
		assert!(!contains(PatternPart::EarL, 40, 40));
	}
}
