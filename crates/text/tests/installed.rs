//! Installed fonts of the portable backend over a font directory of macOS
//! system fonts: families by name, cascade fallback by script preference, by
//! codepoint coverage and by emoji or text presentation, and color glyph
//! raster.

#![cfg(all(not(coretext), target_os = "macos"))]

use std::path::{Path, PathBuf};

use stencil_text::{
	Family, FontSystem, GlyphMask, InlineItem, Paragraph, ParagraphStyle, TextSnap, TextStyle,
	layout,
};

const ASSETS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts");

/// Apple's CJK and sbix emoji fonts plus a Noto font for a script no
/// preference list names (Gothic).
const BASE_FONTS: &[&str] = &[
	"/System/Library/Fonts/Hiragino Sans GB.ttc",
	"/System/Library/Fonts/Apple Color Emoji.ttc",
	"/System/Library/Fonts/Supplemental/NotoSansGothic-Regular.ttf",
];

/// Font files linked into a fresh directory.
struct FontDir(PathBuf);

impl FontDir {
	fn new(name: &str, files: &[&str]) -> Self {
		let dir = std::env::temp_dir().join(format!("stencil-text-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		for file in files {
			let file = Path::new(file);
			std::os::unix::fs::symlink(file, dir.join(file.file_name().unwrap())).unwrap();
		}
		Self(dir)
	}
}

impl Drop for FontDir {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

fn fonts(dir: &FontDir) -> FontSystem {
	let mut fonts = FontSystem::new();
	fonts
		.add_face("Geist", &Path::new(ASSETS).join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	fonts.add_font_dir(&dir.0);
	fonts
}

fn style(families: &[&str]) -> TextStyle {
	TextStyle {
		families: families
			.iter()
			.map(|name| Family::Named((*name).into()))
			.collect(),
		..TextStyle::default()
	}
}

fn lay_out(fonts: &mut FontSystem, text: &str, style: TextStyle) -> Paragraph {
	let items = [InlineItem::Text { text: text.into(), style, span: 0 }];
	layout(fonts, &items, None, &ParagraphStyle::default())
}

#[test]
fn fallback_rasterizes_installed_cjk_emoji_and_rare_scripts() {
	let dir = FontDir::new("fallback", BASE_FONTS);
	let mut fonts = fonts(&dir);
	// 中 from the preferred Han families, 😀 from the preferred emoji ones,
	// 𐌰 (Gothic) only from scanning every installed face's coverage.
	let paragraph = lay_out(&mut fonts, "a中😀𐌰", style(&["Geist"]));
	let runs = &paragraph.lines[0].runs;
	assert_eq!(runs.len(), 4, "{runs:?}");
	for (i, run) in runs.iter().enumerate() {
		assert!(runs[..i].iter().all(|other| other.font != run.font), "{runs:?}");
		assert_eq!(run.glyphs.len(), 1, "{run:?}");
		assert_ne!(run.glyphs[0].glyph, 0, "{run:?}");
	}
	for (run, color) in runs.iter().zip([false, false, true, false]) {
		let glyphs =
			paragraph.run_glyphs(&mut fonts, run, GlyphMask::Antialiased, TextSnap::None, 2.0);
		let (key, _) = glyphs.key(&run.glyphs[0], 0.0);
		let bitmap = fonts.rasterize(key).expect("raster");
		assert_eq!(bitmap.color, color, "{run:?}");
		assert!(bitmap.width > 8 && bitmap.height > 8, "{run:?}: {bitmap:?}");
		if color {
			let pixels = bitmap.data.as_chunks::<4>().0;
			assert!(
				pixels
					.iter()
					.any(|&[r, _, b, a]| a == 255 && r > 200 && b < 100),
				"no yellow"
			);
			// Premultiplied: no channel exceeds alpha.
			assert!(
				pixels
					.iter()
					.all(|&[r, g, b, a]| r <= a && g <= a && b <= a)
			);
		} else {
			assert!(bitmap.data.contains(&255), "{run:?}: no solid ink");
		}
	}
}

#[test]
fn installed_families_resolve_by_name_with_loose_spacing() {
	let dir = FontDir::new("names", BASE_FONTS);
	let mut fonts = fonts(&dir);
	let font = |fonts: &mut FontSystem, families: &[&str]| {
		lay_out(fonts, "A", style(families)).lines[0].runs[0].font
	};
	let geist = font(&mut fonts, &["Geist"]);
	let hiragino = font(&mut fonts, &["Hiragino Sans GB", "Geist"]);
	assert_ne!(hiragino, geist);
	assert_eq!(font(&mut fonts, &["HiraginoSansGB", "Geist"]), hiragino);
	assert_eq!(font(&mut fonts, &["Missing Family", "Geist"]), geist);
}

#[test]
fn face_names_pick_an_installed_family_s_face() {
	let regular = format!("{ASSETS}/BerkeleyMonoNerdFont-Regular.ttf");
	let medium = format!("{ASSETS}/BerkeleyMonoNerdFont-Medium.ttf");
	let dir = FontDir::new("faces", &[&regular, &medium]);
	let mut fonts = fonts(&dir);
	let mut face = |name: &str, weight: f32| {
		let style = TextStyle { weight, ..style(&[name]) };
		fonts.resolved_face(&style)
	};
	// The installed family indexes its typographic name only; its Medium
	// face's name picks that face, in any case and spacing.
	assert_eq!(face("BerkeleyMono Nerd Font", 400.0).as_deref(), Some("BerkeleyMono Nerd Font"));
	for name in ["BerkeleyMono Nerd Font Medium", "berkeleymono nerd font MEDIUM"] {
		assert_eq!(face(name, 400.0).as_deref(), Some("BerkeleyMono Nerd Font Medium"));
	}
	assert_eq!(
		face("BerkeleyMono Nerd Font Black", 400.0).as_deref(),
		Some("BerkeleyMono Nerd Font Medium")
	);
	assert_eq!(face("BerkeleyMono Nerd Font Lite", 400.0), None);
}

#[test]
fn variation_selectors_pick_emoji_or_text_faces() {
	// Apple Symbols has a text 🌐 and Zapf Dingbats a text ❤; no text face
	// here maps 😀.
	let mut files = BASE_FONTS.to_vec();
	files.extend([
		"/System/Library/Fonts/Apple Symbols.ttf",
		"/System/Library/Fonts/ZapfDingbats.ttf",
	]);
	let dir = FontDir::new("presentation", &files);
	let mut fonts = fonts(&dir);
	for (text, color) in [
		("\u{2764}\u{FE0F}", true),
		("\u{2764}", false),
		("\u{2764}\u{FE0E}", false),
		("\u{1F310}", true),
		("\u{1F310}\u{FE0E}", false),
		("\u{1F600}\u{FE0E}", true),
		("1\u{FE0F}\u{20E3}", true),
		("\u{A9}\u{FE0F}", true),
		("\u{263A}\u{FE0F}", true),
		("\u{263A}", false),
		("\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F468}", true),
	] {
		let paragraph = lay_out(&mut fonts, text, style(&["Geist"]));
		let runs = &paragraph.lines[0].runs;
		assert_eq!(runs.len(), 1, "{text:?}: {runs:?}");
		let run = &runs[0];
		assert!(run.glyphs.iter().all(|glyph| glyph.glyph != 0), "{text:?}: {run:?}");
		let glyphs =
			paragraph.run_glyphs(&mut fonts, run, GlyphMask::Antialiased, TextSnap::None, 2.0);
		let (key, _) = glyphs.key(&run.glyphs[0], 0.0);
		let bitmap = fonts.rasterize(key).expect("raster");
		assert_eq!(bitmap.color, color, "{text:?}: {run:?}");
	}
}
