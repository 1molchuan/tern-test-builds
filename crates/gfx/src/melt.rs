//! The strip math of [`Filter::Melt`](crate::Filter::Melt), the Doom screen
//! wipe, mirrored line for line by the `MELT` mode of `fs_filter`
//! (`shaders/filter.wgsl`) so the GPU and these tests agree.
//!
//! Doom gives every 2 px column a start delay from a bounded random walk:
//! neighbours start close together, far columns drift apart, and the edge
//! reads as ragged teeth rather than noise. Here a strip's delay is smooth
//! value noise over the strip index (knots every [`KNOT`] strips) plus a
//! little per-strip jitter, which keeps that look while every pixel can
//! compute its strip's delay on its own. Once started, a strip falls with
//! constant acceleration and has left the viewport exactly when the
//! timeline ends.

/// Share of the timeline over which the strips start; for the rest every
/// strip is falling.
pub const STAGGER: f32 = 0.45;

/// Strips per value-noise knot.
pub const KNOT: u32 = 8;

/// Weight of the per-strip jitter in a delay (the smooth noise has the
/// rest).
const JITTER: f32 = 0.12;

/// PCG hash of `x` (`pcg_hash`, as in the shader).
pub const fn hash(x: u32) -> u32 {
	let s = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
	let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
	(w >> 22) ^ w
}

/// [`hash`] as a fraction in `[0, 1)` (24 bits, exact in `f32`).
fn unit(x: u32) -> f32 {
	(hash(x) >> 8) as f32 / 16_777_216.0
}

/// When strip `column` starts falling, as a timeline position in
/// `[0, STAGGER)`.
pub fn delay(column: u32, seed: u32) -> f32 {
	let s = hash(seed);
	let knot = column / KNOT;
	let f = (column % KNOT) as f32 / KNOT as f32;
	let t = f * f * (3.0 - 2.0 * f);
	let a = unit(knot.wrapping_add(s));
	let b = unit((knot + 1).wrapping_add(s));
	let wave = (b - a).mul_add(t, a);
	let jitter = unit(column.wrapping_add(hash(s)));
	STAGGER * (1.0 - JITTER).mul_add(wave, JITTER * jitter)
}

/// How far strip `column` has fallen at timeline position `progress`, as a
/// share of the viewport height: 0 before its [`delay`], then growing with
/// the square of the time since (accelerating), 1 at `progress` 1.
pub fn fall(column: u32, progress: f32, seed: u32) -> f32 {
	let t = ((progress - delay(column, seed)) / (1.0 - STAGGER)).clamp(0.0, 1.0);
	t * t
}

/// Strip `column`'s shift at `progress` in whole device px for a viewport
/// `height` device px tall (what the shader moves the pixels by).
pub fn offset(column: u32, progress: f32, seed: u32, height: f32) -> f32 {
	(fall(column, progress, seed) * height).ceil()
}

#[cfg(test)]
mod tests {
	use super::*;

	const SEED: u32 = 7;
	const COLUMNS: u32 = 480;

	#[test]
	fn nothing_moves_at_the_start_and_everything_is_gone_at_the_end() {
		for c in 0..COLUMNS {
			assert_eq!(offset(c, 0.0, SEED, 1800.0), 0.0, "strip {c} at 0");
			assert_eq!(offset(c, 1.0, SEED, 1800.0), 1800.0, "strip {c} at 1");
		}
	}

	#[test]
	fn strips_start_staggered_within_the_stagger_window() {
		let delays: Vec<f32> = (0..COLUMNS).map(|c| delay(c, SEED)).collect();
		assert!(delays.iter().all(|d| (0.0..STAGGER).contains(d)));
		let (lo, hi) = delays
			.iter()
			.fold((f32::MAX, f32::MIN), |(lo, hi), &d| (lo.min(d), hi.max(d)));
		assert!(hi - lo > STAGGER * 0.5, "delays span only {lo}..{hi}");
		// Mid-stagger some strips fall while others still wait.
		let moving = (0..COLUMNS)
			.filter(|&c| fall(c, STAGGER / 2.0, SEED) > 0.0)
			.count();
		assert!(moving > 0 && moving < COLUMNS as usize, "{moving} strips moving");
	}

	#[test]
	fn neighbouring_strips_start_close_together() {
		// Smooth noise moves at most a knot's worth per strip, jitter adds
		// at most its weight: teeth, not static.
		let bound = STAGGER * ((1.0 - JITTER) * 1.5 / KNOT as f32 + JITTER);
		for c in 0..COLUMNS - 1 {
			let step = (delay(c + 1, SEED) - delay(c, SEED)).abs();
			assert!(step <= bound, "strips {c}/{} differ by {step}", c + 1);
		}
	}

	#[test]
	fn a_strip_only_falls_further_and_accelerates() {
		for c in (0..COLUMNS).step_by(37) {
			let start = delay(c, SEED);
			let at = |i: u32| fall(c, start + (1.0 - STAGGER) * i as f32 / 10.0, SEED);
			let mut last_step = 0.0;
			for i in 1..=10 {
				let step = at(i) - at(i - 1);
				assert!(step > last_step, "strip {c} step {i}: {step} after {last_step}");
				last_step = step;
			}
		}
	}

	#[test]
	fn the_seed_picks_the_pattern() {
		let pattern = |seed| (0..64).map(|c| delay(c, seed)).collect::<Vec<_>>();
		assert_eq!(pattern(SEED), pattern(SEED));
		assert_ne!(pattern(SEED), pattern(SEED + 1));
	}
}
