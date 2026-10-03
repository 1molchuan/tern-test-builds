//! Pure-Rust backend: installed fonts from the platform's font directories
//! ([`system`]), cascade fallback over the registered then the installed
//! faces, advances from skrifa, skrifa outlines filled by tiny-skia and color
//! glyphs (COLR, embedded bitmaps, SVG) painted by [`color`].
//!
//! Outlines rasterize like Chrome's text on Linux: hinted for fontconfig's
//! default `hintslight` (Skia's `kSlight`, FreeType's `FT_LOAD_TARGET_LIGHT`),
//! so horizontal stems, x-height and baseline snap to whole pixels vertically
//! while x and the advances stay linear (glyphs keep their subpixel bins and
//! layout), and pre-blended for the text luminance with Chrome's Linux mask
//! gamma.

mod color;
mod system;

use std::sync::LazyLock;

use harfrust::font::{BuiltinFontFuncs, FontFuncs};
use rustc_hash::FxHashMap;
use skrifa::{
	GlyphId, MetadataProvider,
	instance::{LocationRef, Size},
	metrics::GlyphMetrics,
	outline::{
		DrawError, DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions,
		OutlineGlyphCollection, OutlineGlyphFormat, OutlinePen, SmoothMode, Target,
	},
};
use stencil_color::Rgb8;
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

pub use self::system::{Installed, fallback, installed_generation, system};
use super::{MAX_EDGE, PAD, SKEW};
use crate::{
	fonts::{Face, FontInstance, SizedFont},
	raster::{DeviceGamma, FontSmoothing, GlyphBitmap, GlyphMask, gamma_table, mask_gamma_tables},
};

/// Per-face state: faces are read straight from their bytes, plus the
/// hinting engine and the parsed SVG documents every size of the face
/// shares.
#[derive(Default)]
pub struct FaceHandle {
	/// The light target's engine (with the autohinter's per-glyph styles),
	/// chosen when the face is first hinted.
	engine: Option<Engine>,
	/// OpenType SVG documents parsed so far.
	svg:    color::SvgDocs,
}

/// Per-size state: the hinter, created on the first raster.
#[derive(Default)]
pub struct SizedHandle {
	/// Set by the first raster; an error when the face cannot be hinted (its
	/// outlines then draw unhinted).
	hinter: Option<Result<HintingInstance, DrawError>>,
}

/// FreeType's light target: vertical-only grid fitting with outlines kept at
/// their linear x, like Skia's `kSlight` (which also keeps linear metrics).
const LIGHT: Target = Target::Smooth {
	mode:                    SmoothMode::Light,
	symmetric_rendering:     true,
	preserve_linear_metrics: true,
};

/// Glyph advances of one font instance at one size, in 16.16 px, from
/// skrifa's unhinted metrics with HVAR deltas at full precision.
pub struct Advances {
	/// Size in CSS px.
	size:   f32,
	/// Glyph → advance in 16.16 px.
	glyphs: FxHashMap<u32, i32>,
}

impl Advances {
	/// Advances of `font` (an instance of `face`) at `size` CSS px.
	#[expect(
		clippy::unnecessary_wraps,
		reason = "matches the CoreText backend, whose face load can fail"
	)]
	pub fn new(_face: &mut Face, _font: &FontInstance, size: f32) -> Option<Self> {
		Some(Self { size, glyphs: FxHashMap::default() })
	}

	/// harfrust callbacks reading advances of `font` from `face`'s bytes.
	pub fn funcs<'a>(&'a mut self, face: &'a Face, font: &'a FontInstance) -> AdvanceFuncs<'a> {
		let metrics = skrifa::FontRef::from_index(&face.data, face.index)
			.expect("face bytes parsed when the face was loaded")
			.glyph_metrics(Size::new(self.size), LocationRef::new(&font.coords));
		AdvanceFuncs { metrics, glyphs: &mut self.glyphs }
	}
}

