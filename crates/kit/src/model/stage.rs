//! [`ModelStage`]: an element drawing a 3D model, orbited by hand.
//!
//! Controls: drag orbits and flings on release; ⇧-drag or a middle-button
//! drag pans; pinch zooms, as does the wheel per [`Wheel`]; a double-click
//! (or a two-finger double tap) flies home. With focus: arrows orbit,
//! ⇧ + arrows pan, `+`/`−` zoom, `0` or Home flies home.
//!
//! The stage's state (camera, model, base color) lives in a shared cell its
//! painter and handlers capture, so a DOM rebuilt under it (a streamed
//! markdown reply) mounts the same stage on its new element and the camera
//! stays where the user left it.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use stencil_color::Rgba;
use stencil_mesh::{Bounds, Orbit, Viewpoint};
use stencil_ui::{
	Event, EventKind, HasUi, Key, NodeId, PaintCx, PointerButton, ScrollPhase, Ui, VarColor, gfx,
};

use crate::motion::fling::VelocityTracker;

/// Base color when the page sets no `--m3d-base`: a light clay gray.
const BASE: Rgba = Rgba::new(0.74, 0.75, 0.78, 1.0);

/// Width of point-cloud splats, CSS px.
const POINT_SIZE: f32 = 2.0;

/// Zoom per CSS px of mouse wheel (a 100 px notch zooms ×1.22).
const WHEEL_ZOOM: f32 = 0.002;

/// Zoom per CSS px of a ⌘/Ctrl trackpad scroll.
const PRECISE_ZOOM: f32 = 0.01;

/// Pixels of drag one arrow key stands for.
const ARROW_PX: f32 = 40.0;

/// Share of the view one ⇧ + arrow pans.
const ARROW_PAN: f32 = 0.1;

/// Zoom of one `+` / `−`.
const KEY_ZOOM: f32 = 1.25;

/// How a stage answers wheel events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wheel {
	/// Two-finger scroll orbits the model; a mouse wheel, or ⌘/Ctrl + scroll,
	/// zooms (the file viewer, where the model is the whole view).
	Capture,
	/// The wheel scrolls the page; only ⌘/Ctrl + wheel zooms (inline figures).
	Pass,
}

/// A drag in progress.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// The pointer at the last move, viewport CSS px.
	last: [f32; 2],
	/// It pans (⇧ or the middle button) rather than orbits.
	pan:  bool,
}

/// What a wheel gesture over the stage does, decided by its first step and
/// kept to its last, momentum included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Claim {
	/// It zooms; its momentum is swallowed (the zoom stops with the fingers).
	Zoom,
	/// It orbits, momentum and all.
	Orbit,
}

/// What the painter and handlers share.
struct State {
	/// The element drawing the stage.
	node:     Option<NodeId>,
	/// How the wheel acts.
	wheel:    Wheel,
	/// The camera.
	orbit:    Orbit,
	/// The model shown.
	model:    Option<Arc<gfx::Model>>,
	/// The bounds and author's viewpoint the camera last framed.
	framed:   Option<(Bounds, Option<Viewpoint>)>,
	/// The drag in progress.
	drag:     Option<Drag>,
	/// The drag's pointer samples, for a fling.
	velocity: VelocityTracker,
	/// What the wheel gesture under way does, when the stage took it.
	claim:    Option<Claim>,
	/// `--m3d-base` as last read.
	base:     VarColor,
}

/// An element drawing a 3D model with orbit controls (see the module docs);
/// base color from the element's `--m3d-base`. Cloning shares the stage.
#[derive(Clone)]
pub struct ModelStage {
	/// The shared state.
	state: Rc<RefCell<State>>,
}

impl ModelStage {
	/// A stage showing nothing, mounted nowhere yet.
	pub fn new(wheel: Wheel) -> Self {
		Self {
			state: Rc::new(RefCell::new(State {
				node: None,
				wheel,
				orbit: Orbit::new(),
				model: None,
				framed: None,
				drag: None,
				velocity: VelocityTracker::default(),
				claim: None,
				base: VarColor::default(),
			})),
		}
	}

