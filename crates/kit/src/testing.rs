//! Geist Glass for kit's own unit tests. `stencil-theme-geist` builds on
//! the library copy of kit, so its pack has another `ThemePack` type than
//! the test build's; this mirrors its sheets and faces.

use stencil_ui::{Sheet, sheet};

use crate::{FallbackFace, FontFace, Glyphs, Swatches, ThemePack};

/// The theme's sheets, in its cascade order.
const TOKENS: &[Sheet] = &[
	sheet!(
		"fonts.css",
		"../../theme-geist/styles/fonts.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
	sheet!(
		"theme.css",
		"../../theme-geist/styles/theme.css",
		tokens = "../theme-geist/styles/sheets.tokens",
		provides = "../theme-geist/styles/geist.tokens"
	),
];

/// The theme's skins, after the tokens.
const SKINS: &[Sheet] = &[
	sheet!(
		"shell.css",
		"../../theme-geist/styles/shell.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
	sheet!(
		"sidebar.css",
		"../../theme-geist/styles/sidebar.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
	sheet!(
		"doc.css",
		"../../theme-geist/styles/doc.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
	sheet!(
		"palette.css",
		"../../theme-geist/styles/palette.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
	sheet!(
		"motion.css",
		"../../theme-geist/styles/motion.css",
		tokens = "../theme-geist/styles/sheets.tokens"
	),
];

/// The theme's faces.
const FACES: &[FontFace] = &[
	FontFace {
		family: "Geist",
		data:   include_bytes!("../../theme-geist/fonts/GeistVariable.ttf"),
		weight: (100.0, 900.0),
		italic: false,
	},
	FontFace {
		family: "Geist",
		data:   include_bytes!("../../theme-geist/fonts/GeistItalicVariable.ttf"),
		weight: (100.0, 900.0),
		italic: true,
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../../theme-geist/fonts/IoskeleyMonoTerm-Regular.ttf"),
		weight: (400.0, 400.0),
		italic: false,
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../../theme-geist/fonts/IoskeleyMonoTerm-Medium.ttf"),
		weight: (500.0, 600.0),
		italic: false,
	},
	FontFace {
		family: "Excalifont",
		data:   include_bytes!("../../theme-geist/fonts/Excalifont-Regular.ttf"),
		weight: (400.0, 400.0),
		italic: false,
	},
];

/// No web fallbacks in tests.
const FALLBACKS: &[FallbackFace] = &[];

/// Geist Glass, as `stencil_theme_geist::GEIST` packs it.
pub const GEIST: ThemePack = ThemePack {
	tokens:    TOKENS,
	skins:     SKINS,
	fonts:     FACES,
	fallbacks: FALLBACKS,
	emoji:     Some(FallbackFace {
		name: "Twemoji Mozilla",
		data: include_bytes!("../../theme-geist/fonts/web/Twemoji.ttf"),
	}),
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
