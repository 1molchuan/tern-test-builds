//! Typesets SVG text with the host's shaping, fallback, and positioned
//! outlines.

use std::sync::{Arc, LazyLock, OnceLock};

use parking_lot::Mutex;
use stencil_color::PremulRgba8;
use stencil_math::{Affine2, Rect};
use stencil_path::PathSink;
use stencil_svg::{
	Font, FontFamily, FontStretch, FontStyle, ImageKind, Pixels, RasterImage, TextFlow,
	TypesetGlyph, TypesetMetrics, TypesetSpan, Typesetter, text::ColorGlyph,
	units::FontLengthMetrics,
};
use stencil_text::{
	Family, FontMetrics, FontRegistrations, FontSystem, GlyphBitmap, TextStyle, VectorColorBounds,
	VectorFontStyle,
};

/// Shares the host's fonts and generic family mappings with SVG text workers.
#[derive(Clone)]
pub struct SvgFonts(Arc<Bridge>);

/// Replays font registrations on first use, then keeps the glyph instance IDs
/// and caches alive.
struct Worker {
	registrations: FontRegistrations,
	fonts:         OnceLock<Mutex<FontSystem>>,
}

impl Worker {
	fn fonts(&self) -> &Mutex<FontSystem> {
		self.fonts.get_or_init(|| {
			let _span = tracing::debug_span!("svg_fonts").entered();
			Mutex::new(self.registrations.font_system())
		})
	}
}

/// A typesetter's generic family overrides share their underlying font worker.
#[derive(Clone)]
struct Bridge {
	worker:   Arc<Worker>,
	generics: Vec<(Family, Family)>,
	fallback: Option<Family>,
}

impl SvgFonts {
	/// Returns the SVG fonts for a host registry, reusing them until its
	/// registrations change.
	pub fn of(fonts: &mut FontSystem) -> Self {
		fonts.derived(|registrations| {
			Self::new(Worker { registrations: registrations.clone(), fonts: OnceLock::new() })
		})
	}

	/// Uses an already prepared font system as the worker for SVG text.
	pub fn from_system(fonts: FontSystem) -> Self {
		Self::new(Worker {
			registrations: FontRegistrations::default(),
			fonts:         OnceLock::from(Mutex::new(fonts)),
		})
	}

	fn new(worker: Worker) -> Self {
		Self(Arc::new(Bridge { worker: Arc::new(worker), generics: Vec::new(), fallback: None }))
	}

	/// Overrides a CSS generic family for SVG text without changing the host's
	/// font lookup.
	pub fn with_generic(mut self, generic: &str, family: &str) -> Self {
		let generics = &mut Arc::make_mut(&mut self.0).generics;
		let generic = Family::from_name(generic);
		let family = Family::from_name(family);
		if let Some((_, mapped)) = generics.iter_mut().find(|(name, _)| *name == generic) {
			*mapped = family;
		} else {
			generics.push((generic, family));
		}
		self
	}

	/// Tries the given family after every family requested by the SVG.
	pub fn with_fallback(mut self, family: &str) -> Self {
		Arc::make_mut(&mut self.0).fallback = Some(Family::from_name(family));
		self
	}

	/// Shares a typesetter that prepares its worker only when a document needs
	/// its fonts.
	pub fn typesetter(&self) -> Arc<dyn Typesetter> {
		self.0.clone()
	}

