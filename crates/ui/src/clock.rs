//! The process's wall clock and random seed, which a headless run pins.
//!
//! Apps read the time ([`now`]) and seed their randomness ([`seed`]) here
//! rather than from the system, so the headless harness can [`pin`] both
//! before an app boots and every shot comes out the same. Unpinned (a live
//! window), they follow the system clock.

use std::sync::OnceLock;

/// The pinned instant and seed, once [`pin`]ned.
static PIN: OnceLock<(jiff::Timestamp, u64)> = OnceLock::new();

/// The current instant: the pinned one, else the system clock's.
pub fn now() -> jiff::Timestamp {
	pinned().unwrap_or_else(jiff::Timestamp::now)
}

/// The pinned instant, `None` when the clock runs on the system's.
pub fn pinned() -> Option<jiff::Timestamp> {
	PIN.get().map(|&(at, _)| at)
}

/// A random seed: the pinned one, else one from the system clock's
/// nanoseconds (different every run).
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "folds the nanoseconds' bits into a seed"
)]
pub fn seed() -> u64 {
	PIN.get().map_or_else(
		|| {
			let nanos = jiff::Timestamp::now().as_nanosecond();
			// Fold the i128 into 64 bits: the low half varies fastest.
			(nanos as u64) ^ ((nanos >> 64) as u64)
		},
		|&(_, seed)| seed,
	)
}

/// Pins the clock at `at` and the seed at `seed` for the rest of the process.
///
/// The first pin wins: later calls (even with other values) are ignored, so
/// every reader sees one instant and one seed.
pub fn pin(at: jiff::Timestamp, seed: u64) {
	let _ = PIN.set((at, seed));
}
