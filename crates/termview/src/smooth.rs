//! Frame-rate-independent easing of discrete wheel travel. Trackpads already
//! supply pixel deltas and momentum, so they bypass this accumulator.

/// Wheel travel still to apply, relative to the content currently in view.
#[derive(Default)]
pub(super) struct Scroll {
	left: f64,
	at:   f64,
}

impl Scroll {
	/// Adds a wheel step, discarding old travel on reversal and at the edges.
	pub fn push(&mut self, delta: f64, now: f64, position: f64, end: f64) {
		if !self.active() || self.left.signum() != delta.signum() {
			self.left = 0.0;
			self.at = now;
		}
		self.left = (position + self.left + delta).clamp(0.0, end) - position;
	}

	/// Takes this frame's share, or all remaining travel when motion stops.
	pub fn step(&mut self, now: f64, animate: bool) -> f64 {
		let elapsed = (now - self.at).max(0.0);
		self.at = now;
		let delta = if animate {
			self.left * (1.0 - (-elapsed / 35.0).exp())
		} else {
			self.left
		};
		self.left -= delta;
		if self.left.abs() < 0.25 {
			let rest = self.left;
			self.clear();
			delta + rest
		} else {
			delta
		}
	}

	/// Whether another frame is needed.
	pub fn active(&self) -> bool {
		self.left != 0.0
	}

	/// Drops pending travel when another interaction takes over.
	pub fn clear(&mut self) {
		self.left = 0.0;
	}

	/// The intended position, clamped to the current content.
	pub fn target(&self, position: f64, end: f64) -> f64 {
		(position + self.left).clamp(0.0, end)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn wheel_travel_accumulates_reverses_and_clamps_without_edge_debt() {
		let mut scroll = Scroll::default();
		scroll.push(-60.0, 0.0, 100.0, 200.0);
		scroll.push(-60.0, 0.0, 100.0, 200.0);
		assert_eq!(scroll.target(100.0, 200.0), 0.0);
		scroll.push(10.0, 0.0, 100.0, 200.0);
		assert_eq!(scroll.step(0.0, false), 10.0);
		assert!(!scroll.active());
		scroll.push(100.0, 1.0, 195.0, 200.0);
		assert_eq!(scroll.step(1.0, false), 5.0);
		scroll.push(-1.0, 2.0, 200.0, 200.0);
		assert_eq!(scroll.step(2.0, false), -1.0);
	}

	#[test]
	fn easing_is_cadence_independent_and_stops_at_the_requested_distance() {
		let mut fast = Scroll::default();
		let mut slow = Scroll::default();
		fast.push(-120.0, 0.0, 500.0, 1000.0);
		slow.push(-120.0, 0.0, 500.0, 1000.0);
		let half = fast.step(8.0, true);
		assert!(half < 0.0 && half > -120.0);
		let fast_step = half + fast.step(16.0, true);
		assert!((fast_step - slow.step(16.0, true)).abs() < 1e-9);
		let mut total = fast_step;
		for now in (32..=400).step_by(16) {
			total += fast.step(f64::from(now), true);
		}
		assert!((total + 120.0).abs() < 1e-9);
		assert!(!fast.active());
	}
}
