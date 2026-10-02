//! Back and forward through a git block's selections and diff surface
//! ([`RepoSession::travel`](stencil_git::repo::RepoSession::travel)):
//! ⌘[ / ⌘], the palette's Go back / Go forward and the two-finger swipe
//! over the block.
//!
//! A swipe claims its `Began` only when there is somewhere to go that way
//! (fingers moving right go back). While the fingers move, the surface the
//! step changes follows them — the diff surface when one is open, else the
//! inspector — and a glass chevron at the block's leading edge fades in
//! with the progress. `Ended` slides the surface out, travels and lets the
//! new state arrive from the other side; `Canceled` springs back. With
//! reduced motion nothing follows: only the chevron shows and the step is
//! instant. A discrete swipe (a lone `Ended`) travels directly.

use stencil_git::repo::{Selection, Travel};
use stencil_ui::{Event, EventKind, NodeId, ScrollPhase, SwipeDirection, ui};

use super::{dialog, view, view_mut};
use crate::view::{Tern, palette};

/// How far the following surface travels at full progress (px).
const FOLLOW_PX: f32 = 140.0;
/// The slide out when a swipe commits and the spring back when it does
/// not (ms; matches `.gb-swipe-go` / `.gb-swipe-back` in `git-graph.css`).
const SETTLE_MS: f64 = 200.0;
/// The arrival animation (ms; matches `.gb-arrive-*` in `git-graph.css`).
const ARRIVE_MS: f64 = 380.0;

/// The swipe chevron and the swipe in progress.
#[derive(Clone, Copy, Debug, Default)]
pub struct TravelView {
	/// `.gb-swipe`: the edge chevron in the block.
	edge:  NodeId,
	/// The claimed swipe.
	swipe: Option<Swipe>,
	/// Bumped per claimed swipe, so a late settle timer leaves a newer one
	/// alone.
	seq:   u32,
}

/// A claimed swipe.
#[derive(Clone, Copy, Debug)]
struct Swipe {
	/// Where it goes.
	way:    Travel,
	/// The region following the fingers (none with reduced motion or when
	/// nothing shows the current place).
	follow: Option<NodeId>,
}

/// Mounts git block `id`'s edge chevron and listens for swipes over the
/// block.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(root) = view(app, id).map(|v| v.regions.root) else {
		return;
	};
	let ui = &mut app.ui;
	let r = ui!(ui, root =>
		<div class="gb-swipe" aria-hidden="true">
			<span class="gb-swipe-b"><i:back/></span>
			<span class="gb-swipe-f"><i:chev-r/></span>
		</div>
	);
	ui.on(root, EventKind::Swipe, move |app: &mut Tern, ev: &mut Event| swipe(app, id, ev));
	if let Some(view) = view_mut(app, id) {
		view.travel.edge = r.root;
	}
}

/// Git block `id`'s travel state.
fn state(app: &Tern, id: u64) -> TravelView {
	view(app, id).map(|v| v.travel).unwrap_or_default()
}

/// Stores git block `id`'s claimed swipe.
fn set_swipe(app: &mut Tern, id: u64, swipe: Option<Swipe>) {
	if let Some(view) = view_mut(app, id) {
		view.travel.swipe = swipe;
	}
}

/// Takes git block `id`'s claimed swipe.
fn take_swipe(app: &mut Tern, id: u64) -> Option<Swipe> {
	view_mut(app, id).and_then(|v| v.travel.swipe.take())
}

/// Whether git block `id`'s repository can step `way` right now (no
/// palette or dialog over it).
pub fn can(app: &Tern, id: u64, way: Travel) -> bool {
	!palette::is_open(app)
		&& !dialog::is_open(app)
		&& super::repo(app, id).is_some_and(|r| r.can_travel(way))
}

/// Steps git block `id` `way` (⌘[ / ⌘], the palette, a discrete swipe)
/// with the arrival animation; false when there is nowhere to go.
pub fn go(app: &mut Tern, id: u64, way: Travel) -> bool {
	let _span = tracing::trace_span!("git_travel", id).entered();
	if !can(app, id, way) {
		return false;
	}
	let mut moved = false;
	super::with_repo(app, id, |repo, _| moved = repo.travel(way));
	crate::view::menus::close(app);
	app.render();
	arrive(app, id, way);
	moved
}

