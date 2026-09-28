//! Touch: what fingers do beyond the pointer events every pointer gets
//! ([`super::pointer`]).
//!
//! - The first finger presses like a mouse button (`PointerDown`, `:active`,
//!   focus, a field's caret) but never hovers, shows a tooltip, moves the
//!   cursor or starts a selection drag. Lifting it within [`TOUCH_SLOP`] of
//!   where it touched down is a tap: `PointerUp` and `Click`. Touching down
//!   on a scroll container in momentum stops it, and that touch clicks
//!   nothing.
//! - Past the slop the finger pans the nearest scroll container that can
//!   move that way (else the nearest one that could on that axis, which
//!   rubber-bands), after a `PointerCancel` of the press — unless the
//!   document kept the press (a prevented `PointerDown` or `PointerMove`, or
//!   [`crate::Document::set_pointer_capture`]) or nothing scrolls there;
//!   then the moves go on as pointer moves and the lift clicks nothing. The
//!   pan runs through the trackpad scroll machinery (snap settles) with
//!   rubber-band overscroll, momentum and spring back ([`super::momentum`]).
//! - Held within the slop for [`LONG_PRESS_MS`], a press the document did not
//!   claim opens the context menu: a secondary `PointerDown` + `PointerUp` at
//!   the press target (the assistive `ShowContextMenu` path). `:active` stays
//!   until the finger lifts, which clicks nothing.
//! - A second finger turns the contact into a pinch: `PointerCancel` of the
//!   first finger's press (or the end of its pan), then `Magnify` and
//!   `Rotate` about the two fingers' centroid — `Began` at the element
//!   under it, which keeps the gesture, `Changed` as they move, `Ended` when
//!   either lifts (`Cancelled` when the host cancels one). The second
//!   finger gets no pointer events of its own; further fingers, and the one
//!   left after a pinch, are ignored until every finger lifted.

use smallvec::SmallVec;

use super::{
	EventKind, ScrollPhase, UiOf, assist,
	dispatch::dispatch,
	gesture, momentum,
	pointer::{self, PointerInput},
	scroll,
};
use crate::{Document, NodeId};

/// How far (CSS px) a finger may move from where it touched down and still
/// tap or long-press; beyond it, it pans.
pub const TOUCH_SLOP: f32 = 10.0;

/// How long (ms) a finger rests within the slop before the press opens the
/// context menu.
pub const LONG_PRESS_MS: f64 = 500.0;

/// Moves this recent (ms) before the lift give a pan its velocity; a finger
/// that rested longer lifts without momentum.
const VELOCITY_WINDOW_MS: f64 = 100.0;

/// A finger on the screen.
#[derive(Clone, Copy, Debug)]
struct Contact {
	/// Pointer id.
	id:  u32,
	/// Last position, viewport CSS px.
	pos: [f32; 2],
}

/// A pan in progress.
#[derive(Clone, Debug)]
struct Pan {
	/// The panning finger.
	id:      u32,
	/// The scroll container it pans.
	node:    NodeId,
	/// The finger's last position.
	last:    [f32; 2],
	/// Finger travel past the edges ([`momentum::drag`]).
	stretch: [f32; 2],
	/// Recent positions with their document times, oldest first.
	samples: SmallVec<[(f64, [f32; 2]); 8]>,
}

impl Pan {
	/// Records the finger at `pos` at time `now`, forgetting samples older
	/// than the velocity window (moves within one frame share a sample).
	fn sample(&mut self, now: f64, pos: [f32; 2]) {
		match self.samples.last_mut() {
			Some((t, p)) if *t == now => *p = pos,
			_ => self.samples.push((now, pos)),
		}
		self.samples.retain(|(t, _)| now - *t <= VELOCITY_WINDOW_MS);
	}

	/// Scroll velocity over the window (CSS px per ms, scroll-delta
	/// convention: the opposite of the finger's).
	fn velocity(&self) -> [f32; 2] {
		let (Some(&(t0, p0)), Some(&(t1, p1))) = (self.samples.first(), self.samples.last()) else {
			return [0.0; 2];
		};
		#[expect(clippy::cast_possible_truncation, reason = "a window of ms")]
		let dt = (t1 - t0) as f32;
		if dt < 1.0 {
			return [0.0; 2];
		}
		[(p0[0] - p1[0]) / dt, (p0[1] - p1[1]) / dt]
	}
}

