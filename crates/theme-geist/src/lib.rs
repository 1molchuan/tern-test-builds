//! Geist Glass, the Stencil theme, as data ([`GEIST`]): the `@font-face`
//! fonts and design tokens (every one kit reads, `stencil_kit::TOKENS`),
//! its deltas over kit's widget skins, the skins of the Geist shell (logo,
//! sidebar), documents and the command palette, and its media-query token
//! overrides, with the font files they name compiled in from the crate's
//! `fonts/` (regular Git blobs, not LFS). Kit's default glyphs and swatches.
//!
//! # Example
//! ```ignore
//! stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
//! ```

use stencil_kit::{FallbackFace, FontFace, Glyphs, Swatches, ThemePack};
use stencil_ui::{Sheet, sheet};

/// The `@font-face` rules.
pub const FONTS: Sheet = sheet!("fonts.css", "../styles/fonts.css");
/// The tokens (`:root` custom properties, light and dark, glass) and base
/// element rules.
pub const THEME: Sheet = sheet!("theme.css", "../styles/theme.css");
/// The shell's own controls (ambient glow, logo, spacer) and Geist's deltas
/// over kit's widget skins (the accent button's glow).
pub const SHELL: Sheet = sheet!("shell.css", "../styles/shell.css");
/// The sidebar (`#sidebar`), its folds, filter and cards, and its active
/// row's gradient icon.
pub const SIDEBAR: Sheet = sheet!("sidebar.css", "../styles/sidebar.css");
/// Expanded surface heads, the scroller, doc pages and markdown.
pub const DOC: Sheet = sheet!("doc.css", "../styles/doc.css");
/// The command palette (`#pal`, `.cmdk`).
pub const PALETTE: Sheet = sheet!("palette.css", "../styles/palette.css");
/// The tokens under reduced transparency and more contrast; transparency
/// applies only with the `reduce-transparency` feature.
pub const MOTION: Sheet = sheet!("motion.css", "../styles/motion.css");

/// Geist Glass.
pub const GEIST: ThemePack = ThemePack {
	tokens:    &[FONTS, THEME],
	skins:     &[SHELL, SIDEBAR, DOC, PALETTE, MOTION],
	fonts:     &FACES,
	fallbacks: FALLBACKS,
	aliases:   &[
		("system-ui", "Geist"),
		("sans-serif", "Geist"),
		("ui-monospace", "Ioskeley Mono Term"),
		("monospace", "Ioskeley Mono Term"),
		("cursive", "Excalifont"),
	],
	glyphs:    &Glyphs::DEFAULT,
	swatches:  &Swatches::DEFAULT,
};

/// The faces of the `@font-face` families.
const FACES: [FontFace; 4] = [
	FontFace {
		family: "Geist",
		data:   include_bytes!("../fonts/GeistVariable.ttf"),
		weight: (100.0, 900.0),
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../fonts/IoskeleyMonoTerm-Regular.ttf"),
		weight: (400.0, 400.0),
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../fonts/IoskeleyMonoTerm-Medium.ttf"),
		weight: (500.0, 600.0),
	},
	FontFace {
		family: "Excalifont",
		data:   include_bytes!("../fonts/Excalifont-Regular.ttf"),
		weight: (400.0, 400.0),
	},
];

/// The faces the cascade tries, in order, for what a run's page family
/// lacks on the web, where no installed font backs them (the cascade never
/// walks the other page families): Inter's symbols and scripts, then the
/// remaining symbol blocks, then emoji. `tools/web-fonts.py`
/// (`just web-fonts`) builds them.
#[cfg(target_arch = "wasm32")]
const FALLBACKS: &[FallbackFace] = &[
	FallbackFace { name: "Inter", data: include_bytes!("../fonts/web/Inter-Fallback.ttf") },
	FallbackFace {
		name: "DejaVu Sans",
		data: include_bytes!("../fonts/web/DejaVuSans-Fallback.ttf"),
	},
	FallbackFace { name: "Twemoji Mozilla", data: include_bytes!("../fonts/web/Twemoji.ttf") },
];

/// No cascade fallbacks off the web: installed fonts back the cascade.
#[cfg(not(target_arch = "wasm32"))]
const FALLBACKS: &[FallbackFace] = &[];

#[cfg(test)]
mod tests {
	use stencil_ui::css::parse_stylesheet;

	use super::GEIST;

	#[test]
	fn every_sheet_parses() {
		for sheet in GEIST.tokens.iter().chain(GEIST.skins) {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}

	#[test]
	fn defines_every_token_kit_reads() {
		let missing: Vec<_> = stencil_kit::missing_tokens(&GEIST)
			.iter()
			.map(|token| token.name)
			.collect();
		assert!(missing.is_empty(), "Geist leaves out {missing:?}");
	}
}
