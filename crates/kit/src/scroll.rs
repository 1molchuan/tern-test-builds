//! Scroll physics shared by every scrolling view (terminal grids, file
//! blocks): the rubber band past an end, its spring-back delay and the
//! selection auto-scroll tick.
//!
//! Trackpad deltas past an end move the content by [`RESIST`] of the
//! fingers' travel, up to [`OVER_MAX`] px ([`rubber`]); [`SETTLE_MS`] after
//! the last event the view springs back (its `settle` transition). Views
//! rubber-band only when [`bounces`] says the document allows it.

use stencil_ui::Document;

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
}
