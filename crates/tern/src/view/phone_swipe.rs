//! Swipe a row aside on the phone (the drawer's tab and pane rows, the Hosts
//! page's hosts).
//!
//! A finger moving it left reveals its actions under it, following
//! 1:1 and rubber-banding past them. Let go past half of them (or thrown
//! left) it stays open on them, a light impact as it snaps; short of that
//! it closes. Dragged past [`FULL`] of its width, the last action (Close,
//! Disconnect) arms with a rigid impact and runs on release. A tap on the
//! open row ([`swallow`]), or a press on another, closes it; a swipe's release
//! clicks nothing. Nothing is swipe-only: a tab's and a host's actions are also
//! in the row's long-press menu, a pane's among the search pill's actions once
//! it has focus.
//!
//! Rows opt in with [`wrap`] (the clip box the row and its actions sit in)
//! and [`actions`] (the buttons under the row). One row swipes at a time
//! (the state lives in [`Swipes`], a field of the phone shell).

use std::rc::Rc;

use stencil_math::Vec2;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton, Ui,
	css::{Property as P, TransformFn},
	ui,
};

use super::{
	Tern,
	touch::{self, Haptic},
};

/// How far a press travels sideways before it swipes the row (px).
const SLOP: f32 = 10.0;
/// The share of the row's width past which the last action arms.
const FULL: f32 = 0.6;
/// How fast a release moving left keeps the row open, however far (px/ms).
const FLING: f32 = 0.35;
/// How far a swipe moves past the actions for each px the finger goes on,
/// beyond them.
const RUBBER: f32 = 0.35;

/// One action under a row.
pub struct Act {
	/// Its label.
	label: std::borrow::Cow<'static, str>,
	/// Its tone class (`park`, `close`, …; `phone.css`).
	tone:  &'static str,
	/// What it does.
	run:   Rc<dyn Fn(&mut Tern)>,
}

impl Act {
	/// An action labelled `label`, toned `tone`, running `run`.
	pub fn new(
		label: impl Into<std::borrow::Cow<'static, str>>,
		tone: &'static str,
		run: impl Fn(&mut Tern) + 'static,
	) -> Self {
		Self { label: label.into(), tone, run: Rc::new(run) }
	}
}

/// The row a finger swipes, and the one left open.
#[derive(Default)]
pub struct Swipes {
	/// A press on a row that may become a swipe, or the swipe under way.
	press: Option<Press>,
	/// The row left open on its actions: its wrap.
	open:  Option<NodeId>,
}

/// A press on a row.
#[derive(Clone, Copy)]
struct Press {
	/// The row's wrap.
	wrap:   NodeId,
	/// The row.
	row:    NodeId,
	/// Where it started.
	x0:     f32,
	y0:     f32,
	/// Where the row was (px, ≤ 0: open on its actions).
	from:   f32,
	/// Where it is.
	at:     f32,
	/// Moving sideways: a swipe.
	moving: bool,
	/// Past [`FULL`]: the last action runs on release.
	armed:  bool,
	/// The last move's position and time, for the release's speed.
	last:   (f32, f64),
	/// The release's speed (px/ms, negative: left).
	v:      f32,
}

/// Mounts the clip box a swipeable row and its actions sit in, into
/// `parent`.
pub fn wrap(ui: &mut Ui<Tern>, parent: NodeId) -> NodeId {
	ui!(ui, parent =>
		<div class="ph-sw" on:pointerdown={down} on:pointermove={moved} on:pointerup={up}
			on:pointercancel={cancel}/>
	)
	.root
}

/// Mounts `acts` under `row` (in `wrap`), right to left as listed; the last
/// is the full swipe's.
pub fn actions(ui: &mut Ui<Tern>, wrap: NodeId, row: NodeId, acts: Vec<Act>) {
	let under = ui!(ui, wrap => <div class="ph-sw-acts" aria-hidden="true"/>).root;
	ui.insert_before(wrap, under, Some(row));
	ui.add_class(row, "ph-sw-row");
	for act in acts {
		let run = act.run;
		let b = ui!(ui, under =>
			<button class="ph-sw-act" data-tone={act.tone} tabindex="-1">{act.label}</button>
		)
		.root;
		ui.on(b, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			close(app);
			run(app);
		});
	}
}

/// Whether a tap on a row closes the row left open instead of acting.
pub fn swallow(app: &mut Tern) -> bool {
	if app.phone_ui.bar.swipes.open.is_some() {
		close(app);
		return true;
	}
	false
}

/// Closes the open row.
pub fn close(app: &mut Tern) {
	if let Some(wrap) = app.phone_ui.bar.swipes.open.take()
		&& let Some(row) = row_of(app, wrap)
	{
		settle(app, wrap, row, 0.0);
	}
}

/// The row in `wrap`.
fn row_of(app: &Tern, wrap: NodeId) -> Option<NodeId> {
	app.ui
		.children(wrap)
		.iter()
		.copied()
		.find(|&c| app.ui.has_class(c, "ph-sw-row"))
}

