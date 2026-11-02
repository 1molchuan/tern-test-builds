//! The Doom melt: when the session showing closes, or the daemon goes
//! away, the window's last frame melts down in ragged strips (Doom's
//! screen wipe) and uncovers what the window shows next.
//!
//! It is a screen transition ([`effect`], a [`FilterTransition`]), not DOM:
//! the document renders its last frame into a GPU texture and a filter pass
//! Tern registers (`melt.wgsl`) shifts that texture per strip every frame
//! ([`stencil_effects::screen`]). DOM columns could only slide rebuilt
//! copies of the UI; the effect moves the exact pixels the window showed,
//! glass and terminal output included, at any window size. Under reduced
//! motion a crossfade plays instead.
//!
//! Doom gives every 2 px column a start delay from a bounded random walk:
//! neighbors start close together, far columns drift apart, and the edge
//! reads as ragged teeth rather than noise. Here a strip's delay is smooth
//! value noise over the strip index (knots every [`KNOT`] strips) plus a
//! little per-strip jitter, which keeps that look while every pixel can
//! compute its strip's delay on its own. Once started, a strip falls with
//! constant acceleration and has left the viewport exactly when the
//! timeline ends. The shader mirrors [`delay`] and [`fall`] line for line.
//!
//! The session asks for it with
//! [`Session::melt`](crate::session::Session::melt)
//! ([`Session::close_space`](crate::session::Session::close_space) sets it,
//! so does the daemon client when the connection drops). [`hold`] then keeps
//! the DOM as it was until the next paint has captured it, and renders the
//! change right after.

use std::{fmt, str::FromStr, sync::LazyLock};

use smallvec::{SmallVec, smallvec};
use stencil_effects::screen::{self, FilterTransition, ScreenTransition};
#[cfg(not(target_arch = "wasm32"))]
use stencil_harness::Settle;
use stencil_ui::gfx;
use stencil_window::grammar::Arg;

use super::Tern;

/// Starts the melt the session asked for. Returns whether the DOM must hold
/// still for the capture ([`Tern::render`] skips syncing; the capture's
/// follow-up renders).
pub fn hold(app: &mut Tern) -> bool {
	if std::mem::take(&mut app.session.melt) {
		screen::play_then(&mut app.ui, effect(), Tern::render);
	}
	screen::capture_pending(&app.ui)
}

/// World command `melt [progress]`: closes the current session through the real
/// path and lets `progress` (0–1, default 1) of the melt play, so a following
/// `freeze-anims` holds it there.
///
/// Under Reduce Motion the engine plays a fade instead, so `progress` is of the
/// fade's shorter run.
#[cfg(not(target_arch = "wasm32"))]
pub fn run(app: &mut Tern, progress: Progress) -> Settle<Tern> {
	let space = app.session.space;
	app.session.close_space(space);
	app.render();
	let played = if app.ui.reduced_motion {
		ScreenTransition::Fade
	} else {
		effect()
	};
	Settle::After(played.duration() * f64::from(progress.0) / 1000.0)
}

/// How long the melt plays, in ms of document time.
pub const DURATION: f64 = 1400.0;

/// Width (CSS px) of the melt's strips.
pub const STRIP: f32 = 5.0;

/// Share of the timeline over which the strips start; for the rest every
/// strip is falling.
pub const STAGGER: f32 = 0.45;

/// Strips per value-noise knot.
pub const KNOT: u32 = 8;

/// Weight of the per-strip jitter in a delay (the smooth noise has the
/// rest).
const JITTER: f32 = 0.12;

/// The melt as a screen transition.
pub fn effect() -> ScreenTransition {
	ScreenTransition::Filter(FilterTransition { kind: filter(), duration: DURATION, params })
}

/// The melt's filter pass, registered on first use (every renderer builds
/// it at its next frame).
pub fn filter() -> gfx::FilterKind {
	static KIND: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
		gfx::register_filter(gfx::FilterDesc {
			label:   "tern melt",
			wgsl:    include_str!("melt.wgsl").into(),
			margin:  |_| 0.0,
			passes:  1,
			spatial: None,
		})
	});
	*KIND
}

/// The params of [`filter`] at `progress` for `seed` with [`STRIP`]-wide
/// strips.
fn params(progress: f32, seed: u32) -> SmallVec<[[f32; 4]; 4]> {
	filter_params(progress, STRIP, seed)
}

/// The params of [`filter`] at timeline position `progress` (0 untouched,
/// 1 every strip gone) with strips `column` CSS px wide, their start delays
/// seeded by `seed` (in two exact 16-bit halves).
pub fn filter_params(progress: f32, column: f32, seed: u32) -> SmallVec<[[f32; 4]; 4]> {
	smallvec![[progress, column, (seed & 0xffff) as f32, (seed >> 16) as f32]]
}

/// PCG hash of `x` (`melt_hash`, as in the shader).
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

/// A melt timeline position in thousandths (so world commands compare
/// exactly).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress(pub u16);

impl Progress {
	/// The whole melt.
	pub const END: Self = Self(1000);
}

/// `0`–`1` (`0.45`).
impl FromStr for Progress {
	type Err = &'static str;

	fn from_str(word: &str) -> Result<Self, Self::Err> {
		const RANGE: &str = "expected a progress from 0 to 1";
		let v: f64 = word.trim().parse().map_err(|_| RANGE)?;
		if !(0.0..=1.0).contains(&v) {
			return Err(RANGE);
		}
		u16::try_from((v * 1000.0).round() as i64)
			.map(Self)
			.map_err(|_| RANGE)
	}
}

impl fmt::Display for Progress {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", f64::from(self.0) / 1000.0)
	}
}

impl Arg for Progress {}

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
	fn neighboring_strips_start_close_together() {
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

	#[test]
	fn the_seed_survives_its_float_params() {
		for seed in [0, 1, 7, 0xffff, 0x1_0000, 0xdead_beef, u32::MAX] {
			let [_, _, lo, hi] = filter_params(0.5, STRIP, seed)[0];
			assert_eq!(lo as u32 | ((hi as u32) << 16), seed);
		}
	}
}
