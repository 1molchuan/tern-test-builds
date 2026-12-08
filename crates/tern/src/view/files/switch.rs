//! The Files pane's view switcher: the header's title.
//!
//! In a git checkout the title (folder glyph, root name, host chip and a
//! chevron) is the door to the pane's views (Files, Changes, Branches &
//! tags): a click on it, or ↓ while it has focus, drops them down out of it
//! as one body with it (`.ft-views.open`, files.css), the view shown
//! marked. A choice shows that view and folds the column, as do Esc,
//! another click on the title and input elsewhere. ↑ ↓ Home End move
//! through the views (kit roving focus). Outside a checkout the title is a
//! label (`disabled`).

use stencil_ui::{Event, EventKind, Key};

use super::{FilesTab, Tern, show_tab};

/// Wires the title and the views' column (the pane's mount).
pub fn attach(app: &mut Tern) {
	let (title, views) = (app.tree.title, app.tree.tabs);
	let ui = &mut app.ui;
	ui.set_attr(views, "inert", true);
	ui.set_attr(views, "aria-orientation", "vertical");
	for node in [title, views] {
		ui.on(node, EventKind::KeyDown, key);
	}
}

/// Offers the views from the title while the pane follows a git checkout
/// (`on`), else folds them and leaves the title a label.
pub fn offer(app: &mut Tern, on: bool) {
	if !on {
		fold(app);
	}
	let expanded = is_open(app);
	let (title, views) = (app.tree.title, app.tree.tabs);
	let ui = &mut app.ui;
	ui.toggle_class(views, "on", on);
	if on {
		ui.remove_attr(title, "disabled");
		ui.set_attr(title, "aria-haspopup", "true");
		ui.set_attr(title, "aria-expanded", if expanded { "true" } else { "false" });
	} else {
		ui.set_attr(title, "disabled", true);
		ui.remove_attr(title, "aria-haspopup");
		ui.remove_attr(title, "aria-expanded");
	}
}

/// Whether the pane has views to switch between: it follows a git checkout.
fn offered(app: &Tern) -> bool {
	app.ui.has_class(app.tree.tabs, "on")
}

/// Whether the views are down.
fn is_open(app: &Tern) -> bool {
	app.ui.has_class(app.tree.tabs, "open")
}

/// Chooses view `tab`: the column folds and the pane shows it.
pub fn choose(app: &mut Tern, tab: FilesTab) {
	fold(app);
	show_tab(app, tab);
}

/// The title's click: drops the views, or folds them when they're down.
pub fn toggle(app: &mut Tern) {
	if is_open(app) { fold(app) } else { open(app) }
}

/// Drops the views out of the title. Input outside both folds them.
fn open(app: &mut Tern) {
	if is_open(app) || !offered(app) {
		return;
	}
	let (title, views) = (app.tree.title, app.tree.tabs);
	let ui = &mut app.ui;
	ui.add_class(title, "open");
	ui.add_class(views, "open");
	ui.remove_attr(views, "inert");
	ui.set_attr(title, "aria-expanded", "true");
	ui.light_dismiss(views, Some(title), fold);
}

/// Folds the views back into the title, handing focus back to it if it
/// was in them.
pub fn fold(app: &mut Tern) {
	if !is_open(app) {
		return;
	}
	let (title, views) = (app.tree.title, app.tree.tabs);
	let ui = &mut app.ui;
	let had_focus = ui
		.focused()
		.is_some_and(|f| ui.inclusive_ancestors(f).any(|n| n == views));
	ui.remove_class(title, "open");
	ui.remove_class(views, "open");
	ui.set_attr(views, "inert", true);
	ui.set_attr(title, "aria-expanded", "false");
	if had_focus {
		ui.focus(title);
	}
}

/// Keys on the title and the views: ↓ on the title drops them, focus on
/// the view shown; Esc folds them.
fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Down) if ev.target == app.tree.title => {
			if !offered(app) {
				return;
			}
			ev.prevent();
			open(app);
			let shown = app
				.tree
				.tab_buttons
				.into_iter()
				.find(|&b| app.ui.has_class(b, "on"));
			if let Some(view) = shown {
				app.ui.focus(view);
			}
		},
		Some(Key::Escape) if is_open(app) => {
			ev.prevent();
			ev.stop();
			fold(app);
		},
		_ => {},
	}
}
