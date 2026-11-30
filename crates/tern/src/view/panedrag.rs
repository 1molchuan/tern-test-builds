//! Split drag and drop: rearranging panes by dragging them.
//!
//! **Handles.** The grid itself owns the mouse (selection, and mouse
//! reporting for full-screen programs), so an ⌥-drag would fight both;
//! instead each pane shows a slim grip (`.tn-grip`, top center on its edge,
//! clear of the grid; it grows into a dotted pill when pointed at) on hover,
//! which is the handle (a touch-first window shows a split pane's
//! outright: fingers hover nothing); a tab's only pane has one too, so it
//! can merge into another tab (its own tab closes). A press on a handle,
//! mouse, pen or finger, arms the drag; past [`THRESHOLD`] px of travel the
//! pane leaves as a system drag (`Document::start_drag`, HTML5 semantics)
//! carrying `tern-pane:<id>` text, which on iOS, Android and the web stays
//! inside the window, following the press. A click on the grip (no drag) opens
//! the pane menu under it ([`menus::grip_menu`](super::menus::grip_menu)).
//!
//! **Targets.** While the drag is over another pane of the tab, a
//! translucent accent overlay (`.tn-drop`) fills where it will land: the
//! half nearest the pointer (left, right, top, bottom: a split on that
//! side) or the center (swap). Dropping moves the pane in the split tree
//! ([`Session::move_pane`](crate::session::Session::move_pane)) and the
//! panes fly to their new slots (`stage`'s motion). Tabs in the tab bar
//! and the vertical tab list accept
//! it too ([`attach_tab`]): the pane moves into that tab, in any session.
//! A drag that rests on another tab for [`SPRING_MS`] opens that tab under
//! it, so what is dragged can land on a place of its choosing there.
//! A Workplane and what lies on it take a drag their own way
//! ([`workplane::drop`]): on the plane a terminal block lies as a sheet
//! where it is dropped, on a sheet or a tile any pane hangs off that sheet.
//! The New tab button (+), the session button and the vertical list's
//! session heads take it into a new tab of that session ([`attach_space`]);
//! the parked panes' pile on the
//! stage's bottom edge parks it (`park`). A card dragged out of the pile is
//! a parked pane on the same drag: it lands as a pane does, a swap parking
//! the pane it lands on. A pane dropped on itself or
//! its own tab changes nothing; one dropped on another host's session or
//! tab stays put and a toast says why; Esc or dropping elsewhere cancels.
//! Files dragged over a pane land in the same zones and show where on the
//! same overlay ([`edge_at`], [`show_on_pane`], from `files::drag`): an
//! edge's half opens them in a split there, the center (no swap) gives
//! them to the pane; the New tab button opens them in new tabs.
//!
//! **New blocks.** The icons of the New tab button's strip
//! ([`addstrip`](super::addstrip)) are handles too: one dragged out carries
//! `tern-block:<command>` and, dropped on a pane, opens its block in the
//! half nearest the pointer (never a swap or a float;
//! [`addstrip::land`](super::addstrip::land)). Only panes take it, and a
//! Workplane, where the terminal starts as a sheet and any block hangs off
//! the sheet it is dropped on.
//!
//! **Keyboard.** ⌃⌥←↑→↓ moves the focused pane past its neighbor that way
//! (or to that edge of the tab), and the palette's Move pane to tab… and
//! Move pane to session… are the drops onto a tab and a session (see
//! `keys`).

use stencil_i18n::tr;
use stencil_kit::drag::{self, Arm, Axis, Zone};
use stencil_math::{Size, Vec2};
use stencil_tern_icons::Icon;
use stencil_ui::{
	DragData, DragOps, DropOp, Event, EventKind, InlineStyle, NodeId, PointerButton,
	css::{Length, Property as P},
	ui,
};

use super::{Tern, commands::Command, workplane};
use crate::{
	layout::{Dir, Place, Rect},
	session::hosts::host_of,
};

/// Pointer travel (px) before a press on a handle becomes a drag (the
/// parked panes' pile slides past it too, `park`).
pub const THRESHOLD: f32 = 4.0;
/// How long a drag rests on a tab before that tab opens under it (ms).
const SPRING_MS: f64 = 600.0;
/// What a dragged pane's text payload starts with.
pub const PAYLOAD: &str = "tern-pane:";
/// What a dragged new block's text payload starts with (its command's id
/// follows).
const BLOCK_PAYLOAD: &str = "tern-block:";
/// Share of a pane's width and height around its center that swaps.
const SWAP_ZONE: f32 = 0.34;
/// Share of a pane's width and height at each corner that floats the
/// dragged pane there as a picture in picture.
const CORNER_ZONE: f32 = 0.2;

