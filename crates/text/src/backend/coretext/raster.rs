//! CoreText glyph rasterization with the setup of Skia's `SkScalerContext_Mac`
//! and `SkTypeface_Mac::onFilterRec`, as Blink configures them per
//! `-webkit-font-smoothing` (`font_platform_data_mac.mm`):
//!
//! - `antialiased`: `Edging::kAntiAlias` with hinting off, an A8 mask of
//!   CoreGraphics' undilated antialiased coverage (255 − G), no pre-blend.
//! - `auto`: `Edging::kSubpixelAntiAlias` with hinting on. Without LCD text
//!   (current macOS) Skia draws with CoreGraphics font smoothing (dilated
//!   stems), undoes CG's 2.0 coverage gamma per channel (`v² / 255`), reduces
//!   to A8 by luminance and applies the mask gamma pre-blend (sRGB, contrast
//!   0) for the text color's luminance halved.
//! - `none`: `Edging::kAlias`, a 1-bit mask of aliased CoreGraphics output.

use std::{
	ptr::{self, NonNull},
	sync::LazyLock,
};

use objc2_core_foundation::{CFRetained, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
	CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
	CGTextDrawingMode,
};
use objc2_core_text::{CTFont, CTFontOrientation, CTFontUIFontType};

use super::{Cf, derive};
use crate::{
	backend::{MAX_EDGE, PAD, SKEW},
	fonts::{Face, FontInstance, SizedFont},
	raster::{FontSmoothing, GlyphBitmap, GlyphMask},
};

/// What CoreGraphics font smoothing does on this system
/// (`SkCTFontSmoothBehavior`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SmoothBehavior {
	/// Smoothing changes nothing (disabled by the user).
	None,
	/// Grayscale smoothing: stems dilate (macOS 10.14+).
	Some,
	/// LCD subpixel smoothing (color fringes).
	Subpixel,
}

/// Probes CoreGraphics like `SkCTFontGetSmoothBehavior`: the same glyph drawn
/// white on black with and without smoothing, compared pixel by pixel.
static SMOOTH_BEHAVIOR: LazyLock<SmoothBehavior> = LazyLock::new(|| {
	// SAFETY: plain constructor; `None` selects the current system language.
	let font = unsafe { CTFont::new_ui_font_for_language(CTFontUIFontType::System, 16.0, None) };
	let Some(font) = font else {
		return SmoothBehavior::None;
	};
	let mut glyph = 0u16;
	let ch = u16::from(b'H');
	// SAFETY: one character and one glyph slot, both live for the call.
	let found =
		unsafe { font.glyphs_for_characters(NonNull::from(&ch), NonNull::from(&mut glyph), 1) };
	if !found {
		return SmoothBehavior::None;
	}
	let (Some(plain), Some(smooth)) = (probe(&font, glyph, false), probe(&font, glyph, true)) else {
		return SmoothBehavior::None;
	};
	let mut behavior = SmoothBehavior::None;
	for (a, b) in plain
		.as_chunks::<4>()
		.0
		.iter()
		.zip(smooth.as_chunks::<4>().0)
	{
		if b[0] != b[1] || b[0] != b[2] {
			return SmoothBehavior::Subpixel;
		}
		if a != b {
			behavior = SmoothBehavior::Some;
		}
	}
	behavior
});

/// Side of the smoothing probe bitmap.
const PROBE: usize = 16;

/// Draws `glyph` white on black into a `PROBE`² BGRX bitmap.
fn probe(font: &CTFont, glyph: u16, smooth: bool) -> Option<Vec<u8>> {
	let mut pixels = vec![0u8; PROBE * PROBE * 4];
	let space = CGColorSpace::new_device_rgb()?;
	let info = CGImageAlphaInfo::NoneSkipFirst.0 | CGImageByteOrderInfo::Order32Little.0;
	// SAFETY: `pixels` holds `PROBE * PROBE * 4` bytes and outlives the
	// context, which is dropped at the end of this function.
	let context = unsafe {
		CGBitmapContextCreate(
			pixels.as_mut_ptr().cast(),
			PROBE,
			PROBE,
			8,
			PROBE * 4,
			Some(&space),
			info,
		)
	}?;
	let c = Some(&*context);
	CGContext::set_should_smooth_fonts(c, smooth);
	CGContext::set_should_antialias(c, true);
	CGContext::set_text_drawing_mode(c, CGTextDrawingMode::Fill);
	CGContext::set_gray_fill_color(c, 1.0, 1.0);
	let origin = CGPoint::new(0.0, 3.0);
	// SAFETY: one glyph and one position, both live for the call.
	unsafe { font.draw_glyphs(NonNull::from(&glyph), NonNull::from(&origin), 1, &context) };
	drop(context);
	Some(pixels)
}