/// Git block `id`'s swipe listener.
fn swipe(app: &mut Tern, id: u64, ev: &mut Event) {
	let _span = tracing::trace_span!("git_swipe", id).entered();
	let claimed = state(app, id).swipe.is_some();
	match ev.phase {
		ScrollPhase::Began => {
			let way = match ev.swipe {
				Some(SwipeDirection::Right) => Travel::Back,
				Some(SwipeDirection::Left) => Travel::Forward,
				_ => return,
			};
			if !can(app, id, way) {
				return;
			}
			ev.prevent();
			begin(app, id, way);
		},
		ScrollPhase::Changed => {
			if claimed {
				ev.prevent();
				follow(app, id, ev.progress);
			}
		},
		ScrollPhase::Ended => {
			if claimed {
				ev.prevent();
				commit(app, id);
				return;
			}
			// A discrete swipe: a lone `Ended` with the full progress.
			let way = match ev.swipe {
				Some(SwipeDirection::Right) => Travel::Back,
				Some(SwipeDirection::Left) => Travel::Forward,
				_ => return,
			};
			if ev.progress >= 1.0 && go(app, id, way) {
				ev.prevent();
			}
		},
		ScrollPhase::Canceled => {
			if claimed {
				ev.prevent();
				cancel(app, id);
			}
		},
		ScrollPhase::None => {},
	}
}

/// The region of git block `id` showing the current place: the diff
/// surface, else the inspector while commits are selected.
fn current_region(app: &Tern, id: u64) -> Option<NodeId> {
	let repo = super::repo(app, id)?;
	let regions = view(app, id)?.regions;
	if repo.open.is_some() {
		Some(regions.surface)
	} else if matches!(repo.sel, Selection::Commits { .. }) {
		Some(regions.inspector)
	} else {
		None
	}
}

/// The block root of git block `id`.
fn block_root(app: &Tern, id: u64) -> Option<NodeId> {
	view(app, id).map(|v| v.regions.root)
}

/// Claims a swipe over git block `id`: shows the chevron for `way`.
fn begin(app: &mut Tern, id: u64, way: Travel) {
	if let Some(old) = take_swipe(app, id) {
		settle(app, id, old);
	}
	if let Some(view) = view_mut(app, id) {
		view.travel.seq = view.travel.seq.wrapping_add(1);
	}
	let follow = if app.ui.reduced_motion {
		None
	} else {
		current_region(app, id)
	};
	let edge = state(app, id).edge;
	let root = block_root(app, id);
	let ui = &mut app.ui;
	ui.remove_class(edge, "done");
	ui.toggle_class(edge, "fwd", way == Travel::Forward);
	ui.add_class(edge, "on");
	ui.set_style_prop(edge, "opacity", "0");
	if let Some(node) = follow {
		ui.remove_class(node, "gb-swipe-back");
		ui.add_class(node, "gb-swiping");
		if let Some(root) = root {
			ui.add_class(root, "gb-swiping");
		}
	}
	set_swipe(app, id, Some(Swipe { way, follow }));
}

/// Moves git block `id`'s following region and chevron to `progress`
/// (`0..=1`).
fn follow(app: &mut Tern, id: u64, progress: f32) {
	let t = state(app, id);
	let Some(s) = t.swipe else {
		return;
	};
	let p = progress.clamp(0.0, 1.0);
	let sign = if s.way == Travel::Back { 1.0 } else { -1.0 };
	let edge = t.edge;
	let ui = &mut app.ui;
	ui.set_style_prop(edge, "opacity", &format!("{p:.3}"));
	// The chevron slides in from the edge and firms up at full progress.
	ui.set_style_prop(
		edge,
		"transform",
		&format!("translateX({:.1}px)", sign * p.mul_add(18.0, -18.0)),
	);
	ui.toggle_class(edge, "ready", p >= 1.0);
	if let Some(node) = s.follow {
		// Rubber-banded: the surface lags the fingers more as it goes.
		let x = sign * FOLLOW_PX * p.mul_add(-0.35, 1.0) * p;
		ui.set_style_prop(node, "transform", &format!("translateX({x:.1}px)"));
	}
}

