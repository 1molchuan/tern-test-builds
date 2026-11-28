//! Three fingers swiping left or right cycle the current session's tabs:
//! fingers left show the next tab (⇧⌘]), fingers right the previous one
//! (⇧⌘[), wrapping like the keys.
//!
//! A [`SwipeKind::Fingers`] swipe (three fingers on a trackpad, two on a
//! touch screen) anywhere over the window claims its `Began` when the
//! the session has another tab and no palette, picker or tab peek is up. While
//! the fingers move, the stage follows them, rubber-banded, the tab coming
//! in rides in beside it as its last still (`super::thumbs`), and a glass
//! chip at the edge the tab comes in from names it (Deck icon and title),
//! all there by [`CHIP_FULL`] of the way and
//! firming up once lifting would switch (the document's
//! [`SwipeTuning::commit`](stencil_ui::SwipeTuning::commit)). `Ended` slides
//! the stage out, switches through the keys' command and lets the tab
//! arrive from the side the fingers pulled it in from; `Canceled` springs
//! back. A swipe begun while the last one still slides out lands that one
//! first, so quick swipes step a tab each. With reduced motion nothing
//! follows: only the chip shows, and the window's last frame dissolves into
//! the new tab ([`dissolve`]). A discrete three-finger swipe (a lone
//! `Ended`) switches directly (in Tiles on the carousel, from rest). In Tiles
//! the stage's carousel takes the switch over: on release the tab slides on
//! out from where the fingers left it as the next comes in beside it
//! ([`super::stage::carry`]), with no slide-out or arrival of its own. Two
//! fingers stay a git block's back / forward.

use stencil_effects::screen::{self, ScreenTransition};
use stencil_kit::gesture::{SwipeFollow, SwipeReach, SwipeStep};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, InlineStyle, NodeId, SwipeDirection, SwipeKind,
	css::{Property as P, TransformFn},
	ui,
};

use super::{Tern, commands::Command, deck, palette, peek, picker};

/// How far the stage follows the fingers at full progress (px, before the
/// rubber band).
const FOLLOW_PX: f32 = 140.0;
/// How far the chip slides in from its edge (px).
const CHIP_PX: f32 = 18.0;
/// The swipe progress by which the chip is all there.
const CHIP_FULL: f32 = 0.3;
/// The stage's classes while a swipe settles or its tab arrives.
const STAGE_CLASSES: [&str; 4] = ["tsw-go", "tsw-back", "tsw-in-next", "tsw-in-prev"];

/// The destination chip and the swipe under way.
#[derive(Debug, Default)]
pub struct TabSwipe {
	/// `.tsw`: the chip's box, laid over the stage.
	root:    NodeId,
	/// `.tsw-chip`.
	chip:    NodeId,
	/// `.tsw-still`: the tab coming in, as it last showed, beside the stage.
	still:   NodeId,
	/// `.tsw-dk`, the destination's Deck icon host.
	deck:    NodeId,
	/// `.tsw-t`, the destination's title.
	title:   NodeId,
	/// The claimed swipe.
	swipe:   SwipeFollow<Swipe>,
	/// A committed swipe whose stage slides out before its tab shows.
	leaving: Option<Swipe>,
}

/// Which way a swipe cycles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
	/// Fingers left: the next tab, coming in from the right.
	Next,
	/// Fingers right: the previous tab, coming in from the left.
	Prev,
}

impl Way {
	/// The way fingers moving `direction` cycle, if horizontal.
	const fn of(direction: SwipeDirection) -> Option<Self> {
		match direction {
			SwipeDirection::Left => Some(Self::Next),
			SwipeDirection::Right => Some(Self::Prev),
			SwipeDirection::Up | SwipeDirection::Down => None,
		}
	}

	/// Tabs along ([`crate::session::Session::cycled_tab`]).
	const fn step(self) -> isize {
		match self {
			Self::Next => 1,
			Self::Prev => -1,
		}
	}

	/// The way the stage moves with the fingers.
	const fn sign(self) -> f32 {
		match self {
			Self::Next => -1.0,
			Self::Prev => 1.0,
		}
	}

	/// The keys' command.
	const fn command(self) -> Command {
		match self {
			Self::Next => Command::NextTab,
			Self::Prev => Command::PrevTab,
		}
	}

