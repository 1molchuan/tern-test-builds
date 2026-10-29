//! Stencil widgets: reusable components built on `stencil-ui`, styled by a
//! theme's tokens.
//!
//! [`install`] prepares a [`Ui`] with a theme ([`ThemePack`]): its fonts,
//! its token and skin sheets and the widget sheets in cascade order, and
//! the light theme on `:root`. Apps add their own sheets after it with
//! [`add_sheets`]; the cascade orders sheets as they are added.
//!
//! [`browser::BrowserView`] embeds web pages: a toolbar over an element the
//! window's native web view fills (`stencil-window` drives the view; apps
//! implement [`browser::BrowserHost`] for their policy).

extern crate self as stencil_kit;

pub mod caret;
pub mod components;
pub mod focus;
pub mod fuzzy;
pub mod motion;
pub mod particles;
pub mod scroll;
pub mod scrollbar;
pub mod sheets;
#[cfg(test)]
mod testing;
mod theme;

pub use components::*;
pub use sheets::{SHEETS, add_sheets};
use stencil_ui::{Sheet, Ui};
pub use theme::{FallbackFace, FontFace, Theme, ThemePack};

/// Registers `theme`'s fonts, adds its tokens and skins, then the widget
/// sheets ([`SHEETS`]), and applies the light theme.
///
/// # Panics
/// If a compiled-in font does not parse (see [`ThemePack::register_fonts`]).
pub fn install<A: 'static>(ui: &mut Ui<A>, theme: &ThemePack) {
	let _span = tracing::debug_span!("install_kit").entered();
	register_fonts(ui, theme);
	add_sheets(ui, theme.tokens);
	add_sheets(ui, theme.skins);
	add_sheets(ui, SHEETS);
	Theme::Light.apply(ui);
}

/// [`install`] with `sheets` as the whole cascade, for a page whose own
/// sheets sit between the theme's and the widgets': `sheets` holds the
/// theme's ([`ThemePack::tokens`], [`ThemePack::skins`]) and kit's too.
///
/// # Panics
/// If a compiled-in font does not parse (see [`ThemePack::register_fonts`]).
pub fn install_with<A: 'static>(ui: &mut Ui<A>, theme: &ThemePack, sheets: &[Sheet]) {
	let _span = tracing::debug_span!("install_kit").entered();
	register_fonts(ui, theme);
	add_sheets(ui, sheets);
	Theme::Light.apply(ui);
}

/// Registers `theme`'s fonts in `ui`, panicking when one does not parse.
fn register_fonts<A: 'static>(ui: &mut Ui<A>, theme: &ThemePack) {
	if let Err(err) = theme.register_fonts(&mut ui.fonts) {
		panic!("stencil-kit: cannot load the theme's fonts (run `git lfs pull`): {err}");
	}
}

/// Makes the page translucent over a window's vibrancy (`html.glass`).
///
/// For windows opened with `WindowOptions::material`; apps set their own
/// `--panel` under it. Offscreen captures skip it: nothing is behind them.
pub fn set_glass<A: 'static>(ui: &mut Ui<A>) {
	let root = ui.root();
	ui.add_class(root, "glass");
}
