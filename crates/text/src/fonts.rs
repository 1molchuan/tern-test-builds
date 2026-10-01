//! Font registry: `@font-face` families, CSS font matching, system families,
//! generic-family aliases, cascade fallback, interned font instances and line
//! metrics.

use std::path::{Path, PathBuf};

use harfrust::{ShaperData, ShaperInstance, Tag, Variation};
use rustc_hash::FxHashMap;
use skrifa::{
	MetadataProvider,
	instance::{LocationRef, NormalizedCoord, Size},
};
use smallvec::SmallVec;

use crate::{
	backend::{self, FaceHandle, SizedHandle},
	shape::ShapeCache,
};

/// Index of a loaded face in [`FontSystem::faces`].
pub type FaceId = u32;

/// Weight axis tag.
const WGHT: Tag = Tag::new(b"wght");
/// Optical size axis tag.
const OPSZ: Tag = Tag::new(b"opsz");

/// Internal family name of the system UI font.
pub const SYSTEM_UI: &str = "\u{0}system-ui";
/// Internal family name of the system monospace font.
pub const SYSTEM_MONO: &str = "\u{0}ui-monospace";
/// Family Chrome on macOS resolves the generic `monospace` to.
const MONOSPACE: &str = "Menlo";
/// Family Chrome on macOS resolves the generic `cursive` to.
const CURSIVE: &str = "Apple Chancery";

/// Errors from registering fonts.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The font file could not be read.
	#[error("cannot read font {}: {source}", .path.display())]
	Io {
		/// File that failed.
		path:   PathBuf,
		/// Underlying I/O error.
		source: std::io::Error,
	},
	/// The data is not a font harfrust/skrifa can parse.
	#[error("cannot parse font for family {family}: {message}")]
	Parse {
		/// Family the font was registered for.
		family:  String,
		/// Parser message.
		message: String,
	},
}

/// One entry of a CSS `font-family` list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Family {
	/// A named family: registered `@font-face`, CSS generic/alias, or an
	/// installed family.
	Named(String),
	/// `-apple-system` / `system-ui`: the platform's system UI font.
	SystemUi,
	/// `ui-monospace` / `monospace`: the platform's system monospaced font.
	Monospace,
	/// `cursive`: Apple Chancery on macOS, like Chrome.
	Cursive,
}

/// CSS `line-height`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineHeight {
	/// `normal`: ascent + descent + line gap of the font.
	#[default]
	Normal,
	/// Unitless multiple of the font size.
	Number(f32),
	/// Absolute length in CSS px.
	Px(f32),
}

/// CSS `text-transform`: case mapping applied to the rendered text (after
/// white-space processing), never to the source text. Caret and selection
/// offsets keep addressing the source text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextTransform {
	/// `none`.
	#[default]
	None,
	/// `uppercase`: full Unicode uppercase mapping (`ß` → `SS`).
	Uppercase,
	/// `lowercase`: full Unicode lowercase mapping.
	Lowercase,
	/// `capitalize`: titlecases the first letter of every word.
	Capitalize,
}

/// Computed text style of an inline run.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
	/// `font-family` list in priority order.
	pub families:       Vec<Family>,
	/// `font-size` in CSS px.
	pub size:           f32,
	/// `font-weight` (1–1000).
	pub weight:         f32,
	/// `font-style: italic`.
	pub italic:         bool,
	/// `letter-spacing` in CSS px, added after every grapheme cluster.
	pub letter_spacing: f32,
	/// `font-variant-numeric: tabular-nums`.
	pub tabular_nums:   bool,
	/// `line-height`.
	pub line_height:    LineHeight,
	/// `text-transform`.
	pub transform:      TextTransform,
}

impl Default for TextStyle {
	fn default() -> Self {
		Self {
			families:       vec![Family::SystemUi],
			size:           16.0,
			weight:         400.0,
			italic:         false,
			letter_spacing: 0.0,
			tabular_nums:   false,
			line_height:    LineHeight::Normal,
			transform:      TextTransform::None,
		}
	}
}

/// Vertical metrics of the primary font of a style, in CSS px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontMetrics {
	/// Ascent above the baseline, rounded to whole px like Blink.
	pub ascent:              f32,
	/// Descent below the baseline (positive), rounded to whole px like Blink.
	pub descent:             f32,
	/// Line gap, rounded to whole px like Blink.
	pub line_gap:            f32,
	/// Height of lowercase letters.
	pub x_height:            f32,
	/// Height of capital letters.
	pub cap_height:          f32,
	/// Distance of the underline's top below the baseline.
	pub underline_offset:    f32,
	/// Underline stroke thickness.
	pub underline_thickness: f32,
}

