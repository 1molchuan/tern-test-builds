//! Window controls the app draws itself (`html.csd`).
//!
//! Minimize, maximize and close sit at the trailing end of the top bar,
//! where the window has no system title bar: every Linux compositor that
//! honours Tern's request for client-side decorations, and Windows, whose
//! caption the host removes. The top bar already moves the window
//! (`app-region: drag`: drag, double-click maximizes, right-click opens the
//! window menu on Linux), and the host resizes from the window's edges.
//!
//! The host says which decorations the window got ([`apply`]); headless
//! shots have no compositor, so the `decorations client|server` world
//! command forces them ([`force`]).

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

/// Shows the controls for the decorations `host` reports, tells Windows
/// where the maximize button is (Snap Layouts), and carries out a clicked
/// control. Returns whether the window closed.
#[cfg(any(target_os = "linux", windows))]
pub fn apply(app: &mut Tern, host: &mut stencil_platform::Host) -> bool {
	let on = sync(app, host.decorations() == stencil_platform::Decorations::Client);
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
		Some(Action::Close) => {
			#[cfg(target_os = "linux")]
			super::tabwindows::close_requested(app);
			host.close();
			return true;
		},
		None => {},
	}
	false
}
