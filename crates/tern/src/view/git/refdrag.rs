//! Dragging a branch or tag onto another, in the Refs tab's rows and the
//! git blocks' graph chips.
//!
//! A press on a ref arms the drag; past a few pixels a glass ghost follows
//! the pointer (holding its capture), the ref under it lights up, and the
//! drop opens [`super::menus::drop_ref`] (merge, rebase, fast-forward).
//! Releasing anywhere else, on a ref of another repository, Esc, the window
//! losing focus, the host canceling the press and the ghost losing the
//! pointer cancel: the ghost fades out (at once with reduced motion).
//!
//! Only the press is handled on the source element. Moves and the release
//! are followed at the document ([`install`]): Refs rows and graph chips
//! re-render when the repository refreshes, taking the pressed element and
//! its implicit capture with them, and the events then reach whatever is
//! under the pointer.
//!
//! Any element with `data-ref` (and `data-tag` for tags) is a drop target
//! of the repository in its `data-repo`; [`attach`] makes one draggable
//! too.

use stencil_kit::drag::{self, Arm, AutoScroll, Axis};
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, css::Property as P, ui};

use super::{Origin, menus::RefTarget};
use crate::view::Tern;

/// Pointer travel (px) before a press becomes a drag.
const THRESHOLD: f32 = 5.0;
/// How long a canceled drag's ghost fades out (ms, `.drag-ghost.out`).
const FADE_MS: f64 = 140.0;

/// A press or drag in progress.
#[derive(Clone, Debug)]
pub struct RefDrag {
	/// The repository (and block) the dragged ref belongs to.
	origin:   Origin,
	/// The dragged ref.
	source:   RefTarget,
	/// Where the press started.
	arm:      Arm,
	/// The ghost, once dragging.
	ghost:    Option<NodeId>,
	/// The highlighted drop target.
	over:     Option<NodeId>,
	/// Pointer and scroller for edge scrolling.
	pointer:  Vec2,
	/// Scroll target.
	scroller: Option<NodeId>,
	/// Edge-scroll state.
	scroll:   AutoScroll,
}

/// Installs the document-level drag listeners.
///
/// Moves and the release on `<body>` (wherever they land), a canceled
/// press and a lost capture at the root, and any press clearing the
/// previous drag's swallowed click.
pub fn install(app: &mut Tern) {
	let body = app.ui.body();
	let root = app.ui.root();
	app.ui
		.on(body, EventKind::PointerDown, |app: &mut Tern, _: &mut Event| app.git.dragged = false);
	app.ui.on(body, EventKind::PointerMove, drag_move);
	app.ui.on(body, EventKind::PointerUp, drag_end);
	app.ui
		.on(root, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| {
			cancel(app);
		});
	// Before the drag starts the press target may go (the drag carries on);
	// once it runs, the ghost holds the pointer and losing it cancels.
	app.ui
		.on(root, EventKind::LostPointerCapture, |app: &mut Tern, _: &mut Event| {
			if app.git.drag.as_ref().is_some_and(|d| d.ghost.is_some()) {
				cancel(app);
			}
		});
}

/// `origin`'s repository as a ref node's `data-repo`: its host and root.
fn repo_key(origin: &Origin) -> String {
	format!("{}:{}", origin.root.host, origin.root.root.display())
}

/// Makes `node` a draggable ref of `origin`'s repository and a drop target.
pub fn attach(app: &mut Tern, origin: &Origin, node: NodeId, target: &RefTarget) {
	let ui = &mut app.ui;
	ui.set_attr(node, "data-ref", target.name.clone());
	ui.set_attr(node, "data-repo", repo_key(origin));
	if target.tag {
		ui.set_attr(node, "data-tag", true);
	}
	let source = target.clone();
	let origin = origin.clone();
	ui.on(node, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Primary && !ev.mods.secondary {
			cancel(app);
			app.git.drag = Some(RefDrag {
				origin:   origin.clone(),
				source:   source.clone(),
				arm:      Arm::new(Vec2::new(ev.x, ev.y), THRESHOLD, Axis::Both),
				ghost:    None,
				over:     None,
				pointer:  Vec2::new(ev.x, ev.y),
				scroller: None,
				scroll:   AutoScroll::default(),
			});
		}
	});
}

