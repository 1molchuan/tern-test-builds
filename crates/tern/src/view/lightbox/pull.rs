//! Pulling a picture away closes the lightbox, on the desktop and the phone
//! alike.
//!
//! A press on the picture (a finger, the mouse, a pen) or two fingers
//! scrolling on the trackpad over it, going up or down more than sideways
//! past [`SLOP`], pull it 1:1: it shrinks a little, the backdrop fades
//! (`--lb-dim`) and the chrome steps aside (`.tn-lb.pulling`); the image
//! view sees no more of the gesture. Let go past [`DISMISS_PX`] or flicked
//! on faster than [`DISMISS_SPEED`], the picture slides out the way it went
//! as the overlay fades (`.leaving`) and the lightbox closes [`LEAVE_MS`]
//! later; short of that it settles back. A picture larger than the view (zoomed
//! in) pans instead, a gesture that starts sideways stays the view's, and
//! neither the phone's Source nor its 3D viewer takes a pull.
//!
//! The trackpad goes on with a thrown gesture's momentum: the overlay stays
//! to swallow it (else it would scroll what the lightbox covered) until it
//! ends, a new gesture begins or [`COAST_MS`] pass.

use stencil_kit::motion::fling::VelocityTracker;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton, ScrollPhase, TimerId, Ui, css::Property as P, gfx::Vec2,
};

use super::{Shown, close};
use crate::view::Tern;

/// How far a gesture moves before a pull is told from a pan (px).
const SLOP: f32 = 10.0;
/// How far a pulled picture goes before letting go closes the lightbox (px).
const DISMISS_PX: f32 = 110.0;
/// A flick on at least this fast closes it at any distance; one back this
/// fast keeps it open (px/s).
const DISMISS_SPEED: f64 = 700.0;
/// How long the picture slides out before the lightbox closes (ms), as
/// `.tn-lb.leaving` fades it.
const LEAVE_MS: f64 = 200.0;
/// How long, once it slid out, the overlay waits at most for the trackpad's
/// momentum to end (ms).
const COAST_MS: f64 = 1000.0;

/// Where the lightbox's pull stands ([`Shown::pull`]).
#[derive(Default)]
pub(super) enum Pull {
	/// No gesture on the picture.
	#[default]
	Idle,
	/// A gesture on the picture, being judged or pulling.
	Held(Box<Grip>),
	/// Let go far enough: the picture slides out.
	Leaving {
		/// Closes the lightbox: once the slide played, or the coast's
		/// deadline.
		timer:    TimerId,
		/// The trackpad's momentum still coasts.
		coasting: bool,
		/// The slide played.
		out:      bool,
	},
}

/// A gesture holding the picture.
pub(super) struct Grip {
	/// What holds it.
	by:       By,
	/// Travel since it began (px, positive right and down).
	travel:   Vec2,
	/// It went up or down far enough to be a pull, not a pan.
	pulling:  bool,
	/// Samples of its travel, for a flick.
	velocity: VelocityTracker,
}

/// What holds the picture.
#[derive(Clone, Copy)]
enum By {
	/// A pointer pressed at this viewport point.
	Press(Vec2),
	/// Two fingers scrolling on the trackpad.
	Trackpad,
}

impl Grip {
	/// A gesture by `by` beginning at `time` (ms), boxed for [`Pull::Held`].
	fn new(by: By, time: f64) -> Box<Self> {
		let mut velocity = VelocityTracker::default();
		velocity.add(time, 0.0, 0.0);
		Box::new(Self { by, travel: Vec2::ZERO, pulling: false, velocity })
	}
}

/// Listens on overlay `root` for pulls, in the capture phase: a pull takes
/// the gesture before the image view sees it.
pub(super) fn wire(ui: &mut Ui<Tern>, root: NodeId) {
	ui.on_capture(root, EventKind::PointerDown, press);
	ui.on_capture(root, EventKind::PointerMove, moved);
	ui.on_capture(root, EventKind::PointerUp, lifted);
	ui.on_capture(root, EventKind::PointerCancel, canceled);
	ui.on_capture(root, EventKind::Wheel, wheel);
}

