//! Input on a Workplane: the plane under the sheets pans and zooms, a
//! double-click on it opens the dispatcher there, its keys steer the
//! camera, a sheet moves by its header, and a sheet or tile is sized by
//! its right and bottom sides.
//!
//! A press on the plane or on a sheet's header captures the pointer on the
//! surface (`.tn-wp`), so the moves and the release reach it wherever the
//! pointer goes. Zoom gestures are heard on the stage before whatever lies
//! under the pointer ([`attach`]): a pinch over a sheet zooms the plane, as
//! one over the plane does.

use stencil_kit::motion::plane::Cam;
use stencil_math::{Size, Vec2};
use stencil_termview::GridMenu;
use stencil_ui::{Event, EventKind, Key, NodeId, PointerButton, Ui};

use super::{
	Tern, bar, frame_all, local, magnify, redraw, shown, smart_magnify, steer, tab_of, zoom_by,
	zoom_key,
};
use crate::{layout::Tile, view::menus};

/// How far a press travels before it pans the plane or moves a sheet (px).
const SLOP: f32 = 4.0;
/// How far an arrow key pans (px on the stage).
const KEY_PAN: f32 = 96.0;
/// How much one wheel notch zooms with ⌘ or Ctrl held: the exponent per
/// px of wheel travel.
const WHEEL_ZOOM: f32 = 0.01;

/// A press on the plane that pans it once it travels.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pan {
	/// Where the pointer went down (window px).
	press: Vec2,
	/// Where the camera looked then.
	from:  Vec2,
	/// It traveled past [`SLOP`].
	moved: bool,
}

/// A press on a sheet's header that moves the sheet once it travels.
#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
	/// The sheet.
	pub(super) pane: u64,
	/// Where the pointer went down (window px).
	press:           Vec2,
	/// Where the sheet lay then.
	from:            Vec2,
	/// Where it lies under the pointer now.
	pub(super) at:   Vec2,
	/// It traveled past [`SLOP`].
	moved:           bool,
}

/// A press on a card's resize grip that sizes the card as it travels.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sizing {
	/// The sheet or tile.
	pub(super) pane: u64,
	/// It is a tile.
	pub(super) tile: bool,
	/// Where the pointer went down (window px).
	press:           Vec2,
	/// What the card measured then.
	from:            Size,
	/// The sides the grip moves: its width, its height.
	axes:            (bool, bool),
	/// What it measures under the pointer now.
	pub(super) now:  Size,
}

/// A press on a resize grip of pane `pane`, which lies on a plane.
///
/// The card is sized by its right and bottom sides (`axes`: which of them)
/// as the pointer travels. The picture in picture's grips, which every
/// pane wears, call it for a card.
pub fn size_press(app: &mut Tern, pane: u64, axes: (bool, bool), ev: &mut Event) {
	let Some(id) = app.session.workplane_of(pane) else {
		return;
	};
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let from = tab_of(app, id).and_then(|tab| {
		let sheet = tab.sheet_of(pane)?;
		if sheet.pane == pane {
			return Some((sheet.size, false));
		}
		let tile = sheet.tiles.iter().find(|t| t.pane == pane)?;
		Some((tile.size, true))
	});
	let (Some((from, tile)), Some(view)) = (from, app.stage.workplane_mut(id)) else {
		return;
	};
	view.sizing = Some(Sizing { pane, tile, press: Vec2::new(ev.x, ev.y), from, axes, now: from });
	app.ui.set_pointer_capture(ev.current);
}

/// The pointer holding a resize grip of card `pane` moved: the card
/// measures what the pointer asks, within its limits.
pub fn size_move(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(id) = app.session.workplane_of(pane) else {
		return;
	};
	let Some(view) = app.stage.workplane_mut(id) else {
		return;
	};
	let k = view.cam.k;
	let Some(sizing) = view.sizing.as_mut().filter(|s| s.pane == pane) else {
		return;
	};
	ev.stop();
	let by = (Vec2::new(ev.x, ev.y) - sizing.press) / k;
	// A tile's column stays centered on its sheet: it grows up as far as
	// down, so its bottom side keeps under the pointer at twice the travel.
	let tall = if sizing.tile { 2.0 } else { 1.0 };
	let want = Size::new(
		if sizing.axes.0 {
			sizing.from.w + by.x
		} else {
			sizing.from.w
		},
		if sizing.axes.1 {
			sizing.from.h + by.y * tall
		} else {
			sizing.from.h
		},
	);
	sizing.now = if sizing.tile { Tile::fit(want) } else { want };
	redraw(app, id);
}

