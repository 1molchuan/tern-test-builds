//! Typing heat: the red tint that builds with keystroke rate, plus the green
//! resting tint of a stretch.

/// Keystrokes per second over a sliding window, mapped through a curve and
/// eased once per frame into a 0…1 heat; also eases the green
/// stretching tint toward [`HeatModel::stretching_target`].
#[derive(Clone, Debug, Default)]
pub struct HeatModel {
	/// Recent key times inside [`HeatModel::KEY_WINDOW`].
	key_times:             Vec<f64>,
	/// Eased typing heat 0…1.
	heat:                  f64,
	/// Eased green resting tint 0…1.
	stretching_heat:       f64,
	/// 1 while a stretch animation plays, 0 otherwise.
	pub stretching_target: f64,
}

impl HeatModel {
	/// Exponent applied to the normalized rate.
	pub const HEAT_CURVE: f64 = 1.5;
	/// Per-frame ease of the heat toward its target.
	pub const HEAT_EASE: f64 = 0.10;
	/// Sliding window of counted keystrokes, seconds.
	pub const KEY_WINDOW: f64 = 1.5;
	/// Keys per second at which heat saturates.
	pub const KPS_MAX: f64 = 14.0;
	/// Keys per second at which heat starts.
	pub const KPS_MIN: f64 = 4.0;
	/// Per-frame ease of the stretching tint toward its target.
	pub const STRETCHING_EASE: f64 = 0.12;

	/// The eased typing heat.
	pub const fn heat(&self) -> f64 {
		self.heat
	}

	/// The eased green resting tint.
	pub const fn stretching_heat(&self) -> f64 {
		self.stretching_heat
	}

	/// Records a keystroke at `time`.
	pub fn record_key(&mut self, time: f64) {
		self.key_times.push(time);
		self.trim(time);
	}

	/// Advances one frame at `now` and returns the heat. The ease is per call
	/// (Swift steps it once per frame, unnormalized).
	pub fn step(&mut self, now: f64) -> f64 {
		self.trim(now);
		let kps = self.key_times.len() as f64 / Self::KEY_WINDOW;
		let normalized = ((kps - Self::KPS_MIN) / (Self::KPS_MAX - Self::KPS_MIN)).clamp(0.0, 1.0);
		let target = normalized.powf(Self::HEAT_CURVE);
		self.heat += (target - self.heat) * Self::HEAT_EASE;
		if self.heat < 0.005 && target == 0.0 {
			self.heat = 0.0;
		}
		self.stretching_heat +=
			(self.stretching_target - self.stretching_heat) * Self::STRETCHING_EASE;
		if self.stretching_heat < 0.005 && self.stretching_target == 0.0 {
			self.stretching_heat = 0.0;
		}
		self.heat
	}

	/// Drops key times older than the window.
	fn trim(&mut self, now: f64) {
		self.key_times.retain(|&t| now - t <= Self::KEY_WINDOW);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn heat_builds_with_typing_and_cools_after() {
		let mut heat = HeatModel::default();
		assert_eq!(heat.step(0.0), 0.0);
		for i in 0..21 {
			heat.record_key(f64::from(i) * 0.05);
		}
		let hot = heat.step(1.0);
		assert!(hot > 0.0);
		let cooling = heat.step(HeatModel::KEY_WINDOW + 2.0);
		assert!(cooling < hot);
		for i in 0..30 {
			heat.step(HeatModel::KEY_WINDOW + 2.1 + f64::from(i) * 0.1);
		}
		assert!(heat.heat() < cooling);
	}
}
