//! Geist Glass, the Stencil theme, as data ([`GEIST`]): the `@font-face`
//! fonts and design tokens (every one kit reads, `stencil_kit::tokens`),
//! its deltas over kit's widget skins, the skins of the Geist shell (logo,
//! sidebar), documents and the command palette, and its media-query token
//! overrides, with the font files they name compiled in from the crate's
//! `fonts/` (regular Git files). Kit's default glyphs and swatches.
//!
//! # Example
//! ```ignore
//! stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
//! ```

use stencil_kit::{FallbackFace, FontFace, Glyphs, Swatches, ThemePack};
use stencil_ui::{Sheet, sheet};

/// The `@font-face` rules.
pub const FONTS: Sheet =
	sheet!("fonts.css", "../styles/fonts.css", tokens = "styles/sheets.tokens");
/// The tokens (`:root` custom properties, light and dark, glass) and base
/// element rules.
pub const THEME: Sheet = sheet!(
	"theme.css",
	"../styles/theme.css",
	tokens = "styles/sheets.tokens",
	provides = "styles/geist.tokens"
);
/// The shell's own controls (ambient glow, logo, spacer) and Geist's deltas
/// over kit's widget skins (the accent button's glow).
pub const SHELL: Sheet =
	sheet!("shell.css", "../styles/shell.css", tokens = "styles/sheets.tokens");
/// The sidebar (`#sidebar`), its folds, filter and cards, and its active
/// row's gradient icon.
pub const SIDEBAR: Sheet =
	sheet!("sidebar.css", "../styles/sidebar.css", tokens = "styles/sheets.tokens");
/// Expanded surface heads, the scroller, doc pages and markdown.
pub const DOC: Sheet = sheet!("doc.css", "../styles/doc.css", tokens = "styles/sheets.tokens");
/// The command palette (`#pal`, `.cmdk`).
pub const PALETTE: Sheet =
	sheet!("palette.css", "../styles/palette.css", tokens = "styles/sheets.tokens");
/// Glass arrivals and transient exits, and the tokens under more contrast.
pub const MOTION: Sheet =
	sheet!("motion.css", "../styles/motion.css", tokens = "styles/sheets.tokens");

