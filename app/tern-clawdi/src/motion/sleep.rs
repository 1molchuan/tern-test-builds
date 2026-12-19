//! Dozing off after a long input lull.

/// What a [`SleepModel::step`] changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepTransition {
	/// Nothing changed.
	None,
	/// The cat dozed off.
	FellAsleep,
	/// Real input woke the cat: play the wake-up stretch.
	WokeByInput,
	/// Something else (an agent reaction) woke the cat: wake quietly; the
	/// stale input clock puts it back to sleep once the interruption passes.
	Interrupted,
}

/// Pure idle-clock sleep logic: asleep once no input has arrived for
/// [`SleepModel::IDLE_TIMEOUT`] while nothing else is going on (`blocked`
/// covers reactions, thinking, purring, non-idle poses, …).
#[derive(Clone, Debug, Default)]
pub struct SleepModel {
	/// Whether the cat sleeps.
	sleeping: bool,
}

impl SleepModel {
	/// Input lull after which the cat dozes off, seconds.
	pub const IDLE_TIMEOUT: f64 = 240.0;

	/// Whether the cat sleeps.
	pub const fn sleeping(&self) -> bool {
		self.sleeping
	}

	/// Advances the model at `now` given the last input time and whether
	/// something else blocks sleep.
	pub fn step(&mut self, now: f64, last_input_at: f64, blocked: bool) -> SleepTransition {
		let target = !blocked && now - last_input_at >= Self::IDLE_TIMEOUT;
		if target == self.sleeping {
			return SleepTransition::None;
		}
		self.sleeping = target;
		if target {
			return SleepTransition::FellAsleep;
		}
		// The wake reason keys off input freshness, not `blocked`: a key press
		// flips the pose to a paw tap before the wake tick runs, and that must
		// still read as woken by input.
		if now - last_input_at < Self::IDLE_TIMEOUT {
			SleepTransition::WokeByInput
		} else {
			SleepTransition::Interrupted
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn falls_asleep_wakes_and_distinguishes_interruption() {
		let mut sleep = SleepModel::default();
		let timeout = SleepModel::IDLE_TIMEOUT;

		assert_eq!(sleep.step(10.0, 0.0, false), SleepTransition::None);
		assert_eq!(sleep.step(timeout + 1.0, 0.0, false), SleepTransition::FellAsleep);
		assert!(sleep.sleeping());
		assert_eq!(sleep.step(timeout + 2.0, 0.0, false), SleepTransition::None);

		// Fresh input wakes with the stretch even when it already blocks.
		assert_eq!(sleep.step(timeout + 3.0, timeout + 3.0, true), SleepTransition::WokeByInput);
		assert!(!sleep.sleeping());

		// Blocked never dozes, however stale the clock.
		assert_eq!(sleep.step(timeout * 2.0, 0.0, true), SleepTransition::None);
		assert!(!sleep.sleeping());

		// A reaction interrupting a nap wakes quietly; the stale clock puts the
		// cat back to sleep afterwards.
		assert_eq!(sleep.step(timeout * 3.0, 0.0, false), SleepTransition::FellAsleep);
		assert_eq!(sleep.step(timeout * 3.0 + 1.0, 0.0, true), SleepTransition::Interrupted);
		assert!(!sleep.sleeping());
		assert_eq!(sleep.step(timeout * 3.0 + 5.0, 0.0, false), SleepTransition::FellAsleep);
	}
}
