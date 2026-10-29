//! Where the pet window sits on screen: the first frame, the stored position
//! (`settings.json`'s `petPosition`, in AppKit's bottom-left space) and the
//! display the window is on.

use stencil_platform::Display;

use crate::{
	features::settings::{Settings, StoredPoint},
	geom::{Point, Rect, Size},
	motion::layout::WindowGeometry,
};

/// The work area used when no display is known (headless sessions).
pub const FALLBACK_WORK_AREA: Rect =
	Rect { x: 0.0, y: 0.0, width: 1440.0, height: 900.0 };

/// The pet window's size for a pet size setting (points).
pub fn window_size(pet_size: i64) -> Size {
	WindowGeometry::window_size(pet_size_points(pet_size))
}

/// The pet size setting as the geometry helpers take it (sanitized settings
/// keep it in 20…400).
pub fn pet_size_points(pet_size: i64) -> u32 {
	u32::try_from(pet_size.clamp(1, 4096)).unwrap_or(WindowGeometry::DEFAULT_SIZE)
}

/// The primary display (menu bar), else the first one.
pub fn primary(displays: &[Display]) -> Option<&Display> {
	displays
		.iter()
		.find(|display| display.primary)
		.or_else(|| displays.first())
}

/// The display sharing the most area with `frame` (screen points,
/// top-left), as AppKit's `NSWindow.screen` picks it, else the primary one.
///
/// The tall pet window's center can lie off every display while the cat is
/// on one, so the center does not decide.
pub fn display_of(frame: Rect, displays: &[Display]) -> Option<&Display> {
	displays
		.iter()
		.map(|display| (overlap(display.frame.into(), frame), display))
		.filter(|(area, _)| *area > 0.0)
		.reduce(|best, next| if next.0 > best.0 { next } else { best })
		.map(|(_, display)| display)
		.or_else(|| primary(displays))
}

/// The area `a` and `b` share (0 when apart).
fn overlap(a: Rect, b: Rect) -> f64 {
	let width = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
	let height = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
	width.max(0.0) * height.max(0.0)
}

/// The stored position of a window at `frame` (screen points, top-left
/// origin): AppKit's bottom-left corner of the window in the bottom-left,
/// y-up space of the primary display, `primary_height` points tall.
pub fn stored_from_frame(frame: Rect, primary_height: f64) -> StoredPoint {
	StoredPoint { x: frame.x, y: primary_height - (frame.y + frame.height) }
}

/// The top-left origin (screen points, y down) of a `size` window whose
/// AppKit bottom-left corner was stored as `stored`, on a primary display
/// `primary_height` points tall.
pub fn origin_from_stored(stored: StoredPoint, size: Size, primary_height: f64) -> Point {
	Point { x: stored.x, y: primary_height - stored.y - size.height }
}

/// The window's first frame, in screen points.
///
/// The stored position when it still overlaps a display's work area, else
/// the default spot of the primary display (80 points in from the right,
/// 100 down from the top of its work area).
pub fn initial_frame(settings: &Settings, displays: &[Display]) -> Rect {
	let size = window_size(settings.pet_size);
	let primary_display = primary(displays);
	let primary_height =
		primary_display.map_or(FALLBACK_WORK_AREA.height, |d| f64::from(d.frame.h));
	let work_areas: Vec<Rect> = displays
		.iter()
		.map(|display| display.work_area.into())
		.collect();
	let stored = settings
		.pet_position
		.map(|stored| origin_from_stored(stored, size, primary_height))
		.filter(|origin| WindowGeometry::is_visible(*origin, size, &work_areas));
	let origin = stored.unwrap_or_else(|| {
		let work_area = primary_display.map_or(FALLBACK_WORK_AREA, |d| d.work_area.into());
		WindowGeometry::default_position(work_area, size)
	});
	Rect { x: origin.x, y: origin.y, width: size.width, height: size.height }
}

/// Whether `point` lies inside `rect`.
pub fn contains(rect: Rect, point: Point) -> bool {
	point.x >= rect.x
		&& point.x < rect.x + rect.width
		&& point.y >= rect.y
		&& point.y < rect.y + rect.height
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stored_position_round_trips_through_appkit_space() {
		let size = Size { width: 500.0, height: 1392.0 };
		let frame = Rect { x: 860.0, y: 100.0, width: size.width, height: size.height };
		let stored = stored_from_frame(frame, 1117.0);
		// AppKit: bottom edge 100 + 1392 points below the primary's top.
		assert_eq!(stored, StoredPoint { x: 860.0, y: 1117.0 - 1492.0 });
		assert_eq!(origin_from_stored(stored, size, 1117.0), Point { x: 860.0, y: 100.0 });
	}

	fn display(frame: Rect, primary: bool) -> Display {
		Display { frame: frame.into(), work_area: frame.into(), scale: 2.0, primary }
	}

	#[test]
	fn window_belongs_to_the_display_it_overlaps_most() {
		let laptop = display(Rect { x: 0.0, y: 0.0, width: 1728.0, height: 1117.0 }, true);
		// A wide monitor to the right, its top 300 points above the laptop's.
		let monitor = display(Rect { x: 1728.0, y: -300.0, width: 2560.0, height: 1440.0 }, false);
		let displays = [laptop, monitor];
		// Dragged to the laptop's bottom edge: the 1392-point window's center
		// hangs below every display, but its top part sits on the laptop.
		let low = Rect { x: 400.0, y: 900.0, width: 500.0, height: 1392.0 };
		assert_eq!(display_of(low, &displays), Some(&laptop));
		// Straddling the seam, mostly on the monitor.
		let seam = Rect { x: 1600.0, y: 0.0, width: 500.0, height: 1392.0 };
		assert_eq!(display_of(seam, &displays), Some(&monitor));
		// Off every display: the primary one.
		let lost = Rect { x: -5000.0, y: 0.0, width: 500.0, height: 1392.0 };
		assert_eq!(display_of(lost, &displays), Some(&laptop));
	}

	#[test]
	fn initial_frame_falls_back_to_the_default_spot_off_screen() {
		let display = Display {
			frame:     stencil_platform::Rect::new(0.0, 0.0, 1728.0, 1117.0),
			work_area: stencil_platform::Rect::new(0.0, 38.0, 1728.0, 1079.0),
			scale:     2.0,
			primary:   true,
		};
		let mut settings = Settings {
			pet_size: 40,
			pet_position: Some(StoredPoint { x: -9000.0, y: 40.0 }),
			..Settings::default()
		};
		let frame = initial_frame(&settings, &[display]);
		assert_eq!((frame.x, frame.y), (1728.0 - 500.0 - 80.0, 38.0 + 100.0));

		settings.pet_position = Some(StoredPoint { x: 300.0, y: 200.0 });
		let frame = initial_frame(&settings, &[display]);
		assert_eq!((frame.x, frame.y + frame.height), (300.0, 1117.0 - 200.0));
	}
}
