//! Pure-Rust backend: no system fonts, cascade fallback over the registered
//! faces, advances from skrifa and skrifa outlines filled by tiny-skia.

use harfrust::font::{BuiltinFontFuncs, FontFuncs};
use rustc_hash::FxHashMap;
use skrifa::{
	GlyphId, MetadataProvider,
	instance::{LocationRef, Size},
	metrics::GlyphMetrics,
	outline::{DrawSettings, OutlinePen},
};
use stencil_color::Rgb8;
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

use super::{MAX_EDGE, PAD, SKEW};
use crate::{
	fonts::{Face, FaceId, FontInstance, FontSystem, SizedFont},
	raster::{FontSmoothing, GlyphBitmap, GlyphMask},
};

/// Per-face state; empty because faces are read straight from their bytes.
#[derive(Default)]
pub struct FaceHandle;

/// Per-size state; empty because outlines are scaled when drawn.
#[derive(Default)]
pub struct SizedHandle;

/// No installed families: generic families resolve through
/// [`FontSystem::alias`] instead.
pub const fn system(
	_fonts: &mut FontSystem,
	_name: &str,
	_weight: f32,
	_italic: bool,
) -> Option<(FaceId, bool)> {
	None
}

/// First registered face other than `primary` that maps `ch`.
pub fn fallback(fonts: &mut FontSystem, primary: FaceId, ch: char) -> Option<FaceId> {
	(0..)
		.zip(&mut fonts.faces)
		.find_map(|(id, face): (FaceId, &mut Face)| {
			(id != primary && face.glyph(ch) != 0).then_some(id)
		})
}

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

/// The coverage mask for `smoothing`: always antialiased, since Chrome honors
/// `-webkit-font-smoothing` on macOS only.
pub const fn glyph_mask(_smoothing: FontSmoothing, _rgb: Rgb8) -> GlyphMask {
	GlyphMask::Antialiased
}

/// Rasterizes `glyph` of `sized` (an instance `font` of `face`) at x-subpixel
/// `bin` as unhinted anti-aliased coverage; color glyphs draw their monochrome
/// outline. `_mask` is always [`GlyphMask::Antialiased`] here (see
/// [`glyph_mask`]). `None` when the outline fails to draw or is too large.
#[expect(
	clippy::needless_pass_by_ref_mut,
	reason = "shared backend signature; CoreText caches its font handles here"
)]
pub fn rasterize(
	face: &mut Face,
	font: &FontInstance,
	sized: &mut SizedFont,
	glyph: u16,
	bin: u8,
	_mask: GlyphMask,
) -> Option<GlyphBitmap> {
	let font_ref = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
	let Some(outline) = font_ref.outline_glyphs().get(GlyphId::from(glyph)) else {
		return Some(GlyphBitmap::default());
	};
	let mut pen = PathPen(PathBuilder::new());
	let settings = DrawSettings::unhinted(Size::new(sized.px), LocationRef::new(&font.coords));
	outline.draw(settings, &mut pen).ok()?;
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
	let mut mask = Mask::new(width, height)?;
	let origin = Transform::from_translate(-left as f32, -top as f32);
	mask.fill_path(&path, FillRule::Winding, true, origin);
	Some(crop(mask.data(), width as usize, left as i32, -top as i32))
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