/// The coverage mask Skia produces for `smoothing` with text color `rgb`.
pub fn glyph_mask(smoothing: FontSmoothing, rgb: [u8; 3]) -> GlyphMask {
	match smoothing {
		FontSmoothing::Antialiased => GlyphMask::Antialiased,
		FontSmoothing::None => GlyphMask::Aliased,
		FontSmoothing::Auto => match *SMOOTH_BEHAVIOR {
			// Hinting drops to none: plain antialiased coverage, no pre-blend.
			SmoothBehavior::None => GlyphMask::Antialiased,
			SmoothBehavior::Some => GlyphMask::Smoothed(gamma_table(rgb, 1, 2)),
			SmoothBehavior::Subpixel => GlyphMask::Smoothed(gamma_table(rgb, 3, 4)),
		},
	}
}

/// Snaps a channel to the 3 luminance bits of `SkMaskGamma` and scales it back
/// to `0..=255` (`CanonicalColor`).
const fn canonical(c: u32) -> u32 {
	let base = (c >> 5) << 5;
	base | (base >> 3) | (base >> 6)
}

/// Skia's A8 luminance (`SkComputeLuminance`).
const fn luminance(r: u32, g: u32, b: u32) -> u32 {
	(r * 54 + g * 183 + b * 19) >> 8
}

/// Index of the mask gamma table Skia pre-blends with for text color `rgb`:
/// the canonical color (`MakeRecAndEffects`), scaled by `num / den` and
/// re-canonicalized (`onFilterRec`), reduced to a canonical gray
/// (`PreprocessRec` for A8), then its top 3 bits (`preBlend`).
fn gamma_table(rgb: [u8; 3], num: u32, den: u32) -> u8 {
	let [r, g, b] = rgb.map(|c| canonical(canonical(u32::from(c)) * num / den));
	(canonical(luminance(r, g, b)) >> 5) as u8
}

/// sRGB transfer to linear (`SkSRGBColorSpaceLuminance::toLuma`).
fn to_linear(v: f32) -> f32 {
	if v <= 0.040_45 {
		v / 12.92
	} else {
		((v + 0.055) / 1.055).powf(2.4)
	}
}

/// Linear to sRGB transfer (`SkSRGBColorSpaceLuminance::fromLuma`).
fn from_linear(v: f32) -> f32 {
	if v <= 0.003_130_8 {
		v * 12.92
	} else {
		1.055 * v.powf(1.0 / 2.4) - 0.055
	}
}

/// Skia's mask gamma pre-blend tables for the 8 canonical luminances
/// (`SkTMaskGamma_build_correcting_lut` with sRGB gamma and contrast 0): each
/// maps coverage so a gamma-space blend of the text luminance over its
/// guessed opposite background matches a linear-space blend.
static GAMMA_TABLES: LazyLock<[[u8; 256]; 8]> = LazyLock::new(|| {
	let mut tables = [[0u8; 256]; 8];
	for (index, table) in (0u32..).zip(&mut tables) {
		let src = canonical(index << 5) as f32 / 255.0;
		let dst = 1.0 - src;
		let (lin_src, lin_dst) = (to_linear(src), to_linear(dst));
		for (i, out) in (0u8..=255).zip(table.iter_mut()) {
			let a = f32::from(i) / 255.0;
			let v = if (src - dst).abs() < 1.0 / 256.0 {
				a
			} else {
				let blended = from_linear(lin_src * a + (1.0 - a) * lin_dst);
				(blended - dst) / (src - dst)
			};
			*out = (255.0 * v + 0.5).floor().clamp(0.0, 255.0) as u8;
		}
	}
	tables
});

