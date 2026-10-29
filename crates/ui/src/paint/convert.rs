//! Conversions from computed CSS values to [`gfx`] primitives: colors, corner
//! radii, shadows, filters, blend modes and overflow/visibility predicates.

use stencil_color::{Rgb8, Rgba};

use crate::{
	ComputedStyle,
	css::{self, Keyword, Property, Value},
	gfx, style, text,
};

/// The glyph coverage mask for text styled by `style` and filled with
/// `paint`. The fill's luminance picks the font-smoothing pre-blend like
/// Skia's `ComputeLuminanceColor`: a solid color's channels, or the plain
/// average of a gradient's stops (`SkGradientBaseShader::asLuminanceColor`).
pub fn glyph_mask(style: &ComputedStyle, paint: &gfx::Paint) -> text::GlyphMask {
	let color = match paint {
		gfx::Paint::Solid(c) => *c,
		gfx::Paint::Linear(gfx::LinearGradient { stops, .. })
		| gfx::Paint::Radial(gfx::RadialGradient { stops, .. }) => {
			let n = stops.len().max(1) as f32;
			let [r, g, b] = stops.iter().fold([0.0; 3], |sum, s| {
				[sum[0] + s.color.r() / n, sum[1] + s.color.g() / n, sum[2] + s.color.b() / n]
			});
			Rgba::new(r, g, b, 1.0)
		},
		gfx::Paint::ColorField(g) => average_colors(g.anchors.iter().map(|a| a.color)),
		gfx::Paint::Mesh(g) => average_colors(g.vertices.iter().map(|v| v.color)),
		gfx::Paint::Perimeter(g) => average_colors(g.stops.iter().map(|s| s.color)),
		gfx::Paint::SvgGradient(g) => average_colors(g.stops().iter().map(|s| s.color)),
	};
	text::GlyphMask::new(style::font_smoothing(style), color.to_rgba8().rgb())
}

