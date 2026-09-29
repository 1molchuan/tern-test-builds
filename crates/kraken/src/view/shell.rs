//! The static skeleton (the kit's inverted-L shell) and the panel layout
//! state: which regions show, the inspector width and the terminal height,
//! both resizable by dragging their grips.

use stencil_ui::{Event, ui};

use super::{Kraken, Regions};

/// Narrowest inspector (px).
const INSPECTOR_MIN: f32 = 320.0;
/// Widest inspector as a fraction of the panel.
const INSPECTOR_MAX: f32 = 0.6;
/// Shortest terminal drawer (px).
const DRAWER_MIN: f32 = 120.0;
/// Tallest terminal drawer as a fraction of the panel.
const DRAWER_MAX: f32 = 0.8;

/// A grip drag in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grip {
	/// The inspector's left edge: pointer x and width at press.
	Inspector(f32, f32),
	/// The drawer's top edge: pointer y and height at press.
	Drawer(f32, f32),
}

/// Mounts the skeleton into `<body>` in page order, then every view.
pub fn mount(app: &mut Kraken) {
	let ui = &mut app.ui;
	let body = ui.body();
	ui!(ui, body => <div id="ambient"/>);
	let top = ui!(ui, body => <header id="topbar"/>).root;
	super::dock::mount(app);
	let ui = &mut app.ui;
	let side = ui!(ui, body => <aside id="sidebar"/>).root;
	let r = ui!(ui, body =>
		<main id="panel">
			<div class="k-main">
				<section ref=center class="k-center">
					<div ref=graph class="k-graph"/>
					<div ref=surface class="k-surface"/>
					<div ref=web class="k-web"/>
					<div ref=drawer class="k-drawer">
						<div class="k-grip k-grip-y" title="Drag to resize"
							on:pointerdown={|app: &mut Kraken, ev| {
								let h = app.session.settings.terminal_height;
								start(app, ev, Grip::Drawer(ev.y, h));
							}}
							on:pointermove={drag} on:pointerup={end}/>
					</div>
				</section>
				<div class="k-grip k-grip-x" title="Drag to resize"
					on:pointerdown={|app: &mut Kraken, ev| {
						let w = app.session.settings.inspector_width;
						start(app, ev, Grip::Inspector(ev.x, w));
					}}
					on:pointermove={drag} on:pointerup={end}/>
				<aside ref=inspector class="k-inspector"/>
			</div>
			<div ref=page class="k-page"/>
		</main>
	);
	app.regions = Regions {
		topbar:    top,
		sidebar:   side,
		panel:     r.root,
		center:    r.center,
		graph:     r.graph,
		surface:   r.surface,
		web:       r.web,
		drawer:    r.drawer,
		inspector: r.inspector,
		page:      r.page,
	};
	super::topbar::mount(app);
	super::sidebar::mount(app);
	super::graph::mount(app);
	super::inspector::mount(app);
	super::diff::mount(app);
	super::terminal::mount(app);
	super::web::mount(app);
	super::welcome::mount(app);
	super::prefs::mount(app);
	super::palette::mount(app);
	super::dialog::mount(app);
	super::notes::mount(app);
	super::keys::install(app);
	super::refdrag::install(app);
}

/// Toggles the panel's layout classes and sizes from the session.
pub fn sync(app: &mut Kraken) {
	let s = &app.session;
	let tab = s.tab();
	let repo = tab.repo.as_ref();
	let prefs = app.prefs.is_open();
	let welcome = repo.is_none() && !prefs;
	let inspector = repo.is_some_and(|r| r.sel != crate::session::repo::Selection::None);
	let surface = repo.is_some_and(|r| r.open.is_some());
	let drawer = tab.term_open;
	let web = app.web.open;
	let (width, height) = (s.settings.inspector_width, s.settings.terminal_height);
	let ui = &mut app.ui;
	let panel = app.regions.panel;
	ui.toggle_class(panel, "page-open", welcome || prefs);
	ui.toggle_class(panel, "insp-open", inspector && !prefs);
	ui.toggle_class(panel, "surface-open", surface);
	ui.toggle_class(panel, "drawer-open", drawer);
	ui.toggle_class(panel, "web-open", web);
	ui.set_style_prop(panel, "--insp", &format!("{width}px"));
	ui.set_style_prop(panel, "--drawer", &format!("{height}px"));
}

/// Starts dragging a grip.
fn start(app: &mut Kraken, ev: &mut Event, grip: Grip) {
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.grip = Some(grip);
	ev.prevent();
}

/// Follows the pointer while a grip is held.
fn drag(app: &mut Kraken, ev: &mut Event) {
	let Some(grip) = app.grip else {
		return;
	};
	let panel = app.ui.rect(app.regions.panel);
	match grip {
		Grip::Inspector(x0, w0) => {
			let max = (panel.w * INSPECTOR_MAX).max(INSPECTOR_MIN);
			app.session.settings.inspector_width = (w0 + x0 - ev.x).clamp(INSPECTOR_MIN, max).round();
		},
		Grip::Drawer(y0, h0) => {
			let max = (panel.h * DRAWER_MAX).max(DRAWER_MIN);
			app.session.settings.terminal_height = (h0 + y0 - ev.y).clamp(DRAWER_MIN, max).round();
		},
	}
	sync(app);
}

/// Ends a grip drag and persists the size.
fn end(app: &mut Kraken, ev: &mut Event) {
	if app.grip.take().is_none() {
		return;
	}
	app.ui.remove_class(ev.current, "dragging");
	app.session.save_settings();
	app.render();
}
