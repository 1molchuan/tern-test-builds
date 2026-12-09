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
//! numbers, which show once ⌥ alone has stayed down a moment
//! (`tabbar::hold_numbers`; an ⌥ chord such as ⌥⌫ ends that sooner, so
//! typing one leaves the column in), the host popover or a menu. Rail and
//! studio, whose top bar is the column's head,
//! keep a slim drag band at the top (`#tn-band`) for the window's traffic
//! lights while it hides. The slide is CSS (`tabs.css`).
//!
//! **Hide and show** ([`toggle`]: ⌘B, the palette's and the View menu's
//! Hide/Show Sidebar): hiding turns auto-hide on and showing turns it off,
//! so a hidden column still slides out from its strip, as Arc's does.

use stencil_ui::{Event, EventKind, NodeId, PointerButton, TimerId, css::Length, ui};

use super::{Tern, edge_panel::Hover, hosts, inbox, menus, vtabs};
use crate::settings::{DEFAULT_TABS_WIDTH, Layout, MAX_TABS_WIDTH, MIN_TABS_WIDTH};

/// Width of the strip an auto-hidden column leaves at the window's edge
/// (px at the frame's zoom; `--vt-strip` in `tabs.css`).
const STRIP: f32 = 8.0;
/// Width of the vertical tab column before its first layout (px at the
/// frame's zoom; `--vt-w` in `tabs.css`, which plugins may change).
const COLUMN: f32 = DEFAULT_TABS_WIDTH as f32;
/// Width of Rail's horizontal tab column before its first layout (px at the
/// frame's zoom; `--rail-w` in `layouts.css`).
const RAIL_COLUMN: f32 = 212.0;
/// How long the pointer rests on the strip before the column slides out
/// (ms): crossing the edge on the way elsewhere reveals nothing.
const REVEAL_MS: f64 = 90.0;
/// How long the pointer is away before the column slides back (ms):
/// overshooting its edge for a moment keeps it out.
const HIDE_MS: f64 = 320.0;

/// A drag of the side tab column's right edge.
#[derive(Clone, Copy, Debug)]
struct Grip {
	/// Viewport `x` where the drag started.
	x0:       f32,
	/// Column width (CSS px at the frame's zoom) when the drag started.
	w0:       f32,
	/// [`crate::settings::Settings::tabs_width`] before the drag (restored
	/// when collapsed or canceled).
	prev:     Option<u16>,
	/// Whether dragging past half [`MIN_TABS_WIDTH`] hides the column
	/// (vertical tabs while docked).
	collapse: bool,
}

/// The column's auto-hide and resize state.
#[derive(Debug, Default)]
pub struct Sidebar {
	/// The pointer's edge-reveal state.
	reveal:  Hover,
	/// The pending change of the reveal state and the value it sets.
	timer:   Option<(TimerId, bool)>,
	/// What the View menu's Hide/Show Sidebar item shows ([`hidden`]); the
	/// menu bar rebuilds when it changes.
	menu:    Option<bool>,
	/// Active drag of the side tab column's resize grip.
	grip:    Option<Grip>,
	/// Last `--vt-w` / `--rail-w` applied inline to `<html>` (`None`: cleared).
	applied: Option<u16>,
}

/// Mounts the tab list, the filter and studio's inbox bell into `#sidebar`,
/// and follows the pointer and focus for auto-hide.
pub fn mount(app: &mut Tern) {
	let side = app.regions.sidebar;
	vtabs::mount_list(app, side);
	vtabs::mount_filter(app, side);
	inbox::foot_badge(app, side);
	mount_grip(&mut app.ui, side, "tn-vt-grip", true);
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
	app.ui
		.observe_size(body, |app: &mut Tern, _, _| sync_width(app));
}

/// Mounts the resize grip for Rail's horizontal left column (`#tabbar`).
pub fn mount_rail_grip(ui: &mut stencil_ui::Ui<Tern>, bar: NodeId) {
	mount_grip(ui, bar, "tn-rail-grip", false);
}