/// Undoes CoreGraphics' 2.0 smoothing gamma on a channel of the black-on-white
/// bitmap (`gLinearCoverageFromCGLCDValue`).
const fn linear_cg(v: u8) -> u32 {
	let v = v as u32;
	(v * v + 128) / 255
}

/// Rasterizes `glyph` of `sized` (an instance `font` of `face`) at x-subpixel
/// `bin` with coverage `mask`; `None` when CoreText fails or the glyph is too
/// large.
pub fn rasterize(
	face: &mut Face,
	font: &FontInstance,
	sized: &mut SizedFont,
	glyph: u16,
	bin: u8,
	mask: GlyphMask,
) -> Option<GlyphBitmap> {
	let skew = font.synthetic_italic;
	if sized.platform.0.is_none() {
		let base = face.platform.base(&face.data)?;
		let matrix =
			CGAffineTransform { a: 1.0, b: 0.0, c: f64::from(SKEW), d: 1.0, tx: 0.0, ty: 0.0 };
		let ct = derive(base, f64::from(sized.px), skew.then_some(&matrix), &font.variations);
		sized.platform.0 = Some(Cf(ct));
	}
	let ct = sized.platform.0.as_deref()?;
	let mask = if face.color {
		Mask::Color
	} else {
		match mask {
			GlyphMask::Antialiased => Mask::Antialiased,
			GlyphMask::Aliased => Mask::Aliased,
			GlyphMask::Smoothed(table) => Mask::Smoothed(&GAMMA_TABLES[usize::from(table & 7)]),
		}
	};
	raster_glyph(ct, glyph, bin, skew, mask)
}