/// What a drag over the stage carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dragged {
	/// A pane, moving to a new place.
	Pane(u64),
	/// A new block out of the New tab button's strip, `Command` opening it
	/// where it lands ([`super::addstrip`]).
	Block(Command),
}

impl Dragged {
	/// The pane, when one moves.
	pub const fn pane(self) -> Option<u64> {
		match self {
			Self::Pane(pane) => Some(pane),
			Self::Block(_) => None,
		}
	}

	/// What a drop does with it: a pane moves, a block is new.
	const fn op(self) -> DropOp {
		match self {
			Self::Pane(_) => DropOp::Move,
			Self::Block(_) => DropOp::Copy,
		}
	}

	/// Where it lands dropped at (`fx`, `fy`), in fractions of a pane: a
	/// pane where [`place_at`] says, a new block on the nearest edge.
	fn place(self, fx: f32, fy: f32) -> Place {
		match self {
			Self::Pane(_) => place_at(fx, fy),
			Self::Block(_) => Place::Edge(nearest_edge(fx, fy)),
		}
	}
}

/// Where a drag over the stage would land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hover {
	/// The pane under the pointer.
	pub pane:  u64,
	/// Where on it.
	pub place: Place,
}

/// The drag state.
#[derive(Debug, Default)]
pub struct PaneDrag {
	/// A pressed handle: what it picks up and where the press started.
	press:    Option<(Dragged, Arm)>,
	/// What is being dragged.
	dragging: Option<Dragged>,
	/// Where it would land.
	hover:    Option<Hover>,
	/// `.tn-drop`, the overlay.
	overlay:  NodeId,
	/// The overlay's label.
	label:    NodeId,
	/// The pane the overlay shows dropped files landing on.
	files_on: Option<u64>,
	/// The Workplane, or the card on one, the overlay shows a landing on.
	on_plane: Option<u64>,
	/// The tab the drag rests on (its index), and since when (app ms).
	resting:  Option<(usize, f64)>,
}

impl PaneDrag {
	/// What is being dragged.
	pub const fn dragging(&self) -> Option<Dragged> {
		self.dragging
	}

	/// Where it would land.
	pub const fn hover(&self) -> Option<Hover> {
		self.hover
	}
}

/// How far below a pane's top edge (viewport px) the pointer shows its grip.
const GRIP_REACH: f32 = 24.0;

/// Mounts the overlay into the stage and the document-level listeners.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<div class="tn-drop" aria-hidden="true"><span ref=label class="tn-drop-l"/></div>
	);
	app.pane_drag.overlay = r.root;
	app.pane_drag.label = r.label;
	let body = app.ui.body();
	app.ui.on(body, EventKind::PointerMove, pointermove);
	app.ui
		.on(body, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| app.pane_drag.press = None);
	app.ui
		.on(body, EventKind::DragEnd, |app: &mut Tern, _: &mut Event| end(app));
}

/// Makes pane `pane`'s view a drop target and gives it its grip.
///
/// The view takes a dragged pane in the capture phase, so the content inside
/// (an editor, a page) never sees the drag nor takes its payload as dropped
/// text; other drags pass on to it.
pub fn attach_pane(ui: &mut stencil_ui::Ui<Tern>, root: NodeId, pane: u64) {
	ui!(ui, root =>
		<button class="tn-grip" title={tr!("stage.panedrag.drag_to_move_the_pane_click_for")}
			aria-label={tr!("stage.panedrag.pane_menu")} aria-haspopup="menu"
			on:pointerdown={move |app: &mut Tern, ev| {
				if !middle_close(app, pane, ev) {
					arm(app, Dragged::Pane(pane), ev);
				}
			}}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				super::menus::grip_menu(app, pane, ev.current);
			}}><i:grip/></button>
	);
	// The grip shows once the pointer comes near the pane's top edge
	// (`.near-top`, stage.css), not wherever it is in the pane.
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		let top = app.ui.rect_now(root).y;
		app.ui
			.toggle_class(root, "near-top", ev.y - top <= GRIP_REACH);
	});
	ui.on(root, EventKind::PointerLeave, move |app: &mut Tern, _: &mut Event| {
		app.ui.remove_class(root, "near-top");
	});
	for kind in [EventKind::DragEnter, EventKind::DragOver] {
		ui.on_capture(root, kind, move |app: &mut Tern, ev: &mut Event| {
			over_pane(app, pane, root, ev);
		});
	}
	ui.on(root, EventKind::DragLeave, move |app: &mut Tern, _: &mut Event| leave(app, pane));
	ui.on_capture(root, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		drop_on_pane(app, pane, ev);
	});
}

