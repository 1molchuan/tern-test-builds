//! The sidebar: the vertical tab column (`vtabs`, while tabs are vertical):
//! every session's tabs grouped by session, the tab filter at its foot and,
//! under it in studio, the inbox bell ([`inbox::foot_badge`]).
//!
//! `#sidebar` shows only with vertical tabs (`html.tabs-v`, `tabs.css`); the
//! rows and the filter are `vtabs`'s.
//!
//! **Auto-hide** ([`Settings::tabs_autohide`](crate::settings::Settings),
//! `html.tabs-auto`): the column tucks into an [`STRIP`]-wide strip at the
//! window's left edge and the terminals take its room. Resting the pointer
//! on the strip for [`REVEAL_MS`] slides it out over the terminals (with the
//! column's head in rail and studio, which hold the session button, the
//! account and `+` there); leaving it slides it back after [`HIDE_MS`]. It
//! also stays out while it is needed: focus in it (the filter), ⌥'s tab
//! numbers once ⌥ has stayed down for [`NUMBERS_MS`] (an ⌥ chord such as
//! ⌥⌫ ends them sooner, so typing one leaves the column in), the host
//! popover or a menu. Rail and studio, whose top bar is the column's head,
//! keep a slim drag band at the top (`#tn-band`) for the window's traffic
//! lights while it hides. The slide is CSS (`tabs.css`), so reduced motion
//! makes it instant.
//!
//! **Hide and show** ([`toggle`]: ⌘B, the palette's and the View menu's
//! Hide/Show Sidebar): hiding turns auto-hide on and showing turns it off,
//! so a hidden column still slides out from its strip, as Arc's does.

use stencil_ui::{Event, EventKind, TimerId};

use super::{Tern, edge_panel::Hover, hosts, inbox, menus, vtabs};
use crate::settings::Layout;

/// Width of the strip an auto-hidden column leaves at the window's edge
/// (px at the frame's zoom; `--vt-strip` in `tabs.css`).
const STRIP: f32 = 8.0;
/// Width of the vertical tab column before its first layout (px at the
/// frame's zoom; `--vt-w` in `tabs.css`, which plugins may change).
const COLUMN: f32 = 236.0;
/// How long the pointer rests on the strip before the column slides out
/// (ms): crossing the edge on the way elsewhere reveals nothing.
const REVEAL_MS: f64 = 90.0;
/// How long the pointer is away before the column slides back (ms):
/// overshooting its edge for a moment keeps it out.
const HIDE_MS: f64 = 320.0;
/// How long ⌥'s tab numbers show before the column comes out with them
/// (ms): the key of an ⌥ chord (⌥⌫, ⌥←) comes well within it and hides
/// them (`keys::numbers`).
const NUMBERS_MS: f64 = 400.0;

/// The column's auto-hide state.
#[derive(Debug, Default)]
pub struct Sidebar {
	/// The pointer's edge-reveal state.
	reveal: Hover,
	/// The pending change of the reveal state and the value it sets.
	timer:  Option<(TimerId, bool)>,
	/// What the View menu's Hide/Show Sidebar item shows ([`hidden`]); the
	/// menu bar rebuilds when it changes.
	menu:   Option<bool>,
	/// ⌥'s tab numbers have shown for [`NUMBERS_MS`] ([`numbers`]).
	nums:   bool,
	/// The pending [`Self::nums`].
	wait:   Option<TimerId>,
}

/// Mounts the tab list, the filter and studio's inbox bell into `#sidebar`,
/// and follows the pointer and focus for auto-hide.
pub fn mount(app: &mut Tern) {
	let side = app.regions.sidebar;
	vtabs::mount_list(app, side);
	vtabs::mount_filter(app, side);
	inbox::foot_badge(app, side);
	let body = app.ui.body();
	app.ui
		.on(body, EventKind::PointerMove, |app: &mut Tern, ev: &mut Event| {
			pointer(app, Some(ev.x));
		});
	app.ui
		.on(body, EventKind::PointerLeave, |app: &mut Tern, _: &mut Event| {
			pointer(app, None);
		});
	for kind in [EventKind::FocusIn, EventKind::FocusOut] {
		app.ui
			.on(body, kind, |app: &mut Tern, _: &mut Event| sync(app));
	}
}

/// Whether the column auto-hides: vertical tabs with
/// [`Settings::tabs_autohide`](crate::settings::Settings) on.
fn autohide(app: &Tern) -> bool {
	vtabs::vertical(app) && app.session.settings.tabs_autohide
}

/// Whether the column is hidden ([`toggle`]); `None` without one (tabs
/// along the top: the View menu's Hide Sidebar is disabled).
pub fn hidden(app: &Tern) -> Option<bool> {
	vtabs::vertical(app).then_some(app.session.settings.tabs_autohide)
}

/// Hides the column to its strip, or shows it again, and saves it.
///
/// The setting is [`Settings::tabs_autohide`](crate::settings::Settings);
/// nothing with tabs along the top. Hiding hands the keys from the column back
/// to the focused block, as focus in it would hold it out ([`needed`]).
pub fn toggle(app: &mut Tern) {
	let Some(hidden) = hidden(app) else {
		return;
	};
	app.session.settings.tabs_autohide = !hidden;
	app.session.save_settings();
	if !hidden && focus_in(app) {
		super::stage::focus_grid(app);
	}
	sync(app);
}

