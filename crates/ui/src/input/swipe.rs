//! Navigation swipes ([`EventKind::Swipe`]), synthesized from trackpad
//! scrolls like Safari's back/forward swipe.
//!
//! A phased (precise) scroll gesture is watched until the fingers travelled
//! [`SWIPE_DECIDE`]. If that travel is mostly horizontal, no `Wheel` handler
//! prevented the gesture and no scroll container took (or contained, via
//! `overscroll-behavior`) its horizontal delta, the element under the
//! pointer is offered a `Swipe` `Began` (progress 0). A handler that
//! prevents it claims the gesture: from then on the gesture's scroll events
//! neither dispatch `Wheel` nor scroll, but report `Changed` with the
//! progress `travel / SWIPE_DISTANCE` (clamped to `0..=1`, travel counted
//! from the gesture's start in the swipe's direction), and the fingers
//! lifting ends it `Ended` — navigate — when the progress reached
//! [`SWIPE_COMMIT`] without a flick back, or the last step flicked on by at
//! least [`SWIPE_FLICK`]; otherwise `Cancelled` (spring back). The momentum
//! that follows a claimed gesture is swallowed. An unclaimed gesture stays a
//! scroll to its end. Discrete swipes (three-finger `swipeWithEvent:`) are a
//! lone `Ended` with progress 1.

use super::{
	Event, EventKind, ScrollPhase, SwipeDirection, UiOf,
	dispatch::dispatch,
	scroll::Wheel,
	snap,
};
use crate::{Document, NodeId};

/// Finger travel (CSS px of scroll delta) after which a trackpad scroll
/// gesture is judged a swipe candidate or a scroll.
pub const SWIPE_DECIDE: f32 = 8.0;

/// Finger travel (CSS px of scroll delta) of a claimed swipe at progress 1.
pub const SWIPE_DISTANCE: f32 = 256.0;

/// Progress from which lifting the fingers commits a claimed swipe.
pub const SWIPE_COMMIT: f32 = 0.5;

/// A last step (CSS px) this fast in the swipe's direction commits it at any
/// progress; this fast against it cancels it at any progress.
pub const SWIPE_FLICK: f32 = 12.0;

/// What the current trackpad scroll gesture is to swipes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Track {
	/// No phased gesture, or one that stays a scroll.
	#[default]
	Idle,
	/// A gesture not yet judged: its travel so far, and whether a scroll
	/// container took some of its horizontal delta.
	Watching {
		/// Summed deltas.
		travel: [f32; 2],
		/// Horizontal delta was taken or contained.
		taken:  bool,
	},
	/// A claimed swipe.
	Claimed {
		/// The element that claimed it.
		target:    NodeId,
		/// The way the fingers move.
		direction: SwipeDirection,
		/// Horizontal travel since the gesture began (delta convention).
		travel:    f32,
		/// The last horizontal step (delta convention).
		last:      f32,
	},
	/// A claimed swipe ended: its momentum is swallowed.
	Coasting,
}

/// A `Swipe` of `phase` at `target` with `progress`.
const fn event(
	target: NodeId,
	pos: [f32; 2],
	direction: SwipeDirection,
	phase: ScrollPhase,
	progress: f32,
) -> Event {
	let mut event = Event::new(EventKind::Swipe, target);
	[event.x, event.y] = pos;
	event.swipe = Some(direction);
	event.phase = phase;
	event.progress = progress;
	event
}

/// How far `travel` (delta convention) went in `direction`, as progress.
fn progress(direction: SwipeDirection, travel: f32) -> f32 {
	let along = if direction == SwipeDirection::Right {
		-travel
	} else {
		travel
	};
	(along / SWIPE_DISTANCE).clamp(0.0, 1.0)
}