/// A drag of ours rests on tab `index`: once it has for [`SPRING_MS`] the
/// tab opens, so what is dragged can land on a place in it. The drag's
/// events tell, and the clock does for a pointer held still.
fn rest(app: &mut Tern, index: usize) {
	if app.session.nav.active == index || index >= app.session.tabs.len() {
		app.pane_drag.resting = None;
		return;
	}
	let now = app.ui.now;
	match app.pane_drag.resting {
		Some((at, since)) if at == index => {
			if now - since >= SPRING_MS {
				spring(app, index);
			}
		},
		_ => {
			app.pane_drag.resting = Some((index, now));
			app.ui.after(SPRING_MS, move |app: &mut Tern| {
				if app.pane_drag.resting == Some((index, now)) {
					spring(app, index);
				}
			});
		},
	}
}

/// Opens tab `index` under the drag that rested on it.
fn spring(app: &mut Tern, index: usize) {
	app.pane_drag.resting = None;
	super::tabbar::select(app, index);
}

/// Makes tab `index`'s element `node` (in any tab list) take dropped panes,
/// and open under a drag that rests on it ([`rest`]).
pub fn attach_tab(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, index: usize) {
	let over = move |app: &mut Tern, ev: &mut Event| {
		if app.pane_drag.dragging.is_none() || !ev.kinds.text {
			return;
		}
		if let Some(pane) = accepts(app, ev) {
			let tab = app.session.tabs.get(index);
			let own = tab.is_some_and(|t| t.root.contains(pane));
			ev.set_drop_operation((!own).then_some(DropOp::Move));
			ev.stop();
			let fits = tab.is_some_and(|t| host_of(t.space) == host_of(pane));
			app.ui.toggle_class(node, "drop", !own && fits);
		}
		// Last: the tab opening draws the tabs anew.
		rest(app, index);
	};
	ui.on(node, EventKind::DragEnter, over);
	ui.on(node, EventKind::DragOver, over);
	ui.on(node, EventKind::DragLeave, move |app: &mut Tern, _: &mut Event| {
		app.ui.remove_class(node, "drop");
		app.pane_drag.resting.take_if(|(at, _)| *at == index);
	});
	ui.on(node, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		app.ui.remove_class(node, "drop");
		let Some(pane) = payload(ev) else {
			return;
		};
		ev.stop();
		clear(app);
		// A refusal (another host) toasts.
		if app.session.move_pane_to_tab(pane, index) {
			app.session.focus(pane);
		}
		app.render();
	});
}

/// Makes element `node` take dropped panes into a new tab of space `space`
/// (`None`: the current one, for the tab bar's New tab and session buttons).
pub fn attach_space(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, space: Option<u64>) {
	let over = move |app: &mut Tern, ev: &mut Event| {
		let Some(pane) = accepts(app, ev) else {
			return;
		};
		let s = &app.session;
		let space = space.unwrap_or(s.space);
		// A tab's only pane is already a tab of its own session.
		let own = !s.parked(pane)
			&& s
				.tabs
				.iter()
				.find(|t| t.holds(pane))
				.is_none_or(|t| t.space == space && t.root.leaves() == [pane]);
		ev.set_drop_operation((!own).then_some(DropOp::Move));
		ev.stop();
		let fits = !own && host_of(pane) == host_of(space);
		app.ui.toggle_class(node, "drop", fits);
	};
	ui.on(node, EventKind::DragEnter, over);
	ui.on(node, EventKind::DragOver, over);
	ui.on(node, EventKind::DragLeave, move |app: &mut Tern, _: &mut Event| {
		app.ui.remove_class(node, "drop");
	});
	ui.on(node, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		app.ui.remove_class(node, "drop");
		let Some(pane) = payload(ev) else {
			return;
		};
		ev.stop();
		clear(app);
		let space = space.unwrap_or(app.session.space);
		// A refusal (another host) toasts.
		if app.session.move_pane_to_space(pane, space) {
			app.session.focus(pane);
		}
		app.render();
	});
}

/// A middle press on a handle of pane `pane` (its grip or header) closes
/// it, as one on a tab closes the tab; returns whether it did.
pub fn middle_close(app: &mut Tern, pane: u64, ev: &mut Event) -> bool {
	if ev.button != PointerButton::Auxiliary {
		return false;
	}
	ev.prevent();
	ev.stop();
	super::guard::close(app, super::guard::Target::Pane(pane));
	true
}

/// A primary press on a handle (a pane's, or a strip block's icon): arms a
/// drag of `dragged`.
pub fn arm(app: &mut Tern, dragged: Dragged, ev: &Event) {
	if ev.button == PointerButton::Primary && !ev.mods.secondary {
		app.pane_drag.press = Some((dragged, Arm::new(Vec2::new(ev.x, ev.y), THRESHOLD, Axis::Both)));
	}
}

