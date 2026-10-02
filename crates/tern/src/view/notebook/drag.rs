//! Reordering cells by dragging their gutter: the cell lifts and follows
//! the pointer, a line shows where it lands, and on release it moves there
//! (one undoable move) while its neighbours glide to their new places
//! (FLIP). A press that doesn't travel is a click: it selects the cell (⇧
//! extends the selection).

use std::collections::HashMap;

use stencil_kit::motion::{OUT, flip, timing};
use stencil_ui::{
	Event, PointerButton,
	anim::Fill,
	css::{Property as P, TransformFn},
	gfx::Rect,
};

use super::{Focus, NotebookView};
use crate::view::Tern;

/// How far (px) a press travels before it is a drag.
const SLOP: f32 = 4.0;

/// How long neighbours glide into place (ms).
const GLIDE_MS: f64 = 260.0;

/// A gutter press in progress.
pub struct Drag {
	/// The cell pressed.
	key:    u32,
	/// The pointer's y at the press.
	y0:     f32,
	/// It became a drag.
	moving: bool,
	/// The index it would land at.
	target: usize,
	/// The drop line, while dragging.
	line:   Option<stencil_ui::NodeId>,
	/// ⇧ was held at the press.
	shift:  bool,
}

/// A press on cell `key`'s gutter of block `id`.
pub fn down(app: &mut Tern, id: u64, key: u32, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
	}
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	view.drag =
		Some(Drag { key, y0: ev.y, moving: false, target: 0, line: None, shift: ev.mods.shift });
}

/// The pointer moved with the gutter held: past the slop the cell lifts
/// and follows it; the drop line marks the gap it would land in.
pub fn moved(app: &mut Tern, id: u64, ev: &Event) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let NotebookView { drag, views, model, list, .. } = view;
	let (Some(drag), Some(model)) = (drag.as_mut(), model.as_ref()) else {
		return;
	};
	let dy = ev.y - drag.y0;
	if !drag.moving && dy.abs() < SLOP {
		return;
	}
	let Some(me) = views.get(&drag.key).map(|v| v.root) else {
		return;
	};
	if !drag.moving {
		drag.moving = true;
		ui.add_class(me, "lifted");
	}
	ui.style(me).set(P::Transform, TransformFn::translate_y(dy));
	// The gap under the pointer: before the first cell whose middle is
	// below it.
	let mut target = model.cells.len();
	let mut line_y = None;
	for (i, cell) in model.cells.iter().enumerate() {
		let Some(cv) = views.get(&cell.key) else {
			continue;
		};
		if cell.key == drag.key {
			continue;
		}
		let r = ui.rect(cv.root);
		if r.h <= 0.0 {
			continue;
		}
		if ev.y < r.y + r.h / 2.0 {
			target = i;
			line_y = Some(r.y);
			break;
		}
		line_y = Some(r.y + r.h);
	}
	drag.target = target;
	let origin = ui.rect(*list);
	let line = *drag.line.get_or_insert_with(|| {
		stencil_ui::ui!(ui, *list => <div class="nb-drop" aria-hidden="true"/>).root
	});
	if let Some(y) = line_y {
		ui.style(line).set(P::Top, y - origin.y - 1.0);
	}
}

/// The gutter released: a drag moves the cell where its line was; a click
/// selects the cell.
pub fn up(app: &mut Tern, id: u64, _ev: &Event) {
	let Some(drag) = app.stage.notebook_mut(id).and_then(|v| v.drag.take()) else {
		return;
	};
	let root = app
		.stage
		.notebook(id)
		.and_then(|v| v.views.get(&drag.key))
		.map(|v| v.root);
	if let Some(line) = drag.line {
		app.ui.remove(line);
	}
	if let Some(root) = root {
		app.ui.remove_class(root, "lifted");
		app.ui.style(root).clear(P::Transform);
	}
	if !drag.moving {
		if let Some(view) = app.stage.notebook_mut(id)
			&& let Some(model) = &mut view.model
			&& let Some(index) = model.index(drag.key)
		{
			if drag.shift {
				model.extend(index);
			} else {
				model.select(index);
			}
			view.refocus = Some(Focus::List);
		}
		app.render();
		return;
	}
	let before = rects(app, id);
	if let Some(view) = app.stage.notebook_mut(id)
		&& let Some(model) = &mut view.model
		&& let Some(from) = model.index(drag.key)
	{
		// The selection moves with the dragged cell when it is in it.
		let range = if model.selected().contains(&from) {
			model.selected()
		} else {
			from..from + 1
		};
		let to = if drag.target > range.start {
			drag.target.saturating_sub(range.len())
		} else {
			drag.target
		};
		let delta = isize::try_from(to).unwrap_or(0) - isize::try_from(range.start).unwrap_or(0);
		if delta != 0 {
			model.shift(range.clone(), delta);
		}
		if (!range.contains(&from) || range.len() == 1)
			&& let Some(i) = model.index(drag.key)
		{
			model.select(i);
		}
		view.refocus = Some(Focus::List);
	}
	app.render();
	glide(app, id, &before);
}

/// Every cell's box in block `id`, by key (before a move).
pub fn rects(app: &mut Tern, id: u64) -> HashMap<u32, Rect> {
	let roots: Vec<(u32, stencil_ui::NodeId)> = app
		.stage
		.notebook(id)
		.map(|v| v.views.iter().map(|(k, c)| (*k, c.root)).collect())
		.unwrap_or_default();
	roots
		.into_iter()
		.map(|(key, root)| (key, app.ui.rect(root)))
		.collect()
}

/// After a move: every cell that changed place glides from where it was
/// (`before`), on transform alone.
pub fn glide(app: &mut Tern, id: u64, before: &HashMap<u32, Rect>) {
	if app.ui.reduced_motion {
		return;
	}
	let roots: Vec<(u32, stencil_ui::NodeId)> = app
		.stage
		.notebook(id)
		.map(|v| v.views.iter().map(|(k, c)| (*k, c.root)).collect())
		.unwrap_or_default();
	let slide = timing(GLIDE_MS, OUT, Fill::Backwards);
	for (key, root) in roots {
		let Some(&from) = before.get(&key) else {
			continue;
		};
		let to = app.ui.rect(root);
		if from.h > 0.0 && to.h > 0.0 {
			flip(&mut app.ui, root, from, to, 1.0, slide);
		}
	}
}
