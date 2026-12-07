//! Font registry: `@font-face` families, CSS font matching, system families,
//! generic-family aliases, cascade fallback, interned font instances and line
//! metrics.

use std::{
	any::{Any, TypeId},
	borrow::Cow,
	collections::hash_map::Entry,
	fs,
	hash::{Hash, Hasher},
	ops::Deref,
	path::{Path, PathBuf},
	sync::Arc,
};

use harfrust::{ShaperData, ShaperInstance, Tag, Variation};
use skrifa::{
	FontRef, MetadataProvider,
	attribute::Style,
	charmap::Charmap,
	instance::{LocationRef, NormalizedCoord, Size},
	metrics::GlyphMetrics,
	raw::{FileRef, TableProvider, tables::cmap::PlatformId},
	string::StringId,
};
use smallvec::SmallVec;
use stencil_hash::HashMap;
#[cfg(portable)]
use stencil_hash::HashSet;
use stencil_math::Rect;

use crate::{
	backend::{self, FaceHandle, SizedHandle},
	registrations::{FontRegistrations, Registration},
	shape::ShapeCache,
};

/// Index of a loaded face in [`FontSystem::faces`].
pub type FaceId = u32;

/// Weight axis tag.
const WGHT: Tag = Tag::new(b"wght");
/// Width axis tag.
const WDTH: Tag = Tag::new(b"wdth");
/// Optical size axis tag.
const OPSZ: Tag = Tag::new(b"opsz");
const ITAL: Tag = Tag::new(b"ital");
const SLNT: Tag = Tag::new(b"slnt");

/// Design coordinates and matching inputs for an SVG font instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorFontStyle<'a> {
	/// CSS width as a percentage of the nominal width.
	pub width:                  f32,
	/// Whether an italic design rather than a slanted roman is requested.
	pub italic:                 bool,
	/// CSS oblique angle, positive when slanting to the right.
	pub oblique:                Option<f32>,
	/// Explicit OpenType coordinates, overriding high-level properties.
	pub variations:             &'a [([u8; 4], f32)],
	/// Leave optical size at the face's default unless explicitly overridden.
	pub disable_optical_sizing: bool,
}

/// Primary font metrics as ratios of the em, for font-relative length units.
#[derive(Clone, Copy, Debug, Default)]
pub struct FontLengthMetrics {
	/// The x-height, when present in the font.
	pub x_height:          Option<f32>,
	/// The advance of '0', when mapped.
	pub zero_advance:      Option<f32>,
	/// The cap height, when present in the font.
	pub cap_height:        Option<f32>,
	/// The advance of '水', when mapped.
	pub water_advance:     Option<f32>,
	/// The unrounded line extent, including line gap.
	pub line_height:       Option<f32>,
	/// Whether automatic optical sizing can make these ratios size-dependent.
	pub uses_optical_size: bool,
}

type InstanceKey = (FaceId, bool, SmallVec<[(Tag, u32); 3]>);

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
	#[error("{}", stencil_i18n::tr!("error.cannot_read_font", path = .path.display().to_string(), source = source.to_string()))]
	Io {
		/// File that failed.
		path:   PathBuf,
		/// Underlying I/O error.
		source: std::io::Error,
	},
	/// The data is not a font harfrust/skrifa can parse.
	#[error("{}", stencil_i18n::tr!("error.cannot_parse_font_for_family", family = family.as_str(), message = message.as_str()))]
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

impl Family {
	/// The entry CSS `font-family` name `name` stands for: the generic it
	/// names (`system-ui`, `-apple-system`, `ui-sans-serif`, `ui-monospace`,
	/// `cursive` …), else the named family, normalized. Renderers matching
	/// families themselves (SVG figures) resolve names as the text stack does.
	pub fn from_name(name: &str) -> Self {
		let key = normalize_family(name);
		generic_family(&key).unwrap_or(Self::Named(key))
	}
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
	/// How many of the leading `families` never synthesize italic: an
	/// italic run takes such a family's italic face when it has one, else
	/// its upright face as it is, never slanted. The families after them
	/// (and the system's fallback faces) slant their upright face as CSS
	/// does. Each glyph decides by the family its face came from.
	pub unsynthesized:  usize,
	/// `letter-spacing` in CSS px, added after every grapheme cluster.
	pub letter_spacing: f32,
	/// `word-spacing` in CSS px, added after every word-separator character.
	pub word_spacing:   f32,
	/// `font-variant-numeric: tabular-nums`.
	pub tabular_nums:   bool,
	/// `font-variant-caps: small-caps`.
	pub small_caps:     bool,
	/// `line-height`.
	pub line_height:    LineHeight,
	/// `text-transform`.
	pub transform:      TextTransform,
	/// The run's own `white-space` keeps it on one line (`nowrap`, `pre`, or
	/// `text-wrap: nowrap`) inside a paragraph that wraps: no soft wrap
	/// opportunity between two of its characters, nor at the edge between it
	/// and another such run (a `<code>` command moves whole to the next
	/// line). The paragraph's own `white-space` still collapses its spaces.
	pub nowrap:         bool,
	/// `font-variant-emoji`: the presentation emoji characters take unless a
	/// variation selector in the text picks one.
	pub emoji:          EmojiVariant,
}

/// CSS `font-variant-emoji` (css-fonts-4 §6.13): how emoji characters
/// present when the text gives no variation selector. VS15 / VS16 (and an
/// emoji modifier) in the text always win.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EmojiVariant {
	/// `normal`: each character's Unicode default (`Emoji_Presentation`).
	#[default]
	Normal,
	/// `text`: monochrome text glyphs in `color`, as if VS15 followed every
	/// emoji character: fallback prefers a face without color glyphs.
	Text,
	/// `emoji`: color glyphs, as if VS16 followed every emoji character
	/// outside ASCII (digits, `#` and `*` stay text).
	Emoji,
	/// `unicode`: the Unicode default presentation, as `normal` here.
	Unicode,
}

impl Default for TextStyle {
	fn default() -> Self {
		Self {
			families:       vec![Family::SystemUi],
			size:           16.0,
			weight:         400.0,
			italic:         false,
			unsynthesized:  0,
			letter_spacing: 0.0,
			word_spacing:   0.0,
			tabular_nums:   false,
			small_caps:     false,
			line_height:    LineHeight::Normal,
			transform:      TextTransform::None,
			nowrap:         false,
			emoji:          EmojiVariant::Normal,
		}
	}
}

/// Vertical metrics of the primary font of a style, in CSS px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontMetrics {
	/// Ascent above the baseline, rounded to whole device px like Blink
	/// ([`FontSystem::set_device_scale`]).
	pub ascent:              f32,
	/// Descent below the baseline (positive), rounded to whole device px
	/// like Blink.
	pub descent:             f32,
	/// Line gap, rounded to whole device px like Blink.
	pub line_gap:            f32,
	/// Ascent, descent and line gap as the font gives them, unrounded: the
	/// line height terminals size their rows by,
	/// where `line-height: normal` adds the rounded three.
	pub extent:              f32,
	/// Height of lowercase letters.
	pub x_height:            f32,
	/// Height of capital letters.
	pub cap_height:          f32,
	/// Distance of the underline's top below the baseline.
	pub underline_offset:    f32,
	/// Underline stroke thickness.
	pub underline_thickness: f32,
	/// Distance from the baseline up to the center of the strikeout.
	pub strikeout_position:  f32,
	/// Stroke thickness of the strikeout.
	pub strikeout_thickness: f32,
}

impl FontMetrics {
	/// Distance from the baseline down to the center of the underline.
	pub fn underline_position(&self) -> f32 {
		self.underline_offset + self.underline_thickness * 0.5
	}

	/// Line-box height for a CSS `line-height` at font `size`.
	pub fn line_height(&self, line_height: LineHeight, size: f32) -> f32 {
		match line_height {
			LineHeight::Normal => self.ascent + self.descent + self.line_gap,
			LineHeight::Number(n) => n * size,
			LineHeight::Px(px) => px,
		}
	}
}

/// The sfnt bytes of a face (compiled in, file contents, or tables copied
/// from CoreText), shared without copying with other font consumers.
#[derive(Clone)]
pub struct FaceData(Arc<dyn AsRef<[u8]> + Send + Sync>);

impl FaceData {
	/// A shared handle to the bytes.
	pub fn shared(&self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
		Arc::clone(&self.0)
	}
}

impl Deref for FaceData {
	type Target = [u8];

	fn deref(&self) -> &[u8] {
		(*self.0).as_ref()
	}
}

impl From<&'static [u8]> for FaceData {
	fn from(data: &'static [u8]) -> Self {
		Self(Arc::new(data))
	}
}

impl From<Vec<u8>> for FaceData {
	fn from(data: Vec<u8>) -> Self {
		Self(Arc::new(data))
	}
}

impl From<Cow<'static, [u8]>> for FaceData {
	fn from(data: Cow<'static, [u8]>) -> Self {
		match data {
			Cow::Borrowed(data) => data.into(),
			Cow::Owned(data) => data.into(),
		}
	}
}

impl From<Arc<dyn AsRef<[u8]> + Send + Sync>> for FaceData {
	fn from(data: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Self {
		Self(data)
	}
}

/// A loaded font face: bytes for shaping plus the backend's handle for raster.
pub struct Face {
	/// sfnt bytes.
	pub data:       FaceData,
	/// Face index inside a collection.
	pub index:      u32,
	/// harfrust caches for this face.
	pub shaper:     ShaperData,
	/// Design units per em.
	pub upem:       f32,
	/// CSS weight range this face serves (`@font-face` `font-weight`).
	weight:         (f32, f32),
	/// Whether the face is italic.
	pub italic:     bool,
	/// `wght` axis range.
	wght:           Option<(f32, f32)>,
	/// Intrinsic OpenType width class, in CSS percent.
	width:          f32,
	/// `wdth` axis range in CSS percent.
	wdth:           Option<(f32, f32)>,
	/// `opsz` axis range.
	opsz:           Option<(f32, f32)>,
	/// Apple private system font (`.SFNS…`), whose weights follow CoreText's
	/// mapping.
	apple_ui:       bool,
	/// Draws color glyphs.
	pub color:      bool,
	/// Platform backend state of the face.
	pub platform:   FaceHandle,
	pub(crate) svg: backend::color::SvgDocs,
	/// Codepoint → glyph (0 = missing) cache.
	cmap:           HashMap<u32, u16>,
}

impl Face {
	/// Parses `data` into a face.
	pub(crate) fn new(
		data: FaceData,
		index: u32,
		weight: Option<(f32, f32)>,
		italic: bool,
		apple_ui: bool,
		color: Option<bool>,
		platform: FaceHandle,
	) -> Result<Self, String> {
		let (upem, wght, wdth, opsz, os2_weight, width, has_color) = {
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
			let has_color = has_color_tables(&font);
			let width_class = font.os2().map_or(5, |os2| os2.us_width_class());
			let width = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0]
				[usize::from(width_class.clamp(1, 9) - 1)];
			(
				upem.max(1.0),
				range(WGHT),
				range(WDTH),
				range(OPSZ),
				font.attributes().weight.value(),
				width,
				has_color,
			)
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
			width,
			wdth,
			opsz,
			apple_ui,
			color: color.unwrap_or(has_color),
			platform,
			svg: backend::color::SvgDocs::default(),
			cmap: HashMap::default(),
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
			.map_or_default(|glyph| glyph.to_u32() as u16);
		self.cmap.insert(ch as u32, glyph);
		glyph
	}
}

/// Whether `font` carries color glyphs (sbix, COLR, CBDT or SVG tables).
pub fn has_color_tables(font: &skrifa::FontRef) -> bool {
	[b"sbix", b"COLR", b"CBDT", b"SVG "]
		.iter()
		.any(|tag| font.table_data(Tag::new(tag)).is_some())
}

/// Presentation of a grapheme cluster (UTS #51 §4): emoji (color glyphs) or
/// text (outlines).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Presentation {
	/// Monochrome text glyphs.
	Text,
	/// Color emoji glyphs.
	Emoji,
}