/// Past the threshold, an armed press starts the system drag.
fn pointermove(app: &mut Tern, ev: &mut Event) {
	let _span = tracing::trace_span!("pane_drag").entered();
	let Some((dragged, arm)) = &mut app.pane_drag.press else {
		return;
	};
	if !arm.advance(Vec2::new(ev.x, ev.y)) {
		return;
	}
	let dragged = *dragged;
	app.pane_drag.press = None;
	start(app, dragged);
}

/// Starts the system drag of `dragged`, from a handle's press past the
/// threshold (or a parked pane's card pulled out of the pile, `park`).
pub fn start(app: &mut Tern, dragged: Dragged) {
	begin(app, dragged);
	let text = match dragged {
		Dragged::Pane(pane) => format!("{PAYLOAD}{pane}"),
		Dragged::Block(command) => format!("{BLOCK_PAYLOAD}{}", command.id()),
	};
	let data = DragData { text: Some(text), ..DragData::default() };
	app.ui.start_drag(data, None, DragOps::from(dragged.op()));
}

/// Marks `dragged` as dragged (the drag started, or a scenario says so): a
/// pane's view, or a parked pane's card, is lifted.
pub fn begin(app: &mut Tern, dragged: Dragged) {
	app.pane_drag.dragging = Some(dragged);
	let Dragged::Pane(pane) = dragged else {
		return;
	};
	let html = app.ui.root();
	app.ui.add_class(html, "tn-dragging");
	if app.session.parked(pane) {
		super::park::lift(app, pane, true);
	} else if let Some(view) = app.stage.pane_root(pane) {
		app.ui.add_class(view, "lifted");
	}
}

/// The dragged pane, when the drag over the window is ours (the parked
/// panes' pile takes it too, `park::pile`; a new block is no pane).
pub fn accepts(app: &Tern, ev: &Event) -> Option<u64> {
	app.pane_drag
		.dragging
		.and_then(Dragged::pane)
		.filter(|_| ev.kinds.text)
}

/// The pane a drop carries (`tern-pane:<id>`).
pub fn payload(ev: &Event) -> Option<u64> {
	dropped(ev).and_then(Dragged::pane)
}

/// What a drop carries: a pane (`tern-pane:<id>`) or a strip's block
/// (`tern-block:<command>`).
fn dropped(ev: &Event) -> Option<Dragged> {
	let text = ev.data.as_ref()?.text.as_deref()?;
	if let Some(id) = text.strip_prefix(PAYLOAD) {
		return id.trim().parse().ok().map(Dragged::Pane);
	}
	let id = text.strip_prefix(BLOCK_PAYLOAD)?.trim();
	super::addstrip::BLOCKS
		.iter()
		.find(|(_, command)| command.id() == id)
		.map(|&(_, command)| Dragged::Block(command))
}

/// Where a pointer at (`fx`, `fy`), in fractions of a pane, lands: a
/// corner square floats it there, the center swaps, else the nearest edge.
pub fn place_at(fx: f32, fy: f32) -> Place {
	let (left, right) = (fx < CORNER_ZONE, fx > 1.0 - CORNER_ZONE);
	let (top, bottom) = (fy < CORNER_ZONE, fy > 1.0 - CORNER_ZONE);
	if (left || right) && (top || bottom) {
		return Place::Float(crate::layout::Corner::of(right, bottom));
	}
	edge_at(fx, fy).map_or(Place::Swap, Place::Edge)
}

/// The edge a drop at (`fx`, `fy`), in fractions of a pane, splits: the
/// nearest one, `None` in the center (a dragged pane's swap). Dropped files
/// land in these zones too (`files::drag`), the center taking them.
pub fn edge_at(fx: f32, fy: f32) -> Option<Dir> {
	let center = drag::row_zone(fx, 0.0, 1.0, SWAP_ZONE) == Zone::Into
		&& drag::row_zone(fy, 0.0, 1.0, SWAP_ZONE) == Zone::Into;
	(!center).then(|| nearest_edge(fx, fy))
}

/// The edge of a pane nearest (`fx`, `fy`), in fractions of it.
fn nearest_edge(fx: f32, fy: f32) -> Dir {
	[(fx, Dir::Left), (1.0 - fx, Dir::Right), (fy, Dir::Up), (1.0 - fy, Dir::Down)]
		.into_iter()
		.min_by(|a, b| a.0.total_cmp(&b.0))
		.map_or(Dir::Right, |(_, dir)| dir)
}

