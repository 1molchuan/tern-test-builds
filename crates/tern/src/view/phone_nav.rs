//! The phone's one back rule: where a pane is, and the way up.
//!
//! A pane is at its root or in a child page its kind pushed over it (a git
//! block's selection over its History, the file open on its diff surface
//! over the list it came from; omp's subagent over its parent). Each kind
//! names the levels above where it is ([`crumbs`], root first: the git
//! block's [`super::git::phone_crumbs`], the omp chat's
//! [`super::surface::phone_crumbs`]) and goes up them ([`pop`]).
//!
//! The phone shell ([`super::phone`]) reads them for the focused pane:
//!
//! - At the pane's root the top bar's leading button is the Deck, which opens
//!   the drawer, and a finger pulls the drawer in from the left edge.
//! - In a child page it is Back, named for the level above (`‹ Changes`): a tap
//!   goes up one level ([`back`]), the parent arriving from the left. A finger
//!   from the left edge pulls the page off to the right, following 1:1 over a
//!   chip naming where it goes ([`edge_down`]); past halfway (a light impact)
//!   or flung, it pops; short of it, it springs back.
//! - Holding Back (a long press, or a secondary click) lists every level above,
//!   the nearest first, and Workspace, which opens the drawer ([`hold`]; a
//!   medium impact).
//! - Android's Back goes up a level, and at the root opens the drawer
//!   ([`super::phone::back`]).

use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton,
	css::{Property as P, TransformFn},
	ui,
};

use super::{
	Tern,
	edge_panel::Drag,
	menus,
	touch::{self, Haptic},
};
use crate::session::Body;

/// How fast a released edge pop must move to commit however far it went,
/// or to spring back however far (px/ms).
const FLING: f32 = 0.35;
/// How long the popped page takes to leave off the right edge before its
/// parent arrives (ms; `#panel.ph-settle` in `phone.css`).
const LEAVE_MS: f64 = 180.0;
/// How long a page springing back takes to rest (ms; `#panel.ph-settle`).
const SETTLE_MS: f64 = 600.0;
/// The arrivals the shell runs (`phone.css`): a parent page's and the
/// leading button's.
const ARRIVALS: [(&str, &str); 2] = [("ph-pop-in", "phPopIn"), ("ph-in", "phNavIn")];

/// A level above where a pane is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
	/// What it is called (Back's label: `‹ Changes`).
	pub label: String,
}

/// The edge pop's state (a field of [`super::phone::Phone`]).
#[derive(Default)]
pub struct Nav {
	/// `#tn-ph-pop`: the chip under the page naming where an edge pop goes.
	chip:  NodeId,
	/// Its label.
	label: NodeId,
	/// The edge pop in progress: the page follows the finger.
	drag:  Option<Drag>,
	/// The drag is past halfway (a slow release pops): the light impact
	/// played as it crossed.
	past:  bool,
	/// Bumped by every pop and settle, so a late timer leaves a newer one
	/// alone.
	seq:   u32,
}

/// The levels above where pane `pane` is, root first; empty at its root.
pub fn crumbs(app: &Tern, pane: u64) -> Vec<Crumb> {
	match app.session.pane(pane).map(|p| &p.body) {
		_ if super::files::phone::covers(app, pane) => super::files::phone::phone_crumbs(app, pane),
		Some(Body::Git(_)) => super::git::phone_crumbs(app, pane),
		Some(Body::Program) => super::surface::phone_crumbs(app, pane),
		Some(Body::Sqlite(_)) => super::sqlite::phone::phone_crumbs(app, pane),
		Some(Body::Board(_)) => super::board::phone_crumbs(app, pane),
		Some(Body::Procs(_)) => super::procs::phone_crumbs(app, pane),
		Some(Body::Profile(_)) => super::profiler::phone_crumbs(app, pane),
		Some(Body::File(_)) => super::file::phone_crumbs(app, pane),
		_ => Vec::new(),
	}
}

/// Goes up `levels` of pane `pane`'s [`crumbs`] (past the root: to it).
pub fn pop(app: &mut Tern, pane: u64, levels: usize) {
	if levels == 0 {
		return;
	}
	let pop: fn(&mut Tern, u64, usize) = match app.session.pane(pane).map(|p| &p.body) {
		_ if super::files::phone::covers(app, pane) => super::files::phone::phone_pop,
		Some(Body::Git(_)) => super::git::phone_pop,
		Some(Body::Program) => super::surface::phone_pop,
		Some(Body::Sqlite(_)) => super::sqlite::phone::phone_pop,
		Some(Body::Board(_)) => super::board::phone_pop,
		Some(Body::Procs(_)) => super::procs::phone_pop,
		Some(Body::Profile(_)) => super::profiler::phone_pop,
		Some(Body::File(_)) => super::file::phone_pop,
		_ => return,
	};
	pop(app, pane, levels);
}