	/// Makes `node` draw this stage and take its input: class `m3d-stage`,
	/// focusable, with its painter and handlers. Mounting on a new element
	/// (a rebuilt DOM) moves the stage there, camera and all.
	pub fn mount<A: HasUi>(&self, ui: &mut Ui<A>, node: NodeId) {
		let dragging = {
			let mut st = self.state.borrow_mut();
			st.node = Some(node);
			st.drag.is_some()
		};
		ui.add_class(node, "m3d-stage");
		ui.set_attr(node, "tabindex", "0");
		if dragging {
			// The element under a drag was rebuilt: the new one holds the
			// pointer until the release.
			ui.set_pointer_capture(node);
			ui.add_class(node, "dragging");
		}
		let state = Rc::clone(&self.state);
		ui.set_painter(node, Some(Rc::new(move |cx: &mut PaintCx<'_>| paint(&state, cx))));
		let on = |ui: &mut Ui<A>, kind, f: fn(&mut Ui<A>, &RefCell<State>, &mut Event)| {
			let state = Rc::clone(&self.state);
			ui.on(node, kind, move |app: &mut A, ev: &mut Event| f(app.ui(), &state, ev));
		};
		on(ui, EventKind::PointerDown, down);
		on(ui, EventKind::PointerMove, moved);
		on(ui, EventKind::PointerUp, up);
		on(ui, EventKind::PointerCancel, lost);
		on(ui, EventKind::LostPointerCapture, lost);
		on(ui, EventKind::DblClick, home);
		on(ui, EventKind::SmartMagnify, home);
		on(ui, EventKind::Wheel, wheel);
		on(ui, EventKind::Magnify, magnify);
		on(ui, EventKind::KeyDown, key);
	}

	/// Shows `model` (`None`: nothing), seen from `viewpoint` when the file
	/// names one (VRML's `Viewpoint`), else framed by its bounds. New bounds
	/// or a new viewpoint move the camera's home; the camera goes there
	/// unless the user moved it, so a model growing while it streams stays
	/// framed.
	pub fn show<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		model: Option<Arc<gfx::Model>>,
		viewpoint: Option<Viewpoint>,
	) {
		let mut st = self.state.borrow_mut();
		let bounds = model
			.as_ref()
			.and_then(|m| m.bounds())
			.map(|[min, max]| Bounds { min, max });
		if let Some(bounds) = bounds
			&& st.framed != Some((bounds, viewpoint))
		{
			st.orbit.frame(bounds, viewpoint.as_ref());
			st.framed = Some((bounds, viewpoint));
		}
		st.model = model;
		repaint(ui, &st);
	}

	/// Flies the camera home (jumps under reduced motion).
	pub fn reset<A: 'static>(&self, ui: &mut Ui<A>) {
		let mut st = self.state.borrow_mut();
		let (now, instant) = (ui.now, ui.reduced_motion);
		st.orbit.home(now, instant);
		repaint(ui, &st);
	}

	/// Whether the user moved the camera since it was last home.
	pub fn touched(&self) -> bool {
		self.state.borrow().orbit.touched()
	}

	/// Whether a model is shown.
	pub fn has_model(&self) -> bool {
		self.state.borrow().model.is_some()
	}

	/// The model shown, if any (what the last [`Self::show`] gave).
	pub fn model(&self) -> Option<Arc<gfx::Model>> {
		self.state.borrow().model.clone()
	}
}

/// Marks the stage's element for repaint, when it is in the document.
fn repaint<A: 'static>(ui: &mut Ui<A>, st: &State) {
	if let Some(node) = st.node.filter(|&n| ui.contains(n)) {
		ui.mark_paint(node);
	}
}

/// The stage painter: advances the camera's fling or flight and draws the
/// model over the content box.
fn paint(state: &RefCell<State>, cx: &mut PaintCx<'_>) {
	let mut st = state.borrow_mut();
	st.base.sync(cx.style, "--m3d-base");
	let Some(model) = st.model.clone() else {
		return;
	};
	if st.orbit.tick(cx.now) {
		cx.request_frame();
	}
	let rect = cx.content;
	if rect.w <= 0.0 || rect.h <= 0.0 {
		return;
	}
	let m = st.orbit.matrices(rect.w / rect.h);
	let view = gfx::ModelView {
		clip:       m.clip,
		view:       m.view,
		base:       st.base.get(BASE),
		point_size: POINT_SIZE,
	};
	cx.scene.model(rect, gfx::Radii::default(), &model, &view);
}

/// A press: the primary button orbits (pans with ⇧), the middle one pans.
fn down<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let pan = match ev.button {
		PointerButton::Primary => ev.mods.shift,
		PointerButton::Auxiliary => true,
		_ => return,
	};
	let mut st = state.borrow_mut();
	if st.model.is_none() {
		return;
	}
	ev.prevent();
	st.orbit.stop();
	st.drag = Some(Drag { last: [ev.x, ev.y], pan });
	st.velocity.reset();
	st.velocity.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	ui.focus(ev.current);
	ui.set_pointer_capture(ev.current);
	ui.add_class(ev.current, "dragging");
	repaint(ui, &st);
}

/// The pointer moved: a drag orbits or pans by the distance moved.
fn moved<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let mut st = state.borrow_mut();
	let Some(drag) = st.drag else {
		return;
	};
	let delta = [ev.x - drag.last[0], ev.y - drag.last[1]];
	st.drag = Some(Drag { last: [ev.x, ev.y], ..drag });
	st.velocity.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	if drag.pan {
		let view = st.node.map_or([1.0; 2], |n| ui.box_size(n));
		st.orbit.pan(delta, view);
	} else {
		st.orbit.rotate(delta);
	}
	repaint(ui, &st);
}

