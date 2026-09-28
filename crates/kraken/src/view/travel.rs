//! Back and forward through the active repository's selections and the
//! diff surface
//! ([`RepoSession::travel`](crate::session::repo::RepoSession::travel)):
//! ⌘[ / ⌘], the palette's Go back / Go forward and the two-finger swipe.
//!
//! A swipe claims its `Began` only when there is somewhere to go that way
//! (fingers moving right go back). While the fingers move, the surface the
//! step changes follows them — the diff surface when one is open, else the
//! inspector — and a glass chevron at the leading edge fades in with the
//! progress. `Ended` slides the surface out, travels and lets the new state
//! arrive from the other side; `Cancelled` springs back. With reduced motion
//! nothing follows: only the chevron shows and the step is instant. A
//! discrete swipe (a lone `Ended`) travels directly.

use stencil_ui::{Event, EventKind, NodeId, ScrollPhase, SwipeDirection, ui};

use super::{Kraken, dialog, palette, prefs};
use crate::session::repo::{Selection, Travel};

/// How far the following surface travels at full progress (px).
const FOLLOW_PX: f32 = 140.0;
/// The slide out when a swipe commits and the spring back when it does
/// not (ms; matches `.k-swipe-go` / `.k-swipe-back` in `overlays.css`).
const SETTLE_MS: f64 = 200.0;
/// The arrival animation (ms; matches `.k-arrive-*` in `overlays.css`).
const ARRIVE_MS: f64 = 380.0;

/// The swipe chevron and the swipe in progress.
#[derive(Clone, Copy, Debug, Default)]
pub struct TravelView {
	/// `.k-swipe`: the edge chevron in the panel.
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

/// Mounts the edge chevron and listens for swipes.
pub fn install(app: &mut Kraken) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="k-swipe" aria-hidden="true">
			<span class="k-swipe-b"><i:back/></span>
			<span class="k-swipe-f"><i:chev-r/></span>
		</div>
	);
	app.travel.edge = r.root;
	let body = app.ui.body();
	app.ui.on(body, EventKind::Swipe, swipe);
}

/// Whether the active repository can step `way` right now (no page,
/// palette or dialog over it).
pub fn can(app: &Kraken, way: Travel) -> bool {
	!prefs::is_open(app)
		&& !palette::is_open(app)
		&& !dialog::is_open(app)
		&& app.session.repo().is_some_and(|r| r.can_travel(way))
}

/// Steps `way` (⌘[ / ⌘], the palette, a discrete swipe) with the arrival
/// animation; false when there is nowhere to go.
pub fn go(app: &mut Kraken, way: Travel) -> bool {
	if !can(app, way) {
		return false;
	}
	let mut moved = false;
	app.session.with_repo(|repo, _| moved = repo.travel(way));
	super::menus::close(app);
	app.render();
	arrive(app, way);
	moved
}

/// The document's swipe listener.
fn swipe(app: &mut Kraken, ev: &mut Event) {
	match ev.phase {
		ScrollPhase::Began => {
			let way = match ev.swipe {
				Some(SwipeDirection::Right) => Travel::Back,
				Some(SwipeDirection::Left) => Travel::Forward,
				_ => return,
			};
			if !can(app, way) {
				return;
			}
			ev.prevent();
			begin(app, way);
		},
		ScrollPhase::Changed => {
			if app.travel.swipe.is_some() {
				ev.prevent();
				follow(app, ev.progress);
			}
		},
		ScrollPhase::Ended => {
			if app.travel.swipe.is_some() {
				ev.prevent();
				commit(app);
				return;
			}
			// A discrete swipe: a lone `Ended` with the full progress.
			let way = match ev.swipe {
				Some(SwipeDirection::Right) => Travel::Back,
				Some(SwipeDirection::Left) => Travel::Forward,
				_ => return,
			};
			if ev.progress >= 1.0 && go(app, way) {
				ev.prevent();
			}
		},
		ScrollPhase::Cancelled => {
			if app.travel.swipe.is_some() {
				ev.prevent();
				cancel(app);
			}
		},
		ScrollPhase::None => {},
	}
}

/// The region showing the current place: the diff surface, else the
/// inspector while something is selected.
fn current_region(app: &Kraken) -> Option<NodeId> {
	let repo = app.session.repo()?;
	if repo.open.is_some() {
		Some(app.regions.surface)
	} else if repo.sel != Selection::None {
		Some(app.regions.inspector)
	} else {
		None
	}
}

