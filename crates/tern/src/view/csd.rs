//! Window controls the app draws itself ([`Controls`]).
//!
//! Where the window shows no system controls, Tern draws its own. On macOS
//! (Preferences › Appearance › System traffic lights off) they are traffic
//! lights where the system's sit, at the top bar's leading end
//! (`html.csd-tl`): gray while the window is in the background, the close
//! light dotted while it has unsaved changes ([`sync`]); the green one
//! enters full screen, ⌥-clicked it zooms. On Linux, whose compositor Tern
//! asks for client-side decorations (GNOME and Weston have no others; sway
//! keeps its tiled windows' own), and on Windows, whose caption the host
//! removes, minimize, maximize and close sit at the trailing end
//! (`html.csd`); Preferences › Appearance › System title bar asks for the
//! system's instead ([`request`]). The top bar already moves the window
//! (`app-region: drag`: drag, double-click maximizes, right-click opens the
//! window menu on Linux), and the host resizes from the window's edges.
//!
//! The host says which decorations the window got ([`apply`]); headless
//! shots have no window, so the `decorations system|lights|buttons` world
//! command forces them ([`force`]).

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use stencil_platform::Decorations;
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};
use stencil_window::grammar::Grammar;

use super::Tern;

/// Who draws the window controls (`decorations system|lights|buttons`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Controls {
	/// The system: macOS's traffic lights, a title bar elsewhere.
	#[op("system")]
	System,
	/// Tern's traffic lights at the top bar's leading end, as macOS has
	/// them.
	#[op("lights")]
	Lights,
	/// Tern's minimize, maximize and close at its trailing end (Linux,
	/// Windows).
	#[op("buttons")]
	Buttons,
}

impl Controls {
	/// Tern's own, in the platform's style.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	const OWN: Self = if cfg!(target_os = "macos") {
		Self::Lights
	} else {
		Self::Buttons
	};
}

/// What a control asked the window to do (the host applies it after the
/// click: [`apply`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	/// Minimize the window.
	Minimize,
	/// Maximize or restore it (macOS zooms it: the green light ⌥-clicked).
	Maximize,
	/// Enter or leave full screen (the green light).
	FullScreen,
	/// Close it (and on Linux its tab).
	Close,
}

/// The controls' state.
#[derive(Debug, Default)]
pub struct Csd {
	/// The minimize, maximize and close buttons, once mounted.
	buttons:    Option<NodeId>,
	/// The maximize button, whose rect Windows' Snap Layouts flyout needs.
	maximize:   Option<NodeId>,
	/// The traffic lights, once mounted.
	lights:     Option<NodeId>,
	/// The close light, dotted while the window has unsaved changes.
	close:      Option<NodeId>,
	/// Controls forced by the world command.
	forced:     Option<Controls>,
	/// A control was clicked.
	pub action: Option<Action>,
}

/// Mounts the minimize, maximize and close buttons (once) under `<body>`.
fn mount_buttons(app: &mut Tern) {
	if app.csd.buttons.is_some() {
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
	app.csd.buttons = Some(r.root);
	app.csd.maximize = Some(r.maximize);
}

/// Mounts the traffic lights (once) under `<body>`.
fn mount_lights(app: &mut Tern) {
	if app.csd.lights.is_some() {
		return;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div class="csd-ctl tl-ctl" role="group" aria-label="Window">
			<button ref=close class="tl tl-close" title="Close" aria-label="Close"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Close)}><i:x/></button>
			<button class="tl tl-min" title="Minimize" aria-label="Minimize"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Minimize)}><i:minus/></button>
			<button class="tl tl-zoom" title="Enter full screen" aria-label="Enter full screen"
				on:click={|app: &mut Tern, ev| {
					app.csd.action = Some(if ev.mods.alt { Action::Maximize } else { Action::FullScreen });
				}}><i:full-screen/></button>
		</div>
	);
	app.csd.lights = Some(r.root);
	app.csd.close = Some(r.close);
	sync(app);
}

/// Shows `controls`, unless [`force`]d otherwise: mounts Tern's own once and
/// sets the root class their CSS hangs on. Returns what shows.
fn show(app: &mut Tern, controls: Controls) -> Controls {
	let controls = app.csd.forced.unwrap_or(controls);
	match controls {
		Controls::System => {},
		Controls::Lights => mount_lights(app),
		Controls::Buttons => mount_buttons(app),
	}
	let html = app.ui.root();
	app.ui
		.toggle_class(html, "csd", controls == Controls::Buttons);
	app.ui
		.toggle_class(html, "csd-tl", controls == Controls::Lights);
	controls
}

/// `decorations system|lights|buttons`: shows these controls regardless
/// of the host.
pub fn force(app: &mut Tern, controls: Controls) {
	app.csd.forced = Some(controls);
	show(app, controls);
}

/// Keeps the traffic lights in step with the window: gray while it is in
/// the background, the close light dotted while it has unsaved changes.
pub fn sync(app: &mut Tern) {
	let (Some(lights), Some(close)) = (app.csd.lights, app.csd.close) else {
		return;
	};
	app.ui
		.toggle_class(lights, "blur", !app.session.window_focused);
	app.ui.toggle_class(close, "edited", app.system.edited());
}

/// Asks `host` for the decorations the settings pick.
///
/// The settings are Preferences › Appearance › System traffic lights on
/// macOS, System title bar elsewhere; the host ignores a repeated request.
/// The window asks as it
/// attaches too, so it opens with them.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn request(app: &Tern, host: &mut stencil_platform::Host) {
	let s = &app.session.settings;
	let system = if cfg!(target_os = "macos") {
		s.system_traffic_lights
	} else {
		s.system_title_bar
	};
	host.request_decorations(if system {
		Decorations::Server
	} else {
		Decorations::Client
	});
}

/// Applies the window decorations; returns whether the window closed.
///
/// Asks for the decorations the settings pick ([`request`]), shows the
/// controls for the ones `host` reports, tells Windows where the maximize
/// button is (Snap Layouts), and carries out a clicked control.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn apply(app: &mut Tern, host: &mut stencil_platform::Host) -> bool {
	request(app, host);
	let own = host.decorations() == Decorations::Client;
	let shown = show(app, if own { Controls::OWN } else { Controls::System });
	#[cfg(windows)]
	{
		let rect = app
			.csd
			.maximize
			.filter(|_| shown == Controls::Buttons)
			.map(|node| {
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
	let _ = shown;
	match app.csd.action.take() {
		Some(Action::Minimize) => host.minimize(),
		Some(Action::Maximize) => host.toggle_maximized(),
		Some(Action::FullScreen) => host.toggle_fullscreen(),
		Some(Action::Close) if !super::guard::window_requested(app) => {
			host.close();
			return true;
		},
		Some(Action::Close) | None => {},
	}
	false
}