/// A drag over pane `pane` (view `root`): answers it and shows where it
/// would land.
fn over_pane(app: &mut Tern, pane: u64, root: NodeId, ev: &mut Event) {
	let Some(dragged) = app.pane_drag.dragging.filter(|_| ev.kinds.text) else {
		return;
	};
	ev.stop();
	if let Some(plane) = app.session.workplane_of(pane) {
		let landing = workplane::drop::landing(app, plane, pane, dragged, Vec2::new(ev.x, ev.y));
		ev.set_drop_operation(landing.map(|_| dragged.op()));
		set_hover(app, None);
		workplane::drop::show(app, plane, landing);
		app.pane_drag.on_plane = landing.map(|_| pane);
		return;
	}
	// A picture in picture is no split target, and a block that has its tab
	// to itself takes no block in.
	if dragged == Dragged::Pane(pane) || app.session.is_pip(pane) || app.session.indivisible(pane) {
		ev.set_drop_operation(None);
		set_hover(app, None);
		return;
	}
	let r = app.ui.rect(root);
	if r.w <= 0.0 || r.h <= 0.0 {
		return;
	}
	ev.set_drop_operation(Some(dragged.op()));
	let place = dragged.place((ev.x - r.x) / r.w, (ev.y - r.y) / r.h);
	set_hover(app, Some(Hover { pane, place }));
}

/// The drag left pane `pane`: its overlay goes (the next pane's enter
/// comes first and its over re-shows one).
fn leave(app: &mut Tern, pane: u64) {
	if app.pane_drag.hover.is_some_and(|h| h.pane == pane) {
		set_hover(app, None);
	}
	if app.pane_drag.on_plane.take_if(|on| *on == pane).is_some() {
		show_zone(app, None);
	}
}

/// A drop on pane `pane`: moves the dragged pane, or opens the dragged
/// block, where the overlay showed.
fn drop_on_pane(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(dropped) = dropped(ev) else {
		return;
	};
	ev.stop();
	if let Some(plane) = app.session.workplane_of(pane) {
		let landing = workplane::drop::landing(app, plane, pane, dropped, Vec2::new(ev.x, ev.y));
		clear(app);
		if let Some(landing) = landing {
			workplane::drop::commit(app, plane, dropped, landing);
		}
		return;
	}
	let hover = app.pane_drag.hover.filter(|h| h.pane == pane);
	let r = app.stage.pane_root(pane).map(|n| app.ui.rect(n));
	let place = hover.map(|h| h.place).or_else(|| {
		r.filter(|r| r.w > 0.0 && r.h > 0.0)
			.map(|r| dropped.place((ev.x - r.x) / r.w, (ev.y - r.y) / r.h))
	});
	let outcome = match place {
		Some(place) => drag::Finish::Commit(Some((dropped, pane, place))),
		None => drag::Finish::Cancel(None),
	};
	finish_pane(app, outcome);
}

/// Commits a pane target or clears a refused drop.
fn finish_pane(app: &mut Tern, outcome: drag::Finish<Option<(Dragged, u64, Place)>>) {
	drag::finish(
		app,
		outcome,
		|app, target| {
			clear(app);
			if let Some((dropped, pane, place)) = target {
				commit_pane(app, dropped, pane, place);
			}
		},
		|app, _| clear(app),
		None,
	);
}

/// Performs a pane drop at the resolved place.
fn commit_pane(app: &mut Tern, dropped: Dragged, pane: u64, place: Place) {
	let moved = match (dropped, place) {
		(Dragged::Pane(moved), _) => moved,
		(Dragged::Block(command), Place::Edge(dir)) => {
			super::addstrip::land(app, command, pane, dir);
			return;
		},
		(Dragged::Block(_), _) => return,
	};
	let landed = if app.session.parked(moved) {
		super::park::deal_onto(app, moved, pane, place)
	} else {
		app.session.move_pane(moved, pane, place)
	};
	if landed {
		app.session.focus(if matches!(place, Place::Float(_)) {
			pane
		} else {
			moved
		});
		app.render();
	}
}

/// Shows, moves or hides the overlay.
pub fn set_hover(app: &mut Tern, hover: Option<Hover>) {
	if app.pane_drag.hover == hover {
		return;
	}
	app.pane_drag.hover = hover;
	let (overlay, label) = (app.pane_drag.overlay, app.pane_drag.label);
	let stage = app.ui.box_size(app.stage.root());
	let moved = app.pane_drag.dragging.and_then(Dragged::pane);
	let size = moved
		.and_then(|p| app.session.pane(p))
		.map_or(crate::session::pip::TERMINAL_SIZE, crate::session::pip::default_size);
	// The glimpse takes a pane's place until it closes: no swap.
	let glimpse = moved.is_some_and(|p| app.session.is_glimpse(p));
	let area = hover.and_then(|h| {
		let tab = app.session.tab()?;
		let (panes, _) = tab.root.layout(crate::layout::FULL);
		let r = panes.iter().find(|(id, _)| *id == h.pane)?.1;
		Some((zone(r, h.place, stage, size), h.place))
	});
	let ui = &mut app.ui;
	ui.toggle_class(overlay, "on", area.is_some());
	let Some((z, place)) = area else {
		return;
	};
	place_overlay(ui, overlay, z);
	ui.toggle_class(overlay, "swap", place == Place::Swap);
	ui.toggle_class(overlay, "float", matches!(place, Place::Float(_)));
	ui.set_text(label, &match place {
		Place::Swap if glimpse => tr!("stage.panedrag.open_here"),
		Place::Swap => tr!("stage.panedrag.swap"),
		Place::Edge(Dir::Left) => tr!("stage.panedrag.left"),
		Place::Edge(Dir::Right) => tr!("stage.panedrag.right"),
		Place::Edge(Dir::Up) => tr!("stage.panedrag.top"),
		Place::Edge(Dir::Down) => tr!("stage.panedrag.bottom"),
		Place::Float(_) => tr!("stage.panedrag.picture_in_picture"),
	});
}