/// Before `Wheel` dispatch: follows the gesture's phases, and routes the
/// events of a claimed swipe (reporting its progress and end) and the
/// momentum after one. Returns true when the event belongs to the swipe and
/// is not a scroll.
pub(super) fn track<A: 'static>(app: &mut A, ui_of: UiOf<A>, wheel: &Wheel) -> bool {
	let doc: &mut Document = ui_of(app);
	let mouse = wheel.phase == ScrollPhase::None && wheel.momentum == ScrollPhase::None;
	if mouse || !wheel.precise {
		doc.input.swipe = Track::Idle;
		return false;
	}
	if wheel.phase == ScrollPhase::Began {
		// A new gesture; one that began without ending the claimed swipe
		// cancels it.
		if let Track::Claimed { target, direction, travel, .. } = doc.input.swipe {
			let mut end = event(target, wheel.pos, direction, ScrollPhase::Cancelled, progress(direction, travel));
			doc.input.swipe = Track::Watching { travel: [0.0; 2], taken: false };
			dispatch(app, ui_of, &mut end);
		} else {
			doc.input.swipe = Track::Watching { travel: [0.0; 2], taken: false };
		}
		return false;
	}
	match doc.input.swipe {
		Track::Coasting if wheel.phase == ScrollPhase::None => {
			if matches!(wheel.momentum, ScrollPhase::Ended | ScrollPhase::Cancelled) {
				doc.input.swipe = Track::Idle;
			}
			true
		},
		Track::Claimed { target, direction, travel, last } if wheel.phase != ScrollPhase::None => {
			let dx = wheel.delta[0];
			let travel = travel + dx;
			let last = if dx == 0.0 { last } else { dx };
			let now = progress(direction, travel);
			let phase = match wheel.phase {
				ScrollPhase::Ended => {
					// `last` in the swipe's direction.
					let along = if direction == SwipeDirection::Right { -last } else { last };
					let commit = along >= SWIPE_FLICK || (now >= SWIPE_COMMIT && along > -SWIPE_FLICK);
					if commit { ScrollPhase::Ended } else { ScrollPhase::Cancelled }
				},
				ScrollPhase::Cancelled => ScrollPhase::Cancelled,
				_ => ScrollPhase::Changed,
			};
			doc.input.swipe = if phase == ScrollPhase::Changed {
				Track::Claimed { target, direction, travel, last }
			} else {
				// Scrolling before the claim may await its end to snap.
				if let Some(latch) = doc.input.latch.filter(|&n| doc.contains(n)) {
					snap::set_wait(doc, &[latch], Some(0.0), false);
				}
				Track::Coasting
			};
			dispatch(app, ui_of, &mut event(target, wheel.pos, direction, phase, now));
			true
		},
		Track::Coasting | Track::Claimed { .. } => {
			// Momentum without a claimed end, or a gesture phase after the
			// coast: the swipe is over.
			doc.input.swipe = Track::Idle;
			false
		},
		Track::Watching { .. } | Track::Idle => {
			if matches!(wheel.phase, ScrollPhase::Ended | ScrollPhase::Cancelled) {
				doc.input.swipe = Track::Idle;
			}
			false
		},
	}
}

/// A `Wheel` handler prevented the event: the gesture stays with the app.
pub(super) const fn refuse(doc: &mut Document) {
	if matches!(doc.input.swipe, Track::Watching { .. }) {
		doc.input.swipe = Track::Idle;
	}
}

/// After the default scroll of a gesture step that left `rest` of its delta
/// untaken: once the gesture travelled [`SWIPE_DECIDE`], offers a mostly
/// horizontal one whose horizontal delta nothing took as a `Swipe` `Began`
/// at `target`, claimed when prevented. Returns whether a handler ran.
pub(super) fn offer<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	target: NodeId,
	wheel: &Wheel,
	rest: [f32; 2],
) -> bool {
	let doc: &mut Document = ui_of(app);
	let Track::Watching { travel, taken } = doc.input.swipe else {
		return false;
	};
	if !matches!(wheel.phase, ScrollPhase::Began | ScrollPhase::Changed) {
		return false;
	}
	let travel = [travel[0] + wheel.delta[0], travel[1] + wheel.delta[1]];
	let taken = taken || rest[0] != wheel.delta[0];
	if travel[0].hypot(travel[1]) < SWIPE_DECIDE {
		doc.input.swipe = Track::Watching { travel, taken };
		return false;
	}
	doc.input.swipe = Track::Idle;
	if taken || travel[0].abs() <= travel[1].abs() {
		return false;
	}
	// Fingers moving right scroll toward the start (negative delta).
	let direction = if travel[0] < 0.0 { SwipeDirection::Right } else { SwipeDirection::Left };
	let mut began = event(target, wheel.pos, direction, ScrollPhase::Began, 0.0);
	let ran = dispatch(app, ui_of, &mut began);
	if began.is_prevented() {
		ui_of(app).input.swipe =
			Track::Claimed { target, direction, travel: travel[0], last: wheel.delta[0] };
	}
	ran
}

/// A discrete swipe of the fingers in `direction` at `pos` over `hit`: a
/// lone `Ended` with progress 1.
pub(super) fn discrete<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	pos: [f32; 2],
	direction: SwipeDirection,
) -> bool {
	let target = hit.unwrap_or_else(|| ui_of(app).root());
	dispatch(app, ui_of, &mut event(target, pos, direction, ScrollPhase::Ended, 1.0))
}
