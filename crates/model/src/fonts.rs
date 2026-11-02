//! [`ModelFonts`]: the text stack's fonts for text in 3D models (VRML97
//! `Text`, §6.47), so model text draws with the faces the rest of the app
//! uses.
//!
//! `FontStyle` families map onto the text stack's families: a named family
//! as written, `SERIF`, `SANS` and `TYPEWRITER` as the generic `serif`,
//! `sans-serif` and `monospace` (the platform's own where it has them, else
//! the page's Geist and Ioskeley Mono). Each character takes the first
//! family that maps it, else the text stack's fallback cascade, as UI text
//! does. Bold draws at weight 700, italic takes an italic face or slants an
//! upright one. Among faces for the same characters the cascade picks by the
//! user's locale, not the text's `language`.

use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use stencil_mesh::{Face, FontFamily, FontQuery, FontSource};
use stencil_ui::text::{Family, FontSystem, TextStyle};

/// CSS weight of a `BOLD` face.
const BOLD: f32 = 700.0;
/// CSS weight of a `PLAIN` face.
const PLAIN: f32 = 400.0;

/// The text stack's fonts as a [`FontSource`] for model parses.
///
/// One registry serves every worker: lookups take a lock and are cached per
/// style and character, and the registry loads on the first lookup, so
/// models without text never pay for it.
pub struct ModelFonts {
	/// The registry.
	inner: Mutex<Registry>,
}

/// Where the registry stands.
enum Registry {
	/// No lookup yet.
	Unloaded,
	/// Loaded, with its answers.
	Loaded(Box<Inner>),
	/// The page fonts did not parse: text draws nothing.
	Broken,
}

/// The loaded registry and its answers.
struct Inner {
	/// The page fonts, the platform's installed fonts and its cascade.
	text:     FontSystem,
	/// The styles asked for: families, bold, italic, and the text style
	/// they stand for.
	styles:   Vec<(Vec<FontFamily>, bool, bool, TextStyle)>,
	/// Per (index into `styles`, character): the face that draws it.
	faces:    FxHashMap<(usize, char), Option<Face>>,
	/// Per face id: its outline-complete bytes, serialized once and shared by
	/// every character it draws (an installed face may have to be
	/// rebuilt into a whole font file to carry outlines).
	outlines: FxHashMap<u32, Option<Arc<dyn AsRef<[u8]> + Send + Sync>>>,
}

impl Inner {
	/// The registry with the page fonts; None when they do not parse.
	fn load() -> Option<Self> {
		let mut text = FontSystem::new();
		stencil_theme_geist::GEIST
			.register_fonts(&mut text)
			.inspect_err(|e| tracing::warn!(error = %e, "model text has no fonts"))
			.ok()?;
		Some(Self {
			text,
			styles: Vec::new(),
			faces: FxHashMap::default(),
			outlines: FxHashMap::default(),
		})
	}

	/// The index into `styles` of `query`'s style, added on first use.
	fn style(&mut self, query: &FontQuery<'_>) -> usize {
		if let Some(at) = self.styles.iter().position(|(families, bold, italic, _)| {
			families == query.families && *bold == query.bold && *italic == query.italic
		}) {
			return at;
		}
		let style = TextStyle {
			families: query.families.iter().map(family).collect(),
			weight: if query.bold { BOLD } else { PLAIN },
			italic: query.italic,
			..TextStyle::default()
		};
		self
			.styles
			.push((query.families.to_vec(), query.bold, query.italic, style));
		self.styles.len() - 1
	}

	/// The face that draws `ch` in style `at`, with its outlines.
	fn face(&mut self, at: usize, ch: char) -> Option<Face> {
		let style = &self.styles[at].3;
		let (id, face) = self.text.drawable_face_for_char(style, ch)?;
		let (index, italic) = (face.index, face.italic);
		let text = &mut self.text;
		let data = self
			.outlines
			.entry(id)
			.or_insert_with(|| text.outline_data(id).map(|data| data.shared()))
			.clone()?;
		Some(Face {
			data,
			index,
			variations: vec![(*b"wght", style.weight)],
			oblique: style.italic && !italic,
		})
	}
}

/// The text stack's family for a `FontStyle` family.
fn family(family: &FontFamily) -> Family {
	Family::Named(
		match family {
			FontFamily::Named(name) => name,
			FontFamily::Serif => "serif",
			FontFamily::Sans => "sans-serif",
			FontFamily::Typewriter => "monospace",
		}
		.to_owned(),
	)
}

impl ModelFonts {
	/// Fonts that load on their first lookup.
	pub const fn new() -> Self {
		Self { inner: Mutex::new(Registry::Unloaded) }
	}

	/// The fonts every model parse of the process shares.
	pub fn shared() -> Arc<Self> {
		static SHARED: LazyLock<Arc<ModelFonts>> = LazyLock::new(|| Arc::new(ModelFonts::new()));
		Arc::clone(&SHARED)
	}
}

impl Default for ModelFonts {
	fn default() -> Self {
		Self::new()
	}
}