/// Puts the overlay over `z` (fractions of the stage).
fn place_overlay(ui: &mut stencil_ui::Ui<Tern>, overlay: NodeId, z: Rect) {
	ui.set_style(
		overlay,
		InlineStyle::new()
			.with(P::Left, Length::Percent(z.x * 100.0))
			.with(P::Top, Length::Percent(z.y * 100.0))
			.with(P::Width, Length::Percent(z.w * 100.0))
			.with(P::Height, Length::Percent(z.h * 100.0)),
	);
}

/// Shows the overlay over `zone` (fractions of the stage) labeled as
/// given, or hides it: a picture in picture's armed dock previews the part
/// the docked block will take.
pub fn show_zone(app: &mut Tern, zone: Option<(Rect, &str)>) {
	app.pane_drag.hover = None;
	app.pane_drag.files_on = None;
	let (overlay, label) = (app.pane_drag.overlay, app.pane_drag.label);
	let ui = &mut app.ui;
	ui.toggle_class(overlay, "on", zone.is_some());
	ui.toggle_class(overlay, "swap", false);
	ui.toggle_class(overlay, "float", false);
	if let Some((z, text)) = zone {
		place_overlay(ui, overlay, z);
		ui.set_text(label, text);
	}
}

/// Shows the overlay over the part of pane `pane` dropped files at `place`
/// land in (an edge: the half a split there takes; `Swap`: the pane
/// itself, as a centered card) labeled as given, or hides it.
pub fn show_on_pane(app: &mut Tern, target: Option<(u64, Place, &str)>) {
	let stage = app.ui.box_size(app.stage.root());
	let area = target.and_then(|(pane, place, label)| {
		let r = pane_rect(app, pane)?;
		Some((pane, zone(r, place, stage, crate::session::pip::TERMINAL_SIZE), place, label))
	});
	show_zone(app, area.map(|(_, z, _, label)| (z, label)));
	app.pane_drag.files_on = area.map(|a| a.0);
	let overlay = app.pane_drag.overlay;
	app.ui
		.toggle_class(overlay, "swap", area.is_some_and(|a| a.2 == Place::Swap));
}

/// The pane [`show_on_pane`]'s overlay shows.
pub const fn zone_pane(app: &Tern) -> Option<u64> {
	app.pane_drag.files_on
}

/// Pane `pane`'s rectangle in fractions of the stage: its slot in the
/// active tab, else where it floats (a picture in picture).
fn pane_rect(app: &mut Tern, pane: u64) -> Option<Rect> {
	let tab = app.session.tab()?;
	if let Some(&(_, r)) = super::pip::laid_rects(tab)
		.iter()
		.find(|(id, _)| *id == pane)
	{
		return Some(r);
	}
	let (stage, view) = (app.stage.root(), app.stage.pane_root(pane)?);
	let (s, p) = (app.ui.rect(stage), app.ui.rect(view));
	(s.w > 0.0 && s.h > 0.0).then_some(Rect {
		x: (p.x - s.x) / s.w,
		y: (p.y - s.y) / s.h,
		w: p.w / s.w,
		h: p.h / s.h,
	})
}

/// The part of pane rectangle `r` a drop at `place` fills (a float: a
/// `PiP` of `size` px in that corner, on a stage of `stage` px).
fn zone(r: Rect, place: Place, stage: Size, size: Size) -> Rect {
	match place {
		Place::Float(corner) => {
			let inset = 12.0;
			let (sw, sh) = (stage.w.max(1.0), stage.h.max(1.0));
			let w = size.w.min(r.w * sw * 0.7) / sw;
			let h = size.h.min(r.h * sh * 0.7) / sh;
			let x = if corner.right() {
				r.x + r.w - w - inset / sw
			} else {
				r.x + inset / sw
			};
			let y = if corner.bottom() {
				r.y + r.h - h - inset / sh
			} else {
				r.y + inset / sh
			};
			Rect { x, y, w, h }
		},
		Place::Swap => r,
		Place::Edge(Dir::Left) => Rect { w: r.w / 2.0, ..r },
		Place::Edge(Dir::Right) => Rect { x: r.center().x, w: r.w / 2.0, ..r },
		Place::Edge(Dir::Up) => Rect { h: r.h / 2.0, ..r },
		Place::Edge(Dir::Down) => Rect { y: r.center().y, h: r.h / 2.0, ..r },
	}
}

