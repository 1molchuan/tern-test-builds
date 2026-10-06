//! Raster scale policy for composited layers (Chrome's "ideal contents
//! scale"): rasterize each layer at the device scale times its screen-space
//! scale so compositing resamples roughly 1:1, quantized while the scale is in
//! motion so zooms and parallax do not re-raster every frame.

use glam::{Mat4, Vec4};

use crate::Rect;

/// Quantization steps per octave while a layer's scale is in motion.
const STEPS_PER_OCTAVE: f32 = 8.0;
/// A moving scale keeps its previous raster while within this many octaves
/// of it (a bit over half a step, so neighboring steps do not flicker).
const HYSTERESIS: f32 = 0.09;
/// Lowest raster scale relative to the device scale.
const MIN_FACTOR: f32 = 1.0 / 16.0;
/// Highest raster scale relative to the device scale.
const MAX_FACTOR: f32 = 2.0;

/// Largest local→parent scale factor of `m` over the corners of `rect`: the
/// largest singular value of the projected map's Jacobian (perspective-aware).
/// 1 for a translation, `k` for `scale(k)`.
pub fn transform_scale(m: &Mat4, rect: &Rect) -> f32 {
	let affine = m.x_axis.w == 0.0 && m.y_axis.w == 0.0;
	let points: &[[f32; 2]] = if affine {
		&[[rect.x, rect.y]]
	} else {
		&[[rect.x, rect.y], [rect.right(), rect.y], [rect.x, rect.bottom()], [
			rect.right(),
			rect.bottom(),
		]]
	};
	let mut best = 0.0_f32;
	for p in points {
		let h = *m * Vec4::new(p[0], p[1], 0.0, 1.0);
		if h.w <= 1e-6 {
			continue;
		}
		let col = |c: Vec4| {
			let dx = (c.x * h.w - h.x * c.w) / (h.w * h.w);
			let dy = (c.y * h.w - h.y * c.w) / (h.w * h.w);
			glam::Vec2::new(dx, dy)
		};
		let x = col(m.x_axis);
		let y = col(m.y_axis);
		let a = x.length_squared();
		let b = y.length_squared();
		let c = x.dot(y);
		let largest = ((a + b + ((a - b).powi(2) + 4.0 * c * c).sqrt()) * 0.5).sqrt();
		best = best.max(largest);
	}
	if best.is_finite() && best > 0.0 {
		best
	} else {
		1.0
	}
}

/// The raster scale for a layer whose ideal scale (texels per local px) is
/// `ideal`.
///
/// `previous` is the scale it was rasterized at last time. A `settled` layer
/// (ideal unchanged since the previous build) gets its exact ideal scale; a
/// moving one keeps `previous` within the hysteresis band or snaps to
/// 1/8-octave steps. Always clamped to `[device/16, 2·device]`.
pub fn raster_scale(ideal: f32, device: f32, previous: Option<f32>, settled: bool) -> f32 {
	let device = if device.is_finite() && device > 0.0 {
		device
	} else {
		1.0
	};
	let ideal = if ideal.is_finite() && ideal > 0.0 {
		ideal
	} else {
		device
	};
	let clamped = ideal.clamp(device * MIN_FACTOR, device * MAX_FACTOR);
	if settled {
		return clamped;
	}
	if let Some(p) = previous
		&& p > 0.0
		&& (clamped / p).log2().abs() <= HYSTERESIS
	{
		return p;
	}
	let steps = ((clamped / device).log2() * STEPS_PER_OCTAVE).round();
	(device * (steps / STEPS_PER_OCTAVE).exp2()).clamp(device * MIN_FACTOR, device * MAX_FACTOR)
}

/// If `m` maps local px to parent px as `x·sx + tx, y·sy + ty` (no rotation,
/// skew or varying perspective), returns `(sx, sy, tx, ty)`.
pub fn axis_aligned(m: &Mat4) -> Option<(f32, f32, f32, f32)> {
	let w = m.w_axis.w;
	let aligned =
		m.x_axis.w == 0.0 && m.y_axis.w == 0.0 && m.x_axis.y == 0.0 && m.y_axis.x == 0.0 && w > 1e-6;
	aligned.then(|| (m.x_axis.x / w, m.y_axis.y / w, m.w_axis.x / w, m.w_axis.y / w))
}

#[cfg(test)]
mod tests {
	use glam::Vec3;

	use super::*;

	#[test]
	fn scale_of_plain_and_perspective_transforms() {
		let r = Rect::new(0.0, 0.0, 100.0, 100.0);
		assert!(
			(transform_scale(&Mat4::from_translation(Vec3::new(5.0, 7.0, 0.0)), &r) - 1.0).abs()
				< 1e-6
		);
		assert!(
			(transform_scale(&Mat4::from_scale(Vec3::new(0.6, 0.6, 1.0)), &r) - 0.6).abs() < 1e-6
		);
		// perspective(1000) translateZ(500): everything doubles.
		let mut p = Mat4::IDENTITY;
		p.z_axis.w = -1.0 / 1000.0;
		let m = p * Mat4::from_translation(Vec3::new(0.0, 0.0, 500.0));
		assert!((transform_scale(&m, &r) - 2.0).abs() < 1e-4);
		// rotateX tilts: the near edge is magnified.
		let m = p * Mat4::from_rotation_x(0.35);
		assert!(transform_scale(&m, &r) > 1.0);
	}

	#[test]
	fn moving_scales_quantize_with_hysteresis_and_settle_exactly() {
		assert_eq!(raster_scale(1.2, 2.0, None, true), 1.2);
		let q = raster_scale(1.2, 2.0, None, false);
		let steps = (q / 2.0).log2() * 8.0;
		assert!((steps - steps.round()).abs() < 1e-4, "on a 1/8-octave step: {q}");
		assert_eq!(raster_scale(1.21, 2.0, Some(q), false), q, "within hysteresis keeps the raster");
		assert!(raster_scale(0.9, 2.0, Some(q), false) < q);
		assert_eq!(raster_scale(100.0, 2.0, None, true), 4.0);
		assert_eq!(raster_scale(0.001, 2.0, None, true), 0.125);
	}
}