/// Mounts one resize grip into `parent`.
fn mount_grip(ui: &mut stencil_ui::Ui<Tern>, parent: NodeId, class: &'static str, vertical: bool) {
	let description =
		stencil_i18n::tr!("files_carly.files_mod.drag_to_resize_double_click_for_the_default_width");
	let grip = ui!(ui, parent =>
		<div class={class} role="separator" aria-orientation="vertical" aria-description={description}/>
	)
	.root;
	ui.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		grip_down(app, ev, vertical);
	});
	ui.on(grip, EventKind::PointerMove, grip_move);
	ui.on(grip, EventKind::PointerUp, grip_up);
	ui.on(grip, EventKind::LostPointerCapture, grip_up);
	ui.on(grip, EventKind::PointerCancel, grip_cancel);
	ui.on(grip, EventKind::DblClick, grip_dblclick);
}

/// `width` (CSS px at the frame's zoom) within [`MIN_TABS_WIDTH`]…min(
/// [`MAX_TABS_WIDTH`], 45% of the window).
fn clamp_width(app: &Tern, width: u16) -> u16 {
	let vw = app.ui.viewport.w;
	let cap = if vw > 0.0 {
		let zoom = super::zoom::factor(app).max(f32::EPSILON);
		((vw * 0.45) / zoom).floor().max(f32::from(MIN_TABS_WIDTH)) as u16
	} else {
		MAX_TABS_WIDTH
	};
	width.clamp(MIN_TABS_WIDTH, MAX_TABS_WIDTH.min(cap))
}

/// Applies the saved side tab width to `<html>`'s `--vt-w` and `--rail-w`.
///
/// Active only while [`crate::settings::Settings::tabs_resizable`] is on,
/// clamped to the window (`None` or off clears both so CSS defaults and
/// plugin overrides take effect).
pub fn sync_width(app: &mut Tern) {
	let want = if app.session.settings.tabs_resizable {
		app.session.settings.tabs_width.map(|w| clamp_width(app, w))
	} else {
		None
	};
	if app.sidebar.applied == want {
		return;
	}
	app.sidebar.applied = want;
	let html = app.ui.root();
	let mut style = app.ui.style(html);
	match want {
		Some(px) => {
			let px = f32::from(px);
			style
				.var("--vt-w", Length::Px(px))
				.var("--rail-w", Length::Px(px));
		},
		None => {
			style.clear_var("--vt-w").clear_var("--rail-w");
		},
	}
}

/// Keeps a new side tab column width (`None` resets to the layout default).
pub fn set_width(app: &mut Tern, width: Option<u16>) {
	let width = width.map(|w| clamp_width(app, w));
	if app.session.settings.tabs_width != width {
		app.session.settings.tabs_width = width;
		app.session.save_settings();
	}
	sync_width(app);
	app.render();
}

/// Starts dragging the side tab column's edge.
fn grip_down(app: &mut Tern, ev: &mut Event, vertical: bool) {
	if !app.session.settings.tabs_resizable || ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let zoom = super::zoom::factor(app).max(f32::EPSILON);
	let fallback = if vertical { COLUMN } else { RAIL_COLUMN };
	let host = if vertical {
		app.regions.sidebar
	} else {
		super::tabbar::bar(app)
	};
	let rect_w = app.ui.rect_now(host).w;
	let w0 = if rect_w > 0.0 {
		rect_w / zoom
	} else {
		app.session.settings.tabs_width.map_or(fallback, f32::from)
	};
	app.sidebar.grip = Some(Grip {
		x0: ev.x,
		w0,
		prev: app.session.settings.tabs_width,
		collapse: vertical && !autohide(app),
	});
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
}