	/// Shapes SVG glyphs directly with a live font system, leaving layout
	/// spacing to SVG.
	pub fn shape_text(
		fonts: &mut FontSystem,
		text: &str,
		spans: &[TypesetSpan<'_>],
		flow: TextFlow,
		out: &mut Vec<TypesetGlyph>,
	) {
		shape_text(fonts, &[], None, text, spans, flow, out);
	}

	/// Reads unrounded vector metrics for the live font system's primary or
	/// shaped face.
	pub fn text_metrics(
		fonts: &mut FontSystem,
		face: Option<u32>,
		font: &Font,
		size: f32,
	) -> TypesetMetrics {
		text_metrics(match face {
			Some(face) => fonts.vector_metrics(face, size),
			None => {
				fonts.primary_vector_metrics(&text_style(font, size, &[], None), vector_style(font))
			},
		})
	}

	/// Checks whether markup may need a typesetter, conservatively including
	/// SVGZ without inflating it.
	pub fn needs_fonts(markup: &[u8]) -> bool {
		if markup.starts_with(&[0x1f, 0x8b]) {
			return true;
		}
		let mut number = false;
		let mut base64 = false;
		markup.iter().enumerate().any(|(at, &byte)| {
			if base64 {
				if !matches!(byte, b'"' | b'\'' | b')' | b'<') {
					return false;
				}
				base64 = false;
			}
			let rest = &markup[at + 1..];
			match byte {
				b'<' => {
					number = false;
					let end = rest
						.iter()
						.position(|&b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'<'))
						.unwrap_or(rest.len());
					rest[..end].rsplit(|&b| b == b':').next() == Some(b"text".as_slice())
				},
				b'0'..=b'9' | b'.' if number => {
					let Some(len) = (match rest.first().map(u8::to_ascii_lowercase) {
						Some(b'c')
							if rest
								.get(..3)
								.is_some_and(|s| s.eq_ignore_ascii_case(b"cap")) =>
						{
							Some(3)
						},
						Some(b'c' | b'e' | b'i' | b'l') => rest.get(..2).and_then(|s| {
							let unit = [s[0].to_ascii_lowercase(), s[1].to_ascii_lowercase()];
							matches!(&unit, b"ch" | b"ex" | b"ic" | b"lh").then_some(2)
						}),
						Some(b'r')
							if rest
								.get(..3)
								.is_some_and(|s| s.eq_ignore_ascii_case(b"rlh")) =>
						{
							Some(3)
						},
						_ => None,
					}) else {
						return false;
					};
					rest.get(len).is_some_and(|b| {
						b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b',' | b')' | b';')
					})
				},
				b';'
					if rest
						.get(..7)
						.is_some_and(|s| s.eq_ignore_ascii_case(b"base64,")) =>
				{
					number = false;
					base64 = true;
					false
				},
				b'+' | b'-' | b'e' | b'E' if number => false,
				_ => {
					// Require a delimiter before the number as well, so that
					// a matching suffix in base64 image data stays inert.
					number = byte.is_ascii_whitespace()
						|| matches!(byte, b'"' | b'\'' | b',' | b'(' | b':' | b';' | b'=');
					false
				},
			}
		})
	}
}

/// Supplies the system-font typesetter when an SVG caller has no host registry.
pub fn system_typesetter() -> Arc<dyn Typesetter> {
	static FONTS: LazyLock<SvgFonts> = LazyLock::new(|| SvgFonts::from_system(FontSystem::new()));
	FONTS.typesetter()
}

fn text_style(
	font: &Font,
	size: f32,
	generics: &[(Family, Family)],
	fallback: Option<&Family>,
) -> TextStyle {
	let map = |name| {
		let family = Family::from_name(name);
		generics
			.iter()
			.find(|(generic, _)| *generic == family)
			.map_or(family, |(_, mapped)| mapped.clone())
	};
	let families = font
		.families
		.iter()
		.map(|family| {
			map(match family {
				FontFamily::Serif => "serif",
				FontFamily::SansSerif => "sans-serif",
				FontFamily::Cursive => "cursive",
				FontFamily::Fantasy => "fantasy",
				FontFamily::Monospace => "monospace",
				FontFamily::Named(name) => name,
			})
		})
		.chain(fallback.cloned())
		.chain(std::iter::once_with(|| map("serif")))
		.collect();
	TextStyle {
		families,
		size,
		weight: f32::from(font.weight.0),
		italic: font.style != FontStyle::Normal,
		..TextStyle::default()
	}
}

fn vector_style(font: &Font) -> VectorFontStyle<'_> {
	VectorFontStyle {
		width:                  font.stretch_percent.unwrap_or_else(|| width(font.stretch)),
		italic:                 font.style == FontStyle::Italic,
		oblique:                (font.style == FontStyle::Oblique).then_some(14.0),
		variations:             font.variations.as_deref().unwrap_or_default(),
		disable_optical_sizing: font.disable_optical_sizing,
	}
}

const fn width(stretch: FontStretch) -> f32 {
	match stretch {
		FontStretch::UltraCondensed => 50.0,
		FontStretch::ExtraCondensed => 62.5,
		FontStretch::Condensed => 75.0,
		FontStretch::SemiCondensed => 87.5,
		FontStretch::Normal => 100.0,
		FontStretch::SemiExpanded => 112.5,
		FontStretch::Expanded => 125.0,
		FontStretch::ExtraExpanded => 150.0,
		FontStretch::UltraExpanded => 200.0,
	}
}