/// [`Advances`] as harfrust font callbacks, converted to HarfBuzz positions
/// with Blink's truncating cast (`SkScalarToHarfBuzzPosition`).
pub struct AdvanceFuncs<'a> {
	/// Scaled metrics at the instance's variation position.
	metrics: GlyphMetrics<'a>,
	/// Glyph → advance in 16.16 px.
	glyphs:  &'a mut FxHashMap<u32, i32>,
}

impl FontFuncs for AdvanceFuncs<'_> {
	fn advance_width(&mut self, _builtin: &BuiltinFontFuncs, glyph: harfrust::GlyphId) -> i32 {
		let metrics = &self.metrics;
		let id = glyph.to_u32();
		*self.glyphs.entry(id).or_insert_with(|| {
			let advance = metrics.advance_width(GlyphId::new(id)).unwrap_or_default();
			(advance * 65536.0) as i32
		})
	}
}

/// Chrome's mask gamma on Linux (`SK_GAMMA_EXPONENT=1.2`,
/// `SK_GAMMA_CONTRAST=0.2`).
static PRE_BLEND: LazyLock<[[u8; 256]; 8]> =
	LazyLock::new(|| mask_gamma_tables(DeviceGamma::Power(1.2), 0.2));

/// The coverage mask for text color `rgb`: antialiased coverage pre-blended
/// for its luminance like Chrome's A8 text on Linux. `smoothing` is ignored,
/// since Chrome honors `-webkit-font-smoothing` on macOS only.
pub fn glyph_mask(_smoothing: FontSmoothing, rgb: Rgb8) -> GlyphMask {
	GlyphMask::PreBlended(gamma_table(rgb, 1, 1))
}

/// Rasterizes `glyph` of `sized` (an instance `font` of `face`) at x-subpixel
/// `bin` as light-hinted anti-aliased coverage, mapped through Chrome's Linux
/// mask gamma for [`GlyphMask::PreBlended`] (the masks [`glyph_mask`] never
/// selects keep plain coverage). Color glyphs of color faces paint in RGBA
/// ([`color::rasterize`]); the rest draw their outline. `None` when the
/// outline fails to draw or is too large.
pub fn rasterize(
	face: &mut Face,
	font: &FontInstance,
	sized: &mut SizedFont,
	glyph: u16,
	bin: u8,
	mask: GlyphMask,
) -> Option<GlyphBitmap> {
	if face.color
		&& let Some(bitmap) = color::rasterize(face, font, sized.px, glyph, bin)
	{
		return Some(bitmap);
	}
	let font_ref = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
	let outlines = font_ref.outline_glyphs();
	let Some(outline) = outlines.get(GlyphId::from(glyph)) else {
		return Some(GlyphBitmap::default());
	};
	let hinter = sized
		.platform
		.hinter
		.get_or_insert_with(|| light_hinter(&mut face.platform, &outlines, font, sized.px))
		.as_ref()
		.ok();
	let mut pen = PathPen(PathBuilder::new());
	// A glyph the hinter fails on draws as designed.
	if hinter.is_none_or(|hinter| {
		outline
			.draw(DrawSettings::hinted(hinter, false), &mut pen)
			.is_err()
	}) {
		pen = PathPen(PathBuilder::new());
		let settings = DrawSettings::unhinted(Size::new(sized.px), LocationRef::new(&font.coords));
		outline.draw(settings, &mut pen).ok()?;
	}
	// Glyph space is y-up and device rows run down; synthetic italic shears x
	// by the glyph-space y, and the bin shifts right in quarter pixels.
	let skew = if font.synthetic_italic { SKEW } else { 0.0 };
	let transform = Transform::from_row(1.0, 0.0, skew, -1.0, f32::from(bin) * 0.25, 0.0);
	let Some(path) = pen.0.finish().and_then(|path| path.transform(transform)) else {
		return Some(GlyphBitmap::default());
	};
	let bounds = path.bounds();
	let left = (f64::from(bounds.left()) - PAD).floor();
	let right = (f64::from(bounds.right()) + PAD).ceil();
	let top = (f64::from(bounds.top()) - PAD).floor();
	let bottom = (f64::from(bounds.bottom()) + PAD).ceil();
	if right - left > MAX_EDGE || bottom - top > MAX_EDGE {
		return None;
	}
	let (width, height) = ((right - left) as u32, (bottom - top) as u32);
	let mut coverage = Mask::new(width, height)?;
	let origin = Transform::from_translate(-left as f32, -top as f32);
	coverage.fill_path(&path, FillRule::Winding, true, origin);
	let mut bitmap = crop(coverage.data(), width as usize, left as i32, -top as i32);
	if let GlyphMask::PreBlended(table) = mask {
		let table = &PRE_BLEND[usize::from(table & 7)];
		for c in &mut bitmap.data {
			*c = table[usize::from(*c)];
		}
	}
	Some(bitmap)
}

