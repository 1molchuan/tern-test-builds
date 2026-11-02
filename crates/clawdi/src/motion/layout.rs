//! Where the cat sits in its window, where the window sits on screen, and
//! which points hit the cat.
//!
//! Every function here works in Stencil's top-left origin, y-down points. The
//! Swift pet view was already flipped (`isFlipped`), so view-space shapes and
//! rects carry over unchanged; screen-space helpers ([`WindowGeometry`]) are
//! converted from AppKit's bottom-left, y-up screen space and say so.

use crate::geom::{Point, Rect, Size};

/// A hit shape normalized to the cat draw rect (0…1 across it, y down).
#[derive(Clone, Copy, Debug)]
enum Shape {
	/// An ellipse at `(cx, cy)` with radii `rx`, `ry`.
	Ellipse { cx: f64, cy: f64, rx: f64, ry: f64 },
	/// A box from `(x0, y0)` to `(x1, y1)`, edges included.
	Box { x0: f64, y0: f64, x1: f64, y1: f64 },
}

impl Shape {
	/// Whether normalized `(x, y)` lies inside.
	fn contains(self, x: f64, y: f64) -> bool {
		match self {
			Self::Ellipse { cx, cy, rx, ry } => ellipse(x, y, cx, cy, rx, ry),
			Self::Box { x0, y0, x1, y1 } => (x0..=x1).contains(&x) && (y0..=y1).contains(&y),
		}
	}

	/// Its bounding box in `bounds`.
	fn bounding(self, bounds: Rect) -> Rect {
		let (x0, y0, x1, y1) = match self {
			Self::Ellipse { cx, cy, rx, ry } => (cx - rx, cy - ry, cx + rx, cy + ry),
			Self::Box { x0, y0, x1, y1 } => (x0, y0, x1, y1),
		};
		Rect {
			x:      bounds.x + x0 * bounds.width,
			y:      bounds.y + y0 * bounds.height,
			width:  (x1 - x0) * bounds.width,
			height: (y1 - y0) * bounds.height,
		}
	}
}

/// The resting cat: head, body and the space between.
const RESTING: [Shape; 3] = [
	Shape::Ellipse { cx: 0.4, cy: 0.3, rx: 0.24, ry: 0.22 },
	Shape::Ellipse { cx: 0.55, cy: 0.62, rx: 0.3, ry: 0.3 },
	Shape::Box { x0: 0.28, y0: 0.3, x1: 0.72, y1: 0.78 },
];

/// The tall lifted silhouette of the stretch's end: head and body.
const STRETCHED: [Shape; 2] =
	[Shape::Ellipse { cx: 0.50, cy: 0.20, rx: 0.20, ry: 0.14 }, Shape::Ellipse {
		cx: 0.50,
		cy: 0.52,
		rx: 0.18,
		ry: 0.38,
	}];

/// Normalized hit shapes of the cat inside its draw rect.
#[derive(Clone, Copy, Debug)]
pub struct CatHitTester;

impl CatHitTester {
	/// Whether `point` hits the cat drawn in `bounds` (the cat draw rect).
	/// Both are view points, top-left origin, y down; the shapes are
	/// normalized to `bounds` with `y` measured from its top (as in the
	/// flipped Swift view). `stretched` swaps in the tall lifted silhouette.
	pub fn is_cat_hit(point: Point, bounds: Rect, stretched: bool) -> bool {
		if bounds.width <= 0.0 || bounds.height <= 0.0 {
			return false;
		}
		let (x, y) = normalized(point, bounds);
		shapes(stretched).iter().any(|shape| shape.contains(x, y))
	}

	/// The hit shapes of the cat drawn in `bounds` (view points) as their
	/// bounding boxes, each with whether the shape is the ellipse filling it
	/// (else the box itself): their union is what
	/// [`is_cat_hit`](Self::is_cat_hit) hits. For elements standing in for
	/// the shapes (the window's input region).
	pub fn hit_shapes(bounds: Rect, stretched: bool) -> impl Iterator<Item = (Rect, bool)> {
		shapes(stretched)
			.iter()
			.map(move |&shape| (shape.bounding(bounds), matches!(shape, Shape::Ellipse { .. })))
	}

	/// Whether `point` is over the cat's head in `bounds` (view points,
	/// top-left origin, y down).
	pub fn is_head(point: Point, bounds: Rect) -> bool {
		let (x, y) = normalized(point, bounds);
		ellipse(x, y, 0.40, 0.33, 0.25, 0.23)
	}

