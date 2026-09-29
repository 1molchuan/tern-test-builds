//! The static skeleton: the kit's inverted-L shell (ambient glow, topbar,
//! sidebar, rail, panel), the tab bar and status line of the other layouts,
//! and the layout classes the session drives.

use stencil_ui::ui;

use super::{Regions, Tern};
use crate::settings::Layout;

/// Mounts the skeleton into `<body>` in page order, then every view.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	ui!(ui, body => <div id="ambient"/>);
	let topbar = ui!(ui, body => <header id="topbar"/>).root;
	let sidebar = ui!(ui, body => <aside id="sidebar" aria-label="Tabs and panes"/>).root;
	let rail = ui!(ui, body => <nav id="rail" aria-label="Tabs"/>).root;
	let panel = ui!(ui, body => <main id="panel"/>).root;
	app.regions = Regions { topbar, sidebar, rail, panel };
	super::topbar::mount(app);
	super::sidebar::mount(app);
	super::stage::mount(app);
	super::tabbar::mount(app);
	super::find::mount(app);
	super::palette::mount(app);
	super::keys::install(app);
}

/// Sets the layout classes on `<html>`: `lay-<name>`, `bare` for every
/// layout without the classic shell, and the collapsed sidebar.
pub fn sync(app: &mut Tern) {
	let settings = &app.session.settings;
	let (layout, collapsed) = (settings.layout, settings.sidebar_collapsed);
	let html = app.ui.root();
	for each in Layout::ALL {
		app.ui.toggle_class(html, class(each), each == layout);
	}
	app.ui.toggle_class(html, "bare", layout != Layout::Classic);
	app.ui
		.toggle_class(html, "side-collapsed", collapsed && layout == Layout::Classic);
}

/// The `<html>` class of `layout`.
const fn class(layout: Layout) -> &'static str {
	match layout {
		Layout::Classic => "lay-classic",
		Layout::Edge => "lay-edge",
		Layout::Strip => "lay-strip",
		Layout::Rail => "lay-rail",
		Layout::Float => "lay-float",
		Layout::Tiles => "lay-tiles",
		Layout::Studio => "lay-studio",
	}
}
