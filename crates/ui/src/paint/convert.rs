//! Conversions from computed CSS values to [`gfx`] primitives: colors, corner
//! radii, shadows, filters, blend modes and overflow/visibility predicates.

use crate::{
	ComputedStyle,
	css::{self, Keyword, Property, Value},
	gfx, style, text,
};

/// A CSS color as a gfx color (both straight-alpha sRGB).
pub const fn color(c: css::Color) -> gfx::Color {
	gfx::Color::new(c.r, c.g, c.b, c.a)
}

/// A color property of `style` with `currentcolor` resolved.
pub fn prop_color(style: &ComputedStyle, p: Property) -> gfx::Color {
	color(style.color(p))
}

/// The glyph coverage mask for text styled by `style` and filled with
/// `paint`. The fill's luminance picks the font-smoothing pre-blend like
/// Skia's `ComputeLuminanceColor`: a solid color's channels, or the plain
/// average of a gradient's stops (`SkGradientBaseShader::asLuminanceColor`).
pub fn glyph_mask(style: &ComputedStyle, paint: &gfx::Paint) -> text::GlyphMask {
	let rgb = match paint {
		gfx::Paint::Solid(c) => [c.r, c.g, c.b],
		gfx::Paint::Linear(gfx::LinearGradient { stops, .. })
		| gfx::Paint::Radial(gfx::RadialGradient { stops, .. }) => {
			let n = stops.len().max(1) as f32;
			stops.iter().fold([0.0; 3], |sum, s| {
				[sum[0] + s.color.r / n, sum[1] + s.color.g / n, sum[2] + s.color.b / n]
			})
		},
	};
	let rgb = rgb.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
	text::GlyphMask::new(style::font_smoothing(style), rgb)
}

/// Border radii of a `w`×`h` border box: percentages resolve against the box
/// size (horizontal against the width, vertical against the height) and the
/// result is clamped so adjacent corners never overlap.
pub fn radii(style: &ComputedStyle, w: f32, h: f32) -> gfx::Radii {
	let cw = style.length_context(w);
	let ch = style.length_context(h);
	let corner = |p: Property| match style.get(p) {
		Value::Radius(rx, ry) => [rx.resolve(&cw), ry.resolve(&ch)],
		Value::Length(l) => [l.resolve(&cw), l.resolve(&ch)],
		_ => [0.0, 0.0],
	};
	let radii = gfx::Radii {
		tl: corner(Property::BorderTopLeftRadius),
		tr: corner(Property::BorderTopRightRadius),
		br: corner(Property::BorderBottomRightRadius),
		bl: corner(Property::BorderBottomLeftRadius),
	};
	if radii.is_zero() {
		return gfx::Radii::ZERO;
	}
	radii.clamped(&gfx::Rect::new(0.0, 0.0, w, h))
}

/// A `box-shadow` entry in px (`currentcolor` resolved against `style`).
pub fn shadow(style: &ComputedStyle, s: &css::Shadow) -> gfx::Shadow {
	let cx = style.length_context(0.0);
	gfx::Shadow {
		offset: [s.x.resolve(&cx), s.y.resolve(&cx)],
		blur:   s.blur.resolve(&cx).max(0.0),
		spread: s.spread.resolve(&cx),
		color:  s
			.color
			.map_or_else(|| prop_color(style, Property::Color), color),
		inset:  s.inset,
	}
}

/// The `box-shadow` list of `style` (front to back).
pub fn shadows(style: &ComputedStyle) -> &[css::Shadow] {
	match style.get(Property::BoxShadow) {
		Value::Shadows(list) => list,
		_ => &[],
	}
}

/// How far outside the border box outer shadows can paint.
pub fn shadow_extent(style: &ComputedStyle, w: f32, h: f32) -> gfx::Rect {
	let mut r = gfx::Rect::new(0.0, 0.0, w, h);
	for s in shadows(style) {
		if s.inset {
			continue;
		}
		let s = shadow(style, s);
		if s.color.a <= 0.0 {
			continue;
		}
		let grow = s.blur * 1.5 + s.spread;
		r = r.union(
			&gfx::Rect::new(0.0, 0.0, w, h)
				.translate(s.offset[0], s.offset[1])
				.outset(grow),
		);
	}
	r
}

/// The filter functions of `p` (`filter` / `backdrop-filter`).
pub fn filter_list(style: &ComputedStyle, p: Property) -> &[css::FilterFn] {
	match style.get(p) {
		Value::Filters(list) => list,
		_ => &[],
	}
}

/// Converts a filter list into `out`, dropping identity steps and unsupported
/// functions. `url(#id)` references resolve through `lens` (ids without `#`).
pub fn filters(
	style: &ComputedStyle,
	list: &[css::FilterFn],
	lens: &dyn Fn(&str) -> Option<gfx::Filter>,
	out: &mut Vec<gfx::Filter>,
) {
	let cx = style.length_context(0.0);
	for f in list {
		let step = match f {
			css::FilterFn::Blur(r) => {
				let r = r.resolve(&cx);
				(r > 0.0).then_some(gfx::Filter::Blur(r))
			},
			css::FilterFn::Brightness(v) => {
				((*v - 1.0).abs() > 1e-4).then_some(gfx::Filter::Brightness(*v))
			},
			css::FilterFn::Saturate(v) => {
				((*v - 1.0).abs() > 1e-4).then_some(gfx::Filter::Saturate(*v))
			},
			css::FilterFn::Opacity(v) => ((*v - 1.0).abs() > 1e-4).then_some(gfx::Filter::Opacity(*v)),
			css::FilterFn::Grayscale(v) => {
				(*v > 0.0).then_some(gfx::Filter::Saturate(1.0 - v.min(1.0)))
			},
			css::FilterFn::DropShadow(s) => {
				let s = shadow(style, s);
				(s.color.a > 0.0).then_some(gfx::Filter::DropShadow {
					offset: s.offset,
					sigma:  s.blur,
					color:  s.color,
				})
			},
			css::FilterFn::Url(id) => lens(id.trim_start_matches('#')),
			css::FilterFn::Contrast(_)
			| css::FilterFn::HueRotate(_)
			| css::FilterFn::Invert(_)
			| css::FilterFn::Sepia(_) => None,
		};
		out.extend(step);
	}
}