/// What the fingers are doing.
#[derive(Clone, Debug, Default)]
enum Mode {
	/// No finger down.
	#[default]
	Idle,
	/// The first finger presses, within the slop of `start`.
	Press {
		/// The finger.
		id:    u32,
		/// Where it touched down.
		start: [f32; 2],
	},
	/// The first finger's press moves on as pointer moves (the document
	/// kept it, or it long-pressed); its lift clicks nothing.
	Held {
		/// The finger.
		id: u32,
	},
	/// The first finger pans a scroll container.
	Pan(Pan),
	/// Two fingers pinch and rotate.
	Pinch {
		/// The element holding the gesture.
		target: NodeId,
		/// The fingers' distance at the last step.
		span:   f32,
		/// Their angle (degrees, clockwise from the x axis) at the last step.
		angle:  f32,
	},
	/// A pinch ended; the fingers left are ignored until they lift.
	Done,
}

/// Touch contacts and what they are doing.
#[derive(Clone, Debug, Default)]
pub(super) struct TouchState {
	/// Fingers down (at most two tracked), in touch-down order.
	contacts: SmallVec<[Contact; 2]>,
	/// What they are doing.
	mode:     Mode,
	/// Document time the held press opens the context menu at.
	long_due: Option<f64>,
}

impl TouchState {
	/// Document time the long press fires at, while one is pending.
	pub(super) const fn long_press_due(&self) -> Option<f64> {
		self.long_due
	}
}

/// The two tracked fingers' centroid, distance and angle (degrees).
fn span(contacts: &[Contact]) -> Option<([f32; 2], f32, f32)> {
	let [a, b] = contacts else {
		return None;
	};
	let (dx, dy) = (b.pos[0] - a.pos[0], b.pos[1] - a.pos[1]);
	let centroid = [f32::midpoint(a.pos[0], b.pos[0]), f32::midpoint(a.pos[1], b.pos[1])];
	Some((centroid, dx.hypot(dy), dy.atan2(dx).to_degrees()))
}

/// `degrees` wrapped into `(-180, 180]`.
fn wrap(degrees: f32) -> f32 {
	let d = degrees.rem_euclid(360.0);
	if d > 180.0 { d - 360.0 } else { d }
}

/// Dispatches one pinch step (`Magnify` by `scale`, `Rotate` by `degrees`)
/// at `target` about `pos`; a `Changed` step skips what did not change.
fn pinch_step<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	target: NodeId,
	pos: [f32; 2],
	scale: f32,
	degrees: f32,
	phase: ScrollPhase,
) -> bool {
	let changed = phase == ScrollPhase::Changed;
	let mut ran = false;
	if !changed || scale != 1.0 {
		let mut event = gesture::event(EventKind::Magnify, target, pos, phase);
		event.scale = scale;
		ran |= dispatch(app, ui_of, &mut event);
	}
	if !changed || degrees != 0.0 {
		let mut event = gesture::event(EventKind::Rotate, target, pos, phase);
		event.rotation = degrees;
		ran |= dispatch(app, ui_of, &mut event);
	}
	ran
}

/// The scroll container a finger dragging by `delta` (scroll-delta
/// convention) from `from` pans: the nearest one on the dominant axis that
/// can move that way, else the nearest one on that axis (which stretches);
/// the search stops at a container whose `overscroll-behavior` contains the
/// axis.
fn pan_target(doc: &Document, from: NodeId, delta: [f32; 2]) -> Option<NodeId> {
	let axis = usize::from(delta[1].abs() >= delta[0].abs());
	let d = delta[axis];
	let mut edge = None;
	for node in std::iter::once(from).chain(doc.ancestors(from)) {
		let Some(s) = scroll::scroller(doc, node) else {
			continue;
		};
		if !s.user[axis] || s.max[axis] <= 0.0 {
			continue;
		}
		let at = doc.node(node).scroll[axis];
		if (d > 0.0 && at < s.max[axis]) || (d < 0.0 && at > 0.0) {
			return Some(node);
		}
		edge.get_or_insert(node);
		if s.contain[axis] {
			break;
		}
	}
	edge
}