	/// Face offset (pose units, y down) that leans the purring face toward
	/// the petting cursor at `point` inside `cat_rect` (view points, y down):
	/// the cursor's normalized offset from the head center, clamped to ±1 and
	/// scaled to 1.15 × 0.75. Zero for an empty rect.
	pub fn purr_face_offset(point: Point, cat_rect: Rect) -> Point {
		if cat_rect.width <= 0.0 || cat_rect.height <= 0.0 {
			return Point::default();
		}
		let (nx, ny) = normalized(point, cat_rect);
		let dx = ((nx - 0.40) / 0.25).clamp(-1.0, 1.0);
		let dy = ((ny - 0.33) / 0.23).clamp(-1.0, 1.0);
		Point { x: dx * 1.15, y: dy * 0.75 }
	}
}

/// The hit shapes of the resting or stretched (`stretched`) cat.
const fn shapes(stretched: bool) -> &'static [Shape] {
	if stretched { &STRETCHED } else { &RESTING }
}

/// `point` relative to `bounds`, normalized to 0…1 across it.
fn normalized(point: Point, bounds: Rect) -> (f64, f64) {
	((point.x - bounds.x) / bounds.width, (point.y - bounds.y) / bounds.height)
}

/// Whether normalized `(x, y)` lies inside the ellipse at `(cx, cy)` with
/// radii `rx`, `ry`.
fn ellipse(x: f64, y: f64, cx: f64, cy: f64, rx: f64, ry: f64) -> bool {
	let nx = (x - cx) / rx;
	let ny = (y - cy) / ry;
	nx * nx + ny * ny <= 1.0
}

/// One horizontal band of a stretch pose: where to crop it from the frame and
/// where to draw it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StretchBand {
	/// Crop in frame pixels (top-down rows).
	pub source: Rect,
	/// Destination in view points (top-left origin, y down); the caller adds
	/// the band's horizontal chain offset.
	pub dest:   Rect,
}

/// Pose placement inside the pet view.
#[derive(Clone, Copy, Debug)]
pub struct CatLayout;

impl CatLayout {
	/// Hang room reserved below the head, in resting-square units.
	pub const LIFT_DANGLE_SPAN: f64 = 2.1;
	/// Fraction of the resting square from its top to the lifted head.
	pub const LIFT_HEAD_INSET: f64 = 0.20;
	/// Canvas units mapped across the resting square by a lift, so the head
	/// matches the idle scale.
	pub const LIFT_REFERENCE: f64 = 50.0;

	/// Fits an `image_width`×`image_height` pose inside `cat_rect`,
	/// preserving aspect ratio and centering (SVG `xMidYMid meet`). Square
	/// poses fill the rect; tall and wide poses keep their shape. Symmetric,
	/// so identical in either vertical orientation.
	pub fn fitted_rect(image_width: u32, image_height: u32, cat_rect: Rect) -> Rect {
		let iw = f64::from(image_width.max(1));
		let ih = f64::from(image_height.max(1));
		let scale = (cat_rect.width / iw).min(cat_rect.height / ih);
		let w = iw * scale;
		let h = ih * scale;
		Rect {
			x:      cat_rect.x + cat_rect.width / 2.0 - w / 2.0,
			y:      cat_rect.y + cat_rect.height / 2.0 - h / 2.0,
			width:  w,
			height: h,
		}
	}

	/// Crop and destination of band `index` of `count` of a stretch pose
	/// frame drawn into `fitted` (view points, top-left origin, y down).
	///
	/// Rendered frames are stored top-down (tiny-skia rows), so the band
	/// cropped from the frame's top is drawn at the top of `fitted` and the
	/// cat reassembles head-up. Swift's bottom-up `CGImage` needed the
	/// opposite mapping; the reassembled picture is the same. The last band
	/// takes the rows left over by the integer division.
	pub fn stretch_band(
		index: u32,
		count: u32,
		image_width: u32,
		image_height: u32,
		fitted: Rect,
	) -> StretchBand {
		let bands = count.max(1);
		let height = image_height.max(1);
		let band_height = height / bands;
		let source_y = index * band_height;
		let source_height = if index == bands - 1 {
			height - source_y
		} else {
			band_height
		};
		let scale = fitted.height / f64::from(height);
		StretchBand {
			source: Rect {
				x:      0.0,
				y:      f64::from(source_y),
				width:  f64::from(image_width),
				height: f64::from(source_height),
			},
			dest:   Rect {
				x:      fitted.x,
				y:      fitted.y + f64::from(source_y) * scale,
				width:  fitted.width,
				height: f64::from(source_height) * scale,
			},
		}
	}