/// Whether a drag just ended on this press (the click that follows is not
/// a click on the row).
pub fn swallow_click(app: &mut Tern) -> bool {
	std::mem::take(&mut app.git.dragged)
}

/// Cancels the press or drag in progress; returns whether a ghost was
/// showing.
///
/// Esc, the window losing focus, a canceled press and the ghost losing the
/// pointer land here: the highlight goes, the ghost fades out and the
/// release that follows clicks nothing.
pub fn cancel(app: &mut Tern) -> bool {
	let Some(drag) = app.git.drag.take() else {
		return false;
	};
	let moving = drag.ghost.is_some();
	finish(app, drag::Finish::Cancel(drag), Vec2::ZERO);
	moving
}

/// Follows the pointer: starts the drag past the threshold (the ghost takes
/// the pointer capture), moves the ghost, highlights the ref under the
/// pointer. A drag whose release never came (the button is up) cancels.
fn drag_move(app: &mut Tern, ev: &mut Event) {
	if app.git.drag.is_none() {
		return;
	}
	if app.ui.input().pressed() != Some(PointerButton::Primary) {
		cancel(app);
		return;
	}
	let Some(drag) = &mut app.git.drag else {
		return;
	};
	if drag.ghost.is_none() && !drag.arm.advance(Vec2::new(ev.x, ev.y)) {
		return;
	}
	let _span = tracing::trace_span!("git_ref_drag", id = drag.origin.block).entered();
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
		drag::capture(&mut app.ui, ghost);
		if let Some(drag) = &mut app.git.drag {
			drag.ghost = Some(ghost);
		}
	}
	let Some(drag) = app.git.drag.clone() else {
		return;
	};
	if let Some(ghost) = drag.ghost {
		// Window px, in the ghost's zoomed px (`--tn-zoom`).
		let z = app.ui.zoom_of(ghost);
		app.ui
			.style(ghost)
			.set(P::Left, z.local(ev.x + 12.0))
			.set(P::Top, z.local(ev.y + 10.0));
	}
	let over = target_at(app, &drag.origin, ev.x, ev.y)
		.filter(|(_, t)| *t != drag.source)
		.map(|(n, _)| n);
	if over != drag.over {
		unhighlight(app, drag.over);
		if let Some(new) = over {
			app.ui.add_class(new, "drop-target");
		}
		if let Some(d) = &mut app.git.drag {
			d.over = over;
		}
	}
	edge_scroll(app, Vec2::new(ev.x, ev.y));
	ev.prevent();
}

/// Tracks the scrollable list under the pointer and schedules an edge tick.
fn edge_scroll(app: &mut Tern, point: Vec2) {
	let scroller = app.ui.hit_test(point.x, point.y).and_then(|hit| {
		[".ks-sub", ".ks-list", ".kg-scroll"]
			.into_iter()
			.filter_map(|selector| app.ui.closest(hit, selector))
			.find(|&node| app.ui.max_scroll(node)[1] > 0.0)
	});
	let scroll = scroller.and_then(|node| {
		let rect = app.ui.rect(node);
		let speed =
			drag::edge_speed(point.y, rect.y, rect.h, app.ui.zoom_of(node).factor(), 24.0, 14.0);
		(speed != 0.0).then_some((node, speed))
	});
	let Some(d) = app.git.drag.as_mut() else {
		return;
	};
	d.pointer = point;
	d.scroller = scroll.map(|(node, _)| node);
	d.scroll
		.update(&mut app.ui, scroll.map_or(0.0, |(_, speed)| speed), scroll_tick);
}