impl FontMetrics {
	/// Line-box height for a CSS `line-height` at font `size`.
	pub fn line_height(&self, line_height: LineHeight, size: f32) -> f32 {
		match line_height {
			LineHeight::Normal => self.ascent + self.descent + self.line_gap,
			LineHeight::Number(n) => n * size,
			LineHeight::Px(px) => px,
		}
	}
}

/// A loaded font face: bytes for shaping plus the backend's handle for raster.
pub struct Face {
	/// sfnt bytes (file contents, or tables copied from CoreText).
	pub data:     Vec<u8>,
	/// Face index inside a collection.
	pub index:    u32,
	/// harfrust caches for this face.
	pub shaper:   ShaperData,
	/// Design units per em.
	pub upem:     f32,
	/// CSS weight range this face serves (`@font-face` `font-weight`).
	weight:       (f32, f32),
	/// Whether the face is italic.
	pub italic:   bool,
	/// `wght` axis range.
	wght:         Option<(f32, f32)>,
	/// `opsz` axis range.
	opsz:         Option<(f32, f32)>,
	/// Apple private system font (`.SFNS…`), whose weights follow CoreText's
	/// mapping.
	apple_ui:     bool,
	/// Draws color glyphs.
	pub color:    bool,
	/// Platform backend state of the face.
	pub platform: FaceHandle,
	/// Codepoint → glyph (0 = missing) cache.
	cmap:         FxHashMap<u32, u16>,
}

impl Face {
	/// Parses `data` into a face.
	pub(crate) fn new(
		data: Vec<u8>,
		index: u32,
		weight: Option<(f32, f32)>,
		italic: bool,
		apple_ui: bool,
		color: Option<bool>,
		platform: FaceHandle,
	) -> Result<Self, String> {
		let (upem, wght, opsz, os2_weight, has_color) = {
			let font = skrifa::FontRef::from_index(&data, index).map_err(|e| e.to_string())?;
			let upem = f32::from(
				font
					.metrics(Size::unscaled(), LocationRef::default())
					.units_per_em,
			);
			let axes = font.axes();
			let range = |tag| {
				axes
					.get_by_tag(tag)
					.map(|axis| (axis.min_value(), axis.max_value()))
			};
			let has_color = [b"sbix", b"COLR", b"CBDT", b"SVG "]
				.iter()
				.any(|tag| font.table_data(Tag::new(tag)).is_some());
			(upem.max(1.0), range(WGHT), range(OPSZ), font.attributes().weight.value(), has_color)
		};
		let shaper = {
			let font = harfrust::FontRef::from_index(&data, index).map_err(|e| e.to_string())?;
			ShaperData::new(&font)
		};
		Ok(Self {
			data,
			index,
			shaper,
			upem,
			weight: weight.or(wght).unwrap_or((os2_weight, os2_weight)),
			italic,
			wght,
			opsz,
			apple_ui,
			color: color.unwrap_or(has_color),
			platform,
			cmap: FxHashMap::default(),
		})
	}

	/// Glyph for `ch`, 0 when the face lacks it.
	pub fn glyph(&mut self, ch: char) -> u16 {
		if let Some(&glyph) = self.cmap.get(&(ch as u32)) {
			return glyph;
		}
		let glyph = skrifa::FontRef::from_index(&self.data, self.index)
			.ok()
			.and_then(|font| font.charmap().map(ch))
			.map_or(0, |glyph| glyph.to_u32() as u16);
		self.cmap.insert(ch as u32, glyph);
		glyph
	}
}

/// A face at a variation position, optionally with synthetic italic.
pub struct FontInstance {
	/// Face this instance draws from.
	pub face:             FaceId,
	/// User-space variation settings (`wght`, `opsz`).
	#[cfg_attr(not(coretext), expect(dead_code, reason = "the portable backend reads `coords`"))]
	pub variations:       SmallVec<[(Tag, f32); 2]>,
	/// harfrust instance (normalized coordinates, feature variations).
	pub shaper:           ShaperInstance,
	/// Normalized coordinates for skrifa metrics.
	pub coords:           Vec<NormalizedCoord>,
	/// Skew −1/4 applied at raster time.
	pub synthetic_italic: bool,
}