	/// Points per canvas unit of a lifted pose for a resting square of side
	/// `cat_side`.
	pub fn lift_scale(cat_side: f64) -> f64 {
		cat_side / Self::LIFT_REFERENCE
	}

	/// Anchored-dangle placement of a lifted cat: the stretch pose at the
	/// resting head scale, its top pinned [`Self::LIFT_HEAD_INSET`] below the
	/// top of the resting square `cat_rect`, so the body elongates downward
	/// into the dangle room below the square. View points, top-left origin, y
	/// down (as in the flipped Swift view).
	pub fn lifted_rect(image_width: u32, image_height: u32, cat_rect: Rect) -> Rect {
		let scale = Self::lift_scale(cat_rect.height);
		let w = f64::from(image_width.max(1)) * scale;
		let h = f64::from(image_height.max(1)) * scale;
		Rect {
			x:      cat_rect.x + cat_rect.width / 2.0 - w / 2.0,
			y:      cat_rect.y + Self::LIFT_HEAD_INSET * cat_rect.height,
			width:  w,
			height: h,
		}
	}

	/// Vertical span, measured down from the resting square's top, the
	/// window reserves so the capped dangle hangs without clipping.
	pub fn lift_room_below(cat_side: f64) -> f64 {
		(Self::LIFT_HEAD_INSET + Self::LIFT_DANGLE_SPAN) * cat_side
	}

	/// The resting cat square inside a pet view of size `bounds`: below the
	/// `sky_room` band, sized to the resting region (`resting_height`, or the
	/// whole usable height when 0 or taller than it), centered horizontally
	/// and placed [`WindowGeometry::CAT_TOP_FRACTION`] down the slack above
	/// it. View points, top-left origin, y down (as in the flipped Swift
	/// view).
	pub fn cat_draw_rect(bounds: Size, resting_height: f64, sky_room: f64) -> Rect {
		let usable = (bounds.height - sky_room).max(0.0);
		let resting = if resting_height > 0.0 {
			resting_height.min(usable)
		} else {
			usable
		};
		let side = bounds.width.min(resting);
		Rect {
			x:      (bounds.width - side) * 0.5,
			y:      sky_room + (resting - side) * WindowGeometry::CAT_TOP_FRACTION,
			width:  side,
			height: side,
		}
	}
}

/// Pet window sizing and placement.
#[derive(Clone, Copy, Debug)]
pub struct WindowGeometry;

impl WindowGeometry {
	/// Where the resting cat square sits in its resting region (fraction of
	/// the slack above it).
	pub const CAT_TOP_FRACTION: f64 = 0.42;
	/// Distance of the default position from the work area's right edge.
	pub const DEFAULT_RIGHT_MARGIN: f64 = 80.0;
	/// Default pet size, points.
	pub const DEFAULT_SIZE: u32 = 100;
	/// Distance of the default position from the work area's top edge.
	pub const DEFAULT_TOP_MARGIN: f64 = 100.0;
	/// Side of the temporarily expanded square of the stretch sequence, as a
	/// fraction of the work area's height.
	pub const EXPANDED_FRACTION: f64 = 0.90;
	/// Extra width on the right, points.
	pub const EXTRA_RIGHT: f64 = 2.0;
	/// Minimum window width, points.
	pub const MIN_WINDOW_WIDTH: f64 = 500.0;
	/// Pet sizes offered in the menu.
	pub const PET_SIZE_OPTIONS: [u32; 11] = [20, 30, 40, 60, 80, 100, 120, 140, 160, 200, 240];
	/// Sky band above the resting square, in cat sides, so edit pops can arc
	/// above the pet without clipping the window top.
	pub const SKY_ROOM_RATIO: f64 = 0.6;
	/// Resting height per point of pet size.
	pub const STRETCH_RATIO: f64 = 4.8;
	/// Inset of each screen's work area when checking a stored position.
	pub const VISIBLE_INSET: f64 = 20.0;
	/// Window width per point of pet size.
	pub const WINDOW_WIDTH_RATIO: f64 = 2.0;

	/// Height of the sky band above the resting cat square.
	pub fn sky_room(pet_size: u32) -> f64 {
		(Self::cat_side(pet_size) * Self::SKY_ROOM_RATIO).round()
	}