impl Presentation {
	/// Presentation of the grapheme `cluster` and whether text must refuse
	/// color glyphs: the first variation selector decides (VS15 text, VS16
	/// emoji, including VS16 inside ZWJ and keycap sequences), as does an
	/// emoji modifier; otherwise `variant` (`font-variant-emoji`) for an
	/// emoji character, else the base character's `Emoji_Presentation`
	/// default. Text refuses color glyphs when VS15 or `text` asked for it.
	pub(crate) fn of(cluster: &str, variant: EmojiVariant) -> (Self, bool) {
		let mut chars = cluster.chars();
		let Some(base) = chars.next() else {
			return (Self::Text, false);
		};
		for ch in chars {
			match ch {
				'\u{FE0E}' => return (Self::Text, true),
				'\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}' => return (Self::Emoji, false),
				_ => {},
			}
		}
		match variant {
			EmojiVariant::Text if emoji_capable(base) => (Self::Text, true),
			EmojiVariant::Emoji if emoji_capable(base) && !base.is_ascii() => (Self::Emoji, false),
			_ if emoji_presentation(base) => (Self::Emoji, false),
			_ => (Self::Text, false),
		}
	}
}

/// Whether `ch` may present as emoji (UTS #51 `Emoji`), by the blocks that
/// hold every such character: the keycap bases, `©`, `®`, the arrows,
/// technical, geometric, miscellaneous symbols and dingbats, and the emoji
/// planes. A superset of the property inside those blocks: a character no
/// color face maps keeps its text face in fallback.
pub const fn emoji_capable(ch: char) -> bool {
	matches!(
		ch as u32,
		0x23 | 0x2A
			| 0x30..=0x39
			| 0xA9
			| 0xAE
			| 0x203C
			| 0x2049
			| 0x2122
			| 0x2139
			| 0x2194..=0x21AA
			| 0x231A..=0x23FF
			| 0x24C2
			| 0x25AA..=0x25FE
			| 0x2600..=0x27BF
			| 0x2934..=0x2935
			| 0x2B05..=0x2B55
			| 0x3030
			| 0x303D
			| 0x3297
			| 0x3299
			| 0x1F000..=0x1FAFF
	) || emoji_presentation(ch)
}

/// Whether `ch` defaults to emoji presentation: the Unicode 17
/// `Emoji_Presentation` property. Text-default emoji (✓, ★, ☀, ❤, ©, the
/// keycap bases) need VS16 to present as emoji.
pub const fn emoji_presentation(ch: char) -> bool {
	matches!(
		ch as u32,
		0x231A..=0x231B
			| 0x23E9..=0x23EC
			| 0x23F0
			| 0x23F3
			| 0x25FD..=0x25FE
			| 0x2614..=0x2615
			| 0x2648..=0x2653
			| 0x267F
			| 0x2693
			| 0x26A1
			| 0x26AA..=0x26AB
			| 0x26BD..=0x26BE
			| 0x26C4..=0x26C5
			| 0x26CE
			| 0x26D4
			| 0x26EA
			| 0x26F2..=0x26F3
			| 0x26F5
			| 0x26FA
			| 0x26FD
			| 0x2705
			| 0x270A..=0x270B
			| 0x2728
			| 0x274C
			| 0x274E
			| 0x2753..=0x2755
			| 0x2757
			| 0x2795..=0x2797
			| 0x27B0
			| 0x27BF
			| 0x2B1B..=0x2B1C
			| 0x2B50
			| 0x2B55
			| 0x1_F004
			| 0x1_F0CF
			| 0x1_F18E
			| 0x1_F191..=0x1_F19A
			| 0x1_F1E6..=0x1_F1FF
			| 0x1_F201
			| 0x1_F21A
			| 0x1_F22F
			| 0x1_F232..=0x1_F236
			| 0x1_F238..=0x1_F23A
			| 0x1_F250..=0x1_F251
			| 0x1_F300..=0x1_F320
			| 0x1_F32D..=0x1_F335
			| 0x1_F337..=0x1_F37C
			| 0x1_F37E..=0x1_F393
			| 0x1_F3A0..=0x1_F3CA
			| 0x1_F3CF..=0x1_F3D3
			| 0x1_F3E0..=0x1_F3F0
			| 0x1_F3F4
			| 0x1_F3F8..=0x1_F43E
			| 0x1_F440
			| 0x1_F442..=0x1_F4FC
			| 0x1_F4FF..=0x1_F53D
			| 0x1_F54B..=0x1_F54E
			| 0x1_F550..=0x1_F567
			| 0x1_F57A
			| 0x1_F595..=0x1_F596
			| 0x1_F5A4
			| 0x1_F5FB..=0x1_F64F
			| 0x1_F680..=0x1_F6C5
			| 0x1_F6CC
			| 0x1_F6D0..=0x1_F6D2
			| 0x1_F6D5..=0x1_F6D8
			| 0x1_F6DC..=0x1_F6DF
			| 0x1_F6EB..=0x1_F6EC
			| 0x1_F6F4..=0x1_F6FC
			| 0x1_F7E0..=0x1_F7EB
			| 0x1_F7F0
			| 0x1_F90C..=0x1_F93A
			| 0x1_F93C..=0x1_F945
			| 0x1_F947..=0x1_F9FF
			| 0x1_FA70..=0x1_FA7C
			| 0x1_FA80..=0x1_FA8A
			| 0x1_FA8E..=0x1_FAC6
			| 0x1_FAC8
			| 0x1_FACD..=0x1_FADC
			| 0x1_FADF..=0x1_FAEA
			| 0x1_FAEF..=0x1_FAF8
	)
}

/// Han ideographs and the CJK symbols, punctuation, Bopomofo and full-width
/// forms Chinese, Japanese and Korean fonts share, whose glyphs differ by
/// locale (kana and Hangul are not among them): fallback for them goes by
/// the user's locale.
#[cfg_attr(coretext, expect(dead_code, reason = "CoreText's cascade reads the locale itself"))]
pub const fn cjk_shared(ch: char) -> bool {
	matches!(
		ch as u32,
		0x2E80..=0x2FDF
			| 0x3000..=0x303F
			| 0x3100..=0x312F
			| 0x3190..=0x31EF
			| 0x3200..=0x4DBF
			| 0x4E00..=0x9FFF
			| 0xF900..=0xFAFF
			| 0xFE30..=0xFE4F
			| 0xFF00..=0xFF65
			| 0xFFE0..=0xFFEF
			| 0x2_0000..=0x3_FFFF
	)
}

/// Private Use Area characters (BMP and planes 15–16): icon fonts' glyphs,
/// Nerd Fonts' among them.
const fn private_use(ch: char) -> bool {
	matches!(ch, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// Default-ignorable format characters a face need not map for a cluster to
/// render: shaping hides them (variation selectors, joiners, tags).
const fn ignorable(ch: char) -> bool {
	matches!(
		ch,
		'\u{200B}'..='\u{200F}'
			| '\u{2060}'..='\u{206F}'
			| '\u{FE00}'..='\u{FE0F}'
			| '\u{FEFF}'
			| '\u{E0000}'..='\u{E0FFF}'
	)
}

/// A face at a variation position, optionally with synthetic italic.
pub struct FontInstance {
	/// Face this instance draws from.
	pub face:             FaceId,
	/// User-space variation settings, including explicit OpenType axes.
	#[cfg_attr(
		all(portable, not(test)),
		expect(dead_code, reason = "the portable backend reads `coords`; only tests read it there")
	)]
	pub variations:       SmallVec<[(Tag, f32); 3]>,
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
/// synthetic italic, or the [`backend::installed_generation`] of a miss,
/// retried once the installed fonts change (a font installed while the app
/// runs resolves without a restart).
type WeightCache = HashMap<(u16, bool), Result<(FaceId, bool), u64>>;

/// A family entry matched to a face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolved {
	/// The face.
	pub face:      FaceId,
	/// Whether its italic is synthesized.
	pub synthetic: bool,
	/// The CSS weight its instances draw at: the style's, unless the entry
	/// is a face name whose style words name a weight ([`named_weight`]).
	pub weight:    f32,
}

/// A family list resolved at one weight and slant ([`FontSystem::chain`]).
struct Chain {
	/// The `font-family` list.
	families:      Vec<Family>,
	/// The weight's bits.
	weight:        u32,
	/// Italic.
	italic:        bool,
	/// [`TextStyle::unsynthesized`].
	unsynthesized: usize,
	/// What it resolves to ([`FontSystem::resolve_chain`]).
	resolved:      SmallVec<[Resolved; 4]>,
}

/// Resolved chains [`FontSystem::chain`] keeps before it starts over (a
/// `font-weight` animation resolves one per weight it passes).
const MAX_CHAINS: usize = 1024;

/// What a face name (`JetBrains Mono Light Italic`) reads as: the family its
/// leading words name and the weight and slant its trailing style words
/// name.
#[derive(Clone, Debug)]
struct FaceName {
	/// The registered family's key ([`normalize_family`]), or the installed
	/// family as typed.
	family:     Arc<str>,
	/// Whether `family` is a registered (`@font-face`) family.
	registered: bool,
	/// The weight the style words name (`Light`: 300); `None` when they
	/// only name a slant.
	weight:     Option<f32>,
	/// The style words name an italic or oblique face.
	italic:     bool,
}

/// Family lookup key: lowercase without spaces, hyphens or underscores, so
/// `Fira Code Nerd Font` finds the installed `FiraCode Nerd Font` and
/// PostScript names match too.
pub fn family_key(name: &str) -> String {
	name
		.trim()
		.trim_matches(['"', '\''])
		.chars()
		.filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_'))
		.flat_map(char::to_lowercase)
		.collect()
}

/// A font family a font picker offers ([`FontSystem::families`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyInfo {
	/// The family's name as the platform lists it (or as it was registered):
	/// what a family list names it by.
	pub name:       String,
	/// Whether its faces are fixed-pitch, fit for a terminal grid and code.
	pub mono:       bool,
	/// Whether it draws pictures, not letters (Webdings, Zapf Dingbats,
	/// emoji): its name drawn in it reads as nothing.
	pub symbol:     bool,
	/// Whether the app registered it ([`FontSystem::add_face_data`]) rather
	/// than the system having it installed.
	pub registered: bool,
}

fn vector_x_height(
	fallbacks: &mut HashMap<u32, f32>,
	id: u32,
	declared: Option<f32>,
	upem: f32,
	outline_top: impl FnOnce() -> Option<f32>,
) -> f32 {
	declared.filter(|&height| height > 0.0).unwrap_or_else(|| {
		*fallbacks
			.entry(id)
			.or_insert_with(|| outline_top().unwrap_or(upem * 0.5))
	})
}

fn x_outline_top(charmap: &Charmap<'_>, glyphs: &GlyphMetrics<'_>) -> Option<f32> {
	glyphs.bounds(charmap.map('x')?).map(|bounds| bounds.y_max)
}

