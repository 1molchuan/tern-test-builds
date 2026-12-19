//! Curious head tilt at a cursor lingering near the cat.

use stencil_math::DVec2;

/// Curious head tilt toward a cursor that lingers near the cat.
///
/// The cursor must sit still inside the nearby band for
/// [`CuriosityModel::LINGER_DELAY`]; the cat then cocks its head toward that
/// side, loses interest after [`CuriosityModel::HOLD_DURATION`], and won't
/// re-tilt until [`CuriosityModel::COOLDOWN`] has passed. The tilt eases per
/// frame (unnormalized, as in Swift).
#[derive(Clone, Debug, Default)]
pub struct CuriosityModel {
	/// When the current linger began.
	linger_start:   Option<f64>,
	/// No new tilt before this time.
	cooldown_until: f64,
	/// Eased tilt, radians.
	tilt:           f64,
	/// The tilt is easing rather than holding its target.
	easing:         bool,
}

impl CuriosityModel {
	/// Pause after a tilt before the next one.
	pub const COOLDOWN: f64 = 9.0;
	/// Per-frame ease toward the target tilt.
	pub const EASE: f64 = 0.10;
	/// How long the tilt holds before the cat loses interest.
	pub const HOLD_DURATION: f64 = 3.5;
	/// Still time before the head tilts, seconds.
	pub const LINGER_DELAY: f64 = 2.0;
	/// Full tilt, radians.
	pub const MAX_TILT: f64 = 0.10;

	/// The eased tilt, radians.
	pub const fn tilt(&self) -> f64 {
		self.tilt
	}

	/// A stationary cursor still needs samples while the head eases.
	pub const fn easing(&self) -> bool {
		self.easing
	}

	/// The next time a stationary cursor changes the target tilt, if any.
	pub fn next_change(&self, now: f64) -> Option<f64> {
		let start = self.linger_start?;
		let tilt = (start + Self::LINGER_DELAY).max(self.cooldown_until);
		let release = start + Self::LINGER_DELAY + Self::HOLD_DURATION;
		if now < tilt {
			Some(tilt)
		} else {
			(now < release).then_some(release)
		}
	}

	/// Whether `mouse` lies in the nearby band around the window `center`:
	/// farther than 0.9 and closer than 3 window widths (`window_width` is
	/// clamped to at least one point). Orientation-free.
	pub fn is_nearby(mouse: DVec2, center: DVec2, window_width: f64) -> bool {
		let dist = (mouse - center).length();
		let width = window_width.max(1.0);
		dist > width * 0.9 && dist < width * 3.0
	}

	/// Advances one frame. `side` is the cursor's horizontal offset from the
	/// cat (negative is left); `engaged` covers anything else owning the cat
	/// (non-idle pose, hunting, purring, sleeping, hovering the head,
	/// reactions, jumps, stretches). Returns the tilt in radians.
	pub fn step(&mut self, now: f64, nearby: bool, moved: bool, side: f64, engaged: bool) -> f64 {
		let mut target = 0.0;
		if engaged || !nearby {
			self.end_linger(now);
		} else {
			if moved || self.linger_start.is_none() {
				self.linger_start = Some(now);
			}
			if let Some(start) = self.linger_start
				&& now >= self.cooldown_until
			{
				let lingered = now - start;
				if lingered >= Self::LINGER_DELAY + Self::HOLD_DURATION {
					// Lost interest: the head eases back and this linger can't
					// re-trigger.
					self.end_linger(now);
				} else if lingered >= Self::LINGER_DELAY {
					target = if side < 0.0 {
						-Self::MAX_TILT
					} else {
						Self::MAX_TILT
					};
				}
			}
		}
		self.tilt += (target - self.tilt) * Self::EASE;
		if (self.tilt - target).abs() < 0.001 {
			self.tilt = target;
		}
		self.easing = self.tilt != target;
		self.tilt
	}

	/// Ends the linger; a finished or aborted tilt arms the cooldown.
	fn end_linger(&mut self, now: f64) {
		if self.linger_start.is_some() && self.tilt.abs() > 0.01 {
			self.cooldown_until = self.cooldown_until.max(now + Self::COOLDOWN);
		}
		self.linger_start = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tilts_toward_lingering_cursor_and_arms_cooldown() {
		let mut curiosity = CuriosityModel::default();
		assert_eq!(curiosity.step(0.0, true, true, 80.0, false), 0.0);
		assert_eq!(curiosity.step(1.0, true, false, 80.0, false), 0.0);

		let mut tilt = 0.0;
		for _ in 0..200 {
			tilt = curiosity.step(3.0, true, false, 80.0, false);
		}
		assert!((tilt - CuriosityModel::MAX_TILT).abs() < 0.001);

		let mut left = CuriosityModel::default();
		left.step(0.0, true, true, -50.0, false);
		let mut left_tilt = 0.0;
		for _ in 0..200 {
			left_tilt = left.step(3.0, true, false, -50.0, false);
		}
		assert!((left_tilt + CuriosityModel::MAX_TILT).abs() < 0.001);

		// Loses interest after the hold window…
		let after = CuriosityModel::LINGER_DELAY + CuriosityModel::HOLD_DURATION + 0.2;
		let mut settled = 1.0;
		for _ in 0..300 {
			settled = curiosity.step(after, true, false, 80.0, false);
		}
		assert_eq!(settled, 0.0);

		// …and the cooldown blocks an immediate re-tilt.
		let during = after + CuriosityModel::LINGER_DELAY + 1.0;
		let mut cooled = 0.0;
		for _ in 0..50 {
			cooled = curiosity.step(during, true, false, 80.0, false);
		}
		assert_eq!(cooled, 0.0);
	}
}
