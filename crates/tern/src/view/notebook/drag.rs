//! Reordering cells by dragging their gutter: the cell lifts and follows
//! the pointer, a line shows where it lands, and on release it moves there
//! (one undoable move) while its neighbours glide to their new places
//! (FLIP). A press that doesn't travel is a click: it selects the cell (⇧
//! extends the selection).

use stencil_kit::{
	drag::{self, Arm, AutoScroll, Axis},
	motion::{OUT, flip_children, timing},
};
use stencil_ui::{
	Event, NodeId, PointerButton,
	anim::Fill,
	css::{Property as P, TransformFn},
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
	key:     u32,
	/// The pointer's y at the press.
	y0:      f32,
	/// The armed press and its movement threshold.
	arm:     Arm,
	/// It became a drag.
	moving:  bool,
	/// The index it would land at.
	target:  usize,
	/// The drop line, while dragging.
	line:    Option<stencil_ui::NodeId>,
	/// ⇧ was held at the press.
	shift:   bool,
	/// The last pointer position and edge-scroll timer state.
	pointer: [f32; 2],
	/// Edge-scroll state.
	scroll:  AutoScroll,
}

/// A press on cell `key`'s gutter of block `id`.
pub fn down(app: &mut Tern, id: u64, key: u32, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	view.drag = Some(Drag {
		key,
		y0: ev.y,
		arm: Arm::new([ev.x, ev.y], SLOP, Axis::Vertical),
		moving: false,
		target: 0,
		line: None,
		shift: ev.mods.shift,
		pointer: [ev.x, ev.y],
		scroll: AutoScroll::default(),
	});
	drag::capture(&mut app.ui, ev.current);
}

/// The pointer moved with the gutter held: past the slop the cell lifts
/// and follows it; the drop line marks the gap it would land in.
pub fn moved(app: &mut Tern, id: u64, ev: &Event) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let NotebookView { drag, views, model, list, scroll, .. } = view;
	let (Some(drag), Some(model)) = (drag.as_mut(), model.as_ref()) else {
		return;
	};
	let dy = ev.y - drag.y0;
	if !drag.moving && !drag.arm.advance([ev.x, ev.y]) {
		return;
	}
	let Some(me) = views.get(drag.key).map(|v| v.root) else {
		return;
	};
	if !drag.moving {
		drag.moving = true;
		ui.add_class(me, "lifted");
		ui.focus(*scroll);
	}
	ui.style(me).set(P::Transform, TransformFn::translate_y(dy));
	// The gap under the pointer: before the first cell whose middle is
	// below it.
	let mut target = model.cells.len();
	let mut line_y = None;
	for (i, cell) in model.cells.iter().enumerate() {
		let Some(cv) = views.get(cell.key) else {
			continue;
		};
		if cell.key == drag.key {
			continue;
		}
		let r = ui.rect(cv.root);
		if r.h <= 0.0 {
			continue;
		}
		if drag::row_zone(ev.y, r.y, r.h, 0.0) == drag::Zone::Before {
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
	let r = ui.rect(*scroll);
	let zoom = ui.zoom_of(*scroll);
	drag.pointer = [ev.x, ev.y];
	let speed = drag::edge_speed(ev.y, r.y, r.h, zoom.factor(), 24.0, 14.0);
	drag
		.scroll
		.update(ui, speed, move |app: &mut Tern| tick(app, id));
}

/// Scrolls and refreshes the target while the pointer stays at an edge.
fn tick(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let Some(drag) = view.drag.as_mut() else {
		return;
	};
	let speed = drag.scroll.tick();
	if speed == 0.0 || !drag.moving {
		return;
	}
	let (pointer, scroll) = (drag.pointer, view.scroll);
	if drag::scroll(&mut app.ui, scroll, speed) {
		app.ui.flush();
	}
	let mut ev = Event::new(stencil_ui::EventKind::PointerMove, scroll);
	ev.x = pointer[0];
	ev.y = pointer[1];
	moved(app, id, &ev);
}

/// Cancels a gutter press or drag without changing the model.
pub fn cancel(app: &mut Tern, id: u64) -> bool {
	let Some(drag) = app.stage.notebook_mut(id).and_then(|v| v.drag.take()) else {
		return false;
	};
	let moving = drag.moving;
	finish(app, id, drag::Finish::Cancel(drag));
	moving
}

/// The gutter released: a drag moves the cell where its line was; a click
/// selects the cell.
pub fn up(app: &mut Tern, id: u64, _ev: &Event) {
	let Some(drag) = app.stage.notebook_mut(id).and_then(|v| v.drag.take()) else {
		return;
	};
	finish(app, id, drag::Finish::Commit(drag));
}

/// Dispatches the drag's model action or cancellation.
fn finish(app: &mut Tern, id: u64, outcome: drag::Finish<Drag>) {
	drag::finish(
		app,
		outcome,
		move |app, drag| commit(app, id, drag),
		move |app, drag| {
			clean(app, id, &drag);
			app.ui.release_pointer_capture();
		},
		None,
	);
}

/// Removes the drop line and lifted styling.
fn clean(app: &mut Tern, id: u64, drag: &Drag) {
	let mut scroll = drag.scroll;
	scroll.stop(&mut app.ui);
	if let Some(line) = drag.line {
		app.ui.remove(line);
	}
	if let Some(root) = app
		.stage
		.notebook(id)
		.and_then(|v| v.views.get(drag.key))
		.map(|v| v.root)
	{
		app.ui.remove_class(root, "lifted");
		app.ui.style(root).clear(P::Transform);
	}
}

/// Commits the move or the click selection.
fn commit(app: &mut Tern, id: u64, drag: Drag) {
	clean(app, id, &drag);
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
	glide(app, id, |app| {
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
	});
}

/// Runs `change` (a move) on block `id`, then every cell that changed place
/// glides from where it was, on transform alone; returns what `change`
/// returns.
pub fn glide<R>(app: &mut Tern, id: u64, change: impl FnOnce(&mut Tern) -> R) -> R {
	let Some(root) = app.stage.notebook(id).map(|v| v.root) else {
		return change(app);
	};
	let cells = move |app: &Tern| -> Vec<(u32, NodeId)> {
		app.stage
			.notebook(id)
			.map_or_default(|v| v.views.iter().map(|(k, c)| (*k, c.root)).collect())
	};
	flip_children(app, root, cells, change, timing(GLIDE_MS, OUT, Fill::Backwards))
}