/// Scrolls the hovered list and updates its highlighted ref.
fn scroll_tick(app: &mut Tern) {
	let Some(d) = app.git.drag.as_mut() else {
		return;
	};
	let speed = d.scroll.tick();
	let (Some(node), point) = (d.scroller, d.pointer) else {
		return;
	};
	if speed == 0.0 {
		return;
	}
	if !app.ui.contains(node) {
		return;
	}
	drag::scroll(&mut app.ui, node, speed);
	let mut ev = Event::new(EventKind::PointerMove, node);
	ev.x = point.x;
	ev.y = point.y;
	drag_move(app, &mut ev);
}

/// Ends the press: a drag released over another ref of its repository
/// opens the drop menu, anywhere else it cancels.
fn drag_end(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(drag) = app.git.drag.take() else {
		return;
	};
	finish(app, drag::Finish::Commit(drag), Vec2::new(ev.x, ev.y));
}

/// Dispatches ref drop and cancellation through the shared lifecycle.
fn finish(app: &mut Tern, outcome: drag::Finish<RefDrag>, point: Vec2) {
	drag::finish(app, outcome, move |app, drag| commit(app, drag, point), cancel_press, None);
}

/// Clears a canceled ref drag.
fn cancel_press(app: &mut Tern, drag: RefDrag) {
	let mut scroll = drag.scroll;
	scroll.stop(&mut app.ui);
	let RefDrag { ghost: Some(ghost), over, .. } = drag else {
		return;
	};
	app.git.dragged = true;
	unhighlight(app, over);
	app.ui.release_pointer_capture();
	fade_out(app, ghost);
}

/// Opens the ref drop menu for a valid target.
fn commit(app: &mut Tern, drag: RefDrag, point: Vec2) {
	let mut scroll = drag.scroll;
	scroll.stop(&mut app.ui);
	let RefDrag { origin, source, ghost: Some(ghost), over, .. } = drag else {
		return;
	};
	let _span = tracing::trace_span!("git_ref_drop", id = origin.block).entered();
	app.git.dragged = true;
	unhighlight(app, over);
	match target_at(app, &origin, point.x, point.y).filter(|(_, t)| *t != source) {
		Some((_, target)) => {
			app.ui.remove(ghost);
			super::menus::drop_ref(app, &origin, &source, &target, point.x, point.y);
		},
		None => fade_out(app, ghost),
	}
}

/// Clears the drop-target highlight from `over` (when it is still there).
fn unhighlight(app: &mut Tern, over: Option<NodeId>) {
	if let Some(over) = over
		&& app.ui.contains(over)
	{
		app.ui.remove_class(over, "drop-target");
	}
}

/// Removes a canceled drag's ghost after its fade (at once with reduced
/// motion).
fn fade_out(app: &mut Tern, ghost: NodeId) {
	if app.ui.reduced_motion {
		app.ui.remove(ghost);
		return;
	}
	app.ui.add_class(ghost, "out");
	app.ui.after(FADE_MS, move |app: &mut Tern| {
		if app.ui.contains(ghost) {
			app.ui.remove(ghost);
		}
	});
}

/// The ref element of `origin`'s repository under viewport point (`x`,
/// `y`) and its ref.
fn target_at(app: &mut Tern, origin: &Origin, x: f32, y: f32) -> Option<(NodeId, RefTarget)> {
	app.ui.flush();
	drag::target(&mut app.ui, Vec2::new(x, y), |ui, hit| {
		let node = ui
			.inclusive_ancestors(hit)
			.find(|&n| ui.attr(n, "data-ref").is_some())?;
		if ui.attr(node, "data-repo")?.text()? != repo_key(origin) {
			return None;
		}
		let name = ui.attr(node, "data-ref")?.text()?.into_owned();
		let tag = ui.attr(node, "data-tag").is_some();
		Some((node, RefTarget { name, tag }))
	})
}