/// The light hinter for `font` at `px` device px, with the engine FreeType
/// picks for `FT_LOAD_TARGET_LIGHT` (cached in `face`): the PostScript
/// hinter for CFF outlines and the TrueType interpreter for "tricky" fonts,
/// whose outlines only come out right through their instructions; the
/// autohinter for everything else, TrueType instructions or not, since the
/// TrueType driver does not hint lightly. Fails when the font's hinting
/// programs do.
fn light_hinter(
	face: &mut FaceHandle,
	outlines: &OutlineGlyphCollection<'_>,
	font: &FontInstance,
	px: f32,
) -> Result<HintingInstance, DrawError> {
	let engine = face.engine.get_or_insert_with(|| {
		let postscript =
			matches!(outlines.format(), Some(OutlineGlyphFormat::Cff | OutlineGlyphFormat::Cff2));
		if postscript || outlines.require_interpreter() {
			Engine::Interpreter
		} else {
			Engine::Auto(Some(GlyphStyles::new(outlines)))
		}
	});
	let options = HintingOptions { engine: engine.clone(), target: LIGHT };
	HintingInstance::new(outlines, Size::new(px), LocationRef::new(&font.coords), options)
		.inspect_err(|error| {
			tracing::warn!(error = %error, size = px, "font hinting unavailable");
		})
}

/// skrifa outline commands collected into a tiny-skia path.
struct PathPen(PathBuilder);

impl OutlinePen for PathPen {
	fn move_to(&mut self, x: f32, y: f32) {
		self.0.move_to(x, y);
	}

	fn line_to(&mut self, x: f32, y: f32) {
		self.0.line_to(x, y);
	}

	fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
		self.0.quad_to(cx0, cy0, x, y);
	}

	fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
		self.0.cubic_to(cx0, cy0, cx1, cy1, x, y);
	}

	fn close(&mut self) {
		self.0.close();
	}
}

/// Crops A8 `coverage` (`width` bytes per row, top-left at `left`/`top` with
/// `top` positive up) to the rows and columns with ink.
fn crop(coverage: &[u8], width: usize, left: i32, top: i32) -> GlyphBitmap {
	let (mut x0, mut y0, mut x1, mut y1) = (width, usize::MAX, 0, 0);
	for (y, row) in coverage.chunks_exact(width).enumerate() {
		if let Some(first) = row.iter().position(|&c| c != 0) {
			let last = row.iter().rposition(|&c| c != 0).unwrap_or(first);
			x0 = x0.min(first);
			x1 = x1.max(last + 1);
			y0 = y0.min(y);
			y1 = y + 1;
		}
	}
	if x0 >= x1 {
		return GlyphBitmap::default();
	}
	let mut data = Vec::with_capacity((x1 - x0) * (y1 - y0));
	for row in coverage.chunks_exact(width).take(y1).skip(y0) {
		data.extend_from_slice(&row[x0..x1]);
	}
	GlyphBitmap {
		width: (x1 - x0) as u32,
		height: (y1 - y0) as u32,
		left: left + x0 as i32,
		top: top - y0 as i32,
		data,
		color: false,
	}
}