/// A font instance at a device pixel size, the unit of rasterization.
pub struct SizedFont {
	/// Font instance id.
	pub font:     u32,
	/// Size in device px.
	pub px:       f32,
	/// Platform backend state at `px`.
	pub platform: SizedHandle,
}

/// Resolution of one system family per (rounded weight, italic): face and
/// synthetic italic.
type WeightCache = FxHashMap<(u16, bool), Option<(FaceId, bool)>>;

/// Registry of faces plus every cache of the text stack (matching, fallback,
/// instances, metrics, shaping).
pub struct FontSystem {
	/// Loaded faces.
	pub(crate) faces:         Vec<Face>,
	/// Registered `@font-face` families by lowercase name.
	families:                 FxHashMap<String, SmallVec<[FaceId; 4]>>,
	/// System family lookups: name → (weight, italic) → face and synthetic
	/// italic.
	system:                   FxHashMap<String, WeightCache>,
	/// Installed fonts of the portable backend (CoreText owns them otherwise).
	#[cfg(not(coretext))]
	pub(crate) installed:     backend::Installed,
	/// System faces by PostScript name.
	#[cfg_attr(not(coretext), expect(dead_code, reason = "no system faces without CoreText"))]
	pub(crate) by_postscript: FxHashMap<String, FaceId>,
	/// Generic/system family → registered family (lowercase) used when the
	/// platform has no such font.
	aliases:                  FxHashMap<Family, String>,
	/// Cascade fallback: (codepoint, primary face) → face.
	fallbacks:                FxHashMap<(u32, FaceId), Option<FaceId>>,
	/// Interned font instances.
	pub(crate) fonts:         Vec<FontInstance>,
	/// (face, wght bits, opsz bits, synthetic italic) → instance id.
	font_ids:                 FxHashMap<(FaceId, u32, u32, bool), u32>,
	/// Interned sized fonts.
	pub(crate) sized:         Vec<SizedFont>,
	/// (instance, px bits) → sized id.
	sized_ids:                FxHashMap<(u32, u32), u32>,
	/// (instance, size bits) → metrics.
	metrics:                  FxHashMap<(u32, u32), FontMetrics>,
	/// Shaping results and reusable buffers.
	pub(crate) shaping:       ShapeCache,
}

impl Default for FontSystem {
	fn default() -> Self {
		Self::new()
	}
}

impl FontSystem {
	/// An empty registry; system fonts are loaded on demand.
	pub fn new() -> Self {
		Self {
			faces: Vec::new(),
			families: FxHashMap::default(),
			system: FxHashMap::default(),
			by_postscript: FxHashMap::default(),
			#[cfg(not(coretext))]
			installed: backend::Installed::new(),
			aliases: FxHashMap::default(),
			fallbacks: FxHashMap::default(),
			fonts: Vec::new(),
			font_ids: FxHashMap::default(),
			sized: Vec::new(),
			sized_ids: FxHashMap::default(),
			metrics: FxHashMap::default(),
			shaping: ShapeCache::default(),
		}
	}

	/// Registers an `@font-face`: `family` served by the font at `path` for
	/// CSS weights `weight` (e.g. `(100., 900.)` for a variable face) and style.
	pub fn add_face(
		&mut self,
		family: &str,
		path: &Path,
		weight: (f32, f32),
		italic: bool,
	) -> Result<(), Error> {
		let data =
			std::fs::read(path).map_err(|source| Error::Io { path: path.to_owned(), source })?;
		self.add_face_data(family, data, weight, italic)
	}

	/// Registers an `@font-face` from font file bytes: `family` served for CSS
	/// weights `weight` (e.g. `(100., 900.)` for a variable face) and style.
	pub fn add_face_data(
		&mut self,
		family: &str,
		data: Vec<u8>,
		weight: (f32, f32),
		italic: bool,
	) -> Result<(), Error> {
		let weight = (weight.0.min(weight.1), weight.0.max(weight.1));
		let face = Face::new(data, 0, Some(weight), italic, false, None, Default::default())
			.map_err(|message| Error::Parse { family: family.to_owned(), message })?;
		let id = self.push_face(face);
		self
			.families
			.entry(normalize_family(family))
			.or_default()
			.push(id);
		Ok(())
	}