/// Claims a swipe: shows the chevron for `way`.
fn begin(app: &mut Kraken, way: Travel) {
	if let Some(old) = app.travel.swipe.take() {
		settle(app, old);
	}
	app.travel.seq = app.travel.seq.wrapping_add(1);
	let follow = if app.ui.reduced_motion {
		None
	} else {
		current_region(app)
	};
	let edge = app.travel.edge;
	let ui = &mut app.ui;
	ui.remove_class(edge, "done");
	ui.toggle_class(edge, "fwd", way == Travel::Forward);
	ui.add_class(edge, "on");
	ui.set_style_prop(edge, "opacity", "0");
	if let Some(node) = follow {
		ui.remove_class(node, "k-swipe-back");
		ui.add_class(node, "k-swiping");
		ui.add_class(app.regions.panel, "k-swiping");
	}
	app.travel.swipe = Some(Swipe { way, follow });
}

/// Moves the following region and the chevron to `progress` (`0..=1`).
fn follow(app: &mut Kraken, progress: f32) {
	let Some(s) = app.travel.swipe else {
		return;
	};
	let p = progress.clamp(0.0, 1.0);
	let sign = if s.way == Travel::Back { 1.0 } else { -1.0 };
	let edge = app.travel.edge;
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

/// The fingers lifted past the threshold: slides the region out, travels,
/// then lets the new state arrive.
fn commit(app: &mut Kraken) {
	let Some(s) = app.travel.swipe else {
		return;
	};
	hide_edge(app);
	let Some(node) = s.follow else {
		app.travel.swipe = None;
		go(app, s.way);
		return;
	};
	let sign = if s.way == Travel::Back { 1.0 } else { -1.0 };
	let w = app.ui.rect(node).w.max(FOLLOW_PX);
	let ui = &mut app.ui;
	ui.remove_class(node, "k-swiping");
	ui.add_class(node, "k-swipe-go");
	ui.set_style_prop(node, "transform", &format!("translateX({:.1}px)", sign * w * 0.5));
	ui.set_style_prop(node, "opacity", "0");
	let seq = app.travel.seq;
	app.ui.after(SETTLE_MS, move |app: &mut Kraken| {
		if app.travel.seq == seq
			&& let Some(s) = app.travel.swipe.take()
		{
			settle(app, s);
			go(app, s.way);
		}
	});
}

/// The fingers lifted short of the threshold: springs the region back.
fn cancel(app: &mut Kraken) {
	let Some(s) = app.travel.swipe.take() else {
		return;
	};
	hide_edge(app);
	let Some(node) = s.follow else {
		return;
	};
	let ui = &mut app.ui;
	ui.remove_class(node, "k-swiping");
	ui.add_class(node, "k-swipe-back");
	ui.set_style_prop(node, "transform", "");
	let seq = app.travel.seq;
	app.ui.after(SETTLE_MS, move |app: &mut Kraken| {
		if app.travel.seq == seq {
			app.ui.remove_class(node, "k-swipe-back");
			app.ui.remove_class(app.regions.panel, "k-swiping");
		}
	});
}

/// Fades the chevron out.
fn hide_edge(app: &mut Kraken) {
	let edge = app.travel.edge;
	let ui = &mut app.ui;
	ui.add_class(edge, "done");
	ui.remove_class(edge, "on");
	ui.remove_class(edge, "ready");
	ui.set_style_prop(edge, "opacity", "");
	ui.set_style_prop(edge, "transform", "");
}

/// Drops the inline follow state of a finished swipe's region.
fn settle(app: &mut Kraken, s: Swipe) {
	if let Some(node) = s.follow {
		let ui = &mut app.ui;
		for class in ["k-swiping", "k-swipe-go", "k-swipe-back"] {
			ui.remove_class(node, class);
		}
		ui.remove_class(app.regions.panel, "k-swiping");
		ui.set_style_prop(node, "transform", "");
		ui.set_style_prop(node, "opacity", "");
	}
}

/// Slides the region showing the new place in from the side the step came
/// from (nothing with reduced motion).
fn arrive(app: &mut Kraken, way: Travel) {
	if app.ui.reduced_motion {
		return;
	}
	let Some(node) = current_region(app) else {
		return;
	};
	let class = match way {
		Travel::Back => "k-arrive-back",
		Travel::Forward => "k-arrive-fwd",
	};
	let ui = &mut app.ui;
	ui.remove_class(node, "k-arrive-back");
	ui.remove_class(node, "k-arrive-fwd");
	ui.add_class(node, class);
	app.ui
		.after(ARRIVE_MS, move |app: &mut Kraken| app.ui.remove_class(node, class));
}
