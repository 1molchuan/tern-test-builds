//! Resizing a card by pinch or by its grips.

use super::*;

/// A pinch over `PiP` `id`: its size scales around its anchored corner (the
/// font zoom never sees it).
pub(super) fn pinch(app: &mut Tern, id: u64, ev: &mut Event) {
	if !app.session.is_pip(id) || app.pip.guest(id).is_some() {
		return;
	}
	ev.prevent();
	ev.stop();
	let mode = mode_of(app, id);
	if mode == Mode::Expanded {
		return;
	}
	match ev.phase {
		ScrollPhase::Began => {
			let Some(p) = app.pip.laid.iter().find(|p| p.pane == id) else {
				return;
			};
			let from = (p.bx.w, p.bx.h);
			let now = (from.0 * ev.scale, from.1 * ev.scale);
			app.pip.sizing =
				Some(Sizing { pane: id, from, start: (ev.x, ev.y), axes: (true, true), now });
		},
		ScrollPhase::Changed => {
			if let Some(s) = app.pip.sizing.as_mut().filter(|s| s.pane == id) {
				s.now = (s.now.0 * ev.scale, s.now.1 * ev.scale);
			}
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			finish_sizing(app, id);
			return;
		},
		ScrollPhase::None => return,
	}
	relayout(app);
}

/// A press on one of `PiP` `id`'s resize grips.
pub(super) fn grip_press(app: &mut Tern, id: u64, axes: (bool, bool), ev: &mut Event) {
	if !app.session.is_pip(id) || app.pip.guest(id).is_some() || ev.button != PointerButton::Primary
	{
		return;
	}
	ev.stop();
	ev.prevent();
	let Some(p) = app.pip.laid.iter().find(|p| p.pane == id) else {
		return;
	};
	let from = (p.bx.w, p.bx.h);
	app.pip.sizing = Some(Sizing { pane: id, from, start: (ev.x, ev.y), axes, now: from });
	app.ui.set_pointer_capture(ev.current);
}

/// A grip drag: the inner edges follow the pointer, the outer corner stays.
pub(super) fn grip_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(corner) = app.session.pip(id).map(|p| p.corner) else {
		return;
	};
	let Some(s) = app.pip.sizing.as_mut().filter(|s| s.pane == id) else {
		return;
	};
	ev.stop();
	let (dx, dy) = (ev.x - s.start.0, ev.y - s.start.1);
	let grow_x = if corner.right() { -dx } else { dx };
	let grow_y = if corner.bottom() { -dy } else { dy };
	s.now = (
		if s.axes.0 {
			s.from.0 + grow_x
		} else {
			s.from.0
		},
		if s.axes.1 {
			s.from.1 + grow_y
		} else {
			s.from.1
		},
	);
	relayout(app);
}

/// A grip drag ends.
pub(super) fn grip_release(app: &mut Tern, id: u64) {
	if app.pip.sizing.is_some_and(|s| s.pane == id) {
		finish_sizing(app, id);
	}
}

/// Saves a resize (the glance or focus size, by mode) and restacks.
pub(super) fn finish_sizing(app: &mut Tern, id: u64) {
	let Some(s) = app.pip.sizing.take().filter(|s| s.pane == id) else {
		return;
	};
	let focused = mode_of(app, id) != Mode::Glance;
	let size = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id)
		.map_or(s.now, |p| (p.bx.w, p.bx.h));
	app.session.resize_pip(id, size, focused);
	app.render();
}

/// Re-lays the `PiPs` alone (a live resize): styles and grids, no render.
pub(super) fn relayout(app: &mut Tern) {
	plan(app);
	let placed = app.pip.next.clone();
	for p in &placed {
		if let Some(root) = app.stage.pane_root(p.pane) {
			write_style(app, root, p);
			rest(app, root, p);
		}
	}
	app.pip.laid = placed;
	app.pip.next.clear();
}

// ------------------------------------------------------------ keyboard