	/// The stage's arrival class.
	const fn arrival(self) -> &'static str {
		match self {
			Self::Next => "tsw-in-next",
			Self::Prev => "tsw-in-prev",
		}
	}

	/// The `@keyframes` the arrival class runs.
	const fn arrival_keyframes(self) -> &'static str {
		match self {
			Self::Next => "tswInNext",
			Self::Prev => "tswInPrev",
		}
	}
}

/// A claimed or committed swipe.
#[derive(Clone, Copy, Debug)]
struct Swipe {
	/// Where it goes.
	way:    Way,
	/// The tab it began on: once another shows, the swipe switches nothing.
	from:   u64,
	/// The stage follows the fingers (not under reduced motion).
	follow: bool,
	/// The stage moved with the fingers, so a cancel springs it back.
	moved:  bool,
	/// How far it moved (px).
	x:      f32,
}

/// Mounts the chip into the panel and listens for swipes over the window
/// and for the end of the stage's motion.
pub fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="tsw" aria-hidden="true">
			<div class="tsw-room"><div ref=still class="tsw-still"/></div>
			<div ref=chip class="tsw-chip">
				<span class="tsw-b"><i:back/></span>
				<span ref=deck class="tsw-dk"/>
				<span ref=title class="tsw-t"/>
				<span class="tsw-f"><i:chev-r/></span>
			</div>
		</div>
	);
	let body = ui.body();
	ui.on(body, EventKind::Swipe, swipe);
	ui.on(stage, EventKind::TransitionEnd, settled);
	ui.on(stage, EventKind::TransitionCancel, settled);
	ui.on(stage, EventKind::AnimationEnd, arrived);
	ui.on(stage, EventKind::AnimationCancel, arrived);
	app.tabswipe.root = r.root;
	app.tabswipe.chip = r.chip;
	app.tabswipe.still = r.still;
	app.tabswipe.deck = r.deck;
	app.tabswipe.title = r.title;
}

/// Lands a sliding switch at once and drops a claimed swipe and the
/// stage's swipe styles: the tab peek is about to move the stage (a stage
/// the peek already moves is left alone).
pub fn settle(app: &mut Tern) {
	let stage = app.stage.root();
	let styled = STAGE_CLASSES.iter().any(|c| app.ui.has_class(stage, c));
	if !styled && !app.tabswipe.swipe.is_held() && app.tabswipe.leaving.is_none() {
		return;
	}
	if app.tabswipe.swipe.take().is_some() {
		hide_chip(app);
	}
	if let Some(s) = app.tabswipe.leaving.take() {
		switch(app, s);
	}
	clear_stage(app);
}

/// The window's swipe listener: three fingers moving left or right.
fn swipe(app: &mut Tern, ev: &mut Event) {
	if ev.swipe_kind != SwipeKind::Fingers {
		return;
	}
	let Some(way) = ev.swipe.and_then(Way::of) else {
		return;
	};
	let _span = tracing::trace_span!("tab_swipe").entered();
	let tuning = app.ui.host_config().tuning.swipe;
	match app.tabswipe.swipe.step(ev, tuning) {
		SwipeStep::Begin => {
			if can(app, way) {
				ev.prevent();
				begin(app, way);
			}
		},
		SwipeStep::Follow(s, reach) => follow(app, s, reach),
		SwipeStep::Commit(s) => commit(app, s),
		// A discrete swipe: a lone `Ended` with the full progress.
		SwipeStep::Discrete => {
			land(app);
			if ev.progress >= 1.0 && can(app, way) {
				ev.prevent();
				let from = app.session.tab().map_or_default(|t| t.id);
				let s = Swipe { way, from, follow: false, moved: false, x: 0.0 };
				if app.ui.reduced_motion {
					dissolve(app, s);
				} else {
					// In Tiles the carousel brings the tab in, from rest.
					if super::stage::slides(app) {
						super::stage::carry(app, 0.0);
					}
					if switch(app, s) {
						arrive(app, way);
					}
				}
			}
		},
		SwipeStep::Cancel(s) => cancel(app, s),
		SwipeStep::Ignore => {},
	}
}

