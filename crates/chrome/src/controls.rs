//! Window controls an app draws itself ([`WindowControls`]) where the
//! window shows no system ones.
//!
//! On macOS they are traffic lights where the system's sit
//! ([`Controls::Lights`], root class `html.csd-tl`): gray while the window is
//! in the background, the close light dotted while it has unsaved changes
//! ([`WindowControls::sync`]); the green one enters full screen, ⌥-clicked
//! it zooms. Elsewhere minimize, maximize and close sit at the trailing end
//! ([`Controls::Buttons`], `html.csd`). Both mount once under `<body>` in a
//! `div.csd-ctl` (the lights also `.tl-ctl`, each light `.tl`, the buttons
//! `.icon-btn.csd-min`/`.csd-max`/`.csd-close`); the app's sheets place
//! and style them. Moving the window stays with the app's draggable bar
//! (`app-region: drag`).
//!
//! The app asks the host for the decorations it wants and shows the
//! controls for the ones the host reports ([`WindowControls::apply`]);
//! headless shots have no window, so [`WindowControls::force`] shows them
//! regardless.

use stencil_icons::Icon;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use stencil_platform::{Decorations, Host};
use stencil_ui::{HasUi, NodeId, Ui, ui};
use stencil_window::grammar::Grammar;

/// Who draws the window controls (`system|lights|buttons`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Controls {
	/// The system: macOS's traffic lights, a title bar elsewhere.
	#[op("system")]
	System,
	/// The app's traffic lights at the leading end, as macOS has them.
	#[op("lights")]
	Lights,
	/// The app's minimize, maximize and close at the trailing end (Linux,
	/// Windows).
	#[op("buttons")]
	Buttons,
}

impl Controls {
	/// The app's own, in the platform's style.
	pub const OWN: Self = if cfg!(target_os = "macos") {
		Self::Lights
	} else {
		Self::Buttons
	};
}

/// What a control asked the window to do (carried out by
/// [`WindowControls::apply`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	/// Minimize the window.
	Minimize,
	/// Maximize or restore it (macOS zooms it: the green light ⌥-clicked).
	Maximize,
	/// Enter or leave full screen (the green light).
	FullScreen,
	/// Close it (the app decides).
	Close,
}

/// An app drawing its own window controls: lends them to their click
/// handlers.
pub trait HasWindowControls: HasUi {
	/// The document's window controls.
	fn window_controls(&mut self) -> &mut WindowControls;
}

/// One document's drawn window controls (see the module docs).
#[derive(Debug, Default)]
pub struct WindowControls {
	/// The minimize, maximize and close buttons, once mounted.
	buttons:  Option<NodeId>,
	/// The maximize button, whose rect Windows' Snap Layouts flyout needs.
	#[cfg_attr(not(windows), allow(dead_code, reason = "Snap Layouts: read on Windows only"))]
	maximize: Option<NodeId>,
	/// The traffic lights, once mounted.
	lights:   Option<NodeId>,
	/// The close light, dotted while the window has unsaved changes.
	close:    Option<NodeId>,
	/// Controls forced regardless of the host ([`WindowControls::force`]).
	forced:   Option<Controls>,
	/// The window is in the background (as last synced).
	blurred:  bool,
	/// The window has unsaved changes (as last synced).
	edited:   bool,
	/// A control was clicked.
	#[cfg_attr(
		not(any(target_os = "macos", target_os = "linux", windows)),
		allow(dead_code, reason = "carried out by `apply` on desktop hosts only")
	)]
	action:   Option<Action>,
}

/// Records `action` for the next [`WindowControls::apply`].
fn ask<A: HasWindowControls>(app: &mut A, action: Action) {
	app.window_controls().action = Some(action);
}

impl WindowControls {
	/// Mounts the minimize, maximize and close buttons (once) under `<body>`.
	fn mount_buttons<A: HasWindowControls>(&mut self, ui: &mut Ui<A>) {
		if self.buttons.is_some() {
			return;
		}
		let body = ui.body();
		let minimize = stencil_i18n::tr!("controls.minimize");
		let maximize = stencil_i18n::tr!("controls.maximize");
		let close = stencil_i18n::tr!("controls.close");
		let r = ui!(ui, body =>
			<div class="csd-ctl" role="group" aria-label={stencil_i18n::tr!("controls.window")}>
				<button class="icon-btn csd-min" title={minimize.clone()} aria-label={minimize}
					on:click={|app: &mut A, _| ask(app, Action::Minimize)}><i:minus/></button>
				<button ref=maximize class="icon-btn csd-max"
					title={maximize.clone()} aria-label={maximize}
					on:click={|app: &mut A, _| ask(app, Action::Maximize)}><i:expand/></button>
				<button class="icon-btn csd-close" title={close.clone()} aria-label={close}
					on:click={|app: &mut A, _| ask(app, Action::Close)}><i:x/></button>
			</div>
		);
		self.buttons = Some(r.root);
		self.maximize = Some(r.maximize);
	}

