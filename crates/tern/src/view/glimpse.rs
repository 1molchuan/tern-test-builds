//! The glimpse on screen (`session::glimpse`): a block centered over the
//! stage ([`RECT`]) for a look, the blocks under it dimmed
//! (`.tn-gl-scrim`, glimpse.css), its header the handle that drags it to
//! stay somewhere ([`super::panedrag`]: a pane's edge splits it there, its
//! center opens it over that pane, a corner floats it, a tab or the New
//! tab button takes it in).
//!
//! A press outside it closes it (light dismiss), except on the surface it
//! opened from ([`set_invoker`]: the Files pane, whose clicks show another
//! file in it instead) and except while it holds unsaved text, which only
//! its × or Esc close, asking first. Esc closes it from inside it and from
//! the Files pane ([`escape`]). Its header's buttons keep it beside its
//! owner or in a new tab, and its picture-in-picture button floats it
//! ([`keep`]).
//!
//! A glimpse opened by a click on a Files pane row whose hover card showed
//! grows out of the card's box ([`grow_from`], [`GROW_MS`]); under reduced
//! motion it just appears.
//!
//! Dragged by its header it turns see-through (`.lifted`, glimpse.css) and
//! leans after the pointer on a rubber band ([`PULL_GAIN`] of the travel at
//! first, never past [`PULL_MAX`]), easing back when the drag ends without
//! keeping it ([`release_pull`]); reduced motion keeps it still.

use stencil_kit::motion::{Frame, OUT, frames, timing};
use stencil_ui::{
	Event, EventKind, NodeId,
	anim::Fill,
	css::{Length, Property as P, TimingFunction, TransformFn},
	gfx, ui,
};

use super::{Tern, file::Where, guard, panedrag::Dragged};
use crate::layout::Rect;

/// Where a glimpse sits, in fractions of the stage.
pub const RECT: Rect = Rect { x: 0.06, y: 0.045, w: 0.88, h: 0.91 };
/// How long a glimpse takes to grow out of a hover card (ms).
pub const GROW_MS: f64 = 200.0;
/// The share of the pointer's travel a dragged glimpse follows at first.
const PULL_GAIN: f32 = 0.18;
/// The farthest (px at the default font size) a dragged glimpse leans.
const PULL_MAX: f32 = 48.0;

/// The glimpse's view state.
#[derive(Default)]
pub struct Glimpses {
	/// `.tn-gl-scrim`.
	scrim:   NodeId,
	/// The glimpse light dismiss closes: its block, view root and invoker.
	armed:   Option<(u64, NodeId, Option<NodeId>)>,
	/// Where the next glimpse opens from ([`set_invoker`]).
	invoker: Option<NodeId>,
	/// The viewport box the next glimpse grows out of ([`grow_from`]).
	grow:    Option<gfx::Rect>,
	/// A dragged glimpse's view root and where the drag first passed.
	pull:    Option<(NodeId, f32, f32)>,
}

/// Mounts the scrim into the stage.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	app.glimpse.scrim = ui!(ui, stage => <div class="tn-gl-scrim" aria-hidden="true"/>).root;
	// Capture: the panes under the drag stop its `DragOver` for themselves.
	let body = app.ui.body();
	app.ui.on_capture(body, EventKind::DragOver, pull);
}

/// A drag passing over the window: a dragged glimpse leans after it.
fn pull(app: &mut Tern, ev: &mut Event) {
	let Some(g) = app.session.glimpse() else {
		return;
	};
	if app.pane_drag.dragging() != Some(Dragged::Pane(g.pane)) || app.ui.reduced_motion {
		return;
	}
	let Some(root) = app.stage.pane_root(g.pane) else {
		return;
	};
	let (_, x0, y0) = *app.glimpse.pull.get_or_insert((root, ev.x, ev.y));
	let max = PULL_MAX * super::zoom::factor(app);
	// Near-linear for small moves, saturating at `max`.
	let lean = |d: f32| d.signum() * max * (1.0 - 1.0 / (1.0 + d.abs() * PULL_GAIN / max));
	let (dx, dy) = (lean(ev.x - x0), lean(ev.y - y0));
	app.ui
		.style(root)
		.set(P::Transform, vec![TransformFn::translate(Length::Px(dx), Length::Px(dy))]);
}

/// The drag ended (dropped, cancelled or gone): the glimpse it leaned
/// eases back ([`pull`]), or the block kept elsewhere stands where it went.
pub fn release_pull(app: &mut Tern) {
	if let Some((root, ..)) = app.glimpse.pull.take() {
		app.ui.style(root).clear(P::Transform);
	}
}