/// The pointer lifted: an orbit flings on at the release speed.
fn up<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let mut st = state.borrow_mut();
	let Some(drag) = st.drag.take() else {
		return;
	};
	ui.remove_class(ev.current, "dragging");
	if !drag.pan && !ui.reduced_motion {
		let (vx, vy) = st.velocity.velocity(ev.time);
		#[expect(clippy::cast_possible_truncation, reason = "px/s, clamped by the tracker")]
		st.orbit.fling([vx as f32, vy as f32], ev.time);
	}
	repaint(ui, &st);
}

/// The press ended without a release: the drag stops where it is.
fn lost<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, _ev: &mut Event) {
	let mut st = state.borrow_mut();
	if st.drag.take().is_some()
		&& let Some(node) = st.node.filter(|&n| ui.contains(n))
	{
		ui.remove_class(node, "dragging");
	}
}

/// A double-click or two-finger double tap: fly home.
fn home<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	if ev.kind == EventKind::DblClick && ev.button != PointerButton::Primary {
		return;
	}
	let mut st = state.borrow_mut();
	if st.model.is_none() {
		return;
	}
	ev.prevent();
	st.orbit.home(ev.time, ui.reduced_motion);
	repaint(ui, &st);
}

/// Wheel and two-finger scroll, per [`Wheel`]. A gesture the stage takes is
/// consumed whole: its later steps and the momentum coasting on after the
/// fingers lift stay the stage's even once ⌘/Ctrl is let go, so a zoom never
/// scrolls the page around the model.
fn wheel<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let mut st = state.borrow_mut();
	if st.model.is_none() {
		return;
	}
	// A trackpad scroll's first step or a mouse tick starts a new gesture.
	let coasting = ev.momentum != ScrollPhase::None;
	if ev.phase == ScrollPhase::Began || (ev.phase == ScrollPhase::None && !coasting) {
		st.claim = None;
	}
	let chord = ev.mods.meta || ev.mods.ctrl;
	let claim = match (st.claim, st.wheel, chord, ev.precise) {
		(Some(claim), ..) => claim,
		(None, _, true, _) | (None, Wheel::Capture, false, false) => Claim::Zoom,
		(None, Wheel::Capture, false, true) => Claim::Orbit,
		(None, Wheel::Pass, false, _) => return,
	};
	st.claim = Some(claim);
	ev.prevent();
	ev.stop();
	let [dx, dy] = ev.delta;
	match claim {
		Claim::Zoom if coasting => return,
		Claim::Zoom => {
			let rate = if ev.precise { PRECISE_ZOOM } else { WHEEL_ZOOM };
			st.orbit.zoom((-dy * rate).exp());
		},
		// Natural scrolling: the model turns the way the fingers move.
		Claim::Orbit => {
			st.orbit.stop();
			st.orbit.rotate([-dx, -dy]);
		},
	}
	repaint(ui, &st);
}

/// Pinch: zoom.
fn magnify<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let mut st = state.borrow_mut();
	if st.model.is_none() || !ev.scale.is_finite() || ev.scale <= 0.0 {
		return;
	}
	ev.prevent();
	ev.stop();
	st.orbit.zoom(ev.scale);
	repaint(ui, &st);
}

/// The stage's keys (see the module docs); none with ⌘, Ctrl or ⌥, which
/// stay the app's.
fn key<A: 'static>(ui: &mut Ui<A>, state: &RefCell<State>, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	let mods = press.mods;
	if mods.meta || mods.ctrl || mods.alt {
		return;
	}
	let mut st = state.borrow_mut();
	if st.model.is_none() {
		return;
	}
	let arrow = match press.key {
		Key::Left => Some([-1.0, 0.0]),
		Key::Right => Some([1.0, 0.0]),
		Key::Up => Some([0.0, -1.0]),
		Key::Down => Some([0.0, 1.0]),
		_ => None,
	};
	match (arrow, press.latin_key()) {
		(Some([x, y]), _) if mods.shift => {
			let view = st.node.map_or([1.0; 2], |n| ui.box_size(n));
			st.orbit
				.pan([x * view[0] * ARROW_PAN, y * view[1] * ARROW_PAN], view);
		},
		(Some([x, y]), _) => st.orbit.rotate([x * ARROW_PX, y * ARROW_PX]),
		(None, Key::Char('=' | '+')) => st.orbit.zoom(KEY_ZOOM),
		(None, Key::Char('-')) => st.orbit.zoom(1.0 / KEY_ZOOM),
		(None, Key::Char('0') | Key::Home) => st.orbit.home(ev.time, ui.reduced_motion),
		_ => return,
	}
	ev.prevent();
	ev.stop();
	repaint(ui, &st);
}
