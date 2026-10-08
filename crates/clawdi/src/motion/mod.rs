//! Behavior models that turn input and time into pose motion, plus the pet
//! window's layout and hit testing.
//!
//! Everything here is pure and deterministic: time is `f64` seconds on a
//! monotonic clock passed in by the caller, randomness comes from a seeded
//! generator, and geometry is Stencil's top-left origin, y-down points. The
//! shell's frame tick composes the models: the per-frame models
//! ([`CursorTracking`], [`HeatModel`], [`PurrState`], [`SleepModel`],
//! [`CuriosityModel`], [`KneadMotion`], [`StretchChain`]) step every tick,
//! and the controller-level sequences ([`JumpSequence`], [`ReactionMotion`],
//! [`StretchSequence`], [`Hunting`]) are `start(now)` / `sample(now)` state
//! machines whose frames say what to write into the render state.

use stencil_platform::Point;

pub mod ease;
pub mod layout;

mod curiosity;
mod edit_pop;
mod heat;
mod hunting;
mod jump;
mod knead;
mod pose;
mod purr;
mod reaction;
mod scroll;
mod sequence;
mod shake;
mod sleep;
mod stretch_chain;
mod tier;
mod tracking;

pub use curiosity::CuriosityModel;
pub use edit_pop::{EditPopSpawner, SplitMix64};
pub use heat::HeatModel;
pub use hunting::{Hunting, HuntingFrame};
pub use jump::{JumpFrame, JumpKeyframe, JumpSequence};
pub use knead::KneadMotion;
pub use pose::{PoseControl, ReleaseBlockers, is_jump_pose, is_press_pose, is_stretch_pose};
pub use purr::PurrState;
pub use reaction::{ReactionFrame, ReactionMotion};
pub use scroll::ScrollReaction;
pub use sequence::{StretchFrame, StretchSequence};
pub use shake::ShakeDetector;
pub use sleep::{SleepModel, SleepTransition};
pub use stretch_chain::{StretchChain, StretchSegment};
pub use tier::{FrameRateRange, FrameRateTier, TierInputs, frame_rate_tier};
pub use tracking::CursorTracking;

/// Whether the cursor moved between two frames' samples (more than 0.01
/// points on either axis); the first sample never counts as movement.
pub fn mouse_moved(last: Option<Point>, mouse: Point) -> bool {
	last.is_some_and(|last| (mouse.x - last.x).abs() > 0.01 || (mouse.y - last.y).abs() > 0.01)
}

/// Whether `mouse` is within tracking range ([`CursorTracking::MAX_RAW_DIST`])
/// of the window `center`; only such movement holds the interactive frame
/// rate. Screen points (orientation-free).
pub fn is_near_window(mouse: Point, center: Point) -> bool {
	(mouse.x - center.x).hypot(mouse.y - center.y) < CursorTracking::MAX_RAW_DIST
}