/// A finger touched down over `hit` (`hit_at` hit-tests other points).
pub(super) fn down<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
	hit_at: &dyn Fn(&mut A, f32, f32) -> Option<NodeId>,
) -> bool {
	let doc: &mut Document = ui_of(app);
	let id = p.pointer.id;
	let touch = &mut doc.input.touch;
	if touch.contacts.len() >= 2 || touch.contacts.iter().any(|c| c.id == id) {
		return false;
	}
	touch.contacts.push(Contact { id, pos: p.pos });
	match std::mem::take(&mut touch.mode) {
		Mode::Idle => {
			let from = hit.unwrap_or_else(|| doc.root());
			let caught = momentum::catch(doc, from);
			doc.input.touch.mode = Mode::Press { id, start: p.pos };
			doc.input.touch.long_due = Some(doc.now + LONG_PRESS_MS);
			let ran = pointer::down(app, ui_of, hit, p);
			if caught && let Some(press) = &mut ui_of(app).input.press {
				press.no_click = true;
			}
			ran
		},
		Mode::Done => {
			doc.input.touch.mode = Mode::Done;
			false
		},
		mode => {
			// The second finger: the first one's press or pan ends, a pinch
			// begins.
			doc.input.touch.long_due = None;
			let first = doc.input.touch.contacts[0].id;
			let mut ran = match mode {
				Mode::Pan(pan) => {
					momentum::release(doc, pan.node, [0.0; 2], true);
					false
				},
				_ => pointer::cancel(app, ui_of, first),
			};
			let doc: &mut Document = ui_of(app);
			let Some((centroid, span, angle)) = span(&doc.input.touch.contacts) else {
				return ran;
			};
			let target = hit_at(app, centroid[0], centroid[1]).unwrap_or_else(|| ui_of(app).root());
			ui_of(app).input.touch.mode = Mode::Pinch { target, span, angle };
			ran |= pinch_step(app, ui_of, target, centroid, 1.0, 0.0, ScrollPhase::Began);
			ran
		},
	}
}

/// A finger moved over `hit`.
pub(super) fn moved<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
) -> bool {
	let doc: &mut Document = ui_of(app);
	let id = p.pointer.id;
	let Some(contact) = doc.input.touch.contacts.iter_mut().find(|c| c.id == id) else {
		return false;
	};
	contact.pos = p.pos;
	match &mut doc.input.touch.mode {
		Mode::Press { id: pressing, start } if *pressing == id => {
			let start = *start;
			let moved = [start[0] - p.pos[0], start[1] - p.pos[1]];
			if moved[0].hypot(moved[1]) <= TOUCH_SLOP {
				return pointer::moved(app, ui_of, hit, p);
			}
			doc.input.touch.long_due = None;
			let press = doc
				.input
				.press
				.filter(|press| press.pointer.id == id && doc.contains(press.target));
			let kept = press.is_none_or(|press| press.claimed || press.explicit);
			let node = press
				.filter(|_| !kept)
				.and_then(|press| pan_target(doc, press.target, moved));
			let Some(node) = node else {
				// The document keeps the press: plain moves, no tap.
				doc.input.touch.mode = Mode::Held { id };
				if let Some(press) = &mut doc.input.press {
					press.no_click = true;
				}
				return pointer::moved(app, ui_of, hit, p);
			};
			pointer::cancel(app, ui_of, id);
			let doc: &mut Document = ui_of(app);
			let stretch = momentum::grab(doc, node);
			let mut pan = Pan { id, node, last: start, stretch, samples: SmallVec::new() };
			pan.sample(doc.now, start);
			pan_to(doc, &mut pan, p.pos, ScrollPhase::Began);
			doc.input.touch.mode = Mode::Pan(pan);
			true
		},
		Mode::Held { id: holding } if *holding == id => pointer::moved(app, ui_of, hit, p),
		Mode::Pan(pan) if pan.id == id => {
			let mut pan = pan.clone();
			pan_to(doc, &mut pan, p.pos, ScrollPhase::Changed);
			doc.input.touch.mode = Mode::Pan(pan);
			true
		},
		Mode::Pinch { target, span: last_span, angle: last_angle } => {
			let (target, last_span, last_angle) = (*target, *last_span, *last_angle);
			let Some((centroid, span, angle)) = span(&doc.input.touch.contacts) else {
				return false;
			};
			doc.input.touch.mode = Mode::Pinch { target, span, angle };
			let scale = if last_span > 0.0 && span > 0.0 {
				span / last_span
			} else {
				1.0
			};
			let degrees = wrap(angle - last_angle);
			pinch_step(app, ui_of, target, centroid, scale, degrees, ScrollPhase::Changed)
		},
		_ => false,
	}
}

