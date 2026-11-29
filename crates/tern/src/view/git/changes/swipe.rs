//! Swiping a working-tree row on the phone (git-changes-03).
//!
//! The row follows the finger sideways 1:1 over the actions lying under it.
//! Right is the positive action: Stage (Unstage on a staged row, Resolved on
//! a conflict); past half the row's width it stretches across with a medium
//! impact, and letting go runs it. Left reveals Stash and, on an unstaged
//! row, Discard…; let go past the reveal and the row rests open on them, a
//! tap on one runs it; swiped on past the full threshold it asks to discard
//! at once. Each action is also on the row: the trailing button stages, the
//! long press opens the file's sheet with Stash and Discard.
//!
//! A vertical move is the list's: rows are `touch-action: pan-y`, so the
//! engine pans the list then and the row only sees a cancel; a sideways
//! move stays the row's.

use stencil_i18n::tr;
use stencil_git::ops::Op;
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, css::Property as P, ui};

use super::files::{ListKind, Sheet};
use crate::view::{
	Tern, git,
	touch::{self, Haptic},
};

/// How far the finger moves sideways before the row follows (px).
const SLOP: f32 = 8.0;
/// One revealed action's width (px).
const ACTION: f32 = 88.0;
/// The share of the row's width past which a swipe runs its action.
const FULL: f32 = 0.5;
/// How long the row takes to settle back (ms; `.kp-settle` in
/// git-phone.css).
const SETTLE_MS: f64 = 350.0;

/// A row being swiped, or resting open on its actions.
pub struct Swipe {
	/// The row (`.kp-row`).
	row:      NodeId,
	/// Its actions' layer, once it moved.
	layer:    Option<NodeId>,
	/// Its sheet.
	sheet:    Sheet,
	/// The row is in the staged list.
	staged:   bool,
	/// The file is conflicted.
	conflict: bool,
	/// The file.
	path:     String,
	/// Where the finger went down.
	start:    Vec2,
	/// The row's offset (px; right positive).
	dx:       f32,
	/// The offset it had when the finger went down (open rows start there).
	from:     f32,
	/// The row's width.
	width:    f32,
	/// The finger moves the row (past the slop, sideways).
	live:     bool,
	/// The offset is past the full threshold.
	past:     bool,
	/// The finger is down.
	down:     bool,
}

/// Makes `row` (a working-tree file row of `kind` in `sheet`) swipeable.
pub fn attach(
	app: &mut Tern,
	sheet: Sheet,
	row: NodeId,
	kind: &ListKind,
	path: &str,
	conflict: bool,
) {
	let staged = *kind == ListKind::Staged;
	let path = path.to_owned();
	app.ui
		.on(row, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.button != stencil_ui::PointerButton::Primary {
				return;
			}
			down(app, sheet, row, staged, conflict, &path, ev);
		});
	app.ui
		.on(row, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| moved(app, row, ev));
	app.ui
		.on(row, EventKind::PointerUp, move |app: &mut Tern, _| up(app, row));
	app.ui
		.on(row, EventKind::PointerCancel, move |app: &mut Tern, _| cancel(app, row));
}

/// A finger on a row: another row resting open closes; this one (open or
/// not) waits to see which way the finger goes.
fn down(
	app: &mut Tern,
	sheet: Sheet,
	row: NodeId,
	staged: bool,
	conflict: bool,
	path: &str,
	ev: &Event,
) {
	let from = match app.git.changes.swipe.take() {
		Some(s) if s.row == row && app.ui.contains(row) => s.dx,
		Some(s) => {
			close(app, s);
			0.0
		},
		None => 0.0,
	};
	let width = app.ui.rect(row).w.max(1.0);
	app.git.changes.swipe = Some(Swipe {
		row,
		layer: None,
		sheet,
		staged,
		conflict,
		path: path.to_owned(),
		start: Vec2::new(ev.x, ev.y),
		dx: from,
		from,
		width,
		live: false,
		past: false,
		down: true,
	});
}

/// The finger moving: past the slop sideways the row follows it.
fn moved(app: &mut Tern, row: NodeId, ev: &Event) {
	let Some(mut s) = app
		.git
		.changes
		.swipe
		.take()
		.filter(|s| s.row == row && s.down)
	else {
		return;
	};
	let (mx, my) = (ev.x - s.start.x, ev.y - s.start.y);
	if !s.live {
		if mx.abs() < SLOP || mx.abs() < my.abs() {
			app.git.changes.swipe = Some(s);
			return;
		}
		s.live = true;
		app.ui.add_class(row, "kp-drag");
		app.ui.remove_class(row, "kp-settle");
	}
	let reach = if s.staged || s.conflict { 1.0 } else { 2.0 };
	s.dx = (s.from + mx).clamp(-s.width * 0.9, s.width * 0.75);
	if !s.staged && s.conflict && s.dx < 0.0 {
		s.dx = 0.0;
	}
	let past = if s.dx > 0.0 {
		s.dx > s.width * FULL
	} else {
		!s.staged && -s.dx > (s.width * 0.6).max(reach * ACTION + 40.0)
	};
	if past != s.past {
		s.past = past;
		if past {
			touch::haptic(app, Haptic::Medium);
		}
	}
	layer(app, &mut s);
	app.ui
		.style(row)
		.set(P::Transform, stencil_ui::css::TransformFn::translate_x(s.dx));
	app.git.changes.swipe = Some(s);
}