	/// Adds the font files under `dir` (recursively) to the installed fonts the
	/// platform's font directories provide: their families resolve by name
	/// and cascade fallback searches them. Without CoreText only; macOS
	/// enumerates installed fonts itself.
	#[cfg(not(coretext))]
	pub fn add_font_dir(&mut self, dir: &Path) {
		self.installed.add_dir(dir);
		self.system.clear();
		self.fallbacks.clear();
	}

	/// Appends `face` to the registry.
	pub(crate) fn push_face(&mut self, face: Face) -> FaceId {
		let id = self.faces.len() as FaceId;
		self.faces.push(face);
		id
	}

	/// Resolves the generic/system `family` (`system-ui`, `monospace`,
	/// `sans-serif`, …) to the registered family `to` when the platform has no
	/// font for it, e.g. on the web where no system fonts exist.
	pub fn alias(&mut self, family: Family, to: &str) {
		let family = match family {
			Family::Named(name) => {
				let key = normalize_family(&name);
				generic_family(&key).unwrap_or(Family::Named(key))
			},
			generic => generic,
		};
		self.aliases.insert(family, normalize_family(to));
	}

	/// Metrics of the primary font of `style` at `style.size`.
	pub fn metrics(&mut self, style: &TextStyle) -> FontMetrics {
		let font = self.primary_font(style);
		self.font_metrics(font, style.size)
	}

	/// Metrics of font instance `font` at `size` CSS px.
	pub(crate) fn font_metrics(&mut self, font: u32, size: f32) -> FontMetrics {
		let key = (font, size.to_bits());
		if let Some(metrics) = self.metrics.get(&key) {
			return *metrics;
		}
		let instance = &self.fonts[font as usize];
		let face = &self.faces[instance.face as usize];
		let metrics = skrifa::FontRef::from_index(&face.data, face.index).map_or_else(
			|_| FontMetrics {
				ascent: (size * 0.8).round(),
				descent: (size * 0.2).round(),
				x_height: size * 0.5,
				cap_height: size * 0.7,
				underline_offset: size / 12.0,
				underline_thickness: size / 16.0,
				..FontMetrics::default()
			},
			|font| {
				let m = font.metrics(Size::new(size), LocationRef::new(&instance.coords));
				FontMetrics {
					ascent:              m.ascent.round(),
					descent:             (-m.descent).round(),
					line_gap:            m.leading.round(),
					x_height:            m.x_height.unwrap_or(size * 0.5),
					cap_height:          m.cap_height.unwrap_or(size * 0.7),
					underline_offset:    m.underline.map_or(size / 12.0, |d| -d.offset),
					underline_thickness: m.underline.map_or(size / 16.0, |d| d.thickness.max(0.0)),
				}
			},
		);
		self.metrics.insert(key, metrics);
		metrics
	}

	/// Instance of the first family of `style` that resolves to a face (CSS
	/// primary font).
	pub(crate) fn primary_font(&mut self, style: &TextStyle) -> u32 {
		let (face, synthetic) = self.chain_primary(style);
		self.instance(face, style.weight, synthetic, style.size)
	}

	/// First resolvable face of `style`, then the system UI font, then the
	/// first registered face.
	fn chain_primary(&mut self, style: &TextStyle) -> (FaceId, bool) {
		for family in &style.families {
			if let Some(found) = self.resolve(family, style.weight, style.italic) {
				return found;
			}
		}
		if let Some(found) = self.resolve(&Family::SystemUi, style.weight, style.italic) {
			return found;
		}
		let first = self.faces.first().expect(
			"no font resolves and none is registered: register one with FontSystem::add_face_data",
		);
		(0, style.italic && !first.italic)
	}

	/// Resolves every family of `style` into `chain` (unresolvable entries
	/// skipped); never empty.
	pub(crate) fn resolve_chain(&mut self, style: &TextStyle, chain: &mut Vec<(FaceId, bool)>) {
		chain.clear();
		for family in &style.families {
			if let Some(found) = self.resolve(family, style.weight, style.italic)
				&& !chain.contains(&found)
			{
				chain.push(found);
			}
		}
		if chain.is_empty() {
			chain.push(self.chain_primary(style));
		}
	}

