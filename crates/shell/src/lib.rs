//! The Stencil apps' product layer ([`PRODUCT`]): the tokens and skins Tern,
//! stencil-app and Reel share beyond the Geist design system, as a theme
//! pack overlay installed after it, so the design system stays free of any
//! one app family's vocabulary. Today the review pen's ink: `--ink-pen`
//! (and `--ink-pen-fill` under white text), which review marks, counts and
//! the apps' pen strokes paint with, and the `.badge.rv-count` attention
//! pill (kit's tree items, the Review row).
//!
//! # Example
//! ```ignore
//! stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST, &stencil_shell::PRODUCT]);
//! ```

use stencil_kit::ThemePack;
use stencil_ui::{Sheet, sheet};

/// The product tokens (`:root` custom properties).
pub const TOKENS: Sheet = sheet!(
	"product.css",
	"../styles/product.css",
	tokens = "styles/sheets.tokens",
	provides = "styles/product.tokens"
);
/// The product skins, after the design system's.
pub const SKINS: Sheet =
	sheet!("product-skins.css", "../styles/product-skins.css", tokens = "styles/sheets.tokens");

/// The product overlay: [`TOKENS`] and [`SKINS`], no fonts of its own.
pub const PRODUCT: ThemePack = ThemePack { tokens: &[TOKENS], skins: &[SKINS], ..ThemePack::EMPTY };

#[cfg(test)]
mod tests {
	use stencil_ui::css::parse_stylesheet;

	use super::PRODUCT;

	#[test]
	fn every_sheet_parses() {
		for sheet in PRODUCT.tokens.iter().chain(PRODUCT.skins) {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}
}
