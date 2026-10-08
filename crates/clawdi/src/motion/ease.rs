//! Easing curves shared by the controller-level sequences.

/// Clamps `value` into `0..=1`.
pub const fn clamp01(value: f64) -> f64 {
	value.clamp(0.0, 1.0)
}

/// Cubic ease-out (`1 - (1 - t)³`) of `value` clamped into `0..=1`.
pub fn ease_out_cubic(value: f64) -> f64 {
	let t = clamp01(value);
	1.0 - (1.0 - t).powi(3)
}

/// Smoothstep ease-in-out (`t² (3 - 2t)`) of `value` clamped into `0..=1`.
pub fn ease_in_out(value: f64) -> f64 {
	let t = clamp01(value);
	t * t * (3.0 - 2.0 * t)
}

/// CSS-style `cubic-bezier(x1, y1, x2, y2)` timing function at `progress`
/// (clamped into `0..=1`): eight bisection steps solve the curve's `x` for its
/// parameter, which then evaluates `y`.
pub fn cubic_bezier(progress: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
	let x = clamp01(progress);
	let mut low = 0.0;
	let mut high = 1.0;
	let mut t = x;
	for _ in 0..8 {
		t = f64::midpoint(low, high);
		if coordinate(t, x1, x2) < x {
			low = t;
		} else {
			high = t;
		}
	}
	coordinate(t, y1, y2)
}

/// One axis of a cubic Bézier from `0` to `1` with control values `p1`, `p2`.
fn coordinate(t: f64, p1: f64, p2: f64) -> f64 {
	let u = 1.0 - t;
	3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn cubic_bezier_hits_endpoints_and_overshoots_early() {
		assert!(cubic_bezier(0.0, 0.2, 0.78, 0.25, 1.0).abs() < 0.01);
		assert!((cubic_bezier(1.0, 0.2, 0.78, 0.25, 1.0) - 1.0).abs() < 0.01);
		// The jump's ease-out curve covers most of the distance by
		// mid-transition.
		assert!(cubic_bezier(0.5, 0.2, 0.78, 0.25, 1.0) > 0.85);
	}
}