/// Whether `font` is fixed-pitch: its `post` table says so, or `i`, `M` and
/// `W` (narrow, wide and widest in any proportional face) advance alike.
fn fixed_pitch(font: &skrifa::FontRef) -> bool {
	if font.post().is_ok_and(|post| post.is_fixed_pitch() != 0) {
		return true;
	}
	let charmap = font.charmap();
	let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::default());
	let advance = |ch| metrics.advance_width(charmap.map(ch)?);
	let i = advance('i');
	i.is_some() && i == advance('M') && i == advance('W')
}

/// Whether `font` draws pictures, not letters: its `OS/2` family class is
/// Symbolic, or its `cmap` is a Windows symbol one (Webdings, Wingdings).
pub fn symbolic(font: &skrifa::FontRef) -> bool {
	const SYMBOLIC_CLASS: i16 = 12;
	font
		.os2()
		.is_ok_and(|os2| os2.s_family_class() >> 8 == SYMBOLIC_CLASS)
		|| font.cmap().is_ok_and(|cmap| {
			cmap
				.encoding_records()
				.iter()
				.any(|r| r.platform_id() == PlatformId::Windows && r.encoding_id() == 0)
		})
}

/// Told of each character no registered or installed face draws as text
/// ([`FontSystem::on_missing`]), once per character.
#[cfg(portable)]
pub type MissingHook = Box<dyn FnMut(char) + Send>;

/// Load state of the private-use fallback face
/// ([`FontSystem::add_private_use_fallback`]).
enum Symbols {
	/// None registered: the platform's cascade answers private-use
	/// characters too.
	Unregistered,
	/// Registered; no private-use character has needed it yet.
	Unloaded(FaceData, u32),
	/// Loaded as this face.
	Face(FaceId),
	/// Its bytes do not parse (a Git LFS pointer when the checkout never ran
	/// `git lfs pull`).
	Broken,
}

