//! Window controls the app draws itself (`html.csd`): minimize, maximize
//! and close at the trailing end of the top bar, for compositors that grant
//! no server-side decorations (Weston, GNOME). The top bar already moves
//! the window (`app-region: drag`: drag, double-click maximizes,
//! right-click opens the window menu), and the host resizes from a band
//! inside the window's edges.
//!
//! The Linux host says which decorations the window got
//! ([`sync`], from `tabwindows`); headless shots have no compositor, so the
//! `decorations client|server` world command forces them ([`force`]).

use stencil_ui::{NodeId, ui};

use super::Tern;

/// What a control asked the window to do (the host applies it after the
/// click: see `tabwindows`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	/// Minimize the window.
	Minimize,
	/// Maximize or restore it.
	Maximize,
	/// Close it (and its tab).
	Close,
}

/// The controls' state.
#[derive(Debug, Default)]
pub struct Csd {
	/// The controls, once mounted.
	root:       Option<NodeId>,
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
	let root = ui!(ui, body =>
		<div class="csd-ctl" role="group" aria-label="Window">
			<button class="icon-btn csd-min" title="Minimize" aria-label="Minimize"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Minimize)}><i:minus/></button>
			<button class="icon-btn csd-max" title="Maximize" aria-label="Maximize"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Maximize)}><i:expand/></button>
			<button class="icon-btn csd-close" title="Close" aria-label="Close"
				on:click={|app: &mut Tern, _| app.csd.action = Some(Action::Close)}><i:x/></button>
		</div>
	)
	.root;
	app.csd.root = Some(root);
}

/// Shows the controls when the window draws its own decorations: `client`
/// as the host reports it, unless [`force`]d.
pub fn sync(app: &mut Tern, client: bool) {
	let on = app.csd.forced.unwrap_or(client);
	if on {
		mount(app);
	}
	let html = app.ui.root();
	app.ui.toggle_class(html, "csd", on);
}

/// `decorations client|server`: shows (or hides) the controls regardless
/// of the compositor.
pub fn force(app: &mut Tern, client: bool) {
	app.csd.forced = Some(client);
	sync(app, client);
}
