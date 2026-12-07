//! A menu rising out of the phone's composer.
//!
//! Held, a chat's composer lists
//! its agents ([`stencil_surface::agents`]), and the list stands on the
//! composer as one body with it, as what the Dock layout opens stands on the
//! dock (`dock.css`).
//!
//! [`seat`] stands the menu on the composer's top edge, as wide as it
//! (`.pop.ph-risen`); the renderer buds it out of the composer where the
//! finger held, rests it on a neck with concave fillets, and draws it back
//! in as it closes (`-stencil-island` and `-stencil-bridge`, `phone.css`).
//! While it is drawn, closing included, the composer wears the menu's opaque
//! face (`#panel.ph-risen`), which the join needs; [`fit`] takes that off
//! once it is gone.

use stencil_ui::{NodeId, css::Property as P, gfx::Rect};

use super::Tern;

/// The room the menu keeps over the composer and under the top bar (px):
/// the neck it rests on (the island's 10px) and 8px to the bar.
const ROOM: f32 = 18.0;
/// The least height a menu shorter of room than it needs scrolls in (px):
/// its title and two of a thumb's rows.
const LEAST: f32 = 120.0;
/// How far from the composer's ends the neck's middle stays (px): half the
/// neck and a fillet past the composer's 24px corner, on its flat edge.
const CLEAR: f32 = 64.0;

/// The menu risen out of the composer (a field of [`super::PhoneUi`]).
#[derive(Default)]
pub struct Rise {
	/// Its root while drawn, closing too.
	menu: Option<NodeId>,
}

/// Stands menu `root`, just opened by a finger held at viewport `x` on
/// `from` (the composer), on `from`'s top edge on the phone.
///
/// As wide as it,
/// its neck under the finger but off the composer's round ends, where a
/// fillet has no flat edge to meet. Taller than the room between the top bar
/// and `from` (the keyboard up), it fills that room and scrolls (`.scroll`);
/// off the phone, or with less room than [`LEAST`], it stays where it
/// opened. Returns whether it rose.
pub fn seat(app: &mut Tern, root: NodeId, from: NodeId, x: f32) -> bool {
	if !super::phone::on(app) || !app.ui.contains(from) {
		return false;
	}
	// Its box at rest, as the bridge takes it (`stencil_effects`): the hold
	// that opened the menu has it pressed in about its center, and it springs
	// back as the menu rises.
	let pressed = app.ui.rect(from);
	let size = app.ui.box_size(from);
	let r = Rect::from_center_size(pressed.center(), size);
	let bar = super::phone::top_bar(app);
	let room = r.y - app.ui.rect(bar).bottom() - ROOM;
	if r.is_empty() || room < LEAST {
		return false;
	}
	let zoom = app.ui.current_zoom(root);
	app.ui.style(root).set(P::Width, r.w / zoom);
	app.ui.add_class(root, "ph-risen");
	// Laid out at its new width, measured by its box.
	app.ui.rect(root);
	let mut h = app.ui.box_size(root).h;
	if h > room {
		app.ui.add_class(root, "scroll");
		app.ui.style(root).set(P::MaxHeight, room / zoom);
		h = room;
	}
	let at = x.max(r.x + CLEAR).min(r.right() - CLEAR);
	app.ui
		.style(root)
		.set(P::Left, r.x / zoom)
		.set(P::Top, (r.y - h) / zoom)
		.var("--ph-anchor", super::dock::anchor(at, r.x, r.w));
	app.ui.add_class(app.regions.panel, "ph-risen");
	app.phone_ui.rise.menu = Some(root);
	true
}

/// After layout: once the risen menu is gone, its exit played out, the
/// composer takes back its own face.
pub fn fit(app: &mut Tern) {
	let Some(root) = app.phone_ui.rise.menu else {
		return;
	};
	if app.ui.contains(root) {
		return;
	}
	app.phone_ui.rise.menu = None;
	app.ui.remove_class(app.regions.panel, "ph-risen");
}