/// Registry of faces plus every cache of the text stack (matching, fallback,
/// instances, metrics, shaping).
pub struct FontSystem {
	/// Loaded faces.
	pub(crate) faces:         Vec<Face>,
	/// Registered `@font-face` families by lowercase name.
	families:                 HashMap<String, SmallVec<[FaceId; 4]>>,
	/// System family lookups: name → (weight, italic) → face and synthetic
	/// italic.
	system:                   HashMap<String, WeightCache>,
	/// Face names that name no family ([`FontSystem::face_name`]) → how they
	/// read, or the [`backend::installed_generation`] of a miss.
	face_names:               HashMap<String, Result<FaceName, u64>>,
	/// Installed faces the DirectWrite or portable backend loaded (CoreText
	/// keeps them itself).
	#[cfg(not(coretext))]
	pub(crate) installed:     backend::Installed,
	/// System faces by PostScript name.
	#[cfg_attr(not(coretext), expect(dead_code, reason = "no system faces without CoreText"))]
	pub(crate) by_postscript: HashMap<String, FaceId>,
	/// Generic/system family → registered family (lowercase) used when the
	/// platform has no such font.
	aliases:                  HashMap<Family, String>,
	/// Resolved family chains by hash of their [`Chain`] key, collisions
	/// told apart by comparing it: valid while the registered families,
	/// aliases and installed fonts stand (cleared when one changes).
	chains:                   HashMap<u64, SmallVec<[Chain; 1]>>,
	/// The [`backend::installed_generation`] `chains` were resolved at.
	chains_generation:        u64,
	/// Explicitly registered family faces in registration order for vector
	/// fallback.
	vector_faces:             Vec<FaceId>,
	/// Registered vector fallback by (base character, primary face,
	/// presentation).
	vector_fallbacks:         HashMap<(char, FaceId, Presentation), Option<FaceId>>,
	/// Cascade fallback: (codepoint, primary face, presentation) → face.
	fallbacks:                HashMap<(u32, FaceId, Presentation), Option<FaceId>>,
	/// Registrations that changed what the cascade answers, and device
	/// scale changes ([`FontSystem::cascade_generation`]).
	cascade:                  u64,
	/// Device px per CSS px vertical metrics round in
	/// ([`FontSystem::set_device_scale`]).
	device_scale:             f32,
	/// The private-use fallback face, loaded on first use.
	symbols:                  Symbols,
	/// Faces registered for the cascade alone
	/// ([`FontSystem::add_fallback_data`]), in registration order.
	#[cfg(portable)]
	pub(crate) cascade_faces: Vec<FaceId>,
	/// Told of characters no face draws ([`FontSystem::on_missing`]).
	#[cfg(portable)]
	missing:                  Option<MissingHook>,
	/// The characters `missing` was told of.
	#[cfg(portable)]
	told:                     HashSet<char>,
	/// Interned font instances.
	pub(crate) fonts:         Vec<FontInstance>,
	/// Face, synthetic italic and ordered design coordinates → instance id.
	font_ids:                 HashMap<InstanceKey, u32>,
	/// Interned sized fonts.
	pub(crate) sized:         Vec<SizedFont>,
	/// (instance, px bits) → sized id.
	sized_ids:                HashMap<(u32, u32), u32>,
	/// (instance, size bits) → metrics.
	metrics:                  HashMap<(u32, u32), FontMetrics>,
	/// Unrounded metrics are independent of device scale.
	vector_metrics:           HashMap<(u32, u32), FontMetrics>,
	/// Font-relative ratios are shared by all requests using one instance.
	vector_length_metrics:    HashMap<u32, FontLengthMetrics>,
	/// Fallback x-height in design units for instances without usable
	/// `sxHeight`.
	vector_x_heights:         HashMap<u32, f32>,
	/// (instance, glyph) → its ink in ems ([`FontSystem::ink`]).
	pub(crate) inks:          HashMap<(u32, u16), Option<Rect>>,
	/// (instance, glyph) → its ink row by row ([`FontSystem::ink_across`]).
	pub(crate) ink_rows:      HashMap<(u32, u16), crate::raster::InkRows>,
	/// Shaping results and reusable buffers.
	pub(crate) shaping:       ShapeCache,
	/// The registration calls that succeeded, in order
	/// ([`FontSystem::registrations`]).
	pub(crate) registrations: Vec<Registration>,
	/// Host values keyed by type, valid as long as their registrations stand.
	derived:                  HashMap<TypeId, Box<dyn Any + Send + Sync>>,
	/// Recently used outline bytes, including failed CoreText table reads.
	#[cfg(coretext)]
	outline_faces:            SmallVec<[(FaceId, Option<FaceData>); 4]>,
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
			families: HashMap::default(),
			system: HashMap::default(),
			face_names: HashMap::default(),
			by_postscript: HashMap::default(),
			#[cfg(not(coretext))]
			installed: backend::Installed::new(),
			aliases: HashMap::default(),
			chains: HashMap::default(),
			chains_generation: 0,
			vector_faces: Vec::new(),
			vector_fallbacks: HashMap::default(),
			fallbacks: HashMap::default(),
			cascade: 0,
			device_scale: 1.0,
			symbols: Symbols::Unregistered,
			#[cfg(portable)]
			cascade_faces: Vec::new(),
			#[cfg(portable)]
			missing: None,
			#[cfg(portable)]
			told: HashSet::default(),
			fonts: Vec::new(),
			font_ids: HashMap::default(),
			sized: Vec::new(),
			sized_ids: HashMap::default(),
			metrics: HashMap::default(),
			vector_metrics: HashMap::default(),
			vector_length_metrics: HashMap::default(),
			vector_x_heights: HashMap::default(),
			inks: HashMap::default(),
			ink_rows: HashMap::default(),
			shaping: ShapeCache::default(),
			registrations: Vec::new(),
			derived: HashMap::default(),
			#[cfg(coretext)]
			outline_faces: SmallVec::new(),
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
		let _span = tracing::debug_span!("font_load", path = %path.display()).entered();
		let data = fs::read(path).map_err(|source| Error::Io { path: path.to_owned(), source })?;
		self.add_face_data(family, data, weight, italic)
	}

	/// Registers each readable OpenType face under `dir` in path order,
	/// returning the number registered.
	pub fn load_dir(&mut self, dir: &Path) -> usize {
		let mut paths = Vec::new();
		collect_font_files(dir, &mut paths);
		paths.sort_unstable();
		let mut count = 0;
		for path in paths {
			let Ok(bytes) = fs::read(&path) else {
				continue;
			};
			let data = FaceData::from(bytes);
			let Ok(file) = FileRef::new(&data) else {
				continue;
			};
			for (index, font) in file.fonts().enumerate() {
				let Ok(font) = font else {
					continue;
				};
				let Some(family) =
					font_name(&font, [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME])
				else {
					continue;
				};
				let attributes = font.attributes();
				let weight = font.axes().get_by_tag(WGHT).map_or_else(
					|| (attributes.weight.value(), attributes.weight.value()),
					|axis| (axis.min_value(), axis.max_value()),
				);
				let italic = !matches!(attributes.style, Style::Normal);
				let index = index as u32;
				if self
					.add_indexed_face(&family, data.clone(), index, weight, italic)
					.is_ok()
				{
					if family == "Symbols Nerd Font" {
						self.set_private_use_fallback(data.clone(), index);
					}
					count += 1;
				}
			}
		}
		count
	}

	/// Registers an `@font-face` from font file bytes: `family` served for CSS
	/// weights `weight` (e.g. `(100., 900.)` for a variable face) and style.
	/// `'static` bytes (`include_bytes!`) are borrowed and shared bytes
	/// ([`FaceData`]) shared, not copied.
	pub fn add_face_data(
		&mut self,
		family: &str,
		data: impl Into<FaceData>,
		weight: (f32, f32),
		italic: bool,
	) -> Result<(), Error> {
		self.add_indexed_face(family, data.into(), 0, weight, italic)
	}

	/// Registers one face of an SFNT file or collection so registration replay
	/// preserves its index.
	pub(crate) fn add_indexed_face(
		&mut self,
		family: &str,
		data: FaceData,
		index: u32,
		weight: (f32, f32),
		italic: bool,
	) -> Result<(), Error> {
		let _span = tracing::debug_span!("font_register", bytes = data.len()).entered();
		let weight = (weight.0.min(weight.1), weight.0.max(weight.1));
		let face =
			Face::new(data.clone(), index, Some(weight), italic, false, None, Default::default())
				.map_err(|message| Error::Parse { family: family.to_owned(), message })?;
		let id = self.push_face(face);
		self.vector_faces.push(id);
		self.vector_fallbacks.clear();
		self
			.families
			.entry(normalize_family(family))
			.or_default()
			.push(id);
		self.registrations.push(Registration::Face {
			family: family.to_owned(),
			data,
			index,
			weight,
			italic,
		});
		self.derived.clear();
		// The new family may be what a face name read as another's names.
		self.face_names.clear();
		self.chains.clear();
		Ok(())
	}

	/// Adds the font files under `dir` (recursively) to the installed fonts the
	/// platform's font directories provide: their families resolve by name
	/// and cascade fallback searches them. Portable backend only; CoreText
	/// and DirectWrite enumerate installed fonts themselves.
	#[cfg(portable)]
	pub fn add_font_dir(&mut self, dir: &Path) {
		self.installed.add_dir(dir);
		self.system.clear();
		self.face_names.clear();
		self.chains.clear();
		self.fallbacks.clear();
		self.cascade += 1;
	}

	/// Registers face `index` of a font file (0 unless it is a collection) no
	/// family names, for the cascade alone: a character no family of a run
	/// maps tries these faces in registration order, then the installed
	/// fonts. `@font-face` families ([`Self::add_face`]) never join the
	/// cascade: they draw only runs whose family list names them or aliases
	/// to them, as in Chrome. For hosts without installed fonts (the web).
	/// `name` labels a parse error.
	///
	/// Text laid out before keeps the faces it took until its owner lays it
	/// out again ([`Self::cascade_generation`]).
	#[cfg(portable)]
	pub fn add_fallback_data(
		&mut self,
		name: &str,
		data: impl Into<FaceData>,
		index: u32,
	) -> Result<(), Error> {
		let data = data.into();
		let _span = tracing::debug_span!("font_register", bytes = data.len()).entered();
		let face = Face::new(data.clone(), index, None, false, false, None, FaceHandle::default())
			.map_err(|message| Error::Parse { family: name.to_owned(), message })?;
		let id = self.push_face(face);
		self.cascade_faces.push(id);
		self
			.registrations
			.push(Registration::Fallback { name: name.to_owned(), data, index });
		self.derived.clear();
		self.fallbacks.clear();
		self.cascade += 1;
		Ok(())
	}

	/// Registers face 0 of a font file as the face private-use characters
	/// (U+E000–U+F8FF, planes 15 and 16) take when no family of their style
	/// maps them, ahead of the platform's cascade, on every backend: their
	/// codepoints mean nothing across fonts, so the cascade would draw
	/// whatever an installed font happens to put there (constructed-script
	/// letters, Last Resort boxes). Apps showing icon-font text register an
	/// icon font here (e.g. Nerd Fonts' symbols). The bytes are kept as
	/// they are and parsed on the first private-use character that needs
	/// them; bytes that do not parse are reported then and leave those
	/// characters to the cascade. A later call replaces the face.
	///
	/// Text laid out before keeps the faces it took until its owner lays it
	/// out again ([`Self::cascade_generation`], which moves only when the
	/// cascade answered a character before: registered ahead of any text,
	/// nothing has to shape again).
	pub fn add_private_use_fallback(&mut self, data: impl Into<FaceData>) {
		self.set_private_use_fallback(data.into(), 0);
	}

	/// Registers a private-use fallback at its collection index for replay.
	pub(crate) fn set_private_use_fallback(&mut self, data: FaceData, index: u32) {
		self.symbols = Symbols::Unloaded(data.clone(), index);
		self
			.registrations
			.retain(|registration| !matches!(registration, Registration::PrivateUse { .. }));
		self
			.registrations
			.push(Registration::PrivateUse { data, index });
		self.derived.clear();
		if !self.fallbacks.is_empty() {
			self.fallbacks.clear();
			self.cascade += 1;
		}
	}

	/// Counts the registrations that change which face the cascade gives a
	/// character or who hears of its misses (`add_private_use_fallback`;
	/// `add_fallback_data`, `add_font_dir` and `on_missing`, portable
	/// backend): text shaped at another count may draw `.notdef` where a
	/// face now exists, so layout caches shape it again when it changes.
	/// A new [`Self::set_device_scale`] counts too: the metrics and line
	/// struts of text laid out before differ.
	pub const fn cascade_generation(&self) -> u64 {
		self.cascade
	}

	/// Lays text out for a display of `scale` device px per CSS px (1 by
	/// default), as Blink does under zoom-for-DSF: font ascent, descent and
	/// line gap round to whole device px ([`FontMetrics`]) and line struts
	/// floor their half-leading to whole device px, so a baseline lands
	/// where Chrome puts it on that display. At 1 nothing changes. A new
	/// scale moves [`Self::cascade_generation`], so text laid out before
	/// lays out again.
	pub fn set_device_scale(&mut self, scale: f32) {
		if self.device_scale != scale {
			self.device_scale = scale;
			self.metrics.clear();
			self.cascade += 1;
		}
	}

	/// Device px per CSS px text lays out for ([`Self::set_device_scale`]).
	pub const fn device_scale(&self) -> f32 {
		self.device_scale
	}

	/// Has `hook` told of each character the cascade finds no face to draw
	/// as text, the first time it looks: hosts without installed fonts (a
	/// browser tab) fetch faces for them and register them with
	/// [`Self::add_fallback_data`]. Control, format and private-use
	/// characters, and emoji, which the registered color face draws, are
	/// never told. Text shaped before shapes again
	/// ([`Self::cascade_generation`]), so the characters it missed are told
	/// too.
	#[cfg(portable)]
	pub fn on_missing(&mut self, hook: impl FnMut(char) + Send + 'static) {
		self.missing = Some(Box::new(hook));
		self.fallbacks.clear();
		self.cascade += 1;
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
			Family::Named(name) => Family::from_name(&name),
			generic => generic,
		};
		self.aliases.insert(family.clone(), normalize_family(to));
		self.chains.clear();
		self
			.registrations
			.push(Registration::Alias { family, to: to.to_owned() });
		self.derived.clear();
	}

	/// Every family a family list can name, sorted by name: the registered
	/// `@font-face` families, then the installed ones no registered one
	/// shadows ([`family_key`]), each once. Platform faces' names starting
	/// with `.` (hidden system faces) are left out.
	///
	/// The installed ones are listed once per change to the installed fonts
	/// ([`backend::installed_generation`]); the first listing asks the
	/// platform's font service about every installed face.
	pub fn families(&self) -> Vec<FamilyInfo> {
		let _span = tracing::debug_span!("font_families").entered();
		let mut at = HashMap::<String, usize>::default();
		let mut families: Vec<FamilyInfo> = Vec::new();
		for registration in &self.registrations {
			let Registration::Face { family, data, index, .. } = registration else {
				continue;
			};
			let font = FontRef::from_index(data, *index).ok();
			let mono = font.as_ref().is_some_and(fixed_pitch);
			let key = family_key(family);
			if let Some(&i) = at.get(&key) {
				families[i].mono |= mono;
				continue;
			}
			at.insert(key, families.len());
			families.push(FamilyInfo {
				name: family.clone(),
				mono,
				symbol: font.as_ref().is_some_and(symbolic),
				registered: true,
			});
		}
		for family in backend::installed_families(self).iter() {
			if let Entry::Vacant(slot) = at.entry(family_key(&family.name)) {
				slot.insert(families.len());
				families.push(family.clone());
			}
		}
		families.sort_by_cached_key(|family| family.name.to_lowercase());
		families
	}

	/// The faces and aliases registered so far, for renderers that rebuild
	/// this registry elsewhere (a worker thread laying out diagram or model
	/// text). Copies the registration list once; the bytes are shared.
	pub fn registrations(&self) -> FontRegistrations {
		FontRegistrations(Arc::from(self.registrations.as_slice()))
	}

	/// Shares one derived value per type until a registration changes the
	/// snapshot used to build it.
	pub fn derived<T: Any + Clone + Send + Sync>(
		&mut self,
		build: impl FnOnce(&FontRegistrations) -> T,
	) -> T {
		let key = TypeId::of::<T>();
		if let Some(value) = self.derived.get(&key) {
			return value.downcast_ref::<T>().unwrap().clone();
		}
		let value = build(&self.registrations());
		self.derived.insert(key, Box::new(value.clone()));
		value
	}

	/// Metrics of the primary font of `style` at `style.size`.
	pub fn metrics(&mut self, style: &TextStyle) -> FontMetrics {
		let font = self.primary_font(style);
		self.font_metrics(font, style.size)
	}

	/// The face layout draws `ch` with in `style`, with its id: the first
	/// family that maps it, else the private-use fallback
	/// ([`Self::add_private_use_fallback`]) for a private-use character,
	/// else the platform's fallback cascade from the
	/// primary face (as for a grapheme cluster of that one character).
	/// `None` when no face maps `ch`.
	pub fn face_for_char(&mut self, style: &TextStyle, ch: char) -> Option<(FaceId, &Face)> {
		let mut chain = Vec::new();
		self.resolve_chain(style, &mut chain);
		let mut utf8 = [0; char::MAX_LEN_UTF8];
		let id = self
			.face_for_cluster(&chain, ch.encode_utf8(&mut utf8), style.italic, style.emoji)
			.face;
		let face = &mut self.faces[id as usize];
		(face.glyph(ch) != 0).then_some((id, &*face))
	}

	/// [`Self::face_for_char`] for consumers that draw glyphs from the face's
	/// own tables. On macOS a face whose glyphs CoreText alone can draw
	/// (`PingFang`'s `hvgl` outlines on recent macOS) gives way to the first
	/// face of CoreText's cascade list that maps `ch` with outlines or glyph
	/// images, such as Hiragino Sans for Chinese. `None` when no such face
	/// maps `ch`.
	pub fn drawable_face_for_char(
		&mut self,
		style: &TextStyle,
		ch: char,
	) -> Option<(FaceId, &Face)> {
		let (id, _) = self.face_for_char(style, ch)?;
		#[cfg(coretext)]
		let id = {
			let face = &mut self.faces[id as usize];
			if face.platform.has_glyph_tables(&face.data, face.index) {
				id
			} else {
				let mut chain = Vec::new();
				self.resolve_chain(style, &mut chain);
				backend::drawable_fallback(self, chain[0].face, ch)?
			}
		};
		Some((id, &self.faces[id as usize]))
	}

	/// Shares face `id`'s font bytes with outline consumers, including the full
	/// tables of a CoreText system face.
	pub fn outline_data(&mut self, id: FaceId) -> Option<FaceData> {
		#[cfg(not(coretext))]
		return Some(self.faces.get(id as usize)?.data.clone());

		#[cfg(coretext)]
		{
			if let Some(at) = self.outline_faces.iter().position(|(face, _)| *face == id) {
				self.outline_faces[at..].rotate_left(1);
			} else {
				let face = self.faces.get_mut(id as usize)?;
				let outline = FontRef::from_index(&face.data, face.index).is_ok_and(|font| {
					[b"glyf", b"CFF ", b"CFF2"]
						.iter()
						.any(|tag| font.table_data(Tag::new(tag)).is_some())
				});
				let data = if outline || face.data.starts_with(b"ttcf") {
					Some(face.data.clone())
				} else {
					face.platform.outlines(&face.data).map(FaceData::from)
				};
				if self.outline_faces.len() == self.outline_faces.inline_size() {
					self.outline_faces.remove(0);
				}
				self.outline_faces.push((id, data));
			}
			self.outline_faces.last().and_then(|(_, data)| data.clone())
		}
	}

	/// The family name (the face's `name` table: typographic family, else
	/// family) of the face the first resolvable family of `style` resolves
	/// to, its CSS primary font; `None` when none resolves (its text would
	/// fall back to the system UI font).
	pub fn resolved_family(&mut self, style: &TextStyle) -> Option<String> {
		let found = (0..style.families.len()).find_map(|at| self.resolve_at(style, at))?;
		let face = &self.faces[found.face as usize];
		let font = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
		font_name(&font, [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME])
	}

	/// The face [`Self::resolved_family`] finds, named as its family and
	/// then its style unless that is regular: `JetBrains Mono Light Italic`,
	/// `SF Mono`. A static face's style is its `name` table's (typographic
	/// subfamily, else subfamily); a variable face's is the weight it draws
	/// at (`Light`, `Bold`), then `Italic` for an italic face, as its `name`
	/// table names only its default instance. `None` when no family of
	/// `style` resolves.
	pub fn resolved_face(&mut self, style: &TextStyle) -> Option<String> {
		let found = (0..style.families.len()).find_map(|at| self.resolve_at(style, at))?;
		let face = &self.faces[found.face as usize];
		let font = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
		let family = font_name(&font, [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME])?;
		let named = if face.wght.is_some() {
			let word = weight_name(found.weight.clamp(face.weight.0, face.weight.1));
			Some(match (word, face.italic) {
				("", true) => "Italic".to_owned(),
				(word, true) => format!("{word} Italic"),
				(word, false) => word.to_owned(),
			})
		} else {
			font_name(&font, [StringId::TYPOGRAPHIC_SUBFAMILY_NAME, StringId::SUBFAMILY_NAME])
		};
		let words = named.as_deref().map_or_default(str::trim);
		if words.is_empty() || words.eq_ignore_ascii_case("regular") {
			Some(family)
		} else {
			Some(format!("{family} {words}"))
		}
	}

	/// Metrics of font instance `font` at `size` CSS px.
	pub(crate) fn font_metrics(&mut self, font: u32, size: f32) -> FontMetrics {
		if size.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
			// A 0px font takes no room: `line-height: normal` is 0 tall.
			return FontMetrics::default();
		}
		let key = (font, size.to_bits());
		if let Some(metrics) = self.metrics.get(&key) {
			return *metrics;
		}
		let instance = &self.fonts[font as usize];
		let face = &self.faces[instance.face as usize];
		let scale = self.device_scale;
		let device_px = |v: f32| (v * scale).round() / scale;
		let metrics = skrifa::FontRef::from_index(&face.data, face.index).map_or_else(
			|error| {
				tracing::warn!(id = font, error = %error, "font metrics unavailable");
				FontMetrics {
					ascent: device_px(size * 0.8),
					descent: device_px(size * 0.2),
					extent: size,
					x_height: size * 0.5,
					cap_height: size * 0.7,
					underline_offset: size / 12.0,
					underline_thickness: size / 16.0,
					strikeout_position: size * 0.25,
					strikeout_thickness: size / 16.0,
					..FontMetrics::default()
				}
			},
			|font| {
				let m = font.metrics(Size::new(size), LocationRef::new(&instance.coords));
				let x_height = m
					.x_height
					.filter(|&height| height > 0.0)
					.unwrap_or(size * 0.5);
				let thickness = |t: f32| if t > 0.0 { t } else { size / 16.0 };
				FontMetrics {
					ascent: device_px(m.ascent),
					descent: device_px(-m.descent),
					line_gap: device_px(m.leading),
					extent: m.ascent - m.descent + m.leading,
					x_height,
					cap_height: m
						.cap_height
						.filter(|&height| height > 0.0)
						.unwrap_or(size * 0.7),
					underline_offset: m.underline.map_or(size / 12.0, |d| -d.offset),
					underline_thickness: m.underline.map_or(size / 16.0, |d| thickness(d.thickness)),
					strikeout_position: m.strikeout.map_or(x_height * 0.5, |d| d.offset),
					strikeout_thickness: m.strikeout.map_or(size / 16.0, |d| thickness(d.thickness)),
				}
			},
		);
		self.metrics.insert(key, metrics);
		metrics
	}

	/// Unrounded font-table metrics of the style's primary vector face.
	pub fn primary_vector_metrics(
		&mut self,
		style: &TextStyle,
		vector: VectorFontStyle<'_>,
	) -> FontMetrics {
		let id = self.primary_vector_instance(style, vector);
		self.vector_metrics(id, style.size)
	}

	/// Font-relative length metrics from the primary vector face, without glyph
	/// fallback.
	pub fn length_metrics(
		&mut self,
		style: &TextStyle,
		vector: VectorFontStyle<'_>,
	) -> FontLengthMetrics {
		let id = self.primary_vector_instance(style, vector);
		let instance = &self.fonts[id as usize];
		let face = &self.faces[instance.face as usize];
		let mut metrics = *self.vector_length_metrics.entry(id).or_insert_with(|| {
			let Ok(font) = FontRef::from_index(&face.data, face.index) else {
				return FontLengthMetrics::default();
			};
			let location = LocationRef::new(&instance.coords);
			let metrics = font.metrics(Size::unscaled(), location);
			let glyphs = font.glyph_metrics(Size::unscaled(), location);
			let charmap = font.charmap();
			let em = |value| value / face.upem;
			let advance = |ch| glyphs.advance_width(charmap.map(ch)?).map(em);
			let x_height =
				vector_x_height(&mut self.vector_x_heights, id, metrics.x_height, face.upem, || {
					x_outline_top(&charmap, &glyphs)
				});
			FontLengthMetrics {
				x_height:          Some(em(x_height)),
				zero_advance:      advance('0'),
				cap_height:        metrics.cap_height.map(em),
				water_advance:     advance('水'),
				line_height:       Some(em(metrics.ascent - metrics.descent + metrics.leading)),
				uses_optical_size: false,
			}
		});
		// Different requests can intern to the same instance, but only
		// automatic optical sizing can change its coordinates with font size.
		metrics.uses_optical_size = !vector.disable_optical_sizing
			&& face.opsz.is_some()
			&& !vector.variations.iter().any(|(tag, _)| tag == b"opsz");
		metrics
	}

	fn primary_vector_instance(&mut self, style: &TextStyle, vector: VectorFontStyle<'_>) -> u32 {
		let found = self.chain(style)[0];
		let found = self.vector_face(found, vector.width, style.italic);
		self.vector_instance(found, style.size, vector)
	}

	/// Unrounded font-table metrics of the exact instance returned by shaping.
	pub fn vector_metrics(&mut self, id: u32, size: f32) -> FontMetrics {
		let key = (id, size.to_bits());
		if let Some(metrics) = self.vector_metrics.get(&key) {
			return *metrics;
		}
		let instance = &self.fonts[id as usize];
		let face = &self.faces[instance.face as usize];
		let Ok(font) = FontRef::from_index(&face.data, face.index) else {
			return self.font_metrics(id, size);
		};
		let location = LocationRef::new(&instance.coords);
		let m = font.metrics(Size::unscaled(), location);
		let scale = size / f32::from(m.units_per_em);
		let ascent = m.ascent * scale;
		let descent = -m.descent * scale;
		let x_height = vector_x_height(&mut self.vector_x_heights, id, m.x_height, face.upem, || {
			x_outline_top(&font.charmap(), &font.glyph_metrics(Size::unscaled(), location))
		}) * scale;
		let thickness = |t: f32, fallback| if t > 0.0 { t * scale } else { fallback };
		let underline_thickness = m
			.underline
			.map_or(size / 16.0, |line| thickness(line.thickness, size / 16.0));
		let metrics = FontMetrics {
			ascent,
			descent,
			line_gap: m.leading * scale,
			extent: ascent + descent + m.leading * scale,
			x_height,
			cap_height: m.cap_height.map_or(ascent, |height| height * scale),
			underline_offset: m.underline.map_or(size / 9.0, |line| -line.offset * scale)
				- underline_thickness * 0.5,
			underline_thickness,
			strikeout_position: m
				.strikeout
				.map_or(x_height * 0.5, |line| line.offset * scale),
			strikeout_thickness: m
				.strikeout
				.map_or(underline_thickness, |line| thickness(line.thickness, underline_thickness)),
		};
		self.vector_metrics.insert(key, metrics);
		metrics
	}

	/// Instance of the first family of `style` that resolves to a face (CSS
	/// primary font).
	pub(crate) fn primary_font(&mut self, style: &TextStyle) -> u32 {
		let found = self.chain(style)[0];
		self.instance(found.face, found.weight, found.synthetic, style.size)
	}

	/// What `style` draws with when none of its families resolves: the
	/// system UI font, then the first registered face (with none registered,
	/// an installed face drawing Latin where the system UI font needs an
	/// alias: the portable backend's `latin`).
	fn last_resort(&mut self, style: &TextStyle) -> Resolved {
		if let Some(found) = self.resolve(&Family::SystemUi, style.weight, style.italic) {
			return found;
		}
		// Loading it makes it the first face.
		#[cfg(portable)]
		if self.faces.is_empty() {
			backend::latin(self);
		}
		let first = self
			.faces
			.first()
			.expect("no font resolves or is installed: register one with FontSystem::add_face_data");
		Resolved { face: 0, synthetic: style.italic && !first.italic, weight: style.weight }
	}

	/// Resolves every family of `style` into `chain` (unresolvable entries
	/// skipped); never empty.
	pub(crate) fn resolve_chain(&mut self, style: &TextStyle, chain: &mut Vec<Resolved>) {
		chain.clear();
		chain.extend_from_slice(self.chain(style));
	}

	/// Resolves installed/registered families in preference order, choosing
	/// genuine width variants within registered families for SVG vector text.
	pub(crate) fn resolve_vector_chain(
		&mut self,
		style: &TextStyle,
		width: f32,
		chain: &mut Vec<Resolved>,
	) {
		self.resolve_chain(style, chain);
		for face in chain {
			*face = self.vector_face(*face, width, style.italic);
		}
	}

	fn vector_face(&self, face: Resolved, width: f32, italic: bool) -> Resolved {
		let distance = |font: &Face| {
			let (min, max) = font.wdth.unwrap_or((font.width, font.width));
			let candidate = width.clamp(min, max);
			(
				(width <= 100.0 && candidate > width) || (width > 100.0 && candidate < width),
				(width - candidate).abs(),
			)
		};
		let primary = &self.faces[face.face as usize];
		if distance(primary) == (false, 0.0) {
			return face;
		}
		let Some(family) = self.families.values().find(|ids| ids.contains(&face.face)) else {
			return face;
		};
		let id = *family
			.iter()
			.min_by(|&&a, &&b| {
				let compare = |id| {
					let candidate: &Face = &self.faces[id as usize];
					(
						distance(candidate),
						candidate.italic != italic,
						weight_distance(candidate.weight, face.weight),
					)
				};
				compare(a)
					.partial_cmp(&compare(b))
					.unwrap_or(std::cmp::Ordering::Equal)
			})
			.expect("registered family has a matched face");
		let synthetic = italic && !self.faces[id as usize].italic;
		Resolved { face: id, synthetic, ..face }
	}

	/// Instantiates an actual `wdth` axis where supported (no synthetic
	/// scaling).
	pub(crate) fn vector_instance(
		&mut self,
		face: Resolved,
		size: f32,
		vector: VectorFontStyle<'_>,
	) -> u32 {
		self.instance_at_style(face.face, face.weight, face.synthetic, size, Some(vector))
	}

	/// [`Self::resolve_chain`] of `style`, memoized in [`Self::chains`]:
	/// every family resolved in order, duplicates dropped, else the
	/// [`Self::last_resort`]. Its first entry is the CSS primary font.
	fn chain(&mut self, style: &TextStyle) -> &[Resolved] {
		let generation = backend::installed_generation();
		if self.chains_generation != generation || self.chains.len() >= MAX_CHAINS {
			self.chains.clear();
			self.chains_generation = generation;
		}
		let weight = style.weight.to_bits();
		let hash = {
			let mut hasher = stencil_hash::hasher();
			style.families.hash(&mut hasher);
			weight.hash(&mut hasher);
			style.italic.hash(&mut hasher);
			style.unsynthesized.hash(&mut hasher);
			hasher.finish()
		};
		let same = |c: &Chain| {
			c.weight == weight
				&& c.italic == style.italic
				&& c.unsynthesized == style.unsynthesized
				&& c.families == style.families
		};
		let cached = self
			.chains
			.get(&hash)
			.and_then(|entries| entries.iter().position(same));
		let index = if let Some(index) = cached {
			index
		} else {
			let mut resolved: SmallVec<[Resolved; 4]> = SmallVec::new();
			for at in 0..style.families.len() {
				if let Some(found) = self.resolve_at(style, at)
					&& !resolved.contains(&found)
				{
					resolved.push(found);
				}
			}
			if resolved.is_empty() {
				resolved.push(self.last_resort(style));
			}
			let entries = self.chains.entry(hash).or_default();
			entries.push(Chain {
				families: style.families.clone(),
				weight,
				italic: style.italic,
				unsynthesized: style.unsynthesized,
				resolved,
			});
			entries.len() - 1
		};
		&self.chains[&hash][index].resolved
	}

	/// Face for the grapheme `cluster`: the first family in `chain` that maps
	/// its base character in the cluster's [`Presentation`] (color glyphs for
	/// emoji, outlines when VS15 asks for text) and every other character it
	/// needs; else the private-use fallback for a private-use base
	/// character, or the backend's cascade from the primary face for that
	/// presentation, when it suits the cluster better than the chain (a VS16
	/// heart takes the emoji font over a text font in the chain); else the
	/// best chain face; else the primary face (`.notdef`). A cascade face
	/// draws at the primary face's weight.
	pub(crate) fn face_for_cluster(
		&mut self,
		chain: &[Resolved],
		cluster: &str,
		italic: bool,
		variant: EmojiVariant,
	) -> Resolved {
		self.match_cluster(chain, cluster, italic, variant, false)
	}

	/// SVG uses the registered font collection for missing glyphs before falling
	/// through to the system cascade.
	pub(crate) fn face_for_vector_cluster(
		&mut self,
		chain: &[Resolved],
		cluster: &str,
		style: &TextStyle,
	) -> Resolved {
		self.match_cluster(chain, cluster, style.italic, style.emoji, true)
	}

	fn match_cluster(
		&mut self,
		chain: &[Resolved],
		cluster: &str,
		italic: bool,
		variant: EmojiVariant,
		vector: bool,
	) -> Resolved {
		let primary = chain[0];
		let Some(ch) = cluster.chars().next() else {
			return primary;
		};
		let (presentation, strict) = Presentation::of(cluster, variant);
		let mut best: Option<(Resolved, u8)> = None;
		for &found in chain {
			let Some(score) = self.suitability(found.face, cluster, presentation, strict) else {
				continue;
			};
			if score == 3 {
				return found;
			}
			if best.is_none_or(|(_, top)| score > top) {
				best = Some((found, score));
			}
		}
		// A chain face in the right presentation keeps the cluster even when
		// it lacks a combining character; the cascade is for presentation and
		// missing base characters.
		if let Some((found, score)) = best
			&& score >= 2
		{
			return found;
		}
		if vector
			&& !private_use(ch)
			&& let Some(face) = self.vector_fallback(primary.face, ch, presentation)
			&& self.suitability(face, cluster, presentation, strict) > best.map(|(_, score)| score)
		{
			let synthetic = italic && !self.faces[face as usize].italic;
			return Resolved { face, synthetic, weight: primary.weight };
		}
		if let Some(face) = self.fallback(primary.face, ch, presentation)
			&& self.suitability(face, cluster, presentation, strict) > best.map(|(_, score)| score)
		{
			let synthetic = italic && !self.faces[face as usize].italic;
			return Resolved { face, synthetic, weight: primary.weight };
		}
		best.map_or(primary, |(found, _)| found)
	}

	fn vector_fallback(
		&mut self,
		primary: FaceId,
		ch: char,
		presentation: Presentation,
	) -> Option<FaceId> {
		let key = (ch, primary, presentation);
		if let Some(found) = self.vector_fallbacks.get(&key) {
			return *found;
		}
		let base = &self.faces[primary as usize];
		let (width, italic, weight) = (base.width, base.italic, base.weight.0);
		let color = presentation == Presentation::Emoji;
		let mut best = None;
		for &id in &self.vector_faces {
			if id == primary {
				continue;
			}
			let face = &mut self.faces[id as usize];
			let score = (
				face.color != color,
				face.width != width,
				face.italic != italic,
				(weight - weight.clamp(face.weight.0, face.weight.1)).abs(),
			);
			if best.is_some_and(|(previous, _)| previous <= score) || face.glyph(ch) == 0 {
				continue;
			}
			best = Some((score, id));
			if score == (false, false, false, 0.0) {
				break;
			}
		}
		let found = best.map(|(_, face)| face);
		self.vector_fallbacks.insert(key, found);
		found
	}

	/// How well `face` suits `cluster` in `presentation`: none when it lacks
	/// the base character, else 2 when its glyphs suit that presentation
	/// (color for emoji, outlines for `strict` text, any for other text)
	/// plus 1 when it maps every other character that is not
	/// default-ignorable.
	fn suitability(
		&mut self,
		face: FaceId,
		cluster: &str,
		presentation: Presentation,
		strict: bool,
	) -> Option<u8> {
		let face = &mut self.faces[face as usize];
		let mut chars = cluster.chars();
		if face.glyph(chars.next()?) == 0 {
			return None;
		}
		// Emoji needs color glyphs. Text refuses them only when VS15 or
		// `font-variant-emoji: text` asks: a named color font keeps its letters
		// and text-default symbols, as in CSS family matching.
		let matches = match presentation {
			Presentation::Emoji => face.color,
			Presentation::Text => !face.color || !strict,
		};
		let covers = chars
			.filter(|&ch| !ignorable(ch))
			.all(|ch| face.glyph(ch) != 0);
		Some(u8::from(matches) * 2 + u8::from(covers))
	}

	/// Fallback face for `ch` in `presentation` after `primary`, cached: the
	/// private-use fallback for a private-use character it maps, else the
	/// backend's cascade.
	fn fallback(&mut self, primary: FaceId, ch: char, presentation: Presentation) -> Option<FaceId> {
		let key = (ch as u32, primary, presentation);
		if let Some(found) = self.fallbacks.get(&key) {
			return *found;
		}
		let found = self
			.symbols_for(ch)
			.or_else(|| backend::fallback(self, primary, ch, presentation));
		#[cfg(portable)]
		if found.is_none() {
			self.tell_missing(ch, presentation);
		}
		self.fallbacks.insert(key, found);
		found
	}

	/// Tells the [`Self::on_missing`] hook of `ch`, which no face draws in
	/// `presentation`, unless it was told already or need not be.
	#[cfg(portable)]
	fn tell_missing(&mut self, ch: char, presentation: Presentation) {
		let Some(hook) = &mut self.missing else {
			return;
		};
		if presentation == Presentation::Text
			&& !ch.is_control()
			&& !ignorable(ch)
			&& !private_use(ch)
			&& self.told.insert(ch)
		{
			hook(ch);
		}
	}

	/// The private-use fallback face ([`Self::add_private_use_fallback`])
	/// when `ch` is a private-use character it maps; loads the face on first
	/// use. `None` when no app registered one.
	fn symbols_for(&mut self, ch: char) -> Option<FaceId> {
		if !private_use(ch) {
			return None;
		}
		let id = match &self.symbols {
			Symbols::Face(id) => *id,
			Symbols::Unregistered | Symbols::Broken => return None,
			Symbols::Unloaded(data, index) => {
				let face = Face::new(
					data.clone(),
					*index,
					None,
					false,
					false,
					Some(false),
					FaceHandle::default(),
				);
				let face = match face {
					Ok(face) => face,
					Err(error) => {
						tracing::warn!(%error, "cannot parse the private-use fallback font");
						self.symbols = Symbols::Broken;
						return None;
					},
				};
				let id = self.push_face(face);
				self.symbols = Symbols::Face(id);
				id
			},
		};
		(self.faces[id as usize].glyph(ch) != 0).then_some(id)
	}

	/// [`Self::resolve`] for family `at` of `style`, at its weight and
	/// style; a family among the [`TextStyle::unsynthesized`] never
	/// synthesizes italic (its upright face draws as it is).
	fn resolve_at(&mut self, style: &TextStyle, at: usize) -> Option<Resolved> {
		let family = style.families.get(at)?;
		let found = self.resolve(family, style.weight, style.italic)?;
		Some(Resolved { synthetic: found.synthetic && at >= style.unsynthesized, ..found })
	}

	/// Resolves one family entry to a face, whether italic must be
	/// synthesized and the weight it draws at: registered families, then
	/// system fonts, then aliases, then a face name's family
	/// ([`Self::face_name`]).
	fn resolve(&mut self, family: &Family, weight: f32, italic: bool) -> Option<Resolved> {
		let at_weight = |(face, synthetic): (FaceId, bool)| Resolved { face, synthetic, weight };
		let found = match family {
			Family::SystemUi => self.system(SYSTEM_UI, weight, italic),
			Family::Monospace => self.system(SYSTEM_MONO, weight, italic),
			// The macOS family of the generic; elsewhere aliases decide.
			Family::Cursive if cfg!(coretext) => self.system(CURSIVE, weight, italic),
			Family::Cursive => None,
			Family::Named(name) => {
				let key = normalize_family(name);
				if let Some(ids) = self.families.get(&key) {
					return self.match_registered(ids, weight, italic).map(at_weight);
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
				return found
					.or_else(|| self.aliased(&Family::Named(key), weight, italic))
					.map(at_weight)
					.or_else(|| self.face_name(name, weight, italic));
			},
		};
		found
			.or_else(|| self.aliased(family, weight, italic))
			.map(at_weight)
	}

	/// Face name `name` (`JetBrainsMono Nerd Font Mono Light`, `Fira Code
	/// SemiBold`, `Iosevka-BoldItalic`: a family, then style words), which
	/// names no family itself: CSS matching in the family its leading words
	/// name (the longest that is registered or installed) at the weight its
	/// style words make of `weight` ([`named_weight`]), italic when they or
	/// `italic` say so. Kitty, fontconfig and CoreText take such names for
	/// the face; the family's other faces stay in reach, so a Light face
	/// name's bold text is Bold and its italic text Light Italic.
	fn face_name(&mut self, name: &str, weight: f32, italic: bool) -> Option<Resolved> {
		let installed = backend::installed_generation();
		let read = match self.face_names.get(name) {
			Some(Ok(read)) => read.clone(),
			Some(Err(missed)) if *missed == installed => return None,
			_ => {
				let read = self.read_face_name(name);
				self
					.face_names
					.insert(name.to_owned(), read.clone().ok_or(installed));
				read?
			},
		};
		let weight = read
			.weight
			.map_or(weight, |named| named_weight(named, weight));
		let italic = italic || read.italic;
		let found = if read.registered {
			let ids = self.families.get(&*read.family)?;
			self.match_registered(ids, weight, italic)
		} else {
			self.system(&read.family, weight, italic)
		}?;
		Some(Resolved { face: found.0, synthetic: found.1, weight })
	}

	/// How `name` reads as a face name ([`face_name_readings`]): the first
	/// reading whose family is registered or installed.
	fn read_face_name(&mut self, name: &str) -> Option<FaceName> {
		for (family, weight, italic) in face_name_readings(name) {
			let key = normalize_family(family);
			let (family, registered) = if self.families.contains_key(&key) {
				(key, true)
			} else if self
				.system(family, weight.unwrap_or(400.0), italic)
				.is_some()
			{
				(family.to_owned(), false)
			} else {
				continue;
			};
			return Some(FaceName { family: family.into(), registered, weight, italic });
		}
		None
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
		let installed = backend::installed_generation();
		match self.system.get(name).and_then(|entries| entries.get(&key)) {
			Some(Ok(found)) => return Some(*found),
			Some(Err(missed)) if *missed == installed => return None,
			_ => {},
		}
		let found = backend::system(self, name, weight, italic);
		if found.is_none() {
			tracing::debug!(family = name, weight, italic, "font family did not match");
		} else {
			tracing::debug!(family = name, weight, italic, face = ?found, "font family matched");
		}
		self
			.system
			.entry(name.to_owned())
			.or_default()
			.insert(key, found.ok_or(installed));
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
		self.instance_at_style(face, weight, synthetic_italic, size, None)
	}

	fn instance_at_style(
		&mut self,
		face: FaceId,
		weight: f32,
		synthetic_italic: bool,
		size: f32,
		vector: Option<VectorFontStyle<'_>>,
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
		let wdth = vector
			.zip(f.wdth)
			.map(|(style, (lo, hi))| style.width.clamp(lo, hi));
		let opsz = if vector.is_none_or(|style| !style.disable_optical_sizing) {
			f.opsz.map(|(lo, hi)| size.clamp(lo, hi))
		} else {
			None
		};
		let mut variations: SmallVec<[(Tag, f32); 3]> = SmallVec::new();
		variations.extend(wght.map(|w| (WGHT, w)));
		variations.extend(wdth.map(|w| (WDTH, w)));
		variations.extend(opsz.map(|o| (OPSZ, o)));
		let mut synthetic_italic = synthetic_italic;
		if let Some(style) = vector
			&& (style.italic || style.oblique.is_some() || !style.variations.is_empty())
			&& let Ok(font) = FontRef::from_index(&f.data, f.index)
		{
			let axes = font.axes();
			let mut set_axis = |tag, value: f32| {
				let Some(axis) = axes.get_by_tag(tag) else {
					return false;
				};
				let value = value.clamp(axis.min_value(), axis.max_value());
				if let Some((_, current)) = variations.iter_mut().find(|(axis, _)| *axis == tag) {
					*current = value;
				} else {
					variations.push((tag, value));
				}
				true
			};
			if style.italic {
				if set_axis(ITAL, 1.0) || set_axis(SLNT, -14.0) {
					synthetic_italic = false;
				}
			} else if let Some(angle) = style.oblique
				&& set_axis(SLNT, -angle)
			{
				synthetic_italic = false;
			}
			for &(tag, value) in style.variations {
				let tag = Tag::new(&tag);
				if set_axis(tag, value) && matches!(tag, ITAL | SLNT) {
					synthetic_italic = false;
				}
			}
		}
		variations.sort_unstable_by_key(|(tag, _)| *tag);
		let key = (
			face,
			synthetic_italic,
			variations
				.iter()
				.map(|&(tag, value)| (tag, value.to_bits()))
				.collect(),
		);
		if let Some(&id) = self.font_ids.get(&key) {
			return id;
		}
		let shaper = harfrust::FontRef::from_index(&f.data, f.index)
			.map(|font| {
				ShaperInstance::from_variations(
					&font,
					variations
						.iter()
						.map(|&(tag, value)| Variation { tag, value }),
				)
			})
			.inspect_err(|error| {
				tracing::warn!(id = face, error = %error, "font shaping instance unavailable");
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
			.inspect_err(|error| {
				tracing::warn!(id = face, error = %error, "font variation coordinates unavailable");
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

/// The first of `ids` in `font`'s `name` table, in English or else its
/// first language.
pub fn font_name(font: &skrifa::FontRef, ids: [StringId; 2]) -> Option<String> {
	ids.into_iter()
		.find_map(|id| font.localized_strings(id).english_or_first())
		.map(|name| name.to_string())
}

/// Collects font paths without following directory symlinks, so the caller can
/// sort them once.
fn collect_font_files(dir: &Path, paths: &mut Vec<PathBuf>) {
	let Ok(entries) = fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
			collect_font_files(&path, paths);
		} else if path
			.extension()
			.and_then(|ext| ext.to_str())
			.is_some_and(|ext| {
				["otf", "ttf", "otc", "ttc"]
					.iter()
					.any(|kind| ext.eq_ignore_ascii_case(kind))
			}) {
			paths.push(path);
		}
	}
}

/// CSS weights of the weight words face names end in, in [`family_key`]
/// form (`Semi Bold`, `semi-bold` and `SemiBold` are all `semibold`).
const WEIGHT_WORDS: [(&str, f32); 17] = [
	("thin", 100.0),
	("hairline", 100.0),
	("extralight", 200.0),
	("ultralight", 200.0),
	("light", 300.0),
	("regular", 400.0),
	("normal", 400.0),
	("book", 400.0),
	("roman", 400.0),
	("medium", 500.0),
	("semibold", 600.0),
	("demibold", 600.0),
	("bold", 700.0),
	("extrabold", 800.0),
	("ultrabold", 800.0),
	("black", 900.0),
	("heavy", 900.0),
];

/// The usual name of the weight nearest CSS `weight` (`Light`, `Bold`), empty
/// for normal (400).
fn weight_name(weight: f32) -> &'static str {
	const NAMES: [&str; 9] =
		["Thin", "ExtraLight", "Light", "", "Medium", "SemiBold", "Bold", "ExtraBold", "Black"];
	let at = (weight / 100.0).round().clamp(1.0, 9.0) as usize - 1;
	NAMES[at]
}

/// The weight (`None`: unnamed) and slant style words name, given in
/// [`family_key`] form: a weight word, `italic` or `oblique`, or a weight
/// word then one of those (`lightitalic`); `None` when they are no style.
fn face_style(key: &str) -> Option<(Option<f32>, bool)> {
	let (weight, italic) = match key
		.strip_suffix("italic")
		.or_else(|| key.strip_suffix("oblique"))
	{
		Some(rest) => (rest, true),
		None => (key, false),
	};
	if weight.is_empty() {
		return italic.then_some((None, true));
	}
	WEIGHT_WORDS
		.iter()
		.find(|(word, _)| *word == weight)
		.map(|&(_, value)| (Some(value), italic))
}

/// The readings of `name` as a face name: a family (as typed), then style
/// words ([`face_style`]) after a space, hyphen or underscore, with the
/// weight and slant they name; the longest family first, so
/// `X Mono Light` reads as family `X Mono` and not `X`.
fn face_name_readings(name: &str) -> impl Iterator<Item = (&str, Option<f32>, bool)> {
	let name = name.trim().trim_matches(['"', '\'']).trim();
	let separator = |c: char| c.is_whitespace() || matches!(c, '-' | '_');
	let mut starts: SmallVec<[usize; 8]> = SmallVec::new();
	let mut after_separator = false;
	for (at, c) in name.char_indices() {
		if separator(c) {
			after_separator = true;
		} else {
			if after_separator && at > 0 {
				starts.push(at);
			}
			after_separator = false;
		}
	}
	starts.into_iter().rev().filter_map(move |at| {
		let family = name[..at].trim_end_matches(separator);
		let (weight, italic) = face_style(&family_key(&name[at..]))?;
		(!family.is_empty()).then_some((family, weight, italic))
	})
}

/// The CSS weight text asked for at `requested` draws at in a face name's
/// family whose style words name weight `named`: the named face stands for
/// normal (400) text and other weights keep their distance from it, but
/// bold text never draws lighter than the bold asked for, so a Light face
/// name's bold is Bold (300 heavier would be `SemiBold`).
fn named_weight(named: f32, requested: f32) -> f32 {
	let shifted = (named + requested - 400.0).clamp(1.0, 1000.0);
	if requested >= 600.0 {
		shifted.max(requested)
	} else {
		shifted
	}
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
	for &[(x0, y0), (x1, y1)] in table.array_windows() {
		if x <= x1 {
			let t = f64::from((x - x0) / (x1 - x0));
			return y0 + (y1 - y0) * t;
		}
	}
	last.1
}

/// A face of an installed family as CSS font matching sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceStyle {
	/// CSS weight.
	pub weight: f32,
	/// Distance of its width from normal, in steps of the `OS/2` width class
	/// (5 is normal).
	pub width:  u16,
	/// Whether it is italic or oblique.
	pub italic: bool,
}

/// The face CSS font matching (CSS Fonts 4 §5.2: width closest to normal,
/// then style, then weight) picks among one installed family's `faces` for
/// `weight` and `italic`, plus whether italic must be synthesized because
/// no face of that width has the slope; `None` for no faces. Every backend
/// matches installed families' faces with it, not with the platform's own
/// matching, whose weight scales differ.
pub fn match_face<T>(
	faces: &[T],
	style: impl Fn(&T) -> FaceStyle,
	weight: f32,
	italic: bool,
) -> Option<(&T, bool)> {
	let width = faces.iter().map(|face| style(face).width).min()?;
	let at_width = |face: &&T| style(face).width == width;
	let has_style = faces
		.iter()
		.filter(at_width)
		.any(|face| style(face).italic == italic);
	faces
		.iter()
		.filter(at_width)
		.filter(|face| !has_style || style(face).italic == italic)
		.min_by(|a, b| {
			let (a, b) = (style(a).weight, style(b).weight);
			let (da, db) = (weight_distance((a, a), weight), weight_distance((b, b), weight));
			da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
		})
		.map(|face| (face, italic && !has_style))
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

#[cfg(test)]
mod tests {
	use harfrust::Tag;
	use skrifa::{FontRef, MetadataProvider, instance::Size, raw::TableProvider};

	use super::{
		Family, FontSystem, OPSZ, SLNT, TextStyle, VectorFontStyle, WGHT, face_name_readings,
		family_key,
	};
	use crate::{InlineItem, ParagraphStyle};

	/// The repository's test fonts.
	fn font_dir() -> &'static std::path::Path {
		std::path::Path::new("tests/fixtures")
	}

	#[test]
	fn face_names_read_as_their_family_then_style_words() {
		fn read(name: &str) -> Vec<(&str, Option<f32>, bool)> {
			face_name_readings(name).collect()
		}
		assert_eq!(read("JetBrainsMono Nerd Font Mono Light"), [(
			"JetBrainsMono Nerd Font Mono",
			Some(300.0),
			false
		)]);
		// The longest family first: `X Bold` may be a family of its own.
		assert_eq!(read("X Bold Italic"), [("X Bold", None, true), ("X", Some(700.0), true)]);
		assert_eq!(read("\"Fira Code Semi-Bold\""), [
			("Fira Code Semi", Some(700.0), false),
			("Fira Code", Some(600.0), false)
		]);
		assert_eq!(read("JetBrainsMonoNFM-LightItalic"), [("JetBrainsMonoNFM", Some(300.0), true)]);
		// No style words: no face name.
		assert!(read("JetBrainsMono Nerd Font Mono").is_empty());
		assert!(read("Light").is_empty());
	}

	#[test]
	fn face_names_pick_their_face_and_keep_the_family_s_others_in_reach() {
		let mut fonts = FontSystem::new();
		// Faces 0–4 one family's, at the weights and slants they register
		// for; face 5 a family whose name reads as one of its face names;
		// face 6 a variable family.
		for (family, file, weight, italic) in [
			("Test Mono", "IoskeleyMonoTerm-Regular.ttf", (300.0, 300.0), false),
			("Test Mono", "IoskeleyMonoTerm-Regular.ttf", (400.0, 400.0), false),
			("Test Mono", "IoskeleyMonoTerm-Medium.ttf", (700.0, 700.0), false),
			("Test Mono", "IoskeleyMonoTerm-Regular.ttf", (300.0, 300.0), true),
			("Test Mono", "IoskeleyMonoTerm-Regular.ttf", (400.0, 400.0), true),
			("Test Mono Black", "Excalifont-Regular.ttf", (400.0, 400.0), false),
			("Test Sans", "GeistVariable.ttf", (100.0, 900.0), false),
		] {
			fonts
				.add_face(family, &font_dir().join(file), weight, italic)
				.unwrap();
		}
		let mut face = |name: &str, weight: f32, italic: bool| {
			let families = vec![Family::Named(name.to_owned())];
			let style = TextStyle { families, weight, italic, ..TextStyle::default() };
			fonts
				.resolve_at(&style, 0)
				.map(|found| (found.face, found.weight))
		};
		// A family name as before.
		assert_eq!(face("Test Mono", 400.0, false), Some((1, 400.0)));
		assert_eq!(face("Test Mono", 700.0, false), Some((2, 700.0)));
		assert_eq!(face("Test Mono", 400.0, true), Some((4, 400.0)));
		// A Light face name: Light text, Bold bold text, Light Italic
		// italic text.
		assert_eq!(face("Test Mono Light", 400.0, false), Some((0, 300.0)));
		assert_eq!(face("Test Mono Light", 700.0, false), Some((2, 700.0)));
		assert_eq!(face("Test Mono Light", 400.0, true), Some((3, 300.0)));
		// A Bold face name's bold text asks for heavier still.
		assert_eq!(face("Test Mono Bold", 400.0, false), Some((2, 700.0)));
		assert_eq!(face("Test Mono Bold", 700.0, false), Some((2, 1000.0)));
		// Style words name the slant too, in any case and spelling.
		assert_eq!(face("test mono LIGHT italic", 400.0, false), Some((3, 300.0)));
		assert_eq!(face("Test Mono-LightItalic", 400.0, false), Some((3, 300.0)));
		assert_eq!(face("Test Mono Italic", 400.0, false), Some((4, 400.0)));
		// A family by that name wins over reading it as a face name.
		assert_eq!(face("Test Mono Black", 400.0, false), Some((5, 400.0)));
		// Neither a family nor a face name: unresolved, as before.
		assert_eq!(face("Test Mono Lite", 400.0, false), None);
		assert_eq!(face("No Such Mono Light", 400.0, false), None);
		// A variable face draws at the weight the face name names.
		let style = TextStyle {
			families: vec![Family::Named("Test Sans Light".to_owned())],
			..TextStyle::default()
		};
		let font = fonts.primary_font(&style);
		assert_eq!(fonts.fonts[font as usize].variations.as_slice(), [(WGHT, 300.0)]);
	}

	// Geist supplies the outlines and variation tables. Replace its one
	// design axis so the tests can inspect the requested coordinates without
	// relying on an installed font or adding another binary fixture.
	fn font_with_axis(tag: &[u8; 4], bounds: [i32; 3]) -> FontSystem {
		let mut data = include_bytes!("../tests/fixtures/GeistVariable.ttf").to_vec();
		let axis = {
			let font = FontRef::from_index(&data, 0).unwrap();
			let table = font.table_data(Tag::new(b"fvar")).unwrap().as_bytes();
			let offset = usize::from(u16::from_be_bytes([table[4], table[5]]));
			table.as_ptr() as usize - data.as_ptr() as usize + offset
		};
		assert_eq!(&data[axis..axis + 4], b"wght");
		data[axis..axis + 4].copy_from_slice(tag);
		let fixed = data[axis + 4..axis + 16].as_chunks_mut::<4>().0;
		for (fixed, value) in fixed.iter_mut().zip(bounds) {
			*fixed = (value << 16).to_be_bytes();
		}
		let mut fonts = FontSystem::new();
		fonts
			.add_face_data("SVG test face", data, (400.0, 400.0), false)
			.unwrap();
		fonts
	}

	#[test]
	fn vector_optical_size_uses_user_units_unless_disabled_or_overridden() {
		let mut fonts = font_with_axis(b"opsz", [8, 14, 32]);
		let vector = VectorFontStyle {
			width:                  100.0,
			italic:                 false,
			oblique:                None,
			variations:             &[],
			disable_optical_sizing: false,
		};
		let explicit = [(*b"opsz", 20.0)];
		let nominal = [(*b"opsz", 14.0)];
		for (size, vector, expected) in [
			(24.0, vector, Some(24.0)),
			(80.0, vector, Some(32.0)),
			(24.0, VectorFontStyle { variations: &explicit, ..vector }, Some(20.0)),
			(24.0, VectorFontStyle { disable_optical_sizing: true, ..vector }, None),
			(24.0, VectorFontStyle { variations: &nominal, ..vector }, Some(14.0)),
			(
				24.0,
				VectorFontStyle { disable_optical_sizing: true, variations: &explicit, ..vector },
				Some(20.0),
			),
		] {
			let id = fonts.instance_at_style(0, 400.0, false, size, Some(vector));
			let font = &fonts.fonts[id as usize];
			let actual = font
				.variations
				.iter()
				.find(|(tag, _)| *tag == OPSZ)
				.map(|&(_, value)| value);
			assert_eq!(actual, expected);
			if expected.is_none_or(|value| value == 14.0) {
				assert!(font.coords.iter().all(|&coord| coord == Default::default()));
			}
		}

		let style = TextStyle {
			families: vec![Family::Named("SVG test face".to_owned())],
			size: 24.0,
			..TextStyle::default()
		};
		let fixed_at_24 = [(*b"opsz", 24.0)];
		let manual = VectorFontStyle { variations: &fixed_at_24, ..vector };
		assert!(!fonts.length_metrics(&style, manual).uses_optical_size);
		assert!(fonts.length_metrics(&style, vector).uses_optical_size);
	}

	#[test]
	fn vector_x_height_uses_the_x_outline_when_os2_cannot_supply_it() {
		let mut data = include_bytes!("../tests/fixtures/GeistVariable.ttf").to_vec();
		let weight = 750.0;
		let (os2, em_ratio) = {
			let font = FontRef::from_index(&data, 0).unwrap();
			let os2 = font.table_data(Tag::new(b"OS/2")).unwrap().as_bytes();
			let offset = os2.as_ptr() as usize - data.as_ptr() as usize;
			let location = font.axes().location([(WGHT, weight)]);
			let x = font.charmap().map('x').unwrap();
			let bounds = font
				.glyph_metrics(Size::unscaled(), location.coords())
				.bounds(x)
				.unwrap();
			(offset, bounds.y_max / f32::from(font.head().unwrap().units_per_em()))
		};
		// OS/2 version 1 predates sxHeight. Leave the outlines and their
		// variation coordinates untouched.
		data[os2..os2 + 2].copy_from_slice(&1u16.to_be_bytes());
		let mut fonts = FontSystem::new();
		fonts
			.add_face_data("SVG test face", data, (100.0, 900.0), false)
			.unwrap();
		let style = TextStyle {
			families: vec![Family::Named("SVG test face".to_owned())],
			weight,
			size: 24.0,
			..TextStyle::default()
		};
		let vector = VectorFontStyle {
			width:                  100.0,
			italic:                 false,
			oblique:                None,
			variations:             &[],
			disable_optical_sizing: false,
		};
		let baseline = fonts.primary_vector_metrics(&style, vector);
		let length = fonts.length_metrics(&style, vector);
		assert!((baseline.x_height - em_ratio * style.size).abs() < 1e-5);
		assert_eq!(length.x_height, Some(em_ratio));
	}

	#[test]
	fn vector_oblique_clamps_negative_slant_and_does_not_synthesize_on_top() {
		let mut fonts = font_with_axis(b"slnt", [-10, 0, 0]);
		let oblique = VectorFontStyle {
			width:                  100.0,
			italic:                 false,
			oblique:                Some(14.0),
			variations:             &[],
			disable_optical_sizing: false,
		};
		let italic = VectorFontStyle { italic: true, oblique: None, ..oblique };
		for (style, expected) in [
			(oblique, -10.0),
			(italic, -10.0),
			(VectorFontStyle { oblique: Some(6.0), ..oblique }, -6.0),
		] {
			let id = fonts.instance_at_style(0, 400.0, true, 24.0, Some(style));
			let font = &fonts.fonts[id as usize];
			assert_eq!(font.variations.as_slice(), [(SLNT, expected)]);
			assert!(!font.synthetic_italic);
		}
	}

	#[test]
	fn resolved_chains_follow_registrations_and_aliases() {
		let mut fonts = FontSystem::new();
		let mono = font_dir().join("IoskeleyMonoTerm-Regular.ttf");
		fonts
			.add_face("Test Mono", &mono, (400.0, 400.0), false)
			.unwrap();
		let style = TextStyle {
			families: vec![
				Family::Named("Qqq Late Family".to_owned()),
				Family::Named("Test Mono".to_owned()),
			],
			..TextStyle::default()
		};
		let mut chain = Vec::new();
		fonts.resolve_chain(&style, &mut chain);
		assert_eq!(chain.iter().map(|r| r.face).collect::<Vec<_>>(), [0]);
		// A family registered after the chain was resolved joins it.
		let geist = font_dir().join("GeistVariable.ttf");
		fonts
			.add_face("Qqq Late Family", &geist, (100.0, 900.0), false)
			.unwrap();
		fonts.resolve_chain(&style, &mut chain);
		assert_eq!(chain.iter().map(|r| r.face).collect::<Vec<_>>(), [1, 0]);
		// So does an alias added after.
		let aliased = TextStyle {
			families: vec![Family::Named("Qqq Alias Family".to_owned())],
			..TextStyle::default()
		};
		fonts.resolve_chain(&aliased, &mut chain);
		assert_ne!(chain[0].face, 1, "unresolved: the last resort");
		fonts.alias(Family::Named("Qqq Alias Family".to_owned()), "Qqq Late Family");
		fonts.resolve_chain(&aliased, &mut chain);
		assert_eq!(chain.iter().map(|r| r.face).collect::<Vec<_>>(), [1]);
	}

	#[test]
	fn family_key_ignores_case_spacing_and_separators() {
		let key = family_key("JetBrainsMono Nerd Font");
		assert_eq!(family_key("JetBrains Mono Nerd Font"), key);
		assert_eq!(family_key("\"jetbrains-mono_nerd font\""), key);
		assert_eq!(family_key("JetBrainsMonoNerdFont"), key);
		assert_ne!(family_key("JetBrains Mono NL Nerd Font"), key);
		assert_eq!(family_key("ÉCOLE Mono"), family_key("école mono"));
	}

	#[test]
	fn unsynthesized_families_decide_italic_per_glyph() {
		let dir = std::path::Path::new("tests/fixtures");
		let mut fonts = FontSystem::new();
		// Face 0 upright only; face 1 Geist standing in for a real italic
		// face; face 2 the grid's upright-only family.
		for (family, file, weight, italic) in [
			("Excalifont", "Excalifont-Regular.ttf", (400.0, 400.0), false),
			("Slanted", "GeistVariable.ttf", (100.0, 900.0), true),
			("Ioskeley Mono Term", "IoskeleyMonoTerm-Regular.ttf", (400.0, 400.0), false),
		] {
			fonts
				.add_face(family, &dir.join(file), weight, italic)
				.unwrap();
		}
		// `a` in Excalifont, `§` only in Slanted, the powerline arrow only
		// in Ioskeley Mono.
		let mut drawn = |unsynthesized: usize| {
			let style = TextStyle {
				families: ["Excalifont", "Slanted", "Ioskeley Mono Term"]
					.map(|name| Family::Named(name.to_owned()))
					.to_vec(),
				italic: true,
				unsynthesized,
				..TextStyle::default()
			};
			let item = InlineItem::Text { text: "a§\u{e0b0}".to_owned(), style, span: 0 };
			let para = crate::layout(&mut fonts, &[item], None, &ParagraphStyle::default());
			para.lines[0]
				.runs
				.iter()
				.map(|run| {
					let font = &fonts.fonts[run.font as usize];
					(font.face, font.synthetic_italic)
				})
				.collect::<Vec<_>>()
		};
		// The two leading families draw their own faces unslanted (the
		// later one its real italic); the grid's family after them slants
		// its fallback glyph.
		assert_eq!(drawn(2), [(0, false), (1, false), (2, true)]);
		// Every family synthesizing: the upright-only one slants too.
		assert_eq!(drawn(0), [(0, true), (1, false), (2, true)]);
	}
}