/// Shows the actions under the row for the way it is swiped.
fn layer(app: &mut Tern, s: &mut Swipe) {
	let lead = s.dx > 0.0;
	let Some(slot) = app.ui.parent(s.row) else {
		return;
	};
	let want = if lead { "kp-swl" } else { "kp-swt" };
	if let Some(l) = s.layer.filter(|&l| app.ui.contains(l)) {
		if app.ui.has_class(l, want) {
			app.ui.toggle_class(l, "full", s.past);
			return;
		}
		app.ui.remove(l);
	}
	let (sheet, path) = (s.sheet, s.path.clone());
	let ui = &mut app.ui;
	let l = if lead {
		let label = if s.staged {
			tr!("git.changes_swipe.unstage")
		} else if s.conflict {
			tr!("git.changes_swipe.resolved")
		} else {
			tr!("git.changes_swipe.stage")
		};
		ui!(ui, slot => <div class="kp-swl" aria-hidden="true"><span class="kp-swa ok">{label}</span></div>).root
	} else {
		let r = ui!(ui, slot =>
			<div class="kp-swt">
				<button class="kp-swa more" tabindex="-1" on:click={move |app: &mut Tern, ev| {
					ev.stop();
					stash(app, sheet, &path);
				}}><i:stash/>{tr!("git.changes_swipe.stash")}</button>
			</div>
		);
		if !s.staged {
			let path = s.path.clone();
			ui!(ui, r.root =>
				<button class="kp-swa bad" tabindex="-1" on:click={move |app: &mut Tern, ev| {
					ev.stop();
					discard(app, sheet, &path);
				}}><i:trash/>{tr!("git.changes_swipe.discard")}</button>
			);
		}
		r.root
	};
	ui.toggle_class(l, "full", s.past);
	ui.insert_before(slot, l, Some(s.row));
	s.layer = Some(l);
}

/// The finger lifted: a swipe past the threshold runs its action; a left
/// swipe past the reveal rests open; anything else settles back.
fn up(app: &mut Tern, row: NodeId) {
	let Some(mut s) = app.git.changes.swipe.take().filter(|s| s.row == row) else {
		return;
	};
	s.down = false;
	if !s.live {
		// A tap: an open row closes instead of opening the diff.
		if s.from != 0.0 {
			s.live = true;
			settle(app, s, 0.0);
		}
		return;
	}
	s.live = true;
	if s.dx > 0.0 && s.past {
		let op = if s.staged {
			Op::Unstage(vec![s.path.clone()])
		} else {
			Op::Stage(vec![s.path.clone()])
		};
		if let Some(origin) = s.sheet.origin(app) {
			git::run(app, &origin, op);
		}
		settle(app, s, 0.0);
		app.render();
	} else if s.dx < 0.0 && s.past {
		let (sheet, path) = (s.sheet, s.path.clone());
		settle(app, s, 0.0);
		discard(app, sheet, &path);
	} else if s.dx < -ACTION * 0.5 {
		let open = if s.staged { ACTION } else { ACTION * 2.0 };
		settle(app, s, -open);
	} else {
		settle(app, s, 0.0);
	}
}

/// The engine took the finger (the list pans): the row settles back.
fn cancel(app: &mut Tern, row: NodeId) {
	if let Some(s) = app.git.changes.swipe.take().filter(|s| s.row == row) {
		let to = if s.from < 0.0 { s.from } else { 0.0 };
		settle(app, s, to);
	}
}

/// Springs the row to `to`: open (kept as the resting swipe) or closed.
fn settle(app: &mut Tern, mut s: Swipe, to: f32) {
	let row = s.row;
	if !app.ui.contains(row) {
		return;
	}
	app.ui.remove_class(row, "kp-drag");
	app.ui.add_class(row, "kp-settle");
	app.ui
		.style(row)
		.set(P::Transform, stencil_ui::css::TransformFn::translate_x(to));
	s.dx = to;
	s.from = to;
	s.past = false;
	if to != 0.0 {
		app.git.changes.swipe = Some(s);
		return;
	}
	let layer = s.layer;
	// Swallow the click this lift sends.
	app.git.changes.swallow = Some(row);
	app.ui.after(SETTLE_MS, move |app: &mut Tern| {
		if let Some(l) = layer.filter(|&l| app.ui.contains(l)) {
			app.ui.remove(l);
		}
		if app.ui.contains(row) {
			app.ui.remove_class(row, "kp-settle");
		}
		if app.git.changes.swallow == Some(row) {
			app.git.changes.swallow = None;
		}
	});
}

/// Closes swipe `s` (another row went down, or the list rebuilt).
fn close(app: &mut Tern, s: Swipe) {
	settle(app, s, 0.0);
}

/// Whether a click on `row` ends a swipe rather than opening its file.
pub fn swallow(app: &mut Tern, row: NodeId) -> bool {
	if app.git.changes.swallow == Some(row) {
		app.git.changes.swallow = None;
		return true;
	}
	app.git
		.changes
		.swipe
		.as_ref()
		.is_some_and(|s| s.row == row && s.from != 0.0)
}

/// Stash: stashes the file's changes (both sides).
fn stash(app: &mut Tern, sheet: Sheet, path: &str) {
	if let Some(s) = app.git.changes.swipe.take() {
		close(app, s);
	}
	if let Some(origin) = sheet.origin(app) {
		git::run(app, &origin, Op::StashFile(path.to_owned()));
	}
	touch::haptic(app, Haptic::Light);
	app.render();
}

/// Discard…: asks before discarding the file's unstaged changes.
fn discard(app: &mut Tern, sheet: Sheet, path: &str) {
	if let Some(s) = app.git.changes.swipe.take() {
		close(app, s);
	}
	if let Some(origin) = sheet.origin(app) {
		super::confirm_discard(app, &origin, &[path.to_owned()]);
	}
}