/// How wide `wrap`'s actions are (px).
fn reach(app: &mut Tern, wrap: NodeId) -> f32 {
	let acts = app
		.ui
		.children(wrap)
		.iter()
		.copied()
		.find(|&c| app.ui.has_class(c, "ph-sw-acts"));
	acts.map_or(0.0, |a| app.ui.rect(a).w)
}

/// A press on a row: may become a swipe; another row left open closes.
fn down(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let wrap = ev.current;
	let Some(row) = row_of(app, wrap) else {
		return;
	};
	// The drawer's own sideways drag stays off a row a finger swipes.
	ev.stop();
	if app.phone_ui.bar.swipes.open.is_some_and(|w| w != wrap) {
		close(app);
	}
	let from = if app.phone_ui.bar.swipes.open == Some(wrap) {
		-reach(app, wrap)
	} else {
		0.0
	};
	app.phone_ui.bar.swipes.press = Some(Press {
		wrap,
		row,
		x0: ev.x,
		y0: ev.y,
		from,
		at: from,
		moving: false,
		armed: false,
		last: (ev.x, ev.time),
		v: 0.0,
	});
}

/// The finger moving: past [`SLOP`] sideways (more across than down) the row
/// follows it, and its release clicks nothing.
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some(mut p) = app.phone_ui.bar.swipes.press else {
		return;
	};
	let d = Vec2::new(ev.x, ev.y) - Vec2::new(p.x0, p.y0);
	if !p.moving {
		if d.x.abs() < SLOP || d.x.abs() <= d.y.abs() {
			return;
		}
		p.moving = true;
		app.ui.set_pointer_capture(ev.current);
		app.ui.deny_click();
		app.ui.add_class(p.row, "ph-sw-drag");
	}
	ev.prevent();
	let reach = reach(app, p.wrap);
	let width = app.ui.rect(p.wrap).w.max(1.0);
	let raw = (p.from + d.x).min(0.0);
	// Past its actions the row moves on more slowly (rubber band).
	p.at = if raw < -reach {
		-reach + (raw + reach) * RUBBER
	} else {
		raw
	};
	let armed = -raw > width * FULL;
	if armed != p.armed {
		p.armed = armed;
		app.ui.toggle_class(p.wrap, "ph-sw-full", armed);
		if armed {
			touch::haptic(app, Haptic::Rigid);
		}
	}
	let dt = (ev.time - p.last.1).max(1.0) as f32;
	p.v = (ev.x - p.last.0) / dt;
	p.last = (ev.x, ev.time);
	app.ui
		.style(p.row)
		.set(P::Transform, TransformFn::translate_x(p.at));
	app.phone_ui.bar.swipes.press = Some(p);
}

/// The finger lifted: an armed full swipe runs the last action; else the
/// row settles open (past half its actions, or thrown left) or closed.
fn up(app: &mut Tern, _: &mut Event) {
	let Some(p) = app.phone_ui.bar.swipes.press.take() else {
		return;
	};
	if !p.moving {
		return;
	}
	app.ui.remove_class(p.row, "ph-sw-drag");
	app.ui.remove_class(p.wrap, "ph-sw-full");
	if p.armed {
		settle(app, p.wrap, p.row, 0.0);
		app.phone_ui.bar.swipes.open = None;
		let last = app
			.ui
			.children(p.wrap)
			.iter()
			.copied()
			.find(|&c| app.ui.has_class(c, "ph-sw-acts"))
			.and_then(|a| app.ui.children(a).last().copied());
		if let Some(last) = last {
			Ui::click(app, last);
		}
		return;
	}
	let reach = reach(app, p.wrap);
	let open = p.v < -FLING || (p.v <= FLING && -p.at > reach / 2.0);
	if open {
		settle(app, p.wrap, p.row, -reach);
		if app.phone_ui.bar.swipes.open != Some(p.wrap) {
			touch::haptic(app, Haptic::Light);
		}
		app.phone_ui.bar.swipes.open = Some(p.wrap);
	} else {
		settle(app, p.wrap, p.row, 0.0);
		app.phone_ui.bar.swipes.open = None;
	}
}

/// The system took the pointer: the row goes back where it was.
fn cancel(app: &mut Tern, _: &mut Event) {
	let Some(p) = app.phone_ui.bar.swipes.press.take() else {
		return;
	};
	app.ui.remove_class(p.row, "ph-sw-drag");
	app.ui.remove_class(p.wrap, "ph-sw-full");
	settle(app, p.wrap, p.row, p.from);
}

/// Moves `row` to `at` on its spring (`phone.css`), its wrap marked open
/// while it rests on its actions.
fn settle(app: &mut Tern, wrap: NodeId, row: NodeId, at: f32) {
	app.ui.toggle_class(wrap, "ph-sw-open", at < 0.0);
	if at == 0.0 {
		app.ui.style(row).clear(P::Transform);
	} else {
		app.ui
			.style(row)
			.set(P::Transform, TransformFn::translate_x(at));
	}
}
