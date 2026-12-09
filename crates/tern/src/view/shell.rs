//! The static skeleton and the layout, pane-header and touch-client classes
//! the session drives.
//!
//! The skeleton is the ambient glow, the vertical tab column's `#sidebar`, the
//! panel, the drag band an auto-hidden column leaves in rail and studio, the
//! tab bar and the widget bar, and the phone shell's top bar and drawer; the
//! tab column, the tab strip and the widget bar each paint into a retained
//! fragment, nested in the window's own (`<body>`).

use stencil_ui::{Retention, ui};

use super::{Regions, Tern};
use crate::settings::{Layout, PaneHeaders};

/// Mounts the skeleton into `<body>` in page order, then every view, after
/// the keymap, whose keys they show.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	// The window paints into a retained fragment, as a browser's root layer
	// does: the panes, the tab strip and the tab column are fragments drawn in
	// it at a plain translation, which record alone when something in them
	// changes while the window's recording is kept, so a frame no longer
	// paints the whole window again.
	ui.set_retention(body, Retention::FRAGMENT);
	ui!(ui, body => <div id="ambient"/>);
	let sidebar =
		ui!(ui, body => <aside id="sidebar" aria-label={stencil_i18n::tr!("core.shell.tabs")}/>).root;
	// The tab column paints into a retained fragment (see `tabbar::mount`).
	ui.set_retention(sidebar, Retention::FRAGMENT);
	let panel = ui!(ui, body => <main id="panel"/>).root;
	// Rail's and studio's top bar is the tab column's head: while an
	// auto-hidden column is in, this keeps the traffic lights' place and a
	// window drag region (`tabs.css`).
	ui!(ui, body => <div id="tn-band" aria-hidden="true"/>);
	app.regions = Regions { sidebar, panel };
	super::keys::install(app);
	super::sidebar::mount(app);
	super::stage::mount(app);
	super::tabbar::mount(app);
	super::widgets::mount(app);
	super::phone::mount(app);
	super::find::mount(app);
	super::palette::mount(app);
}

/// The layout framing the terminals ([`chrome`]), none while the phone
/// shell stands in for it ([`super::phone`]).
pub fn layout(app: &Tern) -> Option<Layout> {
	(!app.is_embed() && !super::phone::on(app)).then_some(chrome(app))
}

/// The layout window `app`'s chrome follows: the setting's, but the quick
/// terminal's is always float, its tabs in a pill ([`super::quick`]).
pub const fn chrome(app: &Tern) -> Layout {
	if app.is_quick() {
		Layout::Float
	} else {
		app.session.settings.layout
	}
}

/// Syncs the `<html>` classes with the layout, pane headers and omp's
/// context line.
///
/// Sets the layout class (`lay-<name>`, none under the phone shell), when
/// panes wear their headers (`tn-heads-<never|split|always>`) and `tn-touch`
/// on the touch-first client ([`super::phone::client`]), where what hover
/// reveals elsewhere shows outright. `tn-no-context` hides omp's composer
/// context line (Settings › Context line off, `stage.css`).
pub fn sync(app: &mut Tern) {
	let layout = layout(app);
	let heads = app.session.settings.pane_headers;
	let touch = super::phone::client(app);
	let embed = app.is_embed();
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-touch", touch);
	app.ui.toggle_class(html, "tn-embed", embed);
	app.ui
		.toggle_class(html, "tn-no-context", !app.session.settings.context_bar);
	for each in Layout::ALL {
		app.ui.toggle_class(html, class(each), Some(each) == layout);
	}
	super::tabbar::retain(app, layout);
	super::dock::sync_queries(app);
	for each in PaneHeaders::ALL {
		app.ui.toggle_class(html, each.class(), each == heads);
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	super::quick::sync_classes(app);
}

/// The `<html>` class of `layout`.
const fn class(layout: Layout) -> &'static str {
	match layout {
		Layout::Rail => "lay-rail",
		Layout::Float => "lay-float",
		Layout::Tiles => "lay-tiles",
		Layout::Studio => "lay-studio",
		Layout::Dock => "lay-dock",
	}
}