/// The resize grip of card `pane` was let go: the session keeps the size.
pub fn size_release(app: &mut Tern, pane: u64) {
	let Some(id) = app.session.workplane_of(pane) else {
		return;
	};
	let sizing = app
		.stage
		.workplane_mut(id)
		.and_then(|view| view.sizing.take_if(|s| s.pane == pane));
	if let Some(sizing) = sizing {
		app.session.resize_card(pane, sizing.now);
		app.render();
	}
}

/// Wires Workplane `id`'s surface `root`: presses, moves and releases (its
/// own and a sheet header's, captured), the wheel, double-clicks and keys.
pub(super) fn install(ui: &mut Ui<Tern>, root: NodeId, id: u64) {
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| press(app, id, ev));
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| moved(app, id, ev));
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		ui.on(root, kind, move |app: &mut Tern, _: &mut Event| release(app, id));
	}
	ui.on(root, EventKind::Wheel, move |app: &mut Tern, ev: &mut Event| {
		// The trackpad's scroll pans the plane instead of becoming a swipe.
		ev.prevent();
		let by = ev.delta;
		steer(app, id, |view| {
			let k = view.cam.k;
			Cam { x: view.cam.x + by.x / k, y: view.cam.y + by.y / k, k }
		});
	});
	ui.on(root, EventKind::DblClick, move |app: &mut Tern, ev: &mut Event| {
		if let Some(at) = local(app, id, ev.x, ev.y) {
			bar::open(app, id, at, "");
		}
	});
	ui.on(root, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| key(app, id, ev));
}

/// Wires the zoom gestures of whichever Workplane `stage` shows, in the
/// capture phase: a pinch, a two-finger double tap or a wheel turned with
/// ⌘ or Ctrl held zooms the plane wherever on its tab the pointer is, and
/// never reaches the sheet under it.
pub(super) fn attach(ui: &mut Ui<Tern>, stage: NodeId) {
	ui.on_capture(stage, EventKind::Magnify, |app: &mut Tern, ev: &mut Event| {
		if let Some((id, at)) = on_plane(app, ev) {
			ev.stop();
			ev.prevent();
			magnify(app, id, ev.scale, ev.phase, at);
		}
	});
	ui.on_capture(stage, EventKind::SmartMagnify, |app: &mut Tern, ev: &mut Event| {
		if let Some((id, at)) = on_plane(app, ev) {
			ev.stop();
			ev.prevent();
			smart_magnify(app, id, at);
		}
	});
	ui.on_capture(stage, EventKind::Wheel, |app: &mut Tern, ev: &mut Event| {
		if !(ev.mods.primary || ev.mods.secondary) {
			return;
		}
		if let Some((id, at)) = on_plane(app, ev) {
			ev.stop();
			ev.prevent();
			zoom_by(app, id, (-ev.delta.y * WHEEL_ZOOM).exp(), at);
		}
	});
}

/// The Workplane the window shows and the point of its surface under
/// `ev`, when the gesture is the plane's to take: not one over its
/// dispatcher or over a glimpse, nor while a surface shows a block over
/// it ([`super::xp`]), whose block takes it.
fn on_plane(app: &Tern, ev: &Event) -> Option<(u64, Vec2)> {
	let id = shown(app)?;
	if app.stage.workplane(id)?.xp.is_open()
		|| app
			.ui
			.closest(ev.target, ".tn-wp-bar, .tn-pane.glimpse")
			.is_some()
	{
		return None;
	}
	Some((id, local(app, id, ev.x, ev.y)?))
}

/// A press on the plane: the Workplane takes the focus and the keys; the
/// primary button starts a pan, the secondary opens the block's menu.
fn press(app: &mut Tern, id: u64, ev: &mut Event) {
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
		app.render();
	}
	if let Some(view) = app.stage.workplane(id) {
		view.focus(&mut app.ui);
	}
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary {
		ev.stop();
		menus::pane_menu(app, id, GridMenu { x: ev.x, y: ev.y, ..GridMenu::default() });
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(view) = app.stage.workplane_mut(id) else {
		return;
	};
	// A hand on the plane stops a flight where it is.
	view.flight = None;
	view.pan = Some(Pan {
		press: Vec2::new(ev.x, ev.y),
		from:  Vec2::new(view.cam.x, view.cam.y),
		moved: false,
	});
	app.ui.set_pointer_capture(view.root);
}