/// Follows the pointer with the side tab column's edge.
fn grip_move(app: &mut Tern, ev: &mut Event) {
	let Some(grip) = app.sidebar.grip else {
		return;
	};
	let zoom = super::zoom::factor(app).max(f32::EPSILON);
	let raw = grip.w0 + (ev.x - grip.x0) / zoom;
	// Past half the minimum the edge lets go (Finder, VS Code): the column
	// dims at its minimum and hides on release; dragging back keeps it.
	let collapsing = grip.collapse && raw < f32::from(MIN_TABS_WIDTH) / 2.0;
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-vt-collapsing", collapsing);
	let width = clamp_width(app, raw.round().max(0.0) as u16);
	app.session.settings.tabs_width = Some(width);
	sync_width(app);
}

/// Ends the drag and persists the width (or hides the column when collapsed).
fn grip_up(app: &mut Tern, ev: &mut Event) {
	let Some(grip) = app.sidebar.grip.take() else {
		return;
	};
	app.ui.remove_class(ev.current, "dragging");
	let html = app.ui.root();
	let collapsing = app.ui.has_class(html, "tn-vt-collapsing");
	app.ui.remove_class(html, "tn-vt-collapsing");
	if collapsing {
		// Reopening brings back the width the drag started from.
		app.session.settings.tabs_width = grip.prev;
		sync_width(app);
		toggle(app);
		return;
	}
	if app.session.settings.tabs_width == grip.prev {
		sync(app);
	} else {
		app.session.save_settings();
		app.render();
	}
}

/// Cancels an interrupted drag and restores the width it started from.
fn grip_cancel(app: &mut Tern, ev: &mut Event) {
	let Some(grip) = app.sidebar.grip.take() else {
		return;
	};
	app.ui.remove_class(ev.current, "dragging");
	let html = app.ui.root();
	app.ui.remove_class(html, "tn-vt-collapsing");
	app.session.settings.tabs_width = grip.prev;
	sync_width(app);
	sync(app);
}