/// Geist Glass.
pub const GEIST: ThemePack = ThemePack {
	tokens:    &[FONTS, THEME],
	skins:     &[SHELL, SIDEBAR, DOC, PALETTE, MOTION],
	fonts:     &FACES,
	fallbacks: FALLBACKS,
	emoji:     Some(FallbackFace {
		name: "Twemoji Mozilla",
		data: include_bytes!("../fonts/web/Twemoji.ttf"),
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

/// The faces of the `@font-face` families.
const FACES: [FontFace; 5] = [
	FontFace {
		family: "Geist",
		data:   include_bytes!("../fonts/GeistVariable.ttf"),
		weight: (100.0, 900.0),
		italic: false,
	},
	FontFace {
		family: "Geist",
		data:   include_bytes!("../fonts/GeistItalicVariable.ttf"),
		weight: (100.0, 900.0),
		italic: true,
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../fonts/IoskeleyMonoTerm-Regular.ttf"),
		weight: (400.0, 400.0),
		italic: false,
	},
	FontFace {
		family: "Ioskeley Mono Term",
		data:   include_bytes!("../fonts/IoskeleyMonoTerm-Medium.ttf"),
		weight: (500.0, 600.0),
		italic: false,
	},
	FontFace {
		family: "Excalifont",
		data:   include_bytes!("../fonts/Excalifont-Regular.ttf"),
		weight: (400.0, 400.0),
		italic: false,
	},
];

/// The faces the cascade tries, in order, for what a run's page family
/// lacks on the web, where no installed font backs them (the cascade never
/// walks the other page families): Inter's symbols and scripts, then the
/// remaining symbol blocks. `tools/web-fonts.py`
/// (`just web-fonts`) builds them.
#[cfg(wasm)]
const FALLBACKS: &[FallbackFace] = &[
	FallbackFace { name: "Inter", data: include_bytes!("../fonts/web/Inter-Fallback.ttf") },
	FallbackFace {
		name: "DejaVu Sans",
		data: include_bytes!("../fonts/web/DejaVuSans-Fallback.ttf"),
	},
];

/// No cascade fallbacks off the web: installed fonts back the cascade.
#[cfg(native)]
const FALLBACKS: &[FallbackFace] = &[];

#[cfg(test)]
mod tests {
	use stencil_ui::{
		css::parse_stylesheet,
		text::{Family, FontSystem, GlyphMask, InlineItem, TextSnap, TextStyle, layout},
	};

	use super::GEIST;

	#[test]
	fn every_sheet_parses() {
		for sheet in GEIST.tokens.iter().chain(GEIST.skins) {
			let (_, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
		}
	}

	#[test]
	fn geist_uses_a_real_italic_face_at_regular_and_bold_weights() {
		let mut fonts = FontSystem::new();
		GEIST.register_fonts(&mut fonts).unwrap();
		let mut style =
			TextStyle { families: vec![Family::from_name("Geist")], ..TextStyle::default() };
		for (weight, upright, italic) in
			[(400.0, "Geist", "Geist Italic"), (700.0, "Geist Bold", "Geist Bold Italic")]
		{
			style.weight = weight;
			style.italic = false;
			assert_eq!(fonts.resolved_face(&style).as_deref(), Some(upright));
			style.italic = true;
			assert_eq!(fonts.resolved_face(&style).as_deref(), Some(italic));
		}
	}

	#[test]
	fn emoji_draw_with_twemoji_but_text_presentation_keeps_the_text_font() {
		let mut fonts = FontSystem::new();
		GEIST.register_fonts(&mut fonts).unwrap();
		let twemoji = GEIST.emoji.unwrap().data;
		for family in ["Geist", "Ioskeley Mono Term", "Apple Color Emoji", "Segoe UI Emoji"] {
			let style =
				TextStyle { families: vec![Family::from_name(family)], ..TextStyle::default() };
			for emoji in ['😀', '\u{1FAEA}'] {
				let (_, face) = fonts.face_for_char(&style, emoji).expect("mapped emoji");
				assert!(*face.data == *twemoji, "{family}: {emoji}");
			}
		}

		let style = TextStyle {
			families: vec![Family::from_name("Ioskeley Mono Term")],
			..TextStyle::default()
		};
		for (cluster, emoji) in [
			("👩🏽‍💻", true),
			("🇯🇵", true),
			("1️⃣", true),
			("1\u{20e3}", true),
			("👁‍🗨", true),
			("❤️", true),
			("❤︎", false),
			("1", false),
		] {
			let item = InlineItem::Text { text: cluster.into(), style: style.clone(), span: 0 };
			let paragraph = layout(&mut fonts, &[item], None, &Default::default());
			let [run] = paragraph.lines[0].runs.as_slice() else {
				panic!("{cluster}: split run")
			};
			let glyphs =
				paragraph.run_glyphs(&mut fonts, run, GlyphMask::Antialiased, TextSnap::None, 2.0);
			let mut visible = 0;
			for glyph in &run.glyphs {
				assert_ne!(glyph.glyph, 0, "{cluster}: missing glyph");
				let bitmap = fonts.rasterize(glyphs.key(glyph, 0.0).0).expect("raster");
				if !bitmap.data.is_empty() {
					visible += 1;
					assert_eq!(bitmap.color, emoji, "{cluster}: presentation");
					if cluster == "❤️" {
						assert!(bitmap.data.chunks_exact(4).any(|p| p[0] > p[1]), "expected red ink");
					}
				}
			}
			assert_eq!(visible, 1, "{cluster}: expected one visible glyph");
		}
	}

	#[test]
	fn defines_every_token_kit_reads() {
		let missing: Vec<_> = stencil_kit::missing_tokens(&GEIST)
			.into_iter()
			.map(|token| token.name.as_str())
			.collect();
		assert!(missing.is_empty(), "Geist leaves out {missing:?}");
	}
}