/// The next glimpse opens from `node`, whose presses leave it open: the
/// Files pane, where a click on another file shows that one in it.
pub fn set_invoker(app: &mut Tern, node: NodeId) {
	app.glimpse.invoker = Some(node);
}

/// The glimpse the next sync shows grows out of viewport box `from` (the
/// hover card a click on its row promoted); a sync showing none forgets
/// it.
pub fn grow_from(app: &mut Tern, from: gfx::Rect) {
	app.glimpse.grow = Some(from);
}

/// Brings the scrim and light dismiss to the session's glimpse (at the end
/// of `stage::sync`).
pub fn sync(app: &mut Tern) {
	let shown = app
		.session
		.glimpse()
		.and_then(|g| Some((g.pane, app.stage.pane_root(g.pane)?)));
	let scrim = app.glimpse.scrim;
	app.ui.toggle_class(scrim, "on", shown.is_some());
	let pending = app.glimpse.invoker.take();
	let armed = app.glimpse.armed;
	if let (Some((id, root)), Some(from)) = (shown, app.glimpse.grow.take())
		&& armed.is_none_or(|a| a.0 != id)
	{
		grow(app, root, from);
	}
	if let (Some((id, root)), Some((was, at, invoker))) = (shown, armed)
		&& (was, at) == (id, root)
		&& pending.is_none_or(|p| invoker == Some(p))
	{
		return;
	}
	// A glimpse kept somewhere (or gone) stops closing on presses outside.
	if let Some((_, root, _)) = app.glimpse.armed.take() {
		app.ui.end_light_dismiss(root);
	}
	let Some((id, root)) = shown else {
		return;
	};
	let invoker = pending.or_else(|| armed.filter(|a| a.0 == id).and_then(|a| a.2));
	app.ui
		.light_dismiss(root, invoker, move |app: &mut Tern| dismiss(app, id));
	app.glimpse.armed = Some((id, root, invoker));
}

/// Plays glimpse view `root` growing out of viewport box `from` into its
/// own box ([`GROW_MS`] on `--out`); nothing under reduced motion.
fn grow(app: &mut Tern, root: NodeId, from: gfx::Rect) {
	if app.ui.reduced_motion {
		return;
	}
	let to = app.ui.rect(root);
	if to.w < 1.0 || to.h < 1.0 {
		return;
	}
	// Around the box's center (the default origin), in its own px.
	let zoom = app.ui.zoom_of(root);
	let dx = zoom.local_f64(f64::from((from.x + from.w * 0.5) - (to.x + to.w * 0.5)));
	let dy = zoom.local_f64(f64::from((from.y + from.h * 0.5) - (to.y + to.h * 0.5)));
	let (sx, sy) = (f64::from(from.w / to.w), f64::from(from.h / to.h));
	let keys = frames([
		Frame::new()
			.set(P::Transform, format!("translate({dx:.2}px,{dy:.2}px) scale({sx:.4},{sy:.4})"))
			.set(P::Opacity, "0.6")
			.ease(OUT),
		Frame::new()
			.at(1.0)
			.set(P::Transform, "translate(0px,0px) scale(1,1)")
			.set(P::Opacity, "1"),
	]);
	app.ui
		.animate(root, keys, timing(GROW_MS, TimingFunction::Linear, Fill::Backwards));
}

/// A press outside glimpse `id`: closes it as its × does, unless it holds
/// unsaved text; then it stays (armed again on the next sync).
fn dismiss(app: &mut Tern, id: u64) {
	let Some((_, _, invoker)) = app.glimpse.armed.take_if(|a| a.0 == id) else {
		return;
	};
	if app.session.glimpse().is_none_or(|g| g.pane != id) {
		return;
	}
	app.glimpse.invoker = invoker;
	if super::file::loses_text(app, id) {
		app.render();
		return;
	}
	guard::close(app, guard::Target::Pane(id));
	app.render();
}

/// Esc: closes the glimpse as its × does (asking first when that would);
/// false when none shows.
pub fn escape(app: &mut Tern) -> bool {
	let Some(g) = app.session.glimpse() else {
		return false;
	};
	guard::close(app, guard::Target::Pane(g.pane));
	app.render();
	true
}

/// Keeps the glimpse where `how` says ([`Session::keep_glimpse`]): its
/// header's Keep beside and New tab, and the picture-in-picture button.
///
/// [`Session::keep_glimpse`]: crate::session::Session::keep_glimpse
pub fn keep(app: &mut Tern, how: Where) {
	if app.session.keep_glimpse(how).is_some() {
		app.render();
	}
}