	/// Mounts the traffic lights (once) under `<body>`.
	fn mount_lights<A: HasWindowControls>(&mut self, ui: &mut Ui<A>) {
		if self.lights.is_some() {
			return;
		}
		let body = ui.body();
		let close = stencil_i18n::tr!("controls.close");
		let minimize = stencil_i18n::tr!("controls.minimize");
		let full_screen = stencil_i18n::tr!("controls.full_screen");
		let r = ui!(ui, body =>
			<div class="csd-ctl tl-ctl" role="group" aria-label={stencil_i18n::tr!("controls.window")}>
				<button ref=close class="tl tl-close" title={close.clone()} aria-label={close}
					on:click={|app: &mut A, _| ask(app, Action::Close)}><i:x/></button>
				<button class="tl tl-min" title={minimize.clone()} aria-label={minimize}
					on:click={|app: &mut A, _| ask(app, Action::Minimize)}><i:minus/></button>
				<button class="tl tl-zoom" title={full_screen.clone()} aria-label={full_screen}
					on:click={|app: &mut A, ev| {
						ask(app, if ev.mods.alt { Action::Maximize } else { Action::FullScreen });
					}}><i:full-screen/></button>
			</div>
		);
		self.lights = Some(r.root);
		self.close = Some(r.close);
		self.paint_lights(ui);
	}

	/// Shows `controls`, unless [`WindowControls::force`]d otherwise: mounts
	/// the app's own once and sets the root class their CSS hangs on.
	/// Returns what shows.
	fn show<A: HasWindowControls>(&mut self, ui: &mut Ui<A>, controls: Controls) -> Controls {
		let controls = self.forced.unwrap_or(controls);
		match controls {
			Controls::System => {},
			Controls::Lights => self.mount_lights(ui),
			Controls::Buttons => self.mount_buttons(ui),
		}
		let html = ui.root();
		ui.toggle_class(html, "csd", controls == Controls::Buttons);
		ui.toggle_class(html, "csd-tl", controls == Controls::Lights);
		controls
	}

	/// Shows `controls` from now on regardless of the host (headless shots).
	pub fn force<A: HasWindowControls>(&mut self, ui: &mut Ui<A>, controls: Controls) {
		self.forced = Some(controls);
		self.show(ui, controls);
	}

	/// Keeps the traffic lights in step with the window: gray while it is
	/// in the background (`focused` false), the close light dotted while it
	/// has unsaved changes (`edited`).
	pub fn sync<A: 'static>(&mut self, ui: &mut Ui<A>, focused: bool, edited: bool) {
		self.blurred = !focused;
		self.edited = edited;
		self.paint_lights(ui);
	}

	/// Writes the last synced window state onto the traffic lights.
	fn paint_lights<A: 'static>(&self, ui: &mut Ui<A>) {
		let (Some(lights), Some(close)) = (self.lights, self.close) else {
			return;
		};
		ui.toggle_class(lights, "blur", self.blurred);
		ui.toggle_class(close, "edited", self.edited);
	}

	/// Asks `host` for the system's decorations (`system`) or none, so the
	/// app draws its own; the host ignores a repeated request.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub fn request(host: &mut Host, system: bool) {
		host.request_decorations(if system {
			Decorations::Server
		} else {
			Decorations::Client
		});
	}

	/// Asks for the decorations `system` picks ([`WindowControls::request`]),
	/// shows the controls for the ones `host` reports, tells Windows where
	/// the maximize button is (Snap Layouts), and carries out a clicked
	/// control. Returns whether close was clicked: closing is the app's
	/// call ([`Host::close`]).
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub fn apply<A: HasWindowControls>(
		&mut self,
		ui: &mut Ui<A>,
		host: &mut Host,
		system: bool,
	) -> bool {
		Self::request(host, system);
		let own = host.decorations() == Decorations::Client;
		let shown = self.show(ui, if own { Controls::OWN } else { Controls::System });
		#[cfg(windows)]
		{
			let rect = self
				.maximize
				.filter(|_| shown == Controls::Buttons)
				.map(|node| ui.rect(node));
			host.set_maximize_rect(rect);
		}
		#[cfg(not(windows))]
		let _ = shown;
		match self.action.take() {
			Some(Action::Minimize) => host.minimize(),
			Some(Action::Maximize) => host.toggle_maximized(),
			Some(Action::FullScreen) => host.toggle_fullscreen(),
			Some(Action::Close) => return true,
			None => {},
		}
		false
	}
}