/// Output format of one glyph raster.
#[derive(Clone, Copy)]
enum Mask {
	/// A8, antialiased without smoothing.
	Antialiased,
	/// A8 of aliased output (0 or 255).
	Aliased,
	/// A8 of smoothed output through a mask gamma table.
	Smoothed(&'static [u8; 256]),
	/// Premultiplied RGBA of a color glyph.
	Color,
}

impl Mask {
	/// Coverage (alpha for color glyphs) of one BGRX/BGRA pixel; A8 masks
	/// come from black-on-white bitmaps.
	const fn coverage(self, p: &[u8]) -> u8 {
		match self {
			Self::Color => p[3],
			Self::Antialiased => 255 - p[1],
			// `cgpixels_to_bits`: ink where the blue byte is below half.
			Self::Aliased => {
				if p[0] < 128 {
					255
				} else {
					0
				}
			},
			Self::Smoothed(table) => {
				let lum =
					luminance(255 - linear_cg(p[2]), 255 - linear_cg(p[1]), 255 - linear_cg(p[0]));
				table[lum as usize]
			},
		}
	}
}

/// Creates a BGRX (BGRA premultiplied when `color`) bitmap context over
/// `pixels`.
///
/// # Safety
///
/// `pixels` must hold `width * height * 4` bytes and outlive the context.
unsafe fn bitmap_context(
	pixels: &mut [u8],
	width: usize,
	height: usize,
	color: bool,
) -> Option<CFRetained<CGContext>> {
	let space = CGColorSpace::new_device_rgb()?;
	let alpha = if color {
		CGImageAlphaInfo::PremultipliedFirst
	} else {
		CGImageAlphaInfo::NoneSkipFirst
	};
	let info = alpha.0 | CGImageByteOrderInfo::Order32Little.0;
	// SAFETY: the caller guarantees the buffer size and lifetime.
	unsafe {
		CGBitmapContextCreate(
			pixels.as_mut_ptr().cast(),
			width,
			height,
			8,
			width * 4,
			Some(&space),
			info,
		)
	}
}

/// Draws one glyph into a CoreGraphics bitmap and crops it to its ink.
fn raster_glyph(font: &CTFont, glyph: u16, bin: u8, skew: bool, mask: Mask) -> Option<GlyphBitmap> {
	let color = matches!(mask, Mask::Color);
	// SAFETY: `glyph` is a valid single-element buffer; a null rect array is
	// allowed.
	let bounds = unsafe {
		font.bounding_rects_for_glyphs(
			CTFontOrientation::Horizontal,
			NonNull::from(&glyph),
			ptr::null_mut(),
			1,
		)
	};
	if !(bounds.size.width > 0.0 && bounds.size.height > 0.0) {
		return Some(GlyphBitmap { color, ..GlyphBitmap::default() });
	}
	let (mut x0, mut x1) = (bounds.origin.x, bounds.origin.x + bounds.size.width);
	let (y0, y1) = (bounds.origin.y, bounds.origin.y + bounds.size.height);
	if skew {
		let skew = f64::from(SKEW);
		x0 += (skew * y0).min(0.0);
		x1 += (skew * y1).max(0.0);
	}
	let left = (x0 - PAD).floor();
	let right = (x1 + PAD + 1.0).ceil();
	let bottom = (y0 - PAD).floor();
	let top = (y1 + PAD).ceil();
	if right - left > MAX_EDGE || top - bottom > MAX_EDGE {
		return None;
	}
	let (width, height) = ((right - left) as usize, (top - bottom) as usize);
	let mut pixels = vec![0u8; width * height * 4];
	{
		// SAFETY: `pixels` holds `width * height * 4` bytes and outlives the
		// context, which is dropped at the end of this block.
		let context = unsafe { bitmap_context(&mut pixels, width, height, color) }?;
		let c = Some(&*context);
		if !color {
			CGContext::set_rgb_fill_color(c, 1.0, 1.0, 1.0, 1.0);
			CGContext::fill_rect(
				c,
				CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width as f64, height as f64)),
			);
		}
		let smooth = matches!(mask, Mask::Smoothed(_));
		CGContext::set_allows_font_smoothing(c, smooth);
		CGContext::set_should_smooth_fonts(c, smooth);
		let antialias = !matches!(mask, Mask::Aliased);
		CGContext::set_allows_antialiasing(c, antialias);
		CGContext::set_should_antialias(c, antialias);
		CGContext::set_allows_font_subpixel_positioning(c, true);
		CGContext::set_should_subpixel_position_fonts(c, true);
		CGContext::set_allows_font_subpixel_quantization(c, false);
		CGContext::set_should_subpixel_quantize_fonts(c, false);
		CGContext::set_text_drawing_mode(c, CGTextDrawingMode::Fill);
		CGContext::set_rgb_fill_color(c, 0.0, 0.0, 0.0, 1.0);
		CGContext::set_text_matrix(c, CGAffineTransform {
			a:  1.0,
			b:  0.0,
			c:  0.0,
			d:  1.0,
			tx: 0.0,
			ty: 0.0,
		});
		let origin = CGPoint::new(-left + f64::from(bin) * 0.25, -bottom);
		// SAFETY: one glyph and one position, both live for the call.
		unsafe { font.draw_glyphs(NonNull::from(&glyph), NonNull::from(&origin), 1, &context) };
	}
	Some(crop(&pixels, width, height, left as i32, top as i32, mask))
}

/// Converts BGRX/BGRA pixels to A8 coverage per `mask` or to RGBA and crops
/// to the rows and columns with ink.
fn crop(
	pixels: &[u8],
	width: usize,
	height: usize,
	left: i32,
	top: i32,
	mask: Mask,
) -> GlyphBitmap {
	let color = matches!(mask, Mask::Color);
	let value = |x: usize, y: usize| mask.coverage(&pixels[(y * width + x) * 4..][..4]);
	let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
	for y in 0..height {
		for x in 0..width {
			if value(x, y) != 0 {
				x0 = x0.min(x);
				x1 = x1.max(x + 1);
				y0 = y0.min(y);
				y1 = y1.max(y + 1);
			}
		}
	}
	if x0 >= x1 {
		return GlyphBitmap { color, ..GlyphBitmap::default() };
	}
	let (w, h) = (x1 - x0, y1 - y0);
	let mut data = Vec::with_capacity(w * h * if color { 4 } else { 1 });
	for y in y0..y1 {
		for x in x0..x1 {
			if color {
				let p = &pixels[(y * width + x) * 4..][..4];
				data.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
			} else {
				data.push(value(x, y));
			}
		}
	}
	GlyphBitmap {
		width: w as u32,
		height: h as u32,
		left: left + x0 as i32,
		top: top - y0 as i32,
		data,
		color,
	}
}