/// Lets go of a held gesture, settling a pulled picture back (another image
/// shows, another gesture begins); a picture sliding out goes on.
pub(super) fn reset(ui: &mut Ui<Tern>, lb: &mut Shown) {
	if let Pull::Held(grip) = &lb.pull {
		if grip.pulling {
			settle(ui, lb);
		}
		lb.pull = Pull::Idle;
	}
}

/// Stops the timer of a picture sliding out (the lightbox closes).
pub(super) fn stop(ui: &mut Ui<Tern>, pull: &Pull) {
	if let Pull::Leaving { timer, .. } = pull {
		ui.cancel_timer(*timer);
	}
}

/// Whether a gesture at `target` may pull the shown picture: it cannot pan
/// (fitted, or settling back there), the gesture is in the frame or the
/// margin around it, off the view's own chrome over it (a GIF's controls, the
/// info card), and the phone's Source does not cover it.
fn grabbable(ui: &Ui<Tern>, lb: &Shown, target: NodeId) -> bool {
	lb.view.as_ref().is_some_and(|v| !v.pannable())
		&& lb.phone.as_ref().is_none_or(|ch| !ch.source_shown())
		&& (target == lb.root || ui.closest(target, ".tn-lb-frame").is_some())
		&& ui.closest(target, ".ed-anim, .ed-info").is_none()
}

/// A press: on a picture that cannot pan it may pull it.
fn press(app: &mut Tern, ev: &mut Event) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	reset(ui, lb);
	if matches!(lb.pull, Pull::Idle)
		&& ev.button == PointerButton::Primary
		&& grabbable(ui, lb, ev.target)
	{
		lb.pull = Pull::Held(Grip::new(By::Press(Vec2::new(ev.x, ev.y)), ev.time));
	}
}

/// Where the pointer holding the picture pressed.
fn pressed_at(app: &Tern) -> Option<Vec2> {
	match &app.lightbox.open.as_ref()?.pull {
		Pull::Held(grip) => match grip.by {
			By::Press(at) => Some(at),
			By::Trackpad => None,
		},
		_ => None,
	}
}

/// The pointer moves: [`follow`]; a pull keeps the move from the view.
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some(at) = pressed_at(app) else {
		return;
	};
	if follow(app, Vec2::new(ev.x, ev.y) - at, ev.time) {
		ev.stop();
	}
}

/// The pointer lifts: [`release`]. The view sees it, ending its drag.
fn lifted(app: &mut Tern, ev: &mut Event) {
	let Some(at) = pressed_at(app) else {
		return;
	};
	follow(app, Vec2::new(ev.x, ev.y) - at, ev.time);
	release(app, ev.time);
}

/// The press ended without a release (a second finger came for a pinch):
/// the picture settles back.
fn canceled(app: &mut Tern, _ev: &mut Event) {
	if pressed_at(app).is_some() {
		let Tern { ui, lightbox, .. } = app;
		if let Some(lb) = lightbox.open.as_mut() {
			reset(ui, lb);
		}
	}
}

/// Two fingers scroll on the trackpad: a phased gesture over a picture that
/// cannot pan pulls it as a press does; while the picture slides out, the
/// gesture's momentum is swallowed.
fn wheel(app: &mut Tern, ev: &mut Event) {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	if let Pull::Leaving { coasting, out, .. } = &mut lb.pull {
		ev.prevent();
		ev.stop();
		*coasting = matches!(ev.momentum, ScrollPhase::Began | ScrollPhase::Changed);
		if *out && !*coasting {
			close(app);
		}
		return;
	}
	if !ev.precise || ev.momentum != ScrollPhase::None {
		return;
	}
	match ev.phase {
		ScrollPhase::Began => {
			reset(ui, lb);
			if grabbable(ui, lb, ev.target) {
				lb.pull = Pull::Held(Grip::new(By::Trackpad, ev.time));
			}
		},
		ScrollPhase::Changed => {},
		ScrollPhase::Ended => {
			if release(app, ev.time) {
				ev.prevent();
				ev.stop();
			}
			return;
		},
		ScrollPhase::Canceled => {
			reset(ui, lb);
			return;
		},
		ScrollPhase::None => return,
	}
	let travel = match &lb.pull {
		Pull::Held(grip) if matches!(grip.by, By::Trackpad) => grip.travel,
		_ => return,
	};
	// Wheel deltas scroll content: the picture moves against them.
	if follow(app, travel - ev.delta, ev.time) {
		ev.prevent();
		ev.stop();
	}
}