/// The levels above where the focused pane is (the one the phone shows).
pub fn here(app: &Tern) -> Vec<Crumb> {
	app.session
		.focus_id()
		.map_or_else(Vec::new, |id| crumbs(app, id))
}

/// Mounts the edge pop's chip into the window card `win` (under the
/// pane) and listens for the arrivals' ends on the pane and the top bar
/// `top`.
pub fn mount(app: &mut Tern, win: NodeId, top: NodeId) {
	let ui = &mut app.ui;
	let c = ui!(ui, win =>
		<div id="tn-ph-pop" aria-hidden="true"><i:back/><span ref=label class="ph-pop-l"/></div>
	);
	app.phone_ui.bar.nav.chip = c.root;
	app.phone_ui.bar.nav.label = c.label;
	for node in [app.regions.panel, top] {
		app.ui.on(node, EventKind::AnimationEnd, arrived);
		app.ui.on(node, EventKind::AnimationCancel, arrived);
	}
}

/// An arrival ran its course or was cut short: drops its class, so it
/// doesn't play again when the node shows next.
fn arrived(app: &mut Tern, ev: &mut Event) {
	for (class, keyframes) in ARRIVALS {
		if ev.animation.as_deref() == Some(keyframes) {
			app.ui.remove_class(ev.target, class);
		}
	}
}

/// Back: the focused pane goes up one level, its parent arriving from the
/// left; false at its root.
pub fn back(app: &mut Tern) -> bool {
	go(app, 1)
}

/// The focused pane goes up `levels`, the parent arriving; false at its
/// root.
fn go(app: &mut Tern, levels: usize) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	if crumbs(app, id).is_empty() {
		return false;
	}
	cancel(app);
	pop(app, id, levels);
	arrive(app);
	true
}

/// The parent page arrives from the left (`phPopIn`), where the popped
/// page left from.
fn arrive(app: &mut Tern) {
	app.phone_ui.bar.nav.seq = app.phone_ui.bar.nav.seq.wrapping_add(1);
	let panel = app.regions.panel;
	let chip = app.phone_ui.bar.nav.chip;
	let ui = &mut app.ui;
	ui.style(panel).clear(P::Transform);
	ui.style(chip).clear(P::Opacity).clear(P::Transform);
	ui.remove_class(chip, "ready");
	for class in ["ph-popping", "ph-settle"] {
		ui.remove_class(panel, class);
	}
	ui.add_class(panel, "ph-pop-in");
}

/// A press on Back: a secondary one (what a long press sends) holds it
/// ([`hold`]).
pub fn back_press(app: &mut Tern, ev: &mut Event) {
	if ev.button == PointerButton::Secondary {
		ev.prevent();
		ev.stop();
		hold(app, ev.current);
	}
}