/// Whether a swipe `way` has somewhere to go now: another tab in the
/// session, nothing modal up, the stage not moved by the peek.
fn can(app: &Tern, way: Way) -> bool {
	!palette::is_open(app)
		&& !picker::is_open(app)
		&& !peek::is_open(app)
		&& !peek::zooming(app)
		&& destination(app, way).is_some()
}

/// The index of the tab a swipe `way` shows, unless it is the active one.
fn destination(app: &Tern, way: Way) -> Option<usize> {
	let s = &app.session;
	s.cycled_tab(way.step()).filter(|&i| i != s.nav.active)
}

/// Claims a swipe `way`: lands the last one, names the destination and
/// lays the chip over the stage at the edge it comes in from.
fn begin(app: &mut Tern, way: Way) {
	land(app);
	let s = &app.session;
	let Some((tab, from)) = destination(app, way)
		.and_then(|i| s.tabs.get(i))
		.zip(s.tab().map(|t| t.id))
	else {
		return;
	};
	let icon = deck::Deck::of(s, tab);
	let title = icon.beside(s.tab_title(tab));
	let follow = !app.ui.reduced_motion;
	// The tab coming in shows beside the stage as it follows the fingers.
	let thumb = follow.then(|| app.thumbs.painter(tab.id)).flatten();
	let stage = app.stage.root();
	clear_stage(app);
	let (area, panel) = (app.ui.rect(stage), app.ui.rect(app.regions.panel));
	let still = app.tabswipe.still;
	match thumb {
		Some(thumb) => app.ui.set_painted(still, thumb),
		None => app.ui.clear_painted(still),
	}
	app.ui
		.style(still)
		.set(P::Transform, TransformFn::translate_x(-way.sign() * area.w));
	let TabSwipe { root, chip, deck: host, title: label, .. } = app.tabswipe;
	let ui = &mut app.ui;
	ui.set_style(
		root,
		InlineStyle::new()
			.with(P::Left, area.x - panel.x)
			.with(P::Top, area.y - panel.y)
			.with(P::Width, area.w)
			.with(P::Height, area.h),
	);
	ui.set_text(label, &title);
	ui.clear_children(host);
	deck::mount(ui, host, &icon, None);
	ui.remove_class(root, "done");
	ui.remove_class(root, "ready");
	ui.toggle_class(root, "next", way == Way::Next);
	ui.add_class(root, "on");
	ui.style(chip).set(P::Opacity, 0.0);
	app.tabswipe
		.swipe
		.claim(Swipe { way, from, follow, moved: false, x: 0.0 });
}

/// Moves the stage and the chip as far as claimed swipe `s` reached.
fn follow(app: &mut Tern, s: Swipe, reach: SwipeReach) {
	let p = reach.progress;
	let sign = s.way.sign();
	// The chip slides in from its edge and is all there a short way in;
	// its ring says when lifting switches.
	let shown = (p / CHIP_FULL).min(1.0);
	let TabSwipe { root, chip, still, .. } = app.tabswipe;
	let stage = app.stage.root();
	let ui = &mut app.ui;
	ui.style(chip)
		.set(P::Opacity, shown)
		.set(P::Transform, TransformFn::translate_x(-sign * CHIP_PX * (1.0 - shown)));
	ui.toggle_class(root, "ready", reach.commits);
	if s.follow {
		// Rubber-banded: the stage lags the fingers more as it goes.
		let x = sign * FOLLOW_PX * p.mul_add(-0.35, 1.0) * p;
		ui.style(stage)
			.set(P::Transform, TransformFn::translate_x(x));
		// The tab coming in rides a stage's width behind it.
		let w = ui.box_size(root).w;
		ui.style(still)
			.set(P::Transform, TransformFn::translate_x(x - sign * w));
		app.tabswipe.swipe.claim(Swipe { moved: true, x, ..s });
	}
}

/// The fingers lifted swipe `s` past the threshold: slides the stage out,
/// then switches ([`land`], once [`settled`]); in Tiles the carousel
/// slides on from where the fingers left the stage.
fn commit(app: &mut Tern, s: Swipe) {
	hide_chip(app);
	if !s.follow {
		dissolve(app, s);
		return;
	}
	if super::stage::slides(app) {
		clear_stage(app);
		super::stage::carry(app, s.x);
		switch(app, s);
		return;
	}
	let stage = app.stage.root();
	let w = app.ui.rect(stage).w.max(FOLLOW_PX);
	let ui = &mut app.ui;
	ui.add_class(stage, "tsw-go");
	ui.style(stage)
		.set(P::Transform, TransformFn::translate_x(s.way.sign() * w * 0.5))
		.set(P::Opacity, 0.0);
	app.tabswipe.leaving = Some(s);
}