/// The gesture traveled `travel` in all by `time` (ms): once it goes up or
/// down more than sideways past [`SLOP`] it pulls the picture 1:1, shrinking
/// it a little as the backdrop fades; sideways first, it lets go. Whether
/// it pulls (the gesture is then the pull's alone).
fn follow(app: &mut Tern, travel: Vec2, time: f64) -> bool {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return false;
	};
	let Pull::Held(grip) = &mut lb.pull else {
		return false;
	};
	grip.travel = travel;
	grip
		.velocity
		.add(time, f64::from(travel.x), f64::from(travel.y));
	if !grip.pulling {
		if travel.y.abs() > SLOP && travel.y.abs() > travel.x.abs() {
			grip.pulling = true;
			ui.add_class(lb.root, "pulling");
		} else {
			if travel.x.abs() > SLOP {
				lb.pull = Pull::Idle;
			}
			return false;
		}
	}
	let pulled = pulled(ui, lb, travel.y);
	ui.style(lb.frame)
		.text(P::Transform, &transform(travel.y, pulled));
	ui.style(lb.root).text(
		P::BackgroundColor,
		&format!("rgb(from var(--lb-dim) r g b / calc(alpha * {:.3}))", 1.0 - 0.7 * pulled),
	);
	true
}

/// The gesture let go at `time` (ms): pulled past [`DISMISS_PX`] or flicked
/// on, the picture slides out and the lightbox closes; else it settles
/// back. Whether it pulled.
fn release(app: &mut Tern, time: f64) -> bool {
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return false;
	};
	let Pull::Held(grip) = &lb.pull else {
		return false;
	};
	if !grip.pulling {
		lb.pull = Pull::Idle;
		return false;
	}
	let dy = grip.travel.y;
	// The release's speed along the pull: negative flicks back.
	let along = grip.velocity.velocity(time).y * f64::from(dy.signum());
	if (dy.abs() > DISMISS_PX && along > -DISMISS_SPEED) || along > DISMISS_SPEED {
		let out = dy.signum() * ui.box_size(lb.root).h;
		let pulled = pulled(ui, lb, dy);
		ui.remove_class(lb.root, "pulling");
		ui.add_class(lb.root, "leaving");
		ui.style(lb.frame)
			.text(P::Transform, &transform(out, pulled));
		let timer = ui.after(LEAVE_MS, slid);
		lb.pull = Pull::Leaving { timer, coasting: false, out: false };
	} else {
		settle(ui, lb);
		lb.pull = Pull::Idle;
	}
	true
}

/// The slide played: the lightbox closes, unless the trackpad's momentum
/// still coasts (then once it ends, at the latest [`COAST_MS`] on).
fn slid(app: &mut Tern) {
	let Tern { ui, lightbox, .. } = app;
	if let Some(Shown { pull: Pull::Leaving { timer, coasting: true, out }, .. }) =
		lightbox.open.as_mut()
	{
		*out = true;
		*timer = ui.after(COAST_MS, |app: &mut Tern| {
			close(app);
		});
		return;
	}
	close(app);
}

/// How far `dy` px pulls the picture, as a share of the overlay's height
/// (`0..=1`).
fn pulled(ui: &Ui<Tern>, lb: &Shown, dy: f32) -> f32 {
	(dy.abs() / ui.box_size(lb.root).h.max(1.0)).min(1.0)
}

/// The frame's transform `dy` px off its rest, `pulled` of the way.
fn transform(dy: f32, pulled: f32) -> String {
	format!("translateY({dy:.1}px) scale({:.3})", 1.0 - 0.15 * pulled)
}

/// Puts a pulled picture back where it rests (CSS eases it there).
fn settle(ui: &mut Ui<Tern>, lb: &Shown) {
	ui.style(lb.frame).clear(P::Transform);
	ui.style(lb.root).clear(P::BackgroundColor);
	ui.remove_class(lb.root, "pulling");
}