fn shape_text(
	fonts: &mut FontSystem,
	generics: &[(Family, Family)],
	fallback: Option<&Family>,
	text: &str,
	spans: &[TypesetSpan<'_>],
	flow: TextFlow,
	out: &mut Vec<TypesetGlyph>,
) {
	let styles: Vec<_> = spans
		.iter()
		.map(|span| {
			let mut style = text_style(span.font, span.size, generics, fallback);
			style.letter_spacing = if span.letter_spacing == 0.0 { 0.0 } else { 1.0 };
			style.small_caps = span.small_caps;
			(span.range.clone(), style, vector_style(span.font))
		})
		.collect();
	fonts.shape_vector_line(text, &styles, flow.rtl, flow.vertical, |span, face, upright, glyph| {
		out.push(TypesetGlyph {
			span: span as u32,
			cluster: glyph.cluster,
			face,
			glyph: glyph.glyph,
			x: glyph.x_offset,
			y: glyph.y_offset,
			advance: glyph.advance,
			upright,
		});
	});
}

fn glyph_bounds(bitmap: &GlyphBitmap, scale: f32) -> Rect {
	Rect::new(
		bitmap.left as f32 * scale,
		-(bitmap.top as f32) * scale,
		bitmap.width as f32 * scale,
		bitmap.height as f32 * scale,
	)
}

fn glyph_pixels(bitmap: GlyphBitmap) -> Pixels {
	Pixels {
		width:  bitmap.width,
		height: bitmap.height,
		data:   PremulRgba8::vec_from_bytes(bitmap.data),
	}
}

fn encode_glyph(pixels: &Pixels) -> Vec<u8> {
	let straight: Vec<_> = pixels
		.data
		.iter()
		.map(|pixel| pixel.unpremultiply())
		.collect();
	let mut encoded = Vec::new();
	if let Err(error) =
		stencil_image::encode_png(pixels.width, pixels.height, &straight, &mut encoded)
	{
		tracing::debug!(%error, "cannot encode OpenType color glyph");
		encoded.clear();
	}
	encoded
}

fn text_metrics(metrics: FontMetrics) -> TypesetMetrics {
	TypesetMetrics {
		ascent:              metrics.ascent,
		descent:             metrics.descent,
		x_height:            metrics.x_height,
		cap_height:          metrics.cap_height,
		underline_position:  metrics.underline_position(),
		underline_thickness: metrics.underline_thickness,
		strikeout_position:  metrics.strikeout_position,
		strikeout_thickness: metrics.strikeout_thickness,
	}
}

impl Typesetter for Bridge {
	fn typeset(
		&self,
		text: &str,
		spans: &[TypesetSpan<'_>],
		flow: TextFlow,
		out: &mut Vec<TypesetGlyph>,
	) {
		shape_text(
			&mut self.worker.fonts().lock(),
			&self.generics,
			self.fallback.as_ref(),
			text,
			spans,
			flow,
			out,
		);
	}

	fn metrics(&self, face: Option<u32>, font: &Font, size: f32) -> TypesetMetrics {
		let mut fonts = self.worker.fonts().lock();
		text_metrics(if let Some(face) = face {
			fonts.vector_metrics(face, size)
		} else {
			let style = text_style(font, size, &self.generics, self.fallback.as_ref());
			fonts.primary_vector_metrics(&style, vector_style(font))
		})
	}

	fn length_metrics(&self, font: &Font, size: f32) -> FontLengthMetrics {
		let style = text_style(font, size, &self.generics, self.fallback.as_ref());
		let metrics = self
			.worker
			.fonts()
			.lock()
			.length_metrics(&style, vector_style(font));
		FontLengthMetrics {
			x_height:          metrics.x_height,
			zero_advance:      metrics.zero_advance,
			cap_height:        metrics.cap_height,
			water_advance:     metrics.water_advance,
			line_height:       metrics.line_height,
			uses_optical_size: metrics.uses_optical_size,
		}
	}

	fn has_color(&self, face: u32) -> bool {
		self.worker.fonts().lock().vector_face_has_color(face)
	}

	fn color_glyph(&self, face: u32, glyph: u16, size: f32) -> Option<ColorGlyph> {
		let mut fonts = self.worker.fonts().lock();
		if let Some(layers) = fonts.vector_color_layers(face, glyph, size) {
			return Some(ColorGlyph::Layers(layers));
		}
		// Prefer a higher-resolution bitmap for small SVG glyphs, which can
		// subsequently be drawn at any scale or in a rotated glyph frame.
		let resolution = size.clamp(64.0, 512.0);
		let VectorColorBounds { origin: [x, y], size: pixels } =
			fonts.vector_color_bounds(face, glyph, resolution)?;
		if pixels.contains(&0) {
			return Some(ColorGlyph::Layers(Vec::new()));
		}
		let scale = size / resolution;
		let bounds = Rect::new(
			x as f32 * scale,
			y as f32 * scale,
			pixels[0] as f32 * scale,
			pixels[1] as f32 * scale,
		);
		let worker = Arc::clone(&self.worker);
		let origin = bounds.origin();
		let image = RasterImage::from_glyph(
			pixels,
			move || {
				let bitmap = worker
					.fonts()
					.lock()
					.vector_color_bitmap(face, glyph, resolution)?;
				if bitmap.width == 0 || bitmap.height == 0 {
					return None;
				}
				let crop = glyph_bounds(&bitmap, scale).translate(-origin.x, -origin.y);
				Some((glyph_pixels(bitmap), crop))
			},
			encode_glyph,
		);
		Some(ColorGlyph::Image { image: ImageKind::Raster(Arc::new(image)), bounds })
	}

	fn outline(
		&self,
		face: u32,
		glyph: u16,
		size: f32,
		placement: Affine2,
		sink: &mut dyn PathSink,
	) {
		self
			.worker
			.fonts()
			.lock()
			.outline_glyph(face, glyph, size, placement, sink);
	}
}