	/// Face for `ch`: the first family in `chain` that maps it, then the
	/// backend's cascade from the primary face, then the primary face
	/// (`.notdef`).
	pub(crate) fn face_for_char(
		&mut self,
		chain: &[(FaceId, bool)],
		ch: char,
		italic: bool,
	) -> (FaceId, bool) {
		for &(face, synthetic) in chain {
			if self.faces[face as usize].glyph(ch) != 0 {
				return (face, synthetic);
			}
		}
		let primary = chain[0];
		match self.fallback(primary.0, ch) {
			Some(face) => (face, italic && !self.faces[face as usize].italic),
			None => primary,
		}
	}

	/// Backend cascade pick for `ch` after `primary`, cached.
	fn fallback(&mut self, primary: FaceId, ch: char) -> Option<FaceId> {
		let key = (ch as u32, primary);
		if let Some(found) = self.fallbacks.get(&key) {
			return *found;
		}
		let found = backend::fallback(self, primary, ch);
		self.fallbacks.insert(key, found);
		found
	}

	/// Resolves one family entry to a face and whether italic must be
	/// synthesized: registered families, then system fonts, then aliases.
	fn resolve(&mut self, family: &Family, weight: f32, italic: bool) -> Option<(FaceId, bool)> {
		let found = match family {
			Family::SystemUi => self.system(SYSTEM_UI, weight, italic),
			Family::Monospace => self.system(SYSTEM_MONO, weight, italic),
			// The macOS family of the generic; elsewhere aliases decide.
			Family::Cursive if cfg!(coretext) => self.system(CURSIVE, weight, italic),
			Family::Cursive => None,
			Family::Named(name) => {
				let key = normalize_family(name);
				if let Some(ids) = self.families.get(&key) {
					return self.match_registered(ids, weight, italic);
				}
				if let Some(generic) = generic_family(&key) {
					return self.resolve(&generic, weight, italic);
				}
				let generic = match key.as_str() {
					// Chrome's default fixed-width family on macOS. Named families
					// such as "SF Mono" or "Menlo" are real installed families and
					// resolve by name below, like in Chrome's family walk.
					"monospace" => Some(MONOSPACE),
					"sans-serif" => Some("Helvetica"),
					"serif" | "ui-serif" => Some("Times"),
					"fantasy" => Some("Papyrus"),
					_ => None,
				};
				let found = match generic {
					// The generics name macOS families; elsewhere aliases decide
					// (an installed "Helvetica" must not become `sans-serif`).
					Some(system) if cfg!(coretext) => self.system(system, weight, italic),
					Some(_) => None,
					None => self.system(name.trim().trim_matches(['"', '\'']), weight, italic),
				};
				return found.or_else(|| self.aliased(&Family::Named(key), weight, italic));
			},
		};
		found.or_else(|| self.aliased(family, weight, italic))
	}

	/// The registered family `family` is aliased to, matched at `weight`/style.
	fn aliased(&self, family: &Family, weight: f32, italic: bool) -> Option<(FaceId, bool)> {
		let ids = self.families.get(self.aliases.get(family)?)?;
		self.match_registered(ids, weight, italic)
	}

	/// CSS font matching among the faces of one registered family.
	fn match_registered(&self, ids: &[FaceId], weight: f32, italic: bool) -> Option<(FaceId, bool)> {
		let has_style = ids
			.iter()
			.any(|&id| self.faces[id as usize].italic == italic);
		let synthetic = italic && !has_style;
		ids.iter()
			.copied()
			.filter(|&id| !has_style || self.faces[id as usize].italic == italic)
			.min_by(|&a, &b| {
				let da = weight_distance(self.faces[a as usize].weight, weight);
				let db = weight_distance(self.faces[b as usize].weight, weight);
				da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
			})
			.map(|id| (id, synthetic))
	}

	/// Installed or system family `name` (or an internal system key) via the
	/// backend, cached.
	fn system(&mut self, name: &str, weight: f32, italic: bool) -> Option<(FaceId, bool)> {
		let key = (weight.round().clamp(0.0, 1000.0) as u16, italic);
		if let Some(found) = self.system.get(name).and_then(|entries| entries.get(&key)) {
			return *found;
		}
		let found = backend::system(self, name, weight, italic);
		self
			.system
			.entry(name.to_owned())
			.or_default()
			.insert(key, found);
		found
	}