	/// Height the cat occupied before the window reserved dangle room; it
	/// still sizes and places the resting square.
	pub fn resting_height(pet_size: u32) -> f64 {
		(f64::from(pet_size) * Self::STRETCH_RATIO).round()
	}

	/// Window width for `pet_size`.
	pub fn window_width(pet_size: u32) -> f64 {
		Self::MIN_WINDOW_WIDTH.max(f64::from(pet_size) * Self::WINDOW_WIDTH_RATIO + Self::EXTRA_RIGHT)
	}

	/// Side of the resting cat square.
	pub fn cat_side(pet_size: u32) -> f64 {
		Self::window_width(pet_size).min(Self::resting_height(pet_size))
	}

	/// Window size: the resting region plus dangle room below it and the sky
	/// band above.
	pub fn window_size(pet_size: u32) -> Size {
		let width = Self::window_width(pet_size);
		let resting = Self::resting_height(pet_size);
		let side = width.min(resting);
		let cat_top = (resting - side) * Self::CAT_TOP_FRACTION;
		let height = resting.max((cat_top + CatLayout::lift_room_below(side)).round());
		Size { width, height: height + Self::sky_room(pet_size) }
	}

	/// Default window origin (top-left corner, screen points, y down) in the
	/// work area `display_frame` (also top-left, y down): 80 points in from
	/// its right edge and 100 points down from its top. Converted from
	/// AppKit's bottom-left origin, where the same spot was
	/// `minY + height - windowHeight - 100`.
	pub fn default_position(display_frame: Rect, window_size: Size) -> Point {
		Point {
			x: display_frame.x + display_frame.width - window_size.width - Self::DEFAULT_RIGHT_MARGIN,
			y: display_frame.y + Self::DEFAULT_TOP_MARGIN,
		}
	}

	/// Whether a window at `origin` (top-left corner) of `size` overlaps any
	/// of the screen work areas `screens`, each inset by 20 points, with a
	/// non-empty intersection. Screen points, top-left origin, y down; the
	/// test is symmetric, so identical to the AppKit original.
	pub fn is_visible(origin: Point, size: Size, screens: &[Rect]) -> bool {
		let (left, top) = (origin.x, origin.y);
		let (right, bottom) = (left + size.width, top + size.height);
		screens.iter().any(|screen| {
			let b = inset(*screen, Self::VISIBLE_INSET);
			b.width >= 0.0
				&& b.height >= 0.0
				&& right > b.x
				&& left < b.x + b.width
				&& bottom > b.y
				&& top < b.y + b.height
		})
	}

	/// Temporarily expanded square of the stretch sequence: 90 % of the work
	/// area's height, centered in `work_area`. Screen points (symmetric, so
	/// either orientation).
	pub fn expanded_sequence_frame(work_area: Rect) -> Rect {
		let side = work_area.height * Self::EXPANDED_FRACTION;
		Rect {
			x:      work_area.x + work_area.width / 2.0 - side / 2.0,
			y:      work_area.y + work_area.height / 2.0 - side / 2.0,
			width:  side,
			height: side,
		}
	}
}

