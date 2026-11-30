//! Where the pet window sits on screen: the first frame, the stored position
//! (`settings.json`'s `petPosition`, in AppKit's bottom-left space) and the
//! display the window is on.

use stencil_math::{DRect, DSize, DVec2};
use stencil_window::Display;

use crate::{
	features::settings::{Settings, StoredPoint},
	motion::layout::{CatLayout, WindowGeometry},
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

/// The resting pet's draw square relative to its window, excluding transparent
/// padding.
pub(super) fn resting_rect(size: DSize, pet_size: i64) -> DRect {
	let points = pet_size_points(pet_size);
	CatLayout::cat_draw_rect(
		size,
		WindowGeometry::resting_height(points),
		WindowGeometry::sky_room(points),
	)
}

/// Moves the resting pet's square into the work area, centering it on axes
/// where it is too large to fit. The invisible window padding can overhang.
fn fit(frame: DRect, pet_size: i64, area: DRect) -> DRect {
	let cat = resting_rect(frame.size(), pet_size) + frame.origin();
	let fit_axis = |start: f64, end: f64, size: f64, edge: f64| {
		if size <= end - start {
			edge.clamp(start, end - size)
		} else {
			(start + end - size) * 0.5
		}
	};
	frame
		+ DVec2::new(
			fit_axis(area.x, area.right(), cat.w, cat.x) - cat.x,
			fit_axis(area.y, area.bottom(), cat.h, cat.y) - cat.y,
		)
}

/// A safe frame near the primary work area's upper right.
pub(super) fn default_frame(pet_size: i64, displays: &[Display]) -> DRect {
	let size = window_size(pet_size);
	let area = primary(displays).map_or(FALLBACK_WORK_AREA, |d| d.work_area.as_drect());
	let origin = WindowGeometry::default_position(area, size);
	fit(DRect::from_origin_size(origin, size), pet_size, area)
}

/// Keeps a requested position on the work area nearest the pet's center.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(super) fn fit_frame(frame: DRect, pet_size: i64, displays: &[Display]) -> DRect {
	let center = resting_rect(frame.size(), pet_size).center() + frame.origin();
	let area = displays
		.iter()
		.min_by(|a, b| {
			let distance = |display: &Display| {
				let area = display.work_area.as_drect();
				let nearest = center.clamp(area.origin(), DVec2::new(area.right(), area.bottom()));
				center.distance_squared(nearest)
			};
			distance(a)
				.total_cmp(&distance(b))
				.then_with(|| b.primary.cmp(&a.primary))
		})
		.map_or(FALLBACK_WORK_AREA, |d| d.work_area.as_drect());
	fit(frame, pet_size, area)
}

/// Restores the cat on its original display when its center is still there,
/// or uses the primary display instead of restoring a lost pet.
pub(super) fn recover_frame(frame: DRect, pet_size: i64, displays: &[Display]) -> DRect {
	let center = resting_rect(frame.size(), pet_size).center() + frame.origin();
	displays
		.iter()
		.map(|d| d.work_area.as_drect())
		.find(|area| area.contains(center))
		.map_or_else(|| default_frame(pet_size, displays), |area| fit(frame, pet_size, area))
}

/// The first window frame, restored only when the pet itself is on a display.
pub fn initial_frame(settings: &Settings, displays: &[Display]) -> DRect {
	let pet_size = settings.pet_size;
	let Some(stored) = settings.pet_position else {
		return default_frame(pet_size, displays);
	};
	let size = window_size(pet_size);
	let primary_height = primary(displays).map_or(FALLBACK_WORK_AREA.h, |d| f64::from(d.frame.h));
	let origin = origin_from_stored(stored, size, primary_height);
	recover_frame(DRect::from_origin_size(origin, size), pet_size, displays)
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

		let size = window_size(settings.pet_size);
		let valid = DRect::from_origin_size(DVec2::new(300.0, 200.0), size);
		settings.pet_position = Some(stored_from_frame(valid, 1117.0));
		assert_eq!(initial_frame(&settings, &[display]), valid);

		// Transparent dangle room still overlaps the display, but the pet is
		// above it. The window itself is not a valid visibility check.
		settings.pet_position = Some(stored_from_frame(valid + DVec2::new(0.0, -600.0), 1117.0));
		assert_eq!(initial_frame(&settings, &[display]), frame);
	}

	#[test]
	fn recovering_on_a_secondary_display_keeps_the_pet_inside_its_work_area() {
		let primary = display(DRect::new(0.0, 0.0, 1440.0, 900.0), true);
		let secondary = display(DRect::new(-1000.0, -200.0, 1000.0, 800.0), false);
		let pet_size = 100;
		let size = window_size(pet_size);
		let frame = DRect::from_origin_size(DVec2::new(-1200.0, -360.0), size);
		let recovered = recover_frame(frame, pet_size, &[primary, secondary]);
		let cat = resting_rect(size, pet_size) + recovered.origin();
		assert_eq!(cat.origin(), DVec2::new(-1000.0, -72.0));
		assert_eq!(recover_frame(frame, pet_size, &[primary]), default_frame(pet_size, &[primary]));
	}

	#[test]
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	fn oversized_pet_stays_centered_on_the_nearest_display() {
		let primary = display(DRect::new(0.0, 0.0, 1440.0, 900.0), true);
		let small = display(DRect::new(-600.0, 0.0, 600.0, 420.0), false);
		let size = window_size(400);
		let request = DRect::from_origin_size(DVec2::new(-2000.0, -500.0), size);
		let fitted = fit_frame(request, 400, &[primary, small]);
		assert_eq!(resting_rect(size, 400).center() + fitted.origin(), DVec2::new(-300.0, 210.0));
	}
}