/// Whether focus is in the column (or in rail's and studio's head).
fn focus_in(app: &Tern) -> bool {
	let head = matches!(super::shell::layout(app), Some(Layout::Rail | Layout::Studio))
		.then(|| super::tabbar::bar(app));
	app.ui.focused().is_some_and(|node| {
		app.ui
			.inclusive_ancestors(node)
			.any(|n| n == app.regions.sidebar || Some(n) == head)
	})
}

/// Whether the column comes out whatever the pointer does: focus is in it
/// ([`focus_in`]), or ⌥'s tab numbers have shown for [`NUMBERS_MS`].
fn needed(app: &Tern) -> bool {
	focus_in(app) || app.sidebar.nums
}

/// Whether the column, once out, stays out when the pointer leaves: it is
/// [`needed`], ⌥'s tab numbers show in it, or the host popover, a menu or
/// the New tab button's block strip (opened from it) is open.
fn held(app: &Tern) -> bool {
	needed(app)
		|| super::tabbar::numbers(app)
		|| hosts::popover_open(app)
		|| menus::is_open(app)
		|| super::addstrip::is_open(app)
}

/// Follows ⌥'s tab numbers showing or going ([`super::tabbar::show_numbers`]):
/// an auto-hidden column comes out for them once they have shown for
/// [`NUMBERS_MS`], and goes back in with them.
pub fn numbers(app: &mut Tern) {
	if let Some(timer) = app.sidebar.wait.take() {
		app.ui.cancel_timer(timer);
	}
	app.sidebar.nums = false;
	if autohide(app) && super::tabbar::numbers(app) {
		let timer = app.ui.after(NUMBERS_MS, |app: &mut Tern| {
			app.sidebar.wait = None;
			app.sidebar.nums = true;
			sync(app);
		});
		app.sidebar.wait = Some(timer);
	}
	sync(app);
}

/// Follows the pointer at viewport `x` (`None`: it left the window): resting
/// on the strip reveals the column, leaving its room hides it.
fn pointer(app: &mut Tern, x: Option<f32>) {
	if !autohide(app) {
		return;
	}
	let showing = out(app);
	let zoom = super::zoom::factor(app);
	let room = column_right(app).unwrap_or(COLUMN * zoom);
	app.sidebar.reveal.pointer(x, showing, STRIP * zoom, room);
	settle(app);
}

/// The right edge of `#sidebar`'s laid-out box in viewport px, ignoring the
/// slide transform so a column still sliding out keeps its full room
/// (`None` before its first layout).
fn column_right(app: &Tern) -> Option<f32> {
	let side = app.regions.sidebar;
	let w = app.ui.rect_now(side).w;
	if w <= 0.0 {
		return None;
	}
	Some(app.ui.offset_in(side, app.ui.body())[0] + w)
}

/// Schedules the change of the reveal state the pointer and the holds ask
/// for, if any, and cancels one they no longer ask for.
fn settle(app: &mut Tern) {
	let s = &app.sidebar;
	let want = s.reveal.wanted(held(app));
	if want == s.reveal.peek {
		if let Some((timer, _)) = app.sidebar.timer.take() {
			app.ui.cancel_timer(timer);
		}
		return;
	}
	if app.sidebar.timer.is_some_and(|(_, to)| to == want) {
		return;
	}
	if let Some((timer, _)) = app.sidebar.timer.take() {
		app.ui.cancel_timer(timer);
	}
	let ms = if want { REVEAL_MS } else { HIDE_MS };
	let timer = app.ui.after(ms, move |app: &mut Tern| {
		app.sidebar.timer = None;
		app.sidebar.reveal.peek = want;
		sync(app);
	});
	app.sidebar.timer = Some((timer, want));
}

/// Applies auto-hide: `html.tabs-auto` while the column auto-hides, and
/// `html.tn-vt-out` while it is out (the pointer brought it, or it is
/// needed); rebuilds the menu bar when its Sidebar item changes.
pub fn sync(app: &mut Tern) {
	let menu = hidden(app);
	if app.sidebar.menu != menu {
		app.sidebar.menu = menu;
		app.bar.set_bar(super::window::menu_bar(app));
	}
	let auto = autohide(app);
	if !auto {
		app.sidebar.reveal.reset();
		if let Some((timer, _)) = app.sidebar.timer.take() {
			app.ui.cancel_timer(timer);
		}
	} else if app.sidebar.reveal.peek {
		settle(app);
	}
	let out = out(app);
	let html = app.ui.root();
	app.ui.toggle_class(html, "tabs-auto", auto);
	app.ui.toggle_class(html, "tn-vt-out", out);
	// Out, the column floats over the stage, where a web page (drawn above
	// the document) would hide it: it cuts through pages while it auto-hides
	// (sliding either way), and so does the head out with it in rail and
	// studio (transparent while in, so cutting nothing then).
	let side = app.regions.sidebar;
	app.ui.set_native_hole(side, auto);
	let head = matches!(super::shell::layout(app), Some(Layout::Rail | Layout::Studio));
	let bar = super::tabbar::bar(app);
	app.ui.set_native_hole(bar, auto && head && out);
}

/// Whether the auto-hidden column is out (automation state; `false` while
/// it does not auto-hide).
pub fn out(app: &Tern) -> bool {
	autohide(app) && (app.sidebar.reveal.peek || needed(app))
}