fn average_colors(colors: impl Iterator<Item = Rgba>) -> Rgba {
	let (sum, n) = colors.fold(([0.0; 3], 0u32), |(sum, n), c| {
		([sum[0] + c.r(), sum[1] + c.g(), sum[2] + c.b()], n + 1)
	});
	let n = n.max(1) as f32;
	Rgba::new(sum[0] / n, sum[1] / n, sum[2] / n, 1.0)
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
		color:  s.color.unwrap_or_else(|| style.color(Property::Color)),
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
		if s.color.a() <= 0.0 {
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

/// CSS color filters operate on straight sRGB channels, preserving alpha
/// except for `opacity()`. Each matrix is a separate clamped filter pass:
/// multiplying adjacent matrices would lose CSS's intermediate clipping.
fn color_filter(f: &css::FilterFn) -> Option<gfx::Filter> {
	use css::FilterFn as F;
	let mut m = [[1.0, 0.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0, 0.0], [
		0.0, 0.0, 0.0, 1.0, 0.0,
	]];
	match f {
		F::Brightness(v) | F::Contrast(v) => {
			let v = v.max(0.0);
			if v == 1.0 {
				return None;
			}
			for (i, row) in m[..3].iter_mut().enumerate() {
				row[i] = v;
				if matches!(f, F::Contrast(_)) {
					row[4] = (1.0 - v) * 0.5;
				}
			}
		},
		F::Opacity(v) => {
			let v = v.clamp(0.0, 1.0);
			if v == 1.0 {
				return None;
			}
			m[3][3] = v;
		},
		F::Invert(v) => {
			let v = v.clamp(0.0, 1.0);
			if v == 0.0 {
				return None;
			}
			for (i, row) in m[..3].iter_mut().enumerate() {
				row[i] = 1.0 - 2.0 * v;
				row[4] = v;
			}
		},
		F::Sepia(v) => {
			let v = v.clamp(0.0, 1.0);
			if v == 0.0 {
				return None;
			}
			let sepia = [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]];
			for i in 0..3 {
				for j in 0..3 {
					m[i][j] += v * (sepia[i][j] - m[i][j]);
				}
			}
		},
		F::Saturate(v) | F::Grayscale(v) => {
			let v = if matches!(f, F::Grayscale(_)) {
				1.0 - v.clamp(0.0, 1.0)
			} else {
				v.max(0.0)
			};
			if v == 1.0 {
				return None;
			}
			for row in &mut m[..3] {
				for (j, luminance) in [0.213, 0.715, 0.072].into_iter().enumerate() {
					row[j] = luminance * (1.0 - v) + row[j] * v;
				}
			}
		},
		F::HueRotate(degrees) => {
			let degrees = degrees % 360.0;
			if degrees == 0.0 {
				return None;
			}
			let (s, c) = degrees.to_radians().sin_cos();
			m[0][..3].copy_from_slice(&[
				0.213 + 0.787 * c - 0.213 * s,
				0.715 - 0.715 * c - 0.715 * s,
				0.072 - 0.072 * c + 0.928 * s,
			]);
			m[1][..3].copy_from_slice(&[
				0.213 - 0.213 * c + 0.143 * s,
				0.715 + 0.285 * c + 0.140 * s,
				0.072 - 0.072 * c - 0.283 * s,
			]);
			m[2][..3].copy_from_slice(&[
				0.213 - 0.213 * c - 0.787 * s,
				0.715 - 0.715 * c + 0.715 * s,
				0.072 + 0.928 * c + 0.072 * s,
			]);
		},
		F::ColorMatrix(matrix) => {
			return (!super::native::identity_matrix(matrix))
				.then_some(gfx::Filter::ColorMatrix(*matrix));
		},
		F::Blur(_)
		| F::DropShadow(_)
		| F::Monochrome { .. }
		| F::Url(_)
		| F::AnalyticLens { .. }
		| F::Ripple { .. }
		| F::VariableBlur { .. }
		| F::SnapshotWarp { .. }
		| F::Dissolve { .. } => return None,
	}
	Some(gfx::Filter::ColorMatrix(m))
}

/// Converts one nonspatial CSS filter. Native spatial filters require the node,
/// renderer and dimensions and are handled by [`super::native::filters`].
pub fn filter(
	style: &ComputedStyle,
	f: &css::FilterFn,
	lens: &dyn Fn(&str) -> Option<gfx::Filter>,
) -> Option<gfx::Filter> {
	let cx = style.length_context(0.0);
	match f {
		css::FilterFn::Blur(r) => {
			let r = r.resolve(&cx);
			(r > 0.0).then_some(gfx::Filter::Blur(r))
		},
		css::FilterFn::DropShadow(s) => {
			let s = shadow(style, s);
			(s.color.a() > 0.0).then_some(gfx::Filter::DropShadow {
				offset: s.offset,
				sigma:  s.blur,
				color:  s.color,
			})
		},
		css::FilterFn::Monochrome { ink, knockout, stroke } => Some(gfx::Filter::Monochrome {
			ink:      ink.unwrap_or_else(|| style.color(Property::Color)),
			knockout: *knockout,
			stroke:   stroke.resolve(&cx).max(0.0),
		}),
		css::FilterFn::Url(id) => lens(id.trim_start_matches('#')),
		css::FilterFn::AnalyticLens { .. }
		| css::FilterFn::Ripple { .. }
		| css::FilterFn::VariableBlur { .. }
		| css::FilterFn::SnapshotWarp { .. }
		| css::FilterFn::Dissolve { .. } => unreachable!("native filters require node-local conversion"),
		_ => color_filter(f),
	}
}

/// Whether a filter list has any non-identity step (so it needs a layer).
pub fn has_filters(style: &ComputedStyle, p: Property) -> bool {
	let cx = style.length_context(0.0);
	filter_list(style, p).iter().any(|f| match f {
		css::FilterFn::Blur(r) => r.resolve(&cx) > 0.0,
		css::FilterFn::DropShadow(_) | css::FilterFn::Url(_) | css::FilterFn::Monochrome { .. } => {
			true
		},
		css::FilterFn::Brightness(v) | css::FilterFn::Contrast(v) | css::FilterFn::Saturate(v) => {
			v.max(0.0) != 1.0
		},
		css::FilterFn::Opacity(v) => v.clamp(0.0, 1.0) != 1.0,
		css::FilterFn::Grayscale(v) | css::FilterFn::Invert(v) | css::FilterFn::Sepia(v) => {
			v.clamp(0.0, 1.0) != 0.0
		},
		css::FilterFn::HueRotate(v) => v % 360.0 != 0.0,
		css::FilterFn::ColorMatrix(m) => !super::native::identity_matrix(m),
		css::FilterFn::AnalyticLens { strength, pre_blur, .. } => {
			strength.iter().any(|s| !s.is_zero()) || !pre_blur.is_zero()
		},
		css::FilterFn::Ripple { amplitude, frequency, speed, .. } => {
			!amplitude.is_zero()
				&& *frequency > 0.0
				&& *speed > 0.0
				&& super::native::time(style) > 0.0
		},
		css::FilterFn::VariableBlur { sigma, .. } => !sigma.is_zero(),
		css::FilterFn::SnapshotWarp { progress, .. } | css::FilterFn::Dissolve { progress, .. } => {
			*progress > 0.0
		},
	})
}

/// `mix-blend-mode` (unsupported modes composite normally).
pub fn blend(style: &ComputedStyle) -> gfx::BlendMode {
	match style.keyword(Property::MixBlendMode) {
		Some(Keyword::Multiply) => gfx::BlendMode::Multiply,
		Some(Keyword::Screen) => gfx::BlendMode::Screen,
		Some(Keyword::PlusLighter) => gfx::BlendMode::Plus,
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

/// `pointer-events: none | -stencil-wheel`: presses, moves and hover pass
/// through.
pub fn no_pointer(style: &ComputedStyle) -> bool {
	matches!(style.keyword(Property::PointerEvents), Some(Keyword::None | Keyword::StencilWheel))
}

/// `pointer-events: -stencil-wheel`: of the pointer's input, only the wheel
/// stops here (a passive card's content still scrolls).
pub fn wheel_only(style: &ComputedStyle) -> bool {
	style.is(Property::PointerEvents, Keyword::StencilWheel)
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

/// The `--accent` token at `alpha`, the color of default selection
/// highlights (kit's blue when the page defines none).
pub fn accent(style: &ComputedStyle, alpha: f32) -> Rgba {
	style
		.var_color("--accent")
		.unwrap_or_else(|| Rgba::from(Rgb8([61, 111, 255])))
		.with_alpha(alpha)
}

/// Rectangle helper from a layout `(x, y, w, h)` tuple.
pub const fn rect4(r: (f32, f32, f32, f32)) -> gfx::Rect {
	gfx::Rect::new(r.0, r.1, r.2, r.3)
}

#[cfg(test)]
mod filter_tests {
	use super::*;

	fn parsed(text: &str) -> Value {
		let (decls, errors) = css::parse_inline(&format!("filter:{text}"));
		assert!(errors.is_empty(), "{errors:?}");
		let css::DeclValue::Value(value) = &decls[0].value else {
			panic!("expected filter value");
		};
		value.clone()
	}

	// Evaluate the actual converted matrices on straight sRGB samples. The
	// renderer additionally premultiplies their results for compositing.
	fn apply(value: &Value, mut rgba: [f32; 4]) -> [f32; 4] {
		let Value::Filters(list) = value else {
			panic!("expected filters")
		};
		let style = ComputedStyle::initial();
		for filter in list.iter().filter_map(|f| filter(&style, f, &|_| None)) {
			let gfx::Filter::ColorMatrix(rows) = filter else {
				panic!("expected color matrix")
			};
			rgba = rows.map(|row| {
				(row[4] + row[..4].iter().zip(rgba).map(|(a, b)| a * b).sum::<f32>()).clamp(0.0, 1.0)
			});
		}
		rgba
	}

	fn near(actual: [f32; 4], expected: [f32; 4]) {
		for (a, b) in actual.into_iter().zip(expected) {
			assert!((a - b).abs() < 0.0001, "{actual:?} != {expected:?}");
		}
	}

	#[test]
	fn css_color_filters_change_straight_rgb_without_losing_alpha() {
		let sample = [0.2, 0.4, 0.8, 0.25];
		near(apply(&parsed("contrast(2)"), sample), [0.0, 0.3, 1.0, 0.25]);
		near(apply(&parsed("invert(75%)"), sample), [0.65, 0.55, 0.35, 0.25]);
		near(apply(&parsed("sepia(1)"), sample), [0.5374, 0.4786, 0.3728, 0.25]);
		near(apply(&parsed("hue-rotate(90deg)"), [1.0, 0.0, 0.0, 0.5]), [0.0, 0.356, 0.0, 0.5]);
		near(apply(&parsed("grayscale(200%) opacity(40%)"), sample), [0.3862, 0.3862, 0.3862, 0.1]);
	}

	#[test]
	fn ordered_filters_keep_intermediate_clipping_and_srgb_values() {
		let sample = [0.2, 0.4, 0.8, 0.25];
		near(apply(&parsed("brightness(2) contrast(0.5)"), sample), [0.45, 0.65, 0.75, 0.25]);
		near(apply(&parsed("contrast(0.5) brightness(2)"), sample), [0.7, 0.9, 1.0, 0.25]);
		near(apply(&parsed("invert(2) sepia(0) opacity(200%)"), sample), [0.8, 0.6, 0.2, 0.25]);
	}

	#[test]
	fn interpolated_filter_lists_convert_to_intermediate_colors() {
		let value = css::interpolate(&parsed("none"), &parsed("contrast(0) invert(1)"), 0.5)
			.expect("identity-padded interpolation");
		near(apply(&value, [0.1, 0.7, 0.2, 0.4]), [0.5, 0.5, 0.5, 0.4]);
		let value = css::interpolate(&parsed("hue-rotate(0deg)"), &parsed("hue-rotate(360deg)"), 0.5)
			.expect("angles interpolate without shortest-path wrapping");
		near(apply(&value, [1.0, 0.0, 0.0, 0.4]), [0.0, 0.426, 0.426, 0.4]);
		assert!(css::interpolate(&parsed("invert(1)"), &parsed("sepia(1)"), 0.5).is_none());
	}
}