	/// Interns `face` at CSS `weight` (and optical size for `size`), with
	/// optional synthetic italic.
	pub(crate) fn instance(
		&mut self,
		face: FaceId,
		weight: f32,
		synthetic_italic: bool,
		size: f32,
	) -> u32 {
		let f = &self.faces[face as usize];
		let wght = f.wght.map(|(lo, hi)| {
			let w = if f.apple_ui {
				apple_wght(weight)
			} else {
				weight.clamp(f.weight.0, f.weight.1)
			};
			w.clamp(lo, hi)
		});
		let opsz = f.opsz.map(|(lo, hi)| size.clamp(lo, hi));
		let key = (
			face,
			wght.map_or(u32::MAX, f32::to_bits),
			opsz.map_or(u32::MAX, f32::to_bits),
			synthetic_italic,
		);
		if let Some(&id) = self.font_ids.get(&key) {
			return id;
		}
		let mut variations: SmallVec<[(Tag, f32); 2]> = SmallVec::new();
		variations.extend(wght.map(|w| (WGHT, w)));
		variations.extend(opsz.map(|o| (OPSZ, o)));
		let shaper = harfrust::FontRef::from_index(&f.data, f.index)
			.map(|font| {
				ShaperInstance::from_variations(
					&font,
					variations
						.iter()
						.map(|&(tag, value)| Variation { tag, value }),
				)
			})
			.unwrap_or_default();
		let coords = skrifa::FontRef::from_index(&f.data, f.index)
			.map(|font| {
				font
					.axes()
					.location(variations.iter().copied())
					.coords()
					.to_vec()
			})
			.unwrap_or_default();
		let id = self.fonts.len() as u32;
		self
			.fonts
			.push(FontInstance { face, variations, shaper, coords, synthetic_italic });
		self.font_ids.insert(key, id);
		id
	}

	/// Interns font instance `font` at `px` device pixels.
	pub(crate) fn sized_font(&mut self, font: u32, px: f32) -> u32 {
		*self
			.sized_ids
			.entry((font, px.to_bits()))
			.or_insert_with(|| {
				self
					.sized
					.push(SizedFont { font, px, platform: Default::default() });
				(self.sized.len() - 1) as u32
			})
	}
}

/// Lowercase family name without surrounding quotes/whitespace.
fn normalize_family(name: &str) -> String {
	name.trim().trim_matches(['"', '\'']).trim().to_lowercase()
}

/// The generic family a normalized family name stands for.
fn generic_family(key: &str) -> Option<Family> {
	match key {
		"-apple-system" | "system-ui" | "blinkmacsystemfont" | "sf pro" | "sf pro text"
		| "sf pro display" | "ui-sans-serif" => Some(Family::SystemUi),
		"ui-monospace" => Some(Family::Monospace),
		"cursive" => Some(Family::Cursive),
		_ => None,
	}
}

/// CSS `font-weight` to the `wght` coordinate CoreText picks for Apple's
/// system fonts at the matching `NSFontWeight` (500 → 510, 600 → 590).
fn apple_wght(css: f32) -> f32 {
	const TABLE: [(f32, f64); 9] = [
		(100.0, 30.925),
		(200.0, 110.725),
		(300.0, 274.315),
		(400.0, 400.0),
		(500.0, 510.0),
		(600.0, 590.0),
		(700.0, 700.0),
		(800.0, 860.0),
		(900.0, 1000.0),
	];
	interpolate(&TABLE, css) as f32
}

/// Piecewise-linear lookup in an ascending `(x, y)` table, clamped at the ends.
pub fn interpolate(table: &[(f32, f64)], x: f32) -> f64 {
	let (first, last) = (table[0], table[table.len() - 1]);
	if x <= first.0 {
		return first.1;
	}
	if x >= last.0 {
		return last.1;
	}
	for pair in table.windows(2) {
		let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
		if x <= x1 {
			let t = f64::from((x - x0) / (x1 - x0));
			return y0 + (y1 - y0) * t;
		}
	}
	last.1
}

/// CSS Fonts 4 §5.2 weight preference: (tier, distance), smaller is better.
pub fn weight_distance((lo, hi): (f32, f32), desired: f32) -> (u8, f32) {
	if (lo..=hi).contains(&desired) {
		return (0, 0.0);
	}
	if (400.0..=500.0).contains(&desired) {
		if lo > desired && lo <= 500.0 {
			(1, lo - desired)
		} else if hi < desired {
			(2, desired - hi)
		} else {
			(3, lo - desired)
		}
	} else if desired < 400.0 {
		if hi < desired {
			(1, desired - hi)
		} else {
			(2, lo - desired)
		}
	} else if lo > desired {
		(1, lo - desired)
	} else {
		(2, desired - hi)
	}
}