/// Resets the side tab column to its default width.
fn grip_dblclick(app: &mut Tern, ev: &mut Event) {
	if !app.session.settings.tabs_resizable {
		return;
	}
	ev.stop();
	set_width(app, None);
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
/// ([`focus_in`]), or ⌥'s tab numbers show.
fn needed(app: &Tern) -> bool {
	focus_in(app) || super::tabbar::numbers(app)
}

/// Whether the column, once out, stays out when the pointer leaves: it is
/// [`needed`], or the host popover, a menu or the New tab button's block
/// strip (opened from it) is open.
fn held(app: &Tern) -> bool {
	needed(app)
		|| app.sidebar.grip.is_some()
		|| hosts::popover_open(app)
		|| menus::is_open(app)
		|| super::addstrip::is_open(app)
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
	sync_width(app);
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
	let resizable = app.session.settings.tabs_resizable;
	let out = out(app);
	let html = app.ui.root();
	if !resizable && app.sidebar.grip.take().is_some() {
		app.ui.remove_class(html, "tn-vt-collapsing");
	}
	app.ui.toggle_class(html, "tabs-resize", resizable);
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

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use stencil_ui::{InputEvent, Modifiers, Pointer, PointerButton, Ui};

	use super::*;
	use crate::{
		session::Session,
		settings::{Layout, Settings, TabOrientation},
	};

	fn app(layout: Layout, tabs: TabOrientation) -> Tern {
		let settings = Settings { layout, tabs, tabs_resizable: true, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(100.0);
		app
	}

	fn grip(app: &Tern, selector: &str) -> NodeId {
		app.ui
			.query_all(selector)
			.expect("parses")
			.into_iter()
			.next()
			.expect("grip")
	}

	fn drag(app: &mut Tern, x0: f32, y: f32, x1: f32) {
		let button = PointerButton::Primary;
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		Ui::handle_input(app, InputEvent::PointerDown { x: x0, y, button, clicks: 1, pointer, mods });
		Ui::handle_input(app, InputEvent::PointerMove { x: x1, y, pointer, mods });
		Ui::handle_input(app, InputEvent::PointerUp { x: x1, y, button, pointer, mods });
		app.ui.update(200.0);
	}

	fn dblclick(app: &mut Tern, x: f32, y: f32) {
		let button = PointerButton::Primary;
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		Ui::handle_input(app, InputEvent::PointerDown { x, y, button, clicks: 2, pointer, mods });
		Ui::handle_input(app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.ui.update(300.0);
	}

	#[test]
	fn resizable_defaults_off_and_toggling_off_restores_default_without_losing_saved_width() {
		let settings =
			Settings { layout: Layout::Studio, tabs: TabOrientation::Vertical, ..Settings::default() };
		assert!(!settings.tabs_resizable, "off by default");
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(100.0);

		let grip = grip(&app, ".tn-vt-grip");
		assert_eq!(app.ui.rect(grip).w, 0.0, "grip hidden while setting is off");
		drag(&mut app, COLUMN, 300.0, COLUMN + 100.0);
		assert_eq!(app.session.settings.tabs_width, None);
		assert!((app.ui.rect(app.regions.sidebar).w - COLUMN).abs() < 1.0);

		// Turning it on shows the grip and allows resizing.
		app.session.settings.tabs_resizable = true;
		app.render();
		app.ui.update(200.0);
		let r = app.ui.rect(grip);
		assert!(r.w > 0.0, "grip shown once enabled");
		drag(&mut app, r.center().x, r.center().y, r.center().x + 84.0);
		assert_eq!(app.session.settings.tabs_width, Some(320));
		assert!((app.ui.rect(app.regions.sidebar).w - 320.0).abs() < 1.0);

		// Turning it back off hides the grip and returns to the default width,
		// keeping the saved width for if the user turns it on again.
		app.session.settings.tabs_resizable = false;
		app.render();
		app.ui.update(300.0);
		assert_eq!(app.ui.rect(grip).w, 0.0);
		assert_eq!(app.session.settings.tabs_width, Some(320));
		assert!((app.ui.rect(app.regions.sidebar).w - COLUMN).abs() < 1.0);

		app.session.settings.tabs_resizable = true;
		app.render();
		app.ui.update(400.0);
		assert!((app.ui.rect(app.regions.sidebar).w - 320.0).abs() < 1.0);
	}

	#[test]
	fn dragging_the_vertical_grip_resizes_and_double_click_resets() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		let grip = grip(&app, ".tn-vt-grip");
		let r = app.ui.rect(grip);
		assert!((app.ui.rect(app.regions.sidebar).w - COLUMN).abs() < 1.0);

		drag(&mut app, r.center().x, r.center().y, r.center().x + 84.0);
		assert_eq!(app.session.settings.tabs_width, Some(320));
		assert!((app.ui.rect(app.regions.sidebar).w - 320.0).abs() < 1.0);

		let r = app.ui.rect(grip);
		dblclick(&mut app, r.center().x, r.center().y);
		assert_eq!(app.session.settings.tabs_width, None);
		assert!((app.ui.rect(app.regions.sidebar).w - COLUMN).abs() < 1.0);
	}

	#[test]
	fn width_clamps_to_bounds_and_window_without_losing_saved_preference() {
		let mut app = app(Layout::Tiles, TabOrientation::Vertical);
		use stencil_window::Doc;

		set_width(&mut app, Some(900));
		app.ui.update(200.0);
		assert_eq!(app.session.settings.tabs_width, Some(MAX_TABS_WIDTH));
		assert!((app.ui.rect(app.regions.sidebar).w - f32::from(MAX_TABS_WIDTH)).abs() < 1.0);

		// Narrowing the window clamps the drawn column without overwriting the
		// saved setting.
		app.ui.set_viewport(700.0, 800.0, 1.0);
		app.tick(300.0);
		app.ui.update(300.0);
		assert_eq!(app.session.settings.tabs_width, Some(MAX_TABS_WIDTH));
		assert!((app.ui.rect(app.regions.sidebar).w - 315.0).abs() < 1.0);

		// Widening restores the saved width.
		app.ui.set_viewport(1400.0, 800.0, 1.0);
		app.tick(400.0);
		app.ui.update(400.0);
		assert!((app.ui.rect(app.regions.sidebar).w - f32::from(MAX_TABS_WIDTH)).abs() < 1.0);
	}

	#[test]
	fn dragging_tracks_pointer_under_ui_zoom() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		app.session.settings.ui_font_size = Some(crate::settings::DEFAULT_FONT * 3 / 2);
		app.render();
		app.ui.update(150.0);
		let zoom = crate::view::zoom::factor(&app);
		let grip = grip(&app, ".tn-vt-grip");
		let start_w = app.ui.rect(app.regions.sidebar).w;
		let r = app.ui.rect(grip);

		drag(&mut app, r.center().x, r.center().y, r.center().x + 90.0);
		let end_w = app.ui.rect(app.regions.sidebar).w;
		assert!(
			(end_w - (start_w + 90.0)).abs() < 2.0,
			"rendered edge followed pointer 1:1 under zoom {zoom}: {start_w} -> {end_w}"
		);
	}

	#[test]
	fn dragging_past_half_minimum_collapses_and_restores_previous_width() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		set_width(&mut app, Some(300));
		app.ui.update(200.0);
		let grip = grip(&app, ".tn-vt-grip");
		let r = app.ui.rect(grip);

		drag(&mut app, r.center().x, r.center().y, 40.0);
		assert!(app.session.settings.tabs_autohide, "collapsed to auto-hide");
		assert_eq!(app.session.settings.tabs_width, Some(300), "previous width kept for reopen");
	}

	#[test]
	fn dragging_the_rail_horizontal_grip_resizes_and_double_click_resets() {
		let mut app = app(Layout::Rail, TabOrientation::Horizontal);
		let grip = grip(&app, ".tn-rail-grip");
		let bar = crate::view::tabbar::bar(&app);
		assert!((app.ui.rect(bar).w - RAIL_COLUMN).abs() < 1.0);

		let r = app.ui.rect(grip);
		drag(&mut app, r.center().x, r.center().y, r.center().x + 68.0);
		assert_eq!(app.session.settings.tabs_width, Some(280));
		assert!((app.ui.rect(bar).w - 280.0).abs() < 1.0);

		let r = app.ui.rect(grip);
		dblclick(&mut app, r.center().x, r.center().y);
		assert_eq!(app.session.settings.tabs_width, None);
		assert!((app.ui.rect(bar).w - RAIL_COLUMN).abs() < 1.0);
	}

	#[test]
	fn autohide_drawer_stays_open_while_dragging_its_grip() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		app.session.settings.tabs_autohide = true;
		app.sidebar.reveal.peek = true;
		app.render();
		app.ui.update(200.0);
		assert!(out(&app));

		let grip = grip(&app, ".tn-vt-grip");
		let r = app.ui.rect(grip);
		let button = PointerButton::Primary;
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		Ui::handle_input(&mut app, InputEvent::PointerDown {
			x: r.center().x,
			y: r.center().y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		Ui::handle_input(&mut app, InputEvent::PointerMove {
			x: r.center().x + 120.0,
			y: r.center().y,
			pointer,
			mods,
		});
		app.ui.update(800.0);
		assert!(out(&app), "drawer stayed out during drag");
		Ui::handle_input(&mut app, InputEvent::PointerUp {
			x: r.center().x + 120.0,
			y: r.center().y,
			button,
			pointer,
			mods,
		});
		app.ui.update(900.0);
		assert_eq!(app.session.settings.tabs_width, Some(356));
	}
}