/// `rect` shrunk by `by` on every side.
fn inset(rect: Rect, by: f64) -> Rect {
	Rect {
		x:      rect.x + by,
		y:      rect.y + by,
		width:  rect.width - 2.0 * by,
		height: rect.height - 2.0 * by,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn max_y(r: Rect) -> f64 {
		r.y + r.height
	}

	fn mid_x(r: Rect) -> f64 {
		r.x + r.width / 2.0
	}

	fn mid_y(r: Rect) -> f64 {
		r.y + r.height / 2.0
	}

	fn close(a: f64, b: f64, accuracy: f64) -> bool {
		(a - b).abs() <= accuracy
	}

	#[test]
	fn hit_tester_finds_head_and_body_but_not_corners() {
		let bounds = Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };
		assert!(CatHitTester::is_cat_hit(Point { x: 40.0, y: 30.0 }, bounds, false));
		assert!(CatHitTester::is_head(Point { x: 40.0, y: 30.0 }, bounds));
		assert!(!CatHitTester::is_cat_hit(Point { x: 5.0, y: 95.0 }, bounds, false));
		assert!(!CatHitTester::is_cat_hit(Point { x: 40.0, y: 30.0 }, Rect::default(), false));
	}

	#[test]
	fn hit_shape_boxes_cover_every_hit() {
		let bounds = Rect { x: 10.0, y: 20.0, width: 100.0, height: 160.0 };
		for stretched in [false, true] {
			let boxes: Vec<Rect> = CatHitTester::hit_shapes(bounds, stretched)
				.map(|(r, _)| r)
				.collect();
			let inside = |p: Point, r: &Rect| {
				(r.x..=r.x + r.width).contains(&p.x) && (r.y..=r.y + r.height).contains(&p.y)
			};
			let mut hits = 0;
			for i in 0..=100 {
				for j in 0..=100 {
					let p = Point { x: 5.0 + f64::from(i) * 1.1, y: 15.0 + f64::from(j) * 1.7 };
					if CatHitTester::is_cat_hit(p, bounds, stretched) {
						hits += 1;
						assert!(boxes.iter().any(|r| inside(p, r)), "{p:?} (stretched {stretched})");
					}
				}
			}
			assert!(hits > 1000, "the grid samples the cat");
			let corner = Point { x: 11.0, y: 21.0 };
			assert!(!boxes.iter().any(|r| inside(corner, r)), "the draw rect's corner passes");
		}
	}

	#[test]
	fn stretched_hit_follows_the_tall_silhouette() {
		let bounds = Rect { x: 10.0, y: 20.0, width: 100.0, height: 100.0 };
		// Head near the top of the stretched shape, body down the middle.
		assert!(CatHitTester::is_cat_hit(Point { x: 60.0, y: 40.0 }, bounds, true));
		assert!(CatHitTester::is_cat_hit(Point { x: 60.0, y: 100.0 }, bounds, true));
		// The resting body's wide lower-right is empty when stretched.
		assert!(!CatHitTester::is_cat_hit(Point { x: 90.0, y: 85.0 }, bounds, true));
		assert!(CatHitTester::is_cat_hit(Point { x: 90.0, y: 85.0 }, bounds, false));
	}

	#[test]
	fn stretch_bands_tile_fitted_rect_and_reassemble_head_up() {
		let fitted = Rect { x: 174.0, y: 0.0, width: 132.0, height: 480.0 };
		let count = 6;
		let bands: Vec<_> = (0..count)
			.map(|i| CatLayout::stretch_band(i, count, 40, 145, fitted))
			.collect();
		// Source crops tile the full frame height with no gaps or overlaps.
		assert_eq!(bands[0].source.y, 0.0);
		assert_eq!(max_y(bands[bands.len() - 1].source), 145.0);
		for [a, b] in bands.array_windows() {
			assert_eq!(max_y(a.source), b.source.y);
		}
		// Destinations tile `fitted` exactly, top to bottom.
		let min_dest = bands.iter().map(|b| b.dest.y).fold(f64::INFINITY, f64::min);
		let max_dest = bands
			.iter()
			.map(|b| max_y(b.dest))
			.fold(f64::NEG_INFINITY, f64::max);
		assert!(close(min_dest, fitted.y, 0.001));
		assert!(close(max_dest, max_y(fitted), 0.001));
		// Frames are top-down: the band cropped from the top (the head) is
		// drawn at the top of `fitted`, so the cat reassembles head-up.
		assert!(close(bands[0].dest.y, fitted.y, 0.001));
		assert!(close(max_y(bands[5].dest), max_y(fitted), 0.001));
	}

	#[test]
	fn fitted_rect_preserves_pose_aspect_ratio() {
		let square = Rect { x: 10.0, y: 0.0, width: 480.0, height: 480.0 };
		assert_eq!(CatLayout::fitted_rect(50, 50, square), square);

		let stretch = CatLayout::fitted_rect(40, 145, square);
		assert!(close(stretch.height, 480.0, 0.001));
		assert!(close(stretch.width, 480.0 * 40.0 / 145.0, 0.001));
		assert!(close(mid_x(stretch), mid_x(square), 0.001));
		assert!(close(stretch.y, square.y, 0.001));
		assert!(close(stretch.width / stretch.height, 40.0 / 145.0, 0.0001));

		let wide = CatLayout::fitted_rect(72, 56, square);
		assert!(close(wide.width, 480.0, 0.001));
		assert!(close(wide.height, 480.0 * 56.0 / 72.0, 0.001));
		assert!(close(mid_y(wide), mid_y(square), 0.001));
	}

	#[test]
	fn lift_pins_head_and_dangles_below_resting_square() {
		let cat_rect = Rect { x: 10.0, y: 0.0, width: 480.0, height: 480.0 };
		let lifted = CatLayout::lifted_rect(40, 145, cat_rect);
		let fitted = CatLayout::fitted_rect(40, 145, cat_rect);
		assert!(lifted.width > fitted.width, "lift renders larger than fit-to-square");
		assert!(close(mid_x(lifted), mid_x(cat_rect), 0.5));
		assert!(close(lifted.y, cat_rect.y + CatLayout::LIFT_HEAD_INSET * cat_rect.height, 0.5));
		assert!(lifted.y < mid_y(cat_rect), "head stays in the top region");
		assert!(max_y(lifted) > max_y(cat_rect), "body hangs below the resting square");
	}

	#[test]
	fn window_reserves_dangle_room_without_resizing_resting_cat() {
		for pet_size in [40, 100, 240] {
			let resting = WindowGeometry::resting_height(pet_size);
			let size = WindowGeometry::window_size(pet_size);
			let side = WindowGeometry::cat_side(pet_size);
			assert!(close(side, WindowGeometry::window_width(pet_size).min(resting), 0.5));
			assert!(size.width >= WindowGeometry::window_width(pet_size));
			let cat_top = (resting - side) * WindowGeometry::CAT_TOP_FRACTION;
			let sky = WindowGeometry::sky_room(pet_size);
			assert!(size.height >= sky + cat_top + side + 1.0, "sky above and hang room below");
			assert!(sky >= side * 0.6 - 1.0, "sky room covers an edit-pop apex");
		}
	}

	#[test]
	fn lifted_cat_fits_the_window_dangle_room() {
		for pet_size in [40, 100, 240] {
			let size = WindowGeometry::window_size(pet_size);
			let cat_rect = CatLayout::cat_draw_rect(
				size,
				WindowGeometry::resting_height(pet_size),
				WindowGeometry::sky_room(pet_size),
			);
			assert!(cat_rect.y >= WindowGeometry::sky_room(pet_size));
			assert!(
				cat_rect.y + CatLayout::lift_room_below(cat_rect.height) <= size.height + 0.5,
				"reserved dangle room lies inside the window"
			);
		}
	}

	#[test]
	fn cat_draw_rect_caps_to_resting_height_but_fills_expanded_window() {
		let normal = CatLayout::cat_draw_rect(Size { width: 500.0, height: 1123.0 }, 480.0, 0.0);
		assert!(close(normal.height, 480.0, 0.5));
		assert!(close(normal.y, 0.0, 0.5));
		let expanded = CatLayout::cat_draw_rect(Size { width: 1000.0, height: 1000.0 }, 1000.0, 0.0);
		assert!(close(expanded.height, 1000.0, 0.5));
		let unconfigured = CatLayout::cat_draw_rect(Size { width: 250.0, height: 250.0 }, 0.0, 0.0);
		assert!(close(unconfigured.height, 250.0, 0.5));
		// The sky band pushes the square down.
		let sky = CatLayout::cat_draw_rect(Size { width: 500.0, height: 1411.0 }, 480.0, 288.0);
		assert!(close(sky.y, 288.0, 0.5));
	}

	#[test]
	fn default_position_sits_top_right_of_the_work_area() {
		let display = Rect { x: 0.0, y: 25.0, width: 1440.0, height: 875.0 };
		let size = Size { width: 500.0, height: 1411.0 };
		let origin = WindowGeometry::default_position(display, size);
		assert_eq!(origin, Point { x: 860.0, y: 125.0 });
	}

	#[test]
	fn visibility_needs_overlap_with_an_inset_work_area() {
		let screens = [Rect { x: 0.0, y: 0.0, width: 1440.0, height: 900.0 }];
		let size = Size { width: 500.0, height: 600.0 };
		assert!(WindowGeometry::is_visible(Point { x: 100.0, y: 100.0 }, size, &screens));
		// Overlapping only the 20-point edge band does not count.
		assert!(!WindowGeometry::is_visible(Point { x: 1430.0, y: 100.0 }, size, &screens));
		assert!(!WindowGeometry::is_visible(Point { x: 100.0, y: -590.0 }, size, &screens));
		assert!(WindowGeometry::is_visible(Point { x: 100.0, y: -570.0 }, size, &screens));
		assert!(!WindowGeometry::is_visible(Point { x: 100.0, y: 100.0 }, size, &[]));
	}
}