/// Clears the drag: overlay, lifted pane or card, a dragged glimpse's lean,
/// highlighted tabs.
pub fn clear(app: &mut Tern) {
	set_hover(app, None);
	if app.pane_drag.on_plane.take().is_some() {
		show_zone(app, None);
	}
	app.pane_drag.resting = None;
	super::glimpse::release_pull(app);
	if let Some(pane) = app.pane_drag.dragging.take().and_then(Dragged::pane) {
		if let Some(view) = app.stage.pane_root(pane) {
			app.ui.remove_class(view, "lifted");
		}
		super::park::lift(app, pane, false);
	}
	app.pane_drag.press = None;
	let html = app.ui.root();
	app.ui.remove_class(html, "tn-dragging");
}

/// The system ended our drag (dropped, rejected or canceled).
fn end(app: &mut Tern) {
	if app.pane_drag.dragging.is_some() {
		clear(app);
	}
}

/// Esc during a drag: cancels it; false when none runs.
pub fn cancel(app: &mut Tern) -> bool {
	let on = app.pane_drag.dragging.is_some() || app.pane_drag.press.is_some();
	if on {
		finish_pane(app, drag::Finish::Cancel(None));
	}
	on
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_pointer_picks_the_nearest_edge_or_the_center() {
		assert_eq!(place_at(0.5, 0.5), Place::Swap);
		assert_eq!(place_at(0.1, 0.5), Place::Edge(Dir::Left));
		assert_eq!(place_at(0.9, 0.4), Place::Edge(Dir::Right));
		assert_eq!(place_at(0.45, 0.05), Place::Edge(Dir::Up));
		assert_eq!(place_at(0.6, 0.95), Place::Edge(Dir::Down));
		assert_eq!(place_at(0.9, 0.95), Place::Float(crate::layout::Corner::BottomRight));
		assert_eq!(place_at(0.05, 0.1), Place::Float(crate::layout::Corner::TopLeft));
	}

	/// A pane dropped on a rendered Markdown block swaps with it: the editor
	/// inside never takes the pane's payload as dropped text.
	#[test]
	fn a_pane_dropped_on_a_markdown_block_moves_and_types_nothing() {
		use stencil_ui::{InputEvent, Modifiers, Ui, input::DragKinds};

		use crate::view::file::{self, FileRef, Open, Where};

		const TEXT: &str = "# Notes\n\nSome text.\n";
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("notes.md");
		std::fs::write(&path, TEXT).expect("write");
		let mut settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		settings.files.markdown_rendered = true;
		let session = crate::session::Session::new(settings, dir.path().to_path_buf(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let file = FileRef::local(dunce::canonicalize(&path).expect("the file"));
		let block = file::open(&mut app, Open::new(file, Where::Beside)).expect("a file block");
		let start = std::time::Instant::now();
		while file::load(&app, block) != Some(stencil_editor::Load::Ready)
			|| app.stage.file(block).is_none()
		{
			assert!(start.elapsed().as_secs() < 20, "the file never loaded");
			std::thread::sleep(std::time::Duration::from_millis(10));
			app.poll();
			app.render();
		}
		app.ui.update(1000.0);
		let leaves = |app: &Tern| app.session.tab().expect("a tab").root.leaves();
		let before = leaves(&app);
		let other = *before
			.iter()
			.find(|&&p| p != block)
			.expect("the pane beside");

		begin(&mut app, Dragged::Pane(other));
		let r = app
			.ui
			.rect(app.stage.pane_root(block).expect("the block's view"));
		let Vec2 { x, y } = r.center();
		let mods = Modifiers::default();
		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		input(&mut app, InputEvent::DragEnter { x, y, kinds, allowed: DragOps::MOVE, mods });
		assert_eq!(app.ui.input().drop_operation(), Some(DropOp::Move), "the pane takes it");
		let data = DragData { text: Some(format!("{PAYLOAD}{other}")), ..DragData::default() };
		input(&mut app, InputEvent::Drop { x, y, data, op: DropOp::Move });
		app.render();

		assert_eq!(file::text(&app, block).as_deref(), Some(TEXT));
		let after = leaves(&app);
		assert_eq!(after, before.iter().rev().copied().collect::<Vec<_>>(), "the panes swapped");
	}

	/// A pane held over another tab opens that tab once it has rested
	/// there, and not a tab it only passed over.
	#[test]
	fn a_drag_resting_on_another_tab_opens_it() {
		use stencil_ui::{InputEvent, Modifiers, Ui, input::DragKinds, run_callbacks};

		use crate::view::commands::Command;

		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let session = crate::session::Session::new(settings, std::env::temp_dir(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let pane = app.session.focus_id().expect("the first tab's shell");
		Command::NewTab.run(&mut app);
		Command::NewTab.run(&mut app);
		app.session.select_tab(0);
		app.render();
		app.ui.update(1000.0);
		let pills = app.ui.query_all(".tb-tabs .tt").expect("parses");
		assert_eq!(pills.len(), 3, "a button per tab");
		let pill = |app: &mut Tern, index: usize| app.ui.rect(pills[index]).center();

		begin(&mut app, Dragged::Pane(pane));
		let (mods, allowed) = (Modifiers::default(), DragOps::MOVE);
		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		// Passing over the second tab on the way to the third opens neither.
		let Vec2 { x, y } = pill(&mut app, 1);
		input(&mut app, InputEvent::DragEnter { x, y, kinds, allowed, mods });
		let Vec2 { x, y } = pill(&mut app, 2);
		input(&mut app, InputEvent::DragOver { x, y, allowed, mods });
		app.ui.update(1000.0 + SPRING_MS / 2.0);
		run_callbacks(&mut app);
		assert_eq!(app.session.nav.active, 0, "not yet");
		// Resting on the third does.
		app.ui.update(1000.0 + SPRING_MS + 1.0);
		run_callbacks(&mut app);
		assert_eq!(app.session.nav.active, 2);
		assert_eq!(app.pane_drag.dragging(), Some(Dragged::Pane(pane)), "the drag goes on");
	}

	/// A middle press on a block's grip closes the block, as on a tab.
	#[test]
	fn a_middle_click_on_the_grip_closes_its_block() {
		use stencil_ui::{InputEvent, Modifiers, Pointer, Ui};

		use crate::view::commands::Command;

		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			confirm_close: crate::settings::ConfirmClose::Never,
			..Default::default()
		};
		let session = crate::session::Session::new(settings, std::env::temp_dir(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		Command::SplitRight.run(&mut app);
		app.render();
		app.ui.update(1000.0);
		let leaves = |app: &Tern| app.session.tab().expect("a tab").root.leaves();
		let before = leaves(&app);
		assert_eq!(before.len(), 2);
		let pane = before[1];
		let root = app.stage.pane_root(pane).expect("the block's view");
		let grip = app
			.ui
			.query_all(".tn-grip")
			.expect("parses")
			.into_iter()
			.find(|&g| app.ui.parent(g) == Some(root))
			.expect("the block's grip");
		let r = app.ui.rect(grip);
		assert!(r.w > 0.0, "the grip is laid out");
		let Vec2 { x, y } = r.center();
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let button = PointerButton::Auxiliary;
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(leaves(&app), [before[0]], "the block closed");
	}

	/// A git block that could not open its folder (not a repository) shows a
	/// card over its whole body; the pane's grip must stay on top of it, or
	/// the block can be neither moved nor closed from its top edge.
	#[test]
	fn the_grip_of_a_git_block_on_no_repository_stays_reachable() {
		use stencil_ui::{InputEvent, Modifiers, Pointer, Ui};

		let dir = tempfile::tempdir().expect("a temp dir");
		let settings = crate::settings::Settings {
			shell: String::from("/bin/sh"),
			confirm_close: crate::settings::ConfirmClose::Never,
			..Default::default()
		};
		let session = crate::session::Session::new(settings, std::env::temp_dir(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let pane = app
			.session
			.open_git(stencil_git::repos::Place::local(dir.path().to_owned()));
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
		while app.ui.query_all(".gb.stated").expect("parses").is_empty() {
			assert!(std::time::Instant::now() < deadline, "the block never showed its card");
			std::thread::sleep(std::time::Duration::from_millis(10));
			app.poll();
			app.render();
		}
		app.ui.update(1000.0);
		let leaves = |app: &Tern| app.session.tab().expect("a tab").root.leaves();
		let before = leaves(&app);
		assert!(before.contains(&pane));
		let root = app.stage.pane_root(pane).expect("the block's view");
		let grip = app
			.ui
			.query_all(".tn-grip")
			.expect("parses")
			.into_iter()
			.find(|&g| app.ui.parent(g) == Some(root))
			.expect("the block's grip");
		let Vec2 { x, y } = app.ui.rect(grip).center();
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let button = PointerButton::Auxiliary;
		Ui::handle_input(&mut app, InputEvent::PointerDown {
			x,
			y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		Ui::handle_input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert!(!leaves(&app).contains(&pane), "the grip under the card closed its block");
	}
}