/// Holding Back (`anchor`): every level above, the nearest first, then
/// Workspace, which opens the drawer; a second hold closes it.
pub fn hold(app: &mut Tern, anchor: NodeId) {
	let above = here(app);
	if above.is_empty() {
		return;
	}
	let mut items = Vec::with_capacity(above.len() + 2);
	for (up, crumb) in above.into_iter().rev().enumerate() {
		items.push(
			MenuItem::new(crumb.label)
				.lead(Icon::Back)
				.on_click(move |app: &mut Tern| {
					go(app, up + 1);
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("phone.nav.workspace"))
			.lead(Icon::AlignLeft)
			.on_click(super::phone::open),
	);
	if menus::toggle_below(app, anchor, items).is_some() {
		touch::haptic(app, Haptic::Medium);
	}
}

/// A press on the left edge in a child page: the page follows the finger
/// off to the right; false at the pane's root (the edge pulls the drawer).
pub fn edge_down(app: &mut Tern, ev: &mut Event) -> bool {
	let Some(parent) = here(app).pop() else {
		return false;
	};
	ev.prevent();
	app.ui.set_pointer_capture(ev.current);
	menus::close(app);
	app.phone_ui.bar.nav.seq = app.phone_ui.bar.nav.seq.wrapping_add(1);
	let width = app.ui.viewport.w.max(1.0);
	app.phone_ui.bar.nav.drag = Some(Drag::new(0.0, ev.x, width, ev.time));
	app.phone_ui.bar.nav.past = false;
	let panel = app.regions.panel;
	let Nav { chip, label, .. } = app.phone_ui.bar.nav;
	let ui = &mut app.ui;
	for class in ["ph-pop-in", "ph-settle"] {
		ui.remove_class(panel, class);
	}
	ui.add_class(panel, "ph-popping");
	ui.set_text(label, &parent.label);
	ui.remove_class(chip, "ready");
	true
}

/// The finger moving on the edge: the page follows it, the chip firms up
/// past halfway with a light impact; false without an edge pop.
pub fn edge_move(app: &mut Tern, ev: &Event) -> bool {
	let Some(mut drag) = app.phone_ui.bar.nav.drag else {
		return false;
	};
	drag.follow(ev.x, ev.time);
	app.phone_ui.bar.nav.drag = Some(drag);
	let past = drag.at >= 0.5;
	let crossed = past && !app.phone_ui.bar.nav.past;
	app.phone_ui.bar.nav.past = past;
	let panel = app.regions.panel;
	let chip = app.phone_ui.bar.nav.chip;
	let ui = &mut app.ui;
	ui.style(panel)
		.set(P::Transform, TransformFn::translate_x(drag.at * drag.width));
	// The chip comes out from under the page's edge, firm once it pops.
	ui.style(chip)
		.set(P::Opacity, (drag.at * 4.0).min(1.0))
		.set(P::Transform, TransformFn::translate_x((drag.at * 4.0).min(1.0).mul_add(12.0, -12.0)));
	ui.toggle_class(chip, "ready", past);
	if crossed {
		touch::haptic(app, Haptic::Light);
	}
	true
}

/// The finger let go: past halfway or flung right, the page leaves and its
/// parent arrives; else it springs back. False without an edge pop.
pub fn edge_up(app: &mut Tern) -> bool {
	let Some(drag) = app.phone_ui.bar.nav.drag.take() else {
		return false;
	};
	if drag.settles_open(FLING) {
		leave(app, drag.width);
	} else {
		settle(app);
	}
	true
}

/// The system took the pointer: the page springs back. False without an
/// edge pop.
pub fn edge_cancel(app: &mut Tern) -> bool {
	if app.phone_ui.bar.nav.drag.take().is_none() {
		return false;
	}
	settle(app);
	true
}

/// Drops an edge pop in progress (the shell went, Back came another way):
/// the page springs back.
pub fn cancel(app: &mut Tern) {
	if app.phone_ui.bar.nav.drag.take().is_some() {
		settle(app);
	}
}

/// The popped page slides off the right edge (`width` px), then the
/// focused pane goes up a level and the parent arrives.
fn leave(app: &mut Tern, width: f32) {
	app.phone_ui.bar.nav.seq = app.phone_ui.bar.nav.seq.wrapping_add(1);
	let seq = app.phone_ui.bar.nav.seq;
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	ui.remove_class(panel, "ph-popping");
	ui.add_class(panel, "ph-settle");
	ui.style(panel)
		.set(P::Transform, TransformFn::translate_x(width));
	app.ui.after(LEAVE_MS, move |app: &mut Tern| {
		if app.phone_ui.bar.nav.seq == seq {
			go(app, 1);
		}
	});
}

/// The page springs back over its parent's chip.
fn settle(app: &mut Tern) {
	app.phone_ui.bar.nav.seq = app.phone_ui.bar.nav.seq.wrapping_add(1);
	let seq = app.phone_ui.bar.nav.seq;
	let panel = app.regions.panel;
	let chip = app.phone_ui.bar.nav.chip;
	let ui = &mut app.ui;
	ui.remove_class(panel, "ph-popping");
	ui.add_class(panel, "ph-settle");
	ui.style(panel).clear(P::Transform);
	ui.style(chip).clear(P::Opacity).clear(P::Transform);
	ui.remove_class(chip, "ready");
	app.ui.after(SETTLE_MS, move |app: &mut Tern| {
		if app.phone_ui.bar.nav.seq == seq {
			let panel = app.regions.panel;
			app.ui.remove_class(panel, "ph-settle");
		}
	});
}
