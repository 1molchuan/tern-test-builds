//! Cursor following: the rig's layered offsets toward the pointer.

use stencil_math::DVec2;

use crate::state::TrackingOffsets;

/// Eases the pupils, eyes, face and body toward the cursor, each layer by its
/// own amount, normalized to the 120 Hz reference tick so the rig settles in
/// the same wall-clock time at every frame rate.
#[derive(Clone, Debug, Default)]
pub struct CursorTracking {
	/// Continuous eased offsets; only the returned copy is quantized.
	offsets:  TrackingOffsets,
	/// At least one visible offset hasn't reached its final bucket yet.
	settling: bool,
}

impl CursorTracking {
	/// Distance in points at which a layer reaches its full deflection.
	pub const MAX_RAW_DIST: f64 = 400.0;
	/// The tick length the ease amounts are tuned for (120 Hz). Longer ticks
	/// compound the ease.
	pub const REFERENCE_TICK: f64 = 1.0 / 120.0;

	/// Quantizes `value` to whole eighths (device pixels of the 8× pose grid).
	pub fn quantize(value: f64) -> f64 {
		(value * 8.0).round() / 8.0
	}

	/// Another sample may still visibly move a layer with a stationary cursor.
	pub const fn settling(&self) -> bool {
		self.settling
	}

	/// Eases the rig toward `mouse` over `elapsed` seconds (capped at 0.1 s so
	/// a stall doesn't snap it) and returns the quantized offsets.
	///
	/// `mouse` and `window_center` are screen points in Stencil's top-left,
	/// y-down space; the offsets are in y-down pose units (negative `y` looks
	/// up). Swift negated the AppKit (y-up) delta to get the same values.
	pub fn step(&mut self, mouse: DVec2, window_center: DVec2, elapsed: f64) -> TrackingOffsets {
		let ticks = elapsed.min(0.1) / Self::REFERENCE_TICK;
		let delta = mouse - window_center;
		// Unit direction toward the cursor scaled by min(dist, 400) / 400: the
		// deflection grows from 0 at the cat to the layer's maximum 400 points
		// away.
		let dist = delta.length();
		let (nx, ny) = if dist > 0.0 {
			let clamped = dist.min(Self::MAX_RAW_DIST) / Self::MAX_RAW_DIST;
			(delta.x / dist * clamped, delta.y / dist * clamped)
		} else {
			(0.0, 0.0)
		};
		let o = &mut self.offsets;
		o.pupils = ease(o.pupils, nx * 1.6, ny * 1.6, 0.42, ticks);
		o.eyes = ease(o.eyes, nx * 0.8, ny * 0.8, 0.30, ticks);
		o.face = ease(o.face, nx * 2.2, ny * 2.2, 0.20, ticks);
		o.body = ease(o.body, nx * 0.7, ny * 0.7, 0.09, ticks);
		// Quantize the output only: quantizing the eased state in place would
		// feed rounded values back into the ease and stall it below target.
		let visible = TrackingOffsets {
			pupils: quantize_point(o.pupils),
			eyes:   quantize_point(o.eyes),
			face:   quantize_point(o.face),
			body:   quantize_point(o.body),
		};
		let direction = DVec2::new(nx, ny);
		self.settling = visible.pupils != quantize_point(direction * 1.6)
			|| visible.eyes != quantize_point(direction * 0.8)
			|| visible.face != quantize_point(direction * 2.2)
			|| visible.body != quantize_point(direction * 0.7);
		visible
	}
}

/// Moves `current` `amount` of the way to the target per reference tick,
/// compounded over `ticks`.
fn ease(current: DVec2, x: f64, y: f64, amount: f64, ticks: f64) -> DVec2 {
	let step = 1.0 - (1.0 - amount).powf(ticks);
	let target = DVec2::new(x, y);
	let next = current + (target - current) * step;
	// At a bucket boundary the asymptote can stop one ulp short. Finish
	// there too, rather than keeping frames alive for an unreachable bucket.
	if ticks > 0.0 && next == current {
		target
	} else {
		next
	}
}

/// Both coordinates of `point` through [`CursorTracking::quantize`].
fn quantize_point(point: DVec2) -> DVec2 {
	point.map(CursorTracking::quantize)
}

#[cfg(test)]
mod tests {
	use super::*;

	const CENTER: DVec2 = DVec2::new(100.0, 100.0);

	#[test]
	fn quantizes_output_to_eighths() {
		assert_eq!(CursorTracking::quantize(0.19), 0.25);
		assert_eq!(CursorTracking::quantize(-0.19), -0.25);
		let mut tracking = CursorTracking::default();
		let o = tracking.step(DVec2::new(333.0, 137.0), CENTER, CursorTracking::REFERENCE_TICK);
		for value in
			[o.pupils.x, o.pupils.y, o.eyes.x, o.eyes.y, o.face.x, o.face.y, o.body.x, o.body.y]
		{
			assert!((value * 8.0 - (value * 8.0).round()).abs() < 1e-6);
		}
	}

	#[test]
	fn deflection_scales_with_distance_and_stays_bounded() {
		// Far (>= 400 points): pupils converge to the full 1.6, quantized 1.625.
		let mut far = CursorTracking::default();
		let mut out = TrackingOffsets::default();
		for _ in 0..200 {
			out = far.step(DVec2::new(1100.0, 100.0), CENTER, CursorTracking::REFERENCE_TICK);
		}
		assert!((out.pupils.x - 1.625).abs() < 1e-4);
		assert!(out.pupils.y.abs() < 1e-4);

		// Near (40 points): 1.6 × 40/400 = 0.16, quantized 0.125.
		let mut near = CursorTracking::default();
		for _ in 0..200 {
			out = near.step(DVec2::new(140.0, 100.0), CENTER, CursorTracking::REFERENCE_TICK);
		}
		assert!((out.pupils.x - 0.125).abs() < 1e-4);
		assert!(out.pupils.length() < 0.3);
	}

	#[test]
	fn looks_up_at_a_cursor_above() {
		let mut tracking = CursorTracking::default();
		let mut out = TrackingOffsets::default();
		for _ in 0..200 {
			out = tracking.step(DVec2::new(100.0, -400.0), CENTER, CursorTracking::REFERENCE_TICK);
		}
		assert!((out.pupils.y + 1.625).abs() < 1e-4);
	}

	#[test]
	fn settles_at_the_same_wall_clock_speed_across_frame_rates() {
		let mouse = DVec2::new(1100.0, 100.0);
		let mut fast = CursorTracking::default();
		let mut fast_out = TrackingOffsets::default();
		for _ in 0..12 {
			fast_out = fast.step(mouse, CENTER, 1.0 / 120.0);
		}
		let mut slow = CursorTracking::default();
		let mut slow_out = TrackingOffsets::default();
		for _ in 0..3 {
			slow_out = slow.step(mouse, CENTER, 1.0 / 30.0);
		}
		assert!(fast_out.body.x > 0.25);
		assert!((slow_out.body.x - fast_out.body.x).abs() <= 0.125);
		assert!((slow_out.face.x - fast_out.face.x).abs() <= 0.125);
	}
}
