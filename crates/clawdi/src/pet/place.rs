//! Where the pet window sits on screen: the first frame, the stored position
//! (`settings.json`'s `petPosition`, in AppKit's bottom-left space) and the
//! display the window is on.

use stencil_math::{DRect, DSize, DVec2};
use stencil_window::Display;

use crate::{
	features::settings::{Settings, StoredPoint},
	motion::layout::WindowGeometry,
};

/// The work area used when no display is known (headless sessions).
pub const FALLBACK_WORK_AREA: DRect = DRect::new(0.0, 0.0, 1440.0, 900.0);

/// The pet window's size for a pet size setting (points).
pub fn window_size(pet_size: i64) -> DSize {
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
pub fn display_of(frame: DRect, displays: &[Display]) -> Option<&Display> {
	displays
		.iter()
		.map(|display| (overlap(display.frame.as_drect(), frame), display))
		.filter(|(area, _)| *area > 0.0)
		.reduce(|best, next| if next.0 > best.0 { next } else { best })
		.map(|(_, display)| display)
		.or_else(|| primary(displays))
}

/// The area `a` and `b` share (0 when apart).
fn overlap(a: DRect, b: DRect) -> f64 {
	let width = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
	let height = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
	width.max(0.0) * height.max(0.0)
}

/// The stored position of a window at `frame` (screen points, top-left
/// origin): AppKit's bottom-left corner of the window in the bottom-left,
/// y-up space of the primary display, `primary_height` points tall.
pub fn stored_from_frame(frame: DRect, primary_height: f64) -> StoredPoint {
	StoredPoint { x: frame.x, y: primary_height - (frame.y + frame.h) }
}

/// The top-left origin (screen points, y down) of a `size` window whose
/// AppKit bottom-left corner was stored as `stored`, on a primary display
/// `primary_height` points tall.
pub fn origin_from_stored(stored: StoredPoint, size: DSize, primary_height: f64) -> DVec2 {
	DVec2::new(stored.x, primary_height - stored.y - size.h)
}

/// The window's first frame, in screen points.
///
/// The stored position when it still overlaps a display's work area, else
/// the default spot of the primary display (80 points in from the right,
/// 100 down from the top of its work area).
pub fn initial_frame(settings: &Settings, displays: &[Display]) -> DRect {
	let size = window_size(settings.pet_size);
	let primary_display = primary(displays);
	let primary_height = primary_display.map_or(FALLBACK_WORK_AREA.h, |d| f64::from(d.frame.h));
	let work_areas: Vec<DRect> = displays
		.iter()
		.map(|display| display.work_area.as_drect())
		.collect();
	let stored = settings
		.pet_position
		.map(|stored| origin_from_stored(stored, size, primary_height))
		.filter(|origin| WindowGeometry::is_visible(*origin, size, &work_areas));
	let origin = stored.unwrap_or_else(|| {
		let work_area = primary_display.map_or(FALLBACK_WORK_AREA, |d| d.work_area.as_drect());
		WindowGeometry::default_position(work_area, size)
	});
	DRect::from_origin_size(origin, size)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stored_position_round_trips_through_appkit_space() {
		let size = DSize::new(500.0, 1392.0);
		let frame = DRect::from_origin_size(DVec2::new(860.0, 100.0), size);
		let stored = stored_from_frame(frame, 1117.0);
		// AppKit: bottom edge 100 + 1392 points below the primary's top.
		assert_eq!(stored, StoredPoint { x: 860.0, y: 1117.0 - 1492.0 });
		assert_eq!(origin_from_stored(stored, size, 1117.0), DVec2::new(860.0, 100.0));
	}

	fn display(frame: DRect, primary: bool) -> Display {
		Display { frame: frame.as_rect(), work_area: frame.as_rect(), scale: 2.0, primary }
	}

	#[test]
	fn window_belongs_to_the_display_it_overlaps_most() {
		let laptop = display(DRect::new(0.0, 0.0, 1728.0, 1117.0), true);
		// A wide monitor to the right, its top 300 points above the laptop's.
		let monitor = display(DRect::new(1728.0, -300.0, 2560.0, 1440.0), false);
		let displays = [laptop, monitor];
		// Dragged to the laptop's bottom edge: the 1392-point window's center
		// hangs below every display, but its top part sits on the laptop.
		let low = DRect::new(400.0, 900.0, 500.0, 1392.0);
		assert_eq!(display_of(low, &displays), Some(&laptop));
		// Straddling the seam, mostly on the monitor.
		let seam = DRect::new(1600.0, 0.0, 500.0, 1392.0);
		assert_eq!(display_of(seam, &displays), Some(&monitor));
		// Off every display: the primary one.
		let lost = DRect::new(-5000.0, 0.0, 500.0, 1392.0);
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
		assert_eq!((frame.x, frame.y + frame.h), (300.0, 1117.0 - 200.0));
	}
}
