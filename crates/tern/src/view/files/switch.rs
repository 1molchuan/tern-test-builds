//! The Files pane's view switcher: the header's Hide button.
//!
//! A click on it hides the pane. In a git checkout it is also the door to
//! the pane's views (Files, Changes, Branches & tags): resting the pointer
//! on it ([`HOVER_MS`]), its secondary press, or ↓ while it has focus drops
//! them down out of it as one body with it (`.ft-views.open`, files.css),
//! the view shown marked. A choice shows that view and folds the column, as
//! do Esc, input elsewhere and (when hovering opened it) the pointer leaving
//! both. ↑ ↓ Home End move through the views (kit roving focus).

use stencil_ui::{Event, EventKind, Key, PointerButton, TimerId};

use super::{FilesTab, Tern, show_tab, toggle_title};

/// How long the pointer rests on the button before the views drop (ms).
const HOVER_MS: f64 = 400.0;

/// How long hover-dropped views stay after the pointer left the button and
/// them, so it can cross between them (ms).
const LEAVE_MS: f64 = 250.0;

/// The switcher's state.
#[derive(Default)]
pub struct Switch {
	/// The pending hover timer.
	timer:   Option<TimerId>,
	/// The views are down.
	open:    bool,
	/// Resting the pointer on the button dropped them: they fold once the
	/// pointer leaves both.
	hovered: bool,
	/// The pointer is over the button or the views.
	over:    bool,
}

/// Wires the Hide button and the views' column (the pane's mount).
pub fn attach(app: &mut Tern) {
	let (button, views) = (app.tree.hide, app.tree.tabs);
	let ui = &mut app.ui;
	ui.set_attr(views, "inert", true);
	ui.set_attr(views, "aria-orientation", "vertical");
	ui.on(button, EventKind::PointerDown, |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary) {
			ev.stop();
			open(app, false);
		}
	});
	for node in [button, views] {
		ui.on(node, EventKind::KeyDown, key);
		ui.on(node, EventKind::PointerEnter, enter);
		ui.on(node, EventKind::PointerLeave, |app: &mut Tern, _| {
			app.tree.switch.over = false;
			stop_timer(app);
			leave(app);
		});
	}
}

/// Whether the pane has views to switch between: it follows a git checkout.
fn offered(app: &Tern) -> bool {
	app.ui.has_class(app.tree.tabs, "on")
}

/// Chooses view `tab`: the column folds and the pane shows it.
pub fn choose(app: &mut Tern, tab: FilesTab) {
	fold(app);
	show_tab(app, tab);
}

/// The pointer came over the button or the views: resting on the button
/// drops them after [`HOVER_MS`].
fn enter(app: &mut Tern, _: &mut Event) {
	app.tree.switch.over = true;
	let switch = &app.tree.switch;
	if switch.timer.is_some() || switch.open || !offered(app) {
		return;
	}
	let timer = app.ui.after(HOVER_MS, |app: &mut Tern| {
		app.tree.switch.timer = None;
		if app.tree.switch.over && !app.tree.switch.open {
			open(app, true);
		}
	});
	app.tree.switch.timer = Some(timer);
}

/// The pointer left the button or the views: hover-dropped views fold once
/// the pointer is over neither.
fn leave(app: &mut Tern) {
	if !app.tree.switch.hovered || !app.tree.switch.open {
		return;
	}
	app.ui.after(LEAVE_MS, |app: &mut Tern| {
		let switch = &app.tree.switch;
		if switch.open && switch.hovered && !switch.over {
			fold(app);
		}
	});
}

/// Cancels the pending hover timer.
fn stop_timer(app: &mut Tern) {
	if let Some(timer) = app.tree.switch.timer.take() {
		app.ui.cancel_timer(timer);
	}
}

/// Drops the views out of the button (`hovered`: by resting the pointer on
/// it). Input outside both folds them.
fn open(app: &mut Tern, hovered: bool) {
	stop_timer(app);
	if app.tree.switch.open || !offered(app) {
		return;
	}
	let (button, views) = (app.tree.hide, app.tree.tabs);
	app.ui.add_class(button, "open");
	app.ui.add_class(views, "open");
	app.ui.remove_attr(views, "inert");
	app.ui.set_attr(button, "aria-expanded", "true");
	// Its "Hide Files" tooltip would lie over the views: an empty title
	// silences it (no aria-label fallback either).
	app.ui.set_attr(button, "title", "");
	app.ui.light_dismiss(views, Some(button), fold);
	let switch = &mut app.tree.switch;
	switch.open = true;
	switch.hovered = hovered;
}

/// Folds the views back into the button, handing focus back to it if it was
/// in them.
pub fn fold(app: &mut Tern) {
	stop_timer(app);
	if !app.tree.switch.open {
		return;
	}
	let (button, views) = (app.tree.hide, app.tree.tabs);
	let had_focus = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|n| n == views));
	app.ui.remove_class(button, "open");
	app.ui.remove_class(views, "open");
	app.ui.set_attr(views, "inert", true);
	app.ui.set_attr(button, "aria-expanded", "false");
	app.ui.set_attr(button, "title", toggle_title(true));
	let switch = &mut app.tree.switch;
	switch.open = false;
	switch.hovered = false;
	if had_focus {
		app.ui.focus(button);
	}
}

/// Keys on the button and the views: ↓ on the button drops them, focus on
/// the view shown; Esc folds them.
fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Down) if !app.tree.switch.open && ev.target == app.tree.hide => {
			if !offered(app) {
				return;
			}
			ev.prevent();
			open(app, false);
			let shown = app
				.tree
				.tab_buttons
				.into_iter()
				.find(|&b| app.ui.has_class(b, "on"));
			if let Some(view) = shown {
				app.ui.focus(view);
			}
		},
		Some(Key::Escape) if app.tree.switch.open => {
			ev.prevent();
			ev.stop();
			fold(app);
		},
		_ => {},
	}
}
