//! Dragging a branch or tag onto another, in sidebar rows and graph chips.
//!
//! A glass ghost follows the pointer, the ref under it lights up, and the
//! drop opens [`super::menus::drop_ref`] (merge, rebase, fast-forward).
//!
//! Any element with `data-ref` (and `data-tag` for tags) is a drop target;
//! [`attach`] makes one draggable too.

use stencil_ui::{Event, EventKind, NodeId, PointerButton, paint, ui};

use super::{Kraken, menus::RefTarget};

/// Pointer travel (px) before a press becomes a drag.
const THRESHOLD: f32 = 5.0;

/// A press or drag in progress.
#[derive(Clone, Debug)]
pub struct RefDrag {
	/// The dragged ref.
	source: RefTarget,
	/// Where the press started.
	from:   (f32, f32),
	/// The ghost, once dragging.
	ghost:  Option<NodeId>,
	/// The highlighted drop target.
	over:   Option<NodeId>,
}

/// Makes `node` a draggable ref and a drop target.
pub fn attach(app: &mut Kraken, node: NodeId, target: &RefTarget) {
	let ui = &mut app.ui;
	ui.set_attr(node, "data-ref", target.name.clone());
	if target.tag {
		ui.set_attr(node, "data-tag", true);
	}
	let source = target.clone();
	ui.on(node, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
		if ev.button == PointerButton::Primary && !ev.mods.ctrl {
			app.drag = Some(RefDrag { source: source.clone(), from: (ev.x, ev.y), ghost: None, over: None });
		}
	});
	ui.on(node, EventKind::PointerMove, drag_move);
	ui.on(node, EventKind::PointerUp, drag_end);
}

/// Whether a drag just ended on this press (the click that follows is not
/// a click on the row).
pub fn swallow_click(app: &mut Kraken) -> bool {
	std::mem::take(&mut app.dragged)
}

/// Follows the pointer: starts the drag past the threshold, moves the
/// ghost, highlights the ref under the pointer.
fn drag_move(app: &mut Kraken, ev: &mut Event) {
	let Some(drag) = &app.drag else {
		return;
	};
	let (x0, y0) = drag.from;
	if drag.ghost.is_none() && (ev.x - x0).hypot(ev.y - y0) < THRESHOLD {
		return;
	}
	if drag.ghost.is_none() {
		let name = drag.source.name.clone();
		let tag = drag.source.tag;
		let body = app.ui.body();
		let ghost = ui!(&mut app.ui, body =>
			<div class="drag-ghost">
				if tag { <i:tag/> } else { <i:branch/> }
				<span>{name}</span>
			</div>
		)
		.root;
		if let Some(drag) = &mut app.drag {
			drag.ghost = Some(ghost);
		}
	}
	let Some(drag) = app.drag.clone() else {
		return;
	};
	if let Some(ghost) = drag.ghost {
		app.ui.set_style_prop(ghost, "left", &format!("{}px", ev.x + 12.0));
		app.ui.set_style_prop(ghost, "top", &format!("{}px", ev.y + 10.0));
	}
	let over = target_at(app, ev.x, ev.y).filter(|(_, t)| *t != drag.source).map(|(n, _)| n);
	if over != drag.over {
		if let Some(old) = drag.over
			&& app.ui.contains(old)
		{
			app.ui.remove_class(old, "drop-target");
		}
		if let Some(new) = over {
			app.ui.add_class(new, "drop-target");
		}
		if let Some(d) = &mut app.drag {
			d.over = over;
		}
	}
	ev.prevent();
}

/// Ends the press: a drag over another ref opens the drop menu.
fn drag_end(app: &mut Kraken, ev: &mut Event) {
	let Some(drag) = app.drag.take() else {
		return;
	};
	let Some(ghost) = drag.ghost else {
		return;
	};
	app.dragged = true;
	app.ui.remove(ghost);
	if let Some(over) = drag.over
		&& app.ui.contains(over)
	{
		app.ui.remove_class(over, "drop-target");
	}
	if let Some((_, target)) = target_at(app, ev.x, ev.y)
		&& target != drag.source
	{
		super::menus::drop_ref(app, &drag.source, &target, ev.x, ev.y);
	}
}

/// The ref element under viewport point (`x`, `y`) and its ref.
fn target_at(app: &mut Kraken, x: f32, y: f32) -> Option<(NodeId, RefTarget)> {
	app.ui.flush();
	let hit = paint::hit_test(app.ui.document(), x, y)?;
	let node = std::iter::once(hit)
		.chain(app.ui.ancestors(hit))
		.find(|&n| app.ui.attr(n, "data-ref").is_some())?;
	let name = app.ui.attr(node, "data-ref")?.text()?.into_owned();
	let tag = app.ui.attr(node, "data-tag").is_some();
	Some((node, RefTarget { name, tag }))
}
