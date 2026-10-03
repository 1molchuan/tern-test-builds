//! Window controls the app draws itself (`html.csd`).
//!
//! Minimize, maximize and close sit at the trailing end of the top bar,
//! where the window has no system title bar: on Linux, whose compositor
//! Tern asks for client-side decorations (GNOME and Weston have no others;
//! sway keeps its tiled windows' own), and on Windows, whose caption the
//! host removes. Preferences › Appearance › System title bar asks for the
//! system's instead ([`request`]). The top bar already moves the window
//! (`app-region: drag`: drag, double-click maximizes, right-click opens the
//! window menu on Linux), and the host resizes from the window's edges.
//!
//! The host says which decorations the window got ([`apply`]); headless
//! shots have no compositor, so the `decorations client|server` world
//! command forces them ([`force`]).

#[cfg(any(target_os = "linux", windows))]
use stencil_platform::Decorations;
use stencil_ui::{NodeId, ui};

use super::Tern;

/// What a control asked the window to do (the host applies it after the
/// click: [`apply`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	/// Minimize the window.
	Minimize,
	/// Maximize or restore it.
	Maximize,
	/// Close it (and on Linux its tab).
	Close,
}

/// The controls' state.
#[derive(Debug, Default)]
pub struct Csd {
	/// The controls, once mounted.
	root:       Option<NodeId>,
	/// The maximize button, whose rect Windows' Snap Layouts flyout needs.
	maximize:   Option<NodeId>,
	/// Decorations forced by the world command (`true`: client-side).
	forced:     Option<bool>,
	/// A control was clicked.
	pub action: Option<Action>,
}

/// Mounts the controls (once) under `<body>`.
fn mount(app: &mut Tern) {
	if app.csd.root.is_some() {
		return;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div class="csd-ctl" role="group" aria-label="Window">
			<button class="icon-btn csd-min" title="Minimize" aria-label="Minimize"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Minimize)}><i:minus/></button>
			<button ref=maximize class="icon-btn csd-max" title="Maximize" aria-label="Maximize"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Maximize)}><i:expand/></button>
			<button class="icon-btn csd-close" title="Close" aria-label="Close"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Close)}><i:x/></button>
		</div>
	);
	app.csd.root = Some(r.root);
	app.csd.maximize = Some(r.maximize);
}

/// Shows the controls when the window draws its own decorations: `client`
/// as the host reports it, unless [`force`]d. Returns whether they show.
fn sync(app: &mut Tern, client: bool) -> bool {
	let on = app.csd.forced.unwrap_or(client);
	if on {
		mount(app);
	}
	let html = app.ui.root();
	app.ui.toggle_class(html, "csd", on);
	on
}

/// `decorations client|server`: shows (or hides) the controls regardless
/// of the compositor.
pub fn force(app: &mut Tern, client: bool) {
	app.csd.forced = Some(client);
	sync(app, client);
}

/// Asks `host` for the decorations Preferences › Appearance › System title
/// bar picks (the host ignores a repeated request). The window asks as it
/// attaches too, so it opens with them.
#[cfg(any(target_os = "linux", windows))]
pub fn request(app: &Tern, host: &mut stencil_platform::Host) {
	host.request_decorations(if app.session.settings.system_title_bar {
		Decorations::Server
	} else {
		Decorations::Client
	});
}

/// Asks for the decorations the settings pick ([`request`]), shows the
/// controls for the ones `host` reports, tells Windows where the maximize
/// button is (Snap Layouts), and carries out a clicked control. Returns
/// whether the window closed.
#[cfg(any(target_os = "linux", windows))]
pub fn apply(app: &mut Tern, host: &mut stencil_platform::Host) -> bool {
	request(app, host);
	let on = sync(app, host.decorations() == Decorations::Client);
	#[cfg(windows)]
	{
		let rect = app.csd.maximize.filter(|_| on).map(|node| {
			let r = app.ui.rect(node);
			stencil_platform::Rect {
				x:      f64::from(r.x),
				y:      f64::from(r.y),
				width:  f64::from(r.w),
				height: f64::from(r.h),
			}
		});
		host.set_maximize_rect(rect);
	}
	#[cfg(not(windows))]
	let _ = on;
	match app.csd.action.take() {
		Some(Action::Minimize) => host.minimize(),
		Some(Action::Maximize) => host.titlebar_double_click(),
		Some(Action::Close) if !super::guard::window_requested(app) => {
			host.close();
			return true;
		},
		Some(Action::Close) | None => {},
	}
	false
}
