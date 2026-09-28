//! Dragging a branch or tag onto another, in sidebar rows and graph chips.
//!
//! A press on a ref arms the drag; past a few pixels a glass ghost follows
//! the pointer (holding its capture), the ref under it lights up, and the
//! drop opens [`super::menus::drop_ref`] (merge, rebase, fast-forward).
//! Releasing anywhere else, Esc, the window losing focus and the ghost
//! losing the pointer cancel: the ghost fades out (at once with reduced
//! motion).
//!
//! Only the press is handled on the source element. Moves and the release
//! are followed at the document ([`install`]): sidebar rows and graph chips
//! re-render when the repository refreshes, taking the pressed element and
//! its implicit capture with them, and the events then reach whatever is
//! under the pointer.
//!
//! Any element with `data-ref` (and `data-tag` for tags) is a drop target;
//! [`attach`] makes one draggable too.

use stencil_ui::{Event, EventKind, NodeId, PointerButton, paint, ui};

use super::{Kraken, menus::RefTarget};

/// Pointer travel (px) before a press becomes a drag.
const THRESHOLD: f32 = 5.0;
/// How long a cancelled drag's ghost fades out (ms, `.drag-ghost.out`).
const FADE_MS: f64 = 140.0;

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

/// Installs the document-level drag listeners: moves and the release on
/// `<body>` (wherever they land), a lost capture at the root, and any press
/// clearing the previous drag's swallowed click.
pub fn install(app: &mut Kraken) {
	let body = app.ui.body();
	let root = app.ui.root();
	app.ui
		.on(body, EventKind::PointerDown, |app: &mut Kraken, _: &mut Event| app.dragged = false);
	app.ui.on(body, EventKind::PointerMove, drag_move);
	app.ui.on(body, EventKind::PointerUp, drag_end);
	// Before the drag starts the press target may go (the drag carries on);
	// once it runs, the ghost holds the pointer and losing it cancels.
	app.ui
		.on(root, EventKind::LostPointerCapture, |app: &mut Kraken, _: &mut Event| {
			if app.drag.as_ref().is_some_and(|d| d.ghost.is_some()) {
				cancel(app);
			}
		});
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
			cancel(app);
			app.drag = Some(RefDrag {
				source: source.clone(),
				from:   (ev.x, ev.y),
				ghost:  None,
				over:   None,
			});
		}
	});
}

/// Whether a drag just ended on this press (the click that follows is not
/// a click on the row).
pub fn swallow_click(app: &mut Kraken) -> bool {
	std::mem::take(&mut app.dragged)
}

/// Cancels the press or drag in progress (Esc, the window losing focus, the
/// ghost losing the pointer): the highlight goes, the ghost fades out and
/// the release that follows clicks nothing. Returns whether a ghost was
/// showing.
pub fn cancel(app: &mut Kraken) -> bool {
	let Some(RefDrag { ghost: Some(ghost), over, .. }) = app.drag.take() else {
		return false;
	};
	app.dragged = true;
	unhighlight(app, over);
	app.ui.release_pointer_capture();
	fade_out(app, ghost);
	true
}

/// Follows the pointer: starts the drag past the threshold (the ghost takes
/// the pointer capture), moves the ghost, highlights the ref under the
/// pointer. A drag whose release never came (the button is up) cancels.
fn drag_move(app: &mut Kraken, ev: &mut Event) {
	if app.drag.is_none() {
		return;
	}
	if app.ui.input.pressed() != Some(PointerButton::Primary) {
		cancel(app);
		return;
	}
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
		app.ui.set_pointer_capture(ghost);
		if let Some(drag) = &mut app.drag {
			drag.ghost = Some(ghost);
		}
	}
	let Some(drag) = app.drag.clone() else {
		return;
	};
	if let Some(ghost) = drag.ghost {
		app.ui
			.set_style_prop(ghost, "left", &format!("{}px", ev.x + 12.0));
		app.ui
			.set_style_prop(ghost, "top", &format!("{}px", ev.y + 10.0));
	}
	let over = target_at(app, ev.x, ev.y)
		.filter(|(_, t)| *t != drag.source)
		.map(|(n, _)| n);
	if over != drag.over {
		unhighlight(app, drag.over);
		if let Some(new) = over {
			app.ui.add_class(new, "drop-target");
		}
		if let Some(d) = &mut app.drag {
			d.over = over;
		}
	}
	ev.prevent();
}

/// Ends the press: a drag released over another ref opens the drop menu,
/// anywhere else it cancels.
fn drag_end(app: &mut Kraken, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(RefDrag { source, ghost: Some(ghost), over, .. }) = app.drag.take() else {
		return;
	};
	app.dragged = true;
	unhighlight(app, over);
	match target_at(app, ev.x, ev.y).filter(|(_, t)| *t != source) {
		Some((_, target)) => {
			app.ui.remove(ghost);
			super::menus::drop_ref(app, &source, &target, ev.x, ev.y);
		},
		None => fade_out(app, ghost),
	}
}

/// Clears the drop-target highlight from `over` (when it is still there).
fn unhighlight(app: &mut Kraken, over: Option<NodeId>) {
	if let Some(over) = over
		&& app.ui.contains(over)
	{
		app.ui.remove_class(over, "drop-target");
	}
}

/// Removes a cancelled drag's ghost after its fade (at once with reduced
/// motion).
fn fade_out(app: &mut Kraken, ghost: NodeId) {
	if app.ui.reduced_motion {
		app.ui.remove(ghost);
		return;
	}
	app.ui.add_class(ghost, "out");
	app.ui.after(FADE_MS, move |app: &mut Kraken| {
		if app.ui.contains(ghost) {
			app.ui.remove(ghost);
		}
	});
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
