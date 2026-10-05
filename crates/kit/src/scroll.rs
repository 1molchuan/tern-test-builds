//! Scroll physics shared by every scrolling view (terminal grids, file
//! blocks): the rubber band past an end, its spring-back delay and the
//! selection auto-scroll tick.
//!
//! Trackpad deltas past an end move the content by [`RESIST`] of the
//! fingers' travel, up to [`OVER_MAX`] px ([`rubber`]); the view springs
//! back (its `settle` transition) when the fingers lift, or [`SETTLE_MS`]
//! after the last event while they rest. Momentum reaching an end bounces
//! once: it springs back [`SETTLE_MS`] after it first stretched the band,
//! and the rest of the coast leaves the band alone ([`Band`]). Views
//! rubber-band only when [`bounces`] says the document allows it.

use stencil_ui::{Document, ScrollPhase};

/// Interval of the selection auto-scroll while a drag is held past an edge
/// (ms).
pub const AUTO_MS: f64 = 50.0;
/// Quiet time after the last trackpad event before an overscroll springs
/// back (ms).
pub const SETTLE_MS: f64 = 110.0;
/// Farthest a view rubber-bands past an end (px).
pub const OVER_MAX: f32 = 64.0;
/// Share of the fingers' travel past an end the view follows.
pub const RESIST: f32 = 0.38;

/// The overscroll after a scroll `delta` (px, positive scrolls toward the
/// end) lands past an end with `over` px already stretched: the view
/// follows [`RESIST`] of it against the delta, within ±[`OVER_MAX`].
#[must_use]
pub fn rubber(over: f32, delta: f32) -> f32 {
	delta.mul_add(-RESIST, over).clamp(-OVER_MAX, OVER_MAX)
}

/// A view's rubber band past its ends: how far it is stretched and whether
/// the scroll gesture's momentum may still stretch it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Band {
	/// The stretch (px, the content's `translateY`).
	pub over: f32,
	/// The band sprang back during this gesture: its momentum, which AppKit
	/// keeps sending in ever smaller steps long after the fingers lifted,
	/// no longer stretches it.
	spent:    bool,
}

/// What a view does with its rubber band after [`Band::pull`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
	/// Nothing changed.
	Keep,
	/// The fingers (or a wheel without phases) stretched the band to
	/// [`Band::over`]: show it and spring back [`SETTLE_MS`] after this step.
	Stretch,
	/// Momentum stretched the band to [`Band::over`]: show it and spring back
	/// [`SETTLE_MS`] after the momentum first stretched it (a spring back
	/// already scheduled stands).
	Coast,
	/// The fingers lifted off a stretched band: spring back now.
	Release,
}

impl Band {
	/// Follows a precise scroll step of `delta` px (positive toward the end)
	/// with gesture `phase` and `momentum` phase; `past` is whether the view
	/// had nothing left to scroll that way, so the travel goes to the band.
	pub fn pull(
		&mut self,
		delta: f32,
		past: bool,
		phase: ScrollPhase,
		momentum: ScrollPhase,
	) -> Pull {
		let coasting = momentum != ScrollPhase::None;
		if phase == ScrollPhase::Began || (phase == ScrollPhase::None && !coasting) {
			self.spent = false;
		}
		if !coasting && matches!(phase, ScrollPhase::Ended | ScrollPhase::Canceled) {
			if self.over == 0.0 {
				return Pull::Keep;
			}
			self.release();
			return Pull::Release;
		}
		if !past || delta == 0.0 || (coasting && self.spent) {
			return Pull::Keep;
		}
		self.over = rubber(self.over, delta);
		if coasting { Pull::Coast } else { Pull::Stretch }
	}

	/// The band springs back to rest; the rest of the gesture's momentum
	/// leaves it there.
	pub const fn release(&mut self) {
		self.over = 0.0;
		self.spent = true;
	}
}

/// Whether views of `doc` rubber-band past their ends: the document allows
/// it ([`Document::rubber_band`]) and motion is not reduced.
#[must_use]
pub const fn bounces(doc: &Document) -> bool {
	doc.rubber_band && !doc.reduced_motion
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rubber_band_resists_and_saturates() {
		assert!((rubber(0.0, 10.0) + 3.8).abs() < 1e-5);
		assert!((rubber(-3.8, -10.0)).abs() < 1e-5);
		assert_eq!(rubber(0.0, 1e6), -OVER_MAX);
		assert_eq!(rubber(0.0, -1e6), OVER_MAX);
	}

	/// AppKit's momentum after a lift: a geometric decay that keeps sending
	/// sub-pixel steps for seconds.
	fn coast(band: &mut Band, from: f32) -> Vec<Pull> {
		let mut steps = vec![band.pull(0.0, true, ScrollPhase::None, ScrollPhase::Began)];
		let decay = std::iter::successors(Some(from), |d| Some(d * 0.95)).take_while(|&d| d > 0.01);
		for d in decay {
			steps.push(band.pull(d, true, ScrollPhase::None, ScrollPhase::Changed));
		}
		steps.push(band.pull(0.0, true, ScrollPhase::None, ScrollPhase::Ended));
		steps
	}

	#[test]
	fn lifting_off_a_stretch_springs_back_and_momentum_leaves_it_at_rest() {
		let mut band = Band::default();
		assert_eq!(band.pull(0.0, false, ScrollPhase::Began, ScrollPhase::None), Pull::Keep);
		assert_eq!(band.pull(20.0, true, ScrollPhase::Changed, ScrollPhase::None), Pull::Stretch);
		assert!(band.over < 0.0);
		assert_eq!(band.pull(0.0, true, ScrollPhase::Ended, ScrollPhase::None), Pull::Release);
		assert_eq!(band.over, 0.0);
		assert!(coast(&mut band, 30.0).iter().all(|&p| p == Pull::Keep));
		assert_eq!(band.over, 0.0);
	}

	#[test]
	fn momentum_into_an_end_bounces_once() {
		let mut band = Band::default();
		band.pull(0.0, false, ScrollPhase::Began, ScrollPhase::None);
		band.pull(0.0, false, ScrollPhase::Ended, ScrollPhase::None);
		let mut steps = vec![band.pull(0.0, true, ScrollPhase::None, ScrollPhase::Began)];
		steps.push(band.pull(8.0, true, ScrollPhase::None, ScrollPhase::Changed));
		steps.push(band.pull(6.0, true, ScrollPhase::None, ScrollPhase::Changed));
		assert_eq!(steps, [Pull::Keep, Pull::Coast, Pull::Coast]);
		// The view springs back SETTLE_MS after the first Coast, whatever
		// still trickles in.
		band.release();
		assert!(coast(&mut band, 4.0).iter().all(|&p| p == Pull::Keep));
		assert_eq!(band.over, 0.0);
		// The next gesture stretches again.
		band.pull(0.0, false, ScrollPhase::Began, ScrollPhase::None);
		assert_eq!(band.pull(5.0, true, ScrollPhase::Changed, ScrollPhase::None), Pull::Stretch);
	}

	#[test]
	fn wheels_without_phases_stretch_after_a_spring_back() {
		let mut band = Band::default();
		assert_eq!(band.pull(5.0, true, ScrollPhase::None, ScrollPhase::None), Pull::Stretch);
		band.release();
		assert_eq!(band.pull(5.0, true, ScrollPhase::None, ScrollPhase::None), Pull::Stretch);
	}
}
