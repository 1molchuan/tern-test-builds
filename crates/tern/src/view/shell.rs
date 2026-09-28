//! The static skeleton: the kit's inverted-L shell (ambient glow, topbar,
//! sidebar, rail, panel) and the layout classes the session drives.

use stencil_ui::ui;

use super::{Regions, Tern};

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
	super::find::mount(app);
	super::palette::mount(app);
	super::keys::install(app);
}

/// Makes the page and panel translucent over the window's vibrancy (the
/// baked profile's `background-opacity` and blur; windows only).
pub fn set_glass(app: &mut Tern) {
	let html = app.ui.root();
	app.ui.add_class(html, "glass");
}

/// Toggles the collapsed-sidebar layout.
pub fn sync(app: &mut Tern) {
	let collapsed = app.session.settings.sidebar_collapsed;
	let html = app.ui.root();
	app.ui.toggle_class(html, "side-collapsed", collapsed);
}