/// A press on the header of pane `pane`, which lies on a plane.
///
/// The pane takes the focus, and a sheet held by the primary button moves
/// with the pointer once it travels (a tile stays with its sheet). The
/// stage calls it in place of arming a drag between splits.
pub fn grab(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(id) = app.session.workplane_of(pane) else {
		return;
	};
	if app.session.focus_id() != Some(pane) {
		app.session.focus(pane);
		app.render();
	}
	let at = app
		.session
		.tabs
		.iter()
		.find_map(|t| t.sheet(pane))
		.map(|s| s.at);
	let (Some(at), Some(view)) = (at, app.stage.workplane_mut(id)) else {
		return;
	};
	if ev.button != PointerButton::Primary || ev.mods.secondary {
		return;
	}
	view.drag = Some(Drag { pane, press: Vec2::new(ev.x, ev.y), from: at, at, moved: false });
	app.ui.set_pointer_capture(view.root);
}

/// The captured pointer moved: the sheet held follows it on the plane, or
/// the plane pans under it.
fn moved(app: &mut Tern, id: u64, ev: &Event) {
	let at = Vec2::new(ev.x, ev.y);
	let Some(view) = app.stage.workplane_mut(id) else {
		return;
	};
	let k = view.cam.k;
	if let Some(drag) = view.drag.as_mut() {
		let by = at - drag.press;
		if !drag.moved && by.length() <= SLOP {
			return;
		}
		drag.moved = true;
		drag.at = drag.from + by / k;
		redraw(app, id);
		return;
	}
	let Some(pan) = view.pan.as_mut() else {
		return;
	};
	let by = at - pan.press;
	if !pan.moved && by.length() <= SLOP {
		return;
	}
	if !pan.moved {
		pan.moved = true;
		app.ui.add_class(view.root, "panning");
	}
	let from = pan.from;
	steer(app, id, |view| {
		let k = view.cam.k;
		Cam { x: from.x - by.x / k, y: from.y - by.y / k, k }
	});
}

/// The captured pointer let go (or was taken away): a pan ends where it
/// is, and a sheet that moved lies where it was let go.
fn release(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.workplane_mut(id) else {
		return;
	};
	if view.pan.take().is_some_and(|pan| pan.moved) {
		app.ui.remove_class(view.root, "panning");
	}
	let Some(drag) = view.drag.take() else {
		return;
	};
	if drag.moved {
		app.session.move_sheet(drag.pane, drag.at);
		app.render();
	}
}

/// A key on the plane itself (not one typed into its dispatcher, and no
/// chord: those are the app's): the camera's keys, and `N` for the
/// dispatcher.
fn key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let Some(view) = app.stage.workplane(id) else {
		return;
	};
	if ev.target != view.root || ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let middle = Vec2::new(view.v.w, view.v.h) * 0.5;
	let pan = |app: &mut Tern, dx: f32, dy: f32| {
		steer(app, id, |view| {
			let k = view.cam.k;
			Cam { x: view.cam.x + dx / k, y: view.cam.y + dy / k, k }
		});
	};
	match key.lowercase() {
		// Out of a surface the plane went into, else back to a ring's sheet.
		Key::Escape => {
			if !super::xp::close(app, id, false) && !super::ring::back(app, id) {
				return;
			}
		},
		Key::Char('0') => frame_all(app, id),
		Key::Char('1') => zoom_key(app, id, None),
		Key::Char('=' | '+') => zoom_key(app, id, Some(1)),
		Key::Char('-') => zoom_key(app, id, Some(-1)),
		Key::Char('n') => bar::open(app, id, middle, ""),
		Key::Left => pan(app, -KEY_PAN, 0.0),
		Key::Right => pan(app, KEY_PAN, 0.0),
		Key::Up => pan(app, 0.0, -KEY_PAN),
		Key::Down => pan(app, 0.0, KEY_PAN),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}