/// The fingers lifted past the threshold: slides git block `id`'s region
/// out, travels, then lets the new state arrive.
fn commit(app: &mut Tern, id: u64) {
	let t = state(app, id);
	let Some(s) = t.swipe else {
		return;
	};
	hide_edge(app, id);
	let Some(node) = s.follow else {
		set_swipe(app, id, None);
		go(app, id, s.way);
		return;
	};
	let sign = if s.way == Travel::Back { 1.0 } else { -1.0 };
	let w = app.ui.rect(node).w.max(FOLLOW_PX);
	let ui = &mut app.ui;
	ui.remove_class(node, "gb-swiping");
	ui.add_class(node, "gb-swipe-go");
	ui.set_style_prop(node, "transform", &format!("translateX({:.1}px)", sign * w * 0.5));
	ui.set_style_prop(node, "opacity", "0");
	let seq = t.seq;
	app.ui.after(SETTLE_MS, move |app: &mut Tern| {
		if state(app, id).seq == seq
			&& let Some(s) = take_swipe(app, id)
		{
			settle(app, id, s);
			go(app, id, s.way);
		}
	});
}

/// The fingers lifted short of the threshold: springs git block `id`'s
/// region back.
fn cancel(app: &mut Tern, id: u64) {
	let Some(s) = take_swipe(app, id) else {
		return;
	};
	hide_edge(app, id);
	let Some(node) = s.follow else {
		return;
	};
	let ui = &mut app.ui;
	ui.remove_class(node, "gb-swiping");
	ui.add_class(node, "gb-swipe-back");
	ui.set_style_prop(node, "transform", "");
	let seq = state(app, id).seq;
	app.ui.after(SETTLE_MS, move |app: &mut Tern| {
		if state(app, id).seq == seq {
			app.ui.remove_class(node, "gb-swipe-back");
			if let Some(root) = block_root(app, id) {
				app.ui.remove_class(root, "gb-swiping");
			}
		}
	});
}

/// Fades git block `id`'s chevron out.
fn hide_edge(app: &mut Tern, id: u64) {
	let edge = state(app, id).edge;
	let ui = &mut app.ui;
	ui.add_class(edge, "done");
	ui.remove_class(edge, "on");
	ui.remove_class(edge, "ready");
	ui.set_style_prop(edge, "opacity", "");
	ui.set_style_prop(edge, "transform", "");
}

/// Drops the inline follow state of git block `id`'s finished swipe's
/// region.
fn settle(app: &mut Tern, id: u64, s: Swipe) {
	if let Some(node) = s.follow {
		let root = block_root(app, id);
		let ui = &mut app.ui;
		for class in ["gb-swiping", "gb-swipe-go", "gb-swipe-back"] {
			ui.remove_class(node, class);
		}
		if let Some(root) = root {
			ui.remove_class(root, "gb-swiping");
		}
		ui.set_style_prop(node, "transform", "");
		ui.set_style_prop(node, "opacity", "");
	}
}

/// Slides git block `id`'s region showing the new place in from the side
/// the step came from (nothing with reduced motion).
fn arrive(app: &mut Tern, id: u64, way: Travel) {
	if app.ui.reduced_motion {
		return;
	}
	let Some(node) = current_region(app, id) else {
		return;
	};
	let class = match way {
		Travel::Back => "gb-arrive-back",
		Travel::Forward => "gb-arrive-fwd",
	};
	let ui = &mut app.ui;
	ui.remove_class(node, "gb-arrive-back");
	ui.remove_class(node, "gb-arrive-fwd");
	ui.add_class(node, class);
	app.ui
		.after(ARRIVE_MS, move |app: &mut Tern| app.ui.remove_class(node, class));
}