impl FontSource for ModelFonts {
	fn face(&self, query: &FontQuery<'_>, ch: char) -> Option<Face> {
		let mut registry = self.inner.lock();
		if matches!(*registry, Registry::Unloaded) {
			*registry =
				Inner::load().map_or(Registry::Broken, |inner| Registry::Loaded(Box::new(inner)));
		}
		let Registry::Loaded(inner) = &mut *registry else {
			return None;
		};
		let at = inner.style(query);
		if let Some(found) = inner.faces.get(&(at, ch)) {
			return found.clone();
		}
		let found = inner.face(at, ch);
		inner.faces.insert((at, ch), found.clone());
		found
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The page's Geist.
	const GEIST: &[u8] = include_bytes!("../../theme-geist/fonts/GeistVariable.ttf");
	/// The page's regular Ioskeley Mono.
	const MONO: &[u8] = include_bytes!("../../theme-geist/fonts/IoskeleyMonoTerm-Regular.ttf");
	/// The page's medium Ioskeley Mono (it serves bold).
	const MONO_BOLD: &[u8] = include_bytes!("../../../assets/fonts/IoskeleyMonoTerm-Medium.ttf");
	/// Nerd Fonts' icons, the private-use fallback an app registers.
	const SYMBOLS: &[u8] = include_bytes!("../../../assets/fonts/SymbolsNerdFont-Regular.ttf");

	/// The face `fonts` gives `ch` for `families`.
	fn face(
		fonts: &ModelFonts,
		families: &[FontFamily],
		bold: bool,
		italic: bool,
		ch: char,
	) -> Face {
		let query = FontQuery { families, bold, italic, language: "" };
		fonts.face(&query, ch).expect("a face")
	}

	/// The font file a face's bytes are.
	fn bytes(face: &Face) -> &[u8] {
		(*face.data).as_ref()
	}

	#[test]
	fn named_families_come_first_in_order() {
		let fonts = ModelFonts::new();
		let named = |name: &str| FontFamily::Named(name.to_owned());
		let families = [named("No Such Family"), named("Ioskeley Mono Term"), FontFamily::Sans];
		let found = face(&fonts, &families, false, false, 'A');
		assert_eq!(bytes(&found), MONO, "an unknown name passes the turn on");
		assert!(!found.oblique);
		let found = face(&fonts, &[named("Geist"), named("Ioskeley Mono Term")], false, false, 'A');
		assert_eq!(bytes(&found), GEIST);
	}

	#[test]
	fn bold_and_italic_pick_the_face_and_instance() {
		let fonts = ModelFonts::new();
		let mono = [FontFamily::Named(String::from("Ioskeley Mono Term"))];
		let bold = face(&fonts, &mono, true, false, 'A');
		assert_eq!(bytes(&bold), MONO_BOLD, "the heavier face serves bold");
		assert_eq!(bold.variations, [(*b"wght", BOLD)]);
		let italic = face(&fonts, &[FontFamily::Named(String::from("Geist"))], false, true, 'A');
		assert_eq!(bytes(&italic), GEIST);
		assert!(italic.oblique, "Geist has no italic face: its upright one slants");
		assert_eq!(italic.variations, [(*b"wght", PLAIN)]);
	}

	#[test]
	fn generic_families_differ_and_characters_fall_back_one_by_one() {
		let fonts = ModelFonts::new(geist());
		let mut inner = Inner::load(&geist());
		inner
			.text
			.add_private_use_fallback(stencil_fonts_symbols::SYMBOLS);
		*fonts.inner.lock() = Registry::Loaded(Box::new(inner));
		let sans = face(&fonts, &[FontFamily::Sans], false, false, 'A');
		let typewriter = face(&fonts, &[FontFamily::Typewriter], false, false, 'A');
		assert_ne!(bytes(&sans), bytes(&typewriter), "SANS and TYPEWRITER are different faces");
		// Geist lacks the Nerd Fonts' private-use icons: that one character
		// comes from another face, the rest stay Geist's.
		let geist = [FontFamily::Named(String::from("Geist"))];
		let icon = face(&fonts, &geist, false, false, '\u{E0A0}');
		assert_ne!(bytes(&icon), GEIST);
		assert_eq!(bytes(&face(&fonts, &geist, false, false, 'b')), GEIST);
		let none = FontQuery { families: &geist, bold: false, italic: false, language: "" };
		assert!(fonts.face(&none, '\u{10FFFF}').is_none(), "nothing maps a noncharacter");
	}

	#[test]
	fn characters_of_one_face_share_its_outline_bytes() {
		let fonts = ModelFonts::new();
		let geist = [FontFamily::Named(String::from("Geist"))];
		let first = face(&fonts, &geist, false, false, 'a');
		let second = face(&fonts, &geist, true, false, 'b');
		assert!(Arc::ptr_eq(&first.data, &second.data), "one buffer per face");
		let registry = fonts.inner.lock();
		let Registry::Loaded(inner) = &*registry else {
			panic!("loaded")
		};
		assert_eq!(inner.faces.len(), 2);
		assert_eq!(inner.outlines.len(), 1, "the face's outlines load once");
	}
}
