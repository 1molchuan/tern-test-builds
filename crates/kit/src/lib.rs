//! Stencil design system: theme tokens, fonts, icons, reusable components
//! built on `stencil-ui`, and code syntax highlighting ([`highlight`]).
//!
//! [`install`] prepares a [`Ui`] with the design system: the `@font-face`
//! fonts, the theme tokens and component stylesheets in cascade order, and
//! the light theme on `:root`. Apps add their own sheets after it with
//! [`add_sheets`]; the cascade orders sheets as they are added.
//!
//! [`browser::BrowserView`] embeds web pages: a toolbar over an element the
//! window's native web view fills (`stencil-window` drives the view; apps
//! implement [`browser::BrowserHost`] for their policy).

extern crate self as stencil_kit;

pub mod caret;
pub mod components;
pub mod effects;
pub mod figure;
pub mod focus;
mod fonts;
pub mod fuzzy;
pub mod highlight;
pub mod js;
pub mod lens;
pub mod model;
pub mod motion;
pub mod particles;
pub mod scroll;
pub mod scrollbar;
mod sheets;
mod theme;

pub use components::*;
pub use fonts::register as register_fonts;
pub use sheets::{SHEETS, add_sheets};
use stencil_ui::{Sheet, Ui};
pub use theme::Theme;

/// Registers fonts, adds the design-system stylesheets ([`SHEETS`]) and
/// applies the light theme.
///
/// # Panics
/// If a compiled-in font does not parse (see [`register_fonts`]).
pub fn install<A: 'static>(ui: &mut Ui<A>) {
	install_with(ui, SHEETS);
}

/// [`install`] with `sheets` in place of [`SHEETS`], for a page whose own
/// sheets sit between kit's in the cascade; `sheets` holds kit's too.
///
/// # Panics
/// If a compiled-in font does not parse (see [`register_fonts`]).
pub fn install_with<A: 'static>(ui: &mut Ui<A>, sheets: &[Sheet]) {
	let _span = tracing::debug_span!("install_kit").entered();
	if let Err(err) = fonts::register(&mut ui.fonts) {
		panic!("stencil-kit: cannot load the page fonts (run `git lfs pull`): {err}");
	}
	add_sheets(ui, sheets);
	Theme::Light.apply(ui);
}

/// Makes the page translucent over a window's vibrancy (`html.glass`).
///
/// For windows opened with `WindowOptions::material`; apps set their own
/// `--panel` under it. Offscreen captures skip it: nothing is behind them.
pub fn set_glass<A: 'static>(ui: &mut Ui<A>) {
	let root = ui.root();
	ui.add_class(root, "glass");
}