/// Whether a filter list has any non-identity step (so it needs a layer).
pub fn has_filters(style: &ComputedStyle, p: Property) -> bool {
	let cx = style.length_context(0.0);
	filter_list(style, p).iter().any(|f| match f {
		css::FilterFn::Blur(r) => r.resolve(&cx) > 0.0,
		css::FilterFn::Brightness(v) | css::FilterFn::Saturate(v) | css::FilterFn::Opacity(v) => {
			(*v - 1.0).abs() > 1e-4
		},
		css::FilterFn::Grayscale(v) => *v > 0.0,
		css::FilterFn::DropShadow(_) | css::FilterFn::Url(_) => true,
		css::FilterFn::Contrast(_)
		| css::FilterFn::HueRotate(_)
		| css::FilterFn::Invert(_)
		| css::FilterFn::Sepia(_) => false,
	})
}

/// Extra room a filter list needs around its content (blur and drop-shadow
/// spill).
pub fn filter_margin(style: &ComputedStyle) -> f32 {
	let cx = style.length_context(0.0);
	filter_list(style, Property::Filter)
		.iter()
		.map(|f| match f {
			css::FilterFn::Blur(r) => r.resolve(&cx) * 3.0,
			css::FilterFn::DropShadow(s) => {
				let s = shadow(style, s);
				s.blur * 3.0 + s.offset[0].abs().max(s.offset[1].abs())
			},
			_ => 0.0,
		})
		.sum()
}

/// `mix-blend-mode` (unsupported modes composite normally).
pub fn blend(style: &ComputedStyle) -> gfx::BlendMode {
	match style.keyword(Property::MixBlendMode) {
		Some(Keyword::Multiply) => gfx::BlendMode::Multiply,
		Some(Keyword::Screen) => gfx::BlendMode::Screen,
		_ => gfx::BlendMode::Normal,
	}
}

/// `opacity` as a number in `0..=1`.
pub fn opacity(style: &ComputedStyle) -> f32 {
	style
		.number(Property::Opacity)
		.unwrap_or(1.0)
		.clamp(0.0, 1.0)
}

/// Whether an overflow keyword clips content.
const fn clips(k: Option<Keyword>) -> bool {
	matches!(k, Some(Keyword::Hidden | Keyword::Auto | Keyword::Scroll | Keyword::Clip))
}

/// Whether an overflow keyword makes a scroll container.
const fn scrolls(k: Option<Keyword>) -> bool {
	matches!(k, Some(Keyword::Auto | Keyword::Scroll))
}

/// Overflow clipping per axis `[x, y]`.
pub fn overflow_clip(style: &ComputedStyle) -> [bool; 2] {
	[clips(style.keyword(Property::OverflowX)), clips(style.keyword(Property::OverflowY))]
}

/// Scrollable axes `[x, y]`.
pub fn overflow_scroll(style: &ComputedStyle) -> [bool; 2] {
	[scrolls(style.keyword(Property::OverflowX)), scrolls(style.keyword(Property::OverflowY))]
}

/// `visibility: hidden | collapse`.
pub fn hidden(style: &ComputedStyle) -> bool {
	matches!(style.keyword(Property::Visibility), Some(Keyword::Hidden | Keyword::Collapse))
}

/// `pointer-events: none`.
pub fn no_pointer(style: &ComputedStyle) -> bool {
	style.is(Property::PointerEvents, Keyword::None)
}

/// `display: none`.
pub fn display_none(style: &ComputedStyle) -> bool {
	style.is(Property::Display, Keyword::None)
}

/// Whether `will-change` names any of `names`.
pub fn will_change(style: &ComputedStyle, names: &[&str]) -> bool {
	match style.get(Property::WillChange) {
		Value::Idents(list) => list.iter().any(|i| names.contains(&i.as_str())),
		_ => false,
	}
}

/// The `rgba(var(--accent-rgb), a)` color used for default selection
/// highlights.
pub fn accent(style: &ComputedStyle, alpha: f32) -> gfx::Color {
	let mut rgb = [61u8, 111, 255];
	if let Some(text) = style.var("--accent-rgb") {
		let parts: Vec<u8> = text
			.split(',')
			.filter_map(|p| p.trim().parse::<f32>().ok())
			.map(|v| v.clamp(0.0, 255.0) as u8)
			.collect();
		if let [r, g, b] = parts[..] {
			rgb = [r, g, b];
		}
	}
	gfx::Color::rgba8(rgb[0], rgb[1], rgb[2], alpha)
}

/// Rectangle helper from a layout `(x, y, w, h)` tuple.
pub const fn rect4(r: (f32, f32, f32, f32)) -> gfx::Rect {
	gfx::Rect::new(r.0, r.1, r.2, r.3)
}
