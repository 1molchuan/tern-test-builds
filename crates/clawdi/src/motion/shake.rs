//! Mouse-shake detection (the hunting trigger).

use stencil_platform::Point;

/// Accumulates "shake energy" from fast, reversing, accelerating cursor
/// motion; fires once the energy crosses [`ShakeDetector::TRIGGER_ENERGY`].
#[derive(Clone, Debug, Default)]
pub struct ShakeDetector {
	/// Previous sample position.
	last:          Option<Point>,
	/// Previous sample time.
	last_time:     Option<f64>,
	/// Previous velocity, points per 16 ms.
	prev_velocity: Option<Point>,
	/// Accumulated energy, decaying every sample.
	energy:        f64,
}

impl ShakeDetector {
	/// Per-sample energy decay.
	pub const DECAY: f64 = 0.82;
	/// Speed (points per 16 ms) above which motion counts.
	pub const SPEED_THRESHOLD: f64 = 11.2;
	/// Energy at which a shake fires.
	pub const TRIGGER_ENERGY: f64 = 2.34;

	/// Feeds one cursor sample (any consistent coordinate space; the math is
	/// orientation-free) and reports whether a shake fired.
	pub fn step(&mut self, mouse: Point, now: f64) -> bool {
		let previous = self.last.zip(self.last_time);
		self.last = Some(mouse);
		self.last_time = Some(now);
		let Some((last, last_time)) = previous else {
			return false;
		};
		// dt-normalized velocity per 16 ms, frame-rate independent.
		let dt = ((now - last_time) * 1000.0).max(1.0);
		let v = Point { x: (mouse.x - last.x) / dt * 16.0, y: (mouse.y - last.y) / dt * 16.0 };
		let speed = v.x.hypot(v.y);
		self.energy *= Self::DECAY;
		if speed > Self::SPEED_THRESHOLD {
			self.energy += ((speed - Self::SPEED_THRESHOLD) / 42.0).min(0.22);
		}
		if let Some(prev) = self.prev_velocity {
			let prev_speed = prev.x.hypot(prev.y);
			if speed > 0.0 && prev_speed > 0.0 {
				let dot = v.x * prev.x + v.y * prev.y;
				if dot / (speed * prev_speed) < -0.28 && speed > Self::SPEED_THRESHOLD * 1.28 {
					self.energy += ((speed - Self::SPEED_THRESHOLD) / 34.0 + 0.12).min(0.42);
				}
			}
			let accel = speed - prev_speed;
			if accel > 14.0 {
				self.energy += (accel / 52.0).min(0.18);
			}
			if speed > Self::SPEED_THRESHOLD * 3.2 && accel > 18.0 {
				self.energy += 0.28;
			}
		}
		self.prev_velocity = Some(v);
		if self.energy >= Self::TRIGGER_ENERGY {
			self.energy = Self::TRIGGER_ENERGY * 0.35;
			return true;
		}
		false
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn zigzag_shake_triggers() {
		let mut shake = ShakeDetector::default();
		let mut triggered = false;
		for i in 0..12 {
			let mouse = Point { x: f64::from(i) * 40.0, y: if i % 2 == 0 { 0.0 } else { 80.0 } };
			triggered |= shake.step(mouse, f64::from(i) * 0.016);
		}
		assert!(triggered);
	}

	#[test]
	fn slow_glide_never_triggers() {
		let mut shake = ShakeDetector::default();
		for i in 0..120 {
			assert!(!shake.step(Point { x: f64::from(i) * 2.0, y: 0.0 }, f64::from(i) * 0.016));
		}
	}
}