/// The stage's listener for its transitions' ends and cancels: the slide
/// out's fade (`.tsw-go`, which always runs: the stage goes from shown to
/// transparent) lands the switch, the spring back's move (`.tsw-back`)
/// drops its class. A swipe begun meanwhile cleared both classes first.
fn settled(app: &mut Tern, ev: &mut Event) {
	let stage = app.stage.root();
	if ev.target != stage {
		return;
	}
	match ev.property {
		Some(P::Opacity) if app.ui.has_class(stage, "tsw-go") => land(app),
		Some(P::Transform) if app.ui.has_class(stage, "tsw-back") => {
			app.ui.remove_class(stage, "tsw-back");
		},
		_ => {},
	}
}

/// Lands a committed swipe whose stage slides out: the stage comes back
/// and its tab shows, arriving.
fn land(app: &mut Tern) {
	let Some(s) = app.tabswipe.leaving.take() else {
		return;
	};
	clear_stage(app);
	if switch(app, s) {
		arrive(app, s.way);
	}
}

/// Switches for swipe `s` under reduced motion (nothing followed the
/// fingers): the window's last frame dissolves into the new tab
/// ([`stencil_effects::screen::play_then`], a short fade), never through
/// blank.
fn dissolve(app: &mut Tern, s: Swipe) {
	screen::play_then(
		&mut app.ui,
		ScreenTransition::Fade(screen::REDUCED_FADE_MS),
		move |app: &mut Tern| {
			switch(app, s);
		},
	);
}

/// Runs swipe `s`'s command unless another tab than the one it began on
/// shows by now; returns whether it ran.
fn switch(app: &mut Tern, s: Swipe) -> bool {
	if app.session.tab().map(|t| t.id) != Some(s.from) {
		return false;
	}
	s.way.command().run(app);
	true
}

/// Lets the tab just shown arrive from the side `way` brings it in from
/// (nothing with reduced motion, nor in Tiles, whose carousel brings it);
/// [`arrived`] drops the class.
fn arrive(app: &mut Tern, way: Way) {
	if app.ui.reduced_motion || super::stage::slides(app) {
		return;
	}
	let stage = app.stage.root();
	clear_stage(app);
	app.ui.add_class(stage, way.arrival());
}

/// The stage's listener for its animations' ends and cancels: an arrival
/// that ran its course or was cut short drops its class, so it does not
/// play again on the next reveal.
fn arrived(app: &mut Tern, ev: &mut Event) {
	let stage = app.stage.root();
	if ev.target != stage {
		return;
	}
	for way in [Way::Next, Way::Prev] {
		if ev.animation.as_deref() == Some(way.arrival_keyframes()) {
			app.ui.remove_class(stage, way.arrival());
		}
	}
}

/// The fingers lifted swipe `s` short of the threshold: springs the stage
/// back ([`settled`] drops the spring once it rests). A stage that never
/// moved has nothing to spring back.
fn cancel(app: &mut Tern, s: Swipe) {
	hide_chip(app);
	if !s.moved {
		return;
	}
	let stage = app.stage.root();
	app.ui.add_class(stage, "tsw-back");
	app.ui.style(stage).clear(P::Transform);
}

/// Fades the chip out.
fn hide_chip(app: &mut Tern) {
	let TabSwipe { root, chip, still, .. } = app.tabswipe;
	let ui = &mut app.ui;
	ui.clear_painted(still);
	ui.style(still).clear(P::Transform);
	ui.add_class(root, "done");
	ui.remove_class(root, "on");
	ui.remove_class(root, "ready");
	ui.style(chip).clear(P::Opacity).clear(P::Transform);
}

/// Puts the stage back where it rests, with none of the swipe's classes.
fn clear_stage(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	for class in STAGE_CLASSES {
		ui.remove_class(stage, class);
	}
	ui.style(stage).clear(P::Transform).clear(P::Opacity);
}