/// Pans by the finger's move to `pos`.
fn pan_to(doc: &mut Document, pan: &mut Pan, pos: [f32; 2], phase: ScrollPhase) {
	let delta = [pan.last[0] - pos[0], pan.last[1] - pos[1]];
	pan.last = pos;
	pan.sample(doc.now, pos);
	if doc.contains(pan.node) {
		momentum::drag(doc, pan.node, delta, &mut pan.stretch, phase);
	}
}

/// Ends the pinch at `target` with `phase` (the fingers left are ignored).
fn end_pinch<A: 'static>(app: &mut A, ui_of: UiOf<A>, target: NodeId, phase: ScrollPhase) -> bool {
	let doc: &mut Document = ui_of(app);
	let pos = span(&doc.input.touch.contacts).map_or_else(
		|| doc.input.touch.contacts.first().map_or([0.0; 2], |c| c.pos),
		|(centroid, ..)| centroid,
	);
	pinch_step(app, ui_of, target, pos, 1.0, 0.0, phase)
}

/// Forgets finger `id`; back to idle once none is left.
fn lift(doc: &mut Document, id: u32) {
	let touch = &mut doc.input.touch;
	touch.contacts.retain(|c| c.id != id);
	if touch.contacts.is_empty() {
		touch.mode = Mode::Idle;
		touch.long_due = None;
	}
}

/// A finger lifted over `hit`.
pub(super) fn up<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
) -> bool {
	let doc: &mut Document = ui_of(app);
	let id = p.pointer.id;
	if !doc.input.touch.contacts.iter().any(|c| c.id == id) {
		return false;
	}
	let mode = doc.input.touch.mode.clone();
	match mode {
		Mode::Press { id: pressing, .. } | Mode::Held { id: pressing } if pressing == id => {
			lift(doc, id);
			pointer::up(app, ui_of, hit, p)
		},
		Mode::Pan(mut pan) if pan.id == id => {
			pan_to(doc, &mut pan, p.pos, ScrollPhase::Changed);
			if doc.contains(pan.node) {
				momentum::release(doc, pan.node, pan.velocity(), false);
			}
			lift(doc, id);
			true
		},
		Mode::Pinch { target, .. } => {
			let ran = end_pinch(app, ui_of, target, ScrollPhase::Ended);
			let doc: &mut Document = ui_of(app);
			doc.input.touch.mode = Mode::Done;
			lift(doc, id);
			ran
		},
		_ => {
			lift(doc, id);
			false
		},
	}
}

/// The host took finger (or pen) `id` away: its press is cancelled, its pan
/// springs back without momentum, its pinch is cancelled.
pub(super) fn cancel<A: 'static>(app: &mut A, ui_of: UiOf<A>, id: u32) -> bool {
	let doc: &mut Document = ui_of(app);
	if !doc.input.touch.contacts.iter().any(|c| c.id == id) {
		return pointer::cancel(app, ui_of, id);
	}
	let mode = doc.input.touch.mode.clone();
	match mode {
		Mode::Press { id: pressing, .. } | Mode::Held { id: pressing } if pressing == id => {
			lift(doc, id);
			pointer::cancel(app, ui_of, id)
		},
		Mode::Pan(pan) if pan.id == id => {
			if doc.contains(pan.node) {
				momentum::release(doc, pan.node, [0.0; 2], true);
			}
			lift(doc, id);
			true
		},
		Mode::Pinch { target, .. } => {
			let ran = end_pinch(app, ui_of, target, ScrollPhase::Cancelled);
			let doc: &mut Document = ui_of(app);
			doc.input.touch.mode = Mode::Done;
			lift(doc, id);
			ran
		},
		_ => {
			lift(doc, id);
			false
		},
	}
}

/// The held press's long-press time came: opens the context menu with a
/// secondary press at the press target; `:active` stays, the lift clicks
/// nothing. Returns whether a handler ran.
pub(super) fn long_press<A: 'static>(app: &mut A, ui_of: UiOf<A>) -> bool {
	let doc: &mut Document = ui_of(app);
	doc.input.touch.long_due = None;
	let Mode::Press { id, .. } = doc.input.touch.mode else {
		return false;
	};
	let Some(press) = &mut doc.input.press else {
		return false;
	};
	// A press the document handles (a prevented `PointerDown` or
	// `PointerMove`) opens no menu.
	if press.pointer.id != id || press.claimed {
		return false;
	}
	press.no_click = true;
	let press = *press;
	doc.input.drag = None;
	doc.input.touch.mode = Mode::Held { id };
	if !doc.contains(press.target) {
		return false;
	}
	assist::context_menu(app, ui_of, press.target, press.pos, press.pointer)
}
